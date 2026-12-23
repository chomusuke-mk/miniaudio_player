import 'dart:io';

import 'package:args/args.dart';
import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:stack_trace/stack_trace.dart';

import 'commands/analyze_command.dart';
import 'commands/devices_command.dart';
import 'commands/play_command.dart';
import 'commands/record_command.dart';
import 'commands/sfx_command.dart';
import 'commands/shell_command.dart';
import 'commands/tap_command.dart';
import 'terminal.dart';

/// Top-level command dispatcher for `miniaudio_cli`.
class MiniaudioCliRunner extends CommandRunner<int> {
  final CliTerminal terminal;

  MiniaudioCliRunner({CliTerminal? terminal})
      : terminal = terminal ?? CliTerminal(),
        super(
          'miniaudio_cli',
          'Command-line audio player, DSP studio, recorder, and analyzer powered by miniaudio_player.',
        ) {
    argParser
      ..addFlag(
        'version',
        negatable: false,
        help: 'Print CLI version information.',
      )
      ..addOption(
        'lib-path',
        abbr: 'L',
        help:
            'Override native library path (libminiaudio_player.{so,dylib,dll}).',
      )
      ..addOption(
        'log-level',
        defaultsTo: 'warning',
        allowed: ['none', 'error', 'warning', 'info', 'debug', 'verbose'],
        help: 'Native and Dart diagnostic log verbosity written to stderr.',
      )
      ..addOption(
        'sample-rate',
        defaultsTo: '44100',
        help: 'Audio output hardware sample rate in Hz.',
      )
      ..addOption(
        'channels',
        defaultsTo: '2',
        help: 'Number of audio output channels.',
      )
      ..addOption(
        'buffer-size',
        defaultsTo: '0',
        help: 'Audio buffer period size in frames (0 uses default).',
      )
      ..addMultiOption(
        'output',
        abbr: 'O',
        help:
            'Output destination as <deviceId> or <deviceId>:<busSource> (repeatable).',
      )
      ..addFlag(
        'no-color',
        negatable: false,
        help: 'Disable ANSI color escapes.',
      )
      ..addFlag(
        'verbose',
        abbr: 'v',
        negatable: false,
        help: 'Enable verbose diagnostic logging and stack traces on errors.',
      );

    CliTerminal provideTerm() => this.terminal;
    addCommand(DevicesCommand(provideTerm));
    addCommand(AnalyzeCommand(provideTerm));
    addCommand(PlayCommand(provideTerm));
    addCommand(RecordCommand(provideTerm));
    addCommand(SfxCommand(provideTerm));
    addCommand(TapCommand(provideTerm));
    addCommand(ShellCommand(provideTerm));
  }

  @override
  void printUsage() {
    terminal.writeln(usage);
  }

  @override
  Future<int?> runCommand(ArgResults topLevelResults) async {
    if (topLevelResults.flag('version')) {
      terminal.writeln('miniaudio_cli 1.0.0');
      return ExitCode.success.code;
    }
    return super.runCommand(topLevelResults);
  }
}

/// Runs the CLI with [args] and returns a POSIX exit code without calling `exit()`.
Future<int> runCli(
  List<String> args, {
  CliTerminal? terminal,
}) async {
  final term = terminal ?? CliTerminal();
  final runner = MiniaudioCliRunner(terminal: term);
  try {
    final code = await runner.run(args);
    return code ?? ExitCode.success.code;
  } on UsageException catch (e) {
    term.errWriteln(e.message);
    term.errWriteln(e.usage);
    return ExitCode.usage.code;
  } on FormatException catch (e) {
    term.errWriteln('Argument format error: ${e.message}');
    return ExitCode.usage.code;
  } on ArgumentError catch (e) {
    term.errWriteln('Invalid argument: $e');
    return ExitCode.usage.code;
  } on FileSystemException catch (e) {
    term.errWriteln(
        'File not found / I/O error: ${e.message} (${e.path ?? ''})');
    return ExitCode.noInput.code;
  } on MiniaudioPlayerException catch (e) {
    term.errWriteln(
        'Audio engine error (${e.errorCode ?? 'unknown'}): ${e.message}');
    return ExitCode.data.code;
  } catch (e, st) {
    term.errWriteln('Unexpected error: $e');
    if (args.contains('-v') || args.contains('--verbose')) {
      term.errWriteln('${Trace.from(st).terse}');
    }
    return ExitCode.software.code;
  }
}
