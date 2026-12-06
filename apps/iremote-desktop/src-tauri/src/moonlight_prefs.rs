use serde::{Deserialize, Serialize};

/// Native iRemote streaming preferences stored directly in `%APPDATA%\iRemote\iremote_client_prefs.json`
/// and passed to `engine\iremote-core.exe` (zero Moonlight Registry dependency).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MoonlightClientPrefs {
    /// Display mode chosen directly on Home: `fullscreen` | `borderless` | `windowed`
    pub display_mode: String,
    /// Video bitrate in Mbps (default = 20, range 5..=150)
    pub bitrate_mbps: u32,
    /// `auto` | `hardware` | `software`
    pub video_decoder: String,
    /// Preferred D3D11 GPU adapter (`""` = Auto system default, or exact physical GPU name)
    pub video_gpu: String,
    /// `auto` | `H.264` | `HEVC` | `AV1`
    pub video_codec: String,
    /// `stereo` | `5.1` | `7.1`
    pub audio_config: String,
    /// Enable stream audio playback (default `true`; toolbar toggle is session-only)
    #[serde(default = "default_true")]
    pub enable_audio: bool,
    /// Client V-Sync (default `true`; disable to cut mouse latency)
    pub vsync: bool,
    /// Optimize mouse for remote desktop (default `true`)
    pub absolute_mouse: bool,
    /// Capture system keyboard shortcuts (`never` | `fullscreen` | `always`, default `fullscreen`)
    pub capture_sys_keys: String,
    /// Use touchscreen as virtual trackpad (default `false`)
    pub touch_trackpad: bool,
    /// Swap left and right mouse buttons (default `false`)
    pub swap_mouse_buttons: bool,
    /// Reverse mouse scrolling direction (default `false`)
    pub reverse_scroll: bool,
    /// Master Allow Gamepad toggle (default `false`; disables child gamepad options when false)
    pub allow_gamepad: bool,
    /// Swap A/B and X/Y gamepad buttons (default `false`)
    pub swap_face_buttons: bool,
    /// Force gamepad #1 always connected (default `false`)
    pub force_gamepad_one: bool,
    /// Hold Start button to control mouse with gamepad (default `true`)
    pub gamepad_mouse: bool,
    /// Process gamepad input when in background (default `false`)
    pub background_gamepad: bool,
    /// Show connection quality warnings (default `false`)
    pub show_connection_quality: bool,
    /// Show configuration warnings (default `false`)
    pub show_config_warnings: bool,
    /// Keep client display awake while streaming (default `true`)
    pub keep_awake: bool,
    /// Bidirectional clipboard sync over iRemote tunnel (default `true`)
    pub clipboard_sync: bool,
}

fn default_true() -> bool {
    true
}

impl Default for MoonlightClientPrefs {
    fn default() -> Self {
        Self {
            display_mode: "windowed".to_string(),
            bitrate_mbps: 20,
            video_decoder: "auto".to_string(),
            video_gpu: String::new(),
            video_codec: "auto".to_string(),
            audio_config: "stereo".to_string(),
            enable_audio: true,
            vsync: true,
            absolute_mouse: true,
            capture_sys_keys: "fullscreen".to_string(),
            touch_trackpad: false,
            swap_mouse_buttons: false,
            reverse_scroll: false,
            allow_gamepad: false,
            swap_face_buttons: false,
            force_gamepad_one: false,
            gamepad_mouse: true,
            background_gamepad: false,
            show_connection_quality: false,
            show_config_warnings: false,
            keep_awake: true,
            clipboard_sync: true,
        }
    }
}
