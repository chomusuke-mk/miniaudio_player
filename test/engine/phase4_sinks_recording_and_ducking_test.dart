import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

import '../helpers/concurrency_test_utils.dart';

Uint8List _buildSineWavBytes({
  int sampleRate = 48000,
  int durationMs = 1000,
  double freqHz = 440.0,
}) {
  const channels = 2;
  const bitsPerSample = 16;
  const bytesPerSample = bitsPerSample ~/ 8;
  final totalFrames = (sampleRate * durationMs) ~/ 1000;
  final dataBytes = totalFrames * channels * bytesPerSample;
  final buffer = ByteData(44 + dataBytes);

  void writeAscii(int offset, String s) {
    for (var i = 0; i < s.length; i++) {
      buffer.setUint8(offset + i, s.codeUnitAt(i));
    }
  }

  writeAscii(0, 'RIFF');
  buffer.setUint32(4, 36 + dataBytes, Endian.little);
  writeAscii(8, 'WAVE');
  writeAscii(12, 'fmt ');
  buffer.setUint32(16, 16, Endian.little);
  buffer.setUint16(20, 1, Endian.little); // PCM
  buffer.setUint16(22, channels, Endian.little);
  buffer.setUint32(24, sampleRate, Endian.little);
  buffer.setUint32(28, sampleRate * channels * bytesPerSample, Endian.little);
  buffer.setUint16(32, channels * bytesPerSample, Endian.little);
  buffer.setUint16(34, bitsPerSample, Endian.little);
  writeAscii(36, 'data');
  buffer.setUint32(40, dataBytes, Endian.little);

  const amplitude = 0.5 * 32767.0;
  var outOffset = 44;
  for (var frame = 0; frame < totalFrames; frame++) {
    final sample =
        (math.sin(2.0 * math.pi * freqHz * frame / sampleRate) * amplitude)
            .round()
            .clamp(-32768, 32767);
    buffer.setInt16(outOffset, sample, Endian.little);
    buffer.setInt16(outOffset + 2, sample, Endian.little);
    outOffset += 4;
  }

  return buffer.buffer.asUint8List();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late File trackA;

  setUpAll(() async {
    await MiniaudioPlayer.ensureInitialized();
    trackA = File('example/assets/music/08_Firelight_Promise_24bit_mono.wav');
  });

  group('Phase 4: Sinks Desacoplados, Grabación & Pre-escucha Cue', () {
    late MiniaudioPlayer<String> engine;

    setUp(() {
      engine = MiniaudioPlayer<String>();
    });

    tearDown(() async {
      if (!engine.isDisposed) {
        if (engine.state.isRecording) {
          try {
            await engine.action.stopRecording();
          } catch (_) {}
        }
        await engine.dispose();
      }
    });

    test('globalInputDevices capture device enumeration returns valid devices',
        () async {
      final captureDevices = engine.state.globalInputDevices;
      expect(captureDevices, isNotEmpty);
      expect(captureDevices.any((d) => d.isAuto), isTrue);
    });

    test(
        'Live recording to 16-bit PCM WAV captures audio with valid RIFF headers',
        () async {
      final tempDir = await Directory.systemTemp.createTemp('map_rec_test_');
      final recordFile = File('${tempDir.path}/live_rec.wav');

      try {
        await engine.action.setQueue([
          AudioSource(trackA.path, data: 'Track A'),
        ]);

        expect(engine.state.isRecording, isFalse);

        await engine.action.startRecording(
          recordFile.path,
          format: AudioFileFormat.wav,
        );

        expect(engine.state.isRecording, isTrue);

        await engine.action.play();
        await waitForRecordingProgress(
          engine,
          minRecorded: const Duration(milliseconds: 80),
        );

        final result = await engine.action.stopRecording();
        expect(engine.state.isRecording, isFalse);
        expect(result.bytesWritten, greaterThan(0));
        expect(result.duration.inMilliseconds, greaterThan(0));

        expect(recordFile.existsSync(), isTrue);
        final fileBytes = await recordFile.readAsBytes();
        expect(fileBytes.length, greaterThanOrEqualTo(44));

        // Validate RIFF header
        final riffTag = String.fromCharCodes(fileBytes.sublist(0, 4));
        final waveTag = String.fromCharCodes(fileBytes.sublist(8, 12));
        final fmtTag = String.fromCharCodes(fileBytes.sublist(12, 16));
        final dataTag = String.fromCharCodes(fileBytes.sublist(36, 40));

        expect(riffTag, equals('RIFF'));
        expect(waveTag, equals('WAVE'));
        expect(fmtTag, equals('fmt '));
        expect(dataTag, equals('data'));

        // Format code 1 = PCM integer
        final byteData = ByteData.sublistView(fileBytes);
        final formatCode = byteData.getUint16(20, Endian.little);
        expect(formatCode, equals(1)); // PCM16
      } finally {
        if (tempDir.existsSync()) {
          tempDir.deleteSync(recursive: true);
        }
      }
    });

    test(
        'Microphone capture and auto-ducking configuration reacts to state and streams',
        () async {
      expect(engine.state.inputs.isNotEmpty, isFalse);

      final duckingStates = <bool>[];
      final rmsLevels = <double>[];

      final sub1 = engine.stream.isDuckingActive.listen(duckingStates.add);
      final sub2 = engine.stream.micRmsLevel.listen(rmsLevels.add);

      final micInput = AudioInput(
        config: const AudioInputConfig(
          ducking: DuckingConfig(
            enabled: true,
            duckingDb: -18.0,
            thresholdDb: -32.0,
          ),
          volume: 0.85,
          monitorDirect: false,
        ),
      );

      // Add input with custom ducking parameters
      await engine.action.addInput(micInput);

      expect(engine.state.inputs.isNotEmpty, isTrue);
      expect(engine.state.inputs.first.config.volume, closeTo(0.85, 0.001));

      // Remove input
      await engine.action.removeInput(micInput);
      expect(engine.state.inputs.isEmpty, isTrue);

      await drainBroadcastStreams(8);
      await Future.wait([sub1.cancel(), sub2.cancel()]);
    });

    test('AudioInput direct instantiation, routing and state updates',
        () async {
      expect(engine.state.inputs, isEmpty);

      final micInput = AudioInput(
        config: const AudioInputConfig(
          volume: 0.75,
          ducking: DuckingConfig(enabled: true, duckingDb: -12.0),
          monitorDirect: false,
        ),
      );

      await engine.action.addInput(micInput);
      expect(engine.state.inputs, contains(micInput));
      expect(engine.state.inputs.first.config.volume, closeTo(0.75, 0.001));

      // Re-adding the same input device must throw StateError
      expect(() => engine.action.addInput(micInput), throwsStateError);

      // Modulate parameters with configureInput
      await engine.action.configureInput(
        const AudioInputConfig(volume: 0.9),
      );
      expect(engine.state.inputs.first.config.volume, closeTo(0.9, 0.001));

      await engine.action.removeInput(micInput);
      expect(engine.state.inputs, isEmpty);

      await engine.action.setInputs({micInput});
      expect(engine.state.inputs, contains(micInput));

      await engine.action.setInputs({});
      expect(engine.state.inputs, isEmpty);
    });

    test('Selective AudioOutputSource configuration and output routing',
        () async {
      const headphoneOutput = AudioOutput(
        deviceId: 'headphone_device',
        source: AudioOutputSource.standbyTrack,
      );

      // Add output for standby track pre-listening
      await engine.action.addOutput(headphoneOutput);

      expect(
        engine.state.outputs.any(
          (o) =>
              o.source == AudioOutputSource.standbyTrack &&
              o.deviceId == 'headphone_device',
        ),
        isTrue,
      );

      // Add output for isolated voice only
      const micOutput = AudioOutput(
        deviceId: 'voice_sink_device',
        source: AudioOutputSource.voiceOnly,
      );
      await engine.action.addOutput(micOutput);

      expect(
        engine.state.outputs.any(
          (o) =>
              o.source == AudioOutputSource.voiceOnly &&
              o.deviceId == 'voice_sink_device',
        ),
        isTrue,
      );

      // Remove outputs
      await engine.action.removeOutput(headphoneOutput);
      await engine.action.removeOutput(micOutput);

      expect(
        engine.state.outputs.any(
          (o) =>
              o.source == AudioOutputSource.standbyTrack &&
              o.deviceId == 'headphone_device',
        ),
        isFalse,
      );
      expect(
        engine.state.outputs.any(
          (o) =>
              o.source == AudioOutputSource.voiceOnly &&
              o.deviceId == 'voice_sink_device',
        ),
        isFalse,
      );
    });

    test(
        'Visualizer source configuration and stream updates with voiceOnly and musicMix',
        () async {
      expect(engine.state.visualizerSource, equals(AudioOutputSource.all));

      AudioOutputSource? emittedSource;
      final sub = engine.stream.visualizerSource.listen((src) {
        emittedSource = src;
      });

      await performAndAwaitStream<void, AudioOutputSource>(
        action: () =>
            engine.action.setVisualizerSource(AudioOutputSource.voiceOnly),
        stream: engine.stream.visualizerSource,
        predicate: (s) => s == AudioOutputSource.voiceOnly,
      );

      expect(
          engine.state.visualizerSource, equals(AudioOutputSource.voiceOnly));
      expect(emittedSource, equals(AudioOutputSource.voiceOnly));

      await performAndAwaitStream<void, AudioOutputSource>(
        action: () =>
            engine.action.setVisualizerSource(AudioOutputSource.musicMix),
        stream: engine.stream.visualizerSource,
        predicate: (s) => s == AudioOutputSource.musicMix,
      );

      expect(engine.state.visualizerSource, equals(AudioOutputSource.musicMix));
      expect(emittedSource, equals(AudioOutputSource.musicMix));

      // Reset to all
      await engine.action.setVisualizerSource(AudioOutputSource.all);
      await sub.cancel();
    });

    test(
        'Unified setOutputs configures audio outputs, while selective startRecording handles disk recording',
        () async {
      final tempDir =
          await Directory.systemTemp.createTemp('map_multi_out_test_');
      final recFile = File('${tempDir.path}/multi_out.wav');

      try {
        await engine.action.setOutputs({
          const AudioOutput(),
          const AudioOutput(
              deviceId: 'headphone_dev',
              source: AudioOutputSource.standbyTrack),
        });

        expect(engine.state.outputs.length, equals(2));
        expect(
          engine.state.outputs.any((o) => o.source == AudioOutputSource.all),
          isTrue,
        );
        expect(
          engine.state.outputs
              .any((o) => o.source == AudioOutputSource.standbyTrack),
          isTrue,
        );

        await engine.action.startRecording(
          recFile.path,
          format: AudioFileFormat.wav,
          source: AudioOutputSource.musicMix,
        );
        expect(engine.state.isRecording, isTrue);
        expect(
            engine.state.recordingSource, equals(AudioOutputSource.musicMix));

        final recResult = await engine.action.stopRecording();
        expect(engine.state.isRecording, isFalse);
        expect(engine.state.recordingSource, isNull);
        expect(recResult.path, equals(recFile.path));
        expect(recFile.existsSync(), isTrue);
      } finally {
        if (tempDir.existsSync()) {
          tempDir.deleteSync(recursive: true);
        }
      }
    });

    test('Zero hardware outputs (outputs: {}) runs in pure recording mode',
        () async {
      final recEngine = MiniaudioPlayer<String>(outputs: const {});
      expect(recEngine.state.outputs, isEmpty);

      final tempDir =
          await Directory.systemTemp.createTemp('map_rec_only_test_');
      final recFile = File('${tempDir.path}/rec_only.wav');
      try {
        await recEngine.action.startRecording(
          recFile.path,
          source: AudioOutputSource.all,
        );
        expect(recEngine.state.isRecording, isTrue);
        expect(recEngine.state.recordingSource, equals(AudioOutputSource.all));

        final result = await recEngine.action.stopRecording();
        expect(recEngine.state.isRecording, isFalse);
        expect(recEngine.state.recordingSource, isNull);
        expect(result.path, equals(recFile.path));
        expect(recFile.existsSync(), isTrue);
      } finally {
        if (tempDir.existsSync()) {
          tempDir.deleteSync(recursive: true);
        }
        await recEngine.dispose();
      }
    });

    test(
        'AudioOutputSource.musicMix strictly excludes sound effects, while all includes them',
        () async {
      final tempDir =
          await Directory.systemTemp.createTemp('map_sfx_music_mix_test_');
      final recMusicOnlyFile = File('${tempDir.path}/rec_music_only.wav');
      final recAllMixFile = File('${tempDir.path}/rec_all_mix.wav');
      final sfxToneFile = File('${tempDir.path}/sfx_440hz.wav')
        ..writeAsBytesSync(_buildSineWavBytes());

      try {
        await engine.action.setEffects([
          AudioEffect(
            id: 'sfx_test',
            source: AudioSource(sfxToneFile.path),
            pinned: true,
          ),
        ]);

        // 1. Record Music Only while triggering sound effect (no music playing in queue)
        await engine.action.startRecording(
          recMusicOnlyFile.path,
          source: AudioOutputSource.musicMix,
        );
        final voice1 = await engine.action.playEffect(
          'sfx_test',
          config: const EffectConfig(volume: 1.0),
        );
        final baseRecorded1 = engine.state.recordedDuration;
        await waitForRecordingProgress(
          engine,
          minRecorded: baseRecorded1 + const Duration(milliseconds: 120),
        );
        await voice1.stop();
        final recRes1 = await engine.action.stopRecording();
        expect(recRes1.bytesWritten, greaterThan(44));

        final bytes1 = await recMusicOnlyFile.readAsBytes();
        final pcm1 = bytes1.sublist(44);
        final maxAmpMusicOnly =
            pcm1.fold<int>(0, (prev, elem) => elem > prev ? elem : prev);
        expect(maxAmpMusicOnly, equals(0),
            reason:
                'Music Only must contain zero sound effect samples (pure silence when no music is playing)');

        // 2. Record All Mix while triggering sound effect
        await engine.action.startRecording(
          recAllMixFile.path,
          source: AudioOutputSource.all,
        );
        final voice2 = await engine.action.playEffect(
          'sfx_test',
          config: const EffectConfig(volume: 1.0),
        );
        final baseRecorded2 = engine.state.recordedDuration;
        await waitForRecordingProgress(
          engine,
          minRecorded: baseRecorded2 + const Duration(milliseconds: 120),
        );
        await voice2.stop();
        final recRes2 = await engine.action.stopRecording();
        expect(recRes2.bytesWritten, greaterThan(44));

        final bytes2 = await recAllMixFile.readAsBytes();
        final pcm2 = bytes2.sublist(44);
        final maxAmpAllMix =
            pcm2.fold<int>(0, (prev, elem) => elem > prev ? elem : prev);
        expect(maxAmpAllMix, greaterThan(0),
            reason: 'All Mix must capture sound effect audio');
      } finally {
        if (tempDir.existsSync()) {
          tempDir.deleteSync(recursive: true);
        }
      }
    });

    test(
        'setDucking attenuates AudioOutputSource.all smoothly without changing volume or MusicMix, and supports timed auto-release',
        () async {
      final tempDir =
          await Directory.systemTemp.createTemp('map_manual_ducking_test_');
      final toneFile = File('${tempDir.path}/tone_440hz.wav')
        ..writeAsBytesSync(_buildSineWavBytes(durationMs: 2500));
      final recUnduckedAll = File('${tempDir.path}/unducked_all.wav');
      final recDuckedAll = File('${tempDir.path}/ducked_all.wav');
      final recDuckedMusicOnly = File('${tempDir.path}/ducked_music_only.wav');

      Future<int> peakPcm16(File wavFile) async {
        final bytes = await wavFile.readAsBytes();
        final data = ByteData.sublistView(bytes, 44);
        var maxSample = 0;
        for (var i = 0; i + 1 < data.lengthInBytes; i += 2) {
          final v = data.getInt16(i, Endian.little).abs();
          if (v > maxSample) maxSample = v;
        }
        return maxSample;
      }

      try {
        await expectLater(
          engine.action.setDucking(true, duckingDb: 6.0),
          throwsArgumentError,
        );
        await expectLater(
          engine.action.setDucking(true, attackMs: 0.0),
          throwsArgumentError,
        );
        await expectLater(
          engine.action.setDucking(true, releaseMs: -5.0),
          throwsArgumentError,
        );
        await expectLater(
          engine.action
              .setDucking(true, duration: const Duration(milliseconds: -10)),
          throwsArgumentError,
        );

        await engine.action.setVolume(0.8);
        await awaitStateOrStream<double>(
          stream: engine.stream.volume,
          current: () => engine.state.volume,
          predicate: (v) => (v - 0.8).abs() < 1e-4,
        );

        // Ensure looping music tone is playing for both All & MusicMix checks.
        await engine.action
            .setQueue([AudioSource(toneFile.path, data: 'Tone')]);
        await engine.action.setLoopMode(LoopMode.one);
        await engine.action.play();
        await waitForAudioProgress(
          engine,
          minDelta: const Duration(milliseconds: 60),
        );

        // 1. Baseline unducked AudioOutputSource.all recording.
        await engine.action.startRecording(
          recUnduckedAll.path,
          source: AudioOutputSource.all,
        );
        await waitForRecordingProgress(
          engine,
          minRecorded: const Duration(milliseconds: 100),
        );
        await engine.action.stopRecording();

        // 2. Engage manual ducking: state.volume remains 0.8, isDuckingActive flips true.
        await engine.action.setDucking(
          true,
          duckingDb: -12.0,
          attackMs: 10.0,
          releaseMs: 30.0,
        );
        await awaitStateOrStream<bool>(
          stream: engine.stream.isDuckingActive,
          current: () => engine.state.isDuckingActive,
          predicate: (active) => active,
        );
        expect(engine.state.volume, closeTo(0.8, 1e-4));

        // Let attack settle, then capture AudioOutputSource.all and MusicMix.
        await Future<void>.delayed(const Duration(milliseconds: 60));
        await engine.action.startRecording(
          recDuckedAll.path,
          source: AudioOutputSource.all,
        );
        await waitForRecordingProgress(
          engine,
          minRecorded: const Duration(milliseconds: 100),
        );
        await engine.action.stopRecording();

        await engine.action.startRecording(
          recDuckedMusicOnly.path,
          source: AudioOutputSource.musicMix,
        );
        await waitForRecordingProgress(
          engine,
          minRecorded: const Duration(milliseconds: 100),
        );
        await engine.action.stopRecording();

        final baselinePeak = await peakPcm16(recUnduckedAll);
        final duckedAllPeak = await peakPcm16(recDuckedAll);
        final duckedMusicPeak = await peakPcm16(recDuckedMusicOnly);

        expect(baselinePeak, greaterThan(2000));
        expect(
          duckedAllPeak,
          lessThan((baselinePeak * 0.4).round()),
          reason:
              'Manual duck (-12 dB) must noticeably attenuate AudioOutputSource.all',
        );
        expect(
          duckedMusicPeak,
          greaterThan((baselinePeak * 0.75).round()),
          reason:
              'AudioOutputSource.musicMix must stay pure without ducking attenuation',
        );

        // 3. Disengage manually and verify clean release.
        await engine.action.setDucking(false, releaseMs: 20.0);
        await awaitStateOrStream<bool>(
          stream: engine.stream.isDuckingActive,
          current: () => engine.state.isDuckingActive,
          predicate: (active) => !active,
        );
        expect(engine.state.volume, closeTo(0.8, 1e-4));

        // 4. Timed auto-release without calling setDucking(false).
        await engine.action.setDucking(
          true,
          duckingDb: -12.0,
          attackMs: 10.0,
          releaseMs: 25.0,
          duration: const Duration(milliseconds: 120),
        );
        await awaitStateOrStream<bool>(
          stream: engine.stream.isDuckingActive,
          current: () => engine.state.isDuckingActive,
          predicate: (active) => active,
        );
        await awaitStateOrStream<bool>(
          stream: engine.stream.isDuckingActive,
          current: () => engine.state.isDuckingActive,
          predicate: (active) => !active,
          timeout: const Duration(seconds: 5),
        );
        expect(engine.state.volume, closeTo(0.8, 1e-4));
      } finally {
        if (tempDir.existsSync()) {
          tempDir.deleteSync(recursive: true);
        }
      }
    });
  });
}
