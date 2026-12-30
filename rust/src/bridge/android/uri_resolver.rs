//! Native Android URI and Flutter APK asset opener backed by Rust JNI and NDK `AAssetManager`.
//!
//! Opens `content://`, `android.resource://`, and APK `asset://` (`flutter_assets/<key>`)
//! sources directly from Rust without requiring Flutter `MethodChannel` round-trips or
//! a `RootIsolateToken` on the happy path. Non-Android targets compile clean stubs that
//! return [`MAP_ERROR_UNSUPPORTED`] and exercise the pure URI helper functions in tests.

use std::io::{self, Read};

#[cfg(not(target_os = "android"))]
use crate::bridge::ffi::MAP_ERROR_UNSUPPORTED;
use crate::bridge::ffi::{MAP_ERROR_FILE_NOT_FOUND, MAP_ERROR_INVALID_ARGS};
use crate::buffer::ResolvedCoreSource;

/// Sequential native reader wrapping either a JNI `java.io.InputStream` or an NDK `AAsset*`.
///
/// Safe to move (`Send`) between threads because JNI handles use process-wide `GlobalRef`s
/// and attach/detach threads safely via `jni::JavaVM`. Must not be shared concurrently (`!Sync`).
pub struct AndroidNativeStream {
    #[cfg(target_os = "android")]
    inner: android_impl::NativeStreamInner,
    #[cfg(not(target_os = "android"))]
    _unused: (),
}

#[cfg(target_os = "android")]
unsafe impl Send for AndroidNativeStream {}

impl Drop for AndroidNativeStream {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
        self.inner.close();
    }
}

impl Read for AndroidNativeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        #[cfg(target_os = "android")]
        {
            self.inner.read(buf)
        }
        #[cfg(not(target_os = "android"))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Android native stream is only supported on Android",
            ))
        }
    }
}

/// Outcome returned by opening an Android `content://`, `android.resource://`, or APK asset URI.
pub enum AndroidOpenedUri {
    /// Detached POSIX file descriptor with optional sub-range bounds (e.g. uncompressed APK asset).
    Fd {
        file: std::fs::File,
        offset: u64,
        length: Option<u64>,
        hint_ext: Option<String>,
    },
    /// Pull-based sequential stream (`InputStream` or compressed NDK `AAsset*`).
    Stream {
        stream: AndroidNativeStream,
        length: Option<u64>,
        hint_ext: Option<String>,
    },
}

/// Returns true when `source` uses the Android `content://` scheme (case-insensitive).
pub fn is_android_content_uri(source: &str) -> bool {
    source
        .trim()
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("content://"))
}

/// Returns true when `source` uses the Android `android.resource://` scheme (case-insensitive).
pub fn is_android_resource_uri(source: &str) -> bool {
    source
        .trim()
        .get(..19)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("android.resource://"))
}

/// Returns true when `source` is an Android-native `content://` or `android.resource://` URI.
pub fn is_android_native_uri(source: &str) -> bool {
    is_android_content_uri(source) || is_android_resource_uri(source)
}

/// Extracts the relative Flutter asset key (e.g. `assets/audio/song.mp3` or
/// `packages/foo/bar.wav`) from an `asset://` or `asset:///` URI.
///
/// Preserves literal `#`, spaces, and Unicode/CJK filename characters (such as
/// `assets/music/#BrooklynBloodPop!-SyKo.opus` or `assets/音楽/桜.mp3`), matching
/// Dart's `extractRelativeAssetKey`.
pub fn extract_flutter_asset_key(source: &str) -> Option<String> {
    let trimmed = source.trim();
    let prefix = trimmed.get(..8)?;
    if !prefix.eq_ignore_ascii_case("asset://") {
        return None;
    }
    let key = trimmed[8..].trim_start_matches('/').trim();
    if key.is_empty() {
        None
    } else {
        Some(key.to_string())
    }
}

/// Normalizes an optional format/extension hint (strips leading dots, trims whitespace, lowercases).
pub fn normalize_hint_ext(ext: Option<&str>) -> Option<String> {
    let cleaned = ext?.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_ascii_lowercase())
    }
}

/// Maps common Android MIME types returned by `ContentResolver.getType` to container extension hints.
pub fn extension_from_mime(mime: &str) -> Option<&'static str> {
    let base = mime.split(';').next()?.trim().to_ascii_lowercase();
    match base.as_str() {
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/wav" | "audio/x-wav" | "audio/vnd.wave" => Some("wav"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        "audio/ogg" | "application/ogg" => Some("ogg"),
        "audio/opus" => Some("opus"),
        "audio/aac" | "audio/aacp" => Some("aac"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "audio/3gpp" => Some("m4a"),
        "audio/webm" => Some("webm"),
        "audio/x-matroska" => Some("mka"),
        "audio/aiff" | "audio/x-aiff" => Some("aiff"),
        "audio/x-caf" => Some("caf"),
        "application/vnd.apple.mpegurl" | "application/x-mpegurl" | "audio/mpegurl" => Some("m3u8"),
        _ => None,
    }
}

/// Sequential stream reader paired with optional total byte length and container hint.
pub type SequentialReaderWithMeta = (Box<dyn Read + Send>, Option<u64>, Option<String>);

