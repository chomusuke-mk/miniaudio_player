/**
 * @file miniaudio_device_bridge.c
 * @brief Thin C11 hardware audio device bridge for OS backend interactions via miniaudio.h.
 *
 * Utilizes 100% original, unmodified miniaudio.h configured strictly as
 * the low-level hardware abstraction layer (ma_device and ma_context).
 * Android JNI operations (AudioManager enumeration, ContentResolver, NDK
 * AAssetManager) live cleanly in Rust under `rust/src/bridge/android/`.
 */

#define MA_NO_DECODING
#define MA_NO_ENCODING
#define MA_NO_RESOURCE_MANAGER
#define MA_NO_NODE_GRAPH
#define MA_NO_ENGINE

#define MINIAUDIO_IMPLEMENTATION
#include "miniaudio.h"
#include "miniaudio_device_bridge.h"

#if defined(_WIN32)
#include <objbase.h>
#endif

#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(__ANDROID__)
#include <android/log.h>
#endif

#define MAP_BRIDGE_LOG_ERROR 1
#define MAP_BRIDGE_LOG_WARN  2
#define MAP_BRIDGE_LOG_INFO  3
#define MAP_BRIDGE_LOG_DEBUG 4

#if defined(__GNUC__) || defined(__clang__)
__attribute__((format(printf, 3, 4)))
#endif
static void map_bridge_log(int level, const char *level_tag, const char *fmt, ...)
{
#if defined(__ANDROID__)
    int prio = ANDROID_LOG_INFO;
    if (level <= MAP_BRIDGE_LOG_ERROR)
    {
        prio = ANDROID_LOG_ERROR;
    }
    else if (level == MAP_BRIDGE_LOG_WARN)
    {
        prio = ANDROID_LOG_WARN;
    }
    else if (level >= MAP_BRIDGE_LOG_DEBUG)
    {
        prio = ANDROID_LOG_DEBUG;
    }
    (void)level_tag;
    va_list ap;
    va_start(ap, fmt);
    __android_log_vprint(prio, "miniaudio_player", fmt, ap);
    va_end(ap);
#else
    if (level >= MAP_BRIDGE_LOG_DEBUG)
    {
        (void)level_tag;
        (void)fmt;
        return;
    }
    char body[1024];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(body, sizeof(body), fmt, ap);
    va_end(ap);
    fprintf(stderr, "[miniaudio_player][%s] %s\n", level_tag, body);
#endif
}

#define MAP_LOG_ERROR(...) map_bridge_log(MAP_BRIDGE_LOG_ERROR, "ERROR", __VA_ARGS__)
#define MAP_LOG_WARN(...)  map_bridge_log(MAP_BRIDGE_LOG_WARN,  "WARN",  __VA_ARGS__)
#define MAP_LOG_INFO(...)  map_bridge_log(MAP_BRIDGE_LOG_INFO,  "INFO",  __VA_ARGS__)
#define MAP_LOG_DEBUG(...) map_bridge_log(MAP_BRIDGE_LOG_DEBUG, "DEBUG", __VA_ARGS__)

#if defined(__ANDROID__)
static MA_PFN_AAudioStream_waitForStateChange g_orig_AAudioStream_waitForStateChange = NULL;

static ma_aaudio_result_t map_aaudio_waitForStateChange_hook(
    ma_AAudioStream *stream,
    ma_aaudio_stream_state_t inputState,
    ma_aaudio_stream_state_t *nextState,
    int64_t timeoutNanoseconds)
{
    (void)timeoutNanoseconds;
    if (g_orig_AAudioStream_waitForStateChange == NULL)
    {
        return -1;
    }

    /* Defensive 1-second timeout instead of 5 seconds */
    int64_t safeTimeout = 1000000000LL;
    ma_aaudio_result_t resultAA =
        g_orig_AAudioStream_waitForStateChange(stream, inputState, nextState, safeTimeout);
    if (resultAA != 0 /* AAUDIO_OK */)
    {
        if (nextState != NULL)
        {
            if (inputState == 2 /* STARTING */ || inputState == 3 /* STARTED */)
            {
                return 0;
            }
        }
    }
    return resultAA;
}

static void map_android_install_aaudio_hook(ma_context *pContext)
{
    if (pContext == NULL)
    {
        return;
    }
    /* Clean interception of AAudio hook without modifying miniaudio.h */
    if (pContext->backend == ma_backend_aaudio && pContext->aaudio.AAudioStream_waitForStateChange != NULL)
    {
        if (g_orig_AAudioStream_waitForStateChange == NULL &&
            pContext->aaudio.AAudioStream_waitForStateChange != (ma_proc)map_aaudio_waitForStateChange_hook)
        {
            g_orig_AAudioStream_waitForStateChange =
                (MA_PFN_AAudioStream_waitForStateChange)pContext->aaudio.AAudioStream_waitForStateChange;
        }
        pContext->aaudio.AAudioStream_waitForStateChange = (ma_proc)map_aaudio_waitForStateChange_hook;
    }
}
#endif

struct map_device_context
{
    ma_context context;
    ma_device device;
    ma_bool32 has_context;
    ma_bool32 is_device_init;
    void *rust_user_data;
    uint32_t sample_rate;
    uint32_t channels;
};

