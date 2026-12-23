import 'dart:async';

import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';

import '../live_hud.dart';
import '../parsers.dart';
import '../player_bootstrap.dart';
import '../terminal.dart';

/// Plays local files, directories, network URLs, HLS streams, or radio with
/// real-time DSP, optional recording, visualizer, and interactive terminal controls.
class PlayCommand extends Command<int> {
  final CliTerminal Function() _terminalProvider;

  @override
  String get name => 'play';

  @override
  String get description =>
      'Play audio files, folders, HTTP/HLS streams, or --demo with real DSP, crossfade, and live HUD.';

  @override
  String get invocation =>
      '${runner?.executableName ?? 'miniaudio_cli'} play <source...>';

  PlayCommand(this._terminalProvider) {
    argParser
      ..addFlag(
        'demo',
        negatable: false,
        help: 'Load bundled tracks from example/assets/music.',
      )
      ..addFlag(
        'recursive',
        abbr: 'r',
        negatable: false,
        help: 'Recursively scan directories.',
      )
      ..addMultiOption(
        'header',
        abbr: 'H',
        help: 'HTTP header for network/HLS/WebSocket sources ("Key: Value").',
      )
      ..addOption('index',
          defaultsTo: '0', help: 'Initial 0-based track index.')
      ..addOption('seek', help: 'Initial seek position (e.g. 15s, 1:10).')
      ..addOption('duration',
          abbr: 'd', help: 'Stop automatically after duration.')
      ..addOption('volume',
          defaultsTo: '1.0', help: 'Master volume (0.0..2.0+).')
      ..addOption('rate', defaultsTo: '1.0', help: 'Playback speed multiplier.')
      ..addOption('pitch', defaultsTo: '1.0', help: 'Musical pitch multiplier.')
      ..addOption('balance',
          defaultsTo: '0.0', help: 'Stereo balance (-1.0..1.0).')
      ..addFlag('mono', negatable: false, help: 'Downmix stereo to mono.')
      ..addOption('preamp', defaultsTo: '0.0', help: 'Preamp gain in dB.')
      ..addOption(
        'eq',
        help:
            'Equalizer preset (off, flat, rock, pop, jazz, classical, bassBoost) or 10 CSV gains.',
      )
      ..addOption(
        'reverb',
        help:
            'Reverb preset (off, smallRoom, studio, concertHall, cathedral, plate, ambient).',
      )
      ..addOption(
        'crossfeed',
        help: 'Headphone crossfeed preset (off, moffatBauer, chuMoy).',
      )
      ..addFlag('spatializer', negatable: false, help: 'Enable stereo widener.')
      ..addOption('spatializer-width',
          defaultsTo: '1.2', help: 'Spatializer width (0..2).')
      ..addFlag('limiter', defaultsTo: true, help: 'True-peak master limiter.')
      ..addOption('loop', defaultsTo: 'off', help: 'Loop mode: off, one, all.')
      ..addFlag('shuffle', negatable: false, help: 'Shuffle queue playback.')
      ..addOption('crossfade-ms',
          help: 'Auto crossfade overlap in ms (0 disables).')
      ..addOption('silence',
          defaultsTo: 'disabled',
          help: 'Silence skip: disabled, trimEdges, continuous, all.')
      ..addOption('replay-gain',
          defaultsTo: 'track',
          help: 'ReplayGain mode: disabled, track, forced.')
      ..addFlag('infinite-mix',
          negatable: false,
          help: 'Auto-replenish queue endlessly from initial sources.')
      ..addFlag('visualizer',
          abbr: 'V',
          negatable: false,
          help: 'Enable 10-band FFT spectrum visualizer.')
      ..addFlag('metadata',
          abbr: 'm',
          defaultsTo: true,
          help: 'Enable live tag/ICY metadata dispatch.')
      ..addOption('record',
          help: 'Record playback simultaneously to target file path.')
      ..addOption('record-format',
          defaultsTo: 'wav', help: 'Format for --record output.')
      ..addFlag(
        'interactive',
        defaultsTo: true,
        help:
            'Enable live TTY single-key controls and ANSI HUD when connected to a terminal.',
      );
  }