/// Extracts a short file extension from a filename, `_display_name`, or URI.
///
/// Strips `?query` and `#fragment` only when a URI scheme (`://`) is present so
/// local filenames containing literal `#` characters (such as `#BrooklynBloodPop!-SyKo.opus`)
/// retain their extension.
pub fn extract_extension_from_name(name: &str) -> Option<String> {
    let cleaned = if name.contains("://") {
        let no_frag = name.split('#').next().unwrap_or("");
        no_frag.split('?').next().unwrap_or("")
    } else {
        name.trim()
    };
    let base = cleaned.rsplit('/').next().unwrap_or(cleaned);
    let (_, ext) = base.rsplit_once('.')?;
    let trimmed = ext.trim();
    if !trimmed.is_empty() && trimmed.len() <= 16 && trimmed.chars().all(|c| c.is_ascii_alphanumeric())
    {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

/// Opens a `content://` or `android.resource://` URI via Android JNI (`ContentResolver`).
pub fn open_android_uri(uri: &str) -> Result<AndroidOpenedUri, (i32, String)> {
    let trimmed = uri.trim();
    if is_android_content_uri(trimmed) {
        return open_android_content_uri(trimmed);
    }
    if is_android_resource_uri(trimmed) {
        return open_android_resource_uri(trimmed);
    }
    Err((
        MAP_ERROR_INVALID_ARGS,
        format!("Unsupported Android URI scheme: {trimmed}"),
    ))
}

/// Opens an Android `content://` URI directly via JNI `ContentResolver`.
pub fn open_android_content_uri(uri: &str) -> Result<AndroidOpenedUri, (i32, String)> {
    #[cfg(target_os = "android")]
    {
        android_impl::open_content_uri(uri.trim())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = uri;
        Err((
            MAP_ERROR_UNSUPPORTED,
            "Android content:// URIs are only supported on Android".to_string(),
        ))
    }
}

/// Opens an Android `android.resource://` URI directly via JNI `ContentResolver`/`Resources`.
pub fn open_android_resource_uri(uri: &str) -> Result<AndroidOpenedUri, (i32, String)> {
    #[cfg(target_os = "android")]
    {
        android_impl::open_resource_uri(uri.trim())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = uri;
        Err((
            MAP_ERROR_UNSUPPORTED,
            "android.resource:// URIs are only supported on Android".to_string(),
        ))
    }
}

/// Opens a packaged Flutter asset key (`assets/...` or `packages/...`) directly via
/// Android NDK `AAssetManager`, bypassing Flutter `MethodChannel` and `RootIsolateToken`.
///
/// Returns `(MAP_ERROR_FILE_NOT_FOUND, _)` when the asset is not packaged in the APK
/// (for instance in DevFS hot-reload debug sessions or host tests), allowing callers to
/// fall back cleanly to Dart `rootBundle`.
pub fn open_android_flutter_asset(asset_key: &str) -> Result<AndroidOpenedUri, (i32, String)> {
    #[cfg(target_os = "android")]
    {
        android_impl::open_flutter_asset(asset_key)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = asset_key;
        Err((
            MAP_ERROR_UNSUPPORTED,
            "Android NDK AAssetManager is only supported on Android".to_string(),
        ))
    }
}

/// Opens a writable detached `File` backed by an Android `content://` `ParcelFileDescriptor`
/// for live audio recording without requiring Flutter platform channels.
pub fn open_android_writable_content_fd(uri: &str) -> Result<std::fs::File, (i32, String)> {
    #[cfg(target_os = "android")]
    {
        android_impl::open_writable_content_fd(uri.trim())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = uri;
        Err((
            MAP_ERROR_UNSUPPORTED,
            "Android writable content:// URIs are only supported on Android".to_string(),
        ))
    }
}

fn opened_uri_to_resolved_source(
    opened: AndroidOpenedUri,
    fallback_hint_ext: Option<&str>,
) -> ResolvedCoreSource {
    let fallback_norm = normalize_hint_ext(fallback_hint_ext);
    match opened {
        AndroidOpenedUri::Fd {
            file,
            offset,
            length,
            hint_ext,
        } => {
            #[cfg(unix)]
            {
                ResolvedCoreSource::Fd {
                    file,
                    offset,
                    length,
                    hint_ext: hint_ext.or(fallback_norm),
                }
            }
            #[cfg(not(unix))]
            {
                let _ = file;
                ResolvedCoreSource::Fd {
                    _fd: -1,
                    offset,
                    length,
                    hint_ext: hint_ext.or(fallback_norm),
                }
            }
        }
        AndroidOpenedUri::Stream {
            stream,
            length,
            hint_ext,
        } => ResolvedCoreSource::Sequential {
            reader: Box::new(stream),
            total_bytes: length,
            hint_ext: hint_ext.or(fallback_norm),
        },
    }
}

fn opened_uri_to_sequential_reader(
    opened: AndroidOpenedUri,
) -> Result<SequentialReaderWithMeta, i32> {
    match opened {
        AndroidOpenedUri::Fd {
            mut file,
            offset,
            length,
            hint_ext,
        } => {
            if offset > 0 {
                use std::io::{Seek, SeekFrom};
                if file.seek(SeekFrom::Start(offset)).is_err() {
                    return Err(MAP_ERROR_FILE_NOT_FOUND);
                }
            }
            let reader: Box<dyn Read + Send> = match length {
                Some(len) => Box::new(file.take(len)),
                None => Box::new(file),
            };
            Ok((reader, length, hint_ext))
        }
        AndroidOpenedUri::Stream {
            stream,
            length,
            hint_ext,
        } => Ok((Box::new(stream), length, hint_ext)),
    }
}

/// Opens a `content://` or `android.resource://` URI and converts it into a [`ResolvedCoreSource`].
pub fn open_android_uri_as_resolved(
    uri: &str,
    fallback_hint_ext: Option<&str>,
) -> Result<ResolvedCoreSource, (i32, String)> {
    open_android_uri(uri).map(|opened| opened_uri_to_resolved_source(opened, fallback_hint_ext))
}

/// Opens an APK Flutter asset key via NDK `AAssetManager` as a [`ResolvedCoreSource`].
pub fn open_android_flutter_asset_as_resolved(
    asset_key: &str,
    fallback_hint_ext: Option<&str>,
) -> Result<ResolvedCoreSource, (i32, String)> {
    open_android_flutter_asset(asset_key)
        .map(|opened| opened_uri_to_resolved_source(opened, fallback_hint_ext))
}

/// Opens a `content://` or `android.resource://` URI as a sequential [`Read`] handle.
///
/// Used as a reopen callback for finite streams during backward seeking in `StreamingDeck`.
pub fn open_android_uri_as_sequential_reader(
    uri: &str,
) -> Result<SequentialReaderWithMeta, i32> {
    let opened = open_android_uri(uri).map_err(|(code, _)| code)?;
    opened_uri_to_sequential_reader(opened)
}

/// Opens a packaged Flutter asset key via NDK `AAssetManager` as a sequential [`Read`] handle.
pub fn open_android_flutter_asset_as_sequential_reader(
    asset_key: &str,
) -> Result<SequentialReaderWithMeta, i32> {
    let opened = open_android_flutter_asset(asset_key).map_err(|(code, _)| code)?;
    opened_uri_to_sequential_reader(opened)
}

#[cfg(target_os = "android")]
mod android_impl {
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::os::raw::{c_char, c_int, c_void};
    use std::os::unix::io::FromRawFd;
    use std::sync::OnceLock;

    use jni::objects::{JByteArray, JObject, JString, JValue};
    use jni::refs::Global;
    use jni::{jni_sig, jni_str, Env};

    use super::{
        extension_from_mime, extract_extension_from_name, AndroidNativeStream, AndroidOpenedUri,
    };
    use crate::bridge::android::jni_core;
    use crate::bridge::ffi::{
        MAP_ERROR_ACCESS_DENIED, MAP_ERROR_FILE_NOT_FOUND, MAP_ERROR_GENERIC,
        MAP_ERROR_INVALID_ARGS,
    };

    const JNI_STREAM_BUFFER_BYTES: usize = 16 * 1024;

    mod ndk {
        use std::os::raw::{c_char, c_int, c_void};

        #[repr(C)]
        pub struct AAssetManager {
            _private: [u8; 0],
        }
        #[repr(C)]
        pub struct AAsset {
            _private: [u8; 0],
        }

        pub const AASSET_MODE_RANDOM: c_int = 1;

        extern "C" {
            pub fn AAssetManager_fromJava(
                env: *mut jni::sys::JNIEnv,
                asset_manager: jni::sys::jobject,
            ) -> *mut AAssetManager;
            pub fn AAssetManager_open(
                mgr: *mut AAssetManager,
                filename: *const c_char,
                mode: c_int,
            ) -> *mut AAsset;
            pub fn AAsset_openFileDescriptor64(
                asset: *mut AAsset,
                out_start: *mut i64,
                out_length: *mut i64,
            ) -> c_int;
            pub fn AAsset_getLength64(asset: *mut AAsset) -> i64;
            pub fn AAsset_read(
                asset: *mut AAsset,
                buf: *mut c_void,
                count: usize,
            ) -> c_int;
            pub fn AAsset_close(asset: *mut AAsset);
        }
    }

    struct CachedAssetManager {
        _java_ref: Global<JObject<'static>>,
        ptr: *mut ndk::AAssetManager,
    }

    unsafe impl Send for CachedAssetManager {}
    unsafe impl Sync for CachedAssetManager {}

    static ASSET_MGR_CACHE: OnceLock<CachedAssetManager> = OnceLock::new();

    pub(super) enum NativeStreamInner {
        JniInput {
            input_stream: Global<JObject<'static>>,
            buffer: Global<JByteArray<'static>>,
            closed: bool,
        },
        NdkAsset {
            asset: *mut ndk::AAsset,
        },
    }

    impl NativeStreamInner {
        fn from_jni_input(
            env: &mut Env<'_>,
            input_stream: JObject<'_>,
        ) -> Result<AndroidNativeStream, (i32, String)> {
            let input_global = env.new_global_ref(input_stream).map_err(|e| {
                jni_core::clear_exception_if_any(env);
                (MAP_ERROR_GENERIC, format!("new_global_ref(InputStream) failed: {e}"))
            })?;
            let byte_arr = env.new_byte_array(JNI_STREAM_BUFFER_BYTES).map_err(|e| {
                jni_core::clear_exception_if_any(env);
                (MAP_ERROR_GENERIC, format!("new_byte_array failed: {e}"))
            })?;
            let buf_global = env.new_global_ref(&byte_arr).map_err(|e| {
                jni_core::clear_exception_if_any(env);
                (MAP_ERROR_GENERIC, format!("new_global_ref(byte[]) failed: {e}"))
            })?;
            Ok(AndroidNativeStream {
                inner: NativeStreamInner::JniInput {
                    input_stream: input_global,
                    buffer: buf_global,
                    closed: false,
                },
            })
        }

        pub(super) fn read(&mut self, out_buf: &mut [u8]) -> io::Result<usize> {
            match self {
                NativeStreamInner::NdkAsset { asset } => {
                    if asset.is_null() {
                        return Err(io::Error::other("NDK AAsset already closed"));
                    }
                    let want = out_buf.len().min(c_int::MAX as usize);
                    let n = unsafe {
                        ndk::AAsset_read(*asset, out_buf.as_mut_ptr().cast::<c_void>(), want)
                    };
                    if n < 0 {
                        Err(io::Error::other(format!("AAsset_read failed ({n})")))
                    } else {
                        Ok(n as usize)
                    }
                }
                NativeStreamInner::JniInput {
                    input_stream,
                    buffer,
                    closed,
                } => {
                    if *closed {
                        return Ok(0);
                    }
                    jni_core::with_env(|env| {
                        let want = out_buf.len().min(JNI_STREAM_BUFFER_BYTES);
                        let n_res = env.call_method(
                            input_stream.as_obj(),
                            jni_str!("read"),
                            jni_sig!("([BII)I"),
                            &[
                                JValue::Object(buffer.as_obj()),
                                JValue::Int(0),
                                JValue::Int(want as i32),
                            ],
                        );
                        let n_i32 = match n_res {
                            Ok(v) if !env.exception_check() => v.i().map_err(|e| {
                                (MAP_ERROR_GENERIC, format!("InputStream.read unwrap: {e}"))
                            })?,
                            _ => {
                                return Err(jni_core::classify_and_clear_exception(
                                    env,
                                    "InputStream.read failed",
                                ));
                            }
                        };
                        if n_i32 < 0 {
                            return Ok(0);
                        }
                        let n = (n_i32 as usize).min(want);
                        if n == 0 {
                            return Ok(0);
                        }
                        let dst_i8 = unsafe {
                            std::slice::from_raw_parts_mut(
                                out_buf.as_mut_ptr().cast::<jni::sys::jbyte>(),
                                n,
                            )
                        };
                        buffer.get_region(env, 0, dst_i8).map_err(|e| {
                            jni_core::clear_exception_if_any(env);
                            (MAP_ERROR_GENERIC, format!("get_byte_array_region failed: {e}"))
                        })?;
                        Ok(n)
                    })
                    .map_err(|(_, m)| io::Error::other(m))
                }
            }
        }

        pub(super) fn close(&mut self) {
            match self {
                NativeStreamInner::NdkAsset { asset } => {
                    if !asset.is_null() {
                        unsafe {
                            ndk::AAsset_close(*asset);
                        }
                        *asset = std::ptr::null_mut();
                    }
                }
                NativeStreamInner::JniInput {
                    input_stream,
                    closed,
                    ..
                } => {
                    if !*closed {
                        *closed = true;
                        let _ = jni_core::with_env(|env| {
                            jni_core::close_closeable_quiet(env, input_stream.as_obj());
                            Ok(())
                        });
                    }
                }
            }
        }
    }

    fn parse_android_uri<'local>(
        env: &mut Env<'local>,
        uri_str: &str,
    ) -> Result<JObject<'local>, (i32, String)> {
        if uri_str.is_empty() {
            return Err((MAP_ERROR_INVALID_ARGS, "Android URI cannot be empty".to_string()));
        }
        let j_uri = env.new_string(uri_str).map_err(|e| {
            jni_core::clear_exception_if_any(env);
            (MAP_ERROR_INVALID_ARGS, format!("NewString failed for URI: {e}"))
        })?;
        match env.call_static_method(
            jni_str!("android/net/Uri"),
            jni_str!("parse"),
            jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
            &[JValue::Object(&j_uri)],
        ) {
            Ok(v) if !env.exception_check() => {
                let obj = v.l().map_err(|e| {
                    (MAP_ERROR_INVALID_ARGS, format!("Uri.parse unwrap failed: {e}"))
                })?;
                if obj.is_null() {
                    Err((MAP_ERROR_INVALID_ARGS, format!("Uri.parse returned null for '{uri_str}'")))
                } else {
                    Ok(obj)
                }
            }
            _ => Err(jni_core::classify_and_clear_exception(
                env,
                &format!("Uri.parse('{uri_str}') failed"),
            )),
        }
    }

    fn get_content_resolver<'local>(
        env: &mut Env<'local>,
        context: &JObject<'local>,
    ) -> Result<JObject<'local>, (i32, String)> {
        match env.call_method(
            context,
            jni_str!("getContentResolver"),
            jni_sig!("()Landroid/content/ContentResolver;"),
            &[],
        ) {
            Ok(v) if !env.exception_check() => {
                let obj = v.l().map_err(|e| {
                    (MAP_ERROR_GENERIC, format!("getContentResolver unwrap failed: {e}"))
                })?;
                if obj.is_null() {
                    Err((MAP_ERROR_GENERIC, "getContentResolver returned null".to_string()))
                } else {
                    Ok(obj)
                }
            }
            _ => Err(jni_core::classify_and_clear_exception(
                env,
                "Context.getContentResolver failed",
            )),
        }
    }

    fn infer_content_hint_ext(
        env: &mut Env<'_>,
        resolver: &JObject<'_>,
        uri_obj: &JObject<'_>,
        uri_str: &str,
    ) -> Option<String> {
        // 1. Try ContentResolver.getType(uri)
        if let Ok(v) = env.call_method(
            resolver,
            jni_str!("getType"),
            jni_sig!("(Landroid/net/Uri;)Ljava/lang/String;"),
            &[JValue::Object(uri_obj)],
        ) {
            if !jni_core::clear_exception_if_any(env) {
                if let Ok(obj) = v.l() {
                    if let Ok(js) = env.cast_local::<JString>(obj) {
                        if let Some(mime) = jni_core::jstring_to_trimmed(env, &js) {
                            if let Some(ext) = extension_from_mime(&mime) {
                                return Some(ext.to_string());
                            }
                        }
                    }
                }
            }
        } else {
            jni_core::clear_exception_if_any(env);
        }

        // 2. Fallback: query OpenableColumns.DISPLAY_NAME ("_display_name")
        if let (Ok(str_cls), Ok(col_name)) = (
            env.find_class(jni_str!("java/lang/String")),
            env.new_string("_display_name"),
        ) {
            if let Ok(proj) = env.new_object_array(1, str_cls, &col_name) {
                let null_str = JObject::null();
                let null_arr = JObject::null();
                if let Ok(cur_val) = env.call_method(
                    resolver,
                    jni_str!("query"),
                    jni_sig!("(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;"),
                    &[
                        JValue::Object(uri_obj),
                        JValue::Object(&proj),
                        JValue::Object(&null_str),
                        JValue::Object(&null_arr),
                        JValue::Object(&null_str),
                    ],
                ) {
                    if !jni_core::clear_exception_if_any(env) {
                        if let Ok(cursor) = cur_val.l() {
                            if !cursor.is_null() {
                                let moved = env
                                    .call_method(
                                        &cursor,
                                        jni_str!("moveToFirst"),
                                        jni_sig!("()Z"),
                                        &[],
                                    )
                                    .and_then(|v| v.z())
                                    .unwrap_or(false)
                                    && !jni_core::clear_exception_if_any(env);
                                let mut found_ext = None;
                                if moved {
                                    if let Ok(dv) = env.call_method(
                                        &cursor,
                                        jni_str!("getString"),
                                        jni_sig!("(I)Ljava/lang/String;"),
                                        &[JValue::Int(0)],
                                    ) {
                                        if !jni_core::clear_exception_if_any(env) {
                                            if let Ok(d_obj) = dv.l() {
                                                if let Ok(d_str) = env.cast_local::<JString>(d_obj) {
                                                    if let Some(disp) =
                                                        jni_core::jstring_to_trimmed(env, &d_str)
                                                    {
                                                        found_ext = extract_extension_from_name(&disp);
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        jni_core::clear_exception_if_any(env);
                                    }
                                }
                                jni_core::close_closeable_quiet(env, &cursor);
                                if found_ext.is_some() {
                                    return found_ext;
                                }
                            }
                        }
                    }
                } else {
                    jni_core::clear_exception_if_any(env);
                }
            } else {
                jni_core::clear_exception_if_any(env);
            }
        } else {
            jni_core::clear_exception_if_any(env);
        }

        // 3. Final fallback from the raw URI suffix
        extract_extension_from_name(uri_str)
    }

    fn extract_from_afd(
        env: &mut Env<'_>,
        afd: &JObject<'_>,
        hint_ext: Option<String>,
    ) -> Result<Option<AndroidOpenedUri>, (i32, String)> {
        if afd.is_null() {
            return Ok(None);
        }

        let start_offset = match env
            .call_method(afd, jni_str!("getStartOffset"), jni_sig!("()J"), &[])
            .and_then(|v| v.j())
        {
            Ok(off) if !jni_core::clear_exception_if_any(env) => u64::try_from(off).unwrap_or(0),
            _ => {
                jni_core::clear_exception_if_any(env);
                0
            }
        };
        let declared_len = match env
            .call_method(afd, jni_str!("getDeclaredLength"), jni_sig!("()J"), &[])
            .and_then(|v| v.j())
        {
            Ok(l) if !jni_core::clear_exception_if_any(env) => l,
            _ => {
                jni_core::clear_exception_if_any(env);
                -1
            }
        };
        let resolved_len = if declared_len >= 0 {
            declared_len
        } else {
            match env
                .call_method(afd, jni_str!("getLength"), jni_sig!("()J"), &[])
                .and_then(|v| v.j())
            {
                Ok(l) if !jni_core::clear_exception_if_any(env) => l,
                _ => {
                    jni_core::clear_exception_if_any(env);
                    -1
                }
            }
        };
        let length = u64::try_from(resolved_len).ok();

        // 1. Prefer detaching the native POSIX file descriptor.
        let pfd_res = env.call_method(
            afd,
            jni_str!("getParcelFileDescriptor"),
            jni_sig!("()Landroid/os/ParcelFileDescriptor;"),
            &[],
        );
        if let Ok(pfd_val) = pfd_res {
            if !jni_core::clear_exception_if_any(env) {
                if let Ok(pfd) = pfd_val.l() {
                    if !pfd.is_null() {
                        let detach_res = env
                            .call_method(&pfd, jni_str!("detachFd"), jni_sig!("()I"), &[])
                            .and_then(|v| v.i());
                        if let Ok(raw_fd) = detach_res {
                            if !jni_core::clear_exception_if_any(env) && raw_fd >= 0 {
                                // Ownership transferred to raw_fd; wrap in File immediately before closing Java AFD.
                                let file = unsafe { File::from_raw_fd(raw_fd) };
                                jni_core::close_closeable_quiet(env, afd);
                                crate::map_log!(
                                    3,
                                    "[ANDROID_URI] opened AFD detached FD={} (offset={}, len={:?}, hint={:?})",
                                    raw_fd,
                                    start_offset,
                                    length,
                                    hint_ext
                                );
                                return Ok(Some(AndroidOpenedUri::Fd {
                                    file,
                                    offset: start_offset,
                                    length,
                                    hint_ext,
                                }));
                            }
                        } else {
                            jni_core::clear_exception_if_any(env);
                        }
                    }
                }
            }
        } else {
            jni_core::clear_exception_if_any(env);
        }

        // 2. Fallback to AFD.createInputStream() (Java signature returns FileInputStream;
        //    keep AFD open so the returned FileInputStream owns the descriptor lifecycle).
        let cis_res = env.call_method(
            afd,
            jni_str!("createInputStream"),
            jni_sig!("()Ljava/io/FileInputStream;"),
            &[],
        );
        if let Ok(cis_val) = cis_res {
            if !env.exception_check() {
                if let Ok(is_obj) = cis_val.l() {
                    if !is_obj.is_null() {
                        let stream = NativeStreamInner::from_jni_input(env, is_obj)?;
                        crate::map_log!(
                            3,
                            "[ANDROID_URI] opened AFD createInputStream (len={:?}, hint={:?})",
                            length,
                            hint_ext
                        );
                        return Ok(Some(AndroidOpenedUri::Stream {
                            stream,
                            length,
                            hint_ext,
                        }));
                    }
                }
            } else {
                let err = jni_core::classify_and_clear_exception(env, "AFD.createInputStream failed");
                jni_core::close_closeable_quiet(env, afd);
                return Err(err);
            }
        } else {
            let err = jni_core::classify_and_clear_exception(env, "AFD.createInputStream failed");
            jni_core::close_closeable_quiet(env, afd);
            return Err(err);
        }

        jni_core::close_closeable_quiet(env, afd);
        Ok(None)
    }

    pub(super) fn open_content_uri(uri_str: &str) -> Result<AndroidOpenedUri, (i32, String)> {
        jni_core::with_env(|env| {
            let context = jni_core::get_application_context(env)?;
            let resolver = get_content_resolver(env, &context)?;
            let uri_obj = parse_android_uri(env, uri_str)?;
            let hint_ext = infer_content_hint_ext(env, &resolver, &uri_obj, uri_str);
            let mut best_err: Option<(i32, String)> = None;

            // Attempt 1: ContentResolver.openAssetFileDescriptor(uri, "r")
            if let Ok(mode_r) = env.new_string("r") {
                match env.call_method(
                    &resolver,
                    jni_str!("openAssetFileDescriptor"),
                    jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/res/AssetFileDescriptor;"),
                    &[JValue::Object(&uri_obj), JValue::Object(&mode_r)],
                ) {
                    Ok(v) if !env.exception_check() => {
                        if let Ok(afd) = v.l() {
                            if !afd.is_null() {
                                match extract_from_afd(env, &afd, hint_ext.clone()) {
                                    Ok(Some(opened)) => return Ok(opened),
                                    Ok(None) => {}
                                    Err(err) => {
                                        if err.0 == MAP_ERROR_ACCESS_DENIED {
                                            return Err(err);
                                        }
                                        best_err = Some(err);
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        let err = jni_core::classify_and_clear_exception(
                            env,
                            "ContentResolver.openAssetFileDescriptor failed",
                        );
                        if err.0 == MAP_ERROR_ACCESS_DENIED {
                            return Err(err);
                        }
                        best_err = Some(err);
                    }
                }
            }

            // Attempt 2: ContentResolver.openTypedAssetFileDescriptor(uri, "audio/*", null) (SAF virtual files)
            if let Ok(mime_audio) = env.new_string("audio/*") {
                let null_bundle = JObject::null();
                match env.call_method(
                    &resolver,
                    jni_str!("openTypedAssetFileDescriptor"),
                    jni_sig!("(Landroid/net/Uri;Ljava/lang/String;Landroid/os/Bundle;)Landroid/content/res/AssetFileDescriptor;"),
                    &[
                        JValue::Object(&uri_obj),
                        JValue::Object(&mime_audio),
                        JValue::Object(&null_bundle),
                    ],
                ) {
                    Ok(v) if !env.exception_check() => {
                        if let Ok(afd) = v.l() {
                            if !afd.is_null() {
                                match extract_from_afd(env, &afd, hint_ext.clone()) {
                                    Ok(Some(opened)) => return Ok(opened),
                                    Ok(None) => {}
                                    Err(err) => {
                                        if err.0 == MAP_ERROR_ACCESS_DENIED {
                                            return Err(err);
                                        }
                                        if best_err.is_none() {
                                            best_err = Some(err);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        let err = jni_core::classify_and_clear_exception(
                            env,
                            "ContentResolver.openTypedAssetFileDescriptor failed",
                        );
                        if err.0 == MAP_ERROR_ACCESS_DENIED {
                            return Err(err);
                        }
                        if best_err.is_none() {
                            best_err = Some(err);
                        }
                    }
                }
            }

            // Attempt 3: ContentResolver.openInputStream(uri)
            match env.call_method(
                &resolver,
                jni_str!("openInputStream"),
                jni_sig!("(Landroid/net/Uri;)Ljava/io/InputStream;"),
                &[JValue::Object(&uri_obj)],
            ) {
                Ok(v) if !env.exception_check() => {
                    if let Ok(is_obj) = v.l() {
                        if !is_obj.is_null() {
                            let stream = NativeStreamInner::from_jni_input(env, is_obj)?;
                            crate::map_log!(
                                3,
                                "[ANDROID_URI] opened ContentResolver.openInputStream for {} (hint={:?})",
                                uri_str,
                                hint_ext
                            );
                            return Ok(AndroidOpenedUri::Stream {
                                stream,
                                length: None,
                                hint_ext,
                            });
                        }
                    }
                }
                _ => {
                    let err = jni_core::classify_and_clear_exception(
                        env,
                        "ContentResolver.openInputStream failed",
                    );
                    return Err(if err.0 == MAP_ERROR_ACCESS_DENIED {
                        err
                    } else {
                        best_err.unwrap_or(err)
                    });
                }
            }

            Err(best_err.unwrap_or_else(|| {
                (
                    MAP_ERROR_FILE_NOT_FOUND,
                    format!("ContentProvider returned null for '{uri_str}'"),
                )
            }))
        })
    }

    pub(super) fn open_writable_content_fd(uri_str: &str) -> Result<File, (i32, String)> {
        jni_core::with_env(|env| {
            let context = jni_core::get_application_context(env)?;
            let resolver = get_content_resolver(env, &context)?;
            let uri_obj = parse_android_uri(env, uri_str)?;
            let mut last_err: Option<(i32, String)> = None;

            for mode in ["rwt", "wt", "rw", "w"] {
                let j_mode = env.new_string(mode).map_err(|e| {
                    jni_core::clear_exception_if_any(env);
                    (MAP_ERROR_GENERIC, format!("NewString failed: {e}"))
                })?;
                match env.call_method(
                    &resolver,
                    jni_str!("openFileDescriptor"),
                    jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;"),
                    &[JValue::Object(&uri_obj), JValue::Object(&j_mode)],
                ) {
                    Ok(v) if !env.exception_check() => {
                        if let Ok(pfd) = v.l() {
                            if !pfd.is_null() {
                                match env
                                    .call_method(&pfd, jni_str!("detachFd"), jni_sig!("()I"), &[])
                                    .and_then(|i| i.i())
                                {
                                    Ok(raw_fd) if !jni_core::clear_exception_if_any(env) && raw_fd >= 0 => {
                                        crate::map_log!(
                                            3,
                                            "[ANDROID_URI] opened writable FD={} (mode='{}') for {}",
                                            raw_fd,
                                            mode,
                                            uri_str
                                        );
                                        return Ok(unsafe { File::from_raw_fd(raw_fd) });
                                    }
                                    _ => {
                                        let err = jni_core::classify_and_clear_exception(
                                            env,
                                            "ParcelFileDescriptor.detachFd failed",
                                        );
                                        jni_core::close_closeable_quiet(env, &pfd);
                                        last_err = Some(err);
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        let err = jni_core::classify_and_clear_exception(
                            env,
                            &format!("ContentResolver.openFileDescriptor(mode='{mode}') failed"),
                        );
                        if err.0 == MAP_ERROR_ACCESS_DENIED || err.0 == MAP_ERROR_FILE_NOT_FOUND {
                            return Err(err);
                        }
                        last_err = Some(err);
                    }
                }
            }

            Err(last_err.unwrap_or_else(|| {
                (
                    MAP_ERROR_FILE_NOT_FOUND,
                    format!("Failed to open writable ParcelFileDescriptor for '{uri_str}'"),
                )
            }))
        })
    }

    pub(super) fn open_resource_uri(uri_str: &str) -> Result<AndroidOpenedUri, (i32, String)> {
        jni_core::with_env(|env| {
            let context = jni_core::get_application_context(env)?;
            let resolver = get_content_resolver(env, &context)?;
            let uri_obj = parse_android_uri(env, uri_str)?;
            let mut hint_ext = extract_extension_from_name(uri_str);

            // Attempt 1: ContentResolver.openAssetFileDescriptor(uri, "r")
            if let Ok(mode_r) = env.new_string("r") {
                match env.call_method(
                    &resolver,
                    jni_str!("openAssetFileDescriptor"),
                    jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/res/AssetFileDescriptor;"),
                    &[JValue::Object(&uri_obj), JValue::Object(&mode_r)],
                ) {
                    Ok(v) if !env.exception_check() => {
                        if let Ok(afd) = v.l() {
                            if !afd.is_null() {
                                if let Ok(Some(opened)) = extract_from_afd(env, &afd, hint_ext.clone()) {
                                    return Ok(opened);
                                }
                            }
                        }
                    }
                    _ => {
                        jni_core::clear_exception_if_any(env);
                    }
                }
            }

            // Attempt 2: android.resource://<pkg>/<id> or android.resource://<pkg>/<type>/<name>
            let authority = env
                .call_method(
                    &uri_obj,
                    jni_str!("getAuthority"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .ok()
                .filter(|_| !jni_core::clear_exception_if_any(env))
                .and_then(|v| v.l().ok())
                .and_then(|o| env.cast_local::<JString>(o).ok())
                .and_then(|s| jni_core::jstring_to_trimmed(env, &s))
                .ok_or_else(|| {
                    (
                        MAP_ERROR_INVALID_ARGS,
                        format!("android.resource:// URI missing authority package: '{uri_str}'"),
                    )
                })?;

            let segments_obj = env
                .call_method(
                    &uri_obj,
                    jni_str!("getPathSegments"),
                    jni_sig!("()Ljava/util/List;"),
                    &[],
                )
                .map_err(|_| {
                    jni_core::classify_and_clear_exception(env, "Uri.getPathSegments failed")
                })?
                .l()
                .map_err(|e| (MAP_ERROR_INVALID_ARGS, format!("getPathSegments unwrap: {e}")))?;

            let mut segments = Vec::new();
            if !segments_obj.is_null() {
                let size = env
                    .call_method(&segments_obj, jni_str!("size"), jni_sig!("()I"), &[])
                    .and_then(|v| v.i())
                    .unwrap_or(0);
                for i in 0..size {
                    if let Ok(seg_v) = env.call_method(
                        &segments_obj,
                        jni_str!("get"),
                        jni_sig!("(I)Ljava/lang/Object;"),
                        &[JValue::Int(i)],
                    ) {
                        if !jni_core::clear_exception_if_any(env) {
                            if let Ok(seg_o) = seg_v.l() {
                                if let Ok(seg_s) = env.cast_local::<JString>(seg_o) {
                                    if let Some(s) = jni_core::jstring_to_trimmed(env, &seg_s) {
                                        segments.push(s);
                                    }
                                }
                            }
                        }
                    } else {
                        jni_core::clear_exception_if_any(env);
                    }
                }
            }

            let own_pkg = env
                .call_method(
                    &context,
                    jni_str!("getPackageName"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .ok()
                .filter(|_| !jni_core::clear_exception_if_any(env))
                .and_then(|v| v.l().ok())
                .and_then(|o| env.cast_local::<JString>(o).ok())
                .and_then(|s| jni_core::jstring_to_trimmed(env, &s));

            let resources = if own_pkg.as_deref() == Some(authority.as_str()) {
                env.call_method(
                    &context,
                    jni_str!("getResources"),
                    jni_sig!("()Landroid/content/res/Resources;"),
                    &[],
                )
                .map_err(|_| {
                    jni_core::classify_and_clear_exception(env, "Context.getResources failed")
                })?
                .l()
                .map_err(|e| (MAP_ERROR_GENERIC, format!("getResources unwrap: {e}")))?
            } else {
                let pm = env
                    .call_method(
                        &context,
                        jni_str!("getPackageManager"),
                        jni_sig!("()Landroid/content/pm/PackageManager;"),
                        &[],
                    )
                    .map_err(|_| {
                        jni_core::classify_and_clear_exception(env, "Context.getPackageManager failed")
                    })?
                    .l()
                    .map_err(|e| (MAP_ERROR_GENERIC, format!("getPackageManager unwrap: {e}")))?;
                let j_pkg = env.new_string(&authority).map_err(|e| {
                    (MAP_ERROR_GENERIC, format!("NewString pkg failed: {e}"))
                })?;
                env.call_method(
                    &pm,
                    jni_str!("getResourcesForApplication"),
                    jni_sig!("(Ljava/lang/String;)Landroid/content/res/Resources;"),
                    &[JValue::Object(&j_pkg)],
                )
                .map_err(|_| {
                    jni_core::classify_and_clear_exception(
                        env,
                        &format!("getResourcesForApplication('{authority}') failed"),
                    )
                })?
                .l()
                .map_err(|e| (MAP_ERROR_FILE_NOT_FOUND, format!("getResourcesForApplication unwrap: {e}")))?
            };
            if jni_core::clear_exception_if_any(env) || resources.is_null() {
                return Err((
                    MAP_ERROR_FILE_NOT_FOUND,
                    format!("Resources unavailable for package '{authority}'"),
                ));
            }

            let res_id: i32 = match segments.as_slice() {
                [id_or_name] => {
                    if let Ok(parsed) = id_or_name.parse::<i32>() {
                        parsed
                    } else {
                        lookup_res_identifier(env, &resources, id_or_name, "raw", &authority)?
                    }
                }
                [res_type, res_name] => {
                    if hint_ext.is_none() {
                        hint_ext = extract_extension_from_name(res_name);
                    }
                    lookup_res_identifier(env, &resources, res_name, res_type, &authority)?
                }
                _ => {
                    return Err((
                        MAP_ERROR_INVALID_ARGS,
                        format!("Malformed android.resource:// path segments: '{uri_str}'"),
                    ));
                }
            };
            if res_id <= 0 {
                return Err((
                    MAP_ERROR_FILE_NOT_FOUND,
                    format!("Android resource not found for '{uri_str}'"),
                ));
            }

            // Try Resources.openRawResourceFd(resId)
            match env.call_method(
                &resources,
                jni_str!("openRawResourceFd"),
                jni_sig!("(I)Landroid/content/res/AssetFileDescriptor;"),
                &[JValue::Int(res_id)],
            ) {
                Ok(v) if !jni_core::clear_exception_if_any(env) => {
                    if let Ok(afd) = v.l() {
                        if !afd.is_null() {
                            if let Ok(Some(opened)) = extract_from_afd(env, &afd, hint_ext.clone()) {
                                return Ok(opened);
                            }
                        }
                    }
                }
                _ => {
                    jni_core::clear_exception_if_any(env);
                }
            }

            // Fallback: Resources.openRawResource(resId) -> InputStream
            match env.call_method(
                &resources,
                jni_str!("openRawResource"),
                jni_sig!("(I)Ljava/io/InputStream;"),
                &[JValue::Int(res_id)],
            ) {
                Ok(v) if !env.exception_check() => {
                    let is_obj = v.l().map_err(|e| {
                        (MAP_ERROR_FILE_NOT_FOUND, format!("openRawResource unwrap: {e}"))
                    })?;
                    if is_obj.is_null() {
                        Err((
                            MAP_ERROR_FILE_NOT_FOUND,
                            format!("openRawResource returned null for '{uri_str}'"),
                        ))
                    } else {
                        let stream = NativeStreamInner::from_jni_input(env, is_obj)?;
                        Ok(AndroidOpenedUri::Stream {
                            stream,
                            length: None,
                            hint_ext,
                        })
                    }
                }
                _ => Err(jni_core::classify_and_clear_exception(
                    env,
                    &format!("Resources.openRawResource({res_id}) failed"),
                )),
            }
        })
    }

    fn lookup_res_identifier(
        env: &mut Env<'_>,
        resources: &JObject<'_>,
        name: &str,
        res_type: &str,
        pkg: &str,
    ) -> Result<i32, (i32, String)> {
        // Strip file extension if caller wrote e.g. raw/tone.wav
        let bare_name = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let j_name = env.new_string(bare_name).map_err(|e| {
            (MAP_ERROR_INVALID_ARGS, format!("NewString failed: {e}"))
        })?;
        let j_type = env.new_string(res_type).map_err(|e| {
            (MAP_ERROR_INVALID_ARGS, format!("NewString failed: {e}"))
        })?;
        let j_pkg = env.new_string(pkg).map_err(|e| {
            (MAP_ERROR_INVALID_ARGS, format!("NewString failed: {e}"))
        })?;
        match env
            .call_method(
                resources,
                jni_str!("getIdentifier"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I"),
                &[
                    JValue::Object(&j_name),
                    JValue::Object(&j_type),
                    JValue::Object(&j_pkg),
                ],
            )
            .and_then(|v| v.i())
        {
            Ok(id) if !jni_core::clear_exception_if_any(env) => Ok(id),
            _ => {
                jni_core::clear_exception_if_any(env);
                Ok(0)
            }
        }
    }

    fn get_cached_asset_manager() -> Result<*mut ndk::AAssetManager, (i32, String)> {
        if let Some(cached) = ASSET_MGR_CACHE.get() {
            return Ok(cached.ptr);
        }

        jni_core::with_env(|env| {
            let context = jni_core::get_application_context(env)?;
            let mgr_obj = env
                .call_method(
                    &context,
                    jni_str!("getAssets"),
                    jni_sig!("()Landroid/content/res/AssetManager;"),
                    &[],
                )
                .map_err(|_| jni_core::classify_and_clear_exception(env, "Context.getAssets failed"))?
                .l()
                .map_err(|e| (MAP_ERROR_GENERIC, format!("getAssets unwrap failed: {e}")))?;

            if env.exception_check() || mgr_obj.is_null() {
                jni_core::clear_exception_if_any(env);
                return Err((
                    MAP_ERROR_GENERIC,
                    "Context.getAssets() returned null".to_string(),
                ));
            }

            let global_mgr = env.new_global_ref(&mgr_obj).map_err(|e| {
                jni_core::clear_exception_if_any(env);
                (MAP_ERROR_GENERIC, format!("new_global_ref(AssetManager) failed: {e}"))
            })?;
            let ptr =
                unsafe { ndk::AAssetManager_fromJava(env.get_raw(), global_mgr.as_obj().as_raw()) };
            if ptr.is_null() {
                return Err((
                    MAP_ERROR_GENERIC,
                    "AAssetManager_fromJava returned null".to_string(),
                ));
            }

            let _ = ASSET_MGR_CACHE.set(CachedAssetManager {
                _java_ref: global_mgr,
                ptr,
            });
            ASSET_MGR_CACHE
                .get()
                .map(|c| c.ptr)
                .ok_or_else(|| (MAP_ERROR_GENERIC, "AssetManager cache unavailable".to_string()))
        })
    }

    fn percent_encode_asset_path(raw_key: &str) -> String {
        let mut out = String::with_capacity(raw_key.len() + 16);
        for (idx, seg) in raw_key.split('/').enumerate() {
            if idx > 0 {
                out.push('/');
            }
            for &b in seg.as_bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    out.push(b as char);
                } else {
                    use std::fmt::Write;
                    let _ = write!(out, "%{b:02X}");
                }
            }
        }
        out
    }

    pub(super) fn open_flutter_asset(asset_key: &str) -> Result<AndroidOpenedUri, (i32, String)> {
        let cleaned = asset_key.trim().trim_start_matches('/');
        if cleaned.is_empty() || cleaned.split('/').any(|seg| seg == "..") {
            return Err((
                MAP_ERROR_INVALID_ARGS,
                format!("Invalid Flutter asset key '{asset_key}'"),
            ));
        }

        let mgr = get_cached_asset_manager()?;
        let hint_ext = extract_extension_from_name(cleaned);

        let raw_apk_path = format!("flutter_assets/{cleaned}");
        let mut asset = if let Ok(c_path) = CString::new(raw_apk_path.as_str()) {
            unsafe { ndk::AAssetManager_open(mgr, c_path.as_ptr().cast::<c_char>(), ndk::AASSET_MODE_RANDOM) }
        } else {
            return Err((
                MAP_ERROR_INVALID_ARGS,
                "Flutter asset key contains interior NUL byte".to_string(),
            ));
        };

        if asset.is_null() {
            let encoded = percent_encode_asset_path(cleaned);
            if encoded != cleaned {
                let enc_apk_path = format!("flutter_assets/{encoded}");
                if let Ok(c_enc) = CString::new(enc_apk_path.as_str()) {
                    asset = unsafe {
                        ndk::AAssetManager_open(mgr, c_enc.as_ptr().cast::<c_char>(), ndk::AASSET_MODE_RANDOM)
                    };
                }
            }
        }

        if asset.is_null() {
            return Err((
                MAP_ERROR_FILE_NOT_FOUND,
                format!("Asset 'flutter_assets/{cleaned}' not found via NDK AAssetManager"),
            ));
        }

        let mut start_off: i64 = 0;
        let mut fd_len: i64 = -1;
        let raw_fd = unsafe { ndk::AAsset_openFileDescriptor64(asset, &mut start_off, &mut fd_len) };
        if raw_fd >= 0 {
            let file = unsafe { File::from_raw_fd(raw_fd) };
            unsafe { ndk::AAsset_close(asset) };
            let offset = u64::try_from(start_off).unwrap_or(0);
            let length = u64::try_from(fd_len).ok();
            crate::map_log!(
                3,
                "[ANDROID_URI] opened NDK AAsset FD={} for '{}' (offset={}, len={:?})",
                raw_fd,
                cleaned,
                offset,
                length
            );
            return Ok(AndroidOpenedUri::Fd {
                file,
                offset,
                length,
                hint_ext,
            });
        }

        let total_len = unsafe { ndk::AAsset_getLength64(asset) };
        let length = u64::try_from(total_len).ok();
        crate::map_log!(
            3,
            "[ANDROID_URI] opened compressed NDK AAsset stream for '{}' (len={:?})",
            cleaned,
            length
        );
        Ok(AndroidOpenedUri::Stream {
            stream: AndroidNativeStream {
                inner: NativeStreamInner::NdkAsset { asset },
            },
            length,
            hint_ext,
        })
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_classification_handles_case_and_whitespace() {
        assert!(is_android_content_uri("  content://media/external/audio/media/42  "));
        assert!(is_android_content_uri("CONTENT://com.example/item"));
        assert!(!is_android_content_uri("file:///tmp/a.mp3"));

        assert!(is_android_resource_uri("android.resource://com.example/raw/tone"));
        assert!(is_android_resource_uri("ANDROID.RESOURCE://com.example/2131230720"));
        assert!(!is_android_resource_uri("content://media/1"));

        assert!(is_android_native_uri("content://a/b"));
        assert!(is_android_native_uri("android.resource://a/raw/b"));
        assert!(!is_android_native_uri("asset:///assets/music/a.mp3"));
    }

    #[test]
    fn extract_flutter_asset_key_preserves_hash_and_unicode_keys() {
        assert_eq!(
            extract_flutter_asset_key("asset:///assets/music/song.mp3").as_deref(),
            Some("assets/music/song.mp3")
        );
        assert_eq!(
            extract_flutter_asset_key("ASSET://assets/music/#BrooklynBloodPop!-SyKo.opus")
                .as_deref(),
            Some("assets/music/#BrooklynBloodPop!-SyKo.opus")
        );
        assert_eq!(
            extract_flutter_asset_key("asset:///assets/音楽/桜.mp3").as_deref(),
            Some("assets/音楽/桜.mp3")
        );
        assert_eq!(extract_flutter_asset_key("asset:///"), None);
        assert_eq!(extract_flutter_asset_key("https://example.com/a.mp3"), None);
    }

    #[test]
    fn normalize_hint_ext_and_mime_mapping_work() {
        assert_eq!(normalize_hint_ext(Some(" .FLAC ")).as_deref(), Some("flac"));
        assert_eq!(normalize_hint_ext(Some("...")), None);
        assert_eq!(normalize_hint_ext(None), None);
        assert_eq!(extension_from_mime("audio/mpeg; charset=utf-8"), Some("mp3"));
        assert_eq!(extension_from_mime("audio/wav"), Some("wav"));
        assert_eq!(extension_from_mime("application/octet-stream"), None);
        assert_eq!(extract_extension_from_name("song#live.opus").as_deref(), Some("opus"));
        assert_eq!(
            extract_extension_from_name("content://media/audio/12.mp3?t=1#frag").as_deref(),
            Some("mp3")
        );
    }
}
