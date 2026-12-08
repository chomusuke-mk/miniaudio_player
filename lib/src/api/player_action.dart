part of 'miniaudio_player.dart';

/// Action interface executing asynchronous playback, queue, effects, and DSP controls.
///
/// In strict accordance with the stream-driven architecture, actions dispatch commands
/// to Rust via FFI and rely on the native Rust event pipeline as the authoritative source
/// for state transitions and telemetry.
class PlayerAction<T> {
  /// Owning player coordinator instance.
  final MiniaudioPlayer<T> _player;

  /// Underlying native Rust player handle.
  final rust.RustMiniaudioPlayer _rust;

  /// Creates a [PlayerAction] command dispatcher for [_player] and [_rust].
  PlayerAction(this._player, this._rust);

  /// FIFO future chain serializing Lane 1 playlist mutations and cursor transitions.
  ///
  /// Serializes `setQueue`, `append`, `insertNext`, `removeAt`, `reorder`,
  /// `reorderByIds`, `clearQueue`, `setLoopMode`, `setShuffle`, `play`, `next`,
  /// and `previous` so slow HTTP opens on immediate RT controls (`pause`,
  /// `stop`, `seek`, `setReplayGain`, volume, DSP, SFX) never block Lane 1.
  Future<void> _queueTail = Future.value();

  /// In-flight initial queue population future started by the [MiniaudioPlayer] constructor.
  Future<void>? _initialQueueFuture;

  /// Monotonic request epoch used to supersede queued [play] calls preempted by newer transport commands.
  int _activePlayEpoch = 0;

  /// Registers an initial constructor queue [future] so dependent controls can await it.
  void _trackInitialQueue(Future<void> future) {
    late final Future<void> tracked;
    tracked = future.then<void>(
      (_) {},
      onError: (Object e) {
        MapLogger.warn('Initial queue setup failed: $e');
      },
    ).whenComplete(() {
      if (identical(_initialQueueFuture, tracked)) {
        _initialQueueFuture = null;
      }
    });
    _initialQueueFuture = tracked;
  }

  /// Waits for any pending constructor-triggered initial queue setup to finish.
  Future<void> _awaitInitialQueueIfPending() async {
    final pending = _initialQueueFuture;
    if (pending != null) {
      await pending;
    }
  }

  /// Serializes a queue mutation [action] onto the Lane 1 FIFO future chain.
  Future<R> _serializeQueue<R>(Future<R> Function() action) {
    final completer = Completer<R>();
    _queueTail = _queueTail.then((_) async {
      try {
        final result = await action();
        completer.complete(result);
      } catch (e, st) {
        MapLogger.error('Queued action failed: $e');
        completer.completeError(e, st);
      }
    });
    return completer.future;
  }

  /// Converts an [AudioSource] [s] with assigned engine [id] into a Rust FFI source descriptor.
  rust_types.RustAudioSource _toRustSource(
    AudioSource<dynamic> s,
    int id,
  ) {
    if (s.customProvider != null) {
      final provider = s.customProvider!;
      final streamId = provider.streamId != 0 ? provider.streamId : id;
      final url = provider.totalBytes != null
          ? 'custom://$streamId?size=${provider.totalBytes}'
          : 'custom://$streamId';
      return rust_types.RustAudioSource(
        id: PlatformInt64Util.from(id),
        source: url,
        dataBytes: null,
        replayGainDb: s.replayGainDb,
        replayPeak: s.replayPeak,
        resolveInDart: false,
      );
    }
    final raw = s.toRustSource(id);
    return rust_types.RustAudioSource(
      id: raw.id,
      source: raw.source,
      headers: raw.headers,
      dataBytes: raw.dataBytes,
      replayGainDb: s.replayGainDb,
      replayPeak: s.replayPeak,
      resolveInDart: raw.resolveInDart,
    );
  }

  /// Assigns a unique ID to [s], registers it with [_player], and returns its Rust descriptor.
  (AudioSource<T> retained, rust_types.RustAudioSource rustSource)
      _prepareSource(
    AudioSource<T> s,
  ) {
    final uniqueId = s.id ?? _player._nextSourceId++;
    s._attachEngineId(uniqueId);

    final rustSource = _toRustSource(s, uniqueId);

    if (s.isMemory) {
      // Transfer byte payload ownership exclusively to Rust and release Dart heap buffer.
      s._clearBytes();
    } else if (s.customProvider != null) {
      final provider = s.customProvider!;
      _player._customProviders[uniqueId] = provider;
      if (provider.streamId != 0) {
        _player._customProviders[provider.streamId] = provider;
      }
    }

    _player._sourceRegistry[uniqueId] = s;
    return (s, rustSource);
  }

  // =========================================================================
  // Master Transport Controls
  // =========================================================================

  /// Starts, resumes, skips to a target track, or seeks within the playlist queue.
  ///
  /// ### Resolution Hierarchy
  /// - If [id] is non-`null`: [id] takes precedence over [position].
  /// - If [id] is `null` and [position] is non-`null`: [position] is used.
  /// - If both are `null`: targets the current item (or index `0` on first play) and starts/resumes playback.
  ///
  /// ### Behavior
  /// - **First playback (`state.currentIndex == null`)**:
  ///   - When [shuffled] is `true` and a target ([id] or [position]) is provided, that track is pinned
  ///     to index `0` of the active queue and all remaining tracks from the original order are shuffled
  ///     behind it. Playback starts on index `0`.
  ///   - When [shuffled] is `true` and no target is provided, the entire queue is shuffled and playback
  ///     starts on index `0`.
  ///   - When [shuffled] is `false` (or omitted), playback begins at the resolved target (or `0`).
  /// - **Active queue navigation (`state.currentIndex != null`)**:
  ///   - When both [id] and [position] are `null`, resumes playback of the current track (and seeks if
  ///     [seek] is provided). If [shuffled] is provided, updates shuffle mode.
  ///   - When [id] or [position] is provided, [position] refers to the active `state.queue` (without
  ///     re-shuffling) and transitions to the target track (using a manual crossfade if currently playing).
  Future<void> play({
    int? id,
    int? position,
    bool? shuffled,
    Duration? seek,
  }) async {
    _player._ensureNotDisposed();
    final currentEpoch = ++_activePlayEpoch;
    final seq = _rust.claimTransportSeq(isOverride: true);
    final pendingMutations = _queueTail;
    await pendingMutations;
    if (currentEpoch != _activePlayEpoch) {
      MapLogger.info(
        'play(id: $id, position: $position) skipped (superseded by newer request epoch $currentEpoch < $_activePlayEpoch)',
      );
      return;
    }
    _player._ensureNotDisposed();
    if (position != null && position < 0) {
      throw RangeError.value(
        position,
        'position',
        'Queue position must be non-negative',
      );
    }
    final seekMs = seek != null
        ? (seek < Duration.zero ? 0 : seek.inMilliseconds)
        : null;
    MapLogger.info(
      'play(id: $id, position: $position, shuffled: $shuffled, seekMs: $seekMs, seq: $seq) requested',
    );
    try {
      await _rust.play(
        id: id != null ? PlatformInt64Util.from(id) : null,
        position: position != null ? BigInt.from(position) : null,
        shuffled: shuffled,
        seekMs: seekMs != null ? PlatformInt64Util.from(seekMs) : null,
        clientSeq: seq,
      );
    } catch (e) {
      MapLogger.error(
        'play(id: $id, position: $position, shuffled: $shuffled, seekMs: $seekMs) failed: $e',
      );
      if (e is MiniaudioPlayerException) rethrow;
      throw MiniaudioPlayerException.fromRustError(e);
    }
  }

