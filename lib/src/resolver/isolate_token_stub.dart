/// Opaque placeholder for [RootIsolateToken] when running in standalone Dart
/// without `dart:ui`.
library;

/// Placeholder token matching Flutter's `RootIsolateToken` type signature when
/// running outside the Flutter runtime.
abstract final class RootIsolateToken {
  const RootIsolateToken._();

  /// Always returns `null` outside the Flutter runtime.
  static RootIsolateToken? get instance => null;
}
