//! Lightweight Android iroh 1.5 QUIC client tunnel, Zero-PIN sidecar, & bidirectional clipboard channel.

use anyhow::{bail, Context, Result};
use iremote_proto::{
    encode_tcp_open_header, encode_udp_datagrams, AdminRpcRequest, AdminRpcResponse,
    ClipboardSyncMessage, SignedSessionGrant, UdpReassembler, ALPN_SUNSHINE_MUX,
    HEARTBEAT_PING_BYTE, HEARTBEAT_PONG_BYTE, STREAM_TYPE_ADMIN_RPC, STREAM_TYPE_AUTH,
    STREAM_TYPE_CLIPBOARD, STREAM_TYPE_HEARTBEAT,
};
use iroh::endpoint::{presets, Connection, QuicTransportConfig, VarInt};
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, SecretKey};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch, RwLock};

const MAX_RPC_FRAME_BYTES: usize = 512 * 1024;
const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;
const DEFAULT_FALLBACK_DGRAM_MTU: usize = 1150;
const QUIC_DGRAM_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const QUIC_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(2);
const QUIC_MAX_IDLE_TIMEOUT_MS: u32 = 25_000;
const HEARTBEAT_PING_INTERVAL: Duration = Duration::from_secs(3);
const HEARTBEAT_LIVENESS_TIMEOUT: Duration = Duration::from_secs(20);

pub type ClipboardRxCallback = Arc<dyn Fn(String) + Send + Sync>;

fn hash_clip_text(s: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    h.finalize().into()
}

fn is_transient_udp_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
    )
}

pub fn load_or_create_secret_key(path: &Path) -> Result<SecretKey> {
    if path.exists() {
        let raw = std::fs::read_to_string(path)?;
        let decoded = hex::decode(raw.trim())?;
        let arr: [u8; 32] = decoded
            .try_into()
            .map_err(|_| anyhow::anyhow!("secret key must be 32 bytes"))?;
        return Ok(SecretKey::from_bytes(&arr));
    }
    let bytes: [u8; 32] = rand::random();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, hex::encode(bytes))?;
    Ok(SecretKey::from_bytes(&bytes))
}

pub async fn probe_direct_sunshine_ms(ip: &str, port: u16, timeout_ms: u64) -> Option<u64> {
    let trimmed = ip.trim();
    if trimmed.is_empty() {
        return None;
    }
    let target = if trimmed.starts_with('[') || trimmed.parse::<std::net::Ipv6Addr>().is_err() {
        format!("{trimmed}:{port}")
    } else {
        format!("[{trimmed}]:{port}")
    };
    let start = Instant::now();
    match tokio::time::timeout(Duration::from_millis(timeout_ms), TcpStream::connect(&target)).await
    {
        Ok(Ok(_)) => Some(start.elapsed().as_millis() as u64),
        _ => None,
    }
}

pub async fn bind_endpoint(
    secret_key: SecretKey,
    relay_url: &str,
    relay_only: bool,
) -> Result<Endpoint> {
    let trimmed_relay = relay_url.trim();
    let standalone_local = trimmed_relay.is_empty();

    let transport_cfg = QuicTransportConfig::builder()
        .keep_alive_interval(QUIC_KEEP_ALIVE_INTERVAL)
        .max_idle_timeout(Some(VarInt::from_u32(QUIC_MAX_IDLE_TIMEOUT_MS).into()))
        .default_path_keep_alive_interval(QUIC_KEEP_ALIVE_INTERVAL)
        .default_path_max_idle_timeout(Duration::from_millis(QUIC_MAX_IDLE_TIMEOUT_MS as u64))
        .datagram_receive_buffer_size(Some(QUIC_DGRAM_BUFFER_BYTES))
        .datagram_send_buffer_size(QUIC_DGRAM_BUFFER_BYTES)
        .stream_receive_window(VarInt::from_u32(16 * 1024 * 1024))
        .receive_window(VarInt::from_u32(32 * 1024 * 1024))
        .send_window(16 * 1024 * 1024)
        .build();

    let mut builder = Endpoint::builder(presets::N0)
        .secret_key(secret_key)
        .transport_config(transport_cfg);

    if standalone_local {
        builder = builder.relay_mode(RelayMode::Disabled);
    } else {
        let parsed_url: RelayUrl = trimmed_relay
            .parse()
            .with_context(|| format!("invalid relay url: {trimmed_relay}"))?;
        builder = builder.relay_mode(RelayMode::Custom(RelayMap::from_iter([parsed_url])));
        if relay_only {
            builder = builder.clear_ip_transports();
        }
    }

    let endpoint = builder.bind().await.context("failed binding iroh endpoint")?;
    if !standalone_local {
        let _ = tokio::time::timeout(Duration::from_secs(8), endpoint.online()).await;
    }
    Ok(endpoint)
}

