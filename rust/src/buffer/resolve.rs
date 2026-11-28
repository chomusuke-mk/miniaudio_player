//! Unified asynchronous Dart source resolution bridge (`DartResolveRegistry`).
//!
//! Used by Rust when a source requires Flutter/Dart platform services or bundle
//! access (`asset://`, `package:`, Android `content://`/`android.resource://`,
//! `ws://`/`wss://`, or Web debug asset probing).

use std::collections::HashMap;
use std::fmt;
#[cfg(unix)]
use std::fs::File;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::api::types::{RustHttpHeader, RustResolvedSource};
#[cfg(not(unix))]
use crate::bridge::ffi::MAP_ERROR_UNSUPPORTED;
use crate::bridge::ffi::MAP_ERROR_FILE_NOT_FOUND;
use crate::buffer::source::FileByteSource;
use crate::core::dual_source::MAP_ERROR_ABORTED;
use crate::sync::{lock_unpoisoned, CancelToken, MonotonicInstant};

/// Default timeout in milliseconds before a pending Dart source resolution fails.
const DEFAULT_RESOLVE_TIMEOUT_MS: u64 = 30_000;
/// Polling interval in milliseconds for checking cancellation and shutdown flags while waiting.
const CANCEL_POLL_INTERVAL_MS: u64 = 15;

/// Global monotonic identifier generator for [`DartResolveRequest::request_id`].
static NEXT_RESOLVE_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// Request dispatched from Rust to Dart over `RustPlayerEvent::DartResolveRequest`.
#[derive(Debug, Clone)]
pub struct DartResolveRequest {
    /// Monotonically increasing identifier correlating the request with Dart's response.
    pub request_id: u64,
    /// Original URI or source string requiring Dart-side resolution.
    pub source: String,
    /// Optional HTTP headers forwarded when probing remote or WebSocket sources.
    pub headers: Option<Vec<RustHttpHeader>>,
}

/// Result of opening a detached OS file descriptor: either an $O(1)$-RAM seekable
/// [`FileByteSource`] slice or a lazy pull-based sequential reader when the
/// underlying FD is a non-seekable pipe or stream.
pub enum FdOpenOutcome {
    /// Random-access slice backed directly by the underlying OS file descriptor.
    Seekable(FileByteSource),
    /// Lazy pull-based sequential reader over a non-seekable pipe or stream FD.
    Sequential {
        /// Sequential byte reader positioned at the logical start of the slice.
        reader: Box<dyn Read + Send>,
        /// Logical byte length of the slice when known, or `None` for open-ended pipes.
        total_bytes: Option<u64>,
    },
}

impl fmt::Debug for FdOpenOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Seekable(_) => f.debug_struct("Seekable").finish_non_exhaustive(),
            Self::Sequential { total_bytes, .. } => f
                .debug_struct("Sequential")
                .field("total_bytes", total_bytes)
                .finish_non_exhaustive(),
        }
    }
}

/// Sequential [`Read`] adapter that skips an initial byte offset lazily on first
/// read and bounds payload length without buffering the entire stream into RAM.
#[cfg(unix)]
struct BoundedSequentialReader<R: Read> {
    inner: R,
    skip_remaining: u64,
    limit_remaining: Option<u64>,
}

#[cfg(unix)]
impl<R: Read> BoundedSequentialReader<R> {
    fn new(inner: R, offset: u64, length: Option<u64>) -> Self {
        Self {
            inner,
            skip_remaining: offset,
            limit_remaining: length,
        }
    }
}

#[cfg(unix)]
impl<R: Read> Read for BoundedSequentialReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.skip_remaining > 0 {
            let mut scratch = [0u8; 4096];
            let want = scratch.len().min(self.skip_remaining as usize);
            let n = self.inner.read(&mut scratch[..want])?;
            if n == 0 {
                self.skip_remaining = 0;
                return Ok(0);
            }
            self.skip_remaining -= n as u64;
        }
        match self.limit_remaining {
            Some(0) => Ok(0),
            Some(rem) => {
                let cap = buf.len().min(rem.min(usize::MAX as u64) as usize);
                let n = self.inner.read(&mut buf[..cap])?;
                if let Some(ref mut r) = self.limit_remaining {
                    *r -= n as u64;
                }
                Ok(n)
            }
            None => self.inner.read(buf),
        }
    }
}

