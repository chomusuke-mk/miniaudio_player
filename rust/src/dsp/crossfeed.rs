//! Bauer Stereophonic-to-Binaural (BS2B) Crossfeed Filter for headphone listening.

use std::f64::consts::PI;

/// BS2B crossfeed configuration parameters.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossfeedConfig {
    /// Whether crossfeed processing is actively applied.
    pub enabled: bool,
    /// Lowpass cutoff frequency in Hertz (typically 300 Hz to 2000 Hz, default 700 Hz).
    pub cutoff_hz: f32,
    /// Crossfeed attenuation / feed level in decibels (typically 1.0 dB to 15.0 dB, default 4.5 dB).
    pub feed_db: f32,
}

impl Default for CrossfeedConfig {
    /// Returns a disabled [`CrossfeedConfig`] with 700 Hz cutoff and 4.5 dB feed level.
    fn default() -> Self {
        Self {
            enabled: false,
            cutoff_hz: 700.0,
            feed_db: 4.5,
        }
    }
}

impl CrossfeedConfig {
    /// Moffat-Bauer standard curve (700 Hz cutoff, 4.5 dB crossfeed).
    pub const MOFFAT_BAUER: Self = Self {
        enabled: true,
        cutoff_hz: 700.0,
        feed_db: 4.5,
    };
}

/// Bauer stereophonic-to-binaural (BS2B) crossfeed processor reducing headphone listening fatigue.
#[derive(Debug, Clone)]
pub struct Bs2bCrossfeed {
    /// Active crossfeed filter parameters.
    config: CrossfeedConfig,
    /// Clamped operating sample rate in Hz (`2000..=384000`).
    sample_rate: u32,
    /// Lowpass crossfeed path input coefficient.
    a0_lo: f32,
    /// Lowpass crossfeed path feedback pole coefficient.
    b1_lo: f32,
    /// High-boost direct path feedforward coefficient 0.
    a0_hi: f32,
    /// High-boost direct path feedforward coefficient 1.
    a1_hi: f32,
    /// High-boost direct path feedback pole coefficient.
    b1_hi: f32,
    /// Overall normalization gain applied to the crossfed stereo output.
    gain: f32,

    /// Previous raw input sample per channel (`[left, right]`) for the high-boost shelf.
    asis: [f32; 2],
    /// Lowpass crossfeed filter state per channel (`[left, right]`).
    lo: [f32; 2],
    /// High-boost filter state per channel (`[left, right]`).
    hi: [f32; 2],
}

impl Bs2bCrossfeed {
    /// Constructs a `Bs2bCrossfeed` instance with the given `sample_rate` and crossfeed `config`.
    pub fn new(sample_rate: u32, config: CrossfeedConfig) -> Self {
        let mut cf = Self {
            config,
            sample_rate: sample_rate.clamp(2000, 384000),
            a0_lo: 0.0,
            b1_lo: 0.0,
            a0_hi: 0.0,
            a1_hi: 0.0,
            b1_hi: 0.0,
            gain: 1.0,
            asis: [0.0; 2],
            lo: [0.0; 2],
            hi: [0.0; 2],
        };
        cf.recalculate();
        cf
    }

    /// Sets the crossfeed `config`, clearing filter delay state when disabled,
    /// and recalculates filter coefficients when changed.
    pub fn set_config(&mut self, config: CrossfeedConfig) {
        if self.config != config {
            self.config = config;
            if !config.enabled {
                self.lo = [0.0; 2];
                self.hi = [0.0; 2];
                self.asis = [0.0; 2];
            }
            self.recalculate();
        }
    }

    /// Returns the active [`CrossfeedConfig`].
    #[inline]
    pub fn config(&self) -> CrossfeedConfig {
        self.config
    }

    /// Returns `true` when crossfeed is disabled or all internal filter state is effectively silent.
    #[inline]
    pub fn is_dormant(&self) -> bool {
        if !self.config.enabled {
            return true;
        }
        self.lo[0].abs() <= 1e-6
            && self.lo[1].abs() <= 1e-6
            && self.hi[0].abs() <= 1e-6
            && self.hi[1].abs() <= 1e-6
            && self.asis[0].abs() <= 1e-6
            && self.asis[1].abs() <= 1e-6
    }

