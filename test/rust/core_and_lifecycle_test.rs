//! Core Domain Invariants, Typestate Transitions, Real-Time Renderer, Recording, and Player Lifecycle Tests.

mod common;

use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, Ordering,
};
use std::sync::Arc;

use common::{FixtureResolver, SignalGenerator};
use miniaudio_player::core::dual_source::{StreamingDeck, STATE_PLAYING};
use miniaudio_player::core::recording::{LiveRecorder, WavFormat};
use miniaudio_player::core::renderer::{
    audio_renderer_notif_trampoline, audio_renderer_render_trampoline, AudioRenderer,
    PcmRendererHeader,
};
use miniaudio_player::dsp::chain::DspChain;
use miniaudio_player::dsp::sonic::SonicStream;
use miniaudio_player::dsp::visualizer::VisualizerData;
use miniaudio_player::sync::ring_buffer::AudioRingBuffer;
use miniaudio_player::sync::seqlock::CachePaddedSeqlock;


#[test]
fn test_audio_renderer_instant_rate_and_pitch_response() {
    let dev_sr = 48000u32;
    let dev_ch = 2usize;
    let (mut producer, consumer) = AudioRingBuffer::create(dev_sr as usize * dev_ch * 2);

    let pcm = SignalGenerator::sine_wave_f32(48000, dev_sr, dev_ch, 440.0);
    producer.write_chunk(&pcm);

    let (_, cmd_consumer) = rtrb::RingBuffer::new(64);
    let state = Arc::new(AtomicI32::new(STATE_PLAYING));
    let rate = Arc::new(AtomicU32::new(1.0f32.to_bits()));
    let position_ms = Arc::new(AtomicI64::new(0));

    let mut renderer = AudioRenderer {
        deck_id: 1,
        header: PcmRendererHeader {
            render_fn: audio_renderer_render_trampoline,
            notif_fn: audio_renderer_notif_trampoline,
        },
        consumer,
        cmd_consumer,
        state: state.clone(),
        sample_rate: Arc::new(AtomicU32::new(dev_sr)),
        channels: Arc::new(AtomicU32::new(dev_ch as u32)),
        device_sample_rate: Arc::new(AtomicU32::new(dev_sr)),
        device_channels: Arc::new(AtomicU32::new(dev_ch as u32)),
        volume: Arc::new(AtomicU32::new(1.0f32.to_bits())),
        rate: rate.clone(),
        pitch: Arc::new(AtomicU32::new(1.0f32.to_bits())),
        position_frames: Arc::new(AtomicI64::new(0)),
        position_ms: position_ms.clone(),
        duration_ms: Arc::new(AtomicI64::new(10000)),
        decoder_eof: Arc::new(AtomicBool::new(false)),
        seek_request_ms: Arc::new(AtomicI64::new(-1)),
        is_stream: Arc::new(AtomicBool::new(false)),
        at_live_edge: Arc::new(AtomicBool::new(false)),
        flush_generation: Arc::new(AtomicU64::new(0)),
        flush_acknowledged: Arc::new(AtomicU64::new(0)),
        local_flush_gen: 0,
        track_exhausted: Arc::new(AtomicBool::new(false)),
        is_buffering: Arc::new(AtomicBool::new(false)),
        dsp: DspChain::new(dev_ch, dev_sr),
        sonic: SonicStream::new(dev_sr, dev_ch),
        sonic_in_buf: vec![0.0f32; 16384],
        visualizer_seqlock: Arc::new(CachePaddedSeqlock::new(VisualizerData::default())),
        visualizer_enabled: Arc::new(AtomicBool::new(false)),
        notification_callback: None,
        anti_pop: Default::default(),
    };

    let frame_count = 480usize; // 10 ms at 48 kHz
    let mut out_slice = vec![0.0f32; frame_count * dev_ch];

    renderer.render_pcm(out_slice.as_mut_ptr(), frame_count);
    assert_eq!(position_ms.load(Ordering::Relaxed), 10);

    rate.store(2.0f32.to_bits(), Ordering::Relaxed);
    renderer.render_pcm(out_slice.as_mut_ptr(), frame_count);
    let pos_after_2x = position_ms.load(Ordering::Relaxed);
    assert!((28..=32).contains(&pos_after_2x));
}

#[test]
fn test_live_recorder_wav_writer() {
    let live_path = FixtureResolver::scratch_file_path("test_live_rec.wav");
    let live_str = live_path.to_str().unwrap();

    let (mut producer, consumer) = rtrb::RingBuffer::new(1024);
    let mut recorder = LiveRecorder::new(44100, 2, WavFormat::Pcm16);
    recorder.start(live_str, consumer).unwrap();
    assert!(recorder.is_recording());

    let frames = [0.1f32, -0.1f32, 0.2f32, -0.2f32];
    if let Ok(mut chunk) = producer.write_chunk(frames.len()) {
        let (s1, s2) = chunk.as_mut_slices();
        s1.copy_from_slice(&frames[..s1.len()]);
        if !s2.is_empty() {
            s2.copy_from_slice(&frames[s1.len()..]);
        }
        chunk.commit_all();
    }

    let recorded_bytes = recorder.stop().unwrap();
    assert_eq!(recorded_bytes, 8);
    assert!(!recorder.is_recording());
    assert_eq!(std::fs::metadata(&live_path).unwrap().len(), 52);
    let _ = std::fs::remove_file(&live_path);
}

#[test]
fn test_player_coordinator_lifecycle_on_manifest_fixtures() {
    let files = [
        "04_Belaya_Tishina.flac",
        "03_Before_The_Dawn_cbr_noxing.mp3",
        "09_Flesh_and_Chrome.wv",
        "13_Overture_for_the_Floor.webm",
        "11_Mar_de_cristal.mka",
        "29_駆け抜けて、この空を.dsf",
        "30_Where_the_Torrent_Ceases.dff",
        "25_Velocity_of_One.ape",
    ];

    let coordinator_res = StreamingDeck::new_deck(
        48000,
        2,
        1024,
    );

    if let Ok(mut player) = coordinator_res {
        for file_name in &files {
            let path = FixtureResolver::resolve_str(file_name);
            let ret = player.open_file(&path);
            assert_eq!(ret, 0, "open_file failed for {}: {}", file_name, ret);
            assert!(player.channels.load(Ordering::Relaxed) > 0);
            assert!(player.sample_rate.load(Ordering::Relaxed) > 0);

            assert_eq!(player.play(), 0);
            assert_eq!(player.seek(2000), 0);
            player.pause();
            player.stop();
        }
    }
}

#[test]
fn test_dual_source_set_queue_universal_play_and_crossfade_target_id_abort() {
    use miniaudio_player::core::dual_source::{AudioSourceCore, DualSource};
    use miniaudio_player::core::types::QueueTransition;

    if let Ok(mut dual) = DualSource::new(48000, 2, 1024) {
        let wav_path = FixtureResolver::resolve_str("17_Running_To_Meet_The_Sun.wav");
        let items = vec![
            AudioSourceCore {
                id: 101,
                source: wav_path.clone(),
                headers: None,
                data_bytes: None,
                replay_gain_db: None,
                replay_peak: None,
                resolve_in_dart: false,
            },
            AudioSourceCore {
                id: 102,
                source: wav_path.clone(),
                headers: None,
                data_bytes: None,
                replay_gain_db: None,
                replay_peak: None,
                resolve_in_dart: false,
            },
            AudioSourceCore {
                id: 103,
                source: wav_path,
                headers: None,
                data_bytes: None,
                replay_gain_db: None,
                replay_peak: None,
                resolve_in_dart: false,
            },
        ];

        dual.append_items(items);
        // Before playback commit, current_index is -1 (null on Dart side)
        assert_eq!(dual.current_index.load(Ordering::SeqCst), -1);
        let q_ids: Vec<i64> = dual.queue.read().unwrap().iter().map(|i| i.id).collect();
        assert_eq!(q_ids, vec![101, 102, 103]);

        // Commit transition to id = 102
        let item_102 = dual.queue.read().unwrap()[1].clone();
        let mut deck_102 = StreamingDeck::new_deck(48000, 2, 1024).unwrap();
        assert_eq!(
            miniaudio_player::core::dual_source::DualSource::open_deck_source_with_cancel(
                &mut deck_102,
                &item_102,
                None,
                None,
            ),
            0
        );
        let displaced = dual.commit_transition_internal(
            Some(deck_102),
            &item_102,
            None,
            miniaudio_player::core::dual_source_control::TransitionCommitMode::Manual {
                manual_crossfade_ms: Some(500),
                force_play: true,
            },
        );
        drop(displaced);
        assert_eq!(dual.current_index.load(Ordering::SeqCst), 1);

        // Simulate active auto-crossfade targeting id 103, then mutate queue to remove index 2 (id 103)
        dual.crossfade_target_id.store(103, Ordering::SeqCst);
        dual.crossfade.begin(0, 1, 48000, 0, QueueTransition::AutoCrossfade);
        assert!(dual.remove_item_at(2).is_some());
        // Removing target track must abort active crossfade and reset crossfade_target_id
        assert!(!dual.crossfade.is_active());
        assert_eq!(dual.crossfade_target_id.load(Ordering::SeqCst), -1);

        dual.deck_a.stop();
        dual.deck_b.stop();
    }
}

#[test]
fn test_music_only_output_excludes_sound_effects() {
    use miniaudio_player::core::dual_source::AudioSourceCore;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;
    use miniaudio_player::core::voice_pool::{EffectCatalogItem, EffectConfig};

    let mut player = MiniaudioPlayer::new(48000, 2, 1024, 16, None, None).unwrap();
    let wav_path = FixtureResolver::resolve_str("17_Running_To_Meet_The_Sun.wav");

    let catalog = vec![EffectCatalogItem {
        id: "sfx_test".to_string(),
        source: AudioSourceCore {
            id: 1,
            source: wav_path,
            headers: None,
            data_bytes: None,
            replay_gain_db: None,
            replay_peak: None,
            resolve_in_dart: false,
        },
        max_polyphony: 4,
        pinned: true,
    }];

    player.effects_manager.set_effects(catalog).unwrap();

    // Trigger effect with DspRouting::Inherit (default)
    let (voice_id, _) = player
        .effects_manager
        .play_effect("sfx_test", EffectConfig::default())
        .unwrap();
    assert_ne!(voice_id, 0);

    // Render across initial 0.6s so real untrimmed intros register active SFX energy
    let mut music_energy = 0.0f32;
    let mut all_mix_energy = 0.0f32;
    for _ in 0..30 {
        player.render_pcm(1024);
        music_energy += player.scratch_music[..1024 * 2].iter().map(|s| s.abs()).sum::<f32>();
        all_mix_energy += player.super_flow[..1024 * 2].iter().map(|s| s.abs()).sum::<f32>();
    }

    // scratch_music (Music Only / musicMix buffer) must have ZERO SFX samples!
    assert_eq!(
        music_energy, 0.0,
        "Music Only buffer must have ZERO SFX leakage, but got energy={}",
        music_energy
    );

    // super_flow (All Mix / all buffer) MUST contain the active sound effect!
    assert!(
        all_mix_energy > 0.0,
        "All Mix buffer must contain the playing sound effect, but got energy={}",
        all_mix_energy
    );
}

#[test]
fn test_polyphonic_effects_inherit_reverb_and_tail_decay() {
    use miniaudio_player::core::dual_source::AudioSourceCore;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;
    use miniaudio_player::core::voice_pool::{EffectCatalogItem, EffectConfig};
    use miniaudio_player::dsp::reverb::ReverbConfig;

    let mut player = MiniaudioPlayer::new(48000, 2, 1024, 32, None, None).unwrap();
    let wav_path = FixtureResolver::resolve_str("17_Running_To_Meet_The_Sun.wav");

    let catalog = vec![EffectCatalogItem {
        id: "sfx_laser".to_string(),
        source: AudioSourceCore {
            id: 1,
            source: wav_path,
            headers: None,
            data_bytes: None,
            replay_gain_db: None,
            replay_peak: None,
            resolve_in_dart: false,
        },
        max_polyphony: 16,
        pinned: true,
    }];
    player.effects_manager.set_effects(catalog).unwrap();

    // Enable Reverb on inherit_dsp (matching music master reverb)
    let rev_config = ReverbConfig {
        enabled: 1,
        room_size: 0.85,
        damping: 0.3,
        width: 1.0,
        wet: 0.6,
        dry: 0.8,
    };
    player.inherit_dsp.set_reverb(rev_config);
    player.music_dsp.set_reverb(rev_config);

    // Launch 10 simultaneous voices with DspRouting::Inherit, each with different EffectConfig (volume, pitch, balance)
    for i in 0..10 {
        let vol = 0.1 * (i + 1) as f32; // 0.1, 0.2, ..., 1.0
        let pitch = 0.8 + 0.05 * i as f32; // 0.8, 0.85, ..., 1.25
        let balance = -0.9 + 0.2 * i as f32; // varying stereo pan
        let config = EffectConfig {
            volume: vol,
            pitch,
            balance,
            ..EffectConfig::default()
        };
        let (vid, _) = player
            .effects_manager
            .play_effect("sfx_laser", config)
            .unwrap();
        assert_ne!(vid, 0);
    }

    assert_eq!(player.effects_manager.active_voices_count(), 10);
    assert!(player.effects_manager.active_voices_count() > 0);

    // Render across initial 0.6s: all 10 voices mix into scratch_effects, pass through inherit_dsp (reverb), and sum into super_flow
    let mut music_energy = 0.0f32;
    let mut all_mix_energy = 0.0f32;
    for _ in 0..30 {
        player.render_pcm(1024);
        music_energy += player.scratch_music[..1024 * 2].iter().map(|s| s.abs()).sum::<f32>();
        all_mix_energy += player.super_flow[..1024 * 2].iter().map(|s| s.abs()).sum::<f32>();
    }

    assert_eq!(
        music_energy, 0.0,
        "Music Only buffer must remain strictly 0.0 with 10 concurrent voices"
    );

    assert!(
        all_mix_energy > 0.0,
        "All Mix buffer must contain energy from the 10 reverberated voices"
    );

    // Stop active voices
    player.effects_manager.stop_all_effects(0);
    assert_eq!(player.effects_manager.active_voices_count(), 0);
}

