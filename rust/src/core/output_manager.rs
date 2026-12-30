//! Symmetrical Multi-Output, Live Recording & Visualizer Manager (`OutputManager`).
//!
//! Orchestrates N physical audio output destinations (speakers, external DACs, headphones),
//! live disk recording with selective source capture, and 10-band DF2T spectrum visualizer.

use std::ffi::CString;
use std::os::raw::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use crate::sync::MonotonicInstant as Instant;

use crate::api::types::{AudioOutputSource, RustAudioOutput};
use crate::bridge::ffi::{
    map_device_create, map_device_destroy, map_device_start,
    MapDeviceContext,
};
use crate::core::recording::LiveRecorder;
use crate::core::renderer::{AntiPopState, PcmRendererHeader};
use crate::core::tap::{create_tap_pair, TapBusRegistry, TapRtMatrix};
use crate::dsp::visualizer::{Visualizer, VisualizerData};
use crate::map_log;
use crate::sync::seqlock::CachePaddedSeqlock;

/// Short smoothstep micro-fade (~2.6 ms at 48 kHz) applied around hardware ring underruns.
const OUTPUT_ANTI_POP_FADE_FRAMES: usize = 128;

/// Platform default for releasing idle hardware output streams when no audio is active.
///
/// Enabled on Android so an idle `AAudio` stream (`PLAYER_TYPE_AAUDIO`, listed in AOSP's
/// `UNDUCKABLE_PLAYER_TYPES`) does not stay in `PLAYER_STATE_STARTED` and force Android's
/// `PlaybackActivityMonitor` to reject framework ducking and dispatch
/// `AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK` when notifications arrive.
pub const DEFAULT_AUTO_STANDBY_OUTPUTS: bool = cfg!(target_os = "android");

/// Silence/inactivity grace period before idle physical output streams enter standby.
///
/// Covers Android's 64-200 ms AAudio ring cushion plus anti-pop fade-out so short sounds
/// drain completely without truncation or clicks.
pub const OUTPUT_IDLE_STANDBY_DELAY: Duration = Duration::from_millis(450);

/// Lock-free coordination state for off-RT idle hardware output standby and wake transitions.
pub struct OutputStandbyControl {
    /// Whether idle output streams automatically enter standby after [`OUTPUT_IDLE_STANDBY_DELAY`].
    pub auto_standby_enabled: AtomicBool,
    /// Whether declarative outputs are intentionally suspended with zero open OS hardware handles.
    pub in_standby: AtomicBool,
    /// Edge flag raised by `map-engine-clock` asking `HardwareDeviceSupervisor` to suspend idle outputs.
    pub standby_requested: AtomicBool,
    /// Safety-net edge flag raised when audio becomes active while outputs are still in standby.
    pub wake_requested: AtomicBool,
    /// `activity_epoch` captured when `standby_requested` was raised to reject stale requests.
    pub standby_requested_epoch: AtomicU64,
    /// Monotonic epoch bumped whenever output-activating operations begin.
    pub activity_epoch: AtomicU64,
    /// Count of in-flight output-activating operations (e.g. `play`, `play_effect`).
    pub active_ops: AtomicUsize,
}

impl OutputStandbyControl {
    /// Creates a new standby controller initialized with `auto_standby_enabled`.
    pub fn new(auto_standby_enabled: bool) -> Self {
        Self {
            auto_standby_enabled: AtomicBool::new(auto_standby_enabled),
            in_standby: AtomicBool::new(false),
            standby_requested: AtomicBool::new(false),
            wake_requested: AtomicBool::new(false),
            standby_requested_epoch: AtomicU64::new(0),
            activity_epoch: AtomicU64::new(0),
            active_ops: AtomicUsize::new(0),
        }
    }

    /// Returns whether automatic idle output standby is enabled.
    #[inline]
    pub fn is_auto_standby_enabled(&self) -> bool {
        self.auto_standby_enabled.load(Ordering::Acquire)
    }

    /// Enables or disables automatic idle output standby.
    #[inline]
    pub fn set_auto_standby_enabled(&self, enabled: bool) {
        self.auto_standby_enabled.store(enabled, Ordering::Release);
        if !enabled {
            self.standby_requested.store(false, Ordering::Release);
        }
    }

    /// Returns whether outputs are currently in intentional idle standby.
    #[inline]
    pub fn is_in_standby(&self) -> bool {
        self.in_standby.load(Ordering::Acquire)
    }

    /// Records new output activity and cancels any pending standby request.
    #[inline]
    pub fn bump_activity(&self) {
        self.activity_epoch.fetch_add(1, Ordering::AcqRel);
        self.standby_requested.store(false, Ordering::Release);
    }
}

/// RAII guard preventing idle output standby while an audio-activating call is in flight.
pub struct OutputActivityGuard {
    ctrl: Arc<OutputStandbyControl>,
}

impl OutputActivityGuard {
    /// Marks an output-activating operation as in flight until the returned guard is dropped.
    pub fn enter(ctrl: Arc<OutputStandbyControl>) -> Self {
        ctrl.active_ops.fetch_add(1, Ordering::AcqRel);
        ctrl.bump_activity();
        Self { ctrl }
    }
}

