import 'dart:async';
import 'dart:convert';
import 'dart:math' as math;

import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';

import '../parsers.dart';
import '../player_bootstrap.dart';
import '../terminal.dart';

/// Triggers polyphonic RAM sound effects and optional 3D spatial Doppler orbits.
class SfxCommand extends Command<int> {
  final CliTerminal Function() _terminalProvider;

  @override
  String get name => 'sfx';

  @override
  String get description =>
      'Trigger polyphonic RAM sound effects with pitch/volume jitter and optional 3D spatial Doppler orbit.';

  @override
  String get invocation =>
      '${runner?.executableName ?? 'miniaudio_cli'} sfx <source>';

  SfxCommand(this._terminalProvider) {
    argParser
      ..addOption(
        'count',
        abbr: 'n',
        defaultsTo: '3',
        help: 'Number of polyphonic triggers to fire.',
      )
      ..addOption(
        'interval-ms',
        defaultsTo: '300',
        help: 'Delay in milliseconds between triggers.',
      )
      ..addOption(
        'max-polyphony',
        defaultsTo: '16',
        help: 'Maximum simultaneous voices allowed for the effect.',
      )
      ..addOption(
        'volume',
        defaultsTo: '1.0',
        help: 'Voice volume multiplier (>= 0.0).',
      )
      ..addOption(
        'pitch',
        defaultsTo: '1.0',
        help: 'Voice pitch multiplier (> 0.0).',
      )
      ..addOption(
        'rate',
        defaultsTo: '1.0',
        help: 'Voice playback rate multiplier (> 0.0).',
      )
      ..addOption(
        'balance',
        defaultsTo: '0.0',
        help: 'Voice stereo pan (-1.0 left to +1.0 right).',
      )
      ..addOption(
        'pitch-jitter',
        defaultsTo: '0.0',
        help: 'Random pitch jitter range (e.g. 0.05).',
      )
      ..addOption(
        'volume-jitter',
        defaultsTo: '0.0',
        help: 'Random volume jitter range (e.g. 0.1).',
      )
      ..addOption(
        'routing',
        defaultsTo: 'inherit',
        allowed: ['inherit', 'isolate', 'bypass'],
        help: 'DSP pipeline routing for the effect: inherit, isolate, bypass.',
      )
      ..addFlag(
        'orbit',
        negatable: false,
        help:
            'Loop the voice and sweep a 3D circular Doppler emitter orbit around the listener.',
      )
      ..addOption(
        'orbit-radius',
        defaultsTo: '5.0',
        help: '3D circular orbit radius in meters.',
      )
      ..addOption(
        'orbit-seconds',
        defaultsTo: '4s',
        help: 'Duration to run the 3D orbital Doppler sweep.',
      )
      ..addOption(
        'doppler',
        defaultsTo: '1.0',
        help: 'Global Doppler factor (>= 0.0).',
      )
      ..addOption(
        'speed-of-sound',
        defaultsTo: '343.3',
        help: 'Medium speed of sound in m/s (> 0.0).',
      )
      ..addFlag(
        'demo',
        negatable: false,
        help: 'Use the first bundled audio file in example/assets/music.',
      )
      ..addFlag(
        'json',
        abbr: 'j',
        negatable: false,
        help: 'Output SFX pool telemetry as JSON to stdout.',
      );
  }

