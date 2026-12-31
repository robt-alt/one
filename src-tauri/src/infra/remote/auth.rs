use rand::RngExt;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

use crate::infra::remote::qr_svg::encode_qr_svg_data_url;
use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;

const PAIRING_CODE_TTL_SECS: f64 = 300.0;
const WS_TICKET_TTL_SECS: f64 = 30.0;
const LOCAL_SESSION_TTL_SECS: f64 = 3600.0;
const LAST_SEEN_TOUCH_INTERVAL_SECS: f64 = 60.0;
const PAIR_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

#[derive(Debug, Clone, Serialize)]
pub struct RemoteDeviceInfo {
    pub id: String,
    pub device_name: String,
    pub user_id: String,
    pub created_at: f64,
    pub last_seen_at: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemotePairingOffer {
    pub pairing_code: String,
    pub pair_url: String,
    pub expires_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qr_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemotePairResponse {
    pub device_id: String,
    pub device_token: String,
    pub user_id: String,
    pub node_name: String,
}

#[derive(Debug, Clone)]
pub struct AuthenticatedDevice {
    pub device_id: String,
    pub user_id: String,
    pub device_name: String,
}

struct PendingPairing {
    expires_at: f64,
    user_id: String,
}

struct PendingWsTicket {
    device: AuthenticatedDevice,
    expires_at: f64,
}

struct LocalSessionEntry {
    boot_instance: String,
    client_name: String,
    expires_at: f64,
}

/// Manages single-use QR pairing codes, persistent SHA-256-hashed device Bearer tokens in SQLite,
/// short-lived OS-authenticated local-channel session tokens (`one_loc_*`), 30-second one-time
/// WebSocket tickets, and `client_msg_id` send deduplication.
pub struct RemoteAuthManager {
    db: Database,
    node_id: String,
    node_name: String,
    local_admin_token: String,
    local_sessions: Mutex<HashMap<String, LocalSessionEntry>>,
    pairings: Mutex<HashMap<String, PendingPairing>>,
    ws_tickets: Mutex<HashMap<String, PendingWsTicket>>,
    last_touched: Mutex<HashMap<String, f64>>,
}

impl RemoteAuthManager {
    pub fn new(db: Database, node_id: String, node_name: String) -> Self {
        Self {
            db,
            node_id,
            node_name,
            local_admin_token: format!("one_adm_{}", random_hex(32)),
            local_sessions: Mutex::new(HashMap::new()),
            pairings: Mutex::new(HashMap::new()),
            ws_tickets: Mutex::new(HashMap::new()),
            last_touched: Mutex::new(HashMap::new()),
        }
    }

    /// Ephemeral per-process administrative token reserved strictly for local host management
    /// channels (never minted for paired remote devices).
    pub fn local_admin_token(&self) -> &str {
        &self.local_admin_token
    }

    /// Mint a short-lived local session token (`one_loc_*`) strictly after the caller has passed
    /// OS-level peer verification over the Protected Local Channel (Unix UDS peer UID / Windows
    /// Named Pipe current-user DACL). Returns `(token, ttl_secs)`.
    pub fn issue_local_session_token(&self, boot_instance: &str, client_name: &str) -> (String, u64) {
        let now = now_epoch();
        let token = format!("one_loc_{}", random_hex(32));
        let clean_name = {
            let trimmed = client_name.trim();
            if trimmed.is_empty() {
                "One Desktop".to_string()
            } else {
                trimmed.chars().take(64).collect()
            }
        };
        let mut guard = self
            .local_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| v.expires_at > now);
        guard.insert(
            token.clone(),
            LocalSessionEntry {
                boot_instance: boot_instance.to_string(),
                client_name: clean_name,
                expires_at: now + LOCAL_SESSION_TTL_SECS,
            },
        );
        (token, LOCAL_SESSION_TTL_SECS as u64)
    }

    /// Validate a short-lived `one_loc_*` local session token minted via the Protected Local Channel.
    pub fn verify_local_session_token(&self, candidate: &str) -> Option<AuthenticatedDevice> {
        let token = candidate.trim();
        if !token.starts_with("one_loc_") {
            return None;
        }
        let now = now_epoch();
        let mut guard = self
            .local_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| v.expires_at > now);
        let entry = guard.get(token)?;
        Some(AuthenticatedDevice {
            device_id: format!("local_desktop:{}", entry.boot_instance),
            user_id: "owner".to_string(),
            device_name: entry.client_name.clone(),
        })
    }