impl Drop for OutputActivityGuard {
    fn drop(&mut self) {
        self.ctrl.active_ops.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Returns the target steady-state hardware output ring cushion (in PCM frames) for
/// `sample_rate` (Hz) and `period_frames`.
///
/// Explicit low-latency periods (`<= 512` frames) preserve short 3-period cushions (~16–32 ms);
/// standard media periods keep a 40–70 ms shock-absorber cushion (wider on Android to absorb
/// big.LITTLE / GC / UI scheduling jitter without drifting against the DAC hardware clock).
#[inline]
pub fn target_output_cushion_frames(sample_rate: u32, period_frames: usize) -> usize {
    let sr = sample_rate.max(8000) as usize;
    let period = period_frames.clamp(64, 8192);
    if period <= 512 {
        period * 3
    } else {
        #[cfg(target_os = "android")]
        {
            (period * 3).max((sr * 64) / 1000).min((sr * 200) / 1000)
        }
        #[cfg(not(target_os = "android"))]
        {
            (period * 2).max((sr * 40) / 1000).min((sr * 160) / 1000)
        }
    }
}

/// Computes an adaptive hardware ring cushion (in PCM frames) sized to absorb the larger of the
/// baseline low-latency cushion and twice the observed OS/Bluetooth callback burst plus jitter headroom,
/// plus any escalated underrun margin, clamped safely within half the ring buffer (and at most 400 ms).
#[inline]
pub fn adaptive_output_cushion_frames(
    sample_rate: u32,
    base_cushion: usize,
    observed_burst: usize,
    underrun_headroom: usize,
    ring_capacity_frames: usize,
) -> usize {
    let sr = sample_rate.max(8000) as usize;
    let max_cushion = (ring_capacity_frames / 2)
        .min((sr * 400) / 1000)
        .max(base_cushion);
    let burst_cushion = if observed_burst > base_cushion / 2 {
        let jitter_margin = ((sr * 25) / 1000).max(512);
        observed_burst
            .saturating_mul(2)
            .saturating_add(jitter_margin)
    } else {
        base_cushion
    };
    base_cushion
        .max(burst_cushion)
        .saturating_add(underrun_headroom)
        .min(max_cushion)
}

/// Live hardware output queue telemetry returned by [`OutputManager::poll_live_output_cushion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveOutputCushion {
    /// Minimum currently queued PCM frames across active live hardware devices.
    pub min_queued_frames: usize,
    /// Adaptive target cushion frames required to cover active OS/Bluetooth bursts without underruns.
    pub target_cushion_frames: usize,
}

/// Real-time safe audio renderer reading from an SPSC ring buffer for an active output device.
#[repr(C)]
pub struct OutputDeviceRenderer {
    /// C-compatible function pointer header invoked by miniaudio playback callbacks.
    pub header: PcmRendererHeader,
    /// Lock-free SPSC ring buffer consumer feeding interleaved PCM frames to the hardware device.
    pub consumer: rtrb::Consumer<f32>,
    /// Interleaved channel count expected by the hardware output stream.
    pub channels: usize,
    /// Optional condition-variable trigger notified on device disconnect or stop notifications.
    pub device_trigger: Option<Arc<(Mutex<bool>, Condvar)>>,
    /// Monotonic counter of PCM frames requested by OS hardware audio callbacks.
    pub frames_consumed: Arc<AtomicU64>,
    /// Cumulative number of active-audio underrun transitions observed at hardware callbacks.
    pub underrun_events: Arc<AtomicU64>,
    /// Maximum single-callback `frame_count` observed since device start or last hardware reroute.
    pub max_callback_frames: Arc<AtomicU64>,
    /// Monotonic epoch incremented on hardware route changes (`notif == 2`) so stale burst sizing resets.
    pub reroute_epoch: Arc<AtomicU64>,
    /// True once at least one frame has been read from the output ring buffer.
    pub has_received_audio: bool,
    /// Smoothstep fade state preventing clicks on output ring underruns and recovery.
    pub anti_pop: AntiPopState,
}

unsafe impl Send for OutputDeviceRenderer {}

/// C trampoline forwarding miniaudio playback render requests to [`OutputDeviceRenderer::render_pcm`].
///
/// # Safety
/// `ptr` must point to a valid [`OutputDeviceRenderer`] and `output` must be writable for at least
/// `count * (*ptr).channels` `f32` samples.
pub unsafe extern "C" fn output_device_render_trampoline(
    ptr: *mut c_void,
    output: *mut f32,
    count: usize,
) {
    if ptr.is_null() || output.is_null() || count == 0 {
        return;
    }
    let r = &mut *(ptr as *mut OutputDeviceRenderer);
    let total_samples = count * r.channels;
    let out_slice = unsafe { std::slice::from_raw_parts_mut(output, total_samples) };
    r.render_pcm(out_slice);
}

/// C trampoline handling miniaudio device lifecycle notifications (`notif == 1` stopped, `notif == 2` rerouted)
/// for the [`OutputDeviceRenderer`] at `ptr`.
///
/// # Safety
/// `ptr` must be null or point to a valid [`OutputDeviceRenderer`].
pub unsafe extern "C" fn output_device_notif_trampoline(ptr: *mut c_void, notif: i32) {
    if ptr.is_null() {
        return;
    }
    let r = &mut *(ptr as *mut OutputDeviceRenderer);
    if notif == 2 {
        r.max_callback_frames.store(0, Ordering::Relaxed);
        r.reroute_epoch.fetch_add(1, Ordering::Release);
    }
    if notif == 1 || notif == 2 {
        if let Some(ref trig) = r.device_trigger {
            let (lock, cvar) = &**trig;
            if let Ok(mut flag) = lock.lock() {
                *flag = true;
                cvar.notify_one();
            }
        }
    }
}

impl OutputDeviceRenderer {
    /// Pulls whole-frame aligned PCM frames from the SPSC ring buffer into `out_slice`, applying
    /// short smoothstep micro-fades and tracking underrun transitions when the ring starves.
    #[inline]
    pub fn render_pcm(&mut self, out_slice: &mut [f32]) {
        let total_samples = out_slice.len();
        if total_samples == 0 {
            return;
        }
        let ch = self.channels.max(1);
        let frame_count = total_samples / ch;
        if frame_count == 0 {
            out_slice.fill(0.0);
            return;
        }

        self.frames_consumed
            .fetch_add(frame_count as u64, Ordering::Relaxed);
        self.max_callback_frames
            .fetch_max(frame_count as u64, Ordering::Relaxed);

        let aligned_total = frame_count * ch;
        let to_read = (self.consumer.slots().min(aligned_total) / ch) * ch;
        let mut read_frames = 0usize;
        if to_read > 0 {
            if let Ok(chunk) = self.consumer.read_chunk(to_read) {
                let (s1, s2) = chunk.as_slices();
                let n1 = s1.len();
                out_slice[..n1].copy_from_slice(s1);
                if !s2.is_empty() {
                    out_slice[n1..to_read].copy_from_slice(s2);
                }
                chunk.commit_all();
                read_frames = to_read / ch;
            }
        }

        let frame_slice = &mut out_slice[..aligned_total];
        if read_frames == frame_count {
            self.has_received_audio = true;
            self.anti_pop.apply_fade_in_and_track(
                frame_slice,
                frame_count,
                ch,
                OUTPUT_ANTI_POP_FADE_FRAMES,
            );
        } else if read_frames > 0 {
            self.has_received_audio = true;
            if !self.anti_pop.output_silenced {
                self.underrun_events.fetch_add(1, Ordering::Relaxed);
            }
            if self.anti_pop.need_fade_in {
                self.anti_pop.apply_fade_in_and_track(
                    &mut frame_slice[..read_frames * ch],
                    read_frames,
                    ch,
                    OUTPUT_ANTI_POP_FADE_FRAMES,
                );
            }
            self.anti_pop.smooth_partial_tail(
                frame_slice,
                read_frames,
                ch,
                OUTPUT_ANTI_POP_FADE_FRAMES,
            );
        } else {
            if self.has_received_audio && !self.anti_pop.output_silenced {
                self.underrun_events.fetch_add(1, Ordering::Relaxed);
            }
            self.anti_pop.emit_silence_or_fade_out(
                frame_slice,
                frame_count,
                ch,
                OUTPUT_ANTI_POP_FADE_FRAMES,
            );
        }

        if aligned_total < total_samples {
            out_slice[aligned_total..].fill(0.0);
        }
    }
}

/// Symmetrical active physical audio device managed by miniaudio.
pub struct ActiveOutputDevice {
    /// Requested logical device identifier (`"AUTO"` or OS endpoint ID).
    pub device_id: String,
    /// Resolved physical OS playback endpoint identifier.
    pub resolved_id: String,
    /// Audio bus routed to this physical output destination.
    pub source: AudioOutputSource,
    /// Raw pointer to the native miniaudio playback device context.
    pub device_ctx: *mut MapDeviceContext,
    /// Raw pointer to the heap-allocated [`OutputDeviceRenderer`].
    pub renderer_ptr: *mut c_void,
    /// Lock-free SPSC ring buffer producer pushing rendered PCM frames to this device.
    pub producer: rtrb::Producer<f32>,
    /// Total ring buffer slot capacity in interleaved `f32` samples.
    pub buffer_capacity: usize,
    /// Shared monotonic frame consumption counter updated by [`OutputDeviceRenderer`].
    pub frames_consumed: Arc<AtomicU64>,
    /// Shared hardware underrun transition counter updated by [`OutputDeviceRenderer`].
    pub underrun_events: Arc<AtomicU64>,
    /// Shared maximum callback period observed by [`OutputDeviceRenderer`].
    pub max_callback_frames: Arc<AtomicU64>,
    /// Shared hardware reroute epoch incremented when miniaudio switches output routes.
    pub reroute_epoch: Arc<AtomicU64>,
    /// Last `frames_consumed` value observed by `map-engine-clock`.
    pub last_seen_consumed: u64,
    /// Last `reroute_epoch` value observed by `map-engine-clock`.
    pub last_seen_reroute_epoch: u64,
    /// Last `underrun_events` count observed by `map-engine-clock`.
    pub last_seen_underruns: u64,
    /// Peak callback or wake burst frames observed on the current hardware route.
    pub observed_burst_frames: usize,
    /// Additional cushion headroom escalated after active hardware underruns.
    pub underrun_headroom_frames: usize,
    /// Monotonic timestamp of the previous `poll_live_output_cushion` call.
    pub last_polled_at: Option<Instant>,
    /// Monotonic timestamp when `frames_consumed` last changed.
    pub last_consumed_at: Option<Instant>,
}

unsafe impl Send for ActiveOutputDevice {}
unsafe impl Sync for ActiveOutputDevice {}

impl ActiveOutputDevice {
    /// Returns whether the underlying physical output device is currently running.
    #[inline]
    pub fn is_running(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            true
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.device_ctx.is_null()
                || unsafe { crate::bridge::ffi::map_device_is_started(self.device_ctx) != 0 }
        }
    }
}