/// Reads all remaining bytes from a finite sequential `reader` into memory up to
/// `max_bytes`, failing cleanly instead of exhausting RAM on unbounded streams.
pub fn read_sequential_bounded(reader: &mut dyn Read, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 16384];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "Sequential audio stream exceeded {} byte in-memory limit",
                            max_bytes
                        ),
                    ));
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Descriptive error returned when Dart source resolution or waiting fails.
#[derive(Debug, Clone)]
pub struct ResolveFailure {
    /// Platform/FFI error code describing the failure category.
    pub code: i32,
    /// Human-readable diagnostic message describing the resolution failure.
    pub message: String,
}

impl ResolveFailure {
    /// Constructs a [`ResolveFailure`] from an error `code` and diagnostic `message`.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Owned, RAII-safe resolution payload produced by Dart.
///
/// Any Unix `RawFd` inside [`RustResolvedSource::Fd`] is wrapped into an owned
/// [`std::fs::File`] immediately upon conversion so dropping or aborting this
/// payload never leaks an open file descriptor.
pub enum ResolvedCoreSource {
    /// Local filesystem path resolved by Dart.
    Path(String),
    /// Network or HTTP(S) URL resolved by Dart.
    Url(String),
    /// Detached OS file descriptor with optional sub-range bounds and format hint.
    Fd {
        /// Owned POSIX file handle wrapped immediately to guarantee close-on-drop.
        #[cfg(unix)]
        file: File,
        /// Placeholder raw descriptor stored on non-Unix platforms.
        #[cfg(not(unix))]
        _fd: i32,
        /// Byte offset within the descriptor where the audio payload begins.
        offset: u64,
        /// Optional logical byte length of the sub-range inside the descriptor.
        length: Option<u64>,
        /// Optional file extension hint for container/codec probing.
        hint_ext: Option<String>,
    },
    /// In-memory byte payload supplied directly by Dart.
    Bytes {
        /// Raw audio or container bytes.
        data: Vec<u8>,
        /// Optional file extension hint for container/codec probing.
        hint_ext: Option<String>,
    },
    /// Pull-based custom Dart byte stream identifier and metadata.
    CustomStream {
        /// Unique custom stream identifier assigned for [`crate::buffer::CustomDartByteSource`].
        stream_id: u32,
        /// Optional total byte length of the custom stream if known.
        total_bytes: Option<u64>,
        /// Optional file extension hint for container/codec probing.
        hint_ext: Option<String>,
    },
    /// Pull-based sequential byte reader owned natively by Rust (e.g. Android
    /// JNI `InputStream`, compressed NDK `AAsset`, or non-seekable virtual stream).
    Sequential {
        /// Sequential byte reader positioned at byte 0 of the audio payload.
        reader: Box<dyn Read + Send>,
        /// Optional total byte length if known ahead of time.
        total_bytes: Option<u64>,
        /// Optional file extension hint for container/codec probing.
        hint_ext: Option<String>,
    },
    /// Error payload returned by Dart when source resolution failed.
    Error {
        /// Platform/FFI error code reported by Dart.
        code: i32,
        /// Human-readable failure reason reported by Dart.
        message: String,
    },
}

impl fmt::Debug for ResolvedCoreSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(path) => f.debug_tuple("Path").field(path).finish(),
            Self::Url(url) => f.debug_tuple("Url").field(url).finish(),
            #[cfg(unix)]
            Self::Fd {
                file,
                offset,
                length,
                hint_ext,
            } => f
                .debug_struct("Fd")
                .field("file", file)
                .field("offset", offset)
                .field("length", length)
                .field("hint_ext", hint_ext)
                .finish(),
            #[cfg(not(unix))]
            Self::Fd {
                _fd,
                offset,
                length,
                hint_ext,
            } => f
                .debug_struct("Fd")
                .field("_fd", _fd)
                .field("offset", offset)
                .field("length", length)
                .field("hint_ext", hint_ext)
                .finish(),
            Self::Bytes { data, hint_ext } => f
                .debug_struct("Bytes")
                .field("len", &data.len())
                .field("hint_ext", hint_ext)
                .finish(),
            Self::CustomStream {
                stream_id,
                total_bytes,
                hint_ext,
            } => f
                .debug_struct("CustomStream")
                .field("stream_id", stream_id)
                .field("total_bytes", total_bytes)
                .field("hint_ext", hint_ext)
                .finish(),
            Self::Sequential {
                total_bytes,
                hint_ext,
                ..
            } => f
                .debug_struct("Sequential")
                .field("total_bytes", total_bytes)
                .field("hint_ext", hint_ext)
                .finish_non_exhaustive(),
            Self::Error { code, message } => f
                .debug_struct("Error")
                .field("code", code)
                .field("message", message)
                .finish(),
        }
    }
}

