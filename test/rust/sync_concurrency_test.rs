//! Strict Concurrency & Lock-Free Synchronization Test Suite.
//!
//! Validates:
//! - Wait-free SPSC `AudioRingBuffer` under simultaneous barrier-synchronized contention.
//! - `CachePaddedSeqlock` tear-free concurrent writes and multi-threaded reads.
//! - `TelemetryDispatcher` concurrent multi-producer event dispatch and ring arena polling.
//! - `CaptureReceiver` lock-free real-time PCM frame transfer.
//! - `StreamSession` concurrent producer feeding and consumer reading.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use miniaudio_player::bridge::ffi::PcmCaptureHeader;
use miniaudio_player::buffer::{BufferError, StreamSession};
use miniaudio_player::core::capture::{
    capture_receiver_capture_trampoline, capture_receiver_notif_trampoline, CaptureReceiver,
};
use miniaudio_player::sync::{
    AudioRingBuffer, CachePaddedSeqlock, TelemetryDispatcher, TelemetryEvent,
};

#[test]
fn test_ring_buffer_spsc_transfer() {
    let (mut producer, mut consumer) = AudioRingBuffer::create(1024);
    assert_eq!(consumer.samples_available(), 0);
    assert!(consumer.is_empty());

    let input_data: Vec<f32> = (0..500).map(|i| i as f32).collect();
    let written = producer.write_chunk(&input_data);
    assert_eq!(written, 500);
    assert_eq!(consumer.samples_available(), 500);
    assert!(!consumer.is_empty());

    let mut output_data = vec![0.0f32; 500];
    let read = consumer.read_chunk(&mut output_data);
    assert_eq!(read, 500);
    assert_eq!(output_data, input_data);
    assert_eq!(consumer.samples_available(), 0);
}

