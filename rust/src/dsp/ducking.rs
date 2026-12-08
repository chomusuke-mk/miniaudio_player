//! Real-time Auto-Ducking / Sidechain dynamics processor.
//!
//! Monitored voice / microphone audio dynamically attenuates background music and SFX buses.
//! Features:
//! - Sub-millisecond RMS level measurement.
//! - Configurable attack, hold, and release envelopes to prevent audio pumping.
//! - 100% Lock-Free and Zero-Allocation in the real-time audio thread.

/// Real-time sidechain auto-ducking dynamics processor.
#[derive(Debug, Clone)]
pub struct AutoDucker {
    /// Whether auto-ducking is enabled.
    pub enabled: bool,
    /// Target attenuation in decibels applied to music when speech is present.
    pub ducking_db: f32,
    /// Speech detection threshold in dBFS.
    pub threshold_db: f32,
    /// Attack duration in milliseconds to ramp down the music volume.
    pub attack_time_ms: f32,
    /// Hold duration in milliseconds after speech pauses before releasing attenuation.
    pub hold_time_ms: f32,
    /// Release duration in milliseconds to smoothly restore music volume.
    pub release_time_ms: f32,
    /// Audio sample rate in Hz.
    pub sample_rate: u32,

    /// Current smoothed linear attenuation gain applied to the ducked bus.
    current_gain: f32,
    /// Target linear attenuation gain (`1.0` when idle, attenuated when sidechain exceeds threshold).
    target_gain: f32,
    /// Remaining hold period in audio frames before releasing ducking attenuation.
    hold_samples_remaining: usize,
    /// Most recently measured sidechain RMS level in dBFS.
    last_rms_db: f32,
}

impl Default for AutoDucker {
    /// Returns a disabled [`AutoDucker`] configured at 44.1 kHz.
    fn default() -> Self {
        Self::new(44100)
    }
}

impl AutoDucker {
    /// Creates a new `AutoDucker` configured for the specified `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8000);
        Self {
            enabled: false,
            ducking_db: -14.0,
            threshold_db: -30.0,
            attack_time_ms: 30.0,
            hold_time_ms: 250.0,
            release_time_ms: 400.0,
            sample_rate: sr,
            current_gain: 1.0,
            target_gain: 1.0,
            hold_samples_remaining: 0,
            last_rms_db: -100.0,
        }
    }

    /// Updates the `sample_rate` used for envelope timing calculations.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8000);
    }

    /// Reconfigures auto-ducking dynamics parameters: `enabled`, `ducking_db`, `threshold_db`,
    /// `attack_ms`, `hold_ms`, and `release_ms`.
    pub fn set_params(
        &mut self,
        enabled: bool,
        ducking_db: f32,
        threshold_db: f32,
        attack_ms: f32,
        hold_ms: f32,
        release_ms: f32,
    ) {
        self.enabled = enabled;
        self.ducking_db = ducking_db.clamp(-60.0, 0.0);
        self.threshold_db = threshold_db.clamp(-80.0, 0.0);
        self.attack_time_ms = attack_ms.clamp(1.0, 1000.0);
        self.hold_time_ms = hold_ms.clamp(0.0, 5000.0);
        self.release_time_ms = release_ms.clamp(10.0, 5000.0);
        if !enabled {
            self.target_gain = 1.0;
        }
    }

    /// Returns `true` if auto-ducking is active and attenuation is being applied.
    #[inline]
    pub fn is_ducking(&self) -> bool {
        self.enabled && self.current_gain < 0.99
    }

    /// Returns the most recently measured voice sidechain signal RMS in dBFS.
    #[inline]
    pub fn last_rms_db(&self) -> f32 {
        self.last_rms_db
    }

    /// Evaluates `voice_input` RMS and computes smoothed frame-by-frame gain envelope into `envelope_out`.
    /// Does not directly multiply the audio buffer, enabling multi-microphone min-gain arbitration.
    pub fn compute_gain_envelope(
        &mut self,
        voice_input: &[f32],
        envelope_out: &mut [f32],
    ) {
        if !self.enabled || envelope_out.is_empty() {
            return;
        }

        let frame_count = envelope_out.len();

        // 1. Measure voice signal RMS (or assume quiet if voice_input is empty)
        let rms = if !voice_input.is_empty() {
            let sum_sq: f32 = voice_input.iter().map(|&s| s * s).sum();
            (sum_sq / voice_input.len() as f32).sqrt()
        } else {
            0.0
        };

        let rms_db = if rms > 1e-5 {
            20.0 * (rms.log10())
        } else {
            -100.0
        };
        self.last_rms_db = rms_db;

        let duck_gain = 10.0f32.powf(self.ducking_db / 20.0);

        // 2. Evaluate threshold and hold timer
        if rms_db >= self.threshold_db {
            self.target_gain = duck_gain;
            self.hold_samples_remaining =
                ((self.hold_time_ms * 0.001) * self.sample_rate as f32) as usize;
        } else if self.hold_samples_remaining > 0 {
            self.hold_samples_remaining = self.hold_samples_remaining.saturating_sub(frame_count);
            self.target_gain = duck_gain;
        } else {
            self.target_gain = 1.0;
        }

        // 3. Compute smoothing coefficients
        let sr = self.sample_rate as f32;
        let is_attacking = self.target_gain < self.current_gain;
        let time_ms = if is_attacking {
            self.attack_time_ms
        } else {
            self.release_time_ms
        };
        let tau_samples = (time_ms * 0.001 * sr).max(1.0);
        let alpha = 1.0 - (-1.0 / tau_samples).exp();

        // 4. Fill envelope_out
        for out_gain in envelope_out.iter_mut().take(frame_count) {
            self.current_gain += alpha * (self.target_gain - self.current_gain);
            *out_gain = self.current_gain;
        }
    }
}

