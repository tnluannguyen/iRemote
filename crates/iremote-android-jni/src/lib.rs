//! Hardened Android JNI entrypoint for `iRemote v0.0.5`.
//! Exports ONLY `JNI_OnLoad` / `JNI_OnUnload` via `exports.map` and dynamically binds
//! all native functions with `RegisterNatives` so zero `Java_*` symbols appear in `.dynsym`.

mod api_client;
mod obf;
pub mod platform_crypto;
mod security;
mod stream_bridge;
mod sunshine_client;
mod tunnel;

use api_client::{
    api_connect_session, api_delete_history, api_list_devices, api_list_history_status, api_login,
    build_http_client, discover_local_hosts_android, probe_direct_sunshine_verified_ms,
    set_server_pool_config, HistoryQueryItem,
};
use iremote_proto::{format_device_id, normalize_device_id, AdminRpcRequest, RouteTransport};
use iroh::EndpointAddr;
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jbyte, jfloat, jint, jshort, jstring, JNI_VERSION_1_6};
use jni::{JNIEnv, JavaVM, NativeMethod};
use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use stream_bridge::{
    emit_stream_terminated_with_listener, interrupt_moonlight_connection,
    start_moonlight_connection, stop_moonlight_connection, LiGetHostFeatureFlags,
    LiRequestIdrFrame, LiSendControllerArrivalEvent, LiSendHighResHScrollEvent,
    LiSendHighResScrollEvent, LiSendKeyboardEvent2, LiSendMouseButtonEvent, LiSendMouseMoveEvent,
    LiSendMousePositionEvent, LiSendMultiControllerEvent, LiSendPenEvent, LiSendUtf8TextEvent,
    VIDEO_FORMAT_AV1_MAIN10, VIDEO_FORMAT_AV1_MAIN8, VIDEO_FORMAT_H264, VIDEO_FORMAT_H265,
    VIDEO_FORMAT_H265_MAIN10,
};
use sunshine_client::SunshineHttpClient;
use tokio::runtime::Runtime;
use tokio::sync::Mutex;
use tunnel::{
    bind_endpoint, find_free_local_port_offset, load_or_create_secret_key, start_full_tunnel,
    start_sidecar_channel, ActiveClientTunnel, ClipboardRxCallback,
};

type StreamSetupOutput = (
    sunshine_client::HostServerInfo,
    String,
    [u8; 16],
    [u8; 16],
    i32,
    i32,
    i32,
    i32,
    i32,
    i32,
);

struct ActiveSessionHandle {
    tunnel: Option<Arc<ActiveClientTunnel>>,
    sunshine_host: String,
    port_offset: u16,
    data_dir: PathBuf,
    app_id: i32,
    app_version: String,
    gfe_version: String,
    codec_mode_support: i32,
    width: i32,
    height: i32,
    fps: i32,
    audio_cfg_id: i32,
    surround_info: i32,
    supported_formats: i32,
    is_remote: bool,
    client_refresh_hz: i32,
    is_en: bool,
}

struct CoreRuntime {
    rt: Runtime,
    http: reqwest::Client,
    active: Mutex<Option<ActiveSessionHandle>>,
}

const MOBILE_MIN_BITRATE_MBPS: i32 = 5;
const MOBILE_MAX_BITRATE_MBPS: i32 = 80;

static CORE: OnceCell<CoreRuntime> = OnceCell::new();
static ANDROID_JNI_INIT: OnceCell<()> = OnceCell::new();
static CONNECT_GEN: AtomicU64 = AtomicU64::new(0);

fn core() -> &'static CoreRuntime {
    CORE.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let http = build_http_client().expect("http client");
        CoreRuntime {
            rt,
            http,
            active: Mutex::new(None),
        }
    })
}