impl Drop for ActiveOutputDevice {
    /// Destroys the native miniaudio device context and frees the associated [`OutputDeviceRenderer`].
    fn drop(&mut self) {
        map_log!(
            4,
            "[OUTPUT_MGR] Destroying physical output device '{}' (resolved='{}', source={:?})",
            self.device_id,
            self.resolved_id,
            self.source
        );
        if !self.device_ctx.is_null() {
            unsafe {
                map_device_destroy(self.device_ctx);
            }
            self.device_ctx = std::ptr::null_mut();
        }
        if !self.renderer_ptr.is_null() {
            unsafe {
                drop(Box::from_raw(self.renderer_ptr as *mut OutputDeviceRenderer));
            }
            self.renderer_ptr = std::ptr::null_mut();
        }
    }
}

/// Pre-opened physical output changes staged off `map-engine-clock`.
pub struct PreparedOutputs {
    /// Desired declarative output configurations requested by the caller.
    pub desired_outputs: Vec<RustAudioOutput>,
    /// Target `(device_id, resolved_id, source)` tuples to retain or reconcile.
    pub keep_keys: Vec<(String, String, i32)>,
    /// Newly opened physical output devices ready to be swapped into `active_devices`.
    pub new_devices: Vec<ActiveOutputDevice>,
}

/// Active recording handles extracted atomically from `OutputManager` for off-clock finalization.
pub struct DetachedRecording {
    /// Destination file path for the finalized recording.
    pub path: String,
    /// Background disk writer [`LiveRecorder`] instance.
    pub recorder: LiveRecorder,
    /// Detached SPSC ring buffer producer whose drop signals EOF to the writer thread.
    pub producer: Option<rtrb::Producer<f32>>,
    /// Total number of recorded interleaved samples.
    pub sample_count: u64,
    /// Total recorded duration in milliseconds.
    pub duration_ms: u64,
    /// Number of frames dropped due to recording ring-buffer backpressure.
    pub dropped_frames: u64,
}

/// Domain manager governing output routing, live selective disk recording, and visualizer.
pub struct OutputManager {
    /// Declarative configurations of requested outputs.
    pub outputs: Vec<RustAudioOutput>,
    /// Active physical device instances (each running its own decoupled miniaudio callback).
    pub active_devices: Vec<ActiveOutputDevice>,
    /// Device change trigger notification primitive.
    pub device_trigger: Option<Arc<(Mutex<bool>, Condvar)>>,

    // =========================================================================
    // Recording Subsystem (first-class, with source selection)
    // =========================================================================
    /// Active background disk recorder handle when a recording session is in progress.
    pub live_recorder: Option<LiveRecorder>,
    /// Lock-free SPSC ring buffer producer feeding PCM frames to the active recorder.
    pub record_producer: Option<rtrb::Producer<f32>>,
    /// Audio bus source selected for live disk recording.
    pub recording_source: AudioOutputSource,
    /// Atomic flag indicating whether live recording is currently active.
    pub is_recording: Arc<AtomicBool>,
    /// Atomic counter of frames successfully enqueued into the recording buffer.
    pub recorded_frames: Arc<AtomicU64>,
    /// Atomic counter of frames dropped due to recording ring-buffer overflow.
    pub recording_dropped_frames: Arc<AtomicU64>,
    /// Output file path of the active recording session.
    pub recording_path: Option<String>,
    /// Tracks whether an asynchronous recording failure has already been reported and handled.
    recording_error_reported: bool,

    // =========================================================================
    // Visualizer Subsystem (first-class)
    // =========================================================================
    /// Real-time 10-band DF2T bandpass spectrum and VU visualizer analyzer.
    pub visualizer: Visualizer,
    /// Atomic flag controlling whether visualizer FFT computation is active.
    pub visualizer_enabled: Arc<AtomicBool>,
    /// Atomic [`AudioOutputSource`] discriminant selecting which bus feeds the visualizer.
    pub visualizer_source: Arc<AtomicU8>,
    /// Cache-padded seqlock publishing the latest [`VisualizerData`] snapshot wait-free.
    pub visualizer_seqlock: Arc<CachePaddedSeqlock<VisualizerData>>,

