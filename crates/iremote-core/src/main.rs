#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod sunshine_http;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Write};
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use sunshine_http::SunshineHttpClient;

/// Resolve `C:\Program Files\iRemote\logs` (or `%APPDATA%\iRemote\logs` fallback).
fn resolve_core_logs_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(engine_dir) = exe.parent() {
                let root = if engine_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("engine"))
                {
                    engine_dir.parent().unwrap_or(engine_dir)
                } else {
                    engine_dir
                };
                let candidate = root.join("logs");
                if fs::create_dir_all(&candidate).is_ok() {
                    let probe = candidate.join(".probe_core");
                    if OpenOptions::new().create(true).write(true).truncate(true).open(&probe).is_ok() {
                        let _ = fs::remove_file(&probe);
                        return candidate;
                    }
                }
            }
        }
        let installed = PathBuf::from(r"C:\Program Files\iRemote\logs");
        if fs::create_dir_all(&installed).is_ok() {
            let probe = installed.join(".probe_core");
            if OpenOptions::new().create(true).write(true).truncate(true).open(&probe).is_ok() {
                let _ = fs::remove_file(&probe);
                return installed;
            }
        }
    }
    let fallback = std::env::var("APPDATA")
        .map(|a| PathBuf::from(a).join("iRemote").join("logs"))
        .unwrap_or_else(|_| PathBuf::from("logs"));
    let _ = fs::create_dir_all(&fallback);
    fallback
}

/// Append a timestamped debug line to `iRemote\logs\iremote-core.log` (strict cap: 2 x 2.5 MB = 5 MB).
/// Combined with `iremote.log` (4 MB), total `iRemote\logs\` never exceeds 9 MB.
fn core_log(level: &str, msg: &str) {
    const MAX_EACH: u64 = 2_560 * 1024;
    static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();
    static LOG_LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = LOG_DIR.get_or_init(resolve_core_logs_dir);
    let active = dir.join("iremote-core.log");
    let prev = dir.join("iremote-core.prev.log");
    if let Ok(meta) = fs::metadata(&active) {
        if meta.len() >= MAX_EACH {
            let _ = fs::remove_file(&prev);
            let _ = fs::rename(&active, &prev);
        }
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&active) {
        let _ = writeln!(f, "[{ts}] [{level}] [iremote-core] {msg}");
    }
}

#[derive(Debug, Clone, Deserialize)]
struct CoreLaunchConfig {
    host_address: String,
    host_name: String,
    #[serde(default)]
    port_offset: u16,
    #[serde(default = "default_w")]
    width: i32,
    #[serde(default = "default_h")]
    height: i32,
    #[serde(default = "default_fps")]
    fps: i32,
    #[serde(default = "default_bitrate")]
    bitrate_mbps: i32,
    #[serde(default = "default_display_mode")]
    display_mode: String,
    #[serde(default = "default_auto")]
    video_decoder: String,
    #[serde(default)]
    video_gpu: String,
    #[serde(default = "default_auto")]
    video_codec: String,
    #[serde(default = "default_audio")]
    audio_config: String,
    #[serde(default = "default_true")]
    enable_audio: bool,
    #[serde(default = "default_true")]
    vsync: bool,
    #[serde(default = "default_true")]
    absolute_mouse: bool,
    #[serde(default = "default_syskeys")]
    capture_sys_keys: String,
    #[serde(default)]
    touch_trackpad: bool,
    #[serde(default)]
    swap_mouse_buttons: bool,
    #[serde(default)]
    reverse_scroll: bool,
    #[serde(default)]
    allow_gamepad: bool,
    #[serde(default)]
    swap_face_buttons: bool,
    #[serde(default)]
    force_gamepad_one: bool,
    #[serde(default = "default_true")]
    gamepad_mouse: bool,
    #[serde(default)]
    background_gamepad: bool,
    #[serde(default)]
    show_connection_quality: bool,
    #[serde(default)]
    show_config_warnings: bool,
    #[serde(default = "default_true")]
    keep_awake: bool,
    #[serde(default)]
    is_remote: bool,
    #[serde(default = "default_route_kind")]
    route_kind: String,
    #[serde(default)]
    pair_only: bool,
    #[serde(default)]
    parent_hwnd: u64,
    #[serde(default)]
    view_x: i32,
    #[serde(default)]
    view_y: i32,
    #[serde(default)]
    view_w: i32,
    #[serde(default)]
    view_h: i32,
    #[serde(default)]
    game_mode: bool,
    #[serde(default)]
    hdr_enabled: bool,
}

