import 'dart:io';

import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:path/path.dart' as p;

/// Splits a shell-style line respecting `'single'`, `"double"` quotes, and `\`
/// escapes into argument tokens.
List<String> splitShellLine(String line) {
  final tokens = <String>[];
  final current = StringBuffer();
  var inSingle = false;
  var inDouble = false;
  var escaping = false;
  var hasToken = false;

  for (var i = 0; i < line.length; i++) {
    final ch = line[i];
    if (escaping) {
      current.write(ch);
      escaping = false;
      hasToken = true;
      continue;
    }
    if (ch == '\\' && !inSingle) {
      if (inDouble) {
        if (i + 1 < line.length && line[i + 1] == '"') {
          current.write('"');
          i++;
          hasToken = true;
          continue;
        }
        current.write('\\');
        hasToken = true;
        continue;
      }
      if (i + 1 < line.length &&
          (RegExp(r'\s').hasMatch(line[i + 1]) ||
              line[i + 1] == '"' ||
              line[i + 1] == "'")) {
        escaping = true;
        hasToken = true;
        continue;
      }
      current.write('\\');
      hasToken = true;
      continue;
    }
    if (ch == "'" && !inDouble) {
      inSingle = !inSingle;
      hasToken = true;
      continue;
    }
    if (ch == '"' && !inSingle) {
      inDouble = !inDouble;
      hasToken = true;
      continue;
    }
    if (!inSingle && !inDouble && RegExp(r'\s').hasMatch(ch)) {
      if (hasToken) {
        tokens.add(current.toString());
        current.clear();
        hasToken = false;
      }
      continue;
    }
    current.write(ch);
    hasToken = true;
  }

  if (escaping) {
    current.write('\\');
  }
  if (inSingle || inDouble) {
    throw const FormatException('Unterminated quote in command.');
  }
  if (hasToken) {
    tokens.add(current.toString());
  }
  return tokens;
}

/// Parses a duration string such as `90`, `1.5`, `1500ms`, `2m`, `1:30`, `1:02:05`.
Duration parseDurationSpec(String raw) {
  final trimmed = raw.trim().toLowerCase();
  if (trimmed.isEmpty) {
    throw FormatException('Empty duration specification: "$raw"');
  }
  if (trimmed.endsWith('ms')) {
    final ms = double.tryParse(trimmed.substring(0, trimmed.length - 2));
    if (ms == null || ms.isNaN || ms.isInfinite || ms < 0) {
      throw FormatException('Invalid millisecond duration: "$raw"');
    }
    return Duration(milliseconds: ms.round());
  }
  if (trimmed.endsWith('s')) {
    final sec = double.tryParse(trimmed.substring(0, trimmed.length - 1));
    if (sec == null || sec.isNaN || sec.isInfinite || sec < 0) {
      throw FormatException('Invalid second duration: "$raw"');
    }
    return Duration(milliseconds: (sec * 1000).round());
  }
  if (trimmed.endsWith('m')) {
    final mins = double.tryParse(trimmed.substring(0, trimmed.length - 1));
    if (mins == null || mins.isNaN || mins.isInfinite || mins < 0) {
      throw FormatException('Invalid minute duration: "$raw"');
    }
    return Duration(milliseconds: (mins * 60 * 1000).round());
  }
  if (trimmed.contains(':')) {
    final parts = trimmed.split(':');
    if (parts.length == 2) {
      final m = int.tryParse(parts[0]);
      final s = double.tryParse(parts[1]);
      if (m == null || m < 0 || s == null || s < 0 || s.isNaN) {
        throw FormatException('Invalid mm:ss duration: "$raw"');
      }
      return Duration(milliseconds: (m * 60 * 1000 + s * 1000).round());
    }
    if (parts.length == 3) {
      final h = int.tryParse(parts[0]);
      final m = int.tryParse(parts[1]);
      final s = double.tryParse(parts[2]);
      if (h == null || h < 0 || m == null || m < 0 || s == null || s < 0) {
        throw FormatException('Invalid hh:mm:ss duration: "$raw"');
      }
      return Duration(
        milliseconds: ((h * 3600 + m * 60) * 1000 + s * 1000).round(),
      );
    }
    throw FormatException('Invalid clock duration: "$raw"');
  }
  final secs = double.tryParse(trimmed);
  if (secs == null || secs.isNaN || secs.isInfinite || secs < 0) {
    throw FormatException(
        'Invalid duration "$raw". Expected seconds, ms, or mm:ss.');
  }
  return Duration(milliseconds: (secs * 1000).round());
}