    // =========================================================================
    // Multi-Bus Audio Tap Matrix (Lock-free Push Broadcast & Zero-Alloc Pull)
    // =========================================================================
    /// Real-time push matrix broadcasting audio buses to registered tap consumers.
    tap_rt: TapRtMatrix,
    /// Shared tap bus registry used by FFI/Dart tap consumers off the RT thread.
    pub tap_registry: Arc<TapBusRegistry>,

    /// Whether playback automatically pauses when the OS default audio output device changes.
    pub pause_on_device_change: Arc<AtomicBool>,
    /// Lock-free state coordinating off-RT idle hardware output standby and wake transitions.
    pub standby_ctrl: Arc<OutputStandbyControl>,
    /// Master engine sample rate in Hz.
    pub sample_rate: u32,
    /// Master engine channel count.
    pub channels: usize,
    /// Configured engine/device audio period size in PCM frames.
    pub period_size: u32,
    /// Maximum observed hardware callback burst (in frames) across currently live outputs.
    last_live_output_burst_frames: usize,
}

impl Drop for OutputManager {
    /// Stops active taps/recording and releases all physical output devices on drop.
    fn drop(&mut self) {
        self.dispose();
    }
}

impl OutputManager {
    /// Creates a new `OutputManager` for the specified `sample_rate`, `channels` count,
    /// `period_size` (frames), and optional `device_trigger` condvar notification primitive.
    pub fn new(
        sample_rate: u32,
        channels: usize,
        period_size: u32,
        device_trigger: Option<Arc<(Mutex<bool>, Condvar)>>,
    ) -> Self {
        let effective_period = if period_size > 0 { period_size } else { 1024 };
        map_log!(
            3,
            "[OUTPUT_MGR] Initialized OutputManager (sr={}, ch={}, period={})",
            sample_rate,
            channels,
            effective_period
        );
        let (tap_rt, tap_registry) = create_tap_pair(sample_rate, channels);
        Self {
            outputs: Vec::new(),
            active_devices: Vec::new(),
            device_trigger,
            live_recorder: None,
            record_producer: None,
            recording_source: AudioOutputSource::All,
            is_recording: Arc::new(AtomicBool::new(false)),
            recorded_frames: Arc::new(AtomicU64::new(0)),
            recording_dropped_frames: Arc::new(AtomicU64::new(0)),
            recording_path: None,
            recording_error_reported: false,
            visualizer: Visualizer::new(channels, sample_rate),
            visualizer_enabled: Arc::new(AtomicBool::new(false)),
            visualizer_source: Arc::new(AtomicU8::new(AudioOutputSource::All as u8)),
            visualizer_seqlock: Arc::new(CachePaddedSeqlock::new(VisualizerData::default())),
            tap_rt,
            tap_registry,
            pause_on_device_change: Arc::new(AtomicBool::new(false)),
            standby_ctrl: Arc::new(OutputStandbyControl::new(DEFAULT_AUTO_STANDBY_OUTPUTS)),
            sample_rate,
            channels,
            period_size: effective_period,
            last_live_output_burst_frames: 0,
        }
    }

    // =========================================================================
    // Symmetrical Output Hardware Management
    // =========================================================================

    /// Resolves a requested `device_id` (`"AUTO"` or specific ID) to a physical OS playback device endpoint ID.
    pub fn resolve_physical_output_id(device_id: &str) -> Option<String> {
        if device_id == "AUTO" || device_id == "auto" || device_id.is_empty() {
            match crate::bridge::ffi::safe_enumerate_playback_devices() {
                Ok(devs) => {
                    let mut found = None;
                    for d in &devs {
                        if d.is_default != 0 && d.is_auto == 0 {
                            found = Some(crate::api::types::c_buf_to_string(&d.effective_id));
                            break;
                        }
                    }
                    if found.is_none() {
                        for d in &devs {
                            if d.is_auto == 0 {
                                found = Some(crate::api::types::c_buf_to_string(&d.effective_id));
                                break;
                            }
                        }
                    }
                    if found.is_none() {
                        map_log!(
                            2,
                            "[OUTPUT_MGR] No physical playback device found while resolving '{}'",
                            device_id
                        );
                    }
                    found
                }
                Err(code) => {
                    map_log!(
                        2,
                        "[OUTPUT_MGR] Failed to enumerate playback devices for '{}' (code={})",
                        device_id,
                        code
                    );
                    None
                }
            }
        } else {
            Some(device_id.to_string())
        }
    }

    /// Returns whether `map_device_create` should receive a NULL selector (`pDeviceID == NULL`)
    /// so the OS backend manages system-default routing directly.
    ///
    /// Android (AAudio), Linux (PulseAudio/PipeWire without `PA_STREAM_DONT_MOVE`, ALSA `"default"`),
    /// and iOS (`AVAudioSession`) open `"AUTO"` with `NULL`; Windows (WASAPI) and macOS (CoreAudio)
    /// pass the resolved physical endpoint ID while `map_os_device_watcher` + `HardwareDeviceSupervisor`
    /// perform leak-free, zero-acoustic-leak hot-swaps off the OS callback thread.
    #[inline]
    pub fn should_use_os_default_selector(device_id: &str, target_resolved_id: &str) -> bool {
        target_resolved_id == "AUTO"
            || (device_id == "AUTO"
                && cfg!(any(
                    target_os = "android",
                    target_os = "linux",
                    target_os = "ios"
                )))
    }

    /// Stores initial declarative `outputs` without opening physical hardware devices.
    pub fn set_outputs_standby_initial(&mut self, outputs: Vec<RustAudioOutput>) {
        let has_outputs = !outputs.is_empty();
        self.outputs = outputs;
        self.active_devices.clear();
        self.standby_ctrl
            .in_standby
            .store(has_outputs, Ordering::Release);
        map_log!(
            3,
            "[OUTPUT_MGR] Initialized {} declarative output(s) in idle standby (no OS stream opened)",
            self.outputs.len()
        );
    }

    /// Returns whether any active physical output device has transitioned out of the started state.
    #[inline]
    pub fn has_stopped_device(&self) -> bool {
        if self.standby_ctrl.is_in_standby() {
            return false;
        }
        self.active_devices.iter().any(|dev| !dev.is_running())
    }

    /// Returns lightweight descriptors `(device_id, resolved_id, source)` for all running open devices.
    pub fn current_device_keys(&self) -> Vec<(String, String, i32)> {
        self.active_devices
            .iter()
            .filter(|dev| dev.is_running())
            .map(|dev| (dev.device_id.clone(), dev.resolved_id.clone(), dev.source as i32))
            .collect()
    }

