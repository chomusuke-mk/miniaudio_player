//! Complete DSP Chain, Channel Matrix, 3D Spatial Audio, Auto-Ducking, and Voice Pool Tests.

mod common;

use common::SignalGenerator;
use miniaudio_player::dsp::biquad::BiquadDf2t;
use miniaudio_player::dsp::chain::DspChain;
use miniaudio_player::dsp::channel_matrix::ChannelMatrix;
use miniaudio_player::dsp::crossfeed::{Bs2bCrossfeed, CrossfeedConfig};
use miniaudio_player::core::input_manager::{ActiveInputNode, InputManager};
use miniaudio_player::dsp::ducking::{AutoDucker, ManualDucker};
use miniaudio_player::dsp::equalizer::Equalizer;
use miniaudio_player::dsp::limiter::SoftLimiter;
use miniaudio_player::dsp::resampler::RubatoResampler;
use miniaudio_player::dsp::reverb::{Freeverb, ReverbConfig};
use miniaudio_player::dsp::silence::{SilenceConfig, SilenceDetector, SilenceMode, SilenceState};
use miniaudio_player::dsp::sonic::SonicStream;
use miniaudio_player::dsp::spatial::{
    DistanceModel, SpatialEmitter, SpatialListener, SpatialProcessor, Vector3,
};
use miniaudio_player::dsp::visualizer::Visualizer;

#[test]
fn test_biquad_peaking_and_nyquist_rejection() {
    let mut filter = BiquadDf2t::peaking(1000.0, 44100.0, 12.0, 1.15);
    let sine = SignalGenerator::sine_wave_f32(4410, 44100, 1, 1000.0);

    let mut max_in = 0.0f32;
    let mut max_out = 0.0f32;
    for &s in &sine {
        max_in = max_in.max(s.abs());
        max_out = max_out.max(filter.process(s).abs());
    }
    assert!(max_out > max_in * 2.5);

    // Invalid / above-Nyquist frequency returns identity filter without silent parameter patching
    let mut nyquist_filter = BiquadDf2t::peaking(25000.0, 44100.0, 12.0, 1.0);
    assert_eq!(nyquist_filter.process(0.5), 0.5);

    // Anti-denormal protection
    let subnormal = f32::from_bits(0x0000_0001);
    let out = filter.process(subnormal);
    assert!(!out.is_nan());
    assert!(!out.is_subnormal() || out == 0.0);
}

