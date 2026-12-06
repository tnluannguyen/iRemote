use anyhow::{bail, Result};
use iremote_proto::derive_permanent_device_id;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Spawn a subprocess without popping up a visible Windows black CMD/PowerShell console window.
pub fn silent_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[derive(Debug, Clone)]
pub struct DetectedMeshVpn {
    pub provider: String,
    pub ip: String,
    pub interface_name: String,
}

/// Directory storing persistent per-machine iRemote/iShine state (`%APPDATA%\iRemote` on Windows).
pub fn app_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("iRemote");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("iRemote");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".config").join("iremote");
    }
    PathBuf::from(".iremote")
}

/// Read the OS hardware Machine GUID and derive an immutable 9-digit Device ID for this machine.
pub fn get_permanent_device_id() -> String {
    let raw_uid = read_os_machine_uid().unwrap_or_else(fallback_persisted_uid);
    derive_permanent_device_id(&raw_uid)
}

fn read_os_machine_uid() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let out = silent_command("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
            ])
            .output()
            .ok()?;
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for line in stdout.lines() {
                if line.contains("MachineGuid") {
                    if let Some(val) = line.split_whitespace().last() {
                        if val.len() >= 16 {
                            return Some(val.trim().to_string());
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let out = silent_command("ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for line in stdout.lines() {
                if line.contains("IOPlatformUUID") {
                    if let Some(val) = line.split('"').nth(3) {
                        if val.len() >= 16 {
                            return Some(val.trim().to_string());
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        for p in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
            if let Ok(s) = std::fs::read_to_string(p) {
                let trimmed = s.trim();
                if trimmed.len() >= 16 {
                    return Some(trimmed.to_string());
                }
            }
        }
    }

    None
}

fn fallback_persisted_uid() -> String {
    let path = app_data_dir().join("machine.uid");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if trimmed.len() >= 16 {
            return trimmed.to_string();
        }
    }
    let bytes: [u8; 16] = rand::random();
    let uid = hex::encode(bytes);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, &uid);
    uid
}

/// Automatically detect an active NetBird or Tailscale CGNAT (`100.64.0.0/10`) tunnel interface.
/// NetBird is strictly prioritized over Tailscale if both are installed.
pub fn detect_mesh_vpn() -> Option<DetectedMeshVpn> {
    let ifaces = local_ip_address::list_afinet_netifas().ok()?;

    let mut tailscale_match: Option<DetectedMeshVpn> = None;
    let mut generic_cgnat: Option<DetectedMeshVpn> = None;

    for (name, ip) in ifaces {
        let IpAddr::V4(v4) = ip else { continue };
        let octets = v4.octets();
        let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
        if !is_cgnat {
            continue;
        }

        let lower = name.to_ascii_lowercase();
        let ip_str = v4.to_string();

        if lower.starts_with("wt") || lower.contains("netbird") {
            return Some(DetectedMeshVpn {
                provider: "NetBird".to_string(),
                ip: ip_str,
                interface_name: name,
            });
        }

        if lower.contains("tailscale") {
            tailscale_match = Some(DetectedMeshVpn {
                provider: "Tailscale".to_string(),
                ip: ip_str,
                interface_name: name,
            });
        } else if generic_cgnat.is_none() {
            generic_cgnat = Some(DetectedMeshVpn {
                provider: "Mesh".to_string(),
                ip: ip_str,
                interface_name: name,
            });
        }
    }

    tailscale_match.or(generic_cgnat)
}

fn is_virtual_or_vpn_iface(lower: &str) -> bool {
    lower.contains("vethernet")
        || lower.contains("docker")
        || lower.contains("wsl")
        || lower.contains("vmware")
        || lower.contains("virtualbox")
        || lower.contains("hyper-v")
        || lower.contains("tailscale")
        || lower.contains("netbird")
        || lower.starts_with("wt")
        || lower.contains("zerotier")
        || lower.contains("hamachi")
        || lower.contains("radmin")
        || lower.contains("wireguard")
        || lower.starts_with("wg")
        || lower.contains("openvpn")
        || lower.contains("wintun")
        || lower.contains("tap-windows")
        || lower.contains("nordlynx")
        || lower.contains("cloudflare")
        || lower.contains("mullvad")
        || lower.starts_with("utun")
        || lower.contains("teredo")
        || lower.contains("isatap")
}

fn is_wifi_iface(lower: &str) -> bool {
    lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("wlan")
        || lower.contains("wireless")
}

fn detect_primary_lan_iface() -> Option<(String, &'static str)> {
    let ifaces = local_ip_address::list_afinet_netifas().ok()?;
    let mut best: Option<((u8, bool), String, &'static str)> = None;

    for (name, ip) in ifaces {
        let IpAddr::V4(v4) = ip else { continue };
        if v4.is_loopback() || v4.is_link_local() {
            continue;
        }
        let octets = v4.octets();
        // Exclude CGNAT mesh range (handled separately by detect_mesh_vpn)
        if octets[0] == 100 && (64..=127).contains(&octets[1]) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if is_virtual_or_vpn_iface(&lower) {
            continue;
        }

        let prio = if octets[0] == 192 && octets[1] == 168 {
            3
        } else if octets[0] == 10 {
            2
        } else if octets[0] == 172 && (16..=31).contains(&octets[1]) {
            1
        } else {
            0
        };
        if prio == 0 {
            continue;
        }
        let is_wired = !is_wifi_iface(&lower);
        let kind = if is_wired { "LAN" } else { "WIFI" };
        let key = (prio, is_wired);
        if best.as_ref().is_none_or(|(k, _, _)| key > *k) {
            best = Some((key, v4.to_string(), kind));
        }
    }

    best.map(|(_, ip, kind)| (ip, kind))
}

/// Detect the primary local RFC1918 LAN IPv4 address (excluding virtual/VPN/WSL/Docker adapters).
pub fn detect_lan_ip() -> Option<String> {
    detect_primary_lan_iface().map(|(ip, _)| ip)
}

pub fn detect_hostname() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if !name.trim().is_empty() {
            return name.trim().to_string();
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        if !name.trim().is_empty() {
            return name.trim().to_string();
        }
    }
    if let Ok(out) = silent_command("hostname").output() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "iShine".to_string()
}

pub fn detect_os_name() -> String {
    #[cfg(target_os = "windows")]
    {
        "Windows".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        "macOS".to_string()
    }
    #[cfg(target_os = "linux")]
    {
        "Linux".to_string()
    }
}

/// Score GPU adapter names so discrete GPUs strictly take priority over onboard/integrated GPUs:
/// NVIDIA (400) > AMD Radeon RX/PRO discrete (300) > Intel Arc discrete (200) > iGPU (100).
pub fn score_gpu_priority(name: &str) -> u16 {
    let lower = name.to_ascii_lowercase();
    if lower.contains("virtual")
        || lower.contains("basic display")
        || lower.contains("indirect")
        || lower.contains("mttvdd")
        || lower.contains("idd")
        || lower.contains("spacedesk")
        || lower.contains("amyuni")
        || lower.contains("parsec")
        || lower.contains("mirror")
        || lower.contains("remote")
        || lower.contains("citrix")
        || lower.contains("usb mobile")
    {
        return 0;
    }

    if lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("rtx ")
        || lower.contains("gtx ")
        || lower.contains("quadro")
        || lower.contains("tesla")
    {
        return 400;
    }

    if lower.contains("amd") || lower.contains("radeon") {
        if lower.contains("rx ")
            || lower.contains("pro ")
            || lower.contains("vega 56")
            || lower.contains("vega 64")
            || lower.contains("xt")
            || lower.contains("xtx")
        {
            return 300;
        }
        return 120;
    }

    if lower.contains("intel") && lower.contains("arc") {
        return 200;
    }

    if lower.contains("intel") {
        return 100;
    }

    50
}

pub fn pick_best_gpu<I, S>(candidates: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    candidates
        .into_iter()
        .map(|s| s.as_ref().trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| (score_gpu_priority(&s), s))
        .filter(|(score, _)| *score > 0)
        .max_by_key(|(score, _)| *score)
        .map(|(_, name)| name)
}

/// Filter raw OS adapter names down to real physical GPUs (excluding virtual/mirror/basic display drivers).
pub fn filter_physical_gpus<I, S>(candidates: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    for raw in candidates {
        let name = raw.as_ref().trim().to_string();
        if name.is_empty() || score_gpu_priority(&name) == 0 {
            continue;
        }
        if !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&name)) {
            out.push(name);
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(score_gpu_priority(a)));
    out
}

/// Detect all real physical GPU adapters on this Host machine, ordered best-first.
pub fn detect_all_physical_gpus() -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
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
        }
        const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;

        let mut raw = Vec::new();
        for idx in 0..64u32 {
            let mut dd = DisplayDeviceW {
                cb: std::mem::size_of::<DisplayDeviceW>() as u32,
                device_name: [0; 32],
                device_string: [0; 128],
                state_flags: 0,
                device_id: [0; 128],
                device_key: [0; 128],
            };
            if unsafe { EnumDisplayDevicesW(std::ptr::null(), idx, &mut dd, 0) } == 0 {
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
            if !name.is_empty() {
                raw.push(name);
            }
        }
        let fast = filter_physical_gpus(raw);
        if !fast.is_empty() {
            return fast;
        }

        if let Ok(out) = silent_command("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name",
            ])
            .output()
        {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                return filter_physical_gpus(stdout.lines());
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = silent_command("system_profiler")
            .args(["SPDisplaysDataType"])
            .output()
        {
            if out.status.success() {
                let gpus: Vec<String> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter_map(|l| l.trim().strip_prefix("Chipset Model:"))
                    .map(|s| s.trim().to_string())
                    .collect();
                return filter_physical_gpus(gpus);
            }
        }
    }
    Vec::new()
}