    /// Deduplicates and resolves requested `outputs` to physical endpoint IDs, optionally reusing
    /// `pre_resolved_auto_id` to avoid redundant device enumeration.
    fn resolve_effective_configs(
        outputs: &[RustAudioOutput],
        pre_resolved_auto_id: Option<String>,
    ) -> Vec<(RustAudioOutput, String)> {
        let current_auto_def =
            pre_resolved_auto_id.or_else(|| Self::resolve_physical_output_id("AUTO"));
        let mut effective_configs: Vec<(RustAudioOutput, String)> = Vec::new();

        // 1. Prioritize AUTO outputs first
        for cfg in outputs {
            if cfg.device_id == "AUTO" {
                let auto_res_id = current_auto_def
                    .clone()
                    .unwrap_or_else(|| "AUTO".to_string());
                if !effective_configs.iter().any(|(_, r)| r == &auto_res_id) {
                    effective_configs.push((cfg.clone(), auto_res_id));
                }
            }
        }

        // 2. Add specific physical devices whose endpoints are not already claimed by AUTO
        for cfg in outputs {
            if cfg.device_id != "AUTO" {
                if let Some(res_id) = Self::resolve_physical_output_id(&cfg.device_id) {
                    let already_claimed = effective_configs.iter().any(|(c, r)| {
                        r == &res_id
                            || (c.device_id == "AUTO" && current_auto_def.as_ref() == Some(&res_id))
                    });
                    if !already_claimed {
                        effective_configs.push((cfg.clone(), res_id));
                    }
                }
            }
        }

        effective_configs
    }

    /// Opens and starts a physical playback device for `cfg` at `sample_rate`, `channels`, and `period_size`,
    /// attaching `device_trigger` and targeting `target_resolved_id`.
    fn open_physical_device(
        sample_rate: u32,
        channels: usize,
        period_size: u32,
        device_trigger: Option<Arc<(Mutex<bool>, Condvar)>>,
        cfg: &RustAudioOutput,
        target_resolved_id: &str,
    ) -> Option<ActiveOutputDevice> {
        map_log!(
            3,
            "[OUTPUT_MGR:CREATE:START] Opening new physical output device '{}' (target resolved '{}', source={:?})...",
            cfg.device_id,
            target_resolved_id,
            AudioOutputSource::from(cfg.source)
        );
        let ch = channels.max(1);
        let effective_period = period_size.clamp(64, 8192);
        let base_prefill = target_output_cushion_frames(sample_rate, effective_period as usize);
        #[cfg(target_arch = "wasm32")]
        let buffer_capacity = (sample_rate as usize * ch / 2).max(base_prefill * ch * 2);
        #[cfg(not(target_arch = "wasm32"))]
        let buffer_capacity = (sample_rate as usize * ch * 2).max(base_prefill * ch * 2);
        #[allow(unused_mut)]
        let (mut prod, cons) = rtrb::RingBuffer::new(buffer_capacity);
        let frames_consumed = Arc::new(AtomicU64::new(0));
        let underrun_events = Arc::new(AtomicU64::new(0));
        let max_callback_frames = Arc::new(AtomicU64::new(0));
        let reroute_epoch = Arc::new(AtomicU64::new(0));
        let renderer = Box::new(OutputDeviceRenderer {
            header: PcmRendererHeader {
                render_fn: output_device_render_trampoline,
                notif_fn: output_device_notif_trampoline,
            },
            consumer: cons,
            channels: ch,
            device_trigger,
            frames_consumed: frames_consumed.clone(),
            underrun_events: underrun_events.clone(),
            max_callback_frames: max_callback_frames.clone(),
            reroute_epoch: reroute_epoch.clone(),
            has_received_audio: false,
            anti_pop: AntiPopState::default(),
        });
        let renderer_ptr = Box::into_raw(renderer);

        let dev_c = if Self::should_use_os_default_selector(&cfg.device_id, target_resolved_id) {
            None
        } else {
            CString::new(target_resolved_id).ok()
        };
        let dev_ptr = dev_c
            .as_ref()
            .map(|c| c.as_ptr())
            .unwrap_or(std::ptr::null());

        let mut dev_res = 0;
        let t_create = Instant::now();
        let ctx = unsafe {
            map_device_create(
                sample_rate,
                ch as u32,
                effective_period,
                dev_ptr,
                renderer_ptr as *mut c_void,
                &mut dev_res,
            )
        };

        map_log!(
            3,
            "[OUTPUT_MGR:CREATE:DONE] map_device_create returned result={} (ctx={:?}) in {}ms",
            dev_res,
            ctx,
            t_create.elapsed().as_millis()
        );

        if !ctx.is_null() && dev_res == 0 {
            #[cfg(target_arch = "wasm32")]
            let initial_burst = 0usize;
            // Pre-fill native hardware ring with an adaptive silence cushion seeded from the
            // backend period hint so large Bluetooth A2DP bursts start cushioned without clicks.
            #[cfg(not(target_arch = "wasm32"))]
            let initial_burst = {
                let hw_hint =
                    unsafe { crate::bridge::ffi::map_device_get_callback_period_hint_frames(ctx) }
                        as usize;
                let initial_burst = hw_hint.min((sample_rate.max(8000) as usize * 120) / 1000);
                let cap_frames = buffer_capacity / ch;
                let prefill_frames = adaptive_output_cushion_frames(
                    sample_rate,
                    base_prefill,
                    initial_burst,
                    0,
                    cap_frames,
                );
                let prefill_samples = (prefill_frames * ch).min(prod.slots());
                if prefill_samples > 0 {
                    if let Ok(mut chunk) = prod.write_chunk(prefill_samples) {
                        let (s1, s2) = chunk.as_mut_slices();
                        s1.fill(0.0);
                        s2.fill(0.0);
                        chunk.commit_all();
                    }
                }
                initial_burst
            };
            let t_start = Instant::now();
            let start_res = unsafe { map_device_start(ctx) };
            if start_res != 0 {
                map_log!(
                    2,
                    "[OUTPUT_MGR:START:WARN] map_device_start returned code={} for '{}' in {}ms",
                    start_res,
                    target_resolved_id,
                    t_start.elapsed().as_millis()
                );
            } else {
                map_log!(
                    3,
                    "[OUTPUT_MGR:START:DONE] map_device_start succeeded in {}ms",
                    t_start.elapsed().as_millis()
                );
            }
            Some(ActiveOutputDevice {
                device_id: cfg.device_id.clone(),
                resolved_id: target_resolved_id.to_string(),
                source: AudioOutputSource::from(cfg.source),
                device_ctx: ctx,
                renderer_ptr: renderer_ptr as *mut c_void,
                producer: prod,
                buffer_capacity,
                frames_consumed,
                underrun_events,
                max_callback_frames,
                reroute_epoch,
                last_seen_consumed: 0,
                last_seen_reroute_epoch: 0,
                last_seen_underruns: 0,
                observed_burst_frames: initial_burst,
                underrun_headroom_frames: 0,
                last_polled_at: None,
                last_consumed_at: None,
            })
        } else {
            map_log!(
                1,
                "[OUTPUT_MGR:CREATE:FAIL] Failed to open physical device '{}' (code {})",
                target_resolved_id,
                dev_res
            );
            unsafe {
                drop(Box::from_raw(renderer_ptr));
            }
            None
        }
    }