#[test]
fn test_music_only_is_not_ducked_by_microphone_and_multi_mic_does_not_cascade() {
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;
    use miniaudio_player::api::types::{RustAudioInput, RustAudioInputConfig, RustDuckingConfig};

    let mut player = MiniaudioPlayer::new(48000, 2, 512, 16, None, None).unwrap();

    // Configure 4 microphone inputs, each requesting -14 dB of auto-ducking
    let mic_config = RustAudioInputConfig {
        volume: 1.0,
        monitor_direct: false,
        monitor_volume: 1.0,
        ducking: Some(RustDuckingConfig {
            enabled: true,
            ducking_db: -14.0,
            threshold_db: -35.0,
            attack_ms: 1.0,
            hold_ms: 100.0,
            release_ms: 100.0,
        }),
    };

    let inputs = vec![
        RustAudioInput { device_id: "mic_1".to_string(), config: mic_config.clone() },
        RustAudioInput { device_id: "mic_2".to_string(), config: mic_config.clone() },
        RustAudioInput { device_id: "mic_3".to_string(), config: mic_config.clone() },
        RustAudioInput { device_id: "mic_4".to_string(), config: mic_config.clone() },
    ];
    player.input_manager.inputs = inputs;

    // Simulate active capture nodes with voice audio (loud speech on all 4 mics)
    let sample_rate = 48000;
    for i in 1..=4 {
        let (capture_node, _) =
            miniaudio_player::core::capture::DeviceCaptureNode::new(sample_rate, 1, 1024, None)
                .unwrap();
        let (mut prod, consumer) = rtrb::RingBuffer::new(2048);
        for _ in 0..512 {
            let _ = prod.push(0.5f32); // 0.5f32 is loud speech (-6 dBFS > -35 dBFS threshold)
        }

        let mut ducker = miniaudio_player::dsp::ducking::AutoDucker::new(sample_rate);
        ducker.set_params(true, -14.0, -35.0, 1.0, 100.0, 100.0);

        player.input_manager.active_inputs.push(miniaudio_player::core::input_manager::ActiveInputNode {
            device_id: format!("mic_{}", i),
            resolved_id: format!("mic_{}", i),
            config: mic_config.clone(),
            capture_node,
            consumer,
            ducker,
            scratch_buffer: vec![0.0f32; 1024],
            jitter: Default::default(),
        });
    }

    assert_eq!(player.input_manager.active_inputs.len(), 4);

    // Fill music buffers: music playing at amplitude 1.0
    let frame_count = 512;
    let sample_count = frame_count * 2;
    player.scratch_music[..sample_count].fill(1.0);

    // Copy to super_flow as render_pcm does
    player.super_flow[..sample_count].copy_from_slice(&player.scratch_music[..sample_count]);

    // Process microphone inputs and auto-ducking on super_flow (NOT on scratch_music)
    player.input_manager.process(
        &mut player.super_flow[..sample_count],
        &mut player.scratch_voice[..sample_count],
    );

    // 1. GUARANTEE 1: scratch_music (Music Only / musicMix buffer) MUST REMAIN COMPLETELY UNATTENUATED (1.0)
    for &sample in &player.scratch_music[..sample_count] {
        assert_eq!(
            sample, 1.0,
            "Music Only (scratch_music) must NEVER be attenuated by microphone ducking!"
        );
    }

    // 2. GUARANTEE 2: super_flow (All Mix) MUST be ducked to approximately -14 dB (gain ~0.2),
    // and NOT exponentially compounded (0.2^4 = 0.0016 = -56 dB)!
    let target_duck_gain = 10.0f32.powf(-14.0 / 20.0); // ~0.1995
    let last_ducked_sample = player.super_flow[sample_count - 1];

    assert!(
        last_ducked_sample < 0.9,
        "All Mix music must be ducked by active speech, but got {}",
        last_ducked_sample
    );
    assert!(
        last_ducked_sample > 0.05,
        "All Mix music must NOT cascade/compound across 4 mics to silence! Expected ~{}, got {}",
        target_duck_gain,
        last_ducked_sample
    );
    assert!(
        (last_ducked_sample - target_duck_gain).abs() < 0.1,
        "Ducking gain should match the maximum attenuation of ~{}, got {}",
        target_duck_gain,
        last_ducked_sample
    );
}

#[test]
fn test_reverb_natural_decay_on_pause_and_smart_dormancy() {
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;
    use miniaudio_player::dsp::reverb::ReverbConfig;

    let mut player = MiniaudioPlayer::new(48000, 2, 512, 16, None, None).unwrap();

    // 1. Enable Reverb on music_dsp (large hall, wet = 0.5)
    let rev_config = ReverbConfig {
        enabled: 1,
        room_size: 0.8,
        damping: 0.2,
        width: 1.0,
        wet: 0.5,
        dry: 1.0,
    };
    player.music_dsp.set_reverb(rev_config);
    assert!(player.music_dsp.reverb.is_dormant(), "Reverb starts dormant");

    // 2. Simulate playing track: feed signal into scratch_music and process for several blocks
    // (enough frames to fill the comb filter delay lines > 1617 samples)
    let frame_count = 512;
    let sample_count = frame_count * 2;
    for _ in 0..10 {
        let mut signal = vec![0.5f32; sample_count];
        player.music_dsp.process(&mut signal);
    }
    assert!(!player.music_dsp.reverb.is_dormant(), "Reverb becomes active when signal enters");

    // 3. Simulate track PAUSE: input from deck becomes pure silence (0.0)
    let mut silence_1 = vec![0.0f32; sample_count];
    player.music_dsp.process(&mut silence_1);

    // GUARANTEE: Upon pause, reverb MUST NOT cut off abruptly!
    // The delay lines produce an active ringdown tail.
    let tail_energy_1: f32 = silence_1.iter().map(|s| s.abs()).sum();
    assert!(
        tail_energy_1 > 0.01,
        "Reverb tail must ring down on pause, not cut to 0! Got energy {}",
        tail_energy_1
    );
    assert!(!player.music_dsp.reverb.is_dormant(), "Reverb remains active during decay tail");

    // 4. In subsequent pause frames, the macro tail smoothly attenuates over time
    let mut energy_block_20 = 0.0;
    let mut energy_block_50 = 0.0;
    for i in 0..60 {
        let mut silence = vec![0.0f32; sample_count];
        player.music_dsp.process(&mut silence);
        let energy: f32 = silence.iter().map(|s| s.abs()).sum();
        if i == 20 {
            energy_block_20 = energy;
        } else if i == 50 {
            energy_block_50 = energy;
        }
    }
    assert!(
        energy_block_50 < energy_block_20 * 0.6,
        "Reverb tail must decay over time: block 50 ({}) < block 20 ({}) * 0.6",
        energy_block_50,
        energy_block_20
    );

    // 5. Pump silent frames until the acoustic tail fully dissipates into silence
    for _ in 0..1000 {
        let mut silence = vec![0.0f32; sample_count];
        player.music_dsp.process(&mut silence);
        if player.music_dsp.reverb.is_dormant() {
            break;
        }
    }

    assert!(
        player.music_dsp.reverb.is_dormant(),
        "Reverb must eventually transition to dormant state after tail completes"
    );

    // 6. Once dormant, further silent frames are completely bypassed
    let mut silence_idle = vec![0.0f32; sample_count];
    player.music_dsp.process(&mut silence_idle);
    let idle_energy: f32 = silence_idle.iter().map(|s| s.abs()).sum();
    assert_eq!(idle_energy, 0.0, "Dormant reverb with silent input outputs pure silence");
    assert!(player.music_dsp.reverb.is_dormant());

    // 7. While music remains paused and dormant, simulate SFX with DspRouting::Inherit
    player.inherit_dsp.set_reverb(rev_config);
    assert!(player.inherit_dsp.reverb.is_dormant());

    // SFX voice active: write frames into scratch_effects
    for _ in 0..5 {
        let mut sfx_frame = vec![0.8f32; sample_count];
        player.inherit_dsp.process(&mut sfx_frame);
    }
    assert!(!player.inherit_dsp.reverb.is_dormant(), "Inherit SFX reverb wakes up with audio signal");

    // SFX voice finishes: feed silence
    let mut sfx_tail = vec![0.0f32; sample_count];
    player.inherit_dsp.process(&mut sfx_tail);
    let sfx_tail_energy: f32 = sfx_tail.iter().map(|s| s.abs()).sum();
    assert!(sfx_tail_energy > 0.01, "SFX reverb tail rings down smoothly when voice ends");

    // Ring down to dormancy
    for _ in 0..1000 {
        let mut silence = vec![0.0f32; sample_count];
        player.inherit_dsp.process(&mut silence);
        if player.inherit_dsp.reverb.is_dormant() {
            break;
        }
    }
    assert!(player.inherit_dsp.reverb.is_dormant(), "Inherit SFX reverb returns to dormant state");
}

#[test]
fn test_voice_only_output_and_visualizer_source_selection() {
    use miniaudio_player::api::types::AudioOutputSource;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;

    let mut player = MiniaudioPlayer::new(48000, 2, 512, 16, None, None).unwrap();
    let frame_count = 512;
    let sample_count = frame_count * 2;

    // Simulate active microphone speech in scratch_voice, but NO music and NO sound effects
    player.scratch_voice[..sample_count].fill(0.7);
    player.scratch_music[..sample_count].fill(0.0);
    player.super_flow[..sample_count].fill(0.0);

    // 1. Enable visualizer and set source to VoiceOnly
    player.output_manager.set_visualizer_enabled(true);
    player.output_manager.set_visualizer_source(AudioOutputSource::VoiceOnly);
    assert_eq!(player.output_manager.visualizer_source(), AudioOutputSource::VoiceOnly);

    // Dispatch buffers to outputs and visualizer
    player.output_manager.dispatch(
        &player.super_flow[..sample_count],
        &player.scratch_music[..sample_count],
        player.music_manager.active_deck_buffer(),
        player.music_manager.standby_buffer(),
        &player.scratch_voice[..sample_count],
        frame_count,
    );

    // Visualizer must have captured the microphone energy!
    let vis_data = player.output_manager.get_visualizer_data();
    assert!(
        vis_data.rms > 0.1,
        "Visualizer with VoiceOnly source must capture microphone speech RMS! got rms={}",
        vis_data.rms
    );
    assert!(
        vis_data.peak > 0.5,
        "Visualizer with VoiceOnly source must capture microphone peak! got peak={}",
        vis_data.peak
    );

    // 2. Now switch visualizer source to MusicMix (Music Only) while only voice is present
    player.output_manager.set_visualizer_source(AudioOutputSource::MusicMix);
    assert_eq!(player.output_manager.visualizer_source(), AudioOutputSource::MusicMix);

    player.output_manager.dispatch(
        &player.super_flow[..sample_count],
        &player.scratch_music[..sample_count],
        player.music_manager.active_deck_buffer(),
        player.music_manager.standby_buffer(),
        &player.scratch_voice[..sample_count],
        frame_count,
    );

    // Visualizer must now see silence because MusicMix has zero energy!
    let vis_music = player.output_manager.get_visualizer_data();
    assert_eq!(
        vis_music.rms, 0.0,
        "Visualizer with MusicMix source must ignore voice! got rms={}",
        vis_music.rms
    );
}

#[test]
fn test_direct_monitoring_visualizer_and_all_mix_without_music() {
    use miniaudio_player::api::types::{AudioOutputSource, RustAudioInputConfig};
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;

    let mut player = MiniaudioPlayer::new(48000, 2, 512, 16, None, None).unwrap();
    let frame_count = 512;
    let sample_count = frame_count * 2;
    let sample_rate = 48000;

    // 1. Direct Monitoring FALSE: pure voice bus captures speech, but All Mix (speakers) remains 0.0 (no feedback)
    let mic_config_no_mon = RustAudioInputConfig {
        volume: 1.0,
        monitor_direct: false,
        monitor_volume: 0.8,
        ducking: None,
    };

    let (capture_node_1, _) =
        miniaudio_player::core::capture::DeviceCaptureNode::new(sample_rate, 1, 1024, None)
            .unwrap();
    let (mut prod_1, consumer_1) = rtrb::RingBuffer::new(2048);
    for _ in 0..512 {
        let _ = prod_1.push(0.6f32);
    }
    let ducker_1 = miniaudio_player::dsp::ducking::AutoDucker::new(sample_rate);

    player.input_manager.active_inputs.push(miniaudio_player::core::input_manager::ActiveInputNode {
        device_id: "mic_test".to_string(),
        resolved_id: "mic_test".to_string(),
        config: mic_config_no_mon,
        capture_node: capture_node_1,
        consumer: consumer_1,
        ducker: ducker_1,
        scratch_buffer: vec![0.0f32; 1024],
        jitter: Default::default(),
    });

    assert!(!player.input_manager.active_inputs.iter().any(|n| n.config.monitor_direct));
    assert!(!player.input_manager.active_inputs.is_empty());

    player.super_flow[..sample_count].fill(0.0);
    player.input_manager.process(
        &mut player.super_flow[..sample_count],
        &mut player.scratch_voice[..sample_count],
    );

    // scratch_voice (Voice Only) MUST have captured speech
    let voice_energy: f32 = player.scratch_voice[..sample_count].iter().map(|s| s.abs()).sum();
    assert!(voice_energy > 10.0, "VoiceOnly bus must capture speech even when direct monitoring is off");

    // super_flow (All Mix) MUST be zero when direct monitoring is false
    let all_mix_energy: f32 = player.super_flow[..sample_count].iter().map(|s| s.abs()).sum();
    assert_eq!(all_mix_energy, 0.0, "All Mix must not receive voice when monitor_direct is false");

    // 2. Direct Monitoring TRUE: speech is injected into All Mix and activates direct monitoring telemetry
    player.input_manager.active_inputs.clear();

    let mic_config_mon = RustAudioInputConfig {
        volume: 1.0,
        monitor_direct: true,
        monitor_volume: 0.8,
        ducking: None,
    };

    let (capture_node_2, _) =
        miniaudio_player::core::capture::DeviceCaptureNode::new(sample_rate, 1, 1024, None)
            .unwrap();
    let (mut prod_2, consumer_2) = rtrb::RingBuffer::new(2048);
    for _ in 0..512 {
        let _ = prod_2.push(0.6f32);
    }
    let ducker_2 = miniaudio_player::dsp::ducking::AutoDucker::new(sample_rate);

    player.input_manager.active_inputs.push(miniaudio_player::core::input_manager::ActiveInputNode {
        device_id: "mic_test_2".to_string(),
        resolved_id: "mic_test_2".to_string(),
        config: mic_config_mon,
        capture_node: capture_node_2,
        consumer: consumer_2,
        ducker: ducker_2,
        scratch_buffer: vec![0.0f32; 1024],
        jitter: Default::default(),
    });

    assert!(player.input_manager.active_inputs.iter().any(|n| n.config.monitor_direct));

    player.super_flow[..sample_count].fill(0.0);
    player.input_manager.process(
        &mut player.super_flow[..sample_count],
        &mut player.scratch_voice[..sample_count],
    );

    let all_mix_energy_mon: f32 = player.super_flow[..sample_count].iter().map(|s| s.abs()).sum();
    assert!(
        all_mix_energy_mon > 10.0,
        "All Mix must receive voice when monitor_direct is true, got energy {}",
        all_mix_energy_mon
    );

    // 3. Visualizer with All Mix source must see the microphone speech without any music playing
    player.output_manager.set_visualizer_enabled(true);
    player.output_manager.set_visualizer_source(AudioOutputSource::All);
    player.scratch_music[..sample_count].fill(0.0); // No music

    player.output_manager.dispatch(
        &player.super_flow[..sample_count],
        &player.scratch_music[..sample_count],
        player.music_manager.active_deck_buffer(),
        player.music_manager.standby_buffer(),
        &player.scratch_voice[..sample_count],
        frame_count,
    );

    let vis_all = player.output_manager.get_visualizer_data();
    assert!(
        vis_all.rms > 0.1,
        "All Mix visualizer must capture microphone audio in real time when direct monitoring is active! got rms={}",
        vis_all.rms
    );
    assert!(
        vis_all.peak > 0.3,
        "All Mix visualizer peak must reflect monitored speech! got peak={}",
        vis_all.peak
    );
}

#[test]
fn test_visualizer_captures_reverb_tail_of_effect_without_music() {
    use miniaudio_player::api::types::AudioOutputSource;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;
    use miniaudio_player::dsp::reverb::ReverbConfig;

    let mut player = MiniaudioPlayer::new(48000, 2, 512, 16, None, None).unwrap();
    let frame_count = 512;
    let sample_count = frame_count * 2;

    // 1. Enable visualizer on All Mix and configure Reverb on inherit_dsp
    player.output_manager.set_visualizer_enabled(true);
    player.output_manager.set_visualizer_source(AudioOutputSource::All);

    let rev_config = ReverbConfig {
        enabled: 1,
        room_size: 0.8,
        damping: 0.2,
        width: 1.0,
        wet: 0.6,
        dry: 1.0,
    };
    player.inherit_dsp.set_reverb(rev_config);

    // 2. Simulate short sound effect burst (e.g. 5 blocks of loud signal in scratch_effects)
    for _ in 0..5 {
        player.scratch_effects[..sample_count].fill(0.8);
        player.inherit_dsp.process(&mut player.scratch_effects[..sample_count]);
    }
    assert!(!player.inherit_dsp.reverb.is_dormant(), "Reverb must be active after burst");

    // 3. Effect finishes! No active voices in effects_manager (0 active voices) and no music playing
    assert_eq!(player.effects_manager.active_voices_count(), 0);

    // Render one period where effects_manager produces silence, but inherit_dsp reverb rings down!
    player.render_pcm(frame_count);

    // GUARANTEE: Even though active_voices == 0 and music is not playing,
    // the visualizer on All Mix MUST capture the ringing Reverb tail!
    let vis_reverb = player.output_manager.get_visualizer_data();
    assert!(
        vis_reverb.rms > 0.005,
        "All Mix visualizer MUST capture the reverb tail of an effect when active_voices == 0! got rms={}",
        vis_reverb.rms
    );
    assert!(
        vis_reverb.peak > 0.01,
        "All Mix visualizer peak must reflect the reverb tail! got peak={}",
        vis_reverb.peak
    );

    // 4. In subsequent frames, early reflections settle and the tail smoothly decays
    let mut rms_block_20 = 0.0;
    let mut rms_block_60 = 0.0;
    for i in 0..70 {
        player.render_pcm(frame_count);
        let cur_vis = player.output_manager.get_visualizer_data();
        if i == 20 {
            rms_block_20 = cur_vis.rms;
        } else if i == 60 {
            rms_block_60 = cur_vis.rms;
        }
    }
    assert!(
        rms_block_60 < rms_block_20 * 0.7,
        "Visualizer RMS must decay over time: block 60 ({}) < block 20 ({}) * 0.7",
        rms_block_60,
        rms_block_20
    );

    // 5. Run until reverb tail is completely dissipated into dormancy
    for _ in 0..1000 {
        player.render_pcm(frame_count);
        if player.inherit_dsp.reverb.is_dormant() {
            break;
        }
    }
    assert!(player.inherit_dsp.reverb.is_dormant());

    // Run a few more frames to allow visualizer release decay to complete
    for _ in 0..20 {
        player.render_pcm(frame_count);
    }

    let final_vis = player.output_manager.get_visualizer_data();
    assert!(
        final_vis.is_silent(),
        "Visualizer must reach silent state after reverb decay completes, got rms={}, peak={}",
        final_vis.rms,
        final_vis.peak
    );
}

