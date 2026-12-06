mod db;

use anyhow::{bail, Context, Result};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use clap::{Parser, Subcommand};
use db::Database;
use iremote_proto::{
    normalize_device_id, now_unix_secs, ConnectSessionRequest, ConnectSessionResponse,
    DeleteHistoryRequest, DeviceSummary, HeartbeatHostRequest, HistoryDeviceStatus,
    HistoryStatusRequest, LoginRequest, LoginResponse, PasswordMode, RegisterHostRequest,
    RegisterHostResponse, SignedSessionGrant, UpdateHostPasswordsRequest,
};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use totp_rs::{Algorithm, Secret, TOTP};
use tracing::{info, warn};

const JWT_TTL_SECS: u64 = 12 * 3600;
const SESSION_GRANT_TTL_SECS: u64 = 120;
const CLIENT_RELAY_TTL_SECS: u64 = 4 * 3600;

#[derive(Parser)]
#[command(
    name = "iremote-id",
    about = "iRemote Self-Hosted Auth, Permanent Device ID & Relay Auth Server"
)]
struct Cli {
    /// Path to SQLite database file
    #[arg(long, env = "IREMOTE_DB_PATH", default_value = "/data/iremote.db")]
    db_path: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP Control Plane server (bind internal container port only)
    Serve {
        #[arg(long, env = "IREMOTE_BIND", default_value = "0.0.0.0:8080")]
        bind: SocketAddr,

        /// Secret (>=32 chars) used to sign JWT access tokens
        #[arg(long, env = "IREMOTE_JWT_SECRET")]
        jwt_secret: String,

        /// Shared bearer token verified on /internal/verify-relay (Fail-Closed)
        #[arg(long, env = "IREMOTE_RELAY_WEBHOOK_TOKEN")]
        relay_webhook_token: String,

        /// Public HTTPS URL of your self-hosted iroh-relay
        #[arg(long, env = "IREMOTE_RELAY_URL", default_value = "")]
        relay_url: String,
    },

    /// Create or reset a personal account (public registration is intentionally disabled)
    CreateUser {
        #[arg(long)]
        username: String,

        #[arg(long)]
        password: String,

        /// Enable TOTP 2FA (prints Base32 secret & otpauth URI for Authenticator apps)
        #[arg(long, default_value_t = false)]
        enable_totp: bool,
    },
}

#[derive(Clone)]
struct AppState {
    db: Database,
    jwt_secret: String,
    relay_webhook_token: String,
    relay_url: String,
    limiter: RateLimiter,
    register_limiter: RateLimiter,
}

const MAX_RATE_LIMIT_BUCKETS: usize = 16_384;

#[derive(Clone)]
struct RateLimiter {
    window: Duration,
    max_attempts: usize,
    buckets: Arc<Mutex<HashMap<String, VecDeque<Instant>>>>,
}

