use crate::sysinfo;
use iremote_proto::{
    normalize_device_id, now_unix_secs, verify_account_lan_hmac, ConnectSessionResponse,
    PasswordMode, SignedSessionGrant, VirtualDisplayConfig, DEFAULT_TCP_PORTS, DEFAULT_UDP_PORTS,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{watch, RwLock, Semaphore};
use tracing::{debug, info, warn};

/// Local LAN/Mesh Standalone Control Plane TCP port (HTTP-JSON, private networks only).
pub const STANDALONE_CONTROL_PORT: u16 = 47995;
/// Local LAN UDP discovery beacon port for resolving 9-digit Device IDs without a VPS.
pub const STANDALONE_DISCOVERY_PORT: u16 = 47996;

const DISCOVER_PREFIX: &str = "IREMOTE_DISCOVER_V1:";
const MAX_HTTP_REQ_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct StandaloneHostState {
    pub device_id: String,
    pub host_name: String,
    pub host_verify_secret_hex: String,
    pub endpoint_addr_json: String,
    pub temp_password: String,
    pub permanent_password: Option<String>,
    pub password_mode: PasswordMode,
    pub virtual_display: VirtualDisplayConfig,
    pub paused: bool,
    pub account_lan_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandaloneConnectRequest {
    #[serde(default)]
    pub target_device_id: Option<String>,
    #[serde(default)]
    pub session_password: String,
    pub client_endpoint_id: String,
    #[serde(default)]
    pub account_auth_nonce: Option<String>,
    #[serde(default)]
    pub account_auth_hmac: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandaloneChallengeResponse {
    pub nonce: String,
    pub expires_at: u64,
    pub supports_account_auth: bool,
}

const CHALLENGE_TTL_SECS: u64 = 20;
const MAX_ACTIVE_NONCES: usize = 128;

#[derive(Clone, Default)]
pub struct ChallengeNonceStore {
    inner: Arc<Mutex<HashMap<String, Instant>>>,
}

impl ChallengeNonceStore {
    pub fn issue(&self) -> String {
        let mut bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut bytes);
        let nonce = hex::encode(bytes);
        let now = Instant::now();
        let mut guard = self.inner.lock().expect("nonce mutex poisoned");
        guard.retain(|_, issued| now.duration_since(*issued) <= Duration::from_secs(CHALLENGE_TTL_SECS));
        while guard.len() >= MAX_ACTIVE_NONCES {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            } else {
                break;
            }
        }
        guard.insert(nonce.clone(), now);
        nonce
    }

    pub fn consume(&self, nonce: &str) -> bool {
        let trimmed = nonce.trim();
        if trimmed.is_empty() {
            return false;
        }
        let now = Instant::now();
        let mut guard = self.inner.lock().expect("nonce mutex poisoned");
        guard.retain(|_, issued| now.duration_since(*issued) <= Duration::from_secs(CHALLENGE_TTL_SECS));
        guard
            .remove(trimmed)
            .is_some_and(|issued| now.duration_since(issued) <= Duration::from_secs(CHALLENGE_TTL_SECS))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandalonePingResponse {
    pub device_id: String,
    pub host_name: String,
    pub lan_ip: Option<String>,
    pub netbird_ip: Option<String>,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mesh_peers: Vec<String>,
    #[serde(default)]
    pub supports_account_auth: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalDiscoveredHost {
    pub device_id: String,
    pub host_name: String,
    pub ip: String,
    pub lan_ip: Option<String>,
    pub netbird_ip: Option<String>,
    /// `"lan" | "netbird" | "tailscale" | "peer"`
    pub via: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mesh_peers: Vec<String>,
    #[serde(default)]
    pub supports_account_auth: bool,
}

pub fn is_mesh_cgnat_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        IpAddr::V6(_) => false,
    }
}

pub fn is_allowed_private_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                // CGNAT mesh VPN (NetBird / Tailscale 100.64.0.0/10)
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                // Radmin VPN 26.0.0.0/8
                || o[0] == 26
        }
        IpAddr::V6(v6) => {
            v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.is_empty() && bb.is_empty() {
        return false;
    }
    let max_len = ab.len().max(bb.len());
    let mut diff = ab.len() ^ bb.len();
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0) as usize;
        let y = bb.get(i).copied().unwrap_or(0) as usize;
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone)]
struct LocalNetSnapshot {
    lan_ip: Option<String>,
    mesh: Option<sysinfo::DetectedMeshVpn>,
}

fn http_json_response(status: u16, reason: &str, body_json: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_json}",
        body_json.len()
    )
    .into_bytes()
}

#[cfg(test)]
fn authorize_standalone_request(
    st: &StandaloneHostState,
    nonces: &ChallengeNonceStore,
    req: StandaloneConnectRequest,
    peer_ip: IpAddr,
) -> Result<ConnectSessionResponse, (u16, &'static str, String)> {
    let net = LocalNetSnapshot {
        lan_ip: sysinfo::detect_lan_ip(),
        mesh: sysinfo::detect_mesh_vpn(),
    };
    authorize_standalone_request_with_net(st, nonces, req, peer_ip, net)
}

