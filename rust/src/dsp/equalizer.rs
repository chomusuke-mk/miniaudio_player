//! Modular Gain, ISO 266 10-Band Equalizer, and Stereo Field Stages.
//!
//! Decomposes equalization and stereo field processing into single-responsibility DSP stages:
//! - [`PreampStage`]: Preamp gain + ReplayGain normalization with anti-clipping ceiling.
//! - [`Iso10BandStage`]: 10-band ISO 266 DF2T Biquad filter bank per channel.
//! - [`StereoImagingStage`]: Stereo balance, mono downmix, and Mid-Side width spatializer.
//! - [`Equalizer`]: Facade coordinating the three stages in a deterministic pipeline.

use super::biquad::BiquadDf2t;

/// Total number of standard ISO 266 frequency bands (10 bands).
pub const EQ_BAND_COUNT: usize = 10;
/// Center and corner frequencies for the 10 ISO 266 bands in Hz.
pub const EQ_FREQUENCIES: [f64; EQ_BAND_COUNT] = [
    31.0, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// Shelf slope factor (Q = 1 / sqrt(2) = 0.7071) for low/high shelf bands.
pub const EQ_SHELF_SLOPE: f64 = 0.7071067811865475;
/// Quality factor Q for the 8 internal peaking equalizer bands.
pub const EQ_Q: f64 = 1.15;

/// Computes the one-pole per-sample exponential smoothing factor (~5 ms time constant) for `sample_rate`.
#[inline]
pub(crate) fn compute_smoothing_factor(sample_rate: u32) -> f32 {
    if sample_rate == 0 {
        return 0.005;
    }
    let factor = 1.0 - (-1.0 / (sample_rate as f32 * 0.005)).exp();
    if factor <= 0.0 || factor > 0.05 {
        0.005
    } else {
        factor
    }
}

/// 10-band graphic equalizer gains in decibels (-24.0 dB to +24.0 dB) with stage bypass control.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EqualizerParams {
    /// Whether the equalizer DSP stage is actively applied.
    pub enabled: bool,
    /// Gain for 31 Hz band (sub-bass low-shelf).
    pub hz31: f32,
    /// Gain for 63 Hz band (bass peaking).
    pub hz63: f32,
    /// Gain for 125 Hz band (upper bass peaking).
    pub hz125: f32,
    /// Gain for 250 Hz band (low midrange peaking).
    pub hz250: f32,
    /// Gain for 500 Hz band (midrange peaking).
    pub hz500: f32,
    /// Gain for 1000 Hz band (center midrange peaking).
    pub hz1k: f32,
    /// Gain for 2000 Hz band (upper midrange peaking).
    pub hz2k: f32,
    /// Gain for 4000 Hz band (presence peaking).
    pub hz4k: f32,
    /// Gain for 8000 Hz band (brilliance peaking).
    pub hz8k: f32,
    /// Gain for 16000 Hz band (air high-shelf).
    pub hz16k: f32,
}

impl EqualizerParams {
    /// Returns the 10 band gains as a contiguous fixed-size array.
    #[inline]
    pub const fn as_array(&self) -> [f32; EQ_BAND_COUNT] {
        [
            self.hz31, self.hz63, self.hz125, self.hz250, self.hz500, self.hz1k, self.hz2k,
            self.hz4k, self.hz8k, self.hz16k,
        ]
    }

    /// Creates an `EqualizerParams` instance from an array `arr` of 10 band gains (enabled by default).
    #[inline]
    pub const fn from_array(arr: &[f32; EQ_BAND_COUNT]) -> Self {
        Self {
            enabled: true,
            hz31: arr[0],
            hz63: arr[1],
            hz125: arr[2],
            hz250: arr[3],
            hz500: arr[4],
            hz1k: arr[5],
            hz2k: arr[6],
            hz4k: arr[7],
            hz8k: arr[8],
            hz16k: arr[9],
        }
    }

    /// Sets the `gain_db` for an individual band by its zero-based `band_index`.
    pub fn set_band(&mut self, band_index: usize, gain_db: f32) {
        if band_index < EQ_BAND_COUNT {
            let mut arr = self.as_array();
            arr[band_index] = gain_db;
            *self = Self::from_array(&arr);
        }
    }
}

