import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:miniaudio_player_example/features/console/controllers/audio_engine_controller.dart';
import 'package:miniaudio_player_example/features/routing/widgets/hardware_routing_card.dart';
import 'package:miniaudio_player_example/main.dart';
import 'package:path_provider/path_provider.dart';
import 'package:permission_handler/permission_handler.dart';

Uint8List _wavSine({
  int sampleRate = 48000,
  int channels = 2,
  double durationSeconds = 2.0,
  double frequencyHz = 440.0,
}) {
  final frameCount = (sampleRate * durationSeconds).round();
  final dataBytes = frameCount * channels * 2;
  final totalBytes = 44 + dataBytes;
  final bytes = Uint8List(totalBytes);
  final bd = ByteData.sublistView(bytes);
  void ascii(int o, String s) {
    for (var i = 0; i < s.length; i++) {
      bytes[o + i] = s.codeUnitAt(i);
    }
  }

  ascii(0, 'RIFF');
  bd.setUint32(4, totalBytes - 8, Endian.little);
  ascii(8, 'WAVE');
  ascii(12, 'fmt ');
  bd.setUint32(16, 16, Endian.little);
  bd.setUint16(20, 1, Endian.little);
  bd.setUint16(22, channels, Endian.little);
  bd.setUint32(24, sampleRate, Endian.little);
  bd.setUint32(28, sampleRate * channels * 2, Endian.little);
  bd.setUint16(32, channels * 2, Endian.little);
  bd.setUint16(34, 16, Endian.little);
  ascii(36, 'data');
  bd.setUint32(40, dataBytes, Endian.little);
  for (var f = 0; f < frameCount; f++) {
    final s = (math.sin(2.0 * math.pi * frequencyHz * (f / sampleRate)) * 16000)
        .round();
    for (var c = 0; c < channels; c++) {
      bd.setInt16(44 + (f * channels + c) * 2, s, Endian.little);
    }
  }
  return bytes;
}

Future<void> _waitForPosition(
  MiniaudioPlayer player,
  Duration target, {
  Duration timeout = const Duration(seconds: 6),
}) async {
  final deadline = DateTime.now().add(timeout);
  while (player.state.position < target && DateTime.now().isBefore(deadline)) {
    await Future<void>.delayed(const Duration(milliseconds: 25));
  }
}

class _AndroidMemoryByteProvider implements CustomByteProvider {
  _AndroidMemoryByteProvider(this._bytes, {this.streamId = 701});

  final Uint8List _bytes;

  @override
  final int streamId;

  final List<int> requestedOffsets = [];

  @override
  int? get totalBytes => _bytes.length;

  @override
  bool get isSeekable => true;

  @override
  Future<Uint8List> readBytes(int offset, int length) async {
    requestedOffsets.add(offset);
    if (offset >= _bytes.length) return Uint8List(0);
    final end = math.min(offset + length, _bytes.length);
    return _bytes.sublist(offset, end);
  }

  @override
  Future<void> close() async {}
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  setUpAll(() async {
    await MiniaudioPlayer.ensureInitialized();
  });