pub fn detect_gpu_name() -> Option<String> {
    detect_all_physical_gpus().into_iter().next()
}

/// Detect the real physical GPU adapter currently driving the Host's active primary display.
/// On hybrid-GPU systems (e.g. desktop with monitor wired to Intel iGPU while NVIDIA dGPU is headless,
/// or Optimus laptops), Sunshine probes encoders against this active display adapter before `prep-cmd`
/// runs `vdd-ctl up`; binding MttVDD to the same adapter guarantees zero cross-GPU encoder mismatch.
pub fn detect_active_display_gpu() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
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
        }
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
            let ok = unsafe { EnumDisplayDevicesW(std::ptr::null(), idx, &mut dd, 0) };
            if ok == 0 {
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
            if name.is_empty() || score_gpu_priority(&name) == 0 {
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
    #[cfg(not(target_os = "windows"))]
    {
        detect_gpu_name()
    }
}

/// Compute strictly valid Sunshine hardware encoder choices matching the Host's actual physical GPUs.
/// Always includes `"auto"` and `"software"`; hardware encoders appear ONLY when matching silicon exists.
pub fn available_encoders_for_gpus(gpus: &[String]) -> Vec<String> {
    let mut has_nvidia = false;
    let mut has_amd = false;
    let mut has_intel = false;
    for g in gpus {
        let l = g.to_ascii_lowercase();
        if score_gpu_priority(g) == 0 {
            continue;
        }
        if l.contains("nvidia") || l.contains("geforce") || l.contains("rtx ") || l.contains("gtx ") || l.contains("quadro") || l.contains("tesla") {
            has_nvidia = true;
        } else if l.contains("amd") || l.contains("radeon") {
            has_amd = true;
        } else if l.contains("intel") {
            has_intel = true;
        }
    }
    let mut out = vec!["auto".to_string()];
    if has_nvidia {
        out.push("nvenc".to_string());
    }
    if has_amd {
        out.push("amdvce".to_string());
    }
    if has_intel {
        out.push("quicksync".to_string());
    }
    out.push("software".to_string());
    out
}

/// Return true if the GPU name represents a discrete GPU (NVIDIA GeForce/RTX/GTX/Quadro/Tesla,
/// AMD Radeon RX/Pro/Vega/XT, or Intel Arc) rather than an integrated GPU.
pub fn is_discrete_gpu_name(name: &str) -> bool {
    score_gpu_priority(name) >= 200
}

/// Pick the highest-priority discrete GPU from `gpus`, if a discrete GPU is installed.
pub fn pick_preferred_discrete_gpu(gpus: &[String]) -> Option<String> {
    gpus.iter().find(|g| is_discrete_gpu_name(g)).cloned()
}

/// Infer the Sunshine hardware encoder key corresponding to a specific physical GPU name.
pub fn preferred_encoder_for_gpu(gpu_name: &str) -> Option<&'static str> {
    let l = gpu_name.trim().to_ascii_lowercase();
    if l.is_empty() || score_gpu_priority(&l) == 0 {
        return None;
    }
    if l.contains("nvidia")
        || l.contains("geforce")
        || l.contains("rtx ")
        || l.contains("gtx ")
        || l.contains("quadro")
        || l.contains("tesla")
    {
        Some("nvenc")
    } else if l.contains("amd") || l.contains("radeon") {
        Some("amdvce")
    } else if l.contains("intel") || l.contains("arc") || l.contains("iris") || l.contains("uhd") {
        Some("quicksync")
    } else {
        None
    }
}