/// ReplayGain volume normalization and clipping prevention parameters.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayGainConfig {
    /// Recommended volume adjustment in dB.
    pub gain_db: f32,
    /// Track true peak sample amplitude.
    pub peak: f32,
    /// Non-zero if clipping prevention is active.
    pub prevent_clipping: i32,
    /// Non-zero if ReplayGain is enabled.
    pub enabled: i32,
}

impl Default for ReplayGainConfig {
    /// Returns a disabled [`ReplayGainConfig`] with clipping prevention enabled.
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            peak: 0.0,
            prevent_clipping: 1,
            enabled: 0,
        }
    }
}

/// Stage 1: Smoothed Preamp & ReplayGain Processor.
pub struct PreampStage {
    /// User pre-amplification gain in decibels.
    preamp_db: f32,
    /// Active ReplayGain track normalization and anti-clipping configuration.
    replay_gain: ReplayGainConfig,
    /// Current smoothed linear gain multiplier.
    current_linear: f32,
    /// Target linear gain multiplier computed from `preamp_db` and `replay_gain`.
    target_linear: f32,
    /// Per-frame exponential smoothing coefficient.
    smooth_factor: f32,
}

impl PreampStage {
    /// Creates a new `PreampStage` configured for `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            preamp_db: 0.0,
            replay_gain: ReplayGainConfig::default(),
            current_linear: 1.0,
            target_linear: 1.0,
            smooth_factor: compute_smoothing_factor(sample_rate),
        }
    }

    /// Updates `sample_rate` and recalculates smoothing interpolation factors.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.smooth_factor = compute_smoothing_factor(sample_rate);
    }

    /// Sets the pre-amplification gain `preamp_db` in decibels.
    pub fn set_preamp_db(&mut self, preamp_db: f32) {
        self.preamp_db = preamp_db;
        self.recalculate_target();
    }

    /// Updates the active ReplayGain track normalization parameters from `config`.
    pub fn set_replay_gain(&mut self, config: ReplayGainConfig) {
        self.replay_gain = config;
        self.recalculate_target();
    }

    /// Returns the current pre-amplification gain in dB.
    #[inline]
    pub fn preamp_db(&self) -> f32 {
        self.preamp_db
    }

    /// Returns the active ReplayGain configuration settings.
    #[inline]
    pub fn replay_gain(&self) -> ReplayGainConfig {
        self.replay_gain
    }

    /// Recomputes `target_linear` from `preamp_db` and `replay_gain`, capping at `1.0 / peak` when anti-clipping is active.
    fn recalculate_target(&mut self) {
        let mut total_db = self.preamp_db;
        if self.replay_gain.enabled != 0 {
            total_db += self.replay_gain.gain_db;
        }

        let mut linear = 10.0f32.powf(total_db / 20.0);
        if self.replay_gain.enabled != 0
            && self.replay_gain.prevent_clipping != 0
            && self.replay_gain.peak > 0.0
        {
            let max_linear = 1.0 / self.replay_gain.peak;
            if linear > max_linear {
                linear = max_linear;
            }
        }
        self.target_linear = linear;
    }

    /// Applies smoothed preamp and ReplayGain scaling to interleaved PCM `samples` across `channels`.
    #[inline]
    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize) {
        if samples.is_empty() || channels == 0 {
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            self.current_linear += (self.target_linear - self.current_linear) * self.smooth_factor;
            for sample in frame.iter_mut() {
                *sample *= self.current_linear;
            }
        }
    }
}

/// Stage 2: 10-Band ISO 266 Biquad Filter Bank.
pub struct Iso10BandStage {
    /// Whether the 10-band equalizer filter bank is actively applied.
    pub enabled: bool,
    /// Active audio sample rate in Hz.
    sample_rate: u32,
    /// Per-band gain settings in decibels (`-24.0..=24.0`).
    band_gains: [f32; EQ_BAND_COUNT],
    /// Per-channel array of 10 cascaded DF2T biquad filters.
    filters: Vec<[BiquadDf2t; EQ_BAND_COUNT]>,
}