static int map_str_eq_icase(const char *a, const char *b)
{
    if (a == NULL || b == NULL)
    {
        return 0;
    }
    while (*a != '\0' && *b != '\0')
    {
        unsigned char ca = (unsigned char)*a++;
        unsigned char cb = (unsigned char)*b++;
        if (ca >= 'A' && ca <= 'Z')
        {
            ca = (unsigned char)(ca + ('a' - 'A'));
        }
        if (cb >= 'A' && cb <= 'Z')
        {
            cb = (unsigned char)(cb + ('a' - 'A'));
        }
        if (ca != cb)
        {
            return 0;
        }
    }
    return (*a == '\0' && *b == '\0') ? 1 : 0;
}

static ma_bool32 map_is_device_id_default(const char *str)
{
    size_t i, len;
    if (str == NULL || str[0] == '\0')
    {
        return MA_TRUE;
    }
    if (map_str_eq_icase(str, "auto") ||
        map_str_eq_icase(str, "default") ||
        strcmp(str, "0") == 0)
    {
        return MA_TRUE;
    }
    len = strlen(str);
    if (len == sizeof(ma_device_id) * 2)
    {
        for (i = 0; i < len; i++)
        {
            if (str[i] != '0')
            {
                return MA_FALSE;
            }
        }
        return MA_TRUE;
    }
    return MA_FALSE;
}

static void map_device_id_to_string(const ma_device_id *pID, char *out_str, size_t max_len)
{
    if (out_str == NULL || max_len == 0)
    {
        return;
    }
    if (pID == NULL)
    {
        out_str[0] = '\0';
        return;
    }
#if defined(__ANDROID__)
    if (pID->aaudio > 0)
    {
        snprintf(out_str, max_len, "%d", (int)pID->aaudio);
    }
    else
    {
        snprintf(out_str, max_len, "0");
    }
    return;
#else
    if (max_len < (sizeof(ma_device_id) * 2 + 1))
    {
        out_str[0] = '\0';
        return;
    }
    static const char hex_digits[] = "0123456789abcdef";
    const unsigned char *bytes = (const unsigned char *)pID;
    for (size_t i = 0; i < sizeof(ma_device_id); i++)
    {
        out_str[i * 2] = hex_digits[bytes[i] >> 4];
        out_str[i * 2 + 1] = hex_digits[bytes[i] & 0x0F];
    }
    out_str[sizeof(ma_device_id) * 2] = '\0';
#endif
}

static ma_bool32 map_string_to_device_id(const char *str, ma_device_id *out_id)
{
    if (str == NULL || out_id == NULL)
    {
        return MA_FALSE;
    }
    memset(out_id, 0, sizeof(ma_device_id));
    if (strlen(str) == sizeof(ma_device_id) * 2)
    {
        unsigned char *bytes = (unsigned char *)out_id;
        for (size_t i = 0; i < sizeof(ma_device_id); i++)
        {
            unsigned int val;
            if (sscanf(str + (i * 2), "%02x", &val) != 1)
            {
                return MA_FALSE;
            }
            bytes[i] = (unsigned char)val;
        }
        return MA_TRUE;
    }
#if defined(__ANDROID__)
    {
        const char *num_str = str;
        if (strncmp(str, "android:", 8) == 0)
        {
            num_str = str + 8;
        }
        if (num_str[0] >= '0' && num_str[0] <= '9')
        {
            char *endptr = NULL;
            long int_val = strtol(num_str, &endptr, 10);
            if (endptr != num_str && *endptr == '\0' && int_val > 0 && int_val <= INT32_MAX)
            {
                out_id->aaudio = (ma_int32)int_val;
                out_id->opensl = (ma_uint32)int_val;
                return MA_TRUE;
            }
        }
    }
#endif
    return MA_FALSE;
}

static map_device_info_t *map_convert_ma_device_list(const ma_device_info *infos, ma_uint32 count, int32_t *out_err)
{
    if (out_err != NULL)
    {
        *out_err = 0;
    }
    if (count == 0 || infos == NULL)
    {
        return NULL;
    }
    map_device_info_t *devices = (map_device_info_t *)calloc(count, sizeof(map_device_info_t));
    if (devices == NULL)
    {
        if (out_err != NULL)
        {
            *out_err = -3; /* OUT_OF_MEMORY */
        }
        return NULL;
    }
    for (ma_uint32 i = 0; i < count; ++i)
    {
        snprintf(devices[i].name, sizeof(devices[i].name), "%s", infos[i].name);
        map_device_id_to_string(&infos[i].id, devices[i].id, sizeof(devices[i].id));
        map_device_id_to_string(&infos[i].id, devices[i].effective_id, sizeof(devices[i].effective_id));
        devices[i].is_default = infos[i].isDefault;
        devices[i].is_auto = 0;
    }
    return devices;
}

static const ma_device_id *map_resolve_custom_device_id(
    ma_context *pContext,
    ma_device_type devType,
    const char *device_id,
    ma_device_id *out_id)
{
    if (out_id == NULL || map_is_device_id_default(device_id))
    {
        return NULL;
    }

#if !defined(__ANDROID__)
    ma_device_info *pInfos = NULL;
    ma_uint32 count = 0;
    ma_result res = (devType == ma_device_type_capture)
                        ? ma_context_get_devices(pContext, NULL, NULL, &pInfos, &count)
                        : ma_context_get_devices(pContext, &pInfos, &count, NULL, NULL);
    if (res == MA_SUCCESS && pInfos != NULL)
    {
        for (ma_uint32 i = 0; i < count; ++i)
        {
            char dev_hex[sizeof(ma_device_id) * 2 + 1];
            map_device_id_to_string(&pInfos[i].id, dev_hex, sizeof(dev_hex));
            if (strcmp(pInfos[i].name, device_id) == 0 ||
                strcmp(dev_hex, device_id) == 0)
            {
                *out_id = pInfos[i].id;
                return out_id;
            }
        }
    }
#else
    (void)pContext;
    (void)devType;
#endif

    if (map_string_to_device_id(device_id, out_id))
    {
        return out_id;
    }

    return NULL;
}

