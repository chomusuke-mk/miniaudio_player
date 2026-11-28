/// Native `dart:io` source normalization and deferred URI resolver.
///
/// @docImport '../api/miniaudio_player.dart';
library;

import 'dart:io';

import 'package:flutter/foundation.dart' show FlutterError, visibleForTesting;
import 'package:flutter/services.dart' show ServicesBinding, rootBundle;
import 'package:path/path.dart' as p;

import '../api/logger.dart';
import '../api/player_exception.dart';
import 'source_resolver_common.dart';
import 'ws_stream_provider.dart';

/// Whether native Android `AAssetManager` can resolve `asset://` directly in Rust
/// without needing a Flutter platform channel or main-isolate binding.
bool get isAndroidNativeAssetFastPathSupported => Platform.isAndroid;

/// Returns whether assertions (Flutter debug mode) are enabled on this isolate.
bool _detectDebugMode() {
  var debug = false;
  assert(() {
    debug = true;
    return true;
  }());
  return debug;
}

/// Synchronously normalizes [rawUri] for native (Linux, Windows, macOS,
/// Android, and iOS) targets.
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

/// Attempts fast, zero-copy disk resolution for [assetKey] inside packaged
/// `flutter_assets` bundles on Linux, Windows, macOS, and iOS.
///
/// Checks:
/// - iOS: `<exe>/Frameworks/App.framework/flutter_assets`,
///   `<exe>/Frameworks/App.framework/Resources/flutter_assets`, and `<exe>/flutter_assets`;
/// - macOS: `<exe>/../Frameworks/App.framework/Resources/flutter_assets`;
/// - Linux/Windows: `<exe>/data/flutter_assets`.
///
/// Exposed for unit testing directory resolution without platform overrides.
@visibleForTesting
String? findBundleFlutterAssetFileForTest(
  String assetKey, {
  required String exeDir,
  required bool isIOS,
  required bool isMacOS,
}) {
  final rawSegments = assetKey
      .split('/')
      .where((s) => s.isNotEmpty && s != '.')
      .toList(growable: false);
  if (rawSegments.isEmpty || rawSegments.any((s) => s == '..')) {
    return null;
  }

  final List<String> assetsDirs;
  if (isIOS) {
    assetsDirs = <String>[
      p.join(exeDir, 'Frameworks', 'App.framework', 'flutter_assets'),
      p.join(
        exeDir,
        'Frameworks',
        'App.framework',
        'Resources',
        'flutter_assets',
      ),
      p.join(exeDir, 'flutter_assets'),
    ];
  } else if (isMacOS) {
    assetsDirs = <String>[
      p.normalize(
        p.join(
          exeDir,
          '..',
          'Frameworks',
          'App.framework',
          'Resources',
          'flutter_assets',
        ),
      ),
    ];
  } else {
    assetsDirs = <String>[p.join(exeDir, 'data', 'flutter_assets')];
  }

  // Flutter builds write asset paths using URI segment encoding
  // (e.g. '#foo.opus' -> '%23foo.opus'). Try encoded path first, then raw.
  final encodedSegments = Uri(pathSegments: rawSegments)
      .path
      .split('/')
      .where((s) => s.isNotEmpty)
      .toList(growable: false);

  for (final assetsDir in assetsDirs) {
    if (!Directory(assetsDir).existsSync()) {
      continue;
    }
    final candidates = <String>[
      p.joinAll(<String>[assetsDir, ...encodedSegments]),
      p.joinAll(<String>[assetsDir, ...rawSegments]),
    ];
    for (final candidate in candidates) {
      if (File(candidate).existsSync()) {
        MapLogger.verbose(
          'Found bundle flutter_assets file for "$assetKey" at "$candidate".',
        );
        return candidate;
      }
    }
  }
  return null;
}

/// Attempts fast, non-allocating disk resolution for [assetKey] inside desktop
/// and iOS `flutter_assets` bundles.
String? _tryFindBundleFlutterAssetFile(String assetKey) {
  if (!(Platform.isLinux ||
      Platform.isWindows ||
      Platform.isMacOS ||
      Platform.isIOS)) {
    return null;
  }
  return findBundleFlutterAssetFileForTest(
    assetKey,
    exeDir: p.dirname(Platform.resolvedExecutable),
    isIOS: Platform.isIOS,
    isMacOS: Platform.isMacOS,
  );
}

/// Attempts synchronous resolution for [normalizedSource] via local disk
/// assets in desktop or iOS `flutter_assets`.
///
/// Returns `null` when asynchronous bundle loaders are required (for example
/// DevFS debug assets).
DartResolvedSourceResult? tryResolveSourceSync(String normalizedSource) {
  final scheme = extractUriScheme(normalizedSource);
  if (scheme == 'asset') {
    final key = extractRelativeAssetKey(normalizedSource);
    final diskPath = _tryFindBundleFlutterAssetFile(key);
    if (diskPath != null) {
      MapLogger.debug(
        'Synchronously resolved bundle asset "$normalizedSource" -> "$diskPath".',
      );
      return DartResolvedPath(diskPath);
    }
  }
  return null;
}

