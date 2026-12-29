#ifndef MINIAUDIO_DEVICE_BRIDGE_H
#define MINIAUDIO_DEVICE_BRIDGE_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C"
{
#endif

    typedef struct map_device_context map_device_context_t;

    typedef struct
    {
        char id[516];           /**< Selector ID encoded as hex string, or "auto" for default */
        char effective_id[516]; /**< Physical OS hardware endpoint ID currently active */
        char name[256];         /**< Human-readable device name */
        int32_t is_default;     /**< 1 if system default playback device, 0 otherwise */
        int32_t is_auto;        /**< 1 if auto (system-managed) routing, 0 for pinned hardware device */
    } map_device_info_t;

    /* Callback exported by Rust to render interleaved f32 PCM audio frames */
    extern void rust_render_pcm_frames(void *user_data, float *output_frames, uint32_t frame_count);

    /* Callback exported by Rust to receive captured f32 PCM audio frames from microphone/line-in */
    extern void rust_capture_pcm_frames(void *user_data, const float *input_frames, uint32_t frame_count);

    /* Callback exported by Rust to receive hardware lifecycle notifications from the OS */
    extern void rust_on_device_notification(void *user_data, int32_t notification_type);

    /* Device control and lifecycle API implemented in C on top of miniaudio.h */

    /**
     * Initializes and opens an OS audio playback device using miniaudio.
     *
     * @param sample_rate Desired sample rate (Hz), or 0 for default 44100 Hz.
     * @param channels Desired channel count, or 0 for stereo (2).
     * @param period_size_in_frames Buffer period size in frames.
     * @param playback_device_id Target hardware endpoint hex ID, name, or "auto" for system default.
     * @param rust_user_data Opaque pointer passed back to Rust callbacks.
     * @param out_result Output error code (0 on success, negative on error).
     * @return Allocated device context, or NULL on failure.
     */
    map_device_context_t *map_device_create(
        uint32_t sample_rate,
        uint32_t channels,
        uint32_t period_size_in_frames,
        const char *playback_device_id,
        void *rust_user_data,
        int32_t *out_result);

    /**
     * Initializes and opens an OS audio capture (recording/microphone) device using miniaudio.
     *
     * @param sample_rate Desired sample rate (Hz), or 0 for default 44100 Hz.
     * @param channels Desired channel count, or 0 for mono (1).
     * @param period_size_in_frames Buffer period size in frames.
     * @param capture_device_id Target capture endpoint hex ID, name, or "auto" for system default.
     * @param rust_user_data Opaque pointer passed back to Rust callbacks.
     * @param out_result Output error code (0 on success, negative on error).
     * @return Allocated capture device context, or NULL on failure.
     */
    map_device_context_t *map_capture_device_create(
        uint32_t sample_rate,
        uint32_t channels,
        uint32_t period_size_in_frames,
        const char *capture_device_id,
        void *rust_user_data,
        int32_t *out_result);

    /**
     * Starts the audio device backend rendering/capture loop.
     */
    int32_t map_device_start(map_device_context_t *ctx);

    /**
     * Stops the audio device backend rendering/capture loop.
     */
    int32_t map_device_stop(map_device_context_t *ctx);

    /**
     * Uninitializes miniaudio hardware resources and frees the context memory.
     */
    int32_t map_device_destroy(map_device_context_t *ctx);

    /**
     * Returns 1 if the audio device is currently in the started state, 0 otherwise.
     */
    int32_t map_device_is_started(const map_device_context_t *ctx);

    /**
     * Opaque handle for an OS-level audio device default/topology change watcher.
     */
    typedef struct map_os_device_watcher map_os_device_watcher_t;

    /**
     * Callback invoked from OS audio notification threads when default or topology changes occur.
     */
    typedef void (*map_os_device_change_cb)(void *user_data, int32_t event_kind);

    #define MAP_OS_DEVICE_EVENT_DEFAULT_CHANGED 1
    #define MAP_OS_DEVICE_EVENT_TOPOLOGY_CHANGED 2

    /**
     * Registers an OS-level watcher for default device and topology changes (Windows IMMNotificationClient,
     * macOS CoreAudio property listeners). Returns NULL on unsupported platforms or failure.
     */
    map_os_device_watcher_t *map_os_device_watcher_create(
        map_os_device_change_cb callback,
        void *user_data);

    /**
     * Unregisters and frees an OS-level device watcher created by map_os_device_watcher_create.
     */
    void map_os_device_watcher_destroy(map_os_device_watcher_t *watcher);

    /**
     * Returns an estimated OS playback or capture callback period size in client-rate frames,
     * or 0 if unavailable or uninitialized.
     */
    uint32_t map_device_get_callback_period_hint_frames(const map_device_context_t *ctx);

    /**
     * Enumerates all physical audio playback devices available on the host system.
     */
    int32_t map_device_enumerate_devices(map_device_info_t **out_devices, uint32_t *out_count);

    /**
     * Enumerates all physical audio capture devices available on the host system.
     */
    int32_t map_device_enumerate_capture_devices(map_device_info_t **out_devices, uint32_t *out_count);

    /**
     * Deallocates the array of device info structures returned by enumeration functions.
     */
    void map_device_free_devices(map_device_info_t *devices);

    /**
     * Combined playback and capture hardware device enumeration result.
     */
    typedef struct
    {
        map_device_info_t *playback_devices;
        uint32_t playback_count;
        map_device_info_t *capture_devices;
        uint32_t capture_count;
    } map_all_devices_t;

    /**
     * Enumerates both playback and capture devices in a single call.
     */
    int32_t map_device_enumerate_all(map_all_devices_t *out_all);

    /**
     * Frees all arrays within the combined device enumeration structure.
     */
    void map_device_free_all(map_all_devices_t *all);

#ifdef __cplusplus
}
#endif

#endif /* MINIAUDIO_DEVICE_BRIDGE_H */