fn default_w() -> i32 { 1920 }
fn default_h() -> i32 { 1080 }
fn default_fps() -> i32 { 60 }
fn default_bitrate() -> i32 { 20 }
fn default_display_mode() -> String { "windowed".into() }
fn default_auto() -> String { "auto".into() }
fn default_audio() -> String { "stereo".into() }
fn default_syskeys() -> String { "fullscreen".into() }
fn default_route_kind() -> String { "direct".into() }
fn default_true() -> bool { true }

#[derive(Serialize)]
struct CoreEvent<'a> {
    event: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pin: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
}

fn emit_json(ev: CoreEvent<'_>) {
    if let Ok(line) = serde_json::to_string(&ev) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

extern "C" fn native_event_cb(kind: *const c_char, code: c_int, message: *const c_char) {
    let k = if kind.is_null() {
        "info"
    } else {
        unsafe { CStr::from_ptr(kind) }.to_str().unwrap_or("info")
    };
    let m = if message.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(message) }.to_str().unwrap_or("")
    };
    if k == "stats" || k == "debug" {
        core_log("DEBUG", m);
        return;
    }
    let lvl = match k {
        "error" => "ERROR",
        "warning" => "WARN",
        _ => "INFO",
    };
    core_log(lvl, &format!("event={k} code={code} msg={m}"));
    emit_json(CoreEvent {
        event: k,
        pin: None,
        code: Some(code),
        message: if m.is_empty() { None } else { Some(m) },
    });
}

struct RenegotiateContext {
    host_address: String,
    port_offset: u16,
    app_id: i32,
    width: i32,
    height: i32,
    fps: i32,
    surround_info: i32,
}

static RENEGOTIATE_CTX: OnceLock<RenegotiateContext> = OnceLock::new();

extern "C" fn native_renegotiate_cb(
    new_bitrate_kbps: c_int,
    new_game_mode: c_int,
    rtsp_out: *mut c_char,
    rtsp_cap: c_int,
    ri_key_out: *mut u8,
    ri_iv_out: *mut u8,
) -> c_int {
    let guarded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        native_renegotiate_cb_inner(
            new_bitrate_kbps,
            new_game_mode,
            rtsp_out,
            rtsp_cap,
            ri_key_out,
            ri_iv_out,
        )
    }));
    match guarded {
        Ok(rc) => rc,
        Err(_) => {
            core_log("ERROR", "in-place /resume caught unexpected panic");
            -7
        }
    }
}