fn authorize_standalone_request_with_net(
    st: &StandaloneHostState,
    nonces: &ChallengeNonceStore,
    req: StandaloneConnectRequest,
    peer_ip: IpAddr,
    net: LocalNetSnapshot,
) -> Result<ConnectSessionResponse, (u16, &'static str, String)> {
    if st.paused {
        return Err((
            503,
            "Service Unavailable",
            r#"{"error":"host paused"}"#.to_string(),
        ));
    }

    if let Some(ref want_id) = req.target_device_id {
        let clean: String = want_id.chars().filter(|c| c.is_ascii_digit()).collect();
        if !clean.is_empty() && clean != st.device_id {
            return Err((
                404,
                "Not Found",
                r#"{"error":"device_id mismatch"}"#.to_string(),
            ));
        }
    }

    let mut matched_temp = false;
    let mut matched_perm = false;
    let mut matched_account_hmac = false;

    let nonce_opt = req
        .account_auth_nonce
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let hmac_opt = req
        .account_auth_hmac
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let (Some(nonce), Some(provided_hmac)) = (nonce_opt, hmac_opt) {
        let nonce_ok = nonces.consume(nonce);
        let secret_ok = st.account_lan_secret.as_deref().is_some_and(|sec| {
            verify_account_lan_hmac(sec, &st.device_id, &req.client_endpoint_id, nonce, provided_hmac)
                .is_ok()
        });
        if !nonce_ok || !secret_ok {
            warn!("Standalone LAN/Mesh account HMAC auth failed from {peer_ip} (nonce_ok={nonce_ok})");
            return Err((
                401,
                "Unauthorized",
                r#"{"error":"account_lan_auth_failed"}"#.to_string(),
            ));
        }
        matched_account_hmac = true;
    } else {
        let supplied = req.session_password.trim();
        let allow_temp = matches!(
            st.password_mode,
            PasswordMode::Both | PasswordMode::TemporaryOnly
        );
        let allow_perm = matches!(
            st.password_mode,
            PasswordMode::Both | PasswordMode::PermanentOnly
        );

        matched_temp = allow_temp && ct_eq(supplied, st.temp_password.trim());
        matched_perm = allow_perm
            && st
                .permanent_password
                .as_deref()
                .is_some_and(|perm| ct_eq(supplied, perm.trim()));

        if !matched_temp && !matched_perm {
            warn!("Standalone LAN/Mesh auth failed from {peer_ip}");
            return Err((
                401,
                "Unauthorized",
                r#"{"error":"invalid session password"}"#.to_string(),
            ));
        }
    }

    let grant = SignedSessionGrant::sign(
        st.device_id.clone(),
        req.client_endpoint_id,
        60,
        &st.host_verify_secret_hex,
    )
    .map_err(|_| {
        (
            500,
            "Internal Server Error",
            r#"{"error":"failed signing local session grant"}"#.to_string(),
        )
    })?;

    if matched_account_hmac {
        info!("Standalone LAN/Mesh session authorized via account_lan_secret HMAC for peer {peer_ip}");
    } else {
        info!("Standalone LAN/Mesh session authorized for peer {peer_ip}");
    }
    Ok(ConnectSessionResponse {
        device_id: st.device_id.clone(),
        host_name: st.host_name.clone(),
        netbird_ip: net.mesh.as_ref().map(|m| m.ip.clone()),
        lan_ip: net.lan_ip,
        mesh_provider: net.mesh.as_ref().map(|m| m.provider.clone()),
        host_endpoint_addr_json: st.endpoint_addr_json.clone(),
        session_grant: grant,
        tcp_ports: DEFAULT_TCP_PORTS.to_vec(),
        udp_ports: DEFAULT_UDP_PORTS.to_vec(),
        relay_url: String::new(),
        virtual_display: st.virtual_display.clone(),
        used_permanent_password: !matched_account_hmac && matched_perm && !matched_temp,
    })
}