#[test]
fn test_ring_buffer_barrier_synchronized_concurrent_threads() {
    let (mut producer, mut consumer) = AudioRingBuffer::create(2048);
    let total_samples = 100_000usize;
    let barrier = Arc::new(Barrier::new(2));

    let b_prod = Arc::clone(&barrier);
    let h_producer = thread::spawn(move || {
        b_prod.wait();
        let mut count = 0;
        let mut buffer = [0.0f32; 128];
        while count < total_samples {
            let to_write = (total_samples - count).min(128);
            for (i, item) in buffer.iter_mut().enumerate().take(to_write) {
                *item = (count + i) as f32;
            }
            let written = producer.write_chunk(&buffer[..to_write]);
            count += written;
            if written == 0 {
                thread::yield_now();
            }
        }
    });

    let b_cons = Arc::clone(&barrier);
    let h_consumer = thread::spawn(move || {
        b_cons.wait();
        let mut count = 0;
        let mut buffer = [0.0f32; 128];
        while count < total_samples {
            let read = consumer.read_chunk(&mut buffer);
            for (i, &val) in buffer.iter().enumerate().take(read) {
                assert_eq!(val, (count + i) as f32, "Sample corruption at index {}", count + i);
            }
            count += read;
            if read == 0 {
                thread::yield_now();
            }
        }
    });

    h_producer.join().unwrap();
    h_consumer.join().unwrap();
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct PlayerTelemetrySnapshot {
    pub seq_id: u64,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub checksum: u64,
}

#[test]
fn test_seqlock_tear_free_multi_reader_concurrency() {
    let seqlock = Arc::new(CachePaddedSeqlock::new(PlayerTelemetrySnapshot {
        seq_id: 0,
        position_ms: 0,
        duration_ms: 100_000,
        checksum: 100_000,
    }));

    let stop = Arc::new(AtomicBool::new(false));
    let reader_threads = 4;
    let barrier = Arc::new(Barrier::new(reader_threads + 1));

    let seqlock_w = Arc::clone(&seqlock);
    let stop_w = Arc::clone(&stop);
    let b_writer = Arc::clone(&barrier);
    let writer = thread::spawn(move || {
        b_writer.wait();
        let mut seq = 1u64;
        while !stop_w.load(Ordering::Relaxed) {
            let pos = seq * 10;
            let dur = 100_000;
            let chk = seq ^ pos ^ dur;
            seqlock_w.write(|t| {
                t.seq_id = seq;
                t.position_ms = pos;
                t.duration_ms = dur;
                t.checksum = chk;
            });
            seq += 1;
        }
    });

    let mut readers = Vec::with_capacity(reader_threads);
    for _ in 0..reader_threads {
        let seqlock_r = Arc::clone(&seqlock);
        let b_reader = Arc::clone(&barrier);
        readers.push(thread::spawn(move || {
            b_reader.wait();
            for _ in 0..25_000 {
                let snap = seqlock_r.read();
                assert_eq!(snap.duration_ms, 100_000);
                if snap.seq_id > 0 {
                    assert_eq!(snap.position_ms, snap.seq_id * 10);
                    assert_eq!(
                        snap.checksum,
                        snap.seq_id ^ snap.position_ms ^ snap.duration_ms,
                        "Torn read detected in CachePaddedSeqlock!"
                    );
                }
            }
        }));
    }

    for r in readers {
        r.join().unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
}

#[test]
fn test_telemetry_dispatcher_concurrent_multi_producer() {
    static CALL_COUNT: AtomicUsize = AtomicUsize::new(0);

    CALL_COUNT.store(0, Ordering::SeqCst);
    let dispatcher = Arc::new(TelemetryDispatcher::new());
    dispatcher.set_typed_callback(Some(Box::new(|_ev| {
        CALL_COUNT.fetch_add(1, Ordering::SeqCst);
    })));

    let num_producers = 4;
    let events_per_producer = 50;
    let expected_total = num_producers * events_per_producer;
    let barrier = Arc::new(Barrier::new(num_producers));
    let mut handles = Vec::new();

    for p in 0..num_producers {
        let disp = Arc::clone(&dispatcher);
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            for i in 0..events_per_producer {
                disp.post(TelemetryEvent::Duration(((p * 100 + i) * 10) as i64));
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    for _ in 0..40 {
        if CALL_COUNT.load(Ordering::SeqCst) >= expected_total {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }

    assert_eq!(CALL_COUNT.load(Ordering::SeqCst), expected_total);
}

#[test]
fn test_capture_receiver_transfers_frames_lock_free() {
    let (producer, mut consumer) = rtrb::RingBuffer::new(1024);
    let is_active = Arc::new(AtomicBool::new(true));

    let mut receiver = CaptureReceiver {
        header: PcmCaptureHeader {
            capture_fn: capture_receiver_capture_trampoline,
            notif_fn: capture_receiver_notif_trampoline,
        },
        producer,
        is_active,
        channels: 1,
        device_trigger: None,
        frames_produced: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        max_callback_frames: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        overrun_events: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        reroute_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    };

    let input_samples = [0.1f32, 0.2f32, 0.3f32, 0.4f32];
    receiver.on_captured_pcm(&input_samples);

    assert_eq!(consumer.slots(), 4);
    let mut read_buf = [0.0f32; 4];
    if let Ok(chunk) = consumer.read_chunk(4) {
        let (s1, s2) = chunk.as_slices();
        read_buf[..s1.len()].copy_from_slice(s1);
        if !s2.is_empty() {
            read_buf[s1.len()..].copy_from_slice(s2);
        }
        chunk.commit_all();
    }

    assert_eq!(read_buf, input_samples);
}

#[test]
fn test_stream_session_concurrent_feed_and_read() {
    let total_bytes = 64 * 1024usize;
    let buffer = StreamSession::new(4096, Some(total_bytes as u64), false);
    buffer.set_audio_start(0);
    let barrier = Arc::new(Barrier::new(2));

    let buf_writer = buffer.clone();
    let b_writer = Arc::clone(&barrier);
    let writer = thread::spawn(move || {
        b_writer.wait();
        let mut written = 0usize;
        let mut chunk = [0u8; 256];
        while written < total_bytes {
            let n = (total_bytes - written).min(chunk.len());
            for (i, b) in chunk.iter_mut().enumerate().take(n) {
                *b = ((written + i) & 0xFF) as u8;
            }
            match buf_writer.feed_chunk(&chunk[..n]) {
                Ok(fed) => written += fed,
                Err(BufferError::Busy) => thread::yield_now(),
                Err(e) => panic!("Unexpected feed error: {:?}", e),
            }
        }
        buf_writer.mark_eof();
    });

    let buf_reader = buffer.clone();
    let b_reader = Arc::clone(&barrier);
    let reader = thread::spawn(move || {
        b_reader.wait();
        let mut cursor = 0usize;
        let mut out = [0u8; 192];
        while cursor < total_bytes {
            match buf_reader.read_at(cursor as u64, &mut out) {
                Ok(0) => break,
                Ok(n) => {
                    for (i, &b) in out.iter().enumerate().take(n) {
                        assert_eq!(
                            b,
                            ((cursor + i) & 0xFF) as u8,
                            "Byte mismatch at offset {}",
                            cursor + i
                        );
                    }
                    cursor += n;
                    buf_reader.advance_read_cursor(cursor as u64);
                }
                Err(BufferError::WouldBlock) => thread::yield_now(),
                Err(e) => panic!("Unexpected read error: {:?}", e),
            }
        }
        assert_eq!(cursor, total_bytes);
    });

    writer.join().unwrap();
    reader.join().unwrap();
}

#[test]
fn test_wasm_net_protocol_ring_math_control_block_and_header_wire() {
    use miniaudio_player::net::wasm_ureq_protocol::*;

    assert_eq!(ring_available(0, 0), 0);
    assert_eq!(ring_available(1024, 0), 1024);

    let near_end = RING_MOD - 512;
    let wrapped_w = advance_ring_pos(near_end, 1536);
    assert_eq!(wrapped_w, 1024);
    assert_eq!(ring_available(wrapped_w, near_end), 1536);

    let full_w = advance_ring_pos(1234, RING_CAP);
    assert_eq!(ring_available(full_w, 1234), RING_CAP);

    let shared = WasmStreamShared::new(7);
    assert_eq!(shared.id, 7);
    assert_ne!(shared.ctrl_ptr(), 0);
    assert_ne!(shared.ring_ptr(), 0);
    assert_ne!(shared.hdr_ptr(), 0);
    assert_eq!(shared.ctrl[CTRL_STATE].load(Ordering::Relaxed), STATE_CONNECTING);
    assert_eq!(shared.ctrl[CTRL_STATUS].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_WRITE_POS].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_READ_POS].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_WAKE_RUST].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_WAKE_JS].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_ABORTED].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_HDR_LEN].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_JS_EXITED].load(Ordering::Relaxed), 0);
    assert_eq!(shared.ctrl[CTRL_JS_WAIT_FALLBACK].load(Ordering::Relaxed), 0);
    assert_ne!(STATE_HEADERS_READY, STATE_EOF);
    assert_ne!(STATE_EOF, STATE_ERROR);

    let wire = b"Content-Type\0audio/mpeg\nICY-MetaInt\0 16000 \n\nbadline\n\0emptykey\n";
    let headers = decode_header_wire_bytes(wire);
    assert_eq!(
        headers,
        vec![
            ("content-type".to_string(), "audio/mpeg".to_string()),
            ("icy-metaint".to_string(), "16000".to_string()),
        ]
    );
}