    /// Resolves and opens any newly needed physical output devices for `outputs` completely outside
    /// `map-engine-clock`, using `sample_rate`, `channels`, `period_size`, `device_trigger`,
    /// `existing_open` keys, and optional `pre_resolved_auto_id`.
    pub fn prepare_outputs_off_rt(
        sample_rate: u32,
        channels: usize,
        period_size: u32,
        device_trigger: Option<Arc<(Mutex<bool>, Condvar)>>,
        existing_open: &[(String, String, i32)],
        outputs: Vec<RustAudioOutput>,
        pre_resolved_auto_id: Option<String>,
    ) -> PreparedOutputs {
        map_log!(
            4,
            "[OUTPUT_MGR] Preparing {} requested outputs off-RT (existing_open={})",
            outputs.len(),
            existing_open.len()
        );
        let effective_configs = Self::resolve_effective_configs(&outputs, pre_resolved_auto_id);
        let keep_keys: Vec<(String, String, i32)> = effective_configs
            .iter()
            .map(|(c, r)| (c.device_id.clone(), r.clone(), c.source))
            .collect();

        let mut new_devices = Vec::new();
        for (cfg, target_resolved_id) in &effective_configs {
            let already_open = existing_open.iter().any(|(dev_id, res_id, src)| {
                res_id == target_resolved_id && dev_id == &cfg.device_id && *src == cfg.source
            });
            if !already_open {
                if let Some(dev) = Self::open_physical_device(
                    sample_rate,
                    channels,
                    period_size,
                    device_trigger.clone(),
                    cfg,
                    target_resolved_id,
                ) {
                    new_devices.push(dev);
                }
            }
        }

        PreparedOutputs {
            desired_outputs: outputs,
            keep_keys,
            new_devices,
        }
    }

    /// Swaps pre-opened devices from `batch` into `active_devices` in O(N) without touching OS APIs,
    /// returning displaced devices so the caller / `map-reaper` can drop them off-RT.
    pub fn apply_prepared_outputs(&mut self, batch: PreparedOutputs) -> Vec<ActiveOutputDevice> {
        self.outputs = batch.desired_outputs;
        let mut kept = Vec::with_capacity(self.active_devices.len() + batch.new_devices.len());
        let mut evicted = Vec::new();

        for dev in self.active_devices.drain(..) {
            let keep = dev.is_running()
                && batch.keep_keys.iter().any(|(dev_id, res_id, src)| {
                    *res_id == dev.resolved_id
                        && *dev_id == dev.device_id
                        && *src == (dev.source as i32)
                });
            if keep {
                kept.push(dev);
            } else {
                evicted.push(dev);
            }
        }

        for new_dev in batch.new_devices {
            let dup = kept.iter().any(|d| {
                d.resolved_id == new_dev.resolved_id
                    && d.device_id == new_dev.device_id
                    && d.source == new_dev.source
            });
            if dup {
                evicted.push(new_dev);
            } else {
                kept.push(new_dev);
            }
        }
        self.active_devices = kept;
        self.last_live_output_burst_frames = self
            .active_devices
            .iter()
            .map(|d| d.observed_burst_frames)
            .max()
            .unwrap_or(0);
        map_log!(
            3,
            "[OUTPUT_MGR] Applied prepared outputs (active={}, evicted={})",
            self.active_devices.len(),
            evicted.len()
        );
        evicted
    }

    /// Updates the active `outputs` and synchronizes physical audio devices.
    ///
    /// # Errors
    /// Currently always returns `Ok(())`; device open failures are logged and skipped individually.
    pub fn set_outputs(&mut self, outputs: Vec<RustAudioOutput>) -> Result<(), String> {
        let existing = self.current_device_keys();
        let batch = Self::prepare_outputs_off_rt(
            self.sample_rate,
            self.channels,
            self.period_size,
            self.device_trigger.clone(),
            &existing,
            outputs,
            None,
        );
        let evicted = self.apply_prepared_outputs(batch);
        drop(evicted);
        Ok(())
    }

    /// Tracks OS hardware callback consumption across open devices and computes the minimum
    /// queued PCM frames and adaptive target cushion needed to absorb observed OS/Bluetooth bursts
    /// without underruns, returning `None` when no live devices have consumed frames within 250 ms.
    pub fn poll_live_output_cushion(
        &mut self,
        now: Instant,
        base_target_cushion: usize,
    ) -> Option<LiveOutputCushion> {
        const LIVE_STALL_TIMEOUT_MS: u64 = 250;
        const WAKE_BURST_WINDOW_MS: u64 = 40;
        let ch = self.channels.max(1);
        let sr = self.sample_rate.max(8000) as usize;
        let underrun_step = ((sr * 25) / 1000).max(512);
        let max_underrun_headroom = ((sr * 200) / 1000).max(underrun_step);
        let mut min_queued: Option<usize> = None;
        let mut max_target = base_target_cushion;
        let mut max_live_burst = 0usize;

        for dev in &mut self.active_devices {
            let cur_reroute = dev.reroute_epoch.load(Ordering::Acquire);
            if cur_reroute != dev.last_seen_reroute_epoch {
                dev.last_seen_reroute_epoch = cur_reroute;
                dev.observed_burst_frames = 0;
                dev.underrun_headroom_frames = 0;
                dev.last_seen_underruns = dev.underrun_events.load(Ordering::Relaxed);
            }

            let prev_poll = dev.last_polled_at.replace(now);
            let cap_frames = (dev.buffer_capacity / ch).max(1);
            let max_burst_cap = (cap_frames / 4).min((sr * 200) / 1000).max(512);
            let consumed = dev.frames_consumed.load(Ordering::Relaxed);
            let delta_consumed = consumed.saturating_sub(dev.last_seen_consumed) as usize;
            if delta_consumed > 0 {
                dev.last_seen_consumed = consumed;
                dev.last_consumed_at = Some(now);
                // Measure single-wake bursts (including multiple sub-calls inside miniaudio's
                // resampler loop) as well as peak per-callback frame counts.
                if prev_poll
                    .map(|t| now.saturating_duration_since(t) <= Duration::from_millis(WAKE_BURST_WINDOW_MS))
                    .unwrap_or(false)
                {
                    dev.observed_burst_frames = dev
                        .observed_burst_frames
                        .max(delta_consumed.min(max_burst_cap));
                }
                let cb_max = dev.max_callback_frames.load(Ordering::Relaxed) as usize;
                if cb_max > 0 {
                    dev.observed_burst_frames = dev
                        .observed_burst_frames
                        .max(cb_max.min(max_burst_cap));
                }
            }

            let is_live = dev
                .last_consumed_at
                .map(|t| now.saturating_duration_since(t) <= Duration::from_millis(LIVE_STALL_TIMEOUT_MS))
                .unwrap_or(false);

            let underruns = dev.underrun_events.load(Ordering::Relaxed);
            if underruns > dev.last_seen_underruns {
                dev.last_seen_underruns = underruns;
                if is_live {
                    dev.underrun_headroom_frames =
                        (dev.underrun_headroom_frames + underrun_step).min(max_underrun_headroom);
                }
            }

            if is_live {
                let free_frames = dev.producer.slots() / ch;
                let queued_frames = cap_frames.saturating_sub(free_frames);
                let dev_target = adaptive_output_cushion_frames(
                    self.sample_rate,
                    base_target_cushion,
                    dev.observed_burst_frames,
                    dev.underrun_headroom_frames,
                    cap_frames,
                );
                min_queued = Some(match min_queued {
                    Some(cur) => cur.min(queued_frames),
                    None => queued_frames,
                });
                max_target = max_target.max(dev_target);
                max_live_burst = max_live_burst.max(dev.observed_burst_frames);
            }
        }

        self.last_live_output_burst_frames = if min_queued.is_some() {
            max_live_burst
        } else {
            0
        };

        min_queued.map(|q| LiveOutputCushion {
            min_queued_frames: q,
            target_cushion_frames: max_target,
        })
    }

