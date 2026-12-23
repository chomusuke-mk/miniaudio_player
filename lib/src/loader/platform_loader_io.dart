import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:io';
import 'dart:isolate';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:meta/meta.dart' show visibleForTesting;
import 'package:path/path.dart' as p;

import '../api/logger.dart';
import '../rust/frb_generated.dart';

const _nativeAssetId = 'package:miniaudio_player/miniaudio_player';

/// Resolves and opens the native `miniaudio_player` dynamic library across all
/// Dart and Flutter execution environments.
///
/// Checks [customLibraryPath] and the `MINIAUDIO_PLAYER_LIB_PATH` environment
/// variable first, probes Native Assets and AOT bundle candidate directories,
/// and finally falls back to Flutter Rust Bridge's default loader.
Future<ExternalLibrary?> resolvePlatformExternalLibrary({
  String? customLibraryPath,
}) async {
  // 1. Explicit custom path or environment override.
  final overridePath =
      customLibraryPath ?? Platform.environment['MINIAUDIO_PLAYER_LIB_PATH'];
  if (overridePath != null && overridePath.trim().isNotEmpty) {
    final trimmed = overridePath.trim();
    MapLogger.debug('Opening native library from override path "$trimmed".');
    return ExternalLibrary.open(trimmed);
  }

  final libName = _platformLibraryFileName();

  // 2. Probe Native Assets hook & AOT bundle locations in deterministic order.
  for (final candidatePath in await _nativeAssetCandidatePaths(libName)) {
    final file = File(candidatePath);
    if (!file.existsSync()) continue;
    try {
      final absPath = file.absolute.path;
      MapLogger.debug('Opening native library candidate "$absPath".');
      return ExternalLibrary.open(absPath);
    } catch (e) {
      // Continue probing if a candidate is for another architecture or unreadable.
      MapLogger.debug(
        'Failed to open native library candidate "${file.absolute.path}": $e',
      );
    }
  }

  // 3. Fall back to FRB's default loader (covers Android APK jniLibs,
  //    iOS/macOS Frameworks, and local rust/target/release/).
  MapLogger.debug(
    'Falling back to Flutter Rust Bridge default external library loader for "$libName".',
  );
  return await loadExternalLibrary(RustLib.kDefaultExternalLibraryLoaderConfig);
}

