//! 2D Circular Music Spatial Panner DSP Stage.
//!
//! Positions stereo music inside a normalized listener-centered unit disk `(x, y)`
//! using a dedicated DSP stage without mutating master volume or stereo balance:
//! - Progressive stereo-to-point-source focus as distance `r` increases from origin
//! - Constant-power interaural level difference (ILD) azimuth panning
//! - Fractional-sample interaural time difference (ITD, up to 0.65 ms)
//! - Head-shadow + rear-hemisphere + distance lowpass filtering
//! - Gentle calibrated distance & rear attenuation
//! - Smooth parameter interpolation, dormancy tracking, and bit-exact bypass when disabled

use std::f32::consts::{FRAC_PI_4, PI, SQRT_2};

/// Maximum circular delay buffer length in samples per channel (power of two).
///
/// 256 samples accommodates the maximum 0.65 ms ITD cleanly up to 384 kHz (`0.00065 * 384000 = 249.6`).
const MAX_DELAY_LEN: usize = 256;

/// Bitmask for fast ring-buffer indexing modulo [`MAX_DELAY_LEN`].
const DELAY_MASK: usize = MAX_DELAY_LEN - 1;

/// Maximum human head interaural time difference in seconds (~0.65 ms).
const MAX_ITD_SEC: f32 = 0.00065;

/// One-pole smoothing time constant in seconds (~15 ms) preventing clicks on drag/toggle.
const SMOOTH_TIME_SEC: f32 = 0.015;

/// Extra tail frames retained after signal drops to silence before declaring dormancy.
const DORMANCY_TAIL_MARGIN: usize = 64;

/// Configuration parameters for the 2D circular [`SpatialPanner`] stage.
///
/// Uses a listener-centered coordinate system constrained to the unit disk `x^2 + y^2 <= 1.0`:
/// - `x` in `[-1.0, 1.0]`: `-1.0` = hard Left, `0.0` = center, `+1.0` = hard Right.
/// - `y` in `[-1.0, 1.0]`: `+1.0` = directly Front, `0.0` = ear axis, `-1.0` = directly Behind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialPannerConfig {
    /// Whether circular spatial panning is actively applied.
    pub enabled: bool,
    /// Horizontal normalized coordinate (`-1.0` Left to `+1.0` Right).
    pub x: f32,
    /// Sagittal normalized coordinate (`-1.0` Back to `+1.0` Front).
    pub y: f32,
}

impl Default for SpatialPannerConfig {
    /// Returns a disabled [`SpatialPannerConfig`] centered at the listener origin `(0.0, 0.0)`.
    fn default() -> Self {
        Self {
            enabled: false,
            x: 0.0,
            y: 0.0,
        }
    }
}

impl SpatialPannerConfig {
    /// Returns a copy with non-finite coordinates reset to `0.0` and points outside the unit
    /// circle `hypot(x, y) > 1.0` projected radially back onto the circumference.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let mut x = if self.x.is_finite() { self.x } else { 0.0 };
        let mut y = if self.y.is_finite() { self.y } else { 0.0 };
        let r_sq = x * x + y * y;
        if r_sq > 1.0 {
            let inv_r = 1.0 / r_sq.sqrt();
            x *= inv_r;
            y *= inv_r;
        }
        Self {
            enabled: self.enabled,
            x,
            y,
        }
    }
}

/// Real-time, zero-allocation 2D circular spatial panner for stereo music.
#[derive(Debug, Clone)]
pub struct SpatialPanner {
    /// Active sanitized configuration.
    config: SpatialPannerConfig,
    /// Clamped operating sample rate in Hz (`2000..=384000`).
    sample_rate: u32,
    /// Per-frame one-pole smoothing coefficient toward parameter targets.
    smooth_coeff: f32,

    /// Fixed circular ITD delay buffer for the left channel.
    delay_l: [f32; MAX_DELAY_LEN],
    /// Fixed circular ITD delay buffer for the right channel.
    delay_r: [f32; MAX_DELAY_LEN],
    /// Ring write cursor into [`delay_l`] and [`delay_r`].
    write_idx: usize,

    /// One-pole head-shadow / rear-occlusion lowpass state for left channel.
    lp_l: f32,
    /// One-pole head-shadow / rear-occlusion lowpass state for right channel.
    lp_r: f32,

