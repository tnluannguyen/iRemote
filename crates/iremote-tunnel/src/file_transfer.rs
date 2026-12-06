//! True On-Demand (Pull-on-Paste) High-Speed File & Folder Transfer over QUIC (`STREAM_TYPE_FILE_TRANSFER = 0x04`).
//!
//! Architecture (identical to Windows RDP / VMware virtual clipboard):
//! 1. On `Ctrl+C` (sender): ONLY a lightweight metadata manifest (`FT_OP_OFFER`) is sent over QUIC (0 bytes read/sent).
//! 2. On receiver: registers a native Windows OLE Virtual `IDataObject` (`CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS` + `IStream`).
//!    Zero files are written to `%TEMP%`.
//! 3. Only when the user manually pastes (`Ctrl+V` / Right-Click -> Paste) into ANY folder does Windows Explorer
//!    open `IStream` -> triggers `FT_OP_PULL_FILE` over QUIC -> writes bytes directly to the exact destination path!
//! 4. Instant bidirectional Cancel (`FT_OP_CANCEL`) works from our UI (`iRemote` / `iShine` / HUD `[Hủy]`) AND
//!    Windows Explorer's native Paste Cancel button — aborting immediately and leaving zero partial files behind.

use anyhow::{bail, Context, Result};
use crate::clipboard::ClipboardGate;
use iremote_proto::STREAM_TYPE_FILE_TRANSFER;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tracing::{info, warn};

#[cfg(target_os = "windows")]
use crate::ole_clipboard::{
    clear_virtual_clipboard_if_ours, publish_virtual_file_offer, PullChunk, PullStreamHandle,
    VirtualFileEntry, VirtualOfferRequest,
};

/// 512 KiB sequential I/O chunk -> saturates Gigabit LAN & Internet QUIC links with ~4 MB constant RAM.
const IO_CHUNK_BYTES: usize = 512 * 1024;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRANSFER_ENTRIES: usize = 20_000;
const UNIX_TO_FILETIME_EPOCH_SECS: u64 = 11_644_473_600;

/// Sub-opcodes inside `STREAM_TYPE_FILE_TRANSFER (0x04)` streams.
const FT_OP_OFFER: u8 = 0x10;
const FT_OP_PULL_FILE: u8 = 0x11;
const FT_OP_CANCEL: u8 = 0x12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferProgressEvent {
    pub transfer_id: u64,
    /// `"send"` or `"recv"`
    pub direction: String,
    pub label: String,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub speed_mbps: f64,
    pub done: bool,
    #[serde(default)]
    pub cancelled: bool,
    pub error: Option<String>,
}

pub type TransferProgressCallback = Arc<dyn Fn(TransferProgressEvent) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileOfferEntry {
    index: u32,
    /// Forward-slash relative path inside the copied selection.
    rel_path: String,
    is_dir: bool,
    size: u64,
    #[serde(default)]
    modified_filetime: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileOfferManifest {
    offer_id: u64,
    total_bytes: u64,
    top_level_names: Vec<String>,
    entries: Vec<FileOfferEntry>,
}

struct LocalOfferState {
    offer_id: u64,
    label: String,
    total_bytes: u64,
    total_files: usize,
    paths_by_index: HashMap<u32, (PathBuf, u64)>,
}

struct RemoteOfferState {
    offer_id: u64,
    label: String,
    total_bytes: u64,
    total_files: usize,
}

struct ActiveBatchProgress {
    offer_id: u64,
    direction: &'static str,
    label: String,
    total_bytes: u64,
    total_files: usize,
    transferred_bytes: u64,
    completed_files: HashSet<u32>,
    started: Instant,
    last_emit: Option<Instant>,
    cancel_flag: Arc<AtomicBool>,
}

#[derive(Default)]
struct HubState {
    outbound: Option<LocalOfferState>,
    inbound: Option<RemoteOfferState>,
    active_send: Option<ActiveBatchProgress>,
    active_recv: Option<ActiveBatchProgress>,
    /// Recently cancelled offer IDs (prevents Explorer from continuing remaining files in a multi-file paste).
    cancelled_offers: HashMap<u64, Instant>,
}

/// Shared guard preventing echo loops between virtual clipboard publication and local `CF_HDROP` watcher.
#[derive(Default)]
pub struct ClipboardFileGuard {
    pub last_fp: Option<[u8; 32]>,
    pub last_written_seq: Option<u32>,
}

/// Per-connection bidirectional pull-on-paste file transfer hub.
pub struct FileTransferHub {
    conn: Connection,
    rt: tokio::runtime::Handle,
    cb_guard: Arc<Mutex<ClipboardFileGuard>>,
    progress_cb: Option<TransferProgressCallback>,
    gate: ClipboardGate,
    state: Mutex<HubState>,
    offer_seq: AtomicU64,
}

fn active_hubs_registry() -> &'static Mutex<Vec<Weak<FileTransferHub>>> {
    static REG: OnceLock<Mutex<Vec<Weak<FileTransferHub>>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

fn register_hub(hub: &Arc<FileTransferHub>) {
    if let Ok(mut reg) = active_hubs_registry().lock() {
        reg.retain(|w| w.strong_count() > 0);
        reg.push(Arc::downgrade(hub));
    }
}

/// Cancel any currently active file transfer (send or receive) across all live tunnel connections
/// and notify the remote peer immediately via `FT_OP_CANCEL`.
pub async fn cancel_active_transfer() -> bool {
    let hubs: Vec<Arc<FileTransferHub>> = {
        let Ok(mut reg) = active_hubs_registry().lock() else {
            return false;
        };
        reg.retain(|w| w.strong_count() > 0);
        reg.iter().filter_map(Weak::upgrade).collect()
    };
    let mut cancelled_any = false;
    for hub in hubs {
        if hub.cancel_local_and_notify().await {
            cancelled_any = true;
        }
    }
    cancelled_any
}

/// Legacy cleanup: removes any leftover `%TEMP%\iRemoteClipboard` folder from older versions.
/// New pull-on-paste transfers NEVER create temporary staging files.
pub fn cleanup_staging_dir() {
    let root = std::env::temp_dir().join("iRemoteClipboard");
    if root.exists() {
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(target_os = "windows")]
pub fn get_clipboard_sequence_number() -> u32 {
    #[link(name = "user32")]
    extern "system" {
        fn GetClipboardSequenceNumber() -> u32;
    }
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_sequence_number() -> u32 {
    0
}

fn emit_progress(cb: &Option<TransferProgressCallback>, ev: TransferProgressEvent) {
    if let Some(f) = cb {
        f(ev);
    }
}

fn system_time_to_filetime(t: SystemTime) -> u64 {
    let Ok(d) = t.duration_since(UNIX_EPOCH) else {
        return 0;
    };
    d.as_secs()
        .saturating_add(UNIX_TO_FILETIME_EPOCH_SECS)
        .saturating_mul(10_000_000)
        .saturating_add((d.subsec_nanos() / 100) as u64)
}

fn validate_relative_path(rel: &str) -> Result<PathBuf> {
    if rel.is_empty()
        || rel.len() > 1024
        || rel.encode_utf16().count() >= 260
        || rel.contains('\0')
        || rel.contains('\\')
    {
        bail!("invalid transfer relative path");
    }
    let mut out = PathBuf::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            bail!("unsafe path segment in transfer manifest");
        }
        if seg.contains(':') {
            bail!("drive prefix forbidden in transfer manifest");
        }
        let p = Path::new(seg);
        let mut comps = p.components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => out.push(seg),
            _ => bail!("non-normal component in transfer manifest"),
        }
    }
    if out.as_os_str().is_empty() {
        bail!("empty transfer path");
    }
    Ok(out)
}

