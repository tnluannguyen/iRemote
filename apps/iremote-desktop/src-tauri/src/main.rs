#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod moonlight_prefs;

use anyhow::Result;
use iremote_proto::{
    format_device_id, normalize_device_id, now_unix_secs, AdminRpcRequest, ConnectSessionRequest,
    ConnectSessionResponse, DeleteHistoryRequest, DeviceSummary, HistoryDeviceStatus,
    HistoryStatusRequest, LoginRequest, LoginResponse, RouteTransport, VirtualDisplayConfig,
};
use iremote_tunnel::{
    bind_endpoint, clipboard::ClipboardGateController, find_free_local_port_offset,
    load_or_create_secret_key, probe_direct_sunshine_ms, server_pool, standalone,
    start_client_tunnel, start_control_sidecar_channel, sysinfo, ActiveClientTunnel,
    ClientTunnelConfig,
};
use iroh::EndpointAddr;
use moonlight_prefs::MoonlightClientPrefs;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, Mutex, RwLock};
use tracing::{debug, info, warn};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const AUTOSTART_NAME: &str = "iRemote";
const ACCOUNT_DEVICE_TTL_SECS: u64 = 7 * 86_400;

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct ClientAppPrefs {
    theme: String,
    language: String,
    #[serde(default)]
    game_mode: bool,
    moonlight: MoonlightClientPrefs,
    #[serde(default)]
    relay_enabled: bool,
    #[serde(default)]
    relay_server_url: String,
    #[serde(default)]
    relay_backup_servers: Vec<String>,
    #[serde(default = "default_true_flag")]
    discover_local_devices: bool,
}