    /// Current smoothed wet/dry blend (`0.0` bypass .. `1.0` active).
    cur_wet: f32,
    /// Target wet/dry blend (`0.0` or `1.0`).
    target_wet: f32,
    /// Current smoothed stereo-to-point-source focus (`0.0..=1.0`).
    cur_focus: f32,
    /// Target stereo-to-point-source focus (`r`).
    target_focus: f32,
    /// Current smoothed left ear gain.
    cur_gain_l: f32,
    /// Target left ear gain.
    target_gain_l: f32,
    /// Current smoothed right ear gain.
    cur_gain_r: f32,
    /// Target right ear gain.
    target_gain_r: f32,
    /// Current smoothed fractional left ITD delay in samples.
    cur_delay_l: f32,
    /// Target fractional left ITD delay in samples.
    target_delay_l: f32,
    /// Current smoothed fractional right ITD delay in samples.
    cur_delay_r: f32,
    /// Target fractional right ITD delay in samples.
    target_delay_r: f32,
    /// Current smoothed left ear lowpass coefficient `alpha`.
    cur_alpha_l: f32,
    /// Target left ear lowpass coefficient `alpha`.
    target_alpha_l: f32,
    /// Current smoothed right ear lowpass coefficient `alpha`.
    cur_alpha_r: f32,
    /// Target right ear lowpass coefficient `alpha`.
    target_alpha_r: f32,

    /// Remaining tail frames before delay lines and filters are considered dormant.
    tail_remaining: usize,
}

impl SpatialPanner {
    /// Constructs a [`SpatialPanner`] initialized at `sample_rate` and `config`.
    ///
    /// Initial smoothed parameters are snapped directly to the target values for `config`
    /// so playback starts cleanly without an unwanted sweep.
    pub fn new(sample_rate: u32, config: SpatialPannerConfig) -> Self {
        let sr = sample_rate.clamp(2000, 384000);
        let sanitized = config.sanitized();
        let mut panner = Self {
            config: sanitized,
            sample_rate: sr,
            smooth_coeff: compute_smooth_coeff(sr),
            delay_l: [0.0; MAX_DELAY_LEN],
            delay_r: [0.0; MAX_DELAY_LEN],
            write_idx: 0,
            lp_l: 0.0,
            lp_r: 0.0,
            cur_wet: 0.0,
            target_wet: 0.0,
            cur_focus: 0.0,
            target_focus: 0.0,
            cur_gain_l: 1.0,
            target_gain_l: 1.0,
            cur_gain_r: 1.0,
            target_gain_r: 1.0,
            cur_delay_l: 0.0,
            target_delay_l: 0.0,
            cur_delay_r: 0.0,
            target_delay_r: 0.0,
            cur_alpha_l: 1.0,
            target_alpha_l: 1.0,
            cur_alpha_r: 1.0,
            target_alpha_r: 1.0,
            tail_remaining: 0,
        };
        panner.recompute_targets();
        panner.snap_to_targets();
        panner
    }

    /// Returns the currently active sanitized configuration.
    #[inline]
    pub fn config(&self) -> SpatialPannerConfig {
        self.config
    }

    /// Updates `config` (clamping coordinates inside the unit circle) and recomputes targets.
    ///
    /// While active, parameters interpolate smoothly per sample to avoid clicks or Doppler jumps.
    /// When transitioning from dormant bypass directly into active processing, spatial geometry
    /// snaps to the target coordinates so the wet crossfade enters cleanly at the requested position.
    pub fn set_config(&mut self, config: SpatialPannerConfig) {
        let sanitized = config.sanitized();
        if self.config == sanitized {
            return;
        }
        let was_bypass_dormant = !self.config.enabled && self.cur_wet < 1e-5 && self.tail_remaining == 0;
        self.config = sanitized;
        self.recompute_targets();
        if was_bypass_dormant && sanitized.enabled {
            self.snap_geometry_to_targets();
            self.target_wet = 1.0;
        }
    }

