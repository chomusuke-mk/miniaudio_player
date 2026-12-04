# miniaudio_cli (`example_cli`)

Pure-Dart command-line player, analyzer, recorder, bus tap inspector, 3D SFX tester, and interactive audio studio built on [`miniaudio_player`](../).

Runs directly via `dart run` without Flutter GUI dependencies (`dart:ui` / Metal / GTK), making it ideal for headless servers, CI smoke verification, SSH sessions, and macOS VMs without Metal GPU acceleration while driving real CoreAudio / ALSA / PulseAudio / PipeWire / WASAPI / AAudio hardware.

Look at [`../docs/ARCHITECTURE.md`](../docs/ARCHITECTURE.md) for the Rust thread model, DSP pipeline, and multi-bus routing behind these commands.

## Setup

Because the root [`miniaudio_player`](../README.md) package contains Android/Web plugin metadata alongside Dart Native Assets, resolve dependencies once with `flutter pub get` (or from the repository root), then run directly with `dart`:

```bash
cd example_cli
flutter pub get
```

## Subcommands

> Tip: You can invoke commands via `dart run :miniaudio_cli ...`, `dart run miniaudio_player_cli:miniaudio_cli ...`, or `dart run bin/miniaudio_cli.dart ...`.

```bash
# List hardware playback & capture devices
dart run :miniaudio_cli devices
dart run :miniaudio_cli devices --json

# Offline analysis (AudioInfo, EBU R128 LUFS, ReplayGain, ASCII waveform, tags, Chromaprint)
dart run :miniaudio_cli analyze ../example/assets/music/01_Apex_Momentum.mp3
dart run :miniaudio_cli analyze --demo --chromaprint

# Play files, folders, HTTP/HLS/ICY streams, or --demo with DSP & live HUD hotkeys
dart run :miniaudio_cli play --demo --visualizer --eq rock --reverb studio --crossfade-ms 3000
dart run :miniaudio_cli play ../example/assets/music/01_Apex_Momentum.mp3 --rate 1.15 --pitch 0.95

# Live recording (WAV, RF64, W64, AIFF, CAF, WavPack, or MemoryRecordingBuffer)
dart run :miniaudio_cli record out.wav --play ../example/assets/music/01_Apex_Momentum.mp3 --duration 5s --verify
dart run :miniaudio_cli record mic_mix.caf --format cafFloat32 --mic --ducking --play song.mp3 --duration 8s

# Polyphonic RAM sound effects & 3D spatial Doppler orbit
dart run :miniaudio_cli sfx ../example/assets/music/01_Apex_Momentum.mp3 --count 4 --pitch-jitter 0.08
dart run :miniaudio_cli sfx ../example/assets/music/01_Apex_Momentum.mp3 --orbit --orbit-seconds 4s

# Real-time PCM audio bus inspection (Push broadcast stream vs Zero-alloc Pull tap)
dart run :miniaudio_cli tap --demo --mode push --source all --format float32 --duration 2s
dart run :miniaudio_cli tap --demo --mode pull --source musicMix --format pcm16 --duration 2s

# Full interactive REPL + switchable live ANSI spectrum HUD
dart run :miniaudio_cli shell --demo --play
```

Inside `shell`, run `hud` (or `live`) to switch to the live single-key FFT dashboard, and press `:` or `Esc` to return to the `map>` command prompt without interrupting playback.

## Command Summary

| Command | Purpose |
| :--- | :--- |
| [`devices`](lib/src/commands/devices_command.dart) | Enumerate OS playback and capture hardware endpoints (`--json` supported) |
| [`analyze`](lib/src/commands/analyze_command.dart) | Single-pass `AudioInfo`, `BS.1770-4` LUFS / ReplayGain, waveform, metadata & Chromaprint |
| [`play`](lib/src/commands/play_command.dart) | Play files, folders, HTTP/HLS/ICY streams, or `--demo` with EQ/Reverb/Rate/Pitch & HUD |
| [`record`](lib/src/commands/record_command.dart) | Record any bus into WAV, RF64, W64, AIFF, CAF, WavPack, or memory buffers |
| [`sfx`](lib/src/commands/sfx_command.dart) | Trigger polyphonic RAM sound effects with jitter and 3D Doppler orbit |
| [`tap`](lib/src/commands/tap_command.dart) | Stream (`push`) or zero-alloc poll (`pull`) real-time PCM buffers across all 5 buses |
| [`shell`](lib/src/commands/shell_command.dart) | Interactive `map>` studio REPL with switchable live ANSI spectrum `hud` |

## Testing

```bash
cd example_cli
flutter pub get
dart test -j 1
```

Executes parser unit tests ([`parsers_and_runner_test.dart`](test/parsers_and_runner_test.dart)) and real subprocess CLI integration tests ([`cli_integration_test.dart`](test/cli_integration_test.dart)) across Linux, macOS, and Windows.
