import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:io';

import 'package:async/async.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

/// Terminal capability wrapper handling color output, cursor control,
/// broken-pipe safety, and separation of `stdout` data vs `stderr` diagnostics.
class CliTerminal {
  /// Primary data output sink (defaults to [stdout]).
  final StringSink out;

  /// Diagnostic and error output sink (defaults to [stderr]).
  final StringSink err;

  /// Whether ANSI styling and escape control sequences are enabled.
  final bool useAnsi;

  /// Whether [out] is connected to an interactive terminal.
  final bool hasOutputTerminal;

  /// Whether [stdin] is connected to an interactive terminal.
  final bool hasInputTerminal;

  /// Set to `true` when downstream closes a pipe (`EPIPE`).
  bool pipeBroken = false;

  /// Creates a [CliTerminal] wrapping [out], [err], and terminal capabilities.
  CliTerminal({
    StringSink? out,
    StringSink? err,
    bool? useAnsi,
    bool? hasOutputTerminal,
    bool? hasInputTerminal,
  })  : out = out ?? stdout,
        err = err ?? stderr,
        hasOutputTerminal = hasOutputTerminal ?? stdout.hasTerminal,
        hasInputTerminal = hasInputTerminal ?? stdin.hasTerminal,
        useAnsi = useAnsi ??
            (stdout.hasTerminal &&
                stdout.supportsAnsiEscapes &&
                !Platform.environment.containsKey('NO_COLOR'));

  /// Returns a new [CliTerminal] with ANSI forced off when [noColor] is `true`.
  CliTerminal withNoColor(bool noColor) => noColor
      ? CliTerminal(
          out: out,
          err: err,
          useAnsi: false,
          hasOutputTerminal: hasOutputTerminal,
          hasInputTerminal: hasInputTerminal,
        )
      : this;

  /// Writes [line] to [out], catching broken pipe (`EPIPE`) cleanly.
  void writeln([String line = '']) {
    if (pipeBroken) return;
    try {
      out.writeln(line);
    } on SocketException catch (e) {
      if (_isBrokenPipe(e)) {
        pipeBroken = true;
        return;
      }
      rethrow;
    }
  }

  /// Writes [text] without trailing newline to [out], catching broken pipe.
  void write(String text) {
    if (pipeBroken) return;
    try {
      out.write(text);
    } on SocketException catch (e) {
      if (_isBrokenPipe(e)) {
        pipeBroken = true;
        return;
      }
      rethrow;
    }
  }

  /// Writes diagnostic [line] to [err].
  void errWriteln([String line = '']) {
    try {
      err.writeln(line);
    } on SocketException catch (e) {
      if (!_isBrokenPipe(e)) rethrow;
    }
  }

  static bool _isBrokenPipe(SocketException e) =>
      e.osError?.errorCode == 32 || e.message.contains('Broken pipe');

  /// Hides the terminal cursor when ANSI interactive output is active.
  void hideCursor() {
    if (useAnsi && hasOutputTerminal) {
      write('\x1B[?25l');
    }
  }

  /// Restores terminal cursor visibility.
  void showCursor() {
    if (useAnsi && hasOutputTerminal) {
      write('\x1B[?25h');
    }
  }

  /// Moves cursor home and clears from cursor to end of screen.
  void clearScreen({bool full = false}) {
    if (!useAnsi || !hasOutputTerminal) return;
    write(full ? '\x1B[2J\x1B[H' : '\x1B[H\x1B[J');
  }

  String _wrap(String code, String text) =>
      useAnsi ? '\x1B[${code}m$text\x1B[0m' : text;

  String bold(String text) => _wrap('1', text);
  String dim(String text) => _wrap('2', text);
  String red(String text) => _wrap('31', text);
  String green(String text) => _wrap('32', text);
  String yellow(String text) => _wrap('33', text);
  String blue(String text) => _wrap('34', text);
  String magenta(String text) => _wrap('35', text);
  String cyan(String text) => _wrap('36', text);
}