/// Parses an absolute or relative (`+10s`, `-5s`) seek specification relative
/// to [currentPosition].
Duration parseSeekTarget(String raw, Duration currentPosition) {
  final trimmed = raw.trim();
  if (trimmed.startsWith('+') || trimmed.startsWith('-')) {
    final sign = trimmed.startsWith('-') ? -1 : 1;
    final delta = parseDurationSpec(trimmed.substring(1));
    final targetMs =
        currentPosition.inMilliseconds + sign * delta.inMilliseconds;
    return Duration(milliseconds: targetMs < 0 ? 0 : targetMs);
  }
  return parseDurationSpec(trimmed);
}

/// Parses a finite double within optional inclusive `[min, max]` bounds.
double parseDoubleArg(
  String raw,
  String name, {
  double? min,
  double? max,
}) {
  final value = double.tryParse(raw.trim());
  if (value == null || value.isNaN || value.isInfinite) {
    throw FormatException('Invalid numeric value for $name: "$raw"');
  }
  if (min != null && value < min) {
    throw FormatException('$name must be >= $min (got $value)');
  }
  if (max != null && value > max) {
    throw FormatException('$name must be <= $max (got $value)');
  }
  return value;
}

/// Parses an integer within optional inclusive `[min, max]` bounds.
int parseIntArg(
  String raw,
  String name, {
  int? min,
  int? max,
}) {
  final value = int.tryParse(raw.trim());
  if (value == null) {
    throw FormatException('Invalid integer value for $name: "$raw"');
  }
  if (min != null && value < min) {
    throw FormatException('$name must be >= $min (got $value)');
  }
  if (max != null && value > max) {
    throw FormatException('$name must be <= $max (got $value)');
  }
  return value;
}

/// Parses an [Equalizer] from preset name (`off`, `flat`, `rock`, `pop`,
/// `jazz`, `classical`, `bassBoost`) or 10 comma-separated gain values in dB.
Equalizer parseEqualizerSpec(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  switch (norm) {
    case 'off':
    case 'none':
      return Equalizer.off;
    case 'flat':
      return Equalizer.flat;
    case 'rock':
      return Equalizer.rock;
    case 'pop':
      return Equalizer.pop;
    case 'jazz':
      return Equalizer.jazz;
    case 'classical':
      return Equalizer.classical;
    case 'bass':
    case 'bassboost':
      return Equalizer.bassBoost;
  }

  final parts = raw.split(',').map((s) => s.trim()).toList();
  if (parts.length == 10) {
    final gains = <double>[];
    for (var i = 0; i < parts.length; i++) {
      final v = parseDoubleArg(
        parts[i],
        'eq band $i',
        min: Equalizer.minGainDb,
        max: Equalizer.maxGainDb,
      );
      gains.add(v);
    }
    return Equalizer.fromList(gains, enabled: true);
  }
  throw FormatException(
    'Invalid equalizer "$raw". Use preset (off, flat, rock, pop, jazz, classical, bassBoost) '
    'or 10 comma-separated dB gains.',
  );
}

/// Parses a [Reverb] preset (`off`, `smallRoom`, `studio`, `concertHall`,
/// `cathedral`, `plate`, `ambient`).
Reverb parseReverbSpec(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  switch (norm) {
    case 'off':
    case 'none':
      return Reverb.off;
    case 'small':
    case 'smallroom':
      return Reverb.smallRoom;
    case 'studio':
      return Reverb.studio;
    case 'hall':
    case 'concerthall':
      return Reverb.concertHall;
    case 'cathedral':
      return Reverb.cathedral;
    case 'plate':
      return Reverb.plate;
    case 'ambient':
      return Reverb.ambient;
    default:
      throw FormatException(
        'Invalid reverb preset "$raw". Expected one of: '
        'off, smallRoom, studio, concertHall, cathedral, plate, ambient.',
      );
  }
}

/// Parses a [Crossfeed] preset (`off`, `moffatBauer`, `chuMoy`).
Crossfeed parseCrossfeedSpec(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  switch (norm) {
    case 'off':
    case 'none':
      return Crossfeed.off;
    case 'moffat':
    case 'moffatbauer':
    case 'bs2b':
    case 'standard':
    case 'on':
      return Crossfeed.moffatBauer;
    case 'chumoy':
      return Crossfeed.chuMoy;
    default:
      throw FormatException(
        'Invalid crossfeed preset "$raw". Expected: off, moffatBauer, chuMoy.',
      );
  }
}

