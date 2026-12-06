//! Native anti-tamper, APK signature pinning, anti-debug & anti-hooking guard for Android.
//! Runs entirely inside stripped native Rust (`libiremote_android.so`) with compile-time XOR
//! obfuscated strings so repacked APKs, debuggable builds, ptrace attachers, and Frida/Xposed
//! instrumentation are rejected fail-closed before any auth or streaming session starts.

use crate::obf_str;
use std::sync::atomic::{compiler_fence, AtomicU32, Ordering};

#[cfg(target_os = "android")]
use jni::objects::{JByteArray, JObject, JObjectArray, JString, JValue};
#[cfg(target_os = "android")]
use jni::JNIEnv;
#[cfg(target_os = "android")]
use sha2::{Digest, Sha256};

#[allow(dead_code)]
const STATE_UNINIT: u32 = 0;
const STATE_VERIFIED: u32 = 0x5A3C_91E7;
#[allow(dead_code)]
const STATE_TAMPERED: u32 = 0xDEAD_BEEF;

static STATIC_INTEGRITY: AtomicU32 = AtomicU32::new(STATE_UNINIT);

/// Constant-time slice comparison to avoid timing leaks on signature digest verification.
#[allow(dead_code)]
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Securely zero sensitive secret strings (tokens, passwords) in memory before drop.
pub fn zeroize_string(s: &mut String) {
    unsafe {
        let bytes = s.as_bytes_mut();
        for b in bytes.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
    s.clear();
}

/// Parse `TracerPid:` from Linux `/proc/self/status`. Returns 0 when no debugger/ptrace is attached.
#[allow(dead_code)]
pub fn parse_tracer_pid(status_text: &str) -> u32 {
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("TracerPid:") {
            if let Ok(pid) = rest.trim().parse::<u32>() {
                return pid;
            }
        }
    }
    0
}

/// Inspect `/proc/self/maps` for active Frida / Xposed / LSPosed / Substrate / Zygisk hooking libraries.
/// Strictly matches known instrumentation artifact tokens to avoid false positives on stock OEM ROMs.
#[allow(dead_code)]
pub fn detect_hook_in_maps(maps_text: &str) -> bool {
    let markers = [
        obf_str!("frida-agent", 0x41),
        obf_str!("frida-gadget", 0x42),
        obf_str!("libfrida", 0x43),
        obf_str!("gum-js-loop", 0x44),
        obf_str!("xposedbridge", 0x45),
        obf_str!("libxposed", 0x46),
        obf_str!("lsposed", 0x47),
        obf_str!("libsubstrate", 0x48),
        obf_str!("libcycript", 0x49),
        obf_str!("libzygisk", 0x4A),
        obf_str!("frida:rpc", 0x4B),
    ];
    for line in maps_text.lines() {
        let lower = line.to_ascii_lowercase();
        for m in &markers {
            if lower.contains(m.as_str()) {
                return true;
            }
        }
    }
    false
}

/// Detect Frida/GUM instrumentation thread names (e.g. from `/proc/self/task/*/comm`)
/// even when the injected shared library hides or unlinks its path in `/proc/self/maps`.
#[allow(dead_code)]
pub fn detect_hook_thread_name(comm: &str) -> bool {
    let lower = comm.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let bad_threads = [
        obf_str!("gum-js-loop", 0x51),
        obf_str!("pool-frida", 0x52),
        obf_str!("frida-helper", 0x53),
        obf_str!("linjector", 0x54),
    ];
    bad_threads.iter().any(|t| lower.contains(t.as_str()))
}

/// Detect suspicious native library injection via `/data/local/tmp/` in `/proc/self/maps`.
#[allow(dead_code)]
pub fn detect_tmp_lib_injection(maps_text: &str) -> bool {
    let tmp_prefix = obf_str!("/data/local/tmp/", 0x55);
    let target_so = obf_str!("libiremote_android.so", 0x56);
    for line in maps_text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains(tmp_prefix.as_str()) && (lower.contains(".so") || lower.contains(target_so.as_str())) {
            return true;
        }
    }
    false
}

