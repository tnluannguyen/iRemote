//! Control Plane REST API client (`iRemoteID`) with multi-server sequential failover
//! (`Primary -> Backup #1 -> Backup #2 -> ...`), per-server JWT tokens, Standalone LAN/Mesh
//! direct authentication (`47995/TCP` + `47996/UDP`), and parallel LAN/Mesh reachability probing.

use crate::obf_str;
use crate::tunnel::probe_direct_sunshine_ms;
use anyhow::{bail, Result};
use iremote_proto::{
    compute_account_lan_hmac, format_device_id, normalize_device_id, ConnectSessionRequest,
    ConnectSessionResponse, DeleteHistoryRequest, DeviceSummary, HistoryDeviceStatus,
    HistoryStatusRequest, LoginRequest, LoginResponse,
};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::RwLock;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

const STANDALONE_CONTROL_PORT: u16 = 47995;
const STANDALONE_DISCOVERY_PORT: u16 = 47996;
const DISCOVER_PREFIX: &str = "IREMOTE_DISCOVER_V1:";

#[derive(Debug, Clone, Default)]
pub struct ServerPoolConfig {
    pub relay_enabled: bool,
    pub primary_url: String,
    pub backup_urls: Vec<String>,
    pub active_url: String,
}

static SERVER_POOL: RwLock<ServerPoolConfig> = RwLock::new(ServerPoolConfig {
    relay_enabled: false,
    primary_url: String::new(),
    backup_urls: Vec::new(),
    active_url: String::new(),
});

/// Maps `device_id` -> server `base_url` where the device was most recently seen `online == true`.
static DEVICE_SERVER_HINTS: Lazy<AsyncMutex<HashMap<String, String>>> =
    Lazy::new(|| AsyncMutex::new(HashMap::new()));

/// Clears in-memory session/account caches (called on logout or unauthorized error).
pub async fn clear_session_caches() {
    DEVICE_SERVER_HINTS.lock().await.clear();
}

pub fn is_allowed_private_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || o[0] == 26
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn is_allowed_http_host(authority: &str) -> bool {
    let host_port = authority.rsplit('@').next().unwrap_or(authority).trim();
    if host_port.is_empty() {
        return false;
    }
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        match rest.find(']') {
            Some(end) => &rest[..end],
            None => return false,
        }
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".local") {
        return true;
    }
    host.parse::<IpAddr>()
        .map(is_allowed_private_peer)
        .unwrap_or(false)
}

pub fn normalize_server_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    if let Some(prefix) = trimmed.get(..8) {
        if prefix.eq_ignore_ascii_case("https://") {
            let rest = &trimmed[8..];
            let authority = rest.split('/').next().unwrap_or("");
            if authority.is_empty() {
                return None;
            }
            return Some(format!("https://{rest}"));
        }
    }
    if let Some(prefix) = trimmed.get(..7) {
        if prefix.eq_ignore_ascii_case("http://") {
            let rest = &trimmed[7..];
            let authority = rest.split('/').next().unwrap_or("");
            if authority.is_empty() || !is_allowed_http_host(authority) {
                return None;
            }
            return Some(format!("http://{rest}"));
        }
    }
    if trimmed.contains("://") {
        return None;
    }
    Some(format!("https://{trimmed}"))
}

pub fn set_server_pool_config(relay_enabled: bool, primary_url: &str, backup_urls: Vec<String>) {
    let norm_primary = normalize_server_url(primary_url).unwrap_or_default();
    let norm_backups: Vec<String> = backup_urls
        .iter()
        .filter_map(|u| normalize_server_url(u))
        .collect();
    if let Ok(mut cfg) = SERVER_POOL.write() {
        cfg.relay_enabled = relay_enabled;
        cfg.primary_url = norm_primary.clone();
        cfg.backup_urls = norm_backups;
        if cfg.active_url.is_empty()
            || (!cfg.active_url.eq_ignore_ascii_case(&norm_primary)
                && !cfg
                    .backup_urls
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(&cfg.active_url)))
        {
            cfg.active_url = norm_primary;
        }
    }
}

pub fn current_server_pool() -> ServerPoolConfig {
    SERVER_POOL
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

fn set_active_server_url(url: &str) {
    if let Ok(mut cfg) = SERVER_POOL.write() {
        cfg.active_url = url.to_string();
    }
}

pub fn build_server_candidates(cfg: &ServerPoolConfig) -> Vec<String> {
    let mut list = Vec::new();
    let mut push_unique = |raw: &str| {
        if let Some(norm) = normalize_server_url(raw) {
            if !list
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&norm))
            {
                list.push(norm);
            }
        }
    };
    if let Some(p) = normalize_server_url(&cfg.primary_url) {
        push_unique(&p);
    }
    for b in &cfg.backup_urls {
        push_unique(b);
    }
    list
}

fn should_failover_status(status: reqwest::StatusCode) -> bool {
    status.is_server_error() || (520..=530).contains(&status.as_u16())
}

pub fn is_direct_host_target(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    if t.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let digits_only: String = t.chars().filter(|c| c.is_ascii_digit()).collect();
    let only_id_chars = t
        .chars()
        .all(|c| c.is_ascii_digit() || c == ' ' || c == '-');
    if only_id_chars && digits_only.len() == 9 {
        return false;
    }
    t.contains('.') || t.contains(':') || t.chars().any(|c| c.is_ascii_alphabetic())
}

/// Resolve a per-server JWT token from either a plain JWT string or a JSON bundle
/// `{"_default": "...", "https://server1": "jwt1", "https://server2": "jwt2"}`.
fn resolve_token_for_server(token_bundle: &str, server_url: &str) -> Option<String> {
    let trimmed = token_bundle.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(trimmed) {
            let norm = normalize_server_url(server_url)
                .unwrap_or_else(|| server_url.trim_end_matches('/').to_string());
            if let Some((_, tok)) = map.iter().find(|(k, _)| k.eq_ignore_ascii_case(&norm)) {
                if !tok.is_empty() {
                    return Some(tok.clone());
                }
            }
            if let Some(def) = map.get("_default") {
                if !def.is_empty() {
                    return Some(def.clone());
                }
            }
            return None;
        }
    }
    Some(trimmed.to_string())
}

