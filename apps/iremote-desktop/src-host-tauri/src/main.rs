#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod tray_icons;

use anyhow::Result;
use iremote_proto::{
    format_device_id, HeartbeatHostRequest, LoginRequest, LoginResponse, PasswordMode,
    RegisterHostRequest, RegisterHostResponse, UpdateHostPasswordsRequest, VirtualDisplayConfig,
    DEFAULT_TCP_PORTS, DEFAULT_UDP_PORTS,
};
use iremote_tunnel::sunshine::{
    self, SunshineCredentials, SunshineHostSettings,
};
use iremote_tunnel::{
    bind_endpoint, load_or_create_secret_key, run_host_server, server_pool, standalone, sysinfo,
    vdd, HostTunnelConfig,
};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{watch, Mutex, RwLock};
use tracing::{info, warn};
use tray_icons::{render_tray_icon, TrayStatus};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const AUTOSTART_NAME: &str = "iShine";
const PASSWORD_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789abcdefghjkmnpqrstuvwxyz";

fn generate_readable_password(len: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| PASSWORD_ALPHABET[rng.gen_range(0..PASSWORD_ALPHABET.len())] as char)
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct HostAppPrefs {
    theme: String,
    language: String,
    auto_start: bool,
    password_mode: PasswordMode,
    #[serde(default)]
    has_permanent_password: bool,
    virtual_display: VirtualDisplayConfig,
    sunshine: SunshineHostSettings,
    #[serde(default)]
    relay_enabled: bool,
    #[serde(default)]
    relay_server_url: String,
    #[serde(default)]
    relay_backup_servers: Vec<String>,
}

impl Default for HostAppPrefs {
    fn default() -> Self {
        Self {
            theme: "light".to_string(),
            language: "vi".to_string(),
            auto_start: true,
            password_mode: PasswordMode::Both,
            has_permanent_password: false,
            virtual_display: vdd::load_saved_vdd_config(),
            sunshine: sunshine::read_sunshine_host_settings(),
            relay_enabled: false,
            relay_server_url: String::new(),
            relay_backup_servers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedSession {
    username: String,
    access_token: String,
    #[serde(default)]
    server_tokens: HashMap<String, String>,
    #[serde(default)]
    account_lan_secret: Option<String>,
}

impl SavedSession {
    fn token_for_server(&self, server_url: &str) -> Option<String> {
        let norm = server_pool::normalize_server_url(server_url)
            .unwrap_or_else(|| server_url.trim_end_matches('/').to_string());
        if let Some((_, tok)) = self
            .server_tokens
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&norm))
        {
            if !tok.is_empty() {
                return Some(tok.clone());
            }
        }
        if !self.access_token.is_empty() {
            return Some(self.access_token.clone());
        }
        None
    }

    fn set_token_for_server(&mut self, server_url: &str, token: String) {
        let norm = server_pool::normalize_server_url(server_url)
            .unwrap_or_else(|| server_url.trim_end_matches('/').to_string());
        self.server_tokens.insert(norm, token);
    }
}

fn local_perm_password_path() -> PathBuf {
    sysinfo::app_data_dir().join("ishine_perm_pw.dat")
}

fn load_local_permanent_password() -> Option<String> {
    let raw = std::fs::read_to_string(local_perm_password_path()).ok()?;
    let dec = sysinfo::dpapi_unprotect_str(raw.trim())?;
    if dec.trim().is_empty() {
        None
    } else {
        Some(dec)
    }
}

fn save_local_permanent_password(pw: Option<&str>) {
    let p = local_perm_password_path();
    match pw {
        Some(plain) if !plain.trim().is_empty() => {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(enc) = sysinfo::dpapi_protect_str(plain.trim()) {
                let _ = std::fs::write(&p, enc);
            }
        }
        _ => {
            let _ = std::fs::remove_file(&p);
        }
    }
}

fn host_prefs_path() -> PathBuf {
    sysinfo::app_data_dir().join("ishine_prefs.json")
}

fn legacy_host_prefs_path() -> PathBuf {
    sysinfo::app_data_dir().join("ihostr_prefs.json")
}

fn host_session_path() -> PathBuf {
    sysinfo::app_data_dir().join("ishine_session.json")
}

fn legacy_host_session_path() -> PathBuf {
    sysinfo::app_data_dir().join("ihostr_session.json")
}

fn host_secret_path() -> PathBuf {
    sysinfo::app_data_dir().join("ishine_host_secret.txt")
}

fn device_id_override_path() -> PathBuf {
    sysinfo::app_data_dir().join("ishine_device_id.txt")
}

fn load_or_init_device_id() -> String {
    let p = device_id_override_path();
    if let Ok(s) = std::fs::read_to_string(&p) {
        let digits: String = s.trim().chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 9 {
            return digits;
        }
    }
    sysinfo::get_permanent_device_id()
}

fn persist_device_id(id: &str) {
    let p = device_id_override_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&p, id);
}

fn load_or_create_host_secret() -> String {
    let p = host_secret_path();
    if let Ok(s) = std::fs::read_to_string(&p) {
        let trimmed = s.trim();
        let was_protected = sysinfo::is_dpapi_protected(trimmed);
        if let Some(plain) = sysinfo::dpapi_unprotect_str(trimmed) {
            if plain.len() >= 32 {
                if !was_protected {
                    if let Ok(enc) = sysinfo::dpapi_protect_str(&plain) {
                        let _ = std::fs::write(&p, enc);
                    }
                }
                return plain;
            }
        }
    }
    let secret = generate_readable_password(48);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match sysinfo::dpapi_protect_str(&secret) {
        Ok(stored) => {
            let _ = std::fs::write(&p, stored);
        }
        Err(err) => {
            warn!("load_or_create_host_secret: DPAPI failed ({err}); refusing to write plaintext host_secret");
        }
    }
    secret
}

fn normalize_vdd_bit_depth(vdd: &mut VirtualDisplayConfig) {
    if vdd.hdr_enabled || (vdd.bit_depth != 8 && vdd.bit_depth != 10) {
        vdd.bit_depth = 10;
    }
}

fn load_prefs() -> HostAppPrefs {
    let mut p = std::fs::read_to_string(host_prefs_path())
        .or_else(|_| std::fs::read_to_string(legacy_host_prefs_path()))
        .ok()
        .and_then(|s| serde_json::from_str::<HostAppPrefs>(&s).ok())
        .unwrap_or_default();
    p.virtual_display.auto_activate_on_connect = p.virtual_display.enabled;
    normalize_vdd_bit_depth(&mut p.virtual_display);
    p
}

fn save_prefs(prefs: &HostAppPrefs) -> Result<()> {
    let path = host_prefs_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(prefs)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body.as_bytes())?;
    for attempt in 0..5u8 {
        match std::fs::rename(&tmp, &path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 4 => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                std::fs::write(&path, body.as_bytes())?;
                let _ = std::fs::remove_file(&tmp);
                return Ok(());
            }
        }
    }
    Ok(())
}

fn engine_reload_lock_path() -> PathBuf {
    sunshine::find_engine_dir()
        .join("config")
        .join("engine_reloading.lock")
}

fn set_engine_reload_marker(active: bool) {
    let p = engine_reload_lock_path();
    if active {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = std::fs::write(&p, ts.to_string());
    } else {
        let _ = std::fs::remove_file(&p);
    }
}

fn load_saved_session() -> Option<SavedSession> {
    let mut needs_migrate = false;
    let session = std::fs::read_to_string(host_session_path())
        .or_else(|_| std::fs::read_to_string(legacy_host_session_path()))
        .ok()
        .and_then(|s| serde_json::from_str::<SavedSession>(&s).ok())
        .and_then(|mut s| {
            let was_protected = sysinfo::is_dpapi_protected(&s.access_token);
            let dec = sysinfo::dpapi_unprotect_str(&s.access_token)?;
            if dec.is_empty() {
                return None;
            }
            s.access_token = dec;
            if !was_protected {
                needs_migrate = true;
            }
            let mut decoded_map = HashMap::new();
            for (srv, raw_tok) in s.server_tokens.iter() {
                let tok_was_prot = sysinfo::is_dpapi_protected(raw_tok);
                if let Some(plain_tok) = sysinfo::dpapi_unprotect_str(raw_tok) {
                    if !plain_tok.is_empty() {
                        decoded_map.insert(srv.clone(), plain_tok);
                    }
                    if !tok_was_prot {
                        needs_migrate = true;
                    }
                }
            }
            s.server_tokens = decoded_map;
            if let Some(ref raw_sec) = s.account_lan_secret {
                let sec_was_prot = sysinfo::is_dpapi_protected(raw_sec);
                s.account_lan_secret = sysinfo::dpapi_unprotect_str(raw_sec).filter(|v| !v.is_empty());
                if s.account_lan_secret.is_some() && !sec_was_prot {
                    needs_migrate = true;
                }
            }
            Some(s)
        })?;
    if needs_migrate {
        persist_session(Some(&session));
    }
    Some(session)
}

fn persist_session(session: Option<&SavedSession>) {
    let p = host_session_path();
    let legacy = legacy_host_session_path();
    match session {
        Some(s) => {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut stored = s.clone();
            match sysinfo::dpapi_protect_str(&s.access_token) {
                Ok(enc) => stored.access_token = enc,
                Err(err) => {
                    warn!("persist_session: DPAPI failed ({err}); refusing to write plaintext access_token");
                    return;
                }
            }
            let mut enc_map = HashMap::new();
            for (srv, tok) in s.server_tokens.iter() {
                if let Ok(enc) = sysinfo::dpapi_protect_str(tok) {
                    enc_map.insert(srv.clone(), enc);
                }
            }
            stored.server_tokens = enc_map;
            stored.account_lan_secret = s
                .account_lan_secret
                .as_deref()
                .filter(|v| !v.is_empty())
                .and_then(|v| sysinfo::dpapi_protect_str(v).ok());
            let _ = std::fs::write(&p, serde_json::to_string_pretty(&stored).unwrap_or_default());
        }
        None => {
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_file(&legacy);
        }
    }
}