  @override
  Future<int> run() async {
    final results = argResults!;
    final globalOpts = CliGlobalOptions.fromArgResults(globalResults);
    final term = _terminalProvider().withNoColor(globalOpts.noColor);

    final demo = results.flag('demo');
    final recursive = results.flag('recursive');
    final headers = parseHeaders(results.multiOption('header'));
    if (results.rest.isEmpty && !demo) {
      usageException(
          'Provide at least one audio file, folder, URL, or --demo.');
    }

    final sources = resolveInputSources(
      results.rest,
      demo: demo,
      recursive: recursive,
      headers: headers,
    );
    if (sources.isEmpty) {
      term.errWriteln('No playable audio files found.');
      return ExitCode.data.code;
    }

    final startIndex = parseIntArg(
      results.option('index') ?? '0',
      'index',
      min: 0,
      max: sources.length - 1,
    );
    final seekRaw = results.option('seek');
    final startSeek = seekRaw != null ? parseDurationSpec(seekRaw) : null;
    final durRaw = results.option('duration');
    final maxDuration = durRaw != null ? parseDurationSpec(durRaw) : null;

    final volume =
        parseDoubleArg(results.option('volume') ?? '1.0', 'volume', min: 0.0);
    final rate = parseDoubleArg(results.option('rate') ?? '1.0', 'rate',
        min: 0.1, max: 8.0);
    final pitch = parseDoubleArg(results.option('pitch') ?? '1.0', 'pitch',
        min: 0.1, max: 8.0);
    final balance = parseDoubleArg(
        results.option('balance') ?? '0.0', 'balance',
        min: -1.0, max: 1.0);
    final mono = results.flag('mono');
    final preamp = parseDoubleArg(results.option('preamp') ?? '0.0', 'preamp',
        min: -30.0, max: 30.0);
    final eqRaw = results.option('eq');
    final eq = eqRaw != null ? parseEqualizerSpec(eqRaw) : null;
    final reverbRaw = results.option('reverb');
    final reverb = reverbRaw != null ? parseReverbSpec(reverbRaw) : null;
    final crossfeedRaw = results.option('crossfeed');
    final crossfeed =
        crossfeedRaw != null ? parseCrossfeedSpec(crossfeedRaw) : null;
    final spatializer = results.flag('spatializer');
    final spatialWidth = parseDoubleArg(
      results.option('spatializer-width') ?? '1.2',
      'spatializer-width',
      min: 0.0,
      max: 2.0,
    );
    final limiter = results.flag('limiter');
    final loopMode = parseLoopMode(results.option('loop') ?? 'off');
    final shuffle = results.flag('shuffle');
    final xfadeRaw = results.option('crossfade-ms');
    final CrossfadeConfig? crossfade = xfadeRaw != null
        ? CrossfadeConfig(
            autoDuration: Duration(
              milliseconds:
                  parseIntArg(xfadeRaw, 'crossfade-ms', min: 0, max: 30000),
            ),
          )
        : null;
    final silenceMode =
        parseSilenceMode(results.option('silence') ?? 'disabled');
    final rgMode =
        parseReplayGainMode(results.option('replay-gain') ?? 'track');
    final infiniteMix = results.flag('infinite-mix');
    final visualizer = results.flag('visualizer');
    final metadata = results.flag('metadata');
    final recordPath = results.option('record');
    final recordFormat =
        parseAudioFileFormat(results.option('record-format') ?? 'wav');
    final interactive = results.flag('interactive') && term.hasInputTerminal;

    await initializeAudioEngine(globalOpts, term);

    final player = createCliPlayer(
      globalOpts,
      queue: sources,
      crossfade: crossfade,
    );

    final errSub = player.stream.errors.listen((e) {
      term.errWriteln('[player error] ${e.message}');
    });

    final input = TerminalInputController(term);
    var recActive = false;

    try {
      await player.action.setVolume(volume);
      await player.action.setRate(rate);
      await player.action.setPitch(pitch);
      await player.action.setBalance(balance);
      if (mono) await player.action.setMono(true);
      if (preamp != 0.0) await player.action.setPreamp(preamp);
      if (eq != null) await player.action.setEqualizer(eq);
      if (reverb != null) await player.action.setReverb(reverb);
      if (crossfeed != null) await player.action.setCrossfeed(crossfeed);
      if (spatializer) {
        await player.action.setSpatializer(enabled: true, width: spatialWidth);
      }
      await player.action.setLimiter(limiter);
      await player.action.setLoopMode(loopMode);
      if (silenceMode != SilenceSkipMode.disabled) {
        await player.action.setSilenceConfig(
            SilenceSkipConfig(enabled: true, mode: silenceMode));
      }
      await player.action.setReplayGainMode(rgMode);
      await player.action.setVisualizerEnabled(visualizer);
      await player.action.setMetadataEnabled(metadata);

      if (infiniteMix) {
        var cursor = 0;
        player.action.setInfiniteMixProvider((count) async {
          final batch = <AudioSource<String>>[];
          for (var i = 0; i < count; i++) {
            final template = sources[cursor % sources.length];
            cursor++;
            batch.add(template.copyWith(id: null));
          }
          return batch;
        });
        await player.action.setInfiniteMix(
          const InfiniteMixConfig(enabled: true, remainingTracksThreshold: 2),
        );
      }

      if (recordPath != null && recordPath.trim().isNotEmpty) {
        await player.action.startRecording(
          recordPath.trim(),
          format: recordFormat,
        );
        recActive = true;
      }

      await player.action.play(
        position: startIndex,
        shuffled: shuffle,
        seek: startSeek,
      );

      if (interactive) {
        await runLiveHudLoop(
          player: player,
          term: term,
          input: input,
          allowBackToRepl: false,
          exitOnNaturalStop: loopMode == LoopMode.off && !infiniteMix,
          maxDuration: maxDuration,
          title: 'miniaudio_player CLI Playback',
        );
      } else {
        await _runNonInteractivePlaybackWait(
          player: player,
          term: term,
          maxDuration: maxDuration,
          exitOnNaturalStop: loopMode == LoopMode.off && !infiniteMix,
          showVisualizer: visualizer,
        );
      }

      if (recActive) {
        recActive = false;
        final recRes = await player.action.stopRecording();
        term.writeln(
          'Recording saved: ${recRes.path} '
          '(${formatDuration(recRes.duration)}, ${formatBytes(recRes.bytesWritten)})',
        );
      }
    } finally {
      if (recActive) {
        await player.action
            .stopRecording()
            .catchError((_) => const RecordingResult(
                  path: '',
                  duration: Duration.zero,
                  bytesWritten: 0,
                  sampleCount: 0,
                ));
      }
      await input.dispose();
      await errSub.cancel();
      await player.dispose();
    }

    return ExitCode.success.code;
  }