/// Builds an ordered list of candidate filesystem paths for [libName] based on
/// whether the current process is an AOT bundle or a test/JIT VM runner.
Future<List<String>> _nativeAssetCandidatePaths(String libName) async {
  final paths = <String>[];
  var isFlutterTester = false;

  // A. Standalone AOT / Flutter Desktop app bundle paths (probed first when
  //    running as a compiled application rather than the Dart/Flutter test VM).
  try {
    final resolvedExe = File(Platform.resolvedExecutable);
    final exeName = p.basename(resolvedExe.path).toLowerCase();
    isFlutterTester =
        exeName == 'flutter_tester' || exeName == 'flutter_tester.exe';
    final isDartVm = exeName == 'dart' ||
        exeName == 'dart.exe' ||
        exeName == 'dartvm' ||
        exeName == 'dartvm.exe';
    if (!isFlutterTester && !isDartVm) {
      if (!Platform.isAndroid) {
        final exeDir = resolvedExe.parent.path;
        if (Platform.isMacOS || Platform.isIOS) {
          // Flutter macOS framework (`<app>.app/Contents/Frameworks/miniaudio_player.framework/miniaudio_player`).
          paths.add(
            p.normalize(
              p.join(
                exeDir,
                '..',
                'Frameworks',
                'miniaudio_player.framework',
                'miniaudio_player',
              ),
            ),
          );
          // Flutter iOS framework (`Runner.app/Frameworks/miniaudio_player.framework/miniaudio_player`).
          paths.add(
            p.join(
              exeDir,
              'Frameworks',
              'miniaudio_player.framework',
              'miniaudio_player',
            ),
          );
        }
        // Flutter Linux bundle (`<bundle>/lib/libminiaudio_player.so`).
        paths.add(p.join(exeDir, 'lib', libName));
        // `dart build cli` AOT bundle (`<bundle>/bin/../lib/...`).
        paths.add(p.normalize(p.join(exeDir, '..', 'lib', libName)));
        // Flutter Windows bundle (DLL sits directly beside the `.exe`).
        paths.add(p.join(exeDir, libName));
      }
      // Never probe workspace-relative CWD paths (`rust/target/`, `.dart_tool/`)
      // when running inside a compiled app bundle; let `loadExternalLibrary`
      // resolve `@rpath` / APK `jniLibs` / system search paths next.
      return paths;
    }
  } catch (e) {
    MapLogger.debug(
      'Could not inspect Platform.resolvedExecutable while probing native library paths: $e',
    );
  }

  final roots = await _resolveSearchRoots();

  void addDartNativeAssets(String root) {
    paths.addAll(
      resolveNativeAssetsManifestPaths(
        File(p.join(root, '.dart_tool', 'native_assets.yaml')),
      ),
    );
    paths.addAll(
      resolveHooksRunnerLibraryPaths(
        Directory(p.join(root, '.dart_tool')),
        libName,
      ),
    );
    paths.add(p.join(root, '.dart_tool', 'lib', libName));
  }

  void addFlutterNativeAssets(String root) {
    paths.add(
      p.join(root, 'build', 'native_assets', Platform.operatingSystem, libName),
    );
    paths.addAll(
      resolveNativeAssetsManifestPaths(
        File(
          p.join(
            root,
            'build',
            'native_assets',
            Platform.operatingSystem,
            'native_assets.json',
          ),
        ),
      ),
    );
  }

  // B & C. Prioritize the directory actively written by the current test/JIT runner
  // (`flutter_tester` writes `build/native_assets/<os>/`; `dart` writes
  // `.dart_tool/native_assets.yaml`, `.dart_tool/hooks_runner/`, or `.dart_tool/lib/`).
  if (isFlutterTester) {
    for (final root in roots) {
      addFlutterNativeAssets(root);
    }
    for (final root in roots) {
      addDartNativeAssets(root);
    }
  } else {
    for (final root in roots) {
      addDartNativeAssets(root);
    }
    for (final root in roots) {
      addFlutterNativeAssets(root);
    }
  }

  // D. Local workspace cargo target fallbacks (for direct cargo builds without hooks).
  for (final root in roots) {
    for (final profile in ['release', 'debug']) {
      paths.add(p.join(root, 'rust', 'target', profile, libName));
    }
  }

  final deduped = <String>[];
  final seen = <String>{};
  for (final candidate in paths) {
    final key = p.canonicalize(candidate);
    if (seen.add(key)) {
      deduped.add(candidate);
    }
  }
  return deduped;
}

/// Resolves ordered, deduplicated workspace search roots from the current
/// isolate's package configuration and working directory.
Future<List<String>> _resolveSearchRoots() async {
  final rawRoots = <String>[];
  try {
    final pkgConfigUri = await Isolate.packageConfig;
    if (pkgConfigUri != null && pkgConfigUri.isScheme('file')) {
      final parentDir = File.fromUri(pkgConfigUri).parent;
      final rootDir = p.basename(parentDir.path).toLowerCase() == '.dart_tool'
          ? parentDir.parent
          : parentDir;
      rawRoots.add(rootDir.path);
    }
  } catch (e) {
    MapLogger.debug(
      'Could not resolve Isolate.packageConfig while probing native library roots: $e',
    );
  }
  rawRoots.add(Directory.current.path);
  rawRoots.add(Directory.current.parent.path);

  final roots = <String>[];
  final seen = <String>{};
  for (final dir in rawRoots) {
    final key = p.canonicalize(dir);
    if (seen.add(key)) {
      roots.add(dir);
    }
  }
  return roots;
}

