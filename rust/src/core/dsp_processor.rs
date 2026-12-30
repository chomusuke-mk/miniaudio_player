//! Reusable DSP Effect Chain Processor.
//!
//! Applies the canonical 9-stage DSP order in-place:
//! 1. Preamp (`PreampStage`; per-deck ReplayGain runs pre-crossfade in `AudioRenderer`)
//! 2. 10-band ISO 266 DF2T Equalizer (`Iso10BandStage`)
//! 3. Mid/Side Stereo Widener (`StereoImagingStage::process_spatializer`, bypassed when mono)
//! 4. 2D Circular Spatial Panner + Orbit (`SpatialPanner`)
//! 5. Algorithmic Stereo Reverb (`Freeverb`)
//! 6. Bauer BS2B Headphone Crossfeed (`Bs2bCrossfeed`, skipped when mono)
//! 7. Mono Downmix (`StereoImagingStage::process_mono`)
//! 8. Smoothed Stereo Balance (`StereoImagingStage::process_balance`)
//! 9. Local Stage Volume Gain Scaling

use crate::dsp::crossfeed::{Bs2bCrossfeed, CrossfeedConfig};
use crate::dsp::equalizer::{Equalizer, EqualizerParams, ReplayGainConfig};
use crate::dsp::reverb::{Freeverb, ReverbConfig};
use crate::dsp::spatial_panner::{SpatialPanner, SpatialPannerConfig};

/// Reusable DSP effect chain applying Preamp, 10-band EQ, Stereo Widener, Spatial Panner,
/// Reverb, BS2B Crossfeed, Mono Downmix, Stereo Balance, and Volume.
pub struct DspProcessor {
    /// 10-band ISO peaking equalizer, preamp, and stereo imaging processor.
    pub equalizer: Equalizer,
    /// Dedicated 2D circular music spatial panner stage (independent of master balance/volume).
    pub spatial_panner: SpatialPanner,
    /// Freeverb algorithmic stereo reverberation network.
    pub reverb: Freeverb,
    /// Bauer stereophonic-to-binaural (BS2B) headphone crossfeed processor.
    pub crossfeed: Bs2bCrossfeed,
    /// Local volume factor.
    pub volume: f32,
    /// Stereo panning balance (-1.0 to 1.0).
    pub balance: f32,
    /// Whether monophonic downmixing is enabled.
    pub mono: bool,
    /// Audio sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: usize,
}

