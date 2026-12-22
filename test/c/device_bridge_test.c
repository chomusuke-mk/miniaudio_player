/**
 * @file device_bridge_test.c
 * @brief C11 hardware bridge verification suite for `miniaudio_device_bridge.c`.
 *
 * Tests exclusively the thin C hardware abstraction layer (`map_device_*`) over `miniaudio.h`
 * (with `MA_NO_DECODING`, `MA_NO_ENCODING`, `MA_NO_RESOURCE_MANAGER`, `MA_NO_NODE_GRAPH`, `MA_NO_ENGINE`):
 *   1. NULL-pointer and boundary guard contracts across all exported C functions.
 *   2. Playback, capture, and combined enumeration (`map_device_enumerate_*` / `map_device_enumerate_all`).
 *   3. Playback device lifecycle (`create` -> `start` -> `rust_render_pcm_frames` callback -> `stop` -> `destroy`).
 *   4. Device selector fallback (`invalid_hex_id` -> `"auto"`) and explicit `"auto"` + capture smoke lifecycle.
 *
 * Build & Run (with AddressSanitizer & UndefinedBehaviorSanitizer):
 *   Linux:
 *     cc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined \
 *        -Irust/c_src test/c/device_bridge_test.c rust/c_src/miniaudio_device_bridge.c \
 *        -lpthread -lm -ldl -o /tmp/device_bridge_test && /tmp/device_bridge_test
 *   macOS:
 *     clang -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined \
 *        -Irust/c_src test/c/device_bridge_test.c rust/c_src/miniaudio_device_bridge.c \
 *        -framework CoreAudio -framework AudioToolbox -framework CoreFoundation -lpthread -lm \
 *        -o /tmp/device_bridge_test && /tmp/device_bridge_test
 *   Windows (MSVC Developer Command Prompt):
 *     cl /nologo /std:c11 /experimental:c11atomics /D_CRT_SECURE_NO_WARNINGS /W3 \
 *        -Irust/c_src test/c/device_bridge_test.c rust/c_src/miniaudio_device_bridge.c \
 *        ole32.lib winmm.lib advapi32.lib /Fe:device_bridge_test.exe && device_bridge_test.exe
 */

#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#define _POSIX_C_SOURCE 200809L
#include <time.h>
#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif
#endif
#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "miniaudio_device_bridge.h"

typedef struct {
    atomic_uint render_calls;
    atomic_uint frames_rendered;
    atomic_uint capture_calls;
    atomic_int last_notification;
} bridge_test_state_t;

void rust_render_pcm_frames(void* user_data, float* output_frames, uint32_t frame_count) {
    if (output_frames != NULL && frame_count > 0) {
        memset(output_frames, 0, (size_t)frame_count * 2 * sizeof(float));
    }
    if (user_data != NULL) {
        bridge_test_state_t* st = (bridge_test_state_t*)user_data;
        atomic_fetch_add_explicit(&st->render_calls, 1, memory_order_relaxed);
        atomic_fetch_add_explicit(&st->frames_rendered, frame_count, memory_order_relaxed);
    }
}

void rust_capture_pcm_frames(void* user_data, const float* input_frames, uint32_t frame_count) {
    (void)input_frames;
    (void)frame_count;
    if (user_data != NULL) {
        bridge_test_state_t* st = (bridge_test_state_t*)user_data;
        atomic_fetch_add_explicit(&st->capture_calls, 1, memory_order_relaxed);
    }
}

void rust_on_device_notification(void* user_data, int32_t notification_type) {
    if (user_data != NULL) {
        bridge_test_state_t* st = (bridge_test_state_t*)user_data;
        atomic_store_explicit(&st->last_notification, notification_type, memory_order_relaxed);
    }
}

static void sleep_ms(long ms) {
#if defined(_WIN32)
    Sleep((DWORD)(ms > 0 ? ms : 0));
#else
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
#endif
}

static void test_null_pointer_contracts(void) {
    assert(map_device_start(NULL) == -2);
    assert(map_device_stop(NULL) == -2);
    assert(map_device_destroy(NULL) == 0);
    assert(map_device_is_started(NULL) == 0);
    assert(map_device_get_callback_period_hint_frames(NULL) == 0);
    assert(map_os_device_watcher_create(NULL, NULL) == NULL);
    map_os_device_watcher_destroy(NULL);

    map_device_info_t* devices = NULL;
    uint32_t count = 0;
    assert(map_device_enumerate_devices(NULL, &count) == -2);
    assert(map_device_enumerate_devices(&devices, NULL) == -2);
    assert(map_device_enumerate_capture_devices(NULL, &count) == -2);
    assert(map_device_enumerate_capture_devices(&devices, NULL) == -2);
    assert(map_device_enumerate_all(NULL) == -2);

    map_device_free_devices(NULL);
    map_device_free_all(NULL);
}

