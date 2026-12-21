pub mod clipboard;
pub mod cursor;
pub mod file_transfer;
pub mod logging;
#[cfg(target_os = "windows")]
pub mod ole_clipboard;
pub mod server_pool;
pub mod standalone;
pub mod sunshine;
pub mod sysinfo;
pub mod vdd;
pub mod window_mgr;

use anyhow::{bail, Context, Result};
use iremote_proto::{
    decode_tcp_open_header, encode_tcp_open_header, encode_udp_datagrams, AdminRpcRequest,
    AdminRpcResponse, SignedSessionGrant, UdpReassembler, ALPN_SUNSHINE_MUX,
    CURSOR_MODE_LOCAL, CURSOR_MODE_VIDEO, HEARTBEAT_PING_BYTE, HEARTBEAT_PONG_BYTE,
    STREAM_TYPE_ADMIN_RPC, STREAM_TYPE_AUTH, STREAM_TYPE_CLIPBOARD, STREAM_TYPE_CURSOR,
    STREAM_TYPE_FILE_TRANSFER, STREAM_TYPE_HEARTBEAT, STREAM_TYPE_TCP_FWD,
};
use iroh::endpoint::{presets, Connection, QuicTransportConfig, VarInt};
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, SecretKey};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use sunshine::{SunshineAdminClient, SunshineCredentials};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{watch, RwLock};
use tracing::{debug, info, warn};

const MAX_AUTH_FRAME_BYTES: usize = 8192;
const MAX_RPC_FRAME_BYTES: usize = 512 * 1024;
const DEFAULT_FALLBACK_DGRAM_MTU: usize = 1150;
const QUIC_DGRAM_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const QUIC_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(2);
const QUIC_MAX_IDLE_TIMEOUT_MS: u32 = 25_000;
const HEARTBEAT_PING_INTERVAL: Duration = Duration::from_secs(3);
const HEARTBEAT_LIVENESS_TIMEOUT: Duration = Duration::from_secs(20);

/// Windows raises WSAECONNRESET (10054) on UDP sockets whenever the local peer (Sunshine/Moonlight)
/// closes a session and ICMP Port Unreachable bounces back. Never abort the UDP forwarder loop on it.
fn is_transient_udp_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
    ) || matches!(err.raw_os_error(), Some(10054) | Some(10061))
}

/// Load a persistent 32-byte Ed25519 SecretKey from hex file, or generate and save a new one.
pub fn load_or_create_secret_key(path: &Path) -> Result<SecretKey> {
    if path.exists() {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed reading key file {}", path.display()))?;
        let decoded = hex::decode(raw.trim())
            .with_context(|| format!("invalid hex in key file {}", path.display()))?;
        let arr: [u8; 32] = decoded
            .try_into()
            .map_err(|_| anyhow::anyhow!("secret key must be exactly 32 bytes"))?;
        return Ok(SecretKey::from_bytes(&arr));
    }

    let bytes: [u8; 32] = rand::random();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, hex::encode(bytes))
        .with_context(|| format!("failed writing key file {}", path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }

    Ok(SecretKey::from_bytes(&bytes))
}

/// Bind an `iroh` Endpoint configured exclusively with the self-hosted `iroh-relay` URL.
/// When `relay_only` is true (Mesh VPN / Direct P2P toggle OFF), direct IP transports are cleared
/// so all traffic traverses strictly through the self-hosted relay server.
pub async fn bind_endpoint(
    secret_key: SecretKey,
    relay_url: &str,
    accept_incoming: bool,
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
        .stream_receive_window(VarInt::from_u32(32 * 1024 * 1024))
        .receive_window(VarInt::from_u32(64 * 1024 * 1024))
        .send_window(32 * 1024 * 1024)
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

    if accept_incoming {
        builder = builder.alpns(vec![ALPN_SUNSHINE_MUX.to_vec()]);
    }

    let endpoint = builder.bind().await.context("failed to bind iroh endpoint")?;

    if !standalone_local
        && tokio::time::timeout(Duration::from_secs(10), endpoint.online())
            .await
            .is_err()
    {
        warn!(
            "timed out waiting for relay online status ({}); continuing with available addresses",
            trimmed_relay
        );
    }

    Ok(endpoint)
}

/// Smart Fallback probe: checks whether direct NetBird/Tailscale/LAN Sunshine TCP port is reachable
/// and returns measured round-trip latency in milliseconds.
pub async fn probe_direct_sunshine_ms(ip: &str, port: u16, timeout_ms: u64) -> Option<u64> {
    let target = format!("{ip}:{port}");
    let start = Instant::now();
    match tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        TcpStream::connect(&target),
    )
    .await
    {
        Ok(Ok(_)) => Some(start.elapsed().as_millis() as u64),
        _ => None,
    }
}

// ============================================================================
// Host Side: Accept Authenticated iroh Connections -> Forward Sunshine + Admin RPC + Clipboard
// ============================================================================

#[derive(Clone)]
pub struct HostTunnelConfig {
    pub device_id: String,
    pub host_verify_secret_hex: String,
    pub target_host: String,
    pub allowed_tcp_ports: Vec<u16>,
    pub allowed_udp_ports: Vec<u16>,
    pub sunshine_creds: Arc<RwLock<SunshineCredentials>>,
    pub clipboard_enabled: Arc<RwLock<bool>>,
    pub transfer_progress: Option<file_transfer::TransferProgressCallback>,
}

struct ActiveSessionGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for ActiveSessionGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Decide whether a finished host QUIC connection should arm the disconnect safety net.
/// Returns `Some((ended_gen, prewarm_only))`:
/// - Any connection that passed `STREAM_TYPE_AUTH` (`authed_gen > 0`) ALWAYS arms the full safety net
///   (covers QUIC P2P/Relay, Direct LAN/Mesh sidecar, legacy clients without heartbeat, and `Err` exits).
/// - Pre-auth failures only arm `prewarm_only` cleanup if `Root\MttVDD` was pre-warmed.
fn classify_host_disconnect_cleanup(
    authed_gen: u64,
    prewarmed: bool,
    fallback_gen: u64,
) -> Option<(u64, bool)> {
    if authed_gen > 0 {
        Some((authed_gen, false))
    } else if prewarmed {
        Some((fallback_gen, true))
    } else {
        None
    }
}