  @override
  Future<int> run() async {
    final results = argResults!;
    final globalOpts = CliGlobalOptions.fromArgResults(globalResults);
    final term = _terminalProvider().withNoColor(globalOpts.noColor);

    final count = parseIntArg(results.option('count') ?? '3', 'count', min: 1);
    final intervalMs = parseIntArg(
      results.option('interval-ms') ?? '300',
      'interval-ms',
      min: 20,
    );
    final maxPolyphony = parseIntArg(
      results.option('max-polyphony') ?? '16',
      'max-polyphony',
      min: 1,
      max: 256,
    );
    final volume =
        parseDoubleArg(results.option('volume') ?? '1.0', 'volume', min: 0.0);
    final pitch =
        parseDoubleArg(results.option('pitch') ?? '1.0', 'pitch', min: 0.05);
    final rate =
        parseDoubleArg(results.option('rate') ?? '1.0', 'rate', min: 0.05);
    final balance = parseDoubleArg(
      results.option('balance') ?? '0.0',
      'balance',
      min: -1.0,
      max: 1.0,
    );
    final pitchJitter = parseDoubleArg(
      results.option('pitch-jitter') ?? '0.0',
      'pitch-jitter',
      min: 0.0,
    );
    final volumeJitter = parseDoubleArg(
      results.option('volume-jitter') ?? '0.0',
      'volume-jitter',
      min: 0.0,
    );
    final routing = parseDspRouting(results.option('routing') ?? 'inherit');
    final orbit = results.flag('orbit');
    final orbitRadius = parseDoubleArg(
      results.option('orbit-radius') ?? '5.0',
      'orbit-radius',
      min: 0.2,
    );
    final orbitDuration =
        parseDurationSpec(results.option('orbit-seconds') ?? '4s');
    final dopplerFactor = parseDoubleArg(
      results.option('doppler') ?? '1.0',
      'doppler',
      min: 0.0,
    );
    final speedOfSound = parseDoubleArg(
      results.option('speed-of-sound') ?? '343.3',
      'speed-of-sound',
      min: 1.0,
    );
    final demo = results.flag('demo');
    final asJson = results.flag('json');

    if (results.rest.isEmpty && !demo) {
      usageException('Provide an audio file or --demo for SFX triggers.');
    }

    final sources = resolveInputSources(results.rest, demo: demo);
    if (sources.isEmpty) {
      term.errWriteln('No SFX audio file found.');
      return ExitCode.data.code;
    }

    await initializeAudioEngine(globalOpts, term);

    final effectList = <AudioEffect>[
      for (var i = 0; i < sources.length; i++)
        AudioEffect(
          id: i == 0 ? 'sfx_main' : 'sfx_$i',
          source: sources[i],
          maxPolyphony: maxPolyphony,
          pinned: true,
        ),
    ];

    final player = createCliPlayer(globalOpts, effects: effectList);
    final errorsSub = player.stream.errors.listen((e) {
      term.errWriteln('[player error] ${e.message}');
    });

    final stopCompleter = Completer<void>();
    final sigSub = watchTerminationSignals().listen((_) {
      if (!stopCompleter.isCompleted) stopCompleter.complete();
    });

    final triggeredVoiceIds = <int>[];
    var completedCount = 0;
    final completedSub = player.stream.voiceCompleted.listen((_) {
      completedCount++;
    });

    try {
      await player.action.setListener(const SpatialListener());
      await player.action.setDopplerParameters(
        factor: dopplerFactor,
        speedOfSound: speedOfSound,
      );

      if (orbit) {
        final voice = await player.action.playEffect(
          'sfx_main',
          config: EffectConfig(
            volume: volume,
            pitch: pitch,
            rate: rate,
            looping: true,
            dspRouting: routing,
            spatial: SpatialEmitter(
              position: Vector3(orbitRadius, 0.0, 0.0),
              velocity: const Vector3(0.0, 0.0, 12.0),
            ),
          ),
        );
        triggeredVoiceIds.add(voice.id);

        if (!asJson) {
          term.writeln(
            '${term.bold(term.cyan('3D Spatial Orbit'))} '
            'voice=${voice.id} radius=${orbitRadius}m '
            'duration=${formatDuration(orbitDuration)} '
            'doppler=$dopplerFactor c=${speedOfSound}m/s',
          );
        }

        const stepMs = 40;
        const angularVelocity = 2.0 * math.pi / 2.5; // rad/s
        final sw = Stopwatch()..start();
        var tick = 0;
        while (sw.elapsed < orbitDuration && !stopCompleter.isCompleted) {
          final t = sw.elapsedMilliseconds / 1000.0;
          final angle = angularVelocity * t;
          final x = orbitRadius * math.cos(angle);
          final z = orbitRadius * math.sin(angle);
          final vx = -orbitRadius * angularVelocity * math.sin(angle);
          final vz = orbitRadius * angularVelocity * math.cos(angle);

          await voice.setEmitter(
            SpatialEmitter(
              position: Vector3(x, 0.0, z),
              velocity: Vector3(vx, 0.0, vz),
            ),
          );
          if (!asJson && tick % 5 == 0) {
            term.writeln(
              '  t=${t.toStringAsFixed(2)}s pos=(${x.toStringAsFixed(2)}, 0.00, ${z.toStringAsFixed(2)}) '
              'vel=(${vx.toStringAsFixed(1)}, 0.0, ${vz.toStringAsFixed(1)}) m/s',
            );
          }
          tick++;
          await Future<void>.delayed(const Duration(milliseconds: stepMs));
        }
        await voice.stop(fadeOut: const Duration(milliseconds: 20));
      } else {
        for (var i = 0; i < count && !stopCompleter.isCompleted; i++) {
          final effectId = effectList[i % effectList.length].id;
          final voice = await player.action.playEffect(
            effectId,
            config: EffectConfig(
              volume: volume,
              balance: balance,
              pitch: pitch,
              rate: rate,
              pitchJitter: pitchJitter,
              volumeJitter: volumeJitter,
              dspRouting: routing,
              maxPolyphony: maxPolyphony,
            ),
          );
          triggeredVoiceIds.add(voice.id);
          if (!asJson) {
            term.writeln(
              '  [${i + 1}/$count] Triggered $effectId -> voice=${voice.id} '
              'activeVoices=${player.state.activeVoicesCount} '
              'ram=${formatBytes(player.state.allocatedRamBytes)}',
            );
          }
          if (i + 1 < count) {
            await Future.any([
              Future<void>.delayed(Duration(milliseconds: intervalMs)),
              stopCompleter.future,
            ]);
          }
        }
        await Future<void>.delayed(const Duration(milliseconds: 250));
      }

      if (asJson) {
        term.writeln(
          const JsonEncoder.withIndent('  ').convert({
            'loadedEffects': player.state.loadedEffectIds,
            'allocatedRamBytes': player.state.allocatedRamBytes,
            'triggeredVoiceIds': triggeredVoiceIds,
            'completedVoices': completedCount,
            'activeVoices': player.state.activeVoicesCount,
          }),
        );
      } else {
        term.writeln(
          'Done. RAM=${formatBytes(player.state.allocatedRamBytes)} '
          'effects=${player.state.loadedEffectIds} completed=$completedCount',
        );
      }
    } finally {
      await player.action.stopAllEffects().catchError((_) {});
      await completedSub.cancel();
      await sigSub.cancel();
      await errorsSub.cancel();
      await player.dispose();
    }

    return ExitCode.success.code;
  }
}
