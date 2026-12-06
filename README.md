# iRemote & iShine

![License](https://img.shields.io/badge/License-GPL--3.0-blue?style=flat)
![Host](https://img.shields.io/badge/Host-Windows%20x64-0078D6?style=flat)
![Clients](https://img.shields.io/badge/Clients-Windows%20%7C%20Android-3DDC84?style=flat)
![Stack](https://img.shields.io/badge/Stack-Rust%20%C2%B7%20Tauri%20v2%20%C2%B7%20Compose-orange?style=flat)

**English** | [Tiếng Việt](README.vi.md)

Low-latency remote desktop and game streaming suite built on **Sunshine / Moonlight**, **Rust + `iroh` (QUIC P2P & Fail-Closed Relay)**, **Tauri v2**, and **Jetpack Compose**.

- **`iShine` (Windows Host):** Manages `ishine-host.exe` (Sunshine), `MttVDD` virtual display, virtual audio, cursor guard, and the `iroh` tunnel.
- **`iRemote` (Windows & Android Client):** Zero-Copy hardware decoding (`D3D11VA` / `MediaCodec`), 8/10-bit SDR & HDR10, desktop mouse + Game Mode Raw Input, and two-way clipboard.
- **`iremote-id` + `iroh-relay` (Self-Hosted Server):** Optional control plane (9-digit Device ID, Argon2id, 2FA TOTP, JWT) and fail-closed QUIC/HTTPS relay.

| `iRemote` Client (Light Home / Dark Settings) | `iShine` Host (Dark Home / Light Settings) |
| :---: | :---: |
| ![iRemote Client (Light)](docs/screenshots/iremote-client-light.png) | ![iShine Host (Dark)](docs/screenshots/ishine-host-dark.png) |
| ![iRemote Settings (Dark)](docs/screenshots/iremote-settings-dark.png) | ![iShine Settings (Light)](docs/screenshots/ishine-settings-light.png) |

## Features

- **Serverless LAN / Mesh Mode:** Works out of the box over LAN or Mesh VPNs (NetBird, Tailscale, ZeroTier, WireGuard) via `47995/TCP` + `47996/UDP` with Relay disabled.
- **QUIC P2P & Multi-Server Relay Failover:** Tries direct LAN/Mesh first, then QUIC P2P hole-punching (`7842/UDP`), then `iroh-relay` across `[Primary → Backup #1 → #2 ...]`.
- **No Exposed Sunshine Ports:** Sunshine (`47984`–`48010`) stays bound locally behind `iremote-tunnel`; only `7842/UDP` and HTTPS are exposed on a self-hosted VPS.
- **Zero-Password Same-Account Auth:** Devices signed into the same account authenticate over LAN/Mesh via HMAC-SHA256 (`account_lan_secret`); external connections use permanent or one-time passwords.
- **Virtual Display & Multi-GPU Control:** Automated `MttVDD` (`SDR` 8/10-bit & `HDR10`), explicit GPU selection on multi-GPU hosts/clients, and one-click window gathering / off-screen recovery.
- **Desktop + Gaming in One Session:** `0 ms` Game Mode toggle (`Left Alt + G`) between absolute desktop cursor and `1000 Hz` Raw Input + Gamepad; quick exit (`Left Alt + Q`).
- **Dual Encode Profiles & Hardware Decode:** `Low Latency` / `Sharp` host presets (NVENC, AMF, QSV); Windows `D3D11VA` Zero-Copy + Catmull-Rom 16-tap scaling; Android `MediaCodec` Universal APK (`arm64-v8a`, `armeabi-v7a`, `x86_64`).
- **Local & Server Security:** Credentials encrypted with Windows DPAPI / Android Keystore; `iremote-id` disables public registration and enforces fail-closed `/internal/verify-relay` checks on `iroh-relay`.

## Source Layout

```text
.
├── Cargo.toml                  # Rust workspace root
├── LICENSE                     # GNU GPL-3.0
├── SECURITY.md                 # Vulnerability reporting policy
├── THIRD_PARTY_NOTICES.txt     # Upstream open-source licenses
├── crates/
│   ├── iremote-proto/          # Shared auth, Device ID, grant, and tunnel types
│   ├── iremote-tunnel/         # iroh/quinn transport, failover, standalone LAN/Mesh, Sunshine/VDD/window_mgr
│   ├── iremote-core/           # Windows streaming engine (Rust + C + SDL3 + D3D11VA + HDR10 + Raw Input)
│   ├── iremote-android-jni/    # Native Rust JNI bridge for Android (libiremote_android.so)
│   └── vdd-ctl/                # MttVDD, CCD topology, GPU selector & --engine-service wrapper
├── apps/
│   ├── iremote-desktop/        # Tauri v2 + React UI (src-tauri: Client | src-host-tauri: Host)
│   ├── iremote-android/        # Android client (Kotlin + Jetpack Compose + MediaCodec)
│   └── iremote-setup/          # Windows x64 self-extracting installer/uninstaller
├── server/
│   ├── iremote-id/             # Control plane & auth server (axum + SQLite + Argon2id + TOTP)
│   └── deploy/                 # Dockerfile, docker-compose.yml, .env.example, relay.toml.template
├── scripts/
│   ├── package-v120.ps1        # Build & package Windows x64 installers
│   └── build-android.ps1       # Cross-compile 3-ABI JNI & build Universal APK
└── vendor/
    └── moonlight-common-c/     # Moonlight protocol core
```

## Self-Hosting the Relay Server (`iremote-id` + `iroh-relay`)

Only needed if you want to connect over the Internet via 9-digit Device IDs and 2FA accounts. Works on any AMD64 or ARM64 Linux VPS (`>= 512 MB` RAM) with Docker.

### 1. Firewall & DNS
- **Open ports:** `80/TCP`, `443/TCP` (HTTPS reverse proxy), and **`7842/UDP`** (`iroh-relay` QUIC Address Discovery). Do not open `47984`–`48010`.
- **DNS records:**
  - `id.example.com` → VPS IP (reverse proxy may be used, e.g., Cloudflare proxy).
  - `relay.example.com` → VPS IP (**DNS-Only / unproxied** so `7842/UDP` and WebSockets reach the VPS directly).

### 2. Reverse Proxy
Forward both domains to containers on `iremote-net`:
- `id.example.com` → `http://iremote-id:8080` (enable HTTPS; block `/internal/` from public access).
- `relay.example.com` → `https://iremote-relay:3443` (valid **Let's Encrypt** cert mounted into `/certs` for QUIC `7842/UDP`, WebSockets enabled, buffering off).

<details>
<summary>Example Nginx blocks</summary>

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

### 3. Build, Configure & Run
```bash
git clone https://github.com/tnluannguyen/iRemote.git iremote && cd iremote
docker build -f server/deploy/Dockerfile -t iremote-id:latest .

cd server/deploy
cp .env.example .env
cp relay.toml.template relay.toml
mkdir -p ./data ./certs && sudo chown 65532:65532 ./data
```

1. In `.env`: set `IREMOTE_JWT_SECRET` (`>= 32` random chars), `IREMOTE_RELAY_WEBHOOK_TOKEN` (`>= 24` random chars), `IREMOTE_RELAY_URL=https://relay.example.com`, and `IREMOTE_CERTS_DIR` if your certs live outside `./certs`.
2. In `relay.toml`: set `hostname = "relay.example.com"` and point `manual_cert_path` / `manual_key_path` to your `fullchain.pem` and `privkey.pem` under `/certs`.
3. Create your account and start the stack:
   ```bash
   docker run --rm --user 65532:65532 -v "$(pwd)/data:/data" iremote-id:latest \
     create-user --username admin --password '<MIN_10_CHAR_PASSWORD>' --enable-totp
   docker compose up -d
   curl -fsS https://id.example.com/healthz
   ```
4. In `iShine` and `iRemote` (**Settings → Relay Server**), enable Relay Server, enter `https://id.example.com` (and optional backup servers with `+`), and sign in.

## Building from Source

### Windows (`iShine` & `iRemote`)
Requires Rust (stable), Visual Studio Build Tools (MSVC + Windows SDK), and Node.js 20+.  
Third-party binaries are excluded from Git via `.gitignore`; place official upstream packages in `vendor/` before running the packager:
- `vendor/sunshine/` ([LizardByte/Sunshine](https://github.com/LizardByte/Sunshine/releases))
- `vendor/media-core/` & `vendor/media-core-dev/` (SDL3, FFmpeg, dav1d, Opus, OpenSSL)
- `vendor/vdd/` ([MttVDD](https://github.com/itsmikethetech/Virtual-Display-Driver/releases))
- `vendor/vigembus/` ([ViGEmBus](https://github.com/nefarius/ViGEmBus/releases))
- `vendor/webview2/` (Edge WebView2 Bootstrapper)

```powershell
cd apps\iremote-desktop; npm install; cd ..\..
.\scripts\package-v120.ps1              # or -HostOnly / -ClientOnly
```

### Android (`Universal APK`)
Requires Android SDK (API 35), NDK r26+, JDK 17, `cargo-ndk`, and Rust targets (`aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`).

```powershell
keytool -genkeypair -v -keystore apps\iremote-android\iremote-release.jks -alias iremote -keyalg RSA -keysize 4096 -validity 10000
copy apps\iremote-android\keystore.properties.example apps\iremote-android\keystore.properties
# Optional: pin release signing cert SHA-256 (64 lowercase hex chars) for E-SEC1 check
$env:IREMOTE_APK_CERT_SHA256 = "<sha256_hex>"
.\scripts\build-android.ps1
```

## Notes

- **Tested hardware:**
  - Host: Windows 11 x64 (`NVIDIA GeForce RTX 3070 Ti` + `Intel UHD Graphics 770`)
  - Windows client: Windows 10 x64 (`Intel UHD Graphics`)
  - Android client: `Samsung Galaxy Tab S10+`, `Samsung Galaxy S24 Ultra`
  - Self-hosted server: ARM64 Linux VPS and ARMv7 (`armv7l`) device
- **AI-assisted development:** Written with AI coding assistance, then tested and debugged on the hardware above. Reviews and PRs are welcome.
- **Bugs & security:** Report bugs in **Issues** and include your hardware/OS specs and stream settings (strip IPs, domains, and tokens from logs first). For security vulnerabilities, see [SECURITY.md](SECURITY.md).
- **Support:** If you find this project useful, you can sponsor development at [GitHub Sponsors](https://github.com/sponsors/tnluannguyen).

## License

Licensed under **[GNU GPL-3.0](LICENSE)**. See [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt) for third-party open-source components and licenses.
