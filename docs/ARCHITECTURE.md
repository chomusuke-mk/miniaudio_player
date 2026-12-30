# Engine Architecture (`miniaudio_player` v4.0.0)

This document describes the internal architecture of `miniaudio_player` **v4.0.0**: a cross-platform, real-time audio player, DSP workstation, multi-bus hardware router, live recorder, and acoustic analyzer written in **Rust** (`miniaudio_player_rust`), paired with a minimal **C11 hardware abstraction layer** (`miniaudio.h`), **`flutter_rust_bridge` v2**, Dart **Native Assets** (`hook/build.dart`), and multi-threaded **WebAssembly (`SharedArrayBuffer` + Web Workers + OPFS)**.

---

## 1. Design Principles

1. **Zero-jitter real-time hot path:** The single-owner real-time clock thread (`map-engine-clock`) never acquires Dart locks, never performs blocking disk/network I/O, never calls `println!` or heavy OS device open/close calls, and never drops large allocations inline. Displaced devices, decoders, and buffers are sent asynchronously to `map-reaper`.
2. **Stream-driven single source of truth:** Dart never maintains shadow playback state that drifts from native truth. `.action` dispatches commands via FFI; Rust emits coalesced snapshots and events via `map-telemetry` / `map-telemetry-monitor` directly into `.state` ($O(1)$ lock-free reads) and `.stream` (broadcast streams).
3. **Three-plane progressive I/O isolation:** Container headers (`Head`), sliding circular audio payload (`Body`), and sparse tags/artwork/chapters (`Metadata`) live in separate `StreamBuffer` backends inside `StreamSession`, preventing seek-induced stalls or large cover-art tags from corrupting buffered PCM timelines.
4. **Native-first asset resolution:** Android (`content://`, `android.resource://`, APK `asset://`, `AudioManager`), Windows (WASAPI / MSVC MMCSS `"Pro Audio"`), Apple (CoreAudio / `AVAudioSession` + Darwin QoS), Linux (PulseAudio / PipeWire / ALSA + POSIX nice), and Web (OPFS + `SharedArrayBuffer` + Fetch/WebSocket) run natively inside Rust without platform-channel Dart/Kotlin/Swift plugins for playback, decoding, or analysis.

---

## 2. End-to-End Topology

```raw
+-------------------------------------------------------------------------------+
|                     Dart / Flutter / Pure-Dart CLI Layer                      |
|                                                                               |
|  MiniaudioPlayer<T>.action     MiniaudioPlayer<T>.state     .stream           |
|  - Lane 1 (Serialized Queue)   - Lock-free O(1) snapshots   - Broadcast events|
|  - Lane 2 (Immediate RT/DSP)   - Active SpatialPanner(x,y)  - position, queue |
+-----------------------+-----------------------------------------------+-------+
                        | flutter_rust_bridge v2 (FFI / WASM Workers)   ^
                        v                                               |
+-----------------------------------------------------------------------+-------+
|                           Rust Core (miniaudio_player_rust)                   |
|                                                                               |
|  +------------------------+      +-------------------------+                  |
|  |  ControlCoordinator    |<---->| HardwareDeviceSupervisor|                  |
|  |  (map-ctrl-coord)      |      | (tx_guard + pre-open)   |                  |
|  |  - IoWorkerPool:       |      +------------+------------+                  |
|  |    map-io-local (1)    |                   | swap pre-opened               |
|  |    map-io-net-* (4/2)  |                   v pre-built handles             |
|  +------------+-----------+      +-----------------------------------------+  |
|               |                  |  EngineActor (map-engine-clock)         |  |
|               v                  |  AudioUrgent (MMCSS / QoS / nice)       |  |
|  +------------------------+      |                                         |  |
|  |     StreamSession      |----->|  1. DualSource (Deck A / B)             |  |
|  |  - Head: Linear        |      |     map-decoder: SilenceDetector ->     |  |
|  |  - Body: Circular      |      |     ChannelMatrix -> Rubato -> rtrb     |  |
|  |    (RingStorage mmap)  |      |  2. AudioRenderer: Sonic -> Anti-Pop -> |  |
|  |  - Metadata: Sparse    |      |     Per-Deck ReplayGain -> Crossfade    |  |
|  +------------------------+      |  3. DspProcessor: Preamp -> EQ ->       |  |
|                                  |     Widener -> SpatialPanner (+Orbit) ->|  |
|  Offline Analyzer Pool           |     Freeverb -> BS2B -> Mono -> Balance |  |
|  ma-analysis-w* (Background)     |     -> Master Music Volume              |  |
|  - BS.1770-4 / Chromaprint       |  4. InputManager (Mic + Auto/ManualDuck)|  |
|                                  |  5. 64-Voice RAM SFX (3D / Doppler)     |  |
|  Background Telemetry & Cleanup  |     + SimdMixer + master SoftLimiter    |  |
|  - map-telemetry/monitor (Normal)|  6. OutputManager / LiveRecorder / Taps |  |
|  - map-reaper (Low)              +----+-------------------+----------------+  |
|  - map-device-watcher (Low)           | rtrb SPSC         | atomic snapshots  |
|                                       |                   v                   |
|                                       |      EngineUiSnapshots (seqlock-style)|
+---------------------------------------+---------------------------------------+
                                        | C ABI (PcmRendererHeader trampolines)
                                        v
+-------------------------------------------------------------------------------+
|               Minimal C11 Hardware Abstraction Layer (rust/c_src/)            |
|     miniaudio_device_bridge.c + miniaudio.h (MA_NO_DECODING/ENCODING/...)     |
|     WASAPI (Win) | CoreAudio (macOS/iOS) | AAudio/OpenSL | Pulse/PipeWire/ALSA|
+-------------------------------------------------------------------------------+
```

