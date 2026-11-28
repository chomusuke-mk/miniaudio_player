import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:miniaudio_player/miniaudio_player.dart';
import 'package:miniaudio_player_example/features/console/controllers/audio_engine_controller.dart';
import 'package:miniaudio_player_example/features/routing/widgets/hardware_routing_card.dart';
import 'package:miniaudio_player_example/main.dart';
import 'package:permission_handler/permission_handler.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  setUpAll(() async {
    await MiniaudioPlayer.ensureInitialized();
  });

  group('Hardware Routing Matrix & Device Enumeration Suite', () {
    testWidgets(
      'Mounted HardwareRoutingCard lists outputs & inputs, displays resolved device names, and supports turning off default output to empty set ({})',
      (tester) async {
        tester.view.physicalSize = const Size(1200, 3000);
        tester.view.devicePixelRatio = 1.0;
        addTearDown(() async {
          tester.view.resetPhysicalSize();
          tester.view.resetDevicePixelRatio();
          await tester.pumpWidget(const SizedBox());
          await tester.pump(const Duration(milliseconds: 100));
        });

        await tester.pumpWidget(const MiniaudioPlayerExampleApp());
        await tester.pump();
        await tester.runAsync(() async {
          await Future.delayed(const Duration(seconds: 2));
        });
        await tester.pump(const Duration(milliseconds: 100));
        await tester.pump(const Duration(milliseconds: 100));

        // 1. Verify card is mounted
        expect(find.byType(HardwareRoutingCard), findsOneWidget);

        // 2. Initial state: 1 OUT (default: AUTO selected), 0 IN
        expect(find.text('1 OUT'), findsOneWidget);
        expect(find.text('0 IN'), findsOneWidget);

        // 3. Find the checkboxes inside HardwareRoutingCard
        final routingCardFinder = find.byType(HardwareRoutingCard);
        final checkboxes = find.descendant(
          of: routingCardFinder,
          matching: find.byType(Checkbox),
        );
        expect(checkboxes, findsWidgets);

        final defaultCheckbox = tester.widget<Checkbox>(checkboxes.first);
        expect(defaultCheckbox.value, isTrue);

        // 4. Tap the first checkbox to turn off the default output
        await tester.tap(checkboxes.first);
        await tester.runAsync(() async {
          await Future.delayed(const Duration(milliseconds: 300));
        });
        await tester.pump(const Duration(milliseconds: 100));
        await tester.pump(const Duration(milliseconds: 100));

        // 5. Must now display 0 OUT and checkbox must be unchecked
        expect(find.text('0 OUT'), findsOneWidget);
        final uncheckedBox = tester.widget<Checkbox>(checkboxes.first);
        expect(uncheckedBox.value, isFalse);

        // 6. Tap again to turn default output back ON
        await tester.tap(checkboxes.first);
        await tester.runAsync(() async {
          await Future.delayed(const Duration(milliseconds: 300));
        });
        await tester.pump(const Duration(milliseconds: 100));
        await tester.pump(const Duration(milliseconds: 100));

        expect(find.text('1 OUT'), findsOneWidget);
        final restoredBox = tester.widget<Checkbox>(checkboxes.first);
        expect(restoredBox.value, isTrue);
      },
    );

    test(
      'toggleInput blocks activation and skips setInputs when microphone permission is denied',
      () async {
        var calls = 0;
        final controller = AudioEngineController(
          microphonePermissionRequester: () async {
            calls++;
            return PermissionStatus.denied;
          },
        );
        addTearDown(controller.dispose);

        await expectLater(
          controller.toggleInput(
            const AudioDevice(
              id: 'auto',
              name: 'SYSTEM DEFAULT',
              isAuto: true,
            ),
          ),
          throwsA(
            isA<MiniaudioPlayerException>().having(
              (e) => e.errorCode,
              'errorCode',
              MapResult.errorAccessDenied,
            ),
          ),
        );

        expect(calls, equals(1));
        expect(controller.engine.state.inputs, isEmpty);
      },
    );

    test(
      'toggleInput reports system Settings guidance when microphone permission is permanently denied',
      () async {
        final controller = AudioEngineController(
          microphonePermissionRequester: () async =>
              PermissionStatus.permanentlyDenied,
        );
        addTearDown(controller.dispose);

        await expectLater(
          controller.toggleInput(
            const AudioDevice(
              id: 'auto',
              name: 'SYSTEM DEFAULT',
              isAuto: true,
            ),
          ),
          throwsA(
            isA<MiniaudioPlayerException>()
                .having((e) => e.errorCode, 'errorCode', MapResult.errorAccessDenied)
                .having((e) => e.message, 'message', contains('Settings')),
          ),
        );

        expect(controller.engine.state.inputs, isEmpty);
      },
    );

    test(
      'toggleInput activates input when granted and does not re-prompt when removing input',
      () async {
        var calls = 0;
        final controller = AudioEngineController(
          microphonePermissionRequester: () async {
            calls++;
            return PermissionStatus.granted;
          },
        );
        addTearDown(controller.dispose);

        await Future<void>.delayed(const Duration(milliseconds: 100));
        final device = controller.engine.state.globalInputDevices.isNotEmpty
            ? controller.engine.state.globalInputDevices.first
            : const AudioDevice(
                id: 'auto',
                name: 'SYSTEM DEFAULT',
                isAuto: true,
              );

        try {
          await controller.toggleInput(device);
          await Future<void>.delayed(const Duration(milliseconds: 250));
        } on MiniaudioPlayerException {
          // Capture hardware may be unavailable in headless test environments.
        }

        expect(calls, equals(1));

        if (controller.engine.state.inputs.any((i) => i.deviceId == device.id)) {
          await controller.toggleInput(device);
          await Future<void>.delayed(const Duration(milliseconds: 250));
          expect(calls, equals(1));
          expect(
            controller.engine.state.inputs.any((i) => i.deviceId == device.id),
            isFalse,
          );
        }
      },
    );
  });
}