static void map_device_data_callback(ma_device *pDevice, void *pOutput, const void *pInput, ma_uint32 frameCount)
{
    (void)pInput;
    map_device_context_t *ctx = (map_device_context_t *)pDevice->pUserData;
    if (ctx != NULL)
    {
        rust_render_pcm_frames(ctx->rust_user_data, (float *)pOutput, (uint32_t)frameCount);
    }
}

static void map_capture_data_callback(ma_device *pDevice, void *pOutput, const void *pInput, ma_uint32 frameCount)
{
    (void)pOutput;
    map_device_context_t *ctx = (map_device_context_t *)pDevice->pUserData;
    if (ctx != NULL && pInput != NULL)
    {
        rust_capture_pcm_frames(ctx->rust_user_data, (const float *)pInput, (uint32_t)frameCount);
    }
}

static void map_device_notification_callback(const ma_device_notification *pNotification)
{
    if (pNotification == NULL || pNotification->pDevice == NULL)
    {
        return;
    }
    MAP_LOG_WARN("[C_BRIDGE:NOTIF] ma_device_notification callback received: type=%d", (int)pNotification->type);
    map_device_context_t *ctx = (map_device_context_t *)pNotification->pDevice->pUserData;
    if (ctx != NULL)
    {
        rust_on_device_notification(ctx->rust_user_data, (int32_t)pNotification->type);
    }
}

map_device_context_t *map_device_create(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t period_size_in_frames,
    const char *playback_device_id,
    void *rust_user_data,
    int32_t *out_result)
{
    map_device_context_t *ctx = (map_device_context_t *)calloc(1, sizeof(map_device_context_t));
    if (ctx == NULL)
    {
        if (out_result)
            *out_result = -3; /* OUT_OF_MEMORY */
        return NULL;
    }

    ctx->rust_user_data = rust_user_data;
    ctx->sample_rate = sample_rate ? sample_rate : 44100;
    ctx->channels = channels ? channels : 2;

    MAP_LOG_INFO("[C_BRIDGE:CREATE:START] map_device_create starting for device '%s' (sr=%u, ch=%u, period=%u)...",
                 playback_device_id ? playback_device_id : "auto", ctx->sample_rate, ctx->channels, period_size_in_frames);

    ma_context_config ctx_cfg = ma_context_config_init();
    ma_result res = ma_context_init(NULL, 0, &ctx_cfg, &ctx->context);
    if (res != MA_SUCCESS)
    {
        free(ctx);
        if (out_result)
            *out_result = -4; /* ENGINE_INIT */
        return NULL;
    }
    ctx->has_context = MA_TRUE;

#if defined(__ANDROID__)
    map_android_install_aaudio_hook(&ctx->context);
#endif

    ma_device_config dev_cfg = ma_device_config_init(ma_device_type_playback);
    dev_cfg.playback.format = ma_format_f32;
    dev_cfg.playback.channels = ctx->channels;
    dev_cfg.sampleRate = ctx->sample_rate;
    dev_cfg.periodSizeInFrames = period_size_in_frames;
#if defined(__ANDROID__)
    dev_cfg.aaudio.usage = ma_aaudio_usage_media;
    dev_cfg.aaudio.contentType = ma_aaudio_content_type_music;
#endif
#if defined(_WIN32)
    /* Let HardwareDeviceSupervisor + map_os_device_watcher own hot-swap routing off the COM
     * callback thread: avoids miniaudio's in-callback IAudioClient leak, multi-role stutter,
     * UnregisterEndpointNotificationCallback races, and pre-pause acoustic leakage. */
    dev_cfg.wasapi.noAutoStreamRouting = MA_TRUE;
#endif
    dev_cfg.dataCallback = map_device_data_callback;
    dev_cfg.notificationCallback = map_device_notification_callback;
    dev_cfg.pUserData = ctx;

    ma_device_id custom_id;
    dev_cfg.playback.pDeviceID = map_resolve_custom_device_id(
        &ctx->context, ma_device_type_playback, playback_device_id, &custom_id);

    res = ma_device_init(&ctx->context, &dev_cfg, &ctx->device);
    if (res != MA_SUCCESS && dev_cfg.playback.pDeviceID != NULL)
    {
        MAP_LOG_WARN("[C_BRIDGE:CREATE] ma_device_init failed for specific device (%d), retrying with system default...", (int)res);
        dev_cfg.playback.pDeviceID = NULL;
        res = ma_device_init(&ctx->context, &dev_cfg, &ctx->device);
    }
    if (res != MA_SUCCESS)
    {
        MAP_LOG_ERROR("[C_BRIDGE:CREATE:FAIL] ma_device_init failed with code %d", (int)res);
        ma_context_uninit(&ctx->context);
        free(ctx);
        if (out_result)
            *out_result = -4; /* ENGINE_INIT */
        return NULL;
    }
    MAP_LOG_INFO("[C_BRIDGE:CREATE:DONE] ma_device_init succeeded (backend=%d, name='%s', sr=%u->%u, period=%u, periods=%u)",
                 (int)ctx->context.backend,
                 ctx->device.playback.name,
                 (unsigned int)ctx->device.sampleRate,
                 (unsigned int)ctx->device.playback.internalSampleRate,
                 (unsigned int)ctx->device.playback.internalPeriodSizeInFrames,
                 (unsigned int)ctx->device.playback.internalPeriods);
    ctx->is_device_init = MA_TRUE;
    ctx->sample_rate = ctx->device.sampleRate;
    ctx->channels = ctx->device.playback.channels;

    if (out_result)
        *out_result = 0;
    return ctx;
}