#[test]
fn test_equalizer_stages_and_crossfeed_reverb_limiter() {
    let mut eq = Equalizer::new(2, 48000);
    let samples = vec![1.0, 0.0, 1.0, 0.0];
    eq.set_mono(true);
    for _ in 0..1000 {
        let mut tmp = samples.clone();
        eq.process_interleaved(&mut tmp);
    }
    let mut test_frame = vec![1.0, 0.0];
    eq.process_interleaved(&mut test_frame);
    assert!((test_frame[0] - test_frame[1]).abs() < 0.05);

    // Crossfeed crosstalk
    let mut cf = Bs2bCrossfeed::new(44100, CrossfeedConfig::MOFFAT_BAUER);
    let mut stereo = vec![1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
    cf.process_frames(&mut stereo, 2);
    let right_energy: f32 = stereo
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .map(|(_, &s)| s.abs())
        .sum();
    assert!(right_energy > 0.05);

    // Freeverb impulse response
    let mut reverb = Freeverb::new(44100);
    reverb.set_config(ReverbConfig {
        enabled: 1,
        room_size: 0.8,
        damping: 0.2,
        width: 1.0,
        wet: 1.0,
        dry: 0.0,
    });
    let mut buf = vec![0.0f32; 4000];
    buf[0] = 1.0;
    buf[1] = 1.0;
    reverb.process_frames(&mut buf, 2);
    let tail_energy: f32 = buf[1000..3000].iter().map(|s| s.abs()).sum();
    assert!(tail_energy > 0.1);

    // Soft limiter
    let limiter = SoftLimiter::new(true);
    let mut high_signal = vec![5.0f32, -3.0f32, 10.0f32, -50.0f32];
    limiter.process_frames(&mut high_signal);
    for &s in &high_signal {
        assert!(s.abs() < 1.0 && s.abs() >= 0.95);
    }
}

#[test]
fn test_silence_detector_sonic_visualizer_and_dsp_chain() {
    let mut det = SilenceDetector::new(2, 44100);
    det.set_config(SilenceConfig {
        enabled: true,
        mode: SilenceMode::Continuous,
        threshold_db: -40.0,
        min_silence_duration_ms: 100,
        padding_ms: 20,
    });
    let silence = vec![0.0f32; 44100 * 2];
    let mut out = vec![0.0f32; silence.len()];
    let (out_frames, in_frames) = det.process_frames(&silence, &mut out);
    assert_eq!(in_frames, 44100);
    assert!(det.saved_frames() > 10000);
    assert_eq!(det.state(), SilenceState::Skipping);
    assert!(out_frames < in_frames);

    // SonicStream 2x speed and >140dB dynamic range
    let mut sonic = SonicStream::new(44100, 2);
    sonic.set_speed(2.0);
    let sine = SignalGenerator::sine_wave_f32(22050, 44100, 2, 440.0);
    assert!(sonic.write_float(&sine));
    sonic.flush();
    let avail = sonic.samples_available();
    assert!((avail as isize - 11025).abs() < 2000);

    // Visualizer 1kHz band
    let mut vis = Visualizer::new(1, 44100);
    vis.set_enabled(true);
    let sine_1k = SignalGenerator::sine_wave_f32(8820, 44100, 1, 1000.0);
    vis.process_frames(&sine_1k);
    let data = vis.get_data();
    assert!(data.peak > 0.9 && data.bands[5] > 0.5);

    // DspChain integration
    let mut chain = DspChain::new(2, 44100);
    chain.set_volume(0.8);
    chain.set_limiter_enabled(true);
    let mut chain_in = SignalGenerator::sine_wave_f32(4410, 44100, 2, 440.0);
    chain.process_frames(&mut chain_in);
    assert!(chain_in.iter().all(|&s| s.abs() <= 1.0));
}

#[test]
fn test_rubato_resampler() {
    let sine = SignalGenerator::sine_wave_f32(4410, 44100, 2, 440.0);
    let mut resampler = RubatoResampler::new(44100, 48000, 2, 1024).unwrap();
    let mut out_stream = Vec::new();
    let written = resampler.process_interleaved(&sine, &mut out_stream).unwrap();
    let flushed = resampler.flush(&mut out_stream).unwrap();
    assert!(written + flushed > 0);
    assert!(!out_stream.is_empty());

    // 192 kHz -> 48 kHz downsampling
    let input_192k = SignalGenerator::sine_wave_f32(19200, 192000, 2, 1000.0);
    let mut downsampler = RubatoResampler::new(192000, 48000, 2, 1024).unwrap();
    let mut out_48k = Vec::new();
    downsampler.process_interleaved(&input_192k, &mut out_48k).unwrap();
    downsampler.flush(&mut out_48k).unwrap();
    let frames_48k = out_48k.len() / 2;
    assert!((frames_48k as i32 - 4800).abs() < 200);
}

#[test]
fn test_channel_matrix_upmix_and_surround_downmix() {
    // 1 -> 2 upmix
    let mut m_1_2 = ChannelMatrix::new(1, 2);
    let mut out = Vec::new();
    m_1_2.process_interleaved(&[0.5, -0.25], &mut out);
    assert_eq!(out, vec![0.5, 0.5, -0.25, -0.25]);

    // 2 -> 1 downmix
    let mut m_2_1 = ChannelMatrix::new(2, 1);
    m_2_1.process_interleaved(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], &mut out);
    assert_eq!(out, vec![0.5, 0.5, 0.0]);

    // 5.1 (6ch) -> Stereo downmix
    let mut m_6_2 = ChannelMatrix::new(6, 2);
    m_6_2.process_interleaved(&[1.0; 6], &mut out);
    assert_eq!(out.len(), 2);
    assert!((out[0] - out[1]).abs() < 1e-5 && out[0] > 0.99 && out[0] < 1.01);

    // 7.1 (8ch) -> Stereo downmix
    let mut m_8_2 = ChannelMatrix::new(8, 2);
    m_8_2.process_interleaved(&[0.8; 8], &mut out);
    assert_eq!(out.len(), 2);
    assert!(out.iter().all(|&s| s.abs() <= 1.05));
}