impl Iso10BandStage {
    /// Constructs a new 10-band ISO 266 filter bank stage for `channels` and `sample_rate`.
    pub fn new(channels: usize, sample_rate: u32) -> Self {
        let ch = channels.max(1);
        let mut stage = Self {
            enabled: false,
            sample_rate,
            band_gains: [0.0; EQ_BAND_COUNT],
            filters: vec![[BiquadDf2t::identity(); EQ_BAND_COUNT]; ch],
        };
        stage.recalculate_all_bands();
        stage
    }

    /// Updates `sample_rate` and redesigns all biquad band filters when changed.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate > 0 && self.sample_rate != sample_rate {
            self.sample_rate = sample_rate;
            self.recalculate_all_bands();
        }
    }

    /// Sets `gain_db` (clamped to `-24.0..=24.0`) for a single `band_index` (`0..10`).
    pub fn set_band(&mut self, band_index: usize, gain_db: f32) {
        if band_index < EQ_BAND_COUNT {
            self.band_gains[band_index] = gain_db.clamp(-24.0, 24.0);
            self.update_band(band_index);
        }
    }

    /// Updates all 10 equalizer band gains and active status simultaneously from `params`.
    pub fn set_all(&mut self, params: &EqualizerParams) {
        self.enabled = params.enabled;
        let arr = params.as_array();
        for (i, &g) in arr.iter().enumerate() {
            self.band_gains[i] = g.clamp(-24.0, 24.0);
        }
        self.recalculate_all_bands();
    }

    /// Designs and applies updated biquad coefficients for `band_idx` across all channels.
    fn update_band(&mut self, band_idx: usize) {
        let fs = self.sample_rate as f64;
        let f0 = EQ_FREQUENCIES[band_idx];
        let gain = self.band_gains[band_idx] as f64;

        let proto = if band_idx == 0 {
            BiquadDf2t::low_shelf(f0, fs, gain, EQ_SHELF_SLOPE)
        } else if band_idx == EQ_BAND_COUNT - 1 {
            BiquadDf2t::high_shelf(f0, fs, gain, EQ_SHELF_SLOPE)
        } else {
            BiquadDf2t::peaking(f0, fs, gain, EQ_Q)
        };

        for ch_filters in &mut self.filters {
            ch_filters[band_idx].update_coefficients_from(&proto);
        }
    }

    /// Recomputes biquad coefficients for all 10 ISO 266 equalizer bands.
    fn recalculate_all_bands(&mut self) {
        for b in 0..EQ_BAND_COUNT {
            self.update_band(b);
        }
    }

    /// Applies the 10-band ISO 266 biquad filter bank to interleaved PCM `samples` across `channels`.
    #[inline]
    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize) {
        if !self.enabled || samples.is_empty() || channels == 0 || channels > self.filters.len() {
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            for (ch, sample) in frame.iter_mut().enumerate() {
                let mut s = *sample;
                for filter in &mut self.filters[ch] {
                    s = filter.process(s);
                }
                *sample = s;
            }
        }
    }
}

/// Stage 3: Stereo Balance, Mono Downmix, and Mid-Side Width Spatializer.
pub struct StereoImagingStage {
    /// Clamped stereo pan balance in `[-1.0, 1.0]`.
    balance: f32,
    /// Current smoothed linear gain for the left channel.
    current_gl: f32,
    /// Current smoothed linear gain for the right channel.
    current_gr: f32,
    /// Target linear gain for the left channel derived from `balance`.
    target_gl: f32,
    /// Target linear gain for the right channel derived from `balance`.
    target_gr: f32,
    /// Whether stereo channels are summed and folded down to mono.
    mono_enabled: bool,
    /// Whether Mid-Side stereo widening is active.
    spatializer_enabled: bool,
    /// Mid-Side side-component width multiplier (`0.0..=2.0`).
    spatializer_width: f32,
    /// Per-frame exponential smoothing coefficient for balance gain changes.
    smooth_factor: f32,
}

