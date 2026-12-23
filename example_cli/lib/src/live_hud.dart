import 'dart:async';

import 'package:miniaudio_player/miniaudio_player.dart';

import 'parsers.dart';
import 'terminal.dart';

const List<({String name, Equalizer eq})> eqPresetCycle = [
  (name: 'off', eq: Equalizer.off),
  (name: 'flat', eq: Equalizer.flat),
  (name: 'rock', eq: Equalizer.rock),
  (name: 'pop', eq: Equalizer.pop),
  (name: 'jazz', eq: Equalizer.jazz),
  (name: 'classical', eq: Equalizer.classical),
  (name: 'bassBoost', eq: Equalizer.bassBoost),
];

const List<({String name, Reverb reverb})> reverbPresetCycle = [
  (name: 'off', reverb: Reverb.off),
  (name: 'smallRoom', reverb: Reverb.smallRoom),
  (name: 'studio', reverb: Reverb.studio),
  (name: 'concertHall', reverb: Reverb.concertHall),
  (name: 'cathedral', reverb: Reverb.cathedral),
  (name: 'plate', reverb: Reverb.plate),
  (name: 'ambient', reverb: Reverb.ambient),
];

const List<({String name, Crossfeed crossfeed})> crossfeedPresetCycle = [
  (name: 'off', crossfeed: Crossfeed.off),
  (name: 'moffatBauer', crossfeed: Crossfeed.moffatBauer),
  (name: 'chuMoy', crossfeed: Crossfeed.chuMoy),
];

String describeEqualizer(Equalizer eq) {
  for (final entry in eqPresetCycle) {
    if (eq == entry.eq) return entry.name;
  }
  return eq.enabled
      ? 'custom(${eq.hz31.toStringAsFixed(1)}..${eq.hz16k.toStringAsFixed(1)})'
      : 'off';
}

String describeReverb(Reverb r) {
  for (final entry in reverbPresetCycle) {
    if (r == entry.reverb) return entry.name;
  }
  return r.enabled
      ? 'custom(room=${r.roomSize.toStringAsFixed(2)}, wet=${r.wet.toStringAsFixed(2)})'
      : 'off';
}

String describeCrossfeed(Crossfeed c) {
  for (final entry in crossfeedPresetCycle) {
    if (c == entry.crossfeed) return entry.name;
  }
  return c.enabled
      ? '${c.cutoffHz.round()}Hz/${c.feedDb.toStringAsFixed(1)}dB'
      : 'off';
}