#[test]
fn test_spatial_processor_doppler_panning_and_attenuation() {
    let v1 = Vector3::new(1.0, 2.0, 3.0);
    let v2 = Vector3::new(4.0, 5.0, 6.0);
    assert_eq!(v1.add(&v2), Vector3::new(5.0, 7.0, 9.0));
    assert_eq!(v2.sub(&v1), Vector3::new(3.0, 3.0, 3.0));
    assert_eq!(v1.dot(&v2), 32.0);

    let listener = SpatialListener::default();
    let mut emitter = SpatialEmitter {
        position: Vector3::new(0.0, 0.0, 100.0),
        velocity: Vector3::new(0.0, 0.0, -34.33),
        ..Default::default()
    };

    // Approaching emitter increases pitch
    let eval_app = SpatialProcessor::evaluate(&listener, &emitter, 343.3);
    assert!(eval_app.doppler_ratio > 1.10 && eval_app.doppler_ratio < 1.12);

    // Receding emitter decreases pitch
    emitter.velocity = Vector3::new(0.0, 0.0, 34.33);
    let eval_rec = SpatialProcessor::evaluate(&listener, &emitter, 343.3);
    assert!(eval_rec.doppler_ratio > 0.90 && eval_rec.doppler_ratio < 0.92);

    // Supersonic clamping
    emitter.velocity = Vector3::new(0.0, 0.0, -700.0);
    let eval_sup = SpatialProcessor::evaluate(&listener, &emitter, 343.3);
    assert!(eval_sup.doppler_ratio <= 4.0 && eval_sup.doppler_ratio >= 0.1);

    // Azimuth panning right & left
    emitter.velocity = Vector3::default();
    emitter.position = Vector3::new(10.0, 0.0, 0.0);
    assert!((SpatialProcessor::evaluate(&listener, &emitter, 343.3).pan - 1.0).abs() < 1e-4);
    emitter.position = Vector3::new(-10.0, 0.0, 0.0);
    assert!((SpatialProcessor::evaluate(&listener, &emitter, 343.3).pan - (-1.0)).abs() < 1e-4);

    // Distance attenuation & slew smoothing
    emitter.min_distance = 10.0;
    emitter.max_distance = 100.0;
    emitter.distance_model = DistanceModel::Linear;
    emitter.position = Vector3::new(0.0, 0.0, 55.0);
    let eval_lin = SpatialProcessor::evaluate(&listener, &emitter, 343.3);
    assert!((eval_lin.gain - 0.5).abs() < 1e-3);
}