async fn handle_standalone_conn(
    mut stream: TcpStream,
    peer: SocketAddr,
    state: Arc<RwLock<StandaloneHostState>>,
    nonces: ChallengeNonceStore,
) {
    if !is_allowed_private_peer(peer.ip()) {
        let resp = http_json_response(403, "Forbidden", r#"{"error":"private network only"}"#);
        let _ = stream.write_all(&resp).await;
        return;
    }

    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let mut expected_total: Option<usize> = None;

    let read_res = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() > MAX_HTTP_REQ_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "request too large",
                ));
            }
            if expected_total.is_none() {
                if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&buf[..hdr_end]);
                    let content_len = headers
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    let total = hdr_end
                        .checked_add(4)
                        .and_then(|v| v.checked_add(content_len))
                        .ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "content-length overflow",
                            )
                        })?;
                    if total > MAX_HTTP_REQ_BYTES {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "request too large",
                        ));
                    }
                    expected_total = Some(total);
                }
            }
            if let Some(total) = expected_total {
                if buf.len() >= total {
                    break;
                }
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await;

    if !matches!(read_res, Ok(Ok(()))) {
        return;
    }

    let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return;
    };
    let head = String::from_utf8_lossy(&buf[..hdr_end]);
    let first_line = head.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let body_end = expected_total.unwrap_or(buf.len()).min(buf.len());
    let body = &buf[hdr_end + 4..body_end];

    let st = state.read().await.clone();

    if method == "GET" && path == "/standalone/ping" {
        if st.paused {
            let resp = http_json_response(503, "Service Unavailable", r#"{"error":"host paused"}"#);
            let _ = stream.write_all(&resp).await;
            return;
        }
        let (lan_ip, mesh) = tokio::task::spawn_blocking(|| {
            (sysinfo::detect_lan_ip(), sysinfo::detect_mesh_vpn())
        })
        .await
        .unwrap_or((None, None));
        let self_mesh_ip = mesh.as_ref().map(|m| m.ip.clone());
        // Share known Mesh CGNAT peers (best-effort, <= 350ms) so sandboxed clients (e.g. Android over 4G/5G)
        // can discover other iShine hosts on the same NetBird/Tailscale network via 1-hop gossip.
        let shared_mesh_peers = tokio::time::timeout(
            Duration::from_millis(350),
            collect_mesh_peer_ips(false),
        )
        .await
        .unwrap_or_else(|_| cached_mesh_peers_snapshot())
        .into_iter()
        .filter_map(|(ip, _)| {
            let parsed: IpAddr = ip.parse().ok()?;
            if is_mesh_cgnat_ip(parsed) && self_mesh_ip.as_deref() != Some(ip.as_str()) {
                Some(ip)
            } else {
                None
            }
        })
        .take(24)
        .collect::<Vec<_>>();
        let ping = StandalonePingResponse {
            device_id: st.device_id,
            host_name: st.host_name,
            lan_ip,
            netbird_ip: self_mesh_ip,
            port: STANDALONE_CONTROL_PORT,
            mesh_peers: shared_mesh_peers,
            supports_account_auth: st.account_lan_secret.as_deref().is_some_and(|s| !s.is_empty()),
        };
        let json = serde_json::to_string(&ping).unwrap_or_else(|_| "{}".to_string());
        let _ = stream
            .write_all(&http_json_response(200, "OK", &json))
            .await;
        return;
    }

    if (method == "GET" || method == "POST") && path == "/standalone/challenge" {
        if st.paused {
            let resp = http_json_response(503, "Service Unavailable", r#"{"error":"host paused"}"#);
            let _ = stream.write_all(&resp).await;
            return;
        }
        let nonce = nonces.issue();
        let challenge = StandaloneChallengeResponse {
            nonce,
            expires_at: now_unix_secs().saturating_add(CHALLENGE_TTL_SECS),
            supports_account_auth: st.account_lan_secret.as_deref().is_some_and(|s| !s.is_empty()),
        };
        let json = serde_json::to_string(&challenge).unwrap_or_else(|_| "{}".to_string());
        let _ = stream
            .write_all(&http_json_response(200, "OK", &json))
            .await;
        return;
    }

    if method != "POST" || path != "/standalone/connect" {
        let _ = stream
            .write_all(&http_json_response(404, "Not Found", r#"{"error":"not found"}"#))
            .await;
        return;
    }

    let Ok(req) = serde_json::from_slice::<StandaloneConnectRequest>(body) else {
        let _ = stream
            .write_all(&http_json_response(
                400,
                "Bad Request",
                r#"{"error":"invalid JSON payload"}"#,
            ))
            .await;
        return;
    };

    let (lan_ip, mesh) = tokio::task::spawn_blocking(|| {
        (sysinfo::detect_lan_ip(), sysinfo::detect_mesh_vpn())
    })
    .await
    .unwrap_or((None, None));
    let net = LocalNetSnapshot { lan_ip, mesh };

    match authorize_standalone_request_with_net(&st, &nonces, req, peer.ip(), net) {
        Ok(resp_obj) => {
            let json = serde_json::to_string(&resp_obj).unwrap_or_else(|_| "{}".to_string());
            let _ = stream
                .write_all(&http_json_response(200, "OK", &json))
                .await;
        }
        Err((code, reason, err_json)) => {
            let _ = stream
                .write_all(&http_json_response(code, reason, &err_json))
                .await;
        }
    }
}

/// Start both the local LAN/Mesh TCP auth endpoint (`47995`) and UDP discovery responder (`47996`).
/// Stops cleanly when `shutdown_rx` signals `true`.
pub async fn run_standalone_host_listener(
    state: Arc<RwLock<StandaloneHostState>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    // 1. Spawn UDP LAN discovery responder (best-effort)
    let udp_state = state.clone();
    let mut udp_stop = shutdown_rx.clone();
    tokio::spawn(async move {
        let Ok(sock) = UdpSocket::bind(("0.0.0.0", STANDALONE_DISCOVERY_PORT)).await else {
            debug!("Standalone UDP discovery port {STANDALONE_DISCOVERY_PORT} unavailable");
            return;
        };
        let sock = Arc::new(sock);
        let net_cache: Arc<RwLock<Option<(Instant, Option<String>, Option<String>)>>> =
            Arc::new(RwLock::new(None));
        let udp_sem = Arc::new(Semaphore::new(32));
        let mut buf = [0u8; 512];
        loop {
            tokio::select! {
                _ = udp_stop.changed() => {
                    if *udp_stop.borrow() { break; }
                }
                res = sock.recv_from(&mut buf) => {
                    let Ok((n, peer)) = res else { continue; };
                    if !is_allowed_private_peer(peer.ip()) {
                        continue;
                    }
                    let msg = String::from_utf8_lossy(&buf[..n]);
                    let Some(target) = msg.trim().strip_prefix(DISCOVER_PREFIX) else {
                        continue;
                    };
                    let st = udp_state.read().await.clone();
                    if st.paused {
                        continue;
                    }
                    if target == "*" || target == st.device_id {
                        let Ok(permit) = udp_sem.clone().try_acquire_owned() else {
                            continue;
                        };
                        let sock_task = sock.clone();
                        let cache_task = net_cache.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let cached = {
                                let g = cache_task.read().await;
                                g.as_ref().and_then(|(ts, lan, mesh)| {
                                    if ts.elapsed() < Duration::from_secs(3) {
                                        Some((lan.clone(), mesh.clone()))
                                    } else {
                                        None
                                    }
                                })
                            };
                            let (lan_ip, mesh_ip) = match cached {
                                Some(v) => v,
                                None => {
                                    let (lan, mesh) = tokio::task::spawn_blocking(|| {
                                        (sysinfo::detect_lan_ip(), sysinfo::detect_mesh_vpn().map(|m| m.ip))
                                    })
                                    .await
                                    .unwrap_or((None, None));
                                    *cache_task.write().await = Some((Instant::now(), lan.clone(), mesh.clone()));
                                    (lan, mesh)
                                }
                            };
                            let shared_mesh_peers: Vec<String> = cached_mesh_peers_snapshot()
                                .into_iter()
                                .filter_map(|(ip, _)| {
                                    let parsed: IpAddr = ip.parse().ok()?;
                                    if is_mesh_cgnat_ip(parsed) && mesh_ip.as_deref() != Some(ip.as_str()) {
                                        Some(ip)
                                    } else {
                                        None
                                    }
                                })
                                .take(12)
                                .collect();
                            let reply = StandalonePingResponse {
                                device_id: st.device_id,
                                host_name: st.host_name,
                                lan_ip,
                                netbird_ip: mesh_ip,
                                port: STANDALONE_CONTROL_PORT,
                                mesh_peers: shared_mesh_peers,
                                supports_account_auth: st.account_lan_secret.as_deref().is_some_and(|s| !s.is_empty()),
                            };
                            if let Ok(bytes) = serde_json::to_vec(&reply) {
                                let _ = sock_task.send_to(&bytes, peer).await;
                            }
                        });
                    }
                }
            }
        }
    });

    // 2. TCP HTTP-JSON auth server on 0.0.0.0:47995
    let listener = match TcpListener::bind(("0.0.0.0", STANDALONE_CONTROL_PORT)).await {
        Ok(l) => {
            info!("Standalone LAN/Mesh control listener bound on 0.0.0.0:{STANDALONE_CONTROL_PORT}");
            l
        }
        Err(err) => {
            warn!("Standalone control listener port {STANDALONE_CONTROL_PORT} busy: {err}");
            return;
        }
    };

    let nonces = ChallengeNonceStore::default();
    let conn_sem = Arc::new(Semaphore::new(64));
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() { break; }
            }
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { continue; };
                let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                    warn!("Standalone control listener at max concurrent connections; dropping {peer}");
                    continue;
                };
                let st = state.clone();
                let nc = nonces.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_standalone_conn(stream, peer, st, nc).await;
                });
            }
        }
    }
}