fn apply_windows_theme_caption(window: &tauri::WebviewWindow, is_dark: bool) {
    #[cfg(target_os = "windows")]
    {
        if sysinfo::is_windows_11() {
            if let Ok(hwnd) = window.hwnd() {
                #[link(name = "dwmapi")]
                extern "system" {
                    fn DwmSetWindowAttribute(
                        hwnd: isize,
                        dw_attribute: u32,
                        pv_attribute: *const std::ffi::c_void,
                        cb_attribute: u32,
                    ) -> i32;
                }
                const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
                const DWMWA_CAPTION_COLOR: u32 = 35;
                // COLORREF (0x00BBGGRR) matching top edge of `.app-shell` (#0b0a12 dark, #dde1f9 light)
                // so the 1px Win11 DWM non-client top strip blends seamlessly instead of painting white.
                let dark_mode: u32 = if is_dark { 1 } else { 0 };
                let caption_color: u32 = if is_dark { 0x0012_0A0B } else { 0x00F9_E1DD };
                unsafe {
                    let _ = DwmSetWindowAttribute(
                        hwnd.0 as isize,
                        DWMWA_USE_IMMERSIVE_DARK_MODE,
                        (&dark_mode as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                    let _ = DwmSetWindowAttribute(
                        hwnd.0 as isize,
                        DWMWA_CAPTION_COLOR,
                        (&caption_color as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, is_dark);
    }
}

fn apply_windows_frame_adaptation(window: &tauri::WebviewWindow, is_dark: bool) {
    #[cfg(target_os = "windows")]
    {
        if sysinfo::is_windows_11() {
            if let Ok(hwnd) = window.hwnd() {
                #[link(name = "dwmapi")]
                extern "system" {
                    fn DwmSetWindowAttribute(
                        hwnd: isize,
                        dw_attribute: u32,
                        pv_attribute: *const std::ffi::c_void,
                        cb_attribute: u32,
                    ) -> i32;
                }
                const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
                const DWMWCP_ROUND: u32 = 2;
                const DWMWA_BORDER_COLOR: u32 = 34;
                const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;
                let pref = DWMWCP_ROUND;
                let no_border = DWMWA_COLOR_NONE;
                unsafe {
                    let _ = DwmSetWindowAttribute(
                        hwnd.0 as isize,
                        DWMWA_WINDOW_CORNER_PREFERENCE,
                        (&pref as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                    let _ = DwmSetWindowAttribute(
                        hwnd.0 as isize,
                        DWMWA_BORDER_COLOR,
                        (&no_border as *const u32).cast(),
                        std::mem::size_of::<u32>() as u32,
                    );
                }
            }
            apply_windows_theme_caption(window, is_dark);
        } else {
            // Windows 10 (< build 22000): disable tao's undecorated shadow inset that renders an 8-10px black frame
            // while keeping crisp square Win10 edges and full 4-edge native resizing.
            let _ = window.set_shadow(false);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, is_dark);
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct HostVpnInterface {
    provider: String,
    ip: String,
}

#[derive(Debug, Clone, Serialize)]
struct HostRuntimeInfo {
    running: bool,
    paused: bool,
    device_id: String,
    device_id_formatted: String,
    host_name: String,
    temp_password: String,
    has_permanent_password: bool,
    password_mode: PasswordMode,
    display_ip: Option<String>,
    lan_ip: Option<String>,
    vpn_interfaces: Vec<HostVpnInterface>,
    cpu_name: Option<String>,
    ram_gb: Option<u32>,
    os_version: Option<String>,
    connection_type: Option<String>,
    gpu_name: Option<String>,
    all_gpus: Vec<String>,
    available_encoders: Vec<String>,
    sunshine_online: bool,
    sunshine_starting: bool,
    auth_required_hint: bool,
    last_error: Option<String>,
}

struct RunningHost {
    shutdown_tx: watch::Sender<bool>,
    endpoint: iroh::Endpoint,
    standalone_task: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Debug, Clone, Serialize)]
struct HostBootstrap {
    version: String,
    os_family: String,
    username: Option<String>,
    runtime: HostRuntimeInfo,
    prefs: HostAppPrefs,
}

struct TrayLabels {
    open_ui: &'static str,
    open_settings: &'static str,
    pause: &'static str,
    resume: &'static str,
    autostart: &'static str,
    reset: &'static str,
    quit: &'static str,
    idle: &'static str,
    paused: &'static str,
    active_local: &'static str,
    active_relay: &'static str,
}

fn tray_labels(is_en: bool) -> TrayLabels {
    if is_en {
        TrayLabels {
            open_ui: "Open UI",
            open_settings: "Open Settings",
            pause: "Pause connections",
            resume: "Resume connections",
            autostart: "Start with system",
            reset: "Restart app",
            quit: "Quit",
            idle: "Disconnected",
            paused: "Paused",
            active_local: "Active (LAN / Mesh)",
            active_relay: "Active",
        }
    } else {
        TrayLabels {
            open_ui: "Mở giao diện (UI)",
            open_settings: "Mở bảng cài đặt",
            pause: "Tạm dừng kết nối",
            resume: "Tiếp tục kết nối",
            autostart: "Tự khởi động cùng hệ thống",
            reset: "Khởi động lại ứng dụng",
            quit: "Thoát",
            idle: "Không có kết nối",
            paused: "Tạm dừng kết nối",
            active_local: "Hoạt động (LAN / Mesh)",
            active_relay: "Đang hoạt động",
        }
    }
}

struct TrayHandles {
    open_ui_item: MenuItem<tauri::Wry>,
    open_settings_item: MenuItem<tauri::Wry>,
    pause_item: MenuItem<tauri::Wry>,
    autostart_item: CheckMenuItem<tauri::Wry>,
    reset_item: MenuItem<tauri::Wry>,
    quit_item: MenuItem<tauri::Wry>,
}

struct SharedState {
    http: reqwest::Client,
    permanent_device_id: RwLock<String>,
    host_secret: String,
    host_name: String,
    cpu_name: Option<String>,
    ram_gb: Option<u32>,
    os_version: String,
    all_gpus: Vec<String>,
    gpu_name: Option<String>,
    available_encoders: Vec<String>,
    prefs: RwLock<HostAppPrefs>,
    prefs_save_lock: Mutex<()>,
    engine_reload_lock: Mutex<()>,
    engine_restarting: Arc<AtomicBool>,
    pending_engine_reload: Arc<AtomicBool>,
    auth: RwLock<Option<SavedSession>>,
    active_server_url: RwLock<String>,
    temp_password: RwLock<String>,
    permanent_password_local: RwLock<Option<String>>,
    has_permanent_password: RwLock<bool>,
    virtual_display: Arc<RwLock<VirtualDisplayConfig>>,
    sunshine_creds: Arc<RwLock<SunshineCredentials>>,
    standalone_state: Arc<RwLock<standalone::StandaloneHostState>>,
    running: Mutex<Option<RunningHost>>,
    lifecycle_lock: Mutex<()>,
    engine_child: Mutex<Option<std::process::Child>>,
    host_watcher_child: Mutex<Option<std::process::Child>>,
    paused: RwLock<bool>,
    tray_status: RwLock<TrayStatus>,
    tray_handles: Mutex<Option<TrayHandles>>,
    started_at: std::time::Instant,
    auth_required_hint: RwLock<bool>,
    last_error: RwLock<Option<String>>,
}

async fn spawn_host_engine_watcher(state: &SharedState) {
    #[cfg(target_os = "windows")]
    {
        let mut guard = state.host_watcher_child.lock().await;
        if let Some(child) = guard.as_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                return;
            }
            *guard = None;
        }
        let vdd_ctl = sunshine::find_engine_dir().join("vdd-ctl.exe");
        if vdd_ctl.exists() {
            let pid_arg = std::process::id().to_string();
            let mut cmd = sysinfo::silent_command(vdd_ctl.to_string_lossy().as_ref());
            cmd.args(["watch-host", &pid_arg])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            if let Ok(child) = cmd.spawn() {
                *guard = Some(child);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = state;
    }
}

async fn stop_owned_engine(state: &SharedState) {
    state.engine_restarting.store(true, Ordering::SeqCst);
    set_engine_reload_marker(false);
    if let Some(mut watcher) = state.host_watcher_child.lock().await.take() {
        let _ = watcher.kill();
        let _ = watcher.wait();
    }
    if let Some(mut child) = state.engine_child.lock().await.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // Always stop iShineEngine service on iShine Quit so ishine-host.exe
    // never lingers in the background or respawn after exiting iShine.
    let _ = tokio::task::spawn_blocking(|| {
        if sunshine::is_sunshine_service_installed() {
            let _ = sunshine::stop_sunshine_service();
        }
    })
    .await;
}

async fn ensure_bundled_engine_running(state: &SharedState) {
    // Reap exited child if any.
    {
        let mut guard = state.engine_child.lock().await;
        if let Some(child) = guard.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                *guard = None;
            }
        }
    }

    if sunshine::is_sunshine_running() {
        if sunshine::is_sunshine_service_installed() {
            spawn_host_engine_watcher(state).await;
        }
        return;
    }

    // Ensure bundled sunshine.conf exists with our current settings & discrete GPU hint before starting.
    let prefs = state.prefs.read().await.clone();
    let conf_path = sunshine::find_sunshine_conf_path();
    if !conf_path.exists() {
        let _ = sunshine::save_sunshine_host_settings(
            &prefs.sunshine,
            &prefs.virtual_display,
            state.gpu_name.as_deref(),
        );
    }

    // If the native Windows service `iShineEngine` is installed, let it own sunshine.exe
    // so we NEVER spawn a duplicate second sunshine.exe process!
    if sunshine::is_sunshine_service_installed() {
        let _ = tokio::task::spawn_blocking(|| {
            sunshine::ensure_sunshine_service_manual_no_restart();
            sunshine::start_sunshine_service()
        })
        .await;
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if sunshine::is_sunshine_running() {
                spawn_host_engine_watcher(state).await;
                return;
            }
        }
        spawn_host_engine_watcher(state).await;
        warn!("iShineEngine service did not bind ports within 15s");
        return;
    }

    match sunshine::spawn_bundled_sunshine() {
        Ok(child) => {
            *state.engine_child.lock().await = Some(child);
            for _ in 0..8 {
                tokio::time::sleep(Duration::from_millis(220)).await;
                if sunshine::is_sunshine_running() {
                    break;
                }
            }
        }
        Err(err) => {
            warn!("Bundled iShine engine auto-start skipped: {err}");
        }
    }
}

fn update_tray_visual(app: &AppHandle, status: TrayStatus, label: &str) {
    if let Some(tray) = app.tray_by_id("main-tray") {
        let _ = tray.set_icon(Some(render_tray_icon(status)));
        let _ = tray.set_tooltip(Some(format!("iShine {APP_VERSION} · {label}")));
    }
}

async fn refresh_tray_language(app: &AppHandle, state: &SharedState) {
    let is_en = state.prefs.read().await.language == "en";
    let lbl = tray_labels(is_en);
    let paused = *state.paused.read().await;
    let status = *state.tray_status.read().await;
    let relay_active = !state.active_server_url.read().await.is_empty();
    if let Some(h) = state.tray_handles.lock().await.as_ref() {
        let _ = h.open_ui_item.set_text(lbl.open_ui);
        let _ = h.open_settings_item.set_text(lbl.open_settings);
        let _ = h
            .pause_item
            .set_text(if paused { lbl.resume } else { lbl.pause });
        let _ = h.autostart_item.set_text(lbl.autostart);
        let _ = h.reset_item.set_text(lbl.reset);
        let _ = h.quit_item.set_text(lbl.quit);
    }
    let tip = match status {
        TrayStatus::Idle => lbl.idle,
        TrayStatus::Paused => lbl.paused,
        TrayStatus::Connected => {
            if relay_active {
                lbl.active_relay
            } else {
                lbl.active_local
            }
        }
    };
    update_tray_visual(app, status, tip);
}

fn detect_vpn_interfaces() -> Vec<HostVpnInterface> {
    sysinfo::detect_all_mesh_vpns()
        .into_iter()
        .map(|m| HostVpnInterface {
            provider: m.provider,
            ip: m.ip,
        })
        .collect()
}

async fn current_runtime_snapshot(state: &SharedState) -> HostRuntimeInfo {
    let is_running = state.running.lock().await.is_some();
    let paused = *state.paused.read().await;
    let auth_required_hint = *state.auth_required_hint.read().await;
    let last_error = state.last_error.read().await.clone();
    let device_id = state.permanent_device_id.read().await.clone();
    let password_mode = state.prefs.read().await.password_mode;
    let temp_password = state.temp_password.read().await.clone();
    let has_permanent_password = *state.has_permanent_password.read().await;

    let (sunshine_online, lan_ip, vpn_interfaces, connection_type) = tokio::task::spawn_blocking(|| {
        (
            sunshine::is_sunshine_running(),
            sysinfo::detect_lan_ip(),
            detect_vpn_interfaces(),
            sysinfo::detect_connection_type(),
        )
    })
    .await
    .unwrap_or_else(|_| (false, None, Vec::new(), None));
    let sunshine_starting = !sunshine_online
        && (state.started_at.elapsed() < Duration::from_secs(20)
            || state.engine_restarting.load(Ordering::Acquire));
    let display_ip = vpn_interfaces
        .first()
        .map(|v| v.ip.clone())
        .or_else(|| lan_ip.clone());
    HostRuntimeInfo {
        running: is_running,
        paused,
        device_id: device_id.clone(),
        device_id_formatted: format_device_id(&device_id),
        host_name: state.host_name.clone(),
        temp_password,
        has_permanent_password,
        password_mode,
        display_ip,
        lan_ip,
        vpn_interfaces,
        cpu_name: state.cpu_name.clone(),
        ram_gb: state.ram_gb,
        os_version: Some(state.os_version.clone()),
        connection_type,
        gpu_name: state.gpu_name.clone(),
        all_gpus: state.all_gpus.clone(),
        available_encoders: state.available_encoders.clone(),
        sunshine_online,
        sunshine_starting,
        auth_required_hint,
        last_error,
    }
}

async fn stop_running_host_handle(prev: RunningHost) {
    let _ = prev.shutdown_tx.send(true);
    prev.endpoint.close().await;
    if let Some(h) = prev.standalone_task {
        let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
    }
}

async fn set_tray_idle_after_failure(app: &AppHandle, state: &SharedState) {
    let lbl = tray_labels(state.prefs.read().await.language == "en");
    *state.tray_status.write().await = TrayStatus::Idle;
    update_tray_visual(app, TrayStatus::Idle, lbl.idle);
    let snap = current_runtime_snapshot(state).await;
    let _ = app.emit("host-runtime-updated", snap);
}

async fn stop_host_service_locked(app: &AppHandle, state: &SharedState, as_paused: bool) {
    let prev_opt = state.running.lock().await.take();
    if let Some(running) = prev_opt {
        stop_running_host_handle(running).await;
    }
    iremote_tunnel::cursor::restore_system_cursors();
    *state.paused.write().await = as_paused;
    {
        let mut s_st = state.standalone_state.write().await;
        s_st.paused = as_paused;
    }
    let st = if as_paused {
        TrayStatus::Paused
    } else {
        TrayStatus::Idle
    };
    let lbl = tray_labels(state.prefs.read().await.language == "en");
    *state.tray_status.write().await = st;
    update_tray_visual(
        app,
        st,
        if as_paused { lbl.paused } else { lbl.idle },
    );
    if let Some(h) = state.tray_handles.lock().await.as_ref() {
        let _ = h
            .pause_item
            .set_text(if as_paused { lbl.resume } else { lbl.pause });
    }
    let snap = current_runtime_snapshot(state).await;
    let _ = app.emit("host-runtime-updated", snap);
}

async fn stop_host_service_inner(app: &AppHandle, state: &SharedState, as_paused: bool) {
    let _life = state.lifecycle_lock.lock().await;
    stop_host_service_locked(app, state, as_paused).await;
}

fn start_host_service_inner<'a>(
    app: &'a AppHandle,
    state: &'a SharedState,
    detach_owner: bool,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<HostRuntimeInfo, String>> + Send + 'a>> {
    Box::pin(async move {
        let _life = state.lifecycle_lock.lock().await;
        start_host_service_locked(app, state, detach_owner).await
    })
}

async fn start_host_service_locked(
    app: &AppHandle,
    state: &SharedState,
    detach_owner: bool,
) -> Result<HostRuntimeInfo, String> {
    let auth_opt = state.auth.read().await.clone();
    *state.last_error.write().await = None;

    // Stop any previous tunnel and await standalone listener socket release before re-binding.
    let prev_opt = state.running.lock().await.take();
    if let Some(prev) = prev_opt {
        stop_running_host_handle(prev).await;
    }

    let prefs = state.prefs.read().await.clone();
    let is_en = prefs.language == "en";
    let current_dev_id = state.permanent_device_id.read().await.clone();
    let temp_pw = state.temp_password.read().await.clone();
    let mesh = sysinfo::detect_mesh_vpn();
    let lan_ip = sysinfo::detect_lan_ip();
    let key_path = sysinfo::app_data_dir().join("iremote-host.key");
    let secret_key = match load_or_create_secret_key(&key_path) {
        Ok(k) => k,
        Err(e) => {
            warn!("Failed to load or create host secret key: {e}");
            let msg = if is_en {
                "Unable to initialize host security key."
            } else {
                "Không thể khởi tạo khóa bảo mật của máy Host."
            }
            .to_string();
            *state.last_error.write().await = Some(msg.clone());
            set_tray_idle_after_failure(app, state).await;
            return Err(msg);
        }
    };
    let endpoint_id = secret_key.public().to_string();

    let server_candidates = if prefs.relay_enabled {
        server_pool::build_server_candidates(
            &prefs.relay_server_url,
            &prefs.relay_backup_servers,
        )
    } else {
        Vec::new()
    };

    // Standalone LAN / Mesh mode (no VPS / Relay server dependency — either Relay toggle OFF or no server URL configured):
    // Bind local-only iroh endpoint (RelayMode::Disabled) + local LAN/Mesh auth listener (47995/TCP, 47996/UDP).
    if server_candidates.is_empty() {
        let endpoint = match bind_endpoint(secret_key, "", true, false).await {
            Ok(ep) => ep,
            Err(e) => {
                warn!("Failed to initialize standalone iroh endpoint: {e}");
                let msg = if is_en {
                    "Unable to initialize local P2P channel. Please check your network."
                } else {
                    "Không thể khởi tạo kênh P2P nội bộ. Vui lòng kiểm tra kết nối mạng."
                }
                .to_string();
                *state.last_error.write().await = Some(msg.clone());
                set_tray_idle_after_failure(app, state).await;
                return Err(msg);
            }
        };

        let addr_json = serde_json::to_string(&endpoint.addr()).unwrap_or_else(|_| "{}".to_string());
        let local_perm = state.permanent_password_local.read().await.clone();
        let has_perm = local_perm.is_some() || *state.has_permanent_password.read().await;
        {
            let mut s_st = state.standalone_state.write().await;
            s_st.device_id = current_dev_id.clone();
            s_st.host_name = state.host_name.clone();
            s_st.host_verify_secret_hex = iremote_proto::ensure_verify_secret_hex(&state.host_secret);
            s_st.endpoint_addr_json = addr_json;
            s_st.temp_password = temp_pw.clone();
            s_st.permanent_password = local_perm;
            s_st.password_mode = prefs.password_mode;
            s_st.virtual_display = prefs.virtual_display.clone();
            s_st.paused = false;
            s_st.account_lan_secret = auth_opt.as_ref().and_then(|a| a.account_lan_secret.clone());
        }
        *state.auth_required_hint.write().await = false;
        *state.last_error.write().await = None;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let standalone_st = state.standalone_state.clone();
        let standalone_stop = shutdown_rx.clone();
        let standalone_task = Some(tokio::spawn(async move {
            standalone::run_standalone_host_listener(standalone_st, standalone_stop).await;
        }));

        let srv_ep = endpoint.clone();
        let app_ft = app.clone();
        let transfer_cb: iremote_tunnel::file_transfer::TransferProgressCallback =
            Arc::new(move |ev| {
                let _ = app_ft.emit("file-transfer-progress", ev);
            });
        let host_cfg = HostTunnelConfig {
            device_id: current_dev_id.clone(),
            host_verify_secret_hex: iremote_proto::ensure_verify_secret_hex(&state.host_secret),
            target_host: "127.0.0.1".to_string(),
            allowed_tcp_ports: DEFAULT_TCP_PORTS.to_vec(),
            allowed_udp_ports: DEFAULT_UDP_PORTS.to_vec(),
            sunshine_creds: state.sunshine_creds.clone(),
            clipboard_enabled: Arc::new(RwLock::new(true)),
            transfer_progress: Some(transfer_cb),
        };
        let sup_app = app.clone();
        let sup_stop = shutdown_rx.clone();
        tokio::spawn(async move {
            if let Err(err) = run_host_server(srv_ep, host_cfg, shutdown_rx).await {
                warn!("iShine standalone tunnel server stopped unexpectedly: {err:#}");
            }
            if !*sup_stop.borrow() {
                let mut backoff_secs = 3u64;
                loop {
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    if *sup_stop.borrow() {
                        break;
                    }
                    let st = sup_app.state::<SharedState>();
                    if *st.paused.read().await || st.running.lock().await.is_some() {
                        break;
                    }
                    match start_host_service_inner(&sup_app, &st, false).await {
                        Ok(_) => break,
                        Err(e) => {
                            warn!("Standalone self-heal retry failed: {e}");
                            backoff_secs = (backoff_secs * 2).min(30);
                        }
                    }
                }
            }
        });

        *state.active_server_url.write().await = String::new();
        *state.paused.write().await = false;
        *state.running.lock().await = Some(RunningHost {
            shutdown_tx,
            endpoint,
            standalone_task,
        });
        let lbl = tray_labels(is_en);
        *state.tray_status.write().await = TrayStatus::Connected;
        update_tray_visual(app, TrayStatus::Connected, lbl.active_local);
        if let Some(h) = state.tray_handles.lock().await.as_ref() {
            let _ = h.pause_item.set_text(lbl.pause);
        }
        let mut info = current_runtime_snapshot(state).await;
        info.has_permanent_password = has_perm;
        let _ = app.emit("host-runtime-updated", info.clone());
        info!("iShine started in Standalone LAN/Mesh mode (no Relay Server)");
        return Ok(info);
    }

    // Relay Server mode with sequential failover: Primary -> Backup #1 -> Backup #2 -> ...
    let reg_payload = RegisterHostRequest {
        device_id: Some(current_dev_id.clone()),
        name: state.host_name.clone(),
        endpoint_id,
        endpoint_addr_json: "{}".to_string(),
        netbird_ip: mesh.as_ref().map(|m| m.ip.clone()),
        lan_ip: lan_ip.clone(),
        mesh_provider: mesh.as_ref().map(|m| m.provider.clone()),
        gpu_name: state.gpu_name.clone(),
        os_name: Some(sysinfo::detect_os_name()),
        session_password: Some(temp_pw.clone()),
        permanent_password: None,
        clear_permanent_password: false,
        password_mode: prefs.password_mode,
        virtual_display: prefs.virtual_display.clone(),
        tcp_ports: DEFAULT_TCP_PORTS.to_vec(),
        udp_ports: DEFAULT_UDP_PORTS.to_vec(),
        host_secret: Some(state.host_secret.clone()),
        detach_owner,
    };

    let mut chosen_server_url = server_candidates[0].clone();
    let mut active_token: Option<String> = None;
    let mut reg_opt: Option<RegisterHostResponse> = None;
    let mut last_err_msg: Option<String> = None;

    for (idx, srv_url) in server_candidates.iter().enumerate() {
        let mut tok = auth_opt.as_ref().and_then(|a| a.token_for_server(srv_url));
        let mut req_builder = state
            .http
            .post(format!("{srv_url}/api/v1/hosts/register"))
            .json(&reg_payload);
        if let Some(ref t) = tok {
            req_builder = req_builder.bearer_auth(t);
        }

        let mut reg_resp = match req_builder.send().await {
            Ok(r) => r,
            Err(e) => {
                warn!("Host register network error on server #{idx} ({srv_url}): {e}");
                last_err_msg = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                continue;
            }
        };

        if server_pool::should_failover_status(reg_resp.status()) {
            let code = reg_resp.status();
            let body = reg_resp.text().await.unwrap_or_default();
            warn!("Host register server #{idx} ({srv_url}) unavailable ({code}): {body}");
            last_err_msg = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
            continue;
        }

        if reg_resp.status() == reqwest::StatusCode::UNAUTHORIZED && tok.is_some() {
            tok = None;
            reg_resp = match state
                .http
                .post(format!("{srv_url}/api/v1/hosts/register"))
                .json(&reg_payload)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    warn!("Host register retry network error on {srv_url}: {e}");
                    last_err_msg = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                    continue;
                }
            };
            if server_pool::should_failover_status(reg_resp.status()) {
                let code = reg_resp.status();
                let body = reg_resp.text().await.unwrap_or_default();
                last_err_msg = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                continue;
            }
        }

        if !reg_resp.status().is_success() {
            let mut code = reg_resp.status();
            let mut body = reg_resp.text().await.unwrap_or_default();

            if code == reqwest::StatusCode::BAD_REQUEST
                && (body.contains("requested device_id belongs to another user or anonymous host")
                    || body.contains("unauthorized anonymous host secret for device_id (anonymous)"))
            {
                warn!("Host device_id={current_dev_id} rejected on {srv_url} -> requesting newly allocated device_id");
                let mut realloc_payload = reg_payload.clone();
                realloc_payload.device_id = None;
                let mut retry_builder = state
                    .http
                    .post(format!("{srv_url}/api/v1/hosts/register"))
                    .json(&realloc_payload);
                if let Some(ref t) = tok {
                    retry_builder = retry_builder.bearer_auth(t);
                }
                match retry_builder.send().await {
                    Ok(retry_resp) if retry_resp.status().is_success() => {
                        reg_resp = retry_resp;
                    }
                    Ok(retry_resp) => {
                        code = retry_resp.status();
                        body = retry_resp.text().await.unwrap_or_default();
                        if server_pool::should_failover_status(code) {
                            last_err_msg = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                            continue;
                        }
                        warn!("Host re-allocation failed ({code}): {body}");
                        let msg = iremote_proto::format_api_error(code.as_u16(), &body, is_en);
                        *state.last_error.write().await = Some(msg.clone());
                        set_tray_idle_after_failure(app, state).await;
                        return Err(msg);
                    }
                    Err(e) => {
                        warn!("Host re-allocation network error on {srv_url}: {e}");
                        last_err_msg = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                        continue;
                    }
                }
            } else {
                if body.contains("unauthorized anonymous host secret") {
                    let had_auth = state.auth.read().await.is_some();
                    if had_auth {
                        *state.auth.write().await = None;
                        persist_session(None);
                        state.standalone_state.write().await.account_lan_secret = None;
                        let _ = app.emit("auth-expired", ());
                    }
                    *state.auth_required_hint.write().await = true;
                    *state.last_error.write().await = None;
                } else {
                    warn!("Host register failed on {srv_url} ({code}): {body}");
                    let msg = iremote_proto::format_api_error(code.as_u16(), &body, is_en);
                    *state.last_error.write().await = Some(msg.clone());
                }
                set_tray_idle_after_failure(app, state).await;
                return Err(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
            }
        }

        match reg_resp.json::<RegisterHostResponse>().await {
            Ok(parsed) => {
                chosen_server_url = srv_url.clone();
                active_token = tok;
                reg_opt = Some(parsed);
                if idx > 0 {
                    info!("Host failed over to Backup Server #{idx} ({srv_url})");
                }
                break;
            }
            Err(e) => {
                warn!("Host register invalid JSON from {srv_url}: {e}");
                last_err_msg = Some(
                    if is_en {
                        "Invalid response from server."
                    } else {
                        "Phản hồi từ máy chủ không hợp lệ."
                    }
                    .to_string(),
                );
                continue;
            }
        }
    }

    let Some(reg) = reg_opt else {
        let msg = last_err_msg.unwrap_or_else(|| {
            if is_en {
                "Unable to reach any configured Relay Server."
            } else {
                "Không thể kết nối tới bất kỳ Relay Server nào đã cấu hình."
            }
            .to_string()
        });
        *state.last_error.write().await = Some(msg.clone());
        set_tray_idle_after_failure(app, state).await;
        return Err(msg);
    };

    *state.active_server_url.write().await = chosen_server_url.clone();
    if reg.device_id != current_dev_id {
        *state.permanent_device_id.write().await = reg.device_id.clone();
        persist_device_id(&reg.device_id);
        info!("Host assigned new device_id={} (persisted)", reg.device_id);
    }
    *state.auth_required_hint.write().await = false;
    *state.last_error.write().await = None;
    *state.has_permanent_password.write().await = reg.has_permanent_password;
    {
        let mut prefs_guard = state.prefs.write().await;
        if prefs_guard.has_permanent_password != reg.has_permanent_password {
            prefs_guard.has_permanent_password = reg.has_permanent_password;
            let _ = save_prefs(&prefs_guard);
        }
    }

    let endpoint = match bind_endpoint(secret_key, &reg.relay_url, true, false).await {
        Ok(ep) => ep,
        Err(e) => {
            warn!("Failed to initialize iroh endpoint: {e}");
            let msg = if is_en {
                "Unable to initialize secure P2P channel. Please check your network."
            } else {
                "Không thể khởi tạo kênh truyền bảo mật. Vui lòng kiểm tra kết nối mạng."
            }
            .to_string();
            *state.last_error.write().await = Some(msg.clone());
            set_tray_idle_after_failure(app, state).await;
            return Err(msg);
        }
    };

    let addr_json = serde_json::to_string(&endpoint.addr()).unwrap_or_else(|_| "{}".to_string());
    {
        let local_perm = state.permanent_password_local.read().await.clone();
        let mut s_st = state.standalone_state.write().await;
        s_st.device_id = reg.device_id.clone();
        s_st.host_name = state.host_name.clone();
        s_st.host_verify_secret_hex = reg.host_verify_secret_hex.clone();
        s_st.endpoint_addr_json = addr_json.clone();
        s_st.temp_password = temp_pw.clone();
        s_st.permanent_password = local_perm;
        s_st.password_mode = prefs.password_mode;
        s_st.virtual_display = prefs.virtual_display.clone();
        s_st.paused = false;
        s_st.account_lan_secret = if detach_owner {
            None
        } else {
            auth_opt.as_ref().and_then(|a| a.account_lan_secret.clone())
        };
    }

    let mut hb_init = state
        .http
        .post(format!("{chosen_server_url}/api/v1/hosts/heartbeat"))
        .json(&HeartbeatHostRequest {
            device_id: reg.device_id.clone(),
            endpoint_addr_json: addr_json,
            netbird_ip: mesh.as_ref().map(|m| m.ip.clone()),
            lan_ip,
            mesh_provider: mesh.as_ref().map(|m| m.provider.clone()),
            virtual_display: Some(prefs.virtual_display.clone()),
            host_secret: Some(state.host_secret.clone()),
        });
    if let Some(ref tok) = active_token {
        hb_init = hb_init.bearer_auth(tok);
    }
    let _ = hb_init.send().await;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Keep Standalone LAN/Mesh listener active alongside Relay mode so local IP direct connects always work.
    let standalone_st = state.standalone_state.clone();
    let standalone_stop = shutdown_rx.clone();
    let standalone_task = Some(tokio::spawn(async move {
        standalone::run_standalone_host_listener(standalone_st, standalone_stop).await;
    }));

    // Periodic heartbeat keeping host online & fresh IP/EndpointAddr + automatic failover on consecutive outages.
    let hb_ep = endpoint.clone();
    let hb_http = state.http.clone();
    let hb_server_url = chosen_server_url.clone();
    let mut hb_token = active_token;
    let hb_secret = state.host_secret.clone();
    let hb_dev = reg.device_id.clone();
    let hb_vdd = state.virtual_display.clone();
    let hb_app = app.clone();
    let mut hb_stop = shutdown_rx.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(20));
        let mut consecutive_failures: u32 = 0;
        loop {
            tokio::select! {
                _ = hb_stop.changed() => {
                    if *hb_stop.borrow() { break; }
                }
                _ = interval.tick() => {
                    let Ok(addr) = serde_json::to_string(&hb_ep.addr()) else { continue; };
                    let cur_mesh = sysinfo::detect_mesh_vpn();
                    let cur_lan = sysinfo::detect_lan_ip();
                    let payload = HeartbeatHostRequest {
                        device_id: hb_dev.clone(),
                        endpoint_addr_json: addr,
                        netbird_ip: cur_mesh.as_ref().map(|m| m.ip.clone()),
                        lan_ip: cur_lan,
                        mesh_provider: cur_mesh.as_ref().map(|m| m.provider.clone()),
                        virtual_display: Some(hb_vdd.read().await.clone()),
                        host_secret: Some(hb_secret.clone()),
                    };
                    let mut req = hb_http
                        .post(format!("{hb_server_url}/api/v1/hosts/heartbeat"))
                        .json(&payload);
                    if let Some(ref tok) = hb_token {
                        req = req.bearer_auth(tok);
                    }
                    match req.send().await {
                        Ok(resp) if resp.status().is_success() => {
                            consecutive_failures = 0;
                        }
                        Ok(resp) if resp.status() == reqwest::StatusCode::UNAUTHORIZED && hb_token.is_some() => {
                            warn!("heartbeat got 401 (JWT expired) -> clearing expired auth & switching to host_secret");
                            hb_token = None;
                            {
                                let st = hb_app.state::<SharedState>();
                                *st.auth.write().await = None;
                                persist_session(None);
                                st.standalone_state.write().await.account_lan_secret = None;
                                let _ = hb_app.emit("auth-expired", ());
                            }
                            let retry = hb_http
                                .post(format!("{hb_server_url}/api/v1/hosts/heartbeat"))
                                .json(&payload)
                                .send()
                                .await;
                            if let Ok(r2) = retry {
                                if r2.status().is_success() {
                                    consecutive_failures = 0;
                                } else {
                                    warn!("heartbeat host_secret retry returned {}", r2.status());
                                }
                            }
                        }
                        Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => {
                            warn!("heartbeat got 404 Not Found -> triggering host self-reregistration");
                            let ah_reg = hb_app.clone();
                            tokio::spawn(async move {
                                let st = ah_reg.state::<SharedState>();
                                if !*st.paused.read().await {
                                    let _ = start_host_service_inner(&ah_reg, &st, false).await;
                                }
                            });
                            break;
                        }
                        Ok(resp) => {
                            warn!("heartbeat on {hb_server_url} returned HTTP {}", resp.status());
                            if server_pool::should_failover_status(resp.status()) {
                                consecutive_failures += 1;
                            }
                        }
                        Err(err) => {
                            warn!("heartbeat network error on {hb_server_url}: {err}");
                            consecutive_failures += 1;
                        }
                    }

                    if consecutive_failures >= 3 {
                        warn!("Heartbeat failed {consecutive_failures}x on {hb_server_url} -> triggering server failover re-registration");
                        let ah_reg = hb_app.clone();
                        tokio::spawn(async move {
                            let st = ah_reg.state::<SharedState>();
                            if !*st.paused.read().await {
                                let _ = start_host_service_inner(&ah_reg, &st, false).await;
                            }
                        });
                        break;
                    }
                }
            }
        }
    });

    let srv_ep = endpoint.clone();
    let app_ft = app.clone();
    let transfer_cb: iremote_tunnel::file_transfer::TransferProgressCallback =
        Arc::new(move |ev| {
            let _ = app_ft.emit("file-transfer-progress", ev);
        });
    let host_cfg = HostTunnelConfig {
        device_id: reg.device_id.clone(),
        host_verify_secret_hex: reg.host_verify_secret_hex,
        target_host: "127.0.0.1".to_string(),
        allowed_tcp_ports: DEFAULT_TCP_PORTS.to_vec(),
        allowed_udp_ports: DEFAULT_UDP_PORTS.to_vec(),
        sunshine_creds: state.sunshine_creds.clone(),
        clipboard_enabled: Arc::new(RwLock::new(true)),
        transfer_progress: Some(transfer_cb),
    };
    let sup_app = app.clone();
    let sup_stop = shutdown_rx.clone();
    tokio::spawn(async move {
        if let Err(err) = run_host_server(srv_ep, host_cfg, shutdown_rx).await {
            warn!("iShine tunnel server stopped unexpectedly: {err:#}");
        }
        if !*sup_stop.borrow() {
            let mut backoff_secs = 3u64;
            loop {
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                if *sup_stop.borrow() {
                    break;
                }
                let st = sup_app.state::<SharedState>();
                if *st.paused.read().await || st.running.lock().await.is_some() {
                    break;
                }
                warn!("Self-healing iShine Host tunnel (backoff={backoff_secs}s)...");
                match start_host_service_inner(&sup_app, &st, false).await {
                    Ok(_) => {
                        info!("iShine Host tunnel self-healed and back ONLINE");
                        break;
                    }
                    Err(e) => {
                        warn!("iShine Host tunnel self-heal retry failed: {e}");
                        backoff_secs = (backoff_secs * 2).min(30);
                    }
                }
            }
        }
    });

    *state.paused.write().await = false;
    *state.running.lock().await = Some(RunningHost {
        shutdown_tx,
        endpoint,
        standalone_task,
    });
    let lbl = tray_labels(is_en);
    *state.tray_status.write().await = TrayStatus::Connected;
    update_tray_visual(app, TrayStatus::Connected, lbl.active_relay);
    if let Some(h) = state.tray_handles.lock().await.as_ref() {
        let _ = h.pause_item.set_text(lbl.pause);
    }
    let info = current_runtime_snapshot(state).await;
    let _ = app.emit("host-runtime-updated", info.clone());
    Ok(info)
}

#[tauri::command]
async fn cancel_file_transfer() -> bool {
    iremote_tunnel::file_transfer::cancel_active_transfer().await
}

#[tauri::command]
async fn get_bootstrap(state: State<'_, SharedState>) -> Result<HostBootstrap, String> {
    Ok(HostBootstrap {
        version: APP_VERSION.to_string(),
        os_family: sysinfo::ui_os_family().to_string(),
        username: state.auth.read().await.as_ref().map(|a| a.username.clone()),
        runtime: current_runtime_snapshot(&state).await,
        prefs: state.prefs.read().await.clone(),
    })
}

#[tauri::command]
async fn get_permanent_password(state: State<'_, SharedState>) -> Result<Option<String>, String> {
    let mem = state.permanent_password_local.read().await.clone();
    Ok(mem.or_else(load_local_permanent_password))
}

#[tauri::command]
async fn login(
    app: AppHandle,
    state: State<'_, SharedState>,
    username: String,
    password: String,
    totp_code: Option<String>,
) -> Result<HostBootstrap, String> {
    let prefs = state.prefs.read().await.clone();
    let is_en = prefs.language == "en";
    if !prefs.relay_enabled {
        return Err(if is_en {
            "Relay Server is currently disabled (LAN/Mesh mode). Enable Relay Server on the Home screen to sign in."
        } else {
            "Relay Server đang tắt (chế độ LAN/Mesh). Hãy bật Relay Server trên màn hình chính để đăng nhập."
        }
        .to_string());
    }
    let candidates = server_pool::build_server_candidates(
        &prefs.relay_server_url,
        &prefs.relay_backup_servers,
    );
    if candidates.is_empty() {
        return Err(if is_en {
            "No Relay Server URL configured. Please enter a server URL in the Relay Server section on the Home screen."
        } else {
            "Chưa nhập địa chỉ Relay Server. Vui lòng nhập địa chỉ máy chủ tại mục Relay Server trên màn hình chính."
        }
        .to_string());
    }
    let clean_user = username.trim().to_string();
    let clean_totp = totp_code.filter(|c| !c.trim().is_empty());

    let mut primary_hit: Option<(String, LoginResponse)> = None;
    let mut last_err: Option<String> = None;

    for (idx, srv_url) in candidates.iter().enumerate() {
        let resp = match state
            .http
            .post(format!("{srv_url}/api/v1/auth/login"))
            .json(&LoginRequest {
                username: clean_user.clone(),
                password: password.clone(),
                totp_code: clean_totp.clone(),
            })
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                warn!("Host login network error on server #{idx} ({srv_url}): {e}");
                last_err = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                continue;
            }
        };

        if !resp.status().is_success() {
            let code = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if server_pool::should_failover_status(code) {
                warn!("Host login server #{idx} ({srv_url}) returned {code}, failing over");
                last_err = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                continue;
            }
            return Err(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
        }

        let data: LoginResponse = resp.json().await.map_err(|e| {
            warn!("Host login invalid JSON response from {srv_url}: {e}");
            if is_en {
                "Invalid response from server."
            } else {
                "Phản hồi từ máy chủ không hợp lệ."
            }
            .to_string()
        })?;
        primary_hit = Some((srv_url.clone(), data));
        break;
    }

    let Some((authed_url, data)) = primary_hit else {
        return Err(last_err.unwrap_or_else(|| {
            if is_en {
                "Unable to reach any Relay Server."
            } else {
                "Không thể kết nối tới bất kỳ Relay Server nào."
            }
            .to_string()
        }));
    };

    let mut saved = SavedSession {
        username: data.username,
        access_token: data.access_token.clone(),
        server_tokens: HashMap::new(),
        account_lan_secret: data.account_lan_secret.clone(),
    };
    saved.set_token_for_server(&authed_url, data.access_token);

    // Best-effort parallel pre-auth to all other configured servers using the same valid 2FA window
    // so seamless failover NEVER prompts for 2FA again when primary goes offline!
    let mut preauth_tasks = Vec::new();
    for srv_url in candidates.iter() {
        if srv_url.eq_ignore_ascii_case(&authed_url) {
            continue;
        }
        let http = state.http.clone();
        let url = srv_url.clone();
        let req = LoginRequest {
            username: clean_user.clone(),
            password: password.clone(),
            totp_code: clean_totp.clone(),
        };
        preauth_tasks.push(tokio::spawn(async move {
            let resp = http
                .post(format!("{url}/api/v1/auth/login"))
                .timeout(Duration::from_secs(4))
                .json(&req)
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let lr: LoginResponse = resp.json().await.ok()?;
            Some((url, lr.access_token, lr.account_lan_secret))
        }));
    }
    for task in preauth_tasks {
        if let Ok(Some((url, tok, lan_sec))) = task.await {
            saved.set_token_for_server(&url, tok);
            if saved.account_lan_secret.is_none() {
                saved.account_lan_secret = lan_sec;
            }
        }
    }

    let lan_secret_now = saved.account_lan_secret.clone();
    persist_session(Some(&saved));
    *state.auth.write().await = Some(saved);
    state.standalone_state.write().await.account_lan_secret = lan_secret_now;
    *state.active_server_url.write().await = authed_url;

    // Auto-start / re-claim Host service immediately after login; log and surface via runtime.last_error on failure.
    if let Err(err) = start_host_service_inner(&app, &state, false).await {
        warn!("Post-login start_host_service failed: {err}");
    }
    get_bootstrap(state).await
}