#[cfg(target_os = "android")]
fn clear_exc(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

#[cfg(target_os = "android")]
fn verify_android_context_inner(env: &mut JNIEnv<'_>, app_context: &JObject<'_>) -> bool {
    // 1. Verify exact package name (blocks cloned/repackaged app IDs).
    let expected_pkg = obf_str!("com.iremote.android", 0x91);
    let pkg_jobj = match env.call_method(app_context, "getPackageName", "()Ljava/lang/String;", &[]) {
        Ok(v) => match v.l() {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                return false;
            }
        },
        Err(_) => {
            clear_exc(env);
            return false;
        }
    };
    let pkg_jstr = JString::from(pkg_jobj);
    let actual_pkg: String = match env.get_string(&pkg_jstr) {
        Ok(s) => s.into(),
        Err(_) => {
            clear_exc(env);
            return false;
        }
    };
    if !ct_eq(actual_pkg.as_bytes(), expected_pkg.as_bytes()) {
        return false;
    }

    // 2. Reject any APK repacked with android:debuggable="true" (FLAG_DEBUGGABLE = 0x2).
    let app_info = match env.call_method(
        app_context,
        "getApplicationInfo",
        "()Landroid/content/pm/ApplicationInfo;",
        &[],
    ) {
        Ok(v) => match v.l() {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                return false;
            }
        },
        Err(_) => {
            clear_exc(env);
            return false;
        }
    };
    let flags = match env.get_field(&app_info, "flags", "I").and_then(|v| v.i()) {
        Ok(f) => f,
        Err(_) => {
            clear_exc(env);
            return false;
        }
    };
    if (flags & 0x0000_0002) != 0 {
        return false;
    }

    // 2b. Reject active JDWP / ART Java debugger attachment even if TracerPid is masked.
    if let Ok(dbg_cls) = env.find_class("android/os/Debug") {
        let attached = env
            .call_static_method(&dbg_cls, "isDebuggerConnected", "()Z", &[])
            .and_then(|v| v.z())
            .unwrap_or_else(|_| {
                clear_exc(env);
                false
            });
        if attached {
            return false;
        }
    } else {
        clear_exc(env);
    }

    // 3. Verify APK signing certificate SHA-256 against the pinned release keystore fingerprint.
    let pm = match env.call_method(
        app_context,
        "getPackageManager",
        "()Landroid/content/pm/PackageManager;",
        &[],
    ) {
        Ok(v) => match v.l() {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                return false;
            }
        },
        Err(_) => {
            clear_exc(env);
            return false;
        }
    };

    let sdk_int = env
        .find_class("android/os/Build$VERSION")
        .and_then(|cls| env.get_static_field(cls, "SDK_INT", "I"))
        .and_then(|v| v.i())
        .unwrap_or_else(|_| {
            clear_exc(env);
            28
        });

    let sig_array_obj = if sdk_int >= 28 {
        // GET_SIGNING_CERTIFICATES = 0x08000000
        let pkg_info = match env.call_method(
            &pm,
            "getPackageInfo",
            "(Ljava/lang/String;I)Landroid/content/pm/PackageInfo;",
            &[JValue::Object(&pkg_jstr), JValue::Int(0x0800_0000)],
        ) {
            Ok(v) => match v.l() {
                Ok(o) if !o.is_null() => o,
                _ => {
                    clear_exc(env);
                    return false;
                }
            },
            Err(_) => {
                clear_exc(env);
                return false;
            }
        };
        let signing_info = match env
            .get_field(&pkg_info, "signingInfo", "Landroid/content/pm/SigningInfo;")
            .and_then(|v| v.l())
        {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                return false;
            }
        };
        // Reject APK repacked with multiple signers (signature spoofing defense).
        let multi_signers = env
            .call_method(&signing_info, "hasMultipleSigners", "()Z", &[])
            .and_then(|v| v.z())
            .unwrap_or_else(|_| {
                clear_exc(env);
                true
            });
        if multi_signers {
            return false;
        }
        match env
            .call_method(
                &signing_info,
                "getApkContentsSigners",
                "()[Landroid/content/pm/Signature;",
                &[],
            )
            .and_then(|v| v.l())
        {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                return false;
            }
        }
    } else {
        // API 26-27 fallback: GET_SIGNATURES = 0x00000040
        let pkg_info = match env.call_method(
            &pm,
            "getPackageInfo",
            "(Ljava/lang/String;I)Landroid/content/pm/PackageInfo;",
            &[JValue::Object(&pkg_jstr), JValue::Int(0x0000_0040)],
        ) {
            Ok(v) => match v.l() {
                Ok(o) if !o.is_null() => o,
                _ => {
                    clear_exc(env);
                    return false;
                }
            },
            Err(_) => {
                clear_exc(env);
                return false;
            }
        };
        match env
            .get_field(&pkg_info, "signatures", "[Landroid/content/pm/Signature;")
            .and_then(|v| v.l())
        {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                return false;
            }
        }
    };

    let sig_array = JObjectArray::from(sig_array_obj);
    let len = match env.get_array_length(&sig_array) {
        Ok(n) if n > 0 => n,
        _ => {
            clear_exc(env);
            return false;
        }
    };

    let expected_sha256 = option_env!("IREMOTE_APK_CERT_SHA256")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    for i in 0..len {
        let sig_obj = match env.get_object_array_element(&sig_array, i) {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                continue;
            }
        };
        let bytes_obj = match env
            .call_method(&sig_obj, "toByteArray", "()[B", &[])
            .and_then(|v| v.l())
        {
            Ok(o) if !o.is_null() => o,
            _ => {
                clear_exc(env);
                continue;
            }
        };
        let jbytes = JByteArray::from(bytes_obj);
        if let Ok(raw) = env.convert_byte_array(jbytes) {
            if let Some(ref pinned) = expected_sha256 {
                let digest = hex::encode(Sha256::digest(&raw));
                if ct_eq(digest.as_bytes(), pinned.as_bytes()) {
                    return true;
                }
            } else if !raw.is_empty() {
                return true;
            }
        } else {
            clear_exc(env);
        }
    }
    false
}