type MeshPeerCache = RwLock<(Option<Instant>, Vec<(String, String)>)>;
static MESH_PEER_CACHE: OnceLock<MeshPeerCache> = OnceLock::new();

fn enumerate_local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let Ok(ifaces) = local_ip_address::list_afinet_netifas() else {
        return out;
    };
    let mut seen = HashSet::new();
    for (_name, ip) in ifaces {
        let IpAddr::V4(v4) = ip else { continue };
        let o = v4.octets();
        if v4.is_loopback() || v4.is_link_local() {
            continue;
        }
        // Skip CGNAT mesh tunnels for UDP broadcast (mesh peers use unicast UDP / HTTP ping).
        if o[0] == 100 && (64..=127).contains(&o[1]) {
            continue;
        }
        if seen.insert(v4) {
            out.push(v4);
        }
    }
    out
}

fn cached_mesh_peers_snapshot() -> Vec<(String, String)> {
    MESH_PEER_CACHE
        .get()
        .and_then(|c| c.try_read().ok().map(|g| g.1.clone()))
        .unwrap_or_default()
}

pub fn parse_netbird_peers_json(raw: &str) -> Vec<(String, &'static str)> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(details) = val
        .get("peers")
        .and_then(|p| p.get("details"))
        .and_then(|d| d.as_array())
    else {
        return Vec::new();
    };
    let mut connected = Vec::new();
    let mut wakeable = Vec::new();
    let mut seen = HashSet::new();
    for item in details {
        let status = item.get("status").and_then(|s| s.as_str()).unwrap_or("").trim();
        let is_connected = status.eq_ignore_ascii_case("connected");
        // Include Idle / Connecting peers so probing wakes NetBird Lazy Connections & 4G/5G handshakes.
        let is_wakeable = status.eq_ignore_ascii_case("idle")
            || status.eq_ignore_ascii_case("connecting");
        if !is_connected && !is_wakeable {
            continue;
        }
        let Some(ip_raw) = item.get("netbirdIp").and_then(|s| s.as_str()) else {
            continue;
        };
        let ip = ip_raw.split('/').next().unwrap_or("").trim();
        if let Ok(parsed) = ip.parse::<IpAddr>() {
            if is_allowed_private_peer(parsed) && seen.insert(parsed.to_string()) {
                if is_connected {
                    connected.push((parsed.to_string(), "netbird"));
                } else {
                    wakeable.push((parsed.to_string(), "netbird"));
                }
            }
        }
    }
    connected.extend(wakeable);
    connected.truncate(48);
    connected
}

pub fn parse_tailscale_peers_json(raw: &str) -> Vec<(String, &'static str)> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(peers) = val.get("Peer").and_then(|p| p.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (_key, item) in peers {
        let online = item.get("Online").and_then(|b| b.as_bool()).unwrap_or(false);
        if !online {
            continue;
        }
        let Some(ips) = item.get("TailscaleIPs").and_then(|a| a.as_array()) else {
            continue;
        };
        if let Some(v4) = ips
            .iter()
            .filter_map(|v| v.as_str())
            .find_map(|s| s.trim().parse::<Ipv4Addr>().ok())
        {
            if is_allowed_private_peer(IpAddr::V4(v4)) {
                out.push((v4.to_string(), "tailscale"));
            }
        }
    }
    out.truncate(48);
    out
}

fn read_netbird_peers_sync() -> Option<Vec<(String, String)>> {
    let mut bins: Vec<String> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        bins.push(r"C:\Program Files\NetBird\netbird.exe".to_string());
        bins.push(r"C:\Program Files (x86)\NetBird\netbird.exe".to_string());
        if let Ok(la) = std::env::var("LOCALAPPDATA") {
            bins.push(format!(r"{la}\NetBird\netbird.exe"));
        }
    }
    bins.push("netbird".to_string());

    for bin in bins {
        if let Ok(res) = sysinfo::silent_command(&bin)
            .args(["status", "--json"])
            .output()
        {
            if res.status.success() {
                let text = String::from_utf8_lossy(&res.stdout);
                let peers = parse_netbird_peers_json(&text)
                    .into_iter()
                    .map(|(ip, via)| (ip, via.to_string()))
                    .collect();
                return Some(peers);
            }
        }
    }
    None
}

fn read_tailscale_peers_sync() -> Option<Vec<(String, String)>> {
    let mut bins: Vec<String> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        bins.push(r"C:\Program Files\Tailscale\tailscale.exe".to_string());
        bins.push(r"C:\Program Files (x86)\Tailscale\tailscale.exe".to_string());
        if let Ok(la) = std::env::var("LOCALAPPDATA") {
            bins.push(format!(r"{la}\Tailscale\tailscale.exe"));
        }
    }
    bins.push("tailscale".to_string());

    for bin in bins {
        if let Ok(res) = sysinfo::silent_command(&bin)
            .args(["status", "--json"])
            .output()
        {
            if res.status.success() {
                let text = String::from_utf8_lossy(&res.stdout);
                let peers = parse_tailscale_peers_json(&text)
                    .into_iter()
                    .map(|(ip, via)| (ip, via.to_string()))
                    .collect();
                return Some(peers);
            }
        }
    }
    None
}