LoopMode parseLoopMode(String raw) {
  return switch (raw.trim().toLowerCase()) {
    'off' || 'none' => LoopMode.off,
    'one' || 'single' => LoopMode.one,
    'all' || 'queue' => LoopMode.all,
    _ => throw FormatException(
        'Invalid loop mode "$raw". Expected: off, one, all.',
      ),
  };
}

SilenceSkipMode parseSilenceMode(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  return switch (norm) {
    'off' || 'disabled' => SilenceSkipMode.disabled,
    'trim' || 'trimedges' => SilenceSkipMode.trimEdges,
    'continuous' => SilenceSkipMode.continuous,
    'all' => SilenceSkipMode.all,
    _ => throw FormatException(
        'Invalid silence mode "$raw". Expected: disabled, trimEdges, continuous, all.',
      ),
  };
}

ReplayGainMode parseReplayGainMode(String raw) {
  return switch (raw.trim().toLowerCase()) {
    'off' || 'disabled' => ReplayGainMode.disabled,
    'track' => ReplayGainMode.track,
    'forced' => ReplayGainMode.forced,
    _ => throw FormatException(
        'Invalid ReplayGain mode "$raw". Expected: disabled, track, forced.',
      ),
  };
}

AudioFileFormat parseAudioFileFormat(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  return switch (norm) {
    'wav' => AudioFileFormat.wav,
    'wavfloat32' || 'wavf32' || 'wav32' => AudioFileFormat.wavFloat32,
    'rf64' => AudioFileFormat.rf64,
    'rf64float32' || 'rf64f32' => AudioFileFormat.rf64Float32,
    'w64' => AudioFileFormat.w64,
    'w64float32' || 'w64f32' => AudioFileFormat.w64Float32,
    'aiff' || 'aif' => AudioFileFormat.aiff,
    'caf' => AudioFileFormat.caf,
    'caffloat32' || 'caff32' => AudioFileFormat.cafFloat32,
    'wavpack' || 'wv' => AudioFileFormat.wavPack,
    'wavpackfloat32' || 'wvf32' => AudioFileFormat.wavPackFloat32,
    _ => throw FormatException(
        'Invalid recording format "$raw". Supported: wav, wavFloat32, rf64, '
        'rf64Float32, w64, w64Float32, aiff, caf, cafFloat32, wavPack, wavPackFloat32.',
      ),
  };
}

AudioOutputSource parseOutputSource(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  return switch (norm) {
    'all' || 'master' => AudioOutputSource.all,
    'music' || 'musicmix' => AudioOutputSource.musicMix,
    'active' || 'activetrack' => AudioOutputSource.activeTrack,
    'standby' || 'standbytrack' || 'cue' => AudioOutputSource.standbyTrack,
    'voice' || 'voiceonly' || 'mic' => AudioOutputSource.voiceOnly,
    _ => throw FormatException(
        'Invalid audio bus source "$raw". Expected: all, musicMix, activeTrack, standbyTrack, voiceOnly.',
      ),
  };
}

AudioTapFormat parseTapFormat(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  return switch (norm) {
    'float32' || 'f32' => AudioTapFormat.float32,
    'pcm16' || 'int16' || 'i16' || 's16' => AudioTapFormat.pcm16,
    _ => throw FormatException(
        'Invalid PCM tap format "$raw". Expected: float32, pcm16.',
      ),
  };
}

DspRouting parseDspRouting(String raw) {
  return switch (raw.trim().toLowerCase()) {
    'inherit' => DspRouting.inherit,
    'isolate' => DspRouting.isolate,
    'bypass' => DspRouting.bypass,
    _ => throw FormatException(
        'Invalid DSP routing "$raw". Expected: inherit, isolate, bypass.',
      ),
  };
}

CrossfadeCurve parseCrossfadeCurve(String raw) {
  final norm = raw.trim().toLowerCase().replaceAll('-', '').replaceAll('_', '');
  return switch (norm) {
    'equalpower' || 'equal' || 'ep' => CrossfadeCurve.equalPower,
    'linear' || 'lin' => CrossfadeCurve.linear,
    _ => throw FormatException(
        'Invalid crossfade curve "$raw". Expected: equalPower, linear.',
      ),
  };
}

MiniaudioLogLevel parseLogLevel(String raw) {
  return switch (raw.trim().toLowerCase()) {
    'none' || 'off' => MiniaudioLogLevel.none,
    'error' => MiniaudioLogLevel.error,
    'warn' || 'warning' => MiniaudioLogLevel.warning,
    'info' => MiniaudioLogLevel.info,
    'debug' => MiniaudioLogLevel.debug,
    'verbose' => MiniaudioLogLevel.verbose,
    _ => throw FormatException(
        'Invalid log level "$raw". Expected: none, error, warning, info, debug, verbose.',
      ),
  };
}