  /// Pauses audio playback at the current position on the immediate RT lane.
  Future<void> pause() async {
    _player._ensureNotDisposed();
    ++_activePlayEpoch;
    final seq = _rust.claimTransportSeq(isOverride: true);
    MapLogger.info(
        '[ACTION:PAUSE] pause() requested (seq: $seq). Calling native rust.pause()...');
    final sw = Stopwatch()..start();
    await _rust.pause(clientSeq: seq);
    MapLogger.info(
      '[ACTION:PAUSE] native rust.pause() returned successfully in ${sw.elapsedMilliseconds}ms',
    );
  }

  /// Stops playback and rewinds the position to zero on the immediate RT lane.
  Future<void> stop() async {
    _player._ensureNotDisposed();
    ++_activePlayEpoch;
    final seq = _rust.claimTransportSeq(isOverride: true);
    MapLogger.info(
        '[ACTION:STOP] stop() requested (seq: $seq). Calling native rust.stop()...');
    final sw = Stopwatch()..start();
    await _rust.stop(clientSeq: seq);
    MapLogger.info(
      '[ACTION:STOP] native rust.stop() returned successfully in ${sw.elapsedMilliseconds}ms',
    );
  }

  /// Seeks to [position] in the currently playing track on the immediate RT lane.
  Future<void> seek(Duration position) async {
    _player._ensureNotDisposed();
    final targetPosition =
        position < Duration.zero ? Duration.zero : position;
    MapLogger.info(
      '[ACTION:SEEK] seek() requested -> ${targetPosition.inMilliseconds}ms. Calling native rust.seek()...',
    );
    final sw = Stopwatch()..start();
    await _rust.seek(
      positionMs: PlatformInt64Util.from(targetPosition.inMilliseconds),
    );
    MapLogger.info(
      '[ACTION:SEEK] native rust.seek() returned successfully in ${sw.elapsedMilliseconds}ms',
    );
  }

  // =========================================================================
  // Playlist Queue Management
  // =========================================================================

