use crate::sunshine::{self, SunshineAdminClient};
use crate::sysinfo::{app_data_dir, silent_command};
use anyhow::Result;
use iremote_proto::VirtualDisplayConfig;
use std::path::PathBuf;

#[cfg(target_os = "windows")]
pub const DEFAULT_VDD_XML_PATH: &str = r"C:\Program Files\iShine\vdd\vdd_settings.xml";
#[cfg(not(target_os = "windows"))]
pub const DEFAULT_VDD_XML_PATH: &str = "/var/lib/iremote/vdd_settings.xml";

/// Locate `vdd_settings.xml` inside the bundled iShine `vdd\` directory.
pub fn resolve_vdd_xml_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let local_vdd = dir.join("vdd");
                if local_vdd.exists() {
                    return local_vdd.join("vdd_settings.xml");
                }
            }
        }
        let bundled = PathBuf::from(r"C:\Program Files\iShine\vdd");
        if bundled.exists() {
            return bundled.join("vdd_settings.xml");
        }
    }
    PathBuf::from(DEFAULT_VDD_XML_PATH)
}

/// Execute bundled `engine\vdd-ctl.exe <cmd>` silently with zero console popup.
pub fn run_vdd_ctl(cmd: &str) {
    #[cfg(target_os = "windows")]
    {
        let bin = sunshine::find_engine_dir().join("vdd-ctl.exe");
        if bin.exists() {
            let _ = silent_command(bin.to_string_lossy().as_ref())
                .arg(cmd)
                .output();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cmd;
    }
}

/// Check if the on-demand LocalSystem PnP helper service `iShineVddSync` is registered.
pub fn is_vdd_sync_service_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        matches!(
            silent_command("sc").args(["query", "iShineVddSync"]).output(),
            Ok(o) if o.status.success()
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Return the number of active CCD display paths in the current interactive session.
/// Returns `0` when all physical monitors are powered off/disconnected and no virtual display is active.
pub fn active_display_path_count() -> u32 {
    #[cfg(target_os = "windows")]
    {
        const QDC_ONLY_ACTIVE_PATHS: u32 = 0x0000_0002;
        #[link(name = "user32")]
        extern "system" {
            fn GetDisplayConfigBufferSizes(
                flags: u32,
                num_path_array_elements: *mut u32,
                num_mode_info_array_elements: *mut u32,
            ) -> i32;
        }
        let mut num_paths: u32 = 0;
        let mut num_modes: u32 = 0;
        let rc = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
        };
        if rc == 0 {
            num_paths
        } else {
            0
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        1
    }
}

/// Parse `adapter_name = ...` from raw `sunshine.conf` text.
/// Returns `None` when omitted/empty (Auto GPU selection).
pub fn parse_sunshine_adapter_name(conf_raw: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for raw_line in conf_raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim().eq_ignore_ascii_case("adapter_name") {
                let val = v.trim();
                found = if val.is_empty() {
                    None
                } else {
                    Some(val.to_string())
                };
            }
        }
    }
    found
}

/// Read the active Sunshine target GPU (`adapter_name`) from `engine/config/sunshine.conf`.
pub fn configured_target_adapter_name() -> Option<String> {
    let conf_path = sunshine::find_engine_dir()
        .join("config")
        .join("sunshine.conf");
    let raw = std::fs::read_to_string(conf_path).ok()?;
    parse_sunshine_adapter_name(&raw)
}

/// Return the number of DXGI desktop-attached outputs (`AttachedToDesktop == true` with non-zero rect).
/// When `target_adapter` is `Some(name)` and that adapter exists in DXGI, counts ONLY outputs attached
/// to that exact GPU so dual-GPU hosts (e.g. physical monitor OFF on dGPU while secondary display stays
/// ON on iGPU) still detect zero capture outputs on Sunshine's pinned GPU and pre-warm `MttVDD`.
pub fn dxgi_attached_output_count_for_adapter(target_adapter: Option<&str>) -> u32 {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
            return 0;
        };
        let want = target_adapter.map(str::trim).filter(|s| !s.is_empty());
        let mut total_count = 0u32;
        let mut matched_count = 0u32;
        let mut matched_adapter_found = false;
        let mut adapter_idx = 0u32;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
            adapter_idx += 1;
            let adapter_matches = want.is_some_and(|w| {
                unsafe { adapter.GetDesc1() }.ok().is_some_and(|d| {
                    let nul = d
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(d.Description.len());
                    let name = String::from_utf16_lossy(&d.Description[..nul]);
                    name.trim().eq_ignore_ascii_case(w)
                })
            });
            if adapter_matches {
                matched_adapter_found = true;
            }
            let mut out_idx = 0u32;
            while let Ok(output) = unsafe { adapter.EnumOutputs(out_idx) } {
                out_idx += 1;
                if let Ok(desc) = unsafe { output.GetDesc() } {
                    let w = desc.DesktopCoordinates.right - desc.DesktopCoordinates.left;
                    let h = desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top;
                    if desc.AttachedToDesktop.as_bool() && w > 0 && h > 0 {
                        total_count += 1;
                        if adapter_matches {
                            matched_count += 1;
                        }
                    }
                }
            }
        }
        if want.is_some() && matched_adapter_found {
            matched_count
        } else {
            total_count
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_adapter;
        1
    }
}

