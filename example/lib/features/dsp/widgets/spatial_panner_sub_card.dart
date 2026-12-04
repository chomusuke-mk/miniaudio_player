import 'package:material_ui/material_ui.dart';

import '../../console/controllers/audio_engine_controller.dart';
import 'spatial_panner_panel.dart';

/// Controller-bound sub-card wiring [AudioEngineController] 2D circular
/// **Spatial Panner** stream state and action setters into [SpatialPannerPanel].
class SpatialPannerSubCard extends StatelessWidget {
  /// Controller providing Spatial Panner state streams and real-time RPCs.
  final AudioEngineController controller;

  /// Creates a [SpatialPannerSubCard] observing [controller].
  const SpatialPannerSubCard({super.key, required this.controller});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller.spatialPannerListenable,
      builder: (context, _) {
        return SpatialPannerPanel(
          spatialPanner: controller.spatialPanner,
          onToggle: controller.toggleSpatialPanner,
          onPositionChanged: controller.setSpatialPannerPosition,
          onToggleOrbit: controller.setSpatialPannerOrbit,
          onReset: controller.resetSpatialPannerPosition,
        );
      },
    );
  }
}
