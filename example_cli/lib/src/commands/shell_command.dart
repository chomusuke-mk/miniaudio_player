import 'dart:async';
import 'dart:math' as math;

import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';

import '../live_hud.dart';
import '../parsers.dart';
import '../player_bootstrap.dart';
import '../terminal.dart';
import 'analyze_command.dart';

/// Interactive REPL studio + switchable live ANSI HUD controlling a persistent
/// [MiniaudioPlayer] session from the terminal.
class ShellCommand extends Command<int> {
  final CliTerminal Function() _terminalProvider;

  @override
  String get name => 'shell';

  @override
  String get description =>
      'Launch the full interactive audio studio REPL (with live HUD mode via "hud").';

  @override
  String get invocation =>
      '${runner?.executableName ?? 'miniaudio_cli'} shell [initial_sources...]';

  ShellCommand(this._terminalProvider) {
    argParser
      ..addFlag(
        'demo',
        negatable: false,
        help: 'Preload bundled demo tracks from example/assets/music.',
      )
      ..addFlag(
        'recursive',
        abbr: 'r',
        negatable: false,
        help: 'Recursively scan initial directories.',
      )
      ..addFlag(
        'play',
        abbr: 'p',
        negatable: false,
        help: 'Start playing the initial queue automatically.',
      )
      ..addFlag(
        'hud',
        negatable: false,
        help: 'Start directly inside the live ANSI spectrum HUD.',
      );
  }

  @override
  Future<int> run() async {
    final results = argResults!;
    final globalOpts = CliGlobalOptions.fromArgResults(globalResults);
    final term = _terminalProvider().withNoColor(globalOpts.noColor);

    final demo = results.flag('demo');
    final recursive = results.flag('recursive');
    final autoPlay = results.flag('play');
    final startInHud = results.flag('hud');

    final initialSources = (results.rest.isNotEmpty || demo)
        ? resolveInputSources(results.rest, demo: demo, recursive: recursive)
        : <AudioSource<String>>[];

    await initializeAudioEngine(globalOpts, term);

    final player = createCliPlayer(
      globalOpts,
      queue: initialSources,
    );
    await player.action.setMetadataEnabled(true);

    final errSub = player.stream.errors.listen((e) {
      term.errWriteln('[player error] ${e.message}');
    });

    final input = TerminalInputController(term);
    input.ensureListening();

    final session = _StudioShellSession(
      player: player,
      term: term,
      input: input,
      initialLibrary: initialSources,
    );

    final sigSub = watchTerminationSignals().listen((_) {
      session.requestExit();
    });

    try {
      if (autoPlay && initialSources.isNotEmpty) {
        await player.action.play();
      }

      if (startInHud) {
        final hudResult = await runLiveHudLoop(
          player: player,
          term: term,
          input: input,
          allowBackToRepl: true,
        );
        if (hudResult == HudExitReason.quitRequested ||
            hudResult == HudExitReason.signal ||
            hudResult == HudExitReason.eof) {
          session.requestExit();
        }
      }

      if (!session.shouldExit) {
        if (term.hasInputTerminal) {
          term.writeln(
            term.bold(
              term.cyan(
                'miniaudio_player Interactive Studio — type "help" for commands, "hud" for live dashboard, "quit" to exit.',
              ),
            ),
          );
          if (initialSources.isNotEmpty) {
            term.writeln(
                'Loaded ${initialSources.length} source(s) into queue.');
          }
        }
        await session.runLoop();
      }
    } finally {
      await sigSub.cancel();
      await session.cleanup();
      await input.dispose();
      await errSub.cancel();
      await player.dispose();
    }

    return ExitCode.success.code;
  }
}

class _StudioShellSession {
  final MiniaudioPlayer<String> player;
  final CliTerminal term;
  final TerminalInputController input;
  final List<AudioSource<String>> _library;

  bool _shouldExit = false;
  bool get shouldExit => _shouldExit;

  final Map<String, Voice> _activeVoices = {};
  final Map<String, AudioEffect> _registeredEffects = {};

  _StudioShellSession({
    required this.player,
    required this.term,
    required this.input,
    required List<AudioSource<String>> initialLibrary,
  }) : _library = List<AudioSource<String>>.of(initialLibrary);

