use bytes::{BufMut, Bytes, BytesMut};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

/// QUIC ALPN identifier for the transparent Sunshine/Moonlight Layer-4 multiplexer.
pub const ALPN_SUNSHINE_MUX: &[u8] = b"iremote/sunshine-mux/1";

/// Standard Sunshine TCP ports (HTTPS API, HTTP API, RTSP).
pub const DEFAULT_TCP_PORTS: &[u16] = &[47984, 47989, 48010];

/// Standard Sunshine UDP ports (Video, Control/ENet, Audio, Mic, RTSP/Ping).
pub const DEFAULT_UDP_PORTS: &[u16] = &[47998, 47999, 48000, 48002, 48010];

/// Stream framing type tags on bidirectional QUIC streams.
pub const STREAM_TYPE_AUTH: u8 = 0x00;
pub const STREAM_TYPE_TCP_FWD: u8 = 0x01;
pub const STREAM_TYPE_ADMIN_RPC: u8 = 0x02;
pub const STREAM_TYPE_CLIPBOARD: u8 = 0x03;
pub const STREAM_TYPE_FILE_TRANSFER: u8 = 0x04;
pub const STREAM_TYPE_CURSOR: u8 = 0x05;
pub const STREAM_TYPE_HEARTBEAT: u8 = 0x06;

/// 1-byte liveness frames exchanged over `STREAM_TYPE_HEARTBEAT (0x06)`.
pub const HEARTBEAT_PING_BYTE: u8 = 0x01;
pub const HEARTBEAT_PONG_BYTE: u8 = 0x02;

/// Host -> Client cursor shape IDs carried on `STREAM_TYPE_CURSOR` (1 byte per update).
pub const CURSOR_SHAPE_HIDDEN: u8 = 0;
pub const CURSOR_SHAPE_ARROW: u8 = 1;
pub const CURSOR_SHAPE_IBEAM: u8 = 2;
pub const CURSOR_SHAPE_WAIT: u8 = 3;
pub const CURSOR_SHAPE_CROSS: u8 = 4;
pub const CURSOR_SHAPE_UP: u8 = 5;
pub const CURSOR_SHAPE_SIZENWSE: u8 = 6;
pub const CURSOR_SHAPE_SIZENESW: u8 = 7;
pub const CURSOR_SHAPE_SIZEWE: u8 = 8;
pub const CURSOR_SHAPE_SIZENS: u8 = 9;
pub const CURSOR_SHAPE_SIZEALL: u8 = 10;
pub const CURSOR_SHAPE_NO: u8 = 11;
pub const CURSOR_SHAPE_HAND: u8 = 12;
pub const CURSOR_SHAPE_APPSTARTING: u8 = 13;
/// Non-standard / app-drawn custom cursor (e.g. Photoshop brush, game reticle): rendered in video stream.
pub const CURSOR_SHAPE_CUSTOM_IN_VIDEO: u8 = 255;

/// Client -> Host cursor mode bytes carried on `STREAM_TYPE_CURSOR`.
/// - `0`: Video cursor (Game Mode / relative mouse / background tab) -> Host restores system cursors.
/// - `1`: Local hardware cursor (Desktop Mode) -> Host hides 13 standard system cursors and streams shape IDs.
pub const CURSOR_MODE_VIDEO: u8 = 0;
pub const CURSOR_MODE_LOCAL: u8 = 1;

/// Datagram framing flags on RFC 9221 QUIC unreliable datagrams.
pub const DGRAM_SINGLE: u8 = 0x00;
pub const DGRAM_FRAGMENT: u8 = 0x01;

pub const DGRAM_SINGLE_HEADER_LEN: usize = 3;
pub const DGRAM_FRAG_HEADER_LEN: usize = 7;