impl Default for ClientAppPrefs {
    fn default() -> Self {
        Self {
            theme: "light".to_string(),
            language: "vi".to_string(),
            game_mode: false,
            moonlight: MoonlightClientPrefs::default(),
            relay_enabled: false,
            relay_server_url: String::new(),
            relay_backup_servers: Vec::new(),
            discover_local_devices: true,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedAccountDevice {
    device_id: String,
    name: String,
    last_seen_unix: u64,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConnectionHistoryEntry {
    device_id: String,
    host_name: String,
    last_connected_at: u64,
    #[serde(default)]
    saved_password_dpapi: Option<String>,
    #[serde(default)]
    direct_ip: Option<String>,
}

fn client_prefs_path() -> PathBuf {
    sysinfo::app_data_dir().join("iremote_client_prefs.json")
}

fn client_session_path() -> PathBuf {
    sysinfo::app_data_dir().join("iremote_client_session.json")
}

fn client_history_path() -> PathBuf {
    sysinfo::app_data_dir().join("iremote_connection_history.json")
}

fn client_account_cache_path() -> PathBuf {
    sysinfo::app_data_dir().join("iremote_account_devices_cache.json")
}

fn load_account_devices_cache() -> HashMap<String, CachedAccountDevice> {
    let now = now_unix_secs();
    let list = std::fs::read_to_string(client_account_cache_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<CachedAccountDevice>>(&s).ok())
        .unwrap_or_default();
    let mut map = HashMap::new();
    let mut pruned = false;
    for mut item in list {
        item.device_id = normalize_device_id(&item.device_id);
        if item.device_id.len() != 9 || now.saturating_sub(item.last_seen_unix) > ACCOUNT_DEVICE_TTL_SECS {
            pruned = true;
            continue;
        }
        map.insert(item.device_id.clone(), item);
    }
    if pruned {
        save_account_devices_cache(Some(&map));
    }
    map
}

fn save_account_devices_cache(map: Option<&HashMap<String, CachedAccountDevice>>) {
    let p = client_account_cache_path();
    match map {
        Some(m) if !m.is_empty() => {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let list: Vec<&CachedAccountDevice> = m.values().collect();
            let _ = std::fs::write(&p, serde_json::to_string_pretty(&list).unwrap_or_default());
        }
        _ => {
            let _ = std::fs::remove_file(&p);
        }
    }
}

fn sanitize_client_prefs(p: &mut ClientAppPrefs) {
    if p.theme != "dark" && p.theme != "light" {
        p.theme = "light".to_string();
    }
    if p.language != "vi" && p.language != "en" {
        p.language = "vi".to_string();
    }
    p.relay_server_url = server_pool::normalize_server_url(&p.relay_server_url)
        .unwrap_or_default();
    p.relay_backup_servers = p
        .relay_backup_servers
        .iter()
        .filter_map(|s| server_pool::normalize_server_url(s))
        .collect();
    p.moonlight.bitrate_mbps = p.moonlight.bitrate_mbps.clamp(5, 150);
    if !matches!(
        p.moonlight.display_mode.as_str(),
        "fullscreen" | "borderless" | "windowed"
    ) {
        p.moonlight.display_mode = "windowed".to_string();
    }
    if !matches!(
        p.moonlight.video_decoder.as_str(),
        "auto" | "hardware" | "software"
    ) {
        p.moonlight.video_decoder = "auto".to_string();
    }
    let trimmed_gpu = p.moonlight.video_gpu.trim();
    if trimmed_gpu.is_empty() || trimmed_gpu.eq_ignore_ascii_case("auto") {
        p.moonlight.video_gpu.clear();
    } else if trimmed_gpu.len() != p.moonlight.video_gpu.len() {
        p.moonlight.video_gpu = trimmed_gpu.to_string();
    }
    if !matches!(
        p.moonlight.video_codec.as_str(),
        "auto" | "H.264" | "HEVC" | "AV1"
    ) {
        p.moonlight.video_codec = "auto".to_string();
    }
    if !matches!(p.moonlight.audio_config.as_str(), "stereo" | "5.1" | "7.1") {
        p.moonlight.audio_config = "stereo".to_string();
    }
    if !matches!(
        p.moonlight.capture_sys_keys.as_str(),
        "never" | "fullscreen" | "always"
    ) {
        p.moonlight.capture_sys_keys = "fullscreen".to_string();
    }
}

fn load_prefs() -> ClientAppPrefs {
    let mut p = std::fs::read_to_string(client_prefs_path())
        .ok()
        .and_then(|s| serde_json::from_str::<ClientAppPrefs>(s.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default();
    sanitize_client_prefs(&mut p);
    p
}

fn save_prefs(prefs: &ClientAppPrefs) -> Result<()> {
    let p = client_prefs_path();
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(prefs)?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, body.as_bytes())?;
    for attempt in 0..5u8 {
        match std::fs::rename(&tmp, &p) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 4 => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                // Fallback direct write if rename was blocked by transient AV lock on Windows
                std::fs::write(&p, body.as_bytes())?;
                let _ = std::fs::remove_file(&tmp);
                return Ok(());
            }
        }
    }
    Ok(())
}

fn load_history() -> Vec<ConnectionHistoryEntry> {
    let mut list = std::fs::read_to_string(client_history_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<ConnectionHistoryEntry>>(&s).ok())
        .unwrap_or_default();
    let mut needs_save = false;
    for item in &mut list {
        item.device_id = normalize_device_id(&item.device_id);
        if let Some(ref pw) = item.saved_password_dpapi {
            if pw.is_empty() {
                item.saved_password_dpapi = None;
                needs_save = true;
            } else if !sysinfo::is_dpapi_protected(pw) {
                item.saved_password_dpapi = sysinfo::dpapi_protect_str(pw).ok();
                needs_save = true;
            }
        }
    }
    list.retain(|e| e.device_id.len() == 9);
    list.sort_by_key(|a| std::cmp::Reverse(a.last_connected_at));
    list.truncate(20);
    if needs_save {
        let _ = save_history(&list);
    }
    list
}

fn save_history(list: &[ConnectionHistoryEntry]) -> Result<()> {
    let p = client_history_path();
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&p, serde_json::to_string_pretty(list)?)?;
    Ok(())
}

fn client_known_mesh_peers_path() -> PathBuf {
    sysinfo::app_data_dir().join("iremote_known_mesh_peers.json")
}

fn load_known_mesh_peers() -> Vec<String> {
    std::fs::read_to_string(client_known_mesh_peers_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "127.0.0.1" && s != "::1")
        .take(32)
        .collect()
}

fn save_known_mesh_peers(list: &[String]) {
    let p = client_known_mesh_peers_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string_pretty(list) {
        let _ = std::fs::write(&p, raw);
    }
}

async fn remember_known_mesh_peers(state: &SharedState, candidates: &[String]) {
    if candidates.is_empty() {
        return;
    }
    let mut guard = state.known_mesh_peers.write().await;
    let mut changed = false;
    for raw in candidates {
        let t = raw.trim();
        if t.is_empty() || t == "127.0.0.1" || t == "::1" {
            continue;
        }
        if let Ok(ip) = t.parse::<std::net::IpAddr>() {
            if !standalone::is_allowed_private_peer(ip) || is_own_lan_ip(t) {
                continue;
            }
        } else if !t.contains('.') || t.contains('/') || t.contains(' ') {
            continue;
        }
        if let Some(pos) = guard.iter().position(|x| x.eq_ignore_ascii_case(t)) {
            if pos != 0 {
                let item = guard.remove(pos);
                guard.insert(0, item);
                changed = true;
            }
        } else {
            guard.insert(0, t.to_string());
            changed = true;
        }
    }
    if guard.len() > 32 {
        guard.truncate(32);
        changed = true;
    }
    if changed {
        save_known_mesh_peers(&guard);
    }
}

fn load_ishine_override_device_id() -> Option<String> {
    let p = sysinfo::app_data_dir().join("ishine_device_id.txt");
    let raw = std::fs::read_to_string(p).ok()?;
    let digits = normalize_device_id(&raw);
    if digits.len() == 9 {
        Some(digits)
    } else {
        None
    }
}

fn own_device_ids_from_parts(permanent_id: &str, override_id: Option<&str>) -> HashSet<String> {
    let mut ids = HashSet::new();
    let perm = normalize_device_id(permanent_id);
    if !perm.is_empty() {
        ids.insert(perm);
    }
    if let Some(ov) = override_id {
        let ov_norm = normalize_device_id(ov);
        if ov_norm.len() == 9 {
            ids.insert(ov_norm);
        }
    }
    ids
}

fn load_own_device_ids(permanent_id: &str) -> HashSet<String> {
    let ov = load_ishine_override_device_id();
    own_device_ids_from_parts(permanent_id, ov.as_deref())
}

fn load_saved_session() -> Option<SavedSession> {
    let mut needs_migrate = false;
    let session = std::fs::read_to_string(client_session_path())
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
    let p = client_session_path();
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
        if let Ok(hwnd) = window.hwnd() {
            // Ensure WS_CLIPCHILDREN on top-level Tauri window so WebView2 never overpaints/flickers over WS_CHILD D3D11 viewport.
            #[link(name = "user32")]
            extern "system" {
                fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
                fn SetWindowLongPtrW(hwnd: isize, index: i32, new_long: isize) -> isize;
            }
            const GWL_STYLE: i32 = -16;
            const WS_CLIPCHILDREN: isize = 0x0200_0000;
            unsafe {
                let st = GetWindowLongPtrW(hwnd.0 as isize, GWL_STYLE);
                if (st & WS_CLIPCHILDREN) == 0 {
                    let _ = SetWindowLongPtrW(hwnd.0 as isize, GWL_STYLE, st | WS_CLIPCHILDREN);
                }
            }
        }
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

#[derive(Debug, Clone, Serialize)]
struct ClientSessionInfo {
    tab_id: String,
    connected: bool,
    device_id: String,
    host_name: String,
    target_address: String,
    route: RouteTransport,
    latency_ms: Option<u64>,
    game_mode: bool,
    is_fullscreen: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ClientTransferProgressEvent {
    tab_id: String,
    #[serde(flatten)]
    event: iremote_tunnel::file_transfer::TransferProgressEvent,
}

#[derive(Debug, Clone, Serialize)]
struct StreamStageEvent {
    tab_id: String,
    pct: i32,
    stage: String,
    ready: bool,
}

#[derive(Debug, Clone, Serialize)]
struct SessionsSnapshot {
    sessions: Vec<ClientSessionInfo>,
    active_tab_id: Option<String>,
    is_fullscreen: bool,
}

struct ActiveConnection {
    seq: u64,
    info: ClientSessionInfo,
    is_fullscreen: bool,
    display_mode_id: i32,
    want_local_cursor: bool,
    cursor_sync_enabled: bool,
    tunnel: Option<Arc<ActiveClientTunnel>>,
    stdin_tx: Option<mpsc::UnboundedSender<String>>,
    core_child: Option<Child>,
    last_device_id: String,
}

#[derive(Debug, Clone, Serialize)]
struct ClientDeviceView {
    device_id: String,
    device_id_formatted: String,
    name: String,
    online: bool,
    /// `lan` (Green) | `relay` (Yellow) | `offline` (Grey)
    status_kind: String,
    /// `"account" | "local"`
    source: String,
    is_local: bool,
    requires_password: bool,
    direct_ip: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ClientHistoryItemView {
    device_id: String,
    device_id_formatted: String,
    host_name: String,
    last_connected_at: u64,
    has_saved_password: bool,
    online: bool,
    /// `lan` (Green) | `relay` (Yellow) | `offline` (Grey)
    status_kind: String,
}

#[derive(Debug, Clone, Serialize)]
struct ClientBootstrap {
    version: String,
    os_family: String,
    username: Option<String>,
    all_gpus: Vec<String>,
    prefs: ClientAppPrefs,
    session: Option<ClientSessionInfo>,
    sessions: Vec<ClientSessionInfo>,
    active_tab_id: Option<String>,
    is_fullscreen: bool,
}

struct SharedState {
    http: reqwest::Client,
    own_device_id: String,
    all_gpus: Vec<String>,
    prefs: RwLock<ClientAppPrefs>,
    prefs_save_lock: Mutex<()>,
    auth: RwLock<Option<SavedSession>>,
    auth_epoch: AtomicU64,
    active_server_url: RwLock<String>,
    device_server_map: Mutex<HashMap<String, String>>,
    local_host_cache: Mutex<HashMap<String, standalone::LocalDiscoveredHost>>,
    known_mesh_peers: RwLock<Vec<String>>,
    account_device_ids: RwLock<HashSet<String>>,
    account_devices_cache: RwLock<HashMap<String, CachedAccountDevice>>,
    history: RwLock<Vec<ConnectionHistoryEntry>>,
    sessions: Mutex<Vec<ActiveConnection>>,
    active_tab_id: RwLock<Option<String>>,
    clipboard_gate: ClipboardGateController,
    is_fullscreen: AtomicBool,
    bounds_seq: AtomicU64,
    last_topbar_px: AtomicI32,
    focus_seq: AtomicU64,
    connecting_devices: Mutex<HashSet<String>>,
    connect_op: Mutex<()>,
}

fn compute_viewport_bounds(
    app: &AppHandle,
    state: &SharedState,
    is_fullscreen: bool,
) -> (u64, i32, i32, i32, i32) {
    #[cfg(target_os = "windows")]
    {
        if let Some(win) = app.get_webview_window("main") {
            if let Ok(hwnd) = win.hwnd() {
                #[repr(C)]
                struct Rect {
                    left: i32,
                    top: i32,
                    right: i32,
                    bottom: i32,
                }
                #[link(name = "user32")]
                extern "system" {
                    fn GetClientRect(hwnd: isize, lp_rect: *mut Rect) -> i32;
                }
                let mut rc = Rect {
                    left: 0,
                    top: 0,
                    right: 1280,
                    bottom: 720,
                };
                unsafe {
                    let _ = GetClientRect(hwnd.0 as isize, &mut rc);
                }
                let cw = (rc.right - rc.left).max(16);
                let ch = (rc.bottom - rc.top).max(16);
                let scale = win.scale_factor().unwrap_or(1.0).max(0.5);
                let topbar_px = if is_fullscreen {
                    0
                } else {
                    let dom_top = state.last_topbar_px.load(Ordering::Acquire);
                    let raw = if dom_top > 0 {
                        dom_top
                    } else {
                        (54.0 * scale).round() as i32
                    };
                    raw.clamp(0, (ch - 16).max(0))
                };
                return (
                    hwnd.0 as usize as u64,
                    0,
                    topbar_px,
                    cw,
                    (ch - topbar_px).max(16),
                );
            }
        }
    }
    let _ = (app, state, is_fullscreen);
    (0, 0, 54, 1280, 666)
}

async fn emit_sessions_snapshot(app: &AppHandle, state: &SharedState) {
    let active_tab_id = state.active_tab_id.read().await.clone();
    let is_fullscreen = state.is_fullscreen.load(Ordering::Acquire);
    let sessions: Vec<ClientSessionInfo> = state
        .sessions
        .lock()
        .await
        .iter()
        .map(|c| c.info.clone())
        .collect();
    let snap = SessionsSnapshot {
        sessions,
        active_tab_id,
        is_fullscreen,
    };
    let _ = app.emit("sessions-updated", snap);
}

async fn sync_bounds_latest(app: &AppHandle, state: &SharedState) {
    let my_seq = state.bounds_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let active_id = state.active_tab_id.read().await.clone();
    let Some(active_id) = active_id else {
        return;
    };
    if state.bounds_seq.load(Ordering::SeqCst) != my_seq {
        return;
    }
    let is_fs = state.is_fullscreen.load(Ordering::Acquire);
    let (_, vx, vy, vw, vh) = compute_viewport_bounds(app, state, is_fs);
    let guard = state.sessions.lock().await;
    if state.bounds_seq.load(Ordering::SeqCst) != my_seq {
        return;
    }
    for conn in guard.iter() {
        if conn.info.tab_id == active_id {
            if let Some(ref tx) = conn.stdin_tx {
                let _ = tx.send(format!("BOUNDS {vx} {vy} {vw} {vh}\n"));
            }
        }
    }
}

async fn sync_active_tab_visibility(app: &AppHandle, state: &SharedState) {
    let active_id = state.active_tab_id.read().await.clone();
    let want_fs = {
        let guard = state.sessions.lock().await;
        active_id
            .as_deref()
            .and_then(|id| guard.iter().find(|c| c.info.tab_id == id))
            .map(|c| c.is_fullscreen)
            .unwrap_or(false)
    };
    if state.is_fullscreen.swap(want_fs, Ordering::SeqCst) != want_fs {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_fullscreen(want_fs);
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    let (_, vx, vy, vw, vh) = compute_viewport_bounds(app, state, want_fs);
    let mut active_seq = 0u64;
    {
        let guard = state.sessions.lock().await;
        for conn in guard.iter() {
            let is_target = active_id.as_deref() == Some(conn.info.tab_id.as_str());
            if let Some(ref tx) = conn.stdin_tx {
                if is_target {
                    active_seq = conn.seq;
                    let _ = tx.send(format!("BOUNDS {vx} {vy} {vw} {vh}\n"));
                    let _ = tx.send(format!("FULLSCREEN {}\n", if want_fs { 1 } else { 0 }));
                    let _ = tx.send(format!("DISPLAY_MODE {}\n", conn.display_mode_id));
                    let _ = tx.send("SHOW 1\n".to_string());
                    if let Some(ref t) = conn.tunnel {
                        t.set_local_cursor_mode(conn.want_local_cursor && conn.cursor_sync_enabled);
                    }
                } else {
                    if let Some(ref t) = conn.tunnel {
                        t.set_local_cursor_mode(false);
                    }
                    let _ = tx.send("CURSOR -1\n".to_string());
                    let _ = tx.send("HIDE\n".to_string());
                }
            } else if !is_target {
                if let Some(ref t) = conn.tunnel {
                    t.set_local_cursor_mode(false);
                }
            }
        }
    }
    state.clipboard_gate.set_active(active_seq);
    emit_sessions_snapshot(app, state).await;
}

#[derive(Deserialize)]
struct CoreStreamEvent {
    event: String,
    pin: Option<String>,
    code: Option<i32>,
    message: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn spawn_iremote_core(
    target_host: &str,
    host_name: &str,
    port_offset: u16,
    is_remote: bool,
    route_kind: &str,
    host_vdd: &VirtualDisplayConfig,
    prefs: &MoonlightClientPrefs,
    parent_hwnd: u64,
    view_bounds: (i32, i32, i32, i32),
    game_mode: bool,
    is_en: bool,
) -> Result<(Child, mpsc::UnboundedSender<String>, ChildStdout)> {
    let bin = sysinfo::find_iremote_core_binary().ok_or_else(|| {
        anyhow::anyhow!(if is_en {
            "iRemote streaming core (engine\\iremote-core.exe) not found."
        } else {
            "Không tìm thấy nhân phát hình iRemote (engine\\iremote-core.exe)."
        })
    })?;

    let launch_cfg = serde_json::json!({
        "host_address": target_host,
        "host_name": host_name,
        "port_offset": port_offset,
        "width": host_vdd.width,
        "height": host_vdd.height,
        "fps": host_vdd.refresh_rate,
        "bitrate_mbps": prefs.bitrate_mbps,
        "display_mode": prefs.display_mode,
        "video_decoder": prefs.video_decoder,
        "video_gpu": prefs.video_gpu,
        "video_codec": prefs.video_codec,
        "audio_config": prefs.audio_config,
        "enable_audio": prefs.enable_audio,
        "vsync": prefs.vsync,
        "absolute_mouse": prefs.absolute_mouse,
        "capture_sys_keys": prefs.capture_sys_keys,
        "touch_trackpad": prefs.touch_trackpad,
        "swap_mouse_buttons": prefs.swap_mouse_buttons,
        "reverse_scroll": prefs.reverse_scroll,
        "allow_gamepad": prefs.allow_gamepad,
        "swap_face_buttons": prefs.swap_face_buttons,
        "force_gamepad_one": prefs.force_gamepad_one,
        "gamepad_mouse": prefs.gamepad_mouse,
        "background_gamepad": prefs.background_gamepad,
        "show_connection_quality": prefs.show_connection_quality,
        "show_config_warnings": prefs.show_config_warnings,
        "keep_awake": prefs.keep_awake,
        "is_remote": is_remote,
        "route_kind": route_kind,
        "parent_hwnd": parent_hwnd,
        "view_x": view_bounds.0,
        "view_y": view_bounds.1,
        "view_w": view_bounds.2,
        "view_h": view_bounds.3,
        "game_mode": game_mode,
        "hdr_enabled": host_vdd.hdr_enabled,
    });

    let mut cmd = sysinfo::silent_command(bin.to_string_lossy().as_ref());
    if let Some(dir) = bin.parent() {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

#[cfg(target_os = "windows")]
fn assign_child_to_kill_on_close_job(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct IoCounters {
        read_op: u64,
        write_op: u64,
        other_op: u64,
        read_bytes: u64,
        write_bytes: u64,
        other_bytes: u64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct BasicLimitInfo {
        per_proc_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        min_ws: usize,
        max_ws: usize,
        active_proc_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ExtendedLimitInfo {
        basic: BasicLimitInfo,
        io: IoCounters,
        process_mem_limit: usize,
        job_mem_limit: usize,
        peak_process_mem: usize,
        peak_job_mem: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attrs: *const std::ffi::c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(
            h_job: isize,
            info_class: u32,
            info: *const std::ffi::c_void,
            info_len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: isize, h_proc: isize) -> i32;
    }

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    static JOB_HANDLE: OnceLock<isize> = OnceLock::new();
    let job = *JOB_HANDLE.get_or_init(|| unsafe {
        let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if h != 0 {
            let mut info = ExtendedLimitInfo::default();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(
                h,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                (&info as *const ExtendedLimitInfo).cast(),
                std::mem::size_of::<ExtendedLimitInfo>() as u32,
            );
        }
        h
    });
    if job != 0 {
        unsafe {
            let _ = AssignProcessToJobObject(job, child.as_raw_handle() as isize);
        }
    }
}

    let mut child = cmd.spawn().map_err(|e| {
        warn!("Failed to spawn iremote-core ({}): {e}", bin.display());
        anyhow::anyhow!(if is_en {
            "Unable to launch the iRemote streaming core."
        } else {
            "Không thể khởi chạy nhân phát hình iRemote."
        })
    })?;
    #[cfg(target_os = "windows")]
    assign_child_to_kill_on_close_job(&child);

    let mut stdin = match child.stdin.take() {
        Some(s) => s,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!(if is_en {
                "Unable to open iRemote core control channel."
            } else {
                "Không thể mở kênh điều khiển nhân iRemote."
            });
        }
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!(if is_en {
                "Unable to open iRemote core status channel."
            } else {
                "Không thể mở kênh trạng thái nhân iRemote."
            });
        }
    };

    let cfg_line = format!("{}\n", serde_json::to_string(&launch_cfg)?);
    if let Err(err) = stdin.write_all(cfg_line.as_bytes()).and_then(|_| stdin.flush()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err.into());
    }

    // Dedicated ordered writer thread for ChildStdin so XFER_PROG / XFER_DONE / QUIT
    // never reorder and never block Tokio async workers.
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let mut s: ChildStdin = stdin;
        while let Some(line) = stdin_rx.blocking_recv() {
            if s.write_all(line.as_bytes()).is_err() || s.flush().is_err() {
                break;
            }
            if line.trim().eq_ignore_ascii_case("QUIT") {
                break;
            }
        }
    });

    Ok((child, stdin_tx, stdout))
}

#[allow(clippy::too_many_arguments)]
fn spawn_core_stdout_watcher(
    app: &AppHandle,
    session_seq: u64,
    tab_id: String,
    stdout: ChildStdout,
    rpc_tunnel: Option<Arc<ActiveClientTunnel>>,
    stdin_tx: mpsc::UnboundedSender<String>,
    cursor_sync_enabled: bool,
    initial_local_cursor: bool,
) {
    // Supervise iremote-core.exe stdout events AFTER ActiveConnection is stored in state.active
    // so fast-exit never races state.active assignment.
    let ah = app.clone();
    std::thread::spawn(move || {
        let exited_flag = Arc::new(AtomicBool::new(false));
        let pin_gen = Arc::new(AtomicU64::new(0));
        let mut active_pin_task: Option<tauri::async_runtime::JoinHandle<()>> = None;

        // Plan B Host cursor shape sync over QUIC stream 0x05 (Desktop Mode 0 ms local HW cursor).
        // Disabled on self-loopback or when sidecar tunnel is unavailable (safe fallback to video cursor).
        let cursor_task = if cursor_sync_enabled {
            rpc_tunnel.clone().map(|tun_c| {
                let exited_c = exited_flag.clone();
                let tx_c = stdin_tx.clone();
                tauri::async_runtime::spawn(async move {
                    tun_c
                        .run_cursor_sync(initial_local_cursor, move |shape_opt| {
                            if !exited_c.load(Ordering::Relaxed) {
                                let id = shape_opt.map(|s| s as i32).unwrap_or(-1);
                                let _ = tx_c.send(format!("CURSOR {id}\n"));
                            }
                        })
                        .await;
                })
            })
        } else {
            None
        };

        // Lightweight 1 Hz Host CPU% / RAM% sidecar telemetry poller (auto-aborted when core exits)
        let metrics_task = rpc_tunnel.clone().map(|tun_m| {
            let exited_m = exited_flag.clone();
            let tx_m = stdin_tx.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(600)).await;
                while !exited_m.load(Ordering::Relaxed) {
                    if let Some(m) = tun_m.fetch_host_metrics().await {
                        if exited_m.load(Ordering::Relaxed) {
                            break;
                        }
                        if tx_m
                            .send(format!("HOST_METRICS {} {}\n", m.cpu_percent, m.ram_percent))
                            .is_err()
                        {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            })
        });

        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<CoreStreamEvent>(trimmed) {
                match ev.event.as_str() {
                    "need_pin" => {
                        if let Some(pin) = ev.pin {
                            // Abort any previous in-flight AutoPairPin task before sending __CLEAR__ or new PIN.
                            if let Some(prev_task) = active_pin_task.take() {
                                prev_task.abort();
                            }
                            let my_gen = pin_gen.fetch_add(1, Ordering::SeqCst) + 1;
                            if let Some(tun) = rpc_tunnel.clone() {
                                let ah_pin = ah.clone();
                                let exited_c = exited_flag.clone();
                                let pin_gen_c = pin_gen.clone();
                                let is_helper_sentinel =
                                    pin == "__CLEAR__" || pin == "__REPAIR_CERTS__";
                                let stdin_tx_pin = stdin_tx.clone();
                                active_pin_task = Some(tauri::async_runtime::spawn(async move {
                                    // Delay slightly for actual PIN submit so Phase 1 HTTP reaches Sunshine first;
                                    // __CLEAR__ and __REPAIR_CERTS__ run immediately.
                                    if !is_helper_sentinel {
                                        tokio::time::sleep(Duration::from_millis(220)).await;
                                    }
                                    if exited_c.load(Ordering::Relaxed)
                                        || pin_gen_c.load(Ordering::SeqCst) != my_gen
                                    {
                                        return;
                                    }
                                    match tun
                                        .call_admin_rpc(AdminRpcRequest::AutoPairPin {
                                            pin: pin.clone(),
                                            client_name: "iRemote".to_string(),
                                        })
                                        .await
                                    {
                                        Ok(resp) if resp.ok => {
                                            if is_helper_sentinel {
                                                debug!("Zero-PIN helper ({pin}) completed on iShine");
                                            } else {
                                                info!("Zero-PIN auto-pairing step approved by iShine");
                                            }
                                        }
                                        Ok(resp) => {
                                            if !exited_c.load(Ordering::Relaxed)
                                                && pin_gen_c.load(Ordering::SeqCst) == my_gen
                                            {
                                                let err = resp.error.unwrap_or_else(|| {
                                                    "Máy Host từ chối ghép đôi tự động".to_string()
                                                });
                                                warn!("Zero-PIN AutoPairPin rejected by iShine: {err}");
                                                let _ = ah_pin.emit("stream-error", err);
                                                let _ = stdin_tx_pin.send("QUIT\n".to_string());
                                            }
                                        }
                                        Err(e) => {
                                            if !exited_c.load(Ordering::Relaxed)
                                                && pin_gen_c.load(Ordering::SeqCst) == my_gen
                                            {
                                                warn!("Zero-PIN AutoPairPin RPC error -> QUIT: {e:#}");
                                                let msg = "Không thể ghép đôi tự động với máy Host. Vui lòng thử lại.";
                                                let _ = ah_pin.emit("stream-error", msg);
                                                let _ = stdin_tx_pin.send("QUIT\n".to_string());
                                            }
                                        }
                                    }
                                }));
                            } else if pin != "__CLEAR__" && pin != "__REPAIR_CERTS__" {
                                // Direct LAN/Mesh sidecar failed -> fail fast instead of hanging 25s!
                                let msg = "Máy Host hiện đang ngoại tuyến hoặc chưa bật iShine.";
                                warn!("Zero-PIN aborted: control sidecar unavailable -> sending QUIT");
                                let _ = ah.emit("stream-error", msg);
                                let _ = stdin_tx.send("QUIT\n".to_string());
                            }
                        }
                    }
                    "cancel_xfer" => {
                        let tun_cancel = rpc_tunnel.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(tun) = tun_cancel {
                                let _ = tun.cancel_file_transfer().await;
                            }
                        });
                    }
                    "gather_windows" => {
                        let tun_gather = rpc_tunnel.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(tun) = tun_gather {
                                match tun.call_admin_rpc(AdminRpcRequest::GatherWindows).await {
                                    Ok(resp) if resp.ok => {
                                        info!("GatherWindows RPC ok: {}", resp.data);
                                    }
                                    Ok(resp) => {
                                        warn!("GatherWindows RPC rejected: {:?}", resp.error);
                                    }
                                    Err(err) => {
                                        warn!("GatherWindows RPC error: {err:#}");
                                    }
                                }
                            }
                        });
                    }
                    "toggle_fullscreen" => {
                        let ah_fs = ah.clone();
                        tauri::async_runtime::spawn(async move {
                            let st = ah_fs.state::<SharedState>();
                            {
                                let mut guard = st.sessions.lock().await;
                                if let Some(conn) = guard.iter_mut().find(|c| c.seq == session_seq) {
                                    conn.is_fullscreen = !conn.is_fullscreen;
                                    conn.display_mode_id = if conn.is_fullscreen { 2 } else { 1 };
                                    conn.info.is_fullscreen = conn.is_fullscreen;
                                }
                            }
                            sync_active_tab_visibility(&ah_fs, &st).await;
                        });
                    }
                    "set_display_mode" => {
                        let mode = ev.message.unwrap_or_else(|| "windowed".to_string());
                        let ah_dm = ah.clone();
                        tauri::async_runtime::spawn(async move {
                            let (want_fs, dm_id) = match mode.as_str() {
                                "fullscreen" => (true, 0),
                                "borderless" => (true, 2),
                                _ => (false, 1),
                            };
                            let st = ah_dm.state::<SharedState>();
                            {
                                let mut guard = st.sessions.lock().await;
                                if let Some(conn) = guard.iter_mut().find(|c| c.seq == session_seq) {
                                    conn.is_fullscreen = want_fs;
                                    conn.display_mode_id = dm_id;
                                    conn.info.is_fullscreen = want_fs;
                                }
                            }
                            sync_active_tab_visibility(&ah_dm, &st).await;
                        });
                    }
                    "stage" => {
                        let _ = ah.emit(
                            "stream-stage",
                            StreamStageEvent {
                                tab_id: tab_id.clone(),
                                pct: ev.code.unwrap_or(50).clamp(5, 99),
                                stage: ev.message.unwrap_or_else(|| "connecting".to_string()),
                                ready: false,
                            },
                        );
                    }
                    "first_frame" => {
                        let _ = ah.emit(
                            "stream-stage",
                            StreamStageEvent {
                                tab_id: tab_id.clone(),
                                pct: 100,
                                stage: "ready".to_string(),
                                ready: true,
                            },
                        );
                    }
                    "cursor_mode" => {
                        let want_local = ev.code.unwrap_or(0) != 0;
                        let ah_cm = ah.clone();
                        tauri::async_runtime::spawn(async move {
                            let st = ah_cm.state::<SharedState>();
                            let active_id = st.active_tab_id.read().await.clone();
                            let mut guard = st.sessions.lock().await;
                            if let Some(conn) = guard.iter_mut().find(|c| c.seq == session_seq) {
                                conn.want_local_cursor = want_local && conn.cursor_sync_enabled;
                                let is_active_tab = active_id.as_deref()
                                    == Some(conn.info.tab_id.as_str());
                                let effective = is_active_tab && conn.want_local_cursor;
                                if let Some(ref t) = conn.tunnel {
                                    t.set_local_cursor_mode(effective);
                                }
                                if !effective {
                                    if let Some(ref tx) = conn.stdin_tx {
                                        let _ = tx.send("CURSOR -1\n".to_string());
                                    }
                                }
                            }
                        });
                    }
                    "warning" => {
                        if let Some(msg) = ev.message {
                            warn!("iremote-core warning: {msg}");
                            let _ = ah.emit("stream-error", msg);
                        }
                    }
                    "error" => {
                        if let Some(msg) = ev.message {
                            warn!("iremote-core error: {msg}");
                            let _ = ah.emit("stream-error", msg);
                        }
                    }
                    _ => {}
                }
            }
        }
        exited_flag.store(true, Ordering::Relaxed);
        if let Some(ref tun_end) = rpc_tunnel {
            tun_end.set_local_cursor_mode(false);
        }
        if let Some(ct) = cursor_task {
            ct.abort();
        }
        if let Some(mt) = metrics_task {
            mt.abort();
        }
        if let Some(prev_task) = active_pin_task.take() {
            prev_task.abort();
        }

        // Native child stream exited -> remove only this tab and seamlessly switch focus.
        let ah_done = ah.clone();
        tauri::async_runtime::spawn(async move {
            let st = ah_done.state::<SharedState>();
            let taken = {
                let mut guard = st.sessions.lock().await;
                guard
                    .iter()
                    .position(|c| c.seq == session_seq)
                    .map(|idx| guard.remove(idx))
            };
            if let Some(mut conn) = taken {
                let closed_tab_id = conn.info.tab_id.clone();
                if let Some(mut ch) = conn.core_child.take() {
                    let _ = tokio::task::spawn_blocking(move || {
                        for _ in 0..40 {
                            if let Ok(Some(_)) = ch.try_wait() {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(75));
                        }
                        let _ = ch.kill();
                        let _ = ch.wait();
                    })
                    .await;
                }
                if let Some(t) = conn.tunnel.take() {
                    t.disconnect().await;
                }

                let remaining_fallback = {
                    let guard = st.sessions.lock().await;
                    guard.last().map(|c| c.info.tab_id.clone())
                };
                {
                    let mut active_w = st.active_tab_id.write().await;
                    if active_w.as_deref() == Some(closed_tab_id.as_str()) {
                        *active_w = remaining_fallback.clone();
                    }
                }
                if remaining_fallback.is_none()
                    && st.is_fullscreen.swap(false, Ordering::SeqCst)
                {
                    if let Some(win) = ah_done.get_webview_window("main") {
                        let _ = win.set_fullscreen(false);
                    }
                }
                sync_active_tab_visibility(&ah_done, &st).await;
            }
        });
    });
}

