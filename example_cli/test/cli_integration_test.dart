import 'dart:convert';
import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:test/test.dart';

String _fixturePath() {
  final candidates = [
    p.normalize(p.join('..', 'example', 'assets', 'music', '01_Apex_Momentum.mp3')),
    p.normalize(p.join('example', 'assets', 'music', '01_Apex_Momentum.mp3')),
  ];
  for (final c in candidates) {
    if (File(c).existsSync()) return File(c).absolute.path;
  }
  throw StateError('Could not find 01_Apex_Momentum.mp3 test fixture.');
}

void main() {
  late String fixture;
  late String dartExe;

  setUpAll(() {
    fixture = _fixturePath();
    dartExe = Platform.executable;
  });

  Future<ProcessResult> runCliProcess(
    List<String> cliArgs, {
    String? stdinInput,
  }) async {
    final fullArgs = ['run', 'bin/miniaudio_cli.dart', ...cliArgs];
    if (stdinInput == null) {
      return Process.run(dartExe, fullArgs);
    }
    final proc = await Process.start(dartExe, fullArgs);
    proc.stdin.write(stdinInput);
    await proc.stdin.close();
    final stdoutStr = await utf8.decodeStream(proc.stdout);
    final stderrStr = await utf8.decodeStream(proc.stderr);
    final code = await proc.exitCode;
    return ProcessResult(proc.pid, code, stdoutStr, stderrStr);
  }

  test('devices --json returns real host devices', () async {
    final res = await runCliProcess(['devices', '--json']);
    expect(res.exitCode, 0, reason: 'stderr: ${res.stderr}');
    final parsed = jsonDecode(res.stdout as String) as Map<String, dynamic>;
    expect(parsed['outputs'], isA<List<dynamic>>());
    expect(parsed['inputs'], isA<List<dynamic>>());
    expect((parsed['outputs'] as List).isNotEmpty, isTrue);
  });

  test('analyze --json returns full audioInfo, replayGain, waveform, metadata', () async {
    final res = await runCliProcess(['analyze', fixture, '--json']);
    expect(res.exitCode, 0, reason: 'stderr: ${res.stderr}');
    final parsed = jsonDecode(res.stdout as String) as Map<String, dynamic>;
    final info = parsed['audioInfo'] as Map<String, dynamic>;
    expect(info['sampleRate'], greaterThan(0));
    expect(info['channels'], greaterThan(0));
    expect((parsed['replayGain'] as Map<String, dynamic>)['lufs'], isA<num>());
    expect((parsed['waveform'] as Map<String, dynamic>)['length'], greaterThan(0));
  });

  test('play runs real playback with DSP and visualizer and exits cleanly', () async {
    final res = await runCliProcess([
      'play',
      fixture,
      '--duration',
      '900ms',
      '--no-interactive',
      '--eq',
      'rock',
      '--reverb',
      'studio',
      '--visualizer',
      '--volume',
      '0.0',
    ]);
    expect(res.exitCode, 0, reason: 'stderr: ${res.stderr}');
    expect(res.stdout as String, contains('miniaudio_player Playback'));
    expect(res.stdout as String, contains('EQ=rock'));
    expect(res.stdout as String, contains('Reverb=studio'));
  });

  test('record writes valid WAV from playback bus and --verify passes', () async {
    final tmpDir = await Directory.systemTemp.createTemp('map_cli_rec_');
    try {
      final outWav = p.join(tmpDir.path, 'cli_rec_test.wav');
      final res = await runCliProcess([
        'record',
        outWav,
        '--play',
        fixture,
        '--source',
        'musicMix',
        '--duration',
        '900ms',
        '--verify',
        '--json',
      ]);
      expect(res.exitCode, 0, reason: 'stderr: ${res.stderr}');
      expect(File(outWav).existsSync(), isTrue);
      final parsed = jsonDecode(res.stdout as String) as Map<String, dynamic>;
      expect(parsed['bytesWritten'], greaterThan(44));
      expect(parsed['sampleCount'], greaterThan(0));
      final ver = parsed['verification'] as Map<String, dynamic>;
      expect(ver['sampleRate'], greaterThan(0));
    } finally {
      await tmpDir.delete(recursive: true);
    }
  });

  test('tap works in both push and pull modes', () async {
    for (final mode in ['push', 'pull']) {
      final res = await runCliProcess([
        'tap',
        fixture,
        '--mode',
        mode,
        '--source',
        'musicMix',
        '--duration',
        '800ms',
        '--json',
      ]);
      expect(res.exitCode, 0, reason: 'mode=$mode stderr=${res.stderr}');
      final parsed = jsonDecode(res.stdout as String) as Map<String, dynamic>;
      expect(parsed['mode'], mode);
      expect(parsed['totalFrames'], greaterThan(0));
      expect(parsed['batchesOrPolls'], greaterThan(0));
    }
  });

  test('sfx triggers polyphonic voices and 3D spatial orbit', () async {
    final res = await runCliProcess([
      'sfx',
      fixture,
      '--orbit',
      '--orbit-seconds',
      '700ms',
      '--json',
    ]);
    expect(res.exitCode, 0, reason: 'stderr: ${res.stderr}');
    final parsed = jsonDecode(res.stdout as String) as Map<String, dynamic>;
    expect((parsed['triggeredVoiceIds'] as List).isNotEmpty, isTrue);
    expect(parsed['allocatedRamBytes'], greaterThan(0));
  });

  test('shell executes piped interactive commands end-to-end', () async {
    final script = '''
devices
load "$fixture"
queue
eq rock
reverb studio
rate 1.15
vol 0.0
play
status
pause
stop
quit
''';
    final res = await runCliProcess(['shell'], stdinInput: script);
    expect(res.exitCode, 0, reason: 'stderr: ${res.stderr}');
    final out = res.stdout as String;
    expect(out, contains('Loaded 1 track(s) into queue.'));
    expect(out, contains('EQ=rock'));
    expect(out, contains('Reverb=studio'));
    expect(out, contains('Rate 1.15x'));
  });
}
