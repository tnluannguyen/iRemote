# iRemote & iShine

![License](https://img.shields.io/badge/License-GPL--3.0-blue?style=flat)
![Host](https://img.shields.io/badge/Host-Windows%20x64-0078D6?style=flat)
![Clients](https://img.shields.io/badge/Clients-Windows%20%7C%20Android-3DDC84?style=flat)
![Stack](https://img.shields.io/badge/Stack-Rust%20%C2%B7%20Tauri%20v2%20%C2%B7%20Compose-orange?style=flat)

[English](README.md) | **Tiếng Việt**

Hệ thống điều khiển máy tính từ xa và stream game độ trễ thấp mã nguồn mở, xây dựng trên **Sunshine / Moonlight**, **Rust + `iroh` (QUIC P2P & Fail-Closed Relay)**, **Tauri v2** và **Jetpack Compose**.

- **`iShine` (Windows Host):** Quản lý `ishine-host.exe` (Sunshine), màn hình ảo `MttVDD`, âm thanh ảo, bảo vệ con trỏ chuột và tunnel `iroh`.
- **`iRemote` (Windows & Android Client):** Giải mã phần cứng Zero-Copy (`D3D11VA` / `MediaCodec`), SDR 8/10-bit & HDR10, chuột desktop + Game Mode Raw Input và đồng bộ Clipboard 2 chiều.
- **`iremote-id` + `iroh-relay` (Self-Hosted Server):** Máy chủ định danh & xác thực tùy chọn (Device ID 9 số, Argon2id, 2FA TOTP, JWT) đi kèm relay QUIC/HTTPS cơ chế **Fail-Closed**.

| `iRemote` Client (Trang chủ Light / Cài đặt Dark) | `iShine` Host (Trang chủ Dark / Cài đặt Light) |
| :---: | :---: |
| ![iRemote Client (Light)](docs/screenshots/iremote-client-light.png) | ![iShine Host (Dark)](docs/screenshots/ishine-host-dark.png) |
| ![iRemote Settings (Dark)](docs/screenshots/iremote-settings-dark.png) | ![iShine Settings (Light)](docs/screenshots/ishine-settings-light.png) |

## Tính năng chính

- **Chế độ Standalone LAN / Mesh (không cần server):** Chạy trực tiếp trong mạng LAN hoặc Mesh VPN (NetBird, Tailscale, ZeroTier, WireGuard) qua `47995/TCP` + `47996/UDP` khi tắt Relay.
- **QUIC P2P & Multi-Server Relay Failover:** Ưu tiên kết nối trực tiếp LAN/Mesh trước, sau đó đục lỗ QUIC P2P (`7842/UDP`), cuối cùng mới qua `iroh-relay` theo thứ tự `[Primary → Backup #1 → #2 ...]`.
- **Không mở cổng Sunshine:** Các cổng Sunshine (`47984`–`48010`) luôn chạy nội bộ sau `iremote-tunnel`; VPS tự host chỉ cần mở `7842/UDP` và HTTPS.
- **Xác thực 0 mật khẩu cho thiết bị cùng tài khoản:** Các máy đăng nhập cùng tài khoản tự xác thực trên LAN/Mesh bằng HMAC-SHA256 (`account_lan_secret`); kết nối ngoài tài khoản dùng mật khẩu cố định hoặc tạm thời.
- **Màn hình ảo & quản lý đa GPU:** Tự động bật/tắt `MttVDD` (`SDR` 8/10-bit & `HDR10`), chọn GPU thủ công trên máy nhiều GPU chống nhảy sang iGPU, kèm nút gom cửa sổ / cứu cửa sổ trôi ngoài màn hình.
- **Làm việc & chơi game trong cùng một phiên:** Chuyển nóng Game Mode `0 ms` (`Left Alt + G`) giữa chuột tuyệt đối và Raw Input `1000 Hz` + tay cầm; thoát nhanh (`Left Alt + Q`).
- **2 hồ sơ mã hóa & giải mã phần cứng:** Host hỗ trợ `Độ trễ thấp` / `Sắc nét` (NVENC, AMF, QSV); Windows dùng `D3D11VA` Zero-Copy + bộ lọc Catmull-Rom 16-tap; Android dùng `MediaCodec` (1 tệp APK Universal cho `arm64-v8a`, `armeabi-v7a`, `x86_64`).
- **Bảo mật cục bộ & máy chủ:** Mật khẩu/token lưu cục bộ được mã hóa bằng Windows DPAPI / Android Keystore; `iremote-id` tắt đăng ký công khai và kiểm duyệt `iroh-relay` qua `/internal/verify-relay` (chống Open Relay).

## Cấu trúc mã nguồn

```text
.
├── Cargo.toml                  # Rust workspace root
├── LICENSE                     # GNU GPL-3.0
├── SECURITY.md                 # Chính sách báo cáo lỗ hổng bảo mật
├── THIRD_PARTY_NOTICES.txt     # Bản quyền các thành phần mã nguồn mở
├── crates/
│   ├── iremote-proto/          # Giao thức dùng chung (Auth, Device ID, Grant, Tunnel frames)
│   ├── iremote-tunnel/         # Mạng iroh/quinn, failover, standalone LAN/Mesh, Sunshine/VDD/window_mgr
│   ├── iremote-core/           # Engine stream Windows (Rust + C + SDL3 + D3D11VA + HDR10 + Raw Input)
│   ├── iremote-android-jni/    # Cầu nối Rust JNI cho Android (libiremote_android.so)
│   └── vdd-ctl/                # Điều khiển MttVDD, CCD topology, chọn GPU & --engine-service
├── apps/
│   ├── iremote-desktop/        # Giao diện Tauri v2 + React (src-tauri: Client | src-host-tauri: Host)
│   ├── iremote-android/        # Ứng dụng Android (Kotlin + Jetpack Compose + MediaCodec)
│   └── iremote-setup/          # Bộ cài đặt / gỡ cài đặt Windows x64 tự đóng gói
├── server/
│   ├── iremote-id/             # Control plane & auth server (axum + SQLite + Argon2id + TOTP)
│   └── deploy/                 # Dockerfile, docker-compose.yml, .env.example, relay.toml.template
├── scripts/
│   ├── package-v120.ps1        # Script build & đóng gói bộ cài Windows x64
│   └── build-android.ps1       # Script cross-compile JNI 3 ABI & đóng gói Universal APK
└── vendor/
    └── moonlight-common-c/     # Lõi giao thức Moonlight
```

## Tự thiết lập Máy chủ Relay (`iremote-id` + `iroh-relay`)

Chỉ cần thiết khi bạn muốn kết nối từ xa qua Internet bằng Device ID 9 số và tài khoản 2FA. Chạy được trên mọi VPS Linux AMD64 hoặc ARM64 (`>= 512 MB` RAM) có Docker.

### 1. Firewall & DNS
- **Mở cổng:** `80/TCP`, `443/TCP` (cho Reverse Proxy HTTPS) và **`7842/UDP`** (QUIC Address Discovery của `iroh-relay`). Không mở `47984`–`48010`.
- **Bản ghi DNS:**
  - `id.example.com` → IP VPS (có thể bật proxy Cloudflare).
  - `relay.example.com` → IP VPS (**bắt buộc DNS-Only / tắt proxy** để `7842/UDP` và WebSockets đi thẳng tới VPS).

### 2. Reverse Proxy
Trỏ 2 tên miền tới các container trong mạng `iremote-net`:
- `id.example.com` → `http://iremote-id:8080` (bật HTTPS; chặn đường dẫn `/internal/` từ bên ngoài).
- `relay.example.com` → `https://iremote-relay:3443` (dùng chứng chỉ **Let's Encrypt** hợp lệ và mount chung vào `/certs` cho QUIC `7842/UDP`, bật WebSockets, tắt buffering).

<details>
<summary>Mẫu cấu hình Nginx</summary>

```nginx
# id.example.com
location ^~ /internal/ { deny all; return 403; }
location / {
    proxy_pass http://iremote-id:8080;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
}

# relay.example.com
proxy_http_version 1.1;
proxy_set_header Upgrade $http_upgrade;
proxy_set_header Connection "upgrade";
proxy_read_timeout 86400s;
proxy_send_timeout 86400s;
proxy_buffering off;
```

</details>

### 3. Build, cấu hình & khởi chạy
```bash
git clone https://github.com/tnluannguyen/iRemote.git iremote && cd iremote
docker build -f server/deploy/Dockerfile -t iremote-id:latest .

cd server/deploy
cp .env.example .env
cp relay.toml.template relay.toml
mkdir -p ./data ./certs && sudo chown 65532:65532 ./data
```

1. Trong `.env`: điền `IREMOTE_JWT_SECRET` (`>= 32` ký tự ngẫu nhiên), `IREMOTE_RELAY_WEBHOOK_TOKEN` (`>= 24` ký tự ngẫu nhiên), `IREMOTE_RELAY_URL=https://relay.example.com`, và chỉnh `IREMOTE_CERTS_DIR` nếu thư mục cert nằm chỗ khác.
2. Trong `relay.toml`: đặt `hostname = "relay.example.com"` và trỏ `manual_cert_path` / `manual_key_path` đúng tới `fullchain.pem` và `privkey.pem` dưới `/certs`.
3. Tạo tài khoản và bật stack:
   ```bash
   docker run --rm --user 65532:65532 -v "$(pwd)/data:/data" iremote-id:latest \
     create-user --username admin --password '<MAT_KHAU_TOI_THIEU_10_KY_TU>' --enable-totp
   docker compose up -d
   curl -fsS https://id.example.com/healthz
   ```
4. Trên `iShine` và `iRemote` (**Cài đặt → Relay Server**), bật Relay Server, nhập `https://id.example.com` (có thể thêm máy chủ dự phòng bằng nút `+`) và đăng nhập.

## Tự biên dịch từ mã nguồn

### Windows (`iShine` & `iRemote`)
Yêu cầu Rust (stable), Visual Studio Build Tools (MSVC + Windows SDK) và Node.js 20+.  
Các gói nhị phân bên thứ ba được loại khỏi Git qua `.gitignore`; tải bản phát hành chính thức đặt vào `vendor/` trước khi đóng gói:
- `vendor/sunshine/` ([LizardByte/Sunshine](https://github.com/LizardByte/Sunshine/releases))
- `vendor/media-core/` & `vendor/media-core-dev/` (SDL3, FFmpeg, dav1d, Opus, OpenSSL)
- `vendor/vdd/` ([MttVDD](https://github.com/itsmikethetech/Virtual-Display-Driver/releases))
- `vendor/vigembus/` ([ViGEmBus](https://github.com/nefarius/ViGEmBus/releases))
- `vendor/webview2/` (Edge WebView2 Bootstrapper)

```powershell
cd apps\iremote-desktop; npm install; cd ..\..
.\scripts\package-v120.ps1              # hoặc -HostOnly / -ClientOnly
```

### Android (`Universal APK`)
Yêu cầu Android SDK (API 35), NDK r26+, JDK 17, `cargo-ndk` và các target Rust (`aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`).

```powershell
keytool -genkeypair -v -keystore apps\iremote-android\iremote-release.jks -alias iremote -keyalg RSA -keysize 4096 -validity 10000
copy apps\iremote-android\keystore.properties.example apps\iremote-android\keystore.properties
# Tùy chọn: ghim SHA-256 chữ ký (64 ký tự hex viết thường) để bật kiểm tra E-SEC1
$env:IREMOTE_APK_CERT_SHA256 = "<sha256_hex>"
.\scripts\build-android.ps1
```

## Ghi chú

- **Phần cứng đã kiểm thử:**
  - Host: Windows 11 x64 (`NVIDIA GeForce RTX 3070 Ti` + `Intel UHD Graphics 770`)
  - Windows client: Windows 10 x64 (`Intel UHD Graphics`)
  - Android client: `Samsung Galaxy Tab S10+`, `Samsung Galaxy S24 Ultra`
  - Self-hosted server: VPS Linux ARM64 và thiết bị ARMv7 (`armv7l`)
- **Phát triển có hỗ trợ AI:** Mã nguồn được viết với sự hỗ trợ của AI, sau đó kiểm thử và sửa lỗi trực tiếp trên các thiết bị nêu trên. Rất hoan nghênh mọi góp ý và PR.
- **Báo lỗi & Bảo mật:** Báo lỗi qua tab **Issues**, kèm cấu hình phần cứng/OS và thông số stream cụ thể (nhớ xóa IP, domain, token khỏi log). Với lỗ hổng bảo mật, xem [SECURITY.md](SECURITY.md).
- **Ủng hộ:** Nếu thấy dự án hữu ích, bạn có thể ủng hộ qua [GitHub Sponsors](https://github.com/sponsors/tnluannguyen).

## Giấy phép

Phát hành theo **[GNU GPL-3.0](LICENSE)**. Xem danh sách thành phần mã nguồn mở bên thứ ba tại [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).