async fn run_host_heartbeat_stream(
    conn: Connection,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    remote_id: String,
    liveness_timeout: Duration,
) {
    let mut ping = [0u8; 1];
    loop {
        match tokio::time::timeout(liveness_timeout, recv.read_exact(&mut ping)).await {
            Ok(Ok(())) => {
                if ping[0] != HEARTBEAT_PING_BYTE {
                    debug!("host heartbeat ignored unexpected byte 0x{:02x} from {remote_id}", ping[0]);
                    continue;
                }
                if tokio::time::timeout(
                    Duration::from_secs(3),
                    send.write_all(&[HEARTBEAT_PONG_BYTE]),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            Ok(Err(_)) => {
                // Stream closed cleanly or connection already closed.
                break;
            }
            Err(_) => {
                warn!(
                    "host heartbeat liveness timeout ({:?}) for {remote_id} -> closing dead QUIC connection",
                    liveness_timeout
                );
                conn.close(1u32.into(), b"heartbeat timeout");
                break;
            }
        }
    }
    let _ = send.finish();
}

async fn run_client_heartbeat_loop(
    conn: Connection,
    mut shutdown_rx: watch::Receiver<bool>,
    ping_interval: Duration,
    liveness_timeout: Duration,
) {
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
                warn!("client heartbeat write failed -> closing dead QUIC connection");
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
            res = tokio::time::timeout(liveness_timeout, recv.read_exact(&mut pong)) => res,
        };
        match read_res {
            Ok(Ok(())) if pong[0] == HEARTBEAT_PONG_BYTE => {
                received_any_pong = true;
            }
            Ok(Ok(_)) => {
                received_any_pong = true;
            }
            Ok(Err(_)) => {
                // Backward compatibility: older Hosts (<=v0.0.8) drop unknown stream tag 0x06 immediately
                // without closing the QUIC connection. If we never got a single pong and QUIC is still open,
                // exit the heartbeat task quietly instead of tearing down a healthy legacy session.
                if !received_any_pong && conn.close_reason().is_none() {
                    debug!("host closed STREAM_TYPE_HEARTBEAT before first pong (legacy host) -> disabling app heartbeat");
                } else if conn.close_reason().is_none() {
                    warn!("client heartbeat stream dropped -> closing dead QUIC connection");
                    conn.close(1u32.into(), b"heartbeat stream closed");
                }
                break;
            }
            Err(_) => {
                warn!(
                    "client heartbeat timeout ({:?}) -> closing dead QUIC connection",
                    liveness_timeout
                );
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
            _ = tokio::time::sleep(ping_interval) => {}
        }
    }
    let _ = send.finish();
}

pub async fn run_host_server(
    endpoint: Endpoint,
    cfg: HostTunnelConfig,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    info!(
        "host tunnel listening on endpoint {} (target={} tcp={:?} udp={:?})",
        endpoint.id(),
        cfg.target_host,
        cfg.allowed_tcp_ports,
        cfg.allowed_udp_ports
    );

    let active_authed = Arc::new(AtomicUsize::new(0));
    let session_gen = Arc::new(AtomicU64::new(0));
    let vdd_prewarm_lock = Arc::new(tokio::sync::Mutex::new(()));
    // Prime Win32 GetSystemTimes baseline so the first GetHostMetrics RPC returns a live CPU delta.
    let _ = sysinfo::sample_host_metrics();

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    info!("host tunnel received shutdown signal");
                    break;
                }
            }
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    info!("iroh endpoint closed, stopping host tunnel loop");
                    break;
                };
                let conn_cfg = cfg.clone();
                let active_c = Arc::clone(&active_authed);
                let gen_c = Arc::clone(&session_gen);
                let prewarm_c = Arc::clone(&vdd_prewarm_lock);
                tokio::spawn(async move {
                    match incoming.await {
                        Ok(conn) => {
                            let remote_id = conn.remote_id().to_string();
                            info!("incoming iroh connection from {remote_id}");
                            let creds_for_cleanup = conn_cfg.sunshine_creds.clone();
                            let target_host = conn_cfg.target_host.clone();
                            let prewarmed_display = Arc::new(AtomicBool::new(false));
                            let authed_gen = Arc::new(AtomicU64::new(0));
                            if let Err(err) = handle_host_connection(
                                conn,
                                conn_cfg,
                                Arc::clone(&active_c),
                                Arc::clone(&gen_c),
                                prewarm_c,
                                Arc::clone(&prewarmed_display),
                                Arc::clone(&authed_gen),
                            )
                            .await
                            {
                                warn!("host session with {remote_id} ended: {err:#}");
                            }
                            let ended_stream_gen = classify_host_disconnect_cleanup(
                                authed_gen.load(Ordering::Acquire),
                                prewarmed_display.load(Ordering::Acquire),
                                gen_c.load(Ordering::Acquire),
                            );
                            // Safety net: whenever ANY authenticated session (QUIC P2P/Relay OR Direct LAN/Mesh
                            // sidecar) or pre-warmed handshake ends abruptly without /cancel — AND no newer session
                            // is active — close any orphaned Sunshine app or detach idle Root\MttVDD.
                            if let Some((ended_gen, prewarm_only)) = ended_stream_gen {
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_millis(if prewarm_only {
                                        800
                                    } else {
                                        2200
                                    }))
                                    .await;
                                    if active_c.load(Ordering::Acquire) > 0
                                        || gen_c.load(Ordering::Acquire) != ended_gen
                                    {
                                        return;
                                    }
                                    if prewarm_only {
                                        let _ = tokio::task::spawn_blocking(
                                            vdd::cleanup_idle_vdd_blocking,
                                        )
                                        .await;
                                        return;
                                    }
                                    let serverinfo_url = format!("http://{target_host}:47989/serverinfo");
                                    let serverinfo = match reqwest::Client::builder()
                                        .timeout(Duration::from_secs(2))
                                        .build()
                                    {
                                        Ok(c) => match c.get(&serverinfo_url).send().await {
                                            Ok(r) => r.text().await.ok(),
                                            Err(_) => None,
                                        },
                                        Err(_) => None,
                                    };
                                    if active_c.load(Ordering::Acquire) > 0
                                        || gen_c.load(Ordering::Acquire) != ended_gen
                                    {
                                        return;
                                    }
                                    match serverinfo {
                                        Some(xml)
                                            if !xml.contains("<currentgame>0</currentgame>")
                                                && xml.contains("<currentgame>") =>
                                        {
                                            let creds = creds_for_cleanup.read().await.clone();
                                            let close_res = match SunshineAdminClient::new(creds) {
                                                Ok(adm) => adm.close_app().await,
                                                Err(e) => Err(e),
                                            };
                                            match close_res {
                                                Ok(()) => {
                                                    info!(
                                                        "safety net closed orphaned Sunshine session after abrupt disconnect (gen={ended_gen})"
                                                    );
                                                }
                                                Err(err) => {
                                                    warn!(
                                                        "safety net close_app failed (gen={ended_gen}): {err:#} -> waiting for in-flight vdd-ctl before fallback check"
                                                    );
                                                    let _ = tokio::task::spawn_blocking(|| {
                                                        vdd::wait_for_vdd_ctl_idle_blocking(8000);
                                                    })
                                                    .await;
                                                    if active_c.load(Ordering::Acquire) == 0
                                                        && gen_c.load(Ordering::Acquire) == ended_gen
                                                    {
                                                        let ran = tokio::task::spawn_blocking(
                                                            vdd::fallback_restore_after_close_app_error_blocking,
                                                        )
                                                        .await
                                                        .unwrap_or(false);
                                                        if !ran {
                                                            info!(
                                                                "safety net skipped redundant restore-display (gen={ended_gen}): vdd-ctl down already restored displays"
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        Some(_) => {
                                            let _ = tokio::task::spawn_blocking(
                                                vdd::cleanup_idle_vdd_blocking,
                                            )
                                            .await;
                                        }
                                        None => {
                                            warn!(
                                                "safety net could not reach local Sunshine /serverinfo (gen={ended_gen}) -> running safe VDD cleanup/display restore"
                                            );
                                            let _ = tokio::task::spawn_blocking(|| {
                                                vdd::cleanup_idle_vdd_blocking();
                                                vdd::run_vdd_ctl("restore-display");
                                            })
                                            .await;
                                        }
                                    }
                                });
                            }
                        }
                        Err(err) => {
                            warn!("failed accepting incoming iroh handshake: {err:#}");
                        }
                    }
                });
            }
        }
    }
    Ok(())
}

