//! Central thread-safe player coordinator integrating decoding, DSP, buffering, and device output.
//!
//! Coordinates background decoding (`DecoderWorker`), dual streaming decks (`StreamingDeck`),
//! HLS/ICY/HTTP range streaming, seek recovery, PCM adaptation (`PcmAdaptationPipeline`),
//! lock-free crossfading (`CrossfadeAtomic`), and dual-deck queue management (`DualSource`).

#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use crate::sync::thread::{self, JoinHandle};
use std::time::Duration;

use crate::bridge::ffi::*;
#[cfg(unix)]
use crate::buffer::FdOpenOutcome;
use crate::buffer::{
    BufferedBoundaryKind, ByteTimeMap, CustomByteSourceHandle, CustomDartByteSource,
    DartResolveRegistry, ProbeFetcherFn, ResolvedCoreSource, StreamBuffer, StreamSession,
};
use crate::core::renderer::{AudioRenderer, DspCommand};
use crate::decoder::{
    BoundaryInfo, BoundaryStatus, ContainerFormat, StreamClassifier, SymphoniaEngine,
};
use crate::net::ureq;
use crate::dsp::channel_matrix::ChannelMatrix;
use crate::dsp::crossfeed::CrossfeedConfig;
use crate::dsp::equalizer::{EqualizerParams, ReplayGainConfig};
use crate::dsp::resampler::RubatoResampler;
use crate::core::types::{PlaybackState, QueueTransition};
use crate::dsp::chain::DspChain;
use crate::dsp::reverb::ReverbConfig;
use crate::dsp::silence::{SilenceConfig, SilenceDetector};
use crate::dsp::sonic::SonicStream;
use crate::dsp::visualizer::VisualizerData;
use crate::sync::ring_buffer::{AudioProducer, AudioRingBuffer};
use crate::sync::seqlock::CachePaddedSeqlock;
use crate::sync::telemetry::{
    EventType, MapEventData, MonotonicInstant, SpatializerData, TelemetryDispatcher,
};
use crate::sync::{
    lock_unpoisoned, read_unpoisoned, wait_timeout_unpoisoned, write_unpoisoned, CancelToken,
};

/// Returned by cancellable track opens when superseded or cancelled before completion.
pub const MAP_ERROR_ABORTED: i32 = -99;

/// Deck playback state: playback is stopped and position is reset.
pub const STATE_STOPPED: i32 = PlaybackState::Stopped.as_i32();
/// Deck playback state: audio is actively rendering.
pub const STATE_PLAYING: i32 = PlaybackState::Playing.as_i32();
/// Deck playback state: playback is paused.
pub const STATE_PAUSED: i32 = PlaybackState::Paused.as_i32();

/// Maps a numeric encoding format code (`encoding_format`) to a lowercase file extension hint.
fn encoding_format_to_extension(encoding_format: i32) -> Option<&'static str> {
    match encoding_format {
        1 => Some("wav"),
        2 => Some("flac"),
        3 => Some("mp3"),
        4 => Some("ogg"),
        5 => Some("aac"),
        6 => Some("mp4"),
        7 => Some("aiff"),
        8 => Some("mkv"),
        9 => Some("webm"),
        10 => Some("dsf"),
        11 => Some("ape"),
        12 => Some("wv"),
        13 => Some("caf"),
        14 => Some("m3u8"),
        15 => Some("dff"),
        _ => None,
    }
}

/// Maps a lowercase extension `hint` string to its numeric encoding format code.
fn extension_hint_to_encoding_format(hint: &str) -> i32 {
    match hint {
        "wav" => 1,
        "flac" => 2,
        "mp3" => 3,
        "ogg" => 4,
        "aac" => 5,
        "mp4" => 6,
        "aiff" => 7,
        "mkv" => 8,
        "webm" => 9,
        "dsf" => 10,
        "ape" => 11,
        "wv" => 12,
        "caf" => 13,
        "m3u8" => 14,
        "dff" => 15,
        _ => 0,
    }
}

/// Extracts the trailing metadata bytes and starting offset from `tail_slice` (starting at
/// `tail_offset`) given the detected `container` format and `audio_end` boundary.
fn extract_tail_metadata_slice(
    container: ContainerFormat,
    tail_slice: &[u8],
    tail_offset: i64,
    audio_end: i64,
) -> Option<(Vec<u8>, u64)> {
    let rel = (audio_end - tail_offset) as usize;
    if rel < tail_slice.len() {
        Some((tail_slice[rel..].to_vec(), audio_end as u64))
    } else if matches!(
        container,
        ContainerFormat::OggVorbis | ContainerFormat::OggOpus | ContainerFormat::Matroska
    ) {
        Some((tail_slice.to_vec(), tail_offset as u64))
    } else {
        None
    }
}

/// Result tuple from [`resolve_tail_metadata_with_fetcher`]:
/// `(extracted_tail_metadata, resolved_audio_end, raw_tail_buffer_for_probe_cache)`.
type TailMetadataResolution = (
    Option<(Vec<u8>, u64)>,
    Option<i64>,
    Option<(Vec<u8>, u64)>,
);

/// Container-specific tail metadata resolver helper.
/// Probes trailing metadata tags for `container` within `[audio_start, total_size)` using `fetch_range`,
/// starting with the final 64 KB and expanding up to 4 MB when trailing APEv2 / Lyrics3 / ID3v2
/// footer tags exceed 64 KB (e.g. embedded cover art).
///
/// Returns `(extracted_tail_metadata, resolved_audio_end, raw_tail_buffer_for_probe_cache)`.
fn resolve_tail_metadata_with_fetcher<F>(
    container: ContainerFormat,
    total_size: i64,
    audio_start: i64,
    mut fetch_range: F,
) -> TailMetadataResolution
where
    F: FnMut(i64, i64) -> Option<Vec<u8>>,
{
    /// Maximum tail scan window (4 MB) when locating oversized trailing metadata tags.
    const MAX_TAIL_META_SCAN: i64 = 4 * 1024 * 1024;
    let floor = audio_start.max(0);
    let initial_probe: i64 = match container {
        ContainerFormat::Ape | ContainerFormat::WavPack => 192 * 1024,
        _ => 65536,
    };
    let probe_len = initial_probe.min(total_size - floor);
    if probe_len <= 0 {
        return (None, None, None);
    }

    let mut tail_offset = total_size - probe_len;
    let Some(mut buf) = fetch_range(tail_offset, total_size - 1) else {
        return (None, None, None);
    };
    if buf.is_empty() {
        return (None, None, None);
    }

    let mut last_status = BoundaryStatus::Unsupported;
    let mut audio_end = total_size;
    for _ in 0..4 {
        let (st, end_or_needed) = StreamClassifier::detect_tail_boundary(
            container,
            &buf,
            tail_offset,
            total_size,
            audio_start,
        );
        last_status = st;
        if st == BoundaryStatus::NeedMore
            && end_or_needed >= floor
            && end_or_needed < tail_offset
            && (total_size - end_or_needed) <= MAX_TAIL_META_SCAN
        {
            const NEED_MORE_MARGIN: i64 = 4096;
            let fetch_start = end_or_needed
                .saturating_sub(NEED_MORE_MARGIN)
                .max(floor)
                .max(total_size.saturating_sub(MAX_TAIL_META_SCAN));
            if let Some(prefix) = fetch_range(fetch_start, tail_offset - 1) {
                if prefix.len() as i64 == tail_offset - fetch_start {
                    let mut combined = prefix;
                    combined.extend_from_slice(&buf);
                    buf = combined;
                    tail_offset = fetch_start;
                    continue;
                }
            }
        }
        audio_end = end_or_needed;
        break;
    }

    if last_status == BoundaryStatus::Found
        && audio_end > 0
        && audio_end <= total_size
        && audio_end >= tail_offset
    {
        let extracted = extract_tail_metadata_slice(container, &buf, tail_offset, audio_end);
        crate::map_log!(
            4,
            "[TAIL_META] resolved tail boundary container={:?} audio_end={} extracted_bytes={}",
            container,
            audio_end,
            extracted.as_ref().map_or(0, |(v, _)| v.len())
        );
        return (extracted, Some(audio_end), Some((buf, tail_offset as u64)));
    }
    (None, None, Some((buf, tail_offset as u64)))
}

/// Infers a numeric encoding format code from the request `url` extension or HTTP `content_type`.
fn infer_network_encoding_format(url: &str, content_type: Option<&str>) -> i32 {
    if let Some(hint) = StreamClassifier::extract_extension_hint(url) {
        let code = extension_hint_to_encoding_format(hint);
        if code != 0 {
            return code;
        }
    }
    let lower_ct = content_type.unwrap_or("").to_lowercase();

    if lower_ct.contains("audio/wav") || lower_ct.contains("audio/x-wav") {
        1
    } else if lower_ct.contains("audio/flac") {
        2
    } else if lower_ct.contains("audio/mpeg") || lower_ct.contains("audio/mp3") {
        3
    } else if lower_ct.contains("audio/ogg") || lower_ct.contains("audio/opus") {
        4
    } else if lower_ct.contains("audio/aac") {
        5
    } else if lower_ct.contains("audio/mp4") {
        6
    } else if lower_ct.contains("audio/aiff")
        || lower_ct.contains("audio/x-aiff")
        || lower_ct.contains("sound/aiff")
    {
        7
    } else if lower_ct.contains("matroska") {
        8
    } else if lower_ct.contains("webm") {
        9
    } else {
        0
    }
}

/// Builds the default HTTP client agent for ongoing audio and range streaming.
fn build_network_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("miniaudio_player/3.1 (Flutter Audio Engine; +https://pub.dev)")
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        .max_idle_connections(0)
        .build()
        .into()
}

/// Bounded HTTP probe agent used during cancellable initial stream open/header sniff.
fn build_network_probe_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("miniaudio_player/3.1 (Flutter Audio Engine; +https://pub.dev)")
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(8)))
        .timeout_per_read(Some(Duration::from_secs(8)))
        .max_idle_connections(0)
        .build()
        .into()
}

/// Attaches optional custom HTTP `headers` onto a `ureq` request builder `req`.
fn apply_http_headers(
    mut req: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    headers: Option<&[crate::api::types::RustHttpHeader]>,
) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    if let Some(hdrs) = headers {
        for h in hdrs {
            req = req.header(&h.key, &h.value);
        }
    }
    req
}

/// Attaches a cooperative external abort flag to `req` on `wasm32` targets (no-op on native).
#[inline]
#[allow(unused_variables)]
fn with_wasm_abort(
    req: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    abort_flag: &Arc<AtomicBool>,
) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    #[cfg(target_arch = "wasm32")]
    {
        req.with_abort_flag(abort_flag.clone())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        req
    }
}

/// Reads a UTF-8 header `name` value from an HTTP response `res`.
fn response_header_str<'a>(
    res: &'a ureq::http::Response<ureq::Body>,
    name: &str,
) -> Option<&'a str> {
    res.headers().get(name).and_then(|v| v.to_str().ok())
}

/// Extracts the final resolved URI from HTTP response `res`, falling back to `fallback_url`.
fn response_final_url(
    res: &ureq::http::Response<ureq::Body>,
    fallback_url: &str,
) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = fallback_url;
        response_header_str(res, "x-miniaudio-final-url")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback_url.to_string())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use ureq::ResponseExt;
        let _ = fallback_url;
        res.get_uri().to_string()
    }
}

/// Parses Shoutcast/Icecast ICY response headers (`icy-metaint`, `icy-name`, `icy-description`,
/// `icy-genre`, `icy-url`, `icy-br`) from HTTP response `res`.
fn parse_icy_response_headers(
    res: &ureq::http::Response<ureq::Body>,
) -> (usize, Option<crate::api::types::RustIcyMetadata>) {
    let icy_metaint: usize = response_header_str(res, "icy-metaint")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let icy_name = response_header_str(res, "icy-name")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let icy_description = response_header_str(res, "icy-description")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let effective_station_name = match icy_name {
        Some(ref name) if !is_opaque_stream_id(name) => Some(name.clone()),
        other => icy_description.or(other),
    };
    let icy_genre = response_header_str(res, "icy-genre")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let icy_url = response_header_str(res, "icy-url")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let icy_br: Option<u32> =
        response_header_str(res, "icy-br").and_then(|s| s.trim().parse().ok());

    let meta = if icy_metaint > 0
        || effective_station_name.is_some()
        || icy_genre.is_some()
        || icy_url.is_some()
        || icy_br.is_some()
    {
        Some(crate::api::types::RustIcyMetadata {
            stream_title: None,
            stream_url: None,
            station_name: effective_station_name,
            station_genre: icy_genre,
            station_url: icy_url,
            bitrate_kbps: icy_br,
        })
    } else {
        None
    };
    (icy_metaint, meta)
}

/// Builds a short-timeout HTTP agent for companion HLS metadata polling and ICY probes.
fn build_metadata_probe_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("miniaudio_player/3.1 (Flutter Audio Engine; +https://pub.dev)")
        .timeout_connect(Some(Duration::from_secs(3)))
        .timeout_recv_response(Some(Duration::from_secs(4)))
        .timeout_per_read(Some(Duration::from_secs(4)))
        .max_idle_connections(0)
        .build()
        .into()
}

/// Returns whether initial HTTP open should include `Icy-MetaData: 1` given optional caller
/// `headers`, `explicit_icy` (`icy://` scheme), and target platform flag `is_wasm`.
///
/// Native targets preserve the unconditional `Icy-MetaData: 1` header unless the
/// caller explicitly provided it. On `wasm32`, only explicit `icy://` sources
/// send `Icy-MetaData: 1` upfront so static VOD files, HLS playlists, and live
/// streams with companion metadata avoid failing CORS preflights on `OPTIONS`.
pub fn should_send_initial_icy_header(
    headers: Option<&[crate::api::types::RustHttpHeader]>,
    explicit_icy: bool,
    is_wasm: bool,
) -> bool {
    if let Some(hdrs) = headers {
        if hdrs
            .iter()
            .any(|h| h.key.eq_ignore_ascii_case("icy-metadata"))
        {
            return false;
        }
    }
    if !is_wasm {
        true
    } else {
        explicit_icy
    }
}

/// Determines `(allow_tail_probe, allow_zero_byte_probe)` for initial network open from
/// `range_supported` and `range_explicitly_none`.
///
/// Single simple `Range: bytes=<start>-<end>` requests are CORS-safelisted under the
/// W3C Fetch Standard (zero `OPTIONS` preflight in modern browsers), while `Accept-Ranges`
/// is not a CORS-safelisted response header and is often hidden on cross-origin CDNs.
/// Therefore tail and `bytes=0-0` probes are allowed unless the server explicitly
/// advertised `Accept-Ranges: none`.
pub fn should_probe_network_tail_and_range(
    range_supported: bool,
    range_explicitly_none: bool,
) -> (bool, bool) {
    if range_explicitly_none {
        (false, false)
    } else {
        (true, !range_supported)
    }
}

/// Classification of an HTTP `Range` request failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeFetchError {
    /// Server returned an unexpected non-206 HTTP status code.
    Status(u16),
    /// Browser CORS policy blocked the `Range` preflight or response.
    CorsRangeBlocked,
    /// Transient transport, I/O, or parameter failure.
    Transient,
}

/// Returns `true` when `err` represents a browser CORS `Range` rejection on `wasm32`.
#[inline]
fn is_cors_range_blocked_err(err: &ureq::Error) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        matches!(
            err,
            ureq::Error::Transport(ref msg)
                if msg == crate::net::wasm_ureq_protocol::ERR_CORS_RANGE_BLOCKED
        )
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = err;
        false
    }
}

/// Returns `true` when `s` looks like an opaque hexadecimal/UUID stream identifier rather than a station name.
fn is_opaque_stream_id(s: &str) -> bool {
    let t = s.trim();
    t.len() >= 16
        && t.bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-' || b == b'_')
}

/// Encodes a 28-bit unsigned integer `v` as a 4-byte ID3v2 synchsafe big-endian integer.
#[inline]
fn encode_synchsafe_u32(v: u32) -> [u8; 4] {
    [
        ((v >> 21) & 0x7F) as u8,
        ((v >> 14) & 0x7F) as u8,
        ((v >> 7) & 0x7F) as u8,
        (v & 0x7F) as u8,
    ]
}

/// Copies the longest valid UTF-8 prefix of `s` that fits inside `dst`.
fn copy_utf8_prefix_max(dst: &mut [u8], s: &str) {
    let mut end = s.len().min(dst.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    dst[..end].copy_from_slice(&s.as_bytes()[..end]);
}

/// Appends a UTF-8 ID3v2.4 text frame with 4-byte `id` and `text` payload onto `frames`.
fn append_id3v24_text_frame(frames: &mut Vec<u8>, id: &[u8; 4], text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let payload_len = 1 + trimmed.len();
    frames.extend_from_slice(id);
    frames.extend_from_slice(&encode_synchsafe_u32(payload_len as u32));
    frames.extend_from_slice(&[0x00, 0x00, 0x03]); // flags=0, encoding=UTF-8
    frames.extend_from_slice(trimmed.as_bytes());
}

/// Synthesizes an in-memory ID3v2.4 + ID3v1 tag container from live `title`, `artist`, and `album` strings.
fn synthesize_live_id3_container(
    title: Option<&str>,
    artist: Option<&str>,
    album: Option<&str>,
) -> Option<Vec<u8>> {
    let clean_title = title.map(str::trim).filter(|s| !crate::hls::is_live_ad_marker(s));
    let clean_artist = artist.map(str::trim).filter(|s| !crate::hls::is_live_ad_marker(s));
    let clean_album = album.map(str::trim).filter(|s| !s.is_empty());

    if clean_title.is_none() && clean_artist.is_none() {
        return None;
    }

    let mut frames = Vec::with_capacity(128);
    if let Some(t) = clean_title {
        append_id3v24_text_frame(&mut frames, b"TIT2", t);
    }
    if let Some(a) = clean_artist {
        append_id3v24_text_frame(&mut frames, b"TPE1", a);
    }
    if let Some(al) = clean_album {
        append_id3v24_text_frame(&mut frames, b"TALB", al);
    }
    if frames.is_empty() {
        return None;
    }

    let mut id3 = Vec::with_capacity(10 + frames.len() + 128);
    // ID3v2.4 header (10 bytes, UTF-8 text encoding byte 0x03 is native to v2.4)
    id3.extend_from_slice(b"ID3\x04\x00\x00");
    id3.extend_from_slice(&encode_synchsafe_u32(frames.len() as u32));
    id3.extend_from_slice(&frames);

    // 128-byte ID3v1 trailer starting with "TAG" (genre=0xFF = unknown)
    let mut trailer = [0u8; 128];
    trailer[0..3].copy_from_slice(b"TAG");
    if let Some(t) = clean_title {
        copy_utf8_prefix_max(&mut trailer[3..33], t);
    }
    if let Some(a) = clean_artist {
        copy_utf8_prefix_max(&mut trailer[33..63], a);
    }
    if let Some(al) = clean_album {
        copy_utf8_prefix_max(&mut trailer[63..93], al);
    }
    trailer[127] = 0xFF;
    id3.extend_from_slice(&trailer);

    Some(id3)
}

/// Parses a `raw_icy` Shoutcast metadata block and optional `station_name` into a synthetic ID3 container.
fn synthesize_icy_id3_container(raw_icy: &[u8], station_name: Option<&str>) -> Option<Vec<u8>> {
    let (stream_title, _) = crate::metadata::parse_icy_stream_block(raw_icy);
    let st = stream_title?;
    let trimmed = st.trim();
    if let Some((artist_part, title_part)) = trimmed.split_once(" - ") {
        let a = artist_part.trim();
        let t = title_part.trim();
        if !a.is_empty() && !t.is_empty() {
            return synthesize_live_id3_container(Some(t), Some(a), station_name);
        }
    }
    synthesize_live_id3_container(Some(trimmed), None, station_name)
}

/// Streaming reader wrapper that strips interleaved Shoutcast/Icecast metadata blocks at `metaint`
/// byte intervals and forwards parsed track metadata into `session_slot` and `icy_metadata`.
struct IcyDemuxReader {
    /// Underlying HTTP body reader.
    inner: Box<dyn Read + Send>,
    /// Interval in audio bytes between inline ICY metadata frames.
    metaint: usize,
    /// Remaining audio bytes before the next ICY metadata length byte.
    bytes_until_meta: usize,
    /// Shared slot populated with the active [`StreamSession`] once constructed.
    session_slot: Arc<Mutex<Option<StreamSession>>>,
    /// Last synthesized ICY ID3 container bytes for deduplication.
    latest_icy: Arc<Mutex<Option<Vec<u8>>>>,
    /// Shared ICY metadata state exposed to [`StreamingDeck`].
    icy_metadata: Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
}

impl IcyDemuxReader {
    /// Creates a new [`IcyDemuxReader`] wrapping `inner` with ICY interval `metaint` and shared
    /// metadata sinks `session_slot`, `latest_icy`, and `icy_metadata`.
    fn new(
        inner: Box<dyn Read + Send>,
        metaint: usize,
        session_slot: Arc<Mutex<Option<StreamSession>>>,
        latest_icy: Arc<Mutex<Option<Vec<u8>>>>,
        icy_metadata: Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
    ) -> Self {
        Self {
            inner,
            metaint,
            bytes_until_meta: metaint,
            session_slot,
            latest_icy,
            icy_metadata,
        }
    }

    /// Reads exactly `buf.len()` bytes from the underlying reader, returning `Ok(false)` on clean EOF.
    fn read_exact_bytes(&mut self, mut buf: &mut [u8]) -> std::io::Result<bool> {
        while !buf.is_empty() {
            match self.inner.read(buf) {
                Ok(0) => return Ok(false),
                Ok(n) => buf = &mut buf[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }
}

impl Read for IcyDemuxReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.metaint == 0 {
            return self.inner.read(out);
        }
        if self.bytes_until_meta == 0 {
            let mut len_byte = [0u8; 1];
            if !self.read_exact_bytes(&mut len_byte)? {
                return Ok(0);
            }
            let meta_len = (len_byte[0] as usize) * 16;
            if meta_len > 0 {
                let mut meta_buf = vec![0u8; meta_len];
                if !self.read_exact_bytes(&mut meta_buf)? {
                    return Ok(0);
                }
                let (stream_title, stream_url) =
                    crate::metadata::parse_icy_stream_block(&meta_buf);
                let station_name = if stream_title.is_some() || stream_url.is_some() {
                    if let Ok(mut guard) = self.icy_metadata.write() {
                        let entry = guard.get_or_insert_with(Default::default);
                        if stream_title.is_some() {
                            entry.stream_title = stream_title;
                        }
                        if stream_url.is_some() {
                            entry.stream_url = stream_url;
                        }
                        entry.station_name.clone()
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(synthesized) =
                    synthesize_icy_id3_container(&meta_buf, station_name.as_deref())
                {
                    let mut changed = true;
                    if let Ok(mut latest) = self.latest_icy.lock() {
                        if latest.as_ref() == Some(&synthesized) {
                            changed = false;
                        } else {
                            *latest = Some(synthesized.clone());
                        }
                    }
                    if changed {
                        crate::map_log!(
                            3,
                            "[ICY] Metadata parsed (length={} bytes)",
                            synthesized.len()
                        );
                        if let Ok(guard) = self.session_slot.lock() {
                            if let Some(ref session) = *guard {
                                session.set_icy_meta(&synthesized);
                            }
                        }
                    }
                }
            }
            self.bytes_until_meta = self.metaint;
        }

        let max_audio = out.len().min(self.bytes_until_meta);
        let n = self.inner.read(&mut out[..max_audio])?;
        self.bytes_until_meta -= n;
        Ok(n)
    }
}

/// Demuxed audio payload and optional leading ID3 metadata extracted from an HLS segment.
struct HlsSegmentPayload {
    /// Elementary audio stream bytes ready for the decoder session buffer.
    audio_bytes: Vec<u8>,
    /// Numeric encoding format hint (`5` = AAC/ADTS, `3` = MP3, etc.).
    format_code: i32,
    /// Optional ID3v2 tag bytes stripped from the segment head or TS timed metadata PID.
    id3_bytes: Option<Vec<u8>>,
}

/// Splits contiguous leading ID3v2 tags from `raw`, returning `(Some(id3), audio)` if present.
fn split_leading_id3v2(raw: Vec<u8>) -> (Option<Vec<u8>>, Vec<u8>) {
    let mut offset = 0usize;
    while offset + 10 <= raw.len() {
        let s = &raw[offset..];
        if &s[0..3] != b"ID3"
            || s[3] == 0xFF
            || s[4] == 0xFF
            || ((s[6] | s[7] | s[8] | s[9]) & 0x80) != 0
        {
            break;
        }
        let tag_size = (((s[6] as usize) & 0x7F) << 21)
            | (((s[7] as usize) & 0x7F) << 14)
            | (((s[8] as usize) & 0x7F) << 7)
            | ((s[9] as usize) & 0x7F);
        let footer = if (s[5] & 0x10) != 0 { 10 } else { 0 };
        let next = offset.saturating_add(10 + tag_size + footer);
        if next > raw.len() {
            break;
        }
        offset = next;
    }
    if offset > 0 {
        let id3 = raw[..offset].to_vec();
        let audio = raw[offset..].to_vec();
        (Some(id3), audio)
    } else {
        (None, raw)
    }
}

/// Combines `#EXTINF` title metadata from `raw_extinf_title` with embedded `segment_id3_bytes`
/// into `(title, artist, album)`.
fn resolve_hls_segment_tags(
    raw_extinf_title: Option<&str>,
    segment_id3_bytes: Option<&[u8]>,
) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let extinf = raw_extinf_title.and_then(crate::hls::parse_hls_extinf_metadata);
    let (id3_title, id3_artist, id3_album) = segment_id3_bytes
        .map(crate::metadata::extract_basic_id3v2_tags)
        .unwrap_or((None, None, None));

    let (ext_title, ext_artist) = match extinf {
        Some(m) => (m.title, m.artist),
        None => (None, None),
    };
    let title = ext_title.or(id3_title);
    let artist = ext_artist.or(id3_artist);
    if title.is_none() && artist.is_none() {
        None
    } else {
        Some((title, artist, id3_album))
    }
}

/// Formats optional `title` and `artist` strings into an ICY-style `"Artist - Title"` display string.
fn format_icy_stream_title(title: Option<&str>, artist: Option<&str>) -> Option<String> {
    match (title.map(str::trim).filter(|s| !s.is_empty()), artist.map(str::trim).filter(|s| !s.is_empty())) {
        (Some(t), Some(a)) => Some(format!("{} - {}", a, t)),
        (Some(t), None) => Some(t.to_string()),
        (None, Some(a)) => Some(a.to_string()),
        (None, None) => None,
    }
}

/// Updates `icy_metadata`, optional `latest_icy` deduplication cache, and `session` synthetic
/// ID3 metadata from live `title`, `artist`, `album`, and `station_url` fields.
fn update_live_metadata_state(
    icy_metadata: &Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
    session: Option<&StreamSession>,
    latest_icy: Option<&Arc<Mutex<Option<Vec<u8>>>>>,
    title: Option<&str>,
    artist: Option<&str>,
    album: Option<&str>,
    station_url: Option<&str>,
) -> bool {
    let Some(new_stream_title) = format_icy_stream_title(title, artist) else {
        return false;
    };

    let effective_album: Option<String>;
    {
        let mut guard = write_unpoisoned(icy_metadata);
        let entry = guard.get_or_insert_with(Default::default);
        if entry.station_name.is_none() {
            if let Some(a) = album.map(str::trim).filter(|s| !s.is_empty() && !is_opaque_stream_id(s)) {
                entry.station_name = Some(a.to_string());
            }
        }
        if entry.station_url.is_none() {
            if let Some(u) = station_url.map(str::trim).filter(|s| !s.is_empty()) {
                entry.station_url = Some(u.to_string());
            }
        }
        if entry.stream_title.as_deref() == Some(new_stream_title.as_str()) {
            return false;
        }
        entry.stream_title = Some(new_stream_title);
        effective_album = entry.station_name.clone();
    }

    if let Some(synthesized) = synthesize_live_id3_container(
        title,
        artist,
        effective_album.as_deref().or(album),
    ) {
        if let Some(slot) = latest_icy {
            if let Ok(mut latest) = slot.lock() {
                *latest = Some(synthesized.clone());
            }
        }
        if let Some(sess) = session {
            sess.set_icy_meta(&synthesized);
        }
        return true;
    }

    false
}

/// Demuxes an MPEG-TS segment or strips leading ID3 tags from `raw_bytes`, inferring format from
/// `seg_url`, `content_type`, and frame sync bytes.
fn demux_or_wrap_hls_segment(
    seg_url: &str,
    content_type: Option<&str>,
    raw_bytes: Vec<u8>,
) -> Option<HlsSegmentPayload> {
    if raw_bytes.is_empty() {
        return None;
    }
    if crate::hls::MpegTsDemuxer::is_mpeg_ts(&raw_bytes) {
        let demuxed = crate::hls::MpegTsDemuxer::demux_segment(&raw_bytes);
        let fmt = match demuxed.codec {
            crate::hls::TsAudioCodec::AacAdts => 5,
            crate::hls::TsAudioCodec::Mp3 => 3,
            _ => 0,
        };
        if !demuxed.audio_bytes.is_empty() {
            return Some(HlsSegmentPayload {
                audio_bytes: demuxed.audio_bytes,
                format_code: fmt,
                id3_bytes: demuxed.id3_bytes,
            });
        }
    }
    let (id3_bytes, audio_bytes) = split_leading_id3v2(raw_bytes);
    if audio_bytes.is_empty() {
        return None;
    }
    let mut fmt = infer_network_encoding_format(seg_url, content_type);
    if fmt == 0 && audio_bytes.len() >= 3 && audio_bytes[0] == 0xFF {
        if (audio_bytes[1] & 0xF6) == 0xF0 {
            fmt = 5;
        } else if (audio_bytes[1] & 0xE0) == 0xE0 {
            fmt = 3;
        }
    }
    Some(HlsSegmentPayload {
        audio_bytes,
        format_code: fmt,
        id3_bytes,
    })
}

/// Reads an entire local HLS segment file at `path` or an optional `(length, offset)` byte slice.
#[cfg(not(target_arch = "wasm32"))]
fn read_local_segment_bytes(path: &str, byte_range: Option<(u64, u64)>) -> Option<Vec<u8>> {
    if let Some((length, offset)) = byte_range {
        if length == 0 {
            return None;
        }
        let mut file = File::open(path).ok()?;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let cap = usize::try_from(length)
            .unwrap_or(1024 * 1024)
            .min(16 * 1024 * 1024);
        let mut buf = Vec::with_capacity(cap);
        file.take(length).read_to_end(&mut buf).ok()?;
        if buf.is_empty() {
            None
        } else {
            Some(buf)
        }
    } else {
        std::fs::read(path).ok().filter(|b| !b.is_empty())
    }
}

/// Fetches and demuxes an HTTP HLS segment at `seg_url` using `agent`, optional `headers`,
/// optional `(length, offset)` `byte_range`, and optional cooperative `abort_flag`.
fn fetch_hls_segment_payload(
    agent: &ureq::Agent,
    seg_url: &str,
    headers: Option<&[crate::api::types::RustHttpHeader]>,
    byte_range: Option<(u64, u64)>,
    abort_flag: Option<&Arc<AtomicBool>>,
) -> Option<HlsSegmentPayload> {
    if abort_flag.is_some_and(|f| f.load(Ordering::Acquire)) {
        return None;
    }
    let mut req = apply_http_headers(agent.get(seg_url), headers);
    if let Some((length, offset)) = byte_range {
        if length == 0 {
            return None;
        }
        let end_inclusive = offset.saturating_add(length - 1);
        let range_hdr = format!("bytes={}-{}", offset, end_inclusive);
        req = req.header("Range", &range_hdr);
        #[cfg(target_arch = "wasm32")]
        {
            req = req.header(crate::net::wasm_ureq_protocol::HDR_RANGE_OPTIONAL, "1");
        }
    }
    if let Some(flag) = abort_flag {
        req = with_wasm_abort(req, flag);
    }
    let res = match req.call() {
        Ok(r) => r,
        Err(e) => {
            crate::map_log!(4, "[HLS] segment fetch failed for {}: {}", seg_url, e);
            return None;
        }
    };
    let status = res.status().as_u16();
    let content_type = response_header_str(&res, "content-type").map(|s| s.to_string());
    let raw_bytes = if let Some((length, offset)) = byte_range {
        let mut buf = Vec::new();
        if status == 206 {
            res.into_body()
                .into_reader()
                .take(length)
                .read_to_end(&mut buf)
                .ok()?;
            buf
        } else {
            let max_read = offset.saturating_add(length);
            res.into_body()
                .into_reader()
                .take(max_read)
                .read_to_end(&mut buf)
                .ok()?;
            crate::hls::slice_byte_range(&buf, length, offset)?
        }
    } else {
        let mut buf = Vec::new();
        res.into_body().into_reader().read_to_end(&mut buf).ok()?;
        buf
    };
    demux_or_wrap_hls_segment(seg_url, content_type.as_deref(), raw_bytes)
}

/// Fetches an `.m3u8` playlist from `url` via `agent`, optional `headers`, and optional `abort_flag`,
/// returning `(bytes, final_url)` or an optional HTTP status code on failure.
fn fetch_playlist_bytes_with_status(
    agent: &ureq::Agent,
    url: &str,
    headers: Option<&[crate::api::types::RustHttpHeader]>,
    abort_flag: Option<&Arc<AtomicBool>>,
) -> Result<(Vec<u8>, String), Option<u16>> {
    /// Hard size cap (2 MB) for downloaded M3U8 playlist manifests.
    const MAX_PLAYLIST_BYTES: u64 = 2 * 1024 * 1024;
    if abort_flag.is_some_and(|f| f.load(Ordering::Acquire)) {
        return Err(None);
    }
    let mut req = apply_http_headers(agent.get(url), headers);
    if let Some(flag) = abort_flag {
        req = with_wasm_abort(req, flag);
    }
    let res = req.call().map_err(|e| match e {
        ureq::Error::StatusCode(code) => Some(code),
        _ => None,
    })?;
    let final_url = response_final_url(&res, url);
    let mut bytes = Vec::new();
    res.into_body()
        .into_reader()
        .take(MAX_PLAYLIST_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| None)?;
    if bytes.is_empty() {
        return Err(None);
    }
    Ok((bytes, final_url))
}

/// Transport backend used by HLS playlist opening and segment streaming.
#[derive(Clone)]
enum HlsFetchBackend {
    /// Remote HTTP/HTTPS transport backed by a `ureq::Agent`.
    Network {
        /// Shared HTTP agent instance.
        agent: Arc<ureq::Agent>,
        /// Optional custom HTTP request headers.
        headers: Option<Vec<crate::api::types::RustHttpHeader>>,
        /// Optional cooperative abort flag checked by HTTP requests.
        abort_flag: Option<Arc<AtomicBool>>,
    },
    /// Native local filesystem HLS playback.
    #[cfg(not(target_arch = "wasm32"))]
    LocalFile,
    /// Web Origin Private File System (OPFS) HLS playback.
    #[cfg(target_arch = "wasm32")]
    Opfs,
    /// Dart-resolved custom URI/content-provider backend.
    DartResolved {
        /// Registry bridging synchronous Rust resolution calls to Dart.
        resolver: Arc<DartResolveRegistry>,
        /// Optional HTTP request headers forwarded to the Dart resolver.
        headers: Option<Vec<crate::api::types::RustHttpHeader>>,
    },
}

impl HlsFetchBackend {
    /// Returns a clone bound to `abort_flag` for cooperative cancellation.
    fn with_abort_flag(&self, abort_flag: Arc<AtomicBool>) -> Self {
        match self {
            Self::Network { agent, headers, .. } => Self::Network {
                agent: agent.clone(),
                headers: headers.clone(),
                abort_flag: Some(abort_flag),
            },
            other => other.clone(),
        }
    }

    /// Clones this backend for long-lived background streaming with a dedicated streaming HTTP
    /// agent and cooperative `abort_flag`.
    fn to_streaming_backend_with_abort(&self, abort_flag: Arc<AtomicBool>) -> Self {
        match self {
            Self::Network { headers, .. } => Self::Network {
                agent: Arc::new(build_network_agent()),
                headers: headers.clone(),
                abort_flag: Some(abort_flag),
            },
            #[cfg(not(target_arch = "wasm32"))]
            Self::LocalFile => Self::LocalFile,
            #[cfg(target_arch = "wasm32")]
            Self::Opfs => Self::Opfs,
            Self::DartResolved { resolver, headers } => Self::DartResolved {
                resolver: resolver.clone(),
                headers: headers.clone(),
            },
        }
    }

    /// Returns `true` if this backend fetches playlists and segments over remote HTTP.
    fn is_remote_http(&self) -> bool {
        match self {
            Self::Network { .. } => true,
            #[cfg(not(target_arch = "wasm32"))]
            Self::LocalFile => false,
            #[cfg(target_arch = "wasm32")]
            Self::Opfs => false,
            Self::DartResolved { .. } => false,
        }
    }

    /// Fetches playlist bytes from `url`, returning `(bytes, resolved_url)` or a `MAP_ERROR_*` code.
    ///
    /// # Errors
    ///
    /// Returns `MAP_ERROR_FILE_NOT_FOUND`, `MAP_ERROR_ACCESS_DENIED`, `MAP_ERROR_DECODE_FAILED`,
    /// or `MAP_ERROR_UNSUPPORTED` if the playlist cannot be retrieved.
    fn fetch_playlist_resolved(&self, url: &str) -> Result<(Vec<u8>, String), i32> {
        match self {
            Self::Network {
                agent,
                headers,
                abort_flag,
            } => {
                match fetch_playlist_bytes_with_status(
                    agent,
                    url,
                    headers.as_deref(),
                    abort_flag.as_ref(),
                ) {
                    Ok(res) => Ok(res),
                    Err(Some(code)) => {
                        crate::map_log!(2, "[HLS] playlist fetch HTTP {} for {}", code, url);
                        Err(if code == 404 {
                            MAP_ERROR_FILE_NOT_FOUND
                        } else if code == 401 || code == 403 {
                            MAP_ERROR_ACCESS_DENIED
                        } else {
                            MAP_ERROR_DECODE_FAILED
                        })
                    }
                    Err(None) => {
                        crate::map_log!(2, "[HLS] playlist fetch failed for {}", url);
                        Err(MAP_ERROR_DECODE_FAILED)
                    }
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::LocalFile => std::fs::read(url)
                .map(|b| (b, url.to_string()))
                .map_err(|e| {
                    crate::map_log!(2, "[HLS] local playlist read failed for {}: {}", url, e);
                    MAP_ERROR_FILE_NOT_FOUND
                }),
            #[cfg(target_arch = "wasm32")]
            Self::Opfs => {
                let parsed = crate::opfs::parse_opfs_path_strict(url).map_err(|(code, msg)| {
                    crate::map_log!(2, "[HLS] OPFS playlist path invalid '{}': {}", url, msg);
                    code
                })?;
                crate::opfs::opfs_read_all_bytes(&parsed.canonical, 16 * 1024 * 1024)
                    .map(|b| (b, parsed.canonical))
                    .map_err(|(code, msg)| {
                        crate::map_log!(2, "[HLS] OPFS playlist read failed '{}': {}", url, msg);
                        code
                    })
            }
            Self::DartResolved { resolver, headers } => {
                let resolved = resolver
                    .resolve(url, headers.as_deref(), None)
                    .map_err(|f| {
                        crate::map_log!(2, "[HLS] Dart playlist resolve failed '{}': {}", url, f.message);
                        f.code
                    })?;
                Self::read_resolved_bytes(resolved).map(|b| (b, url.to_string()))
            }
        }
    }

    /// Fetches raw playlist bytes from `url`.
    ///
    /// # Errors
    ///
    /// Propagates any `MAP_ERROR_*` code from [`Self::fetch_playlist_resolved`].
    fn fetch_playlist(&self, url: &str) -> Result<Vec<u8>, i32> {
        self.fetch_playlist_resolved(url).map(|(b, _)| b)
    }

    /// Materializes a [`ResolvedCoreSource`] `resolved` into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns a `MAP_ERROR_*` code if the resolved source cannot be read or is a streaming source.
    fn read_resolved_bytes(resolved: ResolvedCoreSource) -> Result<Vec<u8>, i32> {
        match resolved {
            ResolvedCoreSource::Bytes { data, .. } => Ok(data),
            #[cfg(not(target_arch = "wasm32"))]
            ResolvedCoreSource::Path(path) => {
                std::fs::read(&path).map_err(|_| MAP_ERROR_FILE_NOT_FOUND)
            }
            #[cfg(target_arch = "wasm32")]
            ResolvedCoreSource::Path(_path) => Err(MAP_ERROR_UNSUPPORTED),
            ResolvedCoreSource::Url(url) => {
                let agent = build_network_agent();
                let res = agent.get(&url).call().map_err(|_| MAP_ERROR_FILE_NOT_FOUND)?;
                let mut bytes = Vec::new();
                res.into_body()
                    .into_reader()
                    .read_to_end(&mut bytes)
                    .map_err(|_| MAP_ERROR_DECODE_FAILED)?;
                Ok(bytes)
            }
            #[cfg(unix)]
            ResolvedCoreSource::Fd { file, offset, length, .. } => {
                match ResolvedCoreSource::open_fd_slice(file, offset, length) {
                    Ok(FdOpenOutcome::Sequential { mut reader, .. }) => {
                        crate::buffer::read_sequential_bounded(&mut *reader, 16 * 1024 * 1024)
                            .map_err(|_| MAP_ERROR_FILE_NOT_FOUND)
                    }
                    Ok(FdOpenOutcome::Seekable(mut src)) => {
                        let mut b = Vec::new();
                        src.read_to_end(&mut b).map_err(|_| MAP_ERROR_FILE_NOT_FOUND)?;
                        Ok(b)
                    }
                    Err(_) => Err(MAP_ERROR_FILE_NOT_FOUND),
                }
            }
            #[cfg(not(unix))]
            ResolvedCoreSource::Fd { .. } => Err(MAP_ERROR_UNSUPPORTED),
            ResolvedCoreSource::Sequential { mut reader, .. } => {
                crate::buffer::read_sequential_bounded(&mut *reader, 16 * 1024 * 1024)
                    .map_err(|_| MAP_ERROR_FILE_NOT_FOUND)
            }
            ResolvedCoreSource::CustomStream { .. } => Err(MAP_ERROR_UNSUPPORTED),
            ResolvedCoreSource::Error { code, .. } => Err(code),
        }
    }

    /// Fetches and demuxes a single HLS segment from `seg_url` with optional `(length, offset)` `byte_range`.
    fn fetch_segment_payload(
        &self,
        seg_url: &str,
        byte_range: Option<(u64, u64)>,
    ) -> Option<HlsSegmentPayload> {
        match self {
            Self::Network {
                agent,
                headers,
                abort_flag,
            } => fetch_hls_segment_payload(
                agent,
                seg_url,
                headers.as_deref(),
                byte_range,
                abort_flag.as_ref(),
            ),
            #[cfg(not(target_arch = "wasm32"))]
            Self::LocalFile => {
                let raw_bytes = read_local_segment_bytes(seg_url, byte_range)?;
                demux_or_wrap_hls_segment(seg_url, None, raw_bytes)
            }
            #[cfg(target_arch = "wasm32")]
            Self::Opfs => {
                let parsed = crate::opfs::parse_opfs_path_strict(seg_url).ok()?;
                let raw_bytes = crate::opfs::opfs_read_range(&parsed.canonical, byte_range)?;
                demux_or_wrap_hls_segment(&parsed.canonical, None, raw_bytes)
            }
            Self::DartResolved { resolver, headers } => {
                let resolved = resolver.resolve(seg_url, headers.as_deref(), None).ok()?;
                let all_bytes = Self::read_resolved_bytes(resolved).ok()?;
                let sliced = if let Some((length, offset)) = byte_range {
                    crate::hls::slice_byte_range(&all_bytes, length, offset)?
                } else {
                    all_bytes
                };
                demux_or_wrap_hls_segment(seg_url, None, sliced)
            }
        }
    }

    /// Fetches elementary audio bytes and format code for `seg_url` and optional `byte_range`.
    fn fetch_segment_audio(
        &self,
        seg_url: &str,
        byte_range: Option<(u64, u64)>,
    ) -> Option<(Vec<u8>, i32)> {
        self.fetch_segment_payload(seg_url, byte_range)
            .map(|p| (p.audio_bytes, p.format_code))
    }
}

/// Streams `audio_bytes` into `session` in bounded chunks while checking `abort`, `dec_running`,
/// and optional `vod_epoch` staleness.
fn feed_hls_audio_chunked(
    session: &StreamSession,
    audio_bytes: &[u8],
    abort: &AtomicBool,
    dec_running: &AtomicBool,
    vod_epoch: Option<(&crate::buffer::HlsVodState, u64)>,
) -> bool {
    /// Maximum chunk size (32 KB) fed per `StreamSession::feed_chunk` iteration.
    const FEED_CHUNK_BYTES: usize = 32768;
    let is_cancelled = || {
        abort.load(Ordering::Acquire)
            || !dec_running.load(Ordering::Acquire)
            || vod_epoch.is_some_and(|(v, ep)| v.is_epoch_stale(ep))
    };
    let mut offset = 0;
    while offset < audio_bytes.len() && !is_cancelled() {
        let step_end = (offset + FEED_CHUNK_BYTES).min(audio_bytes.len());
        match session.feed_chunk(&audio_bytes[offset..step_end]) {
            Ok(0) => {
                session.wait_for_free_space(step_end - offset, Duration::from_millis(250));
            }
            Ok(written) => offset += written,
            Err(crate::buffer::BufferError::Busy) => {
                session.wait_for_free_space(step_end - offset, Duration::from_millis(250));
            }
            Err(_) => return false,
        }
    }
    !abort.load(Ordering::Acquire) && dec_running.load(Ordering::Acquire)
}

/// Sleeps for `duration` in 50 ms slices, returning `false` early if `abort` or `!dec_running` triggers.
fn sleep_interruptible(duration: Duration, abort: &AtomicBool, dec_running: &AtomicBool) -> bool {
    let deadline = MonotonicInstant::now() + duration;
    loop {
        if abort.load(Ordering::Acquire) || !dec_running.load(Ordering::Acquire) {
            return false;
        }
        let now = MonotonicInstant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

/// Demand-driven HLS VOD segment feeder loop reading from `backend` into `session` according to
/// `vod` actions until `abort_stream` or `!decoder_running`.
fn run_hls_vod_streamer(
    session: StreamSession,
    abort_stream: Arc<AtomicBool>,
    decoder_running: Arc<AtomicBool>,
    backend: HlsFetchBackend,
    vod: Arc<crate::buffer::HlsVodState>,
) {
    use crate::buffer::VodAction;
    let a_start = vod.audio_start_offset();
    let total_dur = vod.total_duration_ms();
    crate::map_log!(
        3,
        "[HLS_VOD] streamer started (audio_start={}, total_dur={}ms)",
        a_start,
        total_dur
    );

    while !abort_stream.load(Ordering::Acquire) && decoder_running.load(Ordering::Acquire) {
        if let Some((seg_idx, epoch, seg_start_ms)) = vod.take_pending_jump() {
            crate::map_log!(
                4,
                "[HLS_VOD] jump accepted seg_idx={} epoch={} start_ms={}",
                seg_idx,
                epoch,
                seg_start_ms
            );
            session.flush(a_start);
            session.reset_hls_vod_window(a_start, seg_start_ms, total_dur);
            vod.mark_jump_accepted(epoch);
            continue;
        }

        match vod.next_action() {
            VodAction::JumpPending => continue,
            VodAction::FetchSegment(seg_idx, epoch) => {
                let Some(seg) = vod.segment(seg_idx).cloned() else {
                    vod.mark_eof_sent(epoch);
                    session.mark_eof();
                    continue;
                };
                let bytes_opt = vod.get_cached_segment(seg_idx).or_else(|| {
                    let (fetched, _) = backend.fetch_segment_audio(&seg.url, seg.byte_range)?;
                    vod.put_cached_segment(seg_idx, fetched.clone());
                    Some(fetched)
                });
                let Some(audio_bytes) = bytes_opt else {
                    if abort_stream.load(Ordering::Acquire) || !decoder_running.load(Ordering::Acquire) {
                        return;
                    }
                    crate::map_log!(
                        2,
                        "[HLS_VOD] segment {} fetch failed ({}), retrying",
                        seg_idx,
                        seg.url
                    );
                    if !sleep_interruptible(
                        Duration::from_millis(40),
                        &abort_stream,
                        &decoder_running,
                    ) {
                        return;
                    }
                    continue;
                };
                if vod.is_epoch_stale(epoch) {
                    continue;
                }
                let payload = if a_start > 0 && seg_idx == 0 && audio_bytes.len() > a_start as usize
                {
                    &audio_bytes[a_start as usize..]
                } else {
                    &audio_bytes[..]
                };
                if let Some((end_byte, end_ms)) =
                    vod.commit_segment_span(epoch, seg_idx, payload.len(), seg.duration_ms)
                {
                    session.push_segment_anchor(end_byte, end_ms);
                    if !feed_hls_audio_chunked(
                        &session,
                        payload,
                        &abort_stream,
                        &decoder_running,
                        Some((&vod, epoch)),
                    ) {
                        return;
                    }
                }
            }
            VodAction::Eof {
                already_marked,
                current_epoch,
            } => {
                if !already_marked {
                    crate::map_log!(4, "[HLS_VOD] reached EOF (epoch={})", current_epoch);
                    session.mark_eof();
                    vod.mark_eof_sent(current_epoch);
                }
                vod.wait_for_demand(Duration::from_millis(35));
            }
            VodAction::Sleep => {
                vod.wait_for_demand(Duration::from_millis(35));
            }
        }
    }
    crate::map_log!(4, "[HLS_VOD] streamer exiting");
}

/// Spawns the background HLS streamer thread for either VOD (`vod_state` = `Some`) or live
/// playlist polling (`tracker`, `pending_targets`, `initial_cum_bytes`, `initial_cum_ms`),
/// feeding `session` via `backend` and updating `icy_metadata` for `source_url` until
/// `abort_stream` or `!decoder_running`.
#[allow(clippy::too_many_arguments)]
fn spawn_hls_streamer_thread(
    session: StreamSession,
    abort_stream: Arc<AtomicBool>,
    decoder_running: Arc<AtomicBool>,
    backend: HlsFetchBackend,
    mut tracker: crate::hls::HlsPlaylistTracker,
    mut pending_targets: Vec<crate::hls::HlsSegmentTarget>,
    initial_cum_bytes: u64,
    initial_cum_ms: i64,
    vod_state: Option<Arc<crate::buffer::HlsVodState>>,
    icy_metadata: Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
    source_url: String,
) {
    let max_unchanged: u32 = if backend.is_remote_http() { 12 } else { 3 };
    /// Maximum consecutive playlist reload failures before marking live HLS EOF.
    const MAX_RELOAD_ERRORS: u32 = 5;

    if let Err(e) = thread::Builder::new()
        .name("miniaudio-hls-streamer".to_string())
        .spawn(move || {
            let _priority_guard = crate::sync::apply_current_thread_priority(
                crate::sync::ThreadPriority::Normal,
            );
            if let Some(vod) = vod_state {
                run_hls_vod_streamer(session, abort_stream, decoder_running, backend, vod);
                return;
            }
            crate::map_log!(3, "[HLS] live streamer started for {}", source_url);
            let mut consecutive_unchanged = 0u32;
            let mut consecutive_errors = 0u32;
            let mut last_reload_had_new = true;
            let mut cum_bytes = initial_cum_bytes;
            let mut cum_ms = initial_cum_ms;

            loop {
                for target in pending_targets.drain(..) {
                    if abort_stream.load(Ordering::Acquire)
                        || !decoder_running.load(Ordering::Acquire)
                    {
                        return;
                    }
                    if let Some(payload) =
                        backend.fetch_segment_payload(&target.url, target.byte_range)
                    {
                        if let Some((title, artist, album)) = resolve_hls_segment_tags(
                            target.title.as_deref(),
                            payload.id3_bytes.as_deref(),
                        ) {
                            update_live_metadata_state(
                                &icy_metadata,
                                Some(&session),
                                None,
                                title.as_deref(),
                                artist.as_deref(),
                                album.as_deref(),
                                Some(&source_url),
                            );
                        }
                        cum_bytes = cum_bytes.saturating_add(payload.audio_bytes.len() as u64);
                        cum_ms = cum_ms.saturating_add(target.duration_ms as i64);
                        session.push_segment_anchor(cum_bytes, cum_ms);
                        if !feed_hls_audio_chunked(
                            &session,
                            &payload.audio_bytes,
                            &abort_stream,
                            &decoder_running,
                            None,
                        ) {
                            return;
                        }
                    } else {
                        crate::map_log!(2, "[HLS] live segment fetch skipped: {}", target.url);
                    }
                }

                if !tracker.is_live() {
                    crate::map_log!(3, "[HLS] playlist ended (#EXT-X-ENDLIST); marking EOF");
                    session.mark_eof();
                    return;
                }

                let wait_dur = tracker.poll_interval(last_reload_had_new);
                if !sleep_interruptible(wait_dur, &abort_stream, &decoder_running) {
                    return;
                }

                match backend.fetch_playlist(tracker.base_media_url()) {
                    Ok(playlist_bytes) => {
                        match crate::hls::M3u8Parser::parse(&playlist_bytes) {
                            Ok(crate::hls::ParsedHlsPlaylist::Media {
                                is_live,
                                target_duration,
                                media_sequence,
                                segments,
                                ..
                            }) => {
                                consecutive_errors = 0;
                                let new_targets = tracker.ingest_media_playlist(
                                    media_sequence,
                                    is_live,
                                    target_duration,
                                    &segments,
                                );
                                if new_targets.is_empty() {
                                    last_reload_had_new = false;
                                    consecutive_unchanged += 1;
                                    if !tracker.is_live() {
                                        crate::map_log!(3, "[HLS] playlist reached ENDLIST; marking EOF");
                                        session.mark_eof();
                                        return;
                                    }
                                    if consecutive_unchanged >= max_unchanged {
                                        crate::map_log!(
                                            2,
                                            "[HLS] live playlist unchanged for {} polls; marking EOF",
                                            consecutive_unchanged
                                        );
                                        session.mark_eof();
                                        return;
                                    }
                                } else {
                                    last_reload_had_new = true;
                                    consecutive_unchanged = 0;
                                    pending_targets = new_targets;
                                }
                            }
                            Ok(crate::hls::ParsedHlsPlaylist::Master { .. }) | Err(_) => {
                                last_reload_had_new = false;
                                consecutive_errors += 1;
                            }
                        }
                    }
                    Err(_) => {
                        last_reload_had_new = false;
                        consecutive_errors += 1;
                    }
                }

                if consecutive_errors >= MAX_RELOAD_ERRORS {
                    crate::map_log!(
                        1,
                        "[HLS] live manifest reload failed {} times; marking EOF",
                        consecutive_errors
                    );
                    session.mark_eof();
                    return;
                }
            }
        }) {
        crate::map_log!(1, "[HLS] failed to spawn streamer thread: {:?}", e);
    }
}

/// Companion HLS playlist endpoints used to poll `#EXTINF` track metadata for live radio streams.
struct CompanionHlsState {
    /// Optional master playlist URL used to refresh expiring media playlist tokens.
    master_url: Option<String>,
    /// Active media playlist URL polled for segment `#EXTINF` metadata.
    media_url: String,
    /// Target segment duration in seconds governing poll cadence.
    target_duration_secs: f64,
}

/// Scans `segments` in reverse order and returns the newest valid `#EXTINF` metadata entry.
fn extract_newest_hls_extinf_meta(
    segments: &[crate::hls::SegmentInfo],
) -> Option<crate::hls::HlsExtinfMetadata> {
    segments
        .iter()
        .rev()
        .find_map(|seg| seg.title.as_deref().and_then(crate::hls::parse_hls_extinf_metadata))
}

/// Probes `candidate_urls` via `agent`, optional `headers`, `cancel`, and optional `abort_flag`
/// to discover a valid companion HLS playlist state and initial `#EXTINF` metadata.
fn resolve_companion_hls_state(
    agent: &ureq::Agent,
    candidate_urls: &[String],
    headers: Option<&[crate::api::types::RustHttpHeader]>,
    cancel: Option<&CancelToken>,
    abort_flag: Option<&Arc<AtomicBool>>,
) -> Option<(CompanionHlsState, Option<crate::hls::HlsExtinfMetadata>)> {
    for candidate in candidate_urls {
        if cancel.is_some_and(|c| c.is_cancelled())
            || abort_flag.is_some_and(|f| f.load(Ordering::Acquire))
        {
            return None;
        }
        let Ok((bytes, resolved_url)) =
            fetch_playlist_bytes_with_status(agent, candidate, headers, abort_flag)
        else {
            continue;
        };
        match crate::hls::M3u8Parser::parse(&bytes) {
            Ok(crate::hls::ParsedHlsPlaylist::Master { variants }) => {
                let Some(first_var) = variants.first() else {
                    continue;
                };
                if cancel.is_some_and(|c| c.is_cancelled())
                    || abort_flag.is_some_and(|f| f.load(Ordering::Acquire))
                {
                    return None;
                }
                let media_url = crate::hls::resolve_hls_uri(&resolved_url, &first_var.uri);
                let Ok((media_bytes, resolved_media_url)) =
                    fetch_playlist_bytes_with_status(agent, &media_url, headers, abort_flag)
                else {
                    continue;
                };
                if let Ok(crate::hls::ParsedHlsPlaylist::Media {
                    target_duration,
                    segments,
                    ..
                }) = crate::hls::M3u8Parser::parse(&media_bytes)
                {
                    let meta = extract_newest_hls_extinf_meta(&segments);
                    return Some((
                        CompanionHlsState {
                            master_url: Some(resolved_url),
                            media_url: resolved_media_url,
                            target_duration_secs: target_duration as f64,
                        },
                        meta,
                    ));
                }
            }
            Ok(crate::hls::ParsedHlsPlaylist::Media {
                target_duration,
                segments,
                ..
            }) => {
                let meta = extract_newest_hls_extinf_meta(&segments);
                return Some((
                    CompanionHlsState {
                        master_url: None,
                        media_url: resolved_url,
                        target_duration_secs: target_duration as f64,
                    },
                    meta,
                ));
            }
            Err(_) => {}
        }
    }
    None
}

/// Spawns a background poller updating `icy_metadata` and `session` from a companion HLS playlist
/// described by `state` using optional `headers` for `source_url` until `abort_stream` or `!decoder_running`.
fn spawn_hls_metadata_sidecar_poller(
    session: StreamSession,
    abort_stream: Arc<AtomicBool>,
    decoder_running: Arc<AtomicBool>,
    icy_metadata: Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
    mut state: CompanionHlsState,
    headers: Option<Vec<crate::api::types::RustHttpHeader>>,
    source_url: String,
) {
    /// Maximum consecutive poll errors before shutting down the companion metadata poller.
    const MAX_ERRORS: u32 = 10;
    crate::map_log!(
        4,
        "[HLS_META] companion metadata poller started for {} (media={})",
        source_url,
        state.media_url
    );
    if let Err(e) = thread::Builder::new()
        .name("miniaudio-hls-meta-poller".to_string())
        .spawn(move || {
            let _priority_guard = crate::sync::apply_current_thread_priority(
                crate::sync::ThreadPriority::Low,
            );
            let agent = build_metadata_probe_agent();
            let mut consecutive_errors = 0u32;

            loop {
                let wait_secs = if state.target_duration_secs.is_finite() {
                    state.target_duration_secs.clamp(3.0, 6.0)
                } else {
                    4.0
                };
                if !sleep_interruptible(
                    Duration::from_secs_f64(wait_secs),
                    &abort_stream,
                    &decoder_running,
                ) {
                    return;
                }

                let mut failed_status: Option<u16> = None;
                let mut had_error = false;
                match fetch_playlist_bytes_with_status(
                    &agent,
                    &state.media_url,
                    headers.as_deref(),
                    Some(&abort_stream),
                ) {
                    Ok((bytes, _)) => match crate::hls::M3u8Parser::parse(&bytes) {
                        Ok(crate::hls::ParsedHlsPlaylist::Media {
                            target_duration,
                            segments,
                            ..
                        }) => {
                            consecutive_errors = 0;
                            if target_duration > 0.0 {
                                state.target_duration_secs = target_duration as f64;
                            }
                            if let Some(meta) = extract_newest_hls_extinf_meta(&segments) {
                                update_live_metadata_state(
                                    &icy_metadata,
                                    Some(&session),
                                    None,
                                    meta.title.as_deref(),
                                    meta.artist.as_deref(),
                                    None,
                                    Some(&source_url),
                                );
                            }
                        }
                        Ok(crate::hls::ParsedHlsPlaylist::Master { .. }) | Err(_) => {
                            had_error = true;
                        }
                    },
                    Err(status_opt) => {
                        had_error = true;
                        failed_status = status_opt;
                    }
                }

                if had_error {
                    consecutive_errors += 1;
                    let should_refresh_master = matches!(failed_status, Some(403 | 404 | 410))
                        || consecutive_errors == 3;
                    if should_refresh_master {
                        if let Some(ref master_url) = state.master_url {
                            if let Some((new_state, meta_opt)) = resolve_companion_hls_state(
                                &agent,
                                std::slice::from_ref(master_url),
                                headers.as_deref(),
                                None,
                                Some(&abort_stream),
                            ) {
                                crate::map_log!(
                                    4,
                                    "[HLS_META] refreshed companion master playlist -> {}",
                                    new_state.media_url
                                );
                                state = new_state;
                                consecutive_errors = 0;
                                if let Some(meta) = meta_opt {
                                    update_live_metadata_state(
                                        &icy_metadata,
                                        Some(&session),
                                        None,
                                        meta.title.as_deref(),
                                        meta.artist.as_deref(),
                                        None,
                                        Some(&source_url),
                                    );
                                }
                                continue;
                            }
                        }
                    }
                    if consecutive_errors >= MAX_ERRORS {
                        crate::map_log!(
                            2,
                            "[HLS_META] companion metadata poller stopped after {} consecutive errors for {}",
                            consecutive_errors,
                            source_url
                        );
                        return;
                    }
                }
            }
        }) {
        crate::map_log!(2, "[HLS_META] failed to spawn metadata poller: {:?}", e);
    }
}

/// Fetches an HTTP byte range `[start, end_inclusive]` from `url` using `agent`, optional
/// `headers`, and optional cooperative `abort_flag`.
///
/// # Errors
///
/// Returns [`RangeFetchError::CorsRangeBlocked`], [`RangeFetchError::Status`], or
/// [`RangeFetchError::Transient`] if the server does not return a valid `206 Partial Content` slice.
fn fetch_range_bytes_status(
    agent: &ureq::Agent,
    url: &str,
    headers: Option<&[crate::api::types::RustHttpHeader]>,
    start: i64,
    end_inclusive: i64,
    abort_flag: Option<&Arc<AtomicBool>>,
) -> Result<Vec<u8>, RangeFetchError> {
    if start < 0 || end_inclusive < start || abort_flag.is_some_and(|f| f.load(Ordering::Acquire))
    {
        return Err(RangeFetchError::Transient);
    }
    let range_hdr = format!("bytes={}-{}", start, end_inclusive);
    let mut req = apply_http_headers(agent.get(url), headers).header("Range", &range_hdr);
    if let Some(flag) = abort_flag {
        req = with_wasm_abort(req, flag);
    }
    let res = req.call().map_err(|err| {
        if is_cors_range_blocked_err(&err) {
            RangeFetchError::CorsRangeBlocked
        } else if let ureq::Error::StatusCode(code) = err {
            RangeFetchError::Status(code)
        } else {
            RangeFetchError::Transient
        }
    })?;
    let status = res.status().as_u16();
    if status != 206 {
        return Err(RangeFetchError::Status(status));
    }
    let expected = (end_inclusive - start + 1) as usize;
    let mut buf = Vec::with_capacity(expected.min(4 * 1024 * 1024));
    res.into_body()
        .into_reader()
        .take(expected as u64)
        .read_to_end(&mut buf)
        .map_err(|_| RangeFetchError::Transient)?;
    if buf.is_empty() && expected > 0 {
        return Err(RangeFetchError::Transient);
    }
    Ok(buf)
}

/// Fetches an exact byte range `[start, end_inclusive]` from `url` via `agent`, `headers`, and
/// optional `abort_flag`, returning `None` unless the returned byte count equals `end_inclusive - start + 1`.
fn fetch_range_bytes(
    agent: &ureq::Agent,
    url: &str,
    headers: Option<&[crate::api::types::RustHttpHeader]>,
    start: i64,
    end_inclusive: i64,
    abort_flag: Option<&Arc<AtomicBool>>,
) -> Option<Vec<u8>> {
    let expected = (end_inclusive - start + 1).max(0) as usize;
    fetch_range_bytes_status(agent, url, headers, start, end_inclusive, abort_flag)
        .ok()
        .filter(|buf| buf.len() == expected)
}

/// Callback reopening a finite sequential stream at byte 0 during backward seeks.
type ReopenSequentialFn = Box<dyn Fn() -> Result<Box<dyn Read + Send>, i32> + Send>;

/// Prefetches initial container header and audio probe bytes from a progressive sequential
/// `reader`, avoiding blocking indefinitely on live pipes or buffering unbounded data.
///
/// Returns `(bytes, was_aborted, reached_eof, had_io_error)`.
fn prefetch_sequential_initial_bytes(
    reader: &mut dyn Read,
    total_bytes: Option<u64>,
    cancel: Option<&CancelToken>,
) -> (Vec<u8>, bool, bool, bool) {
    const FINITE_BASE_PROBE_BYTES: usize = 64 * 1024;
    const MAX_ID3_PROBE_BYTES: usize = 512 * 1024;
    const LIVE_MIN_CLASSIFIED_BYTES: usize = 8 * 1024;
    const LIVE_FALLBACK_PROBE_BYTES: usize = 32 * 1024;

    let is_live = total_bytes.is_none();
    let mut target_bytes = if is_live {
        LIVE_FALLBACK_PROBE_BYTES
    } else {
        FINITE_BASE_PROBE_BYTES
    };
    let mut initial_data = Vec::with_capacity(target_bytes.min(65536));
    let mut scratch = [0u8; 8192];
    let mut reached_eof = false;
    let mut had_io_error = false;

    while initial_data.len() < target_bytes {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return (Vec::new(), true, false, false);
        }
        let want = (target_bytes - initial_data.len()).min(scratch.len());
        match reader.read(&mut scratch[..want]) {
            Ok(0) => {
                reached_eof = true;
                break;
            }
            Ok(n) => {
                initial_data.extend_from_slice(&scratch[..n]);
                if initial_data.len() >= 10 && &initial_data[..3] == b"ID3" {
                    let tag_size = (((initial_data[6] & 0x7f) as usize) << 21)
                        | (((initial_data[7] & 0x7f) as usize) << 14)
                        | (((initial_data[8] & 0x7f) as usize) << 7)
                        | ((initial_data[9] & 0x7f) as usize);
                    let desired = (10 + tag_size + 32 * 1024).min(MAX_ID3_PROBE_BYTES);
                    target_bytes = target_bytes.max(desired);
                }
                if is_live && initial_data.len() >= LIVE_MIN_CLASSIFIED_BYTES {
                    let (_, b) = StreamClassifier::detect_head_boundary(&initial_data, -1);
                    if b.container != crate::decoder::ContainerFormat::Unknown {
                        break;
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                crate::map_log!(
                    1,
                    "[SEQ_STREAM] initial read error after {} bytes: {}",
                    initial_data.len(),
                    e
                );
                had_io_error = initial_data.is_empty();
                break;
            }
        }
    }

    (initial_data, false, reached_eof, had_io_error)
}

/// Spawns the background feeder thread for progressive sequential readers (Android JNI
/// `InputStream`, non-seekable pipe FDs, or compressed NDK assets) using fixed $O(1)$
/// ring-buffer memory and optional finite-stream rewind support.
fn spawn_sequential_streamer_thread(
    mut reader: Box<dyn Read + Send>,
    session: StreamSession,
    abort_stream: Arc<AtomicBool>,
    decoder_running: Arc<AtomicBool>,
    total_bytes: Option<u64>,
    is_live: bool,
    reopen_fn: Option<ReopenSequentialFn>,
) {
    crate::map_log!(
        3,
        "[SEQ_STREAM] thread started (is_live={}, total_bytes={:?}, can_reopen={})",
        is_live,
        total_bytes,
        reopen_fn.is_some()
    );
    let session_fallback = session.clone();
    if let Err(e) = thread::Builder::new()
        .name("miniaudio-seq-streamer".to_string())
        .spawn(move || {
            let _priority_guard = crate::sync::apply_current_thread_priority(
                crate::sync::ThreadPriority::Normal,
            );
            session.body.set_push_streaming(true);
            let mut chunk = vec![0u8; 32768];
            let mut reopen_failures = 0u32;
            let mut stream_pos = session.range_end();

            while !abort_stream.load(Ordering::Relaxed) && decoder_running.load(Ordering::Relaxed) {
                if session.is_eof() {
                    session.body.set_push_streaming(false);
                    if is_live {
                        break;
                    }
                    if session.is_eof()
                        && !abort_stream.load(Ordering::Relaxed)
                        && decoder_running.load(Ordering::Relaxed)
                    {
                        session.wait_signal(Duration::from_millis(500));
                    }
                    continue;
                }
                session.body.set_push_streaming(true);

                let Some(order) = session
                    .next_block_request()
                    .or_else(|| session.wait_for_next_block(Duration::from_millis(250)))
                else {
                    continue;
                };

                if !is_live && order.offset != stream_pos {
                    let start_flush_seq = session.flush_seq();
                    let reposition_preempted = || {
                        abort_stream.load(Ordering::Relaxed)
                            || !decoder_running.load(Ordering::Relaxed)
                            || session.flush_seq() != start_flush_seq
                    };

                    let mut need_reopen = stream_pos == u64::MAX || order.offset < stream_pos;
                    if !need_reopen {
                        match drain_http_reader_to_offset(
                            &mut *reader,
                            &mut chunk,
                            &mut stream_pos,
                            order.offset,
                            &session,
                            &reposition_preempted,
                        ) {
                            DrainToOffsetResult::Reached => {
                                reopen_failures = 0;
                            }
                            DrainToOffsetResult::Preempted => continue,
                            DrainToOffsetResult::Eof => {
                                stream_pos = u64::MAX;
                                if total_bytes.is_some_and(|t| order.offset >= t) {
                                    session.mark_eof();
                                    session.body.set_push_streaming(false);
                                    continue;
                                }
                                need_reopen = true;
                            }
                            DrainToOffsetResult::Error => {
                                stream_pos = u64::MAX;
                                need_reopen = true;
                            }
                        }
                    }

                    if need_reopen {
                        let Some(ref reopen) = reopen_fn else {
                            crate::map_log!(
                                2,
                                "[SEQ_STREAM] non-seekable single-pass stream cannot rewind to offset={}",
                                order.offset
                            );
                            session.mark_eof();
                            session.body.set_push_streaming(false);
                            stream_pos = u64::MAX;
                            continue;
                        };
                        crate::map_log!(4, "[SEQ_STREAM] reopening from 0 -> target={}", order.offset);
                        match reopen() {
                            Ok(new_reader) => {
                                reader = new_reader;
                                stream_pos = 0;
                                reopen_failures = 0;
                                match drain_http_reader_to_offset(
                                    &mut *reader,
                                    &mut chunk,
                                    &mut stream_pos,
                                    order.offset,
                                    &session,
                                    &reposition_preempted,
                                ) {
                                    DrainToOffsetResult::Reached => {}
                                    DrainToOffsetResult::Preempted => continue,
                                    DrainToOffsetResult::Eof => {
                                        stream_pos = u64::MAX;
                                        if total_bytes.is_some_and(|t| order.offset >= t) {
                                            session.mark_eof();
                                            session.body.set_push_streaming(false);
                                        } else {
                                            reopen_failures += 1;
                                        }
                                        continue;
                                    }
                                    DrainToOffsetResult::Error => {
                                        stream_pos = u64::MAX;
                                        reopen_failures += 1;
                                        if reopen_failures >= 3 {
                                            session.mark_eof();
                                            session.body.set_push_streaming(false);
                                        } else {
                                            thread::sleep(Duration::from_millis(50));
                                        }
                                        continue;
                                    }
                                }
                            }
                            Err(code) => {
                                if !reposition_preempted() {
                                    reopen_failures += 1;
                                    crate::map_log!(
                                        2,
                                        "[SEQ_STREAM] reopen failed (code={}, attempt {}/3)",
                                        code,
                                        reopen_failures
                                    );
                                    if reopen_failures >= 3 {
                                        session.mark_eof();
                                        session.body.set_push_streaming(false);
                                        stream_pos = u64::MAX;
                                        continue;
                                    }
                                    thread::sleep(Duration::from_millis(50));
                                }
                                continue;
                            }
                        }
                    }
                }

                let mut remaining_in_block = order.length;
                while remaining_in_block > 0
                    && !abort_stream.load(Ordering::Relaxed)
                    && decoder_running.load(Ordering::Relaxed)
                {
                    if !is_live && session.range_end() != stream_pos {
                        break;
                    }

                    let to_read = remaining_in_block.min(chunk.len());
                    match reader.read(&mut chunk[..to_read]) {
                        Ok(0) => {
                            crate::map_log!(3, "[SEQ_STREAM] reached EOF at {}", session.range_end());
                            session.mark_eof();
                            session.body.set_push_streaming(false);
                            if is_live {
                                return;
                            }
                            stream_pos = u64::MAX;
                            break;
                        }
                        Ok(n) => {
                            reopen_failures = 0;
                            let mut offset = 0;
                            while offset < n
                                && !abort_stream.load(Ordering::Relaxed)
                                && decoder_running.load(Ordering::Relaxed)
                            {
                                if !is_live && session.range_end() != stream_pos + offset as u64 {
                                    break;
                                }
                                match session.feed_chunk(&chunk[offset..n]) {
                                    Ok(0) => {
                                        session.wait_for_free_space(
                                            n - offset,
                                            Duration::from_millis(250),
                                        );
                                    }
                                    Ok(written) => {
                                        offset += written;
                                    }
                                    Err(crate::buffer::BufferError::Busy) => {
                                        session.wait_for_free_space(
                                            n - offset,
                                            Duration::from_millis(250),
                                        );
                                    }
                                    Err(_) => {
                                        session.body.set_push_streaming(false);
                                        return;
                                    }
                                }
                            }
                            stream_pos = stream_pos.saturating_add(n as u64);
                            remaining_in_block = remaining_in_block.saturating_sub(offset);
                            if session.is_eof() {
                                session.body.set_push_streaming(false);
                                if is_live {
                                    return;
                                }
                                break;
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) => {
                            crate::map_log!(1, "[SEQ_STREAM] read error at {}: {}", stream_pos, e);
                            session.mark_eof();
                            session.body.set_push_streaming(false);
                            stream_pos = u64::MAX;
                            if is_live {
                                return;
                            }
                            break;
                        }
                    }
                }
            }

            session.body.set_push_streaming(false);
            crate::map_log!(3, "[SEQ_STREAM] thread exiting");
        })
    {
        crate::map_log!(1, "[SEQ_STREAM] Failed spawning streamer thread: {}", e);
        session_fallback.mark_eof();
        session_fallback.body.set_push_streaming(false);
    }
}

/// Prefetches the initial container header and audio bytes from `reader` (bounded by `content_length`,
/// `cancel`, and optional `live_icy` metadata waiting), returning `(bytes, was_aborted, reached_eof)`.
fn prefetch_initial_stream_bytes_with_live_icy(
    reader: &mut impl Read,
    content_length: i64,
    cancel: Option<&CancelToken>,
    live_icy: Option<(&Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>, bool)>,
) -> (Vec<u8>, bool, bool) {
    let mut initial_data = Vec::with_capacity(131072);
    let mut read_buf = [0u8; 32768];
    let mut reached_eof = false;
    let mut first_byte_at: Option<MonotonicInstant> = None;

    loop {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return (Vec::new(), true, false);
        }
        match reader.read(&mut read_buf) {
            Ok(0) => {
                reached_eof = true;
                break;
            }
            Ok(n) => {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return (Vec::new(), true, false);
                }
                if first_byte_at.is_none() && n > 0 {
                    first_byte_at = Some(MonotonicInstant::now());
                }
                initial_data.extend_from_slice(&read_buf[..n]);
                if crate::hls::M3u8Parser::is_m3u8(&initial_data) {
                    break;
                }
                if let Some((icy_ref, has_icy)) = live_icy {
                    if initial_data.len() >= 16384 {
                        let (status, boundary) =
                            StreamClassifier::detect_head_boundary(&initial_data, content_length);
                        if status != BoundaryStatus::NeedMore {
                            let min_required = (boundary.audio_start.max(0) as usize)
                                .saturating_add(16384);
                            let has_valid_title = !has_icy
                                || icy_ref
                                    .read()
                                    .ok()
                                    .and_then(|g| {
                                        g.as_ref().and_then(|m| m.stream_title.as_ref()).map(|t| {
                                            let tr = t.trim();
                                            !tr.is_empty() && !crate::hls::is_live_ad_marker(tr)
                                        })
                                    })
                                    .unwrap_or(false);
                            if initial_data.len() >= min_required
                                && (has_valid_title
                                    || initial_data.len() >= 98304
                                    || first_byte_at.is_some_and(|t| {
                                        t.elapsed() >= Duration::from_millis(3500)
                                    }))
                            {
                                break;
                            }
                        }
                        if initial_data.len() >= 16 * 1024 * 1024 {
                            break;
                        }
                    }
                } else if initial_data.len() >= 65536 {
                    let (status, boundary) =
                        StreamClassifier::detect_head_boundary(&initial_data, content_length);
                    if status != BoundaryStatus::NeedMore {
                        let min_required = (boundary.audio_start.max(0) as usize)
                            .saturating_add(32768)
                            .min(if content_length > 0 {
                                content_length as usize
                            } else {
                                usize::MAX
                            });
                        if initial_data.len() >= min_required {
                            break;
                        }
                    }
                    if initial_data.len() >= 16 * 1024 * 1024 {
                        break;
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    if !crate::hls::M3u8Parser::is_m3u8(&initial_data)
        && content_length > 0
        && initial_data.len() < (content_length as usize).min(65536)
    {
        return (Vec::new(), cancel.is_some_and(|c| c.is_cancelled()), false);
    }

    (initial_data, false, reached_eof)
}

/// Outcome of forward-draining an HTTP response reader to a target byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrainToOffsetResult {
    /// Successfully drained up to `target_offset`.
    Reached,
    /// Interrupted because a seek flush or shutdown preempted the drain.
    Preempted,
    /// Underlying HTTP stream ended before reaching `target_offset`.
    Eof,
    /// Unrecoverable read error occurred while draining.
    Error,
}

/// Reads and discards bytes from `reader` using scratch `chunk` until `*stream_pos` reaches
/// `target_offset`, noting drain progress on `session` and aborting early if `preempted()` returns `true`.
fn drain_http_reader_to_offset(
    reader: &mut dyn Read,
    chunk: &mut [u8],
    stream_pos: &mut u64,
    target_offset: u64,
    session: &StreamSession,
    preempted: &impl Fn() -> bool,
) -> DrainToOffsetResult {
    while *stream_pos < target_offset {
        if preempted() {
            return DrainToOffsetResult::Preempted;
        }
        let n_skip = ((target_offset - *stream_pos) as usize).min(chunk.len());
        match reader.read(&mut chunk[..n_skip]) {
            Ok(0) => return DrainToOffsetResult::Eof,
            Ok(n) => {
                *stream_pos = stream_pos.saturating_add(n as u64);
                session.note_drain_progress();
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return DrainToOffsetResult::Error,
        }
    }
    DrainToOffsetResult::Reached
}

/// Spawns the background network streaming thread feeding `reader` bytes from `url` (with
/// `headers`, `content_length`, and `is_live`) into `session` until `abort_stream` or
/// `!decoder_running`, handling HTTP `Range` repositions and non-Range drain/reopen fallback.
#[allow(clippy::too_many_arguments)]
fn spawn_network_streamer_thread(
    mut reader: Box<dyn Read + Send>,
    session: StreamSession,
    abort_stream: Arc<AtomicBool>,
    decoder_running: Arc<AtomicBool>,
    url: String,
    headers: Option<Vec<crate::api::types::RustHttpHeader>>,
    content_length: i64,
    is_live: bool,
) {
    crate::map_log!(3, "[NET_STREAM] thread started (is_live={}, content_length={})", is_live, content_length);
    if let Err(e) = thread::Builder::new()
        .name("miniaudio-net-streamer".to_string())
        .spawn(move || {
            let _priority_guard = crate::sync::apply_current_thread_priority(
                crate::sync::ThreadPriority::Normal,
            );
            session.body.set_push_streaming(true);
            let mut chunk = vec![0u8; 65536];
            let mut range_retries = 0u32;
            let mut range_seek_failures = 0u32;
            let mut stream_pos = session.range_end();

            while !abort_stream.load(Ordering::Relaxed) && decoder_running.load(Ordering::Relaxed) {
                if session.is_eof() {
                    session.body.set_push_streaming(false);
                    if is_live {
                        break;
                    }
                    if session.is_eof()
                        && !abort_stream.load(Ordering::Relaxed)
                        && decoder_running.load(Ordering::Relaxed)
                    {
                        session.wait_signal(Duration::from_millis(500));
                    }
                    continue;
                }
                session.body.set_push_streaming(true);

                // Query the 3-phase progressive block-coalescing scheduler (5s -> 5s -> 15s super-blocks)
                let Some(order) = session
                    .next_block_request()
                    .or_else(|| session.wait_for_next_block(Duration::from_millis(250)))
                else {
                    continue;
                };

                // If an out-of-cache seek re-anchored the circular window (`order.offset != stream_pos`),
                // reposition via HTTP Range (`206`) when supported or non-Range drain/reopen (`200`).
                if !is_live && order.offset != stream_pos {
                    let start_flush_seq = session.flush_seq();
                    let reposition_preempted = || {
                        abort_stream.load(Ordering::Relaxed)
                            || !decoder_running.load(Ordering::Relaxed)
                            || session.flush_seq() != start_flush_seq
                    };

                    if session.supports_range() {
                        let mut skipped_in_place = false;
                        if order.offset > stream_pos
                            && stream_pos != u64::MAX
                            && (order.offset - stream_pos) <= 65536
                        {
                            skipped_in_place = drain_http_reader_to_offset(
                                &mut *reader,
                                &mut chunk,
                                &mut stream_pos,
                                order.offset,
                                &session,
                                &reposition_preempted,
                            ) == DrainToOffsetResult::Reached;
                        }
                        if reposition_preempted() {
                            continue;
                        }
                        if !skipped_in_place {
                            let range_hdr = format!("bytes={}-", order.offset);
                            let agent = build_network_agent();
                            let req = with_wasm_abort(
                                apply_http_headers(agent.get(&url), headers.as_deref())
                                    .header("Range", &range_hdr),
                                &abort_stream,
                            );
                            match req.call() {
                                Ok(res) if res.status().as_u16() == 206 => {
                                    crate::map_log!(4, "[NET_STREAM] Range repositioned to {}", order.offset);
                                    reader = Box::new(res.into_body().into_reader());
                                    stream_pos = order.offset;
                                    range_seek_failures = 0;
                                }
                                Err(ref err) if is_cors_range_blocked_err(err) => {
                                    crate::map_log!(2, "[NET_STREAM] CORS blocked Range seek; falling back to non-Range mode");
                                    session.set_supports_range(false);
                                    session.enable_full_file_prefetch_if_fits();
                                    continue;
                                }
                                _ => {
                                    range_seek_failures += 1;
                                    crate::map_log!(
                                        2,
                                        "[NET_STREAM] Range seek failed (attempt {}/5, offset={})",
                                        range_seek_failures,
                                        order.offset
                                    );
                                    if range_seek_failures >= 5 {
                                        crate::map_log!(1, "[NET_STREAM] aborting stream after 5 Range seek failures");
                                        session.mark_eof();
                                        session.body.set_push_streaming(false);
                                        break;
                                    }
                                    if !sleep_interruptible(
                                        Duration::from_millis(50),
                                        &abort_stream,
                                        &decoder_running,
                                    ) {
                                        break;
                                    }
                                    continue;
                                }
                            }
                        }
                    } else {
                        let target_end = session.audio_end_offset().unwrap_or(
                            if content_length > 0 {
                                content_length as u64
                            } else {
                                0
                            },
                        );
                        let mut need_reopen =
                            stream_pos == u64::MAX || order.offset < stream_pos;

                        if !need_reopen {
                            match drain_http_reader_to_offset(
                                &mut *reader,
                                &mut chunk,
                                &mut stream_pos,
                                order.offset,
                                &session,
                                &reposition_preempted,
                            ) {
                                DrainToOffsetResult::Reached => {
                                    range_seek_failures = 0;
                                }
                                DrainToOffsetResult::Preempted => continue,
                                DrainToOffsetResult::Eof => {
                                    stream_pos = u64::MAX;
                                    if target_end > 0 && order.offset >= target_end {
                                        session.mark_eof();
                                        session.body.set_push_streaming(false);
                                        continue;
                                    }
                                    need_reopen = true;
                                }
                                DrainToOffsetResult::Error => {
                                    stream_pos = u64::MAX;
                                    need_reopen = true;
                                }
                            }
                        }

                        if need_reopen {
                            crate::map_log!(4, "[NET_STREAM] non-Range reopen from 0 -> target={}", order.offset);
                            let agent = build_network_agent();
                            let req = with_wasm_abort(
                                apply_http_headers(agent.get(&url), headers.as_deref()),
                                &abort_stream,
                            );
                            match req.call() {
                                Ok(res) if res.status().as_u16() < 400 => {
                                    reader = Box::new(res.into_body().into_reader());
                                    stream_pos = 0;
                                    range_seek_failures = 0;
                                    match drain_http_reader_to_offset(
                                        &mut *reader,
                                        &mut chunk,
                                        &mut stream_pos,
                                        order.offset,
                                        &session,
                                        &reposition_preempted,
                                    ) {
                                        DrainToOffsetResult::Reached => {}
                                        DrainToOffsetResult::Preempted => continue,
                                        DrainToOffsetResult::Eof => {
                                            stream_pos = u64::MAX;
                                            if target_end > 0 && order.offset >= target_end {
                                                session.mark_eof();
                                                session.body.set_push_streaming(false);
                                            } else {
                                                range_seek_failures += 1;
                                            }
                                            continue;
                                        }
                                        DrainToOffsetResult::Error => {
                                            stream_pos = u64::MAX;
                                            range_seek_failures += 1;
                                            if range_seek_failures >= 3 {
                                                crate::map_log!(1, "[NET_STREAM] non-Range drain failed 3 times; marking EOF");
                                                session.mark_eof();
                                                session.body.set_push_streaming(false);
                                            } else if !sleep_interruptible(
                                                Duration::from_millis(50),
                                                &abort_stream,
                                                &decoder_running,
                                            ) {
                                                return;
                                            }
                                            continue;
                                        }
                                    }
                                }
                                _ => {
                                    if !reposition_preempted() {
                                        range_seek_failures += 1;
                                        crate::map_log!(
                                            2,
                                            "[NET_STREAM] non-Range reopen failed (attempt {}/3)",
                                            range_seek_failures
                                        );
                                        if range_seek_failures >= 3 {
                                            session.mark_eof();
                                            session.body.set_push_streaming(false);
                                            stream_pos = u64::MAX;
                                            continue;
                                        }
                                        if !sleep_interruptible(
                                            Duration::from_millis(50),
                                            &abort_stream,
                                            &decoder_running,
                                        ) {
                                            return;
                                        }
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                }

                let mut remaining_in_block = order.length;
                while remaining_in_block > 0
                    && !abort_stream.load(Ordering::Relaxed)
                    && decoder_running.load(Ordering::Relaxed)
                {
                    if !is_live && session.range_end() != stream_pos {
                        break;
                    }

                    let to_read = remaining_in_block.min(chunk.len());
                    match reader.read(&mut chunk[..to_read]) {
                        Ok(0) => {
                            let current_end = session.range_end();
                            let target_end = session.audio_end_offset().unwrap_or(
                                if content_length > 0 {
                                    content_length as u64
                                } else {
                                    0
                                },
                            );
                            if !is_live
                                && !abort_stream.load(Ordering::Acquire)
                                && decoder_running.load(Ordering::Acquire)
                                && target_end > 0
                                && current_end < target_end
                                && range_retries < 3
                                && session.supports_range()
                            {
                                range_retries += 1;
                                crate::map_log!(
                                    2,
                                    "[NET_STREAM] premature EOF at {}/{}; retrying via Range ({}/3)",
                                    current_end,
                                    target_end,
                                    range_retries
                                );
                                let range_hdr = format!("bytes={}-", current_end);
                                let agent = build_network_agent();
                                let req = with_wasm_abort(
                                    apply_http_headers(agent.get(&url), headers.as_deref())
                                        .header("Range", &range_hdr),
                                    &abort_stream,
                                );
                                match req.call() {
                                    Ok(res) if res.status().as_u16() == 206 => {
                                        reader = Box::new(res.into_body().into_reader());
                                        stream_pos = current_end;
                                        continue;
                                    }
                                    Err(ref err) if is_cors_range_blocked_err(err) => {
                                        session.set_supports_range(false);
                                    }
                                    _ => {}
                                }
                            }
                            crate::map_log!(3, "[NET_STREAM] reached EOF");
                            session.mark_eof();
                            session.body.set_push_streaming(false);
                            if is_live {
                                return;
                            }
                            stream_pos = u64::MAX;
                            break;
                        }
                        Ok(n) => {
                            range_retries = 0;
                            let mut offset = 0;
                            while offset < n
                                && !abort_stream.load(Ordering::Relaxed)
                                && decoder_running.load(Ordering::Relaxed)
                            {
                                if !is_live && session.range_end() != stream_pos + offset as u64 {
                                    break;
                                }
                                match session.feed_chunk(&chunk[offset..n]) {
                                    Ok(0) => {
                                        session.wait_for_free_space(
                                            n - offset,
                                            Duration::from_millis(250),
                                        );
                                    }
                                    Ok(written) => {
                                        offset += written;
                                    }
                                    Err(crate::buffer::BufferError::Busy) => {
                                        session.wait_for_free_space(
                                            n - offset,
                                            Duration::from_millis(250),
                                        );
                                    }
                                    Err(_) => {
                                        session.body.set_push_streaming(false);
                                        return;
                                    }
                                }
                            }
                            stream_pos = stream_pos.saturating_add(n as u64);
                            remaining_in_block = remaining_in_block.saturating_sub(offset);
                            if session.is_eof() {
                                session.body.set_push_streaming(false);
                                if is_live {
                                    return;
                                }
                                break;
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) => {
                            let current_end = session.range_end();
                            let target_end = session.audio_end_offset().unwrap_or(
                                if content_length > 0 {
                                    content_length as u64
                                } else {
                                    0
                                },
                            );
                            if !is_live
                                && !abort_stream.load(Ordering::Acquire)
                                && decoder_running.load(Ordering::Acquire)
                                && target_end > 0
                                && current_end < target_end
                                && range_retries < 3
                                && session.supports_range()
                            {
                                range_retries += 1;
                                crate::map_log!(
                                    2,
                                    "[NET_STREAM] read error at {}/{}; retrying via Range ({}/3): {:?}",
                                    current_end,
                                    target_end,
                                    range_retries,
                                    e
                                );
                                let range_hdr = format!("bytes={}-", current_end);
                                let agent = build_network_agent();
                                let req = with_wasm_abort(
                                    apply_http_headers(agent.get(&url), headers.as_deref())
                                        .header("Range", &range_hdr),
                                    &abort_stream,
                                );
                                match req.call() {
                                    Ok(res) if res.status().as_u16() == 206 => {
                                        reader = Box::new(res.into_body().into_reader());
                                        stream_pos = current_end;
                                        continue;
                                    }
                                    Err(ref err) if is_cors_range_blocked_err(err) => {
                                        session.set_supports_range(false);
                                    }
                                    _ => {}
                                }
                            }
                            crate::map_log!(1, "[NET_STREAM] read error: {:?}", e);
                            session.body.set_push_streaming(false);
                            return;
                        }
                    }
                }

                if order.reaches_eof && session.range_end() >= order.offset + order.length as u64 {
                    crate::map_log!(3, "[NET_STREAM] completed audio payload up to audio_end");
                    session.mark_eof();
                    session.body.set_push_streaming(false);
                    if is_live {
                        break;
                    }
                    continue;
                }
            }
            session.body.set_push_streaming(false);
        }) {
        crate::map_log!(1, "[NET_STREAM] failed to spawn network streamer thread: {:?}", e);
    }
}

/// Deterministic black-box PCM adaptation pipeline:
/// `SilenceDetector` -> `ChannelMatrix` -> `RubatoResampler` -> pending PCM staging buffer.
struct PcmAdaptationPipeline {
    /// Leading/trailing silence trimmer.
    silence_detector: SilenceDetector,
    /// Channel upmix/downmix matrix adapting track channels to device channels.
    channel_matrix: ChannelMatrix,
    /// Polyphase resampler adapting track sample rate to hardware device sample rate.
    resampler: RubatoResampler,
    /// Scratch buffer receiving silence-filtered interleaved PCM.
    active_buf: Vec<f32>,
    /// Scratch buffer receiving channel-matrixed interleaved PCM.
    matrix_buf: Vec<f32>,
    /// Scratch buffer receiving resampled interleaved PCM.
    resampler_out: Vec<f32>,
    /// Staged output samples awaiting lock-free push into `AudioProducer`.
    pending_pcm: Vec<f32>,
    /// Read cursor inside `pending_pcm` for partial ring-buffer drains.
    pending_offset: usize,
}

impl PcmAdaptationPipeline {
    /// Creates a new adaptation pipeline converting `(track_sr, track_ch)` to `(dev_sr, dev_ch)`.
    fn new(track_sr: u32, track_ch: usize, dev_sr: u32, dev_ch: usize) -> Self {
        let sr = track_sr.max(8000);
        let ch = track_ch.clamp(1, 16);
        let d_sr = dev_sr.max(8000);
        let d_ch = dev_ch.clamp(1, 16);

        let resampler = RubatoResampler::new(sr, d_sr, d_ch, 1024)
            .unwrap_or_else(|_| RubatoResampler::passthrough(48000, d_ch, 1024));

        Self {
            silence_detector: SilenceDetector::new(ch, sr),
            channel_matrix: ChannelMatrix::new(ch, d_ch),
            resampler,
            active_buf: Vec::new(),
            matrix_buf: Vec::new(),
            resampler_out: Vec::new(),
            pending_pcm: Vec::new(),
            pending_offset: 0,
        }
    }

    /// Synchronizes the silence detector's sample rate `sr` and channel count `ch` when format changes.
    fn sync_silence_format(&mut self, sr: u32, ch: usize) {
        if sr > 0
            && ch > 0
            && (sr != self.silence_detector.sample_rate() || ch != self.silence_detector.channels())
        {
            self.silence_detector.set_sample_rate(sr);
            self.silence_detector.set_channels(ch);
        }
    }

    /// Resets staged buffers, resampler state, and optionally the accumulated saved-silence counter (`reset_saved_ms`).
    fn reset(&mut self, reset_saved_ms: bool) {
        self.silence_detector.reset(reset_saved_ms);
        self.pending_pcm.clear();
        self.pending_offset = 0;
        self.resampler.reset();
    }

    /// Discards staged PCM samples and resets the resampler without resetting silence statistics.
    fn clear_pending_and_resampler(&mut self) {
        self.pending_pcm.clear();
        self.pending_offset = 0;
        self.resampler.reset();
    }

    /// Flushes remaining resampler delay samples into `pending_pcm` at EOF when `pending_pcm` is empty.
    fn flush_resampler_into_pending(&mut self) {
        if self.pending_pcm.is_empty() {
            let _ = self.resampler.flush(&mut self.pending_pcm);
            self.pending_offset = 0;
        }
    }

    /// Drains any staged PCM samples into `producer_arc`.
    /// Returns `true` if all staged PCM samples have been completely written.
    fn drain_pending_to(&mut self, producer_arc: &Arc<Mutex<Option<AudioProducer>>>) -> bool {
        if self.pending_offset >= self.pending_pcm.len() {
            self.pending_pcm.clear();
            self.pending_offset = 0;
            return true;
        }

        let slice_to_write = &self.pending_pcm[self.pending_offset..];
        let written = producer_arc
            .lock()
            .ok()
            .and_then(|mut g| g.as_mut().map(|p| p.write_chunk(slice_to_write)))
            .unwrap_or(0);

        self.pending_offset += written;
        if self.pending_offset >= self.pending_pcm.len() {
            self.pending_pcm.clear();
            self.pending_offset = 0;
            true
        } else {
            false
        }
    }

    /// Processes a decoded interleaved `frame_buf` from `(track_sr, track_ch)` to `(dev_sr, dev_ch)`
    /// through silence trimming (configured by `silence_cfg`), channel matrixing, and high-precision
    /// resampling, staging the result in `pending_pcm`.
    /// Returns the total `saved_ms` accumulated by the silence detector.
    fn process_frame(
        &mut self,
        frame_buf: &[f32],
        track_sr: u32,
        track_ch: usize,
        dev_sr: u32,
        dev_ch: usize,
        silence_cfg: SilenceConfig,
    ) -> i64 {
        self.sync_silence_format(track_sr, track_ch);
        self.silence_detector.set_config(silence_cfg);

        if self.active_buf.len() < frame_buf.len() {
            self.active_buf.resize(frame_buf.len(), 0.0);
        }
        let (frames_out, _) = self
            .silence_detector
            .process_frames(frame_buf, &mut self.active_buf);
        let saved_ms = self.silence_detector.saved_ms() as i64;

        let samples_out = frames_out * track_ch;
        if samples_out == 0 {
            return saved_ms;
        }
        let active_slice = &self.active_buf[..samples_out];

        self.channel_matrix.set_channels(track_ch, dev_ch);
        self.channel_matrix
            .process_interleaved(active_slice, &mut self.matrix_buf);

        if self.resampler.sample_rate_in() != track_sr
            || self.resampler.sample_rate_out() != dev_sr
            || self.resampler.channels() != dev_ch
        {
            if let Ok(new_res) = RubatoResampler::new(track_sr, dev_sr, dev_ch, 1024) {
                self.resampler = new_res;
            }
        }

        self.resampler_out.clear();
        let _ = self
            .resampler
            .process_interleaved(&self.matrix_buf, &mut self.resampler_out);

        self.pending_pcm.extend_from_slice(&self.resampler_out);
        self.pending_offset = 0;
        saved_ms
    }
}

/// Factory closure reopening a local/in-memory [`symphonia::core::io::MediaSource`] after EOF or seek recovery.
type ReopenSourceFn =
    Arc<dyn Fn() -> Option<Box<dyn symphonia::core::io::MediaSource>> + Send + Sync>;

/// Seekable `MediaSource` backed by a shared reference-counted memory slice.
struct SharedMemSource {
    /// Immutable backing audio bytes.
    data: Arc<[u8]>,
    /// Current byte cursor offset within `data`.
    pos: usize,
}

impl SharedMemSource {
    /// Creates a new [`SharedMemSource`] positioned at byte 0 of `data`.
    fn new(data: Arc<[u8]>) -> Self {
        Self { data, pos: 0 }
    }
}

impl std::io::Read for SharedMemSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - self.pos);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl std::io::Seek for SharedMemSource {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        let len = self.data.len() as i64;
        let next = match pos {
            std::io::SeekFrom::Start(p) => p as i64,
            std::io::SeekFrom::Current(d) => (self.pos as i64).saturating_add(d),
            std::io::SeekFrom::End(d) => len.saturating_add(d),
        };
        if next < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "negative seek position",
            ));
        }
        self.pos = next as usize;
        Ok(self.pos as u64)
    }
}

impl symphonia::core::io::MediaSource for SharedMemSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.data.len() as u64)
    }
}

/// Returns `true` when ISO-BMFF `head` (and optional `tail`) in `session` contain everything
/// needed by `IsoMp4Reader::try_new` (`ftyp`, `moov`, and the `mdat` header) so reopening the
/// demuxer after EOF completes from RAM without issuing HTTP `Range` or blocking reads.
fn mp4_head_is_reopenable_without_range(session: &StreamSession) -> bool {
    let head = session.head_bytes_copy();
    let mut p: usize = 0;
    let mut saw_ftyp = false;
    let mut saw_moov = false;
    let mut saw_mdat_hdr = false;
    while p + 8 <= head.len() {
        let size32 = u32::from_be_bytes([head[p], head[p + 1], head[p + 2], head[p + 3]]);
        let atom_type = &head[p + 4..p + 8];
        let (atom_size, hdr) = if size32 == 1 {
            if p + 16 > head.len() {
                break;
            }
            let s = u64::from_be_bytes([
                head[p + 8],
                head[p + 9],
                head[p + 10],
                head[p + 11],
                head[p + 12],
                head[p + 13],
                head[p + 14],
                head[p + 15],
            ]);
            (s, 16u64)
        } else if size32 == 0 {
            (u64::MAX, 8u64)
        } else {
            (size32 as u64, 8u64)
        };
        if atom_size < hdr {
            break;
        }
        if atom_type == b"mdat" {
            saw_mdat_hdr = true;
            break;
        }
        if atom_size == u64::MAX {
            break;
        }
        let Ok(atom_usize) = usize::try_from(atom_size) else {
            break;
        };
        let Some(next_p) = p.checked_add(atom_usize) else {
            break;
        };
        if next_p > head.len() {
            break;
        }
        if atom_type == b"ftyp" {
            saw_ftyp = true;
        } else if atom_type == b"moov" {
            saw_moov = true;
        }
        p = next_p;
    }
    saw_ftyp && saw_mdat_hdr && (saw_moov || !session.tail_data().is_empty())
}

/// Background decoding worker orchestrating decoder lifecycle, stream re-init,
/// seek synchronization, PCM adaptation, and ring-buffer feeding.
struct DecoderWorker {
    /// Loop termination flag cleared when [`StreamingDeck::destroy`] tears down the deck.
    running: Arc<AtomicBool>,
    /// Condition variable used to sleep cleanly when stopped, paused, or ring-full.
    wake: Arc<(Mutex<bool>, Condvar)>,
    /// Shared deck playback state (`STATE_STOPPED`, `STATE_PLAYING`, `STATE_PAUSED`).
    state: Arc<AtomicI32>,
    /// Active [`SymphoniaEngine`] protected for seek/reopen coordination.
    engine_arc: Arc<Mutex<Option<SymphoniaEngine>>>,
    /// Indicates whether a valid decoder engine is currently loaded.
    engine_loaded: Arc<AtomicBool>,
    /// Lock-free SPSC ring producer feeding adapted PCM frames to [`AudioRenderer`].
    producer_arc: Arc<Mutex<Option<AudioProducer>>>,
    /// Pending seek generation token (`-1` when idle).
    seek_req: Arc<AtomicI64>,
    /// Packed `(generation << 40) | target_ms` atomic seek mailbox.
    seek_packed: Arc<AtomicU64>,
    /// Monotonic source-open generation counter used to discard superseded seeks.
    open_gen: Arc<AtomicU64>,
    /// Shared playback position in milliseconds.
    pos_ms: Arc<AtomicI64>,
    /// Shared playback position in rendered audio frames.
    pos_frames: Arc<AtomicI64>,
    /// Shared track duration in milliseconds.
    dur_ms: Arc<AtomicI64>,
    /// Decoded track sample rate in Hz.
    sr_arc: Arc<AtomicU32>,
    /// Decoded track channel count.
    ch_arc: Arc<AtomicU32>,
    /// Target hardware device output sample rate in Hz.
    dev_sr_arc: Arc<AtomicU32>,
    /// Target hardware device output channel count.
    dev_ch_arc: Arc<AtomicU32>,
    /// Wait-free seqlock delivering dynamic silence-trimming configuration.
    silence_cfg_arc: Arc<CachePaddedSeqlock<SilenceConfig>>,
    /// Cumulative milliseconds trimmed by silence detection.
    silence_saved_arc: Arc<AtomicI64>,
    /// True when the active source is a buffered [`StreamSession`].
    is_stream_arc: Arc<AtomicBool>,
    /// True when streaming at the live edge of an unbounded broadcast.
    at_live_edge_arc: Arc<AtomicBool>,
    /// Optional active [`StreamSession`] backing network or HLS streams.
    session_arc: Arc<RwLock<Option<StreamSession>>>,
    /// Signals that the decoder has reached end-of-stream and flushed the resampler.
    decoder_eof_arc: Arc<AtomicBool>,
    /// Telemetry event dispatcher forwarding updates to Dart.
    tele: Arc<TelemetryDispatcher>,
    /// Signals that playback has exhausted all buffered PCM.
    track_exhausted: Arc<AtomicBool>,
    /// Indicates whether playback is currently stalled waiting for stream data.
    is_buffering: Arc<AtomicBool>,
    /// Lock-free seqlock holding the latest FFT visualizer snapshot.
    visualizer_seqlock: Arc<CachePaddedSeqlock<VisualizerData>>,
    /// Enables periodic telemetry forwarding of visualizer snapshots.
    visualizer_enabled: Arc<AtomicBool>,
    /// Seek/open flush generation counter requested by the control plane.
    flush_generation: Arc<AtomicU64>,
    /// Flush generation counter acknowledged by [`AudioRenderer`].
    flush_acknowledged: Arc<AtomicU64>,
    /// Peterson-style guard flag indicating `DecoderWorker` is pushing into `producer_arc`.
    in_rtrb_push: Arc<AtomicBool>,
    /// Flag requesting re-initialization of a flushed live stream once bytes arrive.
    stream_reinit_needed: Arc<AtomicBool>,
    /// Optional factory to reopen local file or memory sources on post-EOF seek recovery.
    reopen_local_fn: Arc<Mutex<Option<ReopenSourceFn>>>,

    /// Per-worker PCM adaptation pipeline (silence trim, channel matrix, resampler).
    pipeline: PcmAdaptationPipeline,
    /// Reusable scratch buffer for decoded PCM frames.
    frame_buf: Vec<f32>,
    /// Last position timestamp (ms) published via telemetry to throttle ~30 Hz updates.
    last_tele_pos: i64,
    /// Timestamp of the last forwarded visualizer telemetry snapshot.
    last_vis_instant: MonotonicInstant,
    /// Cached previous visualizer snapshot for change-only telemetry emission.
    last_vis: VisualizerData,
    /// `(open_gen, flush_generation)` key preventing repeated MP4 NoPendingAtom recovery loops.
    last_desync_recovery_key: Option<(u64, u64)>,
}

impl DecoderWorker {
    /// Blocks on the decoder wake condition variable for up to `timeout_ms` milliseconds.
    fn wait_for_wake(&self, timeout_ms: u64) {
        if !self.running.load(Ordering::Acquire) {
            return;
        }
        let (lock, cvar) = &*self.wake;
        let guard = lock_unpoisoned(lock);
        if !self.running.load(Ordering::Acquire) {
            return;
        }
        let _ = wait_timeout_unpoisoned(cvar, guard, Duration::from_millis(timeout_ms));
    }

    /// Blocks while the deck remains in `STATE_STOPPED`, checking both before and after
    /// acquiring `self.wake` to avoid lost-wakeup races on `play()` / `pause()` transitions.
    fn wait_for_wake_while_stopped(&self, timeout_ms: u64) {
        if !self.running.load(Ordering::Acquire)
            || self.state.load(Ordering::Acquire) != STATE_STOPPED
        {
            return;
        }
        let (lock, cvar) = &*self.wake;
        let guard = lock_unpoisoned(lock);
        if !self.running.load(Ordering::Acquire)
            || self.state.load(Ordering::Acquire) != STATE_STOPPED
        {
            return;
        }
        let _ = wait_timeout_unpoisoned(cvar, guard, Duration::from_millis(timeout_ms));
    }

    /// Returns the number of free sample slots available in the `rtrb` audio producer.
    fn available_producer_slots(&self) -> usize {
        self.producer_arc
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| p.slots_available()))
            .unwrap_or(0)
    }

    /// Returns `true` if the `rtrb` audio ring buffer contains no unread samples.
    fn is_producer_empty(&self) -> bool {
        self.producer_arc
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| p.slots_available() >= p.capacity()))
            .unwrap_or(true)
    }

    /// Reopens a fresh [`SymphoniaEngine`] using `recover_hint` from either the active
    /// [`StreamSession`] or `reopen_local_fn` (used after EOF or demuxer desync).
    fn try_reopen_fresh_engine(&self, recover_hint: Option<&'static str>) -> Option<SymphoniaEngine> {
        if self.is_stream_arc.load(Ordering::Relaxed) {
            let guard = self.session_arc.read().ok()?;
            let session = guard.as_ref()?;
            let can_reopen_mp4_from_head =
                recover_hint == Some("mp4") && mp4_head_is_reopenable_without_range(session);
            if !(session.supports_range()
                || session.is_fully_buffered()
                || can_reopen_mp4_from_head)
            {
                return None;
            }
            session.set_decoding_audio(false);
            let allow_scan = session.is_fully_buffered();
            let reader = session.create_reader();
            let res = SymphoniaEngine::new_with_options(reader, recover_hint, allow_scan).ok();
            session.set_decoding_audio(true);
            if res.is_none() {
                crate::map_log!(
                    4,
                    "[DECODER] stream fresh reopen failed (hint={:?})",
                    recover_hint
                );
            }
            return res;
        }

        let reopen = self
            .reopen_local_fn
            .lock()
            .ok()
            .and_then(|g| g.as_ref().cloned())?;
        let reader = reopen()?;
        SymphoniaEngine::from_boxed_with_options(reader, recover_hint, true).ok()
    }

    /// Reopens a fresh [`SymphoniaEngine`] with `recover_hint` and seeks it to `restore_ms`,
    /// returning `(engine, actual_ms)` on success.
    fn try_reopen_for_seek_recovery(
        &self,
        recover_hint: Option<&'static str>,
        restore_ms: u64,
    ) -> Option<(SymphoniaEngine, u64)> {
        if self.is_stream_arc.load(Ordering::Relaxed) {
            let guard = self.session_arc.read().ok()?;
            let session = guard.as_ref()?;
            let can_reopen_mp4_from_head =
                recover_hint == Some("mp4") && mp4_head_is_reopenable_without_range(session);
            if !(session.supports_range()
                || session.is_fully_buffered()
                || restore_ms == 0
                || can_reopen_mp4_from_head)
            {
                return None;
            }
            session.set_decoding_audio(false);
            let allow_scan = session.is_fully_buffered();
            let reader = session.create_reader();
            let mut out = None;
            if let Ok(mut new_eng) =
                SymphoniaEngine::new_with_options(reader, recover_hint, allow_scan)
            {
                session.set_decoding_audio(true);
                session.reset_probe_seek_tracking();
                if let Ok(actual_ms) = new_eng.seek_ms_with_actual(restore_ms) {
                    out = Some((new_eng, actual_ms));
                }
            } else {
                session.set_decoding_audio(true);
            }
            return out;
        }

        let mut new_eng = self.try_reopen_fresh_engine(recover_hint)?;
        let actual_ms = new_eng.seek_ms_with_actual(restore_ms).ok()?;
        Some((new_eng, actual_ms))
    }

    /// Synchronizes silence detector format and `at_live_edge_arc` from current stream state.
    fn poll_renderer_flags(&mut self) {
        let cur_sr = self.sr_arc.load(Ordering::Relaxed);
        let cur_ch = self.ch_arc.load(Ordering::Relaxed) as usize;
        self.pipeline.sync_silence_format(cur_sr, cur_ch);

        if self.is_stream_arc.load(Ordering::Relaxed) {
            let live_edge = self
                .session_arc
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.is_at_live_edge()))
                .unwrap_or(false);
            self.at_live_edge_arc.store(live_edge, Ordering::Relaxed);
        } else {
            self.at_live_edge_arc.store(false, Ordering::Relaxed);
        }
    }

    /// Executes a segment-level seek to `target_seek` ms on an HLS VOD `session` using `vod`
    /// state, updating `eng_lock` while aborting early if `is_superseded()` returns `true`.
    ///
    /// # Errors
    ///
    /// Returns `Err(())` if the target segment is invalid, superseded, or fails to reopen.
    fn try_hls_vod_seek<F: Fn() -> bool>(
        &self,
        session: &StreamSession,
        vod: &crate::buffer::HlsVodState,
        eng_lock: &mut Option<SymphoniaEngine>,
        target_seek: i64,
        is_superseded: &F,
    ) -> Result<(u64, bool), ()> {
        let target_seg = vod.segment_for_ms(target_seek);
        let seg_info = vod.segment(target_seg).ok_or(())?;
        let recover_hint = eng_lock.as_ref().and_then(|e| e.container_hint_ext());
        let (r_start, r_end, _) = session.body_metrics();

        // Fast-path: segment already resident cleanly inside circular cache with raw headerless framing.
        if session.head_len() == 0 {
            if let Some((byte_start, seg_start_ms)) = vod.find_in_ring_span(target_seg, r_start, r_end) {
                vod.update_cursor_ms(target_seek);
                session.notify_data_signal();
                let _ = session.seek(byte_start);
                session.set_decoding_audio(false);
                let reader = session.create_reader_at(byte_start);
                let opened = SymphoniaEngine::new_with_options(reader, recover_hint, false);
                session.set_decoding_audio(true);
                if is_superseded() {
                    return Err(());
                }
                if let Ok(mut new_eng) = opened {
                    let rel_ms = (target_seek - seg_start_ms).max(0) as u64;
                    let walked_rel = if rel_ms >= 25 {
                        new_eng.advance_to_ms(rel_ms.saturating_sub(25)).unwrap_or(0)
                    } else {
                        0
                    };
                    let actual = (seg_start_ms.max(0) as u64).saturating_add(walked_rel);
                    new_eng.set_anchor_ms(actual);
                    *eng_lock = Some(new_eng);
                    vod.update_cursor_ms(actual as i64);
                    crate::map_log!(
                        4,
                        "[DECODER] HLS VOD RAM fast-seek target={}ms -> actual={}ms (seg={})",
                        target_seek,
                        actual,
                        target_seg
                    );
                    return Ok((actual, false));
                }
            }
        }

        // Segment jump: redirect VOD streamer directly to `target_seg` and reopen clean decoder.
        let epoch = vod.request_jump(target_seg);
        session.notify_data_signal();
        if !vod.wait_jump_accepted(epoch, || {
            is_superseded() || !self.running.load(Ordering::Acquire)
        }) {
            return Err(());
        }

        session.set_decoding_audio(false);
        let reader = session.create_reader();
        let opened = SymphoniaEngine::new_with_options(reader, recover_hint, false);
        session.set_decoding_audio(true);
        if is_superseded() {
            return Err(());
        }
        let mut new_eng = opened.map_err(|_| ())?;
        let seg_start_ms = seg_info.start_ms.max(0) as u64;
        let rel_ms = (target_seek - seg_info.start_ms).max(0) as u64;
        let walked_rel = if rel_ms >= 25 {
            new_eng.advance_to_ms(rel_ms.saturating_sub(25)).unwrap_or(0)
        } else {
            0
        };
        let actual = seg_start_ms.saturating_add(walked_rel);
        new_eng.set_anchor_ms(actual);
        *eng_lock = Some(new_eng);
        vod.update_cursor_ms(actual as i64);
        crate::map_log!(
            4,
            "[DECODER] HLS VOD segment-jump seek target={}ms -> actual={}ms (seg={})",
            target_seek,
            actual,
            target_seg
        );
        Ok((actual, true))
    }

    /// Reads at least `min_bytes` into `out` starting at byte offset `start` on a non-Range
    /// `session`, cancelling early if `is_superseded()` returns `true`.
    fn read_blocking_window_non_range<F: Fn() -> bool>(
        session: &StreamSession,
        start: u64,
        out: &mut [u8],
        min_bytes: usize,
        is_superseded: &F,
    ) -> usize {
        let target_min = min_bytes.min(out.len());
        if target_min == 0 || is_superseded() {
            return 0;
        }
        let (r_start, r_end, _) = session.body_metrics();
        if start < r_start || start > r_end.saturating_add(65_536) {
            session.flush(start);
        }
        let mut got = 0usize;
        while got < out.len() {
            if is_superseded() {
                return 0;
            }
            let cur_off = start.saturating_add(got as u64);
            match session.read_blocking(
                cur_off,
                &mut out[got..],
                Some(Duration::from_millis(5000)),
            ) {
                Ok(0) => break,
                Ok(n) => {
                    got += n;
                    session.advance_read_cursor(start.saturating_add(got as u64));
                    if got >= target_min {
                        if got < out.len() {
                            let extra = session.read_cached_body_at(
                                start.saturating_add(got as u64),
                                &mut out[got..],
                            );
                            got += extra;
                        }
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        got
    }

    /// Attempts a direct Ogg page-window seek to `target_seek` ms on `session` without full
    /// bisection, replacing `eng_lock` and aborting if `is_superseded()` returns `true`.
    fn try_ogg_direct_seek<F: Fn() -> bool>(
        &self,
        session: &StreamSession,
        eng_lock: &mut Option<SymphoniaEngine>,
        target_seek: i64,
        is_superseded: &F,
    ) -> Option<u64> {
        if target_seek <= 0 {
            return None;
        }
        let is_ogg = eng_lock.as_ref().is_some_and(|e| e.is_ogg_stream());
        if !is_ogg {
            return None;
        }
        let head_bytes = session.head_bytes_copy();
        let (serial, ogg_sr, pre_skip) = ByteTimeMap::parse_ogg_stream_info(&head_bytes)?;
        let first_audio_pg =
            ByteTimeMap::parse_ogg_first_audio_page(&head_bytes, 0, serial, pre_skip)
                .unwrap_or_else(|| session.audio_start_offset());
        if first_audio_pg == 0 || (first_audio_pg as usize) > head_bytes.len() {
            return None;
        }
        let audio_start = first_audio_pg;
        let audio_end = session.audio_end_offset().unwrap_or(u64::MAX);
        let (r_start, r_end, _) = session.body_metrics();

        let find_bracketing_page = |pages: &[crate::buffer::byte_time_map::OggPageMeta],
                                    slice_at_audio_start: bool|
         -> Option<(crate::buffer::byte_time_map::OggPageMeta, i64)> {
            if pages.is_empty() {
                return None;
            }
            let pos = pages.partition_point(|p| p.end_ms <= target_seek);
            if pos >= pages.len() {
                if pages.last().is_some_and(|p| p.is_eos) {
                    let mut idx = pages.len() - 1;
                    while idx > 0 && (pages[idx].is_continuation || pages[idx].is_eos) {
                        idx -= 1;
                    }
                    let pg = pages[idx];
                    if !pg.is_continuation && !pg.is_eos {
                        let start_ms = if idx > 0 {
                            pages[idx - 1].end_ms
                        } else if slice_at_audio_start && pg.offset <= audio_start + 64 {
                            0
                        } else {
                            pg.start_ms.max(0)
                        };
                        return Some((pg, start_ms));
                    }
                }
                return None;
            }
            if pos == 0 {
                let can_know_start = (slice_at_audio_start && pages[0].offset <= audio_start + 64)
                    || pages[0].start_ms <= target_seek;
                if !can_know_start {
                    return None;
                }
            }
            let mut idx = pos;
            while idx > 0 && (pages[idx].is_continuation || pages[idx].is_eos) {
                idx -= 1;
            }
            let pg = pages[idx];
            if pg.is_continuation || pg.is_eos {
                return None;
            }
            let start_ms = if idx > 0 {
                pages[idx - 1].end_ms
            } else if slice_at_audio_start && pg.offset <= audio_start + 64 {
                0
            } else {
                pg.start_ms.max(0)
            };
            Some((pg, start_ms))
        };

        let mut chosen: Option<(crate::buffer::byte_time_map::OggPageMeta, i64, bool)> = None;

        // Path A: scan in-RAM circular `Body` around estimated offset with zero HTTP I/O.
        if r_end > r_start.saturating_add(64) {
            let est_in_ram = session
                .estimate_byte_for_ms(target_seek)
                .unwrap_or(r_start)
                .clamp(r_start, r_end);
            let win_start = est_in_ram.saturating_sub(96 * 1024).max(r_start);
            let win_len = ((r_end - win_start) as usize).min(256 * 1024);
            if win_len >= 64 {
                let mut buf = vec![0u8; win_len];
                let got = session.read_cached_body_at(win_start, &mut buf);
                let pages = ByteTimeMap::scan_ogg_pages_in_slice(
                    &buf[..got],
                    win_start,
                    serial,
                    ogg_sr,
                    pre_skip,
                );
                let anchors: Vec<(u64, i64)> = pages
                    .iter()
                    .map(|p| (p.offset.saturating_add(p.len as u64), p.end_ms))
                    .collect();
                session.merge_byte_time_anchors(anchors);
                if let Some((pg, s_ms)) = find_bracketing_page(&pages, win_start <= audio_start) {
                    if pg.offset >= r_start && pg.offset.saturating_add(pg.len as u64) <= r_end {
                        chosen = Some((pg, s_ms, true));
                    }
                }
            }
            if chosen.is_none() && (r_end - r_start) <= 768 * 1024 {
                let full_len = (r_end - r_start) as usize;
                let mut buf = vec![0u8; full_len];
                let got = session.read_cached_body_at(r_start, &mut buf);
                let pages = ByteTimeMap::scan_ogg_pages_in_slice(
                    &buf[..got],
                    r_start,
                    serial,
                    ogg_sr,
                    pre_skip,
                );
                if let Some((pg, s_ms)) = find_bracketing_page(&pages, r_start <= audio_start) {
                    if pg.offset >= r_start && pg.offset.saturating_add(pg.len as u64) <= r_end {
                        chosen = Some((pg, s_ms, true));
                    }
                }
            }
        }

        // Path B: out-of-buffer bounded probe (1-5 reads) directly onto exact Ogg page `P`.
        if chosen.is_none() && (session.has_probe_fetcher() || session.supports_range()) {
            let mut guess = session
                .estimate_byte_for_ms(target_seek)
                .unwrap_or(audio_start)
                .max(audio_start)
                .min(audio_end.saturating_sub(64));
            let mut lower_bound = audio_start;
            let mut prev_win_start: Option<u64> = None;
            for _hop in 0..6 {
                if is_superseded() {
                    return None;
                }
                let mut win_start = guess.saturating_sub(24 * 1024).max(lower_bound);
                if prev_win_start == Some(win_start) {
                    win_start = guess.max(lower_bound);
                }
                if prev_win_start == Some(win_start) {
                    break;
                }
                prev_win_start = Some(win_start);
                let req_len = 64 * 1024;
                let mut buf = vec![0u8; req_len];
                let got = match session.read_probe_window(win_start, &mut buf) {
                    Some(Ok(n)) if n >= 28 => n,
                    _ => break,
                };
                let pages = ByteTimeMap::scan_ogg_pages_in_slice(
                    &buf[..got],
                    win_start,
                    serial,
                    ogg_sr,
                    pre_skip,
                );
                if pages.is_empty() {
                    break;
                }
                let anchors: Vec<(u64, i64)> = pages
                    .iter()
                    .map(|p| (p.offset.saturating_add(p.len as u64), p.end_ms))
                    .collect();
                session.merge_byte_time_anchors(anchors);
                if let Some((pg, s_ms)) = find_bracketing_page(&pages, win_start <= audio_start) {
                    let pg_in_ram =
                        pg.offset >= r_start && pg.offset.saturating_add(pg.len as u64) <= r_end;
                    chosen = Some((pg, s_ms, pg_in_ram));
                    break;
                }
                let first = pages[0];
                let last = *pages.last().unwrap();
                if last.end_ms <= target_seek && !last.is_eos {
                    let next_off = last.offset.saturating_add(last.len as u64);
                    // Keep `last` as the leading boundary page when it fits comfortably in the
                    // next window so the immediately following page gets an exact `start_ms`.
                    lower_bound = lower_bound.max(if last.len <= 32 * 1024 {
                        last.offset
                    } else {
                        next_off
                    });
                    let est = session
                        .estimate_byte_for_ms(target_seek)
                        .unwrap_or(next_off);
                    guess = est.max(next_off);
                } else if first.start_ms > target_seek && win_start > lower_bound {
                    let est = session
                        .estimate_byte_for_ms(target_seek)
                        .unwrap_or_else(|| first.offset.saturating_sub(40 * 1024));
                    guess = est.min(first.offset.saturating_sub(40 * 1024)).max(lower_bound);
                } else {
                    let est = session
                        .estimate_byte_for_ms(target_seek)
                        .unwrap_or(guess.saturating_sub(32 * 1024));
                    guess = est.max(lower_bound);
                }
            }
        } else if chosen.is_none() && !session.has_probe_fetcher() && !session.supports_range() {
            let est = session
                .estimate_byte_for_ms(target_seek)
                .unwrap_or(audio_start)
                .max(audio_start)
                .min(audio_end.saturating_sub(64));
            let win_start = est.saturating_sub(48 * 1024).max(audio_start);
            let req_len = ((audio_end.saturating_sub(win_start)) as usize).clamp(32, 64 * 1024);
            let mut buf = vec![0u8; req_len];
            let got = Self::read_blocking_window_non_range(
                session,
                win_start,
                &mut buf,
                req_len.min(32 * 1024),
                is_superseded,
            );
            if got >= 28 {
                let pages = ByteTimeMap::scan_ogg_pages_in_slice(
                    &buf[..got],
                    win_start,
                    serial,
                    ogg_sr,
                    pre_skip,
                );
                if !pages.is_empty() {
                    let anchors: Vec<(u64, i64)> = pages
                        .iter()
                        .map(|p| (p.offset.saturating_add(p.len as u64), p.end_ms))
                        .collect();
                    session.merge_byte_time_anchors(anchors);
                    chosen = find_bracketing_page(&pages, win_start <= audio_start)
                        .or_else(|| pages.first().map(|&p| (p, p.start_ms)))
                        .map(|(pg, s_ms)| (pg, s_ms, true));
                }
            }
        }

        let (pg, p_start_ms, in_ram) = chosen?;
        let pg_end = pg.offset.saturating_add(pg.len as u64);
        let defer_reanchor = !in_ram && session.has_probe_fetcher();
        if in_ram {
            session.body.set_cursor(pg.offset);
            session.record_verified_byte_time_anchor(pg.offset, p_start_ms);
            session.record_verified_byte_time_anchor(pg_end, pg.end_ms);
        } else if !defer_reanchor {
            session.record_verified_byte_time_anchor(pg.offset, p_start_ms);
            session.record_verified_byte_time_anchor(pg_end, pg.end_ms);
            session.reanchor_circular_after_probe_seek(pg.offset, pg.offset);
        }

        session.set_decoding_audio(false);
        let reader = session.create_reader();
        let opened = SymphoniaEngine::new_windowed_ogg(
            head_bytes[..first_audio_pg as usize].to_vec(),
            pg.offset,
            reader,
        );
        session.set_decoding_audio(true);
        if is_superseded() {
            return None;
        }
        let mut new_eng = opened.ok()?;
        let p_start_u64 = p_start_ms.max(0) as u64;
        let effective_ms = (target_seek.max(0) as u64).max(p_start_u64);
        if effective_ms > p_start_u64.saturating_add(25) {
            let _ = new_eng.advance_to_ms_cancellable(effective_ms.saturating_sub(20), is_superseded);
            if is_superseded() {
                return None;
            }
        }
        if defer_reanchor {
            let resume_cursor = session.probe_seek_tracking().1.max(pg.offset);
            session.record_verified_byte_time_anchor(pg.offset, p_start_ms);
            session.record_verified_byte_time_anchor(pg_end, pg.end_ms);
            session.reanchor_circular_after_probe_seek(pg.offset, resume_cursor);
        } else if in_ram {
            Self::resume_body_after_direct_advance(session, pg.offset);
        }
        new_eng.set_anchor_ms(effective_ms);
        *eng_lock = Some(new_eng);
        crate::map_log!(
            4,
            "[DECODER] Ogg direct seek target={}ms -> actual={}ms (pg_off={}, in_ram={})",
            target_seek,
            effective_ms,
            pg.offset,
            in_ram
        );
        Some(effective_ms)
    }

    /// Attempts a direct Matroska/WebM Cluster-window seek to `target_seek` ms on `session`,
    /// replacing `eng_lock` and aborting if `is_superseded()` returns `true`.
    fn try_mkv_direct_seek<F: Fn() -> bool>(
        &self,
        session: &StreamSession,
        eng_lock: &mut Option<SymphoniaEngine>,
        target_seek: i64,
        is_superseded: &F,
    ) -> Option<u64> {
        if target_seek <= 0 {
            return None;
        }
        let ext_hint = {
            let e = (*eng_lock).as_ref()?;
            if !e.is_mkv_or_webm() {
                return None;
            }
            if e.container_format() == "WebM" {
                "webm"
            } else {
                "mkv"
            }
        };

        let head_bytes = session.head_bytes_copy();
        let (_, scale_ns, first_cluster_opt) = ByteTimeMap::parse_mkv_stream_info(&head_bytes)?;
        let first_cluster = first_cluster_opt.unwrap_or_else(|| session.audio_start_offset());
        if first_cluster == 0 || (first_cluster as usize) > head_bytes.len() {
            return None;
        }
        let patched_head = ByteTimeMap::build_streaming_mkv_head(&head_bytes, first_cluster)?;
        let dur_ms = self.dur_ms.load(Ordering::Relaxed);
        let (r_start, r_end, _) = session.body_metrics();

        let pick_anchor_le = |pts: &[(u64, i64)]| -> Option<(u64, i64)> {
            let mut best: Option<(u64, i64)> = None;
            for &(off, ms) in pts {
                if off >= first_cluster
                    && ms <= target_seek
                    && best.is_none_or(|(_, bms)| ms >= bms)
                {
                    best = Some((off, ms));
                }
            }
            best
        };

        // Step 1: check RAM `Body` clusters near target so in-RAM clusters are indexed too.
        let est_opt = session.estimate_byte_for_ms(target_seek);
        if r_end > r_start.saturating_add(64) {
            let center = est_opt.unwrap_or(r_start).clamp(r_start, r_end);
            let win_start = center.saturating_sub(192 * 1024).max(r_start);
            let win_len = ((r_end - win_start) as usize).min(384 * 1024);
            if win_len >= 64 {
                let mut buf = vec![0u8; win_len];
                let got = session.read_cached_body_at(win_start, &mut buf);
                let clusters = ByteTimeMap::scan_mkv_clusters_in_slice(
                    &buf[..got],
                    win_start,
                    scale_ns,
                    dur_ms,
                );
                session.merge_byte_time_anchors(clusters);
            }
        }

        let mut best = pick_anchor_le(&session.byte_time_anchors());
        let need_probe = best.is_none_or(|(_, ms)| target_seek.saturating_sub(ms) > 6_500);
        if need_probe && (session.has_probe_fetcher() || session.supports_range()) {
            let audio_end = session.audio_end_offset().unwrap_or(u64::MAX);
            let mut guess = session
                .estimate_byte_for_ms(target_seek)
                .unwrap_or(first_cluster)
                .max(first_cluster)
                .min(audio_end.saturating_sub(64));
            for _hop in 0..6 {
                if is_superseded() {
                    return None;
                }
                let win_start = guess.saturating_sub(80 * 1024).max(first_cluster);
                let mut buf = vec![0u8; 160 * 1024];
                let got = match session.read_probe_window(win_start, &mut buf) {
                    Some(Ok(n)) if n >= 32 => n,
                    _ => break,
                };
                let clusters = ByteTimeMap::scan_mkv_clusters_in_slice(
                    &buf[..got],
                    win_start,
                    scale_ns,
                    dur_ms,
                );
                if clusters.is_empty() {
                    if win_start > first_cluster {
                        guess = win_start.saturating_sub(80 * 1024).max(first_cluster);
                        continue;
                    }
                    break;
                }
                session.merge_byte_time_anchors(clusters.clone());
                best = pick_anchor_le(&session.byte_time_anchors());
                if best.is_some_and(|(_, ms)| target_seek.saturating_sub(ms) <= 6_500) {
                    break;
                }
                let first_c = clusters[0];
                let last_c = *clusters.last().unwrap();
                if first_c.1 > target_seek && win_start > first_cluster {
                    let est = session
                        .estimate_byte_for_ms(target_seek)
                        .unwrap_or_else(|| win_start.saturating_sub(96 * 1024));
                    guess = est
                        .min(win_start.saturating_sub(96 * 1024))
                        .max(first_cluster);
                } else if last_c.1 < target_seek {
                    let scanned_end = win_start.saturating_add(got as u64);
                    let min_next = scanned_end
                        .max(last_c.0)
                        .saturating_add(64 * 1024);
                    let est = session
                        .estimate_byte_for_ms(target_seek)
                        .unwrap_or(min_next);
                    guess = est
                        .max(min_next)
                        .min(audio_end.saturating_sub(64));
                } else {
                    break;
                }
            }
        } else if need_probe && !session.has_probe_fetcher() && !session.supports_range() {
            let audio_end = session.audio_end_offset().unwrap_or(u64::MAX);
            let est = est_opt
                .unwrap_or(first_cluster)
                .max(first_cluster)
                .min(audio_end.saturating_sub(64));
            let mut chunk_off = est.saturating_sub(256 * 1024).max(first_cluster);
            for _chunk in 0..4 {
                if is_superseded() || chunk_off >= audio_end {
                    break;
                }
                let max_len = (audio_end.saturating_sub(chunk_off)).min(256 * 1024) as usize;
                if max_len < 64 {
                    break;
                }
                let mut buf = vec![0u8; max_len];
                let got = Self::read_blocking_window_non_range(
                    session,
                    chunk_off,
                    &mut buf,
                    max_len.min(96 * 1024),
                    is_superseded,
                );
                if got < 32 {
                    break;
                }
                let clusters = ByteTimeMap::scan_mkv_clusters_in_slice(
                    &buf[..got],
                    chunk_off,
                    scale_ns,
                    dur_ms,
                );
                if !clusters.is_empty() {
                    session.merge_byte_time_anchors(clusters.clone());
                    best = pick_anchor_le(&session.byte_time_anchors())
                        .or_else(|| clusters.first().copied());
                    break;
                }
                chunk_off = chunk_off.saturating_add(got as u64);
            }
        }

        let (cl_off, cl_ms) = best?;
        if session.supports_range() && target_seek.saturating_sub(cl_ms) > 15_000 {
            return None;
        }
        let (cur_r_start, cur_r_end, _) = session.body_metrics();
        let cur_est = session.estimate_byte_for_ms(target_seek);
        let in_ram = cl_off >= cur_r_start
            && cl_off < cur_r_end
            && (!session.supports_range()
                || cur_est.is_none_or(|eb| eb < cur_r_end)
                || session.is_eof());
        if in_ram {
            session.body.set_cursor(cl_off);
        } else {
            session.record_verified_byte_time_anchor(cl_off, cl_ms);
            session.reanchor_circular_after_probe_seek(cl_off, cl_off);
        }

        let _suspend_probe = session.suspend_probe_mode();
        session.set_decoding_audio(false);
        let reader = session.create_reader();
        let opened = SymphoniaEngine::new_windowed_mkv(patched_head, cl_off, reader, ext_hint);
        session.set_decoding_audio(true);
        if is_superseded() {
            return None;
        }
        let mut new_eng = opened.ok()?;
        let cl_u64 = cl_ms.max(0) as u64;
        let effective_ms = (target_seek.max(0) as u64).max(cl_u64);
        if effective_ms > cl_u64.saturating_add(35) {
            let _ = new_eng.advance_to_ms_cancellable(effective_ms.saturating_sub(30), is_superseded);
            if is_superseded() {
                return None;
            }
        }
        drop(_suspend_probe);
        new_eng.set_anchor_ms(effective_ms);
        *eng_lock = Some(new_eng);
        crate::map_log!(
            4,
            "[DECODER] MKV/WebM direct seek target={}ms -> actual={}ms (cluster_off={})",
            target_seek,
            effective_ms,
            cl_off
        );
        Some(effective_ms)
    }

    /// Attempts a direct AAC ADTS frame-sync seek to `target_seek` ms on `session`, replacing
    /// `eng_lock` and aborting if `is_superseded()` returns `true`.
    fn try_adts_direct_seek<F: Fn() -> bool>(
        &self,
        session: &StreamSession,
        eng_lock: &mut Option<SymphoniaEngine>,
        target_seek: i64,
        is_superseded: &F,
    ) -> Option<u64> {
        if target_seek <= 0 {
            return None;
        }
        if !eng_lock.as_ref().is_some_and(|e| e.is_adts_stream()) {
            return None;
        }
        let audio_start = session.audio_start_offset();
        let audio_end = session.audio_end_offset()?;
        let est_byte = session.estimate_byte_for_ms(target_seek)?.max(audio_start);
        // Preserve `OutOfRange` / pre-seek fallback when seek overshoots real audio tail.
        if est_byte.saturating_add(32) >= audio_end {
            return None;
        }
        let (r_start, r_end, _) = session.body_metrics();
        let in_ram_window = est_byte >= r_start && est_byte.saturating_add(64) < r_end;
        let scan_base = if in_ram_window && r_end.saturating_sub(est_byte) < 2048 {
            est_byte.saturating_sub(2048).max(r_start)
        } else {
            est_byte
        };

        let mut buf = [0u8; 8192];
        let got = if in_ram_window {
            let max_len = ((r_end - scan_base) as usize).min(buf.len());
            session.read_cached_body_at(scan_base, &mut buf[..max_len])
        } else if session.has_probe_fetcher() {
            let max_len = ((audio_end - scan_base) as usize).min(buf.len());
            match session.read_probe_window(scan_base, &mut buf[..max_len]) {
                Some(Ok(n)) => n,
                _ => return None,
            }
        } else if !session.supports_range() {
            let max_len = ((audio_end - scan_base) as usize).min(buf.len());
            Self::read_blocking_window_non_range(
                session,
                scan_base,
                &mut buf[..max_len],
                max_len.min(4096),
                is_superseded,
            )
        } else {
            return None;
        };
        let sync_rel = ByteTimeMap::find_verified_adts_sync(&buf[..got])?;
        let sync_off = scan_base.saturating_add(sync_rel as u64);
        if sync_off >= audio_end {
            return None;
        }

        let (cur_r_start, cur_r_end, _) = session.body_metrics();
        let in_ram = sync_off >= cur_r_start && sync_off < cur_r_end;
        if in_ram {
            session.body.set_cursor(sync_off);
        } else {
            session.reanchor_circular_after_probe_seek(sync_off, sync_off);
        }

        session.set_decoding_audio(false);
        let reader = session.create_reader();
        let opened = SymphoniaEngine::new_windowed_adts(sync_off, reader);
        session.set_decoding_audio(true);
        if is_superseded() {
            return None;
        }
        let mut new_eng = opened.ok()?;
        new_eng.set_anchor_ms(target_seek as u64);
        *eng_lock = Some(new_eng);
        crate::map_log!(
            4,
            "[DECODER] ADTS direct seek target={}ms (sync_off={})",
            target_seek,
            sync_off
        );
        Some(target_seek as u64)
    }

    /// Positions `session` circular buffer cursor at `offset` if already in RAM, or reanchors it.
    #[inline]
    fn position_body_for_direct_seek(session: &StreamSession, offset: u64) {
        let (r_start, r_end, _) = session.body_metrics();
        if offset >= r_start && offset < r_end {
            session.body.set_cursor(offset);
        } else {
            session.reanchor_circular_after_probe_seek(offset, offset);
        }
    }

    /// Restores `session` circular buffer cursor after advancing a windowed demuxer past `base_offset`.
    #[inline]
    fn resume_body_after_direct_advance(session: &StreamSession, base_offset: u64) {
        let (now_r_start, now_r_end, _) = session.body_metrics();
        let resume_cursor = session.probe_seek_tracking().1.max(base_offset);
        if resume_cursor >= now_r_start && resume_cursor <= now_r_end {
            session.body.set_cursor(resume_cursor);
        } else {
            session.reanchor_circular_after_probe_seek(base_offset, resume_cursor);
        }
    }

    /// Attempts a direct MP3 frame-sync seek to `target_seek` ms on a non-Range `session`,
    /// replacing `eng_lock` and aborting if `is_superseded()` returns `true`.
    fn try_mp3_direct_seek<F: Fn() -> bool>(
        &self,
        session: &StreamSession,
        eng_lock: &mut Option<SymphoniaEngine>,
        target_seek: i64,
        is_superseded: &F,
    ) -> Option<u64> {
        if target_seek <= 0 || session.supports_range() {
            return None;
        }
        let need_mp3_direct = eng_lock
            .as_ref()
            .is_some_and(|e| e.is_mp3_stream() && (e.duration_ms().is_none() || e.is_windowed()));
        if !need_mp3_direct {
            return None;
        }
        if session.is_fully_buffered() {
            session.set_decoding_audio(false);
            let reader = session.create_reader();
            let opened = SymphoniaEngine::new_with_options(reader, Some("mp3"), false);
            session.set_decoding_audio(true);
            if let Ok(new_eng) = opened {
                if new_eng.duration_ms().is_some() {
                    *eng_lock = Some(new_eng);
                    return None;
                }
            }
        }
        let audio_start = session.audio_start_offset();
        let audio_end = session.audio_end_offset()?;
        let est_byte = session.estimate_byte_for_ms(target_seek)?.max(audio_start);
        if est_byte.saturating_add(64) >= audio_end {
            return None;
        }
        let scan_base = est_byte.saturating_sub(2048).max(audio_start);
        let (r_start, r_end, _) = session.body_metrics();
        let max_len = (audio_end.saturating_sub(scan_base)).min(8192) as usize;
        if max_len < 16 {
            return None;
        }
        let mut buf = vec![0u8; max_len];
        let got = if scan_base >= r_start && scan_base.saturating_add(256) <= r_end {
            session.read_cached_body_at(scan_base, &mut buf)
        } else {
            Self::read_blocking_window_non_range(
                session,
                scan_base,
                &mut buf,
                max_len.min(4096),
                is_superseded,
            )
        };
        let sync_rel = ByteTimeMap::find_verified_mpeg_sync(&buf[..got])?;
        let sync_off = scan_base.saturating_add(sync_rel as u64);
        if sync_off >= audio_end {
            return None;
        }
        Self::position_body_for_direct_seek(session, sync_off);
        session.set_decoding_audio(false);
        let reader = session.create_reader();
        let opened = SymphoniaEngine::new_windowed_mp3(sync_off, reader);
        session.set_decoding_audio(true);
        if is_superseded() {
            return None;
        }
        let mut new_eng = opened.ok()?;
        new_eng.set_anchor_ms(target_seek as u64);
        *eng_lock = Some(new_eng);
        crate::map_log!(
            4,
            "[DECODER] MP3 direct seek target={}ms (sync_off={})",
            target_seek,
            sync_off
        );
        Some(target_seek as u64)
    }

    /// Attempts a direct FLAC frame-window seek to `target_seek` ms on a non-Range `session`,
    /// replacing `eng_lock` and aborting if `is_superseded()` returns `true`.
    fn try_flac_direct_seek<F: Fn() -> bool>(
        &self,
        session: &StreamSession,
        eng_lock: &mut Option<SymphoniaEngine>,
        target_seek: i64,
        is_superseded: &F,
    ) -> Option<u64> {
        if target_seek <= 0 || session.supports_range() {
            return None;
        }
        if !eng_lock.as_ref().is_some_and(|e| e.is_flac_stream()) {
            return None;
        }
        let head_bytes = session.head_bytes_copy();
        let (sr, min_bs, max_bs) = ByteTimeMap::parse_flac_stream_info(&head_bytes)?;
        let first_frame = ByteTimeMap::parse_flac_first_frame_offset(&head_bytes)?;
        let audio_end = session.audio_end_offset().unwrap_or(u64::MAX);
        let max_dur_ms = self.dur_ms.load(Ordering::Relaxed);
        let target_sample = ((target_seek.max(0) as u128 * sr as u128) / 1000) as u64;

        let flac_head = if let Some(h) = head_bytes.get(..first_frame as usize) {
            h.to_vec()
        } else {
            let fp = head_bytes.windows(4).position(|w| w == b"fLaC")?;
            let si = head_bytes.get(fp + 8..fp + 42)?;
            let mut v = Vec::with_capacity(42);
            v.extend_from_slice(b"fLaC");
            v.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
            v.extend_from_slice(si);
            v
        };

        let mut chosen: Option<(u64, u64, i64)> = None;
        let (r_start, r_end, _) = session.body_metrics();

        // Path A: in-RAM binary search (zero network I/O).
        if r_end > r_start.saturating_add(64) {
            let start_frames = Self::scan_flac_frames_at(
                session, r_start, 24 * 1024, sr, min_bs, max_bs, max_dur_ms, true,
            );
            let end_probe = r_end.saturating_sub(24 * 1024).max(r_start);
            let end_frames = Self::scan_flac_frames_at(
                session,
                end_probe,
                (r_end - end_probe) as usize,
                sr,
                min_bs,
                max_bs,
                max_dur_ms,
                true,
            );
            let mut collected: Vec<(u64, u64, i64)> = Vec::new();
            collected.extend_from_slice(&start_frames);
            collected.extend_from_slice(&end_frames);

            if let (Some(&(_, s_lo, _)), Some(&(_, s_hi, _))) =
                (start_frames.first(), end_frames.last())
            {
                if target_sample >= s_lo && target_sample <= s_hi {
                    let mut lo = r_start;
                    let mut hi = r_end;
                    for _ in 0..10 {
                        if is_superseded() || hi.saturating_sub(lo) <= 40 * 1024 {
                            break;
                        }
                        let mid = lo + (hi - lo) / 2;
                        let scan_len = ((hi - mid) as usize).clamp(4096, 24 * 1024);
                        let mid_frames = Self::scan_flac_frames_at(
                            session, mid, scan_len, sr, min_bs, max_bs, max_dur_ms, true,
                        );
                        if mid_frames.is_empty() {
                            break;
                        }
                        collected.extend_from_slice(&mid_frames);
                        let (first_o, first_s, _) = mid_frames[0];
                        let (_, last_s, _) = *mid_frames.last().unwrap();
                        if last_s < target_sample {
                            lo = mid.max(first_o);
                        } else if first_s > target_sample {
                            hi = first_o.saturating_add(64);
                        } else {
                            lo = first_o.saturating_sub(4096).max(r_start);
                            hi = (mid + scan_len as u64).min(r_end);
                            break;
                        }
                    }
                    let final_len = (hi.saturating_sub(lo) as usize).clamp(8 * 1024, 64 * 1024);
                    let bracket_frames = Self::scan_flac_frames_at(
                        session,
                        lo,
                        final_len.min((r_end - lo) as usize),
                        sr,
                        min_bs,
                        max_bs,
                        max_dur_ms,
                        true,
                    );
                    if !bracket_frames.is_empty() {
                        chosen = bracket_frames
                            .iter()
                            .rev()
                            .find(|f| f.1 <= target_sample)
                            .copied()
                            .or_else(|| bracket_frames.first().copied());
                        collected.extend_from_slice(&bracket_frames);
                    }
                }
            }
            if !collected.is_empty() {
                let anchors: Vec<(u64, i64)> = collected.iter().map(|&(o, _, m)| (o, m)).collect();
                let seek_pts: Vec<(u64, u64)> = collected.iter().map(|&(o, s, _)| (o, s)).collect();
                session.merge_byte_time_anchors(anchors);
                session.record_flac_seek_points(&seek_pts);
            }
        }

        // Path B: out-of-buffer non-Range path (single flush, sequential scan, 0 bisection).
        if chosen.is_none() && !is_superseded() {
            let est_byte = session
                .estimate_byte_for_ms(target_seek)?
                .clamp(first_frame, audio_end.saturating_sub(64));
            let mut probe_off = est_byte.saturating_sub(256 * 1024).max(first_frame);
            let mut found_frames: Vec<(u64, u64, i64)> = Vec::new();
            for _chunk in 0..2 {
                if is_superseded() || probe_off >= audio_end {
                    break;
                }
                let req_len = (audio_end.saturating_sub(probe_off)).min(128 * 1024) as usize;
                if req_len < 64 {
                    break;
                }
                let mut buf = vec![0u8; req_len];
                let got = Self::read_blocking_window_non_range(
                    session,
                    probe_off,
                    &mut buf,
                    req_len.min(64 * 1024),
                    is_superseded,
                );
                if got < 32 {
                    break;
                }
                let frames = ByteTimeMap::scan_flac_frames_in_slice(
                    &buf[..got],
                    probe_off,
                    sr,
                    min_bs,
                    max_bs,
                    max_dur_ms,
                );
                if !frames.is_empty() {
                    found_frames = frames;
                    break;
                }
                probe_off = probe_off.saturating_add(got as u64);
            }
            if !found_frames.is_empty() {
                let anchors: Vec<(u64, i64)> =
                    found_frames.iter().map(|&(o, _, m)| (o, m)).collect();
                let seek_pts: Vec<(u64, u64)> =
                    found_frames.iter().map(|&(o, s, _)| (o, s)).collect();
                session.merge_byte_time_anchors(anchors);
                session.record_flac_seek_points(&seek_pts);
                chosen = found_frames
                    .iter()
                    .rev()
                    .find(|f| f.1 <= target_sample)
                    .copied()
                    .or_else(|| found_frames.first().copied());
            }
        }

        let (chosen_off, _, chosen_ms) = chosen?;
        Self::position_body_for_direct_seek(session, chosen_off);

        session.set_decoding_audio(false);
        let reader = session.create_reader();
        let opened = SymphoniaEngine::new_windowed_flac(flac_head, chosen_off, reader);
        session.set_decoding_audio(true);
        if is_superseded() {
            return None;
        }
        let mut new_eng = opened.ok()?;
        let chosen_u64 = chosen_ms.max(0) as u64;
        let actual_ms = if chosen_u64.saturating_add(50) < (target_seek as u64) {
            let walked = new_eng
                .advance_to_ms_cancellable((target_seek as u64).saturating_sub(40), is_superseded)
                .unwrap_or(chosen_u64);
            if is_superseded() {
                return None;
            }
            walked.max(chosen_u64)
        } else {
            chosen_u64
        };
        Self::resume_body_after_direct_advance(session, chosen_off);
        new_eng.set_anchor_ms(actual_ms);
        *eng_lock = Some(new_eng);
        crate::map_log!(
            4,
            "[DECODER] FLAC direct seek target={}ms -> actual={}ms (off={})",
            target_seek,
            actual_ms,
            chosen_off
        );
        Some(actual_ms)
    }

    /// Scans cached RAM bytes in `session` around `target_seek` ms for WavPack block headers
    /// and injects them as seek checkpoints into `eng`.
    fn seed_wavpack_ram_checkpoints(session: &StreamSession, eng: &mut SymphoniaEngine, target_seek: i64) {
        if !eng.is_wavpack_stream() {
            return;
        }
        let sr = eng.sample_rate().max(1);
        let dur_ms = eng.duration_ms().map(|d| d as i64).unwrap_or(0);
        let (r_start, r_end, _) = session.body_metrics();
        if r_end <= r_start.saturating_add(64) {
            return;
        }
        let est = session.estimate_byte_for_ms(target_seek).unwrap_or(r_start).clamp(r_start, r_end);
        let scan_start = est.saturating_sub(128 * 1024).max(r_start);
        let scan_len = ((r_end - scan_start) as usize).min(384 * 1024);
        if scan_len < 64 {
            return;
        }
        let mut buf = vec![0u8; scan_len];
        let got = session.read_cached_body_at(scan_start, &mut buf);
        let blocks = ByteTimeMap::extract_wavpack_blocks_in_slice(&buf[..got], scan_start, sr, dur_ms);
        if blocks.is_empty() {
            return;
        }
        let mut pts: Vec<(u64, u64)> = Vec::with_capacity(blocks.len() * 2);
        let mut map_anchors: Vec<(u64, i64)> = Vec::with_capacity(blocks.len());
        for (off, blen, blk_idx, blk_samples) in blocks {
            pts.push((blk_idx, off));
            pts.push((blk_idx.saturating_add(blk_samples as u64), off.saturating_add(blen as u64)));
            let ms = ((blk_idx as u128 * 1000) / sr as u128) as i64;
            map_anchors.push((off, ms));
        }
        eng.inject_wavpack_checkpoints(&pts);
        session.merge_byte_time_anchors(map_anchors);
    }

    /// Processes a pending seek request if one exists.
    /// Returns `true` if the main worker loop should `continue` immediately.
    fn handle_pending_seek(&mut self) -> bool {
        let packed = self.seek_packed.swap(0, Ordering::AcqRel);
        if packed == 0 {
            return false;
        }
        let gen = (packed >> 40) as i64;
        if let Ok(sess_guard) = self.session_arc.read() {
            if let Some(ref session) = *sess_guard {
                session.acknowledge_seek_gen(gen as u64);
            }
        }
        let target_seek = (packed & 0xFF_FFFF_FFFF) as i64;
        let start_open_gen = self.open_gen.load(Ordering::Acquire);
        let is_superseded = || {
            self.seek_packed.load(Ordering::Acquire) != 0
                || self.seek_req.load(Ordering::Acquire) != gen
                || self.open_gen.load(Ordering::Acquire) != start_open_gen
        };
        crate::map_log!(4, "[DECODER] executing seek to {}ms (gen={})", target_seek, gen);

        let cur_dev_sr = self.dev_sr_arc.load(Ordering::Relaxed).max(8000) as i64;
        let dur = self.dur_ms.load(Ordering::Relaxed);
        if dur > 0 && target_seek >= dur {
            if !is_superseded() {
                crate::map_log!(
                    4,
                    "[DECODER] seek target {}ms >= duration {}ms; marking exhausted",
                    target_seek,
                    dur
                );
                self.decoder_eof_arc.store(true, Ordering::Relaxed);
                self.track_exhausted.store(true, Ordering::Release);
                self.pos_ms.store(dur, Ordering::Relaxed);
                let f = if cur_dev_sr > 0 {
                    (dur * cur_dev_sr * 1024) / 1000
                } else {
                    0
                };
                self.pos_frames.store(f, Ordering::Relaxed);
                self.tele
                    .post_event(EventType::Position, MapEventData { position_ms: dur });
                let _ = self.seek_req.compare_exchange(
                    gen,
                    -1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            return true;
        }

        {
            let cur_flush = self.flush_generation.load(Ordering::Acquire);
            let start_wait = MonotonicInstant::now();
            while self.flush_acknowledged.load(Ordering::Acquire) < cur_flush
                && start_wait.elapsed() < Duration::from_millis(20)
            {
                if is_superseded() {
                    return true;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }

        if is_superseded() {
            return true;
        }

        let was_eof = self.decoder_eof_arc.swap(false, Ordering::Relaxed);
        let session_opt = self
            .session_arc
            .read()
            .ok()
            .and_then(|g| g.as_ref().cloned());
        if let Some(ref session) = session_opt {
            session.reset_probe_seek_tracking();
        }
        let probe_guard = session_opt.as_ref().map(|s| s.enter_probe());
        let flush_seq_before = session_opt.as_ref().map(|s| s.flush_seq()).unwrap_or(0);
        let mut seek_ok = true;
        let mut committed_seek_ms = target_seek;
        let mut actual_seek_ms_opt: Option<u64> = None;
        let mut fallback_pos_ms: Option<i64> = None;
        let mut hls_did_jump = false;
        let mut direct_or_ape_reanchored = false;
        let mut non_range_est_in_ram = true;
        let mut deferred_non_range_reanchor = false;
        let mut is_mp4_stream = false;

        if let Ok(mut eng_lock) = self.engine_arc.lock() {
            if is_superseded() {
                drop(probe_guard);
                return true;
            }
            let engine_was_eof = was_eof || eng_lock.as_ref().is_some_and(|e| e.has_reached_eof());
            let mut reinit = false;
            let is_stream = self.is_stream_arc.load(Ordering::Relaxed);
            if is_stream {
                if let Some(ref session) = session_opt {
                    if !session.supports_range() && session.hls_vod().is_none() {
                        non_range_est_in_ram = if target_seek == 0 {
                            session.try_seek_cached(session.audio_start_offset()).0
                        } else {
                            session.estimate_byte_for_ms(target_seek).is_some_and(|b| {
                                let (rs, re, _) = session.body_metrics();
                                b >= rs && b < re
                            })
                        };
                        if !non_range_est_in_ram
                            && PlaybackState::from_i32(self.state.load(Ordering::Relaxed))
                                == PlaybackState::Playing
                        {
                            self.set_buffering(true);
                        }
                    }
                }
            }
            if is_stream {
                if let Some(vod) = session_opt.as_ref().and_then(|s| s.hls_vod()) {
                    if let Some(ref session) = session_opt {
                        match self.try_hls_vod_seek(
                            session,
                            &vod,
                            &mut eng_lock,
                            target_seek,
                            &is_superseded,
                        ) {
                            Ok((actual, jumped)) => {
                                actual_seek_ms_opt = Some(actual);
                                hls_did_jump = jumped;
                                reinit = true;
                            }
                            Err(()) => {
                                seek_ok = false;
                                fallback_pos_ms =
                                    eng_lock.as_ref().map(|eng| eng.position_ms() as i64);
                                reinit = true;
                            }
                        }
                    }
                }
            }
            if !reinit && target_seek == 0 && is_stream {
                if let Some(ref session) = session_opt {
                    let target_off = session.audio_start_offset();
                    let (hit, contig) = session.try_seek_cached(target_off);
                    if !hit || !contig {
                        session.flush(target_off);
                    }
                    session.set_decoding_audio(false);
                    let allow_scan = session.is_fully_buffered();
                    let head_bytes = session.head_bytes_copy();
                    let flac_pts = session.flac_seek_points();
                    if let (false, Some(first_frame), false) = (
                        session.has_native_flac_seektable(),
                        ByteTimeMap::parse_flac_first_frame_offset(&head_bytes),
                        flac_pts.is_empty(),
                    ) {
                        if let Some((vhead, vdelta)) =
                            ByteTimeMap::build_synthetic_flac_head(&head_bytes, first_frame, &flac_pts)
                        {
                            if let Ok(new_eng) = SymphoniaEngine::new_patched_flac(
                                vhead,
                                vdelta,
                                session.create_reader(),
                            ) {
                                *eng_lock = Some(new_eng);
                                actual_seek_ms_opt = Some(0);
                                reinit = true;
                            }
                        }
                    }
                    if !reinit {
                        let reader = session.create_reader();
                        if let Ok(new_eng) = SymphoniaEngine::new_with_options(reader, None, allow_scan) {
                            *eng_lock = Some(new_eng);
                            actual_seek_ms_opt = Some(0);
                            reinit = true;
                        }
                    }
                    session.set_decoding_audio(true);
                }
            }
            if !reinit && is_stream && target_seek > 0 {
                if let Some(ref session) = session_opt {
                    if let Some(actual) =
                        self.try_ogg_direct_seek(session, &mut eng_lock, target_seek, &is_superseded)
                            .or_else(|| {
                                self.try_mkv_direct_seek(
                                    session,
                                    &mut eng_lock,
                                    target_seek,
                                    &is_superseded,
                                )
                            })
                            .or_else(|| {
                                self.try_adts_direct_seek(
                                    session,
                                    &mut eng_lock,
                                    target_seek,
                                    &is_superseded,
                                )
                            })
                            .or_else(|| {
                                self.try_flac_direct_seek(
                                    session,
                                    &mut eng_lock,
                                    target_seek,
                                    &is_superseded,
                                )
                            })
                            .or_else(|| {
                                self.try_mp3_direct_seek(
                                    session,
                                    &mut eng_lock,
                                    target_seek,
                                    &is_superseded,
                                )
                            })
                    {
                        let target_u64 = target_seek.max(0) as u64;
                        if actual > target_u64.saturating_add(250)
                            || actual.saturating_add(1500) < target_u64
                        {
                            committed_seek_ms = actual as i64;
                        }
                        actual_seek_ms_opt = Some(actual);
                        direct_or_ape_reanchored = true;
                        reinit = true;
                    }
                }
            }
            if !reinit {
                let mut seek_target_for_eng = target_seek;
                if is_stream {
                    if let (Some(ref session), Some(ref mut eng)) = (&session_opt, &mut *eng_lock) {
                        Self::seed_wavpack_ram_checkpoints(session, eng, target_seek);
                    }
                    let adjusted_seek_opt =
                        if let (Some(ref session), Some(ref eng)) = (&session_opt, &*eng_lock) {
                            if eng.is_flac_stream() && !session.has_native_flac_seektable() {
                                Self::prepare_patched_flac_seek(
                                    &mut eng_lock,
                                    session,
                                    target_seek,
                                    &is_superseded,
                                )
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                    if let Some(adj_ms) = adjusted_seek_opt {
                        seek_target_for_eng = adj_ms;
                        committed_seek_ms = adj_ms;
                    }
                }
                let recover_hint = eng_lock.as_ref().and_then(|e| e.container_hint_ext());
                if engine_was_eof && eng_lock.as_ref().is_some_and(|e| e.is_mp4_stream()) {
                    if let Some(fresh) = self.try_reopen_fresh_engine(recover_hint) {
                        *eng_lock = Some(fresh);
                        if let Some(ref session) = session_opt {
                            session.reset_probe_seek_tracking();
                        }
                        crate::map_log!(
                            3,
                            "[DECODER] proactively reopened MP4 demuxer after EOF before seek_ms({})",
                            target_seek
                        );
                    }
                }
                let pre_seek_ms = eng_lock.as_ref().map(|eng| eng.position_ms()).unwrap_or(0);
                let seek_res = eng_lock
                    .as_mut()
                    .map(|eng| eng.seek_ms_with_actual(seek_target_for_eng.max(0) as u64));
                match seek_res {
                    Some(Ok(actual_ms)) => {
                        let mut resolved_actual = actual_ms;
                        // Fallback guard if a non-windowed local MKV overran Cue cluster.
                        if eng_lock.as_ref().is_some_and(|e| e.is_mkv_or_webm())
                            && actual_ms > (seek_target_for_eng.max(0) as u64).saturating_add(400)
                            && seek_target_for_eng > 0
                        {
                            for backoff in [5_200u64, 10_500, 16_000] {
                                if is_superseded() {
                                    break;
                                }
                                let probe_ms = (seek_target_for_eng as u64).saturating_sub(backoff);
                                if let Some(ref session) = session_opt {
                                    session.reset_probe_seek_tracking();
                                }
                                if let Some(mut fresh) = self.try_reopen_fresh_engine(recover_hint) {
                                    if let Some(ref session) = session_opt {
                                        session.reset_probe_seek_tracking();
                                    }
                                    if let Ok(r_ms) = fresh.seek_ms_with_actual(probe_ms) {
                                        if r_ms <= seek_target_for_eng as u64 {
                                            let stop_ms =
                                                (seek_target_for_eng as u64).saturating_sub(150);
                                            let walked = if r_ms < stop_ms {
                                                fresh.advance_to_ms(stop_ms).unwrap_or(r_ms)
                                            } else {
                                                r_ms
                                            };
                                            fresh.set_anchor_ms(seek_target_for_eng as u64);
                                            resolved_actual = walked;
                                            *eng_lock = Some(fresh);
                                            break;
                                        }
                                    }
                                }
                                if probe_ms == 0 {
                                    break;
                                }
                            }
                        }
                        if is_stream {
                            if let (Some(ref session), Some((f_start, f_end))) = (
                                &session_opt,
                                eng_lock.as_ref().and_then(|e| e.ape_current_frame_byte_range()),
                            ) {
                                let (r_start, r_end, _) = session.body_metrics();
                                let in_ram = f_start >= r_start
                                    && (f_end <= r_end
                                        || (session.is_eof() && f_start < r_end));
                                if in_ram {
                                    session.body.set_cursor(f_start);
                                } else {
                                    session.flush(f_start);
                                }
                                direct_or_ape_reanchored = true;
                            }
                        }
                        actual_seek_ms_opt = Some(resolved_actual);
                        crate::map_log!(
                            3,
                            "[DECODER] seek_ms({}) succeeded (actual={}ms)",
                            target_seek,
                            resolved_actual
                        );
                    }
                    Some(Err(e)) => {
                        let is_ebml_ancestor = e.to_string().contains("not an ancestor");
                        let is_adts_overshoot = recover_hint == Some("aac")
                            && matches!(
                                e,
                                symphonia::core::errors::Error::SeekError(
                                    symphonia::core::errors::SeekErrorKind::OutOfRange
                                )
                            );
                        let is_unseekable_recoverable = matches!(
                            e,
                            symphonia::core::errors::Error::SeekError(
                                symphonia::core::errors::SeekErrorKind::Unseekable
                                    | symphonia::core::errors::SeekErrorKind::ForwardOnly
                            )
                        ) && session_opt
                            .as_ref()
                            .is_some_and(|s| s.is_fully_buffered());
                        let mut recovered = false;
                        if engine_was_eof
                            || is_ebml_ancestor
                            || is_adts_overshoot
                            || is_unseekable_recoverable
                        {
                            let restore_ms = if is_adts_overshoot {
                                pre_seek_ms.min(target_seek.max(0) as u64)
                            } else {
                                target_seek as u64
                            };
                            if let Some((new_eng, actual_ms)) =
                                self.try_reopen_for_seek_recovery(recover_hint, restore_ms)
                            {
                                *eng_lock = Some(new_eng);
                                actual_seek_ms_opt = Some(actual_ms);
                                recovered = true;
                                if is_adts_overshoot {
                                    committed_seek_ms = restore_ms as i64;
                                    crate::map_log!(
                                        2,
                                        "[DECODER] recovered ADTS OutOfRange seek_ms({}) -> restored {}ms",
                                        target_seek,
                                        restore_ms
                                    );
                                } else {
                                    crate::map_log!(
                                        3,
                                        "[DECODER] recovered post-EOF seek_ms({}) via demuxer re-init",
                                        target_seek
                                    );
                                }
                            }
                        }
                        if !recovered {
                            crate::map_log!(
                                1,
                                "[DECODER] seek_ms({}) failed: {:?}",
                                target_seek,
                                e
                            );
                            seek_ok = false;
                            fallback_pos_ms =
                                eng_lock.as_ref().map(|eng| eng.position_ms() as i64);
                        }
                    }
                    None => {}
                }
            }
            is_mp4_stream = eng_lock.as_ref().is_some_and(|e| e.is_mp4_stream());
        }
        if let (Some(ref session), Some(actual_ms)) = (&session_opt, actual_seek_ms_opt) {
            if seek_ok {
                if session.hls_vod().is_some() || direct_or_ape_reanchored {
                    // HLS VOD / Direct-Windowed / APE exact boundaries are maintained authoritatively.
                } else if session.flush_seq() != flush_seq_before {
                    let flush_byte = session.last_flush_target();
                    if !session.has_byte_time_anchors()
                        || session.mapped_byte_to_ms(flush_byte, true) > target_seek
                    {
                        session.record_verified_byte_time_anchor(flush_byte, actual_ms as i64);
                    }
                } else if target_seek > 0 {
                    let (probe_seek_opt, probe_read_end) = session.probe_seek_tracking();
                    if !session.supports_range() && probe_seek_opt.is_none() {
                        deferred_non_range_reanchor = !non_range_est_in_ram;
                    } else {
                        let est_byte = session.estimate_byte_for_ms(actual_ms as i64);
                        let target_byte_opt = probe_seek_opt
                            .filter(|&p| probe_read_end.saturating_sub(p) <= 192 * 1024)
                            .or_else(|| {
                                est_byte.map(|e| {
                                    if probe_read_end > 0 {
                                        e.min(probe_read_end)
                                    } else {
                                        e
                                    }
                                })
                            });
                        if let Some(ab) = target_byte_opt {
                            let (r_start, r_end, _) = session.body_metrics();
                            if ab < r_start || ab >= r_end {
                                let reanchor_byte = if is_mp4_stream && probe_seek_opt.is_none() {
                                    session
                                        .floor_anchor_byte_for_ms(actual_ms as i64)
                                        .unwrap_or(ab)
                                        .min(ab)
                                } else {
                                    ab
                                };
                                session.reanchor_circular_after_probe_seek(
                                    reanchor_byte,
                                    probe_read_end,
                                );
                                if !session.has_byte_time_anchors()
                                    || session.mapped_byte_to_ms(reanchor_byte, true) > target_seek
                                {
                                    session.record_verified_byte_time_anchor(
                                        reanchor_byte,
                                        actual_ms as i64,
                                    );
                                }
                            } else {
                                // Wake network streamer immediately for in-buffer seeks near the forward edge.
                                session.body.set_cursor(ab);
                            }
                        }
                    }
                }
            }
        }
        drop(probe_guard);

        // Discard stale seek commit completely if stop/begin_open or a newer seek arrived
        // while `eng.seek_ms` was running (otherwise slow linear seeks overwrite newer pos_ms).
        if is_superseded() {
            return true;
        }

        if !seek_ok {
            self.decoder_eof_arc.store(was_eof, Ordering::Relaxed);
            if let Some(real_pos) = fallback_pos_ms {
                self.pos_ms.store(real_pos, Ordering::Relaxed);
                let f = if cur_dev_sr > 0 {
                    (real_pos * cur_dev_sr * 1024) / 1000
                } else {
                    0
                };
                self.pos_frames.store(f, Ordering::Relaxed);
                self.tele.post_event(
                    EventType::Position,
                    MapEventData {
                        position_ms: real_pos,
                    },
                );
            }
            let _ = self
                .seek_req
                .compare_exchange(gen, -1, Ordering::AcqRel, Ordering::Acquire);
            return true;
        }

        self.track_exhausted.store(false, Ordering::Release);
        self.pipeline.reset(committed_seek_ms == 0);
        self.silence_saved_arc.store(0, Ordering::Relaxed);
        self.tele.post_event(
            EventType::SilenceSaved,
            MapEventData {
                silence_saved_ms: 0,
            },
        );

        let seek_required_network = hls_did_jump
            || deferred_non_range_reanchor
            || session_opt.as_ref().is_some_and(|s| s.flush_seq() != flush_seq_before);
        if seek_required_network {
            if self.is_stream_arc.load(Ordering::Relaxed)
                && PlaybackState::from_i32(self.state.load(Ordering::Relaxed)) == PlaybackState::Playing
            {
                self.set_buffering(true);
            }
        } else {
            self.set_buffering(false);
        }

        if is_superseded() {
            return true;
        }

        self.pos_ms.store(committed_seek_ms, Ordering::Relaxed);
        let f = if cur_dev_sr > 0 {
            (committed_seek_ms * cur_dev_sr * 1024) / 1000
        } else {
            0
        };
        self.pos_frames.store(f, Ordering::Relaxed);
        self.tele.post_event(
            EventType::Position,
            MapEventData {
                position_ms: committed_seek_ms,
            },
        );

        // On in-RAM seeks, wait for the RT audio thread to acknowledge the ring flush (even on
        // 23–46ms OS audio periods) and prime `rtrb` with up to ~200ms of post-seek PCM BEFORE
        // clearing `seek_req = -1` so `AudioRenderer::render_pcm` never sees an empty ring or
        // spuriously flips `is_buffering = true`.
        if !seek_required_network && !is_superseded() {
            let cur_flush = self.flush_generation.load(Ordering::Acquire);
            let max_flush_wait =
                if PlaybackState::from_i32(self.state.load(Ordering::Relaxed))
                    == PlaybackState::Playing
                {
                    Duration::from_millis(100)
                } else {
                    Duration::from_millis(20)
                };
            let flush_wait = MonotonicInstant::now();
            while self.flush_acknowledged.load(Ordering::Acquire) < cur_flush
                && flush_wait.elapsed() < max_flush_wait
            {
                if is_superseded() {
                    return true;
                }
                thread::sleep(Duration::from_millis(1));
            }
            if self.flush_acknowledged.load(Ordering::Acquire) >= cur_flush {
                let dev_ch = (self.dev_ch_arc.load(Ordering::Relaxed) as usize).clamp(1, 16);
                let target_cushion = ((cur_dev_sr as usize) * dev_ch * 200) / 1000;
                for frame_step in 0..24 {
                    if is_superseded() {
                        return true;
                    }
                    let used_now = self
                        .producer_arc
                        .lock()
                        .ok()
                        .and_then(|g| {
                            g.as_ref()
                                .map(|p| p.capacity().saturating_sub(p.slots_available()))
                        })
                        .unwrap_or(target_cushion);
                    if used_now >= target_cushion {
                        break;
                    }
                    if frame_step > 0 && self.is_stream_arc.load(Ordering::Relaxed) {
                        if let Some(ref s) = session_opt {
                            if !s.is_eof() && s.body_unread_ahead() < 1024 {
                                break;
                            }
                        }
                    }
                    let mut got_pcm = false;
                    let mut hit_eof = false;
                    if let Ok(mut eng_lock) = self.engine_arc.lock() {
                        if let Some(ref mut eng) = *eng_lock {
                            match eng.decode_next_frame(&mut self.frame_buf) {
                                Ok(true) => {
                                    if !self.frame_buf.is_empty() {
                                        got_pcm = true;
                                        let nsr = eng.sample_rate();
                                        let nch = eng.channels();
                                        if nsr > 0 {
                                            self.sr_arc.store(nsr, Ordering::Relaxed);
                                        }
                                        if nch > 0 {
                                            self.ch_arc.store(nch, Ordering::Relaxed);
                                        }
                                    }
                                }
                                Ok(false) => {
                                    let io_trunc = eng.last_eof_was_io_truncation();
                                    let buf_eof = session_opt.as_ref().is_none_or(|s| s.is_eof());
                                    if !io_trunc || buf_eof {
                                        hit_eof = true;
                                    }
                                }
                                Err(_) => {}
                            }
                        }
                    }
                    if hit_eof {
                        self.decoder_eof_arc.store(true, Ordering::SeqCst);
                        self.pipeline.flush_resampler_into_pending();
                        self.pipeline.drain_pending_to(&self.producer_arc);
                        break;
                    }
                    if got_pcm {
                        let cur_track_sr = self.sr_arc.load(Ordering::Relaxed).max(8000);
                        let cur_track_ch =
                            (self.ch_arc.load(Ordering::Relaxed) as usize).clamp(1, 16);
                        let cur_silence_cfg = self.silence_cfg_arc.read();
                        let _ = self.pipeline.process_frame(
                            &self.frame_buf,
                            cur_track_sr,
                            cur_track_ch,
                            cur_dev_sr as u32,
                            dev_ch,
                            cur_silence_cfg,
                        );
                        self.pipeline.drain_pending_to(&self.producer_arc);
                    } else if frame_step > 0 {
                        break;
                    }
                }
            }
        }

        self.seek_req
            .compare_exchange(gen, -1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    }

    /// Reads `len` bytes starting at `offset` from `session` (using RAM cache when `cached_only`
    /// or probe cache otherwise) and scans FLAC frame headers using `sr`, `min_bs`, `max_bs`, and `dur_ms`.
    #[allow(clippy::too_many_arguments)]
    fn scan_flac_frames_at(
        session: &StreamSession,
        offset: u64,
        len: usize,
        sr: u32,
        min_bs: u16,
        max_bs: u16,
        dur_ms: i64,
        cached_only: bool,
    ) -> Vec<(u64, u64, i64)> {
        let mut buf = vec![0u8; len];
        let got = if cached_only {
            session.read_cached_body_at(offset, &mut buf)
        } else {
            match session.read_probe_window(offset, &mut buf) {
                Some(Ok(n)) => n,
                _ => 0,
            }
        };
        if got < 16 {
            return Vec::new();
        }
        ByteTimeMap::scan_flac_frames_in_slice(&buf[..got], offset, sr, min_bs, max_bs, dur_ms)
    }

    /// Probes FLAC frame anchors around `target_seek_ms` on `session` (cancelling if
    /// `is_superseded()` returns `true`) and synthesizes a patched FLAC `SEEKTABLE` engine in `eng_lock`.
    fn prepare_patched_flac_seek<F: Fn() -> bool>(
        eng_lock: &mut Option<SymphoniaEngine>,
        session: &StreamSession,
        target_seek_ms: i64,
        is_superseded: &F,
    ) -> Option<i64> {
        let head_bytes = session.head_bytes_copy();
        let (sr, min_bs, max_bs) = ByteTimeMap::parse_flac_stream_info(&head_bytes)?;
        let first_frame = ByteTimeMap::parse_flac_first_frame_offset(&head_bytes)?;
        let max_dur_ms = eng_lock
            .as_ref()
            .and_then(|e| e.duration_ms())
            .map(|d| d as i64)
            .unwrap_or(0);
        let target_sample = ((target_seek_ms.max(0) as u128 * sr as u128) / 1000) as u64;
        let mut found_pts: Vec<(u64, u64)> = vec![(first_frame, 0)];
        let mut adjusted_seek_ms: Option<i64> = None;

        let (r_start, r_end, _) = session.body_metrics();
        let mut in_ram_bracket = false;
        if r_end > r_start.saturating_add(64) {
            let start_frames = Self::scan_flac_frames_at(
                session,
                r_start,
                24 * 1024,
                sr,
                min_bs,
                max_bs,
                max_dur_ms,
                true,
            );
            let end_probe = r_end.saturating_sub(24 * 1024).max(r_start);
            let end_frames = Self::scan_flac_frames_at(
                session,
                end_probe,
                (r_end - end_probe) as usize,
                sr,
                min_bs,
                max_bs,
                max_dur_ms,
                true,
            );
            for &(off, smp, _) in start_frames.iter().chain(end_frames.iter()) {
                found_pts.push((off, smp));
            }
            if let (Some(&(_, s_lo, _)), Some(&(_, s_hi, _))) =
                (start_frames.first(), end_frames.last())
            {
                if target_sample >= s_lo && target_sample <= s_hi {
                    in_ram_bracket = true;
                    let mut lo = r_start;
                    let mut hi = r_end;
                    for _ in 0..10 {
                        if is_superseded() || hi.saturating_sub(lo) <= 40 * 1024 {
                            break;
                        }
                        let mid = lo + (hi - lo) / 2;
                        let scan_len = ((hi - mid) as usize).clamp(4096, 24 * 1024);
                        let mid_frames = Self::scan_flac_frames_at(
                            session,
                            mid,
                            scan_len,
                            sr,
                            min_bs,
                            max_bs,
                            max_dur_ms,
                            true,
                        );
                        if mid_frames.is_empty() {
                            break;
                        }
                        for &(off, smp, _) in &mid_frames {
                            found_pts.push((off, smp));
                        }
                        let (first_o, first_s, _) = mid_frames[0];
                        let (_, last_s, _) = *mid_frames.last().unwrap();
                        if last_s < target_sample {
                            lo = mid.max(first_o);
                        } else if first_s > target_sample {
                            hi = first_o.saturating_add(64);
                        } else {
                            lo = first_o.saturating_sub(4096).max(r_start);
                            hi = (mid + scan_len as u64).min(r_end);
                            break;
                        }
                    }
                    let final_len = (hi.saturating_sub(lo) as usize).clamp(8 * 1024, 64 * 1024);
                    let bracket_frames = Self::scan_flac_frames_at(
                        session,
                        lo,
                        final_len.min((r_end - lo) as usize),
                        sr,
                        min_bs,
                        max_bs,
                        max_dur_ms,
                        true,
                    );
                    for &(off, smp, _) in &bracket_frames {
                        found_pts.push((off, smp));
                    }
                }
            }
        }

        if !in_ram_bracket && !is_superseded() && session.has_probe_fetcher() {
            if let Some(mut est_byte) = session.estimate_byte_for_ms(target_seek_ms) {
                let audio_end = session.audio_end_offset().unwrap_or(u64::MAX);
                for _attempt in 0..4 {
                    if is_superseded() {
                        break;
                    }
                    let probe_start = est_byte.saturating_sub(24 * 1024).max(first_frame);
                    let frames = Self::scan_flac_frames_at(
                        session,
                        probe_start,
                        64 * 1024,
                        sr,
                        min_bs,
                        max_bs,
                        max_dur_ms,
                        false,
                    );
                    if frames.is_empty() {
                        break;
                    }
                    for &(off, smp, ms) in &frames {
                        found_pts.push((off, smp));
                        session.record_verified_byte_time_anchor(off, ms);
                    }
                    let first_s = frames[0].1;
                    let last_s = frames.last().unwrap().1;
                    if target_sample >= first_s && target_sample <= last_s {
                        break;
                    }
                    // Extrapolate refinement via piecewise anchors for >2s gaps or local density nearby.
                    let ref_pt = if target_sample < first_s {
                        frames[0]
                    } else {
                        *frames.last().unwrap()
                    };
                    let gap_ms = (target_sample.abs_diff(ref_pt.1) * 1000) / sr.max(1) as u64;
                    let next_est = if gap_ms > 2_000 {
                        if let Some(global_est) = session.estimate_byte_for_ms(target_seek_ms) {
                            global_est
                        } else {
                            break;
                        }
                    } else {
                        let local_bps = if frames.len() >= 2 && last_s > first_s {
                            let d_bytes =
                                frames.last().unwrap().0.saturating_sub(frames[0].0) as f64;
                            let d_smp = (last_s - first_s) as f64;
                            (d_bytes / d_smp).max(0.1)
                        } else if max_dur_ms > 0 && audio_end > first_frame && audio_end != u64::MAX
                        {
                            let tot_smp = (max_dur_ms as f64 / 1000.0) * sr as f64;
                            ((audio_end - first_frame) as f64 / tot_smp.max(1.0)).max(0.1)
                        } else {
                            break;
                        };
                        let delta_smp = target_sample as i128 - ref_pt.1 as i128;
                        let shift = (delta_smp as f64 * local_bps) as i64;
                        (ref_pt.0 as i64)
                            .saturating_add(shift)
                            .max(first_frame as i64) as u64
                    };
                    if next_est.abs_diff(probe_start + 32 * 1024) < 8_192 {
                        break;
                    }
                    est_byte = next_est;
                }
            }
        } else if !in_ram_bracket
            && !is_superseded()
            && !session.has_probe_fetcher()
            && !session.supports_range()
        {
            if let Some(est_byte) = session.estimate_byte_for_ms(target_seek_ms) {
                let audio_end = session.audio_end_offset().unwrap_or(u64::MAX);
                let probe_start = est_byte.saturating_sub(384 * 1024).max(first_frame);
                let req_len = (audio_end.saturating_sub(probe_start)).min(96 * 1024) as usize;
                if req_len >= 64 {
                    let mut buf = vec![0u8; req_len];
                    let got = Self::read_blocking_window_non_range(
                        session,
                        probe_start,
                        &mut buf,
                        req_len.min(64 * 1024),
                        is_superseded,
                    );
                    if got >= 32 {
                        let frames = ByteTimeMap::scan_flac_frames_in_slice(
                            &buf[..got],
                            probe_start,
                            sr,
                            min_bs,
                            max_bs,
                            max_dur_ms,
                        );
                        if !frames.is_empty() {
                            for &(off, smp, ms) in &frames {
                                found_pts.push((off, smp));
                                session.record_verified_byte_time_anchor(off, ms);
                            }
                            let (_, first_s, _) = frames[0];
                            if first_s > target_sample {
                                let first_ms =
                                    ((first_s as u128 * 1000) / sr.max(1) as u128) as i64;
                                adjusted_seek_ms = Some(first_ms);
                            }
                        }
                    }
                }
            }
        }

        if is_superseded() {
            return None;
        }
        session.record_flac_seek_points(&found_pts);
        let all_pts = session.flac_seek_points();
        if all_pts.len() < 2 {
            return None;
        }
        if let Some((vhead, vdelta)) =
            ByteTimeMap::build_synthetic_flac_head(&head_bytes, first_frame, &all_pts)
        {
            session.set_decoding_audio(false);
            if let Ok(new_eng) =
                SymphoniaEngine::new_patched_flac(vhead, vdelta, session.create_reader())
            {
                *eng_lock = Some(new_eng);
            }
            session.set_decoding_audio(true);
        }
        adjusted_seek_ms
    }

    /// Ensures a flushed live stream re-initializes its `SymphoniaEngine` once data arrives.
    /// Returns `true` if ready to proceed, `false` if waiting for stream bytes.
    fn ensure_stream_initialized(&mut self) -> bool {
        if !self.stream_reinit_needed.load(Ordering::Acquire) {
            return true;
        }

        let maybe_init = self.session_arc.read().ok().and_then(|guard| {
            let session = guard.as_ref()?;
            let has_data = session.head_size() > 0
                || session.range_end() > session.range_start()
                || session.is_eof();
            if has_data {
                Some((
                    session.create_reader(),
                    session.is_fully_buffered(),
                    session.enter_probe(),
                ))
            } else {
                None
            }
        });

        let Some((reader, allow_scan, _probe_guard)) = maybe_init else {
            return false;
        };

        if let Ok(new_eng) = SymphoniaEngine::new_with_options(reader, None, allow_scan) {
            let new_sr = new_eng.sample_rate();
            let new_ch = new_eng.channels();
            if new_sr > 0 {
                self.sr_arc.store(new_sr, Ordering::Relaxed);
            }
            if new_ch > 0 {
                self.ch_arc.store(new_ch, Ordering::Relaxed);
            }
            if let Ok(mut eng_lock) = self.engine_arc.lock() {
                *eng_lock = Some(new_eng);
            }
            self.engine_loaded.store(true, Ordering::Release);
            self.stream_reinit_needed.store(false, Ordering::Release);
            self.decoder_eof_arc.store(false, Ordering::Relaxed);
            self.pipeline.clear_pending_and_resampler();
            crate::map_log!(
                3,
                "[DECODER] reinitialized flushed stream engine (sr={}, ch={})",
                new_sr,
                new_ch
            );
            true
        } else {
            crate::map_log!(4, "[DECODER] flushed stream reinit pending valid container header");
            false
        }
    }

    /// Posts throttled position (~30 Hz) and visualizer telemetry events to Dart.
    fn dispatch_periodic_telemetry(&mut self) {
        let cur_pos = self.pos_ms.load(Ordering::Relaxed);
        if cur_pos != self.last_tele_pos
            && (cur_pos / 33 != self.last_tele_pos / 33 || cur_pos == 0)
        {
            self.last_tele_pos = cur_pos;
            self.tele.post_event(
                EventType::Position,
                MapEventData {
                    position_ms: cur_pos,
                },
            );
        }

        if self.visualizer_enabled.load(Ordering::Relaxed)
            && self.last_vis_instant.elapsed() >= Duration::from_millis(33)
        {
            self.last_vis_instant = MonotonicInstant::now();
            let vis = self.visualizer_seqlock.read();
            if vis.is_different_from(&self.last_vis) {
                self.last_vis = vis;
                self.tele
                    .post_event(EventType::Visualizer, MapEventData { visualizer: vis });
            }
        }
    }

    /// Returns `true` when the `rtrb` ring buffer holds enough buffered PCM to exit rebuffering.
    fn has_rebuffer_cushion(&self) -> bool {
        let Ok(guard) = self.producer_arc.lock() else {
            return false;
        };
        let Some(ref prod) = *guard else {
            return false;
        };
        let cap = prod.capacity();
        let used = cap.saturating_sub(prod.slots_available());
        if !self.is_stream_arc.load(Ordering::Relaxed) || self.decoder_eof_arc.load(Ordering::Acquire) {
            return used > 0;
        }
        let sr = self.dev_sr_arc.load(Ordering::Relaxed).max(8000) as usize;
        let ch = (self.dev_ch_arc.load(Ordering::Relaxed) as usize).clamp(1, 16);
        let target_ms = if self.at_live_edge_arc.load(Ordering::Relaxed) {
            750
        } else {
            250
        };
        let required = ((sr * ch * target_ms) / 1000)
            .min(cap / 2)
            .max(2048)
            .min(cap);
        used >= required
    }

    /// Clears `is_buffering` once the ring buffer reaches the required rebuffer cushion.
    fn check_buffering_recovery(&self) {
        if self.is_buffering.load(Ordering::Acquire) && self.has_rebuffer_cushion() {
            self.set_buffering(false);
        }
    }

    /// Atomically updates `is_buffering` to `buffering` and emits an `IsBuffering` telemetry event on change.
    fn set_buffering(&self, buffering: bool) {
        let prev = self.is_buffering.swap(buffering, Ordering::AcqRel);
        if prev != buffering {
            crate::map_log!(4, "[DECODER] is_buffering changed: {} -> {}", prev, buffering);
            self.tele
                .post_event(EventType::IsBuffering, MapEventData { is_buffering: buffering as i32 });
        }
    }

    /// Handles decoder end-of-stream, distinguishing transient stream starvation from true EOF
    /// and flushing residual resampler samples into the ring buffer.
    fn handle_eof(&mut self) {
        if self.is_stream_arc.load(Ordering::Relaxed) {
            let io_truncated = self
                .engine_arc
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|e| e.last_eof_was_io_truncation()))
                .unwrap_or(false);
            if io_truncated {
                let is_buf_eof = self
                    .session_arc
                    .read()
                    .ok()
                    .and_then(|g| g.as_ref().map(|b| b.is_eof()))
                    .unwrap_or(true);

                if !is_buf_eof {
                    if self.is_producer_empty()
                        && PlaybackState::from_i32(self.state.load(Ordering::Relaxed))
                            == PlaybackState::Playing
                    {
                        self.set_buffering(true);
                    }
                    thread::sleep(Duration::from_millis(15));
                    return;
                }
            }
        }

        if !self.decoder_eof_arc.swap(true, Ordering::SeqCst) {
            crate::map_log!(3, "[DECODER] reached EOF");
        }

        self.pipeline.flush_resampler_into_pending();
        if !self.try_drain_pending() {
            self.wait_for_wake(4);
            return;
        }

        self.set_buffering(false);

        thread::sleep(Duration::from_millis(20));
    }

    /// Decodes one frame batch from `engine_arc`, handles transient I/O stalls or MP4 desync
    /// recovery, adapts PCM via `pipeline`, and drains staged samples into `producer_arc`.
    fn decode_and_process_step(&mut self) {
        let mut decoded_ok = false;
        let mut eof_reached = false;
        let mut has_engine = false;
        let mut transient_io_stall = false;
        let mut aborted_io = false;
        let mut recover_mp4_desync = false;

        if let Ok(mut eng_lock) = self.engine_arc.lock() {
            if let Some(ref mut eng) = *eng_lock {
                has_engine = true;
                match eng.decode_next_frame(&mut self.frame_buf) {
                    Ok(true) => {
                        decoded_ok = true;
                        let new_sr = eng.sample_rate();
                        let new_ch = eng.channels();
                        if new_sr > 0 && new_sr != self.sr_arc.load(Ordering::Relaxed) {
                            self.sr_arc.store(new_sr, Ordering::Relaxed);
                        }
                        if new_ch > 0 && new_ch != self.ch_arc.load(Ordering::Relaxed) {
                            self.ch_arc.store(new_ch, Ordering::Relaxed);
                        }
                    }
                    Ok(false) => {
                        eof_reached = true;
                    }
                    Err(err) => {
                        let is_stream = self.is_stream_arc.load(Ordering::Relaxed);
                        let is_transient_io = match &err {
                            symphonia::core::errors::Error::IoError(ioe) => {
                                matches!(
                                    ioe.kind(),
                                    ErrorKind::WouldBlock
                                        | ErrorKind::TimedOut
                                        | ErrorKind::Interrupted
                                ) || (is_stream
                                    && ioe.kind() == ErrorKind::UnexpectedEof
                                    && self
                                        .session_arc
                                        .read()
                                        .ok()
                                        .and_then(|g| g.as_ref().map(|s| !s.is_eof()))
                                        .unwrap_or(false))
                            }
                            _ => false,
                        };
                        let is_aborted_io = matches!(
                            &err,
                            symphonia::core::errors::Error::IoError(ioe)
                                if ioe.kind() == ErrorKind::ConnectionAborted
                        );
                        let is_mp4_no_pending_atom = matches!(
                            &err,
                            symphonia::core::errors::Error::DecodeError(msg)
                                if msg.contains("no atom pending read")
                        );
                        if is_stream && is_transient_io {
                            transient_io_stall = true;
                        } else if is_stream && is_aborted_io {
                            aborted_io = true;
                        } else if is_mp4_no_pending_atom {
                            recover_mp4_desync = true;
                        } else {
                            crate::map_log!(1, "[DECODER] decode error: {}", err);
                            eof_reached = true;
                        }
                    }
                }
            }
        }

        if transient_io_stall {
            let preempted = self.seek_req.load(Ordering::Acquire) >= 0;
            if !preempted
                && self.is_producer_empty()
                && PlaybackState::from_i32(self.state.load(Ordering::Relaxed)) == PlaybackState::Playing
            {
                self.set_buffering(true);
            }
            if !preempted {
                thread::sleep(Duration::from_millis(10));
            }
            return;
        }

        if aborted_io {
            if self.seek_req.load(Ordering::Acquire) < 0 {
                self.wait_for_wake(10);
            }
            return;
        }

        if recover_mp4_desync {
            let key = (
                self.open_gen.load(Ordering::Acquire),
                self.flush_generation.load(Ordering::Acquire),
            );
            if self.last_desync_recovery_key != Some(key) {
                self.last_desync_recovery_key = Some(key);
                let session_opt = self
                    .session_arc
                    .read()
                    .ok()
                    .and_then(|g| g.as_ref().cloned());
                let probe_guard = session_opt.as_ref().map(|s| s.enter_probe());
                let resume_ms = self.pos_ms.load(Ordering::Relaxed).max(0) as u64;
                if let Some((new_eng, _)) =
                    self.try_reopen_for_seek_recovery(Some("mp4"), resume_ms)
                {
                    if let Ok(mut eng_lock) = self.engine_arc.lock() {
                        *eng_lock = Some(new_eng);
                    }
                    crate::map_log!(
                        2,
                        "[DECODER] recovered MP4 NoPendingAtom desync at {}ms",
                        resume_ms
                    );
                    drop(probe_guard);
                    return;
                }
                drop(probe_guard);
            }
            crate::map_log!(1, "[DECODER] fatal MP4 NoPendingAtom desync at EOF/stream");
            eof_reached = true;
        }

        if !has_engine {
            self.wait_for_wake(20);
            return;
        }

        if eof_reached {
            self.handle_eof();
            return;
        }

        if decoded_ok && !self.frame_buf.is_empty() {
            self.decoder_eof_arc.store(false, Ordering::Relaxed);

            if self.seek_req.load(Ordering::Acquire) >= 0 {
                return;
            }

            let cur_track_sr = self.sr_arc.load(Ordering::Relaxed).max(8000);
            let cur_track_ch = (self.ch_arc.load(Ordering::Relaxed) as usize).clamp(1, 16);
            let cur_dev_sr = self.dev_sr_arc.load(Ordering::Relaxed).max(8000);
            let cur_dev_ch = (self.dev_ch_arc.load(Ordering::Relaxed) as usize).clamp(1, 16);
            let cur_silence_cfg = self.silence_cfg_arc.read();

            let _new_saved = self.pipeline.process_frame(
                &self.frame_buf,
                cur_track_sr,
                cur_track_ch,
                cur_dev_sr,
                cur_dev_ch,
                cur_silence_cfg,
            );

            let _drained = self.try_drain_pending();
            self.check_buffering_recovery();
        } else {
            self.wait_for_wake(5);
        }
    }

    /// Drains staged PCM samples into `producer_arc` using a Peterson handshake with
    /// `dispatch_seek_to_decoder` so stale pre-seek audio cannot race a ring flush.
    #[inline]
    fn try_drain_pending(&mut self) -> bool {
        // Peterson handshake with `dispatch_seek_to_decoder`: publish `in_rtrb_push`
        // before sampling `seek_req` so seek cannot flush `rtrb` while stale pre-seek
        // samples are still in flight into `producer_arc`.
        self.in_rtrb_push.store(true, Ordering::SeqCst);
        let pending_seek = self.seek_req.load(Ordering::SeqCst) >= 0;
        let cur_flush = self.flush_generation.load(Ordering::SeqCst);
        let fl_pending = self.flush_acknowledged.load(Ordering::Acquire) < cur_flush;
        let drained = if pending_seek || fl_pending {
            false
        } else {
            self.pipeline.drain_pending_to(&self.producer_arc)
        };
        self.in_rtrb_push.store(false, Ordering::Release);
        drained
    }

    /// Main background worker loop executing until `running` is cleared.
    fn run(&mut self) {
        crate::map_log!(4, "[DECODER] worker loop started");
        while self.running.load(Ordering::Acquire) {
            self.poll_renderer_flags();

            if self.is_stream_arc.load(Ordering::Relaxed) {
                if let Ok(sess_guard) = self.session_arc.read() {
                    if let Some(ref session) = *sess_guard {
                        let latest = session.latest_seek_gen();
                        if self.seek_req.load(Ordering::SeqCst) < 0 {
                            session.acknowledge_seek_gen(latest);
                        }
                    }
                }
            }

            if self.handle_pending_seek() {
                continue;
            }

            let cur_state = PlaybackState::from_i32(self.state.load(Ordering::Relaxed));
            if cur_state == PlaybackState::Stopped {
                self.wait_for_wake_while_stopped(30);
                continue;
            }
            if cur_state == PlaybackState::Paused && self.available_producer_slots() < 2048 {
                self.wait_for_wake(30);
                continue;
            }

            let cur_flush = self.flush_generation.load(Ordering::Acquire);
            if self.flush_acknowledged.load(Ordering::Acquire) < cur_flush {
                self.wait_for_wake(5);
                continue;
            }

            if self.decoder_eof_arc.load(Ordering::Relaxed) {
                self.wait_for_wake(50);
                continue;
            }

            if !self.ensure_stream_initialized() {
                self.wait_for_wake(10);
                continue;
            }

            self.dispatch_periodic_telemetry();
            self.check_buffering_recovery();

            if !self.try_drain_pending() {
                self.wait_for_wake(3);
                continue;
            }

            if self.available_producer_slots() < 2048 {
                self.wait_for_wake(3);
                continue;
            }

            if self.seek_req.load(Ordering::Acquire) >= 0 {
                continue;
            }

            self.decode_and_process_step();
        }
        crate::map_log!(4, "[DECODER] worker loop exited");
    }
}

/// Self-contained audio playback deck driving background decoding, buffering, DSP, and ring-buffer production.
pub struct StreamingDeck {
    /// Zero-based numerical deck identifier (0: Deck A, 1: Deck B).
    pub deck_id: usize,
    /// Owned real-time PCM renderer decoupled onto a dedicated slot.
    pub renderer: Option<Box<AudioRenderer>>,

    /// Atomic playback state code (`STATE_*`).
    pub state: Arc<AtomicI32>,
    /// Whether playback pauses automatically on audio device switch.
    pub pause_on_device_change: Arc<AtomicBool>,
    /// Current elapsed playback position in milliseconds.
    pub position_ms: Arc<AtomicI64>,
    /// Current elapsed playback position in rendered audio frames.
    pub position_frames: Arc<AtomicI64>,
    /// Total stream duration in milliseconds.
    pub duration_ms: Arc<AtomicI64>,
    /// Volume scale multiplier stored as atomic bits.
    pub volume: Arc<AtomicU32>,
    /// Playback rate speed multiplier stored as atomic bits.
    pub rate: Arc<AtomicU32>,
    /// Playback pitch shift multiplier stored as atomic bits.
    pub pitch: Arc<AtomicU32>,
    /// Stream nominal bitrate in bps.
    pub bitrate: Arc<AtomicU32>,
    /// Audio sample rate in Hz.
    pub sample_rate: Arc<AtomicU32>,
    /// Raw codec sample rate in Hz (0 if None).
    pub raw_sample_rate: Arc<AtomicU32>,
    /// Audio channel count.
    pub channels: Arc<AtomicU32>,
    /// Bit depth per sample (0 if None).
    pub bits_per_sample: Arc<AtomicU32>,
    /// Whether the codec is lossless.
    pub lossless: Arc<AtomicBool>,
    /// Bitrate encoding mode (`0 = Unknown`, `1 = CBR`, `2 = VBR`).
    pub bitrate_mode: Arc<AtomicI32>,
    /// Total file/stream byte size (0 if unknown/live).
    pub file_size: Arc<AtomicU64>,
    /// Canonical codec name (e.g. `"MP3"`, `"FLAC"`, `"AAC"`, `"Vorbis"`, `"Opus"`, `"PCM"`, `"DSD"`, `"APE"`, `"WavPack"`).
    pub codec: Arc<RwLock<String>>,
    /// Canonical container format name (e.g. `"MP3"`, `"FLAC"`, `"Ogg"`, `"MP4"`, `"WAV"`, `"RF64"`, `"RIFX"`, `"W64"`, `"AIFF"`, `"CAF"`, `"Matroska"`, `"WebM"`, `"ADTS"`, `"DSF"`, `"APE"`, `"WavPack"`).
    pub container_format: Arc<RwLock<String>>,
    /// Hardware device output sample rate.
    pub device_sample_rate: Arc<AtomicU32>,
    /// Hardware device output channel count.
    pub device_channels: Arc<AtomicU32>,
    /// Period size in audio frames per callback.
    pub period_size_in_frames: Arc<AtomicU32>,
    /// Cumulative silence skipped in milliseconds.
    pub silence_saved_ms: Arc<AtomicI64>,
    /// Whether FFT visualizer computation is active.
    pub visualizer_enabled: Arc<AtomicBool>,

    /// Whether this deck is streaming from a network stream session.
    pub is_stream: Arc<AtomicBool>,
    /// Whether this deck is at the live edge of an unbounded live broadcast.
    pub at_live_edge: Arc<AtomicBool>,
    /// Unified stream session (`head`, `body`, `metadata` `StreamBuffer`s).
    pub stream_session: Arc<RwLock<Option<StreamSession>>>,
    /// Audio boundary information discovered by stream classification.
    pub boundary_info: Arc<RwLock<Option<BoundaryInfo>>>,
    /// Container/codec format string (e.g. "mp3", "flac", "wav").
    pub format: Arc<RwLock<Option<String>>>,
    /// Metadata revisions, visuals, and chapters captured by Symphonia during probing.
    pub symphonia_meta: Arc<RwLock<crate::metadata::SymphoniaExtractedMeta>>,
    /// Live Shoutcast / Icecast ICY stream metadata and station headers.
    pub icy_metadata: Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
    /// Cached parsed `RustAudioMetadata` keyed by `(flush_generation, meta_version)`.
    pub cached_metadata: Arc<Mutex<Option<(u64, u32, crate::api::types::RustAudioMetadata)>>>,
    /// Optional descriptive error captured during the last failed source open.
    pub last_open_error_message: Arc<RwLock<Option<String>>>,
    /// Optional handle for custom Dart byte stream data injection.
    pub custom_source_handle: Arc<RwLock<Option<CustomByteSourceHandle>>>,

    /// Telemetry event dispatcher delivering updates to Dart.
    pub telemetry: Arc<TelemetryDispatcher>,

    /// Dynamic silence detection and trimming configuration (wait-free seqlock).
    pub silence_config: Arc<CachePaddedSeqlock<SilenceConfig>>,

    /// Ring buffer producer feeding decoded PCM samples to the real-time audio thread.
    pub audio_producer: Arc<Mutex<Option<AudioProducer>>>,
    /// Lock-free command producer sending real-time DSP adjustments to the renderer.
    pub cmd_producer: Arc<Mutex<Option<rtrb::Producer<DspCommand>>>>,
    /// Lock-free Seqlock delivering visualizer metrics to telemetry readers.
    pub visualizer_seqlock: Arc<CachePaddedSeqlock<VisualizerData>>,

    /// Generation counter requested by seek flushes.
    pub flush_generation: Arc<AtomicU64>,
    /// Generation counter acknowledging completed seek flushes by the audio thread.
    pub flush_acknowledged: Arc<AtomicU64>,
    /// Guard flag indicating `DecoderWorker` is actively pushing samples into `rtrb`.
    pub in_rtrb_push: Arc<AtomicBool>,
    /// Whether playback reached the end of the current stream.
    pub track_exhausted: Arc<AtomicBool>,
    /// Whether the deck is waiting for buffer fill.
    pub is_buffering: Arc<AtomicBool>,

    // Cached DSP settings
    /// Graphic equalizer band parameters.
    pub eq_params: EqualizerParams,
    /// Preamp gain in dB stored as atomic float bits.
    pub preamp_db: Arc<AtomicU32>,
    /// ReplayGain loudness normalization settings.
    pub replay_gain: ReplayGainConfig,
    /// Queue item ID currently loaded on this deck (`None` when stopped/unloaded).
    pub queue_item_id: Option<i64>,
    /// Track-specific `(replay_gain_db, replay_peak)` associated with `queue_item_id`.
    pub track_replay_gain: (Option<f32>, Option<f32>),
    /// Stereo balance pan stored as atomic float bits.
    pub balance: Arc<AtomicU32>,
    /// Stereo downmix to mono flag.
    pub mono_enabled: Arc<AtomicBool>,
    /// 3D stereo widening spatializer flag.
    pub spatializer_enabled: Arc<AtomicBool>,
    /// Stereo 3D widening width multiplier stored as `f32` bits.
    pub spatializer_width: Arc<AtomicU32>,
    /// Headphone crossfeed filter configuration.
    pub crossfeed_config: CrossfeedConfig,
    /// Algorithmic reverb configuration.
    pub reverb_config: ReverbConfig,
    /// Enables the per-deck soft brickwall limiter.
    pub limiter_enabled: Arc<AtomicBool>,

    /// Active [`SymphoniaEngine`] protected for seek, reopen, and offline analysis access.
    pub engine: Arc<Mutex<Option<SymphoniaEngine>>>,
    /// Indicates whether a decoded engine is currently loaded.
    pub engine_loaded: Arc<AtomicBool>,
    /// Pending seek generation token (`-1` when no seek is queued).
    pub seek_request_ms: Arc<AtomicI64>,
    /// Monotonic counter generating non-zero 24-bit seek generation tags.
    pub seek_counter: Arc<AtomicU64>,
    /// Packed `(generation << 40) | target_ms` seek mailbox shared with `DecoderWorker`.
    pub seek_packed: Arc<AtomicU64>,
    /// Monotonic epoch incremented on seek/stop/open to reject stale seek completions.
    pub seek_epoch: Arc<AtomicU64>,
    /// Signals that the background decoder reached end-of-stream.
    pub decoder_eof: Arc<AtomicBool>,
    /// Signals that a flushed live stream must re-initialize its demuxer on new data.
    pub stream_reinit_needed: Arc<AtomicBool>,
    /// Optional factory closure reopening local file/memory sources on post-EOF seek recovery.
    reopen_local_fn: Arc<Mutex<Option<ReopenSourceFn>>>,
    /// Abort flag shared with the active network/HLS streaming thread.
    pub network_streamer_abort: Arc<AtomicBool>,

    /// Controls lifetime of the background `DecoderWorker` thread.
    pub decoder_running: Arc<AtomicBool>,
    /// Condition variable waking the background `DecoderWorker` thread.
    pub decoder_wake: Arc<(Mutex<bool>, Condvar)>,
    /// Join handle for the background `DecoderWorker` thread, if spawned.
    pub decoder_thread: Option<JoinHandle<()>>,
    /// Monotonic counter incremented on every source open to invalidate stale async opens/seeks.
    pub open_generation: Arc<AtomicU64>,
    /// True when this deck was created via [`Self::new_analysis_deck`] without hardware output.
    pub is_analysis: bool,
}

// StreamingDeck is Send + Sync across threads
unsafe impl Send for StreamingDeck {}
unsafe impl Sync for StreamingDeck {}

/// Header + trailing metadata slice `(head_bytes, tail_data, boundary)` extracted from seekable media.
type SeekableHeadAndTail = (Vec<u8>, Option<(Vec<u8>, Option<u64>)>, BoundaryInfo);

impl StreamingDeck {
    /// Creates a live playback deck targeting `target_sample_rate`, `target_channels`, and
    /// `period_size` frames, spawning its background `DecoderWorker` thread.
    ///
    /// # Errors
    ///
    /// Returns a negative `MAP_ERROR_*` code if initialization fails.
    pub fn new_deck(
        target_sample_rate: u32,
        target_channels: u32,
        period_size: u32,
    ) -> Result<Box<Self>, i32> {
        Self::new_internal(
            target_sample_rate,
            target_channels,
            period_size,
            true,
            false,
        )
    }

    /// Creates an idle playback deck without preallocating ring buffers, renderer, or decoder worker
    /// thread until [`Self::begin_open`] prepares it for playback.
    ///
    /// # Errors
    ///
    /// Returns a negative `MAP_ERROR_*` code if initialization fails.
    pub fn new_idle_deck(
        target_sample_rate: u32,
        target_channels: u32,
        period_size: u32,
    ) -> Result<Box<Self>, i32> {
        Self::new_internal(
            target_sample_rate,
            target_channels,
            period_size,
            false,
            false,
        )
    }

    /// Creates a headless deck targeting `target_sample_rate` and `target_channels` without
    /// hardware audio output and without the real-time decoder loop, ideal for unconstrained,
    /// maximum-speed offline CPU analysis.
    ///
    /// # Errors
    ///
    /// Returns a negative `MAP_ERROR_*` code if initialization fails.
    pub fn new_analysis_deck(
        target_sample_rate: u32,
        target_channels: u32,
    ) -> Result<Box<Self>, i32> {
        Self::new_internal(
            target_sample_rate,
            target_channels,
            1024,
            false,
            true,
        )
    }

    /// Takes ownership of the active [`SymphoniaEngine`] for lock-free single-owner decoding
    /// inside an offline analysis pass.
    pub fn take_analysis_engine(&mut self) -> Option<crate::decoder::symphonia_engine::SymphoniaEngine> {
        lock_unpoisoned(&self.engine).take()
    }

    /// Snapshots the immutable inputs needed to run [`crate::metadata::UniversalMetadataExtractor::extract`]
    /// offline on a worker thread concurrently with audio decoding.
    pub fn metadata_extract_inputs(
        &self,
    ) -> (
        Arc<StreamBuffer>,
        String,
        Option<crate::metadata::SymphoniaExtractedMeta>,
        Option<crate::api::types::RustIcyMetadata>,
    ) {
        let container_format = self
            .container_format
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let sym_meta = self.symphonia_meta.read().ok().map(|g| g.clone());
        let icy_meta = self.icy_metadata.read().ok().and_then(|g| g.clone());
        let meta_buf = self
            .stream_session
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.metadata.clone()))
            .unwrap_or_else(|| StreamBuffer::new_sparse(4096, None));
        (meta_buf, container_format, sym_meta, icy_meta)
    }

    /// Pulls the next decoded PCM frame batch from `SymphoniaEngine` into `out_buf` at unconstrained CPU speed.
    ///
    /// # Errors
    ///
    /// Returns a formatted error string if decoding the next frame fails.
    pub fn decode_next_analysis_frame(&mut self, out_buf: &mut Vec<f32>) -> Result<bool, String> {
        let mut eng_lock = lock_unpoisoned(&self.engine);
        if let Some(ref mut eng) = *eng_lock {
            eng.decode_next_frame(out_buf)
                .map_err(|e| format!("Decode error: {}", e))
        } else {
            Ok(false)
        }
    }

    /// Internal constructor shared by [`Self::new_deck`], [`Self::new_idle_deck`], and
    /// [`Self::new_analysis_deck`], configuring `target_sample_rate`, `target_channels`,
    /// `period_size`, whether to start the playback pipeline immediately (`run_decoder_loop`),
    /// and whether the deck is reserved for offline analysis (`is_analysis`).
    fn new_internal(
        target_sample_rate: u32,
        target_channels: u32,
        period_size: u32,
        run_decoder_loop: bool,
        is_analysis: bool,
    ) -> Result<Box<Self>, i32> {
        let sr = if target_sample_rate > 0 {
            target_sample_rate
        } else {
            44100
        };
        let ch = if target_channels > 0 {
            target_channels
        } else {
            2
        };
        let period = if period_size > 0 { period_size } else { 1024 };

        let state = Arc::new(AtomicI32::new(STATE_STOPPED));
        let pause_on_device_change = Arc::new(AtomicBool::new(false));
        let position_ms = Arc::new(AtomicI64::new(0));
        let position_frames = Arc::new(AtomicI64::new(0));
        let duration_ms = Arc::new(AtomicI64::new(0));
        let volume = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let rate = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let pitch = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let bitrate = Arc::new(AtomicU32::new(0));
        let sample_rate = Arc::new(AtomicU32::new(sr));
        let raw_sample_rate = Arc::new(AtomicU32::new(0));
        let channels = Arc::new(AtomicU32::new(ch));
        let bits_per_sample = Arc::new(AtomicU32::new(0));
        let lossless = Arc::new(AtomicBool::new(false));
        let bitrate_mode = Arc::new(AtomicI32::new(0));
        let file_size = Arc::new(AtomicU64::new(0));
        let codec = Arc::new(RwLock::new(String::from("Unknown")));
        let container_format = Arc::new(RwLock::new(String::from("Unknown")));
        let device_sample_rate = Arc::new(AtomicU32::new(sr));
        let device_channels = Arc::new(AtomicU32::new(ch));
        let period_size_in_frames = Arc::new(AtomicU32::new(period));
        let silence_saved_ms = Arc::new(AtomicI64::new(0));
        let visualizer_enabled = Arc::new(AtomicBool::new(false));

        let is_stream = Arc::new(AtomicBool::new(false));
        let at_live_edge = Arc::new(AtomicBool::new(false));
        let stream_session = Arc::new(RwLock::new(None));
        let boundary_info = Arc::new(RwLock::new(None));
        let format = Arc::new(RwLock::new(None));
        let symphonia_meta = Arc::new(RwLock::new(crate::metadata::SymphoniaExtractedMeta::default()));
        let icy_metadata = Arc::new(RwLock::new(None));
        let cached_metadata = Arc::new(Mutex::new(None));
        let last_open_error_message = Arc::new(RwLock::new(None));
        let custom_source_handle = Arc::new(RwLock::new(None));

        let telemetry = Arc::new(TelemetryDispatcher::new());

        let silence_config = Arc::new(CachePaddedSeqlock::new(SilenceConfig::default()));

        /// Monotonic global counter assigning unique `deck_id` identifiers across all decks.
        static DECK_ID_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let deck_id = DECK_ID_COUNTER.fetch_add(1, Ordering::Relaxed);

        let visualizer_seqlock = Arc::new(CachePaddedSeqlock::new(VisualizerData::default()));
        let flush_generation = Arc::new(AtomicU64::new(0));
        let flush_acknowledged = Arc::new(AtomicU64::new(0));
        let in_rtrb_push = Arc::new(AtomicBool::new(false));
        let track_exhausted = Arc::new(AtomicBool::new(false));
        let is_buffering = Arc::new(AtomicBool::new(false));

        let eq_params = EqualizerParams::default();
        let preamp_db = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let replay_gain = ReplayGainConfig::default();
        let queue_item_id = None;
        let track_replay_gain = (None, None);
        let balance = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let mono_enabled = Arc::new(AtomicBool::new(false));
        let spatializer_enabled = Arc::new(AtomicBool::new(false));
        let spatializer_width = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let crossfeed_config = CrossfeedConfig::default();
        let reverb_config = ReverbConfig::default();
        let limiter_enabled = Arc::new(AtomicBool::new(true));

        let engine = Arc::new(Mutex::new(None));
        let engine_loaded = Arc::new(AtomicBool::new(false));
        let seek_request_ms = Arc::new(AtomicI64::new(-1));
        let seek_counter = Arc::new(AtomicU64::new(1));
        let seek_packed = Arc::new(AtomicU64::new(0));
        let decoder_eof = Arc::new(AtomicBool::new(false));
        let stream_reinit_needed = Arc::new(AtomicBool::new(false));
        let reopen_local_fn = Arc::new(Mutex::new(None));
        let network_streamer_abort = Arc::new(AtomicBool::new(false));

        let decoder_running = Arc::new(AtomicBool::new(true));
        let decoder_wake = Arc::new((Mutex::new(false), Condvar::new()));

        let (audio_producer, cmd_producer, renderer) = (
            Arc::new(Mutex::new(None)),
            Arc::new(Mutex::new(None)),
            None,
        );

        let mut coordinator = Box::new(Self {
            deck_id,
            renderer,
            state,
            pause_on_device_change,
            position_ms,
            position_frames,
            duration_ms,
            volume,
            rate,
            pitch,
            bitrate,
            sample_rate,
            raw_sample_rate,
            channels,
            bits_per_sample,
            lossless,
            bitrate_mode,
            file_size,
            codec,
            container_format,
            device_sample_rate,
            device_channels,
            period_size_in_frames,
            silence_saved_ms,
            visualizer_enabled,
            is_stream,
            at_live_edge,
            stream_session,
            boundary_info,
            format,
            symphonia_meta,
            icy_metadata,
            cached_metadata,
            last_open_error_message,
            custom_source_handle,
            telemetry,
            silence_config,
            audio_producer,
            cmd_producer,
            visualizer_seqlock,
            flush_generation,
            flush_acknowledged,
            in_rtrb_push,
            track_exhausted,
            is_buffering,
            eq_params,
            preamp_db,
            replay_gain,
            queue_item_id,
            track_replay_gain,
            balance,
            mono_enabled,
            spatializer_enabled,
            spatializer_width,
            crossfeed_config,
            reverb_config,
            limiter_enabled,
            engine,
            engine_loaded,
            seek_request_ms,
            seek_counter,
            seek_packed,
            decoder_eof,
            stream_reinit_needed,
            reopen_local_fn,
            network_streamer_abort,
            decoder_running,
            decoder_wake,
            decoder_thread: None,
            open_generation: Arc::new(AtomicU64::new(0)),
            seek_epoch: Arc::new(AtomicU64::new(0)),
            is_analysis,
        });

        crate::map_log!(
            3,
            "[DECK] initialized deck_id={} (sr={}, ch={}, period={}, eager={}, analysis={})",
            deck_id,
            sr,
            ch,
            period,
            run_decoder_loop,
            is_analysis
        );
        if run_decoder_loop {
            coordinator.ensure_playback_pipeline_started();
        }
        Ok(coordinator)
    }

    /// Lazily allocates playback ring buffers, [`AudioRenderer`], and spawns the `map-decoder`
    /// worker thread when transitioning an idle playback deck into active use.
    fn ensure_playback_pipeline_started(&mut self) {
        if self.is_analysis {
            return;
        }
        if self.renderer.is_none() {
            let dev_sr = self.device_sample_rate.load(Ordering::Relaxed).max(8000);
            let dev_ch = (self.device_channels.load(Ordering::Relaxed) as usize).clamp(1, 8);
            #[cfg(target_arch = "wasm32")]
            let ring_cap = (dev_sr as usize * dev_ch).max(131_072);
            #[cfg(not(target_arch = "wasm32"))]
            let ring_cap = (dev_sr as usize * dev_ch * 3).max(262_144);
            let (producer, consumer) = AudioRingBuffer::create(ring_cap);
            *lock_unpoisoned(&self.audio_producer) = Some(producer);

            let (mut cmd_prod, cmd_cons) = rtrb::RingBuffer::new(256);
            let _ = cmd_prod.push(DspCommand::SetSampleRate(dev_sr));
            let _ = cmd_prod.push(DspCommand::SetVolume(f32::from_bits(
                self.volume.load(Ordering::Relaxed),
            )));
            let _ = cmd_prod.push(DspCommand::SetEqualizerParams(self.eq_params));
            let _ = cmd_prod.push(DspCommand::SetPreamp(f32::from_bits(
                self.preamp_db.load(Ordering::Relaxed),
            )));
            let _ = cmd_prod.push(DspCommand::SetReplayGain(self.replay_gain));
            let _ = cmd_prod.push(DspCommand::SetBalance(f32::from_bits(
                self.balance.load(Ordering::Relaxed),
            )));
            let _ = cmd_prod.push(DspCommand::SetMono(
                self.mono_enabled.load(Ordering::Relaxed),
            ));
            let _ = cmd_prod.push(DspCommand::SetSpatializer {
                enabled: self.spatializer_enabled.load(Ordering::Relaxed),
                width: f32::from_bits(self.spatializer_width.load(Ordering::Relaxed)),
            });
            let _ = cmd_prod.push(DspCommand::SetCrossfeed(self.crossfeed_config));
            let _ = cmd_prod.push(DspCommand::SetReverb(self.reverb_config));
            let _ = cmd_prod.push(DspCommand::SetLimiter(
                self.limiter_enabled.load(Ordering::Relaxed),
            ));
            let _ = cmd_prod.push(DspCommand::SetVisualizerEnabled(
                self.visualizer_enabled.load(Ordering::Relaxed),
            ));
            *lock_unpoisoned(&self.cmd_producer) = Some(cmd_prod);

            let pause_on_device = self.pause_on_device_change.clone();
            let state_for_notif = self.state.clone();
            let tele_for_notif = self.telemetry.clone();
            let notif_cb: Arc<dyn Fn(i32) + Send + Sync> =
                Arc::new(move |_notification_type: i32| {
                    if pause_on_device.load(Ordering::Relaxed)
                        && state_for_notif.load(Ordering::Relaxed) == STATE_PLAYING
                    {
                        state_for_notif.store(STATE_PAUSED, Ordering::Relaxed);
                        tele_for_notif.post_event(
                            EventType::IsPlaying,
                            MapEventData { is_playing: 0 },
                        );
                        tele_for_notif.post_event(
                            EventType::State,
                            MapEventData {
                                state: STATE_PAUSED,
                            },
                        );
                    }
                });

            self.renderer = Some(Box::new(AudioRenderer {
                header: crate::core::renderer::PcmRendererHeader {
                    render_fn: crate::core::renderer::audio_renderer_render_trampoline,
                    notif_fn: crate::core::renderer::audio_renderer_notif_trampoline,
                },
                deck_id: self.deck_id,
                consumer,
                cmd_consumer: cmd_cons,
                state: self.state.clone(),
                sample_rate: self.sample_rate.clone(),
                channels: self.channels.clone(),
                device_sample_rate: self.device_sample_rate.clone(),
                device_channels: self.device_channels.clone(),
                volume: self.volume.clone(),
                rate: self.rate.clone(),
                pitch: self.pitch.clone(),
                position_frames: self.position_frames.clone(),
                position_ms: self.position_ms.clone(),
                duration_ms: self.duration_ms.clone(),
                decoder_eof: self.decoder_eof.clone(),
                seek_request_ms: self.seek_request_ms.clone(),
                is_stream: self.is_stream.clone(),
                at_live_edge: self.at_live_edge.clone(),
                flush_generation: self.flush_generation.clone(),
                flush_acknowledged: self.flush_acknowledged.clone(),
                local_flush_gen: 0,
                track_exhausted: self.track_exhausted.clone(),
                is_buffering: self.is_buffering.clone(),
                dsp: DspChain::new(dev_ch, dev_sr),
                sonic: SonicStream::new(dev_sr, dev_ch),
                sonic_in_buf: vec![0.0f32; 16384],
                visualizer_seqlock: self.visualizer_seqlock.clone(),
                visualizer_enabled: self.visualizer_enabled.clone(),
                notification_callback: Some(notif_cb),
                anti_pop: Default::default(),
            }));
        }
        if self.decoder_thread.is_none() {
            self.decoder_running.store(true, Ordering::Release);
            self.start_decoder_loop();
        }
    }

    /// Sends a real-time thread-safe control `cmd` to the audio renderer.
    pub fn send_dsp_command(&self, cmd: DspCommand) {
        if let Ok(mut guard) = self.cmd_producer.lock() {
            if let Some(ref mut prod) = *guard {
                let _ = prod.push(cmd);
            }
        }
    }

    /// Spawns the background `map-decoder` thread driving [`DecoderWorker::run`].
    fn start_decoder_loop(&mut self) {
        let cur_sr = self.sample_rate.load(Ordering::Relaxed).max(8000);
        let cur_ch = (self.channels.load(Ordering::Relaxed) as usize).clamp(1, 16);
        let cur_dev_sr = self.device_sample_rate.load(Ordering::Relaxed).max(8000);
        let cur_dev_ch = (self.device_channels.load(Ordering::Relaxed) as usize).clamp(1, 16);

        let mut worker = DecoderWorker {
            running: self.decoder_running.clone(),
            wake: self.decoder_wake.clone(),
            state: self.state.clone(),
            engine_arc: self.engine.clone(),
            engine_loaded: self.engine_loaded.clone(),
            producer_arc: self.audio_producer.clone(),
            seek_req: self.seek_request_ms.clone(),
            seek_packed: self.seek_packed.clone(),
            open_gen: self.open_generation.clone(),
            pos_ms: self.position_ms.clone(),
            pos_frames: self.position_frames.clone(),
            dur_ms: self.duration_ms.clone(),
            sr_arc: self.sample_rate.clone(),
            ch_arc: self.channels.clone(),
            dev_sr_arc: self.device_sample_rate.clone(),
            dev_ch_arc: self.device_channels.clone(),
            silence_cfg_arc: self.silence_config.clone(),
            silence_saved_arc: self.silence_saved_ms.clone(),
            is_stream_arc: self.is_stream.clone(),
            at_live_edge_arc: self.at_live_edge.clone(),
            session_arc: self.stream_session.clone(),
            decoder_eof_arc: self.decoder_eof.clone(),
            tele: self.telemetry.clone(),
            track_exhausted: self.track_exhausted.clone(),
            is_buffering: self.is_buffering.clone(),
            visualizer_seqlock: self.visualizer_seqlock.clone(),
            visualizer_enabled: self.visualizer_enabled.clone(),
            flush_generation: self.flush_generation.clone(),
            flush_acknowledged: self.flush_acknowledged.clone(),
            in_rtrb_push: self.in_rtrb_push.clone(),
            stream_reinit_needed: self.stream_reinit_needed.clone(),
            reopen_local_fn: self.reopen_local_fn.clone(),
            pipeline: PcmAdaptationPipeline::new(cur_sr, cur_ch, cur_dev_sr, cur_dev_ch),
            frame_buf: Vec::new(),
            last_tele_pos: -1,
            last_vis_instant: MonotonicInstant::now(),
            last_vis: VisualizerData {
                rms: -1.0,
                ..Default::default()
            },
            last_desync_recovery_key: None,
        };

        match thread::Builder::new()
            .name("map-decoder".to_string())
            .spawn(move || {
                let _priority_guard = crate::sync::apply_current_thread_priority(
                    crate::sync::ThreadPriority::AudioDecode,
                );
                worker.run();
            })
        {
            Ok(handle) => {
                crate::map_log!(4, "[DECK] deck_id={} spawned decoder worker", self.deck_id);
                self.decoder_thread = Some(handle);
            }
            Err(e) => {
                crate::map_log!(
                    1,
                    "[DECK] deck_id={} failed to spawn decoder worker: {:?}",
                    self.deck_id,
                    e
                );
            }
        }
    }

    /// Posts an `Error` telemetry event for `err_code` and returns `err_code`.
    fn mark_open_error(&self, err_code: i32) -> i32 {
        self.telemetry
            .post_event(EventType::Error, MapEventData { error_code: err_code });
        err_code
    }

    /// Records a descriptive human-readable error `message` alongside `err_code`.
    pub fn mark_open_error_with_message(&self, err_code: i32, message: &str) -> i32 {
        if let Ok(mut guard) = self.last_open_error_message.write() {
            *guard = Some(format!("{} (code: {})", message, err_code));
        }
        crate::map_log!(1, "[DECK] source open error [{}]: {}", err_code, message);
        self.mark_open_error(err_code)
    }

    /// Takes the last descriptive source-open failure message, if recorded.
    pub fn take_last_open_error_message(&self) -> Option<String> {
        self.last_open_error_message
            .write()
            .ok()
            .and_then(|mut g| g.take())
    }

    /// Resets deck decoder, stream session, metadata, and counters prior to opening a new source.
    pub fn begin_open(&mut self) -> i32 {
        crate::map_log!(4, "[DECK] begin_open deck_id={}", self.deck_id);
        let _ = self.stop();
        self.open_generation.fetch_add(1, Ordering::AcqRel);
        self.seek_epoch.fetch_add(1, Ordering::AcqRel);
        self.clear_pending_seek();
        self.network_streamer_abort.store(true, Ordering::Release);
        self.is_stream.store(false, Ordering::Release);
        if let Ok(mut guard) = self.last_open_error_message.write() {
            *guard = None;
        }
        if let Ok(mut guard) = self.stream_session.write() {
            if let Some(ref session) = *guard {
                session.set_probe_fetcher(None);
                session.abort();
            }
            *guard = None;
        }
        if let Ok(mut guard) = self.boundary_info.write() {
            *guard = None;
        }
        if let Ok(mut guard) = self.symphonia_meta.write() {
            *guard = crate::metadata::SymphoniaExtractedMeta::default();
        }
        if let Ok(mut guard) = self.icy_metadata.write() {
            *guard = None;
        }
        if let Ok(mut guard) = self.cached_metadata.lock() {
            *guard = None;
        }
        self.stream_reinit_needed.store(false, Ordering::Release);
        *lock_unpoisoned(&self.reopen_local_fn) = None;
        if let Some(ref handle) = *read_unpoisoned(&self.custom_source_handle) {
            handle.abort();
        }
        *write_unpoisoned(&self.custom_source_handle) = None;
        self.engine_loaded.store(false, Ordering::Release);
        *lock_unpoisoned(&self.engine) = None;
        self.decoder_eof.store(false, Ordering::Relaxed);
        self.silence_saved_ms.store(0, Ordering::Relaxed);
        self.telemetry.post_event(
            EventType::SilenceSaved,
            MapEventData {
                silence_saved_ms: 0,
            },
        );
        self.position_ms.store(0, Ordering::Relaxed);
        self.position_frames.store(0, Ordering::Relaxed);
        self.duration_ms.store(0, Ordering::Relaxed);
        self.bitrate.store(0, Ordering::Relaxed);
        self.raw_sample_rate.store(0, Ordering::Relaxed);
        self.bits_per_sample.store(0, Ordering::Relaxed);
        self.lossless.store(false, Ordering::Relaxed);
        self.bitrate_mode.store(0, Ordering::Relaxed);
        self.file_size.store(0, Ordering::Relaxed);
        if let Ok(mut c) = self.codec.write() {
            *c = String::from("Unknown");
        }
        if let Ok(mut cf) = self.container_format.write() {
            *cf = String::from("Unknown");
        }
        MAP_SUCCESS
    }

    /// Opens an audio `source` URI or filesystem path using optional HTTP `headers` and
    /// cooperative `cancel` token, dispatching to network or local/OPFS handlers.
    pub fn open_source_with_cancel(
        &mut self,
        source: &str,
        headers: Option<&[crate::api::types::RustHttpHeader]>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        let trimmed = source.trim();
        crate::map_log!(3, "[DECK] open_source: source={}", trimmed);
        if trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.starts_with("icy://")
            || trimmed.starts_with("blob:")
            || trimmed.starts_with("data:")
        {
            let explicit_icy = trimmed.starts_with("icy://");
            let url = if let Some(stripped) = trimmed.strip_prefix("icy://") {
                format!("http://{}", stripped)
            } else {
                trimmed.to_string()
            };
            self.open_network_with_options(&url, headers, cancel, explicit_icy)
        } else if crate::bridge::android_uri::is_android_native_uri(trimmed) {
            let ext_hint = StreamClassifier::extract_extension_hint(trimmed);
            match crate::bridge::android_uri::open_android_uri_as_resolved(trimmed, ext_hint) {
                Ok(resolved) => {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return self.mark_open_error(MAP_ERROR_ABORTED);
                    }
                    DualSource::open_resolved_core_source(
                        self,
                        trimmed,
                        headers,
                        resolved,
                        None,
                        None,
                        cancel,
                    )
                }
                Err((code, msg)) => self.mark_open_error_with_message(code, &msg),
            }
        } else if cfg!(target_os = "android")
            && crate::bridge::android_uri::extract_flutter_asset_key(trimmed).is_some()
        {
            let asset_key = crate::bridge::android_uri::extract_flutter_asset_key(trimmed)
                .unwrap_or_default();
            let ext_hint = StreamClassifier::extract_extension_hint(trimmed);
            match crate::bridge::android_uri::open_android_flutter_asset_as_resolved(
                &asset_key,
                ext_hint,
            ) {
                Ok(resolved) => {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return self.mark_open_error(MAP_ERROR_ABORTED);
                    }
                    DualSource::open_resolved_core_source(
                        self,
                        trimmed,
                        headers,
                        resolved,
                        None,
                        None,
                        cancel,
                    )
                }
                Err((code, msg)) => self.mark_open_error_with_message(code, &msg),
            }
        } else {
            let res = self.open_file(trimmed);
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return self.mark_open_error(MAP_ERROR_ABORTED);
            }
            res
        }
    }

    /// Parses `m3u8_bytes` from `url` via `backend` (respecting `cancel`), opening either an
    /// in-memory VOD assembly (when `vod_use_memory` is `true` and non-live) or a streaming HLS session.
    fn open_hls_playlist_bytes(
        &mut self,
        url: &str,
        m3u8_bytes: &[u8],
        cancel: Option<&CancelToken>,
        backend: &HlsFetchBackend,
        vod_use_memory: bool,
    ) -> i32 {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        crate::map_log!(3, "[HLS] open_hls_playlist: url={}", url);
        let parsed = match crate::hls::M3u8Parser::parse(m3u8_bytes) {
            Ok(p) => p,
            Err(_) => {
                crate::map_log!(1, "[HLS] open_hls_playlist failed: invalid m3u8 playlist");
                return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
            }
        };

        let (base_media_url, media_playlist) = match parsed {
            crate::hls::ParsedHlsPlaylist::Master { variants } => {
                crate::map_log!(
                    4,
                    "[HLS] Master playlist with {} variants",
                    variants.len()
                );
                let Some(first_var) = variants.first() else {
                    crate::map_log!(1, "[HLS] open_hls_playlist failed: no variants in master playlist");
                    return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
                };
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return self.mark_open_error(MAP_ERROR_ABORTED);
                }
                let media_url = crate::hls::resolve_hls_uri(url, &first_var.uri);
                let (media_bytes, resolved_media_url) =
                    match backend.fetch_playlist_resolved(&media_url) {
                        Ok(res) => res,
                        Err(code) => {
                            if cancel.is_some_and(|c| c.is_cancelled()) {
                                return self.mark_open_error(MAP_ERROR_ABORTED);
                            }
                            crate::map_log!(
                                1,
                                "[HLS] open_hls_playlist failed to fetch media playlist from {}",
                                media_url
                            );
                            return self.mark_open_error(code);
                        }
                    };
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return self.mark_open_error(MAP_ERROR_ABORTED);
                }
                match crate::hls::M3u8Parser::parse(&media_bytes) {
                    Ok(p) => (resolved_media_url, p),
                    Err(_) => {
                        crate::map_log!(
                            1,
                            "[HLS] open_hls_playlist failed: invalid variant media playlist"
                        );
                        return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
                    }
                }
            }
            media => (url.to_string(), media),
        };

        let crate::hls::ParsedHlsPlaylist::Media {
            is_live,
            target_duration,
            media_sequence,
            segments,
            total_duration_seconds,
        } = media_playlist
        else {
            return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
        };

        crate::map_log!(
            3,
            "[HLS] Media playlist parsed (segments={}, is_live={}, duration={:.2}s)",
            segments.len(),
            is_live,
            total_duration_seconds
        );

        if segments.is_empty() {
            return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
        }
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }

        if !is_live && vod_use_memory {
            let max_segs = segments.len().min(512);
            let mut combined_audio = Vec::new();
            let mut hint_ext: Option<&'static str> = None;

            for (idx, seg) in segments.iter().take(max_segs).enumerate() {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return self.mark_open_error(MAP_ERROR_ABORTED);
                }
                let seg_url = crate::hls::resolve_hls_uri(&base_media_url, &seg.uri);
                let Some(payload) = backend.fetch_segment_payload(&seg_url, seg.byte_range) else {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return self.mark_open_error(MAP_ERROR_ABORTED);
                    }
                    if combined_audio.is_empty() {
                        crate::map_log!(1, "[HLS] initial VOD segment fetch failed: {}", seg_url);
                        return self.mark_open_error(MAP_ERROR_FILE_NOT_FOUND);
                    }
                    crate::map_log!(2, "[HLS] VOD segment {} fetch failed ({}); stopping assembly", idx, seg_url);
                    break;
                };
                if hint_ext.is_none() {
                    hint_ext = encoding_format_to_extension(payload.format_code);
                }
                if idx == 0 {
                    if let Some(id3) = payload.id3_bytes {
                        combined_audio.extend_from_slice(&id3);
                    }
                }
                combined_audio.extend_from_slice(&payload.audio_bytes);
            }

            if combined_audio.is_empty() {
                return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
            }

            let res_code = self.open_memory_with_hint(&combined_audio, hint_ext);
            if res_code == MAP_SUCCESS && total_duration_seconds > 0.0 {
                let dur_ms = (total_duration_seconds * 1000.0) as i64;
                self.duration_ms.store(dur_ms, Ordering::SeqCst);
                self.telemetry
                    .post_event(EventType::Duration, MapEventData { duration_ms: dur_ms });
            }
            return res_code;
        }

        let hls_abort = Arc::new(AtomicBool::new(false));
        let hls_abort_cancel = hls_abort.clone();
        let _hls_cancel_guard = cancel.map(|c| {
            c.on_cancel(move || hls_abort_cancel.store(true, Ordering::Release))
        });
        let active_backend = backend.with_abort_flag(hls_abort.clone());

        let first_seg = &segments[0];
        let first_dur_ms = (first_seg.duration_seconds.max(0.0) * 1000.0).round() as i64;
        let total_vod_dur_ms = if !is_live && total_duration_seconds > 0.0 {
            (total_duration_seconds * 1000.0).round() as i64
        } else {
            0
        };
        let first_seg_url = crate::hls::resolve_hls_uri(&base_media_url, &first_seg.uri);
        let Some(first_payload) =
            active_backend.fetch_segment_payload(&first_seg_url, first_seg.byte_range)
        else {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return self.mark_open_error(MAP_ERROR_ABORTED);
            }
            crate::map_log!(1, "[HLS] failed to fetch first segment: {}", first_seg_url);
            return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
        };
        let first_audio = first_payload.audio_bytes;
        let seg_fmt = first_payload.format_code;
        let first_id3 = first_payload.id3_bytes;
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }

        let initial_hls_tags =
            resolve_hls_segment_tags(first_seg.title.as_deref(), first_id3.as_deref()).or_else(
                || {
                    segments
                        .iter()
                        .find_map(|s| resolve_hls_segment_tags(s.title.as_deref(), None))
                },
            );

        let vod_segments: Option<Vec<crate::buffer::HlsVodSegment>> = if !is_live {
            let mut cum_ms = 0i64;
            Some(
                segments
                    .iter()
                    .map(|s| {
                        let d_ms = (s.duration_seconds.max(0.0) * 1000.0).round() as i64;
                        let entry = crate::buffer::HlsVodSegment {
                            url: crate::hls::resolve_hls_uri(&base_media_url, &s.uri),
                            byte_range: s.byte_range,
                            start_ms: cum_ms,
                            duration_ms: d_ms,
                        };
                        cum_ms = cum_ms.saturating_add(d_ms);
                        entry
                    })
                    .collect(),
            )
        } else {
            None
        };

        let first_len = first_audio.len() as u64;
        let first_seg_copy = if !is_live {
            first_audio.clone()
        } else {
            Vec::new()
        };
        let is_analysis_deck = self.is_analysis;
        let hls_ring_cap = if is_analysis_deck {
            (1024 * 1024).max(first_audio.len())
        } else if cfg!(target_arch = "wasm32") {
            (2 * 1024 * 1024).max(first_audio.len())
        } else {
            (4 * 1024 * 1024).max(first_audio.len())
        };
        let mut attached_vod: Option<Arc<crate::buffer::HlsVodState>> = None;
        let hls_abort_for_slot = hls_abort.clone();
        let res_code = self.open_stream_ex_with_setup_cancel(
            &first_audio,
            None,
            -1,
            is_live,
            hls_ring_cap,
            seg_fmt,
            cancel,
            |abort_slot, _, session, boundary, icy_slot| {
                abort_slot.store(true, Ordering::Release);
                *abort_slot = hls_abort_for_slot;
                let a_start = boundary.audio_start.max(0) as u64;
                session.configure_byte_time_map(a_start, 0, total_vod_dur_ms);
                if first_dur_ms > 0 {
                    session.push_segment_anchor(first_len, first_dur_ms);
                }
                if let Some((ref title, ref artist, ref album)) = initial_hls_tags {
                    update_live_metadata_state(
                        icy_slot,
                        Some(session),
                        None,
                        title.as_deref(),
                        artist.as_deref(),
                        album.as_deref(),
                        Some(url),
                    );
                } else if !is_live {
                    if let Some(ref id3) = first_id3 {
                        let _ = session.metadata.commit_chunk(0, id3);
                    }
                }
                if is_live && is_analysis_deck {
                    session.mark_eof();
                }
                if let Some(ref segs) = vod_segments {
                    let vod = crate::buffer::HlsVodState::new(
                        segs.clone(),
                        total_vod_dur_ms,
                        a_start,
                        first_seg_copy.clone(),
                        first_len,
                        first_dur_ms,
                    );
                    session.set_hls_vod(vod.clone());
                    attached_vod = Some(vod);
                }
            },
        );
        if res_code != MAP_SUCCESS {
            return res_code;
        }

        if total_vod_dur_ms > 0 {
            self.duration_ms.store(total_vod_dur_ms, Ordering::SeqCst);
            self.telemetry.post_event(
                EventType::Duration,
                MapEventData {
                    duration_ms: total_vod_dur_ms,
                },
            );
            if let Some(ref session) = *read_unpoisoned(&self.stream_session) {
                session.configure_byte_time_map(session.audio_start_offset(), 0, total_vod_dur_ms);
            }
            let mut br = MiniaudioBufferedRange::default();
            if self.get_buffered_range(&mut br) == MAP_SUCCESS {
                self.telemetry.post_event(
                    EventType::BufferedRange,
                    MapEventData {
                        buffered_range: crate::sync::telemetry::BufferedRange {
                            start_ms: br.start_ms,
                            end_ms: br.end_ms,
                            is_buffering: br.is_buffering,
                        },
                    },
                );
            }
        }

        if is_live && self.is_analysis {
            crate::map_log!(
                3,
                "[HLS] livestream detected on analysis deck; skipping background streamer thread for {}",
                url
            );
            return MAP_SUCCESS;
        }

        let new_abort = hls_abort;
        self.network_streamer_abort = new_abort.clone();

        if let Some(session) = read_unpoisoned(&self.stream_session).clone() {
            let tracker = crate::hls::HlsPlaylistTracker::new(
                base_media_url,
                is_live,
                target_duration,
                media_sequence,
                &segments,
            );
            let pending_targets = tracker.resolve_targets(&segments[1..]);
            spawn_hls_streamer_thread(
                session,
                new_abort.clone(),
                self.decoder_running.clone(),
                active_backend.to_streaming_backend_with_abort(new_abort),
                tracker,
                pending_targets,
                first_len,
                first_dur_ms,
                attached_vod,
                self.icy_metadata.clone(),
                url.to_string(),
            );
        }

        MAP_SUCCESS
    }

    /// Finishes reading an HTTP HLS playlist from `reader` starting with `m3u8_bytes` and opens
    /// it via `agent`, `url`, `headers`, `stream_abort`, and `cancel`.
    #[allow(clippy::too_many_arguments)]
    fn open_hls_network_with_cancel(
        &mut self,
        agent: ureq::Agent,
        url: &str,
        headers: Option<&[crate::api::types::RustHttpHeader]>,
        mut m3u8_bytes: Vec<u8>,
        reader: &mut impl Read,
        stream_abort: &Arc<AtomicBool>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        let _ = reader.read_to_end(&mut m3u8_bytes);
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        let backend = HlsFetchBackend::Network {
            agent: Arc::new(agent),
            headers: headers.map(|h| h.to_vec()),
            abort_flag: Some(stream_abort.clone()),
        };
        self.open_hls_playlist_bytes(url, &m3u8_bytes, cancel, &backend, false)
    }

    /// Opens an HTTP/HTTPS network audio stream or HLS playlist at `url` with optional `headers`
    /// and cooperative `cancel` token.
    pub fn open_network_with_cancel(
        &mut self,
        url: &str,
        headers: Option<&[crate::api::types::RustHttpHeader]>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        self.open_network_with_options(url, headers, cancel, false)
    }

    /// Internal network stream opener supporting `url`, optional `headers`, `cancel`, and
    /// `explicit_icy` (`icy://` scheme hint).
    fn open_network_with_options(
        &mut self,
        url: &str,
        headers: Option<&[crate::api::types::RustHttpHeader]>,
        cancel: Option<&CancelToken>,
        explicit_icy: bool,
    ) -> i32 {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        let _ = self.begin_open();
        self.open_generation.fetch_add(1, Ordering::AcqRel);
        crate::map_log!(3, "[DECK] open_network: connecting to url={}", url);

        let stream_abort = Arc::new(AtomicBool::new(false));
        let abort_for_cancel = stream_abort.clone();
        let _cancel_guard = cancel.map(|c| {
            c.on_cancel(move || abort_for_cancel.store(true, Ordering::Release))
        });

        let agent = if cancel.is_some() {
            build_network_probe_agent()
        } else {
            build_network_agent()
        };
        let mut req = apply_http_headers(agent.get(url), headers);
        if should_send_initial_icy_header(headers, explicit_icy, cfg!(target_arch = "wasm32")) {
            req = req.header("Icy-MetaData", "1");
        }
        let req = with_wasm_abort(req, &stream_abort);

        let res = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::StatusCode(code)) => {
                crate::map_log!(1, "[DECK] open_network failed: HTTP status {} for {}", code, url);
                let err = if code == 404 {
                    MAP_ERROR_FILE_NOT_FOUND
                } else if code == 401 || code == 403 {
                    MAP_ERROR_ACCESS_DENIED
                } else {
                    MAP_ERROR_DECODE_FAILED
                };
                return self.mark_open_error(err);
            }
            Err(err) => {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return self.mark_open_error(MAP_ERROR_ABORTED);
                }
                crate::map_log!(1, "[DECK] open_network failed: connection error for {}: {}", url, err);
                return self.mark_open_error(MAP_ERROR_FILE_NOT_FOUND);
            }
        };
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }

        let final_url = response_final_url(&res, url);
        let content_length: i64 = response_header_str(&res, "content-length")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        let accept_ranges =
            response_header_str(&res, "accept-ranges").map(|s| s.to_ascii_lowercase());
        let mut range_supported = accept_ranges
            .as_deref()
            .is_some_and(|s| s.contains("bytes"));
        let range_explicitly_none = accept_ranges
            .as_deref()
            .is_some_and(|s| s.contains("none"));
        let content_type = response_header_str(&res, "content-type").map(|s| s.to_string());
        let (icy_metaint, initial_icy_meta) = parse_icy_response_headers(&res);
        if let Some(meta) = initial_icy_meta {
            *write_unpoisoned(&self.icy_metadata) = Some(meta);
        }

        let encoding_format = infer_network_encoding_format(url, content_type.as_deref());
        crate::map_log!(
            4,
            "[DECK] open_network response: content_length={}, content_type={:?}, icy_metaint={}",
            content_length,
            content_type,
            icy_metaint
        );

        #[cfg_attr(not(target_arch = "wasm32"), allow(unused_mut))]
        let mut has_icy_demux = icy_metaint > 0;
        let session_slot: Arc<Mutex<Option<StreamSession>>> = Arc::new(Mutex::new(None));
        let latest_icy: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));

        let mut reader: Box<dyn Read + Send> = if has_icy_demux {
            Box::new(IcyDemuxReader::new(
                Box::new(res.into_body().into_reader()),
                icy_metaint,
                session_slot.clone(),
                latest_icy.clone(),
                self.icy_metadata.clone(),
            ))
        } else {
            Box::new(res.into_body().into_reader())
        };

        let (mut initial_data, was_aborted, reached_eof) =
            prefetch_initial_stream_bytes_with_live_icy(
                &mut reader,
                content_length,
                cancel,
                if self.is_analysis && content_length <= 0 {
                    Some((&self.icy_metadata, icy_metaint > 0))
                } else {
                    None
                },
            );
        if was_aborted {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        if initial_data.is_empty() {
            crate::map_log!(1, "[DECK] open_network failed: empty initial stream bytes from {}", url);
            return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
        }

        if crate::hls::M3u8Parser::is_m3u8(&initial_data) {
            return self.open_hls_network_with_cancel(
                agent,
                &final_url,
                headers,
                initial_data,
                &mut reader,
                &stream_abort,
                cancel,
            );
        }

        let effective_content_length = if content_length > 0 {
            content_length
        } else if reached_eof {
            initial_data.len() as i64
        } else {
            -1
        };

        let mut tail_data: Option<Vec<u8>> = None;
        let mut forced_audio_end: Option<u64> = None;
        let mut raw_tail_for_probe_cache: Option<(Vec<u8>, u64)> = None;

        if !reached_eof
            && effective_content_length > 0
            && (initial_data.len() as i64) < effective_content_length
        {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return self.mark_open_error(MAP_ERROR_ABORTED);
            }
            let (_status, boundary) =
                StreamClassifier::detect_head_boundary(&initial_data, effective_content_length);
            let (allow_tail_probe, allow_zero_byte_probe) =
                should_probe_network_tail_and_range(range_supported, range_explicitly_none);
            let mut range_already_proven = false;
            let mut range_rejected = false;
            let mut fetch_probe_range = |s: i64, e: i64| -> Option<Vec<u8>> {
                if range_rejected || cancel.is_some_and(|c| c.is_cancelled()) {
                    return None;
                }
                let expected = (e - s + 1).max(0) as usize;
                match fetch_range_bytes_status(
                    &agent,
                    url,
                    headers,
                    s,
                    e,
                    Some(&stream_abort),
                ) {
                    Ok(bytes) if bytes.len() == expected => {
                        range_already_proven = true;
                        Some(bytes)
                    }
                    Ok(_) => None,
                    Err(RangeFetchError::CorsRangeBlocked) => {
                        crate::map_log!(2, "[DECK] CORS blocked initial Range probe for {}", url);
                        range_rejected = true;
                        None
                    }
                    Err(RangeFetchError::Status(status)) if status != 416 => {
                        crate::map_log!(4, "[DECK] Range probe rejected with HTTP {} for {}", status, url);
                        range_rejected = true;
                        None
                    }
                    Err(_) => None,
                }
            };
            if allow_tail_probe
                && boundary.audio_end > 0
                && boundary.audio_end < effective_content_length
                && (effective_content_length - boundary.audio_end) <= 4 * 1024 * 1024
            {
                let aiff_ignore_pad = if boundary.container == ContainerFormat::Aiff {
                    65536 + 4096
                } else {
                    0
                };
                let fetch_start = boundary
                    .audio_end
                    .saturating_sub(aiff_ignore_pad)
                    .max(boundary.audio_start.max(0));
                if let Some(raw) = fetch_probe_range(fetch_start, effective_content_length - 1) {
                    let meta_rel = (boundary.audio_end - fetch_start).max(0) as usize;
                    let tail = if meta_rel < raw.len() {
                        raw[meta_rel..].to_vec()
                    } else {
                        Vec::new()
                    };
                    if raw.len() <= 512 * 1024 {
                        raw_tail_for_probe_cache = Some((raw, fetch_start as u64));
                    }
                    if !tail.is_empty() {
                        tail_data = Some(tail);
                    }
                    forced_audio_end = Some(boundary.audio_end as u64);
                    range_supported = true;
                }
            } else if allow_tail_probe
                && StreamClassifier::container_needs_tail_scan(boundary.container)
            {
                let (extracted, ae_opt, raw_tail) = resolve_tail_metadata_with_fetcher(
                    boundary.container,
                    effective_content_length,
                    boundary.audio_start,
                    fetch_probe_range,
                );
                if range_already_proven {
                    range_supported = true;
                }
                if let Some((bytes, _off)) = extracted {
                    tail_data = Some(bytes);
                }
                if let Some(ae) = ae_opt {
                    forced_audio_end = Some(ae as u64);
                }
                if raw_tail.as_ref().is_some_and(|(b, _)| b.len() <= 512 * 1024) {
                    raw_tail_for_probe_cache = raw_tail;
                }
            }
            if range_rejected {
                range_supported = false;
            } else if allow_zero_byte_probe
                && !range_supported
                && !range_explicitly_none
                && !range_already_proven
                && fetch_range_bytes(&agent, url, headers, 0, 0, Some(&stream_abort)).is_some()
            {
                range_supported = true;
            }
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return self.mark_open_error(MAP_ERROR_ABORTED);
            }
        } else if reached_eof && effective_content_length > 0 {
            let (_status, boundary) =
                StreamClassifier::detect_head_boundary(&initial_data, effective_content_length);
            if boundary.audio_end > 0
                && boundary.audio_end < effective_content_length
                && (effective_content_length - boundary.audio_end) <= 4 * 1024 * 1024
            {
                let off = boundary.audio_end as usize;
                tail_data = Some(initial_data[off..].to_vec());
                forced_audio_end = Some(boundary.audio_end as u64);
            } else if StreamClassifier::container_needs_tail_scan(boundary.container) {
                let (extracted, ae_opt, _) = resolve_tail_metadata_with_fetcher(
                    boundary.container,
                    effective_content_length,
                    boundary.audio_start,
                    |s, e| {
                        let s = s.max(0) as usize;
                        let e = (e + 1).max(0) as usize;
                        initial_data.get(s..e.min(initial_data.len())).map(|sl| sl.to_vec())
                    },
                );
                if let Some((bytes, _off)) = extracted {
                    tail_data = Some(bytes);
                }
                if let Some(ae) = ae_opt {
                    forced_audio_end = Some(ae as u64);
                }
            }
        }

        let is_live = effective_content_length <= 0;
        let mut companion_state: Option<CompanionHlsState> = None;
        if is_live {
            if icy_metaint == 0 && !cancel.is_some_and(|c| c.is_cancelled()) {
                let companion_urls =
                    crate::hls::derive_companion_hls_metadata_urls(url, Some(&final_url));
                if !companion_urls.is_empty() {
                    let probe_agent = build_metadata_probe_agent();
                    if let Some((state, initial_meta)) = resolve_companion_hls_state(
                        &probe_agent,
                        &companion_urls,
                        headers,
                        cancel,
                        Some(&stream_abort),
                    ) {
                        if let Some(meta) = initial_meta {
                            update_live_metadata_state(
                                &self.icy_metadata,
                                None,
                                Some(&latest_icy),
                                meta.title.as_deref(),
                                meta.artist.as_deref(),
                                None,
                                Some(url),
                            );
                        }
                        companion_state = Some(state);
                    }
                }
            }
            #[cfg(target_arch = "wasm32")]
            if icy_metaint == 0
                && companion_state.is_none()
                && !explicit_icy
                && !self.is_analysis
                && !cancel.is_some_and(|c| c.is_cancelled())
                && !headers
                    .is_some_and(|hs| hs.iter().any(|h| h.key.eq_ignore_ascii_case("icy-metadata")))
            {
                let up_agent = build_metadata_probe_agent();
                let up_req = with_wasm_abort(
                    apply_http_headers(up_agent.get(url), headers)
                        .header("Icy-MetaData", "1")
                        .header(crate::net::wasm_ureq_protocol::HDR_ICY_STRICT, "1"),
                    &stream_abort,
                );
                if let Ok(up_res) = up_req.call() {
                    let (up_metaint, up_meta_opt) = parse_icy_response_headers(&up_res);
                    if let Some(up_meta) = up_meta_opt {
                        let mut guard = write_unpoisoned(&self.icy_metadata);
                        if guard.is_none() {
                            *guard = Some(up_meta);
                        }
                    }
                    if up_metaint > 0 {
                        crate::map_log!(
                            4,
                            "[DECK] wasm strict ICY upgrade succeeded (metaint={})",
                            up_metaint
                        );
                        let mut up_reader: Box<dyn Read + Send> = Box::new(IcyDemuxReader::new(
                            Box::new(up_res.into_body().into_reader()),
                            up_metaint,
                            session_slot.clone(),
                            latest_icy.clone(),
                            self.icy_metadata.clone(),
                        ));
                        let (up_initial, up_aborted, _up_eof) =
                            prefetch_initial_stream_bytes_with_live_icy(
                                &mut up_reader,
                                content_length,
                                cancel,
                                None,
                            );
                        if up_aborted {
                            return self.mark_open_error(MAP_ERROR_ABORTED);
                        }
                        if !up_initial.is_empty() {
                            reader = up_reader;
                            initial_data = up_initial;
                            has_icy_demux = true;
                        }
                    }
                }
            }
            let (_st, pre_b) = StreamClassifier::detect_head_boundary(&initial_data, -1);
            if matches!(
                pre_b.container,
                crate::decoder::ContainerFormat::Adts | crate::decoder::ContainerFormat::Mp3
            ) && pre_b.audio_start > 0
                && !initial_data.starts_with(b"ID3")
            {
                let trim = pre_b.audio_start as usize;
                if trim < initial_data.len() && (initial_data.len() - trim) >= 2048 {
                    initial_data.drain(..trim);
                }
            }
        }

        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        let mut preserved_icy = self.icy_metadata.read().ok().and_then(|g| g.clone());
        let is_analysis_deck = self.is_analysis;
        let net_ring_cap = if is_analysis_deck {
            if effective_content_length > 0 {
                let rounded = ((effective_content_length as usize).saturating_add(65535)) & !65535;
                rounded.clamp(128 * 1024, 1024 * 1024).max(initial_data.len())
            } else {
                (1024 * 1024).max(initial_data.len())
            }
        } else if effective_content_length > 0 {
            let rounded = ((effective_content_length as usize).saturating_add(65535)) & !65535;
            rounded
                .clamp(256 * 1024, StreamSession::DEFAULT_RING_CAPACITY)
                .max(initial_data.len())
        } else {
            StreamSession::DEFAULT_RING_CAPACITY.max(initial_data.len())
        };
        let mut reader_opt = Some(reader);
        let tail_ref = tail_data.as_deref();
        let forced_ae = forced_audio_end;
        let res_code = self.open_stream_ex_with_setup_cancel(
            &initial_data,
            tail_ref,
            effective_content_length,
            is_live,
            net_ring_cap,
            encoding_format,
            cancel,
            |abort_slot, dec_running, session, boundary, icy_slot| {
                abort_slot.store(true, Ordering::Release);
                let new_abort = stream_abort.clone();
                *abort_slot = new_abort.clone();

                if let Some(icy) = preserved_icy.take() {
                    *write_unpoisoned(icy_slot) = Some(icy);
                }
                if range_supported && !is_live {
                    session.set_supports_range(true);
                    let range_url = url.to_string();
                    let range_headers = headers.map(|h| h.to_vec());
                    let range_agent = build_network_probe_agent();
                    let supports_range_flag = session.supports_range_flag();
                    let fetcher_abort = new_abort.clone();
                    let fetcher_dec_running = dec_running.clone();
                    let tot_u64 = effective_content_length.max(0) as u64;
                    let fetcher: ProbeFetcherFn = Arc::new(move |offset, len| {
                        if fetcher_abort.load(Ordering::Acquire)
                            || !fetcher_dec_running.load(Ordering::Acquire)
                        {
                            return None;
                        }
                        if !supports_range_flag.load(Ordering::Acquire) || len == 0 {
                            return None;
                        }
                        let max_end = if tot_u64 > 0 {
                            tot_u64.saturating_sub(1)
                        } else {
                            u64::MAX
                        };
                        if offset > max_end {
                            return Some(Vec::new());
                        }
                        let end_inc = offset
                            .saturating_add((len as u64).saturating_sub(1))
                            .min(max_end);
                        for attempt in 0..2 {
                            match fetch_range_bytes_status(
                                &range_agent,
                                &range_url,
                                range_headers.as_deref(),
                                offset as i64,
                                end_inc as i64,
                                Some(&fetcher_abort),
                            ) {
                                Ok(bytes) => return Some(bytes),
                                Err(RangeFetchError::CorsRangeBlocked) => {
                                    supports_range_flag.store(false, Ordering::Release);
                                    return None;
                                }
                                Err(RangeFetchError::Status(status)) if status != 416 => {
                                    supports_range_flag.store(false, Ordering::Release);
                                    return None;
                                }
                                Err(_) => {
                                    if attempt == 0
                                        && !fetcher_abort.load(Ordering::Acquire)
                                        && fetcher_dec_running.load(Ordering::Acquire)
                                    {
                                        thread::sleep(Duration::from_millis(25));
                                        continue;
                                    }
                                    return None;
                                }
                            }
                        }
                        None
                    });
                    session.set_probe_fetcher(Some(fetcher));
                    if let Some((raw_bytes, raw_off)) = raw_tail_for_probe_cache {
                        session.seed_probe_cache(raw_off, raw_bytes);
                    }
                }
                if let Some(ae) = forced_ae {
                    session.set_has_container_tail(
                        boundary.container == crate::decoder::ContainerFormat::Mp4,
                    );
                    session.set_audio_end(ae);
                    if let Some(td) = tail_ref {
                        let td_off = if ae < effective_content_length as u64 {
                            ae
                        } else {
                            (effective_content_length - td.len() as i64).max(0) as u64
                        };
                        session.set_tail(td, Some(td_off));
                    }
                    boundary.audio_end = ae as i64;
                }
                if !range_supported && !is_live && !is_analysis_deck {
                    session.enable_full_file_prefetch_if_fits();
                }
                if let Ok(guard) = latest_icy.lock() {
                    if let Some(ref icy_bytes) = *guard {
                        session.set_icy_meta(icy_bytes);
                    }
                }
                if has_icy_demux {
                    if let Ok(mut slot) = session_slot.lock() {
                        *slot = Some(session.clone());
                    }
                }

                if reached_eof && (initial_data.len() as i64) >= effective_content_length {
                    session.mark_eof();
                    return;
                }

                if is_live && is_analysis_deck {
                    session.mark_eof();
                    crate::map_log!(
                        3,
                        "[DECK] livestream detected on analysis deck; skipping background network streamer thread for {}",
                        url
                    );
                    return;
                }

                if let Some(net_reader) = reader_opt.take() {
                    spawn_network_streamer_thread(
                        net_reader,
                        session.clone(),
                        new_abort.clone(),
                        dec_running.clone(),
                        url.to_string(),
                        headers.map(|h| h.to_vec()),
                        effective_content_length,
                        is_live,
                    );
                    if let Some(companion) = companion_state.take() {
                        spawn_hls_metadata_sidecar_poller(
                            session.clone(),
                            new_abort,
                            dec_running.clone(),
                            icy_slot.clone(),
                            companion,
                            headers.map(|h| h.to_vec()),
                            url.to_string(),
                        );
                    }
                }
            },
        );
        if res_code != MAP_SUCCESS {
            return res_code;
        }

        crate::map_log!(
            3,
            "[DECK] Network stream opened: {} (content_length={}, is_live={}, range_supported={})",
            url,
            effective_content_length,
            is_live,
            range_supported
        );

        MAP_SUCCESS
    }

    /// Reads the leading container header and optional trailing metadata slice from seekable
    /// `reader` (of length `total_size` bytes), returning `(head_bytes, tail_data, boundary)`.
    fn extract_seekable_head_and_tail<R: Read + Seek>(
        reader: &mut R,
        total_size: i64,
    ) -> SeekableHeadAndTail {
        let init_cap = 65536usize.min(total_size.max(0) as usize).max(16);
        let mut initial_buf = vec![0u8; init_cap];
        let _ = reader.seek(SeekFrom::Start(0));
        let mut read_total = 0;
        while read_total < initial_buf.len() {
            match reader.read(&mut initial_buf[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        initial_buf.truncate(read_total);
        if initial_buf.is_empty() {
            return (initial_buf, None, BoundaryInfo::new());
        }

        let (mut status, mut boundary) =
            StreamClassifier::detect_head_boundary(&initial_buf, total_size);
        while status == BoundaryStatus::NeedMore
            && boundary.needed_bytes > initial_buf.len() as i64
            && boundary.needed_bytes <= 16 * 1024 * 1024
        {
            let target_len =
                ((boundary.needed_bytes as usize) + 16384).min(total_size.max(0) as usize);
            if target_len <= initial_buf.len() {
                break;
            }
            let prev_len = initial_buf.len();
            initial_buf.resize(target_len, 0);
            let mut got = 0;
            while prev_len + got < target_len {
                match reader.read(&mut initial_buf[prev_len + got..]) {
                    Ok(0) => break,
                    Ok(n) => got += n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            initial_buf.truncate(prev_len + got);
            if got == 0 {
                break;
            }
            let res = StreamClassifier::detect_head_boundary(&initial_buf, total_size);
            status = res.0;
            boundary = res.1;
        }

        let mut tail_out: Option<(Vec<u8>, Option<u64>)> = None;
        if total_size > 0 {
            if boundary.audio_end > 0
                && boundary.audio_end < total_size
                && (total_size - boundary.audio_end) <= 4 * 1024 * 1024
            {
                let tail_off = boundary.audio_end as u64;
                let tail_len = (total_size - boundary.audio_end) as usize;
                if reader.seek(SeekFrom::Start(tail_off)).is_ok() {
                    let mut tbuf = vec![0u8; tail_len];
                    let mut tgot = 0;
                    while tgot < tail_len {
                        match reader.read(&mut tbuf[tgot..]) {
                            Ok(0) => break,
                            Ok(n) => tgot += n,
                            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    tbuf.truncate(tgot);
                    if !tbuf.is_empty() {
                        tail_out = Some((tbuf, Some(tail_off)));
                    }
                }
            } else if StreamClassifier::container_needs_tail_scan(boundary.container) {
                let (extracted, ae_opt, _) = resolve_tail_metadata_with_fetcher(
                    boundary.container,
                    total_size,
                    boundary.audio_start,
                    |s, e| {
                        let len = (e - s + 1).max(0) as usize;
                        if reader.seek(SeekFrom::Start(s as u64)).is_err() {
                            return None;
                        }
                        let mut tbuf = vec![0u8; len];
                        let mut tgot = 0;
                        while tgot < tbuf.len() {
                            match reader.read(&mut tbuf[tgot..]) {
                                Ok(0) => break,
                                Ok(n) => tgot += n,
                                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                                Err(_) => break,
                            }
                        }
                        tbuf.truncate(tgot);
                        Some(tbuf)
                    },
                );
                if let Some((bytes, off)) = extracted {
                    tail_out = Some((bytes, Some(off)));
                }
                if let Some(ae) = ae_opt {
                    boundary.audio_end = ae;
                }
            }
        }

        (initial_buf, tail_out, boundary)
    }

    /// Opens a local filesystem audio file (or Web OPFS file/HLS playlist on `wasm32`) at `path`.
    pub fn open_file(&mut self, path: &str) -> i32 {
        let _ = self.begin_open();
        self.open_generation.fetch_add(1, Ordering::AcqRel);
        crate::map_log!(3, "[DECK] open_file: path={}", path);

        #[cfg(target_arch = "wasm32")]
        {
            if let Some(scheme) = crate::opfs::extract_uri_scheme(path) {
                if !scheme.eq_ignore_ascii_case("opfs") {
                    return self.mark_open_error_with_message(
                        MAP_ERROR_UNSUPPORTED,
                        &format!(
                            "Unsupported URI scheme '{}://' for Web path '{}' (code: -10)",
                            scheme, path
                        ),
                    );
                }
            }
            let parsed = match crate::opfs::parse_opfs_path_strict(path) {
                Ok(p) => p,
                Err((code, msg)) => {
                    return self.mark_open_error_with_message(code, &msg);
                }
            };
            if parsed.had_opfs_prefix {
                crate::map_log!(
                    3,
                    "[DECK] The 'opfs://' prefix in '{}' is unnecessary on Web: relative and \
                     absolute paths resolve automatically to OPFS ('{}')",
                    path,
                    parsed.canonical
                );
            }

            let canonical = parsed.canonical;
            if canonical.to_ascii_lowercase().ends_with(".m3u8") {
                if let Ok(m3u8_bytes) =
                    crate::opfs::opfs_read_all_bytes(&canonical, 16 * 1024 * 1024)
                {
                    if crate::hls::M3u8Parser::is_m3u8(&m3u8_bytes) {
                        crate::map_log!(4, "[DECK] detected OPFS HLS playlist: {}", canonical);
                        let backend = HlsFetchBackend::Opfs;
                        return self.open_hls_playlist_bytes(
                            &canonical,
                            &m3u8_bytes,
                            None,
                            &backend,
                            true,
                        );
                    }
                }
            }

            let source = match crate::opfs::OpfsByteSource::open(&canonical) {
                Ok(s) => s,
                Err((code, msg)) => {
                    return self.mark_open_error_with_message(code, &msg);
                }
            };
            let ext = StreamClassifier::extract_extension_hint(&canonical);
            let reopen_path = canonical.clone();
            *lock_unpoisoned(&self.reopen_local_fn) = Some(Arc::new(move || {
                crate::opfs::OpfsByteSource::open(&reopen_path)
                    .ok()
                    .map(|s| Box::new(s) as Box<dyn symphonia::core::io::MediaSource>)
            }));
            let rc = self.open_seekable_media_source(source, ext, &canonical);
            if rc != MAP_SUCCESS {
                *lock_unpoisoned(&self.reopen_local_fn) = None;
            }
            rc
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            if crate::opfs::extract_uri_scheme(path)
                .is_some_and(|s| s.eq_ignore_ascii_case("opfs"))
            {
                return self.mark_open_error_with_message(
                    MAP_ERROR_UNSUPPORTED,
                    &format!(
                        "URI scheme 'opfs://' ('{}') is only supported on Web (code: -10)",
                        path
                    ),
                );
            }
            if path.to_ascii_lowercase().ends_with(".m3u8") {
                if let Ok(m3u8_bytes) = std::fs::read(path) {
                    if crate::hls::M3u8Parser::is_m3u8(&m3u8_bytes) {
                        crate::map_log!(4, "[DECK] detected local HLS playlist: {}", path);
                        let backend = HlsFetchBackend::LocalFile;
                        return self.open_hls_playlist_bytes(
                            path,
                            &m3u8_bytes,
                            None,
                            &backend,
                            true,
                        );
                    }
                }
            }

            let source = match crate::buffer::FileByteSource::open(std::path::Path::new(path)) {
                Ok(s) => s,
                Err(e) => {
                    let code = if e.kind() == ErrorKind::PermissionDenied {
                        MAP_ERROR_ACCESS_DENIED
                    } else {
                        MAP_ERROR_FILE_NOT_FOUND
                    };
                    return self.mark_open_error_with_message(
                        code,
                        &format!("Failed to open audio file '{}': {}", path, e),
                    );
                }
            };

            let ext = std::path::Path::new(path)
                .extension()
                .and_then(|e| e.to_str());
            let reopen_path = path.to_string();
            *lock_unpoisoned(&self.reopen_local_fn) = Some(Arc::new(move || {
                crate::buffer::FileByteSource::open(std::path::Path::new(&reopen_path))
                    .ok()
                    .map(|s| Box::new(s) as Box<dyn symphonia::core::io::MediaSource>)
            }));
            let rc = self.open_seekable_media_source(source, ext, path);
            if rc != MAP_SUCCESS {
                *lock_unpoisoned(&self.reopen_local_fn) = None;
            }
            rc
        }
    }

    /// Shared opener for any seekable [`symphonia::core::io::MediaSource`] `source` (local files,
    /// Android `content://`/`android.resource://` FDs, or Web OPFS sources) using $O(1)$ RAM,
    /// using optional `ext_hint` and diagnostic `label`.
    pub fn open_seekable_media_source<S: symphonia::core::io::MediaSource + 'static>(
        &mut self,
        mut source: S,
        ext_hint: Option<&str>,
        label: &str,
    ) -> i32 {
        let file_size = symphonia::core::io::MediaSource::byte_len(&source).unwrap_or(0);
        let (initial_buf, tail_data, boundary) =
            Self::extract_seekable_head_and_tail(&mut source, file_size as i64);
        let _ = source.seek(SeekFrom::Start(0));

        let effective_hint = boundary.container.hint_extension().or(ext_hint);
        crate::map_log!(
            4,
            "[DECK] open_seekable_media_source sniffed: source={}, container={:?}, effective_hint={:?}, size={}",
            label,
            boundary.container,
            effective_hint,
            file_size
        );

        let eng = match SymphoniaEngine::new(source, effective_hint) {
            Ok(e) => e,
            Err(e) => {
                return self.mark_open_error_with_message(
                    MAP_ERROR_DECODE_FAILED,
                    &format!("Failed to decode '{}': {:?}", label, e),
                );
            }
        };

        let ring_cap = if self.is_analysis { 64 } else { 65536 };
        let session = StreamSession::new(ring_cap, Some(file_size), false);
        let classified_boundary = session.ingest_classified_with_options(
            &initial_buf,
            tail_data.as_ref().map(|(v, off)| (v.as_slice(), *off)),
            self.is_analysis,
        );
        session.mark_eof();
        *write_unpoisoned(&self.boundary_info) = Some(classified_boundary);
        *write_unpoisoned(&self.stream_session) = Some(session);

        self.init_engine(eng, false, file_size, &initial_buf);
        crate::map_log!(3, "[DECK] open_seekable_media_source opened: {}", label);
        MAP_SUCCESS
    }

    /// Opens an in-memory audio byte slice `data` with optional container extension `hint_ext`.
    pub fn open_memory_with_hint(&mut self, data: &[u8], hint_ext: Option<&str>) -> i32 {
        self.open_memory_owned_with_hint(data.to_vec(), hint_ext)
    }

    /// Zero-copy memory decoder transferring ownership of `data` directly to a shared
    /// `SharedMemSource`, using optional `hint_ext`.
    pub fn open_memory_owned_with_hint(&mut self, data: Vec<u8>, hint_ext: Option<&str>) -> i32 {
        let _ = self.begin_open();
        self.open_generation.fetch_add(1, Ordering::AcqRel);
        crate::map_log!(3, "[DECK] open_memory_owned: size={}, hint={:?}", data.len(), hint_ext);

        let total_size = data.len() as i64;
        let (_status, boundary) = StreamClassifier::detect_head_boundary(&data, total_size);
        let effective_hint = boundary.container.hint_extension().or(hint_ext);
        crate::map_log!(
            4,
            "[DECK] open_memory sniffed: container={:?}, effective_hint={:?}",
            boundary.container,
            effective_hint
        );

        let head_keep = if boundary.audio_start > 0 {
            ((boundary.audio_start as usize) + 16384).min(data.len())
        } else {
            data.len().min(65536)
        };
        let preview_buf = data[..head_keep].to_vec();

        let mut tail_owned: Option<(Vec<u8>, Option<u64>)> = None;
        if total_size > 0 {
            if boundary.audio_end > 0
                && boundary.audio_end < total_size
                && (total_size - boundary.audio_end) <= 4 * 1024 * 1024
            {
                let off = boundary.audio_end as usize;
                tail_owned = Some((data[off..].to_vec(), Some(off as u64)));
            } else if StreamClassifier::container_needs_tail_scan(boundary.container) {
                let (extracted, _, _) = resolve_tail_metadata_with_fetcher(
                    boundary.container,
                    total_size,
                    boundary.audio_start,
                    |s, e| {
                        let s = s.max(0) as usize;
                        let e = (e + 1).max(0) as usize;
                        data.get(s..e.min(data.len())).map(|sl| sl.to_vec())
                    },
                );
                if let Some((bytes, off)) = extracted {
                    tail_owned = Some((bytes, Some(off)));
                }
            }
        }

        let session = StreamSession::new(65536, Some(data.len() as u64), false);
        let classified_boundary = session.ingest_classified(
            &preview_buf,
            tail_owned.as_ref().map(|(v, off)| (v.as_slice(), *off)),
        );
        session.mark_eof();

        let total_len = data.len() as u64;
        let shared_data: Arc<[u8]> = Arc::from(data);
        let cursor = SharedMemSource::new(Arc::clone(&shared_data));
        let eng = match SymphoniaEngine::new(cursor, effective_hint) {
            Ok(e) => e,
            Err(e) => {
                crate::map_log!(1, "[DECK] open_memory failed: decode error: {:?}", e);
                return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
            }
        };

        *lock_unpoisoned(&self.reopen_local_fn) = Some(Arc::new(move || {
            Some(Box::new(SharedMemSource::new(Arc::clone(&shared_data)))
                as Box<dyn symphonia::core::io::MediaSource>)
        }));
        *write_unpoisoned(&self.boundary_info) = Some(classified_boundary);
        *write_unpoisoned(&self.stream_session) = Some(session);

        self.init_engine(eng, false, total_len, &preview_buf);
        crate::map_log!(3, "[DECK] open_memory_owned opened: size={}", total_len);
        MAP_SUCCESS
    }

    /// Opens a progressive or live [`StreamSession`] seeded with `initial_data`, optional
    /// `tail_data`, `total_size`, `is_live`, `buffer_capacity_bytes`, and `encoding_format`,
    /// invoking `on_session_ready` before creating the [`SymphoniaEngine`].
    #[allow(clippy::too_many_arguments)]
    pub fn open_stream_ex_with_setup<F>(
        &mut self,
        initial_data: &[u8],
        tail_data: Option<&[u8]>,
        total_size: i64,
        is_live: bool,
        buffer_capacity_bytes: usize,
        encoding_format: i32,
        on_session_ready: F,
    ) -> i32
    where
        F: FnOnce(
            &mut Arc<AtomicBool>,
            &Arc<AtomicBool>,
            &StreamSession,
            &mut crate::decoder::BoundaryInfo,
            &Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
        ),
    {
        self.open_stream_ex_with_setup_cancel(
            initial_data,
            tail_data,
            total_size,
            is_live,
            buffer_capacity_bytes,
            encoding_format,
            None,
            on_session_ready,
        )
    }

    /// Interruptible variant of [`Self::open_stream_ex_with_setup`] observing optional `cancel`
    /// so blocked `SymphoniaEngine` header/probe reads abort immediately on preemption.
    #[allow(clippy::too_many_arguments)]
    pub fn open_stream_ex_with_setup_cancel<F>(
        &mut self,
        initial_data: &[u8],
        tail_data: Option<&[u8]>,
        total_size: i64,
        is_live: bool,
        buffer_capacity_bytes: usize,
        encoding_format: i32,
        cancel: Option<&CancelToken>,
        on_session_ready: F,
    ) -> i32
    where
        F: FnOnce(
            &mut Arc<AtomicBool>,
            &Arc<AtomicBool>,
            &StreamSession,
            &mut crate::decoder::BoundaryInfo,
            &Arc<RwLock<Option<crate::api::types::RustIcyMetadata>>>,
        ),
    {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        let _ = self.begin_open();

        let cap = if buffer_capacity_bytes > 0 {
            buffer_capacity_bytes
        } else {
            StreamSession::DEFAULT_RING_CAPACITY
        };
        crate::map_log!(
            3,
            "[DECK] open_stream_ex_with_setup: initial_bytes={}, total_size={}, is_live={}, ring_cap={}",
            initial_data.len(),
            total_size,
            is_live,
            cap
        );

        let tot = if total_size > 0 {
            Some(total_size as u64)
        } else {
            None
        };
        let session = StreamSession::new(cap, tot, is_live);

        let mut boundary = session.ingest_classified(initial_data, tail_data.map(|t| (t, None)));
        on_session_ready(
            &mut self.network_streamer_abort,
            &self.decoder_running,
            &session,
            &mut boundary,
            &self.icy_metadata,
        );
        if cancel.is_some_and(|c| c.is_cancelled()) {
            self.network_streamer_abort.store(true, Ordering::Release);
            session.set_probe_fetcher(None);
            session.abort();
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }

        let _probe_cancel_guard = cancel.map(|c| {
            let abort_ref = Arc::clone(&self.network_streamer_abort);
            let sess_ref = session.clone();
            c.on_cancel(move || {
                abort_ref.store(true, Ordering::Release);
                sess_ref.set_probe_fetcher(None);
                sess_ref.abort();
            })
        });

        let container = boundary.container;
        if !initial_data.is_empty() {
            *write_unpoisoned(&self.boundary_info) = Some(boundary);
        }

        let hint = container
            .hint_extension()
            .or_else(|| encoding_format_to_extension(encoding_format));

        let allow_scan = session.is_fully_buffered();
        let reader = session.create_reader();
        let eng = {
            let _probe = session.enter_probe();
            match SymphoniaEngine::new_with_options(reader, hint, allow_scan) {
                Ok(e) => e,
                Err(e) => {
                    drop(_probe);
                    drop(_probe_cancel_guard);
                    self.network_streamer_abort.store(true, Ordering::Release);
                    session.set_probe_fetcher(None);
                    session.abort();
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return self.mark_open_error(MAP_ERROR_ABORTED);
                    }
                    crate::map_log!(
                        1,
                        "[DECK] open_stream_ex_with_setup failed: SymphoniaEngine::new failed for hint={:?}: {:?}",
                        hint,
                        e
                    );
                    return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
                }
            }
        };
        drop(_probe_cancel_guard);
        if cancel.is_some_and(|c| c.is_cancelled()) {
            self.network_streamer_abort.store(true, Ordering::Release);
            session.set_probe_fetcher(None);
            session.abort();
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        session.set_decoding_audio(true);

        let tot = session.total_size().unwrap_or(0);
        *write_unpoisoned(&self.stream_session) = Some(session);
        self.init_engine(eng, true, tot, initial_data);
        crate::map_log!(3, "[DECK] open_stream_ex_with_setup opened (hint={:?})", hint);
        MAP_SUCCESS
    }

    /// Opens a custom Dart byte `source` controlled via `handle`, with optional `total_size`,
    /// `is_seekable` flag, and cooperative `cancel` token.
    pub fn open_custom_source_with_cancel(
        &mut self,
        source: CustomDartByteSource,
        handle: CustomByteSourceHandle,
        total_size: Option<u64>,
        is_seekable: bool,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        self.open_custom_source_with_hint_cancel(
            source,
            handle,
            total_size,
            is_seekable,
            None,
            cancel,
        )
    }

    /// Opens a custom Dart byte `source` controlled via `handle`, with optional `total_size`,
    /// `is_seekable` flag, container extension `hint_ext`, and cooperative `cancel` token.
    pub fn open_custom_source_with_hint_cancel(
        &mut self,
        source: CustomDartByteSource,
        handle: CustomByteSourceHandle,
        total_size: Option<u64>,
        is_seekable: bool,
        hint_ext: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            handle.abort();
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        let _ = self.begin_open();
        self.open_generation.fetch_add(1, Ordering::AcqRel);
        crate::map_log!(
            3,
            "[DECK] open_custom_source: total_size={:?}, is_seekable={}, hint={:?}",
            total_size,
            is_seekable,
            hint_ext
        );

        let abort_handle = handle.clone();
        *write_unpoisoned(&self.custom_source_handle) = Some(handle);
        let _cancel_guard = cancel.map(|c| {
            let h = abort_handle.clone();
            c.on_cancel(move || h.abort())
        });

        let eng = match SymphoniaEngine::new(source, hint_ext) {
            Ok(e) => e,
            Err(e) => {
                drop(_cancel_guard);
                *write_unpoisoned(&self.custom_source_handle) = None;
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return self.mark_open_error(MAP_ERROR_ABORTED);
                }
                crate::map_log!(1, "[DECK] open_custom_source failed: SymphoniaEngine::new failed: {:?}", e);
                return self.mark_open_error(MAP_ERROR_DECODE_FAILED);
            }
        };
        drop(_cancel_guard);
        if cancel.is_some_and(|c| c.is_cancelled()) {
            abort_handle.abort();
            *write_unpoisoned(&self.custom_source_handle) = None;
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }

        self.init_engine(eng, !is_seekable, total_size.unwrap_or(0), &[]);
        crate::map_log!(3, "[DECK] open_custom_source opened");
        MAP_SUCCESS
    }

    /// Opens a progressive sequential `reader` (e.g. Android JNI `InputStream`,
    /// non-seekable pipe FD, or compressed NDK `AAsset`) with bounded $O(1)$ RAM.
    pub fn open_sequential_stream(
        &mut self,
        mut reader: Box<dyn Read + Send>,
        total_bytes: Option<u64>,
        hint_ext: Option<&str>,
        reopen_fn: Option<ReopenSequentialFn>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }

        let (initial_data, aborted, reached_eof, had_io_error) =
            prefetch_sequential_initial_bytes(&mut *reader, total_bytes, cancel);
        if aborted || cancel.is_some_and(|c| c.is_cancelled()) {
            return self.mark_open_error(MAP_ERROR_ABORTED);
        }
        if initial_data.is_empty() {
            return self.mark_open_error(if had_io_error {
                MAP_ERROR_FILE_NOT_FOUND
            } else {
                MAP_ERROR_DECODE_FAILED
            });
        }

        let effective_total = if reached_eof {
            Some(initial_data.len() as u64)
        } else {
            total_bytes
        };
        let is_live = effective_total.is_none();
        let norm_hint = crate::bridge::android_uri::normalize_hint_ext(hint_ext);
        let encoding_format = norm_hint
            .as_deref()
            .map(extension_hint_to_encoding_format)
            .unwrap_or(0);
        let total_size_i64 = effective_total
            .and_then(|v| i64::try_from(v).ok())
            .unwrap_or(-1);
        let ring_cap = if self.is_analysis {
            (1024 * 1024).max(initial_data.len())
        } else {
            StreamSession::DEFAULT_RING_CAPACITY
        };
        let is_analysis_deck = self.is_analysis;
        let mut reader_opt = Some(reader);
        let mut reopen_opt = reopen_fn;

        self.open_stream_ex_with_setup_cancel(
            &initial_data,
            None,
            total_size_i64,
            is_live,
            ring_cap,
            encoding_format,
            cancel,
            |abort_slot, dec_running, session, _boundary, _icy_slot| {
                session.set_supports_range(false);
                if !is_live && !is_analysis_deck {
                    session.enable_full_file_prefetch_if_fits();
                }
                if reached_eof {
                    session.mark_eof();
                    return;
                }
                if is_live && is_analysis_deck {
                    session.mark_eof();
                    return;
                }
                abort_slot.store(true, Ordering::Release);
                let new_abort = Arc::new(AtomicBool::new(false));
                *abort_slot = new_abort.clone();
                if let Some(r) = reader_opt.take() {
                    spawn_sequential_streamer_thread(
                        r,
                        session.clone(),
                        new_abort,
                        Arc::clone(dec_running),
                        effective_total,
                        is_live,
                        reopen_opt.take(),
                    );
                }
            },
        )
    }

    /// Commits a newly probed [`SymphoniaEngine`] `eng` onto this deck, populating audio metadata,
    /// bitrate, byte-to-time anchors from `initial_data` and `total_bytes`, VBR probing (when
    /// `is_stream` is `true` and non-live), and initial telemetry events.
    fn init_engine(
        &mut self,
        eng: SymphoniaEngine,
        is_stream: bool,
        total_bytes: u64,
        initial_data: &[u8],
    ) {
        let is_live = self.is_live_stream();
        let sr = eng.sample_rate();
        let raw_sr = eng.raw_sample_rate().unwrap_or(sr);
        let ch = eng.channels();
        let bps = eng.bits_per_sample().unwrap_or(0);
        let codec_str = eng.codec();
        let container_str = eng.container_format();
        let is_lossless = eng.lossless();
        let sym_meta = eng.symphonia_meta().clone();

        let mut dur = if is_live {
            0
        } else {
            eng.duration_ms().unwrap_or(0) as i64
        };

        if !is_live && dur <= 0 {
            if let Ok(guard) = self.stream_session.read() {
                if let Some(ref session) = *guard {
                    let tail = session.tail_data();
                    if !tail.is_empty() {
                        if let Ok(b_guard) = self.boundary_info.read() {
                            if let Some(boundary) = *b_guard {
                                if let Some(d) = StreamClassifier::extract_tail_duration_ms(
                                    boundary.container,
                                    sr,
                                    &tail,
                                ) {
                                    dur = d;
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut sniffed_bitrate: Option<u32> = None;
        if !initial_data.is_empty() {
            if let Some((br, d)) =
                StreamClassifier::sniff_stream_info(initial_data, total_bytes as i64)
            {
                if br > 0 {
                    sniffed_bitrate = Some(br);
                }
                if !is_live && dur <= 0 && d > 0 {
                    dur = d;
                }
            }
        }

        let boundary = if !initial_data.is_empty() {
            StreamClassifier::detect_head_boundary(initial_data, total_bytes as i64).1
        } else {
            BoundaryInfo::new()
        };

        let mut parsed_mp4_anchors: Option<Vec<(u64, i64)>> = None;
        let mut parsed_flac_anchors: Option<Vec<(u64, i64)>> = None;
        let mut parsed_mkv_anchors: Option<Vec<(u64, i64)>> = None;
        let tail_snapshot = if !is_live && is_stream {
            self.stream_session
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.tail_data()))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if !is_live && is_stream {
            let mut mp4_res = if !initial_data.is_empty() {
                ByteTimeMap::extract_mp4_anchors(initial_data)
            } else {
                None
            };
            if mp4_res.is_none() && !tail_snapshot.is_empty() {
                mp4_res = ByteTimeMap::extract_mp4_anchors(&tail_snapshot);
            }
            if let Some((mp4_dur_ms, anchors)) = mp4_res {
                if dur <= 0 && mp4_dur_ms > 0 {
                    dur = mp4_dur_ms;
                }
                parsed_mp4_anchors = Some(anchors);
            } else if !initial_data.is_empty() {
                let head_audio_start = if let Ok(guard) = self.stream_session.read() {
                    guard
                        .as_ref()
                        .map(|s| s.audio_start_offset())
                        .unwrap_or_else(|| boundary.audio_start.max(0) as u64)
                } else {
                    boundary.audio_start.max(0) as u64
                };
                if let Some((flac_dur_ms, anchors)) =
                    ByteTimeMap::extract_flac_anchors(initial_data, head_audio_start)
                {
                    if dur <= 0 && flac_dur_ms > 0 {
                        dur = flac_dur_ms;
                    }
                    parsed_flac_anchors = Some(anchors);
                } else if let Some(mkv_cues) =
                    ByteTimeMap::extract_mkv_anchors(initial_data, &tail_snapshot)
                {
                    parsed_mkv_anchors = Some(mkv_cues);
                }
            }
        }

        // Compute audio payload size (excluding huge ID3v2/FLAC cover art headers) for accurate bitrate
        let (session_audio_start, session_audio_end) = if let Ok(guard) = self.stream_session.read()
        {
            if let Some(ref session) = *guard {
                let s = session.audio_start_offset();
                let e = session
                    .audio_end_offset()
                    .filter(|&end| end > s && (total_bytes == 0 || end <= total_bytes))
                    .unwrap_or(total_bytes);
                (s, e)
            } else {
                let s = boundary.audio_start.max(0) as u64;
                let e = if boundary.audio_end > 0 && (boundary.audio_end as u64) <= total_bytes {
                    boundary.audio_end as u64
                } else {
                    total_bytes
                };
                (s, e)
            }
        } else {
            let s = boundary.audio_start.max(0) as u64;
            let e = if boundary.audio_end > 0 && (boundary.audio_end as u64) <= total_bytes {
                boundary.audio_end as u64
            } else {
                total_bytes
            };
            (s, e)
        };
        let audio_payload_bytes = if total_bytes > 0 {
            if session_audio_end > session_audio_start {
                session_audio_end - session_audio_start
            } else {
                total_bytes
            }
        } else {
            0
        };

        let icy_br_bps = self
            .icy_metadata
            .read()
            .ok()
            .and_then(|g| g.as_ref().and_then(|m| m.bitrate_kbps.map(|kb| kb * 1000)));

        let bitrate = if codec_str == "PCM" && sr > 0 && ch > 0 && bps > 0 {
            sr * ch * bps
        } else if codec_str == "DSD" && raw_sr > 0 && ch > 0 {
            raw_sr * ch
        } else if dur > 0 && audio_payload_bytes > 0 {
            ((audio_payload_bytes * 8000) / dur as u64) as u32
        } else if let Some(br) = icy_br_bps.or(sniffed_bitrate) {
            br
        } else if sr > 0 && ch > 0 {
            sr * ch * bps.max(16)
        } else {
            0
        };

        let br_mode = StreamClassifier::detect_bitrate_mode(
            initial_data,
            boundary.container,
            codec_str,
            is_lossless,
        );
        let br_mode_code = match br_mode {
            crate::api::types::RustBitrateMode::Unknown => 0,
            crate::api::types::RustBitrateMode::Cbr => 1,
            crate::api::types::RustBitrateMode::Vbr => 2,
        };

        {
            if let Ok(mut fmt_guard) = self.format.write() {
                *fmt_guard = boundary
                    .container
                    .hint_extension()
                    .map(|s| s.to_string())
                    .or_else(|| {
                        if !container_str.is_empty() && container_str != "Unknown" {
                            Some(container_str.to_ascii_lowercase())
                        } else if !codec_str.is_empty() && codec_str != "Unknown" {
                            Some(codec_str.to_ascii_lowercase())
                        } else {
                            None
                        }
                    });
            }
            if let Ok(mut c_guard) = self.codec.write() {
                *c_guard = codec_str.to_string();
            }
            if let Ok(mut cf_guard) = self.container_format.write() {
                *cf_guard = container_str.to_string();
            }
            if let Ok(mut sm_guard) = self.symphonia_meta.write() {
                *sm_guard = sym_meta;
            }
            if let Ok(mut cm_guard) = self.cached_metadata.lock() {
                *cm_guard = None;
            }

            let parsed_ape_anchors = if !is_live && is_stream {
                eng.ape_frame_anchors()
            } else {
                None
            };
            let parsed_mp3_xing_anchors = if !is_live
                && is_stream
                && container_str == "MP3"
                && !initial_data.is_empty()
                && parsed_mp4_anchors.is_none()
                && parsed_flac_anchors.is_none()
                && parsed_ape_anchors.is_none()
            {
                ByteTimeMap::extract_mp3_xing_anchors(
                    initial_data,
                    session_audio_start,
                    session_audio_end,
                    dur,
                )
            } else {
                None
            };

            let mut eng_lock = lock_unpoisoned(&self.engine);
            *eng_lock = Some(eng);
            self.engine_loaded.store(true, Ordering::Release);
            self.sample_rate.store(sr, Ordering::SeqCst);
            self.raw_sample_rate.store(raw_sr, Ordering::SeqCst);
            self.channels.store(ch, Ordering::SeqCst);
            self.bits_per_sample.store(bps, Ordering::SeqCst);
            self.lossless.store(is_lossless, Ordering::SeqCst);
            self.bitrate_mode.store(br_mode_code, Ordering::SeqCst);
            self.file_size.store(total_bytes, Ordering::SeqCst);
            self.duration_ms.store(dur, Ordering::SeqCst);
            self.bitrate.store(bitrate, Ordering::SeqCst);
            self.is_stream.store(is_stream, Ordering::SeqCst);
            self.at_live_edge.store(is_live, Ordering::SeqCst);
            if let Ok(guard) = self.stream_session.read() {
                if let Some(ref session) = *guard {
                    let cur_rate = f32::from_bits(self.rate.load(Ordering::Relaxed));
                    session.configure_stream_timing(bitrate, dur, cur_rate);
                    if !is_live {
                        session.configure_byte_time_map(
                            session_audio_start,
                            session_audio_end,
                            dur,
                        );
                        session.set_has_native_flac_seektable(parsed_flac_anchors.is_some());
                        if let Some(pts) = parsed_ape_anchors {
                            if let Some(&(first_b, _)) = pts.first() {
                                session.refine_byte_time_audio_start(first_b);
                            }
                            session.set_byte_time_anchors(pts.clone());
                            session.set_buffered_boundary_kind(BufferedBoundaryKind::ExactFrames(pts));
                        } else if let Some(pts) = parsed_mp4_anchors {
                            session.set_byte_time_anchors(pts);
                            session.set_buffered_boundary_kind(BufferedBoundaryKind::None);
                        } else if let Some(pts) = parsed_flac_anchors {
                            session.set_byte_time_anchors(pts);
                            if let Some((flac_sr, min_bs, max_bs)) =
                                ByteTimeMap::parse_flac_stream_info(initial_data)
                            {
                                session.set_buffered_boundary_kind(BufferedBoundaryKind::Flac {
                                    sample_rate: flac_sr,
                                    min_bs,
                                    max_bs,
                                });
                            }
                        } else if let Some(pts) = parsed_mp3_xing_anchors {
                            session.set_byte_time_anchors(pts);
                            session.set_buffered_boundary_kind(BufferedBoundaryKind::Mp3Xing);
                        } else {
                            let mkv_info = ByteTimeMap::parse_mkv_stream_info(initial_data);
                            if let Some((_, _, Some(first_cluster))) = mkv_info {
                                session.refine_byte_time_audio_start(first_cluster);
                            }
                            if let Some(pts) = parsed_mkv_anchors {
                                session.set_byte_time_anchors(pts);
                            }

                            let ogg_info = ByteTimeMap::parse_ogg_stream_info(initial_data);
                            let flac_info = if ogg_info.is_none() && mkv_info.is_none() {
                                ByteTimeMap::parse_flac_stream_info(initial_data)
                            } else {
                                None
                            };
                            let wavpack_first = if ogg_info.is_none()
                                && flac_info.is_none()
                                && container_str == "WavPack"
                            {
                                ByteTimeMap::parse_wavpack_first_block_offset(initial_data)
                            } else {
                                None
                            };

                            if let Some((serial, ogg_sr, pre_skip)) = ogg_info {
                                if let Some(first_pg) = ByteTimeMap::parse_ogg_first_audio_page(
                                    initial_data,
                                    0,
                                    serial,
                                    pre_skip,
                                ) {
                                    session.refine_byte_time_audio_start(first_pg);
                                }
                                session.set_buffered_boundary_kind(BufferedBoundaryKind::Ogg {
                                    serial,
                                    sample_rate: ogg_sr,
                                    pre_skip,
                                });
                            } else if let Some((flac_sr, min_bs, max_bs)) = flac_info {
                                if let Some(first_frame) =
                                    ByteTimeMap::parse_flac_first_frame_offset(initial_data)
                                {
                                    session.refine_byte_time_audio_start(first_frame);
                                    session.record_flac_seek_points(&[(first_frame, 0)]);
                                }
                                session.set_buffered_boundary_kind(BufferedBoundaryKind::Flac {
                                    sample_rate: flac_sr,
                                    min_bs,
                                    max_bs,
                                });
                            } else if let Some((_, scale_ns, _)) = mkv_info {
                                session.set_buffered_boundary_kind(BufferedBoundaryKind::Mkv {
                                    timecode_scale_ns: scale_ns,
                                });
                            } else if let Some(wv_off) = wavpack_first {
                                session.refine_byte_time_audio_start(wv_off);
                                if sr > 0 {
                                    session.set_buffered_boundary_kind(
                                        BufferedBoundaryKind::WavPack { sample_rate: sr },
                                    );
                                }
                            } else {
                                session.set_buffered_boundary_kind(BufferedBoundaryKind::None);
                            }
                        }
                    }
                }
            }
            self.decoder_eof.store(false, Ordering::SeqCst);
            self.position_ms.store(0, Ordering::SeqCst);
            self.position_frames.store(0, Ordering::SeqCst);
            self.flush_generation.fetch_add(1, Ordering::SeqCst);
        }
        self.ensure_playback_pipeline_started();
        self.acknowledge_renderer_flush();

        self.send_dsp_command(DspCommand::SetSampleRate(
            self.device_sample_rate.load(Ordering::Relaxed),
        ));

        self.state.store(STATE_STOPPED, Ordering::Relaxed);
        crate::map_log!(
            3,
            "[DECK] deck_id={} engine ready: codec={}, container={}, sr={}Hz, ch={}, dur={}ms, bitrate={}bps, is_live={}",
            self.deck_id,
            codec_str,
            container_str,
            sr,
            ch,
            dur,
            bitrate,
            is_live
        );
        self.telemetry
            .post_event(EventType::Duration, MapEventData { duration_ms: dur });
        self.telemetry
            .post_event(EventType::Bitrate, MapEventData { bitrate });
        let mut br = MiniaudioBufferedRange::default();
        if self.get_buffered_range(&mut br) == MAP_SUCCESS {
            self.telemetry.post_event(
                EventType::BufferedRange,
                MapEventData {
                    buffered_range: crate::sync::telemetry::BufferedRange {
                        start_ms: br.start_ms,
                        end_ms: br.end_ms,
                        is_buffering: br.is_buffering,
                    },
                },
            );
        }
        self.telemetry.post_event(
            EventType::State,
            MapEventData {
                state: STATE_STOPPED,
            },
        );

        let (_, cvar) = &*self.decoder_wake;
        cvar.notify_all();
    }

    /// Returns `true` if the active source is an unbounded live stream.
    pub fn is_live_stream(&self) -> bool {
        if self
            .stream_session
            .read()
            .map(|g| g.as_ref().map(|s| s.is_live()).unwrap_or(false))
            .unwrap_or(false)
        {
            return true;
        }
        self.is_stream.load(Ordering::Acquire) && self.duration_ms.load(Ordering::Acquire) <= 0
    }

    /// Encodes `position_ms` with a monotonic 24-bit generation tag and posts it to `seek_packed`.
    #[inline]
    fn enqueue_seek(&self, position_ms: i64) -> u64 {
        let clamped = (position_ms.max(0) as u64) & 0xFF_FFFF_FFFF;
        let mut gen = self.seek_counter.fetch_add(1, Ordering::AcqRel) & 0xFF_FFFF;
        if gen == 0 {
            gen = (self.seek_counter.fetch_add(1, Ordering::AcqRel) & 0xFF_FFFF).max(1);
        }
        let packed = (gen << 40) | clamped;
        self.seek_packed.store(packed, Ordering::SeqCst);
        self.seek_request_ms.store(gen as i64, Ordering::SeqCst);
        gen
    }

    /// Clears any queued seek request without waking the decoder.
    #[inline]
    fn clear_pending_seek(&self) {
        self.seek_packed.store(0, Ordering::Release);
        self.seek_request_ms.store(-1, Ordering::Release);
    }

    /// Spins briefly until [`DecoderWorker::try_drain_pending`] exits its `rtrb` write critical section.
    #[inline]
    fn wait_rtrb_push_idle(&self) {
        let mut spins = 0u32;
        while self.in_rtrb_push.load(Ordering::SeqCst) && spins < 4096 {
            std::hint::spin_loop();
            spins += 1;
        }
    }

    /// Completes playback immediately at `dur` ms when a seek targets at or past track duration.
    fn complete_at_duration(&mut self, dur: i64) {
        self.seek_epoch.fetch_add(1, Ordering::AcqRel);
        self.decoder_eof.store(true, Ordering::Relaxed);
        self.track_exhausted.store(true, Ordering::Release);
        self.position_ms.store(dur, Ordering::Relaxed);
        let dev_sr = self.device_sample_rate.load(Ordering::Relaxed).max(8000) as i64;
        self.position_frames.store(
            if dev_sr > 0 {
                (dur * dev_sr * 1024) / 1000
            } else {
                0
            },
            Ordering::Relaxed,
        );
        self.clear_pending_seek();
        let gen = (self.seek_counter.fetch_add(1, Ordering::AcqRel) & 0xFF_FFFF).max(1);
        if let Ok(sess_guard) = self.stream_session.read() {
            if let Some(ref session) = *sess_guard {
                session.publish_seek_gen(gen);
            }
        }
        self.flush_generation.fetch_add(1, Ordering::SeqCst);
        self.wait_rtrb_push_idle();
        self.acknowledge_renderer_flush();

        self.telemetry
            .post_event(EventType::Position, MapEventData { position_ms: dur });
    }

    /// Dispatches a seek to `position_ms` onto [`DecoderWorker`], flushing the renderer ring buffer.
    fn dispatch_seek_to_decoder(&mut self, position_ms: i64) {
        self.seek_epoch.fetch_add(1, Ordering::AcqRel);
        let dur = self.duration_ms.load(Ordering::Relaxed);
        if dur > 0 && position_ms >= dur {
            self.complete_at_duration(dur);
            return;
        }

        // Claim `seek_request_ms` first to block `try_drain_pending` / `AudioRenderer` and
        // supersede any prior seek, bump `flush_generation` before publishing `seek_packed` so
        // `DecoderWorker` never primes post-seek PCM before the ring flush is recorded.
        let clamped = (position_ms.max(0) as u64) & 0xFF_FFFF_FFFF;
        let mut gen = self.seek_counter.fetch_add(1, Ordering::AcqRel) & 0xFF_FFFF;
        if gen == 0 {
            gen = (self.seek_counter.fetch_add(1, Ordering::AcqRel) & 0xFF_FFFF).max(1);
        }
        let packed = (gen << 40) | clamped;
        self.seek_request_ms.store(gen as i64, Ordering::SeqCst);
        if let Ok(sess_guard) = self.stream_session.read() {
            if let Some(ref session) = *sess_guard {
                session.publish_seek_gen(gen);
            }
        }
        self.wait_rtrb_push_idle();
        self.decoder_eof.store(false, Ordering::Relaxed);
        self.track_exhausted.store(false, Ordering::Release);
        self.flush_generation.fetch_add(1, Ordering::SeqCst);
        self.acknowledge_renderer_flush();
        self.seek_packed.store(packed, Ordering::SeqCst);

        self.position_ms.store(position_ms, Ordering::Relaxed);
        let dev_sr = self.device_sample_rate.load(Ordering::Relaxed).max(8000) as i64;
        self.position_frames.store(
            if dev_sr > 0 {
                (position_ms * dev_sr * 1024) / 1000
            } else {
                0
            },
            Ordering::Relaxed,
        );
        self.telemetry
            .post_event(EventType::Position, MapEventData { position_ms });

        let (lock, cvar) = &*self.decoder_wake;
        let mut woke = lock_unpoisoned(lock);
        *woke = true;
        drop(woke);
        cvar.notify_all();
    }

    /// Writes the current buffered playback range `[start_ms, end_ms]` and `is_buffering`
    /// flag into `out_range`, returning `MAP_SUCCESS`.
    pub fn get_buffered_range(&self, out_range: &mut MiniaudioBufferedRange) -> i32 {
        let duration = self.duration_ms.load(Ordering::Relaxed);
        if self.is_stream.load(Ordering::Relaxed) {
            if let Some(ref session) = *read_unpoisoned(&self.stream_session) {
                let (start_ms, end_ms) = session.mapped_buffered_range(duration);
                out_range.start_ms = start_ms;
                out_range.end_ms = end_ms;
                out_range.is_buffering =
                    self.is_buffering.load(Ordering::Relaxed) as i32;
                return MAP_SUCCESS;
            }
        }
        out_range.start_ms = 0;
        out_range.end_ms = duration.max(0);
        out_range.is_buffering = 0;
        MAP_SUCCESS
    }

    /// Returns the monotonic metadata version counter from the active [`StreamSession`], or `0`.
    pub fn get_meta_bytes_version(&self) -> u32 {
        if let Some(ref session) = *read_unpoisoned(&self.stream_session) {
            session.meta_version()
        } else {
            0
        }
    }

    /// Returns a zero-cost snapshot of the current track's [`crate::api::types::RustAudioInfo`].
    pub fn get_audio_info(&self) -> crate::api::types::RustAudioInfo {
        let dur_ms = self.duration_ms.load(Ordering::Relaxed);
        let sr = self.sample_rate.load(Ordering::Relaxed);
        let raw_sr = self.raw_sample_rate.load(Ordering::Relaxed);
        let ch = self.channels.load(Ordering::Relaxed);
        let bps = self.bits_per_sample.load(Ordering::Relaxed);
        let br = self.bitrate.load(Ordering::Relaxed);
        let lossless = self.lossless.load(Ordering::Relaxed);
        let br_mode_code = self.bitrate_mode.load(Ordering::Relaxed);
        let fsize = self.file_size.load(Ordering::Relaxed);

        let bitrate_mode = match br_mode_code {
            1 => crate::api::types::RustBitrateMode::Cbr,
            2 => crate::api::types::RustBitrateMode::Vbr,
            _ => crate::api::types::RustBitrateMode::Unknown,
        };

        let format = self.format.read().ok().and_then(|g| g.clone());
        let codec = self
            .codec
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_else(|| String::from("Unknown"));
        let container_format = self
            .container_format
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_else(|| String::from("Unknown"));

        crate::api::types::RustAudioInfo {
            duration_ms: if dur_ms > 0 { Some(dur_ms) } else { None },
            sample_rate: sr,
            raw_sample_rate: if raw_sr > 0 { Some(raw_sr) } else { None },
            channels: ch,
            bits_per_sample: if bps > 0 { Some(bps) } else { None },
            bitrate: br,
            format,
            codec,
            container_format,
            lossless,
            bitrate_mode,
            file_size: if fsize > 0 { Some(fsize) } else { None },
        }
    }

    /// Parses and caches the full [`crate::api::types::RustAudioMetadata`] for the currently opened source.
    ///
    /// Invoked only when `metadata` is explicitly requested (`analyzeAudio(metadata: true)` or
    /// `player.state.metadataEnabled == true`). Subsequent calls with the same `(flush_generation, meta_version)`
    /// return the cached clone in O(1).
    pub fn get_parsed_metadata(&self) -> Option<crate::api::types::RustAudioMetadata> {
        let cur_flush = self.flush_generation.load(Ordering::Acquire);
        let cur_meta_ver = self.get_meta_bytes_version();

        if let Ok(guard) = self.cached_metadata.lock() {
            if let Some((cached_flush, cached_ver, ref cached_meta)) = *guard {
                if cached_flush == cur_flush && cached_ver == cur_meta_ver {
                    return if cached_meta.bytes.is_empty() && !Self::has_any_parsed_fields(cached_meta) {
                        None
                    } else {
                        Some(cached_meta.clone())
                    };
                }
            }
        }

        let container_format = self
            .container_format
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let sym_meta = self.symphonia_meta.read().ok().map(|g| g.clone());
        let icy_meta = self.icy_metadata.read().ok().and_then(|g| g.clone());
        let meta_buf = self
            .stream_session
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.metadata.clone()))
            .unwrap_or_else(|| StreamBuffer::new_sparse(4096, None));

        let parsed = crate::metadata::UniversalMetadataExtractor::extract(
            &meta_buf,
            &container_format,
            sym_meta.as_ref(),
            icy_meta,
        );

        let is_non_empty = !parsed.bytes.is_empty() || Self::has_any_parsed_fields(&parsed);
        if !self.is_analysis {
            if let Ok(mut guard) = self.cached_metadata.lock() {
                *guard = Some((cur_flush, cur_meta_ver, parsed.clone()));
            }
        }

        if is_non_empty {
            Some(parsed)
        } else {
            None
        }
    }

    /// Returns `true` if `m` contains at least one populated tag, picture, chapter, or ICY field.
    fn has_any_parsed_fields(m: &crate::api::types::RustAudioMetadata) -> bool {
        m.title.is_some()
            || m.track_artist.is_some()
            || m.album.is_some()
            || m.album_artist.is_some()
            || m.year.is_some()
            || m.genre.is_some()
            || m.track_number.is_some()
            || m.disc_number.is_some()
            || m.lyrics.is_some()
            || m.comment.is_some()
            || m.bpm.is_some()
            || m.replay_gain_track_gain.is_some()
            || m.replay_gain_album_gain.is_some()
            || !m.pictures.is_empty()
            || !m.chapters.is_empty()
            || !m.custom_tags.is_empty()
            || !m.tag_formats.is_empty()
            || m.icy.is_some()
    }

    /// Transitions the deck into `STATE_PLAYING`, clearing aborts/EOF and waking `DecoderWorker`.
    pub fn play(&mut self) -> i32 {
        let cur = self.state.load(Ordering::Relaxed);
        crate::map_log!(3, "[DECK] deck_id={} play() (current_state={})", self.deck_id, cur);

        if let Ok(guard) = self.stream_session.read() {
            if let Some(ref session) = *guard {
                session.clear_abort();
            }
        }
        self.decoder_eof.store(false, Ordering::Relaxed);
        self.track_exhausted.store(false, Ordering::Release);

        self.state.store(STATE_PLAYING, Ordering::Release);
        self.telemetry
            .post_event(EventType::IsPlaying, MapEventData { is_playing: 1 });
        self.telemetry.post_event(
            EventType::State,
            MapEventData {
                state: STATE_PLAYING,
            },
        );

        let (lock, cvar) = &*self.decoder_wake;
        let _guard = lock_unpoisoned(lock);
        drop(_guard);
        cvar.notify_all();

        MAP_SUCCESS
    }

    /// Transitions the deck into `STATE_PAUSED` and notifies telemetry listeners.
    pub fn pause(&mut self) -> i32 {
        let cur = self.state.load(Ordering::Relaxed);
        crate::map_log!(3, "[DECK] deck_id={} pause() (current_state={})", self.deck_id, cur);

        self.state.store(STATE_PAUSED, Ordering::Release);
        self.telemetry
            .post_event(EventType::IsPlaying, MapEventData { is_playing: 0 });
        self.telemetry.post_event(
            EventType::State,
            MapEventData {
                state: STATE_PAUSED,
            },
        );

        let (lock, cvar) = &*self.decoder_wake;
        let _guard = lock_unpoisoned(lock);
        drop(_guard);
        cvar.notify_all();

        MAP_SUCCESS
    }

    /// Stops playback, aborts active stream/custom-source I/O, flushes the ring buffer, and resets position to `0`.
    pub fn stop(&mut self) -> i32 {
        crate::map_log!(3, "[DECK] deck_id={} stop()", self.deck_id);

        self.seek_epoch.fetch_add(1, Ordering::AcqRel);
        self.network_streamer_abort.store(true, Ordering::Release);
        self.decoder_eof.store(false, Ordering::Relaxed);
        self.is_buffering.store(false, Ordering::Release);
        self.track_exhausted.store(false, Ordering::Release);
        if let Ok(guard) = self.stream_session.read() {
            if let Some(ref session) = *guard {
                session.abort();
                if session.is_live() {
                    self.stream_reinit_needed.store(true, Ordering::Release);
                }
            }
        }
        if let Some(ref handle) = *read_unpoisoned(&self.custom_source_handle) {
            handle.abort();
        }
        self.flush_generation.fetch_add(1, Ordering::Release);
        self.acknowledge_renderer_flush();

        self.state.store(STATE_STOPPED, Ordering::Release);
        self.position_ms.store(0, Ordering::Relaxed);
        self.position_frames.store(0, Ordering::Relaxed);
        self.silence_saved_ms.store(0, Ordering::Relaxed);
        if !self.is_stream.load(Ordering::Relaxed) && self.engine_loaded.load(Ordering::Acquire) {
            self.enqueue_seek(0);
        } else {
            self.clear_pending_seek();
        }
        self.telemetry.post_event(
            EventType::SilenceSaved,
            MapEventData {
                silence_saved_ms: 0,
            },
        );
        self.telemetry
            .post_event(EventType::IsPlaying, MapEventData { is_playing: 0 });
        self.telemetry
            .post_event(EventType::IsBuffering, MapEventData { is_buffering: 0 });
        self.telemetry
            .post_event(EventType::Position, MapEventData { position_ms: 0 });
        self.telemetry.post_event(
            EventType::State,
            MapEventData {
                state: STATE_STOPPED,
            },
        );

        MAP_SUCCESS
    }

    /// Case 2 termination: track reached end, stopping streamer/buffer while keeping seek position.
    pub fn finish_at_end(&mut self) {
        crate::map_log!(3, "[DECK] deck_id={} finish_at_end()", self.deck_id);
        self.network_streamer_abort.store(true, Ordering::Release);
        if let Ok(guard) = self.stream_session.read() {
            if let Some(ref session) = *guard {
                session.abort();
            }
        }
        self.is_buffering.store(false, Ordering::Release);
        self.track_exhausted.store(true, Ordering::Release);
        self.state.store(STATE_STOPPED, Ordering::Release);

        self.telemetry
            .post_event(EventType::IsPlaying, MapEventData { is_playing: 0 });
        self.telemetry
            .post_event(EventType::IsBuffering, MapEventData { is_buffering: 0 });
        self.telemetry.post_event(
            EventType::State,
            MapEventData {
                state: STATE_STOPPED,
            },
        );
    }

    /// Seeks the deck to `position_ms` milliseconds (no-op on unbounded live streams).
    pub fn seek(&mut self, position_ms: i64) -> i32 {
        crate::map_log!(4, "[DECK] deck_id={} seek(position_ms={})", self.deck_id, position_ms);
        if self.is_live_stream() {
            return MAP_SUCCESS;
        }

        self.dispatch_seek_to_decoder(position_ms);
        MAP_SUCCESS
    }

    /// Sets the deck output `volume` multiplier (clamped to `>= 0.0`).
    pub fn set_volume(&mut self, volume: f32) -> i32 {
        let vol = volume.max(0.0);
        crate::map_log!(4, "[DECK] set_volume(volume={})", vol);
        self.volume.store(vol.to_bits(), Ordering::Relaxed);
        self.send_dsp_command(DspCommand::SetVolume(vol));
        self.telemetry
            .post_event(EventType::Volume, MapEventData { volume: vol });
        MAP_SUCCESS
    }

    /// Sets the playback speed `rate` multiplier; returns `MAP_ERROR_INVALID_ARGS` if non-finite or `<= 0.0`.
    pub fn set_rate(&mut self, rate: f32) -> i32 {
        if !rate.is_finite() || rate <= 0.0 {
            crate::map_log!(2, "[DECK] rejected invalid rate={}", rate);
            return MAP_ERROR_INVALID_ARGS;
        }
        crate::map_log!(4, "[DECK] set_rate(rate={})", rate);
        self.rate.store(rate.to_bits(), Ordering::Relaxed);
        if let Ok(guard) = self.stream_session.read() {
            if let Some(ref session) = *guard {
                session.set_playback_rate(rate);
            }
        }
        self.telemetry
            .post_event(EventType::Rate, MapEventData { rate });
        MAP_SUCCESS
    }

    /// Sets the playback `pitch` multiplier; returns `MAP_ERROR_INVALID_ARGS` if non-finite or `<= 0.0`.
    pub fn set_pitch(&mut self, pitch: f32) -> i32 {
        if !pitch.is_finite() || pitch <= 0.0 {
            crate::map_log!(2, "[DECK] rejected invalid pitch={}", pitch);
            return MAP_ERROR_INVALID_ARGS;
        }
        crate::map_log!(4, "[DECK] set_pitch(pitch={})", pitch);
        self.pitch.store(pitch.to_bits(), Ordering::Relaxed);
        self.telemetry
            .post_event(EventType::Pitch, MapEventData { pitch });
        MAP_SUCCESS
    }

    /// Updates the target hardware period size in `frames` and posts a `BufferSize` telemetry event.
    pub fn set_buffer_size(&mut self, frames: u32) -> i32 {
        crate::map_log!(4, "[DECK] set_buffer_size(frames={})", frames);
        self.period_size_in_frames.store(frames, Ordering::Relaxed);
        self.telemetry.post_event(
            EventType::BufferSize,
            MapEventData {
                buffer_size: frames,
            },
        );
        MAP_SUCCESS
    }

    /// Configures whether playback pauses automatically on device change (`enabled != 0`).
    pub fn set_pause_on_device_change(&mut self, enabled: i32) -> i32 {
        crate::map_log!(4, "[DECK] set_pause_on_device_change(enabled={})", enabled != 0);
        self.pause_on_device_change
            .store(enabled != 0, Ordering::Relaxed);
        MAP_SUCCESS
    }

    /// Applies full graphic equalizer `params` to the deck and emits an `Equalizer` telemetry event.
    pub fn set_equalizer(&mut self, params: &EqualizerParams) -> i32 {
        crate::map_log!(4, "[DECK] set_equalizer updated");
        self.eq_params = *params;
        self.send_dsp_command(DspCommand::SetEqualizerParams(*params));
        self.telemetry
            .post_event(EventType::Equalizer, MapEventData { equalizer: *params });
        MAP_SUCCESS
    }

    /// Updates a single equalizer `band` gain to `gain_db`.
    pub fn set_equalizer_band(&mut self, band: u32, gain_db: f32) -> i32 {
        crate::map_log!(4, "[DECK] set_equalizer_band(band={}, gain_db={})", band, gain_db);
        self.eq_params.set_band(band as usize, gain_db);
        self.send_dsp_command(DspCommand::SetEqualizerBand {
            band: band as usize,
            gain_db,
        });
        MAP_SUCCESS
    }

    /// Enables ReplayGain normalization with `gain_db`, `peak`, and `prevent_clipping` flag.
    pub fn set_replay_gain(&mut self, gain_db: f32, peak: f32, prevent_clipping: i32) -> i32 {
        crate::map_log!(
            4,
            "[DECK] set_replay_gain(gain_db={}, peak={}, prevent_clipping={})",
            gain_db,
            peak,
            prevent_clipping != 0
        );
        let rg = ReplayGainConfig {
            gain_db,
            peak,
            prevent_clipping,
            enabled: 1,
        };
        self.replay_gain = rg;
        self.send_dsp_command(DspCommand::SetReplayGain(rg));
        self.telemetry
            .post_event(EventType::ReplayGain, MapEventData { replay_gain: rg });
        MAP_SUCCESS
    }

    /// Updates this deck's cached ReplayGain config `rg` and pushes it to the RT renderer
    /// without mutating telemetry or neighboring decks.
    pub fn apply_replay_gain_config_silent(&mut self, rg: ReplayGainConfig) {
        if self.replay_gain != rg {
            self.replay_gain = rg;
            self.send_dsp_command(DspCommand::SetReplayGain(rg));
        }
    }

    /// Records the queue `item` identity and per-track ReplayGain metadata loaded on this deck.
    #[inline]
    pub fn set_queue_item_assignment(&mut self, item: &AudioSourceCore) {
        self.queue_item_id = Some(item.id);
        self.track_replay_gain = (item.replay_gain_db, item.replay_peak);
    }

    /// Clears the loaded queue item association and disables per-deck ReplayGain.
    #[inline]
    pub fn clear_queue_item_assignment(&mut self) {
        self.queue_item_id = None;
        self.track_replay_gain = (None, None);
        self.apply_replay_gain_config_silent(ReplayGainConfig::default());
    }

    /// Sets the equalizer `preamp_db` gain in decibels.
    pub fn set_preamp(&mut self, preamp_db: f32) -> i32 {
        crate::map_log!(4, "[DECK] set_preamp(preamp_db={})", preamp_db);
        self.preamp_db.store(preamp_db.to_bits(), Ordering::Relaxed);
        self.send_dsp_command(DspCommand::SetPreamp(preamp_db));
        self.telemetry
            .post_event(EventType::Preamp, MapEventData { preamp_db });
        MAP_SUCCESS
    }

    /// Sets the stereo balance `pan` position (`-1.0` left to `+1.0` right).
    pub fn set_balance(&mut self, pan: f32) -> i32 {
        crate::map_log!(4, "[DECK] set_balance(pan={})", pan);
        self.balance.store(pan.to_bits(), Ordering::Relaxed);
        self.send_dsp_command(DspCommand::SetBalance(pan));
        self.telemetry
            .post_event(EventType::Balance, MapEventData { balance: pan });
        MAP_SUCCESS
    }

    /// Enables or disables stereo-to-mono downmix (`enabled != 0`).
    pub fn set_mono(&mut self, enabled: i32) -> i32 {
        crate::map_log!(4, "[DECK] set_mono(enabled={})", enabled != 0);
        let mono = enabled != 0;
        self.mono_enabled.store(mono, Ordering::Relaxed);
        self.send_dsp_command(DspCommand::SetMono(mono));
        self.telemetry.post_event(
            EventType::Mono,
            MapEventData {
                mono_enabled: enabled,
            },
        );
        MAP_SUCCESS
    }

    /// Configures headphone crossfeed DSP with `config`.
    pub fn set_crossfeed(&mut self, config: CrossfeedConfig) -> i32 {
        crate::map_log!(
            4,
            "[DECK] set_crossfeed(enabled={}, cutoff={}, feed={})",
            config.enabled,
            config.cutoff_hz,
            config.feed_db
        );
        self.crossfeed_config = config;
        self.send_dsp_command(DspCommand::SetCrossfeed(config));
        self.telemetry.post_event(
            EventType::Crossfeed,
            MapEventData {
                crossfeed: config,
            },
        );
        MAP_SUCCESS
    }

    /// Enables or disables stereo 3D widening spatializer (`enabled != 0`) with `width`.
    pub fn set_spatializer(&mut self, enabled: i32, width: f32) -> i32 {
        crate::map_log!(4, "[DECK] set_spatializer(enabled={}, width={})", enabled != 0, width);
        let en = enabled != 0;
        self.spatializer_enabled.store(en, Ordering::Relaxed);
        self.spatializer_width
            .store(width.to_bits(), Ordering::Relaxed);
        self.send_dsp_command(DspCommand::SetSpatializer { enabled: en, width });
        self.telemetry.post_event(
            EventType::Spatializer,
            MapEventData {
                spatializer: SpatializerData { enabled, width },
            },
        );
        MAP_SUCCESS
    }

    /// Configures Freeverb algorithmic reverb (`enabled != 0`, `room_size`, `damping`, `width`, `wet`, `dry`).
    pub fn set_reverb(
        &mut self,
        enabled: i32,
        room_size: f32,
        damping: f32,
        width: f32,
        wet: f32,
        dry: f32,
    ) -> i32 {
        crate::map_log!(
            4,
            "[DECK] set_reverb(enabled={}, room_size={}, damping={}, width={}, wet={}, dry={})",
            enabled != 0,
            room_size,
            damping,
            width,
            wet,
            dry
        );
        let rev = ReverbConfig {
            enabled,
            room_size,
            damping,
            width,
            wet,
            dry,
        };
        self.reverb_config = rev;
        self.send_dsp_command(DspCommand::SetReverb(rev));
        self.telemetry
            .post_event(EventType::Reverb, MapEventData { reverb: rev });
        MAP_SUCCESS
    }

    /// Enables or disables the deck soft brickwall limiter (`enabled != 0`).
    pub fn set_limiter(&mut self, enabled: i32) -> i32 {
        crate::map_log!(4, "[DECK] set_limiter(enabled={})", enabled != 0);
        let en = enabled != 0;
        self.limiter_enabled.store(en, Ordering::Relaxed);
        self.send_dsp_command(DspCommand::SetLimiter(en));
        self.telemetry.post_event(
            EventType::Limiter,
            MapEventData {
                limiter_enabled: enabled,
            },
        );
        MAP_SUCCESS
    }

    /// Updates dynamic silence detection/trimming `config` via wait-free seqlock.
    pub fn set_silence_config(&mut self, config: &SilenceConfig) -> i32 {
        crate::map_log!(
            4,
            "[DECK] set_silence_config(mode={:?}, threshold_db={})",
            config.mode,
            config.threshold_db
        );
        self.silence_config.write(|s| *s = *config);
        self.telemetry.post_event(
            EventType::SilenceConfig,
            MapEventData {
                silence_config: *config,
            },
        );
        MAP_SUCCESS
    }

    /// Enables or disables per-deck FFT visualizer computation (`enabled != 0`).
    pub fn set_visualizer_enabled(&mut self, enabled: i32) -> i32 {
        let en = enabled != 0;
        crate::map_log!(4, "[DECK] set_visualizer_enabled(enabled={})", en);
        self.visualizer_enabled.store(en, Ordering::Relaxed);
        self.send_dsp_command(DspCommand::SetVisualizerEnabled(en));
        if !en {
            let zero_vis = VisualizerData::default();
            self.visualizer_seqlock.write(|v| *v = zero_vis);
            self.telemetry.post_event(
                EventType::Visualizer,
                MapEventData {
                    visualizer: zero_vis,
                },
            );
        }
        self.telemetry.post_event(
            EventType::VisualizerEnabled,
            MapEventData {
                visualizer_enabled: enabled,
            },
        );
        MAP_SUCCESS
    }

    /// Copies the latest wait-free [`VisualizerData`] snapshot into `out`.
    pub fn get_visualizer_data(&self, out: &mut VisualizerData) -> i32 {
        *out = self.visualizer_seqlock.read();
        MAP_SUCCESS
    }

    /// Acknowledges any pending ring-buffer flush on `renderer` from the control thread when stopped/seeking.
    #[inline]
    fn acknowledge_renderer_flush(&mut self) {
        if let Some(ref mut renderer) = self.renderer {
            renderer.acknowledge_flush_if_needed();
        }
    }

    /// Returns the number of decoded PCM frames currently buffered in `AudioRenderer`.
    #[inline]
    pub fn buffered_audio_frames(&self) -> usize {
        let ch = (self.device_channels.load(Ordering::Relaxed) as usize).clamp(1, 8);
        let samples = self
            .renderer
            .as_ref()
            .map(|r| r.consumer.samples_available())
            .unwrap_or(0);
        samples / ch
    }

    /// Waits briefly (up to `max_wait`, or until `cancel` triggers) until the background
    /// `DecoderWorker` populates an initial PCM cushion of `min_frames` (or reaches EOF),
    /// avoiding cold-start dropouts when `play()` commits.
    pub fn wait_for_initial_pcm(
        &self,
        min_frames: usize,
        max_wait: std::time::Duration,
        cancel: Option<&CancelToken>,
    ) {
        if self
            .state
            .compare_exchange(
                STATE_STOPPED,
                STATE_PAUSED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            let (lock, cvar) = &*self.decoder_wake;
            let _guard = lock_unpoisoned(lock);
            drop(_guard);
            cvar.notify_all();
        }
        let deadline = MonotonicInstant::now() + max_wait;
        while self.buffered_audio_frames() < min_frames {
            if self.decoder_eof.load(Ordering::Acquire)
                || self.track_exhausted.load(Ordering::Acquire)
                || cancel.is_some_and(|c| c.is_cancelled())
                || MonotonicInstant::now() >= deadline
            {
                break;
            }
            crate::sync::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Real-time audio callback entry point rendering `frame_count` interleaved PCM frames into
    /// `output_frames`. Lock-free and allocation-free.
    #[inline]
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn render_pcm(&mut self, output_frames: *mut f32, frame_count: usize) {
        if !output_frames.is_null() && frame_count > 0 {
            if let Some(ref mut renderer) = self.renderer {
                renderer.render_pcm(output_frames, frame_count);
            } else {
                let ch = (self.device_channels.load(Ordering::Relaxed) as usize).clamp(1, 16);
                // Safety: caller guarantees `output_frames` points to at least `frame_count * ch` floats.
                unsafe {
                    std::slice::from_raw_parts_mut(output_frames, frame_count * ch).fill(0.0);
                }
            }
        }
    }

    /// Stops playback, aborts active I/O, joins the background decoder worker thread, and drops the renderer.
    pub fn destroy(&mut self) {
        crate::map_log!(3, "[DECK] destroying deck_id={}", self.deck_id);
        let _ = self.stop();
        self.network_streamer_abort.store(true, Ordering::Release);
        if let Ok(guard) = self.stream_session.read() {
            if let Some(ref session) = *guard {
                session.set_probe_fetcher(None);
                session.abort();
            }
        }
        if let Some(ref handle) = *read_unpoisoned(&self.custom_source_handle) {
            handle.abort();
        }
        self.telemetry.stop();
        self.decoder_running.store(false, Ordering::Release);
        {
            let (lock, cvar) = &*self.decoder_wake;
            let mut woke = lock_unpoisoned(lock);
            *woke = true;
            drop(woke);
            cvar.notify_all();
        }

        let decoder_joined = self
            .decoder_thread
            .take()
            .map(|handle| handle.join().is_ok())
            .unwrap_or(true);

        if let Ok(mut guard) = self.stream_session.write() {
            if let Some(ref session) = *guard {
                session.set_probe_fetcher(None);
            }
            *guard = None;
        }
        if decoder_joined {
            if let Ok(mut guard) = self.engine.lock() {
                *guard = None;
            }
        } else if let Ok(mut guard) = self.engine.try_lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.cached_metadata.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.reopen_local_fn.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.symphonia_meta.write() {
            *guard = crate::metadata::SymphoniaExtractedMeta::default();
        }
        if let Ok(mut guard) = self.icy_metadata.write() {
            *guard = None;
        }
        if let Ok(mut guard) = self.boundary_info.write() {
            *guard = None;
        }
        *write_unpoisoned(&self.custom_source_handle) = None;
        if let Ok(mut guard) = self.audio_producer.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.cmd_producer.lock() {
            *guard = None;
        }
        self.renderer = None;
    }
}

impl Drop for StreamingDeck {
    fn drop(&mut self) {
        self.destroy();
    }
}

// =========================================================================
// Dual Source Pipeline (CurrentSlot / StandbySlot) and Queue Management
// =========================================================================

/// Core queued track item representation held in the dual-deck playlist.
#[derive(Debug, Clone, Default)]
pub struct AudioSourceCore {
    /// Unique track identifier.
    pub id: i64,
    /// URI or filesystem path string.
    pub source: String,
    /// Optional HTTP headers for network streaming.
    pub headers: Option<Vec<crate::api::types::RustHttpHeader>>,
    /// Optional in-memory raw audio bytes.
    pub data_bytes: Option<Vec<u8>>,
    /// Track-specific ReplayGain adjustment in dB.
    pub replay_gain_db: Option<f32>,
    /// Track-specific true peak amplitude.
    pub replay_peak: Option<f32>,
    /// Whether Rust must request source resolution from Dart before opening.
    pub resolve_in_dart: bool,
}

/// Resolves an effective [`ReplayGainConfig`] from global policy (`mode`, `default_gain`)
/// and optional per-track ReplayGain parts (`item_gain_db`, `item_peak`).
pub fn resolve_replay_gain_parts(
    mode: u32,
    default_gain: (f32, f32),
    item_gain_db: Option<f32>,
    item_peak: Option<f32>,
) -> ReplayGainConfig {
    match mode {
        0 => ReplayGainConfig {
            gain_db: 0.0,
            peak: 1.0,
            prevent_clipping: 1,
            enabled: 0,
        },
        2 => ReplayGainConfig {
            gain_db: default_gain.0,
            peak: default_gain.1,
            prevent_clipping: 1,
            enabled: 1,
        },
        _ => {
            if let Some(gain_db) = item_gain_db {
                return ReplayGainConfig {
                    gain_db,
                    peak: item_peak.unwrap_or(1.0),
                    prevent_clipping: 1,
                    enabled: 1,
                };
            }
            ReplayGainConfig {
                gain_db: default_gain.0,
                peak: default_gain.1,
                prevent_clipping: 1,
                enabled: if default_gain.0 != 0.0 { 1 } else { 0 },
            }
        }
    }
}

/// Resolves an effective [`ReplayGainConfig`] from global `mode` and `default_gain` for an
/// optional queued `item`.
#[inline]
pub fn resolve_replay_gain(
    mode: u32,
    default_gain: (f32, f32),
    item: Option<&AudioSourceCore>,
) -> ReplayGainConfig {
    match item {
        Some(it) => {
            resolve_replay_gain_parts(mode, default_gain, it.replay_gain_db, it.replay_peak)
        }
        None => resolve_replay_gain_parts(mode, default_gain, None, None),
    }
}

/// Lock-free atomic tracker coordinating smooth crossfade transitions between Deck A and Deck B.
#[repr(C)]
pub struct CrossfadeAtomic {
    /// Internal queue transition state (Idle, AutoCrossfade, ManualCrossfade).
    pub transition: AtomicI32,
    /// Deck ID fading out (0: A, 1: B).
    pub from_deck: AtomicI32,
    /// Deck ID fading in (0: A, 1: B).
    pub to_deck: AtomicI32,
    /// Progress counter in audio frames rendered during this crossfade.
    pub current_frame: AtomicU64,
    /// Total duration of the crossfade in audio frames.
    pub total_frames: AtomicU64,
    /// Volume curve formula (0: EqualPower, 1: Linear).
    pub curve: AtomicI32,
}

impl Default for CrossfadeAtomic {
    fn default() -> Self {
        Self {
            transition: AtomicI32::new(QueueTransition::Idle.as_i32()),
            from_deck: AtomicI32::new(0),
            to_deck: AtomicI32::new(1),
            current_frame: AtomicU64::new(0),
            total_frames: AtomicU64::new(0),
            curve: AtomicI32::new(0),
        }
    }
}

impl CrossfadeAtomic {
    /// Commences an atomic crossfade `transition` from `from_deck` to `to_deck` over
    /// `total_frames` frames using the given `curve`.
    #[inline]
    pub fn begin(&self, from_deck: i32, to_deck: i32, total_frames: u64, curve: i32, transition: QueueTransition) {
        self.from_deck.store(from_deck, Ordering::Relaxed);
        self.to_deck.store(to_deck, Ordering::Relaxed);
        self.current_frame.store(0, Ordering::Relaxed);
        self.total_frames
            .store(total_frames.max(1), Ordering::Relaxed);
        self.curve.store(curve, Ordering::Relaxed);
        self.transition.store(transition.as_i32(), Ordering::Release);
    }

    /// Aborts any active crossfade transition immediately.
    #[inline]
    pub fn abort(&self) {
        self.transition.store(QueueTransition::Idle.as_i32(), Ordering::Release);
    }

    /// Returns whether a crossfade is currently active.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.transition.load(Ordering::Acquire) != QueueTransition::Idle.as_i32()
    }

    /// Returns the current queue transition phase.
    #[inline]
    pub fn transition(&self) -> QueueTransition {
        QueueTransition::from_i32(self.transition.load(Ordering::Relaxed))
    }

    /// Computes instantaneous `(gain_from, gain_to)` mix weights for the given `curve` (`0` = equal-power,
    /// `1` = linear) at normalized `progress` in `[0.0, 1.0]`.
    #[inline]
    pub fn compute_gains(curve: i32, progress: f32) -> (f32, f32) {
        let p = progress.clamp(0.0, 1.0);
        if curve == 1 {
            (1.0 - p, p)
        } else {
            let angle = p * std::f32::consts::FRAC_PI_2;
            (angle.cos(), angle.sin())
        }
    }

    /// Returns the instantaneous `(gain_a, gain_b)` mix weights without advancing the fade frame counter.
    #[inline]
    pub fn current_gains(&self) -> (f32, f32) {
        self.gains_step(0, false)
    }

    /// Advances the fade counter by `frame_count` frames and returns `(gain_a, gain_b)` mix weights.
    #[inline]
    pub fn advance_and_get_gains(&self, frame_count: u64) -> (f32, f32) {
        self.gains_step(frame_count, true)
    }

    /// Shared lock-free gain computation helper optionally advancing `current_frame` by `frame_count`
    /// when `advance` is `true`, transitioning back to `Idle` once `total_frames` is reached.
    #[inline]
    fn gains_step(&self, frame_count: u64, advance: bool) -> (f32, f32) {
        let cur = if advance {
            self.current_frame.fetch_add(frame_count, Ordering::Relaxed)
        } else {
            self.current_frame.load(Ordering::Relaxed)
        };
        let tot = self.total_frames.load(Ordering::Relaxed).max(1);
        let curve = self.curve.load(Ordering::Relaxed);
        let progress = (cur as f32 / tot as f32).min(1.0);
        if advance && cur + frame_count >= tot {
            self.transition.store(QueueTransition::Idle.as_i32(), Ordering::Release);
        }
        let (gain_from, gain_to) = Self::compute_gains(curve, progress);
        if self.from_deck.load(Ordering::Relaxed) == 0 {
            (gain_from, gain_to)
        } else {
            (gain_to, gain_from)
        }
    }
}

/// Factory function closure constructing a custom Dart byte source and response handle.
pub type CustomSourceFactory = Arc<
    dyn Fn(
            u32,
            Option<u64>,
        ) -> (
            crate::buffer::CustomDartByteSource,
            crate::buffer::CustomByteSourceHandle,
        ) + Send
        + Sync,
>;

/// Dual-deck crossfading coordinator orchestrating two independent streaming decks (Deck A and Deck B).
pub struct DualSource {
    /// Primary streaming deck A.
    pub deck_a: Box<StreamingDeck>,
    /// Secondary streaming deck B for gapless crossfades.
    pub deck_b: Box<StreamingDeck>,
    /// Active deck indicator (0: Deck A, 1: Deck B).
    pub active_deck: Arc<AtomicI32>,
    /// Lock-free atomic crossfade state coordinator.
    pub crossfade: Arc<CrossfadeAtomic>,
    /// Flag indicating that a crossfade completed.
    pub crossfade_completed_flag: Arc<AtomicBool>,
    /// Canonical transport playback state code (`PlaybackState`).
    pub playback_state: Arc<AtomicI32>,

    /// Active playlist queue (shuffled or un-shuffled).
    pub queue: Arc<RwLock<Vec<AudioSourceCore>>>,
    /// Monotonic version bumped whenever `queue` membership or ordering changes.
    pub queue_version: Arc<AtomicU64>,
    /// Canonical sequential order of the playlist queue.
    pub canonical_queue: Arc<RwLock<Vec<AudioSourceCore>>>,
    /// Original sequential indices mapping into the active queue.
    pub original_indices: Arc<RwLock<Vec<usize>>>,
    /// Current track index in the active queue.
    pub current_index: Arc<AtomicI64>,
    /// Active playlist loop mode policy.
    pub loop_mode: Arc<AtomicI32>,
    /// Whether playlist shuffle is active.
    pub shuffle_enabled: Arc<AtomicBool>,
    /// Whether continuous auto-refill infinite mix mode is enabled.
    pub infinite_mix_enabled: Arc<AtomicBool>,
    /// Threshold of remaining tracks ahead before requesting replenishment.
    pub infinite_mix_threshold: Arc<AtomicUsize>,
    /// Last track ID for which replenishment was requested (-1 if none/reset).
    pub last_notified_infinite_mix_id: Arc<AtomicI64>,

    /// Duration in milliseconds for automatic end-of-track crossfades.
    pub auto_crossfade_duration_ms: Arc<AtomicU64>,
    /// Duration in milliseconds for manual track skip crossfades.
    pub manual_crossfade_duration_ms: Arc<AtomicU64>,
    /// Gain curve formula for crossfades (0: EqualPower, 1: Linear).
    pub crossfade_curve: Arc<AtomicI32>,
    /// Monotonic track ID of the target track in an active crossfade (-1 when none).
    pub crossfade_target_id: Arc<AtomicI64>,

    /// Output sample rate in Hz shared across both decks.
    pub sample_rate: u32,
    /// Output channel count shared across both decks.
    pub channels: u32,
    /// Hardware period size in audio frames.
    pub period_size: u32,
    /// Optional factory constructing custom Dart byte stream sources.
    pub custom_source_factory: Option<CustomSourceFactory>,
    /// Optional registry bridging asynchronous source resolution to Dart.
    pub dart_resolver: Option<Arc<DartResolveRegistry>>,
    /// Track ID currently decoded and paused in the standby deck (`-1` if none/invalidated).
    pub standby_ready_id: Arc<AtomicI64>,
    /// Normalized source URI matching `standby_ready_id` for source-reuse invalidation.
    pub standby_ready_source: Arc<RwLock<Option<String>>>,
    /// Logically committed queue cursor used for FIFO rapid-skip serialization.
    pub planned_index: Arc<AtomicI64>,
    /// True while a background open has already optimistically updated `current_index`.
    pub pending_open_active: Arc<AtomicBool>,
    /// Initial seek target (ms) associated with the active pending open.
    pub pending_open_seek_ms: Arc<AtomicI64>,
    /// Previous track index saved on EOF auto-advance so `seek()` back inside the outgoing
    /// track restores the outgoing queue cursor cleanly.
    pub pending_auto_advance_prev_index: Arc<AtomicI64>,
    /// Default ReplayGain fallback/forced values `(gain_db, peak)`.
    pub default_replay_gain: (f32, f32),
    /// Global ReplayGain operating mode (`0 = Disabled`, `1 = Track`, `2 = Forced`).
    pub replay_gain_mode: u32,
}

unsafe impl Send for DualSource {}
unsafe impl Sync for DualSource {}

impl DualSource {
    /// Creates a new [`DualSource`] coordinator with Deck A and Deck B configured for
    /// `sample_rate`, `channels`, and `period_size`.
    ///
    /// # Errors
    ///
    /// Returns a negative `MAP_ERROR_*` code if either underlying [`StreamingDeck`] fails to initialize.
    pub fn new(sample_rate: u32, channels: u32, period_size: u32) -> Result<Self, i32> {
        let sr = if sample_rate > 0 { sample_rate } else { 44100 };
        let ch = if channels > 0 { channels } else { 2 };
        let period = if period_size > 0 { period_size } else { 1024 };

        let deck_a = StreamingDeck::new_idle_deck(sr, ch, period)?;
        let deck_b = StreamingDeck::new_idle_deck(sr, ch, period)?;
        crate::map_log!(
            3,
            "[DUAL_SOURCE] initialized (sr={}, ch={}, period={})",
            sr,
            ch,
            period
        );

        Ok(Self {
            deck_a,
            deck_b,
            active_deck: Arc::new(AtomicI32::new(0)),
            crossfade: Arc::new(CrossfadeAtomic::default()),
            crossfade_completed_flag: Arc::new(AtomicBool::new(false)),
            playback_state: Arc::new(AtomicI32::new(PlaybackState::Stopped.as_i32())),
            queue: Arc::new(RwLock::new(Vec::new())),
            canonical_queue: Arc::new(RwLock::new(Vec::new())),
            original_indices: Arc::new(RwLock::new(Vec::new())),
            queue_version: Arc::new(AtomicU64::new(0)),
            current_index: Arc::new(AtomicI64::new(-1)),
            loop_mode: Arc::new(AtomicI32::new(0)),
            shuffle_enabled: Arc::new(AtomicBool::new(false)),
            infinite_mix_enabled: Arc::new(AtomicBool::new(false)),
            infinite_mix_threshold: Arc::new(AtomicUsize::new(2)),
            last_notified_infinite_mix_id: Arc::new(AtomicI64::new(-1)),
            auto_crossfade_duration_ms: Arc::new(AtomicU64::new(5000)),
            manual_crossfade_duration_ms: Arc::new(AtomicU64::new(500)),
            crossfade_curve: Arc::new(AtomicI32::new(0)),
            crossfade_target_id: Arc::new(AtomicI64::new(-1)),
            sample_rate: sr,
            channels: ch,
            period_size: period,
            custom_source_factory: None,
            dart_resolver: None,
            standby_ready_id: Arc::new(AtomicI64::new(-1)),
            standby_ready_source: Arc::new(RwLock::new(None)),
            planned_index: Arc::new(AtomicI64::new(-1)),
            pending_open_active: Arc::new(AtomicBool::new(false)),
            pending_open_seek_ms: Arc::new(AtomicI64::new(0)),
            pending_auto_advance_prev_index: Arc::new(AtomicI64::new(-1)),
            default_replay_gain: (0.0, 1.0),
            replay_gain_mode: 1,
        })
    }

    /// Increments `queue_version` whenever the active queue changes membership or order.
    #[inline]
    pub fn bump_queue_version(&self) {
        self.queue_version.fetch_add(1, Ordering::Release);
    }

    /// Resolves effective ReplayGain telemetry for the current foreground track
    /// (or index 0 while stopped with a non-empty queue).
    pub fn resolve_foreground_replay_gain(&self) -> ReplayGainConfig {
        let q = read_unpoisoned(&self.queue);
        let cur = self.current_index.load(Ordering::Relaxed);
        let item = if cur >= 0 && (cur as usize) < q.len() {
            Some(&q[cur as usize])
        } else if !q.is_empty() {
            Some(&q[0])
        } else {
            None
        };
        resolve_replay_gain(self.replay_gain_mode, self.default_replay_gain, item)
    }

    /// Refreshes per-deck ReplayGain DSP settings on both Deck A and Deck B independently
    /// according to each deck's own loaded queue item and the global mode/default.
    pub fn refresh_deck_replay_gains(&mut self) {
        let mode = self.replay_gain_mode;
        let def_rg = self.default_replay_gain;
        let q = read_unpoisoned(&self.queue);
        for deck in [&mut self.deck_a, &mut self.deck_b] {
            if let Some(item_id) = deck.queue_item_id {
                if let Some(item) = q.iter().find(|it| it.id == item_id) {
                    deck.track_replay_gain = (item.replay_gain_db, item.replay_peak);
                }
                let rg = resolve_replay_gain_parts(
                    mode,
                    def_rg,
                    deck.track_replay_gain.0,
                    deck.track_replay_gain.1,
                );
                deck.apply_replay_gain_config_silent(rg);
            } else {
                deck.apply_replay_gain_config_silent(ReplayGainConfig::default());
            }
        }
    }

    /// Returns a mutable reference to the currently active foreground deck.
    #[inline]
    pub fn active_deck_mut(&mut self) -> &mut StreamingDeck {
        if self.active_deck.load(Ordering::Relaxed) == 0 {
            &mut self.deck_a
        } else {
            &mut self.deck_b
        }
    }

    /// Returns a mutable reference to the standby / background deck.
    #[inline]
    pub fn standby_deck_mut(&mut self) -> &mut StreamingDeck {
        if self.active_deck.load(Ordering::Relaxed) == 0 {
            &mut self.deck_b
        } else {
            &mut self.deck_a
        }
    }

    /// Returns an immutable reference to the active foreground deck.
    #[inline]
    pub fn active_deck_ref(&self) -> &StreamingDeck {
        if self.active_deck.load(Ordering::Relaxed) == 0 {
            &self.deck_a
        } else {
            &self.deck_b
        }
    }

    /// Opens an [`AudioSourceCore`] `item` onto `deck` using optional `custom_factory` and `cancel`.
    pub fn open_deck_source_with_cancel(
        deck: &mut StreamingDeck,
        item: &AudioSourceCore,
        custom_factory: Option<&CustomSourceFactory>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        Self::open_deck_with_pre_resolved(deck, item, None, custom_factory, None, cancel)
    }

    /// Opens an [`AudioSourceCore`] `item` onto `deck`, using `pre_resolved` if supplied
    /// (static analysis), querying `dart_resolver` when `item.resolve_in_dart`
    /// is set, or opening directly via path/HTTP/`data:`/`custom:` with `custom_factory` and `cancel`.
    pub fn open_deck_with_pre_resolved(
        deck: &mut StreamingDeck,
        item: &AudioSourceCore,
        pre_resolved: Option<ResolvedCoreSource>,
        custom_factory: Option<&CustomSourceFactory>,
        dart_resolver: Option<&Arc<DartResolveRegistry>>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            deck.clear_queue_item_assignment();
            return MAP_ERROR_ABORTED;
        }
        crate::map_log!(
            4,
            "[DUAL_SOURCE] opening item id={} deck_id={} resolve_in_dart={} source={}",
            item.id,
            deck.deck_id,
            item.resolve_in_dart,
            item.source
        );
        let res = if item.source.starts_with("custom:") || item.source.starts_with("custom://") {
            let id_str = item
                .source
                .trim_start_matches("custom://")
                .trim_start_matches("custom:");
            let (stream_id, total_size) = if let Some((id_part, query_part)) = id_str.split_once('?') {
                let parsed_id = id_part.parse::<u32>().unwrap_or(0);
                let s_id = if parsed_id > 0 { parsed_id } else { item.id as u32 };
                let mut size = None;
                for pair in query_part.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        if k == "size" {
                            size = v.parse::<u64>().ok();
                        }
                    }
                }
                (s_id, size)
            } else {
                let parsed_id = id_str.parse::<u32>().unwrap_or(0);
                let s_id = if parsed_id > 0 { parsed_id } else { item.id as u32 };
                (s_id, None)
            };
            if let Some(factory) = custom_factory {
                let (source, handle) = factory(stream_id, total_size);
                deck.open_custom_source_with_cancel(source, handle, total_size, true, cancel)
            } else {
                crate::map_log!(1, "[DUAL_SOURCE] missing CustomSourceFactory for {}", item.source);
                MAP_ERROR_UNSUPPORTED
            }
        } else if let Some(ref data) = item.data_bytes {
            let ext_hint = StreamClassifier::extract_extension_hint(&item.source);
            let open_res = deck.open_memory_with_hint(data, ext_hint);
            if cancel.is_some_and(|c| c.is_cancelled()) {
                deck.mark_open_error(MAP_ERROR_ABORTED)
            } else {
                open_res
            }
        } else if let Some(resolved) = pre_resolved {
            Self::open_resolved_core_source(
                deck,
                &item.source,
                item.headers.as_deref(),
                resolved,
                custom_factory,
                dart_resolver,
                cancel,
            )
        } else if item.resolve_in_dart {
            Self::open_dart_or_android_resolved_item(
                deck,
                item,
                custom_factory,
                dart_resolver,
                cancel,
            )
        } else {
            deck.open_source_with_cancel(&item.source, item.headers.as_deref(), cancel)
        };
        if res == MAP_SUCCESS {
            deck.set_queue_item_assignment(item);
        } else {
            deck.clear_queue_item_assignment();
        }
        res
    }

    /// Resolves `item` marked `resolve_in_dart` using native Android JNI/NDK fast-paths
    /// when running on Android, falling back to `dart_resolver` for `asset://` DevFS
    /// misses (`MAP_ERROR_FILE_NOT_FOUND`) or other platforms.
    fn open_dart_or_android_resolved_item(
        deck: &mut StreamingDeck,
        item: &AudioSourceCore,
        custom_factory: Option<&CustomSourceFactory>,
        dart_resolver: Option<&Arc<DartResolveRegistry>>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        #[cfg(target_os = "android")]
        {
            let ext_hint = StreamClassifier::extract_extension_hint(&item.source);
            let native_attempt = if crate::bridge::android_uri::is_android_native_uri(&item.source) {
                Some((
                    true,
                    crate::bridge::android_uri::open_android_uri_as_resolved(&item.source, ext_hint),
                ))
            } else if let Some(asset_key) =
                crate::bridge::android_uri::extract_flutter_asset_key(&item.source)
            {
                Some((
                    false,
                    crate::bridge::android_uri::open_android_flutter_asset_as_resolved(
                        &asset_key,
                        ext_hint,
                    ),
                ))
            } else {
                None
            };

            if let Some((is_native_uri, res)) = native_attempt {
                match res {
                    Ok(resolved) => {
                        if cancel.is_some_and(|c| c.is_cancelled()) {
                            return deck.mark_open_error(MAP_ERROR_ABORTED);
                        }
                        return Self::open_resolved_core_source(
                            deck,
                            &item.source,
                            item.headers.as_deref(),
                            resolved,
                            custom_factory,
                            dart_resolver,
                            cancel,
                        );
                    }
                    Err((code, msg)) => {
                        if is_native_uri || dart_resolver.is_none() {
                            return deck.mark_open_error_with_message(code, &msg);
                        }
                        crate::map_log!(
                            3,
                            "[DUAL_SOURCE] APK asset '{}' failed native Android open (code={}: {}); falling back to Dart bundle",
                            item.source,
                            code,
                            msg
                        );
                    }
                }
            }
        }

        if let Some(resolver) = dart_resolver {
            match resolver.resolve(&item.source, item.headers.as_deref(), cancel) {
                Ok(resolved) => Self::open_resolved_core_source(
                    deck,
                    &item.source,
                    item.headers.as_deref(),
                    resolved,
                    custom_factory,
                    dart_resolver,
                    cancel,
                ),
                Err(failure) => {
                    if failure.code == MAP_ERROR_ABORTED
                        || cancel.is_some_and(|c| c.is_cancelled())
                    {
                        deck.mark_open_error(MAP_ERROR_ABORTED)
                    } else {
                        deck.mark_open_error_with_message(failure.code, &failure.message)
                    }
                }
            }
        } else {
            deck.mark_open_error_with_message(
                MAP_ERROR_UNSUPPORTED,
                &format!(
                    "Source '{}' requires asynchronous Dart resolution which is unavailable in synchronous/headless context",
                    item.source
                ),
            )
        }
    }

    /// Opens a sequential resolved stream onto `deck` with optional finite-stream rewind
    /// capability when `source_uri` is an Android `content://`, `android.resource://`, or APK asset.
    fn open_resolved_sequential_source(
        deck: &mut StreamingDeck,
        source_uri: &str,
        reader: Box<dyn Read + Send>,
        total_bytes: Option<u64>,
        hint_ext: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        let ext = hint_ext.or_else(|| StreamClassifier::extract_extension_hint(source_uri));
        let reopen_fn: Option<ReopenSequentialFn> = if total_bytes.is_some() {
            if crate::bridge::android_uri::is_android_native_uri(source_uri) {
                let uri = source_uri.to_string();
                Some(Box::new(move || {
                    crate::bridge::android_uri::open_android_uri_as_sequential_reader(&uri)
                        .map(|(r, _, _)| r)
                }))
            } else if let Some(asset_key) =
                crate::bridge::android_uri::extract_flutter_asset_key(source_uri)
            {
                Some(Box::new(move || {
                    crate::bridge::android_uri::open_android_flutter_asset_as_sequential_reader(
                        &asset_key,
                    )
                    .map(|(r, _, _)| r)
                }))
            } else {
                None
            }
        } else {
            None
        };
        deck.open_sequential_stream(reader, total_bytes, ext, reopen_fn, cancel)
    }

    /// Dispatches an already-resolved [`ResolvedCoreSource`] `resolved` onto `deck` for
    /// `source_uri`, optional HTTP `headers`, `custom_factory`, `dart_resolver`, and `cancel`.
    fn open_resolved_core_source(
        deck: &mut StreamingDeck,
        source_uri: &str,
        headers: Option<&[crate::api::types::RustHttpHeader]>,
        resolved: ResolvedCoreSource,
        custom_factory: Option<&CustomSourceFactory>,
        dart_resolver: Option<&Arc<DartResolveRegistry>>,
        cancel: Option<&CancelToken>,
    ) -> i32 {
        match resolved {
            ResolvedCoreSource::Path(path) => {
                let res = deck.open_source_with_cancel(&path, headers, cancel);
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    deck.mark_open_error(MAP_ERROR_ABORTED)
                } else {
                    res
                }
            }
            ResolvedCoreSource::Url(url) => {
                let res = deck.open_source_with_cancel(&url, headers, cancel);
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    deck.mark_open_error(MAP_ERROR_ABORTED)
                } else {
                    res
                }
            }
            #[cfg(unix)]
            ResolvedCoreSource::Fd {
                file,
                offset,
                length,
                hint_ext,
            } => match ResolvedCoreSource::open_fd_slice(file, offset, length) {
                Ok(FdOpenOutcome::Seekable(byte_source)) => {
                    let _ = deck.begin_open();
                    deck.open_generation.fetch_add(1, Ordering::AcqRel);
                    let ext = hint_ext
                        .as_deref()
                        .or_else(|| StreamClassifier::extract_extension_hint(source_uri));
                    *lock_unpoisoned(&deck.reopen_local_fn) =
                        byte_source.try_make_pread_reopener();
                    let rc = deck.open_seekable_media_source(byte_source, ext, source_uri);
                    if rc != MAP_SUCCESS {
                        *lock_unpoisoned(&deck.reopen_local_fn) = None;
                    }
                    rc
                }
                Ok(FdOpenOutcome::Sequential {
                    reader,
                    total_bytes,
                }) => Self::open_resolved_sequential_source(
                    deck,
                    source_uri,
                    reader,
                    total_bytes,
                    hint_ext.as_deref(),
                    cancel,
                ),
                Err(msg) => deck.mark_open_error_with_message(MAP_ERROR_FILE_NOT_FOUND, &msg),
            },
            #[cfg(not(unix))]
            ResolvedCoreSource::Fd { .. } => {
                let f = ResolvedCoreSource::open_fd_slice_unsupported();
                deck.mark_open_error_with_message(f.code, &f.message)
            }
            ResolvedCoreSource::Sequential {
                reader,
                total_bytes,
                hint_ext,
            } => Self::open_resolved_sequential_source(
                deck,
                source_uri,
                reader,
                total_bytes,
                hint_ext.as_deref(),
                cancel,
            ),
            ResolvedCoreSource::Bytes { data, hint_ext } => {
                let is_m3u8 = hint_ext.as_deref() == Some("m3u8")
                    || source_uri.to_ascii_lowercase().ends_with(".m3u8");
                if is_m3u8 && crate::hls::M3u8Parser::is_m3u8(&data) {
                    if let Some(resolver) = dart_resolver {
                        let backend = HlsFetchBackend::DartResolved {
                            resolver: resolver.clone(),
                            headers: headers.map(|h| h.to_vec()),
                        };
                        return deck.open_hls_playlist_bytes(
                            source_uri,
                            &data,
                            cancel,
                            &backend,
                            true,
                        );
                    }
                }
                let ext = hint_ext
                    .as_deref()
                    .or_else(|| StreamClassifier::extract_extension_hint(source_uri));
                deck.open_memory_owned_with_hint(data, ext)
            }
            ResolvedCoreSource::CustomStream {
                stream_id,
                total_bytes,
                hint_ext,
            } => {
                if let Some(factory) = custom_factory {
                    let is_seekable = total_bytes.is_some();
                    let (mut src, handle) = factory(stream_id, total_bytes);
                    src.set_seekable(is_seekable);
                    let ext = hint_ext
                        .as_deref()
                        .or_else(|| StreamClassifier::extract_extension_hint(source_uri));
                    deck.open_custom_source_with_hint_cancel(
                        src,
                        handle,
                        total_bytes,
                        is_seekable,
                        ext,
                        cancel,
                    )
                } else {
                    deck.mark_open_error_with_message(
                        MAP_ERROR_UNSUPPORTED,
                        "Custom stream resolution requires an active MiniaudioPlayer CustomSourceFactory",
                    )
                }
            }
            ResolvedCoreSource::Error { code, message } => {
                deck.mark_open_error_with_message(code, &message)
            }
        }
    }

    /// Resolves the expected upcoming track ID based on the current active queue and loop mode.
    pub fn expected_next_track_id(&self) -> Option<i64> {
        let q = read_unpoisoned(&self.queue);
        if q.is_empty() {
            return None;
        }
        let cur = self.current_index.load(Ordering::Relaxed);
        if cur < 0 {
            return None;
        }
        let next_idx = (cur as usize) + 1;
        let loop_mode = self.loop_mode.load(Ordering::Relaxed);
        if loop_mode == 1 {
            return None;
        }
        if next_idx < q.len() {
            Some(q[next_idx].id)
        } else if loop_mode == 2 {
            Some(q[0].id)
        } else {
            None
        }
    }

    /// Verifies that any in-flight crossfade still targets the expected track ID.
    /// If a queue mutation invalidated the target track ID, aborts the crossfade immediately.
    pub fn verify_or_abort_crossfade(&mut self) {
        let trans = self.crossfade.transition();
        if trans == QueueTransition::Idle {
            return;
        }
        let target_id = self.crossfade_target_id.load(Ordering::Relaxed);
        if target_id < 0 {
            self.abort_active_crossfade();
            return;
        }
        if trans == QueueTransition::AutoCrossfade {
            if self.expected_next_track_id() != Some(target_id) {
                self.abort_active_crossfade();
                self.sync_planned_index_to_current();
            }
        } else if trans == QueueTransition::ManualCrossfade {
            let cur = self.current_index.load(Ordering::Relaxed);
            let cur_id = if cur >= 0 {
                read_unpoisoned(&self.queue).get(cur as usize).map(|it| it.id)
            } else {
                None
            };
            if cur_id != Some(target_id) {
                self.abort_active_crossfade();
            }
        }
    }

    /// Appends `items` to both `canonical_queue` and the active playback `queue`.
    pub fn append_items(&mut self, items: Vec<AudioSourceCore>) {
        let has_items = !items.is_empty();
        crate::map_log!(4, "[DUAL_SOURCE] append_items(count={})", items.len());
        let mut can = write_unpoisoned(&self.canonical_queue);
        let start = can.len();
        can.extend(items.clone());
        let mut orig_idx = write_unpoisoned(&self.original_indices);
        orig_idx.extend(start..can.len());
        let mut q = write_unpoisoned(&self.queue);
        q.extend(items);
        if has_items {
            self.bump_queue_version();
        }
        drop(q);
        drop(orig_idx);
        drop(can);
        self.verify_or_abort_crossfade();
    }

    /// Inserts `item` immediately after `current_index` in the active queue and records it in `canonical_queue`.
    pub fn insert_next_item(&mut self, item: AudioSourceCore) {
        crate::map_log!(4, "[DUAL_SOURCE] insert_next_item(id={})", item.id);
        {
            let mut can = write_unpoisoned(&self.canonical_queue);
            can.push(item.clone());
            let n = can.len();
            *write_unpoisoned(&self.original_indices) = (0..n).collect();
        }
        let mut q = write_unpoisoned(&self.queue);
        let cur = self.current_index.load(Ordering::Relaxed);
        let insert_idx = ((cur + 1).max(0) as usize).min(q.len());
        q.insert(insert_idx, item);
        self.bump_queue_version();
        drop(q);
        self.verify_or_abort_crossfade();
    }

    /// Removes the item at `index` from the active and canonical queues, stopping playback if
    /// the removed item was active or the queue becomes empty.
    pub fn remove_item_at(&mut self, index: usize) -> Option<AudioSourceCore> {
        let mut q = write_unpoisoned(&self.queue);
        if index >= q.len() {
            return None;
        }
        let removed = q.remove(index);
        self.bump_queue_version();
        crate::map_log!(4, "[DUAL_SOURCE] remove_item_at(index={}, id={})", index, removed.id);
        {
            let mut can = write_unpoisoned(&self.canonical_queue);
            can.retain(|it| it.id != removed.id);
            let n = can.len();
            *write_unpoisoned(&self.original_indices) = (0..n).collect();
        }
        let cur = self.current_index.load(Ordering::Relaxed);
        if cur >= 0 {
            if (index as i64) < cur {
                self.current_index.store(cur - 1, Ordering::Release);
                let planned = self.planned_index.load(Ordering::Relaxed);
                if planned > index as i64 {
                    self.planned_index.store(planned - 1, Ordering::Release);
                }
                let prev_auto = self.pending_auto_advance_prev_index.load(Ordering::Relaxed);
                if prev_auto > index as i64 {
                    self.pending_auto_advance_prev_index
                        .store(prev_auto - 1, Ordering::Release);
                }
            } else if (index as i64) == cur {
                self.pending_open_active.store(false, Ordering::Release);
                self.pending_open_seek_ms.store(0, Ordering::Release);
                self.pending_auto_advance_prev_index.store(-1, Ordering::Release);
                if q.is_empty() {
                    self.current_index.store(-1, Ordering::Release);
                    drop(q);
                    self.abort_active_crossfade();
                    self.deck_a.stop();
                    self.deck_a.clear_queue_item_assignment();
                    self.deck_b.stop();
                    self.deck_b.clear_queue_item_assignment();
                    self.playback_state.store(PlaybackState::Stopped.as_i32(), Ordering::Release);
                    return Some(removed);
                } else {
                    let new_idx = if cur >= q.len() as i64 {
                        (q.len() - 1) as i64
                    } else {
                        cur
                    };
                    self.current_index.store(new_idx, Ordering::Release);
                    self.planned_index.store(new_idx, Ordering::Release);
                    drop(q);
                    self.abort_active_crossfade();
                    self.standby_ready_id.store(-1, Ordering::Release);
                    *write_unpoisoned(&self.standby_ready_source) = None;
                    self.deck_a.stop();
                    self.deck_a.clear_queue_item_assignment();
                    self.deck_b.stop();
                    self.deck_b.clear_queue_item_assignment();
                    return Some(removed);
                }
            }
        }
        drop(q);
        self.verify_or_abort_crossfade();
        Some(removed)
    }

    /// Moves a queue item from index `from` to index `to`, remapping active cursors and
    /// verifying any in-flight crossfade target.
    pub fn reorder_item(&mut self, from: usize, to: usize) -> bool {
        let mut q = write_unpoisoned(&self.queue);
        if from >= q.len() || to >= q.len() || from == to {
            return false;
        }
        crate::map_log!(4, "[DUAL_SOURCE] reorder_item(from={}, to={})", from, to);
        let item = q.remove(from);
        q.insert(to, item);
        let cur = self.current_index.load(Ordering::Relaxed);
        self.current_index
            .store(Self::remap_index_for_reorder(cur, from, to), Ordering::Release);
        let planned = self.planned_index.load(Ordering::Relaxed);
        self.planned_index
            .store(Self::remap_index_for_reorder(planned, from, to), Ordering::Release);
        let prev_auto = self.pending_auto_advance_prev_index.load(Ordering::Relaxed);
        self.pending_auto_advance_prev_index.store(
            Self::remap_index_for_reorder(prev_auto, from, to),
            Ordering::Release,
        );
        self.bump_queue_version();
        drop(q);
        self.verify_or_abort_crossfade();
        true
    }

    /// Remaps queue cursor `idx` after moving an element from `from` to `to`.
    #[inline]
    fn remap_index_for_reorder(idx: i64, from: usize, to: usize) -> i64 {
        if idx < 0 {
            return idx;
        }
        let u = idx as usize;
        if u == from {
            to as i64
        } else if from < u && to >= u {
            idx - 1
        } else if from > u && to <= u {
            idx + 1
        } else {
            idx
        }
    }

    /// Reorders the active queue to match the exact sequence of track `ids`, returning `false`
    /// if the queue is empty or `ids` is not a permutation of the active queue IDs.
    pub fn reorder_by_ids(&mut self, ids: &[i64]) -> bool {
        let mut q = write_unpoisoned(&self.queue);
        if q.is_empty() || ids.len() != q.len() {
            return false;
        }
        crate::map_log!(4, "[DUAL_SOURCE] reorder_by_ids(len={})", ids.len());
        let cur = self.current_index.load(Ordering::Relaxed);
        let planned = self.planned_index.load(Ordering::Relaxed);
        let prev_auto = self.pending_auto_advance_prev_index.load(Ordering::Relaxed);
        let id_at = |idx: i64| -> Option<i64> {
            if idx >= 0 && (idx as usize) < q.len() {
                Some(q[idx as usize].id)
            } else {
                None
            }
        };
        let current_id = id_at(cur);
        let planned_id = id_at(planned);
        let prev_auto_id = id_at(prev_auto);

        let mut reordered = Vec::with_capacity(q.len());
        for &id in ids {
            if let Some(pos) = q.iter().position(|item| item.id == id) {
                reordered.push(q.remove(pos));
            } else {
                return false;
            }
        }
        *q = reordered;

        let remap_id = |target_id: Option<i64>, slot: &AtomicI64| {
            if let Some(tid) = target_id {
                if let Some(new_idx) = q.iter().position(|item| item.id == tid) {
                    slot.store(new_idx as i64, Ordering::Release);
                }
            }
        };
        remap_id(current_id, &self.current_index);
        remap_id(planned_id, &self.planned_index);
        remap_id(prev_auto_id, &self.pending_auto_advance_prev_index);
        self.bump_queue_version();
        drop(q);
        self.verify_or_abort_crossfade();
        true
    }

    /// Clears all queued items, optionally keeping the currently playing item when `keep_current` is `true`.
    pub fn clear_items(&mut self, keep_current: bool) {
        crate::map_log!(4, "[DUAL_SOURCE] clear_items(keep_current={})", keep_current);
        self.last_notified_infinite_mix_id.store(-1, Ordering::Release);
        write_unpoisoned(&self.canonical_queue).clear();
        write_unpoisoned(&self.original_indices).clear();
        let mut q = write_unpoisoned(&self.queue);
        let cur = self.current_index.load(Ordering::Relaxed);
        if keep_current && cur >= 0 && (cur as usize) < q.len() {
            let current_item = q[cur as usize].clone();
            q.clear();
            q.push(current_item.clone());
            write_unpoisoned(&self.canonical_queue).push(current_item);
            write_unpoisoned(&self.original_indices).push(0);
            self.current_index.store(0, Ordering::Release);
            self.bump_queue_version();
            drop(q);
            self.verify_or_abort_crossfade();
        } else {
            q.clear();
            self.bump_queue_version();
            drop(q);
            self.pending_open_active.store(false, Ordering::Release);
            self.pending_open_seek_ms.store(0, Ordering::Release);
            self.pending_auto_advance_prev_index.store(-1, Ordering::Release);
            self.current_index.store(-1, Ordering::Release);
            self.planned_index.store(-1, Ordering::Release);
            self.abort_active_crossfade();
            self.deck_a.stop();
            self.deck_b.stop();
            self.playback_state.store(PlaybackState::Stopped.as_i32(), Ordering::Release);
        }
    }

    /// Sets playlist loop `mode` (`0 = Off`, `1 = One`, `2 = All`), reconciling any pending
    /// crossfade or prewarmed standby deck.
    pub fn set_loop_mode(&mut self, mode: i32) {
        let clamped = mode.clamp(0, 2);
        crate::map_log!(4, "[DUAL_SOURCE] set_loop_mode(mode={})", clamped);
        self.loop_mode.store(clamped, Ordering::Release);
        let prev_auto_idx = self.pending_auto_advance_prev_index.swap(-1, Ordering::AcqRel);
        if prev_auto_idx >= 0 {
            self.current_index.store(prev_auto_idx, Ordering::Release);
            self.sync_planned_index_to_current();
            self.pending_open_active.store(false, Ordering::Release);
            self.pending_open_seek_ms.store(0, Ordering::Release);
        }
        self.verify_or_abort_crossfade();
        if !self.crossfade.is_active() {
            let expected_id = self.expected_prewarm_target().map(|(_, it)| it.id);
            let cur_standby_id = self.standby_ready_id.load(Ordering::Acquire);
            if cur_standby_id >= 0 && expected_id != Some(cur_standby_id) {
                self.standby_deck_mut().stop();
                self.standby_deck_mut().clear_queue_item_assignment();
                self.invalidate_standby();
            }
        }
    }

    /// Enables or disables shuffle playback order (`enabled`), preserving the currently active
    /// track at `current_index`.
    pub fn set_shuffle(&mut self, enabled: bool) {
        let cur_enabled = self.shuffle_enabled.load(Ordering::Relaxed);
        if cur_enabled == enabled {
            return;
        }
        crate::map_log!(4, "[DUAL_SOURCE] set_shuffle(enabled={})", enabled);
        self.shuffle_enabled.store(enabled, Ordering::Release);

        let cur = self.current_index.load(Ordering::Relaxed);
        if cur >= 0 {
            if enabled {
                self.apply_shuffle(cur as usize);
            } else {
                self.restore_canonical_order(cur as usize);
            }
            self.verify_or_abort_crossfade();
        }
    }

    /// Shuffles the active queue in place while pinning `current_idx` at position `0`.
    fn apply_shuffle(&mut self, current_idx: usize) {
        let mut q = write_unpoisoned(&self.queue);
        if q.is_empty() {
            self.current_index.store(-1, Ordering::Release);
            return;
        }
        if current_idx < q.len() {
            q.swap(0, current_idx);
            self.current_index.store(0, Ordering::Release);
            if q.len() > 2 {
                use rand::seq::SliceRandom;
                let mut rng = rand::rng();
                q[1..].shuffle(&mut rng);
            }
        } else {
            use rand::seq::SliceRandom;
            let mut rng = rand::rng();
            q.shuffle(&mut rng);
            self.current_index.store(0, Ordering::Release);
        }
        self.bump_queue_version();
    }

    /// Restores the active queue from `canonical_queue` and updates `current_index` to match
    /// the track previously at `current_idx`.
    fn restore_canonical_order(&mut self, current_idx: usize) {
        let can = read_unpoisoned(&self.canonical_queue);
        let mut q = write_unpoisoned(&self.queue);
        if current_idx < q.len() {
            let cur_id = q[current_idx].id;
            *q = can.clone();
            if let Some(canonical_pos) = q.iter().position(|it| it.id == cur_id) {
                self.current_index.store(canonical_pos as i64, Ordering::Release);
            }
        } else {
            *q = can.clone();
        }
        self.bump_queue_version();
    }

    /// Configures automatic crossfade `duration_ms`, `manual_duration_ms`, and `curve` (`0` = equal-power, `1` = linear).
    pub fn set_crossfade(&mut self, duration_ms: u64, manual_duration_ms: u64, curve: i32) {
        crate::map_log!(
            4,
            "[DUAL_SOURCE] set_crossfade(auto={}ms, manual={}ms, curve={})",
            duration_ms,
            manual_duration_ms,
            curve
        );
        self.auto_crossfade_duration_ms.store(duration_ms, Ordering::Release);
        self.manual_crossfade_duration_ms.store(manual_duration_ms, Ordering::Release);
        self.crossfade_curve.store(curve.clamp(0, 1), Ordering::Release);
    }

    /// Aborts any active crossfade, snapping `active_deck` appropriately and stopping the standby deck.
    pub fn abort_active_crossfade(&mut self) {
        let trans = self.crossfade.transition();
        if trans != QueueTransition::Idle {
            crate::map_log!(4, "[DUAL_SOURCE] abort_active_crossfade(trans={:?})", trans);
        }
        self.crossfade_target_id.store(-1, Ordering::Release);
        self.crossfade_completed_flag.store(false, Ordering::Release);
        if trans == QueueTransition::ManualCrossfade {
            self.crossfade.abort();
            let to_deck = self.crossfade.to_deck.load(Ordering::Relaxed);
            self.active_deck.store(to_deck, Ordering::Release);
            self.standby_deck_mut().stop();
            self.standby_deck_mut().clear_queue_item_assignment();
            self.invalidate_standby();
        } else {
            self.crossfade.abort();
            self.standby_deck_mut().stop();
            self.standby_deck_mut().clear_queue_item_assignment();
            self.invalidate_standby();
        }
    }

    /// Pauses the active deck (and standby deck if crossfading) and sets `playback_state` to `Paused`.
    pub fn pause(&mut self) {
        crate::map_log!(4, "[DUAL_SOURCE] pause()");
        let was_pending_open = self.pending_open_active.swap(false, Ordering::AcqRel);
        self.pending_open_seek_ms.store(0, Ordering::Release);
        self.pending_auto_advance_prev_index.store(-1, Ordering::Release);
        if was_pending_open
            && (self.crossfade.is_active()
                || self.crossfade_completed_flag.load(Ordering::Acquire)
                || self.crossfade_target_id.load(Ordering::Acquire) >= 0)
        {
            self.abort_active_crossfade();
        }
        self.active_deck_mut().pause();
        if self.crossfade.is_active() || self.crossfade_target_id.load(Ordering::Acquire) >= 0 {
            self.standby_deck_mut().pause();
        }
        self.playback_state.store(PlaybackState::Paused.as_i32(), Ordering::Release);
    }

    /// Stops both decks, aborts any crossfade, clears queue-item assignments, and sets `playback_state` to `Stopped`.
    pub fn stop(&mut self) {
        crate::map_log!(4, "[DUAL_SOURCE] stop()");
        self.pending_open_active.store(false, Ordering::Release);
        self.pending_open_seek_ms.store(0, Ordering::Release);
        self.pending_auto_advance_prev_index.store(-1, Ordering::Release);
        self.abort_active_crossfade();
        self.deck_a.stop();
        self.deck_a.clear_queue_item_assignment();
        self.deck_b.stop();
        self.deck_b.clear_queue_item_assignment();
        self.playback_state.store(PlaybackState::Stopped.as_i32(), Ordering::Release);
    }

    /// Seeks the active foreground deck to `position_ms`, reconciling any active auto/manual crossfade.
    pub fn seek(&mut self, position_ms: i64) -> i32 {
        crate::map_log!(4, "[DUAL_SOURCE] seek(position_ms={})", position_ms);
        let prev_auto_idx = self.pending_auto_advance_prev_index.swap(-1, Ordering::AcqRel);
        if prev_auto_idx >= 0 {
            self.current_index.store(prev_auto_idx, Ordering::Release);
            self.sync_planned_index_to_current();
            self.pending_open_active.store(false, Ordering::Release);
            self.pending_open_seek_ms.store(0, Ordering::Release);
        }
        self.active_deck_mut()
            .track_exhausted
            .store(false, Ordering::Release);

        let trans = self.crossfade.transition();
        let dur = self.active_deck_ref().duration_ms.load(Ordering::Relaxed);
        let auto_ms = self.auto_crossfade_duration_ms.load(Ordering::Relaxed);
        let in_xfade_zone = auto_ms > 0 && dur > auto_ms as i64 && position_ms >= (dur - auto_ms as i64);

        if trans == QueueTransition::ManualCrossfade {
            self.abort_active_crossfade();
            self.sync_planned_index_to_current();
            return self.active_deck_mut().seek(position_ms);
        } else if trans == QueueTransition::AutoCrossfade {
            if in_xfade_zone {
                let sr = self.sample_rate.max(1);
                let eff_ms = if dur > position_ms {
                    ((dur - position_ms) as u64).clamp(50, auto_ms)
                } else {
                    auto_ms
                };
                let rem_frames = (eff_ms * sr as u64) / 1000;
                let cur_frame = self.crossfade.current_frame.load(Ordering::Relaxed);
                self.crossfade.total_frames.store(cur_frame + rem_frames, Ordering::Release);
                return self.active_deck_mut().seek(position_ms);
            } else {
                self.abort_active_crossfade();
                self.sync_planned_index_to_current();
                return self.active_deck_mut().seek(position_ms);
            }
        } else if !in_xfade_zone
            && (self.crossfade_completed_flag.load(Ordering::Acquire)
                || self.crossfade_target_id.load(Ordering::Acquire) >= 0)
        {
            self.abort_active_crossfade();
            self.sync_planned_index_to_current();
        }
        self.active_deck_mut().seek(position_ms)
    }
}