#[test]
fn test_music_dsp_spatial_panner_stage_preserves_master_volume_and_balance() {
    use miniaudio_player::core::dsp_processor::DspProcessor;
    use miniaudio_player::dsp::spatial_panner::{ORBIT_DEFAULT_RADIUS, SpatialPannerConfig};

    let sr = 48000;
    let mut dsp = DspProcessor::new(sr, 2);
    dsp.set_volume(0.85);
    dsp.set_balance(0.15);

    // Enable dedicated Spatial Panner on hard left / slight front
    dsp.set_spatial_panner(SpatialPannerConfig {
        enabled: true,
        x: -2.0,
        y: 0.5,
        ..Default::default()
    });

    // Must never overwrite master volume or master balance
    assert!((dsp.volume - 0.85).abs() < 1e-6);
    assert!((dsp.balance - 0.15).abs() < 1e-6);

    // Coordinates must be normalized strictly onto the unit disk
    let active_cfg = dsp.spatial_panner.config();
    let r = (active_cfg.x * active_cfg.x + active_cfg.y * active_cfg.y).sqrt();
    assert!(active_cfg.enabled);
    assert!(r <= 1.0 + 1e-5);
    assert!(active_cfg.x < -0.9 && active_cfg.y > 0.2);

    // Orbit from center (0, 0) transports onto r == 0.66 while leaving volume & balance untouched
    dsp.set_spatial_panner(SpatialPannerConfig {
        enabled: true,
        x: 0.0,
        y: 0.0,
        orbit: true,
        ..Default::default()
    });
    assert!((dsp.volume - 0.85).abs() < 1e-6);
    assert!((dsp.balance - 0.15).abs() < 1e-6);
    let orbit_cfg = dsp.spatial_panner.config();
    assert!(orbit_cfg.orbit);
    assert!((orbit_cfg.x - 0.0).abs() < 1e-6);
    assert!((orbit_cfg.y - ORBIT_DEFAULT_RADIUS).abs() < 1e-6);

    // Reset master balance to neutral and confirm spatial panner alone shifts L > R
    let mut isolated = DspProcessor::new(sr, 2);
    isolated.set_spatial_panner(SpatialPannerConfig {
        enabled: true,
        x: -1.0,
        y: 0.0,
        ..Default::default()
    });
    assert_eq!(isolated.balance, 0.0);
    assert_eq!(isolated.volume, 1.0);

    let mut samples = SignalGenerator::sine_wave_f32(2048, sr, 2, 1000.0);
    isolated.process(&mut samples);
    assert_eq!(isolated.balance, 0.0);
    assert_eq!(isolated.volume, 1.0);

    let left_rms: f32 = (samples[1024..]
        .iter()
        .step_by(2)
        .map(|s| s * s)
        .sum::<f32>()
        / 512.0)
        .sqrt();
    let right_rms: f32 = (samples[1025..]
        .iter()
        .step_by(2)
        .map(|s| s * s)
        .sum::<f32>()
        / 512.0)
        .sqrt();
    assert!(
        left_rms > right_rms * 3.0,
        "expected left-panned music energy >> right without mutating balance: L={left_rms}, R={right_rms}"
    );
}

#[test]
fn test_auto_ducker_sidechain_envelope() {
    let mut ducker = AutoDucker::new(48000);
    assert!(!ducker.enabled);
    ducker.set_params(true, -14.0, -30.0, 5.0, 20.0, 30.0);

    let voice_speech = vec![0.5f32; 960];
    let mut env = vec![1.0f32; 960];

    for _ in 0..10 {
        ducker.compute_gain_envelope(&voice_speech, &mut env);
    }
    assert!(ducker.is_ducking());
    let expected_duck = 10.0f32.powf(-14.0 / 20.0);
    let end_gain = *env.last().unwrap();
    assert!((end_gain - expected_duck).abs() < 0.05);

    let voice_silence = vec![0.0f32; 960];
    for _ in 0..30 {
        ducker.compute_gain_envelope(&voice_silence, &mut env);
    }
    assert!((*env.last().unwrap() - 1.0).abs() < 0.05);
    assert!(!ducker.is_ducking());
}