    /// Updates the `sample_rate` and recalculates filter coefficients when changed.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.clamp(2000, 384000);
        if self.sample_rate != sr {
            self.sample_rate = sr;
            self.recalculate();
        }
    }

    /// Processes interleaved `samples` across `channels` in-place, applying binaural crossfeed mixing.
    pub fn process_frames(&mut self, samples: &mut [f32], channels: usize) {
        if !self.config.enabled || channels < 2 || samples.is_empty() {
            return;
        }

        let frame_count = samples.len() / channels;

        let a0_lo = self.a0_lo;
        let b1_lo = self.b1_lo;
        let a0_hi = self.a0_hi;
        let a1_hi = self.a1_hi;
        let b1_hi = self.b1_hi;
        let gain = self.gain;

        let mut lo0 = self.lo[0];
        let mut lo1 = self.lo[1];
        let mut hi0 = self.hi[0];
        let mut hi1 = self.hi[1];
        let mut asis0 = self.asis[0];
        let mut asis1 = self.asis[1];

        for f in 0..frame_count {
            let idx = f * channels;
            let in_l = samples[idx];
            let in_r = samples[idx + 1];

            // Lowpass filter
            lo0 = a0_lo * in_l + b1_lo * lo0;
            lo1 = a0_lo * in_r + b1_lo * lo1;

            // Highboost filter
            hi0 = a0_hi * in_l + a1_hi * asis0 + b1_hi * hi0;
            hi1 = a0_hi * in_r + a1_hi * asis1 + b1_hi * hi1;
            asis0 = in_l;
            asis1 = in_r;

            // Crossfeed sum
            let out_l = (hi0 + lo1) * gain;
            let out_r = (hi1 + lo0) * gain;

            // Anti-denormal flush
            if lo0.abs() < 1e-20 {
                lo0 = 0.0;
            }
            if lo1.abs() < 1e-20 {
                lo1 = 0.0;
            }
            if hi0.abs() < 1e-20 {
                hi0 = 0.0;
            }
            if hi1.abs() < 1e-20 {
                hi1 = 0.0;
            }

            samples[idx] = out_l;
            samples[idx + 1] = out_r;
        }

        self.lo[0] = lo0;
        self.lo[1] = lo1;
        self.hi[0] = hi0;
        self.hi[1] = hi1;
        self.asis[0] = asis0;
        self.asis[1] = asis1;
    }

    /// Recomputes first-order lowpass, high-boost, and normalization coefficients from `config` and `sample_rate`.
    fn recalculate(&mut self) {
        if !self.config.enabled {
            return;
        }

        let fc_lo = (self.config.cutoff_hz as f64).clamp(300.0, 2000.0);
        let lev_db = (self.config.feed_db as f64).clamp(1.0, 15.0);

        let gb_lo = lev_db * (-5.0 / 6.0) - 3.0;
        let gb_hi = lev_db / 6.0 - 3.0;

        let g_lo = 10.0f64.powf(gb_lo / 20.0);
        let g_hi = 1.0 - 10.0f64.powf(gb_hi / 20.0);
        let fc_hi = fc_lo * 2.0f64.powf((gb_lo - 20.0 * g_hi.log10()) / 12.0);

        let srate = self.sample_rate as f64;
        let x_lo = (-2.0 * PI * fc_lo / srate).exp();
        self.b1_lo = x_lo as f32;
        self.a0_lo = (g_lo * (1.0 - x_lo)) as f32;

        let x_hi = (-2.0 * PI * fc_hi / srate).exp();
        self.b1_hi = x_hi as f32;
        self.a0_hi = (1.0 - g_hi * (1.0 - x_hi)) as f32;
        self.a1_hi = (-x_hi) as f32;

        self.gain = (1.0 / (1.0 - g_hi + g_lo)) as f32;
    }
}