int32_t map_device_is_started(const map_device_context_t *ctx)
{
    if (ctx == NULL || !ctx->is_device_init)
    {
        return 0;
    }
    return ma_device_is_started(&ctx->device) ? 1 : 0;
}

#if defined(_WIN32) && (defined(MA_WIN32_DESKTOP) || defined(MA_WIN32_GDK))
typedef struct map_win_notification_client
{
    ma_IMMNotificationClientVtbl *lpVtbl;
    volatile LONG ref_count;
    volatile LONG active;
    map_os_device_change_cb callback;
    void *user_data;
} map_win_notification_client_t;

static HRESULT STDMETHODCALLTYPE map_win_notif_query_interface(
    ma_IMMNotificationClient *pThis,
    const IID *const riid,
    void **ppObject)
{
    if (ppObject == NULL)
    {
        return E_POINTER;
    }
    if (!ma_is_guid_equal(riid, &MA_IID_IUnknown) &&
        !ma_is_guid_equal(riid, &MA_IID_IMMNotificationClient))
    {
        *ppObject = NULL;
        return E_NOINTERFACE;
    }
    *ppObject = pThis;
    ((ma_IMMNotificationClientVtbl *)pThis->lpVtbl)->AddRef(pThis);
    return S_OK;
}

static ULONG STDMETHODCALLTYPE map_win_notif_add_ref(ma_IMMNotificationClient *pThis)
{
    map_win_notification_client_t *self = (map_win_notification_client_t *)pThis;
    return (ULONG)InterlockedIncrement(&self->ref_count);
}

static ULONG STDMETHODCALLTYPE map_win_notif_release(ma_IMMNotificationClient *pThis)
{
    map_win_notification_client_t *self = (map_win_notification_client_t *)pThis;
    LONG remaining = InterlockedDecrement(&self->ref_count);
    if (remaining == 0)
    {
        free(self);
        return 0;
    }
    return (ULONG)remaining;
}

