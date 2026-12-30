import 'dart:async';
import 'dart:convert';
import 'dart:js_interop';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:miniaudio_player/src/loader/recording_result_helper.dart';

@JS('__onBenchPhase')
external JSPromise<JSAny?> _jsOnBenchPhase(JSString name, JSString details);

@JS('__onBenchDone')
external void _jsOnBenchDone(JSString summary);

@JS('__benchLog')
external void _jsBenchLog(JSString msg);

@JS('__fetchBytes')
external JSPromise<JSUint8Array> _jsFetchBytes(JSString url);

@JS('__fetchText')
external JSPromise<JSString> _jsFetchText(JSString url);

@JS('__trimIdleWorkers')
external JSPromise<JSAny?> _jsTrimIdleWorkers(JSNumber maxKeep);

void _log(String msg) {
  _jsBenchLog(msg.toJS);
}

Future<void> _mark(String name, [String details = '']) async {
  _log('[WEB_BENCH] PHASE $name $details');
  await _jsOnBenchPhase(name.toJS, details.toJS).toDart;
}

Future<Uint8List> _fetchBytes(String url) async {
  final jsArr = await _jsFetchBytes(url.toJS).toDart;
  return jsArr.toDart;
}

Future<String> _fetchText(String url) async {
  final jsStr = await _jsFetchText(url.toJS).toDart;
  return jsStr.toDart;
}

void _check(bool condition, String message) {
  if (!condition) {
    throw StateError('Assertion failed: $message');
  }
}

Future<bool> _waitUntil(
  bool Function() cond, {
  Duration timeout = const Duration(milliseconds: 4000),
  Duration step = const Duration(milliseconds: 25),
}) async {
  final sw = Stopwatch()..start();
  while (sw.elapsed < timeout) {
    if (cond()) return true;
    await Future<void>.delayed(step);
  }
  return cond();
}

String _buildSineWavDataUri({double durationSec = 2.5}) {
  const sampleRate = 44100;
  const channels = 2;
  const bitsPerSample = 16;
  final totalFrames = (sampleRate * durationSec).round();
  final dataBytes = totalFrames * channels * (bitsPerSample ~/ 8);
  final bytes = Uint8List(44 + dataBytes);
  final bd = ByteData.view(bytes.buffer);
  bytes.setRange(0, 4, ascii.encode('RIFF'));
  bd.setUint32(4, 36 + dataBytes, Endian.little);
  bytes.setRange(8, 12, ascii.encode('WAVE'));
  bytes.setRange(12, 16, ascii.encode('fmt '));
  bd.setUint32(16, 16, Endian.little);
  bd.setUint16(20, 1, Endian.little);
  bd.setUint16(22, channels, Endian.little);
  bd.setUint32(24, sampleRate, Endian.little);
  bd.setUint32(28, sampleRate * channels * (bitsPerSample ~/ 8), Endian.little);
  bd.setUint16(32, channels * (bitsPerSample ~/ 8), Endian.little);
  bd.setUint16(34, bitsPerSample, Endian.little);
  bytes.setRange(36, 40, ascii.encode('data'));
  bd.setUint32(40, dataBytes, Endian.little);
  var offset = 44;
  for (var i = 0; i < totalFrames; i++) {
    final t = i / sampleRate;
    final l = (math.sin(2 * math.pi * 440.0 * t) * 0.25 * 32767).round();
    final r = (math.sin(2 * math.pi * 554.37 * t) * 0.25 * 32767).round();
    bd.setInt16(offset, l, Endian.little);
    bd.setInt16(offset + 2, r, Endian.little);
    offset += 4;
  }
  return 'data:audio/wav;base64,${base64Encode(bytes)}';
}

double _pearsonCorrelation(List<double> a, List<double> b) {
  final n = a.length;
  if (n == 0 || n != b.length) return 0.0;
  var meanA = 0.0;
  var meanB = 0.0;
  for (var i = 0; i < n; i++) {
    meanA += a[i];
    meanB += b[i];
  }
  meanA /= n;
  meanB /= n;
  var cov = 0.0;
  var varA = 0.0;
  var varB = 0.0;
  for (var i = 0; i < n; i++) {
    final da = a[i] - meanA;
    final db = b[i] - meanB;
    cov += da * db;
    varA += da * da;
    varB += db * db;
  }
  final denom = math.sqrt(varA * varB);
  return denom > 1e-12 ? cov / denom : 0.0;
}

