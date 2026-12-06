use anyhow::{Context, Result};
use iremote_proto::{
    now_unix_secs, DeviceSummary, HistoryDeviceStatus, PasswordMode, VirtualDisplayConfig,
};
use rand::Rng;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Arc, Mutex};
use subtle::ConstantTimeEq;

fn ct_eq_opt(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.as_bytes().len() == y.as_bytes().len() && bool::from(x.as_bytes().ct_eq(y.as_bytes())),
        _ => false,
    }
}

pub const HOST_ONLINE_WINDOW_SECS: u64 = 45;
pub const STALE_DEVICE_TTL_SECS: u64 = 7 * 86_400;
pub const ANONYMOUS_HOST_USERNAME: &str = "__anonymous_host__";

type ExistingDeviceRow = (i64, String, String, String, Option<String>, Option<String>, i64);

pub fn hash_host_secret(secret: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"ishine-host-secret-v1|");
    h.update(secret.trim().as_bytes());
    hex::encode(h.finalize())
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

#[derive(Debug, Clone)]
pub struct UserRecord {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
    pub totp_secret: Option<String>,
    pub account_lan_secret: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DeviceRecord {
    pub device_id: String,
    pub owner_id: i64,
    pub name: String,
    pub endpoint_id: String,
    pub endpoint_addr_json: String,
    pub netbird_ip: Option<String>,
    pub lan_ip: Option<String>,
    pub mesh_provider: Option<String>,
    pub gpu_name: Option<String>,
    pub os_name: Option<String>,
    pub temp_password_hash: String,
    pub permanent_password_hash: Option<String>,
    pub password_mode: PasswordMode,
    pub host_verify_secret_hex: String,
    pub tcp_ports: Vec<u16>,
    pub udp_ports: Vec<u16>,
    pub virtual_display: VirtualDisplayConfig,
    pub last_seen: u64,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create db dir {}", parent.display()))?;
            }
        }

        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db {}", path.display()))?;

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;

             CREATE TABLE IF NOT EXISTS users (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 username TEXT NOT NULL UNIQUE,
                 password_hash TEXT NOT NULL,
                 totp_secret TEXT,
                 created_at INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS devices (
                 device_id TEXT PRIMARY KEY,
                 owner_id INTEGER NOT NULL,
                 name TEXT NOT NULL,
                 endpoint_id TEXT NOT NULL,
                 endpoint_addr_json TEXT NOT NULL,
                 netbird_ip TEXT,
                 lan_ip TEXT,
                 mesh_provider TEXT,
                 gpu_name TEXT,
                 os_name TEXT,
                 session_password_hash TEXT NOT NULL,
                 permanent_password_hash TEXT,
                 password_mode TEXT NOT NULL DEFAULT 'both',
                 host_verify_secret_hex TEXT NOT NULL,
                 tcp_ports_json TEXT NOT NULL,
                 udp_ports_json TEXT NOT NULL,
                 virtual_display_json TEXT,
                 last_seen INTEGER NOT NULL,
                 FOREIGN KEY(owner_id) REFERENCES users(id) ON DELETE CASCADE
             );

             CREATE TABLE IF NOT EXISTS authorized_endpoints (
                 endpoint_id TEXT PRIMARY KEY,
                 owner_id INTEGER NOT NULL,
                 role TEXT NOT NULL,
                 expires_at INTEGER NOT NULL,
                 FOREIGN KEY(owner_id) REFERENCES users(id) ON DELETE CASCADE
             );

             CREATE TABLE IF NOT EXISTS user_connection_history (
                 user_id INTEGER NOT NULL,
                 device_id TEXT NOT NULL,
                 last_connected_at INTEGER NOT NULL,
                 PRIMARY KEY (user_id, device_id),
                 FOREIGN KEY(user_id) REFERENCES users(id) ON DELETE CASCADE
             );

             CREATE INDEX IF NOT EXISTS idx_devices_owner ON devices(owner_id);
             CREATE INDEX IF NOT EXISTS idx_auth_ep_exp ON authorized_endpoints(expires_at);
             CREATE INDEX IF NOT EXISTS idx_history_user ON user_connection_history(user_id);",
        )?;

        // Zero-downtime idempotent migrations for existing SQLite DBs.
        let migrations = [
            "ALTER TABLE users ADD COLUMN account_lan_secret TEXT",
            "ALTER TABLE devices ADD COLUMN permanent_password_hash TEXT",
            "ALTER TABLE devices ADD COLUMN password_mode TEXT NOT NULL DEFAULT 'both'",
            "ALTER TABLE devices ADD COLUMN mesh_provider TEXT",
            "ALTER TABLE devices ADD COLUMN gpu_name TEXT",
            "ALTER TABLE devices ADD COLUMN os_name TEXT",
            "ALTER TABLE devices ADD COLUMN virtual_display_json TEXT",
            "ALTER TABLE devices ADD COLUMN lan_ip TEXT",
            "ALTER TABLE devices ADD COLUMN host_secret_hash TEXT",
        ];
        for sql in migrations {
            let _ = conn.execute(sql, []);
        }

        // Ensure internal sentinel user exists for anonymous (no-login) iShine Hosts.
        let now = now_unix_secs() as i64;
        conn.execute(
            "INSERT OR IGNORE INTO users (username, password_hash, totp_secret, created_at)
             VALUES (?1, '!DISABLED!', NULL, ?2)",
            params![ANONYMOUS_HOST_USERNAME, now],
        )?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn anonymous_owner_id(&self) -> Result<i64> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let id: i64 = conn.query_row(
            "SELECT id FROM users WHERE username = ?1",
            params![ANONYMOUS_HOST_USERNAME],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    pub fn upsert_user(
        &self,
        username: &str,
        password_hash: &str,
        totp_secret: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs() as i64;
        let lan_secret = generate_hex_secret();
        conn.execute(
            "INSERT INTO users (username, password_hash, totp_secret, account_lan_secret, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(username) DO UPDATE SET
                 password_hash = excluded.password_hash,
                 totp_secret = excluded.totp_secret,
                 account_lan_secret = excluded.account_lan_secret",
            params![username, password_hash, totp_secret, lan_secret, now],
        )?;
        Ok(())
    }

    pub fn find_user_by_username(&self, username: &str) -> Result<Option<UserRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, username, password_hash, totp_secret, account_lan_secret FROM users WHERE username = ?1",
        )?;
        let row = stmt
            .query_row(params![username], |r| {
                Ok(UserRecord {
                    id: r.get(0)?,
                    username: r.get(1)?,
                    password_hash: r.get(2)?,
                    totp_secret: r.get(3)?,
                    account_lan_secret: r.get(4)?,
                })
            })
            .optional()?;
        Ok(row)
    }

    pub fn ensure_user_lan_secret(&self, user_id: i64) -> Result<String> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let existing: Option<Option<String>> = conn
            .query_row(
                "SELECT account_lan_secret FROM users WHERE id = ?1",
                params![user_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(Some(secret)) = existing {
            if !secret.trim().is_empty() {
                return Ok(secret);
            }
        }
        let secret = generate_hex_secret();
        conn.execute(
            "UPDATE users SET account_lan_secret = ?1 WHERE id = ?2",
            params![secret, user_id],
        )?;
        Ok(secret)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_host(
        &self,
        owner_id: i64,
        is_anonymous: bool,
        host_secret_hash: Option<&str>,
        detach_owner: bool,
        requested_device_id: Option<&str>,
        name: &str,
        endpoint_id: &str,
        endpoint_addr_json: &str,
        netbird_ip: Option<&str>,
        lan_ip: Option<&str>,
        mesh_provider: Option<&str>,
        gpu_name: Option<&str>,
        os_name: Option<&str>,
        temp_password_hash: Option<&str>,
        permanent_password_hash: Option<&str>,
        clear_permanent_password: bool,
        password_mode: PasswordMode,
        virtual_display: &VirtualDisplayConfig,
        tcp_ports: &[u16],
        udp_ports: &[u16],
    ) -> Result<(String, String, bool)> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs() as i64;
        let tcp_json = serde_json::to_string(tcp_ports)?;
        let udp_json = serde_json::to_string(udp_ports)?;
        let vdd_json = serde_json::to_string(virtual_display)?;
        let anon_id: i64 = conn.query_row(
            "SELECT id FROM users WHERE username = ?1",
            params![ANONYMOUS_HOST_USERNAME],
            |r| r.get(0),
        )?;

        let (device_id, final_owner_id, host_verify_secret_hex, existing_temp, existing_perm, final_secret_hash) =
            if let Some(req_id) = requested_device_id {
                let existing: Option<ExistingDeviceRow> = conn
                    .query_row(
                        "SELECT owner_id, endpoint_id, host_verify_secret_hex, session_password_hash,
                                permanent_password_hash, host_secret_hash, last_seen
                         FROM devices WHERE device_id = ?1",
                        params![req_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                    )
                    .optional()?;

                match existing {
                    Some((existing_owner, existing_ep, secret, prev_temp, prev_perm, prev_secret, prev_last_seen)) => {
                        let secret_matches = ct_eq_opt(prev_secret.as_deref(), host_secret_hash);
                        let first_secret_bind = host_secret_hash.is_some()
                            && prev_secret.is_none()
                            && existing_ep == endpoint_id;
                        let stale_anonymous =
                            existing_owner == anon_id && now.saturating_sub(prev_last_seen) > 7 * 86_400;

                        if !is_anonymous {
                            // Authenticated user: allow ONLY if already owns this device, if host_secret proves
                            // physical ownership, or if an orphaned anonymous registration has been stale > 7 days.
                            if existing_owner != owner_id && !secret_matches && !first_secret_bind && !stale_anonymous {
                                anyhow::bail!("requested device_id belongs to another user or anonymous host");
                            }
                            let eff_owner = if detach_owner { anon_id } else { owner_id };
                            let eff_secret = host_secret_hash.map(str::to_string).or(prev_secret);
                            let eff_verify_secret = if eff_owner != existing_owner || existing_ep != endpoint_id {
                                generate_hex_secret()
                            } else {
                                secret
                            };
                            (req_id.to_string(), eff_owner, eff_verify_secret, Some(prev_temp), prev_perm, eff_secret)
                        } else if secret_matches || first_secret_bind {
                            // Recognized anonymous host (same host_secret or initial upgrade binding with same Ed25519 key).
                            let eff_owner = if detach_owner { anon_id } else { existing_owner };
                            let eff_secret = host_secret_hash.map(str::to_string).or(prev_secret);
                            let eff_verify_secret = if eff_owner != existing_owner || existing_ep != endpoint_id {
                                generate_hex_secret()
                            } else {
                                secret
                            };
                            (req_id.to_string(), eff_owner, eff_verify_secret, Some(prev_temp), prev_perm, eff_secret)
                        } else if existing_owner != anon_id {
                            anyhow::bail!("unauthorized anonymous host secret for device_id (account bound)");
                        } else {
                            anyhow::bail!("unauthorized anonymous host secret for device_id (anonymous)");
                        }
                    }
                    None => (
                        req_id.to_string(),
                        if detach_owner { anon_id } else { owner_id },
                        generate_hex_secret(),
                        None,
                        None,
                        host_secret_hash.map(str::to_string),
                    ),
                }
            } else {
                let mut allocated = None;
                for _ in 0..32 {
                    let candidate = format!(
                        "{:09}",
                        rand::thread_rng().gen_range(100_000_000u32..=999_999_999u32)
                    );
                    let exists: Option<i64> = conn
                        .query_row(
                            "SELECT 1 FROM devices WHERE device_id = ?1",
                            params![candidate],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if exists.is_none() {
                        allocated = Some(candidate);
                        break;
                    }
                }
                let id = allocated.context("failed to allocate unique 9-digit device_id")?;
                (
                    id,
                    if detach_owner { anon_id } else { owner_id },
                    generate_hex_secret(),
                    None,
                    None,
                    host_secret_hash.map(str::to_string),
                )
            };

        let final_temp_hash = temp_password_hash
            .map(str::to_string)
            .or(existing_temp)
            .unwrap_or_default();

        // Permanent password is NEVER cleared or rotated automatically on restart.
        let final_perm_hash = if clear_permanent_password {
            None
        } else {
            permanent_password_hash
                .map(str::to_string)
                .or(existing_perm)
        };
        let has_permanent = final_perm_hash
            .as_deref()
            .is_some_and(|s| !s.is_empty());

        // Remove any older duplicate rows owned by this owner that share the same physical endpoint_id.
        // For anonymous hosts, also require matching host_secret_hash so an attacker cannot delete another host's row.
        if final_owner_id == anon_id {
            if let Some(ref sh) = final_secret_hash {
                conn.execute(
                    "DELETE FROM devices WHERE owner_id = ?1 AND endpoint_id = ?2 AND host_secret_hash = ?3 AND device_id != ?4",
                    params![final_owner_id, endpoint_id, sh, device_id],
                )?;
            }
        } else {
            conn.execute(
                "DELETE FROM devices WHERE owner_id = ?1 AND endpoint_id = ?2 AND device_id != ?3",
                params![final_owner_id, endpoint_id, device_id],
            )?;
        }

        conn.execute(
            "INSERT INTO devices (
                 device_id, owner_id, name, endpoint_id, endpoint_addr_json,
                 netbird_ip, lan_ip, mesh_provider, gpu_name, os_name,
                 session_password_hash, permanent_password_hash, password_mode,
                 host_verify_secret_hex, tcp_ports_json, udp_ports_json,
                 virtual_display_json, last_seen, host_secret_hash
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
             ON CONFLICT(device_id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 name = excluded.name,
                 endpoint_id = excluded.endpoint_id,
                 endpoint_addr_json = excluded.endpoint_addr_json,
                 netbird_ip = excluded.netbird_ip,
                 lan_ip = COALESCE(excluded.lan_ip, devices.lan_ip),
                 mesh_provider = excluded.mesh_provider,
                 gpu_name = COALESCE(excluded.gpu_name, devices.gpu_name),
                 os_name = COALESCE(excluded.os_name, devices.os_name),
                 session_password_hash = excluded.session_password_hash,
                 permanent_password_hash = excluded.permanent_password_hash,
                 password_mode = excluded.password_mode,
                 host_verify_secret_hex = excluded.host_verify_secret_hex,
                 tcp_ports_json = excluded.tcp_ports_json,
                 udp_ports_json = excluded.udp_ports_json,
                 virtual_display_json = excluded.virtual_display_json,
                 last_seen = excluded.last_seen,
                 host_secret_hash = COALESCE(excluded.host_secret_hash, devices.host_secret_hash)",
            params![
                device_id,
                final_owner_id,
                name,
                endpoint_id,
                endpoint_addr_json,
                netbird_ip,
                lan_ip,
                mesh_provider,
                gpu_name,
                os_name,
                final_temp_hash,
                final_perm_hash,
                password_mode.as_str(),
                host_verify_secret_hex,
                tcp_json,
                udp_json,
                vdd_json,
                now,
                final_secret_hash
            ],
        )?;

        let expires_at = now + 86_400;
        conn.execute(
            "INSERT INTO authorized_endpoints (endpoint_id, owner_id, role, expires_at)
             VALUES (?1, ?2, 'host', ?3)
             ON CONFLICT(endpoint_id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 role = excluded.role,
                 expires_at = excluded.expires_at",
            params![endpoint_id, final_owner_id, expires_at],
        )?;

        Ok((device_id, host_verify_secret_hex, has_permanent))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_host_passwords(
        &self,
        owner_id: Option<i64>,
        host_secret_hash: Option<&str>,
        device_id: &str,
        password_mode: PasswordMode,
        new_temp_hash: Option<&str>,
        new_perm_hash: Option<&str>,
        clear_permanent: bool,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let existing: Option<(i64, String, Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT owner_id, session_password_hash, permanent_password_hash, host_secret_hash
                 FROM devices WHERE device_id = ?1",
                params![device_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;

        let Some((dev_owner, prev_temp, prev_perm, prev_secret)) = existing else {
            return Ok(false);
        };

        let owner_ok = owner_id.is_some_and(|oid| oid == dev_owner);
        let secret_ok = ct_eq_opt(prev_secret.as_deref(), host_secret_hash);
        if !owner_ok && !secret_ok {
            return Ok(false);
        }

        let final_temp = new_temp_hash.map(str::to_string).unwrap_or(prev_temp);
        let final_perm = if clear_permanent {
            None
        } else {
            new_perm_hash.map(str::to_string).or(prev_perm)
        };

        conn.execute(
            "UPDATE devices
             SET session_password_hash = ?1,
                 permanent_password_hash = ?2,
                 password_mode = ?3
             WHERE device_id = ?4",
            params![
                final_temp,
                final_perm,
                password_mode.as_str(),
                device_id
            ],
        )?;

        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn heartbeat_host(
        &self,
        owner_id: Option<i64>,
        host_secret_hash: Option<&str>,
        device_id: &str,
        endpoint_addr_json: &str,
        netbird_ip: Option<&str>,
        lan_ip: Option<&str>,
        mesh_provider: Option<&str>,
        virtual_display: Option<&VirtualDisplayConfig>,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs() as i64;

        let existing: Option<(i64, String, Option<String>)> = conn
            .query_row(
                "SELECT owner_id, endpoint_id, host_secret_hash FROM devices WHERE device_id = ?1",
                params![device_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let Some((dev_owner, endpoint_id, prev_secret)) = existing else {
            return Ok(false);
        };

        let owner_ok = owner_id.is_some_and(|oid| oid == dev_owner);
        let secret_ok = ct_eq_opt(prev_secret.as_deref(), host_secret_hash);
        if !owner_ok && !secret_ok {
            return Ok(false);
        }

        let vdd_json = virtual_display
            .map(serde_json::to_string)
            .transpose()?;

        conn.execute(
            "UPDATE devices
             SET endpoint_addr_json = ?1,
                 netbird_ip = ?2,
                 lan_ip = COALESCE(?3, lan_ip),
                 mesh_provider = ?4,
                 virtual_display_json = COALESCE(?5, virtual_display_json),
                 last_seen = ?6
             WHERE device_id = ?7",
            params![
                endpoint_addr_json,
                netbird_ip,
                lan_ip,
                mesh_provider,
                vdd_json,
                now,
                device_id
            ],
        )?;

        let expires_at = now + 86_400;
        conn.execute(
            "INSERT INTO authorized_endpoints (endpoint_id, owner_id, role, expires_at)
             VALUES (?1, ?2, 'host', ?3)
             ON CONFLICT(endpoint_id) DO UPDATE SET expires_at = excluded.expires_at",
            params![endpoint_id, dev_owner, expires_at],
        )?;

        Ok(true)
    }

    pub fn list_devices(&self, owner_id: i64) -> Result<Vec<DeviceSummary>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs();
        let mut stmt = conn.prepare(
            "SELECT device_id, name, endpoint_id, netbird_ip, lan_ip, mesh_provider, gpu_name, os_name,
                    password_mode, permanent_password_hash, virtual_display_json, last_seen
             FROM devices WHERE owner_id = ?1 ORDER BY last_seen DESC, name ASC",
        )?;
        let rows = stmt.query_map(params![owner_id], |r| {
            let endpoint_id: String = r.get(2)?;
            let mode_str: String = r.get(8)?;
            let perm_hash: Option<String> = r.get(9)?;
            let vdd_str: Option<String> = r.get(10)?;
            let last_seen: i64 = r.get(11)?;
            let last_seen_u64 = last_seen.max(0) as u64;
            let vdd = vdd_str
                .and_then(|s| serde_json::from_str::<VirtualDisplayConfig>(&s).ok())
                .unwrap_or_default();
            Ok((
                endpoint_id,
                DeviceSummary {
                    device_id: r.get(0)?,
                    name: r.get(1)?,
                    online: now.saturating_sub(last_seen_u64) <= HOST_ONLINE_WINDOW_SECS,
                    netbird_ip: r.get(3)?,
                    lan_ip: r.get(4)?,
                    mesh_provider: r.get(5)?,
                    gpu_name: r.get(6)?,
                    os_name: r.get(7)?,
                    password_mode: PasswordMode::from_db(&mode_str),
                    has_permanent_password: perm_hash.as_deref().is_some_and(|s| !s.is_empty()),
                    virtual_display: vdd,
                    last_seen_unix: last_seen_u64,
                },
            ))
        })?;

        // Deduplicate by physical endpoint_id, keeping the most recently seen record.
        let mut seen_endpoints = std::collections::HashSet::new();
        let mut devices = Vec::new();
        for item in rows {
            let (ep, summary) = item?;
            if seen_endpoints.insert(ep) {
                devices.push(summary);
            }
        }
        Ok(devices)
    }

    pub fn find_device_by_id(&self, device_id: &str) -> Result<Option<DeviceRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT device_id, owner_id, name, endpoint_id, endpoint_addr_json,
                    netbird_ip, lan_ip, mesh_provider, gpu_name, os_name,
                    session_password_hash, permanent_password_hash, password_mode,
                    host_verify_secret_hex, tcp_ports_json, udp_ports_json,
                    virtual_display_json, last_seen
             FROM devices WHERE device_id = ?1",
        )?;
        let row = stmt
            .query_row(params![device_id], |r| {
                let mode_str: String = r.get(12)?;
                let tcp_str: String = r.get(14)?;
                let udp_str: String = r.get(15)?;
                let vdd_str: Option<String> = r.get(16)?;
                let last_seen: i64 = r.get(17)?;
                Ok(DeviceRecord {
                    device_id: r.get(0)?,
                    owner_id: r.get(1)?,
                    name: r.get(2)?,
                    endpoint_id: r.get(3)?,
                    endpoint_addr_json: r.get(4)?,
                    netbird_ip: r.get(5)?,
                    lan_ip: r.get(6)?,
                    mesh_provider: r.get(7)?,
                    gpu_name: r.get(8)?,
                    os_name: r.get(9)?,
                    temp_password_hash: r.get(10)?,
                    permanent_password_hash: r.get(11)?,
                    password_mode: PasswordMode::from_db(&mode_str),
                    host_verify_secret_hex: r.get(13)?,
                    tcp_ports: serde_json::from_str(&tcp_str).unwrap_or_default(),
                    udp_ports: serde_json::from_str(&udp_str).unwrap_or_default(),
                    virtual_display: vdd_str
                        .and_then(|s| serde_json::from_str::<VirtualDisplayConfig>(&s).ok())
                        .unwrap_or_default(),
                    last_seen: last_seen.max(0) as u64,
                })
            })
            .optional()?;
        Ok(row)
    }

    #[allow(dead_code)]
    pub fn find_device(&self, owner_id: i64, device_id: &str) -> Result<Option<DeviceRecord>> {
        Ok(self
            .find_device_by_id(device_id)?
            .filter(|d| d.owner_id == owner_id))
    }

    pub fn authorize_endpoint(
        &self,
        owner_id: i64,
        endpoint_id: &str,
        role: &str,
        ttl_secs: u64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let expires_at = (now_unix_secs() + ttl_secs) as i64;
        conn.execute(
            "INSERT INTO authorized_endpoints (endpoint_id, owner_id, role, expires_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(endpoint_id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 role = excluded.role,
                 expires_at = excluded.expires_at",
            params![endpoint_id, owner_id, role, expires_at],
        )?;
        Ok(())
    }

    pub fn is_endpoint_authorized(&self, endpoint_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs() as i64;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM authorized_endpoints WHERE endpoint_id = ?1 AND expires_at >= ?2",
                params![endpoint_id, now],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn prune_expired_endpoints(&self) -> Result<usize> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs() as i64;
        let deleted = conn.execute(
            "DELETE FROM authorized_endpoints WHERE expires_at < ?1",
            params![now],
        )?;
        Ok(deleted)
    }

    /// Delete devices that have been continuously offline for more than 7 days (`STALE_DEVICE_TTL_SECS`),
    /// along with orphaned connection history entries referencing deleted devices.
    pub fn prune_stale_devices(&self) -> Result<usize> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let cutoff = now_unix_secs().saturating_sub(STALE_DEVICE_TTL_SECS) as i64;
        let deleted = conn.execute(
            "DELETE FROM devices WHERE last_seen < ?1",
            params![cutoff],
        )?;
        let _ = conn.execute(
            "DELETE FROM user_connection_history WHERE device_id NOT IN (SELECT device_id FROM devices)",
            [],
        );
        Ok(deleted)
    }

    /// Record a password-verified non-account connection so this authenticated user can later check
    /// live online status for that specific Host ID without allowing arbitrary ID enumeration.
    pub fn record_connection_history(&self, user_id: i64, device_id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs() as i64;
        conn.execute(
            "INSERT INTO user_connection_history (user_id, device_id, last_connected_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(user_id, device_id) DO UPDATE SET last_connected_at = excluded.last_connected_at",
            params![user_id, device_id, now],
        )?;
        Ok(())
    }

    /// Return live status ONLY for devices previously verified in `user_connection_history` for `user_id`.
    pub fn get_history_devices_status(
        &self,
        user_id: i64,
        device_ids: &[String],
    ) -> Result<Vec<HistoryDeviceStatus>> {
        if device_ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().expect("db mutex poisoned");
        let now = now_unix_secs();
        let mut stmt = conn.prepare(
            "SELECT d.device_id, d.name, d.lan_ip, d.netbird_ip, d.last_seen
             FROM user_connection_history h
             INNER JOIN devices d ON d.device_id = h.device_id
             WHERE h.user_id = ?1 AND h.device_id = ?2",
        )?;
        let mut out = Vec::new();
        for id in device_ids {
            let row = stmt
                .query_row(params![user_id, id], |r| {
                    let last_seen: i64 = r.get(4)?;
                    let last_seen_u64 = last_seen.max(0) as u64;
                    Ok(HistoryDeviceStatus {
                        device_id: r.get(0)?,
                        name: r.get(1)?,
                        online: now.saturating_sub(last_seen_u64) <= HOST_ONLINE_WINDOW_SECS,
                        lan_ip: r.get(2)?,
                        netbird_ip: r.get(3)?,
                        last_seen_unix: last_seen_u64,
                    })
                })
                .optional()?;
            if let Some(item) = row {
                out.push(item);
            }
        }
        Ok(out)
    }

    pub fn delete_connection_history(&self, user_id: i64, device_id: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        match device_id {
            Some(id) => {
                conn.execute(
                    "DELETE FROM user_connection_history WHERE user_id = ?1 AND device_id = ?2",
                    params![user_id, id],
                )?;
            }
            None => {
                conn.execute(
                    "DELETE FROM user_connection_history WHERE user_id = ?1",
                    params![user_id],
                )?;
            }
        }
        Ok(())
    }
}

fn generate_hex_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_lan_secret_and_prune_stale_devices() {
        let tmp = std::env::temp_dir().join(format!("iremote-db-test-{}.db", rand::random::<u64>()));
        let db = Database::open(&tmp).unwrap();
        db.upsert_user("tester", "$argon2id$dummy", None).unwrap();
        let user = db.find_user_by_username("tester").unwrap().unwrap();
        let initial_secret = user.account_lan_secret.clone().expect("account_lan_secret initialized");
        assert_eq!(initial_secret.len(), 64);

        let s1 = db.ensure_user_lan_secret(user.id).unwrap();
        let s2 = db.ensure_user_lan_secret(user.id).unwrap();
        assert_eq!(s1.len(), 64);
        assert_eq!(s1, initial_secret);
        assert_eq!(s1, s2);

        // Rotating password via upsert_user must rotate account_lan_secret as well.
        db.upsert_user("tester", "$argon2id$dummy2", None).unwrap();
        let rotated = db
            .find_user_by_username("tester")
            .unwrap()
            .unwrap()
            .account_lan_secret
            .expect("rotated account_lan_secret");
        assert_eq!(rotated.len(), 64);
        assert_ne!(rotated, initial_secret);

        let vdd = VirtualDisplayConfig::default();
        let (stale_id, _, _) = db
            .register_host(
                user.id,
                false,
                None,
                false,
                Some("111222333"),
                "OLD-PC",
                "ep-old",
                "{}",
                None,
                None,
                None,
                None,
                None,
                Some("h"),
                None,
                false,
                PasswordMode::Both,
                &vdd,
                &[],
                &[],
            )
            .unwrap();
        let (fresh_id, _, _) = db
            .register_host(
                user.id,
                false,
                None,
                false,
                Some("444555666"),
                "NEW-PC",
                "ep-new",
                "{}",
                None,
                None,
                None,
                None,
                None,
                Some("h"),
                None,
                false,
                PasswordMode::Both,
                &vdd,
                &[],
                &[],
            )
            .unwrap();

        let old_ts = (now_unix_secs() - STALE_DEVICE_TTL_SECS - 120) as i64;
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE devices SET last_seen = ?1 WHERE device_id = ?2",
                params![old_ts, stale_id],
            )
            .unwrap();
        }

        let pruned = db.prune_stale_devices().unwrap();
        assert_eq!(pruned, 1);
        assert!(db.find_device_by_id(&stale_id).unwrap().is_none());
        assert!(db.find_device_by_id(&fresh_id).unwrap().is_some());

        let _ = std::fs::remove_file(&tmp);
    }
}
