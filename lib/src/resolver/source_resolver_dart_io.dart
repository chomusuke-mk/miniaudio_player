/// Pure `dart:io` audio source normalization and deferred URI resolver for
/// standalone Dart VM and CLI targets without `dart:ui`.
library;

import 'dart:io';

import '../api/logger.dart';
import '../api/player_exception.dart';
import 'isolate_token.dart';
import 'source_resolver_common.dart';
import 'ws_stream_provider.dart';

/// Returns whether assertions (debug mode) are enabled on this isolate.
bool _detectDebugMode() {
  var debug = false;
  assert(() {
    debug = true;
    return true;
  }());
  return debug;
}

/// Registers an optional [token] for background-isolate platform channels.
///
/// Performs no operation in standalone Dart targets without the Flutter
/// runtime.
void registerSourceResolverIsolateToken(RootIsolateToken? token) {
  MapLogger.debug(
    'registerSourceResolverIsolateToken skipped on standalone Dart target '
    '(hasToken=${token != null}).',
  );
}

/// Synchronously normalizes [rawUri] for standalone `dart:io` targets.
///
/// Delegates to [normalizeAudioSourceUri] with native platform flags.
NormalizedAudioSource normalizePlatformAudioSourceUri(String rawUri) {
  return normalizeAudioSourceUri(
    rawUri,
    isWeb: false,
    isWindows: Platform.isWindows,
    isAndroid: Platform.isAndroid,
    isDebug: _detectDebugMode(),
  );
}

/// Attempts synchronous local resolution for [normalizedSource].
///
/// Always returns `null` on standalone Dart targets (Flutter desktop bundle
/// assets are unavailable without the Flutter engine).
DartResolvedSourceResult? tryResolveSourceSync(String normalizedSource) {
  MapLogger.verbose(
    'tryResolveSourceSync returning null on standalone Dart target for '
    '"$normalizedSource".',
  );
  return null;
}

/// Asynchronously resolves `ws://` and `wss://` [normalizedSource] streams on
/// standalone Dart targets, and rejects Flutter-only schemes (`asset://`,
/// `content://`, `android.resource://`) with [MapResult.errorUnsupported].
Future<DartResolvedSourceResult> resolveSourceAsync(
  String normalizedSource, {
  Map<String, String>? headers,
  bool isStaticAnalysis = false,
}) async {
  final scheme = extractUriScheme(normalizedSource);
  MapLogger.debug(
    'Resolving standalone Dart deferred source "$normalizedSource" '
    '(scheme=$scheme, isStaticAnalysis=$isStaticAnalysis).',
  );
  switch (scheme) {
    case 'ws':
    case 'wss':
      return resolveWebSocketStream(
        normalizedSource,
        headers: headers,
        isStaticAnalysis: isStaticAnalysis,
      );
    case 'asset':
      MapLogger.warn(
        'Rejected Flutter-only URI scheme "asset://" for "$normalizedSource" '
        'in standalone Dart.',
      );
      return DartResolvedError(
        MapResult.errorUnsupported,
        'URI scheme "asset://" ("$normalizedSource") requires the Flutter '
        'runtime (rootBundle). Pass a local file path or file:// URI when '
        'running in standalone Dart.',
      );
    case 'content':
    case 'android.resource':
      MapLogger.warn(
        'Rejected Flutter Android URI scheme "$scheme://" for '
        '"$normalizedSource" in standalone Dart.',
      );
      return DartResolvedError(
        MapResult.errorUnsupported,
        'URI scheme "$scheme://" ("$normalizedSource") requires the Flutter '
        'Android runtime.',
      );
    default:
      MapLogger.warn(
        'Unsupported deferred source URI "$normalizedSource" on standalone Dart target.',
      );
      return DartResolvedError(
        MapResult.errorUnsupported,
        'Unsupported deferred source URI "$normalizedSource".',
      );
  }
}

/// Rejects Android writable `content://` descriptors on standalone Dart targets
/// with a [MiniaudioPlayerException] ([MapResult.errorUnsupported]).
Future<int> openWritableAndroidContentFd(String uri) async {
  MapLogger.warn(
    'Rejected writable content:// URI "$uri" in standalone Dart.',
  );
  throw MiniaudioPlayerException(
    'Writable content:// URI "$uri" requires the Flutter Android runtime.',
    errorCode: MapResult.errorUnsupported,
  );
}