impl RateLimiter {
    fn new(window: Duration, max_attempts: usize) -> Self {
        Self {
            window,
            max_attempts,
            buckets: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn allow(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut map = self.buckets.lock().expect("limiter mutex poisoned");

        // Evict stale buckets periodically to prevent unbounded memory growth under header/IP spray.
        if map.len() >= 1024 {
            let window = self.window;
            map.retain(|_, q| {
                while let Some(&front) = q.front() {
                    if now.duration_since(front) > window {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                !q.is_empty()
            });
            // Hard cap against memory exhaustion if flooded with unique keys inside one window.
            if map.len() >= MAX_RATE_LIMIT_BUCKETS && !map.contains_key(key) {
                return false;
            }
        }

        let q = map.entry(key.to_string()).or_default();
        while let Some(&front) = q.front() {
            if now.duration_since(front) > self.window {
                q.pop_front();
            } else {
                break;
            }
        }
        if q.len() >= self.max_attempts {
            return false;
        }
        q.push_back(now);
        true
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct JwtClaims {
    sub: i64,
    username: String,
    exp: usize,
    iat: usize,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self {
            status,
            message: msg.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({ "error": self.message })),
        )
            .into_response()
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "iremote_id=info,tower_http=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let db = Database::open(&cli.db_path)?;

    match cli.command {
        Command::CreateUser {
            username,
            password,
            enable_totp,
        } => {
            if username.trim().len() < 3 {
                bail!("username must be at least 3 characters");
            }
            if password.len() < 10 {
                bail!("password must be at least 10 characters for VPS security");
            }

            let hash = hash_password(&password)?;
            let totp_secret = if enable_totp {
                let secret = Secret::generate_secret();
                let encoded = secret.to_encoded().to_string();
                let totp = build_totp(&encoded, &username)?;
                println!("TOTP 2FA ENABLED for user '{username}':");
                println!("  Base32 Secret : {encoded}");
                println!("  OTPAuth URI   : {}", totp.get_url());
                Some(encoded)
            } else {
                None
            };

            db.upsert_user(username.trim(), &hash, totp_secret.as_deref())?;
            println!("User '{}' saved in {}", username.trim(), cli.db_path.display());
            Ok(())
        }
        Command::Serve {
            bind,
            jwt_secret,
            relay_webhook_token,
            relay_url,
        } => {
            if jwt_secret.len() < 32 {
                bail!("IREMOTE_JWT_SECRET must be at least 32 characters");
            }
            if relay_webhook_token.len() < 24 {
                bail!("IREMOTE_RELAY_WEBHOOK_TOKEN must be at least 24 characters");
            }

            let state = AppState {
                db: db.clone(),
                jwt_secret,
                relay_webhook_token,
                relay_url,
                limiter: RateLimiter::new(Duration::from_secs(60), 10),
                register_limiter: RateLimiter::new(Duration::from_secs(60), 30),
            };

            if state.relay_url.trim().is_empty() {
                warn!("IREMOTE_RELAY_URL is empty; relay_url in responses will be empty");
            }

            if let Ok(pruned) = db.prune_stale_devices() {
                if pruned > 0 {
                    info!("startup pruned {pruned} stale devices (>7d offline)");
                }
            }

            let prune_db = db.clone();
            tokio::spawn(async move {
                let start = tokio::time::Instant::now() + Duration::from_secs(300);
                let mut interval = tokio::time::interval_at(start, Duration::from_secs(300));
                loop {
                    interval.tick().await;
                    let db_c = prune_db.clone();
                    if let Ok(Ok((ep_n, dev_n))) = tokio::task::spawn_blocking(move || {
                        let ep_n = db_c.prune_expired_endpoints()?;
                        let dev_n = db_c.prune_stale_devices()?;
                        Ok::<_, anyhow::Error>((ep_n, dev_n))
                    })
                    .await
                    {
                        if ep_n > 0 {
                            info!("pruned {ep_n} expired authorized relay endpoints");
                        }
                        if dev_n > 0 {
                            info!("pruned {dev_n} stale devices (>7d offline)");
                        }
                    }
                }
            });

            let app = build_router(state);
            let listener = tokio::net::TcpListener::bind(bind)
                .await
                .with_context(|| format!("failed to bind {bind}"))?;
            info!("iremote-id listening on {bind}");
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await?;
            Ok(())
        }
    }
}

async fn add_security_headers(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    h.insert(
        axum::http::header::X_FRAME_OPTIONS,
        axum::http::HeaderValue::from_static("DENY"),
    );
    h.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    h.insert(
        axum::http::header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    resp
}

fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/v1/auth/login", post(handle_login))
        .route("/api/v1/hosts/register", post(handle_register_host))
        .route("/api/v1/hosts/passwords", post(handle_update_host_passwords))
        .route("/api/v1/hosts/heartbeat", post(handle_heartbeat_host))
        .route("/api/v1/devices", get(handle_list_devices))
        .route("/api/v1/devices/status", post(handle_history_devices_status))
        .route("/api/v1/devices/history/delete", post(handle_delete_history))
        .route("/api/v1/sessions/connect", post(handle_connect_session))
        // Fail-Closed relay authorization webhook (supports both GET & POST for iroh-relay 1.5+)
        .route(
            "/internal/verify-relay",
            get(handle_verify_relay).post(handle_verify_relay),
        )
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .layer(axum::middleware::from_fn(add_security_headers))
        .with_state(state)
}

async fn healthz() -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "ok",
        "service": "iremote-id",
        "version": env!("CARGO_PKG_VERSION")
    }))
}

fn optional_jwt_claims(
    headers: &HeaderMap,
    secret: &str,
    allow_expired_fallback: bool,
) -> Result<Option<JwtClaims>, ApiError> {
    if !headers.contains_key("authorization") {
        return Ok(None);
    }
    match authenticate_jwt(headers, secret) {
        Ok(claims) => Ok(Some(claims)),
        Err(_) if allow_expired_fallback => Ok(None),
        Err(e) => Err(e),
    }
}

fn validated_host_secret_hash(secret: Option<&str>) -> Result<Option<String>, ApiError> {
    match secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) if s.len() >= 32 => Ok(Some(db::hash_host_secret(s))),
        Some(_) => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "host_secret must be at least 32 characters",
        )),
        None => Ok(None),
    }
}

