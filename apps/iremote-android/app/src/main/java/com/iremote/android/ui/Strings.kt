package com.iremote.android.ui

object Strings {
    private val vi = mapOf(
        "accountLbl" to "Tài khoản",
        "versionLbl" to "Phiên bản",
        "signInTitle" to "Đăng nhập",
        "usernamePh" to "ID*",
        "passwordPh" to "PW*",
        "totpPh" to "2FA",
        "signInBtn" to "Đăng nhập",
        "signingIn" to "Đang xác thực...",
        "signOut" to "Đăng xuất",
        "settingsTitle" to "Cài đặt · iRemote",
        "gameMode" to "Game Mode",
        "gameModeBtn" to "Game Mode",
        "idPh" to "ID",
        "pwPh" to "PW",
        "connectBtn" to "Kết nối",
        "connecting" to "Đang kết nối...",
        "disconnectBtn" to "Ngắt kết nối",
        "returnStream" to "Quay lại màn hình",
        "accountDevices" to "Thiết bị",
        "historyTitle" to "Lịch sử",
        "noHistory" to "Chưa có lịch sử kết nối ngoài tài khoản.",
        "clearHistory" to "Xóa hết",
        "fillIdBtn" to "Điền ID",
        "dotLan" to "Direct",
        "noDevices" to "Chưa có thiết bị nào trong tài khoản.",
        "saved" to "Đã lưu",
        "secVideoAudio" to "VIDEO & ÂM THANH",
        "decoder" to "Bộ giải mã",
        "decAuto" to "Tự động",
        "decHw" to "Phần cứng",
        "decSw" to "Phần mềm",
        "audioMode" to "Âm thanh",
        "enableAudio" to "Bật âm thanh",
        "framePacing" to "Frame Pacing",
        "secMouseKb" to "CẢM ỨNG, CHUỘT & BÀN PHÍM",
        "absMouse" to "Tối ưu chuột cho điều khiển máy tính từ xa",
        "touchTrackpad" to "Dùng màn hình cảm ứng như bàn di chuột ảo",
        "swapMouse" to "Đảo nút chuột trái và phải",
        "revScroll" to "Đảo chiều cuộn chuột",
        "secGamepad" to "TAY CẦM",
        "clientGamepad" to "Cho phép tay cầm",
        "swapFace" to "Đảo nút A/B và X/Y trên tay cầm",
        "forcePad1" to "Luôn giữ tay cầm #1 ở trạng thái kết nối",
        "padMouse" to "Giữ nút Start để điều khiển chuột bằng tay cầm",
        "secUiSystem" to "GIAO DIỆN & HỆ THỐNG",
        "screenRotation" to "Xoay màn hình",
        "rotAuto" to "Tự động",
        "rotLandscape" to "Ngang",
        "rotPortrait" to "Dọc",
        "keepAwake" to "Giữ màn hình luôn sáng khi đang stream",
        "connWarn" to "Hiển thị thông tin kết nối",
        "resetDef" to "Mặc định",
        "saveApply" to "Lưu & Áp dụng",
        "activeSession" to "Đang kết nối tới",
        "invalidIdErr" to "ID thiết bị phải gồm đúng 9 chữ số",
        "savedPwExpired" to "Mật khẩu cố định của máy đích đã thay đổi. Vui lòng nhập mật khẩu mới.",
        "poorNet" to "Mạng yếu",
        "kbBtn" to "Bàn phím",
        "trackpadBtn" to "Trackpad",
        "touchBtn" to "Chạm",
        "hudBtn" to "HUD",
        "audioBtn" to "Âm thanh",
        "gatherBtn" to "Gom cửa sổ",
        "bitrateBtn" to "Bitrate",
        "applyBtn" to "Áp dụng",
        "exitBtn" to "Thoát",
        "localOnlyNote" to "Chỉ kết nối LAN / VPN nội bộ",
        "backupServersTitle" to "Server dự phòng",
        "noBackupServers" to "Chưa có server dự phòng.",
        "backupAdded" to "Đã thêm server dự phòng",
        "backupRemoved" to "Đã xóa server dự phòng",
        "serverUrlRequired" to "Vui lòng nhập địa chỉ máy chủ",
        "save" to "Lưu",
        "add" to "Thêm",
        "idOrIpPh" to "ID | IP",
        "discoverLocalLabel" to "Hiển thị thiết bị trong mạng nội bộ",
        "discoverLocalNote" to "Tự động quét thiết bị trong cùng mạng LAN, NetBird hoặc Tailscale.",
        "clipboardSyncLabel" to "Copy | Paste",
        "noLocalDevices" to "Không tìm thấy thiết bị nào trong mạng nội bộ.",
        "localDiscoverOffHint" to "Đăng nhập để tải thiết bị tài khoản hoặc bật hiển thị mạng nội bộ trong Cài đặt.",
        "localBadge" to "Nội bộ",
        "relayUrlMissingWarn" to "Vui lòng nhập địa chỉ Relay Server và bấm Lưu.",
        "themeTip" to "Giao diện sáng / tối",
        "refreshTip" to "Làm mới",
        "toggleUrlTip" to "Hiện / Ẩn địa chỉ",
        "invalidServerUrl" to "Địa chỉ máy chủ không hợp lệ (dùng https:// cho tên miền công cộng hoặc http:// cho mạng nội bộ)",
        "backupDuplicatePrimary" to "Server dự phòng không được trùng máy chủ chính",
        "kbdToastOn" to "Bàn phím đã bật",
        "kbdToastOff" to "Bàn phím đã tắt",
        "audioToastOn" to "Âm thanh đã bật",
        "audioToastOff" to "Âm thanh đã tắt",
        "hudToastOn" to "HUD thông số đã bật",
        "hudToastOff" to "HUD thông số đã tắt",
        "gameModeToastOn" to "Game Mode đã bật",
        "gameModeToastOff" to "Game Mode đã tắt",
        "gatherToastOk" to "Đã gom cửa sổ",
        "gatherToastErr" to "Không thể gom cửa sổ"
    )