  void requestExit() {
    _shouldExit = true;
    input.cancelPendingRead();
  }

  Future<void> runLoop() async {
    while (!_shouldExit && !term.pipeBroken) {
      if (term.hasInputTerminal) {
        term.write('${term.cyan('map>')} ');
      }
      final line = await input.readLine();
      if (line == null) {
        _shouldExit = true;
        break;
      }
      final trimmed = line.trim();
      if (trimmed.isEmpty || trimmed.startsWith('#')) continue;

      try {
        await _executeLine(trimmed);
      } on FormatException catch (e) {
        term.errWriteln('Syntax/value error: ${e.message}');
      } on RangeError catch (e) {
        term.errWriteln('Out of range: $e');
      } on ArgumentError catch (e) {
        term.errWriteln('Invalid argument: $e');
      } on StateError catch (e) {
        term.errWriteln('Invalid state: ${e.message}');
      } on MiniaudioPlayerException catch (e) {
        term.errWriteln('Player error: ${e.message}');
      } catch (e) {
        term.errWriteln('Error: $e');
      }
    }
  }

  Future<void> cleanup() async {
    if (player.state.isRecording) {
      await player.action
          .stopRecording()
          .catchError((_) => const RecordingResult(
                path: '',
                duration: Duration.zero,
                bytesWritten: 0,
                sampleCount: 0,
              ));
    }
    await player.action.stopAllEffects().catchError((_) {});
  }

