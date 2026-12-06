//! Complete FFI bindings to statically linked `moonlight-common-c` + pure-Rust
//! `mousiki` Opus multistream audio decoder + zero-copy DirectByteBuffer JNI video bridge.

use jni::objects::{GlobalRef, JShortArray, JValue};
use jni::JavaVM;
use once_cell::sync::OnceCell;
use mousiki::c_style_api::opus_multistream::{
    opus_multistream_decode, opus_multistream_decoder_create, OpusMultistreamDecoder,
};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_short, c_uchar, c_uint, c_ushort, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// ============================================================================
// Limelight.h C-ABI Constants & Structs (verified exact layout)
// ============================================================================

pub const STREAM_CFG_LOCAL: c_int = 0;
pub const STREAM_CFG_REMOTE: c_int = 1;

pub const COLORSPACE_REC_709: c_int = 1;
pub const COLORSPACE_REC_2020: c_int = 2;
pub const COLOR_RANGE_FULL: c_int = 1;

pub const ENCFLG_AUDIO: c_int = 0x0000_0001;

pub const VIDEO_FORMAT_H264: c_int = 0x0000_0001;
pub const VIDEO_FORMAT_H265: c_int = 0x0000_0100;
pub const VIDEO_FORMAT_H265_MAIN10: c_int = 0x0000_0200;
pub const VIDEO_FORMAT_AV1_MAIN8: c_int = 0x0000_1000;
pub const VIDEO_FORMAT_AV1_MAIN10: c_int = 0x0000_2000;
pub const VIDEO_FORMAT_MASK_10BIT: c_int = 0x0000_AA00;

pub const CAPABILITY_DIRECT_SUBMIT: c_int = 0x1;
pub const CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION: c_int = 0x10;

pub const DR_OK: c_int = 0;

pub const fn make_audio_configuration(channel_count: c_int, channel_mask: c_int) -> c_int {
    ((channel_mask) << 16) | (channel_count << 8) | 0xCA
}

pub const AUDIO_CONFIGURATION_STEREO: c_int = make_audio_configuration(2, 0x3);
pub const AUDIO_CONFIGURATION_51_SURROUND: c_int = make_audio_configuration(6, 0x3F);
pub const AUDIO_CONFIGURATION_71_SURROUND: c_int = make_audio_configuration(8, 0x63F);

#[repr(C)]
pub struct StreamConfiguration {
    pub width: c_int,
    pub height: c_int,
    pub fps: c_int,
    pub bitrate: c_int,
    pub packet_size: c_int,
    pub streaming_remotely: c_int,
    pub audio_configuration: c_int,
    pub supported_video_formats: c_int,
    pub client_refresh_rate_x100: c_int,
    pub color_space: c_int,
    pub color_range: c_int,
    pub encryption_flags: c_int,
    pub remote_input_aes_key: [u8; 16],
    pub remote_input_aes_iv: [u8; 16],
}

#[repr(C)]
pub struct ServerInformation {
    pub address: *const c_char,
    pub server_info_app_version: *const c_char,
    pub server_info_gfe_version: *const c_char,
    pub rtsp_session_url: *const c_char,
    pub server_codec_mode_support: c_int,
}

#[repr(C)]
pub struct LEntry {
    pub next: *mut LEntry,
    pub data: *mut c_char,
    pub length: c_int,
    pub buffer_type: c_int,
}

#[repr(C)]
pub struct DecodeUnit {
    pub frame_number: c_int,
    pub frame_type: c_int,
    pub frame_host_processing_latency: u16,
    pub receive_time_us: u64,
    pub enqueue_time_us: u64,
    pub presentation_time_us: u64,
    pub rtp_timestamp: u32,
    pub full_length: c_int,
    pub buffer_list: *mut LEntry,
    pub hdr_active: bool,
    pub colorspace: u8,
}