/// Validate a user-selected GPU adapter name against currently installed physical GPUs.
/// Returns the canonical adapter name if matched, or `None` for Auto / unknown GPUs.
pub fn resolve_selected_gpu(gpus: &[String], requested: &str) -> Option<String> {
    let req = requested.trim();
    if req.is_empty() || req.eq_ignore_ascii_case("auto") {
        return None;
    }
    gpus.iter()
        .find(|g| g.trim().eq_ignore_ascii_case(req))
        .cloned()
}

/// Pick the best physical GPU adapter name matching the user's chosen Sunshine encoder.
pub fn pick_gpu_for_encoder(gpus: &[String], encoder: &str) -> Option<String> {
    match encoder {
        "nvenc" => gpus.iter().find(|g| {
            let l = g.to_ascii_lowercase();
            l.contains("nvidia")
                || l.contains("geforce")
                || l.contains("rtx ")
                || l.contains("gtx ")
                || l.contains("quadro")
                || l.contains("tesla")
        }).cloned(),
        "amdvce" => gpus.iter().find(|g| {
            let l = g.to_ascii_lowercase();
            l.contains("amd") || l.contains("radeon")
        }).cloned(),
        "quicksync" => gpus.iter().find(|g| g.to_ascii_lowercase().contains("intel")).cloned(),
        _ => gpus.first().cloned(),
    }
    .or_else(|| gpus.first().cloned())
}

