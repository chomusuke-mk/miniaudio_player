import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show PlatformInt64Util;
import 'package:flutter_test/flutter_test.dart';
import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:miniaudio_player/src/rust/api/types.dart' as rust_types;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    await MiniaudioPlayer.ensureInitialized();
  });

  group('Misnamed Files and Extensionless URLs Handling', () {
    late MiniaudioPlayer player;
    late Directory tempDir;

    setUp(() async {
      player = MiniaudioPlayer(queue: [
        AudioSource('example/assets/music/tripartite/eof_chirp.mp3')
      ]);
      tempDir = Directory.systemTemp.createTempSync('miniaudio_codec_test_');
    });

    tearDown(() async {
      await player.dispose();
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });

    test('Plays MP3 correctly when file is renamed with wrong extension (.wav)',
        () async {
      final srcFile = File('example/assets/music/01_Apex_Momentum.mp3');
      if (!srcFile.existsSync()) return;

      final misnamed = File('${tempDir.path}/track_actually_mp3.wav');
      misnamed.writeAsBytesSync(srcFile.readAsBytesSync());

      await player.action.setQueue([AudioSource(misnamed.path)]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);

      await player.action.stop();
    });

    test('Plays FLAC correctly when file has NO extension at all', () async {
      final srcFile = File('example/assets/music/04_Belaya_Tishina.flac');
      if (!srcFile.existsSync()) return;

      final extensionless = File('${tempDir.path}/audio_stream_payload');
      extensionless.writeAsBytesSync(srcFile.readAsBytesSync());

      await player.action.setQueue([AudioSource(extensionless.path)]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);

      await player.action.stop();
    });

    test('Plays AAC M4A correctly when file has .bin extension', () async {
      final srcFile = File('example/assets/music/06_Calculated_Motion_aac.m4a');
      if (!srcFile.existsSync()) return;

      final misnamed = File('${tempDir.path}/opaque_blob.bin');
      misnamed.writeAsBytesSync(srcFile.readAsBytesSync());

      await player.action.setQueue([AudioSource(misnamed.path)]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);

      await player.action.stop();
    });
  });

  group('Second-Based Buffer Configuration and Telemetry', () {
    late MiniaudioPlayer player;

    setUp(() {
      player = MiniaudioPlayer(queue: [
        AudioSource('example/assets/music/tripartite/eof_chirp.mp3')
      ]);
    });

    tearDown(() async {
      await player.dispose();
    });

    test('Global config accepts typed Duration buffer settings', () {
      MiniaudioPlayer.config(
        bufferLocalDuration: const Duration(seconds: 8),
        bufferNetworkDuration: const Duration(seconds: 30),
        bufferLiveStreamDuration: const Duration(seconds: 15),
        bufferBehindLocalDuration: const Duration(seconds: 4),
        bufferBehindNetworkDuration: const Duration(seconds: 12),
        bufferBehindLiveStreamDuration: const Duration(seconds: 6),
      );

      expect(MiniaudioPlayer.globalConfig.bufferLocalDuration.inSeconds,
          equals(8));
      expect(MiniaudioPlayer.globalConfig.bufferNetworkDuration.inSeconds,
          equals(30));
      expect(MiniaudioPlayer.globalConfig.bufferLiveStreamDuration.inSeconds,
          equals(15));
      expect(MiniaudioPlayer.globalConfig.bufferBehindLocalDuration.inSeconds,
          equals(4));
      expect(MiniaudioPlayer.globalConfig.bufferBehindNetworkDuration.inSeconds,
          equals(12));
      expect(
          MiniaudioPlayer.globalConfig.bufferBehindLiveStreamDuration.inSeconds,
          equals(6));
    });

    test('Buffer telemetry properties', () {
      const buffer = Buffer(
        start: Duration(seconds: 5),
        end: Duration(seconds: 25),
        isBuffering: false,
      );

      expect(buffer.start, equals(const Duration(seconds: 5)));
      expect(buffer.end, equals(const Duration(seconds: 25)));
      expect(buffer.isBuffering, isFalse);
    });

    test('Playback populates sampleRate, channels, and buffered telemetry',
        () async {
      final file = File('example/assets/music/01_Apex_Momentum.mp3');
      if (!file.existsSync()) return;

      await player.action.setQueue([AudioSource(file.path)]);
      await player.action.play();

      expect(player.state.audioInfo?.sampleRate, greaterThan(0));
      expect(player.state.audioInfo?.channels, greaterThan(0));

      final buf = player.state.buffer;
      expect(buf, isNotNull);
      expect(buf.end, greaterThanOrEqualTo(Duration.zero));

      await player.action.stop();
    });

    test(
        'Error 7: IsBuffering(false) clears state.buffer.isBuffering immediately even when range is unchanged',
        () async {
      final emittedBuffers = <Buffer>[];
      final emittedBuffering = <bool>[];
      final bufSub = player.stream.buffer.listen(emittedBuffers.add);
      final isBufSub = player.stream.isBuffering.listen(emittedBuffering.add);

      try {
        player.dispatchRustEventForTesting(
          const rust_types.RustPlayerEvent.isBuffering(true),
        );
        player.dispatchRustEventForTesting(
          rust_types.RustPlayerEvent.buffer(
            rust_types.RustBuffer(
              startMs: PlatformInt64Util.from(5000),
              endMs: PlatformInt64Util.from(12000),
              isBuffering: true,
            ),
          ),
        );

        expect(player.state.isBuffering, isTrue);
        expect(player.state.buffer.isBuffering, isTrue);

        // Native DecoderWorker clears buffering on seek completion before the next block loads.
        player.dispatchRustEventForTesting(
          const rust_types.RustPlayerEvent.isBuffering(false),
        );
        player.dispatchRustEventForTesting(
          rust_types.RustPlayerEvent.buffer(
            rust_types.RustBuffer(
              startMs: PlatformInt64Util.from(5000),
              endMs: PlatformInt64Util.from(12000),
              isBuffering: false,
            ),
          ),
        );

        await Future<void>.delayed(Duration.zero);

        expect(player.state.isBuffering, isFalse);
        expect(player.state.buffer.isBuffering, isFalse);
        expect(player.state.buffer.start, equals(const Duration(seconds: 5)));
        expect(player.state.buffer.end, equals(const Duration(seconds: 12)));
        expect(emittedBuffering, equals([true, false]));
        // Initial [0..0, true] -> [5000..12000, true] -> [5000..12000, false] (no duplicate)
        expect(
          emittedBuffers.where((b) => !b.isBuffering).length,
          equals(1),
        );
        expect(emittedBuffers.last.isBuffering, isFalse);
      } finally {
        await bufSub.cancel();
        await isBufSub.cancel();
      }
    });
  });
}