/// Renders a rich status snapshot of [player] for CLI & HUD views.
List<String> buildPlayerStatusLines(
  MiniaudioPlayer<String> player,
  CliTerminal term, {
  String? headerTitle,
  String? notice,
  bool includeVisualizer = true,
  bool includeHotkeys = false,
  bool allowBackToRepl = false,
}) {
  final st = player.state;
  final lines = <String>[];

  if (headerTitle != null) {
    lines.add(term.bold(term.cyan(headerTitle)));
  }

  final cur = st.currentItem;
  final idx = st.currentIndex;
  final trackLabel = cur?.uri ?? cur?.sourceKey ?? '(none)';
  final qLabel = st.queue.isEmpty
      ? 'queue=0'
      : 'track=${idx != null ? idx + 1 : '-'}/${st.queue.length}';
  final stateBadge = switch (st.playbackState) {
    PlaybackState.playing =>
      st.isBuffering ? term.yellow('[BUFFERING]') : term.green('[PLAYING]  '),
    PlaybackState.paused => term.yellow('[PAUSED]   '),
    PlaybackState.stopped => term.dim('[STOPPED]  '),
  };

  final durMs = st.duration?.inMilliseconds ?? 0;
  final bufferedRatio =
      durMs > 0 ? (st.buffer.end.inMilliseconds / durMs).clamp(0.0, 1.0) : 0.0;

  lines.add('$stateBadge ${term.bold(trackLabel)}  ${term.dim('($qLabel)')}');
  lines.add(
    '  ${renderProgressBar(st.position, st.duration, width: 32, bufferedRatio: bufferedRatio)} '
    '${formatDuration(st.position)} / ${formatDuration(st.duration)} '
    '${st.isCrossfading ? term.magenta('[XFADE]') : ''}',
  );

  final info = st.audioInfo;
  if (info != null) {
    final sr = info.rawSampleRate != null
        ? '${info.sampleRate}Hz (raw ${info.rawSampleRate}Hz)'
        : '${info.sampleRate}Hz';
    lines.add(
      '  Audio    : ${info.containerFormat}/${info.codec} $sr ${info.channels}ch '
      '${info.bitrate ~/ 1000}kbps ${info.lossless ? 'Lossless' : 'Lossy'}',
    );
  }

  final md = st.metadata;
  if (md != null && md.isNotEmpty) {
    final icyTitle = md.icy?.streamTitle;
    if (icyTitle != null && icyTitle.isNotEmpty) {
      lines.add(
        '  Radio/ICY: "$icyTitle"'
        '${md.icy?.stationName != null ? ' (${md.icy!.stationName})' : ''}',
      );
    } else if (md.title != null || md.trackArtist != null) {
      lines.add(
        '  Metadata : ${md.trackArtist ?? '?'} - ${md.title ?? '?'}'
        '${md.album != null ? ' [${md.album}]' : ''}',
      );
    }
  }

  lines.add(
    '  Mix      : Vol ${(st.volume * 100).round()}%  Rate ${st.rate.toStringAsFixed(2)}x  '
    'Pitch ${st.pitch.toStringAsFixed(2)}x  Bal ${st.balance.toStringAsFixed(2)}  '
    'Mono=${st.mono ? 'ON' : 'off'}  Preamp=${st.preamp.toStringAsFixed(1)}dB  '
    'Limiter=${st.limiterEnabled ? 'ON' : 'off'}',
  );
  lines.add(
    '  DSP/Queue: EQ=${describeEqualizer(st.equalizer)}  Reverb=${describeReverb(st.reverb)}  '
    'Crossfeed=${describeCrossfeed(st.crossfeed)}  '
    'Spatial=${st.spatializerEnabled ? st.spatializerWidth.toStringAsFixed(2) : 'off'}  '
    'Silence=${st.silenceSkipMode.name}',
  );
  lines.add(
    '  Playlist : Loop=${st.loopMode.name}  Shuffle=${st.isShuffled ? 'ON' : 'off'}  '
    'Xfade=${st.crossfadeConfig.autoDuration.inMilliseconds}ms/'
    '${st.crossfadeConfig.manualDuration.inMilliseconds}ms  '
    'InfMix=${st.infiniteMixEnabled ? 'ON' : 'off'}  '
    'RG=${st.replayGainMode.name}',
  );

  final outDesc =
      st.outputs.map((o) => '${o.deviceId}:${o.source.name}').join(', ');
  final micDesc = st.inputs.isEmpty
      ? 'off'
      : '${st.inputs.map((i) => i.deviceId).join(',')} '
          '(rms=${st.micRmsLevel.toStringAsFixed(1)}dB, duck=${st.isDuckingActive ? 'ACTIVE' : 'idle'})';
  final recDesc = st.isRecording
      ? term.red('REC ${formatDuration(st.recordedDuration)}')
      : 'idle';
  lines.add(
    '  I/O matrix: Out=[$outDesc]  Mic=$micDesc  $recDesc  '
    'SFX=${st.activeVoicesCount} (${formatBytes(st.allocatedRamBytes)})',
  );

  if (includeVisualizer && st.visualizerEnabled) {
    lines.add('');
    lines.addAll(renderSpectrumBlock(st.visualizer, terminal: term));
  }

  if (notice != null && notice.isNotEmpty) {
    lines.add('');
    lines.add(term.yellow('  >> $notice'));
  }

  if (includeHotkeys) {
    lines.add('');
    final backHint = allowBackToRepl ? '[:]REPL ' : '';
    lines.add(
      term.dim(
        'Keys: [Space]Play/Pause [Left/Right]-/+5s [Up/Down]Vol [n/p]Track '
        '[[/]]Rate [{/}]Pitch [e]EQ [r]Reverb [c]Xfeed [l]Loop [s]Shuffle '
        '[v]Viz [m]Mono [d]Mic $backHint[q]Quit',
      ),
    );
  }

  return lines;
}

/// Reason why [runLiveHudLoop] exited.
enum HudExitReason {
  backToRepl,
  quitRequested,
  completedNaturally,
  signal,
  eof,
}