pub fn find_free_local_port_offset(tcp_ports: &[u16], udp_ports: &[u16]) -> u16 {
    let candidates = [0u16, 10_000, 11_000, 12_000, 13_000];
    for offset in candidates {
        let mut ok = true;
        for &p in tcp_ports {
            let Some(lp) = p.checked_add(offset) else {
                ok = false;
                break;
            };
            if std::net::TcpListener::bind(("127.0.0.1", lp)).is_err() {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        for &p in udp_ports {
            let Some(lp) = p.checked_add(offset) else {
                ok = false;
                break;
            };
            if std::net::UdpSocket::bind(("127.0.0.1", lp)).is_err() {
                ok = false;
                break;
            }
        }
        if ok {
            return offset;
        }
    }
    0
}

pub struct ActiveClientTunnel {
    conn: Connection,
    endpoint: Endpoint,
    shutdown_tx: watch::Sender<bool>,
    clipboard_tx: Option<mpsc::UnboundedSender<String>>,
}

impl ActiveClientTunnel {
    pub fn send_clipboard_text(&self, text: String) {
        if let Some(ref tx) = self.clipboard_tx {
            let _ = tx.send(text);
        }
    }
    pub async fn call_admin_rpc(&self, req: AdminRpcRequest) -> Result<AdminRpcResponse> {
        let (mut send, mut recv) = self
            .conn
            .open_bi()
            .await
            .context("failed opening admin rpc stream")?;
        let payload = serde_json::to_vec(&req)?;
        send.write_all(&[STREAM_TYPE_ADMIN_RPC]).await?;
        send.write_all(&(payload.len() as u32).to_be_bytes())
            .await?;
        send.write_all(&payload).await?;
        send.finish()?;

        let mut len_buf = [0u8; 4];
        recv.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > MAX_RPC_FRAME_BYTES {
            bail!("invalid admin rpc response length: {len}");
        }
        let mut resp_buf = vec![0u8; len];
        recv.read_exact(&mut resp_buf).await?;
        Ok(serde_json::from_slice(&resp_buf)?)
    }

    pub async fn fetch_host_metrics(&self) -> Option<iremote_proto::HostMetricsPayload> {
        let resp = tokio::time::timeout(
            Duration::from_millis(800),
            self.call_admin_rpc(AdminRpcRequest::GetHostMetrics),
        )
        .await
        .ok()?
        .ok()?;
        if !resp.ok {
            return None;
        }
        serde_json::from_value(resp.data).ok()
    }

    pub async fn disconnect(&self) {
        let _ = self.shutdown_tx.send(true);
        self.conn.close(0u32.into(), b"client disconnect");
        self.endpoint.close().await;
    }

    pub fn is_direct_ip_path(&self) -> bool {
        self.conn
            .paths()
            .iter()
            .any(|p| p.is_selected() && p.is_ip())
    }
}

async fn authenticate_quic_connection(
    endpoint: &Endpoint,
    host_addr: EndpointAddr,
    relay_url: &str,
    relay_only: bool,
    grant: &SignedSessionGrant,
) -> Result<Connection> {
    let dial_addr = if relay_only && !relay_url.trim().is_empty() {
        let parsed_relay: RelayUrl = relay_url.parse()?;
        EndpointAddr::new(host_addr.id).with_relay_url(parsed_relay)
    } else {
        host_addr
    };

    let conn = tokio::time::timeout(
        Duration::from_secs(10),
        endpoint.connect(dial_addr, ALPN_SUNSHINE_MUX),
    )
    .await
    .context("Hết thời gian kết nối QUIC tới máy Host")?
    .context("Không thể thiết lập đường truyền QUIC tới máy Host")?;

    let auth_res: Result<()> = tokio::time::timeout(Duration::from_secs(10), async {
        let (mut auth_send, mut auth_recv) = conn.open_bi().await?;
        let grant_json = serde_json::to_vec(grant)?;
        auth_send.write_all(&[STREAM_TYPE_AUTH]).await?;
        auth_send
            .write_all(&(grant_json.len() as u32).to_be_bytes())
            .await?;
        auth_send.write_all(&grant_json).await?;
        auth_send.finish()?;

        let mut reply = [0u8; 1];
        auth_recv.read_exact(&mut reply).await?;
        if reply[0] != 0x01 {
            bail!("Máy Host từ chối phiên kết nối");
        }
        Ok(())
    })
    .await
    .context("Hết thời gian xác thực phiên QUIC")
    .and_then(|r| r);

    if let Err(err) = auth_res {
        conn.close(0u32.into(), b"auth failed");
        return Err(err);
    }
    Ok(conn)
}

fn spawn_clipboard_channel(
    conn: Connection,
    mut shutdown_rx: watch::Receiver<bool>,
    on_remote_text: Option<ClipboardRxCallback>,
) -> mpsc::UnboundedSender<String> {
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let Ok((mut send, mut recv)) = conn.open_bi().await else {
            return;
        };
        if send.write_all(&[STREAM_TYPE_CLIPBOARD]).await.is_err() {
            return;
        }
        let last_hash: Arc<StdMutex<Option<[u8; 32]>>> = Arc::new(StdMutex::new(None));
        let rx_hash = Arc::clone(&last_hash);
        let rx_task = tokio::spawn(async move {
            loop {
                let mut len_buf = [0u8; 4];
                if recv.read_exact(&mut len_buf).await.is_err() {
                    break;
                }
                let len = u32::from_be_bytes(len_buf) as usize;
                if len == 0 || len > MAX_CLIPBOARD_BYTES {
                    break;
                }
                let mut body = vec![0u8; len];
                if recv.read_exact(&mut body).await.is_err() {
                    break;
                }
                let Ok(msg) = serde_json::from_slice::<ClipboardSyncMessage>(&body) else {
                    continue;
                };
                if msg.text.is_empty() || msg.text.len() > MAX_CLIPBOARD_BYTES {
                    continue;
                }
                let digest = hash_clip_text(&msg.text);
                let changed = {
                    let mut g = rx_hash.lock().unwrap_or_else(|e| e.into_inner());
                    if *g == Some(digest) {
                        false
                    } else {
                        *g = Some(digest);
                        true
                    }
                };
                if changed {
                    if let Some(ref cb) = on_remote_text {
                        cb(msg.text);
                    }
                }
            }
        });

        let mut seq: u64 = 1;
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = conn.closed() => break,
                res = outbound_rx.recv() => {
                    let Some(text) = res else { break; };
                    if text.is_empty() || text.len() > MAX_CLIPBOARD_BYTES {
                        continue;
                    }
                    let digest = hash_clip_text(&text);
                    let changed = {
                        let mut g = last_hash.lock().unwrap_or_else(|e| e.into_inner());
                        if *g == Some(digest) {
                            false
                        } else {
                            *g = Some(digest);
                            true
                        }
                    };
                    if !changed {
                        continue;
                    }
                    let msg = ClipboardSyncMessage { seq, text };
                    seq = seq.saturating_add(1);
                    let Ok(bytes) = serde_json::to_vec(&msg) else {
                        continue;
                    };
                    if bytes.len() > MAX_CLIPBOARD_BYTES {
                        continue;
                    }
                    if send.write_all(&(bytes.len() as u32).to_be_bytes()).await.is_err() {
                        break;
                    }
                    if send.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
            }
        }
        rx_task.abort();
        let _ = send.finish();
    });
    outbound_tx
}

