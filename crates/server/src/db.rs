use chrono::Utc;
use dump_crypto::{hash_redeem_code, hash_session_token, random_token_b64};
use dump_protocol::{CodeType, DeviceInfo, LocationPrecision, PeerSummary, Platform};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("invalid or expired redeem code")]
    InvalidCode,
    #[error("cannot pair with your own account")]
    SelfPairNotAllowed,
    #[error("peer link not found")]
    PeerNotFound,
    #[error("device not found")]
    DeviceNotFound,
    #[error("unauthorized")]
    Unauthorized,
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user_id: Uuid,
    pub device_id: Uuid,
    pub callsign: String,
    pub device_label: String,
}

#[derive(Debug, Clone)]
pub struct QueuedEnvelope {
    pub id: i64,
    pub msg_id: Uuid,
    pub sender_user_id: Uuid,
    pub sender_device_id: Uuid,
    pub recipient_device_id: Uuid,
    pub sender_x25519_pubkey: String,
    pub nonce: String,
    pub ciphertext: String,
    pub created_at_ms: i64,
}

pub struct Database {
    conn: Mutex<Connection>,
    pepper: String,
}

impl Database {
    pub fn open<P: AsRef<Path>>(path: P, env_pepper: Option<String>) -> Result<Self, DbError> {
        let conn = Connection::open(path)?;
        Self::init(conn, env_pepper)
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, Some("test-pepper".to_string()))
    }

    fn init(conn: Connection, env_pepper: Option<String>) -> Result<Self, DbError> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS users (
                id TEXT PRIMARY KEY,
                callsign TEXT NOT NULL,
                invited_by TEXT,
                created_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS devices (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                label TEXT NOT NULL,
                platform TEXT NOT NULL,
                ed25519_pubkey TEXT NOT NULL,
                x25519_pubkey TEXT NOT NULL,
                last_seen_ms INTEGER NOT NULL,
                created_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sessions (
                token_hash TEXT PRIMARY KEY,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS redeem_codes (
                code_hash TEXT PRIMARY KEY,
                code_type TEXT NOT NULL,
                issuer_user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
                redeemed_by_user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL,
                redeemed_at_ms INTEGER
            );

            CREATE TABLE IF NOT EXISTS peer_links (
                user_a TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                user_b TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                share_mode_a TEXT NOT NULL DEFAULT 'live',
                share_mode_b TEXT NOT NULL DEFAULT 'live',
                created_at_ms INTEGER NOT NULL,
                PRIMARY KEY (user_a, user_b)
            );

            CREATE TABLE IF NOT EXISTS offline_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                msg_id TEXT NOT NULL,
                sender_user_id TEXT NOT NULL,
                sender_device_id TEXT NOT NULL,
                recipient_device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
                sender_x25519_pubkey TEXT NOT NULL,
                nonce TEXT NOT NULL,
                ciphertext TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_offline_recipient ON offline_queue(recipient_device_id, id);
            CREATE INDEX IF NOT EXISTS idx_devices_user ON devices(user_id);
            ",
        )?;

        let pepper = match env_pepper {
            Some(p) if !p.is_empty() => p,
            _ => {
                let existing: Option<String> = conn
                    .query_row("SELECT value FROM meta WHERE key = 'code_pepper'", [], |r| {
                        r.get(0)
                    })
                    .optional()?;
                match existing {
                    Some(p) => p,
                    None => {
                        let fresh = random_token_b64(32);
                        conn.execute(
                            "INSERT INTO meta (key, value) VALUES ('code_pepper', ?1)",
                            params![fresh],
                        )?;
                        fresh
                    }
                }
            }
        };

        Ok(Self {
            conn: Mutex::new(conn),
            pepper,
        })
    }

    pub fn has_any_users_or_active_root(&self) -> Result<bool, DbError> {
        let conn = self.conn.lock().unwrap();
        let user_count: i64 = conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
        if user_count > 0 {
            return Ok(true);
        }
        let now = Utc::now().timestamp_millis();
        let root_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM redeem_codes WHERE code_type = 'ROOT' AND redeemed_at_ms IS NULL AND expires_at_ms > ?1",
            params![now],
            |r| r.get(0),
        )?;
        Ok(root_count > 0)
    }

    pub fn insert_redeem_code(
        &self,
        plaintext_code: &str,
        code_type: CodeType,
        issuer_user_id: Option<Uuid>,
        ttl_secs: u64,
    ) -> Result<i64, DbError> {
        let now = Utc::now().timestamp_millis();
        let expires_at_ms = now + (ttl_secs as i64 * 1000);
        let code_hash = hash_redeem_code(plaintext_code, &self.pepper);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO redeem_codes (code_hash, code_type, issuer_user_id, created_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                code_hash,
                code_type.prefix(),
                issuer_user_id.map(|u| u.to_string()),
                now,
                expires_at_ms
            ],
        )?;
        Ok(expires_at_ms)
    }

    /// Atomically redeems a `ROOT` or `INV` code, creating a new account + first device + session.
    /// If the code is `INV`, automatically inserts a mutual peer link with the inviter.
    /// Returns `(AuthContext, auth_token, optional_inviter_user_id)`.
    pub fn redeem_onboarding(
        &self,
        plaintext_code: &str,
        callsign: &str,
        device_label: &str,
        platform: Platform,
        ed25519_pubkey: &str,
        x25519_pubkey: &str,
    ) -> Result<(AuthContext, String, Option<Uuid>), DbError> {
        let now = Utc::now().timestamp_millis();
        let code_hash = hash_redeem_code(plaintext_code, &self.pepper);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let row: Option<(String, Option<String>, i64, Option<i64>)> = tx
            .query_row(
                "SELECT code_type, issuer_user_id, expires_at_ms, redeemed_at_ms
                 FROM redeem_codes WHERE code_hash = ?1",
                params![code_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;

        let (code_type_str, issuer_str, expires_at_ms, redeemed_at_ms) =
            row.ok_or(DbError::InvalidCode)?;
        if redeemed_at_ms.is_some() || expires_at_ms <= now {
            return Err(DbError::InvalidCode);
        }
        if code_type_str != "ROOT" && code_type_str != "INV" {
            return Err(DbError::InvalidCode);
        }

        let inviter_id = issuer_str
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let user_id = Uuid::now_v7();
        let device_id = Uuid::now_v7();

        tx.execute(
            "INSERT INTO users (id, callsign, invited_by, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![
                user_id.to_string(),
                callsign,
                inviter_id.map(|u| u.to_string()),
                now
            ],
        )?;

        let changed = tx.execute(
            "UPDATE redeem_codes SET redeemed_by_user_id = ?1, redeemed_at_ms = ?2
             WHERE code_hash = ?3 AND redeemed_at_ms IS NULL",
            params![user_id.to_string(), now, code_hash],
        )?;
        if changed != 1 {
            return Err(DbError::InvalidCode);
        }

        tx.execute(
            "INSERT INTO devices (id, user_id, label, platform, ed25519_pubkey, x25519_pubkey, last_seen_ms, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                device_id.to_string(),
                user_id.to_string(),
                device_label,
                platform_to_str(platform),
                ed25519_pubkey,
                x25519_pubkey,
                now,
                now
            ],
        )?;

        if code_type_str == "INV" {
            if let Some(inviter) = inviter_id {
                let (ua, ub) = ordered_pair(inviter, user_id);
                tx.execute(
                    "INSERT OR IGNORE INTO peer_links (user_a, user_b, share_mode_a, share_mode_b, created_at_ms)
                     VALUES (?1, ?2, 'live', 'live', ?3)",
                    params![ua.to_string(), ub.to_string(), now],
                )?;
            }
        }

        let raw_token = random_token_b64(32);
        let token_hash = hash_session_token(&raw_token);
        let session_exp = now + 30 * 24 * 3600 * 1000;
        tx.execute(
            "INSERT INTO sessions (token_hash, user_id, device_id, created_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                token_hash,
                user_id.to_string(),
                device_id.to_string(),
                now,
                session_exp
            ],
        )?;

        tx.commit()?;

        Ok((
            AuthContext {
                user_id,
                device_id,
                callsign: callsign.to_string(),
                device_label: device_label.to_string(),
            },
            raw_token,
            if code_type_str == "INV" {
                inviter_id
            } else {
                None
            },
        ))
    }

    /// Atomically redeems a `LINK` code to attach a new device (e.g., `iphone`, `mac`)
    /// to an existing Dump account.
    pub fn redeem_device_link(
        &self,
        plaintext_code: &str,
        device_label: &str,
        platform: Platform,
        ed25519_pubkey: &str,
        x25519_pubkey: &str,
    ) -> Result<(AuthContext, String), DbError> {
        let now = Utc::now().timestamp_millis();
        let code_hash = hash_redeem_code(plaintext_code, &self.pepper);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let row: Option<(String, Option<String>, i64, Option<i64>)> = tx
            .query_row(
                "SELECT code_type, issuer_user_id, expires_at_ms, redeemed_at_ms
                 FROM redeem_codes WHERE code_hash = ?1",
                params![code_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;

        let (code_type_str, issuer_str, expires_at_ms, redeemed_at_ms) =
            row.ok_or(DbError::InvalidCode)?;
        if code_type_str != "LINK" || redeemed_at_ms.is_some() || expires_at_ms <= now {
            return Err(DbError::InvalidCode);
        }

        let user_id = issuer_str
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or(DbError::InvalidCode)?;

        let callsign: String = tx
            .query_row(
                "SELECT callsign FROM users WHERE id = ?1",
                params![user_id.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(DbError::InvalidCode)?;

        let changed = tx.execute(
            "UPDATE redeem_codes SET redeemed_by_user_id = ?1, redeemed_at_ms = ?2
             WHERE code_hash = ?3 AND redeemed_at_ms IS NULL",
            params![user_id.to_string(), now, code_hash],
        )?;
        if changed != 1 {
            return Err(DbError::InvalidCode);
        }

        let device_id = Uuid::now_v7();
        tx.execute(
            "INSERT INTO devices (id, user_id, label, platform, ed25519_pubkey, x25519_pubkey, last_seen_ms, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                device_id.to_string(),
                user_id.to_string(),
                device_label,
                platform_to_str(platform),
                ed25519_pubkey,
                x25519_pubkey,
                now,
                now
            ],
        )?;

        let raw_token = random_token_b64(32);
        let token_hash = hash_session_token(&raw_token);
        let session_exp = now + 30 * 24 * 3600 * 1000;
        tx.execute(
            "INSERT INTO sessions (token_hash, user_id, device_id, created_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                token_hash,
                user_id.to_string(),
                device_id.to_string(),
                now,
                session_exp
            ],
        )?;

        tx.commit()?;

        Ok((
            AuthContext {
                user_id,
                device_id,
                callsign,
                device_label: device_label.to_string(),
            },
            raw_token,
        ))
    }

    /// Atomically redeems a `PAIR` code between two existing users.
    /// Returns the issuer's `user_id` (the newly linked peer).
    pub fn redeem_pair_code(&self, redeemer_user_id: Uuid, plaintext_code: &str) -> Result<Uuid, DbError> {
        let now = Utc::now().timestamp_millis();
        let code_hash = hash_redeem_code(plaintext_code, &self.pepper);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let row: Option<(String, Option<String>, i64, Option<i64>)> = tx
            .query_row(
                "SELECT code_type, issuer_user_id, expires_at_ms, redeemed_at_ms
                 FROM redeem_codes WHERE code_hash = ?1",
                params![code_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;

        let (code_type_str, issuer_str, expires_at_ms, redeemed_at_ms) =
            row.ok_or(DbError::InvalidCode)?;
        if code_type_str != "PAIR" || redeemed_at_ms.is_some() || expires_at_ms <= now {
            return Err(DbError::InvalidCode);
        }

        let issuer_id = issuer_str
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or(DbError::InvalidCode)?;
        if issuer_id == redeemer_user_id {
            return Err(DbError::SelfPairNotAllowed);
        }

        let changed = tx.execute(
            "UPDATE redeem_codes SET redeemed_by_user_id = ?1, redeemed_at_ms = ?2
             WHERE code_hash = ?3 AND redeemed_at_ms IS NULL",
            params![redeemer_user_id.to_string(), now, code_hash],
        )?;
        if changed != 1 {
            return Err(DbError::InvalidCode);
        }

        let (ua, ub) = ordered_pair(issuer_id, redeemer_user_id);
        tx.execute(
            "INSERT OR IGNORE INTO peer_links (user_a, user_b, share_mode_a, share_mode_b, created_at_ms)
             VALUES (?1, ?2, 'live', 'live', ?3)",
            params![ua.to_string(), ub.to_string(), now],
        )?;

        tx.commit()?;
        Ok(issuer_id)
    }

    pub fn authenticate_token(&self, raw_token: &str) -> Result<AuthContext, DbError> {
        let now = Utc::now().timestamp_millis();
        let token_hash = hash_session_token(raw_token);
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, String, String, String, i64)> = conn
            .query_row(
                "SELECT s.user_id, s.device_id, u.callsign, d.label, s.expires_at_ms
                 FROM sessions s
                 JOIN users u ON u.id = s.user_id
                 JOIN devices d ON d.id = s.device_id
                 WHERE s.token_hash = ?1",
                params![token_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        let (uid, did, callsign, label, expires_at_ms) = row.ok_or(DbError::Unauthorized)?;
        if expires_at_ms <= now {
            return Err(DbError::Unauthorized);
        }

        Ok(AuthContext {
            user_id: Uuid::parse_str(&uid).map_err(|_| DbError::Unauthorized)?,
            device_id: Uuid::parse_str(&did).map_err(|_| DbError::Unauthorized)?,
            callsign,
            device_label: label,
        })
    }

    pub fn get_device_auth_info(&self, device_id: Uuid) -> Result<(AuthContext, String), DbError> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT d.user_id, u.callsign, d.label, d.ed25519_pubkey
                 FROM devices d JOIN users u ON u.id = d.user_id
                 WHERE d.id = ?1",
                params![device_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;

        let (uid, callsign, label, ed_pub) = row.ok_or(DbError::DeviceNotFound)?;
        Ok((
            AuthContext {
                user_id: Uuid::parse_str(&uid).map_err(|_| DbError::DeviceNotFound)?,
                device_id,
                callsign,
                device_label: label,
            },
            ed_pub,
        ))
    }

    pub fn create_session(&self, user_id: Uuid, device_id: Uuid) -> Result<String, DbError> {
        let now = Utc::now().timestamp_millis();
        let raw_token = random_token_b64(32);
        let token_hash = hash_session_token(&raw_token);
        let session_exp = now + 30 * 24 * 3600 * 1000;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, device_id, created_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                token_hash,
                user_id.to_string(),
                device_id.to_string(),
                now,
                session_exp
            ],
        )?;
        Ok(raw_token)
    }

    pub fn touch_device_last_seen(&self, device_id: Uuid) -> Result<(), DbError> {
        let now = Utc::now().timestamp_millis();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE devices SET last_seen_ms = ?1 WHERE id = ?2",
            params![now, device_id.to_string()],
        )?;
        Ok(())
    }

    pub fn get_user_devices(
        &self,
        user_id: Uuid,
        online_devices: &HashSet<Uuid>,
    ) -> Result<Vec<DeviceInfo>, DbError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, user_id, label, platform, ed25519_pubkey, x25519_pubkey, last_seen_ms
             FROM devices WHERE user_id = ?1 ORDER BY created_at_ms ASC",
        )?;
        let rows = stmt.query_map(params![user_id.to_string()], |r| {
            let id_str: String = r.get(0)?;
            let uid_str: String = r.get(1)?;
            let label: String = r.get(2)?;
            let plat: String = r.get(3)?;
            let ed: String = r.get(4)?;
            let x: String = r.get(5)?;
            let last_seen_ms: i64 = r.get(6)?;
            Ok((id_str, uid_str, label, plat, ed, x, last_seen_ms))
        })?;

        let mut out = Vec::new();
        for item in rows {
            let (id_str, uid_str, label, plat, ed, x, last_seen_ms) = item?;
            let device_id = Uuid::parse_str(&id_str).unwrap_or_default();
            let uid = Uuid::parse_str(&uid_str).unwrap_or_default();
            out.push(DeviceInfo {
                device_id,
                user_id: uid,
                label,
                platform: str_to_platform(&plat),
                ed25519_pubkey: ed,
                x25519_pubkey: x,
                online: online_devices.contains(&device_id),
                last_seen_ms,
            });
        }
        Ok(out)
    }

    pub fn get_peers_for_user(
        &self,
        user_id: Uuid,
        online_devices: &HashSet<Uuid>,
    ) -> Result<Vec<PeerSummary>, DbError> {
        let uid_str = user_id.to_string();
        let peer_rows: Vec<(Uuid, String, LocationPrecision, i64)> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT
                    CASE WHEN pl.user_a = ?1 THEN pl.user_b ELSE pl.user_a END AS peer_id,
                    u.callsign,
                    CASE WHEN pl.user_a = ?1 THEN pl.share_mode_a ELSE pl.share_mode_b END AS my_mode,
                    pl.created_at_ms
                 FROM peer_links pl
                 JOIN users u ON u.id = (CASE WHEN pl.user_a = ?1 THEN pl.user_b ELSE pl.user_a END)
                 WHERE pl.user_a = ?1 OR pl.user_b = ?1
                 ORDER BY pl.created_at_ms ASC",
            )?;
            let mapped = stmt.query_map(params![uid_str], |r| {
                let pid: String = r.get(0)?;
                let callsign: String = r.get(1)?;
                let mode: String = r.get(2)?;
                let linked_at_ms: i64 = r.get(3)?;
                Ok((pid, callsign, mode, linked_at_ms))
            })?;
            let mut list = Vec::new();
            for row in mapped {
                let (pid, callsign, mode, linked_at_ms) = row?;
                if let Ok(uuid) = Uuid::parse_str(&pid) {
                    list.push((uuid, callsign, str_to_precision(&mode), linked_at_ms));
                }
            }
            list
        };

        let mut peers = Vec::with_capacity(peer_rows.len());
        for (peer_id, callsign, share_mode_from_me, linked_at_ms) in peer_rows {
            let devices = self.get_user_devices(peer_id, online_devices)?;
            peers.push(PeerSummary {
                user_id: peer_id,
                callsign,
                devices,
                share_mode_from_me,
                linked_at_ms,
            });
        }
        Ok(peers)
    }

    pub fn get_single_peer_summary(
        &self,
        viewer_user_id: Uuid,
        peer_user_id: Uuid,
        online_devices: &HashSet<Uuid>,
    ) -> Result<Option<PeerSummary>, DbError> {
        let peers = self.get_peers_for_user(viewer_user_id, online_devices)?;
        Ok(peers.into_iter().find(|p| p.user_id == peer_user_id))
    }

    pub fn are_peers(&self, a: Uuid, b: Uuid) -> Result<bool, DbError> {
        let (ua, ub) = ordered_pair(a, b);
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM peer_links WHERE user_a = ?1 AND user_b = ?2",
            params![ua.to_string(), ub.to_string()],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn get_device_owner(&self, device_id: Uuid) -> Result<Option<Uuid>, DbError> {
        let conn = self.conn.lock().unwrap();
        let res: Option<String> = conn
            .query_row(
                "SELECT user_id FROM devices WHERE id = ?1",
                params![device_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(res.and_then(|s| Uuid::parse_str(&s).ok()))
    }

    pub fn get_peer_ids(&self, user_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        let uid = user_id.to_string();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT CASE WHEN user_a = ?1 THEN user_b ELSE user_a END
             FROM peer_links WHERE user_a = ?1 OR user_b = ?1",
        )?;
        let rows = stmt.query_map(params![uid], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(u) = Uuid::parse_str(&r?) {
                out.push(u);
            }
        }
        Ok(out)
    }

    pub fn update_share_mode(
        &self,
        user_id: Uuid,
        peer_user_id: Option<Uuid>,
        mode: LocationPrecision,
    ) -> Result<(), DbError> {
        let mode_str = precision_to_str(mode);
        let uid = user_id.to_string();
        let conn = self.conn.lock().unwrap();
        match peer_user_id {
            Some(peer_id) => {
                let (ua, ub) = ordered_pair(user_id, peer_id);
                if ua == user_id {
                    conn.execute(
                        "UPDATE peer_links SET share_mode_a = ?1 WHERE user_a = ?2 AND user_b = ?3",
                        params![mode_str, ua.to_string(), ub.to_string()],
                    )?;
                } else {
                    conn.execute(
                        "UPDATE peer_links SET share_mode_b = ?1 WHERE user_a = ?2 AND user_b = ?3",
                        params![mode_str, ua.to_string(), ub.to_string()],
                    )?;
                }
            }
            None => {
                conn.execute(
                    "UPDATE peer_links SET share_mode_a = ?1 WHERE user_a = ?2",
                    params![mode_str, uid],
                )?;
                conn.execute(
                    "UPDATE peer_links SET share_mode_b = ?1 WHERE user_b = ?2",
                    params![mode_str, uid],
                )?;
            }
        }
        Ok(())
    }

    pub fn revoke_peer(&self, user_id: Uuid, peer_user_id: Uuid) -> Result<(), DbError> {
        let (ua, ub) = ordered_pair(user_id, peer_user_id);
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "DELETE FROM peer_links WHERE user_a = ?1 AND user_b = ?2",
            params![ua.to_string(), ub.to_string()],
        )?;
        if changed == 0 {
            return Err(DbError::PeerNotFound);
        }
        Ok(())
    }

    pub fn revoke_device(&self, user_id: Uuid, target_device_id: Uuid) -> Result<(), DbError> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "DELETE FROM devices WHERE id = ?1 AND user_id = ?2",
            params![target_device_id.to_string(), user_id.to_string()],
        )?;
        if changed == 0 {
            return Err(DbError::DeviceNotFound);
        }
        Ok(())
    }

    pub fn enqueue_offline_envelope(
        &self,
        msg_id: Uuid,
        sender_user_id: Uuid,
        sender_device_id: Uuid,
        recipient_device_id: Uuid,
        sender_x25519_pubkey: &str,
        nonce: &str,
        ciphertext: &str,
    ) -> Result<(), DbError> {
        let now = Utc::now().timestamp_millis();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO offline_queue (msg_id, sender_user_id, sender_device_id, recipient_device_id, sender_x25519_pubkey, nonce, ciphertext, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                msg_id.to_string(),
                sender_user_id.to_string(),
                sender_device_id.to_string(),
                recipient_device_id.to_string(),
                sender_x25519_pubkey,
                nonce,
                ciphertext,
                now
            ],
        )?;
        Ok(())
    }

    pub fn drain_offline_envelopes(&self, recipient_device_id: Uuid) -> Result<Vec<QueuedEnvelope>, DbError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let items: Vec<QueuedEnvelope> = {
            let mut stmt = tx.prepare(
                "SELECT id, msg_id, sender_user_id, sender_device_id, recipient_device_id, sender_x25519_pubkey, nonce, ciphertext, created_at_ms
                 FROM offline_queue WHERE recipient_device_id = ?1 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![recipient_device_id.to_string()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, i64>(8)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, mid, suid, sdid, rdid, spub, nonce, ct, ts) = row?;
                out.push(QueuedEnvelope {
                    id,
                    msg_id: Uuid::parse_str(&mid).unwrap_or_default(),
                    sender_user_id: Uuid::parse_str(&suid).unwrap_or_default(),
                    sender_device_id: Uuid::parse_str(&sdid).unwrap_or_default(),
                    recipient_device_id: Uuid::parse_str(&rdid).unwrap_or_default(),
                    sender_x25519_pubkey: spub,
                    nonce,
                    ciphertext: ct,
                    created_at_ms: ts,
                });
            }
            out
        };

        if !items.is_empty() {
            let max_id = items.last().unwrap().id;
            tx.execute(
                "DELETE FROM offline_queue WHERE recipient_device_id = ?1 AND id <= ?2",
                params![recipient_device_id.to_string(), max_id],
            )?;
        }
        tx.commit()?;
        Ok(items)
    }
}

