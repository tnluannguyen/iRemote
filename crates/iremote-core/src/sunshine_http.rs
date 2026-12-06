use anyhow::{anyhow, bail, Context, Result};
use rand::Rng;
use sha2::{Digest, Sha256};
use std::ffi::CString;
use std::path::PathBuf;
use std::time::Duration;

extern "C" {
    fn ir_generate_client_identity(
        cert_out: *mut u8,
        cert_len: *mut i32,
        key_out: *mut u8,
        key_len: *mut i32,
    ) -> i32;
    fn ir_extract_cert_signature(
        cert_pem: *const u8,
        cert_pem_len: i32,
        sig_out: *mut u8,
        sig_len: *mut i32,
    ) -> i32;
    fn ir_rsa_sign_sha256(
        key_pem: *const u8,
        key_pem_len: i32,
        data: *const u8,
        data_len: i32,
        sig_out: *mut u8,
        sig_len: *mut i32,
    ) -> i32;
    fn ir_rsa_verify_sha256(
        cert_pem: *const u8,
        cert_pem_len: i32,
        data: *const u8,
        data_len: i32,
        sig: *const u8,
        sig_len: i32,
    ) -> i32;
    fn ir_aes128_ecb_crypt(
        encrypt: i32,
        key16: *const u8,
        input: *const u8,
        len: i32,
        output: *mut u8,
    ) -> i32;
    fn ir_https_get_mtls(
        host: *const std::os::raw::c_char,
        port: u16,
        path_and_query: *const std::os::raw::c_char,
        cert_pem: *const u8,
        cert_len: i32,
        key_pem: *const u8,
        key_len: i32,
        body_out: *mut u8,
        body_len: *mut i32,
        timeout_ms: i32,
    ) -> i32;
    pub fn LiGetLaunchUrlQueryParameters() -> *const std::os::raw::c_char;
}

pub struct ClientIdentity {
    pub unique_id: String,
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,
}

fn identity_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("iRemote");
    }
    PathBuf::from(".iremote")
}

pub fn load_or_create_client_identity() -> Result<ClientIdentity> {
    let dir = identity_dir();
    std::fs::create_dir_all(&dir)?;
    let cert_path = dir.join("client_cert.pem");
    let key_path = dir.join("client_key.pem");
    let uid_path = dir.join("client_uniqueid.txt");

    let unique_id = if let Ok(s) = std::fs::read_to_string(&uid_path) {
        let trimmed = s.trim().to_string();
        if trimmed.len() == 16 {
            trimmed
        } else {
            let b: [u8; 8] = rand::random();
            let id = hex::encode(b);
            std::fs::write(&uid_path, &id)?;
            id
        }
    } else {
        let b: [u8; 8] = rand::random();
        let id = hex::encode(b);
        std::fs::write(&uid_path, &id)?;
        id
    };

    if cert_path.exists() && key_path.exists() {
        let cert_pem = std::fs::read(&cert_path)?;
        let key_pem = std::fs::read(&key_path)?;
        if !cert_pem.is_empty() && !key_pem.is_empty() {
            return Ok(ClientIdentity {
                unique_id,
                cert_pem,
                key_pem,
            });
        }
    }

    generate_and_save_client_identity(&dir, &unique_id)
}

fn generate_and_save_client_identity(dir: &PathBuf, unique_id: &str) -> Result<ClientIdentity> {
    std::fs::create_dir_all(dir)?;
    let cert_path = dir.join("client_cert.pem");
    let key_path = dir.join("client_key.pem");
    let mut cert_buf = vec![0u8; 8192];
    let mut key_buf = vec![0u8; 8192];
    let mut cert_len = cert_buf.len() as i32;
    let mut key_len = key_buf.len() as i32;
    let rc = unsafe {
        ir_generate_client_identity(
            cert_buf.as_mut_ptr(),
            &mut cert_len,
            key_buf.as_mut_ptr(),
            &mut key_len,
        )
    };
    if rc != 0 {
        bail!("failed generating client TLS identity (rc={rc})");
    }
    cert_buf.truncate(cert_len as usize);
    key_buf.truncate(key_len as usize);
    std::fs::write(&cert_path, &cert_buf)?;
    std::fs::write(&key_path, &key_buf)?;

    Ok(ClientIdentity {
        unique_id: unique_id.to_string(),
        cert_pem: cert_buf,
        key_pem: key_buf,
    })
}

