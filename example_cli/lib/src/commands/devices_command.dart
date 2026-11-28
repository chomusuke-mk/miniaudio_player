import 'dart:convert';

import 'package:args/command_runner.dart';
import 'package:io/io.dart' show ExitCode;
import 'package:miniaudio_player/miniaudio_player.dart';

import '../player_bootstrap.dart';
import '../terminal.dart';

/// Enumerates real OS audio output and capture devices.
class DevicesCommand extends Command<int> {
  final CliTerminal Function() _terminalProvider;

  @override
  String get name => 'devices';

  @override
  String get description =>
      'List connected playback output and microphone capture devices on the host OS.';

  DevicesCommand(this._terminalProvider) {
    argParser
      ..addFlag(
        'outputs-only',
        abbr: 'o',
        negatable: false,
        help: 'Show only playback output devices.',
      )
      ..addFlag(
        'inputs-only',
        abbr: 'i',
        negatable: false,
        help: 'Show only microphone / capture input devices.',
      )
      ..addFlag(
        'json',
        abbr: 'j',
        negatable: false,
        help: 'Output device inventory as JSON to stdout.',
      );
  }

  @override
  Future<int> run() async {
    final results = argResults!;
    final globalOpts = CliGlobalOptions.fromArgResults(globalResults);
    final term = _terminalProvider().withNoColor(globalOpts.noColor);

    final outputsOnly = results.flag('outputs-only');
    final inputsOnly = results.flag('inputs-only');
    final asJson = results.flag('json');

    await initializeAudioEngine(globalOpts, term);

    final showOutputs = !inputsOnly;
    final showInputs = !outputsOnly;

    final outputs = showOutputs
        ? await MiniaudioPlayer.getOutputDevices()
        : const <AudioDevice>[];
    final inputs = showInputs
        ? await MiniaudioPlayer.getInputDevices()
        : const <AudioDevice>[];

    if (asJson) {
      final payload = <String, Object?>{
        if (showOutputs) 'outputs': outputs.map(_deviceToJson).toList(),
        if (showInputs) 'inputs': inputs.map(_deviceToJson).toList(),
      };
      term.writeln(const JsonEncoder.withIndent('  ').convert(payload));
      return ExitCode.success.code;
    }

    if (showOutputs) {
      term.writeln(term.bold(term.cyan('Output Devices (${outputs.length}):')));
      _printDeviceList(term, outputs);
    }
    if (showOutputs && showInputs) {
      term.writeln();
    }
    if (showInputs) {
      term.writeln(term.bold(term.cyan('Input Devices (${inputs.length}):')));
      _printDeviceList(term, inputs);
    }
    return ExitCode.success.code;
  }

  void _printDeviceList(CliTerminal term, List<AudioDevice> devices) {
    if (devices.isEmpty) {
      term.writeln('  (none)');
      return;
    }
    for (var i = 0; i < devices.length; i++) {
      final d = devices[i];
      final badge = d.isAuto ? term.green('[AUTO]') : term.dim('[HW]  ');
      final effective =
          d.effectiveId.isNotEmpty ? term.dim(' (eff: ${d.effectiveId})') : '';
      term.writeln(
        '  ${i + 1}. $badge ${d.displayName}  id=${d.id}$effective',
      );
    }
  }

  static Map<String, Object?> _deviceToJson(AudioDevice d) => {
        'id': d.id,
        'effectiveId': d.effectiveId,
        'name': d.name,
        'resolvedName': d.resolvedName,
        'displayName': d.displayName,
        'isAuto': d.isAuto,
        if (d.type != null) 'type': d.type,
      };
}
