import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

typedef _PlayableTrack = ({
  String label,
  String relPath,
  String fileName,
  bool isHls,
});

List<_PlayableTrack> _discoverPlayableTracks() {
  final dir = Directory('example/assets/music');
  final rootFiles = dir.listSync().whereType<File>().where((f) {
    final ext = f.path.split('.').last.toLowerCase();
    return miniAudioPlayerSupportedExtensions.contains(ext);
  }).toList()
    ..sort((a, b) => a.path.compareTo(b.path));

  expect(
    rootFiles.length,
    greaterThanOrEqualTo(28),
    reason: 'Expected all 28 root audio fixtures in example/assets/music/',
  );

  final tracks = <_PlayableTrack>[
    for (final f in rootFiles)
      (
        label: f.uri.pathSegments.last,
        relPath: f.path,
        fileName: f.uri.pathSegments.last,
        isHls: false,
      ),
  ];

  // Append unencrypted HLS VOD playlist (#28) to cover all 29 playable tracks.
  const hlsName = '28_Разводят_мосты.m3u8';
  const hlsPath = 'example/assets/music/hls/$hlsName';
  expect(File(hlsPath).existsSync(), isTrue, reason: 'Missing HLS fixture');
  tracks.add((
    label: 'hls/$hlsName',
    relPath: hlsPath,
    fileName: hlsName,
    isHls: true,
  ));

  return tracks;
}

Future<void> _waitUntil(
  bool Function() predicate, {
  required Duration timeout,
  required String Function() onTimeoutMessage,
}) async {
  final deadline = DateTime.now().add(timeout);
  while (DateTime.now().isBefore(deadline)) {
    if (predicate()) return;
    await Future<void>.delayed(const Duration(milliseconds: 20));
  }
  if (!predicate()) {
    fail(onTimeoutMessage());
  }
}