/// Parses an output routing specification `<deviceId>` or `<deviceId>:<source>`.
AudioOutput parseAudioOutputSpec(String spec) {
  final trimmed = spec.trim();
  if (trimmed.isEmpty) {
    throw const FormatException('Output specification cannot be empty.');
  }
  final lastColon = trimmed.lastIndexOf(':');
  if (lastColon > 0) {
    final maybeSource = trimmed.substring(lastColon + 1).trim();
    const sourceNames = {
      'all',
      'master',
      'music',
      'musicmix',
      'active',
      'activetrack',
      'standby',
      'standbytrack',
      'cue',
      'voice',
      'voiceonly',
      'mic',
    };
    if (sourceNames.contains(maybeSource.toLowerCase())) {
      final devId = trimmed.substring(0, lastColon).trim();
      return AudioOutput(
        deviceId: devId.isEmpty ? 'AUTO' : devId,
        source: parseOutputSource(maybeSource),
      );
    }
  }
  return AudioOutput(deviceId: trimmed);
}

/// Parses `--header "Key: Value"` arguments into a map.
Map<String, String>? parseHeaders(List<String> rawHeaders) {
  if (rawHeaders.isEmpty) return null;
  final map = <String, String>{};
  for (final entry in rawHeaders) {
    final idx = entry.indexOf(':');
    if (idx <= 0) {
      throw FormatException(
        'Invalid header "$entry". Expected "Key: Value" format.',
      );
    }
    final key = entry.substring(0, idx).trim();
    final value = entry.substring(idx + 1).trim();
    if (key.isEmpty) {
      throw FormatException('Header key cannot be empty in "$entry".');
    }
    map[key] = value;
  }
  return map;
}

/// Locates the bundled sample music directory when `--demo` is requested.
String? findDemoMusicDirectory() {
  final cwd = Directory.current.path;
  final candidates = <String>[
    p.join(cwd, 'example', 'assets', 'music'),
    p.join(cwd, '..', 'example', 'assets', 'music'),
    p.join(cwd, 'assets', 'music'),
    p.join(p.dirname(Platform.script.toFilePath()), '..', '..', 'example',
        'assets', 'music'),
  ];
  for (final candidate in candidates) {
    final dir = Directory(p.normalize(candidate));
    if (dir.existsSync()) return dir.path;
  }
  return null;
}

bool _isUrlLike(String input) {
  final lower = input.trim().toLowerCase();
  return lower.startsWith('http://') ||
      lower.startsWith('https://') ||
      lower.startsWith('icy://') ||
      lower.startsWith('ws://') ||
      lower.startsWith('wss://') ||
      lower.startsWith('data:') ||
      lower.startsWith('file://');
}

/// Expands positional paths/URLs and optional `--demo` directory into [AudioSource]s.
List<AudioSource<String>> resolveInputSources(
  List<String> rawInputs, {
  bool demo = false,
  bool recursive = false,
  Map<String, String>? headers,
}) {
  final inputs = <String>[...rawInputs];
  if (demo) {
    final demoDir = findDemoMusicDirectory();
    if (demoDir == null) {
      throw const FileSystemException(
        'Could not locate example/assets/music demo directory from current working directory.',
      );
    }
    inputs.add(demoDir);
  }

  final supportedExts = miniAudioPlayerSupportedExtensions.toSet();
  final sources = <AudioSource<String>>[];

  for (final raw in inputs) {
    final trimmed = raw.trim();
    if (trimmed.isEmpty) continue;
    if (_isUrlLike(trimmed)) {
      sources
          .add(AudioSource<String>(trimmed, headers: headers, data: trimmed));
      continue;
    }

    final dir = Directory(trimmed);
    if (dir.existsSync()) {
      final files = dir
          .listSync(recursive: recursive, followLinks: false)
          .whereType<File>()
          .where((f) {
        final ext = p.extension(f.path).replaceFirst('.', '').toLowerCase();
        return supportedExts.contains(ext);
      }).toList()
        ..sort((a, b) => a.path.compareTo(b.path));

      for (final file in files) {
        final abs = p.normalize(file.absolute.path);
        sources.add(AudioSource<String>(abs, data: abs));
      }
      continue;
    }

    final file = File(trimmed);
    if (!file.existsSync()) {
      throw FileSystemException('Audio source not found', trimmed);
    }
    final abs = p.normalize(file.absolute.path);
    sources.add(AudioSource<String>(abs, data: abs));
  }

  return sources;
}
