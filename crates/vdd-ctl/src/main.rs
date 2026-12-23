#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VddPolicy {
    pub enabled: bool,
    #[serde(default)]
    pub always_use_virtual_display: bool,
    pub blank_physical_displays: bool,
    #[serde(default)]
    pub auto_gather_windows: bool,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    pub bit_depth: u8,
    #[serde(default)]
    pub hdr_enabled: bool,
    #[serde(default)]
    pub vdd_inf_path: String,
    /// Optional explicitly pinned GPU friendly name (empty = auto-detect live active display GPU on every connect).
    #[serde(default)]
    pub pinned_gpu: String,
}

impl Default for VddPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            always_use_virtual_display: false,
            blank_physical_displays: false,
            auto_gather_windows: false,
            width: 1920,
            height: 1080,
            refresh_rate: 60,
            bit_depth: 8,
            hdr_enabled: false,
            vdd_inf_path: r"C:\Program Files\iShine\vdd\MttVDD.inf".to_string(),
            pinned_gpu: String::new(),
        }
    }
}

#[cfg(target_os = "windows")]
fn is_symlink_or_reparse(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn ensure_logs_dir_users_acl(dir: &Path) {
    use std::os::windows::process::CommandExt;
    use std::sync::Once;
    static ACL_ONCE: Once = Once::new();
    ACL_ONCE.call_once(|| {
        if is_symlink_or_reparse(dir) {
            return;
        }
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let dir_s = dir.to_string_lossy();
        let _ = std::process::Command::new("icacls.exe")
            .args([
                dir_s.as_ref(),
                "/grant",
                "*S-1-5-32-545:(OI)(CI)M",
                "/Q",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
    });
}

fn logs_dir_from_exe() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(engine_dir) = exe.parent() {
            if let Some(root) = engine_dir.parent() {
                let d = root.join("logs");
                if std::fs::create_dir_all(&d).is_ok() {
                    #[cfg(target_os = "windows")]
                    ensure_logs_dir_users_acl(&d);
                    return d;
                }
            }
        }
    }
    let fallback = PathBuf::from(r"C:\Program Files\iShine\logs");
    let _ = std::fs::create_dir_all(&fallback);
    #[cfg(target_os = "windows")]
    ensure_logs_dir_users_acl(&fallback);
    fallback
}

/// Append a timestamped diagnostic line to `iShine\logs\vdd-ctl.log` (capped at 2 x 512 KB = 1 MB).
fn vdd_log(msg: &str) {
    const MAX_EACH: u64 = 512 * 1024;
    let dir = logs_dir_from_exe();
    let active = dir.join("vdd-ctl.log");
    let prev = dir.join("vdd-ctl.prev.log");
    if let Ok(meta) = std::fs::metadata(&active) {
        if meta.len() >= MAX_EACH {
            let _ = std::fs::remove_file(&prev);
            let _ = std::fs::rename(&active, &prev);
        }
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&active)
    {
        use std::io::Write;
        let _ = writeln!(f, "[{ts}] [vdd-ctl] {msg}");
    }
}

fn config_dir_from_exe() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(engine_dir) = exe.parent() {
            let cfg = engine_dir.join("config");
            if cfg.exists()
                || engine_dir.join("ishine-host.exe").exists()
                || engine_dir.join("sunshine.exe").exists()
            {
                return cfg;
            }
        }
    }
    PathBuf::from(r"C:\Program Files\iShine\engine\config")
}

fn policy_path() -> PathBuf {
    config_dir_from_exe().join("vdd_policy.json")
}

fn snapshot_path() -> PathBuf {
    config_dir_from_exe().join("display_snapshot.bin")
}

fn window_snapshot_path() -> PathBuf {
    config_dir_from_exe().join("window_snapshot.json")
}

fn audio_fallback_state_path() -> PathBuf {
    config_dir_from_exe().join("audio_fallback_state.json")
}

fn stream_active_flag_path() -> PathBuf {
    config_dir_from_exe().join("stream_active.flag")
}

fn engine_reload_lock_path() -> PathBuf {
    config_dir_from_exe().join("engine_reloading.lock")
}

fn sunshine_conf_path() -> PathBuf {
    config_dir_from_exe().join("sunshine.conf")
}