  Future<void> _executeLine(String line) async {
    final tokens = splitShellLine(line);
    if (tokens.isEmpty) return;
    final cmd = tokens.first.toLowerCase();
    final args = tokens.sublist(1);

    switch (cmd) {
      case 'quit':
      case 'exit':
      case 'q':
        _shouldExit = true;

      case 'help':
      case '?':
        _printHelp(args.isNotEmpty ? args.first.toLowerCase() : null);

      case 'hud':
      case 'live':
        final reason = await runLiveHudLoop(
          player: player,
          term: term,
          input: input,
          allowBackToRepl: true,
        );
        if (reason == HudExitReason.quitRequested ||
            reason == HudExitReason.signal ||
            reason == HudExitReason.eof) {
          _shouldExit = true;
        } else if (term.hasOutputTerminal && term.useAnsi) {
          term.writeln();
          term.writeln('Returned to studio prompt.');
        }

      case 'status':
      case 'st':
        for (final l in buildPlayerStatusLines(player, term)) {
          term.writeln(l);
        }

      case 'info':
        final info = player.state.audioInfo;
        term.writeln(info?.toString() ?? '(no active track AudioInfo)');

      case 'meta':
        if (args.isEmpty) {
          term.writeln(player.state.metadata?.toString() ?? '(no metadata)');
        } else {
          final on = _parseBool(args.first);
          await player.action.setMetadataEnabled(on);
          term.writeln('metadataEnabled=$on');
        }

      case 'devices':
      case 'devs':
        final outs = await MiniaudioPlayer.getOutputDevices();
        final ins = await MiniaudioPlayer.getInputDevices();
        term.writeln('Outputs (${outs.length}):');
        for (final d in outs) {
          term.writeln('  id=${d.id}  ${d.displayName}');
        }
        term.writeln('Inputs (${ins.length}):');
        for (final d in ins) {
          term.writeln('  id=${d.id}  ${d.displayName}');
        }

      case 'load':
        final isDemo = args.contains('--demo');
        final filtered = args.where((a) => a != '--demo').toList();
        if (filtered.isEmpty && !isDemo) {
          term.errWriteln('Usage: load <file|dir|url...> | load --demo');
          return;
        }
        final srcs = resolveInputSources(filtered, demo: isDemo);
        _library
          ..clear()
          ..addAll(srcs);
        await player.action.setQueue(srcs);
        term.writeln('Loaded ${srcs.length} track(s) into queue.');

      case 'add':
      case 'append':
        if (args.isEmpty) {
          term.errWriteln('Usage: add <file|dir|url...>');
          return;
        }
        final srcs = resolveInputSources(args);
        _library.addAll(srcs);
        await player.action.append(srcs);
        term.writeln(
            'Appended ${srcs.length} track(s). Queue size=${player.state.queue.length}');

      case 'insert':
      case 'next-insert':
        if (args.isEmpty) {
          term.errWriteln('Usage: insert <file|url>');
          return;
        }
        final srcs = resolveInputSources([args.first]);
        if (srcs.isNotEmpty) {
          _library.add(srcs.first);
          await player.action.insertNext(srcs.first);
          term.writeln('Inserted next: ${srcs.first.uri}');
        }

      case 'queue':
      case 'ls':
        final q = player.state.queue;
        final curIdx = player.state.currentIndex;
        if (q.isEmpty) {
          term.writeln('(queue empty)');
          return;
        }
        for (var i = 0; i < q.length; i++) {
          final marker = i == curIdx ? term.green('->') : '  ';
          term.writeln(
              '$marker [$i] id=${q[i].id ?? '-'} ${q[i].uri ?? q[i].sourceKey}');
        }

      case 'remove':
      case 'rm':
        if (args.isEmpty) {
          term.errWriteln('Usage: remove <index>');
          return;
        }
        final idx = parseIntArg(args.first, 'index', min: 0);
        await player.action.removeAt(idx);
        term.writeln(
            'Removed index $idx. Queue size=${player.state.queue.length}');

      case 'move':
      case 'reorder':
        if (args.length < 2) {
          term.errWriteln('Usage: move <fromIndex> <toIndex>');
          return;
        }
        final fromIdx = parseIntArg(args[0], 'fromIndex', min: 0);
        final toIdx = parseIntArg(args[1], 'toIndex', min: 0);
        await player.action.reorder(fromIdx, toIdx);
        term.writeln('Moved $fromIdx -> $toIdx');

      case 'clear':
        final keepCurrent =
            args.contains('--keep-current') || args.contains('keep');
        await player.action.clearQueue(keepCurrent: keepCurrent);
        term.writeln('Queue cleared (keepCurrent=$keepCurrent).');

      case 'play':
        if (args.isEmpty) {
          await player.action.play();
        } else {
          final maybeIndex = int.tryParse(args.first);
          if (maybeIndex != null) {
            await player.action.play(position: maybeIndex);
          } else {
            final srcs = resolveInputSources(args);
            if (srcs.isNotEmpty) {
              _library
                ..clear()
                ..addAll(srcs);
              await player.action.setQueue(srcs);
              await player.action.play();
            }
          }
        }
        term.writeln('Playing: ${player.state.currentItem?.uri ?? '(queue)'}');

      case 'pause':
        await player.action.pause();
        term.writeln('Paused.');

      case 'resume':
        await player.action.play();
        term.writeln('Resumed.');

      case 'toggle':
        if (player.state.isPlaying) {
          await player.action.pause();
          term.writeln('Paused.');
        } else {
          await player.action.play();
          term.writeln('Playing.');
        }

      case 'stop':
        await player.action.stop();
        term.writeln('Stopped.');

      case 'next':
        final xfadeMs =
            args.isNotEmpty ? parseIntArg(args.first, 'xfadeMs', min: 0) : null;
        await player.action.next(
          crossfadeDuration:
              xfadeMs != null ? Duration(milliseconds: xfadeMs) : null,
        );
        term.writeln('Skipped next -> index=${player.state.currentIndex}');

      case 'prev':
      case 'previous':
        await player.action.previous();
        term.writeln('Skipped previous -> index=${player.state.currentIndex}');

      case 'seek':
        if (args.isEmpty) {
          term.errWriteln('Usage: seek <time|+10s|-5s|1:30>');
          return;
        }
        final target = parseSeekTarget(args.first, player.state.position);
        await player.action.seek(target);
        term.writeln('Seeked to ${formatDuration(target, showMillis: true)}');

      case 'loop':
        if (args.isEmpty) {
          term.writeln('loop=${player.state.loopMode.name}');
        } else {
          final mode = parseLoopMode(args.first);
          await player.action.setLoopMode(mode);
          term.writeln('loop=${mode.name}');
        }

      case 'shuffle':
        if (args.isEmpty) {
          term.writeln('shuffle=${player.state.isShuffled}');
        } else {
          final on = _parseBool(args.first);
          await player.action.setShuffle(on);
          term.writeln('shuffle=$on');
        }

      case 'crossfade':
      case 'xfade':
        if (args.isEmpty) {
          term.writeln('${player.state.crossfadeConfig}');
        } else if (args.first.toLowerCase() == 'off') {
          await player.action.setCrossfade(const CrossfadeConfig.off());
          term.writeln('Crossfade disabled.');
        } else {
          final curve = parseCrossfadeCurve(args[0]);
          final autoMs =
              args.length > 1 ? parseIntArg(args[1], 'autoMs', min: 0) : 5000;
          final manualMs =
              args.length > 2 ? parseIntArg(args[2], 'manualMs', min: 0) : 500;
          final cfg = CrossfadeConfig(
            autoDuration: Duration(milliseconds: autoMs),
            manualDuration: Duration(milliseconds: manualMs),
            curve: curve,
          );
          await player.action.setCrossfade(cfg);
          term.writeln('$cfg');
        }

      case 'infinitemix':
      case 'infmix':
        if (args.isEmpty) {
          term.writeln('${player.state.infiniteMix}');
        } else {
          final on = _parseBool(args.first);
          final threshold = args.length > 1
              ? parseIntArg(args[1], 'threshold', min: 0, max: 20)
              : 2;
          if (on) {
            final pool = _library.isNotEmpty ? _library : player.state.queue;
            var cursor = 0;
            player.action.setInfiniteMixProvider(
              pool.isEmpty
                  ? null
                  : (count) async {
                      final batch = <AudioSource<String>>[];
                      for (var i = 0; i < count; i++) {
                        batch
                            .add(pool[cursor % pool.length].copyWith(id: null));
                        cursor++;
                      }
                      return batch;
                    },
            );
          } else {
            player.action.setInfiniteMixProvider(null);
          }
          await player.action.setInfiniteMix(
            InfiniteMixConfig(enabled: on, remainingTracksThreshold: threshold),
          );
          term.writeln('InfiniteMix enabled=$on threshold=$threshold');
        }

      case 'vol':
      case 'volume':
        if (args.isEmpty) {
          term.writeln('volume=${player.state.volume}');
        } else {
          final v = parseDoubleArg(args.first, 'volume', min: 0.0, max: 10.0);
          await player.action.setVolume(v);
          term.writeln('volume=$v');
        }

      case 'rate':
        if (args.isEmpty) {
          term.writeln('rate=${player.state.rate}');
        } else {
          final r = parseDoubleArg(args.first, 'rate', min: 0.1, max: 8.0);
          await player.action.setRate(r);
          term.writeln('rate=$r');
        }

      case 'pitch':
        if (args.isEmpty) {
          term.writeln('pitch=${player.state.pitch}');
        } else {
          final p = parseDoubleArg(args.first, 'pitch', min: 0.1, max: 8.0);
          await player.action.setPitch(p);
          term.writeln('pitch=$p');
        }

      case 'balance':
      case 'bal':
        if (args.isEmpty) {
          term.writeln('balance=${player.state.balance}');
        } else {
          final b = parseDoubleArg(args.first, 'balance', min: -1.0, max: 1.0);
          await player.action.setBalance(b);
          term.writeln('balance=$b');
        }

      case 'mono':
        if (args.isEmpty) {
          term.writeln('mono=${player.state.mono}');
        } else {
          final on = _parseBool(args.first);
          await player.action.setMono(on);
          term.writeln('mono=$on');
        }

      case 'preamp':
        if (args.isEmpty) {
          term.writeln('preamp=${player.state.preamp} dB');
        } else {
          final db =
              parseDoubleArg(args.first, 'preamp', min: -30.0, max: 30.0);
          await player.action.setPreamp(db);
          term.writeln('preamp=$db dB');
        }

      case 'limiter':
        if (args.isEmpty) {
          term.writeln('limiter=${player.state.limiterEnabled}');
        } else {
          final on = _parseBool(args.first);
          await player.action.setLimiter(on);
          term.writeln('limiter=$on');
        }

      case 'rg':
      case 'replaygain':
        if (args.isEmpty) {
          term.writeln('replayGainMode=${player.state.replayGainMode.name}');
        } else {
          final mode = parseReplayGainMode(args.first);
          await player.action.setReplayGainMode(mode);
          term.writeln('replayGainMode=${mode.name}');
        }

      case 'eq':
        if (args.isEmpty) {
          term.writeln('${player.state.equalizer}');
        } else if (args.first.toLowerCase() == 'band' && args.length >= 3) {
          final band = parseIntArg(args[1], 'band', min: 0, max: 9);
          final db = parseDoubleArg(
            args[2],
            'gainDb',
            min: Equalizer.minGainDb,
            max: Equalizer.maxGainDb,
          );
          final nextEq =
              player.state.equalizer.copyWith(enabled: true).withBand(band, db);
          await player.action.setEqualizer(nextEq);
          term.writeln('EQ band $band -> $db dB');
        } else {
          final nextEq = parseEqualizerSpec(args.join(','));
          await player.action.setEqualizer(nextEq);
          term.writeln('$nextEq');
        }

      case 'reverb':
        if (args.isEmpty) {
          term.writeln('${player.state.reverb}');
        } else if (args.length >= 4 && double.tryParse(args.first) != null) {
          final room = parseDoubleArg(args[0], 'roomSize', min: 0.0, max: 1.0);
          final damp = parseDoubleArg(args[1], 'damping', min: 0.0, max: 1.0);
          final wet = parseDoubleArg(args[2], 'wet', min: 0.0, max: 2.0);
          final dry = parseDoubleArg(args[3], 'dry', min: 0.0, max: 2.0);
          final rev = Reverb(
              enabled: true, roomSize: room, damping: damp, wet: wet, dry: dry);
          await player.action.setReverb(rev);
          term.writeln('$rev');
        } else {
          final rev = parseReverbSpec(args.first);
          await player.action.setReverb(rev);
          term.writeln('$rev');
        }

      case 'crossfeed':
        if (args.isEmpty) {
          term.writeln('${player.state.crossfeed}');
        } else if (args.length >= 2 && double.tryParse(args.first) != null) {
          final hz =
              parseDoubleArg(args[0], 'cutoffHz', min: 300.0, max: 2000.0);
          final db = parseDoubleArg(args[1], 'feedDb', min: 1.0, max: 15.0);
          final cf = Crossfeed(enabled: true, cutoffHz: hz, feedDb: db);
          await player.action.setCrossfeed(cf);
          term.writeln('$cf');
        } else {
          final cf = parseCrossfeedSpec(args.first);
          await player.action.setCrossfeed(cf);
          term.writeln('$cf');
        }

      case 'spatializer':
        if (args.isEmpty) {
          term.writeln(
            'spatializer enabled=${player.state.spatializerEnabled} '
            'width=${player.state.spatializerWidth}',
          );
        } else {
          final on = _parseBool(args.first);
          final width = args.length > 1
              ? parseDoubleArg(args[1], 'width', min: 0.0, max: 2.0)
              : 1.0;
          await player.action.setSpatializer(enabled: on, width: width);
          term.writeln('spatializer enabled=$on width=$width');
        }

      case 'silence':
        if (args.isEmpty) {
          term.writeln('${player.state.silenceConfig}');
        } else {
          final mode = parseSilenceMode(args.first);
          final thresh = args.length > 1
              ? parseDoubleArg(args[1], 'thresholdDb', min: -90.0, max: -10.0)
              : -45.0;
          final minMs = args.length > 2
              ? parseIntArg(args[2], 'minSilenceMs', min: 50, max: 5000)
              : 300;
          final padMs = args.length > 3
              ? parseIntArg(args[3], 'paddingMs', min: 0, max: 2500)
              : 50;
          final cfg = SilenceSkipConfig(
            enabled: mode != SilenceSkipMode.disabled,
            mode: mode,
            thresholdDb: thresh,
            minSilenceDuration: Duration(milliseconds: minMs),
            padding: Duration(milliseconds: padMs),
          ).validated();
          await player.action.setSilenceConfig(cfg);
          term.writeln('$cfg');
        }

      case 'output':
      case 'out':
        await _handleOutputCmd(args);

      case 'mic':
      case 'input':
        await _handleMicCmd(args);

      case 'rec':
      case 'record':
        await _handleRecordCmd(args);

      case 'sfx':
        await _handleSfxCmd(args);

      case 'listener':
        if (args.length < 3) {
          term.errWriteln('Usage: listener <x> <y> <z>');
          return;
        }
        final x = parseDoubleArg(args[0], 'x');
        final y = parseDoubleArg(args[1], 'y');
        final z = parseDoubleArg(args[2], 'z');
        await player.action
            .setListener(SpatialListener(position: Vector3(x, y, z)));
        term.writeln('Listener position -> ($x, $y, $z)');

      case 'doppler':
        if (args.isEmpty) {
          term.errWriteln('Usage: doppler <factor> [speedOfSound]');
          return;
        }
        final factor = parseDoubleArg(args[0], 'factor', min: 0.0);
        final speed = args.length > 1
            ? parseDoubleArg(args[1], 'speedOfSound', min: 1.0)
            : 343.3;
        await player.action
            .setDopplerParameters(factor: factor, speedOfSound: speed);
        term.writeln('Doppler factor=$factor speedOfSound=$speed m/s');

      case 'viz':
      case 'visualizer':
        if (args.isEmpty || args.first.toLowerCase() == 'show') {
          if (!player.state.visualizerEnabled) {
            await player.action.setVisualizerEnabled(true);
            await Future<void>.delayed(const Duration(milliseconds: 120));
          }
          for (final l
              in renderSpectrumBlock(player.state.visualizer, terminal: term)) {
            term.writeln(l);
          }
        } else {
          final on = _parseBool(args.first);
          await player.action.setVisualizerEnabled(on);
          term.writeln('visualizerEnabled=$on');
        }

      case 'analyze':
        if (args.isEmpty) {
          final cur = player.state.currentItem;
          if (cur == null) {
            term.errWriteln('Usage: analyze <source> (or load a track first)');
            return;
          }
          final res = await MiniaudioPlayer.analyzeAudio(cur, metadata: true);
          printAnalysisText(term,
              sourceLabel: cur.uri ?? cur.sourceKey, elapsedMs: 0, result: res);
        } else {
          final srcs = resolveInputSources([args.first]);
          final res =
              await MiniaudioPlayer.analyzeAudio(srcs.first, metadata: true);
          printAnalysisText(term,
              sourceLabel: srcs.first.uri ?? '', elapsedMs: 0, result: res);
        }

      case 'log':
        if (args.isEmpty) {
          term.writeln(
              'logLevel=${MiniaudioPlayer.globalConfig.logLevel.name}');
        } else {
          final level = parseLogLevel(args.first);
          MiniaudioPlayer.config(logLevel: level);
          term.writeln('logLevel=${level.name}');
        }

      default:
        term.errWriteln(
            'Unknown command "$cmd". Type "help" for available commands.');
    }
  }

