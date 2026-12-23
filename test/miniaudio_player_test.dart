import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:miniaudio_player/miniaudio_player.dart';

import 'helpers/concurrency_test_utils.dart';

void main() {
  setUpAll(() async {
    await MiniaudioPlayer.ensureInitialized();
  });

  test('invoke native function via native assets', () async {
    final player = MiniaudioPlayer();
    final devices = player.state.globalOutputDevices;
    expect(devices, isNotEmpty);
    await player.dispose();
  });

  test(
      'AudioDevice correctly handles UTF-8 device names with accented characters',
      () {
    const deviceName = 'Audio Interno Estéreo analógico';
    const device = AudioDevice(
      id: 'hw_1',
      name: deviceName,
      isAuto: false,
    );
    expect(device.name, equals(deviceName));
  });

  test('AudioDevice correctly handles Android device ID and type metadata', () {
    const deviceWithNoType = AudioDevice(
      id: '2',
      name: 'Built-in Speaker',
      isAuto: false,
    );
    expect(deviceWithNoType.id, equals('2'));
    expect(deviceWithNoType.type, isNull);
    expect(deviceWithNoType.toString(), contains('Built-in Speaker'));

    const deviceWithType = AudioDevice(
      id: '14',
      name: 'Bluetooth Headset',
      isAuto: false,
      type: 7, // TYPE_BLUETOOTH_SCO
    );
    expect(deviceWithType.id, equals('14'));
    expect(deviceWithType.type, equals(7));
    expect(deviceWithType.toString(), contains('type: 7'));
  });

  test('AudioDevice.auto static constant has auto ID and isAuto true', () {
    expect(AudioDevice.auto.id, equals('AUTO'));
    expect(AudioDevice.auto.isAuto, isTrue);
    expect(AudioDevice.auto.effectiveId, isEmpty);
    expect(AudioDevice.auto.name, equals('SYSTEM DEFAULT'));
    expect(AudioDevice.auto.toString().toUpperCase(), contains('AUTO'));
  });

  test(
      'AudioDevice displayName uses defaultDeviceDisplayNameResolver for auto devices',
      () {
    const autoDevice = AudioDevice(
      id: '',
      name: 'SYSTEM DEFAULT',
      resolvedName: 'Speakers (Realtek)',
      isAuto: true,
    );
    expect(
        autoDevice.displayName, equals('System Default (Speakers (Realtek))'));

    // Custom resolver
    MiniaudioPlayer.config(
      defaultDeviceDisplayNameResolver: (resolved) =>
          resolved.isEmpty ? 'Predeterminado' : 'Predeterminado: $resolved',
    );
    expect(
        autoDevice.displayName, equals('Predeterminado: Speakers (Realtek)'));

    // Non-auto device returns name directly
    const hardwareDevice = AudioDevice(
      id: 'hw_1',
      name: 'USB Headphones',
    );
    expect(hardwareDevice.displayName, equals('USB Headphones'));

    // Reset resolver to default
    MiniaudioPlayer.config(
      defaultDeviceDisplayNameResolver: (resolved) {
        final clean = resolved.trim();
        return clean.isEmpty ? 'System Default' : 'System Default ($clean)';
      },
    );
  });

  test('AudioDevice equality is based on ID', () {
    const devA = AudioDevice(
      id: 'hw_123',
      name: 'Speakers A',
    );
    const devB = AudioDevice(
      id: 'hw_123',
      name: 'Speakers A Renamed',
    );
    const devC = AudioDevice(
      id: 'hw_999',
      name: 'Headphones',
    );
    expect(devA, equals(devB));
    expect(devA == devC, isFalse);

    const autoA = AudioDevice(
      id: '',
      name: 'SYSTEM DEFAULT',
      resolvedName: 'Speakers',
      isAuto: true,
    );
    const autoB = AudioDevice(
      id: '',
      name: 'SYSTEM DEFAULT',
      resolvedName: 'Headphones',
      isAuto: true,
    );
    expect(autoA, equals(autoB));
    expect(autoA, equals(AudioDevice.auto));
  });

  test(
      'player.state.globalOutputDevices and globalInputDevices hold snapshot of devices',
      () async {
    final player = MiniaudioPlayer();
    final syncDevices = player.state.globalOutputDevices;

    expect(syncDevices, isNotEmpty);
    expect(syncDevices.first, equals(AudioDevice.auto));

    final inSync = player.state.globalInputDevices;
    expect(inSync, isNotEmpty);

    await player.dispose();
  });

  test(
      'stream.globalOutputDevices and stream.globalInputDevices return broadcast streams',
      () async {
    final player = MiniaudioPlayer();
    expect(player.stream.globalOutputDevices.isBroadcast, isTrue);
    expect(player.stream.globalInputDevices.isBroadcast, isTrue);
    await player.dispose();
  });

  test('stream.globalOutputDevices handles listen and cancel lifecycle cleanly',
      () async {
    final player = MiniaudioPlayer();
    final stream = player.stream.globalOutputDevices;
    final sub1 = stream.listen((_) {});
    final sub2 = stream.listen((_) {});
    await sub1.cancel();
    await sub2.cancel();

    final sub3 = stream.listen((_) {});
    await sub3.cancel();
    await player.dispose();
  });

  test(
      'stream.globalOutputDevices and globalInputDevices immediately deliver current snapshot on subscription',
      () async {
    final player = MiniaudioPlayer();

    List<AudioDevice>? receivedOutputs;
    final outSub = player.stream.globalOutputDevices.listen((devices) {
      receivedOutputs = devices;
    });

    List<AudioDevice>? receivedInputs;
    final inSub = player.stream.globalInputDevices.listen((devices) {
      receivedInputs = devices;
    });

    // Pump microtasks for stream emission
    await drainBroadcastStreams();

    expect(receivedOutputs, isNotNull);
    expect(receivedOutputs, isNotEmpty);

    expect(receivedInputs, isNotNull);
    expect(receivedInputs, isNotEmpty);

    await outSub.cancel();
    await inSub.cancel();
    await player.dispose();
  });

  test(
      'MiniaudioPlayer static device discovery methods return valid devices with fallback safety',
      () async {
    final syncOut = MiniaudioPlayer.getOutputDevicesSync();
    expect(syncOut, isNotEmpty);
    expect(syncOut.first.name, isNotEmpty);

    final asyncOut = await MiniaudioPlayer.getOutputDevices();
    expect(asyncOut, isNotEmpty);
    expect(asyncOut.first.name, isNotEmpty);

    final syncIn = MiniaudioPlayer.getInputDevicesSync();
    expect(syncIn, isNotEmpty);

    final asyncIn = await MiniaudioPlayer.getInputDevices();
    expect(asyncIn, isNotEmpty);
  });

  test('cbr_noxing.mp3 memory playback, seek and duration', () async {
    final file = File('example/assets/music/03_Before_The_Dawn_cbr_noxing.mp3');
    expect(file.existsSync(), isTrue);
    final bytes = await file.readAsBytes();

    final player = MiniaudioPlayer(queue: [AudioSource(bytes)]);
    try {
      await player.action.play();
      expect(player.state.duration?.inMilliseconds,
          inInclusiveRange(178000, 182000));
      expect(player.state.isPlaying, isTrue);

      await player.action.seek(const Duration(milliseconds: 2000));
      expect(
          player.state.position.inMilliseconds, inInclusiveRange(1900, 2100));

      await player.action.seek(const Duration(milliseconds: 4000));
      expect(
          player.state.position.inMilliseconds, inInclusiveRange(3900, 4100));

      await player.action.seek(Duration.zero);
      expect(player.state.position.inMilliseconds, inInclusiveRange(0, 200));

      // Wait for playback to advance smoothly without jumping to end
      await waitForAudioProgress(
        player,
        minDelta: const Duration(milliseconds: 200),
      );
      expect(player.state.position.inMilliseconds, inInclusiveRange(200, 1000));
      expect(player.state.isPlaying, isTrue);

      // Seek to 3.5 seconds during active playback
      await player.action.seek(const Duration(milliseconds: 3500));
      expect(
          player.state.position.inMilliseconds, inInclusiveRange(3400, 3600));

      await waitForAudioProgress(
        player,
        minDelta: const Duration(milliseconds: 250),
      );
      // Must NOT jump to EOF (~180000ms)
      expect(
          player.state.position.inMilliseconds, inInclusiveRange(3700, 5000));
      expect(player.state.isPlaying, isTrue);

      await player.action.pause();
      expect(player.state.isPlaying, isFalse);
    } finally {
      await player.dispose();
    }
  });

  test('switching memory tracks does not crash and updates correctly',
      () async {
    final file1 =
        File('example/assets/music/03_Before_The_Dawn_cbr_noxing.mp3');
    final file2 = File('example/assets/music/01_Apex_Momentum.mp3');
    expect(file1.existsSync(), isTrue);
    expect(file2.existsSync(), isTrue);

    final bytes1 = await file1.readAsBytes();
    final bytes2 = await file2.readAsBytes();

    final player =
        MiniaudioPlayer(queue: [AudioSource(Uint8List.fromList(bytes1))]);
    try {
      // 1. Play track 1
      await player.action.play();
      expect(player.state.duration?.inMilliseconds,
          inInclusiveRange(178000, 182000));
      expect(player.state.isPlaying, isTrue);

      // 2. Switch directly to track 2 while playing
      await player.action.setQueue([AudioSource(Uint8List.fromList(bytes2))]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds,
          inInclusiveRange(175000, 178500));
      expect(player.state.isPlaying, isTrue);

      // 3. Switch back to track 1
      await player.action.setQueue([AudioSource(Uint8List.fromList(bytes1))]);
      await player.action.play();
      expect(player.state.duration?.inMilliseconds,
          inInclusiveRange(178000, 182000));
    } finally {
      await player.dispose();
    }
  });

  group('AudioSource generic specialization and type casting', () {
    test(
        'AudioSource withData<R> specializes generic type cleanly without re-wrapping',
        () {
      // Create an untyped / dynamic AudioSource
      final AudioSource rawSource = AudioSource(
        'example/assets/music/01_Apex_Momentum.mp3',
        replayGainDb: -3.5,
        replayPeak: 0.98,
      );
      expect(rawSource, isA<AudioSource>());
      expect(rawSource.isFile, isTrue);

      // Specialize with specific type parameter AudioSource<Map<String, String>> via withData
      final dataMap = {'artist': 'Test Artist', 'track': 'Salida'};
      final specializedSource =
          rawSource.withData<Map<String, String>>(dataMap);

      expect(specializedSource, isA<AudioSource<Map<String, String>>>());
      expect(specializedSource.data, equals(dataMap));
      expect(specializedSource.replayGainDb, equals(-3.5));
      expect(specializedSource.replayPeak, equals(0.98));

      // Test withData<R> helper
      final reTyped = specializedSource.withData<int>(42);
      expect(reTyped, isA<AudioSource<int>>());
      expect(reTyped.data, equals(42));
      expect(reTyped.replayGainDb, equals(-3.5));
      expect(reTyped.replayPeak, equals(0.98));
    });
  });
}