static HRESULT STDMETHODCALLTYPE map_win_notif_on_device_state_changed(
    ma_IMMNotificationClient *pThis,
    const WCHAR *pDeviceID,
    DWORD dwNewState)
{
    (void)pDeviceID;
    map_win_notification_client_t *self = (map_win_notification_client_t *)pThis;
    if (InterlockedCompareExchange(&self->active, 0, 0) != 0 && self->callback != NULL)
    {
        MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Windows audio device state changed (state=%u)",
                     (unsigned int)dwNewState);
        self->callback(self->user_data, MAP_OS_DEVICE_EVENT_TOPOLOGY_CHANGED);
    }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE map_win_notif_on_device_added(
    ma_IMMNotificationClient *pThis,
    const WCHAR *pDeviceID)
{
    (void)pDeviceID;
    map_win_notification_client_t *self = (map_win_notification_client_t *)pThis;
    if (InterlockedCompareExchange(&self->active, 0, 0) != 0 && self->callback != NULL)
    {
        MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Windows audio device added");
        self->callback(self->user_data, MAP_OS_DEVICE_EVENT_TOPOLOGY_CHANGED);
    }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE map_win_notif_on_device_removed(
    ma_IMMNotificationClient *pThis,
    const WCHAR *pDeviceID)
{
    (void)pDeviceID;
    map_win_notification_client_t *self = (map_win_notification_client_t *)pThis;
    if (InterlockedCompareExchange(&self->active, 0, 0) != 0 && self->callback != NULL)
    {
        MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Windows audio device removed");
        self->callback(self->user_data, MAP_OS_DEVICE_EVENT_TOPOLOGY_CHANGED);
    }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE map_win_notif_on_default_device_changed(
    ma_IMMNotificationClient *pThis,
    ma_EDataFlow dataFlow,
    ma_ERole role,
    const WCHAR *pDefaultDeviceID)
{
    (void)pDefaultDeviceID;
    if (role != ma_eConsole && role != ma_eMultimedia)
    {
        return S_OK;
    }
    map_win_notification_client_t *self = (map_win_notification_client_t *)pThis;
    if (InterlockedCompareExchange(&self->active, 0, 0) != 0 && self->callback != NULL)
    {
        MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Windows default device changed (flow=%d, role=%d)",
                     (int)dataFlow, (int)role);
        self->callback(self->user_data, MAP_OS_DEVICE_EVENT_DEFAULT_CHANGED);
    }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE map_win_notif_on_property_value_changed(
    ma_IMMNotificationClient *pThis,
    const WCHAR *pDeviceID,
    const PROPERTYKEY key)
{
    (void)pThis;
    (void)pDeviceID;
    (void)key;
    return S_OK;
}

static ma_IMMNotificationClientVtbl g_map_win_notif_vtbl = {
    map_win_notif_query_interface,
    map_win_notif_add_ref,
    map_win_notif_release,
    map_win_notif_on_device_state_changed,
    map_win_notif_on_device_added,
    map_win_notif_on_device_removed,
    map_win_notif_on_default_device_changed,
    map_win_notif_on_property_value_changed
};

struct map_os_device_watcher
{
    ma_IMMDeviceEnumerator *enumerator;
    map_win_notification_client_t *client;
    int need_co_uninit;
};

map_os_device_watcher_t *map_os_device_watcher_create(
    map_os_device_change_cb callback,
    void *user_data)
{
    if (callback == NULL)
    {
        return NULL;
    }

    HRESULT co_hr = CoInitializeEx(NULL, MA_COINIT_VALUE);
    int need_co_uninit = (co_hr == S_OK || co_hr == S_FALSE) ? 1 : 0;
    if (FAILED(co_hr) && co_hr != RPC_E_CHANGED_MODE)
    {
        MAP_LOG_WARN("[C_BRIDGE:OS_WATCHER] CoInitializeEx failed (hr=0x%08lx)", (unsigned long)co_hr);
        return NULL;
    }

    map_os_device_watcher_t *w = (map_os_device_watcher_t *)calloc(1, sizeof(map_os_device_watcher_t));
    if (w == NULL)
    {
        if (need_co_uninit)
        {
            CoUninitialize();
        }
        return NULL;
    }
    w->need_co_uninit = need_co_uninit;

    HRESULT hr = CoCreateInstance(
        &MA_CLSID_MMDeviceEnumerator,
        NULL,
        CLSCTX_ALL,
        &MA_IID_IMMDeviceEnumerator,
        (void **)&w->enumerator);
    if (FAILED(hr) || w->enumerator == NULL)
    {
        MAP_LOG_WARN("[C_BRIDGE:OS_WATCHER] CoCreateInstance(MMDeviceEnumerator) failed (hr=0x%08lx)",
                     (unsigned long)hr);
        free(w);
        if (need_co_uninit)
        {
            CoUninitialize();
        }
        return NULL;
    }

    map_win_notification_client_t *client =
        (map_win_notification_client_t *)calloc(1, sizeof(map_win_notification_client_t));
    if (client == NULL)
    {
        ma_IMMDeviceEnumerator_Release(w->enumerator);
        free(w);
        if (need_co_uninit)
        {
            CoUninitialize();
        }
        return NULL;
    }
    client->lpVtbl = &g_map_win_notif_vtbl;
    client->ref_count = 1;
    client->active = 1;
    client->callback = callback;
    client->user_data = user_data;

    hr = ma_IMMDeviceEnumerator_RegisterEndpointNotificationCallback(
        w->enumerator, (ma_IMMNotificationClient *)client);
    if (FAILED(hr))
    {
        MAP_LOG_WARN("[C_BRIDGE:OS_WATCHER] RegisterEndpointNotificationCallback failed (hr=0x%08lx)",
                     (unsigned long)hr);
        map_win_notif_release((ma_IMMNotificationClient *)client);
        ma_IMMDeviceEnumerator_Release(w->enumerator);
        free(w);
        if (need_co_uninit)
        {
            CoUninitialize();
        }
        return NULL;
    }

    w->client = client;
    MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Registered Windows IMMNotificationClient watcher");
    return w;
}

void map_os_device_watcher_destroy(map_os_device_watcher_t *watcher)
{
    if (watcher == NULL)
    {
        return;
    }
    int need_co_uninit = watcher->need_co_uninit;
    if (watcher->client != NULL)
    {
        InterlockedExchange(&watcher->client->active, 0);
    }
    if (watcher->enumerator != NULL && watcher->client != NULL)
    {
        ma_IMMDeviceEnumerator_UnregisterEndpointNotificationCallback(
            watcher->enumerator, (ma_IMMNotificationClient *)watcher->client);
    }
    if (watcher->enumerator != NULL)
    {
        ma_IMMDeviceEnumerator_Release(watcher->enumerator);
        watcher->enumerator = NULL;
    }
    if (watcher->client != NULL)
    {
        map_win_notif_release((ma_IMMNotificationClient *)watcher->client);
        watcher->client = NULL;
    }
    free(watcher);
    if (need_co_uninit)
    {
        CoUninitialize();
    }
    MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Unregistered Windows IMMNotificationClient watcher");
}
#elif defined(MA_APPLE_DESKTOP)
struct map_os_device_watcher
{
    map_os_device_change_cb callback;
    void *user_data;
    volatile int32_t active;
    int registered_default_out;
    int registered_default_in;
    int registered_devices;
};

static OSStatus map_macos_audio_property_listener(
    AudioObjectID objectID,
    UInt32 addressCount,
    const AudioObjectPropertyAddress *pAddresses,
    void *pUserData)
{
    (void)objectID;
    map_os_device_watcher_t *w = (map_os_device_watcher_t *)pUserData;
    if (w == NULL || __atomic_load_n(&w->active, __ATOMIC_ACQUIRE) == 0 || w->callback == NULL)
    {
        return noErr;
    }

    int32_t kind = 0;
    for (UInt32 i = 0; i < addressCount; ++i)
    {
        if (pAddresses[i].mSelector == kAudioHardwarePropertyDefaultOutputDevice ||
            pAddresses[i].mSelector == kAudioHardwarePropertyDefaultInputDevice)
        {
            kind = MAP_OS_DEVICE_EVENT_DEFAULT_CHANGED;
            break;
        }
        if (pAddresses[i].mSelector == kAudioHardwarePropertyDevices)
        {
            kind = MAP_OS_DEVICE_EVENT_TOPOLOGY_CHANGED;
        }
    }
    if (kind != 0)
    {
        MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] macOS CoreAudio property changed (kind=%d)", (int)kind);
        w->callback(w->user_data, kind);
    }
    return noErr;
}

map_os_device_watcher_t *map_os_device_watcher_create(
    map_os_device_change_cb callback,
    void *user_data)
{
    if (callback == NULL)
    {
        return NULL;
    }
    map_os_device_watcher_t *w = (map_os_device_watcher_t *)calloc(1, sizeof(map_os_device_watcher_t));
    if (w == NULL)
    {
        return NULL;
    }
    w->callback = callback;
    w->user_data = user_data;
    __atomic_store_n(&w->active, 1, __ATOMIC_RELEASE);

    AudioObjectPropertyAddress addr;
    addr.mScope = kAudioObjectPropertyScopeGlobal;
    addr.mElement = AUDIO_OBJECT_PROPERTY_ELEMENT;

    addr.mSelector = kAudioHardwarePropertyDefaultOutputDevice;
    if (AudioObjectAddPropertyListener(kAudioObjectSystemObject, &addr, map_macos_audio_property_listener, w) == noErr)
    {
        w->registered_default_out = 1;
    }
    addr.mSelector = kAudioHardwarePropertyDefaultInputDevice;
    if (AudioObjectAddPropertyListener(kAudioObjectSystemObject, &addr, map_macos_audio_property_listener, w) == noErr)
    {
        w->registered_default_in = 1;
    }
    addr.mSelector = kAudioHardwarePropertyDevices;
    if (AudioObjectAddPropertyListener(kAudioObjectSystemObject, &addr, map_macos_audio_property_listener, w) == noErr)
    {
        w->registered_devices = 1;
    }

    if (!w->registered_default_out && !w->registered_default_in && !w->registered_devices)
    {
        MAP_LOG_WARN("[C_BRIDGE:OS_WATCHER] Failed to register any macOS CoreAudio property listener");
        free(w);
        return NULL;
    }
    MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Registered macOS CoreAudio device watcher");
    return w;
}

void map_os_device_watcher_destroy(map_os_device_watcher_t *watcher)
{
    if (watcher == NULL)
    {
        return;
    }
    __atomic_store_n(&watcher->active, 0, __ATOMIC_RELEASE);

    AudioObjectPropertyAddress addr;
    addr.mScope = kAudioObjectPropertyScopeGlobal;
    addr.mElement = AUDIO_OBJECT_PROPERTY_ELEMENT;

    if (watcher->registered_default_out)
    {
        addr.mSelector = kAudioHardwarePropertyDefaultOutputDevice;
        AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &addr, map_macos_audio_property_listener, watcher);
    }
    if (watcher->registered_default_in)
    {
        addr.mSelector = kAudioHardwarePropertyDefaultInputDevice;
        AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &addr, map_macos_audio_property_listener, watcher);
    }
    if (watcher->registered_devices)
    {
        addr.mSelector = kAudioHardwarePropertyDevices;
        AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &addr, map_macos_audio_property_listener, watcher);
    }
    free(watcher);
    MAP_LOG_INFO("[C_BRIDGE:OS_WATCHER] Unregistered macOS CoreAudio device watcher");
}
#else
map_os_device_watcher_t *map_os_device_watcher_create(
    map_os_device_change_cb callback,
    void *user_data)
{
    (void)callback;
    (void)user_data;
    return NULL;
}