/// Detect logical CPU thread count (for safe `min_threads` sizing on low-core hosts).
pub fn detect_logical_cpus() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

/// Compute official Sunshine `min_threads` for software encoding so low-core CPUs
/// (e.g., 2C/4T laptops) reserve headroom for Windows, DXGI Desktop Duplication, and networking.
pub fn recommended_sw_min_threads(logical_cpus: usize) -> u32 {
    if logical_cpus <= 4 {
        2
    } else if logical_cpus <= 8 {
        3
    } else {
        4
    }
}

/// Locate bundled native iRemote streaming core executable (`engine\iremote-core.exe`).
pub fn find_iremote_core_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for rel in [r"engine\iremote-core.exe", "iremote-core.exe"] {
                let p = dir.join(rel);
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let installed = PathBuf::from(r"C:\Program Files\iRemote\engine\iremote-core.exe");
        if installed.exists() {
            return Some(installed);
        }
    }
    None
}

/// Query whether Windows Auto-Start (`HKCU\...\Run`) is enabled for `app_name`.
pub fn get_windows_autostart(app_name: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        let out = silent_command("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                app_name,
            ])
            .output();
        matches!(out, Ok(o) if o.status.success())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app_name;
        false
    }
}

/// Enable or disable Windows Auto-Start (`HKCU\...\Run`) cleanly with zero CMD popup.
pub fn set_windows_autostart(app_name: &str, exe_path: &Path, enabled: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        if enabled {
            let quoted = format!("\"{}\" --minimized", exe_path.display());
            let out = silent_command("reg")
                .args([
                    "add",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    app_name,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &quoted,
                    "/f",
                ])
                .output()?;
            if !out.status.success() {
                bail!(
                    "failed setting Windows autostart: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        } else {
            let _ = silent_command("reg")
                .args([
                    "delete",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    app_name,
                    "/f",
                ])
                .output();
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app_name, exe_path, enabled);
        Ok(())
    }
}

/// Exact Windows OS build number queried via official `ntdll.dll!RtlGetVersion`
/// (unaffected by manifest compatibility shims; `>= 22000` is Windows 11, `< 22000` is Windows 10).
pub fn windows_build_number() -> u32 {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct RtlOsVersionInfoW {
            dw_os_version_info_size: u32,
            dw_major_version: u32,
            dw_minor_version: u32,
            dw_build_number: u32,
            dw_platform_id: u32,
            sz_csd_version: [u16; 128],
        }
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetVersion(lp_version_information: *mut RtlOsVersionInfoW) -> i32;
        }
        let mut info = RtlOsVersionInfoW {
            dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0u16; 128],
        };
        unsafe {
            if RtlGetVersion(&mut info) == 0 {
                return info.dw_build_number;
            }
        }
        0
    }
    #[cfg(not(target_os = "windows"))]
    {
        0
    }
}

