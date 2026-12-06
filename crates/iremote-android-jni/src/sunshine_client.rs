//! Pure-Rust Sunshine HTTP + mTLS HTTPS client & Zero-PIN 5-phase pairing
//! using `rsa`, `rcgen`, `x509-parser`, `aes`, and `tokio-rustls` (ring) — zero OpenSSL.

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Block};
use anyhow::{anyhow, bail, Context, Result};
use rand::Rng;
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, LineEnding};
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::{RsaPrivateKey, RsaPublicKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

extern "C" {
    pub fn LiGetLaunchUrlQueryParameters() -> *const std::os::raw::c_char;
}

pub struct ClientIdentity {
    pub unique_id: String,
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,
}

/// Custom TLS verifier for Sunshine's local/self-signed GameStream HTTPS certificate (port 47984).
/// Server identity is already authenticated cryptographically by the iroh/HMAC SessionGrant + pairing cert.
#[derive(Debug)]
struct SunshineSelfSignedVerifier;

impl ServerCertVerifier for SunshineSelfSignedVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ED25519,
        ]
    }
}

pub fn load_or_create_client_identity(data_dir: &Path) -> Result<ClientIdentity> {
    std::fs::create_dir_all(data_dir)?;
    let cert_path = data_dir.join("client_cert.pem");
    let key_path = data_dir.join("client_key.pem");
    let uid_path = data_dir.join("client_uniqueid.txt");

    let unique_id = if let Ok(s) = std::fs::read_to_string(&uid_path) {
        let trimmed = s.trim().to_string();
        if trimmed.len() == 16 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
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

    // Generate RSA-2048 private key + self-signed X.509 v3 certificate in pure Rust.
    let mut rng = rand::thread_rng();
    let priv_key = RsaPrivateKey::new(&mut rng, 2048).context("RSA-2048 keygen failed")?;
    let key_pem_str = priv_key
        .to_pkcs8_pem(LineEnding::LF)
        .context("PKCS#8 PEM export failed")?
        .to_string();

    let rcgen_kp = rcgen::KeyPair::from_pkcs8_pem_and_sign_algo(
        &key_pem_str,
        &rcgen::PKCS_RSA_SHA256,
    )
    .context("rcgen RSA key import failed")?;

    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "iRemote");
    params.serial_number = Some(rcgen::SerialNumber::from(1u64));
    params.not_before = rcgen::date_time_ymd(2024, 1, 1);
    params.not_after = rcgen::date_time_ymd(2045, 1, 1);
    let cert = params
        .self_signed(&rcgen_kp)
        .context("X.509 self-sign failed")?;
    let cert_pem_str = cert.pem();

    std::fs::write(&cert_path, cert_pem_str.as_bytes())?;
    std::fs::write(&key_path, key_pem_str.as_bytes())?;

    Ok(ClientIdentity {
        unique_id,
        cert_pem: cert_pem_str.into_bytes(),
        key_pem: key_pem_str.into_bytes(),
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

fn aes128_ecb(encrypt: bool, key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        bail!("aes-128-ecb input must be non-empty multiple of 16 bytes");
    }
    let cipher = Aes128::new_from_slice(key)?;
    let mut out = data.to_vec();
    let (chunks, _) = out.as_chunks_mut::<16>();
    for chunk in chunks {
        let block = Block::from_mut_slice(chunk.as_mut_slice());
        if encrypt {
            cipher.encrypt_block(block);
        } else {
            cipher.decrypt_block(block);
        }
    }
    Ok(out)
}

fn extract_cert_sig(cert_pem: &[u8]) -> Result<Vec<u8>> {
    let parsed_pem = pem::parse(cert_pem).context("invalid cert PEM")?;
    let (_, cert) =
        x509_parser::parse_x509_certificate(parsed_pem.contents()).context("invalid X.509 DER")?;
    Ok(cert.signature_value.as_ref().to_vec())
}

fn rsa_sign_sha256(key_pem: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let key_str = std::str::from_utf8(key_pem).context("invalid UTF-8 in client key PEM")?;
    let priv_key = RsaPrivateKey::from_pkcs8_pem(key_str).context("failed parsing PKCS#8 key")?;
    let signing_key = SigningKey::<Sha256>::new(priv_key);
    let sig = signing_key.sign(data);
    Ok(sig.to_vec())
}

fn rsa_verify_sha256(cert_pem: &[u8], data: &[u8], sig: &[u8]) -> bool {
    let Ok(parsed_pem) = pem::parse(cert_pem) else {
        return false;
    };
    let Ok((_, cert)) = x509_parser::parse_x509_certificate(parsed_pem.contents()) else {
        return false;
    };
    let Ok(pub_key) = RsaPublicKey::from_public_key_der(cert.public_key().raw) else {
        return false;
    };
    let verifying_key = VerifyingKey::<Sha256>::new(pub_key);
    let Ok(signature) = Signature::try_from(sig) else {
        return false;
    };
    verifying_key.verify(data, &signature).is_ok()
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
    tls_config: Arc<ClientConfig>,
}

impl SunshineHttpClient {
    pub fn new(host: &str, port_offset: u16, data_dir: &Path) -> Result<Self> {
        let identity = load_or_create_client_identity(data_dir)?;
        // CRITICAL: Disable HTTP keep-alive socket pooling! Sunshine's :47989 HTTP server closes
        // sockets between pairing phases (especially over NetBird/WireGuard & Relay). Reusing a
        // half-closed socket causes "error sending request for url ...serverchallengeresp=..."
        // and leaves orphaned pending pairings on Host.
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(0)
            .build()?;

        let cert_pem_obj = pem::parse(&identity.cert_pem).context("invalid client cert PEM")?;
        let key_pem_obj = pem::parse(&identity.key_pem).context("invalid client key PEM")?;
        let cert_der = CertificateDer::from(cert_pem_obj.into_contents());
        let key_der = PrivateKeyDer::try_from(key_pem_obj.into_contents())
            .map_err(|e| anyhow!("invalid client key DER: {e}"))?;

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls_cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .context("rustls protocol versions failed")?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(SunshineSelfSignedVerifier))
            .with_client_auth_cert(vec![cert_der], key_der)
            .context("rustls client mTLS cert setup failed")?;
        // CRITICAL: Disable TLS 1.3 session ticket resumption! Sunshine's OpenSSL mTLS server
        // (port 47984) requires full client-cert verification on every connection and aborts
        // resumed TLS 1.3 sessions with fatal alert InternalError.
        tls_cfg.resumption = rustls::client::Resumption::disabled();

        Ok(Self {
            http,
            host: host.to_string(),
            http_port: 47989u16.saturating_add(port_offset),
            https_port: 47984u16.saturating_add(port_offset),
            identity,
            tls_config: Arc::new(tls_cfg),
        })
    }

    fn format_host_port(&self, port: u16) -> String {
        let h = self.host.trim();
        if h.starts_with('[') || h.parse::<std::net::Ipv6Addr>().is_err() {
            format!("{h}:{port}")
        } else {
            format!("[{h}]:{port}")
        }
    }

    fn http_base(&self) -> String {
        format!("http://{}", self.format_host_port(self.http_port))
    }

    async fn http_get_fresh(
        &self,
        url: &str,
        timeout: Duration,
        retry_once: bool,
    ) -> Result<(reqwest::StatusCode, String)> {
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

    async fn https_get_text(&self, path_and_query: &str, timeout_ms: u64) -> Result<String> {
        let addr = self.format_host_port(self.https_port);
        let connector = TlsConnector::from(self.tls_config.clone());
        let server_name = ServerName::try_from(self.host.clone())
            .or_else(|_| ServerName::try_from("localhost".to_string()))
            .map_err(|_| anyhow!("invalid TLS server name"))?;

        let fut = async {
            let tcp = TcpStream::connect(&addr)
                .await
                .with_context(|| format!("mTLS TCP connect failed to {addr}"))?;
            let _ = tcp.set_nodelay(true);
            let mut tls = connector
                .connect(server_name, tcp)
                .await
                .context("mTLS TLS handshake failed")?;

            let req = format!(
                "GET {path_and_query} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nUser-Agent: iRemote\r\n\r\n",
                self.host, self.https_port
            );
            tls.write_all(req.as_bytes()).await?;
            tls.flush().await?;

            let mut raw = Vec::with_capacity(8192);
            let mut buf = [0u8; 4096];
            loop {
                match tls.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        raw.extend_from_slice(&buf[..n]);
                        if http_response_complete(&raw) || raw.len() > 512 * 1024 {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    Err(e) => return Err(e.into()),
                }
            }
            let _ = tls.shutdown().await;
            parse_http_response(&raw)
        };

        tokio::time::timeout(Duration::from_millis(timeout_ms), fut)
            .await
            .context("mTLS HTTPS GET timed out")?
    }

    pub async fn fetch_server_info(&self) -> Result<HostServerInfo> {
        let uid = &self.identity.unique_id;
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

    pub async fn auto_pair<F>(&self, mut on_pin_signal: F) -> Result<()>
    where
        F: FnMut(&str),
    {
        let mut last_err: Option<anyhow::Error> = None;
        for full_attempt in 0..2 {
            // Proactively clear any stale pending pairing on Host & cancel any prior PIN poller.
            on_pin_signal("__CLEAR__");
            tokio::time::sleep(Duration::from_millis(if full_attempt == 0 {
                220
            } else {
                650
            }))
            .await;

            match self.auto_pair_once(&mut on_pin_signal).await {
                Ok(()) => return Ok(()),
                Err(err) => {
                    last_err = Some(err);
                    if full_attempt == 0 {
                        on_pin_signal("__CLEAR__");
                        tokio::time::sleep(Duration::from_millis(400)).await;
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

        // Phase 2: Client challenge
        let client_challenge: [u8; 16] = rand::random();
        let enc_challenge = aes128_ecb(true, &aes_key, &client_challenge)?;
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
        let dec_resp = aes128_ecb(false, &aes_key, &enc_resp)?;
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
        let enc_client_hash = aes128_ecb(true, &aes_key, &client_hash)?;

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

        // Phase 5: Final mTLS pairchallenge over HTTPS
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

    pub async fn find_desktop_app_id(&self, is_en: bool) -> Result<i32> {
        let uid = &self.identity.unique_id;
        let path = format!("/applist?uniqueid={uid}&uuid={}", rand_uuid());
        let xml = self
            .https_get_text(&path, 15_000)
            .await
            .context(if is_en {
                "Unable to fetch application list from host"
            } else {
                "Không thể lấy danh sách ứng dụng từ máy Host"
            })?;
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
        first_id.ok_or_else(|| {
            anyhow!(if is_en {
                "Desktop application not found on host"
            } else {
                "Không tìm thấy ứng dụng Desktop trên máy Host"
            })
        })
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
        is_en: bool,
    ) -> Result<String> {
        let uid = &self.identity.unique_id;
        if current_game != 0 && current_game != app_id {
            self.cancel_session().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let verb = if current_game == app_id {
            "resume"
        } else {
            "launch"
        };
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
        let xml = self
            .https_get_text(&path, 30_000)
            .await
            .context(if is_en {
                "Failed to start video stream session"
            } else {
                "Yêu cầu khởi tạo phiên phát hình thất bại"
            })?;

        if let Some(code_str) = xml_attr(&xml, "status_code") {
            if code_str != "200" {
                let status_msg = xml_attr(&xml, "status_message")
                    .unwrap_or_else(|| format!("status_code={code_str}"));
                if is_en {
                    bail!("Host rejected session start ({code_str}): {status_msg}");
                }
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
            if is_en {
                bail!("Host could not start video session: {status_msg}");
            }
            bail!("Máy Host không thể khởi tạo phiên phát hình: {status_msg}");
        }

        let mut rtsp = xml_tag(&xml, "sessionUrl0")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("rtsp://{}", self.format_host_port(48010)));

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

fn parse_http_headers_meta(header_str: &str) -> (Option<usize>, bool) {
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    for line in header_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                if let Ok(n) = val.parse::<usize>() {
                    content_length = Some(n);
                }
            } else if key.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }
    (content_length, is_chunked)
}

/// Returns `true` as soon as a complete HTTP/1.1 response body has been received according to
/// `Content-Length` or `Transfer-Encoding: chunked`, avoiding hangs waiting for TCP FIN/EOF
/// over multiplexed QUIC Relay tunnels.
fn http_response_complete(raw: &[u8]) -> bool {
    let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let header_str = match std::str::from_utf8(&raw[..sep]) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let body = &raw[sep + 4..];
    let (content_length, is_chunked) = parse_http_headers_meta(header_str);

    if let Some(expected) = content_length {
        return body.len() >= expected;
    }

    if is_chunked {
        let mut pos = 0usize;
        while pos < body.len() {
            let Some(rel_crlf) = body[pos..].windows(2).position(|w| w == b"\r\n") else {
                return false;
            };
            let line = match std::str::from_utf8(&body[pos..pos + rel_crlf]) {
                Ok(s) => s.trim(),
                Err(_) => return false,
            };
            let hex_part = line.split(';').next().unwrap_or("").trim();
            let Ok(chunk_len) = usize::from_str_radix(hex_part, 16) else {
                return false;
            };
            pos += rel_crlf + 2;
            if chunk_len == 0 {
                return body[pos..].starts_with(b"\r\n")
                    || body[pos..].windows(4).any(|w| w == b"\r\n\r\n");
            }
            if pos + chunk_len + 2 > body.len() {
                return false;
            }
            pos += chunk_len + 2;
        }
        return false;
    }

    false
}

fn parse_http_response(raw: &[u8]) -> Result<String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("malformed HTTP response"))?;
    let header_str = std::str::from_utf8(&raw[..sep]).unwrap_or("");
    let status_line = header_str.lines().next().unwrap_or("");
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(200..300).contains(&code) {
        bail!("mTLS HTTPS returned HTTP {code}");
    }
    let body_raw = &raw[sep + 4..];
    let (content_length, is_chunked) = parse_http_headers_meta(header_str);
    if !is_chunked {
        let sliced = match content_length {
            Some(cl) if cl < body_raw.len() => &body_raw[..cl],
            _ => body_raw,
        };
        return Ok(String::from_utf8_lossy(sliced).into_owned());
    }
    let mut decoded = Vec::with_capacity(body_raw.len());
    let mut pos = 0usize;
    while pos < body_raw.len() {
        let Some(rel_crlf) = body_raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let line = std::str::from_utf8(&body_raw[pos..pos + rel_crlf])
            .unwrap_or("")
            .trim();
        let hex_part = line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex_part, 16) else {
            break;
        };
        pos += rel_crlf + 2;
        if chunk_len == 0 {
            break;
        }
        let end = (pos + chunk_len).min(body_raw.len());
        decoded.extend_from_slice(&body_raw[pos..end]);
        pos = end;
        if pos + 2 <= body_raw.len() && &body_raw[pos..pos + 2] == b"\r\n" {
            pos += 2;
        }
    }
    Ok(String::from_utf8_lossy(&decoded).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_generation_sign_verify_and_cert_sig() {
        let tmp = std::env::temp_dir().join("iremote_android_test_id");
        let _ = std::fs::remove_dir_all(&tmp);
        let id = load_or_create_client_identity(&tmp).expect("generate client identity");
        assert_eq!(id.unique_id.len(), 16);
        let cert_sig = extract_cert_sig(&id.cert_pem).expect("extract cert sig");
        assert!(!cert_sig.is_empty());

        let msg = b"zero-pin-pairing-secret-16bytes!";
        let sig = rsa_sign_sha256(&id.key_pem, msg).expect("rsa sign");
        assert!(rsa_verify_sha256(&id.cert_pem, msg, &sig));
        assert!(!rsa_verify_sha256(&id.cert_pem, b"tampered", &sig));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn http_response_complete_handles_content_length_and_chunked() {
        let partial_cl = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n12345";
        assert!(!http_response_complete(partial_cl));
        let full_cl = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n1234567890";
        assert!(http_response_complete(full_cl));

        let partial_ck = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n";
        assert!(!http_response_complete(partial_ck));
        let full_ck = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        assert!(http_response_complete(full_ck));
        assert_eq!(parse_http_response(full_ck).unwrap(), "hello");
    }
}
