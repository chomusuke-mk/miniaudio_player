//! Multi-Input Capture & Auto-Ducking Domain Manager (`InputManager`).
//!
//! Encapsulates an N-channel multi-capture matrix (symmetric to `OutputManager`).
//! Governs hardware capture nodes, real-time voice RMS detector,
//! sidechain auto-ducking dynamics processors, and low-latency direct monitoring summation.

use std::ffi::CString;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::api::types::{RustAudioInput, RustAudioInputConfig};
use crate::core::capture::DeviceCaptureNode;
use crate::core::renderer::AntiPopState;
use crate::dsp::ducking::AutoDucker;
use crate::sync::MonotonicInstant as Instant;

/// Short smoothstep micro-fade (~2.6 ms at 48 kHz) applied around capture underruns and recovery.
const CAPTURE_ANTI_POP_FADE_FRAMES: usize = 128;

/// Short smoothstep crossfade (~1.3 ms at 48 kHz) applied across clock-drift overrun trims.
const CAPTURE_TRIM_XFADE_FRAMES: usize = 64;

/// Computes adaptive `(target_cushion_frames, max_jitter_frames)` for a capture SPSC ring buffer.
///
/// When no large capture or output callback burst has been observed and no underrun escalation has
/// occurred, preserves the tight baseline low-latency live-edge window (`<= 3 * frame_count` frames).
/// Under bursty OS capture (Android AAudio, Linux USB/BT PipeWire, CoreAudio, WASAPI, Web) or
/// output-paced refill bursts, expands cleanly to absorb both swings plus jitter headroom.
#[inline]
pub fn adaptive_capture_window_frames(
    sample_rate: u32,
    frame_count: usize,
    observed_capture_burst: usize,
    observed_output_burst: usize,
    underrun_headroom: usize,
    ring_capacity_frames: usize,
) -> (usize, usize) {
    let sr = sample_rate.max(8000) as usize;
    let fc = frame_count.max(1);
    let effective_burst = observed_capture_burst.max(observed_output_burst);
    if effective_burst == 0 && underrun_headroom == 0 {
        let base_max = (fc * 3).max(256);
        let max_jitter = if ring_capacity_frames > 0 {
            base_max.min((ring_capacity_frames * 3) / 4).max(fc)
        } else {
            base_max
        };
        return (fc.min(max_jitter), max_jitter);
    }

    let jitter_margin = ((sr * 20) / 1000).max(512);
    let max_target = ((sr * 350) / 1000)
        .min((ring_capacity_frames / 3).max(fc))
        .max(fc);
    let target_cushion = effective_burst
        .saturating_add(jitter_margin)
        .saturating_add(underrun_headroom)
        .max(fc * 2)
        .min(max_target);
    let peak_swing = observed_capture_burst
        .max(fc)
        .saturating_add(observed_output_burst.max(fc))
        .saturating_add(jitter_margin);
    let max_cap = ((sr * 750) / 1000)
        .min((ring_capacity_frames * 3) / 4)
        .max(target_cushion.saturating_add(fc));
    let max_jitter = target_cushion
        .saturating_add(peak_swing)
        .max(fc * 3)
        .min(max_cap);
    (target_cushion, max_jitter)
}

/// Per-node adaptive capture jitter-buffer, priming, drift-trim, and anti-pop state.
#[derive(Debug, Clone)]
pub struct CaptureJitterState {
    /// Whether this node is backed by a live capture stream that should prime a cushion before draining.
    pub live_capture: bool,
    /// Whether the startup or post-underrun cushion has been primed for continuous draining.
    pub primed: bool,
    /// Last observed `frames_produced` count from the capture callback.
    pub last_seen_produced: u64,
    /// Last observed hardware route epoch (`notif == 2`) used to reset stale burst measurements.
    pub last_seen_reroute_epoch: u64,
    /// Peak observed capture burst in frames (from single callbacks, wake deltas, or OS hint).
    pub observed_capture_burst_frames: usize,
    /// Escalated extra jitter cushion in frames added after active capture underruns.
    pub underrun_headroom_frames: usize,
    /// Timestamp of the previous drain poll for single-wake burst estimation.
    pub last_polled_at: Option<Instant>,
    /// Timestamp when `frames_produced` last advanced.
    pub last_produced_at: Option<Instant>,
    /// Smoothstep anti-pop fade state preventing clicks on capture underruns and recovery.
    pub anti_pop: AntiPopState,
    /// Cumulative number of active capture underrun events detected on this node.
    pub underrun_events: u64,
    /// Cumulative number of jitter/clock-drift trim events performed on this node.
    pub trim_events: u64,
}