fn spawn_heartbeat_channel(
    conn: Connection,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Ok((mut send, mut recv)) = conn.open_bi().await else {
            return;
        };
        if send.write_all(&[STREAM_TYPE_HEARTBEAT]).await.is_err() {
            return;
        }
        let mut received_any_pong = false;
        let mut pong = [0u8; 1];
        loop {
            if *shutdown_rx.borrow() || conn.close_reason().is_some() {
                break;
            }
            if send.write_all(&[HEARTBEAT_PING_BYTE]).await.is_err() {
                if received_any_pong && conn.close_reason().is_none() {
                    conn.close(1u32.into(), b"heartbeat write failed");
                }
                break;
            }
            let read_res = tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = tokio::time::timeout(HEARTBEAT_LIVENESS_TIMEOUT, recv.read_exact(&mut pong)) => res,
            };
            match read_res {
                Ok(Ok(())) if pong[0] == HEARTBEAT_PONG_BYTE => {
                    received_any_pong = true;
                }
                Ok(Ok(_)) => {
                    received_any_pong = true;
                }
                Ok(Err(_)) => {
                    // Legacy host (<=v0.0.8) drops unknown tag 0x06 without closing QUIC -> keep conn alive.
                    if received_any_pong && conn.close_reason().is_none() {
                        conn.close(1u32.into(), b"heartbeat stream closed");
                    }
                    break;
                }
                Err(_) => {
                    conn.close(1u32.into(), b"heartbeat timeout");
                    break;
                }
            }
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = conn.closed() => break,
                _ = tokio::time::sleep(HEARTBEAT_PING_INTERVAL) => {}
            }
        }
        let _ = send.finish();
    })
}