impl ResolvedCoreSource {
    /// Converts the FRB wire enum `src` into an RAII-managed core payload immediately,
    /// wrapping any POSIX `fd >= 0` in [`std::fs::File`] so it is always closed on drop.
    pub fn from_rust(src: RustResolvedSource) -> Self {
        match src {
            RustResolvedSource::Path { path } => Self::Path(path),
            RustResolvedSource::Url { url } => Self::Url(url),
            RustResolvedSource::Fd {
                fd,
                offset,
                length,
                hint_ext,
            } => {
                if fd < 0 {
                    crate::map_log!(
                        1,
                        "[RESOLVE] Rejected negative file descriptor fd={} during conversion",
                        fd
                    );
                    return Self::Error {
                        code: MAP_ERROR_FILE_NOT_FOUND,
                        message: format!("Invalid file descriptor ({})", fd),
                    };
                }
                #[cfg(unix)]
                {
                    use std::os::unix::io::FromRawFd;
                    // SAFETY: Ownership of `fd` was explicitly transferred by Dart / Kotlin
                    // `ParcelFileDescriptor.detachFd()` for this single resolve response.
                    let file = unsafe { File::from_raw_fd(fd) };
                    Self::Fd {
                        file,
                        offset,
                        length,
                        hint_ext,
                    }
                }
                #[cfg(not(unix))]
                {
                    Self::Fd {
                        _fd: fd,
                        offset,
                        length,
                        hint_ext,
                    }
                }
            }
            RustResolvedSource::Bytes { data, hint_ext } => Self::Bytes { data, hint_ext },
            RustResolvedSource::CustomStream {
                stream_id,
                total_bytes,
                hint_ext,
            } => Self::CustomStream {
                stream_id,
                total_bytes,
                hint_ext,
            },
            RustResolvedSource::Error { code, message } => Self::Error { code, message },
        }
    }

    /// Consumes `file` into a seekable [`FileByteSource`] bounded by `offset` and optional `length`,
    /// or reads non-seekable pipe/FIFO descriptors sequentially into memory.
    ///
    /// # Errors
    /// Returns an error description string if seeking, initializing [`FileByteSource`], or reading
    /// from the pipe descriptor fails.
    #[cfg(unix)]
    pub fn open_fd_slice(
        mut file: File,
        offset: u64,
        length: Option<u64>,
    ) -> Result<FdOpenOutcome, String> {
        use std::io::{Seek, SeekFrom};
        if let Ok(end) = file.seek(SeekFrom::End(0)) {
            let available = end.saturating_sub(offset);
            let effective_len = length.map(|l| l.min(available)).unwrap_or(available);
            match FileByteSource::from_file_slice_with_len(file, offset, effective_len) {
                Ok(src) => {
                    crate::map_log!(
                        4,
                        "[RESOLVE] Opened seekable FD slice offset={} len={}",
                        offset,
                        effective_len
                    );
                    return Ok(FdOpenOutcome::Seekable(src));
                }
                Err(e) => {
                    crate::map_log!(
                        1,
                        "[RESOLVE] Failed to initialize FileByteSource at offset={}: {}",
                        offset,
                        e
                    );
                    return Err(format!("Failed to initialize file slice reader: {}", e));
                }
            }
        }

        // Fallback for non-seekable pipe FDs returned by virtual ContentProviders.
        crate::map_log!(
            3,
            "[RESOLVE] Non-seekable FD; returning progressive sequential reader (offset={}, limit={:?})",
            offset,
            length
        );
        Ok(FdOpenOutcome::Sequential {
            reader: Box::new(BoundedSequentialReader::new(file, offset, length)),
            total_bytes: length,
        })
    }