impl Default for CaptureJitterState {
    /// Creates an immediately-draining mock/non-live state suitable for deterministic unit tests.
    fn default() -> Self {
        Self {
            live_capture: false,
            primed: true,
            last_seen_produced: 0,
            last_seen_reroute_epoch: 0,
            observed_capture_burst_frames: 0,
            underrun_headroom_frames: 0,
            last_polled_at: None,
            last_produced_at: None,
            anti_pop: AntiPopState::default(),
            underrun_events: 0,
            trim_events: 0,
        }
    }
}

impl CaptureJitterState {
    /// Creates jitter-buffer state for a live hardware/Web capture node seeded with
    /// `initial_period_hint_frames`.
    pub fn for_live_capture(initial_period_hint_frames: usize) -> Self {
        Self {
            live_capture: true,
            primed: false,
            last_seen_produced: 0,
            last_seen_reroute_epoch: 0,
            observed_capture_burst_frames: initial_period_hint_frames,
            underrun_headroom_frames: 0,
            last_polled_at: None,
            last_produced_at: None,
            anti_pop: AntiPopState {
                need_fade_in: true,
                ..AntiPopState::default()
            },
            underrun_events: 0,
            trim_events: 0,
        }
    }
}

/// Reads interleaved frames from `chunk`, downmixes them to mono scaled by `mic_vol`,
/// writes them into `dst`, and returns the number of frames written.
#[inline]
fn read_chunk_mono_scaled(
    chunk: &rtrb::chunks::ReadChunk<'_, f32>,
    node_ch: usize,
    mic_vol: f32,
    dst: &mut [f32],
) -> usize {
    let (s1, s2) = chunk.as_slices();
    let total_samples = s1.len() + s2.len();
    let frames_read = (total_samples / node_ch).min(dst.len());
    if frames_read == 0 {
        return 0;
    }
    if node_ch == 1 {
        let n1 = s1.len().min(frames_read);
        for (out, &src) in dst[..n1].iter_mut().zip(&s1[..n1]) {
            *out = src * mic_vol;
        }
        let rem = (frames_read - n1).min(s2.len());
        for (out, &src) in dst[n1..n1 + rem].iter_mut().zip(&s2[..rem]) {
            *out = src * mic_vol;
        }
    } else {
        let inv_ch = mic_vol / node_ch as f32;
        let mut iter = s1.iter().chain(s2.iter());
        for out in &mut dst[..frames_read] {
            let mut sum = 0.0f32;
            for _ in 0..node_ch {
                if let Some(&s) = iter.next() {
                    sum += s;
                }
            }
            *out = sum * inv_ch;
        }
    }
    frames_read
}

/// Concrete active capture hardware node instance.
pub struct ActiveInputNode {
    /// Requested logical device identifier (`"AUTO"` or OS endpoint ID).
    pub device_id: String,
    /// Resolved physical OS capture device identifier.
    pub resolved_id: String,
    /// Per-input volume, ducking, and monitoring configuration.
    pub config: RustAudioInputConfig,
    /// Underlying hardware capture device node.
    pub capture_node: Box<DeviceCaptureNode>,
    /// Lock-free SPSC ring buffer consumer receiving captured PCM frames.
    pub consumer: rtrb::Consumer<f32>,
    /// Sidechain auto-ducker envelope processor for this input node.
    pub ducker: AutoDucker,
    /// Preallocated mono scratch buffer holding the drained live-edge audio frames.
    pub scratch_buffer: Vec<f32>,
    /// Adaptive jitter cushion, priming, drift-trim, and anti-pop state.
    pub jitter: CaptureJitterState,
}

/// Pre-opened physical capture changes staged off `map-engine-clock`.
pub struct PreparedInputs {
    /// Desired declarative input configurations from the caller.
    pub desired_inputs: Vec<RustAudioInput>,
    /// Target `(device_id, resolved_id, config)` entries to retain or update.
    pub updates: Vec<(String, String, RustAudioInputConfig)>,
    /// Newly opened capture nodes ready to be swapped into `active_inputs`.
    pub new_nodes: Vec<ActiveInputNode>,
}