impl StereoImagingStage {
    /// Creates a new `StereoImagingStage` configured for `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            balance: 0.0,
            current_gl: 1.0,
            current_gr: 1.0,
            target_gl: 1.0,
            target_gr: 1.0,
            mono_enabled: false,
            spatializer_enabled: false,
            spatializer_width: 1.0,
            smooth_factor: compute_smoothing_factor(sample_rate),
        }
    }

    /// Updates `sample_rate` and recalculates smoothing interpolation factors.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.smooth_factor = compute_smoothing_factor(sample_rate);
    }

    /// Sets stereo pan `balance` from -1.0 (hard left) to +1.0 (hard right).
    pub fn set_balance(&mut self, balance: f32) {
        self.balance = balance.clamp(-1.0, 1.0);
        if self.balance < 0.0 {
            self.target_gl = 1.0;
            self.target_gr = 1.0 + self.balance;
        } else {
            self.target_gl = 1.0 - self.balance;
            self.target_gr = 1.0;
        }
    }

    /// Sets whether stereo downmixing to mono is `enabled`.
    pub fn set_mono(&mut self, enabled: bool) {
        self.mono_enabled = enabled;
    }

    /// Sets whether Mid-Side stereo widening is `enabled` with `width` multiplier (`0.0..=2.0`).
    pub fn set_spatializer(&mut self, enabled: bool, width: f32) {
        self.spatializer_enabled = enabled;
        self.spatializer_width = width.clamp(0.0, 2.0);
    }

    /// Returns whether the 3D stereo widening spatializer is enabled.
    #[inline]
    pub fn spatializer_enabled(&self) -> bool {
        self.spatializer_enabled
    }

    /// Returns the stereo widening factor (0.0 to 2.0).
    #[inline]
    pub fn spatializer_width(&self) -> f32 {
        self.spatializer_width
    }

    /// Applies Mid-Side stereo widening to interleaved PCM `samples` across `channels`.
    /// Bypassed automatically when `mono` downmix is enabled.
    #[inline]
    pub fn process_spatializer(&mut self, samples: &mut [f32], channels: usize) {
        if !self.spatializer_enabled || self.mono_enabled || samples.is_empty() || channels < 2 {
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            let l = frame[0];
            let r = frame[1];
            let mid = (l + r) * 0.5;
            let side = (l - r) * 0.5 * self.spatializer_width;
            frame[0] = mid + side;
            frame[1] = mid - side;
        }
    }

    /// Applies monophonic `(L + R) * 0.5` downmix to interleaved PCM `samples` across `channels`.
    #[inline]
    pub fn process_mono(&mut self, samples: &mut [f32], channels: usize) {
        if !self.mono_enabled || samples.is_empty() || channels < 2 {
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            let mono = (frame[0] + frame[1]) * 0.5;
            frame[0] = mono;
            frame[1] = mono;
        }
    }

    /// Applies smoothed stereo L/R pan balance to interleaved PCM `samples` across `channels`.
    #[inline]
    pub fn process_balance(&mut self, samples: &mut [f32], channels: usize) {
        if samples.is_empty() || channels < 2 {
            return;
        }
        if (self.current_gl - 1.0).abs() <= 1e-6
            && (self.current_gr - 1.0).abs() <= 1e-6
            && (self.target_gl - 1.0).abs() <= 1e-6
            && (self.target_gr - 1.0).abs() <= 1e-6
        {
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            self.current_gl += (self.target_gl - self.current_gl) * self.smooth_factor;
            self.current_gr += (self.target_gr - self.current_gr) * self.smooth_factor;
            frame[0] *= self.current_gl;
            frame[1] *= self.current_gr;
        }
    }

    /// Applies Mid-Side stereo widening, mono downmix, and smoothed stereo balance
    /// to interleaved PCM `samples` across `channels`.
    #[inline]
    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize) {
        if samples.is_empty() || channels < 2 {
            return;
        }
        self.process_spatializer(samples, channels);
        self.process_mono(samples, channels);
        self.process_balance(samples, channels);
    }
}