async fn handle_host_connection(
    conn: Connection,
    cfg: HostTunnelConfig,
    active_authed: Arc<AtomicUsize>,
    session_gen: Arc<AtomicU64>,
    vdd_prewarm_lock: Arc<tokio::sync::Mutex<()>>,
    prewarmed_display: Arc<AtomicBool>,
    authed_gen: Arc<AtomicU64>,
) -> Result<()> {
    let remote_id = conn.remote_id().to_string();

    // 1. Authenticate incoming peer on the very first bidirectional stream (bounded end-to-end by 10s timeout).
    let mut auth_send = tokio::time::timeout(Duration::from_secs(10), async {
        let (mut auth_send, mut auth_recv) = conn.accept_bi().await?;

        let mut tag = [0u8; 1];
        auth_recv.read_exact(&mut tag).await?;
        if tag[0] != STREAM_TYPE_AUTH {
            let _ = auth_send.write_all(&[0x00]).await;
            let _ = auth_send.finish();
            bail!("expected STREAM_TYPE_AUTH on first stream");
        }

        let mut len_buf = [0u8; 4];
        auth_recv.read_exact(&mut len_buf).await?;
        let payload_len = u32::from_be_bytes(len_buf) as usize;
        if payload_len == 0 || payload_len > MAX_AUTH_FRAME_BYTES {
            let _ = auth_send.write_all(&[0x00]).await;
            let _ = auth_send.finish();
            bail!("invalid auth payload length: {payload_len}");
        }

        let mut grant_bytes = vec![0u8; payload_len];
        auth_recv.read_exact(&mut grant_bytes).await?;
        let grant: SignedSessionGrant = serde_json::from_slice(&grant_bytes)?;

        if let Err(err) = grant.verify(&cfg.device_id, &remote_id, &cfg.host_verify_secret_hex) {
            let _ = auth_send.write_all(&[0x00]).await;
            let _ = auth_send.finish();
            bail!("session grant rejected for {remote_id}: {err}");
        }

        Ok::<iroh::endpoint::SendStream, anyhow::Error>(auth_send)
    })
    .await
    .context("auth handshake timed out")??;

    // Increment generation & active session counter immediately after grant verification so any
    // previous session's 2.2s disconnect cleanup timer aborts before we synchronize / pre-warm VDD.
    let my_gen = session_gen.fetch_add(1, Ordering::AcqRel) + 1;
    authed_gen.store(my_gen, Ordering::Release);
    active_authed.fetch_add(1, Ordering::AcqRel);
    let _active_guard = ActiveSessionGuard {
        counter: active_authed,
    };

    // Synchronize past any in-flight previous `vdd-ctl down` teardown and pre-warm Root\MttVDD
    // when no usable DXGI output is present — BEFORE replying auth-OK (0x01) to the client.
    // This covers BOTH Direct LAN / Mesh VPN (sidecar-only, which bypasses QUIC port 47984)
    // AND QUIC P2P / Relay sessions. Fast-path on healthy hosts takes <2 ms.
    {
        let _prewarm_guard = vdd_prewarm_lock.lock().await;
        if let Ok(Ok(true)) = tokio::time::timeout(
            Duration::from_secs(7),
            tokio::task::spawn_blocking(vdd::prewarm_vdd_if_headless_blocking),
        )
        .await
        {
            prewarmed_display.store(true, Ordering::Release);
        }
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        auth_send.write_all(&[0x01]).await?;
        auth_send.finish()?;
        Ok::<(), anyhow::Error>(())
    })
    .await
    .context("auth ack write timed out")??;

    info!(
        "authenticated session from {remote_id} (gen={my_gen}) -> forwarding to {}",
        cfg.target_host
    );

    // 2. Spin up unconnected local UDP sockets pointing to each allowlisted Sunshine UDP port.
    let mut udp_sockets: HashMap<u16, (Arc<UdpSocket>, SocketAddr)> = HashMap::new();
    let seq_counter = Arc::new(AtomicU16::new(1));
    let mut udp_tasks = Vec::new();

    for &port in &cfg.allowed_udp_ports {
        let sock = UdpSocket::bind("127.0.0.1:0")
            .await
            .with_context(|| format!("failed binding local udp forward socket for {port}"))?;
        let target_addr: SocketAddr = format!("{}:{port}", cfg.target_host)
            .parse()
            .with_context(|| format!("invalid target_host addr {}:{port}", cfg.target_host))?;
        let sock = Arc::new(sock);
        udp_sockets.insert(port, (sock.clone(), target_addr));

        let conn_clone = conn.clone();
        let seq_clone = seq_counter.clone();
        let task = tokio::spawn(async move {
            let mut buf = vec![0u8; 65535];
            loop {
                match sock.recv_from(&mut buf).await {
                    Ok((0, _)) => continue,
                    Ok((n, _)) => {
                        let max_dgram = conn_clone
                            .max_datagram_size()
                            .unwrap_or(DEFAULT_FALLBACK_DGRAM_MTU);
                        let seq = seq_clone.fetch_add(1, Ordering::Relaxed);
                        match encode_udp_datagrams(port, &buf[..n], max_dgram, seq) {
                            Ok(frames) => {
                                for frame in frames {
                                    if let Err(err) = conn_clone.send_datagram(frame) {
                                        debug!("udp send_datagram port={port} error: {err}");
                                        break;
                                    }
                                }
                            }
                            Err(err) => debug!("udp encode error port={port}: {err}"),
                        }
                    }
                    Err(err) if is_transient_udp_error(&err) => {
                        debug!("host udp port={port} ignored transient socket error: {err}");
                        continue;
                    }
                    Err(err) => {
                        if conn_clone.close_reason().is_some() {
                            break;
                        }
                        warn!("host udp port={port} recv_from error: {err}");
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            }
        });
        udp_tasks.push(task);
    }

    let udp_rx_conn = conn.clone();
    let udp_rx_task = tokio::spawn(async move {
        let mut reassembler = UdpReassembler::new(128);
        while let Ok(dgram) = udp_rx_conn.read_datagram().await {
            match reassembler.feed(dgram) {
                Ok(Some((port, payload))) => {
                    if let Some((sock, target_addr)) = udp_sockets.get(&port) {
                        if let Err(err) = sock.send_to(&payload, *target_addr).await {
                            debug!("local udp send_to sunshine {target_addr} failed: {err}");
                        }
                    } else {
                        warn!("blocked UDP datagram to non-allowlisted port {port}");
                    }
                }
                Ok(None) => {}
                Err(err) => debug!("dropped malformed udp datagram: {err}"),
            }
        }
    });

    // 3. Dispatch bidirectional QUIC streams: TCP forward (0x01), Admin RPC (0x02), Clipboard (0x03), File Transfer (0x04).
    let tcp_allowlist: HashSet<u16> = cfg.allowed_tcp_ports.iter().copied().collect();
    let file_guard = Arc::new(std::sync::Mutex::new(
        file_transfer::ClipboardFileGuard::default(),
    ));
    let file_hub = file_transfer::FileTransferHub::new(
        conn.clone(),
        file_guard,
        cfg.transfer_progress.clone(),
    );
    let file_watcher_handle: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>> =
        Arc::new(tokio::sync::Mutex::new(None));
    while let Ok((mut send, mut recv)) = conn.accept_bi().await {
        let target_host = cfg.target_host.clone();
        let allow = tcp_allowlist.clone();
        let rpc_cfg = cfg.clone();
        let stream_hub = Arc::clone(&file_hub);
        let watcher_slot = file_watcher_handle.clone();
        let conn_c = conn.clone();
        let peer_id = remote_id.clone();
        let prewarm_flag = Arc::clone(&prewarmed_display);
        let prewarm_lock = Arc::clone(&vdd_prewarm_lock);
        tokio::spawn(async move {
            let mut stream_tag = [0u8; 1];
            if recv.read_exact(&mut stream_tag).await.is_err() {
                return;
            }
            match stream_tag[0] {
                STREAM_TYPE_TCP_FWD => {
                    let mut port_bytes = [0u8; 2];
                    if recv.read_exact(&mut port_bytes).await.is_err() {
                        return;
                    }
                    let Ok(port) = decode_tcp_open_header([
                        STREAM_TYPE_TCP_FWD,
                        port_bytes[0],
                        port_bytes[1],
                    ]) else {
                        return;
                    };
                    if !allow.contains(&port) {
                        warn!("blocked TCP forward request to non-allowlisted port {port}");
                        return;
                    }
                    // Belt-and-suspenders guard for QUIC Relay/P2P: if display disappeared
                    // between auth and HTTPS control traffic (47984: /launch, /resume),
                    // pre-warm Root\MttVDD before Sunshine probes encoders.
                    if port == 47984 {
                        let has_disp =
                            tokio::task::spawn_blocking(vdd::has_usable_capture_display)
                                .await
                                .unwrap_or(true);
                        if !has_disp {
                            let _prewarm_guard = prewarm_lock.lock().await;
                            let has_disp_after =
                                tokio::task::spawn_blocking(vdd::has_usable_capture_display)
                                    .await
                                    .unwrap_or(true);
                            if !has_disp_after {
                                if let Ok(true) = tokio::task::spawn_blocking(
                                    vdd::prewarm_vdd_if_headless_blocking,
                                )
                                .await
                                {
                                    prewarm_flag.store(true, Ordering::Release);
                                }
                            }
                        }
                    }
                    let target = format!("{target_host}:{port}");
                    let Ok(tcp) = TcpStream::connect(&target).await else {
                        warn!("failed connecting to local Sunshine TCP {target}");
                        return;
                    };
                    let _ = tcp.set_nodelay(true);
                    let _ = bridge_tcp_and_quic(tcp, &mut send, &mut recv, &conn_c).await;
                }
                STREAM_TYPE_ADMIN_RPC => {
                    let _ = handle_admin_rpc_stream(&rpc_cfg, &mut send, &mut recv).await;
                }
                STREAM_TYPE_CLIPBOARD => {
                    if *rpc_cfg.clipboard_enabled.read().await {
                        // Client opted in to Copy | Paste -> start Host-to-Client metadata watcher on same QUIC conn.
                        {
                            let mut slot = watcher_slot.lock().await;
                            if slot.is_none() {
                                let w_hub = Arc::clone(&stream_hub);
                                *slot = Some(tokio::spawn(async move {
                                    file_transfer::run_file_clipboard_watcher(w_hub).await;
                                }));
                            }
                        }
                        let _ = clipboard::run_clipboard_stream(send, recv).await;
                    }
                }
                STREAM_TYPE_FILE_TRANSFER => {
                    if *rpc_cfg.clipboard_enabled.read().await {
                        if let Err(err) = stream_hub.handle_incoming_stream(send, recv).await {
                            warn!("host incoming file transfer failed: {err:#}");
                        }
                    }
                }
                STREAM_TYPE_CURSOR => {
                    cursor::run_host_cursor_stream(send, recv).await;
                }
                STREAM_TYPE_HEARTBEAT => {
                    run_host_heartbeat_stream(
                        conn_c,
                        send,
                        recv,
                        peer_id,
                        HEARTBEAT_LIVENESS_TIMEOUT,
                    )
                    .await;
                }
                other => {
                    warn!("ignored unknown stream tag 0x{other:02x}");
                }
            }
        });
    }

    if let Some(watcher) = file_watcher_handle.lock().await.take() {
        watcher.abort();
    }
    file_hub.shutdown();
    file_transfer::cleanup_staging_dir();
    udp_rx_task.abort();
    for t in udp_tasks {
        t.abort();
    }
    Ok(())
}

async fn handle_admin_rpc_stream(
    cfg: &HostTunnelConfig,
    send: &mut iroh::endpoint::SendStream,
    recv: &mut iroh::endpoint::RecvStream,
) -> Result<()> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_RPC_FRAME_BYTES {
        bail!("invalid admin rpc frame length: {len}");
    }
    let mut req_buf = vec![0u8; len];
    recv.read_exact(&mut req_buf).await?;
    let req: AdminRpcRequest = serde_json::from_slice(&req_buf)?;

    let response = execute_host_admin_rpc(cfg, req).await;
    let resp_bytes = serde_json::to_vec(&response)?;
    send.write_all(&(resp_bytes.len() as u32).to_be_bytes())
        .await?;
    send.write_all(&resp_bytes).await?;
    send.finish()?;
    Ok(())
}