    /// Returns a [`ResolveFailure`] indicating that POSIX file descriptors are unsupported on non-Unix targets.
    #[cfg(not(unix))]
    pub fn open_fd_slice_unsupported() -> ResolveFailure {
        crate::map_log!(
            2,
            "[RESOLVE] POSIX file descriptors are unsupported on this platform"
        );
        ResolveFailure::new(
            MAP_ERROR_UNSUPPORTED,
            "POSIX file descriptors are only supported on Unix targets",
        )
    }
}

/// Synchronization slot pairing an optional resolved payload with a condition variable waiter.
struct ResolveSlot {
    /// Completed resolution payload delivered by [`DartResolveRegistry::resolve_request`].
    pair: Mutex<Option<ResolvedCoreSource>>,
    /// Condition variable notified when `pair` is populated or the registry shuts down.
    cvar: Condvar,
}

/// Internal registry state tracking shutdown status and active resolution waiters by request ID.
#[derive(Default)]
struct PendingResolveState {
    /// Set to `true` once [`DartResolveRegistry::cancel_all`] initiates shutdown.
    shutdown: bool,
    /// Pending waiter slots keyed by [`DartResolveRequest::request_id`].
    map: HashMap<u64, Arc<ResolveSlot>>,
}

/// Thread-safe asynchronous pull-resolution registry pairing Rust worker waits
/// with `RustMiniaudioPlayer::respond_dart_resolve_request`.
pub struct DartResolveRegistry {
    /// Callback dispatching [`DartResolveRequest`] events to the Dart/Flutter layer.
    request_sender: Arc<dyn Fn(DartResolveRequest) + Send + Sync>,
    /// Mutex-guarded map of in-flight resolution requests and shutdown state.
    pending: Mutex<PendingResolveState>,
}

impl DartResolveRegistry {
    /// Creates a new [`DartResolveRegistry`] emitting requests via `request_sender`.
    pub fn new(request_sender: Arc<dyn Fn(DartResolveRequest) + Send + Sync>) -> Self {
        Self {
            request_sender,
            pending: Mutex::new(PendingResolveState::default()),
        }
    }

