import 'dart:io';

import 'package:miniaudio_player_cli/miniaudio_cli.dart';

Future<void> main(List<String> args) async {
  exitCode = await runCli(args);
}
