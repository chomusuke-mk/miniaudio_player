import 'dart:math' as math;

import 'package:flutter/gestures.dart' show EagerGestureRecognizer;
import 'package:material_ui/material_ui.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

import '../../../core/preview/studio_preview.dart';
import '../../../core/theme/studio_colors.dart';
import '../../../shared/widgets/dsp_sub_card.dart';

/// Pure presentational sub-card panel for the dedicated 2D circular **Spatial Panner**
/// DSP stage, rendering the live listener-centered stream state emitted by Rust.
class SpatialPannerPanel extends StatelessWidget {
  /// Maximum rendered square dimension of the circular spatial stage in logical pixels.
  static const double maxStageExtent = 164.0;

  /// Ratio of the active circular boundary radius to the square canvas extent.
  static const double stageRadiusFactor = 0.40;

  /// Current immutable [SpatialPanner] configuration emitted by Rust and rendered by this panel.
  final SpatialPanner spatialPanner;

  /// Invoked when the user toggles the spatial panner power switch.
  final ValueChanged<bool> onToggle;

  /// Invoked with normalized `(x, y)` unit-circle coordinates as the user taps or drags
  /// inside the stage.
  final void Function(double x, double y) onPositionChanged;

  /// Invoked when the user toggles automatic **Orbit** rotation on the Rust DSP stage.
  final ValueChanged<bool> onToggleOrbit;

  /// Invoked when the user resets the audio source back to the listener center `(0, 0)`.
  final VoidCallback onReset;

  /// Creates a [SpatialPannerPanel] displaying [spatialPanner] with [onToggle],
  /// [onPositionChanged], [onToggleOrbit], and [onReset] callbacks.
  const SpatialPannerPanel({
    super.key,
    required this.spatialPanner,
    required this.onToggle,
    required this.onPositionChanged,
    required this.onToggleOrbit,
    required this.onReset,
  });

  /// Formats [degrees] as a compact signed integer angle string (e.g. `+45°`, `-90°`, `0°`).
  static String _formatAzimuth(double degrees) {
    final rounded = degrees.round();
    if (rounded > 0) return '+$rounded°';
    return '$rounded°';
  }

  /// Formats normalized coordinate [value] with an explicit sign prefix.
  static String _formatSignedCoord(double value) {
    final normalized = value.abs() < 0.005 ? 0.0 : value;
    final prefix = normalized >= 0.0 ? '+' : '';
    return '$prefix${normalized.toStringAsFixed(2)}';
  }

  /// Maps pointer coordinates [localPosition] inside a square stage of side [size]
  /// into normalized unit-disk `(x, y)` coordinates and dispatches [onPositionChanged].
  void _handleStageOffset(Offset localPosition, double size) {
    if (size <= 0.0) return;
    final radius = size * stageRadiusFactor;
    if (radius <= 0.0) return;
    final cx = size * 0.5;
    final cy = size * 0.5;
    final nx = (localPosition.dx - cx) / radius;
    final ny = -(localPosition.dy - cy) / radius;
    final clamped = SpatialPanner.clamped(
      enabled: spatialPanner.enabled,
      x: nx,
      y: ny,
      orbit: false,
      orbitSpeed: spatialPanner.orbitSpeed,
    );
    onPositionChanged(clamped.x, clamped.y);
  }

  /// Builds the descriptive status line shown beneath the sub-card header.
  String _buildSubtitle() {
    if (!spatialPanner.enabled) {
      return 'Inactive: 360° ILD/ITD circular stage panner';
    }
    if (spatialPanner.orbit) {
      return 'Orbit: Az ${_formatAzimuth(spatialPanner.azimuthDegrees)} • Ring ${(spatialPanner.distance * 100).round()}%';
    }
    if (spatialPanner.distance < 0.03) {
      return 'Active: Centered • Listener origin';
    }
    return 'Active: Az ${_formatAzimuth(spatialPanner.azimuthDegrees)} • Dist ${(spatialPanner.distance * 100).round()}%';
  }