  Future<void> _runNonInteractivePlaybackWait({
    required MiniaudioPlayer<String> player,
    required CliTerminal term,
    required Duration? maxDuration,
    required bool exitOnNaturalStop,
    required bool showVisualizer,
  }) async {
    final done = Completer<void>();
    var seenPlaying = player.state.isPlaying;

    final stateSub = player.stream.playbackState.listen((s) {
      if (s == PlaybackState.playing) {
        seenPlaying = true;
      } else if (exitOnNaturalStop &&
          seenPlaying &&
          s == PlaybackState.stopped) {
        if (!done.isCompleted) done.complete();
      }
    });
    final sigSub = watchTerminationSignals().listen((_) {
      if (!done.isCompleted) done.complete();
    });

    Timer? timeout;
    if (maxDuration != null) {
      timeout = Timer(maxDuration, () {
        if (!done.isCompleted) done.complete();
      });
    }

    void printSummary() {
      for (final line in buildPlayerStatusLines(
        player,
        term,
        headerTitle: 'miniaudio_player Playback',
        includeVisualizer: showVisualizer,
      )) {
        term.writeln(line);
      }
    }

    // Wait briefly so initial AudioInfo/Metadata events settle before first log.
    await Future<void>.delayed(const Duration(milliseconds: 200));
    printSummary();

    final periodic = Timer.periodic(const Duration(seconds: 2), (_) {
      if (!done.isCompleted) {
        term.writeln(
          '  ${formatDuration(player.state.position)} / '
          '${formatDuration(player.state.duration)} '
          '(${player.state.playbackState.name}) '
          '${showVisualizer ? 'rms=${(player.state.visualizer.rms * 100).round()}%' : ''}',
        );
      }
    });

    try {
      await done.future;
    } finally {
      periodic.cancel();
      timeout?.cancel();
      await stateSub.cancel();
      await sigSub.cancel();
    }
  }
}