  Future<void> _handleOutputCmd(List<String> args) async {
    final sub = args.isEmpty ? 'list' : args.first.toLowerCase();
    switch (sub) {
      case 'list':
      case 'ls':
        term.writeln('Active outputs: ${player.state.outputs}');
      case 'set':
        final specs = args.sublist(1);
        final outs = specs.map(parseAudioOutputSpec).toSet();
        await player.action.setOutputs(outs);
        term.writeln('Outputs set: $outs');
      case 'add':
        if (args.length < 2) {
          term.errWriteln('Usage: output add <deviceId[:source]>');
          return;
        }
        final out = parseAudioOutputSpec(args[1]);
        await player.action.addOutput(out);
        term.writeln('Added output: $out');
      case 'remove':
      case 'rm':
        if (args.length < 2) {
          term.errWriteln('Usage: output remove <deviceId[:source]>');
          return;
        }
        final out = parseAudioOutputSpec(args[1]);
        await player.action.removeOutput(out);
        term.writeln('Removed output: $out');
      default:
        term.errWriteln('Usage: output <list|set|add|remove> ...');
    }
  }

  Future<void> _handleMicCmd(List<String> args) async {
    final sub = args.isEmpty ? 'list' : args.first.toLowerCase();
    switch (sub) {
      case 'list':
      case 'ls':
        term.writeln(
          'Active inputs=${player.state.inputs} '
          'micRms=${player.state.micRmsLevel.toStringAsFixed(1)}dB '
          'ducking=${player.state.isDuckingActive}',
        );
      case 'on':
        var deviceId = 'AUTO';
        var monitor = false;
        var ducking = false;
        var vol = 1.0;
        for (var i = 1; i < args.length; i++) {
          final a = args[i];
          if (a == '--monitor') {
            monitor = true;
          } else if (a == '--ducking') {
            ducking = true;
          } else if (a == '--vol' && i + 1 < args.length) {
            vol = parseDoubleArg(args[++i], 'mic volume', min: 0.0);
          } else if (!a.startsWith('-')) {
            deviceId = a;
          }
        }
        await player.action.setInputs({
          AudioInput(
            deviceId: deviceId,
            config: AudioInputConfig(
              volume: vol,
              monitorDirect: monitor,
              ducking: ducking ? const DuckingConfig(enabled: true) : null,
            ),
          ),
        });
        term.writeln(
          'Mic ON ($deviceId, vol=$vol, monitor=$monitor, ducking=$ducking)',
        );
      case 'off':
        await player.action.setInputs(const {});
        term.writeln('Mic OFF');
      default:
        term.errWriteln(
            'Usage: mic <list|on [deviceId] [--monitor] [--ducking] [--vol N]|off>');
    }
  }