pub fn build_http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(18))
        .connect_timeout(Duration::from_secs(10))
        .build()?)
}

#[derive(Debug, Clone, Serialize)]
pub struct LoginResultDto {
    pub username: String,
    pub access_token: String,
    pub expires_in_secs: u64,
    pub server_tokens: HashMap<String, String>,
    #[serde(default)]
    pub account_lan_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceViewDto {
    pub device_id: String,
    pub device_id_formatted: String,
    pub name: String,
    pub online: bool,
    /// `lan` | `relay` | `offline`
    pub status_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lan_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netbird_ip: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HistoryQueryItem {
    pub device_id: String,
    pub host_name: String,
    #[serde(default)]
    pub direct_ip: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryStatusDto {
    pub device_id: String,
    pub device_id_formatted: String,
    pub host_name: String,
    pub online: bool,
    /// `lan` | `relay` | `offline`
    pub status_kind: String,
}

#[derive(Debug, Serialize)]
struct StandaloneConnectRequest<'a> {
    target_device_id: Option<&'a str>,
    session_password: &'a str,
    client_endpoint_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_auth_nonce: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_auth_hmac: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct StandaloneChallengeResponse {
    nonce: String,
    #[serde(default)]
    #[allow(dead_code)]
    expires_at: u64,
    #[serde(default)]
    supports_account_auth: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct StandalonePingResponse {
    device_id: String,
    #[serde(default)]
    host_name: String,
    #[serde(default)]
    lan_ip: Option<String>,
    #[serde(default)]
    netbird_ip: Option<String>,
    #[serde(default)]
    mesh_peers: Vec<String>,
    #[serde(default)]
    supports_account_auth: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalDiscoveredHostDto {
    pub device_id: String,
    pub device_id_formatted: String,
    pub host_name: String,
    pub ip: String,
    pub lan_ip: Option<String>,
    pub netbird_ip: Option<String>,
    pub via: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mesh_peers: Vec<String>,
    #[serde(default)]
    pub supports_account_auth: bool,
}

fn is_mesh_cgnat_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        IpAddr::V6(_) => false,
    }
}

pub async fn api_login(
    http: &reqwest::Client,
    username: &str,
    password: &str,
    totp_code: Option<String>,
    is_en: bool,
) -> Result<LoginResultDto> {
    let cfg = current_server_pool();
    if !cfg.relay_enabled {
        bail!(if is_en {
            "Relay Server is currently disabled (LAN/Mesh mode). Enable Relay Server on the Home screen to sign in."
        } else {
            "Relay Server đang tắt (chế độ LAN/Mesh). Hãy bật Relay Server trên màn hình chính để đăng nhập."
        });
    }
    let candidates = build_server_candidates(&cfg);
    if candidates.is_empty() {
        bail!(if is_en {
            "No Relay Server URL configured. Please enter a server URL in Settings."
        } else {
            "Chưa nhập địa chỉ Relay Server. Vui lòng nhập địa chỉ máy chủ trong Cài đặt."
        });
    }

    let login_path = obf_str!("/api/v1/auth/login", 0x3A);
    let clean_user = username.trim().to_string();
    let clean_totp = totp_code.filter(|c| !c.trim().is_empty());

    let mut primary_hit: Option<(String, LoginResponse)> = None;
    let mut last_err: Option<String> = None;

    for srv_url in &candidates {
        let url = format!("{srv_url}{login_path}");
        let resp = match http
            .post(&url)
            .json(&LoginRequest {
                username: clean_user.clone(),
                password: password.to_string(),
                totp_code: clean_totp.clone(),
            })
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                continue;
            }
        };

        if !resp.status().is_success() {
            let code = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if should_failover_status(code) {
                last_err = Some(iremote_proto::format_api_error(code.as_u16(), &body, is_en));
                continue;
            }
            bail!("{}", iremote_proto::format_api_error(code.as_u16(), &body, is_en));
        }

        let data: LoginResponse = resp.json().await?;
        primary_hit = Some((srv_url.clone(), data));
        break;
    }

    let Some((authed_url, data)) = primary_hit else {
        bail!(
            "{}",
            last_err.unwrap_or_else(|| if is_en {
                "Unable to reach any configured Relay Server.".to_string()
            } else {
                "Không thể kết nối tới bất kỳ Relay Server nào.".to_string()
            })
        );
    };

    set_active_server_url(&authed_url);
    let mut server_tokens = HashMap::new();
    server_tokens.insert(authed_url.clone(), data.access_token.clone());

    // Best-effort parallel pre-auth to all backup servers in the same TOTP 30s window.
    let mut tasks = Vec::new();
    for srv_url in &candidates {
        if srv_url.eq_ignore_ascii_case(&authed_url) {
            continue;
        }
        let client = http.clone();
        let target_srv = srv_url.clone();
        let url = format!("{srv_url}{login_path}");
        let req = LoginRequest {
            username: clean_user.clone(),
            password: password.to_string(),
            totp_code: clean_totp.clone(),
        };
        tasks.push(tokio::spawn(async move {
            let r = client
                .post(&url)
                .timeout(Duration::from_secs(4))
                .json(&req)
                .send()
                .await
                .ok()?;
            if !r.status().is_success() {
                return None;
            }
            let lr: LoginResponse = r.json().await.ok()?;
            Some((target_srv, lr.access_token))
        }));
    }
    for task in tasks {
        if let Ok(Some((srv, tok))) = task.await {
            server_tokens.insert(srv, tok);
        }
    }

    Ok(LoginResultDto {
        username: data.username,
        access_token: data.access_token,
        expires_in_secs: data.expires_in_secs,
        server_tokens,
        account_lan_secret: data.account_lan_secret,
    })
}

async fn resolve_status_kind(
    online: bool,
    discover_local: bool,
    lan_ip: Option<&str>,
    netbird_ip: Option<&str>,
) -> String {
    if !online {
        return "offline".to_string();
    }
    if discover_local {
        if let Some(ip) = lan_ip {
            if probe_direct_sunshine_ms(ip, 47989, 250).await.is_some() {
                return "lan".to_string();
            }
        }
        if let Some(mip) = netbird_ip {
            if probe_direct_sunshine_ms(mip, 47989, 900).await.is_some() {
                return "lan".to_string();
            }
        }
    }
    "relay".to_string()
}

pub async fn api_list_devices(
    http: &reqwest::Client,
    token_bundle: &str,
    discover_local: bool,
    is_en: bool,
) -> Result<Vec<DeviceViewDto>> {
    let cfg = current_server_pool();
    if !cfg.relay_enabled {
        return Ok(Vec::new());
    }
    let candidates = build_server_candidates(&cfg);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let path = obf_str!("/api/v1/devices", 0x71);
    let mut query_tasks = Vec::new();

    for (idx, srv_url) in candidates.iter().enumerate() {
        let Some(tok) = resolve_token_for_server(token_bundle, srv_url) else {
            continue;
        };
        let http_c = http.clone();
        let srv_c = srv_url.clone();
        let url = format!("{srv_c}{path}");
        query_tasks.push(tokio::spawn(async move {
            let resp = match http_c
                .get(&url)
                .bearer_auth(&tok)
                .timeout(Duration::from_secs(4))
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    return Err((
                        false,
                        iremote_proto::format_network_error(&e.to_string(), is_en),
                    ));
                }
            };
            let code = resp.status();
            if code == reqwest::StatusCode::UNAUTHORIZED {
                return Err((true, "UNAUTHORIZED".to_string()));
            }
            if !code.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err((false, iremote_proto::format_api_error(code.as_u16(), &body, is_en)));
            }
            let parsed: Vec<DeviceSummary> = resp
                .json()
                .await
                .map_err(|e| (false, format!("Invalid devices payload: {e}")))?;
            Ok((idx, srv_c, parsed))
        }));
    }

    if query_tasks.is_empty() {
        return Ok(Vec::new());
    }

    let mut merged: HashMap<String, (usize, String, DeviceSummary)> = HashMap::new();
    let mut success_count = 0usize;
    let mut attempt_count = 0usize;
    let mut unauth_count = 0usize;
    let mut last_err: Option<String> = None;
    let mut first_ok_srv: Option<(usize, String)> = None;

    for t in query_tasks {
        attempt_count += 1;
        match t.await {
            Ok(Ok((idx, srv_url, list))) => {
                success_count += 1;
                if first_ok_srv.as_ref().is_none_or(|(best_i, _)| idx < *best_i) {
                    first_ok_srv = Some((idx, srv_url.clone()));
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
                    unauth_count += 1;
                }
                last_err = Some(msg);
            }
            Err(_) => {}
        }
    }

    if success_count == 0 {
        if attempt_count > 0 && unauth_count == attempt_count {
            bail!(
                "UNAUTHORIZED:{}",
                if is_en {
                    "Session expired. Please sign in again."
                } else {
                    "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại."
                }
            );
        }
        bail!(
            "{}",
            last_err.unwrap_or_else(|| if is_en {
                "Unable to reach any configured Relay Server.".to_string()
            } else {
                "Không thể kết nối tới bất kỳ Relay Server nào.".to_string()
            })
        );
    }

    if let Some((_, ok_srv)) = first_ok_srv {
        set_active_server_url(&ok_srv);
    }

    {
        let mut hints = DEVICE_SERVER_HINTS.lock().await;
        for (clean, (_idx, srv, d)) in &merged {
            if d.online {
                hints.insert(clean.clone(), srv.clone());
            }
        }
    }

    let mut handles = Vec::with_capacity(merged.len());
    for (clean, (_idx, _srv, d)) in merged {
        handles.push(tokio::spawn(async move {
            let sk = resolve_status_kind(
                d.online,
                discover_local,
                d.lan_ip.as_deref(),
                d.netbird_ip.as_deref(),
            )
            .await;
            DeviceViewDto {
                device_id_formatted: format_device_id(&clean),
                device_id: clean,
                name: d.name,
                online: d.online,
                status_kind: sk,
                lan_ip: d.lan_ip,
                netbird_ip: d.netbird_ip,
            }
        }));
    }

    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(item) = h.await {
            out.push(item);
        }
    }
    out.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