#[repr(C)]
pub struct OpusMultistreamConfiguration {
    pub sample_rate: c_int,
    pub channel_count: c_int,
    pub streams: c_int,
    pub coupled_streams: c_int,
    pub samples_per_frame: c_int,
    pub mapping: [c_uchar; 8],
}

#[repr(C)]
pub struct DecoderRendererCallbacks {
    pub setup: Option<extern "C" fn(c_int, c_int, c_int, c_int, *mut c_void, c_int) -> c_int>,
    pub start: Option<extern "C" fn()>,
    pub stop: Option<extern "C" fn()>,
    pub cleanup: Option<extern "C" fn()>,
    pub submit_decode_unit: Option<extern "C" fn(*mut DecodeUnit) -> c_int>,
    pub capabilities: c_int,
}

#[repr(C)]
pub struct AudioRendererCallbacks {
    pub init: Option<
        extern "C" fn(c_int, *const OpusMultistreamConfiguration, *mut c_void, c_int) -> c_int,
    >,
    pub start: Option<extern "C" fn()>,
    pub stop: Option<extern "C" fn()>,
    pub cleanup: Option<extern "C" fn()>,
    pub decode_and_play_sample: Option<extern "C" fn(*mut c_char, c_int)>,
    pub capabilities: c_int,
}

#[repr(C)]
pub struct ConnectionListenerCallbacks {
    pub stage_starting: Option<extern "C" fn(c_int)>,
    pub stage_complete: Option<extern "C" fn(c_int)>,
    pub stage_failed: Option<extern "C" fn(c_int, c_int)>,
    pub connection_started: Option<extern "C" fn()>,
    pub connection_terminated: Option<extern "C" fn(c_int)>,
    pub log_message: Option<extern "C" fn(*const c_char)>,
    pub rumble: Option<extern "C" fn(c_ushort, c_ushort, c_ushort)>,
    pub connection_status_update: Option<extern "C" fn(c_int)>,
    pub set_hdr_mode: Option<extern "C" fn(bool)>,
    pub rumble_triggers: Option<extern "C" fn(u16, u16, u16)>,
    pub set_motion_event_state: Option<extern "C" fn(u16, u8, u16)>,
    pub set_controller_led: Option<extern "C" fn(u16, u8, u8, u8)>,
    pub set_adaptive_triggers: Option<extern "C" fn(u16, u8, u8, u8, *mut u8, *mut u8)>,
}

extern "C" {
    pub fn LiInitializeStreamConfiguration(cfg: *mut StreamConfiguration);
    pub fn LiInitializeServerInformation(info: *mut ServerInformation);
    pub fn LiInitializeVideoCallbacks(cb: *mut DecoderRendererCallbacks);
    pub fn LiInitializeAudioCallbacks(cb: *mut AudioRendererCallbacks);
    pub fn LiInitializeConnectionCallbacks(cb: *mut ConnectionListenerCallbacks);
    pub fn LiStartConnection(
        server_info: *mut ServerInformation,
        stream_cfg: *mut StreamConfiguration,
        cl_cb: *mut ConnectionListenerCallbacks,
        dr_cb: *mut DecoderRendererCallbacks,
        ar_cb: *mut AudioRendererCallbacks,
        render_ctx: *mut c_void,
        dr_flags: c_int,
        audio_ctx: *mut c_void,
        ar_flags: c_int,
    ) -> c_int;
    pub fn LiStopConnection();
    pub fn LiInterruptConnection();
    pub fn LiGetStageName(stage: c_int) -> *const c_char;
    pub fn LiGetEstimatedRttInfo(rtt: *mut u32, rtt_var: *mut u32) -> bool;
    pub fn LiRequestIdrFrame();
    pub fn LiGetHostFeatureFlags() -> u32;
    pub fn LiSetLocalPortOffset(port_offset: u16);

    // Input APIs
    pub fn LiSendMouseMoveEvent(delta_x: c_short, delta_y: c_short) -> c_int;
    pub fn LiSendMousePositionEvent(
        x: c_short,
        y: c_short,
        ref_w: c_short,
        ref_h: c_short,
    ) -> c_int;
    pub fn LiSendMouseButtonEvent(action: c_char, button: c_int) -> c_int;
    pub fn LiSendHighResScrollEvent(scroll_amount: c_short) -> c_int;
    pub fn LiSendHighResHScrollEvent(scroll_amount: c_short) -> c_int;
    pub fn LiSendKeyboardEvent2(
        key_code: c_short,
        key_action: c_char,
        modifiers: c_char,
        flags: c_char,
    ) -> c_int;
    pub fn LiSendUtf8TextEvent(text: *const c_char, length: c_uint) -> c_int;
    pub fn LiSendPenEvent(
        event_type: u8,
        tool_type: u8,
        pen_buttons: u8,
        x: f32,
        y: f32,
        pressure: f32,
        major: f32,
        minor: f32,
        rotation: u16,
        tilt: u8,
    ) -> c_int;
    pub fn LiSendControllerArrivalEvent(
        controller_number: u8,
        active_gamepad_mask: u16,
        ctype: u8,
        supported_buttons: u32,
        capabilities: u16,
    ) -> c_int;
    pub fn LiSendMultiControllerEvent(
        controller_number: u8,
        active_gamepad_mask: u16,
        button_flags: c_int,
        left_trigger: c_uchar,
        right_trigger: c_uchar,
        left_stick_x: c_short,
        left_stick_y: c_short,
        right_stick_x: c_short,
        right_stick_y: c_short,
    ) -> c_int;
}