async fn handle_login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    let client_ip = extract_client_ip(&headers, Some(peer));
    let clean_username = req.username.trim().to_string();
    if !state.limiter.allow(&format!("login:{client_ip}"))
        || (!clean_username.is_empty()
            && !state.limiter.allow(&format!("login_u:{}", clean_username.to_ascii_lowercase())))
    {
        warn!("rate limited login attempt from {client_ip}");
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many attempts, retry in 60s",
        ));
    }

    if clean_username == db::ANONYMOUS_HOST_USERNAME {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "invalid credentials"));
    }

    let db_c = state.db.clone();
    let uname_q = clean_username.clone();
    let pw_q = req.password.clone();
    let user = tokio::task::spawn_blocking(move || -> Result<Option<(db::UserRecord, bool)>, String> {
        let Some(u) = db_c
            .find_user_by_username(&uname_q)
            .map_err(|_| "db error".to_string())?
        else {
            return Ok(None);
        };
        let ok = verify_password(&pw_q, &u.password_hash);
        Ok(Some((u, ok)))
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))?
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;

    let Some((user, pw_ok)) = user else {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "invalid credentials"));
    };

    if !pw_ok {
        warn!("invalid password for user '{}' from {client_ip}", clean_username);
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "invalid credentials"));
    }

    if let Some(ref secret_b32) = user.totp_secret {
        let code = req
            .totp_code
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "totp_code required"))?;
        let totp = build_totp(secret_b32, &user.username)
            .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "totp config error"))?;
        let valid = totp.check_current(code).unwrap_or(false);
        if !valid {
            warn!("invalid totp code for user '{}' from {client_ip}", user.username);
            return Err(ApiError::new(StatusCode::UNAUTHORIZED, "invalid totp code"));
        }
    }

    let lan_secret_db = state.db.clone();
    let uid = user.id;
    let lan_secret = tokio::task::spawn_blocking(move || lan_secret_db.ensure_user_lan_secret(uid))
        .await
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))?
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;

    let now = now_unix_secs() as usize;
    let claims = JwtClaims {
        sub: user.id,
        username: user.username.clone(),
        iat: now,
        exp: now + JWT_TTL_SECS as usize,
    };

    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(state.jwt_secret.as_bytes()),
    )
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "token sign failed"))?;

    info!("user '{}' logged in from {client_ip}", user.username);
    Ok(Json(LoginResponse {
        access_token: token,
        expires_in_secs: JWT_TTL_SECS,
        username: user.username,
        account_lan_secret: Some(lan_secret),
    }))
}