/// Hard upper bounds for Virtual Display configuration (4K, 240Hz, 10-bit).
pub const MAX_VDD_WIDTH: u32 = 3840;
pub const MAX_VDD_HEIGHT: u32 = 2160;
pub const MAX_VDD_REFRESH_HZ: u32 = 240;
pub const MIN_VDD_WIDTH: u32 = 800;
pub const MIN_VDD_HEIGHT: u32 = 600;
pub const MIN_VDD_REFRESH_HZ: u32 = 30;

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("invalid grant signature")]
    InvalidSignature,
    #[error("session grant expired")]
    GrantExpired,
    #[error("endpoint id mismatch in session grant")]
    EndpointMismatch,
    #[error("device id mismatch in session grant")]
    DeviceMismatch,
    #[error("invalid frame: {0}")]
    InvalidFrame(&'static str),
    #[error("datagram max size too small: {0}")]
    MaxDatagramTooSmall(usize),
    #[error("invalid virtual display config: {0}")]
    InvalidVirtualDisplay(&'static str),
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Normalize a 9-digit TeamViewer-style Device ID (strips spaces/dashes).
pub fn normalize_device_id(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Format a 9-digit Device ID as `123 456 789` for display.
pub fn format_device_id(id: &str) -> String {
    let digits = normalize_device_id(id);
    if digits.len() == 9 {
        format!("{} {} {}", &digits[0..3], &digits[3..6], &digits[6..9])
    } else {
        digits
    }
}

/// Deterministically derive a fixed 9-digit Device ID (`100000000..=999999999`) from a hardware UID.
pub fn derive_permanent_device_id(machine_uid: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"iremote-hw-device-id-v1|");
    hasher.update(machine_uid.trim().as_bytes());
    let digest = hasher.finalize();
    let val = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    let nine_digits = 100_000_000u32 + (val % 900_000_000u32);
    format!("{nine_digits:09}")
}

// ============================================================================
// Password Modes & Virtual Display Configuration
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PasswordMode {
    #[default]
    Both,
    TemporaryOnly,
    PermanentOnly,
}

impl PasswordMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            PasswordMode::Both => "both",
            PasswordMode::TemporaryOnly => "temporary_only",
            PasswordMode::PermanentOnly => "permanent_only",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "temporary_only" => PasswordMode::TemporaryOnly,
            "permanent_only" => PasswordMode::PermanentOnly,
            _ => PasswordMode::Both,
        }
    }
}

/// Virtual Display specification (default: 1920x1080, 60Hz, 8-bit; max: 4K, 240Hz, 10-bit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualDisplayConfig {
    pub enabled: bool,
    pub auto_activate_on_connect: bool,
    /// When enabled, always route/capture directly into the virtual display during active streams
    /// regardless of whether physical monitors are on (VDD stays detached while idle).
    #[serde(default)]
    pub always_use_virtual_display: bool,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    /// Color bit depth: 8 (SDR) or 10 (HDR/10-bit).
    pub bit_depth: u8,
    pub hdr_enabled: bool,
    pub blank_physical_displays: bool,
    /// When enabled, automatically gather open windows onto the streamed monitor on connect
    /// and restore them on disconnect (default: false to avoid disrupting user layout).
    #[serde(default)]
    pub auto_gather_windows: bool,
}

impl Default for VirtualDisplayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_activate_on_connect: true,
            always_use_virtual_display: false,
            width: 1920,
            height: 1080,
            refresh_rate: 60,
            bit_depth: 8,
            hdr_enabled: false,
            blank_physical_displays: false,
            auto_gather_windows: false,
        }
    }
}

impl VirtualDisplayConfig {
    pub fn validate(&self) -> Result<(), ProtoError> {
        if self.width < MIN_VDD_WIDTH || self.width > MAX_VDD_WIDTH {
            return Err(ProtoError::InvalidVirtualDisplay(
                "width must be between 800 and 3840",
            ));
        }
        if self.height < MIN_VDD_HEIGHT || self.height > MAX_VDD_HEIGHT {
            return Err(ProtoError::InvalidVirtualDisplay(
                "height must be between 600 and 2160",
            ));
        }
        if self.refresh_rate < MIN_VDD_REFRESH_HZ || self.refresh_rate > MAX_VDD_REFRESH_HZ {
            return Err(ProtoError::InvalidVirtualDisplay(
                "refresh_rate must be between 30 and 240 Hz",
            ));
        }
        if self.bit_depth != 8 && self.bit_depth != 10 {
            return Err(ProtoError::InvalidVirtualDisplay(
                "bit_depth must be 8 or 10",
            ));
        }
        Ok(())
    }
}

/// Client routing preference controlled by the UI toggle for Local Network / Mesh VPN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteTransport {
    LanDirect,
    MeshVpnDirect,
    IrohDirectP2p,
    IrohRelayOnly,
}

// ============================================================================
// Control Plane REST API DTOs (iremote-id <-> Host / Client)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub totp_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub access_token: String,
    pub expires_in_secs: u64,
    pub username: String,
    #[serde(default)]
    pub account_lan_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterHostRequest {
    /// Fixed hardware-derived 9-digit Device ID (if omitted, server allocates one).
    #[serde(default)]
    pub device_id: Option<String>,
    pub name: String,
    pub endpoint_id: String,
    pub endpoint_addr_json: String,
    /// Auto-detected NetBird or Tailscale IP (100.64.0.0/10).
    #[serde(default, alias = "mesh_ip")]
    pub netbird_ip: Option<String>,
    /// Auto-detected local RFC1918 LAN IP (192.168.x.x / 10.x.x.x).
    #[serde(default)]
    pub lan_ip: Option<String>,
    #[serde(default)]
    pub mesh_provider: Option<String>,
    #[serde(default)]
    pub gpu_name: Option<String>,
    #[serde(default)]
    pub os_name: Option<String>,
    /// Legacy / temporary session password field (backward-compatible with Milestone 1 CLI).
    #[serde(default)]
    pub session_password: Option<String>,
    /// Permanent user-defined password (ONLY updated when explicitly Some; never overwritten on restart).
    #[serde(default)]
    pub permanent_password: Option<String>,
    #[serde(default)]
    pub clear_permanent_password: bool,
    #[serde(default)]
    pub password_mode: PasswordMode,
    #[serde(default)]
    pub virtual_display: VirtualDisplayConfig,
    #[serde(default = "default_tcp_ports_vec")]
    pub tcp_ports: Vec<u16>,
    #[serde(default = "default_udp_ports_vec")]
    pub udp_ports: Vec<u16>,
    /// Persistent per-machine host secret enabling anonymous Host registration without user login.
    #[serde(default)]
    pub host_secret: Option<String>,
    /// When true (on Host logout), detach this device from its previous user account while keeping it online via ID+PW.
    #[serde(default)]
    pub detach_owner: bool,
}