#[test]
fn test_manual_ducker_toggle_and_timed_auto_release() {
    let sr = 48_000u32;
    let mut manual = ManualDucker::new(sr);
    let mut env = vec![1.0f32; 960]; // 20 ms per block

    // Idle fast-path returns false without modifying buffer.
    assert!(!manual.is_ducking());
    assert!(!manual.compute_gain_envelope(&mut env));

    // 1. Toggle mode: ramp smoothly down to -12 dB (~0.251).
    manual.set_ducking(true, -12.0, 10.0, 20.0, None);
    assert!(manual.is_ducking());
    for _ in 0..6 {
        assert!(manual.compute_gain_envelope(&mut env));
    }
    let expected_duck = 10.0f32.powf(-12.0 / 20.0);
    assert!(
        (*env.last().unwrap() - expected_duck).abs() < 0.02,
        "expected manual duck near {expected_duck}, got {}",
        *env.last().unwrap()
    );

    // Disengage manually and verify smooth recovery back to unity.
    manual.set_ducking(false, -12.0, 10.0, 20.0, None);
    for _ in 0..12 {
        manual.compute_gain_envelope(&mut env);
    }
    assert!(!manual.is_ducking());
    assert!(!manual.compute_gain_envelope(&mut env));

    // 2. Timed mode: auto-release after 60 ms without calling set_ducking(false).
    manual.set_ducking(true, -12.0, 5.0, 15.0, Some(60));
    assert!(manual.is_ducking());
    for _ in 0..2 {
        assert!(manual.compute_gain_envelope(&mut env));
    }
    assert!(manual.current_gain() < 0.35);
    for _ in 0..15 {
        manual.compute_gain_envelope(&mut env);
    }
    assert!(!manual.is_ducking());
    assert!((manual.current_gain() - 1.0).abs() < 1e-4);

    // 3. Arbitration with microphone AutoDucker inside InputManager uses min() (no compounding).
    let (capture_node, _) =
        miniaudio_player::core::capture::DeviceCaptureNode::new(sr, 1, 960, None)
            .expect("DeviceCaptureNode::new failed");
    let mut input_mgr = InputManager::new(sr, 2);
    let (mut prod, cons) = rtrb::RingBuffer::<f32>::new(4096);
    for _ in 0..960 {
        let _ = prod.push(0.5); // loud voice -> triggers -14 dB (~0.20)
    }
    let mut mic_ducker = AutoDucker::new(sr);
    mic_ducker.set_params(true, -14.0, -30.0, 5.0, 20.0, 30.0);
    input_mgr.active_inputs.push(ActiveInputNode {
        device_id: "test_mic".to_string(),
        resolved_id: "test_mic".to_string(),
        config: miniaudio_player::api::types::RustAudioInputConfig {
            volume: 1.0,
            ducking: Some(miniaudio_player::api::types::RustDuckingConfig {
                enabled: true,
                ducking_db: -14.0,
                threshold_db: -30.0,
                attack_ms: 5.0,
                hold_ms: 20.0,
                release_ms: 30.0,
            }),
            monitor_direct: false,
            monitor_volume: 1.0,
        },
        capture_node,
        consumer: cons,
        ducker: mic_ducker,
        scratch_buffer: vec![0.0; 960],
        jitter: Default::default(),
    });

    // External manual envelope asks for -6 dB (~0.501), mic asks for -14 dB (~0.20).
    let ext_env = vec![0.501f32; 960];
    let mut music = vec![1.0f32; 960 * 2];
    let mut voice_out = vec![0.0f32; 960 * 2];
    input_mgr.process_with_external_duck(&mut music, &mut voice_out, Some(&ext_env));
    let tail_gain = music[music.len() - 1];
    // Arbitrated gain must converge toward mic's deeper ~0.20 gain (or <= 0.501), never 0.501 * 0.20 (~0.10).
    assert!(
        tail_gain <= 0.501 && tail_gain > 0.17,
        "arbitrated gain must not compound mic and manual attenuation: got {tail_gain}"
    );
}

/// Helper to parse substring between two delimiters in command output.
fn parse_between<'a>(text: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    let start = text.find(prefix)? + prefix.len();
    let rest = &text[start..];
    let end = rest.find(suffix)?;
    Some(rest[..end].trim())
}