Future<void> main() async {
  final swTotal = Stopwatch()..start();
  try {
    await _mark('00_before_init');

    // Phase 1: Startup & single idle/active player memory footprint
    final swInit = Stopwatch()..start();
    await MiniaudioPlayer.ensureInitialized();
    await _mark(
        '01a_after_ensureInitialized', 'ms=${swInit.elapsedMilliseconds}');

    final origin = Uri.base.origin;
    final allFormatUrls = <String>[
      '$origin/music/01_Apex_Momentum.mp3',
      '$origin/music/02_Bailando_con_tu_recuerdo.opus',
      '$origin/music/03_Before_The_Dawn_cbr_noxing.mp3',
      '$origin/music/04_Belaya_Tishina.flac',
      '$origin/music/05_Burning_in_the_Electric_Light.ogg',
      '$origin/music/06_Calculated_Motion_aac.m4a',
      '$origin/music/07_Fevered_Strings_alac.m4a',
      '$origin/music/08_Firelight_Promise_24bit_mono.wav',
      '$origin/music/09_Flesh_and_Chrome.wv',
      '$origin/music/10_La_cicatriz_del_andén.aac',
      '$origin/music/11_Mar_de_cristal.mka',
      '$origin/music/12_Mi_más_bonita_coincidencia_24bit_stereo.wav',
      '$origin/music/13_Overture_for_the_Floor.webm',
      '$origin/music/14_Painting_the_Sky.mkv',
      '$origin/music/15_Resting_At_Your_Feet.mp2',
      '$origin/music/16_Ribbons_on_Anchors.oga',
      '$origin/music/17_Running_To_Meet_The_Sun.wav',
      '$origin/music/18_Running_With_Daylight.aif',
      '$origin/music/19_Spin_Me_In_The_Dark.rf64',
      '$origin/music/20_Swallowing_This_Glitter_Pill.w64',
      '$origin/music/21_The_Great_Equalizer.bwf',
      '$origin/music/22_The_Midnight_Pursuit.rifx',
      '$origin/music/23_Tracing_Lines.aifc',
      '$origin/music/24_Tracks_Into_The_Dawn.aiff',
      '$origin/music/25_Velocity_of_One.ape',
      '$origin/music/27_¡Yo_me_opongo_.caf',
      '$origin/music/hls/28_Разводят_мосты.m3u8',
      '$origin/music/29_駆け抜けて、この空を.dsf',
      '$origin/music/30_Where_the_Torrent_Ceases.dff',
      _buildSineWavDataUri(durationSec: 2.5),
      '$origin/no-range/01_Apex_Momentum.mp3',
      '$origin/no-range/04_Belaya_Tishina.flac',
    ];
    final codecUrls = <String>[
      allFormatUrls[0],
      allFormatUrls[1],
      allFormatUrls[3],
      allFormatUrls[4],
      allFormatUrls[5],
      allFormatUrls[6],
      allFormatUrls[7],
      allFormatUrls[8],
      allFormatUrls[12],
      allFormatUrls[24],
    ];
    final mp3Url = codecUrls[0];
    final opusUrl = codecUrls[1];
    final oggUrl = codecUrls[3];
    final webmUrl = codecUrls[8];

    final startupPlayer = MiniaudioPlayer<String>();
    await Future<void>.delayed(const Duration(milliseconds: 200));
    await _mark('01b_after_new_player');

    await startupPlayer.action.setQueue([
      AudioSource<String>(mp3Url, data: 'startup_mp3'),
      AudioSource<String>(codecUrls[2], data: 'startup_flac'),
    ]);
    await Future<void>.delayed(const Duration(milliseconds: 200));
    await _mark('01c_after_setQueue');

    await startupPlayer.action.play();
    await Future<void>.delayed(const Duration(milliseconds: 550));
    await _mark(
      '01d_after_play',
      'posMs=${startupPlayer.state.position.inMilliseconds}',
    );
    await startupPlayer.dispose();
    await Future<void>.delayed(const Duration(milliseconds: 250));
    await _mark('01e_after_startup_dispose');

    // Phase 2: All 29 catalog formats + data URI + non-Range endpoints with full DSP & mid-track seeks
    final swP2 = Stopwatch()..start();
    final player = MiniaudioPlayer<String>(
      config: const PlayerConfig(
        crossfade: CrossfadeConfig(
          autoDuration: Duration(milliseconds: 350),
          manualDuration: Duration(milliseconds: 120),
        ),
      ),
    );
    await player.action.setVisualizerEnabled(true);
    await player.action.setMetadataEnabled(true);
    await player.action.setEqualizer(Equalizer.rock);
    await player.action.setReverb(Reverb.studio);
    await player.action.setCrossfeed(Crossfeed.moffatBauer);
    await player.action.setSpatializer(enabled: true, width: 1.35);
    await player.action.setSpatialPanner(
      SpatialPanner.clamped(enabled: true, x: 0.66, y: 0.0, orbit: true),
    );
    await player.action.setRate(1.1);
    await player.action.setPitch(0.96);

    final recordedErrors = <MiniaudioPlayerException>[];
    final errSub = player.stream.errors.listen(recordedErrors.add);

    await player.action.setQueue([
      for (var i = 0; i < allFormatUrls.length; i++)
        AudioSource<String>(allFormatUrls[i], data: 'fmt_$i'),
    ]);
    var maxOpenMs = 0;
    for (var i = 0; i < allFormatUrls.length; i++) {
      final label = allFormatUrls[i].startsWith('data:')
          ? 'data_wav_uri'
          : allFormatUrls[i].split('/').last;
      _log('[WEB_BENCH] FMT #$i/$label START');
      final tOpen = Stopwatch()..start();
      try {
        await player.action.play(position: i);
      } catch (e) {
        throw StateError('Format #$i ($label) play() threw: $e');
      }
      final ready = await _waitUntil(
        () =>
            player.state.currentIndex == i &&
            player.state.isPlaying &&
            !player.state.isBuffering &&
            player.state.audioInfo != null &&
            player.state.audioInfo!.sampleRate > 0 &&
            player.state.position > Duration.zero,
        timeout: const Duration(milliseconds: 4000),
      );
      final openMs = tOpen.elapsedMilliseconds;
      if (openMs > maxOpenMs) maxOpenMs = openMs;
      _check(
        ready,
        'Format #$i ($label) failed to become ready within 4000ms (openMs=$openMs, idx=${player.state.currentIndex}, state=${player.state.playbackState}, buf=${player.state.isBuffering}, pos=${player.state.position.inMilliseconds}ms, sr=${player.state.audioInfo?.sampleRate})',
      );
      final posBeforeWait = player.state.position;
      final progressed = await _waitUntil(
        () => player.state.position > posBeforeWait,
        timeout: const Duration(milliseconds: 1200),
      );
      _check(
        progressed,
        'Format #$i ($label) did not advance playback position (stuck at ${posBeforeWait.inMilliseconds}ms)',
      );

      final durMs = player.state.duration?.inMilliseconds ?? 0;
      if (durMs > 10000) {
        await player.action.seek(const Duration(seconds: 5));
        final sought = await _waitUntil(
          () =>
              player.state.position >= const Duration(seconds: 4) &&
              !player.state.isBuffering,
          timeout: const Duration(milliseconds: 4000),
        );
        _check(
          sought,
          'Format #$i ($label) seek(5s) failed (pos=${player.state.position.inMilliseconds}ms, buf=${player.state.isBuffering})',
        );
      } else if (durMs > 1800) {
        await player.action.seek(const Duration(milliseconds: 700));
        final sought = await _waitUntil(
          () =>
              player.state.position >= const Duration(milliseconds: 450) &&
              !player.state.isBuffering,
          timeout: const Duration(milliseconds: 4000),
        );
        _check(
          sought,
          'Format #$i ($label) seek(700ms) failed (pos=${player.state.position.inMilliseconds}ms, buf=${player.state.isBuffering})',
        );
      }
    }
    _check(
      recordedErrors.isEmpty,
      'Unexpected errors during 29+ format sweep: $recordedErrors',
    );
    await _mark(
      '02_all_28_formats_dsp',
      'formats=${allFormatUrls.length} maxOpenMs=$maxOpenMs ms=${swP2.elapsedMilliseconds}',
    );

    // Phase 3: HTTP streaming & rapid track switches / seeks / queue swaps
    final swP3 = Stopwatch()..start();
    for (var i = 0; i < 12; i++) {
      final idx = (i * 3) % codecUrls.length;
      await player.action.play(position: idx);
      await Future<void>.delayed(const Duration(milliseconds: 110));
      if (i.isEven) {
        await player.action.seek(Duration(seconds: 6 + (i % 4) * 5));
        await Future<void>.delayed(const Duration(milliseconds: 90));
      }
    }
    await player.action.setQueue([
      AudioSource<String>(mp3Url, data: 'swap_mp3'),
      AudioSource<String>(oggUrl, data: 'swap_ogg'),
    ]);
    await player.action.play(position: 0);
    await Future<void>.delayed(const Duration(milliseconds: 300));
    await _mark(
      '03_http_rapid_switches',
      'ms=${swP3.elapsedMilliseconds} posMs=${player.state.position.inMilliseconds}',
    );

    // Phase 3b: Error-track & 30s tarpit rapid-switch torture tests (no 40s hangs, no revert to initial track)
    final swP3b = Stopwatch()..start();
    final tortureQueue = <AudioSource<String>>[
      AudioSource<String>('$origin/music/01_Apex_Momentum.mp3',
          data: 't0_track1'),
      AudioSource<String>('$origin/error-404.mp3', data: 't1_err404'),
      AudioSource<String>('$origin/music/02_Bailando_con_tu_recuerdo.opus',
          data: 't2_track2'),
      AudioSource<String>('$origin/music/04_Belaya_Tishina.flac',
          data: 't3_track3'),
      AudioSource<String>('$origin/music/05_Burning_in_the_Electric_Light.ogg',
          data: 't4_track4'),
      AudioSource<String>('$origin/music/06_Calculated_Motion_aac.m4a',
          data: 't5_track5'),
      AudioSource<String>('$origin/error-500.mp3', data: 't6_err500'),
      AudioSource<String>('$origin/music/07_Fevered_Strings_alac.m4a',
          data: 't7_track7'),
      AudioSource<String>('$origin/error-corrupt.mp3', data: 't8_errcorrupt'),
      AudioSource<String>('$origin/error-tarpit-hdr.mp3',
          data: 't9_tarpit_hdr'),
      AudioSource<String>('$origin/error-tarpit-body.mp3',
          data: 't10_tarpit_body'),
      AudioSource<String>('$origin/music/hls/26_Where_Miracles_Start_aes.m3u8',
          data: 't11_aes_hls'),
    ];
    await player.action.setQueue(tortureQueue);

    var maxTortureSettleMs = 0;
    for (final manualMs in [100, 0]) {
      await player.action.setCrossfade(
        CrossfadeConfig(
          autoDuration: Duration.zero,
          manualDuration: Duration(milliseconds: manualMs),
        ),
      );
      await player.action.play(position: 0);
      _check(
        await _waitUntil(
          () =>
              player.state.currentIndex == 0 &&
              player.state.isPlaying &&
              player.state.position > Duration.zero,
        ),
        'Failed starting track 1 for xfade=$manualMs rapid torture',
      );
      final swSettle = Stopwatch()..start();
      for (final nextIdx in [1, 2, 3, 5, 7]) {
        unawaited(player.action.play(position: nextIdx).catchError((_) {}));
        await Future<void>.delayed(const Duration(milliseconds: 18));
      }
      final settled = await _waitUntil(
        () =>
            player.state.currentIndex == 7 &&
            player.state.isPlaying &&
            !player.state.isBuffering &&
            player.state.position > Duration.zero,
        timeout: const Duration(milliseconds: 2500),
      );
      final settleMs = swSettle.elapsedMilliseconds;
      if (settleMs > maxTortureSettleMs) maxTortureSettleMs = settleMs;
      _check(
        settled,
        '1->err->2->3->5->7 (xfade=${manualMs}ms) failed to settle on 7 within 2500ms (got idx=${player.state.currentIndex}, state=${player.state.playbackState}, buf=${player.state.isBuffering}, ms=$settleMs)',
      );
      // Wait 450ms to prove it never reverts back to track 1!
      final pStart = player.state.position;
      await Future<void>.delayed(const Duration(milliseconds: 450));
      _check(
        player.state.currentIndex == 7 &&
            player.state.currentItem?.data == 't7_track7' &&
            player.state.isPlaying &&
            !player.state.isBuffering &&
            player.state.position > pStart,
        'Track 7 reverted or stalled after 450ms hold (idx=${player.state.currentIndex}, data=${player.state.currentItem?.data}, pos=${player.state.position.inMilliseconds}ms vs $pStart)',
      );
    }

    // Mid-tarpit preemption for both header tarpit and body tarpit (would hang 30s if not aborted)
    await player.action.setCrossfade(
      const CrossfadeConfig(
        autoDuration: Duration.zero,
        manualDuration: Duration(milliseconds: 100),
      ),
    );
    for (final tarpitIdx in [9, 10]) {
      await player.action.play(position: 0);
      _check(
        await _waitUntil(
          () =>
              player.state.currentIndex == 0 &&
              player.state.isPlaying &&
              player.state.position > Duration.zero,
        ),
        'Failed starting track 1 before tarpitIdx=$tarpitIdx',
      );
      unawaited(player.action.play(position: tarpitIdx).catchError((_) {}));
      await Future<void>.delayed(const Duration(milliseconds: 300));
      final swPreempt = Stopwatch()..start();
      for (final nextIdx in [2, 3, 5, 7]) {
        unawaited(player.action.play(position: nextIdx).catchError((_) {}));
        await Future<void>.delayed(const Duration(milliseconds: 20));
      }
      final preempted = await _waitUntil(
        () =>
            player.state.currentIndex == 7 &&
            player.state.isPlaying &&
            !player.state.isBuffering &&
            player.state.position > Duration.zero,
        timeout: const Duration(milliseconds: 2500),
      );
      final preemptMs = swPreempt.elapsedMilliseconds;
      if (preemptMs > maxTortureSettleMs) maxTortureSettleMs = preemptMs;
      _check(
        preempted,
        'Mid-tarpit preemption failed for idx=$tarpitIdx within 2500ms (got idx=${player.state.currentIndex}, ms=$preemptMs)',
      );
      await Future<void>.delayed(const Duration(milliseconds: 350));
      _check(
        player.state.currentIndex == 7 &&
            player.state.isPlaying &&
            !player.state.isBuffering,
        'Post-tarpit playback drifted off index 7 (got ${player.state.currentIndex})',
      );
    }

    // 1 -> err_500 -> 2, 1 -> err_corrupt -> 2, and 1 -> aes_hls -> 2
    for (final errIdx in [6, 8, 11]) {
      await player.action.play(position: 0);
      await _waitUntil(
          () => player.state.currentIndex == 0 && player.state.isPlaying);
      unawaited(player.action.play(position: errIdx).catchError((_) {}));
      await Future<void>.delayed(const Duration(milliseconds: 30));
      await player.action.play(position: 2);
      final ok = await _waitUntil(
        () =>
            player.state.currentIndex == 2 &&
            player.state.isPlaying &&
            !player.state.isBuffering,
        timeout: const Duration(milliseconds: 2500),
      );
      _check(ok, '1->err($errIdx)->2 failed to land on index 2');
    }

    // Stay on error from Playing -> throws, emits stream.errors, !isBuffering, reconciles to Track 1
    await player.action.play(position: 0);
    _check(
      await _waitUntil(
        () =>
            player.state.currentIndex == 0 &&
            player.state.isPlaying &&
            player.state.position > Duration.zero,
      ),
      'Failed starting track 1 before stay-on-error Playing check',
    );
    recordedErrors.clear();
    var threwPlayingErr = false;
    try {
      await player.action.play(position: 1);
    } catch (_) {
      threwPlayingErr = true;
    }
    _check(threwPlayingErr,
        'Staying on error-404 from Playing must reject play()');
    _check(
      await _waitUntil(
        () =>
            recordedErrors.isNotEmpty &&
            !player.state.isBuffering &&
            player.state.currentIndex == 0 &&
            player.state.isPlaying,
        timeout: const Duration(milliseconds: 1000),
      ),
      'Failed reconciling to Playing Track 1 after staying on error-404 (errs=${recordedErrors.length}, idx=${player.state.currentIndex}, buf=${player.state.isBuffering})',
    );

    // Stay on error from Stopped -> throws, emits stream.errors, !isBuffering, Stopped
    await player.action.stop();
    _check(
      await _waitUntil(
          () => player.state.playbackState == PlaybackState.stopped),
      'Failed stopping player before Stopped error check',
    );
    recordedErrors.clear();
    var threwStoppedErr = false;
    try {
      await player.action.play(position: 8);
    } catch (_) {
      threwStoppedErr = true;
    }
    _check(threwStoppedErr,
        'Staying on error-corrupt from Stopped must reject play()');
    _check(
      await _waitUntil(
        () =>
            recordedErrors.isNotEmpty &&
            !player.state.isBuffering &&
            player.state.playbackState == PlaybackState.stopped,
        timeout: const Duration(milliseconds: 1000),
      ),
      'Failed settling to Stopped & !isBuffering after Stopped error (errs=${recordedErrors.length}, st=${player.state.playbackState}, buf=${player.state.isBuffering})',
    );

    // Stay on AES-128 encrypted HLS from Stopped -> rejects cleanly without crash or linger buffering
    recordedErrors.clear();
    var threwAesHls = false;
    try {
      await player.action.play(position: 11);
    } catch (_) {
      threwAesHls = true;
    }
    _check(threwAesHls,
        'Staying on AES-128 encrypted HLS must reject play() cleanly');
    _check(
      await _waitUntil(
        () =>
            recordedErrors.isNotEmpty &&
            !player.state.isBuffering &&
            player.state.playbackState == PlaybackState.stopped,
        timeout: const Duration(milliseconds: 1000),
      ),
      'Failed settling to Stopped after AES-128 HLS rejection',
    );

    // Concurrent analyzeAudio + rapid error switching
    final concAnalyzeFuture = MiniaudioPlayer.analyzeAudio(
      AudioSource<void>('$origin/music/04_Belaya_Tishina.flac'),
      replayGain: true,
      waveform: true,
      metadata: true,
      chromaprint: true,
      waveformPoints: 100,
    );
    await player.action.play(position: 0);
    for (final nextIdx in [1, 2, 3, 5, 7]) {
      unawaited(player.action.play(position: nextIdx).catchError((_) {}));
      await Future<void>.delayed(const Duration(milliseconds: 20));
    }
    final concAnalyzeRes = await concAnalyzeFuture;
    _check(
      (concAnalyzeRes.waveform?.length ?? 0) == 100 &&
          (concAnalyzeRes.replayGain?.lufs.isFinite ?? false),
      'Concurrent analyzeAudio failed during rapid error switching',
    );
    _check(
      await _waitUntil(
        () =>
            player.state.currentIndex == 7 &&
            player.state.isPlaying &&
            !player.state.isBuffering,
        timeout: const Duration(milliseconds: 3000),
      ),
      'Player failed to settle on 7 during concurrent analyzeAudio',
    );
    await _mark(
      '03b_error_torture_switches',
      'ms=${swP3b.elapsedMilliseconds} maxSettleMs=$maxTortureSettleMs',
    );
    await errSub.cancel();
    await player.action.setCrossfade(
      const CrossfadeConfig(
        autoDuration: Duration(milliseconds: 350),
        manualDuration: Duration(milliseconds: 120),
      ),
    );

    // Phase 4: SFX load/play/unload stress x 6 cycles
    final swP4 = Stopwatch()..start();
    final opusBytes = await _fetchBytes(opusUrl);
    for (var r = 0; r < 6; r++) {
      await player.action.setEffects([
        AudioEffect(
          id: 'sfx_opus_$r',
          source: AudioSource<void>(Uint8List.fromList(opusBytes)),
        ),
        AudioEffect(
          id: 'sfx_webm_$r',
          source: AudioSource<void>(webmUrl),
        ),
      ]);
      for (var v = 0; v < 4; v++) {
        await player.action.playEffect(
          'sfx_opus_$r',
          config: const EffectConfig(volume: 0.25),
        );
      }
      await Future<void>.delayed(const Duration(milliseconds: 120));
      if (r == 1) {
        await _mark(
          '04a_sfx_cycle_2',
          'ramKB=${player.state.allocatedRamBytes ~/ 1024}',
        );
      }
      await player.action.stopAllEffects(fadeOut: Duration.zero);
      await Future<void>.delayed(const Duration(milliseconds: 120));
    }
    await player.action.setEffects(const []);
    await Future<void>.delayed(const Duration(milliseconds: 250));
    _check(
      player.state.allocatedRamBytes == 0,
      'Expected allocatedRamBytes == 0 after clearing SFX, got ${player.state.allocatedRamBytes}',
    );
    await _mark(
      '04b_sfx_cycle_6_cleared',
      'ms=${swP4.elapsedMilliseconds} ramKB=${player.state.allocatedRamBytes ~/ 1024}',
    );

    // Phase 5: Audio taps (push & pull) + real-time DSP throughput
    final swP5 = Stopwatch()..start();
    await player.action.setQueue([AudioSource<String>(mp3Url, data: 'taps')]);
    await player.action.play();
    var pushChunks = 0;
    var pushBytes = 0;
    var pullFrames = 0;
    final tapSub = player
        .watchAudioBus(
            source: AudioOutputSource.all, format: AudioTapFormat.float32)
        .listen((batch) {
      pushChunks++;
      pushBytes += batch.bytes.length;
    });
    final pullTap = await player.openAudioTapBuffer(
      source: AudioOutputSource.musicMix,
      format: AudioTapFormat.pcm16,
      capacityFrames: 2048,
    );
    for (var t = 0; t < 10; t++) {
      await Future<void>.delayed(const Duration(milliseconds: 60));
      pullFrames += pullTap.poll();
    }
    pullTap.close();
    await tapSub.cancel();
    _check(
        pushChunks > 0 && pushBytes > 0, 'Push tap received no audio batches');
    _check(pullFrames > 0, 'Pull tap polled zero frames');
    await _mark(
      '05_taps_perf',
      'ms=${swP5.elapsedMilliseconds} pushChunks=$pushChunks pushBytes=$pushBytes pullFrames=$pullFrames',
    );

    // Phase 6: Offline analyzeAudio accuracy parity vs native Rust ground truth across 16 formats
    final swP6 = Stopwatch()..start();
    final groundTruthRaw = await _fetchText('$origin/ground-truth.json');
    final groundTruth =
        (jsonDecode(groundTruthRaw) as Map).cast<String, dynamic>();
    var minPearson = 1.0;
    var maxMae = 0.0;
    var maxLufsDiff = 0.0;
    for (final entry in groundTruth.entries) {
      final rel = entry.key;
      final gt = (entry.value as Map).cast<String, dynamic>();
      final gtDurMs = (gt['durationMs'] as num).toInt();
      final gtSr = (gt['sampleRate'] as num).toInt();
      final gtCh = (gt['channels'] as num).toInt();
      final gtLufs = (gt['lufs'] as num).toDouble();
      final gtPeak = (gt['peak'] as num).toDouble();
      final gtWave =
          (gt['waveform'] as List).map((e) => (e as num).toDouble()).toList();

      final info = await MiniaudioPlayer.analyzeAudio(
        AudioSource<void>('$origin/music/$rel'),
        replayGain: true,
        waveform: true,
        metadata: true,
        chromaprint: true,
        waveformPoints: 100,
      );
      _check(
        info.audioInfo.sampleRate == gtSr && info.audioInfo.channels == gtCh,
        'analyzeAudio parity AudioInfo mismatch for $rel: got ${info.audioInfo.sampleRate}Hz/${info.audioInfo.channels}ch vs ${gtSr}Hz/${gtCh}ch',
      );
      final webDurMs = info.audioInfo.duration?.inMilliseconds ?? 0;
      if (gtDurMs > 0) {
        _check(
          (webDurMs - gtDurMs).abs() <= 250,
          'analyzeAudio duration mismatch for $rel: got ${webDurMs}ms vs ${gtDurMs}ms',
        );
      }
      final rg = info.replayGain;
      _check(
        rg != null && rg.lufs.isFinite && rg.peak.isFinite,
        'analyzeAudio ReplayGain null/non-finite for $rel',
      );
      final lufsDiff = (rg!.lufs - gtLufs).abs();
      if (lufsDiff > maxLufsDiff) maxLufsDiff = lufsDiff;
      _check(
        lufsDiff <= 0.25,
        'analyzeAudio LUFS mismatch for $rel: web=${rg.lufs.toStringAsFixed(3)} vs native=${gtLufs.toStringAsFixed(3)} (diff=${lufsDiff.toStringAsFixed(3)})',
      );
      _check(
        (rg.peak - gtPeak).abs() <= 0.03,
        'analyzeAudio peak mismatch for $rel: web=${rg.peak.toStringAsFixed(4)} vs native=${gtPeak.toStringAsFixed(4)}',
      );
      final wf = info.waveform?.points;
      _check(wf != null && wf.length == 100,
          'analyzeAudio waveform length != 100 for $rel');
      final pearson = _pearsonCorrelation(wf!, gtWave);
      if (pearson < minPearson) minPearson = pearson;
      var sumAbs = 0.0;
      var maxDiff = 0.0;
      var tailSumWeb = 0.0;
      var tailSumGt = 0.0;
      for (var k = 0; k < 100; k++) {
        final d = (wf[k] - gtWave[k]).abs();
        sumAbs += d;
        if (d > maxDiff) maxDiff = d;
        if (k >= 90) {
          tailSumWeb += wf[k];
          tailSumGt += gtWave[k];
        }
      }
      final mae = sumAbs / 100.0;
      if (mae > maxMae) maxMae = mae;
      _check(
        pearson >= 0.98 && mae <= 0.03 && maxDiff <= 0.10,
        'Waveform parity failed for $rel: r=${pearson.toStringAsFixed(5)} mae=${mae.toStringAsFixed(5)} max=${maxDiff.toStringAsFixed(5)}',
      );
      if (tailSumGt > 0.5) {
        _check(
          tailSumWeb > tailSumGt * 0.5,
          'Waveform tail truncated for $rel: webTail=${tailSumWeb.toStringAsFixed(3)} vs gtTail=${tailSumGt.toStringAsFixed(3)}',
        );
      }
      _check(
        info.chromaprint != null && info.chromaprint!.fingerprint.isNotEmpty,
        'Chromaprint missing for $rel',
      );
    }
    await _mark(
      '06_analyzeAudio_parity',
      'count=${groundTruth.length} minR=${minPearson.toStringAsFixed(5)} maxMae=${maxMae.toStringAsFixed(5)} maxLufsDiff=${maxLufsDiff.toStringAsFixed(3)} ms=${swP6.elapsedMilliseconds}',
    );

    // Phase 7: OPFS recording, direct saveTo multi-chunk streaming, and cleanup
    final swP7 = Stopwatch()..start();
    final recBuf = MemoryRecordingBuffer();
    await player.action.startRecordingToBuffer(
      recBuf,
      source: AudioOutputSource.all,
      format: AudioFileFormat.wav,
    );
    await Future<void>.delayed(const Duration(milliseconds: 350));
    final memRes = await player.action.stopRecording();
    recBuf.close();
    _check(
      memRes.bytesWritten > 44,
      'Memory recording produced insufficient bytes: ${memRes.bytesWritten}',
    );

    final savedPath = await memRes.saveTo('saved_bench.wav');
    _check(savedPath.isNotEmpty, 'saveTo returned empty OPFS path');

    await player.action.startRecording(
      'direct_bench.wav',
      source: AudioOutputSource.all,
      format: AudioFileFormat.wav,
    );
    await Future<void>.delayed(const Duration(milliseconds: 350));
    final opfsRes = await player.action.stopRecording();
    _check(
      opfsRes.bytesWritten > 44,
      'OPFS recording produced insufficient bytes: ${opfsRes.bytesWritten}',
    );
    _check(await opfsRes.exists(),
        'OPFS recording does not exist after stopRecording');
    final opfsBytes = await opfsRes.readBytes();
    _check(
      opfsBytes.length == opfsRes.bytesWritten + 44,
      'OPFS WAV byte length mismatch: ${opfsBytes.length} != ${opfsRes.bytesWritten + 44}',
    );
    _check(
      opfsBytes.length >= 12 &&
          opfsBytes[0] == 0x52 &&
          opfsBytes[1] == 0x49 &&
          opfsBytes[2] == 0x46 &&
          opfsBytes[3] == 0x46 &&
          opfsBytes[8] == 0x57 &&
          opfsBytes[9] == 0x41 &&
          opfsBytes[10] == 0x56 &&
          opfsBytes[11] == 0x45,
      'OPFS WAV header magic mismatch (expected RIFF/WAVE)',
    );
    _check(await opfsRes.delete(),
        'Failed deleting OPFS recording direct_bench.wav');
    _check(!(await opfsRes.exists()), 'OPFS file still exists after delete()');
    await deleteOpfsRecordingFile(savedPath);

    await _mark(
      '07_opfs_recording',
      'ms=${swP7.elapsedMilliseconds} memBytes=${memRes.bytesWritten} opfsBytes=${opfsBytes.length}',
    );

    await player.dispose();
    await Future<void>.delayed(const Duration(milliseconds: 250));

    // Phase 8: 12x create -> play -> dispose lifecycle churn + auto & manual worker trim + underrun check
    final swP8 = Stopwatch()..start();
    for (var i = 0; i < 12; i++) {
      final p = MiniaudioPlayer<String>();
      await p.action.setQueue([
        AudioSource<String>(i.isEven ? mp3Url : opusUrl, data: 'churn_$i'),
        AudioSource<String>(oggUrl, data: 'churn2_$i'),
      ]);
      await p.action.play();
      await Future<void>.delayed(const Duration(milliseconds: 70));
      await p.dispose();
    }
    await Future<void>.delayed(const Duration(milliseconds: 300));
    await _mark('08a_after_12_churn_settled', 'ms=${swP8.elapsedMilliseconds}');

    // Wait > 5s IDLE_TTL_MS to verify automatic idle worker eviction down to MIN_WARM=2.
    await Future<void>.delayed(const Duration(milliseconds: 5400));
    await _mark('08b_after_5s_auto_trim');

    // Trigger explicit trim(0) so every remaining pooled WASM worker runs __wbindgen_thread_destroy().
    await _jsTrimIdleWorkers(0.toJS).toDart;
    await Future<void>.delayed(const Duration(milliseconds: 150));
    await _mark('08c_after_manual_trim_0');

    // Phase 9: 3 concurrent MiniaudioPlayer instances -> dispose -> verify cleanup
    final swP9 = Stopwatch()..start();
    final concurrent = <MiniaudioPlayer<String>>[];
    for (var i = 0; i < 3; i++) {
      final p = MiniaudioPlayer<String>();
      await p.action.setEqualizer(Equalizer.rock);
      await p.action.setQueue([
        AudioSource<String>([mp3Url, opusUrl, oggUrl][i], data: 'conc_$i'),
        AudioSource<String>(codecUrls[2], data: 'conc_standby_$i'),
      ]);
      await p.action.play();
      concurrent.add(p);
    }
    await Future<void>.delayed(const Duration(milliseconds: 600));
    await _mark('09a_3_concurrent_players', 'ms=${swP9.elapsedMilliseconds}');

    for (final p in concurrent) {
      await p.dispose();
    }
    await Future<void>.delayed(const Duration(milliseconds: 250));
    await _jsTrimIdleWorkers(0.toJS).toDart;
    await Future<void>.delayed(const Duration(milliseconds: 200));
    await _mark(
        '09b_after_3_disposed', 'totalMs=${swTotal.elapsedMilliseconds}');

    _jsOnBenchDone('WEB_BENCH_OK totalMs=${swTotal.elapsedMilliseconds}'.toJS);
  } catch (e, st) {
    _log('[WEB_BENCH] ERROR: $e\n$st');
    _jsOnBenchDone('WEB_BENCH_ERROR: $e'.toJS);
  }
}
