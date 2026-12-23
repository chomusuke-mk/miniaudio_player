import 'dart:convert';
import 'dart:io';

import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';

import '../parsers.dart';
import '../player_bootstrap.dart';
import '../terminal.dart';

/// Offline acoustic, loudness (LUFS / ReplayGain), waveform, metadata, and
/// Chromaprint analyzer subcommand.
class AnalyzeCommand extends Command<int> {
  final CliTerminal Function() _terminalProvider;

  @override
  String get name => 'analyze';

  @override
  String get description =>
      'Analyze local files, directories, or URLs (AudioInfo, EBU R128 LUFS, waveform, tags, Chromaprint).';

  @override
  String get invocation =>
      '${runner?.executableName ?? 'miniaudio_cli'} analyze <source...>';

  AnalyzeCommand(this._terminalProvider) {
    argParser
      ..addFlag(
        'replay-gain',
        defaultsTo: true,
        help:
            'Compute EBU R128 integrated loudness (LUFS), peak, and ReplayGain.',
      )
      ..addFlag(
        'waveform',
        defaultsTo: true,
        help: 'Extract normalized waveform envelope points.',
      )
      ..addOption(
        'waveform-points',
        defaultsTo: '80',
        help: 'Number of waveform points to extract.',
      )
      ..addFlag(
        'metadata',
        abbr: 'm',
        defaultsTo: true,
        help: 'Extract container metadata tags, chapters, and artwork info.',
      )
      ..addFlag(
        'chromaprint',
        abbr: 'c',
        negatable: false,
        help: 'Compute Chromaprint / AcoustID acoustic fingerprint.',
      )
      ..addOption(
        'target-lufs',
        defaultsTo: '-18.0',
        help: 'Target ReplayGain loudness in LUFS.',
      )
      ..addOption(
        'max-duration',
        help: 'Cap maximum decoded duration (e.g. 10s, 0:30).',
      )
      ..addFlag(
        'sync',
        negatable: false,
        help:
            'Use synchronous MiniaudioPlayer.analyzeAudioSync (local files only).',
      )
      ..addFlag(
        'demo',
        negatable: false,
        help: 'Analyze bundled tracks in example/assets/music.',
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
        help: 'HTTP header for URL sources in "Key: Value" format.',
      )
      ..addFlag(
        'json',
        abbr: 'j',
        negatable: false,
        help: 'Output full analysis results as JSON to stdout.',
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
    final replayGain = results.flag('replay-gain');
    final waveform = results.flag('waveform');
    final waveformPoints = parseIntArg(
      results.option('waveform-points') ?? '80',
      'waveform-points',
      min: 1,
      max: 4096,
    );
    final metadata = results.flag('metadata');
    final chromaprint = results.flag('chromaprint');
    final targetLufs = parseDoubleArg(
      results.option('target-lufs') ?? '-18.0',
      'target-lufs',
      min: -60.0,
      max: 0.0,
    );
    final maxDurRaw = results.option('max-duration');
    final maxDuration = maxDurRaw != null ? parseDurationSpec(maxDurRaw) : null;
    final syncMode = results.flag('sync');
    final asJson = results.flag('json');

    if (results.rest.isEmpty && !demo) {
      usageException('Provide at least one file, directory, URL, or --demo.');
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

    await initializeAudioEngine(globalOpts, term);

    final jsonEntries = <Map<String, Object?>>[];
    var hadError = false;

    for (var i = 0; i < sources.length; i++) {
      final src = sources[i];
      final sw = Stopwatch()..start();
      try {
        final AudioAnalysisResult analysis = syncMode
            ? MiniaudioPlayer.analyzeAudioSync(
                src,
                replayGain: replayGain,
                waveform: waveform,
                metadata: metadata,
                chromaprint: chromaprint,
                waveformPoints: waveformPoints,
                targetLufs: targetLufs,
                maxAnalysisDuration: maxDuration,
              )
            : await MiniaudioPlayer.analyzeAudio(
                src,
                replayGain: replayGain,
                waveform: waveform,
                metadata: metadata,
                chromaprint: chromaprint,
                waveformPoints: waveformPoints,
                targetLufs: targetLufs,
                maxAnalysisDuration: maxDuration,
              );
        sw.stop();

        if (asJson) {
          jsonEntries.add(
            analysisToJson(
              source: src.uri ?? '',
              elapsedMs: sw.elapsedMilliseconds,
              result: analysis,
            ),
          );
        } else {
          if (i > 0) term.writeln();
          printAnalysisText(
            term,
            sourceLabel: src.uri ?? '',
            elapsedMs: sw.elapsedMilliseconds,
            result: analysis,
          );
        }
      } on MiniaudioPlayerException catch (e) {
        hadError = true;
        if (asJson) {
          jsonEntries.add({
            'source': src.uri,
            'error': e.message,
            if (e.errorCode != null) 'errorCode': e.errorCode,
          });
        } else {
          term.errWriteln('Error analyzing ${src.uri}: ${e.message}');
        }
      } on FileSystemException catch (e) {
        hadError = true;
        term.errWriteln('File error for ${src.uri}: $e');
      }
    }

    if (asJson) {
      term.writeln(
        const JsonEncoder.withIndent('  ').convert(
          jsonEntries.length == 1 ? jsonEntries.first : jsonEntries,
        ),
      );
    }

    return hadError ? ExitCode.data.code : ExitCode.success.code;
  }
}

/// Prints a formatted human-readable report for [result].
void printAnalysisText(
  CliTerminal term, {
  required String sourceLabel,
  required int elapsedMs,
  required AudioAnalysisResult result,
}) {
  final info = result.audioInfo;
  term.writeln(
      '${term.bold(term.cyan(sourceLabel))} ${term.dim('(${elapsedMs}ms)')}');

  final sr = info.rawSampleRate != null
      ? '${info.sampleRate} Hz (raw ${info.rawSampleRate} Hz)'
      : '${info.sampleRate} Hz';
  final bps =
      info.bitsPerSample != null ? '${info.bitsPerSample}-bit' : 'float/lossy';
  final sizeStr =
      info.fileSize != null ? formatBytes(info.fileSize!) : 'stream';

  term.writeln(
    '  Format    : ${info.containerFormat} / ${info.codec} '
    '(${info.lossless ? 'Lossless' : 'Lossy'})  '
    'Duration: ${formatDuration(info.duration, showMillis: true)}',
  );
  term.writeln(
    '  PCM/Stream: $sr, ${info.channels} ch, $bps, '
    '${info.bitrate ~/ 1000} kbps (${info.bitrateMode.name.toUpperCase()}), '
    'Size: $sizeStr',
  );

  final rg = result.replayGain;
  if (rg != null) {
    term.writeln(
      '  Loudness  : ${rg.lufs.toStringAsFixed(2)} LUFS  '
      'Gain: ${rg.gainDb >= 0 ? '+' : ''}${rg.gainDb.toStringAsFixed(2)} dB  '
      'Peak: ${rg.peak.toStringAsFixed(4)}  '
      'RecVol: ${rg.getRecommendedVolume().toStringAsFixed(3)}',
    );
  }

  final wf = result.waveform;
  if (wf != null && wf.points.isNotEmpty) {
    final asciiWidth = wf.length < 64 ? wf.length : 64;
    term.writeln(
        '  Waveform  : |${renderWaveformAscii(wf, width: asciiWidth)}| (${wf.length} pts)');
  }

  final md = result.metadata;
  if (md != null && md.isNotEmpty) {
    final parts = <String>[];
    if (md.title != null) parts.add('Title="${md.title}"');
    if (md.trackArtist != null) parts.add('Artist="${md.trackArtist}"');
    if (md.album != null) parts.add('Album="${md.album}"');
    if (md.year != null) parts.add('Year=${md.year}');
    if (md.genre != null) parts.add('Genre="${md.genre}"');
    if (md.bpm != null) parts.add('BPM=${md.bpm}');
    if (parts.isNotEmpty) {
      term.writeln('  Metadata  : ${parts.join('  ')}');
    }
    if (md.tagFormats.isNotEmpty ||
        md.chapters.isNotEmpty ||
        md.pictures.isNotEmpty) {
      term.writeln(
        '  Tags/Extra: formats=${md.tagFormats}, '
        'pictures=${md.pictures.length}, chapters=${md.chapters.length}, '
        'custom=${md.customTags.length}',
      );
    }
  }

  final cp = result.chromaprint;
  if (cp != null) {
    final fpPreview = cp.fingerprint.length > 56
        ? '${cp.fingerprint.substring(0, 56)}...'
        : cp.fingerprint;
    term.writeln(
      '  Chromaprint: alg=${cp.algorithm}, hashes=${cp.raw.length}, fp=$fpPreview',
    );
  }
}

/// Serializes [result] to a JSON-compatible map.
Map<String, Object?> analysisToJson({
  required String source,
  required int elapsedMs,
  required AudioAnalysisResult result,
}) {
  final info = result.audioInfo;
  final rg = result.replayGain;
  final wf = result.waveform;
  final md = result.metadata;
  final cp = result.chromaprint;
  return {
    'source': source,
    'elapsedMs': elapsedMs,
    'audioInfo': {
      'durationMs': info.duration?.inMilliseconds,
      'sampleRate': info.sampleRate,
      'rawSampleRate': info.rawSampleRate,
      'channels': info.channels,
      'bitsPerSample': info.bitsPerSample,
      'bitrate': info.bitrate,
      'bitrateMode': info.bitrateMode.name,
      'format': info.format,
      'codec': info.codec,
      'containerFormat': info.containerFormat,
      'lossless': info.lossless,
      'fileSize': info.fileSize,
    },
    if (rg != null)
      'replayGain': {
        'lufs': rg.lufs,
        'gainDb': rg.gainDb,
        'peak': rg.peak,
        'recommendedVolume': rg.getRecommendedVolume(),
      },
    if (wf != null)
      'waveform': {
        'length': wf.length,
        'points': wf.points,
      },
    if (md != null && md.isNotEmpty)
      'metadata': {
        'title': md.title,
        'trackArtist': md.trackArtist,
        'album': md.album,
        'albumArtist': md.albumArtist,
        'year': md.year,
        'genre': md.genre,
        'trackNumber': md.trackNumber,
        'trackTotal': md.trackTotal,
        'bpm': md.bpm,
        'tagFormats': md.tagFormats,
        'picturesCount': md.pictures.length,
        'chapters': md.chapters
            .map((c) =>
                {'title': c.title, 'startMs': c.startMs, 'endMs': c.endMs})
            .toList(),
        'customTags': md.customTags,
      },
    if (cp != null)
      'chromaprint': {
        'algorithm': cp.algorithm,
        'rawLength': cp.raw.length,
        'fingerprint': cp.fingerprint,
      },
  };
}