static MESH_REFRESH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

async fn collect_mesh_peer_ips(force_refresh: bool) -> Vec<(String, String)> {
    let cache = MESH_PEER_CACHE.get_or_init(|| RwLock::new((None, Vec::new())));

    if !force_refresh {
        let guard = cache.read().await;
        if guard
            .0
            .is_some_and(|ts| ts.elapsed() < Duration::from_secs(10))
        {
            return guard.1.clone();
        }
    }

    let refresh_lock = MESH_REFRESH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()));
    let _refresh_guard = refresh_lock.lock().await;
    if !force_refresh {
        let guard = cache.read().await;
        if guard
            .0
            .is_some_and(|ts| ts.elapsed() < Duration::from_secs(10))
        {
            return guard.1.clone();
        }
    }

    let nb_fut = tokio::time::timeout(
        Duration::from_millis(2500),
        tokio::task::spawn_blocking(read_netbird_peers_sync),
    );
    let ts_fut = tokio::time::timeout(
        Duration::from_millis(2500),
        tokio::task::spawn_blocking(read_tailscale_peers_sync),
    );
    let (nb_res, ts_res) = tokio::join!(nb_fut, ts_fut);

    let nb_opt = nb_res.ok().and_then(|r| r.ok()).flatten();
    let ts_opt = ts_res.ok().and_then(|r| r.ok()).flatten();
    let any_cli_ok = nb_opt.is_some() || ts_opt.is_some();

    let mut fresh: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for list in [nb_opt, ts_opt].into_iter().flatten() {
        for (ip, via) in list {
            if seen.insert(ip.clone()) {
                fresh.push((ip, via));
            }
        }
    }

    let mut guard = cache.write().await;
    // Preserve last valid mesh peer list if both CLIs temporarily timed out (e.g. during 4G/5G handoff).
    if !any_cli_ok
        && !guard.1.is_empty()
        && guard
            .0
            .is_some_and(|ts| ts.elapsed() < Duration::from_secs(300))
    {
        return guard.1.clone();
    }
    *guard = (Some(Instant::now()), fresh.clone());
    fresh
}

pub fn merge_discovered_host(
    map: &mut HashMap<String, LocalDiscoveredHost>,
    info: StandalonePingResponse,
    src_ip: &str,
    via: &str,
) {
    let clean_id = normalize_device_id(&info.device_id);
    if clean_id.len() != 9 {
        return;
    }
    let is_lan_hit = via == "lan";
    let preferred_ip = src_ip.to_string();

    if let Some(existing) = map.get_mut(&clean_id) {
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
        if is_lan_hit && existing.via != "lan" {
            existing.ip = src_ip.to_string();
            existing.via = "lan".to_string();
        }
        return;
    }

    map.insert(
        clean_id.clone(),
        LocalDiscoveredHost {
            device_id: clean_id,
            host_name: if info.host_name.trim().is_empty() {
                "iShine Host".to_string()
            } else {
                info.host_name
            },
            ip: preferred_ip,
            lan_ip: info.lan_ip,
            netbird_ip: info.netbird_ip,
            via: via.to_string(),
            mesh_peers: info.mesh_peers,
            supports_account_auth: info.supports_account_auth,
        },
    );
}

