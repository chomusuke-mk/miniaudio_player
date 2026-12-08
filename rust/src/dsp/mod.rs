//! Digital Signal Processing (DSP) algorithms, filters, analysis, and spatialization.

pub mod analysis;
pub mod biquad;
pub mod chain;
pub mod channel_matrix;
pub mod chromaprint_fast;
pub mod crossfeed;
pub mod ducking;
pub mod equalizer;
pub mod limiter;
pub mod replaygain;
pub mod resampler;
pub mod reverb;
pub mod silence;
pub mod sonic;
pub mod spatial;
pub mod spatial_panner;
pub mod visualizer;
pub mod voice_pool;

pub use analysis::{
    analyze_audio_source, AdaptiveWaveformAccumulator, Bs1770LoudnessAnalyzer, ReplayGainData,
};
pub use biquad::BiquadDf2t;
pub use chain::DspChain;
pub use channel_matrix::ChannelMatrix;
pub use crossfeed::{Bs2bCrossfeed, CrossfeedConfig};
pub use ducking::{AutoDucker, ManualDucker};
pub use equalizer::{Equalizer, EqualizerParams, ReplayGainConfig};
pub use limiter::SoftLimiter;
pub use replaygain::ReplayGainScanner;
pub use resampler::RubatoResampler;
pub use reverb::{Freeverb, ReverbConfig};
pub use silence::{SilenceConfig, SilenceDetector, SilenceMode, SilenceState};
pub use sonic::SonicStream;
pub use spatial::{
    DistanceModel, SpatialEmitter, SpatialEvaluation, SpatialListener, SpatialProcessor, Vector3,
};
pub use spatial_panner::{
    DEFAULT_ORBIT_SPEED_RAD_PER_SEC, ORBIT_CENTER_THRESHOLD, ORBIT_DEFAULT_RADIUS, SpatialPanner,
    SpatialPannerConfig,
};
pub use visualizer::{Visualizer, VisualizerData};