fn compute_paths_fingerprint(paths: &[PathBuf]) -> [u8; 32] {
    let mut sorted = paths.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    hasher.update(b"iremote-file-fp-v2|");
    for p in &sorted {
        hasher.update(p.to_string_lossy().as_bytes());
        hasher.update(b"|");
        if let Ok(meta) = std::fs::metadata(p) {
            hasher.update(meta.len().to_le_bytes());
            if let Ok(mt) = meta.modified() {
                if let Ok(d) = mt.duration_since(UNIX_EPOCH) {
                    hasher.update(d.as_secs().to_le_bytes());
                    hasher.update(d.subsec_nanos().to_le_bytes());
                }
            }
        }
        hasher.update(b"\n");
    }
    hasher.finalize().into()
}

fn unique_top_name(raw: &str, used: &mut HashSet<String>) -> String {
    let base: String = raw
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'))
        .collect();
    let base = if base.trim().is_empty() || base == "." || base == ".." {
        "file".to_string()
    } else {
        base
    };
    if used.insert(base.to_ascii_lowercase()) {
        return base;
    }
    for i in 2..=9999 {
        let candidate = format!("{base}_{i}");
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format!("{base}_{}", rand::random::<u32>())
}

type OfferManifestBundle = (FileOfferManifest, HashMap<u32, (PathBuf, u64)>);

fn collect_offer_manifest(paths: &[PathBuf]) -> Result<OfferManifestBundle> {
    let mut entries = Vec::new();
    let mut paths_by_index = HashMap::new();
    let mut top_level_names = Vec::new();
    let mut used_top = HashSet::new();
    let mut total_bytes: u64 = 0;

    fn walk(
        abs: &Path,
        rel_prefix: &str,
        entries: &mut Vec<FileOfferEntry>,
        paths_by_index: &mut HashMap<u32, (PathBuf, u64)>,
        total_bytes: &mut u64,
    ) -> Result<()> {
        if entries.len() >= MAX_TRANSFER_ENTRIES {
            bail!("transfer exceeds maximum entry count ({MAX_TRANSFER_ENTRIES})");
        }
        if validate_relative_path(rel_prefix).is_err() {
            warn!("file_transfer skipping invalid/overlong path: {rel_prefix}");
            return Ok(());
        }
        let Ok(meta) = std::fs::symlink_metadata(abs) else {
            warn!("file_transfer skipping unreadable entry: {}", abs.display());
            return Ok(());
        };
        if meta.file_type().is_symlink() {
            return Ok(());
        }
        let ft = meta.modified().map(system_time_to_filetime).unwrap_or(0);
        if meta.is_dir() {
            let rd = match std::fs::read_dir(abs) {
                Ok(rd) => rd,
                Err(err) => {
                    warn!("file_transfer skipping unreadable directory {}: {err}", abs.display());
                    return Ok(());
                }
            };
            let idx = entries.len() as u32;
            entries.push(FileOfferEntry {
                index: idx,
                rel_path: rel_prefix.to_string(),
                is_dir: true,
                size: 0,
                modified_filetime: ft,
            });
            for item in rd {
                let Ok(item) = item else { continue };
                let name = item.file_name().to_string_lossy().to_string();
                if name.is_empty()
                    || name == "."
                    || name == ".."
                    || name.contains('/')
                    || name.contains('\\')
                {
                    continue;
                }
                let child_rel = format!("{rel_prefix}/{name}");
                walk(&item.path(), &child_rel, entries, paths_by_index, total_bytes)?;
            }
        } else if meta.is_file() {
            let idx = entries.len() as u32;
            let sz = meta.len();
            entries.push(FileOfferEntry {
                index: idx,
                rel_path: rel_prefix.to_string(),
                is_dir: false,
                size: sz,
                modified_filetime: ft,
            });
            paths_by_index.insert(idx, (abs.to_path_buf(), sz));
            *total_bytes = total_bytes.saturating_add(sz);
        }
        Ok(())
    }

    for p in paths {
        if !p.exists() {
            continue;
        }
        let raw_name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        let top_name = unique_top_name(&raw_name, &mut used_top);
        top_level_names.push(top_name.clone());
        walk(
            p,
            &top_name,
            &mut entries,
            &mut paths_by_index,
            &mut total_bytes,
        )?;
    }

    if entries.is_empty() {
        bail!("no readable files or directories selected");
    }

    static NEXT_OFFER_SEQ: AtomicU64 = AtomicU64::new(1);
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_else(|_| rand::random::<u64>());
    let seq = NEXT_OFFER_SEQ.fetch_add(1, Ordering::Relaxed) & 0xFFFFF;
    let offer_id = ((ms & 0x0FFF_FFFF_FFFF) << 20) | seq.max(1);

    Ok((
        FileOfferManifest {
            offer_id,
            total_bytes,
            top_level_names,
            entries,
        },
        paths_by_index,
    ))
}

fn summarize_label(names: &[String]) -> String {
    match names.len() {
        0 => "files".to_string(),
        1 => names[0].clone(),
        n => format!("{} (+{})", names[0], n - 1),
    }
}

#[cfg(target_os = "windows")]
pub fn has_clipboard_files() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn IsClipboardFormatAvailable(format: u32) -> i32;
    }
    const CF_HDROP: u32 = 15;
    unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub fn has_clipboard_files() -> bool {
    false
}