async fn http_standalone_ping(
    http: &reqwest::Client,
    ip: &str,
    timeout_ms: u64,
) -> Option<StandalonePingResponse> {
    let trimmed = ip.trim();
    if let Ok(parsed) = trimmed.parse::<IpAddr>() {
        if !is_allowed_private_peer(parsed) {
            return None;
        }
    } else {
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

/// Discover active iShine hosts across all local LAN subnets (directed UDP broadcast + `255.255.255.255`)
/// and NetBird / Tailscale / known mesh peers (unicast UDP + HTTP ping fallback + 1-hop mesh gossip).
pub async fn discover_local_hosts(
    http: &reqwest::Client,
    extra_peers: &[String],
    timeout_ms: u64,
    force_refresh: bool,
) -> Vec<LocalDiscoveredHost> {
    let mesh_peers = collect_mesh_peer_ips(force_refresh).await;

    let mut unicast_peers: Vec<(String, String)> = mesh_peers;
    let mut seen_peer_ips: HashSet<String> = unicast_peers.iter().map(|(ip, _)| ip.clone()).collect();
    let mut hostnames_to_resolve: Vec<String> = Vec::new();
    for raw in extra_peers {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            if is_allowed_private_peer(ip) && seen_peer_ips.insert(ip.to_string()) {
                let via = if is_mesh_cgnat_ip(ip) { "netbird" } else { "peer" };
                unicast_peers.push((ip.to_string(), via.to_string()));
            }
        } else if trimmed.contains('.') && !trimmed.contains('/') && !trimmed.contains(' ') {
            hostnames_to_resolve.push(trimmed.to_string());
        }
    }

    if !hostnames_to_resolve.is_empty() {
        let mut dns_tasks = Vec::new();
        for host in hostnames_to_resolve.into_iter().take(12) {
            dns_tasks.push(tokio::spawn(async move {
                let target = format!("{host}:{STANDALONE_CONTROL_PORT}");
                let addrs = tokio::time::timeout(
                    Duration::from_millis(450),
                    tokio::net::lookup_host(target),
                )
                .await
                .ok()?
                .ok()?;
                let mut resolved = Vec::new();
                for sa in addrs {
                    if is_allowed_private_peer(sa.ip()) {
                        resolved.push(sa.ip());
                    }
                }
                Some(resolved)
            }));
        }
        for t in dns_tasks {
            if let Ok(Some(ips)) = t.await {
                for ip in ips {
                    let s = ip.to_string();
                    if seen_peer_ips.insert(s.clone()) {
                        let via = if is_mesh_cgnat_ip(ip) { "netbird" } else { "peer" };
                        unicast_peers.push((s, via.to_string()));
                    }
                }
            }
        }
    }

    let lan_wait_ms = timeout_ms.clamp(350, 600);
    let has_mesh_or_peers = !unicast_peers.is_empty();
    let mesh_wait_ms = if has_mesh_or_peers {
        timeout_ms.max(1800)
    } else {
        lan_wait_ms
    };

    let peer_via_map: HashMap<String, String> = unicast_peers
        .iter()
        .map(|(ip, via)| (ip.clone(), via.clone()))
        .collect();

    let (tx, mut rx) = tokio::sync::mpsc::channel::<(StandalonePingResponse, String, String)>(96);
    let probe = format!("{DISCOVER_PREFIX}*");
    let local_v4s = enumerate_local_ipv4_addrs();

    // 1. Multi-interface LAN UDP broadcast
    let mut udp_handles = Vec::new();
    for v4 in local_v4s {
        let tx_c = tx.clone();
        let probe_c = probe.clone();
        let wait_ms = lan_wait_ms;
        udp_handles.push(tokio::spawn(async move {
            let Ok(sock) = UdpSocket::bind((v4, 0)).await else {
                return;
            };
            let _ = sock.set_broadcast(true);
            let o = v4.octets();
            let directed_bcast = Ipv4Addr::new(o[0], o[1], o[2], 255);
            let _ = sock
                .send_to(probe_c.as_bytes(), (directed_bcast, STANDALONE_DISCOVERY_PORT))
                .await;
            let _ = sock
                .send_to(
                    probe_c.as_bytes(),
                    (Ipv4Addr::BROADCAST, STANDALONE_DISCOVERY_PORT),
                )
                .await;

            let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
            let mut buf = [0u8; 2048];
            loop {
                let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                if rem.is_zero() {
                    break;
                }
                match tokio::time::timeout(rem, sock.recv_from(&mut buf)).await {
                    Ok(Ok((n, peer))) => {
                        if let Ok(info) = serde_json::from_slice::<StandalonePingResponse>(&buf[..n]) {
                            let _ = tx_c
                                .send((info, peer.ip().to_string(), "lan".to_string()))
                                .await;
                        }
                    }
                    _ => break,
                }
            }
        }));
    }

    // Fallback global 0.0.0.0 socket for default broadcast + 2-pulse unicast mesh UDP probes (wakes WireGuard tunnels)
    {
        let tx_c = tx.clone();
        let probe_c = probe.clone();
        let unicast_c = unicast_peers.clone();
        let peer_via_c = peer_via_map.clone();
        let wait_ms = mesh_wait_ms;
        udp_handles.push(tokio::spawn(async move {
            let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
                return;
            };
            let _ = sock.set_broadcast(true);
            let _ = sock
                .send_to(
                    probe_c.as_bytes(),
                    (Ipv4Addr::BROADCAST, STANDALONE_DISCOVERY_PORT),
                )
                .await;
            for (ip, _) in &unicast_c {
                if let Ok(addr) = ip.parse::<IpAddr>() {
                    let _ = sock
                        .send_to(probe_c.as_bytes(), (addr, STANDALONE_DISCOVERY_PORT))
                        .await;
                }
            }

            let started = tokio::time::Instant::now();
            let deadline = started + Duration::from_millis(wait_ms);
            let mut sent_second_pulse = unicast_c.is_empty();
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
                        if let Ok(info) = serde_json::from_slice::<StandalonePingResponse>(&buf[..n]) {
                            let ip_str = peer.ip().to_string();
                            let via = peer_via_c
                                .get(&ip_str)
                                .cloned()
                                .unwrap_or_else(|| "lan".to_string());
                            let _ = tx_c.send((info, ip_str, via)).await;
                        }
                    }
                    Err(_) if !sent_second_pulse => {
                        sent_second_pulse = true;
                        for (ip, _) in &unicast_c {
                            if let Ok(addr) = ip.parse::<IpAddr>() {
                                let _ = sock
                                    .send_to(probe_c.as_bytes(), (addr, STANDALONE_DISCOVERY_PORT))
                                    .await;
                            }
                        }
                    }
                    _ => break,
                }
            }
        }));
    }

    // 2. Bounded parallel HTTP `/standalone/ping` fallback for mesh/known peers (resilient over 4G/5G + WireGuard)
    let sem = Arc::new(Semaphore::new(24));
    let http_wait_ms = mesh_wait_ms;
    let mut http_handles = Vec::with_capacity(unicast_peers.len());
    for (peer_ip, via) in unicast_peers {
        let http_c = http.clone();
        let tx_c = tx.clone();
        let sem_c = Arc::clone(&sem);
        http_handles.push(tokio::spawn(async move {
            let Ok(_permit) = sem_c.acquire().await else {
                return;
            };
            if let Some(info) = http_standalone_ping(&http_c, &peer_ip, http_wait_ms).await {
                let _ = tx_c.send((info, peer_ip, via)).await;
            }
        }));
    }
    drop(tx);

    let mut merged: HashMap<String, LocalDiscoveredHost> = HashMap::new();
    while let Some((info, src_ip, via)) = rx.recv().await {
        merge_discovered_host(&mut merged, info, &src_ip, &via);
    }
    for h in udp_handles {
        let _ = h.await;
    }
    for h in http_handles {
        let _ = h.await;
    }

    // 3. Single-hop Mesh Peer Gossip: probe any newly learned 100.64.0.0/10 peers reported by reachable hosts.
    let mut gossip_targets: Vec<String> = Vec::new();
    for h in merged.values() {
        for mp in &h.mesh_peers {
            if let Ok(ip) = mp.parse::<IpAddr>() {
                if is_mesh_cgnat_ip(ip) && seen_peer_ips.insert(ip.to_string()) {
                    gossip_targets.push(ip.to_string());
                }
            }
        }
    }
    gossip_targets.truncate(16);
    if !gossip_targets.is_empty() {
        let gossip_sem = Arc::new(Semaphore::new(16));
        let mut gossip_tasks = Vec::with_capacity(gossip_targets.len());
        for peer_ip in gossip_targets {
            let http_c = http.clone();
            let sem_c = Arc::clone(&gossip_sem);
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
                merge_discovered_host(&mut merged, info, &peer_ip, "netbird");
            }
        }
    }

    let mut list: Vec<LocalDiscoveredHost> = merged.into_values().collect();
    list.sort_by(|a, b| a.host_name.cmp(&b.host_name));
    list
}