#[tauri::command]
async fn logout(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    let prev_auth = state.auth.read().await.clone();
    persist_session(None);
    *state.auth.write().await = None;
    *state.active_server_url.write().await = String::new();
    state.standalone_state.write().await.account_lan_secret = None;

    // Proactively notify every configured server (`detach_owner = true`) so no backup server retains old owner_id.
    let prefs = state.prefs.read().await.clone();
    if prefs.relay_enabled {
        let candidates = server_pool::build_server_candidates(
            &prefs.relay_server_url,
            &prefs.relay_backup_servers,
        );
        if !candidates.is_empty() {
            let dev_id = state.permanent_device_id.read().await.clone();
            let mesh = sysinfo::detect_mesh_vpn();
            let lan_ip = sysinfo::detect_lan_ip();
            let temp_pw = state.temp_password.read().await.clone();
            let key_path = sysinfo::app_data_dir().join("iremote-host.key");
            let ep_id = load_or_create_secret_key(&key_path)
                .map(|k| k.public().to_string())
                .unwrap_or_default();
            if !ep_id.is_empty() {
                let payload = RegisterHostRequest {
                    device_id: Some(dev_id),
                    name: state.host_name.clone(),
                    endpoint_id: ep_id,
                    endpoint_addr_json: "{}".to_string(),
                    netbird_ip: mesh.as_ref().map(|m| m.ip.clone()),
                    lan_ip,
                    mesh_provider: mesh.as_ref().map(|m| m.provider.clone()),
                    gpu_name: state.gpu_name.clone(),
                    os_name: Some(sysinfo::detect_os_name()),
                    session_password: Some(temp_pw),
                    permanent_password: None,
                    clear_permanent_password: false,
                    password_mode: prefs.password_mode,
                    virtual_display: prefs.virtual_display.clone(),
                    tcp_ports: DEFAULT_TCP_PORTS.to_vec(),
                    udp_ports: DEFAULT_UDP_PORTS.to_vec(),
                    host_secret: Some(state.host_secret.clone()),
                    detach_owner: true,
                };
                for srv_url in candidates {
                    let tok = prev_auth.as_ref().and_then(|a| a.token_for_server(&srv_url));
                    let mut rb = state
                        .http
                        .post(format!("{srv_url}/api/v1/hosts/register"))
                        .timeout(Duration::from_secs(4))
                        .json(&payload);
                    if let Some(ref t) = tok {
                        rb = rb.bearer_auth(t);
                    }
                    match rb.send().await {
                        Ok(r) if r.status().is_success() => {
                            info!("Detached host owner on server {srv_url} (detach_owner=true)");
                        }
                        Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED && tok.is_some() => {
                            let retry = state
                                .http
                                .post(format!("{srv_url}/api/v1/hosts/register"))
                                .timeout(Duration::from_secs(4))
                                .json(&payload)
                                .send()
                                .await;
                            if let Ok(r2) = retry {
                                if r2.status().is_success() {
                                    info!("Detached host owner via host_secret fallback on {srv_url}");
                                } else {
                                    warn!("Detach owner fallback on {srv_url} returned HTTP {}", r2.status());
                                }
                            }
                        }
                        Ok(r) => {
                            warn!("Detach owner on {srv_url} returned HTTP {}", r.status());
                        }
                        Err(e) => {
                            warn!("Detach owner network error on {srv_url}: {e}");
                        }
                    }
                }
            }
        }
    }

    // Detach from account and keep iShine online in anonymous ID + Password mode unless currently paused.
    if !*state.paused.read().await {
        if let Err(err) = start_host_service_inner(&app, &state, true).await {
            warn!("Post-logout start_host_service failed: {err}");
        }
    }
    Ok(())
}