Future<void> _runFullQueueSeekAndNextSweep(
  MiniaudioPlayer<String> player,
  List<_PlayableTrack> tracks,
  List<String> uris,
  String modeLabel,
) async {
  await player.action.setLoopMode(LoopMode.all);
  await player.action.setQueue([
    for (var i = 0; i < tracks.length; i++)
      AudioSource<String>(uris[i], data: tracks[i].label),
  ]);
  await player.action.play(position: 0);

  for (var i = 0; i < tracks.length; i++) {
    final track = tracks[i];
    final tag = '[$modeLabel #${i + 1}/${tracks.length} ${track.label}]';

    await _waitUntil(
      () =>
          player.state.currentIndex == i &&
          player.state.isPlaying &&
          (player.state.duration?.inMilliseconds ?? 0) > 0 &&
          !player.state.isBuffering,
      timeout: const Duration(seconds: 15),
      onTimeoutMessage: () =>
          '$tag failed to become ready (idx=${player.state.currentIndex}, playing=${player.state.isPlaying}, dur=${player.state.duration}, buf=${player.state.isBuffering})',
    );

    final durMs = player.state.duration!.inMilliseconds;
    final startTolMs = track.isHls ? 12000 : 6000;
    final midTolMs = track.isHls ? 12000 : 5000;
    final endTolMs = track.isHls ? 12000 : 6000;

    // 1. Seek al principio (1s)
    const startTarget = Duration(seconds: 1);
    await player.action.seek(startTarget);
    await _waitUntil(
      () =>
          !player.state.isBuffering &&
          player.state.position.inMilliseconds >= 0 &&
          player.state.position.inMilliseconds <= startTolMs,
      timeout: const Duration(seconds: 12),
      onTimeoutMessage: () =>
          '$tag seek(start=1000ms) landed at ${player.state.position.inMilliseconds}ms (buf=${player.state.isBuffering})',
    );
    expect(player.state.currentIndex, equals(i),
        reason: '$tag index after start seek');
    expect(player.state.isPlaying, isTrue,
        reason: '$tag playing after start seek');

    // 2. Seek al medio (50%)
    final midMs = durMs ~/ 2;
    await player.action.seek(Duration(milliseconds: midMs));
    await _waitUntil(
      () =>
          !player.state.isBuffering &&
          (player.state.position.inMilliseconds - midMs).abs() <= midTolMs,
      timeout: const Duration(seconds: 12),
      onTimeoutMessage: () =>
          '$tag seek(middle=${midMs}ms) landed at ${player.state.position.inMilliseconds}ms (buf=${player.state.isBuffering})',
    );
    expect(player.state.currentIndex, equals(i),
        reason: '$tag index after middle seek');
    expect(player.state.isPlaying, isTrue,
        reason: '$tag playing after middle seek');

    // 3. Seek cerca del final (~95-96%)
    final rawNearEndMs = track.isHls ? (durMs - 8000) : (durMs - 5500);
    final nearEndMs = rawNearEndMs < midMs + 1000 ? midMs + 1000 : rawNearEndMs;
    await player.action.seek(Duration(milliseconds: nearEndMs));
    await _waitUntil(
      () =>
          !player.state.isBuffering &&
          (player.state.position.inMilliseconds - nearEndMs).abs() <= endTolMs,
      timeout: const Duration(seconds: 12),
      onTimeoutMessage: () =>
          '$tag seek(nearEnd=${nearEndMs}ms, dur=${durMs}ms) landed at ${player.state.position.inMilliseconds}ms (buf=${player.state.isBuffering})',
    );
    expect(player.state.currentIndex, equals(i),
        reason: '$tag index after near-end seek');
    expect(player.state.isPlaying, isTrue,
        reason: '$tag playing after near-end seek');

    // 4. next() hacia la siguiente pista (incluyendo wrap-around final -> 0)
    final expectedNext = (i + 1) % tracks.length;
    await player.action.next();
    await _waitUntil(
      () =>
          player.state.currentIndex == expectedNext &&
          player.state.isPlaying &&
          !player.state.isBuffering &&
          (player.state.duration?.inMilliseconds ?? 0) > 0,
      timeout: const Duration(seconds: 15),
      onTimeoutMessage: () =>
          '$tag next()->#$expectedNext failed (idx=${player.state.currentIndex}, playing=${player.state.isPlaying}, buf=${player.state.isBuffering}, dur=${player.state.duration})',
    );
    final posBefore = player.state.position;
    await _waitUntil(
      () =>
          player.state.currentIndex == expectedNext &&
          player.state.position > posBefore,
      timeout: const Duration(seconds: 4),
      onTimeoutMessage: () =>
          '$tag next()->#$expectedNext stalled at ${posBefore.inMilliseconds}ms',
    );
  }

  await player.action.stop();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  HttpOverrides.global = null;

  late List<_PlayableTrack> tracks;
  Process? serverProcess;
  int? serverPort;

  setUpAll(() async {
    MiniaudioPlayer.globalConfig.logLevel = MiniaudioLogLevel.none;
    await MiniaudioPlayer.ensureInitialized();
    tracks = _discoverPlayableTracks();

    final completer = Completer<int>();
    serverProcess = await Process.start(
      'python3',
      [
        'test/helpers/test_http_server.py',
        '--port',
        '0',
        '--dir',
        'example/assets/music',
      ],
    );
    serverProcess!.stderr.drain<void>();
    serverProcess!.stdout
        .transform(utf8.decoder)
        .transform(const LineSplitter())
        .listen((line) {
      final match = RegExp(r'SERVER_STARTED_PORT:(\d+)').firstMatch(line);
      if (match != null && !completer.isCompleted) {
        completer.complete(int.parse(match.group(1)!));
      }
    });
    serverPort = await completer.future.timeout(
      const Duration(seconds: 5),
      onTimeout: () =>
          throw TimeoutException('Failed to start python test HTTP server'),
    );
  });

  tearDownAll(() async {
    if (serverPort != null) {
      try {
        final client = HttpClient();
        final req = await client
            .getUrl(Uri.parse('http://127.0.0.1:$serverPort/shutdown'));
        final res = await req.close();
        await res.drain<void>();
        client.close(force: true);
      } catch (_) {}
    }
    serverProcess?.kill();
    await serverProcess?.exitCode;
  });

  group(
      'All 29 Formats Seek (Start/Middle/Near-End) + Next Matrix (Local & Remote)',
      () {
    test(
      'Local: all 29 formats seek start -> middle -> near-end -> next()',
      () async {
        final player = MiniaudioPlayer<String>(
          config: const PlayerConfig(crossfade: CrossfadeConfig.off()),
        );
        try {
          await _runFullQueueSeekAndNextSweep(
            player,
            tracks,
            [for (final t in tracks) t.relPath],
            'Local',
          );
        } finally {
          await player.dispose();
        }
      },
      timeout: const Timeout(Duration(minutes: 4)),
    );

    test(
      'Remote HTTP 206: all 29 formats seek start -> middle -> near-end -> next()',
      () async {
        final port = serverPort!;
        final player = MiniaudioPlayer<String>(
          config: const PlayerConfig(crossfade: CrossfadeConfig.off()),
        );
        try {
          await _runFullQueueSeekAndNextSweep(
            player,
            tracks,
            [
              for (final t in tracks)
                t.isHls
                    ? 'http://127.0.0.1:$port/hls/${Uri.encodeComponent(t.fileName)}'
                    : 'http://127.0.0.1:$port/music/${Uri.encodeComponent(t.fileName)}',
            ],
            'Remote HTTP',
          );
        } finally {
          await player.dispose();
        }
      },
      timeout: const Timeout(Duration(minutes: 6)),
    );
  });
}
