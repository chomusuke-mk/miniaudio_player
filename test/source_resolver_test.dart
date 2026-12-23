import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:miniaudio_player/src/resolver/source_resolver.dart';
import 'package:miniaudio_player/src/resolver/source_resolver_io.dart'
    show findBundleFlutterAssetFileForTest;
import 'package:miniaudio_player/src/resolver/ws_stream_provider_common.dart';
import 'package:path/path.dart' as p;

Uint8List _buildTestWavBytes({
  int sampleRate = 44100,
  int channels = 2,
  int durationMs = 600,
}) {
  final numFrames = (sampleRate * durationMs) ~/ 1000;
  final dataBytes = numFrames * channels * 2;
  final totalBytes = 44 + dataBytes;
  final bd = ByteData(totalBytes);

  // RIFF header
  bd.setUint8(0, 0x52); // R
  bd.setUint8(1, 0x49); // I
  bd.setUint8(2, 0x46); // F
  bd.setUint8(3, 0x46); // F
  bd.setUint32(4, totalBytes - 8, Endian.little);
  bd.setUint8(8, 0x57); // W
  bd.setUint8(9, 0x41); // A
  bd.setUint8(10, 0x56); // V
  bd.setUint8(11, 0x45); // E

  // fmt chunk
  bd.setUint8(12, 0x66); // f
  bd.setUint8(13, 0x6D); // m
  bd.setUint8(14, 0x74); // t
  bd.setUint8(15, 0x20); // ' '
  bd.setUint32(16, 16, Endian.little);
  bd.setUint16(20, 1, Endian.little); // PCM
  bd.setUint16(22, channels, Endian.little);
  bd.setUint32(24, sampleRate, Endian.little);
  bd.setUint32(28, sampleRate * channels * 2, Endian.little);
  bd.setUint16(32, channels * 2, Endian.little);
  bd.setUint16(34, 16, Endian.little);

  // data chunk
  bd.setUint8(36, 0x64); // d
  bd.setUint8(37, 0x61); // a
  bd.setUint8(38, 0x74); // t
  bd.setUint8(39, 0x61); // a
  bd.setUint32(40, dataBytes, Endian.little);

  var off = 44;
  for (var i = 0; i < numFrames; i++) {
    final s =
        (math.sin(2.0 * math.pi * 440.0 * i / sampleRate) * 12000).round();
    for (var ch = 0; ch < channels; ch++) {
      bd.setInt16(off, s, Endian.little);
      off += 2;
    }
  }
  return bd.buffer.asUint8List();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    MiniaudioPlayer.globalConfig.logLevel = MiniaudioLogLevel.none;
    await MiniaudioPlayer.ensureInitialized();
  });

  group('URI Normalization & Scheme Dispatch Matrix', () {
    test(
        'normalizes file:// URIs on POSIX and Windows including # and localhost',
        () {
      expect(
        normalizeAudioSourceUri(
          'file:///tmp/%23BrooklynBloodPop%21-SyKo.opus',
          isWeb: false,
          isWindows: false,
          isAndroid: false,
          isDebug: true,
        ).normalizedSource,
        equals('/tmp/#BrooklynBloodPop!-SyKo.opus'),
      );

      expect(
        normalizeAudioSourceUri(
          'file:///tmp/#literal_hash track.mp3',
          isWeb: false,
          isWindows: false,
          isAndroid: false,
          isDebug: true,
        ).normalizedSource,
        equals('/tmp/#literal_hash track.mp3'),
      );

      expect(
        normalizeAudioSourceUri(
          'file://localhost/var/audio/song.flac',
          isWeb: false,
          isWindows: false,
          isAndroid: false,
          isDebug: true,
        ).normalizedSource,
        equals('/var/audio/song.flac'),
      );

      expect(
        normalizeAudioSourceUri(
          'file:///C:/Music/%23track%201.mp3',
          isWeb: false,
          isWindows: true,
          isAndroid: false,
          isDebug: true,
        ).normalizedSource,
        equals(r'C:\Music\#track 1.mp3'),
      );

      expect(
        normalizeAudioSourceUri(
          r'file://C:\Music\#track 1.mp3',
          isWeb: false,
          isWindows: true,
          isAndroid: false,
          isDebug: true,
        ).normalizedSource,
        equals(r'C:\Music\#track 1.mp3'),
      );

      expect(
        normalizeAudioSourceUri(
          'file://nas-box/share/music/song.mp3',
          isWeb: false,
          isWindows: true,
          isAndroid: false,
          isDebug: true,
        ).normalizedSource,
        equals(r'\\nas-box\share\music\song.mp3'),
      );

      final posixHostErr = normalizeAudioSourceUri(
        'file://relative/song.mp3',
        isWeb: false,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(posixHostErr.directErrorCode, equals(MapResult.errorUnsupported));

      final webFileErr = normalizeAudioSourceUri(
        'file:///tmp/song.mp3',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: false,
      );
      expect(webFileErr.directErrorCode, equals(MapResult.errorUnsupported));
    });

    test('preserves Windows drive letters and plain local paths', () {
      final winDrive = normalizeAudioSourceUri(
        r'C:\Audio\#track 1.mp3',
        isWeb: false,
        isWindows: true,
        isAndroid: false,
        isDebug: true,
      );
      expect(winDrive.normalizedSource, equals(r'C:\Audio\#track 1.mp3'));
      expect(winDrive.resolveInDart, isFalse);
      expect(winDrive.hasError, isFalse);
    });

    test(
        'normalizes Web asset:// URLs across release, profile, and debug without HEAD probes',
        () {
      final base =
          Uri.parse('https://user.github.io/miniaudio_player/index.html');
      final releaseHash = normalizeAudioSourceUri(
        'asset://assets/music/#BrooklynBloodPop!-SyKo.opus',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: false,
        webBaseUri: base,
      );
      expect(releaseHash.resolveInDart, isFalse);
      expect(
        releaseHash.normalizedSource,
        equals(
          'https://user.github.io/miniaudio_player/assets/assets/music/%2523BrooklynBloodPop!-SyKo.opus',
        ),
      );

      final debugHash = normalizeAudioSourceUri(
        'asset://assets/music/#BrooklynBloodPop!-SyKo.opus',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
        webBaseUri: base,
      );
      expect(debugHash.resolveInDart, isFalse);
      expect(
        debugHash.normalizedSource,
        equals(
          'https://user.github.io/miniaudio_player/assets/assets/music/%2523BrooklynBloodPop!-SyKo.opus',
        ),
      );

      final debugSpaces = normalizeAudioSourceUri(
        'asset://assets/music/Down Under-Men At Work.m4a',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
        webBaseUri: Uri.parse('http://localhost:36739/'),
      );
      expect(debugSpaces.resolveInDart, isFalse);
      expect(
        debugSpaces.normalizedSource,
        equals(
          'http://localhost:36739/assets/assets/music/Down%2520Under-Men%2520At%2520Work.m4a',
        ),
      );

      final pkgRelease = normalizeAudioSourceUri(
        'package:my_pkg/assets/#track 1.ogg',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: false,
        webBaseUri: Uri.parse('https://app.example.com/'),
      );
      expect(pkgRelease.resolveInDart, isFalse);
      expect(
        pkgRelease.normalizedSource,
        equals(
          'https://app.example.com/assets/packages/my_pkg/assets/%2523track%25201.ogg',
        ),
      );

      final relWeb = normalizeAudioSourceUri(
        'assets/audio/clip.mp3',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: false,
        webBaseUri: base,
      );
      expect(relWeb.resolveInDart, isFalse);
      expect(
        relWeb.normalizedSource,
        equals('assets/audio/clip.mp3'),
      );
      expect(relWeb.strippedOpfsPrefix, isFalse);
    });

    test(
        'normalizes Web OPFS relative/absolute equivalence, optional opfs:// prefix, and strict invalid names',
        () {
      // Equivalence: '/temporal/sistema/test/1.wav' == 'temporal/sistema/test/1.wav' != '1.wav'
      final absWeb = normalizeAudioSourceUri(
        '/temporal/sistema/test/1.wav',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      final relWeb = normalizeAudioSourceUri(
        'temporal/sistema/test/1.wav',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      final rootRel = normalizeAudioSourceUri(
        '1.wav',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      final rootAbs = normalizeAudioSourceUri(
        '/1.wav',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(absWeb.hasError, isFalse);
      expect(absWeb.resolveInDart, isFalse);
      expect(absWeb.normalizedSource, equals('temporal/sistema/test/1.wav'));
      expect(relWeb.normalizedSource, equals(absWeb.normalizedSource));
      expect(rootRel.normalizedSource, equals('1.wav'));
      expect(rootAbs.normalizedSource, equals('1.wav'));
      expect(rootRel.normalizedSource, isNot(equals(absWeb.normalizedSource)));

      // Optional opfs:// on Web is stripped from output and flagged for INFO log
      final prefixedWeb = normalizeAudioSourceUri(
        'OPFS:///temporal/sistema/test/1.wav',
        isWeb: true,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(prefixedWeb.hasError, isFalse);
      expect(prefixedWeb.resolveInDart, isFalse);
      expect(prefixedWeb.strippedOpfsPrefix, isTrue);
      expect(
          prefixedWeb.normalizedSource, equals('temporal/sistema/test/1.wav'));

      final logs = <(MiniaudioLogLevel, String)>[];
      final prevLog = MiniaudioPlayerGlobalConfig.onLog;
      MiniaudioPlayerGlobalConfig.onLog = (lvl, msg) => logs.add((lvl, msg));
      try {
        MapLogger.logRedundantOpfsPrefix(
          'opfs://temporal/sistema/test/1.wav',
          canonicalPath: prefixedWeb.normalizedSource,
        );
        expect(logs, hasLength(1));
        expect(logs.single.$1, equals(MiniaudioLogLevel.info));
        expect(logs.single.$2, contains('unnecessary on Web'));
        expect(logs.single.$2, contains('temporal/sistema/test/1.wav'));
      } finally {
        MiniaudioPlayerGlobalConfig.onLog = prevLog;
      }

      // opfs:// outside Web is rejected with MapResult.errorUnsupported (-10)
      final nonWebOpfs = normalizeAudioSourceUri(
        'opfs://temporal/sistema/test/1.wav',
        isWeb: false,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(nonWebOpfs.directErrorCode, equals(MapResult.errorUnsupported));

      // Strict playback validation rejects invalid OPFS names with -2 without sanitizing
      for (final invalidWebPath in [
        '/',
        'opfs://',
        'opfs:1.wav',
        'temporal/',
        'temporal//1.wav',
        'temporal/./1.wav',
        '../escape.wav',
        r'temporal\1.wav',
        'dir/bad:name.wav',
        'bad*name?.wav',
        'CON.wav',
        'temporal/aux.flac',
        'dir/file.',
        'dir /file.wav',
        'C:/audio.wav',
        '${'a' * 260}.wav',
      ]) {
        final err = normalizeAudioSourceUri(
          invalidWebPath,
          isWeb: true,
          isWindows: false,
          isAndroid: false,
          isDebug: true,
        );
        expect(
          err.directErrorCode,
          equals(MapResult.errorInvalidArgs),
          reason: '"$invalidWebPath" must fail strict OPFS validation with -2',
        );
      }
    });

    test(
        'normalizes data://, data:, icy://, package:, and preserves AudioSource.uri',
        () {
      final wavBytes = _buildTestWavBytes(durationMs: 120);
      final b64 = base64Encode(wavBytes);
      final dataSlash = AudioSource('data://audio/wav;base64,$b64');
      expect(dataSlash.isMemory, isTrue);
      expect(dataSlash.bytes, equals(wavBytes));

      final pkgNative = normalizeAudioSourceUri(
        'package:my_pkg/assets/sfx.wav',
        isWeb: false,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(pkgNative.normalizedSource,
          equals('asset://packages/my_pkg/assets/sfx.wav'));
      expect(pkgNative.resolveInDart, isTrue);

      final icyNorm = normalizeAudioSourceUri(
        'icy://radio.example.com:8000/stream',
        isWeb: false,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(icyNorm.normalizedSource,
          equals('http://radio.example.com:8000/stream'));
      expect(icyNorm.resolveInDart, isFalse);

      final assetSrc =
          AudioSource('asset://assets/music/#BrooklynBloodPop!-SyKo.opus');
      expect(
        assetSrc.uri,
        equals('asset://assets/music/#BrooklynBloodPop!-SyKo.opus'),
      );
    });

    test(
        'assigns descriptive errorUnsupported (-10) and errorInvalidArgs (-2) cleanly',
        () {
      for (final uri in [
        'ftp://files.example.com/song.mp3',
        'ftps://files.example.com/song.mp3',
        'sftp://host/song.mp3',
        'rtsp://cam.local/audio',
        'rtmp://live.example.com/app',
        'ipod-library://item/123',
        'phasset://abc',
        'blob:https://example.com/uuid',
      ]) {
        final res = normalizeAudioSourceUri(
          uri,
          isWeb: false,
          isWindows: false,
          isAndroid: false,
          isDebug: true,
        );
        expect(
          res.directErrorCode,
          equals(MapResult.errorUnsupported),
          reason: '$uri must be explicitly rejected with errorUnsupported',
        );
        expect(res.directErrorMessage, isNotEmpty);
      }

      for (final badUri in [
        '',
        '   ',
        'data:audio/wav;base64_no_comma',
        'package:no_slash_pkg',
        'ws:///no_host',
      ]) {
        final res = normalizeAudioSourceUri(
          badUri,
          isWeb: false,
          isWindows: false,
          isAndroid: false,
          isDebug: true,
        );
        expect(
          res.directErrorCode,
          equals(MapResult.errorInvalidArgs),
          reason: '"$badUri" must fail with errorInvalidArgs',
        );
      }

      final nonAndroidContent = normalizeAudioSourceUri(
        'content://media/external/audio/media/42',
        isWeb: false,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(nonAndroidContent.directErrorCode,
          equals(MapResult.errorUnsupported));

      final androidContent = normalizeAudioSourceUri(
        'content://media/external/audio/media/42',
        isWeb: false,
        isWindows: false,
        isAndroid: true,
        isDebug: true,
      );
      expect(androidContent.hasError, isFalse);
      expect(androidContent.resolveInDart, isFalse);

      final nonAndroidResource = normalizeAudioSourceUri(
        'android.resource://com.example.app/raw/tone',
        isWeb: false,
        isWindows: false,
        isAndroid: false,
        isDebug: true,
      );
      expect(nonAndroidResource.directErrorCode,
          equals(MapResult.errorUnsupported));

      final androidResource = normalizeAudioSourceUri(
        'android.resource://com.example.app/raw/tone',
        isWeb: false,
        isWindows: false,
        isAndroid: true,
        isDebug: true,
      );
      expect(androidResource.hasError, isFalse);
      expect(androidResource.resolveInDart, isFalse);
    });
  });

  group('End-to-End Resolution & Error Handling', () {
    test(
        'unsupported and malformed sources fail cleanly on analyzeAudio, analyzeAudioSync, and player',
        () async {
      await expectLater(
        () => MiniaudioPlayer.analyzeAudio('ftp://example.com/track.mp3'),
        throwsA(
          isA<MiniaudioPlayerException>().having(
              (e) => e.errorCode, 'errorCode', MapResult.errorUnsupported),
        ),
      );

      expect(
        () => MiniaudioPlayer.analyzeAudioSync('rtsp://example.com/live'),
        throwsA(
          isA<MiniaudioPlayerException>().having(
              (e) => e.errorCode, 'errorCode', MapResult.errorUnsupported),
        ),
      );

      expect(
        () => MiniaudioPlayer.analyzeAudioSync('asset://assets/test_tone.wav'),
        throwsA(
          isA<MiniaudioPlayerException>()
              .having(
                  (e) => e.errorCode, 'errorCode', MapResult.errorUnsupported)
              .having((e) => e.message, 'message', contains('analyzeAudio()')),
        ),
      );

      final player = MiniaudioPlayer();
      try {
        await expectLater(
          () => player.action
              .setQueue([AudioSource('ftp://example.com/a.mp3')]).then(
                  (_) => player.action.play()),
          throwsA(isA<MiniaudioPlayerException>()),
        );
      } finally {
        await player.dispose();
      }
    });

    test('file:// with # and spaces plays and analyzes cleanly', () async {
      final tmpDir = await Directory.systemTemp.createTemp('map_file_uri_');
      try {
        final audioFile = File('${tmpDir.path}/#Test Track #1.wav');
        await audioFile.writeAsBytes(_buildTestWavBytes(durationMs: 700));
        final fileUri = Uri.file(audioFile.path).toString();
        final rawConcatUri = 'file://${audioFile.path}';

        for (final uri in [fileUri, rawConcatUri]) {
          final analysis = await MiniaudioPlayer.analyzeAudio(uri);
          expect(analysis.audioInfo.duration?.inMilliseconds, greaterThan(500));

          final syncAnalysis = MiniaudioPlayer.analyzeAudioSync(uri);
          expect(syncAnalysis.audioInfo.duration?.inMilliseconds,
              greaterThan(500));

          final player = MiniaudioPlayer(queue: [AudioSource(uri)]);
          try {
            await player.action.play();
            expect(player.state.duration?.inMilliseconds, greaterThan(500));
            expect(player.state.isPlaying, isTrue);
            await player.action.pause();
          } finally {
            await player.dispose();
          }
        }
      } finally {
        await tmpDir.delete(recursive: true);
      }
    });

    test(
        'asset:// plays, pre-warms crossfade, analyzes, and decodes SFX via TestAssetBundle',
        () async {
      final wavBytes = _buildTestWavBytes(durationMs: 700);
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

      Future<ByteData?> assetHandler(ByteData? message) async {
        final key = utf8.decode(message!.buffer.asUint8List(
          message.offsetInBytes,
          message.lengthInBytes,
        ));
        if (key == 'assets/test%20%231.wav' || key == 'assets/test #1.wav') {
          return ByteData.sublistView(wavBytes);
        }
        if (key == 'packages/sample_pkg/assets/bell.wav') {
          return ByteData.sublistView(wavBytes);
        }
        return null;
      }

      messenger.setMockMessageHandler('flutter/assets', assetHandler);
      addTearDown(
          () => messenger.setMockMessageHandler('flutter/assets', null));

      final analysis =
          await MiniaudioPlayer.analyzeAudio('asset://assets/test #1.wav');
      expect(analysis.audioInfo.duration?.inMilliseconds, greaterThan(500));

      final pkgAnalysis = await MiniaudioPlayer.analyzeAudio(
          'package:sample_pkg/assets/bell.wav');
      expect(pkgAnalysis.audioInfo.duration?.inMilliseconds, greaterThan(500));

      await expectLater(
        () => MiniaudioPlayer.analyzeAudio('asset://assets/missing_audio.wav'),
        throwsA(
          isA<MiniaudioPlayerException>().having(
              (e) => e.errorCode, 'errorCode', MapResult.errorFileNotFound),
        ),
      );

      final player = MiniaudioPlayer(
        queue: [
          AudioSource('asset://assets/test #1.wav'),
          AudioSource('package:sample_pkg/assets/bell.wav'),
        ],
      );
      try {
        await player.action.play();
        expect(player.state.isPlaying, isTrue);
        expect(player.state.duration?.inMilliseconds, greaterThan(500));

        await player.action.setEffects([
          AudioEffect(
            id: 'sfx_asset',
            source: AudioSource('asset://assets/test #1.wav'),
          ),
        ]);
        final voice = await player.action.playEffect('sfx_asset');
        expect(voice.id, greaterThan(0));
        await player.action.stopAllEffects();
      } finally {
        await player.dispose();
      }
    });

    test(
        'ws:// streams binary WAV from loopback WebSocket and cleans up on dispose',
        () async {
      final wavBytes = _buildTestWavBytes(durationMs: 2500);
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));

      final sub = server.listen((HttpRequest req) async {
        final socket = await WebSocketTransformer.upgrade(req);
        // Split header and PCM chunks to exercise multi-frame FIFO slicing.
        socket.add(wavBytes.sublist(0, 64));
        var offset = 64;
        while (offset < wavBytes.length) {
          final end = (offset + 4096).clamp(0, wavBytes.length);
          socket.add(wavBytes.sublist(offset, end));
          offset = end;
        }
        await socket.close();
      });
      addTearDown(sub.cancel);

      final wsUrl = 'ws://127.0.0.1:${server.port}/live.wav';
      final player = MiniaudioPlayer(queue: [AudioSource(wsUrl)]);
      try {
        await player.action.play();
        expect(player.state.isPlaying, isTrue);
        await player.action.stop();
      } finally {
        await player.dispose();
      }

      // Unreachable WebSocket port must fail cleanly rather than hanging.
      final unreachablePlayer = MiniaudioPlayer();
      try {
        await expectLater(
          () => unreachablePlayer.action.setQueue([
            AudioSource('ws://127.0.0.1:${server.port + 1}/bad.wav')
          ]).then((_) => unreachablePlayer.action.play()),
          throwsA(isA<MiniaudioPlayerException>()),
        );
      } finally {
        await unreachablePlayer.dispose();
      }
    });

    test(
        'WebSocketFifoBuffer preserves partial frame offsets and enforces backpressure bound',
        () async {
      final fifo = WebSocketFifoBuffer(maxBufferedBytes: 16);
      fifo.push(Uint8List.fromList([1, 2, 3, 4, 5, 6]));
      fifo.push(Uint8List.fromList([7, 8, 9, 10]));

      final head = await fifo.readUpTo(4);
      expect(head, equals(Uint8List.fromList([1, 2, 3, 4])));

      final mid = await fifo.readUpTo(4);
      expect(mid, equals(Uint8List.fromList([5, 6, 7, 8])));

      // Push 15 bytes exceeding maxBufferedBytes (16): 2 + 15 = 17 > 16 -> evicts oldest [9, 10].
      fifo.push(Uint8List.fromList(List<int>.generate(15, (i) => 20 + i)));
      fifo.markClosed();

      final tail = await fifo.readUpTo(64);
      expect(tail,
          equals(Uint8List.fromList(List<int>.generate(15, (i) => 20 + i))));
      expect(await fifo.readUpTo(64), isEmpty);
    });

    test(
        'data://, file://, and unbundled asset errors work cleanly inside Isolate.run',
        () async {
      final wavBytes = _buildTestWavBytes(durationMs: 400);
      final dataUri = 'data://audio/wav;base64,${base64Encode(wavBytes)}';
      final tmpDir = await Directory.systemTemp.createTemp('map_isolate_');
      try {
        final file = File('${tmpDir.path}/iso_tone.wav');
        await file.writeAsBytes(wavBytes);
        final fileUri = Uri.file(file.path).toString();

        // Isolate.run without ServicesBinding: data:// and file:// work cleanly, while
        // an unbundled DevFS asset:// returns errorInvalidState (-7) cleanly.
        final isoResult = await Isolate.run(() async {
          MiniaudioPlayer.globalConfig.logLevel = MiniaudioLogLevel.none;
          await MiniaudioPlayer.ensureInitialized();

          final dataRes = await MiniaudioPlayer.analyzeAudio(dataUri);
          final fileRes = MiniaudioPlayer.analyzeAudioSync(fileUri);

          var unbundledCode = 0;
          var unbundledMsg = '';
          try {
            await MiniaudioPlayer.analyzeAudio(
                'asset://assets/iso_missing.wav');
          } on MiniaudioPlayerException catch (e) {
            unbundledCode = e.errorCode ?? 0;
            unbundledMsg = e.message;
          }

          return <Object?>[
            dataRes.audioInfo.duration?.inMilliseconds,
            fileRes.audioInfo.duration?.inMilliseconds,
            unbundledCode,
            unbundledMsg,
          ];
        });

        expect(isoResult[0] as int, greaterThan(300));
        expect(isoResult[1] as int, greaterThan(300));
        expect(isoResult[2], equals(MapResult.errorInvalidState));
        expect(isoResult[3] as String, contains('ServicesBinding'));
      } finally {
        await tmpDir.delete(recursive: true);
      }
    });

    test(
        'extractExtensionHintFromSource preserves # in local paths and strips query/fragment on URLs',
        () {
      expect(
        extractExtensionHintFromSource(
            'assets/music/#BrooklynBloodPop!-SyKo.opus'),
        equals('opus'),
      );
      expect(
        extractExtensionHintFromSource('/tmp/song#live.flac'),
        equals('flac'),
      );
      expect(
        extractExtensionHintFromSource(
            'wss://audio.example.com/live.ogg?token=1#top'),
        equals('ogg'),
      );
      expect(
        extractExtensionHintFromSource(
            'content://media/external/audio/media/42.mp3?foo=bar'),
        equals('mp3'),
      );
    });

    test(
        'Dart resolver rejects native Android schemes on host VM without MethodChannel',
        () async {
      expect(isAndroidNativeAssetFastPathSupported, equals(Platform.isAndroid));

      for (final uri in <String>[
        'content://media/external/audio/media/42',
        'android.resource://dev.chomusuke.app/raw/tone',
      ]) {
        final res = await resolveSourceAsync(uri);
        expect(
          res,
          isA<DartResolvedError>().having(
            (e) => e.code,
            'code',
            MapResult.errorUnsupported,
          ),
          reason:
              '$uri must be handled natively on Android rather than Dart MethodChannel',
        );
      }
    });

    test(
        'findBundleFlutterAssetFileForTest locates iOS, macOS, and Linux/Windows bundle assets',
        () async {
      final tmp = await Directory.systemTemp.createTemp('map_bundle_assets_');
      try {
        // 1. iOS primary bundle layout: <exe>/Frameworks/App.framework/flutter_assets
        final iosAppExeDir = p.join(tmp.path, 'ios_primary', 'Runner.app');
        final iosPrimaryAsset = File(
          p.join(
            iosAppExeDir,
            'Frameworks',
            'App.framework',
            'flutter_assets',
            'assets',
            'music',
            '%23SyKo%20Song.opus',
          ),
        )..createSync(recursive: true);
        expect(
          findBundleFlutterAssetFileForTest(
            'assets/music/#SyKo Song.opus',
            exeDir: iosAppExeDir,
            isIOS: true,
            isMacOS: false,
          ),
          equals(iosPrimaryAsset.path),
        );

        // 2. iOS alternative Resources layout & top-level flutter_assets layout
        final iosResExeDir = p.join(tmp.path, 'ios_res', 'Runner.app');
        final iosResAsset = File(
          p.join(
            iosResExeDir,
            'Frameworks',
            'App.framework',
            'Resources',
            'flutter_assets',
            'assets',
            'tone.wav',
          ),
        )..createSync(recursive: true);
        expect(
          findBundleFlutterAssetFileForTest(
            'assets/tone.wav',
            exeDir: iosResExeDir,
            isIOS: true,
            isMacOS: false,
          ),
          equals(iosResAsset.path),
        );

        final iosRootExeDir = p.join(tmp.path, 'ios_root', 'Runner.app');
        final iosRootAsset = File(
          p.join(
            iosRootExeDir,
            'flutter_assets',
            'packages',
            'pkg_a',
            'clip.mp3',
          ),
        )..createSync(recursive: true);
        expect(
          findBundleFlutterAssetFileForTest(
            'packages/pkg_a/clip.mp3',
            exeDir: iosRootExeDir,
            isIOS: true,
            isMacOS: false,
          ),
          equals(iosRootAsset.path),
        );

        // Reject traversal keys cleanly
        expect(
          findBundleFlutterAssetFileForTest(
            '../secrets.wav',
            exeDir: iosAppExeDir,
            isIOS: true,
            isMacOS: false,
          ),
          isNull,
        );

        // 3. macOS bundle layout: <exe>/../Frameworks/App.framework/Resources/flutter_assets
        final macExeDir =
            p.join(tmp.path, 'mac', 'Runner.app', 'Contents', 'MacOS');
        Directory(macExeDir).createSync(recursive: true);
        final macAsset = File(
          p.join(
            tmp.path,
            'mac',
            'Runner.app',
            'Contents',
            'Frameworks',
            'App.framework',
            'Resources',
            'flutter_assets',
            'assets',
            'mac.flac',
          ),
        )..createSync(recursive: true);
        expect(
          findBundleFlutterAssetFileForTest(
            'assets/mac.flac',
            exeDir: macExeDir,
            isIOS: false,
            isMacOS: true,
          ),
          equals(macAsset.path),
        );

        // 4. Linux / Windows bundle layout: <exe>/data/flutter_assets
        final desktopExeDir = p.join(tmp.path, 'desktop');
        final desktopAsset = File(
          p.join(
            desktopExeDir,
            'data',
            'flutter_assets',
            'assets',
            'desk.mp3',
          ),
        )..createSync(recursive: true);
        expect(
          findBundleFlutterAssetFileForTest(
            'assets/desk.mp3',
            exeDir: desktopExeDir,
            isIOS: false,
            isMacOS: false,
          ),
          equals(desktopAsset.path),
        );
      } finally {
        await tmp.delete(recursive: true);
      }
    });
  });
}