async fn http_standalone_ping(
    http: &reqwest::Client,
    ip: &str,
    timeout_ms: u64,
) -> Option<StandalonePingResponse> {
    let trimmed = ip.trim();
    let parsed: IpAddr = trimmed.parse().ok()?;
    if !is_allowed_private_peer(parsed) {
        return None;
    }
    let url = if trimmed.contains(':') {
        format!("http://[{trimmed}]:{STANDALONE_CONTROL_PORT}/standalone/ping")
    } else {
        format!("http://{trimmed}:{STANDALONE_CONTROL_PORT}/standalone/ping")
    };
    let resp = http
        .get(&url)
        .timeout(Duration::from_millis(timeout_ms))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<StandalonePingResponse>().await.ok()
}

pub async fn api_list_history_status(
    http: &reqwest::Client,
    token_bundle: Option<&str>,
    discover_local: bool,
    items: Vec<HistoryQueryItem>,
) -> Result<Vec<HistoryStatusDto>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }

    let cfg = current_server_pool();
    let mut status_map: HashMap<String, (usize, String, HistoryDeviceStatus)> = HashMap::new();
    if cfg.relay_enabled {
        let candidates = build_server_candidates(&cfg);
        let path = obf_str!("/api/v1/devices/status", 0x9C);
        let ids: Vec<String> = items
            .iter()
            .map(|e| normalize_device_id(&e.device_id))
            .filter(|id| id.len() == 9)
            .collect();
        if !ids.is_empty() {
            let mut tasks = Vec::new();
            for (idx, srv_url) in candidates.into_iter().enumerate() {
                let Some(tok) = token_bundle.and_then(|tb| resolve_token_for_server(tb, &srv_url))
                else {
                    continue;
                };
                let http_c = http.clone();
                let url = format!("{srv_url}{path}");
                let ids_c = ids.clone();
                tasks.push(tokio::spawn(async move {
                    let resp = http_c
                        .post(&url)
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
                }));
            }
            for t in tasks {
                if let Ok(Some((idx, srv_url, list))) = t.await {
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

    {
        let mut hints = DEVICE_SERVER_HINTS.lock().await;
        for (clean, (_idx, srv, st)) in &status_map {
            if st.online {
                hints.insert(clean.clone(), srv.clone());
            }
        }
    }

    let mut handles = Vec::with_capacity(items.len());
    for entry in items {
        let clean = normalize_device_id(&entry.device_id);
        let st_opt = status_map.get(&clean).map(|(_, _, st)| st.clone());
        let http_c = http.clone();
        handles.push(tokio::spawn(async move {
            let (mut host_name, mut online, mut status_kind) = if let Some(st) = st_opt {
                let name = if st.name.trim().is_empty() {
                    entry.host_name.clone()
                } else {
                    st.name
                };
                let sk = resolve_status_kind(
                    st.online,
                    discover_local,
                    st.lan_ip.as_deref(),
                    st.netbird_ip.as_deref(),
                )
                .await;
                (name, st.online, sk)
            } else {
                (entry.host_name.clone(), false, "offline".to_string())
            };

            if (discover_local || !cfg.relay_enabled) && (!online || status_kind != "lan") {
                if let Some(ref dip) = entry.direct_ip {
                    if let Some(ping) = http_standalone_ping(&http_c, dip, 350).await {
                        if normalize_device_id(&ping.device_id) == clean || clean.is_empty() {
                            if !ping.host_name.trim().is_empty() {
                                host_name = ping.host_name;
                            }
                            online = true;
                            status_kind = "lan".to_string();
                        }
                    }
                }
            }

            HistoryStatusDto {
                device_id_formatted: format_device_id(&clean),
                device_id: clean,
                host_name,
                online,
                status_kind,
            }
        }));
    }

    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(v) = h.await {
            out.push(v);
        }
    }
    Ok(out)
}

fn merge_discovered_host(
    map: &mut HashMap<String, LocalDiscoveredHostDto>,
    info: StandalonePingResponse,
    src_ip: &str,
    via: &str,
) {
    let clean = normalize_device_id(&info.device_id);
    if clean.len() != 9 {
        return;
    }
    let is_lan = via == "lan";
    if let Some(existing) = map.get_mut(&clean) {
        if !info.host_name.trim().is_empty() {
            existing.host_name = info.host_name;
        }
        if existing.lan_ip.is_none() {
            existing.lan_ip = info.lan_ip;
        }
        if existing.netbird_ip.is_none() {
            existing.netbird_ip = info.netbird_ip;
        }
        for mp in info.mesh_peers {
            if !existing.mesh_peers.contains(&mp) && existing.mesh_peers.len() < 32 {
                existing.mesh_peers.push(mp);
            }
        }
        if info.supports_account_auth {
            existing.supports_account_auth = true;
        }
        if is_lan && existing.via != "lan" {
            existing.ip = src_ip.to_string();
            existing.via = "lan".to_string();
        }
        return;
    }
    map.insert(
        clean.clone(),
        LocalDiscoveredHostDto {
            device_id_formatted: format_device_id(&clean),
            device_id: clean,
            host_name: if info.host_name.trim().is_empty() {
                "iShine Host".to_string()
            } else {
                info.host_name
            },
            ip: src_ip.to_string(),
            lan_ip: info.lan_ip,
            netbird_ip: info.netbird_ip,
            via: via.to_string(),
            mesh_peers: info.mesh_peers,
            supports_account_auth: info.supports_account_auth,
        },
    );
}

pub async fn discover_local_hosts_android(
    http: &reqwest::Client,
    broadcast_addrs: &[String],
    extra_peers: &[String],
    timeout_ms: u64,
) -> Vec<LocalDiscoveredHostDto> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(StandalonePingResponse, String, String)>(96);
    let probe = format!("{DISCOVER_PREFIX}*");

    let mut bcast_targets: Vec<Ipv4Addr> = vec![Ipv4Addr::BROADCAST];
    for raw in broadcast_addrs {
        if let Ok(v4) = raw.trim().parse::<Ipv4Addr>() {
            if !bcast_targets.contains(&v4) {
                bcast_targets.push(v4);
            }
        }
    }

    let mut valid_peers: Vec<String> = Vec::new();
    let mut seen_peers = HashSet::new();
    let mut hostnames_to_resolve: Vec<String> = Vec::new();
    for raw in extra_peers {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(ip) = t.parse::<IpAddr>() {
            if is_allowed_private_peer(ip) && seen_peers.insert(ip.to_string()) {
                valid_peers.push(ip.to_string());
            }
        } else if t.contains('.') && !t.contains('/') && !t.contains(' ') {
            hostnames_to_resolve.push(t.to_string());
        }
    }

    if !hostnames_to_resolve.is_empty() {
        let mut dns_tasks = Vec::new();
        for host in hostnames_to_resolve.into_iter().take(12) {
            dns_tasks.push(tokio::spawn(async move {
                let target = format!("{host}:{STANDALONE_CONTROL_PORT}");
                let addrs = tokio::time::timeout(
                    Duration::from_millis(500),
                    tokio::net::lookup_host(target),
                )
                .await
                .ok()?
                .ok()?;
                let mut resolved = Vec::new();
                for sa in addrs {
                    if is_allowed_private_peer(sa.ip()) {
                        resolved.push(sa.ip().to_string());
                    }
                }
                Some(resolved)
            }));
        }
        for t in dns_tasks {
            if let Ok(Some(ips)) = t.await {
                for ip in ips {
                    if seen_peers.insert(ip.clone()) {
                        valid_peers.push(ip);
                    }
                }
            }
        }
    }

    let lan_wait_ms = timeout_ms.clamp(350, 600);
    let mesh_wait_ms = if !valid_peers.is_empty() {
        timeout_ms.max(1800)
    } else {
        lan_wait_ms
    };

    let udp_task = {
        let tx_c = tx.clone();
        let peers_c = valid_peers.clone();
        let wait_ms = mesh_wait_ms;
        tokio::spawn(async move {
            let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
                return;
            };
            let _ = sock.set_broadcast(true);
            for b in bcast_targets {
                let _ = sock
                    .send_to(probe.as_bytes(), (b, STANDALONE_DISCOVERY_PORT))
                    .await;
            }
            for p in &peers_c {
                if let Ok(ip) = p.parse::<IpAddr>() {
                    let _ = sock
                        .send_to(probe.as_bytes(), (ip, STANDALONE_DISCOVERY_PORT))
                        .await;
                }
            }
            let started = tokio::time::Instant::now();
            let deadline = started + Duration::from_millis(wait_ms);
            let mut sent_second_pulse = peers_c.is_empty();
            let second_pulse_at = started + Duration::from_millis(200);
            let mut buf = [0u8; 2048];
            loop {
                let now = tokio::time::Instant::now();
                let rem = deadline.saturating_duration_since(now);
                if rem.is_zero() {
                    break;
                }
                let slice = if !sent_second_pulse && now < second_pulse_at {
                    second_pulse_at.saturating_duration_since(now).min(rem)
                } else {
                    rem
                };
                match tokio::time::timeout(slice, sock.recv_from(&mut buf)).await {
                    Ok(Ok((n, peer))) => {
                        if let Ok(info) = serde_json::from_slice::<StandalonePingResponse>(&buf[..n])
                        {
                            let ip_str = peer.ip().to_string();
                            let via = if peers_c.iter().any(|x| x == &ip_str) {
                                "peer"
                            } else {
                                "lan"
                            };
                            let _ = tx_c.send((info, ip_str, via.to_string())).await;
                        }
                    }
                    Err(_) if !sent_second_pulse => {
                        sent_second_pulse = true;
                        for p in &peers_c {
                            if let Ok(ip) = p.parse::<IpAddr>() {
                                let _ = sock
                                    .send_to(probe.as_bytes(), (ip, STANDALONE_DISCOVERY_PORT))
                                    .await;
                            }
                        }
                    }
                    _ => break,
                }
            }
        })
    };

    let sem = std::sync::Arc::new(Semaphore::new(24));
    let http_wait = mesh_wait_ms;
    let mut http_tasks = Vec::with_capacity(valid_peers.len());
    for peer_ip in valid_peers {
        let http_c = http.clone();
        let tx_c = tx.clone();
        let sem_c = std::sync::Arc::clone(&sem);
        http_tasks.push(tokio::spawn(async move {
            let Ok(_permit) = sem_c.acquire().await else {
                return;
            };
            if let Some(info) = http_standalone_ping(&http_c, &peer_ip, http_wait).await {
                let _ = tx_c.send((info, peer_ip, "peer".to_string())).await;
            }
        }));
    }
    drop(tx);

    let mut merged: HashMap<String, LocalDiscoveredHostDto> = HashMap::new();
    while let Some((info, src_ip, via)) = rx.recv().await {
        merge_discovered_host(&mut merged, info, &src_ip, &via);
    }
    let _ = udp_task.await;
    for h in http_tasks {
        let _ = h.await;
    }

    // Single-hop Mesh Peer Gossip: probe any newly discovered 100.64.0.0/10 peers shared by reachable Windows hosts.
    let mut gossip_targets: Vec<String> = Vec::new();
    for h in merged.values() {
        for mp in &h.mesh_peers {
            if let Ok(ip) = mp.parse::<IpAddr>() {
                if is_mesh_cgnat_ip(ip) && seen_peers.insert(ip.to_string()) {
                    gossip_targets.push(ip.to_string());
                }
            }
        }
    }
    gossip_targets.truncate(16);
    if !gossip_targets.is_empty() {
        let gossip_sem = std::sync::Arc::new(Semaphore::new(16));
        let mut gossip_tasks = Vec::with_capacity(gossip_targets.len());
        for peer_ip in gossip_targets {
            let http_c = http.clone();
            let sem_c = std::sync::Arc::clone(&gossip_sem);
            gossip_tasks.push(tokio::spawn(async move {
                let Ok(_permit) = sem_c.acquire().await else {
                    return None;
                };
                http_standalone_ping(&http_c, &peer_ip, 1500)
                    .await
                    .map(|info| (info, peer_ip))
            }));
        }
        for t in gossip_tasks {
            if let Ok(Some((info, peer_ip))) = t.await {
                merge_discovered_host(&mut merged, info, &peer_ip, "peer");
            }
        }
    }

    let mut list: Vec<LocalDiscoveredHostDto> = merged.into_values().collect();
    list.sort_by(|a, b| a.host_name.cmp(&b.host_name));
    list
}

