import 'dart:async';
import 'dart:convert';
import 'dart:math' as math;

import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';

import '../parsers.dart';
import '../player_bootstrap.dart';
import '../terminal.dart';

/// Inspects live PCM audio bus frames using Push (`watchAudioBus`) or
/// zero-allocation Pull (`openAudioTapBuffer`) taps.
class TapCommand extends Command<int> {
  final CliTerminal Function() _terminalProvider;

  @override
  String get name => 'tap';

  @override
  String get description =>
      'Capture and inspect real-time PCM frames via Push (watchAudioBus) or Pull (openAudioTapBuffer) audio taps.';

  @override
  String get invocation =>
      '${runner?.executableName ?? 'miniaudio_cli'} tap <source...>';

  TapCommand(this._terminalProvider) {
    argParser
      ..addOption(
        'mode',
        abbr: 'm',
        defaultsTo: 'push',
        allowed: ['push', 'pull'],
        help:
            'Tap mode: push (broadcast stream) or pull (zero-alloc ring buffer).',
      )
      ..addOption(
        'source',
        abbr: 's',
        defaultsTo: 'all',
        help:
            'Bus source: all, musicMix, activeTrack, standbyTrack, voiceOnly.',
      )
      ..addOption(
        'format',
        abbr: 'f',
        defaultsTo: 'float32',
        allowed: ['float32', 'pcm16'],
        help: 'PCM sample encoding format: float32 or pcm16.',
      )
      ..addOption(
        'frame-ms',
        defaultsTo: '20',
        help: 'Push tap chunk duration in milliseconds (5..200).',
      )
      ..addOption(
        'capacity',
        defaultsTo: '2048',
        help: 'Pull tap buffer capacity in frames.',
      )
      ..addOption(
        'duration',
        abbr: 'd',
        defaultsTo: '2s',
        help: 'Inspection duration (e.g. 1500ms, 3s).',
      )
      ..addFlag(
        'demo',
        negatable: false,
        help:
            'Play the first demo track from example/assets/music during tap inspection.',
      )
      ..addMultiOption(
        'header',
        abbr: 'H',
        help: 'HTTP header for network sources ("Key: Value").',
      )
      ..addFlag(
        'json',
        abbr: 'j',
        negatable: false,
        help: 'Output tap telemetry summary as JSON to stdout.',
      );
  }