// ============================================================================
// Global Callback State (single active stream session on Android)
// ============================================================================

struct ActiveStreamCallbackTarget {
    jvm: JavaVM,
    listener: GlobalRef,
}

struct AudioDecoderState {
    decoder: OpusMultistreamDecoder<'static>,
    channels: usize,
    samples_per_frame: usize,
    pcm_buf: Vec<i16>,
    cached_jarr: Option<(GlobalRef, usize)>,
}

static STREAM_JVM: OnceCell<JavaVM> = OnceCell::new();
static STREAM_TARGET: Mutex<Option<Arc<ActiveStreamCallbackTarget>>> = Mutex::new(None);
static AUDIO_STATE: Mutex<Option<AudioDecoderState>> = Mutex::new(None);
static STREAM_STOPPING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static VIDEO_ASSEMBLY_BUF: RefCell<Vec<u8>> = RefCell::new(Vec::with_capacity(256 * 1024));
    static AUDIO_PCM_SCRATCH: RefCell<Vec<i16>> = RefCell::new(Vec::with_capacity(4096));
}

fn with_target<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&ActiveStreamCallbackTarget) -> R,
{
    let target = STREAM_TARGET.lock().ok()?.as_ref()?.clone();
    Some(f(&target))
}

// ============================================================================
// Video Callbacks -> Kotlin MediaCodec SurfaceView
// ============================================================================

extern "C" fn dr_setup(
    video_format: c_int,
    width: c_int,
    height: c_int,
    redraw_rate: c_int,
    _context: *mut c_void,
    _dr_flags: c_int,
) -> c_int {
    let res = with_target(|t| {
        let Ok(mut env) = t.jvm.attach_current_thread_permanently() else {
            return -1;
        };
        let call = env.call_method(
            t.listener.as_obj(),
            "onVideoSetup",
            "(IIII)I",
            &[
                JValue::Int(video_format),
                JValue::Int(width),
                JValue::Int(height),
                JValue::Int(redraw_rate),
            ],
        );
        match call {
            Ok(v) => v.i().unwrap_or(-1),
            Err(_) => {
                let _ = env.exception_clear();
                -1
            }
        }
    });
    res.unwrap_or(-1)
}

extern "C" fn dr_start() {}

extern "C" fn dr_stop() {
    STREAM_STOPPING.store(true, Ordering::Relaxed);
}

