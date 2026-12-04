# Studio Master Console (`miniaudio_player_example`)

Full-featured Flutter reference workstation demonstrating [`miniaudio_player`](../README.md) **v4.0.0** across mobile, desktop, and Web.

The application is organized into three responsive views backed by the pure-Rust audio engine and `flutter_rust_bridge` v2:

## Views & Capabilities

1. **Studio Console (`features/console`, `playback`, `queue`, `dsp`, `visualizer`, `routing`, `sound_effects`)**
   - **Playback & Transport:** Waveform scrubber, precise seeking, independent rate & pitch (Sonic DSP + Rubato), and Silence Skipper status.
   - **Dual-Deck Queue:** Drag-and-drop track reordering (`reorderByIds`), Fisher-Yates shuffle, loop modes, manual/auto crossfading curves, and Infinite Mix auto-refill.
   - **DSP Mastering Grid:** 10-band ISO 266 parametric equalizer + preamp, interactive 2D circular **`SpatialPannerPanel`** with autonomous **Orbit** toggle and center reset, algorithmic Freeverb stereo reverb, Bauer BS2B headphone crossfeed, stereo widener, and soft limiter.
   - **Spectrum Visualizer:** Real-time 10-band FFT visualizer powered lock-free by `CachePaddedSeqlock`.
   - **Hardware Routing & Live Recording:** Multi-output 5-bus assignment (`all`, `musicMix`, `activeTrack`, `standbyTrack` DJ CUE, `voiceOnly`), microphone capture with RMS sidechain auto-ducking, and 11-format live recording (incl. opt-in Web OPFS and browser Blob downloads).
   - **64-Voice RAM Sound Effects:** Pad grid for polyphonic RAM SFX with jitter controls and 3D spatial Doppler emitter triggers.
2. **Audio Analyzer (`features/analyzer`, `features/metadata`)**
   - Single-pass `ITU-R BS.1770-4` LUFS & ReplayGain analysis, 100-block interactive decimated waveform, extended container/tag/artwork inspection (`lofty`), and Chromaprint / AcoustID fingerprint lookup.
3. **Ingest & Buffer Matrix (`features/ingest`)**
   - Live visualization of the 3-plane `StreamSession` (`Head` linear headers, `Body` circular sliding window, `Metadata` sparse tags/chapters/ICY).

## Running the App

1. Initialize git submodules if `assets/music/` is empty (see [`../test/MANIFEST.md`](../test/MANIFEST.md)):

   ```bash
   git submodule update --init --recursive
   ```

2. Resolve packages and run on your target platform:

   ```bash
   cd example
   flutter pub get
   flutter run
   ```

> **Note for Web (`flutter run -d chrome`):** Multi-threaded WebAssembly (`SharedArrayBuffer`) requires `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp` headers. See the Web setup section in [`../README.md`](../README.md).

## Running Example Tests

```bash
cd example
flutter test -j 1
```

- Runs unit, widget, controller, responsive layout, and UI stress tests under [`test/`](test/).
- End-to-end Android instrumentation tests live in [`integration_test/`](integration_test/) (`android_e2e_test.dart`, `android_full_matrix_test.dart`) and require a connected Android device or emulator.