impl DspProcessor {
    /// Creates a new `DspProcessor` initialized with the given `sample_rate` and `channels` count.
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        let ch = channels.max(1);
        crate::map_log!(4, "[DSP] Initialized DspProcessor (sr={}, ch={})", sample_rate, ch);
        Self {
            equalizer: Equalizer::new(ch, sample_rate),
            spatial_panner: SpatialPanner::new(sample_rate, SpatialPannerConfig::default()),
            reverb: Freeverb::new(sample_rate),
            crossfeed: Bs2bCrossfeed::new(sample_rate, CrossfeedConfig::default()),
            volume: 1.0,
            balance: 0.0,
            mono: false,
            sample_rate,
            channels: ch,
        }
    }

    /// Updates `sample_rate` across equalizer, spatial panner, reverb, and crossfeed stages when positive and changed.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate > 0 && self.sample_rate != sample_rate {
            crate::map_log!(
                3,
                "[DSP] Updating DspProcessor sample rate: {} -> {} Hz",
                self.sample_rate,
                sample_rate
            );
            self.sample_rate = sample_rate;
            self.equalizer.set_sample_rate(sample_rate);
            self.spatial_panner.set_sample_rate(sample_rate);
            self.reverb.set_sample_rate(sample_rate);
            self.crossfeed.set_sample_rate(sample_rate);
        }
    }

    /// Configures the Bauer binaural headphone crossfeed stage from `config`.
    #[inline]
    pub fn set_crossfeed(&mut self, config: CrossfeedConfig) {
        crate::map_log!(
            5,
            "[DSP] Updating crossfeed (enabled={}, cutoff_hz={}, feed_db={})",
            config.enabled,
            config.cutoff_hz,
            config.feed_db
        );
        self.crossfeed.set_config(config);
    }

    /// Configures the dedicated 2D circular music spatial panner stage from `config`.
    #[inline]
    pub fn set_spatial_panner(&mut self, config: SpatialPannerConfig) {
        let sanitized = config.sanitized();
        crate::map_log!(
            5,
            "[DSP] Updating spatial panner (enabled={}, x={:.3}, y={:.3})",
            sanitized.enabled,
            sanitized.x,
            sanitized.y
        );
        self.spatial_panner.set_config(sanitized);
    }

    /// Updates 10-band equalizer band gains from `params`.
    #[inline]
    pub fn set_equalizer(&mut self, params: &EqualizerParams) {
        crate::map_log!(5, "[DSP] Updating equalizer params (enabled={})", params.enabled);
        self.equalizer.set_all(params);
    }

    /// Configures algorithmic reverb parameters from `config`.
    #[inline]
    pub fn set_reverb(&mut self, config: ReverbConfig) {
        crate::map_log!(5, "[DSP] Updating reverb config (enabled={})", config.enabled);
        self.reverb.set_config(config);
    }

    /// Sets preamp gain in decibels via `preamp_db`.
    #[inline]
    pub fn set_preamp(&mut self, preamp_db: f32) {
        crate::map_log!(5, "[DSP] Setting preamp={} dB", preamp_db);
        self.equalizer.set_preamp_db(preamp_db);
    }

    /// Configures ReplayGain loudness normalization using `config`.
    #[inline]
    pub fn set_replay_gain(&mut self, config: ReplayGainConfig) {
        crate::map_log!(
            5,
            "[DSP] Setting ReplayGain (gain_db={}, peak={})",
            config.gain_db,
            config.peak
        );
        self.equalizer.set_replay_gain(config);
    }

    /// Sets stereo pan `balance` clamped to `-1.0` (left) through `1.0` (right).
    #[inline]
    pub fn set_balance(&mut self, balance: f32) {
        self.balance = balance.clamp(-1.0, 1.0);
        crate::map_log!(5, "[DSP] Setting balance={}", self.balance);
        self.equalizer.set_balance(self.balance);
    }

    /// Enables or disables monophonic downmixing according to `mono`.
    #[inline]
    pub fn set_mono(&mut self, mono: bool) {
        self.mono = mono;
        crate::map_log!(5, "[DSP] Setting mono={}", mono);
        self.equalizer.set_mono(mono);
    }

    /// Sets local stage `volume` multiplier (clamped to non-negative values).
    #[inline]
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.max(0.0);
        crate::map_log!(5, "[DSP] Setting volume={}", self.volume);
    }

    /// Processes interleaved audio `samples` in-place through the DSP chain.
    #[inline]
    pub fn process(&mut self, samples: &mut [f32]) {
        if samples.is_empty() {
            return;
        }

        let is_dormant = self.reverb.is_dormant()
            && self.spatial_panner.is_dormant()
            && self.crossfeed.is_dormant();
        let has_input = samples.iter().any(|&s| s.abs() > 1e-6);

        // If dormant (reverb, spatial panner, and crossfeed buffers empty) and no incoming signal,
        // advance any active idle orbit on the audio clock and return with negligible CPU cost.
        if is_dormant && !has_input {
            if self.spatial_panner.is_orbiting() {
                self.spatial_panner
                    .advance_orbit_idle(samples.len() / self.channels.max(1));
            }
            return;
        }

        // 1-3. Preamp -> 10-band ISO 266 DF2T EQ -> Mid/Side Stereo Widener (bypassed when mono)
        if has_input {
            self.equalizer
                .preamp
                .process_interleaved(samples, self.channels);
            self.equalizer
                .bands
                .process_interleaved(samples, self.channels);
            self.equalizer
                .stereo
                .process_spatializer(samples, self.channels);
        }

        // 4. Dedicated 2D Circular Spatial Panner + Orbit (ILD, ITD, Head Shadow & Distance)
        self.spatial_panner.process_frames(samples, self.channels);

        // 5. Algorithmic Stereo Reverb (Freeverb)
        self.reverb.process_frames(samples, self.channels);

        // 6. Bauer BS2B Headphone Crossfeed (skipped when mono downmix is enabled)
        if !self.mono {
            self.crossfeed.process_frames(samples, self.channels);
        }

        // 7. True Monophonic Downmix (folds spatial/reverb/crossfeed tails evenly to L == R)
        self.equalizer
            .stereo
            .process_mono(samples, self.channels);

        // 8. Smoothed Stereo L/R Balance (applied after mono/reverb for accessibility & hard panning)
        self.equalizer
            .stereo
            .process_balance(samples, self.channels);

        // 9. Local Stage Volume Gain Scaling
        if (self.volume - 1.0).abs() > 1e-4 {
            for s in samples.iter_mut() {
                *s *= self.volume;
            }
        }
    }
}