/// Return the number of DXGI desktop-attached outputs (`AttachedToDesktop == true` with non-zero rect)
/// across all adapters.
pub fn dxgi_attached_output_count() -> u32 {
    dxgi_attached_output_count_for_adapter(None)
}

/// True when the host currently has at least one active CCD path AND at least one live DXGI desktop
/// output on Sunshine's configured target GPU (or any GPU when `adapter_name` is Auto).
pub fn has_usable_capture_display() -> bool {
    let target = configured_target_adapter_name();
    active_display_path_count() > 0 && dxgi_attached_output_count_for_adapter(target.as_deref()) > 0
}

/// Pure state classifier distinguishing a live stream from stale crash/reboot leftovers.
pub(crate) fn is_live_stream_state(
    engine_running: bool,
    sunshine_idle: Option<bool>,
    has_snap: bool,
    has_flag: bool,
) -> bool {
    if !engine_running {
        return false;
    }
    match sunshine_idle {
        Some(false) => true,
        Some(true) => false,
        None => has_snap || has_flag,
    }
}

/// True when a streaming session is currently active (`ishine-host.exe` alive AND Sunshine reports
/// a non-zero `<currentgame>`, or `stream_active.flag` exists while `/serverinfo` is momentarily busy).
/// Stale flags left over after a crash/reboot when `ishine-host.exe` is NOT running always return `false`.
pub fn is_stream_active_blocking() -> bool {
    #[cfg(target_os = "windows")]
    {
        let engine_running = sunshine::is_sunshine_running();
        if !engine_running {
            return false;
        }
        let cfg_dir = sunshine::find_engine_dir().join("config");
        let has_flag = cfg_dir.join("stream_active.flag").exists();
        let has_snap = cfg_dir.join("display_snapshot.bin").exists();
        is_live_stream_state(
            engine_running,
            is_sunshine_session_idle_blocking(),
            has_snap,
            has_flag,
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Wait up to `timeout_ms` for any running `vdd-ctl.exe` (`cmd_down` / `cmd_up` / `pnp-sync`)
/// to release `Global\iShine_VddCtl_Mutex`. Returns immediately (<1 ms) when idle.
pub(crate) fn wait_for_vdd_ctl_idle_blocking(timeout_ms: u32) {
    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_OBJECT_0: u32 = 0x0000_0000;
        const WAIT_ABANDONED: u32 = 0x0000_0080;

        #[link(name = "kernel32")]
        extern "system" {
            fn OpenMutexW(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                lp_name: *const u16,
            ) -> *mut c_void;
            fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
            fn ReleaseMutex(h_mutex: *mut c_void) -> i32;
            fn CloseHandle(h_object: *mut c_void) -> i32;
        }

        let name: Vec<u16> = std::ffi::OsStr::new(r"Global\iShine_VddCtl_Mutex")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let h = OpenMutexW(SYNCHRONIZE, 0, name.as_ptr());
            if h.is_null() {
                return;
            }
            let rc = WaitForSingleObject(h, timeout_ms);
            if rc == WAIT_OBJECT_0 || rc == WAIT_ABANDONED {
                let _ = ReleaseMutex(h);
            }
            let _ = CloseHandle(h);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = timeout_ms;
    }
}

/// Pure classifier deciding whether safety-net fallback `restore-display` is still needed
/// after `close_app()` returned an error/timeout.
pub(crate) fn should_run_fallback_restore(
    sunshine_idle: Option<bool>,
    has_snap: bool,
    has_flag: bool,
    has_usable_display: bool,
) -> bool {
    !(sunshine_idle == Some(true) && !has_snap && !has_flag && has_usable_display)
}

/// After waiting for any in-flight `vdd-ctl down` to release `Global\iShine_VddCtl_Mutex`,
/// verify whether Sunshine/VDD already finished restoring displays cleanly before running
/// the fallback `cleanup_idle_vdd_blocking()` + `vdd-ctl restore-display`.
/// Returns `true` if fallback cleanup/restore executed, or `false` if already clean.
pub(crate) fn fallback_restore_after_close_app_error_blocking() -> bool {
    #[cfg(target_os = "windows")]
    {
        let cfg_dir = sunshine::find_engine_dir().join("config");
        let has_snap = cfg_dir.join("display_snapshot.bin").exists();
        let has_flag = cfg_dir.join("stream_active.flag").exists();
        let idle = if sunshine::is_sunshine_running() {
            is_sunshine_session_idle_blocking()
        } else {
            None
        };
        let usable = has_usable_capture_display();
        if !should_run_fallback_restore(idle, has_snap, has_flag, usable) {
            return false;
        }
        cleanup_idle_vdd_blocking();
        run_vdd_ctl("restore-display");
        true
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Check local Sunshine `/serverinfo` synchronously (<5ms on localhost) to tell whether Sunshine
/// already ended the previous stream (`<currentgame>0</currentgame>`).
#[cfg(target_os = "windows")]
fn is_sunshine_session_idle_blocking() -> Option<bool> {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;

    let addr: SocketAddr = "127.0.0.1:47989".parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(450)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(600)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(450)));
    stream
        .write_all(b"GET /serverinfo HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut buf = Vec::with_capacity(4096);
    let _ = stream.read_to_end(&mut buf);
    let body = String::from_utf8_lossy(&buf);
    if body.contains("<currentgame>0</currentgame>") {
        Some(true)
    } else if body.contains("<currentgame>") {
        Some(false)
    } else {
        None
    }
}

/// Wait for an in-flight or just-scheduled `vdd-ctl.exe down` (`Undo Cmd`) from a recently
/// disconnected stream to finish tearing down BEFORE inspecting displays or pre-warming `MttVDD`.
/// Eliminates the disconnect -> immediate reconnect race where `cmd_down` removes `MttVDD`
/// milliseconds after the new session checks display readiness.
#[cfg(target_os = "windows")]
fn wait_for_pending_disconnect_teardown_blocking() {
    wait_for_vdd_ctl_idle_blocking(3500);
    let active_flag = sunshine::find_engine_dir()
        .join("config")
        .join("stream_active.flag");
    if !active_flag.exists() {
        return;
    }
    // If Sunshine already reports currentgame=0 while stream_active.flag still exists,
    // Sunshine's async Undo Cmd (`vdd-ctl down`) is about to run or just starting (~150-300ms).
    if is_sunshine_session_idle_blocking() != Some(true) {
        return;
    }
    tracing::info!(
        "waiting for pending previous-stream vdd-ctl down teardown before display readiness check"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2400);
    while std::time::Instant::now() < deadline {
        wait_for_vdd_ctl_idle_blocking(2400);
        if !active_flag.exists() {
            // Ensure cmd_down has released the mutex after completing PnP removal.
            wait_for_vdd_ctl_idle_blocking(2500);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    wait_for_vdd_ctl_idle_blocking(1500);
}

#[cfg(target_os = "windows")]
fn activate_extend_topology_session1() {
    const SDC_TOPOLOGY_EXTEND: u32 = 0x0000_0004;
    const SDC_APPLY: u32 = 0x0000_0080;
    #[link(name = "user32")]
    extern "system" {
        fn SetDisplayConfig(
            num_path_array_elements: u32,
            path_array: *const std::ffi::c_void,
            num_mode_info_array_elements: u32,
            mode_info_array: *const std::ffi::c_void,
            flags: u32,
        ) -> i32;
    }
    let _ = unsafe {
        SetDisplayConfig(
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            SDC_APPLY | SDC_TOPOLOGY_EXTEND,
        )
    };
}

/// Check whether virtual display is enabled in `engine/config/vdd_policy.json` (falling back to saved config).
pub fn is_vdd_enabled_in_policy() -> bool {
    let policy_path = sunshine::find_engine_dir()
        .join("config")
        .join("vdd_policy.json");
    if let Ok(raw) = std::fs::read_to_string(&policy_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(enabled) = val.get("enabled").and_then(|v| v.as_bool()) {
                return enabled;
            }
        }
    }
    load_saved_vdd_config().enabled
}

/// Pre-warm `Root\MttVDD` BEFORE Sunshine handles HTTPS `/launch` on a headless host
/// (all physical monitors powered off/unplugged, or zero usable DXGI capture outputs).
/// Also serializes cleanly behind any in-flight `vdd-ctl.exe down` teardown from a just-ended
/// stream so disconnect -> immediate reconnect never races Sunshine's pre-prep encoder probe.
///
/// Must be called from `spawn_blocking` under a serialized lock. Returns `true` if a headless
/// pre-warm attached `MttVDD` and brought up a usable DXGI capture display.
pub fn prewarm_vdd_if_headless_blocking() -> bool {
    #[cfg(target_os = "windows")]
    {
        wait_for_pending_disconnect_teardown_blocking();

        let target_adapter = configured_target_adapter_name();
        let ccd_before = active_display_path_count();
        let dxgi_before = dxgi_attached_output_count_for_adapter(target_adapter.as_deref());
        if ccd_before > 0 && dxgi_before > 0 {
            return false;
        }
        if !is_vdd_enabled_in_policy() || !is_vdd_installed() {
            return false;
        }
        tracing::info!(
            "headless/no-DXGI host detected (ccd_paths={ccd_before}, dxgi_outputs={dxgi_before}, target_gpu={target_adapter:?}) with VDD enabled -> pre-warming MttVDD before Sunshine launch"
        );
        let cfg_dir = sunshine::find_engine_dir().join("config");
        let _ = std::fs::create_dir_all(&cfg_dir);
        let req_path = cfg_dir.join("vdd_prewarm.req");
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = std::fs::write(&req_path, ts.to_string());

        if is_vdd_sync_service_installed() {
            let _ = trigger_vdd_sync_service();
        } else {
            run_vdd_ctl("pre-warm");
        }
        let _ = std::fs::remove_file(&req_path);

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(4500);
        let mut polls = 0u32;
        while std::time::Instant::now() < deadline {
            let ccd = active_display_path_count();
            let dxgi = dxgi_attached_output_count_for_adapter(target_adapter.as_deref());
            if ccd > 0 && dxgi > 0 {
                // Give DXGI / Sunshine's display listener a brief moment to register the new output.
                std::thread::sleep(std::time::Duration::from_millis(250));
                tracing::info!(
                    "headless VDD pre-warm ready (ccd_paths={ccd}, dxgi_outputs={dxgi}, target_gpu={target_adapter:?})"
                );
                return true;
            }
            polls += 1;
            if polls == 4 || polls == 12 {
                // If WDDM left the newly attached MttVDD target inactive, nudge EXTEND from Session 1.
                activate_extend_topology_session1();
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        tracing::warn!(
            "headless VDD pre-warm timed out waiting for usable DXGI output (ccd_paths={}, dxgi_outputs={}, target_gpu={target_adapter:?})",
            active_display_path_count(),
            dxgi_attached_output_count_for_adapter(target_adapter.as_deref()),
        );
        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Safely remove any idle/pre-warmed/orphaned `Root\MttVDD` devnode when no live stream is active.
/// Works even when `iShine.exe` runs non-elevated by delegating PnP removal to `iShineVddSync`.
/// When `ishine-host.exe` is NOT running (post-reboot/crash), stale `display_snapshot.bin` /
/// `stream_active.flag` on disk do NOT block PnP detachment.
pub fn cleanup_idle_vdd_blocking() {
    #[cfg(target_os = "windows")]
    {
        let cfg_dir = sunshine::find_engine_dir().join("config");
        let _ = std::fs::remove_file(cfg_dir.join("vdd_prewarm.req"));
        let engine_running = sunshine::is_sunshine_running();
        let has_snap = cfg_dir.join("display_snapshot.bin").exists();
        let has_flag = cfg_dir.join("stream_active.flag").exists();
        let idle = if engine_running {
            is_sunshine_session_idle_blocking()
        } else {
            None
        };
        if is_live_stream_state(engine_running, idle, has_snap, has_flag) {
            return;
        }
        if !engine_running && has_flag {
            let _ = std::fs::remove_file(cfg_dir.join("stream_active.flag"));
        }
        if is_vdd_sync_service_installed() {
            let _ = trigger_vdd_sync_service();
        } else {
            run_vdd_ctl("down");
        }
    }
}

/// Trigger the on-demand `iShineVddSync` LocalSystem service (zero UAC popup) and wait until it
/// completes PnP sync and returns to STOPPED (max 8s).
pub fn trigger_vdd_sync_service() -> bool {
    #[cfg(target_os = "windows")]
    {
        if !is_vdd_sync_service_installed() {
            return false;
        }
        let _ = silent_command("sc").args(["start", "iShineVddSync"]).output();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(120));
            if let Ok(o) = silent_command("sc").args(["query", "iShineVddSync"]).output() {
                let txt = String::from_utf8_lossy(&o.stdout);
                if txt.contains("STOPPED") {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn vdd_state_file() -> PathBuf {
    app_data_dir().join("virtual_display.json")
}

pub fn load_saved_vdd_config() -> VirtualDisplayConfig {
    let path = vdd_state_file();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<VirtualDisplayConfig>(&s).ok())
        .map(|mut cfg| {
            if cfg.hdr_enabled || (cfg.bit_depth != 8 && cfg.bit_depth != 10) {
                cfg.bit_depth = 10;
            }
            cfg
        })
        .filter(|cfg| cfg.validate().is_ok())
        .unwrap_or_default()
}

pub fn save_vdd_config_local(cfg: &VirtualDisplayConfig) -> Result<()> {
    cfg.validate()?;
    let path = vdd_state_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(cfg)?)?;
    Ok(())
}

/// Detect whether bundled SignPath-signed Virtual Display Driver files exist in iShine.
pub fn is_vdd_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        let resolved = resolve_vdd_xml_path();
        resolved
            .parent()
            .is_some_and(|p| p.join("MttVDD.inf").exists())
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

/// Generate a valid `vdd_settings.xml` for VirtualDrivers/Virtual-Display-Driver
/// containing the selected resolution/refresh/bit-depth plus safe 1080p60 fallback.
pub fn render_vdd_settings_xml(cfg: &VirtualDisplayConfig) -> Result<String> {
    render_vdd_settings_xml_for_gpu(cfg, None)
}

/// Generate `vdd_settings.xml` optionally pinning `<gpu><friendlyname>` to a specific physical adapter
/// so MttVDD renders on the exact GPU that Sunshine probed encoders on (eliminating cross-GPU QSV/NVENC mismatch
/// on hybrid-GPU desktops and Optimus laptops).
pub fn render_vdd_settings_xml_for_gpu(
    cfg: &VirtualDisplayConfig,
    gpu_friendlyname: Option<&str>,
) -> Result<String> {
    cfg.validate()?;
    // Keep 10-bit max (HDR10 or 10-bit SDR via <SDR10bit>true</SDR10bit>); 12-bit (<HDRPlus>false</HDRPlus>) stays disabled.
    let sdr10_flag = if cfg.bit_depth == 10 && !cfg.hdr_enabled {
        "true"
    } else {
        "false"
    };
    let count = if cfg.enabled { 1 } else { 0 };
    let raw_gpu_name = gpu_friendlyname
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    let mut gpu_name = String::with_capacity(raw_gpu_name.len());
    for ch in raw_gpu_name.chars() {
        match ch {
            '&' => gpu_name.push_str("&amp;"),
            '<' => gpu_name.push_str("&lt;"),
            '>' => gpu_name.push_str("&gt;"),
            '"' => gpu_name.push_str("&quot;"),
            '\'' => gpu_name.push_str("&apos;"),
            _ => gpu_name.push(ch),
        }
    }

    let fallback_hz_xml = if cfg.refresh_rate != 60 {
        "\n        <g_refresh_rate>60</g_refresh_rate>"
    } else {
        ""
    };
    let fallback_res_xml = if !(cfg.width == 1920 && cfg.height == 1080 && cfg.refresh_rate == 60) {
        r#"
        <resolution>
            <width>1920</width>
            <height>1080</height>
            <refresh_rate>60</refresh_rate>
        </resolution>"#
    } else {
        ""
    };

    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<vdd_settings>
    <monitors>
        <count>{count}</count>
    </monitors>
    <gpu>
        <friendlyname>{gpu_name}</friendlyname>
    </gpu>
    <global>
        <g_refresh_rate>{hz}</g_refresh_rate>{fallback_hz_xml}
    </global>
    <resolutions>
        <resolution>
            <width>{w}</width>
            <height>{h}</height>
            <refresh_rate>{hz}</refresh_rate>
        </resolution>{fallback_res_xml}
    </resolutions>
    <options>
        <HDRPlus>false</HDRPlus>
        <SDR10bit>{sdr10_flag}</SDR10bit>
        <CustomEdid>false</CustomEdid>
        <PreventSpoof>false</PreventSpoof>
        <HardwareCursor>true</HardwareCursor>
        <logging>false</logging>
    </options>
</vdd_settings>
"#,
        count = count,
        gpu_name = gpu_name,
        w = cfg.width,
        h = cfg.height,
        hz = cfg.refresh_rate,
        fallback_hz_xml = fallback_hz_xml,
        fallback_res_xml = fallback_res_xml,
        sdr10_flag = sdr10_flag
    );
    Ok(xml)
}

/// Resolve the GPU adapter `<friendlyname>` for MttVDD so it matches Sunshine's active encoder GPU.
/// On dual-GPU systems when encoder is `auto`/`software`, ALWAYS prioritize the discrete GPU over iGPU.
pub fn resolve_vdd_gpu_friendlyname(encoder: &str, all_gpus: &[String]) -> Option<String> {
    resolve_vdd_gpu_friendlyname_with_override("", encoder, all_gpus)
}

/// Resolve the GPU adapter `<friendlyname>` for MttVDD, honoring an explicit manual `gpu_adapter`
/// selection before encoder vendor matching or automatic discrete GPU prioritization.
pub fn resolve_vdd_gpu_friendlyname_with_override(
    gpu_adapter: &str,
    encoder: &str,
    all_gpus: &[String],
) -> Option<String> {
    if let Some(manual) = crate::sysinfo::resolve_selected_gpu(all_gpus, gpu_adapter) {
        return Some(manual);
    }
    let enc = encoder.trim();
    if !enc.is_empty() && enc != "auto" && enc != "software" {
        if let Some(g) = crate::sysinfo::pick_gpu_for_encoder(all_gpus, enc) {
            return Some(g);
        }
    }
    if let Some(dgpu) = crate::sysinfo::pick_preferred_discrete_gpu(all_gpus) {
        return Some(dgpu);
    }
    crate::sysinfo::detect_active_display_gpu().or_else(|| all_gpus.first().cloned())
}

pub async fn apply_virtual_display_config_with_gpu(
    cfg: &VirtualDisplayConfig,
    sunshine_api: Option<&SunshineAdminClient>,
    gpu_friendlyname: Option<&str>,
    pinned_gpu: Option<&str>,
) -> Result<()> {
    let mut normalized = cfg.clone();
    normalized.auto_activate_on_connect = normalized.enabled;
    if normalized.hdr_enabled || (normalized.bit_depth != 8 && normalized.bit_depth != 10) {
        normalized.bit_depth = 10;
    }
    normalized.validate()?;

    save_vdd_config_local(&normalized)?;

    let xml_path = resolve_vdd_xml_path();
    let inf_path = xml_path
        .parent()
        .map(|p| p.join("MttVDD.inf"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\iShine\vdd\MttVDD.inf"));
    // When caller omits a concrete GPU (e.g. headless save), prefer an installed discrete GPU
    // first so dual-GPU hosts never stay stuck on a stale iGPU in `vdd_settings.xml` or `sunshine.conf`.
    let fallback_gpu: Option<String> = if gpu_friendlyname
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .is_none()
    {
        let all_gpus = crate::sysinfo::detect_all_physical_gpus();
        crate::sysinfo::pick_preferred_discrete_gpu(&all_gpus).or_else(|| {
            std::fs::read_to_string(&xml_path).ok().and_then(|cur| {
                let open = "<friendlyname>";
                let close = "</friendlyname>";
                let start = cur.find(open)? + open.len();
                let end = cur[start..].find(close)?;
                let val = cur[start..start + end]
                    .trim()
                    .replace("&amp;", "&")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&apos;", "'");
                if val.is_empty() || val.eq_ignore_ascii_case("default") {
                    None
                } else {
                    Some(val)
                }
            })
        })
    } else {
        None
    };
    let effective_gpu = gpu_friendlyname
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .or(fallback_gpu.as_deref());

    if let Some(parent) = xml_path.parent() {
        if parent.exists() {
            // Always write <count>1</count> inside vdd_settings.xml so whenever vdd-ctl attaches Root\MttVDD
            // on connect, it exposes 1 virtual monitor with the exact selected resolution/Hz/bit-depth.
            let mut xml_cfg = normalized.clone();
            xml_cfg.enabled = true;
            let xml = render_vdd_settings_xml_for_gpu(&xml_cfg, effective_gpu)?;
            if let Err(err) = std::fs::write(&xml_path, xml) {
                tracing::warn!("failed writing {}: {err}", xml_path.display());
            }
        }
    }

    // Write transactional vdd_policy.json consumed by `engine\vdd-ctl.exe up/down`.
    let policy_path = sunshine::find_engine_dir()
        .join("config")
        .join("vdd_policy.json");
    if let Some(parent) = policy_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let effective_pinned_gpu = match pinned_gpu {
        Some(p) => p.trim().to_string(),
        None => std::fs::read_to_string(&policy_path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("pinned_gpu").and_then(|x| x.as_str()).map(str::to_string))
            .unwrap_or_default(),
    };
    let policy_json = serde_json::json!({
        "enabled": normalized.enabled,
        "always_use_virtual_display": normalized.always_use_virtual_display,
        "blank_physical_displays": normalized.blank_physical_displays,
        "auto_gather_windows": normalized.auto_gather_windows,
        "width": normalized.width,
        "height": normalized.height,
        "refresh_rate": normalized.refresh_rate,
        "bit_depth": normalized.bit_depth,
        "hdr_enabled": normalized.hdr_enabled,
        "vdd_inf_path": inf_path.to_string_lossy(),
        "pinned_gpu": effective_pinned_gpu,
    });
    if let Err(err) = std::fs::write(
        &policy_path,
        serde_json::to_string_pretty(&policy_json).unwrap_or_default(),
    ) {
        tracing::warn!("failed writing {}: {err}", policy_path.display());
    }

    // VDD is strictly transactional on stream connect/disconnect (`vdd-ctl up` / `vdd-ctl down`):
    // while no live stream is active (ignoring stale crash/reboot files when engine is stopped),
    // ensure no stale `Root\MttVDD` devnode remains attached.
    let stream_live = tokio::task::spawn_blocking(is_stream_active_blocking)
        .await
        .unwrap_or(false);
    if !stream_live {
        let _ = tokio::task::spawn_blocking(cleanup_idle_vdd_blocking).await;
    }

    // Sync directly into sunshine.conf if writable while preserving discrete-GPU NVENC tuning.
    let current_sun = sunshine::read_sunshine_host_settings();
    if let Err(err) = sunshine::save_sunshine_host_settings(&current_sun, &normalized, effective_gpu) {
        tracing::warn!("failed syncing sunshine.conf during VDD apply: {err:#}");
    }

    // Also push HDR option via local Sunshine Web Admin API if credentials exist.
    if let Some(client) = sunshine_api {
        if client.is_configured() && client.check_reachable().await {
            if let Ok(mut current) = client.get_config().await {
                if let Some(obj) = current.as_object_mut() {
                    obj.insert("dd_configuration_option".into(), "disabled".into());
                    obj.insert(
                        "dd_hdr_option".into(),
                        if normalized.enabled && normalized.hdr_enabled {
                            "auto"
                        } else {
                            "disabled"
                        }
                        .into(),
                    );
                }
                let _ = client.save_config(&current).await;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_4k_240hz_10bit_vdd_xml() {
        let cfg = VirtualDisplayConfig {
            enabled: true,
            auto_activate_on_connect: true,
            always_use_virtual_display: false,
            width: 3840,
            height: 2160,
            refresh_rate: 240,
            bit_depth: 10,
            hdr_enabled: true,
            blank_physical_displays: true,
            auto_gather_windows: false,
        };
        let xml = render_vdd_settings_xml(&cfg).unwrap();
        assert!(xml.contains("<width>3840</width>"));
        assert!(xml.contains("<height>2160</height>"));
        assert!(xml.contains("<refresh_rate>240</refresh_rate>"));
        assert!(xml.contains("<HDRPlus>false</HDRPlus>"));
        assert!(xml.contains("<SDR10bit>false</SDR10bit>"));
        assert!(xml.contains("<g_refresh_rate>60</g_refresh_rate>"));
        assert!(xml.contains("<friendlyname>default</friendlyname>"));

        let xml_gpu = render_vdd_settings_xml_for_gpu(&cfg, Some("Intel(R) UHD Graphics 770")).unwrap();
        assert!(xml_gpu.contains("<friendlyname>Intel(R) UHD Graphics 770</friendlyname>"));

        // 10-bit SDR (hdr_enabled = false) enables SDR10bit without conflicting HDRPlus.
        let mut sdr10 = cfg.clone();
        sdr10.hdr_enabled = false;
        let xml_sdr10 = render_vdd_settings_xml(&sdr10).unwrap();
        assert!(xml_sdr10.contains("<HDRPlus>false</HDRPlus>"));
        assert!(xml_sdr10.contains("<SDR10bit>true</SDR10bit>"));

        // Default 1080p60 emits deduplicated refresh rate & resolution entries.
        let def = VirtualDisplayConfig {
            width: 1920,
            height: 1080,
            refresh_rate: 60,
            bit_depth: 8,
            hdr_enabled: false,
            ..cfg
        };
        let xml_def = render_vdd_settings_xml(&def).unwrap();
        assert_eq!(xml_def.matches("<g_refresh_rate>60</g_refresh_rate>").count(), 1);
        assert_eq!(xml_def.matches("<resolution>").count(), 1);
        assert!(xml_def.contains("<HDRPlus>false</HDRPlus>"));
        assert!(xml_def.contains("<SDR10bit>false</SDR10bit>"));
    }

    #[test]
    fn resolves_discrete_gpu_over_igpu_on_dual_gpu() {
        let gpus = vec![
            "Intel(R) UHD Graphics 770".to_string(),
            "NVIDIA GeForce RTX 3070 Ti".to_string(),
        ];
        assert_eq!(
            resolve_vdd_gpu_friendlyname("auto", &gpus).as_deref(),
            Some("NVIDIA GeForce RTX 3070 Ti")
        );
        assert_eq!(
            resolve_vdd_gpu_friendlyname("software", &gpus).as_deref(),
            Some("NVIDIA GeForce RTX 3070 Ti")
        );
        assert_eq!(
            resolve_vdd_gpu_friendlyname("quicksync", &gpus).as_deref(),
            Some("Intel(R) UHD Graphics 770")
        );
        assert_eq!(
            resolve_vdd_gpu_friendlyname_with_override("Intel(R) UHD Graphics 770", "auto", &gpus)
                .as_deref(),
            Some("Intel(R) UHD Graphics 770")
        );
        assert_eq!(
            resolve_vdd_gpu_friendlyname_with_override("Missing GPU", "auto", &gpus).as_deref(),
            Some("NVIDIA GeForce RTX 3070 Ti")
        );
    }

    #[test]
    fn parses_sunshine_adapter_name_cleanly() {
        let conf = "# comment\nencoder = nvenc\nadapter_name = NVIDIA GeForce RTX 3070 Ti\n";
        assert_eq!(
            parse_sunshine_adapter_name(conf).as_deref(),
            Some("NVIDIA GeForce RTX 3070 Ti")
        );
        let auto_conf = "encoder = auto\n# adapter_name = Ignored\n";
        assert_eq!(parse_sunshine_adapter_name(auto_conf), None);
        let cleared_conf = "adapter_name = NVIDIA GeForce RTX 3070 Ti\nadapter_name = \n";
        assert_eq!(parse_sunshine_adapter_name(cleared_conf), None);
    }

    #[test]
    fn dxgi_and_mutex_probes_execute_safely() {
        let _ccd = active_display_path_count();
        let _dxgi = dxgi_attached_output_count();
        let _dxgi_missing = dxgi_attached_output_count_for_adapter(Some("NonExistent GPU 9999"));
        let _usable = has_usable_capture_display();
        #[cfg(target_os = "windows")]
        wait_for_vdd_ctl_idle_blocking(0);
    }

    #[test]
    fn live_stream_state_ignores_stale_files_when_engine_stopped() {
        // Post-reboot/crash: engine stopped -> stale snapshot/flag are NOT a live stream.
        assert!(!is_live_stream_state(false, None, true, true));
        assert!(!is_live_stream_state(false, Some(false), true, true));
        // Engine alive and Sunshine reports active game -> live stream.
        assert!(is_live_stream_state(true, Some(false), false, false));
        // Engine alive and Sunshine explicitly reports currentgame=0 -> idle even if stale file exists.
        assert!(!is_live_stream_state(true, Some(true), true, true));
        // Engine alive and /serverinfo momentarily unreachable -> respect active flag/snapshot.
        assert!(is_live_stream_state(true, None, true, false));
        assert!(is_live_stream_state(true, None, false, true));
        assert!(!is_live_stream_state(true, None, false, false));
    }

    #[test]
    fn fallback_restore_skips_when_vdd_down_already_completed() {
        // Sunshine idle, snapshot & flag gone, usable display present -> skip redundant restore-display.
        assert!(!should_run_fallback_restore(Some(true), false, false, true));
        // Still needs fallback if snapshot/flag remain, display missing, or Sunshine still busy/unreachable.
        assert!(should_run_fallback_restore(Some(true), true, false, true));
        assert!(should_run_fallback_restore(Some(true), false, true, true));
        assert!(should_run_fallback_restore(Some(true), false, false, false));
        assert!(should_run_fallback_restore(Some(false), false, false, true));
        assert!(should_run_fallback_restore(None, false, false, true));
    }
}