async fn execute_host_admin_rpc(cfg: &HostTunnelConfig, req: AdminRpcRequest) -> AdminRpcResponse {
    if matches!(req, AdminRpcRequest::GetHostMetrics) {
        let metrics = sysinfo::sample_host_metrics();
        return AdminRpcResponse {
            ok: true,
            error: None,
            data: serde_json::to_value(metrics).unwrap_or_default(),
        };
    }

    if matches!(req, AdminRpcRequest::GatherWindows) {
        let res = tokio::task::spawn_blocking(window_mgr::gather_windows_to_primary)
            .await
            .unwrap_or_default();
        info!(
            "AdminRpc GatherWindows: moved={} checked={}",
            res.moved, res.checked
        );
        return AdminRpcResponse {
            ok: true,
            error: None,
            data: serde_json::json!({
                "moved": res.moved,
                "checked": res.checked,
            }),
        };
    }

    let creds = cfg.sunshine_creds.read().await.clone();
    let admin = match SunshineAdminClient::new(creds) {
        Ok(c) => c,
        Err(e) => {
            return AdminRpcResponse {
                ok: false,
                error: Some(e.to_string()),
                data: serde_json::Value::Null,
            };
        }
    };

    match req {
        AdminRpcRequest::AutoPairPin { pin, client_name } => {
            match admin.submit_pin(&pin, &client_name).await {
                Ok(()) => AdminRpcResponse {
                    ok: true,
                    error: None,
                    data: serde_json::json!({ "paired": true }),
                },
                Err(e) => {
                    tracing::warn!("AutoPairPin failed: {e:#}");
                    AdminRpcResponse {
                        ok: false,
                        error: Some(e.to_string()),
                        data: serde_json::Value::Null,
                    }
                }
            }
        }
        AdminRpcRequest::GetHostMetrics | AdminRpcRequest::GatherWindows => {
            unreachable!("handled above")
        }
    }
}

// ============================================================================
// Client Side: Dial Host over iroh -> Expose 127.0.0.1 Sunshine Ports + Admin RPC + Clipboard
// ============================================================================