---

## 3. Repository & Module Map

```raw
miniaudio_player/
├── lib/
│   ├── miniaudio_player.dart          # Public library exports
│   └── src/
│       ├── crossfeed.dart, equalizer.dart, reverb.dart, infinite_mix.dart
│       ├── spatial_panner.dart        # 2D circular SpatialPanner model & clamping helpers
│       ├── api/                       # MiniaudioPlayer, .action, .state, .stream, DTOs
│       ├── loader/                    # Platform initialization, CustomByteProvider, TapBuffer
│       ├── resolver/                  # SourceResolver + ws_stream_provider (IO & Web)
│       └── rust/                      # flutter_rust_bridge v2 generated Dart bindings
├── hook/
│   ├── build.dart                     # Native Assets hook (custom -> local -> release .gz)
│   └── src/                           # cargo_env, target_triple, binary_validator, depfile, gzip
├── rust/
│   ├── Cargo.toml                     # Crate miniaudio_player_rust (lib miniaudio_player)
│   ├── build.rs                       # Compiles rust/c_src/miniaudio_device_bridge.c via cc
│   ├── c_src/                         # miniaudio.h, miniaudio_device_bridge.{c,h}
│   └── src/
│       ├── api/                       # player.rs (FRB entrypoints), types.rs
│       ├── bridge/                    # ffi.rs (C HAL FFI + Web loop), android/ (JNI/NDK)
│       ├── buffer/                    # stream_buffer.rs (RingStorage), byte_time_map, resolve
│       ├── core/                      # engine_actor, control_coordinator, hw_supervisor,
│       │                              # io_pool, dual_source, dsp_processor, output_manager,
│       │                              # input_manager, effects_manager, voice_pool, simd_mixer,
│       │                              # recording, tap, renderer, miniaudio_player
│       ├── decoder/                   # symphonia_engine, aac_decoder, ape, dsf, dff,
│       │                              # extended_pcm, wavpack, classifier
│       ├── dsp/                       # spatial_panner, equalizer, reverb, crossfeed, spatial,
│       │                              # limiter, sonic, resampler, silence, visualizer,
│       │                              # analysis, chromaprint_fast, ducking, replaygain, chain
│       ├── hls/                       # m3u8_parser.rs, mpegts.rs
│       ├── metadata/                  # ID3 / Vorbis / MP4 / FLAC / APE / WAV tag extraction
│       ├── net/                       # wasm_ureq.rs & protocol (Web fetch worker bridge)
│       ├── opfs/                      # wasm_opfs.rs & strict OPFS path protocol
│       └── sync/                      # priority, reaper, ring_buffer, seqlock, telemetry, cancel
├── example/                           # Studio Master Console Flutter app (3 views, widgets)
├── example_cli/                       # Pure-Dart CLI (`devices`, `analyze`, `play`, `record`,
│                                      # `sfx`, `tap`, `shell` + interactive ANSI spectrum HUD)
└── test/                              # C bridge test, 16 Rust integration suites, 8 engine tests,
                                       # and Dart/Flutter unit & stress tests (+ example & CLI suites)
```

---

## 4. Dart Facade, Source Resolution & Native Assets Hook

### 4.1 Canonical Tripartite Facade

`MiniaudioPlayer<T>` exposes three orthogonal surfaces:

| Surface   | Class             | Semantics                  | Execution & Ownership                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| :-------- | :---------------- | :------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `.action` | `PlayerAction<T>` | Asynchronous `Future<R>`   | **Lane 1 (`_queueTail` FIFO)**: serializes queue mutations and cursor navigation (`setQueue`, `append`, `insertNext`, `removeAt`, `reorder`, `reorderByIds`, `clearQueue`, `setLoopMode`, `setShuffle`, `play`, `next`, `previous`) with `_activePlayEpoch` preemption so stale opens cancel immediately.<br>**Lane 2 (Non-blocking RT)**: `pause`, `stop`, `seek`, volume, rate, pitch, EQ, reverb, crossfeed, `setSpatialPanner`, spatializer, limiter, ReplayGain, `playEffect`, output/input routing, recording, and audio taps dispatch concurrently to Rust without waiting for slow network opens. |
| `.state`  | `PlayerState<T>`  | Synchronous $O(1)$ getters | Lock-free Dart state mirror updated strictly from Rust event packets (`playbackState`, `position`, `duration`, `buffer`, `queue`, `audioInfo`, `metadata`, `visualizer`, `spatialPanner`, `outputs`, `inputs`, `isRecording`, `recordedDuration`, `allocatedRamBytes`, etc.).                                                                                                                                                                                                                                                                                                                             |
| `.stream` | `PlayerStream<T>` | Reactive `Stream<V>`       | Broadcast streams delivering fine-grained native updates (`playbackState`, `position`, `buffer`, `queue`, `metadata`, `visualizer`, `spatialPanner`, `needMoreTracks`, `silenceSavedDuration`, `isRecording`, `isDuckingActive`, `errors`, etc.).                                                                                                                                                                                                                                                                                                                                                         |