    /// Revoke all ephemeral local session tokens (used during maintenance / shutdown).
    pub fn revoke_all_local_session_tokens(&self) {
        self.local_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn is_local_admin_token(&self, candidate: &str) -> bool {
        let trimmed = candidate.trim();
        constant_time_eq(trimmed.as_bytes(), self.local_admin_token.as_bytes())
            || self.verify_local_session_token(trimmed).is_some()
    }

    pub fn is_local_admin_header(&self, auth_header: Option<&str>) -> bool {
        auth_header
            .and_then(|raw| raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")))
            .map(|token| self.is_local_admin_token(token))
            .unwrap_or(false)
    }

    /// Verify either a loopback OS-authenticated local-admin / local-session credential
    /// (`is_local_admin = true`) or a paired remote device Bearer token (`is_local_admin = false`).
    pub fn verify_bearer_or_local_header(
        &self,
        peer: std::net::SocketAddr,
        auth_header: Option<&str>,
    ) -> AppResult<(AuthenticatedDevice, bool)> {
        let token = auth_header
            .and_then(|raw| raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::forbidden("remote.unauthorized"))?;

        if peer.ip().is_loopback() {
            if let Some(local_dev) = self.verify_local_session_token(token) {
                return Ok((local_dev, true));
            }
            if constant_time_eq(token.as_bytes(), self.local_admin_token.as_bytes()) {
                return Ok((
                    AuthenticatedDevice {
                        device_id: "local_admin".to_string(),
                        user_id: "owner".to_string(),
                        device_name: "Local Admin".to_string(),
                    },
                    true,
                ));
            }
        }

        let dev = self.verify_raw_token(token)?;
        Ok((dev, false))
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    pub fn node_name(&self) -> &str {
        &self.node_name
    }

    /// Generate a fresh single-use pairing code (5 min TTL) and scannable SVG QR data URL.
    pub fn create_pairing_offer(&self, public_base_url: &str) -> RemotePairingOffer {
        let now = now_epoch();
        let expires_at_f = now + PAIRING_CODE_TTL_SECS;
        let display_code = generate_pairing_code();
        let normalized_key = normalize_pairing_code(&display_code);

        {
            let mut guard = self.pairings.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|_, v| v.expires_at > now);
            guard.insert(
                normalized_key,
                PendingPairing {
                    expires_at: expires_at_f,
                    user_id: "owner".to_string(),
                },
            );
        }

        let clean_base = public_base_url.trim().trim_end_matches('/');
        let pair_url = if clean_base.is_empty() {
            format!("#pair={display_code}")
        } else {
            format!("{clean_base}/#pair={display_code}")
        };
        let qr_data_url = encode_qr_svg_data_url(&pair_url);

        RemotePairingOffer {
            pairing_code: display_code,
            pair_url,
            expires_at: (expires_at_f * 1000.0) as i64,
            qr_data_url,
        }
    }

    /// Consume a single-use pairing code and mint a long-lived device Bearer token persisted in SQLite.
    pub fn exchange_pairing_code(
        &self,
        raw_code: &str,
        device_name: &str,
    ) -> AppResult<RemotePairResponse> {
        let now = now_epoch();
        let key = normalize_pairing_code(raw_code);
        if key.is_empty() {
            return Err(AppError::forbidden("remote.invalid_pairing_code"));
        }

        let pending = {
            let mut guard = self.pairings.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|_, v| v.expires_at > now);
            guard.remove(&key)
        };
        let Some(pending) = pending else {
            return Err(AppError::forbidden("remote.invalid_pairing_code"));
        };

        let device_id = format!("dev_{}", random_hex(8));
        let raw_token = format!("one_dev_{}", random_hex(32));
        let token_hash = sha256_hex(&raw_token);
        let clean_name = {
            let trimmed = device_name.trim();
            if trimmed.is_empty() {
                "Mobile Web".to_string()
            } else {
                trimmed.chars().take(64).collect()
            }
        };

        {
            let conn = self.db.lock();
            conn.execute(
                "INSERT INTO remote_devices (id, device_name, token_hash, user_id, created_at, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![device_id, clean_name, token_hash, pending.user_id, now, now],
            )?;
        }

        Ok(RemotePairResponse {
            device_id,
            device_token: raw_token,
            user_id: pending.user_id,
            node_name: self.node_name.clone(),
        })
    }

    /// Verify an `Authorization: Bearer <token>` header against active SQLite `remote_devices`.
    pub fn verify_bearer_header(&self, auth_header: Option<&str>) -> AppResult<AuthenticatedDevice> {
        let token = auth_header
            .and_then(|raw| raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::forbidden("remote.unauthorized"))?;
        self.verify_raw_token(token)
    }

    pub fn verify_raw_token(&self, token: &str) -> AppResult<AuthenticatedDevice> {
        let token_hash = sha256_hex(token.trim());
        let found: Option<(String, String, String)> = {
            let conn = self.db.lock();
            conn.query_row(
                "SELECT id, device_name, user_id FROM remote_devices
                 WHERE token_hash = ?1 AND revoked_at IS NULL",
                params![token_hash],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
        };

        let Some((device_id, device_name, user_id)) = found else {
            return Err(AppError::forbidden("remote.unauthorized"));
        };

        self.touch_device_throttled(&device_id);

        Ok(AuthenticatedDevice {
            device_id,
            user_id,
            device_name,
        })
    }

    fn touch_device_throttled(&self, device_id: &str) {
        let now = now_epoch();
        let should_update = {
            let mut guard = self.last_touched.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get(device_id) {
                Some(&prev) if now - prev < LAST_SEEN_TOUCH_INTERVAL_SECS => false,
                _ => {
                    guard.insert(device_id.to_string(), now);
                    true
                }
            }
        };
        if should_update {
            let conn = self.db.lock();
            let _ = conn.execute(
                "UPDATE remote_devices SET last_seen_at = ?1 WHERE id = ?2",
                params![now, device_id],
            );
        }
    }

    /// Mint a 30-second single-use WebSocket upgrade ticket so long-lived tokens never enter URLs.
    pub fn issue_ws_ticket(&self, device: AuthenticatedDevice) -> String {
        let now = now_epoch();
        let ticket = format!("wst_{}", random_hex(24));
        let mut guard = self.ws_tickets.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| v.expires_at > now);
        guard.insert(
            ticket.clone(),
            PendingWsTicket {
                device,
                expires_at: now + WS_TICKET_TTL_SECS,
            },
        );
        ticket
    }

    /// Consume a single-use WebSocket ticket during `GET /api/ws/events?ticket=...`.
    pub fn consume_ws_ticket(&self, ticket: &str) -> AppResult<AuthenticatedDevice> {
        let now = now_epoch();
        let mut guard = self.ws_tickets.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| v.expires_at > now);
        guard
            .remove(ticket.trim())
            .map(|entry| entry.device)
            .ok_or_else(|| AppError::forbidden("remote.invalid_ws_ticket"))
    }

