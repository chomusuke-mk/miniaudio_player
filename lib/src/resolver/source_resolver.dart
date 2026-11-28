/// Cross-platform audio source normalization and resolution exports.
///
/// Selects the Web `dart:js_interop` resolver, the Flutter `dart:ui` + `dart:io`
/// resolver, the standalone `dart:io` resolver, or the fallback stub implementation
/// based on the active compilation target.
library;

export 'isolate_token.dart' show RootIsolateToken;
export 'source_resolver_common.dart';
export 'source_resolver_stub.dart'
    if (dart.library.js_interop) 'source_resolver_web.dart'
    if (dart.library.ui) 'source_resolver_io.dart'
    if (dart.library.io) 'source_resolver_dart_io.dart';