fn ordered_pair(a: Uuid, b: Uuid) -> (Uuid, Uuid) {
    if a.as_bytes() <= b.as_bytes() {
        (a, b)
    } else {
        (b, a)
    }
}

fn platform_to_str(p: Platform) -> &'static str {
    match p {
        Platform::Macos => "macos",
        Platform::Windows => "windows",
        Platform::Ios => "ios",
        Platform::Android => "android",
        Platform::Linux => "linux",
        Platform::Unknown => "unknown",
    }
}

fn str_to_platform(s: &str) -> Platform {
    match s {
        "macos" => Platform::Macos,
        "windows" => Platform::Windows,
        "ios" => Platform::Ios,
        "android" => Platform::Android,
        "linux" => Platform::Linux,
        _ => Platform::Unknown,
    }
}

fn precision_to_str(p: LocationPrecision) -> &'static str {
    match p {
        LocationPrecision::Live => "live",
        LocationPrecision::Fuzzy => "fuzzy",
        LocationPrecision::Ghost => "ghost",
    }
}

fn str_to_precision(s: &str) -> LocationPrecision {
    match s {
        "fuzzy" => LocationPrecision::Fuzzy,
        "ghost" => LocationPrecision::Ghost,
        _ => LocationPrecision::Live,
    }
}