/// Parses a Dart/Flutter `native_assets.yaml` or `native_assets.json` manifest
/// and returns candidate file paths for [_nativeAssetId] matching [operatingSystem].
@visibleForTesting
List<String> resolveNativeAssetsManifestPaths(
  File manifestFile, {
  String? operatingSystem,
}) {
  if (!manifestFile.existsSync()) return const <String>[];
  try {
    final jsonBody = manifestFile
        .readAsLinesSync()
        .where((line) => !line.trimLeft().startsWith('#'))
        .join('\n');
    final decoded = jsonDecode(jsonBody);
    if (decoded is! Map<String, dynamic>) return const <String>[];

    final assetsMap = decoded['native-assets'];
    if (assetsMap is! Map<String, dynamic>) return const <String>[];

    final os = (operatingSystem ?? Platform.operatingSystem).toLowerCase();
    final results = <String>[];

    for (final entry in assetsMap.entries) {
      final targetLower = entry.key.toLowerCase();
      if (targetLower != os && !targetLower.startsWith('${os}_')) continue;

      final targetAssets = entry.value;
      if (targetAssets is! Map<String, dynamic>) continue;

      final assetEntry = targetAssets[_nativeAssetId];
      if (assetEntry is! List<dynamic> || assetEntry.length < 2) continue;

      final linkType = assetEntry[0];
      final rawLocation = assetEntry[1];
      if (linkType is! String ||
          rawLocation is! String ||
          rawLocation.isEmpty) {
        continue;
      }

      if (linkType == 'absolute') {
        if (rawLocation.startsWith('file://')) {
          final uri = Uri.tryParse(rawLocation);
          if (uri != null && uri.isScheme('file')) {
            try {
              results.add(uri.toFilePath(windows: os == 'windows'));
            } catch (_) {}
          }
        } else {
          results.add(rawLocation);
        }
      } else if (linkType == 'relative') {
        results.add(
          p.normalize(p.join(manifestFile.parent.path, rawLocation)),
        );
      }
    }

    return results;
  } catch (e) {
    MapLogger.debug(
      'Failed to parse native assets manifest "${manifestFile.path}": $e',
    );
    return const <String>[];
  }
}

/// Resolves compiled [libName] candidate paths from `.dart_tool/hooks_runner/`
/// metadata (`output.json`) and non-recursive `shared/.../build/` fallback directories.
@visibleForTesting
List<String> resolveHooksRunnerLibraryPaths(
  Directory dartToolDir,
  String libName,
) {
  if (!dartToolDir.existsSync()) return const <String>[];

  final results = <String>[];
  final seen = <String>{};
  final expectedNameLower = libName.toLowerCase();

  void addUnique(String candidate) {
    if (seen.add(p.canonicalize(candidate))) {
      results.add(candidate);
    }
  }

  // 1. Inspect `.dart_tool/hooks_runner/miniaudio_player/<hash>/output.json`
  //    (direct subdirectories only).
  final hookRunsDir = Directory(
    p.join(dartToolDir.path, 'hooks_runner', 'miniaudio_player'),
  );
  if (hookRunsDir.existsSync()) {
    final recorded = <({String path, DateTime sortTime})>[];
    try {
      for (final entity in hookRunsDir.listSync(followLinks: false)) {
        if (entity is! Directory) continue;
        final outputFile = File(p.join(entity.path, 'output.json'));
        if (!outputFile.existsSync()) continue;

        try {
          final decoded = jsonDecode(outputFile.readAsStringSync());
          if (decoded is! Map<String, dynamic>) continue;

          final status = decoded['status'];
          if (status is String && status != 'success') continue;

          final assets = decoded['assets'];
          if (assets is! List<dynamic>) continue;

          DateTime? parsedTimestamp;
          final rawTs = decoded['timestamp'];
          if (rawTs is String) {
            parsedTimestamp = DateTime.tryParse(rawTs);
          }
          final sortTime = parsedTimestamp ?? outputFile.statSync().modified;

          for (final item in assets) {
            if (item is! Map<String, dynamic>) continue;
            final encoding = item['encoding'];
            final assetMap = encoding is Map<String, dynamic> ? encoding : item;

            final id = assetMap['id'];
            if (id is String && id != _nativeAssetId) continue;

            final rawFile = assetMap['file'];
            if (rawFile is! String || rawFile.isEmpty) continue;

            String? filePath;
            if (rawFile.startsWith('file://')) {
              final uri = Uri.tryParse(rawFile);
              if (uri != null && uri.isScheme('file')) {
                try {
                  filePath = uri.toFilePath();
                } catch (_) {}
              }
            } else {
              filePath = rawFile;
            }
            if (filePath == null) continue;
            if (p.basename(filePath).toLowerCase() != expectedNameLower) {
              continue;
            }

            recorded.add((path: filePath, sortTime: sortTime));
          }
        } catch (e) {
          MapLogger.debug(
            'Ignoring unreadable hook output "${outputFile.path}": $e',
          );
        }
      }
    } catch (e) {
      MapLogger.debug(
        'Failed scanning hook run directory "${hookRunsDir.path}": $e',
      );
    }

    recorded.sort((a, b) => b.sortTime.compareTo(a.sortTime));
    for (final entry in recorded) {
      addUnique(entry.path);
    }
  }

  // 2. Fallback scan of `.dart_tool/hooks_runner/shared/miniaudio_player/build/`
  //    (strictly non-recursive to avoid walking `cargo_target/` trees).
  final sharedBuildDir = Directory(
    p.join(
      dartToolDir.path,
      'hooks_runner',
      'shared',
      'miniaudio_player',
      'build',
    ),
  );
  if (sharedBuildDir.existsSync()) {
    final shared = <({String path, DateTime modified})>[];
    try {
      final directFile = File(p.join(sharedBuildDir.path, libName));
      if (directFile.existsSync()) {
        shared.add(
          (path: directFile.path, modified: directFile.statSync().modified),
        );
      }

      for (final entity in sharedBuildDir.listSync(followLinks: false)) {
        if (entity is! Directory) continue;
        if (p.basename(entity.path).toLowerCase() == 'cargo_target') continue;
        final candidate = File(p.join(entity.path, libName));
        if (candidate.existsSync()) {
          shared.add(
            (path: candidate.path, modified: candidate.statSync().modified),
          );
        }
      }
    } catch (e) {
      MapLogger.debug(
        'Failed scanning shared hooks build directory "${sharedBuildDir.path}": $e',
      );
    }

    shared.sort((a, b) => b.modified.compareTo(a.modified));
    for (final entry in shared) {
      addUnique(entry.path);
    }
  }

  return results;
}

