//! Native Android JNI and NDK bridge modules (`audio_devices`, `jni_core`, `uri_resolver`).

#[cfg(target_os = "android")]
pub mod audio_devices;
#[cfg(target_os = "android")]
pub mod jni_core;
pub mod uri_resolver;