async fn discover_lan_host_ip(
    http: &reqwest::Client,
    device_id: &str,
    broadcast_addrs: &[String],
    direct_ip_hint: Option<&str>,
    timeout_ms: u64,
) -> Option<String> {
    let clean = normalize_device_id(device_id);
    if clean.len() != 9 {
        return None;
    }
    if let Some(hint) = direct_ip_hint {
        let t = hint.trim();
        if !t.is_empty() {
            if let Some(ping) = http_standalone_ping(http, t, 1500).await {
                if normalize_device_id(&ping.device_id) == clean {
                    return Some(t.to_string());
                }
            }
        }
    }
    let extra: Vec<String> = direct_ip_hint
        .map(|s| vec![s.to_string()])
        .unwrap_or_default();
    let hosts = discover_local_hosts_android(http, broadcast_addrs, &extra, timeout_ms).await;
    hosts
        .into_iter()
        .find(|h| h.device_id == clean)
        .map(|h| h.ip)
}

pub async fn probe_direct_sunshine_verified_ms(
    http: &reqwest::Client,
    ip: &str,
    expected_device_id: Option<&str>,
    timeout_ms: u64,
) -> Option<u64> {
    let trimmed = ip.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rtt = probe_direct_sunshine_ms(trimmed, 47989, timeout_ms).await?;

    let expected_clean = expected_device_id
        .map(normalize_device_id)
        .filter(|id| id.len() == 9);
    if let Some(ping) = http_standalone_ping(http, trimmed, timeout_ms.min(280)).await {
        let ping_id = normalize_device_id(&ping.device_id);
        if let Some(ref exp) = expected_clean {
            if !ping_id.is_empty() && ping_id != *exp {
                // RFC1918 IP collision with a different Host on another LAN.
                return None;
            }
        }
        return Some(rtt);
    }

    // Verify /serverinfo returns genuine Sunshine/iShine XML to avoid false positives on port 47989.
    let url = if trimmed.starts_with('[') || trimmed.parse::<std::net::Ipv6Addr>().is_err() {
        format!("http://{trimmed}:47989/serverinfo")
    } else {
        format!("http://[{trimmed}]:47989/serverinfo")
    };
    let resp = http
        .get(&url)
        .timeout(Duration::from_millis(timeout_ms.max(300)))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    if body.contains("<root")
        && (body.contains("<PairStatus>")
            || body.contains("<appversion>")
            || body.contains("<hostname>"))
    {
        Some(rtt)
    } else {
        None
    }
}