/// Real-time temporary/manual ducking envelope generator for external focus interruptions,
/// navigation prompts, or timed application alerts.
///
/// Operates orthogonally to master user volume (`MasterVolumeStage`) and arbitrates with
/// microphone [`AutoDucker`] envelopes via minimum-gain selection without compounding attenuation.
#[derive(Debug, Clone)]
pub struct ManualDucker {
    /// Whether manual ducking attenuation is currently requested.
    active: bool,
    /// Target attenuation in decibels applied while ducked (clamped to `[-60.0, 0.0]`).
    ducking_db: f32,
    /// Attack ramp time constant in milliseconds (clamped to `[1.0, 5000.0]`).
    attack_time_ms: f32,
    /// Release ramp time constant in milliseconds (clamped to `[1.0, 5000.0]`).
    release_time_ms: f32,
    /// Active audio sample rate in Hz.
    sample_rate: u32,
    /// Current smoothed linear attenuation gain applied to the master music mix.
    current_gain: f32,
    /// Target linear attenuation gain (`1.0` when idle, `10^(ducking_db / 20)` when active).
    target_gain: f32,
    /// Optional remaining hold samples before auto-releasing back to unity gain.
    remaining_samples: Option<usize>,
}

impl Default for ManualDucker {
    /// Returns an idle [`ManualDucker`] configured at 44.1 kHz with `-12 dB` default attenuation.
    fn default() -> Self {
        Self::new(44100)
    }
}

impl ManualDucker {
    /// Default target attenuation in decibels (`-12 dB`, approximately `0.25x` linear gain).
    pub const DEFAULT_DUCKING_DB: f32 = -12.0;
    /// Default attack ramp duration in milliseconds.
    pub const DEFAULT_ATTACK_MS: f32 = 40.0;
    /// Default release ramp duration in milliseconds.
    pub const DEFAULT_RELEASE_MS: f32 = 350.0;