  /// Builds a compact bordered action pill for footer controls (`Center`, `Orbit`).
  Widget _buildFooterPill({
    required Key key,
    required IconData icon,
    required String label,
    required bool highlighted,
    required VoidCallback onTap,
  }) {
    return InkWell(
      key: key,
      onTap: onTap,
      borderRadius: BorderRadius.circular(14),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
        decoration: BoxDecoration(
          color: highlighted
              ? StudioColors.accentEmerald.withValues(alpha: 0.14)
              : const Color(0xFF0C1424),
          borderRadius: BorderRadius.circular(14),
          border: Border.all(
            color: highlighted
                ? StudioColors.accentEmerald.withValues(alpha: 0.55)
                : StudioColors.cardBorder,
          ),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              icon,
              size: 12,
              color: highlighted
                  ? StudioColors.accentEmerald
                  : StudioColors.textMuted,
            ),
            const SizedBox(width: 4),
            Text(
              label,
              style: TextStyle(
                fontSize: 9.5,
                fontWeight: FontWeight.w700,
                color: highlighted
                    ? StudioColors.accentEmerald
                    : StudioColors.textSecondary,
              ),
            ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final isEnabled = spatialPanner.enabled;
    final isOrbiting = spatialPanner.orbit;
    final distance = spatialPanner.distance;
    final isAtCenter = distance < 0.015 && !isOrbiting;

    return DspSubCard(
      icon: Icons.radar,
      title: 'Spatial Panner',
      subtitle: _buildSubtitle(),
      enabled: isEnabled,
      accentColor: StudioColors.accentEmerald,
      onToggle: onToggle,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(
                maxWidth: maxStageExtent,
                maxHeight: maxStageExtent,
              ),
              child: AspectRatio(
                aspectRatio: 1.0,
                child: Builder(
                  builder: (stageContext) {
                    void handleInteraction(Offset localPosition) {
                      final box = stageContext.findRenderObject() as RenderBox?;
                      if (box == null || !box.hasSize) return;
                      _handleStageOffset(localPosition, box.size.shortestSide);
                    }

                    return RawGestureDetector(
                      key: const Key('spatial_panner_pad'),
                      behavior: HitTestBehavior.opaque,
                      gestures: <Type, GestureRecognizerFactory>{
                        EagerGestureRecognizer:
                            GestureRecognizerFactoryWithHandlers<
                              EagerGestureRecognizer
                            >(
                              EagerGestureRecognizer.new,
                              (EagerGestureRecognizer _) {},
                            ),
                      },
                      child: Listener(
                        behavior: HitTestBehavior.opaque,
                        onPointerDown: (event) =>
                            handleInteraction(event.localPosition),
                        onPointerMove: (event) =>
                            handleInteraction(event.localPosition),
                        child: CustomPaint(
                          size: const Size.square(maxStageExtent),
                          painter: _SpatialPannerPainter(
                            x: spatialPanner.x,
                            y: spatialPanner.y,
                            enabled: isEnabled,
                            orbit: isOrbiting,
                            orbitRadius: distance,
                            accentColor: StudioColors.accentEmerald,
                            radiusFactor: stageRadiusFactor,
                          ),
                        ),
                      ),
                    );
                  },
                ),
              ),
            ),
          ),
          const SizedBox(height: 6),
          SizedBox(
            width: double.infinity,
            child: Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 8,
              runSpacing: 6,
              children: [
                Text(
                  'X ${_formatSignedCoord(spatialPanner.x)}  Y ${_formatSignedCoord(spatialPanner.y)}',
                  style: TextStyle(
                    fontSize: 9.5,
                    fontWeight: FontWeight.w600,
                    fontFamily: 'monospace',
                    color: isEnabled
                        ? StudioColors.textSecondary
                        : StudioColors.textMuted,
                  ),
                ),
                Wrap(
                  spacing: 6,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    _buildFooterPill(
                      key: const Key('spatial_panner_reset_button'),
                      icon: Icons.center_focus_strong,
                      label: 'Center',
                      highlighted: !isAtCenter,
                      onTap: onReset,
                    ),
                    _buildFooterPill(
                      key: const Key('spatial_panner_orbit_button'),
                      icon: Icons.autorenew,
                      label: 'Orbit',
                      highlighted: isOrbiting,
                      onTap: () => onToggleOrbit(!isOrbiting),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// Custom painter rendering the circular 360° sound stage, central listener node,
/// cardinal orientation labels, optional orbital ring highlight, acoustic azimuth beam,
/// and draggable source orb.
class _SpatialPannerPainter extends CustomPainter {
  /// Normalized horizontal coordinate (`-1.0` left to `+1.0` right).
  final double x;

  /// Normalized sagittal coordinate (`-1.0` back to `+1.0` front).
  final double y;

  /// Whether the spatial panner stage is enabled.
  final bool enabled;

  /// Whether circular Orbit mode is actively running.
  final bool orbit;

  /// Normalized orbital radius (`0.0..=1.0`).
  final double orbitRadius;

  /// Accent color for the active circle boundary, acoustic beam, and source orb.
  final Color accentColor;

  /// Radius ratio relative to the shortest side of the painted square canvas.
  final double radiusFactor;

  const _SpatialPannerPainter({
    required this.x,
    required this.y,
    required this.enabled,
    required this.orbit,
    required this.orbitRadius,
    required this.accentColor,
    required this.radiusFactor,
  });

  @override
  void paint(Canvas canvas, Size size) {
    final center = Offset(size.width * 0.5, size.height * 0.5);
    final shortest = math.min(size.width, size.height);
    final radius = shortest * radiusFactor;
    if (radius <= 0.0) return;

    // 1. Subtle circular stage disk fill
    final diskPaint = Paint()
      ..shader = RadialGradient(
        colors: [
          (enabled ? accentColor : StudioColors.textMuted).withValues(
            alpha: 0.12,
          ),
          const Color(0xFF09101E),
        ],
      ).createShader(Rect.fromCircle(center: center, radius: radius));
    canvas.drawCircle(center, radius, diskPaint);

    // 2. Concentric guide rings (33%, 66%) + hard boundary circumference (100%)
    final innerRingPaint = Paint()
      ..color = StudioColors.cardBorder.withValues(alpha: 0.75)
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.0;
    canvas.drawCircle(center, radius * 0.33, innerRingPaint);
    canvas.drawCircle(center, radius * 0.66, innerRingPaint);

    if (enabled && orbit && orbitRadius > 0.0) {
      final activeOrbitPaint = Paint()
        ..color = accentColor.withValues(alpha: 0.42)
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.4;
      canvas.drawCircle(center, radius * orbitRadius, activeOrbitPaint);
    }

    final outerRingPaint = Paint()
      ..color = enabled
          ? accentColor.withValues(alpha: 0.65)
          : StudioColors.cardBorderFocused
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.6;
    canvas.drawCircle(center, radius, outerRingPaint);

    // 3. Cardinal crosshair lines inside the disk
    final axisPaint = Paint()
      ..color = StudioColors.cardBorder.withValues(alpha: 0.6)
      ..strokeWidth = 0.9;
    canvas.drawLine(
      Offset(center.dx - radius, center.dy),
      Offset(center.dx + radius, center.dy),
      axisPaint,
    );
    canvas.drawLine(
      Offset(center.dx, center.dy - radius),
      Offset(center.dx, center.dy + radius),
      axisPaint,
    );

    // 4. Cardinal orientation labels (Front / Back / Left / Right) around perimeter
    final labelOffset = radius + shortest * 0.062;
    _drawCardinalLabel(canvas, 'F', Offset(center.dx, center.dy - labelOffset));
    _drawCardinalLabel(canvas, 'B', Offset(center.dx, center.dy + labelOffset));
    _drawCardinalLabel(canvas, 'L', Offset(center.dx - labelOffset, center.dy));
    _drawCardinalLabel(canvas, 'R', Offset(center.dx + labelOffset, center.dy));

    // Clamp display position defensively to the circumference
    var dx = x.isFinite ? x : 0.0;
    var dy = y.isFinite ? y : 0.0;
    final rSq = dx * dx + dy * dy;
    if (rSq > 1.0) {
      final invR = 1.0 / math.sqrt(rSq);
      dx *= invR;
      dy *= invR;
    }
    final sourcePos = Offset(center.dx + dx * radius, center.dy - dy * radius);

    // 5. Acoustic azimuth ray connecting listener origin to audio source
    if ((sourcePos - center).distance > 2.0) {
      final rayPaint = Paint()
        ..color = accentColor.withValues(alpha: enabled ? 0.55 : 0.25)
        ..strokeWidth = 1.5
        ..strokeCap = StrokeCap.round;
      canvas.drawLine(center, sourcePos, rayPaint);
    }

    // 6. Central listener ("You") indicator + forward-facing direction notch
    final listenerRingPaint = Paint()
      ..color = Colors.white.withValues(alpha: 0.22)
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.2;
    canvas.drawCircle(center, 7.5, listenerRingPaint);

    final listenerCorePaint = Paint()
      ..color = const Color(0xFFE2E8F0)
      ..style = PaintingStyle.fill;
    canvas.drawCircle(center, 4.0, listenerCorePaint);

    final nosePath = Path()
      ..moveTo(center.dx, center.dy - 10.5)
      ..lineTo(center.dx - 2.8, center.dy - 6.5)
      ..lineTo(center.dx + 2.8, center.dy - 6.5)
      ..close();
    canvas.drawPath(nosePath, listenerCorePaint);

    // 7. Draggable audio source orb
    final haloPaint = Paint()
      ..color = accentColor.withValues(alpha: enabled ? 0.26 : 0.14)
      ..style = PaintingStyle.fill;
    canvas.drawCircle(sourcePos, 11.5, haloPaint);

    final orbStrokePaint = Paint()
      ..color = const Color(0xFF070B14)
      ..style = PaintingStyle.fill;
    canvas.drawCircle(sourcePos, 7.2, orbStrokePaint);

    final orbFillPaint = Paint()
      ..color = accentColor
      ..style = PaintingStyle.fill;
    canvas.drawCircle(sourcePos, 6.0, orbFillPaint);

    final orbPinPaint = Paint()
      ..color = Colors.white.withValues(alpha: 0.9)
      ..style = PaintingStyle.fill;
    canvas.drawCircle(sourcePos, 2.0, orbPinPaint);
  }

  /// Paints centered cardinal direction [label] at [position].
  void _drawCardinalLabel(Canvas canvas, String label, Offset position) {
    final painter = TextPainter(
      text: TextSpan(
        text: label,
        style: TextStyle(
          fontSize: 8.5,
          fontWeight: FontWeight.w700,
          color: label == 'F'
              ? StudioColors.textPrimary
              : StudioColors.textMuted,
        ),
      ),
      textDirection: TextDirection.ltr,
    )..layout();
    painter.paint(
      canvas,
      Offset(
        position.dx - painter.width * 0.5,
        position.dy - painter.height * 0.5,
      ),
    );
  }

  @override
  bool shouldRepaint(covariant _SpatialPannerPainter oldDelegate) {
    return oldDelegate.x != x ||
        oldDelegate.y != y ||
        oldDelegate.enabled != enabled ||
        oldDelegate.orbit != orbit ||
        oldDelegate.orbitRadius != orbitRadius ||
        oldDelegate.accentColor != accentColor ||
        oldDelegate.radiusFactor != radiusFactor;
  }
}

/// Position callback stub for [spatialPannerPanelPreview].
void _noopPositionChanged(double _, double _) {}

/// Preview rendering [SpatialPannerPanel] with an active front-right stage position.
@StudioPreview(name: 'Spatial Panner', group: 'DSP', size: Size(320, 290))
Widget spatialPannerPanelPreview() {
  return const SpatialPannerPanel(
    spatialPanner: SpatialPanner(enabled: true, x: 0.52, y: 0.64),
    onToggle: StudioPreviewData.noopBool,
    onPositionChanged: _noopPositionChanged,
    onToggleOrbit: StudioPreviewData.noopBool,
    onReset: StudioPreviewData.noopVoid,
  );
}
