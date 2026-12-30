<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/banner.svg" alt="miniaudio_player banner" width="100%" />
</p>

# <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/icons/icon.png" alt="miniaudio_player icon" width="40" height="40" align="center" /> miniaudio_player

[![pub package](https://img.shields.io/pub/v/miniaudio_player.svg?logo=dart&color=blue)](https://pub.dev/packages/miniaudio_player)
[![Demo](https://img.shields.io/badge/demo-online-blueviolet?logo=googlechrome&logoColor=white)](https://miniaudio_player.chomusuke.dev/)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/chomusuke-mk/miniaudio_player/blob/main/LICENSE)
[![Platform](https://img.shields.io/badge/platform-android%20|%20ios%20|%20macos%20|%20windows%20|%20linux%20|%20web-blue.svg)](https://pub.dev/packages/miniaudio_player)
[![Rust Engine & WASM](https://img.shields.io/badge/Engine-Rust%20%2B%20C11%20HAL%20%7C%20WebAssembly-0175C2.svg?logo=rust)](https://github.com/chomusuke-mk/miniaudio_player/blob/main/docs/ARCHITECTURE.md)
[![Donate (Buy me a coffee)](https://img.shields.io/badge/Donate-Buy%20me%20a%20coffee-orange?logo=buymeacoffee&logoColor=white)](https://www.buymeacoffee.com/chomusuke)
[![Donate (Ko-fi)](https://img.shields.io/badge/Donate-Ko--fi-yellow?logo=kofi&logoColor=white)](https://ko-fi.com/chomusuke_dev)

An **ultra-low-resource, high-performance cross-platform audio engine, queue orchestrator, DSP workstation, multi-bus recorder, and analyzer** for Flutter, Dart, and Web. Powered in **v4.0.0** by a pure-Rust real-time engine core (`miniaudio_player_rust` + Symphonia 0.6), a minimal C11 [`miniaudio`](https://miniaud.io/) hardware HAL, **`flutter_rust_bridge` v2**, and multi-threaded **WebAssembly (`SharedArrayBuffer` + Web Workers)**.

Engineered for smooth real-time playback, lock-free thread boundaries, zero duplicate RAM ownership, and zero UI jank by isolating decoding, DSP, mixing, and I/O off Flutter's UI thread.

---

## 📸 Studio Master Console (Hero Preview)

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/studio_console_hero.png" alt="miniaudio_player - Studio Master Console Overview" width="100%" />
</p>

<p align="center">
  🎮 <strong>Live Demo:</strong> <a href="https://miniaudio_player.chomusuke.dev/"><strong>https://miniaudio_player.chomusuke.dev/</strong></a>
</p>

<p align="center">
  <em>Studio Master Console (<a href="https://github.com/chomusuke-mk/miniaudio_player/tree/main/example"><code>example/</code></a>): unified workspace featuring the high-res waveform transport &amp; integrated Live OPFS Recorder, dual-deck Equal-Power/Linear crossfade queue, native RAM SFX pool, multi-device output/capture routing matrix, 10-band BPF spectrum visualizer &amp; stereo VU meters, full Dynamic DSP &amp; Spatial Mastering suite (2D <strong>Spatial Panner + Orbit</strong> &amp; ISO 266 10-band EQ), plus dedicated Single-Pass Analyzer and 3-Plane <code>StreamSession</code> Ingest Matrix views — alongside the headless pure-Dart <a href="https://github.com/chomusuke-mk/miniaudio_player/tree/main/example_cli"><code>miniaudio_cli</code></a> terminal studio.</em>
</p>

> 🎵 **Ecosystem & Showcase:** See [**Tachyon**](https://github.com/chomusuke-mk/tachyon) — a production cross-platform music player powered by `miniaudio_player` delivering studio-grade playback with **CPU < 0.5%** and **RAM < 10 MB** on Windows — and pair `miniaudio_player` with [**`media_session`**](https://pub.dev/packages/media_session) for an advanced, all-platform audio playback notification and OS media controls solution.

---

## 📑 Table of Contents

- [miniaudio\_player](#-miniaudio_player)
  - [📸 Studio Master Console (Hero Preview)](#-studio-master-console-hero-preview)
  - [📑 Table of Contents](#-table-of-contents)
  - [1. Features at a Glance](#1-features-at-a-glance)
  - [2. Performance \& Architecture](#2-performance--architecture)
    - [2.1 Real-Time Audio Signal \& DSP Chain](#21-real-time-audio-signal--dsp-chain)
    - [2.2 Single-Owner Actor \& Lock-Free Thread Boundaries](#22-single-owner-actor--lock-free-thread-boundaries)
    - [2.3 Canonical Tripartite Facade (`.action`, `.state`, `.stream`)](#23-canonical-tripartite-facade-action-state-stream)
  - [3. Platform Support Matrix](#3-platform-support-matrix)
  - [4. Supported Audio Formats](#4-supported-audio-formats)
    - [Decoding \& Playback](#decoding--playback)
    - [Live Real-Time Recording (`AudioFileFormat`)](#live-real-time-recording-audiofileformat)
  - [5. Getting Started](#5-getting-started)
    - [Installation](#installation)
    - [Required One-Time Initialization](#required-one-time-initialization)
    - [Web Setup (Required Cross-Origin Isolation Headers)](#web-setup-required-cross-origin-isolation-headers)
  - [6. Feature Guide: Code \& Screenshots](#6-feature-guide-code--screenshots)
    - [6.1 Universal Playback, Ingest \& Transport (`MiniaudioPlayer<T>` \& `AudioSource`)](#61-universal-playback-ingest--transport-miniaudioplayert--audiosource)
    - [6.2 Dual-Deck Queue, Crossfade \& Infinite Mix](#62-dual-deck-queue-crossfade--infinite-mix)
    - [6.3 Custom Audio Sources \& On-The-Fly Decryption (`CustomByteProvider`)](#63-custom-audio-sources--on-the-fly-decryption-custombyteprovider)
    - [6.4 64-Voice Polyphonic RAM SFX \& 3D Spatial Audio + Doppler](#64-64-voice-polyphonic-ram-sfx--3d-spatial-audio--doppler)
    - [6.5 Multi-Output Matrix, DJ CUE, Mic Auto-Ducking \& Zero-Leak Device Switching](#65-multi-output-matrix-dj-cue-mic-auto-ducking--zero-leak-device-switching)
    - [6.6 Real-Time Audio Taps (VoIP Pull Ring \& Broadcast Push Stream)](#66-real-time-audio-taps-voip-pull-ring--broadcast-push-stream)
    - [6.7 Multi-Format Lock-Free Live Recording (11 Formats, `RecordingByteBuffer` \& Web OPFS)](#67-multi-format-lock-free-live-recording-11-formats-recordingbytebuffer--web-opfs)
    - [6.8 Real-Time Reactive Visualizer \& Stereo VU Meters](#68-real-time-reactive-visualizer--stereo-vu-meters)
    - [6.9 Dynamic DSP \& Spatial Mastering Suite (EQ, Spatial Panner, Reverb, Crossfeed, Limiter \& Silence Skip)](#69-dynamic-dsp--spatial-mastering-suite-eq-spatial-panner-reverb-crossfeed-limiter--silence-skip)
      - [ISO 266 10-Band Parametric Equalizer](#iso-266-10-band-parametric-equalizer)
      - [Interactive DSP Module Cards](#interactive-dsp-module-cards)
      - [Mastering Quick-Toggle \& Stream Controls](#mastering-quick-toggle--stream-controls)
    - [6.10 Single-Pass Acoustic Analyzer (`BS.1770-4`, Waveform, Lofty \& Chromaprint)](#610-single-pass-acoustic-analyzer-bs1770-4-waveform-lofty--chromaprint)
      - [Extended Metadata Inspector (63 Typed Studio Fields, Chapters \& Lyrics)](#extended-metadata-inspector-63-typed-studio-fields-chapters--lyrics)
      - [Single-Pass Native Pipeline \& O(1)-RAM Optimizations](#single-pass-native-pipeline--o1-ram-optimizations)
    - [6.11 Ingest Matrix, 3-Plane `StreamSession` \& Downstream Decode](#611-ingest-matrix-3-plane-streamsession--downstream-decode)
    - [6.12 Flutter UI Integration (`StreamBuilder` \& Synchronous `O(1)` State)](#612-flutter-ui-integration-streambuilder--synchronous-o1-state)
    - [6.13 Playback Notifications \& OS Media Controls (`media_session`)](#613-playback-notifications--os-media-controls-media_session)
  - [7. Built with `miniaudio_player`: Tachyon Music Player](#7-built-with-miniaudio_player-tachyon-music-player)
  - [8. Contributing, License \& Powered-By Stack](#8-contributing-license--powered-by-stack)
    - [License \& Third-Party Libraries](#license--third-party-libraries)

---

## 1. Features at a Glance

- 🎛️ **Unified Dual-Deck `MiniaudioPlayer<T>` Engine**: Single canonical API handling music decks (_Deck A_ & _Deck B_), Equal-Power ($\cos / \sin$) & Linear crossfading (`CrossfadeConfig`), monotonic 64-bit track ID reordering (`reorderByIds`), non-destructive Fisher-Yates shuffle, loop modes (`LoopMode.off`, `.one`, `.all`), per-deck ReplayGain isolation, and Infinite Mix auto-replenishment (`InfiniteMixConfig` + `stream.needMoreTracks`).
- 🌐 **Multi-Threaded WebAssembly Runtime**: Runs the Rust audio engine, decoders, worker pools, and OPFS/memory recording in background Web Workers (`SharedArrayBuffer` + Atomics) driving Web Audio without blocking Flutter UI frames.
- 🔐 **Custom Sources & Zero-Disk Decryption (`CustomByteProvider`)**: Stream encrypted, DRM-protected, or custom storage sources asynchronously from Dart without writing decrypted bytes to temporary disk files.
- 🌊 **3-Plane `StreamSession` & Multi-Lane `IoWorkerPool`**: Splits every source into pinned container headers (`Head`), sliding circular audio ring (`Body`), and sparse tag/chapter/art storage (`Sparse`) with 3-phase progressive HTTP coalescing, HLS + **AES-128-CBC** decryption + **MPEG-TS** demuxing, and ICY live metadata.
- 🔊 **Rust SIMD DSP Workstation**: 10-band ISO 266 DF2T parametric equalizer, preamp, dedicated 2D circular **Spatial Panner** with autonomous **Orbit** (`SpatialPanner`, smoothed ILD/ITD + rear dampening), Freeverb algorithmic reverb (6 presets), Bauer BS2B headphone crossfeed, stereo widener, mono downmix, stereo balance, Rubato + Sonic speed/pitch shifting, smart silence skipping FSM, per-deck ReplayGain, and soft-knee brickwall true-peak limiter.
- 💥 **64-Voice Polyphonic RAM Effects & 3D Doppler**: Pinned or LRU-bounded SFX pool (`VoicePoolRt`) with `DspRouting` (`inherit`, `isolate`, `bypass`), `VoiceStealingPolicy`, randomization jitter, and 3D listener/emitter Doppler kinematics.
- 🎧 **5-Bus Matrix, DJ CUE, Real-Time PCM Taps & 11-Format Recording**: Stream to concurrent outputs across `all`, `musicMix`, `activeTrack`, `standbyTrack`, and `voiceOnly`; tap live audio into Dart via `watchAudioBus` or zero-allocation `openAudioTapBuffer` (VoIP/calls); record in real time to **WAV**, **RF64**, **Wave64**, **AIFF**, **CAF**, and lossless compressed **WavPack (`.wv`)**.
- 📊 **Single-Pass Acoustic Analyzer (`BS.1770-4`, Waveform, Lofty, Chromaprint)**: Extract codec telemetry (< 1 ms), EBU R128 loudness & ReplayGain, bounded O(1)-RAM RMS waveforms, ID3v2 chapters/artwork, and Chromaprint fingerprints in one decode pass.
- 🔄 **Orthogonal Tripartite API (`.action`, `.state`, `.stream`)**: Strict separation between non-blocking async commands (`action`), O(1) synchronous snapshots (`state`), and granular broadcast streams (`stream`).

---

## 2. Performance & Architecture

### 2.1 Real-Time Audio Signal & DSP Chain

```text
┌────────────────────────────────────────────────────────────────────────────────────────┐
│                           Decoded PCM Frames (Deck A / Deck B)                         │
└───────────────────────────────────────────┬────────────────────────────────────────────┘
                                            │
                                            ▼
                    ┌───────────────────────────────────────────────┐
                    │ 1. Decode Worker (map-decoder):               │
                    │    SilenceDetector -> ChannelMatrix ->        │
                    │    Rubato Resampler -> rtrb SPSC Ring         │
                    └───────────────────────┬───────────────────────┘
                                            │
                                            ▼
                    ┌───────────────────────────────────────────────┐
                    │ 2. Per-Deck Renderer (map-engine-clock):      │
                    │    Sonic Time-Stretch -> Anti-Pop Fade ->     │
                    │    Per-Deck ReplayGain -> Crossfade Mix       │
                    └───────────────────────┬───────────────────────┘
                                            │
                                            ▼
                    ┌───────────────────────────────────────────────┐
                    │ 3. Music DSP (post-crossfade):                │
                    │    Preamp -> 10-Band ISO 266 DF2T EQ ->       │
                    │    Stereo Widener -> Spatial Panner + Orbit ->│
                    │    Freeverb -> BS2B Crossfeed -> Mono ->      │
                    │    Balance -> Master Music Volume             │
                    └───────┬───────────────────────────────┬───────┘
                            │                               │
                            ▼                               ▼
              [scratch_music Bus]             ┌─────────────────────────────┐
              (Pure Music Tap)                │ 4. Mic AutoDucker +         │
                                              │    ManualDucker + 64-Voice  │
                                              │    RAM SFX (3D / Doppler)   │
                                              │    via SimdMixer (AVX2/NEON)│
                                              └──────────────┬──────────────┘
                                                             │
                                                             ▼
                                              ┌─────────────────────────────┐
                                              │ 5. Soft-Knee Master Limiter │
                                              └──────────────┬──────────────┘
                                                             │
                                                             ▼
┌────────────────────────────────────────────────────────────────────────────────────────┐
│  OutputManager::dispatch (5 Buses: All • MusicMix • ActiveTrack • StandbyTrack • Voice)│
│  ├─► Hardware Endpoints (rtrb SPSC -> C11 HAL)   ├─► AudioTaps (Push / Zero-Alloc Pull)│
│  ├─► LiveRecorder (WAV/RF64/W64/AIFF/CAF/WavPack)└─► 10-Band BPF Visualizer (Seqlock)  │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

### 2.2 Single-Owner Actor & Lock-Free Thread Boundaries

```text
┌────────────────────────────────────────────────────────────────────────────────────────┐
│                              Flutter UI / Dart Main Isolate                            │
│  • flutter_rust_bridge v2 async commands (.action) & reactive telemetry (.stream)      │
│  • Zero-alloc direct C-ABI / WASM poll for VoIP AudioTapBuffer                         │
└──────────────────────────┬─────────────────────────────────────▲───────────────────────┘
                           │ Non-blocking channels               │ Atomics, Seqlock &
                           ▼                                     │ StreamSink Events
┌──────────────────────────────────────────────┐   ┌─────────────┴───────────────────────┐
│   Non-RT Control & I/O Plane                 │   │  Single-Owner RT Actor              │
│  • IoWorkerPool (1x local + 4x net coalesce) │──►│  • map-engine-clock thread          │
│  • ControlCoordinator & HwDeviceSupervisor   │   │  • MusicManager, EffectsManager,    │
│  • map-tap-dispatcher & map-reaper teardown  │   │    InputManager, DspProcessor       │
└──────────────────────────────────────────────┘   └─────────────┬───────────────────────┘
                                                                 │ rtrb SPSC Rings
                                                                 ▼
                                                   ┌─────────────────────────────────────┐
                                                   │ OS HAL (miniaudio_device_bridge.c)  │
                                                   │ WASAPI • CoreAudio • Pulse/ALSA •   │
                                                   │ AAudio/OpenSL • WebAudio Workers    │
                                                   └─────────────────────────────────────┘
```

### 2.3 Canonical Tripartite Facade (`.action`, `.state`, `.stream`)

| Facade Domain | Component Type    | Execution                  | Primary Responsibilities                                                                                                                                                                                                                                      |
| :------------ | :---------------- | :------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **`.action`** | `PlayerAction<T>` | Asynchronous (`Future<T>`) | Serialized queue lane (`setQueue`, `append`, `reorderByIds`, `play`, `next`, `previous`) + non-blocking RT lane (`pause`, `stop`, `seek`, DSP controls, `playEffect`, hardware routing, recording, audio taps).                                               |
| **`.state`**  | `PlayerState<T>`  | Synchronous ($O(1)$)       | Lock-free Dart snapshot updated strictly from native events: `playbackState`, `position`, `duration`, `buffer`, `queue`, `audioInfo`, `metadata`, `spatialPanner`, `visualizer`, `outputs`, `inputs`, `isRecording`, `recordedDuration`, `allocatedRamBytes`. |
| **`.stream`** | `PlayerStream<T>` | Reactive (`Stream<T>`)     | Fine-grained broadcast streams (`playbackState`, `position`, `buffer`, `queue`, `metadata`, `spatialPanner`, `visualizer`, `needMoreTracks`, `isRecording`, `isDuckingActive`, `errors`, etc.).                                                               |

📖 For the full system topology, thread roster, and sliding-window formulas, see the [**Architecture Guide**](https://github.com/chomusuke-mk/miniaudio_player/blob/main/docs/ARCHITECTURE.md).

---

## 3. Platform Support Matrix

| Audio Engine Capability                                    |      Android [^1]       | Windows [^2] |            Linux             | iOS [^4]  | macOS [^4] |                      Web [^3]                      |
| :--------------------------------------------------------- | :---------------------: | :----------: | :--------------------------: | :-------: | :--------: | :------------------------------------------------: |
| **OS Audio Backend**                                       |   AAudio / OpenSL ES    |    WASAPI    | PulseAudio / PipeWire / ALSA | CoreAudio | CoreAudio  |              WASM + WebAudio Workers               |
| **Local Files, URIs & `asset://` Playback**                |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     | ✅ (OPFS paths, `asset://`, `data:`, `blob:`, RAM) |
| **HTTP/HTTPS `Range`, ICY Radio & HLS (`AES-128`)**        |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |
| **Custom Pull Streams & DRM (`CustomByteProvider`)**       |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |
| **Dual-Deck Queue, Crossfade & Infinite Mix**              |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |
| **10-Band EQ, Spatial Panner, Freeverb, BS2B & Limiter**   |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |
| **64-Voice Polyphonic SFX & 3D Doppler**                   |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |
| **5-Bus Output Matrix & Auto-Ducking Capture**             |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |
| **Real-Time Audio Taps (Push & Zero-Alloc Pull)**          |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |
| **11-Format Recording (Disk / `RecordingByteBuffer`)**     | ✅ (incl. `content://`) |      ✅      |              ✅              |    ✅     |     ✅     |              ✅ (OPFS paths / Memory)              |
| **Single-Pass Analyzer (`BS.1770-4`, Lofty, Chromaprint)** |           ✅            |      ✅      |              ✅              |    ✅     |     ✅     |                         ✅                         |

[^1]: **Android**: C11 hardware bridge + Rust JNI/NDK integration with `ANDROID_STL=c++_shared`, 16 KB page alignment support, and AAudio state-change wait guard. `AudioManager` device enumeration, `content://` (seekable FDs, progressive non-seekable pipes/SAF streams, and writable FDs for recording), `android.resource://`, and APK `asset://` (`AAssetManager`, falling back to `rootBundle.load` only if missing from the APK) all resolve natively in Rust without needing a Kotlin plugin. Microphone input capture (`setInputs` / `addInput`) requires declaring `android.permission.RECORD_AUDIO` and granting runtime microphone permission.

[^2]: **Windows**: Uses WASAPI low-latency shared endpoints via `miniaudio.h`.

[^3]: **Web**: Multi-threaded `wasm32` WebAssembly using `SharedArrayBuffer` + Atomics and Rust-direct Origin Private File System (OPFS) access: relative and absolute paths without a URI scheme resolve automatically to OPFS for playback, analysis, SFX, local HLS, and 11-format live recording (or throw `MapResult.errorUnsupported` when OPFS is unavailable in the browser context).

[^4]: **iOS & macOS**: Uses CoreAudio via `miniaudio.h` (CoreAudio HAL on macOS lists all hardware endpoints; `AVAudioSession` on iOS enumerates active `currentRoute` ports and delegates output routing to iOS). Microphone capture (`setInputs` / `addInput`) requires `NSMicrophoneUsageDescription` in `Info.plist`, runtime approval on iOS, and `com.apple.security.device.audio-input` in macOS App Sandbox entitlements.

---

## 4. Supported Audio Formats

### Decoding & Playback

| Category                      | Formats / Containers                                                                               | Native Engine / Crate                                                    |
| :---------------------------- | :------------------------------------------------------------------------------------------------- | :----------------------------------------------------------------------- |
| **Lossy Compressed**          | `.mp3`, `.mp2`, `.mp1`, `.ogg` (Vorbis), `.opus`, `.aac`, `.m4a` (AAC), ADTS                       | `symphonia 0.6`, `symphonia-opus`, `rusty_aac`                           |
| **Lossless Compressed**       | `.flac`, `.ape` (Monkey's Audio), `.wv` (WavPack), `.m4a` (ALAC), `.oga`                           | `symphonia 0.6`, `ape-decoder`, `wavicle`                                |
| **Uncompressed & Hi-Res PCM** | `.wav`, `.aif`, `.aiff`, `.aifc`, `.caf`, `RF64`, `RIFX`, `W64`, `BWF`                             | `symphonia 0.6`, `ExtendedPcmReader`                                     |
| **Direct Stream Digital**     | `.dsf` (DSD64+), `.dff` (Philips DSDIFF uncompressed)                                              | Custom `DsfReader` / `DffReader` (`lofty 0.26` metadata)                 |
| **Multimedia & Streaming**    | `.webm`, `.mkv`, `.mka`, `.m3u8` (HLS + **AES-128-CBC** + **MPEG-TS**), `icy://` Shoutcast/Icecast | `symphonia 0.6`, `m3u8-rs`, `aes` + `cbc`, custom MPEG-TS & ICY demuxers |

### Live Real-Time Recording (`AudioFileFormat`)

| Container                | `AudioFileFormat` Presets                                | Notes                                              |
| :----------------------- | :------------------------------------------------------- | :------------------------------------------------- |
| **RIFF WAV (`.wav`)**    | `wav` (PCM 16), `wavFloat32` (Float 32)                  | Standard compatibility (up to 4 GiB RIFF limit)    |
| **RF64 WAV (`.rf64`)**   | `rf64` (PCM 16), `rf64Float32` (Float 32)                | 64-bit `RF64`/`ds64` chunk (>4 GiB recordings)     |
| **Sony Wave64 (`.w64`)** | `w64` (PCM 16), `w64Float32` (Float 32)                  | 64-bit GUID headers (>4 GiB recordings)            |
| **AIFF (`.aiff`)**       | `aiff` (Big-Endian PCM 16)                               | Studio IFF/AIFF container                          |
| **Apple CAF (`.caf`)**   | `caf` (BE PCM 16), `cafFloat32` (BE Float 32)            | 64-bit `caff`/`lpcm` container (>4 GiB recordings) |
| **WavPack (`.wv`)**      | `wavPack` (Lossless 16), `wavPackFloat32` (Lossless F32) | Streaming lossless block compression (`wavicle`)   |

---

## 5. Getting Started

### Installation

```bash
flutter pub add miniaudio_player
```

Or for pure Dart console/server targets:

```bash
dart pub add miniaudio_player
```

### Required One-Time Initialization

Because v4.0.0 executes on a compiled Rust core via `flutter_rust_bridge`, call `await MiniaudioPlayer.ensureInitialized();` **once** before instantiating any `MiniaudioPlayer`:

```dart
import 'package:flutter/widgets.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();

  // Required once before creating any MiniaudioPlayer instance.
  await MiniaudioPlayer.ensureInitialized();

  // Optional: configure logging verbosity and buffer lookahead targets.
  MiniaudioPlayer.config(
    logLevel: MiniaudioLogLevel.warning,
    bufferLocalDuration: const Duration(seconds: 30),
    bufferNetworkDuration: const Duration(seconds: 30),
  );

  runApp(const MyApp());
}
```

### Web Setup (Required Cross-Origin Isolation Headers)

On **Flutter Web**, `miniaudio_player` uses multi-threaded WebAssembly (`SharedArrayBuffer` + Atomics + Web Workers). Serve your development and production pages with these HTTP headers:

```http
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

_(You may also use `Cross-Origin-Embedder-Policy: credentialless` in Chromium/Firefox if loading third-party streams without CORP headers.)_

```bash
flutter run -d chrome \
  --web-header=Cross-Origin-Opener-Policy=same-origin \
  --web-header=Cross-Origin-Embedder-Policy=require-corp
```

---

## 6. Feature Guide: Code & Screenshots

### 6.1 Universal Playback, Ingest & Transport (`MiniaudioPlayer<T>` & `AudioSource`)

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/playback_engine.png" alt="High-Res Audio Playback Engine with Waveform Seekbar, Buffer Window, Varispeed Controls, and Live OPFS Recorder" width="680" />
  <br />
  <em><strong>High-Res Audio Playback Engine:</strong> live RMS waveform seekbar with sliding network buffer window, Sonic speed/pitch/volume controls, and embedded Live OPFS Recorder strip.</em>
</p>

Every media source resolves cleanly through `AudioSource<T>`—supporting native file paths, `file://` URIs, **automatic Web OPFS resolution for relative/absolute paths** (`O(1)` RAM streaming & seek; optional `opfs://` prefix is stripped with an `[INFO]` log), Flutter `asset://` / `package:` bundles (resolved **directly on disk** on Linux/Windows/macOS/iOS or via **NDK `AAssetManager`** on Android for zero-copy $O(1)$ RAM, falling back to `rootBundle.load` only when unbundled such as in `flutter test` or DevFS hot reload, and streamed over HTTP on Web), `Uint8List` / `data:` / `blob:` URIs, Android `content://` (including progressive non-seekable streams) & `android.resource://`, HTTP/HTTPS byte-range streaming, ICY live radio, and HLS `.m3u8` (including encrypted AES-128-CBC segments):

> **Web path rules:** On Web, relative and absolute paths without a URI scheme (e.g. `'/temporal/sistema/test/1.wav'`, `'temporal/sistema/test/1.wav'`, or `'1.wav'`) resolve automatically to OPFS (`'/temporal/sistema/test/1.wav'` and `'temporal/sistema/test/1.wav'` point to the same file, distinct from `'1.wav'`). Bundled Flutter assets must always use `asset://` or `package:`. Playback/analysis validates OPFS segment names strictly (`MapResult.errorInvalidArgs` on invalid names) and throws `MiniaudioPlayerException` (`MapResult.errorUnsupported`) if OPFS is unavailable in the browser context.

```dart
final player = MiniaudioPlayer<String>();

await player.action.setQueue([
  // 1. Local file path (Native) OR OPFS file path (Web, e.g. 'temporal/sistema/test/1.wav' / '/1.wav')
  AudioSource('/path/to/song.flac', data: 'Local Hi-Res'),

  // 2. Flutter asset bundle (disk / NDK AAssetManager fast-path first, rootBundle.load fallback)
  AudioSource('asset://assets/music/theme.wav', data: 'Bundle Asset'),

  // 3. In-memory bytes (ownership transfers directly to Rust)
  AudioSource(decryptedBytes, data: 'In-Memory RAM'),

  // 4. Remote HTTP/HTTPS VOD with custom headers
  AudioSource(
    'https://example.com/audio/track.opus',
    headers: {'Authorization': 'Bearer YOUR_TOKEN'},
    data: 'Remote Opus',
  ),

  // 5. HLS (.m3u8 AES-128-CBC / MPEG-TS) or Shoutcast/Icecast live radio
  AudioSource('https://radio.example.com/live.m3u8', data: 'HLS Radio'),
]);

await player.action.play();

// Instant RT transport & Sonic speed/pitch controls
await player.action.setVolume(0.9);
await player.action.setRate(1.15);
await player.action.setPitch(1.0);
await player.action.seek(const Duration(seconds: 45));
await player.action.pause();
await player.action.stop();
```

---

### 6.2 Dual-Deck Queue, Crossfade & Infinite Mix

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/playlist_queue.png" alt="Dynamic Playlist Queue with Equal-Power Crossfade Curve, Auto/Manual Transition Durations, and Monotonic Track IDs" width="680" />
  <br />
  <em><strong>Dynamic Playlist Queue &amp; Transitions:</strong> dual-deck crossfade curve selector (<code>Equal Power</code> / <code>Linear</code>), independent auto and manual crossfade durations, monotonic <code>ID #</code> badges, and drag-reorderable local/network sources.</em>
</p>

`MiniaudioPlayer<T>` orchestrates _Deck A_ and _Deck B_ natively in Rust with gapless transitions, Equal-Power ($\cos / \sin$) or Linear crossfades, monotonic 64-bit track ID reordering, Fisher-Yates shuffle, and reactive queue auto-refill:

```dart
final engine = MiniaudioPlayer<TrackModel>(
  config: const PlayerConfig(
    crossfade: CrossfadeConfig(
      autoDuration: Duration(seconds: 5),      // End-of-track automatic overlap
      manualDuration: Duration(milliseconds: 300), // Smooth manual skip overlap
      curve: CrossfadeCurve.equalPower,
    ),
  ),
  queue: [
    AudioSource('/music/track1.flac', data: track1, replayGainDb: -1.4, replayPeak: 0.96),
    AudioSource('https://example.com/track2.mp3', data: track2),
  ],
);

await engine.action.play();
await engine.action.next();

// Deterministic queue reordering using monotonic IDs assigned by Rust
final reversedIds = engine.state.queue.map((e) => e.id!).toList().reversed.toList();
await engine.action.reorderByIds(reversedIds);

await engine.action.setShuffle(true);
await engine.action.setLoopMode(LoopMode.all);

// Infinite Mix auto-replenishment before the queue runs dry
engine.stream.needMoreTracks.listen((event) async {
  final nextBatch = await fetchRecommendations(remaining: event.remainingTracks);
  await engine.action.append(nextBatch);
});
await engine.action.setInfiniteMix(const InfiniteMixConfig(
  enabled: true,
  remainingTracksThreshold: 3,
));
```

---

### 6.3 Custom Audio Sources & On-The-Fly Decryption (`CustomByteProvider`)

Extend [`CustomByteProvider`](https://github.com/chomusuke-mk/miniaudio_player/blob/main/lib/src/loader/custom_byte_provider.dart) to pull encrypted, DRM-protected, or proprietary media streams cleanly into Rust without ever creating unencrypted temporary files on disk:

```dart
class EncryptedChunkProvider extends CustomByteProvider {
  EncryptedChunkProvider(this.encryptedFile, this.key);

  final File encryptedFile;
  final Uint8List key;
  RandomAccessFile? _raf;

  @override
  final int streamId = 1001;

  @override
  int? get totalBytes => encryptedFile.lengthSync();

  @override
  bool get isSeekable => true;

  @override
  Future<Uint8List> readBytes(int offset, int length) async {
    _raf ??= await encryptedFile.open(mode: FileMode.read);
    await _raf!.setPosition(offset);
    final cipher = await _raf!.read(length);
    return decryptAesCtrInMemory(cipher, offset, key);
  }

  @override
  Future<void> close() async {
    await _raf?.close();
    _raf = null;
  }
}

final provider = EncryptedChunkProvider(File('/storage/protected.enc'), secretKey);
await player.action.setQueue([AudioSource(provider)]);
await player.action.play();
```

---

### 6.4 64-Voice Polyphonic RAM SFX & 3D Spatial Audio + Doppler

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/effects.png" alt="Native RAM Sound Effects Pool showing Rust Memory Footprint, Reload/Unload Controls, and Instant SFX Triggers" width="392" />
  <br />
  <em><strong>Native RAM Sound Effects &amp; Memory Pool:</strong> live Rust decoded sample footprint (<code>137.8 KB RAM</code>), Reload / Unload All lifecycle controls, and instant polyphonic trigger pads.</em>
</p>

Manage up to 64 simultaneous voices with zero Dart heap duplication (`pinned` RAM vs LRU eviction budget `maxRamBytes`), per-voice `DspRouting`, pitch/volume randomization jitter, and live 3D emitter/listener Doppler shift:

```dart
final sfxPlayer = MiniaudioPlayer<void>(
  effects: [
    AudioEffect(
      id: 'laser',
      source: AudioSource(laserBytes), // Moved straight to Rust RAM
      pinned: true,
    ),
    AudioEffect(
      id: 'footstep',
      source: AudioSource('/assets/sfx/step.wav'),
      maxPolyphony: 8,
    ),
  ],
  config: const PlayerConfig(
    maxVoices: 64,
    maxRamBytes: 50 * 1024 * 1024, // 50 MB LRU budget for non-pinned SFX
    voiceStealingPolicy: VoiceStealingPolicy.lowestPriority,
  ),
);

await sfxPlayer.action.setListener(const SpatialListener(
  position: Vector3.zero,
  forward: Vector3.forward,
));

final Voice voice = await sfxPlayer.action.playEffect(
  'laser',
  config: const EffectConfig(
    volume: 0.85,
    pitchJitter: 0.08,
    dspRouting: DspRouting.isolate,
    spatial: SpatialEmitter(
      position: Vector3(4.0, 0.0, -2.0),
      velocity: Vector3(-12.0, 0.0, 0.0), // Doppler pitch shift
    ),
  ),
);

await voice.setEmitter(const SpatialEmitter(
  position: Vector3(1.5, 0.0, -1.0),
  velocity: Vector3(-12.0, 0.0, 0.0),
));
```

---

### 6.5 Multi-Output Matrix, DJ CUE, Mic Auto-Ducking & Zero-Leak Device Switching

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/hardware_routing.png" alt="Audio Hardware Routing Matrix with Multi-Select Playback Outputs, Bus Assignment, and Capture Inputs with Live dBFS Level" width="640" />
  <br />
  <em><strong>Audio Hardware Routing Matrix:</strong> multi-select playback output endpoints routed to independent buses (<code>All Mix</code>, <code>Music Only</code>, <code>Active</code>, <code>Standby</code>, <code>Voice</code>) alongside multi-capture microphone inputs with live dBFS RMS monitoring and per-input auto-ducking settings.</em>
</p>

Route concurrent playback endpoints across any of 5 independent audio buses (`all`, `musicMix`, `activeTrack`, `standbyTrack` for DJ CUE pre-listening, and `voiceOnly`), mix multiple microphone inputs with live-edge latency capping & RMS sidechain auto-ducking, and enable zero-leak hardware switching:

> **Microphone capture permissions (`setInputs` / `addInput`):**
>
> - **Android:** Declare `<uses-permission android:name="android.permission.RECORD_AUDIO" />` in `AndroidManifest.xml` and request runtime permission (e.g. via [`permission_handler`](https://pub.dev/packages/permission_handler)) before activating an input device.
> - **iOS:** Add `NSMicrophoneUsageDescription` to `ios/Runner/Info.plist` and request runtime permission (with `permission_handler`, Swift Package Manager enables `PERMISSION_MICROPHONE` automatically from `Info.plist`; CocoaPods requires `PERMISSION_MICROPHONE=1` in `Podfile`). Also note `miniaudio.h` enumerates only the active `AVAudioSession.currentRoute` ports and delegates output routing to iOS.
> - **macOS:** Add `NSMicrophoneUsageDescription` to `macos/Runner/Info.plist`, plus `<key>com.apple.security.device.audio-input</key><true/>` to `macos/Runner/DebugProfile.entitlements` and `Release.entitlements` when App Sandbox is enabled.

```dart
final outputs = await MiniaudioPlayer.getOutputDevices();
final headphones = outputs.firstWhere((d) => !d.isAuto, orElse: () => outputs.first);

await player.action.setOutputs({
  const AudioOutput(deviceId: 'AUTO', source: AudioOutputSource.all),
  AudioOutput(deviceId: headphones.id, source: AudioOutputSource.standbyTrack), // DJ CUE
});

await player.action.setInputs({
  const AudioInput(
    deviceId: 'AUTO',
    config: AudioInputConfig(
      gain: 1.2,
      monitorDirect: true,
      ducking: DuckingConfig(
        enabled: true,
        duckingDb: -14.0,
        thresholdDb: -30.0,
        attackMs: 30.0,
        holdMs: 250.0,
        releaseMs: 400.0,
      ),
    ),
  ),
});

// Prevent acoustic leakage onto speakers when unplugging headphones
await player.action.setPauseOnDeviceChange(true);

// Temporarily duck music for an OS focus event or timed prompt without touching user volume
await player.action.setDucking(true, duckingDb: -12.0, duration: const Duration(seconds: 2));
```

---

### 6.6 Real-Time Audio Taps (VoIP Pull Ring & Broadcast Push Stream)

Extract live PCM frames directly from any audio bus (`voiceOnly`, `musicMix`, `all`, etc.) for **calls / VoIP**, external streaming, or custom DSP—either via reusable zero-allocation C-ABI/WASM ring memory (`AudioTapBuffer`) or coalesced broadcast streams (`watchAudioBus`):

```dart
// Mode A: Zero-allocation Pull ring buffer (ideal for low-latency VoIP / calls)
final AudioTapBuffer micTap = await player.action.openAudioTapBuffer(
  source: AudioOutputSource.voiceOnly,
  format: AudioTapFormat.pcm16,
  capacityFrames: 1024,
);

// Inside your call transmit loop (writes into pre-allocated pinned native/WASM memory):
final framesRead = micTap.poll(maxFrames: 480);
if (framesRead > 0) {
  final byteCount = framesRead * micTap.channels * AudioTapFormat.pcm16.bytesPerSample;
  sendVoipPacket(micTap.bytesView.sublist(0, byteCount));
}
await micTap.close();

// Mode B: Shared broadcast Push stream (coalesced per frameDuration window)
final sub = player.action
    .watchAudioBus(
      source: AudioOutputSource.musicMix,
      format: AudioTapFormat.float32,
      frameDuration: const Duration(milliseconds: 20),
    )
    .listen((AudioPcmChunk chunk) {
  consumeFloatSamples(chunk.samplesF32, sampleRate: chunk.sampleRate);
});
```

---

### 6.7 Multi-Format Lock-Free Live Recording (11 Formats, `RecordingByteBuffer` & Web OPFS)

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/recording.png" alt="Live OPFS Recorder Strip with Format Selector, Bus Routing, OPFS Toggle, Download, Play, and Delete Controls" width="680" />
  <br />
  <em><strong>Live OPFS &amp; Multi-Format Recorder:</strong> select any of 11 encoding formats (<code>WAV 16</code>, <code>RF64</code>, <code>W64</code>, <code>AIFF</code>, <code>CAF</code>, lossless <code>WavPack</code>), choose the target audio bus (<code>All Mix</code> / <code>Music Only</code> / etc.), toggle Web OPFS persistence, and inspect, download, replay, or delete completed takes.</em>
</p>

Record selectively from any `AudioOutputSource` bus on dedicated Rust threads or async Dart sinks across **11 formats** (`wav`, `wavFloat32`, `rf64`, `rf64Float32`, `w64`, `w64Float32`, `aiff`, `caf`, `cafFloat32`, `wavPack`, `wavPackFloat32`), with automatic header back-patching on `stopRecording()` or `dispose()`:

> **Web OPFS recording & browser support:** On Web, passing any relative or absolute path without a URI scheme (or the unnecessary legacy `opfs://` prefix, which emits an `[INFO]` notice and is stripped from `RecordingResult.path`) writes directly to OPFS and auto-sanitizes invalid segment characters to prevent `InvalidName` errors (`'/temporal/sistema/test/1.wav'` and `'temporal/sistema/test/1.wav'` resolve to canonical OPFS path `'temporal/sistema/test/1.wav'`, whereas `'1.wav'` writes to OPFS root). If the current browser or non-secure context does not support OPFS, `startRecording` throws `MiniaudioPlayerException` (`MapResult.errorUnsupported`)—pass `MemoryRecordingBuffer()` for guaranteed cross-browser capture.

```dart
// 1. Native disk recording (paths, file:// URIs, Android content:// FDs)
//    OR automatic Web OPFS recording ('/temporal/sistema/test/1.wv' -> res.path == 'temporal/sistema/test/1.wv')
await player.action.startRecording(
  '/temporal/sistema/test/clean_set_recording.wv',
  format: AudioFileFormat.wavPack, // Lossless .wv (also wav, rf64, w64, aiff, caf)
  source: AudioOutputSource.musicMix,
);
final RecordingResult res = await player.action.stopRecording();

// RecordingResult helpers (O(1)-RAM browser download, direct playback, byte read, cleanup):
await res.download(); // Triggers browser download from OPFS / memory buffer on Web
await player.action.load(res.toAudioSource()); // Replay directly (valid in both Web OPFS & Native)
await res.delete();

// 2. Cross-platform async FIFO buffer (guaranteed fallback when browser lacks OPFS, encryption, or uploads)
final memBuffer = MemoryRecordingBuffer();
await player.action.startRecordingToBuffer(
  memBuffer,
  format: AudioFileFormat.cafFloat32,
  source: AudioOutputSource.all,
);
final RecordingResult memRes = await player.action.stopRecording();
final Uint8List finalizedAudio = await memRes.readBytes();
```

---

### 6.8 Real-Time Reactive Visualizer & Stereo VU Meters

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/spectrum_visualizer.png" alt="Real-Time Reactive 10-Band ISO 266 Spectrum Visualizer with Peak Hold, Bus Selector, 0% Idle CPU Toggle, and Stereo Peak/RMS VU Meters" width="640" />
  <br />
  <em><strong>Real-Time Reactive Visualizer &amp; Stereo VU Meters:</strong> on-demand 10-band DF2T bandpass filter bank (<code>31 Hz</code>–<code>16 kHz</code>) with peak-hold markers, source bus selector, <code>0% Idle CPU</code> bypass toggle, and dual L/R Stereo Peak/RMS meters.</em>
</p>

An on-demand 10-band DF2T filter bank matching ISO 266 octave center frequencies (`31 Hz`–`16 kHz`) publishes normalized spectrum bars plus stereo Peak/RMS telemetry via lock-free `CachePaddedSeqlock` from any selected bus:

```dart
await player.action.setVisualizerSource(AudioOutputSource.all);
await player.action.setVisualizerEnabled(true);

player.stream.visualizer.listen((VisualizerData data) {
  final List<double> bands = data.bands; // 10 normalized levels (0.0 .. 1.0)
  final double rms = data.rms;
  final double peak = data.peak;
  final double left = data.left;
  final double right = data.right;
});
```

---

### 6.9 Dynamic DSP & Spatial Mastering Suite (EQ, Spatial Panner, Reverb, Crossfeed, Limiter & Silence Skip)

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/dynamic_dsp_spatial_mastering.png" alt="Dynamic DSP and Spatial Mastering Console showing Top Quick Toggles, Silence Skipper, BS2B Crossfeed, Stereo Widener, Algorithmic Reverb, 2D Spatial Panner with Orbit, and 10-Band ISO 266 Equalizer" width="100%" />
  <br />
  <em><strong>Dynamic DSP &amp; Spatial Mastering Console:</strong> unified real-time mastering rack combining quick-toggle stages, Dynamic Metadata Event Stream, Smart Silence Skipping, Bauer BS2B Crossfeed, Mid/Side Stereo Widener, Freeverb Algorithmic Reverb, 2D Circular Spatial Panner with Orbit, and the 10-band ISO 266 DF2T Equalizer.</em>
</p>

Shape every frequency band, 2D musical soundstage (`SpatialPanner` + Orbit), acoustic reverb space, headphone crossfeed stage, ReplayGain mode, brickwall limiter, and silence skipper in real time without glitches or allocations:

#### ISO 266 10-Band Parametric Equalizer

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/equalizer.png" alt="ISO 266 10-Band Direct Form II Transposed Equalizer Curve with Rock Preset and Gain Sliders from 31 Hz to 16 kHz" width="720" />
  <br />
  <em><strong>ISO 266 10-Band Equalizer:</strong> Direct Form II Transposed peaking &amp; shelving filter bank (<code>31 Hz</code>–<code>16 kHz</code>) with live frequency response curve and built-in genre presets via <code>player.action.setEqualizer(...)</code>.</em>
</p>

#### Interactive DSP Module Cards

|                                                                                                                            Control Preview                                                                                                                            | Module & Real-Time DSP Behavior                                                                                                                                                                                   | Dart API                |
| :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------: | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :---------------------- |
|       <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/spatial_panner.png" alt="2D Circular Spatial Panner with Azimuth, Distance Ring, Center Reset, and Autonomous Orbit Controls" width="320" />        | **2D Circular Spatial Panner + Orbit:** Interactive XY soundstage with live azimuth/ring readout, smoothed interaural ILD/ITD + rear dampening, `Center` reset, and autonomous Rust `Orbit` rotation.             | `setSpatialPanner(...)` |
| <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/algorithmic_reverb.png" alt="Algorithmic Freeverb Stereo Reverb Card with Studio Preset, Room Size, Damping, Width, Wet, and Dry Controls" width="290" /> | **Algorithmic Reverb (Freeverb):** Stereophonic Schroeder/Freeverb acoustic space with 6 presets (`Studio`, `Concert Hall`, `Cathedral`, etc.) and live `Room Size`, `Damping`, `Width`, `Wet`, and `Dry` tuning. | `setReverb(...)`        |
| <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/bauer_bs2b_crossfeed.png" alt="Bauer BS2B Binaural Headphone Crossfeed Card with Moffat-Bauer Preset, Lowpass Cutoff, and Crossfeed Level" width="290" /> | **Bauer BS2B Crossfeed:** Binaural headphone speaker simulation (`Default`, `Chu Moy`, `Moffat-Bauer` presets) with adjustable lowpass cutoff frequency and crossfeed level to reduce listening fatigue.          | `setCrossfeed(...)`     |
|           <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/smart_silence_skipping.png" alt="Smart Silence Skipping FSM Card showing Saved Time, Mode Selector, and dB Threshold" width="290" />            | **Smart Silence Skipping:** Finite-state machine trimming leading/trailing edges or in-between pauses (`SilenceSkipMode`) with configurable dB threshold, minimum duration, and cumulative time-saved telemetry.  | `setSilenceConfig(...)` |
|                            <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/stereo_widener.png" alt="Mid/Side Stereo Widener Card with Width Multiplier Control" width="290" />                            | **Stereo Widener:** Real-time Mid/Side stereo field expansion and narrowing (`0.0x`–`2.0x` width) preserving center vocal clarity.                                                                                | `setSpatializer(...)`   |

#### Mastering Quick-Toggle & Stream Controls

|                                                                                                                Control Preview                                                                                                                 | Description                                                                                                                                                         | Dart API                                       |
| :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------: | :------------------------------------------------------------------------------------------------------------------------------------------------------------------ | :--------------------------------------------- |
|                  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/replay_gain.png" alt="ReplayGain Normalization Mode Selector Button set to TRACK" width="213" />                  | **ReplayGain Normalization:** Per-deck loudness normalization mode selector (`off`, `track`, `forced`) with fallback/override gain support.                         | `setReplayGainMode(...)`, `setReplayGain(...)` |
|             <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/true_peak_limiter.png" alt="True-Peak Brickwall Limiter Toggle active at 0.0 dBFS ceiling" width="210" />              | **True-Peak Limiter:** Soft-knee `0.0 dBFS` brickwall master limiter preventing digital clipping across high-gain EQ, reverb, or multi-voice SFX mixes.             | `setLimiter(...)`                              |
|                    <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/mono_downmix.png" alt="Mono Downmix Toggle combining Left and Right Channels" width="210" />                    | **Mono Downmix:** Instant L+R monophonic channel summing toggle for single-speaker monitoring or accessibility checks.                                              | `setMono(...)`                                 |
|                      <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/preamp_gain.png" alt="Preamp Gain Pill showing +2.2 dB Master Stage Gain" width="210" />                      | **Preamp Gain:** Pre-EQ master stage gain offset in decibels for headroom management before the equalizer and limiter.                                              | `setPreamp(...)`                               |
|                      <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/stereo_balance.png" alt="Stereo Balance Pill showing R 19% L/R Pan Field" width="210" />                      | **Stereo Balance:** Smooth left/right pan field balance (`-1.0` hard left to `+1.0` hard right).                                                                    | `setBalance(...)`                              |
| <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/pause_on_device_change.png" alt="Pause on Device Change Toggle for Immediate Native Hardware Disconnect Protection" width="210" /> | **Pause on Device Change:** Zero-leak hardware guard that pauses playback immediately in Rust when headphones or audio outputs disconnect.                          | `setPauseOnDeviceChange(...)`                  |
|    <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/buttons/dynamic_metadata.png" alt="Dynamic Metadata Event Stream Toggle for Live ID3v2, FLAC, Vorbis, and ICY Events" width="340" />    | **Dynamic Metadata Event Stream:** On-demand toggle enabling Rust-parsed ID3v2 / FLAC / Vorbis / ICY metadata streaming to `stream.metadata` without idle overhead. | `setMetadataEnabled(...)`                      |

```dart
// 1. 10-Band ISO 266 Parametric Equalizer, Preamp, Balance, Mono & Metadata Stream
await player.action.setEqualizer(Equalizer.rock);
await player.action.setEqualizer(const Equalizer(hz31: 4.5, hz16k: 2.0));
await player.action.setPreamp(2.2);
await player.action.setBalance(0.19);
await player.action.setMono(false);
await player.action.setMetadataEnabled(true);
await player.action.setPauseOnDeviceChange(true);

// 2. 2D Circular Spatial Panner + Autonomous Orbit (ILD / ITD + Rear Dampening)
await player.action.setSpatialPanner(
  SpatialPanner.clamped(
    enabled: true,
    x: 0.57,
    y: 0.34,
    orbit: true, // Revolves around the listener in Rust (`map-engine-clock`)
    orbitSpeed: 0.785, // rad/s (~pi/4, 1 revolution per 8s)
  ),
);
player.stream.spatialPanner.listen((panner) {
  print('Source angle=${panner.azimuthDegrees.toStringAsFixed(1)} deg r=${panner.distance.toStringAsFixed(2)}');
});

// 3. Algorithmic Freeverb Stereo Reverb
await player.action.setReverb(Reverb.studio);
await player.action.setReverb(const Reverb(
  roomSize: 0.50,
  damping: 0.50,
  width: 1.0,
  wet: 0.30,
  dry: 1.0,
));

// 4. Binaural Headphone Crossfeed (Bauer bs2b), Stereo Widener & Soft Limiter
await player.action.setCrossfeed(Crossfeed.moffatBauer);
await player.action.setSpatializer(enabled: true, width: 1.14);
await player.action.setLimiter(true);

// 5. Per-Deck ReplayGain & Continuous Silence Skipping
await player.action.setReplayGainMode(ReplayGainMode.track);
await player.action.setSilenceConfig(const SilenceSkipConfig.continuous(
  thresholdDb: -45.0,
  minSilenceDuration: Duration(milliseconds: 300),
  padding: Duration(milliseconds: 50),
));

player.stream.silenceSavedDuration.listen((saved) {
  print('Cumulative time saved skipping silence: ${saved.inSeconds}s');
});
```

---

### 6.10 Single-Pass Acoustic Analyzer (`BS.1770-4`, Waveform, Lofty & Chromaprint)

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/audio_analyzer.png" alt="Unified Audio Analyzer displaying 100-Block Waveform Profile, BS.1770-4 ReplayGain, Header Audio Info, Core Metadata with Extended Tags Trigger, and Chromaprint AcoustID Fingerprint" width="660" />
  <br />
  <em><strong>Unified Single-Pass Audio Analyzer:</strong> 100-block RMS waveform profile, ITU-R BS.1770-4 / EBU R128 loudness &amp; true-peak headroom, <code>&lt; 1 ms</code> header <code>AudioInfo</code> probe, Lofty core metadata with embedded cover thumbnails and <code>VIEW EXTENDED (40)</code> trigger, plus Chromaprint / AcoustID fingerprinting.</em>
</p>

Analyze local files or memory bytes on an isolated background deck—either via `< 1 ms` header fast-path (`AudioInfo`) or one constant-RAM decoding pass producing **ITU-R BS.1770-4 / EBU R128** loudness, adaptive 2:1 RMS waveforms, Lofty metadata + 63 typed `ExtendedMetadata` fields + chapters/artwork, and Chromaprint fingerprints:

#### Extended Metadata Inspector (63 Typed Studio Fields, Chapters & Lyrics)

The Studio Master Console's **Extended Metadata Tags** inspector spans three vertical sections surfacing all 63 typed `ExtendedMetadata` attributes, embedded chapters, lyrics, and custom user tags extracted in the same analysis pass:

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/extended_metadata_1.png" alt="Extended Metadata Inspector Part 1 showing Identifiers, Publishing, and MusicBrainz / AcoustID Identifiers" width="680" />
  <br />
  <em><strong>Extended Metadata — Part 1 of 3 (Identifiers, Publishing &amp; MusicBrainz / AcoustID):</strong> ISRC, UPC/EAN barcode, catalog number, record label, publisher, MusicBrainz Track/Recording/Release/Artist/Work IDs, and AcoustID.</em>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/extended_metadata_2.png" alt="Extended Metadata Inspector Part 2 showing Production Credits, Dates, Harmonic Key, BPM, Mood, and Rights/Licensing" width="680" />
  <br />
  <em><strong>Extended Metadata — Part 2 of 3 (Production Credits, Harmonic/Mood &amp; Licensing):</strong> composer, lyricist, producer, engineer, arranger, conductor, performer, remixer, mix DJ, director, release/recording dates, initial key, BPM, mood, and licensing/copyright URLs.</em>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/extended_metadata_3.png" alt="Extended Metadata Inspector Part 3 showing Embedded Chapters, Synchronized/Unsynchronized Lyrics, and Custom TXXX / Vorbis User Tags" width="680" />
  <br />
  <em><strong>Extended Metadata — Part 3 of 3 (Chapters, Lyrics &amp; Custom Tags):</strong> embedded chapter time-ranges, synchronized/unsynchronized lyrics, and custom <code>TXXX</code> / Vorbis comment / freeform MP4 user tags.</em>
</p>

#### Single-Pass Native Pipeline & O(1)-RAM Optimizations

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/single_pass_native_pipeline.png" alt="Single-Pass Native Pipeline detailing Header Fast-Path, Livestream Guard, Unified PCM Pull Loop, and Zero-Churn Chromaprint Scratch Buffer" width="640" />
  <br />
  <em><strong>Single-Pass Native Pipeline (Rust DSP):</strong> <code>&lt; 1 ms</code> header &amp; container fast-path, livestream guard short-circuit, unified PCM pull loop feeding BS.1770-4 K-weighting + RMS waveform + Chromaprint <code>Algorithm::Test2</code>, and zero-churn <code>pcm_i16_buf</code> scratch reuse.</em>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/memory_worker_caching_optimizations.png" alt="Memory, Worker and Caching Optimizations detailing 2:1 RMS Waveform Decimation, Isolated Background Deck, Latest-Wins Coalescing, and Session Caching" width="640" />
  <br />
  <em><strong>Memory, Worker &amp; Caching Optimizations (O(1) RAM):</strong> dynamic 2:1 RMS waveform decimation (<code>MAX_BUCKETS = 2048</code>, under 16 KB even for 10+ hour tracks), isolated offline analysis deck, latest-wins serial worker coalescing, and per-track session cache + AcoustID deduplication.</em>
</p>

```dart
final AudioAnalysisResult result = await MiniaudioPlayer.analyzeAudio(
  '/path/to/song.flac',
  replayGain: true,
  waveform: true,
  metadata: true,
  chromaprint: true,
  waveformPoints: 100,
  targetLufs: -18.0,
);

print('Format: ${result.audioInfo.codec} (${result.audioInfo.sampleRate} Hz)');
print('Loudness: ${result.replayGain?.lufs.toStringAsFixed(2)} LUFS');
print('Recommended RG: ${result.replayGain?.gainDb.toStringAsFixed(2)} dB');
print('Waveform buckets: ${result.waveform?.points.length}');
print('Title / Chapters: ${result.metadata?.title} / ${result.metadata?.chapters.length}');
print('ISRC / Producer / Key: ${result.metadata?.extended.isrc} / '
    '${result.metadata?.extended.producer} / ${result.metadata?.extended.initialKey}');
print('Lyrics / Custom tags: ${result.metadata?.lyrics} / ${result.metadata?.customTags}');
print('Chromaprint (${result.chromaprint?.algorithm}): ${result.chromaprint?.fingerprint}');

// Apply measured ReplayGain directly to the active track
await player.action.setReplayGain(ReplayGainConfig(
  gainDb: result.replayGain!.gainDb,
  peak: result.replayGain!.peak,
));
```

---

### 6.11 Ingest Matrix, 3-Plane `StreamSession` & Downstream Decode

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/ingest_matrix.png" alt="ByteSource Routing and IO Worker Pool showing FileByteSource, MemoryByteSource, StreamByteSource, ICY/HLS AES-128, and CustomDartByteSource" width="660" />
  <br />
  <em><strong><code>ByteSource</code> Routing &amp; <code>IoWorkerPool</code>:</strong> routes <code>AudioSource&lt;T&gt;</code> inputs across zero-delay <code>FileByteSource</code> (<code>map-io-local</code>), zero-duplication <code>MemoryByteSource</code>, 4x coalesced HTTP <code>Range</code> <code>StreamByteSource</code> (<code>map-io-net</code>), Live ICY / HLS AES-128 + MPEG-TS streams, and async <code>CustomDartByteSource</code>.</em>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/3_plane_streamsession_demux_bridge.png" alt="3-Plane StreamSession and Demux Bridge illustrating Plane 1 Linear Head, Plane 2 Circular Body Sliding Ring, Plane 3 Sparse Metadata BTreeMap, and Standby Prewarm" width="660" />
  <br />
  <em><strong>3-Plane <code>StreamSession</code> &amp; Demux Bridge:</strong> isolates pinned container headers in <strong>Head</strong> (<code>Linear &gt;= 64 KB</code>), decoded sliding window audio in <strong>Body</strong> (<code>8 MB</code> circular <code>[B_back | B_ahead]</code>), and tags/chapters/artwork in <strong>Metadata</strong> (<code>Sparse BTreeMap</code>), feeding Symphonia 0.6 &amp; Lofty via <code>DemuxedStreamReader</code> with standby prewarming.</em>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/3_phase_sliding_window_coalescing.png" alt="3-Phase Sliding-Window Coalescing FSM showing UrgentBootstrap, Stabilization, CoalescedCruise, and In-Window RAM Seek Re-Anchor" width="660" />
  <br />
  <em><strong>3-Phase Sliding-Window Coalescing (<code>BlockFetchPhase</code> FSM):</strong> transitions from immediate 5 s <code>UrgentBootstrap</code> through <code>Stabilization</code> into 3x super-block <code>CoalescedCruise</code> batching, serving in-window seeks at <code>O(1)</code> RAM speed and re-anchoring epochs cleanly on out-of-window seeks.</em>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/chomusuke-mk/miniaudio_player/main/pictures/screenshots/downstream_decode.png" alt="Downstream Decode, DSP, and 5-Bus SPSC Matrix showing Symphonia to Rubato, Per-Deck DspChain, Master Mix with AutoDucker and 64-Voice SFX, and 5-Bus Output Dispatch" width="660" />
  <br />
  <em><strong>Downstream Decode → DSP → 5-Bus SPSC Matrix:</strong> lock-free pipeline from Symphonia/custom decoders and Rubato resampling into <code>rtrb</code> rings, per-deck <code>AudioRenderer</code> &amp; <code>DspChain</code>, SIMD mixing (AVX2/NEON) with <code>AutoDucker</code> + 64-voice SFX, and 5-bus <code>OutputManager</code> + <code>CachePaddedSeqlock</code> visualizer dispatch.</em>
</p>

The **Ingest & Buffer Matrix** view inspects how `miniaudio_player` v4.0.0 isolates bytes across three planes inside Rust's `StreamSession`: **`Head`** (`Linear >= 64 KB` pinned container headers), **`Body`** (`8 MB` circular sliding window `[B_back | B_ahead]`), and **`Metadata`** (`Sparse` `BTreeMap` tags/chapters/art), driven by `IoWorkerPool` (`map-io-local` + 4 coalescing network workers) and 3-phase progressive fetching (`UrgentBootstrap` → `Stabilization` → `CoalescedCruise`).

---

### 6.12 Flutter UI Integration (`StreamBuilder` & Synchronous `O(1)` State)

```dart
class NowPlayingBar extends StatelessWidget {
  const NowPlayingBar({super.key, required this.player});

  final MiniaudioPlayer<AudioTrack> player;

  @override
  Widget build(BuildContext context) {
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        // Instant synchronous O(1) snapshot read
        Text('Outputs: ${player.state.outputs.length}'),

        // Granular reactive position updates without full-tree rebuilds
        StreamBuilder<Duration>(
          stream: player.stream.position,
          initialData: player.state.position,
          builder: (context, snapshot) {
            final pos = snapshot.data ?? Duration.zero;
            final sec = (pos.inSeconds % 60).toString().padLeft(2, '0');
            return Text('${pos.inMinutes}:$sec');
          },
        ),

        // Reactive Play / Pause control
        StreamBuilder<PlaybackState>(
          stream: player.stream.playbackState,
          initialData: player.state.playbackState,
          builder: (context, snapshot) {
            final isPlaying = snapshot.data == PlaybackState.playing;
            return IconButton(
              icon: Icon(isPlaying ? Icons.pause : Icons.play_arrow),
              onPressed: () => isPlaying ? player.action.pause() : player.action.play(),
            );
          },
        ),
      ],
    );
  }
}
```

---

### 6.13 Playback Notifications & OS Media Controls (`media_session`)

`miniaudio_player` focuses strictly on the real-time audio engine, keeping OS media notification surfaces cleanly decoupled. To send audio playback notifications, lock-screen / system-tray transport controls, background playback lifecycle events, and audio focus handling, pair it with [**`media_session`**](https://pub.dev/packages/media_session) ([GitHub](https://github.com/chomusuke-mk/media_session)) — a more advanced, modern, minimal-dependency companion plugin built to cover **all 6 platforms**:

| Platform        | Native Stack                                               | Key Highlights                                                                                                                              |
| :-------------- | :--------------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------ |
| **Android**     | Kotlin + Jetpack Media3 (`MediaSessionService`)            | `PositionSupplier` scrubbing, custom buttons + overflow, SystemUI Output Switcher, `AudioFocusRequest` & `AUDIO_BECOMING_NOISY`             |
| **iOS & macOS** | Swift (`MPNowPlayingInfoCenter` + `MPRemoteCommandCenter`) | Bounded `CGImageSource` artwork, extrapolated elapsed time, `likeCommand`, repeat/shuffle, and `AVAudioSession` interruptions/ducking (iOS) |
| **Windows**     | C++/WinRT (`MediaPlayer` + `SystemMediaTransportControls`) | Direct `StorageFile`, `InMemoryRandomAccessStream`, and `Uri` thumbnails with **zero local loopback HTTP server**, plus timeline scrubbing  |
| **Linux**       | Pure Dart (`package:dbus`) MPRIS2                          | Burst-coalesced updates, extrapolated D-Bus `Position`, `Seek`/`SetPosition`, and automatic 1:1 square PNG cover normalization              |
| **Web**         | Pure Dart (`package:web`, `dart:js_interop`)               | W3C `navigator.mediaSession` metadata, `Blob` artwork URL cleanup, and `TypeError`-guarded `setPositionState`                               |

**Why `media_session` is a more advanced all-platform choice:**

- **Unified 6-Platform Coverage:** One API driving Android, iOS, macOS, Windows, Linux, and Web without juggling separate per-OS plugins (`audio_service`, `smtc_windows`, or custom D-Bus bridges).
- **Domain-Preserving Generic Model (`MediaItem<T>`):** Mirrors `MiniaudioPlayer<T>` by preserving your own Dart track/episode model in `MediaItem<T>.data`, while unifying artwork inputs (URIs, file paths, `content://`, `asset://`, `package:`, or raw `Uint8List` bytes) under `MediaArtwork`.
- **Smart Capability Filtering & Slot Ordering:** `MediaSessionDelegate.callbacks(...)` infers `implementedActions` from the callbacks you actually wire, while `notificationActions` and `maxNotificationActions` arrange primary and overflow buttons cleanly without rendering dead controls.
- **Zero-Polling Smooth Scrubbing & Audio Focus:** Timestamp-anchored state (`position`, `positionUpdatedAt`, `speed`, `isLive`) lets each OS extrapolate progress bars locally, alongside built-in interruption, ducking, and becoming-noisy callbacks.

```bash
flutter pub add media_session
```

```dart
import 'package:media_session/media_session.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

final session = MediaSession<Track>();

await session.initialize(
  delegate: MediaSessionDelegate<Track>.callbacks(
    onPlay: (_) => player.action.play(),
    onPause: (_) => player.action.pause(),
    onStop: (_) => player.action.stop(),
    onSeek: (pos, _) => player.action.seek(pos),
    onSkipToNext: (_) => player.action.next(),
    onSkipToPrevious: (_) => player.action.previous(),
    onSetShuffle: (enabled) => player.action.setShuffle(enabled),
    onSetRepeatMode: (mode) => player.action.setLoopMode(switch (mode) {
      MediaRepeatMode.off => LoopMode.off,
      MediaRepeatMode.one => LoopMode.one,
      MediaRepeatMode.all => LoopMode.all,
    }),
    onInterruption: (event) async {
      if (event.type == MediaInterruptionType.duck) {
        await player.action.setDucking(event.begin);
      } else if (event.begin) {
        await player.action.pause();
      }
    },
    onBecomingNoisy: () => player.action.pause(),
  ),
  config: const MediaSessionConfig(
    androidNotificationChannelId: 'dev.example.app.playback',
    androidNotificationChannelName: 'Playback Controls',
    linuxDesktopEntry: 'my_app',
    maxNotificationActions: 5,
  ),
);

// Publish active track metadata & artwork to OS controls
await session.updateItem(MediaItem<Track>(
  id: track.id,
  title: track.title,
  subtitle: track.artist,
  duration: player.state.duration,
  artwork: MediaArtwork(track.coverPath),
  data: track,
));

// Keep OS lock-screen / tray state synchronized from player streams
player.stream.playbackState.listen((state) {
  session.updatePlaybackState(MediaPlaybackState(
    playing: state.isPlaying,
    processingState: player.state.isBuffering
        ? MediaProcessingState.buffering
        : (state.isStopped ? MediaProcessingState.idle : MediaProcessingState.ready),
    position: player.state.position,
    positionUpdatedAt: DateTime.now(),
    speed: player.state.rate,
    canGoNext: true,
    canGoPrevious: true,
  ));
});
```

---

## 7. Built with `miniaudio_player`: Tachyon Music Player

[**Tachyon**](https://github.com/chomusuke-mk/tachyon) ([Releases](https://github.com/chomusuke-mk/tachyon/releases)) is a modern, lightweight, 100% free open-source cross-platform music player (Windows, Linux, macOS, Android, and iOS) built around `miniaudio_player`'s engine and DSP capabilities to achieve high-fidelity playback with an ultra-small resource footprint.

| Capability Area                   | How Tachyon Leverages `miniaudio_player`                                                                                                                                                                                                |
| :-------------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ultra-Low Windows Footprint**   | Verified active playback footprint of **CPU < 0.5%** and **RAM < 10 MB** on Windows, combining `miniaudio_player`'s lock-free off-UI-thread Rust core with Tachyon's decoupled architecture and minimized-mode optimizations            |
| **Dual-Deck Gapless & Crossfade** | True gapless transitions, continuous Equal-Power & Linear crossfades, Fisher-Yates shuffle, loop modes, and Infinite Mix queue auto-replenishment                                                                                       |
| **Studio-Grade DSP Suite**        | 10-band ISO 266 graphic equalizer, Bauer BS2B headphone crossfeed, Freeverb algorithmic reverb, stereo spatializer, soft-knee true-peak limiter, ReplayGain normalization, mono/balance, and independent playback speed & pitch control |
| **Hardware Routing & Analysis**   | Dynamic output device switching with zero-leak `pauseOnDeviceChange` protection and fast background loudness/waveform analysis                                                                                                          |
| **All-Platform Media Controls**   | Paired with [`media_session`](https://pub.dev/packages/media_session) for native OS playback notifications, lock-screen/tray transport controls, and audio focus across every platform                                                  |

---

## 8. Contributing, License & Powered-By Stack

Contributions are welcome! Check the [Architecture Guide](https://github.com/chomusuke-mk/miniaudio_player/blob/main/docs/ARCHITECTURE.md), explore the [Changelog](https://github.com/chomusuke-mk/miniaudio_player/blob/main/CHANGELOG.md), or open an issue / PR on [GitHub](https://github.com/chomusuke-mk/miniaudio_player/issues).

### License & Third-Party Libraries

`miniaudio_player` is licensed under the [**MIT License**](https://github.com/chomusuke-mk/miniaudio_player/blob/main/LICENSE) and integrates:

- **[miniaudio](https://miniaud.io/)** (Public Domain / MIT-0): Minimal C11 hardware backend (`ma_context` / `ma_device`).
- **[Symphonia](https://github.com/pdeljanov/Symphonia)**, **[symphonia-opus](https://crates.io/crates/symphonia-opus)** & **[rusty_aac](https://crates.io/crates/rusty_aac)**: Pure-Rust multi-codec audio demuxing & decoding.
- **[wavicle](https://crates.io/crates/wavicle)** (MPL-2.0) & **[ape-decoder](https://crates.io/crates/ape-decoder)** (MIT OR Apache-2.0): Pure-Rust WavPack encoding/decoding and Monkey's Audio decoding.
- **[rubato](https://crates.io/crates/rubato)**, **[lofty](https://crates.io/crates/lofty)** (incl. native DSF, DFF & Lyrics3 v1/v2 tags), **[m3u8-rs](https://crates.io/crates/m3u8-rs)**, **[chromaprint-next](https://crates.io/crates/chromaprint-next)** & **[rtrb](https://crates.io/crates/rtrb)**: High-order resampling, tag parsing, HLS playlists, acoustic fingerprinting, and lock-free SPSC ring buffers.
- **Sonic DSP**, **Freeverb** & **Bauer BS2B**: Time/pitch scaling, stereophonic algorithmic reverb, and binaural headphone crossfeed.
