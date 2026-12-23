import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';

import '../parsers.dart';
import '../player_bootstrap.dart';
import '../terminal.dart';

/// Records live audio from the playback mix, microphone capture, or both to disk
/// or into a [MemoryRecordingBuffer].
class RecordCommand extends Command<int> {
  final CliTerminal Function() _terminalProvider;

  @override
  String get name => 'record';

  @override
  String get description =>
      'Record master mix, music bus, standby cue, or microphone audio to WAV/RF64/W64/AIFF/CAF/WavPack or RAM.';

  @override
  String get invocation =>
      '${runner?.executableName ?? 'miniaudio_cli'} record [output_file]';

  RecordCommand(this._terminalProvider) {
    argParser
      ..addOption(
        'format',
        abbr: 'f',
        defaultsTo: 'wav',
        help:
            'Output format: wav, wavFloat32, rf64, rf64Float32, w64, w64Float32, '
            'aiff, caf, cafFloat32, wavPack, wavPackFloat32.',
      )
      ..addOption(
        'source',
        abbr: 's',
        defaultsTo: 'all',
        help:
            'Bus source to record: all, musicMix, activeTrack, standbyTrack, voiceOnly.',
      )
      ..addOption(
        'duration',
        abbr: 'd',
        defaultsTo: '5s',
        help: 'Recording duration (e.g. 1500ms, 5s, 0:15).',
      )
      ..addFlag(
        'memory',
        negatable: false,
        help:
            'Record into an in-memory MemoryRecordingBuffer (saves to output_file if provided).',
      )
      ..addFlag(
        'mic',
        negatable: false,
        help: 'Attach microphone / capture input during recording.',
      )
      ..addOption(
        'mic-device',
        defaultsTo: 'AUTO',
        help: 'Input device ID to capture when --mic is enabled.',
      )
      ..addOption(
        'mic-volume',
        defaultsTo: '1.0',
        help: 'Microphone input gain multiplier (>= 0.0).',
      )
      ..addFlag(
        'monitor-direct',
        negatable: false,
        help: 'Enable direct low-latency microphone monitoring on output.',
      )
      ..addFlag(
        'ducking',
        negatable: false,
        help: 'Enable microphone voice auto-ducking of music bus.',
      )
      ..addOption(
        'ducking-db',
        defaultsTo: '-14.0',
        help: 'Target ducking attenuation in dB.',
      )
      ..addOption(
        'ducking-threshold',
        defaultsTo: '-30.0',
        help: 'Ducking detection threshold in dBFS.',
      )
      ..addOption(
        'play',
        abbr: 'p',
        help: 'Optional background audio file/URL to play during recording.',
      )
      ..addFlag(
        'verify',
        negatable: false,
        help:
            'Run MiniaudioPlayer.analyzeAudio() on the recorded output afterward.',
      )
      ..addFlag(
        'json',
        abbr: 'j',
        negatable: false,
        help: 'Output recording metrics as JSON to stdout.',
      );
  }