/// Discover a specific 9-digit `device_id` over LAN broadcast or connected Mesh VPN (NetBird/Tailscale)
/// and return its best reachable IP (prioritizing LAN over Mesh).
pub async fn discover_lan_host_ip(device_id: &str, timeout_ms: u64) -> Option<String> {
    let clean_target = normalize_device_id(device_id);
    if clean_target.len() != 9 {
        return None;
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.max(400)))
        .build()
        .ok()?;
    let hosts = discover_local_hosts(&http, &[], timeout_ms, false).await;
    hosts
        .into_iter()
        .find(|h| h.device_id == clean_target)
        .map(|h| h.ip)
}

fn standalone_base_url(host_addr: &str) -> String {
    let trimmed = host_addr.trim();
    if trimmed.starts_with('[') {
        if trimmed.contains("]:") {
            format!("http://{trimmed}")
        } else {
            format!("http://{trimmed}:{STANDALONE_CONTROL_PORT}")
        }
    } else if trimmed.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("http://[{trimmed}]:{STANDALONE_CONTROL_PORT}")
    } else if trimmed.contains(':') {
        format!("http://{trimmed}")
    } else {
        format!("http://{trimmed}:{STANDALONE_CONTROL_PORT}")
    }
}

/// Authenticate directly with a Standalone Host over LAN / Mesh VPN (`http://<host>:47995/standalone/connect`).
pub async fn standalone_connect(
    http: &reqwest::Client,
    host_addr: &str,
    device_id_opt: Option<&str>,
    session_password: &str,
    client_endpoint_id: &str,
) -> Result<ConnectSessionResponse, (u16, String)> {
    let url = format!("{}/standalone/connect", standalone_base_url(host_addr));

    let resp = http
        .post(&url)
        .timeout(Duration::from_secs(5))
        .json(&StandaloneConnectRequest {
            target_device_id: device_id_opt.map(|s| s.to_string()),
            session_password: session_password.to_string(),
            client_endpoint_id: client_endpoint_id.to_string(),
            account_auth_nonce: None,
            account_auth_hmac: None,
        })
        .send()
        .await
        .map_err(|e| (0u16, e.to_string()))?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err((status.as_u16(), body));
    }

    resp.json::<ConnectSessionResponse>()
        .await
        .map_err(|e| (500u16, e.to_string()))
}