/// Runs a live single-key terminal HUD loop updating from player streams.
Future<HudExitReason> runLiveHudLoop({
  required MiniaudioPlayer<String> player,
  required CliTerminal term,
  required TerminalInputController input,
  bool allowBackToRepl = false,
  bool exitOnNaturalStop = false,
  Duration? maxDuration,
  String? title,
}) async {
  final done = Completer<HudExitReason>();
  void completeWith(HudExitReason reason) {
    if (!done.isCompleted) done.complete(reason);
  }

  var eqIdx = eqPresetCycle.indexWhere((e) => e.eq == player.state.equalizer);
  if (eqIdx < 0) eqIdx = 0;
  var revIdx =
      reverbPresetCycle.indexWhere((e) => e.reverb == player.state.reverb);
  if (revIdx < 0) revIdx = 0;
  var cfIdx = crossfeedPresetCycle
      .indexWhere((e) => e.crossfeed == player.state.crossfeed);
  if (cfIdx < 0) cfIdx = 0;

  String? notice;
  var seenPlaying =
      player.state.isPlaying || player.state.playbackState.isPlaying;
  var mutatingChain = Future<void>.value();

  void scheduleAction(String label, Future<void> Function() fn) {
    mutatingChain = mutatingChain.then((_) async {
      try {
        await fn();
      } catch (e) {
        notice = '$label failed: $e';
      }
    });
  }

  input.ensureListening(onEof: () => completeWith(HudExitReason.eof));
  input.enterRawMode((key) {
    switch (key) {
      case SpecialKeyInput(key: SpecialKey.escape):
        completeWith(
          allowBackToRepl
              ? HudExitReason.backToRepl
              : HudExitReason.quitRequested,
        );
      case SpecialKeyInput(key: SpecialKey.left):
        final t = parseSeekTarget('-5s', player.state.position);
        notice = 'Seek -> ${formatDuration(t)}';
        scheduleAction('seek', () => player.action.seek(t));
      case SpecialKeyInput(key: SpecialKey.right):
        final t = parseSeekTarget('+5s', player.state.position);
        notice = 'Seek -> ${formatDuration(t)}';
        scheduleAction('seek', () => player.action.seek(t));
      case SpecialKeyInput(key: SpecialKey.up):
        final v = (player.state.volume + 0.05).clamp(0.0, 2.0);
        notice = 'Volume -> ${(v * 100).round()}%';
        scheduleAction('volume', () => player.action.setVolume(v));
      case SpecialKeyInput(key: SpecialKey.down):
        final v = (player.state.volume - 0.05).clamp(0.0, 2.0);
        notice = 'Volume -> ${(v * 100).round()}%';
        scheduleAction('volume', () => player.action.setVolume(v));
      case SpecialKeyInput():
        break;
      case CharKeyInput(:final char):
        switch (char) {
          case 'q':
          case 'Q':
          case '\x03': // Ctrl+C raw
            completeWith(HudExitReason.quitRequested);
          case ':':
            if (allowBackToRepl) {
              completeWith(HudExitReason.backToRepl);
            }
          case ' ':
            if (player.state.isPlaying) {
              notice = 'Paused';
              scheduleAction('pause', () => player.action.pause());
            } else {
              notice = 'Playing';
              scheduleAction('play', () => player.action.play());
            }
          case '.':
            final t = parseSeekTarget('+10s', player.state.position);
            notice = 'Seek -> ${formatDuration(t)}';
            scheduleAction('seek', () => player.action.seek(t));
          case ',':
            final t = parseSeekTarget('-10s', player.state.position);
            notice = 'Seek -> ${formatDuration(t)}';
            scheduleAction('seek', () => player.action.seek(t));
          case '+':
          case '=':
            final v = (player.state.volume + 0.05).clamp(0.0, 2.0);
            notice = 'Volume -> ${(v * 100).round()}%';
            scheduleAction('volume', () => player.action.setVolume(v));
          case '-':
          case '_':
            final v = (player.state.volume - 0.05).clamp(0.0, 2.0);
            notice = 'Volume -> ${(v * 100).round()}%';
            scheduleAction('volume', () => player.action.setVolume(v));
          case 'n':
            notice = 'Next track';
            scheduleAction('next', () => player.action.next());
          case 'p':
            notice = 'Previous track';
            scheduleAction('previous', () => player.action.previous());
          case ']':
            final r = (player.state.rate + 0.05).clamp(0.25, 3.0);
            notice = 'Rate -> ${r.toStringAsFixed(2)}x';
            scheduleAction('rate', () => player.action.setRate(r));
          case '[':
            final r = (player.state.rate - 0.05).clamp(0.25, 3.0);
            notice = 'Rate -> ${r.toStringAsFixed(2)}x';
            scheduleAction('rate', () => player.action.setRate(r));
          case '}':
            final pt = (player.state.pitch + 0.05).clamp(0.25, 3.0);
            notice = 'Pitch -> ${pt.toStringAsFixed(2)}x';
            scheduleAction('pitch', () => player.action.setPitch(pt));
          case '{':
            final pt = (player.state.pitch - 0.05).clamp(0.25, 3.0);
            notice = 'Pitch -> ${pt.toStringAsFixed(2)}x';
            scheduleAction('pitch', () => player.action.setPitch(pt));
          case 'l':
            final modes = LoopMode.values;
            final nextMode =
                modes[(player.state.loopMode.index + 1) % modes.length];
            notice = 'LoopMode -> ${nextMode.name}';
            scheduleAction('loop', () => player.action.setLoopMode(nextMode));
          case 's':
            final nextShuf = !player.state.isShuffled;
            notice = 'Shuffle -> ${nextShuf ? 'ON' : 'off'}';
            scheduleAction('shuffle', () => player.action.setShuffle(nextShuf));
          case 'm':
            final nextMono = !player.state.mono;
            notice = 'Mono -> ${nextMono ? 'ON' : 'off'}';
            scheduleAction('mono', () => player.action.setMono(nextMono));
          case 'v':
            final nextViz = !player.state.visualizerEnabled;
            notice = 'Visualizer -> ${nextViz ? 'ON' : 'off'}';
            scheduleAction('visualizer',
                () => player.action.setVisualizerEnabled(nextViz));
          case 'e':
            eqIdx = (eqIdx + 1) % eqPresetCycle.length;
            final preset = eqPresetCycle[eqIdx];
            notice = 'EQ -> ${preset.name}';
            scheduleAction('eq', () => player.action.setEqualizer(preset.eq));
          case 'r':
            revIdx = (revIdx + 1) % reverbPresetCycle.length;
            final preset = reverbPresetCycle[revIdx];
            notice = 'Reverb -> ${preset.name}';
            scheduleAction(
                'reverb', () => player.action.setReverb(preset.reverb));
          case 'c':
            cfIdx = (cfIdx + 1) % crossfeedPresetCycle.length;
            final preset = crossfeedPresetCycle[cfIdx];
            notice = 'Crossfeed -> ${preset.name}';
            scheduleAction('crossfeed',
                () => player.action.setCrossfeed(preset.crossfeed));
          case 'd':
            final hasMic = player.state.inputs.isNotEmpty;
            if (hasMic) {
              notice = 'Mic -> OFF';
              scheduleAction(
                  'mic off', () => player.action.setInputs(const {}));
            } else {
              notice = 'Mic -> ON (AUTO + ducking)';
              scheduleAction(
                'mic on',
                () => player.action.setInputs({
                  const AudioInput(
                    deviceId: 'AUTO',
                    config:
                        AudioInputConfig(ducking: DuckingConfig(enabled: true)),
                  ),
                }),
              );
            }
        }
    }
  });

  final stateSub = player.stream.playbackState.listen((s) {
    if (s == PlaybackState.playing) {
      seenPlaying = true;
    } else if (exitOnNaturalStop &&
        seenPlaying &&
        s == PlaybackState.stopped &&
        !player.state.isPlaying) {
      completeWith(HudExitReason.completedNaturally);
    }
  });

  final sigSub = watchTerminationSignals().listen((_) {
    completeWith(HudExitReason.signal);
  });

  Timer? durationTimer;
  if (maxDuration != null) {
    durationTimer = Timer(maxDuration, () {
      completeWith(HudExitReason.completedNaturally);
    });
  }

  var firstDraw = true;
  void renderFrame() {
    if (done.isCompleted) return;
    if (term.useAnsi && term.hasOutputTerminal) {
      term.clearScreen(full: firstDraw);
      firstDraw = false;
    }
    final lines = buildPlayerStatusLines(
      player,
      term,
      headerTitle: title ?? 'miniaudio_player CLI Studio',
      notice: notice,
      includeVisualizer: true,
      includeHotkeys: term.hasInputTerminal,
      allowBackToRepl: allowBackToRepl,
    );
    for (final line in lines) {
      term.writeln(line);
    }
    if (!term.useAnsi || !term.hasOutputTerminal) {
      term.writeln('---');
    }
  }

  term.hideCursor();
  renderFrame();
  final refreshMs = (term.useAnsi && term.hasOutputTerminal) ? 100 : 1000;
  final renderTimer = Timer.periodic(
    Duration(milliseconds: refreshMs),
    (_) => renderFrame(),
  );

  try {
    return await done.future;
  } finally {
    renderTimer.cancel();
    durationTimer?.cancel();
    await stateSub.cancel();
    await sigSub.cancel();
    input.exitRawMode();
    term.showCursor();
    await mutatingChain.catchError((_) {});
  }
}