#[derive(Serialize)]
struct JsonEnvelope<T: Serialize> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn ok_json<T: Serialize>(data: T) -> String {
    serde_json::to_string(&JsonEnvelope {
        ok: true,
        data: Some(data),
        error: None,
    })
    .unwrap_or_else(|_| r#"{"ok":false,"error":"serialization error"}"#.to_string())
}

fn err_json(msg: impl Into<String>) -> String {
    serde_json::to_string(&JsonEnvelope::<()> {
        ok: false,
        data: None,
        error: Some(msg.into()),
    })
    .unwrap_or_else(|_| r#"{"ok":false,"error":"unknown error"}"#.to_string())
}

fn get_jstring(env: &mut JNIEnv<'_>, s: JString<'_>) -> String {
    if s.is_null() {
        return String::new();
    }
    env.get_string(&s)
        .map(|js| js.into())
        .unwrap_or_default()
}

fn ret_jstring(env: &mut JNIEnv<'_>, s: &str) -> jstring {
    env.new_string(s)
        .map(|j| j.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn default_true_clip() -> bool {
    true
}

#[derive(Deserialize)]
struct StreamConnectRequest {
    access_token: String,
    device_id: String,
    session_password: String,
    same_account_quick_connect: bool,
    data_dir: String,
    bitrate_mbps: i32,
    audio_config: String,
    video_codec: String,
    #[serde(default)]
    video_decoder: String,
    hw_supports_hevc: bool,
    hw_supports_av1: bool,
    #[serde(default)]
    hw_supports_hevc_10bit: bool,
    #[serde(default)]
    hw_supports_av1_10bit: bool,
    #[serde(default)]
    display_supports_hdr10: bool,
    #[serde(default)]
    sw_supports_hevc: bool,
    #[serde(default)]
    sw_supports_av1: bool,
    client_refresh_hz: i32,
    #[serde(default)]
    language: Option<String>,
    #[serde(default = "default_true_clip")]
    enable_clipboard_sync: bool,
    #[serde(default)]
    direct_ip_hint: Option<String>,
    #[serde(default)]
    broadcast_addrs: Vec<String>,
    #[serde(default)]
    account_lan_secret: Option<String>,
    #[serde(default = "default_true_clip")]
    discover_local_devices: bool,
    #[serde(default)]
    local_wifi_subnets: Vec<String>,
    #[serde(default)]
    vpn_active: bool,
    #[serde(default)]
    is_cellular: bool,
}

fn ip_in_cidr_v4(ip: std::net::Ipv4Addr, cidr: &str) -> bool {
    let Some((net_str, prefix_str)) = cidr.trim().split_once('/') else {
        return false;
    };
    let Ok(net_ip) = net_str.trim().parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let Ok(prefix) = prefix_str.trim().parse::<u32>() else {
        return false;
    };
    if prefix == 0 || prefix > 32 {
        return false;
    }
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
    (u32::from(ip) & mask) == (u32::from(net_ip) & mask)
}

/// Returns `true` when Moonlight should use the VPN/WAN-safe `packet_size = 1024 B`
/// (`STREAM_CFG_REMOTE`) instead of `1392 B` (`STREAM_CFG_LOCAL`, which exceeds the
/// 1280 B MTU of WireGuard/NetBird/Tailscale/ZeroTier/OpenVPN and mobile 4G/5G links).
fn should_use_safe_vpn_mtu(
    target_ip: &str,
    route: RouteTransport,
    local_wifi_subnets: &[String],
    vpn_active: bool,
    is_cellular: bool,
) -> bool {
    if route != RouteTransport::LanDirect || is_cellular {
        return true;
    }
    let Ok(v4) = target_ip.trim().parse::<std::net::Ipv4Addr>() else {
        return vpn_active;
    };
    let o = v4.octets();
    // Well-known overlay/mesh VPN address pools (NetBird/Tailscale CGNAT 100.64/10,
    // Radmin 26/8, Hamachi 25/8, VPN fake-IP 198.18/15).
    let is_known_vpn_range = (o[0] == 100 && (o[1] & 0xC0) == 64)
        || o[0] == 26
        || o[0] == 25
        || (o[0] == 198 && (o[1] & 0xFE) == 18);
    if is_known_vpn_range {
        return true;
    }
    if vpn_active {
        // Keep 1392 B only when the target clearly sits on a local Wi-Fi subnet (split-tunnel LAN).
        let in_wifi_lan = local_wifi_subnets.iter().any(|c| ip_in_cidr_v4(v4, c));
        return !in_wifi_lan;
    }
    // Public WAN IP (port-forwarded Internet connection without VPN) also needs safe MTU.
    if !v4.is_private() && !v4.is_link_local() && !v4.is_loopback() {
        return true;
    }
    false
}

struct CallbackListenerGuard {
    jvm: JavaVM,
    listener: Option<GlobalRef>,
}

impl Drop for CallbackListenerGuard {
    fn drop(&mut self) {
        if let Some(g) = self.listener.take() {
            if let Ok(_env) = self.jvm.attach_current_thread() {
                drop(g);
            } else {
                std::mem::forget(g);
            }
        }
    }
}

fn make_clipboard_callback(jvm: JavaVM, listener: GlobalRef) -> ClipboardRxCallback {
    let guard = CallbackListenerGuard {
        jvm,
        listener: Some(listener),
    };
    Arc::new(move |text: String| {
        let Some(ref listener_ref) = guard.listener else {
            return;
        };
        let Ok(mut env) = guard.jvm.attach_current_thread() else {
            return;
        };
        let Ok(jkind) = env.new_string("clipboard_text") else {
            let _ = env.exception_clear();
            return;
        };
        let Ok(jmsg) = env.new_string(&text) else {
            let _ = env.delete_local_ref(jkind);
            let _ = env.exception_clear();
            return;
        };
        let _ = env.call_method(
            listener_ref.as_obj(),
            "onStreamEvent",
            "(Ljava/lang/String;ILjava/lang/String;)V",
            &[
                JValue::Object(&jkind),
                JValue::Int(0),
                JValue::Object(&jmsg),
            ],
        );
        let _ = env.exception_clear();
        let _ = env.delete_local_ref(jkind);
        let _ = env.delete_local_ref(jmsg);
    })
}

#[derive(Serialize)]
struct StreamConnectResult {
    device_id: String,
    device_id_formatted: String,
    host_name: String,
    target_address: String,
    route: RouteTransport,
    is_relay: bool,
    latency_ms: Option<u64>,
    width: u32,
    height: u32,
    fps: u32,
    used_permanent_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    lan_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    netbird_ip: Option<String>,
}

// ============================================================================
// Native Methods Registered Dynamically via RegisterNatives
// ============================================================================

extern "system" fn native_init_android(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    app_context: JObject<'_>,
) {
    if app_context.is_null() {
        return;
    }
    let _ = security::verify_android_context(&mut env, &app_context);
    ANDROID_JNI_INIT.get_or_init(|| {
        let Ok(jvm) = env.get_java_vm() else {
            return;
        };
        let Ok(global_ctx) = env.new_global_ref(app_context) else {
            return;
        };
        let vm_ptr = jvm.get_java_vm_pointer() as *mut c_void;
        let ctx_ptr = global_ctx.as_raw() as *mut c_void;
        // Keep the GlobalRef alive for process lifetime as required by ndk_context / iroh::dns.
        std::mem::forget(global_ctx);
        #[cfg(target_os = "android")]
        unsafe {
            iroh::dns::install_android_jni_context(vm_ptr, ctx_ptr);
        }
        #[cfg(not(target_os = "android"))]
        let _ = (vm_ptr, ctx_ptr);
    });
}

extern "system" fn native_set_server_config(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    relay_enabled: jboolean,
    primary_url: JString<'_>,
    backup_urls_json: JString<'_>,
) {
    let primary = get_jstring(&mut env, primary_url);
    let backups_raw = get_jstring(&mut env, backup_urls_json);
    let backups: Vec<String> = serde_json::from_str(&backups_raw).unwrap_or_default();
    set_server_pool_config(relay_enabled != 0, &primary, backups);
}

extern "system" fn native_clear_session_caches(_env: JNIEnv<'_>, _class: JClass<'_>) {
    let c = core();
    c.rt.block_on(api_client::clear_session_caches());
}

extern "system" fn native_login(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    username: JString<'_>,
    password: JString<'_>,
    totp: JString<'_>,
    language: JString<'_>,
) -> jstring {
    let is_en = get_jstring(&mut env, language) == "en";
    if let Err(msg) = security::check_runtime_security(is_en) {
        return ret_jstring(&mut env, &err_json(msg));
    }
    let u = get_jstring(&mut env, username);
    let mut p = get_jstring(&mut env, password);
    let t = get_jstring(&mut env, totp);
    let totp_opt = if t.trim().is_empty() { None } else { Some(t) };

    let c = core();
    let res = c.rt.block_on(api_login(&c.http, &u, &p, totp_opt, is_en));
    security::zeroize_string(&mut p);
    let out = match res {
        Ok(data) => ok_json(data),
        Err(e) => err_json(format!("{e:#}")),
    };
    ret_jstring(&mut env, &out)
}

extern "system" fn native_list_devices(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    access_token: JString<'_>,
    discover_local: jboolean,
    language: JString<'_>,
) -> jstring {
    let is_en = get_jstring(&mut env, language) == "en";
    if let Err(msg) = security::check_runtime_security(is_en) {
        return ret_jstring(&mut env, &err_json(msg));
    }
    let mut tok = get_jstring(&mut env, access_token);
    let c = core();
    let res = c
        .rt
        .block_on(api_list_devices(&c.http, &tok, discover_local != 0, is_en));
    security::zeroize_string(&mut tok);
    let out = match res {
        Ok(devices) => ok_json(devices),
        Err(e) => err_json(format!("{e:#}")),
    };
    ret_jstring(&mut env, &out)
}

extern "system" fn native_discover_local_hosts(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    broadcasts_json: JString<'_>,
    extra_peers_json: JString<'_>,
) -> jstring {
    if let Err(msg) = security::check_runtime_security(false) {
        return ret_jstring(&mut env, &err_json(msg));
    }
    let b_raw = get_jstring(&mut env, broadcasts_json);
    let e_raw = get_jstring(&mut env, extra_peers_json);
    let broadcasts: Vec<String> = serde_json::from_str(&b_raw).unwrap_or_default();
    let extra_peers: Vec<String> = serde_json::from_str(&e_raw).unwrap_or_default();
    let c = core();
    let list = c.rt.block_on(discover_local_hosts_android(
        &c.http,
        &broadcasts,
        &extra_peers,
        500,
    ));
    let out = ok_json(list);
    ret_jstring(&mut env, &out)
}

extern "system" fn native_list_history_status(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    access_token: JString<'_>,
    discover_local: jboolean,
    items_json: JString<'_>,
) -> jstring {
    if let Err(msg) = security::check_runtime_security(false) {
        return ret_jstring(&mut env, &err_json(msg));
    }
    let mut tok = get_jstring(&mut env, access_token);
    let raw_items = get_jstring(&mut env, items_json);
    let items: Vec<HistoryQueryItem> = serde_json::from_str(&raw_items).unwrap_or_default();
    let tok_opt = if tok.is_empty() { None } else { Some(tok.as_str()) };

    let c = core();
    let res = c.rt.block_on(api_list_history_status(
        &c.http,
        tok_opt,
        discover_local != 0,
        items,
    ));
    security::zeroize_string(&mut tok);
    let out = match res {
        Ok(list) => ok_json(list),
        Err(e) => err_json(format!("{e:#}")),
    };
    ret_jstring(&mut env, &out)
}

extern "system" fn native_delete_history(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    access_token: JString<'_>,
    device_id: JString<'_>,
) -> jstring {
    if let Err(msg) = security::check_runtime_security(false) {
        return ret_jstring(&mut env, &err_json(msg));
    }
    let mut tok = get_jstring(&mut env, access_token);
    let dev = get_jstring(&mut env, device_id);
    let dev_opt = if dev.trim().is_empty() {
        None
    } else {
        Some(dev.as_str())
    };
    let c = core();
    let res = c.rt.block_on(api_delete_history(&c.http, &tok, dev_opt));
    security::zeroize_string(&mut tok);
    let out = match res {
        Ok(()) => ok_json(true),
        Err(e) => err_json(format!("{e:#}")),
    };
    ret_jstring(&mut env, &out)
}

extern "system" fn native_connect_and_stream(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    req_json_j: JString<'_>,
    listener_obj: JObject<'_>,
) -> jstring {
    let mut req_raw = get_jstring(&mut env, req_json_j);
    let req: StreamConnectRequest = match serde_json::from_str(&req_raw) {
        Ok(v) => v,
        Err(e) => {
            security::zeroize_string(&mut req_raw);
            return ret_jstring(&mut env, &err_json(format!("Tham số không hợp lệ: {e}")));
        }
    };
    security::zeroize_string(&mut req_raw);
    let is_en = req.language.as_deref() == Some("en");
    if let Err(msg) = security::check_runtime_security(is_en) {
        return ret_jstring(&mut env, &err_json(msg));
    }
    let Ok(jvm) = env.get_java_vm() else {
        return ret_jstring(
            &mut env,
            &err_json(if is_en {
                "Unable to access JavaVM"
            } else {
                "Không thể truy cập JavaVM"
            }),
        );
    };
    let Ok(jvm_clip) = env.get_java_vm() else {
        return ret_jstring(
            &mut env,
            &err_json(if is_en {
                "Unable to access JavaVM"
            } else {
                "Không thể truy cập JavaVM"
            }),
        );
    };
    let Ok(listener_global) = env.new_global_ref(listener_obj) else {
        return ret_jstring(
            &mut env,
            &err_json(if is_en {
                "Unable to register callback"
            } else {
                "Không thể đăng ký callback"
            }),
        );
    };
    let clip_cb = if req.enable_clipboard_sync {
        Some(make_clipboard_callback(jvm_clip, listener_global.clone()))
    } else {
        None
    };

    let c = core();
    let my_gen = CONNECT_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let out = c.rt.block_on(async move {
        // Disconnect any lingering previous session cleanly first.
        disconnect_active_internal(c).await;
        if CONNECT_GEN.load(Ordering::SeqCst) != my_gen {
            return Err(if is_en { "Connection cancelled." } else { "Đã hủy kết nối." }.to_string());
        }

        let data_dir = PathBuf::from(&req.data_dir);
        let key_path = data_dir.join("iremote-client.key");
        let secret_key = load_or_create_secret_key(&key_path).map_err(|e| {
            log::warn!("load_or_create_secret_key failed: {e}");
            if is_en {
                "Unable to initialize session security key."
            } else {
                "Không thể khởi tạo khóa bảo mật phiên."
            }
            .to_string()
        })?;
        let client_endpoint_id = secret_key.public().to_string();

        let session_resp = api_connect_session(
            &c.http,
            &req.access_token,
            &req.device_id,
            &req.session_password,
            &client_endpoint_id,
            req.same_account_quick_connect,
            req.account_lan_secret.as_deref(),
            req.discover_local_devices,
            req.direct_ip_hint.as_deref(),
            &req.broadcast_addrs,
            is_en,
        )
        .await
        .map_err(|e| format!("{e:#}"))?;
        if CONNECT_GEN.load(Ordering::SeqCst) != my_gen {
            return Err(if is_en { "Connection cancelled." } else { "Đã hủy kết nối." }.to_string());
        }

        let host_addr: EndpointAddr = serde_json::from_str(&session_resp.host_endpoint_addr_json)
            .map_err(|_| {
                if is_en {
                    "Host device is currently offline."
                } else {
                    "Máy Host hiện không trực tuyến."
                }
                .to_string()
            })?;

        // Smart Direct LAN / Mesh VPN probing (0ms overhead when on same LAN or NetBird).
        // Verify host identity / Sunshine /serverinfo XML to avoid RFC1918 IP collisions.
        let mut direct_hit: Option<(String, RouteTransport, u64)> = None;
        if session_resp.lan_ip.is_some() || session_resp.netbird_ip.is_some() {
            if let Some(ref lan_ip) = session_resp.lan_ip {
                if let Some(ms) = probe_direct_sunshine_verified_ms(
                    &c.http,
                    lan_ip,
                    Some(&session_resp.device_id),
                    350,
                )
                .await
                {
                    direct_hit = Some((lan_ip.clone(), RouteTransport::LanDirect, ms));
                }
            }
            if direct_hit.is_none() {
                if let Some(ref mesh_ip) = session_resp.netbird_ip {
                    if let Some(ms) = probe_direct_sunshine_verified_ms(
                        &c.http,
                        mesh_ip,
                        Some(&session_resp.device_id),
                        550,
                    )
                    .await
                    {
                        direct_hit = Some((mesh_ip.clone(), RouteTransport::MeshVpnDirect, ms));
                    }
                }
            }
        }

        let (target_address, route, latency_ms, tunnel_opt, port_offset, is_remote) =
            if let Some((direct_ip, rt_kind, rtt)) = direct_hit {
                let mut sidecar = match bind_endpoint(secret_key.clone(), &session_resp.relay_url, false).await {
                    Ok(ep) => start_sidecar_channel(
                        ep,
                        host_addr.clone(),
                        &session_resp.relay_url,
                        false,
                        &session_resp.session_grant,
                        req.enable_clipboard_sync,
                        clip_cb.clone(),
                    )
                    .await
                    .ok()
                    .map(Arc::new),
                    Err(_) => None,
                };
                // Fallback: if direct QUIC sidecar failed (NAT/firewall), retry via relay-only sidecar
                // when a Relay URL is present.
                if sidecar.is_none() && !session_resp.relay_url.trim().is_empty() {
                    if let Ok(ep) = bind_endpoint(secret_key, &session_resp.relay_url, true).await {
                        sidecar = start_sidecar_channel(
                            ep,
                            host_addr,
                            &session_resp.relay_url,
                            true,
                            &session_resp.session_grant,
                            req.enable_clipboard_sync,
                            clip_cb.clone(),
                        )
                        .await
                        .ok()
                        .map(Arc::new);
                    }
                }
                let use_remote_mtu = should_use_safe_vpn_mtu(
                    &direct_ip,
                    rt_kind,
                    &req.local_wifi_subnets,
                    req.vpn_active,
                    req.is_cellular,
                );
                (direct_ip, rt_kind, Some(rtt), sidecar, 0u16, use_remote_mtu)
            } else {
                let ep = bind_endpoint(secret_key, &session_resp.relay_url, false)
                    .await
                    .map_err(|e| {
                        log::warn!("bind_endpoint failed: {e}");
                        if is_en {
                            "Unable to open QUIC connection. Please check your network."
                        } else {
                            "Không thể mở kết nối QUIC. Vui lòng kiểm tra mạng."
                        }
                        .to_string()
                    })?;
                let port_offset =
                    find_free_local_port_offset(&session_resp.tcp_ports, &session_resp.udp_ports);
                let tun = start_full_tunnel(
                    ep,
                    host_addr,
                    &session_resp.relay_url,
                    false,
                    &session_resp.session_grant,
                    &session_resp.tcp_ports,
                    &session_resp.udp_ports,
                    port_offset,
                    req.enable_clipboard_sync,
                    clip_cb.clone(),
                )
                .await
                .map_err(|e| {
                    log::warn!("start_full_tunnel failed: {e}");
                    if is_en {
                        "Unable to connect to host tunnel. Please check if the host is online."
                    } else {
                        "Kết nối tới máy Host thất bại. Vui lòng kiểm tra máy Host."
                    }
                    .to_string()
                })?;
                let rt_kind = if !tun.is_direct_ip_path() {
                    RouteTransport::IrohRelayOnly
                } else {
                    RouteTransport::IrohDirectP2p
                };
                (
                    "127.0.0.1".to_string(),
                    rt_kind,
                    None,
                    Some(Arc::new(tun)),
                    port_offset,
                    true,
                )
            };

        if CONNECT_GEN.load(Ordering::SeqCst) != my_gen {
            if let Some(t) = tunnel_opt {
                t.disconnect().await;
            }
            return Err(if is_en { "Connection cancelled." } else { "Đã hủy kết nối." }.to_string());
        }

        // Helper closure-style cleanup: wrap post-tunnel steps so ANY error cleanly disconnects tunnel_opt.
        let setup_res: Result<StreamSetupOutput, String> = async {
                // Step 2: Sunshine HTTP/mTLS serverinfo + Zero-PIN auto-pairing via QUIC Admin RPC
                let sc = SunshineHttpClient::new(&target_address, port_offset, &data_dir)
                    .map_err(|e| {
                        log::warn!("SunshineHttpClient::new failed: {e}");
                        if is_en {
                            "Session certificate error. Please try again."
                        } else {
                            "Lỗi chứng chỉ phiên. Vui lòng thử lại."
                        }
                        .to_string()
                    })?;
                let mut info = sc
                    .fetch_server_info()
                    .await
                    .map_err(|e| {
                        log::warn!("fetch_server_info failed: {e}");
                        if is_en {
                            "Unable to connect to iShine on the host device."
                        } else {
                            "Không thể kết nối nhân iShine trên máy Host."
                        }
                        .to_string()
                    })?;

                if CONNECT_GEN.load(Ordering::SeqCst) != my_gen {
                    return Err(if is_en { "Connection cancelled." } else { "Đã hủy kết nối." }.to_string());
                }

                if !info.paired {
                    let Some(tun_for_pin) = tunnel_opt.clone() else {
                        return Err(if is_en {
                            "Unable to open auto-pairing channel to host. Please check your network and try again."
                        } else {
                            "Không thể mở kênh ghép đôi tự động tới máy Host. Vui lòng kiểm tra mạng và thử lại."
                        }
                        .to_string());
                    };
                    let rt_handle = tokio::runtime::Handle::current();
                    let active_pin_handle: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>> =
                        Arc::new(std::sync::Mutex::new(None));
                    let pin_gen = Arc::new(AtomicU64::new(0));
                    let handle_ref = Arc::clone(&active_pin_handle);
                    let pin_gen_ref = Arc::clone(&pin_gen);

                    let pair_res = sc
                        .auto_pair(|pin| {
                            if let Ok(mut g) = handle_ref.lock() {
                                if let Some(prev) = g.take() {
                                    prev.abort();
                                }
                            }
                            let cur_pin_gen = pin_gen_ref.fetch_add(1, Ordering::SeqCst) + 1;
                            let tun = Arc::clone(&tun_for_pin);
                            let pin_owned = pin.to_string();
                            let pgen = Arc::clone(&pin_gen_ref);
                            let h = rt_handle.spawn(async move {
                                if pin_owned != "__CLEAR__" {
                                    tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                                }
                                if pgen.load(Ordering::SeqCst) != cur_pin_gen {
                                    return;
                                }
                                let _ = tun
                                    .call_admin_rpc(AdminRpcRequest::AutoPairPin {
                                        pin: pin_owned,
                                        client_name: "iRemote".to_string(),
                                    })
                                    .await;
                            });
                            if let Ok(mut g) = handle_ref.lock() {
                                *g = Some(h);
                            }
                        })
                        .await;
                    if let Ok(mut g) = active_pin_handle.lock() {
                        if let Some(prev) = g.take() {
                            prev.abort();
                        }
                    }
                    pair_res.map_err(|e| {
                        log::warn!("auto_pair failed: {e}");
                        if is_en {
                            "Auto-pairing with host failed. Please try again."
                        } else {
                            "Ghép đôi tự động thất bại. Vui lòng thử lại."
                        }
                        .to_string()
                    })?;

                    info = sc
                        .fetch_server_info()
                        .await
                        .map_err(|e| {
                            log::warn!("fetch_server_info after pairing failed: {e}");
                            if is_en {
                                "Failed to read host info after pairing."
                            } else {
                                "Đọc thông tin Host sau ghép đôi thất bại."
                            }
                            .to_string()
                        })?;
                }

                if CONNECT_GEN.load(Ordering::SeqCst) != my_gen {
                    return Err(if is_en { "Connection cancelled." } else { "Đã hủy kết nối." }.to_string());
                }

                let app_id = sc
                    .find_desktop_app_id(is_en)
                    .await
                    .map_err(|e| format!("{e}"))?;

                let ri_key: [u8; 16] = rand::random();
                let ri_key_id: u32 = rand::random();
                let mut ri_iv = [0u8; 16];
                ri_iv[0..4].copy_from_slice(&ri_key_id.to_be_bytes());

                let audio_cfg_id = match req.audio_config.as_str() {
                    "5.1" => 1,
                    "7.1" => 2,
                    _ => 0,
                };
                let surround_info = match audio_cfg_id {
                    1 => (0x3F << 16) | 6,
                    2 => (0x63F << 16) | 8,
                    _ => (0x3 << 16) | 2,
                };

                let vdd = &session_resp.virtual_display;
                let width = vdd.width.clamp(800, 3840) as i32;
                let height = vdd.height.clamp(600, 2160) as i32;
                let fps = vdd.refresh_rate.clamp(30, 240) as i32;

                let rtsp_url = sc
                    .launch_or_resume(
                        app_id,
                        info.current_game,
                        width,
                        height,
                        fps,
                        surround_info,
                        &ri_key,
                        ri_key_id,
                        port_offset,
                        is_en,
                    )
                    .await
                    .map_err(|e| format!("{e}"))?;

                Ok((info, rtsp_url, ri_key, ri_iv, audio_cfg_id, width, height, fps, app_id, surround_info))
            }
            .await;

        let (info, rtsp_url, ri_key, ri_iv, audio_cfg_id, width, height, fps, app_id, surround_info) = match setup_res {
            Ok(v) => v,
            Err(err) => {
                if let Some(t) = tunnel_opt {
                    t.disconnect().await;
                }
                return Err(err);
            }
        };

        if CONNECT_GEN.load(Ordering::SeqCst) != my_gen {
            if let Ok(sc) = SunshineHttpClient::new(&target_address, port_offset, &data_dir) {
                sc.cancel_session().await;
            }
            if let Some(t) = tunnel_opt {
                t.disconnect().await;
            }
            return Err(if is_en { "Connection cancelled." } else { "Đã hủy kết nối." }.to_string());
        }

        // Build supported video formats mask respecting user decoder/codec preference + verified HW/SW probes.
        // Only advertise 10-bit MAIN10 profiles when Host VDD HDR10 AND Android display HDR10 are both active
        // so SDR sessions stay on ultra-low-latency 8-bit 4:2:0 HW decode.
        let use_sw = req.video_decoder.eq_ignore_ascii_case("software");
        let allow_hdr10 = session_resp.virtual_display.hdr_enabled
            && req.display_supports_hdr10
            && !use_sw;
        let can_hevc = if use_sw {
            req.sw_supports_hevc || req.hw_supports_hevc
        } else {
            req.hw_supports_hevc
        };
        let can_av1 = if use_sw {
            req.sw_supports_av1 || req.hw_supports_av1
        } else {
            req.hw_supports_av1
        };
        let supported_formats = match req.video_codec.as_str() {
            "H.264" => VIDEO_FORMAT_H264,
            "HEVC" => {
                if can_hevc {
                    let mut m = VIDEO_FORMAT_H265 | VIDEO_FORMAT_H264;
                    if allow_hdr10 && req.hw_supports_hevc_10bit {
                        m |= VIDEO_FORMAT_H265_MAIN10;
                    }
                    m
                } else {
                    VIDEO_FORMAT_H264
                }
            }
            "AV1" => {
                let mut m = VIDEO_FORMAT_H264;
                if can_hevc {
                    m |= VIDEO_FORMAT_H265;
                    if allow_hdr10 && req.hw_supports_hevc_10bit {
                        m |= VIDEO_FORMAT_H265_MAIN10;
                    }
                }
                if can_av1 {
                    m |= VIDEO_FORMAT_AV1_MAIN8;
                    if allow_hdr10 && req.hw_supports_av1_10bit {
                        m |= VIDEO_FORMAT_AV1_MAIN10;
                    }
                }
                m
            }
            _ => {
                // Auto: prefer HEVC/AV1 HW when probed as low-latency hardware on this chip, fallback H.264
                let mut mask = VIDEO_FORMAT_H264;
                if can_hevc {
                    mask |= VIDEO_FORMAT_H265;
                    if allow_hdr10 && req.hw_supports_hevc_10bit {
                        mask |= VIDEO_FORMAT_H265_MAIN10;
                    }
                }
                if can_av1 {
                    mask |= VIDEO_FORMAT_AV1_MAIN8;
                    if allow_hdr10 && req.hw_supports_av1_10bit {
                        mask |= VIDEO_FORMAT_AV1_MAIN10;
                    }
                }
                mask
            }
        };

        let bitrate_kbps = req
            .bitrate_mbps
            .clamp(MOBILE_MIN_BITRATE_MBPS, MOBILE_MAX_BITRATE_MBPS)
            * 1000;
        let target_clone = target_address.clone();
        let app_ver = info.app_version.clone();
        let gfe_ver = info.gfe_version.clone();
        let codec_sup = info.codec_mode_support;
        let refresh_hz = req.client_refresh_hz;

        let start_res = tokio::task::spawn_blocking(move || {
            start_moonlight_connection(
                jvm,
                listener_global,
                &target_clone,
                &app_ver,
                &gfe_ver,
                &rtsp_url,
                codec_sup,
                width,
                height,
                fps,
                bitrate_kbps,
                audio_cfg_id,
                supported_formats,
                is_remote,
                port_offset,
                refresh_hz,
                ri_key,
                ri_iv,
                is_en,
            )
        })
        .await
        .map_err(|e| {
            if is_en {
                format!("Stream thread error: {e}")
            } else {
                format!("Lỗi luồng stream: {e}")
            }
        })?;

        if let Err(e) = start_res {
            if let Ok(sc) = SunshineHttpClient::new(&target_address, port_offset, &data_dir) {
                sc.cancel_session().await;
            }
            if let Some(t) = tunnel_opt {
                t.disconnect().await;
            }
            return Err(e);
        }

        // Atomic generation check + commit under active lock to eliminate TOCTOU with native_disconnect.
        let cancelled_during_start = {
            let mut guard = c.active.lock().await;
            if CONNECT_GEN.load(Ordering::SeqCst) != my_gen {
                true
            } else {
                *guard = Some(ActiveSessionHandle {
                    tunnel: tunnel_opt.clone(),
                    sunshine_host: target_address.clone(),
                    port_offset,
                    data_dir: data_dir.clone(),
                    app_id,
                    app_version: info.app_version,
                    gfe_version: info.gfe_version,
                    codec_mode_support: info.codec_mode_support,
                    width,
                    height,
                    fps,
                    audio_cfg_id,
                    surround_info,
                    supported_formats,
                    is_remote,
                    client_refresh_hz: req.client_refresh_hz,
                    is_en,
                });
                false
            }
        };
        if cancelled_during_start {
            let _ = tokio::task::spawn_blocking(stop_moonlight_connection).await;
            if let Ok(sc) = SunshineHttpClient::new(&target_address, port_offset, &data_dir) {
                sc.cancel_session().await;
            }
            if let Some(t) = tunnel_opt {
                t.disconnect().await;
            }
            return Err(if is_en { "Connection cancelled." } else { "Đã hủy kết nối." }.to_string());
        }

        let clean_id = normalize_device_id(&session_resp.device_id);
        Ok::<StreamConnectResult, String>(StreamConnectResult {
            device_id_formatted: format_device_id(&clean_id),
            device_id: clean_id,
            host_name: session_resp.host_name,
            target_address,
            is_relay: matches!(route, RouteTransport::IrohRelayOnly),
            route,
            latency_ms,
            width: width as u32,
            height: height as u32,
            fps: fps as u32,
            used_permanent_password: session_resp.used_permanent_password,
            lan_ip: session_resp.lan_ip,
            netbird_ip: session_resp.netbird_ip,
        })
    });

    let json = match out {
        Ok(res) => ok_json(res),
        Err(msg) => err_json(msg),
    };
    ret_jstring(&mut env, &json)
}

async fn disconnect_active_internal(c: &CoreRuntime) {
    let prev = c.active.lock().await.take();
    let _ = tokio::task::spawn_blocking(stop_moonlight_connection).await;
    if let Some(sess) = prev {
        // Always send /cancel so Host iShine hides virtual display cleanly on disconnect.
        if let Ok(sc) =
            SunshineHttpClient::new(&sess.sunshine_host, sess.port_offset, &sess.data_dir)
        {
            sc.cancel_session().await;
        }
        if let Some(t) = sess.tunnel {
            t.disconnect().await;
        }
    }
}

extern "system" fn native_disconnect(_env: JNIEnv<'_>, _class: JClass<'_>) {
    // Bump CONNECT_GEN and interrupt Moonlight immediately so any in-flight connect aborts cleanly.
    CONNECT_GEN.fetch_add(1, Ordering::SeqCst);
    interrupt_moonlight_connection();
    let c = core();
    c.rt.block_on(disconnect_active_internal(c));
}

extern "system" fn native_request_idr(_env: JNIEnv<'_>, _class: JClass<'_>) {
    unsafe { LiRequestIdrFrame() };
}

extern "system" fn native_host_feature_flags(_env: JNIEnv<'_>, _class: JClass<'_>) -> jint {
    unsafe { LiGetHostFeatureFlags() as jint }
}

extern "system" fn native_get_host_metrics(_env: JNIEnv<'_>, _class: JClass<'_>) -> jint {
    let c = core();
    c.rt.block_on(async move {
        let tun_opt = {
            let guard = c.active.lock().await;
            guard.as_ref().and_then(|s| s.tunnel.clone())
        };
        let Some(tun) = tun_opt else {
            return -1;
        };
        match tun.fetch_host_metrics().await {
            Some(m) => (((m.cpu_percent as i32) & 0xFF) << 8) | ((m.ram_percent as i32) & 0xFF),
            None => -1,
        }
    })
}

extern "system" fn native_gather_windows(_env: JNIEnv<'_>, _class: JClass<'_>) -> jint {
    let c = core();
    c.rt.block_on(async move {
        let tun_opt = {
            let guard = c.active.lock().await;
            guard.as_ref().and_then(|s| s.tunnel.clone())
        };
        let Some(tun) = tun_opt else {
            return -1;
        };
        match tun.call_admin_rpc(AdminRpcRequest::GatherWindows).await {
            Ok(resp) if resp.ok => resp
                .data
                .get("moved")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as jint,
            _ => -1,
        }
    })
}

extern "system" fn native_update_session_bitrate(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    bitrate_mbps: jint,
    listener_obj: JObject<'_>,
) -> jstring {
    if let Err(msg) = security::check_runtime_security(false) {
        return ret_jstring(&mut env, &err_json(msg));
    }
    let Ok(jvm) = env.get_java_vm() else {
        return ret_jstring(&mut env, &err_json("Unable to access JavaVM"));
    };
    let Ok(jvm_err) = env.get_java_vm() else {
        return ret_jstring(&mut env, &err_json("Unable to access JavaVM"));
    };
    let Ok(listener_global) = env.new_global_ref(listener_obj) else {
        return ret_jstring(&mut env, &err_json("Unable to register callback"));
    };
    let listener_err = listener_global.clone();
    let c = core();
    let gen_snap = CONNECT_GEN.load(Ordering::SeqCst);
    let clamped_mbps = bitrate_mbps.clamp(MOBILE_MIN_BITRATE_MBPS, MOBILE_MAX_BITRATE_MBPS);
    let res = c.rt.block_on(async move {
        let snap = {
            let guard = c.active.lock().await;
            let Some(s) = guard.as_ref() else {
                return Err("No active stream session".to_string());
            };
            (
                s.sunshine_host.clone(),
                s.port_offset,
                s.data_dir.clone(),
                s.app_id,
                s.app_version.clone(),
                s.gfe_version.clone(),
                s.codec_mode_support,
                s.width,
                s.height,
                s.fps,
                s.audio_cfg_id,
                s.surround_info,
                s.supported_formats,
                s.is_remote,
                s.client_refresh_hz,
                s.is_en,
            )
        };
        let (
            host,
            port_offset,
            data_dir,
            app_id,
            app_ver,
            gfe_ver,
            codec_sup,
            width,
            height,
            fps,
            audio_cfg_id,
            surround_info,
            supported_formats,
            is_remote,
            refresh_hz,
            is_en,
        ) = snap;

        // Clean in-place /resume without /cancel and without closing QUIC tunnel or Host VDD!
        let _ = tokio::task::spawn_blocking(stop_moonlight_connection).await;
        if CONNECT_GEN.load(Ordering::SeqCst) != gen_snap {
            return Err(if is_en { "Session ended" } else { "Phiên đã kết thúc" }.to_string());
        }

        let restart_res: Result<(), String> = async {
            let sc = SunshineHttpClient::new(&host, port_offset, &data_dir).map_err(|e| {
                if is_en {
                    format!("Certificate error: {e}")
                } else {
                    format!("Lỗi chứng chỉ: {e}")
                }
            })?;
            let ri_key: [u8; 16] = rand::random();
            let ri_key_id: u32 = rand::random();
            let mut ri_iv = [0u8; 16];
            ri_iv[0..4].copy_from_slice(&ri_key_id.to_be_bytes());

            // Wait briefly for Sunshine Host async encoder teardown (~35-100ms) before issuing /resume or /launch.
            tokio::time::sleep(std::time::Duration::from_millis(160)).await;
            if CONNECT_GEN.load(Ordering::SeqCst) != gen_snap {
                return Err(if is_en { "Session ended" } else { "Phiên đã kết thúc" }.to_string());
            }

            let mut rtsp_url = String::new();
            let mut last_launch_err: Option<String> = None;
            for attempt in 0..2 {
                let current_game = match sc.fetch_server_info().await {
                    Ok(info) => info.current_game,
                    Err(_) => app_id,
                };
                match sc
                    .launch_or_resume(
                        app_id,
                        current_game,
                        width,
                        height,
                        fps,
                        surround_info,
                        &ri_key,
                        ri_key_id,
                        port_offset,
                        is_en,
                    )
                    .await
                {
                    Ok(url) => {
                        rtsp_url = url;
                        last_launch_err = None;
                        break;
                    }
                    Err(e) => {
                        last_launch_err = Some(format!("{e}"));
                        if attempt == 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        }
                    }
                }
            }
            if let Some(err) = last_launch_err {
                return Err(err);
            }
            if CONNECT_GEN.load(Ordering::SeqCst) != gen_snap {
                return Err(if is_en { "Session ended" } else { "Phiên đã kết thúc" }.to_string());
            }

            let bitrate_kbps = clamped_mbps * 1000;
            tokio::task::spawn_blocking(move || {
                start_moonlight_connection(
                    jvm,
                    listener_global,
                    &host,
                    &app_ver,
                    &gfe_ver,
                    &rtsp_url,
                    codec_sup,
                    width,
                    height,
                    fps,
                    bitrate_kbps,
                    audio_cfg_id,
                    supported_formats,
                    is_remote,
                    port_offset,
                    refresh_hz,
                    ri_key,
                    ri_iv,
                    is_en,
                )
            })
            .await
            .map_err(|e| {
                if is_en {
                    format!("Failed to update stream: {e}")
                } else {
                    format!("Lỗi cập nhật luồng: {e}")
                }
            })??;
            Ok(())
        }
        .await;

        if let Err(err) = restart_res {
            // Stream was already stopped above: tear down cleanly & notify UI if disconnect wasn't already initiated.
            if CONNECT_GEN.load(Ordering::SeqCst) == gen_snap {
                disconnect_active_internal(c).await;
                emit_stream_terminated_with_listener(&jvm_err, &listener_err, -1);
            }
            return Err(err);
        }

        // Re-check CONNECT_GEN under active lock in case native_disconnect raced with LiStartConnection.
        let ended_during_resume = {
            let guard = c.active.lock().await;
            CONNECT_GEN.load(Ordering::SeqCst) != gen_snap || guard.is_none()
        };
        if ended_during_resume {
            let _ = tokio::task::spawn_blocking(stop_moonlight_connection).await;
            return Err(if is_en { "Session ended" } else { "Phiên đã kết thúc" }.to_string());
        }

        Ok::<i32, String>(clamped_mbps)
    });
    let json = match res {
        Ok(mbps) => ok_json(mbps),
        Err(msg) => err_json(msg),
    };
    ret_jstring(&mut env, &json)
}

extern "system" fn native_send_clipboard_text(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    let s = get_jstring(&mut env, text);
    if s.is_empty() {
        return;
    }
    let c = core();
    c.rt.block_on(async move {
        let guard = c.active.lock().await;
        if let Some(ref sess) = *guard {
            if let Some(ref tun) = sess.tunnel {
                tun.send_clipboard_text(s);
            }
        }
    });
}

// ==================== INPUT BRIDGE ====================

extern "system" fn native_send_mouse_move(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    dx: jshort,
    dy: jshort,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    unsafe {
        let _ = LiSendMouseMoveEvent(dx, dy);
    }
}

extern "system" fn native_send_mouse_position(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    x: jshort,
    y: jshort,
    ref_w: jshort,
    ref_h: jshort,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    unsafe {
        let _ = LiSendMousePositionEvent(x, y, ref_w, ref_h);
    }
}

extern "system" fn native_send_mouse_button(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    action: jbyte,
    button: jint,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    unsafe {
        let _ = LiSendMouseButtonEvent(action as std::os::raw::c_char, button);
    }
}

extern "system" fn native_send_scroll(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    amount: jshort,
    horizontal: jboolean,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    unsafe {
        if horizontal != 0 {
            let _ = LiSendHighResHScrollEvent(amount);
        } else {
            let _ = LiSendHighResScrollEvent(amount);
        }
    }
}

extern "system" fn native_send_key(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    key_code: jshort,
    key_action: jbyte,
    modifiers: jbyte,
    flags: jbyte,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    unsafe {
        let _ = LiSendKeyboardEvent2(
            key_code,
            key_action as std::os::raw::c_char,
            modifiers as std::os::raw::c_char,
            flags as std::os::raw::c_char,
        );
    }
}

extern "system" fn native_send_utf8_text(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    let s = get_jstring(&mut env, text);
    if s.is_empty() {
        return;
    }
    let bytes = s.as_bytes();
    unsafe {
        let _ = LiSendUtf8TextEvent(bytes.as_ptr() as *const std::os::raw::c_char, bytes.len() as u32);
    }
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_send_pen(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    event_type: jint,
    tool_type: jint,
    pen_buttons: jint,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
    major: jfloat,
    minor: jfloat,
    rotation: jint,
    tilt: jint,
) -> jint {
    if stream_bridge::is_stream_stopping() {
        return 0;
    }
    unsafe {
        LiSendPenEvent(
            event_type as u8,
            tool_type as u8,
            pen_buttons as u8,
            x,
            y,
            pressure,
            major,
            minor,
            rotation as u16,
            tilt as u8,
        )
    }
}

extern "system" fn native_send_controller_arrival(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    controller_num: jint,
    active_mask: jint,
    ctype: jint,
    supported_buttons: jint,
    capabilities: jint,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    unsafe {
        let _ = LiSendControllerArrivalEvent(
            controller_num as u8,
            active_mask as u16,
            ctype as u8,
            supported_buttons as u32,
            capabilities as u16,
        );
    }
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_send_controller(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    controller_num: jint,
    active_mask: jint,
    button_flags: jint,
    left_trigger: jint,
    right_trigger: jint,
    lx: jshort,
    ly: jshort,
    rx: jshort,
    ry: jshort,
) {
    if stream_bridge::is_stream_stopping() {
        return;
    }
    unsafe {
        let _ = LiSendMultiControllerEvent(
            controller_num as u8,
            active_mask as u16,
            button_flags,
            left_trigger.clamp(0, 255) as u8,
            right_trigger.clamp(0, 255) as u8,
            lx,
            ly,
            rx,
            ry,
        );
    }
}

// ============================================================================
// JNI_OnLoad — Dynamic RegisterNatives (ZERO Java_* exports in .dynsym!)
// ============================================================================

/// # Safety
/// Invoked by the Android ART/JVM when loading `libiremote_android.so`.
#[no_mangle]
pub unsafe extern "system" fn JNI_OnLoad(vm: *mut jni::sys::JavaVM, _reserved: *mut c_void) -> jint {
    #[cfg(target_os = "android")]
    {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Warn)
                .with_tag("iRemoteCore"),
        );
    }

    let Ok(jvm) = JavaVM::from_raw(vm) else {
        return -1;
    };
    let Ok(mut env) = jvm.get_env() else {
        return -1;
    };

    // Obfuscated target class path so class name isn't plaintext in .rodata
    let cls_path = obf_str!("com/iremote/android/core/NativeCore", 0x4E);
    let Ok(cls) = env.find_class(&cls_path) else {
        return -1;
    };

    let methods = [
        NativeMethod {
            name: "nInitAndroid".into(),
            sig: "(Landroid/content/Context;)V".into(),
            fn_ptr: native_init_android as *mut c_void,
        },
        NativeMethod {
            name: "nSetServerConfig".into(),
            sig: "(ZLjava/lang/String;Ljava/lang/String;)V".into(),
            fn_ptr: native_set_server_config as *mut c_void,
        },
        NativeMethod {
            name: "nClearSessionCaches".into(),
            sig: "()V".into(),
            fn_ptr: native_clear_session_caches as *mut c_void,
        },
        NativeMethod {
            name: "nLogin".into(),
            sig: "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;".into(),
            fn_ptr: native_login as *mut c_void,
        },
        NativeMethod {
            name: "nListDevices".into(),
            sig: "(Ljava/lang/String;ZLjava/lang/String;)Ljava/lang/String;".into(),
            fn_ptr: native_list_devices as *mut c_void,
        },
        NativeMethod {
            name: "nDiscoverLocalHosts".into(),
            sig: "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;".into(),
            fn_ptr: native_discover_local_hosts as *mut c_void,
        },
        NativeMethod {
            name: "nListHistoryStatus".into(),
            sig: "(Ljava/lang/String;ZLjava/lang/String;)Ljava/lang/String;".into(),
            fn_ptr: native_list_history_status as *mut c_void,
        },
        NativeMethod {
            name: "nDeleteHistory".into(),
            sig: "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;".into(),
            fn_ptr: native_delete_history as *mut c_void,
        },
        NativeMethod {
            name: "nConnectAndStream".into(),
            sig: "(Ljava/lang/String;Lcom/iremote/android/core/StreamEventListener;)Ljava/lang/String;".into(),
            fn_ptr: native_connect_and_stream as *mut c_void,
        },
        NativeMethod {
            name: "nDisconnect".into(),
            sig: "()V".into(),
            fn_ptr: native_disconnect as *mut c_void,
        },
        NativeMethod {
            name: "nRequestIdr".into(),
            sig: "()V".into(),
            fn_ptr: native_request_idr as *mut c_void,
        },
        NativeMethod {
            name: "nHostFeatureFlags".into(),
            sig: "()I".into(),
            fn_ptr: native_host_feature_flags as *mut c_void,
        },
        NativeMethod {
            name: "nGetHostMetrics".into(),
            sig: "()I".into(),
            fn_ptr: native_get_host_metrics as *mut c_void,
        },
        NativeMethod {
            name: "nGatherWindows".into(),
            sig: "()I".into(),
            fn_ptr: native_gather_windows as *mut c_void,
        },
        NativeMethod {
            name: "nUpdateSessionBitrate".into(),
            sig: "(ILcom/iremote/android/core/StreamEventListener;)Ljava/lang/String;".into(),
            fn_ptr: native_update_session_bitrate as *mut c_void,
        },
        NativeMethod {
            name: "nSendMouseMove".into(),
            sig: "(SS)V".into(),
            fn_ptr: native_send_mouse_move as *mut c_void,
        },
        NativeMethod {
            name: "nSendMousePosition".into(),
            sig: "(SSSS)V".into(),
            fn_ptr: native_send_mouse_position as *mut c_void,
        },
        NativeMethod {
            name: "nSendMouseButton".into(),
            sig: "(BI)V".into(),
            fn_ptr: native_send_mouse_button as *mut c_void,
        },
        NativeMethod {
            name: "nSendScroll".into(),
            sig: "(SZ)V".into(),
            fn_ptr: native_send_scroll as *mut c_void,
        },
        NativeMethod {
            name: "nSendKey".into(),
            sig: "(SBBB)V".into(),
            fn_ptr: native_send_key as *mut c_void,
        },
        NativeMethod {
            name: "nSendUtf8Text".into(),
            sig: "(Ljava/lang/String;)V".into(),
            fn_ptr: native_send_utf8_text as *mut c_void,
        },
        NativeMethod {
            name: "nSendPen".into(),
            sig: "(IIIFFFFFII)I".into(),
            fn_ptr: native_send_pen as *mut c_void,
        },
        NativeMethod {
            name: "nSendControllerArrival".into(),
            sig: "(IIIII)V".into(),
            fn_ptr: native_send_controller_arrival as *mut c_void,
        },
        NativeMethod {
            name: "nSendController".into(),
            sig: "(IIIIISSSS)V".into(),
            fn_ptr: native_send_controller as *mut c_void,
        },
        NativeMethod {
            name: "nSendClipboardText".into(),
            sig: "(Ljava/lang/String;)V".into(),
            fn_ptr: native_send_clipboard_text as *mut c_void,
        },
    ];

    if env.register_native_methods(&cls, &methods).is_err() {
        return -1;
    }

    // Install default ring crypto provider once for rustls.
    let _ = rustls::crypto::ring::default_provider().install_default();

    JNI_VERSION_1_6
}

/// # Safety
/// Invoked by the Android ART/JVM when unloading `libiremote_android.so`.
#[no_mangle]
pub unsafe extern "system" fn JNI_OnUnload(_vm: *mut jni::sys::JavaVM, _reserved: *mut c_void) {
    stop_moonlight_connection();
}

#[cfg(test)]
mod mtu_tests {
    use super::*;

    #[test]
    fn lan_direct_wifi_uses_full_mtu() {
        let wifi = vec!["192.168.1.243/24".to_string()];
        assert!(!should_use_safe_vpn_mtu("192.168.1.21", RouteTransport::LanDirect, &wifi, false, false));
        // Split-tunnel LAN target while VPN is active still keeps 1392 B
        assert!(!should_use_safe_vpn_mtu("192.168.1.21", RouteTransport::LanDirect, &wifi, true, false));
    }

    #[test]
    fn vpn_and_cellular_use_safe_1024_mtu() {
        let wifi = vec!["192.168.1.243/24".to_string()];
        // NetBird / Tailscale CGNAT (even if typed manually or via MeshVpnDirect)
        assert!(should_use_safe_vpn_mtu("100.64.0.10", RouteTransport::MeshVpnDirect, &wifi, true, false));
        assert!(should_use_safe_vpn_mtu("100.101.20.30", RouteTransport::LanDirect, &wifi, false, false));
        // ZeroTier / WireGuard / OpenVPN on another private subnet while VPN active
        assert!(should_use_safe_vpn_mtu("10.147.17.5", RouteTransport::LanDirect, &wifi, true, false));
        assert!(should_use_safe_vpn_mtu("192.168.192.10", RouteTransport::LanDirect, &wifi, true, false));
        // Radmin VPN 26.0.0.0/8
        assert!(should_use_safe_vpn_mtu("26.12.34.56", RouteTransport::LanDirect, &wifi, true, false));
        // Cellular 4G/5G
        assert!(should_use_safe_vpn_mtu("192.168.1.21", RouteTransport::LanDirect, &[], false, true));
        // Public WAN IP
        assert!(should_use_safe_vpn_mtu("203.0.113.10", RouteTransport::LanDirect, &wifi, false, false));
    }
}
