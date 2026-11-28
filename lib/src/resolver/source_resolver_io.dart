/// Native `dart:io` source normalization and deferred URI resolver.
///
/// @docImport '../api/miniaudio_player.dart';
library;

import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show FlutterError;
import 'package:flutter/services.dart'
    show
        BackgroundIsolateBinaryMessenger,
        RootIsolateToken,
        ServicesBinding,
        rootBundle;
import 'package:path/path.dart' as p;

import '../api/logger.dart';
import '../api/player_exception.dart';
import 'source_resolver_common.dart';
import 'ws_stream_provider.dart';

/// Whether native Android `AAssetManager` can resolve `asset://` directly in Rust
/// without needing a Flutter platform channel or [RootIsolateToken].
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

/// Registers [token] so background isolates can fall back to the `'flutter/assets'`
/// channel when NDK `AAssetManager` / disk bundle paths cannot locate a Flutter asset
/// (e.g. DevFS hot-reload assets). Does nothing when [token] is `null`.
void registerSourceResolverIsolateToken(RootIsolateToken? token) {
  if (token == null) return;
  BackgroundIsolateBinaryMessenger.ensureInitialized(token);
  MapLogger.debug(
    'Initialized BackgroundIsolateBinaryMessenger with RootIsolateToken.',
  );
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

/// Attempts fast, non-allocating disk resolution for [assetKey] inside desktop
/// `flutter_assets` bundles.
///
/// Checks `<exe>/data/flutter_assets` on Linux/Windows and
/// `<exe>/../Frameworks/App.framework/Resources/flutter_assets` on macOS.
/// Returns `null` on non-desktop targets or if the asset is not found on disk.
String? _tryFindDesktopFlutterAssetFile(String assetKey) {
  if (!(Platform.isLinux || Platform.isWindows || Platform.isMacOS)) {
    return null;
  }

  final rawSegments = assetKey
      .split('/')
      .where((s) => s.isNotEmpty && s != '.')
      .toList(growable: false);
  if (rawSegments.isEmpty || rawSegments.any((s) => s == '..')) {
    return null;
  }

  final exeDir = p.dirname(Platform.resolvedExecutable);
  final assetsDir = Platform.isMacOS
      ? p.normalize(
          p.join(
            exeDir,
            '..',
            'Frameworks',
            'App.framework',
            'Resources',
            'flutter_assets',
          ),
        )
      : p.join(exeDir, 'data', 'flutter_assets');

  if (!Directory(assetsDir).existsSync()) {
    return null;
  }

  // Flutter Desktop writes asset paths using URI segment encoding
  // (e.g. '#foo.opus' -> '%23foo.opus'). Try encoded path first, then raw.
  final encodedSegments = Uri(pathSegments: rawSegments)
      .path
      .split('/')
      .where((s) => s.isNotEmpty)
      .toList(growable: false);
  final candidates = <String>[
    p.joinAll(<String>[assetsDir, ...encodedSegments]),
    p.joinAll(<String>[assetsDir, ...rawSegments]),
  ];

  for (final candidate in candidates) {
    if (File(candidate).existsSync()) {
      MapLogger.verbose(
        'Found desktop flutter_assets file for "$assetKey" at "$candidate".',
      );
      return candidate;
    }
  }
  return null;
}

/// Attempts synchronous resolution for [normalizedSource] via local disk
/// assets in desktop `flutter_assets`.
///
/// Returns `null` when asynchronous platform channels or bundle loaders are
/// required.
DartResolvedSourceResult? tryResolveSourceSync(String normalizedSource) {
  final scheme = extractUriScheme(normalizedSource);
  if (scheme == 'asset') {
    final key = extractRelativeAssetKey(normalizedSource);
    final diskPath = _tryFindDesktopFlutterAssetFile(key);
    if (diskPath != null) {
      MapLogger.debug(
        'Synchronously resolved desktop asset "$normalizedSource" -> "$diskPath".',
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
      'ServicesBinding inactive on current isolate ($e); using '
      'BackgroundIsolateBinaryMessenger.',
    );
    return false;
  } catch (e) {
    MapLogger.verbose(
      'ServicesBinding probe failed ($e); using '
      'BackgroundIsolateBinaryMessenger.',
    );
    return false;
  }
}

/// Resolves an `asset://` [normalizedSource] to a desktop file path or raw
/// bundle bytes via [rootBundle] or [BackgroundIsolateBinaryMessenger].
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

  final diskPath = _tryFindDesktopFlutterAssetFile(assetKey);
  if (diskPath != null) {
    MapLogger.debug('Resolved asset "$assetKey" to disk path "$diskPath".');
    return DartResolvedPath(diskPath);
  }

  final extHint = extractExtensionHintFromSource(assetKey);
  try {
    if (_hasActiveServicesBinding()) {
      final data = await rootBundle.load(assetKey);
      MapLogger.debug(
        'Loaded Flutter asset "$assetKey" via rootBundle '
        '(${data.lengthInBytes} bytes, hintExt=$extHint).',
      );
      return DartResolvedBytes(
        data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes),
        hintExt: extHint,
      );
    }

    // Background isolate path: `rootBundle` ignores BackgroundIsolateBinaryMessenger,
    // so send directly to the engine's `'flutter/assets'` channel.
    final encodedKey = Uri(path: Uri.encodeFull(assetKey)).path;
    final keyBytes = Uint8List.fromList(utf8.encode(encodedKey));
    final data = await BackgroundIsolateBinaryMessenger.instance.send(
      'flutter/assets',
      keyBytes.buffer.asByteData(),
    );
    if (data == null) {
      MapLogger.warn('Flutter asset "$assetKey" not found on flutter/assets.');
      return DartResolvedError(
        MapResult.errorFileNotFound,
        'Flutter asset not found: "$assetKey". Ensure it is declared under '
        'flutter.assets in pubspec.yaml.',
      );
    }
    MapLogger.debug(
      'Loaded Flutter asset "$assetKey" via BackgroundIsolateBinaryMessenger '
      '(${data.lengthInBytes} bytes, hintExt=$extHint).',
    );
    return DartResolvedBytes(
      data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes),
      hintExt: extHint,
    );
  } on StateError catch (e) {
    MapLogger.error(
      'Failed loading asset "$normalizedSource" without RootIsolateToken: $e',
    );
    return DartResolvedError(
      MapResult.errorInvalidState,
      'Cannot load Flutter asset "$normalizedSource" in a background isolate '
      'because RootIsolateToken has not been initialized. Obtain '
      'RootIsolateToken.instance on the main isolate and pass it to '
      'MiniaudioPlayer.ensureInitialized(rootIsolateToken: token). ($e)',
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
        'Cannot load Flutter asset "$normalizedSource" before Flutter bindings '
        'or RootIsolateToken are initialized. Call '
        'WidgetsFlutterBinding.ensureInitialized() on the main isolate or pass '
        'RootIsolateToken.instance to MiniaudioPlayer.ensureInitialized('
        'rootIsolateToken: token) in background isolates. ($msg)',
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