    pub fn list_devices(&self) -> AppResult<Vec<RemoteDeviceInfo>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, device_name, user_id, created_at, last_seen_at
             FROM remote_devices
             WHERE revoked_at IS NULL
             ORDER BY last_seen_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(RemoteDeviceInfo {
                id: row.get(0)?,
                device_name: row.get(1)?,
                user_id: row.get(2)?,
                created_at: row.get(3)?,
                last_seen_at: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn revoke_device(&self, device_id: &str) -> AppResult<bool> {
        let now = now_epoch();
        let conn = self.db.lock();
        let affected = conn.execute(
            "UPDATE remote_devices SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![now, device_id.trim()],
        )?;
        Ok(affected > 0)
    }

    /// Check if a mobile retry with `client_msg_id` has already persisted a message.
    pub fn lookup_idempotent_message(&self, client_msg_id: &str) -> AppResult<Option<(String, i64)>> {
        let trimmed = client_msg_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let conn = self.db.lock();
        conn.query_row(
            "SELECT room_id, message_id FROM remote_idempotency WHERE client_msg_id = ?1",
            params![trimmed],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn record_idempotent_message(
        &self,
        client_msg_id: &str,
        room_id: &str,
        message_id: i64,
    ) -> AppResult<()> {
        let trimmed = client_msg_id.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let now = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            "INSERT OR IGNORE INTO remote_idempotency (client_msg_id, room_id, message_id, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![trimmed, room_id, message_id, now],
        )?;
        // Prune idempotency records older than 7 days opportunistically.
        let cutoff = now - 7.0 * 86400.0;
        let _ = conn.execute(
            "DELETE FROM remote_idempotency WHERE created_at < ?1",
            params![cutoff],
        );
        Ok(())
    }
}

pub fn resolve_node_identity(data_dir: &std::path::Path) -> (String, String) {
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().trim_end_matches(".local").to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "One Host".to_string());

    let id_hash = sha256_hex(&format!("{}::{}", host, data_dir.display()));
    let node_id = format!("node_{}", &id_hash[..12]);
    (node_id, host)
}

fn generate_pairing_code() -> String {
    let mut rng = rand::rng();
    let mut raw = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            raw.push('-');
        }
        let idx = rng.random_range(0..PAIR_ALPHABET.len());
        raw.push(PAIR_ALPHABET[idx] as char);
    }
    raw
}

fn normalize_pairing_code(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn random_hex(num_bytes: usize) -> String {
    let mut rng = rand::rng();
    let mut bytes = vec![0u8; num_bytes];
    rng.fill(&mut bytes[..]);
    hex::encode(bytes)
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
