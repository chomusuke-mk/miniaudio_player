//! Android `AudioManager.getDevices()` physical output/input endpoint discovery via JNI.

#![cfg(target_os = "android")]

use jni::objects::{JObject, JObjectArray, JString, JValue};
use jni::{jni_sig, jni_str, Env};

use crate::bridge::android::jni_core;
use crate::bridge::ffi::{MapDeviceInfo, MAP_ERROR_GENERIC};

fn device_type_name(dev_type: i32, is_input: bool) -> &'static str {
    match dev_type {
        1 => "Earpiece",
        2 => "Speaker",
        3 => "Wired Headset",
        4 => "Wired Headphones",
        5 => "Line Analog",
        6 => "Line Digital",
        7 => "Bluetooth Headset",
        8 => "Bluetooth Audio",
        9 => "HDMI",
        10 => "HDMI ARC",
        11 => "USB Audio Device",
        12 => "USB Audio Accessory",
        13 => "Dock Audio",
        14 => "FM Radio",
        15 => "Built-in Microphone",
        16 => "FM Tuner",
        17 => "TV Tuner",
        18 => "Telephony",
        19 => "AUX Line",
        20 => "IP Audio",
        21 => "Bus Audio",
        22 => "USB Headset",
        23 => "Hearing Aid",
        24 => "Speaker (Safe)",
        25 => "Remote Submix",
        26 => "BLE Headset",
        27 => "BLE Speaker",
        28 => "Echo Reference",
        29 => "HDMI eARC",
        30 => "BLE Broadcast",
        31 => "Dock Analog",
        32 => "Multichannel Group",
        33 => "BLE Hearing Aid",
        34 => "BLE Central",
        35 => "BLE Central Broadcast",
        _ => {
            if is_input {
                "Audio Input"
            } else {
                "Audio Output"
            }
        }
    }
}

fn device_default_score(
    dev_type: i32,
    dev_id: i32,
    comm_device_id: i32,
    is_wired_headset_on: bool,
    is_bt_a2dp_on: bool,
    is_input: bool,
) -> i32 {
    if !is_input {
        let mut score = match dev_type {
            8 => {
                if is_bt_a2dp_on {
                    95
                } else {
                    85
                }
            }
            3 | 4 | 22 => {
                if is_wired_headset_on {
                    95
                } else {
                    90
                }
            }
            26 | 27 => 88,
            23 | 33 => 82,
            11 | 9 | 10 | 29 | 5 | 6 => 80,
            2 => 60,
            24 => 50,
            1 => 20,
            18 | 25 => 5,
            _ => 30,
        };
        if comm_device_id >= 0 && dev_id == comm_device_id && dev_type != 1 {
            score += 5;
        }
        score
    } else {
        match dev_type {
            3 | 22 => 90,
            11 => 85,
            7 | 26 => {
                if comm_device_id >= 0 && dev_id == comm_device_id {
                    92
                } else {
                    80
                }
            }
            5 | 6 => 75,
            15 => 60,
            18 | 16 | 25 | 28 => 5,
            _ => 30,
        }
    }
}

fn write_c_buf(dst: &mut [u8], text: &str) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let max_bytes = dst.len() - 1;
    let mut end = text.len().min(max_bytes);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    dst[..end].copy_from_slice(&text.as_bytes()[..end]);
}