    /// Returns the maximum observed hardware callback burst (in frames) across currently live outputs,
    /// or `0` when no hardware output device is actively consuming audio.
    #[inline]
    pub fn live_output_burst_hint_frames(&self) -> usize {
        self.last_live_output_burst_frames
    }

    /// Convenience wrapper returning only the minimum queued PCM frames among live devices.
    #[inline]
    pub fn poll_live_output_cushion_frames(&mut self, now: Instant) -> Option<usize> {
        self.poll_live_output_cushion(now, 0)
            .map(|c| c.min_queued_frames)
    }

    /// Returns cumulative active-audio hardware underrun transitions across all open devices.
    #[inline]
    pub fn total_output_underruns(&self) -> u64 {
        self.active_devices
            .iter()
            .map(|d| d.underrun_events.load(Ordering::Relaxed))
            .sum()
    }

    // =========================================================================
    // Selective Recording Subsystem
    // =========================================================================

    /// Installs a pre-opened `recorder` and ring-buffer `producer` for `path` and `source`
    /// without touching disk or spawning threads, returning any previously installed handles.
    pub fn attach_prepared_recording(
        &mut self,
        path: String,
        source: AudioOutputSource,
        recorder: LiveRecorder,
        producer: rtrb::Producer<f32>,
    ) -> (Option<LiveRecorder>, Option<rtrb::Producer<f32>>) {
        map_log!(
            3,
            "[OUTPUT_MGR] Recording started: path='{}', source={:?}",
            path,
            source
        );
        let prev_prod = self.record_producer.take();
        let prev_rec = self.live_recorder.take();
        self.live_recorder = Some(recorder);
        self.record_producer = Some(producer);
        self.recording_source = source;
        self.recording_path = Some(path);
        self.recorded_frames.store(0, Ordering::Release);
        self.recording_dropped_frames.store(0, Ordering::Release);
        self.recording_error_reported = false;
        self.is_recording.store(true, Ordering::Release);
        (prev_rec, prev_prod)
    }

    /// Wait-free poll for any asynchronous recording disk/finalize failure.
    pub fn poll_async_recording_error(&mut self) -> Option<String> {
        if self.recording_error_reported {
            return None;
        }
        let rec = self.live_recorder.as_ref()?;
        let msg = rec.poll_async_error()?;
        map_log!(1, "[OUTPUT_MGR] Asynchronous recording error: {}", msg);
        self.recording_error_reported = true;
        self.is_recording.store(false, Ordering::Release);
        Some(msg)
    }

    /// Extracts the active recording handles atomically without joining the writer thread.
    ///
    /// # Errors
    /// Returns an error string if no recording path or live recorder is currently active.
    pub fn detach_recording_for_stop(&mut self) -> Result<DetachedRecording, String> {
        self.is_recording.store(false, Ordering::Release);
        let producer = self.record_producer.take();
        let path = self.recording_path.take().ok_or_else(|| {
            map_log!(
                2,
                "[OUTPUT_MGR] detach_recording_for_stop called while no recording path was active"
            );
            "Recording was not active (code: -6)".to_string()
        })?;
        let recorder = self.live_recorder.take().ok_or_else(|| {
            map_log!(
                2,
                "[OUTPUT_MGR] detach_recording_for_stop called while live_recorder was uninitialized"
            );
            "Live recorder was not initialized (code: -6)".to_string()
        })?;
        let sample_count = self.recorded_frames.load(Ordering::Relaxed) * self.channels as u64;
        let duration_ms = (sample_count * 1000)
            / (self.sample_rate as u64 * self.channels as u64).max(1);
        let dropped_frames = self.recording_dropped_frames.load(Ordering::Relaxed);
        map_log!(
            3,
            "[OUTPUT_MGR] Detached recording for stop: path='{}', duration_ms={}, samples={}, dropped_frames={}",
            path,
            duration_ms,
            sample_count,
            dropped_frames
        );
        Ok(DetachedRecording {
            path,
            recorder,
            producer,
            sample_count,
            duration_ms,
            dropped_frames,
        })
    }

    /// Stops the active recording session and returns `(path, duration_ms, bytes_written, sample_count)`.
    ///
    /// # Errors
    /// Returns an error string if no recording is active or finalizing the output file fails.
    pub fn stop_recording(&mut self) -> Result<(String, u64, usize, u64), String> {
        let mut detached = self.detach_recording_for_stop()?;
        drop(detached.producer);
        let bytes_written = match detached.recorder.stop() {
            Ok(bytes) => bytes as usize,
            Err(e) => {
                map_log!(
                    1,
                    "[OUTPUT_MGR] Failed to finalize recording '{}': {}",
                    detached.path,
                    e
                );
                return Err(e);
            }
        };
        map_log!(
            3,
            "[OUTPUT_MGR] Stopped recording '{}': duration_ms={}, bytes_written={}, samples={}",
            detached.path,
            detached.duration_ms,
            bytes_written,
            detached.sample_count
        );
        Ok((
            detached.path,
            detached.duration_ms,
            bytes_written,
            detached.sample_count,
        ))
    }