/// Read optional `output_name = ...` from `sunshine.conf` so window confinement targets the exact
/// streamed monitor even if an explicit display output is configured.
fn read_configured_output_name() -> Option<String> {
    let txt = std::fs::read_to_string(sunshine_conf_path()).ok()?;
    for line in txt.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            if k.trim().eq_ignore_ascii_case("output_name") {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

/// True when `rect` sits cleanly inside `mon` (allowing standard 16 px Win10/11 invisible shadow frame).
fn is_rect_confined_to_monitor(rect: RectBox, mon: RectBox) -> bool {
    let w = (rect.right - rect.left).max(1);
    let h = (rect.bottom - rect.top).max(1);
    let mon_w = (mon.right - mon.left).max(1);
    let mon_h = (mon.bottom - mon.top).max(1);
    let cx = rect.left + w / 2;
    let cy = rect.top + h / 2;
    if cx < mon.left || cx >= mon.right || cy < mon.top || cy >= mon.bottom {
        return false;
    }
    if w <= mon_w + 32 && h <= mon_h + 32 {
        rect.left >= mon.left - 16
            && rect.right <= mon.right + 16
            && rect.top >= mon.top - 16
            && rect.bottom <= mon.bottom + 16
    } else {
        is_rect_mostly_inside(rect, mon)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct RectBox {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedWindowState {
    hwnd: usize,
    pid: u32,
    was_maximized: bool,
    was_minimized: bool,
    orig_rect: RectBox,
    orig_normal_work: RectBox,
    orig_show_cmd: u32,
    orig_flags: u32,
}

/// Map a window rectangle from `src_work` cleanly into `dst_work`, preserving size when it fits
/// and clamping strictly inside `dst_work` so the titlebar and body stay on the streamed monitor.
fn map_rect_to_work_area(src_rect: RectBox, src_work: RectBox, dst_work: RectBox) -> RectBox {
    let w = (src_rect.right - src_rect.left).max(1);
    let h = (src_rect.bottom - src_rect.top).max(1);
    let src_w = (src_work.right - src_work.left).max(1);
    let src_h = (src_work.bottom - src_work.top).max(1);
    let dst_w = (dst_work.right - dst_work.left).max(1);
    let dst_h = (dst_work.bottom - dst_work.top).max(1);

    let new_w = w.min(dst_w);
    let new_h = h.min(dst_h);

    let rel_x = src_rect.left - src_work.left;
    let rel_y = src_rect.top - src_work.top;
    let scaled_x = ((rel_x as i64) * (dst_w as i64) / (src_w as i64)) as i32;
    let scaled_y = ((rel_y as i64) * (dst_h as i64) / (src_h as i64)) as i32;

    let max_left = dst_work.right - new_w;
    let max_top = dst_work.bottom - new_h;
    let new_left = (dst_work.left + scaled_x).clamp(dst_work.left, max_left.max(dst_work.left));
    let new_top = (dst_work.top + scaled_y).clamp(dst_work.top, max_top.max(dst_work.top));

    RectBox {
        left: new_left,
        top: new_top,
        right: new_left + new_w,
        bottom: new_top + new_h,
    }
}

fn is_rect_mostly_inside(rect: RectBox, area: RectBox) -> bool {
    let w = (rect.right - rect.left).max(1);
    let h = (rect.bottom - rect.top).max(1);
    let area_w = (area.right - area.left).max(1);
    let area_h = (area.bottom - area.top).max(1);
    let inter_w = (rect.right.min(area.right) - rect.left.max(area.left)).max(0);
    let inter_h = (rect.bottom.min(area.bottom) - rect.top.max(area.top)).max(0);
    let need_w = (w.min(area_w) + 1) / 2;
    let need_h = (h.min(area_h) + 1) / 2;
    inter_w >= need_w
        && inter_h >= need_h
        && rect.top >= area.top - 16
        && rect.top <= area.bottom - 32
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.trim().chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn extract_vdd_xml_friendlyname(xml: &str) -> Option<String> {
    let open = "<friendlyname>";
    let close = "</friendlyname>";
    let start = xml.find(open)?;
    let val_start = start + open.len();
    let rel_end = xml[val_start..].find(close)?;
    let val = xml_unescape(xml[val_start..val_start + rel_end].trim());
    let trimmed = val.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn gpu_preference_rank(name: &str) -> u8 {
    let l = name.to_ascii_lowercase();
    if l.contains("nvidia")
        || l.contains("geforce")
        || l.contains("rtx")
        || l.contains("gtx")
        || l.contains("quadro")
        || l.contains("tesla")
    {
        return 4;
    }
    if (l.contains("amd") || l.contains("radeon"))
        && (l.contains("rx ")
            || l.contains("pro ")
            || l.contains("vega 56")
            || l.contains("vega 64")
            || l.contains("xt")
            || l.contains("xtx"))
    {
        return 3;
    }
    if l.contains("intel") && l.contains("arc") {
        return 3;
    }
    if l.contains("amd") || l.contains("radeon") {
        return 2;
    }
    if l.contains("intel") {
        return 1;
    }
    0
}

fn is_discrete_gpu_name(name: &str) -> bool {
    gpu_preference_rank(name) >= 3
}

fn pick_preferred_gpu(candidates: &[String]) -> Option<String> {
    candidates
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .max_by_key(|s| gpu_preference_rank(s))
        .map(str::to_string)
}

fn pick_discrete_gpu(candidates: &[String]) -> Option<String> {
    candidates
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && is_discrete_gpu_name(s))
        .max_by_key(|s| gpu_preference_rank(s))
        .map(str::to_string)
}

fn pick_gpu_for_encoder(candidates: &[String], encoder: &str) -> Option<String> {
    let enc = encoder.trim().to_ascii_lowercase();
    match enc.as_str() {
        "nvenc" => candidates
            .iter()
            .filter(|g| {
                let l = g.to_ascii_lowercase();
                l.contains("nvidia")
                    || l.contains("geforce")
                    || l.contains("rtx")
                    || l.contains("gtx")
                    || l.contains("quadro")
                    || l.contains("tesla")
            })
            .max_by_key(|g| gpu_preference_rank(g))
            .cloned(),
        "amdvce" => candidates
            .iter()
            .filter(|g| {
                let l = g.to_ascii_lowercase();
                l.contains("amd") || l.contains("radeon")
            })
            .max_by_key(|g| gpu_preference_rank(g))
            .cloned(),
        "quicksync" => candidates
            .iter()
            .filter(|g| g.to_ascii_lowercase().contains("intel"))
            .max_by_key(|g| gpu_preference_rank(g))
            .cloned(),
        _ => None,
    }
}

fn parse_latest_probed_encoder_from_log(log_tail: &str) -> Option<String> {
    for line in log_tail.lines().rev() {
        if line.contains("Found H.264 encoder:") || line.contains("Found HEVC encoder:") {
            if line.contains("[nvenc]") {
                return Some("nvenc".to_string());
            }
            if line.contains("[quicksync]") {
                return Some("quicksync".to_string());
            }
            if line.contains("[amdvce]") {
                return Some("amdvce".to_string());
            }
        }
    }
    None
}

/// Read explicit `adapter_name`, explicit hardware `encoder`, and `log_path` overrides from `sunshine.conf`.
fn detect_sunshine_conf_overrides() -> (Option<String>, Option<String>, Option<PathBuf>) {
    let mut explicit_adapter: Option<String> = None;
    let mut explicit_encoder: Option<String> = None;
    let mut log_path_override: Option<PathBuf> = None;
    if let Ok(conf) = std::fs::read_to_string(sunshine_conf_path()) {
        for raw in conf.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if key == "adapter_name" && !val.is_empty() {
                    explicit_adapter = Some(val.to_string());
                } else if key == "encoder" && matches!(val, "nvenc" | "quicksync" | "amdvce") {
                    explicit_encoder = Some(val.to_string());
                } else if key == "log_path" && !val.is_empty() {
                    log_path_override = Some(PathBuf::from(val));
                }
            }
        }
    }
    (explicit_adapter, explicit_encoder, log_path_override)
}

/// Detect the most recently probed hardware encoder within the last 15s from `sunshine.log`.
fn detect_sunshine_recent_probed_encoder(log_path_override: Option<PathBuf>) -> Option<String> {
    let log_path = log_path_override.unwrap_or_else(|| logs_dir_from_exe().join("sunshine.log"));
    let meta = std::fs::metadata(&log_path).ok()?;
    let fresh = meta
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|age| age.as_secs() <= 15)
        .unwrap_or(false);
    if !fresh {
        return None;
    }
    let bytes = std::fs::read(&log_path).ok()?;
    let start = bytes.len().saturating_sub(16 * 1024);
    let tail = String::from_utf8_lossy(&bytes[start..]);
    parse_latest_probed_encoder_from_log(&tail)
}

fn select_effective_vdd_gpu(
    pinned_gpu: &str,
    explicit_encoder: Option<&str>,
    probed_encoder: Option<&str>,
    installed_gpus: &[String],
    live_physical_gpu: Option<String>,
    existing_xml_gpu: Option<String>,
) -> String {
    let pinned = pinned_gpu.trim();
    if !pinned.is_empty() {
        if installed_gpus.is_empty() {
            return pinned.to_string();
        }
        if let Some(matched) = installed_gpus
            .iter()
            .find(|g| g.trim().eq_ignore_ascii_case(pinned))
        {
            return matched.trim().to_string();
        }
    }
    // 1. Honor explicit hardware encoder configured in `sunshine.conf`.
    if let Some(enc) = explicit_encoder {
        if let Some(matched) = pick_gpu_for_encoder(installed_gpus, enc) {
            return matched;
        }
    }
    // 2. On dual-GPU systems in Auto mode, ALWAYS prioritize the discrete GPU over iGPU.
    //    Never let a transient Sunshine re-enumeration probe (e.g. temporary quicksync fallback
    //    before `vdd-ctl up`) overwrite `vdd_settings.xml` onto an integrated GPU.
    if let Some(dgpu) = pick_discrete_gpu(installed_gpus) {
        return dgpu;
    }
    // 3. No discrete GPU installed: match freshly probed encoder if available.
    if let Some(enc) = probed_encoder {
        if let Some(matched) = pick_gpu_for_encoder(installed_gpus, enc) {
            return matched;
        }
    }
    // 4. Single/iGPU-only systems: prefer live active physical display GPU, then installed GPU.
    if let Some(live) = live_physical_gpu.filter(|s| !s.trim().is_empty()) {
        return live.trim().to_string();
    }
    if let Some(installed) = pick_preferred_gpu(installed_gpus) {
        return installed;
    }
    if let Some(prev) = existing_xml_gpu.filter(|s| {
        let t = s.trim();
        !t.is_empty() && !t.eq_ignore_ascii_case("default")
    }) {
        return prev.trim().to_string();
    }
    "default".to_string()
}

fn replace_vdd_xml_friendlyname(xml: &str, gpu_name: &str) -> String {
    let open = "<friendlyname>";
    let close = "</friendlyname>";
    let escaped = xml_escape(gpu_name);
    if let Some(start) = xml.find(open) {
        let val_start = start + open.len();
        if let Some(rel_end) = xml[val_start..].find(close) {
            let mut out = String::with_capacity(xml.len() + escaped.len());
            out.push_str(&xml[..val_start]);
            out.push_str(&escaped);
            out.push_str(&xml[val_start + rel_end..]);
            return out;
        }
    }
    xml.to_string()
}

fn prewarm_req_path() -> PathBuf {
    config_dir_from_exe().join("vdd_prewarm.req")
}

/// Atomically consume `vdd_prewarm.req` if present and younger than 15s.
fn consume_fresh_prewarm_req() -> bool {
    let req = prewarm_req_path();
    let Ok(meta) = std::fs::metadata(&req) else {
        return false;
    };
    let fresh = meta
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|age| age.as_secs() < 15)
        .unwrap_or(true);
    let _ = std::fs::remove_file(&req);
    fresh
}

fn load_policy() -> VddPolicy {
    let p = policy_path();
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<VddPolicy>(&s).ok())
        .unwrap_or_default()
}

/// Strictly resolve the signed bundled MttVDD.inf relative to this binary (NEVER trust an
/// arbitrary path from user-writable `vdd_policy.json` because vdd-ctl runs as LocalSystem).
fn resolve_inf_path(_policy: &VddPolicy) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe.parent().and_then(|p| p.parent()) {
            let candidate = root.join("vdd").join("MttVDD.inf");
            if candidate.exists() {
                return candidate;
            }
        }
    }
    PathBuf::from(r"C:\Program Files\iShine\vdd\MttVDD.inf")
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 0x0000_0001;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

    const QDC_ALL_PATHS: u32 = 0x0000_0001;
    const QDC_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
    const QDC_DATABASE_CURRENT: u32 = 0x0000_0004;

    const SDC_TOPOLOGY_EXTEND: u32 = 0x0000_0004;
    const SDC_USE_DATABASE_CURRENT: u32 = 0x0000_000F;
    const SDC_USE_SUPPLIED_DISPLAY_CONFIG: u32 = 0x0000_0020;
    const SDC_APPLY: u32 = 0x0000_0080;
    const SDC_NO_OPTIMIZATION: u32 = 0x0000_0100;
    const SDC_SAVE_TO_DATABASE: u32 = 0x0000_0200;
    const SDC_ALLOW_CHANGES: u32 = 0x0000_0400;

    const DISPLAYCONFIG_PATH_ACTIVE: u32 = 0x0000_0001;
    const DISPLAYCONFIG_PATH_MODE_IDX_INVALID: u32 = 0xFFFF_FFFF;
    const DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME: u32 = 2;
    const DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME: u32 = 4;

    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const SPDRP_HARDWAREID: u32 = 0x0000_0001;
    const DIF_REGISTERDEVICE: u32 = 0x0000_0019;
    const DIF_REMOVE: u32 = 0x0000_0005;
    const INSTALLFLAG_FORCE: u32 = 0x0000_0001;
    const DICD_GENERATE_ID: u32 = 0x0000_0001;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    const GWL_STYLE: i32 = -16;
    const GWL_EXSTYLE: i32 = -20;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const MONITOR_DEFAULTTONULL: u32 = 0;
    const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const SW_SHOWNORMAL: u32 = 1;
    const SW_SHOWMINIMIZED: u32 = 2;
    const SW_SHOWMAXIMIZED: u32 = 3;
    const SW_RESTORE: i32 = 9;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    const GW_OWNER: u32 = 4;
    const VK_LBUTTON: i32 = 0x01;
    const VK_RBUTTON: i32 = 0x02;
    const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
    const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
    const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
    const EVENT_OBJECT_SHOW: u32 = 0x8002;
    const EVENT_OBJECT_UNCLOAKED: u32 = 0x8018;
    const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
    const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
    const OBJID_WINDOW: i32 = 0;
    const WM_TIMER: u32 = 0x0113;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const WM_NULL: u32 = 0x0000;
    const SMTO_BLOCK: u32 = 0x0001;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    const DWMWA_CLOAKED: u32 = 14;
    const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    impl From<Rect> for RectBox {
        fn from(r: Rect) -> Self {
            Self {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            }
        }
    }

    impl From<RectBox> for Rect {
        fn from(r: RectBox) -> Self {
            Self {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MonitorInfoExW {
        base: MonitorInfo,
        sz_device: [u16; 32],
    }

    impl Default for MonitorInfoExW {
        fn default() -> Self {
            Self {
                base: MonitorInfo {
                    cb_size: std::mem::size_of::<MonitorInfoExW>() as u32,
                    ..Default::default()
                },
                sz_device: [0; 32],
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    impl Default for ProcessEntry32W {
        fn default() -> Self {
            Self {
                dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
                cnt_usage: 0,
                th32_process_id: 0,
                th32_default_heap_id: 0,
                th32_module_id: 0,
                cnt_threads: 0,
                th32_parent_process_id: 0,
                pc_pri_class_base: 0,
                dw_flags: 0,
                sz_exe_file: [0; 260],
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct WindowPlacement {
        length: u32,
        flags: u32,
        show_cmd: u32,
        pt_min_position: Point,
        pt_max_position: Point,
        rc_normal_position: Rect,
    }

    const SNAPSHOT_MAGIC: &[u8; 8] = b"IRVDD01\0";

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const GUID_DEVCLASS_DISPLAY: Guid = Guid {
        data1: 0x4d36e968,
        data2: 0xe325,
        data3: 0x11ce,
        data4: [0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18],
    };

    const GUID_DEVCLASS_MONITOR: Guid = Guid {
        data1: 0x4d36e96e,
        data2: 0xe325,
        data3: 0x11ce,
        data4: [0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18],
    };

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
    pub(crate) struct Luid {
        pub(crate) low_part: u32,
        pub(crate) high_part: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rational {
        numerator: u32,
        denominator: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(crate) struct PathSourceInfo {
        pub(crate) adapter_id: Luid,
        pub(crate) id: u32,
        pub(crate) mode_info_idx: u32,
        pub(crate) status_flags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(crate) struct PathTargetInfo {
        pub(crate) adapter_id: Luid,
        pub(crate) id: u32,
        pub(crate) mode_info_idx: u32,
        output_technology: u32,
        rotation: u32,
        scaling: u32,
        refresh_rate: Rational,
        scan_line_ordering: u32,
        target_available: i32,
        status_flags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(crate) struct DisplayConfigPathInfo {
        pub(crate) source_info: PathSourceInfo,
        pub(crate) target_info: PathTargetInfo,
        pub(crate) flags: u32,
    }

    // DISPLAYCONFIG_MODE_INFO is 64 bytes on x64 Windows (infoType + id + adapterId + 48-byte union)
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct DisplayConfigModeInfo {
        pub(crate) info_type: u32,
        pub(crate) id: u32,
        pub(crate) adapter_id: Luid,
        pub(crate) payload: [u8; 48],
    }

    impl Default for DisplayConfigModeInfo {
        fn default() -> Self {
            Self {
                info_type: 0,
                id: 0,
                adapter_id: Luid::default(),
                payload: [0u8; 48],
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct DeviceInfoHeader {
        info_type: u32,
        size: u32,
        adapter_id: Luid,
        id: u32,
    }

    #[repr(C)]
    struct AdapterNameInfo {
        header: DeviceInfoHeader,
        adapter_device_path: [u16; 128],
    }

    #[repr(C)]
    struct TargetDeviceNameInfo {
        header: DeviceInfoHeader,
        flags: u32,
        output_technology: u32,
        edid_manufacture_id: u16,
        edid_product_code_id: u16,
        connector_instance: u32,
        monitor_friendly_device_name: [u16; 64],
        monitor_device_path: [u16; 128],
    }

    #[repr(C)]
    struct SpDevInfoData {
        cb_size: u32,
        class_guid: Guid,
        dev_inst: u32,
        reserved: usize,
    }

    #[repr(C)]
    struct DisplayDeviceW {
        cb: u32,
        device_name: [u16; 32],
        device_string: [u16; 128],
        state_flags: u32,
        device_id: [u16; 128],
        device_key: [u16; 128],
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumDisplayDevicesW(
            lp_device: *const u16,
            i_dev_num: u32,
            lp_display_device: *mut DisplayDeviceW,
            dw_flags: u32,
        ) -> i32;
        fn GetDisplayConfigBufferSizes(
            flags: u32,
            num_path_array_elements: *mut u32,
            num_mode_info_array_elements: *mut u32,
        ) -> i32;
        fn QueryDisplayConfig(
            flags: u32,
            num_path_array_elements: *mut u32,
            path_array: *mut DisplayConfigPathInfo,
            num_mode_info_array_elements: *mut u32,
            mode_info_array: *mut DisplayConfigModeInfo,
            current_topology_id: *mut u32,
        ) -> i32;
        fn SetDisplayConfig(
            num_path_array_elements: u32,
            path_array: *const DisplayConfigPathInfo,
            num_mode_info_array_elements: u32,
            mode_info_array: *const DisplayConfigModeInfo,
            flags: u32,
        ) -> i32;
        fn DisplayConfigGetDeviceInfo(request_packet: *mut DeviceInfoHeader) -> i32;
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn IsWindow(hwnd: *mut c_void) -> i32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn IsIconic(hwnd: *mut c_void) -> i32;
        fn IsZoomed(hwnd: *mut c_void) -> i32;
        fn IsHungAppWindow(hwnd: *mut c_void) -> i32;
        fn GetWindowLongW(hwnd: *mut c_void, n_index: i32) -> i32;
        fn GetClassNameW(hwnd: *mut c_void, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowRect(hwnd: *mut c_void, lp_rect: *mut Rect) -> i32;
        fn GetWindowPlacement(hwnd: *mut c_void, lpwndpl: *mut WindowPlacement) -> i32;
        fn SetWindowPlacement(hwnd: *mut c_void, lpwndpl: *const WindowPlacement) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn SendMessageTimeoutW(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
            fu_flags: u32,
            u_timeout: u32,
            lpdw_result: *mut usize,
        ) -> isize;
        fn SetWindowPos(
            hwnd: *mut c_void,
            hwnd_insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
        fn MonitorFromWindow(hwnd: *mut c_void, dw_flags: u32) -> *mut c_void;
        fn MonitorFromRect(lprc: *const Rect, dw_flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(h_monitor: *mut c_void, lpmi: *mut MonitorInfo) -> i32;
        fn EnumDisplayMonitors(
            hdc: *mut c_void,
            lprc_clip: *const Rect,
            lpfn_enum: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut Rect, isize) -> i32,
            dw_data: isize,
        ) -> i32;
        fn GetWindow(hwnd: *mut c_void, u_cmd: u32) -> *mut c_void;
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn SetWinEventHook(
            event_min: u32,
            event_max: u32,
            hmod_win_event_proc: *mut c_void,
            pfn_win_event_proc: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *mut c_void,
                i32,
                i32,
                u32,
                u32,
            ),
            id_process: u32,
            id_thread: u32,
            dw_flags: u32,
        ) -> *mut c_void;
        fn UnhookWinEvent(h_win_event_hook: *mut c_void) -> i32;
        fn SetTimer(
            hwnd: *mut c_void,
            n_id_event: usize,
            u_elapse: u32,
            lp_timer_func: *mut c_void,
        ) -> usize;
        fn KillTimer(hwnd: *mut c_void, u_id_event: usize) -> i32;
        fn GetMessageW(
            lp_msg: *mut Msg,
            hwnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
        fn PostQuitMessage(n_exit_code: i32);
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn SetCursorPos(x: i32, y: i32) -> i32;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut c_void,
            f_win_ini: u32,
        ) -> i32;
    }

    const SM_CMONITORS: i32 = 80;

    fn active_monitor_count_fast() -> usize {
        let count = unsafe { GetSystemMetrics(SM_CMONITORS) };
        if count > 0 {
            count as usize
        } else {
            1
        }
    }

    fn restore_system_cursors() {
        const SPI_SETCURSORS: u32 = 0x0057;
        let _ = unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, null_mut(), 0) };
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut c_void;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn WaitForMultipleObjects(
            n_count: u32,
            lp_handles: *const *mut c_void,
            b_wait_all: i32,
            dw_milliseconds: u32,
        ) -> u32;
        fn ReleaseMutex(h_mutex: *mut c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetLastError() -> u32;
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(hmod: *mut c_void, name: *const u8) -> *mut c_void;
        fn FreeLibrary(hmod: *mut c_void) -> i32;
        fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0000_0010;
    const SERVICE_STOPPED: u32 = 0x0000_0001;
    const SERVICE_RUNNING: u32 = 0x0000_0004;

    #[repr(C)]
    struct ServiceTableEntryW {
        lp_service_name: *const u16,
        lp_service_proc: Option<unsafe extern "system" fn(u32, *mut *mut u16)>,
    }

    #[repr(C)]
    struct ServiceStatus {
        dw_service_type: u32,
        dw_current_state: u32,
        dw_controls_accepted: u32,
        dw_win32_exit_code: u32,
        dw_service_specific_exit_code: u32,
        dw_check_point: u32,
        dw_wait_hint: u32,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
        fn StartServiceCtrlDispatcherW(lp_service_start_table: *const ServiceTableEntryW) -> i32;
        fn RegisterServiceCtrlHandlerW(
            lp_service_name: *const u16,
            lp_handler_proc: unsafe extern "system" fn(u32),
        ) -> *mut c_void;
        fn SetServiceStatus(
            h_service_status: *mut c_void,
            lp_service_status: *const ServiceStatus,
        ) -> i32;
    }

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
        fn PropVariantClear(pvar: *mut PropVariant) -> i32;
    }

    const COINIT_MULTITHREADED: u32 = 0x0;
    const CLSCTX_ALL: u32 = 0x17;
    const E_RENDER: u32 = 0;
    const E_CONSOLE: u32 = 0;
    const E_MULTIMEDIA: u32 = 1;
    const E_COMMUNICATIONS: u32 = 2;
    const DEVICE_STATE_ACTIVE: u32 = 0x0000_0001;
    const DEVICE_STATE_DISABLED: u32 = 0x0000_0002;
    const STGM_READ: u32 = 0x0000_0000;
    const VT_LPWSTR: u16 = 31;

    const CLSID_MM_DEVICE_ENUMERATOR: Guid = Guid {
        data1: 0xbcde_0395,
        data2: 0xe52f,
        data3: 0x467c,
        data4: [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e],
    };
    const IID_IMM_DEVICE_ENUMERATOR: Guid = Guid {
        data1: 0xa956_64d2,
        data2: 0x9614,
        data3: 0x4f35,
        data4: [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6],
    };
    const CLSID_POLICY_CONFIG_CLIENT: Guid = Guid {
        data1: 0x870a_f99c,
        data2: 0x171d,
        data3: 0x4f9e,
        data4: [0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9],
    };
    const IID_IPOLICY_CONFIG: Guid = Guid {
        data1: 0xf867_9f50,
        data2: 0x850a,
        data3: 0x41cf,
        data4: [0x9c, 0x72, 0x43, 0x0f, 0x29, 0x02, 0x90, 0xc8],
    };
    const IID_IPOLICY_CONFIG_VISTA: Guid = Guid {
        data1: 0x568b_9108,
        data2: 0x44bf,
        data3: 0x40b4,
        data4: [0x90, 0x06, 0x86, 0xaf, 0xe5, 0xb5, 0xa6, 0x20],
    };

    #[repr(C)]
    struct PropertyKey {
        fmtid: Guid,
        pid: u32,
    }

    const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey {
        fmtid: Guid {
            data1: 0xa45c_254e,
            data2: 0xdf1c,
            data3: 0x4efd,
            data4: [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0],
        },
        pid: 14,
    };

    #[repr(C)]
    struct PropVariant {
        vt: u16,
        r1: u16,
        r2: u16,
        r3: u16,
        data: [*mut c_void; 2],
    }

    #[derive(Serialize, Deserialize)]
    pub(crate) struct AudioFallbackState {
        #[serde(default)]
        pub(crate) device_id: String,
        #[serde(default)]
        pub(crate) friendly_name: String,
        #[serde(default)]
        pub(crate) prev_default_id: Option<String>,
        #[serde(default)]
        pub(crate) prev_default_name: Option<String>,
    }

    unsafe fn com_release(obj: *mut c_void) {
        if obj.is_null() {
            return;
        }
        let vtbl = *(obj as *const *const *const c_void);
        let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
        let _ = release(obj);
    }

    unsafe fn wide_ptr_to_string(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }

    unsafe fn count_active_render_endpoints(enumerator: *mut c_void) -> (u32, bool) {
        let vtbl = *(enumerator as *const *const *const c_void);
        let enum_fn: extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vtbl.add(3));
        let get_def_fn: extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vtbl.add(4));

        let mut count = 0u32;
        let mut coll: *mut c_void = null_mut();
        if enum_fn(enumerator, E_RENDER, DEVICE_STATE_ACTIVE, &mut coll) >= 0 && !coll.is_null() {
            let cvtbl = *(coll as *const *const *const c_void);
            let get_count: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                std::mem::transmute(*cvtbl.add(3));
            let _ = get_count(coll, &mut count);
            com_release(coll);
        }

        let mut def_dev: *mut c_void = null_mut();
        let has_default =
            get_def_fn(enumerator, E_RENDER, E_CONSOLE, &mut def_dev) >= 0 && !def_dev.is_null();
        if !def_dev.is_null() {
            com_release(def_dev);
        }
        (count, has_default)
    }

    fn virtual_audio_priority(friendly_name: &str) -> Option<u8> {
        let l = friendly_name.to_ascii_lowercase();
        if l.contains("steam streaming") {
            return Some(0);
        }
        if l.contains("vb-audio") || l.contains("cable input") || l.contains("voicemeeter") {
            return Some(1);
        }
        if l.contains("virtual") || l.contains("sunshine") {
            return Some(2);
        }
        None
    }

    unsafe fn find_best_disabled_virtual_render_endpoint(
        enumerator: *mut c_void,
    ) -> Option<(String, String)> {
        let vtbl = *(enumerator as *const *const *const c_void);
        let enum_fn: extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vtbl.add(3));

        let mut coll: *mut c_void = null_mut();
        if enum_fn(enumerator, E_RENDER, DEVICE_STATE_DISABLED, &mut coll) < 0 || coll.is_null() {
            return None;
        }

        let cvtbl = *(coll as *const *const *const c_void);
        let get_count: extern "system" fn(*mut c_void, *mut u32) -> i32 =
            std::mem::transmute(*cvtbl.add(3));
        let item_fn: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*cvtbl.add(4));

        let mut count = 0u32;
        if get_count(coll, &mut count) < 0 {
            com_release(coll);
            return None;
        }

        let mut best: Option<(u8, String, String)> = None;
        for i in 0..count {
            let mut dev: *mut c_void = null_mut();
            if item_fn(coll, i, &mut dev) < 0 || dev.is_null() {
                continue;
            }
            let dvtbl = *(dev as *const *const *const c_void);
            let open_store: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*dvtbl.add(4));
            let get_id: extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                std::mem::transmute(*dvtbl.add(5));

            let mut id_ptr: *mut u16 = null_mut();
            let id_str = if get_id(dev, &mut id_ptr) >= 0 && !id_ptr.is_null() {
                let s = wide_ptr_to_string(id_ptr);
                CoTaskMemFree(id_ptr as *mut c_void);
                s
            } else {
                String::new()
            };

            let mut friendly = String::new();
            let mut store: *mut c_void = null_mut();
            if open_store(dev, STGM_READ, &mut store) >= 0 && !store.is_null() {
                let svtbl = *(store as *const *const *const c_void);
                let get_val: extern "system" fn(
                    *mut c_void,
                    *const PropertyKey,
                    *mut PropVariant,
                ) -> i32 = std::mem::transmute(*svtbl.add(5));
                let mut pv = PropVariant {
                    vt: 0,
                    r1: 0,
                    r2: 0,
                    r3: 0,
                    data: [null_mut(), null_mut()],
                };
                if get_val(store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv) >= 0 {
                    if pv.vt == VT_LPWSTR {
                        friendly = wide_ptr_to_string(pv.data[0] as *const u16);
                    }
                    let _ = PropVariantClear(&mut pv);
                }
                com_release(store);
            }
            com_release(dev);

            if !id_str.is_empty() {
                if let Some(prio) = virtual_audio_priority(&friendly) {
                    if best.as_ref().map(|b| prio < b.0).unwrap_or(true) {
                        best = Some((prio, id_str, friendly));
                    }
                }
            }
        }

        com_release(coll);
        best.map(|(_, id, name)| (id, name))
    }

    unsafe fn set_audio_endpoint_visibility(
        device_id: &str,
        visible: bool,
        set_default: bool,
    ) -> i32 {
        let mut pc: *mut c_void = null_mut();
        let mut is_vista = false;
        let mut hr = CoCreateInstance(
            &CLSID_POLICY_CONFIG_CLIENT,
            null_mut(),
            CLSCTX_ALL,
            &IID_IPOLICY_CONFIG,
            &mut pc,
        );
        if hr < 0 || pc.is_null() {
            is_vista = true;
            hr = CoCreateInstance(
                &CLSID_POLICY_CONFIG_CLIENT,
                null_mut(),
                CLSCTX_ALL,
                &IID_IPOLICY_CONFIG_VISTA,
                &mut pc,
            );
        }
        if hr < 0 || pc.is_null() {
            return hr;
        }

        // IPolicyConfig (Win7+) includes ResetDeviceFormat at slot 5 (SetDefaultEndpoint=13, SetEndpointVisibility=14);
        // IPolicyConfigVista omits ResetDeviceFormat (SetDefaultEndpoint=12, SetEndpointVisibility=13).
        let def_slot = if is_vista { 12 } else { 13 };
        let vis_slot = if is_vista { 13 } else { 14 };

        let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
        let vtbl = *(pc as *const *const *const c_void);
        let set_vis: extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
            std::mem::transmute(*vtbl.add(vis_slot));
        let vis_hr = set_vis(pc, wide.as_ptr(), if visible { 1 } else { 0 });

        if vis_hr >= 0 && visible && set_default {
            let set_def: extern "system" fn(*mut c_void, *const u16, u32) -> i32 =
                std::mem::transmute(*vtbl.add(def_slot));
            let _ = set_def(pc, wide.as_ptr(), E_CONSOLE);
            let _ = set_def(pc, wide.as_ptr(), E_MULTIMEDIA);
            let _ = set_def(pc, wide.as_ptr(), E_COMMUNICATIONS);
        }

        com_release(pc);
        vis_hr
    }

    unsafe fn set_default_audio_endpoint(device_id: &str) -> i32 {
        let mut pc: *mut c_void = null_mut();
        let mut is_vista = false;
        let mut hr = CoCreateInstance(
            &CLSID_POLICY_CONFIG_CLIENT,
            null_mut(),
            CLSCTX_ALL,
            &IID_IPOLICY_CONFIG,
            &mut pc,
        );
        if hr < 0 || pc.is_null() {
            is_vista = true;
            hr = CoCreateInstance(
                &CLSID_POLICY_CONFIG_CLIENT,
                null_mut(),
                CLSCTX_ALL,
                &IID_IPOLICY_CONFIG_VISTA,
                &mut pc,
            );
        }
        if hr < 0 || pc.is_null() {
            return hr;
        }
        let def_slot = if is_vista { 12 } else { 13 };
        let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
        let vtbl = *(pc as *const *const *const c_void);
        let set_def: extern "system" fn(*mut c_void, *const u16, u32) -> i32 =
            std::mem::transmute(*vtbl.add(def_slot));
        let hr1 = set_def(pc, wide.as_ptr(), E_CONSOLE);
        let _ = set_def(pc, wide.as_ptr(), E_MULTIMEDIA);
        let _ = set_def(pc, wide.as_ptr(), E_COMMUNICATIONS);
        com_release(pc);
        hr1
    }

    unsafe fn read_mmdevice_id_and_name(dev: *mut c_void) -> (String, String) {
        let dvtbl = *(dev as *const *const *const c_void);
        let open_store: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*dvtbl.add(4));
        let get_id: extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
            std::mem::transmute(*dvtbl.add(5));

        let mut id_ptr: *mut u16 = null_mut();
        let id_str = if get_id(dev, &mut id_ptr) >= 0 && !id_ptr.is_null() {
            let s = wide_ptr_to_string(id_ptr);
            CoTaskMemFree(id_ptr as *mut c_void);
            s
        } else {
            String::new()
        };

        let mut friendly = String::new();
        let mut store: *mut c_void = null_mut();
        if open_store(dev, STGM_READ, &mut store) >= 0 && !store.is_null() {
            let svtbl = *(store as *const *const *const c_void);
            let get_val: extern "system" fn(
                *mut c_void,
                *const PropertyKey,
                *mut PropVariant,
            ) -> i32 = std::mem::transmute(*svtbl.add(5));
            let mut pv = PropVariant {
                vt: 0,
                r1: 0,
                r2: 0,
                r3: 0,
                data: [null_mut(), null_mut()],
            };
            if get_val(store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv) >= 0 {
                if pv.vt == VT_LPWSTR {
                    friendly = wide_ptr_to_string(pv.data[0] as *const u16);
                }
                let _ = PropVariantClear(&mut pv);
            }
            com_release(store);
        }
        (id_str, friendly)
    }

    unsafe fn get_default_render_endpoint(enumerator: *mut c_void) -> Option<(String, String)> {
        let vtbl = *(enumerator as *const *const *const c_void);
        let get_def_fn: extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vtbl.add(4));
        let mut def_dev: *mut c_void = null_mut();
        if get_def_fn(enumerator, E_RENDER, E_CONSOLE, &mut def_dev) < 0 || def_dev.is_null() {
            return None;
        }
        let pair = read_mmdevice_id_and_name(def_dev);
        com_release(def_dev);
        if pair.0.is_empty() {
            None
        } else {
            Some(pair)
        }
    }

    unsafe fn is_render_endpoint_active(enumerator: *mut c_void, device_id: &str) -> bool {
        let vtbl = *(enumerator as *const *const *const c_void);
        let get_dev_fn: extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vtbl.add(5));
        let wide_id: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
        let mut dev: *mut c_void = null_mut();
        if get_dev_fn(enumerator, wide_id.as_ptr(), &mut dev) < 0 || dev.is_null() {
            return false;
        }
        let dvtbl = *(dev as *const *const *const c_void);
        let get_state: extern "system" fn(*mut c_void, *mut u32) -> i32 =
            std::mem::transmute(*dvtbl.add(6));
        let mut state = 0u32;
        let ok = get_state(dev, &mut state) >= 0 && state == DEVICE_STATE_ACTIVE;
        com_release(dev);
        ok
    }

    fn capture_current_default_render_endpoint() -> Option<(String, String)> {
        unsafe {
            let co_hr = CoInitializeEx(null_mut(), COINIT_MULTITHREADED);
            let did_init = co_hr >= 0;
            let mut enumerator: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enumerator,
            );
            let res = if hr >= 0 && !enumerator.is_null() {
                let r = get_default_render_endpoint(enumerator);
                com_release(enumerator);
                r
            } else {
                None
            };
            if did_init {
                CoUninitialize();
            }
            res
        }
    }

    /// After blanking physical displays (e.g. HDMI/DP monitors that carried the only active audio endpoint),
    /// check if Windows still has any active render audio endpoint. If none remain, automatically enable
    /// a disabled virtual speaker endpoint (such as Steam Streaming Speakers) and record it (along with
    /// the pre-stream Default Render endpoint) for restore on disconnect.
    fn ensure_stream_audio_fallback(prev_default: Option<(String, String)>) {
        unsafe {
            let co_hr = CoInitializeEx(null_mut(), COINIT_MULTITHREADED);
            let did_init = co_hr >= 0;

            let mut enumerator: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enumerator,
            );
            if hr < 0 || enumerator.is_null() {
                vdd_log(&format!(
                    "audio_fallback: CoCreateInstance(MMDeviceEnumerator) failed hr=0x{:08X}",
                    hr as u32
                ));
                if did_init {
                    CoUninitialize();
                }
                return;
            }

            // Allow Windows audio service / GPU HDMI drivers up to ~800ms to finish disconnecting
            // monitor HDMI/DP audio endpoints after CCD blanking.
            std::thread::sleep(Duration::from_millis(350));
            let (mut active_cnt, mut has_def) = count_active_render_endpoints(enumerator);
            if active_cnt > 0 && has_def {
                std::thread::sleep(Duration::from_millis(450));
                (active_cnt, has_def) = count_active_render_endpoints(enumerator);
            }
            let (prev_default_id, prev_default_name) = match prev_default {
                Some((id, name)) => (Some(id), Some(name)),
                None => (None, None),
            };
            if active_cnt > 0 && has_def {
                let cur_def_id = get_default_render_endpoint(enumerator).map(|(id, _)| id);
                if let Some(ref pid) = prev_default_id {
                    if cur_def_id.as_deref() != Some(pid.as_str()) {
                        let st = AudioFallbackState {
                            device_id: String::new(),
                            friendly_name: String::new(),
                            prev_default_id: Some(pid.clone()),
                            prev_default_name: prev_default_name.clone(),
                        };
                        if let Ok(json) = serde_json::to_string_pretty(&st) {
                            let _ = std::fs::write(audio_fallback_state_path(), json);
                        }
                        vdd_log(&format!(
                            "audio_fallback: active render endpoint present (count={active_cnt}) but pre-stream default '{}' shifted -> saved for restore",
                            prev_default_name.as_deref().unwrap_or(pid)
                        ));
                    } else {
                        vdd_log(&format!(
                            "audio_fallback: active render endpoint present (count={active_cnt}) -> untouched"
                        ));
                    }
                } else {
                    vdd_log(&format!(
                        "audio_fallback: active render endpoint present (count={active_cnt}) -> untouched"
                    ));
                }
                com_release(enumerator);
                if did_init {
                    CoUninitialize();
                }
                return;
            }

            if let Some((dev_id, friendly)) = find_best_disabled_virtual_render_endpoint(enumerator) {
                let vis_hr = set_audio_endpoint_visibility(&dev_id, true, true);
                if vis_hr >= 0 {
                    let st = AudioFallbackState {
                        device_id: dev_id.clone(),
                        friendly_name: friendly.clone(),
                        prev_default_id,
                        prev_default_name,
                    };
                    if let Ok(json) = serde_json::to_string_pretty(&st) {
                        let _ = std::fs::write(audio_fallback_state_path(), json);
                    }
                    let deadline = Instant::now() + Duration::from_millis(1200);
                    let mut ready = false;
                    while Instant::now() < deadline {
                        let (cnt, def_ok) = count_active_render_endpoints(enumerator);
                        if cnt > 0 && def_ok {
                            ready = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    vdd_log(&format!(
                        "audio_fallback: enabled virtual endpoint '{friendly}' id={dev_id} ready={ready}"
                    ));
                } else {
                    vdd_log(&format!(
                        "audio_fallback: failed enabling '{friendly}' hr=0x{:08X}",
                        vis_hr as u32
                    ));
                }
            } else {
                vdd_log("audio_fallback: no active render endpoint and no disabled virtual speaker found");
            }

            com_release(enumerator);
            if did_init {
                CoUninitialize();
            }
        }
    }

    fn restore_stream_audio_fallback() {
        let state_path = audio_fallback_state_path();
        let Ok(raw) = std::fs::read_to_string(&state_path) else {
            return;
        };
        let Ok(st) = serde_json::from_str::<AudioFallbackState>(&raw) else {
            let _ = std::fs::remove_file(&state_path);
            return;
        };
        let _ = std::fs::remove_file(&state_path);

        let mut needs_async_audio_restore = false;
        unsafe {
            let co_hr = CoInitializeEx(null_mut(), COINIT_MULTITHREADED);
            let did_init = co_hr >= 0;
            if !st.device_id.is_empty() {
                let hr = set_audio_endpoint_visibility(&st.device_id, false, false);
                vdd_log(&format!(
                    "audio_fallback: restored virtual endpoint '{}' to disabled hr=0x{:08X}",
                    st.friendly_name, hr as u32
                ));
            }
            if let Some(ref prev_id) = st.prev_default_id {
                if !prev_id.is_empty() && prev_id != &st.device_id {
                    let mut enumerator: *mut c_void = null_mut();
                    let hr = CoCreateInstance(
                        &CLSID_MM_DEVICE_ENUMERATOR,
                        null_mut(),
                        CLSCTX_ALL,
                        &IID_IMM_DEVICE_ENUMERATOR,
                        &mut enumerator,
                    );
                    if hr >= 0 && !enumerator.is_null() {
                        if is_render_endpoint_active(enumerator, prev_id) {
                            let cur_id = get_default_render_endpoint(enumerator).map(|(id, _)| id);
                            if cur_id.as_deref() != Some(prev_id.as_str()) {
                                let dhr = set_default_audio_endpoint(prev_id);
                                vdd_log(&format!(
                                    "audio_fallback: restored prev default '{}' immediately hr=0x{:08X}",
                                    st.prev_default_name.as_deref().unwrap_or(prev_id),
                                    dhr as u32
                                ));
                            }
                        } else {
                            // E-HOST-02: HDMI soundbars/AVRs can take 5-10s to finish audio handshake
                            // after physical displays wake -> defer restore to a bounded non-blocking helper.
                            needs_async_audio_restore = true;
                        }
                        com_release(enumerator);
                    }
                }
            }
            if did_init {
                CoUninitialize();
            }
        }

        if needs_async_audio_restore {
            if let Some(prev_id) = st.prev_default_id {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = silent_cmd(&exe.to_string_lossy())
                        .args(["restore-audio", &prev_id])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                    vdd_log(&format!(
                        "audio_fallback: scheduled non-blocking HDMI handshake restore (<=12s) for '{}'",
                        st.prev_default_name.as_deref().unwrap_or(&prev_id)
                    ));
                }
            }
        }
    }

    /// Bounded (<=12s) background helper spawned by `restore_stream_audio_fallback()` when the user's
    /// pre-stream HDMI/DP audio endpoint (e.g. Soundbar) needs several seconds to complete handshake
    /// after physical displays wake. Aborts immediately if a new stream starts.
    pub fn cmd_restore_audio(target_dev_id: &str) -> i32 {
        if target_dev_id.is_empty() {
            return 0;
        }
        let started = Instant::now();
        let max_wait = Duration::from_secs(12);
        unsafe {
            let co_hr = CoInitializeEx(null_mut(), COINIT_MULTITHREADED);
            let did_init = co_hr >= 0;
            let mut enumerator: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enumerator,
            );
            if hr >= 0 && !enumerator.is_null() {
                while started.elapsed() < max_wait {
                    if stream_active_flag_path().exists() || has_mttvdd_devnode() {
                        vdd_log("audio_fallback: restore-audio aborted (new stream active)");
                        break;
                    }
                    if is_render_endpoint_active(enumerator, target_dev_id) {
                        // Give Windows 200ms to auto-switch if it is already transitioning.
                        std::thread::sleep(Duration::from_millis(200));
                        if stream_active_flag_path().exists() || has_mttvdd_devnode() {
                            break;
                        }
                        let cur_id = get_default_render_endpoint(enumerator).map(|(id, _)| id);
                        if cur_id.as_deref() == Some(target_dev_id) {
                            vdd_log(&format!(
                                "audio_fallback: prev default already active via Windows auto-switch after {}ms",
                                started.elapsed().as_millis()
                            ));
                        } else {
                            let dhr = set_default_audio_endpoint(target_dev_id);
                            vdd_log(&format!(
                                "audio_fallback: restored prev default after HDMI handshake ({}ms) hr=0x{:08X}",
                                started.elapsed().as_millis(),
                                dhr as u32
                            ));
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                com_release(enumerator);
            }
            if did_init {
                CoUninitialize();
            }
        }
        0
    }

    #[link(name = "setupapi")]
    extern "system" {
        fn SetupDiGetClassDevsW(
            class_guid: *const Guid,
            enumerator: *const u16,
            hwnd_parent: *mut c_void,
            flags: u32,
        ) -> *mut c_void;
        fn SetupDiEnumDeviceInfo(
            dev_info_set: *mut c_void,
            member_index: u32,
            dev_info_data: *mut SpDevInfoData,
        ) -> i32;
        fn SetupDiGetDeviceRegistryPropertyW(
            dev_info_set: *mut c_void,
            dev_info_data: *mut SpDevInfoData,
            property: u32,
            property_reg_data_type: *mut u32,
            property_buffer: *mut u8,
            property_buffer_size: u32,
            required_size: *mut u32,
        ) -> i32;
        fn SetupDiCreateDeviceInfoList(
            class_guid: *const Guid,
            hwnd_parent: *mut c_void,
        ) -> *mut c_void;
        fn SetupDiCreateDeviceInfoW(
            dev_info_set: *mut c_void,
            device_name: *const u16,
            class_guid: *const Guid,
            device_description: *const u16,
            hwnd_parent: *mut c_void,
            creation_flags: u32,
            dev_info_data: *mut SpDevInfoData,
        ) -> i32;
        fn SetupDiSetDeviceRegistryPropertyW(
            dev_info_set: *mut c_void,
            dev_info_data: *mut SpDevInfoData,
            property: u32,
            property_buffer: *const u8,
            property_buffer_size: u32,
        ) -> i32;
        fn SetupDiCallClassInstaller(
            install_function: u32,
            dev_info_set: *mut c_void,
            dev_info_data: *mut SpDevInfoData,
        ) -> i32;
        fn SetupDiGetDeviceInstanceIdW(
            dev_info_set: *mut c_void,
            dev_info_data: *mut SpDevInfoData,
            device_instance_id: *mut u16,
            device_instance_id_size: u32,
            required_size: *mut u32,
        ) -> i32;
        fn SetupDiDestroyDeviceInfoList(dev_info_set: *mut c_void) -> i32;
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CryptoApiBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptAlgorithmIdentifier {
        psz_obj_id: *mut u8,
        parameters: CryptoApiBlob,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptBitBlob {
        cb_data: u32,
        pb_data: *mut u8,
        c_unused_bits: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CertPublicKeyInfo {
        algorithm: CryptAlgorithmIdentifier,
        public_key: CryptBitBlob,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct CertInfo {
        dw_version: u32,
        serial_number: CryptoApiBlob,
        signature_algorithm: CryptAlgorithmIdentifier,
        issuer: CryptoApiBlob,
        not_before: FileTime,
        not_after: FileTime,
        subject: CryptoApiBlob,
        subject_public_key_info: CertPublicKeyInfo,
        issuer_unique_id: CryptBitBlob,
        subject_unique_id: CryptBitBlob,
        c_extension: u32,
        rg_extension: *mut c_void,
    }

    #[repr(C)]
    struct CmsgSignerInfoPrefix {
        dw_version: u32,
        issuer: CryptoApiBlob,
        serial_number: CryptoApiBlob,
    }

    #[repr(C)]
    struct WinTrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *mut Guid,
    }

    #[repr(C)]
    struct WinTrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WinTrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *mut u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    #[link(name = "wintrust")]
    extern "system" {
        fn WinVerifyTrust(
            hwnd: *mut c_void,
            pg_action_id: *mut Guid,
            p_wvt_data: *mut c_void,
        ) -> i32;
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptQueryObject(
            dw_object_type: u32,
            pv_object: *const c_void,
            dw_expected_content_type_flags: u32,
            dw_expected_format_type_flags: u32,
            dw_flags: u32,
            pdw_msg_and_cert_encoding_type: *mut u32,
            pdw_content_type: *mut u32,
            pdw_format_type: *mut u32,
            ph_cert_store: *mut *mut c_void,
            ph_msg: *mut *mut c_void,
            ppv_context: *mut *mut c_void,
        ) -> i32;
        fn CryptMsgGetParam(
            h_crypt_msg: *mut c_void,
            dw_param_type: u32,
            dw_index: u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
        fn CryptMsgClose(h_crypt_msg: *mut c_void) -> i32;
        fn CertFindCertificateInStore(
            h_cert_store: *mut c_void,
            dw_cert_encoding_type: u32,
            dw_find_flags: u32,
            dw_find_type: u32,
            pv_find_para: *const c_void,
            p_prev_cert_context: *const c_void,
        ) -> *const c_void;
        fn CertGetCertificateContextProperty(
            p_cert_context: *const c_void,
            dw_prop_id: u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
        fn CertOpenStore(
            lpsz_store_provider: *const c_void,
            dw_encoding_type: u32,
            h_crypt_prov: usize,
            dw_flags: u32,
            pv_para: *const c_void,
        ) -> *mut c_void;
        fn CertAddCertificateContextToStore(
            h_cert_store: *mut c_void,
            p_cert_context: *const c_void,
            dw_add_disposition: u32,
            pp_store_context: *mut *const c_void,
        ) -> i32;
        fn CertFreeCertificateContext(p_cert_context: *const c_void) -> i32;
        fn CertCloseStore(h_cert_store: *mut c_void, dw_flags: u32) -> i32;
    }

    /// E-INST-03: Verify Authenticode signature offline-safe via `WinVerifyTrust`, extract the exact
    /// leaf signer certificate, and ensure it is trusted in `LocalMachine\TrustedPublisher` so
    /// `UpdateDriverForPlugAndPlayDevicesW` never blocks headless hosts with a hidden security prompt.
    pub(crate) fn ensure_authenticode_signer_trusted(
        file_path: &Path,
        install_to_store: bool,
    ) -> Result<(String, bool), String> {
        const WINTRUST_ACTION_GENERIC_VERIFY_V2: Guid = Guid {
            data1: 0x00aa_c56b,
            data2: 0xcd44,
            data3: 0x11d0,
            data4: [0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee],
        };
        const WTD_UI_NONE: u32 = 2;
        const WTD_REVOKE_NONE: u32 = 0;
        const WTD_CHOICE_FILE: u32 = 1;
        const WTD_STATEACTION_VERIFY: u32 = 1;
        const WTD_STATEACTION_CLOSE: u32 = 2;
        const WTD_REVOCATION_CHECK_NONE: u32 = 0x0000_0010;
        const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x0000_1000;
        const X509_ASN_ENCODING: u32 = 0x0000_0001;
        const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
        const CERT_QUERY_OBJECT_FILE: u32 = 1;
        const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED: u32 = 1 << 8;
        const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED: u32 = 1 << 10;
        const CERT_QUERY_FORMAT_FLAG_BINARY: u32 = 1 << 1;
        const CMSG_SIGNER_INFO_PARAM: u32 = 6;
        const CERT_FIND_SUBJECT_CERT: u32 = 0x000B_0000;
        const CERT_FIND_EXISTING: u32 = 0x000D_0000;
        const CERT_SHA1_HASH_PROP_ID: u32 = 3;
        const CERT_STORE_PROV_SYSTEM_W: *const c_void = 10 as *const c_void;
        const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
        const CERT_STORE_ADD_USE_EXISTING: u32 = 2;

        if !file_path.exists() {
            return Err(format!("signed file not found: {}", file_path.display()));
        }
        let path_w = wide(&file_path.to_string_lossy());
        unsafe {
            let mut file_info = WinTrustFileInfo {
                cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
                pcwsz_file_path: path_w.as_ptr(),
                h_file: null_mut(),
                pg_known_subject: null_mut(),
            };
            let mut wtd = WinTrustData {
                cb_struct: std::mem::size_of::<WinTrustData>() as u32,
                p_policy_callback_data: null_mut(),
                p_sip_client_data: null_mut(),
                dw_ui_choice: WTD_UI_NONE,
                fdw_revocation_checks: WTD_REVOKE_NONE,
                dw_union_choice: WTD_CHOICE_FILE,
                p_file: &mut file_info,
                dw_state_action: WTD_STATEACTION_VERIFY,
                h_wvt_state_data: null_mut(),
                pwsz_url_reference: null_mut(),
                dw_prov_flags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
                dw_ui_context: 0,
                p_signature_settings: null_mut(),
            };
            let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
            let invalid_hwnd = (-1isize) as *mut c_void;
            let verify_rc =
                WinVerifyTrust(invalid_hwnd, &mut action, (&mut wtd as *mut WinTrustData).cast());
            wtd.dw_state_action = WTD_STATEACTION_CLOSE;
            let _ =
                WinVerifyTrust(invalid_hwnd, &mut action, (&mut wtd as *mut WinTrustData).cast());
            if verify_rc != 0 {
                return Err(format!(
                    "WinVerifyTrust failed rc=0x{:08X} for {}",
                    verify_rc as u32,
                    file_path.display()
                ));
            }

            let mut encoding = 0u32;
            let mut content_type = 0u32;
            let mut format_type = 0u32;
            let mut h_store: *mut c_void = null_mut();
            let mut h_msg: *mut c_void = null_mut();
            let q_ok = CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                path_w.as_ptr().cast(),
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED | CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                &mut encoding,
                &mut content_type,
                &mut format_type,
                &mut h_store,
                &mut h_msg,
                null_mut(),
            );
            if q_ok == 0 || h_store.is_null() || h_msg.is_null() {
                if !h_store.is_null() {
                    let _ = CertCloseStore(h_store, 0);
                }
                if !h_msg.is_null() {
                    let _ = CryptMsgClose(h_msg);
                }
                return Err(format!("CryptQueryObject failed for {}", file_path.display()));
            }

            let res = (|| -> Result<(String, bool), String> {
                let mut signer_len = 0u32;
                if CryptMsgGetParam(h_msg, CMSG_SIGNER_INFO_PARAM, 0, null_mut(), &mut signer_len)
                    == 0
                    || (signer_len as usize) < std::mem::size_of::<CmsgSignerInfoPrefix>()
                {
                    return Err("CryptMsgGetParam(CMSG_SIGNER_INFO_PARAM) size query failed".into());
                }
                let mut signer_buf = vec![0u8; signer_len as usize];
                if CryptMsgGetParam(
                    h_msg,
                    CMSG_SIGNER_INFO_PARAM,
                    0,
                    signer_buf.as_mut_ptr().cast(),
                    &mut signer_len,
                ) == 0
                {
                    return Err("CryptMsgGetParam(CMSG_SIGNER_INFO_PARAM) read failed".into());
                }
                let prefix = &*(signer_buf.as_ptr() as *const CmsgSignerInfoPrefix);
                let mut cert_info: CertInfo = std::mem::zeroed();
                cert_info.issuer = prefix.issuer;
                cert_info.serial_number = prefix.serial_number;

                let signer_ctx = CertFindCertificateInStore(
                    h_store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    0,
                    CERT_FIND_SUBJECT_CERT,
                    (&cert_info as *const CertInfo).cast(),
                    null_mut(),
                );
                if signer_ctx.is_null() {
                    return Err("leaf signer certificate not found in PKCS#7 store".into());
                }

                let inner = (|| -> Result<(String, bool), String> {
                    let mut hash = [0u8; 20];
                    let mut hash_len = hash.len() as u32;
                    if CertGetCertificateContextProperty(
                        signer_ctx,
                        CERT_SHA1_HASH_PROP_ID,
                        hash.as_mut_ptr().cast(),
                        &mut hash_len,
                    ) == 0
                        || hash_len != 20
                    {
                        return Err("failed reading signer SHA-1 thumbprint".into());
                    }
                    let mut thumb = String::with_capacity(40);
                    for b in &hash {
                        let _ = std::fmt::Write::write_fmt(&mut thumb, format_args!("{b:02X}"));
                    }
                    if !install_to_store {
                        return Ok((thumb, false));
                    }

                    let store_name = wide("TrustedPublisher");
                    let tp_store = CertOpenStore(
                        CERT_STORE_PROV_SYSTEM_W,
                        0,
                        0,
                        CERT_SYSTEM_STORE_LOCAL_MACHINE,
                        store_name.as_ptr().cast(),
                    );
                    if tp_store.is_null() {
                        return Err("CertOpenStore(LocalMachine\\TrustedPublisher) failed".into());
                    }
                    let existing = CertFindCertificateInStore(
                        tp_store,
                        X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                        0,
                        CERT_FIND_EXISTING,
                        signer_ctx,
                        null_mut(),
                    );
                    let added = if !existing.is_null() {
                        let _ = CertFreeCertificateContext(existing);
                        false
                    } else {
                        let ok = CertAddCertificateContextToStore(
                            tp_store,
                            signer_ctx,
                            CERT_STORE_ADD_USE_EXISTING,
                            null_mut(),
                        );
                        if ok == 0 {
                            let _ = CertCloseStore(tp_store, 0);
                            return Err(
                                "CertAddCertificateContextToStore(TrustedPublisher) failed".into(),
                            );
                        }
                        true
                    };
                    let _ = CertCloseStore(tp_store, 0);
                    Ok((thumb, added))
                })();

                let _ = CertFreeCertificateContext(signer_ctx);
                inner
            })();

            let _ = CertCloseStore(h_store, 0);
            let _ = CryptMsgClose(h_msg);
            res
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn utf16_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    struct MutexGuard(*mut c_void);
    impl MutexGuard {
        fn lock() -> Option<Self> {
            unsafe {
                // Build a restricted SDDL DACL: LocalSystem + Administrators have full control,
                // Built-in Users only get SYNCHRONIZE | MUTEX_MODIFY_STATE (0x00100001) so
                // unelevated iShine.exe can coordinate without exposing a NULL DACL.
                const SDDL_REVISION_1: u32 = 1;
                let sddl = wide("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;BU)");
                let mut sd_ptr: *mut c_void = null_mut();
                let mut sa = SecurityAttributes {
                    n_length: std::mem::size_of::<SecurityAttributes>() as u32,
                    lp_security_descriptor: null_mut(),
                    b_inherit_handle: 0,
                };
                let sa_ptr = if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd_ptr,
                    null_mut(),
                ) != 0
                    && !sd_ptr.is_null()
                {
                    sa.lp_security_descriptor = sd_ptr;
                    &mut sa as *mut SecurityAttributes as *mut c_void
                } else {
                    null_mut()
                };

                let name = wide(r"Global\iShine_VddCtl_Mutex");
                let h = CreateMutexW(sa_ptr, 0, name.as_ptr());
                if !sd_ptr.is_null() {
                    LocalFree(sd_ptr);
                }
                if h.is_null() {
                    return None;
                }
                const WAIT_OBJECT_0: u32 = 0x0000_0000;
                const WAIT_ABANDONED: u32 = 0x0000_0080;
                let rc = WaitForSingleObject(h, 15_000);
                if rc == WAIT_OBJECT_0 || rc == WAIT_ABANDONED {
                    Some(Self(h))
                } else {
                    CloseHandle(h);
                    vdd_log(&format!("MutexGuard wait failed/timed out rc=0x{rc:08x}"));
                    None
                }
            }
        }
    }
    impl Drop for MutexGuard {
        fn drop(&mut self) {
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }

    fn silent_cmd(prog: &str) -> Command {
        let mut c = Command::new(prog);
        c.creation_flags(CREATE_NO_WINDOW);
        c
    }

    fn query_display_config(
        flags: u32,
    ) -> Result<(Vec<DisplayConfigPathInfo>, Vec<DisplayConfigModeInfo>), i32> {
        unsafe {
            for _ in 0..4 {
                let mut path_count = 0u32;
                let mut mode_count = 0u32;
                let rc = GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count);
                if rc != ERROR_SUCCESS {
                    return Err(rc);
                }
                let mut paths = vec![DisplayConfigPathInfo::default(); path_count as usize];
                let mut modes = vec![DisplayConfigModeInfo::default(); mode_count as usize];
                let mut topo = 0u32;
                let topo_ptr = if (flags & QDC_DATABASE_CURRENT) != 0 {
                    &mut topo as *mut u32
                } else {
                    null_mut()
                };
                let rc2 = QueryDisplayConfig(
                    flags,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    topo_ptr,
                );
                if rc2 == ERROR_SUCCESS {
                    paths.truncate(path_count as usize);
                    modes.truncate(mode_count as usize);
                    return Ok((paths, modes));
                }
                if rc2 != ERROR_INSUFFICIENT_BUFFER {
                    return Err(rc2);
                }
            }
            Err(ERROR_INSUFFICIENT_BUFFER)
        }
    }

    fn save_snapshot_atomic(
        path: &Path,
        paths: &[DisplayConfigPathInfo],
        modes: &[DisplayConfigModeInfo],
    ) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if is_symlink_or_reparse(parent) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "refusing to write display snapshot into symlinked directory",
                ));
            }
            std::fs::create_dir_all(parent)?;
        }
        if is_symlink_or_reparse(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to overwrite symlinked display snapshot",
            ));
        }
        let tmp = path.with_extension(format!("bin.{}.tmp", std::process::id()));
        if is_symlink_or_reparse(&tmp) {
            let _ = std::fs::remove_file(&tmp);
        }
        let path_size = std::mem::size_of::<DisplayConfigPathInfo>() as u32;
        let mode_size = std::mem::size_of::<DisplayConfigModeInfo>() as u32;

        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(SNAPSHOT_MAGIC)?;
        f.write_all(&path_size.to_le_bytes())?;
        f.write_all(&mode_size.to_le_bytes())?;
        f.write_all(&(paths.len() as u32).to_le_bytes())?;
        f.write_all(&(modes.len() as u32).to_le_bytes())?;
        unsafe {
            let p_bytes = std::slice::from_raw_parts(
                paths.as_ptr() as *const u8,
                std::mem::size_of_val(paths),
            );
            let m_bytes = std::slice::from_raw_parts(
                modes.as_ptr() as *const u8,
                std::mem::size_of_val(modes),
            );
            f.write_all(p_bytes)?;
            f.write_all(m_bytes)?;
        }
        f.sync_all()?;
        drop(f);

        let src_w = wide(&tmp.to_string_lossy());
        let dst_w = wide(&path.to_string_lossy());
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            if let Err(err) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(err);
            }
        }
        Ok(())
    }

    fn load_snapshot(
        path: &Path,
    ) -> Option<(Vec<DisplayConfigPathInfo>, Vec<DisplayConfigModeInfo>)> {
        let data = std::fs::read(path).ok()?;
        if data.len() < 24 || &data[0..8] != SNAPSHOT_MAGIC {
            return None;
        }
        let path_size = u32::from_le_bytes(data[8..12].try_into().ok()?) as usize;
        let mode_size = u32::from_le_bytes(data[12..16].try_into().ok()?) as usize;
        let path_cnt = u32::from_le_bytes(data[16..20].try_into().ok()?) as usize;
        let mode_cnt = u32::from_le_bytes(data[20..24].try_into().ok()?) as usize;
        if path_size != std::mem::size_of::<DisplayConfigPathInfo>()
            || mode_size != std::mem::size_of::<DisplayConfigModeInfo>()
        {
            return None;
        }
        let p_len = path_cnt.checked_mul(path_size)?;
        let m_len = mode_cnt.checked_mul(mode_size)?;
        if data.len() != 24 + p_len + m_len {
            return None;
        }
        let mut paths = vec![DisplayConfigPathInfo::default(); path_cnt];
        let mut modes = vec![DisplayConfigModeInfo::default(); mode_cnt];
        unsafe {
            std::ptr::copy_nonoverlapping(
                data[24..24 + p_len].as_ptr(),
                paths.as_mut_ptr() as *mut u8,
                p_len,
            );
            std::ptr::copy_nonoverlapping(
                data[24 + p_len..].as_ptr(),
                modes.as_mut_ptr() as *mut u8,
                m_len,
            );
        }
        Some((paths, modes))
    }

    fn get_adapter_device_path(adapter_id: Luid) -> String {
        unsafe {
            let mut info = AdapterNameInfo {
                header: DeviceInfoHeader {
                    info_type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                    size: std::mem::size_of::<AdapterNameInfo>() as u32,
                    adapter_id,
                    id: 0,
                },
                adapter_device_path: [0u16; 128],
            };
            if DisplayConfigGetDeviceInfo(&mut info.header) == ERROR_SUCCESS {
                utf16_to_string(&info.adapter_device_path)
            } else {
                String::new()
            }
        }
    }

    fn get_target_names(adapter_id: Luid, target_id: u32) -> (String, String) {
        unsafe {
            let mut info = TargetDeviceNameInfo {
                header: DeviceInfoHeader {
                    info_type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: std::mem::size_of::<TargetDeviceNameInfo>() as u32,
                    adapter_id,
                    id: target_id,
                },
                flags: 0,
                output_technology: 0,
                edid_manufacture_id: 0,
                edid_product_code_id: 0,
                connector_instance: 0,
                monitor_friendly_device_name: [0u16; 64],
                monitor_device_path: [0u16; 128],
            };
            if DisplayConfigGetDeviceInfo(&mut info.header) == ERROR_SUCCESS {
                (
                    utf16_to_string(&info.monitor_friendly_device_name),
                    utf16_to_string(&info.monitor_device_path),
                )
            } else {
                (String::new(), String::new())
            }
        }
    }

    pub(crate) fn is_mttvdd_path_names(
        adapter_path: &str,
        friendly_name: &str,
        target_dev_path: &str,
    ) -> bool {
        let adapter = adapter_path.to_ascii_lowercase();
        let fl = friendly_name.to_ascii_lowercase();
        let dl = target_dev_path.to_ascii_lowercase();
        adapter.contains("mttvdd")
            || fl.contains("mttvdd")
            || dl.contains("display#mtt")
            || dl.contains("mtt1337")
            || dl.contains("mttvdd")
            || dl.contains("lnx0000")
    }

    fn is_vdd_path(p: &DisplayConfigPathInfo) -> bool {
        let adapter = get_adapter_device_path(p.target_info.adapter_id);
        let (friendly, dev_path) = get_target_names(p.target_info.adapter_id, p.target_info.id);
        is_mttvdd_path_names(&adapter, &friendly, &dev_path)
    }

    fn has_mttvdd_devnode() -> bool {
        unsafe {
            let hdev = SetupDiGetClassDevsW(&GUID_DEVCLASS_DISPLAY, null(), null_mut(), DIGCF_PRESENT);
            if hdev.is_null() || hdev as isize == -1 {
                return false;
            }
            let mut found = false;
            let mut idx = 0u32;
            loop {
                let mut dev = SpDevInfoData {
                    cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
                    class_guid: Guid::default(),
                    dev_inst: 0,
                    reserved: 0,
                };
                if SetupDiEnumDeviceInfo(hdev, idx, &mut dev) == 0 {
                    break;
                }
                idx += 1;
                let mut buf = vec![0u8; 512];
                let mut req = 0u32;
                let mut reg_ty = 0u32;
                if SetupDiGetDeviceRegistryPropertyW(
                    hdev,
                    &mut dev,
                    SPDRP_HARDWAREID,
                    &mut reg_ty,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut req,
                ) != 0
                {
                    let u16s: Vec<u16> = (0..buf.len() / 2)
                        .map(|i| u16::from_le_bytes([buf[2 * i], buf[2 * i + 1]]))
                        .collect();
                    let text = String::from_utf16_lossy(&u16s).to_ascii_lowercase();
                    if text.contains("mttvdd") {
                        found = true;
                        break;
                    }
                }
            }
            SetupDiDestroyDeviceInfoList(hdev);
            found
        }
    }

    pub(crate) fn is_mttvdd_display_devnode(inst_id: &str, hwid: &str) -> bool {
        let inst = inst_id.to_ascii_lowercase();
        let hw = hwid.to_ascii_lowercase();
        inst.contains("mttvdd") || hw.contains("mttvdd")
    }

    pub(crate) fn is_mttvdd_monitor_devnode(inst_id: &str, hwid: &str) -> bool {
        let inst = inst_id.to_ascii_lowercase();
        let hw = hwid.to_ascii_lowercase();
        inst.starts_with(r"display\mtt1337\")
            || inst.starts_with(r"display\lnx0000\")
            || hw.contains(r"monitor\mtt1337")
            || hw.contains(r"monitor\lnx0000")
            || inst.contains("mttvdd")
            || hw.contains("mttvdd")
    }

    type DiUninstallDeviceFn = unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *mut SpDevInfoData,
        u32,
        *mut i32,
    ) -> i32;

    /// Uninstall all matching devnodes (present AND non-present/ghost) in `class_guid`.
    /// Uses Microsoft's official `DiUninstallDevice` (`newdev.dll`, Win7/8+) which removes both the
    /// target devnode and its present/non-present child devnodes, falling back to
    /// `SetupDiCallClassInstaller(DIF_REMOVE)` and finally `pnputil.exe /remove-device`.
    fn remove_matching_class_devnodes<F>(class_guid: &Guid, matcher: F) -> usize
    where
        F: Fn(&str, &str) -> bool,
    {
        let mut removed = 0usize;
        let mut instance_ids: Vec<String> = Vec::new();
        unsafe {
            let newdev = wide("newdev.dll");
            let hmod = LoadLibraryW(newdev.as_ptr());
            let di_uninstall: Option<DiUninstallDeviceFn> = if !hmod.is_null() {
                let ptr = GetProcAddress(hmod, c"DiUninstallDevice".as_ptr().cast());
                if !ptr.is_null() {
                    Some(std::mem::transmute(ptr))
                } else {
                    None
                }
            } else {
                None
            };

            // Pass flags = 0 (omit DIGCF_PRESENT) so disconnected/phantom devnodes are also purged.
            let hdev = SetupDiGetClassDevsW(class_guid, null(), null_mut(), 0);
            if !hdev.is_null() && hdev as isize != -1 {
                let mut idx = 0u32;
                loop {
                    let mut dev = SpDevInfoData {
                        cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
                        class_guid: Guid::default(),
                        dev_inst: 0,
                        reserved: 0,
                    };
                    if SetupDiEnumDeviceInfo(hdev, idx, &mut dev) == 0 {
                        break;
                    }
                    idx += 1;

                    let mut id_buf = [0u16; 260];
                    let mut id_req = 0u32;
                    let inst_id = if SetupDiGetDeviceInstanceIdW(
                        hdev,
                        &mut dev,
                        id_buf.as_mut_ptr(),
                        id_buf.len() as u32,
                        &mut id_req,
                    ) != 0
                    {
                        utf16_to_string(&id_buf)
                    } else {
                        String::new()
                    };

                    let mut hwid = String::new();
                    if !matcher(&inst_id, "") {
                        let mut buf = vec![0u8; 512];
                        let mut req = 0u32;
                        let mut reg_ty = 0u32;
                        if SetupDiGetDeviceRegistryPropertyW(
                            hdev,
                            &mut dev,
                            SPDRP_HARDWAREID,
                            &mut reg_ty,
                            buf.as_mut_ptr(),
                            buf.len() as u32,
                            &mut req,
                        ) != 0
                        {
                            let u16s: Vec<u16> = (0..buf.len() / 2)
                                .map(|i| u16::from_le_bytes([buf[2 * i], buf[2 * i + 1]]))
                                .collect();
                            hwid = String::from_utf16_lossy(&u16s);
                        }
                    }

                    if matcher(&inst_id, &hwid) {
                        let mut need_reboot = 0i32;
                        let ok = di_uninstall
                            .map(|f| f(null_mut(), hdev, &mut dev, 0, &mut need_reboot) != 0)
                            .unwrap_or(false)
                            || SetupDiCallClassInstaller(DIF_REMOVE, hdev, &mut dev) != 0;
                        if ok {
                            removed += 1;
                        } else if !inst_id.is_empty() {
                            instance_ids.push(inst_id);
                        }
                    }
                }
                SetupDiDestroyDeviceInfoList(hdev);
            }
            if !hmod.is_null() {
                FreeLibrary(hmod);
            }
        }

        // Fallback PnP removal via pnputil ONLY for devnodes that DiUninstallDevice/DIF_REMOVE failed to remove.
        for inst in instance_ids {
            if let Ok(out) = silent_cmd("pnputil.exe")
                .args(["/remove-device", &inst])
                .output()
            {
                if out.status.success() {
                    removed += 1;
                }
            }
        }
        removed
    }

    /// Purge all phantom/ghost child monitor devnodes (`DISPLAY\MTT1337\*`, `DISPLAY\LNX0000\*`)
    /// only when no live `Root\MttVDD` display adapter is attached.
    fn remove_mttvdd_ghost_monitors() -> usize {
        if has_mttvdd_devnode() {
            return 0;
        }
        let purged = remove_matching_class_devnodes(&GUID_DEVCLASS_MONITOR, is_mttvdd_monitor_devnode);
        if purged > 0 {
            vdd_log(&format!(
                "remove_mttvdd_ghost_monitors: purged phantom MttVDD monitor devnodes count={purged}"
            ));
        }
        purged
    }

    fn remove_all_mttvdd_devnodes() -> usize {
        let removed = remove_matching_class_devnodes(&GUID_DEVCLASS_DISPLAY, is_mttvdd_display_devnode);
        let _ = remove_mttvdd_ghost_monitors();
        removed
    }

    fn has_healthy_mttvdd_devnode() -> bool {
        const SPDRP_SERVICE: u32 = 4;
        unsafe {
            let hdev = SetupDiGetClassDevsW(&GUID_DEVCLASS_DISPLAY, null(), null_mut(), DIGCF_PRESENT);
            if hdev.is_null() || hdev as isize == -1 {
                return false;
            }
            let mut healthy = false;
            let mut idx = 0u32;
            loop {
                let mut dev = SpDevInfoData {
                    cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
                    class_guid: Guid::default(),
                    dev_inst: 0,
                    reserved: 0,
                };
                if SetupDiEnumDeviceInfo(hdev, idx, &mut dev) == 0 {
                    break;
                }
                idx += 1;
                let mut buf = vec![0u8; 512];
                let mut req = 0u32;
                let mut reg_ty = 0u32;
                if SetupDiGetDeviceRegistryPropertyW(
                    hdev,
                    &mut dev,
                    SPDRP_HARDWAREID,
                    &mut reg_ty,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut req,
                ) != 0
                {
                    let u16s: Vec<u16> = (0..buf.len() / 2)
                        .map(|i| u16::from_le_bytes([buf[2 * i], buf[2 * i + 1]]))
                        .collect();
                    let text = String::from_utf16_lossy(&u16s).to_ascii_lowercase();
                    if text.contains("mttvdd") {
                        let mut svc_buf = vec![0u8; 256];
                        let mut svc_req = 0u32;
                        let mut svc_ty = 0u32;
                        if SetupDiGetDeviceRegistryPropertyW(
                            hdev,
                            &mut dev,
                            SPDRP_SERVICE,
                            &mut svc_ty,
                            svc_buf.as_mut_ptr(),
                            svc_buf.len() as u32,
                            &mut svc_req,
                        ) != 0
                            && svc_req > 2
                        {
                            healthy = true;
                            break;
                        }
                    }
                }
            }
            SetupDiDestroyDeviceInfoList(hdev);
            healthy
        }
    }

    fn ensure_mttvdd_publisher_trusted_for_inf(inf_path: &Path) {
        let Some(vdd_dir) = inf_path.parent() else {
            return;
        };
        for fname in ["mttvdd.cat", "MttVDD.dll"] {
            let cand = vdd_dir.join(fname);
            if cand.exists() {
                match ensure_authenticode_signer_trusted(&cand, true) {
                    Ok((thumb, added)) => {
                        if added {
                            vdd_log(&format!(
                                "create_mttvdd_devnode: added TrustedPublisher signer thumb={thumb} from {fname}"
                            ));
                        }
                        return;
                    }
                    Err(e) => {
                        vdd_log(&format!(
                            "create_mttvdd_devnode WARN: TrustedPublisher check failed for {fname}: {e}"
                        ));
                    }
                }
            }
        }
    }

    fn create_mttvdd_devnode(inf_path: &Path) -> bool {
        if !inf_path.exists() {
            return false;
        }
        let inf_str = inf_path.to_string_lossy().to_string();
        unsafe {
            if has_healthy_mttvdd_devnode() {
                // Already attached with a bound driver (e.g. via pre-warm on aligned GPU) -> skip redundant reinstall.
                return true;
            }
            // E-INST-03 / E-HOST-06: Clean up any driverless orphan or non-present/ghost ROOT\MTTVDD\*
            // and DISPLAY\MTT1337\* devnodes BEFORE creating a fresh devnode so instance IDs never proliferate.
            let removed = remove_all_mttvdd_devnodes();
            if removed > 0 {
                vdd_log(&format!(
                    "create_mttvdd_devnode: cleaned orphan/ghost MttVDD devnodes removed={removed}"
                ));
            }

            // E-INST-03: Ensure SignPath publisher cert is trusted in LocalMachine\TrustedPublisher
            // BEFORE calling UpdateDriverForPlugAndPlayDevicesW so headless hosts never hang on a
            // hidden Windows Security prompt.
            ensure_mttvdd_publisher_trusted_for_inf(inf_path);

            let mut created_fresh = false;
            {
                let hdev = SetupDiCreateDeviceInfoList(&GUID_DEVCLASS_DISPLAY, null_mut());
                if !hdev.is_null() && (hdev as isize) != -1 {
                    let mut dev = SpDevInfoData {
                        cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
                        class_guid: GUID_DEVCLASS_DISPLAY,
                        dev_inst: 0,
                        reserved: 0,
                    };
                    let dev_name = wide("MttVDD");
                    if SetupDiCreateDeviceInfoW(
                        hdev,
                        dev_name.as_ptr(),
                        &GUID_DEVCLASS_DISPLAY,
                        null(),
                        null_mut(),
                        DICD_GENERATE_ID,
                        &mut dev,
                    ) != 0
                    {
                        let mut hwid: Vec<u16> = std::ffi::OsStr::new(r"Root\MttVDD")
                            .encode_wide()
                            .collect();
                        hwid.push(0);
                        hwid.push(0);
                        let _ = SetupDiSetDeviceRegistryPropertyW(
                            hdev,
                            &mut dev,
                            SPDRP_HARDWAREID,
                            hwid.as_ptr() as *const u8,
                            (hwid.len() * 2) as u32,
                        );
                        if SetupDiCallClassInstaller(DIF_REGISTERDEVICE, hdev, &mut dev) != 0 {
                            created_fresh = true;
                        }
                    }
                    SetupDiDestroyDeviceInfoList(hdev);
                }
            }

            // E-INST-03: Run UpdateDriverForPlugAndPlayDevicesW on a worker thread with a hard 15s
            // timeout so an unexpected Windows Security prompt or PnP deadlock can NEVER hang
            // ishine-host.exe's `Do Cmd` indefinitely.
            let (tx, rx) = std::sync::mpsc::channel::<(bool, i32)>();
            let inf_for_thread = inf_str.clone();
            std::thread::spawn(move || {
                let newdev = wide("newdev.dll");
                let hmod = LoadLibraryW(newdev.as_ptr());
                if hmod.is_null() {
                    let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
                    let _ = tx.send((false, err));
                    return;
                }
                let proc_ptr =
                    GetProcAddress(hmod, c"UpdateDriverForPlugAndPlayDevicesW".as_ptr().cast());
                let mut ok = false;
                let mut last_err = 0i32;
                if !proc_ptr.is_null() {
                    type UpdateFn = unsafe extern "system" fn(
                        *mut c_void,
                        *const u16,
                        *const u16,
                        u32,
                        *mut i32,
                    ) -> i32;
                    let func: UpdateFn = std::mem::transmute(proc_ptr);
                    let hw = wide(r"Root\MttVDD");
                    let inf_w = wide(&inf_for_thread);
                    let mut reboot = 0i32;
                    ok = func(
                        null_mut(),
                        hw.as_ptr(),
                        inf_w.as_ptr(),
                        INSTALLFLAG_FORCE,
                        &mut reboot,
                    ) != 0;
                    if !ok {
                        last_err = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
                    }
                }
                FreeLibrary(hmod);
                let _ = tx.send((ok, last_err));
            });

            let ok = match rx.recv_timeout(Duration::from_secs(15)) {
                Ok((true, _)) => true,
                Ok((false, err)) => {
                    vdd_log(&format!(
                        "create_mttvdd_devnode ERROR: UpdateDriverForPlugAndPlayDevicesW failed err={err} (0x{:08X})",
                        err as u32
                    ));
                    false
                }
                Err(_) => {
                    vdd_log(
                        "create_mttvdd_devnode ERROR: UpdateDriverForPlugAndPlayDevicesW timed out after 15s (possible untrusted publisher prompt)",
                    );
                    false
                }
            };
            if !ok && created_fresh {
                let _ = remove_all_mttvdd_devnodes();
            }
            ok
        }
    }

    pub(crate) fn prepare_snapshot_paths_clear_target_modes(
        paths: &[DisplayConfigPathInfo],
    ) -> Vec<DisplayConfigPathInfo> {
        let mut out = paths.to_vec();
        for p in &mut out {
            p.flags = DISPLAYCONFIG_PATH_ACTIVE;
            p.target_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        }
        out
    }

    pub(crate) fn prepare_snapshot_paths_only(
        paths: &[DisplayConfigPathInfo],
    ) -> Vec<DisplayConfigPathInfo> {
        let mut out = paths.to_vec();
        for p in &mut out {
            p.flags = DISPLAYCONFIG_PATH_ACTIVE;
            p.source_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            p.target_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        }
        out
    }

    /// Restore pre-stream physical display topology.
    /// Returns `(restored_ok, expected_physical_count)`.
    ///
    /// E-HOST-02: After long streams (e.g. ~10h `blank_physical=true`), DP/HDMI monitors waking from
    /// deep sleep may reject exact saved mode descriptors with `ERROR_BAD_CONFIGURATION (1610)`.
    /// Retry with cleared target modes (preserving source positions & Primary `(0,0)`) and then
    /// paths-only topology BEFORE falling back to CCD DB; never call `SDC_USE_DATABASE_CURRENT`
    /// while `Root\MttVDD` is still attached (because that DB key stores the blanked single-VDD state).
    fn restore_physical_displays(snap_file: &Path, allow_ccd_db_fallback: bool) -> (bool, usize) {
        let mut restored = false;
        let mut expected_phys = 0usize;
        if let Some((paths, modes)) = load_snapshot(snap_file) {
            expected_phys = paths.len();
            if !paths.is_empty() {
                let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES;
                let rc1 = unsafe {
                    SetDisplayConfig(
                        paths.len() as u32,
                        paths.as_ptr(),
                        modes.len() as u32,
                        modes.as_ptr(),
                        flags,
                    )
                };
                if rc1 == ERROR_SUCCESS {
                    restored = true;
                } else {
                    let paths_no_target = prepare_snapshot_paths_clear_target_modes(&paths);
                    let rc2 = unsafe {
                        SetDisplayConfig(
                            paths_no_target.len() as u32,
                            paths_no_target.as_ptr(),
                            modes.len() as u32,
                            modes.as_ptr(),
                            flags,
                        )
                    };
                    if rc2 == ERROR_SUCCESS {
                        vdd_log(&format!(
                            "restore_physical_displays snapshot exact rc={rc1} -> recovered via cleared target modes (paths={})",
                            paths.len()
                        ));
                        restored = true;
                    } else {
                        let paths_only = prepare_snapshot_paths_only(&paths);
                        let rc3 = unsafe {
                            SetDisplayConfig(
                                paths_only.len() as u32,
                                paths_only.as_ptr(),
                                0,
                                null(),
                                flags,
                            )
                        };
                        if rc3 == ERROR_SUCCESS {
                            vdd_log(&format!(
                                "restore_physical_displays snapshot rc1={rc1} rc2={rc2} -> recovered via paths-only topology (paths={})",
                                paths.len()
                            ));
                            restored = true;
                        } else {
                            vdd_log(&format!(
                                "restore_physical_displays snapshot failed rc1={rc1} rc2={rc2} rc3={rc3} (allow_ccd_db={allow_ccd_db_fallback})"
                            ));
                        }
                    }
                }
            }
        }
        if !restored && allow_ccd_db_fallback {
            let rc_db = unsafe {
                SetDisplayConfig(0, null(), 0, null(), SDC_APPLY | SDC_USE_DATABASE_CURRENT)
            };
            if rc_db == ERROR_SUCCESS {
                vdd_log("restore_physical_displays recovered via CCD DB (post-VDD detach)");
                restored = true;
            } else {
                let rc_ext = unsafe {
                    SetDisplayConfig(0, null(), 0, null(), SDC_APPLY | SDC_TOPOLOGY_EXTEND)
                };
                if rc_ext == ERROR_SUCCESS {
                    vdd_log(&format!(
                        "restore_physical_displays recovered via EXTEND (rc_db={rc_db})"
                    ));
                    restored = true;
                } else {
                    vdd_log(&format!(
                        "restore_physical_displays fallback failed rc_db={rc_db} rc_ext={rc_ext}"
                    ));
                }
            }
        }
        (restored, expected_phys)
    }

    /// Wait up to `max_wait` for physical displays (especially DP/HDMI displays waking from long
    /// deep sleep) to appear as active non-VDD CCD paths so `restore_window_positions()` and
    /// `rescue_offscreen_windows()` observe valid desktop coordinates.
    fn wait_for_physical_displays_ready(expected_phys: usize, max_wait: Duration) -> usize {
        if expected_phys == 0 {
            // Truly headless host (no physical monitors before stream) -> brief PnP settle only.
            std::thread::sleep(Duration::from_millis(200));
            return 0;
        }
        let target = expected_phys;
        let started = Instant::now();
        let mut last_active = 0usize;
        while started.elapsed() < max_wait {
            if let Ok((paths, _)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) {
                last_active = paths.iter().filter(|p| !is_vdd_path(p)).count();
                if last_active >= target {
                    // Brief settle tick so Explorer/DWM updates MonitorFromRect bounds.
                    std::thread::sleep(Duration::from_millis(150));
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        if started.elapsed() >= Duration::from_millis(350) || last_active < target {
            vdd_log(&format!(
                "wait_for_physical_displays_ready: expected={expected_phys} active={last_active} elapsed_ms={}",
                started.elapsed().as_millis()
            ));
        }
        last_active
    }

    const DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE: u32 = 1;

    pub(crate) fn update_source_mode_dimensions(
        modes: &mut [DisplayConfigModeInfo],
        src_idx: usize,
        width: u32,
        height: u32,
    ) -> bool {
        if src_idx >= modes.len() || modes[src_idx].info_type != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
        {
            return false;
        }
        modes[src_idx].payload[0..4].copy_from_slice(&width.to_le_bytes());
        modes[src_idx].payload[4..8].copy_from_slice(&height.to_le_bytes());
        true
    }

    pub(crate) fn shift_source_modes_to_primary(
        modes: &mut [DisplayConfigModeInfo],
        src_idx: usize,
    ) -> Option<(i32, i32)> {
        if src_idx >= modes.len() || modes[src_idx].info_type != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
        {
            return None;
        }
        let dx = i32::from_le_bytes(modes[src_idx].payload[12..16].try_into().unwrap());
        let dy = i32::from_le_bytes(modes[src_idx].payload[16..20].try_into().unwrap());
        if dx == 0 && dy == 0 {
            return Some((0, 0));
        }
        for m in modes.iter_mut() {
            if m.info_type == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                let x = i32::from_le_bytes(m.payload[12..16].try_into().unwrap());
                let y = i32::from_le_bytes(m.payload[16..20].try_into().unwrap());
                m.payload[12..16].copy_from_slice(&x.saturating_sub(dx).to_le_bytes());
                m.payload[16..20].copy_from_slice(&y.saturating_sub(dy).to_le_bytes());
            }
        }
        Some((dx, dy))
    }

    fn find_active_vdd_index(
        paths: &[DisplayConfigPathInfo],
        preferred: Option<(Luid, u32)>,
    ) -> Option<usize> {
        preferred
            .and_then(|(ad, tid)| {
                paths
                    .iter()
                    .position(|p| p.target_info.adapter_id == ad && p.target_info.id == tid)
            })
            .or_else(|| paths.iter().position(is_vdd_path))
    }

    /// Apply VDD resolution and refresh rate strictly through CCD `SetDisplayConfig`
    /// (`SDC_NO_OPTIMIZATION | SDC_SAVE_TO_DATABASE` on the `{Physical + MttVDD}` topology),
    /// avoiding legacy `ChangeDisplaySettingsExW` which triggers WDDM/DispBrokerDesktopSvc
    /// database reconciliation that wakes up blanked physical panels.
    fn apply_vdd_mode_ccd(
        policy: &VddPolicy,
        preferred: Option<(Luid, u32)>,
        promote_primary: bool,
    ) -> bool {
        let Ok((mut paths, mut modes)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) else {
            return false;
        };
        let Some(vdd_idx) = find_active_vdd_index(&paths, preferred) else {
            vdd_log("apply_vdd_mode_ccd: active VDD path not found");
            return false;
        };
        let src_idx = paths[vdd_idx].source_info.mode_info_idx as usize;
        if !update_source_mode_dimensions(&mut modes, src_idx, policy.width, policy.height) {
            vdd_log("apply_vdd_mode_ccd: invalid VDD source mode index");
            return false;
        }
        paths[vdd_idx].target_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        paths[vdd_idx].target_info.refresh_rate = Rational {
            numerator: policy.refresh_rate.saturating_mul(1000),
            denominator: 1000,
        };
        paths[vdd_idx].target_info.scan_line_ordering = 0;
        let shifted = if promote_primary {
            shift_source_modes_to_primary(&mut modes, src_idx)
        } else {
            None
        };

        let flags = SDC_APPLY
            | SDC_USE_SUPPLIED_DISPLAY_CONFIG
            | SDC_ALLOW_CHANGES
            | SDC_NO_OPTIMIZATION
            | SDC_SAVE_TO_DATABASE;
        let mut rc = unsafe {
            SetDisplayConfig(
                paths.len() as u32,
                paths.as_ptr(),
                modes.len() as u32,
                modes.as_ptr(),
                flags,
            )
        };
        if rc != ERROR_SUCCESS {
            // Retry without forcing refresh_rate in case VDD driver only exposes a fixed fractional rate.
            if let Ok((mut paths2, mut modes2)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) {
                if let Some(idx2) = find_active_vdd_index(&paths2, preferred) {
                    let s2 = paths2[idx2].source_info.mode_info_idx as usize;
                    let _ = update_source_mode_dimensions(&mut modes2, s2, policy.width, policy.height);
                    paths2[idx2].target_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    if promote_primary {
                        let _ = shift_source_modes_to_primary(&mut modes2, s2);
                    }
                    rc = unsafe {
                        SetDisplayConfig(
                            paths2.len() as u32,
                            paths2.as_ptr(),
                            modes2.len() as u32,
                            modes2.as_ptr(),
                            flags,
                        )
                    };
                }
            }
        }
        vdd_log(&format!(
            "apply_vdd_mode_ccd {}x{}@{}Hz promote_primary={} shifted={:?} rc={rc}",
            policy.width, policy.height, policy.refresh_rate, promote_primary, shifted
        ));
        rc == ERROR_SUCCESS
    }

    /// Promote the active Virtual Display to Windows Primary (`position = (0, 0)`) via CCD
    /// with `SDC_NO_OPTIMIZATION | SDC_SAVE_TO_DATABASE` so DispBrokerDesktopSvc / GPU panel
    /// services never snap Primary back to a physical display mid-stream.
    fn promote_vdd_to_primary(preferred: Option<(Luid, u32)>) -> bool {
        let Ok((paths, mut modes)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) else {
            return false;
        };
        let Some(idx) = find_active_vdd_index(&paths, preferred) else {
            vdd_log("promote_vdd_to_primary: active VDD path not found");
            return false;
        };
        let src_idx = paths[idx].source_info.mode_info_idx as usize;
        let Some((dx, dy)) = shift_source_modes_to_primary(&mut modes, src_idx) else {
            vdd_log("promote_vdd_to_primary: invalid VDD source mode index");
            return false;
        };
        if dx == 0 && dy == 0 {
            vdd_log("promote_vdd_to_primary: VDD already at (0,0) Primary");
            return true;
        }
        let rc = unsafe {
            SetDisplayConfig(
                paths.len() as u32,
                paths.as_ptr(),
                modes.len() as u32,
                modes.as_ptr(),
                SDC_APPLY
                    | SDC_USE_SUPPLIED_DISPLAY_CONFIG
                    | SDC_ALLOW_CHANGES
                    | SDC_NO_OPTIMIZATION
                    | SDC_SAVE_TO_DATABASE,
            )
        };
        vdd_log(&format!(
            "promote_vdd_to_primary shifted by ({dx},{dy}) rc={rc}"
        ));
        rc == ERROR_SUCCESS
    }

    fn verify_and_stabilize_blank_physical(
        vdd_target: (Luid, u32),
        policy: &VddPolicy,
    ) -> i32 {
        let flags = SDC_APPLY
            | SDC_USE_SUPPLIED_DISPLAY_CONFIG
            | SDC_ALLOW_CHANGES
            | SDC_NO_OPTIMIZATION
            | SDC_SAVE_TO_DATABASE;
        for (attempt, delay_ms) in [250u64, 400, 500].into_iter().enumerate() {
            std::thread::sleep(Duration::from_millis(delay_ms));
            let Ok((active_paths, modes)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) else {
                continue;
            };
            let only_vdd = active_paths.len() == 1
                && (active_paths[0].target_info.adapter_id == vdd_target.0
                    && active_paths[0].target_info.id == vdd_target.1
                    || is_vdd_path(&active_paths[0]));
            if only_vdd {
                let s_idx = active_paths[0].source_info.mode_info_idx as usize;
                let (w, h) = if s_idx < modes.len()
                    && modes[s_idx].info_type == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                {
                    (
                        u32::from_le_bytes(modes[s_idx].payload[0..4].try_into().unwrap()),
                        u32::from_le_bytes(modes[s_idx].payload[4..8].try_into().unwrap()),
                    )
                } else {
                    (0, 0)
                };
                vdd_log(&format!(
                    "blank_physical verified attempt={} active_monitors=1 vdd_mode={}x{}",
                    attempt + 1,
                    w,
                    h
                ));
                return 0;
            }
            vdd_log(&format!(
                "blank_physical drift detected attempt={} active_monitors={} -> re-applying 1-path CCD",
                attempt + 1,
                active_paths.len()
            ));
            if let Ok((all_paths, _)) = query_display_config(QDC_ALL_PATHS) {
                if let Some(mut vp) = all_paths
                    .into_iter()
                    .find(|p| p.target_info.target_available != 0 && is_vdd_path(p))
                {
                    vp.flags = DISPLAYCONFIG_PATH_ACTIVE;
                    vp.source_info.id = 0;
                    vp.source_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    vp.target_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    vp.target_info.rotation = 1;
                    vp.target_info.scaling = 128;
                    let rc = unsafe { SetDisplayConfig(1, &vp, 0, null(), flags) };
                    if rc == ERROR_SUCCESS {
                        std::thread::sleep(Duration::from_millis(180));
                        let _ = apply_vdd_mode_ccd(policy, Some(vdd_target), true);
                    }
                }
            }
        }
        let active_cnt = query_display_config(QDC_ONLY_ACTIVE_PATHS)
            .map(|(p, _)| p.len())
            .unwrap_or(0);
        vdd_log(&format!("blank_physical final active_monitors={active_cnt}"));
        0
    }

    fn verify_and_stabilize_vdd_primary(vdd_target: (Luid, u32)) {
        for (attempt, delay_ms) in [250u64, 400, 450].into_iter().enumerate() {
            std::thread::sleep(Duration::from_millis(delay_ms));
            let Ok((active_paths, modes)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) else {
                continue;
            };
            if let Some(idx) = find_active_vdd_index(&active_paths, Some(vdd_target)) {
                let s_idx = active_paths[idx].source_info.mode_info_idx as usize;
                if s_idx < modes.len()
                    && modes[s_idx].info_type == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                {
                    let px = i32::from_le_bytes(modes[s_idx].payload[12..16].try_into().unwrap());
                    let py = i32::from_le_bytes(modes[s_idx].payload[16..20].try_into().unwrap());
                    if px == 0 && py == 0 {
                        vdd_log(&format!(
                            "always_vdd primary verified attempt={} active_monitors={} vdd_pos=(0,0)",
                            attempt + 1,
                            active_paths.len()
                        ));
                        return;
                    }
                    vdd_log(&format!(
                        "always_vdd primary drift attempt={} vdd_pos=({px},{py}) -> re-promoting",
                        attempt + 1
                    ));
                }
            }
            let _ = promote_vdd_to_primary(Some(vdd_target));
        }
    }

    fn align_vdd_xml_gpu(policy: &VddPolicy, inf: &Path, include_recent_sunshine_probe: bool) -> bool {
        let xml_path = inf.parent().map(|d| d.join("vdd_settings.xml"));
        let cur_xml = xml_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let existing_gpu = cur_xml.as_deref().and_then(extract_vdd_xml_friendlyname);
        let installed_gpus = detect_all_installed_gpus();
        let live_gpu = detect_active_physical_display_gpu();
        let (explicit_adapter, explicit_enc, log_override) = detect_sunshine_conf_overrides();
        let probed_enc = if include_recent_sunshine_probe {
            detect_sunshine_recent_probed_encoder(log_override)
        } else {
            None
        };
        let effective_pinned = if !policy.pinned_gpu.trim().is_empty() {
            policy.pinned_gpu.trim()
        } else {
            explicit_adapter.as_deref().unwrap_or("")
        };
        let target_gpu = select_effective_vdd_gpu(
            effective_pinned,
            explicit_enc.as_deref(),
            probed_enc.as_deref(),
            &installed_gpus,
            live_gpu,
            existing_gpu,
        );
        let mut xml_changed = false;
        if let (Some(path), Some(xml)) = (xml_path, cur_xml) {
            let updated_xml = replace_vdd_xml_friendlyname(&xml, &target_gpu);
            if updated_xml != xml {
                xml_changed = std::fs::write(&path, updated_xml).is_ok();
            }
        }
        vdd_log(&format!(
            "aligned VDD gpu={target_gpu} pinned={effective_pinned:?} explicit_enc={explicit_enc:?} probed_enc={probed_enc:?} xml_changed={xml_changed}"
        ));
        xml_changed
    }

    fn enable_per_monitor_v2_dpi() {
        use std::sync::Once;
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe {
            let user32 = wide("user32.dll");
            let hmod = LoadLibraryW(user32.as_ptr());
            if !hmod.is_null() {
                let proc_ptr =
                    GetProcAddress(hmod, c"SetProcessDpiAwarenessContext".as_ptr().cast());
                if !proc_ptr.is_null() {
                    type SetDpiFn = unsafe extern "system" fn(*mut c_void) -> i32;
                    let func: SetDpiFn = std::mem::transmute(proc_ptr);
                    let _ = func(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 as *mut c_void);
                }
                FreeLibrary(hmod);
            }
        });
    }

    fn is_window_cloaked(hwnd: *mut c_void) -> bool {
        use std::sync::OnceLock;
        type DwmGetAttrFn =
            unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32;
        static DWM_FN: OnceLock<Option<DwmGetAttrFn>> = OnceLock::new();
        let func = *DWM_FN.get_or_init(|| unsafe {
            let dll = wide("dwmapi.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            let proc_ptr = GetProcAddress(hmod, c"DwmGetWindowAttribute".as_ptr().cast());
            if proc_ptr.is_null() {
                FreeLibrary(hmod);
                return None;
            }
            Some(std::mem::transmute::<*mut c_void, DwmGetAttrFn>(proc_ptr))
        });
        if let Some(f) = func {
            let mut cloaked: u32 = 0;
            let hr = unsafe {
                f(
                    hwnd,
                    DWMWA_CLOAKED,
                    (&mut cloaked as *mut u32) as *mut c_void,
                    std::mem::size_of::<u32>() as u32,
                )
            };
            hr == 0 && cloaked != 0
        } else {
            false
        }
    }

    fn is_shell_chrome_class(hwnd: *mut c_void) -> bool {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return true;
        }
        let cls = String::from_utf16_lossy(&buf[..len as usize]);
        matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Shell_InputSwitchTopLevelWindow"
                | "Windows.UI.Core.CoreWindow"
                | "Windows.UI.Input.InputSite.WindowClass"
                | "ApplicationFrameInputSinkWindow"
                | "DummyDWMListenerWindow"
                | "EdgeUiInputTopWndClass"
                | "NativeHWNDHost"
                | "TopLevelWindowForOverflowXamlIsland"
                | "Xaml_WindowedPopupClass"
                | "ForegroundStaging"
                | "MultitaskingViewFrame"
                | "TaskListThumbnailWnd"
                | "NotifyIconOverflowWindow"
                | "tooltips_class32"
                | "#32768"
                | "ComboLBox"
                | "MSCTFIME UI"
                | "IME"
        )
    }

    fn is_window_responsive(hwnd: *mut c_void) -> bool {
        unsafe {
            if IsWindow(hwnd) == 0 || IsHungAppWindow(hwnd) != 0 {
                return false;
            }
            let mut res: usize = 0;
            SendMessageTimeoutW(
                hwnd,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                150,
                &mut res,
            ) != 0
        }
    }

    fn is_candidate_app_window(hwnd: *mut c_void) -> bool {
        unsafe {
            if IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 {
                return false;
            }
            if is_shell_chrome_class(hwnd) || is_window_cloaked(hwnd) {
                return false;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW) != 0 && (ex & WS_EX_APPWINDOW) == 0 {
                // Allow real owned dialog boxes (#32770) even if marked toolwindow,
                // while skipping tiny OSDs, tooltips, and desktop overlays.
                let owner = GetWindow(hwnd, GW_OWNER);
                if owner.is_null() {
                    return false;
                }
                let mut cls_buf = [0u16; 32];
                let len = GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
                let is_dialog = len > 0
                    && String::from_utf16_lossy(&cls_buf[..len as usize]) == "#32770";
                if !is_dialog {
                    return false;
                }
            }
            true
        }
    }

    unsafe extern "system" fn collect_hwnd_cb(hwnd: *mut c_void, l_param: isize) -> i32 {
        let list = &mut *(l_param as *mut Vec<*mut c_void>);
        if is_candidate_app_window(hwnd) {
            list.push(hwnd);
        }
        1
    }

    fn enumerate_candidate_windows() -> Vec<*mut c_void> {
        let mut hwnds: Vec<*mut c_void> = Vec::new();
        unsafe {
            let _ = EnumWindows(
                collect_hwnd_cb,
                (&mut hwnds as *mut Vec<*mut c_void>) as isize,
            );
        }
        hwnds
    }

    fn capture_pre_stream_windows() -> std::collections::HashMap<usize, SavedWindowState> {
        enable_per_monitor_v2_dpi();
        let mut map = std::collections::HashMap::new();
        for hwnd in enumerate_candidate_windows() {
            unsafe {
                let mut pid: u32 = 0;
                let _ = GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == 0 {
                    continue;
                }
                let mut wr = Rect::default();
                if GetWindowRect(hwnd, &mut wr) == 0 {
                    continue;
                }
                let mut wp = WindowPlacement {
                    length: std::mem::size_of::<WindowPlacement>() as u32,
                    ..Default::default()
                };
                if GetWindowPlacement(hwnd, &mut wp) == 0 {
                    continue;
                }
                map.insert(
                    hwnd as usize,
                    SavedWindowState {
                        hwnd: hwnd as usize,
                        pid,
                        was_maximized: IsZoomed(hwnd) != 0,
                        was_minimized: IsIconic(hwnd) != 0,
                        orig_rect: wr.into(),
                        orig_normal_work: wp.rc_normal_position.into(),
                        orig_show_cmd: wp.show_cmd,
                        orig_flags: wp.flags,
                    },
                );
            }
        }
        map
    }

    fn primary_monitor_info() -> Option<(*mut c_void, MonitorInfo)> {
        let origin = Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        };
        unsafe {
            let hmon = MonitorFromRect(&origin, MONITOR_DEFAULTTOPRIMARY);
            if hmon.is_null() {
                return None;
            }
            let mut mi = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return None;
            }
            Some((hmon, mi))
        }
    }

    /// Windows `WINDOWPLACEMENT.rcNormalPosition` is ALWAYS offset relative to the Primary
    /// monitor's taskbar/work-area origin (`rcWork - rcMonitor`), regardless of which monitor is streamed.
    fn primary_work_offset() -> (i32, i32) {
        if let Some((_, mi)) = primary_monitor_info() {
            (
                mi.rc_work.left - mi.rc_monitor.left,
                mi.rc_work.top - mi.rc_monitor.top,
            )
        } else {
            (0, 0)
        }
    }

    struct EnumMonitorSearch {
        target: String,
        found: Option<(*mut c_void, MonitorInfo)>,
    }

    unsafe extern "system" fn find_monitor_by_name_cb(
        hmon: *mut c_void,
        _hdc: *mut c_void,
        _rc: *mut Rect,
        l_param: isize,
    ) -> i32 {
        let ctx = &mut *(l_param as *mut EnumMonitorSearch);
        let mut mi_ex = MonitorInfoExW::default();
        if GetMonitorInfoW(hmon, (&mut mi_ex as *mut MonitorInfoExW) as *mut MonitorInfo) == 0 {
            return 1;
        }
        let gdi_name = utf16_to_string(&mi_ex.sz_device);
        if gdi_name.eq_ignore_ascii_case(&ctx.target) {
            ctx.found = Some((hmon, mi_ex.base));
            return 0;
        }
        let target_lower = ctx.target.to_ascii_lowercase();
        let mut dd = DisplayDeviceW {
            cb: std::mem::size_of::<DisplayDeviceW>() as u32,
            device_name: [0; 32],
            device_string: [0; 128],
            state_flags: 0,
            device_id: [0; 128],
            device_key: [0; 128],
        };
        if EnumDisplayDevicesW(
            mi_ex.sz_device.as_ptr(),
            0,
            &mut dd,
            EDD_GET_DEVICE_INTERFACE_NAME,
        ) != 0
        {
            let dev_id = utf16_to_string(&dd.device_id).to_ascii_lowercase();
            let dev_name = utf16_to_string(&dd.device_name).to_ascii_lowercase();
            if dev_id == target_lower
                || dev_id.contains(&target_lower)
                || dev_name == target_lower
            {
                ctx.found = Some((hmon, mi_ex.base));
                return 0;
            }
        }
        1
    }

    /// Resolve the authoritative monitor being streamed by Sunshine: honors `output_name` in
    /// `sunshine.conf` if explicitly configured (cached per process to avoid repeated disk I/O),
    /// falling back to Windows Primary `(0, 0)`.
    fn resolve_stream_monitor_info() -> Option<(*mut c_void, MonitorInfo)> {
        static CACHED_OUTPUT_NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        let configured_opt = CACHED_OUTPUT_NAME.get_or_init(read_configured_output_name);
        if let Some(configured) = configured_opt.clone() {
            let mut ctx = EnumMonitorSearch {
                target: configured,
                found: None,
            };
            unsafe {
                let _ = EnumDisplayMonitors(
                    null_mut(),
                    null(),
                    find_monitor_by_name_cb,
                    (&mut ctx as *mut EnumMonitorSearch) as isize,
                );
            }
            if let Some(matched) = ctx.found {
                return Some(matched);
            }
        }
        primary_monitor_info()
    }

    fn merge_and_save_window_snapshot(new_records: &[SavedWindowState]) {
        if new_records.is_empty() {
            return;
        }
        let win_snap = window_snapshot_path();
        if is_symlink_or_reparse(&win_snap)
            || win_snap.parent().is_some_and(is_symlink_or_reparse)
        {
            return;
        }
        let mut existing: Vec<SavedWindowState> = std::fs::read_to_string(&win_snap)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let mut seen: std::collections::HashSet<usize> =
            existing.iter().map(|r| r.hwnd).collect();
        let mut added = false;
        for rec in new_records {
            if seen.insert(rec.hwnd) {
                existing.push(rec.clone());
                added = true;
            }
        }
        if !added && win_snap.exists() {
            return;
        }
        if let Ok(json) = serde_json::to_vec(&existing) {
            let tmp = win_snap.with_extension(format!("json.{}.tmp", std::process::id()));
            if is_symlink_or_reparse(&tmp) {
                let _ = std::fs::remove_file(&tmp);
            }
            if std::fs::write(&tmp, &json).is_ok() {
                let moved = unsafe {
                    MoveFileExW(
                        wide(&tmp.to_string_lossy()).as_ptr(),
                        wide(&win_snap.to_string_lossy()).as_ptr(),
                        MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                    )
                };
                if moved == 0 && std::fs::rename(&tmp, &win_snap).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    /// Ensure a single window sits cleanly inside the streamed monitor (`stream_hmon`), handling
    /// normal, maximized, borderless-fullscreen, and minimized windows without async flicker.
    #[allow(clippy::too_many_arguments)]
    fn confine_window_to_stream_monitor(
        hwnd: *mut c_void,
        stream_hmon: *mut c_void,
        stream_mon: RectBox,
        stream_work: RectBox,
        work_dx: i32,
        work_dy: i32,
        active_monitors: usize,
        pre_capture: &std::collections::HashMap<usize, SavedWindowState>,
    ) -> Option<(SavedWindowState, bool)> {
        if !is_candidate_app_window(hwnd) || !is_window_responsive(hwnd) {
            return None;
        }
        unsafe {
            let mut pid: u32 = 0;
            let _ = GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 {
                return None;
            }
            let is_min = IsIconic(hwnd) != 0;
            let mut wp = WindowPlacement {
                length: std::mem::size_of::<WindowPlacement>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut wp) == 0 {
                return None;
            }

            if is_min {
                let norm_screen = Rect {
                    left: wp.rc_normal_position.left + work_dx,
                    top: wp.rc_normal_position.top + work_dy,
                    right: wp.rc_normal_position.right + work_dx,
                    bottom: wp.rc_normal_position.bottom + work_dy,
                };
                let src_hmon = MonitorFromRect(&norm_screen, MONITOR_DEFAULTTONEAREST);
                if src_hmon == stream_hmon
                    && is_rect_confined_to_monitor(norm_screen.into(), stream_mon)
                {
                    return None;
                }
                let mut src_mi = MonitorInfo {
                    cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                    ..Default::default()
                };
                let src_work: RectBox =
                    if !src_hmon.is_null() && GetMonitorInfoW(src_hmon, &mut src_mi) != 0 {
                        src_mi.rc_work.into()
                    } else {
                        stream_work
                    };
                let mapped_screen =
                    map_rect_to_work_area(norm_screen.into(), src_work, stream_work);
                let mut new_wp = wp;
                new_wp.show_cmd = SW_SHOWMINIMIZED;
                new_wp.rc_normal_position = Rect {
                    left: mapped_screen.left - work_dx,
                    top: mapped_screen.top - work_dy,
                    right: mapped_screen.right - work_dx,
                    bottom: mapped_screen.bottom - work_dy,
                };
                if SetWindowPlacement(hwnd, &new_wp) != 0 {
                    let rec = pre_capture.get(&(hwnd as usize)).cloned().unwrap_or(
                        SavedWindowState {
                            hwnd: hwnd as usize,
                            pid,
                            was_maximized: false,
                            was_minimized: true,
                            orig_rect: norm_screen.into(),
                            orig_normal_work: wp.rc_normal_position.into(),
                            orig_show_cmd: wp.show_cmd,
                            orig_flags: wp.flags,
                        },
                    );
                    return Some((rec, true));
                }
                return None;
            }

            let mut wr = Rect::default();
            if GetWindowRect(hwnd, &mut wr) == 0 {
                return None;
            }
            let wr_box: RectBox = wr.into();
            if wr_box.right - wr_box.left <= 0 || wr_box.bottom - wr_box.top <= 0 {
                return None;
            }
            let win_hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let was_max = IsZoomed(hwnd) != 0;
            let on_other_monitor = !win_hmon.is_null() && win_hmon != stream_hmon;
            let norm_screen_rect = Rect {
                left: wp.rc_normal_position.left + work_dx,
                top: wp.rc_normal_position.top + work_dy,
                right: wp.rc_normal_position.right + work_dx,
                bottom: wp.rc_normal_position.bottom + work_dy,
            };

            let needs_move = if on_other_monitor {
                true
            } else if was_max {
                false
            } else if active_monitors > 1 {
                !is_rect_confined_to_monitor(wr_box, stream_mon)
            } else {
                !is_rect_mostly_inside(wr_box, stream_work)
            };

            // Even if a window is ALREADY maximized on the streamed monitor, rewrite its stored
            // restore rect if it still points at another monitor so un-maximizing stays on-stream.
            if !needs_move {
                if was_max {
                    let norm_hmon = MonitorFromRect(&norm_screen_rect, MONITOR_DEFAULTTONEAREST);
                    if !norm_hmon.is_null() && norm_hmon != stream_hmon {
                        let mut norm_mi = MonitorInfo {
                            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                            ..Default::default()
                        };
                        let norm_src_work: RectBox = if GetMonitorInfoW(norm_hmon, &mut norm_mi) != 0
                        {
                            norm_mi.rc_work.into()
                        } else {
                            stream_work
                        };
                        let mapped_norm = map_rect_to_work_area(
                            norm_screen_rect.into(),
                            norm_src_work,
                            stream_work,
                        );
                        let mut fixed_wp = wp;
                        fixed_wp.show_cmd = SW_SHOWMAXIMIZED;
                        fixed_wp.rc_normal_position = Rect {
                            left: mapped_norm.left - work_dx,
                            top: mapped_norm.top - work_dy,
                            right: mapped_norm.right - work_dx,
                            bottom: mapped_norm.bottom - work_dy,
                        };
                        if SetWindowPlacement(hwnd, &fixed_wp) != 0 {
                            let rec = pre_capture.get(&(hwnd as usize)).cloned().unwrap_or(
                                SavedWindowState {
                                    hwnd: hwnd as usize,
                                    pid,
                                    was_maximized: true,
                                    was_minimized: false,
                                    orig_rect: wr_box,
                                    orig_normal_work: wp.rc_normal_position.into(),
                                    orig_show_cmd: wp.show_cmd,
                                    orig_flags: wp.flags,
                                },
                            );
                            return Some((rec, false));
                        }
                    }
                }
                return None;
            }

            let mut src_mi = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            let (src_mon, src_work): (RectBox, RectBox) =
                if !win_hmon.is_null() && GetMonitorInfoW(win_hmon, &mut src_mi) != 0 {
                    (src_mi.rc_monitor.into(), src_mi.rc_work.into())
                } else {
                    (stream_mon, stream_work)
                };

            let is_borderless_fs = !was_max
                && (wr_box.left - src_mon.left).abs() <= 4
                && (wr_box.top - src_mon.top).abs() <= 4
                && (wr_box.right - src_mon.right).abs() <= 4
                && (wr_box.bottom - src_mon.bottom).abs() <= 4;

            let target = if is_borderless_fs {
                stream_mon
            } else if was_max {
                map_rect_to_work_area(norm_screen_rect.into(), src_work, stream_work)
            } else {
                map_rect_to_work_area(wr_box, src_work, stream_work)
            };
            let tw = (target.right - target.left).max(1);
            let th = (target.bottom - target.top).max(1);

            let ok = if was_max {
                let mut norm_wp = wp;
                norm_wp.show_cmd = SW_SHOWNORMAL;
                norm_wp.rc_normal_position = Rect {
                    left: target.left - work_dx,
                    top: target.top - work_dy,
                    right: target.right - work_dx,
                    bottom: target.bottom - work_dy,
                };
                let _ = SetWindowPlacement(hwnd, &norm_wp);
                let moved = SetWindowPos(
                    hwnd,
                    null_mut(),
                    target.left,
                    target.top,
                    tw,
                    th,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                ) != 0;
                let mut max_wp = norm_wp;
                max_wp.show_cmd = SW_SHOWMAXIMIZED;
                let max_ok = SetWindowPlacement(hwnd, &max_wp) != 0;
                moved || max_ok
            } else {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    target.left,
                    target.top,
                    tw,
                    th,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                ) != 0
            };

            if ok {
                let rec = pre_capture.get(&(hwnd as usize)).cloned().unwrap_or(
                    SavedWindowState {
                        hwnd: hwnd as usize,
                        pid,
                        was_maximized: was_max,
                        was_minimized: false,
                        orig_rect: wr_box,
                        orig_normal_work: wp.rc_normal_position.into(),
                        orig_show_cmd: wp.show_cmd,
                        orig_flags: wp.flags,
                    },
                );
                Some((rec, false))
            } else {
                None
            }
        }
    }

    /// Force all visible/minimized top-level application windows onto the streamed monitor
    /// (regardless of how many other monitors are connected) and merge pre-stream positions
    /// into `window_snapshot.json` so disconnect restores them cleanly.
    fn gather_windows_to_stream_monitor(
        pre_capture: &std::collections::HashMap<usize, SavedWindowState>,
        pull_cursor: bool,
        log_even_if_zero: bool,
    ) {
        enable_per_monitor_v2_dpi();
        let Some((stream_hmon, stream_mi)) = resolve_stream_monitor_info() else {
            return;
        };
        let stream_mon: RectBox = stream_mi.rc_monitor.into();
        let stream_work: RectBox = stream_mi.rc_work.into();
        let (work_dx, work_dy) = primary_work_offset();

        let active_monitors = active_monitor_count_fast();

        let mut moved_visible = 0u32;
        let mut moved_minimized = 0u32;
        let mut saved: Vec<SavedWindowState> = Vec::new();

        for hwnd in enumerate_candidate_windows() {
            if let Some((rec, was_min)) = confine_window_to_stream_monitor(
                hwnd,
                stream_hmon,
                stream_mon,
                stream_work,
                work_dx,
                work_dy,
                active_monitors,
                pre_capture,
            ) {
                if was_min {
                    moved_minimized += 1;
                } else {
                    moved_visible += 1;
                }
                saved.push(rec);
            }
        }

        if pull_cursor {
            unsafe {
                let mut pt = Point::default();
                if GetCursorPos(&mut pt) != 0 {
                    let inside = pt.x >= stream_mon.left
                        && pt.x < stream_mon.right
                        && pt.y >= stream_mon.top
                        && pt.y < stream_mon.bottom;
                    if !inside {
                        let cx = stream_work.left + (stream_work.right - stream_work.left) / 2;
                        let cy = stream_work.top + (stream_work.bottom - stream_work.top) / 2;
                        let _ = SetCursorPos(cx, cy);
                    }
                }
            }
        }

        merge_and_save_window_snapshot(&saved);

        if log_even_if_zero || moved_visible > 0 || moved_minimized > 0 {
            vdd_log(&format!(
                "gather_windows_to_stream: active_monitors={active_monitors} stream=({},{})-({},{}) moved_visible={moved_visible} moved_minimized={moved_minimized}",
                stream_mon.left, stream_mon.top, stream_mon.right, stream_mon.bottom
            ));
        }
    }

    fn restore_window_positions() {
        let win_snap = window_snapshot_path();
        if !win_snap.exists() {
            return;
        }
        enable_per_monitor_v2_dpi();
        let saved: Vec<SavedWindowState> = std::fs::read_to_string(&win_snap)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let _ = std::fs::remove_file(&win_snap);
        if saved.is_empty() {
            return;
        }
        let (work_dx, work_dy) = primary_work_offset();

        let total = saved.len();
        let mut restored = 0u32;
        let mut skipped_gone = 0u32;
        let mut skipped_offscreen = 0u32;
        for item in saved {
            let hwnd = item.hwnd as *mut c_void;
            if hwnd.is_null() || !is_window_responsive(hwnd) {
                skipped_gone += 1;
                continue;
            }
            unsafe {
                let mut cur_pid: u32 = 0;
                let _ = GetWindowThreadProcessId(hwnd, &mut cur_pid);
                if cur_pid == 0 || cur_pid != item.pid {
                    skipped_gone += 1;
                    continue;
                }
                // Verify target coordinates still intersect an active monitor (never push off-screen).
                let check_rect = if item.was_minimized || item.was_maximized {
                    Rect {
                        left: item.orig_normal_work.left + work_dx,
                        top: item.orig_normal_work.top + work_dy,
                        right: item.orig_normal_work.right + work_dx,
                        bottom: item.orig_normal_work.bottom + work_dy,
                    }
                } else {
                    item.orig_rect.into()
                };
                if MonitorFromRect(&check_rect, MONITOR_DEFAULTTONULL).is_null() {
                    skipped_offscreen += 1;
                    continue;
                }

                if item.was_minimized {
                    if IsIconic(hwnd) != 0 {
                        let mut wp = WindowPlacement {
                            length: std::mem::size_of::<WindowPlacement>() as u32,
                            ..Default::default()
                        };
                        if GetWindowPlacement(hwnd, &mut wp) != 0 {
                            wp.rc_normal_position = item.orig_normal_work.into();
                            wp.flags = item.orig_flags;
                            wp.show_cmd = SW_SHOWMINIMIZED;
                            if SetWindowPlacement(hwnd, &wp) != 0 {
                                restored += 1;
                            }
                        }
                    } else {
                        let w = (check_rect.right - check_rect.left).max(1);
                        let h = (check_rect.bottom - check_rect.top).max(1);
                        if SetWindowPos(
                            hwnd,
                            null_mut(),
                            check_rect.left,
                            check_rect.top,
                            w,
                            h,
                            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                        ) != 0
                        {
                            restored += 1;
                        }
                    }
                } else if item.was_maximized {
                    let w = (check_rect.right - check_rect.left).max(1);
                    let h = (check_rect.bottom - check_rect.top).max(1);
                    let mut wp = WindowPlacement {
                        length: std::mem::size_of::<WindowPlacement>() as u32,
                        ..Default::default()
                    };
                    if GetWindowPlacement(hwnd, &mut wp) != 0 {
                        wp.rc_normal_position = item.orig_normal_work.into();
                        wp.flags = item.orig_flags;
                        if IsIconic(hwnd) != 0 {
                            // User minimized this window during the stream -> preserve minimized state
                            // while restoring its normal-position monitor coordinates.
                            wp.show_cmd = SW_SHOWMINIMIZED;
                            if SetWindowPlacement(hwnd, &wp) != 0 {
                                restored += 1;
                            }
                        } else {
                            wp.show_cmd = SW_SHOWNORMAL;
                            let _ = SetWindowPlacement(hwnd, &wp);
                            let moved = SetWindowPos(
                                hwnd,
                                null_mut(),
                                check_rect.left,
                                check_rect.top,
                                w,
                                h,
                                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                            ) != 0;
                            wp.show_cmd = SW_SHOWMAXIMIZED;
                            let max_ok = SetWindowPlacement(hwnd, &wp) != 0;
                            if moved || max_ok {
                                restored += 1;
                            }
                        }
                    }
                } else {
                    let w = (item.orig_rect.right - item.orig_rect.left).max(1);
                    let h = (item.orig_rect.bottom - item.orig_rect.top).max(1);
                    if SetWindowPos(
                        hwnd,
                        null_mut(),
                        item.orig_rect.left,
                        item.orig_rect.top,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    ) != 0
                    {
                        restored += 1;
                    }
                }
            }
        }
        vdd_log(&format!(
            "restore_window_positions: total={total} restored={restored} skipped_gone={skipped_gone} skipped_offscreen={skipped_offscreen}"
        ));
    }

    unsafe extern "system" fn collect_monitor_rect_cb(
        hmon: *mut c_void,
        _hdc: *mut c_void,
        _lprc: *mut Rect,
        dw_data: isize,
    ) -> i32 {
        let rects = &mut *(dw_data as *mut Vec<RectBox>);
        let mut mi = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            rc_monitor: Rect::default(),
            rc_work: Rect::default(),
            dw_flags: 0,
        };
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            rects.push(mi.rc_monitor.into());
        }
        1
    }

    /// Always run 1 rescue pass after `cmd_down` / `cmd_recover` so no real visible window
    /// stays stranded off-screen after removing `MttVDD`, even when `auto_gather_windows=false`.
    fn rescue_offscreen_windows() {
        enable_per_monitor_v2_dpi();
        let Some((_, primary_mi)) = primary_monitor_info() else {
            return;
        };
        let primary_work: RectBox = primary_mi.rc_work.into();
        let work_w = (primary_work.right - primary_work.left).max(1);
        let work_h = (primary_work.bottom - primary_work.top).max(1);

        let mut monitors: Vec<RectBox> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(
                null_mut(),
                null(),
                collect_monitor_rect_cb,
                (&mut monitors as *mut Vec<RectBox>) as isize,
            );
        }
        if monitors.is_empty() {
            monitors.push(primary_mi.rc_monitor.into());
        }

        let mut rescued = 0u32;
        for hwnd in enumerate_candidate_windows() {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    continue;
                }
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                if (ex & WS_EX_NOACTIVATE) != 0 {
                    continue;
                }
                if !is_window_responsive(hwnd) {
                    continue;
                }
                let mut r = Rect::default();
                if GetWindowRect(hwnd, &mut r) == 0 {
                    continue;
                }
                let w = r.right - r.left;
                let h = r.bottom - r.top;
                if w < 24 || h < 24 {
                    continue;
                }
                let cx = r.left + w / 2;
                let cy = r.top + h / 2;
                let on_any = monitors.iter().any(|m| {
                    cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom
                });
                if on_any {
                    continue;
                }

                let was_max = IsZoomed(hwnd) != 0;
                if was_max {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                let resizable = (style & WS_THICKFRAME) != 0;
                let new_w = if resizable { w.min(work_w) } else { w };
                let new_h = if resizable { h.min(work_h) } else { h };
                let new_x = if new_w >= work_w {
                    primary_work.left
                } else {
                    primary_work.left + (work_w - new_w) / 2
                };
                let new_y = if new_h >= work_h {
                    primary_work.top
                } else {
                    primary_work.top + (work_h - new_h) / 2
                };
                let flags = SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | SWP_FRAMECHANGED
                    | if resizable { 0 } else { SWP_NOSIZE };
                if SetWindowPos(hwnd, null_mut(), new_x, new_y, new_w, new_h, flags) != 0 {
                    if was_max {
                        let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED as i32);
                    }
                    rescued += 1;
                }
            }
        }
        vdd_log(&format!(
            "rescue_offscreen_windows: monitors={} rescued={rescued}",
            monitors.len()
        ));
    }

    pub(crate) fn find_process_pid_by_name(exe_name: &str) -> Option<u32> {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap as isize == -1 {
                return None;
            }
            let mut pe = ProcessEntry32W::default();
            let mut found = None;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    if pe.th32_process_id != 0 {
                        let name = utf16_to_string(&pe.sz_exe_file);
                        if name.eq_ignore_ascii_case(exe_name) {
                            found = Some(pe.th32_process_id);
                            break;
                        }
                    }
                    pe.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            found
        }
    }

    fn is_reload_marker_fresh(max_age_secs: u64) -> bool {
        let p = engine_reload_lock_path();
        if !p.exists() {
            return false;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(ts) = txt.trim().parse::<u64>() {
                return now.saturating_sub(ts) <= max_age_secs;
            }
        }
        if let Ok(meta) = std::fs::metadata(&p) {
            if let Ok(mod_t) = meta.modified() {
                if let Ok(age) = std::time::SystemTime::now().duration_since(mod_t) {
                    return age.as_secs() <= max_age_secs;
                }
            }
        }
        false
    }

    fn stop_ishine_engine_service() {
        let _ = std::fs::remove_file(stream_active_flag_path());
        let _ = silent_cmd("sc.exe")
            .args(["stop", "iShineEngine"])
            .output();
        for _ in 0..30 {
            if let Ok(out) = silent_cmd("sc.exe")
                .args(["query", "iShineEngine"])
                .output()
            {
                let text = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                if text.contains("STOPPED") || text.contains("1060") {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn write_stream_active_flag() {
        let p = stream_active_flag_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = std::fs::write(&p, ts.to_string());
    }

    fn remove_stream_active_flag_and_wait() {
        let p = stream_active_flag_path();
        let existed = p.exists();
        let _ = std::fs::remove_file(&p);
        if existed {
            // Let `guard-stream` observe flag removal on its <=250ms timer and exit
            // BEFORE restoring display topology / original window positions.
            std::thread::sleep(Duration::from_millis(350));
        }
    }

    fn spawn_stream_guard_child() -> Option<std::process::Child> {
        let exe = std::env::current_exe().ok()?;
        let mut c = Command::new(&exe);
        c.arg("guard-stream")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        c.spawn().ok()
    }

    static GUARD_STREAM_FLAG_ALIVE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static GUARD_ACTIVE_MONITORS: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(1);
    static GUARD_BLANK_PHYSICAL: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    pub(crate) fn should_skip_guard_event(
        event: u32,
        active_monitors: usize,
        blank_physical: bool,
    ) -> bool {
        event == EVENT_OBJECT_SHOW && active_monitors <= 1 && blank_physical
    }

    pub(crate) fn should_poll_engine_pid(
        has_sunshine_handle: bool,
        reload_active: bool,
        in_reload: bool,
        handle_just_signaled: bool,
        elapsed_since_poll_ms: u64,
    ) -> bool {
        if reload_active {
            return false;
        }
        if handle_just_signaled {
            return true;
        }
        if has_sunshine_handle && !in_reload {
            return false;
        }
        elapsed_since_poll_ms >= 1000
    }

    unsafe extern "system" fn guard_win_event_proc(
        _h_hook: *mut c_void,
        event: u32,
        hwnd: *mut c_void,
        id_object: i32,
        id_child: i32,
        _id_event_thread: u32,
        _dwms_event_time: u32,
    ) {
        if id_object != OBJID_WINDOW || id_child != 0 || hwnd.is_null() {
            return;
        }
        if !GUARD_STREAM_FLAG_ALIVE.load(std::sync::atomic::Ordering::Relaxed) {
            PostQuitMessage(0);
            return;
        }
        let active_monitors = GUARD_ACTIVE_MONITORS
            .load(std::sync::atomic::Ordering::Relaxed)
            .max(1);
        if should_skip_guard_event(
            event,
            active_monitors,
            GUARD_BLANK_PHYSICAL.load(std::sync::atomic::Ordering::Relaxed),
        ) {
            return;
        }
        let lbtn_down = (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) != 0;
        let rbtn_down = (GetAsyncKeyState(VK_RBUTTON) as u16 & 0x8000) != 0;
        if lbtn_down || rbtn_down {
            return;
        }
        // Filter non-app windows (tooltips, popups, IME, overlays) BEFORE monitor/rect lookups.
        if !is_candidate_app_window(hwnd) {
            return;
        }
        let Some((stream_hmon, stream_mi)) = resolve_stream_monitor_info() else {
            return;
        };
        let stream_mon: RectBox = stream_mi.rc_monitor.into();
        let stream_work: RectBox = stream_mi.rc_work.into();
        let (work_dx, work_dy) = primary_work_offset();
        let empty_pre = std::collections::HashMap::new();
        if let Some((rec, _)) = confine_window_to_stream_monitor(
            hwnd,
            stream_hmon,
            stream_mon,
            stream_work,
            work_dx,
            work_dy,
            active_monitors,
            &empty_pre,
        ) {
            merge_and_save_window_snapshot(&[rec]);
        }
    }

    /// Continuous event-driven stream-monitor confinement daemon.
    /// Keeps EVERY newly opened, un-minimized, uncloaked, or moved application strictly inside the
    /// streamed monitor until `stream_active.flag` is removed by `cmd_down`/`cmd_recover` or
    /// `ishine-host.exe` exits.
    pub fn cmd_guard_stream() -> i32 {
        enable_per_monitor_v2_dpi();
        let policy = load_policy();
        if !stream_active_flag_path().exists() || !policy.auto_gather_windows {
            return 0;
        }
        unsafe {
            let mname = wide(r"Local\iShine_StreamGuard_v1");
            let h_mutex = CreateMutexW(null_mut(), 1, mname.as_ptr());
            if h_mutex.is_null() {
                return 0;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h_mutex);
                return 0;
            }

            GUARD_STREAM_FLAG_ALIVE.store(true, std::sync::atomic::Ordering::Relaxed);
            GUARD_BLANK_PHYSICAL.store(
                policy.blank_physical_displays,
                std::sync::atomic::Ordering::Relaxed,
            );
            GUARD_ACTIVE_MONITORS.store(
                active_monitor_count_fast(),
                std::sync::atomic::Ordering::Relaxed,
            );
            let mut h_sunshine: *mut c_void = find_engine_pid()
                .map(|pid| OpenProcess(SYNCHRONIZE, 0, pid))
                .unwrap_or(null_mut());

            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let events = [
                EVENT_OBJECT_SHOW,
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_MINIMIZEEND,
                EVENT_SYSTEM_MOVESIZEEND,
                EVENT_OBJECT_UNCLOAKED,
            ];
            let mut hooks: Vec<*mut c_void> = Vec::with_capacity(events.len());
            for ev in events {
                let h = SetWinEventHook(ev, ev, null_mut(), guard_win_event_proc, 0, 0, flags);
                if !h.is_null() {
                    hooks.push(h);
                }
            }
            let timer_id = SetTimer(null_mut(), 1, 250, null_mut());
            vdd_log(&format!(
                "cmd_guard_stream started hooks={} timer_id={timer_id} active_monitors={} blank_physical={}",
                hooks.len(),
                GUARD_ACTIVE_MONITORS.load(std::sync::atomic::Ordering::Relaxed),
                policy.blank_physical_displays
            ));

            let empty_pre = std::collections::HashMap::new();
            let mut ticks = 0u64;
            let mut msg = Msg::default();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_TIMER {
                    ticks = ticks.wrapping_add(1);
                    if !stream_active_flag_path().exists() {
                        GUARD_STREAM_FLAG_ALIVE
                            .store(false, std::sync::atomic::Ordering::Relaxed);
                        PostQuitMessage(0);
                        continue;
                    }
                    let active_monitors = active_monitor_count_fast();
                    GUARD_ACTIVE_MONITORS
                        .store(active_monitors, std::sync::atomic::Ordering::Relaxed);
                    // Every ~2 seconds verify ishine-host.exe is still alive (auto-clean on crash).
                    if ticks.is_multiple_of(8) {
                        let engine_dead = if !h_sunshine.is_null() {
                            if WaitForSingleObject(h_sunshine, 0) == WAIT_OBJECT_0 {
                                CloseHandle(h_sunshine);
                                h_sunshine = null_mut();
                                find_engine_pid().is_none()
                            } else {
                                false
                            }
                        } else if let Some(pid) = find_engine_pid() {
                            h_sunshine = OpenProcess(SYNCHRONIZE, 0, pid);
                            false
                        } else {
                            true
                        };
                        if engine_dead {
                            vdd_log("cmd_guard_stream: ishine-host.exe exited -> cleaning flag & stopping");
                            let _ = std::fs::remove_file(stream_active_flag_path());
                            GUARD_STREAM_FLAG_ALIVE
                                .store(false, std::sync::atomic::Ordering::Relaxed);
                            PostQuitMessage(0);
                            continue;
                        }
                    }
                    let lbtn_down = (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) != 0;
                    let rbtn_down = (GetAsyncKeyState(VK_RBUTTON) as u16 & 0x8000) != 0;
                    let sweep_mod = if active_monitors > 1 { 4 } else { 20 };
                    if !lbtn_down && !rbtn_down && ticks.is_multiple_of(sweep_mod) {
                        gather_windows_to_stream_monitor(&empty_pre, false, false);
                    }
                }
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }

            GUARD_STREAM_FLAG_ALIVE.store(false, std::sync::atomic::Ordering::Relaxed);
            if !h_sunshine.is_null() {
                CloseHandle(h_sunshine);
            }
            if timer_id != 0 {
                let _ = KillTimer(null_mut(), timer_id);
            }
            for h in hooks {
                let _ = UnhookWinEvent(h);
            }
            ReleaseMutex(h_mutex);
            CloseHandle(h_mutex);
            vdd_log("cmd_guard_stream exited cleanly");
        }
        0
    }

    /// Lightweight watcher spawned by `iShine.exe` (`vdd-ctl watch-host <ishine_pid>`).
    /// Immediately stops `iShineEngine` (`ishine-host.exe`) whenever EITHER
    /// `iShine.exe` OR `ishine-host.exe` is End-Tasked in Task Manager (outside intentional config
    /// reloads marked by `engine_reloading.lock`), and runs `cmd_recover()` so physical displays never stay blanked.
    pub fn cmd_watch_host(ishine_pid: u32) -> i32 {
        if ishine_pid == 0 {
            return 0;
        }
        unsafe {
            let mname = wide(&format!(r"Local\iShine_HostWatch_v1_{ishine_pid}"));
            let h_mutex = CreateMutexW(null_mut(), 1, mname.as_ptr());
            if h_mutex.is_null() {
                return 0;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h_mutex);
                return 0;
            }

            let h_ishine = OpenProcess(SYNCHRONIZE, 0, ishine_pid);
            if h_ishine.is_null() {
                // iShine.exe already terminated before watcher attached.
                if find_process_pid_by_name("iShine.exe").is_none() {
                    vdd_log(&format!(
                        "cmd_watch_host: iShine.exe pid={ishine_pid} already gone -> stopping iShineEngine"
                    ));
                    stop_ishine_engine_service();
                    restore_system_cursors();
                }
                ReleaseMutex(h_mutex);
                CloseHandle(h_mutex);
                return 0;
            }

            vdd_log(&format!("cmd_watch_host started ishine_pid={ishine_pid}"));
            let mut seen_sunshine_pid: Option<u32> = None;
            let mut h_sunshine: *mut c_void = null_mut();
            let mut sunshine_handle_signaled = false;
            let mut last_pid_poll: Option<Instant> = None;
            let mut reload_grace_until: Option<Instant> = None;
            let mut guard_child: Option<std::process::Child> = None;
            let mut cached_policy_mtime: Option<std::time::SystemTime> = None;
            let mut cached_auto_gather = false;

            loop {
                // Reap finished stream-guard child and launch `guard-stream` OUTSIDE Sunshine's
                // prep-cmd Job Object whenever `vdd-ctl up` writes `stream_active.flag`.
                if let Some(ch) = guard_child.as_mut() {
                    if matches!(ch.try_wait(), Ok(Some(_))) {
                        guard_child = None;
                    }
                }
                if guard_child.is_none() && stream_active_flag_path().exists() {
                    let pol_mtime = std::fs::metadata(policy_path())
                        .and_then(|m| m.modified())
                        .ok();
                    if cached_policy_mtime.is_none() || pol_mtime != cached_policy_mtime {
                        cached_auto_gather = load_policy().auto_gather_windows;
                        cached_policy_mtime = pol_mtime;
                    }
                    if cached_auto_gather {
                        guard_child = spawn_stream_guard_child();
                    }
                }

                let reload_active = is_reload_marker_fresh(25);
                if reload_active {
                    reload_grace_until = Some(Instant::now() + Duration::from_secs(3));
                    seen_sunshine_pid = None;
                    sunshine_handle_signaled = false;
                    if !h_sunshine.is_null() {
                        CloseHandle(h_sunshine);
                        h_sunshine = null_mut();
                    }
                }
                let in_reload = reload_active
                    || reload_grace_until.is_some_and(|until| Instant::now() < until);

                // If our kernel handle to `ishine-host.exe` signaled outside a reload window,
                // handle termination immediately without waiting for another Toolhelp32 scan.
                if sunshine_handle_signaled && !in_reload {
                    sunshine_handle_signaled = false;
                    if let Some(old_pid) = seen_sunshine_pid {
                        if !is_reload_marker_fresh(25) {
                            vdd_log(&format!(
                                "cmd_watch_host: ishine-host.exe pid={old_pid} terminated (kernel handle signaled) -> stopping iShineEngine & recovering"
                            ));
                            stop_ishine_engine_service();
                            let _ = cmd_recover();
                            break;
                        } else {
                            reload_grace_until = Some(Instant::now() + Duration::from_secs(3));
                            seen_sunshine_pid = None;
                        }
                    }
                }

                let elapsed_ms = last_pid_poll
                    .map(|t| t.elapsed().as_millis() as u64)
                    .unwrap_or(u64::MAX);
                if should_poll_engine_pid(
                    !h_sunshine.is_null(),
                    reload_active,
                    in_reload,
                    sunshine_handle_signaled,
                    elapsed_ms,
                ) {
                    sunshine_handle_signaled = false;
                    last_pid_poll = Some(Instant::now());
                    let cur_sun_pid = find_engine_pid();

                    if in_reload {
                        if !reload_active {
                            if let Some(pid) = cur_sun_pid {
                                seen_sunshine_pid = Some(pid);
                                if h_sunshine.is_null() {
                                    h_sunshine = OpenProcess(SYNCHRONIZE, 0, pid);
                                }
                            }
                        }
                    } else {
                        match (seen_sunshine_pid, cur_sun_pid) {
                            (None, Some(pid)) => {
                                seen_sunshine_pid = Some(pid);
                                if h_sunshine.is_null() {
                                    h_sunshine = OpenProcess(SYNCHRONIZE, 0, pid);
                                }
                            }
                            (Some(old_pid), None) => {
                                if !is_reload_marker_fresh(25) {
                                    vdd_log(&format!(
                                        "cmd_watch_host: ishine-host.exe pid={old_pid} terminated -> stopping iShineEngine & recovering"
                                    ));
                                    stop_ishine_engine_service();
                                    let _ = cmd_recover();
                                    break;
                                } else {
                                    reload_grace_until =
                                        Some(Instant::now() + Duration::from_secs(3));
                                    seen_sunshine_pid = None;
                                }
                            }
                            (Some(old_pid), Some(new_pid)) if new_pid != old_pid => {
                                if !is_reload_marker_fresh(25) {
                                    vdd_log(&format!(
                                        "cmd_watch_host: ishine-host.exe respawn detected ({old_pid} -> {new_pid}) -> stopping iShineEngine & recovering"
                                    ));
                                    stop_ishine_engine_service();
                                    let _ = cmd_recover();
                                    break;
                                } else {
                                    reload_grace_until =
                                        Some(Instant::now() + Duration::from_secs(3));
                                    seen_sunshine_pid = Some(new_pid);
                                    if !h_sunshine.is_null() {
                                        CloseHandle(h_sunshine);
                                    }
                                    h_sunshine = OpenProcess(SYNCHRONIZE, 0, new_pid);
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if !h_sunshine.is_null() {
                    let handles = [h_ishine, h_sunshine];
                    let rc = WaitForMultipleObjects(2, handles.as_ptr(), 0, 250);
                    if rc == WAIT_OBJECT_0 {
                        vdd_log(&format!(
                            "cmd_watch_host: iShine.exe pid={ishine_pid} exited -> stopping iShineEngine & recovering"
                        ));
                        stop_ishine_engine_service();
                        let _ = cmd_recover();
                        break;
                    } else if rc == WAIT_OBJECT_0 + 1 {
                        CloseHandle(h_sunshine);
                        h_sunshine = null_mut();
                        sunshine_handle_signaled = true;
                    }
                } else {
                    let rc = WaitForSingleObject(h_ishine, 250);
                    if rc == WAIT_OBJECT_0 {
                        vdd_log(&format!(
                            "cmd_watch_host: iShine.exe pid={ishine_pid} exited -> stopping iShineEngine & recovering"
                        ));
                        stop_ishine_engine_service();
                        let _ = cmd_recover();
                        break;
                    }
                }
            }

            if let Some(mut ch) = guard_child.take() {
                let _ = ch.kill();
                let _ = ch.wait();
            }
            if !h_sunshine.is_null() {
                CloseHandle(h_sunshine);
            }
            CloseHandle(h_ishine);
            ReleaseMutex(h_mutex);
            CloseHandle(h_mutex);
            vdd_log("cmd_watch_host exited cleanly");
        }
        0
    }

    fn refresh_vdd_path_for_target(
        fallback: DisplayConfigPathInfo,
        vdd_target: (Luid, u32),
    ) -> DisplayConfigPathInfo {
        if let Ok((all_paths, _)) = query_display_config(QDC_ALL_PATHS) {
            if let Some(p) = all_paths.iter().find(|p| {
                p.target_info.target_available != 0
                    && p.target_info.adapter_id == vdd_target.0
                    && p.target_info.id == vdd_target.1
            }) {
                return *p;
            }
            if let Some(p) = all_paths
                .iter()
                .find(|p| p.target_info.target_available != 0 && is_vdd_path(p))
            {
                return *p;
            }
        }
        fallback
    }

    /// Apply single-monitor VDD CCD topology with retry + WDDM extend prime + non-DB fallback.
    /// Prevents transient `rc=31` (`ERROR_GEN_FAILURE`) when `MttVDD` (`WUDFHost.exe`) finishes
    /// `EvtIddCxAdapterInitFinished` slightly after `target_available` flips to 1 on Win11 24H2+.
    fn apply_single_vdd_topology_with_retry(
        initial_path: DisplayConfigPathInfo,
        vdd_target: (Luid, u32),
    ) -> i32 {
        let base_flags = SDC_APPLY
            | SDC_USE_SUPPLIED_DISPLAY_CONFIG
            | SDC_ALLOW_CHANGES
            | SDC_NO_OPTIMIZATION;
        let db_flags = base_flags | SDC_SAVE_TO_DATABASE;
        let schedule: [(u64, bool, u32); 5] = [
            (0, false, db_flags),
            (250, false, db_flags),
            (450, false, db_flags),
            (300, true, db_flags),
            (350, false, base_flags),
        ];

        let mut last_rc = ERROR_SUCCESS;
        for (idx, (delay_ms, prime_extend, flags)) in schedule.into_iter().enumerate() {
            if delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            if prime_extend {
                let rc_ext = unsafe {
                    SetDisplayConfig(0, null(), 0, null(), SDC_APPLY | SDC_TOPOLOGY_EXTEND)
                };
                vdd_log(&format!(
                    "blank_physical prime EXTEND before retry attempt={} rc_ext={rc_ext}",
                    idx + 1
                ));
                std::thread::sleep(Duration::from_millis(300));
            }
            let mut vp = if idx == 0 {
                initial_path
            } else {
                refresh_vdd_path_for_target(initial_path, vdd_target)
            };
            vp.flags = DISPLAYCONFIG_PATH_ACTIVE;
            vp.source_info.id = 0;
            vp.source_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            vp.target_info.mode_info_idx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            vp.target_info.rotation = 1; // DISPLAYCONFIG_ROTATION_IDENTITY
            vp.target_info.scaling = 128; // DISPLAYCONFIG_SCALING_PREFERRED

            let rc = unsafe { SetDisplayConfig(1, &vp, 0, null(), flags) };
            if rc == ERROR_SUCCESS {
                if idx > 0 {
                    vdd_log(&format!(
                        "blank_physical SetDisplayConfig recovered on attempt={} (save_db={})",
                        idx + 1,
                        (flags & SDC_SAVE_TO_DATABASE) != 0
                    ));
                }
                return ERROR_SUCCESS;
            }
            last_rc = rc;
            vdd_log(&format!(
                "blank_physical SetDisplayConfig attempt={} failed rc={rc} (save_db={})",
                idx + 1,
                (flags & SDC_SAVE_TO_DATABASE) != 0
            ));
        }
        last_rc
    }

    pub fn cmd_up() -> i32 {
        let Some(_guard) = MutexGuard::lock() else {
            vdd_log("cmd_up aborted: failed to acquire global mutex");
            return 3;
        };
        let policy = load_policy();
        let pre_windows = if policy.auto_gather_windows {
            capture_pre_stream_windows()
        } else {
            std::collections::HashMap::new()
        };
        vdd_log(&format!(
            "cmd_up start enabled={} always_vdd={} blank_physical={} auto_gather={} mode={}x{}@{}Hz",
            policy.enabled,
            policy.always_use_virtual_display,
            policy.blank_physical_displays,
            policy.auto_gather_windows,
            policy.width,
            policy.height,
            policy.refresh_rate
        ));
        if !policy.enabled {
            write_stream_active_flag();
            if policy.auto_gather_windows {
                gather_windows_to_stream_monitor(&pre_windows, true, true);
            }
            vdd_log("cmd_up skipped VDD (VDD disabled by policy)");
            return 0;
        }
        let inf = resolve_inf_path(&policy);
        let snap_file = snapshot_path();

        // 1. Inspect current active physical displays BEFORE touching VDD.
        let mut has_physical = false;
        let mut captured_phys_paths: Vec<DisplayConfigPathInfo> = Vec::new();
        let mut captured_modes: Vec<DisplayConfigModeInfo> = Vec::new();
        if let Ok((cur_paths, cur_modes)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) {
            captured_phys_paths = cur_paths.into_iter().filter(|p| !is_vdd_path(p)).collect();
            has_physical = !captured_phys_paths.is_empty();
            captured_modes = cur_modes;
        }

        // If physical monitor(s) are already ON and neither `always_use_virtual_display` nor
        // `blank_physical_displays` is enabled, keep streaming the physical display directly with zero flicker,
        // while forcing ALL existing & newly opened windows onto the streamed monitor.
        if has_physical && !policy.always_use_virtual_display && !policy.blank_physical_displays {
            write_stream_active_flag();
            if policy.auto_gather_windows {
                gather_windows_to_stream_monitor(&pre_windows, true, true);
            }
            vdd_log("cmd_up skipped VDD (physical display active, always_vdd=false, blank_physical=false)");
            return 0;
        }

        if !snap_file.exists() && !captured_phys_paths.is_empty() {
            let _ = save_snapshot_atomic(&snap_file, &captured_phys_paths, &captured_modes);
        }

        // 1.5 Dynamically align MttVDD <friendlyname> with Sunshine's active encoder / discrete GPU.
        // If MttVDD was pre-warmed on a stale GPU (e.g. old XML pointing at iGPU), detach it so
        // create_mttvdd_devnode reloads cleanly on the newly aligned GPU.
        let xml_changed = align_vdd_xml_gpu(&policy, &inf, true);
        if xml_changed && has_mttvdd_devnode() {
            vdd_log("cmd_up reloading MttVDD to apply aligned GPU");
            let _ = remove_all_mttvdd_devnodes();
            std::thread::sleep(Duration::from_millis(250));
        }

        let had_vdd_before = has_mttvdd_devnode();
        // 2. Dynamically attach Root\MttVDD devnode from signed Driver Store INF (idempotent if already present).
        if !create_mttvdd_devnode(&inf) {
            vdd_log(&format!("cmd_up ERROR: create_mttvdd_devnode failed inf={}", inf.display()));
            return 1;
        }

        // 3. Poll until Windows CCD enumerates the MttVDD virtual display target (max 4.5s).
        let deadline = Instant::now() + Duration::from_millis(4500);
        let mut vdd_path_opt: Option<DisplayConfigPathInfo> = None;
        while Instant::now() < deadline {
            if let Ok((all_paths, _)) = query_display_config(QDC_ALL_PATHS) {
                if let Some(p) = all_paths
                    .iter()
                    .find(|p| p.target_info.target_available != 0 && is_vdd_path(p))
                {
                    vdd_path_opt = Some(*p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(80));
        }

        let Some(vdd_path) = vdd_path_opt else {
            // Rollback cleanly if VDD target failed to materialize
            vdd_log("cmd_up ERROR: VDD target did not appear within 4.5s -> rolling back");
            let _ = remove_all_mttvdd_devnodes();
            let _ = std::fs::remove_file(&snap_file);
            return 1;
        };

        // Give freshly hotplugged MttVDD (WUDFHost.exe) a brief settle window so EvtIddCxAdapterInitFinished
        // completes before CCD applies a new topology (avoids Win11 24H2+ transient rc=31).
        if !had_vdd_before {
            std::thread::sleep(Duration::from_millis(250));
        }

        // 4. Configure display topology purely through CCD (with SDC_SAVE_TO_DATABASE on the
        //    `{Physical + MttVDD}` topology key so DispBrokerDesktopSvc / GPU panel services never
        //    revert physical blanking or VDD primary mid-stream; crashes/cmd_down remove Root\MttVDD
        //    so the independent `{Physical}` CCD topology always restores untouched).
        let vdd_target = (vdd_path.target_info.adapter_id, vdd_path.target_info.id);
        if policy.blank_physical_displays || !has_physical {
            let pre_stream_audio_default = capture_current_default_render_endpoint();
            let rc = apply_single_vdd_topology_with_retry(vdd_path, vdd_target);
            if rc != ERROR_SUCCESS {
                // Immediate atomic rollback — never leave Host black-screened!
                vdd_log(&format!("cmd_up ERROR: SetDisplayConfig blank_physical failed rc={rc} -> rolling back"));
                let (rb_ok, _) = restore_physical_displays(&snap_file, false);
                std::thread::sleep(Duration::from_millis(150));
                let _ = remove_all_mttvdd_devnodes();
                if !rb_ok {
                    std::thread::sleep(Duration::from_millis(200));
                    let _ = restore_physical_displays(&snap_file, true);
                }
                let _ = std::fs::remove_file(&snap_file);
                return 2;
            }
            std::thread::sleep(Duration::from_millis(200));
            let _ = apply_vdd_mode_ccd(&policy, Some(vdd_target), true);
            let _ = verify_and_stabilize_blank_physical(vdd_target, &policy);
            ensure_stream_audio_fallback(pre_stream_audio_default);
        } else {
            // Always-VDD with physical displays ON:
            // Extend topology so physical displays stay lit, apply exact VDD resolution/Hz via CCD,
            // and promote VDD to Primary (0,0) with stabilization check.
            let mut rc_ext = unsafe {
                SetDisplayConfig(
                    0,
                    null(),
                    0,
                    null(),
                    SDC_APPLY | SDC_TOPOLOGY_EXTEND,
                )
            };
            if rc_ext != ERROR_SUCCESS {
                vdd_log(&format!("always_vdd extend attempt=1 failed rc={rc_ext} -> retrying"));
                std::thread::sleep(Duration::from_millis(300));
                rc_ext = unsafe {
                    SetDisplayConfig(
                        0,
                        null(),
                        0,
                        null(),
                        SDC_APPLY | SDC_TOPOLOGY_EXTEND,
                    )
                };
            }
            vdd_log(&format!("always_vdd extend rc={rc_ext}"));
            std::thread::sleep(Duration::from_millis(220));
            let _ = apply_vdd_mode_ccd(&policy, Some(vdd_target), true);
            verify_and_stabilize_vdd_primary(vdd_target);
        }

        write_stream_active_flag();
        if policy.auto_gather_windows {
            gather_windows_to_stream_monitor(&pre_windows, true, true);
            std::thread::sleep(Duration::from_millis(300));
            gather_windows_to_stream_monitor(&pre_windows, false, false);
        }
        vdd_log("cmd_up completed rc=0");
        0
    }

    pub fn cmd_down(force_remove: bool) -> i32 {
        let Some(_guard) = MutexGuard::lock() else {
            vdd_log("cmd_down aborted: failed to acquire global mutex");
            return 3;
        };
        // 0. Stop continuous stream-monitor guard FIRST so it never fights display/window restore.
        remove_stream_active_flag_and_wait();
        let snap_file = snapshot_path();
        let had_snap = snap_file.exists();
        let had_dev = has_mttvdd_devnode();

        // 1. Try restoring physical display topology from snapshot FIRST (stages 1-3 only while
        //    Root\MttVDD is attached so we NEVER load the `{Physical + MttVDD}` blanked CCD DB).
        let mut restored_ok = !had_snap;
        let mut expected_phys = 0usize;
        if had_snap {
            let (ok, exp) = restore_physical_displays(&snap_file, !had_dev);
            restored_ok = ok;
            expected_phys = exp;
            if restored_ok {
                std::thread::sleep(Duration::from_millis(220));
            }
        }

        // 2. Always remove Root\MttVDD on disconnect so VDD stays 100% detached while idle.
        let removed = if had_dev || force_remove {
            remove_all_mttvdd_devnodes()
        } else {
            0
        };

        // 3. E-HOST-02: If snapshot failed while MttVDD was attached (e.g. rc=1610 after ~10h sleep)
        //    or no snapshot existed, now that Root\MttVDD is removed, retry snapshot + `{Physical}` CCD DB.
        if !restored_ok && (had_snap || had_dev || removed > 0) {
            std::thread::sleep(Duration::from_millis(250));
            let (ok2, exp2) = restore_physical_displays(&snap_file, true);
            restored_ok = ok2;
            if exp2 > expected_phys {
                expected_phys = exp2;
            }
        }
        if restored_ok || !has_mttvdd_devnode() {
            let _ = std::fs::remove_file(&snap_file);
        }
        if had_snap || had_dev || removed > 0 {
            wait_for_physical_displays_ready(expected_phys, Duration::from_millis(2500));
        }
        restore_stream_audio_fallback();
        restore_window_positions();
        rescue_offscreen_windows();
        restore_system_cursors();
        // Final post-teardown sweep: catch any delayed non-present DISPLAY\MTT1337\* child monitor
        // node that Windows PnP finalized while physical displays/audio were restoring.
        let _ = remove_mttvdd_ghost_monitors();
        vdd_log(&format!(
            "cmd_down completed force={force_remove} had_snap={had_snap} had_dev={had_dev} restored_ok={restored_ok} removed={removed}"
        ));
        0
    }

    fn is_virtual_adapter_name(name: &str) -> bool {
        let l = name.to_ascii_lowercase();
        l.contains("virtual")
            || l.contains("mttvdd")
            || l.contains("idd")
            || l.contains("indirect")
            || l.contains("amyuni")
            || l.contains("usb mobile")
            || l.contains("parsec")
            || l.contains("spacedesk")
            || l.contains("microsoft basic")
            || l.contains("remote")
            || l.contains("citrix")
            || l.contains("mirror")
    }

    fn detect_active_physical_display_gpu() -> Option<String> {
        const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
        const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x0000_0004;
        const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;

        let mut primary: Option<String> = None;
        let mut fallback: Option<String> = None;
        for idx in 0..64u32 {
            let mut dd = DisplayDeviceW {
                cb: std::mem::size_of::<DisplayDeviceW>() as u32,
                device_name: [0; 32],
                device_string: [0; 128],
                state_flags: 0,
                device_id: [0; 128],
                device_key: [0; 128],
            };
            if unsafe { EnumDisplayDevicesW(null(), idx, &mut dd, 0) } == 0 {
                break;
            }
            if (dd.state_flags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) == 0
                || (dd.state_flags & DISPLAY_DEVICE_MIRRORING_DRIVER) != 0
            {
                continue;
            }
            let nul = dd
                .device_string
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dd.device_string.len());
            let name = String::from_utf16_lossy(&dd.device_string[..nul])
                .trim()
                .to_string();
            if name.is_empty() || is_virtual_adapter_name(&name) {
                continue;
            }
            if (dd.state_flags & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0 {
                primary = Some(name);
                break;
            }
            if fallback.is_none() {
                fallback = Some(name);
            }
        }
        primary.or(fallback)
    }

    /// Enumerate all installed non-virtual GPUs even when 0 monitors are attached (headless boot/fresh install).
    fn detect_all_installed_gpus() -> Vec<String> {
        const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;
        let mut candidates: Vec<String> = Vec::new();
        for idx in 0..64u32 {
            let mut dd = DisplayDeviceW {
                cb: std::mem::size_of::<DisplayDeviceW>() as u32,
                device_name: [0; 32],
                device_string: [0; 128],
                state_flags: 0,
                device_id: [0; 128],
                device_key: [0; 128],
            };
            if unsafe { EnumDisplayDevicesW(null(), idx, &mut dd, 0) } == 0 {
                break;
            }
            if (dd.state_flags & DISPLAY_DEVICE_MIRRORING_DRIVER) != 0 {
                continue;
            }
            let nul = dd
                .device_string
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dd.device_string.len());
            let name = String::from_utf16_lossy(&dd.device_string[..nul])
                .trim()
                .to_string();
            if name.is_empty() || is_virtual_adapter_name(&name) {
                continue;
            }
            if !candidates.iter().any(|c| c.eq_ignore_ascii_case(&name)) {
                candidates.push(name);
            }
        }
        candidates
    }

    pub fn cmd_recover() -> i32 {
        let Some(_guard) = MutexGuard::lock() else {
            vdd_log("cmd_recover aborted: failed to acquire global mutex");
            return 3;
        };
        remove_stream_active_flag_and_wait();
        let snap_file = snapshot_path();
        let had_snap = snap_file.exists();
        let had_dev = has_mttvdd_devnode();
        let mut changed = false;
        let mut restored_ok = !had_snap;
        let mut expected_phys = 0usize;
        if had_snap {
            vdd_log("cmd_recover restoring physical displays from snapshot");
            let (ok, exp) = restore_physical_displays(&snap_file, !had_dev);
            restored_ok = ok;
            expected_phys = exp;
            if restored_ok {
                std::thread::sleep(Duration::from_millis(220));
            }
            changed = true;
        }
        if had_dev {
            vdd_log("cmd_recover removing stale MttVDD devnode");
            let removed = remove_all_mttvdd_devnodes();
            vdd_log(&format!("cmd_recover completed removed={removed}"));
            changed = true;
        }
        if !restored_ok && changed {
            std::thread::sleep(Duration::from_millis(250));
            let (ok2, exp2) = restore_physical_displays(&snap_file, true);
            restored_ok = ok2;
            if exp2 > expected_phys {
                expected_phys = exp2;
            }
        }
        if snap_file.exists() && (restored_ok || !has_mttvdd_devnode()) {
            let _ = std::fs::remove_file(&snap_file);
        }
        if changed {
            wait_for_physical_displays_ready(expected_phys, Duration::from_millis(2500));
        }
        restore_stream_audio_fallback();
        restore_window_positions();
        rescue_offscreen_windows();
        restore_system_cursors();
        0
    }

    pub(crate) fn should_delete_snapshot_after_restore(
        restored_ok: bool,
        has_vdd_devnode: bool,
    ) -> bool {
        restored_ok || !has_vdd_devnode
    }

    pub(crate) fn should_skip_pnp_sync_cleanup(
        engine_alive: bool,
        has_snap: bool,
        has_flag: bool,
    ) -> bool {
        engine_alive && (has_snap || has_flag)
    }

    pub fn cmd_restore_display() -> i32 {
        let Some(_guard) = MutexGuard::lock() else {
            vdd_log("cmd_restore_display aborted: failed to acquire global mutex");
            return 3;
        };
        remove_stream_active_flag_and_wait();
        let snap_file = snapshot_path();
        if snap_file.exists() {
            let had_dev = has_mttvdd_devnode();
            vdd_log(&format!(
                "cmd_restore_display restoring physical displays from snapshot (had_dev={had_dev})"
            ));
            let (ok, expected_phys) = restore_physical_displays(&snap_file, !had_dev);
            wait_for_physical_displays_ready(expected_phys, Duration::from_millis(2500));
            if should_delete_snapshot_after_restore(ok, has_mttvdd_devnode()) {
                let _ = std::fs::remove_file(&snap_file);
            }
        }
        restore_stream_audio_fallback();
        restore_window_positions();
        rescue_offscreen_windows();
        restore_system_cursors();
        0
    }

    /// Session-0 safe PnP cleanup used by `iShineEngine` Windows Service: removes stale `Root\MttVDD`
    /// devnodes WITHOUT deleting `display_snapshot.bin` or `window_snapshot.json` and WITHOUT calling
    /// interactive Session-1 UI/CCD/Audio APIs that fail in Session 0.
    fn cleanup_vdd_session0_safe() {
        let Some(_guard) = MutexGuard::lock() else {
            vdd_log("cleanup_vdd_session0_safe skipped: failed to acquire global mutex");
            return;
        };
        if has_mttvdd_devnode() {
            let removed = remove_all_mttvdd_devnodes();
            vdd_log(&format!(
                "cleanup_vdd_session0_safe: removed MttVDD devnode removed={removed}"
            ));
        }
        // Always remove stream_active.flag once ishine-host.exe has been terminated so
        // `guard-stream` exits cleanly even when `iShine.exe` remains open.
        let _ = std::fs::remove_file(stream_active_flag_path());
    }

    /// Session-0 safe PnP pre-warm: attach `Root\MttVDD` BEFORE Sunshine runs `probe_encoders()`
    /// so headless hosts (physical monitors powered off or disconnected) never hit HTTP 503.
    fn pre_warm_vdd_devnode_locked() -> i32 {
        let policy = load_policy();
        if !policy.enabled {
            vdd_log("pre_warm skipped (VDD disabled by policy)");
            return 0;
        }
        let inf = resolve_inf_path(&policy);
        let xml_changed = align_vdd_xml_gpu(&policy, &inf, false);
        if xml_changed && has_mttvdd_devnode() {
            let _ = remove_all_mttvdd_devnodes();
            std::thread::sleep(Duration::from_millis(250));
        }
        if !create_mttvdd_devnode(&inf) {
            vdd_log(&format!(
                "pre_warm ERROR: create_mttvdd_devnode failed inf={}",
                inf.display()
            ));
            return 1;
        }
        vdd_log("pre_warm attached Root\\MttVDD ok");
        0
    }

    pub fn cmd_pre_warm() -> i32 {
        let Some(_guard) = MutexGuard::lock() else {
            vdd_log("cmd_pre_warm aborted: failed to acquire global mutex");
            return 3;
        };
        let _ = std::fs::remove_file(prewarm_req_path());
        pre_warm_vdd_devnode_locked()
    }

    /// Session-0 safe PnP devnode sync (called by the auto-boot & on-demand LocalSystem `iShineVddSync` service).
    /// - When a fresh `vdd_prewarm.req` exists: attaches `Root\MttVDD` before Sunshine `/launch`
    ///   probes encoders on a headless host.
    /// - Otherwise: ONLY skips cleanup when `ishine-host.exe` is actually alive AND a live stream
    ///   snapshot/flag exists. On reboot/crash (`find_engine_pid().is_none()`), removes stale
    ///   `stream_active.flag` and detaches orphaned `Root\MttVDD` BEFORE the Windows Lock Screen.
    pub fn cmd_pnp_sync() -> i32 {
        let Some(_guard) = MutexGuard::lock() else {
            vdd_log("cmd_pnp_sync aborted: failed to acquire global mutex");
            return 3;
        };
        if consume_fresh_prewarm_req() {
            return pre_warm_vdd_devnode_locked();
        }
        let snap_file = snapshot_path();
        let active_flag = stream_active_flag_path();
        let engine_alive = find_engine_pid().is_some();
        if should_skip_pnp_sync_cleanup(engine_alive, snap_file.exists(), active_flag.exists()) {
            vdd_log("cmd_pnp_sync skipped (engine alive + live stream snapshot/flag active)");
            return 0;
        }
        if !engine_alive && active_flag.exists() {
            let _ = std::fs::remove_file(&active_flag);
            vdd_log("cmd_pnp_sync: cleared stale stream_active.flag (engine not running)");
        }
        let had_present = has_mttvdd_devnode();
        let removed = remove_all_mttvdd_devnodes();
        if had_present || removed > 0 {
            vdd_log(&format!(
                "cmd_pnp_sync: removed idle/orphaned Root\\MttVDD removed={removed} (engine_alive={engine_alive})"
            ));
        } else {
            vdd_log("cmd_pnp_sync: no Root\\MttVDD present (clean)");
        }
        0
    }

    unsafe extern "system" fn service_ctrl_handler(_control: u32) {}

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
        let svc_name = wide("iShineVddSync");
        let h_status = RegisterServiceCtrlHandlerW(svc_name.as_ptr(), service_ctrl_handler);
        if h_status.is_null() {
            return;
        }
        let mut status = ServiceStatus {
            dw_service_type: SERVICE_WIN32_OWN_PROCESS,
            dw_current_state: SERVICE_RUNNING,
            dw_controls_accepted: 0,
            dw_win32_exit_code: 0,
            dw_service_specific_exit_code: 0,
            dw_check_point: 0,
            dw_wait_hint: 0,
        };
        SetServiceStatus(h_status, &status);

        let rc = cmd_pnp_sync();

        status.dw_current_state = SERVICE_STOPPED;
        status.dw_win32_exit_code = if rc == 0 { 0 } else { rc as u32 };
        SetServiceStatus(h_status, &status);
    }

    fn find_engine_pid() -> Option<u32> {
        find_process_pid_by_name("ishine-host.exe")
            .or_else(|| find_process_pid_by_name("sunshine.exe"))
    }

    pub fn run_as_service() -> i32 {
        let svc_name = wide("iShineVddSync");
        let table = [
            ServiceTableEntryW {
                lp_service_name: svc_name.as_ptr(),
                lp_service_proc: Some(service_main),
            },
            ServiceTableEntryW {
                lp_service_name: null(),
                lp_service_proc: None,
            },
        ];
        let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
        if ok != 0 {
            0
        } else {
            // Fallback if manually invoked outside SCM
            cmd_pnp_sync()
        }
    }

    // Native Session-0 -> Active Console Session service host for `iShineEngine` (`ishine-host.exe`).
    // Replaces third-party `sunshinesvc.exe` cleanly so `ishine-host.exe` never conflicts with upstream Sunshine.
    static ENGINE_STOP_EVENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static ENGINE_STATUS_HANDLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: *mut c_void,
        h_std_output: *mut c_void,
        h_std_error: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: *mut c_void,
        h_thread: *mut c_void,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn WTSGetActiveConsoleSessionId() -> u32;
        fn CreateEventW(
            lp_attr: *const c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn SetEvent(h_event: *mut c_void) -> i32;
        fn TerminateProcess(h_process: *mut c_void, u_exit_code: u32) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn DuplicateTokenEx(
            h_existing_token: *mut c_void,
            dw_desired_access: u32,
            lp_token_attributes: *const c_void,
            impersonation_level: u32,
            token_type: u32,
            ph_new_token: *mut *mut c_void,
        ) -> i32;
        fn SetTokenInformation(
            token_handle: *mut c_void,
            token_info_class: u32,
            token_info: *const c_void,
            token_info_len: u32,
        ) -> i32;
        fn CreateProcessAsUserW(
            h_token: *mut c_void,
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *const c_void,
            lp_thread_attributes: *const c_void,
            b_inherit_handles: i32,
            dw_creation_flags: u32,
            lp_environment: *const c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *const StartupInfoW,
            lp_process_information: *mut ProcessInformation,
        ) -> i32;
    }

    const SERVICE_CONTROL_STOP: u32 = 0x0000_0001;
    const SERVICE_CONTROL_SHUTDOWN: u32 = 0x0000_0005;
    const SERVICE_ACCEPT_STOP: u32 = 0x0000_0001;
    const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x0000_0004;
    const SERVICE_STOP_PENDING: u32 = 0x0000_0003;
    const TOKEN_ALL_ACCESS: u32 = 0x000F_01FF;
    const SECURITY_IMPERSONATION: u32 = 2;
    const TOKEN_PRIMARY: u32 = 1;
    const TOKEN_SESSION_ID_CLASS: u32 = 12;
    const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
    const CREATE_UNICODE_ENVIRONMENT_FLAG: u32 = 0x0000_0400;

    unsafe extern "system" fn engine_service_ctrl_handler(control: u32) {
        if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
            let h_status = ENGINE_STATUS_HANDLE.load(std::sync::atomic::Ordering::SeqCst) as *mut c_void;
            if !h_status.is_null() {
                let status = ServiceStatus {
                    dw_service_type: SERVICE_WIN32_OWN_PROCESS,
                    dw_current_state: SERVICE_STOP_PENDING,
                    dw_controls_accepted: 0,
                    dw_win32_exit_code: 0,
                    dw_service_specific_exit_code: 0,
                    dw_check_point: 1,
                    dw_wait_hint: 5000,
                };
                SetServiceStatus(h_status, &status);
            }
            let h_ev = ENGINE_STOP_EVENT.load(std::sync::atomic::Ordering::SeqCst) as *mut c_void;
            if !h_ev.is_null() {
                SetEvent(h_ev);
            }
        }
    }

    fn resolve_engine_exe_and_conf() -> Option<(PathBuf, PathBuf, PathBuf)> {
        let exe = std::env::current_exe().ok()?;
        let engine_dir = exe.parent()?.to_path_buf();
        let bin = if engine_dir.join("ishine-host.exe").exists() {
            engine_dir.join("ishine-host.exe")
        } else if engine_dir.join("sunshine.exe").exists() {
            engine_dir.join("sunshine.exe")
        } else {
            return None;
        };
        let conf = engine_dir.join("config").join("sunshine.conf");
        Some((engine_dir, bin, conf))
    }

    unsafe extern "system" fn engine_service_main(_argc: u32, _argv: *mut *mut u16) {
        let svc_name = wide("iShineEngine");
        let h_status = RegisterServiceCtrlHandlerW(svc_name.as_ptr(), engine_service_ctrl_handler);
        if h_status.is_null() {
            return;
        }
        ENGINE_STATUS_HANDLE.store(h_status as usize, std::sync::atomic::Ordering::SeqCst);

        let h_stop = CreateEventW(null(), 1, 0, null());
        ENGINE_STOP_EVENT.store(h_stop as usize, std::sync::atomic::Ordering::SeqCst);

        let mut status = ServiceStatus {
            dw_service_type: SERVICE_WIN32_OWN_PROCESS,
            dw_current_state: SERVICE_RUNNING,
            dw_controls_accepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
            dw_win32_exit_code: 0,
            dw_service_specific_exit_code: 0,
            dw_check_point: 0,
            dw_wait_hint: 0,
        };
        SetServiceStatus(h_status, &status);

        let mut exit_code: u32 = 0;
        if let Some((engine_dir, bin_path, conf_path)) = resolve_engine_exe_and_conf() {
            let mut h_self_tok: *mut c_void = null_mut();
            let mut h_dup_tok: *mut c_void = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut h_self_tok) != 0
                && DuplicateTokenEx(
                    h_self_tok,
                    TOKEN_ALL_ACCESS,
                    null(),
                    SECURITY_IMPERSONATION,
                    TOKEN_PRIMARY,
                    &mut h_dup_tok,
                ) != 0
            {
                // Wait up to 15s during early boot for an active interactive console session,
                // aborting immediately if SCM signals STOP/SHUTDOWN.
                let mut sess_id = WTSGetActiveConsoleSessionId();
                let mut stop_requested_early = false;
                if sess_id == 0xFFFF_FFFF {
                    for _ in 0..30 {
                        if !h_stop.is_null() && WaitForSingleObject(h_stop, 500) == WAIT_OBJECT_0 {
                            stop_requested_early = true;
                            break;
                        }
                        sess_id = WTSGetActiveConsoleSessionId();
                        if sess_id != 0xFFFF_FFFF {
                            break;
                        }
                    }
                    if sess_id == 0xFFFF_FFFF {
                        sess_id = 1;
                    }
                }
                if stop_requested_early {
                    vdd_log("iShineEngine service stop requested while waiting for console session");
                } else {
                let _ = SetTokenInformation(
                    h_dup_tok,
                    TOKEN_SESSION_ID_CLASS,
                    (&sess_id as *const u32) as *const c_void,
                    std::mem::size_of::<u32>() as u32,
                );

                // Pre-launch safety net (Tầng 3): before spawning ishine-host.exe, no stream is live yet;
                // detach any orphaned Root\MttVDD & stale stream_active.flag left over from crash/reboot.
                if has_mttvdd_devnode() || stream_active_flag_path().exists() {
                    vdd_log("iShineEngine pre-launch: cleaning orphaned MttVDD/flag before spawning engine");
                    cleanup_vdd_session0_safe();
                }

                let mut desktop_w = wide("winsta0\\default");
                let mut cmd_w = wide(&format!(
                    "\"{}\" \"{}\"",
                    bin_path.display(),
                    conf_path.display()
                ));
                let dir_w = wide(&engine_dir.to_string_lossy());
                let si = StartupInfoW {
                    cb: std::mem::size_of::<StartupInfoW>() as u32,
                    lp_reserved: null_mut(),
                    lp_desktop: desktop_w.as_mut_ptr(),
                    lp_title: null_mut(),
                    dw_x: 0,
                    dw_y: 0,
                    dw_x_size: 0,
                    dw_y_size: 0,
                    dw_x_count_chars: 0,
                    dw_y_count_chars: 0,
                    dw_fill_attribute: 0,
                    dw_flags: 0,
                    w_show_window: 0,
                    cb_reserved2: 0,
                    lp_reserved2: null_mut(),
                    h_std_input: null_mut(),
                    h_std_output: null_mut(),
                    h_std_error: null_mut(),
                };
                let mut pi = ProcessInformation {
                    h_process: null_mut(),
                    h_thread: null_mut(),
                    dw_process_id: 0,
                    dw_thread_id: 0,
                };

                let created = CreateProcessAsUserW(
                    h_dup_tok,
                    null(),
                    cmd_w.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    CREATE_NO_WINDOW_FLAG | CREATE_UNICODE_ENVIRONMENT_FLAG,
                    null(),
                    dir_w.as_ptr(),
                    &si,
                    &mut pi,
                );
                if created != 0 {
                    vdd_log(&format!(
                        "iShineEngine service started {} pid={} in session={sess_id}",
                        bin_path.display(),
                        pi.dw_process_id
                    ));
                    if !pi.h_thread.is_null() {
                        CloseHandle(pi.h_thread);
                    }
                    let wait_handles = [h_stop, pi.h_process];
                    let rc = WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, u32::MAX);
                    if rc == WAIT_OBJECT_0 {
                        // SCM requested STOP/SHUTDOWN -> terminate engine and perform Session-0 safe
                        // PnP devnode cleanup without touching Session-1 display/window snapshots.
                        let _ = TerminateProcess(pi.h_process, 0);
                        let _ = WaitForSingleObject(pi.h_process, 3000);
                        if snapshot_path().exists()
                            || stream_active_flag_path().exists()
                            || has_mttvdd_devnode()
                        {
                            vdd_log("iShineEngine stopping mid-stream -> running Session-0 safe VDD cleanup");
                            cleanup_vdd_session0_safe();
                        }
                    } else if rc == WAIT_OBJECT_0 + 1 {
                        // Engine exited/crashed unexpectedly: if iShine.exe watcher is not present,
                        // detach MttVDD safely from Session 0 so headless/blanked monitors recover.
                        if find_process_pid_by_name("iShine.exe").is_none()
                            && (snapshot_path().exists()
                                || stream_active_flag_path().exists()
                                || has_mttvdd_devnode())
                        {
                            vdd_log("iShineEngine child exited unexpectedly without iShine.exe -> running Session-0 safe VDD cleanup");
                            cleanup_vdd_session0_safe();
                        }
                    }
                    CloseHandle(pi.h_process);
                } else {
                    exit_code = GetLastError();
                    vdd_log(&format!(
                        "iShineEngine service CreateProcessAsUserW failed err={exit_code}"
                    ));
                }
                }
            } else {
                exit_code = GetLastError();
                vdd_log(&format!("iShineEngine service token setup failed err={exit_code}"));
            }
            if !h_dup_tok.is_null() {
                CloseHandle(h_dup_tok);
            }
            if !h_self_tok.is_null() {
                CloseHandle(h_self_tok);
            }
        } else {
            exit_code = 2;
            vdd_log("iShineEngine service could not locate ishine-host.exe");
        }

        if !h_stop.is_null() {
            ENGINE_STOP_EVENT.store(0, std::sync::atomic::Ordering::SeqCst);
            CloseHandle(h_stop);
        }
        status.dw_current_state = SERVICE_STOPPED;
        status.dw_controls_accepted = 0;
        status.dw_win32_exit_code = exit_code;
        SetServiceStatus(h_status, &status);
    }

    pub fn run_as_engine_service() -> i32 {
        let svc_name = wide("iShineEngine");
        let table = [
            ServiceTableEntryW {
                lp_service_name: svc_name.as_ptr(),
                lp_service_proc: Some(engine_service_main),
            },
            ServiceTableEntryW {
                lp_service_name: null(),
                lp_service_proc: None,
            },
        ];
        let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
        if ok != 0 {
            0
        } else {
            1
        }
    }

    pub fn cmd_uninstall_driver() -> i32 {
        let _ = cmd_down(true);
        // Enumerate OEM driver store packages matching MttVDD.inf and delete them cleanly.
        if let Ok(out) = silent_cmd("pnputil.exe").args(["/enum-drivers"]).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut current_oem: Option<String> = None;
            for line in text.lines() {
                let l = line.trim();
                let lower = l.to_ascii_lowercase();
                if lower.contains("oem") && lower.ends_with(".inf") {
                    if let Some(tok) = l.split_whitespace().last() {
                        if tok.to_ascii_lowercase().starts_with("oem")
                            && tok.to_ascii_lowercase().ends_with(".inf")
                        {
                            current_oem = Some(tok.to_string());
                        }
                    }
                } else if lower.contains("mttvdd.inf") {
                    if let Some(oem) = current_oem.take() {
                        let _ = silent_cmd("pnputil.exe")
                            .args(["/delete-driver", &oem, "/uninstall", "/force"])
                            .output();
                    }
                }
            }
        }
        0
    }

    #[cfg(test)]
    pub(crate) fn process_entry_32w_size() -> usize {
        std::mem::size_of::<ProcessEntry32W>()
    }
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_else(|| "recover".to_string());
    #[cfg(target_os = "windows")]
    let code = match arg.as_str() {
        "--service" => win::run_as_service(),
        "--engine-service" => win::run_as_engine_service(),
        "pnp-sync" => win::cmd_pnp_sync(),
        "pre-warm" => win::cmd_pre_warm(),
        "restore-display" => win::cmd_restore_display(),
        "restore-audio" => {
            let dev_id = std::env::args().nth(2).unwrap_or_default();
            win::cmd_restore_audio(&dev_id)
        }
        "up" => win::cmd_up(),
        "down" => win::cmd_down(false),
        "recover" => win::cmd_recover(),
        "guard-stream" => win::cmd_guard_stream(),
        "watch-host" => {
            let pid = std::env::args()
                .nth(2)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            win::cmd_watch_host(pid)
        }
        "uninstall-driver" => win::cmd_uninstall_driver(),
        _ => 1,
    };
    #[cfg(not(target_os = "windows"))]
    let code = {
        let _ = arg;
        0
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vdd_policy_defaults_and_serde_roundtrip() {
        let p = VddPolicy {
            enabled: false,
            always_use_virtual_display: true,
            blank_physical_displays: true,
            auto_gather_windows: false,
            width: 2560,
            height: 1440,
            refresh_rate: 120,
            bit_depth: 10,
            hdr_enabled: true,
            vdd_inf_path: r"C:\Program Files\iShine\vdd\MttVDD.inf".into(),
            pinned_gpu: String::new(),
        };
        let s = serde_json::to_string(&p).unwrap();
        let back: VddPolicy = serde_json::from_str(&s).unwrap();
        assert!(!back.enabled);
        assert!(back.always_use_virtual_display);
        assert!(back.blank_physical_displays);
        assert_eq!(back.width, 2560);
        assert_eq!(back.refresh_rate, 120);
        assert!(back.pinned_gpu.is_empty());

        let xml = "<vdd_settings><gpu><friendlyname>default</friendlyname></gpu></vdd_settings>";
        let replaced = replace_vdd_xml_friendlyname(xml, "NVIDIA GeForce RTX 3070 Ti");
        assert!(replaced.contains("<friendlyname>NVIDIA GeForce RTX 3070 Ti</friendlyname>"));
    }

    #[test]
    fn map_window_rect_from_secondary_monitor_into_primary_work_area() {
        let phys_shifted = RectBox {
            left: -2560,
            top: 0,
            right: 0,
            bottom: 1400,
        };
        let vdd_primary = RectBox {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let win = RectBox {
            left: -2360,
            top: 150,
            right: -1560,
            bottom: 750,
        };
        let mapped = map_rect_to_work_area(win, phys_shifted, vdd_primary);
        assert!(mapped.left >= vdd_primary.left && mapped.right <= vdd_primary.right);
        assert!(mapped.top >= vdd_primary.top && mapped.bottom <= vdd_primary.bottom);
        assert_eq!(mapped.right - mapped.left, 800);
        assert_eq!(mapped.bottom - mapped.top, 600);

        // Oversized window clamps cleanly to destination work area without overflowing
        let huge = RectBox {
            left: 2600,
            top: 20,
            right: 5000,
            bottom: 1400,
        };
        let mon2 = RectBox {
            left: 2560,
            top: 0,
            right: 5120,
            bottom: 1400,
        };
        let mapped_huge = map_rect_to_work_area(huge, mon2, vdd_primary);
        assert_eq!(mapped_huge, vdd_primary);
        assert!(is_rect_mostly_inside(mapped, vdd_primary));
        assert!(!is_rect_mostly_inside(win, vdd_primary));
    }

    #[test]
    fn rect_confinement_rejects_straddling_and_other_monitor() {
        let mon1 = RectBox {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // Normal window cleanly inside monitor 1 (including 8px Win11 invisible frame)
        let inside = RectBox {
            left: -8,
            top: 0,
            right: 1928,
            bottom: 1048,
        };
        assert!(is_rect_confined_to_monitor(inside, mon1));

        // Window straddling 60% mon1 / 40% mon2 MUST NOT pass confinement
        let straddling = RectBox {
            left: 1400,
            top: 100,
            right: 2400,
            bottom: 700,
        };
        assert!(!is_rect_confined_to_monitor(straddling, mon1));

        // Window completely on monitor 2 MUST NOT pass confinement
        let other_mon = RectBox {
            left: 2000,
            top: 120,
            right: 2800,
            bottom: 720,
        };
        assert!(!is_rect_confined_to_monitor(other_mon, mon1));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn process_entry_32w_size_and_live_lookup() {
        #[cfg(target_arch = "x86_64")]
        assert_eq!(win::process_entry_32w_size(), 568);
        // Current test binary or system process MUST be resolvable via Toolhelp32 snapshot
        let self_exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .expect("current exe name");
        assert!(win::find_process_pid_by_name(&self_exe).is_some());
        assert!(win::find_process_pid_by_name("__nonexistent_ishine_probe__.exe").is_none());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn ccd_source_mode_shift_and_dimensions_update_correctly() {
        let mut modes = [
            win::DisplayConfigModeInfo {
                info_type: 1,
                id: 0,
                adapter_id: win::Luid::default(),
                payload: [0u8; 48],
            },
            win::DisplayConfigModeInfo {
                info_type: 1,
                id: 1,
                adapter_id: win::Luid::default(),
                payload: [0u8; 48],
            },
        ];
        // Monitor 0 at (0,0) 1920x1080, Monitor 1 (VDD) at (1920,0) 1280x720
        assert!(win::update_source_mode_dimensions(&mut modes, 0, 1920, 1080));
        modes[0].payload[12..16].copy_from_slice(&0i32.to_le_bytes());
        assert!(win::update_source_mode_dimensions(&mut modes, 1, 1280, 720));
        modes[1].payload[12..16].copy_from_slice(&1920i32.to_le_bytes());

        let shifted = win::shift_source_modes_to_primary(&mut modes, 1);
        assert_eq!(shifted, Some((1920, 0)));
        assert_eq!(i32::from_le_bytes(modes[1].payload[12..16].try_into().unwrap()), 0);
        assert_eq!(i32::from_le_bytes(modes[0].payload[12..16].try_into().unwrap()), -1920);
        assert_eq!(u32::from_le_bytes(modes[1].payload[0..4].try_into().unwrap()), 1280);
        assert_eq!(u32::from_le_bytes(modes[1].payload[4..8].try_into().unwrap()), 720);
    }

    #[test]
    fn gpu_selection_prioritizes_discrete_and_matches_encoder() {
        let xml_rtx = "<vdd_settings><gpu><friendlyname>NVIDIA GeForce RTX 3070 Ti</friendlyname></gpu></vdd_settings>";
        let xml_igpu = "<vdd_settings><gpu><friendlyname>Intel(R) UHD Graphics 770</friendlyname></gpu></vdd_settings>";
        let dual_gpus = vec![
            "Intel(R) UHD Graphics 770".to_string(),
            "NVIDIA GeForce RTX 3070 Ti".to_string(),
        ];

        assert_eq!(
            extract_vdd_xml_friendlyname(xml_rtx).as_deref(),
            Some("NVIDIA GeForce RTX 3070 Ti")
        );
        // Dual GPU: even with stale Intel XML and Intel live physical display, discrete RTX wins when unpinned.
        assert_eq!(
            select_effective_vdd_gpu(
                "",
                None,
                None,
                &dual_gpus,
                Some("Intel(R) UHD Graphics 770".into()),
                extract_vdd_xml_friendlyname(xml_igpu),
            ),
            "NVIDIA GeForce RTX 3070 Ti"
        );
        // Dual GPU + transient Sunshine log probe falling back to quicksync: discrete RTX MUST still win
        // (regression guard against vdd_settings.xml jumping onto Intel UHD 770).
        assert_eq!(
            select_effective_vdd_gpu(
                "",
                None,
                Some("quicksync"),
                &dual_gpus,
                None,
                extract_vdd_xml_friendlyname(xml_rtx),
            ),
            "NVIDIA GeForce RTX 3070 Ti"
        );
        // Dual GPU + Sunshine probed nvenc: RTX wins even with stale Intel XML.
        assert_eq!(
            select_effective_vdd_gpu(
                "",
                None,
                Some("nvenc"),
                &dual_gpus,
                None,
                extract_vdd_xml_friendlyname(xml_igpu),
            ),
            "NVIDIA GeForce RTX 3070 Ti"
        );
        // Explicit configured quicksync encoder in sunshine.conf matches Intel to prevent cross-GPU mismatch.
        assert_eq!(
            select_effective_vdd_gpu(
                "",
                Some("quicksync"),
                None,
                &dual_gpus,
                None,
                extract_vdd_xml_friendlyname(xml_rtx),
            ),
            "Intel(R) UHD Graphics 770"
        );
        // Pinned GPU wins over everything when present on the host.
        assert_eq!(
            select_effective_vdd_gpu(
                "Intel(R) UHD Graphics 770",
                Some("nvenc"),
                Some("nvenc"),
                &dual_gpus,
                Some("NVIDIA GeForce RTX 3070 Ti".into()),
                extract_vdd_xml_friendlyname(xml_rtx),
            ),
            "Intel(R) UHD Graphics 770"
        );
        // Stale pinned GPU no longer installed falls back cleanly to discrete GPU.
        assert_eq!(
            select_effective_vdd_gpu(
                "Removed External GPU",
                None,
                Some("quicksync"),
                &dual_gpus,
                None,
                extract_vdd_xml_friendlyname(xml_igpu),
            ),
            "NVIDIA GeForce RTX 3070 Ti"
        );
        // Single-GPU iGPU-only host selects Intel UHD Graphics.
        let single_igpu = vec!["Intel(R) UHD Graphics".to_string()];
        assert_eq!(
            select_effective_vdd_gpu("", None, Some("quicksync"), &single_igpu, None, None),
            "Intel(R) UHD Graphics"
        );
        // Log parser extracts the latest probed hardware encoder.
        let sample_log = "[16:30:03.424]: Info: Found H.264 encoder: h264_nvenc [nvenc]\n[16:30:03.424]: Info: Found HEVC encoder: hevc_nvenc [nvenc]\n";
        assert_eq!(
            parse_latest_probed_encoder_from_log(sample_log).as_deref(),
            Some("nvenc")
        );
        // Falls back to "default" only if nothing is known.
        assert_eq!(
            select_effective_vdd_gpu("", None, None, &[], None, Some("default".into())),
            "default"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn mttvdd_path_matcher_ignores_third_party_virtual_displays() {
        assert!(win::is_mttvdd_path_names(
            r"\\?\ROOT#MTTVDD#0000#{...}",
            "Generic PnP Monitor",
            r"\\?\DISPLAY#MTT1337#1&23323A80&42&UID256#{...}",
        ));
        assert!(win::is_mttvdd_path_names(
            r"\\?\PCI#VEN_10DE&DEV_2482#...",
            "",
            r"\\?\DISPLAY#LNX0000#1&23323A80&0&UID256#{...}",
        ));
        // Amyuni USB Mobile Monitor Virtual Display (usbmmidd) must NOT be misclassified as MttVDD.
        assert!(!win::is_mttvdd_path_names(
            r"\\?\ROOT#DISPLAY#0000#{...}",
            "USB Mobile Monitor Virtual Display",
            r"\\?\DISPLAY#DEFAULT_MONITOR#1&28A6823A&3&UID256#{...}",
        ));
        assert!(!win::is_mttvdd_path_names(
            r"\\?\PCI#VEN_10DE&DEV_2482#...",
            "LG ULTRAGEAR",
            r"\\?\DISPLAY#GSM5B9F#5&1234&0&UID4352#{...}",
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn verifies_mttvdd_signer_and_rejects_unsigned_file() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");
        let cat = repo_root.join(r"vendor\vdd\VirtualDisplayDriver\mttvdd.cat");
        if cat.exists() {
            let (thumb, added) = win::ensure_authenticode_signer_trusted(&cat, false)
                .expect("mttvdd.cat must pass WinVerifyTrust");
            assert_eq!(thumb, "3CF8CF26D8BA266C3A483AB7D26D4A818E317D76");
            assert!(!added);
        }
        let tmp = std::env::temp_dir().join(format!("vddctl-unsigned-{}.cat", std::process::id()));
        std::fs::write(&tmp, b"UNSIGNED_DATA").unwrap();
        let err = win::ensure_authenticode_signer_trusted(&tmp, false);
        let _ = std::fs::remove_file(&tmp);
        assert!(err.is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn snapshot_fallback_paths_clear_stale_mode_indices_and_keep_topology() {
        let mut p = win::DisplayConfigPathInfo::default();
        p.source_info.id = 1;
        p.source_info.mode_info_idx = 2;
        p.target_info.id = 42;
        p.target_info.mode_info_idx = 3;
        p.flags = 0;

        let cleared_target = win::prepare_snapshot_paths_clear_target_modes(&[p]);
        assert_eq!(cleared_target.len(), 1);
        assert_eq!(cleared_target[0].source_info.id, 1);
        assert_eq!(cleared_target[0].source_info.mode_info_idx, 2);
        assert_eq!(cleared_target[0].target_info.id, 42);
        assert_eq!(cleared_target[0].target_info.mode_info_idx, 0xFFFF_FFFF);
        assert_eq!(cleared_target[0].flags, 1);

        let paths_only = win::prepare_snapshot_paths_only(&[p]);
        assert_eq!(paths_only[0].source_info.id, 1);
        assert_eq!(paths_only[0].source_info.mode_info_idx, 0xFFFF_FFFF);
        assert_eq!(paths_only[0].target_info.id, 42);
        assert_eq!(paths_only[0].target_info.mode_info_idx, 0xFFFF_FFFF);
        assert_eq!(paths_only[0].flags, 1);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn audio_fallback_state_is_backward_compatible() {
        let legacy = r#"{"device_id":"{0.0.0.0}.{abc}","friendly_name":"Steam Streaming Speakers"}"#;
        let parsed: win::AudioFallbackState = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.device_id, "{0.0.0.0}.{abc}");
        assert!(parsed.prev_default_id.is_none());
        assert!(parsed.prev_default_name.is_none());

        let modern = win::AudioFallbackState {
            device_id: "{0.0.0.0}.{virt}".into(),
            friendly_name: "Steam Streaming Speakers".into(),
            prev_default_id: Some("{0.0.0.0}.{hdmi}".into()),
            prev_default_name: Some("EP-HDMI-RX".into()),
        };
        let json = serde_json::to_string(&modern).unwrap();
        let roundtrip: win::AudioFallbackState = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.prev_default_id.as_deref(), Some("{0.0.0.0}.{hdmi}"));
        assert_eq!(roundtrip.prev_default_name.as_deref(), Some("EP-HDMI-RX"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn reboot_pnp_sync_and_snapshot_cleanup_prevent_deadlock() {
        // After reboot/crash (engine_alive == false), stale snapshot/flag MUST NOT block MttVDD removal.
        assert!(!win::should_skip_pnp_sync_cleanup(false, true, true));
        assert!(!win::should_skip_pnp_sync_cleanup(false, true, false));
        assert!(!win::should_skip_pnp_sync_cleanup(false, false, true));
        // While engine is alive and stream files exist, keep MttVDD untouched.
        assert!(win::should_skip_pnp_sync_cleanup(true, true, false));
        assert!(win::should_skip_pnp_sync_cleanup(true, false, true));
        assert!(!win::should_skip_pnp_sync_cleanup(true, false, false));

        // Once MttVDD is detached, always purge stale display_snapshot.bin even if old-boot LUID restore failed.
        assert!(win::should_delete_snapshot_after_restore(false, false));
        assert!(win::should_delete_snapshot_after_restore(true, true));
        assert!(!win::should_delete_snapshot_after_restore(false, true));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn watch_host_and_guard_stream_avoid_hot_polling_loops() {
        // When kernel handle h_sunshine is held outside reload, NEVER poll Toolhelp32Snapshot.
        assert!(!win::should_poll_engine_pid(true, false, false, false, 5_000));
        // During active reload lock, skip Toolhelp32Snapshot completely.
        assert!(!win::should_poll_engine_pid(false, true, true, false, 5_000));
        // Right after h_sunshine signaled, allow immediate check.
        assert!(win::should_poll_engine_pid(false, false, false, true, 0));
        // Without a kernel handle, throttle fallback scan to >=1000ms.
        assert!(!win::should_poll_engine_pid(false, false, false, false, 250));
        assert!(win::should_poll_engine_pid(false, false, false, false, 1000));

        // Guard stream skips noisy EVENT_OBJECT_SHOW when blank_physical=true leaves <=1 monitor.
        assert!(win::should_skip_guard_event(0x8002, 1, true));
        assert!(!win::should_skip_guard_event(0x8002, 2, true));
        assert!(!win::should_skip_guard_event(0x8002, 1, false));
        assert!(!win::should_skip_guard_event(0x0003, 1, true));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn ghost_mttvdd_devnode_matchers_are_strict_and_never_touch_real_hardware() {
        assert!(win::is_mttvdd_display_devnode(r"ROOT\MTTVDD\0000", ""));
        assert!(win::is_mttvdd_display_devnode(r"ROOT\DISPLAY\0001", r"Root\MttVDD"));
        assert!(!win::is_mttvdd_display_devnode(
            r"ROOT\DISPLAY\0000",
            "usbmmidd",
        ));
        assert!(!win::is_mttvdd_display_devnode(
            r"PCI\VEN_10DE&DEV_2482\4&22F77229&0&0008",
            r"PCI\VEN_10DE&DEV_2482",
        ));

        assert!(win::is_mttvdd_monitor_devnode(
            r"DISPLAY\MTT1337\1&23323A80&FA&UID256",
            "",
        ));
        assert!(win::is_mttvdd_monitor_devnode(
            r"DISPLAY\LNX0000\1&23323A80&0&UID256",
            "",
        ));
        assert!(win::is_mttvdd_monitor_devnode(
            r"DISPLAY\UNKNOWN\0",
            r"MONITOR\MTT1337",
        ));
        // Physical monitors and third-party virtual displays must NEVER be matched.
        assert!(!win::is_mttvdd_monitor_devnode(
            r"DISPLAY\GSM5C97\5&101F60F4&1&UID4357",
            r"MONITOR\GSM5C97",
        ));
        assert!(!win::is_mttvdd_monitor_devnode(
            r"DISPLAY\EXP0901\5&101F60F4&1&UID4352",
            r"MONITOR\EXP0901",
        ));
        assert!(!win::is_mttvdd_monitor_devnode(
            r"DISPLAY\DEFAULT_MONITOR\1&28A6823A&3&UID256",
            r"MONITOR\DEFAULT_MONITOR",
        ));
    }
}