/// Domain manager governing multi-input capture, RMS detection, auto-ducking, and direct monitoring.
pub struct InputManager {
    /// Active capture hardware input nodes.
    pub active_inputs: Vec<ActiveInputNode>,
    /// Declarative configurations of requested inputs.
    pub inputs: Vec<RustAudioInput>,
    /// Preallocated scratch envelope buffer for arbitrated auto-ducking.
    pub ducking_envelope: Vec<f32>,
    /// Preallocated scratch envelope buffer for per-node ducking calculations.
    pub node_envelope: Vec<f32>,
    /// Audio sample rate in Hz.
    pub sample_rate: u32,
    /// Output channel count.
    pub channels: usize,
    /// Active output refill burst hint in frames used to size capture jitter cushions symmetrically.
    output_burst_hint_frames: usize,
}

impl ActiveInputNode {
    /// Drains up to `frame_count` capture audio frames into `self.scratch_buffer` using an adaptive
    /// jitter cushion, click-free crossfade drift trimming, and smoothstep anti-pop underrun handling.
    fn drain_live_edge_to_scratch(&mut self, frame_count: usize, output_burst_hint_frames: usize) {
        if frame_count == 0 {
            return;
        }
        if self.scratch_buffer.len() < frame_count {
            self.scratch_buffer.resize(frame_count, 0.0);
        }

        let now = Instant::now();
        let sr = self.capture_node.sample_rate.max(8000) as usize;
        let node_ch = (self.capture_node.channels as usize).max(1);
        let cap_frames = (self.capture_node.buffer_capacity_samples / node_ch).max(frame_count);
        let max_burst_cap = (cap_frames / 4).min((sr * 250) / 1000).max(512);
        let underrun_step = ((sr * 20) / 1000).max(512);
        let max_underrun_headroom = ((sr * 160) / 1000).max(underrun_step);

        // Reset stale burst measurements after a hardware route change (`notif == 2`).
        let cur_reroute = self.capture_node.reroute_epoch.load(Ordering::Acquire);
        if cur_reroute != self.jitter.last_seen_reroute_epoch {
            self.jitter.last_seen_reroute_epoch = cur_reroute;
            self.jitter.observed_capture_burst_frames = 0;
            self.jitter.underrun_headroom_frames = 0;
            self.jitter.last_seen_produced = self.capture_node.frames_produced.load(Ordering::Relaxed);
            if self.jitter.live_capture {
                self.jitter.primed = false;
            }
        }

        // Measure peak callback bursts and single-wake producer deltas (ignoring initial startup lag).
        let prev_poll = self.jitter.last_polled_at.replace(now);
        let produced = self.capture_node.frames_produced.load(Ordering::Relaxed);
        let delta_produced = produced.saturating_sub(self.jitter.last_seen_produced) as usize;
        if delta_produced > 0 {
            self.jitter.last_seen_produced = produced;
            self.jitter.last_produced_at = Some(now);
            if prev_poll
                .map(|t| now.saturating_duration_since(t) <= Duration::from_millis(120))
                .unwrap_or(false)
            {
                self.jitter.observed_capture_burst_frames = self
                    .jitter
                    .observed_capture_burst_frames
                    .max(delta_produced.min(max_burst_cap));
            }
            let cb_max = self.capture_node.max_callback_frames.load(Ordering::Relaxed) as usize;
            if cb_max > 0 {
                self.jitter.observed_capture_burst_frames = self
                    .jitter
                    .observed_capture_burst_frames
                    .max(cb_max.min(max_burst_cap));
            }
        }

        let is_actively_producing = self
            .jitter
            .last_produced_at
            .map(|t| now.saturating_duration_since(t) <= Duration::from_millis(500))
            .unwrap_or(false);

        let effective_output_burst = if self.jitter.live_capture || produced > 0 {
            output_burst_hint_frames
        } else {
            0
        };
        let (target_cushion_frames, max_jitter_frames) = adaptive_capture_window_frames(
            self.capture_node.sample_rate,
            frame_count,
            self.jitter.observed_capture_burst_frames,
            effective_output_burst,
            self.jitter.underrun_headroom_frames,
            cap_frames,
        );

        let mut available_frames = self.consumer.slots() / node_ch;
        let mic_vol = self.config.volume.max(0.0);

        // Prime live capture streams to target_cushion before draining so frame 0 has headroom.
        if !self.jitter.primed {
            let prime_threshold = target_cushion_frames
                .max(frame_count)
                .min(max_jitter_frames.saturating_sub(frame_count).max(frame_count));
            if available_frames < prime_threshold {
                self.jitter.anti_pop.emit_silence_or_fade_out(
                    &mut self.scratch_buffer[..frame_count],
                    frame_count,
                    1,
                    CAPTURE_ANTI_POP_FADE_FRAMES,
                );
                return;
            }
            self.jitter.primed = true;
            self.jitter.anti_pop.need_fade_in = true;
        }

        // Trim excess backlog smoothly down to target_cushion + frame_count (never to zero!).
        let keep_frames = target_cushion_frames.saturating_add(frame_count);
        let mut xfade_head = [0.0f32; CAPTURE_TRIM_XFADE_FRAMES];
        let mut xfade_len = 0usize;
        if available_frames > max_jitter_frames && available_frames > keep_frames {
            let stale_frames = available_frames - keep_frames;
            let mut remaining_to_discard = stale_frames;
            if !self.jitter.anti_pop.output_silenced {
                let capture_head_frames = stale_frames.min(CAPTURE_TRIM_XFADE_FRAMES);
                let head_samples = capture_head_frames * node_ch;
                if head_samples > 0 {
                    if let Ok(chunk) = self.consumer.read_chunk(head_samples) {
                        xfade_len = read_chunk_mono_scaled(
                            &chunk,
                            node_ch,
                            mic_vol,
                            &mut xfade_head[..capture_head_frames],
                        );
                        chunk.commit_all();
                        remaining_to_discard = remaining_to_discard.saturating_sub(xfade_len);
                    }
                }
            }
            let discard_samples = remaining_to_discard * node_ch;
            if discard_samples > 0 {
                if let Ok(chunk) = self.consumer.read_chunk(discard_samples) {
                    chunk.commit_all();
                }
            }
            self.jitter.trim_events = self.jitter.trim_events.saturating_add(1);
            available_frames = self.consumer.slots() / node_ch;
        }

        let frames_to_read = available_frames.min(frame_count);
        let to_read = frames_to_read * node_ch;
        let mut actual_frames = 0usize;
        if to_read > 0 {
            if let Ok(chunk) = self.consumer.read_chunk(to_read) {
                actual_frames = read_chunk_mono_scaled(
                    &chunk,
                    node_ch,
                    mic_vol,
                    &mut self.scratch_buffer[..frames_to_read],
                );
                chunk.commit_all();
            }
        }

        if actual_frames == 0 {
            if self.jitter.live_capture && is_actively_producing {
                self.jitter.underrun_events = self.jitter.underrun_events.saturating_add(1);
                self.jitter.underrun_headroom_frames =
                    (self.jitter.underrun_headroom_frames + underrun_step)
                        .min(max_underrun_headroom);
                self.jitter.primed = false;
            }
            self.jitter.anti_pop.emit_silence_or_fade_out(
                &mut self.scratch_buffer[..frame_count],
                frame_count,
                1,
                CAPTURE_ANTI_POP_FADE_FRAMES,
            );
            return;
        }

        if xfade_len > 0 {
            let blend_frames = xfade_len.min(actual_frames);
            let denom = blend_frames as f32;
            for (f, &head) in xfade_head.iter().enumerate().take(blend_frames) {
                let u = (f + 1) as f32 / denom;
                let w = AntiPopState::smoothstep(u);
                self.scratch_buffer[f] = head * (1.0 - w) + self.scratch_buffer[f] * w;
            }
        }

        if actual_frames < frame_count {
            if self.jitter.anti_pop.need_fade_in {
                let fade_frames = actual_frames.min(CAPTURE_ANTI_POP_FADE_FRAMES);
                let denom = fade_frames.max(1) as f32;
                for (f, sample) in self.scratch_buffer.iter_mut().enumerate().take(fade_frames) {
                    let u = f as f32 / denom;
                    *sample *= AntiPopState::smoothstep(u);
                }
                self.jitter.anti_pop.need_fade_in = false;
            }
            self.jitter.anti_pop.smooth_partial_tail(
                &mut self.scratch_buffer[..frame_count],
                actual_frames,
                1,
                CAPTURE_ANTI_POP_FADE_FRAMES,
            );
            if self.jitter.live_capture && is_actively_producing {
                self.jitter.underrun_events = self.jitter.underrun_events.saturating_add(1);
                self.jitter.underrun_headroom_frames =
                    (self.jitter.underrun_headroom_frames + underrun_step)
                        .min(max_underrun_headroom);
                self.jitter.primed = false;
            }
        } else {
            self.jitter.anti_pop.apply_fade_in_and_track(
                &mut self.scratch_buffer[..frame_count],
                frame_count,
                1,
                CAPTURE_ANTI_POP_FADE_FRAMES,
            );
        }
    }
}