static void test_device_enumeration(void) {
    map_device_info_t* playback_devs = NULL;
    uint32_t playback_count = 0;
    int32_t res = map_device_enumerate_devices(&playback_devs, &playback_count);
    assert(res == 0);
    if (playback_count > 0) {
        assert(playback_devs != NULL);
        assert(strlen(playback_devs[0].name) > 0);
        assert(strlen(playback_devs[0].id) > 0);
    }
    map_device_free_devices(playback_devs);

    map_device_info_t* capture_devs = NULL;
    uint32_t capture_count = 0;
    int32_t cap_res = map_device_enumerate_capture_devices(&capture_devs, &capture_count);
    assert(cap_res == 0);
    map_device_free_devices(capture_devs);

    map_all_devices_t all;
    memset(&all, 0, sizeof(all));
    assert(map_device_enumerate_all(&all) == 0);
    if (all.playback_count > 0) {
        assert(all.playback_devices != NULL);
        assert(strlen(all.playback_devices[0].name) > 0);
        assert(strlen(all.playback_devices[0].id) > 0);
        assert(strlen(all.playback_devices[0].effective_id) > 0);
    }
    if (all.capture_count > 0) {
        assert(all.capture_devices != NULL);
        assert(strlen(all.capture_devices[0].name) > 0);
        assert(strlen(all.capture_devices[0].id) > 0);
    }
    map_device_free_all(&all);
    assert(all.playback_devices == NULL && all.playback_count == 0 &&
           all.capture_devices == NULL && all.capture_count == 0);
}

static void test_playback_lifecycle_and_callback_bridge(void) {
    bridge_test_state_t state = {0};
    int32_t out_result = -1;

    /* Create with invalid device ID to verify deterministic fallback to "auto" */
    map_device_context_t* ctx = map_device_create(
        48000,
        2,
        512,
        "non_existent_device_id_fallback_to_auto",
        &state,
        &out_result
    );

    if (ctx == NULL) {
        /* Headless CI environment without an audio backend */
        printf("[SKIP] No audio playback backend available on this host (result=%d)\n", out_result);
        return;
    }

    assert(out_result == 0);
    assert(map_device_is_started(ctx) == 0);
    uint32_t hint = map_device_get_callback_period_hint_frames(ctx);
    assert(hint <= 48000u / 4u);
    assert(map_device_start(ctx) == 0);
    assert(map_device_is_started(ctx) == 1);

    for (int i = 0; i < 50; ++i) {
        if (atomic_load_explicit(&state.render_calls, memory_order_relaxed) > 0) {
            break;
        }
        sleep_ms(10);
    }

    unsigned int calls = atomic_load_explicit(&state.render_calls, memory_order_relaxed);
    unsigned int frames = atomic_load_explicit(&state.frames_rendered, memory_order_relaxed);
    assert(calls > 0);
    assert(frames > 0);

    assert(map_device_stop(ctx) == 0);
    assert(map_device_is_started(ctx) == 0);
    assert(map_device_destroy(ctx) == 0);

    /* Explicit "auto" create/start/stop/destroy cycle + alias checks */
    static const char* default_aliases[] = { "auto", "AUTO", "default" };
    for (size_t i = 0; i < sizeof(default_aliases) / sizeof(default_aliases[0]); ++i) {
        bridge_test_state_t alias_state = {0};
        int32_t alias_result = -1;
        map_device_context_t* alias_ctx = map_device_create(
            44100,
            2,
            512,
            default_aliases[i],
            &alias_state,
            &alias_result
        );
        assert(alias_ctx != NULL);
        assert(alias_result == 0);
        assert(map_device_start(alias_ctx) == 0);
        sleep_ms(20);
        assert(map_device_stop(alias_ctx) == 0);
        assert(map_device_destroy(alias_ctx) == 0);
    }
}

static void test_capture_lifecycle_smoke(void) {
    bridge_test_state_t state = {0};
    int32_t out_result = -1;

    map_device_context_t* ctx = map_capture_device_create(
        48000,
        1,
        512,
        "auto",
        &state,
        &out_result
    );

    if (ctx == NULL) {
        printf("[SKIP] No audio capture backend available on this host (result=%d)\n", out_result);
        return;
    }

    assert(out_result == 0);
    uint32_t hint = map_device_get_callback_period_hint_frames(ctx);
    assert(hint <= 48000u / 4u);
    assert(map_device_start(ctx) == 0);
    sleep_ms(30);
    assert(map_device_stop(ctx) == 0);
    assert(map_device_destroy(ctx) == 0);
}

typedef struct {
    atomic_uint events;
} watcher_test_state_t;

static void test_os_watcher_cb(void* user_data, int32_t event_kind) {
    (void)event_kind;
    if (user_data != NULL) {
        watcher_test_state_t* st = (watcher_test_state_t*)user_data;
        atomic_fetch_add_explicit(&st->events, 1, memory_order_relaxed);
    }
}

static void test_os_device_watcher_lifecycle(void) {
    watcher_test_state_t state = {0};
    map_os_device_watcher_t* watcher = map_os_device_watcher_create(test_os_watcher_cb, &state);
#if defined(_WIN32) || (defined(__APPLE__) && !TARGET_OS_IPHONE)
    assert(watcher != NULL);
#endif
    map_os_device_watcher_destroy(watcher);
}

int main(void) {
    printf("Running C hardware bridge tests (test/c/device_bridge_test.c)...\n");
    test_null_pointer_contracts();
    test_device_enumeration();
    test_os_device_watcher_lifecycle();
    test_playback_lifecycle_and_callback_bridge();
    test_capture_lifecycle_smoke();
    printf("All C hardware bridge tests passed!\n");
    return 0;
}