#[tauri::command]
async fn regenerate_temp_password(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<HostRuntimeInfo, String> {
    let new_pw = generate_readable_password(8);
    let auth = state.auth.read().await.clone();
    let prefs = state.prefs.read().await.clone();
    let mode = prefs.password_mode;
    let is_en = prefs.language == "en";
    let dev_id = state.permanent_device_id.read().await.clone();

    let server_url = state.active_server_url.read().await.clone();
    if !prefs.relay_enabled || server_url.is_empty() {
        *state.temp_password.write().await = new_pw.clone();
        state.standalone_state.write().await.temp_password = new_pw;
        return Ok(current_runtime_snapshot(&state).await);
    }
    let send_req = |url: String, token: Option<String>, device_id: String| {
        let payload = UpdateHostPasswordsRequest {
            device_id,
            password_mode: mode,
            temp_password: Some(new_pw.clone()),
            permanent_password: None,
            clear_permanent_password: false,
            host_secret: Some(state.host_secret.clone()),
        };
        let mut r = state
            .http
            .post(format!("{url}/api/v1/hosts/passwords"))
            .json(&payload);
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        r.send()
    };

    let active_tok = auth.as_ref().and_then(|a| a.token_for_server(&server_url));
    let mut resp = send_req(server_url.clone(), active_tok.clone(), dev_id.clone())
        .await
        .map_err(|e| {
            warn!("regenerate_temp_password network error: {e}");
            iremote_proto::format_network_error(&e.to_string(), is_en)
        })?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED && active_tok.is_some() {
        resp = send_req(server_url.clone(), None, dev_id.clone())
            .await
            .map_err(|e| {
                warn!("regenerate_temp_password retry error: {e}");
                iremote_proto::format_network_error(&e.to_string(), is_en)
            })?;
    }
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        let _ = start_host_service_inner(&app, &state, false).await;
        let fresh_url = state.active_server_url.read().await.clone();
        let target_url = if fresh_url.is_empty() {
            server_url.clone()
        } else {
            fresh_url
        };
        let fresh_tok = state
            .auth
            .read()
            .await
            .as_ref()
            .and_then(|a| a.token_for_server(&target_url));
        let fresh_dev_id = state.permanent_device_id.read().await.clone();
        resp = send_req(target_url, fresh_tok, fresh_dev_id)
            .await
            .map_err(|e| {
                warn!("regenerate_temp_password post-register error: {e}");
                iremote_proto::format_network_error(&e.to_string(), is_en)
            })?;
    }
    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        warn!("regenerate_temp_password failed ({code}): {body}");
        return Err(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
    }

    *state.temp_password.write().await = new_pw.clone();
    state.standalone_state.write().await.temp_password = new_pw.clone();

    // Best-effort sync regenerated temp password to all other configured Backup Servers.
    let active_srv_now = state.active_server_url.read().await.clone();
    let final_dev_id = state.permanent_device_id.read().await.clone();
    let other_servers: Vec<String> = server_pool::build_server_candidates(
        &prefs.relay_server_url,
        &prefs.relay_backup_servers,
    )
    .into_iter()
    .filter(|u| !u.eq_ignore_ascii_case(&active_srv_now))
    .collect();
    if !other_servers.is_empty() {
        let http_bg = state.http.clone();
        let auth_bg = state.auth.read().await.clone();
        let secret_bg = state.host_secret.clone();
        tauri::async_runtime::spawn(async move {
            let payload = UpdateHostPasswordsRequest {
                device_id: final_dev_id,
                password_mode: mode,
                temp_password: Some(new_pw),
                permanent_password: None,
                clear_permanent_password: false,
                host_secret: Some(secret_bg),
            };
            for srv in other_servers {
                let tok = auth_bg.as_ref().and_then(|a| a.token_for_server(&srv));
                let mut r = http_bg
                    .post(format!("{srv}/api/v1/hosts/passwords"))
                    .timeout(Duration::from_secs(4))
                    .json(&payload);
                if let Some(ref t) = tok {
                    r = r.bearer_auth(t);
                }
                let res = r.send().await;
                if matches!(res, Ok(ref resp) if resp.status() == reqwest::StatusCode::UNAUTHORIZED)
                    && tok.is_some()
                {
                    let _ = http_bg
                        .post(format!("{srv}/api/v1/hosts/passwords"))
                        .timeout(Duration::from_secs(4))
                        .json(&payload)
                        .send()
                        .await;
                }
            }
        });
    }
    Ok(current_runtime_snapshot(&state).await)
}