void map_os_device_watcher_destroy(map_os_device_watcher_t *watcher)
{
    (void)watcher;
}
#endif

uint32_t map_device_get_callback_period_hint_frames(const map_device_context_t *ctx)
{
    if (ctx == NULL || !ctx->is_device_init)
    {
        return 0;
    }
    uint32_t internal_period = 0;
    uint32_t internal_periods = 0;
    uint32_t internal_sr = 0;
    if (ctx->device.type == ma_device_type_capture)
    {
        internal_period = (uint32_t)ctx->device.capture.internalPeriodSizeInFrames;
        internal_periods = (uint32_t)ctx->device.capture.internalPeriods;
        internal_sr = (uint32_t)ctx->device.capture.internalSampleRate;
    }
    else
    {
        internal_period = (uint32_t)ctx->device.playback.internalPeriodSizeInFrames;
        internal_periods = (uint32_t)ctx->device.playback.internalPeriods;
        internal_sr = (uint32_t)ctx->device.playback.internalSampleRate;
    }
    uint32_t client_sr = (uint32_t)ctx->device.sampleRate;
    if (internal_period == 0)
    {
        return 0;
    }
    uint64_t scaled = (uint64_t)internal_period;
    if (internal_sr > 0 && client_sr > 0 && internal_sr != client_sr)
    {
        scaled = ((uint64_t)internal_period * (uint64_t)client_sr + (uint64_t)(internal_sr - 1)) /
                 (uint64_t)internal_sr;
    }
    if (internal_periods <= 1 && scaled > 1)
    {
        scaled = (scaled + 1) / 2;
    }
    if (client_sr > 0)
    {
        uint64_t max_hint = (uint64_t)(client_sr / 4);
        if (max_hint > 0 && scaled > max_hint)
        {
            scaled = max_hint;
        }
    }
    return (uint32_t)scaled;
}

int32_t map_device_start(map_device_context_t *ctx)
{
    if (ctx == NULL || !ctx->is_device_init)
        return -2;
    MAP_LOG_INFO("[C_BRIDGE:START] Calling ma_device_start(ctx=%p)...", (void *)ctx);
    int32_t res = (int32_t)ma_device_start(&ctx->device);
    MAP_LOG_INFO("[C_BRIDGE:START] ma_device_start returned %d", res);
    return res;
}

int32_t map_device_stop(map_device_context_t *ctx)
{
    if (ctx == NULL || !ctx->is_device_init)
        return -2;
    MAP_LOG_INFO("[C_BRIDGE:STOP] Calling ma_device_stop(ctx=%p)...", (void *)ctx);
    int32_t res = (int32_t)ma_device_stop(&ctx->device);
    MAP_LOG_INFO("[C_BRIDGE:STOP] ma_device_stop returned %d", res);
    return res;
}

