import 'dart:math' as math;

/// Immutable configuration for the dedicated 2D circular music spatial panner DSP stage.
///
/// Uses a listener-centered coordinate system constrained to the unit disk
/// `x² + y² <= 1.0`, where `(0.0, 0.0)` represents the listener's head:
/// - `x` in `[-1.0, 1.0]`: `-1.0` = hard Left, `0.0` = center, `+1.0` = hard Right.
/// - `y` in `[-1.0, 1.0]`: `+1.0` = directly Front, `0.0` = ear axis, `-1.0` = directly Behind.
class SpatialPanner {
  /// Whether circular spatial panning is actively applied.
  final bool enabled;

  /// Horizontal normalized coordinate (`-1.0` Left to `+1.0` Right).
  final double x;

  /// Sagittal normalized coordinate (`-1.0` Back to `+1.0` Front).
  final double y;

  /// Creates an immutable [SpatialPanner] configuration.
  ///
  /// For untrusted or gesture-derived coordinates that may fall slightly outside
  /// the unit circle, prefer [SpatialPanner.clamped].
  const SpatialPanner({
    this.enabled = false,
    this.x = 0.0,
    this.y = 0.0,
  });

  /// Creates a [SpatialPanner] whose `(x, y)` coordinates are normalized inside
  /// the unit circle (`hypot(x, y) <= 1.0`) with non-finite values reset to `0.0`.
  factory SpatialPanner.clamped({
    bool enabled = false,
    double x = 0.0,
    double y = 0.0,
  }) {
    var nx = x.isFinite ? x : 0.0;
    var ny = y.isFinite ? y : 0.0;
    final rSq = nx * nx + ny * ny;
    if (rSq > 1.0) {
      final invR = 1.0 / math.sqrt(rSq);
      nx *= invR;
      ny *= invR;
    }
    return SpatialPanner(enabled: enabled, x: nx, y: ny);
  }

  /// Completely disabled and bypassed spatial panner at the listener origin.
  static const SpatialPanner off = SpatialPanner();

  /// Active spatial panner positioned neutrally at the listener origin `(0.0, 0.0)`.
  static const SpatialPanner center = SpatialPanner(
    enabled: true,
    x: 0.0,
    y: 0.0,
  );

  /// Radial normalized distance from the listener center in `[0.0, 1.0]`.
  double get distance => math.min(1.0, math.sqrt(x * x + y * y));

  /// Azimuth angle in degrees (`0°` = front, `+90°` = right, `-90°` = left, `±180°` = back).
  double get azimuthDegrees =>
      (x == 0.0 && y == 0.0) ? 0.0 : math.atan2(x, y) * (180.0 / math.pi);

  /// Returns a clamped copy of this [SpatialPanner] with modified fields.
  SpatialPanner copyWith({
    bool? enabled,
    double? x,
    double? y,
  }) {
    return SpatialPanner.clamped(
      enabled: enabled ?? this.enabled,
      x: x ?? this.x,
      y: y ?? this.y,
    );
  }

  /// Returns `true` if [other] is a [SpatialPanner] with identical settings.
  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SpatialPanner &&
          runtimeType == other.runtimeType &&
          enabled == other.enabled &&
          x == other.x &&
          y == other.y;

  /// Returns a hash code derived from [enabled], [x], and [y].
  @override
  int get hashCode => Object.hash(enabled, x, y);

  /// Returns a human-readable string representation of this [SpatialPanner].
  @override
  String toString() => 'SpatialPanner(enabled: $enabled, x: $x, y: $y)';
}
