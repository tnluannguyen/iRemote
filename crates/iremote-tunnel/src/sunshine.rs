use crate::sysinfo::silent_command;
use anyhow::{bail, Context, Result};
use iremote_proto::VirtualDisplayConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static PAIR_GENERATION: AtomicU64 = AtomicU64::new(0);

const DEFAULT_SUNSHINE_API: &str = "https://127.0.0.1:47990";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SunshineCredentials {
    pub api_url: String,
    pub username: String,
    pub password: String,
}

impl SunshineCredentials {
    pub fn resolved_url(&self) -> &str {
        if self.api_url.trim().is_empty() {
            DEFAULT_SUNSHINE_API
        } else {
            self.api_url.trim_end_matches('/')
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.username.trim().is_empty() && !self.password.is_empty()
    }
}

fn default_encode_profile() -> String {
    "low_latency".to_string()
}

/// Official LizardByte/Sunshine Host settings managed by iShine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SunshineHostSettings {
    /// Preferred physical GPU adapter (`""` / `"auto"` = Auto prioritize discrete GPU, or exact adapter name)
    pub gpu_adapter: String,
    /// `auto` | `nvenc` | `amdvce` | `quicksync` | `software`
    pub encoder: String,
    /// Encoding mode: `"low_latency"` (default, pure HW low latency) | `"sharp"` (higher sharpness at low bitrate)
    #[serde(default = "default_encode_profile")]
    pub encode_profile: String,
    /// `0` = Auto, `1` = Off, `2` = SDR, `3` = SDR + HDR
    pub hevc_mode: u8,
    /// `0` = Auto, `1` = Off, `2` = 8-bit, `3` = 8-bit + 10-bit
    pub av1_mode: u8,
    /// Forward Error Correction percentage (`0..=255`, official default = `20`)
    pub fec_percentage: u16,
    /// `minimum_fps_target` (`None` = empty / Sunshine default `0`; `Some(1..=240)`)
    pub minimum_fps_target: Option<u32>,
    /// `controller = enabled | disabled` (default `false` per Operator spec)
    pub controller_enabled: bool,
    /// `gamepad = auto | x360 | ds4` (official default = `auto`)
    pub gamepad_type: String,
}

impl Default for SunshineHostSettings {
    fn default() -> Self {
        Self {
            gpu_adapter: String::new(),
            encoder: "auto".to_string(),
            encode_profile: default_encode_profile(),
            hevc_mode: 0,
            av1_mode: 0,
            fec_percentage: 20,
            minimum_fps_target: None,
            controller_enabled: false,
            gamepad_type: "auto".to_string(),
        }
    }
}

/// Locate bundled iShine streaming engine executable (`<exe_dir>\engine\ishine-host.exe` first,
/// falling back to legacy `sunshine.exe`).
pub fn find_sunshine_binary() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for rel in [r"engine\ishine-host.exe", r"engine\sunshine.exe"] {
                    let p = dir.join(rel);
                    if p.exists() {
                        return Some(p);
                    }
                }
            }
        }
        for candidate in [
            r"C:\Program Files\iShine\engine\ishine-host.exe",
            r"C:\Program Files\iShine\engine\sunshine.exe",
        ] {
            let installed = PathBuf::from(candidate);
            if installed.exists() {
                return Some(installed);
            }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        for candidate in ["/usr/bin/ishine-host", "/usr/bin/sunshine", "/usr/local/bin/sunshine"] {
            let p = PathBuf::from(candidate);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }
}

/// Locate the active `sunshine.conf` file inside iShine (`engine\config\sunshine.conf`).
pub fn find_sunshine_conf_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let engine_dir = dir.join("engine");
                if engine_dir.join("ishine-host.exe").exists()
                    || engine_dir.join("sunshine.exe").exists()
                {
                    return engine_dir.join("config").join("sunshine.conf");
                }
            }
        }
        PathBuf::from(r"C:\Program Files\iShine\engine\config\sunshine.conf")
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".config/sunshine/sunshine.conf");
        }
        PathBuf::from("/etc/sunshine/sunshine.conf")
    }
}

/// Locate the bundled `engine\` directory for iShine.
pub fn find_engine_dir() -> PathBuf {
    find_sunshine_binary()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\iShine\engine"))
}

/// Write a clean `apps.json` exposing ONLY `Desktop` with transactional `vdd-ctl.exe` prep-cmd hooks.
pub fn write_clean_apps_json() -> Result<PathBuf> {
    let engine_dir = find_engine_dir();
    let apps_path = engine_dir.join("config").join("apps.json");
    if let Some(parent) = apps_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let vdd_ctl = engine_dir.join("vdd-ctl.exe");
    let do_cmd = format!("\"{}\" up", vdd_ctl.display());
    let undo_cmd = format!("\"{}\" down", vdd_ctl.display());
    let payload = serde_json::json!({
        "env": {},
        "apps": [
            {
                "name": "Desktop",
                "image-path": "desktop.png",
                "prep-cmd": [
                    {
                        "do": do_cmd,
                        "undo": undo_cmd,
                        "elevated": true
                    }
                ]
            }
        ]
    });
    std::fs::write(&apps_path, serde_json::to_string_pretty(&payload)?)
        .with_context(|| format!("failed writing {}", apps_path.display()))?;
    Ok(apps_path)
}