### 4.2 Native Assets Build Hook (`hook/build.dart`)

When building or running via `flutter` or `dart`, `hook/build.dart` resolves `libminiaudio_player.so` / `libminiaudio_player.dylib` / `miniaudio_player.dll` using four deterministic stages:

1. **Explicit override:** `MINIAUDIO_PLAYER_LIB_PATH` environment variable or `user_defines.path` in `pubspec.yaml`, validated against the target OS/architecture headers via `lib/src/hook/binary_validator.dart`.
2. **Local Cargo workspace:** When `rust/Cargo.toml` exists in the repo, compiles with `cargo build --release --target <rustTriple>` (`lib/src/hook/cargo_env.dart`) and tracks Cargo `.d` depfile dependencies via `lib/src/hook/depfile_parser.dart`. On Windows, `_configureWindowsEnv` discovers Visual Studio via `vswhere.exe` and extracts the MSVC toolchain environment from `vcvars64.bat` / `vcvarsall.bat` using a temporary `.cmd` wrapper (`extractBatchEnvironment`) to avoid `dart:io` quoting edge cases on paths with spaces or parentheses.
3. **Precompiled Release Binary Download:** Used by downstream pub.dev consumers without a Rust toolchain. Downloads `miniaudio_player-v<version>-<triple>.<ext>.gz`, verifies SHA-256 against `_embeddedReleaseHashes` or `checksums.sha256`, unpacks via `lib/src/hook/gzip_extractor.dart`, and validates Mach-O/ELF/PE headers (e.g., PE Machine `0x8664`, `0xAA64`, `0x014C`).
4. **Release Cargo fallback:** If offline and no precompiled asset is cached, attempts a Cargo build if `rust/` is present.

---

## 5. Threading Model & Priority Tiers

Every native worker thread registers its name and requests an OS scheduling tier through `rust/src/sync/priority.rs` (`ThreadPriority` + RAII `ThreadPriorityGuard`).

### 5.1 Priority Tier Mapping (`rust/src/sync/priority.rs`)

| Tier          | Intent                                        | Windows (`windows_impl`)                                                                                                                                                | Apple (macOS / iOS)          | Linux                                                                     | Android (JNI -> libc fallback)                                                                 |
| :------------ | :-------------------------------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :--------------------------- | :------------------------------------------------------------------------ | :--------------------------------------------------------------------------------------------- |
| `AudioUrgent` | Real-time mixing & clock tick                 | `avrt.dll` MMCSS `"Pro Audio"` task registration (reverted cleanly on `ThreadPriorityGuard` drop), or fallback `THREAD_PRIORITY_TIME_CRITICAL` (`15`) / `HIGHEST` (`2`) | `QOS_CLASS_USER_INTERACTIVE` | `nice` ladder `[-15, -10, -5]` (`PRIO_PROCESS`, thread-scoped under NPTL) | JNI `android.os.Process.setThreadPriority` ladder `[-19, -16, -10, -5]` -> `libc::setpriority` |
| `AudioDecode` | Compressed codec frame decoding               | `THREAD_PRIORITY_ABOVE_NORMAL` (`1`)                                                                                                                                    | `QOS_CLASS_USER_INITIATED`   | `nice` ladder `[-10, -5]`                                                 | Ladder `[-16, -10, -5]`                                                                        |
| `Normal`      | Control, I/O, streaming, recording, telemetry | `THREAD_PRIORITY_NORMAL` (`0`)                                                                                                                                          | `QOS_CLASS_DEFAULT`          | `nice 0`                                                                  | `nice 0`                                                                                       |
| `Low`         | Background maintenance                        | `THREAD_PRIORITY_BELOW_NORMAL` (`-1`)                                                                                                                                   | `QOS_CLASS_UTILITY`          | `nice 10`                                                                 | `nice 10`                                                                                      |
| `Background`  | Heavy offline CPU work                        | `THREAD_PRIORITY_LOWEST` (`-2`)                                                                                                                                         | `QOS_CLASS_BACKGROUND`       | `nice 19`                                                                 | `nice 19`                                                                                      |

### 5.2 Complete Runtime Thread Roster