async fn handle_register_host(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterHostRequest>,
) -> Result<Json<RegisterHostResponse>, ApiError> {
    let client_ip = extract_client_ip(&headers, Some(peer));
    if !state.register_limiter.allow(&format!("reg:{client_ip}")) {
        warn!("rate limited host registration from {client_ip}");
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many host registration attempts, retry in 60s",
        ));
    }

    let secret_hash = validated_host_secret_hash(req.host_secret.as_deref())?;
    let jwt_claims = optional_jwt_claims(&headers, &state.jwt_secret, secret_hash.is_some())?;

    if req.name.trim().is_empty() || req.endpoint_id.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "name and endpoint_id are required",
        ));
    }
    req.virtual_display
        .validate()
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;

    let requested_id = req.device_id.as_deref().map(normalize_device_id);
    if let Some(ref id) = requested_id {
        if id.len() != 9 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "device_id must be exactly 9 digits",
            ));
        }
    }

    if let Some(p) = req.session_password.as_deref() {
        if !p.is_empty() && p.len() < 4 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "session_password must be at least 4 characters",
            ));
        }
    }
    if let Some(p) = req.permanent_password.as_deref() {
        if !p.is_empty() && p.len() < 6 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "permanent_password must be at least 6 characters",
            ));
        }
    }

    if jwt_claims.is_none() && secret_hash.is_none() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing bearer token or host_secret",
        ));
    }

    let db_c = state.db.clone();
    let req_name = req.name.trim().to_string();
    let req_ep = req.endpoint_id.trim().to_string();
    let log_name = req_name.clone();
    let log_ep = req_ep.clone();
    let req_mode = req.password_mode;
    let is_anonymous = jwt_claims.is_none();

    let (device_id, host_verify_secret_hex, has_permanent_password) = tokio::task::spawn_blocking(
        move || -> Result<(String, String, bool), ApiError> {
            let owner_id = match jwt_claims {
                Some(c) => c.sub,
                None => db_c
                    .anonymous_owner_id()
                    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?,
            };
            let temp_hash = match req.session_password.as_deref() {
                Some(p) if !p.is_empty() => Some(
                    hash_password(p)
                        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "hash failed"))?,
                ),
                _ => None,
            };
            let perm_hash = match req.permanent_password.as_deref() {
                Some(p) if !p.is_empty() => Some(
                    hash_password(p)
                        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "hash failed"))?,
                ),
                _ => None,
            };

            db_c.register_host(
                owner_id,
                is_anonymous,
                secret_hash.as_deref(),
                req.detach_owner,
                requested_id.as_deref(),
                &req_name,
                &req_ep,
                &req.endpoint_addr_json,
                req.netbird_ip.as_deref(),
                req.lan_ip.as_deref(),
                req.mesh_provider.as_deref(),
                req.gpu_name.as_deref(),
                req.os_name.as_deref(),
                temp_hash.as_deref(),
                perm_hash.as_deref(),
                req.clear_permanent_password,
                req.password_mode,
                &req.virtual_display,
                &req.tcp_ports,
                &req.udp_ports,
            )
            .map_err(|e| {
                let msg = e.to_string();
                let code = if msg.to_ascii_lowercase().contains("unauthorized") {
                    StatusCode::UNAUTHORIZED
                } else {
                    StatusCode::BAD_REQUEST
                };
                ApiError::new(code, msg)
            })
        },
    )
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))??;

    info!(
        "registered host '{}' with device_id={} endpoint_id={} anon={} mode={:?} perm={}",
        log_name,
        device_id,
        log_ep,
        is_anonymous,
        req_mode,
        has_permanent_password
    );

    Ok(Json(RegisterHostResponse {
        device_id,
        host_verify_secret_hex,
        relay_url: state.relay_url.clone(),
        has_permanent_password,
    }))
}

async fn handle_update_host_passwords(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UpdateHostPasswordsRequest>,
) -> Result<StatusCode, ApiError> {
    let secret_hash = validated_host_secret_hash(req.host_secret.as_deref())?;
    let jwt_claims = optional_jwt_claims(&headers, &state.jwt_secret, secret_hash.is_some())?;
    if jwt_claims.is_none() && secret_hash.is_none() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing bearer token or host_secret",
        ));
    }
    let device_id = normalize_device_id(&req.device_id);

    if let Some(p) = req.temp_password.as_deref() {
        if !p.is_empty() && p.len() < 4 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "temp_password must be at least 4 characters",
            ));
        }
    }
    if let Some(p) = req.permanent_password.as_deref() {
        if !p.is_empty() && p.len() < 6 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "permanent_password must be at least 6 characters",
            ));
        }
    }

    let db_c = state.db.clone();
    let dev_id_c = device_id.clone();
    let mode_c = req.password_mode;
    let updated = tokio::task::spawn_blocking(move || -> Result<bool, ApiError> {
        let temp_hash = match req.temp_password.as_deref() {
            Some(p) if !p.is_empty() => Some(
                hash_password(p)
                    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "hash failed"))?,
            ),
            _ => None,
        };
        let perm_hash = match req.permanent_password.as_deref() {
            Some(p) if !p.is_empty() => Some(
                hash_password(p)
                    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "hash failed"))?,
            ),
            _ => None,
        };
        db_c.update_host_passwords(
            jwt_claims.as_ref().map(|c| c.sub),
            secret_hash.as_deref(),
            &dev_id_c,
            req.password_mode,
            temp_hash.as_deref(),
            perm_hash.as_deref(),
            req.clear_permanent_password,
        )
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))??;

    if !updated {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "device not found"));
    }

    info!("updated password policy for device {device_id} -> {:?}", mode_c);
    Ok(StatusCode::NO_CONTENT)
}

