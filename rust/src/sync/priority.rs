//! Cross-platform OS thread scheduling priority helpers.
//!
//! Assigns explicit scheduling tiers (`AudioUrgent`, `AudioDecode`, `Normal`, `Low`,
//! `Background`) to engine threads so real-time audio mixing (`map-engine-clock`) and
//! decoding (`map-decoder`) avoid CPU starvation from offline analysis, telemetry, or UI/GC spikes.

/// Logical scheduling priority tier assigned to an engine worker thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThreadPriority {
    /// Highest non-hardware audio clock tier (`map-engine-clock`), feeding hardware ring buffers.
    AudioUrgent,
    /// Elevated producer tier (`map-decoder`) decoding compressed codecs into deck ring buffers.
    AudioDecode,
    /// Standard interactive/network/I/O thread priority.
    Normal,
    /// Low-priority background maintenance (`map-telemetry`, `map-device-watcher`, `map-reaper`).
    Low,
    /// CPU-bound offline work (`ma-analysis-w*`) that must yield to active audio playback.
    Background,
}

impl ThreadPriority {
    /// Returns a concise human-readable label for diagnostics logs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AudioUrgent => "AudioUrgent",
            Self::AudioDecode => "AudioDecode",
            Self::Normal => "Normal",
            Self::Low => "Low",
            Self::Background => "Background",
        }
    }
}

/// RAII guard holding any OS thread-priority registration (such as Windows MMCSS `"Pro Audio"`).
///
/// Intentionally `!Send` and `!Sync` so platform cleanup runs on the owning thread upon drop.
pub struct ThreadPriorityGuard {
    #[cfg(target_os = "windows")]
    avrt_handle: isize,
    #[cfg(target_os = "windows")]
    avrt_module: isize,
    #[cfg(target_os = "windows")]
    revert_fn: Option<unsafe extern "system" fn(isize) -> i32>,
    _not_send_sync: std::marker::PhantomData<*const ()>,
}

impl Default for ThreadPriorityGuard {
    #[inline]
    fn default() -> Self {
        Self::noop()
    }
}

impl ThreadPriorityGuard {
    /// Constructs a no-op guard with no OS teardown handle.
    #[inline]
    const fn noop() -> Self {
        Self {
            #[cfg(target_os = "windows")]
            avrt_handle: 0,
            #[cfg(target_os = "windows")]
            avrt_module: 0,
            #[cfg(target_os = "windows")]
            revert_fn: None,
            _not_send_sync: std::marker::PhantomData,
        }
    }
}

impl Drop for ThreadPriorityGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        windows_impl::revert_guard(self);
    }
}

/// Applies `priority` to the **currently executing OS thread** and returns an RAII
/// [`ThreadPriorityGuard`] that must remain alive for the lifetime of the thread.
///
/// Failures (e.g. restrictive `RLIMIT_NICE` on unprivileged Linux) degrade gracefully
/// through a per-platform fallback ladder and never panic.
pub fn apply_current_thread_priority(priority: ThreadPriority) -> ThreadPriorityGuard {
    let thread_name = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();
    platform::apply(priority, &thread_name)
}

/// Returns the calling thread's kernel `nice` value on Linux and Android, or `None` on
/// platforms where POSIX thread-scoped nice queries do not apply.
#[inline]
pub fn current_thread_nice() -> Option<i32> {
    platform::current_nice()
}

#[cfg(target_os = "android")]
mod platform {
    use super::{ThreadPriority, ThreadPriorityGuard};
    use jni::objects::JValue;