/// Check whether the native `iShineEngine` Windows service is registered.
pub fn is_sunshine_service_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        matches!(
            silent_command("sc").args(["query", "iShineEngine"]).output(),
            Ok(o) if o.status.success()
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Start the native `iShineEngine` Windows service if installed (no-op if already running).
pub fn start_sunshine_service() -> bool {
    #[cfg(target_os = "windows")]
    {
        matches!(
            silent_command("sc").args(["start", "iShineEngine"]).output(),
            Ok(o) if o.status.success()
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Stop the native `iShineEngine` Windows service cleanly and wait until `iShineEngine`
/// and its child `ishine-host.exe` have exited so it never stays resident or respawns.
pub fn stop_sunshine_service() -> bool {
    #[cfg(target_os = "windows")]
    {
        let out = silent_command("sc").args(["stop", "iShineEngine"]).output();
        let issued = matches!(out, Ok(o) if o.status.success() || {
            let txt = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            txt.contains("1062") || txt.contains("STOPPED")
        });
        if issued {
            wait_for_sunshine_service_stopped(Duration::from_secs(6));
        }
        issued
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Best-effort enforcement that `iShineEngine` is `start= demand` (Manual) with ZERO SCM
/// crash-restart actions so disabling iShine autostart or ending tasks never resurrects `ishine-host.exe`.
pub fn ensure_sunshine_service_manual_no_restart() {
    #[cfg(target_os = "windows")]
    {
        let _ = silent_command("sc")
            .args(["config", "iShineEngine", "start=", "demand"])
            .output();
        let _ = silent_command("sc")
            .args(["failure", "iShineEngine", "reset=", "0", "actions=", ""])
            .output();
        let _ = silent_command("sc")
            .args(["failureflag", "iShineEngine", "0"])
            .output();
    }
}

#[cfg(target_os = "windows")]
fn wait_for_sunshine_service_stopped(max_wait: Duration) {
    let deadline = std::time::Instant::now() + max_wait;
    while std::time::Instant::now() < deadline {
        if let Ok(o) = silent_command("sc").args(["query", "iShineEngine"]).output() {
            let txt = String::from_utf8_lossy(&o.stdout);
            if txt.contains("STOPPED") && !is_sunshine_running() {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Remove duplicate paired client certs & re-enable disabled iRemote entries in `sunshine_state.json`.
/// Prevents Sunshine v2026 `SSL Verification error :: Client certificate identity is not enabled` (#5696).
/// Returns `true` if `sunshine_state.json` was modified.
pub fn deduplicate_paired_clients_on_disk() -> bool {
    let conf = find_sunshine_conf_path();
    let state_json = conf
        .parent()
        .map(|p| p.join("sunshine_state.json"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\iShine\engine\config\sunshine_state.json"));
    let Ok(raw) = std::fs::read_to_string(&state_json) else {
        return false;
    };
    let Ok(mut root_val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    let Some(arr) = root_val
        .get_mut("root")
        .and_then(|r| r.get_mut("named_devices"))
        .and_then(|d| d.as_array_mut())
    else {
        return false;
    };
    if arr.is_empty() {
        return false;
    }

    let orig_len = arr.len();
    let mut modified = false;
    let mut seen_certs = std::collections::HashSet::<String>::new();
    let mut kept_rev: Vec<serde_json::Value> = Vec::with_capacity(arr.len());

    // Keep the most recent entry per unique certificate PEM and guarantee iRemote entries are enabled.
    for mut item in arr.drain(..).rev() {
        let cert_key = item
            .get("cert")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if !cert_key.is_empty() && !seen_certs.insert(cert_key) {
            modified = true;
            continue;
        }
        let is_iremote = item
            .get("name")
            .and_then(|v| v.as_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("iRemote"));
        if is_iremote {
            if let Some(obj) = item.as_object_mut() {
                let already_enabled = obj
                    .get("enabled")
                    .and_then(|v| v.as_str().map(|s| s.eq_ignore_ascii_case("true")).or_else(|| v.as_bool()))
                    .unwrap_or(false);
                if !already_enabled {
                    obj.insert("enabled".to_string(), serde_json::Value::String("true".to_string()));
                    modified = true;
                }
            }
        }
        kept_rev.push(item);
    }
    kept_rev.reverse();
    if kept_rev.len() != orig_len {
        modified = true;
    }
    *arr = kept_rev;

    if modified {
        if let Ok(out) = serde_json::to_string_pretty(&root_val) {
            let _ = std::fs::write(&state_json, out);
        }
    }
    modified
}

/// Check whether `sunshine.conf` semantic key=value settings match between two config strings,
/// ignoring formatting, comments, and key ordering (prevents pointless first-boot service restarts).
pub fn sunshine_conf_semantically_equal(a: &str, b: &str) -> bool {
    fn parse_kv(txt: &str) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        for line in txt.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = t.split_once('=') {
                m.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        m
    }
    parse_kv(a) == parse_kv(b)
}

/// Push `creds` into bundled Sunshine via `<conf> --creds <user> <pass>`.
/// Stops `iShineEngine` first (if installed) so Sunshine never overwrites state on shutdown or holds file locks,
/// writes new credentials cleanly, then starts `iShineEngine` back up.
pub fn apply_sunshine_creds(creds: &SunshineCredentials) -> bool {
    let conf = find_sunshine_conf_path();
    let Some(bin) = find_sunshine_binary() else {
        return false;
    };
    let work_dir = bin.parent().unwrap_or_else(|| Path::new("."));
    let has_svc = is_sunshine_service_installed();
    let was_running = is_sunshine_running();

    if has_svc && was_running {
        #[cfg(target_os = "windows")]
        {
            let _ = silent_command("sc").args(["stop", "iShineEngine"]).output();
            wait_for_sunshine_service_stopped(Duration::from_secs(10));
        }
    } else if !has_svc && was_running {
        #[cfg(target_os = "windows")]
        {
            for img in ["ishine-host.exe", "sunshine.exe"] {
                let _ = silent_command("taskkill").args(["/F", "/IM", img]).output();
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    let state_json = conf
        .parent()
        .map(|p| p.join("sunshine_state.json"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\iShine\engine\config\sunshine_state.json"));

    let res = silent_command(bin.to_string_lossy().as_ref())
        .args([
            conf.to_string_lossy().as_ref(),
            "--creds",
            &creds.username,
            &creds.password,
        ])
        .current_dir(work_dir)
        .output();

    let ok = match res {
        Ok(out) if out.status.success() => {
            let initialized = std::fs::read_to_string(&state_json)
                .map(|s| s.contains("username"))
                .unwrap_or(false);
            if !initialized {
                tracing::warn!(
                    "apply_sunshine_creds: sunshine --creds exited 0 but {} is still uninitialized",
                    state_json.display()
                );
            }
            initialized
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            tracing::warn!(
                "apply_sunshine_creds: sunshine --creds exited {} | stdout={} | stderr={}",
                out.status,
                stdout.trim(),
                stderr.trim()
            );
            false
        }
        Err(err) => {
            tracing::warn!("apply_sunshine_creds: failed spawning sunshine --creds: {err}");
            false
        }
    };

    if has_svc {
        let _ = start_sunshine_service();
    } else if was_running {
        let _ = spawn_bundled_sunshine();
    }
    ok
}

/// Ensure internal random Sunshine Web Admin credentials exist locally and are applied via `--creds`
/// so iShine can perform silent Zero-PIN Auto-Pairing without exposing Sunshine's Web UI.
/// Local password is encrypted at rest using Windows DPAPI (`dpapi:<hex>`).
pub fn ensure_internal_sunshine_creds() -> SunshineCredentials {
    let creds_file = crate::sysinfo::app_data_dir().join("ishine_engine_creds.json");
    let mut generated_new = false;
    let mut needs_rewrite = false;
    let mut creds = std::fs::read_to_string(&creds_file)
        .ok()
        .and_then(|s| serde_json::from_str::<SunshineCredentials>(&s).ok())
        .and_then(|mut c| {
            let was_protected = crate::sysinfo::is_dpapi_protected(&c.password);
            let dec = crate::sysinfo::dpapi_unprotect_str(&c.password)?;
            c.password = dec;
            if !was_protected {
                needs_rewrite = true;
            }
            c.is_configured().then_some(c)
        })
        .unwrap_or_else(|| {
            generated_new = true;
            needs_rewrite = true;
            let pw_bytes: [u8; 16] = rand::random();
            SunshineCredentials {
                api_url: DEFAULT_SUNSHINE_API.to_string(),
                username: "ishine".to_string(),
                password: format!("iS!{}", hex::encode(pw_bytes)),
            }
        });
    if creds.api_url.trim().is_empty() {
        creds.api_url = DEFAULT_SUNSHINE_API.to_string();
    }
    if needs_rewrite || !creds_file.exists() {
        if let Some(parent) = creds_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut stored = creds.clone();
        match crate::sysinfo::dpapi_protect_str(&creds.password) {
            Ok(enc) => {
                stored.password = enc;
                let _ = std::fs::write(
                    &creds_file,
                    serde_json::to_string_pretty(&stored).unwrap_or_default(),
                );
            }
            Err(err) => {
                tracing::warn!(
                    "ensure_internal_sunshine_creds: DPAPI encryption failed ({err}); refusing to write plaintext password to disk"
                );
            }
        }
    }

    // Apply `--creds` whenever credentials were newly generated OR sunshine_state.json is missing/uninitialized.
    let conf = find_sunshine_conf_path();
    let state_json = conf
        .parent()
        .map(|p| p.join("sunshine_state.json"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\iShine\engine\config\sunshine_state.json"));
    let needs_apply = generated_new
        || !state_json.exists()
        || std::fs::read_to_string(&state_json)
            .map(|s| !s.contains("username"))
            .unwrap_or(true);
    if needs_apply {
        let _ = apply_sunshine_creds(&creds);
    }
    creds
}

/// Launch the bundled iShine streaming engine (`engine\ishine-host.exe`) silently with zero console popup.
pub fn spawn_bundled_sunshine() -> Result<std::process::Child> {
    let bin = find_sunshine_binary()
        .ok_or_else(|| anyhow::anyhow!("iShine engine binary not found (engine\\ishine-host.exe)"))?;
    let conf = find_sunshine_conf_path();
    if let Some(parent) = conf.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let work_dir = bin.parent().unwrap_or_else(|| Path::new("."));
    let mut cmd = silent_command(bin.to_string_lossy().as_ref());
    cmd.arg(&conf)
        .current_dir(work_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn()
        .with_context(|| format!("failed launching bundled iShine engine at {}", bin.display()))
}

/// Fast synchronous check whether Sunshine is listening locally on TCP 47989 or 47990.
pub fn is_sunshine_running() -> bool {
    for port in [47989u16, 47990u16] {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        if TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok() {
            return true;
        }
    }
    false
}

/// Read managed Sunshine settings directly from `sunshine.conf` (falls back to official defaults).
pub fn read_sunshine_host_settings() -> SunshineHostSettings {
    let mut cfg = SunshineHostSettings::default();
    let path = find_sunshine_conf_path();
    let Ok(content) = std::fs::read_to_string(&path) else {
        return cfg;
    };

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "adapter_name" if !val.is_empty() => cfg.gpu_adapter = val.to_string(),
            "encoder" if !val.is_empty() => cfg.encoder = val.to_string(),
            "nvenc_spatial_aq" if val.eq_ignore_ascii_case("enabled") => {
                cfg.encode_profile = "sharp".to_string();
            }
            "nvenc_twopass" if val.eq_ignore_ascii_case("quarter_res") || val.eq_ignore_ascii_case("full_res") => {
                cfg.encode_profile = "sharp".to_string();
            }
            "amd_quality" if val.eq_ignore_ascii_case("balanced") || val.eq_ignore_ascii_case("default") => {
                cfg.encode_profile = "sharp".to_string();
            }
            "hevc_mode" => {
                if let Ok(n) = val.parse::<u8>() {
                    cfg.hevc_mode = n.min(3);
                }
            }
            "av1_mode" => {
                if let Ok(n) = val.parse::<u8>() {
                    cfg.av1_mode = n.min(3);
                }
            }
            "fec_percentage" => {
                if let Ok(n) = val.parse::<u16>() {
                    cfg.fec_percentage = n.min(255);
                }
            }
            "minimum_fps_target" => {
                if let Ok(n) = val.parse::<u32>() {
                    cfg.minimum_fps_target = if n == 0 { None } else { Some(n.min(240)) };
                }
            }
            "controller" => {
                cfg.controller_enabled = val.eq_ignore_ascii_case("enabled");
            }
            "gamepad" if !val.is_empty() => {
                cfg.gamepad_type = val.to_string();
            }
            _ => {}
        }
    }
    cfg
}

/// Write managed Sunshine + Virtual Display keys into `sunshine.conf`, preserving all other lines.
pub fn save_sunshine_host_settings(
    settings: &SunshineHostSettings,
    vdd: &VirtualDisplayConfig,
    discrete_gpu: Option<&str>,
) -> Result<PathBuf> {
    let path = find_sunshine_conf_path();
    save_sunshine_conf_to_path(&path, settings, vdd, discrete_gpu)?;
    Ok(path)
}

fn is_rtx_30_or_newer(gpu_name: &str) -> bool {
    let lower = gpu_name.to_ascii_lowercase();
    if !lower.contains("rtx") {
        return false;
    }
    // RTX 30xx / 40xx / 50xx / Ada / Blackwell / A-series workstations (NVENC Gen 7+/8+)
    lower.contains("rtx 30")
        || lower.contains("rtx 40")
        || lower.contains("rtx 50")
        || lower.contains("rtx a")
        || lower.contains("ada")
        || lower.contains("blackwell")
        || lower.contains("rtx pro")
}

fn is_amd_gpu(gpu_name: &str) -> bool {
    let lower = gpu_name.to_ascii_lowercase();
    lower.contains("amd") || lower.contains("radeon")
}

fn is_intel_gpu(gpu_name: &str) -> bool {
    let lower = gpu_name.to_ascii_lowercase();
    lower.contains("intel") || lower.contains("arc") || lower.contains("iris") || lower.contains("uhd")
}

fn recommended_qsv_preset(logical_cpus: usize, sharp: bool) -> &'static str {
    if sharp {
        if logical_cpus <= 4 {
            "faster"
        } else {
            "medium"
        }
    } else if logical_cpus <= 4 {
        "veryfast"
    } else {
        "faster"
    }
}

pub fn save_sunshine_conf_to_path(
    path: &Path,
    settings: &SunshineHostSettings,
    vdd: &VirtualDisplayConfig,
    discrete_gpu: Option<&str>,
) -> Result<()> {
    let mut updates: BTreeMap<&'static str, Option<String>> = BTreeMap::new();

    // Encoder: "auto" omits explicit override so Sunshine runs its official probe order
    // (nvenc -> quicksync -> amdvce -> mediafoundation -> software).
    // Hardware-adaptive Moonlight/Sunshine quality & latency calibration:
    //   - NVIDIA RTX 30/40/50 (Ampere/Ada/Blackwell): P4 + quarter_res 2-pass + spatial AQ (~1.5-2.5ms encode, sharp text)
    //   - NVIDIA RTX 20 / GTX / unknown: P3 + quarter_res 2-pass + spatial AQ (balanced quality & latency)
    //   - Official Sunshine VBV baseline (`nvenc_vbv_increase = 0`) prevents UDP bursts stalling WireGuard/4G/5G links
    //   - AMD Radeon (AMF): balanced quality + vbr_latency (Sunshine defaults)
    //   - Intel QuickSync: "faster" on <=4 logical CPUs, "medium" on >4 logical CPUs
    //   - CPU Software: sw_preset = ultrafast + auto min_threads from logical CPU count
    let explicit_gpu = {
        let g = settings.gpu_adapter.trim();
        if g.is_empty() || g.eq_ignore_ascii_case("auto") {
            None
        } else {
            Some(g)
        }
    };
    let effective_gpu = explicit_gpu.or_else(|| discrete_gpu.map(str::trim).filter(|s| !s.is_empty()));
    let auto_pin_vdd_dgpu = explicit_gpu.is_none()
        && (settings.encoder == "auto" || settings.encoder.trim().is_empty())
        && vdd.enabled
        && (vdd.always_use_virtual_display || vdd.blank_physical_displays)
        && effective_gpu
            .map(crate::sysinfo::is_discrete_gpu_name)
            .unwrap_or(false);

    let effective_encoder: String = if let Some(gpu) = explicit_gpu {
        if settings.encoder == "software" {
            "software".to_string()
        } else if let Some(pref) = crate::sysinfo::preferred_encoder_for_gpu(gpu) {
            if settings.encoder == "auto" || settings.encoder.trim().is_empty() || settings.encoder != pref {
                pref.to_string()
            } else {
                settings.encoder.clone()
            }
        } else {
            settings.encoder.clone()
        }
    } else if auto_pin_vdd_dgpu {
        effective_gpu
            .and_then(crate::sysinfo::preferred_encoder_for_gpu)
            .unwrap_or("auto")
            .to_string()
    } else {
        settings.encoder.clone()
    };

    let sharp_profile = settings.encode_profile.trim().eq_ignore_ascii_case("sharp");
    let rtx30_plus = effective_gpu.map(is_rtx_30_or_newer).unwrap_or(false);
    let amd_gpu = effective_gpu.map(is_amd_gpu).unwrap_or(false);
    let intel_gpu = effective_gpu.map(is_intel_gpu).unwrap_or(false);
    let cpus = crate::sysinfo::detect_logical_cpus();
    let qsv_preset = recommended_qsv_preset(cpus, sharp_profile);
    let sw_threads = crate::sysinfo::recommended_sw_min_threads(cpus);

    updates.insert("max_bitrate", Some("0".to_string()));
    updates.insert("qp", Some("22".to_string()));
    if sharp_profile {
        updates.insert(
            "nvenc_preset",
            Some(if rtx30_plus { "4" } else { "3" }.to_string()),
        );
        updates.insert("nvenc_twopass", Some("quarter_res".to_string()));
        updates.insert("nvenc_spatial_aq", Some("enabled".to_string()));
    } else {
        // Low-latency gaming profile: pure hardware NVENC (P1, no CUDA 3D spatial-aq / two-pass contention under HAGS).
        updates.insert("nvenc_preset", Some("1".to_string()));
        updates.insert("nvenc_twopass", Some("disabled".to_string()));
        updates.insert("nvenc_spatial_aq", Some("disabled".to_string()));
    }
    updates.insert("nvenc_latency_over_power", Some("enabled".to_string()));
    updates.insert("nvenc_vbv_increase", Some("0".to_string()));

    if effective_encoder == "amdvce" || (effective_encoder == "auto" && amd_gpu) {
        updates.insert(
            "amd_quality",
            Some(if sharp_profile { "balanced" } else { "speed" }.to_string()),
        );
        updates.insert("amd_rc", Some("vbr_latency".to_string()));
    } else {
        updates.insert("amd_quality", None);
        updates.insert("amd_rc", None);
    }

    if effective_encoder == "auto" || effective_encoder.trim().is_empty() {
        updates.insert("encoder", None);
        if intel_gpu {
            updates.insert("qsv_preset", Some(qsv_preset.to_string()));
        } else {
            updates.insert("qsv_preset", None);
        }
        updates.insert("sw_preset", Some("ultrafast".to_string()));
        updates.insert("min_threads", Some(sw_threads.to_string()));
    } else {
        updates.insert("encoder", Some(effective_encoder.clone()));
        if effective_encoder == "quicksync" {
            updates.insert("qsv_preset", Some(qsv_preset.to_string()));
        } else {
            updates.insert("qsv_preset", None);
        }
        if effective_encoder == "software" {
            updates.insert("sw_preset", Some("ultrafast".to_string()));
            updates.insert("min_threads", Some(sw_threads.to_string()));
        } else {
            updates.insert("sw_preset", None);
            updates.insert("min_threads", None);
        }
    }

    // Pin `adapter_name` when:
    // 1) User explicitly selected a manual GPU (`gpu_adapter`), OR
    // 2) User explicitly selected a hardware encoder (`nvenc`/`quicksync`/`amdvce`), OR
    // 3) Auto mode with active VDD (`always_use_virtual_display` or `blank_physical_displays`)
    //    on a discrete GPU, preventing Sunshine from jumping onto an iGPU during re-enumeration.
    // Otherwise (Auto streaming physical monitor on hybrid-GPU/Optimus laptops), leave `adapter_name`
    // unset so Sunshine captures whichever GPU drives the active physical monitor.
    if let Some(gpu) = explicit_gpu {
        updates.insert("adapter_name", Some(gpu.to_string()));
    } else if auto_pin_vdd_dgpu || (effective_encoder != "auto" && effective_encoder != "software") {
        if let Some(gpu) = effective_gpu {
            updates.insert("adapter_name", Some(gpu.to_string()));
        } else {
            updates.insert("adapter_name", None);
        }
    } else {
        updates.insert("adapter_name", None);
    }

    // Route official Sunshine logfile into iShine\logs\sunshine.log (rotated <= 4 MB by iShine).
    let logs_dir = crate::logging::resolve_logs_dir("iShine");
    let sunshine_log = logs_dir.join("sunshine.log");
    crate::logging::rotate_if_oversized(&sunshine_log, 2 * 1024 * 1024);
    updates.insert("log_path", Some(sunshine_log.to_string_lossy().to_string()));
    updates.insert("min_log_level", Some("info".to_string()));

    updates.insert("hevc_mode", Some(settings.hevc_mode.min(3).to_string()));
    updates.insert("av1_mode", Some(settings.av1_mode.min(3).to_string()));
    updates.insert(
        "fec_percentage",
        Some(settings.fec_percentage.min(255).to_string()),
    );
    match settings.minimum_fps_target {
        Some(fps) if fps > 0 => {
            updates.insert("minimum_fps_target", Some(fps.min(240).to_string()));
        }
        _ => {
            updates.insert("minimum_fps_target", None);
        }
    }
    updates.insert(
        "controller",
        Some(
            if settings.controller_enabled {
                "enabled"
            } else {
                "disabled"
            }
            .to_string(),
        ),
    );
    updates.insert("gamepad", Some(settings.gamepad_type.clone()));

    // Enforce 100% headless Sunshine engine (zero Sunshine tray icon, zero update popups, localhost admin only).
    updates.insert("system_tray", Some("disabled".to_string()));
    updates.insert("notify_pre_releases", Some("disabled".to_string()));
    updates.insert("origin_web_ui_allowed", Some("pc".to_string()));

    // Virtual Display is managed transactionally by `vdd-ctl.exe` in `apps.json` prep-cmd;
    // keep Sunshine's own display-device override disabled so it never conflicts with `vdd-ctl.exe`.
    updates.insert("dd_configuration_option", Some("disabled".to_string()));
    updates.insert("dd_resolution_option", Some("disabled".to_string()));
    updates.insert("dd_refresh_rate_option", Some("disabled".to_string()));
    updates.insert(
        "dd_hdr_option",
        Some(
            if vdd.enabled && vdd.hdr_enabled {
                "auto"
            } else {
                "disabled"
            }
            .to_string(),
        ),
    );

    let existing = std::fs::read_to_string(path).unwrap_or_default();
    updates.insert("sunshine_name", Some("iShine".to_string()));

    let mut output_lines: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if let Some((k, _)) = trimmed.split_once('=') {
            let key = k.trim();
            if let Some(new_val) = updates.get(key) {
                seen.insert(key.to_string());
                if let Some(val) = new_val {
                    output_lines.push(format!("{key} = {val}"));
                }
                continue;
            }
        }
        output_lines.push(raw_line.to_string());
    }

    for (key, maybe_val) in &updates {
        if !seen.contains(*key) {
            if let Some(val) = maybe_val {
                output_lines.push(format!("{key} = {val}"));
            }
        }
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = format!("{}\n", output_lines.join("\n").trim_end());
    std::fs::write(path, body)
        .with_context(|| format!("failed writing Sunshine config at {}", path.display()))?;
    Ok(())
}

/// Silently restart the native iShineEngine Windows service (zero CMD popup).
pub fn restart_sunshine_service() -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let svc = "iShineEngine";
        let q = silent_command("sc").args(["query", svc]).output();
        if matches!(q, Ok(o) if o.status.success()) {
            let _ = silent_command("sc").args(["stop", svc]).output();
            wait_for_sunshine_service_stopped(Duration::from_secs(10));
            for attempt in 0..5 {
                let start = silent_command("sc").args(["start", svc]).output()?;
                if start.status.success() {
                    return Ok(());
                }
                let out_txt = format!(
                    "{}{}",
                    String::from_utf8_lossy(&start.stdout),
                    String::from_utf8_lossy(&start.stderr)
                );
                if out_txt.contains("1056") || out_txt.contains("RUNNING") {
                    return Ok(());
                }
                if attempt < 4 {
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
        bail!("Unable to restart iShineEngine service (may require Administrator rights)")
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(())
    }
}

/// Local HTTPS client for LizardByte Sunshine Web Admin API (`127.0.0.1:47990/api/*`).
#[derive(Clone)]
pub struct SunshineAdminClient {
    http: reqwest::Client,
    creds: SunshineCredentials,
}

impl SunshineAdminClient {
    pub fn new(creds: SunshineCredentials) -> Result<Self> {
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(6))
            .build()
            .context("failed building Sunshine local HTTPS client")?;
        Ok(Self { http, creds })
    }

    pub fn is_configured(&self) -> bool {
        self.creds.is_configured()
    }

    pub async fn check_reachable(&self) -> bool {
        let url = format!("{}/api/config", self.creds.resolved_url());
        self.http.get(&url).send().await.is_ok()
    }

    pub async fn get_config(&self) -> Result<serde_json::Value> {
        self.ensure_configured()?;
        let url = format!("{}/api/config", self.creds.resolved_url());
        let resp = self
            .http
            .get(&url)
            .basic_auth(&self.creds.username, Some(&self.creds.password))
            .send()
            .await
            .context("unable to reach local Sunshine API")?;

        if !resp.status().is_success() {
            bail!("Sunshine GET /api/config rejected with HTTP {}", resp.status());
        }
        Ok(resp.json::<serde_json::Value>().await?)
    }

    pub async fn save_config(&self, config: &serde_json::Value) -> Result<()> {
        self.ensure_configured()?;
        let url = format!("{}/api/config", self.creds.resolved_url());
        let resp = self
            .http
            .post(&url)
            .basic_auth(&self.creds.username, Some(&self.creds.password))
            .json(config)
            .send()
            .await
            .context("unable to reach local Sunshine API")?;

        if !resp.status().is_success() {
            bail!("Sunshine POST /api/config failed ({})", resp.status());
        }
        Ok(())
    }

    /// First-run unauthenticated credential bootstrap via Sunshine's `POST /api/password`
    /// (`{newUsername, newPassword, confirmNewPassword}`), which lets `iShineEngine` (`LocalSystem`)
    /// write `sunshine_state.json` even when `iShine.exe` runs non-elevated.
    pub async fn bootstrap_first_run_creds(&self) -> bool {
        if !self.creds.is_configured() {
            return false;
        }
        let pw_url = format!("{}/api/password", self.creds.resolved_url());
        let body = serde_json::json!({
            "newUsername": self.creds.username,
            "newPassword": self.creds.password,
            "confirmNewPassword": self.creds.password,
        });
        let resp = self.http.post(&pw_url).json(&body).send().await;
        match resp {
            Ok(r) if r.status().is_success() => {
                if let Ok(val) = r.json::<serde_json::Value>().await {
                    let ok = val.get("status").and_then(|v| v.as_bool()).unwrap_or(false);
                    if ok {
                        tracing::info!("Sunshine first-run credentials initialized via /api/password");
                        return true;
                    }
                    let err = val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown");
                    tracing::warn!("Sunshine /api/password returned status=false: {err}");
                }
                false
            }
            Ok(r) => {
                tracing::warn!("Sunshine POST /api/password returned {}", r.status());
                false
            }
            Err(e) => {
                tracing::warn!("Sunshine POST /api/password failed: {e:#}");
                false
            }
        }
    }

    /// Verify local Sunshine Admin API accepts our credentials; on HTTP 401, automatically
    /// bootstrap first-run `/api/password` (if uninitialized) or re-apply `--creds` and restart
    /// `iShineEngine`, then re-verify `GET /api/pin` actually returns 2xx.
    pub async fn ensure_auth_synced(&self) -> bool {
        if !self.creds.is_configured() {
            return false;
        }
        let url = format!("{}/api/pin", self.creds.resolved_url());
        let resp = self
            .http
            .get(&url)
            .basic_auth(&self.creds.username, Some(&self.creds.password))
            .send()
            .await;
        match resp {
            Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                tracing::warn!("Sunshine Admin /api/pin returned 401 -> attempting credential sync");
                let state_uninitialized = tokio::task::spawn_blocking(|| {
                    let conf = find_sunshine_conf_path();
                    let state_json = conf
                        .parent()
                        .map(|p| p.join("sunshine_state.json"))
                        .unwrap_or_else(|| {
                            PathBuf::from(r"C:\Program Files\iShine\engine\config\sunshine_state.json")
                        });
                    std::fs::read_to_string(&state_json)
                        .map(|s| !s.contains("username"))
                        .unwrap_or(true)
                })
                .await
                .unwrap_or(false);

                let mut synced = false;
                if state_uninitialized {
                    synced = self.bootstrap_first_run_creds().await;
                }
                if !synced {
                    let creds_clone = self.creds.clone();
                    let applied = tokio::task::spawn_blocking(move || apply_sunshine_creds(&creds_clone))
                        .await
                        .unwrap_or(false);
                    if applied {
                        for _ in 0..24 {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            let up = tokio::task::spawn_blocking(is_sunshine_running)
                                .await
                                .unwrap_or(false);
                            if up {
                                synced = true;
                                break;
                            }
                        }
                    }
                }
                if !synced {
                    tracing::warn!("Sunshine credential resync failed -> local Admin API remains unauthorized");
                    return false;
                }
                // Re-verify Basic auth now succeeds.
                match self
                    .http
                    .get(&url)
                    .basic_auth(&self.creds.username, Some(&self.creds.password))
                    .send()
                    .await
                {
                    Ok(r2) if r2.status().is_success() => true,
                    Ok(r2) => {
                        tracing::warn!("Sunshine /api/pin still returned {} after credential sync", r2.status());
                        false
                    }
                    Err(e) => {
                        tracing::warn!("Sunshine /api/pin verification failed after sync: {e:#}");
                        false
                    }
                }
            }
            Ok(r) if r.status().is_success() => true,
            Ok(r) => {
                tracing::warn!("Sunshine /api/pin unexpected status {}", r.status());
                false
            }
            Err(e) => {
                tracing::warn!("Sunshine /api/pin unreachable: {e:#}");
                false
            }
        }
    }

    /// Live self-heal for Sunshine v2026 paired client certificates (#5696):
    /// 1) Re-enables any disabled `"iRemote"` client via `POST /api/clients/update`.
    /// 2) Unpairs older duplicate entries sharing the same certificate PEM via `POST /api/clients/unpair`
    ///    so Sunshine rebuilds its in-memory `cert_chain` cleanly without needing a restart.
    async fn repair_duplicate_clients_live(&self) {
        let list_url = format!("{}/api/clients/list", self.creds.resolved_url());
        let update_url = format!("{}/api/clients/update", self.creds.resolved_url());
        let unpair_url = format!("{}/api/clients/unpair", self.creds.resolved_url());

        // 1) Re-enable any disabled iRemote entries via Sunshine's live Admin API.
        if let Ok(resp) = self
            .http
            .get(&list_url)
            .basic_auth(&self.creds.username, Some(&self.creds.password))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(certs) = val.get("named_certs").and_then(|v| v.as_array()) {
                        for c in certs {
                            let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            let uuid = c.get("uuid").and_then(|v| v.as_str()).unwrap_or("");
                            let enabled = c
                                .get("enabled")
                                .and_then(|v| {
                                    v.as_bool()
                                        .or_else(|| v.as_str().map(|s| s.eq_ignore_ascii_case("true")))
                                })
                                .unwrap_or(true);
                            if !uuid.is_empty() && name.eq_ignore_ascii_case("iRemote") && !enabled {
                                let _ = self
                                    .http
                                    .post(&update_url)
                                    .basic_auth(&self.creds.username, Some(&self.creds.password))
                                    .json(&serde_json::json!({ "uuid": uuid, "enabled": true }))
                                    .send()
                                    .await;
                            }
                        }
                    }
                }
            }
        }

        // 2) Inspect `sunshine_state.json` for duplicate PEM certs (keep newest uuid, unpair older dupes via live API).
        let duplicate_uuids: Vec<String> = tokio::task::spawn_blocking(|| {
            let conf = find_sunshine_conf_path();
            let state_json = conf
                .parent()
                .map(|p| p.join("sunshine_state.json"))
                .unwrap_or_else(|| {
                    PathBuf::from(r"C:\Program Files\iShine\engine\config\sunshine_state.json")
                });
            let Ok(raw) = std::fs::read_to_string(&state_json) else {
                return Vec::new();
            };
            let Ok(root_val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return Vec::new();
            };
            let Some(arr) = root_val
                .get("root")
                .and_then(|r| r.get("named_devices"))
                .and_then(|d| d.as_array())
            else {
                return Vec::new();
            };
            let mut seen = std::collections::HashSet::<String>::new();
            let mut dupes = Vec::new();
            for item in arr.iter().rev() {
                let cert = item
                    .get("cert")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let uuid = item
                    .get("uuid")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !cert.is_empty() && !seen.insert(cert) && !uuid.is_empty() {
                    dupes.push(uuid);
                }
            }
            dupes
        })
        .await
        .unwrap_or_default();

        for uuid in duplicate_uuids {
            let _ = self
                .http
                .post(&unpair_url)
                .basic_auth(&self.creds.username, Some(&self.creds.password))
                .json(&serde_json::json!({ "uuid": uuid }))
                .send()
                .await;
        }
    }

    pub async fn submit_pin(&self, pin: &str, client_name: &str) -> Result<()> {
        self.ensure_configured()?;
        let my_gen = PAIR_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let url = format!("{}/api/pin", self.creds.resolved_url());

        // Special sentinel used by iRemote to clear stale pending pairings (HTTP 409 recovery)
        // AND cancel any earlier in-flight submit_pin poller via PAIR_GENERATION bump above.
        if pin.trim() == "__CLEAR__" || pin.trim() == "__REPAIR_CERTS__" {
            let repair_certs = pin.trim() == "__REPAIR_CERTS__";
            let mut first_resp = self
                .http
                .get(&url)
                .basic_auth(&self.creds.username, Some(&self.creds.password))
                .send()
                .await
                .ok();
            if let Some(ref resp) = first_resp {
                if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
                    if !self.ensure_auth_synced().await {
                        tracing::warn!(
                            "submit_pin({pin}): Sunshine returned 401 unauthorized and credential resync failed"
                        );
                        bail!("Sunshine returned 401 unauthorized; auto-pairing credential resync failed");
                    }
                    first_resp = self
                        .http
                        .get(&url)
                        .basic_auth(&self.creds.username, Some(&self.creds.password))
                        .send()
                        .await
                        .ok();
                }
            }
            if let Some(resp) = first_resp {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<serde_json::Value>().await {
                        if let Some(arr) = val.get("pairings").and_then(|v| v.as_array()) {
                            for item in arr {
                                if let Some(pid) = item.get("id").and_then(|v| v.as_str()) {
                                    let _ = self
                                        .http
                                        .delete(&url)
                                        .basic_auth(
                                            &self.creds.username,
                                            Some(&self.creds.password),
                                        )
                                        .json(&serde_json::json!({ "pairing_id": pid }))
                                        .send()
                                        .await;
                                }
                            }
                        }
                    }
                }
            }
            if repair_certs {
                self.repair_duplicate_clients_live().await;
            }
            return Ok(());
        }

        // Sunshine v2026+ requires `pairing_id` obtained from `GET /api/pin` (`{"pairings":[{"id":"..."}]}`).
        // Poll briefly so Phase 1 `/pair` from the client has time to register in Sunshine's pending queue.
        let mut pairing_id: Option<String> = None;
        for _ in 0..30 {
            if PAIR_GENERATION.load(Ordering::SeqCst) != my_gen {
                // Superseded by __CLEAR__ or a newer pairing attempt -> fail explicitly so caller retries.
                bail!("pairing request superseded by a newer attempt");
            }
            if let Ok(resp) = self
                .http
                .get(&url)
                .basic_auth(&self.creds.username, Some(&self.creds.password))
                .send()
                .await
            {
                if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
                    tracing::warn!("submit_pin: GET /api/pin returned 401 during polling");
                    let _ = self.ensure_auth_synced().await;
                    bail!("Sunshine restarted after credential resync; retry pairing");
                }
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<serde_json::Value>().await {
                        if let Some(arr) = val.get("pairings").and_then(|v| v.as_array()) {
                            if let Some(last) = arr.last() {
                                if let Some(pid) = last.get("id").and_then(|v| v.as_str()) {
                                    pairing_id = Some(pid.to_string());
                                    break;
                                }
                            }
                        }
                    }
                } else if resp.status() == reqwest::StatusCode::NOT_FOUND
                    || resp.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED
                {
                    // Older Sunshine builds without GET /api/pin -> fall back to legacy POST without pairing_id.
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        if PAIR_GENERATION.load(Ordering::SeqCst) != my_gen {
            bail!("pairing request superseded by a newer attempt");
        }

        let clean_name = if client_name.trim().is_empty() {
            "iRemote"
        } else {
            client_name.trim()
        };
        let payload = if let Some(pid) = pairing_id {
            serde_json::json!({
                "pairing_id": pid,
                "pin": pin.trim(),
                "name": clean_name
            })
        } else {
            serde_json::json!({
                "pin": pin.trim(),
                "name": clean_name
            })
        };

        let resp = self
            .http
            .post(&url)
            .basic_auth(&self.creds.username, Some(&self.creds.password))
            .json(&payload)
            .send()
            .await
            .context("unable to reach local Sunshine /api/pin")?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            tracing::warn!("submit_pin: POST /api/pin returned 401");
            let _ = self.ensure_auth_synced().await;
            bail!("Sunshine restarted after credential resync; retry pairing");
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            tracing::warn!("Sunshine POST /api/pin failed ({status}): {body}");
            bail!("Sunshine POST /api/pin failed ({status}): {body}");
        }
        if let Ok(val) = resp.json::<serde_json::Value>().await {
            let rejected = match val.get("status") {
                Some(v) if v.as_bool() == Some(false) => true,
                Some(v) if v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("false")) => true,
                _ => false,
            };
            if rejected {
                bail!("Sunshine rejected PIN pairing request");
            }
        }
        Ok(())
    }

    pub async fn close_app(&self) -> Result<()> {
        self.ensure_configured()?;
        let url = format!("{}/api/apps/close", self.creds.resolved_url());
        let mut resp = self
            .http
            .post(&url)
            .timeout(Duration::from_secs(15))
            .basic_auth(&self.creds.username, Some(&self.creds.password))
            .send()
            .await
            .context("unable to reach local Sunshine /api/apps/close")?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            tracing::warn!("close_app: Sunshine returned 401 unauthorized -> attempting credential resync");
            if !self.ensure_auth_synced().await {
                bail!("Sunshine POST /api/apps/close returned 401 unauthorized and credential resync failed");
            }
            resp = self
                .http
                .post(&url)
                .timeout(Duration::from_secs(15))
                .basic_auth(&self.creds.username, Some(&self.creds.password))
                .send()
                .await
                .context("unable to reach local Sunshine /api/apps/close after auth resync")?;
        }
        if !resp.status().is_success() {
            bail!("Sunshine POST /api/apps/close failed ({})", resp.status());
        }
        Ok(())
    }

    pub async fn restart(&self) -> Result<()> {
        self.ensure_configured()?;
        let url = format!("{}/api/restart", self.creds.resolved_url());
        let resp = self
            .http
            .post(&url)
            .basic_auth(&self.creds.username, Some(&self.creds.password))
            .send()
            .await
            .context("unable to reach local Sunshine /api/restart")?;
        if !resp.status().is_success() {
            bail!("Sunshine POST /api/restart failed ({})", resp.status());
        }
        Ok(())
    }

    fn ensure_configured(&self) -> Result<()> {
        if !self.creds.is_configured() {
            bail!("Sunshine local admin credentials are not configured");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sunshine_conf_roundtrip_preserves_unmanaged_keys() {
        let tmp = std::env::temp_dir().join(format!("sunshine-test-{}.conf", rand::random::<u64>()));
        std::fs::write(&tmp, "sunshine_name = MyHost\ncapture = ddx\nfec_percentage = 5\n").unwrap();

        let s = SunshineHostSettings {
            gpu_adapter: String::new(),
            encoder: "auto".into(),
            encode_profile: "low_latency".into(),
            hevc_mode: 0,
            av1_mode: 0,
            fec_percentage: 20,
            minimum_fps_target: Some(60),
            controller_enabled: false,
            gamepad_type: "auto".into(),
        };
        save_sunshine_conf_to_path(&tmp, &s, &VirtualDisplayConfig::default(), Some("NVIDIA GeForce RTX 3070 Ti"))
            .unwrap();
        let written = std::fs::read_to_string(&tmp).unwrap();
        assert!(written.contains("sunshine_name = iShine"));
        assert!(written.contains("capture = ddx"));
        assert!(written.contains("nvenc_preset = 1"));
        assert!(written.contains("nvenc_twopass = disabled"));
        assert!(written.contains("nvenc_spatial_aq = disabled"));
        assert!(written.contains("nvenc_latency_over_power = enabled"));
        assert!(written.contains("nvenc_vbv_increase = 0"));
        assert!(written.contains("fec_percentage = 20"));
        assert!(written.contains("minimum_fps_target = 60"));
        assert!(written.contains("controller = disabled"));
        assert!(!written.contains("adapter_name = "));
        assert!(!written.contains("encoder = "));

        // Sharp profile enables P4 (RTX 30+) / P3 (GTX) + quarter_res + spatial_aq.
        let s_sharp = SunshineHostSettings {
            encode_profile: "sharp".into(),
            ..s.clone()
        };
        save_sunshine_conf_to_path(&tmp, &s_sharp, &VirtualDisplayConfig::default(), Some("NVIDIA GeForce RTX 3070 Ti"))
            .unwrap();
        let written_sharp = std::fs::read_to_string(&tmp).unwrap();
        assert!(written_sharp.contains("nvenc_preset = 4"));
        assert!(written_sharp.contains("nvenc_twopass = quarter_res"));
        assert!(written_sharp.contains("nvenc_spatial_aq = enabled"));

        // Auto mode with active VDD (blank_physical/always_vdd) on a discrete GPU MUST pin dGPU so Sunshine
        // never falls back onto iGPU during encoder re-enumeration.
        let vdd_blank = VirtualDisplayConfig {
            enabled: true,
            blank_physical_displays: true,
            ..VirtualDisplayConfig::default()
        };
        save_sunshine_conf_to_path(&tmp, &s, &vdd_blank, Some("NVIDIA GeForce RTX 3070 Ti")).unwrap();
        let written_vdd = std::fs::read_to_string(&tmp).unwrap();
        assert!(written_vdd.contains("adapter_name = NVIDIA GeForce RTX 3070 Ti"));
        assert!(written_vdd.contains("encoder = nvenc"));

        // Manual GPU selection ("Intel(R) UHD Graphics 770") with encoder="auto" MUST pin adapter_name + quicksync.
        let s_manual_igpu = SunshineHostSettings {
            gpu_adapter: "Intel(R) UHD Graphics 770".into(),
            ..s.clone()
        };
        save_sunshine_conf_to_path(
            &tmp,
            &s_manual_igpu,
            &VirtualDisplayConfig::default(),
            Some("NVIDIA GeForce RTX 3070 Ti"),
        )
        .unwrap();
        let written_igpu = std::fs::read_to_string(&tmp).unwrap();
        assert!(written_igpu.contains("adapter_name = Intel(R) UHD Graphics 770"));
        assert!(written_igpu.contains("encoder = quicksync"));
        assert!(written_igpu.contains("qsv_preset = "));

        // Manual GPU selection with explicit software encoder preserves software encoding on chosen adapter.
        let s_manual_sw = SunshineHostSettings {
            gpu_adapter: "Intel(R) UHD Graphics 770".into(),
            encoder: "software".into(),
            ..s.clone()
        };
        save_sunshine_conf_to_path(
            &tmp,
            &s_manual_sw,
            &VirtualDisplayConfig::default(),
            Some("NVIDIA GeForce RTX 3070 Ti"),
        )
        .unwrap();
        let written_sw = std::fs::read_to_string(&tmp).unwrap();
        assert!(written_sw.contains("adapter_name = Intel(R) UHD Graphics 770"));
        assert!(written_sw.contains("encoder = software"));

        // Legacy NVIDIA GTX / unknown GPU in sharp profile preserves balanced P3 + quarter_res + spatial_aq baseline
        save_sunshine_conf_to_path(&tmp, &s_sharp, &VirtualDisplayConfig::default(), Some("NVIDIA GeForce GTX 1060 6GB"))
            .unwrap();
        let written_gtx = std::fs::read_to_string(&tmp).unwrap();
        assert!(written_gtx.contains("nvenc_preset = 3"));
        assert!(written_gtx.contains("nvenc_twopass = quarter_res"));
        assert!(written_gtx.contains("nvenc_spatial_aq = enabled"));
        assert_eq!(recommended_qsv_preset(4, false), "veryfast");
        assert_eq!(recommended_qsv_preset(16, false), "faster");
        assert_eq!(recommended_qsv_preset(4, true), "faster");
        assert_eq!(recommended_qsv_preset(16, true), "medium");

        // Explicit GPU encoder ("nvenc") MUST pin adapter_name to the chosen GPU.
        let s_nv = SunshineHostSettings {
            encoder: "nvenc".into(),
            ..s
        };
        save_sunshine_conf_to_path(&tmp, &s_nv, &VirtualDisplayConfig::default(), Some("NVIDIA GeForce RTX 3070 Ti"))
            .unwrap();
        let written_nv = std::fs::read_to_string(&tmp).unwrap();
        assert!(written_nv.contains("encoder = nvenc"));
        assert!(written_nv.contains("adapter_name = NVIDIA GeForce RTX 3070 Ti"));

        let _ = std::fs::remove_file(&tmp);
    }
}