async fn handle_heartbeat_host(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<HeartbeatHostRequest>,
) -> Result<StatusCode, ApiError> {
    let secret_hash = validated_host_secret_hash(req.host_secret.as_deref())?;
    let jwt_claims = optional_jwt_claims(&headers, &state.jwt_secret, secret_hash.is_some())?;
    if jwt_claims.is_none() && secret_hash.is_none() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing bearer token or host_secret",
        ));
    }
    let device_id = normalize_device_id(&req.device_id);

    if let Some(ref vdd) = req.virtual_display {
        vdd.validate()
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    }

    let db_c = state.db.clone();
    let updated = tokio::task::spawn_blocking(move || {
        db_c.heartbeat_host(
            jwt_claims.as_ref().map(|c| c.sub),
            secret_hash.as_deref(),
            &device_id,
            &req.endpoint_addr_json,
            req.netbird_ip.as_deref(),
            req.lan_ip.as_deref(),
            req.mesh_provider.as_deref(),
            req.virtual_display.as_ref(),
        )
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))?
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;

    if !updated {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "device not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn handle_list_devices(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<DeviceSummary>>, ApiError> {
    let claims = authenticate_jwt(&headers, &state.jwt_secret)?;
    let db_c = state.db.clone();
    let devices = tokio::task::spawn_blocking(move || db_c.list_devices(claims.sub))
        .await
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))?
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;
    Ok(Json(devices))
}

async fn handle_history_devices_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<HistoryStatusRequest>,
) -> Result<Json<Vec<HistoryDeviceStatus>>, ApiError> {
    let claims = authenticate_jwt(&headers, &state.jwt_secret)?;
    let mut clean_ids = Vec::new();
    for raw in req.device_ids.into_iter().take(20) {
        let id = normalize_device_id(&raw);
        if id.len() == 9 && !clean_ids.contains(&id) {
            clean_ids.push(id);
        }
    }
    let db_c = state.db.clone();
    let statuses = tokio::task::spawn_blocking(move || {
        db_c.get_history_devices_status(claims.sub, &clean_ids)
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))?
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;
    Ok(Json(statuses))
}

async fn handle_delete_history(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<DeleteHistoryRequest>,
) -> Result<StatusCode, ApiError> {
    let claims = authenticate_jwt(&headers, &state.jwt_secret)?;
    let clean = match req.device_id.as_deref() {
        None => None,
        Some(raw) => {
            let id = normalize_device_id(raw);
            if id.len() != 9 {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "device_id must be exactly 9 digits",
                ));
            }
            Some(id)
        }
    };
    let db_c = state.db.clone();
    tokio::task::spawn_blocking(move || {
        db_c.delete_connection_history(claims.sub, clean.as_deref())
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))?
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn handle_connect_session(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ConnectSessionRequest>,
) -> Result<Json<ConnectSessionResponse>, ApiError> {
    let claims = authenticate_jwt(&headers, &state.jwt_secret)?;
    let client_ip = extract_client_ip(&headers, Some(peer));
    let device_id = normalize_device_id(&req.device_id);

    if !state.limiter.allow(&format!("connect:{client_ip}"))
        || (!req.same_account_quick_connect
            && !device_id.is_empty()
            && !state.limiter.allow(&format!("connect_dev:{device_id}")))
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many session requests, retry in 60s",
        ));
    }

    let client_ep = req.client_endpoint_id.trim().to_string();
    if client_ep.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "client_endpoint_id required",
        ));
    }

    let db_c = state.db.clone();
    let req_pw = req.session_password.clone();
    let req_quick = req.same_account_quick_connect;
    let claims_sub = claims.sub;
    let client_ep_c = client_ep.clone();

    let (device, quick_ok, perm_ok) = tokio::task::spawn_blocking(
        move || -> Result<(db::DeviceRecord, bool, bool), ApiError> {
            let device = db_c
                .find_device_by_id(&device_id)
                .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "device not found"))?;

            if now_unix_secs().saturating_sub(device.last_seen) > db::HOST_ONLINE_WINDOW_SECS {
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "device offline",
                ));
            }

            let anon_id = db_c
                .anonymous_owner_id()
                .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;
            let quick_ok = req_quick && device.owner_id == claims_sub && device.owner_id != anon_id;

            let mut temp_ok = false;
            let mut perm_ok = false;
            if !quick_ok {
                temp_ok = matches!(
                    device.password_mode,
                    PasswordMode::Both | PasswordMode::TemporaryOnly
                ) && !device.temp_password_hash.is_empty()
                    && verify_password(&req_pw, &device.temp_password_hash);

                if !temp_ok {
                    perm_ok = matches!(
                        device.password_mode,
                        PasswordMode::Both | PasswordMode::PermanentOnly
                    ) && device
                        .permanent_password_hash
                        .as_deref()
                        .is_some_and(|h| !h.is_empty() && verify_password(&req_pw, h));
                }
            }

            if !quick_ok && !temp_ok && !perm_ok {
                return Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "invalid session password",
                ));
            }

            db_c.authorize_endpoint(claims_sub, &client_ep_c, "client", CLIENT_RELAY_TTL_SECS)
                .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db error"))?;

            if !quick_ok && device.owner_id != claims_sub {
                let _ = db_c.record_connection_history(claims_sub, &device.device_id);
            }

            Ok((device, quick_ok, perm_ok))
        },
    )
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "worker error"))??;

    let session_grant = SignedSessionGrant::sign(
        device.device_id.clone(),
        client_ep,
        SESSION_GRANT_TTL_SECS,
        &device.host_verify_secret_hex,
    )
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "grant sign error"))?;

    let used_permanent_password = !quick_ok && perm_ok;
    let auth_method = if quick_ok {
        "same_account_quick_connect"
    } else if perm_ok {
        "permanent_password"
    } else {
        "temp_password"
    };
    info!(
        "issued session grant for user '{}' -> device {} ({}) via {auth_method}",
        claims.username, device.device_id, device.name
    );

    Ok(Json(ConnectSessionResponse {
        device_id: device.device_id,
        host_name: device.name,
        netbird_ip: device.netbird_ip,
        lan_ip: device.lan_ip,
        mesh_provider: device.mesh_provider,
        host_endpoint_addr_json: device.endpoint_addr_json,
        session_grant,
        tcp_ports: device.tcp_ports,
        udp_ports: device.udp_ports,
        relay_url: state.relay_url.clone(),
        virtual_display: device.virtual_display,
        used_permanent_password,
    }))
}