pub struct ClientTunnelConfig {
    pub host_addr: EndpointAddr,
    pub relay_url: String,
    pub relay_only: bool,
    pub session_grant: SignedSessionGrant,
    pub bind_host: String,
    pub tcp_ports: Vec<u16>,
    pub udp_ports: Vec<u16>,
    /// Optional port offset applied ONLY to local client loopback listeners so iRemote and iShine
    /// can coexist on the same Windows machine with zero port collision.
    pub local_port_offset: u16,
    pub enable_clipboard_sync: bool,
    pub clipboard_gate: Option<clipboard::ClipboardGate>,
    pub transfer_progress: Option<file_transfer::TransferProgressCallback>,
}

/// Find a free local port offset (0 first, then +10000..+17000 in 500-port steps) so multiple
/// simultaneous iRemote tabs and a local iShine engine coexist with zero port collision.
pub fn find_free_local_port_offset(bind_host: &str, tcp_ports: &[u16], udp_ports: &[u16]) -> u16 {
    let candidates = [
        0u16, 10_000, 10_500, 11_000, 11_500, 12_000, 12_500, 13_000, 13_500, 14_000, 14_500,
        15_000, 15_500, 16_000, 16_500, 17_000,
    ];
    for offset in candidates {
        let mut ok = true;
        for &p in tcp_ports {
            let Some(lp) = p.checked_add(offset) else {
                ok = false;
                break;
            };
            if std::net::TcpListener::bind((bind_host, lp)).is_err() {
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
            if std::net::UdpSocket::bind((bind_host, lp)).is_err() {
                ok = false;
                break;
            }
        }
        if ok {
            return offset;
        }
    }
    warn!("all candidate local port offsets busy on {bind_host}; falling back to 0");
    0
}

type BoundUdpEntry = (u16, Arc<UdpSocket>, Arc<RwLock<Option<SocketAddr>>>);
type BoundUdpMap = HashMap<u16, (Arc<UdpSocket>, Arc<RwLock<Option<SocketAddr>>>)>;

fn spawn_clipboard_and_file_tasks(
    conn: &Connection,
    enable_clipboard: bool,
    clipboard_gate: Option<clipboard::ClipboardGate>,
    transfer_progress: Option<file_transfer::TransferProgressCallback>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
    log_prefix: &'static str,
) -> Option<Arc<file_transfer::FileTransferHub>> {
    if !enable_clipboard {
        return None;
    }
    let clip_gate = clipboard_gate.unwrap_or_else(clipboard::ClipboardGate::always_active);
    let clip_conn = conn.clone();
    let text_gate = clip_gate.clone();
    tasks.push(tokio::spawn(async move {
        if let Ok((mut send, recv)) = clip_conn.open_bi().await {
            if send.write_all(&[STREAM_TYPE_CLIPBOARD]).await.is_ok() {
                let _ = clipboard::run_clipboard_stream_gated(send, recv, text_gate).await;
            }
        }
    }));

    let file_guard = Arc::new(std::sync::Mutex::new(
        file_transfer::ClipboardFileGuard::default(),
    ));
    let hub = file_transfer::FileTransferHub::new_with_gate(
        conn.clone(),
        file_guard,
        transfer_progress,
        clip_gate,
    );
    let watch_hub = Arc::clone(&hub);
    tasks.push(tokio::spawn(async move {
        file_transfer::run_file_clipboard_watcher(watch_hub).await;
    }));

    let rx_file_conn = conn.clone();
    let rx_hub = Arc::clone(&hub);
    tasks.push(tokio::spawn(async move {
        while let Ok((send, mut recv)) = rx_file_conn.accept_bi().await {
            let h = Arc::clone(&rx_hub);
            tokio::spawn(async move {
                let mut tag = [0u8; 1];
                if recv.read_exact(&mut tag).await.is_ok() && tag[0] == STREAM_TYPE_FILE_TRANSFER {
                    if let Err(err) = h.handle_incoming_stream(send, recv).await {
                        warn!("{log_prefix} incoming file transfer failed: {err:#}");
                    }
                }
            });
        }
    }));
    Some(hub)
}

pub struct ActiveClientTunnel {
    conn: Connection,
    endpoint: Endpoint,
    shutdown_tx: watch::Sender<bool>,
    cursor_mode_tx: watch::Sender<Option<u8>>,
    file_hub: Option<Arc<file_transfer::FileTransferHub>>,
}

impl ActiveClientTunnel {
    /// Execute a remote Admin RPC call on the connected Host (Sunshine settings / Virtual Display / Zero-PIN).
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
        let resp: AdminRpcResponse = serde_json::from_slice(&resp_buf)?;
        Ok(resp)
    }

    /// Query real-time Host CPU% and RAM% over the existing authenticated QUIC sidecar channel.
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

    pub async fn wait_closed(&self) {
        let _ = self.conn.closed().await;
    }

    /// Returns `true` iff iroh currently selected a direct IP UDP path (rather than Relay).
    pub fn is_direct_ip_path(&self) -> bool {
        self.conn
            .paths()
            .iter()
            .any(|p| p.is_selected() && p.is_ip())
    }

    /// Cancel any active file transfer exclusively for this tunnel connection (isolated per tab).
    pub async fn cancel_file_transfer(&self) -> bool {
        if let Some(ref hub) = self.file_hub {
            hub.cancel_local_and_notify().await
        } else {
            false
        }
    }

    /// Switch Host cursor sync mode live (<2 ms):
    /// - `true` (Desktop Mode): Host hides its 13 standard system cursors and streams shape IDs.
    /// - `false` (Game Mode / relative mouse / hidden tab): Host immediately restores normal OS cursors.
    pub fn set_local_cursor_mode(&self, local: bool) {
        let mode = if local {
            CURSOR_MODE_LOCAL
        } else {
            CURSOR_MODE_VIDEO
        };
        self.cursor_mode_tx.send_replace(Some(mode));
    }

    /// Open QUIC stream `STREAM_TYPE_CURSOR (0x05)` to synchronize Host cursor shapes for 0 ms
    /// local hardware cursor rendering. Invokes `on_shape(Some(id))` on each Host shape update
    /// and `on_shape(None)` when the stream closes or is unsupported by an older Host.
    pub async fn run_cursor_sync<F>(&self, initial_local: bool, on_shape: F)
    where
        F: Fn(Option<u8>) + Send + 'static,
    {
        let initial_mode = if initial_local {
            CURSOR_MODE_LOCAL
        } else {
            CURSOR_MODE_VIDEO
        };
        // Subscribe BEFORE seeding initial_mode so watch::Sender never drops the update when
        // receiver_count() == 0, and preserve any explicit set_local_cursor_mode() call that raced ahead.
        let mut mode_rx = self.cursor_mode_tx.subscribe();
        self.cursor_mode_tx.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(initial_mode);
                true
            } else {
                false
            }
        });
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let conn = self.conn.clone();

        let Ok((mut send, mut recv)) = conn.open_bi().await else {
            on_shape(None);
            return;
        };
        let mut current_mode = mode_rx.borrow_and_update().unwrap_or(initial_mode);
        if send
            .write_all(&[STREAM_TYPE_CURSOR, current_mode])
            .await
            .is_err()
        {
            on_shape(None);
            return;
        }
        let mut shape_buf = [0u8; 1];
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    break;
                }
                changed = mode_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let Some(m) = *mode_rx.borrow_and_update() else {
                        continue;
                    };
                    if m != current_mode {
                        current_mode = m;
                        if send.write_all(&[m]).await.is_err() {
                            break;
                        }
                    }
                }
                res = recv.read_exact(&mut shape_buf) => {
                    match res {
                        Ok(()) => on_shape(Some(shape_buf[0])),
                        Err(_) => break,
                    }
                }
            }
        }
        let _ = send.finish();
        on_shape(None);
    }
}