| Thread Name                 | Owner / Module                                       | Tier          | Responsibility                                                                                                                                                                                                                           |
| :-------------------------- | :--------------------------------------------------- | :------------ | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| OS Audio Callbacks          | `miniaudio.h` (`miniaudio_device_bridge.c`)          | OS Real-Time  | WASAPI / CoreAudio / AAudio / ALSA / PulseAudio / PipeWire hardware pull/push callbacks reading/writing `rtrb` SPSC rings via `PcmRendererHeader` trampolines.                                                                           |
| `map-engine-clock`          | `EngineActor` (`core/engine_actor.rs`)               | `AudioUrgent` | Single owner of `MiniaudioPlayer`. Drains WakeQueue commands, mixes active/standby decks, processes DSP + 64-voice SFX + capture, paces `rtrb` hardware cushions, and publishes `EngineUiSnapshots`.                                     |
| `map-decoder`               | `DecoderWorker` (`core/dual_source.rs`)              | `AudioDecode` | Demuxes/decodes active & pre-warmed tracks via Symphonia / Opus / AAC / APE / WavPack / DSF / DFF into lock-free deck PCM ring buffers.                                                                                                  |
| `map-ctrl-coord`            | `ControlCoordinator` (`core/control_coordinator.rs`) | `Normal`      | Serializes lifecycle transitions (`play`, `next`, `previous`), pre-warms next tracks, cancels superseded opens via `CancelToken`.                                                                                                        |
| `map-io-local`              | `IoWorkerPool` (`core/io_pool.rs`)                   | `Normal`      | `1` dedicated low-latency worker for local files, `RAM`, APK `asset://`, and `custom://` providers (`0 ms` wait).                                                                                                                        |
| `map-io-net-{0..3}`         | `IoWorkerPool` (`core/io_pool.rs`)                   | `Normal`      | `4` native (`2` on `wasm32`) async I/O workers for HTTP/HTTPS `Range`, ICY, and HLS source opens.                                                                                                                                        |
| `miniaudio-seq-streamer`    | `core/dual_source.rs`                                | `Normal`      | Push-streams non-seekable local pipes / Android `content://` FDs / sequential sources into `StreamSession`.                                                                                                                              |
| `miniaudio-net-streamer`    | `core/dual_source.rs`                                | `Normal`      | Push-streams sequential HTTP/HTTPS / ICY radio sockets into `StreamSession` and extracts inline ICY `StreamTitle` tags.                                                                                                                  |
| `miniaudio-hls-streamer`    | `core/dual_source.rs`                                | `Normal`      | Fetches `.m3u8` playlists, handles `AES-128-CBC` decryption + MPEG-TS demuxing, and pushes segments into `StreamSession`.                                                                                                                |
| `miniaudio-rec-writer`      | `LiveRecorder` (`core/recording.rs`)                 | `Normal`      | Drains the SPSC recording ring buffer onto disk, `MemoryRecordingBuffer`, Android `content://` FD, or OPFS file in 11 container formats.                                                                                                 |
| `map-tap-dispatcher`        | `TapBusRegistry` (`core/tap.rs`)                     | `Normal`      | Dispatches buffered push audio tap chunks (`all`, `musicMix`, `activeTrack`, `standbyTrack`, `voiceOnly`) to Dart listeners.                                                                                                             |
| `map-telemetry`             | `sync/telemetry.rs`                                  | `Normal`      | Coalesces high-frequency events (`position`, `buffer`, `visualizer`, `spatialPanner`, `micRms`) before crossing FRB to Dart. Kept at `Normal` (rather than `Low`) so Apple XNU `QOS_CLASS_UTILITY` does not coalesce or delay UI timers. |
| `map-telemetry-monitor`     | `api/player.rs`                                      | `Normal`      | Periodically reads wait-free `EngineUiSnapshots` and forwards changed states / orbital `SpatialPanner` coordinates into `map-telemetry`.                                                                                                 |
| `map-device-watcher`        | `api/player.rs`                                      | `Low`         | Polls/monitors OS hardware device arrival & removal (`AudioManager` / `miniaudio` context) and triggers `pauseOnDeviceChange` recovery.                                                                                                  |
| `map-reaper`                | `ReaperHandle` (`sync/reaper.rs`)                    | `Low`         | Receives displaced decoders, `ma_device` wrappers, recorders, and large `Vec`s so deallocation never blocks `map-engine-clock`.                                                                                                          |
| `miniaudio-hls-meta-poller` | `core/dual_source.rs`                                | `Low`         | Polls companion `#EXTINF` HLS radio playlists for updated live track titles.                                                                                                                                                             |
| `ma-analysis-w{0..N}`       | `AnalysisWorkerPool` (`dsp/analysis.rs`)             | `Background`  | Sized `hw.saturating_sub(1).clamp(2, 6)`. Executes CPU-heavy single-pass `BS.1770-4` LUFS integration, adaptive waveform decimation, `lofty` parsing, and `Chromaprint` fingerprinting without starving live audio playback.             |

---

## 6. Three-Plane `StreamSession` & Virtual-Memory `RingStorage`

`StreamSession` (`rust/src/buffer/stream_buffer.rs`) separates byte storage into three specialized `StreamBuffer` planes backed by `BufferBackend`:

1. **`Head` (`BufferBackend::Linear`):** Dynamically expanding, non-overwriting memory starting at byte `0` for container headers, seek tables (`moov`, `CUESHEET`, `Xing`/`VBRI`), and codec setup packets. Probes read instantaneously without displacing decoded audio frames.
2. **`Body` (`BufferBackend::Circular`):** Bounded temporal sliding ring anchored at the active read cursor:
   - Configured via `SlidingWindowConfig`:
     - Backward retention `B_back`: default `10_000 ms` (`10s`) — keeps recent decoded history pinned so short rewinds or crossfades remain zero-fetch.
     - Forward prefetch horizon `B_ahead`: default `30_000 ms` (`30s`) — blocks fetched proactively via out-of-lock `ByteFetchTask` (`getRealBytes(offset, size)`).
     - Base window: `5_000 ms` (`5s`); Stage 3 (`CoalescedCruise`) merges `3` windows (`15s` super-blocks) to reduce HTTP `Range` request frequency once bitrate stabilizes (`DEFAULT_BYTE_RATE_PER_SEC = 32 KiB/s` initial estimate).
   - **Virtual-memory `RingStorage`:** Circular allocations $\ge$ `RingStorage::MMAP_MIN_BYTES` (`256 KiB`) call anonymous private `mmap` / `munmap` directly on Linux, Android, and Apple targets so large track switches and teardowns return physical pages immediately to the kernel VM rather than retaining freed chunks inside user-space allocator arenas. Below `256 KiB`, or on Windows / `wasm32`, `RingStorage` seamlessly uses zeroed `Heap(Vec<u8>)`.
3. **`Metadata` (`BufferBackend::Sparse`):** Sparse `BTreeMap<u64, Vec<u8>>` virtual address map storing offset-indexed ID3v2/APIC, Vorbis comments, chapter tables, and live ICY frames without polluting linear or circular planes.

**Supporting Components:**

- `ByteTimeMap` (`rust/src/buffer/byte_time_map.rs`): Maps millisecond seek offsets to stream byte offsets for VBR containers, CBR fallback estimates, and HLS segment timestamps.
- `ResolvedCoreSource` (`rust/src/buffer/resolve.rs`): Unified abstraction over in-memory bytes, local file / APK asset / Android FD, Windows/POSIX paths, `custom://` Dart pull providers (`CustomByteProvider`), OPFS paths (Web), HTTP `Range` readers, ICY sockets, and HLS playlists.

---

## 7. Dual-Deck Playback, Decoders & Time/Pitch Pipeline

### 7.1 Dual-Deck Orchestration (`core/dual_source.rs`, `core/dual_source_control.rs`)

- Two independent deck slots (`Deck A` and `Deck B`), each carrying its own `StreamSession`, `DecoderWorker` (`map-decoder`), flush generation counter, seek interrupt flag (`BufferError::SeekInterrupted`), and decoded PCM `rtrb` ring.
- **Crossfading:** Supports both manual skips (`manualDuration`) and automatic end-of-track transitions (`autoDuration`), selectable between `CrossfadeCurve.equalPower` ($\cos / \sin$ energy preservation) and `CrossfadeCurve.linear`. During an active crossfade, `EngineActor` mixes both decks sample-accurately and scales per-deck `ReplayGainMode` (`disabled`, `track`, `forced`) so loudness shifts never jump mid-overlap.
- **Queue Integrity:** Every item in Rust receives a monotonic 64-bit `id`. Queue reordering (`reorderByIds`), `insertNext`, Fisher-Yates `shuffle`, `LoopMode`, and `InfiniteMixConfig` (`needMoreTracks` threshold warnings) remain deterministic even under concurrent mutations.

### 7.2 Pure-Rust Codecs & Streaming Demuxers (`rust/src/decoder/`, `rust/src/hls/`)