/// Asynchronously resolves `asset://`, `content://`, `android.resource://`,
/// `ws://`, and `wss://` [normalizedSource] values on native targets.
///
/// Forwards optional [headers] and [isStaticAnalysis] to
/// [resolveWebSocketStream] when resolving WebSocket streams.
Future<DartResolvedSourceResult> resolveSourceAsync(
  String normalizedSource, {
  Map<String, String>? headers,
  bool isStaticAnalysis = false,
}) async {
  final scheme = extractUriScheme(normalizedSource);
  MapLogger.debug(
    'Resolving native deferred source "$normalizedSource" (scheme=$scheme, '
    'isStaticAnalysis=$isStaticAnalysis).',
  );
  switch (scheme) {
    case 'asset':
      return _resolveAssetNative(normalizedSource);
    case 'content':
    case 'android.resource':
      MapLogger.warn(
        'Android URI "$normalizedSource" is resolved natively by Rust JNI '
        'rather than Dart async resolution.',
      );
      return DartResolvedError(
        MapResult.errorUnsupported,
        'URI scheme "$scheme://" ("$normalizedSource") is handled natively '
        'by Rust on Android.',
      );
    case 'ws':
    case 'wss':
      return resolveWebSocketStream(
        normalizedSource,
        headers: headers,
        isStaticAnalysis: isStaticAnalysis,
      );
    default:
      MapLogger.warn(
        'Unsupported deferred source URI "$normalizedSource" on native target.',
      );
      return DartResolvedError(
        MapResult.errorUnsupported,
        'Unsupported deferred source URI "$normalizedSource".',
      );
  }
}

/// Returns whether a Flutter [ServicesBinding] is active on the current
/// isolate.
bool _hasActiveServicesBinding() {
  try {
    ServicesBinding.instance;
    return true;
  } on FlutterError catch (e) {
    MapLogger.verbose(
      'ServicesBinding inactive on current isolate ($e); bundle asset lookup required.',
    );
    return false;
  } catch (e) {
    MapLogger.verbose(
      'ServicesBinding probe failed ($e); bundle asset lookup required.',
    );
    return false;
  }
}

/// Resolves an `asset://` [normalizedSource] to a local bundle file path or raw
/// bundle bytes via [rootBundle] when running on an isolate with an active [ServicesBinding].
Future<DartResolvedSourceResult> _resolveAssetNative(
  String normalizedSource,
) async {
  final assetKey = extractRelativeAssetKey(normalizedSource);
  if (assetKey.isEmpty || assetKey.split('/').contains('..')) {
    MapLogger.warn('Invalid asset key in "$normalizedSource".');
    return DartResolvedError(
      MapResult.errorInvalidArgs,
      'Invalid asset key in "$normalizedSource".',
    );
  }

  final diskPath = _tryFindBundleFlutterAssetFile(assetKey);
  if (diskPath != null) {
    MapLogger.debug('Resolved asset "$assetKey" to disk path "$diskPath".');
    return DartResolvedPath(diskPath);
  }

  final extHint = extractExtensionHintFromSource(assetKey);
  try {
    if (!_hasActiveServicesBinding()) {
      MapLogger.warn(
        'Cannot load DevFS/unbundled asset "$normalizedSource" in background isolate without ServicesBinding.',
      );
      return DartResolvedError(
        MapResult.errorInvalidState,
        'Cannot load Flutter asset "$normalizedSource" on a background isolate '
        'because the asset was not found in the app bundle on disk and '
        'ServicesBinding is inactive. Ensure the asset is bundled in pubspec.yaml '
        'or pass a local file path / bytes.',
      );
    }

    final data = await rootBundle.load(assetKey);
    MapLogger.debug(
      'Loaded Flutter asset "$assetKey" via rootBundle '
      '(${data.lengthInBytes} bytes, hintExt=$extHint).',
    );
    return DartResolvedBytes(
      data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes),
      hintExt: extHint,
    );
  } on FlutterError catch (e) {
    MapLogger.error('FlutterError loading asset "$assetKey": ${e.message}');
    final msg = e.message;
    if (msg.contains('Unable to load asset')) {
      return DartResolvedError(
        MapResult.errorFileNotFound,
        'Flutter asset not found: "$assetKey". Ensure it is declared under '
        'flutter.assets in pubspec.yaml. ($msg)',
      );
    }
    if (msg.contains('ServicesBinding') || msg.contains('binding')) {
      return DartResolvedError(
        MapResult.errorInvalidState,
        'Cannot load Flutter asset "$normalizedSource" before '
        'WidgetsFlutterBinding.ensureInitialized() is initialized on the main isolate. ($msg)',
      );
    }
    return DartResolvedError(
      MapResult.errorFileNotFound,
      'Failed to load Flutter asset "$assetKey": $msg',
    );
  } catch (e) {
    MapLogger.error('Unexpected error loading asset "$assetKey": $e');
    return DartResolvedError(
      MapResult.errorFileNotFound,
      'Failed to load Flutter asset "$assetKey": $e',
    );
  }
}