  Future<void> _handleRecordCmd(List<String> args) async {
    final sub = args.isEmpty ? 'status' : args.first.toLowerCase();
    switch (sub) {
      case 'status':
        term.writeln(
          'isRecording=${player.state.isRecording} '
          'duration=${formatDuration(player.state.recordedDuration, showMillis: true)} '
          'source=${player.state.recordingSource?.name ?? '-'}',
        );
      case 'start':
        if (args.length < 2) {
          term.errWriteln('Usage: rec start <path|memory> [format] [source]');
          return;
        }
        final target = args[1];
        final format = args.length > 2
            ? parseAudioFileFormat(args[2])
            : AudioFileFormat.wav;
        final src = args.length > 3
            ? parseOutputSource(args[3])
            : AudioOutputSource.all;
        if (target.toLowerCase() == 'memory') {
          await player.action.startRecordingToBuffer(
            MemoryRecordingBuffer(),
            format: format,
            source: src,
          );
        } else {
          await player.action.startRecording(
            target,
            format: format,
            source: src,
          );
        }
        term.writeln(
            'Recording started -> $target (${format.shortLabel}, bus=${src.name})');
      case 'stop':
        final res = await player.action.stopRecording();
        term.writeln(
          'Recording stopped: path="${res.path}" dur=${formatDuration(res.duration, showMillis: true)} '
          'size=${formatBytes(res.bytesWritten)} dropped=${res.droppedFrames}',
        );
      default:
        term.errWriteln('Usage: rec <start|stop|status> ...');
    }
  }