fn stop_core_process_blocking(stdin_tx: Option<mpsc::UnboundedSender<String>>, child_opt: Option<Child>) {
    if let Some(tx) = stdin_tx {
        let _ = tx.send("QUIT\n".to_string());
    }
    if let Some(mut child) = child_opt {
        // Allow up to 3.0s for iremote-core.exe to cleanly send /cancel to Sunshine so Host VDD hides.
        for _ in 0..40 {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(75));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

async fn stop_core_process_async(conn: &mut ActiveConnection) {
    let tx = conn.stdin_tx.take();
    let ch = conn.core_child.take();
    if tx.is_some() || ch.is_some() {
        let _ = tokio::task::spawn_blocking(move || stop_core_process_blocking(tx, ch)).await;
    }
}

#[tauri::command]
async fn get_bootstrap(state: State<'_, SharedState>) -> Result<ClientBootstrap, String> {
    let prefs = state.prefs.read().await.clone();
    let username = state.auth.read().await.as_ref().map(|a| a.username.clone());
    let active_tab_id = state.active_tab_id.read().await.clone();
    let is_fullscreen = state.is_fullscreen.load(Ordering::Acquire);
    let sessions: Vec<ClientSessionInfo> = state
        .sessions
        .lock()
        .await
        .iter()
        .map(|c| c.info.clone())
        .collect();
    let session = active_tab_id
        .as_ref()
        .and_then(|id| sessions.iter().find(|s| &s.tab_id == id).cloned())
        .or_else(|| sessions.first().cloned());
    Ok(ClientBootstrap {
        version: APP_VERSION.to_string(),
        os_family: sysinfo::ui_os_family().to_string(),
        username,
        all_gpus: state.all_gpus.clone(),
        prefs,
        session,
        sessions,
        active_tab_id,
        is_fullscreen,
    })
}

#[tauri::command]
async fn login(
    state: State<'_, SharedState>,
    username: String,
    password: String,
    totp_code: Option<String>,
) -> Result<String, String> {
    let prefs = state.prefs.read().await.clone();
    let is_en = prefs.language == "en";
    if !prefs.relay_enabled {
        return Err(if is_en {
            "Relay Server is disabled (LAN/Mesh mode). Enable Relay Server on the Home screen to sign in."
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
                warn!("Client login network error on server #{idx} ({srv_url}): {e}");
                last_err = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                continue;
            }
        };

        if !resp.status().is_success() {
            let code = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if server_pool::should_failover_status(code) {
                warn!("Client login server #{idx} ({srv_url}) returned {code}, failing over");
                last_err = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                continue;
            }
            return Err(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
        }

        let data: LoginResponse = resp.json().await.map_err(|e| {
            warn!("Client login invalid JSON response from {srv_url}: {e}");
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
        username: data.username.clone(),
        access_token: data.access_token.clone(),
        server_tokens: HashMap::new(),
        account_lan_secret: data.account_lan_secret.clone(),
    };
    saved.set_token_for_server(&authed_url, data.access_token);

    // Best-effort parallel pre-auth to backup servers in the same TOTP window for instant failover.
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

    persist_session(Some(&saved));
    *state.auth.write().await = Some(saved);
    state.auth_epoch.fetch_add(1, Ordering::AcqRel);
    *state.active_server_url.write().await = authed_url;
    Ok(data.username)
}

async fn clear_client_account_state(state: &SharedState) {
    state.auth_epoch.fetch_add(1, Ordering::AcqRel);
    persist_session(None);
    save_account_devices_cache(None);
    *state.auth.write().await = None;
    *state.active_server_url.write().await = String::new();
    state.account_device_ids.write().await.clear();
    state.account_devices_cache.write().await.clear();
    state.device_server_map.lock().await.clear();
}

#[tauri::command]
async fn logout(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    clear_client_account_state(&state).await;
    let _ = disconnect_inner(&app, &state).await;
    Ok(())
}

fn is_own_lan_ip(ip: &str) -> bool {
    if ip == "127.0.0.1" || ip == "::1" {
        return true;
    }
    if let Some(my_lan) = sysinfo::detect_lan_ip() {
        if my_lan == ip {
            return true;
        }
    }
    for vpn in sysinfo::detect_all_mesh_vpns() {
        if vpn.ip == ip {
            return true;
        }
    }
    false
}

/// Verify that `ip:47989` responds with a real Sunshine `/serverinfo` XML matching the expected
/// Host machine name (case-insensitive substring or `iShine` default) to prevent colliding RFC1918
/// LAN IPs from connecting to a wrong local machine.
async fn verify_direct_sunshine_host(ip: &str, expected_host_name: &str, timeout_ms: u64) -> Option<u64> {
    let rtt = probe_direct_sunshine_ms(ip, 47989, timeout_ms).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.max(450)))
        .pool_max_idle_per_host(0)
        .build()
        .ok()?;
    let url = format!("http://{ip}:47989/serverinfo");
    let xml = client
        .get(&url)
        .header(reqwest::header::CONNECTION, "close")
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    if !xml.contains("<hostname>") {
        return None;
    }
    // Accept if Sunshine's hostname is generic "iShine"/"Sunshine" or matches expected_host_name.
    if let (Some(s), Some(e)) = (xml.find("<hostname>"), xml.find("</hostname>")) {
        if s + 10 <= e {
            let reported = xml[s + 10..e].trim();
            let exp = expected_host_name.trim();
            if !reported.is_empty()
                && !exp.is_empty()
                && !reported.eq_ignore_ascii_case("iShine")
                && !reported.eq_ignore_ascii_case("Sunshine")
                && !reported.eq_ignore_ascii_case(exp)
            {
                warn!(
                    "Rejected direct LAN probe {ip}: reported hostname '{reported}' != expected '{exp}'"
                );
                return None;
            }
        }
    }
    Some(rtt)
}

async fn resolve_status_kind(
    online: bool,
    lan_ip: Option<&str>,
    netbird_ip: Option<&str>,
) -> String {
    if !online {
        return "offline".to_string();
    }
    if let Some(ip) = lan_ip {
        if !is_own_lan_ip(ip) && probe_direct_sunshine_ms(ip, 47989, 250).await.is_some() {
            return "lan".to_string();
        }
    }
    if let Some(mip) = netbird_ip {
        if !is_own_lan_ip(mip) && probe_direct_sunshine_ms(mip, 47989, 900).await.is_some() {
            return "lan".to_string();
        }
    }
    "relay".to_string()
}

#[tauri::command]
async fn list_devices(
    app: AppHandle,
    state: State<'_, SharedState>,
    force: Option<bool>,
) -> Result<Vec<ClientDeviceView>, String> {
    let prefs = state.prefs.read().await.clone();
    let auth_opt = state.auth.read().await.clone();
    let is_en = prefs.language == "en";
    let force_scan = force.unwrap_or(false);
    let own_ids = load_own_device_ids(&state.own_device_id);

    // Combine persistent known_mesh_peers + history direct IPs as extra unicast peers for local/mesh discovery.
    let extra_peers: Vec<String> = if prefs.discover_local_devices {
        let mut peers = state.known_mesh_peers.read().await.clone();
        for e in state.history.read().await.iter() {
            if let Some(ref dip) = e.direct_ip {
                if !peers.iter().any(|x| x.eq_ignore_ascii_case(dip)) {
                    peers.push(dip.clone());
                }
            }
        }
        peers
    } else {
        Vec::new()
    };

    let relay_fut = async {
        if !prefs.relay_enabled {
            return Ok::<Option<(HashMap<String, (usize, String, DeviceSummary)>, Option<String>)>, String>(None);
        }
        let Some(auth) = auth_opt.clone() else {
            return Ok(None);
        };
        let candidates = server_pool::build_server_candidates(
            &prefs.relay_server_url,
            &prefs.relay_backup_servers,
        );
        if candidates.is_empty() {
            return Ok(None);
        }

        let mut set = tokio::task::JoinSet::new();
        for (idx, srv_url) in candidates.iter().enumerate() {
            let Some(tok) = auth.token_for_server(srv_url) else {
                continue;
            };
            let http = state.http.clone();
            let srv = srv_url.clone();
            set.spawn(async move {
                let resp = match http
                    .get(format!("{srv}/api/v1/devices"))
                    .bearer_auth(&tok)
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        warn!("list_devices network error on server #{idx} ({srv}): {e}");
                        return Err((
                            false,
                            iremote_proto::format_network_error(&e.to_string(), is_en),
                        ));
                    }
                };
                if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
                    return Err((true, "UNAUTHORIZED".to_string()));
                }
                if !resp.status().is_success() {
                    let code = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    warn!("list_devices server #{idx} ({srv}) returned {code}: {body}");
                    return Err((false, iremote_proto::format_api_error(code.as_u16(), &body, is_en)));
                }
                let parsed: Vec<DeviceSummary> = resp.json().await.map_err(|e| {
                    warn!("list_devices invalid JSON from {srv}: {e}");
                    (
                        false,
                        if is_en {
                            "Invalid response from server."
                        } else {
                            "Phản hồi từ máy chủ không hợp lệ."
                        }
                        .to_string(),
                    )
                })?;
                Ok((idx, srv, parsed))
            });
        }

        if set.is_empty() {
            return Ok(None);
        }

        let mut merged: HashMap<String, (usize, String, DeviceSummary)> = HashMap::new();
        let mut success_count = 0usize;
        let mut attempted_count = 0usize;
        let mut unauthorized_count = 0usize;
        let mut last_err: Option<String> = None;
        let mut first_ok: Option<(usize, String)> = None;

        while let Some(res) = set.join_next().await {
            attempted_count += 1;
            match res {
                Ok(Ok((idx, srv_url, list))) => {
                    success_count += 1;
                    if first_ok.as_ref().is_none_or(|(bi, _)| idx < *bi) {
                        first_ok = Some((idx, srv_url.clone()));
                    }
                    for d in list {
                        let clean = normalize_device_id(&d.device_id);
                        if clean.is_empty() {
                            continue;
                        }
                        match merged.get_mut(&clean) {
                            None => {
                                merged.insert(clean, (idx, srv_url.clone(), d));
                            }
                            Some((cur_idx, cur_srv, cur_d)) => {
                                let should_replace = (!cur_d.online && d.online)
                                    || (cur_d.online == d.online
                                        && (idx < *cur_idx
                                            || (cur_d.lan_ip.is_none() && d.lan_ip.is_some())));
                                if should_replace {
                                    *cur_idx = idx;
                                    *cur_srv = srv_url.clone();
                                    *cur_d = d;
                                }
                            }
                        }
                    }
                }
                Ok(Err((is_unauth, msg))) => {
                    if is_unauth {
                        unauthorized_count += 1;
                    }
                    last_err = Some(msg);
                }
                Err(_) => {}
            }
        }

        if success_count == 0 {
            if attempted_count > 0 && unauthorized_count == attempted_count {
                return Err("UNAUTHORIZED".to_string());
            }
            return Err(last_err.unwrap_or_else(|| {
                if is_en {
                    "Unable to reach any Relay Server."
                } else {
                    "Không thể kết nối tới bất kỳ Relay Server nào."
                }
                .to_string()
            }));
        }

        Ok(Some((merged, first_ok.map(|(_, u)| u))))
    };

    let local_fut = async {
        if !prefs.discover_local_devices {
            return Vec::new();
        }
        standalone::discover_local_hosts(&state.http, &extra_peers, 500, force_scan).await
    };

    let (relay_res, local_hosts_raw) = tokio::join!(relay_fut, local_fut);

    let mut discovered_mesh_ips: Vec<String> = Vec::new();
    let mut local_map: HashMap<String, standalone::LocalDiscoveredHost> = HashMap::new();
    for h in local_hosts_raw {
        if own_ids.contains(&h.device_id) {
            continue;
        }
        if let Some(ref mip) = h.netbird_ip {
            discovered_mesh_ips.push(mip.clone());
        }
        if h.via != "lan" {
            discovered_mesh_ips.push(h.ip.clone());
        }
        for mp in &h.mesh_peers {
            discovered_mesh_ips.push(mp.clone());
        }
        local_map.insert(h.device_id.clone(), h);
    }
    *state.local_host_cache.lock().await = local_map.clone();

    let mut relay_err: Option<String> = None;
    let mut merged_account: HashMap<String, (usize, String, DeviceSummary)> = HashMap::new();
    let mut relay_succeeded = false;

    let is_authenticated = auth_opt.is_some();
    match relay_res {
        Ok(Some((map, first_ok_url))) => {
            relay_succeeded = true;
            if let Some(u) = first_ok_url {
                *state.active_server_url.write().await = u;
            }
            merged_account = map;
        }
        Ok(None) => {
            if !is_authenticated {
                state.account_device_ids.write().await.clear();
                state.account_devices_cache.write().await.clear();
                save_account_devices_cache(None);
            } else {
                let now = now_unix_secs();
                let mut cache_w = state.account_devices_cache.write().await;
                let before = cache_w.len();
                cache_w.retain(|_, v| now.saturating_sub(v.last_seen_unix) <= ACCOUNT_DEVICE_TTL_SECS);
                if cache_w.len() != before {
                    save_account_devices_cache(Some(&cache_w));
                }
                let mut acct_ids = HashSet::new();
                acct_ids.extend(own_ids.iter().cloned());
                acct_ids.extend(cache_w.keys().cloned());
                *state.account_device_ids.write().await = acct_ids;
            }
        }
        Err(e) if e == "UNAUTHORIZED" => {
            clear_client_account_state(&state).await;
            let _ = app.emit("auth-expired", ());
            relay_err = Some(
                if is_en {
                    "Session expired. Please sign in again."
                } else {
                    "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại."
                }
                .to_string(),
            );
        }
        Err(e) => {
            let now = now_unix_secs();
            let mut cache_w = state.account_devices_cache.write().await;
            let before_len = cache_w.len();
            cache_w.retain(|_, v| now.saturating_sub(v.last_seen_unix) <= ACCOUNT_DEVICE_TTL_SECS);
            if cache_w.len() != before_len {
                save_account_devices_cache(Some(&cache_w));
            }
            *state.account_device_ids.write().await = cache_w.keys().cloned().collect();
            relay_err = Some(e);
        }
    }

    if relay_succeeded {
        for (_clean, (_idx, _srv, d)) in &merged_account {
            if let Some(ref mip) = d.netbird_ip {
                discovered_mesh_ips.push(mip.clone());
            }
        }
        let now = now_unix_secs();
        let mut cache_w = state.account_devices_cache.write().await;
        // Authoritatively prune devices removed/logged out from this account on the Relay Server.
        cache_w.retain(|k, _| merged_account.contains_key(k));
        for (clean, (_idx, _srv, d)) in &merged_account {
            let last_seen = if d.online {
                now
            } else {
                d.last_seen_unix
            };
            if now.saturating_sub(last_seen) <= ACCOUNT_DEVICE_TTL_SECS {
                cache_w.insert(
                    clean.clone(),
                    CachedAccountDevice {
                        device_id: clean.clone(),
                        name: d.name.clone(),
                        last_seen_unix: last_seen,
                    },
                );
            } else {
                cache_w.remove(clean);
            }
        }
        cache_w.retain(|_, v| now.saturating_sub(v.last_seen_unix) <= ACCOUNT_DEVICE_TTL_SECS);
        save_account_devices_cache(Some(&cache_w));

        let mut acct_ids = HashSet::new();
        acct_ids.extend(own_ids.iter().cloned());
        for clean in merged_account.keys() {
            acct_ids.insert(clean.clone());
        }
        for clean in cache_w.keys() {
            acct_ids.insert(clean.clone());
        }
        drop(cache_w);
        *state.account_device_ids.write().await = acct_ids.clone();

        {
            let mut dmap = state.device_server_map.lock().await;
            for (clean, (_idx, srv, d)) in &merged_account {
                if d.online {
                    dmap.insert(clean.clone(), srv.clone());
                }
            }
        }

        // Keep Lịch sử strictly for non-account devices: prune if any historical host was later added to this account.
        let mut hist = state.history.write().await;
        let before = hist.len();
        hist.retain(|e| !acct_ids.contains(&e.device_id));
        if hist.len() != before {
            let _ = save_history(&hist);
            let _ = app.emit("history-updated", ());
        }
    }

    if !discovered_mesh_ips.is_empty() {
        remember_known_mesh_peers(&state, &discovered_mesh_ips).await;
    }

    let effective_acct_ids = state.account_device_ids.read().await.clone();

    // Online-only + strict 1 ID = 1 row deduplication (`local_map` prioritized when `discover_local_devices` is ON).
    let mut local_views: Vec<ClientDeviceView> = local_map
        .values()
        .map(|l| {
            let is_acct_owned = is_authenticated && effective_acct_ids.contains(&l.device_id);
            let relay_online_acct = relay_succeeded
                && merged_account
                    .get(&l.device_id)
                    .is_some_and(|(_, _, d)| d.online);
            // Only allow passwordless 1-click connect when Host actually supports account auth (logged in)
            // or is currently online under this same account on the Relay Server.
            let can_zero_pw = is_acct_owned && (l.supports_account_auth || relay_online_acct);
            ClientDeviceView {
                device_id_formatted: format_device_id(&l.device_id),
                device_id: l.device_id.clone(),
                name: l.host_name.clone(),
                online: true,
                status_kind: "lan".to_string(),
                source: if can_zero_pw {
                    "account".to_string()
                } else {
                    "local".to_string()
                },
                is_local: true,
                requires_password: !can_zero_pw,
                direct_ip: Some(l.ip.clone()),
            }
        })
        .collect();
    local_views.sort_by(|a, b| a.name.cmp(&b.name));

    let mut account_views: Vec<ClientDeviceView> = Vec::new();
    if relay_succeeded {
        let filtered: Vec<(String, DeviceSummary)> = merged_account
            .into_iter()
            .filter(|(clean, (_, _, d))| {
                !own_ids.contains(clean) && !local_map.contains_key(clean) && d.online
            })
            .map(|(clean, (_, _, d))| (clean, d))
            .collect();

        let mut set = tokio::task::JoinSet::new();
        for (idx, (clean, d)) in filtered.into_iter().enumerate() {
            set.spawn(async move {
                let status_kind = resolve_status_kind(
                    true,
                    d.lan_ip.as_deref(),
                    d.netbird_ip.as_deref(),
                )
                .await;
                let direct_ip = d.lan_ip.clone().or(d.netbird_ip.clone());
                (
                    idx,
                    ClientDeviceView {
                        device_id_formatted: format_device_id(&clean),
                        device_id: clean,
                        name: d.name,
                        online: true,
                        status_kind,
                        source: "account".to_string(),
                        is_local: false,
                        requires_password: false,
                        direct_ip,
                    },
                )
            });
        }
        let mut indexed = Vec::new();
        while let Some(res) = set.join_next().await {
            if let Ok(item) = res {
                indexed.push(item);
            }
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        account_views = indexed.into_iter().map(|(_, v)| v).collect();
        account_views.sort_by(|a, b| a.name.cmp(&b.name));
    }

    let mut out = Vec::with_capacity(local_views.len() + account_views.len());
    out.extend(local_views);
    out.extend(account_views);

    if out.is_empty() {
        if let Some(err) = relay_err {
            return Err(err);
        }
    }
    Ok(out)
}

#[tauri::command]
async fn list_history_devices(
    state: State<'_, SharedState>,
) -> Result<Vec<ClientHistoryItemView>, String> {
    let own_ids = load_own_device_ids(&state.own_device_id);
    let acct_ids = state.account_device_ids.read().await.clone();
    let snapshot: Vec<ConnectionHistoryEntry> = state
        .history
        .read()
        .await
        .iter()
        .filter(|e| !own_ids.contains(&e.device_id) && !acct_ids.contains(&e.device_id))
        .cloned()
        .collect();

    if snapshot.is_empty() {
        return Ok(Vec::new());
    }

    let (discover_local, relay_enabled, relay_url, relay_backups) = {
        let p = state.prefs.read().await;
        (
            p.discover_local_devices,
            p.relay_enabled,
            p.relay_server_url.clone(),
            p.relay_backup_servers.clone(),
        )
    };
    let auth_opt = state.auth.read().await.clone();
    let mut status_map: HashMap<String, (usize, String, HistoryDeviceStatus)> = HashMap::new();

    if relay_enabled {
        if let Some(auth) = auth_opt {
            let candidates = server_pool::build_server_candidates(&relay_url, &relay_backups);
            let ids: Vec<String> = snapshot.iter().map(|e| e.device_id.clone()).collect();
            let mut tasks = tokio::task::JoinSet::new();
            for (idx, srv_url) in candidates.into_iter().enumerate() {
                let Some(tok) = auth.token_for_server(&srv_url) else {
                    continue;
                };
                let http = state.http.clone();
                let ids_c = ids.clone();
                tasks.spawn(async move {
                    let resp = http
                        .post(format!("{srv_url}/api/v1/devices/status"))
                        .bearer_auth(&tok)
                        .timeout(Duration::from_secs(4))
                        .json(&HistoryStatusRequest { device_ids: ids_c })
                        .send()
                        .await
                        .ok()?;
                    if !resp.status().is_success() {
                        return None;
                    }
                    let list: Vec<HistoryDeviceStatus> = resp.json().await.ok()?;
                    Some((idx, srv_url, list))
                });
            }
            while let Some(res) = tasks.join_next().await {
                if let Ok(Some((idx, srv_url, list))) = res {
                    for st in list {
                        let clean = normalize_device_id(&st.device_id);
                        if clean.is_empty() {
                            continue;
                        }
                        match status_map.get_mut(&clean) {
                            None => {
                                status_map.insert(clean, (idx, srv_url.clone(), st));
                            }
                            Some((cur_idx, cur_srv, cur_st)) => {
                                let should_replace = (!cur_st.online && st.online)
                                    || (cur_st.online == st.online && idx < *cur_idx);
                                if should_replace {
                                    *cur_idx = idx;
                                    *cur_srv = srv_url.clone();
                                    *cur_st = st;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !status_map.is_empty() {
        let mut dmap = state.device_server_map.lock().await;
        for (clean, (_idx, srv, st)) in &status_map {
            if st.online {
                dmap.insert(clean.clone(), srv.clone());
            }
        }
    }

    let local_cache_snap = state.local_host_cache.lock().await.clone();
    let mut name_updates: Vec<(String, String)> = Vec::new();
    let mut probe_set = tokio::task::JoinSet::new();
    for (idx, entry) in snapshot.into_iter().enumerate() {
        let st_opt = status_map.get(&entry.device_id).map(|(_, _, st)| st.clone());
        if let Some(ref st) = st_opt {
            if !st.name.trim().is_empty() && st.name != entry.host_name {
                name_updates.push((entry.device_id.clone(), st.name.clone()));
            }
        }
        let local_hit = local_cache_snap.get(&entry.device_id).cloned();
        let http = state.http.clone();
        probe_set.spawn(async move {
            let (mut host_name, mut online, mut status_kind) = if let Some(st) = st_opt {
                let resolved_name = if st.name.trim().is_empty() {
                    entry.host_name.clone()
                } else {
                    st.name.clone()
                };
                let sk = resolve_status_kind(
                    st.online,
                    st.lan_ip.as_deref(),
                    st.netbird_ip.as_deref(),
                )
                .await;
                (resolved_name, st.online, sk)
            } else {
                (entry.host_name.clone(), false, "offline".to_string())
            };

            if (discover_local || !relay_enabled) && (!online || status_kind != "lan") {
                if discover_local {
                    if let Some(lh) = local_hit {
                        if !lh.host_name.trim().is_empty() {
                            host_name = lh.host_name;
                        }
                        online = true;
                        status_kind = "lan".to_string();
                    }
                }
                if !online || status_kind != "lan" {
                    if let Some(ref dip) = entry.direct_ip {
                        let dip_trimmed = dip.trim();
                        if !dip_trimmed.is_empty() && !is_own_lan_ip(dip_trimmed) {
                            let ping_url = if dip_trimmed.contains(':') {
                                format!(
                                    "http://[{dip_trimmed}]:{}/standalone/ping",
                                    standalone::STANDALONE_CONTROL_PORT
                                )
                            } else {
                                format!(
                                    "http://{dip_trimmed}:{}/standalone/ping",
                                    standalone::STANDALONE_CONTROL_PORT
                                )
                            };
                            if let Ok(resp) = http
                                .get(ping_url)
                                .timeout(Duration::from_millis(1200))
                                .send()
                                .await
                            {
                                if resp.status().is_success() {
                                    if let Ok(ping) = resp.json::<standalone::StandalonePingResponse>().await {
                                        if ping.device_id == entry.device_id {
                                            if !ping.host_name.trim().is_empty() {
                                                host_name = ping.host_name;
                                            }
                                            online = true;
                                            status_kind = "lan".to_string();
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            (
                idx,
                ClientHistoryItemView {
                    device_id_formatted: format_device_id(&entry.device_id),
                    device_id: entry.device_id,
                    host_name,
                    last_connected_at: entry.last_connected_at,
                    has_saved_password: entry
                        .saved_password_dpapi
                        .as_deref()
                        .is_some_and(|s| !s.is_empty()),
                    online,
                    status_kind,
                },
            )
        });
    }
    let mut indexed = Vec::new();
    while let Some(res) = probe_set.join_next().await {
        if let Ok(item) = res {
            indexed.push(item);
        }
    }
    indexed.sort_by_key(|(idx, _)| *idx);
    let out: Vec<ClientHistoryItemView> = indexed.into_iter().map(|(_, v)| v).collect();

    if !name_updates.is_empty() {
        let mut hist = state.history.write().await;
        let mut changed = false;
        for (id, new_name) in name_updates {
            if let Some(e) = hist.iter_mut().find(|x| x.device_id == id) {
                if e.host_name != new_name {
                    e.host_name = new_name;
                    changed = true;
                }
            }
        }
        if changed {
            let _ = save_history(&hist);
        }
    }

    Ok(out)
}

async fn connect_inner(
    app: &AppHandle,
    state: &SharedState,
    device_id: String,
    session_password: String,
    same_account_quick_connect: bool,
    use_saved_history_password: bool,
) -> Result<ClientSessionInfo, String> {
    let is_en = state.prefs.read().await.language == "en";
    let trimmed_target = device_id.trim().to_string();
    let is_direct_target = server_pool::is_direct_host_target(&trimmed_target);
    let clean_id = normalize_device_id(&trimmed_target);
    let dedup_key = if is_direct_target {
        trimmed_target.to_ascii_lowercase()
    } else {
        if clean_id.len() != 9 {
            return Err(if is_en {
                "Device ID must be 9 digits (or enter a direct IP / hostname)."
            } else {
                "ID thiết bị phải gồm đúng 9 chữ số (hoặc nhập địa chỉ IP / hostname)."
            }
            .to_string());
        }
        clean_id.clone()
    };
    {
        let mut in_flight = state.connecting_devices.lock().await;
        if !in_flight.insert(dedup_key.clone()) {
            return Err(if is_en {
                "Already connecting to this device..."
            } else {
                "Đang kết nối tới thiết bị này..."
            }
            .to_string());
        }
    }
    let res = connect_inner_locked(
        app,
        state,
        if is_direct_target {
            trimmed_target
        } else {
            clean_id
        },
        is_direct_target,
        session_password,
        same_account_quick_connect,
        use_saved_history_password,
    )
    .await;
    state.connecting_devices.lock().await.remove(&dedup_key);
    res
}

async fn connect_inner_locked(
    app: &AppHandle,
    state: &SharedState,
    clean_id: String,
    is_direct_target: bool,
    session_password: String,
    same_account_quick_connect: bool,
    use_saved_history_password: bool,
) -> Result<ClientSessionInfo, String> {
    let prefs = state.prefs.read().await.clone();
    let is_en = prefs.language == "en";
    let start_auth_epoch = state.auth_epoch.load(Ordering::Acquire);

    let auth_opt = state.auth.read().await.clone();
    let effective_quick_connect = same_account_quick_connect && auth_opt.is_some();
    let cached_local_ip = if prefs.discover_local_devices {
        state
            .local_host_cache
            .lock()
            .await
            .get(&clean_id)
            .map(|h| h.ip.clone())
    } else {
        None
    };
    let is_cached_local = cached_local_ip.is_some();
    let use_standalone = !prefs.relay_enabled
        || is_direct_target
        || (auth_opt.is_none() && prefs.discover_local_devices)
        || (prefs.discover_local_devices
            && !effective_quick_connect
            && is_cached_local);

    // Multi-tab deduplication: if already connected to this exact Host, simply focus its tab!
    let existing_tab = {
        let guard = state.sessions.lock().await;
        guard
            .iter()
            .find(|c| c.last_device_id.eq_ignore_ascii_case(&clean_id))
            .map(|c| c.info.clone())
    };
    if let Some(existing) = existing_tab {
        *state.active_tab_id.write().await = Some(existing.tab_id.clone());
        sync_active_tab_visibility(app, state).await;
        return Ok(existing);
    }

    let effective_password = if use_saved_history_password {
        let enc_opt = state
            .history
            .read()
            .await
            .iter()
            .find(|e| e.device_id == clean_id)
            .and_then(|e| e.saved_password_dpapi.clone());
        match enc_opt.and_then(|enc| sysinfo::dpapi_unprotect_str(&enc)) {
            Some(pw) if !pw.is_empty() => pw,
            _ => {
                let mut hist = state.history.write().await;
                if let Some(e) = hist.iter_mut().find(|x| x.device_id == clean_id) {
                    e.saved_password_dpapi = None;
                    let _ = save_history(&hist);
                }
                let _ = app.emit("history-updated", ());
                return Err(if is_en {
                    "Saved fixed password is invalid. Please enter a new password."
                } else {
                    "Mật khẩu cố định đã lưu không hợp lệ. Vui lòng nhập mật khẩu mới."
                }
                .to_string());
            }
        }
    } else {
        session_password
    };

    let key_path = sysinfo::app_data_dir().join("iremote-client.key");
    let secret_key = load_or_create_secret_key(&key_path).map_err(|e| {
        warn!("load_or_create_secret_key failed: {e}");
        if is_en {
            "Unable to initialize session security key."
        } else {
            "Không thể khởi tạo khóa bảo mật phiên."
        }
        .to_string()
    })?;
    let client_endpoint_id = secret_key.public().to_string();

    let mut used_direct_ip: Option<String> = None;
    // Fast-path: when Local Discovery is ON and user quick-connects to an account-owned local host,
    // authenticate passwordlessly over LAN/Mesh 47995/TCP using `account_lan_secret` HMAC-SHA256 first,
    // seamlessly falling back to Server Control Plane if either side lacks the secret.
    let mut quick_lan_resp: Option<ConnectSessionResponse> = None;
    if !use_standalone && effective_quick_connect && prefs.discover_local_devices && !is_direct_target {
        if let (Some(auth), Some(ref local_ip)) = (auth_opt.as_ref(), cached_local_ip.as_ref()) {
            if let Some(ref lan_sec) = auth.account_lan_secret {
                match standalone::standalone_connect_with_account(
                    &state.http,
                    local_ip,
                    &clean_id,
                    lan_sec,
                    &client_endpoint_id,
                )
                .await
                {
                    Ok(mut resp) => {
                        if resp.lan_ip.is_none() {
                            resp.lan_ip = Some(local_ip.to_string());
                        }
                        used_direct_ip = Some(local_ip.to_string());
                        quick_lan_resp = Some(resp);
                    }
                    Err((code, err_body)) => {
                        info!(
                            "Account LAN HMAC quick-connect to {local_ip} ({clean_id}) skipped (HTTP {code}: {err_body}) -> falling back to Relay Control Plane"
                        );
                    }
                }
            }
        }
    }

    let session_resp: ConnectSessionResponse = if let Some(resp) = quick_lan_resp {
        resp
    } else if use_standalone {
        // Standalone LAN / Mesh mode: zero VPS dependency!
        let mut target_host_opt: Option<String> = if is_direct_target {
            Some(clean_id.clone())
        } else {
            let cached_ip = state
                .local_host_cache
                .lock()
                .await
                .get(&clean_id)
                .map(|h| h.ip.clone());
            let hist_ip = if cached_ip.is_none() {
                state
                    .history
                    .read()
                    .await
                    .iter()
                    .find(|e| e.device_id == clean_id)
                    .and_then(|e| e.direct_ip.clone())
            } else {
                None
            };
            let cand = cached_ip.or(hist_ip);
            match cand {
                Some(ip) => Some(ip),
                None => standalone::discover_lan_host_ip(&clean_id, 900).await,
            }
        };
        let target_host = target_host_opt.take().ok_or_else(|| {
            if is_en {
                "Host not found on local LAN. Enter the Host LAN / NetBird IP directly or enable Relay Server."
            } else {
                "Không tìm thấy máy Host trong mạng LAN. Hãy nhập thẳng địa chỉ IP LAN / NetBird hoặc bật Relay Server."
            }
            .to_string()
        })?;
        used_direct_ip = Some(target_host.clone());
        let want_id = if is_direct_target {
            None
        } else {
            Some(clean_id.as_str())
        };
        let account_hmac_secret =
            if effective_quick_connect && prefs.discover_local_devices && effective_password.trim().is_empty()
        {
            auth_opt
                .as_ref()
                .and_then(|a| a.account_lan_secret.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        async fn try_standalone_once(
            http: &reqwest::Client,
            host: &str,
            want_id: Option<&str>,
            pw: &str,
            ep_id: &str,
            account_hmac_secret: Option<&str>,
        ) -> Result<ConnectSessionResponse, (u16, String)> {
            if let (Some(lan_sec), Some(dev_id)) = (account_hmac_secret, want_id) {
                standalone::standalone_connect_with_account(http, host, dev_id, lan_sec, ep_id)
                    .await
            } else {
                standalone::standalone_connect(http, host, want_id, pw, ep_id).await
            }
        }
        let first_attempt = try_standalone_once(
            &state.http,
            &target_host,
            want_id,
            &effective_password,
            &client_endpoint_id,
            account_hmac_secret,
        )
        .await;

        let res_final = match first_attempt {
            Err((0, _)) if !is_direct_target => {
                // Cached/history IP may have changed (DHCP) -> re-discover fresh IP once cleanly.
                if let Some(fresh_ip) = standalone::discover_lan_host_ip(&clean_id, 900).await {
                    if fresh_ip != target_host {
                        used_direct_ip = Some(fresh_ip.clone());
                        try_standalone_once(
                            &state.http,
                            &fresh_ip,
                            want_id,
                            &effective_password,
                            &client_endpoint_id,
                            account_hmac_secret,
                        )
                        .await
                    } else {
                        first_attempt
                    }
                } else {
                    first_attempt
                }
            }
            other => other,
        };

        let mut s_resp = res_final.map_err(|(code, body)| {
            warn!("Standalone connect to {target_host} failed ({code}): {body}");
            if code == 401 {
                if account_hmac_secret.is_some() && effective_password.is_empty() {
                    if is_en {
                        "Host signed out of the account or disabled passwordless access. Please enter the connection password."
                    } else {
                        "Host đã đăng xuất khỏi tài khoản hoặc tắt kết nối không cần mật khẩu. Vui lòng nhập mật khẩu kết nối."
                    }
                    .to_string()
                } else {
                    if is_en {
                        "Incorrect session password."
                    } else {
                        "Sai mật khẩu kết nối."
                    }
                    .to_string()
                }
            } else if code == 503 {
                if is_en {
                    "Host is currently paused."
                } else {
                    "Máy Host đang tạm dừng kết nối."
                }
                .to_string()
            } else if code == 0 {
                if is_en {
                    format!("Cannot reach Host at {target_host} (LAN/Mesh port 47995).")
                } else {
                    format!("Không thể kết nối tới máy Host tại {target_host} (cổng LAN/Mesh 47995).")
                }
            } else {
                iremote_proto::format_api_error(code, &body, is_en)
            }
        })?;
        // Ensure the explicitly targeted IP/hostname is always probed directly first.
        if is_direct_target && s_resp.lan_ip.is_none() {
            s_resp.lan_ip = Some(target_host.clone());
        }
        s_resp
    } else {
        let auth = auth_opt.ok_or_else(|| {
            if is_en {
                "Please sign in at the Account icon."
            } else {
                "Vui lòng đăng nhập tại biểu tượng Tài khoản."
            }
            .to_string()
        })?;

        let mut candidates = server_pool::build_server_candidates(
            &prefs.relay_server_url,
            &prefs.relay_backup_servers,
        );
        if candidates.is_empty() {
            return Err(if is_en {
                "No Relay Server URL configured. Enter a server URL in the Relay Server section on the Home screen or disable Relay Server for LAN/Mesh."
            } else {
                "Chưa nhập địa chỉ Relay Server. Hãy nhập địa chỉ máy chủ tại mục Relay Server trên màn hình chính hoặc tắt Relay Server để dùng LAN/Mesh."
            }
            .to_string());
        }
        if let Some(hint_srv) = state.device_server_map.lock().await.get(&clean_id).cloned() {
            if let Some(pos) = candidates.iter().position(|u| u.eq_ignore_ascii_case(&hint_srv)) {
                if pos > 0 {
                    let item = candidates.remove(pos);
                    candidates.insert(0, item);
                }
            }
        }
        let req_payload = ConnectSessionRequest {
            device_id: clean_id.clone(),
            session_password: effective_password.clone(),
            client_endpoint_id: client_endpoint_id.clone(),
            same_account_quick_connect: effective_quick_connect,
        };

        let mut hit_resp: Option<ConnectSessionResponse> = None;
        let mut last_err: Option<String> = None;

        for (idx, srv_url) in candidates.iter().enumerate() {
            let Some(tok) = auth.token_for_server(srv_url) else {
                continue;
            };
            let resp = match state
                .http
                .post(format!("{srv_url}/api/v1/sessions/connect"))
                .bearer_auth(&tok)
                .json(&req_payload)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    warn!("sessions/connect network error on server #{idx} ({srv_url}): {e}");
                    last_err = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                    continue;
                }
            };

            if !resp.status().is_success() {
                let code = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let has_more = idx + 1 < candidates.len();
                // Failover if server is down (5xx), or if Host is 404/offline on Primary while a backup server exists
                // (Host may already have failed over to Backup Server #1!).
                if server_pool::should_failover_status(code)
                    || (has_more
                        && (code == reqwest::StatusCode::NOT_FOUND
                            || code == reqwest::StatusCode::SERVICE_UNAVAILABLE
                            || body.to_ascii_lowercase().contains("offline")))
                {
                    warn!("sessions/connect server #{idx} ({srv_url}) returned {code}, trying next server");
                    last_err = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                    continue;
                }
                let lower_body = body.to_ascii_lowercase();
                let is_password_err = lower_body.contains("session password")
                    || lower_body.contains("incorrect connection password")
                    || lower_body.contains("sai mật khẩu");
                if code == reqwest::StatusCode::UNAUTHORIZED && !is_password_err {
                    // JWT expired / invalid token on this server (NOT wrong host password):
                    // fail over to next server if available; otherwise clear session without wiping saved host password.
                    if has_more {
                        warn!("sessions/connect server #{idx} ({srv_url}) returned 401 token error, trying next server");
                        last_err = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                        continue;
                    }
                    clear_client_account_state(state).await;
                    let _ = app.emit("auth-expired", ());
                    return Err(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                }
                if effective_quick_connect
                    && effective_password.trim().is_empty()
                    && code == reqwest::StatusCode::UNAUTHORIZED
                    && is_password_err
                {
                    return Err(if is_en {
                        "Host signed out of the account or disabled passwordless access. Please enter the connection password."
                    } else {
                        "Host đã đăng xuất khỏi tài khoản hoặc tắt kết nối không cần mật khẩu. Vui lòng nhập mật khẩu kết nối."
                    }
                    .to_string());
                }
                if use_saved_history_password && code == reqwest::StatusCode::UNAUTHORIZED && is_password_err {
                    let mut hist = state.history.write().await;
                    if let Some(e) = hist.iter_mut().find(|x| x.device_id == clean_id) {
                        e.saved_password_dpapi = None;
                        let _ = save_history(&hist);
                    }
                    let _ = app.emit("history-updated", ());
                    return Err(if is_en {
                        "Host fixed password changed. Please enter the new password."
                    } else {
                        "Mật khẩu cố định của máy đích đã thay đổi. Vui lòng nhập mật khẩu mới."
                    }
                    .to_string());
                }
                if prefs.discover_local_devices && !effective_quick_connect && !effective_password.is_empty() {
                    if let Some(fresh_ip) = standalone::discover_lan_host_ip(&clean_id, 650).await {
                        if let Ok(s_resp) = standalone::standalone_connect(
                            &state.http,
                            &fresh_ip,
                            Some(clean_id.as_str()),
                            &effective_password,
                            &client_endpoint_id,
                        )
                        .await
                        {
                            used_direct_ip = Some(fresh_ip);
                            hit_resp = Some(s_resp);
                            break;
                        }
                    }
                }
                return Err(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
            }

            let parsed: ConnectSessionResponse = resp.json().await.map_err(|e| {
                warn!("sessions/connect invalid JSON from {srv_url}: {e}");
                if is_en {
                    "Invalid session response from server."
                } else {
                    "Phản hồi phiên từ máy chủ không hợp lệ."
                }
                .to_string()
            })?;
            *state.active_server_url.write().await = srv_url.clone();
            if idx > 0 {
                info!("Client connected via Backup Server #{idx} ({srv_url})");
            }
            hit_resp = Some(parsed);
            break;
        }

        match hit_resp {
            Some(r) => r,
            None => {
                let mut local_fallback: Option<ConnectSessionResponse> = None;
                if prefs.discover_local_devices && !effective_quick_connect && !effective_password.is_empty() {
                    if let Some(fresh_ip) = standalone::discover_lan_host_ip(&clean_id, 650).await {
                        if let Ok(s_resp) = standalone::standalone_connect(
                            &state.http,
                            &fresh_ip,
                            Some(clean_id.as_str()),
                            &effective_password,
                            &client_endpoint_id,
                        )
                        .await
                        {
                            used_direct_ip = Some(fresh_ip);
                            local_fallback = Some(s_resp);
                        }
                    }
                }
                match local_fallback {
                    Some(r) => r,
                    None => {
                        return Err(last_err.unwrap_or_else(|| {
                            if is_en {
                                "Unable to reach any configured Relay Server."
                            } else {
                                "Không thể kết nối tới bất kỳ Relay Server nào đã cấu hình."
                            }
                            .to_string()
                        }));
                    }
                }
            }
        }
    };

    // Normalize resolved 9-digit device_id so direct IP/hostname connections also deduplicate cleanly in Lịch sử.
    let resolved_clean_id = normalize_device_id(&session_resp.device_id);
    let history_id = if resolved_clean_id.len() == 9 {
        resolved_clean_id
    } else {
        clean_id.clone()
    };

    // Remember reachable mesh/direct peer IPs for future 4G/5G + NetBird/Tailscale discovery.
    {
        let mut peer_hints: Vec<String> = Vec::new();
        if let Some(ref mip) = session_resp.netbird_ip {
            peer_hints.push(mip.clone());
        }
        if let Some(ref dip) = used_direct_ip {
            peer_hints.push(dip.clone());
        }
        if !peer_hints.is_empty() {
            remember_known_mesh_peers(state, &peer_hints).await;
        }
    }

    // Record connection history ONLY for external (non-account) hosts.
    // Encrypt the last successfully authenticated password via Windows DPAPI so Lịch sử allows
    // 1-click reconnect without re-entering the password (if Host later rotates password -> 401 auto-clears it).
    let own_ids = load_own_device_ids(&state.own_device_id);
    let is_account_device = effective_quick_connect
        || own_ids.contains(&history_id)
        || state.account_device_ids.read().await.contains(&history_id);
    if !is_account_device && history_id.len() == 9 {
        let saved_pw_dpapi = if !effective_password.is_empty() {
            sysinfo::dpapi_protect_str(&effective_password).ok()
        } else {
            None
        };
        let best_direct_ip = used_direct_ip
            .clone()
            .or_else(|| session_resp.netbird_ip.clone())
            .or_else(|| session_resp.lan_ip.clone());
        let mut hist = state.history.write().await;
        hist.retain(|e| e.device_id != history_id);
        hist.insert(
            0,
            ConnectionHistoryEntry {
                device_id: history_id.clone(),
                host_name: session_resp.host_name.clone(),
                last_connected_at: now_unix_secs(),
                saved_password_dpapi: saved_pw_dpapi,
                direct_ip: best_direct_ip,
            },
        );
        hist.truncate(20);
        let _ = save_history(&hist);
        drop(hist);
        let _ = app.emit("history-updated", ());
    }

    let host_addr: EndpointAddr = serde_json::from_str(&session_resp.host_endpoint_addr_json)
        .map_err(|_| {
            if is_en {
                "Host device is currently offline."
            } else {
                "Máy Host hiện đang ngoại tuyến."
            }
            .to_string()
        })?;

    let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    let tab_id = format!("tab-{seq}");
    let want_fullscreen = prefs.moonlight.display_mode != "windowed";

    let progress_cb: Option<iremote_tunnel::file_transfer::TransferProgressCallback> =
        if prefs.moonlight.clipboard_sync {
            let app_ft = app.clone();
            let clear_seq = Arc::new(AtomicU64::new(0));
            let session_seq_for_cb = seq;
            let tab_id_for_cb = tab_id.clone();
            Some(Arc::new(move |ev: iremote_tunnel::file_transfer::TransferProgressEvent| {
                let _ = app_ft.emit(
                    "file-transfer-progress",
                    ClientTransferProgressEvent {
                        tab_id: tab_id_for_cb.clone(),
                        event: ev.clone(),
                    },
                );
                let cmd_line = if let Some(ref err) = ev.error {
                    let localized = if !is_en {
                        match err.as_str() {
                            "Cannot read source file." => "Không thể đọc tệp nguồn.",
                            "File transfer interrupted." => "Quá trình truyền tệp bị gián đoạn.",
                            "Error reading file during transfer." => "Lỗi đọc tệp trong quá trình truyền.",
                            other => other,
                        }
                    } else {
                        err.as_str()
                    };
                    format!("XFER_ERR {}\n", localized.replace(['\r', '\n'], " "))
                } else if ev.cancelled {
                    if is_en {
                        "XFER_DONE File transfer cancelled\n".to_string()
                    } else {
                        "XFER_DONE Đã hủy truyền tệp\n".to_string()
                    }
                } else if ev.done {
                    let verb = if ev.direction == "recv" {
                        if is_en { "Received" } else { "Đã nhận" }
                    } else if is_en {
                        "Sent"
                    } else {
                        "Đã gửi"
                    };
                    format!("XFER_DONE {verb}: {}\n", ev.label.replace(['\r', '\n'], " "))
                } else {
                    let pct = if ev.total_bytes > 0 {
                        ((ev.transferred_bytes as f64 / ev.total_bytes as f64) * 100.0)
                            .round()
                            .clamp(0.0, 100.0) as u32
                    } else {
                        100
                    };
                    let verb = if ev.direction == "recv" {
                        if is_en { "Receiving" } else { "Đang nhận" }
                    } else if is_en {
                        "Sending"
                    } else {
                        "Đang gửi"
                    };
                    let speed = if ev.speed_mbps > 0.05 {
                        format!(" · {:.1} MB/s", ev.speed_mbps)
                    } else {
                        String::new()
                    };
                    format!(
                        "XFER_PROG {verb}: {} ({pct}%{speed})\n",
                        ev.label.replace(['\r', '\n'], " ")
                    )
                };
                let ah_send = app_ft.clone();
                let seq_counter = clear_seq.clone();
                let my_seq = seq_counter.fetch_add(1, Ordering::Relaxed) + 1;
                let is_done = ev.done;
                let is_err = ev.error.is_some();
                let is_cancelled = ev.cancelled;
                tauri::async_runtime::spawn(async move {
                    let st = ah_send.state::<SharedState>();
                    {
                        let guard = st.sessions.lock().await;
                        if let Some(conn) = guard.iter().find(|c| c.seq == session_seq_for_cb) {
                            if let Some(ref tx) = conn.stdin_tx {
                                let _ = tx.send(cmd_line);
                            }
                        }
                    }
                    if is_done {
                        let delay_ms = if is_err {
                            4500
                        } else if is_cancelled {
                            2500
                        } else {
                            3000
                        };
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        if seq_counter.load(Ordering::Relaxed) == my_seq {
                            let guard = st.sessions.lock().await;
                            if let Some(conn) = guard.iter().find(|c| c.seq == session_seq_for_cb) {
                                if let Some(ref tx) = conn.stdin_tx {
                                    let _ = tx.send("XFER\n".to_string());
                                }
                            }
                        }
                    }
                });
            }))
        } else {
            None
        };

    // Smart Direct Local / Mesh VPN routing (0 ms overhead!).
    // Skip own local IPs (unless connecting to self) and verify Sunshine /serverinfo hostname to avoid RFC1918 collisions.
    let mut direct_hit: Option<(String, RouteTransport, u64)> = None;
    let is_self_target = own_ids.contains(&history_id);
    if session_resp.lan_ip.is_some() || session_resp.netbird_ip.is_some() {
        if let Some(ref lan_ip) = session_resp.lan_ip {
            if is_self_target || !is_own_lan_ip(lan_ip) {
                if let Some(ms) =
                    verify_direct_sunshine_host(lan_ip, &session_resp.host_name, 380).await
                {
                    direct_hit = Some((lan_ip.clone(), RouteTransport::LanDirect, ms));
                }
            }
        }
        if direct_hit.is_none() {
            if let Some(ref mesh_ip) = session_resp.netbird_ip {
                if is_self_target || !is_own_lan_ip(mesh_ip) {
                    if let Some(ms) =
                        verify_direct_sunshine_host(mesh_ip, &session_resp.host_name, 550).await
                    {
                        direct_hit = Some((mesh_ip.clone(), RouteTransport::MeshVpnDirect, ms));
                    }
                }
            }
        }
    }

    let clip_gate = state.clipboard_gate.for_session(seq);

    let (info, tunnel_opt, port_offset, is_remote) = if let Some((direct_ip, route, rtt_ms)) = direct_hit {
        // Always open lightweight sidecar QUIC channel for Zero-PIN Admin RPC + optional Clipboard/File Sync.
        let sidecar = match bind_endpoint(secret_key, &session_resp.relay_url, false, false).await {
            Ok(ep) => match start_control_sidecar_channel(
                ep,
                host_addr,
                &session_resp.relay_url,
                false,
                session_resp.session_grant,
                prefs.moonlight.clipboard_sync,
                Some(clip_gate.clone()),
                progress_cb.clone(),
            )
            .await
            {
                Ok(t) => Some(Arc::new(t)),
                Err(e) => {
                    warn!("control sidecar channel failed (clipboard/file sync inactive): {e:#}");
                    None
                }
            },
            Err(e) => {
                warn!("control sidecar bind_endpoint failed (clipboard/file sync inactive): {e:#}");
                None
            }
        };

        // Use remote packet sizing (1024 B) over Mesh VPN (NetBird WireGuard MTU 1280) to eliminate
        // 100% IPv4 fragmentation, while keeping 1392 B for LanDirect (MTU 1500). HUD still uses route_kind="direct".
        let mesh_vpn_remote = matches!(route, RouteTransport::MeshVpnDirect);
        (
            ClientSessionInfo {
                tab_id: tab_id.clone(),
                connected: true,
                device_id: format_device_id(&session_resp.device_id),
                host_name: session_resp.host_name.clone(),
                target_address: direct_ip,
                route,
                latency_ms: Some(rtt_ms),
                game_mode: prefs.game_mode,
                is_fullscreen: want_fullscreen,
            },
            sidecar,
            0u16,
            mesh_vpn_remote,
        )
    } else {
        let endpoint = bind_endpoint(secret_key, &session_resp.relay_url, false, false)
            .await
            .map_err(|e| {
                warn!("bind_endpoint failed: {e}");
                if is_en {
                    "Unable to open QUIC connection. Please check your network."
                } else {
                    "Không thể mở kết nối QUIC. Vui lòng kiểm tra mạng."
                }
                .to_string()
            })?;

        let local_port_offset = find_free_local_port_offset(
            "127.0.0.1",
            &session_resp.tcp_ports,
            &session_resp.udp_ports,
        );

        let tunnel = start_client_tunnel(
            endpoint,
            ClientTunnelConfig {
                host_addr,
                relay_url: session_resp.relay_url.clone(),
                relay_only: false,
                session_grant: session_resp.session_grant,
                bind_host: "127.0.0.1".to_string(),
                tcp_ports: session_resp.tcp_ports,
                udp_ports: session_resp.udp_ports,
                local_port_offset,
                enable_clipboard_sync: prefs.moonlight.clipboard_sync,
                clipboard_gate: Some(clip_gate),
                transfer_progress: progress_cb,
            },
        )
        .await
        .map_err(|e| {
            warn!("start_client_tunnel failed: {e}");
            if is_en {
                "Unable to connect to host tunnel. Please check if the host is online."
            } else {
                "Kết nối tới máy Host thất bại. Vui lòng kiểm tra máy Host."
            }
            .to_string()
        })?;

        let actual_route = if !tunnel.is_direct_ip_path() {
            RouteTransport::IrohRelayOnly
        } else {
            RouteTransport::IrohDirectP2p
        };

        (
            ClientSessionInfo {
                tab_id: tab_id.clone(),
                connected: true,
                device_id: format_device_id(&session_resp.device_id),
                host_name: session_resp.host_name.clone(),
                target_address: "127.0.0.1".to_string(),
                route: actual_route,
                latency_ms: None,
                game_mode: prefs.game_mode,
                is_fullscreen: want_fullscreen,
            },
            Some(Arc::new(tunnel)),
            local_port_offset,
            true,
        )
    };

    // Serialize WS_CHILD spawn, fullscreen switching, and tab insertion across concurrent connects/logouts.
    let _op = state.connect_op.lock().await;
    if state.auth_epoch.load(Ordering::Acquire) != start_auth_epoch {
        if let Some(t) = tunnel_opt {
            t.disconnect().await;
        }
        return Err(if is_en {
            "Connection cancelled because account state changed."
        } else {
            "Kết nối đã bị hủy do trạng thái tài khoản thay đổi."
        }
        .to_string());
    }
    let resolved_existing = {
        let guard = state.sessions.lock().await;
        guard
            .iter()
            .find(|c| c.last_device_id.eq_ignore_ascii_case(&history_id))
            .map(|c| c.info.clone())
    };
    if let Some(existing) = resolved_existing {
        if let Some(t) = tunnel_opt {
            t.disconnect().await;
        }
        *state.active_tab_id.write().await = Some(existing.tab_id.clone());
        sync_active_tab_visibility(app, state).await;
        return Ok(existing);
    }

    if want_fullscreen {
        state.is_fullscreen.store(true, Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_fullscreen(true);
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
    } else if state.is_fullscreen.swap(false, Ordering::SeqCst) {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_fullscreen(false);
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    }

    let (parent_hwnd, vx, vy, vw, vh) = compute_viewport_bounds(app, state, want_fullscreen);
    let route_kind = match info.route {
        RouteTransport::IrohRelayOnly => "relay",
        _ => "direct",
    };
    info!(
        "Launching embedded iremote-core seq={seq} tab={tab_id} host={} target={} route={:?} ({route_kind}) bitrate={}Mbps game_mode={} bounds=({vx},{vy},{vw}x{vh})",
        info.host_name,
        info.target_address,
        info.route,
        prefs.moonlight.bitrate_mbps,
        prefs.game_mode,
    );
    let (core_child, stdin_tx, core_stdout) = match spawn_iremote_core(
        &info.target_address,
        &info.host_name,
        port_offset,
        is_remote,
        route_kind,
        &session_resp.virtual_display,
        &prefs.moonlight,
        parent_hwnd,
        (vx, vy, vw, vh),
        prefs.game_mode,
        is_en,
    ) {
        Ok(v) => v,
        Err(e) => {
            warn!("iRemote native core launch failed: {e}");
            if let Some(t) = tunnel_opt {
                t.disconnect().await;
            }
            if want_fullscreen && state.sessions.lock().await.is_empty() {
                state.is_fullscreen.store(false, Ordering::SeqCst);
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_fullscreen(false);
                }
            }
            return Err(e.to_string());
        }
    };

    // Hide any previously open tabs and append the newly connected tab BEFORE launching stdout watcher.
    let rpc_tunnel_for_watcher = tunnel_opt.clone();
    let stdin_for_watcher = stdin_tx.clone();
    let cursor_sync_enabled = !is_self_target;
    let initial_local_cursor = cursor_sync_enabled && !prefs.game_mode && prefs.moonlight.absolute_mouse;
    {
        let mut guard = state.sessions.lock().await;
        for existing in guard.iter() {
            if let Some(ref t) = existing.tunnel {
                t.set_local_cursor_mode(false);
            }
            if let Some(ref tx) = existing.stdin_tx {
                let _ = tx.send("CURSOR -1\n".to_string());
                let _ = tx.send("HIDE\n".to_string());
            }
        }
        let init_dm_id = match prefs.moonlight.display_mode.as_str() {
            "fullscreen" => 0,
            "borderless" => 2,
            _ => 1,
        };
        guard.push(ActiveConnection {
            seq,
            info: info.clone(),
            is_fullscreen: want_fullscreen,
            display_mode_id: init_dm_id,
            want_local_cursor: initial_local_cursor,
            cursor_sync_enabled,
            tunnel: tunnel_opt,
            stdin_tx: Some(stdin_tx),
            core_child: Some(core_child),
            last_device_id: history_id,
        });
    }
    *state.active_tab_id.write().await = Some(tab_id.clone());
    state.clipboard_gate.set_active(seq);
    let _ = app.emit(
        "stream-stage",
        StreamStageEvent {
            tab_id: tab_id.clone(),
            pct: 10,
            stage: "init".to_string(),
            ready: false,
        },
    );
    spawn_core_stdout_watcher(
        app,
        seq,
        tab_id,
        core_stdout,
        rpc_tunnel_for_watcher,
        stdin_for_watcher,
        cursor_sync_enabled,
        initial_local_cursor,
    );
    emit_sessions_snapshot(app, state).await;
    Ok(info)
}

async fn disconnect_inner(app: &AppHandle, state: &SharedState) -> Result<(), String> {
    let _op = state.connect_op.lock().await;
    disconnect_all_locked(app, state).await
}

async fn disconnect_all_locked(app: &AppHandle, state: &SharedState) -> Result<(), String> {
    let all: Vec<ActiveConnection> = {
        let mut guard = state.sessions.lock().await;
        std::mem::take(&mut *guard)
    };
    *state.active_tab_id.write().await = None;
    state.clipboard_gate.set_active(0);
    for mut conn in all {
        stop_core_process_async(&mut conn).await;
        if let Some(t) = conn.tunnel {
            t.disconnect().await;
        }
    }
    if state.is_fullscreen.swap(false, Ordering::SeqCst) {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_fullscreen(false);
        }
    }
    iremote_tunnel::file_transfer::cleanup_staging_dir();
    emit_sessions_snapshot(app, state).await;
    Ok(())
}

async fn close_single_tab_locked(
    app: &AppHandle,
    state: &SharedState,
    tab_id: &str,
) -> Result<(), String> {
    let removed = {
        let mut guard = state.sessions.lock().await;
        guard
            .iter()
            .position(|c| c.info.tab_id == tab_id)
            .map(|idx| guard.remove(idx))
    };
    if let Some(mut conn) = removed {
        stop_core_process_async(&mut conn).await;
        if let Some(t) = conn.tunnel {
            t.disconnect().await;
        }
    }
    let fallback_tab = {
        let guard = state.sessions.lock().await;
        guard.last().map(|c| c.info.tab_id.clone())
    };
    {
        let mut active_w = state.active_tab_id.write().await;
        if active_w.as_deref() == Some(tab_id) {
            *active_w = fallback_tab.clone();
        }
    }
    if fallback_tab.is_none() {
        if state.is_fullscreen.swap(false, Ordering::SeqCst) {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.set_fullscreen(false);
            }
        }
        iremote_tunnel::file_transfer::cleanup_staging_dir();
    }
    sync_active_tab_visibility(app, state).await;
    Ok(())
}

#[tauri::command]
async fn connect_device(
    app: AppHandle,
    state: State<'_, SharedState>,
    device_id: String,
    session_password: String,
    same_account_quick_connect: bool,
) -> Result<ClientSessionInfo, String> {
    connect_inner(
        &app,
        &state,
        device_id,
        session_password,
        same_account_quick_connect,
        false,
    )
    .await
}

#[tauri::command]
async fn connect_history_device(
    app: AppHandle,
    state: State<'_, SharedState>,
    device_id: String,
) -> Result<ClientSessionInfo, String> {
    connect_inner(&app, &state, device_id, String::new(), false, true).await
}

#[tauri::command]
async fn remove_history_item(
    app: AppHandle,
    state: State<'_, SharedState>,
    device_id: String,
) -> Result<(), String> {
    let clean_id = normalize_device_id(&device_id);
    {
        let mut hist = state.history.write().await;
        hist.retain(|e| e.device_id != clean_id);
        let _ = save_history(&hist);
    }
    let prefs_snap = state.prefs.read().await.clone();
    let auth_opt = state.auth.read().await.clone();
    if prefs_snap.relay_enabled {
        if let Some(auth) = auth_opt {
            let mut urls = server_pool::build_server_candidates(
                &prefs_snap.relay_server_url,
                &prefs_snap.relay_backup_servers,
            );
            let active_srv = state.active_server_url.read().await.clone();
            if !active_srv.is_empty() && !urls.iter().any(|u| u.eq_ignore_ascii_case(&active_srv)) {
                urls.insert(0, active_srv);
            }
            for srv_url in urls {
                if let Some(tok) = auth.token_for_server(&srv_url) {
                    let _ = state
                        .http
                        .post(format!("{srv_url}/api/v1/devices/history/delete"))
                        .bearer_auth(&tok)
                        .json(&DeleteHistoryRequest {
                            device_id: Some(clean_id.clone()),
                        })
                        .send()
                        .await;
                }
            }
        }
    }
    let _ = app.emit("history-updated", ());
    Ok(())
}

#[tauri::command]
async fn clear_history(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    {
        let mut hist = state.history.write().await;
        hist.clear();
        let _ = save_history(&hist);
    }
    let prefs_snap = state.prefs.read().await.clone();
    let auth_opt = state.auth.read().await.clone();
    if prefs_snap.relay_enabled {
        if let Some(auth) = auth_opt {
            let mut urls = server_pool::build_server_candidates(
                &prefs_snap.relay_server_url,
                &prefs_snap.relay_backup_servers,
            );
            let active_srv = state.active_server_url.read().await.clone();
            if !active_srv.is_empty() && !urls.iter().any(|u| u.eq_ignore_ascii_case(&active_srv)) {
                urls.insert(0, active_srv);
            }
            for srv_url in urls {
                if let Some(tok) = auth.token_for_server(&srv_url) {
                    let _ = state
                        .http
                        .post(format!("{srv_url}/api/v1/devices/history/delete"))
                        .bearer_auth(&tok)
                        .json(&DeleteHistoryRequest { device_id: None })
                        .send()
                        .await;
                }
            }
        }
    }
    let _ = app.emit("history-updated", ());
    Ok(())
}

#[tauri::command]
async fn cancel_file_transfer(
    state: State<'_, SharedState>,
    tab_id: Option<String>,
) -> Result<bool, String> {
    let target_id = match tab_id {
        Some(id) => Some(id),
        None => state.active_tab_id.read().await.clone(),
    };
    if let Some(id) = target_id {
        let tunnel = {
            let guard = state.sessions.lock().await;
            guard
                .iter()
                .find(|c| c.info.tab_id == id)
                .and_then(|c| c.tunnel.clone())
        };
        if let Some(tun) = tunnel {
            return Ok(tun.cancel_file_transfer().await);
        }
    }
    Ok(iremote_tunnel::file_transfer::cancel_active_transfer().await)
}

#[tauri::command]
async fn select_tab(
    app: AppHandle,
    state: State<'_, SharedState>,
    tab_id: Option<String>,
) -> Result<(), String> {
    *state.active_tab_id.write().await = tab_id;
    sync_active_tab_visibility(&app, &state).await;
    Ok(())
}

#[tauri::command]
async fn close_tab(
    app: AppHandle,
    state: State<'_, SharedState>,
    tab_id: String,
) -> Result<(), String> {
    close_single_tab_locked(&app, &state, &tab_id).await
}

#[tauri::command]
async fn sync_viewport_bounds(
    app: AppHandle,
    state: State<'_, SharedState>,
    top_px: Option<i32>,
) -> Result<(), String> {
    if let Some(tp) = top_px {
        if (24..=240).contains(&tp) {
            state.last_topbar_px.store(tp, Ordering::Release);
        }
    }
    sync_bounds_latest(&app, &state).await;
    Ok(())
}

#[tauri::command]
async fn disconnect_session(
    app: AppHandle,
    state: State<'_, SharedState>,
    tab_id: Option<String>,
) -> Result<(), String> {
    // Drop RwLockReadGuard BEFORE calling `close_single_tab_locked` (which acquires `.write()`),
    // eliminating the Rust 2021 `if let` temporary-lifetime self-deadlock.
    let active_opt = if tab_id.is_none() {
        state.active_tab_id.read().await.clone()
    } else {
        None
    };
    if let Some(id) = tab_id.or(active_opt) {
        close_single_tab_locked(&app, &state, &id).await
    } else {
        let _op = state.connect_op.lock().await;
        disconnect_all_locked(&app, &state).await
    }
}

#[tauri::command]
async fn save_client_prefs(
    app: AppHandle,
    state: State<'_, SharedState>,
    mut prefs: ClientAppPrefs,
) -> Result<(), String> {
    sanitize_client_prefs(&mut prefs);
    if state.all_gpus.len() > 1 {
        prefs.moonlight.video_gpu =
            sysinfo::resolve_selected_gpu(&state.all_gpus, &prefs.moonlight.video_gpu)
                .unwrap_or_default();
    } else {
        prefs.moonlight.video_gpu.clear();
    }
    // Serialize all saves & remove redundant reg.exe spawn (autostart is already cleaned once on boot)
    // so rapid clicks/slider drags persist atomically in <5 ms with zero out-of-order overwrites.
    let _save_guard = state.prefs_save_lock.lock().await;
    let relay_changed = {
        let cur = state.prefs.read().await;
        cur.relay_enabled != prefs.relay_enabled
            || !cur.relay_server_url.eq_ignore_ascii_case(&prefs.relay_server_url)
            || cur.relay_backup_servers != prefs.relay_backup_servers
    };
    let to_write = prefs.clone();
    tokio::task::spawn_blocking(move || save_prefs(&to_write))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    *state.prefs.write().await = prefs.clone();
    if let Some(win) = app.get_webview_window("main") {
        apply_windows_theme_caption(&win, prefs.theme.eq_ignore_ascii_case("dark"));
    }
    if !prefs.discover_local_devices {
        state.local_host_cache.lock().await.clear();
    }
    if relay_changed {
        state.device_server_map.lock().await.clear();
    }
    *state.active_server_url.write().await = server_pool::normalize_server_url(&prefs.relay_server_url)
        .unwrap_or_default();
    let _ = app.emit("prefs-updated", prefs);
    Ok(())
}

fn cleanup_active_session_sync(app: &AppHandle) {
    let st = app.state::<SharedState>();
    let all = tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(2), st.sessions.lock())
            .await
            .ok()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    });
    st.clipboard_gate.set_active(0);
    // Stop all open tab stream processes in parallel so every Host receives /cancel promptly.
    let mut join_handles = Vec::with_capacity(all.len());
    let mut tunnels = Vec::with_capacity(all.len());
    for mut conn in all {
        let tx = conn.stdin_tx.take();
        let ch = conn.core_child.take();
        if let Some(t) = conn.tunnel.take() {
            tunnels.push(t);
        }
        join_handles.push(std::thread::spawn(move || {
            stop_core_process_blocking(tx, ch);
        }));
    }
    for jh in join_handles {
        let _ = jh.join();
    }
    for t in tunnels {
        let _ = tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_millis(400), t.disconnect()).await
        });
    }
    iremote_tunnel::file_transfer::cleanup_staging_dir();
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

fn main() {
    // Rotating file logger in `iRemote\logs\iremote.log` (capped at 4 MB; combined with iremote-core.log 5 MB <= 9 MB).
    let logs_dir = iremote_tunnel::logging::resolve_logs_dir("iRemote");
    let log_writer = iremote_tunnel::logging::RotatingLogWriter::new(&logs_dir, "iremote.log", 4 * 1024 * 1024);
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(log_writer)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "iRemote=debug,iremote_tunnel=debug".into()),
        )
        .init();
    let win_build = sysinfo::windows_build_number();
    iremote_tunnel::file_transfer::cleanup_staging_dir();
    info!(
        "iRemote Client v{APP_VERSION} booting | os={} (build={win_build}) | logs={}",
        sysinfo::ui_os_family(),
        logs_dir.display()
    );

    let all_gpus = sysinfo::detect_all_physical_gpus();
    let mut prefs = load_prefs();
    if all_gpus.len() > 1 {
        prefs.moonlight.video_gpu =
            sysinfo::resolve_selected_gpu(&all_gpus, &prefs.moonlight.video_gpu)
                .unwrap_or_default();
    } else {
        prefs.moonlight.video_gpu.clear();
    }
    if sysinfo::get_windows_autostart(AUTOSTART_NAME) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = sysinfo::set_windows_autostart(AUTOSTART_NAME, &exe, false);
        }
    }

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client init");

    let init_server_url = server_pool::normalize_server_url(&prefs.relay_server_url)
        .unwrap_or_default();
    let init_auth = load_saved_session();
    let init_acct_cache = if init_auth.is_some() {
        load_account_devices_cache()
    } else {
        save_account_devices_cache(None);
        HashMap::new()
    };
    let init_acct_ids: HashSet<String> = init_acct_cache.keys().cloned().collect();
    let init_dark_theme = prefs.theme.eq_ignore_ascii_case("dark");
    let shared = SharedState {
        http,
        own_device_id: sysinfo::get_permanent_device_id(),
        all_gpus,
        prefs: RwLock::new(prefs),
        prefs_save_lock: Mutex::new(()),
        auth: RwLock::new(init_auth),
        auth_epoch: AtomicU64::new(0),
        active_server_url: RwLock::new(init_server_url),
        device_server_map: Mutex::new(HashMap::new()),
        local_host_cache: Mutex::new(HashMap::new()),
        known_mesh_peers: RwLock::new(load_known_mesh_peers()),
        account_device_ids: RwLock::new(init_acct_ids),
        account_devices_cache: RwLock::new(init_acct_cache),
        history: RwLock::new(load_history()),
        sessions: Mutex::new(Vec::new()),
        active_tab_id: RwLock::new(None),
        clipboard_gate: ClipboardGateController::new(),
        is_fullscreen: AtomicBool::new(false),
        bounds_seq: AtomicU64::new(0),
        last_topbar_px: AtomicI32::new(0),
        focus_seq: AtomicU64::new(0),
        connecting_devices: Mutex::new(HashSet::new()),
        connect_op: Mutex::new(()),
    };

    let app = tauri::Builder::default()
        .manage(shared)
        .setup(move |app| {
            if let Some(win) = app.get_webview_window("main") {
                apply_windows_frame_adaptation(&win, init_dark_theme);
            }
            info!("iRemote Client {APP_VERSION} initialized (single-window tabbed mode)");
            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                let ah = window.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    let st = ah.state::<SharedState>();
                    sync_bounds_latest(&ah, &st).await;
                    let settled_seq = st.bounds_seq.load(Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    if st.bounds_seq.load(Ordering::SeqCst) == settled_seq {
                        sync_bounds_latest(&ah, &st).await;
                    }
                });
            }
            tauri::WindowEvent::Focused(focused) => {
                let focused = *focused;
                let ah = window.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    let st = ah.state::<SharedState>();
                    let my_seq = st.focus_seq.fetch_add(1, Ordering::SeqCst) + 1;
                    if focused {
                        // Allow wry's WM_SETFOCUS / TopBar button clicks to settle before reclaiming focus for active stream.
                        tokio::time::sleep(Duration::from_millis(35)).await;
                        if st.focus_seq.load(Ordering::SeqCst) != my_seq {
                            return;
                        }
                    }
                    let active_id = st.active_tab_id.read().await.clone();
                    let Some(active_id) = active_id else {
                        return;
                    };
                    let guard = st.sessions.lock().await;
                    for conn in guard.iter() {
                        if conn.info.tab_id == active_id {
                            if let Some(ref tx) = conn.stdin_tx {
                                let _ = tx.send(if focused {
                                    "FOCUS\n".to_string()
                                } else {
                                    "BLUR\n".to_string()
                                });
                            }
                        }
                    }
                });
            }
            tauri::WindowEvent::CloseRequested { .. } => {
                // Do NOT call api.prevent_close(): synchronously stop all active stream children & tunnels,
                // then let Windows/WebView2 tear down the main window and exit cleanly on the UI thread.
                if !SHUTTING_DOWN.swap(true, Ordering::SeqCst) {
                    cleanup_active_session_sync(window.app_handle());
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            login,
            logout,
            list_devices,
            list_history_devices,
            connect_device,
            connect_history_device,
            remove_history_item,
            clear_history,
            select_tab,
            close_tab,
            sync_viewport_bounds,
            disconnect_session,
            cancel_file_transfer,
            save_client_prefs,
            start_window_drag,
        ])
        .build(tauri::generate_context!())
        .expect("failed building iRemote");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            // Synchronous safety net: ensure no iremote-core.exe child survives app exit.
            cleanup_active_session_sync(app_handle);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::own_device_ids_from_parts;

    #[test]
    fn own_device_ids_includes_permanent_and_ishine_override() {
        let ids = own_device_ids_from_parts("111222333", Some("361 530 783\r\n"));
        assert!(ids.contains("111222333"));
        assert!(ids.contains("361530783"));
        assert_eq!(ids.len(), 2);

        let same = own_device_ids_from_parts("855715720", Some("855715720"));
        assert_eq!(same.len(), 1);
        assert!(same.contains("855715720"));

        let invalid = own_device_ids_from_parts("855715720", Some("bad"));
        assert_eq!(invalid.len(), 1);
        assert!(invalid.contains("855715720"));
    }
}