/// Passwordless LAN / Mesh authentication for same-account devices using challenge-response HMAC-SHA256.
pub async fn standalone_connect_with_account(
    http: &reqwest::Client,
    host_addr: &str,
    device_id: &str,
    account_lan_secret: &str,
    client_endpoint_id: &str,
) -> Result<ConnectSessionResponse, (u16, String)> {
    let base = standalone_base_url(host_addr);
    let ch_resp = http
        .get(format!("{base}/standalone/challenge"))
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|e| (0u16, e.to_string()))?;

    if !ch_resp.status().is_success() {
        let code = ch_resp.status().as_u16();
        let body = ch_resp.text().await.unwrap_or_default();
        return Err((code, body));
    }

    let challenge: StandaloneChallengeResponse = ch_resp
        .json()
        .await
        .map_err(|e| (500u16, e.to_string()))?;
    if !challenge.supports_account_auth {
        return Err((401, r#"{"error":"account_lan_auth_unsupported"}"#.to_string()));
    }

    let clean_id = normalize_device_id(device_id);
    let hmac_hex = iremote_proto::compute_account_lan_hmac(
        account_lan_secret,
        &clean_id,
        client_endpoint_id,
        &challenge.nonce,
    )
    .map_err(|e| (401, e.to_string()))?;

    let resp = http
        .post(format!("{base}/standalone/connect"))
        .timeout(Duration::from_secs(5))
        .json(&StandaloneConnectRequest {
            target_device_id: Some(clean_id),
            session_password: String::new(),
            client_endpoint_id: client_endpoint_id.to_string(),
            account_auth_nonce: Some(challenge.nonce),
            account_auth_hmac: Some(hmac_hex),
        })
        .send()
        .await
        .map_err(|e| (0u16, e.to_string()))?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err((status.as_u16(), body));
    }

    resp.json::<ConnectSessionResponse>()
        .await
        .map_err(|e| (500u16, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_netbird_connected_and_wakeable_peers_prioritized() {
        let sample = r#"{
            "peers": {
                "details": [
                    {"fqdn":"idle.netbird.selfhosted","netbirdIp":"100.64.0.10","status":"Idle"},
                    {"fqdn":"client-test.netbird.selfhosted","netbirdIp":"100.64.0.11","status":"Connected"},
                    {"fqdn":"connecting.netbird.selfhosted","netbirdIp":"100.64.0.12","status":"Connecting"},
                    {"fqdn":"offline.netbird.selfhosted","netbirdIp":"100.64.0.14","status":"Disconnected"},
                    {"fqdn":"cidr.netbird.selfhosted","netbirdIp":"100.64.0.13/16","status":"Connected"},
                    {"fqdn":"public.netbird.selfhosted","netbirdIp":"8.8.8.8","status":"Connected"}
                ]
            }
        }"#;
        let peers = parse_netbird_peers_json(sample);
        assert_eq!(
            peers,
            vec![
                ("100.64.0.11".to_string(), "netbird"),
                ("100.64.0.13".to_string(), "netbird"),
                ("100.64.0.10".to_string(), "netbird"),
                ("100.64.0.12".to_string(), "netbird"),
            ]
        );
    }

    #[test]
    fn parses_tailscale_online_peers_only() {
        let sample = r#"{
            "Peer": {
                "nodekey:1": {"Online": true, "TailscaleIPs": ["100.64.1.10", "fd7a:115c::1"]},
                "nodekey:2": {"Online": false, "TailscaleIPs": ["100.64.1.11"]}
            }
        }"#;
        let peers = parse_tailscale_peers_json(sample);
        assert_eq!(peers, vec![("100.64.1.10".to_string(), "tailscale")]);
    }

    #[test]
    fn merge_discovered_host_prefers_lan_over_mesh() {
        let mut map = HashMap::new();
        merge_discovered_host(
            &mut map,
            StandalonePingResponse {
                device_id: "444555666".to_string(),
                host_name: "CLIENT-TEST".to_string(),
                lan_ip: Some("192.0.2.89".to_string()),
                netbird_ip: Some("100.64.0.11".to_string()),
                port: 47995,
                mesh_peers: vec!["100.64.0.12".to_string()],
                supports_account_auth: true,
            },
            "100.64.0.11",
            "netbird",
        );
        merge_discovered_host(
            &mut map,
            StandalonePingResponse {
                device_id: "444555666".to_string(),
                host_name: "CLIENT-TEST".to_string(),
                lan_ip: Some("192.0.2.89".to_string()),
                netbird_ip: Some("100.64.0.11".to_string()),
                port: 47995,
                mesh_peers: vec![],
                supports_account_auth: true,
            },
            "192.0.2.89",
            "lan",
        );
        let entry = map.get("444555666").expect("merged host");
        assert_eq!(entry.ip, "192.0.2.89");
        assert_eq!(entry.via, "lan");
        assert_eq!(entry.netbird_ip.as_deref(), Some("100.64.0.11"));
        assert!(entry.supports_account_auth);

        // Legacy ping JSON without `supports_account_auth` must deserialize cleanly as false.
        let legacy: StandalonePingResponse = serde_json::from_str(
            r#"{"device_id":"111222333","host_name":"OLD-HOST","lan_ip":null,"netbird_ip":null,"port":47995}"#,
        )
        .expect("legacy ping json");
        assert!(!legacy.supports_account_auth);
    }

    #[test]
    fn account_lan_challenge_response_and_replay_protection() {
        let secret = hex::encode([0x55u8; 32]);
        let wrong_secret = hex::encode([0x22u8; 32]);
        let nonces = ChallengeNonceStore::default();
        let peer_ip: IpAddr = "192.0.2.21".parse().unwrap();

        let mut host_st = StandaloneHostState {
            device_id: "111222333".to_string(),
            host_name: "HOST-TEST".to_string(),
            host_verify_secret_hex: hex::encode([0x99u8; 32]),
            endpoint_addr_json: "{}".to_string(),
            temp_password: "TEMP1234".to_string(),
            permanent_password: None,
            password_mode: PasswordMode::Both,
            virtual_display: VirtualDisplayConfig::default(),
            paused: false,
            account_lan_secret: Some(secret.clone()),
        };

        // 1. Valid HMAC with fresh nonce succeeds (0-password)
        let n1 = nonces.issue();
        let sig1 = iremote_proto::compute_account_lan_hmac(&secret, "111222333", "ep-c1", &n1).unwrap();
        let ok_resp = authorize_standalone_request(
            &host_st,
            &nonces,
            StandaloneConnectRequest {
                target_device_id: Some("111222333".to_string()),
                session_password: String::new(),
                client_endpoint_id: "ep-c1".to_string(),
                account_auth_nonce: Some(n1.clone()),
                account_auth_hmac: Some(sig1.clone()),
            },
            peer_ip,
        )
        .unwrap();
        assert_eq!(ok_resp.device_id, "111222333");

        // 2. Replaying the same nonce is rejected
        let replay = authorize_standalone_request(
            &host_st,
            &nonces,
            StandaloneConnectRequest {
                target_device_id: Some("111222333".to_string()),
                session_password: String::new(),
                client_endpoint_id: "ep-c1".to_string(),
                account_auth_nonce: Some(n1),
                account_auth_hmac: Some(sig1),
            },
            peer_ip,
        );
        assert_eq!(replay.unwrap_err().0, 401);

        // 3. Wrong secret is rejected
        let n2 = nonces.issue();
        let bad_sig = iremote_proto::compute_account_lan_hmac(&wrong_secret, "111222333", "ep-c1", &n2).unwrap();
        let bad_res = authorize_standalone_request(
            &host_st,
            &nonces,
            StandaloneConnectRequest {
                target_device_id: Some("111222333".to_string()),
                session_password: String::new(),
                client_endpoint_id: "ep-c1".to_string(),
                account_auth_nonce: Some(n2),
                account_auth_hmac: Some(bad_sig),
            },
            peer_ip,
        );
        assert_eq!(bad_res.unwrap_err().0, 401);

        // 4. After logout (account_lan_secret = None), HMAC auth is rejected
        host_st.account_lan_secret = None;
        let n3 = nonces.issue();
        let sig3 = iremote_proto::compute_account_lan_hmac(&secret, "111222333", "ep-c1", &n3).unwrap();
        let logged_out_res = authorize_standalone_request(
            &host_st,
            &nonces,
            StandaloneConnectRequest {
                target_device_id: Some("111222333".to_string()),
                session_password: String::new(),
                client_endpoint_id: "ep-c1".to_string(),
                account_auth_nonce: Some(n3),
                account_auth_hmac: Some(sig3),
            },
            peer_ip,
        );
        assert_eq!(logged_out_res.unwrap_err().0, 401);
    }
}