    private val en = mapOf(
        "accountLbl" to "Account",
        "versionLbl" to "Version",
        "signInTitle" to "Sign In",
        "usernamePh" to "ID*",
        "passwordPh" to "PW*",
        "totpPh" to "2FA",
        "signInBtn" to "Sign In",
        "signingIn" to "Authenticating...",
        "signOut" to "Sign Out",
        "settingsTitle" to "Settings · iRemote",
        "gameMode" to "Game Mode",
        "gameModeBtn" to "Game Mode",
        "idPh" to "ID",
        "pwPh" to "PW",
        "connectBtn" to "Connect",
        "connecting" to "Connecting...",
        "disconnectBtn" to "Disconnect",
        "returnStream" to "Return to Stream",
        "accountDevices" to "Devices",
        "historyTitle" to "History",
        "noHistory" to "No external connection history yet.",
        "clearHistory" to "Clear",
        "fillIdBtn" to "Fill ID",
        "dotLan" to "Direct",
        "noDevices" to "No devices in this account.",
        "saved" to "Saved",
        "secVideoAudio" to "VIDEO & AUDIO",
        "decoder" to "Decoder",
        "decAuto" to "Auto",
        "decHw" to "Hardware",
        "decSw" to "Software",
        "audioMode" to "Audio",
        "enableAudio" to "Enable audio",
        "framePacing" to "Frame Pacing",
        "secMouseKb" to "TOUCH, MOUSE & KEYBOARD",
        "absMouse" to "Optimize mouse for remote desktop",
        "touchTrackpad" to "Use touchscreen as a virtual trackpad",
        "swapMouse" to "Swap left and right mouse buttons",
        "revScroll" to "Reverse mouse scrolling direction",
        "secGamepad" to "GAMEPAD",
        "clientGamepad" to "Allow gamepad",
        "swapFace" to "Swap A/B and X/Y gamepad buttons",
        "forcePad1" to "Force gamepad #1 always connected",
        "padMouse" to "Hold Start button for gamepad mouse control",
        "secUiSystem" to "INTERFACE & SYSTEM",
        "screenRotation" to "Screen rotation",
        "rotAuto" to "Auto",
        "rotLandscape" to "Landscape",
        "rotPortrait" to "Portrait",
        "keepAwake" to "Keep display awake while streaming",
        "connWarn" to "Show connection info",
        "resetDef" to "Default",
        "saveApply" to "Save & Apply",
        "activeSession" to "Connected to",
        "invalidIdErr" to "Device ID must be exactly 9 digits",
        "savedPwExpired" to "Host fixed password changed. Please enter the new password.",
        "poorNet" to "Poor network",
        "kbBtn" to "Keyboard",
        "trackpadBtn" to "Trackpad",
        "touchBtn" to "Touch",
        "hudBtn" to "HUD",
        "audioBtn" to "Audio",
        "gatherBtn" to "Gather",
        "bitrateBtn" to "Bitrate",
        "applyBtn" to "Apply",
        "exitBtn" to "Exit",
        "localOnlyNote" to "Local LAN / VPN only",
        "backupServersTitle" to "Backup Servers",
        "noBackupServers" to "No backup servers.",
        "backupAdded" to "Backup server added",
        "backupRemoved" to "Backup server removed",
        "serverUrlRequired" to "Please enter a server URL",
        "save" to "Save",
        "add" to "Add",
        "idOrIpPh" to "ID | IP",
        "discoverLocalLabel" to "Show local network devices",
        "discoverLocalNote" to "Automatically scan devices on the same LAN, NetBird, or Tailscale.",
        "clipboardSyncLabel" to "Copy | Paste",
        "noLocalDevices" to "No devices found on local network.",
        "localDiscoverOffHint" to "Sign in to load account devices or enable local discovery in Settings.",
        "localBadge" to "Local",
        "relayUrlMissingWarn" to "Please enter a Relay Server URL and tap Save.",
        "themeTip" to "Light / Dark theme",
        "refreshTip" to "Refresh",
        "toggleUrlTip" to "Show / Hide URL",
        "invalidServerUrl" to "Invalid server URL (use https:// for public domains or http:// for local networks)",
        "backupDuplicatePrimary" to "Backup server cannot match the primary server",
        "kbdToastOn" to "Keyboard enabled",
        "kbdToastOff" to "Keyboard disabled",
        "audioToastOn" to "Audio enabled",
        "audioToastOff" to "Audio muted",
        "hudToastOn" to "Stats HUD enabled",
        "hudToastOff" to "Stats HUD hidden",
        "gameModeToastOn" to "Game Mode enabled",
        "gameModeToastOff" to "Game Mode disabled",
        "gatherToastOk" to "Windows gathered",
        "gatherToastErr" to "Unable to gather windows"
    )

