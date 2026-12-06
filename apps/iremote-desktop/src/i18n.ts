import { Lang } from "./types";

export const dict: Record<Lang, Record<string, string>> = {
  vi: {
    hostOnline: "Đang hoạt động",
    hostPaused: "Tạm dừng",
    hostOffline: "Đang kết nối...",
    hostNeedLogin: "Cần đăng nhập",
    engineStarting: "Đang khởi động...",
    accountLbl: "Tài khoản",
    versionLbl: "Phiên bản",
    signInTitle: "Đăng nhập",
    usernamePh: "ID*",
    passwordPh: "PW*",
    totpPh: "2FA",
    signInBtn: "Đăng nhập",
    signingIn: "Đang xác thực...",
    signOut: "Đăng xuất",
    settingsClientTitle: "Cài đặt · iRemote",
    settingsHostTitle: "Cài đặt · iShine",
    gameMode: "Game Mode",
    newTabLabel: "Tab mới",
    newTabTip: "Mở tab mới",
    idPh: "ID",
    pwPh: "PW",
    connectBtn: "Kết nối",
    connecting: "Đang kết nối...",
    disconnectBtn: "Ngắt kết nối",
    displayMode: "Chế độ hiển thị",
    dmFull: "Toàn màn hình",
    dmBorderless: "Không viền",
    dmWindowed: "Cửa sổ",
    accountDevices: "Thiết bị",
    historyTitle: "Lịch sử",
    noHistory: "Chưa có lịch sử kết nối ngoài tài khoản.",
    clearHistory: "Xóa hết",
    fillIdBtn: "Điền ID",
    savedPwTip: "Đã lưu mật khẩu cố định (mã hóa DPAPI)",
    removeItemTip: "Xóa khỏi lịch sử",
    dotLan: "Direct",
    noDevices: "Chưa có thiết bị nào khác trong tài khoản.",
    hostIdentity: "Thông tin",
    deviceId: "ID",
    copy: "Sao chép",
    copied: "Đã sao chép",
    accessSecurity: "Mật khẩu",
    modeBoth: "Cả hai",
    modeTemp: "Ngẫu nhiên",
    modePerm: "Cố định",
    tempPw: "Mật khẩu ngẫu nhiên",
    permPw: "Mật khẩu cố định",
    configured: "Đã đặt",
    notConfigured: "Chưa đặt",
    permPh: "Nhập mật khẩu cố định",
    save: "Lưu",
    saved: "Đã lưu",
    secVideoAudio: "VIDEO & ÂM THANH",
    decoder: "Bộ giải mã",
    audioMode: "Âm thanh",
    enableAudio: "Bật âm thanh",
    vsync: "V-Sync",
    vsyncNote: "Chống xé hình (tắt để giảm độ trễ chuột).",
    secMouseKb: "CHUỘT & BÀN PHÍM",
    absMouse: "Tối ưu chuột cho điều khiển máy tính từ xa",
    absMouseNote: "Ẩn trỏ cục bộ, dùng chuột Host độ trễ thấp (Ctrl+Alt+Shift+M để thoát chế độ này).",
    captureKeys: "Phím tắt hệ thống",
    captureKeysNote: "Chuyển Alt+Tab, phím Win sang máy Host (Alt trái + Q để ngắt phiên).",
    keysNever: "Không",
    keysFullscreen: "Toàn màn hình",
    keysAlways: "Luôn luôn",
    touchTrackpad: "Dùng màn hình cảm ứng như bàn di chuột ảo",
    swapMouse: "Đảo nút chuột trái và phải",
    revScroll: "Đảo chiều cuộn chuột",
    secGamepad: "TAY CẦM",
    clientGamepad: "Cho phép tay cầm",
    swapFace: "Đảo nút A/B và X/Y trên tay cầm",
    forcePad1: "Luôn giữ tay cầm #1 ở trạng thái kết nối",
    forcePad1Note: "Gắn sẵn tay cầm ảo #1 cho game cũ.",
    padMouse: "Giữ nút Start để điều khiển chuột bằng tay cầm",
    padMouseNote: "Giữ Start để bật chuột bằng cần analog.",
    bgPad: "Nhận tín hiệu tay cầm khi ứng dụng chạy nền",
    secUiSystem: "GIAO DIỆN & HỆ THỐNG",
    clipboardLabel: "Copy | Paste",
    transferSending: "Đang gửi tệp",
    transferReceiving: "Đang nhận tệp",
    transferReady: "Đã nhận tệp",
    transferSent: "Đã gửi tệp",
    transferCancelled: "Đã hủy truyền tệp",
    cancelBtn: "Hủy",
    keepAwake: "Giữ màn hình luôn sáng khi đang stream",
    connWarn: "Hiển thị thông tin kết nối",
    confWarn: "Hiển thị cảnh báo cấu hình",
    autoStart: "Tự khởi động cùng hệ thống",
    secVdd: "MÀN HÌNH ẢO",
    vddEnable: "Màn hình ảo",
    vddAlways: "Luôn dùng màn hình ảo",
    vddAlwaysNote: "Khi có kết nối, stream luôn đi thẳng vào màn hình ảo VDD bất chấp màn hình khác có bật hay không.",
    permMinLenErr: "Mật khẩu cố định phải có ít nhất 6 ký tự.",
    permRequiredForModeErr: "Vui lòng đặt mật khẩu cố định (tối thiểu 6 ký tự) trước khi chuyển sang chế độ Cố định.",
    resolution: "Độ phân giải",
    refreshRate: "Tần số quét",
    colorMode: "Chế độ màu",
    bitDepth: "Độ sâu màu",
    showPw: "Hiện mật khẩu",
    hidePw: "Ẩn mật khẩu",
    showUrl: "Hiện địa chỉ",
    hideUrl: "Ẩn địa chỉ",
    permLocalMissing: "Vui lòng nhập lại mật khẩu để lưu mới.",
    blankPhysical: "Tắt màn hình vật lý khi stream",
    blankPhysicalNote: "Ngắt kết nối màn hình vật lý.",
    autoGatherWindows: "Tự gom cửa sổ khi stream",
    autoGatherWindowsNote: "Đưa cửa sổ về màn hình đang stream và khôi phục khi ngắt kết nối.",
    secSunshine: "PHẦN CỨNG & MÃ HÓA iShine",
    gpuSelect: "GPU",
    encoder: "Bộ mã hóa",
    encodeMode: "Chế độ mã hóa",
    encodeLowLatency: "Độ trễ thấp",
    encodeSharp: "Sắc nét",
    fecNote: "Tỷ lệ sửa lỗi gói mạng. Càng cao càng chống rớt tốt nhưng hình ảnh sẽ bị mờ.",
    minFps: "FPS tối thiểu",
    minFpsNote: "Đặt mức FPS tối thiểu khi stream.",
    stageInit: "Đang khởi tạo phiên kết nối...",
    stageAuth: "Đang xác thực máy chủ...",
    stagePairing: "Đang ghép đôi bảo mật...",
    stageLaunching: "Đang khởi tạo màn hình & phiên phát...",
    stageConnecting: "Đang thiết lập kênh truyền...",
    stageRtsp: "Đang thương lượng luồng RTSP...",
    stageControl: "Đang đồng bộ kênh điều khiển...",
    stageVideo: "Đang khởi động luồng hình ảnh...",
    stageInput: "Đang đồng bộ âm thanh & nhập liệu...",
    stageWaitingFrame: "Đang chờ khung hình đầu tiên...",
    secHostSystem: "ĐIỀU KHIỂN & HỆ THỐNG",
    hostGamepad: "Cho phép tay cầm",
    hostGamepadNote: "Giả lập tay cầm từ Client qua ViGEmBus.",
    gamepadType: "Giả lập tay cầm",
    resetDef: "Mặc định",
    saveApply: "Lưu & Áp dụng",
    tipLan: "Direct",
    tipRelay: "Relay",
    tipOffline: "Offline",
    activeSession: "Đang kết nối tới",
    hostConnErr: "Lỗi kết nối",
    errSessionExpired: "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại.",
    localOnlyNote: "Chỉ dùng mạng nội bộ",
    connTypeLbl: "Kết nối",
    backupServersTitle: "Server dự phòng",
    noBackupServers: "Chưa có server dự phòng.",
    addBtn: "Thêm",
    backupAdded: "Đã thêm server dự phòng",
    backupRemoved: "Đã xóa server dự phòng",
    serverUrlRequired: "Nhập địa chỉ máy chủ",
    invalidServerUrl: "Địa chỉ máy chủ phải bắt đầu bằng http:// hoặc https://.",
    backupDuplicatePrimary: "Máy chủ dự phòng không được trùng với máy chủ chính.",
    discoverLocalLabel: "Hiển thị thiết bị trong mạng nội bộ",
    discoverLocalNote: "Tự động quét thiết bị trong cùng mạng LAN, NetBird hoặc Tailscale.",
    noLocalDevices: "Không tìm thấy thiết bị nào trong mạng nội bộ.",
    localDiscoverOffHint: "Đăng nhập để tải thiết bị tài khoản hoặc bật hiển thị mạng nội bộ trong Cài đặt.",
    localBadge: "Nội bộ",
    idOrIpPh: "ID | IP",
    relayUrlMissingWarn: "Vui lòng nhập địa chỉ Relay Server và bấm Lưu.",
    needLoginShort: "Cần đăng nhập",
    permNeedLoginInline: "Yêu cầu đăng nhập để tạo mật khẩu cố định.",
    minimizeTip: "Thu nhỏ",
    maximizeTip: "Phóng to",
    closeTip: "Đóng",
    hideToTrayTip: "Ẩn xuống khay hệ thống",
    themeToggleTip: "Giao diện Sáng / Tối",
    moveUpTip: "Di chuyển lên",
    moveDownTip: "Di chuyển xuống",
    removeTip: "Xóa",
    regenerateTip: "Tạo mật khẩu mới",
    refreshTip: "Làm mới",
    autoOpt: "Tự động",
    offOpt: "Tắt",
    hardwareOpt: "Phần cứng",
    softwareOpt: "Phần mềm",
  },
  en: {
    hostOnline: "Active",
    hostPaused: "Paused",
    hostOffline: "Connecting...",
    hostNeedLogin: "Sign in required",
    engineStarting: "Starting...",
    accountLbl: "Account",
    versionLbl: "Version",
    signInTitle: "Sign In",
    usernamePh: "ID*",
    passwordPh: "PW*",
    totpPh: "2FA",
    signInBtn: "Sign In",
    signingIn: "Authenticating...",
    signOut: "Sign Out",
    settingsClientTitle: "Settings · iRemote",
    settingsHostTitle: "Settings · iShine",
    gameMode: "Game Mode",
    newTabLabel: "New Tab",
    newTabTip: "New tab",
    idPh: "ID",
    pwPh: "PW",
    connectBtn: "Connect",
    connecting: "Connecting...",
    disconnectBtn: "Disconnect",
    displayMode: "Display Mode",
    dmFull: "Fullscreen",
    dmBorderless: "Borderless",
    dmWindowed: "Windowed",
    accountDevices: "Devices",
    historyTitle: "History",
    noHistory: "No external connection history yet.",
    clearHistory: "Clear",
    fillIdBtn: "Fill ID",
    savedPwTip: "Saved fixed password (DPAPI encrypted)",
    removeItemTip: "Remove from history",
    dotLan: "Direct",
    noDevices: "No other devices in this account.",
    hostIdentity: "Information",
    deviceId: "ID",
    copy: "Copy",
    copied: "Copied",
    accessSecurity: "Password",
    modeBoth: "Both",
    modeTemp: "Random",
    modePerm: "Fixed",
    tempPw: "Random Password",
    permPw: "Fixed Password",
    configured: "Set",
    notConfigured: "Not set",
    permPh: "Enter fixed password",
    save: "Save",
    saved: "Saved",
    secVideoAudio: "VIDEO & AUDIO",
    decoder: "Decoder",
    audioMode: "Audio",
    enableAudio: "Enable audio",
    vsync: "V-Sync",
    vsyncNote: "Prevents screen tearing (disable to reduce mouse latency).",
    secMouseKb: "MOUSE & KEYBOARD",
    absMouse: "Optimize mouse for remote desktop",
    absMouseNote: "Hide local cursor and use low-latency Host mouse (Ctrl+Alt+Shift+M to exit this mode).",
    captureKeys: "System shortcuts",
    captureKeysNote: "Forward Alt+Tab and Win keys to Host (Left Alt + Q to end stream).",
    keysNever: "Never",
    keysFullscreen: "Fullscreen",
    keysAlways: "Always",
    touchTrackpad: "Use touchscreen as a virtual trackpad",
    swapMouse: "Swap left and right mouse buttons",
    revScroll: "Reverse mouse scrolling direction",
    secGamepad: "GAMEPAD",
    clientGamepad: "Allow gamepad",
    swapFace: "Swap A/B and X/Y gamepad buttons",
    forcePad1: "Force gamepad #1 always connected",
    forcePad1Note: "Keeps virtual controller #1 attached for legacy games.",
    padMouse: "Hold Start button for gamepad mouse control",
    padMouseNote: "Hold Start to toggle analog mouse control.",
    bgPad: "Process gamepad input in the background",
    secUiSystem: "INTERFACE & SYSTEM",
    clipboardLabel: "Copy | Paste",
    transferSending: "Sending files",
    transferReceiving: "Receiving files",
    transferReady: "Files received",
    transferSent: "Files sent",
    transferCancelled: "Transfer cancelled",
    cancelBtn: "Cancel",
    keepAwake: "Keep display awake while streaming",
    connWarn: "Show connection info",
    confWarn: "Show configuration warnings",
    autoStart: "Start with system",
    secVdd: "VIRTUAL DISPLAY",
    vddEnable: "Virtual Display",
    vddAlways: "Always use virtual display",
    vddAlwaysNote: "Always route incoming streams directly into the virtual display even when physical monitors are on.",
    permMinLenErr: "Fixed password must be at least 6 characters.",
    permRequiredForModeErr: "Set a fixed password (at least 6 characters) before switching to Fixed mode.",
    resolution: "Resolution",
    refreshRate: "Refresh Rate",
    colorMode: "Color Mode",
    bitDepth: "Color Depth",
    showPw: "Show password",
    hidePw: "Hide password",
    showUrl: "Show URL",
    hideUrl: "Hide URL",
    permLocalMissing: "Please re-enter your fixed password to store it locally.",
    blankPhysical: "Blank physical display during stream",
    blankPhysicalNote: "Disconnect physical display.",
    autoGatherWindows: "Auto-gather windows on stream",
    autoGatherWindowsNote: "Move windows onto the streamed monitor and restore on disconnect.",
    secSunshine: "HARDWARE & iShine ENCODING",
    gpuSelect: "GPU",
    encoder: "Encoder",
    encodeMode: "Encoding mode",
    encodeLowLatency: "Low Latency",
    encodeSharp: "Sharp",
    fecNote: "Network packet error-correction ratio. Higher values improve packet-loss recovery, but the image will become blurrier.",
    minFps: "Minimum FPS",
    minFpsNote: "Set minimum FPS during stream.",
    stageInit: "Initializing stream session...",
    stageAuth: "Authenticating with host...",
    stagePairing: "Performing secure pairing...",
    stageLaunching: "Preparing display & session...",
    stageConnecting: "Establishing media channel...",
    stageRtsp: "Negotiating RTSP stream...",
    stageControl: "Synchronizing control channel...",
    stageVideo: "Starting video stream...",
    stageInput: "Syncing audio & input...",
    stageWaitingFrame: "Waiting for first video frame...",
    secHostSystem: "INPUT & SYSTEM",
    hostGamepad: "Allow gamepad",
    hostGamepadNote: "Emulate client controller via ViGEmBus.",
    gamepadType: "Controller emulation",
    resetDef: "Default",
    saveApply: "Save & Apply",
    tipLan: "Direct",
    tipRelay: "Relay",
    tipOffline: "Offline",
    activeSession: "Connected to",
    hostConnErr: "Connection error",
    errSessionExpired: "Session expired. Please sign in again.",
    localOnlyNote: "Local network only",
    connTypeLbl: "Connection",
    backupServersTitle: "Backup Servers",
    noBackupServers: "No backup servers.",
    addBtn: "Add",
    backupAdded: "Backup server added",
    backupRemoved: "Backup server removed",
    serverUrlRequired: "Enter server address",
    invalidServerUrl: "Server URL must start with http:// or https://.",
    backupDuplicatePrimary: "Backup server cannot duplicate the primary server.",
    discoverLocalLabel: "Show devices on local network",
    discoverLocalNote: "Automatically scan devices on the same LAN, NetBird, or Tailscale.",
    noLocalDevices: "No devices found on local network.",
    localDiscoverOffHint: "Sign in to load account devices or enable local discovery in Settings.",
    localBadge: "Local",
    idOrIpPh: "ID | IP",
    relayUrlMissingWarn: "Please enter a Relay Server URL and click Save.",
    needLoginShort: "Sign in required",
    permNeedLoginInline: "Sign in required to create a fixed password.",
    minimizeTip: "Minimize",
    maximizeTip: "Maximize",
    closeTip: "Close",
    hideToTrayTip: "Hide to Tray",
    themeToggleTip: "Light / Dark theme",
    moveUpTip: "Move up",
    moveDownTip: "Move down",
    removeTip: "Remove",
    regenerateTip: "Generate new password",
    refreshTip: "Refresh",
    autoOpt: "Auto",
    offOpt: "Off",
    hardwareOpt: "Hardware",
    softwareOpt: "Software",
  },
};