/// Measures the exact peak amplitude of a single sine frequency component on channel 0
/// from an interleaved stereo PCM slice using quadrature (cos/sin) correlation.
fn measure_tone_amplitude_ch0(samples: &[f32], sample_rate: u32, freq_hz: f32) -> f32 {
    let frames = samples.len() / 2;
    if frames == 0 {
        return 0.0;
    }
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    for i in 0..frames {
        let s = samples[i * 2] as f64;
        let phase = 2.0 * std::f64::consts::PI * (freq_hz as f64) * (i as f64) / (sample_rate as f64);
        re += s * phase.cos();
        im += s * phase.sin();
    }
    let n = frames as f64;
    (2.0 * (re * re + im * im).sqrt() / n) as f32
}

/// Renders until the decoder delivers non-silence and DSP preamp smoother has settled.
fn pump_until_tone_settles(
    player: &mut miniaudio_player::core::miniaudio_player::MiniaudioPlayer,
    frame_count: usize,
    settle_blocks: usize,
) {
    let wait_block_samples = |ply: &miniaudio_player::core::miniaudio_player::MiniaudioPlayer| {
        let needed = frame_count * 2;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            let avail = ply
                .music_manager
                .inner
                .active_deck_ref()
                .renderer
                .as_ref()
                .map(|r| r.consumer.samples_available())
                .unwrap_or(0);
            if avail >= needed {
                return;
            }
            std::thread::yield_now();
        }
    };

    let mut rendered_nonzero = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        wait_block_samples(player);
        player.render_pcm(frame_count);
        let peak = player.scratch_music[..frame_count * 2]
            .iter()
            .fold(0.0f32, |m, &s| m.max(s.abs()));
        if peak > 1e-4 {
            rendered_nonzero = true;
            break;
        }
        std::thread::yield_now();
    }
    assert!(rendered_nonzero, "Timed out waiting for decoded audio samples");
    for _ in 0..settle_blocks {
        wait_block_samples(player);
        player.render_pcm(frame_count);
    }
}

#[test]
fn test_per_track_replay_gain_isolated_across_manual_and_auto_crossfade() {
    use miniaudio_player::core::dual_source::AudioSourceCore;
    use miniaudio_player::core::dual_source_control::TransitionCommitMode;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;

    let sr = 48000u32;
    // 480 frames = 10ms = integer cycles for both 400 Hz (4 cycles) and 3200 Hz (32 cycles)
    let block_frames = 480usize;
    let wav_x = SignalGenerator::pcm16_wav_sine_bytes(sr as usize * 2, sr, 2, 400.0, 0.5);
    let wav_y = SignalGenerator::pcm16_wav_sine_bytes(sr as usize * 2, sr, 2, 3200.0, 0.5);

    let gain_x_db = -18.0f32;
    let expected_x_linear = 0.5 * 10.0f32.powf(gain_x_db / 20.0); // ~0.06295
    let expected_y_linear = 0.5 * 1.0f32; // 0 dB -> 0.500

    let make_track = |id: i64, bytes: Vec<u8>, rg_db: Option<f32>| AudioSourceCore {
        id,
        source: format!("mem://track_{}.wav", id),
        headers: None,
        data_bytes: Some(bytes),
        replay_gain_db: rg_db,
        replay_peak: Some(1.0),
        resolve_in_dart: false,
    };

    let wait_both_decks_pcm =
        |ply: &miniaudio_player::core::miniaudio_player::MiniaudioPlayer, min_samples: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                let mm = &ply.music_manager.inner;
                let a_avail = mm
                    .active_deck_ref()
                    .renderer
                    .as_ref()
                    .map(|r| r.consumer.samples_available())
                    .unwrap_or(0);
                let s_avail = (if mm.active_deck.load(Ordering::Relaxed) == 0 {
                    &mm.deck_b
                } else {
                    &mm.deck_a
                })
                    .renderer
                    .as_ref()
                    .map(|r| r.consumer.samples_available())
                    .unwrap_or(0);
                if a_avail >= min_samples && s_avail >= min_samples {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "Timed out waiting for decoded PCM ring fill (active={}, standby={}, want={})",
                    a_avail,
                    s_avail,
                    min_samples
                );
                std::thread::yield_now();
            }
        };

    // Case 1: Manual Crossfade from Track X (-18 dB) -> Track Y (0 dB).
    {
        let mut player = MiniaudioPlayer::new(sr, 2, block_frames as u32, 4, None, None).unwrap();
        player.master_limiter.set_enabled(false);
        player.music_manager.set_crossfade(500, 500, 1); // 500ms linear crossfade
        let item_x = make_track(201, wav_x.clone(), Some(gain_x_db));
        let item_y = make_track(202, wav_y.clone(), Some(0.0));
        player
            .music_manager
            .inner
            .append_items(vec![item_x.clone(), item_y.clone()]);
        player.recalculate_and_apply_replay_gain();
        let mut deck_x =
            miniaudio_player::core::dual_source::StreamingDeck::new_deck(sr, 2, block_frames as u32)
                .unwrap();
        assert_eq!(
            miniaudio_player::core::dual_source::DualSource::open_deck_source_with_cancel(
                &mut deck_x,
                &item_x,
                None,
                None,
            ),
            0
        );
        drop(player.music_manager.inner.commit_transition_internal(
            Some(deck_x),
            &item_x,
            None,
            TransitionCommitMode::Manual {
                manual_crossfade_ms: None,
                force_play: true,
            },
        ));
        player.recalculate_and_apply_replay_gain();

        pump_until_tone_settles(&mut player, block_frames, 5);
        let solo_x =
            measure_tone_amplitude_ch0(&player.scratch_music[..block_frames * 2], sr, 400.0);
        assert!(
            (solo_x - expected_x_linear).abs() < 0.008,
            "Solo Track X amplitude must match single -18dB ReplayGain ({}), got {} (double-gain would be ~0.0079)",
            expected_x_linear,
            solo_x
        );

        // Start manual crossfade to Track Y (0 dB).
        let mut deck_y =
            miniaudio_player::core::dual_source::StreamingDeck::new_deck(sr, 2, block_frames as u32)
                .unwrap();
        assert_eq!(
            miniaudio_player::core::dual_source::DualSource::open_deck_source_with_cancel(
                &mut deck_y,
                &item_y,
                None,
                None,
            ),
            0
        );
        drop(player.music_manager.inner.commit_transition_internal(
            Some(deck_y),
            &item_y,
            None,
            TransitionCommitMode::Manual {
                manual_crossfade_ms: Some(500),
                force_play: true,
            },
        ));
        let active_rg = player.recalculate_and_apply_replay_gain();
        assert!((active_rg.0 - 0.0).abs() < 1e-4);
        assert_eq!(player.music_dsp.equalizer.replay_gain().enabled, 0);

        // Wait until BOTH outgoing Track X and incoming Track Y have decoded PCM queued in their
        // lock-free AudioRingBuffers before stepping crossfade frames.
        wait_both_decks_pcm(&player, block_frames * 2 * 25);

        // Ensure incoming Track Y decoder is delivering audio while crossfade is active (~20..40% progress).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut checked_samples = 0;
        while std::time::Instant::now() < deadline && checked_samples < 8 {
            let cf_before = player
                .music_manager
                .inner
                .crossfade
                .current_frame
                .load(Ordering::Relaxed);
            let cf_total = player
                .music_manager
                .inner
                .crossfade
                .total_frames
                .load(Ordering::Relaxed);
            player.render_pcm(block_frames);
            let mid_progress = ((cf_before + (block_frames as u64) / 2) as f32
                / cf_total.max(1) as f32)
                .clamp(0.0, 1.0);
            let slice = &player.scratch_music[..block_frames * 2];
            let amp_x = measure_tone_amplitude_ch0(slice, sr, 400.0);
            let amp_y = measure_tone_amplitude_ch0(slice, sr, 3200.0);
            if amp_y > 0.01 && mid_progress > 0.08 && mid_progress < 0.85 {
                let exp_x = expected_x_linear * (1.0 - mid_progress);
                let exp_y = expected_y_linear * mid_progress;
                assert!(
                    (amp_x - exp_x).abs() < 0.015,
                    "Manual crossfade leaked Track Y ReplayGain into outgoing Track X at p={:.2}: expected X={}, got {} (Y leak would be ~{})",
                    mid_progress,
                    exp_x,
                    amp_x,
                    0.5 * (1.0 - mid_progress)
                );
                assert!(
                    (amp_y - exp_y).abs() < 0.025,
                    "Manual crossfade incoming Track Y amplitude mismatch at p={:.2}: expected {}, got {}",
                    mid_progress,
                    exp_y,
                    amp_y
                );
                checked_samples += 1;
            }
            if amp_y <= 0.01 {
                std::thread::yield_now();
            }
        }
        assert!(
            checked_samples >= 4,
            "Failed to observe overlapping manual crossfade audio blocks; checked={}",
            checked_samples
        );
    }

    // Case 2: Auto Crossfade from Track X (0 dB) -> Track Y (-18 dB).
    {
        let mut player = MiniaudioPlayer::new(sr, 2, block_frames as u32, 4, None, None).unwrap();
        player.master_limiter.set_enabled(false);
        player.music_manager.set_crossfade(500, 500, 1); // 500ms linear crossfade
        let item_x = make_track(301, wav_x, Some(0.0));
        let item_y = make_track(302, wav_y, Some(gain_x_db));
        player
            .music_manager
            .inner
            .append_items(vec![item_x.clone(), item_y.clone()]);
        player.recalculate_and_apply_replay_gain();
        let mut deck_x =
            miniaudio_player::core::dual_source::StreamingDeck::new_deck(sr, 2, block_frames as u32)
                .unwrap();
        assert_eq!(
            miniaudio_player::core::dual_source::DualSource::open_deck_source_with_cancel(
                &mut deck_x,
                &item_x,
                None,
                None,
            ),
            0
        );
        drop(player.music_manager.inner.commit_transition_internal(
            Some(deck_x),
            &item_x,
            None,
            TransitionCommitMode::Manual {
                manual_crossfade_ms: None,
                force_play: true,
            },
        ));
        player.recalculate_and_apply_replay_gain();
        pump_until_tone_settles(&mut player, block_frames, 5);

        // Prewarm standby and trigger TransitionCommitMode::AutoCrossfade directly.
        let mut standby =
            miniaudio_player::core::dual_source::StreamingDeck::new_deck(sr, 2, block_frames as u32)
                .unwrap();
        assert_eq!(
            miniaudio_player::core::dual_source::DualSource::open_deck_source_with_cancel(
                &mut standby,
                &item_y,
                None,
                None,
            ),
            0
        );
        if let Ok(displaced) = player
            .music_manager
            .inner
            .commit_prepared_standby(standby, &item_y)
        {
            drop(displaced);
        }
        assert!(player.music_manager.inner.standby_is_ready_for(&item_y));

        let _ = player.music_manager.inner.commit_transition_internal(
            None,
            &item_y,
            None,
            TransitionCommitMode::AutoCrossfade { eff_ms: 500 },
        );
        player.recalculate_and_apply_replay_gain();
        wait_both_decks_pcm(&player, block_frames * 2 * 25);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut checked_samples = 0;
        while std::time::Instant::now() < deadline && checked_samples < 8 {
            let cf_before = player
                .music_manager
                .inner
                .crossfade
                .current_frame
                .load(Ordering::Relaxed);
            let cf_total = player
                .music_manager
                .inner
                .crossfade
                .total_frames
                .load(Ordering::Relaxed);
            player.render_pcm(block_frames);
            let mid_progress = ((cf_before + (block_frames as u64) / 2) as f32
                / cf_total.max(1) as f32)
                .clamp(0.0, 1.0);
            let slice = &player.scratch_music[..block_frames * 2];
            let amp_x = measure_tone_amplitude_ch0(slice, sr, 400.0);
            let amp_y = measure_tone_amplitude_ch0(slice, sr, 3200.0);
            if amp_y > 0.003 && mid_progress > 0.10 && mid_progress < 0.85 {
                let exp_x = expected_y_linear * (1.0 - mid_progress); // Track X has 0 dB
                let exp_y = expected_x_linear * mid_progress; // Track Y has -18 dB
                assert!(
                    (amp_x - exp_x).abs() < 0.025,
                    "Auto crossfade outgoing Track X (0 dB) mismatch at p={:.2}: expected {}, got {}",
                    mid_progress,
                    exp_x,
                    amp_x
                );
                assert!(
                    (amp_y - exp_y).abs() < 0.015,
                    "Auto crossfade leaked Track X gain into incoming Track Y (-18 dB) at p={:.2}: expected {}, got {} (X leak would be ~{})",
                    mid_progress,
                    exp_y,
                    amp_y,
                    0.5 * mid_progress
                );
                checked_samples += 1;
            }
            if amp_y <= 0.003 {
                std::thread::yield_now();
            }
        }
        assert!(
            checked_samples >= 4,
            "Failed to observe overlapping auto-crossfade audio blocks; checked={}",
            checked_samples
        );
    }
}

