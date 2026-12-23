import 'package:args/args.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

import 'parsers.dart';
import 'terminal.dart';

/// Parsed global options shared across all CLI subcommands.
class CliGlobalOptions {
  final String? libraryPath;
  final MiniaudioLogLevel logLevel;
  final int sampleRate;
  final int channels;
  final int bufferSizeFrames;
  final Set<AudioOutput>? outputs;
  final bool noColor;
  final bool verbose;

  const CliGlobalOptions({
    this.libraryPath,
    this.logLevel = MiniaudioLogLevel.warning,
    this.sampleRate = 44100,
    this.channels = 2,
    this.bufferSizeFrames = 0,
    this.outputs,
    this.noColor = false,
    this.verbose = false,
  });

  factory CliGlobalOptions.fromArgResults(ArgResults? global) {
    if (global == null) return const CliGlobalOptions();
    final libPath = global.option('lib-path');
    final logLevel = parseLogLevel(global.option('log-level') ?? 'warning');
    final sampleRate = parseIntArg(
      global.option('sample-rate') ?? '44100',
      'sample-rate',
      min: 8000,
      max: 384000,
    );
    final channels = parseIntArg(
      global.option('channels') ?? '2',
      'channels',
      min: 1,
      max: 8,
    );
    final bufferSizeFrames = parseIntArg(
      global.option('buffer-size') ?? '0',
      'buffer-size',
      min: 0,
      max: 65536,
    );
    final rawOutputs = global.multiOption('output');
    final outputs = rawOutputs.isEmpty
        ? null
        : rawOutputs.map(parseAudioOutputSpec).toSet();
    final noColor = global.flag('no-color');
    final verbose = global.flag('verbose');
    return CliGlobalOptions(
      libraryPath: (libPath != null && libPath.trim().isNotEmpty)
          ? libPath.trim()
          : null,
      logLevel: verbose ? MiniaudioLogLevel.debug : logLevel,
      sampleRate: sampleRate,
      channels: channels,
      bufferSizeFrames: bufferSizeFrames,
      outputs: outputs,
      noColor: noColor,
      verbose: verbose,
    );
  }
}

/// Configures native/Dart logging to `stderr` and initializes the Rust audio backend.
Future<void> initializeAudioEngine(
  CliGlobalOptions opts,
  CliTerminal terminal,
) async {
  MiniaudioPlayerGlobalConfig.onLog = (level, message) {
    if (level.value <= opts.logLevel.value) {
      terminal.errWriteln('[${level.name}] $message');
    }
  };
  MiniaudioPlayer.globalConfig.logLevel = opts.logLevel;
  MiniaudioPlayer.globalConfig.defaultBufferSize = opts.bufferSizeFrames;
  await MiniaudioPlayer.ensureInitialized(libraryPath: opts.libraryPath);
}

/// Instantiates a configured [MiniaudioPlayer<String>].
MiniaudioPlayer<String> createCliPlayer(
  CliGlobalOptions opts, {
  List<AudioSource<String>> queue = const [],
  List<AudioEffect> effects = const [],
  Set<AudioInput> inputs = const {},
  CrossfadeConfig? crossfade,
  bool pauseOnDeviceChange = false,
  AudioOutputSource visualizerSource = AudioOutputSource.all,
}) {
  return MiniaudioPlayer<String>(
    queue: queue,
    effects: effects,
    outputs: opts.outputs,
    inputs: inputs,
    config: PlayerConfig(
      sampleRate: opts.sampleRate,
      channels: opts.channels,
      bufferSizeFrames: opts.bufferSizeFrames,
      pauseOnDeviceChange: pauseOnDeviceChange,
      crossfade: crossfade,
      visualizerSource: visualizerSource,
    ),
  );
}