fn default_tcp_ports_vec() -> Vec<u16> {
    DEFAULT_TCP_PORTS.to_vec()
}

fn default_udp_ports_vec() -> Vec<u16> {
    DEFAULT_UDP_PORTS.to_vec()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterHostResponse {
    pub device_id: String,
    /// Hex-encoded HMAC-SHA256 secret used by the Host to verify incoming Client SessionGrants locally.
    pub host_verify_secret_hex: String,
    pub relay_url: String,
    pub has_permanent_password: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateHostPasswordsRequest {
    pub device_id: String,
    pub password_mode: PasswordMode,
    #[serde(default)]
    pub temp_password: Option<String>,
    #[serde(default)]
    pub permanent_password: Option<String>,
    #[serde(default)]
    pub clear_permanent_password: bool,
    #[serde(default)]
    pub host_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatHostRequest {
    pub device_id: String,
    pub endpoint_addr_json: String,
    #[serde(default, alias = "mesh_ip")]
    pub netbird_ip: Option<String>,
    #[serde(default)]
    pub lan_ip: Option<String>,
    #[serde(default)]
    pub mesh_provider: Option<String>,
    #[serde(default)]
    pub virtual_display: Option<VirtualDisplayConfig>,
    #[serde(default)]
    pub host_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub device_id: String,
    pub name: String,
    pub online: bool,
    pub netbird_ip: Option<String>,
    #[serde(default)]
    pub lan_ip: Option<String>,
    #[serde(default)]
    pub mesh_provider: Option<String>,
    #[serde(default)]
    pub gpu_name: Option<String>,
    #[serde(default)]
    pub os_name: Option<String>,
    #[serde(default)]
    pub password_mode: PasswordMode,
    #[serde(default)]
    pub has_permanent_password: bool,
    #[serde(default)]
    pub virtual_display: VirtualDisplayConfig,
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectSessionRequest {
    pub device_id: String,
    #[serde(default)]
    pub session_password: String,
    pub client_endpoint_id: String,
    /// When true, allows 1-click quick connect if the authenticated JWT user owns this host.
    #[serde(default)]
    pub same_account_quick_connect: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectSessionResponse {
    pub device_id: String,
    pub host_name: String,
    pub netbird_ip: Option<String>,
    #[serde(default)]
    pub lan_ip: Option<String>,
    #[serde(default)]
    pub mesh_provider: Option<String>,
    pub host_endpoint_addr_json: String,
    pub session_grant: SignedSessionGrant,
    pub tcp_ports: Vec<u16>,
    pub udp_ports: Vec<u16>,
    pub relay_url: String,
    #[serde(default)]
    pub virtual_display: VirtualDisplayConfig,
    /// True when the session authenticated using the Host's manually-set permanent password.
    #[serde(default)]
    pub used_permanent_password: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryStatusRequest {
    pub device_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryDeviceStatus {
    pub device_id: String,
    pub name: String,
    pub online: bool,
    #[serde(default)]
    pub lan_ip: Option<String>,
    #[serde(default)]
    pub netbird_ip: Option<String>,
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteHistoryRequest {
    #[serde(default)]
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedSessionGrant {
    pub device_id: String,
    pub client_endpoint_id: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub signature_hex: String,
}

impl SignedSessionGrant {
    fn canonical_bytes(
        device_id: &str,
        client_endpoint_id: &str,
        issued_at: u64,
        expires_at: u64,
    ) -> Vec<u8> {
        format!("iremote-grant-v1|{device_id}|{client_endpoint_id}|{issued_at}|{expires_at}")
            .into_bytes()
    }

    pub fn sign(
        device_id: String,
        client_endpoint_id: String,
        ttl_secs: u64,
        secret_hex: &str,
    ) -> Result<Self, ProtoError> {
        let key = hex::decode(secret_hex).map_err(|_| ProtoError::InvalidSignature)?;
        let issued_at = now_unix_secs();
        let expires_at = issued_at.saturating_add(ttl_secs);
        let payload = Self::canonical_bytes(&device_id, &client_endpoint_id, issued_at, expires_at);

        let mut mac =
            HmacSha256::new_from_slice(&key).map_err(|_| ProtoError::InvalidSignature)?;
        mac.update(&payload);
        let signature_hex = hex::encode(mac.finalize().into_bytes());

        Ok(Self {
            device_id,
            client_endpoint_id,
            issued_at,
            expires_at,
            signature_hex,
        })
    }

    pub fn verify(
        &self,
        expected_device_id: &str,
        actual_client_endpoint_id: &str,
        secret_hex: &str,
    ) -> Result<(), ProtoError> {
        if self.device_id != expected_device_id {
            return Err(ProtoError::DeviceMismatch);
        }
        if self.client_endpoint_id != actual_client_endpoint_id {
            return Err(ProtoError::EndpointMismatch);
        }
        if now_unix_secs() > self.expires_at {
            return Err(ProtoError::GrantExpired);
        }

        let key = hex::decode(secret_hex).map_err(|_| ProtoError::InvalidSignature)?;
        let sig = hex::decode(&self.signature_hex).map_err(|_| ProtoError::InvalidSignature)?;
        let payload = Self::canonical_bytes(
            &self.device_id,
            &self.client_endpoint_id,
            self.issued_at,
            self.expires_at,
        );

        let mut mac =
            HmacSha256::new_from_slice(&key).map_err(|_| ProtoError::InvalidSignature)?;
        mac.update(&payload);
        mac.verify_slice(&sig)
            .map_err(|_| ProtoError::InvalidSignature)
    }
}

fn account_lan_canonical_bytes(device_id: &str, client_endpoint_id: &str, nonce: &str) -> Vec<u8> {
    format!("iremote-lan-auth-v1|{device_id}|{client_endpoint_id}|{nonce}").into_bytes()
}

/// Normalizes any host secret string into a valid 64-char hex HMAC key for `SignedSessionGrant`.
pub fn ensure_verify_secret_hex(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 32 {
        if let Ok(bytes) = hex::decode(trimmed) {
            if !bytes.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    hex::encode(Sha256::digest(trimmed.as_bytes()))
}

/// Sign a local LAN/Mesh account authentication challenge using the user's shared `account_lan_secret`.
pub fn compute_account_lan_hmac(
    secret_hex: &str,
    device_id: &str,
    client_endpoint_id: &str,
    nonce: &str,
) -> Result<String, ProtoError> {
    let key = hex::decode(secret_hex.trim()).map_err(|_| ProtoError::InvalidSignature)?;
    if key.is_empty() || nonce.trim().is_empty() {
        return Err(ProtoError::InvalidSignature);
    }
    let payload = account_lan_canonical_bytes(device_id, client_endpoint_id, nonce.trim());
    let mut mac = HmacSha256::new_from_slice(&key).map_err(|_| ProtoError::InvalidSignature)?;
    mac.update(&payload);
    Ok(hex::encode(mac.finalize().into_bytes()))
}

/// Verify a local LAN/Mesh account authentication response in constant time.
pub fn verify_account_lan_hmac(
    secret_hex: &str,
    device_id: &str,
    client_endpoint_id: &str,
    nonce: &str,
    provided_hex: &str,
) -> Result<(), ProtoError> {
    let key = hex::decode(secret_hex.trim()).map_err(|_| ProtoError::InvalidSignature)?;
    let sig = hex::decode(provided_hex.trim()).map_err(|_| ProtoError::InvalidSignature)?;
    if key.is_empty() || nonce.trim().is_empty() {
        return Err(ProtoError::InvalidSignature);
    }
    let payload = account_lan_canonical_bytes(device_id, client_endpoint_id, nonce.trim());
    let mut mac = HmacSha256::new_from_slice(&key).map_err(|_| ProtoError::InvalidSignature)?;
    mac.update(&payload);
    mac.verify_slice(&sig)
        .map_err(|_| ProtoError::InvalidSignature)
}

// ============================================================================
// Remote Host Admin RPC (Replaces Sunshine Web UI + Zero-PIN Auto-Pairing)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AdminRpcRequest {
    /// Zero-PIN Auto-Pairing: Host submits PIN directly to local Sunshine `POST /api/pin`.
    AutoPairPin {
        pin: String,
        client_name: String,
    },
    /// Lightweight 1 Hz Host telemetry probe returning live Host CPU% & RAM% (`HostMetricsPayload`).
    GetHostMetrics,
    /// On-demand window gathering: move visible top-level windows onto the primary streamed monitor.
    GatherWindows,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct HostMetricsPayload {
    pub cpu_percent: u8,
    pub ram_percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminRpcResponse {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub data: serde_json::Value,
}

// ============================================================================
// Bidirectional Clipboard Sync Frame (STREAM_TYPE_CLIPBOARD = 0x03)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardSyncMessage {
    pub seq: u64,
    pub text: String,
}

// ============================================================================
// Layer-4 TCP Stream Header & UDP RFC 9221 Datagram Framing / Fragmentation
// ============================================================================

pub fn encode_tcp_open_header(port: u16) -> [u8; 3] {
    let [hi, lo] = port.to_be_bytes();
    [STREAM_TYPE_TCP_FWD, hi, lo]
}

pub fn decode_tcp_open_header(buf: [u8; 3]) -> Result<u16, ProtoError> {
    if buf[0] != STREAM_TYPE_TCP_FWD {
        return Err(ProtoError::InvalidFrame("unexpected stream type tag"));
    }
    Ok(u16::from_be_bytes([buf[1], buf[2]]))
}

/// Encode a raw UDP packet destined for `port` into one or more QUIC datagram frames
/// respecting `max_datagram_size` (for high-MTU Sunshine video frames).
pub fn encode_udp_datagrams(
    port: u16,
    payload: &[u8],
    max_datagram_size: usize,
    next_seq: u16,
) -> Result<Vec<Bytes>, ProtoError> {
    if max_datagram_size <= DGRAM_FRAG_HEADER_LEN + 16 {
        return Err(ProtoError::MaxDatagramTooSmall(max_datagram_size));
    }

    if payload.len() + DGRAM_SINGLE_HEADER_LEN <= max_datagram_size {
        let mut buf = BytesMut::with_capacity(DGRAM_SINGLE_HEADER_LEN + payload.len());
        buf.put_u8(DGRAM_SINGLE);
        buf.put_u16(port);
        buf.put_slice(payload);
        return Ok(vec![buf.freeze()]);
    }

    let chunk_cap = max_datagram_size - DGRAM_FRAG_HEADER_LEN;
    let total_frags = payload.len().div_ceil(chunk_cap);
    if total_frags > 16 {
        return Err(ProtoError::InvalidFrame(
            "UDP payload exceeds maximum fragment count",
        ));
    }

    let mut out = Vec::with_capacity(total_frags);
    for (idx, chunk) in payload.chunks(chunk_cap).enumerate() {
        let mut buf = BytesMut::with_capacity(DGRAM_FRAG_HEADER_LEN + chunk.len());
        buf.put_u8(DGRAM_FRAGMENT);
        buf.put_u16(port);
        buf.put_u16(next_seq);
        buf.put_u8(idx as u8);
        buf.put_u8(total_frags as u8);
        buf.put_slice(chunk);
        out.push(buf.freeze());
    }
    Ok(out)
}

#[derive(Debug)]
struct PendingFrag {
    created_at: Instant,
    total: usize,
    received: usize,
    parts: Vec<Option<Bytes>>,
}

/// Lightweight bounded reassembler for fragmented UDP datagrams over QUIC.
pub struct UdpReassembler {
    max_entries: usize,
    order: VecDeque<(u16, u16)>,
    pending: HashMap<(u16, u16), PendingFrag>,
}

impl UdpReassembler {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(16),
            order: VecDeque::new(),
            pending: HashMap::new(),
        }
    }

    pub fn feed(&mut self, frame: Bytes) -> Result<Option<(u16, Bytes)>, ProtoError> {
        if frame.len() < DGRAM_SINGLE_HEADER_LEN {
            return Err(ProtoError::InvalidFrame("datagram shorter than 3 bytes"));
        }

        let flag = frame[0];
        let port = u16::from_be_bytes([frame[1], frame[2]]);

        match flag {
            DGRAM_SINGLE => Ok(Some((port, frame.slice(DGRAM_SINGLE_HEADER_LEN..)))),
            DGRAM_FRAGMENT => {
                if frame.len() < DGRAM_FRAG_HEADER_LEN {
                    return Err(ProtoError::InvalidFrame("fragment header truncated"));
                }
                let seq = u16::from_be_bytes([frame[3], frame[4]]);
                let idx = frame[5] as usize;
                let total = frame[6] as usize;
                if total == 0 || total > 16 || idx >= total {
                    return Err(ProtoError::InvalidFrame("invalid fragment bounds"));
                }
                let chunk = frame.slice(DGRAM_FRAG_HEADER_LEN..);
                let key = (port, seq);

                if !self.pending.contains_key(&key) {
                    while self.pending.len() >= self.max_entries {
                        if let Some(old_key) = self.order.pop_front() {
                            self.pending.remove(&old_key);
                        } else {
                            break;
                        }
                    }
                    // Also prune stale order entries so VecDeque never grows unbounded.
                    while self.order.len() > self.max_entries.saturating_mul(2) {
                        if let Some(old_key) = self.order.pop_front() {
                            if !self.pending.contains_key(&old_key) {
                                continue;
                            }
                            self.pending.remove(&old_key);
                        }
                    }
                }

                let entry = self.pending.entry(key).or_insert_with(|| {
                    self.order.push_back(key);
                    PendingFrag {
                        created_at: Instant::now(),
                        total,
                        received: 0,
                        parts: vec![None; total],
                    }
                });

                if entry.total != total || entry.created_at.elapsed().as_millis() > 250 {
                    entry.created_at = Instant::now();
                    entry.total = total;
                    entry.received = 0;
                    entry.parts = vec![None; total];
                }

                if entry.parts[idx].is_none() {
                    entry.parts[idx] = Some(chunk);
                    entry.received += 1;
                }

                if entry.received == entry.total {
                    let completed = self.pending.remove(&key).expect("present");
                    if let Some(pos) = self.order.iter().position(|k| *k == key) {
                        self.order.remove(pos);
                    }
                    let total_len: usize = completed
                        .parts
                        .iter()
                        .map(|p| p.as_ref().map_or(0, Bytes::len))
                        .sum();
                    let mut assembled = BytesMut::with_capacity(total_len);
                    for part in completed.parts.into_iter().flatten() {
                        assembled.put_slice(&part);
                    }
                    Ok(Some((port, assembled.freeze())))
                } else {
                    Ok(None)
                }
            }
            _ => Err(ProtoError::InvalidFrame("unknown datagram flag")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permanent_device_id_is_deterministic_9_digits() {
        let a = derive_permanent_device_id("6f9619ff-8b86-d011-b42d-00cf4fc964ff");
        let b = derive_permanent_device_id("6f9619ff-8b86-d011-b42d-00cf4fc964ff");
        let c = derive_permanent_device_id("different-machine-guid");
        assert_eq!(a, b);
        assert_eq!(a.len(), 9);
        assert!(a.chars().all(|ch| ch.is_ascii_digit()));
        assert_ne!(a, c);
    }

    #[test]
    fn virtual_display_defaults_and_bounds() {
        let def = VirtualDisplayConfig::default();
        assert_eq!((def.width, def.height, def.refresh_rate, def.bit_depth), (1920, 1080, 60, 8));
        def.validate().unwrap();

        let max_cfg = VirtualDisplayConfig {
            width: 3840,
            height: 2160,
            refresh_rate: 240,
            bit_depth: 10,
            hdr_enabled: true,
            ..def
        };
        max_cfg.validate().unwrap();

        let bad_hz = VirtualDisplayConfig {
            refresh_rate: 360,
            ..max_cfg.clone()
        };
        assert!(bad_hz.validate().is_err());

        let bad_bits = VirtualDisplayConfig {
            bit_depth: 12,
            ..max_cfg
        };
        assert!(bad_bits.validate().is_err());
    }

    #[test]
    fn grant_sign_and_verify_roundtrip() {
        let secret = hex::encode([0x42u8; 32]);
        let grant = SignedSessionGrant::sign(
            "123456789".to_string(),
            "endpoint-abc".to_string(),
            60,
            &secret,
        )
        .unwrap();

        grant.verify("123456789", "endpoint-abc", &secret).unwrap();
        assert!(grant.verify("999999999", "endpoint-abc", &secret).is_err());
        assert!(grant.verify("123456789", "endpoint-xyz", &secret).is_err());
    }

    #[test]
    fn udp_single_and_fragment_roundtrip() {
        let mut reassembler = UdpReassembler::new(32);

        let small = vec![0xABu8; 500];
        let frames = encode_udp_datagrams(47998, &small, 1200, 1).unwrap();
        assert_eq!(frames.len(), 1);
        let (port, out) = reassembler.feed(frames[0].clone()).unwrap().unwrap();
        assert_eq!(port, 47998);
        assert_eq!(&out[..], &small[..]);

        let big: Vec<u8> = (0..1450).map(|i| (i % 251) as u8).collect();
        let frames = encode_udp_datagrams(47998, &big, 1150, 7).unwrap();
        assert_eq!(frames.len(), 2);
        assert!(reassembler.feed(frames[1].clone()).unwrap().is_none());
        let (port, out) = reassembler.feed(frames[0].clone()).unwrap().unwrap();
        assert_eq!(port, 47998);
        assert_eq!(&out[..], &big[..]);
    }

    #[test]
    fn device_id_normalization_and_formatting() {
        assert_eq!(normalize_device_id("123-456 789"), "123456789");
        assert_eq!(format_device_id("123456789"), "123 456 789");
    }

    #[test]
    fn account_lan_hmac_sign_and_verify() {
        let secret = hex::encode([0x7Au8; 32]);
        let wrong_secret = hex::encode([0x11u8; 32]);
        let sig = compute_account_lan_hmac(&secret, "111222333", "ep-client-1", "nonce-abc").unwrap();

        verify_account_lan_hmac(&secret, "111222333", "ep-client-1", "nonce-abc", &sig).unwrap();
        assert!(verify_account_lan_hmac(&wrong_secret, "111222333", "ep-client-1", "nonce-abc", &sig).is_err());
        assert!(verify_account_lan_hmac(&secret, "444555666", "ep-client-1", "nonce-abc", &sig).is_err());
        assert!(verify_account_lan_hmac(&secret, "111222333", "ep-client-1", "nonce-other", &sig).is_err());
        assert!(verify_account_lan_hmac(&secret, "111222333", "ep-client-2", "nonce-abc", &sig).is_err());
    }
}

/// Format an API HTTP error response into a clean, localized VI/EN user-facing message.
/// Never exposes raw `{...}` JSON payloads or raw HTTP status lines.
pub fn format_api_error(status_code: u16, body: &str, is_en: bool) -> String {
    let raw_msg = serde_json::from_str::<serde_json::Value>(body.trim())
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()))
        .unwrap_or_else(|| body.trim().to_string());
    let lower = raw_msg.to_ascii_lowercase();

    if lower.contains("invalid session password")
        || lower.contains("wrong session password")
        || lower.contains("incorrect session password")
        || lower.contains("incorrect connection password")
        || lower.contains("sai mật khẩu")
    {
        if is_en {
            "Incorrect connection password."
        } else {
            "Sai mật khẩu kết nối."
        }
    } else if lower.contains("account_lan_auth_failed")
        || lower.contains("account_lan_auth_unsupported")
    {
        if is_en {
            "Account authorization rejected by host. Please enter the session password."
        } else {
            "Máy đích không còn thuộc phiên tài khoản này. Vui lòng nhập mật khẩu kết nối."
        }
    } else if lower.contains("device not found") || lower.contains("not found") {
        if is_en {
            "Device not found for this ID."
        } else {
            "Không tìm thấy thiết bị với ID này."
        }
    } else if lower.contains("offline") || lower.contains("not connected") {
        if is_en {
            "Host device is currently offline."
        } else {
            "Máy Host hiện đang ngoại tuyến."
        }
    } else if lower.contains("invalid credentials")
        || lower.contains("invalid username")
        || lower.contains("invalid password")
    {
        if is_en {
            "Invalid username or password."
        } else {
            "Sai tên đăng nhập hoặc mật khẩu."
        }
    } else if lower.contains("totp_code required") || lower.contains("totp required") {
        if is_en {
            "2FA verification code is required."
        } else {
            "Tài khoản này yêu cầu mã xác thực 2FA."
        }
    } else if lower.contains("totp") || lower.contains("2fa") {
        if is_en {
            "Invalid 2FA verification code."
        } else {
            "Mã xác thực 2FA không chính xác."
        }
    } else if lower.contains("too many") || status_code == 429 {
        if is_en {
            "Too many attempts. Please wait 60 seconds and try again."
        } else {
            "Quá nhiều lần thử. Vui lòng đợi 60 giây rồi thử lại."
        }
    } else if lower.contains("requested device_id belongs to another user or anonymous host") {
        if is_en {
            "This device ID is bound to another account or session."
        } else {
            "ID thiết bị này đang gắn với tài khoản hoặc phiên khác."
        }
    } else if lower.contains("unauthorized anonymous host secret") {
        if is_en {
            "This device is linked to an account. Please sign in to continue."
        } else {
            "Thiết bị đã gắn tài khoản. Vui lòng đăng nhập để tiếp tục."
        }
    } else if lower.contains("device_id must be exactly 9 digits") {
        if is_en {
            "Device ID must be exactly 9 digits."
        } else {
            "ID thiết bị phải gồm đúng 9 chữ số."
        }
    } else if lower.contains("token")
        || lower.contains("expired")
        || lower.contains("unauthorized")
        || status_code == 401
    {
        if is_en {
            "Session expired. Please sign in again."
        } else {
            "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại."
        }
    } else if status_code == 403 {
        if is_en {
            "Permission denied."
        } else {
            "Bạn không có quyền thực hiện thao tác này."
        }
    } else if status_code >= 500
        || lower.contains("db error")
        || lower.contains("worker error")
        || lower.contains("hash failed")
        || lower.contains("sign")
    {
        if is_en {
            "Server is temporarily unavailable. Please try again later."
        } else {
            "Máy chủ đang gặp sự cố tạm thời. Vui lòng thử lại sau."
        }
    } else if is_en {
        "Request failed. Please try again."
    } else {
        "Yêu cầu thất bại. Vui lòng thử lại."
    }
    .to_string()
}

/// Format a transport/reqwest network error string into a clean, localized VI/EN user-facing message.
pub fn format_network_error(raw: &str, is_en: bool) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") {
        if is_en {
            "Connection to server timed out. Please check your network."
        } else {
            "Kết nối tới máy chủ quá thời gian chờ. Vui lòng kiểm tra mạng."
        }
    } else if lower.contains("dns")
        || lower.contains("resolve")
        || lower.contains("no such host")
        || lower.contains("lookup")
    {
        if is_en {
            "Unable to reach server. Please check your internet connection."
        } else {
            "Không thể kết nối tới máy chủ. Vui lòng kiểm tra kết nối Internet."
        }
    } else if lower.contains("refused")
        || lower.contains("reset")
        || lower.contains("connect")
        || lower.contains("broken pipe")
    {
        if is_en {
            "Unable to connect to server. Please try again later."
        } else {
            "Không thể kết nối tới máy chủ. Vui lòng thử lại sau."
        }
    } else if is_en {
        "Network error. Please check your connection and try again."
    } else {
        "Lỗi kết nối mạng. Vui lòng kiểm tra Internet và thử lại."
    }
    .to_string()
}

#[cfg(test)]
mod error_format_tests {
    use super::*;

    #[test]
    fn api_error_formatting_vi_and_en() {
        let cred_body = r#"{"error":"invalid credentials"}"#;
        assert_eq!(format_api_error(401, cred_body, false), "Sai tên đăng nhập hoặc mật khẩu.");
        assert_eq!(format_api_error(401, cred_body, true), "Invalid username or password.");

        let pw_body = r#"{"error":"invalid session password"}"#;
        assert_eq!(format_api_error(401, pw_body, false), "Sai mật khẩu kết nối.");
        assert_eq!(format_api_error(401, pw_body, true), "Incorrect connection password.");

        let not_found_body = r#"{"error":"device not found"}"#;
        assert_eq!(format_api_error(404, not_found_body, false), "Không tìm thấy thiết bị với ID này.");
        assert_eq!(format_api_error(404, not_found_body, true), "Device not found for this ID.");

        let rate_body = r#"{"error":"too many attempts, retry in 60s"}"#;
        assert_eq!(
            format_api_error(429, rate_body, false),
            "Quá nhiều lần thử. Vui lòng đợi 60 giây rồi thử lại."
        );
        assert_eq!(
            format_api_error(429, rate_body, true),
            "Too many attempts. Please wait 60 seconds and try again."
        );

        assert_eq!(
            format_api_error(401, r#"{"error":"totp_code required"}"#, false),
            "Tài khoản này yêu cầu mã xác thực 2FA."
        );
        assert_eq!(
            format_api_error(401, r#"{"error":"invalid totp code"}"#, true),
            "Invalid 2FA verification code."
        );

        let ownership_body = r#"{"error":"requested device_id belongs to another user or anonymous host"}"#;
        assert_eq!(
            format_api_error(400, ownership_body, false),
            "ID thiết bị này đang gắn với tài khoản hoặc phiên khác."
        );
        assert_eq!(
            format_api_error(400, ownership_body, true),
            "This device ID is bound to another account or session."
        );

        let srv_body = r#"{"error":"db error"}"#;
        assert_eq!(
            format_api_error(500, srv_body, false),
            "Máy chủ đang gặp sự cố tạm thời. Vui lòng thử lại sau."
        );
        assert_eq!(
            format_api_error(500, srv_body, true),
            "Server is temporarily unavailable. Please try again later."
        );

        let unknown_json = r#"{"error":"some unexpected internal json code 999"}"#;
        let vi_out = format_api_error(400, unknown_json, false);
        let en_out = format_api_error(400, unknown_json, true);
        assert!(!vi_out.contains('{') && !vi_out.contains("HTTP"));
        assert!(!en_out.contains('{') && !en_out.contains("HTTP"));
    }

    #[test]
    fn network_error_formatting_vi_and_en() {
        assert_eq!(
            format_network_error("error sending request: operation timed out", false),
            "Kết nối tới máy chủ quá thời gian chờ. Vui lòng kiểm tra mạng."
        );
        assert_eq!(
            format_network_error("dns error: failed to lookup address information", true),
            "Unable to reach server. Please check your internet connection."
        );
    }

    #[test]
    fn ensure_verify_secret_hex_handles_non_hex_secrets() {
        let raw_non_hex = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcdefghijkl";
        let normalized = ensure_verify_secret_hex(raw_non_hex);
        assert_eq!(normalized.len(), 64);
        assert!(hex::decode(&normalized).is_ok());

        let grant = SignedSessionGrant::sign(
            "111222333".to_string(),
            "endpoint-123".to_string(),
            60,
            &normalized,
        )
        .expect("sign should succeed after normalizing non-hex host secret");
        grant
            .verify("111222333", "endpoint-123", &normalized)
            .expect("verify should succeed");

        let valid_hex = "0123456789abcdef0123456789abcdef";
        assert_eq!(ensure_verify_secret_hex(valid_hex), valid_hex);
    }

    #[test]
    fn heartbeat_stream_tag_is_unique_and_distinct() {
        let tags = [
            STREAM_TYPE_AUTH,
            STREAM_TYPE_TCP_FWD,
            STREAM_TYPE_ADMIN_RPC,
            STREAM_TYPE_CLIPBOARD,
            STREAM_TYPE_FILE_TRANSFER,
            STREAM_TYPE_CURSOR,
            STREAM_TYPE_HEARTBEAT,
        ];
        assert_eq!(STREAM_TYPE_HEARTBEAT, 0x06);
        assert_ne!(HEARTBEAT_PING_BYTE, HEARTBEAT_PONG_BYTE);
        let uniq: std::collections::HashSet<u8> = tags.into_iter().collect();
        assert_eq!(uniq.len(), tags.len());
    }
}