    /// Returns whether live recording is actively capturing audio frames.
    #[inline]
    pub fn is_recording(&self) -> bool {
        self.is_recording.load(Ordering::Relaxed)
    }

    /// Returns the duration of the current recording session in milliseconds.
    #[inline]
    pub fn recorded_duration_ms(&self) -> u64 {
        let frames = self.recorded_frames.load(Ordering::Relaxed);
        (frames * 1000) / self.sample_rate.max(1) as u64
    }

    // =========================================================================
    // Visualizer & Configuration
    // =========================================================================

    /// Enables or disables real-time 10-band spectrum visualizer computation according to `enabled`.
    #[inline]
    pub fn set_visualizer_enabled(&mut self, enabled: bool) {
        map_log!(4, "[OUTPUT_MGR] Visualizer enabled={}", enabled);
        self.visualizer_enabled.store(enabled, Ordering::Release);
        self.visualizer.set_enabled(enabled);
        if !enabled {
            self.visualizer_seqlock.write(|d| *d = VisualizerData::default());
        }
    }

    /// Sets the audio `source` bus that feeds the real-time 10-band spectrum visualizer.
    #[inline]
    pub fn set_visualizer_source(&mut self, source: AudioOutputSource) {
        map_log!(4, "[OUTPUT_MGR] Visualizer source={:?}", source);
        self.visualizer_source.store(source as u8, Ordering::Release);
        self.visualizer.reset();
        self.visualizer_seqlock.write(|d| *d = VisualizerData::default());
    }

    /// Gets the current audio source bus feeding the visualizer.
    #[inline]
    pub fn visualizer_source(&self) -> AudioOutputSource {
        AudioOutputSource::from(self.visualizer_source.load(Ordering::Acquire) as i32)
    }

    /// Retrieves instantaneous visualizer metrics via lock-free seqlock reader.
    #[inline]
    pub fn get_visualizer_data(&self) -> VisualizerData {
        self.visualizer_seqlock.read()
    }

    /// Sets whether playback automatically pauses when the OS default audio output changes (`enabled`).
    #[inline]
    pub fn set_pause_on_device_change(&self, enabled: bool) {
        map_log!(4, "[OUTPUT_MGR] pause_on_device_change={}", enabled);
        self.pause_on_device_change.store(enabled, Ordering::Release);
    }

    // =========================================================================
    // Real-Time Audio Dispatch
    // =========================================================================

    /// Dispatches `frame_count` frames across `all_buffer`, `music_mix_buffer`, `active_buffer`,
    /// `standby_buffer`, and `voice_buffer` to all active physical devices, disk recording,
    /// visualizer, and multi-bus audio taps.
    pub fn dispatch(
        &mut self,
        all_buffer: &[f32],
        music_mix_buffer: &[f32],
        active_buffer: &[f32],
        standby_buffer: &[f32],
        voice_buffer: &[f32],
        frame_count: usize,
    ) {
        let sample_count = frame_count * self.channels;

        let select_source = |src: AudioOutputSource| -> &[f32] {
            match src {
                AudioOutputSource::All => all_buffer,
                AudioOutputSource::MusicMix => music_mix_buffer,
                AudioOutputSource::ActiveTrack => active_buffer,
                AudioOutputSource::StandbyTrack => standby_buffer,
                AudioOutputSource::VoiceOnly => voice_buffer,
            }
        };

        // 1. Symmetrical physical hardware outputs (each reads from its designated SPSC ring buffer)
        for dev in &mut self.active_devices {
            let src_slice = select_source(dev.source);
            let valid = src_slice.len().min(sample_count);
            let to_write = dev.producer.slots().min(valid);
            if to_write > 0 {
                if let Ok(mut chunk) = dev.producer.write_chunk(to_write) {
                    let (s1, s2) = chunk.as_mut_slices();
                    let n1 = s1.len();
                    s1.copy_from_slice(&src_slice[..n1]);
                    if !s2.is_empty() {
                        s2.copy_from_slice(&src_slice[n1..to_write]);
                    }
                    chunk.commit_all();
                }
            }
        }

        // 2. Live File Recorder (independent lock-free SPSC capture)
        if self.is_recording.load(Ordering::Relaxed) {
            if let Some(ref mut prod) = self.record_producer {
                let rec_slice = select_source(self.recording_source);
                let ch = self.channels.max(1);
                let valid = (rec_slice.len().min(sample_count) / ch) * ch;
                let to_write = (prod.slots().min(valid) / ch) * ch;
                let written_frames = (to_write / ch) as u64;
                if to_write > 0 {
                    if let Ok(mut chunk) = prod.write_chunk(to_write) {
                        let (s1, s2) = chunk.as_mut_slices();
                        let n1 = s1.len();
                        s1.copy_from_slice(&rec_slice[..n1]);
                        if !s2.is_empty() {
                            s2.copy_from_slice(&rec_slice[n1..to_write]);
                        }
                        chunk.commit_all();
                    }
                    self.recorded_frames.fetch_add(written_frames, Ordering::Relaxed);
                }
                let expected_frames = (valid / ch) as u64;
                if expected_frames > written_frames {
                    self.recording_dropped_frames
                        .fetch_add(expected_frames - written_frames, Ordering::Relaxed);
                }
            }
        }

        // 3. Compute 10-band DF2T bandpass spectrum for visualizer
        if self.visualizer_enabled.load(Ordering::Relaxed) {
            let vis_source = AudioOutputSource::from(
                self.visualizer_source.load(Ordering::Relaxed) as i32,
            );
            let vis_slice = select_source(vis_source);
            let valid = vis_slice.len().min(sample_count);
            self.visualizer.set_enabled(true);
            self.visualizer.process_frames(&vis_slice[..valid]);
            let vis_data = self.visualizer.get_data();
            self.visualizer_seqlock.write(|d| *d = vis_data);
        }

        // 4. Multi-Bus Lock-Free Audio Taps (idle ~0.27 ns via active_bus_mask atomic load)
        self.tap_rt.write_buses(
            [
                all_buffer,
                music_mix_buffer,
                active_buffer,
                standby_buffer,
                voice_buffer,
            ],
            sample_count,
        );
    }

    /// Stops all live recording sessions, shuts down taps, and releases all physical output audio devices.
    pub fn dispose(&mut self) {
        map_log!(
            3,
            "[OUTPUT_MGR] Disposing OutputManager (active_devices={}, recording={})",
            self.active_devices.len(),
            self.is_recording.load(Ordering::Relaxed)
        );
        self.tap_registry.shutdown();
        let _ = self.stop_recording();
        self.active_devices.clear();
    }
}