export function tr(lang: Lang, key: string): string {
  return dict[lang][key] ?? dict.vi[key] ?? key;
}

export function localizeError(lang: Lang, raw: unknown): string {
  let msg = String(raw ?? "").trim().replace(/^Error:\s*/i, "");
  if (msg.startsWith("{")) {
    try {
      const parsed = JSON.parse(msg) as { error?: unknown };
      if (typeof parsed.error === "string") msg = parsed.error.trim();
    } catch {
      // keep trimmed string
    }
  }
  const lower = msg.toLowerCase();
  const isEn = lang === "en";

  if (!msg) {
    return isEn ? "An error occurred. Please try again." : "Đã xảy ra lỗi. Vui lòng thử lại.";
  }
  if (
    lower.includes("account_lan_auth") ||
    lower.includes("disabled passwordless access") ||
    lower.includes("tắt kết nối không cần mật khẩu")
  ) {
    return isEn
      ? "Host signed out of the account or disabled passwordless access. Please enter the connection password."
      : "Host đã đăng xuất khỏi tài khoản hoặc tắt kết nối không cần mật khẩu. Vui lòng nhập mật khẩu kết nối.";
  }
  if (
    lower.includes("invalid session password") ||
    lower.includes("wrong session password") ||
    lower.includes("incorrect session password") ||
    lower.includes("sai mật khẩu kết nối") ||
    lower.includes("incorrect connection password")
  ) {
    return isEn ? "Incorrect connection password." : "Sai mật khẩu kết nối.";
  }
  if (
    lower.includes("invalid credentials") ||
    lower.includes("invalid username") ||
    lower.includes("invalid password") ||
    lower.includes("sai tên đăng nhập hoặc mật khẩu")
  ) {
    return isEn ? "Invalid username or password." : "Sai tên đăng nhập hoặc mật khẩu.";
  }
  if (
    lower.includes("totp_code required") ||
    lower.includes("totp required") ||
    lower.includes("yêu cầu mã xác thực 2fa") ||
    lower.includes("2fa verification code is required")
  ) {
    return isEn ? "2FA verification code is required." : "Tài khoản này yêu cầu mã xác thực 2FA.";
  }
  if (
    lower.includes("totp") ||
    lower.includes("2fa")
  ) {
    return isEn ? "Invalid 2FA verification code." : "Mã xác thực 2FA không chính xác.";
  }
  if (
    lower.includes("device not found") ||
    lower.includes("không tìm thấy thiết bị") ||
    lower.includes("device not found for this id")
  ) {
    return isEn ? "Device not found for this ID." : "Không tìm thấy thiết bị với ID này.";
  }
  if (
    lower.includes("ngoại tuyến hoặc chưa bật ishine") ||
    lower.includes("offline or ishine is not running")
  ) {
    return isEn
      ? "Host device is offline or iShine is not running."
      : "Máy Host hiện đang ngoại tuyến hoặc chưa bật iShine.";
  }
  if (
    lower.includes("ngoại tuyến") ||
    lower.includes("không trực tuyến") ||
    lower.includes("currently offline") ||
    lower.includes("not connected")
  ) {
    return isEn ? "Host device is currently offline." : "Máy Host hiện đang ngoại tuyến.";
  }
  if (
    lower.includes("requested device_id belongs to another user") ||
    lower.includes("gắn với tài khoản hoặc phiên khác") ||
    lower.includes("bound to another account or session")
  ) {
    return isEn
      ? "This device ID is bound to another account or session."
      : "ID thiết bị này đang gắn với tài khoản hoặc phiên khác.";
  }
  if (
    lower.includes("unauthorized anonymous host secret") ||
    lower.includes("thiết bị đã gắn tài khoản") ||
    lower.includes("linked to an account")
  ) {
    return isEn
      ? "This device is linked to an account. Please sign in to continue."
      : "Thiết bị đã gắn tài khoản. Vui lòng đăng nhập để tiếp tục.";
  }
  if (
    lower.includes("mật khẩu cố định của máy đích đã thay đổi") ||
    lower.includes("fixed password changed")
  ) {
    return isEn
      ? "Host fixed password changed. Please enter the new password."
      : "Mật khẩu cố định của máy đích đã thay đổi. Vui lòng nhập mật khẩu mới.";
  }
  if (
    lower.includes("mật khẩu cố định đã lưu không hợp lệ") ||
    lower.includes("saved fixed password is invalid")
  ) {
    return isEn
      ? "Saved fixed password is invalid. Please enter a new password."
      : "Mật khẩu cố định đã lưu không hợp lệ. Vui lòng nhập mật khẩu mới.";
  }
  if (
    lower.includes("yêu cầu đăng nhập để tạo mật khẩu cố định") ||
    lower.includes("sign in required to create a fixed password")
  ) {
    return isEn
      ? "Sign in required to create a fixed password."
      : "Yêu cầu đăng nhập để tạo mật khẩu cố định.";
  }
  if (
    lower.includes("ít nhất 6 ký tự") ||
    lower.includes("at least 6 characters")
  ) {
    return isEn
      ? "Fixed password must be at least 6 characters."
      : "Mật khẩu cố định phải có ít nhất 6 ký tự.";
  }
  if (lower.includes("9 chữ số") || lower.includes("9 digits")) {
    return isEn
      ? "Device ID must be exactly 9 digits."
      : "ID thiết bị phải gồm đúng 9 chữ số.";
  }
  if (
    lower.includes("too many") ||
    lower.includes("quá nhiều lần thử") ||
    lower.includes("429")
  ) {
    return isEn
      ? "Too many attempts. Please wait 60 seconds and try again."
      : "Quá nhiều lần thử. Vui lòng đợi 60 giây rồi thử lại.";
  }
  if (
    lower.includes("phiên đăng nhập đã hết hạn") ||
    lower.includes("session expired") ||
    lower.includes("unauthorized") ||
    lower.includes("token") ||
    lower.includes("401")
  ) {
    return isEn
      ? "Session expired. Please sign in again."
      : "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại.";
  }
  if (lower.includes("quá thời gian") || lower.includes("timed out") || lower.includes("timeout")) {
    return isEn
      ? "Connection to server timed out. Please check your network."
      : "Kết nối tới máy chủ quá thời gian chờ. Vui lòng kiểm tra mạng.";
  }
  if (
    lower.includes("ghép đôi tự động") ||
    lower.includes("kênh ghép đôi") ||
    lower.includes("pair")
  ) {
    return isEn
      ? "Unable to auto-pair with the host device. Please try again."
      : "Không thể ghép đôi tự động với máy Host. Vui lòng thử lại.";
  }
  if (
    lower.includes("kênh truyền bảo mật") ||
    lower.includes("secure p2p") ||
    lower.includes("kết nối quic") ||
    lower.includes("open quic") ||
    lower.includes("tunnel")
  ) {
    return isEn
      ? "Unable to establish a secure connection to the host."
      : "Không thể thiết lập kết nối bảo mật tới máy Host.";
  }
  if (
    lower.includes("kết nối tới máy chủ") ||
    lower.includes("unable to reach server") ||
    lower.includes("unable to connect to server") ||
    lower.includes("kết nối mạng") ||
    lower.includes("network error")
  ) {
    return isEn
      ? "Unable to connect to server. Please check your internet connection."
      : "Không thể kết nối tới máy chủ. Vui lòng kiểm tra kết nối Internet.";
  }
  if (
    lower.includes("sự cố tạm thời") ||
    lower.includes("temporarily unavailable") ||
    lower.includes("500") ||
    lower.includes("502") ||
    lower.includes("503")
  ) {
    return isEn
      ? "Server is temporarily unavailable. Please try again later."
      : "Máy chủ đang gặp sự cố tạm thời. Vui lòng thử lại sau.";
  }
  if (lower.includes("giải mã phần cứng d3d11va") || lower.includes("d3d11va hardware decode")) {
    return isEn
      ? "Configuration warning: D3D11VA hardware decode unavailable, switched to Software."
      : "Cảnh báo cấu hình: Giải mã phần cứng D3D11VA không khả dụng, đã chuyển sang Software.";
  }
  const discMatch = msg.match(/(?:phiên kết nối bị ngắt|connection lost)\s*\((?:mã|code)\s*(-?\d+)\)/i);
  if (discMatch) {
    const code = discMatch[1];
    return isEn ? `Connection lost (code ${code}).` : `Phiên kết nối bị ngắt (mã ${code}).`;
  }
  if (lower.includes("không thể thiết lập phiên phát hình với máy host")) {
    return isEn
      ? "Unable to establish video stream session with the host."
      : "Không thể thiết lập phiên phát hình với máy Host.";
  }
  if (msg.startsWith("{") || /HTTP\s+\d{3}|\(\d{3}\s+[A-Za-z]+\)/.test(msg)) {
    return isEn ? "Request failed. Please try again." : "Yêu cầu thất bại. Vui lòng thử lại.";
  }
  return msg;
}