    /// Returns the Android `nice` fallback ladder (`android.os.Process` constants) for `priority`.
    #[inline]
    fn nice_ladder(priority: ThreadPriority) -> &'static [i32] {
        match priority {
            ThreadPriority::AudioUrgent => &[-19, -16, -10, -5],
            ThreadPriority::AudioDecode => &[-16, -10, -5],
            ThreadPriority::Normal => &[0],
            ThreadPriority::Low => &[10],
            ThreadPriority::Background => &[19],
        }
    }

    /// Calls `android.os.Process.setThreadPriority(nice)` via JNI so both cgroup (`libprocessgroup`)
    /// and kernel nice are updated consistently.
    fn try_android_jni_set_thread_priority(nice: i32) -> bool {
        crate::bridge::android::jni_core::with_env(|env| {
            let res = env.call_static_method(
                jni::jni_str!("android/os/Process"),
                jni::jni_str!("setThreadPriority"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(nice)],
            );
            let had_exc = crate::bridge::android::jni_core::clear_exception_if_any(env);
            Ok(res.is_ok() && !had_exc)
        })
        .unwrap_or(false)
    }

    pub(super) fn apply(priority: ThreadPriority, thread_name: &str) -> ThreadPriorityGuard {
        let ladder = nice_ladder(priority);
        for &target_nice in ladder {
            if try_android_jni_set_thread_priority(target_nice) {
                crate::map_log!(
                    4,
                    "[PRIORITY] Android JNI setThreadPriority({}) succeeded for '{}' ({})",
                    target_nice,
                    thread_name,
                    priority.as_str()
                );
                return ThreadPriorityGuard::noop();
            }
            // Fallback to direct bionic `setpriority(PRIO_PROCESS, 0, nice)` (thread-scoped on Android).
            if unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, target_nice as libc::c_int) } == 0
            {
                crate::map_log!(
                    4,
                    "[PRIORITY] Android libc::setpriority({}) succeeded for '{}' ({})",
                    target_nice,
                    thread_name,
                    priority.as_str()
                );
                return ThreadPriorityGuard::noop();
            }
        }
        crate::map_log!(
            4,
            "[PRIORITY] Android left '{}' ({}) at inherited priority {:?} after fallback ladder {:?}",
            thread_name,
            priority.as_str(),
            current_nice(),
            ladder
        );
        ThreadPriorityGuard::noop()
    }

    pub(super) fn current_nice() -> Option<i32> {
        unsafe {
            let errno_ptr = libc::__errno();
            *errno_ptr = 0;
            let val = libc::getpriority(libc::PRIO_PROCESS, 0);
            if val == -1 && *errno_ptr != 0 {
                None
            } else {
                Some(val)
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{ThreadPriority, ThreadPriorityGuard};

    #[cfg(target_env = "gnu")]
    type PrioWhich = u32;
    #[cfg(not(target_env = "gnu"))]
    type PrioWhich = i32;

    const PRIO_PROCESS: PrioWhich = 0;

    extern "C" {
        fn setpriority(which: PrioWhich, who: u32, prio: i32) -> i32;
        fn getpriority(which: PrioWhich, who: u32) -> i32;
        fn __errno_location() -> *mut i32;
    }

    #[inline]
    fn nice_ladder(priority: ThreadPriority) -> &'static [i32] {
        match priority {
            ThreadPriority::AudioUrgent => &[-15, -10, -5],
            ThreadPriority::AudioDecode => &[-10, -5],
            ThreadPriority::Normal => &[0],
            ThreadPriority::Low => &[10],
            ThreadPriority::Background => &[19],
        }
    }

    pub(super) fn apply(priority: ThreadPriority, thread_name: &str) -> ThreadPriorityGuard {
        let ladder = nice_ladder(priority);
        for &target_nice in ladder {
            // On Linux NPTL, `PRIO_PROCESS` with `who = 0` updates only the calling kernel TID.
            if unsafe { setpriority(PRIO_PROCESS, 0, target_nice) } == 0 {
                crate::map_log!(
                    4,
                    "[PRIORITY] Linux setpriority({}) succeeded for '{}' ({})",
                    target_nice,
                    thread_name,
                    priority.as_str()
                );
                return ThreadPriorityGuard::noop();
            }
        }
        crate::map_log!(
            4,
            "[PRIORITY] Linux kept '{}' ({}) at nice={:?} (RLIMIT_NICE prevented {:?})",
            thread_name,
            priority.as_str(),
            current_nice(),
            ladder
        );
        ThreadPriorityGuard::noop()
    }

    pub(super) fn current_nice() -> Option<i32> {
        unsafe {
            let errno_ptr = __errno_location();
            *errno_ptr = 0;
            let val = getpriority(PRIO_PROCESS, 0);
            if val == -1 && *errno_ptr != 0 {
                None
            } else {
                Some(val)
            }
        }
    }
}

#[cfg(target_vendor = "apple")]
mod platform {
    use super::{ThreadPriority, ThreadPriorityGuard};

    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    const QOS_CLASS_USER_INITIATED: u32 = 0x19;
    const QOS_CLASS_DEFAULT: u32 = 0x15;
    const QOS_CLASS_UTILITY: u32 = 0x11;
    const QOS_CLASS_BACKGROUND: u32 = 0x09;

    extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }

    pub(super) fn apply(priority: ThreadPriority, thread_name: &str) -> ThreadPriorityGuard {
        let qos_class = match priority {
            ThreadPriority::AudioUrgent => QOS_CLASS_USER_INTERACTIVE,
            ThreadPriority::AudioDecode => QOS_CLASS_USER_INITIATED,
            ThreadPriority::Normal => QOS_CLASS_DEFAULT,
            ThreadPriority::Low => QOS_CLASS_UTILITY,
            ThreadPriority::Background => QOS_CLASS_BACKGROUND,
        };
        let rc = unsafe { pthread_set_qos_class_self_np(qos_class, 0) };
        crate::map_log!(
            4,
            "[PRIORITY] Apple pthread_set_qos_class_self_np(0x{:x}) rc={} for '{}' ({})",
            qos_class,
            rc,
            thread_name,
            priority.as_str()
        );
        ThreadPriorityGuard::noop()
    }

    #[inline]
    pub(super) fn current_nice() -> Option<i32> {
        None
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::{ThreadPriority, ThreadPriorityGuard};
    use std::ffi::c_char;
    use std::marker::PhantomData;

    type FarProc = Option<unsafe extern "system" fn() -> isize>;
    type AvSetMmFn = unsafe extern "system" fn(*const c_char, *mut u32) -> isize;
    type AvRevertMmFn = unsafe extern "system" fn(isize) -> i32;

    const THREAD_PRIORITY_LOWEST: i32 = -2;
    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
    const THREAD_PRIORITY_NORMAL: i32 = 0;
    const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;
    const THREAD_PRIORITY_HIGHEST: i32 = 2;
    const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThread() -> isize;
        fn SetThreadPriority(hthread: isize, npriority: i32) -> i32;
        fn LoadLibraryA(lplibfilename: *const c_char) -> isize;
        fn GetProcAddress(hmodule: isize, lpprocname: *const c_char) -> FarProc;
        fn FreeLibrary(hlibmodule: isize) -> i32;
    }

    /// Reverts an active Windows MMCSS registration and releases `avrt.dll` on the owning thread.
    pub(super) fn revert_guard(guard: &mut ThreadPriorityGuard) {
        if guard.avrt_handle != 0 {
            if let Some(revert) = guard.revert_fn {
                unsafe {
                    revert(guard.avrt_handle);
                }
            }
            guard.avrt_handle = 0;
        }
        guard.revert_fn = None;
        if guard.avrt_module != 0 {
            unsafe {
                FreeLibrary(guard.avrt_module);
            }
            guard.avrt_module = 0;
        }
    }

    fn try_register_mmcss(thread_name: &str) -> Option<ThreadPriorityGuard> {
        let module = unsafe { LoadLibraryA(c"avrt.dll".as_ptr()) };
        if module == 0 {
            return None;
        }
        let set_proc = unsafe { GetProcAddress(module, c"AvSetMmThreadCharacteristicsA".as_ptr()) };
        let revert_proc =
            unsafe { GetProcAddress(module, c"AvRevertMmThreadCharacteristics".as_ptr()) };
        let (Some(set_fn_raw), Some(revert_fn_raw)) = (set_proc, revert_proc) else {
            unsafe {
                FreeLibrary(module);
            }
            return None;
        };
        let set_fn: AvSetMmFn = unsafe { std::mem::transmute(set_fn_raw) };
        let revert_fn: AvRevertMmFn = unsafe { std::mem::transmute(revert_fn_raw) };

        let mut task_index: u32 = 0;
        let handle = unsafe { set_fn(c"Pro Audio".as_ptr(), &mut task_index) };
        if handle == 0 {
            unsafe {
                FreeLibrary(module);
            }
            return None;
        }
        crate::map_log!(
            4,
            "[PRIORITY] Windows MMCSS 'Pro Audio' enabled for '{}' (task_index={})",
            thread_name,
            task_index
        );
        Some(ThreadPriorityGuard {
            avrt_handle: handle,
            avrt_module: module,
            revert_fn: Some(revert_fn),
            _not_send_sync: PhantomData,
        })
    }

    pub(super) fn apply(priority: ThreadPriority, thread_name: &str) -> ThreadPriorityGuard {
        if priority == ThreadPriority::AudioUrgent {
            if let Some(guard) = try_register_mmcss(thread_name) {
                return guard;
            }
            let ok = unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) != 0
                    || SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) != 0
            };
            crate::map_log!(
                4,
                "[PRIORITY] Windows SetThreadPriority fallback ok={} for '{}' ({})",
                ok,
                thread_name,
                priority.as_str()
            );
            return ThreadPriorityGuard::noop();
        }

        let win_prio = match priority {
            ThreadPriority::AudioUrgent => THREAD_PRIORITY_TIME_CRITICAL,
            ThreadPriority::AudioDecode => THREAD_PRIORITY_ABOVE_NORMAL,
            ThreadPriority::Normal => THREAD_PRIORITY_NORMAL,
            ThreadPriority::Low => THREAD_PRIORITY_BELOW_NORMAL,
            ThreadPriority::Background => THREAD_PRIORITY_LOWEST,
        };
        let ok = unsafe { SetThreadPriority(GetCurrentThread(), win_prio) != 0 };
        crate::map_log!(
            4,
            "[PRIORITY] Windows SetThreadPriority({}) ok={} for '{}' ({})",
            win_prio,
            ok,
            thread_name,
            priority.as_str()
        );
        ThreadPriorityGuard::noop()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{windows_impl, ThreadPriority, ThreadPriorityGuard};

    #[inline]
    pub(super) fn apply(priority: ThreadPriority, thread_name: &str) -> ThreadPriorityGuard {
        windows_impl::apply(priority, thread_name)
    }

    #[inline]
    pub(super) fn current_nice() -> Option<i32> {
        None
    }
}