/// Watches OS termination signals across Linux, macOS, and Windows.
Stream<ProcessSignal> watchTerminationSignals() {
  if (Platform.isWindows) {
    return ProcessSignal.sigint.watch();
  }
  return StreamGroup.merge([
    ProcessSignal.sigint.watch(),
    ProcessSignal.sigterm.watch(),
  ]);
}

/// High-level key events decoded from raw terminal byte input.
sealed class KeyInput {
  const KeyInput();
}

final class CharKeyInput extends KeyInput {
  final String char;
  const CharKeyInput(this.char);
}

enum SpecialKey {
  up,
  down,
  left,
  right,
  escape,
  enter,
  backspace,
}

final class SpecialKeyInput extends KeyInput {
  final SpecialKey key;
  const SpecialKeyInput(this.key);
}

/// Single-subscription guard around [stdin] supporting seamless switching
/// between line-buffered REPL commands and raw single-key interactive hotkeys
/// without ever listening to `stdin` twice.
class TerminalInputController {
  final CliTerminal _terminal;
  StreamSubscription<List<int>>? _stdinSub;
  bool _rawMode = false;
  bool _closed = false;

  final List<int> _lineBuffer = [];
  final Queue<String> _queuedLines = Queue<String>();
  bool _eof = false;
  Completer<String?>? _pendingLineCompleter;
  void Function(KeyInput key)? _rawKeyHandler;
  VoidCallback? _onEof;

  TerminalInputController(this._terminal);

  /// Whether raw unbuffered single-key mode is currently enabled.
  bool get isRawMode => _rawMode;

  /// Starts the single [stdin] byte listener if not already started.
  void ensureListening({void Function()? onEof}) {
    _onEof = onEof;
    if (_stdinSub != null || _closed) return;
    _stdinSub = stdin.listen(
      _handleBytes,
      onDone: () {
        _eof = true;
        if (_lineBuffer.isNotEmpty) {
          final tail = utf8.decode(_lineBuffer, allowMalformed: true);
          _lineBuffer.clear();
          _queuedLines.add(tail);
        }
        if (_pendingLineCompleter != null) {
          _completePendingLine(
            _queuedLines.isNotEmpty ? _queuedLines.removeFirst() : null,
          );
        }
        _onEof?.call();
      },
      onError: (_) {
        _eof = true;
        _completePendingLine(null);
        _onEof?.call();
      },
      cancelOnError: false,
    );
  }

  /// Interrupts any blocked [readLine] call (for example on `SIGINT`/`SIGTERM`).
  void cancelPendingRead() {
    _completePendingLine(null);
  }

  /// Switches to raw non-echo single-key mode when stdin is an interactive TTY.
  void enterRawMode(void Function(KeyInput key) onKey) {
    _rawKeyHandler = onKey;
    _rawMode = true;
    _lineBuffer.clear();
    if (_terminal.hasInputTerminal && stdin.hasTerminal) {
      stdin.echoMode = false;
      stdin.lineMode = false;
    }
  }

  /// Restores standard cooked terminal line mode and echo.
  void exitRawMode() {
    _rawMode = false;
    _rawKeyHandler = null;
    if (stdin.hasTerminal) {
      stdin.lineMode = true;
      stdin.echoMode = true;
    }
  }

  /// Waits for the next newline-delimited command line, or `null` on EOF.
  Future<String?> readLine() {
    if (_queuedLines.isNotEmpty) {
      return Future.value(_queuedLines.removeFirst());
    }
    if (_closed || _eof) return Future.value(null);
    final completer = Completer<String?>();
    _pendingLineCompleter = completer;
    return completer.future;
  }

  void _completePendingLine(String? value) {
    final c = _pendingLineCompleter;
    _pendingLineCompleter = null;
    if (c != null && !c.isCompleted) {
      c.complete(value);
    }
  }

  static int _findNewline(List<int> buf) {
    for (var i = 0; i < buf.length; i++) {
      if (buf[i] == 10) return i;
    }
    return -1;
  }