fn rand_uuid() -> String {
    let b: [u8; 16] = rand::random();
    hex::encode(b)
}

fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_string())
}

fn aes_ecb(encrypt: bool, key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        bail!("aes-128-ecb input must be non-empty multiple of 16 bytes");
    }
    let mut out = vec![0u8; data.len()];
    let rc = unsafe {
        ir_aes128_ecb_crypt(
            if encrypt { 1 } else { 0 },
            key.as_ptr(),
            data.as_ptr(),
            data.len() as i32,
            out.as_mut_ptr(),
        )
    };
    if rc != 0 {
        bail!("aes-128-ecb crypt failed (rc={rc})");
    }
    Ok(out)
}

fn extract_cert_sig(cert_pem: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0u8; 1024];
    let mut len = out.len() as i32;
    let rc = unsafe {
        ir_extract_cert_signature(
            cert_pem.as_ptr(),
            cert_pem.len() as i32,
            out.as_mut_ptr(),
            &mut len,
        )
    };
    if rc != 0 {
        bail!("extract cert signature failed (rc={rc})");
    }
    out.truncate(len as usize);
    Ok(out)
}

fn rsa_sign_sha256(key_pem: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0u8; 1024];
    let mut len = out.len() as i32;
    let rc = unsafe {
        ir_rsa_sign_sha256(
            key_pem.as_ptr(),
            key_pem.len() as i32,
            data.as_ptr(),
            data.len() as i32,
            out.as_mut_ptr(),
            &mut len,
        )
    };
    if rc != 0 {
        bail!("rsa sign failed (rc={rc})");
    }
    out.truncate(len as usize);
    Ok(out)
}

fn rsa_verify_sha256(cert_pem: &[u8], data: &[u8], sig: &[u8]) -> bool {
    unsafe {
        ir_rsa_verify_sha256(
            cert_pem.as_ptr(),
            cert_pem.len() as i32,
            data.as_ptr(),
            data.len() as i32,
            sig.as_ptr(),
            sig.len() as i32,
        ) == 0
    }
}

pub struct HostServerInfo {
    pub app_version: String,
    pub gfe_version: String,
    pub codec_mode_support: i32,
    pub current_game: i32,
    pub paired: bool,
}

pub struct SunshineHttpClient {
    http: reqwest::Client,
    host: String,
    http_port: u16,
    https_port: u16,
    identity: ClientIdentity,
}

impl SunshineHttpClient {
    pub fn new(host: &str, port_offset: u16) -> Result<Self> {
        let identity = load_or_create_client_identity()?;
        // CRITICAL: Disable HTTP keep-alive socket pooling! Sunshine's :47989 HTTP server closes
        // sockets between pairing phases (especially over NetBird/WireGuard & Relay). Reusing a
        // half-closed socket causes "error sending request for url ...serverchallengeresp=..."
        // and leaves orphaned pending pairings on Host.
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(0)
            .build()?;

        Ok(Self {
            http,
            host: host.to_string(),
            http_port: 47989u16.saturating_add(port_offset),
            https_port: 47984u16.saturating_add(port_offset),
            identity,
        })
    }

    fn http_base(&self) -> String {
        format!("http://{}:{}", self.host, self.http_port)
    }

