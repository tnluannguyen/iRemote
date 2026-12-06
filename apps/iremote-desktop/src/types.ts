export type Lang = "vi" | "en";
export type Theme = "dark" | "light";
export type PasswordMode = "both" | "temporary_only" | "permanent_only";
export type OsFamily = "win10" | "win11" | "other";

export interface VirtualDisplayConfig {
  enabled: boolean;
  auto_activate_on_connect: boolean;
  always_use_virtual_display: boolean;
  width: number;
  height: number;
  refresh_rate: number;
  bit_depth: number;
  hdr_enabled: boolean;
  blank_physical_displays: boolean;
  auto_gather_windows: boolean;
}

export interface SunshineHostSettings {
  gpu_adapter: string;
  encoder: string;
  encode_profile: "low_latency" | "sharp";
  hevc_mode: number;
  av1_mode: number;
  fec_percentage: number;
  minimum_fps_target: number | null;
  controller_enabled: boolean;
  gamepad_type: string;
}

export interface HostVpnInterface {
  provider: string;
  ip: string;
}

export interface HostAppPrefs {
  theme: Theme;
  language: Lang;
  auto_start: boolean;
  password_mode: PasswordMode;
  has_permanent_password?: boolean;
  virtual_display: VirtualDisplayConfig;
  sunshine: SunshineHostSettings;
  relay_enabled?: boolean;
  relay_server_url?: string;
  relay_backup_servers?: string[];
}

export interface HostRuntimeInfo {
  running: boolean;
  paused: boolean;
  device_id: string;
  device_id_formatted: string;
  host_name: string;
  temp_password: string;
  has_permanent_password: boolean;
  password_mode: PasswordMode;
  display_ip: string | null;
  lan_ip?: string | null;
  vpn_interfaces?: HostVpnInterface[];
  cpu_name?: string | null;
  ram_gb?: number | null;
  os_version?: string | null;
  connection_type?: string | null;
  gpu_name: string | null;
  all_gpus?: string[];
  available_encoders: string[];
  sunshine_online: boolean;
  sunshine_starting?: boolean;
  auth_required_hint?: boolean;
  last_error?: string | null;
}

export interface HostBootstrap {
  version: string;
  os_family: OsFamily;
  username: string | null;
  runtime: HostRuntimeInfo;
  prefs: HostAppPrefs;
}

export interface MoonlightClientPrefs {
  display_mode: "fullscreen" | "borderless" | "windowed";
  bitrate_mbps: number;
  video_decoder: string;
  video_gpu: string;
  video_codec: string;
  audio_config: string;
  enable_audio: boolean;
  vsync: boolean;
  absolute_mouse: boolean;
  capture_sys_keys: "never" | "fullscreen" | "always";
  touch_trackpad: boolean;
  swap_mouse_buttons: boolean;
  reverse_scroll: boolean;
  allow_gamepad: boolean;
  swap_face_buttons: boolean;
  force_gamepad_one: boolean;
  gamepad_mouse: boolean;
  background_gamepad: boolean;
  show_connection_quality: boolean;
  show_config_warnings: boolean;
  keep_awake: boolean;
  clipboard_sync: boolean;
}

export interface ClientAppPrefs {
  theme: Theme;
  language: Lang;
  game_mode: boolean;
  moonlight: MoonlightClientPrefs;
  relay_enabled?: boolean;
  relay_server_url?: string;
  relay_backup_servers?: string[];
  discover_local_devices?: boolean;
}

export interface ClientDeviceView {
  device_id: string;
  device_id_formatted?: string;
  name: string;
  online: boolean;
  status_kind: "lan" | "relay" | "offline";
  source?: "account" | "local";
  is_local?: boolean;
  requires_password?: boolean;
  direct_ip?: string | null;
}

export interface ClientHistoryItemView {
  device_id: string;
  device_id_formatted: string;
  host_name: string;
  last_connected_at: number;
  has_saved_password: boolean;
  online: boolean;
  status_kind: "lan" | "relay" | "offline";
}

export interface TransferProgressEvent {
  tab_id?: string | null;
  transfer_id: number;
  direction: "send" | "recv";
  label: string;
  transferred_bytes: number;
  total_bytes: number;
  speed_mbps: number;
  done: boolean;
  cancelled?: boolean;
  error: string | null;
}

export interface ClientSessionInfo {
  tab_id: string;
  connected: boolean;
  device_id: string;
  host_name: string;
  target_address: string;
  route: string;
  latency_ms: number | null;
  game_mode: boolean;
  is_fullscreen?: boolean;
}

export interface SessionsSnapshot {
  sessions: ClientSessionInfo[];
  active_tab_id: string | null;
  is_fullscreen: boolean;
}

export interface ClientBootstrap {
  version: string;
  os_family: OsFamily;
  username: string | null;
  all_gpus?: string[];
  prefs: ClientAppPrefs;
  session: ClientSessionInfo | null;
  sessions: ClientSessionInfo[];
  active_tab_id: string | null;
  is_fullscreen: boolean;
}