#[tauri::command]
async fn update_password_policy(
    app: AppHandle,
    state: State<'_, SharedState>,
    password_mode: PasswordMode,
    permanent_password: Option<String>,
) -> Result<HostRuntimeInfo, String> {
    let prefs_snap = state.prefs.read().await.clone();
    let is_en = prefs_snap.language == "en";
    let perm_opt = permanent_password
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(ref p) = perm_opt {
        if p.len() < 6 {
            return Err(if is_en {
                "Fixed password must be at least 6 characters."
            } else {
                "Mật khẩu cố định phải có ít nhất 6 ký tự."
            }
            .to_string());
        }
    }

    let server_url = state.active_server_url.read().await.clone();
    if !prefs_snap.relay_enabled || server_url.is_empty() {
        if let Some(ref p) = perm_opt {
            save_local_permanent_password(Some(p));
            *state.permanent_password_local.write().await = Some(p.clone());
            *state.has_permanent_password.write().await = true;
        }
        {
            let mut prefs = state.prefs.write().await;
            prefs.password_mode = password_mode;
            if perm_opt.is_some() {
                prefs.has_permanent_password = true;
            }
            let _ = save_prefs(&prefs);
        }
        {
            let mut s_st = state.standalone_state.write().await;
            s_st.password_mode = password_mode;
            if let Some(ref p) = perm_opt {
                s_st.permanent_password = Some(p.clone());
            }
        }
        return Ok(current_runtime_snapshot(&state).await);
    }

    let auth = state.auth.read().await.clone();
    if auth.is_none() && *state.auth_required_hint.read().await {
        return Err(if is_en {
            "Sign in required to create a fixed password."
        } else {
            "Yêu cầu đăng nhập để tạo mật khẩu cố định."
        }
        .to_string());
    }
    let host_secret = state.host_secret.clone();
    let send_update = |url: String, token: Option<String>, dev_id: String, mode: PasswordMode, perm: Option<String>| {
        let http = state.http.clone();
        let sec = host_secret.clone();
        async move {
            let mut rb = http
                .post(format!("{url}/api/v1/hosts/passwords"))
                .json(&UpdateHostPasswordsRequest {
                    device_id: dev_id,
                    password_mode: mode,
                    temp_password: None,
                    permanent_password: perm,
                    clear_permanent_password: false,
                    host_secret: Some(sec),
                });
            if let Some(tok) = token {
                rb = rb.bearer_auth(&tok);
            }
            rb.send().await
        }
    };

    let mut cur_url = server_url;
    let mut token_opt = auth.as_ref().and_then(|a| a.token_for_server(&cur_url));
    let mut cur_dev_id = state.permanent_device_id.read().await.clone();
    let mut resp = send_update(
        cur_url.clone(),
        token_opt.clone(),
        cur_dev_id.clone(),
        password_mode,
        perm_opt.clone(),
    )
    .await
    .map_err(|e| {
        warn!("update_password_policy network error: {e}");
        iremote_proto::format_network_error(&e.to_string(), is_en)
    })?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        let _ = start_host_service_inner(&app, &state, false).await;
        let fresh_url = state.active_server_url.read().await.clone();
        if !fresh_url.is_empty() {
            cur_url = fresh_url;
        }
        token_opt = state
            .auth
            .read()
            .await
            .as_ref()
            .and_then(|a| a.token_for_server(&cur_url));
        cur_dev_id = state.permanent_device_id.read().await.clone();
        resp = send_update(
            cur_url.clone(),
            token_opt.clone(),
            cur_dev_id.clone(),
            password_mode,
            perm_opt.clone(),
        )
        .await
        .map_err(|e| {
            warn!("update_password_policy post-register error: {e}");
            iremote_proto::format_network_error(&e.to_string(), is_en)
        })?;
    }

    if resp.status() == reqwest::StatusCode::UNAUTHORIZED && token_opt.is_some() {
        resp = send_update(
            cur_url.clone(),
            None,
            cur_dev_id.clone(),
            password_mode,
            perm_opt.clone(),
        )
        .await
        .map_err(|e| {
            warn!("update_password_policy fallback error: {e}");
            iremote_proto::format_network_error(&e.to_string(), is_en)
        })?;
    }

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        warn!("update_password_policy failed ({code}): {body}");
        return Err(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
    }

    // Best-effort sync password policy to other configured servers so backup failover preserves permanent password.
    let auth_latest = state.auth.read().await.clone();
    for srv in server_pool::build_server_candidates(
        &prefs_snap.relay_server_url,
        &prefs_snap.relay_backup_servers,
    ) {
        if srv.eq_ignore_ascii_case(&cur_url) {
            continue;
        }
        let tok = auth_latest.as_ref().and_then(|a| a.token_for_server(&srv));
        let _ = send_update(
            srv,
            tok,
            cur_dev_id.clone(),
            password_mode,
            perm_opt.clone(),
        )
        .await;
    }
    if let Some(ref p) = perm_opt {
        save_local_permanent_password(Some(p));
        *state.permanent_password_local.write().await = Some(p.clone());
        *state.has_permanent_password.write().await = true;
    }

    {
        let mut prefs = state.prefs.write().await;
        prefs.password_mode = password_mode;
        if perm_opt.is_some() {
            prefs.has_permanent_password = true;
        }
        let _ = save_prefs(&prefs);
    }
    {
        let mut s_st = state.standalone_state.write().await;
        s_st.password_mode = password_mode;
        if let Some(ref p) = perm_opt {
            s_st.permanent_password = Some(p.clone());
        }
    }

    Ok(current_runtime_snapshot(&state).await)
}