/// Composite Equalizer Pipeline orchestrating [`PreampStage`], [`Iso10BandStage`], and [`StereoImagingStage`].
pub struct Equalizer {
    /// Number of interleaved audio channels processed by the pipeline.
    channels: usize,
    /// Active audio sample rate in Hz.
    sample_rate: u32,
    /// Preamp and ReplayGain stage.
    pub preamp: PreampStage,
    /// 10-band ISO 266 filter bank stage.
    pub bands: Iso10BandStage,
    /// Stereo imaging and spatializer stage.
    pub stereo: StereoImagingStage,
}

impl Equalizer {
    /// Constructs a new composite `Equalizer` pipeline for `channels` and `sample_rate`
    /// with zeroed band gains and unity preamp.
    pub fn new(channels: usize, sample_rate: u32) -> Self {
        let ch = channels.max(1);
        Self {
            channels: ch,
            sample_rate,
            preamp: PreampStage::new(sample_rate),
            bands: Iso10BandStage::new(ch, sample_rate),
            stereo: StereoImagingStage::new(sample_rate),
        }
    }

    /// Updates `sample_rate` across all sub-stages, recalculating filter coefficients when changed.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate > 0 && self.sample_rate != sample_rate {
            self.sample_rate = sample_rate;
            self.preamp.set_sample_rate(sample_rate);
            self.bands.set_sample_rate(sample_rate);
            self.stereo.set_sample_rate(sample_rate);
        }
    }

    /// Sets `gain_db` for an individual `band_index` (0 to 9).
    #[inline]
    pub fn set_band(&mut self, band_index: usize, gain_db: f32) {
        self.bands.set_band(band_index, gain_db);
    }

    /// Updates all 10 equalizer band gains simultaneously from `params`.
    #[inline]
    pub fn set_all(&mut self, params: &EqualizerParams) {
        self.bands.set_all(params);
    }

    /// Sets `preamp_db` applied before equalization.
    #[inline]
    pub fn set_preamp_db(&mut self, preamp_db: f32) {
        self.preamp.set_preamp_db(preamp_db);
    }

    /// Configures ReplayGain volume normalization and anti-clipping parameters from `config`.
    #[inline]
    pub fn set_replay_gain(&mut self, config: ReplayGainConfig) {
        self.preamp.set_replay_gain(config);
    }

    /// Sets stereo pan `balance` from -1.0 (hard left) to +1.0 (hard right).
    #[inline]
    pub fn set_balance(&mut self, balance: f32) {
        self.stereo.set_balance(balance);
    }

    /// Sets whether stereo downmixing to mono is `enabled`.
    #[inline]
    pub fn set_mono(&mut self, enabled: bool) {
        self.stereo.set_mono(enabled);
    }

    /// Sets whether Mid-Side stereo widening is `enabled` with `width` multiplier.
    #[inline]
    pub fn set_spatializer(&mut self, enabled: bool, width: f32) {
        self.stereo.set_spatializer(enabled, width);
    }

    /// Returns the active pre-amplification gain in dB.
    #[inline]
    pub fn preamp_db(&self) -> f32 {
        self.preamp.preamp_db()
    }

    /// Returns the active ReplayGain configuration settings.
    #[inline]
    pub fn replay_gain(&self) -> ReplayGainConfig {
        self.preamp.replay_gain()
    }

    /// Returns whether the 3D stereo widening spatializer is enabled.
    #[inline]
    pub fn spatializer_enabled(&self) -> bool {
        self.stereo.spatializer_enabled()
    }

    /// Returns the stereo widening factor (0.0 to 2.0).
    #[inline]
    pub fn spatializer_width(&self) -> f32 {
        self.stereo.spatializer_width()
    }

    /// Processes interleaved PCM `samples` in-place across preamp, EQ, and stereo stages.
    pub fn process_interleaved(&mut self, samples: &mut [f32]) {
        if samples.is_empty() || self.channels == 0 {
            return;
        }
        self.preamp.process_interleaved(samples, self.channels);
        self.bands.process_interleaved(samples, self.channels);
        self.stereo.process_interleaved(samples, self.channels);
    }
}