/// Start an authenticated client tunnel in background tasks and return a live control handle
/// (used by both the Tauri Desktop GUI and `iremote-cli`).
pub async fn start_client_tunnel(
    endpoint: Endpoint,
    cfg: ClientTunnelConfig,
) -> Result<ActiveClientTunnel> {
    let dial_addr = if cfg.relay_only && !cfg.relay_url.trim().is_empty() {
        let parsed_relay: RelayUrl = cfg
            .relay_url
            .parse()
            .with_context(|| format!("invalid relay url {}", cfg.relay_url))?;
        EndpointAddr::new(cfg.host_addr.id).with_relay_url(parsed_relay)
    } else {
        cfg.host_addr
    };

    info!(
        "dialing host endpoint {} over iroh (relay_only={})...",
        dial_addr.id, cfg.relay_only
    );
    let conn = endpoint
        .connect(dial_addr, ALPN_SUNSHINE_MUX)
        .await
        .context("failed to establish iroh QUIC connection to host")?;

    // 1. Present SignedSessionGrant on the initial auth stream (close endpoint on any failure).
    let auth_res: Result<()> = tokio::time::timeout(Duration::from_secs(12), async {
        let (mut auth_send, mut auth_recv) = conn
            .open_bi()
            .await
            .context("failed opening auth stream")?;
        let grant_json = serde_json::to_vec(&cfg.session_grant)?;
        auth_send.write_all(&[STREAM_TYPE_AUTH]).await?;
        auth_send
            .write_all(&(grant_json.len() as u32).to_be_bytes())
            .await?;
        auth_send.write_all(&grant_json).await?;
        auth_send.finish()?;

        let mut reply = [0u8; 1];
        auth_recv
            .read_exact(&mut reply)
            .await
            .context("host closed auth stream")?;
        if reply[0] != 0x01 {
            bail!("host rejected session grant");
        }
        Ok(())
    })
    .await
    .context("host auth handshake timed out")
    .and_then(|r| r);

    if let Err(err) = auth_res {
        conn.close(0u32.into(), b"auth failed");
        endpoint.close().await;
        return Err(err);
    }
    info!("session authenticated by host!");

    // 2. Bind ALL local TCP & UDP sockets BEFORE spawning any background tasks so partial bind
    //    failures never leak detached listeners, clipboard tasks, or the QUIC endpoint.
    let offset = cfg.local_port_offset;
    let mut bound_tcp: Vec<(u16, TcpListener)> = Vec::with_capacity(cfg.tcp_ports.len());
    for &port in &cfg.tcp_ports {
        let Some(local_port) = port.checked_add(offset) else {
            conn.close(0u32.into(), b"port overflow");
            endpoint.close().await;
            bail!("TCP port {port} + offset {offset} exceeds 65535");
        };
        let bind_addr = format!("{}:{local_port}", cfg.bind_host);
        match TcpListener::bind(&bind_addr).await {
            Ok(listener) => bound_tcp.push((port, listener)),
            Err(err) => {
                conn.close(0u32.into(), b"tcp bind failed");
                endpoint.close().await;
                return Err(err).with_context(|| format!("failed binding local TCP {bind_addr}"));
            }
        }
    }

    let mut bound_udp: Vec<BoundUdpEntry> = Vec::with_capacity(cfg.udp_ports.len());
    let mut udp_map: BoundUdpMap = HashMap::new();
    for &port in &cfg.udp_ports {
        let Some(local_port) = port.checked_add(offset) else {
            conn.close(0u32.into(), b"port overflow");
            endpoint.close().await;
            bail!("UDP port {port} + offset {offset} exceeds 65535");
        };
        let bind_addr = format!("{}:{local_port}", cfg.bind_host);
        match UdpSocket::bind(&bind_addr).await {
            Ok(sock) => {
                let sock = Arc::new(sock);
                let last_peer: Arc<RwLock<Option<SocketAddr>>> = Arc::new(RwLock::new(None));
                udp_map.insert(port, (sock.clone(), last_peer.clone()));
                bound_udp.push((port, sock, last_peer));
            }
            Err(err) => {
                conn.close(0u32.into(), b"udp bind failed");
                endpoint.close().await;
                return Err(err).with_context(|| format!("failed binding local UDP {bind_addr}"));
            }
        }
    }

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let mut tasks = Vec::new();

    // 2b. Bidirectional peer-liveness heartbeat over QUIC stream 0x06 (detects dead peers in <=20s).
    {
        let hb_conn = conn.clone();
        let hb_shutdown = shutdown_rx.clone();
        tasks.push(tokio::spawn(async move {
            run_client_heartbeat_loop(
                hb_conn,
                hb_shutdown,
                HEARTBEAT_PING_INTERVAL,
                HEARTBEAT_LIVENESS_TIMEOUT,
            )
            .await;
        }));
    }

    // 3. Optional bidirectional text + pull-on-paste file clipboard sync over QUIC streams 0x03 & 0x04.
    let enable_clip = cfg.enable_clipboard_sync;
    let client_file_hub = spawn_clipboard_and_file_tasks(
        &conn,
        enable_clip,
        cfg.clipboard_gate,
        cfg.transfer_progress.clone(),
        &mut tasks,
        "client",
    );

    // 4. Spawn TCP forwarder tasks for all pre-bound listeners.
    for (port, listener) in bound_tcp {
        let conn_clone = conn.clone();
        tasks.push(tokio::spawn(async move {
            while let Ok((tcp, _peer)) = listener.accept().await {
                let _ = tcp.set_nodelay(true);
                let c = conn_clone.clone();
                tokio::spawn(async move {
                    let Ok((mut send, mut recv)) = c.open_bi().await else {
                        return;
                    };
                    if send.write_all(&encode_tcp_open_header(port)).await.is_err() {
                        return;
                    }
                    let _ = bridge_tcp_and_quic(tcp, &mut send, &mut recv, &c).await;
                });
            }
        }));
    }

    // 5. Spawn UDP forwarder tasks for all pre-bound sockets.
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
                        match encode_udp_datagrams(port, &buf[..n], max_dgram, seq) {
                            Ok(frames) => {
                                for frame in frames {
                                    if let Err(err) = conn_clone.send_datagram(frame) {
                                        debug!("client udp send_datagram port={port} err: {err}");
                                        break;
                                    }
                                }
                            }
                            Err(err) => debug!("client udp encode err port={port}: {err}"),
                        }
                    }
                    Err(err) if is_transient_udp_error(&err) => {
                        debug!("client udp port={port} ignored transient socket error: {err}");
                        continue;
                    }
                    Err(err) => {
                        if conn_clone.close_reason().is_some() {
                            break;
                        }
                        warn!("client udp port={port} recv_from error: {err}");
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
            match reassembler.feed(dgram) {
                Ok(Some((port, payload))) => {
                    if let Some((sock, peer_lock)) = udp_map.get(&port) {
                        let target = *peer_lock.read().await;
                        if let Some(peer) = target {
                            if let Err(err) = sock.send_to(&payload, peer).await {
                                debug!("local udp send_to {peer} (port {port}) err: {err}");
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => debug!("client dropped malformed udp datagram: {err}"),
            }
        }
    }));

    // Supervisor task aborts all forwarders cleanly when tunnel disconnects or shuts down.
    let file_hub_handle = client_file_hub.clone();
    let sup_conn = conn.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = sup_conn.closed() => {}
            _ = shutdown_rx.changed() => {}
        }
        for t in tasks {
            t.abort();
        }
        if let Some(hub) = client_file_hub {
            hub.shutdown();
        }
        if enable_clip {
            file_transfer::cleanup_staging_dir();
        }
    });

    let (cursor_mode_tx, _) = watch::channel(None);
    Ok(ActiveClientTunnel {
        conn,
        endpoint,
        shutdown_tx,
        cursor_mode_tx,
        file_hub: file_hub_handle,
    })
}