fn sanitize_host_gpu_and_encoder(
    sun: &mut SunshineHostSettings,
    all_gpus: &[String],
    available_encoders: &[String],
) {
    if all_gpus.len() > 1 {
        sun.gpu_adapter = sysinfo::resolve_selected_gpu(all_gpus, &sun.gpu_adapter)
            .unwrap_or_default();
    } else {
        sun.gpu_adapter.clear();
    }
    if !available_encoders.iter().any(|e| e == &sun.encoder) {
        sun.encoder = "auto".to_string();
    }
    if !sun.gpu_adapter.is_empty() && sun.encoder != "auto" && sun.encoder != "software" {
        if let Some(expected) = sysinfo::preferred_encoder_for_gpu(&sun.gpu_adapter) {
            if sun.encoder != expected {
                sun.encoder = "auto".to_string();
            }
        }
    }
    if !matches!(sun.encode_profile.as_str(), "low_latency" | "sharp") {
        sun.encode_profile = "low_latency".to_string();
    }
}

fn resolve_host_gpu_targets(
    sun: &SunshineHostSettings,
    all_gpus: &[String],
) -> (Option<String>, String, Option<String>) {
    let manual_gpu = sysinfo::resolve_selected_gpu(all_gpus, &sun.gpu_adapter);
    let vdd_gpu =
        vdd::resolve_vdd_gpu_friendlyname_with_override(&sun.gpu_adapter, &sun.encoder, all_gpus);
    let pinned_gpu = if let Some(ref g) = manual_gpu {
        g.clone()
    } else if sun.encoder != "auto" && sun.encoder != "software" {
        vdd_gpu.clone().unwrap_or_default()
    } else {
        String::new()
    };
    let target_gpu = if let Some(g) = manual_gpu {
        Some(g)
    } else if sun.encoder != "auto" && sun.encoder != "software" {
        sysinfo::pick_gpu_for_encoder(all_gpus, &sun.encoder)
    } else {
        sysinfo::pick_preferred_discrete_gpu(all_gpus).or_else(|| all_gpus.first().cloned())
    };
    (vdd_gpu, pinned_gpu, target_gpu)
}