    /// Creates a new idle `ManualDucker` configured for `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            active: false,
            ducking_db: Self::DEFAULT_DUCKING_DB,
            attack_time_ms: Self::DEFAULT_ATTACK_MS,
            release_time_ms: Self::DEFAULT_RELEASE_MS,
            sample_rate: sample_rate.max(8000),
            current_gain: 1.0,
            target_gain: 1.0,
            remaining_samples: None,
        }
    }

    /// Updates the `sample_rate` used for envelope timing and countdown calculations.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8000);
    }

    /// Configures temporary manual ducking state with smooth `attack_ms` / `release_ms` ramps
    /// and optional auto-release after `duration_ms`.
    pub fn set_ducking(
        &mut self,
        enabled: bool,
        ducking_db: f32,
        attack_ms: f32,
        release_ms: f32,
        duration_ms: Option<u64>,
    ) {
        let safe_db = if ducking_db.is_finite() {
            ducking_db
        } else {
            Self::DEFAULT_DUCKING_DB
        };
        let safe_attack = if attack_ms.is_finite() {
            attack_ms
        } else {
            Self::DEFAULT_ATTACK_MS
        };
        let safe_release = if release_ms.is_finite() {
            release_ms
        } else {
            Self::DEFAULT_RELEASE_MS
        };

        self.ducking_db = safe_db.clamp(-60.0, 0.0);
        self.attack_time_ms = safe_attack.clamp(1.0, 5000.0);
        self.release_time_ms = safe_release.clamp(1.0, 5000.0);

        if enabled {
            if duration_ms == Some(0) {
                self.active = false;
                self.target_gain = 1.0;
                self.remaining_samples = None;
            } else {
                self.active = true;
                self.target_gain = 10.0f32.powf(self.ducking_db / 20.0);
                self.remaining_samples = duration_ms.map(|ms| {
                    let samples = ((ms as f64) * 0.001 * (self.sample_rate as f64)).round();
                    samples.max(1.0) as usize
                });
            }
        } else {
            self.active = false;
            self.target_gain = 1.0;
            self.remaining_samples = None;
        }
    }

    /// Returns `true` if manual ducking is currently engaged or still releasing toward unity gain.
    #[inline]
    pub fn is_ducking(&self) -> bool {
        (self.active && self.target_gain < 0.999) || self.current_gain < 0.99
    }

    /// Returns `true` while manual ducking is actively engaged (before release starts).
    #[inline]
    pub fn is_engaged(&self) -> bool {
        self.active
    }

    /// Returns the instantaneous smoothed linear gain multiplier (`0.0..=1.0`).
    #[inline]
    pub fn current_gain(&self) -> f32 {
        self.current_gain
    }

    /// Computes smoothed frame-by-frame gain into `envelope_out`.
    ///
    /// Returns `false` immediately without touching `envelope_out` when completely idle at unity gain.
    pub fn compute_gain_envelope(&mut self, envelope_out: &mut [f32]) -> bool {
        if envelope_out.is_empty() {
            return false;
        }
        if !self.active && self.current_gain >= 0.9999 {
            self.current_gain = 1.0;
            return false;
        }

        let sr = self.sample_rate as f32;
        let tau_attack = (self.attack_time_ms * 0.001 * sr).max(1.0);
        let alpha_attack = 1.0 - (-1.0 / tau_attack).exp();
        let tau_release = (self.release_time_ms * 0.001 * sr).max(1.0);
        let alpha_release = 1.0 - (-1.0 / tau_release).exp();

        for out_gain in envelope_out.iter_mut() {
            if self.active {
                if let Some(ref mut rem) = self.remaining_samples {
                    if *rem == 0 {
                        self.active = false;
                        self.target_gain = 1.0;
                        self.remaining_samples = None;
                    } else {
                        *rem -= 1;
                    }
                }
            }

            let alpha = if self.target_gain < self.current_gain {
                alpha_attack
            } else {
                alpha_release
            };
            self.current_gain += alpha * (self.target_gain - self.current_gain);
            if !self.active && (1.0 - self.current_gain).abs() < 1e-4 {
                self.current_gain = 1.0;
            }
            *out_gain = self.current_gain;
        }

        true
    }
}