int32_t map_device_destroy(map_device_context_t *ctx)
{
    if (ctx == NULL)
        return 0;
    MAP_LOG_INFO("[C_BRIDGE:DESTROY:START] map_device_destroy starting (ctx=%p, is_init=%d, has_ctx=%d)...",
                 (void *)ctx, (int)ctx->is_device_init, (int)ctx->has_context);
    if (ctx->is_device_init)
    {
        /* 1. Stop device if active so the backend worker thread transitions cleanly */
        if (ma_device_is_started(&ctx->device))
        {
            MAP_LOG_INFO("[C_BRIDGE:DESTROY] Stopping device prior to uninit...");
            ma_device_stop(&ctx->device);
        }
        /* 2. Defensively wake up synchronous audio main loop (essential for PulseAudio pa_mainloop_wakeup) */
        if (ctx->device.pContext != NULL && ctx->device.pContext->callbacks.onDeviceDataLoopWakeup != NULL)
        {
            MAP_LOG_INFO("[C_BRIDGE:DESTROY] Waking up backend data loop...");
            ctx->device.pContext->callbacks.onDeviceDataLoopWakeup(&ctx->device);
        }
        MAP_LOG_INFO("[C_BRIDGE:DESTROY] Calling ma_device_uninit(&ctx->device)...");
        ma_device_uninit(&ctx->device);
        MAP_LOG_INFO("[C_BRIDGE:DESTROY] ma_device_uninit completed successfully");
        ctx->is_device_init = MA_FALSE;
    }
    if (ctx->has_context)
    {
        MAP_LOG_INFO("[C_BRIDGE:DESTROY] Calling ma_context_uninit(&ctx->context)...");
        ma_context_uninit(&ctx->context);
        MAP_LOG_INFO("[C_BRIDGE:DESTROY] ma_context_uninit completed successfully");
        ctx->has_context = MA_FALSE;
    }
    free(ctx);
    MAP_LOG_INFO("[C_BRIDGE:DESTROY:DONE] map_device_destroy completed successfully");
    return 0;
}

int32_t map_device_enumerate_devices(map_device_info_t **out_devices, uint32_t *out_count)
{
    if (out_devices == NULL || out_count == NULL)
        return -2;
    *out_devices = NULL;
    *out_count = 0;

    ma_context context;
    ma_result res = ma_context_init(NULL, 0, NULL, &context);
    if (res != MA_SUCCESS)
    {
        return -4;
    }

    ma_device_info *pPlaybackInfos = NULL;
    ma_uint32 playbackCount = 0;
    res = ma_context_get_devices(&context, &pPlaybackInfos, &playbackCount, NULL, NULL);
    if (res != MA_SUCCESS)
    {
        ma_context_uninit(&context);
        return -4;
    }

    int32_t conv_err = 0;
    map_device_info_t *devices = map_convert_ma_device_list(pPlaybackInfos, playbackCount, &conv_err);
    ma_context_uninit(&context);
    if (conv_err != 0)
    {
        return conv_err;
    }

    *out_devices = devices;
    *out_count = devices != NULL ? (uint32_t)playbackCount : 0;
    return 0;
}

int32_t map_device_enumerate_capture_devices(map_device_info_t **out_devices, uint32_t *out_count)
{
    if (out_devices == NULL || out_count == NULL)
        return -2;
    *out_devices = NULL;
    *out_count = 0;

    ma_context context;
    ma_result res = ma_context_init(NULL, 0, NULL, &context);
    if (res != MA_SUCCESS)
    {
        return -4;
    }

    ma_device_info *pCaptureInfos = NULL;
    ma_uint32 captureCount = 0;
    res = ma_context_get_devices(&context, NULL, NULL, &pCaptureInfos, &captureCount);
    if (res != MA_SUCCESS)
    {
        ma_context_uninit(&context);
        return -4;
    }

    int32_t conv_err = 0;
    map_device_info_t *devices = map_convert_ma_device_list(pCaptureInfos, captureCount, &conv_err);
    ma_context_uninit(&context);
    if (conv_err != 0)
    {
        return conv_err;
    }

    *out_devices = devices;
    *out_count = devices != NULL ? (uint32_t)captureCount : 0;
    return 0;
}