pub async fn api_delete_history(
    http: &reqwest::Client,
    token_bundle: &str,
    device_id: Option<&str>,
) -> Result<()> {
    let cfg = current_server_pool();
    if !cfg.relay_enabled {
        return Ok(());
    }
    let candidates = build_server_candidates(&cfg);
    if candidates.is_empty() {
        return Ok(());
    }
    let clean_opt = match device_id.map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => {
            let id = normalize_device_id(raw);
            if id.len() != 9 {
                // Pure local IP/hostname entry is not stored on the Relay Server.
                return Ok(());
            }
            Some(id)
        }
    };

    let path = obf_str!("/api/v1/devices/history/delete", 0xA7);
    let mut tasks = Vec::new();
    for srv_url in candidates {
        let Some(tok) = resolve_token_for_server(token_bundle, &srv_url) else {
            continue;
        };
        let http_c = http.clone();
        let url = format!("{srv_url}{path}");
        let req_body = DeleteHistoryRequest {
            device_id: clean_opt.clone(),
        };
        tasks.push(tokio::spawn(async move {
            let _ = http_c
                .post(&url)
                .bearer_auth(&tok)
                .timeout(Duration::from_secs(4))
                .json(&req_body)
                .send()
                .await;
        }));
    }
    for t in tasks {
        let _ = t.await;
    }
    Ok(())
}