fn parse_device_array(
    env: &mut Env<'_>,
    audio_manager: &JObject<'_>,
    flags: i32,
    sdk: i32,
    comm_device_id: i32,
    is_wired_headset_on: bool,
    is_bt_a2dp_on: bool,
) -> Result<Vec<MapDeviceInfo>, i32> {
    let is_input = flags == 1;
    let arr_val = env.call_method(
        audio_manager,
        jni_str!("getDevices"),
        jni_sig!("(I)[Landroid/media/AudioDeviceInfo;"),
        &[JValue::Int(flags)],
    );
    let arr_obj = match arr_val {
        Ok(v) if !jni_core::clear_exception_if_any(env) => match v.l() {
            Ok(obj) if !obj.is_null() => obj,
            _ => return Err(MAP_ERROR_GENERIC),
        },
        _ => {
            jni_core::clear_exception_if_any(env);
            crate::map_log!(
                2,
                "[JNI] AudioManager.getDevices(flags={}) returned null or threw",
                flags
            );
            return Err(MAP_ERROR_GENERIC);
        }
    };

    let dev_array = JObjectArray::<JObject>::cast_local(env, arr_obj).map_err(|_| {
        jni_core::clear_exception_if_any(env);
        MAP_ERROR_GENERIC
    })?;
    let raw_count = dev_array.len(env).map_err(|_| {
        jni_core::clear_exception_if_any(env);
        MAP_ERROR_GENERIC
    })?;
    crate::map_log!(
        4,
        "[JNI] Raw {} devices reported by AudioManager: {}",
        if is_input { "input" } else { "output" },
        raw_count
    );

    if raw_count <= 0 {
        return Ok(Vec::new());
    }

    let mut devices = Vec::with_capacity(raw_count as usize);
    let mut best_default_idx = 0usize;
    let mut best_default_score = -1i32;

    for i in 0..raw_count {
        let parsed: Option<(MapDeviceInfo, i32)> = env
            .with_local_frame(16, |env| -> jni::errors::Result<Option<(MapDeviceInfo, i32)>> {
                let dev_obj = dev_array.get_element(env, i as usize)?;
                if dev_obj.is_null() {
                    return Ok(None);
                }

                let dev_id = match env
                    .call_method(&dev_obj, jni_str!("getId"), jni_sig!("()I"), &[])
                    .and_then(|v| v.i())
                {
                    Ok(v) if !jni_core::clear_exception_if_any(env) => v,
                    _ => {
                        jni_core::clear_exception_if_any(env);
                        return Ok(None);
                    }
                };
                let dev_type = match env
                    .call_method(&dev_obj, jni_str!("getType"), jni_sig!("()I"), &[])
                    .and_then(|v| v.i())
                {
                    Ok(v) if !jni_core::clear_exception_if_any(env) => v,
                    _ => {
                        jni_core::clear_exception_if_any(env);
                        return Ok(None);
                    }
                };

                let type_fallback = device_type_name(dev_type, is_input);

                let prod_name = match env.call_method(
                    &dev_obj,
                    jni_str!("getProductName"),
                    jni_sig!("()Ljava/lang/CharSequence;"),
                    &[],
                ) {
                    Ok(v) if !jni_core::clear_exception_if_any(env) => match v.l() {
                        Ok(cs) if !cs.is_null() => {
                            match env.call_method(
                                &cs,
                                jni_str!("toString"),
                                jni_sig!("()Ljava/lang/String;"),
                                &[],
                            ) {
                                Ok(sv) if !jni_core::clear_exception_if_any(env) => sv
                                    .l()
                                    .ok()
                                    .and_then(|o| env.cast_local::<JString>(o).ok())
                                    .and_then(|s| jni_core::jstring_to_trimmed(env, &s)),
                                _ => {
                                    jni_core::clear_exception_if_any(env);
                                    None
                                }
                            }
                        }
                        _ => None,
                    },
                    _ => {
                        jni_core::clear_exception_if_any(env);
                        None
                    }
                };

                let addr_disambig = if dev_type == 15 && sdk >= 28 {
                    let raw_addr = match env.call_method(
                        &dev_obj,
                        jni_str!("getAddress"),
                        jni_sig!("()Ljava/lang/String;"),
                        &[],
                    ) {
                        Ok(v) if !jni_core::clear_exception_if_any(env) => v
                            .l()
                            .ok()
                            .and_then(|o| env.cast_local::<JString>(o).ok())
                            .and_then(|s| jni_core::jstring_to_trimmed(env, &s)),
                        _ => {
                            jni_core::clear_exception_if_any(env);
                            None
                        }
                    };
                    raw_addr.filter(|a| {
                        a != "0"
                            && !a.contains(':')
                            && !prod_name
                                .as_deref()
                                .is_some_and(|p| p.eq_ignore_ascii_case(a))
                    })
                } else {
                    None
                };

                let display_name = match (
                    prod_name.as_deref().filter(|p| !p.eq_ignore_ascii_case("default")),
                    addr_disambig.as_deref(),
                ) {
                    (Some(p), Some(a)) => format!("{p} ({type_fallback} - {a})"),
                    (Some(p), None) => format!("{p} ({type_fallback})"),
                    (None, Some(a)) => format!("{type_fallback} - {a}"),
                    (None, None) => type_fallback.to_string(),
                };

                let id_str = dev_id.to_string();
                let mut info = MapDeviceInfo::default();
                write_c_buf(&mut info.id, &id_str);
                write_c_buf(&mut info.effective_id, &id_str);
                write_c_buf(&mut info.name, &display_name);
                info.is_default = 0;
                info.is_auto = 0;

                let score = device_default_score(
                    dev_type,
                    dev_id,
                    comm_device_id,
                    is_wired_headset_on,
                    is_bt_a2dp_on,
                    is_input,
                );
                Ok(Some((info, score)))
            })
            .unwrap_or_else(|_| {
                jni_core::clear_exception_if_any(env);
                None
            });

        if let Some((info, score)) = parsed {
            if score > best_default_score {
                best_default_score = score;
                best_default_idx = devices.len();
            }
            devices.push(info);
        }
    }

    if !devices.is_empty() {
        devices[best_default_idx].is_default = 1;
        for (idx, d) in devices.iter().enumerate() {
            let id_s = crate::api::types::c_buf_to_string(&d.id);
            let name_s = crate::api::types::c_buf_to_string(&d.name);
            crate::map_log!(
                4,
                "[JNI] Discovered Audio {} [{}]: id='{}', name='{}', is_default={}",
                if is_input { "Input" } else { "Output" },
                idx,
                id_s,
                name_s,
                d.is_default
            );
        }
    }

    Ok(devices)
}