    async fn http_get_fresh(&self, url: &str, timeout: Duration, retry_once: bool) -> Result<(reqwest::StatusCode, String)> {
        let mut last_err = None;
        let attempts = if retry_once { 2 } else { 1 };
        for i in 0..attempts {
            match self
                .http
                .get(url)
                .header(reqwest::header::CONNECTION, "close")
                .timeout(timeout)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    match resp.text().await {
                        Ok(body) => return Ok((status, body)),
                        Err(e) => last_err = Some(anyhow::Error::from(e)),
                    }
                }
                Err(e) => last_err = Some(anyhow::Error::from(e)),
            }
            if i + 1 < attempts {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("HTTP request failed")))
    }

    async fn https_get_text(&self, path_and_query: &str, timeout_ms: i32) -> Result<String> {
        let host = self.host.clone();
        let port = self.https_port;
        let path = path_and_query.to_string();
        let cert_pem = self.identity.cert_pem.clone();
        let key_pem = self.identity.key_pem.clone();

        tokio::task::spawn_blocking(move || -> Result<String> {
            let c_host = CString::new(host.as_str()).context("invalid host")?;
            let c_path = CString::new(path.as_str()).context("invalid path")?;
            let mut body = vec![0u8; 512 * 1024];
            let mut body_len = body.len() as i32;
            let rc = unsafe {
                ir_https_get_mtls(
                    c_host.as_ptr(),
                    port,
                    c_path.as_ptr(),
                    cert_pem.as_ptr(),
                    cert_pem.len() as i32,
                    key_pem.as_ptr(),
                    key_pem.len() as i32,
                    body.as_mut_ptr(),
                    &mut body_len,
                    timeout_ms,
                )
            };
            if rc < 0 {
                bail!("mTLS HTTPS GET {host}:{port} failed (rc={rc})");
            }
            if !(200..300).contains(&rc) {
                bail!("mTLS HTTPS GET {host}:{port} returned HTTP {rc}");
            }
            let n = (body_len.max(0) as usize).min(body.len());
            body.truncate(n);
            Ok(String::from_utf8_lossy(&body).into_owned())
        })
        .await
        .context("mTLS task panicked")?
    }

    pub async fn fetch_server_info(&self) -> Result<HostServerInfo> {
        let uid = &self.identity.unique_id;
        // Try mTLS HTTPS first so Sunshine reports accurate PairStatus=1 for our client cert.
        let https_path = format!("/serverinfo?uniqueid={uid}&uuid={}", rand_uuid());
        let xml = match self.https_get_text(&https_path, 10_000).await {
            Ok(text) if !text.is_empty() => text,
            _ => {
                let http_url = format!(
                    "{}/serverinfo?uniqueid={uid}&uuid={}",
                    self.http_base(),
                    rand_uuid()
                );
                let (_, body) = self
                    .http_get_fresh(&http_url, Duration::from_secs(12), true)
                    .await
                    .context("Không thể kết nối tới nhân iShine trên máy Host")?;
                body
            }
        };

        let app_version = xml_tag(&xml, "appversion").unwrap_or_else(|| "7.1.431.-1".to_string());
        let gfe_version = xml_tag(&xml, "GfeVersion").unwrap_or_else(|| "3.23.0.74".to_string());
        let codec_mode_support = xml_tag(&xml, "ServerCodecModeSupport")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0x0001_0301);
        let current_game = xml_tag(&xml, "currentgame")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0);
        let paired = xml_tag(&xml, "PairStatus").as_deref() == Some("1");

        Ok(HostServerInfo {
            app_version,
            gfe_version,
            codec_mode_support,
            current_game,
            paired,
        })
    }

    /// Execute full 5-phase Sunshine pairing silently; invokes `on_pin_signal(pin)` so parent iRemote.exe
    /// submits the PIN via QUIC Admin RPC (`AutoPairPin`) to iShine automatically.
    /// Clears stale pending pairings proactively before Phase 1. If Phase 5 mTLS verification fails due to
    /// stale/duplicate cert state on Sunshine or a legacy clock-skewed Windows cert, repairs Host cert state,
    /// rotates to a fresh clock-skew-proof (2020..2045) RSA-2048 identity, and retries cleanly.
    pub async fn auto_pair<F>(&mut self, mut on_pin_signal: F) -> Result<()>
    where
        F: FnMut(&str),
    {
        let mut last_err: Option<anyhow::Error> = None;
        for full_attempt in 0..2 {
            // On first attempt, proactively clear any stale pending pairing on Host & cancel any prior PIN poller.
            // On retry (full_attempt == 1), the error handler below already ran __REPAIR_CERTS__ or __CLEAR__.
            if full_attempt == 0 {
                on_pin_signal("__CLEAR__");
                tokio::time::sleep(Duration::from_millis(220)).await;
            }

            match self.auto_pair_once(&mut on_pin_signal).await {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let msg = format!("{err:#}");
                    last_err = Some(err);
                    if full_attempt == 0 {
                        if msg.contains("mTLS") || msg.contains("bước 5") {
                            // Repair duplicate/disabled client cert identities on Host & regenerate fresh
                            // 2020..2045 client cert on Windows to self-heal Sunshine #5696 / clock skew.
                            on_pin_signal("__REPAIR_CERTS__");
                            let dir = identity_dir();
                            if let Ok(fresh) = generate_and_save_client_identity(&dir, &self.identity.unique_id) {
                                self.identity = fresh;
                            }
                            tokio::time::sleep(Duration::from_millis(850)).await;
                        } else {
                            // Reset Sunshine pending state before full retry.
                            on_pin_signal("__CLEAR__");
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("Ghép đôi tự động thất bại")))
    }

    async fn auto_pair_once<F>(&self, on_pin_signal: &mut F) -> Result<()>
    where
        F: FnMut(&str),
    {
        let uid = &self.identity.unique_id;
        let client_cert_hex = hex::encode(&self.identity.cert_pem);

        let mut aes_key = [0u8; 16];
        let mut p1_xml = String::new();
        for attempt in 0..2 {
            let pin = format!("{:04}", rand::thread_rng().gen_range(0..10_000u32));
            let salt: [u8; 16] = rand::random();
            let salt_hex = hex::encode(salt);

            let mut h = Sha256::new();
            h.update(salt);
            h.update(pin.as_bytes());
            let key_digest = h.finalize();
            aes_key.copy_from_slice(&key_digest[0..16]);

            // Notify parent iRemote.exe to submit PIN over QUIC Admin RPC while Phase 1 waits on Host.
            on_pin_signal(&pin);

            let p1_url = format!(
                "{}/pair?uniqueid={uid}&uuid={}&devicename=iRemote&updateState=1&phrase=getservercert&salt={salt_hex}&clientcert={client_cert_hex}",
                self.http_base(),
                rand_uuid()
            );
            let (p1_status, body) = self
                .http_get_fresh(&p1_url, Duration::from_secs(25), false)
                .await
                .context("Ghép đôi bước 1 thất bại")?;
            p1_xml = body;

            if xml_tag(&p1_xml, "paired").as_deref() == Some("1") {
                break;
            }
            if attempt == 0
                && (p1_status == reqwest::StatusCode::CONFLICT || p1_xml.contains("409"))
            {
                // Clear stale pending pairing session on Host and retry Phase 1 cleanly.
                on_pin_signal("__CLEAR__");
                tokio::time::sleep(Duration::from_millis(750)).await;
                continue;
            }
            bail!("Máy Host từ chối ghép đôi tự động (bước 1): {p1_xml}");
        }

        if xml_tag(&p1_xml, "paired").as_deref() != Some("1") {
            bail!("Máy Host từ chối ghép đôi tự động (bước 1)");
        }
        let plaincert_hex = xml_tag(&p1_xml, "plaincert")
            .ok_or_else(|| anyhow!("Thiếu plaincert từ máy Host"))?;
        let server_cert_pem = hex::decode(&plaincert_hex)?;
        let server_cert_sig = extract_cert_sig(&server_cert_pem)?;
        let client_cert_sig = extract_cert_sig(&self.identity.cert_pem)?;

        // Phase 2: Client challenge (fresh non-pooled HTTP socket with 1 transport retry)
        let client_challenge: [u8; 16] = rand::random();
        let enc_challenge = aes_ecb(true, &aes_key, &client_challenge)?;
        let p2_url = format!(
            "{}/pair?uniqueid={uid}&uuid={}&devicename=iRemote&updateState=1&clientchallenge={}",
            self.http_base(),
            rand_uuid(),
            hex::encode(&enc_challenge)
        );
        let (_, p2_xml) = self
            .http_get_fresh(&p2_url, Duration::from_secs(20), true)
            .await
            .context("Ghép đôi bước 2 thất bại")?;
        if xml_tag(&p2_xml, "paired").as_deref() != Some("1") {
            bail!("Ghép đôi bước 2 thất bại");
        }
        let enc_resp = hex::decode(
            xml_tag(&p2_xml, "challengeresponse")
                .ok_or_else(|| anyhow!("Thiếu challengeresponse"))?,
        )?;
        let dec_resp = aes_ecb(false, &aes_key, &enc_resp)?;
        if dec_resp.len() < 48 {
            bail!("Phản hồi thử thách từ Host không hợp lệ");
        }
        let server_resp_hash = &dec_resp[0..32];
        let server_challenge = &dec_resp[32..48];

        // Phase 3: Server challenge response
        let client_secret: [u8; 16] = rand::random();
        let mut ch_hash = Sha256::new();
        ch_hash.update(server_challenge);
        ch_hash.update(&client_cert_sig);
        ch_hash.update(client_secret);
        let client_hash = ch_hash.finalize();
        let enc_client_hash = aes_ecb(true, &aes_key, &client_hash)?;

        let p3_url = format!(
            "{}/pair?uniqueid={uid}&uuid={}&devicename=iRemote&updateState=1&serverchallengeresp={}",
            self.http_base(),
            rand_uuid(),
            hex::encode(&enc_client_hash)
        );
        let (_, p3_xml) = self
            .http_get_fresh(&p3_url, Duration::from_secs(20), true)
            .await
            .context("Ghép đôi bước 3 thất bại")?;
        if xml_tag(&p3_xml, "paired").as_deref() != Some("1") {
            bail!("Ghép đôi bước 3 thất bại");
        }
        let pairing_secret = hex::decode(
            xml_tag(&p3_xml, "pairingsecret").ok_or_else(|| anyhow!("Thiếu pairingsecret"))?,
        )?;
        if pairing_secret.len() <= 16 {
            bail!("pairingsecret quá ngắn");
        }
        let server_secret = &pairing_secret[0..16];
        let server_sig = &pairing_secret[16..];

        // Verify server_secret signature & server_resp_hash
        if !rsa_verify_sha256(&server_cert_pem, server_secret, server_sig) {
            bail!("Xác thực chữ ký máy Host thất bại");
        }
        let mut expected_srv_hash = Sha256::new();
        expected_srv_hash.update(client_challenge);
        expected_srv_hash.update(&server_cert_sig);
        expected_srv_hash.update(server_secret);
        if expected_srv_hash.finalize().as_slice() != server_resp_hash {
            bail!("Mã PIN ghép đôi không khớp");
        }

        // Phase 4: Client pairing secret
        let client_sig = rsa_sign_sha256(&self.identity.key_pem, &client_secret)?;
        let mut client_pairing_secret = Vec::with_capacity(16 + client_sig.len());
        client_pairing_secret.extend_from_slice(&client_secret);
        client_pairing_secret.extend_from_slice(&client_sig);

        let p4_url = format!(
            "{}/pair?uniqueid={uid}&uuid={}&devicename=iRemote&updateState=1&clientpairingsecret={}",
            self.http_base(),
            rand_uuid(),
            hex::encode(&client_pairing_secret)
        );
        let (_, p4_xml) = self
            .http_get_fresh(&p4_url, Duration::from_secs(20), true)
            .await
            .context("Ghép đôi bước 4 thất bại")?;
        if xml_tag(&p4_xml, "paired").as_deref() != Some("1") {
            bail!("Ghép đôi bước 4 thất bại");
        }

        // Phase 5: Final mTLS pairchallenge over HTTPS (native OpenSSL libssl)
        let p5_path = format!(
            "/pair?uniqueid={uid}&uuid={}&devicename=iRemote&updateState=1&phrase=pairchallenge",
            rand_uuid()
        );
        let p5_xml = self
            .https_get_text(&p5_path, 20_000)
            .await
            .context("Xác thực chứng chỉ mTLS (bước 5) thất bại")?;
        if xml_tag(&p5_xml, "paired").as_deref() != Some("1") {
            bail!("Xác thực chứng chỉ mTLS (bước 5) thất bại");
        }

        Ok(())
    }

    pub async fn find_desktop_app_id(&self) -> Result<i32> {
        let uid = &self.identity.unique_id;
        let path = format!("/applist?uniqueid={uid}&uuid={}", rand_uuid());
        let xml = self
            .https_get_text(&path, 15_000)
            .await
            .context("Không thể lấy danh sách ứng dụng từ máy Host")?;
        // Parse <App>...<AppTitle>Desktop</AppTitle>...<ID>...</ID>...</App>
        let mut first_id: Option<i32> = None;
        for chunk in xml.split("<App>").skip(1) {
            let end = chunk.find("</App>").unwrap_or(chunk.len());
            let body = &chunk[..end];
            let title = xml_tag(body, "AppTitle").unwrap_or_default();
            if let Some(id) = xml_tag(body, "ID").and_then(|s| s.parse::<i32>().ok()) {
                if first_id.is_none() {
                    first_id = Some(id);
                }
                if title.eq_ignore_ascii_case("Desktop") {
                    return Ok(id);
                }
            }
        }
        first_id.ok_or_else(|| anyhow!("Không tìm thấy ứng dụng Desktop trên máy Host"))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn launch_or_resume(
        &self,
        app_id: i32,
        current_game: i32,
        width: i32,
        height: i32,
        fps: i32,
        surround_audio_info: i32,
        ri_key: &[u8; 16],
        ri_key_id: u32,
        port_offset: u16,
    ) -> Result<String> {
        let uid = &self.identity.unique_id;
        // If another app is currently running on Host, cancel it before launching Desktop.
        if current_game != 0 && current_game != app_id {
            self.cancel_session().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let verb = if current_game == app_id { "resume" } else { "launch" };
        let extra = unsafe {
            let ptr = LiGetLaunchUrlQueryParameters();
            if ptr.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };
        let path = format!(
            "/{verb}?uniqueid={uid}&uuid={}&appid={app_id}&mode={width}x{height}x{fps}&additionalStates=1&sops=0&rikey={}&rikeyid={ri_key_id}&localAudioPlayMode=0&surroundAudioInfo={surround_audio_info}&gcmap=0{extra}",
            rand_uuid(),
            hex::encode(ri_key)
        );
        let mut last_err = None;
        let mut xml = String::new();
        for attempt in 0..2 {
            let started = std::time::Instant::now();
            match self.https_get_text(&path, 30_000).await {
                Ok(resp) => {
                    xml = resp;
                    last_err = None;
                    break;
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    // Only retry a fast HTTP 503 (e.g. Host still finishing previous session teardown
                    // or display switch); avoid doubling a slow 12s+ encoder-probe failure.
                    let transient_503 =
                        msg.contains("HTTP 503") && started.elapsed() < Duration::from_secs(4);
                    if attempt == 0 && transient_503 {
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        continue;
                    }
                    last_err = Some(err);
                    break;
                }
            }
        }
        if let Some(err) = last_err {
            let msg = format!("{err:#}");
            if msg.contains("HTTP 503") {
                bail!("Máy Host chưa sẵn sàng màn hình hoặc bộ mã hóa (HTTP 503). Vui lòng thử kết nối lại.");
            }
            return Err(err).context("Yêu cầu khởi tạo phiên phát hình thất bại");
        }

        // Check Sunshine XML status_code attribute (Sunshine returns HTTP 200 even on XML errors!).
        if let Some(code_str) = xml_attr(&xml, "status_code") {
            if code_str != "200" {
                let status_msg = xml_attr(&xml, "status_message")
                    .unwrap_or_else(|| format!("status_code={code_str}"));
                bail!("Máy Host từ chối khởi tạo phiên ({code_str}): {status_msg}");
            }
        }
        let ok_tag = if verb == "resume" {
            xml_tag(&xml, "resume")
        } else {
            xml_tag(&xml, "gamesession")
        };
        if ok_tag.as_deref() == Some("0") {
            let status_msg = xml_attr(&xml, "status_message").unwrap_or_default();
            bail!("Máy Host không thể khởi tạo phiên phát hình: {status_msg}");
        }

        let mut rtsp = xml_tag(&xml, "sessionUrl0")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("rtsp://{}:48010", self.host));

        // If using a dynamic loopback port offset, reliably shift the RTSP port (even when omitted).
        if port_offset > 0 {
            rtsp = apply_rtsp_port_offset(&rtsp, port_offset);
        }
        Ok(rtsp)
    }

    pub async fn cancel_session(&self) {
        let uid = &self.identity.unique_id;
        let path = format!("/cancel?uniqueid={uid}&uuid={}", rand_uuid());
        let _ = self.https_get_text(&path, 5_000).await;
    }
}

fn xml_attr(xml: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = xml.find(&needle)? + needle.len();
    let end = xml[start..].find('"')?;
    Some(xml[start..start + end].to_string())
}

fn apply_rtsp_port_offset(rtsp: &str, offset: u16) -> String {
    let Some(scheme_end) = rtsp.find("://") else {
        return rtsp.to_string();
    };
    let after_scheme = scheme_end + 3;
    let authority_end = rtsp[after_scheme..]
        .find('/')
        .map(|i| after_scheme + i)
        .unwrap_or(rtsp.len());
    let authority = &rtsp[after_scheme..authority_end];
    let (host_part, base_port) = if let Some(bracket_end) = authority.rfind(']') {
        if let Some(p_str) = authority[bracket_end + 1..].strip_prefix(':') {
            (&authority[..=bracket_end], p_str.parse::<u16>().unwrap_or(48010))
        } else {
            (authority, 48010u16)
        }
    } else if let Some(colon) = authority.rfind(':') {
        (
            &authority[..colon],
            authority[colon + 1..].parse::<u16>().unwrap_or(48010),
        )
    } else {
        (authority, 48010u16)
    };
    let shifted = base_port.saturating_add(offset);
    format!(
        "{}{}:{}{}",
        &rtsp[..after_scheme],
        host_part,
        shifted,
        &rtsp[authority_end..]
    )
}