#[derive(Debug, Deserialize)]
struct VerifyRelayQuery {
    #[serde(default)]
    endpoint_id: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
}

/// Fail-Closed webhook called by `iroh-relay` (`[access.http]`).
/// Returns `200 OK` with exact body `"true"` only when bearer token and active EndpointId match.
async fn handle_verify_relay(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<VerifyRelayQuery>,
    body: String,
) -> Response {
    let auth_header = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));

    let token_valid = match auth_header {
        Some(provided) => bool::from(
            provided
                .as_bytes()
                .ct_eq(state.relay_webhook_token.as_bytes()),
        ),
        None => false,
    };
    if !token_valid {
        warn!("rejected /internal/verify-relay with invalid bearer token");
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let endpoint_id = headers
        .get("x-iroh-endpoint-id")
        .or_else(|| headers.get("x-iroh-nodeid"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or(query.endpoint_id)
        .or(query.node_id)
        .or_else(|| {
            serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| {
                    v.get("endpoint_id")
                        .or_else(|| v.get("node_id"))
                        .or_else(|| v.get("id"))
                        .and_then(|x| x.as_str())
                        .map(str::to_string)
                })
        });

    let Some(endpoint_id) = endpoint_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    else {
        warn!("rejected /internal/verify-relay: missing endpoint id");
        return StatusCode::FORBIDDEN.into_response();
    };

    let db_c = state.db.clone();
    let ep_q = endpoint_id.clone();
    match tokio::task::spawn_blocking(move || db_c.is_endpoint_authorized(&ep_q)).await {
        Ok(Ok(true)) => (StatusCode::OK, "true").into_response(),
        Ok(Ok(false)) => {
            warn!("blocked unauthorized relay endpoint: {endpoint_id}");
            (StatusCode::FORBIDDEN, "false").into_response()
        }
        Ok(Err(err)) => {
            warn!("db error during relay auth (failing closed): {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(err) => {
            warn!("worker error during relay auth (failing closed): {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn authenticate_jwt(headers: &HeaderMap, secret: &str) -> Result<JwtClaims, ApiError> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "missing bearer token"))?;

    let data = decode::<JwtClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| ApiError::new(StatusCode::UNAUTHORIZED, "invalid or expired token"))?;

    Ok(data.claims)
}

fn is_trusted_proxy_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || ((v6.segments()[0] & 0xfe00) == 0xfc00)
                || ((v6.segments()[0] & 0xffc0) == 0xfe80)
        }
    }
}

fn extract_client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    let trust_proxy_headers = peer.is_some_and(|p| is_trusted_proxy_ip(p.ip()));
    if trust_proxy_headers {
        // Prefer X-Real-IP set directly by local Nginx/Caddy reverse proxy, then rightmost
        // X-Forwarded-For hop (appended by reverse proxy, not client-spoofable leftmost value).
        if let Some(real_ip) = headers
            .get("x-real-ip")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return real_ip.to_string();
        }
        if let Some(xff) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit(',').map(str::trim).find(|p| !p.is_empty()))
        {
            return xff.to_string();
        }
    }
    peer.map(|p| p.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("argon2 hash error: {e}"))?;
    Ok(hash.to_string())
}

fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn build_totp(secret_base32: &str, username: &str) -> Result<TOTP> {
    let secret = Secret::Encoded(secret_base32.to_string())
        .to_bytes()
        .map_err(|e| anyhow::anyhow!("invalid totp secret: {e}"))?;
    let totp = TOTP::new(
        Algorithm::SHA1,
        6,
        1,
        30,
        secret,
        Some("iRemote".to_string()),
        username.to_string(),
    )
    .map_err(|e| anyhow::anyhow!("totp init error: {e}"))?;
    Ok(totp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use iremote_proto::VirtualDisplayConfig;

    #[tokio::test]
    async fn relay_webhook_and_dual_password_policies() {
        let tmp = std::env::temp_dir().join(format!("iremote-test-{}.db", rand::random::<u64>()));
        let db = Database::open(&tmp).unwrap();
        let hash = hash_password("super-strong-pass-123").unwrap();
        db.upsert_user("qa_user", &hash, None).unwrap();
        let user = db.find_user_by_username("qa_user").unwrap().unwrap();

        let temp_h = hash_password("TEMP1234").unwrap();
        let perm_h = hash_password("MyFixedPass99").unwrap();

        // Register with both temporary + permanent password
        let host_sec = db::hash_host_secret("0123456789abcdef0123456789abcdef");
        let (dev_id, _, has_perm) = db
            .register_host(
                user.id,
                false,
                Some(&host_sec),
                false,
                Some("111222333"),
                "HOST-TEST",
                "ep-valid-123",
                "{}",
                Some("100.64.0.10"),
                Some("192.0.2.50"),
                Some("NetBird"),
                Some("Intel UHD Graphics 770"),
                Some("Windows 11"),
                Some(&temp_h),
                Some(&perm_h),
                false,
                PasswordMode::Both,
                &VirtualDisplayConfig::default(),
                iremote_proto::DEFAULT_TCP_PORTS,
                iremote_proto::DEFAULT_UDP_PORTS,
            )
            .unwrap();
        assert_eq!(dev_id, "111222333");
        assert!(has_perm);

        // Re-register WITHOUT permanent_password -> permanent password must stay preserved!
        let temp_h2 = hash_password("NEW_TEMP").unwrap();
        let (_, _, has_perm_after_restart) = db
            .register_host(
                user.id,
                false,
                Some(&host_sec),
                false,
                Some("111222333"),
                "HOST-TEST",
                "ep-valid-123",
                "{}",
                Some("100.64.0.10"),
                Some("192.0.2.50"),
                Some("NetBird"),
                None,
                None,
                Some(&temp_h2),
                None,
                false,
                PasswordMode::Both,
                &VirtualDisplayConfig::default(),
                iremote_proto::DEFAULT_TCP_PORTS,
                iremote_proto::DEFAULT_UDP_PORTS,
            )
            .unwrap();
        assert!(has_perm_after_restart);

        // Register an anonymous (no-login) iShine Host & verify ID+PW works while unauthorized secret fails
        let anon_id = db.anonymous_owner_id().unwrap();
        let anon_sec = db::hash_host_secret("abcdef0123456789abcdef0123456789");
        let anon_temp = hash_password("ANON5678").unwrap();
        let (anon_dev_id, _, _) = db
            .register_host(
                anon_id,
                true,
                Some(&anon_sec),
                false,
                Some("444555666"),
                "LAPTOP-ANON",
                "ep-anon-999",
                "{}",
                None,
                Some("192.0.2.89"),
                None,
                Some("Intel(R) UHD Graphics"),
                Some("Windows"),
                Some(&anon_temp),
                None,
                false,
                PasswordMode::Both,
                &VirtualDisplayConfig::default(),
                iremote_proto::DEFAULT_TCP_PORTS,
                iremote_proto::DEFAULT_UDP_PORTS,
            )
            .unwrap();
        assert_eq!(anon_dev_id, "444555666");
        let anon_perm = hash_password("Fixed999").unwrap();
        assert!(db
            .update_host_passwords(None, Some(&anon_sec), "444555666", PasswordMode::Both, None, Some(&anon_perm), false)
            .unwrap());
        let anon_rec = db.find_device_by_id("444555666").unwrap().unwrap();
        assert!(verify_password("Fixed999", anon_rec.permanent_password_hash.as_deref().unwrap()));
        assert_eq!(anon_rec.owner_id, anon_id);

        // Non-account History anti-enumeration check:
        // Before connecting, user CANNOT query online status of arbitrary device 444555666.
        let before_hist = db
            .get_history_devices_status(user.id, &["444555666".to_string()])
            .unwrap();
        assert!(before_hist.is_empty());
        // After password-verified connect records history, live status becomes visible.
        db.record_connection_history(user.id, "444555666").unwrap();
        let after_hist = db
            .get_history_devices_status(user.id, &["444555666".to_string()])
            .unwrap();
        assert_eq!(after_hist.len(), 1);
        assert_eq!(after_hist[0].device_id, "444555666");
        assert_eq!(after_hist[0].name, "LAPTOP-ANON");
        assert!(after_hist[0].online);
        // Deleting history entry immediately removes visibility.
        db.delete_connection_history(user.id, Some("444555666"))
            .unwrap();
        assert!(db
            .get_history_devices_status(user.id, &["444555666".to_string()])
            .unwrap()
            .is_empty());

        let rec = db.find_device(user.id, "111222333").unwrap().unwrap();
        assert!(verify_password(
            "MyFixedPass99",
            rec.permanent_password_hash.as_deref().unwrap()
        ));
        assert!(verify_password("NEW_TEMP", &rec.temp_password_hash));

        let state = AppState {
            db,
            jwt_secret: "01234567890123456789012345678901".to_string(),
            relay_webhook_token: "secret-relay-token-0123456789".to_string(),
            relay_url: "https://relay.example.com".to_string(),
            limiter: RateLimiter::new(Duration::from_secs(60), 10),
            register_limiter: RateLimiter::new(Duration::from_secs(60), 30),
        };

        // Missing bearer token -> 401
        let resp = handle_verify_relay(
            State(state.clone()),
            HeaderMap::new(),
            Query(VerifyRelayQuery {
                endpoint_id: None,
                node_id: None,
            }),
            String::new(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Unknown endpoint -> 403
        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            "authorization",
            HeaderValue::from_static("Bearer secret-relay-token-0123456789"),
        );
        hdrs.insert(
            "x-iroh-endpoint-id",
            HeaderValue::from_static("ep-attacker-999"),
        );
        let resp = handle_verify_relay(
            State(state.clone()),
            hdrs.clone(),
            Query(VerifyRelayQuery {
                endpoint_id: None,
                node_id: None,
            }),
            String::new(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Authorized endpoint -> 200 "true"
        hdrs.insert(
            "x-iroh-endpoint-id",
            HeaderValue::from_static("ep-valid-123"),
        );
        let resp = handle_verify_relay(
            State(state.clone()),
            hdrs,
            Query(VerifyRelayQuery {
                endpoint_id: None,
                node_id: None,
            }),
            String::new(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 64).await.unwrap();
        assert_eq!(&body[..], b"true");

        // Offline host rejection in handle_connect_session -> 503 Service Unavailable
        let token = jsonwebtoken::encode(
            &Header::default(),
            &JwtClaims {
                sub: user.id,
                username: user.username.clone(),
                exp: (now_unix_secs() + 300) as usize,
                iat: now_unix_secs() as usize,
            },
            &EncodingKey::from_secret(state.jwt_secret.as_bytes()),
        )
        .unwrap();
        let mut user_hdrs = HeaderMap::new();
        user_hdrs.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        let peer = SocketAddr::from(([127, 0, 0, 1], 40001));
        let ok_res = handle_connect_session(
            State(state.clone()),
            ConnectInfo(peer),
            user_hdrs.clone(),
            Json(ConnectSessionRequest {
                device_id: "111222333".to_string(),
                session_password: String::new(),
                client_endpoint_id: "ep-client-online".to_string(),
                same_account_quick_connect: true,
            }),
        )
        .await;
        assert!(ok_res.is_ok(), "online device should return session grant");

        let direct_conn = rusqlite::Connection::open(&tmp).unwrap();
        let old_seen = (now_unix_secs().saturating_sub(db::HOST_ONLINE_WINDOW_SECS + 15)) as i64;
        direct_conn
            .execute(
                "UPDATE devices SET last_seen = ?1 WHERE device_id = ?2",
                rusqlite::params![old_seen, "111222333"],
            )
            .unwrap();
        drop(direct_conn);

        let offline_err = handle_connect_session(
            State(state),
            ConnectInfo(peer),
            user_hdrs,
            Json(ConnectSessionRequest {
                device_id: "111222333".to_string(),
                session_password: String::new(),
                client_endpoint_id: "ep-client-offline".to_string(),
                same_account_quick_connect: true,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(offline_err.status, StatusCode::SERVICE_UNAVAILABLE);

        let _ = std::fs::remove_file(&tmp);
    }
}