#[test]
fn test_audio_analysis_ffmpeg_reference_comparison() {
    // Verify ffmpeg availability
    let ffmpeg_check = std::process::Command::new("ffmpeg")
        .arg("-version")
        .output();
    let ffmpeg_available = match ffmpeg_check {
        Ok(out) => out.status.success(),
        Err(_) => false,
    };

    if !ffmpeg_available {
        eprintln!("SKIPPING test_audio_analysis_ffmpeg_reference_comparison: ffmpeg is not installed or not in PATH.");
        return;
    }

    struct TestCase {
        filename: &'static str,
        float_decoder: bool,
    }

    let cases = [
        TestCase { filename: "17_Running_To_Meet_The_Sun.wav", float_decoder: true },
        TestCase { filename: "04_Belaya_Tishina.flac", float_decoder: true },
        TestCase { filename: "01_Apex_Momentum.mp3", float_decoder: true },
        TestCase { filename: "05_Burning_in_the_Electric_Light.ogg", float_decoder: true },
        TestCase { filename: "02_Bailando_con_tu_recuerdo.opus", float_decoder: true },
        TestCase { filename: "06_Calculated_Motion_aac.m4a", float_decoder: true },
        TestCase { filename: "07_Fevered_Strings_alac.m4a", float_decoder: true },
    ];

    for case in cases {
        let path = common::FixtureResolver::resolve(case.filename);
        let path_str = path.to_str().expect("Valid UTF-8 fixture path");

        // Execute ffmpeg with replaygain and ebur128 filters
        let output = std::process::Command::new("ffmpeg")
            .args(["-i", path_str, "-af", "replaygain,ebur128=peak=true", "-f", "null", "-"])
            .output()
            .expect("Failed to execute ffmpeg process");
        let stderr = String::from_utf8_lossy(&output.stderr);

        // 1. Parse track_gain
        let ffmpeg_gain: f32 = parse_between(&stderr, "track_gain = ", " dB")
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("Could not parse track_gain from ffmpeg for {}", case.filename));

        // 2. Parse track_peak
        let ffmpeg_peak: f32 = parse_between(&stderr, "track_peak = ", "\n")
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("Could not parse track_peak from ffmpeg for {}", case.filename));

        // 3. Parse summary integrated loudness (I: ... LUFS after 'Summary:')
        let summary_idx = stderr.rfind("Summary:").expect("ffmpeg output must contain Summary section");
        let ffmpeg_lufs: f32 = parse_between(&stderr[summary_idx..], "I:", "LUFS")
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("Could not parse integrated LUFS from ffmpeg for {}", case.filename));

        // Execute application analysis
        let config = miniaudio_player::api::types::RustAnalysisConfig {
            replay_gain: true,
            waveform: true,
            metadata: false,
            chromaprint: false,
            target_lufs: -18.0,
            waveform_points: 72,
            max_duration_ms: None,
        };
        let source = miniaudio_player::core::dual_source::AudioSourceCore {
            source: path_str.to_string(),
            ..Default::default()
        };
        let analysis = miniaudio_player::dsp::analyze_audio_source(source, config)
            .expect("Audio analysis failed");

        println!(
            "[{:18}] App: gain={:6.2} dB, peak={:8.6}, lufs={:5.1} | FFmpeg: gain={:6.2} dB, peak={:8.6}, lufs={:5.1}",
            case.filename,
            analysis.replay_gain_db,
            analysis.replay_gain_peak,
            analysis.integrated_lufs,
            ffmpeg_gain,
            ffmpeg_peak,
            ffmpeg_lufs,
        );

        // 1. ReplayGain dB comparison (practically identical, <= 0.15 dB delta across all formats)
        let gain_delta = (analysis.replay_gain_db - ffmpeg_gain).abs();
        assert!(
            gain_delta < 0.15,
            "ReplayGain dB mismatch for {}: app={}, ffmpeg={}, delta={}",
            case.filename, analysis.replay_gain_db, ffmpeg_gain, gain_delta
        );

        // 2. Integrated LUFS comparison (practically identical, <= 0.2 LUFS delta across all formats)
        let lufs_delta = (analysis.integrated_lufs - ffmpeg_lufs).abs();
        assert!(
            lufs_delta < 0.2,
            "Integrated LUFS mismatch for {}: app={}, ffmpeg={}, delta={}",
            case.filename, analysis.integrated_lufs, ffmpeg_lufs, lufs_delta
        );

        // 3. Peak comparison
        if case.float_decoder {
            // For formats with float decoders (WAV, FLAC, MP3, OGG, OPUS), peak matches FFmpeg closely
            let peak_delta = (analysis.replay_gain_peak - ffmpeg_peak).abs();
            assert!(
                peak_delta < 0.01,
                "Peak mismatch for {}: app={}, ffmpeg={}, delta={}",
                case.filename, analysis.replay_gain_peak, ffmpeg_peak, peak_delta
            );
        } else {
            // For AAC/M4A via symphonia-adapter-fdk-aac, the C library outputs 16-bit signed PCM (AudioBuffer<i16>),
            // which saturates at 32767 / 32768.0 = 0.99997 ~= 1.0000.
            assert!(
                analysis.replay_gain_peak <= 1.0001 && analysis.replay_gain_peak >= 0.99,
                "AAC peak expected ~1.0 for clamped 16-bit integer PCM: app={}",
                analysis.replay_gain_peak
            );
        }

        // 4. Waveform validation: ensure waveform has true musical energy dynamics (not a flat tube)
        assert_eq!(analysis.waveform_peaks.len(), 72);
        let min_wf = analysis.waveform_peaks.iter().copied().fold(f32::INFINITY, f32::min);
        let max_wf = analysis.waveform_peaks.iter().copied().fold(0.0f32, f32::max);
        assert!(
            max_wf >= 0.99,
            "Waveform should normalize peak to 1.0: got max={}",
            max_wf
        );
        assert!(
            min_wf < 0.45,
            "Waveform should have quiet sections, not be a flat tube: got min={}",
            min_wf
        );
        let spread = max_wf - min_wf;
        assert!(
            spread > 0.3,
            "Waveform should have significant dynamic range: got spread={}",
            spread
        );
    }
}