#[cfg(not(any(
    target_os = "android",
    target_os = "linux",
    target_vendor = "apple",
    target_os = "windows"
)))]
mod platform {
    use super::{ThreadPriority, ThreadPriorityGuard};

    #[inline]
    pub(super) fn apply(_priority: ThreadPriority, _thread_name: &str) -> ThreadPriorityGuard {
        ThreadPriorityGuard::noop()
    }

    #[inline]
    pub(super) fn current_nice() -> Option<i32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_priority_tiers_apply_without_panic() {
        for tier in [
            ThreadPriority::AudioUrgent,
            ThreadPriority::AudioDecode,
            ThreadPriority::Normal,
            ThreadPriority::Low,
            ThreadPriority::Background,
        ] {
            let tier_copy = tier;
            std::thread::Builder::new()
                .name(format!("prio-smoke-{}", tier_copy.as_str()))
                .spawn(move || {
                    let _guard = apply_current_thread_priority(tier_copy);
                })
                .expect("spawn priority smoke thread")
                .join()
                .expect("join priority smoke thread");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_low_and_background_lower_only_child_thread_nice() {
        let parent_before = current_thread_nice().expect("linux getpriority");

        let low_nice = std::thread::Builder::new()
            .name("prio-low-test".to_string())
            .spawn(|| {
                let _guard = apply_current_thread_priority(ThreadPriority::Low);
                current_thread_nice()
            })
            .expect("spawn low thread")
            .join()
            .expect("join low thread");
        assert_eq!(low_nice, Some(10));

        let bg_nice = std::thread::Builder::new()
            .name("prio-bg-test".to_string())
            .spawn(|| {
                let _guard = apply_current_thread_priority(ThreadPriority::Background);
                current_thread_nice()
            })
            .expect("spawn bg thread")
            .join()
            .expect("join bg thread");
        assert_eq!(bg_nice, Some(19));

        assert_eq!(current_thread_nice(), Some(parent_before));
    }
}