#[test]
fn test_replay_gain_modes_and_live_updates_preserve_per_deck_isolation_during_crossfade() {
    use miniaudio_player::api::player::RustMiniaudioPlayer;
    use miniaudio_player::api::types::{RustAudioSource, RustCrossfadeConfig, RustReplayGainConfig};
    use miniaudio_player::core::dual_source::AudioSourceCore;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;

    let sr = 48000u32;
    let wav_a = SignalGenerator::pcm16_wav_sine_bytes(sr as usize * 2, sr, 2, 440.0, 0.5);
    let wav_b = SignalGenerator::pcm16_wav_sine_bytes(sr as usize * 2, sr, 2, 880.0, 0.5);

    // 1. Direct MiniaudioPlayer mode & queue removal mid-crossfade checks.
    {
        let mut player = MiniaudioPlayer::new(sr, 2, 480, 4, None, None).unwrap();
        player.music_manager.set_crossfade(500, 500, 0);
        let item_501 = AudioSourceCore {
            id: 501,
            source: "mem://501.wav".to_string(),
            headers: None,
            data_bytes: Some(wav_a.clone()),
            replay_gain_db: Some(-12.0),
            replay_peak: Some(0.9),
            resolve_in_dart: false,
        };
        let item_502 = AudioSourceCore {
            id: 502,
            source: "mem://502.wav".to_string(),
            headers: None,
            data_bytes: Some(wav_b.clone()),
            replay_gain_db: Some(-3.0),
            replay_peak: Some(0.8),
            resolve_in_dart: false,
        };
        player
            .music_manager
            .inner
            .append_items(vec![item_501.clone(), item_502.clone()]);
        let mut deck_501 =
            miniaudio_player::core::dual_source::StreamingDeck::new_deck(sr, 2, 480).unwrap();
        assert_eq!(
            miniaudio_player::core::dual_source::DualSource::open_deck_source_with_cancel(
                &mut deck_501,
                &item_501,
                None,
                None,
            ),
            0
        );
        drop(player.music_manager.inner.commit_transition_internal(
            Some(deck_501),
            &item_501,
            None,
            miniaudio_player::core::dual_source_control::TransitionCommitMode::Manual {
                manual_crossfade_ms: None,
                force_play: true,
            },
        ));
        let mut deck_502 =
            miniaudio_player::core::dual_source::StreamingDeck::new_deck(sr, 2, 480).unwrap();
        assert_eq!(
            miniaudio_player::core::dual_source::DualSource::open_deck_source_with_cancel(
                &mut deck_502,
                &item_502,
                None,
                None,
            ),
            0
        );
        drop(player.music_manager.inner.commit_transition_internal(
            Some(deck_502),
            &item_502,
            None,
            miniaudio_player::core::dual_source_control::TransitionCommitMode::Manual {
                manual_crossfade_ms: Some(500),
                force_play: true,
            },
        ));
        let fg = player.recalculate_and_apply_replay_gain();
        assert!((fg.0 - (-3.0)).abs() < 1e-4);

        // Identify outgoing deck (holding 501) vs active incoming deck (holding 502).
        let (out_rg, in_rg) = {
            let act_idx = player.music_manager.inner.active_deck.load(Ordering::Relaxed);
            if act_idx == 1 {
                (player.music_manager.inner.deck_a.replay_gain, player.music_manager.inner.deck_b.replay_gain)
            } else {
                (player.music_manager.inner.deck_b.replay_gain, player.music_manager.inner.deck_a.replay_gain)
            }
        };
        assert_eq!(out_rg.enabled, 1);
        assert!((out_rg.gain_db - (-12.0)).abs() < 1e-4);
        assert_eq!(in_rg.enabled, 1);
        assert!((in_rg.gain_db - (-3.0)).abs() < 1e-4);
        assert_eq!(player.music_dsp.equalizer.replay_gain().enabled, 0);

        // Removing outgoing track from queue while it still fades out, then toggling Disabled -> Track,
        // must still restore -12 dB on outgoing deck and -3 dB on incoming deck.
        let _ = player.music_manager.inner.remove_item_at(0);
        let dis = player.set_replay_gain_mode(0);
        assert!((dis.0 - 0.0).abs() < 1e-4);
        assert_eq!(player.music_manager.inner.deck_a.replay_gain.enabled, 0);
        assert_eq!(player.music_manager.inner.deck_b.replay_gain.enabled, 0);

        let forced = player.set_default_replay_gain(-7.5, 0.95);
        assert!((forced.0 - 0.0).abs() < 1e-4); // Still in Disabled mode
        let mode2 = player.set_replay_gain_mode(2);
        assert!((mode2.0 - (-7.5)).abs() < 1e-4);
        assert!((player.music_manager.inner.deck_a.replay_gain.gain_db - (-7.5)).abs() < 1e-4);
        assert!((player.music_manager.inner.deck_b.replay_gain.gain_db - (-7.5)).abs() < 1e-4);

        let restored = player.set_replay_gain_mode(1);
        assert!((restored.0 - (-3.0)).abs() < 1e-4);
        let (out_after, in_after) = {
            let act_idx = player.music_manager.inner.active_deck.load(Ordering::Relaxed);
            if act_idx == 1 {
                (player.music_manager.inner.deck_a.replay_gain, player.music_manager.inner.deck_b.replay_gain)
            } else {
                (player.music_manager.inner.deck_b.replay_gain, player.music_manager.inner.deck_a.replay_gain)
            }
        };
        assert!((out_after.gain_db - (-12.0)).abs() < 1e-4);
        assert!((in_after.gain_db - (-3.0)).abs() < 1e-4);
    }

    // 2A. EngineActorHandle + ControlCoordinator + EngineUiSnapshots verification during crossfade.
    {
        use miniaudio_player::buffer::{CustomDartByteSource, CustomSourceRegistry};
        use miniaudio_player::core::control_coordinator::ControlCoordinator;
        use miniaudio_player::core::dual_source::CustomSourceFactory;
        use miniaudio_player::core::engine_actor::EngineActorHandle;
        use miniaudio_player::sync::write_unpoisoned;

        let (engine, _notify_rx, hint_rx) =
            EngineActorHandle::spawn(sr, 2, 512, 8, None, None, false, 0, Vec::new())
                .expect("Failed to spawn EngineActorHandle");
        let reg = CustomSourceRegistry::new();
        let coordinator = ControlCoordinator::spawn(
            engine.clone(),
            reg.clone(),
            hint_rx,
            Arc::new(|_snap| {}),
        );
        let custom_factory: CustomSourceFactory = Arc::new(move |stream_id, total_size| {
            CustomDartByteSource::with_registry(
                stream_id,
                total_size,
                true,
                Arc::new(|_| {}),
                Some(reg.clone()),
            )
        });

        engine
            .exec(|ply| {
                ply.music_manager.set_crossfade(500, 500, 1);
            })
            .unwrap();
        coordinator
            .set_queue(
                vec![
                    AudioSourceCore {
                        id: 801,
                        source: "mem://801.wav".to_string(),
                        headers: None,
                        data_bytes: Some(wav_a.clone()),
                        replay_gain_db: Some(-14.0),
                        replay_peak: Some(0.95),
                        resolve_in_dart: false,
                    },
                    AudioSourceCore {
                        id: 802,
                        source: "mem://802.wav".to_string(),
                        headers: None,
                        data_bytes: Some(wav_b.clone()),
                        replay_gain_db: Some(-2.5),
                        replay_peak: Some(0.85),
                        resolve_in_dart: false,
                    },
                ],
                custom_factory,
            )
            .unwrap();
        coordinator.play(Some(801), None, None, None, false).unwrap();
        assert!((engine.snapshots().unpack_rg().0 - (-14.0)).abs() < 1e-4);

        coordinator.next(Some(500), false).unwrap();
        assert!(engine.snapshots().is_xfading());
        assert!((engine.snapshots().unpack_rg().0 - (-2.5)).abs() < 1e-4);

        // Verify outgoing deck retains -14.0 dB while incoming foreground has -2.5 dB,
        // and updating outgoing track 801 in-place only alters the outgoing deck.
        let (out_gain, in_gain) = engine
            .exec(|ply| {
                {
                    let mut q = write_unpoisoned(&ply.music_manager.inner.queue);
                    q[0].replay_gain_db = Some(-9.0);
                }
                let _ = ply.recalculate_and_apply_replay_gain();
                let mm = &ply.music_manager.inner;
                if mm.active_deck.load(Ordering::Relaxed) == 1 {
                    (mm.deck_a.replay_gain.gain_db, mm.deck_b.replay_gain.gain_db)
                } else {
                    (mm.deck_b.replay_gain.gain_db, mm.deck_a.replay_gain.gain_db)
                }
            })
            .unwrap();
        assert!((out_gain - (-9.0)).abs() < 1e-4);
        assert!((in_gain - (-2.5)).abs() < 1e-4);
        assert!((engine.snapshots().unpack_rg().0 - (-2.5)).abs() < 1e-4);

        coordinator.shutdown();
        engine.shutdown();
    }

    // 2B. Public RustMiniaudioPlayer API + shuffle + set_replay_gain live update on outgoing track.
    {
        use miniaudio_player::api::types::RustPlayerConfig;

        let ply = RustMiniaudioPlayer::new(
            RustPlayerConfig::default(),
            sr,
            2,
            1024,
            Vec::new(),
        )
        .unwrap();
        ply.set_crossfade(RustCrossfadeConfig {
            auto_duration_ms: 400,
            manual_duration_ms: 400,
            curve: 0,
        });
        ply.set_queue(vec![
            RustAudioSource {
                id: 901,
                source: "mem://901.wav".to_string(),
                headers: None,
                data_bytes: Some(wav_a),
                replay_gain_db: Some(-14.0),
                replay_peak: Some(0.95),
                resolve_in_dart: false,
            },
            RustAudioSource {
                id: 902,
                source: "mem://902.wav".to_string(),
                headers: None,
                data_bytes: Some(wav_b),
                replay_gain_db: Some(-2.5),
                replay_peak: Some(0.85),
                resolve_in_dart: false,
            },
        ])
        .unwrap();
        ply.set_shuffle(true);
        ply.play(Some(901), None, None, None, None).unwrap();
        ply.next(Some(400), None).unwrap();

        // Updating outgoing track 901 by id under shuffle + crossfade must succeed cleanly.
        ply.set_replay_gain(
            Some(RustReplayGainConfig {
                gain_db: -9.0,
                peak: 0.9,
            }),
            Some(901),
            None,
        )
        .unwrap();
        ply.set_replay_gain_mode(2).unwrap();
        ply.set_default_replay_gain(-7.5, 0.95).unwrap();
        ply.dispose();
    }
}

fn load_clean_adts_chunk(min_bytes: usize) -> Vec<u8> {
    let raw = std::fs::read(FixtureResolver::resolve("10_La_cicatriz_del_andén.aac"))
        .expect("read AAC fixture");
    let mut off = 0usize;
    if raw.len() >= 10 && &raw[..3] == b"ID3" {
        let size = (((raw[6] as usize) & 0x7F) << 21)
            | (((raw[7] as usize) & 0x7F) << 14)
            | (((raw[8] as usize) & 0x7F) << 7)
            | ((raw[9] as usize) & 0x7F);
        let footer = if (raw[5] & 0x10) != 0 { 10 } else { 0 };
        off = (10 + size + footer).min(raw.len());
    }
    while off + 7 <= raw.len() {
        if raw[off] == 0xFF && (raw[off + 1] & 0xF6) == 0xF0 {
            break;
        }
        off += 1;
    }
    let mut pass = Vec::new();
    let mut cur = off;
    while cur + 7 <= raw.len() && pass.len() < 8192 {
        if raw[cur] != 0xFF || (raw[cur + 1] & 0xF6) != 0xF0 {
            break;
        }
        let flen = ((((raw[cur + 3] as usize) & 0x03) << 11)
            | ((raw[cur + 4] as usize) << 3)
            | (((raw[cur + 5] >> 5) & 0x07) as usize))
            .max(7);
        if cur + flen > raw.len() {
            break;
        }
        pass.extend_from_slice(&raw[cur..cur + flen]);
        cur += flen;
    }
    assert!(!pass.is_empty());
    let mut out = Vec::with_capacity(min_bytes.max(pass.len()));
    while out.len() < min_bytes {
        out.extend_from_slice(&pass);
    }
    out
}

fn encode_icy_block(stream_title: Option<&str>) -> Vec<u8> {
    let Some(title) = stream_title else {
        return vec![0u8];
    };
    let payload = format!("StreamTitle='{}';", title);
    let raw = payload.as_bytes();
    let blocks = raw.len().div_ceil(16).min(255);
    let mut block = vec![0u8; 1 + blocks * 16];
    block[0] = blocks as u8;
    let copy_len = raw.len().min(blocks * 16);
    block[1..1 + copy_len].copy_from_slice(&raw[..copy_len]);
    block
}

fn build_interleaved_icy_body(audio: &[u8], metaint: usize, titles: &[Option<&str>]) -> Vec<u8> {
    let aligned_len = (audio.len() / metaint) * metaint;
    let mut body = Vec::with_capacity(aligned_len + 256);
    let mut pos = 0usize;
    let mut block_idx = 0usize;
    while pos < aligned_len {
        let end = pos + metaint;
        body.extend_from_slice(&audio[pos..end]);
        pos = end;
        let meta = titles.get(block_idx).copied().flatten();
        body.extend_from_slice(&encode_icy_block(meta));
        block_idx += 1;
    }
    body
}