#[tauri::command]
async fn save_host_prefs(
    app: AppHandle,
    state: State<'_, SharedState>,
    mut prefs: HostAppPrefs,
    apply_hardware: bool,
) -> Result<HostRuntimeInfo, String> {
    let _save_guard = state.prefs_save_lock.lock().await;
    if prefs.theme != "dark" && prefs.theme != "light" {
        prefs.theme = "light".to_string();
    }
    if prefs.language != "vi" && prefs.language != "en" {
        prefs.language = "vi".to_string();
    }
    // Normalize Relay URLs FIRST before computing `relay_changed` so trailing slashes / casing / duplicate backups never trigger false restarts.
    prefs.relay_server_url = server_pool::normalize_server_url(&prefs.relay_server_url)
        .unwrap_or_default();
    let mut dedup_backups: Vec<String> = Vec::new();
    for raw in &prefs.relay_backup_servers {
        if let Some(norm) = server_pool::normalize_server_url(raw) {
            if !norm.eq_ignore_ascii_case(&prefs.relay_server_url)
                && !dedup_backups.iter().any(|b| b.eq_ignore_ascii_case(&norm))
            {
                dedup_backups.push(norm);
            }
        }
    }
    prefs.relay_backup_servers = dedup_backups;
    // Always preserve authoritative password_mode managed exclusively by `update_password_policy`.
    let (prev_auto_start, relay_changed) = {
        let cur = state.prefs.read().await;
        prefs.password_mode = cur.password_mode;
        let cur_primary = server_pool::normalize_server_url(&cur.relay_server_url).unwrap_or_default();
        let cur_backups: Vec<String> = cur
            .relay_backup_servers
            .iter()
            .filter_map(|s| server_pool::normalize_server_url(s))
            .collect();
        let changed = cur.relay_enabled != prefs.relay_enabled
            || !cur_primary.eq_ignore_ascii_case(&prefs.relay_server_url)
            || cur_backups != prefs.relay_backup_servers;
        (cur.auto_start, changed)
    };
    prefs.virtual_display.auto_activate_on_connect = prefs.virtual_display.enabled;
    normalize_vdd_bit_depth(&mut prefs.virtual_display);
    prefs.has_permanent_password = *state.has_permanent_password.read().await;
    sanitize_host_gpu_and_encoder(
        &mut prefs.sunshine,
        &state.all_gpus,
        &state.available_encoders,
    );
    prefs
        .virtual_display
        .validate()
        .map_err(|e| e.to_string())?;

    if prev_auto_start != prefs.auto_start {
        let auto_start = prefs.auto_start;
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(exe) = std::env::current_exe() {
                let _ = sysinfo::set_windows_autostart(AUTOSTART_NAME, &exe, auto_start);
            }
            sunshine::ensure_sunshine_service_manual_no_restart();
        })
        .await;
    }
    if let Some(h) = state.tray_handles.lock().await.as_ref() {
        let _ = h.autostart_item.set_checked(prefs.auto_start);
    }

    let prefs_to_write = prefs.clone();
    tokio::task::spawn_blocking(move || save_prefs(&prefs_to_write))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    *state.virtual_display.write().await = prefs.virtual_display.clone();
    state.standalone_state.write().await.virtual_display = prefs.virtual_display.clone();
    *state.prefs.write().await = prefs.clone();
    if let Some(win) = app.get_webview_window("main") {
        apply_windows_theme_caption(&win, prefs.theme.eq_ignore_ascii_case("dark"));
    }
    refresh_tray_language(&app, &state).await;

    if relay_changed && !*state.paused.read().await {
        let ah_rel = app.clone();
        tauri::async_runtime::spawn(async move {
            let st = ah_rel.state::<SharedState>();
            if let Err(err) = start_host_service_inner(&ah_rel, &st, false).await {
                warn!("Post-relay-change host restart failed: {err}");
            }
        });
    }

    if apply_hardware {
        // Persist all local VDD & Sunshine config files immediately (<20 ms) so settings are 100% durable
        // right when the user clicks Save, then perform any required iShineEngine reload asynchronously.
        let vdd_cfg = prefs.virtual_display.clone();
        let sun_cfg = prefs.sunshine.clone();
        let (vdd_gpu, pinned_gpu, target_gpu) =
            resolve_host_gpu_targets(&sun_cfg, &state.all_gpus);

        let conf_changed = tokio::task::spawn_blocking(move || -> Result<bool> {
            vdd::save_vdd_config_local(&vdd_cfg)?;
            let xml_path = vdd::resolve_vdd_xml_path();
            let inf_path = xml_path
                .parent()
                .map(|p| p.join("MttVDD.inf"))
                .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\iShine\vdd\MttVDD.inf"));
            if let Some(parent) = xml_path.parent() {
                if parent.exists() {
                    let mut xml_cfg = vdd_cfg.clone();
                    xml_cfg.enabled = true;
                    let xml = vdd::render_vdd_settings_xml_for_gpu(&xml_cfg, vdd_gpu.as_deref())?;
                    let _ = std::fs::write(&xml_path, xml);
                }
            }
            let policy_path = sunshine::find_engine_dir()
                .join("config")
                .join("vdd_policy.json");
            if let Some(parent) = policy_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let policy_json = serde_json::json!({
                "enabled": vdd_cfg.enabled,
                "always_use_virtual_display": vdd_cfg.always_use_virtual_display,
                "blank_physical_displays": vdd_cfg.blank_physical_displays,
                "auto_gather_windows": vdd_cfg.auto_gather_windows,
                "width": vdd_cfg.width,
                "height": vdd_cfg.height,
                "refresh_rate": vdd_cfg.refresh_rate,
                "bit_depth": vdd_cfg.bit_depth,
                "hdr_enabled": vdd_cfg.hdr_enabled,
                "vdd_inf_path": inf_path.to_string_lossy(),
                "pinned_gpu": pinned_gpu,
            });
            let _ = std::fs::write(
                &policy_path,
                serde_json::to_string_pretty(&policy_json).unwrap_or_default(),
            );
            let _ = sunshine::write_clean_apps_json();

            let conf_path = sunshine::find_sunshine_conf_path();
            let conf_before = std::fs::read_to_string(&conf_path).unwrap_or_default();
            if let Err(err) =
                sunshine::save_sunshine_host_settings(&sun_cfg, &vdd_cfg, target_gpu.as_deref())
            {
                warn!("Could not write sunshine.conf directly: {err}");
                return Ok(false);
            }
            let conf_after = std::fs::read_to_string(&conf_path).unwrap_or_default();
            Ok(!sunshine::sunshine_conf_semantically_equal(
                &conf_before,
                &conf_after,
            ))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;

        // Run optional iShineEngine reload asynchronously (ONLY when sunshine.conf actually changed!)
        // so Save completes in <50 ms instead of blocking the UI 15-35 seconds.
        // If a stream is currently active, defer the reload until the stream finishes so changing
        // settings never severs an active remote session.
        if conf_changed {
            let already_pending = state.pending_engine_reload.swap(true, Ordering::SeqCst);
            if !already_pending {
                let ah = app.clone();
                tauri::async_runtime::spawn(async move {
                    let st = ah.state::<SharedState>();
                    let _reload_guard = st.engine_reload_lock.lock().await;
                    let mut deferred_logged = false;
                    loop {
                        let stream_active =
                            tokio::task::spawn_blocking(vdd::is_stream_active_blocking)
                                .await
                                .unwrap_or(false);
                        if !stream_active {
                            break;
                        }
                        if !deferred_logged {
                            info!("sunshine.conf changed while stream is active -> deferring iShineEngine reload until stream ends");
                            deferred_logged = true;
                        }
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    if deferred_logged {
                        // Give `vdd-ctl down` a brief grace window after stream end before restarting service.
                        tokio::time::sleep(Duration::from_millis(1500)).await;
                        info!("stream ended -> applying deferred iShineEngine reload");
                    }
                    if !st.pending_engine_reload.swap(false, Ordering::SeqCst) {
                        return;
                    }
                    let was_running = tokio::task::spawn_blocking(sunshine::is_sunshine_running)
                        .await
                        .unwrap_or(false);
                    if !was_running {
                        return;
                    }
                    st.engine_restarting.store(true, Ordering::SeqCst);
                    set_engine_reload_marker(true);
                    let owns_child = st.engine_child.lock().await.is_some();
                    if owns_child {
                        if let Some(mut child) = st.engine_child.lock().await.take() {
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                        ensure_bundled_engine_running(&st).await;
                    } else {
                        let creds = st.sunshine_creds.read().await.clone();
                        let admin_client = sunshine::SunshineAdminClient::new(creds).ok();
                        let restarted = tokio::task::spawn_blocking(sunshine::restart_sunshine_service)
                            .await
                            .ok()
                            .is_some_and(|r| r.is_ok());
                        let restarted = if restarted {
                            true
                        } else if let Some(ref adm) = admin_client {
                            let _ = adm.ensure_auth_synced().await;
                            adm.restart().await.is_ok()
                        } else {
                            false
                        };
                        if restarted {
                            tokio::time::sleep(Duration::from_millis(600)).await;
                            for _ in 0..40 {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                                if tokio::task::spawn_blocking(sunshine::is_sunshine_running)
                                    .await
                                    .unwrap_or(false)
                                {
                                    break;
                                }
                            }
                        }
                    }
                    set_engine_reload_marker(false);
                    if sunshine::is_sunshine_service_installed() {
                        spawn_host_engine_watcher(&st).await;
                    }
                    st.engine_restarting.store(false, Ordering::SeqCst);
                    let snap = current_runtime_snapshot(&st).await;
                    let _ = ah.emit("host-runtime-updated", snap);
                });
            }
        }
    }

    let _ = app.emit("prefs-updated", prefs);
    Ok(current_runtime_snapshot(&state).await)
}

#[tauri::command]
fn start_window_drag(window: tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        if let Ok(hwnd) = window.hwnd() {
            let hwnd_val = hwnd.0 as isize;
            let _ = window.run_on_main_thread(move || {
                #[repr(C)]
                struct Point {
                    x: i32,
                    y: i32,
                }
                extern "system" {
                    fn GetCursorPos(lp_point: *mut Point) -> i32;
                    fn ReleaseCapture() -> i32;
                    fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
                }
                const WM_NCLBUTTONDOWN: u32 = 0x00A1;
                const HTCAPTION: usize = 2;
                let mut pt = Point { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut pt);
                    ReleaseCapture();
                    // Official Microsoft Win32 WM_NCLBUTTONDOWN LPARAM = MAKELPARAM(x, y)
                    let lparam = ((pt.x as u16) as isize) | (((pt.y as u16) as isize) << 16);
                    PostMessageW(hwnd_val, WM_NCLBUTTONDOWN, HTCAPTION, lparam);
                }
            });
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window.start_dragging();
    }
}

#[tauri::command]
fn hide_to_tray(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
}

#[cfg(target_os = "windows")]
fn acquire_single_instance_guard(restarting: bool) -> Option<isize> {
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *const std::ffi::c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> isize;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetLastError() -> u32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
        fn ShowWindow(h_wnd: isize, n_cmd_show: i32) -> i32;
        fn SetForegroundWindow(h_wnd: isize) -> i32;
    }
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_RESTORE: i32 = 9;

    let name: Vec<u16> = "Local\\iShine_SingleInstance_v1\0".encode_utf16().collect();
    let max_tries = if restarting { 25 } else { 1 };
    for _ in 0..max_tries {
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle == 0 {
            return Some(0);
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_ALREADY_EXISTS {
            return Some(handle);
        }
        unsafe { CloseHandle(handle) };
        if restarting {
            std::thread::sleep(Duration::from_millis(120));
        }
    }

    // Another iShine instance is already running -> bring its window to foreground and exit cleanly.
    let title: Vec<u16> = "iShine\0".encode_utf16().collect();
    let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
    None
}

fn main() {
    #[cfg(target_os = "windows")]
    let _single_instance_mutex = {
        let restarting = std::env::args().any(|a| a == "--restarting");
        match acquire_single_instance_guard(restarting) {
            Some(h) => h,
            None => return,
        }
    };

    // Rotating file logger in `iShine\logs\ishine.log` (capped at 4 MB; combined with sunshine.log 4 MB + vdd-ctl.log 1 MB <= 9 MB).
    let logs_dir = iremote_tunnel::logging::resolve_logs_dir("iShine");
    iremote_tunnel::logging::rotate_if_oversized(&logs_dir.join("sunshine.log"), 2 * 1024 * 1024);
    let log_writer = iremote_tunnel::logging::RotatingLogWriter::new(&logs_dir, "ishine.log", 4 * 1024 * 1024);
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(log_writer)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "iShine=debug,iremote_tunnel=debug".into()),
        )
        .init();

    let all_gpus = sysinfo::detect_all_physical_gpus();
    let available_encoders = sysinfo::available_encoders_for_gpus(&all_gpus);
    let gpu_name = all_gpus.first().cloned();
    let cpu_threads = sysinfo::detect_logical_cpus();
    let win_build = sysinfo::windows_build_number();
    iremote_tunnel::file_transfer::cleanup_staging_dir();
    iremote_tunnel::cursor::restore_system_cursors();
    info!(
        "iShine v{APP_VERSION} booting | os={} (build={win_build}) | logs={} | cpus={cpu_threads} | gpus={:?} | encoders={:?}",
        sysinfo::ui_os_family(),
        logs_dir.display(),
        all_gpus,
        available_encoders
    );

    let mut prefs = load_prefs();
    sanitize_host_gpu_and_encoder(&mut prefs.sunshine, &all_gpus, &available_encoders);
    let os_autostart = sysinfo::get_windows_autostart(AUTOSTART_NAME);
    if !host_prefs_path().exists() && prefs.auto_start {
        if let Ok(exe) = std::env::current_exe() {
            let _ = sysinfo::set_windows_autostart(AUTOSTART_NAME, &exe, true);
        }
    } else if host_prefs_path().exists() {
        prefs.auto_start = os_autostart;
    }
    let initial_autostart = prefs.auto_start;
    let init_is_en = prefs.language == "en";
    let initial_vdd = prefs.virtual_display.clone();
    let initial_has_perm = prefs.has_permanent_password;
    let conf_path_boot = sunshine::find_sunshine_conf_path();
    let boot_conf_before = std::fs::read_to_string(&conf_path_boot).unwrap_or_default();
    let (_, _, boot_target_gpu) = resolve_host_gpu_targets(&prefs.sunshine, &all_gpus);
    let _ = sunshine::save_sunshine_host_settings(
        &prefs.sunshine,
        &prefs.virtual_display,
        boot_target_gpu.as_deref(),
    );
    let initial_creds = sunshine::ensure_internal_sunshine_creds();

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client init");

    let init_dev_id = load_or_init_device_id();
    let init_host_secret = load_or_create_host_secret();
    let init_host_name = sysinfo::detect_hostname();
    let init_temp_pw = generate_readable_password(8);
    let init_perm_pw_local = load_local_permanent_password();
    let init_auth = load_saved_session();
    let init_lan_secret = init_auth.as_ref().and_then(|a| a.account_lan_secret.clone());
    let init_server_url = server_pool::normalize_server_url(&prefs.relay_server_url)
        .unwrap_or_default();
    let init_standalone = standalone::StandaloneHostState {
        device_id: init_dev_id.clone(),
        host_name: init_host_name.clone(),
        host_verify_secret_hex: iremote_proto::ensure_verify_secret_hex(&init_host_secret),
        endpoint_addr_json: "{}".to_string(),
        temp_password: init_temp_pw.clone(),
        permanent_password: init_perm_pw_local.clone(),
        password_mode: prefs.password_mode,
        virtual_display: initial_vdd.clone(),
        paused: false,
        account_lan_secret: init_lan_secret,
    };

    let init_dark_theme = prefs.theme.eq_ignore_ascii_case("dark");
    let shared = SharedState {
        http,
        permanent_device_id: RwLock::new(init_dev_id),
        host_secret: init_host_secret,
        host_name: init_host_name,
        cpu_name: sysinfo::detect_cpu_name(),
        ram_gb: sysinfo::detect_ram_gb(),
        os_version: sysinfo::detect_os_version_label(),
        all_gpus,
        gpu_name,
        available_encoders,
        prefs: RwLock::new(prefs),
        prefs_save_lock: Mutex::new(()),
        engine_reload_lock: Mutex::new(()),
        engine_restarting: Arc::new(AtomicBool::new(false)),
        pending_engine_reload: Arc::new(AtomicBool::new(false)),
        auth: RwLock::new(init_auth),
        active_server_url: RwLock::new(init_server_url),
        temp_password: RwLock::new(init_temp_pw),
        permanent_password_local: RwLock::new(init_perm_pw_local),
        has_permanent_password: RwLock::new(initial_has_perm),
        virtual_display: Arc::new(RwLock::new(initial_vdd)),
        sunshine_creds: Arc::new(RwLock::new(initial_creds)),
        standalone_state: Arc::new(RwLock::new(init_standalone)),
        running: Mutex::new(None),
        lifecycle_lock: Mutex::new(()),
        engine_child: Mutex::new(None),
        host_watcher_child: Mutex::new(None),
        paused: RwLock::new(false),
        tray_status: RwLock::new(TrayStatus::Idle),
        tray_handles: Mutex::new(None),
        started_at: std::time::Instant::now(),
        auth_required_hint: RwLock::new(false),
        last_error: RwLock::new(None),
    };

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    tauri::Builder::default()
        .manage(shared)
        .setup(move |app| {
            if let Some(win) = app.get_webview_window("main") {
                apply_windows_frame_adaptation(&win, init_dark_theme);
                if start_minimized {
                    let _ = win.hide();
                }
            }

            let lbl = tray_labels(init_is_en);
            let open_ui = MenuItem::with_id(app, "open_ui", lbl.open_ui, true, None::<&str>)?;
            let open_settings =
                MenuItem::with_id(app, "open_settings", lbl.open_settings, true, None::<&str>)?;
            let toggle_pause_item =
                MenuItem::with_id(app, "toggle_pause", lbl.pause, true, None::<&str>)?;
            let autostart_item = CheckMenuItem::with_id(
                app,
                "autostart",
                lbl.autostart,
                true,
                initial_autostart,
                None::<&str>,
            )?;
            let reset_item =
                MenuItem::with_id(app, "reset_app", lbl.reset, true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit = MenuItem::with_id(app, "quit", lbl.quit, true, None::<&str>)?;

            let menu = Menu::with_items(
                app,
                &[
                    &open_ui,
                    &open_settings,
                    &toggle_pause_item,
                    &autostart_item,
                    &reset_item,
                    &sep,
                    &quit,
                ],
            )?;

            let handles = TrayHandles {
                open_ui_item: open_ui.clone(),
                open_settings_item: open_settings.clone(),
                pause_item: toggle_pause_item.clone(),
                autostart_item: autostart_item.clone(),
                reset_item: reset_item.clone(),
                quit_item: quit.clone(),
            };
            let app_handle = app.handle().clone();
            // Independent background watcher for local iShineEngine (`ishine-host.exe`) status.
            // Strictly read-only status monitor: NEVER resurrects ishine-host.exe if the user ended it in Task Manager.
            let eng_watch_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut last_online = false;
                let mut last_starting = true;
                let mut last_lan = sysinfo::detect_lan_ip();
                let mut last_vpns = detect_vpn_interfaces();
                let mut last_conn_type = sysinfo::detect_connection_type();
                loop {
                    let st = eng_watch_app.state::<SharedState>();
                    let elapsed = st.started_at.elapsed();
                    let sleep_ms = if elapsed < Duration::from_secs(24) { 1500 } else { 4000 };
                    tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                    let now_online = tokio::task::spawn_blocking(sunshine::is_sunshine_running)
                        .await
                        .unwrap_or(last_online);
                    let now_starting = !now_online
                        && (st.started_at.elapsed() < Duration::from_secs(20)
                            || st.engine_restarting.load(Ordering::Acquire));
                    let now_lan = sysinfo::detect_lan_ip();
                    let now_vpns = detect_vpn_interfaces();
                    let now_conn_type = sysinfo::detect_connection_type();
                    if now_online != last_online
                        || now_starting != last_starting
                        || now_lan != last_lan
                        || now_vpns != last_vpns
                        || now_conn_type != last_conn_type
                    {
                        last_online = now_online;
                        last_starting = now_starting;
                        last_lan = now_lan;
                        last_vpns = now_vpns;
                        last_conn_type = now_conn_type;
                        let snap = current_runtime_snapshot(&st).await;
                        let _ = eng_watch_app.emit("host-runtime-updated", snap);
                    }
                }
            });
            tauri::async_runtime::spawn(async move {
                let st = app_handle.state::<SharedState>();
                *st.tray_handles.lock().await = Some(handles);
                // 1. Capture running state BEFORE recovery/sync so cold boot never triggers a double restart
                //    and reopening iShine.exe mid-stream never disturbs an active stream.
                let was_running_before_sync =
                    tokio::task::spawn_blocking(sunshine::is_sunshine_running)
                        .await
                        .unwrap_or(false);
                // 1b. Crash/reboot recovery (Tầng 2 — E-HOST-04): detach any orphaned Root\MttVDD FIRST
                //     via LocalSystem `iShineVddSync`, THEN run `restore-display` in Session 1 so stale
                //     previous-boot LUID snapshots fall back cleanly to CCD DB/EXTEND and get deleted.
                let should_recover = if !was_running_before_sync {
                    true
                } else {
                    !tokio::task::spawn_blocking(vdd::is_stream_active_blocking)
                        .await
                        .unwrap_or(true)
                };
                if should_recover {
                    tokio::task::spawn_blocking(|| {
                        vdd::cleanup_idle_vdd_blocking();
                        vdd::run_vdd_ctl("restore-display");
                    })
                    .await
                    .ok();
                }
                // 2. Sync clean apps.json + headless sunshine.conf + vdd_policy.json + deduplicate paired certs.
                let conf_path = sunshine::find_sunshine_conf_path();
                let conf_before = boot_conf_before;
                let cur_prefs = st.prefs.read().await.clone();
                let _ = sunshine::write_clean_apps_json();
                let (vdd_gpu, pinned_gpu, target_gpu) =
                    resolve_host_gpu_targets(&cur_prefs.sunshine, &st.all_gpus);
                let _ = vdd::apply_virtual_display_config_with_gpu(
                    &cur_prefs.virtual_display,
                    None,
                    vdd_gpu.as_deref(),
                    Some(pinned_gpu.as_str()),
                )
                .await;
                let _ = sunshine::save_sunshine_host_settings(
                    &cur_prefs.sunshine,
                    &cur_prefs.virtual_display,
                    target_gpu.as_deref(),
                );
                let conf_after = std::fs::read_to_string(&conf_path).unwrap_or_default();
                let conf_changed =
                    !sunshine::sunshine_conf_semantically_equal(&conf_before, &conf_after);
                let dupes_cleaned =
                    tokio::task::spawn_blocking(sunshine::deduplicate_paired_clients_on_disk)
                        .await
                        .unwrap_or(false);
                if dupes_cleaned {
                    info!("Deduplicated stale paired client certificates in sunshine_state.json");
                }
                // Rotate sunshine.log only when Sunshine is not running (avoid NUL-padding open non-append stream).
                if !sunshine::is_sunshine_running() {
                    let sun_log = iremote_tunnel::logging::resolve_logs_dir("iShine").join("sunshine.log");
                    iremote_tunnel::logging::rotate_if_oversized(&sun_log, 2 * 1024 * 1024);
                }
                // 3. Ensure bundled iShine streaming engine is running (silent, zero CMD popup)
                //    and verify internal Sunshine Admin credentials match sunshine_state.json (auto-heals HTTP 401).
                ensure_bundled_engine_running(&st).await;
                let creds_now = st.sunshine_creds.read().await.clone();
                let adm_opt = sunshine::SunshineAdminClient::new(creds_now).ok();
                if let Some(ref adm) = adm_opt {
                    if !adm.ensure_auth_synced().await {
                        warn!("Sunshine Admin credential sync failed during startup");
                    }
                }
                set_engine_reload_marker(false);
                if was_running_before_sync && (conf_changed || dupes_cleaned) {
                    info!(
                        "sunshine config/certs updated while engine was running (conf_changed={conf_changed}, dupes_cleaned={dupes_cleaned}) -> reloading iShineEngine"
                    );
                    st.engine_restarting.store(true, Ordering::SeqCst);
                    set_engine_reload_marker(true);
                    let restarted = tokio::task::spawn_blocking(sunshine::restart_sunshine_service)
                        .await
                        .ok()
                        .is_some_and(|r| r.is_ok());
                    let restarted = if restarted {
                        true
                    } else if let Some(ref adm) = adm_opt {
                        match adm.restart().await {
                            Ok(()) => {
                                info!("iShineEngine reloaded via Sunshine Admin /api/restart");
                                true
                            }
                            Err(err) => {
                                warn!("Failed reloading iShineEngine via /api/restart: {err:#}");
                                false
                            }
                        }
                    } else {
                        false
                    };
                    if restarted {
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        for _ in 0..60 {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            if sunshine::is_sunshine_running() {
                                break;
                            }
                        }
                    }
                    set_engine_reload_marker(false);
                    st.engine_restarting.store(false, Ordering::SeqCst);
                }
                spawn_host_engine_watcher(&st).await;
                let snap = current_runtime_snapshot(&st).await;
                let _ = app_handle.emit("host-runtime-updated", snap);
                // 4. ALWAYS auto-start Host tunnel service on boot (works both logged-in AND anonymous via ID+PW!).
                //    Self-heal retry loop if network/Wi-Fi wasn't ready yet at OS login.
                let mut boot_backoff = 5u64;
                loop {
                    if *st.paused.read().await || st.running.lock().await.is_some() {
                        break;
                    }
                    match start_host_service_inner(&app_handle, &st, false).await {
                        Ok(_) => break,
                        Err(err) => {
                            if *st.auth_required_hint.read().await {
                                warn!("Device ID is bound to an account -> pausing anonymous auto-start until user signs in");
                                let snap = current_runtime_snapshot(&st).await;
                                let _ = app_handle.emit("host-runtime-updated", snap);
                                break;
                            }
                            warn!("Auto-start host service failed ({err}) -> retrying in {boot_backoff}s");
                            tokio::time::sleep(Duration::from_secs(boot_backoff)).await;
                            boot_backoff = (boot_backoff * 2).min(30);
                        }
                    }
                }
            });

            TrayIconBuilder::with_id("main-tray")
                .icon(render_tray_icon(TrayStatus::Idle))
                .tooltip(format!("iShine {APP_VERSION} · {}", lbl.idle))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        if let Some(win) = tray.app_handle().get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                })
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open_ui" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                        let _ = app.emit("navigate", "home");
                    }
                    "open_settings" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                        let _ = app.emit("navigate", "settings");
                    }
                    "toggle_pause" => {
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let st = ah.state::<SharedState>();
                            let paused = *st.paused.read().await;
                            if paused {
                                let _ = start_host_service_inner(&ah, &st, false).await;
                            } else {
                                stop_host_service_inner(&ah, &st, true).await;
                            }
                        });
                    }
                    "autostart" => {
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let st = ah.state::<SharedState>();
                            let _save_guard = st.prefs_save_lock.lock().await;
                            let mut prefs = st.prefs.read().await.clone();
                            prefs.auto_start = !prefs.auto_start;
                            let auto_start = prefs.auto_start;
                            let _ = tokio::task::spawn_blocking(move || {
                                if let Ok(exe) = std::env::current_exe() {
                                    let _ = sysinfo::set_windows_autostart(
                                        AUTOSTART_NAME,
                                        &exe,
                                        auto_start,
                                    );
                                }
                                sunshine::ensure_sunshine_service_manual_no_restart();
                            })
                            .await;
                            let to_write = prefs.clone();
                            let _ = tokio::task::spawn_blocking(move || save_prefs(&to_write)).await;
                            if let Some(h) = st.tray_handles.lock().await.as_ref() {
                                let _ = h.autostart_item.set_checked(prefs.auto_start);
                            }
                            *st.prefs.write().await = prefs.clone();
                            let _ = ah.emit("prefs-updated", prefs);
                        });
                    }
                    "reset_app" => {
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let st = ah.state::<SharedState>();
                            set_engine_reload_marker(true);
                            stop_host_service_inner(&ah, &st, false).await;
                            stop_owned_engine(&st).await;
                            iremote_tunnel::cursor::restore_system_cursors();
                            if let Ok(exe) = std::env::current_exe() {
                                let _ = std::process::Command::new(exe).arg("--restarting").spawn();
                            }
                            ah.exit(0);
                        });
                    }
                    "quit" => {
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let st = ah.state::<SharedState>();
                            stop_host_service_inner(&ah, &st, false).await;
                            stop_owned_engine(&st).await;
                            iremote_tunnel::cursor::restore_system_cursors();
                            ah.exit(0);
                        });
                    }
                    _ => {}
                })
                .build(app)?;

            info!("iShine Host {APP_VERSION} initialized");
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            get_permanent_password,
            login,
            logout,
            regenerate_temp_password,
            update_password_policy,
            save_host_prefs,
            cancel_file_transfer,
            start_window_drag,
            hide_to_tray,
        ])
        .run(tauri::generate_context!())
        .expect("failed running iShine");
}
