#include <stdint.h>
#include <stdbool.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

#ifdef _WIN32
#define COBJMACROS
#include <windows.h>
#include <mmsystem.h>
#include <imm.h>
#include <d3d11.h>
#include <d3d11_1.h>
#include <dxgi1_5.h>
#include <dxgi1_6.h>
#include <d3dcompiler.h>
#endif

#include "Limelight.h"
#include <SDL3/SDL.h>
#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <libavutil/hwcontext.h>
#ifdef _WIN32
#include <libavutil/hwcontext_d3d11va.h>
#endif
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libswscale/swscale.h>
#include <opus_multistream.h>

typedef void (*IrEventCallback)(const char *event_kind, int code, const char *message);
typedef int (*IrRenegotiateCallback)(int new_bitrate_kbps, int new_game_mode, char *rtsp_out, int rtsp_cap, unsigned char *ri_key_out, unsigned char *ri_iv_out);

typedef struct IrStreamOptions {
    const char *host_address;
    const char *host_name;
    const char *server_app_version;
    const char *server_gfe_version;
    const char *rtsp_session_url;
    const char *video_gpu;
    int server_codec_mode_support;
    int width;
    int height;
    int fps;
    int bitrate_kbps;
    int audio_config;           // 0=stereo, 1=5.1, 2=7.1
    int enable_audio;           // 1=audio enabled (default), 0=muted
    int video_decoder;          // 0=auto, 1=software, 2=hardware
    int video_codec;            // 0=auto, 1=H.264, 2=HEVC, 3=AV1
    int display_mode;           // 0=fullscreen, 1=windowed, 2=borderless
    int capture_sys_keys;       // 0=never, 1=fullscreen, 2=always
    int vsync;
    int absolute_mouse;
    int touch_trackpad;
    int swap_mouse_buttons;
    int reverse_scroll;
    int allow_gamepad;
    int swap_face_buttons;
    int force_gamepad_one;
    int gamepad_mouse;
    int background_gamepad;
    int show_connection_info;
    int show_config_warnings;
    int keep_awake;
    int streaming_remotely;     // 0=local, 1=remote, 2=auto
    int is_relay;               // 0=Direct (green), 1=Relay (amber)
    int port_offset;            // Local loopback tunnel port offset (0 or +10000..)
    uint64_t parent_hwnd;       // Non-zero = embed as WS_CHILD inside iRemote Tauri window
    int view_x;
    int view_y;
    int view_w;
    int view_h;
    int game_mode;              // 1 = PC Game Mode (low-latency 4:2:0, no vsync, no sharpen)
    int hdr_enabled;            // 1 = Host VDD HDR10 enabled -> negotiate 10-bit PQ when Client display supports HDR10
    unsigned char ri_key[16];
    unsigned char ri_iv[16];
    IrEventCallback event_cb;
    IrRenegotiateCallback renegotiate_cb;
} IrStreamOptions;

static IrStreamOptions g_opts;
static _Atomic bool g_stop_requested = false;
static _Atomic bool g_sdl_ready = false;
static _Atomic bool g_conn_terminated = false;
static volatile int g_term_error = 0;
static uint32_t g_ev_frame_ready = 0;
static uint32_t g_ev_conn_ended = 0;
static uint32_t g_ev_hud_refresh = 0;
static uint32_t g_ev_ctrl_cmd = 0;
static uint32_t g_ev_utf8_text = 0;
static uint32_t g_ev_hook_kb = 0;

// Telemetry & live file-transfer banner state for HUD overlay
static _Atomic bool g_show_hud = false;
static _Atomic bool g_conn_poor = false;
static char g_xfer_banner[256] = "";
static bool g_xfer_is_err = false;
static bool g_xfer_cancellable = false;
static RECT g_xfer_cancel_rect = {0, 0, 0, 0};
static bool g_swallow_cancel_up = false;
#ifdef _WIN32
static SRWLOCK g_xfer_lock = SRWLOCK_INIT;
static SRWLOCK g_codec_lock = SRWLOCK_INIT;
#define XFER_LOCK()    AcquireSRWLockExclusive(&g_xfer_lock)
#define XFER_UNLOCK()  ReleaseSRWLockExclusive(&g_xfer_lock)
#define CODEC_LOCK()   AcquireSRWLockExclusive(&g_codec_lock)
#define CODEC_UNLOCK() ReleaseSRWLockExclusive(&g_codec_lock)
#else
#define XFER_LOCK()    ((void)0)
#define XFER_UNLOCK()  ((void)0)
#define CODEC_LOCK()   ((void)0)
#define CODEC_UNLOCK() ((void)0)
#endif
static char g_active_codec_name[24] = "H.264";
static uint64_t g_stat_window_start_ns = 0;
static uint64_t g_last_log_stats_ns = 0;
static uint64_t g_stat_bytes_acc = 0;
static uint32_t g_stat_rx_frames_acc = 0;
static uint32_t g_stat_ren_frames_acc = 0;
static uint64_t g_stat_dec_us_acc = 0;
static uint32_t g_stat_dec_cnt_acc = 0;
static float g_hud_fps = 0.0f;
static float g_hud_mbps = 0.0f;
static float g_hud_dec_ms = 0.0f;
static uint32_t g_hud_rtt_ms = 0;
static _Atomic int g_host_cpu_pct = -1;
static _Atomic int g_host_ram_pct = -1;
static _Atomic bool g_hud_dirty = true;
static _Atomic bool g_renegotiating = false;
static _Atomic bool g_suppress_conn_term = false;

// Session-only Stream Toolbar & Toast state (100% ephemeral, never persisted to Settings)
static _Atomic bool g_tb_expanded = false;
static _Atomic bool g_tb_bitrate_open = false;
static _Atomic bool g_tb_dirty = true;
static _Atomic int g_tb_session_dm = 1;       // 0=fullscreen, 1=windowed, 2=borderless
static _Atomic int g_tb_session_vsync = 1;    // user session vsync (remembered when toggling game mode)
static _Atomic int g_tb_session_gm = 0;       // session game mode
static _Atomic bool g_audio_enabled = true;   // session audio mute/unmute (isolated from Settings)
static _Atomic int g_tb_bitrate_mbps = 20;    // applied session bitrate
static _Atomic int g_tb_bitrate_draft = 20;   // slider draft while open
static _Atomic int g_tb_hover_id = 0;         // 0=none, 1=handle, 2=collapse, 3=gm, 4=br, 5..7=dm, 8=vsync, 9=hud, 10=exit, 11=apply, 12..16=preset, 17=slider, 18=audio
static bool g_tb_dragging_slider = false;
static bool g_tb_mouse_over = false;
static bool g_tb_paused_rel_mouse = false;
static bool g_swallow_tb_up = false;
static uint64_t g_tb_last_interact_ns = 0;
static bool g_reconfig_requested = false;
static int g_reconfig_bitrate_kbps = 20000;
static int g_reconfig_game_mode = 0;
static _Atomic bool g_hk_toggle_gm_req = false;
static _Atomic bool g_hk_alt_g_held = false;

// Cross-process IME / EVKey / UniKey Unicode bridge state (Win32 main thread only)
static bool g_expect_packet_char = false;
static uint16_t g_pending_hi_surrogate = 0;

// High-speed mouse pacing state (main thread only)
static bool g_pend_abs = false;
static float g_pend_abs_x = 0.0f, g_pend_abs_y = 0.0f;
static bool g_pend_rel = false;
static float g_pend_rel_dx = 0.0f, g_pend_rel_dy = 0.0f;
static uint64_t g_last_mouse_flush_ns = 0;
static float g_scroll_rem_x = 0.0f;
static float g_scroll_rem_y = 0.0f;
static uint8_t g_held_mouse_mask = 0; // bit0=L, bit1=R, bit2=M, bit3=X1, bit4=X2

// Toast state (guarded by g_tb_lock)
static wchar_t g_toast_text[128] = L"";
static uint64_t g_toast_until_ns = 0;
static _Atomic bool g_toast_dirty = false;

// Cursor & input state (single lowest-latency cursor + touch + gamepad mouse)
static bool g_window_focused = true;
static bool g_mouse_inside = true;
static bool g_cursor_hidden = false;
static bool g_gp_mouse_active = false;
static uint64_t g_gp_start_down_ns = 0;
static bool g_gp_start_toggled = false;
static bool g_gp_lbtn_down = false;
static bool g_gp_rbtn_down = false;
static uint64_t g_last_gp_tick_ns = 0;
static int g_touch_fingers = 0;
static uint64_t g_touch_down_ns = 0;
static float g_touch_moved_px = 0.0f;
static bool g_touch_two_finger = false;
static float g_rel_rem_x = 0.0f;
static float g_rel_rem_y = 0.0f;
static bool g_held_vk[256] = {false};
static bool g_swallow_hk_m_up = false;
static bool g_swallow_hk_f_up = false;
static bool g_swallow_hk_s_up = false;
static bool g_swallow_hk_g_up = false;
static _Atomic bool g_exclusive_fs = false;

// Video decoder state & hardware-adaptive capabilities
static AVCodecContext *g_vctx = NULL;
static AVBufferRef *g_hw_dev_ctx = NULL;
static AVPacket *g_vpkt = NULL;
static AVFrame *g_vframe = NULL;
static struct SwsContext *g_sws = NULL;
static uint8_t *g_packet_buf = NULL;
static int g_packet_buf_cap = 0;
static bool g_using_hw = false;
static bool g_hw_cap_h264 = true;
static bool g_hw_cap_hevc = true;
static bool g_hw_cap_av1 = false;
static bool g_hw_cap_hevc_444 = false;
static bool g_hw_cap_hevc_10bit = false;
static bool g_hw_cap_av1_10bit = false;
static bool g_display_hdr10 = false;
static _Atomic bool g_hdr_active = false;
static _Atomic bool g_hdr_pending_apply = false;
static int g_sw_thread_count = 4;
static int g_active_negotiated_fmts = 0;
static int g_video_setup_w = 0;
static int g_video_setup_h = 0;
static enum AVCodecID g_video_setup_cid = AV_CODEC_ID_H264;
static bool g_sw_multithread_upgraded = false;

// Zero-Copy frame handoff between FFmpeg decode thread and main render thread
static SDL_Mutex *g_frame_mutex = NULL;
static AVFrame *g_pending_frame = NULL;
static AVFrame *g_last_frame = NULL;
static bool g_has_pending_frame = false;
static bool g_frame_ev_pending = false;

// Audio decoder state
static OpusMSDecoder *g_opus = NULL;
static SDL_AudioStream *g_audio_stream = NULL;
static int g_audio_channels = 2;
static int g_audio_sample_rate = 48000;
static int g_audio_samples_per_frame = 240;
static int16_t *g_pcm_buf = NULL;

// Window & cached geometry state (updated only on RESIZED / PIXEL_SIZE_CHANGED)
static SDL_Window *g_window = NULL;
static int g_win_w = 1280;
static int g_win_h = 720;
static int g_bb_w = 1280;
static int g_bb_h = 720;
static int g_stream_w = 0;
static int g_stream_h = 0;
static RECT g_video_dst = {0, 0, 1280, 720};
static bool g_relative_mouse = false;
static bool g_is_fullscreen = false;
static SDL_Gamepad *g_gamepads[4] = {NULL, NULL, NULL, NULL};
static SDL_Mutex *g_gamepad_mutex = NULL;

#ifdef _WIN32
#define WM_APP_REFOCUS     (WM_APP + 101)
#define WM_APP_FIRST_FRAME (WM_APP + 102)
static HHOOK g_kb_hook = NULL;
static HWND g_win32_hwnd = NULL;
static HWND g_parent_hwnd = NULL;
static DWORD g_attached_parent_tid = 0;
static _Atomic bool g_tab_active = true;
static _Atomic bool g_first_frame_ready = false;
static _Atomic bool g_child_visible = true;
static volatile bool g_hook_active = false;
static _Atomic bool g_hook_swallowed_vk[256];
static _Atomic bool g_hook_swallowed_local_vk[256];
static _Atomic bool g_os_switching_out = false;
static WNDPROC g_orig_wndproc = NULL;
static bool g_game_timer_active = false;
static bool g_raw_mouse_registered = false;
static bool g_rel_captured = false;
static bool g_rel_clip_active = false;

// Shared geometry lock (render thread writes g_bb_w/g_bb_h/g_stream_w/g_stream_h/g_video_dst; main thread reads for mouse)
static SRWLOCK g_geom_lock = SRWLOCK_INIT;

// Dedicated D3D11 presentation thread (eliminates VSync/Present blocking on the SDL mouse/keyboard loop)
static HANDLE g_render_wake_ev = NULL;
static HANDLE g_render_thread = NULL;
static _Atomic bool g_render_stop = false;
static _Atomic bool g_render_pause_req = false;
static _Atomic bool g_render_paused = false;
static _Atomic bool g_render_need_resize = false;
static _Atomic bool g_render_need_redraw = false;

static void wake_render_thread(bool need_resize, bool need_redraw) {
    if (need_resize) atomic_store(&g_render_need_resize, true);
    if (need_redraw) atomic_store(&g_render_need_redraw, true);
    if (g_render_wake_ev) SetEvent(g_render_wake_ev);
}

static void pause_render_thread_for_renegotiate(void) {
    if (!g_render_thread) return;
    atomic_store(&g_render_paused, false);
    atomic_store(&g_render_pause_req, true);
    if (g_render_wake_ev) SetEvent(g_render_wake_ev);
    for (int i = 0; i < 200; i++) {
        if (atomic_load(&g_render_paused) || atomic_load(&g_render_stop)) break;
        Sleep(2);
    }
}

static void resume_render_thread_after_renegotiate(void) {
    atomic_store(&g_render_pause_req, false);
    atomic_store(&g_render_paused, false);
    if (g_render_wake_ev) SetEvent(g_render_wake_ev);
}

// Thread-safe parent control mailbox (stdin reader -> main SDL/Win32 UI thread)
static SRWLOCK g_ctrl_lock = SRWLOCK_INIT;
static bool g_ctrl_has_bounds = false;
static int g_ctrl_bx = 0, g_ctrl_by = 0, g_ctrl_bw = 1280, g_ctrl_bh = 720;
static bool g_ctrl_has_vis = false;
static int g_ctrl_vis = 1;
static int g_ctrl_focus = 1;
static bool g_ctrl_has_focus_cmd = false;
static int g_ctrl_focus_cmd = 1;
static bool g_ctrl_has_fs = false;
static int g_ctrl_fs = 0;
static bool g_ctrl_has_dm = false;
static int g_ctrl_dm = 1;
static bool g_ctrl_has_cursor_shape = false;
static int g_ctrl_cursor_shape = -1;
static int g_host_cursor_shape = -1; // -1 = unconfirmed/fallback (video cursor), 0 = hidden, 1..13 = standard HW cursor, 255 = custom in video
static HCURSOR g_sys_cursors[14] = { NULL };

static void init_sys_cursors(void) {
    g_sys_cursors[0]  = NULL;
    g_sys_cursors[1]  = LoadCursorW(NULL, IDC_ARROW);
    g_sys_cursors[2]  = LoadCursorW(NULL, IDC_IBEAM);
    g_sys_cursors[3]  = LoadCursorW(NULL, IDC_WAIT);
    g_sys_cursors[4]  = LoadCursorW(NULL, IDC_CROSS);
    g_sys_cursors[5]  = LoadCursorW(NULL, IDC_UPARROW);
    g_sys_cursors[6]  = LoadCursorW(NULL, IDC_SIZENWSE);
    g_sys_cursors[7]  = LoadCursorW(NULL, IDC_SIZENESW);
    g_sys_cursors[8]  = LoadCursorW(NULL, IDC_SIZEWE);
    g_sys_cursors[9]  = LoadCursorW(NULL, IDC_SIZENS);
    g_sys_cursors[10] = LoadCursorW(NULL, IDC_SIZEALL);
    g_sys_cursors[11] = LoadCursorW(NULL, IDC_NO);
    g_sys_cursors[12] = LoadCursorW(NULL, IDC_HAND);
    g_sys_cursors[13] = LoadCursorW(NULL, IDC_APPSTARTING);
}

static bool use_local_hw_cursor(void) {
    return !g_relative_mouse
        && !g_tb_paused_rel_mouse
        && (g_opts.game_mode == 0)
        && (g_opts.absolute_mouse != 0)
        && (g_host_cursor_shape >= 1 && g_host_cursor_shape <= 13);
}

static HCURSOR current_local_hw_cursor(void) {
    if (g_host_cursor_shape >= 1 && g_host_cursor_shape <= 13 && g_sys_cursors[g_host_cursor_shape]) {
        return g_sys_cursors[g_host_cursor_shape];
    }
    return g_sys_cursors[1] ? g_sys_cursors[1] : LoadCursorW(NULL, IDC_ARROW);
}

// Toolbar & Toast D3D11 overlay textures, fonts, and thread-safe hitboxes
static SRWLOCK g_tb_lock = SRWLOCK_INIT;
static ID3D11Texture2D *g_tb_tex = NULL;
static ID3D11ShaderResourceView *g_tb_srv = NULL;
static int g_tb_tex_w = 0, g_tb_tex_h = 0;
static int g_tb_draw_w = 0, g_tb_draw_h = 0;
static HFONT g_tb_font = NULL;
static HFONT g_tb_font_bold = NULL;
static int g_tb_font_px = 0;
static HFONT g_hud_label_font_ss = NULL;
static HFONT g_hud_value_font_ss = NULL;
static int g_hud_font_ss_px = 0;
static wchar_t g_hud_font_face[64] = L"";

static ID3D11Texture2D *g_toast_tex = NULL;
static ID3D11ShaderResourceView *g_toast_srv = NULL;
static int g_toast_tex_w = 0, g_toast_tex_h = 0;
static int g_toast_draw_w = 0, g_toast_draw_h = 0;

typedef struct TbHitboxes {
    RECT overall;
    RECT handle;
    RECT collapse;
    RECT btn_gm;
    RECT btn_br;
    RECT btn_dm[3]; // 0=fullscreen, 1=borderless, 2=windowed
    RECT btn_vsync;
    RECT btn_audio;
    RECT btn_gather;
    RECT btn_hud;
    RECT btn_exit;
    RECT br_slider;
    RECT br_apply;
    RECT br_preset[5];
} TbHitboxes;
static TbHitboxes g_tb_hit;

// Direct3D 11 + DXGI 1.5 Flip-Model Waitable Zero-Copy renderer (shared device with FFmpeg D3D11VA)
static CRITICAL_SECTION g_d3d_cs;
static bool g_d3d_cs_init = false;
static ID3D11Device *g_d3d_dev = NULL;
static ID3D11DeviceContext *g_d3d_ctx = NULL;
static ID3D11VideoDevice *g_video_dev = NULL;
static ID3D11VideoContext *g_video_ctx = NULL;
static IDXGISwapChain1 *g_swapchain = NULL;
static IDXGISwapChain2 *g_swapchain2 = NULL;
static IDXGISwapChain3 *g_swapchain3 = NULL;
static IDXGISwapChain4 *g_swapchain4 = NULL;
static bool g_sc_is_10bit = false;
static bool g_sc_hdr_pq_active = false;
static DXGI_FORMAT g_sc_format = DXGI_FORMAT_B8G8R8A8_UNORM;
static HANDLE g_frame_waitable = NULL;
static UINT g_sc_flags = 0;
static bool g_allow_tearing = false;
static ID3D11RenderTargetView *g_rtv = NULL;
static ID3D11VideoProcessorOutputView *g_vp_out_view = NULL;
static ID3D11VideoProcessorEnumerator *g_vp_enum = NULL;
static ID3D11VideoProcessor *g_vp = NULL;
static int g_vp_in_w = 0;
static int g_vp_in_h = 0;
static int g_vp_out_w = 0;
static int g_vp_out_h = 0;
static bool g_vp_full_range = true;
static int g_vp_colorspace = 0; // 0=BT.709, 1=BT.601, 2=BT.2020
static int g_color_last_path = -1; // 1=shader, 2=vp
static int g_color_last_avfmt = -1;
static int g_color_last_dxgi = -1;
static int g_color_last_cs = -1;
static int g_color_last_rng = -1;

// Unified HLSL Video Shader (NV12 / P010 / AYUV / YUV444P / YUV420P + BT.709 Full Range + Sharp Scaling)
static ID3D11VertexShader *g_vid_vs = NULL;
static ID3D11PixelShader *g_vid_ps = NULL;
static ID3D11InputLayout *g_vid_il = NULL;
static ID3D11Buffer *g_vid_vb = NULL;
static ID3D11Buffer *g_vid_cb = NULL;
static ID3D11SamplerState *g_vid_samp_lin = NULL;
static ID3D11SamplerState *g_vid_samp_pt = NULL;

// Reusable VRAM-copy SRV texture for D3D11VA slices lacking D3D11_BIND_SHADER_RESOURCE
static ID3D11Texture2D *g_hw_srv_tex = NULL;
static ID3D11ShaderResourceView *g_hw_srv0 = NULL;
static ID3D11ShaderResourceView *g_hw_srv1 = NULL;
static DXGI_FORMAT g_hw_srv_fmt = DXGI_FORMAT_UNKNOWN;
static int g_hw_srv_w = 0;
static int g_hw_srv_h = 0;

// Software 3-plane YUV (YUV444P / YUV420P) & 2-plane NV12 shader upload textures
static ID3D11Texture2D *g_sw_p_stg[3] = {NULL, NULL, NULL};
static ID3D11Texture2D *g_sw_p_tex[3] = {NULL, NULL, NULL};
static ID3D11ShaderResourceView *g_sw_p_srv[3] = {NULL, NULL, NULL};
static int g_sw_p_w = 0, g_sw_p_h = 0, g_sw_p_cw = 0, g_sw_p_ch = 0, g_sw_p_planes = 0;

// Cached VideoProcessorInputViews for D3D11VA texture array slices (0-alloc steady state)
#define VP_IN_CACHE_MAX 64
static ID3D11Texture2D *g_vp_in_cache_tex = NULL;
static ID3D11VideoProcessorInputView *g_vp_in_cache[VP_IN_CACHE_MAX];

// Software decode NV12 upload path (single staging->default GPU copy, HW YUV->RGB via VideoProcessor)
static ID3D11Texture2D *g_sw_staging = NULL;
static ID3D11Texture2D *g_sw_default = NULL;
static ID3D11VideoProcessorInputView *g_sw_vp_in_view = NULL;
static int g_sw_tex_w = 0;
static int g_sw_tex_h = 0;

// Crisp Segoe UI HUD overlay (GDI antialiased DIB -> dynamic BGRA texture -> D3D11 quad shader)
static ID3D11VertexShader *g_hud_vs = NULL;
static ID3D11PixelShader *g_hud_ps = NULL;
static ID3D11Buffer *g_hud_color_cb = NULL;
static ID3D11PixelShader *g_hud_blur_ps = NULL;
static ID3D11Buffer *g_hud_blur_cb = NULL;
static ID3D11InputLayout *g_hud_il = NULL;
static ID3D11Buffer *g_hud_vb = NULL;
static ID3D11SamplerState *g_hud_sampler = NULL;
static ID3D11SamplerState *g_hud_lin_sampler = NULL;
static ID3D11BlendState *g_hud_blend = NULL;
static ID3D11RasterizerState *g_hud_rs = NULL;
static ID3D11Texture2D *g_hud_tex = NULL;
static ID3D11ShaderResourceView *g_hud_srv = NULL;
static ID3D11Texture2D *g_hud_bg_tex = NULL;
static ID3D11ShaderResourceView *g_hud_bg_srv = NULL;
static int g_hud_bg_w = 0;
static int g_hud_bg_h = 0;
static bool g_hud_poor_net = false;
static float g_hud_corner_r = 9.0f;
static float g_hud_dpi_scale = 1.0f;
static int g_hud_tex_w = 0;
static int g_hud_tex_h = 0;
static int g_hud_draw_w = 0;
static int g_hud_draw_h = 0;

static void d3d11_lock_cb(void *ctx) {
    EnterCriticalSection((CRITICAL_SECTION *)ctx);
}

static void d3d11_unlock_cb(void *ctx) {
    LeaveCriticalSection((CRITICAL_SECTION *)ctx);
}

void ir_stream_request_stop(void);
static void release_all_held_keys(void);
static bool ir_is_viewport_foreground(void);
static char ir_current_win_modifiers(void);

static void push_hook_kb_event(int vk_idx, bool down, char mods) {
    if (!atomic_load(&g_sdl_ready) || g_ev_hook_kb == 0) return;
    SDL_Event ev;
    SDL_zero(ev);
    ev.type = g_ev_hook_kb;
    // code == 0 means release_all_held_keys(); non-zero encodes (vk_idx | down<<8 | mods<<16 | 1<<24)
    ev.user.code = (Sint32)((vk_idx & 0xFF) | (down ? 0x100 : 0) | (((int)(unsigned char)mods) << 16) | 0x01000000);
    SDL_PushEvent(&ev);
}

static void push_hook_release_all(void) {
    if (!atomic_load(&g_sdl_ready) || g_ev_hook_kb == 0) return;
    SDL_Event ev;
    SDL_zero(ev);
    ev.type = g_ev_hook_kb;
    ev.user.code = 0;
    SDL_PushEvent(&ev);
}

static LRESULT CALLBACK ir_low_level_kb_proc(int nCode, WPARAM wParam, LPARAM lParam) {
    if (nCode != HC_ACTION) {
        return CallNextHookEx(g_kb_hook, nCode, wParam, lParam);
    }

    KBDLLHOOKSTRUCT *kb = (KBDLLHOOKSTRUCT *)lParam;
    bool down = (wParam == WM_KEYDOWN || wParam == WM_SYSKEYDOWN);
    int vk_idx = (int)(kb->vkCode & 0xFF);

    // 1) Symmetric UP handling FIRST — regardless of focus, g_hook_active, or LLKHF_ALTDOWN state:
    //    - If THIS hook swallowed the matching DOWN, ALWAYS release it on Host and swallow UP
    //      (fixes stuck VK_TAB when user releases Alt before Tab or focus changes mid-chord).
    //    - If THIS hook did NOT swallow DOWN, NEVER swallow UP (prevents local OS stuck Tab when Alt+Tabbing into iRemote).
    if (!down) {
        if (kb->vkCode == 'G' || kb->vkCode == VK_LMENU) {
            atomic_store(&g_hk_alt_g_held, false);
        }
        if (atomic_exchange(&g_hook_swallowed_local_vk[vk_idx], false)) {
            return 1;
        }
        if (atomic_exchange(&g_hook_swallowed_vk[vk_idx], false)) {
            char mods = ir_current_win_modifiers();
            if (vk_idx == VK_LWIN || vk_idx == VK_RWIN) {
                mods |= MODIFIER_EXTENDED;
            }
            push_hook_kb_event(vk_idx, false, mods);
            return 1;
        }
        return CallNextHookEx(g_kb_hook, nCode, wParam, lParam);
    }

    bool is_fg = g_win32_hwnd && ir_is_viewport_foreground() && (g_window_focused || GetFocus() == g_win32_hwnd);
    if (is_fg && !g_window_focused && !atomic_load(&g_os_switching_out)) {
        g_window_focused = true;
    }

    if (is_fg) {
        bool lalt = (GetAsyncKeyState(VK_LMENU) & 0x8000) != 0;
        bool ralt = (GetAsyncKeyState(VK_RMENU) & 0x8000) != 0;
        bool alt_down = lalt || ralt || ((kb->flags & LLKHF_ALTDOWN) != 0);
        bool ctrl = (GetAsyncKeyState(VK_CONTROL) & 0x8000) != 0;
        bool shift = (GetAsyncKeyState(VK_SHIFT) & 0x8000) != 0;
        bool win = ((GetAsyncKeyState(VK_LWIN) & 0x8000) != 0) || ((GetAsyncKeyState(VK_RWIN) & 0x8000) != 0);

        // Global disconnect shortcut inside active stream window: Left Alt + Q only (never Shift/Ctrl/Win/RAlt)
        if (kb->vkCode == 'Q' && lalt && !ralt && !ctrl && !shift && !win) {
            atomic_store(&g_hook_swallowed_local_vk[vk_idx], true);
            push_hook_release_all();
            ir_stream_request_stop();
            return 1; // swallow so Host never receives stray Alt+Q
        }

        // Global Game Mode toggle inside active stream window: Left Alt + G only (never Shift/Ctrl/Win/RAlt)
        if (kb->vkCode == 'G' && lalt && !ralt && !ctrl && !shift && !win) {
            atomic_store(&g_hook_swallowed_local_vk[vk_idx], true);
            if (!atomic_exchange(&g_hk_alt_g_held, true)) {
                atomic_store(&g_hk_toggle_gm_req, true);
                if (atomic_load(&g_sdl_ready) && g_ev_hud_refresh != 0) {
                    SDL_Event ev;
                    SDL_zero(ev);
                    ev.type = g_ev_hud_refresh;
                    SDL_PushEvent(&ev);
                }
            }
            return 1; // swallow so Host never receives stray Alt+G
        }

        bool is_win = (vk_idx == VK_LWIN || vk_idx == VK_RWIN);
        bool is_alt_tab = (vk_idx == VK_TAB && alt_down);
        bool is_alt_esc = (vk_idx == VK_ESCAPE && alt_down);

        if (g_hook_active) {
            if (is_win || is_alt_tab || is_alt_esc) {
                char mods = ir_current_win_modifiers();
                if (is_win) {
                    mods |= MODIFIER_META | MODIFIER_EXTENDED;
                }
                atomic_store(&g_hook_swallowed_vk[vk_idx], true);
                push_hook_kb_event(vk_idx, true, mods);
                return 1; // swallow from local Windows shell
            }
        } else if (is_win || is_alt_tab || is_alt_esc) {
            // User is switching away from Windowed iRemote using local OS shortcut (Alt+Tab / Alt+Esc / Win):
            // mark switching-out to drop any racing VK_TAB/VK_ESCAPE DOWN in SDL and defer release_all_held_keys()
            // onto the SDL loop thread so this WH_KEYBOARD_LL callback never blocks on ENet locks.
            atomic_store(&g_os_switching_out, true);
            push_hook_release_all();
            return CallNextHookEx(g_kb_hook, nCode, wParam, lParam);
        } else if (vk_idx != VK_LMENU && vk_idx != VK_RMENU && vk_idx != VK_MENU) {
            atomic_store(&g_os_switching_out, false);
        }
    }
    return CallNextHookEx(g_kb_hook, nCode, wParam, lParam);
}
#endif

static void emit_event(const char *kind, int code, const char *msg) {
    if (g_opts.event_cb) {
        g_opts.event_cb(kind, code, msg ? msg : "");
    }
}

int ir_stream_is_stop_requested(void) {
    return atomic_load(&g_stop_requested) ? 1 : 0;
}

void ir_stream_request_stop(void) {
    atomic_store(&g_stop_requested, true);
    LiInterruptConnection();
    if (atomic_load(&g_sdl_ready)) {
        SDL_Event ev;
        SDL_zero(ev);
        ev.type = SDL_EVENT_QUIT;
        SDL_PushEvent(&ev);
    }
}

void ir_stream_set_transfer_banner(const char *text_utf8, int is_error, int cancellable) {
    XFER_LOCK();
    if (text_utf8 && text_utf8[0]) {
        snprintf(g_xfer_banner, sizeof(g_xfer_banner), "%s", text_utf8);
        g_xfer_is_err = (is_error != 0);
        g_xfer_cancellable = (cancellable != 0) && !g_xfer_is_err;
    } else {
        g_xfer_banner[0] = '\0';
        g_xfer_is_err = false;
        g_xfer_cancellable = false;
    }
    if (!g_xfer_cancellable) {
        g_xfer_cancel_rect.left = 0;
        g_xfer_cancel_rect.top = 0;
        g_xfer_cancel_rect.right = 0;
        g_xfer_cancel_rect.bottom = 0;
    }
    atomic_store(&g_hud_dirty, true);
    XFER_UNLOCK();
#ifdef _WIN32
    wake_render_thread(false, true);
#else
    if (atomic_load(&g_sdl_ready) && g_ev_hud_refresh != 0) {
        SDL_Event ev;
        SDL_zero(ev);
        ev.type = g_ev_hud_refresh;
        SDL_PushEvent(&ev);
    }
#endif
}

static void push_ctrl_cmd_event(void) {
    if (atomic_load(&g_sdl_ready) && g_ev_ctrl_cmd != 0) {
        SDL_Event ev;
        SDL_zero(ev);
        ev.type = g_ev_ctrl_cmd;
        SDL_PushEvent(&ev);
    }
}

void ir_stream_set_bounds(int x, int y, int w, int h) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_ctrl_lock);
    g_ctrl_bx = x;
    g_ctrl_by = y;
    g_ctrl_bw = (w > 16) ? w : 16;
    g_ctrl_bh = (h > 16) ? h : 16;
    g_ctrl_has_bounds = true;
    ReleaseSRWLockExclusive(&g_ctrl_lock);
    push_ctrl_cmd_event();
#else
    (void)x; (void)y; (void)w; (void)h;
#endif
}

void ir_stream_set_visible(int visible, int focus) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_ctrl_lock);
    g_ctrl_vis = (visible != 0) ? 1 : 0;
    g_ctrl_focus = (focus != 0) ? 1 : 0;
    g_ctrl_has_vis = true;
    ReleaseSRWLockExclusive(&g_ctrl_lock);
    push_ctrl_cmd_event();
#else
    (void)visible; (void)focus;
#endif
}

void ir_stream_set_focus(int focused) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_ctrl_lock);
    g_ctrl_focus_cmd = (focused != 0) ? 1 : 0;
    g_ctrl_has_focus_cmd = true;
    ReleaseSRWLockExclusive(&g_ctrl_lock);
    push_ctrl_cmd_event();
#else
    (void)focused;
#endif
}

void ir_stream_set_fullscreen_state(int is_fullscreen) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_ctrl_lock);
    g_ctrl_fs = (is_fullscreen != 0) ? 1 : 0;
    g_ctrl_has_fs = true;
    ReleaseSRWLockExclusive(&g_ctrl_lock);
    push_ctrl_cmd_event();
#else
    (void)is_fullscreen;
#endif
}

void ir_stream_set_display_mode_state(int display_mode) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_ctrl_lock);
    g_ctrl_dm = (display_mode >= 0 && display_mode <= 2) ? display_mode : 1;
    g_ctrl_has_dm = true;
    ReleaseSRWLockExclusive(&g_ctrl_lock);
    push_ctrl_cmd_event();
#else
    (void)display_mode;
#endif
}

void ir_stream_set_host_metrics(int cpu_pct, int ram_pct) {
    int c = (cpu_pct < 0) ? -1 : ((cpu_pct > 100) ? 100 : cpu_pct);
    int r = (ram_pct < 0) ? -1 : ((ram_pct > 100) ? 100 : ram_pct);
    int prev_c = atomic_exchange(&g_host_cpu_pct, c);
    int prev_r = atomic_exchange(&g_host_ram_pct, r);
    if (prev_c != c || prev_r != r) {
        atomic_store(&g_hud_dirty, true);
#ifdef _WIN32
        wake_render_thread(false, true);
#endif
    }
}

void ir_stream_set_cursor_shape(int shape_id) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_ctrl_lock);
    g_ctrl_cursor_shape = shape_id;
    g_ctrl_has_cursor_shape = true;
    ReleaseSRWLockExclusive(&g_ctrl_lock);
    push_ctrl_cmd_event();
#else
    (void)shape_id;
#endif
}

static enum AVPixelFormat get_hw_format(AVCodecContext *ctx, const enum AVPixelFormat *pix_fmts) {
    (void)ctx;
    for (const enum AVPixelFormat *p = pix_fmts; *p != AV_PIX_FMT_NONE; p++) {
        if (*p == AV_PIX_FMT_D3D11) {
            return *p;
        }
    }
    return pix_fmts[0];
}

// ==================== D3D11 ZERO-COPY VIDEO & HUD RENDERER ====================

#ifdef _WIN32
static void release_vp_in_cache(void) {
    for (int i = 0; i < VP_IN_CACHE_MAX; i++) {
        if (g_vp_in_cache[i]) {
            ID3D11VideoProcessorInputView_Release(g_vp_in_cache[i]);
            g_vp_in_cache[i] = NULL;
        }
    }
    g_vp_in_cache_tex = NULL;
}

static void release_sw_textures(void) {
    if (g_sw_vp_in_view) { ID3D11VideoProcessorInputView_Release(g_sw_vp_in_view); g_sw_vp_in_view = NULL; }
    if (g_sw_default) { ID3D11Texture2D_Release(g_sw_default); g_sw_default = NULL; }
    if (g_sw_staging) { ID3D11Texture2D_Release(g_sw_staging); g_sw_staging = NULL; }
    g_sw_tex_w = 0;
    g_sw_tex_h = 0;
}

static void release_vp_pipeline(void) {
    release_vp_in_cache();
    if (g_sw_vp_in_view) { ID3D11VideoProcessorInputView_Release(g_sw_vp_in_view); g_sw_vp_in_view = NULL; }
    if (g_vp_out_view) { ID3D11VideoProcessorOutputView_Release(g_vp_out_view); g_vp_out_view = NULL; }
    if (g_vp) { ID3D11VideoProcessor_Release(g_vp); g_vp = NULL; }
    if (g_vp_enum) { ID3D11VideoProcessorEnumerator_Release(g_vp_enum); g_vp_enum = NULL; }
    g_vp_in_w = 0;
    g_vp_in_h = 0;
    g_vp_out_w = 0;
    g_vp_out_h = 0;
}

static void compute_video_dst(void) {
    int rw = (g_bb_w > 0) ? g_bb_w : 1280;
    int rh = (g_bb_h > 0) ? g_bb_h : 720;
    int sw = (g_stream_w > 0) ? g_stream_w : (g_opts.width > 0 ? g_opts.width : 1920);
    int sh = (g_stream_h > 0) ? g_stream_h : (g_opts.height > 0 ? g_opts.height : 1080);

    double src_aspect = (double)sw / (double)sh;
    double dst_aspect = (double)rw / (double)rh;
    int vw, vh, vx, vy;
    if (dst_aspect > src_aspect) {
        vh = rh;
        vw = (int)(vh * src_aspect + 0.5);
        vx = (rw - vw) / 2;
        vy = 0;
        // Snap hairline <= 6px pillarbox slivers flush to viewport edges (eliminates 1-3px black border artifacts)
        if (rw - vw <= 6) {
            vw = rw;
            vx = 0;
        }
    } else {
        vw = rw;
        vh = (int)(vw / src_aspect + 0.5);
        vx = 0;
        vy = (rh - vh) / 2;
        // Snap hairline <= 6px letterbox slivers flush to viewport edges
        if (rh - vh <= 6) {
            vh = rh;
            vy = 0;
        }
    }
    if (vw < 1) vw = 1;
    if (vh < 1) vh = 1;
    AcquireSRWLockExclusive(&g_geom_lock);
    g_video_dst.left = vx;
    g_video_dst.top = vy;
    g_video_dst.right = vx + vw;
    g_video_dst.bottom = vy + vh;
    ReleaseSRWLockExclusive(&g_geom_lock);
}

static bool create_backbuffer_rtv(void) {
    ID3D11Texture2D *bb = NULL;
    HRESULT hr = IDXGISwapChain1_GetBuffer(g_swapchain, 0, &IID_ID3D11Texture2D, (void **)&bb);
    if (FAILED(hr) || !bb) return false;
    D3D11_TEXTURE2D_DESC desc;
    ID3D11Texture2D_GetDesc(bb, &desc);
    AcquireSRWLockExclusive(&g_geom_lock);
    g_bb_w = (int)desc.Width;
    g_bb_h = (int)desc.Height;
    ReleaseSRWLockExclusive(&g_geom_lock);
    hr = ID3D11Device_CreateRenderTargetView(g_d3d_dev, (ID3D11Resource *)bb, NULL, &g_rtv);
    ID3D11Texture2D_Release(bb);
    compute_video_dst();
    return SUCCEEDED(hr);
}

static bool ensure_video_processor(int in_w, int in_h) {
    if (!g_video_dev || !g_video_ctx || !g_swapchain) return false;
    if (g_vp && g_vp_enum && g_vp_out_view &&
        g_vp_in_w == in_w && g_vp_in_h == in_h &&
        g_vp_out_w == g_bb_w && g_vp_out_h == g_bb_h) {
        return true;
    }

    release_vp_pipeline();

    D3D11_VIDEO_PROCESSOR_CONTENT_DESC cdesc;
    ZeroMemory(&cdesc, sizeof(cdesc));
    cdesc.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
    cdesc.InputFrameRate.Numerator = (UINT)(g_opts.fps > 0 ? g_opts.fps : 60);
    cdesc.InputFrameRate.Denominator = 1;
    cdesc.InputWidth = (UINT)in_w;
    cdesc.InputHeight = (UINT)in_h;
    cdesc.OutputFrameRate.Numerator = cdesc.InputFrameRate.Numerator;
    cdesc.OutputFrameRate.Denominator = 1;
    cdesc.OutputWidth = (UINT)g_bb_w;
    cdesc.OutputHeight = (UINT)g_bb_h;
    cdesc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;

    HRESULT hr = ID3D11VideoDevice_CreateVideoProcessorEnumerator(g_video_dev, &cdesc, &g_vp_enum);
    if (FAILED(hr) || !g_vp_enum) return false;

    hr = ID3D11VideoDevice_CreateVideoProcessor(g_video_dev, g_vp_enum, 0, &g_vp);
    if (FAILED(hr) || !g_vp) {
        release_vp_pipeline();
        return false;
    }

    // Disable automatic post-processing filters to guarantee minimum GPU latency
    ID3D11VideoContext_VideoProcessorSetStreamAutoProcessingMode(g_video_ctx, g_vp, 0, FALSE);

    ID3D11VideoContext1 *vc1 = NULL;
    if (SUCCEEDED(ID3D11VideoContext_QueryInterface(g_video_ctx, &IID_ID3D11VideoContext1, (void **)&vc1)) && vc1) {
        DXGI_COLOR_SPACE_TYPE in_dxgi = DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709;
        if (g_vp_colorspace == 1) {
            in_dxgi = g_vp_full_range ? DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601 : DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601;
        } else if (g_vp_colorspace == 2) {
            in_dxgi = g_vp_full_range ? DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P2020 : DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020;
        } else {
            in_dxgi = g_vp_full_range ? DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709 : DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
        }
        ID3D11VideoContext1_VideoProcessorSetStreamColorSpace1(vc1, g_vp, 0, in_dxgi);
        ID3D11VideoContext1_VideoProcessorSetOutputColorSpace1(vc1, g_vp, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        ID3D11VideoContext1_Release(vc1);
    } else {
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE in_cs;
        ZeroMemory(&in_cs, sizeof(in_cs));
        in_cs.Usage = 0;         // playback
        in_cs.RGB_Range = 0;     // full RGB
        in_cs.YCbCr_Matrix = (g_vp_colorspace == 1) ? 0 : 1; // 0=BT.601, 1=BT.709
        in_cs.YCbCr_xvYCC = 0;
        in_cs.Nominal_Range = g_vp_full_range
            ? D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255
            : D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235;
        ID3D11VideoContext_VideoProcessorSetStreamColorSpace(g_video_ctx, g_vp, 0, &in_cs);

        D3D11_VIDEO_PROCESSOR_COLOR_SPACE out_cs;
        ZeroMemory(&out_cs, sizeof(out_cs));
        out_cs.RGB_Range = 0;    // 0..255 full RGB output
        out_cs.YCbCr_Matrix = 1;
        out_cs.Nominal_Range = D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255;
        ID3D11VideoContext_VideoProcessorSetOutputColorSpace(g_video_ctx, g_vp, &out_cs);
    }

    ID3D11Texture2D *bb = NULL;
    hr = IDXGISwapChain1_GetBuffer(g_swapchain, 0, &IID_ID3D11Texture2D, (void **)&bb);
    if (FAILED(hr) || !bb) {
        release_vp_pipeline();
        return false;
    }
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC ovd;
    ZeroMemory(&ovd, sizeof(ovd));
    ovd.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
    ovd.Texture2D.MipSlice = 0;
    hr = ID3D11VideoDevice_CreateVideoProcessorOutputView(g_video_dev, (ID3D11Resource *)bb, g_vp_enum, &ovd, &g_vp_out_view);
    ID3D11Texture2D_Release(bb);
    if (FAILED(hr) || !g_vp_out_view) {
        release_vp_pipeline();
        return false;
    }

    g_vp_in_w = in_w;
    g_vp_in_h = in_h;
    g_vp_out_w = g_bb_w;
    g_vp_out_h = g_bb_h;
    return true;
}

typedef struct HudVertex {
    float x, y;
    float u, v;
} HudVertex;

typedef struct HudColorCBData {
    uint32_t sc_hdr_pq;
    float sdr_white_nits;
    float pad0;
    float pad1;
} HudColorCBData;

static const char *HUD_HLSL_SRC =
    "cbuffer HudColorCB : register(b0) {\n"
    "    uint sc_hdr_pq;\n"
    "    float sdr_white_nits;\n"
    "    float pad0;\n"
    "    float pad1;\n"
    "};\n"
    "struct VSIn { float2 pos : POSITION; float2 uv : TEXCOORD0; };\n"
    "struct PSIn { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };\n"
    "Texture2D hudTex : register(t0);\n"
    "SamplerState hudSamp : register(s0);\n"
    "float3 srgb_to_linear_hud(float3 c) {\n"
    "    c = saturate(c);\n"
    "    return (c <= 0.04045f) ? (c / 12.92f) : pow((c + 0.055f) / 1.055f, 2.4f);\n"
    "}\n"
    "float3 linear_to_pq_hud(float3 lin_nits) {\n"
    "    float3 y = saturate(lin_nits / 10000.0f);\n"
    "    float3 ym1 = pow(max(y, 0.0f), 0.1593017578125f);\n"
    "    return pow((0.8359375f + 18.8515625f * ym1) / (1.0f + 18.6875f * ym1), 78.84375f);\n"
    "}\n"
    "PSIn vs_main(VSIn i) {\n"
    "    PSIn o;\n"
    "    o.pos = float4(i.pos, 0.0f, 1.0f);\n"
    "    o.uv = i.uv;\n"
    "    return o;\n"
    "}\n"
    "float4 ps_main(PSIn i) : SV_TARGET {\n"
    "    float4 c = hudTex.Sample(hudSamp, i.uv);\n"
    "    if (sc_hdr_pq != 0u) {\n"
    "        float3 lin709 = srgb_to_linear_hud(c.rgb);\n"
    "        float3 lin2020 = float3(\n"
    "            dot(lin709, float3(0.627404f, 0.329283f, 0.043313f)),\n"
    "            dot(lin709, float3(0.069097f, 0.919540f, 0.011362f)),\n"
    "            dot(lin709, float3(0.016391f, 0.088013f, 0.895595f))\n"
    "        );\n"
    "        c.rgb = linear_to_pq_hud(lin2020 * sdr_white_nits);\n"
    "    }\n"
    "    return c;\n"
    "}\n";

typedef struct HudBlurCBData {
    float hud_w;
    float hud_h;
    float bg_ox;
    float bg_oy;
    float inv_bg_w;
    float inv_bg_h;
    float bg_uv_max_x;
    float bg_uv_max_y;
    float corner_r;
    float blur_r;
    float tint_a;
    float pad0;
    float tint_r;
    float tint_g;
    float tint_b;
    float pad1;
} HudBlurCBData;

static const char *HUD_BLUR_HLSL_SRC =
    "cbuffer HudBlurCB : register(b0) {\n"
    "    float2 hud_size;\n"
    "    float2 bg_origin;\n"
    "    float2 inv_bg_tex;\n"
    "    float2 bg_uv_max;\n"
    "    float  corner_r;\n"
    "    float  blur_r;\n"
    "    float  tint_a;\n"
    "    float  pad0;\n"
    "    float3 tint_rgb;\n"
    "    float  pad1;\n"
    "};\n"
    "struct PSIn { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };\n"
    "Texture2D bgTex : register(t0);\n"
    "SamplerState bgSamp : register(s0);\n"
    "float3 samp_bg(float2 base_uv, float2 off_px) {\n"
    "    float2 uv = clamp(base_uv + off_px * inv_bg_tex, 0.5f * inv_bg_tex, bg_uv_max);\n"
    "    return bgTex.Sample(bgSamp, uv).rgb;\n"
    "}\n"
    "float4 ps_hud_blur(PSIn i) : SV_TARGET {\n"
    "    float2 local_px = i.uv * hud_size;\n"
    "    float2 half_sz = hud_size * 0.5f;\n"
    "    float2 p = abs(local_px - half_sz) - (half_sz - corner_r);\n"
    "    float d = length(max(p, 0.0f)) + min(max(p.x, p.y), 0.0f) - corner_r;\n"
    "    float cov = saturate(0.5f - d);\n"
    "    if (cov <= 0.001f) discard;\n"
    "    float2 base_uv = (bg_origin + local_px) * inv_bg_tex;\n"
    "    float3 acc = samp_bg(base_uv, float2(0.0f, 0.0f)) * 0.14f;\n"
    "    float r1 = blur_r * 0.42f;\n"
    "    float r2 = blur_r * 0.90f;\n"
    "    float r3 = blur_r * 1.38f;\n"
    "    float3 s1 = 0.0f;\n"
    "    s1 += samp_bg(base_uv, float2( r1,       0.0f));\n"
    "    s1 += samp_bg(base_uv, float2(-r1,       0.0f));\n"
    "    s1 += samp_bg(base_uv, float2( 0.0f,     r1  ));\n"
    "    s1 += samp_bg(base_uv, float2( 0.0f,    -r1  ));\n"
    "    s1 += samp_bg(base_uv, float2( r1*0.707f,  r1*0.707f));\n"
    "    s1 += samp_bg(base_uv, float2(-r1*0.707f,  r1*0.707f));\n"
    "    s1 += samp_bg(base_uv, float2( r1*0.707f, -r1*0.707f));\n"
    "    s1 += samp_bg(base_uv, float2(-r1*0.707f, -r1*0.707f));\n"
    "    acc += s1 * (0.38f / 8.0f);\n"
    "    float3 s2 = 0.0f;\n"
    "    s2 += samp_bg(base_uv, float2( r2,         0.0f));\n"
    "    s2 += samp_bg(base_uv, float2(-r2,         0.0f));\n"
    "    s2 += samp_bg(base_uv, float2( 0.0f,       r2  ));\n"
    "    s2 += samp_bg(base_uv, float2( 0.0f,      -r2  ));\n"
    "    s2 += samp_bg(base_uv, float2( r2*0.866f,  r2*0.5f));\n"
    "    s2 += samp_bg(base_uv, float2(-r2*0.866f,  r2*0.5f));\n"
    "    s2 += samp_bg(base_uv, float2( r2*0.866f, -r2*0.5f));\n"
    "    s2 += samp_bg(base_uv, float2(-r2*0.866f, -r2*0.5f));\n"
    "    s2 += samp_bg(base_uv, float2( r2*0.5f,    r2*0.866f));\n"
    "    s2 += samp_bg(base_uv, float2(-r2*0.5f,    r2*0.866f));\n"
    "    s2 += samp_bg(base_uv, float2( r2*0.5f,   -r2*0.866f));\n"
    "    s2 += samp_bg(base_uv, float2(-r2*0.5f,   -r2*0.866f));\n"
    "    acc += s2 * (0.36f / 12.0f);\n"
    "    float3 s3 = 0.0f;\n"
    "    s3 += samp_bg(base_uv, float2( r3*0.707f,  r3*0.707f));\n"
    "    s3 += samp_bg(base_uv, float2(-r3*0.707f,  r3*0.707f));\n"
    "    s3 += samp_bg(base_uv, float2( r3*0.707f, -r3*0.707f));\n"
    "    s3 += samp_bg(base_uv, float2(-r3*0.707f, -r3*0.707f));\n"
    "    acc += s3 * (0.12f / 4.0f);\n"
    "    float luma = dot(acc, float3(0.2126f, 0.7152f, 0.0722f));\n"
    "    float3 sat_bg = saturate(lerp(luma.xxx, acc, 1.32f));\n"
    "    float3 out_rgb = lerp(sat_bg, tint_rgb, tint_a);\n"
    "    return float4(out_rgb, cov);\n"
    "}\n";

static bool init_hud_shader(void) {
    ID3DBlob *vs_blob = NULL, *ps_blob = NULL, *err = NULL;
    HRESULT hr = D3DCompile(HUD_HLSL_SRC, strlen(HUD_HLSL_SRC), NULL, NULL, NULL,
                            "vs_main", "vs_4_0", 0, 0, &vs_blob, &err);
    if (err) { ID3D10Blob_Release(err); err = NULL; }
    if (FAILED(hr) || !vs_blob) return false;

    hr = D3DCompile(HUD_HLSL_SRC, strlen(HUD_HLSL_SRC), NULL, NULL, NULL,
                    "ps_main", "ps_4_0", 0, 0, &ps_blob, &err);
    if (err) { ID3D10Blob_Release(err); err = NULL; }
    if (FAILED(hr) || !ps_blob) {
        ID3D10Blob_Release(vs_blob);
        return false;
    }

    hr = ID3D11Device_CreateVertexShader(g_d3d_dev, ID3D10Blob_GetBufferPointer(vs_blob),
                                         ID3D10Blob_GetBufferSize(vs_blob), NULL, &g_hud_vs);
    if (SUCCEEDED(hr)) {
        hr = ID3D11Device_CreatePixelShader(g_d3d_dev, ID3D10Blob_GetBufferPointer(ps_blob),
                                            ID3D10Blob_GetBufferSize(ps_blob), NULL, &g_hud_ps);
    }
    if (SUCCEEDED(hr)) {
        D3D11_INPUT_ELEMENT_DESC ied[2] = {
            { "POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0 },
            { "TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 8, D3D11_INPUT_PER_VERTEX_DATA, 0 },
        };
        hr = ID3D11Device_CreateInputLayout(g_d3d_dev, ied, 2,
                                            ID3D10Blob_GetBufferPointer(vs_blob),
                                            ID3D10Blob_GetBufferSize(vs_blob), &g_hud_il);
    }
    ID3D10Blob_Release(vs_blob);
    ID3D10Blob_Release(ps_blob);
    if (FAILED(hr)) goto hud_fail;

    D3D11_BUFFER_DESC vbd;
    ZeroMemory(&vbd, sizeof(vbd));
    vbd.ByteWidth = sizeof(HudVertex) * 4;
    vbd.Usage = D3D11_USAGE_DYNAMIC;
    vbd.BindFlags = D3D11_BIND_VERTEX_BUFFER;
    vbd.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    if (FAILED(ID3D11Device_CreateBuffer(g_d3d_dev, &vbd, NULL, &g_hud_vb))) goto hud_fail;

    D3D11_BUFFER_DESC hcbd;
    ZeroMemory(&hcbd, sizeof(hcbd));
    hcbd.ByteWidth = sizeof(HudColorCBData);
    hcbd.Usage = D3D11_USAGE_DYNAMIC;
    hcbd.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    hcbd.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    if (FAILED(ID3D11Device_CreateBuffer(g_d3d_dev, &hcbd, NULL, &g_hud_color_cb))) goto hud_fail;

    D3D11_SAMPLER_DESC sd;
    ZeroMemory(&sd, sizeof(sd));
    sd.Filter = D3D11_FILTER_MIN_MAG_MIP_POINT;
    sd.AddressU = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.AddressV = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.ComparisonFunc = D3D11_COMPARISON_NEVER;
    if (FAILED(ID3D11Device_CreateSamplerState(g_d3d_dev, &sd, &g_hud_sampler))) goto hud_fail;

    D3D11_BLEND_DESC bd;
    ZeroMemory(&bd, sizeof(bd));
    bd.RenderTarget[0].BlendEnable = TRUE;
    bd.RenderTarget[0].SrcBlend = D3D11_BLEND_SRC_ALPHA;
    bd.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
    bd.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    bd.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    bd.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
    bd.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    bd.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL;
    if (FAILED(ID3D11Device_CreateBlendState(g_d3d_dev, &bd, &g_hud_blend))) goto hud_fail;

    D3D11_RASTERIZER_DESC rd;
    ZeroMemory(&rd, sizeof(rd));
    rd.FillMode = D3D11_FILL_SOLID;
    rd.CullMode = D3D11_CULL_NONE;
    rd.DepthClipEnable = TRUE;
    if (FAILED(ID3D11Device_CreateRasterizerState(g_d3d_dev, &rd, &g_hud_rs))) goto hud_fail;

    // Optional real-time GPU backdrop blur pass for 30% borderless frosted-glass HUD
    ID3DBlob *blur_blob = NULL;
    hr = D3DCompile(HUD_BLUR_HLSL_SRC, strlen(HUD_BLUR_HLSL_SRC), NULL, NULL, NULL,
                    "ps_hud_blur", "ps_4_0", 0, 0, &blur_blob, &err);
    if (err) { ID3D10Blob_Release(err); err = NULL; }
    if (SUCCEEDED(hr) && blur_blob) {
        if (SUCCEEDED(ID3D11Device_CreatePixelShader(g_d3d_dev, ID3D10Blob_GetBufferPointer(blur_blob),
                                                     ID3D10Blob_GetBufferSize(blur_blob), NULL, &g_hud_blur_ps))) {
            D3D11_BUFFER_DESC cbd;
            ZeroMemory(&cbd, sizeof(cbd));
            cbd.ByteWidth = sizeof(HudBlurCBData);
            cbd.Usage = D3D11_USAGE_DYNAMIC;
            cbd.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
            cbd.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
            D3D11_SAMPLER_DESC lsd;
            ZeroMemory(&lsd, sizeof(lsd));
            lsd.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
            lsd.AddressU = D3D11_TEXTURE_ADDRESS_CLAMP;
            lsd.AddressV = D3D11_TEXTURE_ADDRESS_CLAMP;
            lsd.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
            lsd.ComparisonFunc = D3D11_COMPARISON_NEVER;
            if (FAILED(ID3D11Device_CreateBuffer(g_d3d_dev, &cbd, NULL, &g_hud_blur_cb)) ||
                FAILED(ID3D11Device_CreateSamplerState(g_d3d_dev, &lsd, &g_hud_lin_sampler))) {
                if (g_hud_lin_sampler) { ID3D11SamplerState_Release(g_hud_lin_sampler); g_hud_lin_sampler = NULL; }
                if (g_hud_blur_cb) { ID3D11Buffer_Release(g_hud_blur_cb); g_hud_blur_cb = NULL; }
                if (g_hud_blur_ps) { ID3D11PixelShader_Release(g_hud_blur_ps); g_hud_blur_ps = NULL; }
            }
        }
        ID3D10Blob_Release(blur_blob);
    }

    return true;

hud_fail:
    if (g_hud_lin_sampler) { ID3D11SamplerState_Release(g_hud_lin_sampler); g_hud_lin_sampler = NULL; }
    if (g_hud_blur_cb) { ID3D11Buffer_Release(g_hud_blur_cb); g_hud_blur_cb = NULL; }
    if (g_hud_blur_ps) { ID3D11PixelShader_Release(g_hud_blur_ps); g_hud_blur_ps = NULL; }
    if (g_hud_rs) { ID3D11RasterizerState_Release(g_hud_rs); g_hud_rs = NULL; }
    if (g_hud_blend) { ID3D11BlendState_Release(g_hud_blend); g_hud_blend = NULL; }
    if (g_hud_sampler) { ID3D11SamplerState_Release(g_hud_sampler); g_hud_sampler = NULL; }
    if (g_hud_vb) { ID3D11Buffer_Release(g_hud_vb); g_hud_vb = NULL; }
    if (g_hud_il) { ID3D11InputLayout_Release(g_hud_il); g_hud_il = NULL; }
    if (g_hud_color_cb) { ID3D11Buffer_Release(g_hud_color_cb); g_hud_color_cb = NULL; }
    if (g_hud_ps) { ID3D11PixelShader_Release(g_hud_ps); g_hud_ps = NULL; }
    if (g_hud_vs) { ID3D11VertexShader_Release(g_hud_vs); g_hud_vs = NULL; }
    return false;
}

typedef struct VideoCBData {
    float src_w;
    float src_h;
    float dst_w;
    float dst_h;
    float tex_w;
    float tex_h;
    float sharpen_strength; // 0.0..1.0 calibrated with configured bitrate & game_mode
    float kr;
    float kb;
    float chroma_bias;
    float luma_offset;
    float luma_scale;
    float chroma_scale;
    float pad0;
    float pad1;
    float pad2;
    uint32_t fmt_mode;      // 0=NV12/P010 (2 planes), 1=3-plane YUV444/420, 2=AYUV packed (R8G8B8A8 SRV: R=V, G=U, B=Y)
    uint32_t full_range;    // 1=0..255, 0=16..235
    uint32_t sharpen_on;    // 1=enable CAS/scaling enhancement
    uint32_t hdr_mode;      // 0=SDR, 1=HDR10 PQ passthrough, 2=HDR10 PQ->SDR tone-map fallback
} VideoCBData;

static const char *VIDEO_HLSL_SRC =
    "cbuffer VideoCB : register(b0) {\n"
    "    float src_w;\n"
    "    float src_h;\n"
    "    float dst_w;\n"
    "    float dst_h;\n"
    "    float tex_w;\n"
    "    float tex_h;\n"
    "    float sharpen_strength;\n"
    "    float kr;\n"
    "    float kb;\n"
    "    float chroma_bias;\n"
    "    float luma_offset;\n"
    "    float luma_scale;\n"
    "    float chroma_scale;\n"
    "    float pad0;\n"
    "    float pad1;\n"
    "    float pad2;\n"
    "    uint fmt_mode;\n"
    "    uint full_range;\n"
    "    uint sharpen_on;\n"
    "    uint hdr_mode;\n"
    "};\n"
    "struct VSIn { float2 pos : POSITION; float2 uv : TEXCOORD0; };\n"
    "struct PSIn { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };\n"
    "Texture2D tex0 : register(t0);\n"
    "Texture2D tex1 : register(t1);\n"
    "Texture2D tex2 : register(t2);\n"
    "SamplerState sampLin : register(s0);\n"
    "PSIn vs_video(VSIn i) {\n"
    "    PSIn o;\n"
    "    o.pos = float4(i.pos, 0.0f, 1.0f);\n"
    "    o.uv = i.uv;\n"
    "    return o;\n"
    "}\n"
    "float3 yuv_to_rgb(float y, float u, float v) {\n"
    "    float y_n = (y - luma_offset) * luma_scale;\n"
    "    float u_n = (u - chroma_bias) * chroma_scale;\n"
    "    float v_n = (v - chroma_bias) * chroma_scale;\n"
    "    float r = y_n + (2.0f - 2.0f * kr) * v_n;\n"
    "    float b = y_n + (2.0f - 2.0f * kb) * u_n;\n"
    "    float g = (y_n - kr * r - kb * b) / (1.0f - kr - kb);\n"
    "    return saturate(float3(r, g, b));\n"
    "}\n"
    "float2 clamp_uv(float2 uv, float2 uv_min, float2 uv_max) {\n"
    "    return clamp(uv, uv_min, uv_max);\n"
    "}\n"
    "float3 sample_rgb(float2 uv) {\n"
    "    if (fmt_mode == 0u) {\n"
    "        float y = tex0.Sample(sampLin, uv).r;\n"
    "        float2 uvv = tex1.Sample(sampLin, uv).rg;\n"
    "        return yuv_to_rgb(y, uvv.x, uvv.y);\n"
    "    } else if (fmt_mode == 1u) {\n"
    "        float y = tex0.Sample(sampLin, uv).r;\n"
    "        float u = tex1.Sample(sampLin, uv).r;\n"
    "        float v = tex2.Sample(sampLin, uv).r;\n"
    "        return yuv_to_rgb(y, u, v);\n"
    "    } else {\n"
    "        // DXGI_FORMAT_AYUV bound via DXGI_FORMAT_R8G8B8A8_UNORM maps R=V, G=U, B=Y, A=A\n"
    "        float4 p = tex0.Sample(sampLin, uv);\n"
    "        return yuv_to_rgb(p.b, p.g, p.r);\n"
    "    }\n"
    "}\n"
    "float3 apply_cas(float3 c, float3 n, float3 s, float3 e, float3 w, float strength) {\n"
    "    float3 mn = min(c, min(min(n, s), min(e, w)));\n"
    "    float3 mx = max(c, max(max(n, s), max(e, w)));\n"
    "    float3 amp = sqrt(saturate(min(mn, 1.0f - mx) / max(mx, 1e-5f)));\n"
    "    float3 w_cas = -amp * (0.185f * saturate(strength));\n"
    "    return saturate((c + (n + s + e + w) * w_cas) / (1.0f + 4.0f * w_cas));\n"
    "}\n"
    "float3 sample_catmull_rom(float2 uv, float2 tex_sz, float2 inv_tex, float2 uv_min, float2 uv_max) {\n"
    "    float2 samplePos = uv * tex_sz;\n"
    "    float2 texPos1 = floor(samplePos - 0.5f) + 0.5f;\n"
    "    float2 f = samplePos - texPos1;\n"
    "    float2 f2 = f * f;\n"
    "    float2 f3 = f2 * f;\n"
    "    float2 w0 = -0.5f * f3 + f2 - 0.5f * f;\n"
    "    float2 w1 =  1.5f * f3 - 2.5f * f2 + 1.0f;\n"
    "    float2 w2 = -1.5f * f3 + 2.0f * f2 + 0.5f * f;\n"
    "    float2 w3 =  0.5f * f3 - 0.5f * f2;\n"
    "    float2 w12 = w1 + w2;\n"
    "    float2 offset12 = w2 / max(w12, 1e-5f);\n"
    "    float2 tp0  = clamp_uv((texPos1 - 1.0f) * inv_tex, uv_min, uv_max);\n"
    "    float2 tp3  = clamp_uv((texPos1 + 2.0f) * inv_tex, uv_min, uv_max);\n"
    "    float2 tp12 = clamp_uv((texPos1 + offset12) * inv_tex, uv_min, uv_max);\n"
    "    float3 res = 0.0f;\n"
    "    res += sample_rgb(float2(tp12.x, tp0.y))  * (w12.x * w0.y);\n"
    "    res += sample_rgb(float2(tp0.x,  tp12.y)) * (w0.x  * w12.y);\n"
    "    res += sample_rgb(float2(tp12.x, tp12.y)) * (w12.x * w12.y);\n"
    "    res += sample_rgb(float2(tp3.x,  tp12.y)) * (w3.x  * w12.y);\n"
    "    res += sample_rgb(float2(tp12.x, tp3.y))  * (w12.x * w3.y);\n"
    "    float wsum = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;\n"
    "    return saturate(res / max(wsum, 1e-5f));\n"
    "}\n"
    "float3 finalize_hdr_output(float3 c) {\n"
    "    if (hdr_mode != 2u) return c;\n"
    "    // Fallback ST.2084 PQ BT.2020 -> SDR BT.709 Reinhard tone-map when rendering HDR frame on SDR display\n"
    "    float3 p = pow(saturate(c), 1.0f / 78.84375f);\n"
    "    float3 num = max(p - 0.8359375f, 0.0f);\n"
    "    float3 den = max(18.8515625f - 18.6875f * p, 1e-5f);\n"
    "    float3 lin2020 = pow(num / den, 1.0f / 0.1593017578125f) * (10000.0f / 203.0f);\n"
    "    float3 lin709 = max(float3(\n"
    "        dot(lin2020, float3( 1.660491f, -0.587641f, -0.072850f)),\n"
    "        dot(lin2020, float3(-0.124550f,  1.132900f, -0.008349f)),\n"
    "        dot(lin2020, float3(-0.018151f, -0.100579f,  1.118730f))\n"
    "    ), 0.0f);\n"
    "    float3 mapped = lin709 / (1.0f + lin709);\n"
    "    return saturate((mapped <= 0.0031308f) ? (mapped * 12.92f) : (1.055f * pow(mapped, 1.0f / 2.4f) - 0.055f));\n"
    "}\n"
    "float4 ps_video(PSIn i) : SV_TARGET {\n"
    "    float2 uv = i.uv;\n"
    "    if (src_w <= 1.0f || src_h <= 1.0f || dst_w <= 1.0f || dst_h <= 1.0f || tex_w <= 1.0f || tex_h <= 1.0f) {\n"
    "        return float4(finalize_hdr_output(sample_rgb(uv)), 1.0f);\n"
    "    }\n"
    "    float2 tex_sz = float2(tex_w, tex_h);\n"
    "    float2 inv_tex = 1.0f / tex_sz;\n"
    "    float2 uv_lim = float2(src_w / tex_w, src_h / tex_h);\n"
    "    float2 uv_min = 0.5f * inv_tex;\n"
    "    float2 uv_max = max(uv_min, uv_lim - 0.5f * inv_tex);\n"
    "    uv = clamp_uv(uv, uv_min, uv_max);\n"
    "    if (dst_w < src_w * 0.985f || dst_h < src_h * 0.985f) {\n"
    "        // Crisp Catmull-Rom downscale (avoids 4-tap box softness on 1440p->1080p/windowed desktop text)\n"
    "        float3 c = sample_catmull_rom(uv, tex_sz, inv_tex, uv_min, uv_max);\n"
    "        if (sharpen_on != 0u && sharpen_strength > 0.01f) {\n"
    "            float2 step = min(uv_lim / float2(dst_w, dst_h), inv_tex * 1.5f);\n"
    "            float3 n = sample_rgb(clamp_uv(uv + float2(0.0f, -step.y), uv_min, uv_max));\n"
    "            float3 s = sample_rgb(clamp_uv(uv + float2(0.0f,  step.y), uv_min, uv_max));\n"
    "            float3 e = sample_rgb(clamp_uv(uv + float2( step.x, 0.0f), uv_min, uv_max));\n"
    "            float3 w = sample_rgb(clamp_uv(uv + float2(-step.x, 0.0f), uv_min, uv_max));\n"
    "            c = apply_cas(c, n, s, e, w, sharpen_strength * 0.85f);\n"
    "        }\n"
    "        return float4(finalize_hdr_output(c), 1.0f);\n"
    "    }\n"
    "    if (dst_w > src_w * 1.015f || dst_h > src_h * 1.015f) {\n"
    "        float3 c = sample_catmull_rom(uv, tex_sz, inv_tex, uv_min, uv_max);\n"
    "        if (sharpen_on != 0u && sharpen_strength > 0.01f) {\n"
    "            float3 n = sample_rgb(clamp_uv(uv + float2(0.0f, -inv_tex.y), uv_min, uv_max));\n"
    "            float3 s = sample_rgb(clamp_uv(uv + float2(0.0f,  inv_tex.y), uv_min, uv_max));\n"
    "            float3 e = sample_rgb(clamp_uv(uv + float2( inv_tex.x, 0.0f), uv_min, uv_max));\n"
    "            float3 w = sample_rgb(clamp_uv(uv + float2(-inv_tex.x, 0.0f), uv_min, uv_max));\n"
    "            c = apply_cas(c, n, s, e, w, sharpen_strength * 0.72f);\n"
    "        }\n"
    "        return float4(finalize_hdr_output(c), 1.0f);\n"
    "    }\n"
    "    float3 c = sample_rgb(uv);\n"
    "    if (sharpen_on != 0u && sharpen_strength > 0.01f) {\n"
    "        float3 n = sample_rgb(clamp_uv(uv + float2(0.0f, -inv_tex.y), uv_min, uv_max));\n"
    "        float3 s = sample_rgb(clamp_uv(uv + float2(0.0f,  inv_tex.y), uv_min, uv_max));\n"
    "        float3 e = sample_rgb(clamp_uv(uv + float2( inv_tex.x, 0.0f), uv_min, uv_max));\n"
    "        float3 w = sample_rgb(clamp_uv(uv + float2(-inv_tex.x, 0.0f), uv_min, uv_max));\n"
    "        c = apply_cas(c, n, s, e, w, sharpen_strength * 0.42f);\n"
    "    }\n"
    "    return float4(finalize_hdr_output(c), 1.0f);\n"
    "}\n";

static void release_hw_srv_tex(void) {
    if (g_hw_srv1) { ID3D11ShaderResourceView_Release(g_hw_srv1); g_hw_srv1 = NULL; }
    if (g_hw_srv0) { ID3D11ShaderResourceView_Release(g_hw_srv0); g_hw_srv0 = NULL; }
    if (g_hw_srv_tex) { ID3D11Texture2D_Release(g_hw_srv_tex); g_hw_srv_tex = NULL; }
    g_hw_srv_fmt = DXGI_FORMAT_UNKNOWN;
    g_hw_srv_w = 0;
    g_hw_srv_h = 0;
}

static void release_sw_plane_textures(void) {
    for (int i = 0; i < 3; i++) {
        if (g_sw_p_srv[i]) { ID3D11ShaderResourceView_Release(g_sw_p_srv[i]); g_sw_p_srv[i] = NULL; }
        if (g_sw_p_tex[i]) { ID3D11Texture2D_Release(g_sw_p_tex[i]); g_sw_p_tex[i] = NULL; }
        if (g_sw_p_stg[i]) { ID3D11Texture2D_Release(g_sw_p_stg[i]); g_sw_p_stg[i] = NULL; }
    }
    g_sw_p_w = g_sw_p_h = g_sw_p_cw = g_sw_p_ch = g_sw_p_planes = 0;
}

static void release_video_shader(void) {
    release_hw_srv_tex();
    release_sw_plane_textures();
    if (g_vid_samp_pt) { ID3D11SamplerState_Release(g_vid_samp_pt); g_vid_samp_pt = NULL; }
    if (g_vid_samp_lin) { ID3D11SamplerState_Release(g_vid_samp_lin); g_vid_samp_lin = NULL; }
    if (g_vid_cb) { ID3D11Buffer_Release(g_vid_cb); g_vid_cb = NULL; }
    if (g_vid_vb) { ID3D11Buffer_Release(g_vid_vb); g_vid_vb = NULL; }
    if (g_vid_il) { ID3D11InputLayout_Release(g_vid_il); g_vid_il = NULL; }
    if (g_vid_ps) { ID3D11PixelShader_Release(g_vid_ps); g_vid_ps = NULL; }
    if (g_vid_vs) { ID3D11VertexShader_Release(g_vid_vs); g_vid_vs = NULL; }
}

static bool init_video_shader(void) {
    ID3DBlob *vs_blob = NULL, *ps_blob = NULL, *err = NULL;
    HRESULT hr = D3DCompile(VIDEO_HLSL_SRC, strlen(VIDEO_HLSL_SRC), NULL, NULL, NULL,
                            "vs_video", "vs_4_0", 0, 0, &vs_blob, &err);
    if (err) { ID3D10Blob_Release(err); err = NULL; }
    if (FAILED(hr) || !vs_blob) return false;

    hr = D3DCompile(VIDEO_HLSL_SRC, strlen(VIDEO_HLSL_SRC), NULL, NULL, NULL,
                    "ps_video", "ps_4_0", 0, 0, &ps_blob, &err);
    if (err) { ID3D10Blob_Release(err); err = NULL; }
    if (FAILED(hr) || !ps_blob) {
        ID3D10Blob_Release(vs_blob);
        return false;
    }

    hr = ID3D11Device_CreateVertexShader(g_d3d_dev, ID3D10Blob_GetBufferPointer(vs_blob),
                                         ID3D10Blob_GetBufferSize(vs_blob), NULL, &g_vid_vs);
    if (SUCCEEDED(hr)) {
        hr = ID3D11Device_CreatePixelShader(g_d3d_dev, ID3D10Blob_GetBufferPointer(ps_blob),
                                            ID3D10Blob_GetBufferSize(ps_blob), NULL, &g_vid_ps);
    }
    if (SUCCEEDED(hr)) {
        D3D11_INPUT_ELEMENT_DESC ied[2] = {
            { "POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0 },
            { "TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 8, D3D11_INPUT_PER_VERTEX_DATA, 0 },
        };
        hr = ID3D11Device_CreateInputLayout(g_d3d_dev, ied, 2,
                                            ID3D10Blob_GetBufferPointer(vs_blob),
                                            ID3D10Blob_GetBufferSize(vs_blob), &g_vid_il);
    }
    ID3D10Blob_Release(vs_blob);
    ID3D10Blob_Release(ps_blob);
    if (FAILED(hr)) { release_video_shader(); return false; }

    D3D11_BUFFER_DESC vbd;
    ZeroMemory(&vbd, sizeof(vbd));
    vbd.ByteWidth = sizeof(HudVertex) * 4;
    vbd.Usage = D3D11_USAGE_DYNAMIC;
    vbd.BindFlags = D3D11_BIND_VERTEX_BUFFER;
    vbd.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    if (FAILED(ID3D11Device_CreateBuffer(g_d3d_dev, &vbd, NULL, &g_vid_vb))) { release_video_shader(); return false; }

    D3D11_BUFFER_DESC cbd;
    ZeroMemory(&cbd, sizeof(cbd));
    cbd.ByteWidth = sizeof(VideoCBData);
    cbd.Usage = D3D11_USAGE_DYNAMIC;
    cbd.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    cbd.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    if (FAILED(ID3D11Device_CreateBuffer(g_d3d_dev, &cbd, NULL, &g_vid_cb))) { release_video_shader(); return false; }

    D3D11_SAMPLER_DESC sd;
    ZeroMemory(&sd, sizeof(sd));
    sd.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
    sd.AddressU = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.AddressV = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
    sd.ComparisonFunc = D3D11_COMPARISON_NEVER;
    if (FAILED(ID3D11Device_CreateSamplerState(g_d3d_dev, &sd, &g_vid_samp_lin))) { release_video_shader(); return false; }

    sd.Filter = D3D11_FILTER_MIN_MAG_MIP_POINT;
    if (FAILED(ID3D11Device_CreateSamplerState(g_d3d_dev, &sd, &g_vid_samp_pt))) { release_video_shader(); return false; }

    return true;
}

static bool ensure_hw_srv_copy_tex(DXGI_FORMAT fmt, int w, int h) {
    if (g_hw_srv_tex && g_hw_srv0 && g_hw_srv_fmt == fmt && g_hw_srv_w == w && g_hw_srv_h == h) {
        return true;
    }
    release_hw_srv_tex();
    if (fmt != DXGI_FORMAT_NV12 && fmt != DXGI_FORMAT_P010 && fmt != DXGI_FORMAT_AYUV) {
        return false;
    }

    D3D11_TEXTURE2D_DESC td;
    ZeroMemory(&td, sizeof(td));
    td.Width = (UINT)w;
    td.Height = (UINT)h;
    td.MipLevels = 1;
    td.ArraySize = 1;
    td.Format = fmt;
    td.SampleDesc.Count = 1;
    td.Usage = D3D11_USAGE_DEFAULT;
    td.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    if (FAILED(ID3D11Device_CreateTexture2D(g_d3d_dev, &td, NULL, &g_hw_srv_tex)) || !g_hw_srv_tex) {
        return false;
    }

    D3D11_SHADER_RESOURCE_VIEW_DESC srvd;
    ZeroMemory(&srvd, sizeof(srvd));
    srvd.ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D;
    srvd.Texture2D.MipLevels = 1;

    if (fmt == DXGI_FORMAT_AYUV) {
        srvd.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        if (FAILED(ID3D11Device_CreateShaderResourceView(g_d3d_dev, (ID3D11Resource *)g_hw_srv_tex, &srvd, &g_hw_srv0))) {
            release_hw_srv_tex();
            return false;
        }
    } else {
        srvd.Format = (fmt == DXGI_FORMAT_P010) ? DXGI_FORMAT_R16_UNORM : DXGI_FORMAT_R8_UNORM;
        if (FAILED(ID3D11Device_CreateShaderResourceView(g_d3d_dev, (ID3D11Resource *)g_hw_srv_tex, &srvd, &g_hw_srv0))) {
            release_hw_srv_tex();
            return false;
        }
        srvd.Format = (fmt == DXGI_FORMAT_P010) ? DXGI_FORMAT_R16G16_UNORM : DXGI_FORMAT_R8G8_UNORM;
        if (FAILED(ID3D11Device_CreateShaderResourceView(g_d3d_dev, (ID3D11Resource *)g_hw_srv_tex, &srvd, &g_hw_srv1))) {
            release_hw_srv_tex();
            return false;
        }
    }

    g_hw_srv_fmt = fmt;
    g_hw_srv_w = w;
    g_hw_srv_h = h;
    return true;
}

static bool ensure_sw_plane_textures(int w, int h, int cw, int ch, int planes) {
    if (g_sw_p_srv[0] && g_sw_p_w == w && g_sw_p_h == h && g_sw_p_cw == cw && g_sw_p_ch == ch && g_sw_p_planes == planes) {
        return true;
    }
    release_sw_plane_textures();
    for (int i = 0; i < planes; i++) {
        int pw = (i == 0) ? w : cw;
        int ph = (i == 0) ? h : ch;
        DXGI_FORMAT pf = (planes == 2 && i == 1) ? DXGI_FORMAT_R8G8_UNORM : DXGI_FORMAT_R8_UNORM;
        D3D11_TEXTURE2D_DESC td;
        ZeroMemory(&td, sizeof(td));
        td.Width = (UINT)pw;
        td.Height = (UINT)ph;
        td.MipLevels = 1;
        td.ArraySize = 1;
        td.Format = pf;
        td.SampleDesc.Count = 1;
        td.Usage = D3D11_USAGE_STAGING;
        td.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
        if (FAILED(ID3D11Device_CreateTexture2D(g_d3d_dev, &td, NULL, &g_sw_p_stg[i]))) {
            release_sw_plane_textures();
            return false;
        }
        td.Usage = D3D11_USAGE_DEFAULT;
        td.CPUAccessFlags = 0;
        td.BindFlags = D3D11_BIND_SHADER_RESOURCE;
        if (FAILED(ID3D11Device_CreateTexture2D(g_d3d_dev, &td, NULL, &g_sw_p_tex[i]))) {
            release_sw_plane_textures();
            return false;
        }
        if (FAILED(ID3D11Device_CreateShaderResourceView(g_d3d_dev, (ID3D11Resource *)g_sw_p_tex[i], NULL, &g_sw_p_srv[i]))) {
            release_sw_plane_textures();
            return false;
        }
    }
    g_sw_p_w = w; g_sw_p_h = h; g_sw_p_cw = cw; g_sw_p_ch = ch; g_sw_p_planes = planes;
    return true;
}

static bool upload_plane_2d(int idx, const uint8_t *src, int stride, int row_bytes, int rows) {
    D3D11_MAPPED_SUBRESOURCE mapped;
    if (FAILED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_sw_p_stg[idx], 0, D3D11_MAP_WRITE, 0, &mapped))) {
        return false;
    }
    for (int y = 0; y < rows; y++) {
        memcpy((uint8_t *)mapped.pData + (size_t)y * mapped.RowPitch,
               src + (size_t)y * (size_t)stride,
               (size_t)row_bytes);
    }
    ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_sw_p_stg[idx], 0);
    ID3D11DeviceContext_CopyResource(g_d3d_ctx, (ID3D11Resource *)g_sw_p_tex[idx], (ID3D11Resource *)g_sw_p_stg[idx]);
    return true;
}

static int detect_frame_colorspace(const AVFrame *frame) {
    if (!frame) return 0;
    switch (frame->colorspace) {
        case AVCOL_SPC_SMPTE170M:
        case AVCOL_SPC_BT470BG:
        case AVCOL_SPC_FCC:
        case AVCOL_SPC_SMPTE240M:
            return 1; // BT.601
        case AVCOL_SPC_BT2020_NCL:
        case AVCOL_SPC_BT2020_CL:
            return 2; // BT.2020
        default:
            return 0; // BT.709 (matches negotiated COLORSPACE_REC_709)
    }
}

static void log_color_pipeline_once(int path, int av_fmt, int dxgi_fmt, int cs, bool full_range) {
    int rng = full_range ? 1 : 0;
    if (g_color_last_path == path && g_color_last_avfmt == av_fmt &&
        g_color_last_dxgi == dxgi_fmt && g_color_last_cs == cs && g_color_last_rng == rng) {
        return;
    }
    g_color_last_path = path;
    g_color_last_avfmt = av_fmt;
    g_color_last_dxgi = dxgi_fmt;
    g_color_last_cs = cs;
    g_color_last_rng = rng;
    const char *cs_str = (cs == 1) ? "BT.601" : ((cs == 2) ? "BT.2020" : "BT.709");
    char dbg[160];
    snprintf(dbg, sizeof(dbg),
             "video_color path=%s av_fmt=%d dxgi_fmt=%d cs=%s full=%d",
             (path == 1) ? "shader" : "vp", av_fmt, dxgi_fmt, cs_str, rng);
    emit_event("debug", 0, dbg);
}

static bool render_frame_via_shader(AVFrame *frame) {
    if (!g_vid_vs || !g_vid_ps || !g_vid_il || !g_vid_vb || !g_vid_cb || !g_vid_samp_lin || !g_hud_rs || !g_rtv || g_bb_w <= 0 || g_bb_h <= 0) {
        return false;
    }
    int w = frame->width;
    int h = frame->height;
    float tex_w = (float)w;
    float tex_h = (float)h;
    ID3D11ShaderResourceView *srvs[3] = { NULL, NULL, NULL };
    uint32_t fmt_mode = 0;
    float u_max = 1.0f, v_max = 1.0f;
    bool is_p010 = false;
    int dxgi_fmt = 0;

    if (frame->format == AV_PIX_FMT_D3D11) {
        ID3D11Texture2D *hw_tex = (ID3D11Texture2D *)frame->data[0];
        UINT slice = (UINT)(intptr_t)frame->data[1];
        if (!hw_tex) return false;
        D3D11_TEXTURE2D_DESC td;
        ID3D11Texture2D_GetDesc(hw_tex, &td);
        dxgi_fmt = (int)td.Format;
        is_p010 = (td.Format == DXGI_FORMAT_P010);
        if (!ensure_hw_srv_copy_tex(td.Format, (int)td.Width, (int)td.Height)) {
            return false;
        }
        ID3D11DeviceContext_CopySubresourceRegion(
            g_d3d_ctx, (ID3D11Resource *)g_hw_srv_tex, 0, 0, 0, 0,
            (ID3D11Resource *)hw_tex, slice, NULL);
        if (td.Format == DXGI_FORMAT_AYUV) {
            fmt_mode = 2;
            srvs[0] = g_hw_srv0;
        } else {
            fmt_mode = 0;
            srvs[0] = g_hw_srv0;
            srvs[1] = g_hw_srv1;
        }
        if (td.Width > 0 && td.Height > 0) {
            tex_w = (float)td.Width;
            tex_h = (float)td.Height;
            u_max = (float)w / tex_w;
            v_max = (float)h / tex_h;
            if (u_max > 1.0f) u_max = 1.0f;
            if (v_max > 1.0f) v_max = 1.0f;
        }
    } else if (frame->format == AV_PIX_FMT_YUV444P || frame->format == AV_PIX_FMT_YUVJ444P) {
        if (!ensure_sw_plane_textures(w, h, w, h, 3)) return false;
        if (!upload_plane_2d(0, frame->data[0], frame->linesize[0], w, h)) return false;
        if (!upload_plane_2d(1, frame->data[1], frame->linesize[1], w, h)) return false;
        if (!upload_plane_2d(2, frame->data[2], frame->linesize[2], w, h)) return false;
        fmt_mode = 1;
        srvs[0] = g_sw_p_srv[0];
        srvs[1] = g_sw_p_srv[1];
        srvs[2] = g_sw_p_srv[2];
    } else if (frame->format == AV_PIX_FMT_YUV420P || frame->format == AV_PIX_FMT_YUVJ420P) {
        int cw = (w + 1) / 2, ch = (h + 1) / 2;
        if (!ensure_sw_plane_textures(w, h, cw, ch, 3)) return false;
        if (!upload_plane_2d(0, frame->data[0], frame->linesize[0], w, h)) return false;
        if (!upload_plane_2d(1, frame->data[1], frame->linesize[1], cw, ch)) return false;
        if (!upload_plane_2d(2, frame->data[2], frame->linesize[2], cw, ch)) return false;
        fmt_mode = 1;
        srvs[0] = g_sw_p_srv[0];
        srvs[1] = g_sw_p_srv[1];
        srvs[2] = g_sw_p_srv[2];
    } else if (frame->format == AV_PIX_FMT_NV12) {
        int cw = (w + 1) / 2, ch = (h + 1) / 2;
        if (!ensure_sw_plane_textures(w, h, cw, ch, 2)) return false;
        if (!upload_plane_2d(0, frame->data[0], frame->linesize[0], w, h)) return false;
        if (!upload_plane_2d(1, frame->data[1], frame->linesize[1], cw * 2, ch)) return false;
        fmt_mode = 0;
        srvs[0] = g_sw_p_srv[0];
        srvs[1] = g_sw_p_srv[1];
    } else {
        return false;
    }

    float dst_w = (float)(g_video_dst.right - g_video_dst.left);
    float dst_h = (float)(g_video_dst.bottom - g_video_dst.top);
    float x0 = -1.0f + ((float)g_video_dst.left * 2.0f) / (float)g_bb_w;
    float y0 =  1.0f - ((float)g_video_dst.top * 2.0f) / (float)g_bb_h;
    float x1 = -1.0f + ((float)g_video_dst.right * 2.0f) / (float)g_bb_w;
    float y1 =  1.0f - ((float)g_video_dst.bottom * 2.0f) / (float)g_bb_h;

    D3D11_MAPPED_SUBRESOURCE mapped;
    if (SUCCEEDED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_vid_vb, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
        HudVertex *v = (HudVertex *)mapped.pData;
        v[0] = (HudVertex){ x0, y0, 0.0f,  0.0f  };
        v[1] = (HudVertex){ x1, y0, u_max, 0.0f  };
        v[2] = (HudVertex){ x0, y1, 0.0f,  v_max };
        v[3] = (HudVertex){ x1, y1, u_max, v_max };
        ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_vid_vb, 0);
    }

    bool full_range = (frame->color_range != AVCOL_RANGE_MPEG);
    int cs = detect_frame_colorspace(frame);
    float kr = 0.2126f, kb = 0.0722f;
    if (cs == 1) {
        kr = 0.2990f; kb = 0.1140f; // BT.601
    } else if (cs == 2) {
        kr = 0.2627f; kb = 0.0593f; // BT.2020
    }
    float chroma_bias, luma_offset, luma_scale, chroma_scale;
    if (is_p010) {
        chroma_bias = 32768.0f / 65535.0f;
        if (full_range) {
            luma_offset = 0.0f;
            luma_scale = 65535.0f / 65472.0f;
            chroma_scale = 65535.0f / 65472.0f;
        } else {
            luma_offset = 4096.0f / 65535.0f;
            luma_scale = 65535.0f / 56064.0f;
            chroma_scale = 65535.0f / 57344.0f;
        }
    } else {
        chroma_bias = 128.0f / 255.0f;
        if (full_range) {
            luma_offset = 0.0f;
            luma_scale = 1.0f;
            chroma_scale = 1.0f;
        } else {
            luma_offset = 16.0f / 255.0f;
            luma_scale = 255.0f / 219.0f;
            chroma_scale = 255.0f / 224.0f;
        }
    }
    // Calibrate CAS sharpness directly with configured bitrate (read via atomics to avoid races
    // with live toolbar bitrate / Game Mode updates on the main thread).
    int cur_br_mbps = atomic_load(&g_tb_bitrate_mbps);
    int cur_gm = atomic_load(&g_tb_session_gm);
    float mbps = (float)(cur_br_mbps > 0 ? cur_br_mbps : 20);
    float norm_br = (mbps - 5.0f) / 75.0f; // 5 Mbps -> 0.0, 80+ Mbps -> 1.0
    if (norm_br < 0.0f) norm_br = 0.0f;
    if (norm_br > 1.0f) norm_br = 1.0f;
    float sharpen_strength = (cur_gm != 0)
        ? (0.14f + norm_br * 0.20f)
        : (0.24f + norm_br * 0.48f);
    bool is_hdr_frame = (frame->color_trc == AVCOL_TRC_SMPTE2084)
        || (is_p010 && atomic_load(&g_hdr_active));
    uint32_t hdr_mode_val = 0u;
    if (is_hdr_frame) {
        hdr_mode_val = g_sc_hdr_pq_active ? 1u : 2u;
        // Force BT.2020 matrix for ST.2084 HDR10 frames even if bitstream omitted VUI colorspace tag
        if (cs != 2) {
            cs = 2;
            kr = 0.2627f;
            kb = 0.0593f;
        }
    }
    if (SUCCEEDED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_vid_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
        VideoCBData *cb = (VideoCBData *)mapped.pData;
        cb->src_w = (float)w;
        cb->src_h = (float)h;
        cb->dst_w = dst_w;
        cb->dst_h = dst_h;
        cb->tex_w = tex_w;
        cb->tex_h = tex_h;
        cb->sharpen_strength = (hdr_mode_val == 1u) ? (sharpen_strength * 0.35f) : sharpen_strength;
        cb->kr = kr;
        cb->kb = kb;
        cb->chroma_bias = chroma_bias;
        cb->luma_offset = luma_offset;
        cb->luma_scale = luma_scale;
        cb->chroma_scale = chroma_scale;
        cb->pad0 = 0.0f;
        cb->pad1 = 0.0f;
        cb->pad2 = 0.0f;
        cb->fmt_mode = fmt_mode;
        cb->full_range = full_range ? 1u : 0u;
        cb->sharpen_on = 1u;
        cb->hdr_mode = hdr_mode_val;
        ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_vid_cb, 0);
    }
    log_color_pipeline_once(1, frame->format, dxgi_fmt, cs, full_range);

    D3D11_VIEWPORT vp = { 0.0f, 0.0f, (float)g_bb_w, (float)g_bb_h, 0.0f, 1.0f };
    UINT stride = sizeof(HudVertex), offset = 0;
    bool exact_1to1 = (fabsf(dst_w - (float)w) < 1.5f && fabsf(dst_h - (float)h) < 1.5f);
    // Keep linear sampler whenever scaling or CAS sampling runs; point sampler only at exact 1:1 when CAS disabled
    ID3D11SamplerState *samp = (exact_1to1 && cur_gm != 0 && g_vid_samp_pt) ? g_vid_samp_pt : g_vid_samp_lin;

    ID3D11DeviceContext_OMSetRenderTargets(g_d3d_ctx, 1, &g_rtv, NULL);
    ID3D11DeviceContext_OMSetBlendState(g_d3d_ctx, NULL, NULL, 0xFFFFFFFF);
    ID3D11DeviceContext_RSSetViewports(g_d3d_ctx, 1, &vp);
    ID3D11DeviceContext_RSSetState(g_d3d_ctx, g_hud_rs);
    ID3D11DeviceContext_IASetInputLayout(g_d3d_ctx, g_vid_il);
    ID3D11DeviceContext_IASetVertexBuffers(g_d3d_ctx, 0, 1, &g_vid_vb, &stride, &offset);
    ID3D11DeviceContext_IASetPrimitiveTopology(g_d3d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D11DeviceContext_VSSetShader(g_d3d_ctx, g_vid_vs, NULL, 0);
    ID3D11DeviceContext_PSSetShader(g_d3d_ctx, g_vid_ps, NULL, 0);
    ID3D11DeviceContext_PSSetConstantBuffers(g_d3d_ctx, 0, 1, &g_vid_cb);
    ID3D11DeviceContext_PSSetSamplers(g_d3d_ctx, 0, 1, &samp);
    ID3D11DeviceContext_PSSetShaderResources(g_d3d_ctx, 0, 3, srvs);
    ID3D11DeviceContext_Draw(g_d3d_ctx, 4, 0);

    ID3D11ShaderResourceView *null_srvs[3] = { NULL, NULL, NULL };
    ID3D11DeviceContext_PSSetShaderResources(g_d3d_ctx, 0, 3, null_srvs);
    ID3D11DeviceContext_OMSetRenderTargets(g_d3d_ctx, 0, NULL, NULL);
    return true;
}

static void probe_d3d11_hw_caps(void) {
    SYSTEM_INFO si;
    ZeroMemory(&si, sizeof(si));
    GetSystemInfo(&si);
    int ncpu = (int)si.dwNumberOfProcessors;
    int sw_thr = (ncpu >= 8) ? (ncpu / 2) : 4;
    if (sw_thr < 4) sw_thr = 4;
    if (sw_thr > 8) sw_thr = 8;
    g_sw_thread_count = sw_thr;

    g_hw_cap_h264 = false;
    g_hw_cap_hevc = false;
    g_hw_cap_av1 = false;
    g_hw_cap_hevc_444 = false;
    g_hw_cap_hevc_10bit = false;
    g_hw_cap_av1_10bit = false;
    if (!g_video_dev || !g_d3d_dev) {
        g_hw_cap_h264 = true;
        return;
    }

    // Standard DXVA2/D3D11VA Video Decoder Profile GUIDs (verified from Windows SDK d3d11.h)
    static const GUID IR_GUID_H264_VLD_NOFGT =
        { 0x1b81be68, 0xa0c7, 0x11d3, { 0xb9, 0x84, 0x00, 0xc0, 0x4f, 0x2e, 0x73, 0xc5 } };
    static const GUID IR_GUID_HEVC_VLD_MAIN =
        { 0x5b11d51b, 0x2f4c, 0x4452, { 0xbc, 0xc3, 0x09, 0xf2, 0xa1, 0x16, 0x0c, 0xc0 } };
    static const GUID IR_GUID_HEVC_VLD_MAIN10 =
        { 0x107af0e0, 0xef1a, 0x4d19, { 0xab, 0xa8, 0x67, 0xa1, 0x63, 0x07, 0x3d, 0x13 } };
    static const GUID IR_GUID_AV1_VLD_PROFILE0 =
        { 0xb8be4ccb, 0xcf53, 0x46ba, { 0x8d, 0x59, 0xd6, 0xb8, 0xa6, 0xda, 0x5d, 0x2a } };
    static const GUID IR_GUID_HEVC_VLD_MAIN_444_INTEL =
        { 0x4008018f, 0xf537, 0x4b36, { 0x98, 0xcf, 0x61, 0xaf, 0x8a, 0x2c, 0x1a, 0x33 } };

    UINT count = ID3D11VideoDevice_GetVideoDecoderProfileCount(g_video_dev);
    bool ayuv_shader_ok = false;
    bool p010_shader_ok = false;
    UINT fmt_sup = 0;
    if (SUCCEEDED(ID3D11Device_CheckFormatSupport(g_d3d_dev, DXGI_FORMAT_AYUV, &fmt_sup))
        && (fmt_sup & D3D11_FORMAT_SUPPORT_TEXTURE2D) != 0) {
        ayuv_shader_ok = true;
    }
    fmt_sup = 0;
    if (SUCCEEDED(ID3D11Device_CheckFormatSupport(g_d3d_dev, DXGI_FORMAT_P010, &fmt_sup))
        && (fmt_sup & D3D11_FORMAT_SUPPORT_TEXTURE2D) != 0) {
        p010_shader_ok = true;
    }

    for (UINT i = 0; i < count; i++) {
        GUID prof;
        if (FAILED(ID3D11VideoDevice_GetVideoDecoderProfile(g_video_dev, i, &prof))) {
            continue;
        }
        BOOL supported = FALSE;
        if (IsEqualGUID(&prof, &IR_GUID_H264_VLD_NOFGT)) {
            if (SUCCEEDED(ID3D11VideoDevice_CheckVideoDecoderFormat(g_video_dev, &prof, DXGI_FORMAT_NV12, &supported)) && supported) {
                g_hw_cap_h264 = true;
            }
        } else if (IsEqualGUID(&prof, &IR_GUID_HEVC_VLD_MAIN)) {
            if (SUCCEEDED(ID3D11VideoDevice_CheckVideoDecoderFormat(g_video_dev, &prof, DXGI_FORMAT_NV12, &supported)) && supported) {
                g_hw_cap_hevc = true;
            }
        } else if (IsEqualGUID(&prof, &IR_GUID_HEVC_VLD_MAIN10)) {
            if (p010_shader_ok && SUCCEEDED(ID3D11VideoDevice_CheckVideoDecoderFormat(g_video_dev, &prof, DXGI_FORMAT_P010, &supported)) && supported) {
                g_hw_cap_hevc_10bit = true;
            }
            supported = FALSE;
            if (ayuv_shader_ok && SUCCEEDED(ID3D11VideoDevice_CheckVideoDecoderFormat(g_video_dev, &prof, DXGI_FORMAT_AYUV, &supported)) && supported) {
                g_hw_cap_hevc_444 = true;
            }
        } else if (IsEqualGUID(&prof, &IR_GUID_AV1_VLD_PROFILE0)) {
            if (SUCCEEDED(ID3D11VideoDevice_CheckVideoDecoderFormat(g_video_dev, &prof, DXGI_FORMAT_NV12, &supported)) && supported) {
                g_hw_cap_av1 = true;
            }
            supported = FALSE;
            if (p010_shader_ok && SUCCEEDED(ID3D11VideoDevice_CheckVideoDecoderFormat(g_video_dev, &prof, DXGI_FORMAT_P010, &supported)) && supported) {
                g_hw_cap_av1_10bit = true;
            }
        } else if (ayuv_shader_ok && IsEqualGUID(&prof, &IR_GUID_HEVC_VLD_MAIN_444_INTEL)) {
            if (SUCCEEDED(ID3D11VideoDevice_CheckVideoDecoderFormat(g_video_dev, &prof, DXGI_FORMAT_AYUV, &supported)) && supported) {
                g_hw_cap_hevc_444 = true;
            }
        }
    }
}

static bool detect_display_hdr10(IDXGIAdapter *adapter, HWND hwnd) {
    if (!adapter || !hwnd) return false;
    HMONITOR target_mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    bool is_hdr10 = false;
    for (UINT idx = 0; ; ++idx) {
        IDXGIOutput *out = NULL;
        HRESULT hr = IDXGIAdapter_EnumOutputs(adapter, idx, &out);
        if (hr == DXGI_ERROR_NOT_FOUND) break;
        if (FAILED(hr) || !out) continue;
        IDXGIOutput6 *out6 = NULL;
        if (SUCCEEDED(IDXGIOutput_QueryInterface(out, &IID_IDXGIOutput6, (void **)&out6)) && out6) {
            DXGI_OUTPUT_DESC1 od1;
            ZeroMemory(&od1, sizeof(od1));
            if (SUCCEEDED(IDXGIOutput6_GetDesc1(out6, &od1))) {
                if (!target_mon || od1.Monitor == target_mon) {
                    is_hdr10 = (od1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                    IDXGIOutput6_Release(out6);
                    IDXGIOutput_Release(out);
                    break;
                }
            }
            IDXGIOutput6_Release(out6);
        }
        IDXGIOutput_Release(out);
    }
    return is_hdr10;
}

static void apply_swapchain_hdr_state_locked(bool hdr_on) {
    if (!g_sc_is_10bit || !g_swapchain3) {
        g_sc_hdr_pq_active = false;
        return;
    }
    if (hdr_on) {
        UINT cs_sup = 0;
        if (SUCCEEDED(IDXGISwapChain3_CheckColorSpaceSupport(
                g_swapchain3, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, &cs_sup))
            && (cs_sup & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT) != 0
            && SUCCEEDED(IDXGISwapChain3_SetColorSpace1(
                g_swapchain3, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020))) {
            g_sc_hdr_pq_active = true;
            if (g_swapchain4) {
                SS_HDR_METADATA ss_meta;
                ZeroMemory(&ss_meta, sizeof(ss_meta));
                if (LiGetHdrMetadata(&ss_meta)) {
                    DXGI_HDR_METADATA_HDR10 dx_meta;
                    ZeroMemory(&dx_meta, sizeof(dx_meta));
                    dx_meta.RedPrimary[0] = ss_meta.displayPrimaries[0].x;
                    dx_meta.RedPrimary[1] = ss_meta.displayPrimaries[0].y;
                    dx_meta.GreenPrimary[0] = ss_meta.displayPrimaries[1].x;
                    dx_meta.GreenPrimary[1] = ss_meta.displayPrimaries[1].y;
                    dx_meta.BluePrimary[0] = ss_meta.displayPrimaries[2].x;
                    dx_meta.BluePrimary[1] = ss_meta.displayPrimaries[2].y;
                    dx_meta.WhitePoint[0] = ss_meta.whitePoint.x;
                    dx_meta.WhitePoint[1] = ss_meta.whitePoint.y;
                    dx_meta.MaxMasteringLuminance = (UINT)ss_meta.maxDisplayLuminance * 10000u;
                    dx_meta.MinMasteringLuminance = (UINT)ss_meta.minDisplayLuminance;
                    dx_meta.MaxContentLightLevel = ss_meta.maxContentLightLevel;
                    dx_meta.MaxFrameAverageLightLevel = ss_meta.maxFrameAverageLightLevel;
                    IDXGISwapChain4_SetHDRMetaData(
                        g_swapchain4, DXGI_HDR_METADATA_TYPE_HDR10, sizeof(dx_meta), &dx_meta);
                }
            }
        } else {
            g_sc_hdr_pq_active = false;
        }
    } else {
        IDXGISwapChain3_SetColorSpace1(g_swapchain3, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        if (g_swapchain4) {
            IDXGISwapChain4_SetHDRMetaData(g_swapchain4, DXGI_HDR_METADATA_TYPE_NONE, 0, NULL);
        }
        g_sc_hdr_pq_active = false;
    }
    char dbg[128];
    snprintf(dbg, sizeof(dbg), "hdr_swapchain req=%d pq_active=%d sc_10bit=%d",
             hdr_on ? 1 : 0, g_sc_hdr_pq_active ? 1 : 0, g_sc_is_10bit ? 1 : 0);
    emit_event("debug", 0, dbg);
}

static bool str_contains_ci(const char *haystack, const char *needle) {
    if (!haystack || !needle || !needle[0]) return false;
    size_t nlen = strlen(needle);
    for (const char *p = haystack; *p; ++p) {
        if (_strnicmp(p, needle, nlen) == 0) return true;
    }
    return false;
}

static IDXGIAdapter1 *find_preferred_dxgi_adapter(const char *wanted_utf8) {
    if (!wanted_utf8 || !wanted_utf8[0] || _stricmp(wanted_utf8, "auto") == 0) {
        return NULL;
    }
    IDXGIFactory1 *factory1 = NULL;
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory1)) || !factory1) {
        return NULL;
    }
    IDXGIAdapter1 *exact = NULL;
    IDXGIAdapter1 *partial = NULL;
    for (UINT idx = 0; ; ++idx) {
        IDXGIAdapter1 *ad = NULL;
        HRESULT hr = IDXGIFactory1_EnumAdapters1(factory1, idx, &ad);
        if (hr == DXGI_ERROR_NOT_FOUND) break;
        if (FAILED(hr) || !ad) continue;

        DXGI_ADAPTER_DESC1 desc;
        ZeroMemory(&desc, sizeof(desc));
        if (SUCCEEDED(IDXGIAdapter1_GetDesc1(ad, &desc))) {
            if ((desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0) {
                IDXGIAdapter1_Release(ad);
                continue;
            }
            char name_utf8[256] = {0};
            WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, name_utf8, (int)sizeof(name_utf8), NULL, NULL);
            if (name_utf8[0] && _stricmp(name_utf8, wanted_utf8) == 0) {
                exact = ad;
                break;
            }
            if (!partial && name_utf8[0] && str_contains_ci(name_utf8, wanted_utf8)) {
                partial = ad;
                continue;
            }
        }
        IDXGIAdapter1_Release(ad);
    }
    IDXGIFactory1_Release(factory1);
    if (exact) {
        if (partial) IDXGIAdapter1_Release(partial);
        return exact;
    }
    return partial;
}

static bool init_d3d11(HWND hwnd) {
    InitializeCriticalSection(&g_d3d_cs);
    g_d3d_cs_init = true;

    D3D_FEATURE_LEVEL fls[] = { D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0 };
    UINT flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    HRESULT hr = E_FAIL;

    IDXGIAdapter1 *chosen_adapter = find_preferred_dxgi_adapter(g_opts.video_gpu);
    if (chosen_adapter) {
        // Per Direct3D 11 spec, DriverType MUST be D3D_DRIVER_TYPE_UNKNOWN when pAdapter is non-NULL.
        hr = D3D11CreateDevice((IDXGIAdapter *)chosen_adapter, D3D_DRIVER_TYPE_UNKNOWN, NULL, flags,
                               fls, 2, D3D11_SDK_VERSION, &g_d3d_dev, NULL, &g_d3d_ctx);
        if (FAILED(hr)) {
            hr = D3D11CreateDevice((IDXGIAdapter *)chosen_adapter, D3D_DRIVER_TYPE_UNKNOWN, NULL,
                                   D3D11_CREATE_DEVICE_BGRA_SUPPORT, fls, 2, D3D11_SDK_VERSION,
                                   &g_d3d_dev, NULL, &g_d3d_ctx);
        }
        IDXGIAdapter1_Release(chosen_adapter);
        chosen_adapter = NULL;
    }

    if (FAILED(hr) || !g_d3d_dev || !g_d3d_ctx) {
        hr = D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, flags,
                               fls, 2, D3D11_SDK_VERSION, &g_d3d_dev, NULL, &g_d3d_ctx);
        if (FAILED(hr)) {
            hr = D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                   fls, 2, D3D11_SDK_VERSION, &g_d3d_dev, NULL, &g_d3d_ctx);
        }
    }
    if (FAILED(hr) || !g_d3d_dev || !g_d3d_ctx) return false;

    ID3D10Multithread *mt = NULL;
    if (SUCCEEDED(ID3D11DeviceContext_QueryInterface(g_d3d_ctx, &IID_ID3D10Multithread, (void **)&mt)) && mt) {
        ID3D10Multithread_SetMultithreadProtected(mt, TRUE);
        ID3D10Multithread_Release(mt);
    }

    ID3D11Device_QueryInterface(g_d3d_dev, &IID_ID3D11VideoDevice, (void **)&g_video_dev);
    ID3D11DeviceContext_QueryInterface(g_d3d_ctx, &IID_ID3D11VideoContext, (void **)&g_video_ctx);
    // VideoProcessorBlt requires ID3D11VideoDevice + ID3D11VideoContext; fail explicitly instead of
    // rendering a permanent silent black screen.
    if (!g_video_dev || !g_video_ctx) return false;
    probe_d3d11_hw_caps();

    IDXGIDevice1 *dxgi_dev = NULL;
    IDXGIAdapter *adapter = NULL;
    IDXGIFactory2 *factory2 = NULL;
    if (FAILED(ID3D11Device_QueryInterface(g_d3d_dev, &IID_IDXGIDevice1, (void **)&dxgi_dev)) || !dxgi_dev) {
        return false;
    }
    // Official DXGI lowest-latency queue depth (matches Moonlight-qt / Parsec)
    IDXGIDevice1_SetMaximumFrameLatency(dxgi_dev, 1);

    hr = IDXGIDevice1_GetAdapter(dxgi_dev, &adapter);
    if (SUCCEEDED(hr) && adapter) {
        DXGI_ADAPTER_DESC ad_desc;
        ZeroMemory(&ad_desc, sizeof(ad_desc));
        if (SUCCEEDED(IDXGIAdapter_GetDesc(adapter, &ad_desc))) {
            char active_gpu[256] = {0};
            char dbg[384] = {0};
            WideCharToMultiByte(CP_UTF8, 0, ad_desc.Description, -1, active_gpu, (int)sizeof(active_gpu), NULL, NULL);
            snprintf(dbg, sizeof(dbg), "d3d11_adapter=%s requested=%s",
                     active_gpu[0] ? active_gpu : "unknown",
                     (g_opts.video_gpu && g_opts.video_gpu[0]) ? g_opts.video_gpu : "auto");
            emit_event("debug", 0, dbg);
        }
        g_display_hdr10 = detect_display_hdr10(adapter, hwnd);
        hr = IDXGIAdapter_GetParent(adapter, &IID_IDXGIFactory2, (void **)&factory2);
        IDXGIAdapter_Release(adapter);
    }
    IDXGIDevice1_Release(dxgi_dev);
    if (FAILED(hr) || !factory2) return false;

    {
        char dbg[220];
        snprintf(dbg, sizeof(dbg),
                 "hw_caps h264=%d hevc=%d av1=%d hevc444=%d hevc10=%d av110=%d disp_hdr10=%d host_hdr=%d sw_threads=%d",
                 g_hw_cap_h264 ? 1 : 0, g_hw_cap_hevc ? 1 : 0, g_hw_cap_av1 ? 1 : 0,
                 g_hw_cap_hevc_444 ? 1 : 0, g_hw_cap_hevc_10bit ? 1 : 0, g_hw_cap_av1_10bit ? 1 : 0,
                 g_display_hdr10 ? 1 : 0, g_opts.hdr_enabled ? 1 : 0, g_sw_thread_count);
        emit_event("debug", 0, dbg);
    }

    IDXGIFactory5 *factory5 = NULL;
    g_allow_tearing = false;
    if (SUCCEEDED(IDXGIFactory2_QueryInterface(factory2, &IID_IDXGIFactory5, (void **)&factory5)) && factory5) {
        BOOL tearing = FALSE;
        if (SUCCEEDED(IDXGIFactory5_CheckFeatureSupport(factory5, DXGI_FEATURE_PRESENT_ALLOW_TEARING, &tearing, sizeof(tearing))) && tearing) {
            g_allow_tearing = true;
        }
        IDXGIFactory5_Release(factory5);
    }

    RECT rc;
    GetClientRect(hwnd, &rc);
    int cw = (rc.right - rc.left > 0) ? (rc.right - rc.left) : 1280;
    int ch = (rc.bottom - rc.top > 0) ? (rc.bottom - rc.top) : 720;

    bool want_hdr_sc = (g_opts.hdr_enabled != 0) && g_display_hdr10 && (g_opts.video_decoder != 1)
        && (g_hw_cap_hevc_10bit || g_hw_cap_av1_10bit);
    g_sc_is_10bit = false;
    g_sc_hdr_pq_active = false;
    g_sc_format = DXGI_FORMAT_B8G8R8A8_UNORM;

    DXGI_SWAP_CHAIN_DESC1 scd;
    ZeroMemory(&scd, sizeof(scd));
    scd.Width = (UINT)cw;
    scd.Height = (UINT)ch;
    scd.Format = want_hdr_sc ? DXGI_FORMAT_R10G10B10A2_UNORM : DXGI_FORMAT_B8G8R8A8_UNORM;
    scd.SampleDesc.Count = 1;
    scd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    scd.BufferCount = 3;
    scd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    scd.Scaling = DXGI_SCALING_STRETCH;
    scd.AlphaMode = DXGI_ALPHA_MODE_IGNORE;

    // Parsec libmatoya pattern: try Waitable SwapChain + Tearing -> Waitable -> plain FLIP_DISCARD fallback.
    g_sc_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT |
                 (g_allow_tearing ? DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING : 0);
    scd.Flags = g_sc_flags;
    hr = IDXGIFactory2_CreateSwapChainForHwnd(factory2, (IUnknown *)g_d3d_dev, hwnd, &scd, NULL, NULL, &g_swapchain);
    if (FAILED(hr) && want_hdr_sc) {
        // Fallback cleanly to standard 8-bit BGRA if 10-bit SwapChain creation is rejected
        scd.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        hr = IDXGIFactory2_CreateSwapChainForHwnd(factory2, (IUnknown *)g_d3d_dev, hwnd, &scd, NULL, NULL, &g_swapchain);
    }
    if (FAILED(hr) && g_allow_tearing) {
        g_allow_tearing = false;
        g_sc_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
        scd.Flags = g_sc_flags;
        hr = IDXGIFactory2_CreateSwapChainForHwnd(factory2, (IUnknown *)g_d3d_dev, hwnd, &scd, NULL, NULL, &g_swapchain);
    }
    if (FAILED(hr)) {
        g_allow_tearing = false;
        g_sc_flags = 0;
        scd.Flags = 0;
        hr = IDXGIFactory2_CreateSwapChainForHwnd(factory2, (IUnknown *)g_d3d_dev, hwnd, &scd, NULL, NULL, &g_swapchain);
    }
    IDXGIFactory2_MakeWindowAssociation(factory2, hwnd, DXGI_MWA_NO_ALT_ENTER);
    IDXGIFactory2_Release(factory2);
    if (FAILED(hr) || !g_swapchain) return false;

    g_sc_format = scd.Format;
    g_sc_is_10bit = (scd.Format == DXGI_FORMAT_R10G10B10A2_UNORM);
    if (g_sc_is_10bit) {
        IDXGISwapChain1_QueryInterface(g_swapchain, &IID_IDXGISwapChain3, (void **)&g_swapchain3);
        IDXGISwapChain1_QueryInterface(g_swapchain, &IID_IDXGISwapChain4, (void **)&g_swapchain4);
        if (g_swapchain3) {
            IDXGISwapChain3_SetColorSpace1(g_swapchain3, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        }
    }

    if ((g_sc_flags & DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT) != 0) {
        if (SUCCEEDED(IDXGISwapChain1_QueryInterface(g_swapchain, &IID_IDXGISwapChain2, (void **)&g_swapchain2)) && g_swapchain2) {
            IDXGISwapChain2_SetMaximumFrameLatency(g_swapchain2, 1);
            g_frame_waitable = IDXGISwapChain2_GetFrameLatencyWaitableObject(g_swapchain2);
        }
    }

    if (!create_backbuffer_rtv()) return false;
    init_hud_shader();
    init_video_shader();

    // Paint initial dark frame while RTSP/UDP handshake finishes
    const float bg[4] = { 11.0f / 255.0f, 14.0f / 255.0f, 22.0f / 255.0f, 1.0f };
    ID3D11DeviceContext_ClearRenderTargetView(g_d3d_ctx, g_rtv, bg);
    HRESULT phr = IDXGISwapChain1_Present(g_swapchain, 0, g_allow_tearing ? DXGI_PRESENT_ALLOW_TEARING : 0);
    if (FAILED(phr) && g_allow_tearing) {
        g_allow_tearing = false;
        IDXGISwapChain1_Present(g_swapchain, 0, 0);
    }
    return true;
}

static void resize_d3d11_swapchain(void) {
    if (!g_swapchain || !g_win32_hwnd) return;
    RECT rc;
    if (!GetClientRect(g_win32_hwnd, &rc)) return;
    int cw = rc.right - rc.left;
    int ch = rc.bottom - rc.top;
    if (cw <= 0 || ch <= 0) return;

    EnterCriticalSection(&g_d3d_cs);
    if (g_rtv && cw == g_bb_w && ch == g_bb_h) {
        LeaveCriticalSection(&g_d3d_cs);
        return;
    }
    ID3D11DeviceContext_OMSetRenderTargets(g_d3d_ctx, 0, NULL, NULL);
    ID3D11DeviceContext_ClearState(g_d3d_ctx);
    ID3D11DeviceContext_Flush(g_d3d_ctx);
    release_vp_pipeline();
    if (g_rtv) { ID3D11RenderTargetView_Release(g_rtv); g_rtv = NULL; }
    AcquireSRWLockExclusive(&g_geom_lock);
    g_bb_w = 0;
    g_bb_h = 0;
    ReleaseSRWLockExclusive(&g_geom_lock);

    HRESULT hr = IDXGISwapChain1_ResizeBuffers(
        g_swapchain, 0, (UINT)cw, (UINT)ch, DXGI_FORMAT_UNKNOWN, g_sc_flags);
    if (SUCCEEDED(hr)) {
        create_backbuffer_rtv();
        atomic_store(&g_hud_dirty, true);
        atomic_store(&g_tb_dirty, true);
    } else {
        // Recover RTV on current backbuffer so ResizeBuffers error NEVER leaves g_rtv=NULL (0 FPS freeze)
        create_backbuffer_rtv();
        char dbg[128];
        snprintf(dbg, sizeof(dbg), "ResizeBuffers(%dx%d) failed hr=0x%08lx recovered=%dx%d",
                 cw, ch, (unsigned long)hr, g_bb_w, g_bb_h);
        emit_event("debug", 0, dbg);
    }
    LeaveCriticalSection(&g_d3d_cs);
}

static void cleanup_d3d11(void) {
    if (g_d3d_cs_init) EnterCriticalSection(&g_d3d_cs);
    release_vp_pipeline();
    release_sw_textures();
    release_video_shader();
    if (g_hud_label_font_ss) { DeleteObject(g_hud_label_font_ss); g_hud_label_font_ss = NULL; }
    if (g_hud_value_font_ss) { DeleteObject(g_hud_value_font_ss); g_hud_value_font_ss = NULL; }
    g_hud_font_ss_px = 0;
    if (g_tb_font) { DeleteObject(g_tb_font); g_tb_font = NULL; g_tb_font_px = 0; }
    if (g_tb_font_bold) { DeleteObject(g_tb_font_bold); g_tb_font_bold = NULL; }
    if (g_tb_srv) { ID3D11ShaderResourceView_Release(g_tb_srv); g_tb_srv = NULL; }
    if (g_tb_tex) { ID3D11Texture2D_Release(g_tb_tex); g_tb_tex = NULL; }
    g_tb_tex_w = 0; g_tb_tex_h = 0; g_tb_draw_w = 0; g_tb_draw_h = 0;
    if (g_toast_srv) { ID3D11ShaderResourceView_Release(g_toast_srv); g_toast_srv = NULL; }
    if (g_toast_tex) { ID3D11Texture2D_Release(g_toast_tex); g_toast_tex = NULL; }
    g_toast_tex_w = 0; g_toast_tex_h = 0; g_toast_draw_w = 0; g_toast_draw_h = 0;
    if (g_hud_bg_srv) { ID3D11ShaderResourceView_Release(g_hud_bg_srv); g_hud_bg_srv = NULL; }
    if (g_hud_bg_tex) { ID3D11Texture2D_Release(g_hud_bg_tex); g_hud_bg_tex = NULL; }
    g_hud_bg_w = 0; g_hud_bg_h = 0;
    if (g_hud_srv) { ID3D11ShaderResourceView_Release(g_hud_srv); g_hud_srv = NULL; }
    if (g_hud_tex) { ID3D11Texture2D_Release(g_hud_tex); g_hud_tex = NULL; }
    g_hud_tex_w = 0; g_hud_tex_h = 0;
    if (g_hud_rs) { ID3D11RasterizerState_Release(g_hud_rs); g_hud_rs = NULL; }
    if (g_hud_blend) { ID3D11BlendState_Release(g_hud_blend); g_hud_blend = NULL; }
    if (g_hud_lin_sampler) { ID3D11SamplerState_Release(g_hud_lin_sampler); g_hud_lin_sampler = NULL; }
    if (g_hud_sampler) { ID3D11SamplerState_Release(g_hud_sampler); g_hud_sampler = NULL; }
    if (g_hud_blur_cb) { ID3D11Buffer_Release(g_hud_blur_cb); g_hud_blur_cb = NULL; }
    if (g_hud_vb) { ID3D11Buffer_Release(g_hud_vb); g_hud_vb = NULL; }
    if (g_hud_il) { ID3D11InputLayout_Release(g_hud_il); g_hud_il = NULL; }
    if (g_hud_blur_ps) { ID3D11PixelShader_Release(g_hud_blur_ps); g_hud_blur_ps = NULL; }
    if (g_hud_color_cb) { ID3D11Buffer_Release(g_hud_color_cb); g_hud_color_cb = NULL; }
    if (g_hud_ps) { ID3D11PixelShader_Release(g_hud_ps); g_hud_ps = NULL; }
    if (g_hud_vs) { ID3D11VertexShader_Release(g_hud_vs); g_hud_vs = NULL; }
    if (g_rtv) { ID3D11RenderTargetView_Release(g_rtv); g_rtv = NULL; }
    if (g_frame_waitable) { CloseHandle(g_frame_waitable); g_frame_waitable = NULL; }
    if (g_swapchain4) { IDXGISwapChain4_Release(g_swapchain4); g_swapchain4 = NULL; }
    if (g_swapchain3) { IDXGISwapChain3_Release(g_swapchain3); g_swapchain3 = NULL; }
    if (g_swapchain2) { IDXGISwapChain2_Release(g_swapchain2); g_swapchain2 = NULL; }
    if (g_swapchain) { IDXGISwapChain1_Release(g_swapchain); g_swapchain = NULL; }
    g_sc_is_10bit = false;
    g_sc_hdr_pq_active = false;
    g_sc_format = DXGI_FORMAT_B8G8R8A8_UNORM;
    g_sc_flags = 0;
    if (g_video_ctx) { ID3D11VideoContext_Release(g_video_ctx); g_video_ctx = NULL; }
    if (g_video_dev) { ID3D11VideoDevice_Release(g_video_dev); g_video_dev = NULL; }
    if (g_d3d_ctx) { ID3D11DeviceContext_Release(g_d3d_ctx); g_d3d_ctx = NULL; }
    if (g_d3d_dev) { ID3D11Device_Release(g_d3d_dev); g_d3d_dev = NULL; }
    if (g_d3d_cs_init) {
        LeaveCriticalSection(&g_d3d_cs);
        DeleteCriticalSection(&g_d3d_cs);
        g_d3d_cs_init = false;
    }
}

// ==================== CRISP HUD + APPLE-NOTCH TOOLBAR + TOAST OVERLAY ====================

typedef struct HudSpan {
    const wchar_t *text;
    uint8_t r, g, b;
    bool glow;
    bool bold;
} HudSpan;

static float clampf_hud(float v, float lo, float hi) {
    return (v < lo) ? lo : ((v > hi) ? hi : v);
}

#ifndef CLEARTYPE_NATURAL_QUALITY
#define CLEARTYPE_NATURAL_QUALITY 6
#endif

static bool g_hud_gamma_init = false;
static uint8_t g_hud_to_srgb[4096];

static void init_hud_gamma_luts(void) {
    if (g_hud_gamma_init) return;
    // Gamma ~1.85 perceptual lift for anti-aliased light glyphs over dark glass
    const float inv_gamma = 1.0f / 1.85f;
    for (int i = 0; i < 4096; i++) {
        float v = powf((float)i / 4095.0f, inv_gamma) * 255.0f + 0.5f;
        if (v < 0.0f) v = 0.0f;
        if (v > 255.0f) v = 255.0f;
        g_hud_to_srgb[i] = (uint8_t)v;
    }
    g_hud_gamma_init = true;
}

static int CALLBACK ir_enum_font_check_cb(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM lp) {
    (void)lf; (void)tm; (void)type;
    *(bool *)lp = true;
    return 0; // found -> stop enumerating
}

static const wchar_t *resolve_hud_font_face(HDC dc) {
    if (g_hud_font_face[0] != L'\0') return g_hud_font_face;
    bool has_var = false;
    LOGFONTW lf;
    ZeroMemory(&lf, sizeof(lf));
    lf.lfCharSet = DEFAULT_CHARSET;
    wcscpy(lf.lfFaceName, L"Segoe UI Variable Text");
    EnumFontFamiliesExW(dc, &lf, ir_enum_font_check_cb, (LPARAM)&has_var, 0);
    wcscpy(g_hud_font_face, has_var ? L"Segoe UI Variable Text" : L"Segoe UI");
    return g_hud_font_face;
}

static float ir_get_window_dpi_scale(void) {
    float scale = 1.0f;
    if (g_win32_hwnd) {
        HMODULE u32 = GetModuleHandleW(L"user32.dll");
        if (u32) {
            typedef UINT (WINAPI *GetDpiForWindowFn)(HWND);
            GetDpiForWindowFn fn = (GetDpiForWindowFn)(void *)GetProcAddress(u32, "GetDpiForWindow");
            if (fn) {
                UINT dpi = fn(g_win32_hwnd);
                if (dpi >= 96 && dpi <= 384) {
                    scale = (float)dpi / 96.0f;
                }
            }
        }
    }
    if (scale < 1.0f) scale = 1.0f;
    if (scale > 2.25f) scale = 2.25f;
    return scale;
}

static void blend_pixel_over(uint8_t *dst, uint8_t pr, uint8_t pg, uint8_t pb, uint32_t a) {
    if (a == 0) return;
    if (a > 255u) a = 255u;
    uint32_t inv = 255u - a;
    dst[2] = (uint8_t)((pr * a + dst[2] * inv) / 255u);
    dst[1] = (uint8_t)((pg * a + dst[1] * inv) / 255u);
    dst[0] = (uint8_t)((pb * a + dst[0] * inv) / 255u);
    uint32_t out_a = dst[3] + ((255u - dst[3]) * a) / 255u;
    dst[3] = (uint8_t)(out_a > 255u ? 255u : out_a);
}

// Exact straight-alpha Porter-Duff OVER for transparent glass-overlay canvas (zero dark fringe on semi-transparent glow/glyphs)
static void blend_pixel_over_straight(uint8_t *dst, uint8_t pr, uint8_t pg, uint8_t pb, uint32_t a) {
    if (a == 0) return;
    if (a > 255u) a = 255u;
    uint32_t da = dst[3];
    if (da == 0) {
        dst[2] = pr;
        dst[1] = pg;
        dst[0] = pb;
        dst[3] = (uint8_t)a;
        return;
    }
    uint32_t inv_sa = 255u - a;
    uint32_t w_dst = (da * inv_sa + 127u) / 255u;
    uint32_t out_a = a + w_dst;
    if (out_a == 0) return;
    uint32_t r = (pr * a + dst[2] * w_dst + (out_a >> 1)) / out_a;
    uint32_t g = (pg * a + dst[1] * w_dst + (out_a >> 1)) / out_a;
    uint32_t b = (pb * a + dst[0] * w_dst + (out_a >> 1)) / out_a;
    dst[2] = (uint8_t)(r > 255u ? 255u : r);
    dst[1] = (uint8_t)(g > 255u ? 255u : g);
    dst[0] = (uint8_t)(b > 255u ? 255u : b);
    dst[3] = (uint8_t)(out_a > 255u ? 255u : out_a);
}

static void blend_text_pixel_straight(uint8_t *dst, uint8_t pr, uint8_t pg, uint8_t pb, uint32_t cov) {
    if (cov == 0) return;
    if (cov > 255u) cov = 255u;
    uint32_t lifted = (uint32_t)g_hud_to_srgb[(cov * 4095u) / 255u];
    if (lifted < cov) lifted = cov;
    uint32_t a = (cov * 2u + lifted) / 3u;
    blend_pixel_over_straight(dst, pr, pg, pb, a);
}

static void draw_rounded_card_bg(uint8_t *bgra, int w, int h, float radius, bool poor_net) {
    float hw = (float)w * 0.5f;
    float hh = (float)h * 0.5f;
    for (int y = 0; y < h; y++) {
        float py = fabsf(((float)y + 0.5f) - hh) - (hh - radius);
        for (int x = 0; x < w; x++) {
            float px = fabsf(((float)x + 0.5f) - hw) - (hw - radius);
            float qx = (px > 0.0f) ? px : 0.0f;
            float qy = (py > 0.0f) ? py : 0.0f;
            float inside = (px > py ? px : py);
            if (inside > 0.0f) inside = 0.0f;
            float d = sqrtf(qx * qx + qy * qy) + inside - radius;
            float cov = clampf_hud(0.5f - d, 0.0f, 1.0f);
            uint8_t *dst = bgra + ((size_t)y * (size_t)w + (size_t)x) * 4;
            if (cov <= 0.001f) {
                dst[0] = dst[1] = dst[2] = dst[3] = 0;
                continue;
            }
            // Borderless 30% dark glass fallback when GPU blur shader is unavailable
            dst[2] = poor_net ? 44 : 8;
            dst[1] = poor_net ? 24 : 12;
            dst[0] = poor_net ? 14 : 22;
            dst[3] = (uint8_t)((poor_net ? 112.0f : 77.0f) * cov);
        }
    }
}

static void clip_rounded_card_alpha(uint8_t *bgra, int w, int h, float radius) {
    float hw = (float)w * 0.5f;
    float hh = (float)h * 0.5f;
    for (int y = 0; y < h; y++) {
        float py = fabsf(((float)y + 0.5f) - hh) - (hh - radius);
        for (int x = 0; x < w; x++) {
            float px = fabsf(((float)x + 0.5f) - hw) - (hw - radius);
            float qx = (px > 0.0f) ? px : 0.0f;
            float qy = (py > 0.0f) ? py : 0.0f;
            float inside = (px > py ? px : py);
            if (inside > 0.0f) inside = 0.0f;
            float d = sqrtf(qx * qx + qy * qy) + inside - radius;
            float cov = clampf_hud(0.5f - d, 0.0f, 1.0f);
            if (cov >= 0.999f) continue;
            uint8_t *dst = bgra + ((size_t)y * (size_t)w + (size_t)x) * 4;
            if (cov <= 0.001f) {
                dst[0] = dst[1] = dst[2] = dst[3] = 0;
            } else {
                dst[3] = (uint8_t)((float)dst[3] * cov);
            }
        }
    }
}

// Draw top-flat / bottom-rounded panel (docked flush at y=ry)
static void draw_bottom_rounded_rect_over(
    uint8_t *bgra, int cw, int ch, int rx, int ry, int rw, int rh,
    float br, uint8_t pr, uint8_t pg, uint8_t pb, uint8_t pa
) {
    int y0 = (ry > 0) ? ry : 0;
    int y1 = (ry + rh < ch) ? (ry + rh) : ch;
    int x0 = (rx > 0) ? rx : 0;
    int x1 = (rx + rw < cw) ? (rx + rw) : cw;
    float lx0 = (float)rx + br;
    float lx1 = (float)(rx + rw) - br;
    float ly1 = (float)(ry + rh) - br;
    for (int y = y0; y < y1; y++) {
        float py = (float)y + 0.5f;
        for (int x = x0; x < x1; x++) {
            float px = (float)x + 0.5f;
            float cov = 1.0f;
            if (py > ly1 && px < lx0) {
                float d = sqrtf((px - lx0) * (px - lx0) + (py - ly1) * (py - ly1)) - br;
                cov = clampf_hud(0.5f - d, 0.0f, 1.0f);
            } else if (py > ly1 && px > lx1) {
                float d = sqrtf((px - lx1) * (px - lx1) + (py - ly1) * (py - ly1)) - br;
                cov = clampf_hud(0.5f - d, 0.0f, 1.0f);
            }
            if (cov <= 0.001f) continue;
            blend_pixel_over(bgra + ((size_t)y * (size_t)cw + (size_t)x) * 4,
                             pr, pg, pb, (uint32_t)((float)pa * cov));
        }
    }
}

// Draw Apple-style seamless notch with C1-continuous concave shoulder fillets + rounded bottom
static void draw_apple_notch_over(
    uint8_t *bgra, int cw, int ch, int cx, int ny, int nw, int nh,
    float ear_r, float br, uint8_t pr, uint8_t pg, uint8_t pb, uint8_t pa
) {
    if (ear_r + br > (float)nh) {
        br = (float)nh - ear_r;
        if (br < 2.0f) br = 2.0f;
    }
    int body_x0 = cx - nw / 2;
    int body_x1 = body_x0 + nw;
    draw_bottom_rounded_rect_over(bgra, cw, ch, body_x0, ny, nw, nh, br, pr, pg, pb, pa);

    // Left concave fillet [body_x0 - ear_r, body_x0] x [ny, ny + ear_r]
    int l_x0 = body_x0 - (int)ceilf(ear_r);
    int l_x1 = body_x0;
    int e_y0 = ny;
    int e_y1 = ny + (int)ceilf(ear_r);
    float lcx = (float)body_x0 - ear_r;
    float ecy = (float)ny + ear_r;
    for (int y = (e_y0 > 0 ? e_y0 : 0); y < (e_y1 < ch ? e_y1 : ch); y++) {
        float py = (float)y + 0.5f;
        for (int x = (l_x0 > 0 ? l_x0 : 0); x < (l_x1 < cw ? l_x1 : cw); x++) {
            float px = (float)x + 0.5f;
            float dist = sqrtf((px - lcx) * (px - lcx) + (py - ecy) * (py - ecy));
            float cov = clampf_hud(dist - ear_r + 0.5f, 0.0f, 1.0f);
            if (cov <= 0.001f) continue;
            blend_pixel_over(bgra + ((size_t)y * (size_t)cw + (size_t)x) * 4,
                             pr, pg, pb, (uint32_t)((float)pa * cov));
        }
    }
    // Right concave fillet [body_x1, body_x1 + ear_r] x [ny, ny + ear_r]
    int r_x0 = body_x1;
    int r_x1 = body_x1 + (int)ceilf(ear_r);
    float rcx = (float)body_x1 + ear_r;
    for (int y = (e_y0 > 0 ? e_y0 : 0); y < (e_y1 < ch ? e_y1 : ch); y++) {
        float py = (float)y + 0.5f;
        for (int x = (r_x0 > 0 ? r_x0 : 0); x < (r_x1 < cw ? r_x1 : cw); x++) {
            float px = (float)x + 0.5f;
            float dist = sqrtf((px - rcx) * (px - rcx) + (py - ecy) * (py - ecy));
            float cov = clampf_hud(dist - ear_r + 0.5f, 0.0f, 1.0f);
            if (cov <= 0.001f) continue;
            blend_pixel_over(bgra + ((size_t)y * (size_t)cw + (size_t)x) * 4,
                             pr, pg, pb, (uint32_t)((float)pa * cov));
        }
    }
}

static float seg_dist_hud(float px, float py, float ax, float ay, float bx, float by) {
    float vx = bx - ax, vy = by - ay;
    float wx = px - ax, wy = py - ay;
    float denom = vx * vx + vy * vy;
    float t = (denom > 1e-6f) ? clampf_hud((wx * vx + wy * vy) / denom, 0.0f, 1.0f) : 0.0f;
    float dx = px - (ax + t * vx);
    float dy = py - (ay + t * vy);
    return sqrtf(dx * dx + dy * dy);
}

static void draw_chevron_up_over(
    uint8_t *bgra, int cw, int ch, float cx, float cy, float half_w, float half_h,
    float stroke_r, uint8_t pr, uint8_t pg, uint8_t pb, uint8_t pa
) {
    int x0 = (int)floorf(cx - half_w - stroke_r - 2.0f);
    int x1 = (int)ceilf(cx + half_w + stroke_r + 2.0f);
    int y0 = (int)floorf(cy - half_h - stroke_r - 2.0f);
    int y1 = (int)ceilf(cy + half_h + stroke_r + 2.0f);
    if (x0 < 0) x0 = 0; if (x1 > cw) x1 = cw;
    if (y0 < 0) y0 = 0; if (y1 > ch) y1 = ch;
    for (int y = y0; y < y1; y++) {
        float py = (float)y + 0.5f;
        for (int x = x0; x < x1; x++) {
            float px = (float)x + 0.5f;
            float d1 = seg_dist_hud(px, py, cx - half_w, cy + half_h, cx, cy - half_h);
            float d2 = seg_dist_hud(px, py, cx, cy - half_h, cx + half_w, cy + half_h);
            float d = (d1 < d2) ? d1 : d2;
            float cov = clampf_hud(stroke_r + 0.5f - d, 0.0f, 1.0f);
            if (cov <= 0.001f) continue;
            blend_pixel_over(bgra + ((size_t)y * (size_t)cw + (size_t)x) * 4,
                             pr, pg, pb, (uint32_t)((float)pa * cov));
        }
    }
}

static int render_hud_spans_line(
    HDC mem_dc,
    uint8_t *mask_bgra,
    uint8_t *card_bgra,
    int card_w,
    int card_h,
    int start_x,
    int start_y,
    const HudSpan *spans,
    int span_count
) {
    int cur_x = start_x;
    for (int s = 0; s < span_count; s++) {
        int len = (int)wcslen(spans[s].text);
        if (len <= 0) continue;
        SIZE sz = {0, 0};
        GetTextExtentPoint32W(mem_dc, spans[s].text, len, &sz);

        int pad = spans[s].glow ? 7 : 1;
        int clear_x0 = (cur_x > pad) ? (cur_x - pad) : 0;
        if (clear_x0 > card_w) clear_x0 = card_w;
        int clear_x1 = (cur_x + sz.cx + pad + 1 < card_w) ? (cur_x + sz.cx + pad + 1) : card_w;
        int clear_y0 = (start_y > pad) ? (start_y - pad) : 0;
        if (clear_y0 > card_h) clear_y0 = card_h;
        int clear_y1 = (start_y + sz.cy + pad + 1 < card_h) ? (start_y + sz.cy + pad + 1) : card_h;
        if (clear_x0 >= clear_x1 || clear_y0 >= clear_y1) {
            cur_x += sz.cx;
            continue;
        }
        for (int y = clear_y0; y < clear_y1; y++) {
            memset(mask_bgra + ((size_t)y * (size_t)card_w + (size_t)clear_x0) * 4, 0,
                   (size_t)(clear_x1 - clear_x0) * 4);
        }

        TextOutW(mem_dc, cur_x, start_y, spans[s].text, len);
        GdiFlush();

        uint8_t tr = spans[s].r, tg = spans[s].g, tb = spans[s].b;

        // Multi-radius luminous neon bloom behind glowing text (Alt+Q thoát / >=90% load)
        if (spans[s].glow) {
            static const uint8_t falloff[26] = {
                255, 224, 198,   0, 162, 138,   0,   0,
                108,  92,  80,   0,   0,  60,   0,   0,
                 46,  40,  34,   0,  26,   0,   0,   0,
                  0,  18
            };
            for (int y = clear_y0; y < clear_y1; y++) {
                for (int x = clear_x0; x < clear_x1; x++) {
                    uint32_t peak = 0;
                    uint32_t soft = 0;
                    for (int dy = -5; dy <= 5; dy++) {
                        int ny = y + dy;
                        if (ny < clear_y0 || ny >= clear_y1) continue;
                        size_t row_off = (size_t)ny * (size_t)card_w;
                        int dy2 = dy * dy;
                        for (int dx = -5; dx <= 5; dx++) {
                            int r2 = dx * dx + dy2;
                            if (r2 > 25) continue;
                            int nx = x + dx;
                            if (nx < clear_x0 || nx >= clear_x1) continue;
                            uint32_t cov = mask_bgra[(row_off + (size_t)nx) * 4 + 2];
                            if (cov == 0) continue;
                            uint32_t w = falloff[r2];
                            uint32_t contrib = (cov * w) / 255u;
                            if (contrib > peak) peak = contrib;
                            soft += contrib;
                        }
                    }
                    uint32_t soft_norm = soft / 6u;
                    if (soft_norm > 255u) soft_norm = 255u;
                    uint32_t combined = (peak * 3u + soft_norm) / 4u;
                    uint32_t ga = (combined * 225u) / 255u;
                    if (ga > 0) {
                        blend_pixel_over(card_bgra + ((size_t)y * (size_t)card_w + (size_t)x) * 4,
                                         tr, tg, tb, ga);
                    }
                }
            }
        }

        uint8_t core_r = tr, core_g = tg, core_b = tb;
        if (spans[s].glow) {
            core_r = (tr + 35u > 255u) ? 255u : (uint8_t)(tr + 35u);
            core_g = (tg + 72u > 255u) ? 255u : (uint8_t)(tg + 72u);
            core_b = (tb + 82u > 255u) ? 255u : (uint8_t)(tb + 82u);
        }

        for (int y = clear_y0; y < clear_y1; y++) {
            for (int x = clear_x0; x < clear_x1; x++) {
                size_t idx = ((size_t)y * (size_t)card_w + (size_t)x) * 4;
                uint8_t cov = mask_bgra[idx + 2];
                if (cov == 0) continue;
                blend_pixel_over(card_bgra + idx, core_r, core_g, core_b, cov);
            }
        }
        cur_x += sz.cx;
    }
    return cur_x - start_x;
}

static void draw_rounded_pill_over(
    uint8_t *bgra,
    int card_w,
    int card_h,
    int rx,
    int ry,
    int rw,
    int rh,
    float radius,
    uint8_t pr,
    uint8_t pg,
    uint8_t pb,
    uint8_t pa
) {
    float hw = (float)rw * 0.5f;
    float hh = (float)rh * 0.5f;
    int y0 = (ry > 0) ? ry : 0;
    int y1 = (ry + rh < card_h) ? (ry + rh) : card_h;
    int x0 = (rx > 0) ? rx : 0;
    int x1 = (rx + rw < card_w) ? (rx + rw) : card_w;
    for (int y = y0; y < y1; y++) {
        float ly = (float)(y - ry);
        float py = fabsf((ly + 0.5f) - hh) - (hh - radius);
        for (int x = x0; x < x1; x++) {
            float lx = (float)(x - rx);
            float px = fabsf((lx + 0.5f) - hw) - (hw - radius);
            float qx = (px > 0.0f) ? px : 0.0f;
            float qy = (py > 0.0f) ? py : 0.0f;
            float inside = (px > py ? px : py);
            if (inside > 0.0f) inside = 0.0f;
            float d = sqrtf(qx * qx + qy * qy) + inside - radius;
            float cov = clampf_hud(0.5f - d, 0.0f, 1.0f);
            if (cov <= 0.001f) continue;
            blend_pixel_over(bgra + ((size_t)y * (size_t)card_w + (size_t)x) * 4,
                             pr, pg, pb, (uint32_t)((float)pa * cov));
        }
    }
}

static void pick_load_rgb(int pct, uint8_t nr, uint8_t ng, uint8_t nb, uint8_t *or_, uint8_t *og, uint8_t *ob, bool *oglow) {
    if (pct >= 90) {
        *or_ = 220; *og = 38; *ob = 38; *oglow = true;
    } else if (pct >= 70) {
        *or_ = 249; *og = 115; *ob = 22; *oglow = false;
    } else {
        *or_ = nr; *og = ng; *ob = nb; *oglow = false;
    }
}

static void upload_overlay_bgra(
    ID3D11Texture2D **tex_io,
    ID3D11ShaderResourceView **srv_io,
    int *tex_w_io,
    int *tex_h_io,
    int *draw_w_io,
    int *draw_h_io,
    const uint8_t *bgra,
    int w,
    int h
) {
    if (!*tex_io || w > *tex_w_io || h > *tex_h_io) {
        if (*srv_io) { ID3D11ShaderResourceView_Release(*srv_io); *srv_io = NULL; }
        if (*tex_io) { ID3D11Texture2D_Release(*tex_io); *tex_io = NULL; }
        int alloc_w = (w + 63) & ~63;
        int alloc_h = (h + 15) & ~15;
        D3D11_TEXTURE2D_DESC td;
        ZeroMemory(&td, sizeof(td));
        td.Width = (UINT)alloc_w;
        td.Height = (UINT)alloc_h;
        td.MipLevels = 1;
        td.ArraySize = 1;
        td.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        td.SampleDesc.Count = 1;
        td.Usage = D3D11_USAGE_DYNAMIC;
        td.BindFlags = D3D11_BIND_SHADER_RESOURCE;
        td.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
        if (SUCCEEDED(ID3D11Device_CreateTexture2D(g_d3d_dev, &td, NULL, tex_io)) && *tex_io) {
            if (SUCCEEDED(ID3D11Device_CreateShaderResourceView(g_d3d_dev, (ID3D11Resource *)*tex_io, NULL, srv_io)) && *srv_io) {
                *tex_w_io = alloc_w;
                *tex_h_io = alloc_h;
            } else {
                ID3D11Texture2D_Release(*tex_io);
                *tex_io = NULL;
                *tex_w_io = 0;
                *tex_h_io = 0;
            }
        }
    }
    if (*tex_io && *srv_io) {
        D3D11_MAPPED_SUBRESOURCE mapped;
        if (SUCCEEDED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)*tex_io, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
            for (int y = 0; y < h; y++) {
                memcpy((uint8_t *)mapped.pData + (size_t)y * mapped.RowPitch,
                       bgra + (size_t)y * (size_t)w * 4,
                       (size_t)w * 4);
            }
            ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)*tex_io, 0);
            *draw_w_io = w;
            *draw_h_io = h;
        }
    }
}

static void draw_quad_d3d11(
    ID3D11ShaderResourceView *srv, int tex_w, int tex_h,
    float px, float py, float dw, float dh
) {
    if (!srv || dw <= 0.0f || dh <= 0.0f || tex_w <= 0 || tex_h <= 0 || g_bb_w <= 0 || g_bb_h <= 0) return;
    float x0 = -1.0f + (px * 2.0f) / (float)g_bb_w;
    float y0 =  1.0f - (py * 2.0f) / (float)g_bb_h;
    float x1 = -1.0f + ((px + dw) * 2.0f) / (float)g_bb_w;
    float y1 =  1.0f - ((py + dh) * 2.0f) / (float)g_bb_h;
    float u1 = dw / (float)tex_w;
    float v1 = dh / (float)tex_h;

    D3D11_MAPPED_SUBRESOURCE mapped;
    if (SUCCEEDED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_hud_vb, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
        HudVertex *v = (HudVertex *)mapped.pData;
        v[0] = (HudVertex){ x0, y0, 0.0f, 0.0f };
        v[1] = (HudVertex){ x1, y0, u1,   0.0f };
        v[2] = (HudVertex){ x0, y1, 0.0f, v1   };
        v[3] = (HudVertex){ x1, y1, u1,   v1   };
        ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_hud_vb, 0);
    }

    D3D11_VIEWPORT vp = { 0.0f, 0.0f, (float)g_bb_w, (float)g_bb_h, 0.0f, 1.0f };
    UINT stride = sizeof(HudVertex), offset = 0;
    const float blend_factor[4] = {0, 0, 0, 0};

    if (g_hud_color_cb && SUCCEEDED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_hud_color_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
        HudColorCBData *hcb = (HudColorCBData *)mapped.pData;
        hcb->sc_hdr_pq = g_sc_hdr_pq_active ? 1u : 0u;
        hcb->sdr_white_nits = 200.0f;
        hcb->pad0 = 0.0f;
        hcb->pad1 = 0.0f;
        ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_hud_color_cb, 0);
    }

    ID3D11DeviceContext_OMSetRenderTargets(g_d3d_ctx, 1, &g_rtv, NULL);
    ID3D11DeviceContext_OMSetBlendState(g_d3d_ctx, g_hud_blend, blend_factor, 0xFFFFFFFF);
    ID3D11DeviceContext_RSSetViewports(g_d3d_ctx, 1, &vp);
    ID3D11DeviceContext_RSSetState(g_d3d_ctx, g_hud_rs);
    ID3D11DeviceContext_IASetInputLayout(g_d3d_ctx, g_hud_il);
    ID3D11DeviceContext_IASetVertexBuffers(g_d3d_ctx, 0, 1, &g_hud_vb, &stride, &offset);
    ID3D11DeviceContext_IASetPrimitiveTopology(g_d3d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D11DeviceContext_VSSetShader(g_d3d_ctx, g_hud_vs, NULL, 0);
    ID3D11DeviceContext_PSSetShader(g_d3d_ctx, g_hud_ps, NULL, 0);
    if (g_hud_color_cb) {
        ID3D11DeviceContext_PSSetConstantBuffers(g_d3d_ctx, 0, 1, &g_hud_color_cb);
    }
    ID3D11DeviceContext_PSSetSamplers(g_d3d_ctx, 0, 1, &g_hud_sampler);
    ID3D11DeviceContext_PSSetShaderResources(g_d3d_ctx, 0, 1, &srv);
    ID3D11DeviceContext_Draw(g_d3d_ctx, 4, 0);

    ID3D11ShaderResourceView *null_srv = NULL;
    ID3D11DeviceContext_PSSetShaderResources(g_d3d_ctx, 0, 1, &null_srv);
    ID3D11DeviceContext_OMSetRenderTargets(g_d3d_ctx, 0, NULL, NULL);
}

static void draw_hud_backdrop_blur_d3d11(
    int px, int py, int dw, int dh, float corner_r, float dpi_scale, bool poor_net
) {
    if (!g_hud_blur_ps || !g_hud_blur_cb || !g_hud_lin_sampler || !g_swapchain ||
        dw <= 0 || dh <= 0 || g_bb_w <= 0 || g_bb_h <= 0) {
        return;
    }
    int pad = (int)lroundf(16.0f * dpi_scale);
    if (pad < 12) pad = 12;
    int sx0 = px - pad; if (sx0 < 0) sx0 = 0;
    int sy0 = py - pad; if (sy0 < 0) sy0 = 0;
    int sx1 = px + dw + pad; if (sx1 > g_bb_w) sx1 = g_bb_w;
    int sy1 = py + dh + pad; if (sy1 > g_bb_h) sy1 = g_bb_h;
    int cap_w = sx1 - sx0;
    int cap_h = sy1 - sy0;
    if (cap_w <= 0 || cap_h <= 0) return;

    if (!g_hud_bg_tex || !g_hud_bg_srv || cap_w > g_hud_bg_w || cap_h > g_hud_bg_h) {
        if (g_hud_bg_srv) { ID3D11ShaderResourceView_Release(g_hud_bg_srv); g_hud_bg_srv = NULL; }
        if (g_hud_bg_tex) { ID3D11Texture2D_Release(g_hud_bg_tex); g_hud_bg_tex = NULL; }
        int alloc_w = (cap_w + 63) & ~63;
        int alloc_h = (cap_h + 15) & ~15;
        D3D11_TEXTURE2D_DESC td;
        ZeroMemory(&td, sizeof(td));
        td.Width = (UINT)alloc_w;
        td.Height = (UINT)alloc_h;
        td.MipLevels = 1;
        td.ArraySize = 1;
        td.Format = g_sc_format;
        td.SampleDesc.Count = 1;
        td.Usage = D3D11_USAGE_DEFAULT;
        td.BindFlags = D3D11_BIND_SHADER_RESOURCE;
        if (SUCCEEDED(ID3D11Device_CreateTexture2D(g_d3d_dev, &td, NULL, &g_hud_bg_tex)) && g_hud_bg_tex) {
            if (SUCCEEDED(ID3D11Device_CreateShaderResourceView(g_d3d_dev, (ID3D11Resource *)g_hud_bg_tex, NULL, &g_hud_bg_srv)) && g_hud_bg_srv) {
                g_hud_bg_w = alloc_w;
                g_hud_bg_h = alloc_h;
            } else {
                ID3D11Texture2D_Release(g_hud_bg_tex);
                g_hud_bg_tex = NULL;
                g_hud_bg_w = 0;
                g_hud_bg_h = 0;
            }
        }
    }
    if (!g_hud_bg_tex || !g_hud_bg_srv || g_hud_bg_w <= 0 || g_hud_bg_h <= 0) return;

    ID3D11Texture2D *bb = NULL;
    if (FAILED(IDXGISwapChain1_GetBuffer(g_swapchain, 0, &IID_ID3D11Texture2D, (void **)&bb)) || !bb) {
        return;
    }
    D3D11_TEXTURE2D_DESC bb_desc;
    ID3D11Texture2D_GetDesc(bb, &bb_desc);
    if (sx1 > (int)bb_desc.Width) sx1 = (int)bb_desc.Width;
    if (sy1 > (int)bb_desc.Height) sy1 = (int)bb_desc.Height;
    cap_w = sx1 - sx0;
    cap_h = sy1 - sy0;
    if (cap_w <= 0 || cap_h <= 0 || cap_w > g_hud_bg_w || cap_h > g_hud_bg_h) {
        ID3D11Texture2D_Release(bb);
        return;
    }
    D3D11_BOX src_box = { (UINT)sx0, (UINT)sy0, 0, (UINT)sx1, (UINT)sy1, 1 };
    ID3D11DeviceContext_CopySubresourceRegion(g_d3d_ctx, (ID3D11Resource *)g_hud_bg_tex, 0, 0, 0, 0,
                                              (ID3D11Resource *)bb, 0, &src_box);
    ID3D11Texture2D_Release(bb);

    float x0 = -1.0f + ((float)px * 2.0f) / (float)g_bb_w;
    float y0 =  1.0f - ((float)py * 2.0f) / (float)g_bb_h;
    float x1 = -1.0f + ((float)(px + dw) * 2.0f) / (float)g_bb_w;
    float y1 =  1.0f - ((float)(py + dh) * 2.0f) / (float)g_bb_h;

    D3D11_MAPPED_SUBRESOURCE mapped;
    if (SUCCEEDED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_hud_vb, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
        HudVertex *v = (HudVertex *)mapped.pData;
        v[0] = (HudVertex){ x0, y0, 0.0f, 0.0f };
        v[1] = (HudVertex){ x1, y0, 1.0f, 0.0f };
        v[2] = (HudVertex){ x0, y1, 0.0f, 1.0f };
        v[3] = (HudVertex){ x1, y1, 1.0f, 1.0f };
        ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_hud_vb, 0);
    }

    if (SUCCEEDED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_hud_blur_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped))) {
        HudBlurCBData *cb = (HudBlurCBData *)mapped.pData;
        cb->hud_w = (float)dw;
        cb->hud_h = (float)dh;
        cb->bg_ox = (float)(px - sx0);
        cb->bg_oy = (float)(py - sy0);
        cb->inv_bg_w = 1.0f / (float)g_hud_bg_w;
        cb->inv_bg_h = 1.0f / (float)g_hud_bg_h;
        cb->bg_uv_max_x = ((float)cap_w - 0.5f) / (float)g_hud_bg_w;
        cb->bg_uv_max_y = ((float)cap_h - 0.5f) / (float)g_hud_bg_h;
        cb->corner_r = corner_r;
        cb->blur_r = 7.5f * dpi_scale;
        cb->tint_a = poor_net ? 0.44f : 0.30f;
        cb->pad0 = 0.0f;
        cb->tint_r = poor_net ? (44.0f / 255.0f) : (8.0f / 255.0f);
        cb->tint_g = poor_net ? (24.0f / 255.0f) : (12.0f / 255.0f);
        cb->tint_b = poor_net ? (14.0f / 255.0f) : (22.0f / 255.0f);
        cb->pad1 = 0.0f;
        ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_hud_blur_cb, 0);
    }

    D3D11_VIEWPORT vp = { 0.0f, 0.0f, (float)g_bb_w, (float)g_bb_h, 0.0f, 1.0f };
    UINT stride = sizeof(HudVertex), offset = 0;
    const float blend_factor[4] = {0, 0, 0, 0};

    ID3D11DeviceContext_OMSetRenderTargets(g_d3d_ctx, 1, &g_rtv, NULL);
    ID3D11DeviceContext_OMSetBlendState(g_d3d_ctx, g_hud_blend, blend_factor, 0xFFFFFFFF);
    ID3D11DeviceContext_RSSetViewports(g_d3d_ctx, 1, &vp);
    ID3D11DeviceContext_RSSetState(g_d3d_ctx, g_hud_rs);
    ID3D11DeviceContext_IASetInputLayout(g_d3d_ctx, g_hud_il);
    ID3D11DeviceContext_IASetVertexBuffers(g_d3d_ctx, 0, 1, &g_hud_vb, &stride, &offset);
    ID3D11DeviceContext_IASetPrimitiveTopology(g_d3d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D11DeviceContext_VSSetShader(g_d3d_ctx, g_hud_vs, NULL, 0);
    ID3D11DeviceContext_PSSetShader(g_d3d_ctx, g_hud_blur_ps, NULL, 0);
    ID3D11DeviceContext_PSSetConstantBuffers(g_d3d_ctx, 0, 1, &g_hud_blur_cb);
    ID3D11DeviceContext_PSSetSamplers(g_d3d_ctx, 0, 1, &g_hud_lin_sampler);
    ID3D11DeviceContext_PSSetShaderResources(g_d3d_ctx, 0, 1, &g_hud_bg_srv);
    ID3D11DeviceContext_Draw(g_d3d_ctx, 4, 0);

    ID3D11ShaderResourceView *null_srv = NULL;
    ID3D11DeviceContext_PSSetShaderResources(g_d3d_ctx, 0, 1, &null_srv);
    ID3D11DeviceContext_OMSetRenderTargets(g_d3d_ctx, 0, NULL, NULL);
}

// 2x supersampled CLEARTYPE_NATURAL_QUALITY + 2x2 luminance filter + straight-alpha neon & dark-halo HUD text renderer.
// Guarantees crisp legibility over 30% frosted-glass blur on both dark game and bright white desktop scenes.
static bool hud_span_is_emphasized(const HudSpan *sp) {
    return sp->bold || sp->glow;
}

static int render_hud_spans_line_ss(
    HDC mem_dc,
    HFONT font_label_ss,
    HFONT font_value_ss,
    uint8_t *mask_ss_bgra,
    uint8_t *cov_1x,
    uint8_t *card_bgra,
    int card_w,
    int card_h,
    int start_x_ss,
    int start_y,
    const HudSpan *spans,
    int span_count
) {
    int ss_w = card_w * 2;
    int ss_h = card_h * 2;
    int cur_x_ss = start_x_ss;
    int start_y_ss = start_y * 2;

    for (int s = 0; s < span_count; s++) {
        int len = (int)wcslen(spans[s].text);
        if (len <= 0) continue;
        SelectObject(mem_dc, hud_span_is_emphasized(&spans[s]) ? font_value_ss : font_label_ss);
        SIZE sz = {0, 0};
        GetTextExtentPoint32W(mem_dc, spans[s].text, len, &sz);

        int pad = spans[s].glow ? 7 : 2;
        int x0 = (cur_x_ss / 2 > pad) ? (cur_x_ss / 2 - pad) : 0;
        if (x0 > card_w) x0 = card_w;
        int x1 = ((cur_x_ss + sz.cx + 1) / 2 + pad + 1 < card_w) ? ((cur_x_ss + sz.cx + 1) / 2 + pad + 1) : card_w;
        int y0 = (start_y > pad) ? (start_y - pad) : 0;
        if (y0 > card_h) y0 = card_h;
        int y1 = (start_y + (sz.cy + 1) / 2 + pad + 1 < card_h) ? (start_y + (sz.cy + 1) / 2 + pad + 1) : card_h;
        if (x0 >= x1 || y0 >= y1) {
            cur_x_ss += sz.cx;
            continue;
        }

        int sx0 = x0 * 2, sx1 = x1 * 2;
        int sy0 = y0 * 2, sy1 = y1 * 2;
        if (sx1 > ss_w) sx1 = ss_w;
        if (sy1 > ss_h) sy1 = ss_h;
        for (int sy = sy0; sy < sy1; sy++) {
            memset(mask_ss_bgra + ((size_t)sy * (size_t)ss_w + (size_t)sx0) * 4, 0,
                   (size_t)(sx1 - sx0) * 4);
        }

        TextOutW(mem_dc, cur_x_ss, start_y_ss, spans[s].text, len);
        GdiFlush();

        // Box-downsample 2x2 ClearType RGB subpixels -> smooth grayscale coverage (0..255, zero color fringing)
        for (int y = y0; y < y1; y++) {
            size_t r0 = (size_t)(y * 2) * (size_t)ss_w;
            size_t r1 = (size_t)(y * 2 + 1) * (size_t)ss_w;
            uint8_t *crow = cov_1x + (size_t)y * (size_t)card_w;
            for (int x = x0; x < x1; x++) {
                const uint8_t *p00 = mask_ss_bgra + (r0 + (size_t)(x * 2)) * 4;
                const uint8_t *p10 = p00 + 4;
                const uint8_t *p01 = mask_ss_bgra + (r1 + (size_t)(x * 2)) * 4;
                const uint8_t *p11 = p01 + 4;
                uint32_t l00 = (p00[2] * 77u + p00[1] * 150u + p00[0] * 29u) >> 8;
                uint32_t l10 = (p10[2] * 77u + p10[1] * 150u + p10[0] * 29u) >> 8;
                uint32_t l01 = (p01[2] * 77u + p01[1] * 150u + p01[0] * 29u) >> 8;
                uint32_t l11 = (p11[2] * 77u + p11[1] * 150u + p11[0] * 29u) >> 8;
                uint32_t avg = (l00 + l10 + l01 + l11 + 2u) >> 2;
                crow[x] = (uint8_t)(avg > 255u ? 255u : avg);
            }
        }

        uint8_t tr = spans[s].r, tg = spans[s].g, tb = spans[s].b;

        // Crisp dark anchor halo under EVERY glyph so light/neon text stays ultra-legible at 30% blur even over pure white
        for (int y = y0; y < y1; y++) {
            const uint8_t *crow = cov_1x + (size_t)y * (size_t)card_w;
            for (int x = x0; x < x1; x++) {
                uint32_t cov = crow[x];
                if (cov < 14u) continue;
                uint32_t a_down = (cov * (spans[s].glow ? 190u : 205u)) / 255u;
                uint32_t a_card = (cov * (spans[s].glow ? 120u : 115u)) / 255u;
                uint32_t a_diag = (cov * 82u) / 255u;
                if (y + 1 < card_h) {
                    blend_pixel_over_straight(card_bgra + ((size_t)(y + 1) * (size_t)card_w + (size_t)x) * 4, 0, 0, 0, a_down);
                }
                if (x > 0) {
                    blend_pixel_over_straight(card_bgra + ((size_t)y * (size_t)card_w + (size_t)(x - 1)) * 4, 0, 0, 0, a_card);
                }
                if (x + 1 < card_w) {
                    blend_pixel_over_straight(card_bgra + ((size_t)y * (size_t)card_w + (size_t)(x + 1)) * 4, 0, 0, 0, a_card);
                }
                if (y > 0) {
                    blend_pixel_over_straight(card_bgra + ((size_t)(y - 1) * (size_t)card_w + (size_t)x) * 4, 0, 0, 0, a_card);
                }
                if (!spans[s].glow && y + 1 < card_h) {
                    if (x > 0) {
                        blend_pixel_over_straight(card_bgra + ((size_t)(y + 1) * (size_t)card_w + (size_t)(x - 1)) * 4, 0, 0, 0, a_diag);
                    }
                    if (x + 1 < card_w) {
                        blend_pixel_over_straight(card_bgra + ((size_t)(y + 1) * (size_t)card_w + (size_t)(x + 1)) * 4, 0, 0, 0, a_diag);
                    }
                }
            }
        }

        // Multi-radius luminous neon bloom behind glowing spans (CPU/RAM, [Direct/Relay], Ping, Alt+G, Alt+Q)
        if (spans[s].glow) {
            static const uint8_t falloff[17] = {
                255, 224, 192,   0, 152, 126,   0,   0,
                 92,  76,  64,   0,   0,  46,   0,   0,
                 32
            };
            for (int y = y0; y < y1; y++) {
                for (int x = x0; x < x1; x++) {
                    uint32_t peak = 0;
                    uint32_t soft = 0;
                    for (int dy = -4; dy <= 4; dy++) {
                        int ny = y + dy;
                        if (ny < y0 || ny >= y1) continue;
                        const uint8_t *nrow = cov_1x + (size_t)ny * (size_t)card_w;
                        int dy2 = dy * dy;
                        for (int dx = -4; dx <= 4; dx++) {
                            int r2 = dx * dx + dy2;
                            if (r2 > 16) continue;
                            int nx = x + dx;
                            if (nx < x0 || nx >= x1) continue;
                            uint32_t cov = nrow[nx];
                            if (cov == 0) continue;
                            uint32_t w = falloff[r2];
                            uint32_t contrib = (cov * w) / 255u;
                            if (contrib > peak) peak = contrib;
                            soft += contrib;
                        }
                    }
                    uint32_t soft_norm = soft / 5u;
                    if (soft_norm > 255u) soft_norm = 255u;
                    uint32_t combined = (peak * 3u + soft_norm) / 4u;
                    uint32_t ga = (combined * 195u) / 255u;
                    if (ga > 0) {
                        blend_pixel_over_straight(card_bgra + ((size_t)y * (size_t)card_w + (size_t)x) * 4,
                                                  tr, tg, tb, ga);
                    }
                }
            }
        }

        uint8_t core_r = tr, core_g = tg, core_b = tb;
        if (spans[s].glow) {
            // Hue-preserving 32% white-core tint so silver-gray OFF stays crisp silver without turning cyan
            core_r = (uint8_t)(tr + ((255u - tr) * 32u) / 100u);
            core_g = (uint8_t)(tg + ((255u - tg) * 32u) / 100u);
            core_b = (uint8_t)(tb + ((255u - tb) * 32u) / 100u);
        }

        for (int y = y0; y < y1; y++) {
            const uint8_t *crow = cov_1x + (size_t)y * (size_t)card_w;
            for (int x = x0; x < x1; x++) {
                uint32_t cov = crow[x];
                if (cov == 0) continue;
                blend_text_pixel_straight(card_bgra + ((size_t)y * (size_t)card_w + (size_t)x) * 4,
                                          core_r, core_g, core_b, cov);
            }
        }
        cur_x_ss += sz.cx;
    }
    return cur_x_ss - start_x_ss;
}

static void rebuild_hud_texture(void) {
    if (!g_d3d_dev || !g_d3d_ctx) return;
    init_hud_gamma_luts();

    HDC screen_dc = GetDC(NULL);
    HDC mem_dc = CreateCompatibleDC(screen_dc);
    const wchar_t *face = resolve_hud_font_face(mem_dc);

    float dpi_scale = ir_get_window_dpi_scale();
    int font_px = (int)lroundf(11.2f * dpi_scale);
    if (g_bb_h >= 1600 && font_px < 14) font_px = 14;
    if (g_bb_w > 0 && g_bb_w < 840 && font_px > 12) font_px = 12;
    if (font_px < 11) font_px = 11;
    if (font_px > 24) font_px = 24;

    int ss_px = font_px * 2;
    if (!g_hud_label_font_ss || !g_hud_value_font_ss || g_hud_font_ss_px != ss_px) {
        if (g_hud_label_font_ss) DeleteObject(g_hud_label_font_ss);
        if (g_hud_value_font_ss) DeleteObject(g_hud_value_font_ss);
        g_hud_label_font_ss = CreateFontW(
            -ss_px, 0, 0, 0, FW_MEDIUM, FALSE, FALSE, FALSE,
            DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_NATURAL_QUALITY, DEFAULT_PITCH | FF_SWISS, face
        );
        g_hud_value_font_ss = CreateFontW(
            -ss_px, 0, 0, 0, FW_SEMIBOLD, FALSE, FALSE, FALSE,
            DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_NATURAL_QUALITY, DEFAULT_PITCH | FF_SWISS, face
        );
        g_hud_font_ss_px = ss_px;
    }

    int rw = (g_stream_w > 0) ? g_stream_w : (g_opts.width > 0 ? g_opts.width : 1920);
    int rh = (g_stream_h > 0) ? g_stream_h : (g_opts.height > 0 ? g_opts.height : 1080);
    int host_hz = (g_opts.fps > 0) ? g_opts.fps : 60;
    int disp_fps = (int)(g_hud_fps + 0.5f);

    // Split active codec name into base ("HEVC"/"H.264"/"AV1") + chroma ("4:4:4" / "4:2:0")
    char codec_copy[24];
    CODEC_LOCK();
    strncpy(codec_copy, g_active_codec_name, sizeof(codec_copy) - 1);
    codec_copy[sizeof(codec_copy) - 1] = '\0';
    CODEC_UNLOCK();
    bool is_444 = (strstr(codec_copy, "4:4:4") != NULL);
    wchar_t w_base_codec[16] = L"H.264";
    if (strncmp(codec_copy, "HEVC", 4) == 0) wcscpy(w_base_codec, L"HEVC");
    else if (strncmp(codec_copy, "AV1", 3) == 0) wcscpy(w_base_codec, L"AV1");
    else wcscpy(w_base_codec, L"H.264");
    const wchar_t *w_chroma = is_444 ? L"4:4:4" : L"4:2:0";

    int cpu_pct = atomic_load(&g_host_cpu_pct);
    int ram_pct = atomic_load(&g_host_ram_pct);
    wchar_t w_cpu[16], w_ram[16];
    if (cpu_pct >= 0) swprintf(w_cpu, 16, L"%d%%", cpu_pct);
    else wcscpy(w_cpu, L"--%");
    if (ram_pct >= 0) swprintf(w_ram, 16, L"%d%%", ram_pct);
    else wcscpy(w_ram, L"--%");

    uint8_t cpu_r, cpu_g, cpu_b, ram_r, ram_g, ram_b;
    bool cpu_glow = false, ram_glow = false;
    pick_load_rgb(cpu_pct, 34, 211, 238, &cpu_r, &cpu_g, &cpu_b, &cpu_glow);
    pick_load_rgb(ram_pct, 192, 132, 252, &ram_r, &ram_g, &ram_b, &ram_glow);
    // Always neon glow on CPU (Cyan) and RAM (Violet) so both stay crisp on 30% blur
    cpu_glow = true;
    ram_glow = true;

    bool is_relay = (g_opts.is_relay != 0);
    const wchar_t *l1_route = is_relay ? L"Relay" : L"Direct";
    uint8_t route_r = is_relay ? 250 : 34;
    uint8_t route_g = is_relay ? 196 : 212;
    uint8_t route_b = is_relay ? 24  : 122;

    uint8_t ping_r = 34, ping_g = 212, ping_b = 122;
    if (g_hud_rtt_ms >= 100) {
        ping_r = 255; ping_g = 72; ping_b = 96;
    } else if (g_hud_rtt_ms >= 40) {
        ping_r = 250; ping_g = 196; ping_b = 24;
    }

    bool gm_on = (atomic_load(&g_tb_session_gm) != 0);
    uint8_t gm_r = gm_on ? 0   : 184;
    uint8_t gm_g = gm_on ? 232 : 196;
    uint8_t gm_b = gm_on ? 135 : 212;

    wchar_t w_res[32], w_hz[16], w_codec_sp[20], w_fps[24];
    swprintf(w_res, 32, L"%dx%d ", rw, rh);
    swprintf(w_hz, 16, L"%dHz", host_hz);
    swprintf(w_codec_sp, 20, L"%ls ", w_base_codec);
    swprintf(w_fps, 24, L"%d FPS", disp_fps);

    wchar_t w_br[24], w_dec[24], w_ping[24];
    swprintf(w_br, 24, L"%.1f Mbps", (double)g_hud_mbps);
    swprintf(w_dec, 24, L"%.1f ms", (double)g_hud_dec_ms);
    swprintf(w_ping, 24, L"%u ms", g_hud_rtt_ms);

    atomic_exchange(&g_hud_dirty, false);

    char xfer_utf8[256] = "";
    bool xfer_err = false;
    bool xfer_cancellable = false;
    XFER_LOCK();
    if (g_xfer_banner[0]) {
        snprintf(xfer_utf8, sizeof(xfer_utf8), "%s", g_xfer_banner);
        xfer_err = g_xfer_is_err;
        xfer_cancellable = g_xfer_cancellable;
    }
    XFER_UNLOCK();

    bool has_xfer = (xfer_utf8[0] != '\0');
    bool conn_poor_now = atomic_load(&g_conn_poor);
    wchar_t w_xfer[256] = L"";
    if (has_xfer) {
        MultiByteToWideChar(CP_UTF8, 0, xfer_utf8, -1, w_xfer, 256);
    }

    // HUD visible ONLY when toolbar is collapsed!
    bool show_hud = atomic_load(&g_show_hud) && !atomic_load(&g_tb_expanded);

    // Row 1: CPU: 34% | 1920x1080 [60Hz] · HEVC [4:2:0] · 60 FPS · [Direct] · Alt+G: Game Mode
    HudSpan line1[15] = {
        { L"CPU: ",    cpu_r, cpu_g, cpu_b, cpu_glow, true  },
        { w_cpu,       cpu_r, cpu_g, cpu_b, cpu_glow, true  },
        { L" | ",      212,   222,   236,   false,    false },
        { w_res,       255,   255,   255,   false,    false },
        { L"[",        218,   228,   240,   false,    false },
        { w_hz,        255,   255,   255,   false,    true  },
        { L"]",        218,   228,   240,   false,    false },
        { L" \u00B7 ", 212,   222,   236,   false,    false },
        { w_codec_sp,  255,   255,   255,   false,    false },
        { L"[",        218,   228,   240,   false,    false },
        { w_chroma,    255,   255,   255,   false,    true  },
        { L"]",        218,   228,   240,   false,    false },
        { L" \u00B7 ", 212,   222,   236,   false,    false },
        { w_fps,       255,   255,   255,   false,    false },
        { L" \u00B7 ", 212,   222,   236,   false,    false },
    };
    HudSpan line1_tail[5] = {
        { L"[",                   218,     228,     240,     false, false },
        { l1_route,               route_r, route_g, route_b, true,  true  },
        { L"]",                   218,     228,     240,     false, false },
        { L" \u00B7 ",            212,     222,     236,     false, false },
        { L"Alt+G: Game Mode",    gm_r,    gm_g,    gm_b,    true,  true  },
    };

    // Row 2: RAM: 58% | Bitrate [35.4 Mbps] · Decode [0.4 ms] · Ping [1 ms] · Alt+Q: Thoát
    HudSpan line2[19] = {
        { L"RAM: ",       ram_r, ram_g, ram_b, ram_glow, true  },
        { w_ram,          ram_r, ram_g, ram_b, ram_glow, true  },
        { L" | ",         212,   222,   236,   false,    false },
        { L"Bitrate ",    232,   240,   250,   false,    false },
        { L"[",           218,   228,   240,   false,    false },
        { w_br,           255,   255,   255,   false,    true  },
        { L"]",           218,   228,   240,   false,    false },
        { L" \u00B7 ",    212,   222,   236,   false,    false },
        { L"Decode ",     232,   240,   250,   false,    false },
        { L"[",           218,   228,   240,   false,    false },
        { w_dec,          255,   255,   255,   false,    true  },
        { L"]",           218,   228,   240,   false,    false },
        { L" \u00B7 ",    212,   222,   236,   false,    false },
        { L"Ping ",       232,   240,   250,   false,    false },
        { L"[",           218,   228,   240,   false,    false },
        { w_ping,         ping_r, ping_g, ping_b, true,  true  },
        { L"]",           218,   228,   240,   false,    false },
        { L" \u00B7 ",    212,   222,   236,   false,    false },
        { L"Alt+Q: Tho\u00E1t", 255, 36, 72, true, true },
    };
    HudSpan line2_poor[1] = {
        { L" \u00B7 M\u1EA1ng y\u1EBFu", 251, 191, 36, true, true },
    };
    HudSpan line3[1] = {
        { w_xfer, xfer_err ? 248 : 52, xfer_err ? 113 : 211, xfer_err ? 113 : 153, false, true },
    };
    const wchar_t *cancel_label = L"\u00D7 H\u1EE7y";
    HudSpan cancel_span[1] = {
        { cancel_label, 255, 255, 255, false, true },
    };

    HGDIOBJ old_font = SelectObject(mem_dc, g_hud_value_font_ss);

    int w1_ss = 0, w2_ss = 0, w3_ss = 0;
    int btn_gap = (int)lroundf(8.0f * dpi_scale);
    int btn_pad_x = (int)lroundf(6.0f * dpi_scale);
    int btn_w = 0;
    TEXTMETRICW tm;
    GetTextMetricsW(mem_dc, &tm);
    int line_h = (tm.tmHeight + 1) / 2;
    if (show_hud) {
        for (int i = 0; i < 15; i++) {
            SelectObject(mem_dc, hud_span_is_emphasized(&line1[i]) ? g_hud_value_font_ss : g_hud_label_font_ss);
            SIZE sz = {0, 0};
            GetTextExtentPoint32W(mem_dc, line1[i].text, (int)wcslen(line1[i].text), &sz);
            w1_ss += sz.cx;
        }
        for (int i = 0; i < 5; i++) {
            SelectObject(mem_dc, hud_span_is_emphasized(&line1_tail[i]) ? g_hud_value_font_ss : g_hud_label_font_ss);
            SIZE sz = {0, 0};
            GetTextExtentPoint32W(mem_dc, line1_tail[i].text, (int)wcslen(line1_tail[i].text), &sz);
            w1_ss += sz.cx;
        }
        for (int i = 0; i < 19; i++) {
            SelectObject(mem_dc, hud_span_is_emphasized(&line2[i]) ? g_hud_value_font_ss : g_hud_label_font_ss);
            SIZE sz = {0, 0};
            GetTextExtentPoint32W(mem_dc, line2[i].text, (int)wcslen(line2[i].text), &sz);
            w2_ss += sz.cx;
        }
        if (conn_poor_now) {
            SelectObject(mem_dc, g_hud_value_font_ss);
            SIZE sz = {0, 0};
            GetTextExtentPoint32W(mem_dc, line2_poor[0].text, (int)wcslen(line2_poor[0].text), &sz);
            w2_ss += sz.cx;
        }
    }
    if (has_xfer) {
        SelectObject(mem_dc, g_hud_value_font_ss);
        SIZE sz = {0, 0};
        GetTextExtentPoint32W(mem_dc, line3[0].text, (int)wcslen(line3[0].text), &sz);
        w3_ss = sz.cx;
        if (xfer_cancellable) {
            SIZE bsz = {0, 0};
            GetTextExtentPoint32W(mem_dc, cancel_label, (int)wcslen(cancel_label), &bsz);
            btn_w = (bsz.cx + 1) / 2 + btn_pad_x * 2;
            w3_ss += (btn_gap + btn_w) * 2;
        }
    }

    int line_count = (show_hud ? 2 : 0) + (has_xfer ? 1 : 0);
    if (line_count == 0) {
        SelectObject(mem_dc, old_font);
        DeleteDC(mem_dc);
        ReleaseDC(NULL, screen_dc);
        g_hud_draw_w = 0;
        g_hud_draw_h = 0;
        XFER_LOCK();
        g_xfer_cancel_rect.left = g_xfer_cancel_rect.top = g_xfer_cancel_rect.right = g_xfer_cancel_rect.bottom = 0;
        XFER_UNLOCK();
        return;
    }

    int max_w = (w1_ss + 1) / 2;
    int w2 = (w2_ss + 1) / 2;
    int w3 = (w3_ss + 1) / 2;
    if (w2 > max_w) max_w = w2;
    if (w3 > max_w) max_w = w3;

    int pad_x = (int)lroundf(11.0f * dpi_scale);
    int pad_y = (int)lroundf(6.0f * dpi_scale);
    int gap_y = (int)lroundf(3.0f * dpi_scale);
    int card_w = max_w + pad_x * 2 + 4;
    int card_h = line_h * line_count + gap_y * (line_count - 1) + pad_y * 2;
    if (card_w < 64) card_w = 64;
    if (card_h < 24) card_h = 24;
    if (card_w > 1600) card_w = 1600;
    if (card_h > 320) card_h = 320;
    float corner_r = 9.0f * dpi_scale;
    g_hud_poor_net = (conn_poor_now || xfer_err);
    g_hud_corner_r = corner_r;
    g_hud_dpi_scale = dpi_scale;

    int ss_w = card_w * 2;
    int ss_h = card_h * 2;
    BITMAPINFO bmi;
    ZeroMemory(&bmi, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = ss_w;
    bmi.bmiHeader.biHeight = -ss_h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    uint8_t *mask_ss_bits = NULL;
    HBITMAP dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, (void **)&mask_ss_bits, NULL, 0);
    if (!dib || !mask_ss_bits) {
        SelectObject(mem_dc, old_font);
        DeleteDC(mem_dc);
        ReleaseDC(NULL, screen_dc);
        return;
    }

    HGDIOBJ old_bmp = SelectObject(mem_dc, dib);
    SetBkMode(mem_dc, TRANSPARENT);
    SetTextColor(mem_dc, RGB(255, 255, 255));

    uint8_t *card_bgra = (uint8_t *)calloc((size_t)card_w * (size_t)card_h, 4);
    uint8_t *cov_1x = (uint8_t *)calloc((size_t)card_w * (size_t)card_h, 1);
    if (card_bgra && cov_1x) {
        // When GPU backdrop blur shader is active, keep overlay canvas transparent (glass pass renders behind it);
        // otherwise draw borderless 30% dark fallback card.
        if (!g_hud_blur_ps) {
            draw_rounded_card_bg(card_bgra, card_w, card_h, corner_r, conn_poor_now || xfer_err);
        }
        int cur_y = pad_y;
        if (show_hud) {
            int dx_ss = render_hud_spans_line_ss(mem_dc, g_hud_label_font_ss, g_hud_value_font_ss,
                                                 mask_ss_bits, cov_1x, card_bgra, card_w, card_h,
                                                 pad_x * 2, cur_y, line1, 15);
            render_hud_spans_line_ss(mem_dc, g_hud_label_font_ss, g_hud_value_font_ss,
                                     mask_ss_bits, cov_1x, card_bgra, card_w, card_h,
                                     pad_x * 2 + dx_ss, cur_y, line1_tail, 5);
            cur_y += line_h + gap_y;
            int dx2_ss = render_hud_spans_line_ss(mem_dc, g_hud_label_font_ss, g_hud_value_font_ss,
                                                  mask_ss_bits, cov_1x, card_bgra, card_w, card_h,
                                                  pad_x * 2, cur_y, line2, 19);
            if (conn_poor_now) {
                render_hud_spans_line_ss(mem_dc, g_hud_label_font_ss, g_hud_value_font_ss,
                                         mask_ss_bits, cov_1x, card_bgra, card_w, card_h,
                                         pad_x * 2 + dx2_ss, cur_y, line2_poor, 1);
            }
            cur_y += line_h + gap_y;
        }
        if (has_xfer) {
            int text_x = pad_x;
            if (xfer_cancellable && btn_w > 0) {
                int bx = pad_x;
                int by = (cur_y > 2) ? (cur_y - 2) : 0;
                int bh = line_h + 4;
                if (by + bh > card_h - 2) bh = card_h - 2 - by;
                draw_rounded_pill_over(card_bgra, card_w, card_h, bx, by, btn_w, bh, 5.0f * dpi_scale, 225, 45, 72, 235);
                render_hud_spans_line_ss(mem_dc, g_hud_label_font_ss, g_hud_value_font_ss,
                                         mask_ss_bits, cov_1x, card_bgra, card_w, card_h,
                                         (bx + btn_pad_x) * 2, cur_y, cancel_span, 1);
                XFER_LOCK();
                g_xfer_cancel_rect.left = 14 + bx;
                g_xfer_cancel_rect.top = 14 + by;
                g_xfer_cancel_rect.right = 14 + bx + btn_w;
                g_xfer_cancel_rect.bottom = 14 + by + bh;
                XFER_UNLOCK();
                text_x = bx + btn_w + btn_gap;
            } else {
                XFER_LOCK();
                g_xfer_cancel_rect.left = g_xfer_cancel_rect.top = g_xfer_cancel_rect.right = g_xfer_cancel_rect.bottom = 0;
                XFER_UNLOCK();
            }
            render_hud_spans_line_ss(mem_dc, g_hud_label_font_ss, g_hud_value_font_ss,
                                     mask_ss_bits, cov_1x, card_bgra, card_w, card_h,
                                     text_x * 2, cur_y, line3, 1);
        } else {
            XFER_LOCK();
            g_xfer_cancel_rect.left = g_xfer_cancel_rect.top = g_xfer_cancel_rect.right = g_xfer_cancel_rect.bottom = 0;
            XFER_UNLOCK();
        }
        if (g_hud_blur_ps) {
            clip_rounded_card_alpha(card_bgra, card_w, card_h, corner_r);
        }

        upload_overlay_bgra(&g_hud_tex, &g_hud_srv, &g_hud_tex_w, &g_hud_tex_h,
                            &g_hud_draw_w, &g_hud_draw_h, card_bgra, card_w, card_h);
    }
    free(cov_1x);
    free(card_bgra);

    SelectObject(mem_dc, old_bmp);
    SelectObject(mem_dc, old_font);
    DeleteObject(dib);
    DeleteDC(mem_dc);
    ReleaseDC(NULL, screen_dc);
}

static void show_session_toast(const wchar_t *msg) {
    AcquireSRWLockExclusive(&g_tb_lock);
    wcsncpy(g_toast_text, msg ? msg : L"", 127);
    g_toast_text[127] = L'\0';
    g_toast_until_ns = SDL_GetTicksNS() + 1600000000ULL;
    ReleaseSRWLockExclusive(&g_tb_lock);
    atomic_store(&g_toast_dirty, true);
    wake_render_thread(false, true);
}

static bool has_active_toast(void) {
    bool active = false;
    uint64_t now = SDL_GetTicksNS();
    AcquireSRWLockShared(&g_tb_lock);
    active = (g_toast_text[0] != L'\0' && now < g_toast_until_ns);
    ReleaseSRWLockShared(&g_tb_lock);
    return active;
}

enum TbIconId {
    TB_ICON_GAMEPAD = 1,
    TB_ICON_TUNE,
    TB_ICON_MONITOR,
    TB_ICON_VSYNC,
    TB_ICON_AUDIO_ON,
    TB_ICON_AUDIO_OFF,
    TB_ICON_GATHER,
    TB_ICON_HUD,
    TB_ICON_EXIT
};

static float sdf_min(float a, float b) { return (a < b) ? a : b; }
static float sdf_max(float a, float b) { return (a > b) ? a : b; }

static float sdf_rbox(float px, float py, float cx, float cy, float hw, float hh, float r) {
    float qx = fabsf(px - cx) - (hw - r);
    float qy = fabsf(py - cy) - (hh - r);
    float mx = (qx > 0.0f) ? qx : 0.0f;
    float my = (qy > 0.0f) ? qy : 0.0f;
    float in_d = (qx > qy) ? qx : qy;
    if (in_d > 0.0f) in_d = 0.0f;
    return sqrtf(mx * mx + my * my) + in_d - r;
}

static float sdf_circle(float px, float py, float cx, float cy, float r) {
    float dx = px - cx, dy = py - cy;
    return sqrtf(dx * dx + dy * dy) - r;
}

static float sdf_arc_stroke(float px, float py, float cx, float cy, float r, float a_mid, float a_half, float stroke_r) {
    float dx = px - cx, dy = py - cy;
    float ang = atan2f(dy, dx);
    float diff = ang - a_mid;
    while (diff > 3.14159265f) diff -= 6.28318530f;
    while (diff < -3.14159265f) diff += 6.28318530f;
    if (fabsf(diff) <= a_half) {
        return fabsf(sqrtf(dx * dx + dy * dy) - r) - stroke_r;
    }
    float end_a = (diff > 0.0f) ? (a_mid + a_half) : (a_mid - a_half);
    float ex = cx + cosf(end_a) * r;
    float ey = cy + sinf(end_a) * r;
    return sdf_circle(px, py, ex, ey, stroke_r);
}

static void draw_tb_icon_over(
    uint8_t *bgra, int cw, int ch,
    float cx, float cy, float sz,
    int icon_id,
    uint8_t pr, uint8_t pg, uint8_t pb, uint8_t pa
) {
    float half = sz * 0.5f;
    if (half < 3.0f) return;
    int x0 = (int)floorf(cx - half - 2.0f);
    int x1 = (int)ceilf(cx + half + 2.0f);
    int y0 = (int)floorf(cy - half - 2.0f);
    int y1 = (int)ceilf(cy + half + 2.0f);
    if (x0 < 0) x0 = 0; if (x1 > cw) x1 = cw;
    if (y0 < 0) y0 = 0; if (y1 > ch) y1 = ch;

    float inv_h = 1.0f / half;
    for (int y = y0; y < y1; y++) {
        float v = ((float)y + 0.5f - cy) * inv_h;
        for (int x = x0; x < x1; x++) {
            float u = ((float)x + 0.5f - cx) * inv_h;
            float d = 10.0f;
            switch (icon_id) {
                case TB_ICON_GAMEPAD: {
                    float body = fabsf(sdf_rbox(u, v, 0.0f, 0.02f, 0.84f, 0.46f, 0.34f)) - 0.11f;
                    float dp_h = seg_dist_hud(u, v, -0.54f, 0.02f, -0.22f, 0.02f) - 0.085f;
                    float dp_v = seg_dist_hud(u, v, -0.38f, -0.14f, -0.38f, 0.18f) - 0.085f;
                    float b1 = sdf_circle(u, v, 0.32f, 0.11f, 0.10f);
                    float b2 = sdf_circle(u, v, 0.52f, -0.07f, 0.10f);
                    d = sdf_min(body, sdf_min(sdf_min(dp_h, dp_v), sdf_min(b1, b2)));
                    break;
                }
                case TB_ICON_TUNE: {
                    float l1 = seg_dist_hud(u, v, -0.78f, -0.50f, 0.78f, -0.50f) - 0.095f;
                    float l2 = seg_dist_hud(u, v, -0.78f,  0.00f, 0.78f,  0.00f) - 0.095f;
                    float l3 = seg_dist_hud(u, v, -0.78f,  0.50f, 0.78f,  0.50f) - 0.095f;
                    float k1 = sdf_circle(u, v, -0.30f, -0.50f, 0.19f);
                    float k2 = sdf_circle(u, v,  0.34f,  0.00f, 0.19f);
                    float k3 = sdf_circle(u, v, -0.10f,  0.50f, 0.19f);
                    d = sdf_min(sdf_min(l1, sdf_min(l2, l3)), sdf_min(k1, sdf_min(k2, k3)));
                    break;
                }
                case TB_ICON_MONITOR: {
                    float scr = fabsf(sdf_rbox(u, v, 0.0f, -0.14f, 0.80f, 0.48f, 0.16f)) - 0.105f;
                    float stem = seg_dist_hud(u, v, 0.0f, 0.34f, 0.0f, 0.66f) - 0.105f;
                    float base = seg_dist_hud(u, v, -0.36f, 0.68f, 0.36f, 0.68f) - 0.105f;
                    d = sdf_min(scr, sdf_min(stem, base));
                    break;
                }
                case TB_ICON_VSYNC: {
                    float a1 = sdf_arc_stroke(u, v, 0.0f, 0.0f, 0.60f, -1.5707963f, 1.10f, 0.105f);
                    float a2 = sdf_arc_stroke(u, v, 0.0f, 0.0f, 0.60f,  1.5707963f, 1.10f, 0.105f);
                    float t1a = seg_dist_hud(u, v, 0.54f, -0.26f, 0.28f, -0.26f) - 0.095f;
                    float t1b = seg_dist_hud(u, v, 0.54f, -0.26f, 0.56f, -0.54f) - 0.095f;
                    float t2a = seg_dist_hud(u, v, -0.54f, 0.26f, -0.28f, 0.26f) - 0.095f;
                    float t2b = seg_dist_hud(u, v, -0.54f, 0.26f, -0.56f, 0.54f) - 0.095f;
                    d = sdf_min(sdf_min(a1, a2), sdf_min(sdf_min(t1a, t1b), sdf_min(t2a, t2b)));
                    break;
                }
                case TB_ICON_AUDIO_ON:
                case TB_ICON_AUDIO_OFF: {
                    float box = sdf_rbox(u, v, -0.60f, 0.0f, 0.20f, 0.26f, 0.08f);
                    // Flared speaker cone x in [-0.46, -0.10]
                    float t = clampf_hud((u + 0.46f) / 0.36f, 0.0f, 1.0f);
                    float cone_hh = 0.25f + t * 0.37f;
                    float cone = sdf_max(sdf_max(-0.46f - u, u + 0.10f), fabsf(v) - cone_hh);
                    d = sdf_min(box, cone);
                    if (icon_id == TB_ICON_AUDIO_ON) {
                        float w1 = sdf_arc_stroke(u, v, -0.06f, 0.0f, 0.40f, 0.0f, 0.78f, 0.10f);
                        float w2 = sdf_arc_stroke(u, v, -0.06f, 0.0f, 0.72f, 0.0f, 0.82f, 0.10f);
                        d = sdf_min(d, sdf_min(w1, w2));
                    } else {
                        float slash = seg_dist_hud(u, v, -0.74f, -0.74f, 0.74f, 0.74f) - 0.105f;
                        float cut = seg_dist_hud(u, v, -0.74f, -0.74f, 0.74f, 0.74f) - 0.24f;
                        d = sdf_min(sdf_max(d, -cut), slash);
                    }
                    break;
                }
                case TB_ICON_GATHER: {
                    float box = fabsf(sdf_rbox(u, v, 0.0f, 0.0f, 0.34f, 0.28f, 0.08f)) - 0.095f;
                    float a1 = seg_dist_hud(u, v, -0.80f, -0.72f, -0.44f, -0.38f) - 0.09f;
                    float a2 = seg_dist_hud(u, v,  0.80f, -0.72f,  0.44f, -0.38f) - 0.09f;
                    float a3 = seg_dist_hud(u, v, -0.80f,  0.72f, -0.44f,  0.38f) - 0.09f;
                    float a4 = seg_dist_hud(u, v,  0.80f,  0.72f,  0.44f,  0.38f) - 0.09f;
                    d = sdf_min(box, sdf_min(sdf_min(a1, a2), sdf_min(a3, a4)));
                    break;
                }
                case TB_ICON_HUD: {
                    float arc = sdf_arc_stroke(u, v, 0.0f, 0.14f, 0.68f, -1.5707963f, 2.02f, 0.11f);
                    float needle = seg_dist_hud(u, v, 0.0f, 0.14f, 0.38f, -0.28f) - 0.095f;
                    float hub = sdf_circle(u, v, 0.0f, 0.14f, 0.14f);
                    d = sdf_min(arc, sdf_min(needle, hub));
                    break;
                }
                case TB_ICON_EXIT: {
                    float ring = sdf_arc_stroke(u, v, 0.0f, 0.08f, 0.60f, 1.5707963f, 2.28f, 0.115f);
                    float stem = seg_dist_hud(u, v, 0.0f, -0.74f, 0.0f, -0.08f) - 0.115f;
                    d = sdf_min(ring, stem);
                    break;
                }
            }
            float d_px = d * half;
            float cov = clampf_hud(0.5f - d_px, 0.0f, 1.0f);
            if (cov <= 0.001f) continue;
            blend_pixel_over(bgra + ((size_t)y * (size_t)cw + (size_t)x) * 4,
                             pr, pg, pb, (uint32_t)((float)pa * cov));
        }
    }
}

static void rebuild_toolbar_texture(void) {
    if (!g_d3d_dev || !g_d3d_ctx || g_bb_w <= 64 || g_bb_h <= 64) return;
    atomic_exchange(&g_tb_dirty, false);

    bool expanded = atomic_load(&g_tb_expanded);
    bool br_open = expanded && atomic_load(&g_tb_bitrate_open);
    int hover_id = atomic_load(&g_tb_hover_id);
    int gm = atomic_load(&g_tb_session_gm);
    int dm = atomic_load(&g_tb_session_dm);
    int eff_vsync = atomic_load(&g_tb_session_vsync);
    int audio_on = atomic_load(&g_audio_enabled) ? 1 : 0;
    int show_hud = atomic_load(&g_show_hud) ? 1 : 0;
    int br_draft = atomic_load(&g_tb_bitrate_draft);
    if (br_draft < 5) br_draft = 5;
    if (br_draft > 150) br_draft = 150;

    int scale_hi = (g_bb_h >= 1600) ? 1 : 0;
    int font_px = scale_hi ? 15 : 13;
    if (!g_tb_font || g_tb_font_px != font_px) {
        if (g_tb_font) DeleteObject(g_tb_font);
        if (g_tb_font_bold) DeleteObject(g_tb_font_bold);
        g_tb_font = CreateFontW(-font_px, 0, 0, 0, FW_SEMIBOLD, FALSE, FALSE, FALSE,
                                DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                ANTIALIASED_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Segoe UI");
        g_tb_font_bold = CreateFontW(-font_px, 0, 0, 0, FW_BOLD, FALSE, FALSE, FALSE,
                                     DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                     ANTIALIASED_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Segoe UI");
        g_tb_font_px = font_px;
    }

    TbHitboxes hb;
    ZeroMemory(&hb, sizeof(hb));

    if (!expanded) {
        // Docked Apple-Notch collapsed handle flush at top edge (y = 0)
        int ear = scale_hi ? 10 : 8;
        int nw = scale_hi ? 72 : 60;
        int nh = scale_hi ? 22 : 18;
        int cw = nw + ear * 2 + 2;
        int ch = nh + 2;
        int ox = (g_bb_w - cw) / 2;
        int oy = 0;

        uint8_t *bgra = (uint8_t *)calloc((size_t)cw * (size_t)ch, 4);
        if (bgra) {
            uint8_t bg_r = (hover_id == 1) ? 20 : 15;
            uint8_t bg_g = (hover_id == 1) ? 26 : 19;
            uint8_t bg_b = (hover_id == 1) ? 40 : 30;
            uint8_t bg_a = (hover_id == 1) ? 178 : 68;
            draw_apple_notch_over(bgra, cw, ch, cw / 2, 0, nw, nh, (float)ear, (float)(nh - ear), bg_r, bg_g, bg_b, bg_a);
            int bar_w = scale_hi ? 38 : 32;
            int bar_h = scale_hi ? 4 : 3;
            draw_rounded_pill_over(bgra, cw, ch, (cw - bar_w) / 2, (nh - bar_h) / 2, bar_w, bar_h,
                                   (float)bar_h * 0.5f, 255, 255, 255, (hover_id == 1) ? 225 : 95);
            upload_overlay_bgra(&g_tb_tex, &g_tb_srv, &g_tb_tex_w, &g_tb_tex_h,
                                &g_tb_draw_w, &g_tb_draw_h, bgra, cw, ch);
            free(bgra);
        }
        hb.overall = (RECT){ ox, oy, ox + cw, oy + ch };
        hb.handle  = (RECT){ ox, oy, ox + cw, oy + ch + 4 };
        AcquireSRWLockExclusive(&g_tb_lock);
        g_tb_hit = hb;
        ReleaseSRWLockExclusive(&g_tb_lock);
        return;
    }

    // Expanded toolbar flush at y = 0 + seamless Apple-Notch bottom-center collapse chevron (^)
    // 1:1 visual parity with Android StreamOverlayUi (crisp SDF icons + labels, exact colors & shapes)
    HDC screen_dc = GetDC(NULL);
    HDC mem_dc = CreateCompatibleDC(screen_dc);
    HGDIOBJ old_font = SelectObject(mem_dc, g_tb_font);
    TEXTMETRICW tm;
    GetTextMetricsW(mem_dc, &tm);
    int th = tm.tmHeight;

    const wchar_t *lbl_gm = L"Game Mode";
    const wchar_t *lbl_br = L"Bitrate";
    const wchar_t *lbl_dm[3] = { L"To\u00E0n m\u00E0n h\u00ECnh", L"Kh\u00F4ng vi\u1EC1n", L"C\u1EEDa s\u1ED5" };
    const wchar_t *lbl_vs = L"V-Sync";
    const wchar_t *lbl_aud = L"\u00C2m thanh";
    const wchar_t *lbl_gather = L"Gom c\u1EEDa s\u1ED5";
    const wchar_t *lbl_hud = L"HUD";
    const wchar_t *lbl_exit = L"Tho\u00E1t";

    SIZE sz_gm, sz_br, sz_dm[3], sz_vs, sz_aud, sz_gather, sz_hud, sz_exit;
    GetTextExtentPoint32W(mem_dc, lbl_gm, (int)wcslen(lbl_gm), &sz_gm);
    GetTextExtentPoint32W(mem_dc, lbl_br, (int)wcslen(lbl_br), &sz_br);
    for (int i = 0; i < 3; i++) GetTextExtentPoint32W(mem_dc, lbl_dm[i], (int)wcslen(lbl_dm[i]), &sz_dm[i]);
    GetTextExtentPoint32W(mem_dc, lbl_vs, (int)wcslen(lbl_vs), &sz_vs);
    GetTextExtentPoint32W(mem_dc, lbl_aud, (int)wcslen(lbl_aud), &sz_aud);
    GetTextExtentPoint32W(mem_dc, lbl_gather, (int)wcslen(lbl_gather), &sz_gather);
    GetTextExtentPoint32W(mem_dc, lbl_hud, (int)wcslen(lbl_hud), &sz_hud);
    GetTextExtentPoint32W(mem_dc, lbl_exit, (int)wcslen(lbl_exit), &sz_exit);

    int pad_x = scale_hi ? 12 : 10;
    int btn_px = scale_hi ? 11 : 9;
    int icon_sz = scale_hi ? 16 : 14;
    int icon_gap = scale_hi ? 6 : 5;
    int seg_px = scale_hi ? 9 : 8;
    int gap = scale_hi ? 6 : 5;
    int btn_h = th + (scale_hi ? 13 : 11);
    int row1_py = scale_hi ? 8 : 6;

    int w_gm = btn_px * 2 + icon_sz + icon_gap + sz_gm.cx;
    int w_br = btn_px * 2 + icon_sz + icon_gap + sz_br.cx;
    int w_dm_item[3];
    int seg_icon_lead = icon_sz + 8;
    int w_seg = 4 + seg_icon_lead;
    for (int i = 0; i < 3; i++) {
        w_dm_item[i] = sz_dm[i].cx + seg_px * 2;
        w_seg += w_dm_item[i] + (i < 2 ? 2 : 0);
    }
    int w_vs = btn_px * 2 + icon_sz + icon_gap + sz_vs.cx;
    int w_aud = btn_px * 2 + icon_sz + icon_gap + sz_aud.cx;
    int w_gather = btn_px * 2 + icon_sz + icon_gap + sz_gather.cx;
    int w_hud = btn_px * 2 + icon_sz + icon_gap + sz_hud.cx;
    int w_exit = btn_px * 2 + icon_sz + icon_gap + sz_exit.cx;

    int body_w = pad_x * 2 + w_gm + gap + w_br + gap + w_seg + gap + w_vs + gap + w_aud + gap + w_gather + gap + w_hud + gap + w_exit;
    int row1_h = row1_py * 2 + btn_h;
    int br_panel_h = br_open ? (scale_hi ? 76 : 66) : 0;
    int body_h = row1_h + br_panel_h;

    int ear = scale_hi ? 10 : 9;
    int notch_w = scale_hi ? 74 : 64;
    int notch_h = scale_hi ? 21 : 18;
    int cw = body_w + 2;
    if (cw > g_bb_w - 8) cw = g_bb_w - 8;
    int ch = body_h + notch_h + 2;
    int ox = (g_bb_w - cw) / 2;
    if (ox < 4) ox = 4;
    int oy = 0;

    BITMAPINFO bmi;
    ZeroMemory(&bmi, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = cw;
    bmi.bmiHeader.biHeight = -ch;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    uint8_t *mask_bits = NULL;
    HBITMAP dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, (void **)&mask_bits, NULL, 0);
    if (!dib || !mask_bits) {
        SelectObject(mem_dc, old_font);
        DeleteDC(mem_dc);
        ReleaseDC(NULL, screen_dc);
        return;
    }
    HGDIOBJ old_bmp = SelectObject(mem_dc, dib);
    SetBkMode(mem_dc, TRANSPARENT);
    SetTextColor(mem_dc, RGB(255, 255, 255));

    uint8_t *bgra = (uint8_t *)calloc((size_t)cw * (size_t)ch, 4);
    if (bgra) {
        // Main dark glass body flush at top y=0, bottom corners rounded 16px (exact Android Color(0xE80F131E))
        draw_bottom_rounded_rect_over(bgra, cw, ch, 1, 0, cw - 2, body_h, 16.0f, 15, 19, 30, 232);

        // Seamless Apple-Notch bottom-center collapse chevron (^)
        draw_apple_notch_over(bgra, cw, ch, cw / 2, body_h, notch_w, notch_h, (float)ear, (float)(notch_h - ear), 15, 19, 30, 232);
        uint8_t chev_a = (hover_id == 2) ? 255 : 217;
        draw_chevron_up_over(bgra, cw, ch, (float)cw * 0.5f, (float)body_h + (float)notch_h * 0.48f,
                             scale_hi ? 5.8f : 5.2f, scale_hi ? 2.8f : 2.4f, scale_hi ? 1.15f : 0.98f,
                             226, 232, 240, chev_a);

        int bx = 1 + pad_x;
        int by = row1_py;
        int ty = by + (btn_h - th) / 2;
        float icon_cy = (float)by + (float)btn_h * 0.5f;

        // Pill button matching Android PillToolButton 1:1 (vector icon + label, exact ARGB palette)
        #define DRAW_TB_BTN(HIT_RECT, HID, W_BTN, ICON_ID, LBL, ACTIVE, DANGER) do { \
            uint8_t br_ = 255, bg_ = 255, bb_ = 255, ba_ = ((hover_id == (HID)) ? 36 : 20); \
            uint8_t tr_ = 228, tg_ = 230, tb_ = 239; \
            if (DANGER) { br_ = 244; bg_ = 63; bb_ = 94; ba_ = (hover_id == (HID)) ? 86 : 56; tr_ = 251; tg_ = 113; tb_ = 133; } \
            else if (ACTIVE) { br_ = 16; bg_ = 196; bb_ = 100; ba_ = (hover_id == (HID)) ? 74 : 51; tr_ = 52; tg_ = 224; tb_ = 133; } \
            draw_rounded_pill_over(bgra, cw, ch, bx, by, (W_BTN), btn_h, (float)btn_h * 0.5f, br_, bg_, bb_, ba_); \
            draw_tb_icon_over(bgra, cw, ch, (float)(bx + btn_px) + (float)icon_sz * 0.5f, icon_cy, (float)icon_sz, (ICON_ID), tr_, tg_, tb_, 255); \
            HudSpan sp_ = { (LBL), tr_, tg_, tb_, false }; \
            render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, bx + btn_px + icon_sz + icon_gap, ty, &sp_, 1); \
            (HIT_RECT) = (RECT){ ox + bx, oy + by, ox + bx + (W_BTN), oy + by + btn_h }; \
            bx += (W_BTN) + gap; \
        } while (0)

        DRAW_TB_BTN(hb.btn_gm, 3, w_gm, TB_ICON_GAMEPAD, lbl_gm, gm != 0, false);
        DRAW_TB_BTN(hb.btn_br, 4, w_br, TB_ICON_TUNE, lbl_br, br_open, false);

        // Segmented Display Mode pill with Monitor vector icon: Toàn màn hình (0) | Không viền (2) | Cửa sổ (1)
        draw_rounded_pill_over(bgra, cw, ch, bx, by, w_seg, btn_h, (float)btn_h * 0.5f, 255, 255, 255, 20);
        draw_tb_icon_over(bgra, cw, ch, (float)(bx + 7) + (float)icon_sz * 0.5f, icon_cy, (float)icon_sz,
                          TB_ICON_MONITOR, 180, 192, 210, 235);
        int sx = bx + 2 + seg_icon_lead;
        int dm_order[3] = { 0, 2, 1 };
        for (int i = 0; i < 3; i++) {
            bool act = (dm == dm_order[i]);
            bool hov = (hover_id == 5 + i);
            int ih = btn_h - 4;
            if (act) {
                draw_rounded_pill_over(bgra, cw, ch, sx, by + 2, w_dm_item[i], ih, (float)ih * 0.5f, 16, 196, 100, 56);
            } else if (hov) {
                draw_rounded_pill_over(bgra, cw, ch, sx, by + 2, w_dm_item[i], ih, (float)ih * 0.5f, 255, 255, 255, 24);
            }
            HudSpan sp = { lbl_dm[i], act ? 52 : (hov ? 255 : 216), act ? 224 : (hov ? 255 : 222), act ? 133 : (hov ? 255 : 234), false };
            render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, sx + seg_px, ty, &sp, 1);
            hb.btn_dm[i] = (RECT){ ox + sx, oy + by, ox + sx + w_dm_item[i], oy + by + btn_h };
            sx += w_dm_item[i] + 2;
        }
        bx += w_seg + gap;

        DRAW_TB_BTN(hb.btn_vsync, 8, w_vs, TB_ICON_VSYNC, lbl_vs, eff_vsync != 0, false);
        DRAW_TB_BTN(hb.btn_audio, 18, w_aud, audio_on ? TB_ICON_AUDIO_ON : TB_ICON_AUDIO_OFF, lbl_aud, audio_on != 0, false);
        DRAW_TB_BTN(hb.btn_gather, 19, w_gather, TB_ICON_GATHER, lbl_gather, false, false);
        DRAW_TB_BTN(hb.btn_hud, 9, w_hud, TB_ICON_HUD, lbl_hud, show_hud != 0, false);
        DRAW_TB_BTN(hb.btn_exit, 10, w_exit, TB_ICON_EXIT, lbl_exit, false, true);
        #undef DRAW_TB_BTN

        // Inline clean Bitrate panel — 1:1 Android CompactBitrateSlider + 8px Áp dụng + 7px preset chips (ZERO notes!)
        if (br_open) {
            int py0 = row1_h;
            int panel_w = cw - 24;
            if (panel_w > (scale_hi ? 520 : 460)) panel_w = scale_hi ? 520 : 460;
            int panel_x0 = (cw - panel_w) / 2;
            int panel_x1 = panel_x0 + panel_w;

            // Hairline divider (exact Android Color(0x18FFFFFF))
            for (int x = panel_x0; x < panel_x1; x++) {
                blend_pixel_over(bgra + ((size_t)py0 * (size_t)cw + (size_t)x) * 4, 255, 255, 255, 24);
            }
            int srow_y = py0 + (scale_hi ? 12 : 10);
            int apply_w = scale_hi ? 76 : 66;
            int apply_h = scale_hi ? 26 : 23;
            int val_w = scale_hi ? 74 : 62;
            int min_w = 14, max_w_lbl = 28;
            int inner_x0 = panel_x0 + 6;
            int inner_x1 = panel_x1 - 6;

            HudSpan sp_min = { L"5", 148, 163, 184, false };
            render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, inner_x0, srow_y + (apply_h - th) / 2, &sp_min, 1);

            int apply_x = inner_x1 - apply_w;
            int val_x = apply_x - 8 - val_w;
            int max_x = val_x - 8 - max_w_lbl;
            int track_x0 = inner_x0 + min_w + 8;
            int track_x1 = max_x - 8;
            int track_w = (track_x1 > track_x0 + 40) ? (track_x1 - track_x0) : 40;
            int track_cy = srow_y + apply_h / 2;
            int track_h = 4;

            // Inactive track (Color(0x2EFFFFFF)) + active emerald fill (#10C464) + white-bordered emerald thumb!
            draw_rounded_pill_over(bgra, cw, ch, track_x0, track_cy - track_h / 2, track_w, track_h, 2.0f, 255, 255, 255, 46);
            float frac = clampf_hud((float)(br_draft - 5) / 145.0f, 0.0f, 1.0f);
            int fill_w = (int)((float)track_w * frac + 0.5f);
            if (fill_w > 3) {
                draw_rounded_pill_over(bgra, cw, ch, track_x0, track_cy - track_h / 2, fill_w, track_h, 2.0f, 16, 196, 100, 255);
            }
            int thumb_d = scale_hi ? 17 : 15;
            int thumb_in = scale_hi ? 11 : 10;
            int thumb_cx = track_x0 + fill_w;
            draw_rounded_pill_over(bgra, cw, ch, thumb_cx - thumb_d / 2, track_cy - thumb_d / 2, thumb_d, thumb_d,
                                   (float)thumb_d * 0.5f, 248, 250, 252, 255);
            draw_rounded_pill_over(bgra, cw, ch, thumb_cx - thumb_in / 2, track_cy - thumb_in / 2, thumb_in, thumb_in,
                                   (float)thumb_in * 0.5f, 16, 196, 100, 255);
            hb.br_slider = (RECT){ ox + track_x0 - 8, oy + srow_y - 4, ox + track_x0 + track_w + 8, oy + srow_y + apply_h + 4 };

            HudSpan sp_max = { L"150", 148, 163, 184, false };
            render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, max_x, srow_y + (apply_h - th) / 2, &sp_max, 1);

            wchar_t w_brv[24];
            swprintf(w_brv, 24, L"%d Mbps", br_draft);
            SelectObject(mem_dc, g_tb_font_bold);
            HudSpan sp_val = { w_brv, 52, 224, 133, false };
            render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, val_x, srow_y + (apply_h - th) / 2, &sp_val, 1);

            // Áp dụng button (8px rounded rect, exact Android RoundedCornerShape(8.dp) + #10C464)
            draw_rounded_pill_over(bgra, cw, ch, apply_x, srow_y, apply_w, apply_h, 8.0f,
                                   16, (hover_id == 11) ? 214 : 196, (hover_id == 11) ? 112 : 100, 255);
            const wchar_t *lbl_apply = L"\u00C1p d\u1EE5ng";
            SIZE asz = {0, 0};
            GetTextExtentPoint32W(mem_dc, lbl_apply, (int)wcslen(lbl_apply), &asz);
            HudSpan sp_ap = { lbl_apply, 255, 255, 255, false };
            render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, apply_x + (apply_w - asz.cx) / 2, srow_y + (apply_h - th) / 2, &sp_ap, 1);
            hb.br_apply = (RECT){ ox + apply_x, oy + srow_y, ox + apply_x + apply_w, oy + srow_y + apply_h };
            SelectObject(mem_dc, g_tb_font);

            // Preset chips row: 10M / 20M / 40M / 80M / 120M (7px rounded rect, exact Android RoundedCornerShape(7.dp))
            static const int presets[5] = { 10, 20, 40, 80, 120 };
            static const wchar_t *plbls[5] = { L"10M", L"20M", L"40M", L"80M", L"120M" };
            int pw = scale_hi ? 52 : 46;
            int ph = scale_hi ? 23 : 21;
            int pgap = 7;
            int total_pw = pw * 5 + pgap * 4;
            int px = (cw - total_pw) / 2;
            int py = srow_y + apply_h + (scale_hi ? 9 : 8);
            SelectObject(mem_dc, g_tb_font_bold);
            for (int i = 0; i < 5; i++) {
                bool p_act = (br_draft == presets[i]);
                bool p_hov = (hover_id == 12 + i);
                if (p_act) {
                    draw_rounded_pill_over(bgra, cw, ch, px, py, pw, ph, 7.0f, 16, 196, 100, 56);
                } else {
                    draw_rounded_pill_over(bgra, cw, ch, px, py, pw, ph, 7.0f, 255, 255, 255, p_hov ? 38 : 20);
                }
                SIZE psz = {0, 0};
                GetTextExtentPoint32W(mem_dc, plbls[i], (int)wcslen(plbls[i]), &psz);
                HudSpan psp = { plbls[i], p_act ? 52 : 203, p_act ? 224 : 213, p_act ? 133 : 225, false };
                render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, px + (pw - psz.cx) / 2, py + (ph - th) / 2, &psp, 1);
                hb.br_preset[i] = (RECT){ ox + px, oy + py, ox + px + pw, oy + py + ph };
                px += pw + pgap;
            }
            SelectObject(mem_dc, g_tb_font);
        }

        upload_overlay_bgra(&g_tb_tex, &g_tb_srv, &g_tb_tex_w, &g_tb_tex_h,
                            &g_tb_draw_w, &g_tb_draw_h, bgra, cw, ch);
        free(bgra);
    }

    hb.overall  = (RECT){ ox, oy, ox + cw, oy + body_h + notch_h };
    hb.collapse = (RECT){ ox + (cw - notch_w) / 2 - ear, oy + body_h, ox + (cw + notch_w) / 2 + ear, oy + body_h + notch_h + 4 };
    AcquireSRWLockExclusive(&g_tb_lock);
    g_tb_hit = hb;
    ReleaseSRWLockExclusive(&g_tb_lock);

    SelectObject(mem_dc, old_bmp);
    SelectObject(mem_dc, old_font);
    DeleteObject(dib);
    DeleteDC(mem_dc);
    ReleaseDC(NULL, screen_dc);
}

static void rebuild_toast_texture(void) {
    if (!g_d3d_dev || !g_d3d_ctx) return;
    atomic_exchange(&g_toast_dirty, false);

    wchar_t msg[128] = L"";
    AcquireSRWLockShared(&g_tb_lock);
    wcsncpy(msg, g_toast_text, 127);
    ReleaseSRWLockShared(&g_tb_lock);
    if (!msg[0]) {
        g_toast_draw_w = g_toast_draw_h = 0;
        return;
    }

    int font_px = (g_bb_h >= 1600) ? 15 : 13;
    if (!g_tb_font_bold || g_tb_font_px != font_px) {
        if (g_tb_font) DeleteObject(g_tb_font);
        if (g_tb_font_bold) DeleteObject(g_tb_font_bold);
        g_tb_font = CreateFontW(-font_px, 0, 0, 0, FW_SEMIBOLD, FALSE, FALSE, FALSE,
                                DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                ANTIALIASED_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Segoe UI");
        g_tb_font_bold = CreateFontW(-font_px, 0, 0, 0, FW_BOLD, FALSE, FALSE, FALSE,
                                     DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                     ANTIALIASED_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Segoe UI");
        g_tb_font_px = font_px;
    }

    HDC screen_dc = GetDC(NULL);
    HDC mem_dc = CreateCompatibleDC(screen_dc);
    HGDIOBJ old_font = SelectObject(mem_dc, g_tb_font_bold);
    SIZE sz = {0, 0};
    GetTextExtentPoint32W(mem_dc, msg, (int)wcslen(msg), &sz);
    int pad_x = 16, pad_y = 7;
    int cw = sz.cx + pad_x * 2;
    int ch = sz.cy + pad_y * 2;
    if (cw < 48) cw = 48;
    if (cw > 512) cw = 512;

    BITMAPINFO bmi;
    ZeroMemory(&bmi, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = cw;
    bmi.bmiHeader.biHeight = -ch;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    uint8_t *mask_bits = NULL;
    HBITMAP dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, (void **)&mask_bits, NULL, 0);
    if (dib && mask_bits) {
        HGDIOBJ old_bmp = SelectObject(mem_dc, dib);
        SetBkMode(mem_dc, TRANSPARENT);
        SetTextColor(mem_dc, RGB(255, 255, 255));
        uint8_t *bgra = (uint8_t *)calloc((size_t)cw * (size_t)ch, 4);
        if (bgra) {
            // Exact Android toast pill: Color(0xEB0B261C) background + Color(0xFF6EE7B7) text
            draw_rounded_pill_over(bgra, cw, ch, 0, 0, cw, ch, (float)ch * 0.5f, 11, 38, 28, 235);
            HudSpan sp = { msg, 110, 231, 183, false };
            render_hud_spans_line(mem_dc, mask_bits, bgra, cw, ch, pad_x, pad_y, &sp, 1);
            upload_overlay_bgra(&g_toast_tex, &g_toast_srv, &g_toast_tex_w, &g_toast_tex_h,
                                &g_toast_draw_w, &g_toast_draw_h, bgra, cw, ch);
            free(bgra);
        }
        SelectObject(mem_dc, old_bmp);
        DeleteObject(dib);
    }
    SelectObject(mem_dc, old_font);
    DeleteDC(mem_dc);
    ReleaseDC(NULL, screen_dc);
}

static bool has_transfer_banner(void) {
    bool has = false;
    XFER_LOCK();
    has = (g_xfer_banner[0] != '\0');
    XFER_UNLOCK();
    return has;
}

static void draw_hud_d3d11(void) {
    if (!g_hud_vs || !g_hud_ps || !g_hud_vb || !g_hud_il
        || !g_hud_sampler || !g_hud_blend || !g_hud_rs || !g_rtv || g_bb_w <= 0 || g_bb_h <= 0) {
        return;
    }

    // 1. 2-Row Connection Info HUD (top-left, visible ONLY when toolbar is collapsed!) + transfer banner
    bool want_hud = (atomic_load(&g_show_hud) && !atomic_load(&g_tb_expanded)) || has_transfer_banner();
    if (want_hud) {
        if (atomic_load(&g_hud_dirty) || !g_hud_srv) {
            rebuild_hud_texture();
        }
        if (g_hud_srv && g_hud_draw_w > 0 && g_hud_draw_h > 0) {
            draw_hud_backdrop_blur_d3d11(14, 14, g_hud_draw_w, g_hud_draw_h, g_hud_corner_r, g_hud_dpi_scale, g_hud_poor_net);
            draw_quad_d3d11(g_hud_srv, g_hud_tex_w, g_hud_tex_h, 14.0f, 14.0f, (float)g_hud_draw_w, (float)g_hud_draw_h);
        }
    }

    // 2. PC Apple-Notch Stream Toolbar (top-center, flush at y = 0)
    if (atomic_load(&g_tb_dirty) || !g_tb_srv) {
        rebuild_toolbar_texture();
    }
    if (g_tb_srv && g_tb_draw_w > 0 && g_tb_draw_h > 0) {
        int tx = (g_bb_w - g_tb_draw_w) / 2;
        if (tx < 4) tx = 4;
        draw_quad_d3d11(g_tb_srv, g_tb_tex_w, g_tb_tex_h, (float)tx, 0.0f, (float)g_tb_draw_w, (float)g_tb_draw_h);
    }

    // 3. Session Toast Pill (bottom-center, auto-hides after 1.6s)
    if (has_active_toast()) {
        if (atomic_load(&g_toast_dirty) || !g_toast_srv) {
            rebuild_toast_texture();
        }
        if (g_toast_srv && g_toast_draw_w > 0 && g_toast_draw_h > 0) {
            float tx = floorf(((float)g_bb_w - (float)g_toast_draw_w) * 0.5f);
            float ty = floorf((float)g_bb_h - (float)g_toast_draw_h - 32.0f);
            if (ty < 16.0f) ty = 16.0f;
            draw_quad_d3d11(g_toast_srv, g_toast_tex_w, g_toast_tex_h, tx, ty, (float)g_toast_draw_w, (float)g_toast_draw_h);
        }
    }
}

static bool ensure_sw_nv12_textures(int w, int h) {
    if (g_sw_staging && g_sw_default && g_sw_vp_in_view && g_sw_tex_w == w && g_sw_tex_h == h) {
        return true;
    }
    release_sw_textures();

    D3D11_TEXTURE2D_DESC td;
    ZeroMemory(&td, sizeof(td));
    td.Width = (UINT)w;
    td.Height = (UINT)h;
    td.MipLevels = 1;
    td.ArraySize = 1;
    td.Format = DXGI_FORMAT_NV12;
    td.SampleDesc.Count = 1;
    td.Usage = D3D11_USAGE_STAGING;
    td.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    if (FAILED(ID3D11Device_CreateTexture2D(g_d3d_dev, &td, NULL, &g_sw_staging))) {
        release_sw_textures();
        return false;
    }

    td.Usage = D3D11_USAGE_DEFAULT;
    td.CPUAccessFlags = 0;
    if (FAILED(ID3D11Device_CreateTexture2D(g_d3d_dev, &td, NULL, &g_sw_default))) {
        release_sw_textures();
        return false;
    }

    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC ivd;
    ZeroMemory(&ivd, sizeof(ivd));
    ivd.FourCC = 0;
    ivd.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
    ivd.Texture2D.MipSlice = 0;
    ivd.Texture2D.ArraySlice = 0;
    if (FAILED(ID3D11VideoDevice_CreateVideoProcessorInputView(g_video_dev, (ID3D11Resource *)g_sw_default, g_vp_enum, &ivd, &g_sw_vp_in_view))) {
        release_sw_textures();
        return false;
    }

    g_sw_tex_w = w;
    g_sw_tex_h = h;
    return true;
}

static ID3D11VideoProcessorInputView *get_hw_vp_input_view(ID3D11Texture2D *tex, UINT slice) {
    if (tex != g_vp_in_cache_tex) {
        release_vp_in_cache();
        g_vp_in_cache_tex = tex;
    }
    if (slice < VP_IN_CACHE_MAX && g_vp_in_cache[slice]) {
        return g_vp_in_cache[slice];
    }
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC ivd;
    ZeroMemory(&ivd, sizeof(ivd));
    ivd.FourCC = 0;
    ivd.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
    ivd.Texture2D.MipSlice = 0;
    ivd.Texture2D.ArraySlice = slice;
    ID3D11VideoProcessorInputView *view = NULL;
    HRESULT hr = ID3D11VideoDevice_CreateVideoProcessorInputView(g_video_dev, (ID3D11Resource *)tex, g_vp_enum, &ivd, &view);
    if (FAILED(hr) || !view) return NULL;
    if (slice < VP_IN_CACHE_MAX) {
        g_vp_in_cache[slice] = view;
    }
    return view;
}

static bool upload_sw_frame_to_nv12(AVFrame *f) {
    int w = f->width;
    int h = f->height;
    if (!ensure_sw_nv12_textures(w, h)) return false;

    D3D11_MAPPED_SUBRESOURCE mapped;
    if (FAILED(ID3D11DeviceContext_Map(g_d3d_ctx, (ID3D11Resource *)g_sw_staging, 0, D3D11_MAP_WRITE, 0, &mapped))) {
        return false;
    }
    uint8_t *dst_y = (uint8_t *)mapped.pData;
    uint8_t *dst_uv = dst_y + (size_t)mapped.RowPitch * (size_t)h;

    if (f->format == AV_PIX_FMT_NV12) {
        for (int y = 0; y < h; y++) {
            memcpy(dst_y + (size_t)y * mapped.RowPitch, f->data[0] + (size_t)y * f->linesize[0], (size_t)w);
        }
        for (int y = 0; y < h / 2; y++) {
            memcpy(dst_uv + (size_t)y * mapped.RowPitch, f->data[1] + (size_t)y * f->linesize[1], (size_t)w);
        }
    } else if (f->format == AV_PIX_FMT_YUV420P || f->format == AV_PIX_FMT_YUVJ420P) {
        for (int y = 0; y < h; y++) {
            memcpy(dst_y + (size_t)y * mapped.RowPitch, f->data[0] + (size_t)y * f->linesize[0], (size_t)w);
        }
        int cw = w / 2;
        for (int y = 0; y < h / 2; y++) {
            const uint8_t *su = f->data[1] + (size_t)y * f->linesize[1];
            const uint8_t *sv = f->data[2] + (size_t)y * f->linesize[2];
            uint8_t *duv = dst_uv + (size_t)y * mapped.RowPitch;
            for (int x = 0; x < cw; x++) {
                duv[x * 2]     = su[x];
                duv[x * 2 + 1] = sv[x];
            }
        }
    } else {
        g_sws = sws_getCachedContext(g_sws, w, h, (enum AVPixelFormat)f->format,
                                     w, h, AV_PIX_FMT_NV12, SWS_FAST_BILINEAR, NULL, NULL, NULL);
        if (g_sws) {
            uint8_t *dst_planes[2] = { dst_y, dst_uv };
            int dst_strides[2] = { (int)mapped.RowPitch, (int)mapped.RowPitch };
            sws_scale(g_sws, (const uint8_t *const *)f->data, f->linesize, 0, h, dst_planes, dst_strides);
        }
    }
    ID3D11DeviceContext_Unmap(g_d3d_ctx, (ID3D11Resource *)g_sw_staging, 0);
    ID3D11DeviceContext_CopyResource(g_d3d_ctx, (ID3D11Resource *)g_sw_default, (ID3D11Resource *)g_sw_staging);
    return true;
}

static bool present_avframe(AVFrame *frame, bool count_as_new_frame) {
    if (!frame || !g_swapchain || !g_d3d_ctx || !g_rtv) return false;
    if (g_parent_hwnd && !atomic_load(&g_tab_active)) return false;
    int w = frame->width;
    int h = frame->height;
    if (w <= 0 || h <= 0) return false;

    EnterCriticalSection(&g_d3d_cs);

    if (!g_rtv) {
        LeaveCriticalSection(&g_d3d_cs);
        return false;
    }

    if (atomic_exchange(&g_hdr_pending_apply, false)) {
        bool hdr_now = atomic_load(&g_hdr_active);
        apply_swapchain_hdr_state_locked(hdr_now);
    }

    if (g_stream_w != w || g_stream_h != h) {
        AcquireSRWLockExclusive(&g_geom_lock);
        g_stream_w = w;
        g_stream_h = h;
        ReleaseSRWLockExclusive(&g_geom_lock);
        compute_video_dst();
        atomic_store(&g_hud_dirty, true);
    }

    const float black[4] = { 0.0f, 0.0f, 0.0f, 1.0f };
    ID3D11DeviceContext_ClearRenderTargetView(g_d3d_ctx, g_rtv, black);

    bool rendered = render_frame_via_shader(frame);
    if (!rendered) {
        bool want_full = (frame->color_range != AVCOL_RANGE_MPEG);
        int want_cs = detect_frame_colorspace(frame);
        if (want_full != g_vp_full_range || want_cs != g_vp_colorspace) {
            g_vp_full_range = want_full;
            g_vp_colorspace = want_cs;
            release_vp_pipeline();
        }
        if (ensure_video_processor(w, h)) {
            ID3D11VideoProcessorInputView *in_view = NULL;
            bool ephemeral_view = false;
            int vp_dxgi = 0;
            if (frame->format == AV_PIX_FMT_D3D11) {
                ID3D11Texture2D *hw_tex = (ID3D11Texture2D *)frame->data[0];
                UINT slice = (UINT)(intptr_t)frame->data[1];
                if (hw_tex) {
                    D3D11_TEXTURE2D_DESC td;
                    ID3D11Texture2D_GetDesc(hw_tex, &td);
                    vp_dxgi = (int)td.Format;
                }
                in_view = get_hw_vp_input_view(hw_tex, slice);
                if (in_view && slice >= VP_IN_CACHE_MAX) ephemeral_view = true;
            } else {
                if (upload_sw_frame_to_nv12(frame)) {
                    in_view = g_sw_vp_in_view;
                }
            }

            if (in_view) {
                RECT src_rc = { 0, 0, w, h };
                ID3D11VideoContext_VideoProcessorSetStreamSourceRect(g_video_ctx, g_vp, 0, TRUE, &src_rc);
                ID3D11VideoContext_VideoProcessorSetStreamDestRect(g_video_ctx, g_vp, 0, TRUE, &g_video_dst);
                ID3D11VideoContext_VideoProcessorSetOutputTargetRect(g_video_ctx, g_vp, TRUE, &g_video_dst);

                D3D11_VIDEO_PROCESSOR_STREAM stream;
                ZeroMemory(&stream, sizeof(stream));
                stream.Enable = TRUE;
                stream.pInputSurface = in_view;
                ID3D11VideoContext_VideoProcessorBlt(g_video_ctx, g_vp, g_vp_out_view, 0, 1, &stream);

                if (ephemeral_view) {
                    ID3D11VideoProcessorInputView_Release(in_view);
                }
                log_color_pipeline_once(2, frame->format, vp_dxgi, want_cs, want_full);
                rendered = true;
            }
        }
    }

    bool do_present = false;
    UINT sync_interval = 0;
    UINT present_flags = 0;
    IDXGISwapChain1 *sc = NULL;
    if (rendered) {
        draw_hud_d3d11();

        int cur_vsync = atomic_load(&g_tb_session_vsync);
        bool excl_fs = atomic_load(&g_exclusive_fs);
        // V-Sync ON: Mailbox Flip Present(0, 0) (or Present(1, 0) if exclusive FS) -> zero tearing without stalling decode.
        // V-Sync OFF: Immediate Present(0, DXGI_PRESENT_ALLOW_TEARING) when supported -> lowest input-to-display latency.
        sync_interval = (cur_vsync && excl_fs) ? 1 : 0;
        present_flags = (!cur_vsync && g_allow_tearing && !excl_fs) ? DXGI_PRESENT_ALLOW_TEARING : 0;
        sc = g_swapchain;
        do_present = (sc != NULL);
    }

    // Release D3D11 critical section BEFORE Present() so FFmpeg D3D11VA decode thread never stalls waiting on VBlank/DWM
    LeaveCriticalSection(&g_d3d_cs);

    if (do_present) {
        HRESULT hr = IDXGISwapChain1_Present(sc, sync_interval, present_flags);
        if (FAILED(hr) && (present_flags & DXGI_PRESENT_ALLOW_TEARING)) {
            g_allow_tearing = false;
            IDXGISwapChain1_Present(sc, sync_interval, 0);
        }
        if (count_as_new_frame && !atomic_exchange(&g_first_frame_ready, true)) {
            emit_event("first_frame", 100, "ready");
            if (g_win32_hwnd && g_parent_hwnd) {
                PostMessageW(g_win32_hwnd, WM_APP_FIRST_FRAME, 0, 0);
            }
        }
    }

    if (count_as_new_frame && g_frame_mutex) {
        SDL_LockMutex(g_frame_mutex);
        g_stat_ren_frames_acc++;
        SDL_UnlockMutex(g_frame_mutex);
    }
    return do_present;
}
#endif

// ==================== FFMPEG VIDEO DECODER CALLBACKS ====================

static void video_cleanup(void);

static AVCodecContext *alloc_configured_vctx(const AVCodec *codec, int width, int height) {
    AVCodecContext *ctx = avcodec_alloc_context3(codec);
    if (!ctx) return NULL;
    ctx->width = width;
    ctx->height = height;
    ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    ctx->flags2 |= AV_CODEC_FLAG2_FAST;
    ctx->thread_count = (g_sw_thread_count >= 2 && g_sw_thread_count <= 16) ? g_sw_thread_count : 4;
    ctx->thread_type = FF_THREAD_SLICE;
    return ctx;
}

static int video_setup(int videoFormat, int width, int height, int redrawRate, void *context, int drFlags) {
    (void)redrawRate; (void)context; (void)drFlags;
#ifdef _WIN32
    g_color_last_path = -1;
    g_color_last_avfmt = -1;
    g_color_last_dxgi = -1;
    g_color_last_cs = -1;
    g_color_last_rng = -1;
#endif
    enum AVCodecID cid = AV_CODEC_ID_H264;
    const char *base_name = "H.264";
    if (videoFormat & VIDEO_FORMAT_MASK_H265) {
        cid = AV_CODEC_ID_HEVC;
        base_name = "HEVC";
    } else if (videoFormat & VIDEO_FORMAT_MASK_AV1) {
        cid = AV_CODEC_ID_AV1;
        base_name = "AV1";
    }
    bool is_444 = (videoFormat & VIDEO_FORMAT_MASK_YUV444) != 0;
    char codec_local[24];
    snprintf(codec_local, sizeof(codec_local), is_444 ? "%s 4:4:4" : "%s", base_name);
    CODEC_LOCK();
    strncpy(g_active_codec_name, codec_local, sizeof(g_active_codec_name) - 1);
    g_active_codec_name[sizeof(g_active_codec_name) - 1] = '\0';
    CODEC_UNLOCK();

    const AVCodec *codec = NULL;
    if (cid == AV_CODEC_ID_AV1 && g_opts.video_decoder == 1) {
        codec = avcodec_find_decoder_by_name("libdav1d");
    }
    if (!codec) {
        codec = avcodec_find_decoder(cid);
    }
    if (!codec) {
        emit_event("error", -10, "Không tìm thấy bộ giải mã video phù hợp.");
        return -1;
    }

    g_video_setup_w = width;
    g_video_setup_h = height;
    g_video_setup_cid = cid;
    g_sw_multithread_upgraded = false;

    g_vctx = alloc_configured_vctx(codec, width, height);
    if (!g_vctx) return -2;

    g_using_hw = false;
#ifdef _WIN32
    if (g_opts.video_decoder != 1 && g_d3d_dev && g_video_dev) {
        // Share our exact D3D11 device with FFmpeg D3D11VA for 100% GPU Zero-Copy playback
        g_hw_dev_ctx = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
        if (g_hw_dev_ctx) {
            AVHWDeviceContext *dev_ctx = (AVHWDeviceContext *)g_hw_dev_ctx->data;
            AVD3D11VADeviceContext *d3d11_hw = (AVD3D11VADeviceContext *)dev_ctx->hwctx;
            ID3D11Device_AddRef(g_d3d_dev);
            d3d11_hw->device = g_d3d_dev;
            d3d11_hw->lock = d3d11_lock_cb;
            d3d11_hw->unlock = d3d11_unlock_cb;
            d3d11_hw->lock_ctx = &g_d3d_cs;
            if (av_hwdevice_ctx_init(g_hw_dev_ctx) == 0) {
                g_vctx->hw_device_ctx = av_buffer_ref(g_hw_dev_ctx);
                g_vctx->get_format = get_hw_format;
                g_vctx->extra_hw_frames = 4;
                g_vctx->thread_count = 1;
                g_using_hw = true;
            } else {
                av_buffer_unref(&g_hw_dev_ctx);
            }
        }
    }
#endif

    if (avcodec_open2(g_vctx, codec, NULL) < 0) {
        if (g_using_hw) {
            // Re-allocate a fresh AVCodecContext before retrying software decode (never reuse after failed avcodec_open2).
            avcodec_free_context(&g_vctx);
            av_buffer_unref(&g_hw_dev_ctx);
            g_using_hw = false;
            g_video_setup_w = width;
    g_video_setup_h = height;
    g_video_setup_cid = cid;
    g_sw_multithread_upgraded = false;

    g_vctx = alloc_configured_vctx(codec, width, height);
            if (!g_vctx || avcodec_open2(g_vctx, codec, NULL) < 0) {
                avcodec_free_context(&g_vctx);
                return -3;
            }
        } else {
            avcodec_free_context(&g_vctx);
            return -3;
        }
    }

    char dbg[160];
    snprintf(dbg, sizeof(dbg), "video_setup codec=%s decoder=%s mode=%dx%d@%dHz tearing=%d vsync=%d",
             codec_local, g_using_hw ? "D3D11VA-ZeroCopy" : "Software",
             width, height, g_opts.fps, g_allow_tearing ? 1 : 0, g_opts.vsync);
    emit_event("debug", 0, dbg);

    if (g_opts.video_decoder == 2 && !g_using_hw && g_opts.show_config_warnings) {
        emit_event("warning", 104, "Cảnh báo cấu hình: Giải mã phần cứng D3D11VA không khả dụng, đã chuyển sang Software.");
    }

    g_vpkt = av_packet_alloc();
    g_vframe = av_frame_alloc();
    if (!g_pending_frame) g_pending_frame = av_frame_alloc();
    if (!g_last_frame) g_last_frame = av_frame_alloc();
    if (!g_frame_mutex) g_frame_mutex = SDL_CreateMutex();
    if (!g_vpkt || !g_vframe || !g_pending_frame || !g_last_frame || !g_frame_mutex) {
        video_cleanup();
        return -4;
    }
    SDL_LockMutex(g_frame_mutex);
    av_frame_unref(g_pending_frame);
    av_frame_unref(g_last_frame);
    g_has_pending_frame = false;
    g_frame_ev_pending = false;
    SDL_UnlockMutex(g_frame_mutex);
    return 0;
}

static void video_cleanup(void) {
    if (g_frame_mutex) {
        SDL_LockMutex(g_frame_mutex);
        if (g_pending_frame) av_frame_unref(g_pending_frame);
        if (g_last_frame) av_frame_unref(g_last_frame);
        g_has_pending_frame = false;
        g_frame_ev_pending = false;
        SDL_UnlockMutex(g_frame_mutex);
    }
#ifdef _WIN32
    if (g_d3d_cs_init) {
        EnterCriticalSection(&g_d3d_cs);
        release_vp_in_cache();
        if (g_sws) { sws_freeContext(g_sws); g_sws = NULL; }
        LeaveCriticalSection(&g_d3d_cs);
    } else if (g_sws) {
        sws_freeContext(g_sws);
        g_sws = NULL;
    }
#else
    if (g_sws) { sws_freeContext(g_sws); g_sws = NULL; }
#endif
    if (g_vframe) { av_frame_free(&g_vframe); }
    if (g_vpkt) { av_packet_free(&g_vpkt); }
    if (g_vctx) { avcodec_free_context(&g_vctx); }
    if (g_hw_dev_ctx) { av_buffer_unref(&g_hw_dev_ctx); }
    free(g_packet_buf); g_packet_buf = NULL; g_packet_buf_cap = 0;
}

static int video_submit_du(PDECODE_UNIT du) {
    if (!g_vctx || !g_vpkt || atomic_load(&g_stop_requested)) return DR_OK;

    int needed = du->fullLength + AV_INPUT_BUFFER_PADDING_SIZE;
    if (needed > g_packet_buf_cap) {
        int new_cap = needed + 65536;
        uint8_t *nb = (uint8_t *)realloc(g_packet_buf, (size_t)new_cap);
        if (!nb) return DR_NEED_IDR;
        g_packet_buf = nb;
        g_packet_buf_cap = new_cap;
    }

    int offset = 0;
    for (PLENTRY e = du->bufferList; e != NULL; e = e->next) {
        memcpy(g_packet_buf + offset, e->data, (size_t)e->length);
        offset += e->length;
    }
    memset(g_packet_buf + offset, 0, AV_INPUT_BUFFER_PADDING_SIZE);

    g_vpkt->data = g_packet_buf;
    g_vpkt->size = offset;
    g_vpkt->pts = du->presentationTimeUs;
    if (du->frameType == FRAME_TYPE_IDR) {
        g_vpkt->flags |= AV_PKT_FLAG_KEY;
    } else {
        g_vpkt->flags &= ~AV_PKT_FLAG_KEY;
    }

    uint64_t dec_t0 = SDL_GetTicksNS();
    int rc = avcodec_send_packet(g_vctx, g_vpkt);
    if (rc == AVERROR(EAGAIN)) {
        // Drain pending decoded frames first, then retry sending packet once.
        while (avcodec_receive_frame(g_vctx, g_vframe) == 0) {
            av_frame_unref(g_vframe);
        }
        rc = avcodec_send_packet(g_vctx, g_vpkt);
    }
    if (rc < 0) {
        avcodec_flush_buffers(g_vctx);
        return DR_NEED_IDR;
    }

    while (avcodec_receive_frame(g_vctx, g_vframe) == 0) {
        uint64_t dec_us = (SDL_GetTicksNS() - dec_t0) / 1000ULL;
#ifdef _WIN32
        // Safety net: if D3D11VA silently fell back to CPU software decode inside get_hw_format()
        // while thread_count was pinned to 1, immediately re-open multi-threaded software decoder
        // so 1440p/4K never stalls on a single CPU core.
        if (g_vframe->format != AV_PIX_FMT_D3D11 && g_vctx->thread_count <= 1 && !g_sw_multithread_upgraded) {
            g_sw_multithread_upgraded = true;
            av_frame_unref(g_vframe);
            const AVCodec *sw_codec = (g_video_setup_cid == AV_CODEC_ID_AV1)
                ? avcodec_find_decoder_by_name("libdav1d")
                : NULL;
            if (!sw_codec) sw_codec = avcodec_find_decoder(g_video_setup_cid);
            if (sw_codec) {
                AVCodecContext *new_ctx = alloc_configured_vctx(sw_codec, g_video_setup_w, g_video_setup_h);
                if (new_ctx && avcodec_open2(new_ctx, sw_codec, NULL) >= 0) {
                    avcodec_free_context(&g_vctx);
                    if (g_hw_dev_ctx) { av_buffer_unref(&g_hw_dev_ctx); }
                    g_vctx = new_ctx;
                    g_using_hw = false;
                    char dbg[128];
                    snprintf(dbg, sizeof(dbg), "hw_fallback_upgrade reopened SW decoder with %d threads", g_vctx->thread_count);
                    emit_event("debug", 0, dbg);
                    return DR_NEED_IDR;
                }
                if (new_ctx) avcodec_free_context(&new_ctx);
            }
            continue;
        }
#endif
        bool should_push = false;
        if (g_frame_mutex && g_pending_frame) {
            SDL_LockMutex(g_frame_mutex);
#ifdef _WIN32
            g_using_hw = (g_vframe->format == AV_PIX_FMT_D3D11);
#endif
            g_stat_bytes_acc += (uint64_t)offset;
            g_stat_rx_frames_acc++;
            g_stat_dec_us_acc += dec_us;
            g_stat_dec_cnt_acc++;
            // Zero-copy pointer handoff: always keep latest decoded frame (no stale queue lag)
            av_frame_unref(g_pending_frame);
            av_frame_move_ref(g_pending_frame, g_vframe);
            g_has_pending_frame = true;
            if (!g_frame_ev_pending) {
                g_frame_ev_pending = true;
                should_push = true;
            }
            SDL_UnlockMutex(g_frame_mutex);
        } else {
            av_frame_unref(g_vframe);
        }

#ifdef _WIN32
        if (g_render_wake_ev) {
            SetEvent(g_render_wake_ev);
        } else if (should_push && atomic_load(&g_sdl_ready) && g_ev_frame_ready != 0) {
            SDL_Event ev;
            SDL_zero(ev);
            ev.type = g_ev_frame_ready;
            SDL_PushEvent(&ev);
        }
#else
        if (should_push && atomic_load(&g_sdl_ready) && g_ev_frame_ready != 0) {
            SDL_Event ev;
            SDL_zero(ev);
            ev.type = g_ev_frame_ready;
            SDL_PushEvent(&ev);
        }
#endif
    }
    return DR_OK;
}

// ==================== AUDIO & CONNECTION CALLBACKS ====================

static int audio_init(int audioConfig, const POPUS_MULTISTREAM_CONFIGURATION opusConfig, void *ctx, int flags) {
    (void)audioConfig; (void)ctx; (void)flags;
    int err = 0;
    g_audio_channels = opusConfig->channelCount;
    g_audio_sample_rate = opusConfig->sampleRate;
    g_audio_samples_per_frame = opusConfig->samplesPerFrame;

    g_opus = opus_multistream_decoder_create(
        opusConfig->sampleRate,
        opusConfig->channelCount,
        opusConfig->streams,
        opusConfig->coupledStreams,
        opusConfig->mapping,
        &err
    );
    if (!g_opus || err != OPUS_OK) {
        if (g_opus) { opus_multistream_decoder_destroy(g_opus); g_opus = NULL; }
        return -1;
    }

    g_pcm_buf = (int16_t *)malloc((size_t)g_audio_samples_per_frame * g_audio_channels * sizeof(int16_t) * 2);
    if (!g_pcm_buf) {
        opus_multistream_decoder_destroy(g_opus);
        g_opus = NULL;
        return -2;
    }

    SDL_AudioSpec spec;
    spec.format = SDL_AUDIO_S16;
    spec.channels = g_audio_channels;
    spec.freq = g_audio_sample_rate;

    g_audio_stream = SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &spec, NULL, NULL);
    if (g_audio_stream) {
        SDL_ResumeAudioStreamDevice(g_audio_stream);
    }
    return 0;
}

static void audio_cleanup(void) {
    if (g_audio_stream) { SDL_DestroyAudioStream(g_audio_stream); g_audio_stream = NULL; }
    if (g_opus) { opus_multistream_decoder_destroy(g_opus); g_opus = NULL; }
    free(g_pcm_buf); g_pcm_buf = NULL;
}

static void audio_decode_play(char *sampleData, int sampleLength) {
    if (!g_opus || !g_audio_stream || !g_pcm_buf || atomic_load(&g_stop_requested)) return;
    // Per opus_multistream_decode API: PLC (sampleData == NULL) MUST receive the exact missing frame size.
    int frame_size = (sampleData == NULL) ? g_audio_samples_per_frame : (g_audio_samples_per_frame * 2);
    int decoded = opus_multistream_decode(
        g_opus,
        (const unsigned char *)sampleData,
        sampleLength,
        g_pcm_buf,
        frame_size,
        0
    );
    if (decoded > 0) {
        if (!atomic_load(&g_audio_enabled)) {
            if (SDL_GetAudioStreamQueued(g_audio_stream) > 0) {
                SDL_ClearAudioStream(g_audio_stream);
            }
            return;
        }
        int max_queued = (g_audio_sample_rate * g_audio_channels * 2) / 16; // ~62 ms cap
        if (SDL_GetAudioStreamQueued(g_audio_stream) > max_queued) {
            SDL_ClearAudioStream(g_audio_stream);
        }
        SDL_PutAudioStreamData(g_audio_stream, g_pcm_buf, decoded * g_audio_channels * (int)sizeof(int16_t));
    }
}

static void cl_stage_starting(int stage) {
    if (atomic_load(&g_renegotiating) || atomic_load(&g_first_frame_ready)) return;
    switch (stage) {
        case STAGE_RTSP_HANDSHAKE:
            emit_event("stage", 68, "rtsp");
            break;
        case STAGE_CONTROL_STREAM_INIT:
        case STAGE_CONTROL_STREAM_START:
            emit_event("stage", 76, "control");
            break;
        case STAGE_VIDEO_STREAM_INIT:
        case STAGE_VIDEO_STREAM_START:
            emit_event("stage", 84, "video");
            break;
        case STAGE_AUDIO_STREAM_START:
        case STAGE_INPUT_STREAM_START:
            emit_event("stage", 90, "input");
            break;
        default:
            break;
    }
}
static void cl_stage_complete(int stage) { (void)stage; }
static void cl_stage_failed(int stage, int errorCode) {
    char buf[256];
    snprintf(buf, sizeof(buf), "Kết nối thất bại ở bước %s (mã %d)", LiGetStageName(stage), errorCode);
    emit_event("error", errorCode, buf);
}
static void cl_conn_started(void) {
    if (!atomic_load(&g_renegotiating) && !atomic_load(&g_first_frame_ready)) {
        emit_event("stage", 94, "waiting_frame");
    }
    emit_event("connected", 0, "Stream started");
}
static void cl_conn_terminated(int errorCode) {
    if (atomic_load(&g_suppress_conn_term)) {
        return;
    }
    atomic_store(&g_conn_terminated, true);
    atomic_store(&g_stop_requested, true);
    g_term_error = errorCode;
    if (errorCode != ML_ERROR_GRACEFUL_TERMINATION) {
        char buf[256];
        snprintf(buf, sizeof(buf), "Phiên kết nối bị ngắt (mã %d)", errorCode);
        emit_event("error", errorCode, buf);
    }
    if (atomic_load(&g_sdl_ready)) {
        if (g_ev_conn_ended != 0) {
            SDL_Event ev;
            SDL_zero(ev);
            ev.type = g_ev_conn_ended;
            SDL_PushEvent(&ev);
        }
        SDL_Event qev;
        SDL_zero(qev);
        qev.type = SDL_EVENT_QUIT;
        SDL_PushEvent(&qev);
    }
}
static void cl_log_message(const char *fmt, ...) { (void)fmt; }
static void cl_rumble(unsigned short controllerNumber, unsigned short lowFreq, unsigned short highFreq) {
    if (controllerNumber >= 4) return;
    if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
    if (g_gamepads[controllerNumber]) {
        SDL_RumbleGamepad(g_gamepads[controllerNumber], lowFreq, highFreq, 1000);
    }
    if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
}
static void cl_conn_status(int status) {
    bool poor = (status == CONN_STATUS_POOR);
    if (poor != atomic_load(&g_conn_poor)) {
        atomic_store(&g_conn_poor, poor);
        atomic_store(&g_hud_dirty, true);
    }
}
static void cl_set_hdr(bool hdr) {
    atomic_store(&g_hdr_active, hdr);
    atomic_store(&g_hdr_pending_apply, true);
    emit_event("hdr_mode", hdr ? 1 : 0, hdr ? "hdr10" : "sdr");
    wake_render_thread(false, true);
}

// ==================== KEYBOARD, CURSOR, GAMEPAD & TELEMETRY ====================

static short sdl_scancode_to_vk(SDL_Scancode sc, bool *extended) {
    *extended = false;
    if (sc >= SDL_SCANCODE_A && sc <= SDL_SCANCODE_Z) return (short)('A' + (sc - SDL_SCANCODE_A));
    if (sc >= SDL_SCANCODE_1 && sc <= SDL_SCANCODE_9) return (short)('1' + (sc - SDL_SCANCODE_1));
    if (sc == SDL_SCANCODE_0) return '0';
    if (sc >= SDL_SCANCODE_F1 && sc <= SDL_SCANCODE_F12) return (short)(0x70 + (sc - SDL_SCANCODE_F1));
    if (sc >= SDL_SCANCODE_F13 && sc <= SDL_SCANCODE_F24) return (short)(0x7C + (sc - SDL_SCANCODE_F13));
    switch (sc) {
        case SDL_SCANCODE_RETURN: return 0x0D;
        case SDL_SCANCODE_ESCAPE: return 0x1B;
        case SDL_SCANCODE_BACKSPACE: return 0x08;
        case SDL_SCANCODE_TAB: return 0x09;
        case SDL_SCANCODE_SPACE: return 0x20;
        case SDL_SCANCODE_MINUS: return 0xBD;
        case SDL_SCANCODE_EQUALS: return 0xBB;
        case SDL_SCANCODE_LEFTBRACKET: return 0xDB;
        case SDL_SCANCODE_RIGHTBRACKET: return 0xDD;
        case SDL_SCANCODE_BACKSLASH: return 0xDC;
        case SDL_SCANCODE_NONUSBACKSLASH: return 0xE2;
        case SDL_SCANCODE_SEMICOLON: return 0xBA;
        case SDL_SCANCODE_APOSTROPHE: return 0xDE;
        case SDL_SCANCODE_GRAVE: return 0xC0;
        case SDL_SCANCODE_COMMA: return 0xBC;
        case SDL_SCANCODE_PERIOD: return 0xBE;
        case SDL_SCANCODE_SLASH: return 0xBF;
        case SDL_SCANCODE_CAPSLOCK: return 0x14;
        case SDL_SCANCODE_PRINTSCREEN: *extended = true; return 0x2C;
        case SDL_SCANCODE_SCROLLLOCK: return 0x91;
        case SDL_SCANCODE_PAUSE: return 0x13;
        case SDL_SCANCODE_INSERT: *extended = true; return 0x2D;
        case SDL_SCANCODE_HOME: *extended = true; return 0x24;
        case SDL_SCANCODE_PAGEUP: *extended = true; return 0x21;
        case SDL_SCANCODE_DELETE: *extended = true; return 0x2E;
        case SDL_SCANCODE_END: *extended = true; return 0x23;
        case SDL_SCANCODE_PAGEDOWN: *extended = true; return 0x22;
        case SDL_SCANCODE_RIGHT: *extended = true; return 0x27;
        case SDL_SCANCODE_LEFT: *extended = true; return 0x25;
        case SDL_SCANCODE_DOWN: *extended = true; return 0x28;
        case SDL_SCANCODE_UP: *extended = true; return 0x26;
        case SDL_SCANCODE_NUMLOCKCLEAR: *extended = true; return 0x90;
        case SDL_SCANCODE_KP_DIVIDE: *extended = true; return 0x6F;
        case SDL_SCANCODE_KP_MULTIPLY: return 0x6A;
        case SDL_SCANCODE_KP_MINUS: return 0x6D;
        case SDL_SCANCODE_KP_PLUS: return 0x6B;
        case SDL_SCANCODE_KP_ENTER: *extended = true; return 0x0D;
        case SDL_SCANCODE_KP_1: return 0x61;
        case SDL_SCANCODE_KP_2: return 0x62;
        case SDL_SCANCODE_KP_3: return 0x63;
        case SDL_SCANCODE_KP_4: return 0x64;
        case SDL_SCANCODE_KP_5: return 0x65;
        case SDL_SCANCODE_KP_6: return 0x66;
        case SDL_SCANCODE_KP_7: return 0x67;
        case SDL_SCANCODE_KP_8: return 0x68;
        case SDL_SCANCODE_KP_9: return 0x69;
        case SDL_SCANCODE_KP_0: return 0x60;
        case SDL_SCANCODE_KP_PERIOD: return 0x6E;
        case SDL_SCANCODE_APPLICATION: *extended = true; return 0x5D;
        case SDL_SCANCODE_MUTE: *extended = true; return 0xAD;
        case SDL_SCANCODE_VOLUMEDOWN: *extended = true; return 0xAE;
        case SDL_SCANCODE_VOLUMEUP: *extended = true; return 0xAF;
        case SDL_SCANCODE_MEDIA_NEXT_TRACK: *extended = true; return 0xB0;
        case SDL_SCANCODE_MEDIA_PREVIOUS_TRACK: *extended = true; return 0xB1;
        case SDL_SCANCODE_MEDIA_STOP: *extended = true; return 0xB2;
        case SDL_SCANCODE_MEDIA_PLAY_PAUSE: *extended = true; return 0xB3;
        case SDL_SCANCODE_LCTRL: return 0xA2;
        case SDL_SCANCODE_LSHIFT: return 0xA0;
        case SDL_SCANCODE_LALT: return 0xA4;
        case SDL_SCANCODE_LGUI: *extended = true; return 0x5B;
        case SDL_SCANCODE_RCTRL: *extended = true; return 0xA3;
        case SDL_SCANCODE_RSHIFT: return 0xA1;
        case SDL_SCANCODE_RALT: *extended = true; return 0xA5;
        case SDL_SCANCODE_RGUI: *extended = true; return 0x5C;
        default: return 0;
    }
}

static char sdl_mod_to_li(SDL_Keymod mod) {
    char m = 0;
    if (mod & SDL_KMOD_SHIFT) m |= MODIFIER_SHIFT;
    if (mod & SDL_KMOD_CTRL) m |= MODIFIER_CTRL;
    if (mod & SDL_KMOD_ALT) m |= MODIFIER_ALT;
    if (mod & SDL_KMOD_GUI) m |= MODIFIER_META;
    return m;
}

#ifdef _WIN32
// Read authoritative OS hardware modifier state so stale SDL_Keymod can NEVER stick modifiers after focus transitions.
static char ir_current_win_modifiers(void) {
    char m = 0;
    if ((GetAsyncKeyState(VK_LSHIFT) & 0x8000) || (GetAsyncKeyState(VK_RSHIFT) & 0x8000)) m |= MODIFIER_SHIFT;
    if ((GetAsyncKeyState(VK_LCONTROL) & 0x8000) || (GetAsyncKeyState(VK_RCONTROL) & 0x8000)) m |= MODIFIER_CTRL;
    if ((GetAsyncKeyState(VK_LMENU) & 0x8000) || (GetAsyncKeyState(VK_RMENU) & 0x8000)) m |= MODIFIER_ALT;
    if ((GetAsyncKeyState(VK_LWIN) & 0x8000) || (GetAsyncKeyState(VK_RWIN) & 0x8000)) m |= MODIFIER_META;
    return m;
}

static void ir_sync_sdl_mods_from_os(void) {
    SDL_Keymod m = SDL_KMOD_NONE;
    if (GetAsyncKeyState(VK_LSHIFT) & 0x8000)   m |= SDL_KMOD_LSHIFT;
    if (GetAsyncKeyState(VK_RSHIFT) & 0x8000)   m |= SDL_KMOD_RSHIFT;
    if (GetAsyncKeyState(VK_LCONTROL) & 0x8000) m |= SDL_KMOD_LCTRL;
    if (GetAsyncKeyState(VK_RCONTROL) & 0x8000) m |= SDL_KMOD_RCTRL;
    if (GetAsyncKeyState(VK_LMENU) & 0x8000)    m |= SDL_KMOD_LALT;
    if (GetAsyncKeyState(VK_RMENU) & 0x8000)    m |= SDL_KMOD_RALT;
    if (GetAsyncKeyState(VK_LWIN) & 0x8000)     m |= SDL_KMOD_LGUI;
    if (GetAsyncKeyState(VK_RWIN) & 0x8000)     m |= SDL_KMOD_RGUI;
    if (GetKeyState(VK_CAPITAL) & 0x0001)       m |= SDL_KMOD_CAPS;
    if (GetKeyState(VK_NUMLOCK) & 0x0001)       m |= SDL_KMOD_NUM;
    if (GetKeyState(VK_SCROLL) & 0x0001)        m |= SDL_KMOD_SCROLL;
    SDL_SetModState(m);
}
#endif

static void update_sys_key_grab(void) {
    bool grab = false;
    if (g_opts.capture_sys_keys == 2) grab = true;
    else if (g_opts.capture_sys_keys == 1 && g_is_fullscreen) grab = true;
#ifdef _WIN32
    // On Windows we use our single symmetric WH_KEYBOARD_LL hook (ir_low_level_kb_proc) exclusively;
    // avoid SDL_SetWindowKeyboardGrab which installs a second competing WH_KEYBOARD_LL hook.
    g_hook_active = grab;
#else
    if (g_window) {
        SDL_SetWindowKeyboardGrab(g_window, grab);
    }
#endif
}

static void sync_cursor_visibility(void) {
    // Hybrid cursor engine:
    // - Desktop Mode (Plan B): when Host confirms standard cursor shape (1..13) over QUIC 0x05,
    //   render the 0 ms local Windows hardware cursor with exact synced Host shape (Host cursors hidden).
    // - Game Mode / relative mouse / custom in-video cursor (255) / hidden (0) / fallback (-1):
    //   hide local cursor (except crisp IDC_ARROW over the PC Stream Toolbar).
    bool on_ui = g_tb_mouse_over || g_tb_dragging_slider;
#ifdef _WIN32
    bool local_hw = !on_ui && g_window_focused && g_mouse_inside && use_local_hw_cursor();
    bool should_hide = !on_ui && !local_hw && ((g_relative_mouse && g_rel_captured) || (!g_relative_mouse && g_window_focused && g_mouse_inside));
#else
    bool should_hide = !on_ui && (g_relative_mouse || (g_window_focused && g_mouse_inside));
#endif
    if (should_hide && !g_cursor_hidden) {
        SDL_HideCursor();
        g_cursor_hidden = true;
    } else if (!should_hide && g_cursor_hidden) {
        SDL_ShowCursor();
        g_cursor_hidden = false;
    }
#ifdef _WIN32
    if (on_ui) {
        SetCursor(g_sys_cursors[1] ? g_sys_cursors[1] : LoadCursorW(NULL, IDC_ARROW));
    } else if (local_hw) {
        SetCursor(current_local_hw_cursor());
    } else if (should_hide && (g_rel_captured || g_mouse_inside)) {
        SetCursor(NULL);
    } else if (g_mouse_inside) {
        SetCursor(g_sys_cursors[1] ? g_sys_cursors[1] : LoadCursorW(NULL, IDC_ARROW));
    }
#endif
}

static void release_all_held_keys(void);
static void flush_pending_mouse_now(uint64_t now_ns);

#ifdef _WIN32
static bool ir_is_viewport_foreground(void) {
    if (!g_win32_hwnd) return false;
    if (g_parent_hwnd && !atomic_load(&g_child_visible)) return false;
    HWND top = g_parent_hwnd ? g_parent_hwnd : g_win32_hwnd;
    if (IsIconic(top)) return false;
    HWND fg = GetForegroundWindow();
    return (fg == top || fg == g_win32_hwnd || (fg && IsChild(top, fg)));
}

static void ir_register_raw_mouse(bool enable) {
    if (enable == g_raw_mouse_registered) return;
    RAWINPUTDEVICE rid;
    ZeroMemory(&rid, sizeof(rid));
    rid.usUsagePage = 0x01; // HID_USAGE_PAGE_GENERIC
    rid.usUsage = 0x02;     // HID_USAGE_GENERIC_MOUSE
    if (enable) {
        if (!g_win32_hwnd) return;
        // Foreground-only raw input (dwFlags=0) delivers lowest-latency WM_INPUT without background overhead.
        rid.dwFlags = 0;
        rid.hwndTarget = g_win32_hwnd;
    } else {
        rid.dwFlags = RIDEV_REMOVE;
        rid.hwndTarget = NULL;
    }
    if (RegisterRawInputDevices(&rid, 1, sizeof(rid))) {
        g_raw_mouse_registered = enable;
    }
}

static void ir_apply_rel_clip_rect(void) {
    if (!g_win32_hwnd) return;
    RECT cr;
    if (!GetClientRect(g_win32_hwnd, &cr)) return;
    int cw = cr.right - cr.left;
    int ch = cr.bottom - cr.top;
    if (cw < 16 || ch < 16) return;
    POINT tl = { cr.left, cr.top };
    POINT br = { cr.right, cr.bottom };
    ClientToScreen(g_win32_hwnd, &tl);
    ClientToScreen(g_win32_hwnd, &br);
    int cx = (tl.x + br.x) / 2;
    int cy = (tl.y + br.y) / 2;
    RECT clip = { cx - 2, cy - 2, cx + 2, cy + 2 };
    if (ClipCursor(&clip)) {
        g_rel_clip_active = true;
        SetCursorPos(cx, cy);
    }
}

static void ir_update_relative_capture(void) {
    bool tb_open = atomic_load(&g_tb_expanded);
    bool want = g_relative_mouse && g_window_focused && !tb_open && !g_tb_dragging_slider && ir_is_viewport_foreground();
    if (want) {
        g_tb_mouse_over = false;
        if (atomic_exchange(&g_tb_hover_id, 0) != 0) {
            atomic_store(&g_tb_dirty, true);
        }
        if (!g_rel_captured) {
            g_rel_captured = true;
            g_pend_rel = false;
            g_pend_rel_dx = g_pend_rel_dy = 0.0f;
            g_rel_rem_x = g_rel_rem_y = 0.0f;
            ir_register_raw_mouse(true);
            ir_apply_rel_clip_rect();
        }
    } else {
        if (g_rel_clip_active) {
            ClipCursor(NULL);
            g_rel_clip_active = false;
        }
        if (g_raw_mouse_registered) {
            ir_register_raw_mouse(false);
        }
        if (g_rel_captured) {
            g_rel_captured = false;
            g_pend_rel = false;
            g_pend_rel_dx = g_pend_rel_dy = 0.0f;
            g_rel_rem_x = g_rel_rem_y = 0.0f;
        }
    }
    sync_cursor_visibility();
}
static void ir_acquire_child_focus(void) {
    if (!g_win32_hwnd) return;
    if (g_parent_hwnd) {
        if (!atomic_load(&g_child_visible) || !atomic_load(&g_tab_active)) return;
        if (!ir_is_viewport_foreground()) return;
        // NEVER detach AttachThreadInput mid-session (it severs SetParent cross-process input queues).
        // g_attached_parent_tid is attached once after SetParent and detached once in teardown.
        SetFocus(g_win32_hwnd);
        g_window_focused = (GetFocus() == g_win32_hwnd);
        if (g_window_focused) {
            ir_sync_sdl_mods_from_os();
        }
    } else {
        SetFocus(g_win32_hwnd);
        g_window_focused = true;
        ir_sync_sdl_mods_from_os();
    }
}

static void ir_release_child_focus_to_parent(void) {
    if (!g_win32_hwnd || !g_parent_hwnd) return;
    if (GetFocus() == g_win32_hwnd) {
        SetFocus(g_parent_hwnd);
    }
}

static void ir_send_utf16_text(const wchar_t *wstr, int wlen) {
    if (!wstr || wlen <= 0 || atomic_load(&g_renegotiating) || atomic_load(&g_stop_requested)) return;
    char utf8[512];
    int n = WideCharToMultiByte(CP_UTF8, 0, wstr, wlen, utf8, (int)sizeof(utf8) - 1, NULL, NULL);
    if (n <= 0) return;
    utf8[n] = '\0';
    // Enqueue into SDL's exact FIFO event queue so EVKey/UniKey batches [VK_BACK x N, Unicode chars]
    // always dispatch strictly in chronological order (backspaces first, replacement text second).
    if (g_ev_utf8_text != 0 && atomic_load(&g_sdl_ready)) {
        char *copy = (char *)malloc((size_t)n + 1);
        if (copy) {
            memcpy(copy, utf8, (size_t)n + 1);
            SDL_Event uev;
            SDL_zero(uev);
            uev.type = g_ev_utf8_text;
            uev.user.code = (Sint32)n;
            uev.user.data1 = copy;
            if (!SDL_PushEvent(&uev)) {
                free(copy);
                LiSendUtf8TextEvent(utf8, (unsigned int)n);
            }
            return;
        }
    }
    LiSendUtf8TextEvent(utf8, (unsigned int)n);
}

static LRESULT CALLBACK ir_child_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCCALCSIZE && g_parent_hwnd != NULL) {
        // Guarantee strict 0px non-client border on all 4 sides of embedded WS_CHILD viewport.
        return 0;
    } else if (msg == WM_ERASEBKGND && g_parent_hwnd != NULL) {
        return 1;
    } else if (msg == WM_APP_FIRST_FRAME) {
        if (g_parent_hwnd && atomic_load(&g_tab_active) && !atomic_load(&g_child_visible)) {
            atomic_store(&g_child_visible, true);
            ShowWindow(g_win32_hwnd, SW_SHOWNA);
            SetWindowPos(g_win32_hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            ir_acquire_child_focus();
            PostMessageW(g_win32_hwnd, WM_APP_REFOCUS, 0, 0);
            ir_update_relative_capture();
            wake_render_thread(true, true);
        }
        return 0;
    } else if (msg == WM_APP_REFOCUS) {
        if (g_parent_hwnd && atomic_load(&g_tab_active) && atomic_load(&g_child_visible) && ir_is_viewport_foreground()) {
            ir_acquire_child_focus();
            ir_update_relative_capture();
        }
        return 0;
    } else if (msg == WM_INPUT) {
        if (g_relative_mouse && g_rel_captured && !atomic_load(&g_tb_expanded) && ir_is_viewport_foreground()) {
            UINT sz = 0;
            if (GetRawInputData((HRAWINPUT)lp, RID_INPUT, NULL, &sz, sizeof(RAWINPUTHEADER)) == 0 && sz > 0 && sz <= 256) {
                uint8_t buf[256];
                if (GetRawInputData((HRAWINPUT)lp, RID_INPUT, buf, &sz, sizeof(RAWINPUTHEADER)) == sz) {
                    const RAWINPUT *ri = (const RAWINPUT *)buf;
                    if (ri->header.dwType == RIM_TYPEMOUSE) {
                        const RAWMOUSE *rm = &ri->data.mouse;
                        if ((rm->usFlags & MOUSE_MOVE_ABSOLUTE) == 0) {
                            LONG dx = rm->lLastX;
                            LONG dy = rm->lLastY;
                            if (dx != 0 || dy != 0) {
                                g_pend_rel_dx += (float)dx;
                                g_pend_rel_dy += (float)dy;
                                g_pend_rel = true;
                                uint64_t now_ns = SDL_GetTicksNS();
                                if (now_ns - g_last_mouse_flush_ns >= 1000000ULL) {
                                    flush_pending_mouse_now(now_ns);
                                }
                            }
                        }
                    }
                }
            }
            return 0;
        }
    } else if (msg == WM_SETCURSOR && LOWORD(lp) == HTCLIENT) {
        if (g_tb_mouse_over || g_tb_dragging_slider) {
            SetCursor(g_sys_cursors[1] ? g_sys_cursors[1] : LoadCursorW(NULL, IDC_ARROW));
            return TRUE;
        }
        if (g_window_focused && use_local_hw_cursor()) {
            SetCursor(current_local_hw_cursor());
            return TRUE;
        }
        if ((g_relative_mouse && g_rel_captured) || (!g_relative_mouse && g_window_focused && g_mouse_inside)) {
            SetCursor(NULL);
            return TRUE;
        }
    } else if (msg == WM_GETMINMAXINFO && g_parent_hwnd != NULL) {
        // Never let SDL clamp the embedded WS_CHILD viewport max size on resize/maximize.
        return DefWindowProcW(hwnd, msg, wp, lp);
    } else if (msg == WM_SIZE && g_parent_hwnd != NULL && wp != SIZE_MINIMIZED) {
        int nw = (int)LOWORD(lp);
        int nh = (int)HIWORD(lp);
        if (nw > 0 && nh > 0) {
            g_win_w = nw;
            g_win_h = nh;
            if (g_rel_captured) {
                ir_apply_rel_clip_rect();
            }
            atomic_store(&g_tb_dirty, true);
            wake_render_thread(true, true);
        }
    } else if (msg == WM_MOUSEACTIVATE) {
        if (g_parent_hwnd != NULL) {
            if (GetFocus() != hwnd) {
                ir_acquire_child_focus();
            }
            // Post deferred refocus so g_win32_hwnd always reclaims focus AFTER parent activation & wry::MoveFocus.
            PostMessageW(hwnd, WM_APP_REFOCUS, 0, 0);
        }
        if (g_relative_mouse && !g_rel_captured && !atomic_load(&g_tb_expanded)) {
            ir_update_relative_capture();
        }
        return MA_ACTIVATE;
    } else if (msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN || msg == WM_XBUTTONDOWN) {
        if (g_parent_hwnd != NULL && GetFocus() != hwnd) {
            ir_acquire_child_focus();
            if (GetFocus() != hwnd) {
                PostMessageW(hwnd, WM_APP_REFOCUS, 0, 0);
            }
        }
        if (g_relative_mouse && !g_rel_captured && !atomic_load(&g_tb_expanded)) {
            ir_update_relative_capture();
        }
    } else if (msg == WM_SETFOCUS) {
        atomic_store(&g_os_switching_out, false);
        g_window_focused = true;
        ir_sync_sdl_mods_from_os();
        ir_update_relative_capture();
    } else if (msg == WM_KILLFOCUS || msg == WM_CANCELMODE) {
        atomic_store(&g_os_switching_out, false);
        g_window_focused = false;
        release_all_held_keys();
        ir_update_relative_capture();
    } else if ((msg == WM_KEYDOWN || msg == WM_KEYUP) && wp == VK_PACKET) {
        // EVKey / UniKey / Windows Emoji inject Unicode via SendInput(KEYEVENTF_UNICODE) -> VK_PACKET + WM_CHAR.
        if (msg == WM_KEYDOWN) {
            g_expect_packet_char = true;
        }
        return 0;
    } else if (msg == WM_CHAR) {
        unsigned int scan = (unsigned int)((lp >> 16) & 0xFF);
        if (g_expect_packet_char || scan == 0) {
            g_expect_packet_char = false;
            uint16_t ch = (uint16_t)(wp & 0xFFFF);
            if (ch >= 0x20) {
                if (ch >= 0xD800 && ch <= 0xDBFF) {
                    g_pending_hi_surrogate = ch;
                } else if (ch >= 0xDC00 && ch <= 0xDFFF && g_pending_hi_surrogate != 0) {
                    wchar_t pair[2] = { (wchar_t)g_pending_hi_surrogate, (wchar_t)ch };
                    g_pending_hi_surrogate = 0;
                    ir_send_utf16_text(pair, 2);
                } else {
                    g_pending_hi_surrogate = 0;
                    wchar_t one = (wchar_t)ch;
                    ir_send_utf16_text(&one, 1);
                }
            } else {
                g_pending_hi_surrogate = 0;
            }
            return 0;
        }
    } else if (msg == WM_IME_COMPOSITION && (lp & GCS_RESULTSTR)) {
        HIMC himc = ImmGetContext(hwnd);
        if (himc) {
            LONG bytes = ImmGetCompositionStringW(himc, GCS_RESULTSTR, NULL, 0);
            if (bytes > 0 && bytes <= 256) {
                wchar_t buf[130];
                LONG got = ImmGetCompositionStringW(himc, GCS_RESULTSTR, buf, (DWORD)bytes);
                if (got > 0) {
                    ir_send_utf16_text(buf, (int)(got / (LONG)sizeof(wchar_t)));
                }
            }
            ImmReleaseContext(hwnd, himc);
            return 0;
        }
    }
    return g_orig_wndproc ? CallWindowProcW(g_orig_wndproc, hwnd, msg, wp, lp) : DefWindowProcW(hwnd, msg, wp, lp);
}

static void apply_pending_ctrl_cmds(void) {
    bool has_bounds = false, has_vis = false, has_focus_cmd = false, has_fs = false, has_dm = false, has_cursor = false;
    int bx = 0, by = 0, bw = 0, bh = 0;
    int vis = 1, focus = 1, focus_cmd = 1, fs = 0, dm = 1, cursor_shape = -1;

    AcquireSRWLockExclusive(&g_ctrl_lock);
    if (g_ctrl_has_bounds) {
        has_bounds = true;
        bx = g_ctrl_bx; by = g_ctrl_by; bw = g_ctrl_bw; bh = g_ctrl_bh;
        g_ctrl_has_bounds = false;
    }
    if (g_ctrl_has_vis) {
        has_vis = true;
        vis = g_ctrl_vis; focus = g_ctrl_focus;
        g_ctrl_has_vis = false;
    }
    if (g_ctrl_has_focus_cmd) {
        has_focus_cmd = true;
        focus_cmd = g_ctrl_focus_cmd;
        g_ctrl_has_focus_cmd = false;
    }
    if (g_ctrl_has_fs) {
        has_fs = true;
        fs = g_ctrl_fs;
        g_ctrl_has_fs = false;
    }
    if (g_ctrl_has_dm) {
        has_dm = true;
        dm = g_ctrl_dm;
        g_ctrl_has_dm = false;
    }
    if (g_ctrl_has_cursor_shape) {
        has_cursor = true;
        cursor_shape = g_ctrl_cursor_shape;
        g_ctrl_has_cursor_shape = false;
    }
    ReleaseSRWLockExclusive(&g_ctrl_lock);

    if (has_bounds && g_win32_hwnd && g_parent_hwnd) {
        // Strictly use Win32 SetWindowPos on embedded WS_CHILD (NEVER call SDL_SetWindowSize which
        // runs AdjustWindowRectExForDpi against SDL's cached flags and introduces borders/offsets).
        SetWindowPos(g_win32_hwnd, HWND_TOP, bx, by, bw, bh, SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED);
        RECT crc;
        if (GetClientRect(g_win32_hwnd, &crc) && (crc.right - crc.left) > 0 && (crc.bottom - crc.top) > 0) {
            g_win_w = crc.right - crc.left;
            g_win_h = crc.bottom - crc.top;
        } else {
            g_win_w = bw;
            g_win_h = bh;
        }
        atomic_store(&g_tb_dirty, true);
        atomic_store(&g_hud_dirty, true);
        if (g_rel_captured) {
            ir_apply_rel_clip_rect();
        }
        wake_render_thread(true, true);
    }

    if (has_vis && g_win32_hwnd && g_parent_hwnd) {
        if (vis) {
            atomic_store(&g_tab_active, true);
            if (atomic_load(&g_first_frame_ready)) {
                atomic_store(&g_child_visible, true);
                ShowWindow(g_win32_hwnd, SW_SHOWNA);
                SetWindowPos(g_win32_hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                if (focus) {
                    ir_acquire_child_focus();
                    if (GetFocus() != g_win32_hwnd) {
                        PostMessageW(g_win32_hwnd, WM_APP_REFOCUS, 0, 0);
                    }
                }
                ir_update_relative_capture();
            }
            atomic_store(&g_tb_dirty, true);
            wake_render_thread(true, true);
        } else {
            atomic_store(&g_tab_active, false);
            atomic_store(&g_child_visible, false);
            g_window_focused = false;
            g_mouse_inside = false;
            g_tb_mouse_over = false;
            g_tb_dragging_slider = false;
            g_host_cursor_shape = -1;
            release_all_held_keys();
            ir_update_relative_capture();
            ir_release_child_focus_to_parent();
            ShowWindow(g_win32_hwnd, SW_HIDE);
        }
        sync_cursor_visibility();
    }

    if (has_cursor) {
        if (g_host_cursor_shape != cursor_shape) {
            g_host_cursor_shape = cursor_shape;
            sync_cursor_visibility();
        }
    }

    if (has_focus_cmd && g_win32_hwnd && g_parent_hwnd) {
        if (focus_cmd) {
            if (atomic_load(&g_tab_active) && atomic_load(&g_child_visible) && ir_is_viewport_foreground()) {
                ir_acquire_child_focus();
                if (GetFocus() != g_win32_hwnd) {
                    PostMessageW(g_win32_hwnd, WM_APP_REFOCUS, 0, 0);
                }
                ir_update_relative_capture();
            }
        } else {
            g_window_focused = false;
            release_all_held_keys();
            ir_update_relative_capture();
        }
        sync_cursor_visibility();
    }

    if (has_fs) {
        g_is_fullscreen = (fs != 0);
        update_sys_key_grab();
    }
    if (has_dm) {
        atomic_store(&g_tb_session_dm, dm);
        g_is_fullscreen = (dm == 0 || dm == 2);
        update_sys_key_grab();
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    }
}
#endif

static void send_abs_mouse_pos(float win_x, float win_y) {
    RECT vdst;
    int bbw, bbh, sw, sh;
#ifdef _WIN32
    AcquireSRWLockShared(&g_geom_lock);
#endif
    vdst = g_video_dst;
    bbw = g_bb_w;
    bbh = g_bb_h;
    sw = g_stream_w;
    sh = g_stream_h;
#ifdef _WIN32
    ReleaseSRWLockShared(&g_geom_lock);
#endif
    float dst_w = (float)(vdst.right - vdst.left);
    float dst_h = (float)(vdst.bottom - vdst.top);
    if (dst_w <= 1.0f || dst_h <= 1.0f) return;
    int eff_w = g_win_w;
    int eff_h = g_win_h;
#ifdef _WIN32
    if (g_win32_hwnd && g_parent_hwnd) {
        RECT crc;
        if (GetClientRect(g_win32_hwnd, &crc) && (crc.right - crc.left) > 0 && (crc.bottom - crc.top) > 0) {
            eff_w = crc.right - crc.left;
            eff_h = crc.bottom - crc.top;
        }
    }
#endif
    float sx = (float)bbw / (float)(eff_w > 0 ? eff_w : 1);
    float sy = (float)bbh / (float)(eff_h > 0 ? eff_h : 1);
    float px = win_x * sx - (float)vdst.left;
    float py = win_y * sy - (float)vdst.top;
    if (px < 0.0f) px = 0.0f;
    if (px > dst_w - 1.0f) px = dst_w - 1.0f;
    if (py < 0.0f) py = 0.0f;
    if (py > dst_h - 1.0f) py = dst_h - 1.0f;
    int ref_w = (sw > 0) ? sw : (int)dst_w;
    int ref_h = (sh > 0) ? sh : (int)dst_h;
    if (ref_w < 2) ref_w = 2;
    if (ref_h < 2) ref_h = 2;
    long rx = lroundf((px / (dst_w - 1.0f)) * (float)(ref_w - 1));
    long ry = lroundf((py / (dst_h - 1.0f)) * (float)(ref_h - 1));
    if (rx < 0) rx = 0; else if (rx >= ref_w) rx = ref_w - 1;
    if (ry < 0) ry = 0; else if (ry >= ref_h) ry = ref_h - 1;
    LiSendMousePositionEvent((short)rx, (short)ry, (short)ref_w, (short)ref_h);
}

static bool update_telemetry(uint64_t now_ns) {
    if (g_stat_window_start_ns == 0) {
        g_stat_window_start_ns = now_ns;
        g_last_log_stats_ns = now_ns;
        return false;
    }
    uint64_t elapsed_ns = now_ns - g_stat_window_start_ns;
    if (elapsed_ns < 500000000ULL) {
        return false;
    }
    double sec = (double)elapsed_ns / 1e9;
    float rx_fps = 0.0f;
    bool using_hw = g_using_hw;
    if (g_frame_mutex) {
        SDL_LockMutex(g_frame_mutex);
        using_hw = g_using_hw;
        rx_fps = (float)((double)g_stat_rx_frames_acc / sec);
        g_hud_fps = (float)((double)g_stat_ren_frames_acc / sec);
        g_hud_mbps = (float)(((double)g_stat_bytes_acc * 8.0) / (sec * 1e6));
        g_hud_dec_ms = (g_stat_dec_cnt_acc > 0)
            ? (float)(((double)g_stat_dec_us_acc / (double)g_stat_dec_cnt_acc) / 1000.0)
            : 0.0f;
        g_stat_bytes_acc = 0;
        g_stat_rx_frames_acc = 0;
        g_stat_ren_frames_acc = 0;
        g_stat_dec_us_acc = 0;
        g_stat_dec_cnt_acc = 0;
        SDL_UnlockMutex(g_frame_mutex);
    }
    uint32_t rtt = 0, rtt_var = 0;
    if (!atomic_load(&g_renegotiating) && !atomic_load(&g_suppress_conn_term) && !atomic_load(&g_stop_requested)) {
        if (LiGetEstimatedRttInfo(&rtt, &rtt_var)) {
            g_hud_rtt_ms = rtt;
        }
    }
    g_stat_window_start_ns = now_ns;
    atomic_store(&g_hud_dirty, true);

    // Emit compact telemetry line to rotating debug log every 5 seconds (~110 bytes/5s -> ~0% SSD impact)
    if (now_ns - g_last_log_stats_ns >= 5000000000ULL) {
        g_last_log_stats_ns = now_ns;
        char codec_copy[24];
        CODEC_LOCK();
        strncpy(codec_copy, g_active_codec_name, sizeof(codec_copy) - 1);
        codec_copy[sizeof(codec_copy) - 1] = '\0';
        CODEC_UNLOCK();
        char line[192];
        snprintf(line, sizeof(line),
                 "res=%dx%d@%dHz fps=%.1f rx_fps=%.1f codec=%s dec=%s route=%s mbps=%.1f ping=%ums dec_ms=%.2f poor=%d",
                 g_stream_w > 0 ? g_stream_w : g_opts.width,
                 g_stream_h > 0 ? g_stream_h : g_opts.height,
                 g_opts.fps, (double)g_hud_fps, (double)rx_fps,
                 codec_copy, using_hw ? "D3D11VA" : "SW",
                 g_opts.is_relay ? "Relay" : "Direct",
                 (double)g_hud_mbps, g_hud_rtt_ms, (double)g_hud_dec_ms,
                 atomic_load(&g_conn_poor) ? 1 : 0);
        emit_event("stats", 0, line);
    }
    return true;
}

#ifdef _WIN32
static DWORD WINAPI ir_render_thread_proc(LPVOID param) {
    (void)param;
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    AVFrame *local_frame = av_frame_alloc();
    if (!local_frame) return 0;

    // Maintain strict 1:1 pairing between DXGI waitable object Wait and SwapChain Present
    // so early-exiting present_avframe or empty g_last_frame never desyncs the semaphore.
    bool wait_slot_consumed = false;

    while (!atomic_load(&g_render_stop)) {
        if (atomic_load(&g_render_pause_req)) {
            av_frame_unref(local_frame);
            atomic_store(&g_render_paused, true);
            if (g_render_wake_ev) {
                WaitForSingleObject(g_render_wake_ev, 50);
            } else {
                Sleep(4);
            }
            continue;
        }
        atomic_store(&g_render_paused, false);
        if (g_render_wake_ev) {
            WaitForSingleObject(g_render_wake_ev, 100);
        } else {
            Sleep(4);
        }
        if (atomic_load(&g_render_stop)) break;
        if (atomic_load(&g_render_pause_req)) continue;

        bool hidden = (g_parent_hwnd != NULL && !atomic_load(&g_tab_active));
        if (hidden) {
            // Drain latest decoded frame into g_last_frame so switching back to this tab shows live video immediately
            if (g_frame_mutex && g_pending_frame) {
                SDL_LockMutex(g_frame_mutex);
                if (g_has_pending_frame) {
                    av_frame_unref(g_last_frame);
                    av_frame_move_ref(g_last_frame, g_pending_frame);
                    g_has_pending_frame = false;
                }
                g_frame_ev_pending = false;
                SDL_UnlockMutex(g_frame_mutex);
            }
            update_telemetry(SDL_GetTicksNS());
            continue;
        }

        bool did_resize = false;
        if (atomic_exchange(&g_render_need_resize, false)) {
            resize_d3d11_swapchain();
            did_resize = true;
        }
        bool want_redraw = atomic_exchange(&g_render_need_redraw, false) || did_resize;

        bool has_pending = false;
        bool has_last = false;
        if (g_frame_mutex && g_pending_frame) {
            SDL_LockMutex(g_frame_mutex);
            has_pending = g_has_pending_frame;
            has_last = (g_last_frame != NULL && g_last_frame->width > 0);
            SDL_UnlockMutex(g_frame_mutex);
        }

        if (has_pending) {
            // Wait for DXGI swapchain slot BEFORE grabbing g_pending_frame so any newer decoded
            // frame arriving during the wait overwrites g_pending_frame and gets presented immediately.
            if (g_frame_waitable && !wait_slot_consumed) {
                if (WaitForSingleObjectEx(g_frame_waitable, 50, FALSE) == WAIT_OBJECT_0) {
                    wait_slot_consumed = true;
                }
            }
            if (atomic_load(&g_render_stop)) break;

            bool got_new = false;
            SDL_LockMutex(g_frame_mutex);
            if (g_has_pending_frame) {
                av_frame_move_ref(local_frame, g_pending_frame);
                g_has_pending_frame = false;
                got_new = true;
                if (g_last_frame) {
                    av_frame_unref(g_last_frame);
                    av_frame_ref(g_last_frame, local_frame);
                }
            }
            g_frame_ev_pending = false;
            SDL_UnlockMutex(g_frame_mutex);

            if (got_new) {
                update_telemetry(SDL_GetTicksNS());
                if (present_avframe(local_frame, true)) {
                    wait_slot_consumed = false;
                }
                av_frame_unref(local_frame);
            }
        } else {
            bool ui_dirty = atomic_load(&g_tb_dirty) || atomic_load(&g_toast_dirty);
            bool hud_tick = update_telemetry(SDL_GetTicksNS()) && (atomic_load(&g_show_hud) || has_transfer_banner());
            if ((want_redraw || hud_tick || ui_dirty) && has_last && g_frame_mutex && g_last_frame) {
                if (g_frame_waitable && !wait_slot_consumed) {
                    if (WaitForSingleObjectEx(g_frame_waitable, 50, FALSE) == WAIT_OBJECT_0) {
                        wait_slot_consumed = true;
                    }
                }
                if (atomic_load(&g_render_stop)) break;

                bool got_new = false;
                bool got_last = false;
                SDL_LockMutex(g_frame_mutex);
                if (g_has_pending_frame) {
                    av_frame_move_ref(local_frame, g_pending_frame);
                    g_has_pending_frame = false;
                    g_frame_ev_pending = false;
                    got_new = true;
                    if (g_last_frame) {
                        av_frame_unref(g_last_frame);
                        av_frame_ref(g_last_frame, local_frame);
                    }
                } else if (g_last_frame->width > 0) {
                    if (av_frame_ref(local_frame, g_last_frame) == 0) {
                        got_last = true;
                    }
                }
                SDL_UnlockMutex(g_frame_mutex);
                if (got_new) {
                    update_telemetry(SDL_GetTicksNS());
                    if (present_avframe(local_frame, true)) {
                        wait_slot_consumed = false;
                    }
                    av_frame_unref(local_frame);
                } else if (got_last) {
                    if (present_avframe(local_frame, false)) {
                        wait_slot_consumed = false;
                    }
                    av_frame_unref(local_frame);
                }
            }
        }
    }

    av_frame_free(&local_frame);
    return 0;
}
#endif

static void release_all_held_keys(void) {
    bool can_send = !atomic_load(&g_renegotiating) && !atomic_load(&g_stop_requested);
    bool any_mod_tracked = false;
    static const int mod_vks[8] = { 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C };
    for (int i = 0; i < 8; i++) {
        if (g_held_vk[mod_vks[i]]) any_mod_tracked = true;
    }
    for (int vk = 0; vk < 256; vk++) {
        if (g_held_vk[vk]) {
            g_held_vk[vk] = false;
            if (can_send) {
                LiSendKeyboardEvent((short)(0x8000 | vk), KEY_ACTION_UP, 0);
            }
        }
    }
    // Always flush modifier keys on Host if SDL had any stale modifier bits set so Host never sticks Shift/Ctrl/Alt/Win.
    SDL_Keymod cur_mod = atomic_load(&g_sdl_ready) ? SDL_GetModState() : SDL_KMOD_NONE;
    if (any_mod_tracked || (cur_mod & (SDL_KMOD_SHIFT | SDL_KMOD_CTRL | SDL_KMOD_ALT | SDL_KMOD_GUI))) {
        if (can_send) {
            for (int i = 0; i < 8; i++) {
                LiSendKeyboardEvent((short)(0x8000 | mod_vks[i]), KEY_ACTION_UP, 0);
            }
        }
    }
    if (atomic_load(&g_sdl_ready)) {
        SDL_SetModState(SDL_KMOD_NONE);
    }
    // Release any held mouse buttons so dragging outside iRemote never leaves stuck click/drag on Host.
    if (g_held_mouse_mask != 0) {
        static const int m_btns[5] = { BUTTON_LEFT, BUTTON_RIGHT, BUTTON_MIDDLE, BUTTON_X1, BUTTON_X2 };
        if (can_send) {
            for (int i = 0; i < 5; i++) {
                if (g_held_mouse_mask & (uint8_t)(1u << i)) {
                    LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, m_btns[i]);
                }
            }
        }
        g_held_mouse_mask = 0;
    }
    g_expect_packet_char = false;
    g_pending_hi_surrogate = 0;
    g_pend_abs = false;
    g_pend_rel = false;
    g_pend_rel_dx = g_pend_rel_dy = 0.0f;
    g_scroll_rem_x = g_scroll_rem_y = 0.0f;
}

static void open_gamepad_by_id(SDL_JoystickID jid) {
    if (!g_opts.allow_gamepad) return;
    if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
    for (int i = 0; i < 4; i++) {
        if (g_gamepads[i] && SDL_GetGamepadID(g_gamepads[i]) == jid) {
            if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
            return; // already opened
        }
    }
    for (int i = 0; i < 4; i++) {
        if (!g_gamepads[i]) {
            g_gamepads[i] = SDL_OpenGamepad(jid);
            break;
        }
    }
    if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
}

static void close_gamepad_by_id(SDL_JoystickID jid, bool notify_host) {
    int removed_slot = -1;
    uint16_t mask = g_opts.force_gamepad_one ? 0x1 : 0;
    if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
    for (int i = 0; i < 4; i++) {
        if (g_gamepads[i] && SDL_GetGamepadID(g_gamepads[i]) == jid) {
            SDL_CloseGamepad(g_gamepads[i]);
            g_gamepads[i] = NULL;
            removed_slot = i;
        }
        if (g_gamepads[i]) mask |= (uint16_t)(1u << i);
    }
    if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
    if (notify_host && removed_slot >= 0) {
        LiSendMultiControllerEvent((uint8_t)removed_slot, mask, 0, 0, 0, 0, 0, 0, 0);
    }
}

static void tick_gamepad_mouse(void) {
    if (!g_opts.allow_gamepad || !g_opts.gamepad_mouse) return;
    if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
    SDL_Gamepad *gp = g_gamepads[0];
    if (!gp) {
        if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
        return;
    }

    int lbtn = g_opts.swap_mouse_buttons ? BUTTON_RIGHT : BUTTON_LEFT;
    int rbtn = g_opts.swap_mouse_buttons ? BUTTON_LEFT : BUTTON_RIGHT;
    uint8_t lbtn_bit = g_opts.swap_mouse_buttons ? (1u << 1) : (1u << 0);
    uint8_t rbtn_bit = g_opts.swap_mouse_buttons ? (1u << 0) : (1u << 1);
    uint64_t now_ns = SDL_GetTicksNS();
    bool start_down = SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_START);
    if (start_down) {
        if (g_gp_start_down_ns == 0) {
            g_gp_start_down_ns = now_ns;
            g_gp_start_toggled = false;
        } else if (!g_gp_start_toggled && (now_ns - g_gp_start_down_ns) >= 750000000ULL) {
            g_gp_mouse_active = !g_gp_mouse_active;
            g_gp_start_toggled = true;
            if (!g_gp_mouse_active) {
                if (g_gp_lbtn_down) {
                    g_held_mouse_mask &= (uint8_t)(~lbtn_bit);
                    LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, lbtn);
                    g_gp_lbtn_down = false;
                }
                if (g_gp_rbtn_down) {
                    g_held_mouse_mask &= (uint8_t)(~rbtn_bit);
                    LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, rbtn);
                    g_gp_rbtn_down = false;
                }
            }
        }
    } else {
        g_gp_start_down_ns = 0;
        g_gp_start_toggled = false;
    }

    if (!g_gp_mouse_active) {
        if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
        return;
    }
    if (now_ns - g_last_gp_tick_ns < 12000000ULL) {
        if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
        return;
    }
    g_last_gp_tick_ns = now_ns;

    int lx = SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_LEFTX);
    int ly = SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_LEFTY);
    int ry = SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_RIGHTY);
    bool a_down = SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_SOUTH);
    bool b_down = SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_EAST);
    if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);

    if (abs(lx) > 4500 || abs(ly) > 4500) {
        short dx = (short)(lx / 1800);
        short dy = (short)(ly / 1800);
        if (dx != 0 || dy != 0) LiSendMouseMoveEvent(dx, dy);
    }
    if (abs(ry) > 7000) {
        float dir = g_opts.reverse_scroll ? 1.0f : -1.0f;
        LiSendHighResScrollEvent((short)(dir * (float)ry / 600.0f));
    }

    if (a_down != g_gp_lbtn_down) {
        g_gp_lbtn_down = a_down;
        if (a_down) g_held_mouse_mask |= lbtn_bit;
        else g_held_mouse_mask &= (uint8_t)(~lbtn_bit);
        LiSendMouseButtonEvent(a_down ? BUTTON_ACTION_PRESS : BUTTON_ACTION_RELEASE, lbtn);
    }
    if (b_down != g_gp_rbtn_down) {
        g_gp_rbtn_down = b_down;
        if (b_down) g_held_mouse_mask |= rbtn_bit;
        else g_held_mouse_mask &= (uint8_t)(~rbtn_bit);
        LiSendMouseButtonEvent(b_down ? BUTTON_ACTION_PRESS : BUTTON_ACTION_RELEASE, rbtn);
    }
}

static void send_gamepad_state(int slot) {
    if (slot == 0 && g_gp_mouse_active) return;
    if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
    SDL_Gamepad *gp = g_gamepads[slot];
    if (!gp) {
        if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
        return;
    }
    int btns = 0;
    bool a = SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_SOUTH);
    bool b = SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_EAST);
    bool x = SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_WEST);
    bool y = SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_NORTH);
    if (g_opts.swap_face_buttons) {
        if (a) btns |= B_FLAG; if (b) btns |= A_FLAG;
        if (x) btns |= Y_FLAG; if (y) btns |= X_FLAG;
    } else {
        if (a) btns |= A_FLAG; if (b) btns |= B_FLAG;
        if (x) btns |= X_FLAG; if (y) btns |= Y_FLAG;
    }
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_DPAD_UP)) btns |= UP_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_DPAD_DOWN)) btns |= DOWN_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_DPAD_LEFT)) btns |= LEFT_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_DPAD_RIGHT)) btns |= RIGHT_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_START)) btns |= PLAY_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_BACK)) btns |= BACK_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_LEFT_STICK)) btns |= LS_CLK_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_RIGHT_STICK)) btns |= RS_CLK_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_LEFT_SHOULDER)) btns |= LB_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER)) btns |= RB_FLAG;
    if (SDL_GetGamepadButton(gp, SDL_GAMEPAD_BUTTON_GUIDE)) btns |= SPECIAL_FLAG;

    unsigned char lt = (unsigned char)(SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_LEFT_TRIGGER) >> 7);
    unsigned char rt = (unsigned char)(SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER) >> 7);
    short lx = SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_LEFTX);
    int raw_ly = (int)SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_LEFTY);
    short ly = (raw_ly <= -32768) ? 32767 : (short)(-raw_ly);
    short rx = SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_RIGHTX);
    int raw_ry = (int)SDL_GetGamepadAxis(gp, SDL_GAMEPAD_AXIS_RIGHTY);
    short ry = (raw_ry <= -32768) ? 32767 : (short)(-raw_ry);

    uint16_t mask = g_opts.force_gamepad_one ? 0x1 : 0;
    for (int i = 0; i < 4; i++) if (g_gamepads[i]) mask |= (uint16_t)(1u << i);
    if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);

    LiSendMultiControllerEvent((uint8_t)slot, mask, btns, lt, rt, lx, ly, rx, ry);
}

// ==================== MAIN SESSION ENTRY ====================

typedef struct ConnectThreadArgs {
    SERVER_INFORMATION *sinfo;
    STREAM_CONFIGURATION *scfg;
    CONNECTION_LISTENER_CALLBACKS *cl;
    DECODER_RENDERER_CALLBACKS *dr;
    AUDIO_RENDERER_CALLBACKS *ar;
    _Atomic bool done;
    volatile int rc;
} ConnectThreadArgs;

static int SDLCALL connect_worker_thread(void *data) {
    ConnectThreadArgs *a = (ConnectThreadArgs *)data;
    a->rc = LiStartConnection(a->sinfo, a->scfg, a->cl, a->dr, a->ar, NULL, 0, NULL, 0);
    atomic_store(&a->done, true);
    if (atomic_load(&g_sdl_ready) && g_ev_hud_refresh != 0) {
        SDL_Event ev;
        SDL_zero(ev);
        ev.type = g_ev_hud_refresh;
        SDL_PushEvent(&ev);
    }
    return 0;
}

typedef struct RenegotiateThreadArgs {
    SERVER_INFORMATION *sinfo;
    STREAM_CONFIGURATION *scfg;
    CONNECTION_LISTENER_CALLBACKS *cl;
    DECODER_RENDERER_CALLBACKS *dr;
    AUDIO_RENDERER_CALLBACKS *ar;
    int new_bitrate_kbps;
    int new_game_mode;
    char new_rtsp[256];
    _Atomic bool done;
    volatile int rc;
} RenegotiateThreadArgs;

static int compute_video_formats(int video_codec, int game_mode, int bitrate_kbps) {
    // Hardware-adaptive Moonlight/Sunshine standard:
    // - Default to 4:2:0 8-bit hardware Zero-Copy for lowest latency and highest sharpness-per-bit.
    // - Advertise HEVC / AV1 only when GPU HW decoder supports them (or user explicitly chose them / SW mode).
    // - Only enable HEVC YUV 4:4:4 when Game Mode is OFF AND GPU has verified HW 4:4:4 D3D11VA decode AND bitrate >= 40 Mbps.
    bool use_sw = (g_opts.video_decoder == 1);
    bool allow_hevc = use_sw || g_hw_cap_hevc;
    bool allow_av1 = use_sw || g_hw_cap_av1;
    bool allow_hdr10 = (g_opts.hdr_enabled != 0) && g_display_hdr10 && g_sc_is_10bit && !use_sw;
    bool allow_hevc_10 = allow_hdr10 && g_hw_cap_hevc_10bit;
    bool allow_av1_10 = allow_hdr10 && g_hw_cap_av1_10bit;
    bool allow_444 = (!game_mode && !use_sw && !allow_hdr10 && g_hw_cap_hevc_444 && bitrate_kbps >= 40000);

    if (video_codec == 1) {
        return VIDEO_FORMAT_H264;
    }
    if (video_codec == 2) {
        int m = VIDEO_FORMAT_H265 | VIDEO_FORMAT_H264;
        if (allow_hevc_10) m |= VIDEO_FORMAT_H265_MAIN10;
        if (allow_444) m |= VIDEO_FORMAT_H265_REXT8_444;
        return m;
    }
    if (video_codec == 3) {
        int m = VIDEO_FORMAT_AV1_MAIN8 | VIDEO_FORMAT_H264;
        if (allow_av1_10) m |= VIDEO_FORMAT_AV1_MAIN10;
        if (allow_hevc) m |= VIDEO_FORMAT_H265;
        if (allow_hevc_10) m |= VIDEO_FORMAT_H265_MAIN10;
        if (allow_444) m |= VIDEO_FORMAT_H265_REXT8_444;
        return m;
    }
    // Auto: prefer verified HW codecs (HEVC / AV1 / H.264 4:2:0), plus HDR10 10-bit or HW 4:4:4 when qualified
    int mask = VIDEO_FORMAT_H264;
    if (allow_hevc) mask |= VIDEO_FORMAT_H265;
    if (allow_hevc_10) mask |= VIDEO_FORMAT_H265_MAIN10;
    if (allow_av1) mask |= VIDEO_FORMAT_AV1_MAIN8;
    if (allow_av1_10) mask |= VIDEO_FORMAT_AV1_MAIN10;
    if (allow_444) mask |= VIDEO_FORMAT_H265_REXT8_444;
    return mask;
}

static int SDLCALL renegotiate_worker_thread(void *data) {
    RenegotiateThreadArgs *a = (RenegotiateThreadArgs *)data;
    atomic_store(&g_suppress_conn_term, true);
#ifdef _WIN32
    // Synchronize & pause D3D11 render thread BEFORE LiStopConnection() frees D3D11VA surfaces & ENet peers.
    pause_render_thread_for_renegotiate();
#endif
    LiStopConnection();
    if (atomic_load(&g_stop_requested)) {
        a->rc = 0;
        atomic_store(&g_suppress_conn_term, false);
#ifdef _WIN32
        resume_render_thread_after_renegotiate();
#endif
        atomic_store(&a->done, true);
        return 0;
    }
    unsigned char new_key[16], new_iv[16];
    int rrc = g_opts.renegotiate_cb
        ? g_opts.renegotiate_cb(a->new_bitrate_kbps, a->new_game_mode, a->new_rtsp, (int)sizeof(a->new_rtsp), new_key, new_iv)
        : -1;
    if (rrc == 0 && !atomic_load(&g_stop_requested)) {
        int next_fmts = compute_video_formats(g_opts.video_codec, a->new_game_mode, a->new_bitrate_kbps);
        a->sinfo->rtspSessionUrl = a->new_rtsp;
        a->scfg->bitrate = a->new_bitrate_kbps;
        a->scfg->supportedVideoFormats = next_fmts;
        a->scfg->colorSpace = (next_fmts & VIDEO_FORMAT_MASK_10BIT) ? COLORSPACE_REC_2020 : COLORSPACE_REC_709;
        g_active_negotiated_fmts = next_fmts;
        memcpy(a->scfg->remoteInputAesKey, new_key, 16);
        memcpy(a->scfg->remoteInputAesIv, new_iv, 16);
        atomic_store(&g_conn_terminated, false);
        atomic_store(&g_suppress_conn_term, false);
        a->rc = LiStartConnection(a->sinfo, a->scfg, a->cl, a->dr, a->ar, NULL, 0, NULL, 0);
    } else {
        atomic_store(&g_suppress_conn_term, false);
        a->rc = (rrc != 0) ? rrc : -1;
    }
#ifdef _WIN32
    resume_render_thread_after_renegotiate();
#endif
    atomic_store(&a->done, true);
    if (atomic_load(&g_sdl_ready) && g_ev_hud_refresh != 0) {
        SDL_Event ev;
        SDL_zero(ev);
        ev.type = g_ev_hud_refresh;
        SDL_PushEvent(&ev);
    }
    return 0;
}

#ifdef _WIN32
static bool rect_contains_pt(const RECT *r, int px, int py) {
    return (r->right > r->left && r->bottom > r->top &&
            px >= r->left && px <= r->right && py >= r->top && py <= r->bottom);
}

static void win_to_bb_px(float wx, float wy, int *out_x, int *out_y) {
    int bbw, bbh;
    AcquireSRWLockShared(&g_geom_lock);
    bbw = g_bb_w;
    bbh = g_bb_h;
    ReleaseSRWLockShared(&g_geom_lock);
    int eff_w = g_win_w, eff_h = g_win_h;
    if (g_win32_hwnd && g_parent_hwnd) {
        RECT crc;
        if (GetClientRect(g_win32_hwnd, &crc) && (crc.right - crc.left) > 0 && (crc.bottom - crc.top) > 0) {
            eff_w = crc.right - crc.left;
            eff_h = crc.bottom - crc.top;
        }
    }
    float sx = (eff_w > 0) ? ((float)bbw / (float)eff_w) : 1.0f;
    float sy = (eff_h > 0) ? ((float)bbh / (float)eff_h) : 1.0f;
    *out_x = (int)(wx * sx + 0.5f);
    *out_y = (int)(wy * sy + 0.5f);
}

static int tb_hit_test_px(int px, int py, bool *out_in_overall) {
    TbHitboxes hb;
    AcquireSRWLockShared(&g_tb_lock);
    hb = g_tb_hit;
    ReleaseSRWLockShared(&g_tb_lock);

    bool in_ov = rect_contains_pt(&hb.overall, px, py);
    if (out_in_overall) *out_in_overall = in_ov;
    if (!atomic_load(&g_tb_expanded)) {
        if (rect_contains_pt(&hb.handle, px, py)) {
            if (out_in_overall) *out_in_overall = true;
            return 1;
        }
        return 0;
    }
    if (rect_contains_pt(&hb.collapse, px, py)) {
        if (out_in_overall) *out_in_overall = true;
        return 2;
    }
    if (rect_contains_pt(&hb.btn_gm, px, py)) return 3;
    if (rect_contains_pt(&hb.btn_br, px, py)) return 4;
    for (int i = 0; i < 3; i++) {
        if (rect_contains_pt(&hb.btn_dm[i], px, py)) return 5 + i;
    }
    if (rect_contains_pt(&hb.btn_vsync, px, py)) return 8;
    if (rect_contains_pt(&hb.btn_audio, px, py)) return 18;
    if (rect_contains_pt(&hb.btn_gather, px, py)) return 19;
    if (rect_contains_pt(&hb.btn_hud, px, py)) return 9;
    if (rect_contains_pt(&hb.btn_exit, px, py)) return 10;
    if (atomic_load(&g_tb_bitrate_open)) {
        if (rect_contains_pt(&hb.br_apply, px, py)) return 11;
        for (int i = 0; i < 5; i++) {
            if (rect_contains_pt(&hb.br_preset[i], px, py)) return 12 + i;
        }
        if (rect_contains_pt(&hb.br_slider, px, py)) return 17;
    }
    return 0;
}

static void tb_set_expanded(bool expanded) {
    bool prev = atomic_exchange(&g_tb_expanded, expanded);
    if (!expanded) {
        atomic_store(&g_tb_bitrate_open, false);
        g_tb_dragging_slider = false;
        g_tb_mouse_over = false;
        atomic_store(&g_tb_hover_id, 0);
        if (g_tb_paused_rel_mouse) {
            g_tb_paused_rel_mouse = false;
            g_relative_mouse = true;
        }
        ir_update_relative_capture();
    } else {
        g_tb_last_interact_ns = SDL_GetTicksNS();
        if (g_relative_mouse) {
            g_tb_paused_rel_mouse = true;
            g_relative_mouse = false;
        }
        ir_update_relative_capture();
    }
    if (prev != expanded) {
        atomic_store(&g_tb_dirty, true);
        atomic_store(&g_hud_dirty, true); // HUD hides when toolbar expands, shows when collapsed!
        sync_cursor_visibility();
        wake_render_thread(false, true);
    }
}

static void tb_update_slider_from_px(int px) {
    RECT sr;
    AcquireSRWLockShared(&g_tb_lock);
    sr = g_tb_hit.br_slider;
    ReleaseSRWLockShared(&g_tb_lock);
    int tx0 = sr.left + 8;
    int tx1 = sr.right - 8;
    if (tx1 <= tx0) return;
    float frac = clampf_hud((float)(px - tx0) / (float)(tx1 - tx0), 0.0f, 1.0f);
    int raw = (int)(5.0f + frac * 145.0f + 0.5f);
    int snapped = ((raw + 2) / 5) * 5;
    if (snapped < 5) snapped = 5;
    if (snapped > 150) snapped = 150;
    if (atomic_exchange(&g_tb_bitrate_draft, snapped) != snapped) {
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    }
    g_tb_last_interact_ns = SDL_GetTicksNS();
}

static bool tb_handle_mouse_move(float wx, float wy) {
    if (g_relative_mouse && g_rel_captured) return false;
    int px = 0, py = 0;
    win_to_bb_px(wx, wy, &px, &py);
    if (g_tb_dragging_slider) {
        tb_update_slider_from_px(px);
        return true;
    }
    bool in_ov = false;
    int hid = tb_hit_test_px(px, py, &in_ov);
    bool was_over = g_tb_mouse_over;
    g_tb_mouse_over = in_ov;
    if (in_ov && atomic_load(&g_tb_expanded)) {
        g_tb_last_interact_ns = SDL_GetTicksNS();
    }
    if (atomic_exchange(&g_tb_hover_id, hid) != hid) {
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    }
    if (was_over != g_tb_mouse_over) {
        sync_cursor_visibility();
    }
    return in_ov;
}

static void toggle_session_game_mode(void) {
    if (atomic_load(&g_renegotiating) || atomic_load(&g_stop_requested)) return;
    release_all_held_keys();
    int next_gm = atomic_load(&g_tb_session_gm) ? 0 : 1;
    atomic_store(&g_tb_session_gm, next_gm);
    g_opts.game_mode = next_gm;
    g_opts.vsync = atomic_load(&g_tb_session_vsync);
    g_opts.absolute_mouse = next_gm ? 0 : 1;
    if (atomic_load(&g_tb_expanded)) {
        // Keep relative mouse paused while toolbar is open; closing toolbar will arm it
        g_tb_paused_rel_mouse = (next_gm != 0);
        g_relative_mouse = false;
    } else {
        g_tb_paused_rel_mouse = false;
        g_relative_mouse = (next_gm != 0);
    }
    if (next_gm != 0) {
        g_host_cursor_shape = -1;
        g_opts.allow_gamepad = 1;
        if (!SDL_WasInit(SDL_INIT_GAMEPAD) && SDL_InitSubSystem(SDL_INIT_GAMEPAD)) {
            int gp_count = 0;
            SDL_JoystickID *gp_ids = SDL_GetGamepads(&gp_count);
            if (gp_ids) {
                for (int i = 0; i < gp_count; i++) {
                    open_gamepad_by_id(gp_ids[i]);
                }
                SDL_free(gp_ids);
            }
        }
    }
    emit_event("cursor_mode", next_gm ? 0 : 1, next_gm ? "video" : "local");
    ir_update_relative_capture();
    sync_cursor_visibility();
    SetPriorityClass(GetCurrentProcess(), next_gm ? HIGH_PRIORITY_CLASS : ABOVE_NORMAL_PRIORITY_CLASS);
    int cur_br_kbps = atomic_load(&g_tb_bitrate_mbps) * 1000;
    int next_fmts = compute_video_formats(g_opts.video_codec, next_gm, cur_br_kbps);
    // Instant 0ms Game Mode toggle whenever the negotiated video format stays identical (standard 4:2:0 HW path);
    // only renegotiate RTSP when actually switching between 4:2:0 and verified HW 4:4:4.
    if (next_fmts != g_active_negotiated_fmts) {
        g_reconfig_bitrate_kbps = cur_br_kbps;
        g_reconfig_game_mode = next_gm;
        g_reconfig_requested = true;
    }
    show_session_toast(next_gm ? L"Game Mode: B\u1EACT" : L"Game Mode: T\u1EAET");
    atomic_store(&g_hud_dirty, true);
    atomic_store(&g_tb_dirty, true);
    wake_render_thread(false, true);
}

static bool tb_handle_mouse_down(float wx, float wy, uint8_t button) {
    if (g_relative_mouse && g_rel_captured) return false;
    int px = 0, py = 0;
    win_to_bb_px(wx, wy, &px, &py);
    bool in_ov = false;
    int hid = tb_hit_test_px(px, py, &in_ov);
    if (!in_ov) {
        // Clicking remote desktop outside toolbar collapses it cleanly while forwarding the click
        if (atomic_load(&g_tb_expanded)) {
            tb_set_expanded(false);
        }
        return false;
    }
    if (button != SDL_BUTTON_LEFT) {
        return true; // swallow right/middle click on toolbar
    }
    g_swallow_tb_up = true;
    g_tb_last_interact_ns = SDL_GetTicksNS();

    if (hid == 1) {
        tb_set_expanded(true);
    } else if (hid == 2) {
        tb_set_expanded(false);
    } else if (hid == 3) {
        // Session-only Game Mode toggle
        toggle_session_game_mode();
    } else if (hid == 4) {
        bool next_br = !atomic_load(&g_tb_bitrate_open);
        atomic_store(&g_tb_bitrate_open, next_br);
        if (next_br) {
            atomic_store(&g_tb_bitrate_draft, atomic_load(&g_tb_bitrate_mbps));
        }
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    } else if (hid >= 5 && hid <= 7) {
        static const int dm_order[3] = { 0, 2, 1 };
        static const char *dm_strs[3] = { "fullscreen", "borderless", "windowed" };
        static const wchar_t *dm_toasts[3] = { L"To\u00E0n m\u00E0n h\u00ECnh", L"Kh\u00F4ng vi\u1EC1n", L"C\u1EEDa s\u1ED5" };
        int idx = hid - 5;
        int dm_val = dm_order[idx];
        atomic_store(&g_tb_session_dm, dm_val);
        g_opts.display_mode = dm_val;
        if (g_parent_hwnd) {
            emit_event("set_display_mode", dm_val, dm_strs[idx]);
        } else {
            g_is_fullscreen = (dm_val == 0 || dm_val == 2);
            atomic_store(&g_exclusive_fs, false);
            SDL_SetWindowFullscreenMode(g_window, NULL);
            SDL_SetWindowFullscreen(g_window, g_is_fullscreen);
            update_sys_key_grab();
        }
        show_session_toast(dm_toasts[idx]);
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    } else if (hid == 8) {
        int next_vs = atomic_load(&g_tb_session_vsync) ? 0 : 1;
        atomic_store(&g_tb_session_vsync, next_vs);
        g_opts.vsync = next_vs;
        show_session_toast(next_vs ? L"V-Sync: B\u1EACT" : L"V-Sync: T\u1EAET");
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    } else if (hid == 18) {
        // Session-only Audio mute/unmute toggle (100% isolated from Settings)
        bool next_aud = !atomic_load(&g_audio_enabled);
        atomic_store(&g_audio_enabled, next_aud);
        show_session_toast(next_aud ? L"\u00C2m thanh: B\u1EACT" : L"\u00C2m thanh: T\u1EAET");
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    } else if (hid == 19) {
        emit_event("gather_windows", 0, "request");
        show_session_toast(L"\u0110\u00E3 gom c\u1EEDa s\u1ED5");
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    } else if (hid == 9) {
        bool next_hud = !atomic_load(&g_show_hud);
        atomic_store(&g_show_hud, next_hud);
        atomic_store(&g_hud_dirty, true);
        show_session_toast(next_hud ? L"HUD: B\u1EACT" : L"HUD: T\u1EAET");
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    } else if (hid == 10) {
        ir_stream_request_stop();
    } else if (hid == 11) {
        // Apply session Bitrate via fast /resume
        if (!atomic_load(&g_renegotiating)) {
            int br_mbps = atomic_load(&g_tb_bitrate_draft);
            if (br_mbps < 5) br_mbps = 5;
            if (br_mbps > 150) br_mbps = 150;
            atomic_store(&g_tb_bitrate_mbps, br_mbps);
            atomic_store(&g_tb_bitrate_open, false);
            g_opts.bitrate_kbps = br_mbps * 1000;
            g_reconfig_bitrate_kbps = br_mbps * 1000;
            g_reconfig_game_mode = atomic_load(&g_tb_session_gm);
            g_reconfig_requested = true;
            wchar_t tmsg[64];
            swprintf(tmsg, 64, L"Bitrate: %d Mbps", br_mbps);
            show_session_toast(tmsg);
            atomic_store(&g_tb_dirty, true);
            wake_render_thread(false, true);
        }
    } else if (hid >= 12 && hid <= 16) {
        static const int presets[5] = { 10, 20, 40, 80, 120 };
        atomic_store(&g_tb_bitrate_draft, presets[hid - 12]);
        atomic_store(&g_tb_dirty, true);
        wake_render_thread(false, true);
    } else if (hid == 17) {
        g_tb_dragging_slider = true;
        tb_update_slider_from_px(px);
    }
    return true;
}

static bool tb_handle_mouse_up(void) {
    bool consumed = g_swallow_tb_up || g_tb_dragging_slider;
    g_swallow_tb_up = false;
    if (g_tb_dragging_slider) {
        g_tb_dragging_slider = false;
        sync_cursor_visibility();
    }
    return consumed;
}

static void tb_tick_timers(uint64_t now_ns) {
    bool is_fg = ir_is_viewport_foreground();
    bool has_win_focus = (g_win32_hwnd && GetFocus() == g_win32_hwnd);
    // Focus watchdog: releases stuck keys on focus loss and self-heals stale false focus when Win32 focus is on viewport.
    if (g_window_focused && !is_fg) {
        g_window_focused = false;
        release_all_held_keys();
        ir_update_relative_capture();
    } else if (!g_window_focused && is_fg && has_win_focus) {
        g_window_focused = true;
        ir_sync_sdl_mods_from_os();
        ir_update_relative_capture();
    } else if (g_rel_captured && !is_fg) {
        ir_update_relative_capture();
    }
    if (atomic_load(&g_tb_expanded) && !g_tb_mouse_over && !g_tb_dragging_slider) {
        if (g_tb_last_interact_ns > 0 && (now_ns - g_tb_last_interact_ns) >= 4500000000ULL) {
            tb_set_expanded(false);
        }
    }
    bool expired_toast = false;
    AcquireSRWLockExclusive(&g_tb_lock);
    if (g_toast_text[0] != L'\0' && now_ns >= g_toast_until_ns) {
        g_toast_text[0] = L'\0';
        expired_toast = true;
    }
    ReleaseSRWLockExclusive(&g_tb_lock);
    if (expired_toast) {
        wake_render_thread(false, true);
    }
}
#endif

static void flush_pending_mouse_now(uint64_t now_ns) {
    if (atomic_load(&g_stop_requested) || atomic_load(&g_renegotiating)) {
        g_pend_rel = false;
        g_pend_abs = false;
        g_pend_rel_dx = g_pend_rel_dy = 0.0f;
        return;
    }
    if (g_pend_rel) {
        g_rel_rem_x += g_pend_rel_dx;
        g_rel_rem_y += g_pend_rel_dy;
        int ix = (int)truncf(g_rel_rem_x);
        int iy = (int)truncf(g_rel_rem_y);
        if (ix != 0 || iy != 0) {
            g_rel_rem_x -= (float)ix;
            g_rel_rem_y -= (float)iy;
            if (ix > 32767) ix = 32767; else if (ix < -32767) ix = -32767;
            if (iy > 32767) iy = 32767; else if (iy < -32767) iy = -32767;
            LiSendMouseMoveEvent((short)ix, (short)iy);
        }
        g_pend_rel_dx = g_pend_rel_dy = 0.0f;
        g_pend_rel = false;
        g_last_mouse_flush_ns = now_ns;
    }
    if (g_pend_abs) {
        send_abs_mouse_pos(g_pend_abs_x, g_pend_abs_y);
        g_pend_abs = false;
        g_last_mouse_flush_ns = now_ns;
    }
}

int ir_run_stream_session(const IrStreamOptions *opts) {
    // Respect any QUIT sent by parent before SDL session startup (do NOT overwrite g_stop_requested!).
    if (atomic_load(&g_stop_requested)) {
        return 0;
    }
#ifdef _WIN32
    // Enforce Per-Monitor DPI Awareness V2 BEFORE SDL_Init so embedded & standalone D3D11 backbuffers
    // always render at native 1:1 physical pixels on 125%/150%/200% Windows scaling (zero DWM blur).
    {
        HMODULE u32 = GetModuleHandleW(L"user32.dll");
        if (u32) {
            typedef BOOL (WINAPI *SetDpiCtxFn)(HANDLE);
            SetDpiCtxFn fn = (SetDpiCtxFn)(void *)GetProcAddress(u32, "SetProcessDpiAwarenessContext");
            if (fn) {
                fn((HANDLE)(intptr_t)-4); // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            }
        }
    }
#endif
    g_opts = *opts;
    atomic_store(&g_conn_terminated, false);
    g_term_error = 0;
    atomic_store(&g_show_hud, g_opts.show_connection_info != 0);
    atomic_store(&g_conn_poor, false);
    XFER_LOCK();
    g_xfer_banner[0] = '\0';
    g_xfer_is_err = false;
    g_xfer_cancellable = false;
    g_xfer_cancel_rect.left = g_xfer_cancel_rect.top = g_xfer_cancel_rect.right = g_xfer_cancel_rect.bottom = 0;
    XFER_UNLOCK();
    g_swallow_cancel_up = false;
    g_stat_window_start_ns = 0;
    g_last_log_stats_ns = 0;
    g_stat_bytes_acc = 0;
    g_stat_rx_frames_acc = 0;
    g_stat_ren_frames_acc = 0;
    g_stat_dec_us_acc = 0;
    g_stat_dec_cnt_acc = 0;
    g_hud_fps = 0.0f;
    g_hud_mbps = 0.0f;
    g_hud_dec_ms = 0.0f;
    g_hud_rtt_ms = 0;
    atomic_store(&g_host_cpu_pct, -1);
    atomic_store(&g_host_ram_pct, -1);
    atomic_store(&g_hud_dirty, true);
    atomic_store(&g_renegotiating, false);
    atomic_store(&g_suppress_conn_term, false);
    atomic_store(&g_tb_expanded, false);
    atomic_store(&g_tb_bitrate_open, false);
    atomic_store(&g_tb_dirty, true);
    atomic_store(&g_tb_session_dm, g_opts.display_mode);
    atomic_store(&g_tb_session_gm, g_opts.game_mode ? 1 : 0);
    atomic_store(&g_tb_session_vsync, g_opts.vsync ? 1 : 0);
    atomic_store(&g_audio_enabled, g_opts.enable_audio != 0);
    {
        int init_mbps = (g_opts.bitrate_kbps > 0) ? (g_opts.bitrate_kbps / 1000) : 20;
        if (init_mbps < 5) init_mbps = 5;
        if (init_mbps > 150) init_mbps = 150;
        atomic_store(&g_tb_bitrate_mbps, init_mbps);
        atomic_store(&g_tb_bitrate_draft, init_mbps);
    }
    atomic_store(&g_tb_hover_id, 0);
    g_tb_dragging_slider = false;
    g_tb_mouse_over = false;
    g_tb_paused_rel_mouse = false;
    g_swallow_tb_up = false;
    g_tb_last_interact_ns = 0;
    g_reconfig_requested = false;
    atomic_store(&g_hk_toggle_gm_req, false);
    atomic_store(&g_hk_alt_g_held, false);
    g_expect_packet_char = false;
    g_pending_hi_surrogate = 0;
    g_pend_abs = false;
    g_pend_rel = false;
    g_pend_rel_dx = g_pend_rel_dy = 0.0f;
    g_last_mouse_flush_ns = 0;
    g_scroll_rem_x = g_scroll_rem_y = 0.0f;
    g_held_mouse_mask = 0;
#ifdef _WIN32
    init_sys_cursors();
    g_host_cursor_shape = -1;
    g_attached_parent_tid = 0;
    g_vp_colorspace = 0;
    g_color_last_path = -1;
    g_color_last_avfmt = -1;
    g_color_last_dxgi = -1;
    g_color_last_cs = -1;
    g_color_last_rng = -1;
    atomic_store(&g_tab_active, true);
    atomic_store(&g_first_frame_ready, false);
    g_raw_mouse_registered = false;
    g_rel_captured = false;
    g_rel_clip_active = false;
    AcquireSRWLockExclusive(&g_tb_lock);
    g_toast_text[0] = L'\0';
    g_toast_until_ns = 0;
    ZeroMemory(&g_tb_hit, sizeof(g_tb_hit));
    ReleaseSRWLockExclusive(&g_tb_lock);
#endif
    g_stream_w = 0;
    g_stream_h = 0;
    g_window_focused = true;
    g_mouse_inside = true;
    g_cursor_hidden = false;
    g_gp_mouse_active = false;
    g_gp_start_down_ns = 0;
    g_gp_start_toggled = false;
    g_gp_lbtn_down = false;
    g_gp_rbtn_down = false;
    g_touch_fingers = 0;
    g_touch_moved_px = 0.0f;
    g_touch_two_finger = false;
    g_rel_rem_x = 0.0f;
    g_rel_rem_y = 0.0f;
    memset(g_held_vk, 0, sizeof(g_held_vk));
#ifdef _WIN32
    for (int i = 0; i < 256; i++) {
        atomic_store(&g_hook_swallowed_vk[i], false);
        atomic_store(&g_hook_swallowed_local_vk[i], false);
    }
    atomic_store(&g_os_switching_out, false);
#endif
    g_swallow_hk_m_up = false;
    g_swallow_hk_f_up = false;
    g_swallow_hk_s_up = false;
    g_swallow_hk_g_up = false;
    atomic_store(&g_exclusive_fs, false);

    uint32_t init_flags = SDL_INIT_VIDEO | SDL_INIT_AUDIO;
    if (g_opts.allow_gamepad) init_flags |= SDL_INIT_GAMEPAD;
    // Prevent SDL3 from injecting synthetic mouse events alongside SDL_EVENT_FINGER_* touch events.
    SDL_SetHint(SDL_HINT_TOUCH_MOUSE_EVENTS, "0");
    if (g_opts.background_gamepad) {
        SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, "1");
    }

    if (!SDL_Init(init_flags)) {
        emit_event("error", -1, SDL_GetError());
        return -1;
    }

    g_gamepad_mutex = SDL_CreateMutex();
    g_ev_frame_ready = SDL_RegisterEvents(6);
    g_ev_conn_ended = g_ev_frame_ready + 1;
    g_ev_hud_refresh = g_ev_frame_ready + 2;
    g_ev_ctrl_cmd = g_ev_frame_ready + 3;
    g_ev_utf8_text = g_ev_frame_ready + 4;
    g_ev_hook_kb = g_ev_frame_ready + 5;
    atomic_store(&g_sdl_ready, true);

#ifdef _WIN32
    // Always enforce 1 ms Windows multimedia timer & elevated scheduling in BOTH Desktop and Game Mode
    // so ENet / moonlight-common-c mouse batching never sleeps 15.6 ms (fixes fast-mouse freeze/drift).
    SetPriorityClass(GetCurrentProcess(), g_opts.game_mode ? HIGH_PRIORITY_CLASS : ABOVE_NORMAL_PRIORITY_CLASS);
    if (timeBeginPeriod(1) == TIMERR_NOERROR) {
        g_game_timer_active = true;
    }
#endif

    if (g_opts.keep_awake) {
        SDL_DisableScreenSaver();
#ifdef _WIN32
        SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
#endif
    }

    char title[256];
    snprintf(title, sizeof(title), "iRemote — %s",
             (g_opts.host_name && g_opts.host_name[0]) ? g_opts.host_name : g_opts.host_address);

    bool embedded = (g_opts.parent_hwnd != 0);
    int init_w = (embedded && g_opts.view_w > 16) ? g_opts.view_w : 1280;
    int init_h = (embedded && g_opts.view_h > 16) ? g_opts.view_h : 720;

    // Keep window hidden until the first decoded video frame renders so handshake latency NEVER
    // shows a frozen black window. For embedded WS_CHILD, omit SDL_WINDOW_RESIZABLE & disable
    // SDL_BORDERLESS_RESIZABLE_STYLE so SDL3 never adds a non-client sizing frame or border inset.
    if (embedded) {
        SDL_SetHint("SDL_BORDERLESS_RESIZABLE_STYLE", "0");
    }
    SDL_WindowFlags wflags = embedded
        ? (SDL_WINDOW_BORDERLESS | SDL_WINDOW_HIGH_PIXEL_DENSITY | SDL_WINDOW_HIDDEN)
        : (SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY | SDL_WINDOW_HIDDEN);
    g_is_fullscreen = (g_opts.display_mode == 0 || g_opts.display_mode == 2);

    g_window = SDL_CreateWindow(title, init_w, init_h, wflags);
    if (!g_window) {
        emit_event("error", -2, SDL_GetError());
        atomic_store(&g_sdl_ready, false);
        if (g_gamepad_mutex) { SDL_DestroyMutex(g_gamepad_mutex); g_gamepad_mutex = NULL; }
        SDL_Quit();
        return -2;
    }

    SDL_GetWindowSize(g_window, &g_win_w, &g_win_h);

#ifdef _WIN32
    g_win32_hwnd = (HWND)SDL_GetPointerProperty(SDL_GetWindowProperties(g_window), SDL_PROP_WINDOW_WIN32_HWND_POINTER, NULL);
    g_parent_hwnd = embedded ? (HWND)(uintptr_t)g_opts.parent_hwnd : NULL;
    atomic_store(&g_child_visible, !embedded);
    if (g_win32_hwnd && g_parent_hwnd && IsWindow(g_parent_hwnd)) {
        LONG_PTR style = GetWindowLongPtrW(g_win32_hwnd, GWL_STYLE);
        style &= ~(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_BORDER | WS_DLGFRAME);
        style |= WS_CHILD | WS_CLIPSIBLINGS;
        SetWindowLongPtrW(g_win32_hwnd, GWL_STYLE, style);
        LONG_PTR ex = GetWindowLongPtrW(g_win32_hwnd, GWL_EXSTYLE);
        ex &= ~(WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_DLGMODALFRAME | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE);
        SetWindowLongPtrW(g_win32_hwnd, GWL_EXSTYLE, ex);
        SetParent(g_win32_hwnd, g_parent_hwnd);
        // Attach parent/child input queues ONCE for the entire session lifetime (detached once in teardown)
        // so cross-process SetFocus/GetFocus never breaks after clicking outside iRemote.
        DWORD core_tid = GetCurrentThreadId();
        DWORD parent_tid = GetWindowThreadProcessId(g_parent_hwnd, NULL);
        if (parent_tid != 0 && parent_tid != core_tid) {
            if (AttachThreadInput(core_tid, parent_tid, TRUE)) {
                g_attached_parent_tid = parent_tid;
            }
        }
        SetWindowPos(g_win32_hwnd, HWND_TOP, g_opts.view_x, g_opts.view_y, init_w, init_h,
                     SWP_NOACTIVATE | SWP_FRAMECHANGED);
        RECT crc;
        if (GetClientRect(g_win32_hwnd, &crc) && (crc.right - crc.left) > 0 && (crc.bottom - crc.top) > 0) {
            g_win_w = crc.right - crc.left;
            g_win_h = crc.bottom - crc.top;
        } else {
            g_win_w = init_w;
            g_win_h = init_h;
        }
    } else {
        g_parent_hwnd = NULL;
    }

    if (!g_win32_hwnd || !init_d3d11(g_win32_hwnd)) {
        emit_event("error", -3, "Không thể khởi tạo bộ vẽ Direct3D 11.");
        if (g_attached_parent_tid != 0) {
            AttachThreadInput(GetCurrentThreadId(), g_attached_parent_tid, FALSE);
            g_attached_parent_tid = 0;
        }
        if (g_game_timer_active) {
            timeEndPeriod(1);
            g_game_timer_active = false;
        }
        SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
        if (g_opts.keep_awake) {
            SetThreadExecutionState(ES_CONTINUOUS);
            SDL_EnableScreenSaver();
        }
        cleanup_d3d11();
        SDL_DestroyWindow(g_window);
        g_window = NULL;
        atomic_store(&g_sdl_ready, false);
        if (g_gamepad_mutex) { SDL_DestroyMutex(g_gamepad_mutex); g_gamepad_mutex = NULL; }
        SDL_Quit();
        return -3;
    }
    g_orig_wndproc = (WNDPROC)SetWindowLongPtrW(g_win32_hwnd, GWLP_WNDPROC, (LONG_PTR)ir_child_wndproc);
    if (!g_parent_hwnd) {
        HICON hIcon = LoadIconW(GetModuleHandleW(NULL), MAKEINTRESOURCEW(1));
        if (hIcon) {
            SendMessageW(g_win32_hwnd, WM_SETICON, ICON_BIG, (LPARAM)hIcon);
            SendMessageW(g_win32_hwnd, WM_SETICON, ICON_SMALL, (LPARAM)hIcon);
        }
    }
    g_kb_hook = SetWindowsHookExW(WH_KEYBOARD_LL, ir_low_level_kb_proc, GetModuleHandleW(NULL), 0);

    // Pre-allocate shared frame handoff objects & start dedicated D3D11 presentation thread
    g_frame_mutex = SDL_CreateMutex();
    g_pending_frame = av_frame_alloc();
    g_last_frame = av_frame_alloc();
    atomic_store(&g_render_stop, false);
    atomic_store(&g_render_pause_req, false);
    atomic_store(&g_render_paused, false);
    atomic_store(&g_render_need_resize, false);
    atomic_store(&g_render_need_redraw, false);
    g_render_wake_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (g_render_wake_ev) {
        g_render_thread = CreateThread(NULL, 0, ir_render_thread_proc, NULL, 0, NULL);
    }
#endif

    // Configure official moonlight-common-c stream (including local tunnel port offset when > 0)
    LiSetLocalPortOffset((uint16_t)(g_opts.port_offset > 0 ? g_opts.port_offset : 0));

    SERVER_INFORMATION sinfo;
    LiInitializeServerInformation(&sinfo);
    sinfo.address = g_opts.host_address;
    sinfo.serverInfoAppVersion = g_opts.server_app_version;
    sinfo.serverInfoGfeVersion = g_opts.server_gfe_version;
    sinfo.rtspSessionUrl = g_opts.rtsp_session_url;
    sinfo.serverCodecModeSupport = g_opts.server_codec_mode_support;

    STREAM_CONFIGURATION scfg;
    LiInitializeStreamConfiguration(&scfg);
    scfg.width = g_opts.width;
    scfg.height = g_opts.height;
    scfg.fps = g_opts.fps;
    scfg.bitrate = g_opts.bitrate_kbps;
    scfg.packetSize = (g_opts.streaming_remotely == 0) ? 1392 : 1024;
    scfg.streamingRemotely = g_opts.streaming_remotely;
    scfg.clientRefreshRateX100 = g_opts.fps * 100;
    scfg.colorSpace = COLORSPACE_REC_709;
    scfg.colorRange = COLOR_RANGE_FULL;
    scfg.encryptionFlags = ENCFLG_AUDIO;
    memcpy(scfg.remoteInputAesKey, g_opts.ri_key, 16);
    memcpy(scfg.remoteInputAesIv, g_opts.ri_iv, 16);

    if (g_opts.audio_config == 1) scfg.audioConfiguration = AUDIO_CONFIGURATION_51_SURROUND;
    else if (g_opts.audio_config == 2) scfg.audioConfiguration = AUDIO_CONFIGURATION_71_SURROUND;
    else scfg.audioConfiguration = AUDIO_CONFIGURATION_STEREO;

    g_active_negotiated_fmts = compute_video_formats(g_opts.video_codec, g_opts.game_mode, g_opts.bitrate_kbps);
    scfg.supportedVideoFormats = g_active_negotiated_fmts;
    scfg.colorSpace = (g_active_negotiated_fmts & VIDEO_FORMAT_MASK_10BIT) ? COLORSPACE_REC_2020 : COLORSPACE_REC_709;

    CONNECTION_LISTENER_CALLBACKS cl;
    LiInitializeConnectionCallbacks(&cl);
    cl.stageStarting = cl_stage_starting;
    cl.stageComplete = cl_stage_complete;
    cl.stageFailed = cl_stage_failed;
    cl.connectionStarted = cl_conn_started;
    cl.connectionTerminated = cl_conn_terminated;
    cl.logMessage = cl_log_message;
    cl.rumble = cl_rumble;
    cl.connectionStatusUpdate = cl_conn_status;
    cl.setHdrMode = cl_set_hdr;

    DECODER_RENDERER_CALLBACKS dr;
    LiInitializeVideoCallbacks(&dr);
    dr.setup = video_setup;
    dr.cleanup = video_cleanup;
    dr.submitDecodeUnit = video_submit_du;
    dr.capabilities = CAPABILITY_DIRECT_SUBMIT;

    AUDIO_RENDERER_CALLBACKS ar;
    LiInitializeAudioCallbacks(&ar);
    ar.init = audio_init;
    ar.cleanup = audio_cleanup;
    ar.decodeAndPlaySample = audio_decode_play;
    ar.capabilities = CAPABILITY_DIRECT_SUBMIT | CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION;

    ConnectThreadArgs cargs = { &sinfo, &scfg, &cl, &dr, &ar, false, -1 };
    SDL_Thread *conn_thread = SDL_CreateThread(connect_worker_thread, "ir_connect", &cargs);
    if (!conn_thread) {
        cargs.rc = LiStartConnection(&sinfo, &scfg, &cl, &dr, &ar, NULL, 0, NULL, 0);
        atomic_store(&cargs.done, true);
    } else {
        while (!atomic_load(&cargs.done)) {
            SDL_Event ev;
            if (SDL_WaitEventTimeout(&ev, 16)) {
                do {
                    if (ev.type == SDL_EVENT_QUIT || ev.type == SDL_EVENT_WINDOW_CLOSE_REQUESTED) {
                        atomic_store(&g_stop_requested, true);
                        LiInterruptConnection();
                    } else if (ev.type == g_ev_ctrl_cmd) {
#ifdef _WIN32
                        apply_pending_ctrl_cmds();
#endif
                    } else if (g_opts.allow_gamepad && ev.type == SDL_EVENT_GAMEPAD_ADDED) {
                        open_gamepad_by_id(ev.gdevice.which);
                    } else if (g_opts.allow_gamepad && ev.type == SDL_EVENT_GAMEPAD_REMOVED) {
                        close_gamepad_by_id(ev.gdevice.which, false);
                    }
                } while (SDL_PollEvent(&ev));
            }
        }
        SDL_WaitThread(conn_thread, NULL);
    }

    if (cargs.rc != 0 || atomic_load(&g_stop_requested)) {
        if (cargs.rc == 0) {
            LiStopConnection();
        } else if (!atomic_load(&g_stop_requested)) {
            emit_event("error", cargs.rc, "Không thể thiết lập phiên phát hình với máy Host.");
        }
        goto teardown;
    }

    // Open any already-attached gamepads (and announce force_gamepad_one slot immediately).
    if (g_opts.allow_gamepad) {
        int gp_count = 0;
        SDL_JoystickID *gp_ids = SDL_GetGamepads(&gp_count);
        if (gp_ids) {
            for (int i = 0; i < gp_count; i++) {
                open_gamepad_by_id(gp_ids[i]);
            }
            SDL_free(gp_ids);
        }
        if (g_opts.force_gamepad_one) {
            uint16_t mask = 0x1;
            if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
            for (int i = 0; i < 4; i++) if (g_gamepads[i]) mask |= (uint16_t)(1u << i);
            if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
            LiSendMultiControllerEvent(0, mask, 0, 0, 0, 0, 0, 0, 0);
        }
    }

    // Connection established -> sync bounds & reveal embedded child ONLY once first decoded frame
    // has presented (prevents black-screen flash during IDR wait while React loading progress shows).
#ifdef _WIN32
    if (g_parent_hwnd) {
        bool initially_hidden = false;
        AcquireSRWLockExclusive(&g_ctrl_lock);
        if (g_ctrl_has_vis && g_ctrl_vis == 0) {
            initially_hidden = true;
        }
        ReleaseSRWLockExclusive(&g_ctrl_lock);
        atomic_store(&g_tab_active, !initially_hidden);
        apply_pending_ctrl_cmds();
        if (!initially_hidden && atomic_load(&g_first_frame_ready) && !atomic_load(&g_child_visible)) {
            atomic_store(&g_child_visible, true);
            ShowWindow(g_win32_hwnd, SW_SHOWNA);
            SetWindowPos(g_win32_hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            ir_acquire_child_focus();
        }
        wake_render_thread(true, true);
    } else
#endif
    {
        SDL_ShowWindow(g_window);
        if (g_opts.display_mode == 2) {
            atomic_store(&g_exclusive_fs, false);
            SDL_SetWindowFullscreenMode(g_window, NULL);
            SDL_SetWindowFullscreen(g_window, true);
        } else if (g_opts.display_mode == 0) {
            SDL_DisplayID disp = SDL_GetDisplayForWindow(g_window);
            SDL_DisplayMode fs_mode;
            if (disp != 0 && SDL_GetClosestFullscreenDisplayMode(
                    disp, g_opts.width > 0 ? g_opts.width : 1920,
                    g_opts.height > 0 ? g_opts.height : 1080,
                    (float)(g_opts.fps > 0 ? g_opts.fps : 60), true, &fs_mode)) {
                atomic_store(&g_exclusive_fs, true);
                SDL_SetWindowFullscreenMode(g_window, &fs_mode);
            } else {
                atomic_store(&g_exclusive_fs, false);
                SDL_SetWindowFullscreenMode(g_window, NULL);
            }
            SDL_SetWindowFullscreen(g_window, true);
        }
        SDL_RaiseWindow(g_window);
        SDL_GetWindowSize(g_window, &g_win_w, &g_win_h);
#ifdef _WIN32
        wake_render_thread(true, true);
#endif
    }
    g_relative_mouse = !g_opts.absolute_mouse;
#ifdef _WIN32
    apply_pending_ctrl_cmds();
    ir_update_relative_capture();
#else
    if (g_relative_mouse) {
        SDL_SetWindowRelativeMouseMode(g_window, true);
    }
    sync_cursor_visibility();
#endif
    update_sys_key_grab();

    SDL_Thread *reneg_thread = NULL;
    RenegotiateThreadArgs rargs;
    memset(&rargs, 0, sizeof(rargs));
    bool swallow_hk_b_up = false;

    // Zero-block input & window event loop (all D3D11 Present/Resize runs on ir_render_thread_proc)
    while (!atomic_load(&g_stop_requested) && !atomic_load(&g_conn_terminated)) {
        // Reap finished in-place /resume renegotiation worker cleanly
        if (reneg_thread && atomic_load(&rargs.done)) {
            SDL_WaitThread(reneg_thread, NULL);
            reneg_thread = NULL;
            atomic_store(&g_renegotiating, false);
            if (rargs.rc != 0 && !atomic_load(&g_stop_requested)) {
                emit_event("error", rargs.rc, "Không thể cập nhật luồng phát hình.");
                atomic_store(&g_stop_requested, true);
                break;
            }
            atomic_store(&g_hud_dirty, true);
            atomic_store(&g_tb_dirty, true);
#ifdef _WIN32
            wake_render_thread(false, true);
#endif
        }

#ifdef _WIN32
        // Handle global Left Alt + G Game Mode hotkey triggered from WH_KEYBOARD_LL hook
        if (atomic_exchange(&g_hk_toggle_gm_req, false)) {
            toggle_session_game_mode();
        }
#endif

        // Launch non-blocking in-place /resume renegotiation when requested by Stream Toolbar or Alt+G hotkey
        if (g_reconfig_requested && !reneg_thread && !atomic_load(&g_stop_requested)) {
            g_reconfig_requested = false;
            release_all_held_keys();
            atomic_store(&g_renegotiating, true);
            g_pend_abs = false;
            g_pend_rel = false;
            g_pend_rel_dx = g_pend_rel_dy = 0.0f;
            memset(&rargs, 0, sizeof(rargs));
            rargs.sinfo = &sinfo;
            rargs.scfg = &scfg;
            rargs.cl = &cl;
            rargs.dr = &dr;
            rargs.ar = &ar;
            rargs.new_bitrate_kbps = g_reconfig_bitrate_kbps;
            rargs.new_game_mode = g_reconfig_game_mode;
            atomic_store(&rargs.done, false);
            reneg_thread = SDL_CreateThread(renegotiate_worker_thread, "ir_reneg", &rargs);
            if (!reneg_thread) {
                atomic_store(&g_renegotiating, false);
            }
        }

        int wait_ms = (g_pend_abs || g_pend_rel) ? 1 : 4;
        SDL_Event ev;
        if (SDL_WaitEventTimeout(&ev, wait_ms)) {
            uint64_t batch_t0 = SDL_GetTicksNS();
            int batch_cnt = 0;

            do {
                if (ev.type == SDL_EVENT_QUIT || ev.type == SDL_EVENT_WINDOW_CLOSE_REQUESTED) {
                    atomic_store(&g_stop_requested, true);
                    break;
                } else if (ev.type == g_ev_conn_ended) {
                    if (!atomic_load(&g_renegotiating) && !atomic_load(&g_suppress_conn_term)) {
                        atomic_store(&g_stop_requested, true);
                        break;
                    }
                } else if (ev.type == g_ev_frame_ready) {
#ifdef _WIN32
                    wake_render_thread(false, false);
#endif
                } else if (ev.type == g_ev_hud_refresh) {
#ifdef _WIN32
                    wake_render_thread(false, true);
#endif
                } else if (ev.type == g_ev_ctrl_cmd) {
#ifdef _WIN32
                    apply_pending_ctrl_cmds();
#endif
                } else if (g_ev_hook_kb != 0 && ev.type == g_ev_hook_kb) {
#ifdef _WIN32
                    int code = (int)ev.user.code;
                    if (code == 0) {
                        release_all_held_keys();
                    } else {
                        int vk_idx = code & 0xFF;
                        bool down = (code & 0x100) != 0;
                        char mods = (char)((code >> 16) & 0xFF);
                        if (down) {
                            if (!atomic_load(&g_renegotiating) && !atomic_load(&g_stop_requested)) {
                                g_held_vk[vk_idx] = true;
                                LiSendKeyboardEvent((short)(0x8000 | vk_idx), KEY_ACTION_DOWN, mods);
                            }
                        } else if (g_held_vk[vk_idx]) {
                            g_held_vk[vk_idx] = false;
                            if (!atomic_load(&g_renegotiating) && !atomic_load(&g_stop_requested)) {
                                LiSendKeyboardEvent((short)(0x8000 | vk_idx), KEY_ACTION_UP, mods);
                            }
                        }
                    }
#endif
                } else if (g_ev_utf8_text != 0 && ev.type == g_ev_utf8_text) {
                    char *utf8 = (char *)ev.user.data1;
                    int ulen = (int)ev.user.code;
                    if (utf8) {
                        if (ulen > 0 && !atomic_load(&g_renegotiating) && !atomic_load(&g_stop_requested)) {
                            LiSendUtf8TextEvent(utf8, (unsigned int)ulen);
                        }
                        free(utf8);
                    }
                } else if (ev.type == SDL_EVENT_WINDOW_RESIZED || ev.type == SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED) {
#ifdef _WIN32
                    if (g_win32_hwnd && g_parent_hwnd) {
                        RECT crc;
                        if (GetClientRect(g_win32_hwnd, &crc) && (crc.right - crc.left) > 0 && (crc.bottom - crc.top) > 0) {
                            g_win_w = crc.right - crc.left;
                            g_win_h = crc.bottom - crc.top;
                        }
                    } else {
                        SDL_GetWindowSize(g_window, &g_win_w, &g_win_h);
                    }
#else
                    SDL_GetWindowSize(g_window, &g_win_w, &g_win_h);
#endif
                    atomic_store(&g_tb_dirty, true);
                    atomic_store(&g_hud_dirty, true);
#ifdef _WIN32
                    wake_render_thread(true, true);
#endif
                } else if (ev.type == SDL_EVENT_WINDOW_MOUSE_ENTER) {
                    g_mouse_inside = true;
                    sync_cursor_visibility();
                } else if (ev.type == SDL_EVENT_WINDOW_MOUSE_LEAVE) {
                    g_mouse_inside = false;
                    g_tb_mouse_over = false;
                    if (atomic_exchange(&g_tb_hover_id, 0) != 0) {
                        atomic_store(&g_tb_dirty, true);
#ifdef _WIN32
                        wake_render_thread(false, true);
#endif
                    }
                    sync_cursor_visibility();
                } else if (ev.type == SDL_EVENT_WINDOW_FOCUS_GAINED) {
#ifdef _WIN32
                    atomic_store(&g_os_switching_out, false);
#endif
                    g_window_focused = true;
#ifdef _WIN32
                    ir_update_relative_capture();
#else
                    sync_cursor_visibility();
#endif
                } else if (ev.type == SDL_EVENT_WINDOW_FOCUS_LOST) {
#ifdef _WIN32
                    // Ignore stale queued SDL focus-lost events when Win32 keyboard focus is already on g_win32_hwnd
                    if (g_win32_hwnd && GetFocus() == g_win32_hwnd && ir_is_viewport_foreground()) {
                        g_window_focused = true;
                        ir_update_relative_capture();
                    } else {
                        atomic_store(&g_os_switching_out, false);
                        g_window_focused = false;
                        release_all_held_keys();
                        ir_update_relative_capture();
                    }
#else
                    g_window_focused = false;
                    release_all_held_keys();
                    sync_cursor_visibility();
#endif
                } else if (ev.type == SDL_EVENT_KEY_DOWN || ev.type == SDL_EVENT_KEY_UP) {
                    bool down = (ev.type == SDL_EVENT_KEY_DOWN);
#ifdef _WIN32
                    if (down && atomic_load(&g_os_switching_out)) {
                        continue;
                    }
                    bool is_focused_fg = ir_is_viewport_foreground() && (g_window_focused || (g_win32_hwnd && GetFocus() == g_win32_hwnd));
                    if (is_focused_fg && !g_window_focused) {
                        g_window_focused = true;
                    }
                    SDL_Keymod mod = SDL_KMOD_NONE;
                    if (GetAsyncKeyState(VK_LSHIFT) & 0x8000)   mod |= SDL_KMOD_LSHIFT;
                    if (GetAsyncKeyState(VK_RSHIFT) & 0x8000)   mod |= SDL_KMOD_RSHIFT;
                    if (GetAsyncKeyState(VK_LCONTROL) & 0x8000) mod |= SDL_KMOD_LCTRL;
                    if (GetAsyncKeyState(VK_RCONTROL) & 0x8000) mod |= SDL_KMOD_RCTRL;
                    if (GetAsyncKeyState(VK_LMENU) & 0x8000)    mod |= SDL_KMOD_LALT;
                    if (GetAsyncKeyState(VK_RMENU) & 0x8000)    mod |= SDL_KMOD_RALT;
                    if (GetAsyncKeyState(VK_LWIN) & 0x8000)     mod |= SDL_KMOD_LGUI;
                    if (GetAsyncKeyState(VK_RWIN) & 0x8000)     mod |= SDL_KMOD_RGUI;
                    if (down && !g_hook_active && (mod & SDL_KMOD_ALT) &&
                        (ev.key.scancode == SDL_SCANCODE_TAB || ev.key.scancode == SDL_SCANCODE_ESCAPE)) {
                        continue;
                    }
#else
                    bool is_focused_fg = g_window_focused;
                    SDL_Keymod mod = ev.key.mod;
#endif
                    if (down && !is_focused_fg) {
                        continue;
                    }
                    bool left_alt_only = (mod & SDL_KMOD_LALT) && !(mod & SDL_KMOD_RALT) && !(mod & SDL_KMOD_CTRL) && !(mod & SDL_KMOD_SHIFT) && !(mod & SDL_KMOD_GUI);
                    if (left_alt_only && ev.key.scancode == SDL_SCANCODE_Q) {
                        if (down) {
                            release_all_held_keys();
                            ir_stream_request_stop();
                            break;
                        }
                        continue;
                    }
#ifdef _WIN32
                    if (left_alt_only && ev.key.scancode == SDL_SCANCODE_G) {
                        if (down && !ev.key.repeat) {
                            g_swallow_hk_g_up = true;
                            toggle_session_game_mode();
                        }
                        continue;
                    }
#endif
                    if (!down) {
                        if (ev.key.scancode == SDL_SCANCODE_M && g_swallow_hk_m_up) { g_swallow_hk_m_up = false; continue; }
                        if (ev.key.scancode == SDL_SCANCODE_F && g_swallow_hk_f_up) { g_swallow_hk_f_up = false; continue; }
                        if (ev.key.scancode == SDL_SCANCODE_S && g_swallow_hk_s_up) { g_swallow_hk_s_up = false; continue; }
                        if (ev.key.scancode == SDL_SCANCODE_G && g_swallow_hk_g_up) { g_swallow_hk_g_up = false; continue; }
                        if (ev.key.scancode == SDL_SCANCODE_B && swallow_hk_b_up) { swallow_hk_b_up = false; continue; }
                    }
                    bool ctrl_alt_shift = (mod & SDL_KMOD_CTRL) && (mod & SDL_KMOD_ALT) && (mod & SDL_KMOD_SHIFT);
                    if (down && ctrl_alt_shift) {
                        if (ev.key.scancode == SDL_SCANCODE_M) {
                            g_swallow_hk_m_up = true;
                            g_relative_mouse = !g_relative_mouse;
                            g_tb_paused_rel_mouse = false;
#ifdef _WIN32
                            bool want_local = !g_relative_mouse && (g_opts.game_mode == 0) && (g_opts.absolute_mouse != 0);
                            if (!want_local) {
                                g_host_cursor_shape = -1;
                            }
                            emit_event("cursor_mode", want_local ? 1 : 0, want_local ? "local" : "video");
                            ir_update_relative_capture();
                            show_session_toast(g_relative_mouse ? L"Chu\u1ED9t Game: B\u1EACT" : L"Chu\u1ED9t Game: T\u1EAET");
#else
                            SDL_SetWindowRelativeMouseMode(g_window, g_relative_mouse);
                            sync_cursor_visibility();
#endif
                            continue;
                        } else if (ev.key.scancode == SDL_SCANCODE_F) {
                            g_swallow_hk_f_up = true;
#ifdef _WIN32
                            if (g_parent_hwnd) {
                                emit_event("toggle_fullscreen", g_is_fullscreen ? 0 : 1, "hotkey");
                                continue;
                            }
#endif
                            g_is_fullscreen = !g_is_fullscreen;
                            if (!g_is_fullscreen) atomic_store(&g_exclusive_fs, false);
                            SDL_SetWindowFullscreen(g_window, g_is_fullscreen);
                            update_sys_key_grab();
                            continue;
                        } else if (ev.key.scancode == SDL_SCANCODE_S) {
                            g_swallow_hk_s_up = true;
                            atomic_store(&g_show_hud, !atomic_load(&g_show_hud));
                            atomic_store(&g_hud_dirty, true);
                            atomic_store(&g_tb_dirty, true);
#ifdef _WIN32
                            wake_render_thread(false, true);
#endif
                            continue;
                        } else if (ev.key.scancode == SDL_SCANCODE_B) {
                            swallow_hk_b_up = true;
#ifdef _WIN32
                            bool cur_tb = atomic_load(&g_tb_expanded);
                            tb_set_expanded(!cur_tb);
#endif
                            continue;
                        }
                    }
                    if (atomic_load(&g_renegotiating)) continue;
                    bool ext = false;
                    short vk = sdl_scancode_to_vk(ev.key.scancode, &ext);
                    if (vk == 0 && ev.key.scancode == SDL_SCANCODE_UNKNOWN) {
                        // Fallback for synthetic IME keys sent with wScan=0 (e.g. EVKey/UniKey VK_BACK)
                        switch (ev.key.key) {
                            case SDLK_BACKSPACE: vk = 0x08; break;
                            case SDLK_RETURN:    vk = 0x0D; break;
                            case SDLK_TAB:       vk = 0x09; break;
                            case SDLK_ESCAPE:    vk = 0x1B; break;
                            case SDLK_DELETE:    vk = 0x2E; ext = true; break;
                            default: break;
                        }
                    }
                    if (vk != 0) {
                        int vk_idx = (int)(vk & 0xFF);
                        if (!down && !is_focused_fg && !g_held_vk[vk_idx]) {
                            continue;
                        }
#ifdef _WIN32
                        char m = ir_current_win_modifiers();
#else
                        char m = sdl_mod_to_li(mod);
#endif
                        if (ext) m |= MODIFIER_EXTENDED;
                        g_held_vk[vk_idx] = down;
                        LiSendKeyboardEvent((short)(0x8000 | vk_idx), down ? KEY_ACTION_DOWN : KEY_ACTION_UP, m);
                    }
                } else if (ev.type == SDL_EVENT_MOUSE_MOTION) {
                    if (ev.motion.which == SDL_TOUCH_MOUSEID) continue;
                    if (!g_mouse_inside) {
                        g_mouse_inside = true;
                        sync_cursor_visibility();
                    }
#ifdef _WIN32
                    if (tb_handle_mouse_move(ev.motion.x, ev.motion.y)) {
                        continue;
                    }
#endif
                    if (g_relative_mouse) {
#ifndef _WIN32
                        g_pend_rel_dx += ev.motion.xrel;
                        g_pend_rel_dy += ev.motion.yrel;
                        g_pend_rel = true;
#endif
                    } else {
                        g_pend_abs_x = ev.motion.x;
                        g_pend_abs_y = ev.motion.y;
                        g_pend_abs = true;
                    }
                } else if (ev.type == SDL_EVENT_MOUSE_BUTTON_DOWN || ev.type == SDL_EVENT_MOUSE_BUTTON_UP) {
                    if (ev.button.which == SDL_TOUCH_MOUSEID) continue;
#ifdef _WIN32
                    if (ev.type == SDL_EVENT_MOUSE_BUTTON_DOWN) {
                        if (tb_handle_mouse_down(ev.button.x, ev.button.y, ev.button.button)) {
                            continue;
                        }
                    } else {
                        if (tb_handle_mouse_up()) {
                            continue;
                        }
                    }
                    // Intercept clicks on the in-stream HUD [× Hủy] button during active file transfers.
                    if (!g_relative_mouse && ev.button.button == SDL_BUTTON_LEFT) {
                        if (ev.type == SDL_EVENT_MOUSE_BUTTON_DOWN) {
                            bool hit_cancel = false;
                            XFER_LOCK();
                            if (g_xfer_cancellable && g_xfer_cancel_rect.right > g_xfer_cancel_rect.left) {
                                int px = 0, py = 0;
                                win_to_bb_px(ev.button.x, ev.button.y, &px, &py);
                                if (px >= g_xfer_cancel_rect.left && px <= g_xfer_cancel_rect.right &&
                                    py >= g_xfer_cancel_rect.top && py <= g_xfer_cancel_rect.bottom) {
                                    hit_cancel = true;
                                }
                            }
                            XFER_UNLOCK();
                            if (hit_cancel) {
                                g_swallow_cancel_up = true;
                                ir_stream_set_transfer_banner("\xC4\x90" "ang h\xE1\xBB\xA7y truy\xE1\xBB\x81n t\xE1\xBB\x87p...", 0, 0);
                                emit_event("cancel_xfer", 0, "hud");
                                continue;
                            }
                        } else if (g_swallow_cancel_up) {
                            g_swallow_cancel_up = false;
                            continue;
                        }
                    }
#endif
                    if (atomic_load(&g_renegotiating)) continue;
                    // Sync exact click coordinates before button press so clicks always land on exact pixel
                    if (!g_relative_mouse) {
                        g_pend_abs_x = ev.button.x;
                        g_pend_abs_y = ev.button.y;
                        g_pend_abs = true;
                    }
                    flush_pending_mouse_now(SDL_GetTicksNS());
                    bool is_press = (ev.type == SDL_EVENT_MOUSE_BUTTON_DOWN);
                    char action = is_press ? BUTTON_ACTION_PRESS : BUTTON_ACTION_RELEASE;
                    int btn = 0;
                    uint8_t btn_bit = 0;
                    switch (ev.button.button) {
                        case SDL_BUTTON_LEFT:
                            btn = g_opts.swap_mouse_buttons ? BUTTON_RIGHT : BUTTON_LEFT;
                            btn_bit = g_opts.swap_mouse_buttons ? (1u << 1) : (1u << 0);
                            break;
                        case SDL_BUTTON_RIGHT:
                            btn = g_opts.swap_mouse_buttons ? BUTTON_LEFT : BUTTON_RIGHT;
                            btn_bit = g_opts.swap_mouse_buttons ? (1u << 0) : (1u << 1);
                            break;
                        case SDL_BUTTON_MIDDLE: btn = BUTTON_MIDDLE; btn_bit = (1u << 2); break;
                        case SDL_BUTTON_X1: btn = BUTTON_X1; btn_bit = (1u << 3); break;
                        case SDL_BUTTON_X2: btn = BUTTON_X2; btn_bit = (1u << 4); break;
                    }
                    if (btn != 0) {
                        if (is_press) g_held_mouse_mask |= btn_bit;
                        else g_held_mouse_mask &= (uint8_t)(~btn_bit);
                        LiSendMouseButtonEvent(action, btn);
                    }
                } else if (ev.type == SDL_EVENT_MOUSE_WHEEL) {
                    if (atomic_load(&g_renegotiating) || g_tb_mouse_over) continue;
                    flush_pending_mouse_now(SDL_GetTicksNS());
                    float dy = g_opts.reverse_scroll ? -ev.wheel.y : ev.wheel.y;
                    if (dy != 0.0f) {
                        g_scroll_rem_y += dy * 120.0f;
                        long sy = lroundf(g_scroll_rem_y);
                        if (sy != 0) {
                            g_scroll_rem_y -= (float)sy;
                            if (sy > 32767) sy = 32767; else if (sy < -32767) sy = -32767;
                            LiSendHighResScrollEvent((short)sy);
                        }
                    }
                    if (ev.wheel.x != 0.0f) {
                        float dx = g_opts.reverse_scroll ? -ev.wheel.x : ev.wheel.x;
                        g_scroll_rem_x += dx * 120.0f;
                        long sx = lroundf(g_scroll_rem_x);
                        if (sx != 0) {
                            g_scroll_rem_x -= (float)sx;
                            if (sx > 32767) sx = 32767; else if (sx < -32767) sx = -32767;
                            LiSendHighResHScrollEvent((short)sx);
                        }
                    }
                } else if (ev.type == SDL_EVENT_FINGER_DOWN) {
                    g_touch_fingers++;
                    if (g_touch_fingers == 1) {
                        g_touch_down_ns = SDL_GetTicksNS();
                        g_touch_moved_px = 0.0f;
                        g_touch_two_finger = false;
                    } else if (g_touch_fingers >= 2) {
                        g_touch_two_finger = true;
                    }
                    if (!atomic_load(&g_renegotiating) && !g_opts.touch_trackpad && g_touch_fingers == 1) {
                        uint8_t touch_bit = g_opts.swap_mouse_buttons ? (1u << 1) : (1u << 0);
                        g_held_mouse_mask |= touch_bit;
                        send_abs_mouse_pos(ev.tfinger.x * (float)g_win_w, ev.tfinger.y * (float)g_win_h);
                        LiSendMouseButtonEvent(BUTTON_ACTION_PRESS, g_opts.swap_mouse_buttons ? BUTTON_RIGHT : BUTTON_LEFT);
                    }
                } else if (ev.type == SDL_EVENT_FINGER_MOTION) {
                    float dx = ev.tfinger.dx * (float)g_win_w;
                    float dy = ev.tfinger.dy * (float)g_win_h;
                    g_touch_moved_px += fabsf(dx) + fabsf(dy);
                    if (!atomic_load(&g_renegotiating)) {
                        if (g_opts.touch_trackpad) {
                            if (g_touch_fingers >= 2) {
                                float sdy = g_opts.reverse_scroll ? dy : -dy;
                                if (sdy != 0.0f) LiSendHighResScrollEvent((short)(sdy * 3.0f));
                            } else {
                                LiSendMouseMoveEvent((short)(dx * 1.4f), (short)(dy * 1.4f));
                            }
                        } else if (g_touch_fingers == 1) {
                            send_abs_mouse_pos(ev.tfinger.x * (float)g_win_w, ev.tfinger.y * (float)g_win_h);
                        }
                    }
                } else if (ev.type == SDL_EVENT_FINGER_UP) {
                    if (g_touch_fingers > 0) g_touch_fingers--;
                    if (!atomic_load(&g_renegotiating)) {
                        if (g_opts.touch_trackpad) {
                            uint64_t held_ns = SDL_GetTicksNS() - g_touch_down_ns;
                            if (g_touch_fingers == 0 && g_touch_moved_px < 18.0f && held_ns < 300000000ULL) {
                                int btn = g_touch_two_finger
                                    ? (g_opts.swap_mouse_buttons ? BUTTON_LEFT : BUTTON_RIGHT)
                                    : (g_opts.swap_mouse_buttons ? BUTTON_RIGHT : BUTTON_LEFT);
                                LiSendMouseButtonEvent(BUTTON_ACTION_PRESS, btn);
                                LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, btn);
                            }
                        } else if (g_touch_fingers == 0) {
                            uint8_t touch_bit = g_opts.swap_mouse_buttons ? (1u << 1) : (1u << 0);
                            g_held_mouse_mask &= (uint8_t)(~touch_bit);
                            LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, g_opts.swap_mouse_buttons ? BUTTON_RIGHT : BUTTON_LEFT);
                        }
                    }
                } else if (ev.type == SDL_EVENT_FINGER_CANCELED) {
                    if (!atomic_load(&g_renegotiating) && !g_opts.touch_trackpad && g_touch_fingers > 0) {
                        uint8_t touch_bit = g_opts.swap_mouse_buttons ? (1u << 1) : (1u << 0);
                        g_held_mouse_mask &= (uint8_t)(~touch_bit);
                        LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, g_opts.swap_mouse_buttons ? BUTTON_RIGHT : BUTTON_LEFT);
                    }
                    g_touch_fingers = 0;
                    g_touch_two_finger = false;
                } else if (g_opts.allow_gamepad && ev.type == SDL_EVENT_GAMEPAD_ADDED) {
                    open_gamepad_by_id(ev.gdevice.which);
                } else if (g_opts.allow_gamepad && ev.type == SDL_EVENT_GAMEPAD_REMOVED) {
                    close_gamepad_by_id(ev.gdevice.which, true);
                } else if (!atomic_load(&g_renegotiating) && g_opts.allow_gamepad && (ev.type == SDL_EVENT_GAMEPAD_BUTTON_DOWN || ev.type == SDL_EVENT_GAMEPAD_BUTTON_UP || ev.type == SDL_EVENT_GAMEPAD_AXIS_MOTION)) {
                    SDL_JoystickID gp_id = (ev.type == SDL_EVENT_GAMEPAD_AXIS_MOTION) ? ev.gaxis.which : ev.gbutton.which;
                    int matched_slot = -1;
                    if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
                    for (int i = 0; i < 4; i++) {
                        if (g_gamepads[i] && SDL_GetGamepadID(g_gamepads[i]) == gp_id) {
                            matched_slot = i;
                            break;
                        }
                    }
                    if (g_gamepad_mutex) SDL_UnlockMutex(g_gamepad_mutex);
                    if (matched_slot >= 0) send_gamepad_state(matched_slot);
                }
                batch_cnt++;
            } while (batch_cnt < 32 && (SDL_GetTicksNS() - batch_t0) < 1500000ULL && SDL_PollEvent(&ev));
        }

        // Adaptive mouse pacing:
        // - Game Mode / Relative Raw Input: 1 ms (1000 Hz)
        // - Desktop Mode Absolute Mouse: 4 ms (250 Hz) on Direct LAN, 8 ms (125 Hz) on Remote/Relay
        //   so dragging windows over NetBird/WAN never floods ENet or Windows Host SendInput/DWM queues.
        // Clicks & scroll wheel always flush immediately (0 ms).
        uint64_t now_ns = SDL_GetTicksNS();
        uint64_t mouse_min_interval_ns = g_relative_mouse
            ? 1000000ULL
            : ((g_opts.streaming_remotely != 0 || g_opts.is_relay != 0) ? 8000000ULL : 4000000ULL);
        if ((g_pend_abs || g_pend_rel) && (now_ns - g_last_mouse_flush_ns >= mouse_min_interval_ns)) {
            flush_pending_mouse_now(now_ns);
        }
#ifdef _WIN32
        tb_tick_timers(now_ns);
#endif
        if (!atomic_load(&g_renegotiating)) {
            tick_gamepad_mouse();
        }
    }

    if (reneg_thread) {
        LiInterruptConnection();
        SDL_WaitThread(reneg_thread, NULL);
        reneg_thread = NULL;
    }
    atomic_store(&g_stop_requested, true);
    LiInterruptConnection();
    release_all_held_keys();
#ifdef _WIN32
    g_relative_mouse = false;
    g_tb_paused_rel_mouse = false;
    ir_update_relative_capture();
    if (g_win32_hwnd && g_parent_hwnd) {
        ShowWindow(g_win32_hwnd, SW_HIDE);
    }
    if (g_attached_parent_tid != 0) {
        AttachThreadInput(GetCurrentThreadId(), g_attached_parent_tid, FALSE);
        g_attached_parent_tid = 0;
    }
    atomic_store(&g_render_stop, true);
    if (g_render_wake_ev) SetEvent(g_render_wake_ev);
    if (g_render_thread) {
        if (WaitForSingleObject(g_render_thread, 5000) == WAIT_OBJECT_0) {
            CloseHandle(g_render_thread);
            g_render_thread = NULL;
        }
    }
#endif
    LiStopConnection();

teardown:
    atomic_store(&g_sdl_ready, false);
    if (g_ev_utf8_text != 0) {
        SDL_Event drain_ev;
        while (SDL_PeepEvents(&drain_ev, 1, SDL_GETEVENT, g_ev_utf8_text, g_ev_utf8_text) > 0) {
            if (drain_ev.user.data1) free(drain_ev.user.data1);
        }
    }
    LiSetLocalPortOffset(0);
    if (g_cursor_hidden) {
        SDL_ShowCursor();
        g_cursor_hidden = false;
    }
#ifdef _WIN32
    // Always release Win32 ClipCursor & Raw Input sink before stopping threads or destroying HWND
    g_relative_mouse = false;
    g_tb_paused_rel_mouse = false;
    ir_update_relative_capture();
    // Stop dedicated D3D11 render thread BEFORE freeing frame buffers or D3D11 device
    atomic_store(&g_render_stop, true);
    if (g_render_wake_ev) SetEvent(g_render_wake_ev);
    bool render_joined = true;
    if (g_render_thread) {
        if (WaitForSingleObject(g_render_thread, 5000) == WAIT_OBJECT_0) {
            CloseHandle(g_render_thread);
            g_render_thread = NULL;
        } else {
            // Render thread still blocked in driver Present(); avoid destroying mutexes/D3D11 out from under it.
            render_joined = false;
        }
    }
    if (render_joined) {
        if (g_render_wake_ev) {
            CloseHandle(g_render_wake_ev);
            g_render_wake_ev = NULL;
        }
        if (g_frame_mutex) {
            SDL_LockMutex(g_frame_mutex);
            if (g_pending_frame) av_frame_free(&g_pending_frame);
            if (g_last_frame) av_frame_free(&g_last_frame);
            g_has_pending_frame = false;
            g_frame_ev_pending = false;
            SDL_UnlockMutex(g_frame_mutex);
            SDL_DestroyMutex(g_frame_mutex);
            g_frame_mutex = NULL;
        } else {
            if (g_pending_frame) av_frame_free(&g_pending_frame);
            if (g_last_frame) av_frame_free(&g_last_frame);
        }
    }
    g_hook_active = false;
    if (g_kb_hook) { UnhookWindowsHookEx(g_kb_hook); g_kb_hook = NULL; }
    if (g_win32_hwnd && g_orig_wndproc) {
        SetWindowLongPtrW(g_win32_hwnd, GWLP_WNDPROC, (LONG_PTR)g_orig_wndproc);
        g_orig_wndproc = NULL;
    }
    if (g_game_timer_active) {
        timeEndPeriod(1);
        g_game_timer_active = false;
    }
    SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
    if (g_opts.keep_awake) {
        SetThreadExecutionState(ES_CONTINUOUS);
    }
    if (g_attached_parent_tid != 0) {
        AttachThreadInput(GetCurrentThreadId(), g_attached_parent_tid, FALSE);
        g_attached_parent_tid = 0;
    }
    if (render_joined) {
        cleanup_d3d11();
    }
    g_parent_hwnd = NULL;
    g_win32_hwnd = NULL;
#endif
    if (g_gamepad_mutex) SDL_LockMutex(g_gamepad_mutex);
    for (int i = 0; i < 4; i++) {
        if (g_gamepads[i]) { SDL_CloseGamepad(g_gamepads[i]); g_gamepads[i] = NULL; }
    }
    if (g_gamepad_mutex) {
        SDL_UnlockMutex(g_gamepad_mutex);
        SDL_DestroyMutex(g_gamepad_mutex);
        g_gamepad_mutex = NULL;
    }
    if (g_window) { SDL_DestroyWindow(g_window); g_window = NULL; }
    if (g_opts.keep_awake) { SDL_EnableScreenSaver(); }
    SDL_Quit();
    return g_term_error;
}