/// Returns `true` on Windows 11 (`build >= 22000`), `false` on Windows 10 or non-Windows.
pub fn is_windows_11() -> bool {
    windows_build_number() >= 22_000
}

/// UI platform family tag (`"win11"` or `"win10"` on Windows; `"other"` elsewhere).
pub fn ui_os_family() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        if is_windows_11() {
            "win11"
        } else {
            "win10"
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        "other"
    }
}

const DPAPI_PREFIX: &str = "dpapi:";
#[cfg(target_os = "windows")]
const DPAPI_ENTROPY: &[u8] = b"iRemote-DPAPI-v1|local-secrets";

#[cfg(target_os = "windows")]
mod win_ffi {
    #[repr(C)]
    pub struct DataBlob {
        pub cb_data: u32,
        pub pb_data: *mut u8,
    }

    #[repr(C)]
    pub struct MemoryStatusEx {
        pub dw_length: u32,
        pub dw_memory_load: u32,
        pub ull_total_phys: u64,
        pub ull_avail_phys: u64,
        pub ull_total_page_file: u64,
        pub ull_avail_page_file: u64,
        pub ull_total_virtual: u64,
        pub ull_avail_virtual: u64,
        pub ull_avail_extended_virtual: u64,
    }

    #[link(name = "crypt32")]
    extern "system" {
        pub fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut std::ffi::c_void,
            p_prompt_struct: *mut std::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        pub fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut std::ffi::c_void,
            p_prompt_struct: *mut std::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn LocalFree(h_mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        pub fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
    }

    pub fn query_memory_status() -> Option<MemoryStatusEx> {
        let mut mem = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut mem) != 0 };
        if ok { Some(mem) } else { None }
    }
}

pub fn is_dpapi_protected(val: &str) -> bool {
    val.starts_with(DPAPI_PREFIX)
}

/// Encrypt a UTF-8 secret using official Windows DPAPI (`CryptProtectData`, Current User scope)
/// with app-specific `OptionalEntropy`. Returns `"dpapi:<hex>"`.
pub fn dpapi_protect_str(plaintext: &str) -> Result<String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    #[cfg(target_os = "windows")]
    {
        use win_ffi::{CryptProtectData, DataBlob, LocalFree};
        const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

        let mut in_bytes = plaintext.as_bytes().to_vec();
        let mut entropy_bytes = DPAPI_ENTROPY.to_vec();
        let data_in = DataBlob {
            cb_data: in_bytes.len() as u32,
            pb_data: in_bytes.as_mut_ptr(),
        };
        let entropy = DataBlob {
            cb_data: entropy_bytes.len() as u32,
            pb_data: entropy_bytes.as_mut_ptr(),
        };
        let mut data_out = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptProtectData(
                &data_in,
                std::ptr::null(),
                &entropy,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut data_out,
            )
        };
        for b in &mut in_bytes {
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        if ok == 0 || data_out.pb_data.is_null() {
            bail!("Windows DPAPI CryptProtectData failed");
        }
        let slice = unsafe { std::slice::from_raw_parts(data_out.pb_data, data_out.cb_data as usize) };
        let encoded = format!("{DPAPI_PREFIX}{}", hex::encode(slice));
        unsafe {
            LocalFree(data_out.pb_data as *mut std::ffi::c_void);
        }
        Ok(encoded)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(plaintext.to_string())
    }
}