  Future<void> _handleSfxCmd(List<String> args) async {
    if (args.isEmpty) {
      term.writeln(
        'Loaded effects=${player.state.loadedEffectIds} '
        'activeVoices=${player.state.activeVoicesCount} '
        'ram=${formatBytes(player.state.allocatedRamBytes)}',
      );
      return;
    }
    final sub = args.first.toLowerCase();
    switch (sub) {
      case 'load':
        if (args.length < 3) {
          term.errWriteln('Usage: sfx load <id> <file>');
          return;
        }
        final id = args[1];
        final srcs = resolveInputSources([args[2]]);
        _registeredEffects[id] = AudioEffect(
          id: id,
          source: srcs.first,
          maxPolyphony: 16,
          pinned: true,
        );
        await player.action.setEffects(_registeredEffects.values.toList());
        term.writeln(
            'Registered SFX "$id" (RAM=${formatBytes(player.state.allocatedRamBytes)})');
      case 'play':
        if (args.length < 2) {
          term.errWriteln('Usage: sfx play <id> [volume] [pitch] [balance]');
          return;
        }
        final id = args[1];
        final vol =
            args.length > 2 ? parseDoubleArg(args[2], 'volume', min: 0.0) : 1.0;
        final pitch =
            args.length > 3 ? parseDoubleArg(args[3], 'pitch', min: 0.1) : 1.0;
        final bal = args.length > 4
            ? parseDoubleArg(args[4], 'balance', min: -1.0, max: 1.0)
            : 0.0;
        final voice = await player.action.playEffect(
          id,
          config: EffectConfig(volume: vol, pitch: pitch, balance: bal),
        );
        _activeVoices['${voice.id}'] = voice;
        term.writeln(
            'Playing SFX "$id" -> $voice active=${player.state.activeVoicesCount}');
      case 'orbit':
        if (args.length < 2) {
          term.errWriteln('Usage: sfx orbit <id> [seconds]');
          return;
        }
        final id = args[1];
        final secs = args.length > 2
            ? parseDoubleArg(args[2], 'seconds', min: 0.2, max: 30.0)
            : 3.0;
        final voice = await player.action.playEffect(
          id,
          config: const EffectConfig(
            looping: true,
            spatial: SpatialEmitter(position: Vector3(5, 0, 0)),
          ),
        );
        final steps = (secs * 20).round();
        for (var i = 0; i < steps; i++) {
          final a = 2.0 * math.pi * (i / steps);
          await voice.setEmitter(
            SpatialEmitter(
              position: Vector3(5 * math.cos(a), 0, 5 * math.sin(a)),
              velocity: Vector3(-5 * math.sin(a), 0, 5 * math.cos(a)),
            ),
          );
          await Future<void>.delayed(const Duration(milliseconds: 50));
        }
        await voice.stop();
        term.writeln('Completed 3D orbit for "$id".');
      case 'stop':
        await player.action.stopAllEffects();
        _activeVoices.clear();
        term.writeln('Stopped all SFX voices.');
      default:
        term.errWriteln('Usage: sfx <load|play|orbit|stop> ...');
    }
  }