    /// Requests resolution of `source` (with optional HTTP `headers`) from Dart and blocks cleanly
    /// until answered, cancelled via `cancel`, shut down, or timed out.
    ///
    /// # Errors
    /// Returns [`ResolveFailure`] if `cancel` triggers, the registry is shut down, or Dart does not
    /// respond within [`DEFAULT_RESOLVE_TIMEOUT_MS`].
    pub fn resolve(
        &self,
        source: &str,
        headers: Option<&[RustHttpHeader]>,
        cancel: Option<&CancelToken>,
    ) -> Result<ResolvedCoreSource, ResolveFailure> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            crate::map_log!(
                3,
                "[RESOLVE] Resolution pre-cancelled before dispatch for source='{}'",
                source
            );
            return Err(ResolveFailure::new(MAP_ERROR_ABORTED, "Resolution cancelled"));
        }

        let request_id = NEXT_RESOLVE_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        let slot = Arc::new(ResolveSlot {
            pair: Mutex::new(None),
            cvar: Condvar::new(),
        });

        {
            let mut state = lock_unpoisoned(&self.pending);
            if state.shutdown {
                crate::map_log!(
                    2,
                    "[RESOLVE] Aborted request_id={} because player is already disposed",
                    request_id
                );
                return Err(ResolveFailure::new(
                    MAP_ERROR_ABORTED,
                    "Player disposed while initiating Dart source resolution",
                ));
            }
            state.map.insert(request_id, slot.clone());
        }

        crate::map_log!(
            4,
            "[RESOLVE] Dispatching Dart resolve request_id={} source='{}'",
            request_id,
            source
        );
        (self.request_sender)(DartResolveRequest {
            request_id,
            source: source.to_string(),
            headers: headers.map(|h| h.to_vec()),
        });

        let deadline = MonotonicInstant::now() + Duration::from_millis(DEFAULT_RESOLVE_TIMEOUT_MS);
        let mut guard = lock_unpoisoned(&slot.pair);
        loop {
            if let Some(resolved) = guard.take() {
                drop(guard);
                let mut state = lock_unpoisoned(&self.pending);
                state.map.remove(&request_id);
                crate::map_log!(
                    4,
                    "[RESOLVE] Completed Dart resolve request_id={}",
                    request_id
                );
                return Ok(resolved);
            }

            if cancel.is_some_and(|c| c.is_cancelled()) {
                drop(guard);
                let mut state = lock_unpoisoned(&self.pending);
                state.map.remove(&request_id);
                crate::map_log!(
                    3,
                    "[RESOLVE] Cancelled Dart resolve request_id={} while waiting",
                    request_id
                );
                return Err(ResolveFailure::new(MAP_ERROR_ABORTED, "Resolution cancelled"));
            }

            {
                let state = lock_unpoisoned(&self.pending);
                if state.shutdown {
                    drop(state);
                    drop(guard);
                    let mut st = lock_unpoisoned(&self.pending);
                    st.map.remove(&request_id);
                    crate::map_log!(
                        2,
                        "[RESOLVE] Aborted Dart resolve request_id={} due to shutdown",
                        request_id
                    );
                    return Err(ResolveFailure::new(
                        MAP_ERROR_ABORTED,
                        "Resolution aborted due to player shutdown",
                    ));
                }
            }

            let now = MonotonicInstant::now();
            if now >= deadline {
                drop(guard);
                let mut state = lock_unpoisoned(&self.pending);
                state.map.remove(&request_id);
                crate::map_log!(
                    1,
                    "[RESOLVE] Timed out after {}ms waiting for Dart resolve request_id={} source='{}'",
                    DEFAULT_RESOLVE_TIMEOUT_MS,
                    request_id,
                    source
                );
                return Err(ResolveFailure::new(
                    MAP_ERROR_FILE_NOT_FOUND,
                    format!(
                        "Timed out after {}ms waiting for Dart to resolve source '{}'",
                        DEFAULT_RESOLVE_TIMEOUT_MS, source
                    ),
                ));
            }

            let remaining = deadline.saturating_duration_since(now);
            let wait_for = remaining.min(Duration::from_millis(CANCEL_POLL_INTERVAL_MS));
            let (next_guard, _) = slot
                .cvar
                .wait_timeout(guard, wait_for)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
        }
    }

    /// Completes a pending resolution request identified by `request_id` with Dart's `resolved` payload.
    ///
    /// If `request_id` was already cancelled, timed out, or shut down, `resolved`
    /// (including any detached Unix `File` FD) is dropped immediately without leaking.
    pub fn resolve_request(&self, request_id: u64, resolved: RustResolvedSource) -> bool {
        let owned = ResolvedCoreSource::from_rust(resolved);
        let slot_opt = {
            let mut state = lock_unpoisoned(&self.pending);
            state.map.remove(&request_id)
        };
        if let Some(slot) = slot_opt {
            let mut guard = lock_unpoisoned(&slot.pair);
            *guard = Some(owned);
            slot.cvar.notify_all();
            true
        } else {
            // Dropped cleanly right here; any detached Unix File closes deterministically.
            crate::map_log!(
                2,
                "[RESOLVE] Dropping stale Dart resolve response for request_id={}",
                request_id
            );
            drop(owned);
            false
        }
    }

    /// Aborts all pending resolution waiters cleanly on disposal/shutdown.
    pub fn cancel_all(&self) {
        let slots: Vec<Arc<ResolveSlot>> = {
            let mut state = lock_unpoisoned(&self.pending);
            state.shutdown = true;
            state.map.drain().map(|(_, s)| s).collect()
        };
        if !slots.is_empty() {
            crate::map_log!(
                3,
                "[RESOLVE] Cancelling {} pending Dart resolve request(s) on shutdown",
                slots.len()
            );
        }
        for slot in slots {
            slot.cvar.notify_all();
        }
    }
}