/// Returns the platform-specific shared library filename for the current OS.
///
/// Throws [UnsupportedError] on unrecognized operating systems.
String _platformLibraryFileName() {
  if (Platform.isLinux || Platform.isAndroid) {
    return 'libminiaudio_player.so';
  }
  if (Platform.isMacOS || Platform.isIOS) {
    return 'libminiaudio_player.dylib';
  }
  if (Platform.isWindows) {
    return 'miniaudio_player.dll';
  }
  MapLogger.error(
    'Unsupported operating system for native library resolution: ${Platform.operatingSystem}.',
  );
  throw UnsupportedError(
    'Unsupported operating system: ${Platform.operatingSystem}',
  );
}

/// Ensures the current Dart isolate is counted in the native [library] live
/// isolate counter before `RustLib.init` runs.
///
/// Prevents multi-isolate shutdown hangs in Flutter Rust Bridge 2.x.
void registerIsolateWithLibrary(ExternalLibrary library) {
  _loadedNativeLibrary ??= library.ffiDynamicLibrary;
  if (_isolateRegistration != null) return;
  try {
    final createShutdownCallback = library.ffiDynamicLibrary.lookupFunction<
        ffi.Pointer<ffi.NativeFinalizerFunction> Function(),
        ffi.Pointer<ffi.NativeFinalizerFunction>
            Function()>('frb_create_shutdown_callback');
    _isolateRegistration = _IsolateRegistration(createShutdownCallback());
    MapLogger.debug(
      'Registered current Dart isolate shutdown callback with native library.',
    );
  } catch (e) {
    // Non-fatal if symbol is absent in mock mode.
    MapLogger.debug(
      'Skipped isolate shutdown callback registration (symbol absent or unavailable): $e',
    );
  }
}

/// Cached reference to the native dynamic library loaded during engine setup.
ffi.DynamicLibrary? _loadedNativeLibrary;

/// Returns the native dynamic library bound during engine initialization, or
/// `null` if none has been registered yet.
ffi.DynamicLibrary? get loadedNativeDynamicLibrary => _loadedNativeLibrary;

/// Isolate-scoped sentinel keeping the native shutdown finalizer attached.
_IsolateRegistration? _isolateRegistration;

/// Finalizable token that triggers the native FRB shutdown callback when the
/// current Dart isolate exits.
final class _IsolateRegistration implements ffi.Finalizable {
  /// Creates an [_IsolateRegistration] bound to the native finalizer
  /// [callback].
  _IsolateRegistration(ffi.Pointer<ffi.NativeFinalizerFunction> callback)
      : _finalizer = ffi.NativeFinalizer(callback) {
    _finalizer.attach(this, ffi.Pointer.fromAddress(0));
  }

  /// Retained native finalizer handle so it remains active for the isolate
  /// lifetime.
  // ignore: unused_field
  final ffi.NativeFinalizer _finalizer;
}
