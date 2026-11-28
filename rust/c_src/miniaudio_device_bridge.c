/**
 * @file miniaudio_device_bridge.c
 * @brief Thin C11 hardware audio device bridge for OS backend interactions via miniaudio.h.
 *
 * Utilizes 100% original, unmodified miniaudio.h configured strictly as
 * the low-level hardware abstraction layer (ma_device and ma_context).
 * On Android, queries AudioManager.getDevices() directly through C JNI so both
 * playback and capture hardware endpoints are enumerated accurately without
 * opening dummy AAudio streams.
 */

#if defined(__ANDROID__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif

#define MA_NO_DECODING
#define MA_NO_ENCODING
#define MA_NO_RESOURCE_MANAGER
#define MA_NO_NODE_GRAPH
#define MA_NO_ENGINE

#define MINIAUDIO_IMPLEMENTATION
#include "miniaudio.h"
#include "miniaudio_device_bridge.h"

#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(__ANDROID__)
#include <android/log.h>
#include <dlfcn.h>
#include <elf.h>
#include <jni.h>
#include <link.h>
#include <strings.h>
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
    fprintf(stderr, "[miniaudio_player][%s] ", level_tag);
    va_list ap;
    va_start(ap, fmt);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
    fputc('\n', stderr);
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
    ma_aaudio_result_t resultAA = g_orig_AAudioStream_waitForStateChange(stream, inputState, nextState, safeTimeout);
    if (resultAA != 0 /* AAUDIO_OK */)
    {
        /* In case of timeout or discrepancy on Android, query real state */
        if (nextState != NULL)
        {
            /* Return success if already in STARTING or STARTED state */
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

static ma_bool32 map_str_eq_icase(const char *a, const char *b)
{
    if (a == NULL || b == NULL)
    {
        return MA_FALSE;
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
            return MA_FALSE;
        }
    }
    return (*a == '\0' && *b == '\0') ? MA_TRUE : MA_FALSE;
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

/* ========================================================================= */
/* Android JNI Hardware Device Query & Reflection                            */
/* ========================================================================= */

#if defined(__ANDROID__)

static JavaVM *g_map_jvm = NULL;

JNIEXPORT jint JNI_OnLoad(JavaVM *vm, void *reserved)
{
    (void)reserved;
    __atomic_store_n(&g_map_jvm, vm, __ATOMIC_RELEASE);
    MAP_LOG_DEBUG("[JNI] JNI_OnLoad called, captured JavaVM: %p", (void *)vm);
    return JNI_VERSION_1_6;
}

typedef struct
{
    const char *target_symbol;
    int match_specific_libs;
    void *found_addr;
} map_symbol_search_t;

static int map_android_phdr_callback(struct dl_phdr_info *info, size_t size, void *data)
{
    (void)size;
    map_symbol_search_t *search = (map_symbol_search_t *)data;
    if (search == NULL || search->found_addr != NULL || info->dlpi_name == NULL)
    {
        return 0;
    }

    if (search->match_specific_libs)
    {
        if (strstr(info->dlpi_name, "libart.so") == NULL &&
            strstr(info->dlpi_name, "libnativehelper.so") == NULL &&
            strstr(info->dlpi_name, "libdvm.so") == NULL &&
            strstr(info->dlpi_name, "libandroid_runtime.so") == NULL)
        {
            return 0;
        }
    }

    ElfW(Addr) base = info->dlpi_addr;
    const ElfW(Phdr) *dynamic_phdr = NULL;
    for (ElfW(Half) i = 0; i < info->dlpi_phnum; i++)
    {
        if (info->dlpi_phdr[i].p_type == PT_DYNAMIC)
        {
            dynamic_phdr = &info->dlpi_phdr[i];
            break;
        }
    }
    if (dynamic_phdr == NULL)
    {
        return 0;
    }

    const ElfW(Dyn) *dyn = (const ElfW(Dyn) *)(uintptr_t)(base + dynamic_phdr->p_vaddr);
    const ElfW(Sym) *symtab = NULL;
    const char *strtab = NULL;
    size_t strsz = 0;
    const uint32_t *hash = NULL;
    const uint32_t *gnu_hash = NULL;

    for (const ElfW(Dyn) *d = dyn; d->d_tag != DT_NULL; d++)
    {
        if (d->d_tag == DT_STRSZ)
        {
            strsz = (size_t)d->d_un.d_val;
            continue;
        }
        ElfW(Addr) ptr = d->d_un.d_ptr;
        if (ptr < base)
        {
            ptr += base;
        }
        if (d->d_tag == DT_SYMTAB)
        {
            symtab = (const ElfW(Sym) *)(uintptr_t)ptr;
        }
        else if (d->d_tag == DT_STRTAB)
        {
            strtab = (const char *)(uintptr_t)ptr;
        }
        else if (d->d_tag == DT_HASH)
        {
            hash = (const uint32_t *)(uintptr_t)ptr;
        }
        else if (d->d_tag == DT_GNU_HASH)
        {
            gnu_hash = (const uint32_t *)(uintptr_t)ptr;
        }
    }

    if (symtab == NULL || strtab == NULL)
    {
        return 0;
    }

    size_t sym_count = 0;
    if (hash != NULL)
    {
        sym_count = hash[1];
    }
    else if (gnu_hash != NULL)
    {
        uint32_t nbuckets = gnu_hash[0];
        uint32_t symoffset = gnu_hash[1];
        uint32_t bloom_size = gnu_hash[2];
        const uint32_t *buckets =
            (const uint32_t *)(const void *)((const char *)&gnu_hash[4] + bloom_size * sizeof(ElfW(Addr)));
        const uint32_t *chains = &buckets[nbuckets];
        uint32_t max_chain = 0;
        for (uint32_t b = 0; b < nbuckets; b++)
        {
            if (buckets[b] > max_chain)
            {
                max_chain = buckets[b];
            }
        }
        if (max_chain >= symoffset)
        {
            while (!(chains[max_chain - symoffset] & 1))
            {
                max_chain++;
            }
            sym_count = max_chain + 1;
        }
    }

    for (size_t i = 0; i < sym_count; i++)
    {
        if (symtab[i].st_shndx == SHN_UNDEF || symtab[i].st_value == 0)
        {
            continue;
        }
        if (strsz > 0 && (size_t)symtab[i].st_name >= strsz)
        {
            continue;
        }
        const char *name = strtab + symtab[i].st_name;
        if (strcmp(name, search->target_symbol) == 0)
        {
            search->found_addr = (void *)(uintptr_t)(base + symtab[i].st_value);
            MAP_LOG_DEBUG("[JNI] Symbol %s found in %s at %p (base=%p)",
                          search->target_symbol, info->dlpi_name, search->found_addr, (void *)(uintptr_t)base);
            return 1;
        }
    }

    return 0;
}

static JavaVM *map_android_get_jvm(void)
{
    JavaVM *cached_jvm = __atomic_load_n(&g_map_jvm, __ATOMIC_ACQUIRE);
    if (cached_jvm != NULL)
    {
        return cached_jvm;
    }

    typedef jint (*map_get_created_java_vms_fn)(JavaVM **, jsize, jsize *);
    map_get_created_java_vms_fn pfn = NULL;
    void *sym_ptr = NULL;

    /* 1. Try RTLD_DEFAULT */
    sym_ptr = dlsym(RTLD_DEFAULT, "JNI_GetCreatedJavaVMs");
    if (sym_ptr != NULL)
    {
        MAP_LOG_DEBUG("[JNI] Resolved JNI_GetCreatedJavaVMs via RTLD_DEFAULT");
    }

    /* 2. Try libnativehelper.so (public NDK library on Android 12+ / API 31+) */
    if (sym_ptr == NULL)
    {
        void *nh_handle = dlopen("libnativehelper.so", RTLD_NOW);
        if (nh_handle != NULL)
        {
            sym_ptr = dlsym(nh_handle, "JNI_GetCreatedJavaVMs");
            if (sym_ptr != NULL)
            {
                MAP_LOG_DEBUG("[JNI] Resolved JNI_GetCreatedJavaVMs via libnativehelper.so");
            }
        }
        else
        {
            const char *err = dlerror();
            MAP_LOG_DEBUG("[JNI] dlopen(libnativehelper.so) failed: %s", err ? err : "unknown");
        }
    }

    /* 3. Try dlopen on libart.so */
    if (sym_ptr == NULL)
    {
        void *art_handle = dlopen("libart.so", RTLD_NOW);
        if (art_handle != NULL)
        {
            sym_ptr = dlsym(art_handle, "JNI_GetCreatedJavaVMs");
            if (sym_ptr != NULL)
            {
                MAP_LOG_DEBUG("[JNI] Resolved JNI_GetCreatedJavaVMs via libart.so");
            }
        }
        else
        {
            const char *err = dlerror();
            MAP_LOG_DEBUG("[JNI] dlopen(libart.so) failed: %s", err ? err : "unknown");
        }
    }

    /* 4. Try dlopen on libdvm.so (older Android Dalvik) */
    if (sym_ptr == NULL)
    {
        void *dvm_handle = dlopen("libdvm.so", RTLD_NOW);
        if (dvm_handle != NULL)
        {
            sym_ptr = dlsym(dvm_handle, "JNI_GetCreatedJavaVMs");
            if (sym_ptr != NULL)
            {
                MAP_LOG_DEBUG("[JNI] Resolved JNI_GetCreatedJavaVMs via libdvm.so");
            }
        }
    }

    /* 5. Try dl_iterate_phdr memory scanning on runtime libraries */
    if (sym_ptr == NULL)
    {
        map_symbol_search_t search;
        search.target_symbol = "JNI_GetCreatedJavaVMs";
        search.match_specific_libs = 1;
        search.found_addr = NULL;
        dl_iterate_phdr(map_android_phdr_callback, &search);
        if (search.found_addr != NULL)
        {
            sym_ptr = search.found_addr;
            MAP_LOG_DEBUG("[JNI] Resolved JNI_GetCreatedJavaVMs via dl_iterate_phdr (targeted)");
        }
    }

    /* 6. Try dl_iterate_phdr memory scanning on ALL loaded libraries */
    if (sym_ptr == NULL)
    {
        map_symbol_search_t search;
        search.target_symbol = "JNI_GetCreatedJavaVMs";
        search.match_specific_libs = 0;
        search.found_addr = NULL;
        dl_iterate_phdr(map_android_phdr_callback, &search);
        if (search.found_addr != NULL)
        {
            sym_ptr = search.found_addr;
            MAP_LOG_DEBUG("[JNI] Resolved JNI_GetCreatedJavaVMs via dl_iterate_phdr (global)");
        }
    }

    if (sym_ptr != NULL)
    {
        memcpy(&pfn, &sym_ptr, sizeof(pfn));
        JavaVM *vm = NULL;
        jsize count = 0;
        jint res = pfn(&vm, 1, &count);
        if (res == JNI_OK && count > 0 && vm != NULL)
        {
            __atomic_store_n(&g_map_jvm, vm, __ATOMIC_RELEASE);
            MAP_LOG_DEBUG("[JNI] Successfully obtained JavaVM: %p (count: %d)", (void *)vm, (int)count);
            return vm;
        }
        else
        {
            MAP_LOG_ERROR("[JNI] JNI_GetCreatedJavaVMs invocation failed: res=%d, count=%d, vm=%p",
                          (int)res, (int)count, (void *)vm);
        }
    }
    else
    {
        MAP_LOG_ERROR("[JNI] Could not locate JNI_GetCreatedJavaVMs through any resolution strategy");
    }

    return NULL;
}

static const char *map_android_device_type_name(int type, int is_input)
{
    switch (type)
    {
    case 1:  return "Earpiece";              /* TYPE_BUILTIN_EARPIECE */
    case 2:  return "Speaker";               /* TYPE_BUILTIN_SPEAKER */
    case 3:  return "Wired Headset";         /* TYPE_WIRED_HEADSET */
    case 4:  return "Wired Headphones";      /* TYPE_WIRED_HEADPHONES */
    case 5:  return "Line Analog";           /* TYPE_LINE_ANALOG */
    case 6:  return "Line Digital";          /* TYPE_LINE_DIGITAL */
    case 7:  return "Bluetooth Headset";     /* TYPE_BLUETOOTH_SCO */
    case 8:  return "Bluetooth Audio";       /* TYPE_BLUETOOTH_A2DP */
    case 9:  return "HDMI";                  /* TYPE_HDMI */
    case 10: return "HDMI ARC";              /* TYPE_HDMI_ARC */
    case 11: return "USB Audio Device";      /* TYPE_USB_DEVICE */
    case 12: return "USB Audio Accessory";   /* TYPE_USB_ACCESSORY */
    case 13: return "Dock Audio";            /* TYPE_DOCK */
    case 14: return "FM Radio";              /* TYPE_FM */
    case 15: return "Built-in Microphone";   /* TYPE_BUILTIN_MIC */
    case 16: return "FM Tuner";              /* TYPE_FM_TUNER */
    case 17: return "TV Tuner";              /* TYPE_TV_TUNER */
    case 18: return "Telephony";             /* TYPE_TELEPHONY */
    case 19: return "AUX Line";              /* TYPE_AUX_LINE */
    case 20: return "IP Audio";              /* TYPE_IP */
    case 21: return "Bus Audio";             /* TYPE_BUS */
    case 22: return "USB Headset";           /* TYPE_USB_HEADSET */
    case 23: return "Hearing Aid";           /* TYPE_HEARING_AID */
    case 24: return "Speaker (Safe)";        /* TYPE_BUILTIN_SPEAKER_SAFE */
    case 25: return "Remote Submix";         /* TYPE_REMOTE_SUBMIX */
    case 26: return "BLE Headset";           /* TYPE_BLE_HEADSET */
    case 27: return "BLE Speaker";           /* TYPE_BLE_SPEAKER */
    case 28: return "Echo Reference";        /* TYPE_ECHO_REFERENCE */
    case 29: return "HDMI eARC";             /* TYPE_HDMI_EARC */
    case 30: return "BLE Broadcast";         /* TYPE_BLE_BROADCAST */
    case 31: return "Dock Analog";           /* TYPE_DOCK_ANALOG */
    case 32: return "Multichannel Group";    /* TYPE_MULTICHANNEL_GROUP */
    case 33: return "BLE Hearing Aid";       /* TYPE_BLE_HEARING_AID */
    case 34: return "BLE Central";           /* TYPE_BLE_CENTRAL */
    case 35: return "BLE Central Broadcast"; /* TYPE_BLE_CENTRAL_BROADCAST */
    default: return is_input ? "Audio Input" : "Audio Output";
    }
}

static int map_android_device_default_score(
    int dev_type,
    jint dev_id,
    jint comm_device_id,
    jboolean is_wired_headset_on,
    jboolean is_bt_a2dp_on,
    int is_input)
{
    int score = 30;
    if (!is_input)
    {
        switch (dev_type)
        {
        case 8: /* TYPE_BLUETOOTH_A2DP */
            score = (is_bt_a2dp_on == JNI_TRUE) ? 95 : 85;
            break;
        case 3:  /* TYPE_WIRED_HEADSET */
        case 4:  /* TYPE_WIRED_HEADPHONES */
        case 22: /* TYPE_USB_HEADSET */
            score = (is_wired_headset_on == JNI_TRUE) ? 95 : 90;
            break;
        case 26: /* TYPE_BLE_HEADSET */
        case 27: /* TYPE_BLE_SPEAKER */
            score = 88;
            break;
        case 23: /* TYPE_HEARING_AID */
        case 33: /* TYPE_BLE_HEARING_AID */
            score = 82;
            break;
        case 11: /* TYPE_USB_DEVICE */
        case 9:  /* TYPE_HDMI */
        case 10: /* TYPE_HDMI_ARC */
        case 29: /* TYPE_HDMI_EARC */
        case 5:  /* TYPE_LINE_ANALOG */
        case 6:  /* TYPE_LINE_DIGITAL */
            score = 80;
            break;
        case 2: /* TYPE_BUILTIN_SPEAKER */
            score = 60;
            break;
        case 24: /* TYPE_BUILTIN_SPEAKER_SAFE */
            score = 50;
            break;
        case 1: /* TYPE_BUILTIN_EARPIECE */
            score = 20;
            break;
        case 18: /* TYPE_TELEPHONY */
        case 25: /* TYPE_REMOTE_SUBMIX */
            score = 5;
            break;
        default:
            score = 30;
            break;
        }
        if (comm_device_id >= 0 && dev_id == comm_device_id && dev_type != 1)
        {
            score += 5;
        }
    }
    else
    {
        switch (dev_type)
        {
        case 3:  /* TYPE_WIRED_HEADSET */
        case 22: /* TYPE_USB_HEADSET */
            score = 90;
            break;
        case 11: /* TYPE_USB_DEVICE */
            score = 85;
            break;
        case 7:  /* TYPE_BLUETOOTH_SCO */
        case 26: /* TYPE_BLE_HEADSET */
            score = (comm_device_id >= 0 && dev_id == comm_device_id) ? 92 : 80;
            break;
        case 5: /* TYPE_LINE_ANALOG */
        case 6: /* TYPE_LINE_DIGITAL */
            score = 75;
            break;
        case 15: /* TYPE_BUILTIN_MIC */
            score = 60;
            break;
        case 18: /* TYPE_TELEPHONY */
        case 16: /* TYPE_FM_TUNER */
        case 25: /* TYPE_REMOTE_SUBMIX */
        case 28: /* TYPE_ECHO_REFERENCE */
            score = 5;
            break;
        default:
            score = 30;
            break;
        }
    }
    return score;
}

static void map_android_read_jstring_trimmed(JNIEnv *env, jstring str, char *out_buf, size_t buf_size)
{
    if (out_buf == NULL || buf_size == 0)
    {
        return;
    }
    out_buf[0] = '\0';
    if (str == NULL)
    {
        return;
    }

    const char *utf = (*env)->GetStringUTFChars(env, str, NULL);
    if (utf != NULL)
    {
        const char *start = utf;
        while (*start == ' ' || *start == '\t' || *start == '\r' || *start == '\n')
        {
            start++;
        }
        size_t len = strlen(start);
        while (len > 0 && (start[len - 1] == ' ' || start[len - 1] == '\t' ||
                           start[len - 1] == '\r' || start[len - 1] == '\n'))
        {
            len--;
        }
        if (len >= buf_size)
        {
            len = buf_size - 1;
        }
        if (len > 0)
        {
            memcpy(out_buf, start, len);
            out_buf[len] = '\0';
        }
        (*env)->ReleaseStringUTFChars(env, str, utf);
    }
}

static int32_t map_android_parse_device_array(
    JNIEnv *env,
    jobject audioManager,
    jmethodID getDevicesMethod,
    jmethodID getIdMethod,
    jmethodID getTypeMethod,
    jmethodID getProductNameMethod,
    jmethodID getAddressMethod,
    jmethodID toStrMethod,
    jint flags,
    jint comm_device_id,
    jboolean is_wired_headset_on,
    jboolean is_bt_a2dp_on,
    map_device_info_t **out_devices,
    uint32_t *out_count)
{
    int is_input = (flags == 1) ? 1 : 0;
    *out_devices = NULL;
    *out_count = 0;

    jobjectArray deviceArray = (jobjectArray)(*env)->CallObjectMethod(env, audioManager, getDevicesMethod, flags);
    if ((*env)->ExceptionCheck(env) || deviceArray == NULL)
    {
        MAP_LOG_WARN("[JNI] AudioManager.getDevices(flags=%d) returned null or threw", (int)flags);
        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
        }
        return -4;
    }

    jsize raw_count = (*env)->GetArrayLength(env, deviceArray);
    MAP_LOG_DEBUG("[JNI] Raw %s devices reported by AudioManager: %d",
                  is_input ? "input" : "output", (int)raw_count);

    if (raw_count <= 0)
    {
        (*env)->DeleteLocalRef(env, deviceArray);
        return 0;
    }

    map_device_info_t *devices = (map_device_info_t *)calloc((size_t)raw_count, sizeof(map_device_info_t));
    if (devices == NULL)
    {
        (*env)->DeleteLocalRef(env, deviceArray);
        MAP_LOG_ERROR("[JNI] calloc failed for %d devices", (int)raw_count);
        return -3;
    }

    uint32_t valid_count = 0;
    uint32_t best_default_idx = 0;
    int best_default_score = -1;

    for (jsize i = 0; i < raw_count; ++i)
    {
        jobject devObj = (*env)->GetObjectArrayElement(env, deviceArray, i);
        if (devObj == NULL)
        {
            if ((*env)->ExceptionCheck(env))
            {
                (*env)->ExceptionClear(env);
            }
            continue;
        }

        jint dev_id = (*env)->CallIntMethod(env, devObj, getIdMethod);
        jint dev_type = (*env)->CallIntMethod(env, devObj, getTypeMethod);

        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
            (*env)->DeleteLocalRef(env, devObj);
            continue;
        }

        const char *typeFallback = map_android_device_type_name((int)dev_type, is_input);

        /* Extract trimmed product name */
        char prodNameBuf[160] = {0};
        jobject prodNameObj = (*env)->CallObjectMethod(env, devObj, getProductNameMethod);
        if (!(*env)->ExceptionCheck(env) && prodNameObj != NULL && toStrMethod != NULL)
        {
            jstring nameStr = (jstring)(*env)->CallObjectMethod(env, prodNameObj, toStrMethod);
            if (!(*env)->ExceptionCheck(env) && nameStr != NULL)
            {
                map_android_read_jstring_trimmed(env, nameStr, prodNameBuf, sizeof(prodNameBuf));
                (*env)->DeleteLocalRef(env, nameStr);
            }
        }
        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
        }
        if (prodNameObj != NULL)
        {
            (*env)->DeleteLocalRef(env, prodNameObj);
        }

        /* Extract address disambiguator for multiple built-in microphones (e.g., bottom vs back) */
        char addrBuf[48] = {0};
        int has_addr = 0;
        if ((int)dev_type == 15 && getAddressMethod != NULL)
        {
            jstring addrStr = (jstring)(*env)->CallObjectMethod(env, devObj, getAddressMethod);
            if (!(*env)->ExceptionCheck(env) && addrStr != NULL)
            {
                map_android_read_jstring_trimmed(env, addrStr, addrBuf, sizeof(addrBuf));
                (*env)->DeleteLocalRef(env, addrStr);
            }
            if ((*env)->ExceptionCheck(env))
            {
                (*env)->ExceptionClear(env);
            }
            if (addrBuf[0] != '\0' &&
                strcmp(addrBuf, "0") != 0 &&
                strchr(addrBuf, ':') == NULL &&
                !map_str_eq_icase(addrBuf, prodNameBuf))
            {
                has_addr = 1;
            }
        }

        /* Format human-readable device name */
        if (prodNameBuf[0] != '\0' && !map_str_eq_icase(prodNameBuf, "default"))
        {
            if (has_addr)
            {
                snprintf(devices[valid_count].name, sizeof(devices[valid_count].name),
                         "%s (%s - %s)", prodNameBuf, typeFallback, addrBuf);
            }
            else
            {
                snprintf(devices[valid_count].name, sizeof(devices[valid_count].name),
                         "%s (%s)", prodNameBuf, typeFallback);
            }
        }
        else
        {
            if (has_addr)
            {
                snprintf(devices[valid_count].name, sizeof(devices[valid_count].name),
                         "%s - %s", typeFallback, addrBuf);
            }
            else
            {
                snprintf(devices[valid_count].name, sizeof(devices[valid_count].name),
                         "%s", typeFallback);
            }
        }

        /* Device ID formatted as decimal integer string matching AAudioStreamBuilder_setDeviceId */
        snprintf(devices[valid_count].id, sizeof(devices[valid_count].id), "%d", (int)dev_id);
        snprintf(devices[valid_count].effective_id, sizeof(devices[valid_count].effective_id), "%d", (int)dev_id);
        devices[valid_count].is_default = 0;
        devices[valid_count].is_auto = 0;

        int score = map_android_device_default_score(
            (int)dev_type, dev_id, comm_device_id, is_wired_headset_on, is_bt_a2dp_on, is_input);
        if (score > best_default_score)
        {
            best_default_score = score;
            best_default_idx = valid_count;
        }

        valid_count++;
        (*env)->DeleteLocalRef(env, devObj);
    }

    if (valid_count > 0)
    {
        devices[best_default_idx].is_default = 1;
        for (uint32_t j = 0; j < valid_count; ++j)
        {
            MAP_LOG_DEBUG("[JNI] Discovered Audio %s [%u]: id='%s', name='%s', is_default=%d",
                          is_input ? "Input" : "Output",
                          j, devices[j].id, devices[j].name, devices[j].is_default);
        }
    }

    (*env)->DeleteLocalRef(env, deviceArray);
    *out_devices = devices;
    *out_count = valid_count;
    return 0;
}