extern "C" fn dr_cleanup() {
    with_target(|t| {
        if let Ok(mut env) = t.jvm.attach_current_thread_permanently() {
            let _ = env.call_method(t.listener.as_obj(), "onVideoCleanup", "()V", &[]);
            let _ = env.exception_clear();
        }
    });
}

extern "C" fn dr_submit_decode_unit(du_ptr: *mut DecodeUnit) -> c_int {
    if du_ptr.is_null() || STREAM_STOPPING.load(Ordering::Relaxed) {
        return DR_OK;
    }
    let du = unsafe { &*du_ptr };
    if du.full_length <= 0 || du.buffer_list.is_null() {
        return DR_OK;
    }

    let total_len = du.full_length as usize;
    let frame_type = du.frame_type;
    let pts_us = du.presentation_time_us as i64;

    VIDEO_ASSEMBLY_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        let cap = buf.capacity();
        if cap < total_len {
            buf.reserve(total_len - cap);
        }

        let mut cur = du.buffer_list;
        while !cur.is_null() {
            let entry = unsafe { &*cur };
            if !entry.data.is_null() && entry.length > 0 {
                let slice =
                    unsafe { std::slice::from_raw_parts(entry.data as *const u8, entry.length as usize) };
                buf.extend_from_slice(slice);
            }
            cur = entry.next;
        }

        let len = buf.len();
        if len == 0 {
            return DR_OK;
        }

        let mut rtt_ms: u32 = 0;
        let mut rtt_var: u32 = 0;
        if !STREAM_STOPPING.load(Ordering::Acquire) {
            unsafe {
                let _ = LiGetEstimatedRttInfo(&mut rtt_ms, &mut rtt_var);
            }
        }

        with_target(|t| {
            let Ok(mut env) = t.jvm.attach_current_thread_permanently() else {
                return DR_OK;
            };
            let direct_bb_res = unsafe { env.new_direct_byte_buffer(buf.as_mut_ptr(), len) };
            let Ok(direct_bb) = direct_bb_res else {
                let _ = env.exception_clear();
                return DR_OK;
            };
            let call = env.call_method(
                t.listener.as_obj(),
                "onVideoFrame",
                "(Ljava/nio/ByteBuffer;IIJI)I",
                &[
                    JValue::Object(&direct_bb),
                    JValue::Int(len as c_int),
                    JValue::Int(frame_type),
                    JValue::Long(pts_us),
                    JValue::Int(rtt_ms as c_int),
                ],
            );
            let rc = match call {
                Ok(v) => v.i().unwrap_or(DR_OK),
                Err(_) => {
                    let _ = env.exception_clear();
                    DR_OK
                }
            };
            let _ = env.delete_local_ref(direct_bb);
            rc
        })
        .unwrap_or(DR_OK)
    })
}

// ============================================================================
// Audio Callbacks -> Pure-Rust `mousiki` Opus Multistream -> Kotlin AudioTrack
// ============================================================================

extern "C" fn ar_init(
    _audio_config: c_int,
    opus_cfg_ptr: *const OpusMultistreamConfiguration,
    _context: *mut c_void,
    _ar_flags: c_int,
) -> c_int {
    if opus_cfg_ptr.is_null() {
        return -1;
    }
    let cfg = unsafe { &*opus_cfg_ptr };
    let channels = cfg.channel_count.clamp(1, 8) as usize;
    let streams = cfg.streams.max(1) as usize;
    let coupled = cfg.coupled_streams.max(0) as usize;
    let samples_per_frame = cfg.samples_per_frame.max(240) as usize;

    let Ok(decoder) = opus_multistream_decoder_create(
        cfg.sample_rate,
        channels,
        streams,
        coupled,
        &cfg.mapping[..channels],
    ) else {
        return -1;
    };

    if let Ok(mut guard) = AUDIO_STATE.lock() {
        *guard = Some(AudioDecoderState {
            decoder,
            channels,
            samples_per_frame,
            pcm_buf: vec![0i16; samples_per_frame * channels * 2],
            cached_jarr: None,
        });
    }

    with_target(|t| {
        if let Ok(mut env) = t.jvm.attach_current_thread_permanently() {
            let _ = env.call_method(
                t.listener.as_obj(),
                "onAudioInit",
                "(III)V",
                &[
                    JValue::Int(cfg.sample_rate),
                    JValue::Int(channels as c_int),
                    JValue::Int(samples_per_frame as c_int),
                ],
            );
            let _ = env.exception_clear();
        }
    });
    0
}