  /// Sets or replaces the music playlist queue with [sources] without starting playback.
  ///
  /// Resets `state.currentIndex` to `null` until [play] is invoked.
  Future<void> setQueue(List<AudioSource<T>> sources) {
    _player._ensureNotDisposed();
    ++_activePlayEpoch;
    _rust.claimTransportSeq(isOverride: true);
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      MapLogger.info('setQueue() requested with ${sources.length} items');

      _player._sourceRegistry.clear();
      await _player._closeManagedProviders();
      _player._customProviders.clear();

      final rustSources = <rust_types.RustAudioSource>[];
      for (var i = 0; i < sources.length; i++) {
        final (_, rustSource) = _prepareSource(sources[i]);
        rustSources.add(rustSource);
      }

      final seqBefore = _player._queueEventSeq;
      try {
        await _rust.setQueue(queue: rustSources);
      } catch (e) {
        MapLogger.error('setQueue() failed in native engine: $e');
        if (e is MiniaudioPlayerException) rethrow;
        throw MiniaudioPlayerException.fromRustError(e);
      }
      await _player._waitForQueueEventAfter(seqBefore);
    });
  }

  /// Appends [sources] to the end of the current playlist queue.
  Future<void> append(List<AudioSource<T>> sources) {
    _player._ensureNotDisposed();
    if (sources.isEmpty) return Future.value();

    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      MapLogger.debug('append() requested with ${sources.length} items');
      final rustSources = <rust_types.RustAudioSource>[];
      for (final s in sources) {
        final (_, rustSource) = _prepareSource(s);
        rustSources.add(rustSource);
      }
      final seqBefore = _player._queueEventSeq;
      await _rust.append(sources: rustSources);
      await _player._waitForQueueEventAfter(seqBefore);
    });
  }

  /// Inserts [source] immediately after the active playing track.
  Future<void> insertNext(AudioSource<T> source) {
    _player._ensureNotDisposed();
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      MapLogger.debug('insertNext() requested for uri=${source.uri}');
      final (_, rustSource) = _prepareSource(source);
      final seqBefore = _player._queueEventSeq;
      await _rust.insertNext(source: rustSource);
      await _player._waitForQueueEventAfter(seqBefore);
    });
  }

  /// Removes a track at [index] from the playlist queue.
  Future<void> removeAt(int index) {
    _player._ensureNotDisposed();
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      if (index < 0) return;
      MapLogger.debug('removeAt($index) requested');
      final seqBefore = _player._queueEventSeq;
      final removed = await _rust.removeAt(index: BigInt.from(index));
      if (removed) {
        await _player._waitForQueueEventAfter(seqBefore);
        _player._pruneSourceRegistryToCurrentQueue();
        if (_player.state.queue.isEmpty) {
          await _player._closeManagedProviders();
        }
      }
    });
  }

  /// Reorders a track from [oldIndex] to [newIndex] within the queue.
  Future<void> reorder(int oldIndex, int newIndex) {
    _player._ensureNotDisposed();
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      if (oldIndex < 0 || newIndex < 0 || oldIndex == newIndex) return;
      MapLogger.debug('reorder($oldIndex -> $newIndex) requested');
      final seqBefore = _player._queueEventSeq;
      final moved = await _rust.reorder(
        oldIndex: BigInt.from(oldIndex),
        newIndex: BigInt.from(newIndex),
      );
      if (moved) {
        await _player._waitForQueueEventAfter(seqBefore);
      }
    });
  }

  /// Reorders the playlist queue using an ordered list of unique track [ids].
  Future<void> reorderByIds(List<int> ids) {
    _player._ensureNotDisposed();
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      MapLogger.debug('reorderByIds() requested (${ids.length} ids)');
      final seqBefore = _player._queueEventSeq;
      final changed = await _rust.reorderByIds(ids: Int64List.fromList(ids));
      if (changed) {
        await _player._waitForQueueEventAfter(seqBefore);
      }
    });
  }

  /// Clears the playlist queue, optionally preserving the playing track when [keepCurrent] is `true`.
  Future<void> clearQueue({bool keepCurrent = false}) {
    _player._ensureNotDisposed();
    if (!keepCurrent) {
      ++_activePlayEpoch;
      _rust.claimTransportSeq(isOverride: true);
    }
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      MapLogger.info('clearQueue(keepCurrent: $keepCurrent) requested');
      final seqBefore = _player._queueEventSeq;
      await _rust.clearQueue(keepCurrent: keepCurrent);
      await _player._waitForQueueEventAfter(seqBefore);
      if (!keepCurrent || _player.state.queue.isEmpty) {
        _player._sourceRegistry.clear();
        await _player._closeManagedProviders();
        _player._customProviders.clear();
      } else {
        _player._pruneSourceRegistryToCurrentQueue();
      }
    });
  }

  /// Advances to the next track in the playlist queue, optionally overriding [crossfadeDuration].
  Future<void> next({Duration? crossfadeDuration}) async {
    _player._ensureNotDisposed();
    final seq = _rust.claimTransportSeq(isOverride: false);
    final pendingMutations = _queueTail;
    await pendingMutations;
    _player._ensureNotDisposed();
    MapLogger.info(
      'next(crossfadeMs: ${crossfadeDuration?.inMilliseconds}, seq: $seq) requested',
    );
    await _rust.next(
      crossfadeDurationMs: crossfadeDuration != null
          ? BigInt.from(crossfadeDuration.inMilliseconds)
          : null,
      clientSeq: seq,
    );
  }

  /// Skips back to the previous track, or restarts the current track if more than 3 seconds have played.
  Future<void> previous() async {
    _player._ensureNotDisposed();
    final seq = _rust.claimTransportSeq(isOverride: false);
    final pendingMutations = _queueTail;
    await pendingMutations;
    _player._ensureNotDisposed();
    MapLogger.info('previous(seq: $seq) requested');
    await _rust.previous(clientSeq: seq);
  }

  /// Configures playlist repeat [mode] ([LoopMode.off], [LoopMode.one], or [LoopMode.all]).
  Future<void> setLoopMode(LoopMode mode) {
    _player._ensureNotDisposed();
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      MapLogger.debug('setLoopMode(${mode.name}) requested');
      await _rust.setLoopMode(mode: mode.index);
    });
  }

  /// Enables or disables non-destructive shuffle on the playlist queue via [enabled].
  Future<void> setShuffle(bool enabled) {
    _player._ensureNotDisposed();
    return _serializeQueue(() async {
      _player._ensureNotDisposed();
      MapLogger.debug('setShuffle($enabled) requested');
      await _rust.setShuffle(enabled: enabled);
    });
  }

  /// Sets the dynamic queue replenishment [provider] callback for Infinite Mix.
  ///
  /// Pass `null` to remove the active provider.
  void setInfiniteMixProvider(InfiniteMixProvider<T>? provider) {
    MapLogger.debug(
      'setInfiniteMixProvider(${provider == null ? "null" : "installed"})',
    );
    _player._infiniteMixProvider = provider;
  }

  /// Configures infinite queue replenishment using [config] when playback approaches the end of the queue.
  Future<void> setInfiniteMix(InfiniteMixConfig config) async {
    _player._ensureNotDisposed();
    MapLogger.debug(
      'setInfiniteMix(enabled: ${config.enabled}, threshold: ${config.remainingTracksThreshold})',
    );
    await _rust.setInfiniteMix(
      config: rust_types.RustInfiniteMixConfig(
        enabled: config.enabled,
        remainingTracksThreshold: config.remainingTracksThreshold,
      ),
    );
  }

  /// Configures crossfade duration and curve between queue tracks using [config].
  Future<void> setCrossfade(CrossfadeConfig config) async {
    _player._ensureNotDisposed();
    MapLogger.debug(
      'setCrossfade(autoMs: ${config.autoDuration.inMilliseconds}, '
      'manualMs: ${config.manualDuration.inMilliseconds}, curve: ${config.curve.name})',
    );
    await _rust.setCrossfade(
      config: rust_types.RustCrossfadeConfig(
        autoDurationMs: BigInt.from(
          config.autoDuration.inMilliseconds < 0
              ? 0
              : config.autoDuration.inMilliseconds,
        ),
        manualDurationMs: BigInt.from(
          config.manualDuration.inMilliseconds < 0
              ? 0
              : config.manualDuration.inMilliseconds,
        ),
        curve: config.curve == CrossfadeCurve.linear ? 1 : 0,
      ),
    );
  }

  // =========================================================================
  // Audio Modulation & DSP Controls
  // =========================================================================

  /// Modulates master audio [volume] (`>= 0.0`, unconstrained upper limit).
  Future<void> setVolume(double volume) async {
    _player._ensureNotDisposed();
    if (volume.isNaN || volume.isInfinite || volume < 0.0) {
      throw ArgumentError.value(volume, 'volume', 'Volume must be >= 0.0');
    }
    MapLogger.info('setVolume() -> $volume');
    await _rust.setVolume(volume: volume.toDouble());
  }

  /// Temporarily attenuates background music in the master mix ([AudioOutputSource.all])
  /// using a smooth lock-free envelope without modifying [PlayerState.volume].
  ///
  /// Ideal for OS audio-focus interruptions (such as `media_session`'s
  /// `MediaInterruptionType.duck`), navigation prompts, or in-app alerts.
  /// When [duration] is provided with [enabled] `true`, ducking releases automatically
  /// on the real-time audio thread after [duration] elapses.
  Future<void> setDucking(
    bool enabled, {
    double duckingDb = -12.0,
    double attackMs = 40.0,
    double releaseMs = 350.0,
    Duration? duration,
  }) async {
    _player._ensureNotDisposed();
    if (duckingDb.isNaN || duckingDb.isInfinite || duckingDb > 0.0) {
      throw ArgumentError.value(
        duckingDb,
        'duckingDb',
        'Ducking attenuation in dB must be finite and <= 0.0',
      );
    }
    if (attackMs.isNaN || attackMs.isInfinite || attackMs <= 0.0) {
      throw ArgumentError.value(
        attackMs,
        'attackMs',
        'Attack duration in ms must be finite and > 0.0',
      );
    }
    if (releaseMs.isNaN || releaseMs.isInfinite || releaseMs <= 0.0) {
      throw ArgumentError.value(
        releaseMs,
        'releaseMs',
        'Release duration in ms must be finite and > 0.0',
      );
    }
    if (duration != null && duration.isNegative) {
      throw ArgumentError.value(
        duration,
        'duration',
        'Ducking duration must not be negative',
      );
    }
    MapLogger.debug(
      'setDucking(enabled: $enabled, duckingDb: $duckingDb, attackMs: $attackMs, '
      'releaseMs: $releaseMs, durationMs: ${duration?.inMilliseconds})',
    );
    await _rust.setDucking(
      enabled: enabled,
      duckingDb: duckingDb.toDouble(),
      attackMs: attackMs.toDouble(),
      releaseMs: releaseMs.toDouble(),
      durationMs:
          duration != null ? BigInt.from(duration.inMilliseconds) : null,
    );
  }

  /// Modulates playback [rate] multiplier preserving pitch (`> 0.0`).
  Future<void> setRate(double rate) async {
    _player._ensureNotDisposed();
    if (rate.isNaN || rate.isInfinite || rate <= 0.0) {
      throw ArgumentError.value(rate, 'rate', 'Rate must be > 0.0');
    }
    MapLogger.debug('setRate($rate)');
    await _rust.setRate(rate: rate.toDouble());
  }

  /// Modulates musical [pitch] multiplier (`> 0.0`).
  Future<void> setPitch(double pitch) async {
    _player._ensureNotDisposed();
    if (pitch.isNaN || pitch.isInfinite || pitch <= 0.0) {
      throw ArgumentError.value(pitch, 'pitch', 'Pitch must be > 0.0');
    }
    MapLogger.debug('setPitch($pitch)');
    await _rust.setPitch(pitch: pitch.toDouble());
  }

  /// Sets stereo [balance] / pan (`-1.0` left to `+1.0` right).
  Future<void> setBalance(double balance) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setBalance($balance)');
    await _rust.setBalance(balance: balance.toDouble());
  }

  /// Toggles monophonic downmixing of stereo channels via [enabled].
  Future<void> setMono(bool enabled) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setMono($enabled)');
    await _rust.setMono(enabled: enabled);
  }

  /// Applies the 10-band ISO peaking [equalizer] configuration.
  Future<void> setEqualizer(Equalizer equalizer) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setEqualizer(enabled: ${equalizer.enabled})');
    await _rust.setEqualizer(
      params: rust_types.RustEqualizerParams(
        gains: Float32List.fromList(equalizer.toList()),
        enabled: equalizer.enabled,
      ),
    );
  }

  /// Configures algorithmic studio reverberation using [reverb].
  Future<void> setReverb(Reverb reverb) async {
    _player._ensureNotDisposed();
    MapLogger.debug(
      'setReverb(enabled: ${reverb.enabled}, roomSize: ${reverb.roomSize}, wet: ${reverb.wet})',
    );
    await _rust.setReverb(
      params: rust_types.RustReverbParams(
        roomSize: reverb.roomSize,
        damping: reverb.damping,
        wet: reverb.wet,
        dry: reverb.dry,
        width: reverb.width,
        mode: 0.0,
        enabled: reverb.enabled,
      ),
    );
  }

  /// Toggles the master True-Peak brickwall limiter protector via [enabled].
  Future<void> setLimiter(bool enabled) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setLimiter($enabled)');
    await _rust.setLimiter(enabled: enabled);
  }

  /// Enables or disables real-time 10-band FFT spectrum visualizer calculation via [enabled].
  ///
  /// For events to be emitted across [PlayerStream.visualizer], this must be set to `true`.
  /// Defaults to `false`.
  Future<void> setVisualizerEnabled(bool enabled) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setVisualizerEnabled($enabled)');
    _player.state._visualizerEnabled = enabled;
    if (!enabled) {
      _player.state._visualizer = VisualizerData.empty();
    }
    await _rust.setVisualizerEnabled(enabled: enabled);
  }

  /// Configures which audio bus [source] feeds the real-time FFT spectrum visualizer.
  Future<void> setVisualizerSource(AudioOutputSource source) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setVisualizerSource(${source.name})');
    _player.state._visualizerSource = source;
    await _rust.setVisualizerSource(source: source.value);
  }

  /// Enables or disables metadata dispatch from the native audio engine via [enabled].
  ///
  /// When `true`, [AudioMetadata] events are emitted across [PlayerStream.metadata]
  /// and stored in [PlayerState.metadata]. Defaults to `false` to avoid saturating
  /// the event bus.
  Future<void> setMetadataEnabled(bool enabled) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setMetadataEnabled($enabled)');
    await _rust.setMetadataEnabled(enabled: enabled);
  }

  /// Configures intelligent silence detection and skipping using [config].
  Future<void> setSilenceConfig(SilenceSkipConfig config) async {
    _player._ensureNotDisposed();
    MapLogger.debug(
      'setSilenceConfig(enabled: ${config.enabled}, mode: ${config.mode.name}, '
      'thresholdDb: ${config.thresholdDb})',
    );
    await _rust.setSilenceConfig(
      config: rust_types.RustSilenceConfig(
        thresholdDb: config.thresholdDb,
        minSilenceDurationMs: config.minSilenceDuration.inMilliseconds,
        paddingMs: config.padding.inMilliseconds,
        enabled: config.enabled,
        mode: config.mode.value,
      ),
    );
  }

  /// Sets, updates, or clears ReplayGain normalization settings for a queue item or current track.
  ///
  /// Targets the item with [id] or at [position]. If neither is given, targets the currently playing track.
  /// If [config] is `null`, any track-specific ReplayGain configuration is removed.
  Future<void> setReplayGain(
    ReplayGainConfig? config, {
    int? id,
    int? position,
  }) async {
    _player._ensureNotDisposed();
    await _awaitInitialQueueIfPending();
    _player._ensureNotDisposed();
    MapLogger.debug(
      'setReplayGain(id: $id, position: $position, gainDb: ${config?.gainDb})',
    );
    await _rust.setReplayGain(
      config: config != null
          ? rust_types.RustReplayGainConfig(
              gainDb: config.gainDb,
              peak: config.peak,
            )
          : null,
      id: id != null ? PlatformInt64Util.from(id) : null,
      position: position != null ? BigInt.from(position) : null,
    );

    // Synchronize ReplayGain metadata on the targeted AudioSource
    AudioSource<dynamic>? target;
    if (id != null) {
      target = _player._sourceRegistry[id];
      if (target == null) {
        for (final item in _player.state.queue) {
          if (item.id == id) {
            target = item;
            break;
          }
        }
      }
    } else if (position != null) {
      if (position >= 0 && position < _player.state.queue.length) {
        target = _player.state.queue[position];
      }
    } else {
      target = _player.state.currentItem;
    }

    if (target != null) {
      target._replayGainDb = config?.gainDb;
      target._replayPeak = config?.peak;
    }
  }

  /// Sets preamplifier gain in decibels via [preampDb].
  Future<void> setPreamp(double preampDb) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setPreamp($preampDb dB)');
    await _rust.setPreamp(preampDb: preampDb.toDouble());
  }

  /// Configures Bauer stereophonic-to-binaural (BS2B) [crossfeed] filtering.
  Future<void> setCrossfeed(Crossfeed crossfeed) async {
    _player._ensureNotDisposed();
    MapLogger.debug(
      'setCrossfeed(enabled: ${crossfeed.enabled}, cutoffHz: ${crossfeed.cutoffHz}, '
      'feedDb: ${crossfeed.feedDb})',
    );
    await _rust.setCrossfeed(
      config: rust_types.RustCrossfeedConfig(
        enabled: crossfeed.enabled,
        cutoffHz: crossfeed.cutoffHz,
        feedDb: crossfeed.feedDb,
      ),
    );
  }

  /// Configures the stereo widener spatializer with [enabled] and [width].
  Future<void> setSpatializer({
    required bool enabled,
    double width = 1.0,
  }) async {
    _player._ensureNotDisposed();
    MapLogger.debug('setSpatializer(enabled: $enabled, width: $width)');
    await _rust.setSpatializer(enabled: enabled, width: width.toDouble());
  }

  /// Configures the dedicated 2D circular music [spatialPanner] DSP stage.
  Future<void> setSpatialPanner(SpatialPanner spatialPanner) async {
    _player._ensureNotDisposed();
    final clamped = SpatialPanner.clamped(
      enabled: spatialPanner.enabled,
      x: spatialPanner.x,
      y: spatialPanner.y,
      orbit: spatialPanner.orbit,
      orbitSpeed: spatialPanner.orbitSpeed,
    );
    MapLogger.debug(
      'setSpatialPanner(enabled: ${clamped.enabled}, x: ${clamped.x}, y: ${clamped.y}, '
      'orbit: ${clamped.orbit}, orbitSpeed: ${clamped.orbitSpeed})',
    );
    await _rust.setSpatialPanner(
      config: rust_types.RustSpatialPannerConfig(
        enabled: clamped.enabled,
        x: clamped.x,
        y: clamped.y,
        orbit: clamped.orbit,
        orbitSpeed: clamped.orbitSpeed,
      ),
    );
  }

  /// Sets default ReplayGain fallback adjustment in [gainDb] and [peak].
  Future<void> setDefaultReplayGain(double gainDb, {double peak = 1.0}) async {
    _player._ensureNotDisposed();
    await _awaitInitialQueueIfPending();
    _player._ensureNotDisposed();
    MapLogger.debug('setDefaultReplayGain(gainDb: $gainDb, peak: $peak)');
    await _rust.setDefaultReplayGain(gainDb: gainDb, peak: peak);
  }

  /// Sets the ReplayGain calculation [mode].
  Future<void> setReplayGainMode(ReplayGainMode mode) async {
    _player._ensureNotDisposed();
    await _awaitInitialQueueIfPending();
    _player._ensureNotDisposed();
    MapLogger.debug('setReplayGainMode(${mode.name})');
    await _rust.setReplayGainMode(mode: mode.index);
  }

  /// Configures resilience behavior when audio playback devices change via [enabled].
  Future<void> setPauseOnDeviceChange(bool enabled) async {
    _player._ensureNotDisposed();
    MapLogger.info(
      '[ACTION:SET_PAUSE_ON_DEVICE_CHANGE] setPauseOnDeviceChange($enabled) requested',
    );
    await _rust.setPauseOnDeviceChange(enabled: enabled);
  }

  /// Updates the playback buffer period size to [bufferSizeFrames] frames.
  Future<void> setBufferSize(int bufferSizeFrames) async {
    _player._ensureNotDisposed();
    if (bufferSizeFrames < 0) {
      throw ArgumentError.value(
        bufferSizeFrames,
        'bufferSizeFrames',
        'Buffer size must be non-negative',
      );
    }
    MapLogger.debug('setBufferSize($bufferSizeFrames frames)');
    await _rust.setBufferSize(bufferSizeFrames: bufferSizeFrames);
  }

  // =========================================================================
  // Autonomous Memory-Budgeted Sound Effects Subsystem
  // =========================================================================

  /// Registers or replaces the catalog of sound [effects] in the native audio engine.
  ///
  /// Memory-backed effects (`AudioSource(Uint8List)`) are decoded and pinned in RAM
  /// (immune to eviction), while Dart immediately releases its local byte references.
  /// File paths (including relative/absolute Web OPFS paths validated strictly) and
  /// network effects are decoded into RAM within the configured memory budget and managed
  /// autonomously by Rust's multi-factor eviction scorer.
  Future<void> setEffects(List<AudioEffect> effects) async {
    _player._ensureNotDisposed();
    MapLogger.info('setEffects() requested with ${effects.length} effects');
    final rustEffects = <rust_types.RustAudioEffect>[];
    for (final effect in effects) {
      if (effect.source._directErrorCode != null) {
        MapLogger.warn(
          'setEffects rejected invalid source for effect "${effect.id}": '
          '${effect.source._directErrorMessage}',
        );
        throw MiniaudioPlayerException(
          effect.source._directErrorMessage ??
              'Invalid audio source for effect "${effect.id}".',
          errorCode: effect.source._directErrorCode,
        );
      }
      final rustSource = _toRustSource(effect.source, 0);
      if (effect.source.isMemory) {
        effect.source._clearBytes();
      }
      rustEffects.add(
        rust_types.RustAudioEffect(
          id: effect.id,
          source: rustSource,
          maxPolyphony: effect.maxPolyphony,
          pinned: effect.pinned,
        ),
      );
    }
    await _rust.setEffects(effects: rustEffects);
    _player.state._loadedEffectIds =
        List.unmodifiable(_rust.getLoadedEffectIds());
    _player.state._allocatedRamBytes = _rust.getAllocatedRamBytes().toInt();
  }

  /// Triggers playback of a polyphonic sound effect identified by [id] and returns a live [Voice] handle.
  ///
  /// If the effect is not currently decoded in RAM, Rust decodes it on demand and
  /// reactively enforces the configured RAM budget using the multi-factor retention score.
  ///
  /// All playback properties (volume, pitch, balance, rate, looping, priority, jitter,
  /// spatial emitter, DSP routing) are configured via [config].
  Future<Voice> playEffect(
    String id, {
    EffectConfig config = const EffectConfig(),
  }) async {
    _player._ensureNotDisposed();
    if (config.volume.isNaN ||
        config.volume.isInfinite ||
        config.volume < 0.0) {
      throw ArgumentError.value(
        config.volume,
        'volume',
        'Effect volume must be >= 0.0',
      );
    }
    if (config.pitch.isNaN ||
        config.pitch.isInfinite ||
        config.pitch <= 0.0) {
      throw ArgumentError.value(
        config.pitch,
        'pitch',
        'Effect pitch must be > 0.0',
      );
    }
    if (config.rate.isNaN ||
        config.rate.isInfinite ||
        config.rate <= 0.0) {
      throw ArgumentError.value(
        config.rate,
        'rate',
        'Effect rate must be > 0.0',
      );
    }

    MapLogger.debug(
      'playEffect("$id", volume: ${config.volume}, pitch: ${config.pitch}, '
      'rate: ${config.rate}, looping: ${config.looping})',
    );
    final voiceId = await _rust.playEffect(
      id: id,
      config: rust_types.RustEffectConfig(
        volume: config.volume,
        balance: config.balance,
        pitch: config.pitch,
        rate: config.rate,
        looping: config.looping,
        priority: config.priority,
        pitchJitter: config.pitchJitter,
        volumeJitter: config.volumeJitter,
        spatial: config.spatial != null
            ? _toRustEmitter(config.spatial!)
            : null,
        dspRouting: config.dspRouting.value,
      ),
    );
    _player.state._loadedEffectIds =
        List.unmodifiable(_rust.getLoadedEffectIds());
    _player.state._allocatedRamBytes = _rust.getAllocatedRamBytes().toInt();
    _player.state._activeVoicesCount = _rust.getActiveVoicesCount().toInt();
    return Voice(voiceId, this);
  }

  /// Stops an active polyphonic voice [voiceId] with a linear [fadeOut].
  Future<void> _stopVoice(
    int voiceId, {
    Duration fadeOut = const Duration(milliseconds: 5),
  }) async {
    _player._ensureNotDisposed();
    MapLogger.debug(
      '_stopVoice(voiceId: $voiceId, fadeOutMs: ${fadeOut.inMilliseconds})',
    );
    await _rust.stopEffect(
      voiceId: voiceId,
      fadeOutMs: BigInt.from(fadeOut.inMilliseconds),
    );
    _player.state._activeVoicesCount = _rust.getActiveVoicesCount().toInt();
  }

  /// Stops all currently rendering polyphonic effect voices with a linear [fadeOut].
  Future<void> stopAllEffects({
    Duration fadeOut = const Duration(milliseconds: 5),
  }) async {
    _player._ensureNotDisposed();
    MapLogger.debug('stopAllEffects(fadeOutMs: ${fadeOut.inMilliseconds})');
    await _rust.stopAllEffects(fadeOutMs: BigInt.from(fadeOut.inMilliseconds));
    _player.state._activeVoicesCount = _rust.getActiveVoicesCount().toInt();
  }

  /// Modulates the linear [volume] of an active polyphonic [voiceId] in real time (`>= 0.0`).
  Future<void> _setVoiceVolume(int voiceId, double volume) async {
    _player._ensureNotDisposed();
    if (volume.isNaN || volume.isInfinite || volume < 0.0) {
      throw ArgumentError.value(
          volume, 'volume', 'Voice volume must be >= 0.0');
    }
    if (MapLogger.isEnabled(MiniaudioLogLevel.verbose)) {
      MapLogger.verbose('_setVoiceVolume(voiceId: $voiceId, volume: $volume)');
    }
    await _rust.setEffectVolume(voiceId: voiceId, volume: volume.toDouble());
  }

  /// Modulates the [pitch] multiplier of an active polyphonic [voiceId] in real time (`> 0.0`).
  Future<void> _setVoicePitch(int voiceId, double pitch) async {
    _player._ensureNotDisposed();
    if (pitch.isNaN || pitch.isInfinite || pitch <= 0.0) {
      throw ArgumentError.value(pitch, 'pitch', 'Voice pitch must be > 0.0');
    }
    if (MapLogger.isEnabled(MiniaudioLogLevel.verbose)) {
      MapLogger.verbose('_setVoicePitch(voiceId: $voiceId, pitch: $pitch)');
    }
    await _rust.setEffectPitch(voiceId: voiceId, pitch: pitch.toDouble());
  }

  /// Modulates the stereo [balance] of an active polyphonic [voiceId] (`-1.0` to `1.0`).
  Future<void> _setVoiceBalance(int voiceId, double balance) async {
    _player._ensureNotDisposed();
    if (MapLogger.isEnabled(MiniaudioLogLevel.verbose)) {
      MapLogger.verbose(
        '_setVoiceBalance(voiceId: $voiceId, balance: $balance)',
      );
    }
    await _rust.setEffectBalance(voiceId: voiceId, balance: balance.toDouble());
  }

  /// Updates the 3D position and velocity [emitter] of an active polyphonic [voiceId].
  Future<void> _setVoiceEmitter(
    int voiceId,
    SpatialEmitter emitter,
  ) async {
    _player._ensureNotDisposed();
    if (MapLogger.isEnabled(MiniaudioLogLevel.verbose)) {
      MapLogger.verbose('_setVoiceEmitter(voiceId: $voiceId)');
    }
    await _rust.setEffectEmitter(
      voiceId: voiceId,
      emitter: _toRustEmitter(emitter),
    );
  }

  /// Updates the 3D spatial position, orientation, and velocity of the global [listener].
  Future<void> setListener(SpatialListener listener) async {
    _player._ensureNotDisposed();
    if (MapLogger.isEnabled(MiniaudioLogLevel.verbose)) {
      MapLogger.verbose('setListener()');
    }
    await _rust.setListener(listener: _toRustListener(listener));
  }

  /// Calibrates the global physics of the 3D Doppler effect via [factor] and [speedOfSound].
  Future<void> setDopplerParameters({
    double factor = 1.0,
    double speedOfSound = 343.3,
  }) async {
    _player._ensureNotDisposed();
    MapLogger.debug(
      'setDopplerParameters(factor: $factor, speedOfSound: $speedOfSound)',
    );
    await _rust.setDopplerParameters(
      factor: factor,
      speedOfSound: speedOfSound,
    );
  }

  // =========================================================================
  // Multi-Destination Output Matrix & Recording
  // =========================================================================

  /// Sets the active outputs for this player instance, replacing any existing ones.
  ///
  /// If [outputs] is empty (`{}`), all physical audio output devices are closed
  /// and zero audio is rendered to hardware.
  ///
  /// ### Physical Endpoint Collision Resolution
  /// If [outputs] contains both `'AUTO'` and an explicit device identifier that resolves
  /// to the same physical OS endpoint, the native Rust audio engine deduplicates the
  /// hardware endpoint so that only one hardware context is opened. The `'AUTO'` output
  /// configuration takes strict precedence over the specific device configuration.
  /// The declared set in [PlayerState.outputs] and [PlayerStream.outputs] remains intact.
  Future<void> setOutputs(Set<AudioOutput> outputs) async {
    _player._ensureNotDisposed();
    MapLogger.info(
      '[ACTION:SET_OUTPUTS] setOutputs() requested with ${outputs.length} outputs: '
      '${outputs.map((o) => '${o.deviceId}(${o.source.name})').toList()}',
    );
    final sw = Stopwatch()..start();
    final rustOutputs = outputs.map((out) {
      return rust_types.RustAudioOutput(
        deviceId: out.deviceId,
        source: out.source.value,
      );
    }).toList();
    await _rust.setOutputs(outputs: rustOutputs);
    MapLogger.info(
      '[ACTION:SET_OUTPUTS] native rust.setOutputs() returned successfully in ${sw.elapsedMilliseconds}ms',
    );
  }

  /// Adds an [output] destination to this player's active outputs.
  Future<void> addOutput(AudioOutput output) async {
    _player._ensureNotDisposed();
    MapLogger.info(
      '[ACTION:ADD_OUTPUT] addOutput(${output.deviceId}, source: ${output.source.name})',
    );
    await _rust.addOutput(
      output: rust_types.RustAudioOutput(
        deviceId: output.deviceId,
        source: output.source.value,
      ),
    );
  }

  /// Removes an [output] destination from this player's active outputs.
  Future<void> removeOutput(AudioOutput output) async {
    _player._ensureNotDisposed();
    MapLogger.info(
      '[ACTION:REMOVE_OUTPUT] removeOutput(${output.deviceId}, source: ${output.source.name})',
    );
    await _rust.removeOutput(
      output: rust_types.RustAudioOutput(
        deviceId: output.deviceId,
        source: output.source.value,
      ),
    );
  }

  /// Starts live recording of rendered audio to a file path (Native/OPFS) or [RecordingByteBuffer].
  ///
  /// ### Web OPFS Behavior & Errors
  /// On **Web**, passing a relative or absolute path without a URI scheme (for example
  /// `'/temporal/sistema/test/1.wav'`, `'temporal/sistema/test/1.wav'`, or `'1.wav'`)
  /// automatically resolves to the browser's Origin Private File System (OPFS), creating
  /// missing subdirectories (`'/temporal/sistema/test/1.wav'` and
  /// `'temporal/sistema/test/1.wav'` map to the same canonical OPFS file
  /// `'temporal/sistema/test/1.wav'`, while `'1.wav'` resolves at OPFS root).
  /// An optional `opfs://` prefix is also accepted, stripped from the canonical output,
  /// and emits an `[INFO]` notice stating it is unnecessary.
  ///
  /// Recording path segments on Web are parsed and sanitized automatically to avoid
  /// browser `InvalidName` errors (while still rejecting empty paths and `..` traversal
  /// with [MapResult.errorInvalidArgs]).
  ///
  /// Throws [MiniaudioPlayerException] with [MapResult.errorUnsupported] when recording
  /// with a path on a browser or non-secure context that does not support OPFS. Pass
  /// `buffer: MemoryRecordingBuffer()` (or a custom [RecordingByteBuffer]) for a
  /// universal cross-browser in-memory fallback.
  ///
  /// Accepts [pathOrBuffer] (a local filesystem path, `file://` URI, Android writable
  /// `content://` URI, Web OPFS relative or absolute path [String], [RecordingByteBuffer],
  /// or `null` when passing [buffer] explicitly). When both a [String] path and [buffer]
  /// are supplied, a warning is logged and [buffer] takes precedence. Encodes audio using
  /// [format] (such as [AudioFileFormat.wav], [AudioFileFormat.wavFloat32],
  /// [AudioFileFormat.rf64], [AudioFileFormat.w64], [AudioFileFormat.aiff],
  /// [AudioFileFormat.caf], or [AudioFileFormat.wavPack]; formats without an active
  /// encoder such as [AudioFileFormat.mp3] or [AudioFileFormat.flac] throw
  /// [MiniaudioPlayerException] with [MapResult.errorUnsupported]) from engine bus [source],
  /// optionally overriding WAV bit depth with [wavFormat].
  Future<void> startRecording(
    Object? pathOrBuffer, {
    RecordingByteBuffer? buffer,
    AudioFileFormat format = AudioFileFormat.wav,
    AudioOutputSource source = AudioOutputSource.all,
    WavFormat? wavFormat,
  }) async {
    _player._ensureNotDisposed();

    String? resolvedPath;
    RecordingByteBuffer? resolvedBuffer = buffer;

    if (pathOrBuffer != null) {
      if (pathOrBuffer is String) {
        resolvedPath = pathOrBuffer;
      } else if (pathOrBuffer is RecordingByteBuffer) {
        if (resolvedBuffer == null) {
          resolvedBuffer = pathOrBuffer;
        } else {
          MapLogger.warnImportant(
            'RecordingByteBuffer passed both positionally and via `buffer:`; prioritizing named `buffer:`.',
          );
        }
      } else {
        throw ArgumentError.value(
          pathOrBuffer,
          'pathOrBuffer',
          'Expected a String path, a RecordingByteBuffer, or null',
        );
      }
    }

    if (resolvedPath == null && resolvedBuffer == null) {
      throw ArgumentError(
        'Either a String path or a RecordingByteBuffer must be provided to startRecording().',
      );
    }

    // Validate container format and resolve bit-depth override before acquiring OS or JS handles.
    final effectiveEncoding = format.resolveForRecording(wavFormat: wavFormat);

    if (resolvedPath != null && resolvedBuffer != null) {
      MapLogger.warnImportant(
        'Both path ("$resolvedPath") and buffer were provided to startRecording(). '
        'Prioritizing RecordingByteBuffer and ignoring path.',
      );
    }

    if (_player._isStartingRecording ||
        _player._activeDartRecording != null ||
        _player.state.isRecording) {
      throw const MiniaudioPlayerException(
        'Recording is already in progress. Call stopRecording() before starting a new session.',
        errorCode: MapResult.errorInvalidState,
      );
    }

    _player._isStartingRecording = true;
    try {
      if (resolvedBuffer != null) {
        MapLogger.info(
          'Starting buffer recording (format=${effectiveEncoding.name}, source=${source.name})',
        );
        final session = _DartBufferRecordingSession<T>(
          player: _player,
          buffer: resolvedBuffer,
          displayPath: resolvedBuffer.path ?? resolvedPath ?? '',
          source: source,
          encoding: effectiveEncoding,
          initialSampleRate: _player._configuredSampleRate,
          initialChannels: _player._configuredChannels,
        );
        await session.start();
        _player._activeDartRecording = session;
        return;
      }

      final trimmedPath = resolvedPath!.trim();
      if (trimmedPath.isEmpty) {
        throw const MiniaudioPlayerException(
          'Recording path cannot be empty.',
          errorCode: MapResult.errorInvalidArgs,
        );
      }

      if (_kIsWeb) {
        final parsed = sanitizeOpfsRecordingPath(trimmedPath);
        if (parsed.hadOpfsPrefix &&
            parsed.errorCode != MapResult.errorUnsupported) {
          MapLogger.logRedundantOpfsPrefix(
            trimmedPath,
            canonicalPath: parsed.hasError ? null : parsed.canonicalPath,
          );
        }
        if (parsed.hasError) {
          throw MiniaudioPlayerException(
            parsed.errorMessage ?? 'Invalid Web OPFS recording path "$trimmedPath".',
            errorCode: parsed.errorCode ?? MapResult.errorInvalidArgs,
          );
        }
        if (!isWebOpfsSupported()) {
          throw const MiniaudioPlayerException(
            'Web path recording requires Origin Private File System (OPFS), which is '
            'unavailable or blocked in this browser/context. Pass buffer: '
            'MemoryRecordingBuffer() (or a custom RecordingByteBuffer) instead.',
            errorCode: MapResult.errorUnsupported,
          );
        }
        final canonicalOpfsPath = parsed.canonicalPath!;
        MapLogger.info(
          'Starting Web OPFS recording (path="$canonicalOpfsPath", '
          'format=${effectiveEncoding.name}, source=${source.name})',
        );
        try {
          await _rust.startRecording(
            path: canonicalOpfsPath,
            format: effectiveEncoding.wireCode,
            source: source.value,
          );
          _player._activeRecordingFormat = effectiveEncoding;
          _player._activeRecordingIsOpfs = true;
          _player.state._recordedDuration = Duration.zero;
          _player.state._recordingSource = source;
          _player.state._isRecording = true;
        } catch (e) {
          MapLogger.error('Failed to start Web OPFS recording: $e');
          throw MiniaudioPlayerException.fromRustError(
            e,
            prefix: 'Failed to start Web OPFS recording',
            defaultErrorCode: MapResult.errorGeneric,
          );
        }
        return;
      }

      if (extractUriScheme(trimmedPath) == 'opfs') {
        throw MiniaudioPlayerException(
          'URI scheme "opfs://" ("$trimmedPath") is only supported on Web.',
          errorCode: MapResult.errorUnsupported,
        );
      }

      MapLogger.info(
        'Starting native recording (path="$resolvedPath", '
        'format=${effectiveEncoding.name}, source=${source.name})',
      );
      try {
        await _rust.startRecording(
          path: resolvedPath,
          format: effectiveEncoding.wireCode,
          source: source.value,
        );
        _player._activeRecordingFormat = effectiveEncoding;
        _player._activeRecordingIsOpfs = false;
        _player.state._recordedDuration = Duration.zero;
        _player.state._recordingSource = source;
        _player.state._isRecording = true;
      } catch (e) {
        MapLogger.error('Failed to start native recording: $e');
        throw MiniaudioPlayerException.fromRustError(
          e,
          prefix: 'Failed to start recording',
          defaultErrorCode: MapResult.errorGeneric,
        );
      }
    } finally {
      _player._isStartingRecording = false;
    }
  }

  /// Starts live audio recording directly into [buffer].
  ///
  /// Configures the recording container using [format], captures from engine bus [source],
  /// and optionally overrides WAV sample encoding via [wavFormat].
  Future<void> startRecordingToBuffer(
    RecordingByteBuffer buffer, {
    AudioFileFormat format = AudioFileFormat.wav,
    AudioOutputSource source = AudioOutputSource.all,
    WavFormat? wavFormat,
  }) {
    return startRecording(
      null,
      buffer: buffer,
      format: format,
      source: source,
      wavFormat: wavFormat,
    );
  }

  /// Stops live recording, finalizes container headers, and returns an immutable [RecordingResult].
  ///
  /// When recorded with a relative or absolute path (or optional `opfs://` prefix) on Web,
  /// [RecordingResult.isOpfs] is `true` and [RecordingResult.path] holds the canonical
  /// sanitized OPFS path without any `opfs://` prefix or leading `/` (for example
  /// `'temporal/sistema/test/1.wav'`), ready for [RecordingResult.download],
  /// [RecordingResult.toAudioSource], [RecordingResult.readBytes],
  /// [RecordingResult.delete], or [MiniaudioPlayer.analyzeAudio].
  Future<RecordingResult> stopRecording() async {
    _player._ensureNotDisposed();
    final dartSession = _player._activeDartRecording;
    if (dartSession != null) {
      _player._activeDartRecording = null;
      MapLogger.info('Stopping Dart buffer recording session');
      return await dartSession.stop();
    }

    MapLogger.info('Stopping native recording session');
    try {
      final res = await _rust.stopRecording();
      final result = RecordingResult(
        path: res.path,
        duration: Duration(milliseconds: res.durationMs.toInt()),
        bytesWritten: res.bytesWritten.toInt(),
        sampleCount: res.sampleCount.toInt(),
        droppedFrames: res.droppedFrames.toInt(),
        format: _player._activeRecordingFormat,
        isOpfs: _player._activeRecordingIsOpfs,
      );
      _player.state._recordedDuration = result.duration;
      _player.state._isRecording = false;
      _player.state._recordingSource = null;
      MapLogger.info(
        'Recording stopped (path="${result.path}", durationMs=${result.duration.inMilliseconds}, '
        'bytes=${result.bytesWritten}, droppedFrames=${result.droppedFrames})',
      );
      return result;
    } catch (e) {
      MapLogger.error('Failed to stop recording: $e');
      throw MiniaudioPlayerException.fromRustError(
        e,
        prefix: 'Failed to stop recording',
        defaultErrorCode: MapResult.errorGeneric,
      );
    } finally {
      _player._activeRecordingFormat = null;
      _player._activeRecordingIsOpfs = false;
    }
  }

  /// Subscribes to a lock-free broadcast Push PCM stream for [source].
  ///
  /// Multiple listeners sharing the same ([source], [format], [frameDuration]) key reuse
  /// a single native dispatcher stream and unmodifiable chunk view without extra copies.
  Stream<AudioPcmChunk> watchAudioBus({
    AudioOutputSource source = AudioOutputSource.all,
    AudioTapFormat format = AudioTapFormat.float32,
    Duration frameDuration = const Duration(milliseconds: 20),
  }) {
    return _player.watchAudioBus(
      source: source,
      format: format,
      frameDuration: frameDuration,
    );
  }

  /// Opens a zero-allocation reusable PCM Pull buffer reading directly from [source].
  ///
  /// Allocates a buffer of [capacityFrames] frames using sample encoding [format].
  Future<AudioTapBuffer> openAudioTapBuffer({
    AudioOutputSource source = AudioOutputSource.all,
    AudioTapFormat format = AudioTapFormat.float32,
    int capacityFrames = 1024,
  }) {
    return _player.openAudioTapBuffer(
      source: source,
      format: format,
      capacityFrames: capacityFrames,
    );
  }

  // =========================================================================
  // Input Routing Matrix & Multi-Capture
  // =========================================================================

  /// Validates and converts an [AudioInputConfig] [config] into its Rust FFI struct.
  rust_types.RustAudioInputConfig _toRustInputConfig(AudioInputConfig config) {
    if (config.volume.isNaN ||
        config.volume.isInfinite ||
        config.volume < 0.0) {
      throw ArgumentError.value(
        config.volume,
        'volume',
        'Input volume must be >= 0.0',
      );
    }
    if (config.monitorVolume.isNaN ||
        config.monitorVolume.isInfinite ||
        config.monitorVolume < 0.0) {
      throw ArgumentError.value(
        config.monitorVolume,
        'monitorVolume',
        'Monitor volume must be >= 0.0',
      );
    }
    return rust_types.RustAudioInputConfig(
      volume: config.volume,
      ducking: config.ducking?.toRust(),
      monitorDirect: config.monitorDirect,
      monitorVolume: config.monitorVolume,
    );
  }

  /// Converts an [AudioInput] [input] into its Rust FFI struct.
  rust_types.RustAudioInput _toRustInput(AudioInput input) {
    return rust_types.RustAudioInput(
      deviceId: input.deviceId,
      config: _toRustInputConfig(input.config),
    );
  }

  /// Sets the active audio capture [inputs], reconciling them in the Rust engine.
  ///
  /// If [inputs] is empty (`{}`), all capture nodes are closed.
  ///
  /// ### Physical Endpoint Collision Resolution
  /// If [inputs] contains both `'AUTO'` and an explicit device identifier that resolves
  /// to the same physical OS capture endpoint, the native Rust audio engine deduplicates the
  /// hardware endpoint so that only one capture stream is opened. The `'AUTO'` input
  /// configuration takes strict precedence over the specific device configuration.
  /// The declared set in [PlayerState.inputs] and [PlayerStream.inputs] remains intact.
  Future<void> setInputs(Set<AudioInput> inputs) async {
    _player._ensureNotDisposed();
    MapLogger.info(
      '[ACTION:SET_INPUTS] setInputs() requested with ${inputs.length} inputs: '
      '${inputs.map((i) => i.deviceId).toList()}',
    );
    final sw = Stopwatch()..start();
    final rustList = inputs.map(_toRustInput).toList();
    await _rust.setInputs(inputs: rustList);
    MapLogger.info(
      '[ACTION:SET_INPUTS] native rust.setInputs() returned successfully in ${sw.elapsedMilliseconds}ms',
    );
  }

  /// Adds an audio [input] capture node to the player.
  ///
  /// Throws [StateError] if an input with the same device identifier is already active.
  Future<void> addInput(AudioInput input) async {
    _player._ensureNotDisposed();
    if (_player.state.inputs.any((i) => i.deviceId == input.deviceId)) {
      throw StateError(
        'Input with deviceId ${input.deviceId} is already active. Use configureInput to modify it.',
      );
    }
    MapLogger.info('[ACTION:ADD_INPUT] addInput(${input.deviceId})');
    await _rust.addInput(input: _toRustInput(input));
  }

  /// Removes an audio [input] capture node from the player.
  Future<void> removeInput(AudioInput input) async {
    _player._ensureNotDisposed();
    MapLogger.info('[ACTION:REMOVE_INPUT] removeInput(${input.deviceId})');
    await _rust.removeInput(input: _toRustInput(input));
  }

  /// Modulates runtime [config] parameters of an active capture node identified by [deviceId].
  ///
  /// Throws [StateError] if no active input exists for [deviceId].
  Future<void> configureInput(
    AudioInputConfig config, {
    String deviceId = 'AUTO',
  }) async {
    _player._ensureNotDisposed();
    if (!_player.state.inputs.any((i) => i.deviceId == deviceId)) {
      throw StateError(
        'Cannot configure input: deviceId $deviceId is not currently active.',
      );
    }
    MapLogger.debug(
      'configureInput(deviceId: $deviceId, volume: ${config.volume}, '
      'monitorDirect: ${config.monitorDirect})',
    );
    await _rust.configureInput(
      deviceId: deviceId,
      config: _toRustInputConfig(config),
    );
  }

  // =========================================================================
  // Spatial Conversion Helpers
  // =========================================================================

  /// Converts a [SpatialEmitter] [e] into its Rust FFI descriptor.
  static rust_types.RustSpatialEmitter _toRustEmitter(SpatialEmitter e) =>
      rust_types.RustSpatialEmitter(
        position: rust_types.RustVector3(
          x: e.position.x,
          y: e.position.y,
          z: e.position.z,
        ),
        velocity: rust_types.RustVector3(
          x: e.velocity.x,
          y: e.velocity.y,
          z: e.velocity.z,
        ),
        direction: e.direction != null
            ? rust_types.RustVector3(
                x: e.direction!.x,
                y: e.direction!.y,
                z: e.direction!.z,
              )
            : null,
        minDistance: e.minDistance,
        maxDistance: e.maxDistance,
        rolloffFactor: e.rolloffFactor,
        dopplerFactor: e.dopplerFactor,
        innerAngleRad: e.innerAngleRad,
        outerAngleRad: e.outerAngleRad,
        outerGain: e.outerGain,
        distanceModel: rust_types.RustDistanceModel.inverse,
      );

  /// Converts a [SpatialListener] [l] into its Rust FFI descriptor.
  static rust_types.RustSpatialListener _toRustListener(SpatialListener l) =>
      rust_types.RustSpatialListener(
        position: rust_types.RustVector3(
          x: l.position.x,
          y: l.position.y,
          z: l.position.z,
        ),
        velocity: rust_types.RustVector3(
          x: l.velocity.x,
          y: l.velocity.y,
          z: l.velocity.z,
        ),
        forward: rust_types.RustVector3(
          x: l.forward.x,
          y: l.forward.y,
          z: l.forward.z,
        ),
        up: rust_types.RustVector3(x: l.up.x, y: l.up.y, z: l.up.z),
      );
}