  void _handleBytes(List<int> bytes) {
    if (_rawMode) {
      final handler = _rawKeyHandler;
      if (handler == null) return;
      _dispatchRawBytes(bytes, handler);
      return;
    }

    _lineBuffer.addAll(bytes);
    while (true) {
      final nl = _findNewline(_lineBuffer);
      if (nl < 0) break;
      final raw = _lineBuffer.sublist(0, nl);
      _lineBuffer.removeRange(0, nl + 1);
      if (raw.isNotEmpty && raw.last == 13) {
        raw.removeLast();
      }
      _queuedLines.add(utf8.decode(raw, allowMalformed: true));
    }
    if (_pendingLineCompleter != null && _queuedLines.isNotEmpty) {
      _completePendingLine(_queuedLines.removeFirst());
    }
  }

  void _dispatchRawBytes(
    List<int> bytes,
    void Function(KeyInput key) handler,
  ) {
    var i = 0;
    while (i < bytes.length) {
      final b = bytes[i];
      if (b == 27) {
        if (i + 2 < bytes.length && bytes[i + 1] == 91) {
          switch (bytes[i + 2]) {
            case 65:
              handler(const SpecialKeyInput(SpecialKey.up));
            case 66:
              handler(const SpecialKeyInput(SpecialKey.down));
            case 67:
              handler(const SpecialKeyInput(SpecialKey.right));
            case 68:
              handler(const SpecialKeyInput(SpecialKey.left));
          }
          i += 3;
          continue;
        }
        handler(const SpecialKeyInput(SpecialKey.escape));
        i++;
        continue;
      }
      if (b == 10 || b == 13) {
        handler(const SpecialKeyInput(SpecialKey.enter));
        i++;
        continue;
      }
      if (b == 127 || b == 8) {
        handler(const SpecialKeyInput(SpecialKey.backspace));
        i++;
        continue;
      }
      // Single-byte ASCII or UTF-8 rune start.
      if (b < 0x80) {
        handler(CharKeyInput(String.fromCharCode(b)));
        i++;
      } else {
        // Consume multi-byte UTF-8 sequence when available.
        var len = 1;
        if ((b & 0xE0) == 0xC0) len = 2;
        if ((b & 0xF0) == 0xE0) len = 3;
        if ((b & 0xF8) == 0xF0) len = 4;
        final end = (i + len <= bytes.length) ? i + len : bytes.length;
        handler(
          CharKeyInput(
            utf8.decode(bytes.sublist(i, end), allowMalformed: true),
          ),
        );
        i = end;
      }
    }
  }

  /// Restores terminal modes and closes the underlying `stdin` subscription.
  Future<void> dispose() async {
    _closed = true;
    exitRawMode();
    _completePendingLine(null);
    final sub = _stdinSub;
    _stdinSub = null;
    if (sub != null) {
      await sub.cancel();
    }
    _terminal.showCursor();
  }
}

typedef VoidCallback = void Function();

/// Formats [duration] as `HH:MM:SS` or `MM:SS`, or `--:--` when `null`.
String formatDuration(Duration? duration, {bool showMillis = false}) {
  if (duration == null) return '--:--';
  final clamped = duration.isNegative ? Duration.zero : duration;
  final totalSeconds = clamped.inSeconds;
  final hours = totalSeconds ~/ 3600;
  final minutes = (totalSeconds % 3600) ~/ 60;
  final seconds = totalSeconds % 60;
  final mm = minutes.toString().padLeft(2, '0');
  final ss = seconds.toString().padLeft(2, '0');
  final base = hours > 0 ? '$hours:$mm:$ss' : '$mm:$ss';
  if (!showMillis) return base;
  final ms = (clamped.inMilliseconds % 1000).toString().padLeft(3, '0');
  return '$base.$ms';
}

/// Formats a byte count into human-readable units.
String formatBytes(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KiB';
  if (bytes < 1024 * 1024 * 1024) {
    return '${(bytes / (1024 * 1024)).toStringAsFixed(2)} MiB';
  }
  return '${(bytes / (1024 * 1024 * 1024)).toStringAsFixed(2)} GiB';
}