/// Mixes mono frame slice `src[..frame_count]` evenly across all `channels` interleaved in `dst`
/// scaled by `gain`.
#[inline]
fn mix_mono_frames_into_interleaved(
    src: &[f32],
    dst: &mut [f32],
    frame_count: usize,
    channels: usize,
    gain: f32,
) {
    let max_samples = dst.len();
    for (f, &sample) in src.iter().take(frame_count).enumerate() {
        let val = sample * gain;
        let out_idx = f * channels;
        for c in 0..channels {
            if out_idx + c < max_samples {
                dst[out_idx + c] += val;
            }
        }
    }
}

impl InputManager {
    /// Default preallocated scratch buffer size in frames to avoid RT heap reallocations.
    const DEFAULT_SCRATCH_FRAMES: usize = 8192;

    /// Creates a new `InputManager` with the specified `sample_rate` and `channels` count.
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        crate::map_log!(4, "[INPUT] Initialized InputManager (sr={}, ch={})", sample_rate, channels);
        Self {
            active_inputs: Vec::new(),
            inputs: Vec::new(),
            ducking_envelope: vec![1.0; Self::DEFAULT_SCRATCH_FRAMES],
            node_envelope: vec![1.0; Self::DEFAULT_SCRATCH_FRAMES],
            sample_rate,
            channels,
            output_burst_hint_frames: 0,
        }
    }

    /// Updates the active output refill burst hint (in frames) so capture jitter cushions stay
    /// large enough to survive output-paced multi-chunk refill loops without starving.
    #[inline]
    pub fn set_output_burst_hint_frames(&mut self, frames: usize) {
        self.output_burst_hint_frames = frames;
    }

    // =========================================================================
    // Multi-Input Management Commands
    // =========================================================================

    /// Resolves a requested `device_id` (`"AUTO"` or specific ID) to a physical OS capture device endpoint ID.
    pub fn resolve_physical_input_id(device_id: &str) -> Option<String> {
        if device_id == "AUTO" || device_id == "auto" || device_id.is_empty() {
            match crate::bridge::ffi::safe_enumerate_capture_devices() {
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
                        crate::map_log!(
                            2,
                            "[INPUT] No physical capture device found while resolving '{}'",
                            device_id
                        );
                    }
                    found
                }
                Err(code) => {
                    crate::map_log!(
                        2,
                        "[INPUT] Failed to enumerate capture devices for '{}' (code={})",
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

    /// Returns whether `map_capture_device_create` should receive a NULL selector (`pDeviceID == NULL`)
    /// so the OS backend manages system-default routing directly.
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

    /// Returns whether any active capture node has stopped or failed.
    #[inline]
    pub fn has_stopped_node(&self) -> bool {
        self.active_inputs
            .iter()
            .any(|n| !n.capture_node.is_running() || n.capture_node.is_failed())
    }

    /// Returns `(device_id, resolved_id)` keys for all currently running capture nodes.
    pub fn current_device_keys(&self) -> Vec<(String, String)> {
        self.active_inputs
            .iter()
            .filter(|n| n.capture_node.is_running() && !n.capture_node.is_failed())
            .map(|n| (n.device_id.clone(), n.resolved_id.clone()))
            .collect()
    }

    /// Applies the ducking configuration from `config` (or disabled defaults) to `ducker`.
    fn apply_ducker_params(ducker: &mut AutoDucker, config: &RustAudioInputConfig) {
        if let Some(ref d) = config.ducking {
            ducker.set_params(
                d.enabled,
                d.ducking_db,
                d.threshold_db,
                d.attack_ms,
                d.hold_ms,
                d.release_ms,
            );
        } else {
            ducker.set_params(false, -14.0, -30.0, 30.0, 250.0, 400.0);
        }
    }

    /// Deduplicates and resolves requested `inputs` to physical endpoint IDs, optionally using
    /// `pre_resolved_auto_id` to avoid redundant device enumeration.
    fn resolve_effective_configs(
        inputs: &[RustAudioInput],
        pre_resolved_auto_id: Option<String>,
    ) -> Vec<(RustAudioInput, String)> {
        let current_auto_def =
            pre_resolved_auto_id.or_else(|| Self::resolve_physical_input_id("AUTO"));
        let mut effective_configs: Vec<(RustAudioInput, String)> = Vec::new();

        // 1. Prioritize AUTO inputs first
        for inp in inputs {
            if inp.device_id == "AUTO" {
                let auto_res_id = current_auto_def
                    .clone()
                    .unwrap_or_else(|| "AUTO".to_string());
                if !effective_configs.iter().any(|(_, r)| r == &auto_res_id) {
                    effective_configs.push((inp.clone(), auto_res_id));
                }
            }
        }

        // 2. Add specific physical devices whose endpoints are not already claimed by AUTO
        for inp in inputs {
            if inp.device_id != "AUTO" {
                if let Some(res_id) = Self::resolve_physical_input_id(&inp.device_id) {
                    let already_claimed = effective_configs.iter().any(|(c, r)| {
                        r == &res_id
                            || (c.device_id == "AUTO" && current_auto_def.as_ref() == Some(&res_id))
                    });
                    if !already_claimed {
                        effective_configs.push((inp.clone(), res_id));
                    }
                }
            }
        }

        effective_configs
    }

    /// Opens and starts a physical capture device node for `inp` at `sample_rate` using `target_resolved_id`.
    ///
    /// # Errors
    /// Returns an error string if creating the underlying [`DeviceCaptureNode`] fails.
    fn open_physical_input_node(
        sample_rate: u32,
        device_trigger: Option<Arc<(Mutex<bool>, Condvar)>>,
        inp: &RustAudioInput,
        target_resolved_id: &str,
    ) -> Result<ActiveInputNode, String> {
        crate::map_log!(
            3,
            "[INPUT] Opening physical capture node '{}' (resolved='{}', sr={})",
            inp.device_id,
            target_resolved_id,
            sample_rate
        );
        let c_dev = if Self::should_use_os_default_selector(&inp.device_id, target_resolved_id) {
            None
        } else {
            CString::new(target_resolved_id).ok()
        };

        let (capture_node, consumer) =
            DeviceCaptureNode::new_with_trigger(
                sample_rate,
                1,
                512,
                c_dev.as_deref(),
                device_trigger,
            )
            .map_err(|e| {
                crate::map_log!(
                    1,
                    "[INPUT] Failed to create capture device '{}' (resolved='{}', code={})",
                    inp.device_id,
                    target_resolved_id,
                    e
                );
                format!("Failed to create capture device: code {}", e)
            })?;

        if let Err(code) = capture_node.start() {
            crate::map_log!(
                2,
                "[INPUT] Failed to start capture node '{}' (resolved='{}', code={})",
                inp.device_id,
                target_resolved_id,
                code
            );
        }

        let mut ducker = AutoDucker::new(sample_rate);
        Self::apply_ducker_params(&mut ducker, &inp.config);

        let initial_period_hint_frames = capture_node.initial_period_hint_frames;
        Ok(ActiveInputNode {
            device_id: inp.device_id.clone(),
            resolved_id: target_resolved_id.to_string(),
            config: inp.config.clone(),
            capture_node,
            consumer,
            ducker,
            scratch_buffer: vec![0.0; Self::DEFAULT_SCRATCH_FRAMES],
            jitter: CaptureJitterState::for_live_capture(initial_period_hint_frames),
        })
    }

    /// Resolves and opens newly requested capture hardware devices in `inputs` off `map-engine-clock`,
    /// reusing any endpoints already present in `existing_open` at `sample_rate` with optional `pre_resolved_auto_id`.
    ///
    /// # Errors
    /// Returns an error string if opening any newly required capture device fails.
    pub fn prepare_inputs_off_rt(
        sample_rate: u32,
        device_trigger: Option<Arc<(Mutex<bool>, Condvar)>>,
        existing_open: &[(String, String)],
        inputs: Vec<RustAudioInput>,
        pre_resolved_auto_id: Option<String>,
    ) -> Result<PreparedInputs, String> {
        crate::map_log!(
            3,
            "[INPUT] Preparing {} requested inputs off-RT (existing_open={})",
            inputs.len(),
            existing_open.len()
        );
        let effective_configs = Self::resolve_effective_configs(&inputs, pre_resolved_auto_id);
        let mut updates = Vec::with_capacity(effective_configs.len());
        let mut new_nodes = Vec::new();

        for (inp, target_resolved_id) in effective_configs {
            let already_open = existing_open.iter().any(|(dev_id, res_id)| {
                dev_id == &inp.device_id
                    && (res_id == &target_resolved_id
                        || (cfg!(target_arch = "wasm32")
                            && dev_id == "AUTO"
                            && res_id == "AUTO"
                            && target_resolved_id == "default"))
            });
            updates.push((
                inp.device_id.clone(),
                target_resolved_id.clone(),
                inp.config.clone(),
            ));
            if !already_open {
                new_nodes.push(Self::open_physical_input_node(
                    sample_rate,
                    device_trigger.clone(),
                    &inp,
                    &target_resolved_id,
                )?);
            }
        }

        crate::map_log!(
            4,
            "[INPUT] Prepared inputs batch (updates={}, new_nodes={})",
            updates.len(),
            new_nodes.len()
        );

        Ok(PreparedInputs {
            desired_inputs: inputs,
            updates,
            new_nodes,
        })
    }

    /// Swaps pre-opened capture nodes from `batch` into `active_inputs` in O(N), returning evicted nodes
    /// so OS device teardown runs on caller / `map-reaper`.
    pub fn apply_prepared_inputs(&mut self, batch: PreparedInputs) -> Vec<ActiveInputNode> {
        self.inputs = batch.desired_inputs;
        let mut kept = Vec::with_capacity(self.active_inputs.len() + batch.new_nodes.len());
        let mut evicted = Vec::new();

        for mut node in self.active_inputs.drain(..) {
            let healthy = node.capture_node.is_running() && !node.capture_node.is_failed();
            if let Some((_, target_res_id, cfg)) = healthy.then(|| {
                batch.updates.iter().find(|(dev_id, res_id, _)| {
                    *dev_id == node.device_id
                        && (*res_id == node.resolved_id
                            || (cfg!(target_arch = "wasm32")
                                && *dev_id == "AUTO"
                                && node.resolved_id == "AUTO"
                                && *res_id == "default"))
                })
            }).flatten() {
                node.resolved_id = target_res_id.clone();
                node.config = cfg.clone();
                Self::apply_ducker_params(&mut node.ducker, cfg);
                kept.push(node);
            } else {
                node.capture_node.is_active.store(false, std::sync::atomic::Ordering::Release);
                evicted.push(node);
            }
        }

        for new_node in batch.new_nodes {
            let dup = kept
                .iter()
                .any(|n| n.resolved_id == new_node.resolved_id && n.device_id == new_node.device_id);
            if dup {
                evicted.push(new_node);
            } else {
                kept.push(new_node);
            }
        }

        self.active_inputs = kept;
        crate::map_log!(
            3,
            "[INPUT] Applied prepared inputs (active={}, evicted={})",
            self.active_inputs.len(),
            evicted.len()
        );
        evicted
    }

    /// Configures runtime parameters (`config`) for an active capture node identified by `device_id`
    /// without reopening hardware.
    ///
    /// # Errors
    /// Returns an error string if no configured or active input matches `device_id`.
    pub fn configure_input(
        &mut self,
        device_id: String,
        config: RustAudioInputConfig,
    ) -> Result<(), String> {
        if let Some(inp) = self.inputs.iter_mut().find(|n| n.device_id == device_id) {
            inp.config = config.clone();
        }

        if let Some(node) = self
            .active_inputs
            .iter_mut()
            .find(|n| n.device_id == device_id)
        {
            node.config = config.clone();
            Self::apply_ducker_params(&mut node.ducker, &config);
            crate::map_log!(
                3,
                "[INPUT] Configured active input '{}' (vol={}, monitor_direct={}, ducking={})",
                device_id,
                config.volume,
                config.monitor_direct,
                config.ducking.as_ref().is_some_and(|d| d.enabled)
            );
            Ok(())
        } else if self.inputs.iter().any(|n| n.device_id == device_id) {
            crate::map_log!(
                3,
                "[INPUT] Updated desired config for pending input '{}'",
                device_id
            );
            Ok(())
        } else {
            crate::map_log!(2, "[INPUT] configure_input: device_id '{}' not found", device_id);
            Err(format!(
                "Input with device_id {} not found",
                device_id
            ))
        }
    }

    /// Returns a snapshot of the currently active inputs.
    pub fn current_inputs(&self) -> Vec<RustAudioInput> {
        self.inputs.clone()
    }

    // =========================================================================
    // Real-Time Audio Processing
    // =========================================================================

    /// Processes multi-input capture and sidechain auto-ducking without an external envelope.
    pub fn process(&mut self, music_buffer: &mut [f32], scratch_voice_out: &mut [f32]) {
        self.process_with_external_duck(music_buffer, scratch_voice_out, None);
    }

    /// Processes multi-input capture:
    /// - Drains lock-free SPSC consumer queues into per-node scratch buffers.
    /// - Scales by per-input capture volume.
    /// - Computes sidechain Auto-Ducking arbitrated via `min()` with `external_duck_envelope`.
    /// - Accumulates pure voice into `scratch_voice_out` unconditionally (for `AudioOutputSource::VoiceOnly`).
    /// - Applies arbitrated ducking envelope to `music_buffer` without compounding across mics or manual ducking.
    /// - Injects direct monitoring voice audio into `music_buffer` for nodes with `monitor_direct == true`.
    pub fn process_with_external_duck(
        &mut self,
        music_buffer: &mut [f32],
        scratch_voice_out: &mut [f32],
        external_duck_envelope: Option<&[f32]>,
    ) {
        let frame_count = music_buffer.len() / self.channels;
        let sample_count = music_buffer.len();

        scratch_voice_out.fill(0.0);

        if self.active_inputs.is_empty() {
            if let Some(ext) = external_duck_envelope {
                let n = frame_count.min(ext.len());
                for (k, &g) in ext.iter().enumerate().take(n) {
                    if (g - 1.0).abs() > 1e-4 {
                        for c in 0..self.channels {
                            music_buffer[k * self.channels + c] *= g;
                        }
                    }
                }
            }
            return;
        }

        if self.ducking_envelope.len() < frame_count {
            self.ducking_envelope.resize(frame_count, 1.0);
            self.node_envelope.resize(frame_count, 1.0);
        }
        let mut any_ducking = false;
        if let Some(ext) = external_duck_envelope {
            let n = frame_count.min(ext.len());
            self.ducking_envelope[..n].copy_from_slice(&ext[..n]);
            if n < frame_count {
                self.ducking_envelope[n..frame_count].fill(1.0);
            }
            any_ducking = true;
        } else {
            self.ducking_envelope[..frame_count].fill(1.0);
        }

        let output_burst_hint = self.output_burst_hint_frames;
        for node in &mut self.active_inputs {
            node.drain_live_edge_to_scratch(frame_count, output_burst_hint);

            // Sidechain auto-ducking with multi-microphone + external manual arbitration (taking maximum attenuation / minimum gain)
            if let Some(ref ducking) = node.config.ducking {
                if ducking.enabled {
                    any_ducking = true;
                    node.ducker.compute_gain_envelope(
                        &node.scratch_buffer[..frame_count],
                        &mut self.node_envelope[..frame_count],
                    );
                    for k in 0..frame_count {
                        self.ducking_envelope[k] = self.ducking_envelope[k].min(self.node_envelope[k]);
                    }
                }
            }

            // Unconditional Voice Only bus accumulation (pure voice audio at capture volume)
            let voice_out_len = scratch_voice_out.len().min(sample_count);
            mix_mono_frames_into_interleaved(
                &node.scratch_buffer,
                &mut scratch_voice_out[..voice_out_len],
                frame_count,
                self.channels,
                1.0,
            );
        }

        // Apply arbitrated ducking envelope to music bus ONLY (maximum attenuation, never cascading across mics)
        if any_ducking {
            for k in 0..frame_count {
                let g = self.ducking_envelope[k];
                if (g - 1.0).abs() > 1e-4 {
                    for c in 0..self.channels {
                        music_buffer[k * self.channels + c] *= g;
                    }
                }
            }
        }

        // Direct pass-through monitoring: inject voice into master mix (music_buffer / super_flow) AFTER music ducking
        for node in &self.active_inputs {
            if node.config.monitor_direct {
                let mon_vol = node.config.monitor_volume.max(0.0);
                let music_out_len = music_buffer.len().min(sample_count);
                mix_mono_frames_into_interleaved(
                    &node.scratch_buffer,
                    &mut music_buffer[..music_out_len],
                    frame_count,
                    self.channels,
                    mon_vol,
                );
            }
        }
    }

    /// Returns whether any active input ducker is currently attenuating the music bus.
    #[inline]
    pub fn is_ducking_active(&self) -> bool {
        self.active_inputs.iter().any(|n| n.ducker.is_ducking())
    }

    /// Returns the highest instantaneous RMS signal level in dB across all active microphone inputs.
    #[inline]
    pub fn last_rms_db(&self) -> f32 {
        self.active_inputs
            .iter()
            .map(|n| n.ducker.last_rms_db())
            .fold(-100.0f32, |acc, val| acc.max(val))
    }
}
