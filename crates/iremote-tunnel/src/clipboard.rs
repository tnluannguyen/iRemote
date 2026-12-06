use anyhow::Result;
use iremote_proto::ClipboardSyncMessage;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{debug, info};

const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;

/// Shared multi-tab clipboard coordinator for the PC Client (`iRemote`).
/// Ensures ONLY the currently visible/focused session tab reads or writes the OS clipboard,
/// eliminating `OpenClipboard` contention, cross-tab overwrite races, and unintended background uploads.
#[derive(Clone, Default)]
pub struct ClipboardGateController {
    active_id: Arc<AtomicU64>,
    switch_epoch: Arc<AtomicU64>,
}

impl ClipboardGateController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a per-session gate token bound to `session_id` (`> 0`).
    pub fn for_session(&self, session_id: u64) -> ClipboardGate {
        ClipboardGate {
            active_id: Arc::clone(&self.active_id),
            switch_epoch: Arc::clone(&self.switch_epoch),
            my_id: session_id,
        }
    }

    /// Switch clipboard ownership to `session_id` (`0` = Home / no active remote tab).
    pub fn set_active(&self, session_id: u64) {
        self.active_id.store(session_id, Ordering::Release);
        self.switch_epoch.fetch_add(1, Ordering::AcqRel);
    }
}

/// Per-session view of `ClipboardGateController`.
/// `my_id == 0` denotes Host / single-session mode (always active).
#[derive(Clone)]
pub struct ClipboardGate {
    active_id: Arc<AtomicU64>,
    switch_epoch: Arc<AtomicU64>,
    my_id: u64,
}

impl ClipboardGate {
    pub fn always_active() -> Self {
        Self {
            active_id: Arc::new(AtomicU64::new(0)),
            switch_epoch: Arc::new(AtomicU64::new(0)),
            my_id: 0,
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.my_id == 0 || self.active_id.load(Ordering::Acquire) == self.my_id
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.switch_epoch.load(Ordering::Acquire)
    }
}

fn hash_text(s: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    h.finalize().into()
}

/// Backward-compatible single-session/Host clipboard sync entrypoint.
pub async fn run_clipboard_stream(
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
) -> Result<()> {
    run_clipboard_stream_gated(send, recv, ClipboardGate::always_active()).await
}

/// Runs a bidirectional clipboard synchronization loop over an authenticated QUIC stream.
/// Uses `GetClipboardSequenceNumber()` + SHA-256 deduplication + `ClipboardGate` so idle/background
/// tabs never call `OpenClipboard`, never clobber the active tab's clipboard, and seamlessly push
/// current local text to the newly focused tab on tab switch.
pub async fn run_clipboard_stream_gated(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    gate: ClipboardGate,
) -> Result<()> {
    info!("bidirectional clipboard sync channel active");
    let last_hash: Arc<Mutex<Option<[u8; 32]>>> = Arc::new(Mutex::new(None));
    let last_seq = Arc::new(AtomicU32::new(
        crate::file_transfer::get_clipboard_sequence_number(),
    ));

    // Seed initial local clipboard hash so connecting doesn't spam stale clipboard text.
    if gate.is_active() && !crate::file_transfer::has_clipboard_files() {
        let initial_hash = tokio::task::spawn_blocking(|| {
            arboard::Clipboard::new()
                .ok()
                .and_then(|mut cb| cb.get_text().ok())
                .map(|initial| hash_text(&initial))
        })
        .await
        .ok()
        .flatten();
        if let Some(h) = initial_hash {
            *last_hash.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
        }
    }

    let rx_hash = last_hash.clone();
    let rx_seq = last_seq.clone();
    let rx_gate = gate.clone();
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
            // Background/inactive tab MUST NOT overwrite the active tab's or local OS clipboard.
            if !rx_gate.is_active() {
                continue;
            }
            let digest = hash_text(&msg.text);
            let text_clone = msg.text;
            let gate_check = rx_gate.clone();
            let prev_hash = {
                let mut g = rx_hash.lock().unwrap_or_else(|e| e.into_inner());
                let prev = *g;
                *g = Some(digest);
                prev
            };
            let (applied, seq_after) = tokio::task::spawn_blocking(move || {
                if !gate_check.is_active() {
                    return (false, 0);
                }
                let ok = arboard::Clipboard::new()
                    .and_then(|mut cb| cb.set_text(text_clone))
                    .is_ok();
                (ok, crate::file_transfer::get_clipboard_sequence_number())
            })
            .await
            .unwrap_or((false, 0));
            if applied {
                if seq_after != 0 {
                    rx_seq.store(seq_after, Ordering::Relaxed);
                }
                debug!("applied remote clipboard seq={}", msg.seq);
            } else {
                *rx_hash.lock().expect("clipboard hash lock") = prev_hash;
            }
        }
    });

    let tx_hash = last_hash.clone();
    let mut seq: u64 = 1;
    let mut seen_epoch = gate.epoch();
    let mut was_active = gate.is_active();
    let mut interval = tokio::time::interval(Duration::from_millis(200));
    loop {
        interval.tick().await;
        if rx_task.is_finished() {
            break;
        }
        let active_now = gate.is_active();
        if !active_now {
            was_active = false;
            continue;
        }
        let epoch_now = gate.epoch();
        let switched_in = !was_active || epoch_now != seen_epoch;
        was_active = true;
        seen_epoch = epoch_now;

        let cur_seq = crate::file_transfer::get_clipboard_sequence_number();
        if !switched_in && cur_seq != 0 && cur_seq == last_seq.load(Ordering::Relaxed) {
            continue;
        }
        // When OS clipboard holds CF_HDROP files, let `file_transfer` handle it cleanly without clobbering text.
        if crate::file_transfer::has_clipboard_files() {
            if cur_seq != 0 {
                last_seq.store(cur_seq, Ordering::Relaxed);
            }
            continue;
        }
        let read_res = tokio::task::spawn_blocking(|| {
            arboard::Clipboard::new().and_then(|mut cb| cb.get_text())
        })
        .await;

        let text = match read_res {
            Ok(Ok(t)) => {
                if cur_seq != 0 {
                    last_seq.store(cur_seq, Ordering::Relaxed);
                }
                t
            }
            Ok(Err(arboard::Error::ClipboardOccupied)) => {
                // Transient lock held by source app -> retry on next tick without losing Ctrl+C!
                if switched_in {
                    // Force retry on next tick
                    was_active = false;
                }
                continue;
            }
            _ => {
                if cur_seq != 0 {
                    last_seq.store(cur_seq, Ordering::Relaxed);
                }
                continue;
            }
        };
        if text.is_empty() || text.len() > MAX_CLIPBOARD_BYTES {
            continue;
        }
        let digest = hash_text(&text);
        {
            let guard = tx_hash.lock().expect("clipboard hash lock");
            if *guard == Some(digest) {
                continue;
            }
        }

        let msg = ClipboardSyncMessage { seq, text };
        let Ok(bytes) = serde_json::to_vec(&msg) else {
            continue;
        };
        if bytes.len() > MAX_CLIPBOARD_BYTES {
            continue;
        }
        {
            let mut guard = tx_hash.lock().expect("clipboard hash lock");
            if *guard == Some(digest) {
                continue;
            }
            *guard = Some(digest);
        }
        seq = seq.saturating_add(1);
        if send.write_all(&(bytes.len() as u32).to_be_bytes()).await.is_err() {
            break;
        }
        if send.write_all(&bytes).await.is_err() {
            break;
        }
        debug!("pushed local clipboard seq={}", msg.seq);
    }

    rx_task.abort();
    let _ = send.finish();
    Ok(())
}