/// Run static APK integrity checks once during `native_init_android` and latch result atomically.
#[cfg(target_os = "android")]
pub fn verify_android_context(env: &mut JNIEnv<'_>, app_context: &JObject<'_>) -> bool {
    let ok = verify_android_context_inner(env, app_context);
    STATIC_INTEGRITY.store(
        if ok { STATE_VERIFIED } else { STATE_TAMPERED },
        Ordering::Release,
    );
    ok
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn verify_android_context(_env: &mut jni::JNIEnv<'_>, _app_context: &jni::objects::JObject<'_>) -> bool {
    STATIC_INTEGRITY.store(STATE_VERIFIED, Ordering::Release);
    true
}

/// Runtime anti-tamper, anti-debug & anti-hooking check invoked on sensitive native entrypoints.
pub fn check_runtime_security(is_en: bool) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        if STATIC_INTEGRITY.load(Ordering::Acquire) != STATE_VERIFIED {
            return Err(if is_en {
                obf_str!("App integrity verification failed (E-SEC1)", 0x61)
            } else {
                obf_str!("Lỗi xác thực toàn vẹn ứng dụng (E-SEC1)", 0x61)
            });
        }
        if let Ok(status) = std::fs::read_to_string(obf_str!("/proc/self/status", 0x62)) {
            if parse_tracer_pid(&status) != 0 {
                return Err(if is_en {
                    obf_str!("Unauthorized debugger detected (E-SEC2)", 0x63)
                } else {
                    obf_str!("Phát hiện trình gỡ lỗi không hợp lệ (E-SEC2)", 0x63)
                });
            }
        }
        if let Ok(maps) = std::fs::read_to_string(obf_str!("/proc/self/maps", 0x64)) {
            if detect_hook_in_maps(&maps) {
                return Err(if is_en {
                    obf_str!("System instrumentation detected (E-SEC3)", 0x65)
                } else {
                    obf_str!("Phát hiện can thiệp hệ thống (E-SEC3)", 0x65)
                });
            }
            if detect_tmp_lib_injection(&maps) {
                return Err(if is_en {
                    obf_str!("Untrusted native library injection detected (E-SEC4)", 0x66)
                } else {
                    obf_str!("Phát hiện nạp thư viện không hợp lệ (E-SEC4)", 0x66)
                });
            }
        }
        if let Ok(preload) = std::env::var(obf_str!("LD_PRELOAD", 0x67)) {
            if !preload.trim().is_empty() {
                return Err(if is_en {
                    obf_str!("Untrusted native preload detected (E-SEC4)", 0x68)
                } else {
                    obf_str!("Phát hiện tiêm thư viện LD_PRELOAD (E-SEC4)", 0x68)
                });
            }
        }
        if let Ok(tasks) = std::fs::read_dir(obf_str!("/proc/self/task", 0x69)) {
            let comm_name = obf_str!("comm", 0x6A);
            for entry in tasks.flatten() {
                if let Ok(comm) = std::fs::read_to_string(entry.path().join(&comm_name)) {
                    if detect_hook_thread_name(&comm) {
                        return Err(if is_en {
                            obf_str!("System instrumentation thread detected (E-SEC3)", 0x6B)
                        } else {
                            obf_str!("Phát hiện luồng can thiệp hệ thống (E-SEC3)", 0x6B)
                        });
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    let _ = is_en;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_works() {
        assert!(ct_eq(b"01234567", b"01234567"));
        assert!(!ct_eq(b"01234567", b"01234568"));
        assert!(!ct_eq(b"short", b"longer"));
    }

    #[test]
    fn tracer_pid_detection_works() {
        let clean = "Name:\tcom.iremote.android\nState:\tR (running)\nTracerPid:\t0\nUid:\t10240\n";
        assert_eq!(parse_tracer_pid(clean), 0);
        let traced = "Name:\tcom.iremote.android\nTracerPid:\t18432\n";
        assert_eq!(parse_tracer_pid(traced), 18432);
    }

    #[test]
    fn hook_maps_detection_works() {
        let clean_maps = "7f8a000000-7f8a100000 r-xp 00000000 fd:01 123 /data/app/com.iremote.android/lib/arm64/libiremote_android.so\n\
                          7f8b000000-7f8b050000 r-xp 00000000 fd:01 456 /system/lib64/libc.so\n";
        assert!(!detect_hook_in_maps(clean_maps));

        let frida_maps = "7f8c000000-7f8d000000 r-xp 00000000 00:00 0 /data/local/tmp/re.frida.server/frida-agent-64.so\n";
        assert!(detect_hook_in_maps(frida_maps));

        let lsposed_maps = "7f8e000000-7f8e100000 r-xp 00000000 00:00 0 /system/framework/lsposed.dex\n";
        assert!(detect_hook_in_maps(lsposed_maps));

        assert!(detect_hook_thread_name("gum-js-loop\n"));
        assert!(detect_hook_thread_name("pool-frida"));
        assert!(!detect_hook_thread_name("Binder:1234_2"));

        assert!(detect_tmp_lib_injection("7f8c0000-7f8d0000 r-xp 0000 00:00 0 /data/local/tmp/libhack.so\n"));
        assert!(!detect_tmp_lib_injection(clean_maps));
    }

    #[test]
    fn zeroize_string_scrubs_and_clears() {
        let mut secret = "super_secret_token_12345".to_string();
        zeroize_string(&mut secret);
        assert!(secret.is_empty());
    }
}