    fun tr(lang: String, key: String): String {
        val map = if (lang == "en") en else vi
        return map[key] ?: vi[key] ?: key
    }

    fun localizeError(lang: String, raw: String?): String {
        val trimmed = (raw ?: "").trim()
        val isEn = lang == "en"
        if (trimmed.isEmpty()) {
            return if (isEn) "An error occurred. Please try again." else "Đã xảy ra lỗi. Vui lòng thử lại."
        }
        val lower = trimmed.lowercase()

        val codeMatch = Regex("""(?:mã|code)\s+(-?\d+)""", RegexOption.IGNORE_CASE).find(trimmed)
        if (codeMatch != null && (lower.contains("kết nối bị ngắt") || lower.contains("connection lost"))) {
            val c = codeMatch.groupValues[1]
            return if (isEn) "Connection lost (code $c)." else "Kết nối bị ngắt (mã $c)."
        }

        return when {
            lower.contains("invalid session password") ||
                lower.contains("wrong session password") ||
                lower.contains("incorrect session password") ||
                lower.contains("sai mật khẩu kết nối") ||
                lower.contains("incorrect connection password") ->
                if (isEn) "Incorrect connection password." else "Sai mật khẩu kết nối."

            lower.contains("account_lan_auth_unsupported") ||
                lower.contains("disabled passwordless access") ||
                lower.contains("tắt kết nối không cần mật khẩu") ->
                if (isEn) "This host has disabled passwordless access for account devices. Please enter its connection password."
                else "Máy Host này đã tắt kết nối không cần mật khẩu qua tài khoản. Vui lòng nhập mật khẩu kết nối."

            lower.contains("invalid credentials") ||
                lower.contains("invalid username") ||
                lower.contains("invalid password") ||
                lower.contains("sai tên đăng nhập hoặc mật khẩu") ->
                if (isEn) "Invalid username or password." else "Sai tên đăng nhập hoặc mật khẩu."

            lower.contains("totp_code required") ||
                lower.contains("totp required") ||
                lower.contains("yêu cầu mã xác thực 2fa") ||
                lower.contains("2fa verification code is required") ->
                if (isEn) "2FA verification code is required." else "Tài khoản này yêu cầu mã xác thực 2FA."

            lower.contains("totp") || lower.contains("2fa") ->
                if (isEn) "Invalid 2FA verification code." else "Mã xác thực 2FA không chính xác."

            lower.contains("device not found") ||
                lower.contains("không tìm thấy thiết bị") ||
                lower.contains("device not found for this id") ->
                if (isEn) "Device not found for this ID." else "Không tìm thấy thiết bị với ID này."

            lower.contains("ngoại tuyến") ||
                lower.contains("offline") ||
                lower.contains("not connected") ->
                if (isEn) "Host device is currently offline." else "Máy Host hiện đang ngoại tuyến."

            lower.contains("mật khẩu cố định của máy đích đã thay đổi") ||
                lower.contains("fixed password changed") ->
                if (isEn) "Host fixed password changed. Please enter the new password."
                else "Mật khẩu cố định của máy đích đã thay đổi. Vui lòng nhập mật khẩu mới."

            lower.contains("9 chữ số") || lower.contains("9 digits") ->
                if (isEn) "Device ID must be exactly 9 digits." else "ID thiết bị phải gồm đúng 9 chữ số."

            lower.contains("too many") ||
                lower.contains("quá nhiều lần thử") ||
                lower.contains("429") ->
                if (isEn) "Too many attempts. Please wait 60 seconds and try again."
                else "Quá nhiều lần thử. Vui lòng đợi 60 giây rồi thử lại."

            lower.contains("phiên đăng nhập đã hết hạn") ||
                lower.contains("session expired") ||
                lower.contains("unauthorized") ||
                lower.contains("token") ->
                if (isEn) "Session expired. Please sign in again."
                else "Phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại."

            lower.contains("quá thời gian") || lower.contains("timed out") || lower.contains("timeout") ->
                if (isEn) "Connection to server timed out. Please check your network."
                else "Kết nối tới máy chủ quá thời gian chờ. Vui lòng kiểm tra mạng."

            lower.contains("ghép đôi tự động") ||
                lower.contains("kênh ghép đôi") ||
                lower.contains("auto-pair") ->
                if (lower.contains("kênh ghép đôi") || lower.contains("auto-pairing channel")) {
                    if (isEn) "Unable to open auto-pairing channel to host. Please check your network and try again."
                    else "Không thể mở kênh ghép đôi tự động tới máy Host. Vui lòng kiểm tra mạng và thử lại."
                } else {
                    if (isEn) "Auto-pairing with host failed. Please try again."
                    else "Ghép đôi tự động thất bại. Vui lòng thử lại."
                }

            lower.contains("nhân ishine") || lower.contains("ishine on the host") ->
                if (isEn) "Unable to connect to iShine on the host device."
                else "Không thể kết nối nhân iShine trên máy Host."

            lower.contains("kết nối quic") ||
                lower.contains("open quic") ||
                lower.contains("tunnel") ->
                if (isEn) "Unable to connect to host tunnel. Please check if the host is online."
                else "Kết nối tới máy Host thất bại. Vui lòng kiểm tra máy Host."

            lower.contains("đã hủy kết nối") ||
                lower.contains("đã huỷ kết nối") ||
                lower.contains("connection cancelled") ->
                if (isEn) "Connection cancelled." else "Đã hủy kết nối."

            lower.contains("đăng nhập thất bại") || lower.contains("lỗi đăng nhập") || lower.contains("sign in failed") ->
                if (isEn) "Sign in failed. Please check your credentials."
                else "Đăng nhập thất bại. Vui lòng kiểm tra lại thông tin."

            lower.contains("kết nối thất bại") || lower.contains("connection failed") ->
                if (isEn) "Connection failed. Please try again." else "Kết nối thất bại. Vui lòng thử lại."

            lower.contains("kết nối tới máy chủ") ||
                lower.contains("unable to reach server") ||
                lower.contains("unable to connect to server") ||
                lower.contains("kết nối mạng") ||
                lower.contains("network error") ->
                if (isEn) "Unable to connect to server. Please check your internet connection."
                else "Không thể kết nối tới máy chủ. Vui lòng kiểm tra kết nối Internet."

            lower.contains("sự cố tạm thời") ||
                lower.contains("temporarily unavailable") ||
                lower.contains("500") || lower.contains("502") || lower.contains("503") ->
                if (isEn) "Server is temporarily unavailable. Please try again later."
                else "Máy chủ đang gặp sự cố tạm thời. Vui lòng thử lại sau."

            trimmed.startsWith("{") || Regex("""HTTP\s+\d{3}|\(\d{3}\s+[A-Za-z]+\)""").containsMatchIn(trimmed) ->
                if (isEn) "Request failed. Please try again." else "Yêu cầu thất bại. Vui lòng thử lại."

            else -> trimmed
        }
    }
}