/// Lightweight sidecar QUIC channel carrying Admin RPC (Zero-PIN pairing) and optional Clipboard/File Sync
/// when streaming directly over LAN or NetBird/Tailscale (0 ms video overhead).
#[allow(clippy::too_many_arguments)]
pub async fn start_control_sidecar_channel(
    endpoint: Endpoint,
    host_addr: EndpointAddr,
    relay_url: &str,
    relay_only: bool,
    session_grant: SignedSessionGrant,
    enable_clipboard_sync: bool,
    clipboard_gate: Option<clipboard::ClipboardGate>,
    transfer_progress: Option<file_transfer::TransferProgressCallback>,
) -> Result<ActiveClientTunnel> {
    let dial_addr = if relay_only && !relay_url.trim().is_empty() {
        let parsed_relay: RelayUrl = relay_url
            .parse()
            .with_context(|| format!("invalid relay url {relay_url}"))?;
        EndpointAddr::new(host_addr.id).with_relay_url(parsed_relay)
    } else {
        host_addr
    };

    let conn = match tokio::time::timeout(
        Duration::from_secs(4),
        endpoint.connect(dial_addr, ALPN_SUNSHINE_MUX),
    )
    .await
    {
        Ok(Ok(c)) => c,
        Ok(Err(err)) => {
            endpoint.close().await;
            return Err(err).context("failed connecting control sidecar");
        }
        Err(_) => {
            endpoint.close().await;
            bail!("timed out connecting control sidecar");
        }
    };

    let auth_res: Result<()> = tokio::time::timeout(Duration::from_secs(10), async {
        let (mut auth_send, mut auth_recv) = conn.open_bi().await?;
        let grant_json = serde_json::to_vec(&session_grant)?;
        auth_send.write_all(&[STREAM_TYPE_AUTH]).await?;
        auth_send
            .write_all(&(grant_json.len() as u32).to_be_bytes())
            .await?;
        auth_send.write_all(&grant_json).await?;
        auth_send.finish()?;

        let mut reply = [0u8; 1];
        auth_recv.read_exact(&mut reply).await?;
        if reply[0] != 0x01 {
            bail!("host rejected control sidecar grant");
        }
        Ok(())
    })
    .await
    .context("control sidecar auth timed out")
    .and_then(|r| r);

    if let Err(err) = auth_res {
        conn.close(0u32.into(), b"sidecar auth failed");
        endpoint.close().await;
        return Err(err);
    }

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let mut sidecar_tasks = Vec::new();
    {
        let hb_conn = conn.clone();
        let hb_shutdown = shutdown_rx.clone();
        sidecar_tasks.push(tokio::spawn(async move {
            run_client_heartbeat_loop(
                hb_conn,
                hb_shutdown,
                HEARTBEAT_PING_INTERVAL,
                HEARTBEAT_LIVENESS_TIMEOUT,
            )
            .await;
        }));
    }
    let sidecar_file_hub = spawn_clipboard_and_file_tasks(
        &conn,
        enable_clipboard_sync,
        clipboard_gate,
        transfer_progress,
        &mut sidecar_tasks,
        "sidecar",
    );

    let file_hub_handle = sidecar_file_hub.clone();
    let sup_conn = conn.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = sup_conn.closed() => {}
            _ = shutdown_rx.changed() => {}
        }
        for t in sidecar_tasks {
            t.abort();
        }
        if let Some(hub) = sidecar_file_hub {
            hub.shutdown();
        }
        if enable_clipboard_sync {
            file_transfer::cleanup_staging_dir();
        }
    });

    let (cursor_mode_tx, _) = watch::channel(None);
    Ok(ActiveClientTunnel {
        conn,
        endpoint,
        shutdown_tx,
        cursor_mode_tx,
        file_hub: file_hub_handle,
    })
}

async fn bridge_tcp_and_quic(
    mut tcp: TcpStream,
    send: &mut iroh::endpoint::SendStream,
    recv: &mut iroh::endpoint::RecvStream,
    conn: &Connection,
) -> Result<()> {
    let (mut tcp_r, mut tcp_w) = tcp.split();

    let mut aborted = false;
    {
        let c2s = async {
            let res = tokio::io::copy(&mut tcp_r, send).await;
            let _ = send.finish();
            res
        };
        let s2c = async {
            let res = tokio::io::copy(recv, &mut tcp_w).await;
            let _ = tcp_w.shutdown().await;
            res
        };

        tokio::select! {
            _ = conn.closed() => {
                aborted = true;
            }
            (r1, r2) = async { tokio::join!(c2s, s2c) } => {
                if r1.is_err() || r2.is_err() {
                    aborted = true;
                }
            }
        }
    }
    if aborted {
        let _ = send.reset(0u32.into());
        let _ = recv.stop(0u32.into());
    }
    Ok(())
}

#[cfg(test)]
mod cursor_sync_tests {
    use super::*;
    use tokio::sync::mpsc;

    async fn loopback_quic_pair() -> (ActiveClientTunnel, Connection, Endpoint) {
        let host_ep = Endpoint::builder(presets::N0)
            .relay_mode(RelayMode::Disabled)
            .alpns(vec![ALPN_SUNSHINE_MUX.to_vec()])
            .bind()
            .await
            .expect("bind host loopback endpoint");
        let host_addr = host_ep.addr();
        let client_ep = Endpoint::builder(presets::N0)
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .expect("bind client loopback endpoint");

        let accept_fut = async {
            let incoming = host_ep.accept().await.expect("incoming conn");
            incoming.await.expect("accept conn")
        };
        let connect_fut = client_ep.connect(host_addr, ALPN_SUNSHINE_MUX);
        let (host_conn, client_conn) = tokio::join!(accept_fut, connect_fut);
        let client_conn = client_conn.expect("connect loopback");
        let (shutdown_tx, _) = watch::channel(false);
        let (cursor_mode_tx, _) = watch::channel(None);
        let tunnel = ActiveClientTunnel {
            conn: client_conn,
            endpoint: client_ep,
            shutdown_tx,
            cursor_mode_tx,
            file_hub: None,
        };
        (tunnel, host_conn, host_ep)
    }

