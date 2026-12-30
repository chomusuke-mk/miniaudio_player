// ignore_for_file: avoid_print
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

import 'helpers/concurrency_test_utils.dart';

/// Helper to log actions and player state during chaotic operations,
/// dumped on failure to pinpoint exact errors.
class LocalChaosTrace {
  final List<String> _entries = [];

  void log(String action, [Map<String, dynamic>? details]) {
    final ts = DateTime.now().toIso8601String().substring(11, 23);
    final detailStr =
        details != null ? ' | details=${jsonEncode(details)}' : '';
    _entries.add('[$ts] $action$detailStr');
  }

  void dump() {
    print('\n========== LOCAL CHAOS ACTION TRACE ==========');
    for (final e in _entries) {
      print(e);
    }
    print('==============================================\n');
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    await MiniaudioPlayer.ensureInitialized();
  });

  final dir = Directory('example/assets/music');
  final allFiles = dir.listSync().whereType<File>().toList();
  allFiles.sort((a, b) => a.path.compareTo(b.path));

  // Filter supported files
  final supportedFiles = allFiles.where((f) {
    final ext = f.path.split('.').last.toLowerCase();
    return miniAudioPlayerSupportedExtensions.contains(ext);
  }).toList();

  // =========================================================================
  // Group 1: Local Files Matrix (Direct Filesystem Playback & Accurate Seeking)
  // =========================================================================
  group('Local Files Matrix Playback & Seeking (setQueue + play)', () {
    late MiniaudioPlayer player;

    setUp(() => player = MiniaudioPlayer(
        queue: [AudioSource('example/assets/music/tripartite/eof_chirp.mp3')]));
    tearDown(() async => await player.dispose());

    for (final file in supportedFiles) {
      final fileName = file.uri.pathSegments.last;
      test('1.setQueue: $fileName', () async {
        // 1. setQueue & play
        await player.action.setQueue([AudioSource(file.path)]);
        await player.action.play();
        final duration = player.state.duration;
        expect(duration?.inMilliseconds, greaterThan(0),
            reason: '$fileName duration should be greater than 0');

        expect(player.state.isPlaying, isTrue,
            reason: '$fileName should be playing');
        expect(player.state.position.inMilliseconds, greaterThanOrEqualTo(0),
            reason: '$fileName position should be non-negative');

        // 3. seek
        if (duration != null && duration > const Duration(seconds: 3)) {
          const seekTarget = Duration(seconds: 2);
          await player.action.seek(seekTarget);
          final posAfterSeek = player.state.position.inMilliseconds;
          expect((posAfterSeek - 2000).abs(), lessThanOrEqualTo(1000),
              reason:
                  '$fileName position after seek should be near 2000 ms (was $posAfterSeek)');
        }
        // 4. pause
        await player.action.pause();
        expect(player.state.isPlaying, isFalse);

        // 5. stop
        await player.action.stop();
        expect(player.state.isPlaying, isFalse);
      }, timeout: const Timeout(Duration(seconds: 15)));
    }
  });

  // =========================================================================
  // Group 2: Direct In-Memory Buffer Matrix
  // =========================================================================
  group('Local In-Memory Buffer Matrix', () {
    late MiniaudioPlayer player;

    setUp(() => player = MiniaudioPlayer(
        queue: [AudioSource('example/assets/music/tripartite/eof_chirp.mp3')]));
    tearDown(() async => await player.dispose());

    for (final file in supportedFiles) {
      // HLS .m3u8 playlists are external-segment manifests and cannot resolve
      // relative `.ts` chunks from raw context-free in-memory bytes alone.
      if (file.path.toLowerCase().endsWith('.m3u8')) continue;
      final fileName = file.uri.pathSegments.last;
      test('2.memory: $fileName', () async {
        final bytes = await file.readAsBytes();

        await player.action.setQueue([AudioSource(bytes)]);
        await player.action.play();
        final duration = player.state.duration;
        expect(duration?.inMilliseconds, greaterThan(0),
            reason: '$fileName in-memory duration should be > 0');

        expect(player.state.isPlaying, isTrue,
            reason: '$fileName in-memory should be playing');

        // Seek validation in memory
        if (duration != null && duration > const Duration(seconds: 3)) {
          const seekTarget = Duration(seconds: 2);
          await player.action.seek(seekTarget);
          final posAfterSeek = player.state.position.inMilliseconds;
          expect((posAfterSeek - 2000).abs(), lessThanOrEqualTo(1000),
              reason:
                  '$fileName in-memory position after seek should be near 2000 ms (was $posAfterSeek)');
        }

        await player.action.stop();
        expect(player.state.isPlaying, isFalse);
      }, timeout: const Timeout(Duration(seconds: 15)));
    }
  });

  // =========================================================================
  // Group 3: Asset Playback Matrix
  // =========================================================================
  group('Local Asset Playback Matrix', () {
    late MiniaudioPlayer player;

    setUp(() => player = MiniaudioPlayer(
        queue: [AudioSource('example/assets/music/tripartite/eof_chirp.mp3')]));
    tearDown(() async => await player.dispose());

    const representativeFormats = [
      'mp3',
      'wav',
      'flac',
      'ogg',
      'opus',
      'aac',
      'm4a',
      'aiff',
    ];

    for (final fmt in representativeFormats) {
      final match = supportedFiles.firstWhere(
        (f) => f.path.toLowerCase().endsWith('.$fmt'),
        orElse: () => supportedFiles.first,
      );
      final fileName = match.uri.pathSegments.last;

      test('3.asset: $fileName ($fmt)', () async {
        final assetKey = 'example/assets/music/$fileName';
        await player.action.setQueue([AudioSource(assetKey)]);
        await player.action.play();
        expect(player.state.duration?.inMilliseconds, greaterThan(0));
        expect(player.state.isPlaying, isTrue);

        await player.action.stop();
        expect(player.state.isPlaying, isFalse);
      }, timeout: const Timeout(Duration(seconds: 15)));
    }
  });

  // =========================================================================
  // Group 4: Polymorphic AudioSource & File Inputs
  // =========================================================================
  group('Polymorphic Local Source Types (AudioSource & File)', () {
    late MiniaudioPlayer player;

    setUp(() => player = MiniaudioPlayer(
        queue: [AudioSource('example/assets/music/tripartite/eof_chirp.mp3')]));
    tearDown(() async => await player.dispose());

    test('4.1: AudioSource with file path plays local file', () async {
      final file = File('example/assets/music/01_Apex_Momentum.mp3');
      await player.action.setQueue([AudioSource(file.path)]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);
      await player.action.stop();
    });

    test('4.2: AudioSource with file:// URI plays local file', () async {
      final file = File('example/assets/music/17_Running_To_Meet_The_Sun.wav');
      await player.action.setQueue([AudioSource(file.absolute.uri)]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);
      await player.action.stop();
    });

    test('4.3: File path passed to player.action.setQueue()', () async {
      final file = File('example/assets/music/04_Belaya_Tishina.flac');
      await player.action.setQueue([AudioSource(file.path)]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);
      await player.action.stop();
    });

    test('4.4: Raw path String passed to player.action.setQueue()', () async {
      await player.action.setQueue(
          [AudioSource('example/assets/music/06_Calculated_Motion_aac.m4a')]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);
      await player.action.stop();
    });
  });

  // =========================================================================
  // Group 5: Corrupt Local File Resilience & State Recovery
  // =========================================================================
  group('Corrupt Local File Resilience & Recovery', () {
    late MiniaudioPlayer player;
    late File corruptFile;

    setUp(() async {
      player = MiniaudioPlayer(queue: [
        AudioSource('example/assets/music/tripartite/eof_chirp.mp3')
      ]);
      corruptFile =
          File('${Directory.systemTemp.path}/temp_corrupt_test_file.mp3');
      // Create artificial garbage file
      await corruptFile
          .writeAsBytes(List<int>.generate(2048, (i) => (i * 7 + 13) % 256));
    });

    tearDown(() async {
      await player.dispose();
      if (corruptFile.existsSync()) {
        await corruptFile.delete();
      }
    });

    test(
        '5.1: Corrupt local file throws controlled exception on play() without breaking player',
        () async {
      // 1. Set queue with corrupt local file and attempt to play
      await player.action.setQueue([AudioSource(corruptFile.path)]);
      await expectLater(
        player.action.play(),
        throwsA(isA<MiniaudioPlayerException>()),
      );

      // 2. Player control methods remain safe
      await player.action.pause();
      await player.action.stop();
      expect(player.state.isPlaying, isFalse);

      // 3. Immediately recover by queueing and playing valid local file
      await player.action
          .setQueue([AudioSource('example/assets/music/01_Apex_Momentum.mp3')]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds, greaterThan(0));
      expect(player.state.isPlaying, isTrue);
      await player.action.stop();
    });
  });

  // =========================================================================
  // Group 6: Unsupported Local Formats Handling
  // =========================================================================
  group('Unsupported Local Format Clean Failure', () {
    late MiniaudioPlayer player;

    setUp(() => player = MiniaudioPlayer(
        queue: [AudioSource('example/assets/music/tripartite/eof_chirp.mp3')]));
    tearDown(() async => await player.dispose());

    test(
        '6.1: Playing unsupported format throws MiniaudioPlayerException gracefully',
        () async {
      final dummyFile = File('${Directory.systemTemp.path}/unsupported.xyz');
      await dummyFile.writeAsString('not a real audio stream');
      try {
        await player.action.setQueue([AudioSource(dummyFile.path)]);
        await expectLater(
          player.action.play(),
          throwsA(isA<MiniaudioPlayerException>()),
        );

        // Player must be immediately reusable
        await player.action.setQueue(
            [AudioSource('example/assets/music/07_Fevered_Strings_alac.m4a')]);
        await player.action.play();
        expect(player.state.duration?.inMilliseconds, greaterThan(0));
        expect(player.state.isPlaying, isTrue);
        await player.action.stop();
      } finally {
        if (dummyFile.existsSync()) {
          await dummyFile.delete();
        }
      }
    });
  });

  // =========================================================================
  // Group 7: Chaotic Local Controls Sequence with Action Trace
  // =========================================================================
  group('Chaotic Local Controls Sequence', () {
    late MiniaudioPlayer player;

    setUp(() => player = MiniaudioPlayer(
        queue: [AudioSource('example/assets/music/tripartite/eof_chirp.mp3')]));
    tearDown(() async => await player.dispose());

    test(
        '7.1: Comprehensive chaotic commands loop with detailed trace validation',
        () async {
      final trace = LocalChaosTrace();

      try {
        const trackA = 'example/assets/music/01_Apex_Momentum.mp3';
        const trackB = 'example/assets/music/06_Calculated_Motion_aac.m4a';
        const trackC = 'example/assets/music/07_Fevered_Strings_alac.m4a';

        // Step 1: Set queue track A and play
        trace.log('Step 1: setQueue(trackA)');
        await player.action.setQueue([AudioSource(trackA)]);
        trace.log('Step 1.1: play()');
        await player.action.play();
        expect(player.state.isPlaying, isTrue);
        trace.log('Step 1.2: state verified playing',
            {'position': player.state.position.inMilliseconds});

        // Step 2: Seek forward while playing
        trace.log('Step 2: seek(2s)');
        await player.action.seek(const Duration(seconds: 2));
        expect(
            player.state.position.inMilliseconds, greaterThanOrEqualTo(1500));
        trace.log('Step 2.1: seek position verified',
            {'position': player.state.position.inMilliseconds});

        // Step 3: Pause while playing
        trace.log('Step 3: pause()');
        await player.action.pause();
        expect(player.state.isPlaying, isFalse);
        trace.log('Step 3.1: paused verified');

        // Step 4: Seek near end while paused
        final nearEnd = (player.state.duration ?? Duration.zero) -
            const Duration(milliseconds: 300);
        trace.log('Step 4: seek near end', {'target': nearEnd.inMilliseconds});
        await player.action.seek(nearEnd);

        // Step 5: Resume play to trigger natural completion
        trace.log('Step 5: play() until completion');
        await player.action.play();
        await awaitStateOrStream<PlaybackState>(
          stream: player.stream.playbackState,
          current: () => player.state.playbackState,
          predicate: (s) => s.isStopped,
          timeout: const Duration(seconds: 3),
          reason: 'Track failed to reach stopped state on EOF',
        );
        expect(player.state.playbackState.isStopped, isTrue);
        expect(player.state.isPlaying, isFalse);
        trace.log('Step 5.1: completed verified');

        // Step 6: Replay from completion auto-rewinds
        trace.log('Step 6: play() from completed state');
        await player.action.play();
        expect(player.state.isPlaying, isTrue);
        expect(player.state.playbackState.isPlaying, isTrue);
        trace.log('Step 6.1: auto-rewind replay verified',
            {'position': player.state.position.inMilliseconds});

        // Step 7: Switch in flight to M4A (AAC) track B
        trace.log('Step 7: switch to track B (M4A AAC)');
        await player.action.setQueue([AudioSource(trackB)]);
        await player.action.play();
        expect(player.state.isPlaying, isTrue);
        expect(player.state.duration?.inMilliseconds, greaterThan(0));
        trace.log('Step 7.1: track B playing verified',
            {'duration': player.state.duration?.inMilliseconds});

        // Step 8: Seek on track B
        trace.log('Step 8: seek(2s) on track B');
        await player.action.seek(const Duration(seconds: 2));
        expect((player.state.position.inMilliseconds - 2000).abs(),
            lessThanOrEqualTo(1000));
        trace.log('Step 8.1: track B seek verified',
            {'position': player.state.position.inMilliseconds});

        // Step 9: Switch in flight to M4A (ALAC) track C
        trace.log('Step 9: switch to track C (M4A ALAC)');
        await player.action.setQueue([AudioSource(trackC)]);
        await player.action.play();
        expect(player.state.isPlaying, isTrue);
        trace.log('Step 9.1: track C playing verified',
            {'duration': player.state.duration?.inMilliseconds});

        // Step 10: Final clean stop
        trace.log('Step 10: stop()');
        await player.action.stop();
        expect(player.state.isPlaying, isFalse);
        trace.log('Step 10.1: clean stop verified');
      } catch (e) {
        trace.dump();
        rethrow;
      }
    }, timeout: const Timeout(Duration(seconds: 30)));
  });

  group('New Formats: DFF and Lyrics3', () {
    late Directory tempDir;

    setUp(() {
      tempDir = Directory.systemTemp.createTempSync('map_new_formats_');
    });

    tearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });

    Uint8List u64Be(int v) =>
        (ByteData(8)..setUint64(0, v, Endian.big)).buffer.asUint8List();
    Uint8List u32Be(int v) =>
        (ByteData(4)..setUint32(0, v, Endian.big)).buffer.asUint8List();
    Uint8List u16Be(int v) =>
        (ByteData(2)..setUint16(0, v, Endian.big)).buffer.asUint8List();

    void pushDffChunk(BytesBuilder dst, String id, Uint8List payload) {
      dst.add(ascii.encode(id));
      dst.add(u64Be(payload.length));
      dst.add(payload);
      if (payload.length.isOdd) dst.addByte(0);
    }

    Uint8List buildSyntheticDff() {
      const rawSr = 2822400;
      const bytesPerCh = rawSr ~/ 10; // ~100 ms
      final body = BytesBuilder();
      pushDffChunk(body, 'FVER', u32Be(0x01050000));

      final prop = BytesBuilder();
      prop.add(ascii.encode('SND '));
      pushDffChunk(prop, 'FS  ', u32Be(rawSr));
      final chnl = BytesBuilder()
        ..add(u16Be(2))
        ..add(ascii.encode('SLFT'))
        ..add(ascii.encode('SRGT'));
      pushDffChunk(prop, 'CHNL', chnl.toBytes());
      final cname = ascii.encode('not compressed');
      final cmpr = BytesBuilder()
        ..add(ascii.encode('DSD '))
        ..addByte(cname.length)
        ..add(cname);
      pushDffChunk(prop, 'CMPR', cmpr.toBytes());
      pushDffChunk(body, 'PROP', prop.toBytes());

      final dsd = BytesBuilder();
      double acc = 0.0;
      for (int i = 0; i < bytesPerCh; i++) {
        int b = 0;
        for (int bit = 0; bit < 8; bit++) {
          final target =
              0.5 * math.sin(2.0 * math.pi * 1000.0 * (i * 8 + bit) / rawSr);
          acc += target;
          final out = acc >= 0.0 ? 1.0 : -1.0;
          acc -= out;
          if (out > 0.0) b |= 1 << (7 - bit);
        }
        dsd.addByte(b);
        dsd.addByte(b);
      }
      pushDffChunk(body, 'DSD ', dsd.toBytes());

      final diin = BytesBuilder();
      final artistBytes = ascii.encode('Dart DFF Artist');
      final titleBytes = ascii.encode('Dart DFF Title');
      pushDffChunk(
          diin,
          'DIAR',
          (BytesBuilder()
                ..add(u32Be(artistBytes.length))
                ..add(artistBytes))
              .toBytes());
      pushDffChunk(
          diin,
          'DITI',
          (BytesBuilder()
                ..add(u32Be(titleBytes.length))
                ..add(titleBytes))
              .toBytes());
      pushDffChunk(body, 'DIIN', diin.toBytes());

      final commentBytes = ascii.encode('Dart DFF Comment');
      final comt = BytesBuilder()
        ..add(u16Be(1))
        ..add(u16Be(2026))
        ..add([12, 29, 12, 0])
        ..add(u16Be(0))
        ..add(u16Be(0))
        ..add(u32Be(commentBytes.length))
        ..add(commentBytes);
      pushDffChunk(body, 'COMT', comt.toBytes());

      final bodyBytes = body.toBytes();
      final out = BytesBuilder()
        ..add(ascii.encode('FRM8'))
        ..add(u64Be(4 + bodyBytes.length))
        ..add(ascii.encode('DSD '))
        ..add(bodyBytes);
      return out.toBytes();
    }

    Uint8List buildLyrics3v2Mp3(String longTitle, String lyrics) {
      final out = BytesBuilder();
      for (int i = 0; i < 8; i++) {
        final frame = Uint8List(417);
        frame[0] = 0xFF;
        frame[1] = 0xFB;
        frame[2] = 0x90;
        out.add(frame);
      }
      void pushField(BytesBuilder dst, String id, String value) {
        dst.add(ascii.encode(id));
        dst.add(ascii.encode(value.length.toString().padLeft(5, '0')));
        dst.add(latin1.encode(value));
      }

      final body = BytesBuilder()..add(ascii.encode('LYRICSBEGIN'));
      pushField(body, 'IND', '110');
      pushField(body, 'LYR', lyrics);
      pushField(body, 'ETT', longTitle);
      final bodyBytes = body.toBytes();
      out.add(bodyBytes);
      out.add(ascii.encode(bodyBytes.length.toString().padLeft(6, '0')));
      out.add(ascii.encode('LYRICS200'));

      final id3v1 = Uint8List(128);
      id3v1.setRange(0, 3, ascii.encode('TAG'));
      id3v1.setRange(3, 33, ascii.encode(longTitle.substring(0, 30)));
      id3v1.setRange(93, 97, ascii.encode('2026'));
      id3v1[127] = 17;
      out.add(id3v1);
      return out.toBytes();
    }

    test('DFF extension listed, analyzed, played and seeked via FFI', () async {
      expect(miniAudioPlayerSupportedExtensions, contains('dff'));

      final dffFile = File('${tempDir.path}/sample.dff')
        ..writeAsBytesSync(buildSyntheticDff());

      final analysis = await MiniaudioPlayer.analyzeAudio(
        dffFile.path,
        metadata: true,
        replayGain: true,
        waveform: true,
      );
      expect(analysis.audioInfo.containerFormat, equals('DFF'));
      expect(analysis.audioInfo.codec, equals('DSD'));
      expect(analysis.metadata, isNotNull);
      expect(analysis.metadata!.tagFormats, contains('DffText'));
      expect(analysis.metadata!.title, equals('Dart DFF Title'));
      expect(analysis.metadata!.trackArtist, equals('Dart DFF Artist'));
      expect(analysis.metadata!.comment, equals('Dart DFF Comment'));

      final player = MiniaudioPlayer<void>();
      addTearDown(player.dispose);
      await player.action.setQueue([AudioSource(dffFile.path)]);
      await player.action.play();
      expect(player.state.isPlaying, isTrue);
      await player.action.seek(const Duration(milliseconds: 50));
      await player.action.stop();
      expect(player.state.isPlaying, isFalse);
    });

    test('Lyrics3v2 MP3 analyzed with untruncated title and lyrics via FFI',
        () async {
      const longTitle = 'A Very Long Dart Lyrics3v2 Track Title Exceeding 30';
      const lyrics = '[00:01]Dart Lyrics Line One\r\n[00:04]Line Two';
      final mp3File = File('${tempDir.path}/lyrics3v2.mp3')
        ..writeAsBytesSync(buildLyrics3v2Mp3(longTitle, lyrics));

      final analysis = await MiniaudioPlayer.analyzeAudio(
        mp3File.path,
        metadata: true,
      );
      expect(analysis.metadata, isNotNull);
      expect(analysis.metadata!.tagFormats, contains('Lyrics3v2'));
      expect(analysis.metadata!.lyrics, equals(lyrics));
      expect(analysis.metadata!.title, equals(longTitle));
    });
  });
}