fn standalone_base_url(host_addr: &str) -> String {
    let trimmed = host_addr.trim();
    if let Some(after_bracket) = trimmed.strip_prefix('[') {
        if let Some(end_bracket) = after_bracket.find(']') {
            let rest = &after_bracket[end_bracket + 1..];
            if rest.starts_with(':') {
                return format!("http://{trimmed}");
            }
            return format!("http://{trimmed}:{STANDALONE_CONTROL_PORT}");
        }
    }
    if trimmed.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("http://[{trimmed}]:{STANDALONE_CONTROL_PORT}")
    } else if trimmed.contains(':') {
        format!("http://{trimmed}")
    } else {
        format!("http://{trimmed}:{STANDALONE_CONTROL_PORT}")
    }
}

async fn send_standalone_connect(
    http: &reqwest::Client,
    host_addr: &str,
    device_id_opt: Option<&str>,
    session_password: &str,
    client_endpoint_id: &str,
    account_auth_nonce: Option<&str>,
    account_auth_hmac: Option<&str>,
    is_en: bool,
) -> Result<ConnectSessionResponse> {
    let trimmed = host_addr.trim();
    let base = standalone_base_url(trimmed);
    let url = format!("{base}/standalone/connect");

    let resp = http
        .post(&url)
        .timeout(Duration::from_secs(5))
        .json(&StandaloneConnectRequest {
            target_device_id: device_id_opt,
            session_password,
            client_endpoint_id,
            account_auth_nonce,
            account_auth_hmac,
        })
        .send()
        .await
        .map_err(|_| {
            anyhow::anyhow!(if is_en {
                format!("Cannot reach Host at {trimmed} (LAN/Mesh port {STANDALONE_CONTROL_PORT}).")
            } else {
                format!("Không thể kết nối tới máy Host tại {trimmed} (cổng LAN/Mesh {STANDALONE_CONTROL_PORT}).")
            })
        })?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            bail!(
                "AUTH_REJECTED:{}",
                if is_en {
                    "Incorrect session password."
                } else {
                    "Sai mật khẩu kết nối."
                }
            );
        }
        if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
            bail!(if is_en {
                "Host is currently paused."
            } else {
                "Máy Host đang tạm dừng kết nối."
            });
        }
        bail!("{}", iremote_proto::format_api_error(status.as_u16(), &body, is_en));
    }

    let mut s_resp: ConnectSessionResponse = resp.json().await?;
    if s_resp.lan_ip.is_none() && device_id_opt.is_none() {
        s_resp.lan_ip = Some(trimmed.to_string());
    }
    Ok(s_resp)
}

async fn standalone_connect(
    http: &reqwest::Client,
    host_addr: &str,
    device_id_opt: Option<&str>,
    session_password: &str,
    client_endpoint_id: &str,
    is_en: bool,
) -> Result<ConnectSessionResponse> {
    send_standalone_connect(
        http,
        host_addr,
        device_id_opt,
        session_password,
        client_endpoint_id,
        None,
        None,
        is_en,
    )
    .await
}