    /// Updates `sample_rate`, clears transient delay/filter state when changed, and recomputes targets.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.clamp(2000, 384000);
        if self.sample_rate != sr {
            self.sample_rate = sr;
            self.smooth_coeff = compute_smooth_coeff(sr);
            self.reset();
            self.recompute_targets();
            self.snap_to_targets();
        }
    }

    /// Clears internal ITD delay buffers, lowpass filter memories, and dormancy tail counter.
    pub fn reset(&mut self) {
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.write_idx = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.tail_remaining = 0;
    }

    /// Returns `true` when the stage has no pending wet fade, delay tail, or active filter decay.
    #[inline]
    pub fn is_dormant(&self) -> bool {
        let wet_settled = (!self.config.enabled && self.cur_wet < 1e-5)
            || (self.config.enabled && (self.cur_wet - self.target_wet).abs() < 1e-4);
        wet_settled && self.tail_remaining == 0
    }

    /// Processes interleaved PCM `samples` across `channels` in-place.
    pub fn process_frames(&mut self, samples: &mut [f32], channels: usize) {
        if samples.is_empty() || channels == 0 {
            return;
        }

        if !self.config.enabled && self.cur_wet < 1e-5 {
            self.cur_wet = 0.0;
            if self.tail_remaining > 0 {
                self.reset();
            }
            return;
        }

        let frame_count = samples.len() / channels;
        let coeff = self.smooth_coeff;
        let max_tail = self.max_tail_frames();

        if channels == 1 {
            for sample in samples.iter_mut().take(frame_count) {
                self.advance_smoothing(coeff);
                let in_s = *sample;
                if in_s.abs() > 1e-6 {
                    self.tail_remaining = max_tail;
                } else {
                    self.tail_remaining = self.tail_remaining.saturating_sub(1);
                }

                let mean_alpha = 0.5 * (self.cur_alpha_l + self.cur_alpha_r);
                let mean_gain = 0.5 * (self.cur_gain_l + self.cur_gain_r);
                self.lp_l += mean_alpha * (in_s - self.lp_l);
                let wet_s = self.lp_l * mean_gain;
                *sample = in_s + (wet_s - in_s) * self.cur_wet;
            }
        } else {
            for f in 0..frame_count {
                let idx = f * channels;
                self.advance_smoothing(coeff);

                let in_l = samples[idx];
                let in_r = samples[idx + 1];
                if in_l.abs() > 1e-6 || in_r.abs() > 1e-6 {
                    self.tail_remaining = max_tail;
                } else {
                    self.tail_remaining = self.tail_remaining.saturating_sub(1);
                }

                // Progressive stereo-to-point-source focus as distance increases from origin:
                // center preserves full stereo separation; perimeter focuses stereo content so
                // left/right panning sweeps the entire mix cleanly around the listener.
                let mono = 0.5 * (in_l + in_r);
                let src_l = in_l + (mono - in_l) * self.cur_focus;
                let src_r = in_r + (mono - in_r) * self.cur_focus;

                let w_idx = self.write_idx;
                self.delay_l[w_idx] = src_l;
                self.delay_r[w_idx] = src_r;

                let del_l = read_fractional_delay(&self.delay_l, w_idx, self.cur_delay_l);
                let del_r = read_fractional_delay(&self.delay_r, w_idx, self.cur_delay_r);
                self.write_idx = (w_idx + 1) & DELAY_MASK;

                self.lp_l += self.cur_alpha_l * (del_l - self.lp_l);
                self.lp_r += self.cur_alpha_r * (del_r - self.lp_r);

                let wet_l = self.lp_l * self.cur_gain_l;
                let wet_r = self.lp_r * self.cur_gain_r;
                samples[idx] = in_l + (wet_l - in_l) * self.cur_wet;
                samples[idx + 1] = in_r + (wet_r - in_r) * self.cur_wet;
            }
        }

        // Anti-denormal flush
        if self.lp_l.abs() < 1e-20 {
            self.lp_l = 0.0;
        }
        if self.lp_r.abs() < 1e-20 {
            self.lp_r = 0.0;
        }

        if self.tail_remaining == 0 {
            self.delay_l.fill(0.0);
            self.delay_r.fill(0.0);
            self.lp_l = 0.0;
            self.lp_r = 0.0;
        }

        if !self.config.enabled && self.cur_wet < 1e-5 {
            self.cur_wet = 0.0;
            self.reset();
        }
    }

    /// Recomputes target acoustic parameters from sanitized [`Self::config`].
    fn recompute_targets(&mut self) {
        let cfg = self.config.sanitized();
        self.config = cfg;

        let x = cfg.x;
        let y = cfg.y;
        let r = (x * x + y * y).sqrt().clamp(0.0, 1.0);
        let rear = (-y).max(0.0);

        self.target_wet = if cfg.enabled { 1.0 } else { 0.0 };
        self.target_focus = r;

        // Distance attenuation (1.0 at center -> ~0.625 at outer circumference) + rear warmth.
        let dist_gain = 1.0 / (1.0 + 0.60 * r);
        let rear_gain = 1.0 - 0.16 * rear;

        // Constant-power ILD azimuth gains with diffraction floor (~14.4 dB separation at |x|=1).
        let pan_norm = (0.88 * x).clamp(-0.88, 0.88);
        let theta = (pan_norm + 1.0) * FRAC_PI_4;
        let ild_l = theta.cos() * SQRT_2;
        let ild_r = theta.sin() * SQRT_2;

        self.target_gain_l = (ild_l * dist_gain * rear_gain).min(1.0);
        self.target_gain_r = (ild_r * dist_gain * rear_gain).min(1.0);

        // Interaural time difference (0..0.65 ms) delaying the contralateral ear.
        let max_delay = (MAX_DELAY_LEN - 2) as f32;
        let itd_samples = (MAX_ITD_SEC * self.sample_rate as f32 * x.abs()).min(max_delay);
        if x >= 0.0 {
            self.target_delay_l = itd_samples;
            self.target_delay_r = 0.0;
        } else {
            self.target_delay_l = 0.0;
            self.target_delay_r = itd_samples;
        }

        // Per-ear head-shadow (contralateral side), rear pinna occlusion, and mild air absorption.
        let shadow_l = x.max(0.0);
        let shadow_r = (-x).max(0.0);
        let dark_l = (0.72 * shadow_l + 0.68 * rear + 0.15 * r).clamp(0.0, 1.0);
        let dark_r = (0.72 * shadow_r + 0.68 * rear + 0.15 * r).clamp(0.0, 1.0);

        let sr = self.sample_rate as f32;
        self.target_alpha_l = darkness_to_alpha(dark_l, sr);
        self.target_alpha_r = darkness_to_alpha(dark_r, sr);
    }

    /// Snaps all spatial geometry parameters (excluding wet blend) directly to current targets.
    fn snap_geometry_to_targets(&mut self) {
        self.cur_focus = self.target_focus;
        self.cur_gain_l = self.target_gain_l;
        self.cur_gain_r = self.target_gain_r;
        self.cur_delay_l = self.target_delay_l;
        self.cur_delay_r = self.target_delay_r;
        self.cur_alpha_l = self.target_alpha_l;
        self.cur_alpha_r = self.target_alpha_r;
    }

    /// Snaps both spatial geometry and wet blend directly to current targets.
    fn snap_to_targets(&mut self) {
        self.cur_wet = self.target_wet;
        self.snap_geometry_to_targets();
    }

    /// Advances all smoothed runtime parameters by one frame using `coeff`.
    #[inline]
    fn advance_smoothing(&mut self, coeff: f32) {
        self.cur_wet += coeff * (self.target_wet - self.cur_wet);
        self.cur_focus += coeff * (self.target_focus - self.cur_focus);
        self.cur_gain_l += coeff * (self.target_gain_l - self.cur_gain_l);
        self.cur_gain_r += coeff * (self.target_gain_r - self.cur_gain_r);
        self.cur_delay_l += coeff * (self.target_delay_l - self.cur_delay_l);
        self.cur_delay_r += coeff * (self.target_delay_r - self.cur_delay_r);
        self.cur_alpha_l += coeff * (self.target_alpha_l - self.cur_alpha_l);
        self.cur_alpha_r += coeff * (self.target_alpha_r - self.cur_alpha_r);
    }

    /// Returns the worst-case number of tail frames needed for ITD + filter decay at `sample_rate`.
    #[inline]
    fn max_tail_frames(&self) -> usize {
        let max_itd_samples = ((MAX_ITD_SEC * self.sample_rate as f32).ceil() as usize)
            .min(MAX_DELAY_LEN - 2);
        max_itd_samples + DORMANCY_TAIL_MARGIN
    }
}