#[test]
fn test_redirected_live_icecast_adts_metadata_static_analysis() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    use miniaudio_player::api::types::RustAnalysisConfig;
    use miniaudio_player::core::dual_source::AudioSourceCore;
    use miniaudio_player::dsp::analysis::analyze_audio_source;

    let clean_adts = load_clean_adts_chunk(96 * 1024);

    // Case A body: valid sync from byte 0, immediate StreamTitle at Block 0.
    let body_a = Arc::new(build_interleaved_icy_body(
        &clean_adts,
        1024,
        &[Some("Artist A - Song A")],
    ));

    // Case B body: 300 bytes of non-ID3 mid-frame garbage before valid ADTS,
    // empty Block 0, ADWSRTAG_START Block 1, >30 char UTF-8 StreamTitle at Block 2.
    let mut dirty_adts = vec![0x5Au8; 300];
    dirty_adts.extend_from_slice(&clean_adts);
    let body_b = Arc::new(build_interleaved_icy_body(
        &dirty_adts,
        1024,
        &[
            None,
            Some("ADWSRTAG_START"),
            Some("Long Artist Name Beyond Thirty Chars - Canción Con Acentos y Título Muy Largo"),
        ],
    ));
    let mut tail_chunk = Vec::with_capacity(1025);
    tail_chunk.extend_from_slice(&clean_adts[..1024]);
    tail_chunk.push(0u8);
    let tail_chunk = Arc::new(tail_chunk);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let body_a_srv = body_a.clone();
    let body_b_srv = body_b.clone();
    let tail_srv = tail_chunk.clone();
    let handle = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        continue;
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                    }

                    match path.as_str() {
                        "/case_a/icecast.audio" => {
                            let hdr = format!(
                                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/case_a/stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                port
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.flush();
                        }
                        "/case_b/icecast.audio" => {
                            let hdr = format!(
                                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/case_b/stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                port
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.flush();
                        }
                        "/case_a/stream" | "/case_b/stream" => {
                            let (hdr, body) = if path == "/case_a/stream" {
                                (
                                    "HTTP/1.1 200 OK\r\nContent-Type: audio/aac\r\n\
icy-metaint: 1024\r\nicy-name: 6598b65ab398c90871aff8cc\r\n\
icy-description: GPR-Radio Onda Cero\r\nicy-genre: various\r\nicy-br: 125\r\n\
Connection: close\r\n\r\n",
                                    body_a_srv.clone(),
                                )
                            } else {
                                (
                                    "HTTP/1.1 200 OK\r\nContent-Type: audio/aac\r\n\
icy-metaint: 1024\r\nicy-name: 6598b65ab398c90871aff8cc\r\n\
icy-description: GPR-Radio Onda Cero\r\nicy-br: 125\r\n\
Connection: close\r\n\r\n",
                                    body_b_srv.clone(),
                                )
                            };
                            let stop_conn = stop_srv.clone();
                            let tail_conn = tail_srv.clone();
                            std::thread::spawn(move || {
                                if stream.write_all(hdr.as_bytes()).is_err()
                                    || stream.write_all(&body).is_err()
                                    || stream.flush().is_err()
                                {
                                    return;
                                }
                                while !stop_conn.load(Ordering::Acquire) {
                                    if stream.write_all(&tail_conn).is_err() {
                                        break;
                                    }
                                    std::thread::sleep(Duration::from_millis(25));
                                }
                            });
                        }
                        _ => {
                            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // Case A
    let start_a = Instant::now();
    let res_a = analyze_audio_source(
        AudioSourceCore {
            id: 201,
            source: format!("http://127.0.0.1:{}/case_a/icecast.audio", port),
            ..Default::default()
        },
        RustAnalysisConfig {
            metadata: true,
            replay_gain: true,
            waveform: true,
            ..Default::default()
        },
    )
    .expect("Case A static analysis should succeed");
    assert!(start_a.elapsed() < Duration::from_secs(3));
    assert_eq!(res_a.audio_info.bitrate, 125_000);
    assert!(res_a.audio_info.duration_ms.is_none());
    let meta_a = res_a.metadata.expect("Case A expected metadata");
    assert_eq!(meta_a.title.as_deref(), Some("Song A"));
    assert_eq!(meta_a.track_artist.as_deref(), Some("Artist A"));
    assert_eq!(meta_a.album.as_deref(), Some("GPR-Radio Onda Cero"));
    assert_eq!(meta_a.genre.as_deref(), Some("various"));

    // Case B
    let start_b = Instant::now();
    let res_b = analyze_audio_source(
        AudioSourceCore {
            id: 202,
            source: format!("http://127.0.0.1:{}/case_b/icecast.audio", port),
            ..Default::default()
        },
        RustAnalysisConfig {
            metadata: true,
            replay_gain: true,
            waveform: true,
            ..Default::default()
        },
    )
    .expect("Case B static analysis should succeed");
    assert!(
        start_b.elapsed() < Duration::from_secs(3),
        "Case B took too long: {:?}",
        start_b.elapsed()
    );
    assert!(res_b.audio_info.duration_ms.is_none());
    let meta_b = res_b.metadata.expect("Case B expected metadata");
    assert_eq!(
        meta_b.title.as_deref(),
        Some("Canción Con Acentos y Título Muy Largo")
    );
    assert_eq!(
        meta_b.track_artist.as_deref(),
        Some("Long Artist Name Beyond Thirty Chars")
    );
    assert_ne!(meta_b.genre.as_deref(), Some("Blues"));

    stop.store(true, Ordering::Release);
    let _ = handle.join();
}

#[test]
#[ignore = "requires live internet access"]
fn test_live_radio_moda_and_onda_cero_metadata() {
    use std::time::{Duration, Instant};

    use miniaudio_player::api::types::RustAnalysisConfig;
    use miniaudio_player::core::dual_source::AudioSourceCore;
    use miniaudio_player::dsp::analysis::analyze_audio_source;

    let stations = [
        (
            "Radio Moda",
            "https://us-b4-p-e-zs14-audio.cdn.mdstrm.com/live-audio-aw/6839e1c82cc4c480fcd318dd",
            "CRP-Moda",
            128_000u32,
        ),
        (
            "Onda Cero",
            "https://mdstrm.com/audio/6598b65ab398c90871aff8cc/icecast.audio",
            "GPR-Radio Onda Cero",
            125_000u32,
        ),
    ];

    for (idx, (label, url, expected_album, expected_bitrate)) in stations.iter().enumerate() {
        let t0 = Instant::now();
        let static_res = analyze_audio_source(
            AudioSourceCore {
                id: 9000 + idx as i64,
                source: (*url).to_string(),
                ..Default::default()
            },
            RustAnalysisConfig {
                metadata: true,
                replay_gain: true,
                waveform: true,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{} static analysis failed: {}", label, e));

        println!(
            "[STATIC {}] elapsed={:.2}s bitrate={} duration_ms={:?} meta={:?}",
            label,
            t0.elapsed().as_secs_f32(),
            static_res.audio_info.bitrate,
            static_res.audio_info.duration_ms,
            static_res.metadata.as_ref().map(|m| (
                &m.title,
                &m.track_artist,
                &m.album,
                &m.genre,
                m.icy.as_ref().map(|i| (&i.stream_title, &i.station_name, i.bitrate_kbps)),
            ))
        );
        assert!(static_res.audio_info.duration_ms.is_none());
        assert_eq!(static_res.audio_info.bitrate, *expected_bitrate);
        let static_meta = static_res
            .metadata
            .unwrap_or_else(|| panic!("{} static metadata missing", label));
        assert_eq!(static_meta.album.as_deref(), Some(*expected_album));
        assert_eq!(static_meta.genre.as_deref(), Some("various"));
        assert!(
            static_meta.title.as_deref().is_some_and(|s| !s.trim().is_empty()),
            "{} expected non-empty static title",
            label
        );

        let mut deck = StreamingDeck::new_deck(44100, 2, 1024).unwrap();
        assert_eq!(deck.open_network_with_cancel(url, None, None), 0);
        deck.play();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut dyn_meta = deck.get_parsed_metadata();
        while Instant::now() < deadline {
            if dyn_meta
                .as_ref()
                .and_then(|m| m.title.as_deref())
                .is_some_and(|s| !s.trim().is_empty())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            dyn_meta = deck.get_parsed_metadata();
        }
        let dyn_info = deck.get_audio_info();
        println!(
            "[DYNAMIC {}] bitrate={} meta={:?}",
            label,
            dyn_info.bitrate,
            dyn_meta.as_ref().map(|m| (&m.title, &m.track_artist, &m.album, &m.genre))
        );
        assert_eq!(dyn_info.bitrate, *expected_bitrate);
        let dyn_m = dyn_meta.unwrap_or_else(|| panic!("{} dynamic metadata missing", label));
        assert_eq!(dyn_m.album.as_deref(), Some(*expected_album));
        assert_eq!(dyn_m.genre.as_deref(), Some("various"));
        assert!(
            dyn_m.title.as_deref().is_some_and(|s| !s.trim().is_empty()),
            "{} expected non-empty dynamic title",
            label
        );
        let _ = deck.stop();
    }

    let companion_hls_urls = [
        (
            "Radio Moda HLS",
            "https://us-b4-p-e-zs14-audio.cdn.mdstrm.com/live-audio-aw/6839e1c82cc4c480fcd318dd/playlist.m3u8",
        ),
        (
            "Onda Cero HLS",
            "https://mdstrm.com/live-stream-playlist/6598b65ab398c90871aff8cc.m3u8",
        ),
    ];

    for (idx, (label, hls_url)) in companion_hls_urls.iter().enumerate() {
        let t0 = Instant::now();
        let hls_res = analyze_audio_source(
            AudioSourceCore {
                id: 9100 + idx as i64,
                source: (*hls_url).to_string(),
                ..Default::default()
            },
            RustAnalysisConfig {
                metadata: true,
                replay_gain: true,
                waveform: true,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{} static analysis failed: {}", label, e));
        let hls_meta = hls_res
            .metadata
            .as_ref()
            .unwrap_or_else(|| panic!("{} metadata missing", label));
        println!(
            "[COMPANION {}] elapsed={:.2}s duration_ms={:?} title={:?} artist={:?}",
            label,
            t0.elapsed().as_secs_f32(),
            hls_res.audio_info.duration_ms,
            hls_meta.title,
            hls_meta.track_artist
        );
        assert!(hls_res.audio_info.duration_ms.is_none());
        assert!(
            hls_meta
                .title
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            "{} expected non-empty title",
            label
        );
    }
}

#[test]
fn test_non_range_http_out_of_buffer_seeks_across_formats() {
    use miniaudio_player::bridge::ffi::MiniaudioBufferedRange;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let fixtures: [(&str, &str); 5] = [
        ("mp3_small", "03_Before_The_Dawn_cbr_noxing.mp3"),
        ("flac_no_seektable", "04_Belaya_Tishina.flac"),
        ("m4a_alac", "07_Fevered_Strings_alac.m4a"),
        ("wav_24m", "08_Firelight_Promise_24bit_mono.wav"),
        ("mka_flac", "11_Mar_de_cristal.mka"),
    ];
    let bytes_by_route: Arc<std::collections::HashMap<String, Vec<u8>>> = Arc::new(
        fixtures
            .iter()
            .map(|(route, rel)| {
                let p = FixtureResolver::resolve(rel);
                (format!("/{}", route), std::fs::read(&p).unwrap())
            })
            .collect(),
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let files_srv = bytes_by_route.clone();

    let srv = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        continue;
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut has_range = false;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                        if line.to_ascii_lowercase().starts_with("range:") {
                            has_range = true;
                        }
                    }

                    // Emulate non-Range / DWDS / CORS-range-blocked server:
                    // - reject Range probes with 403
                    // - never emit Accept-Ranges
                    // - always serve full GET 200 OK
                    if has_range {
                        let _ = stream.write_all(
                            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                        continue;
                    }
                    if let Some(payload) = files_srv.get(&path).cloned() {
                        std::thread::spawn(move || {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                                payload.len()
                            );
                            if stream.write_all(hdr.as_bytes()).is_err() {
                                return;
                            }
                            let mut off = 0usize;
                            while off < payload.len() {
                                let end = (off + 65_536).min(payload.len());
                                if stream.write_all(&payload[off..end]).is_err() {
                                    break;
                                }
                                off = end;
                            }
                            let _ = stream.flush();
                        });
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    fn pump_until_audible(deck: &mut StreamingDeck, label: &str) -> Vec<f32> {
        let mut renderer = deck.renderer.take().expect("deck renderer");
        let mut out = vec![0.0f32; 1024 * 2];
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut peak = 0.0f32;
        while Instant::now() < deadline {
            renderer.render_pcm(out.as_mut_ptr(), 1024);
            let step_peak = out.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
            if step_peak > 1e-4 {
                peak = peak.max(step_peak);
                if !deck.is_buffering.load(Ordering::Acquire) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        deck.renderer = Some(renderer);
        assert!(
            peak > 1e-4,
            "{}: expected audible PCM (peak={}), eof={}, exhausted={}, pos={}ms",
            label,
            peak,
            deck.decoder_eof.load(Ordering::Relaxed),
            deck.track_exhausted.load(Ordering::Relaxed),
            deck.position_ms.load(Ordering::Relaxed),
        );
        out
    }

    fn verify_seek(
        deck: &mut StreamingDeck,
        name: &str,
        target_ms: i64,
        tol_ms: i64,
    ) {
        assert_eq!(deck.seek(target_ms), 0, "{}: seek({}) failed", name, target_ms);
        std::thread::sleep(Duration::from_millis(40));
        let _ = pump_until_audible(deck, &format!("{} seek({})", name, target_ms));
        assert!(
            !deck.decoder_eof.load(Ordering::Relaxed),
            "{}: false decoder_eof after seek({})",
            name,
            target_ms
        );
        assert!(
            !deck.track_exhausted.load(Ordering::Relaxed),
            "{}: false track_exhausted after seek({})",
            name,
            target_ms
        );
        let pos = deck.position_ms.load(Ordering::Relaxed);
        assert!(
            (pos - target_ms).abs() <= tol_ms,
            "{}: pos={}ms drifted from target={}ms (tol={})",
            name,
            pos,
            target_ms,
            tol_ms
        );
    }

    // 1. Small <= 8 MiB MP3 fills full track and seeks 80% cleanly without snap-back.
    {
        let url = format!("http://127.0.0.1:{}/mp3_small", port);
        let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
        assert_eq!(deck.open_network_with_cancel(&url, None, None), 0);
        assert!(
            !deck
                .stream_session
                .read()
                .unwrap()
                .as_ref()
                .unwrap()
                .supports_range(),
            "server forbids Range"
        );
        deck.play();
        let _ = pump_until_audible(&mut deck, "mp3_small start");
        let dur = deck.duration_ms.load(Ordering::Relaxed);
        assert!(dur > 100_000, "unexpected mp3 duration {}", dur);

        verify_seek(&mut deck, "mp3_small", (dur * 80) / 100, 4_000);

        let wait_full = Instant::now() + Duration::from_secs(5);
        let mut br = MiniaudioBufferedRange::default();
        while Instant::now() < wait_full {
            let _ = deck.get_buffered_range(&mut br);
            if br.end_ms >= dur - 2_000 {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            br.end_ms >= dur - 2_000,
            "<= 8 MiB non-Range MP3 should buffer full track (got end={}ms / dur={}ms)",
            br.end_ms,
            dur
        );
        let _ = deck.stop();
    }

    // 2. Large > 8 MiB FLAC without SEEKTABLE: forward 50%, forward 78%, backward 20%.
    {
        let url = format!("http://127.0.0.1:{}/flac_no_seektable", port);
        let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
        assert_eq!(deck.open_network_with_cancel(&url, None, None), 0);
        deck.play();
        let _ = pump_until_audible(&mut deck, "flac start");
        let dur = deck.duration_ms.load(Ordering::Relaxed);
        verify_seek(&mut deck, "flac 50%", dur / 2, 5_000);
        verify_seek(&mut deck, "flac 78%", (dur * 78) / 100, 5_000);
        verify_seek(&mut deck, "flac 20%", dur / 5, 5_000);
        let _ = deck.stop();
    }

    // 3. Large > 8 MiB M4A ALAC: forward 50% and backward 15% (must NOT skip to next track).
    {
        let url = format!("http://127.0.0.1:{}/m4a_alac", port);
        let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
        assert_eq!(deck.open_network_with_cancel(&url, None, None), 0);
        deck.play();
        let _ = pump_until_audible(&mut deck, "m4a_alac start");
        let dur = deck.duration_ms.load(Ordering::Relaxed);
        verify_seek(&mut deck, "m4a_alac 50%", dur / 2, 4_000);
        verify_seek(&mut deck, "m4a_alac 15%", (dur * 15) / 100, 4_000);
        let _ = deck.stop();
    }

    // 4. Large > 8 MiB 24-bit mono WAV: forward 50% and backward 15% (must NOT skip).
    {
        let url = format!("http://127.0.0.1:{}/wav_24m", port);
        let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
        assert_eq!(deck.open_network_with_cancel(&url, None, None), 0);
        deck.play();
        let _ = pump_until_audible(&mut deck, "wav_24m start");
        let dur = deck.duration_ms.load(Ordering::Relaxed);
        verify_seek(&mut deck, "wav_24m 50%", dur / 2, 3_500);
        verify_seek(&mut deck, "wav_24m 15%", (dur * 15) / 100, 3_500);
        let _ = deck.stop();
    }

    // 5. Large > 8 MiB MKA FLAC: forward 50% and backward 15%.
    {
        let url = format!("http://127.0.0.1:{}/mka_flac", port);
        let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
        assert_eq!(deck.open_network_with_cancel(&url, None, None), 0);
        deck.play();
        let _ = pump_until_audible(&mut deck, "mka_flac start");
        let dur = deck.duration_ms.load(Ordering::Relaxed);
        verify_seek(&mut deck, "mka_flac 50%", dur / 2, 8_000);
        verify_seek(&mut deck, "mka_flac 15%", (dur * 15) / 100, 8_000);
        let _ = deck.stop();
    }

    stop.store(true, Ordering::Release);
    let _ = srv.join();
}

#[test]
fn test_unexposed_accept_ranges_http_loads_tail_metadata_without_icy_header() {
    use miniaudio_player::core::dual_source::should_send_initial_icy_header;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    assert!(
        !should_send_initial_icy_header(None, false, true),
        "web/wasm VOD requests must never emit upfront Icy-MetaData header"
    );

    let fixtures: [(&str, &str, &str, &str); 7] = [
        (
            "wav_24m",
            "08_Firelight_Promise_24bit_mono.wav",
            "Firelight Promise",
            "Nolan Reid",
        ),
        (
            "wv",
            "09_Flesh_and_Chrome.wv",
            "Flesh and Chrome",
            "Vespera 9",
        ),
        (
            "mka",
            "11_Mar_de_cristal.mka",
            "Mar de cristal",
            "Camila Solís",
        ),
        (
            "aiff",
            "18_Running_With_Daylight.aif",
            "Running With Daylight",
            "Noah Lind",
        ),
        ("ape", "25_Velocity_of_One.ape", "Velocity of One", "Lucas Moreau"),
        (
            "dsf",
            "29_駆け抜けて、この空を.dsf",
            "駆け抜けて、この空を",
            "桜庭 凛 (Rin Sakuraba)",
        ),
        (
            "dff",
            "30_Where_the_Torrent_Ceases.dff",
            "Where the Torrent Ceases",
            "Soren Lindholm",
        ),
    ];

    let bytes_by_route: Arc<std::collections::HashMap<String, Vec<u8>>> = Arc::new(
        fixtures
            .iter()
            .map(|(route, rel, _, _)| {
                let p = FixtureResolver::resolve(rel);
                (format!("/{}", route), std::fs::read(&p).unwrap())
            })
            .collect(),
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let files_srv = bytes_by_route.clone();

    let srv = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        continue;
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut range_hdr: Option<String> = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("range") {
                                range_hdr = Some(v.trim().to_string());
                            }
                        }
                    }

                    let Some(payload) = files_srv.get(&path).cloned() else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        continue;
                    };

                    // Model a cross-origin CDN (like raw.githubusercontent.com under CORS):
                    // - Injects `x-miniaudio-cors-response: 1`
                    // - NEVER exposes `Accept-Ranges` in response headers
                    // - Honors single simple `Range: bytes=start-end` with 206 Partial Content
                    std::thread::spawn(move || {
                        if let Some(rng) = range_hdr.and_then(|r| r.strip_prefix("bytes=").map(str::to_string)) {
                            let (s_str, e_str) = rng.split_once('-').unwrap_or(("0", ""));
                            let start = s_str.parse::<usize>().unwrap_or(0);
                            let end_inc = if e_str.is_empty() {
                                payload.len().saturating_sub(1)
                            } else {
                                e_str.parse::<usize>().unwrap_or(payload.len().saturating_sub(1))
                            };
                            if start >= payload.len() || end_inc < start || end_inc >= payload.len() {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                return;
                            }
                            let slice = &payload[start..=end_inc];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\n\
                                 x-miniaudio-cors-response: 1\r\nContent-Range: bytes {}-{}/{}\r\n\
                                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                                start,
                                end_inc,
                                payload.len(),
                                slice.len()
                            );
                            if stream.write_all(hdr.as_bytes()).is_ok() {
                                let _ = stream.write_all(slice);
                                let _ = stream.flush();
                            }
                            return;
                        }

                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                             x-miniaudio-cors-response: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        if stream.write_all(hdr.as_bytes()).is_err() {
                            return;
                        }
                        let mut off = 0usize;
                        while off < payload.len() {
                            let end = (off + 65_536).min(payload.len());
                            if stream.write_all(&payload[off..end]).is_err() {
                                break;
                            }
                            off = end;
                        }
                        let _ = stream.flush();
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    for (route, rel, expected_title, expected_artist) in fixtures {
        let url = format!("http://127.0.0.1:{}/{}", port, route);
        let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
        assert_eq!(
            deck.open_network_with_cancel(&url, None, None),
            0,
            "open_network failed for {}",
            rel
        );
        assert!(
            deck.stream_session
                .read()
                .unwrap()
                .as_ref()
                .unwrap()
                .supports_range(),
            "{}: expected simple Range 206 probe to enable supports_range even when Accept-Ranges is unexposed",
            rel
        );
        let meta = deck
            .get_parsed_metadata()
            .unwrap_or_else(|| panic!("{}: expected parsed tail metadata", rel));
        assert_eq!(meta.title.as_deref(), Some(expected_title), "{}: title", rel);
        assert_eq!(
            meta.track_artist.as_deref(),
            Some(expected_artist),
            "{}: artist",
            rel
        );
        assert!(
            !meta.album.as_deref().unwrap_or("").trim().is_empty(),
            "{}: expected non-empty album",
            rel
        );
        assert!(
            !meta.pictures.is_empty(),
            "{}: expected non-empty cover art pictures",
            rel
        );
        let _ = deck.stop();
    }

    stop.store(true, Ordering::Release);
    let _ = srv.join();
}

#[test]
fn test_mp4_non_range_http_post_eof_seek_recovers_without_freeze() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let payload = std::fs::read(FixtureResolver::resolve("06_Calculated_Motion_aac.m4a")).unwrap();
    let payload_srv = Arc::new(payload);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let srv = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        continue;
                    }
                    let mut has_range = false;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                        if line.to_ascii_lowercase().starts_with("range:") {
                            has_range = true;
                        }
                    }
                    if has_range {
                        let _ = stream.write_all(
                            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                        continue;
                    }
                    let data = payload_srv.clone();
                    std::thread::spawn(move || {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        if stream.write_all(hdr.as_bytes()).is_err() {
                            return;
                        }
                        let mut off = 0usize;
                        while off < data.len() {
                            let end = (off + 65_536).min(data.len());
                            if stream.write_all(&data[off..end]).is_err() {
                                break;
                            }
                            off = end;
                        }
                        let _ = stream.flush();
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    fn pump_until_audible(deck: &mut StreamingDeck, label: &str) {
        let mut renderer = deck.renderer.take().expect("deck renderer");
        let mut out = vec![0.0f32; 1024 * 2];
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut peak = 0.0f32;
        while Instant::now() < deadline {
            renderer.render_pcm(out.as_mut_ptr(), 1024);
            let step_peak = out.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
            if step_peak > 1e-4 {
                peak = peak.max(step_peak);
                if !deck.is_buffering.load(Ordering::Acquire) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        deck.renderer = Some(renderer);
        assert!(
            peak > 1e-4,
            "{}: expected audible PCM (peak={}, eof={}, exhausted={}, buf={}, pos={}ms)",
            label,
            peak,
            deck.decoder_eof.load(Ordering::Relaxed),
            deck.track_exhausted.load(Ordering::Relaxed),
            deck.is_buffering.load(Ordering::Relaxed),
            deck.position_ms.load(Ordering::Relaxed)
        );
    }

    let url = format!("http://127.0.0.1:{}/06_Calculated_Motion_aac.m4a", port);
    let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
    assert_eq!(deck.open_network_with_cancel(&url, None, None), 0);
    assert!(
        !deck
            .stream_session
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .supports_range()
    );
    deck.play();
    pump_until_audible(&mut deck, "mp4_non_range_init");

    let dur = deck.duration_ms.load(Ordering::Relaxed);
    assert!(dur > 20_000);

    // Seek near EOF and wait without draining `renderer` so the decoder reaches EOF while
    // PCM remains buffered in `rtrb`, reproducing the exact crossfade EOF timing window.
    assert_eq!(deck.seek(dur - 2_000), 0);
    let eof_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < eof_deadline {
        if deck.decoder_eof.load(Ordering::Acquire)
            && deck.seek_request_ms.load(Ordering::Acquire) < 0
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        deck.decoder_eof.load(Ordering::Acquire),
        "expected decoder_eof == true near end of non-Range MP4"
    );

    // Seek backward to 83_150ms (emulating the failing backward seek during active crossfade).
    assert_eq!(deck.seek(83_150), 0);
    pump_until_audible(&mut deck, "mp4_non_range_post_eof_back");

    let mut renderer = deck.renderer.take().unwrap();
    let mut out = vec![0.0f32; 1024 * 2];
    let start_pos = deck.position_ms.load(Ordering::Relaxed);
    let advance_deadline = Instant::now() + Duration::from_secs(4);
    let mut advanced = false;
    while Instant::now() < advance_deadline {
        renderer.render_pcm(out.as_mut_ptr(), 1024);
        assert!(
            !deck.decoder_eof.load(Ordering::Relaxed),
            "false decoder_eof after non-Range MP4 post-EOF backward seek"
        );
        let pos = deck.position_ms.load(Ordering::Relaxed);
        if pos >= start_pos + 400 && !deck.is_buffering.load(Ordering::Relaxed) {
            advanced = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(21));
    }
    deck.renderer = Some(renderer);
    assert!(
        advanced,
        "playback froze on non-Range MP4 post-EOF seek (start={}ms, cur={}ms, buf={})",
        start_pos,
        deck.position_ms.load(Ordering::Relaxed),
        deck.is_buffering.load(Ordering::Relaxed)
    );

    let _ = deck.stop();
    stop.store(true, Ordering::Release);
    let _ = srv.join();
}

#[cfg(unix)]
#[test]
fn test_mp4_fd_post_eof_seek_recovers_cleanly() {
    use miniaudio_player::buffer::ResolvedCoreSource;
    use miniaudio_player::core::dual_source::{AudioSourceCore, DualSource};
    use std::time::{Duration, Instant};

    let path = FixtureResolver::resolve("06_Calculated_Motion_aac.m4a");
    let file = std::fs::File::open(&path).unwrap();
    let mut deck = StreamingDeck::new_deck(48_000, 2, 1024).unwrap();
    let item = AudioSourceCore {
        id: 1,
        source: "content://test/06_Calculated_Motion_aac.m4a".to_string(),
        headers: None,
        data_bytes: None,
        replay_gain_db: None,
        replay_peak: None,
        resolve_in_dart: true,
    };
    let rc = DualSource::open_deck_with_pre_resolved(
        &mut deck,
        &item,
        Some(ResolvedCoreSource::Fd {
            file,
            offset: 0,
            length: None,
            hint_ext: Some("m4a".to_string()),
        }),
        None,
        None,
        None,
    );
    assert_eq!(rc, 0, "expected FD open of M4A to succeed");
    deck.play();

    let dur = deck.duration_ms.load(Ordering::Relaxed);
    assert!(dur > 20_000);
    assert_eq!(deck.seek(dur - 2_000), 0);

    let eof_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < eof_deadline {
        if deck.decoder_eof.load(Ordering::Acquire)
            && deck.seek_request_ms.load(Ordering::Acquire) < 0
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(deck.decoder_eof.load(Ordering::Acquire), "expected FD M4A decoder_eof");

    assert_eq!(deck.seek(83_150), 0);
    let settle_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < settle_deadline {
        if deck.seek_request_ms.load(Ordering::Acquire) < 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!deck.decoder_eof.load(Ordering::Relaxed));

    let mut renderer = deck.renderer.take().unwrap();
    let mut out = vec![0.0f32; 1024 * 2];
    let mut peak = 0.0f32;
    let start_pos = deck.position_ms.load(Ordering::Relaxed);
    let adv_deadline = Instant::now() + Duration::from_secs(3);
    let mut advanced = false;
    while Instant::now() < adv_deadline {
        renderer.render_pcm(out.as_mut_ptr(), 1024);
        peak = peak.max(out.iter().map(|s| s.abs()).fold(0.0f32, f32::max));
        assert!(
            !deck.decoder_eof.load(Ordering::Relaxed),
            "FD M4A hit unexpected EOF right after post-EOF seek"
        );
        if deck.position_ms.load(Ordering::Relaxed) >= start_pos + 350 && peak > 1e-4 {
            advanced = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(21));
    }
    deck.renderer = Some(renderer);
    assert!(
        advanced,
        "FD M4A failed to advance cleanly after post-EOF backward seek (start={}ms, cur={}ms, peak={})",
        start_pos,
        deck.position_ms.load(Ordering::Relaxed),
        peak
    );
    let _ = deck.stop();
}

#[test]
fn test_resolve_default_device_id_standard_ios_and_empty() {
    use miniaudio_player::api::types::RustAudioDevice;
    use miniaudio_player::core::hw_supervisor::resolve_default_device_id;

    let auto_only = vec![RustAudioDevice {
        id: "AUTO".to_string(),
        effective_id: String::new(),
        name: "SYSTEM DEFAULT".to_string(),
        is_default: true,
        is_auto: true,
    }];
    assert_eq!(resolve_default_device_id(&auto_only), None);

    // Standard desktop/Android case: explicit is_default=true non-auto entry wins.
    let standard = vec![
        RustAudioDevice {
            id: "AUTO".to_string(),
            effective_id: "dev_b".to_string(),
            name: "Headphones".to_string(),
            is_default: true,
            is_auto: true,
        },
        RustAudioDevice {
            id: "dev_a".to_string(),
            effective_id: "dev_a".to_string(),
            name: "Speakers".to_string(),
            is_default: false,
            is_auto: false,
        },
        RustAudioDevice {
            id: "dev_b".to_string(),
            effective_id: "dev_b".to_string(),
            name: "Headphones".to_string(),
            is_default: true,
            is_auto: false,
        },
    ];
    assert_eq!(
        resolve_default_device_id(&standard),
        Some("dev_b".to_string())
    );

    // iOS AVAudioSession case: all physical ports report is_default=false -> falls back to first physical port.
    let ios_ports = vec![
        RustAudioDevice {
            id: "AUTO".to_string(),
            effective_id: "airpods_uid".to_string(),
            name: "AirPods".to_string(),
            is_default: true,
            is_auto: true,
        },
        RustAudioDevice {
            id: "airpods_uid".to_string(),
            effective_id: "airpods_uid".to_string(),
            name: "AirPods".to_string(),
            is_default: false,
            is_auto: false,
        },
        RustAudioDevice {
            id: "speaker_uid".to_string(),
            effective_id: "speaker_uid".to_string(),
            name: "Speaker".to_string(),
            is_default: false,
            is_auto: false,
        },
    ];
    assert_eq!(
        resolve_default_device_id(&ios_ports),
        Some("airpods_uid".to_string())
    );
}

#[test]
fn test_wait_for_device_trigger_or_timeout_behavior() {
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};
    use miniaudio_player::core::hw_supervisor::wait_for_device_trigger_or_timeout;

    let trigger = Arc::new((Mutex::new(false), Condvar::new()));
    let running = Arc::new(AtomicBool::new(true));

    // 1. Timeout must return Some(false) promptly (regression guard for discarded WaitTimeoutResult).
    let t0 = Instant::now();
    let res = wait_for_device_trigger_or_timeout(&trigger, &running, Duration::from_millis(30));
    assert_eq!(res, Some(false));
    assert!(t0.elapsed() < Duration::from_secs(2));

    // 2. External trigger returns Some(true) and clears the flag.
    let trig_clone = trigger.clone();
    let jh = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(15));
        let (lock, cvar) = &*trig_clone;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    });
    let res = wait_for_device_trigger_or_timeout(&trigger, &running, Duration::from_secs(2));
    jh.join().unwrap();
    assert_eq!(res, Some(true));
    assert!(!*trigger.0.lock().unwrap());

    // 3. Shutdown returns None promptly.
    running.store(false, Ordering::Release);
    let (lock, cvar) = &*trigger;
    let _g = lock.lock().unwrap();
    cvar.notify_all();
    drop(_g);
    assert_eq!(
        wait_for_device_trigger_or_timeout(&trigger, &running, Duration::from_secs(2)),
        None
    );
}

#[test]
fn test_should_use_os_default_selector_platform_policy() {
    use miniaudio_player::core::input_manager::InputManager;
    use miniaudio_player::core::output_manager::OutputManager;

    let expect_null_for_auto = cfg!(any(
        target_os = "android",
        target_os = "linux",
        target_os = "ios"
    ));

    assert!(OutputManager::should_use_os_default_selector("AUTO", "AUTO"));
    assert!(InputManager::should_use_os_default_selector("AUTO", "AUTO"));
    assert_eq!(
        OutputManager::should_use_os_default_selector("AUTO", "deadbeef"),
        expect_null_for_auto
    );
    assert_eq!(
        InputManager::should_use_os_default_selector("AUTO", "deadbeef"),
        expect_null_for_auto
    );
    assert!(!OutputManager::should_use_os_default_selector(
        "deadbeef", "deadbeef"
    ));
    assert!(!InputManager::should_use_os_default_selector(
        "deadbeef", "deadbeef"
    ));
}

#[test]
fn test_reconcile_outputs_default_switch_and_pause_on_device_change() {
    use std::sync::{Condvar, Mutex};
    use miniaudio_player::api::types::{AudioOutputSource, RustAudioDevice, RustAudioOutput};
    use miniaudio_player::buffer::source::CustomSourceRegistry;
    use miniaudio_player::core::control_coordinator::ControlCoordinator;
    use miniaudio_player::core::engine_actor::EngineActorHandle;
    use miniaudio_player::core::hw_supervisor::HardwareDeviceSupervisor;

    let mk_dev = |id: &str, name: &str, is_default: bool, is_auto: bool| RustAudioDevice {
        id: id.to_string(),
        effective_id: if is_auto { "dev_a".to_string() } else { id.to_string() },
        name: name.to_string(),
        is_default,
        is_auto,
    };

    let trigger = Arc::new((Mutex::new(false), Condvar::new()));
    let (engine, _notify_rx, hint_rx) = EngineActorHandle::spawn(
        48000,
        2,
        1024,
        16,
        None,
        Some(trigger.clone()),
        false,
        AudioOutputSource::All as i32,
        vec![RustAudioOutput {
            device_id: "AUTO".to_string(),
            source: AudioOutputSource::All as i32,
        }],
    )
    .expect("spawn EngineActorHandle");

    let coord = ControlCoordinator::spawn(
        engine.clone(),
        CustomSourceRegistry::new(),
        hint_rx,
        Arc::new(|_| {}),
    );
    let hw = HardwareDeviceSupervisor::new(engine.clone(), engine.reaper().clone(), trigger);

    let prev_list = vec![
        mk_dev("AUTO", "Dev A", true, true),
        mk_dev("dev_a", "Dev A", true, false),
        mk_dev("dev_b", "Dev B", false, false),
    ];
    let next_list = vec![
        RustAudioDevice {
            id: "AUTO".to_string(),
            effective_id: "dev_b".to_string(),
            name: "Dev B".to_string(),
            is_default: true,
            is_auto: true,
        },
        mk_dev("dev_a", "Dev A", false, false),
        mk_dev("dev_b", "Dev B", true, false),
    ];

    // 1. Default switch while playing with pause_on_device_change = false reconciles without pausing.
    engine
        .exec(|ply| {
            ply.output_manager.set_pause_on_device_change(false);
            ply.music_manager
                .active_deck_ref()
                .state
                .store(STATE_PLAYING, Ordering::Release);
        })
        .unwrap();

    let (paused, emitted) = hw.reconcile_outputs_from_watcher(
        &coord,
        Some(prev_list.clone()),
        next_list.clone(),
        Some("dev_b".to_string()),
        true,
        false,
    );
    assert!(!paused);
    assert!(emitted.is_some());

    // 2. Default switch while playing with pause_on_device_change = true pauses and reconciles.
    engine
        .exec(|ply| {
            ply.output_manager.set_pause_on_device_change(true);
            ply.music_manager
                .active_deck_ref()
                .state
                .store(STATE_PLAYING, Ordering::Release);
        })
        .unwrap();

    let (paused, emitted) = hw.reconcile_outputs_from_watcher(
        &coord,
        Some(prev_list.clone()),
        next_list.clone(),
        Some("dev_b".to_string()),
        true,
        false,
    );
    assert!(paused);
    assert!(emitted.is_some());

    // 3. Removing a previously connected pinned device evicts it and pauses when enabled.
    let _ = hw.set_outputs(vec![RustAudioOutput {
        device_id: "dev_b".to_string(),
        source: AudioOutputSource::All as i32,
    }]);
    engine
        .exec(|ply| {
            ply.output_manager.set_pause_on_device_change(true);
            ply.music_manager
                .active_deck_ref()
                .state
                .store(STATE_PLAYING, Ordering::Release);
        })
        .unwrap();

    let unplugged_list = vec![
        mk_dev("AUTO", "Dev A", true, true),
        mk_dev("dev_a", "Dev A", true, false),
    ];
    let (paused, emitted) = hw.reconcile_outputs_from_watcher(
        &coord,
        Some(prev_list),
        unplugged_list,
        Some("dev_a".to_string()),
        false,
        false,
    );
    assert!(paused);
    assert_eq!(emitted, Some(Vec::new()));

    coord.shutdown();
    engine.shutdown();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_native_os_device_watcher_and_is_started_lifecycle() {
    use std::ffi::CString;
    use std::os::raw::c_void;
    use miniaudio_player::bridge::ffi::{
        map_device_create, map_device_destroy, map_device_is_started, map_device_start,
        map_device_stop, map_os_device_watcher_create, map_os_device_watcher_destroy,
    };

    unsafe extern "C" fn noop_cb(_user_data: *mut c_void, _event_kind: i32) {}

    // Exercise watcher create/destroy repeatedly to verify COM/CoreAudio registration stability & zero hang.
    for _ in 0..10 {
        let watcher = unsafe { map_os_device_watcher_create(Some(noop_cb), std::ptr::null_mut()) };
        #[cfg(target_os = "windows")]
        assert!(
            !watcher.is_null(),
            "Windows IMMNotificationClient watcher must register cleanly"
        );
        unsafe { map_os_device_watcher_destroy(watcher) };
    }

    assert_eq!(unsafe { map_device_is_started(std::ptr::null()) }, 0);

    let auto_id = CString::new("AUTO").unwrap();
    let mut res = -1i32;
    let ctx = unsafe {
        map_device_create(
            48000,
            2,
            512,
            auto_id.as_ptr(),
            std::ptr::null_mut(),
            &mut res,
        )
    };
    if ctx.is_null() {
        // Headless CI host without audio output backend.
        return;
    }
    assert_eq!(res, 0);
    assert_eq!(unsafe { map_device_is_started(ctx) }, 0);
    assert_eq!(unsafe { map_device_start(ctx) }, 0);
    assert_eq!(unsafe { map_device_is_started(ctx) }, 1);
    assert_eq!(unsafe { map_device_stop(ctx) }, 0);
    assert_eq!(unsafe { map_device_is_started(ctx) }, 0);
    assert_eq!(unsafe { map_device_destroy(ctx) }, 0);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_output_standby_initial_watcher_and_activity_guard() {
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};
    use miniaudio_player::api::types::{
        AudioOutputSource, RustAudioDevice, RustAudioInputConfig, RustAudioOutput,
    };
    use miniaudio_player::buffer::source::CustomSourceRegistry;
    use miniaudio_player::core::capture::DeviceCaptureNode;
    use miniaudio_player::core::control_coordinator::ControlCoordinator;
    use miniaudio_player::core::engine_actor::EngineActorHandle;
    use miniaudio_player::core::hw_supervisor::HardwareDeviceSupervisor;
    use miniaudio_player::core::input_manager::ActiveInputNode;
    use miniaudio_player::core::output_manager::{
        ActiveOutputDevice, OutputManager, OUTPUT_IDLE_STANDBY_DELAY,
    };
    use miniaudio_player::dsp::ducking::AutoDucker;

    let make_virtual_output = |source: AudioOutputSource| {
        let (producer, _consumer) = rtrb::RingBuffer::new(4096);
        ActiveOutputDevice {
            device_id: "AUTO".to_string(),
            resolved_id: "dev_a".to_string(),
            source,
            device_ctx: std::ptr::null_mut(),
            renderer_ptr: std::ptr::null_mut(),
            producer,
            buffer_capacity: 4096,
            frames_consumed: Arc::new(AtomicU64::new(0)),
            underrun_events: Arc::new(AtomicU64::new(0)),
            max_callback_frames: Arc::new(AtomicU64::new(0)),
            reroute_epoch: Arc::new(AtomicU64::new(0)),
            last_seen_consumed: 0,
            last_seen_reroute_epoch: 0,
            last_seen_underruns: 0,
            observed_burst_frames: 0,
            underrun_headroom_frames: 0,
            last_polled_at: None,
            last_consumed_at: None,
        }
    };

    let make_virtual_input = |monitor_direct: bool| {
        let (_prod, consumer) = rtrb::RingBuffer::new(1024);
        ActiveInputNode {
            device_id: "AUTO".to_string(),
            resolved_id: "mic_a".to_string(),
            config: RustAudioInputConfig {
                volume: 1.0,
                monitor_direct,
                monitor_volume: 1.0,
                ducking: None,
            },
            capture_node: Box::new(DeviceCaptureNode {
                device_ctx: std::ptr::null_mut(),
                receiver_ptr: std::ptr::null_mut(),
                is_active: Arc::new(AtomicBool::new(true)),
                sample_rate: 48000,
                channels: 1,
                buffer_capacity_samples: 1024,
                initial_period_hint_frames: 0,
                frames_produced: Arc::new(AtomicU64::new(0)),
                max_callback_frames: Arc::new(AtomicU64::new(0)),
                overrun_events: Arc::new(AtomicU64::new(0)),
                reroute_epoch: Arc::new(AtomicU64::new(0)),
            }),
            consumer,
            ducker: AutoDucker::new(48000),
            scratch_buffer: vec![0.0; 1024],
            jitter: Default::default(),
        }
    };

    // 1. Standby initialization keeps declarative outputs intact with zero open hardware handles
    //    and never reports stopped devices.
    let mut mgr = OutputManager::new(48000, 2, 512, None);
    mgr.standby_ctrl.set_auto_standby_enabled(true);
    let initial_outs = vec![
        RustAudioOutput {
            device_id: "AUTO".to_string(),
            source: AudioOutputSource::All as i32,
        },
        RustAudioOutput {
            device_id: "dev_b".to_string(),
            source: AudioOutputSource::All as i32,
        },
    ];
    mgr.set_outputs_standby_initial(initial_outs.clone());
    assert_eq!(mgr.outputs, initial_outs);
    assert!(mgr.active_devices.is_empty());
    assert!(mgr.standby_ctrl.is_in_standby());
    assert!(!mgr.has_stopped_device());

    let trigger = Arc::new((Mutex::new(false), Condvar::new()));
    let (engine, _notify_rx, hint_rx) = EngineActorHandle::spawn(
        48000,
        2,
        512,
        8,
        None,
        Some(trigger.clone()),
        false,
        AudioOutputSource::All as i32,
        Vec::new(),
    )
    .expect("spawn EngineActorHandle");
    let coord = ControlCoordinator::spawn(
        engine.clone(),
        CustomSourceRegistry::new(),
        hint_rx,
        Arc::new(|_| {}),
    );
    let hw = HardwareDeviceSupervisor::new(engine.clone(), engine.reaper().clone(), trigger.clone());

    engine
        .exec(move |ply| {
            ply.output_manager.standby_ctrl.set_auto_standby_enabled(true);
            ply.output_manager.set_outputs_standby_initial(initial_outs);
        })
        .unwrap();
    assert!(hw.is_outputs_standby());

    // 2. reconcile_outputs_from_watcher while in standby ignores default switches and evicts
    //    disappeared pinned devices without waking hardware.
    let mk_dev = |id: &str, is_default: bool, is_auto: bool| RustAudioDevice {
        id: id.to_string(),
        effective_id: if is_auto { "dev_a".to_string() } else { id.to_string() },
        name: id.to_string(),
        is_default,
        is_auto,
    };
    let prev_devs = vec![
        mk_dev("AUTO", true, true),
        mk_dev("dev_a", true, false),
        mk_dev("dev_b", false, false),
    ];
    let switched_devs = vec![
        RustAudioDevice {
            id: "AUTO".to_string(),
            effective_id: "dev_b".to_string(),
            name: "AUTO".to_string(),
            is_default: true,
            is_auto: true,
        },
        mk_dev("dev_a", false, false),
        mk_dev("dev_b", true, false),
    ];
    let (paused, emitted) = hw.reconcile_outputs_from_watcher(
        &coord,
        Some(prev_devs.clone()),
        switched_devs,
        Some("dev_b".to_string()),
        true,
        false,
    );
    assert!(!paused);
    assert!(emitted.is_none());
    assert!(hw.is_outputs_standby());
    assert_eq!(engine.exec(|ply| ply.output_manager.active_devices.len()).unwrap(), 0);

    let unplugged_devs = vec![mk_dev("AUTO", true, true), mk_dev("dev_a", true, false)];
    let (paused, emitted) = hw.reconcile_outputs_from_watcher(
        &coord,
        Some(prev_devs),
        unplugged_devs,
        Some("dev_a".to_string()),
        false,
        false,
    );
    assert!(!paused);
    let remaining = emitted.expect("expected evicted pinned device update");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].device_id, "AUTO");
    assert!(hw.is_outputs_standby());
    assert_eq!(engine.exec(|ply| ply.output_manager.active_devices.len()).unwrap(), 0);

    // 3. OutputActivityGuard prevents standby while active or after activity_epoch advances.
    let virtual_all = make_virtual_output(AudioOutputSource::All);
    engine
        .exec(move |ply| {
            ply.output_manager.standby_ctrl.in_standby.store(false, Ordering::Release);
            ply.output_manager.active_devices.push(virtual_all);
        })
        .unwrap();

    let stale_ep = engine.output_standby().activity_epoch.load(Ordering::Acquire);
    engine
        .output_standby()
        .standby_requested_epoch
        .store(stale_ep, Ordering::Release);
    engine
        .output_standby()
        .standby_requested
        .store(true, Ordering::Release);
    let guard = hw.begin_output_activity();
    hw.process_standby_requests();
    assert!(!hw.is_outputs_standby());
    assert_eq!(engine.exec(|ply| ply.output_manager.active_devices.len()).unwrap(), 1);

    // Dropping guard leaves activity_epoch bumped, so stale request must still be ignored.
    drop(guard);
    engine
        .output_standby()
        .standby_requested_epoch
        .store(stale_ep, Ordering::Release);
    engine
        .output_standby()
        .standby_requested
        .store(true, Ordering::Release);
    hw.process_standby_requests();
    assert!(!hw.is_outputs_standby());
    assert_eq!(engine.exec(|ply| ply.output_manager.active_devices.len()).unwrap(), 1);

    // 4. After silence persists past OUTPUT_IDLE_STANDBY_DELAY, map-engine-clock requests
    //    standby and process_standby_requests releases active devices cleanly.
    let deadline = Instant::now() + OUTPUT_IDLE_STANDBY_DELAY + Duration::from_millis(600);
    while Instant::now() < deadline {
        if engine.output_standby().standby_requested.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        engine.output_standby().standby_requested.load(Ordering::Acquire),
        "expected map-engine-clock to request standby after idle delay"
    );
    hw.process_standby_requests();
    assert!(hw.is_outputs_standby());
    assert_eq!(engine.exec(|ply| ply.output_manager.active_devices.len()).unwrap(), 0);

    // 5. VoiceOnly output or monitor_direct input keeps output audio active (blocks standby).
    engine
        .exec(move |ply| {
            ply.output_manager.standby_ctrl.in_standby.store(false, Ordering::Release);
            ply.output_manager.outputs = vec![RustAudioOutput {
                device_id: "AUTO".to_string(),
                source: AudioOutputSource::VoiceOnly as i32,
            }];
            ply.output_manager
                .active_devices
                .push(make_virtual_output(AudioOutputSource::VoiceOnly));
            ply.input_manager.active_inputs.push(make_virtual_input(false));
            assert!(ply.has_live_input_to_output_routing());
            assert!(ply.is_output_audio_active());
        })
        .unwrap();

    let ep = engine.output_standby().activity_epoch.load(Ordering::Acquire);
    engine
        .output_standby()
        .standby_requested_epoch
        .store(ep, Ordering::Release);
    engine
        .output_standby()
        .standby_requested
        .store(true, Ordering::Release);
    hw.process_standby_requests();
    assert!(!hw.is_outputs_standby());
    assert_eq!(engine.exec(|ply| ply.output_manager.active_devices.len()).unwrap(), 1);

    // Switch output back to All while input uses monitor_direct=true -> still active!
    engine
        .exec(move |ply| {
            ply.output_manager.outputs = vec![RustAudioOutput {
                device_id: "AUTO".to_string(),
                source: AudioOutputSource::All as i32,
            }];
            ply.input_manager.active_inputs[0].config.monitor_direct = true;
            assert!(ply.has_live_input_to_output_routing());
            assert!(ply.is_output_audio_active());

            // Disable monitor_direct -> now eligible for standby again.
            ply.input_manager.active_inputs[0].config.monitor_direct = false;
            assert!(!ply.has_live_input_to_output_routing());
            assert!(!ply.is_output_audio_active());
        })
        .unwrap();

    coord.shutdown();
    engine.shutdown();
}

#[test]
fn test_capture_jitter_android_linux_output_burst_web_and_drift() {
    use std::f32::consts::TAU;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use miniaudio_player::api::types::RustAudioInputConfig;
    use miniaudio_player::core::capture::DeviceCaptureNode;
    use miniaudio_player::core::input_manager::{
        adaptive_capture_window_frames, ActiveInputNode, CaptureJitterState, InputManager,
    };
    use miniaudio_player::dsp::ducking::AutoDucker;

    let make_live_node = |sr: u32, ch: usize, initial_hint: usize| {
        let cap_samples = (sr as usize * ch * 2).max(65536);
        let (prod, cons) = rtrb::RingBuffer::new(cap_samples);
        let frames_produced = Arc::new(AtomicU64::new(0));
        let max_callback_frames = Arc::new(AtomicU64::new(0));
        let overrun_events = Arc::new(AtomicU64::new(0));
        let reroute_epoch = Arc::new(AtomicU64::new(0));
        let node = ActiveInputNode {
            device_id: "AUTO".to_string(),
            resolved_id: "live_mic".to_string(),
            config: RustAudioInputConfig {
                volume: 1.0,
                monitor_direct: false,
                monitor_volume: 1.0,
                ducking: None,
            },
            capture_node: Box::new(DeviceCaptureNode {
                device_ctx: std::ptr::null_mut(),
                receiver_ptr: std::ptr::null_mut(),
                is_active: Arc::new(AtomicBool::new(true)),
                sample_rate: sr,
                channels: ch as u32,
                buffer_capacity_samples: cap_samples,
                initial_period_hint_frames: initial_hint,
                frames_produced: frames_produced.clone(),
                max_callback_frames: max_callback_frames.clone(),
                overrun_events: overrun_events.clone(),
                reroute_epoch: reroute_epoch.clone(),
            }),
            consumer: cons,
            ducker: AutoDucker::new(sr),
            scratch_buffer: vec![0.0; 8192],
            jitter: CaptureJitterState::for_live_capture(initial_hint),
        };
        (node, prod, frames_produced, max_callback_frames, overrun_events)
    };

    let push_sine_burst = |prod: &mut rtrb::Producer<f32>,
                           produced: &AtomicU64,
                           max_cb: &AtomicU64,
                           phase: &mut usize,
                           frames: usize,
                           sr: f32,
                           freq_hz: f32| {
        for _ in 0..frames {
            let s = 0.5 * (TAU * freq_hz * (*phase as f32) / sr).sin();
            *phase = phase.wrapping_add(1);
            let _ = prod.push(s);
        }
        produced.fetch_add(frames as u64, Ordering::Relaxed);
        max_cb.fetch_max(frames as u64, Ordering::Relaxed);
    };

    // 1. Android AAudio large capture bursts (3536 frames / ~73.7 ms) with 512-frame engine chunks.
    {
        let sr = 48_000u32;
        let chunk = 512usize;
        let mut mgr = InputManager::new(sr, 2);
        let (node, mut prod, produced, max_cb, _) = make_live_node(sr, 1, 1768);
        mgr.active_inputs.push(node);

        let mut music = vec![0.0f32; chunk * 2];
        let mut voice = vec![0.0f32; chunk * 2];
        let mut phase = 0usize;
        let mut produced_debt = 0usize;
        let mut active_seen = false;
        let mut zero_ticks_after_prime = 0usize;

        let total_frames = sr as usize * 2;
        let mut rendered = 0usize;
        while rendered < total_frames {
            produced_debt += chunk;
            while produced_debt >= 3536 {
                push_sine_burst(&mut prod, &produced, &max_cb, &mut phase, 3536, sr as f32, 300.0);
                produced_debt -= 3536;
            }
            mgr.process(&mut music, &mut voice);
            let energy: f32 = voice.iter().map(|s| s.abs()).sum();
            if energy > 1.0 {
                active_seen = true;
            } else if active_seen {
                zero_ticks_after_prime += 1;
            }
            rendered += chunk;
        }
        let j = &mgr.active_inputs[0].jitter;
        assert!(active_seen, "AAudio burst capture must emit voice after priming");
        assert_eq!(zero_ticks_after_prime, 0, "AAudio burst capture must have zero silent dropout ticks");
        assert_eq!(j.underrun_events, 0, "AAudio burst capture must have 0 underruns after priming");
        assert_eq!(j.trim_events, 0, "AAudio burst capture must have 0 trims under steady bursts");
    }

    // 2. Linux USB/BT bursty capture (2048 frames +/- scheduling jitter) with PipeWire 1024 quantum.
    {
        let sr = 48_000u32;
        let chunk = 512usize;
        let mut mgr = InputManager::new(sr, 2);
        let (node, mut prod, produced, max_cb, _) = make_live_node(sr, 1, 1024);
        mgr.active_inputs.push(node);

        let mut music = vec![0.0f32; chunk * 2];
        let mut voice = vec![0.0f32; chunk * 2];
        let mut phase = 0usize;
        let mut produced_debt = 0usize;
        let burst_pattern = [2048usize, 1024, 2560, 1536, 2048, 2048];
        let mut pattern_idx = 0usize;
        let mut active_seen = false;
        let mut zero_ticks_after_prime = 0usize;

        for _ in 0..200 {
            produced_debt += chunk;
            let next_burst = burst_pattern[pattern_idx % burst_pattern.len()];
            if produced_debt >= next_burst {
                push_sine_burst(
                    &mut prod,
                    &produced,
                    &max_cb,
                    &mut phase,
                    next_burst,
                    sr as f32,
                    260.0,
                );
                produced_debt -= next_burst;
                pattern_idx += 1;
            }
            mgr.process(&mut music, &mut voice);
            let energy: f32 = voice.iter().map(|s| s.abs()).sum();
            if energy > 1.0 {
                active_seen = true;
            } else if active_seen {
                zero_ticks_after_prime += 1;
            }
        }
        let j = &mgr.active_inputs[0].jitter;
        assert!(active_seen, "USB/BT jitter capture must emit voice after priming");
        assert_eq!(zero_ticks_after_prime, 0, "USB/BT jitter capture must have zero silent dropout ticks");
        assert_eq!(j.underrun_events, 0, "USB/BT jitter capture must have 0 underruns");
        assert_eq!(j.trim_events, 0, "USB/BT jitter capture must have 0 trims");
    }

    // 3. Output-paced refill bursts (7 x 512 = 3584 frames pulled back-to-back every ~75 ms) with 480-frame mic.
    {
        let sr = 48_000u32;
        let chunk = 512usize;
        let mut mgr = InputManager::new(sr, 2);
        mgr.set_output_burst_hint_frames(3536);
        let (node, mut prod, produced, max_cb, _) = make_live_node(sr, 1, 480);
        mgr.active_inputs.push(node);

        let mut music = vec![0.0f32; chunk * 2];
        let mut voice = vec![0.0f32; chunk * 2];
        let mut phase = 0usize;
        let mut mic_debt = 0usize;
        let mut active_seen = false;
        let mut zero_ticks_after_prime = 0usize;

        for _ in 0..30 {
            mic_debt += 7 * chunk;
            while mic_debt >= 480 {
                push_sine_burst(&mut prod, &produced, &max_cb, &mut phase, 480, sr as f32, 330.0);
                mic_debt -= 480;
            }
            for _ in 0..7 {
                mgr.process(&mut music, &mut voice);
                let energy: f32 = voice.iter().map(|s| s.abs()).sum();
                if energy > 1.0 {
                    active_seen = true;
                } else if active_seen {
                    zero_ticks_after_prime += 1;
                }
            }
        }
        let j = &mgr.active_inputs[0].jitter;
        assert!(active_seen, "Output-paced refill burst capture must emit voice after priming");
        assert_eq!(zero_ticks_after_prime, 0, "Output-paced burst capture must have zero silent gaps");
        assert_eq!(j.underrun_events, 0, "Output-paced burst capture must have 0 underruns");
        assert_eq!(j.trim_events, 0, "Output-paced burst capture must have 0 trims");
    }

    // 4. Web ScriptProcessorNode (1024-frame capture callbacks with 256-frame engine chunks).
    {
        let sr = 48_000u32;
        let chunk = 256usize;
        let mut mgr = InputManager::new(sr, 2);
        mgr.set_output_burst_hint_frames(1024);
        let (node, mut prod, produced, max_cb, _) = make_live_node(sr, 1, 0);
        mgr.active_inputs.push(node);

        let mut music = vec![0.0f32; chunk * 2];
        let mut voice = vec![0.0f32; chunk * 2];
        let mut phase = 0usize;
        let mut active_seen = false;
        let mut zero_ticks_after_prime = 0usize;

        for tick in 0..240usize {
            if tick % 4 == 0 {
                push_sine_burst(&mut prod, &produced, &max_cb, &mut phase, 1024, sr as f32, 440.0);
            }
            mgr.process(&mut music, &mut voice);
            let energy: f32 = voice.iter().map(|s| s.abs()).sum();
            if energy > 1.0 {
                active_seen = true;
            } else if active_seen {
                zero_ticks_after_prime += 1;
            }
        }
        let j = &mgr.active_inputs[0].jitter;
        assert!(active_seen, "Web ScriptProcessorNode capture must emit voice after priming");
        assert_eq!(zero_ticks_after_prime, 0, "Web ScriptProcessorNode capture must have zero silent gaps");
        assert_eq!(j.underrun_events, 0, "Web ScriptProcessorNode capture must have 0 underruns");
        assert_eq!(j.trim_events, 0, "Web ScriptProcessorNode capture must have 0 trims");
    }

    // 5. Clock drift (+500 ppm fast mic): bounded latency, click-free crossfade trims, 0 post-trim underruns.
    {
        let sr = 48_000u32;
        let chunk = 512usize;
        let mut mgr = InputManager::new(sr, 2);
        let (node, mut prod, produced, max_cb, _) = make_live_node(sr, 1, 1024);
        mgr.active_inputs.push(node);

        let mut music = vec![0.0f32; chunk * 2];
        let mut voice = vec![0.0f32; chunk * 2];
        let mut phase = 0usize;
        let mut drift_acc = 0.0f64;
        let mut prev_sample = 0.0f32;
        let mut active_seen = false;
        let mut max_step = 0.0f32;
        let (target_cushion, max_jitter) =
            adaptive_capture_window_frames(sr, chunk, 1024, 0, 0, sr as usize * 2);

        for _ in 0..11_000 {
            drift_acc += chunk as f64 * 0.0005; // +500 ppm fast capture ADC
            let extra = drift_acc.floor() as usize;
            drift_acc -= extra as f64;
            push_sine_burst(
                &mut prod,
                &produced,
                &max_cb,
                &mut phase,
                chunk + extra,
                sr as f32,
                220.0,
            );
            mgr.process(&mut music, &mut voice);
            let energy: f32 = voice.iter().map(|s| s.abs()).sum();
            if energy > 1.0 {
                let first_block = !active_seen;
                active_seen = true;
                for f in 0..chunk {
                    let s = voice[f * 2];
                    if !first_block || f > 0 {
                        let step = (s - prev_sample).abs();
                        if step > max_step {
                            max_step = step;
                        }
                    }
                    prev_sample = s;
                }
            }
        }
        let j = &mgr.active_inputs[0].jitter;
        let rem_frames = mgr.active_inputs[0].consumer.slots();
        assert!(active_seen);
        assert!(j.trim_events >= 1, "Expected +500 ppm drift test to trigger at least one trim");
        assert_eq!(j.underrun_events, 0, "Trim must keep cushion and never provoke underruns");
        assert!(
            rem_frames >= target_cushion / 2 && rem_frames <= max_jitter + chunk,
            "Ring latency must remain bounded after drift trim (rem={}, target={}, max={})",
            rem_frames,
            target_cushion,
            max_jitter
        );
        assert!(
            max_step < 0.08,
            "Drift trim crossfade must avoid sharp step clicks (max_step={})",
            max_step
        );
    }
}

#[test]
fn test_capture_receiver_frame_alignment_and_reroute_reset() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use miniaudio_player::bridge::ffi::PcmCaptureHeader;
    use miniaudio_player::core::capture::{
        capture_receiver_capture_trampoline, capture_receiver_notif_trampoline, CaptureReceiver,
    };

    let (prod, cons) = rtrb::RingBuffer::new(10); // 5 stereo frames capacity
    let is_active = Arc::new(AtomicBool::new(true));
    let frames_produced = Arc::new(AtomicU64::new(0));
    let max_callback_frames = Arc::new(AtomicU64::new(0));
    let overrun_events = Arc::new(AtomicU64::new(0));
    let reroute_epoch = Arc::new(AtomicU64::new(0));

    let mut receiver = CaptureReceiver {
        header: PcmCaptureHeader {
            capture_fn: capture_receiver_capture_trampoline,
            notif_fn: capture_receiver_notif_trampoline,
        },
        producer: prod,
        is_active,
        channels: 2,
        device_trigger: None,
        frames_produced: frames_produced.clone(),
        max_callback_frames: max_callback_frames.clone(),
        overrun_events: overrun_events.clone(),
        reroute_epoch: reroute_epoch.clone(),
    };

    // Push 3 samples into ring? No, push 1 stereo frame first, then overflow with 6 stereo frames.
    // Even better: push an odd-sized slice (7 samples = 3 stereo frames + 1 stray sample).
    let odd_input = [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.99];
    receiver.on_captured_pcm(&odd_input);
    assert_eq!(cons.slots(), 6, "Odd input must stay stereo frame-aligned");
    assert_eq!(frames_produced.load(Ordering::Relaxed), 3);
    assert_eq!(max_callback_frames.load(Ordering::Relaxed), 3);
    assert_eq!(overrun_events.load(Ordering::Relaxed), 0);

    // Next write overflows remaining 4 samples (2 stereo frames) out of 4 incoming frames.
    let overflow_input = [0.1f32; 8];
    receiver.on_captured_pcm(&overflow_input);
    assert_eq!(cons.slots(), 10);
    assert_eq!(cons.slots() % 2, 0);
    assert_eq!(frames_produced.load(Ordering::Relaxed), 7);
    assert_eq!(max_callback_frames.load(Ordering::Relaxed), 4);
    assert_eq!(overrun_events.load(Ordering::Relaxed), 2);

    // Hardware reroute notification (notif == 2) resets max_callback_frames and bumps reroute_epoch.
    unsafe {
        capture_receiver_notif_trampoline((&mut receiver as *mut CaptureReceiver).cast(), 2);
    }
    assert_eq!(max_callback_frames.load(Ordering::Relaxed), 0);
    assert_eq!(reroute_epoch.load(Ordering::Relaxed), 1);
}

#[test]
fn test_voice_only_capture_does_not_wake_idle_all_output_standby() {
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::Arc;
    use miniaudio_player::api::types::{AudioOutputSource, RustAudioInputConfig, RustAudioOutput};
    use miniaudio_player::core::capture::DeviceCaptureNode;
    use miniaudio_player::core::input_manager::ActiveInputNode;
    use miniaudio_player::core::miniaudio_player::MiniaudioPlayer;
    use miniaudio_player::dsp::ducking::AutoDucker;

    let sr = 48_000u32;
    let mut player = MiniaudioPlayer::new(sr, 2, 512, 16, None, None).unwrap();
    let (mut prod, cons) = rtrb::RingBuffer::new(4096);
    for _ in 0..1024 {
        let _ = prod.push(0.5f32);
    }
    player.input_manager.active_inputs.push(ActiveInputNode {
        device_id: "AUTO".to_string(),
        resolved_id: "mic".to_string(),
        config: RustAudioInputConfig {
            volume: 1.0,
            monitor_direct: false,
            monitor_volume: 1.0,
            ducking: None,
        },
        capture_node: Box::new(DeviceCaptureNode {
            device_ctx: std::ptr::null_mut(),
            receiver_ptr: std::ptr::null_mut(),
            is_active: Arc::new(AtomicBool::new(true)),
            sample_rate: sr,
            channels: 1,
            buffer_capacity_samples: 4096,
            initial_period_hint_frames: 0,
            frames_produced: Arc::new(AtomicU64::new(0)),
            max_callback_frames: Arc::new(AtomicU64::new(0)),
            overrun_events: Arc::new(AtomicU64::new(0)),
            reroute_epoch: Arc::new(AtomicU64::new(0)),
        }),
        consumer: cons,
        ducker: AutoDucker::new(sr),
        scratch_buffer: vec![0.0; 1024],
        jitter: Default::default(),
    });

    // Output routes All only, monitor_direct=false -> voice activity must NOT mark output active.
    player.output_manager.outputs = vec![RustAudioOutput {
        device_id: "AUTO".to_string(),
        source: AudioOutputSource::All as i32,
    }];
    player.render_pcm(512);
    assert!(
        !player.last_render_had_signal,
        "Unrouted VoiceOnly capture must not trigger last_render_had_signal on All-only output"
    );
    assert!(!player.is_output_audio_active());

    // Output routes VoiceOnly -> keeps output active.
    player.output_manager.outputs = vec![RustAudioOutput {
        device_id: "AUTO".to_string(),
        source: AudioOutputSource::VoiceOnly as i32,
    }];
    player.render_pcm(512);
    assert!(player.last_render_had_signal);
    assert!(player.is_output_audio_active());
}