async fn standalone_connect_with_account(
    http: &reqwest::Client,
    host_addr: &str,
    device_id_opt: Option<&str>,
    account_lan_secret: &str,
    client_endpoint_id: &str,
    is_en: bool,
) -> Result<ConnectSessionResponse> {
    let base = standalone_base_url(host_addr);
    let ch_url = format!("{base}/standalone/challenge");
    let ch_resp = http
        .get(&ch_url)
        .timeout(Duration::from_secs(3))
        .send()
        .await?;
    if !ch_resp.status().is_success() {
        bail!("Standalone challenge failed ({})", ch_resp.status());
    }
    let ch: StandaloneChallengeResponse = ch_resp.json().await?;
    if !ch.supports_account_auth {
        bail!(
            "ACCOUNT_LAN_AUTH_UNSUPPORTED:{}",
            if is_en {
                "Host signed out of the account or disabled passwordless access. Please enter the connection password."
            } else {
                "Host đã đăng xuất khỏi tài khoản hoặc tắt kết nối không cần mật khẩu. Vui lòng nhập mật khẩu kết nối."
            }
        );
    }
    let target_id = device_id_opt.unwrap_or("");
    let hmac = compute_account_lan_hmac(
        account_lan_secret,
        target_id,
        client_endpoint_id,
        &ch.nonce,
    )
    .map_err(|e| anyhow::anyhow!("Account LAN HMAC error: {e}"))?;
    send_standalone_connect(
        http,
        host_addr,
        device_id_opt,
        "",
        client_endpoint_id,
        Some(&ch.nonce),
        Some(&hmac),
        is_en,
    )
    .await
    .map_err(|e| {
        let msg = e.to_string();
        if msg.starts_with("AUTH_REJECTED:") {
            anyhow::anyhow!(
                "ACCOUNT_LAN_AUTH_UNSUPPORTED:{}",
                if is_en {
                    "Host signed out of the account or disabled passwordless access. Please enter the connection password."
                } else {
                    "Host đã đăng xuất khỏi tài khoản hoặc tắt kết nối không cần mật khẩu. Vui lòng nhập mật khẩu kết nối."
                }
            )
        } else {
            e
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn api_connect_session(
    http: &reqwest::Client,
    token_bundle: &str,
    device_id: &str,
    session_password: &str,
    client_endpoint_id: &str,
    same_account_quick_connect: bool,
    account_lan_secret: Option<&str>,
    discover_local_devices: bool,
    direct_ip_hint: Option<&str>,
    broadcast_addrs: &[String],
    is_en: bool,
) -> Result<ConnectSessionResponse> {
    let cfg = current_server_pool();
    let trimmed_target = device_id.trim();
    let is_direct = is_direct_host_target(trimmed_target);
    let has_token = !token_bundle.trim().is_empty();
    let clean_secret = account_lan_secret.map(str::trim).filter(|s| !s.is_empty());
    // Hard security gate: quick connect is only valid with an active authenticated session token.
    let effective_quick_connect = same_account_quick_connect && has_token;

    if !cfg.relay_enabled || is_direct || !has_token {
        let (target_host, want_id_opt) = if is_direct {
            (trimmed_target.to_string(), None)
        } else {
            let clean_id = normalize_device_id(trimmed_target);
            if clean_id.len() != 9 {
                bail!(if is_en {
                    "Device ID must be 9 digits (or enter a LAN/NetBird IP)."
                } else {
                    "ID thiết bị phải gồm đúng 9 chữ số (hoặc nhập IP LAN/NetBird)."
                });
            }
            let found_ip = if discover_local_devices || !cfg.relay_enabled {
                discover_lan_host_ip(
                    http,
                    &clean_id,
                    broadcast_addrs,
                    direct_ip_hint,
                    750,
                )
                .await
            } else if let Some(hint) = direct_ip_hint.map(str::trim).filter(|s| !s.is_empty()) {
                match http_standalone_ping(http, hint, 350).await {
                    Some(ping) if normalize_device_id(&ping.device_id) == clean_id => {
                        Some(hint.to_string())
                    }
                    _ => None,
                }
            } else {
                None
            };
            let Some(found_ip) = found_ip else {
                bail!(if is_en {
                    "Host not found on local LAN. Enter the Host LAN / NetBird IP directly or enable Relay Server."
                } else {
                    "Không tìm thấy máy Host trong mạng LAN. Hãy nhập thẳng địa chỉ IP LAN / NetBird hoặc bật Relay Server."
                });
            };
            (found_ip, Some(clean_id))
        };
        if discover_local_devices && effective_quick_connect && session_password.trim().is_empty() {
            if let Some(secret) = clean_secret {
                match standalone_connect_with_account(
                    http,
                    &target_host,
                    want_id_opt.as_deref(),
                    secret,
                    client_endpoint_id,
                    is_en,
                )
                .await
                {
                    Ok(resp) => return Ok(resp),
                    Err(e) if e.to_string().starts_with("ACCOUNT_LAN_AUTH_UNSUPPORTED:") => {
                        return Err(e);
                    }
                    Err(_) => {}
                }
            }
            if !is_direct {
                bail!(if is_en {
                    "Please enter the connection password for this device."
                } else {
                    "Vui lòng nhập mật khẩu kết nối cho thiết bị này."
                });
            }
        }
        return standalone_connect(
            http,
            &target_host,
            want_id_opt.as_deref(),
            session_password,
            client_endpoint_id,
            is_en,
        )
        .await;
    }

    let clean_id = normalize_device_id(trimmed_target);
    if clean_id.len() != 9 {
        bail!(if is_en {
            "Device ID must be exactly 9 digits."
        } else {
            "ID thiết bị phải gồm đúng 9 chữ số."
        });
    }

    // Mục 5.2.3 & 5.3: When local discovery is ON and connecting to an account device,
    // attempt zero-password LAN/Mesh HMAC auth via 47995/TCP first before falling back to Direct -> Relay.
    if discover_local_devices && effective_quick_connect {
        if let Some(secret) = clean_secret {
            if let Some(found_ip) = discover_lan_host_ip(
                http,
                &clean_id,
                broadcast_addrs,
                direct_ip_hint,
                450,
            )
            .await
            {
                if let Ok(resp) = standalone_connect_with_account(
                    http,
                    &found_ip,
                    Some(&clean_id),
                    secret,
                    client_endpoint_id,
                    is_en,
                )
                .await
                {
                    return Ok(resp);
                }
            }
        }
    }

    // Fast-path for manual password connect to a Local/Mesh host even when Client is signed in + Relay is ON
    // (avoids hitting stale credentials on Relay Server when the local Host runs Standalone / signed out).
    if discover_local_devices && !effective_quick_connect && !session_password.trim().is_empty() {
        if let Some(found_ip) = discover_lan_host_ip(
            http,
            &clean_id,
            broadcast_addrs,
            direct_ip_hint,
            450,
        )
        .await
        {
            return standalone_connect(
                http,
                &found_ip,
                Some(&clean_id),
                session_password,
                client_endpoint_id,
                is_en,
            )
            .await;
        }
    }

    // Control Plane failover (Direct -> Relay). When discover_local_devices is OFF,
    // local LAN/Mesh discovery is skipped completely.
    let mut candidates = build_server_candidates(&cfg);
    if candidates.is_empty() {
        bail!(if is_en {
            "No Relay Server URL configured. Enter a server URL in Settings or disable Relay Server for LAN/Mesh."
        } else {
            "Chưa nhập địa chỉ Relay Server. Hãy nhập địa chỉ máy chủ trong Cài đặt hoặc tắt Relay Server để dùng LAN/Mesh."
        });
    }

    if let Some(hint_srv) = { DEVICE_SERVER_HINTS.lock().await.get(&clean_id).cloned() } {
        if let Some(pos) = candidates.iter().position(|u| u.eq_ignore_ascii_case(&hint_srv)) {
            if pos > 0 {
                let item = candidates.remove(pos);
                candidates.insert(0, item);
            }
        }
    }

    let path = obf_str!("/api/v1/sessions/connect", 0xB4);
    let mut last_err: Option<String> = None;
    let mut attempted_servers = 0usize;
    let mut token_expired_count = 0usize;
    let mut last_token_err: Option<String> = None;

    for (idx, srv_url) in candidates.iter().enumerate() {
        let Some(tok) = resolve_token_for_server(token_bundle, srv_url) else {
            continue;
        };
        attempted_servers += 1;
        let url = format!("{srv_url}{path}");
        let resp = match http
            .post(&url)
            .bearer_auth(&tok)
            .json(&ConnectSessionRequest {
                device_id: clean_id.clone(),
                session_password: session_password.to_string(),
                client_endpoint_id: client_endpoint_id.to_string(),
                same_account_quick_connect: effective_quick_connect,
            })
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(iremote_proto::format_network_error(&e.to_string(), is_en));
                continue;
            }
        };

        if !resp.status().is_success() {
            let code = resp.status();
            let body = resp.text().await.unwrap_or_default();
            let friendly = iremote_proto::format_api_error(code.as_u16(), &body, is_en);
            let has_more = idx + 1 < candidates.len();
            if should_failover_status(code)
                || (has_more
                    && (code == reqwest::StatusCode::NOT_FOUND
                        || code == reqwest::StatusCode::SERVICE_UNAVAILABLE
                        || body.to_ascii_lowercase().contains("offline")))
            {
                last_err = Some(friendly);
                continue;
            }
            if code == reqwest::StatusCode::UNAUTHORIZED {
                let lower = body.to_ascii_lowercase();
                if lower.contains("password") {
                    if effective_quick_connect && session_password.trim().is_empty() {
                        bail!(
                            "ACCOUNT_LAN_AUTH_UNSUPPORTED:{}",
                            if is_en {
                                "Host signed out of the account or disabled passwordless access. Please enter the connection password."
                            } else {
                                "Host đã đăng xuất khỏi tài khoản hoặc tắt kết nối không cần mật khẩu. Vui lòng nhập mật khẩu kết nối."
                            }
                        );
                    }
                    bail!("AUTH_REJECTED:{friendly}");
                }
                token_expired_count += 1;
                last_token_err = Some(friendly.clone());
                last_err = Some(friendly);
                if has_more {
                    continue;
                }
                break;
            }
            if discover_local_devices
                && !effective_quick_connect
                && !session_password.trim().is_empty()
            {
                if let Some(found_ip) = discover_lan_host_ip(
                    http,
                    &clean_id,
                    broadcast_addrs,
                    direct_ip_hint,
                    600,
                )
                .await
                {
                    return standalone_connect(
                        http,
                        &found_ip,
                        Some(&clean_id),
                        session_password,
                        client_endpoint_id,
                        is_en,
                    )
                    .await;
                }
            }
            bail!("{friendly}");
        }

        let parsed: ConnectSessionResponse = resp.json().await?;
        set_active_server_url(srv_url);
        return Ok(parsed);
    }

    if attempted_servers > 0 && token_expired_count == attempted_servers {
        let msg = last_token_err.unwrap_or_else(|| {
            if is_en {
                "Session expired. Please sign in again.".to_string()
            } else {
                "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại.".to_string()
            }
        });
        bail!("TOKEN_EXPIRED:{msg}");
    }

    if discover_local_devices
        && !effective_quick_connect
        && !session_password.trim().is_empty()
    {
        if let Some(found_ip) = discover_lan_host_ip(
            http,
            &clean_id,
            broadcast_addrs,
            direct_ip_hint,
            600,
        )
        .await
        {
            return standalone_connect(
                http,
                &found_ip,
                Some(&clean_id),
                session_password,
                client_endpoint_id,
                is_en,
            )
            .await;
        }
    }

    bail!(
        "{}",
        last_err.unwrap_or_else(|| if is_en {
            "Unable to reach any configured Relay Server.".to_string()
        } else {
            "Không thể kết nối tới bất kỳ Relay Server nào đã cấu hình.".to_string()
        })
    )
}
