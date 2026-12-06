use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Resolve the application's `logs\` directory next to the installed binary
/// (`C:\Program Files\iShine\logs` or `C:\Program Files\iRemote\logs`).
/// Falls back to `%APPDATA%\iRemote\logs` if the install folder is not writable.
pub fn resolve_logs_dir(app_folder_name: &str) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let root = if dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("engine"))
                {
                    dir.parent().unwrap_or(dir)
                } else {
                    dir
                };
                let candidate = root.join("logs");
                if ensure_writable_dir(&candidate) {
                    return candidate;
                }
            }
        }
        let installed = PathBuf::from(r"C:\Program Files")
            .join(app_folder_name)
            .join("logs");
        if ensure_writable_dir(&installed) {
            return installed;
        }
    }
    let _ = app_folder_name;
    let fallback = crate::sysinfo::app_data_dir().join("logs");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

fn ensure_writable_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write_probe");
    match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Redact sensitive secrets/tokens/passwords before writing any log line to disk.
pub fn redact_sensitive(input: &str) -> String {
    let mut out = input.to_string();
    for key in [
        "password=",
        "\"password\":",
        "\"temp_password\":",
        "\"permanent_password\":",
        "\"session_password\":",
        "\"host_secret\":",
        "\"host_verify_secret_hex\":",
        "\"account_lan_secret\":",
        "\"account_auth_hmac\":",
        "\"signature_hex\":",
        "\"totp_code\":",
        "\"access_token\":",
        "\"ri_key\":",
        "Bearer ",
        "Basic ",
    ] {
        let mut search_from = 0usize;
        while let Some(rel_idx) = out[search_from..].find(key) {
            let start = search_from + rel_idx + key.len();
            let rest = &out[start..];
            // Skip optional leading quote/whitespace
            let trim_ws = rest.len() - rest.trim_start_matches([' ', '"', '\'']).len();
            let val_start = start + trim_ws;
            let end_offset = out[val_start..]
                .find(['"', '\'', '&', ' ', '\r', '\n', ',', '}'])
                .unwrap_or(out.len() - val_start);
            let val_end = val_start + end_offset;
            if val_end > val_start {
                out.replace_range(val_start..val_end, "[REDACTED]");
                search_from = val_start + "[REDACTED]".len();
            } else {
                search_from = val_start;
            }
        }
    }
    out
}

/// Rotate `<name>.log` -> `<name>.prev.log` once active size exceeds `max_each_bytes`.
/// Total size across active + prev is strictly bounded to `<= 2 * max_each_bytes`.
pub fn rotate_if_oversized(active_path: &Path, max_each_bytes: u64) {
    let Ok(meta) = fs::metadata(active_path) else {
        return;
    };
    if meta.len() < max_each_bytes {
        return;
    }
    let prev_path = prev_log_path(active_path);
    let _ = fs::remove_file(&prev_path);
    if fs::rename(active_path, &prev_path).is_err() {
        // File might be held open by another process (e.g., sunshine.exe): copy tail & truncate cleanly.
        if let Ok(bytes) = fs::read(active_path) {
            let keep = (max_each_bytes / 2) as usize;
            let start = bytes.len().saturating_sub(keep);
            let _ = fs::write(&prev_path, &bytes[start..]);
            let _ = fs::write(active_path, b"");
        }
    }
}

fn prev_log_path(active: &Path) -> PathBuf {
    let stem = active
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("app");
    active.with_file_name(format!("{stem}.prev.log"))
}

struct RotatingState {
    path: PathBuf,
    max_each_bytes: u64,
    current_size: u64,
    file: Option<File>,
}

impl RotatingState {
    fn open(path: PathBuf, max_each_bytes: u64) -> Self {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        rotate_if_oversized(&path, max_each_bytes);
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        let current_size = file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        Self {
            path,
            max_each_bytes,
            current_size,
            file,
        }
    }

    fn write_bytes(&mut self, data: &[u8]) {
        if self.current_size.saturating_add(data.len() as u64) > self.max_each_bytes {
            self.file = None;
            let prev = prev_log_path(&self.path);
            let _ = fs::remove_file(&prev);
            let renamed = fs::rename(&self.path, &prev).is_ok();
            self.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .ok();
            self.current_size = if renamed {
                0
            } else {
                self.file
                    .as_ref()
                    .and_then(|f| f.metadata().ok())
                    .map(|m| m.len())
                    .unwrap_or(self.max_each_bytes)
            };
        }
        if let Some(f) = self.file.as_mut() {
            if f.write_all(data).is_ok() {
                self.current_size = self.current_size.saturating_add(data.len() as u64);
            }
        }
    }
}

/// Thread-safe rotating file logger implementing `tracing_subscriber::fmt::MakeWriter`.
#[derive(Clone)]
pub struct RotatingLogWriter {
    inner: Arc<Mutex<RotatingState>>,
}

impl RotatingLogWriter {
    /// Create a rotating logger where `active + prev <= total_cap_bytes` (2 files × half cap).
    pub fn new(logs_dir: &Path, file_name: &str, total_cap_bytes: u64) -> Self {
        let max_each = (total_cap_bytes / 2).max(64 * 1024);
        let path = logs_dir.join(file_name);
        Self {
            inner: Arc::new(Mutex::new(RotatingState::open(path, max_each))),
        }
    }

    /// Append a single timestamped line directly (used by non-tracing helpers like `vdd-ctl` or C callbacks).
    pub fn append_line(&self, level: &str, message: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let safe = redact_sensitive(message);
        let line = format!("[{secs}] [{level}] {safe}\n");
        if let Ok(mut g) = self.inner.lock() {
            g.write_bytes(line.as_bytes());
        }
    }
}

pub struct RotatingGuard {
    inner: Arc<Mutex<RotatingState>>,
    buf: Vec<u8>,
}

impl Write for RotatingGuard {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            let text = String::from_utf8_lossy(&self.buf);
            let clean = redact_sensitive(&text);
            if let Ok(mut g) = self.inner.lock() {
                g.write_bytes(clean.as_bytes());
            }
            self.buf.clear();
        }
        Ok(())
    }
}

impl Drop for RotatingGuard {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingLogWriter {
    type Writer = RotatingGuard;

    fn make_writer(&'a self) -> Self::Writer {
        RotatingGuard {
            inner: self.inner.clone(),
            buf: Vec::with_capacity(256),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_and_enforces_size_cap() {
        let cleaned = redact_sensitive(
            r#"Authorization: Bearer secret_jwt_123 {"password":"MySecret99","host_secret":"abc12345"}"#,
        );
        assert!(!cleaned.contains("secret_jwt_123"));
        assert!(!cleaned.contains("MySecret99"));
        assert!(!cleaned.contains("abc12345"));

        let tmp_dir =
            std::env::temp_dir().join(format!("iremote-log-test-{}", rand::random::<u64>()));
        let total_cap = 200 * 1024u64; // 2 x 100 KB
        let writer = RotatingLogWriter::new(&tmp_dir, "test.log", total_cap);
        let payload = "X".repeat(1024);
        for _ in 0..350 {
            writer.append_line("INFO", &payload);
        }
        let active_len = fs::metadata(tmp_dir.join("test.log"))
            .map(|m| m.len())
            .unwrap_or(0);
        let prev_len = fs::metadata(tmp_dir.join("test.prev.log"))
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(active_len > 0 && prev_len > 0);
        assert!(active_len + prev_len <= total_cap + 2048);
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