  void _printHelp(String? topic) {
    if (topic == null) {
      term.writeln('''
Commands:
  Playback & Queue : load <src...|--demo>, add <src...>, insert <src>, queue (ls),
                     remove <idx>, move <from> <to>, clear [--keep-current],
                     play [idx|src], pause, resume, toggle, stop, next [xfadeMs], prev,
                     seek <time|+10s|-5s>, loop [off|one|all], shuffle [on|off],
                     crossfade [off|curve [autoMs [manualMs]]], infinitemix [on|off [thresh]]
  Mix & DSP        : vol <v>, rate <r>, pitch <p>, balance <b>, mono <on|off>,
                     preamp <dB>, limiter <on|off>, rg [disabled|track|forced],
                     eq [preset|10csv|band <0..9> <dB>], reverb [preset|room damp wet dry],
                     crossfeed [preset|cutoffHz feedDb], spatializer [on|off [width]],
                     silence [disabled|trimEdges|continuous|all [threshDb minMs padMs]]
  SFX & Spatial    : sfx load <id> <file>, sfx play <id> [vol pitch bal],
                     sfx orbit <id> [secs], sfx stop, listener <x y z>, doppler <f [c]>
  I/O & Recording  : devices, output <list|set|add|remove> <dev[:bus]>,
                     mic <list|on [dev] [--monitor] [--ducking]|off>,
                     rec <start <path|memory> [fmt] [bus]|stop|status>
  Inspection       : status, info, meta [on|off], analyze [src], viz [on|off|show],
                     hud (live interactive dashboard), log <level>, quit
''');
      return;
    }
    term.writeln('See general "help" for syntax of "$topic".');
  }

  static bool _parseBool(String raw) {
    switch (raw.trim().toLowerCase()) {
      case 'on':
      case 'true':
      case '1':
      case 'yes':
        return true;
      case 'off':
      case 'false':
      case '0':
      case 'no':
        return false;
      default:
        throw FormatException(
            'Invalid boolean "$raw". Expected on/off or true/false.');
    }
  }
}