  group('Android Full Hardware E2E Matrix', () {
    testWidgets(
      'Group A: All 27 staged local formats play, seek, analyze, and bundled assets play',
      (tester) async {
        final extDir = await getExternalStorageDirectory();
        expect(extDir, isNotNull);
        final fixturesDir = Directory('${extDir!.path}/map_fixtures');
        expect(
          fixturesDir.existsSync(),
          isTrue,
          reason:
              'Staged Android fixtures missing at ${fixturesDir.path}. Push example/assets/music before running.',
        );

        final files = fixturesDir.listSync().whereType<File>().where((f) {
          final ext = f.path.split('.').last.toLowerCase();
          return ext != 'm3u8' &&
              miniAudioPlayerSupportedExtensions.contains(ext);
        }).toList()..sort((a, b) => a.path.compareTo(b.path));

        expect(
          files.length,
          greaterThanOrEqualTo(26),
          reason: 'Expected all staged audio format fixtures',
        );

        final player = MiniaudioPlayer(
          config: const PlayerConfig(sampleRate: 48000, channels: 2),
        );
        addTearDown(player.dispose);

        for (final file in files) {
          final name = file.uri.pathSegments.last;
          await player.action.setQueue([AudioSource(file.path)]);
          await player.action.play();

          expect(
            player.state.isPlaying,
            isTrue,
            reason: '$name should start playing',
          );
          final dur = player.state.duration;
          expect(
            dur?.inMilliseconds,
            greaterThan(0),
            reason: '$name should report positive duration',
          );

          await _waitForPosition(player, const Duration(milliseconds: 40));

          // Elemental ADTS AAC (.aac) is intentionally non-seekable; all other containers seek.
          if (!name.toLowerCase().endsWith('.aac') &&
              dur != null &&
              dur > const Duration(seconds: 4)) {
            await player.action.seek(const Duration(seconds: 2));
            final posMs = player.state.position.inMilliseconds;
            expect(
              posMs,
              inInclusiveRange(1000, 4000),
              reason: '$name seek to 2000ms landed at ${posMs}ms',
            );
          }

          await player.action.pause();
          expect(player.state.isPlaying, isFalse, reason: '$name pause');
          await player.action.stop();
          expect(player.state.isPlaying, isFalse, reason: '$name stop');

          final analysis = await MiniaudioPlayer.analyzeAudio(
            file.path,
            replayGain: false,
            waveform: false,
          );
          expect(analysis.audioInfo.sampleRate, greaterThan(0), reason: name);
          expect(analysis.audioInfo.channels, greaterThan(0), reason: name);
          expect(
            analysis.audioInfo.duration,
            greaterThan(Duration.zero),
            reason: name,
          );
        }

        // Bundled Flutter asset:// tracks from APK via NDK AAssetManager
        for (final assetUri in const <String>[
          'asset:///assets/music/01_Apex_Momentum.mp3',
          'asset:///assets/music/02_Bailando_con_tu_recuerdo.opus',
          'asset:///assets/music/05_Burning_in_the_Electric_Light.ogg',
          'asset:///assets/music/06_Calculated_Motion_aac.m4a',
        ]) {
          await player.action.setQueue([AudioSource(assetUri)]);
          await player.action.play();
          await _waitForPosition(player, const Duration(milliseconds: 60));
          expect(
            player.state.position,
            greaterThan(const Duration(milliseconds: 30)),
            reason: 'Asset $assetUri did not advance',
          );
          await player.action.seek(const Duration(seconds: 2));
          expect(
            player.state.position.inMilliseconds,
            inInclusiveRange(1000, 4000),
            reason: 'Asset $assetUri seek failed',
          );
          await player.action.stop();
        }
      },
    );

    testWidgets(
      'Group B: HTTP 206 streaming, throttled next/prev/seek succession, adversarial errors, and HLS VOD/AES-128',
      (tester) async {
        const base = 'http://127.0.0.1:18080';

        // Verify host Python test server is reachable via adb reverse tcp:18080
        final client = HttpClient();
        addTearDown(() => client.close(force: true));
        final statsReq = await client
            .getUrl(Uri.parse('$base/stats'))
            .timeout(const Duration(seconds: 3));
        final statsRes = await statsReq.close();
        expect(statsRes.statusCode, equals(200));
        await statsRes.drain<void>();

        final player = MiniaudioPlayer(
          config: const PlayerConfig(sampleRate: 48000, channels: 2),
        );
        addTearDown(player.dispose);

        const httpFormats = <String>[
          '/music/01_Apex_Momentum.mp3',
          '/music/02_Bailando_con_tu_recuerdo.opus',
          '/music/04_Belaya_Tishina.flac',
          '/music/05_Burning_in_the_Electric_Light.ogg',
          '/music/06_Calculated_Motion_aac.m4a',
          '/music/07_Fevered_Strings_alac.m4a',
          '/music/09_Flesh_and_Chrome.wv',
          '/music/11_Mar_de_cristal.mka',
          '/music/13_Overture_for_the_Floor.webm',
          '/music/14_Painting_the_Sky.mkv',
          '/music/17_Running_To_Meet_The_Sun.wav',
          '/music/19_Spin_Me_In_The_Dark.rf64',
          '/music/25_Velocity_of_One.ape',
          '/music/27_%C2%A1Yo_me_opongo_.caf',
          '/music/29_%E9%A7%86%E3%81%91%E6%8A%9C%E3%81%91%E3%81%A6%E3%80%81%E3%81%93%E3%81%AE%E7%A9%BA%E3%82%92.dsf',
          '/music/30_Where_the_Torrent_Ceases.dff',
        ];

        for (final route in httpFormats) {
          await player.action.setQueue([AudioSource('$base$route')]);
          await player.action.play();
          await _waitForPosition(player, const Duration(milliseconds: 50));
          expect(player.state.isPlaying, isTrue, reason: 'HTTP $route play');
          await player.action.seek(const Duration(seconds: 3));
          expect(
            player.state.position.inMilliseconds,
            inInclusiveRange(1500, 5500),
            reason: 'HTTP $route seek to 3000ms',
          );
          await player.action.stop();
        }

        // Throttled queue next/previous/seek succession across mixed formats
        final ratelimitQueue =
            <String>[
                  '01_Apex_Momentum.mp3',
                  '02_Bailando_con_tu_recuerdo.opus',
                  '04_Belaya_Tishina.flac',
                  '05_Burning_in_the_Electric_Light.ogg',
                  '06_Calculated_Motion_aac.m4a',
                  '09_Flesh_and_Chrome.wv',
                  '11_Mar_de_cristal.mka',
                  '13_Overture_for_the_Floor.webm',
                  '17_Running_To_Meet_The_Sun.wav',
                  '25_Velocity_of_One.ape',
                ]
                .map(
                  (f) => AudioSource(
                    '$base/ratelimit/$f?kbps=512&initial_burst=65536',
                  ),
                )
                .toList();

        await player.action.setQueue(ratelimitQueue);
        await player.action.play();
        expect(player.state.currentIndex, equals(0));
        await _waitForPosition(player, const Duration(milliseconds: 40));

        for (var expectedIdx = 1; expectedIdx <= 5; expectedIdx++) {
          await player.action.next();
          expect(player.state.currentIndex, equals(expectedIdx));
          await _waitForPosition(player, const Duration(milliseconds: 40));
        }
        await player.action.seek(const Duration(seconds: 4));
        expect(
          player.state.position.inMilliseconds,
          inInclusiveRange(2000, 6500),
        );
        // Above 3s threshold, first previous() restarts current track; second steps back.
        await player.action.previous();
        expect(player.state.currentIndex, equals(5));
        expect(player.state.position.inMilliseconds, lessThan(2000));
        await player.action.previous();
        expect(player.state.currentIndex, equals(4));
        await player.action.next();
        expect(player.state.currentIndex, equals(5));
        await player.action.stop();

        // Adversarial HTTP 404 & 500 reject cleanly without wedging player
        for (final errPath in const ['/error/404', '/error/500']) {
          await player.action.setQueue([AudioSource('$base$errPath')]);
          await expectLater(
            player.action.play(),
            throwsA(isA<MiniaudioPlayerException>()),
          );
        }

        await player.action.setQueue([
          AudioSource('$base/music/01_Apex_Momentum.mp3'),
        ]);
        await player.action.play();
        await _waitForPosition(player, const Duration(milliseconds: 60));
        expect(player.state.isPlaying, isTrue);
        await player.action.stop();

        // HLS VOD playback & seek + AES-128 clean rejection
        await player.action.setQueue([
          AudioSource(
            '$base/28_%D0%A0%D0%B0%D0%B7%D0%B2%D0%BE%D0%B4%D1%8F%D1%82_%D0%BC%D0%BE%D1%81%D1%82%D1%8B.m3u8',
          ),
        ]);
        await player.action.play();
        await _waitForPosition(player, const Duration(milliseconds: 100));
        expect(player.state.isPlaying, isTrue);
        await player.action.seek(const Duration(seconds: 5));
        expect(
          player.state.position.inMilliseconds,
          greaterThanOrEqualTo(3000),
        );
        await player.action.stop();

        await player.action.setQueue([
          AudioSource('$base/26_Where_Miracles_Start_aes.m3u8'),
        ]);
        await expectLater(
          player.action.play(),
          throwsA(isA<MiniaudioPlayerException>()),
        );
      },
    );

    testWidgets(
      'Group C: Real Android microphone permission (permission_handler), AAudio capture & auto-ducking',
      (tester) async {
        expect(
          await Permission.microphone.status,
          equals(PermissionStatus.granted),
        );

        // Denied requester must fail cleanly without activating capture
        final deniedController = AudioEngineController(
          microphonePermissionRequester: () async => PermissionStatus.denied,
        );
        addTearDown(deniedController.dispose);
        await expectLater(
          deniedController.toggleInput(
            const AudioDevice(
              id: 'AUTO',
              name: 'DEFAULT MICROPHONE',
              isAuto: true,
            ),
          ),
          throwsA(
            isA<MiniaudioPlayerException>().having(
              (e) => e.errorCode,
              'errorCode',
              equals(MapResult.errorAccessDenied),
            ),
          ),
        );
        expect(deniedController.engine.state.inputs, isEmpty);

        // Real controller hitting real Android Permission.microphone + AAudio capture
        final controller = AudioEngineController();
        addTearDown(controller.dispose);
        await controller.engine.action.setQueue([
          AudioSource(_wavSine(durationSeconds: 3.0), data: null),
        ]);

        final inputDevices = await MiniaudioPlayer.getInputDevices();
        final mic = inputDevices.firstWhere(
          (d) => !d.isAuto,
          orElse: () => inputDevices.first,
        );

        await controller.configureInputDevice(
          mic.id,
          const AudioInputConfig(
            volume: 1.0,
            ducking: DuckingConfig(enabled: true, duckingDb: -12.0),
            monitorDirect: false,
          ),
        );

        await controller.toggleInput(mic);
        await Future<void>.delayed(const Duration(milliseconds: 250));
        expect(
          controller.engine.state.inputs.any((i) => i.deviceId == mic.id),
          isTrue,
        );

        await controller.engine.action.play();
        await _waitForPosition(
          controller.engine,
          const Duration(milliseconds: 120),
        );
        expect(
          controller.engine.state.position,
          greaterThan(const Duration(milliseconds: 80)),
        );

        await controller.toggleInput(mic);
        await Future<void>.delayed(const Duration(milliseconds: 200));
        expect(controller.engine.state.inputs, isEmpty);
        await controller.engine.action.stop();
      },
    );

    testWidgets(
      'Group D: DSP chain, 3D Doppler SFX, CustomByteProvider, all 11 disk recording formats, and full UI mount',
      (tester) async {
        final wavBytes = _wavSine(durationSeconds: 2.0, frequencyHz: 440.0);
        final player = MiniaudioPlayer(
          queue: [AudioSource(wavBytes)],
          config: const PlayerConfig(sampleRate: 48000, channels: 2),
        );
        addTearDown(player.dispose);

        // 1. DSP chain
        await player.action.play();
        await player.action.setEqualizer(Equalizer.rock);
        await player.action.setReverb(Reverb.concertHall);
        await player.action.setCrossfeed(Crossfeed.moffatBauer);
        await player.action.setSpatializer(enabled: true, width: 1.35);
        await player.action.setLimiter(true);
        await player.action.setPreamp(-1.5);
        await player.action.setBalance(-0.25);
        await player.action.setMono(true);
        await player.action.setReplayGain(
          const ReplayGainConfig(gainDb: -3.0, peak: 0.9),
        );
        await player.action.setSilenceConfig(
          const SilenceSkipConfig.continuous(),
        );
        await player.action.setVisualizerEnabled(true);
        await player.action.setMetadataEnabled(true);
        await _waitForPosition(player, const Duration(milliseconds: 100));

        expect(player.state.equalizer.enabled, isTrue);
        expect(player.state.reverb.enabled, isTrue);
        expect(player.state.crossfeed, equals(Crossfeed.moffatBauer));
        expect(player.state.spatializerEnabled, isTrue);
        expect(player.state.spatializerWidth, closeTo(1.35, 0.01));
        expect(player.state.limiterEnabled, isTrue);
        expect(player.state.preamp, closeTo(-1.5, 0.01));
        expect(player.state.balance, closeTo(-0.25, 0.01));
        expect(player.state.mono, isTrue);
        expect(player.state.skipSilence, isTrue);
        expect(player.state.visualizerEnabled, isTrue);
        expect(player.state.metadataEnabled, isTrue);

        // 2. 3D Doppler SFX
        await player.action.setEffects([
          AudioEffect(
            id: 'ping',
            source: AudioSource(
              _wavSine(durationSeconds: 1.0, frequencyHz: 880.0),
            ),
          ),
        ]);
        await player.action.setListener(
          const SpatialListener(position: Vector3.zero),
        );
        final voice = await player.action.playEffect(
          'ping',
          config: const EffectConfig(
            spatial: SpatialEmitter(
              position: Vector3(2.0, 0.0, -1.0),
              velocity: Vector3(-10.0, 0.0, 0.0),
            ),
          ),
        );
        expect(voice.id, greaterThan(0));
        await voice.setEmitter(
          const SpatialEmitter(
            position: Vector3(1.0, 0.0, -0.5),
            velocity: Vector3(-4.0, 0.0, 0.0),
          ),
        );
        await player.action.stopAllEffects();
        await player.action.stop();

        // 3. CustomByteProvider
        final provider = _AndroidMemoryByteProvider(wavBytes, streamId: 777);
        await player.action.setQueue([AudioSource(provider)]);
        await player.action.play();
        await _waitForPosition(player, const Duration(milliseconds: 100));
        expect(provider.requestedOffsets, isNotEmpty);
        expect(
          player.state.position,
          greaterThan(const Duration(milliseconds: 50)),
        );
        await player.action.stop();

        // 4. All 11 supported AudioFileFormat disk recordings + analysis round-trip
        final tmpRoot = await getTemporaryDirectory();
        final recDir = Directory(
          '${tmpRoot.path}/map_rec_matrix_${DateTime.now().millisecondsSinceEpoch}',
        )..createSync(recursive: true);
        addTearDown(() {
          if (recDir.existsSync()) recDir.deleteSync(recursive: true);
        });

        await player.action.setQueue([
          AudioSource(_wavSine(durationSeconds: 4.0)),
        ]);
        await player.action.setLoopMode(LoopMode.one);
        await player.action.play();

        final supportedFormats = AudioFileFormat.values
            .where((f) => f.wireCode >= 0)
            .toList();
        expect(supportedFormats.length, equals(11));

        for (final fmt in supportedFormats) {
          final outPath = '${recDir.path}/rec_${fmt.name}.${fmt.extension}';
          await player.action.startRecording(
            outPath,
            format: fmt,
            source: AudioOutputSource.all,
          );
          await Future<void>.delayed(const Duration(milliseconds: 180));
          final res = await player.action.stopRecording();
          expect(
            File(outPath).existsSync(),
            isTrue,
            reason: '${fmt.name} file missing',
          );
          expect(
            res.bytesWritten,
            greaterThan(0),
            reason: '${fmt.name} 0 bytes',
          );
          expect(
            res.droppedFrames,
            equals(0),
            reason: '${fmt.name} dropped frames',
          );

          final info = await MiniaudioPlayer.analyzeAudio(
            outPath,
            replayGain: false,
            waveform: false,
          );
          expect(info.audioInfo.sampleRate, equals(48000), reason: fmt.name);
          expect(info.audioInfo.channels, equals(2), reason: fmt.name);
        }
        await player.action.stop();

        // 5. Full example UI mount sanity on real Android device
        await tester.pumpWidget(const MiniaudioPlayerExampleApp());
        await tester.pump();
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(seconds: 2)),
        );
        await tester.pump();
        expect(find.byType(HardwareRoutingCard), findsOneWidget);
        expect(tester.takeException(), isNull);
        await tester.pumpWidget(const SizedBox());
        await tester.pump();
      },
    );
  });
}