static int32_t map_android_enumerate_devices_jni(
    int want_outputs,
    int want_inputs,
    map_device_info_t **out_playback,
    uint32_t *out_playback_count,
    map_device_info_t **out_capture,
    uint32_t *out_capture_count)
{
    if (want_outputs && (out_playback == NULL || out_playback_count == NULL))
    {
        return -2;
    }
    if (want_inputs && (out_capture == NULL || out_capture_count == NULL))
    {
        return -2;
    }
    if (want_outputs)
    {
        *out_playback = NULL;
        *out_playback_count = 0;
    }
    if (want_inputs)
    {
        *out_capture = NULL;
        *out_capture_count = 0;
    }

    JavaVM *jvm = map_android_get_jvm();
    if (jvm == NULL)
    {
        MAP_LOG_ERROR("[JNI] map_android_enumerate_devices_jni: Unable to obtain JavaVM instance");
        return -4;
    }

    JNIEnv *env = NULL;
    jint get_env_res = (*jvm)->GetEnv(jvm, (void **)&env, JNI_VERSION_1_6);
    ma_bool32 need_detach = MA_FALSE;

    if (get_env_res == JNI_EDETACHED)
    {
        JavaVMAttachArgs attach_args;
        attach_args.version = JNI_VERSION_1_6;
        attach_args.name = "miniaudio_enumerate_devices";
        attach_args.group = NULL;
        if ((*jvm)->AttachCurrentThread(jvm, &env, &attach_args) != JNI_OK || env == NULL)
        {
            MAP_LOG_ERROR("[JNI] Failed to attach current thread to JavaVM");
            return -4;
        }
        need_detach = MA_TRUE;
    }
    else if (get_env_res != JNI_OK || env == NULL)
    {
        MAP_LOG_ERROR("[JNI] GetEnv returned error code %d", (int)get_env_res);
        return -4;
    }

    int32_t status = -4;
    jclass actThreadCls = NULL;
    jobject context = NULL;
    jclass contextCls = NULL;
    jstring audioServiceStr = NULL;
    jobject audioManager = NULL;
    jclass audioManagerCls = NULL;
    jclass devInfoCls = NULL;
    jclass charSequenceCls = NULL;
    map_device_info_t *playback_devs = NULL;
    uint32_t playback_cnt = 0;
    map_device_info_t *capture_devs = NULL;
    uint32_t capture_cnt = 0;

    actThreadCls = (*env)->FindClass(env, "android/app/ActivityThread");
    if ((*env)->ExceptionCheck(env) || actThreadCls == NULL)
    {
        MAP_LOG_ERROR("[JNI] Could not find class android.app.ActivityThread");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    jmethodID curAppMethod = (*env)->GetStaticMethodID(
        env, actThreadCls, "currentApplication", "()Landroid/app/Application;");
    if (!(*env)->ExceptionCheck(env) && curAppMethod != NULL)
    {
        context = (*env)->CallStaticObjectMethod(env, actThreadCls, curAppMethod);
    }
    if ((*env)->ExceptionCheck(env))
    {
        (*env)->ExceptionClear(env);
    }

    /* Fallback: currentActivityThread().getApplication() */
    if (context == NULL)
    {
        jmethodID curActThreadMethod = (*env)->GetStaticMethodID(
            env, actThreadCls, "currentActivityThread", "()Landroid/app/ActivityThread;");
        if (!(*env)->ExceptionCheck(env) && curActThreadMethod != NULL)
        {
            jobject actThreadObj = (*env)->CallStaticObjectMethod(env, actThreadCls, curActThreadMethod);
            if (!(*env)->ExceptionCheck(env) && actThreadObj != NULL)
            {
                jmethodID getAppMethod = (*env)->GetMethodID(
                    env, actThreadCls, "getApplication", "()Landroid/app/Application;");
                if (!(*env)->ExceptionCheck(env) && getAppMethod != NULL)
                {
                    context = (*env)->CallObjectMethod(env, actThreadObj, getAppMethod);
                }
                (*env)->DeleteLocalRef(env, actThreadObj);
            }
        }
        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
        }
    }

    if (context == NULL)
    {
        MAP_LOG_ERROR("[JNI] Failed to obtain Application context from ActivityThread");
        goto cleanup;
    }

    contextCls = (*env)->FindClass(env, "android/content/Context");
    if ((*env)->ExceptionCheck(env) || contextCls == NULL)
    {
        MAP_LOG_ERROR("[JNI] Could not find class android.content.Context");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    jmethodID getSysServiceMethod = (*env)->GetMethodID(
        env, contextCls, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;");
    if ((*env)->ExceptionCheck(env) || getSysServiceMethod == NULL)
    {
        MAP_LOG_ERROR("[JNI] Could not find Context.getSystemService method");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    audioServiceStr = (*env)->NewStringUTF(env, "audio");
    if ((*env)->ExceptionCheck(env) || audioServiceStr == NULL)
    {
        MAP_LOG_ERROR("[JNI] NewStringUTF('audio') failed");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    audioManager = (*env)->CallObjectMethod(env, context, getSysServiceMethod, audioServiceStr);
    if ((*env)->ExceptionCheck(env) || audioManager == NULL)
    {
        MAP_LOG_ERROR("[JNI] getSystemService('audio') returned null");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    audioManagerCls = (*env)->FindClass(env, "android/media/AudioManager");
    if ((*env)->ExceptionCheck(env) || audioManagerCls == NULL)
    {
        MAP_LOG_ERROR("[JNI] Could not find class android.media.AudioManager");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    jmethodID getDevicesMethod = (*env)->GetMethodID(
        env, audioManagerCls, "getDevices", "(I)[Landroid/media/AudioDeviceInfo;");
    if ((*env)->ExceptionCheck(env) || getDevicesMethod == NULL)
    {
        MAP_LOG_ERROR("[JNI] AudioManager.getDevices(int) method not found (requires API 23+)");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    devInfoCls = (*env)->FindClass(env, "android/media/AudioDeviceInfo");
    if ((*env)->ExceptionCheck(env) || devInfoCls == NULL)
    {
        MAP_LOG_ERROR("[JNI] Could not find class android.media.AudioDeviceInfo");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    jmethodID getIdMethod = (*env)->GetMethodID(env, devInfoCls, "getId", "()I");
    jmethodID getTypeMethod = (*env)->GetMethodID(env, devInfoCls, "getType", "()I");
    jmethodID getProductNameMethod = (*env)->GetMethodID(env, devInfoCls, "getProductName", "()Ljava/lang/CharSequence;");
    if ((*env)->ExceptionCheck(env) || getIdMethod == NULL || getTypeMethod == NULL || getProductNameMethod == NULL)
    {
        MAP_LOG_ERROR("[JNI] AudioDeviceInfo methods not found");
        (*env)->ExceptionClear(env);
        goto cleanup;
    }

    int sdk_version = ma_android_sdk_version();
    jmethodID getAddressMethod = NULL;
    if (sdk_version >= 28)
    {
        getAddressMethod = (*env)->GetMethodID(env, devInfoCls, "getAddress", "()Ljava/lang/String;");
        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
            getAddressMethod = NULL;
        }
    }

    charSequenceCls = (*env)->FindClass(env, "java/lang/CharSequence");
    jmethodID toStrMethod = NULL;
    if (charSequenceCls != NULL)
    {
        toStrMethod = (*env)->GetMethodID(env, charSequenceCls, "toString", "()Ljava/lang/String;");
    }
    if ((*env)->ExceptionCheck(env))
    {
        (*env)->ExceptionClear(env);
        toStrMethod = NULL;
    }

    /* Query communication device on Android 12+ (API 31+) */
    jint comm_device_id = -1;
    if (sdk_version >= 31)
    {
        jmethodID getCommDevMethod = (*env)->GetMethodID(
            env, audioManagerCls, "getCommunicationDevice", "()Landroid/media/AudioDeviceInfo;");
        if (!(*env)->ExceptionCheck(env) && getCommDevMethod != NULL)
        {
            jobject commDev = (*env)->CallObjectMethod(env, audioManager, getCommDevMethod);
            if (!(*env)->ExceptionCheck(env) && commDev != NULL)
            {
                comm_device_id = (*env)->CallIntMethod(env, commDev, getIdMethod);
                if ((*env)->ExceptionCheck(env))
                {
                    (*env)->ExceptionClear(env);
                    comm_device_id = -1;
                }
                (*env)->DeleteLocalRef(env, commDev);
            }
        }
        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
        }
    }

    /* Query wired headset and bluetooth A2DP states */
    jboolean is_wired_headset_on = JNI_FALSE;
    jboolean is_bt_a2dp_on = JNI_FALSE;

    jmethodID isWiredHeadsetOnMethod = (*env)->GetMethodID(env, audioManagerCls, "isWiredHeadsetOn", "()Z");
    if (!(*env)->ExceptionCheck(env) && isWiredHeadsetOnMethod != NULL)
    {
        is_wired_headset_on = (*env)->CallBooleanMethod(env, audioManager, isWiredHeadsetOnMethod);
        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
            is_wired_headset_on = JNI_FALSE;
        }
    }
    else if ((*env)->ExceptionCheck(env))
    {
        (*env)->ExceptionClear(env);
    }

    jmethodID isBtA2dpOnMethod = (*env)->GetMethodID(env, audioManagerCls, "isBluetoothA2dpOn", "()Z");
    if (!(*env)->ExceptionCheck(env) && isBtA2dpOnMethod != NULL)
    {
        is_bt_a2dp_on = (*env)->CallBooleanMethod(env, audioManager, isBtA2dpOnMethod);
        if ((*env)->ExceptionCheck(env))
        {
            (*env)->ExceptionClear(env);
            is_bt_a2dp_on = JNI_FALSE;
        }
    }
    else if ((*env)->ExceptionCheck(env))
    {
        (*env)->ExceptionClear(env);
    }

    if (want_outputs)
    {
        /* 2 = AudioManager.GET_DEVICES_OUTPUTS */
        int32_t res_out = map_android_parse_device_array(
            env, audioManager, getDevicesMethod,
            getIdMethod, getTypeMethod, getProductNameMethod, getAddressMethod, toStrMethod,
            (jint)2, comm_device_id, is_wired_headset_on, is_bt_a2dp_on,
            &playback_devs, &playback_cnt);
        if (res_out != 0)
        {
            status = res_out;
            goto cleanup;
        }
    }

    if (want_inputs)
    {
        /* 1 = AudioManager.GET_DEVICES_INPUTS */
        int32_t res_in = map_android_parse_device_array(
            env, audioManager, getDevicesMethod,
            getIdMethod, getTypeMethod, getProductNameMethod, getAddressMethod, toStrMethod,
            (jint)1, comm_device_id, is_wired_headset_on, is_bt_a2dp_on,
            &capture_devs, &capture_cnt);
        if (res_in != 0)
        {
            status = res_in;
            goto cleanup;
        }
    }

    if (want_outputs)
    {
        *out_playback = playback_devs;
        *out_playback_count = playback_cnt;
        playback_devs = NULL;
    }
    if (want_inputs)
    {
        *out_capture = capture_devs;
        *out_capture_count = capture_cnt;
        capture_devs = NULL;
    }
    status = 0;

cleanup:
    if (playback_devs != NULL)
    {
        free(playback_devs);
    }
    if (capture_devs != NULL)
    {
        free(capture_devs);
    }
    if (charSequenceCls != NULL)
    {
        (*env)->DeleteLocalRef(env, charSequenceCls);
    }
    if (devInfoCls != NULL)
    {
        (*env)->DeleteLocalRef(env, devInfoCls);
    }
    if (audioManagerCls != NULL)
    {
        (*env)->DeleteLocalRef(env, audioManagerCls);
    }
    if (audioManager != NULL)
    {
        (*env)->DeleteLocalRef(env, audioManager);
    }
    if (audioServiceStr != NULL)
    {
        (*env)->DeleteLocalRef(env, audioServiceStr);
    }
    if (contextCls != NULL)
    {
        (*env)->DeleteLocalRef(env, contextCls);
    }
    if (context != NULL)
    {
        (*env)->DeleteLocalRef(env, context);
    }
    if (actThreadCls != NULL)
    {
        (*env)->DeleteLocalRef(env, actThreadCls);
    }

    if (need_detach)
    {
        (*jvm)->DetachCurrentThread(jvm);
    }

    return status;
}

#endif /* __ANDROID__ */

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
    MAP_LOG_INFO("[C_BRIDGE:CREATE:DONE] ma_device_init succeeded (backend=%d, name='%s')",
                 (int)ctx->context.backend, ctx->device.playback.name);
    ctx->is_device_init = MA_TRUE;
    ctx->sample_rate = ctx->device.sampleRate;
    ctx->channels = ctx->device.playback.channels;

    if (out_result)
        *out_result = 0;
    return ctx;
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

#if defined(__ANDROID__)
    int32_t jni_res = map_android_enumerate_devices_jni(1, 0, out_devices, out_count, NULL, NULL);
    if (jni_res == 0)
    {
        return 0;
    }
    MAP_LOG_WARN("[JNI] Output enumeration failed (%d), falling back to miniaudio context", jni_res);
#endif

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

#if defined(__ANDROID__)
    int32_t jni_res = map_android_enumerate_devices_jni(0, 1, NULL, NULL, out_devices, out_count);
    if (jni_res == 0)
    {
        return 0;
    }
    MAP_LOG_WARN("[JNI] Capture enumeration failed (%d), falling back to miniaudio context", jni_res);
#endif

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
    dev_cfg.periodSizeInFrames = period_size_in_frames;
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
    MAP_LOG_INFO("[C_BRIDGE:CAPTURE_CREATE:DONE] ma_device_init succeeded (backend=%d, name='%s')",
                 (int)ctx->context.backend, ctx->device.capture.name);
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

#if defined(__ANDROID__)
    int32_t jni_res = map_android_enumerate_devices_jni(
        1, 1,
        &out_all->playback_devices, &out_all->playback_count,
        &out_all->capture_devices, &out_all->capture_count);
    if (jni_res == 0)
    {
        return 0;
    }
    MAP_LOG_WARN("[JNI] Unified enumeration failed (%d), falling back to miniaudio context", jni_res);
#endif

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