/// Renders an ASCII/Unicode horizontal progress bar for [position] / [duration].
String renderProgressBar(
  Duration position,
  Duration? duration, {
  int width = 30,
  double bufferedRatio = 0.0,
}) {
  if (width < 6) width = 6;
  if (duration == null || duration.inMilliseconds <= 0) {
    final bufFill = (bufferedRatio.clamp(0.0, 1.0) * width).round();
    final chars = List<String>.generate(
      width,
      (i) => i < bufFill ? '-' : '.',
    ).join();
    return '[$chars]';
  }
  final ratio =
      (position.inMilliseconds / duration.inMilliseconds).clamp(0.0, 1.0);
  final filled = (ratio * width).round().clamp(0, width);
  final bufPos =
      (bufferedRatio.clamp(0.0, 1.0) * width).round().clamp(0, width);
  final sb = StringBuffer('[');
  for (var i = 0; i < width; i++) {
    if (i < filled - 1) {
      sb.write('=');
    } else if (i == filled - 1 && filled > 0) {
      sb.write(filled >= width ? '=' : '>');
    } else if (i < bufPos) {
      sb.write('-');
    } else {
      sb.write(' ');
    }
  }
  sb.write(']');
  return sb.toString();
}

const _bandLabels = [
  '31Hz ',
  '63Hz ',
  '125Hz',
  '250Hz',
  '500Hz',
  '1kHz ',
  '2kHz ',
  '4kHz ',
  '8kHz ',
  '16kHz',
];

/// Renders a horizontal bar meter for `(0.0..1.0)` amplitude levels.
String renderLevelBar(double level, {int width = 20}) {
  final clamped = level.clamp(0.0, 1.0);
  final filled = (clamped * width).round();
  final sb = StringBuffer('[');
  for (var i = 0; i < width; i++) {
    sb.write(i < filled ? '#' : '.');
  }
  sb.write(']');
  return sb.toString();
}

/// Renders a 10-band FFT spectrum block + L/R/RMS/Peak meters.
List<String> renderSpectrumBlock(
  VisualizerData data, {
  CliTerminal? terminal,
  int barWidth = 22,
}) {
  final lines = <String>[];
  String colorMeter(double level, String raw) {
    if (terminal == null || !terminal.useAnsi) return raw;
    if (level > 0.85) return terminal.red(raw);
    if (level > 0.55) return terminal.yellow(raw);
    return terminal.green(raw);
  }

  lines.add(
    'L ${colorMeter(data.left, renderLevelBar(data.left, width: 16))} '
    '${(data.left * 100).toStringAsFixed(0).padLeft(3)}%  '
    'R ${colorMeter(data.right, renderLevelBar(data.right, width: 16))} '
    '${(data.right * 100).toStringAsFixed(0).padLeft(3)}%  '
    'RMS ${(data.rms * 100).toStringAsFixed(0).padLeft(3)}%  '
    'Peak ${(data.peak * 100).toStringAsFixed(0).padLeft(3)}%',
  );
  for (var i = 0; i < 10; i++) {
    final val = (i < data.bands.length ? data.bands[i] : 0.0).clamp(0.0, 1.0);
    final bar = renderLevelBar(val, width: barWidth);
    lines.add(
      '${_bandLabels[i]} ${colorMeter(val, bar)} '
      '${(val * 100).toStringAsFixed(0).padLeft(3)}%',
    );
  }
  return lines;
}

/// Renders an ASCII/Unicode sparkline for waveform peaks (`0.0..1.0`).
String renderWaveformAscii(WaveformResult waveform, {int width = 60}) {
  if (waveform.points.isEmpty) return '(no waveform points)';
  const glyphs = ['_', '.', '-', ':', '=', '+', '*', '#', '%', '@'];
  final effectiveWidth = width.clamp(8, 120);
  final sb = StringBuffer();
  for (var i = 0; i < effectiveWidth; i++) {
    final progress = effectiveWidth <= 1 ? 0.0 : i / (effectiveWidth - 1);
    final val = waveform.getPointAtProgress(progress).clamp(0.0, 1.0);
    final idx = (val * (glyphs.length - 1)).round();
    sb.write(glyphs[idx]);
  }
  return sb.toString();
}