map_device_context_t *map_capture_device_create(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t period_size_in_frames,
    const char *capture_device_id,
    void *rust_user_data,
    int32_t *out_result)
{
    map_device_context_t *ctx = (map_device_context_t *)calloc(1, sizeof(map_device_context_t));
    if (ctx == NULL)
    {
        if (out_result)
            *out_result = -3; /* OUT_OF_MEMORY */
        return NULL;
    }

    ctx->rust_user_data = rust_user_data;
    ctx->sample_rate = sample_rate ? sample_rate : 44100;
    ctx->channels = channels ? channels : 1;

    MAP_LOG_INFO("[C_BRIDGE:CAPTURE_CREATE:START] map_capture_device_create starting for device '%s' (sr=%u, ch=%u, period=%u)...",
                 capture_device_id ? capture_device_id : "auto", ctx->sample_rate, ctx->channels, period_size_in_frames);

    ma_context_config ctx_cfg = ma_context_config_init();
    ma_result res = ma_context_init(NULL, 0, &ctx_cfg, &ctx->context);
    if (res != MA_SUCCESS)
    {
        free(ctx);
        if (out_result)
            *out_result = -4; /* ENGINE_INIT */
        return NULL;
    }
    ctx->has_context = MA_TRUE;

#if defined(__ANDROID__)
    map_android_install_aaudio_hook(&ctx->context);
#endif

    ma_device_config dev_cfg = ma_device_config_init(ma_device_type_capture);
    dev_cfg.capture.format = ma_format_f32;
    dev_cfg.capture.channels = ctx->channels;
    dev_cfg.sampleRate = ctx->sample_rate;
    uint32_t effective_period = period_size_in_frames;
    /* Let PulseAudio/PipeWire use miniaudio's 25 ms glitch-avoidance default instead of < 20 ms fragments. */
    if (ctx->context.backend == ma_backend_pulseaudio &&
        effective_period > 0 &&
        effective_period < (ctx->sample_rate / 50))
    {
        effective_period = 0;
    }
    dev_cfg.periodSizeInFrames = effective_period;
#if defined(_WIN32)
    /* Let HardwareDeviceSupervisor + map_os_device_watcher own hot-swap routing off the COM
     * callback thread: avoids miniaudio's in-callback IAudioClient leak, multi-role stutter,
     * UnregisterEndpointNotificationCallback races, and pre-pause acoustic leakage. */
    dev_cfg.wasapi.noAutoStreamRouting = MA_TRUE;
#endif
    dev_cfg.dataCallback = map_capture_data_callback;
    dev_cfg.notificationCallback = map_device_notification_callback;
    dev_cfg.pUserData = ctx;

    ma_device_id custom_id;
    dev_cfg.capture.pDeviceID = map_resolve_custom_device_id(
        &ctx->context, ma_device_type_capture, capture_device_id, &custom_id);

    res = ma_device_init(&ctx->context, &dev_cfg, &ctx->device);
    if (res != MA_SUCCESS && dev_cfg.capture.pDeviceID != NULL)
    {
        MAP_LOG_WARN("[C_BRIDGE:CAPTURE_CREATE] ma_device_init failed for specific device (%d), retrying with system default...", (int)res);
        dev_cfg.capture.pDeviceID = NULL;
        res = ma_device_init(&ctx->context, &dev_cfg, &ctx->device);
    }
    if (res != MA_SUCCESS)
    {
        MAP_LOG_ERROR("[C_BRIDGE:CAPTURE_CREATE:FAIL] ma_device_init failed with code %d", (int)res);
        ma_context_uninit(&ctx->context);
        free(ctx);
        if (out_result)
            *out_result = -4; /* ENGINE_INIT */
        return NULL;
    }
    MAP_LOG_INFO("[C_BRIDGE:CAPTURE_CREATE:DONE] ma_device_init succeeded (backend=%d, name='%s', sr=%u->%u, ch=%u->%u, period=%u, periods=%u)",
                 (int)ctx->context.backend,
                 ctx->device.capture.name,
                 (unsigned int)ctx->device.sampleRate,
                 (unsigned int)ctx->device.capture.internalSampleRate,
                 (unsigned int)ctx->device.capture.channels,
                 (unsigned int)ctx->device.capture.internalChannels,
                 (unsigned int)ctx->device.capture.internalPeriodSizeInFrames,
                 (unsigned int)ctx->device.capture.internalPeriods);
    ctx->is_device_init = MA_TRUE;
    ctx->sample_rate = ctx->device.sampleRate;
    ctx->channels = ctx->device.capture.channels;

    if (out_result)
        *out_result = 0;
    return ctx;
}

void map_device_free_devices(map_device_info_t *devices)
{
    if (devices != NULL)
    {
        free(devices);
    }
}

int32_t map_device_enumerate_all(map_all_devices_t *out_all)
{
    if (out_all == NULL)
        return -2;
    memset(out_all, 0, sizeof(map_all_devices_t));

    ma_context context;
    ma_result res = ma_context_init(NULL, 0, NULL, &context);
    if (res != MA_SUCCESS)
    {
        return -4;
    }

    ma_device_info *pPlaybackInfos = NULL;
    ma_uint32 playbackCount = 0;
    ma_device_info *pCaptureInfos = NULL;
    ma_uint32 captureCount = 0;

    res = ma_context_get_devices(&context, &pPlaybackInfos, &playbackCount, &pCaptureInfos, &captureCount);
    if (res != MA_SUCCESS)
    {
        ma_context_uninit(&context);
        return -4;
    }

    int32_t conv_err = 0;
    map_device_info_t *p_devs = map_convert_ma_device_list(pPlaybackInfos, playbackCount, &conv_err);
    if (conv_err != 0)
    {
        ma_context_uninit(&context);
        return conv_err;
    }

    map_device_info_t *c_devs = map_convert_ma_device_list(pCaptureInfos, captureCount, &conv_err);
    ma_context_uninit(&context);
    if (conv_err != 0)
    {
        if (p_devs != NULL)
        {
            free(p_devs);
        }
        return conv_err;
    }

    if (p_devs != NULL)
    {
        out_all->playback_devices = p_devs;
        out_all->playback_count = playbackCount;
    }
    if (c_devs != NULL)
    {
        out_all->capture_devices = c_devs;
        out_all->capture_count = captureCount;
    }
    return 0;
}

void map_device_free_all(map_all_devices_t *all)
{
    if (all != NULL)
    {
        if (all->playback_devices != NULL)
        {
            free(all->playback_devices);
            all->playback_devices = NULL;
            all->playback_count = 0;
        }
        if (all->capture_devices != NULL)
        {
            free(all->capture_devices);
            all->capture_devices = NULL;
            all->capture_count = 0;
        }
    }
}
