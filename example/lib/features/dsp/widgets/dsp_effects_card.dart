import 'package:material_ui/material_ui.dart';

import '../../../core/theme/studio_colors.dart';
import '../../../shared/widgets/studio_badge.dart';
import '../../../shared/widgets/studio_card.dart';
import '../../console/controllers/audio_engine_controller.dart';
import 'crossfeed_sub_card.dart';
import 'equalizer_sub_card.dart';
import 'master_bus_controls.dart';
import 'reverb_sub_card.dart';
import 'silence_skip_panel.dart';
import 'spatial_panner_sub_card.dart';
import 'stereo_widener_panel.dart';

/// Card hosting live DSP and spatial mastering processors backed by
/// [AudioEngineController]:
/// - ReplayGain master normalization
/// - True-Peak brickwall limiter
/// - Monophonic downmixing
/// - Master preamplifier gain and stereo pan balance
/// - Pause-on-device-change protection and live metadata event streaming
/// - Intelligent silence skipping
/// - Bauer BS2B binaural crossfeed
/// - Mid/Side stereo widener
/// - Algorithmic Freeverb reverberation
/// - Dedicated 2D circular Spatial Panner stage
/// - ISO 266 10-band parametric equalizer
class DspEffectsCard extends StatelessWidget {
  /// Controller providing DSP state streams and real-time parameter RPCs.
  final AudioEngineController controller;

  /// Creates a [DspEffectsCard] bound to [controller].
  const DspEffectsCard({super.key, required this.controller});

  /// Builds the controller-bound smart silence skipping sub-card.
  Widget _buildSmartSilenceSubCard() {
    return ListenableBuilder(
      listenable: controller.silenceListenable,
      builder: (context, _) {
        return SilenceSkipPanel(
          enabled: controller.silenceEnabled,
          mode: controller.silenceMode,
          thresholdDb: controller.silenceThresholdDb,
          savedDuration: controller.silenceSavedDuration,
          onToggle: controller.setSilenceSkipEnabled,
          onModeChanged: controller.setSilenceMode,
          onThresholdChanged: controller.setSilenceThresholdDb,
        );
      },
    );
  }

  /// Builds the controller-bound Mid/Side stereo widener sub-card.
  Widget _buildStereoWidenerSubCard() {
    return ListenableBuilder(
      listenable: controller.spatializerListenable,
      builder: (context, _) {
        return StereoWidenerPanel(
          enabled: controller.spatializerEnabled,
          width: controller.spatializerWidth,
          onToggle: controller.setSpatializerEnabled,
          onWidthChanged: controller.setSpatializerWidth,
        );
      },
    );
  }

  /// Lays out the silence skipper, crossfeed, stereo widener, reverb, spatial
  /// panner, and equalizer sub-cards across responsive width tiers (`<420`,
  /// `420..619`, `620..779`, and `>=780` logical pixels) inside [maxWidth].
  Widget _buildSubCardMasteringSection(double maxWidth) {
    const spacing = 10.0;
    final silence = _buildSmartSilenceSubCard();
    final crossfeed = BauerCrossfeedSubCard(controller: controller);
    final widener = _buildStereoWidenerSubCard();
    final reverb = ReverbSubCard(controller: controller);
    final spatialPanner = SpatialPannerSubCard(controller: controller);
    final equalizer = EqualizerSubCard(controller: controller);

    if (maxWidth < 420) {
      return MasterBusControls.buildResponsiveGrid(
        [silence, crossfeed, widener, reverb, spatialPanner, equalizer],
        maxWidth,
        spacing: spacing,
      );
    }

    if (maxWidth < 620) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          MasterBusControls.buildResponsiveGrid(
            [silence, crossfeed, widener, reverb],
            maxWidth,
            spacing: spacing,
          ),
          const SizedBox(height: spacing),
          spatialPanner,
          const SizedBox(height: spacing),
          equalizer,
        ],
      );
    }

    final topGridCards = [silence, crossfeed, widener, reverb];
    final topMaxColumns = maxWidth >= 780 ? 4 : 2;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        MasterBusControls.buildResponsiveGrid(
          topGridCards,
          maxWidth,
          maxColumns: topMaxColumns,
          spacing: spacing,
        ),
        const SizedBox(height: spacing),
        IntrinsicHeight(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(flex: 1, child: spatialPanner),
              const SizedBox(width: spacing),
              Expanded(flex: 2, child: equalizer),
            ],
          ),
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final masterBusListenable = Listenable.merge([
      controller.replayGainListenable,
      controller.limiterListenable,
      controller.monoListenable,
      controller.preampListenable,
      controller.balanceListenable,
      controller.pauseOnDeviceChangeListenable,
      controller.metadataEnabledListenable,
    ]);

    return StudioCard(
      icon: Icons.tune,
      title: 'DYNAMIC DSP & SPATIAL MASTERING',
      subtitle:
          'True-Peak Limiter • Silence Skipper • BS2B Crossfeed • Stereo Widener • Spatial Panner • Freeverb Reverb • Preamp • ReplayGain',
      trailing: const StudioBadge(
        label: 'Mastering Chain',
        color: StudioColors.accentCyan,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ListenableBuilder(
            listenable: masterBusListenable,
            builder: (context, _) {
              return MasterBusControls(
                replayGainMode: controller.replayGainMode,
                onReplayGainModeChanged: controller.setReplayGainMode,
                limiterEnabled: controller.limiterEnabled,
                onLimiterChanged: controller.setLimiterEnabled,
                monoDownmix: controller.monoDownmix,
                onMonoDownmixChanged: controller.setMonoDownmix,
                preampDb: controller.preampDb,
                onPreampChanged: controller.setPreamp,
                stereoBalance: controller.stereoBalance,
                onStereoBalanceChanged: controller.setStereoBalance,
                pauseOnDeviceChange: controller.pauseOnDeviceChange,
                onPauseOnDeviceChangeChanged: controller.setPauseOnDeviceChange,
                metadataEnabled: controller.metadataEnabled,
                onMetadataEnabledChanged: controller.setMetadataEnabled,
              );
            },
          ),
          const SizedBox(height: 10),
          LayoutBuilder(
            builder: (context, constraints) {
              return _buildSubCardMasteringSection(constraints.maxWidth);
            },
          ),
        ],
      ),
    );
  }
}