/// Computes the one-pole per-frame parameter smoothing coefficient for `sample_rate`.
#[inline]
fn compute_smooth_coeff(sample_rate: u32) -> f32 {
    (1.0 - (-1.0 / (SMOOTH_TIME_SEC * sample_rate.max(1) as f32)).exp()).clamp(1e-4, 1.0)
}

/// Converts normalized darkness `[0.0, 1.0]` into a one-pole lowpass coefficient at `sr` Hz.
#[inline]
fn darkness_to_alpha(dark: f32, sr: f32) -> f32 {
    if dark < 1e-4 {
        return 1.0;
    }
    let fc = (19000.0 * (2200.0_f32 / 19000.0_f32).powf(dark)).min(0.45 * sr);
    (1.0 - (-2.0 * PI * fc / sr).exp()).clamp(0.005, 1.0)
}

/// Reads a fractionally delayed sample from ring buffer `buf` via linear interpolation.
#[inline]
fn read_fractional_delay(buf: &[f32; MAX_DELAY_LEN], write_idx: usize, delay_samples: f32) -> f32 {
    let d = delay_samples.clamp(0.0, (MAX_DELAY_LEN - 2) as f32);
    let d_int = d as usize;
    let frac = d - d_int as f32;
    let idx0 = (write_idx + MAX_DELAY_LEN - d_int) & DELAY_MASK;
    let idx1 = (write_idx + MAX_DELAY_LEN - d_int - 1) & DELAY_MASK;
    let s0 = buf[idx0];
    let s1 = buf[idx1];
    s0 + (s1 - s0) * frac
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = samples.iter().map(|&s| s * s).sum();
        (sum / samples.len() as f32).sqrt()
    }

    #[test]
    fn config_sanitizes_outside_unit_circle_and_non_finite() {
        let clamped = SpatialPannerConfig {
            enabled: true,
            x: 3.0,
            y: -4.0,
        }
        .sanitized();
        assert!(clamped.enabled);
        assert!((clamped.x - 0.6).abs() < 1e-6);
        assert!((clamped.y + 0.8).abs() < 1e-6);
        assert!((clamped.x * clamped.x + clamped.y * clamped.y).sqrt() <= 1.0 + 1e-6);

        let nan_safe = SpatialPannerConfig {
            enabled: true,
            x: f32::NAN,
            y: f32::INFINITY,
        }
        .sanitized();
        assert_eq!(nan_safe.x, 0.0);
        assert_eq!(nan_safe.y, 0.0);
    }

    #[test]
    fn disabled_panner_is_bit_exact_bypass() {
        let mut panner = SpatialPanner::new(48000, SpatialPannerConfig::default());
        let original: Vec<f32> = (0..512).map(|i| ((i as f32) * 0.13).sin() * 0.5).collect();
        let mut buf = original.clone();
        panner.process_frames(&mut buf, 2);
        assert_eq!(buf, original);
        assert!(panner.is_dormant());
    }

    #[test]
    fn center_position_preserves_unity_stereo_signal() {
        let mut panner = SpatialPanner::new(
            48000,
            SpatialPannerConfig {
                enabled: true,
                x: 0.0,
                y: 0.0,
            },
        );
        let original: Vec<f32> = (0..256)
            .flat_map(|i| {
                let l = ((i as f32) * 0.09).sin() * 0.6;
                let r = ((i as f32) * 0.17).cos() * 0.4;
                [l, r]
            })
            .collect();
        let mut buf = original.clone();
        panner.process_frames(&mut buf, 2);
        for (a, b) in buf.iter().zip(original.iter()) {
            assert!((a - b).abs() < 1e-6, "center differed: {a} vs {b}");
        }
    }

    #[test]
    fn left_and_right_panning_produce_symmetric_ild_and_itd() {
        let sr = 48000;
        let frames = 256;

        // Impulse test at hard right (x = +1.0, y = 0.0)
        let mut right_panner = SpatialPanner::new(
            sr,
            SpatialPannerConfig {
                enabled: true,
                x: 1.0,
                y: 0.0,
            },
        );
        let mut right_impulse = vec![0.0_f32; frames * 2];
        right_impulse[0] = 1.0;
        right_impulse[1] = 1.0;
        right_panner.process_frames(&mut right_impulse, 2);

        let left_ch: Vec<f32> = right_impulse.iter().step_by(2).copied().collect();
        let right_ch: Vec<f32> = right_impulse.iter().skip(1).step_by(2).copied().collect();

        let (peak_l_idx, _) = left_ch
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .unwrap();
        let (peak_r_idx, _) = right_ch
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .unwrap();

        // Expected ITD at 48kHz * 0.65ms = 31.2 samples, contralateral lowpass adds slight group delay (~31..36)
        assert_eq!(peak_r_idx, 0);
        assert!(
            (31..=38).contains(&peak_l_idx),
            "expected contralateral peak delayed by ~31+ samples, got {peak_l_idx}"
        );
        assert!(rms(&right_ch) > rms(&left_ch) * 5.0);

        // Hard left (x = -1.0, y = 0.0) should mirror ILD & ITD cleanly
        let mut left_panner = SpatialPanner::new(
            sr,
            SpatialPannerConfig {
                enabled: true,
                x: -1.0,
                y: 0.0,
            },
        );
        let mut left_impulse = vec![0.0_f32; frames * 2];
        left_impulse[0] = 1.0;
        left_impulse[1] = 1.0;
        left_panner.process_frames(&mut left_impulse, 2);

        let l2: Vec<f32> = left_impulse.iter().step_by(2).copied().collect();
        let r2: Vec<f32> = left_impulse.iter().skip(1).step_by(2).copied().collect();
        assert!((rms(&l2) - rms(&right_ch)).abs() < 1e-4);
        assert!((rms(&r2) - rms(&left_ch)).abs() < 1e-4);
    }

    #[test]
    fn rear_hemisphere_is_darker_and_softer_than_front() {
        let sr = 48000;
        let frames = 2048;
        let tone: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = (2.0 * PI * 8000.0 * (i as f32) / sr as f32).sin() * 0.5;
                [s, s]
            })
            .collect();

        let mut front_panner = SpatialPanner::new(
            sr,
            SpatialPannerConfig {
                enabled: true,
                x: 0.0,
                y: 1.0,
            },
        );
        let mut rear_panner = SpatialPanner::new(
            sr,
            SpatialPannerConfig {
                enabled: true,
                x: 0.0,
                y: -1.0,
            },
        );

        let mut front_buf = tone.clone();
        let mut rear_buf = tone;
        front_panner.process_frames(&mut front_buf, 2);
        rear_panner.process_frames(&mut rear_buf, 2);

        let front_rms = rms(&front_buf[1024..]);
        let rear_rms = rms(&rear_buf[1024..]);
        assert!(
            front_rms > rear_rms * 1.4,
            "expected rear 8 kHz tone to be substantially attenuated vs front: front={front_rms}, rear={rear_rms}"
        );
    }

    #[test]
    fn distance_from_center_attenuates_smoothly() {
        let sr = 48000;
        let frames = 1024;
        let tone: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = (2.0 * PI * 500.0 * (i as f32) / sr as f32).sin() * 0.6;
                [s, s]
            })
            .collect();

        let measure = |y: f32| -> f32 {
            let mut p = SpatialPanner::new(
                sr,
                SpatialPannerConfig {
                    enabled: true,
                    x: 0.0,
                    y,
                },
            );
            let mut buf = tone.clone();
            p.process_frames(&mut buf, 2);
            rms(&buf[512..])
        };

        let r0 = measure(0.0);
        let r_mid = measure(0.5);
        let r_edge = measure(1.0);
        assert!(r0 > r_mid && r_mid > r_edge);
        assert!(r_edge > r0 * 0.45, "edge shouldn't collapse to silence");
    }

    #[test]
    fn rapid_toggle_and_movement_produce_no_nan_or_hard_step_clicks() {
        let mut panner = SpatialPanner::new(
            48000,
            SpatialPannerConfig {
                enabled: true,
                x: -1.0,
                y: 0.2,
            },
        );
        let mut prev_l = 0.0_f32;
        let mut prev_r = 0.0_f32;
        let mut phase = 0usize;

        for block in 0..32 {
            if block == 8 {
                panner.set_config(SpatialPannerConfig {
                    enabled: true,
                    x: 1.0,
                    y: -0.5,
                });
            } else if block == 16 {
                panner.set_config(SpatialPannerConfig {
                    enabled: false,
                    x: 1.0,
                    y: -0.5,
                });
            } else if block == 24 {
                panner.set_config(SpatialPannerConfig {
                    enabled: true,
                    x: -0.6,
                    y: 0.8,
                });
            }

            let mut buf = vec![0.0_f32; 128 * 2];
            for f in 0..128 {
                let s = (2.0 * PI * 220.0 * phase as f32 / 48000.0).sin() * 0.4;
                buf[f * 2] = s;
                buf[f * 2 + 1] = s;
                phase += 1;
            }
            panner.process_frames(&mut buf, 2);

            for f in 0..128 {
                let l = buf[f * 2];
                let r = buf[f * 2 + 1];
                assert!(l.is_finite() && r.is_finite());
                if phase > 128 {
                    assert!(
                        (l - prev_l).abs() < 0.08 && (r - prev_r).abs() < 0.08,
                        "detected sharp discontinuity at phase {phase}: dl={}, dr={}",
                        (l - prev_l).abs(),
                        (r - prev_r).abs()
                    );
                }
                prev_l = l;
                prev_r = r;
            }
        }
    }
}
