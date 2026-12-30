//! Ultra-low-resource cross-platform audio player and DSP engine.
//!
//! Provides lock-free real-time audio playback, dual-deck streaming with crossfading,
//! a 64-voice polyphonic RAM sound effect pool with 3D spatialization and Doppler kinematics,
//! an ISO 266 10-band parametric equalizer, Freeverb algorithmic reverb, Sonic time-stretching,
//! ReplayGain loudness normalization, microphone capture with auto-ducking, multi-destination
//! output matrix (speakers, DJ cue pre-listening, live recording), and real-time 10-band visualizer.

#![cfg_attr(target_arch = "wasm32", feature(stdarch_wasm_atomic_wait))]

pub mod api;
pub mod bridge;
pub mod buffer;
pub mod core;
pub mod decoder;
pub mod dsp;
mod frb_generated; /* AUTO INJECTED BY flutter_rust_bridge. This line may not be accurate, and you can change it according to your needs. */
pub mod hls;
pub mod metadata;
pub mod net;
pub mod opfs;
pub mod sync;

pub use bridge::ffi::*;
pub use buffer::{
    BufferBackend, BufferError, BufferRange, ByteFetchTask, DemuxedStreamReader,
    MetadataStreamReader, RingStorage, StreamBuffer, StreamSession,
};
pub use core::*;
pub use dsp::analysis::*;

use std::sync::atomic::AtomicI32;

/// Global log level filter (0: none, 1: error, 2: warn, 3: info, 4: debug, 5: verbose).
pub static LOG_LEVEL: AtomicI32 = AtomicI32::new(0);

/// Diagnostic logging macro adhering to the global [`LOG_LEVEL`] filter.
///
/// Emits a tagged message to `stderr` when `$level` does not exceed [`LOG_LEVEL`],
/// formatting `$arg` via `format_args!`.
#[macro_export]
macro_rules! map_log {
    ($level:expr, $($arg:tt)*) => {
        if $crate::LOG_LEVEL.load(std::sync::atomic::Ordering::Relaxed) >= $level {
            let tag = match $level {
                1 => "ERROR",
                2 => "WARN",
                3 => "INFO",
                4 => "DEBUG",
                _ => "VERBOSE",
            };
            eprintln!("[miniaudio_player][{}] {}", tag, format_args!($($arg)*));
        }
    };
}