/// Decrypt a `"dpapi:<hex>"` value using official Windows DPAPI (`CryptUnprotectData`).
/// For transparent backward-compatibility during upgrade, non-prefixed plaintext values are
/// returned as-is so callers can re-save them encrypted on first load.
/// Returns `None` if a DPAPI blob cannot be decrypted (e.g. copied to another PC/user or corrupted).
pub fn dpapi_unprotect_str(stored: &str) -> Option<String> {
    if stored.is_empty() {
        return Some(String::new());
    }
    let Some(hex_body) = stored.strip_prefix(DPAPI_PREFIX) else {
        return Some(stored.to_string());
    };
    #[cfg(target_os = "windows")]
    {
        use win_ffi::{CryptUnprotectData, DataBlob, LocalFree};
        const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

        let mut cipher = hex::decode(hex_body.trim()).ok()?;
        let mut entropy_bytes = DPAPI_ENTROPY.to_vec();
        let data_in = DataBlob {
            cb_data: cipher.len() as u32,
            pb_data: cipher.as_mut_ptr(),
        };
        let entropy = DataBlob {
            cb_data: entropy_bytes.len() as u32,
            pb_data: entropy_bytes.as_mut_ptr(),
        };
        let mut data_out = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };

        let ok = unsafe {
            CryptUnprotectData(
                &data_in,
                std::ptr::null_mut(),
                &entropy,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut data_out,
            )
        };
        if ok == 0 || data_out.pb_data.is_null() {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(data_out.pb_data, data_out.cb_data as usize) };
        let res = String::from_utf8(slice.to_vec()).ok();
        unsafe {
            for i in 0..(data_out.cb_data as usize) {
                std::ptr::write_volatile(data_out.pb_data.add(i), 0);
            }
            LocalFree(data_out.pb_data as *mut std::ffi::c_void);
        }
        res
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hex_body;
        None
    }
}

/// Sample real-time Host CPU% (delta via Win32 `GetSystemTimes`) and RAM% (`GlobalMemoryStatusEx`).
/// Caches the most recent sample for 400 ms so multiple clients never distort the delta window.
pub fn sample_host_metrics() -> iremote_proto::HostMetricsPayload {
    #[cfg(target_os = "windows")]
    {
        use std::sync::{Mutex, OnceLock};
        use std::time::Instant;

        #[repr(C)]
        #[derive(Copy, Clone, Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        impl FileTime {
            fn to_u64(self) -> u64 {
                ((self.high as u64) << 32) | (self.low as u64)
            }
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn GetSystemTimes(
                idle: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
        }

        struct CpuState {
            prev_idle: u64,
            prev_kernel: u64,
            prev_user: u64,
            last_at: Instant,
            last_cpu: u8,
            initialized: bool,
        }

        static STATE: OnceLock<Mutex<CpuState>> = OnceLock::new();
        let mtx = STATE.get_or_init(|| {
            Mutex::new(CpuState {
                prev_idle: 0,
                prev_kernel: 0,
                prev_user: 0,
                last_at: Instant::now(),
                last_cpu: 0,
                initialized: false,
            })
        });

        let ram_percent = win_ffi::query_memory_status()
            .map(|mem| mem.dw_memory_load.min(100) as u8)
            .unwrap_or(0);

        let mut idle = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        let ok_times = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 };
        let mut cpu_percent = 0u8;
        if ok_times {
            let now = Instant::now();
            let cur_idle = idle.to_u64();
            let cur_kernel = kernel.to_u64();
            let cur_user = user.to_u64();
            {
                let mut st = mtx.lock().unwrap_or_else(|e| e.into_inner());
                if !st.initialized {
                    st.prev_idle = cur_idle;
                    st.prev_kernel = cur_kernel;
                    st.prev_user = cur_user;
                    st.last_at = now;
                    st.initialized = true;
                    cpu_percent = 0;
                } else if now.duration_since(st.last_at).as_millis() < 400 {
                    cpu_percent = st.last_cpu;
                } else {
                    let d_idle = cur_idle.saturating_sub(st.prev_idle);
                    let d_kernel = cur_kernel.saturating_sub(st.prev_kernel);
                    let d_user = cur_user.saturating_sub(st.prev_user);
                    let total = d_kernel.saturating_add(d_user);
                    if total > 0 {
                        let busy = total.saturating_sub(d_idle);
                        cpu_percent = ((busy.saturating_mul(100).saturating_add(total / 2)) / total)
                            .min(100) as u8;
                    } else {
                        cpu_percent = st.last_cpu;
                    }
                    st.prev_idle = cur_idle;
                    st.prev_kernel = cur_kernel;
                    st.prev_user = cur_user;
                    st.last_at = now;
                    st.last_cpu = cpu_percent;
                }
            }
        }

        iremote_proto::HostMetricsPayload {
            cpu_percent,
            ram_percent,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        iremote_proto::HostMetricsPayload::default()
    }
}