fn rms_channel(buf: &[f32], ch: usize, channels: usize) -> f32 {
    let mut sum_sq = 0.0f64;
    let mut count = 0usize;
    for frame in buf.chunks_exact(channels) {
        let v = frame[ch] as f64;
        sum_sq += v * v;
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        (sum_sq / count as f64).sqrt() as f32
    }
}

#[test]
fn test_dsp_order_no_double_eq_in_player() {
    use miniaudio_player::core::dsp_processor::DspProcessor;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;
    use miniaudio_player::dsp::equalizer::EqualizerParams;

    let player = MiniaudioPlayer::new(48000, 2, 1024, 16, None, None).unwrap();
    assert!(
        !player.music_manager.inner.deck_a.eq_params.enabled,
        "deck_a EQ must remain disabled inside MiniaudioPlayer to avoid double-EQ"
    );
    assert!(
        !player.music_manager.inner.deck_b.eq_params.enabled,
        "deck_b EQ must remain disabled inside MiniaudioPlayer to avoid double-EQ"
    );

    let mut dsp = DspProcessor::new(48000, 2);
    let eq = EqualizerParams {
        enabled: true,
        hz1k: 6.0,
        ..EqualizerParams::default()
    };
    dsp.set_equalizer(&eq);

    let input = SignalGenerator::sine_wave_f32(4096, 48000, 2, 1000.0);
    let mut buf = input.clone();
    dsp.process(&mut buf);

    // Measure settled second half: +6 dB is ~1.995x (double-EQ +12 dB would be ~3.98x).
    let half = buf.len() / 2;
    let in_rms = rms_channel(&input[half..], 0, 2);
    let out_rms = rms_channel(&buf[half..], 0, 2);
    let ratio = out_rms / in_rms;
    assert!(
        (1.7..=2.3).contains(&ratio),
        "Expected single +6 dB EQ ratio in [1.7, 2.3], got {ratio:.3}"
    );
}

#[test]
fn test_dsp_order_mono_folds_reverb_and_spatial_panner_tails() {
    use miniaudio_player::core::dsp_processor::DspProcessor;
    use miniaudio_player::dsp::spatial_panner::SpatialPannerConfig;

    let mut dsp = DspProcessor::new(48000, 2);
    dsp.set_spatial_panner(SpatialPannerConfig {
        enabled: true,
        x: -1.0,
        y: 0.0,
        orbit: false,
        orbit_speed: 0.0,
    });
    dsp.set_reverb(ReverbConfig {
        enabled: 1,
        room_size: 0.8,
        damping: 0.2,
        width: 1.0,
        wet: 0.8,
        dry: 0.5,
    });
    dsp.set_mono(true);

    let mut active = SignalGenerator::sine_wave_f32(4096, 48000, 2, 440.0);
    dsp.process(&mut active);
    for (i, frame) in active.as_chunks::<2>().0.iter().enumerate() {
        assert!(
            (frame[0] - frame[1]).abs() < 1e-5,
            "Active frame {i} not mono: L={}, R={}",
            frame[0],
            frame[1]
        );
    }

    let mut tail = vec![0.0f32; 4096 * 2];
    dsp.process(&mut tail);
    let tail_rms = rms_channel(&tail, 0, 2);
    assert!(
        tail_rms > 1e-4,
        "Expected non-silent reverb tail, got rms={tail_rms}"
    );
    for (i, frame) in tail.as_chunks::<2>().0.iter().enumerate() {
        assert!(
            (frame[0] - frame[1]).abs() < 1e-5,
            "Tail frame {i} not mono: L={}, R={}",
            frame[0],
            frame[1]
        );
    }
}