    #[tokio::test]
    async fn cursor_sync_sends_initial_local_mode_and_switches_live() {
        let (tunnel, host_conn, host_ep) = loopback_quic_pair().await;
        let tunnel = Arc::new(tunnel);

        let (mode_tx, mut mode_rx) = mpsc::unbounded_channel::<u8>();
        let host_task = tokio::spawn(async move {
            let (mut send, mut recv) = host_conn.accept_bi().await.expect("accept cursor stream");
            let mut hdr = [0u8; 2];
            recv.read_exact(&mut hdr).await.expect("read header");
            assert_eq!(hdr[0], STREAM_TYPE_CURSOR);
            let _ = mode_tx.send(hdr[1]);
            // Reply with two cursor shapes (arrow = 1, ibeam = 2)
            send.write_all(&[1u8, 2u8]).await.expect("send shapes");
            let mut next_mode = [0u8; 1];
            if recv.read_exact(&mut next_mode).await.is_ok() {
                let _ = mode_tx.send(next_mode[0]);
            }
            let _ = send.finish();
        });

        let (shape_tx, mut shape_rx) = mpsc::unbounded_channel::<Option<u8>>();
        let t_run = Arc::clone(&tunnel);
        let client_task = tokio::spawn(async move {
            t_run
                .run_cursor_sync(true, move |s| {
                    let _ = shape_tx.send(s);
                })
                .await;
        });

        // 1. Host MUST receive initial CURSOR_MODE_LOCAL (1) — regression test for dropped watch receiver!
        let first_mode = tokio::time::timeout(Duration::from_secs(5), mode_rx.recv())
            .await
            .expect("initial mode timeout")
            .expect("initial mode value");
        assert_eq!(first_mode, CURSOR_MODE_LOCAL);

        // 2. Client receives streamed shape IDs 1 and 2
        let s1 = tokio::time::timeout(Duration::from_secs(5), shape_rx.recv())
            .await
            .unwrap();
        let s2 = tokio::time::timeout(Duration::from_secs(5), shape_rx.recv())
            .await
            .unwrap();
        assert_eq!(s1, Some(Some(1)));
        assert_eq!(s2, Some(Some(2)));

        // 3. Live switch to Game Mode (CURSOR_MODE_VIDEO = 0)
        tunnel.set_local_cursor_mode(false);
        let second_mode = tokio::time::timeout(Duration::from_secs(5), mode_rx.recv())
            .await
            .expect("second mode timeout")
            .expect("second mode value");
        assert_eq!(second_mode, CURSOR_MODE_VIDEO);

        tunnel.disconnect().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), client_task).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), host_task).await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn cursor_sync_respects_pre_subscribe_mode_override() {
        let (tunnel, host_conn, host_ep) = loopback_quic_pair().await;
        let tunnel = Arc::new(tunnel);

        // Simulate Game Mode / hidden tab toggle occurring BEFORE run_cursor_sync() subscribes.
        tunnel.set_local_cursor_mode(false);

        let (mode_tx, mut mode_rx) = mpsc::unbounded_channel::<u8>();
        let host_task = tokio::spawn(async move {
            let (mut send, mut recv) = host_conn.accept_bi().await.expect("accept cursor stream");
            let mut hdr = [0u8; 2];
            recv.read_exact(&mut hdr).await.expect("read header");
            assert_eq!(hdr[0], STREAM_TYPE_CURSOR);
            let _ = mode_tx.send(hdr[1]);
            let _ = send.finish();
        });

        let t_run = Arc::clone(&tunnel);
        let client_task = tokio::spawn(async move {
            t_run.run_cursor_sync(true, |_| {}).await;
        });

        let received = tokio::time::timeout(Duration::from_secs(5), mode_rx.recv())
            .await
            .expect("mode timeout")
            .expect("mode value");
        assert_eq!(received, CURSOR_MODE_VIDEO);

        tunnel.disconnect().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), client_task).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), host_task).await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn heartbeat_exchanges_pong_and_closes_on_timeout() {
        let (tunnel, host_conn, host_ep) = loopback_quic_pair().await;

        let host_conn_c = host_conn.clone();
        let host_task = tokio::spawn(async move {
            let (send, mut recv) = host_conn_c.accept_bi().await.expect("accept heartbeat stream");
            let mut tag = [0u8; 1];
            recv.read_exact(&mut tag).await.expect("read tag");
            assert_eq!(tag[0], STREAM_TYPE_HEARTBEAT);
            run_host_heartbeat_stream(
                host_conn_c,
                send,
                recv,
                "test-client".to_string(),
                Duration::from_millis(350),
            )
            .await;
        });

        let (mut send, mut recv) = tunnel.conn.open_bi().await.expect("open heartbeat stream");
        send.write_all(&[STREAM_TYPE_HEARTBEAT, HEARTBEAT_PING_BYTE])
            .await
            .expect("send tag + ping");
        let mut pong = [0u8; 1];
        tokio::time::timeout(Duration::from_secs(2), recv.read_exact(&mut pong))
            .await
            .expect("pong timeout")
            .expect("pong read");
        assert_eq!(pong[0], HEARTBEAT_PONG_BYTE);

        // Stop sending pings -> host must close the QUIC connection promptly past liveness timeout.
        tokio::time::timeout(Duration::from_secs(2), tunnel.conn.closed())
            .await
            .expect("expected host heartbeat timeout to close connection");
        let _ = tokio::time::timeout(Duration::from_secs(2), host_task).await;
        tunnel.endpoint.close().await;
        host_ep.close().await;
    }

    #[tokio::test]
    async fn heartbeat_legacy_host_dropping_stream_keeps_connection_alive() {
        let (tunnel, host_conn, host_ep) = loopback_quic_pair().await;

        // Simulate legacy <=v0.0.8 host: drops unknown 0x06 stream immediately without closing conn.
        let host_task = tokio::spawn(async move {
            let (send, mut recv) = host_conn.accept_bi().await.expect("accept heartbeat stream");
            let mut tag = [0u8; 1];
            let _ = recv.read_exact(&mut tag).await;
            assert_eq!(tag[0], STREAM_TYPE_HEARTBEAT);
            drop(send);
            drop(recv);
            tokio::time::sleep(Duration::from_millis(250)).await;
            host_conn
        });

        let (_tx, rx) = watch::channel(false);
        tokio::time::timeout(
            Duration::from_secs(2),
            run_client_heartbeat_loop(
                tunnel.conn.clone(),
                rx,
                Duration::from_millis(100),
                Duration::from_millis(300),
            ),
        )
        .await
        .expect("legacy heartbeat fallback should return immediately");
        assert!(
            tunnel.conn.close_reason().is_none(),
            "legacy host dropping 0x06 stream must NOT close healthy QUIC connection"
        );

        let _host_conn = host_task.await.expect("host task");
        tunnel.disconnect().await;
        host_ep.close().await;
    }

    #[test]
    fn disconnect_cleanup_covers_direct_sidecar_and_error_paths() {
        // Direct LAN/Mesh sidecar (authed_gen > 0) ALWAYS arms full safety net even without prewarm.
        assert_eq!(classify_host_disconnect_cleanup(7, false, 7), Some((7, false)));
        // Post-auth error exit still preserves its exact authed_gen even if global gen advanced.
        assert_eq!(classify_host_disconnect_cleanup(7, true, 8), Some((7, false)));
        // Pre-auth failure with prewarmed VDD only runs prewarm cleanup.
        assert_eq!(classify_host_disconnect_cleanup(0, true, 5), Some((5, true)));
        // Pre-auth failure without prewarm skips cleanup entirely.
        assert_eq!(classify_host_disconnect_cleanup(0, false, 5), None);
    }
}