#[cfg(target_os = "windows")]
fn reg_query_sz(key: &str, value_name: &str) -> Option<String> {
    let out = silent_command("reg")
        .args(["query", key, "/v", value_name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(pos) = trimmed.find("REG_SZ") {
            let val = trimmed[pos + "REG_SZ".len()..].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// Detect the CPU model name (cached once per process).
pub fn detect_cpu_name() -> Option<String> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Option<String>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            #[cfg(target_os = "windows")]
            {
                reg_query_sz(
                    r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0",
                    "ProcessorNameString",
                )
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            }
            #[cfg(not(target_os = "windows"))]
            {
                None
            }
        })
        .clone()
}

/// Detect total installed physical RAM rounded to whole gigabytes.
pub fn detect_ram_gb() -> Option<u32> {
    #[cfg(target_os = "windows")]
    {
        if let Some(mem) = win_ffi::query_memory_status() {
            if mem.ull_total_phys > 0 {
                let gb = ((mem.ull_total_phys as f64) / 1_073_741_824.0).round() as u32;
                return Some(gb.max(1));
            }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Detect clean human-readable OS product label (e.g. `Windows 11 Pro`), cached once per process.
pub fn format_clean_os_label(raw_product: &str, build: u32) -> String {
    let mut product = raw_product.trim().to_string();
    if product.is_empty() {
        return "Windows".to_string();
    }
    if build >= 22_000 && product.contains("Windows 10") {
        product = product.replacen("Windows 10", "Windows 11", 1);
    }
    product
        .split_whitespace()
        .filter(|tok| {
            let b = tok.as_bytes();
            !(b.len() == 4
                && b[0].is_ascii_digit()
                && b[1].is_ascii_digit()
                && (b[2] == b'H' || b[2] == b'h')
                && b[3].is_ascii_digit())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Detect human-readable OS version label (e.g. `Windows 11 Pro`), cached once per process.
pub fn detect_os_version_label() -> String {
    use std::sync::OnceLock;
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            #[cfg(target_os = "windows")]
            {
                let build = windows_build_number();
                let product = reg_query_sz(
                    r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                    "ProductName",
                )
                .unwrap_or_else(|| "Windows".to_string());
                format_clean_os_label(&product, build)
            }
            #[cfg(not(target_os = "windows"))]
            {
                detect_os_name()
            }
        })
        .clone()
}

/// Detect all active mesh/VPN IPv4 interfaces in real time (NetBird, Tailscale, WireGuard, ZeroTier, OpenVPN, Radmin).
pub fn detect_all_mesh_vpns() -> Vec<DetectedMeshVpn> {
    let Ok(ifaces) = local_ip_address::list_afinet_netifas() else {
        return Vec::new();
    };
    let mut found: Vec<(u8, DetectedMeshVpn)> = Vec::new();

    for (name, ip) in ifaces {
        let IpAddr::V4(v4) = ip else { continue };
        if v4.is_loopback() || v4.is_link_local() {
            continue;
        }
        let octets = v4.octets();
        let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
        let lower = name.to_ascii_lowercase();
        let ip_str = v4.to_string();

        let matched: Option<(u8, &str)> = if is_cgnat && (lower.starts_with("wt") || lower.contains("netbird")) {
            Some((1, "NetBird"))
        } else if is_cgnat && lower.contains("tailscale") {
            Some((2, "Tailscale"))
        } else if lower.contains("wireguard") || lower.starts_with("wg") {
            Some((3, "WireGuard"))
        } else if lower.contains("zerotier") {
            Some((4, "ZeroTier"))
        } else if lower.contains("radmin") || octets[0] == 26 {
            Some((5, "Radmin VPN"))
        } else if lower.contains("openvpn") || lower.contains("tap-windows") {
            Some((6, "OpenVPN"))
        } else if lower.contains("wintun") {
            Some((7, "VPN"))
        } else if is_cgnat {
            Some((8, "Mesh"))
        } else {
            None
        };

        if let Some((prio, provider)) = matched {
            if !found.iter().any(|(_, existing)| existing.ip == ip_str) {
                found.push((
                    prio,
                    DetectedMeshVpn {
                        provider: provider.to_string(),
                        ip: ip_str,
                        interface_name: name,
                    },
                ));
            }
        }
    }

    found.sort_by_key(|(prio, _)| *prio);
    found.into_iter().map(|(_, item)| item).collect()
}

/// Detect the primary local network connection type (`WIFI` or `LAN`) in real time.
pub fn detect_connection_type() -> Option<String> {
    detect_primary_lan_iface().map(|(_, kind)| kind.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip_and_windows_build_detection() {
        let secret = "P@ssw0rd!iRemote-1.2.6-Test";
        let protected = dpapi_protect_str(secret).unwrap();
        #[cfg(target_os = "windows")]
        {
            assert!(is_dpapi_protected(&protected));
            assert_ne!(protected, secret);
            assert!(windows_build_number() >= 19_000);
        }
        assert_eq!(dpapi_unprotect_str(&protected).as_deref(), Some(secret));
        assert_eq!(dpapi_unprotect_str("legacy-plain").as_deref(), Some("legacy-plain"));
        assert_eq!(dpapi_unprotect_str("dpapi:deadbeef"), None);
    }

    #[test]
    fn discrete_gpu_prioritized_over_igpu_and_virtual() {
        let gpus = [
            "Virtual Display Driver",
            "USB Mobile Monitor Virtual Display",
            "Intel(R) UHD Graphics 770",
            "NVIDIA GeForce RTX 3070 Ti",
        ];
        assert_eq!(
            pick_best_gpu(gpus).as_deref(),
            Some("NVIDIA GeForce RTX 3070 Ti")
        );

        let amd_gpus = ["Intel(R) UHD Graphics 730", "AMD Radeon RX 7800 XT"];
        assert_eq!(
            pick_best_gpu(amd_gpus).as_deref(),
            Some("AMD Radeon RX 7800 XT")
        );

        let arc_gpus = ["Intel(R) UHD Graphics 770", "Intel(R) Arc(TM) A770 Graphics"];
        assert_eq!(
            pick_best_gpu(arc_gpus).as_deref(),
            Some("Intel(R) Arc(TM) A770 Graphics")
        );

        let intel_only = filter_physical_gpus(["Intel(R) UHD Graphics", "Virtual Display Driver"]);
        assert_eq!(
            available_encoders_for_gpus(&intel_only),
            vec!["auto", "quicksync", "software"]
        );

        let nv_and_intel = filter_physical_gpus(["Intel(R) UHD Graphics 770", "NVIDIA GeForce RTX 3070 Ti"]);
        assert_eq!(
            available_encoders_for_gpus(&nv_and_intel),
            vec!["auto", "nvenc", "quicksync", "software"]
        );
        assert_eq!(
            pick_gpu_for_encoder(&nv_and_intel, "quicksync").as_deref(),
            Some("Intel(R) UHD Graphics 770")
        );
        assert_eq!(
            pick_gpu_for_encoder(&nv_and_intel, "nvenc").as_deref(),
            Some("NVIDIA GeForce RTX 3070 Ti")
        );
        assert_eq!(
            preferred_encoder_for_gpu("NVIDIA GeForce RTX 3070 Ti"),
            Some("nvenc")
        );
        assert_eq!(
            preferred_encoder_for_gpu("Intel(R) UHD Graphics 770"),
            Some("quicksync")
        );
        assert_eq!(
            preferred_encoder_for_gpu("AMD Radeon RX 7800 XT"),
            Some("amdvce")
        );
        assert_eq!(
            resolve_selected_gpu(&nv_and_intel, "intel(r) uhd graphics 770").as_deref(),
            Some("Intel(R) UHD Graphics 770")
        );
        assert_eq!(resolve_selected_gpu(&nv_and_intel, "auto"), None);
        assert_eq!(resolve_selected_gpu(&nv_and_intel, "Missing GPU"), None);
    }

    #[test]
    fn os_label_excludes_feature_version_codes() {
        assert_eq!(
            format_clean_os_label("Windows 10 Pro", 26300),
            "Windows 11 Pro"
        );
        assert_eq!(
            format_clean_os_label("Windows 10 Pro 21H2", 19044),
            "Windows 10 Pro"
        );
        assert_eq!(
            format_clean_os_label("Windows 11 Enterprise 26H2", 26300),
            "Windows 11 Enterprise"
        );
    }
}