extern "C" fn ar_start() {}
extern "C" fn ar_stop() {}

extern "C" fn ar_cleanup() {
    let old_audio = AUDIO_STATE.lock().ok().and_then(|mut g| g.take());
    with_target(|t| {
        if let Ok(mut env) = t.jvm.attach_current_thread_permanently() {
            // Drop cached JNI GlobalRef while attached to JVM to avoid detached-thread warnings.
            drop(old_audio);
            let _ = env.call_method(t.listener.as_obj(), "onAudioCleanup", "()V", &[]);
            let _ = env.exception_clear();
        }
    });
}

extern "C" fn ar_decode_and_play_sample(sample_data: *mut c_char, sample_len: c_int) {
    if STREAM_STOPPING.load(Ordering::Relaxed) {
        return;
    }
    // Support Opus Packet Loss Concealment (PLC) when moonlight-common-c passes (NULL, 0) on lost UDP packets.
    let packet: &[u8] = if sample_data.is_null() || sample_len <= 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(sample_data as *const u8, sample_len as usize) }
    };

    AUDIO_PCM_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        scratch.clear();

        let (total, cached_arr): (usize, Option<GlobalRef>) = {
            let Ok(mut guard) = AUDIO_STATE.lock() else {
                return;
            };
            let Some(state) = guard.as_mut() else {
                return;
            };
            let frame_size = state.samples_per_frame;
            let needed = frame_size * state.channels;
            if state.pcm_buf.len() < needed {
                state.pcm_buf.resize(needed, 0);
            }
            match opus_multistream_decode(
                &mut state.decoder,
                packet,
                packet.len(),
                &mut state.pcm_buf,
                frame_size,
                false,
            ) {
                Ok(n_per_ch) if n_per_ch > 0 => {
                    let tot = n_per_ch * state.channels;
                    scratch.extend_from_slice(&state.pcm_buf[..tot]);
                    let reusable = state
                        .cached_jarr
                        .as_ref()
                        .filter(|(_, cap)| *cap >= tot)
                        .map(|(g, _)| g.clone());
                    (tot, reusable)
                }
                _ => (0, None),
            }
        };

        if total == 0 {
            return;
        }

        with_target(|t| {
            let Ok(mut env) = t.jvm.attach_current_thread_permanently() else {
                return;
            };
            let jarr_global = if let Some(g) = cached_arr {
                g
            } else {
                let Ok(local_arr) = env.new_short_array(total as i32) else {
                    let _ = env.exception_clear();
                    return;
                };
                let Ok(g) = env.new_global_ref(&local_arr) else {
                    let _ = env.delete_local_ref(local_arr);
                    let _ = env.exception_clear();
                    return;
                };
                let _ = env.delete_local_ref(local_arr);
                if let Ok(mut guard) = AUDIO_STATE.lock() {
                    if let Some(state) = guard.as_mut() {
                        state.cached_jarr = Some((g.clone(), total));
                    }
                }
                g
            };

            let jarr = unsafe { JShortArray::from_raw(jarr_global.as_raw()) };
            if env.set_short_array_region(&jarr, 0, &scratch[..total]).is_ok() {
                let _ = env.call_method(
                    t.listener.as_obj(),
                    "onAudioPcm",
                    "([SI)V",
                    &[JValue::Object(&jarr), JValue::Int(total as c_int)],
                );
            }
            let _ = env.exception_clear();
        });
    });
}