#[test]
fn test_dsp_order_balance_applies_after_reverb_and_mono() {
    use miniaudio_player::core::dsp_processor::DspProcessor;

    let mut dsp = DspProcessor::new(48000, 2);
    dsp.set_mono(true);
    dsp.set_reverb(ReverbConfig {
        enabled: 1,
        room_size: 0.8,
        damping: 0.2,
        width: 1.0,
        wet: 0.8,
        dry: 0.5,
    });
    dsp.set_balance(-1.0);

    // Let balance smoother settle completely.
    let mut warmup = SignalGenerator::sine_wave_f32(4096, 48000, 2, 440.0);
    dsp.process(&mut warmup);

    let mut active = SignalGenerator::sine_wave_f32(2048, 48000, 2, 440.0);
    dsp.process(&mut active);
    let active_l = rms_channel(&active, 0, 2);
    let active_r = rms_channel(&active, 1, 2);
    assert!(active_l > 0.05, "Expected strong L active energy, got {active_l}");
    assert!(active_r < 1e-4, "Expected silenced R active energy, got {active_r}");

    let mut tail = vec![0.0f32; 2048 * 2];
    dsp.process(&mut tail);
    let tail_l = rms_channel(&tail, 0, 2);
    let tail_r = rms_channel(&tail, 1, 2);
    assert!(tail_l > 1e-3, "Expected strong L reverb tail energy, got {tail_l}");
    assert!(tail_r < 1e-4, "Expected silenced R reverb tail energy, got {tail_r}");
}

#[test]
fn test_dsp_order_crossfeed_applies_after_spatial_panner_and_reverb() {
    use miniaudio_player::core::dsp_processor::DspProcessor;
    use miniaudio_player::dsp::spatial_panner::SpatialPannerConfig;

    let pan_left = SpatialPannerConfig {
        enabled: true,
        x: -1.0,
        y: 0.0,
        orbit: false,
        orbit_speed: 0.0,
    };

    let mut with_cf = DspProcessor::new(48000, 2);
    with_cf.set_spatial_panner(pan_left);
    with_cf.set_crossfeed(CrossfeedConfig::MOFFAT_BAUER);

    let mut without_cf = DspProcessor::new(48000, 2);
    without_cf.set_spatial_panner(pan_left);

    let mut buf_with = SignalGenerator::sine_wave_f32(4096, 48000, 2, 300.0);
    let mut buf_without = buf_with.clone();
    with_cf.process(&mut buf_with);
    without_cf.process(&mut buf_without);

    let half = buf_with.len() / 2;
    let r_with = rms_channel(&buf_with[half..], 1, 2);
    let r_without = rms_channel(&buf_without[half..], 1, 2);
    assert!(
        r_with > 0.01 && r_with > r_without * 1.5,
        "Expected BS2B crossfeed to bleed 300 Hz into R after SpatialPanner: with={r_with}, without={r_without}"
    );

    with_cf.set_crossfeed(CrossfeedConfig::default());
    assert!(
        with_cf.crossfeed.is_dormant(),
        "Disabling BS2B crossfeed must clear state and mark it dormant"
    );
}

#[test]
fn test_dsp_order_limiter_disabled_does_not_clamp_in_decks() {
    use miniaudio_player::core::music_manager::MusicManager;
    use std::sync::atomic::Ordering;

    let mm = MusicManager::new(48000, 2, 1024).unwrap();
    assert!(
        !mm.inner.deck_a.limiter_enabled.load(Ordering::Relaxed),
        "deck_a limiter must be disabled inside MusicManager"
    );
    assert!(
        !mm.inner.deck_b.limiter_enabled.load(Ordering::Relaxed),
        "deck_b limiter must be disabled inside MusicManager"
    );

    let limiter = SoftLimiter::new(false);
    let mut samples = vec![1.5f32, -1.5f32, 1.8f32, -1.8f32];
    limiter.process_frames(&mut samples);
    assert!(samples[0] > 1.49 && samples[2] > 1.79);
}
