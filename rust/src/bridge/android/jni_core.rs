//! Shared Android JNI bootstrap, `JavaVM` discovery, `Context` lookup, and exception utilities.
//!
//! Because Flutter loads Native Assets via `dart:ffi` (`dlopen`) rather than
//! `System.loadLibrary`, ART does not invoke `JNI_OnLoad`. [`get_jvm`] discovers the
//! process-wide `JavaVM` dynamically via `JNI_GetCreatedJavaVMs` across `libnativehelper.so`,
//! `libart.so`, and `RTLD_DEFAULT`, while caching `JNI_OnLoad` if also triggered.

#![cfg(target_os = "android")]

use std::ffi::c_void;
use std::sync::OnceLock;

use jni::objects::{JObject, JString, JValue};
use jni::{jni_sig, jni_str, Env, JavaVM};

use crate::bridge::ffi::{
    MAP_ERROR_ACCESS_DENIED, MAP_ERROR_FILE_NOT_FOUND, MAP_ERROR_GENERIC, MAP_ERROR_INVALID_ARGS,
    MAP_ERROR_UNSUPPORTED,
};

static CACHED_JVM: OnceLock<JavaVM> = OnceLock::new();
static SDK_INT_CACHE: OnceLock<i32> = OnceLock::new();

type PfnGetCreatedJavaVms = unsafe extern "C" fn(
    vm_buf: *mut *mut jni::sys::JavaVM,
    buf_len: jni::sys::jsize,
    n_vms: *mut jni::sys::jsize,
) -> jni::sys::jint;

/// Optional `JNI_OnLoad` entrypoint called by ART if loaded via `System.loadLibrary`.
///
/// # Safety
///
/// `vm` must be a valid pointer provided by the Android JVM runtime.
#[no_mangle]
pub unsafe extern "system" fn JNI_OnLoad(
    vm: *mut jni::sys::JavaVM,
    _reserved: *mut c_void,
) -> jni::sys::jint {
    if !vm.is_null() {
        let jvm = unsafe { JavaVM::from_raw(vm) };
        let _ = CACHED_JVM.set(jvm);
    }
    jni::sys::JNI_VERSION_1_6
}

fn try_find_get_created_vms(lib_name: Option<&std::ffi::CStr>, flags: libc::c_int) -> Option<PfnGetCreatedJavaVms> {
    let sym = match lib_name {
        Some(name) => {
            let handle = unsafe { libc::dlopen(name.as_ptr(), flags) };
            if handle.is_null() {
                return None;
            }
            unsafe { libc::dlsym(handle, c"JNI_GetCreatedJavaVMs".as_ptr()) }
        }
        None => unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"JNI_GetCreatedJavaVMs".as_ptr()) },
    };
    if sym.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute::<*mut c_void, PfnGetCreatedJavaVms>(sym) })
    }
}

/// Discovers (and caches) the active Android process [`JavaVM`].
pub fn get_jvm() -> Result<&'static JavaVM, (i32, String)> {
    if let Some(vm) = CACHED_JVM.get() {
        return Ok(vm);
    }

    let fn_opt = try_find_get_created_vms(Some(c"libnativehelper.so"), libc::RTLD_NOW | libc::RTLD_NOLOAD)
        .or_else(|| try_find_get_created_vms(Some(c"libart.so"), libc::RTLD_NOW | libc::RTLD_NOLOAD))
        .or_else(|| try_find_get_created_vms(None, 0))
        .or_else(|| try_find_get_created_vms(Some(c"libnativehelper.so"), libc::RTLD_NOW))
        .or_else(|| try_find_get_created_vms(Some(c"libart.so"), libc::RTLD_NOW));

    let Some(get_vms) = fn_opt else {
        crate::map_log!(1, "[JNI] JNI_GetCreatedJavaVMs symbol not found via dlopen/dlsym");
        return Err((
            MAP_ERROR_GENERIC,
            "JNI_GetCreatedJavaVMs symbol not found on Android".to_string(),
        ));
    };

    let mut raw_vm: *mut jni::sys::JavaVM = std::ptr::null_mut();
    let mut vm_count: jni::sys::jsize = 0;
    let rc = unsafe { get_vms(&mut raw_vm, 1, &mut vm_count) };
    if rc != jni::sys::JNI_OK || vm_count <= 0 || raw_vm.is_null() {
        crate::map_log!(
            1,
            "[JNI] JNI_GetCreatedJavaVMs returned rc={}, count={}",
            rc,
            vm_count
        );
        return Err((
            MAP_ERROR_GENERIC,
            format!("No active Android JavaVM found (rc={rc}, count={vm_count})"),
        ));
    }

    let jvm = unsafe { JavaVM::from_raw(raw_vm) };
    let _ = CACHED_JVM.set(jvm);
    CACHED_JVM.get().ok_or_else(|| {
        (
            MAP_ERROR_GENERIC,
            "JavaVM cache unavailable after initialization".to_string(),
        )
    })
}