- **Core containers & codecs:** `symphonia 0.6` (`opt-simd`, `all-codecs`, `all-formats`, `all-meta`) + `symphonia-opus` + `rusty_aac` (ADTS/AAC).
- **Specialized & lossless formats:** `ape-decoder` (Monkey's Audio `.ape`), `wavicle` (WavPack `.wv` decode/encode), custom `ExtendedPcmReader` (`RF64`, `W64`, `CAF`, `BWF`, `AIFF-C`), and custom `DsfReader` / `DffReader` (DSD64+ `.dsf` and uncompressed Philips DSDIFF `.dff` 1-bit PDM-to-PCM decimation).
- **Streaming:** Custom `M3u8Parser` (`m3u8-rs` + VOD byte-range tracker + live sequence tracker), pure-Rust `AES-128-CBC` segment decryptor, custom MPEG-TS PES/PAT/PMT demuxer (`hls/mpegts.rs`), and ICY metadata frame splitter.

### 7.3 Silence Skipping, Channel Matrix, Resampling & Rate/Pitch Pipeline

Decoded frames inside each deck flow through:

1. **`SilenceDetector` (`dsp/silence.rs`, on `map-decoder`):** Real-time RMS envelope FSM that trims leading, continuous internal, or trailing silence with configurable dBFS threshold, minimum silence duration, keep-padding, and a 5 ms crossfade splice while accumulating `silenceSavedDuration`.
2. **`ChannelMatrix` (`dsp/channel_matrix.rs`, on `map-decoder`):** Maps source channel layouts cleanly to the output device channel count.
3. **`Rubato` high-order asynchronous resampler (`dsp/resampler.rs` + `audioadapter-buffers`, on `map-decoder`):** Aligns arbitrary source sample rates (`8 kHz..384 kHz`) to the active hardware clock rate cleanly before pushing into the deck `rtrb` SPSC ring.
4. **`SonicStream` (`dsp/sonic.rs`, in `AudioRenderer::pull_audio_frames` on `map-engine-clock`):** Independent playback `rate` (`0.25x..4.0x`) and `pitch` (`0.25x..4.0x`) via PICOLA/WSOLA time-scale and resampling modification without chipmunk artifacts, followed by Anti-Pop fade and per-deck `ReplayGain` prior to crossfade mixing.

---

## 8. DSP Chain, `SpatialPanner` + Orbit & 64-Voice 3D SFX

### 8.1 Music Bus Processing Order (`core/dsp_processor.rs`)

After per-deck `ReplayGain` normalization and dual-deck crossfade mixing into `scratch_music`, `DspProcessor::process` processes the fused pure music bus strictly in the following 9-stage order:

1. **Preamp (`dsp/equalizer.rs`):** Pre-EQ master stage gain (`dB`).
2. **10-Band EQ (`dsp/equalizer.rs`):** ISO 266 biquad Direct Form II Transposed (`BiquadDf2t`, `dsp/biquad.rs`) cascade (`31 Hz .. 16 kHz`).
3. **Mid/Side Stereo Widener (`StereoImagingStage::process_spatializer`, `dsp/equalizer.rs`):** Stereo image expansion/narrowing (bypassed when `mono` is enabled).
4. **`SpatialPanner` (`dsp/spatial_panner.rs`):** Dedicated 2D circular music spatial stage placing the audio source at normalized planar coordinates `(x, y)` inside the unit disk ($\sqrt{x^2 + y^2} \le 1.0$, listener centered at `(0, 0)` facing `+Y`):
   - Smooths target coordinates (`SMOOTH_TIME_SEC = 0.015 s`), computes azimuth & radial distance.
   - Applies subtle radial attenuation, **inter-level difference (ILD)** stereo balance, **fractional interaural time difference (ITD)** delay (`MAX_DELAY_LEN = 256`, `MAX_ITD_SEC = 0.00065 s` $\approx 650\,\mu\text{s}$ across the head), and rear-hemisphere (`y < 0`) gentle low-pass darkening so behind-listener placement sounds natural without touching global output volume.
   - **Zero-cost dormant bypass & flush tail:** When disabled and centered after `DORMANCY_TAIL_MARGIN = 64` silent tail samples, switches to a bit-exact bypass.
   - **Autonomous Orbit:** When `orbit = true`, `SpatialPanner` advances the source angle inside `map-engine-clock` at constant angular velocity `orbitSpeed` (default `DEFAULT_ORBIT_SPEED_RAD_PER_SEC = pi / 4` rad/s = 1 full loop every 8 s), updating every `ORBIT_UPDATE_STRIDE = 32` frames during audio rendering—and via `advance_orbit_idle` even while dormant, paused, or stopped. Sources inside `ORBIT_CENTER_THRESHOLD = 0.20` launch cleanly onto `ORBIT_DEFAULT_RADIUS = 0.66`; sources outside keep their live radius. `EngineUiSnapshots` publishes quantized/live `(x, y)` atomically to `map-telemetry-monitor`, streaming `player.stream.spatialPanner` & updating `player.state.spatialPanner` without Dart timers.
5. **`Freeverb` (`dsp/reverb.rs`):** Stereo algorithmic Schroeder/Jezzar Freeverb (8 parallel comb filters + 4 allpass diffusers per channel, stereo width, room size, damping, wet/dry mix).
6. **`Bs2bCrossfeed` (`dsp/crossfeed.rs`):** Bauer stereophonic-to-binaural headphone crossfeed (`bs2bDefault`, `cmoy`, `jmeier`, `moffatBauer`), skipped automatically when `mono` is enabled and cleared on disable.
7. **Mono Downmix (`StereoImagingStage::process_mono`, `dsp/equalizer.rs`):** Sums `L` and `R` evenly _after_ spatial, reverb, and crossfeed processing so tails collapse strictly to `L == R`.
8. **Stereo Balance (`StereoImagingStage::process_balance`, `dsp/equalizer.rs`):** Smoothed L/R balance (`-1.0` hard left to `+1.0` hard right) applied after reverb and mono for true hard panning and accessibility.
9. **Master Music Volume (`self.volume`):** Final pure-music bus gain scaling before copying into `super_flow`.

Per-deck `Equalizer`, `Bs2bCrossfeed`, and `SoftLimiter` remain disabled inside `MiniaudioPlayer` so EQ is never applied twice and only `master_limiter` clamps the final mix.

### 8.2 Master Bus Mixing, Ducking, Master Limiter & Visualizer (`core/miniaudio_player.rs`, `core/simd_mixer.rs`, `dsp/`)

After copying `scratch_music` into `super_flow`:

- **`InputManager` & `ManualDucker` (`core/input_manager.rs`, `dsp/ducking.rs`):** Arbitrated microphone sidechain auto-ducking and manual ducking attenuate music in `super_flow` while keeping `scratch_music` untouched, and inject direct-monitored microphone input.
- **`EffectsManager` & `SimdMixer` (`core/effects_manager.rs`, `core/simd_mixer.rs`):** Routes 64-voice SFX across `Bypass`, `Isolate` (`isolate_dsp`), and `Inherit` (`inherit_dsp`), accumulating via vectorized AVX2/FMA and ARM NEON intrinsics (with safe scalar fallback).
- **`SoftLimiter` (`dsp/limiter.rs`):** Single master soft-knee brickwall ceiling (`master_limiter`) on `super_flow` preventing digital inter-sample clipping.
- **`Visualizer` (`dsp/visualizer.rs`):** 10-band ISO 266 DF2T bandpass filter bank (`BiquadDf2t::bandpass`) computing real-time band magnitudes and stereo VU levels, published lock-free over `CachePaddedSeqlock` (`sync/seqlock.rs`).

### 8.3 64-Voice Polyphonic RAM SFX & 3D Doppler (`core/voice_pool.rs`, `dsp/spatial.rs`)

- Decodes `AudioEffect` clips once into shared `Arc<PcmBuffer>` inside Rust RAM (pinned indefinitely or governed by `maxRamBytes` LRU cache eviction).
- Up to `maxVoices` (default `64`) simultaneous voices with monotonic `spawn_order` age tie-breaking, per-effect `maxPolyphony`, `VoiceStealingPolicy` (`oldest`, `lowestPriority`, `quietest`), random `pitchJitter` / `volumeJitter`, looping regions, `DspRouting` (`bypass`, `throughDsp`, `isolate`), and real-time 3D `SpatialEmitter` / `SpatialListener` distance attenuation, stereo azimuth panning, and velocity-based Doppler pitch shift.

---

## 9. Multi-Output Routing, Capture, Live Recording, Taps & Offline Analyzer

### 9.1 Multi-Output Matrix & Hardware Cushion Pacing (`core/output_manager.rs`)

- Supports $N$ simultaneous hardware playback endpoints (`AudioOutput`), each bound independently to one of 5 logical sources (`AudioOutputSource`):
  - `all` (Music Mix + SFX + Monitored Mic), `musicMix`, `activeTrack`, `standbyTrack` (DJ CUE pre-listening), `voiceOnly` (SFX only).
- **Adaptive Hardware Cushion (`target_output_cushion_frames`):**
  - Low-latency periods ($\le 512$ frames) keep a crisp $3 \times \text{period}$ cushion (~16–32 ms).
  - Standard media periods hold `[2x period, 40..160 ms]` on Desktop/iOS/macOS and a wider `[3x period, 64..200 ms]` shock-absorber cushion on Android to absorb big.LITTLE scheduler/UI spikes without drifting against the DAC hardware clock.
- **Anti-Pop Recovery:** Underrun/recovery transitions apply a 128-frame smoothstep fade (`OUTPUT_ANTI_POP_FADE_FRAMES`), eliminating clicks on buffer exhaustion or device switches.
- **Zero-Leak Hot-Swap:** `HardwareDeviceSupervisor` resolves `"AUTO"` endpoints, builds replacement `OutputDeviceRenderer`s off `map-engine-clock`, atomically swaps only pre-opened handles, and sends displaced devices to `map-reaper`.

### 9.2 Microphone Capture, Auto-Ducking, Recording & Audio Taps

- **Multi-Input & Sidechain Ducking (`core/input_manager.rs`, `dsp/ducking.rs`):** Captures $N$ microphones (`AudioInput`) with lock-free SPSC ring latency capping, configurable `monitorDirect`, `includeInMix`, and RMS envelope sidechain auto-ducking (`DuckingConfig`: threshold dB, ducking attenuation dB, attack/release ramps) that smoothly ducks music while speaking.
- **11-Format Live Recording (`core/recording.rs`):** Taps any `AudioOutputSource` through an SPSC ring into `miniaudio-rec-writer`, encoding RIFF `.wav` (PCM16 / Float32), `.rf64` (PCM16 / Float32), Sony `.w64` (PCM16 / Float32), `.aiff` (BE PCM16), Apple `.caf` (BE PCM16 / BE Float32), or lossless `.wv` WavPack (`wavicle`) to filesystem paths, Android `content://` writable FDs, Web OPFS paths, or expandable in-memory `RecordingByteBuffer`.
- **Audio Taps (`core/tap.rs`, `lib/src/loader/tap_buffer*.dart`):** Attach push broadcast streams (`TapStreamConfig`, handled by `map-tap-dispatcher`) or zero-allocation pull circular ring buffers (`AudioPullTap`, drained on demand in Dart) from any of the 5 internal buses in `Float32` or `Int16` PCM.

### 9.3 Offline Single-Pass Analyzer (`dsp/analysis.rs`)

Runs on `AnalysisWorkerPool` (`ma-analysis-w*`, `ThreadPriority::Background` with inline saturation fallback):

- **`Bs1770LoudnessAnalyzer`:** Dual-stage K-weighting cascade (`1681.97 Hz` acoustic head high-shelf + RLB high-pass) feeding 100 ms blocks into an ITU-R BS.1770-4 400 ms dual-gated (`-70 LKFS` absolute, `-10 LU` relative) LUFS integrator, computing exact ReplayGain dB (`-18.0 LUFS` target) and linear peak in a single pass.
- **`AdaptiveWaveformAccumulator`:** Bounded-memory dynamic peak decimation generating fixed-resolution waveform envelopes (`AudioAnalysisResult.waveform`) regardless of track length.
- **Tags & Fingerprint:** Extracts ID3/Vorbis/MP4/FLAC/APE/WAV/AIFF (`COMT`)/DSF/DFF (`DIIN`/`COMT`/`ID3`)/Lyrics3 v1/v2 tags + cover art (`lofty 0.26`, `rust/src/metadata/`) and computes 120-second AcoustID fingerprints (`chromaprint-next`, `dsp/chromaprint_fast.rs`) in pure Rust.

---

## 10. Platform Bridges, Web WASM & Verification Suites

### 10.1 C11 Hardware Bridge (`rust/c_src/`)

`miniaudio_device_bridge.c` defines `MA_NO_DECODING`, `MA_NO_ENCODING`, `MA_NO_RESOURCE_MANAGER`, `MA_NO_NODE_GRAPH`, and `MA_NO_ENGINE`, compiling upstream `miniaudio.h` purely as a lightweight C11 HAL (`ma_context` + `ma_device`). It invokes Rust-provided `PcmRendererHeader` callbacks (`output_device_render_trampoline` and capture trampolines) directly from the OS audio thread without touching Dart or heap memory.

### 10.2 Android Native Integration (`rust/src/bridge/android/`)

- **`audio_devices.rs`:** Uses JNI `AudioManager.getDevices(...)` for human-friendly output/input names, sample rates, and built-in/Bluetooth/USB device types.
- **`uri_resolver.rs`:** Resolves `content://` (seekable file descriptors, non-seekable SAF/pipe FDs, writable FDs for recording), `android.resource://`, and APK `asset://` via NDK `AAssetManager` directly from Rust.

### 10.3 Web Multi-Threaded WASM (`rust/src/net/`, `rust/src/opfs/`, `lib/src/resolver/ws_stream_provider_web.dart`)

- Compiles `wasm32-unknown-unknown` with atomics, bulk-memory, and `SharedArrayBuffer` COOP/COEP headers (`wasm-pack`).
- Dedicated Web Worker runs `map-engine-clock`, pushing rendered audio frames through shared lock-free buffers into an `AudioWorkletProcessor`.
- `wasm_opfs.rs` implements synchronous Web-worker Origin Private File System reads/writes (`opfs/protocol.rs` path sanitization and traversal rejection) so relative/absolute paths on Web transparently read and record inside OPFS. `ws_stream_provider_web.dart` + `wasm_ureq.rs` bridge HTTP `Range` fetches and live WebSocket audio feeds cleanly from browser JS to Rust workers.

### 10.4 Verification Architecture & Test Suites

- **C HAL Tests:** `test/c/device_bridge_test.c` validates hardware enumeration, device lifecycle, null-backend rendering, and WASAPI/CoreAudio/ALSA stability directly against `miniaudio_device_bridge.c`.
- **Rust Unit & Integration Suites (`16` integration targets in `rust/Cargo.toml` + `41–42` library unit tests via `--lib` depending on OS `cfg`):** Cover concurrency/seqlock/priority (`sync_concurrency_test`), 3-plane `StreamBuffer` & `RingStorage` (`buffer_and_source_test`), HLS AES-128 & MPEG-TS (`hls_and_crypto_test`), codecs (`decoder_and_formats_test`), EQ/Reverb/Crossfeed/`SpatialPanner`+Orbit/Doppler (`dsp_and_spatial_test`), dual-deck lifecycle (`core_and_lifecycle_test`), telemetry deduplication (`telemetry_event_deduplication_test`), benchmarks (`benchmark_test`, `analysis_performance_test`, `track_switch_performance_test`), tri-plane & massive concurrency stress (`tri_plane_stress_test`, `massive_concurrency_stress_test`), seek matrix (`seek_buffer_matrix_test`), metadata coverage (`metadata_coverage_test`), RSS stability (`memory_and_resource_release_test`), and HTTP `Range` request minimization (`http_request_audit_test`).
- **Dart / Flutter Root Tests (`test/` + `test/engine/`):** End-to-end FFI tests, Native Assets hook & binary validator tests (`test/loader_and_hook_test.dart`, including Windows MSVC batch extraction), queue/FSM/400-track stress, taps, recording, equalizer/reverb/crossfeed/`SpatialPanner`, and Doppler spatial tests.
- **Example Apps & Tests:**
  - `example/`: 3-view **Studio Master Console** (`Studio Console`, `Audio Analyzer`, `Ingest & Buffer Matrix`) backed by widget, layout, stress, controller, and Android `integration_test` suites (`example/test/`, `example/integration_test/`).
  - `example_cli/`: Pure-Dart CLI (`devices`, `analyze`, `play`, `record`, `sfx`, `tap`, `shell` + `hud`) backed by parser and real subprocess CLI integration tests (`example_cli/test/`).