// ============================================================================
// Connection Listener Callbacks
// ============================================================================

fn emit_state(kind: &str, code: i32, msg: &str) {
    with_target(|t| {
        let Ok(mut env) = t.jvm.attach_current_thread_permanently() else {
            return;
        };
        let Ok(jkind) = env.new_string(kind) else {
            return;
        };
        let Ok(jmsg) = env.new_string(msg) else {
            let _ = env.delete_local_ref(jkind);
            return;
        };
        let _ = env.call_method(
            t.listener.as_obj(),
            "onStreamEvent",
            "(Ljava/lang/String;ILjava/lang/String;)V",
            &[
                JValue::Object(&jkind),
                JValue::Int(code),
                JValue::Object(&jmsg),
            ],
        );
        let _ = env.exception_clear();
        let _ = env.delete_local_ref(jkind);
        let _ = env.delete_local_ref(jmsg);
    });
}

extern "C" fn cl_stage_starting(stage: c_int) {
    let name = unsafe {
        let p = LiGetStageName(stage);
        if p.is_null() {
            "stage"
        } else {
            CStr::from_ptr(p).to_str().unwrap_or("stage")
        }
    };
    emit_state("stage", stage, name);
}

extern "C" fn cl_stage_complete(_stage: c_int) {}

extern "C" fn cl_stage_failed(stage: c_int, error_code: c_int) {
    let name = unsafe {
        let p = LiGetStageName(stage);
        if p.is_null() {
            "stage"
        } else {
            CStr::from_ptr(p).to_str().unwrap_or("stage")
        }
    };
    emit_state("stage_failed", error_code, &format!("{name} ({error_code})"));
}

extern "C" fn cl_connection_started() {
    emit_state("started", 0, "ok");
}

extern "C" fn cl_connection_terminated(error_code: c_int) {
    emit_state("terminated", error_code, "");
}

extern "C" fn cl_rumble(controller: c_ushort, low_freq: c_ushort, high_freq: c_ushort) {
    with_target(|t| {
        if let Ok(mut env) = t.jvm.attach_current_thread_permanently() {
            let _ = env.call_method(
                t.listener.as_obj(),
                "onRumble",
                "(III)V",
                &[
                    JValue::Int(controller as c_int),
                    JValue::Int(low_freq as c_int),
                    JValue::Int(high_freq as c_int),
                ],
            );
            let _ = env.exception_clear();
        }
    });
}

extern "C" fn cl_connection_status_update(status: c_int) {
    emit_state(if status != 0 { "poor_net" } else { "ok_net" }, status, "");
}

extern "C" fn cl_set_hdr_mode(hdr: bool) {
    emit_state("hdr_mode", if hdr { 1 } else { 0 }, if hdr { "hdr10" } else { "sdr" });
}
extern "C" fn cl_rumble_triggers(_c: u16, _lt: u16, _rt: u16) {}
extern "C" fn cl_set_motion_event_state(_c: u16, _mt: u8, _hz: u16) {}
extern "C" fn cl_set_controller_led(_c: u16, _r: u8, _g: u8, _b: u8) {}
extern "C" fn cl_set_adaptive_triggers(_c: u16, _f: u8, _tl: u8, _tr: u8, _l: *mut u8, _r: *mut u8) {}

// Serializes non-thread-safe LiStartConnection / LiStopConnection calls.
static LI_LIFECYCLE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn interrupt_moonlight_connection() {
    STREAM_STOPPING.store(true, Ordering::SeqCst);
    unsafe {
        LiInterruptConnection();
    }
}

// ============================================================================
// Public Session Start / Stop API called by JNI bridge
// ============================================================================