  @override
  Future<int> run() async {
    final results = argResults!;
    final globalOpts = CliGlobalOptions.fromArgResults(globalResults);
    final term = _terminalProvider().withNoColor(globalOpts.noColor);

    final useMemory = results.flag('memory');
    final outputPath = results.rest.isNotEmpty ? results.rest.first : null;
    if (!useMemory && (outputPath == null || outputPath.trim().isEmpty)) {
      usageException('Provide an <output_file> path or pass --memory.');
    }

    final format = parseAudioFileFormat(results.option('format') ?? 'wav');
    final busSource = parseOutputSource(results.option('source') ?? 'all');
    final duration = parseDurationSpec(results.option('duration') ?? '5s');
    final enableMic =
        results.flag('mic') || busSource == AudioOutputSource.voiceOnly;
    final micDeviceId = results.option('mic-device') ?? 'AUTO';
    final micVolume = parseDoubleArg(
      results.option('mic-volume') ?? '1.0',
      'mic-volume',
      min: 0.0,
    );
    final monitorDirect = results.flag('monitor-direct');
    final enableDucking = results.flag('ducking');
    final duckingDb = parseDoubleArg(
      results.option('ducking-db') ?? '-14.0',
      'ducking-db',
      min: -60.0,
      max: 0.0,
    );
    final duckingThreshold = parseDoubleArg(
      results.option('ducking-threshold') ?? '-30.0',
      'ducking-threshold',
      min: -90.0,
      max: 0.0,
    );
    final playSourcePath = results.option('play');
    final verify = results.flag('verify');
    final asJson = results.flag('json');

    await initializeAudioEngine(globalOpts, term);

    final queue = playSourcePath != null
        ? resolveInputSources([playSourcePath])
        : const <AudioSource<String>>[];

    final inputs = <AudioInput>{
      if (enableMic)
        AudioInput(
          deviceId: micDeviceId,
          config: AudioInputConfig(
            volume: micVolume,
            monitorDirect: monitorDirect,
            ducking: enableDucking
                ? DuckingConfig(
                    enabled: true,
                    duckingDb: duckingDb,
                    thresholdDb: duckingThreshold,
                  )
                : null,
          ),
        ),
    };

    final player = createCliPlayer(
      globalOpts,
      queue: queue,
      inputs: inputs,
    );

    final errorsSub = player.stream.errors.listen((e) {
      term.errWriteln('[player error] ${e.message}');
    });

    final stopCompleter = Completer<void>();
    final sigSub = watchTerminationSignals().listen((_) {
      if (!stopCompleter.isCompleted) stopCompleter.complete();
    });

    final memoryBuffer =
        useMemory ? MemoryRecordingBuffer(path: outputPath) : null;

    try {
      if (queue.isNotEmpty) {
        await player.action.play();
      }

      if (memoryBuffer != null) {
        await player.action.startRecordingToBuffer(
          memoryBuffer,
          format: format,
          source: busSource,
        );
      } else {
        await player.action.startRecording(
          outputPath!,
          format: format,
          source: busSource,
        );
      }

      if (!asJson) {
        term.writeln(
          '${term.bold(term.red('REC'))} target=${outputPath ?? '(memory)'} '
          'format=${format.shortLabel} bus=${busSource.name} '
          'mic=${enableMic ? micDeviceId : 'off'} '
          'duration=${formatDuration(duration)}',
        );
      }

      final sw = Stopwatch()..start();
      Timer? ticker;
      if (!asJson && term.hasOutputTerminal) {
        ticker = Timer.periodic(const Duration(milliseconds: 250), (_) {
          final duckNote = enableDucking
              ? ' duck=${player.state.isDuckingActive ? 'ACTIVE' : 'idle'} '
                  'mic=${player.state.micRmsLevel.toStringAsFixed(1)}dB'
              : '';
          term.write(
            '\r  Recorded: ${formatDuration(player.state.recordedDuration, showMillis: true)}$duckNote   ',
          );
        });
      }

      await Future.any([
        Future<void>.delayed(duration).then((_) => sw.stop()),
        stopCompleter.future,
      ]);
      ticker?.cancel();
      if (!asJson && term.hasOutputTerminal) {
        term.writeln();
      }

      final result = await player.action.stopRecording();
      if (memoryBuffer != null && outputPath != null) {
        final savedPath = await result.saveTo(outputPath);
        if (!asJson) {
          term.writeln('Saved MemoryRecordingBuffer to: $savedPath');
        }
      }

      AudioAnalysisResult? verification;
      if (verify) {
        final AudioSource<dynamic> verifySource;
        if (outputPath != null && File(outputPath).existsSync()) {
          verifySource = AudioSource<String>(outputPath);
        } else {
          verifySource = result.toAudioSource<String>();
        }
        verification = await MiniaudioPlayer.analyzeAudio(
          verifySource,
          replayGain: true,
          waveform: false,
          metadata: false,
        );
      }

      if (asJson) {
        term.writeln(
          const JsonEncoder.withIndent('  ').convert({
            'path': result.path,
            'fileName': result.fileName,
            'mimeType': result.mimeType,
            'format': result.format?.name,
            'isInMemory': result.isInMemory,
            'durationMs': result.duration.inMilliseconds,
            'bytesWritten': result.bytesWritten,
            'sampleCount': result.sampleCount,
            'droppedFrames': result.droppedFrames,
            if (verification != null)
              'verification': {
                'sampleRate': verification.audioInfo.sampleRate,
                'channels': verification.audioInfo.channels,
                'codec': verification.audioInfo.codec,
                'containerFormat': verification.audioInfo.containerFormat,
                'durationMs': verification.audioInfo.duration?.inMilliseconds,
                'lufs': verification.replayGain?.lufs,
                'peak': verification.replayGain?.peak,
              },
          }),
        );
      } else {
        term.writeln(
          'Recorded ${formatDuration(result.duration, showMillis: true)} '
          '(${formatBytes(result.bytesWritten)}, ${result.sampleCount} samples, '
          'dropped=${result.droppedFrames}) -> ${result.isInMemory && outputPath == null ? 'memory buffer' : (outputPath ?? result.path)}',
        );
        if (verification != null) {
          term.writeln(
            '  Verified: ${verification.audioInfo.containerFormat}/${verification.audioInfo.codec} '
            '${verification.audioInfo.sampleRate}Hz ${verification.audioInfo.channels}ch '
            'dur=${formatDuration(verification.audioInfo.duration, showMillis: true)} '
            'peak=${verification.replayGain?.peak.toStringAsFixed(4)}',
          );
        }
      }
    } finally {
      await sigSub.cancel();
      await errorsSub.cancel();
      await player.dispose();
    }

    return ExitCode.success.code;
  }
}
