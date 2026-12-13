use chrono::Utc;
use dump_crypto::{hash_redeem_code, hash_session_token, random_token_b64};
use dump_protocol::{
    ClientErrorReport, CodeType, DeviceInfo, GroupMember, GroupSummary, LocationPrecision,
    PeerSummary, Platform, StoredErrorReport,
};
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
    #[error("group not found")]
    GroupNotFound,
    #[error("forbidden")]
    Forbidden,
    #[error("only the first logged device can delete devices")]
    PrimaryDeviceRequired,
    #[error("cannot delete the first logged device")]
    CannotRevokePrimaryDevice,
    #[error("unauthorized")]
    Unauthorized,
    #[error("callsign already taken")]
    NameTaken,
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
    pub group_id: Option<Uuid>,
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

            CREATE TABLE IF NOT EXISTS groups (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                created_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                created_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS group_members (
                group_id TEXT NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                joined_at_ms INTEGER NOT NULL,
                PRIMARY KEY (group_id, user_id)
            );

            CREATE TABLE IF NOT EXISTS client_error_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id TEXT,
                device_id TEXT,
                callsign TEXT,
                device_label TEXT,
                platform TEXT NOT NULL,
                app_version TEXT NOT NULL,
                os_info TEXT,
                level TEXT NOT NULL,
                source TEXT NOT NULL,
                message TEXT NOT NULL,
                stack TEXT,
                context TEXT,
                client_ts_ms INTEGER NOT NULL,
                received_at_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_offline_recipient ON offline_queue(recipient_device_id, id);
            CREATE INDEX IF NOT EXISTS idx_devices_user ON devices(user_id);
            CREATE INDEX IF NOT EXISTS idx_group_members_user ON group_members(user_id);
            CREATE INDEX IF NOT EXISTS idx_client_error_logs_received ON client_error_logs(received_at_ms DESC, id DESC);
            ",
        )?;

        // Additive migrations for existing databases
        let _ = conn.execute("ALTER TABLE redeem_codes ADD COLUMN target_group_id TEXT", []);
        let _ = conn.execute("ALTER TABLE offline_queue ADD COLUMN group_id TEXT", []);
        let _ = conn.execute("ALTER TABLE users ADD COLUMN theme TEXT NOT NULL DEFAULT 'phosphor'", []);
        let _ = conn.execute(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_users_callsign_ci ON users(LOWER(callsign))",
            [],
        );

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

        let existing_name: i64 = tx.query_row(
            "SELECT COUNT(*) FROM users WHERE LOWER(callsign) = LOWER(?1)",
            params![callsign],
            |r| r.get(0),
        )?;
        if existing_name > 0 {
            return Err(DbError::NameTaken);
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
             FROM devices WHERE user_id = ?1 ORDER BY created_at_ms ASC, id ASC",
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

    pub fn get_user_invite_meta(&self, user_id: Uuid) -> Result<(Option<String>, u64, i64), DbError> {
        let uid_str = user_id.to_string();
        let conn = self.conn.lock().unwrap();
        let row: Option<(Option<String>, i64, i64)> = conn
            .query_row(
                "SELECT inv.callsign,
                        (SELECT COUNT(*) FROM users ch WHERE ch.invited_by = u.id) AS invited_count,
                        u.created_at_ms
                 FROM users u
                 LEFT JOIN users inv ON inv.id = u.invited_by
                 WHERE u.id = ?1",
                params![uid_str],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(match row {
            Some((inviter, count, joined_at_ms)) => (inviter, count.max(0) as u64, joined_at_ms),
            None => (None, 0, 0),
        })
    }

    pub fn get_user_theme(&self, user_id: Uuid) -> Result<String, DbError> {
        let conn = self.conn.lock().unwrap();
        let theme: Option<String> = conn
            .query_row(
                "SELECT theme FROM users WHERE id = ?1",
                params![user_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(theme.unwrap_or_else(|| "phosphor".to_string()))
    }

    pub fn set_user_theme(&self, user_id: Uuid, theme: &str) -> Result<(), DbError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE users SET theme = ?1 WHERE id = ?2",
            params![theme, user_id.to_string()],
        )?;
        Ok(())
    }

    pub fn get_peers_for_user(
        &self,
        user_id: Uuid,
        online_devices: &HashSet<Uuid>,
    ) -> Result<Vec<PeerSummary>, DbError> {
        let uid_str = user_id.to_string();
        let peer_rows: Vec<(Uuid, String, LocationPrecision, i64, Option<String>, u64, i64)> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT
                    CASE WHEN pl.user_a = ?1 THEN pl.user_b ELSE pl.user_a END AS peer_id,
                    u.callsign,
                    CASE WHEN pl.user_a = ?1 THEN pl.share_mode_a ELSE pl.share_mode_b END AS my_mode,
                    pl.created_at_ms,
                    inv.callsign AS invited_by_callsign,
                    (SELECT COUNT(*) FROM users ch WHERE ch.invited_by = u.id) AS invited_count,
                    u.created_at_ms AS joined_at_ms
                 FROM peer_links pl
                 JOIN users u ON u.id = (CASE WHEN pl.user_a = ?1 THEN pl.user_b ELSE pl.user_a END)
                 LEFT JOIN users inv ON inv.id = u.invited_by
                 WHERE pl.user_a = ?1 OR pl.user_b = ?1
                 ORDER BY pl.created_at_ms ASC",
            )?;
            let mapped = stmt.query_map(params![uid_str], |r| {
                let pid: String = r.get(0)?;
                let callsign: String = r.get(1)?;
                let mode: String = r.get(2)?;
                let linked_at_ms: i64 = r.get(3)?;
                let invited_by_callsign: Option<String> = r.get(4)?;
                let invited_count: i64 = r.get(5)?;
                let joined_at_ms: i64 = r.get(6)?;
                Ok((
                    pid,
                    callsign,
                    mode,
                    linked_at_ms,
                    invited_by_callsign,
                    invited_count,
                    joined_at_ms,
                ))
            })?;
            let mut list = Vec::new();
            for row in mapped {
                let (
                    pid,
                    callsign,
                    mode,
                    linked_at_ms,
                    invited_by_callsign,
                    invited_count,
                    joined_at_ms,
                ) = row?;
                if let Ok(uuid) = Uuid::parse_str(&pid) {
                    list.push((
                        uuid,
                        callsign,
                        str_to_precision(&mode),
                        linked_at_ms,
                        invited_by_callsign,
                        invited_count.max(0) as u64,
                        joined_at_ms,
                    ));
                }
            }
            list
        };

        let mut peers = Vec::with_capacity(peer_rows.len());
        for (
            peer_id,
            callsign,
            share_mode_from_me,
            linked_at_ms,
            invited_by_callsign,
            invited_count,
            joined_at_ms,
        ) in peer_rows
        {
            let devices = self.get_user_devices(peer_id, online_devices)?;
            peers.push(PeerSummary {
                user_id: peer_id,
                callsign,
                devices,
                share_mode_from_me,
                linked_at_ms,
                invited_by_callsign,
                invited_count,
                joined_at_ms,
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

    pub fn revoke_device(
        &self,
        user_id: Uuid,
        requester_device_id: Uuid,
        target_device_id: Uuid,
    ) -> Result<(), DbError> {
        let conn = self.conn.lock().unwrap();
        let primary_id_str: Option<String> = conn
            .query_row(
                "SELECT id FROM devices WHERE user_id = ?1 ORDER BY created_at_ms ASC, id ASC LIMIT 1",
                params![user_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        let primary_id = primary_id_str
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or(DbError::DeviceNotFound)?;

        if requester_device_id != primary_id {
            return Err(DbError::PrimaryDeviceRequired);
        }
        if target_device_id == primary_id {
            return Err(DbError::CannotRevokePrimaryDevice);
        }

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
        group_id: Option<Uuid>,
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
            "INSERT INTO offline_queue (msg_id, group_id, sender_user_id, sender_device_id, recipient_device_id, sender_x25519_pubkey, nonce, ciphertext, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                msg_id.to_string(),
                group_id.map(|g| g.to_string()),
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
                "SELECT id, msg_id, group_id, sender_user_id, sender_device_id, recipient_device_id, sender_x25519_pubkey, nonce, ciphertext, created_at_ms
                 FROM offline_queue WHERE recipient_device_id = ?1 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![recipient_device_id.to_string()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, i64>(9)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, mid, gid_opt, suid, sdid, rdid, spub, nonce, ct, ts) = row?;
                out.push(QueuedEnvelope {
                    id,
                    msg_id: Uuid::parse_str(&mid).unwrap_or_default(),
                    group_id: gid_opt.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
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

    pub fn insert_group_redeem_code(
        &self,
        plaintext_code: &str,
        issuer_user_id: Uuid,
        group_id: Uuid,
        ttl_secs: u64,
    ) -> Result<i64, DbError> {
        let now = Utc::now().timestamp_millis();
        let expires_at_ms = now + (ttl_secs as i64 * 1000);
        let code_hash = hash_redeem_code(plaintext_code, &self.pepper);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO redeem_codes (code_hash, code_type, issuer_user_id, target_group_id, created_at_ms, expires_at_ms)
             VALUES (?1, 'GRP', ?2, ?3, ?4, ?5)",
            params![
                code_hash,
                issuer_user_id.to_string(),
                group_id.to_string(),
                now,
                expires_at_ms
            ],
        )?;
        Ok(expires_at_ms)
    }

    pub fn create_group(
        &self,
        creator_id: Uuid,
        name: &str,
        initial_member_ids: &[Uuid],
    ) -> Result<Uuid, DbError> {
        let now = Utc::now().timestamp_millis();
        let group_id = Uuid::now_v7();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO groups (id, name, created_by, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![group_id.to_string(), name, creator_id.to_string(), now],
        )?;
        tx.execute(
            "INSERT INTO group_members (group_id, user_id, joined_at_ms) VALUES (?1, ?2, ?3)",
            params![group_id.to_string(), creator_id.to_string(), now],
        )?;

        for &member_id in initial_member_ids {
            if member_id == creator_id {
                continue;
            }
            let (ua, ub) = ordered_pair(creator_id, member_id);
            let linked: i64 = tx.query_row(
                "SELECT COUNT(*) FROM peer_links WHERE user_a = ?1 AND user_b = ?2",
                params![ua.to_string(), ub.to_string()],
                |r| r.get(0),
            )?;
            if linked > 0 {
                tx.execute(
                    "INSERT OR IGNORE INTO group_members (group_id, user_id, joined_at_ms) VALUES (?1, ?2, ?3)",
                    params![group_id.to_string(), member_id.to_string(), now],
                )?;
            }
        }

        tx.commit()?;
        Ok(group_id)
    }

    pub fn add_group_member(
        &self,
        requester_id: Uuid,
        group_id: Uuid,
        target_user_id: Uuid,
    ) -> Result<(), DbError> {
        if !self.is_group_member(group_id, requester_id)? {
            return Err(DbError::Forbidden);
        }
        if !self.are_peers(requester_id, target_user_id)? {
            return Err(DbError::PeerNotFound);
        }
        let now = Utc::now().timestamp_millis();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO group_members (group_id, user_id, joined_at_ms) VALUES (?1, ?2, ?3)",
            params![group_id.to_string(), target_user_id.to_string(), now],
        )?;
        Ok(())
    }

    pub fn redeem_group_code(&self, redeemer_id: Uuid, plaintext_code: &str) -> Result<Uuid, DbError> {
        let now = Utc::now().timestamp_millis();
        let code_hash = hash_redeem_code(plaintext_code, &self.pepper);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let row: Option<(String, Option<String>, i64, Option<i64>)> = tx
            .query_row(
                "SELECT code_type, target_group_id, expires_at_ms, redeemed_at_ms
                 FROM redeem_codes WHERE code_hash = ?1",
                params![code_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;

        let (code_type_str, target_group_str, expires_at_ms, redeemed_at_ms) =
            row.ok_or(DbError::InvalidCode)?;
        if code_type_str != "GRP" || redeemed_at_ms.is_some() || expires_at_ms <= now {
            return Err(DbError::InvalidCode);
        }

        let group_id = target_group_str
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or(DbError::InvalidCode)?;

        let exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM groups WHERE id = ?1",
            params![group_id.to_string()],
            |r| r.get(0),
        )?;
        if exists == 0 {
            return Err(DbError::GroupNotFound);
        }

        let changed = tx.execute(
            "UPDATE redeem_codes SET redeemed_by_user_id = ?1, redeemed_at_ms = ?2
             WHERE code_hash = ?3 AND redeemed_at_ms IS NULL",
            params![redeemer_id.to_string(), now, code_hash],
        )?;
        if changed != 1 {
            return Err(DbError::InvalidCode);
        }

        tx.execute(
            "INSERT OR IGNORE INTO group_members (group_id, user_id, joined_at_ms) VALUES (?1, ?2, ?3)",
            params![group_id.to_string(), redeemer_id.to_string(), now],
        )?;

        tx.commit()?;
        Ok(group_id)
    }

    pub fn leave_group(&self, user_id: Uuid, group_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let changed = tx.execute(
            "DELETE FROM group_members WHERE group_id = ?1 AND user_id = ?2",
            params![group_id.to_string(), user_id.to_string()],
        )?;
        if changed == 0 {
            return Err(DbError::GroupNotFound);
        }

        let remaining: Vec<Uuid> = {
            let mut stmt = tx.prepare("SELECT user_id FROM group_members WHERE group_id = ?1")?;
            let rows = stmt.query_map(params![group_id.to_string()], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                if let Ok(u) = Uuid::parse_str(&r?) {
                    out.push(u);
                }
            }
            out
        };

        if remaining.is_empty() {
            tx.execute("DELETE FROM groups WHERE id = ?1", params![group_id.to_string()])?;
        }
        tx.commit()?;
        Ok(remaining)
    }

    pub fn is_group_member(&self, group_id: Uuid, user_id: Uuid) -> Result<bool, DbError> {
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM group_members WHERE group_id = ?1 AND user_id = ?2",
            params![group_id.to_string(), user_id.to_string()],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn get_group_member_ids(&self, group_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT user_id FROM group_members WHERE group_id = ?1")?;
        let rows = stmt.query_map(params![group_id.to_string()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(u) = Uuid::parse_str(&r?) {
                out.push(u);
            }
        }
        Ok(out)
    }

    pub fn get_user_group_ids(&self, user_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT group_id FROM group_members WHERE user_id = ?1")?;
        let rows = stmt.query_map(params![user_id.to_string()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(u) = Uuid::parse_str(&r?) {
                out.push(u);
            }
        }
        Ok(out)
    }

    pub fn get_group_summary(
        &self,
        group_id: Uuid,
        online_devices: &HashSet<Uuid>,
    ) -> Result<Option<GroupSummary>, DbError> {
        let meta: Option<(String, String, i64)> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT name, created_by, created_at_ms FROM groups WHERE id = ?1",
                params![group_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
        };

        let Some((name, created_by_str, created_at_ms)) = meta else {
            return Ok(None);
        };
        let created_by = Uuid::parse_str(&created_by_str).unwrap_or_default();

        let member_rows: Vec<(Uuid, String)> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT gm.user_id, u.callsign
                 FROM group_members gm
                 JOIN users u ON u.id = gm.user_id
                 WHERE gm.group_id = ?1
                 ORDER BY gm.joined_at_ms ASC",
            )?;
            let rows = stmt.query_map(params![group_id.to_string()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (uid_str, callsign) = row?;
                if let Ok(uid) = Uuid::parse_str(&uid_str) {
                    out.push((uid, callsign));
                }
            }
            out
        };

        let mut members = Vec::with_capacity(member_rows.len());
        for (uid, callsign) in member_rows {
            let devices = self.get_user_devices(uid, online_devices)?;
            members.push(GroupMember {
                user_id: uid,
                callsign,
                devices,
            });
        }

        Ok(Some(GroupSummary {
            group_id,
            name,
            created_by,
            created_at_ms,
            members,
        }))
    }

    pub fn get_groups_for_user(
        &self,
        user_id: Uuid,
        online_devices: &HashSet<Uuid>,
    ) -> Result<Vec<GroupSummary>, DbError> {
        let ids = self.get_user_group_ids(user_id)?;
        let mut groups = Vec::with_capacity(ids.len());
        for gid in ids {
            if let Some(summary) = self.get_group_summary(gid, online_devices)? {
                groups.push(summary);
            }
        }
        Ok(groups)
    }

    pub fn insert_client_error_log(
        &self,
        auth: Option<&AuthContext>,
        report: &ClientErrorReport,
    ) -> Result<i64, DbError> {
        let now = Utc::now().timestamp_millis();
        let client_ts = if report.client_ts_ms > 0 {
            report.client_ts_ms
        } else {
            now
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO client_error_logs (
                user_id, device_id, callsign, device_label,
                platform, app_version, os_info, level, source,
                message, stack, context, client_ts_ms, received_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                auth.map(|a| a.user_id.to_string()),
                auth.map(|a| a.device_id.to_string()),
                auth.map(|a| a.callsign.as_str()),
                auth.map(|a| a.device_label.as_str()),
                report.platform,
                report.app_version,
                report.os_info.as_deref(),
                report.level,
                report.source,
                report.message,
                report.stack.as_deref(),
                report.context.as_deref(),
                client_ts,
                now,
            ],
        )?;
        let id = conn.last_insert_rowid();
        // Retain at most the newest 2,000 error logs so SQLite stays bounded.
        let _ = conn.execute(
            "DELETE FROM client_error_logs
             WHERE id NOT IN (
                 SELECT id FROM client_error_logs ORDER BY id DESC LIMIT 2000
             )",
            [],
        );
        Ok(id)
    }

    pub fn list_client_error_logs(
        &self,
        limit: usize,
        user_id_filter: Option<Uuid>,
    ) -> Result<Vec<StoredErrorReport>, DbError> {
        let clamped = limit.clamp(1, 500) as i64;
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(uid) = user_id_filter {
            let mut stmt = conn.prepare(
                "SELECT id, user_id, device_id, callsign, device_label,
                        platform, app_version, os_info, level, source,
                        message, stack, context, client_ts_ms, received_at_ms
                 FROM client_error_logs
                 WHERE user_id = ?1
                 ORDER BY id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![uid.to_string(), clamped], row_to_stored_error)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, user_id, device_id, callsign, device_label,
                        platform, app_version, os_info, level, source,
                        message, stack, context, client_ts_ms, received_at_ms
                 FROM client_error_logs
                 ORDER BY id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![clamped], row_to_stored_error)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }
}

fn row_to_stored_error(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredErrorReport> {
    let user_id_s: Option<String> = r.get(1)?;
    let device_id_s: Option<String> = r.get(2)?;
    Ok(StoredErrorReport {
        id: r.get(0)?,
        user_id: user_id_s.and_then(|s| Uuid::parse_str(&s).ok()),
        device_id: device_id_s.and_then(|s| Uuid::parse_str(&s).ok()),
        callsign: r.get(3)?,
        device_label: r.get(4)?,
        platform: r.get(5)?,
        app_version: r.get(6)?,
        os_info: r.get(7)?,
        level: r.get(8)?,
        source: r.get(9)?,
        message: r.get(10)?,
        stack: r.get(11)?,
        context: r.get(12)?,
        client_ts_ms: r.get(13)?,
        received_at_ms: r.get(14)?,
    })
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