  @override
  Future<int> run() async {
    final results = argResults!;
    final globalOpts = CliGlobalOptions.fromArgResults(globalResults);
    final term = _terminalProvider().withNoColor(globalOpts.noColor);

    final mode = results.option('mode') ?? 'push';
    final busSource = parseOutputSource(results.option('source') ?? 'all');
    final format = parseTapFormat(results.option('format') ?? 'float32');
    final frameMs = parseIntArg(
      results.option('frame-ms') ?? '20',
      'frame-ms',
      min: 5,
      max: 200,
    );
    final capacity = parseIntArg(
      results.option('capacity') ?? '2048',
      'capacity',
      min: 64,
      max: 65536,
    );
    final duration = parseDurationSpec(results.option('duration') ?? '2s');
    final demo = results.flag('demo');
    final headers = parseHeaders(results.multiOption('header'));
    final asJson = results.flag('json');

    if (results.rest.isEmpty && !demo) {
      usageException(
          'Provide an audio source or --demo to inspect audio bus PCM.');
    }

    var sources = resolveInputSources(
      results.rest,
      demo: demo,
      headers: headers,
    );
    if (sources.isEmpty) {
      term.errWriteln('No audio source found.');
      return ExitCode.data.code;
    }
    if (demo && results.rest.isEmpty) {
      sources = [sources.first];
    }

    await initializeAudioEngine(globalOpts, term);

    final player = createCliPlayer(globalOpts, queue: sources);
    final errorsSub = player.stream.errors.listen((err) {
      term.errWriteln('[player error] ${err.message}');
    });

    final stopCompleter = Completer<void>();
    final sigSub = watchTerminationSignals().listen((_) {
      if (!stopCompleter.isCompleted) stopCompleter.complete();
    });

    var batches = 0;
    var totalFrames = 0;
    var droppedFrames = 0;
    var peakAbs = 0.0;
    var sumSquares = 0.0;
    var totalSamples = 0;
    var observedSampleRate = globalOpts.sampleRate;
    var observedChannels = globalOpts.channels;
    var tapMaskWhileActive = 0;

    void accumulateSamplesF32(List<double> samples) {
      for (var i = 0; i < samples.length; i++) {
        final s = samples[i];
        final a = s.abs();
        if (a > peakAbs) peakAbs = a;
        sumSquares += s * s;
      }
      totalSamples += samples.length;
    }

    void accumulateSamplesI16(List<int> samples) {
      for (var i = 0; i < samples.length; i++) {
        final s = samples[i] / 32768.0;
        final a = s.abs();
        if (a > peakAbs) peakAbs = a;
        sumSquares += s * s;
      }
      totalSamples += samples.length;
    }

    StreamSubscription<AudioPcmChunk>? pushSub;
    AudioTapBuffer? pullBuf;

    try {
      await player.action.play();

      if (mode == 'push') {
        pushSub = player
            .watchAudioBus(
          source: busSource,
          format: format,
          frameDuration: Duration(milliseconds: frameMs),
        )
            .listen((chunk) {
          batches++;
          totalFrames += chunk.frameCount;
          droppedFrames = chunk.droppedFrames;
          observedSampleRate = chunk.sampleRate;
          observedChannels = chunk.channels;
          if (format == AudioTapFormat.float32) {
            accumulateSamplesF32(chunk.samplesF32);
          } else {
            accumulateSamplesI16(chunk.samplesI16);
          }
        });
        await Future<void>.delayed(const Duration(milliseconds: 80));
        tapMaskWhileActive = player.activeTapBusMask;
        await Future.any([
          Future<void>.delayed(duration),
          stopCompleter.future,
        ]);
      } else {
        pullBuf = await player.openAudioTapBuffer(
          source: busSource,
          format: format,
          capacityFrames: capacity,
        );
        observedSampleRate = pullBuf.sampleRate;
        observedChannels = pullBuf.channels;
        tapMaskWhileActive = player.activeTapBusMask;
        final sw = Stopwatch()..start();
        while (sw.elapsed < duration && !stopCompleter.isCompleted) {
          final frames = pullBuf.poll();
          if (frames > 0) {
            batches++;
            totalFrames += frames;
            if (format == AudioTapFormat.float32) {
              accumulateSamplesF32(pullBuf.float32View);
            } else {
              accumulateSamplesI16(pullBuf.int16View);
            }
          }
          droppedFrames = pullBuf.droppedFrames;
          await Future<void>.delayed(const Duration(milliseconds: 10));
        }
      }

      final rms = totalSamples > 0 ? math.sqrt(sumSquares / totalSamples) : 0.0;
      final rmsDb = rms > 1e-9 ? 20.0 * (math.log(rms) / math.ln10) : -120.0;

      if (asJson) {
        term.writeln(
          const JsonEncoder.withIndent('  ').convert({
            'mode': mode,
            'source': busSource.name,
            'format': format.name,
            'sampleRate': observedSampleRate,
            'channels': observedChannels,
            'tapBusMask': tapMaskWhileActive,
            'batchesOrPolls': batches,
            'totalFrames': totalFrames,
            'droppedFrames': droppedFrames,
            'peakAmplitude': peakAbs,
            'rmsAmplitude': rms,
            'rmsDbFs': rmsDb,
          }),
        );
      } else {
        term.writeln(
          '${term.bold(term.cyan('AudioTap ($mode)'))} '
          'bus=${busSource.name} format=${format.name} '
          '${observedSampleRate}Hz/${observedChannels}ch '
          'mask=0x${tapMaskWhileActive.toRadixString(16)}',
        );
        term.writeln(
          '  Batches: $batches  Frames: $totalFrames  Dropped: $droppedFrames  '
          'Peak: ${peakAbs.toStringAsFixed(4)}  RMS: ${rmsDb.toStringAsFixed(1)} dBFS',
        );
      }
    } finally {
      await pushSub?.cancel();
      pullBuf?.close();
      await sigSub.cancel();
      await errorsSub.cancel();
      await player.dispose();
    }

    return ExitCode.success.code;
  }
}
