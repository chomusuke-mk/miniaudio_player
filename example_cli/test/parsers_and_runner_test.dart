import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:miniaudio_player/src/resolver/source_resolver.dart';
import 'package:miniaudio_player_cli/miniaudio_cli.dart';
import 'package:test/test.dart';

void main() {
  group('parsers and formatters', () {
    test('splitShellLine handles quotes and escapes', () {
      expect(
        splitShellLine('load "my song.mp3" \'second track.wav\' arg\\ 3'),
        ['load', 'my song.mp3', 'second track.wav', 'arg 3'],
      );
      expect(
        splitShellLine(r'load "C:\Music\01_Apex_Momentum.mp3"'),
        ['load', r'C:\Music\01_Apex_Momentum.mp3'],
      );
      expect(
        splitShellLine(r'load P:\miniaudio_player\song.mp3'),
        ['load', r'P:\miniaudio_player\song.mp3'],
      );
      expect(
        splitShellLine(r'load "\\server\share\song.mp3"'),
        ['load', r'\\server\share\song.mp3'],
      );
      expect(
        splitShellLine(r'load "quoted \"name\".mp3"'),
        ['load', 'quoted "name".mp3'],
      );
      expect(() => splitShellLine('load "unterminated'), throwsFormatException);
    });

    test('parseDurationSpec and parseSeekTarget handle varied units', () {
      expect(parseDurationSpec('1500ms'), const Duration(milliseconds: 1500));
      expect(parseDurationSpec('12s'), const Duration(seconds: 12));
      expect(parseDurationSpec('1.5'), const Duration(milliseconds: 1500));
      expect(parseDurationSpec('1:30'), const Duration(seconds: 90));
      expect(parseDurationSpec('1:02:03'),
          const Duration(hours: 1, minutes: 2, seconds: 3));

      expect(
        parseSeekTarget('+10s', const Duration(seconds: 25)),
        const Duration(seconds: 35),
      );
      expect(
        parseSeekTarget('-40s', const Duration(seconds: 25)),
        Duration.zero,
      );
    });

    test('DSP presets and custom parameters parse accurately', () {
      expect(parseEqualizerSpec('rock'), Equalizer.rock);
      expect(parseEqualizerSpec('bass_boost'), Equalizer.bassBoost);
      final customEq = parseEqualizerSpec('1,2,3,4,5,-1,-2,-3,-4,0');
      expect(customEq.enabled, isTrue);
      expect(customEq.toList(), [1, 2, 3, 4, 5, -1, -2, -3, -4, 0]);

      expect(parseReverbSpec('concert_hall'), Reverb.concertHall);
      expect(parseCrossfeedSpec('moffat_bauer'), Crossfeed.moffatBauer);
      expect(
          parseAudioOutputSpec('AUTO:musicMix'),
          const AudioOutput(
              deviceId: 'AUTO', source: AudioOutputSource.musicMix));
      expect(
          parseAudioOutputSpec('hw_id_123:standbyTrack'),
          const AudioOutput(
              deviceId: 'hw_id_123', source: AudioOutputSource.standbyTrack));
    });

    test(
        'formatters render deterministic durations, bytes, bars, and waveforms',
        () {
      expect(formatDuration(null), '--:--');
      expect(formatDuration(const Duration(seconds: 95)), '01:35');
      expect(formatBytes(1536), '1.5 KiB');
      expect(
          renderProgressBar(
              const Duration(seconds: 5), const Duration(seconds: 10),
              width: 10),
          '[====>     ]');
      expect(
        renderWaveformAscii(const WaveformResult(points: [0.0, 0.5, 1.0]),
                width: 8)
            .length,
        8,
      );
    });
  });

  group('pure Dart resolver behavior', () {
    test(
        'normalizePlatformAudioSourceUri and resolveSourceAsync work without Flutter',
        () async {
      final normAsset =
          normalizePlatformAudioSourceUri('asset://assets/song.mp3');
      expect(normAsset.resolveInDart, isTrue);
      final resolvedAsset =
          await resolveSourceAsync(normAsset.normalizedSource);
      expect(resolvedAsset, isA<DartResolvedError>());
      expect((resolvedAsset as DartResolvedError).code,
          MapResult.errorUnsupported);

      final normContent = normalizePlatformAudioSourceUri(
          'content://media/external/audio/media/1');
      expect(normContent.resolveInDart, isTrue);
      final resolvedContent =
          await resolveSourceAsync(normContent.normalizedSource);
      expect(resolvedContent, isA<DartResolvedError>());
      expect((resolvedContent as DartResolvedError).code,
          MapResult.errorUnsupported);

      expect(isAndroidNativeAssetFastPathSupported, isFalse);
      final resolvedRes = await resolveSourceAsync(
          'android.resource://com.example.app/raw/tone');
      expect(resolvedRes, isA<DartResolvedError>());
      expect(
          (resolvedRes as DartResolvedError).code, MapResult.errorUnsupported);
    });
  });

  group('CLI runner argument handling', () {
    test('--version prints to stdout and exits 0', () async {
      final out = StringBuffer();
      final err = StringBuffer();
      final term = CliTerminal(
        out: out,
        err: err,
        useAnsi: false,
        hasOutputTerminal: false,
        hasInputTerminal: false,
      );
      final code = await runCli(['--version'], terminal: term);
      expect(code, ExitCode.success.code);
      expect(out.toString(), contains('miniaudio_cli'));
      expect(err.toString(), isEmpty);
    });

    test(
        'missing required arguments prints error and usage to stderr and exits 64',
        () async {
      final out = StringBuffer();
      final err = StringBuffer();
      final term = CliTerminal(
        out: out,
        err: err,
        useAnsi: false,
        hasOutputTerminal: false,
        hasInputTerminal: false,
      );
      final code = await runCli(['analyze'], terminal: term);
      expect(code, ExitCode.usage.code);
      expect(out.toString(), isEmpty);
      expect(err.toString(), contains('Provide at least one'));
      expect(err.toString(), contains('Usage:'));
    });
  });
}