fn enumerate_devices_impl(
    want_outputs: bool,
    want_inputs: bool,
) -> Result<(Vec<MapDeviceInfo>, Vec<MapDeviceInfo>), i32> {
    jni_core::with_env(|env| {
        let context = jni_core::get_application_context(env)?;
        let audio_manager = jni_core::get_system_service(env, &context, "audio")?;
        let sdk = jni_core::sdk_version(env);

        let comm_device_id = if sdk >= 31 {
            match env.call_method(
                &audio_manager,
                jni_str!("getCommunicationDevice"),
                jni_sig!("()Landroid/media/AudioDeviceInfo;"),
                &[],
            ) {
                Ok(v) if !jni_core::clear_exception_if_any(env) => match v.l() {
                    Ok(dev) if !dev.is_null() => {
                        match env
                            .call_method(&dev, jni_str!("getId"), jni_sig!("()I"), &[])
                            .and_then(|id| id.i())
                        {
                            Ok(id) if !jni_core::clear_exception_if_any(env) => id,
                            _ => {
                                jni_core::clear_exception_if_any(env);
                                -1
                            }
                        }
                    }
                    _ => -1,
                },
                _ => {
                    jni_core::clear_exception_if_any(env);
                    -1
                }
            }
        } else {
            -1
        };

        let is_wired_headset_on = match env
            .call_method(
                &audio_manager,
                jni_str!("isWiredHeadsetOn"),
                jni_sig!("()Z"),
                &[],
            )
            .and_then(|v| v.z())
        {
            Ok(b) if !jni_core::clear_exception_if_any(env) => b,
            _ => {
                jni_core::clear_exception_if_any(env);
                false
            }
        };

        let is_bt_a2dp_on = match env
            .call_method(
                &audio_manager,
                jni_str!("isBluetoothA2dpOn"),
                jni_sig!("()Z"),
                &[],
            )
            .and_then(|v| v.z())
        {
            Ok(b) if !jni_core::clear_exception_if_any(env) => b,
            _ => {
                jni_core::clear_exception_if_any(env);
                false
            }
        };

        let outputs = if want_outputs {
            // 2 = AudioManager.GET_DEVICES_OUTPUTS
            parse_device_array(
                env,
                &audio_manager,
                2,
                sdk,
                comm_device_id,
                is_wired_headset_on,
                is_bt_a2dp_on,
            )
            .map_err(|code| (code, "Failed to enumerate Android output devices".to_string()))?
        } else {
            Vec::new()
        };

        let inputs = if want_inputs {
            // 1 = AudioManager.GET_DEVICES_INPUTS
            parse_device_array(
                env,
                &audio_manager,
                1,
                sdk,
                comm_device_id,
                is_wired_headset_on,
                is_bt_a2dp_on,
            )
            .map_err(|code| (code, "Failed to enumerate Android input devices".to_string()))?
        } else {
            Vec::new()
        };

        Ok((outputs, inputs))
    })
    .map_err(|(code, _)| code)
}

/// Enumerates all Android playback and capture audio devices via `AudioManager.getDevices`.
pub fn enumerate_all_devices() -> Result<(Vec<MapDeviceInfo>, Vec<MapDeviceInfo>), i32> {
    enumerate_devices_impl(true, true)
}

/// Enumerates Android playback audio devices via `AudioManager.getDevices`.
pub fn enumerate_playback_devices() -> Result<Vec<MapDeviceInfo>, i32> {
    enumerate_devices_impl(true, false).map(|(out, _)| out)
}

/// Enumerates Android capture audio devices via `AudioManager.getDevices`.
pub fn enumerate_capture_devices() -> Result<Vec<MapDeviceInfo>, i32> {
    enumerate_devices_impl(false, true).map(|(_, cap)| cap)
}