pub async fn start_sidecar_channel(
    endpoint: Endpoint,
    host_addr: EndpointAddr,
    relay_url: &str,
    relay_only: bool,
    grant: &SignedSessionGrant,
    enable_clipboard_sync: bool,
    on_remote_clipboard: Option<ClipboardRxCallback>,
) -> Result<ActiveClientTunnel> {
    let conn = match authenticate_quic_connection(&endpoint, host_addr, relay_url, relay_only, grant)
        .await
    {
        Ok(c) => c,
        Err(err) => {
            endpoint.close().await;
            return Err(err);
        }
    };
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let _hb_task = spawn_heartbeat_channel(conn.clone(), shutdown_rx.clone());
    let clipboard_tx = if enable_clipboard_sync {
        Some(spawn_clipboard_channel(
            conn.clone(),
            shutdown_rx,
            on_remote_clipboard,
        ))
    } else {
        None
    };
    Ok(ActiveClientTunnel {
        conn,
        endpoint,
        shutdown_tx,
        clipboard_tx,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn start_full_tunnel(
    endpoint: Endpoint,
    host_addr: EndpointAddr,
    relay_url: &str,
    relay_only: bool,
    grant: &SignedSessionGrant,
    tcp_ports: &[u16],
    udp_ports: &[u16],
    local_port_offset: u16,
    enable_clipboard_sync: bool,
    on_remote_clipboard: Option<ClipboardRxCallback>,
) -> Result<ActiveClientTunnel> {
    let conn =
        match authenticate_quic_connection(&endpoint, host_addr, relay_url, relay_only, grant).await
        {
            Ok(c) => c,
            Err(err) => {
                endpoint.close().await;
                return Err(err);
            }
        };

    // Bind ALL local TCP & UDP sockets BEFORE spawning any tasks so partial bind failure
    // never leaks detached listeners or QUIC endpoints.
    let mut bound_tcp: Vec<(u16, TcpListener)> = Vec::with_capacity(tcp_ports.len());
    for &port in tcp_ports {
        let Some(local_port) = port.checked_add(local_port_offset) else {
            conn.close(0u32.into(), b"port overflow");
            endpoint.close().await;
            bail!("TCP port {port} + offset {local_port_offset} overflows u16");
        };
        match TcpListener::bind(("127.0.0.1", local_port)).await {
            Ok(listener) => bound_tcp.push((port, listener)),
            Err(err) => {
                conn.close(0u32.into(), b"tcp bind failed");
                endpoint.close().await;
                return Err(err).with_context(|| format!("failed binding local TCP 127.0.0.1:{local_port}"));
            }
        }
    }

    type UdpForwardSlot = (Arc<UdpSocket>, Arc<RwLock<Option<SocketAddr>>>);
    let mut bound_udp: Vec<(u16, Arc<UdpSocket>, Arc<RwLock<Option<SocketAddr>>>)> =
        Vec::with_capacity(udp_ports.len());
    let mut udp_map: HashMap<u16, UdpForwardSlot> = HashMap::new();
    for &port in udp_ports {
        let Some(local_port) = port.checked_add(local_port_offset) else {
            conn.close(0u32.into(), b"port overflow");
            endpoint.close().await;
            bail!("UDP port {port} + offset {local_port_offset} overflows u16");
        };
        match UdpSocket::bind(("127.0.0.1", local_port)).await {
            Ok(sock) => {
                let sock = Arc::new(sock);
                let last_peer: Arc<RwLock<Option<SocketAddr>>> = Arc::new(RwLock::new(None));
                udp_map.insert(port, (sock.clone(), last_peer.clone()));
                bound_udp.push((port, sock, last_peer));
            }
            Err(err) => {
                conn.close(0u32.into(), b"udp bind failed");
                endpoint.close().await;
                return Err(err).with_context(|| format!("failed binding local UDP 127.0.0.1:{local_port}"));
            }
        }
    }

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let clipboard_tx = if enable_clipboard_sync {
        Some(spawn_clipboard_channel(
            conn.clone(),
            shutdown_rx.clone(),
            on_remote_clipboard,
        ))
    } else {
        None
    };
    let mut tasks = Vec::new();
    tasks.push(spawn_heartbeat_channel(conn.clone(), shutdown_rx.clone()));

    for (port, listener) in bound_tcp {
        let conn_clone = conn.clone();
        tasks.push(tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let _ = tcp.set_nodelay(true);
                let c = conn_clone.clone();
                tokio::spawn(async move {
                    let Ok((mut send, mut recv)) = c.open_bi().await else {
                        return;
                    };
                    if send.write_all(&encode_tcp_open_header(port)).await.is_err() {
                        return;
                    }
                    let (mut tcp_r, mut tcp_w) = tcp.into_split();
                    let c2s = async {
                        let res = tokio::io::copy(&mut tcp_r, &mut send).await;
                        let _ = send.finish();
                        res
                    };
                    let s2c = async {
                        let res = tokio::io::copy(&mut recv, &mut tcp_w).await;
                        let _ = tcp_w.shutdown().await;
                        res
                    };
                    tokio::select! {
                        _ = c.closed() => {}
                        _ = async { let _ = tokio::join!(c2s, s2c); } => {}
                    }
                });
            }
        }));
    }

    let seq_counter = Arc::new(AtomicU16::new(1));
    for (port, sock, last_peer) in bound_udp {

        let conn_clone = conn.clone();
        let seq_clone = seq_counter.clone();
        tasks.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 65535];
            loop {
                match sock.recv_from(&mut buf).await {
                    Ok((0, _)) => continue,
                    Ok((n, src)) => {
                        {
                            let mut guard = last_peer.write().await;
                            if *guard != Some(src) {
                                *guard = Some(src);
                            }
                        }
                        let max_dgram = conn_clone
                            .max_datagram_size()
                            .unwrap_or(DEFAULT_FALLBACK_DGRAM_MTU);
                        let seq = seq_clone.fetch_add(1, Ordering::Relaxed);
                        if let Ok(frames) = encode_udp_datagrams(port, &buf[..n], max_dgram, seq) {
                            for frame in frames {
                                if conn_clone.send_datagram(frame).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) if is_transient_udp_error(&err) => continue,
                    Err(_) => {
                        if conn_clone.close_reason().is_some() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            }
        }));
    }

    let rx_conn = conn.clone();
    tasks.push(tokio::spawn(async move {
        let mut reassembler = UdpReassembler::new(128);
        while let Ok(dgram) = rx_conn.read_datagram().await {
            if let Ok(Some((port, payload))) = reassembler.feed(dgram) {
                if let Some((sock, peer_lock)) = udp_map.get(&port) {
                    if let Some(peer) = *peer_lock.read().await {
                        let _ = sock.send_to(&payload, peer).await;
                    }
                }
            }
        }
    }));

    let watch_conn = conn.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = watch_conn.closed() => {}
            _ = shutdown_rx.changed() => {}
        }
        for t in tasks {
            t.abort();
        }
    });

    Ok(ActiveClientTunnel {
        conn,
        endpoint,
        shutdown_tx,
        clipboard_tx,
    })
}
