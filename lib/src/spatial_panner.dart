import 'dart:math' as math;

/// Immutable configuration for the dedicated 2D circular music spatial panner DSP stage.
///
/// Uses a listener-centered coordinate system constrained to the unit disk
/// `x² + y² <= 1.0`, where `(0.0, 0.0)` represents the listener's head:
/// - `x` in `[-1.0, 1.0]`: `-1.0` = hard Left, `0.0` = center, `+1.0` = hard Right.
/// - `y` in `[-1.0, 1.0]`: `+1.0` = directly Front, `0.0` = ear axis, `-1.0` = directly Behind.
class SpatialPanner {
  /// Normalized radial threshold below which enabling **Orbit** transports out of the listener center.
  static const double orbitCenterThreshold = 0.20;

  /// Radius of the inner-outer reference ring used when starting **Orbit** from the center.
  static const double orbitDefaultRadius = 0.66;

  /// Default constant clockwise orbital angular speed (`π/4 rad/s` = 45°/s, 8 s per revolution).
  static const double defaultOrbitSpeedRadPerSec = math.pi / 4.0;

  /// Whether circular spatial panning is actively applied.
  final bool enabled;

  /// Horizontal normalized coordinate (`-1.0` Left to `+1.0` Right).
  final double x;

  /// Sagittal normalized coordinate (`-1.0` Back to `+1.0` Front).
  final double y;

  /// Whether the audio source revolves automatically at constant speed around its circumference.
  final bool orbit;

  /// Constant angular speed in radians per second (clockwise from Front when positive).
  final double orbitSpeed;

  /// Creates an immutable [SpatialPanner] configuration.
  ///
  /// For untrusted or gesture-derived coordinates that may fall outside the unit
  /// circle or near center when activating [orbit], prefer [SpatialPanner.clamped].
  const SpatialPanner({
    this.enabled = false,
    this.x = 0.0,
    this.y = 0.0,
    this.orbit = false,
    this.orbitSpeed = defaultOrbitSpeedRadPerSec,
  });

  /// Creates a sanitized [SpatialPanner] whose coordinates stay inside the unit
  /// disk (`hypot(x, y) <= 1.0`), non-finite values normalize cleanly, and positions
  /// closer than [orbitCenterThreshold] transport onto [orbitDefaultRadius] when
  /// [orbit] is enabled (preserving larger radii such as the outer circumference).
  factory SpatialPanner.clamped({
    bool enabled = false,
    double x = 0.0,
    double y = 0.0,
    bool orbit = false,
    double orbitSpeed = defaultOrbitSpeedRadPerSec,
  }) {
    var nx = x.isFinite ? x : 0.0;
    var ny = y.isFinite ? y : 0.0;
    final rSq = nx * nx + ny * ny;
    if (rSq > 1.0) {
      final invR = 1.0 / math.sqrt(rSq);
      nx *= invR;
      ny *= invR;
    }

    final double speed;
    if (!orbitSpeed.isFinite || orbitSpeed.abs() < 1e-4) {
      speed = defaultOrbitSpeedRadPerSec;
    } else {
      final mag = orbitSpeed.abs().clamp(0.05, math.pi * 2.0);
      speed = orbitSpeed.isNegative ? -mag : mag;
    }

    if (orbit) {
      final r = math.sqrt(nx * nx + ny * ny);
      if (r < orbitCenterThreshold) {
        if (r > 1e-4) {
          final scale = orbitDefaultRadius / r;
          nx *= scale;
          ny *= scale;
        } else {
          nx = 0.0;
          ny = orbitDefaultRadius;
        }
      }
    }

    return SpatialPanner(
      enabled: enabled,
      x: nx,
      y: ny,
      orbit: orbit,
      orbitSpeed: speed,
    );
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
    bool? orbit,
    double? orbitSpeed,
  }) {
    return SpatialPanner.clamped(
      enabled: enabled ?? this.enabled,
      x: x ?? this.x,
      y: y ?? this.y,
      orbit: orbit ?? this.orbit,
      orbitSpeed: orbitSpeed ?? this.orbitSpeed,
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
          y == other.y &&
          orbit == other.orbit &&
          orbitSpeed == other.orbitSpeed;

  /// Returns a hash code derived from [enabled], [x], [y], [orbit], and [orbitSpeed].
  @override
  int get hashCode => Object.hash(enabled, x, y, orbit, orbitSpeed);

  /// Returns a human-readable string representation of this [SpatialPanner].
  @override
  String toString() =>
      'SpatialPanner(enabled: $enabled, x: $x, y: $y, orbit: $orbit, orbitSpeed: $orbitSpeed)';
}