fn native_renegotiate_cb_inner(
    new_bitrate_kbps: c_int,
    new_game_mode: c_int,
    rtsp_out: *mut c_char,
    rtsp_cap: c_int,
    ri_key_out: *mut u8,
    ri_iv_out: *mut u8,
) -> c_int {
    let Some(ctx) = RENEGOTIATE_CTX.get() else {
        return -1;
    };
    if rtsp_out.is_null() || rtsp_cap <= 8 || ri_key_out.is_null() || ri_iv_out.is_null() {
        return -2;
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return -3;
    };
    let Ok(client) = SunshineHttpClient::new(&ctx.host_address, ctx.port_offset) else {
        return -4;
    };
    let ri_key: [u8; 16] = rand::random();
    let ri_key_id: u32 = rand::random();
    let mut ri_iv = [0u8; 16];
    ri_iv[0..4].copy_from_slice(&ri_key_id.to_be_bytes());

    // IMPORTANT: tokio::time::timeout MUST be created inside rt.block_on(async { ... })
    // so Tokio's timer reactor context is active (evaluating timeout() outside panics -> FFI abort).
    let res = rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(12), async {
            // Wait briefly for Sunshine Host async encoder teardown (~35-100ms) before issuing /resume or /launch.
            tokio::time::sleep(std::time::Duration::from_millis(160)).await;
            let mut last_err: Option<anyhow::Error> = None;
            for attempt in 0..2 {
                let current_game = match client.fetch_server_info().await {
                    Ok(info) => info.current_game,
                    Err(_) => ctx.app_id,
                };
                match client
                    .launch_or_resume(
                        ctx.app_id,
                        current_game,
                        ctx.width,
                        ctx.height,
                        ctx.fps,
                        ctx.surround_info,
                        &ri_key,
                        ri_key_id,
                        ctx.port_offset,
                    )
                    .await
                {
                    Ok(url) => return Ok(url),
                    Err(e) => {
                        last_err = Some(e);
                        if attempt == 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                        }
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| anyhow::anyhow!("renegotiate failed")))
        })
        .await
    });
    match res {
        Ok(Ok(rtsp_url)) => {
            core_log(
                "INFO",
                &format!(
                    "in-place /resume ok bitrate={}Mbps game_mode={} rtsp={rtsp_url}",
                    new_bitrate_kbps / 1000,
                    new_game_mode != 0
                ),
            );
            let bytes = rtsp_url.as_bytes();
            let max_copy = (rtsp_cap as usize).saturating_sub(1);
            let n = bytes.len().min(max_copy);
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), rtsp_out as *mut u8, n);
                *(rtsp_out.add(n)) = 0;
                std::ptr::copy_nonoverlapping(ri_key.as_ptr(), ri_key_out, 16);
                std::ptr::copy_nonoverlapping(ri_iv.as_ptr(), ri_iv_out, 16);
            }
            0
        }
        Ok(Err(err)) => {
            core_log("WARN", &format!("in-place /resume failed: {err:#}"));
            -5
        }
        Err(_) => {
            core_log("WARN", "in-place /resume timed out after 12s");
            -6
        }
    }
}

#[repr(C)]
struct IrStreamOptions {
    host_address: *const c_char,
    host_name: *const c_char,
    server_app_version: *const c_char,
    server_gfe_version: *const c_char,
    rtsp_session_url: *const c_char,
    video_gpu: *const c_char,
    server_codec_mode_support: c_int,
    width: c_int,
    height: c_int,
    fps: c_int,
    bitrate_kbps: c_int,
    audio_config: c_int,
    enable_audio: c_int,
    video_decoder: c_int,
    video_codec: c_int,
    display_mode: c_int,
    capture_sys_keys: c_int,
    vsync: c_int,
    absolute_mouse: c_int,
    touch_trackpad: c_int,
    swap_mouse_buttons: c_int,
    reverse_scroll: c_int,
    allow_gamepad: c_int,
    swap_face_buttons: c_int,
    force_gamepad_one: c_int,
    gamepad_mouse: c_int,
    background_gamepad: c_int,
    show_connection_info: c_int,
    show_config_warnings: c_int,
    keep_awake: c_int,
    streaming_remotely: c_int,
    is_relay: c_int,
    port_offset: c_int,
    parent_hwnd: u64,
    view_x: c_int,
    view_y: c_int,
    view_w: c_int,
    view_h: c_int,
    game_mode: c_int,
    hdr_enabled: c_int,
    ri_key: [u8; 16],
    ri_iv: [u8; 16],
    event_cb: extern "C" fn(*const c_char, c_int, *const c_char),
    renegotiate_cb: extern "C" fn(c_int, c_int, *mut c_char, c_int, *mut u8, *mut u8) -> c_int,
}

extern "C" {
    fn ir_run_stream_session(opts: *const IrStreamOptions) -> c_int;
    fn ir_stream_request_stop();
    fn ir_stream_is_stop_requested() -> c_int;
    fn ir_stream_set_transfer_banner(text_utf8: *const c_char, is_error: c_int, cancellable: c_int);
    fn ir_stream_set_bounds(x: c_int, y: c_int, w: c_int, h: c_int);
    fn ir_stream_set_visible(visible: c_int, focus: c_int);
    fn ir_stream_set_focus(focused: c_int);
    fn ir_stream_set_fullscreen_state(is_fullscreen: c_int);
    fn ir_stream_set_display_mode_state(display_mode: c_int);
    fn ir_stream_set_host_metrics(cpu_pct: c_int, ram_pct: c_int);
    fn ir_stream_set_cursor_shape(shape_id: c_int);
}

