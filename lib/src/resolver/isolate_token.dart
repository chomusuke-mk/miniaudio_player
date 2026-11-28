/// Conditional export for [RootIsolateToken] across Flutter and standalone Dart.
///
/// Re-exports Flutter's `RootIsolateToken` when `dart:ui` is available, and
/// falls back to an opaque placeholder stub in pure Dart environments.
library;

export 'isolate_token_stub.dart'
    if (dart.library.ui) 'isolate_token_flutter.dart';