/// Read `CF_HDROP` file/folder paths currently placed on the Windows clipboard.
#[cfg(target_os = "windows")]
pub fn read_clipboard_files() -> Option<Vec<PathBuf>> {
    if !has_clipboard_files() {
        return None;
    }
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd_new_owner: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(u_format: u32) -> *mut std::ffi::c_void;
    }
    #[link(name = "shell32")]
    extern "system" {
        fn DragQueryFileW(
            hdrop: *mut std::ffi::c_void,
            i_file: u32,
            lpsz_file: *mut u16,
            cch: u32,
        ) -> u32;
    }
    const CF_HDROP: u32 = 15;

    let mut opened = false;
    for _ in 0..3 {
        if unsafe { OpenClipboard(0) } != 0 {
            opened = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    if !opened {
        return None;
    }

    let mut paths = Vec::new();
    unsafe {
        let hdrop = GetClipboardData(CF_HDROP);
        if !hdrop.is_null() {
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            for idx in 0..count.min(4096) {
                let len = DragQueryFileW(hdrop, idx, std::ptr::null_mut(), 0);
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; (len as usize) + 1];
                let written = DragQueryFileW(hdrop, idx, buf.as_mut_ptr(), buf.len() as u32);
                if written > 0 {
                    let s = String::from_utf16_lossy(&buf[..written as usize]);
                    paths.push(PathBuf::from(s));
                }
            }
        }
        CloseClipboard();
    }

    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn read_clipboard_files() -> Option<Vec<PathBuf>> {
    None
}

impl FileTransferHub {
    pub fn new(
        conn: Connection,
        cb_guard: Arc<Mutex<ClipboardFileGuard>>,
        progress_cb: Option<TransferProgressCallback>,
    ) -> Arc<Self> {
        Self::new_with_gate(conn, cb_guard, progress_cb, ClipboardGate::always_active())
    }

    pub fn new_with_gate(
        conn: Connection,
        cb_guard: Arc<Mutex<ClipboardFileGuard>>,
        progress_cb: Option<TransferProgressCallback>,
        gate: ClipboardGate,
    ) -> Arc<Self> {
        let hub = Arc::new(Self {
            conn,
            rt: tokio::runtime::Handle::current(),
            cb_guard,
            progress_cb,
            gate,
            state: Mutex::new(HubState::default()),
            offer_seq: AtomicU64::new(0),
        });
        register_hub(&hub);
        hub
    }

    fn is_offer_cancelled(&self, offer_id: u64) -> bool {
        let Ok(mut st) = self.state.lock() else {
            return false;
        };
        let now = Instant::now();
        st.cancelled_offers.retain(|_, until| *until > now);
        st.cancelled_offers.contains_key(&offer_id)
    }

    fn mark_offer_cancelled_locked(st: &mut HubState, offer_id: u64) {
        st.cancelled_offers
            .insert(offer_id, Instant::now() + Duration::from_secs(4));
    }

    /// Clean up virtual clipboard & cancel any in-flight pull streams on tunnel disconnect.
    pub fn shutdown(&self) {
        let mut terminal_events: Vec<TransferProgressEvent> = Vec::new();
        let mut inbound_offer_id: Option<u64> = None;
        if let Ok(mut st) = self.state.lock() {
            if let Some(send_b) = st.active_send.take() {
                send_b.cancel_flag.store(true, Ordering::Release);
                terminal_events.push(TransferProgressEvent {
                    transfer_id: send_b.offer_id,
                    direction: "send".to_string(),
                    label: send_b.label,
                    transferred_bytes: send_b.transferred_bytes.min(send_b.total_bytes),
                    total_bytes: send_b.total_bytes,
                    speed_mbps: 0.0,
                    done: true,
                    cancelled: true,
                    error: None,
                });
            }
            if let Some(recv_b) = st.active_recv.take() {
                recv_b.cancel_flag.store(true, Ordering::Release);
                terminal_events.push(TransferProgressEvent {
                    transfer_id: recv_b.offer_id,
                    direction: "recv".to_string(),
                    label: recv_b.label,
                    transferred_bytes: recv_b.transferred_bytes.min(recv_b.total_bytes),
                    total_bytes: recv_b.total_bytes,
                    speed_mbps: 0.0,
                    done: true,
                    cancelled: true,
                    error: None,
                });
            }
            inbound_offer_id = st.inbound.take().map(|i| i.offer_id);
            st.outbound = None;
        }
        for ev in terminal_events {
            emit_progress(&self.progress_cb, ev);
        }
        #[cfg(target_os = "windows")]
        if inbound_offer_id.is_some() {
            clear_virtual_clipboard_if_ours(inbound_offer_id);
        }
    }

    /// Triggered by local `Ctrl+C` watcher: sends ONLY lightweight metadata manifest (`FT_OP_OFFER`).
    /// Zero file bytes are read or transmitted until the remote user manually pastes!
    pub async fn send_file_offer(&self, paths: Vec<PathBuf>) -> Result<()> {
        let my_seq = self.offer_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let (manifest, paths_by_index) =
            tokio::task::spawn_blocking(move || collect_offer_manifest(&paths)).await??;
        // Abort if a newer Ctrl+C superseded this directory walk.
        if self.offer_seq.load(Ordering::Acquire) != my_seq {
            return Ok(());
        }
        let label = summarize_label(&manifest.top_level_names);
        let offer_id = manifest.offer_id;
        let total_bytes = manifest.total_bytes;
        let total_files = paths_by_index.len();

        let manifest_bytes = serde_json::to_vec(&manifest)?;
        if manifest_bytes.len() > MAX_MANIFEST_BYTES {
            bail!("file offer manifest exceeds limit");
        }

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if self.offer_seq.load(Ordering::Acquire) != my_seq {
                return Ok(());
            }
            st.outbound = Some(LocalOfferState {
                offer_id,
                label: label.clone(),
                total_bytes,
                total_files,
                paths_by_index,
            });
            st.cancelled_offers.remove(&offer_id);
        }

        let (mut send, mut recv) = self
            .conn
            .open_bi()
            .await
            .context("failed opening file offer QUIC stream")?;
        send.write_all(&[STREAM_TYPE_FILE_TRANSFER, FT_OP_OFFER])
            .await?;
        send.write_all(&(manifest_bytes.len() as u32).to_be_bytes())
            .await?;
        send.write_all(&manifest_bytes).await?;
        send.finish()?;

        let mut ack = [0u8; 1];
        let ok = matches!(
            tokio::time::timeout(Duration::from_secs(10), recv.read_exact(&mut ack)).await,
            Ok(Ok(())) if ack[0] == 0x01
        );
        if !ok {
            bail!("peer rejected file offer id={offer_id}");
        }
        info!(
            "file_transfer offered metadata id={} entries={} files={} total_bytes={} (0 bytes sent until Paste)",
            offer_id,
            manifest.entries.len(),
            total_files,
            total_bytes
        );
        Ok(())
    }

    /// Dispatch any incoming `STREAM_TYPE_FILE_TRANSFER (0x04)` QUIC stream by sub-opcode.
    pub async fn handle_incoming_stream(
        self: Arc<Self>,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let mut op = [0u8; 1];
        recv.read_exact(&mut op).await?;
        match op[0] {
            FT_OP_OFFER => self.handle_incoming_offer(send, recv).await,
            FT_OP_PULL_FILE => self.handle_incoming_pull(send, recv).await,
            FT_OP_CANCEL => {
                let mut id_buf = [0u8; 8];
                recv.read_exact(&mut id_buf).await?;
                let offer_id = u64::from_be_bytes(id_buf);
                self.apply_remote_cancel(offer_id);
                let _ = send.write_all(&[0x01]).await;
                let _ = send.finish();
                Ok(())
            }
            other => {
                let _ = send.write_all(&[0x00]).await;
                let _ = send.finish();
                bail!("unsupported file transfer opcode 0x{other:02x}");
            }
        }
    }

    async fn handle_incoming_offer(
        self: Arc<Self>,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let mut len_buf = [0u8; 4];
        recv.read_exact(&mut len_buf).await?;
        let mlen = u32::from_be_bytes(len_buf) as usize;
        if mlen == 0 || mlen > MAX_MANIFEST_BYTES {
            let _ = send.write_all(&[0x00]).await;
            let _ = send.finish();
            bail!("invalid file offer manifest length: {mlen}");
        }
        let mut mbytes = vec![0u8; mlen];
        recv.read_exact(&mut mbytes).await?;
        let manifest: FileOfferManifest = serde_json::from_slice(&mbytes)?;

        if manifest.entries.is_empty() || manifest.entries.len() > MAX_TRANSFER_ENTRIES {
            let _ = send.write_all(&[0x00]).await;
            let _ = send.finish();
            bail!("invalid file offer entry count");
        }

        let mut total_files = 0usize;
        #[cfg(target_os = "windows")]
        let mut virtual_entries = Vec::with_capacity(manifest.entries.len());

        for entry in &manifest.entries {
            let _ = validate_relative_path(&entry.rel_path)?;
            if !entry.is_dir {
                total_files += 1;
            }
            #[cfg(target_os = "windows")]
            virtual_entries.push(VirtualFileEntry {
                index: entry.index,
                rel_path: entry.rel_path.clone(),
                is_dir: entry.is_dir,
                size: entry.size,
                modified_filetime: entry.modified_filetime,
            });
        }
        for top in &manifest.top_level_names {
            let _ = validate_relative_path(top)?;
        }

        let label = summarize_label(&manifest.top_level_names);
        let offer_id = manifest.offer_id;

        // Multi-tab safety: if this Client tab is currently in the background, acknowledge cleanly
        // WITHOUT overwriting the active tab's or local user's Windows OLE clipboard.
        if !self.gate.is_active() {
            let _ = send.write_all(&[0x01]).await;
            let _ = send.finish();
            return Ok(());
        }

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.inbound = Some(RemoteOfferState {
                offer_id,
                label: label.clone(),
                total_bytes: manifest.total_bytes,
                total_files,
            });
            st.cancelled_offers.remove(&offer_id);
        }

        #[cfg(target_os = "windows")]
        {
            let hub_for_pull = Arc::clone(&self);
            let hub_for_cancel = Arc::clone(&self);
            let req = VirtualOfferRequest {
                offer_id,
                entries: virtual_entries,
                pull_opener: Arc::new(move |oid, idx| hub_for_pull.open_pull_stream_blocking(oid, idx)),
                is_cancelled: Arc::new(move |oid| hub_for_cancel.is_offer_cancelled(oid)),
            };
            match tokio::task::spawn_blocking(move || publish_virtual_file_offer(req)).await {
                Ok(Ok(seq)) => {
                    let mut guard = self.cb_guard.lock().unwrap_or_else(|e| e.into_inner());
                    guard.last_written_seq = Some(seq);
                    guard.last_fp = None;
                }
                Ok(Err(err)) => {
                    warn!("file_transfer virtual clipboard publish failed: {err:#}");
                    let _ = send.write_all(&[0x00]).await;
                    let _ = send.finish();
                    return Err(err);
                }
                Err(e) => {
                    let _ = send.write_all(&[0x00]).await;
                    let _ = send.finish();
                    bail!("virtual clipboard worker join error: {e}");
                }
            }
        }

        let _ = send.write_all(&[0x01]).await;
        let _ = send.finish();
        info!(
            "file_transfer virtual offer ready on clipboard id={} label='{}' files={} total_bytes={}",
            offer_id, label, total_files, manifest.total_bytes
        );
        Ok(())
    }

    /// Sender-side handler: streams requested file directly from local disk when remote user manually Pastes.
    async fn handle_incoming_pull(
        self: Arc<Self>,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let mut hdr = [0u8; 12];
        recv.read_exact(&mut hdr).await?;
        let offer_id = u64::from_be_bytes(hdr[0..8].try_into().unwrap());
        let entry_index = u32::from_be_bytes(hdr[8..12].try_into().unwrap());

        if self.is_offer_cancelled(offer_id) {
            let _ = send.write_all(&[0x00]).await;
            let _ = send.finish();
            return Ok(());
        }

        let lookup: Result<(PathBuf, u64, Arc<AtomicBool>, String, u64)> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let found = match st.outbound.as_ref() {
                None => Err(anyhow::anyhow!("no local file offer for pull id={offer_id}")),
                Some(offer) if offer.offer_id != offer_id => {
                    Err(anyhow::anyhow!("stale pull offer_id={offer_id}"))
                }
                Some(offer) => match offer.paths_by_index.get(&entry_index).cloned() {
                    Some((p, sz)) => Ok((
                        p,
                        sz,
                        offer.label.clone(),
                        offer.total_bytes,
                        offer.total_files.max(1),
                    )),
                    None => Err(anyhow::anyhow!(
                        "unknown file index={entry_index} for offer_id={offer_id}"
                    )),
                },
            };
            match found {
                Ok((p, sz, offer_label, offer_total, offer_files)) => {
                    let batch = st.active_send.get_or_insert_with(|| ActiveBatchProgress {
                        offer_id,
                        direction: "send",
                        label: offer_label.clone(),
                        total_bytes: offer_total,
                        total_files: offer_files,
                        transferred_bytes: 0,
                        completed_files: HashSet::new(),
                        started: Instant::now(),
                        last_emit: None,
                        cancel_flag: Arc::new(AtomicBool::new(false)),
                    });
                    if batch.offer_id != offer_id || batch.cancel_flag.load(Ordering::Acquire) {
                        *batch = ActiveBatchProgress {
                            offer_id,
                            direction: "send",
                            label: offer_label.clone(),
                            total_bytes: offer_total,
                            total_files: offer_files,
                            transferred_bytes: 0,
                            completed_files: HashSet::new(),
                            started: Instant::now(),
                            last_emit: None,
                            cancel_flag: Arc::new(AtomicBool::new(false)),
                        };
                    }
                    Ok((p, sz, batch.cancel_flag.clone(), offer_label, offer_total))
                }
                Err(e) => Err(e),
            }
        };
        let (abs_path, expected_size, cancel_flag, label, total_bytes) = match lookup {
            Ok(v) => v,
            Err(err) => {
                let _ = send.write_all(&[0x00]).await;
                let _ = send.finish();
                return Err(err);
            }
        };

        let mut file = match tokio::fs::File::open(&abs_path).await {
            Ok(f) => f,
            Err(err) => {
                warn!("file_transfer pull failed opening {}: {err}", abs_path.display());
                let _ = send.write_all(&[0x00]).await;
                let _ = send.finish();
                if let Ok(mut st) = self.state.lock() {
                    Self::mark_offer_cancelled_locked(&mut st, offer_id);
                    st.active_send = None;
                }
                emit_progress(
                    &self.progress_cb,
                    TransferProgressEvent {
                        transfer_id: offer_id,
                        direction: "send".to_string(),
                        label,
                        transferred_bytes: 0,
                        total_bytes,
                        speed_mbps: 0.0,
                        done: true,
                        cancelled: false,
                        error: Some("Cannot read source file.".to_string()),
                    },
                );
                return Err(err.into());
            }
        };

        // Clamp advertised pull size to current file length so a file that shrank between
        // Ctrl+C and Ctrl+V never triggers an unexpected-EOF paste abort on the receiver.
        let send_size = file
            .metadata()
            .await
            .map(|m| m.len().min(expected_size))
            .unwrap_or(expected_size);

        // Emit initial progress right when paste begins.
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref b) = st.active_send {
                if b.transferred_bytes == 0 {
                    emit_progress(
                        &self.progress_cb,
                        TransferProgressEvent {
                            transfer_id: offer_id,
                            direction: "send".to_string(),
                            label: label.clone(),
                            transferred_bytes: 0,
                            total_bytes,
                            speed_mbps: 0.0,
                            done: false,
                            cancelled: false,
                            error: None,
                        },
                    );
                }
            }
        }

        let mut resp_hdr = [0u8; 9];
        resp_hdr[0] = 0x01;
        resp_hdr[1..9].copy_from_slice(&send_size.to_be_bytes());
        if let Err(err) = send.write_all(&resp_hdr).await {
            if let Ok(mut st) = self.state.lock() {
                st.active_send = None;
            }
            emit_progress(
                &self.progress_cb,
                TransferProgressEvent {
                    transfer_id: offer_id,
                    direction: "send".to_string(),
                    label,
                    transferred_bytes: 0,
                    total_bytes,
                    speed_mbps: 0.0,
                    done: true,
                    cancelled: false,
                    error: Some("File transfer interrupted.".to_string()),
                },
            );
            return Err(err.into());
        }

        let mut buf = vec![0u8; IO_CHUNK_BYTES];
        let mut remaining = send_size;
        while remaining > 0 {
            if cancel_flag.load(Ordering::Acquire) || self.is_offer_cancelled(offer_id) {
                let _ = send.reset(0u32.into());
                info!("file_transfer send cancelled mid-stream offer_id={offer_id} idx={entry_index}");
                return Ok(());
            }
            let want = (remaining as usize).min(buf.len());
            let n = match file.read(&mut buf[..want]).await {
                Ok(n) => n,
                Err(err) => {
                    let _ = send.reset(0u32.into());
                    if let Ok(mut st) = self.state.lock() {
                        st.active_send = None;
                    }
                    emit_progress(
                        &self.progress_cb,
                        TransferProgressEvent {
                            transfer_id: offer_id,
                            direction: "send".to_string(),
                            label,
                            transferred_bytes: 0,
                            total_bytes,
                            speed_mbps: 0.0,
                            done: true,
                            cancelled: false,
                            error: Some("Error reading file during transfer.".to_string()),
                        },
                    );
                    return Err(err.into());
                }
            };
            if n == 0 {
                break;
            }
            if let Err(err) = send.write_all(&buf[..n]).await {
                if cancel_flag.load(Ordering::Acquire) || self.is_offer_cancelled(offer_id) {
                    return Ok(());
                }
                if let Ok(mut st) = self.state.lock() {
                    st.active_send = None;
                }
                emit_progress(
                    &self.progress_cb,
                    TransferProgressEvent {
                        transfer_id: offer_id,
                        direction: "send".to_string(),
                        label,
                        transferred_bytes: 0,
                        total_bytes,
                        speed_mbps: 0.0,
                        done: true,
                        cancelled: false,
                        error: Some("File transfer interrupted.".to_string()),
                    },
                );
                return Err(err.into());
            }
            remaining = remaining.saturating_sub(n as u64);

            let maybe_ev = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(ref mut b) = st.active_send {
                    b.transferred_bytes = b.transferred_bytes.saturating_add(n as u64);
                    if b.last_emit
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(180))
                    {
                        b.last_emit = Some(Instant::now());
                        let secs = b.started.elapsed().as_secs_f64().max(0.001);
                        let mbps = (b.transferred_bytes as f64 / (1024.0 * 1024.0)) / secs;
                        Some(TransferProgressEvent {
                            transfer_id: offer_id,
                            direction: "send".to_string(),
                            label: b.label.clone(),
                            transferred_bytes: b.transferred_bytes.min(b.total_bytes),
                            total_bytes: b.total_bytes,
                            speed_mbps: mbps,
                            done: false,
                            cancelled: false,
                            error: None,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(ev) = maybe_ev {
                emit_progress(&self.progress_cb, ev);
            }
        }

        let _ = send.finish();

        // Mark this file completed; emit batch done ONLY when all files in the batch finish.
        let done_ev = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut completed_batch = None;
            if let Some(ref mut b) = st.active_send {
                if b.offer_id == offer_id && !b.cancel_flag.load(Ordering::Acquire) {
                    b.completed_files.insert(entry_index);
                    if b.completed_files.len() >= b.total_files {
                        let secs = b.started.elapsed().as_secs_f64().max(0.001);
                        let mbps = (b.transferred_bytes as f64 / (1024.0 * 1024.0)) / secs;
                        completed_batch = Some(TransferProgressEvent {
                            transfer_id: offer_id,
                            direction: "send".to_string(),
                            label: b.label.clone(),
                            transferred_bytes: b.total_bytes,
                            total_bytes: b.total_bytes,
                            speed_mbps: mbps,
                            done: true,
                            cancelled: false,
                            error: None,
                        });
                    }
                }
            }
            if completed_batch.is_some() {
                st.active_send = None;
            }
            completed_batch
        };
        if let Some(ev) = done_ev {
            info!(
                "file_transfer send complete id={} bytes={} speed={:.1} MB/s",
                ev.transfer_id, ev.transferred_bytes, ev.speed_mbps
            );
            emit_progress(&self.progress_cb, ev);
        }
        Ok(())
    }

    /// Receiver-side hook called lazily from Windows Explorer's `IStream::Read()` ONLY when user manually pastes!
    #[cfg(target_os = "windows")]
    fn open_pull_stream_blocking(
        self: &Arc<Self>,
        offer_id: u64,
        entry_index: u32,
    ) -> Result<PullStreamHandle> {
        if self.is_offer_cancelled(offer_id) {
            bail!("transfer was cancelled");
        }
        if self.conn.close_reason().is_some() {
            bail!("tunnel disconnected");
        }

        let (cancel_flag, label, total_bytes) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ref offer) = st.inbound else {
                bail!("no active remote file offer");
            };
            if offer.offer_id != offer_id {
                bail!("stale remote file offer");
            }
            let offer_label = offer.label.clone();
            let offer_total = offer.total_bytes;
            let offer_files = offer.total_files.max(1);

            let batch = st.active_recv.get_or_insert_with(|| ActiveBatchProgress {
                offer_id,
                direction: "recv",
                label: offer_label.clone(),
                total_bytes: offer_total,
                total_files: offer_files,
                transferred_bytes: 0,
                completed_files: HashSet::new(),
                started: Instant::now(),
                last_emit: None,
                cancel_flag: Arc::new(AtomicBool::new(false)),
            });
            if batch.offer_id != offer_id || batch.cancel_flag.load(Ordering::Acquire) {
                *batch = ActiveBatchProgress {
                    offer_id,
                    direction: "recv",
                    label: offer_label.clone(),
                    total_bytes: offer_total,
                    total_files: offer_files,
                    transferred_bytes: 0,
                    completed_files: HashSet::new(),
                    started: Instant::now(),
                    last_emit: None,
                    cancel_flag: Arc::new(AtomicBool::new(false)),
                };
            }
            (batch.cancel_flag.clone(), offer_label, offer_total)
        };

        // Bounded 8-chunk channel (~4 MB RAM max even for multi-GB files) with backpressure straight to QUIC!
        let (tx, rx) = std::sync::mpsc::sync_channel::<PullChunk>(8);
        let hub = Arc::clone(self);
        let cancel_for_task = cancel_flag.clone();

        self.rt.spawn(async move {
            let pull_res: Result<()> = async {
                let (mut send, mut recv) = hub
                    .conn
                    .open_bi()
                    .await
                    .context("failed opening pull QUIC stream")?;
                let mut req = [0u8; 14];
                req[0] = STREAM_TYPE_FILE_TRANSFER;
                req[1] = FT_OP_PULL_FILE;
                req[2..10].copy_from_slice(&offer_id.to_be_bytes());
                req[10..14].copy_from_slice(&entry_index.to_be_bytes());
                send.write_all(&req).await?;
                send.finish()?;

                let mut ack = [0u8; 1];
                recv.read_exact(&mut ack).await?;
                if ack[0] != 0x01 {
                    bail!("sender rejected pull request offer_id={offer_id} idx={entry_index}");
                }
                let mut sz_buf = [0u8; 8];
                recv.read_exact(&mut sz_buf).await?;
                let file_size = u64::from_be_bytes(sz_buf);

                {
                    let st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(ref b) = st.active_recv {
                        if b.transferred_bytes == 0 {
                            emit_progress(
                                &hub.progress_cb,
                                TransferProgressEvent {
                                    transfer_id: offer_id,
                                    direction: "recv".to_string(),
                                    label: label.clone(),
                                    transferred_bytes: 0,
                                    total_bytes,
                                    speed_mbps: 0.0,
                                    done: false,
                                    cancelled: false,
                                    error: None,
                                },
                            );
                        }
                    }
                }

                let mut remaining = file_size;
                while remaining > 0 {
                    if cancel_for_task.load(Ordering::Acquire) || hub.is_offer_cancelled(offer_id) {
                        let _ = recv.stop(0u32.into());
                        let _ = tx.try_send(PullChunk::Aborted);
                        return Ok(());
                    }
                    let want = (remaining as usize).min(IO_CHUNK_BYTES);
                    let mut chunk = vec![0u8; want];
                    let n = match recv.read(&mut chunk).await? {
                        Some(n) if n > 0 => n,
                        _ => bail!("unexpected EOF during pull offer_id={offer_id} idx={entry_index}"),
                    };
                    chunk.truncate(n);
                    remaining = remaining.saturating_sub(n as u64);

                    // Deliver chunk to Explorer's IStream::Read on blocking pool while honoring cancellation
                    // immediately so UI Cancel never stalls waiting on a full sync_channel.
                    let tx_send = tx.clone();
                    let cancel_send = cancel_for_task.clone();
                    let send_ok = tokio::task::spawn_blocking(move || {
                        let mut item = PullChunk::Data(chunk);
                        loop {
                            if cancel_send.load(Ordering::Acquire) {
                                return false;
                            }
                            match tx_send.try_send(item) {
                                Ok(()) => return true,
                                Err(std::sync::mpsc::TrySendError::Full(returned)) => {
                                    item = returned;
                                    std::thread::sleep(Duration::from_millis(15));
                                }
                                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                                    return false;
                                }
                            }
                        }
                    })
                    .await
                    .unwrap_or(false);
                    if !send_ok {
                        let _ = recv.stop(0u32.into());
                        return Ok(());
                    }

                    let maybe_ev = {
                        let mut st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(ref mut b) = st.active_recv {
                            b.transferred_bytes = b.transferred_bytes.saturating_add(n as u64);
                            if b.last_emit
                                .is_none_or(|t| t.elapsed() >= Duration::from_millis(180))
                            {
                                b.last_emit = Some(Instant::now());
                                let secs = b.started.elapsed().as_secs_f64().max(0.001);
                                let mbps = (b.transferred_bytes as f64 / (1024.0 * 1024.0)) / secs;
                                Some(TransferProgressEvent {
                                    transfer_id: offer_id,
                                    direction: "recv".to_string(),
                                    label: b.label.clone(),
                                    transferred_bytes: b.transferred_bytes.min(b.total_bytes),
                                    total_bytes: b.total_bytes,
                                    speed_mbps: mbps,
                                    done: false,
                                    cancelled: false,
                                    error: None,
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(ev) = maybe_ev {
                        emit_progress(&hub.progress_cb, ev);
                    }
                }

                    let tx_eof = tx.clone();
                    let cancel_eof = cancel_for_task.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let mut item = PullChunk::Eof;
                        for _ in 0..40 {
                            if cancel_eof.load(Ordering::Acquire) {
                                break;
                            }
                            match tx_eof.try_send(item) {
                                Ok(()) => break,
                                Err(std::sync::mpsc::TrySendError::Full(returned)) => {
                                    item = returned;
                                    std::thread::sleep(Duration::from_millis(15));
                                }
                                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
                            }
                        }
                    })
                    .await;

                let done_ev = {
                    let mut st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
                    let mut completed_batch = None;
                    if let Some(ref mut b) = st.active_recv {
                        if b.offer_id == offer_id && !b.cancel_flag.load(Ordering::Acquire) {
                            b.completed_files.insert(entry_index);
                            if b.completed_files.len() >= b.total_files {
                                let secs = b.started.elapsed().as_secs_f64().max(0.001);
                                let mbps = (b.transferred_bytes as f64 / (1024.0 * 1024.0)) / secs;
                                completed_batch = Some(TransferProgressEvent {
                                    transfer_id: offer_id,
                                    direction: "recv".to_string(),
                                    label: b.label.clone(),
                                    transferred_bytes: b.total_bytes,
                                    total_bytes: b.total_bytes,
                                    speed_mbps: mbps,
                                    done: true,
                                    cancelled: false,
                                    error: None,
                                });
                            }
                        }
                    }
                    if completed_batch.is_some() {
                        st.active_recv = None;
                    }
                    completed_batch
                };
                if let Some(ev) = done_ev {
                    info!(
                        "file_transfer recv complete id={} bytes={} speed={:.1} MB/s",
                        ev.transfer_id, ev.transferred_bytes, ev.speed_mbps
                    );
                    emit_progress(&hub.progress_cb, ev);
                }
                Ok(())
            }
            .await;

            if let Err(err) = pull_res {
                let was_cancelled =
                    cancel_for_task.load(Ordering::Acquire) || hub.is_offer_cancelled(offer_id);
                let _ = tx.try_send(PullChunk::Aborted);
                if !was_cancelled {
                    warn!("file_transfer recv pull failed offer_id={offer_id}: {err:#}");
                    if let Ok(mut st) = hub.state.lock() {
                        st.active_recv = None;
                    }
                    emit_progress(
                        &hub.progress_cb,
                        TransferProgressEvent {
                            transfer_id: offer_id,
                            direction: "recv".to_string(),
                            label,
                            transferred_bytes: 0,
                            total_bytes,
                            speed_mbps: 0.0,
                            done: true,
                            cancelled: false,
                            error: Some("File transfer interrupted.".to_string()),
                        },
                    );
                }
            }
        });

        let hub_for_explorer_cancel = Arc::clone(self);
        let on_explorer_cancel: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let rt = hub_for_explorer_cancel.rt.clone();
            let h = Arc::clone(&hub_for_explorer_cancel);
            rt.spawn(async move {
                let _ = h.cancel_local_and_notify().await;
            });
        });

        Ok(PullStreamHandle {
            rx,
            cancelled: cancel_flag,
            on_explorer_cancel,
        })
    }

    fn apply_remote_cancel(&self, offer_id: u64) {
        let mut events = Vec::new();
        if let Ok(mut st) = self.state.lock() {
            Self::mark_offer_cancelled_locked(&mut st, offer_id);
            if let Some(b) = st.active_send.take() {
                if b.offer_id == offer_id || offer_id == 0 {
                    b.cancel_flag.store(true, Ordering::Release);
                    events.push(TransferProgressEvent {
                        transfer_id: b.offer_id,
                        direction: b.direction.to_string(),
                        label: b.label,
                        transferred_bytes: b.transferred_bytes.min(b.total_bytes),
                        total_bytes: b.total_bytes,
                        speed_mbps: 0.0,
                        done: true,
                        cancelled: true,
                        error: None,
                    });
                } else {
                    st.active_send = Some(b);
                }
            }
            if let Some(b) = st.active_recv.take() {
                if b.offer_id == offer_id || offer_id == 0 {
                    b.cancel_flag.store(true, Ordering::Release);
                    events.push(TransferProgressEvent {
                        transfer_id: b.offer_id,
                        direction: b.direction.to_string(),
                        label: b.label,
                        transferred_bytes: b.transferred_bytes.min(b.total_bytes),
                        total_bytes: b.total_bytes,
                        speed_mbps: 0.0,
                        done: true,
                        cancelled: true,
                        error: None,
                    });
                } else {
                    st.active_recv = Some(b);
                }
            }
        }
        for ev in events {
            info!("file_transfer cancelled by peer offer_id={}", ev.transfer_id);
            emit_progress(&self.progress_cb, ev);
        }
    }

    /// Cancel local active send/recv transfer immediately and send `FT_OP_CANCEL` over QUIC to peer.
    pub async fn cancel_local_and_notify(&self) -> bool {
        let mut cancelled_ids = Vec::new();
        let mut events = Vec::new();
        if let Ok(mut st) = self.state.lock() {
            if let Some(b) = st.active_send.take() {
                b.cancel_flag.store(true, Ordering::Release);
                Self::mark_offer_cancelled_locked(&mut st, b.offer_id);
                cancelled_ids.push(b.offer_id);
                events.push(TransferProgressEvent {
                    transfer_id: b.offer_id,
                    direction: b.direction.to_string(),
                    label: b.label,
                    transferred_bytes: b.transferred_bytes.min(b.total_bytes),
                    total_bytes: b.total_bytes,
                    speed_mbps: 0.0,
                    done: true,
                    cancelled: true,
                    error: None,
                });
            }
            if let Some(b) = st.active_recv.take() {
                b.cancel_flag.store(true, Ordering::Release);
                Self::mark_offer_cancelled_locked(&mut st, b.offer_id);
                if !cancelled_ids.contains(&b.offer_id) {
                    cancelled_ids.push(b.offer_id);
                }
                events.push(TransferProgressEvent {
                    transfer_id: b.offer_id,
                    direction: b.direction.to_string(),
                    label: b.label,
                    transferred_bytes: b.transferred_bytes.min(b.total_bytes),
                    total_bytes: b.total_bytes,
                    speed_mbps: 0.0,
                    done: true,
                    cancelled: true,
                    error: None,
                });
            }
        }

        for ev in events {
            info!("file_transfer cancelled locally offer_id={}", ev.transfer_id);
            emit_progress(&self.progress_cb, ev);
        }

        for oid in &cancelled_ids {
            if let Ok((mut send, mut recv)) = self.conn.open_bi().await {
                let mut msg = [0u8; 10];
                msg[0] = STREAM_TYPE_FILE_TRANSFER;
                msg[1] = FT_OP_CANCEL;
                msg[2..10].copy_from_slice(&oid.to_be_bytes());
                if send.write_all(&msg).await.is_ok() {
                    let _ = send.finish();
                    let mut ack = [0u8; 1];
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        recv.read_exact(&mut ack),
                    )
                    .await;
                }
            }
        }

        !cancelled_ids.is_empty()
    }
}