fn read_launch_config() -> Result<CoreLaunchConfig> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--config") {
        if let Some(path) = args.get(pos + 1) {
            let txt = std::fs::read_to_string(path)
                .with_context(|| format!("failed reading launch config {path}"))?;
            let _ = std::fs::remove_file(path);
            return Ok(serde_json::from_str(&txt)?);
        }
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(serde_json::from_str(line.trim())?)
}

fn spawn_stdin_stop_watcher(cancel_tx: tokio::sync::watch::Sender<bool>) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    let trimmed = l.trim();
                    if trimmed.eq_ignore_ascii_case("QUIT") {
                        core_log("INFO", "received QUIT command from parent");
                        let _ = cancel_tx.send(true);
                        unsafe { ir_stream_request_stop() };
                        break;
                    } else if let Some(rest) = trimmed.strip_prefix("BOUNDS ") {
                        let parts: Vec<i32> = rest
                            .split_whitespace()
                            .filter_map(|p| p.parse::<i32>().ok())
                            .collect();
                        if parts.len() == 4 {
                            unsafe { ir_stream_set_bounds(parts[0], parts[1], parts[2], parts[3]) };
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("SHOW") {
                        let focus = rest.trim().parse::<i32>().unwrap_or(1);
                        unsafe { ir_stream_set_visible(1, focus) };
                    } else if trimmed.eq_ignore_ascii_case("HIDE") {
                        unsafe { ir_stream_set_visible(0, 0) };
                    } else if trimmed.eq_ignore_ascii_case("FOCUS") {
                        unsafe { ir_stream_set_focus(1) };
                    } else if trimmed.eq_ignore_ascii_case("BLUR") {
                        unsafe { ir_stream_set_focus(0) };
                    } else if let Some(rest) = trimmed.strip_prefix("FULLSCREEN ") {
                        let fs = rest.trim().parse::<i32>().unwrap_or(0);
                        unsafe { ir_stream_set_fullscreen_state(fs) };
                    } else if let Some(rest) = trimmed.strip_prefix("DISPLAY_MODE ") {
                        let dm = rest.trim().parse::<i32>().unwrap_or(1);
                        unsafe { ir_stream_set_display_mode_state(dm) };
                    } else if let Some(rest) = trimmed.strip_prefix("HOST_METRICS ") {
                        let parts: Vec<i32> = rest
                            .split_whitespace()
                            .filter_map(|p| p.parse::<i32>().ok())
                            .collect();
                        if parts.len() == 2 {
                            unsafe { ir_stream_set_host_metrics(parts[0], parts[1]) };
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("CURSOR ") {
                        if let Ok(shape) = rest.trim().parse::<i32>() {
                            unsafe { ir_stream_set_cursor_shape(shape) };
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("XFER_ERR") {
                        let msg = rest.trim();
                        if let Ok(c) = CString::new(msg) {
                            unsafe { ir_stream_set_transfer_banner(c.as_ptr(), 1, 0) };
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("XFER_PROG") {
                        let msg = rest.trim();
                        if let Ok(c) = CString::new(msg) {
                            unsafe { ir_stream_set_transfer_banner(c.as_ptr(), 0, 1) };
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("XFER_DONE") {
                        let msg = rest.trim();
                        if let Ok(c) = CString::new(msg) {
                            unsafe { ir_stream_set_transfer_banner(c.as_ptr(), 0, 0) };
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("XFER") {
                        let msg = rest.trim();
                        if let Ok(c) = CString::new(msg) {
                            unsafe { ir_stream_set_transfer_banner(c.as_ptr(), 0, 0) };
                        }
                    }
                }
                Err(_) => {
                    // Parent pipe closed -> cancel pre-stream awaits and stop cleanly
                    let _ = cancel_tx.send(true);
                    unsafe { ir_stream_request_stop() };
                    break;
                }
            }
        }
        let _ = cancel_tx.send(true);
        unsafe { ir_stream_request_stop() };
    });
}

fn run_core() -> Result<i32> {
    let cfg = read_launch_config()?;
    core_log(
        "INFO",
        &format!(
            "start v{} host={}({}) port_offset={} mode={}x{}@{}Hz bitrate={}Mbps route={} decoder={} codec={} vsync={} hud={}",
            env!("CARGO_PKG_VERSION"),
            cfg.host_name,
            cfg.host_address,
            cfg.port_offset,
            cfg.width,
            cfg.height,
            cfg.fps,
            cfg.bitrate_mbps,
            cfg.route_kind,
            cfg.video_decoder,
            cfg.video_codec,
            cfg.vsync,
            cfg.show_connection_quality
        ),
    );
    let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
    spawn_stdin_stop_watcher(cancel_tx);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    let mut client = SunshineHttpClient::new(&cfg.host_address, cfg.port_offset)?;

    async fn wait_cancelled(rx: &mut tokio::sync::watch::Receiver<bool>) {
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                break;
            }
        }
    }

    if !cfg.pair_only {
        emit_json(CoreEvent {
            event: "stage",
            pin: None,
            code: Some(15),
            message: Some("auth"),
        });
    }
    let info_opt = rt.block_on(async {
        tokio::select! {
            _ = wait_cancelled(&mut cancel_rx) => Ok(None),
            r = client.fetch_server_info() => r.map(Some),
        }
    })?;
    let Some(mut info) = info_opt else {
        core_log("INFO", "aborted pre-stream serverinfo cleanly on QUIT");
        return Ok(0);
    };
    if *cancel_rx.borrow() {
        return Ok(0);
    }
    core_log(
        "INFO",
        &format!(
            "serverinfo paired={} current_game={} app_ver={} codec_support=0x{:x}",
            info.paired, info.current_game, info.app_version, info.codec_mode_support
        ),
    );
    if !info.paired {
        if !cfg.pair_only {
            emit_json(CoreEvent {
                event: "stage",
                pin: None,
                code: Some(30),
                message: Some("pairing"),
            });
        }
        core_log("INFO", "host not paired yet -> starting Zero-PIN auto_pair");
        let paired_ok = rt.block_on(async {
            let mut rx = cancel_rx.clone();
            tokio::select! {
                _ = wait_cancelled(&mut rx) => Ok(false),
                r = client.auto_pair(|pin| {
                    emit_json(CoreEvent {
                        event: "need_pin",
                        pin: Some(pin),
                        code: None,
                        message: None,
                    });
                }) => r.map(|()| true),
            }
        })?;
        if !paired_ok || *cancel_rx.borrow() {
            core_log("INFO", "aborted Zero-PIN auto_pair cleanly on QUIT");
            return Ok(0);
        }
        info = rt.block_on(async {
            tokio::select! {
                _ = wait_cancelled(&mut cancel_rx) => Ok(None),
                r = client.fetch_server_info() => r.map(Some),
            }
        })?.unwrap_or(info);
        if *cancel_rx.borrow() {
            return Ok(0);
        }
        core_log("INFO", &format!("post-pair serverinfo paired={}", info.paired));
    }

    let app_id_opt = rt.block_on(async {
        tokio::select! {
            _ = wait_cancelled(&mut cancel_rx) => Ok(None),
            r = client.find_desktop_app_id() => r.map(Some),
        }
    })?;
    let Some(app_id) = app_id_opt else {
        core_log("INFO", "aborted find_desktop_app_id cleanly on QUIT");
        return Ok(0);
    };
    if cfg.pair_only {
        emit_json(CoreEvent {
            event: "paired",
            pin: None,
            code: Some(app_id),
            message: Some("Zero-PIN pairing & applist verified"),
        });
        return Ok(0);
    }

    let ri_key: [u8; 16] = rand::random();
    let ri_key_id: u32 = rand::random();
    let mut ri_iv = [0u8; 16];
    ri_iv[0..4].copy_from_slice(&ri_key_id.to_be_bytes());

    let audio_cfg_id = match cfg.audio_config.as_str() {
        "5.1" => 1,
        "7.1" => 2,
        _ => 0,
    };
    let surround_info = match audio_cfg_id {
        1 => (0x3F << 16) | 6,
        2 => (0x63F << 16) | 8,
        _ => (0x3 << 16) | 2,
    };

    if unsafe { ir_stream_is_stop_requested() } != 0 {
        core_log("INFO", "aborting before launch_or_resume due to early QUIT");
        return Ok(0);
    }

    let _ = RENEGOTIATE_CTX.set(RenegotiateContext {
        host_address: cfg.host_address.clone(),
        port_offset: cfg.port_offset,
        app_id,
        width: cfg.width,
        height: cfg.height,
        fps: cfg.fps,
        surround_info,
    });

    emit_json(CoreEvent {
        event: "stage",
        pin: None,
        code: Some(45),
        message: Some("launching"),
    });
    let rtsp_opt = rt.block_on(async {
        tokio::select! {
            _ = wait_cancelled(&mut cancel_rx) => Ok(None),
            r = client.launch_or_resume(
                app_id,
                info.current_game,
                cfg.width,
                cfg.height,
                cfg.fps,
                surround_info,
                &ri_key,
                ri_key_id,
                cfg.port_offset,
            ) => r.map(Some),
        }
    })?;
    let Some(rtsp_url) = rtsp_opt else {
        core_log("INFO", "aborted launch_or_resume on QUIT -> sending /cancel to release Host VDD");
        let _ = rt.block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_millis(1500),
                client.cancel_session(),
            )
            .await
        });
        return Ok(0);
    };
    core_log("INFO", &format!("launch_or_resume ok app_id={app_id} rtsp={rtsp_url}"));
    emit_json(CoreEvent {
        event: "stage",
        pin: None,
        code: Some(62),
        message: Some("connecting"),
    });

    let c_host = CString::new(cfg.host_address.clone())?;
    let c_name = CString::new(cfg.host_name.clone())?;
    let c_appv = CString::new(info.app_version)?;
    let c_gfev = CString::new(info.gfe_version)?;
    let c_rtsp = CString::new(rtsp_url)?;
    let c_gpu = CString::new(cfg.video_gpu.trim().to_string())
        .unwrap_or_else(|_| CString::new("").unwrap());

    let decoder_id = match cfg.video_decoder.as_str() {
        "software" => 1,
        "hardware" => 2,
        _ => 0,
    };
    let codec_id = match cfg.video_codec.as_str() {
        "H.264" => 1,
        "HEVC" => 2,
        "AV1" => 3,
        _ => 0,
    };
    let display_mode_id = match cfg.display_mode.as_str() {
        "fullscreen" => 0,
        "windowed" => 1,
        _ => 2,
    };
    let sys_keys_id = match cfg.capture_sys_keys.as_str() {
        "never" => 0,
        "always" => 2,
        _ => 1,
    };
    let is_relay = if cfg.route_kind.eq_ignore_ascii_case("relay") {
        1
    } else {
        0
    };

    if cfg.show_config_warnings {
        // Real pre-flight configuration checks
        let host_hevc = (info.codec_mode_support & 0x0100) != 0;
        let host_av1 = (info.codec_mode_support & 0x10000) != 0;
        if cfg.video_codec == "HEVC" && !host_hevc {
            let msg = "Cảnh báo cấu hình: Máy Host chưa bật/hỗ trợ HEVC, sẽ tự chuyển sang H.264.";
            core_log("WARN", msg);
            emit_json(CoreEvent {
                event: "warning",
                pin: None,
                code: Some(101),
                message: Some(msg),
            });
        } else if cfg.video_codec == "AV1" && !host_av1 {
            let msg = "Cảnh báo cấu hình: Máy Host chưa hỗ trợ AV1, sẽ tự hạ codec phù hợp.";
            core_log("WARN", msg);
            emit_json(CoreEvent {
                event: "warning",
                pin: None,
                code: Some(102),
                message: Some(msg),
            });
        }
        if is_relay != 0 && cfg.bitrate_mbps >= 80 {
            let msg = "Cảnh báo cấu hình: Bitrate cao (>=80 Mbps) qua Relay có thể gây giật hình.";
            core_log("WARN", msg);
            emit_json(CoreEvent {
                event: "warning",
                pin: None,
                code: Some(103),
                message: Some(msg),
            });
        }
    }

    let effective_vsync = cfg.vsync;
    let effective_gamepad = if cfg.game_mode { true } else { cfg.allow_gamepad };
    let effective_abs_mouse = if cfg.game_mode { false } else { cfg.absolute_mouse };

    let native_opts = IrStreamOptions {
        host_address: c_host.as_ptr(),
        host_name: c_name.as_ptr(),
        server_app_version: c_appv.as_ptr(),
        server_gfe_version: c_gfev.as_ptr(),
        rtsp_session_url: c_rtsp.as_ptr(),
        video_gpu: c_gpu.as_ptr(),
        server_codec_mode_support: info.codec_mode_support,
        width: cfg.width,
        height: cfg.height,
        fps: cfg.fps,
        bitrate_kbps: cfg.bitrate_mbps.clamp(5, 150) * 1000,
        audio_config: audio_cfg_id,
        enable_audio: cfg.enable_audio as c_int,
        video_decoder: decoder_id,
        video_codec: codec_id,
        display_mode: display_mode_id,
        capture_sys_keys: sys_keys_id,
        vsync: effective_vsync as c_int,
        absolute_mouse: effective_abs_mouse as c_int,
        touch_trackpad: cfg.touch_trackpad as c_int,
        swap_mouse_buttons: cfg.swap_mouse_buttons as c_int,
        reverse_scroll: cfg.reverse_scroll as c_int,
        allow_gamepad: effective_gamepad as c_int,
        swap_face_buttons: cfg.swap_face_buttons as c_int,
        force_gamepad_one: cfg.force_gamepad_one as c_int,
        gamepad_mouse: cfg.gamepad_mouse as c_int,
        background_gamepad: cfg.background_gamepad as c_int,
        show_connection_info: cfg.show_connection_quality as c_int,
        show_config_warnings: cfg.show_config_warnings as c_int,
        keep_awake: cfg.keep_awake as c_int,
        streaming_remotely: if cfg.is_remote { 1 } else { 0 },
        is_relay,
        port_offset: cfg.port_offset as c_int,
        parent_hwnd: cfg.parent_hwnd,
        view_x: cfg.view_x,
        view_y: cfg.view_y,
        view_w: cfg.view_w,
        view_h: cfg.view_h,
        game_mode: cfg.game_mode as c_int,
        hdr_enabled: cfg.hdr_enabled as c_int,
        ri_key,
        ri_iv,
        event_cb: native_event_cb,
        renegotiate_cb: native_renegotiate_cb,
    };

    let exit_code = unsafe { ir_run_stream_session(&native_opts) };

    // ALWAYS send /cancel on Desktop stream disconnect so iShine immediately triggers
    // prep-cmd `undo` (`vdd-ctl.exe down`) to restore physical monitors & hide VDD cleanly.
    rt.block_on(client.cancel_session());
    core_log("INFO", &format!("session closed cleanly exit_code={exit_code} (/cancel sent)"));

    emit_json(CoreEvent {
        event: "closed",
        pin: None,
        code: Some(exit_code),
        message: None,
    });
    Ok(exit_code)
}

fn main() {
    match run_core() {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            let msg = format!("{err:#}");
            core_log("ERROR", &msg);
            emit_json(CoreEvent {
                event: "error",
                pin: None,
                code: Some(-1),
                message: Some(&msg),
            });
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn block_on_async_timeout_does_not_panic_without_outer_reactor() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let val = rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_millis(50), async { 42u32 }).await
        });
        assert_eq!(val.unwrap(), 42u32);
    }
}