pub fn emit_stream_terminated_with_listener(jvm: &JavaVM, listener: &GlobalRef, error_code: i32) {
    let Ok(mut env) = jvm.attach_current_thread() else {
        return;
    };
    let Ok(jkind) = env.new_string("terminated") else {
        let _ = env.exception_clear();
        return;
    };
    let Ok(jmsg) = env.new_string("") else {
        let _ = env.delete_local_ref(jkind);
        let _ = env.exception_clear();
        return;
    };
    let _ = env.call_method(
        listener.as_obj(),
        "onStreamEvent",
        "(Ljava/lang/String;ILjava/lang/String;)V",
        &[
            JValue::Object(&jkind),
            JValue::Int(error_code),
            JValue::Object(&jmsg),
        ],
    );
    let _ = env.exception_clear();
    let _ = env.delete_local_ref(jkind);
    let _ = env.delete_local_ref(jmsg);
}

#[allow(clippy::too_many_arguments)]
pub fn start_moonlight_connection(
    jvm: JavaVM,
    listener: GlobalRef,
    host_address: &str,
    app_version: &str,
    gfe_version: &str,
    rtsp_url: &str,
    server_codec_mode_support: i32,
    width: i32,
    height: i32,
    fps: i32,
    bitrate_kbps: i32,
    audio_config_id: i32,
    supported_video_formats: i32,
    is_remote: bool,
    port_offset: u16,
    client_refresh_hz: i32,
    ri_key: [u8; 16],
    ri_iv: [u8; 16],
    is_en: bool,
) -> Result<(), String> {
    let _life_guard = LI_LIFECYCLE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    STREAM_STOPPING.store(false, Ordering::SeqCst);
    let _ = STREAM_JVM.get_or_try_init(|| unsafe { JavaVM::from_raw(jvm.get_java_vm_pointer()) });
    {
        let mut guard = STREAM_TARGET.lock().map_err(|e| e.to_string())?;
        *guard = Some(Arc::new(ActiveStreamCallbackTarget { jvm, listener }));
    }

    let c_host = CString::new(host_address).map_err(|e| e.to_string())?;
    let c_appv = CString::new(app_version).map_err(|e| e.to_string())?;
    let c_gfev = CString::new(gfe_version).map_err(|e| e.to_string())?;
    let c_rtsp = CString::new(rtsp_url).map_err(|e| e.to_string())?;

    let mut srv: ServerInformation = unsafe { std::mem::zeroed() };
    let mut cfg: StreamConfiguration = unsafe { std::mem::zeroed() };
    let mut cl: ConnectionListenerCallbacks = unsafe { std::mem::zeroed() };
    let mut dr: DecoderRendererCallbacks = unsafe { std::mem::zeroed() };
    let mut ar: AudioRendererCallbacks = unsafe { std::mem::zeroed() };

    unsafe {
        LiSetLocalPortOffset(port_offset);
        LiInitializeServerInformation(&mut srv);
        LiInitializeStreamConfiguration(&mut cfg);
        LiInitializeConnectionCallbacks(&mut cl);
        LiInitializeVideoCallbacks(&mut dr);
        LiInitializeAudioCallbacks(&mut ar);
    }

    srv.address = c_host.as_ptr();
    srv.server_info_app_version = c_appv.as_ptr();
    srv.server_info_gfe_version = c_gfev.as_ptr();
    srv.rtsp_session_url = c_rtsp.as_ptr();
    srv.server_codec_mode_support = server_codec_mode_support;

    cfg.width = width;
    cfg.height = height;
    cfg.fps = fps;
    cfg.bitrate = bitrate_kbps;
    cfg.packet_size = if is_remote { 1024 } else { 1392 };
    cfg.streaming_remotely = if is_remote {
        STREAM_CFG_REMOTE
    } else {
        STREAM_CFG_LOCAL
    };
    cfg.audio_configuration = match audio_config_id {
        1 => AUDIO_CONFIGURATION_51_SURROUND,
        2 => AUDIO_CONFIGURATION_71_SURROUND,
        _ => AUDIO_CONFIGURATION_STEREO,
    };
    cfg.supported_video_formats = if supported_video_formats != 0 {
        supported_video_formats
    } else {
        VIDEO_FORMAT_H264
    };
    cfg.client_refresh_rate_x100 = client_refresh_hz.max(60) * 100;
    cfg.color_space = if (cfg.supported_video_formats & VIDEO_FORMAT_MASK_10BIT) != 0 {
        COLORSPACE_REC_2020
    } else {
        COLORSPACE_REC_709
    };
    cfg.color_range = COLOR_RANGE_FULL;
    cfg.encryption_flags = ENCFLG_AUDIO;
    cfg.remote_input_aes_key = ri_key;
    cfg.remote_input_aes_iv = ri_iv;

    cl.stage_starting = Some(cl_stage_starting);
    cl.stage_complete = Some(cl_stage_complete);
    cl.stage_failed = Some(cl_stage_failed);
    cl.connection_started = Some(cl_connection_started);
    cl.connection_terminated = Some(cl_connection_terminated);
    // Leave cl.log_message = None so moonlight-common-c uses its variadic fakeClLogMessage (no C ABI UB).
    cl.log_message = None;
    cl.rumble = Some(cl_rumble);
    cl.connection_status_update = Some(cl_connection_status_update);
    cl.set_hdr_mode = Some(cl_set_hdr_mode);
    cl.rumble_triggers = Some(cl_rumble_triggers);
    cl.set_motion_event_state = Some(cl_set_motion_event_state);
    cl.set_controller_led = Some(cl_set_controller_led);
    cl.set_adaptive_triggers = Some(cl_set_adaptive_triggers);

    dr.setup = Some(dr_setup);
    dr.start = Some(dr_start);
    dr.stop = Some(dr_stop);
    dr.cleanup = Some(dr_cleanup);
    dr.submit_decode_unit = Some(dr_submit_decode_unit);
    // Decouple MediaCodec JNI submission onto moonlight-common-c's dedicated VideoDec thread
    // so VideoRecv never stalls draining high-bitrate UDP bursts from the kernel RTP socket.
    dr.capabilities = 0;

    ar.init = Some(ar_init);
    ar.start = Some(ar_start);
    ar.stop = Some(ar_stop);
    ar.cleanup = Some(ar_cleanup);
    ar.decode_and_play_sample = Some(ar_decode_and_play_sample);
    ar.capabilities = CAPABILITY_DIRECT_SUBMIT | CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION;

    let rc = unsafe {
        LiStartConnection(
            &mut srv,
            &mut cfg,
            &mut cl,
            &mut dr,
            &mut ar,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        stop_moonlight_connection_locked();
        return Err(if is_en {
            format!("Failed to initialize video stream (code={rc})")
        } else {
            format!("Khởi tạo luồng phát hình thất bại (code={rc})")
        });
    }
    Ok(())
}

fn stop_moonlight_connection_locked() {
    STREAM_STOPPING.store(true, Ordering::SeqCst);
    unsafe {
        LiInterruptConnection();
        LiStopConnection();
        LiSetLocalPortOffset(0);
    }
    let old_audio = AUDIO_STATE.lock().ok().and_then(|mut g| g.take());
    let old_target = STREAM_TARGET.lock().ok().and_then(|mut g| g.take());
    if old_audio.is_some() || old_target.is_some() {
        // Attach current worker thread briefly so dropping JNI GlobalRefs produces zero warnings.
        let _attach = STREAM_JVM.get().and_then(|vm| vm.attach_current_thread().ok());
        drop(old_audio);
        drop(old_target);
    }
}

pub fn is_stream_stopping() -> bool {
    STREAM_STOPPING.load(Ordering::Acquire)
}

pub fn stop_moonlight_connection() {
    // Interrupt outside the lock so any blocked LiStartConnection aborts immediately before we acquire the lock.
    interrupt_moonlight_connection();
    let _life_guard = LI_LIFECYCLE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    stop_moonlight_connection_locked();
}