#[test]
fn test_dart_resolve_registry_success_cancellation_and_bounded_fd_slice() {
    use miniaudio_player::api::types::RustResolvedSource;
    use miniaudio_player::buffer::{
        DartResolveRegistry, FileByteSource, ResolvedCoreSource,
    };
    use std::io::{Read, Seek, SeekFrom};
    use std::sync::{Arc, Mutex};
    use std::thread;

    let issued_reqs = Arc::new(Mutex::new(Vec::new()));
    let issued_clone = issued_reqs.clone();
    let registry = Arc::new(DartResolveRegistry::new(Arc::new(move |req| {
        issued_clone.lock().unwrap().push(req);
    })));

    // 1. Happy-path async response wakes waiter cleanly.
    let reg_worker = registry.clone();
    let jh = thread::spawn(move || {
        reg_worker.resolve("asset://assets/music/#song.opus", None, None)
    });
    let req_id = loop {
        if let Some(req) = issued_reqs.lock().unwrap().pop() {
            assert_eq!(req.source, "asset://assets/music/#song.opus");
            break req.request_id;
        }
        thread::yield_now();
    };
    assert!(registry.resolve_request(
        req_id,
        RustResolvedSource::Bytes {
            data: vec![1, 2, 3, 4],
            hint_ext: Some("opus".to_string()),
        },
    ));
    match jh.join().unwrap().unwrap() {
        ResolvedCoreSource::Bytes { data, hint_ext } => {
            assert_eq!(data, vec![1, 2, 3, 4]);
            assert_eq!(hint_ext.as_deref(), Some("opus"));
        }
        other => panic!("Unexpected resolved variant: {:?}", other),
    }

    // 2. Bounded FileByteSource slicing prevents out-of-range reads (APK resource offsets).
    let tmp = std::env::temp_dir().join(format!("map_fd_slice_test_{}.bin", std::process::id()));
    let mut blob = Vec::new();
    blob.extend_from_slice(b"PREFIX_GARBAGE_0000");
    let slice_offset = blob.len() as u64;
    let payload = b"SLICE_PAYLOAD_DATA";
    blob.extend_from_slice(payload);
    blob.extend_from_slice(b"SUFFIX_NEXT_ZIP_ENTRY");
    std::fs::write(&tmp, &blob).unwrap();

    let file = std::fs::File::open(&tmp).unwrap();
    let mut sliced = FileByteSource::from_file_slice_with_len(
        file,
        slice_offset,
        payload.len() as u64,
    )
    .unwrap();
    let mut read_back = Vec::new();
    sliced.read_to_end(&mut read_back).unwrap();
    assert_eq!(read_back.as_slice(), payload);
    assert_eq!(sliced.seek(SeekFrom::End(-4)).unwrap(), (payload.len() - 4) as u64);
    let mut tail = [0u8; 16];
    let n = sliced.read(&mut tail).unwrap();
    assert_eq!(&tail[..n], b"DATA");

    // 3. Unix: cancelling a pending resolve before Dart replies with `Fd` must close the late FD.
    #[cfg(unix)]
    {
        use miniaudio_player::core::dual_source::MAP_ERROR_ABORTED;
        use miniaudio_player::sync::CancelToken;
        use std::os::unix::io::IntoRawFd;
        let cancel = CancelToken::new();
        let reg_cancel = registry.clone();
        let cancel_clone = cancel.clone();
        let wait_handle = thread::spawn(move || {
            reg_cancel.resolve("content://media/external/audio/media/999", None, Some(&cancel_clone))
        });

        let late_req_id = loop {
            if let Some(req) = issued_reqs.lock().unwrap().pop() {
                break req.request_id;
            }
            thread::yield_now();
        };
        cancel.cancel();
        let err = wait_handle.join().unwrap().unwrap_err();
        assert_eq!(err.code, MAP_ERROR_ABORTED);

        let fd = std::fs::File::open(&tmp).unwrap().into_raw_fd();
        // Delivering a late FD after request cancellation returns false and closes `fd` via RAII.
        let delivered = registry.resolve_request(
            late_req_id,
            RustResolvedSource::Fd {
                fd,
                offset: 0,
                length: None,
                hint_ext: None,
            },
        );
        assert!(!delivered);

        #[cfg(target_os = "linux")]
        assert!(
            !std::path::Path::new(&format!("/proc/self/fd/{}", fd)).exists(),
            "Detached late FD {} leaked after cancelled resolve_request!",
            fd
        );
    }

    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn test_open_memory_owned_with_hint_decodes_seeks_and_releases_cleanly() {
    use miniaudio_player::core::dual_source::StreamingDeck;

    let path = common::FixtureResolver::resolve("03_Before_The_Dawn_cbr_noxing.mp3");
    let owned_bytes =
        std::fs::read(&path).expect("03_Before_The_Dawn_cbr_noxing.mp3 fixture must exist");
    assert!(!owned_bytes.is_empty());

    let mut deck = StreamingDeck::new_analysis_deck(44100, 2).expect("analysis deck");
    let res = deck.open_memory_owned_with_hint(owned_bytes, Some("mp3"));
    assert_eq!(res, 0, "open_memory_owned_with_hint should open owned bytes");

    let mut pcm = Vec::new();
    let has_audio = deck
        .decode_next_analysis_frame(&mut pcm)
        .expect("decode_next_analysis_frame should succeed");
    assert!(has_audio && !pcm.is_empty());

    let _ = deck.stop();
    drop(deck);
}

#[test]
fn test_wasm_capture_ring_wraparound_generation_and_resampler() {
    use miniaudio_player::bridge::ffi::wasm_audio_protocol::*;
    use std::sync::atomic::Ordering;

    let slot = WasmWebCaptureSlot::new_boxed(48000);
    slot.reset_for_generation(1, 48000);

    // Inactive writes must be ignored
    slot.push_mono(1, &[0.25, -0.25]);
    let mut popped = Vec::new();
    slot.pop_mono_all(&mut popped);
    assert!(popped.is_empty());

    // Generation mismatch writes must be ignored even when active
    slot.ctrl.active.store(1, Ordering::Release);
    slot.push_mono(999, &[0.5, -0.5]);
    slot.pop_mono_all(&mut popped);
    assert!(popped.is_empty());

    // Push & pop 24,576 samples (> 16,384 wraparound) in 128-frame Web Audio quanta
    let mut seq = 0usize;
    let total_samples = WEB_CAPTURE_CAP_SAMPLES + 8192;
    let mut received = Vec::with_capacity(total_samples);
    while received.len() < total_samples {
        let quantum: Vec<f32> = (0..128)
            .map(|k| (((seq + k) % 1000) as f32) * 0.001 - 0.5)
            .collect();
        seq += 128;
        slot.push_mono(1, &quantum);
        slot.pop_mono_all(&mut popped);
        received.extend_from_slice(&popped);
    }
    assert_eq!(received.len(), total_samples);
    assert_eq!(slot.ctrl.overruns.load(Ordering::Relaxed), 0);
    for (idx, &val) in received.iter().enumerate() {
        let expected = ((idx % 1000) as f32) * 0.001 - 0.5;
        assert!((val - expected).abs() < 1e-6, "sample mismatch at {}", idx);
    }

    // Overrun counter increments when filling beyond ring capacity without consumer
    let full_chunk = vec![0.1f32; WEB_CAPTURE_CAP_SAMPLES];
    slot.push_mono(1, &full_chunk);
    slot.push_mono(1, &[0.2f32; 64]);
    assert_eq!(slot.ctrl.overruns.load(Ordering::Relaxed), 1);

    // Verify 48000 -> 44100 Hz linear mono resampling preserves 440 Hz tone energy
    let mut mono_resampler = LinearPcmResampler::<1>::new();
    let in_48k: Vec<f32> = (0..480)
        .map(|n| (2.0 * std::f32::consts::PI * 440.0 * (n as f32) / 48000.0).sin() * 0.5)
        .collect();
    let mut out_44k = Vec::new();
    mono_resampler.process(&in_48k, 48000, 44100, &mut out_44k);
    assert!((438..=444).contains(&out_44k.len()));
    let peak = out_44k.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
    assert!(peak > 0.45 && peak <= 0.51, "unexpected resampled peak: {}", peak);
}

#[test]
fn test_wasm_cors_protocol_constants_and_network_header_policy() {
    use miniaudio_player::api::types::RustHttpHeader;
    use miniaudio_player::core::dual_source::{
        should_probe_network_tail_and_range, should_send_initial_icy_header,
    };
    use miniaudio_player::net::wasm_ureq_protocol::*;

    // Protocol status & header constants stay distinct and lowercase where expected.
    const {
        assert!(STATUS_CORS_RANGE_BLOCKED < 0);
        assert!(STATUS_CORS_ICY_BLOCKED < 0);
        assert!(STATUS_CORS_RANGE_BLOCKED != STATUS_CORS_ICY_BLOCKED);
    }
    assert_ne!(ERR_CORS_RANGE_BLOCKED, ERR_CORS_ICY_BLOCKED);
    assert_eq!(HDR_CORS_RESPONSE, "x-miniaudio-cors-response");
    assert_eq!(HDR_RANGE_OPTIONAL, "x-miniaudio-range-optional");
    assert_eq!(HDR_ICY_STRICT, "x-miniaudio-icy-strict");

    // Native always sends Icy-MetaData unless user overrides it; Web sends upfront only for `icy://`.
    assert!(should_send_initial_icy_header(None, false, false));
    assert!(should_send_initial_icy_header(None, true, false));
    assert!(!should_send_initial_icy_header(None, false, true));
    assert!(should_send_initial_icy_header(None, true, true));

    let custom_icy = [RustHttpHeader {
        key: "icy-metadata".to_string(),
        value: "0".to_string(),
    }];
    assert!(!should_send_initial_icy_header(
        Some(&custom_icy),
        false,
        false
    ));
    assert!(!should_send_initial_icy_header(
        Some(&custom_icy),
        true,
        true
    ));

    // Simple single-range requests are CORS-safelisted; unexposed Accept-Ranges still probes tail + bytes=0-0.
    assert_eq!(should_probe_network_tail_and_range(false, false), (true, true));
    // Exposed Accept-Ranges: bytes already confirms Range support -> probe tail, skip redundant bytes=0-0.
    assert_eq!(should_probe_network_tail_and_range(true, false), (true, false));
    // Explicit Accept-Ranges: none skips both tail and bytes=0-0 probes.
    assert_eq!(should_probe_network_tail_and_range(false, true), (false, false));
    assert_eq!(should_probe_network_tail_and_range(true, true), (false, false));
}

#[test]
fn test_thread_priority_tiers_and_exports() {
    use miniaudio_player::sync::{apply_current_thread_priority, current_thread_nice, ThreadPriority};

    for tier in [
        ThreadPriority::AudioUrgent,
        ThreadPriority::AudioDecode,
        ThreadPriority::Normal,
        ThreadPriority::Low,
        ThreadPriority::Background,
    ] {
        let jh = thread::Builder::new()
            .name(format!("prio-int-{}", tier.as_str()))
            .spawn(move || {
                let _guard = apply_current_thread_priority(tier);
                current_thread_nice()
            })
            .expect("spawn priority integration thread");
        let observed = jh.join().expect("join priority integration thread");
        #[cfg(target_os = "linux")]
        match tier {
            ThreadPriority::Low => assert_eq!(observed, Some(10)),
            ThreadPriority::Background => assert_eq!(observed, Some(19)),
            _ => assert!(observed.is_some()),
        }
        #[cfg(not(target_os = "linux"))]
        let _ = observed;
    }
}

#[test]
fn test_output_cushion_and_renderer_frame_aligned_antipop() {
    use miniaudio_player::core::output_manager::{
        output_device_notif_trampoline, output_device_render_trampoline,
        target_output_cushion_frames, OutputDeviceRenderer,
    };
    use miniaudio_player::core::renderer::{AntiPopState, PcmRendererHeader};

    // 1. Target output cushion invariants across low-latency & standard media period sizes.
    assert_eq!(target_output_cushion_frames(48000, 256), 768);
    assert_eq!(target_output_cushion_frames(44100, 512), 1536);
    let media_48k = target_output_cushion_frames(48000, 1024);
    assert!((2048..=9600).contains(&media_48k), "unexpected media cushion {}", media_48k);
    assert_eq!(target_output_cushion_frames(48000, 2048), 4096.max(media_48k).min(9600));

    // 2. OutputDeviceRenderer: frame alignment, bit-exact steady passthrough & smooth underrun fades.
    let channels = 2usize;
    let block_frames = 256usize;
    let block_samples = block_frames * channels;
    let (mut prod, cons) = rtrb::RingBuffer::new(block_samples * 8);
    let frames_consumed = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let underrun_events = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let max_callback_frames = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let reroute_epoch = Arc::new(std::sync::atomic::AtomicU64::new(0));

    let mut renderer = OutputDeviceRenderer {
        header: PcmRendererHeader {
            render_fn: output_device_render_trampoline,
            notif_fn: output_device_notif_trampoline,
        },
        consumer: cons,
        channels,
        device_trigger: None,
        frames_consumed: frames_consumed.clone(),
        underrun_events: underrun_events.clone(),
        max_callback_frames: max_callback_frames.clone(),
        reroute_epoch: reroute_epoch.clone(),
        has_received_audio: false,
        anti_pop: AntiPopState::default(),
    };

    let mut out = vec![99.0f32; block_samples];

    // Before first audio: pure silence, zero underruns counted.
    unsafe {
        output_device_render_trampoline(
            (&mut renderer as *mut OutputDeviceRenderer).cast(),
            out.as_mut_ptr(),
            block_frames,
        );
    }
    assert!(out.iter().all(|&s| s == 0.0));
    assert_eq!(frames_consumed.load(Ordering::Relaxed), block_frames as u64);
    assert_eq!(underrun_events.load(Ordering::Relaxed), 0);
    assert!(!renderer.has_received_audio);

    // Push odd number of samples (301 = 150 stereo frames + 1 orphan sample) -> reads 150 frames only.
    {
        let mut chunk = prod.write_chunk(301).unwrap();
        let (s1, s2) = chunk.as_mut_slices();
        s1.fill(0.6);
        s2.fill(0.6);
        chunk.commit_all();
    }
    renderer.render_pcm(&mut out);
    assert!(renderer.has_received_audio);
    assert_eq!(prod.slots(), (block_samples * 8) - 1, "1 orphan sample must remain unconsumed for stereo alignment");
    // Startup partial burst faded tail cleanly down to zero at frame >= 150.
    assert!(out[149 * channels].abs() < 0.05);
    assert!(out[150 * channels..].iter().all(|&s| s == 0.0));

    // Drain the 1 orphan leftover + refill 2 full blocks (with one extra frame to restore alignment).
    {
        let mut chunk = prod.write_chunk(block_samples * 2 - 1).unwrap();
        let (s1, s2) = chunk.as_mut_slices();
        s1.fill(0.6);
        s2.fill(0.6);
        chunk.commit_all();
    }

    // First full block after silence applies smooth fade-in starting from 0.0.
    renderer.render_pcm(&mut out);
    assert!(out[0].abs() < 1e-5, "fade-in must start cleanly at 0.0, got {}", out[0]);
    assert!((out[block_samples - 1] - 0.6).abs() < 1e-6);
    assert!(!renderer.anti_pop.output_silenced);
    assert_eq!(underrun_events.load(Ordering::Relaxed), 0);

    // Second full block: 100% bit-exact steady-state passthrough!
    renderer.render_pcm(&mut out);
    assert!(out.iter().all(|&s| (s - 0.6).abs() < 1e-7));
    assert_eq!(underrun_events.load(Ordering::Relaxed), 0);

    // Trigger hard underrun on next pull (ring is empty while output_silenced == false).
    renderer.render_pcm(&mut out);
    assert_eq!(underrun_events.load(Ordering::Relaxed), 1);
    assert!(renderer.anti_pop.output_silenced);
    assert!(out[0] > 0.5 && out[0] <= 0.6, "fade-out should begin near last sample 0.6, got {}", out[0]);
    assert!(out[127 * channels].abs() < 0.02);
    assert!(out[128 * channels..].iter().all(|&s| s == 0.0));

    // Consecutive empty pull must NOT double-count the same underrun stall.
    renderer.render_pcm(&mut out);
    assert_eq!(underrun_events.load(Ordering::Relaxed), 1);
    assert!(out.iter().all(|&s| s == 0.0));

    // Hardware callback peak tracking & reroute (`notif == 2`) epoch reset.
    assert_eq!(max_callback_frames.load(Ordering::Relaxed), block_frames as u64);
    assert_eq!(reroute_epoch.load(Ordering::Relaxed), 0);
    unsafe {
        output_device_notif_trampoline(
            (&mut renderer as *mut OutputDeviceRenderer).cast(),
            2,
        );
    }
    assert_eq!(max_callback_frames.load(Ordering::Relaxed), 0);
    assert_eq!(reroute_epoch.load(Ordering::Relaxed), 1);
}

#[test]
fn test_adaptive_output_cushion_absorbs_large_bluetooth_bursts_zero_underruns() {
    use miniaudio_player::api::types::AudioOutputSource;
    use miniaudio_player::core::output_manager::{
        adaptive_output_cushion_frames, output_device_notif_trampoline,
        output_device_render_trampoline, target_output_cushion_frames, ActiveOutputDevice,
        OutputDeviceRenderer, OutputManager,
    };
    use miniaudio_player::core::renderer::{AntiPopState, PcmRendererHeader};
    use miniaudio_player::sync::MonotonicInstant as Instant;

    let sr = 44_100u32;
    let ch = 2usize;
    let period = 1024u32;
    let base_cushion = target_output_cushion_frames(sr, period as usize);
    let cap_frames = (sr as usize) * 2;

    // 1. Small low-latency callbacks keep baseline cushion untouched.
    assert_eq!(
        adaptive_output_cushion_frames(48_000, 1536, 256, 0, 96_000),
        1536
    );
    assert_eq!(
        adaptive_output_cushion_frames(48_000, 1536, 512, 0, 96_000),
        1536
    );

    // 2. Construct an isolated OutputManager + virtual ActiveOutputDevice (null native ctx).
    let (prod, cons) = rtrb::RingBuffer::new(cap_frames * ch);
    let frames_consumed = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let underrun_events = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let max_callback_frames = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let reroute_epoch = Arc::new(std::sync::atomic::AtomicU64::new(0));

    let mut renderer = OutputDeviceRenderer {
        header: PcmRendererHeader {
            render_fn: output_device_render_trampoline,
            notif_fn: output_device_notif_trampoline,
        },
        consumer: cons,
        channels: ch,
        device_trigger: None,
        frames_consumed: frames_consumed.clone(),
        underrun_events: underrun_events.clone(),
        max_callback_frames: max_callback_frames.clone(),
        reroute_epoch: reroute_epoch.clone(),
        has_received_audio: false,
        anti_pop: AntiPopState::default(),
    };

    let mut mgr = OutputManager::new(sr, ch, period, None);
    mgr.active_devices.push(ActiveOutputDevice {
        device_id: "AUTO".to_string(),
        resolved_id: "virtual_bt".to_string(),
        source: AudioOutputSource::All,
        device_ctx: std::ptr::null_mut(),
        renderer_ptr: std::ptr::null_mut(),
        producer: prod,
        buffer_capacity: cap_frames * ch,
        frames_consumed: frames_consumed.clone(),
        underrun_events: underrun_events.clone(),
        max_callback_frames: max_callback_frames.clone(),
        reroute_epoch: reroute_epoch.clone(),
        last_seen_consumed: 0,
        last_seen_reroute_epoch: 0,
        last_seen_underruns: 0,
        observed_burst_frames: 0,
        underrun_headroom_frames: 0,
        last_polled_at: None,
        last_consumed_at: None,
    });

    let push_frames = |m: &mut OutputManager, frames: usize| {
        let dev = &mut m.active_devices[0];
        let want = (frames * ch).min(dev.producer.slots());
        if want > 0 {
            let mut chunk = dev.producer.write_chunk(want).unwrap();
            let (s1, s2) = chunk.as_mut_slices();
            s1.fill(0.5);
            s2.fill(0.5);
            chunk.commit_all();
        }
    };

    // Prefill to baseline and run a small 256-frame callback -> keeps baseline target cushion.
    push_frames(&mut mgr, base_cushion);
    let mut small_out = vec![0.0f32; 256 * ch];
    renderer.render_pcm(&mut small_out);
    let t0 = Instant::now();
    let c_small = mgr
        .poll_live_output_cushion(t0, base_cushion)
        .expect("live small callback");
    assert_eq!(c_small.target_cushion_frames, base_cushion);

    // Trigger a single large 4096-frame Bluetooth A2DP callback -> adaptive cushion expands >= 8192.
    let mut bt_out = vec![0.0f32; 4096 * ch];
    renderer.render_pcm(&mut bt_out);
    let t1 = t0 + Duration::from_millis(5);
    let c_bt = mgr
        .poll_live_output_cushion(t1, base_cushion)
        .expect("live BT callback");
    assert!(
        c_bt.target_cushion_frames >= 4096 * 2 + 512,
        "Expected adaptive Bluetooth cushion >= 8704 frames, got {}",
        c_bt.target_cushion_frames
    );

    // Top up to expanded target cushion and sustain 30 consecutive 4096-frame BT bursts with ZERO underruns!
    let mut t_sim = t1;
    let fill_needed = c_bt
        .target_cushion_frames
        .saturating_sub(c_bt.min_queued_frames);
    push_frames(&mut mgr, fill_needed);
    let baseline_underruns = underrun_events.load(Ordering::Relaxed);

    for step in 0..30 {
        renderer.render_pcm(&mut bt_out);
        t_sim += Duration::from_millis(10);
        let c = mgr
            .poll_live_output_cushion(t_sim, base_cushion)
            .expect("live loop");
        assert!(
            c.min_queued_frames > 0,
            "Ring starved on BT burst iteration {}",
            step
        );
        let top_up = c.target_cushion_frames.saturating_sub(c.min_queued_frames);
        push_frames(&mut mgr, top_up);
        let c_after = mgr.poll_live_output_cushion(t_sim, base_cushion).unwrap();
        assert!(c_after.min_queued_frames >= c.target_cushion_frames);
    }
    assert_eq!(
        underrun_events.load(Ordering::Relaxed),
        baseline_underruns,
        "Sustained 4096-frame Bluetooth bursts must incur ZERO underruns under adaptive cushion!"
    );

    // Hardware route switch (`notif == 2`) resets burst tracking back to low-latency wired baseline.
    unsafe {
        output_device_notif_trampoline(
            (&mut renderer as *mut OutputDeviceRenderer).cast(),
            2,
        );
    }
    renderer.render_pcm(&mut small_out);
    t_sim += Duration::from_millis(10);
    let c_wired = mgr.poll_live_output_cushion(t_sim, base_cushion).unwrap();
    assert_eq!(
        c_wired.target_cushion_frames, base_cushion,
        "Reroute notification must reset burst sizing back to low-latency baseline"
    );

    // Multi-call resampler burst (4 x 1024 = 4096 frames drained in a single <=40ms wake window) expands target too!
    let mut med_out = vec![0.0f32; 1024 * ch];
    push_frames(&mut mgr, 4096);
    for _ in 0..4 {
        renderer.render_pcm(&mut med_out);
    }
    t_sim += Duration::from_millis(8);
    let c_resamp = mgr.poll_live_output_cushion(t_sim, base_cushion).unwrap();
    assert!(
        c_resamp.target_cushion_frames >= 4096 * 2 + 512,
        "4x1024 resampler burst should expand cushion, got {}",
        c_resamp.target_cushion_frames
    );

    // Underrun escalation adds 25ms headroom while respecting the 400ms / half-ring ceiling.
    while mgr.active_devices[0].producer.slots() < cap_frames * ch {
        let mut drain = vec![0.0f32; 256 * ch];
        renderer.render_pcm(&mut drain);
    }
    renderer.render_pcm(&mut small_out); // empty pull -> underrun_events increments
    t_sim += Duration::from_millis(10);
    let c_esc = mgr.poll_live_output_cushion(t_sim, base_cushion).unwrap();
    let max_cap = (cap_frames / 2).min(((sr as usize) * 400) / 1000).max(base_cushion);
    assert!(
        c_esc.target_cushion_frames > c_resamp.target_cushion_frames
            || c_esc.target_cushion_frames == max_cap,
        "Expected underrun escalation above {} (or cap {}), got {}",
        c_resamp.target_cushion_frames,
        max_cap,
        c_esc.target_cushion_frames
    );
    assert!(c_esc.target_cushion_frames <= max_cap);
}

#[test]
fn test_output_and_capture_notif_trampolines_wake_device_trigger() {
    use std::sync::{Condvar, Mutex};
    use miniaudio_player::core::output_manager::{
        output_device_notif_trampoline, output_device_render_trampoline, OutputDeviceRenderer,
    };
    use miniaudio_player::core::renderer::{AntiPopState, PcmRendererHeader};

    let trigger = Arc::new((Mutex::new(false), Condvar::new()));
    let (_out_prod, out_cons) = rtrb::RingBuffer::new(256);
    let mut out_renderer = OutputDeviceRenderer {
        header: PcmRendererHeader {
            render_fn: output_device_render_trampoline,
            notif_fn: output_device_notif_trampoline,
        },
        consumer: out_cons,
        channels: 2,
        device_trigger: Some(trigger.clone()),
        frames_consumed: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        underrun_events: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        max_callback_frames: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        reroute_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        has_received_audio: false,
        anti_pop: AntiPopState::default(),
    };
    let out_ptr = (&mut out_renderer as *mut OutputDeviceRenderer).cast::<std::os::raw::c_void>();

    // notif == 0 (started) must not wake device_trigger.
    unsafe { output_device_notif_trampoline(out_ptr, 0) };
    assert!(!*trigger.0.lock().unwrap());

    // notif == 1 (stopped) and notif == 2 (rerouted) must wake device_trigger.
    unsafe { output_device_notif_trampoline(out_ptr, 1) };
    assert!(*trigger.0.lock().unwrap());
    *trigger.0.lock().unwrap() = false;

    unsafe { output_device_notif_trampoline(out_ptr, 2) };
    assert!(*trigger.0.lock().unwrap());
    assert_eq!(out_renderer.reroute_epoch.load(Ordering::Acquire), 1);
    *trigger.0.lock().unwrap() = false;

    // Symmetric capture notification trampoline checks.
    let (cap_prod, _cap_cons) = rtrb::RingBuffer::new(256);
    let mut cap_receiver = CaptureReceiver {
        header: PcmCaptureHeader {
            capture_fn: capture_receiver_capture_trampoline,
            notif_fn: capture_receiver_notif_trampoline,
        },
        producer: cap_prod,
        is_active: Arc::new(AtomicBool::new(true)),
        channels: 1,
        device_trigger: Some(trigger.clone()),
        frames_produced: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        max_callback_frames: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        overrun_events: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        reroute_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    };
    let cap_ptr = (&mut cap_receiver as *mut CaptureReceiver).cast::<std::os::raw::c_void>();

    unsafe { capture_receiver_notif_trampoline(cap_ptr, 0) };
    assert!(!*trigger.0.lock().unwrap());

    unsafe { capture_receiver_notif_trampoline(cap_ptr, 1) };
    assert!(*trigger.0.lock().unwrap());
    *trigger.0.lock().unwrap() = false;

    unsafe { capture_receiver_notif_trampoline(cap_ptr, 2) };
    assert!(*trigger.0.lock().unwrap());
}