/// Attaches the current native thread (or reuses an existing JNI attachment) and invokes `f`
/// with a scoped [`Env`] inside a fresh JNI local reference frame.
pub fn with_env<T, F>(f: F) -> Result<T, (i32, String)>
where
    F: FnOnce(&mut Env<'_>) -> Result<T, (i32, String)>,
{
    let jvm = get_jvm()?;
    match jvm.attach_current_thread(|env| Ok::<_, jni::errors::Error>(f(env))) {
        Ok(inner) => inner,
        Err(e) => {
            crate::map_log!(1, "[JNI] attach_current_thread failed: {e}");
            Err((
                MAP_ERROR_GENERIC,
                format!("Failed attaching thread to Android JavaVM: {e}"),
            ))
        }
    }
}

/// Clears any pending JNI exception silently and returns whether one was active.
pub fn clear_exception_if_any(env: &Env<'_>) -> bool {
    let has = env.exception_check();
    if has {
        env.exception_clear();
    }
    has
}

/// Inspects the pending Java exception (without clearing before capture), clears it cleanly,
/// and classifies it into a canonical `MAP_ERROR_*` code + human-readable message.
pub fn classify_and_clear_exception(env: &mut Env<'_>, fallback_context: &str) -> (i32, String) {
    if !env.exception_check() {
        return (MAP_ERROR_GENERIC, fallback_context.to_string());
    }
    let exc_opt = env.exception_occurred();
    env.exception_clear();

    let Some(exc) = exc_opt else {
        return (MAP_ERROR_GENERIC, fallback_context.to_string());
    };
    if exc.is_null() {
        return (MAP_ERROR_GENERIC, fallback_context.to_string());
    }

    let mut cls_name = String::new();
    if let Ok(cls) = env.get_object_class(&exc) {
        if let Ok(name_val) = env.call_method(
            &cls,
            jni_str!("getName"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        ) {
            if let Ok(name_obj) = name_val.l() {
                if let Ok(s) = env.cast_local::<JString>(name_obj) {
                    if let Some(trimmed) = jstring_to_trimmed(env, &s) {
                        cls_name = trimmed;
                    }
                }
            }
        }
    }
    clear_exception_if_any(env);

    let mut msg = String::new();
    if let Ok(msg_val) = env.call_method(
        &exc,
        jni_str!("getMessage"),
        jni_sig!("()Ljava/lang/String;"),
        &[],
    ) {
        if let Ok(msg_obj) = msg_val.l() {
            if let Ok(s) = env.cast_local::<JString>(msg_obj) {
                if let Some(trimmed) = jstring_to_trimmed(env, &s) {
                    msg = trimmed;
                }
            }
        }
    }
    clear_exception_if_any(env);

    let code = if cls_name.contains("SecurityException") {
        MAP_ERROR_ACCESS_DENIED
    } else if cls_name.contains("FileNotFoundException") || cls_name.contains("NotFoundException") {
        MAP_ERROR_FILE_NOT_FOUND
    } else if cls_name.contains("IllegalArgumentException") {
        MAP_ERROR_INVALID_ARGS
    } else if cls_name.contains("UnsupportedOperationException") {
        MAP_ERROR_UNSUPPORTED
    } else {
        MAP_ERROR_GENERIC
    };

    let detail = match (cls_name.is_empty(), msg.is_empty()) {
        (false, false) => format!("{fallback_context}: {cls_name}: {msg}"),
        (false, true) => format!("{fallback_context}: {cls_name}"),
        (true, false) => format!("{fallback_context}: {msg}"),
        (true, true) => fallback_context.to_string(),
    };
    (code, detail)
}

/// Converts a non-null Java `String` into a trimmed non-empty Rust `String`.
pub fn jstring_to_trimmed(env: &Env<'_>, s: &JString<'_>) -> Option<String> {
    if s.is_null() {
        return None;
    }
    match s.try_to_string(env) {
        Ok(js) => {
            let trimmed = js.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
        Err(_) => {
            clear_exception_if_any(env);
            None
        }
    }
}

/// Calls `close()` on a Java `Closeable` (or `AssetFileDescriptor`/`Cursor`) quietly.
pub fn close_closeable_quiet(env: &mut Env<'_>, obj: &JObject<'_>) {
    if obj.is_null() {
        return;
    }
    let _ = env.call_method(obj, jni_str!("close"), jni_sig!("()V"), &[]);
    clear_exception_if_any(env);
}

/// Returns the Android `Build.VERSION.SDK_INT` (cached after first non-zero read).
pub fn sdk_version(env: &mut Env<'_>) -> i32 {
    if let Some(&sdk) = SDK_INT_CACHE.get() {
        return sdk;
    }
    let val = env
        .get_static_field(
            jni_str!("android/os/Build$VERSION"),
            jni_str!("SDK_INT"),
            jni_sig!("I"),
        )
        .and_then(|v| v.i());
    match val {
        Ok(sdk) if sdk > 0 => {
            let _ = SDK_INT_CACHE.set(sdk);
            sdk
        }
        _ => {
            clear_exception_if_any(env);
            0
        }
    }
}

/// Resolves the Android application `Context` via `ActivityThread.currentApplication()`
/// with fallback to `AppGlobals.getInitialApplication()`.
pub fn get_application_context<'local>(
    env: &mut Env<'local>,
) -> Result<JObject<'local>, (i32, String)> {
    let primary = env.call_static_method(
        jni_str!("android/app/ActivityThread"),
        jni_str!("currentApplication"),
        jni_sig!("()Landroid/app/Application;"),
        &[],
    );
    if let Ok(val) = primary {
        if !clear_exception_if_any(env) {
            if let Ok(obj) = val.l() {
                if !obj.is_null() {
                    return Ok(obj);
                }
            }
        }
    } else {
        clear_exception_if_any(env);
    }

    let fallback = env.call_static_method(
        jni_str!("android/app/AppGlobals"),
        jni_str!("getInitialApplication"),
        jni_sig!("()Landroid/app/Application;"),
        &[],
    );
    if let Ok(val) = fallback {
        if !clear_exception_if_any(env) {
            if let Ok(obj) = val.l() {
                if !obj.is_null() {
                    return Ok(obj);
                }
            }
        }
    } else {
        clear_exception_if_any(env);
    }

    Err((
        MAP_ERROR_GENERIC,
        "Unable to obtain Android Application Context via ActivityThread/AppGlobals".to_string(),
    ))
}

/// Helper invoking `Context.getSystemService(serviceName)` safely.
pub fn get_system_service<'local>(
    env: &mut Env<'local>,
    context: &JObject<'local>,
    service_name: &str,
) -> Result<JObject<'local>, (i32, String)> {
    let name_str = env.new_string(service_name).map_err(|e| {
        clear_exception_if_any(env);
        (MAP_ERROR_GENERIC, format!("NewString failed for '{service_name}': {e}"))
    })?;
    let val = env.call_method(
        context,
        jni_str!("getSystemService"),
        jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
        &[JValue::Object(&name_str)],
    );
    match val {
        Ok(v) if !env.exception_check() => {
            let obj = v.l().map_err(|e| (MAP_ERROR_GENERIC, format!("getSystemService unwrap failed: {e}")))?;
            if obj.is_null() {
                Err((MAP_ERROR_GENERIC, format!("getSystemService('{service_name}') returned null")))
            } else {
                Ok(obj)
            }
        }
        Ok(_) | Err(_) => Err(classify_and_clear_exception(
            env,
            &format!("getSystemService('{service_name}') failed"),
        )),
    }
}