/// Watches local Windows `CF_HDROP` clipboard using `GetClipboardSequenceNumber()` (zero idle OpenClipboard lock contention!)
/// and sends ONLY lightweight metadata offers (`FT_OP_OFFER`) on `Ctrl+C` — zero bytes are transmitted until manual Paste!
pub async fn run_file_clipboard_watcher(hub: Arc<FileTransferHub>) {
    let mut last_seen_seq = get_clipboard_sequence_number();
    if hub.gate.is_active() {
        if let Ok(Some(initial)) = tokio::task::spawn_blocking(read_clipboard_files).await {
            let fp = tokio::task::spawn_blocking(move || compute_paths_fingerprint(&initial))
                .await
                .unwrap_or_default();
            hub.cb_guard.lock().unwrap_or_else(|e| e.into_inner()).last_fp = Some(fp);
        }
    }

    let mut seen_epoch = hub.gate.epoch();
    let mut was_active = hub.gate.is_active();
    let mut interval = tokio::time::interval(Duration::from_millis(200));
    loop {
        interval.tick().await;
        if hub.conn.close_reason().is_some() {
            break;
        }
        let active_now = hub.gate.is_active();
        if !active_now {
            was_active = false;
            continue;
        }
        let epoch_now = hub.gate.epoch();
        let switched_in = !was_active || epoch_now != seen_epoch;
        was_active = true;
        seen_epoch = epoch_now;

        let cur_seq = get_clipboard_sequence_number();
        if !switched_in && cur_seq != 0 && cur_seq == last_seen_seq {
            continue;
        }

        {
            let guard = hub.cb_guard.lock().unwrap_or_else(|e| e.into_inner());
            if cur_seq != 0 && guard.last_written_seq == Some(cur_seq) {
                last_seen_seq = cur_seq;
                continue;
            }
        }

        let (has_files, paths_opt) = tokio::task::spawn_blocking(|| {
            if !has_clipboard_files() {
                (false, None)
            } else {
                (true, read_clipboard_files())
            }
        })
        .await
        .unwrap_or((true, None));

        if !has_files {
            last_seen_seq = cur_seq;
            let mut guard = hub.cb_guard.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_fp = None;
            continue;
        }
        let Some(paths) = paths_opt else {
            // Clipboard temporarily locked by Explorer/source app -> keep old last_seen_seq to retry next tick!
            if switched_in {
                was_active = false;
            }
            continue;
        };
        last_seen_seq = cur_seq;

        let paths_for_fp = paths.clone();
        let fp = tokio::task::spawn_blocking(move || compute_paths_fingerprint(&paths_for_fp))
            .await
            .unwrap_or_default();
        {
            let mut guard = hub.cb_guard.lock().unwrap_or_else(|e| e.into_inner());
            if guard.last_fp == Some(fp) {
                continue;
            }
            guard.last_fp = Some(fp);
        }

        let hub_clone = Arc::clone(&hub);
        tokio::spawn(async move {
            if let Err(err) = hub_clone.send_file_offer(paths).await {
                warn!("file_transfer send_file_offer failed: {err:#}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_relative_paths_and_collects_offer_manifest() {
        assert!(validate_relative_path("report.pdf").is_ok());
        assert!(validate_relative_path("folder/sub/video.mp4").is_ok());
        assert!(validate_relative_path("../evil.exe").is_err());
        assert!(validate_relative_path("a/../../b").is_err());
        assert!(validate_relative_path(r"a\b").is_err());
        assert!(validate_relative_path("C:/Windows/win.ini").is_err());
        assert!(validate_relative_path("/etc/passwd").is_err());

        let tmp = std::env::temp_dir().join(format!("iremote-ft-test-{}", rand::random::<u64>()));
        let sub = tmp.join("docs");
        std::fs::create_dir_all(&sub).unwrap();
        let f1 = sub.join("a.txt");
        let f2 = tmp.join("b.bin");
        std::fs::write(&f1, b"hello world").unwrap();
        std::fs::write(&f2, vec![7u8; 4096]).unwrap();

        let (manifest, by_idx) = collect_offer_manifest(&[sub.clone(), f2.clone()]).unwrap();
        assert_eq!(manifest.top_level_names, vec!["docs", "b.bin"]);
        assert_eq!(manifest.entries.len(), 3); // docs (dir), docs/a.txt, b.bin
        assert_eq!(by_idx.len(), 2);
        assert_eq!(manifest.total_bytes, 11 + 4096);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
