use crate::db::Database;
use chrono::Utc;
use dashmap::DashMap;
use dump_protocol::{EncryptedEnvelope, ServerWsMessage, UpdateAnnouncement};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use uuid::Uuid;

pub const LOCATION_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
pub const ACCOUNT_UPDATE_TTL_MS: i64 = 24 * 3600 * 1000;

#[derive(Debug, Clone)]
pub struct PendingAccountUpdate {
    pub version: String,
    pub triggered_by_device_id: Uuid,
    pub triggered_by_device_label: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct CachedLocation {
    pub sender_user_id: Uuid,
    pub sender_device_id: Uuid,
    pub envelope: EncryptedEnvelope,
    pub server_ts_ms: i64,
}

#[derive(Debug, Clone)]
pub struct PendingChallenge {
    pub device_id: Uuid,
    pub nonce: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone)]
struct RateBucket {
    count: u32,
    window_start_ms: i64,
}

pub struct AppState {
    pub db: Database,
    /// Active WebSocket channels keyed by `device_id`.
    pub connections: DashMap<Uuid, mpsc::UnboundedSender<ServerWsMessage>>,
    /// Ephemeral RAM-only E2EE location envelopes keyed by `(sender_device_id, recipient_device_id)`.
    pub locations: DashMap<(Uuid, Uuid), CachedLocation>,
    /// Short-lived Ed25519 login challenges keyed by `challenge_id`.
    pub challenges: DashMap<Uuid, PendingChallenge>,
    /// Rate limit buckets for redeem/auth endpoints.
    rate_buckets: DashMap<String, RateBucket>,
    /// Directory containing update manifests and release artifacts.
    pub updates_dir: PathBuf,
    /// Last broadcast update announcement parsed from `updates_dir`.
    last_update_announcement: Mutex<Option<UpdateAnnouncement>>,
    /// Recent account-wide update triggers so offline/reconnecting devices in the account follow along.
    pub pending_account_updates: DashMap<Uuid, PendingAccountUpdate>,
}

impl AppState {
    pub fn new(db: Database) -> Arc<Self> {
        Self::with_updates_dir(db, PathBuf::from("updates"))
    }

    pub fn with_updates_dir(db: Database, updates_dir: PathBuf) -> Arc<Self> {
        let initial_ann = read_update_announcement(&updates_dir);
        Arc::new(Self {
            db,
            connections: DashMap::new(),
            locations: DashMap::new(),
            challenges: DashMap::new(),
            rate_buckets: DashMap::new(),
            updates_dir,
            last_update_announcement: Mutex::new(initial_ann),
            pending_account_updates: DashMap::new(),
        })
    }

    pub fn read_current_update_announcement(&self) -> Option<UpdateAnnouncement> {
        read_update_announcement(&self.updates_dir)
    }

    pub fn check_and_broadcast_updates(&self) -> Option<UpdateAnnouncement> {
        let current = read_update_announcement(&self.updates_dir);
        let changed = {
            let mut guard = self.last_update_announcement.lock().unwrap();
            if *guard != current {
                *guard = current.clone();
                true
            } else {
                false
            }
        };
        if changed {
            if let Some(ref update) = current {
                for entry in self.connections.iter() {
                    let _ = entry.value().send(ServerWsMessage::UpdateAvailable {
                        update: update.clone(),
                    });
                }
            }
        }
        current
    }

    pub fn trigger_account_update(
        &self,
        user_id: Uuid,
        triggered_by_device_id: Uuid,
        triggered_by_device_label: String,
        version: String,
    ) {
        let expires_at_ms = Utc::now().timestamp_millis() + ACCOUNT_UPDATE_TTL_MS;
        self.pending_account_updates.insert(
            user_id,
            PendingAccountUpdate {
                version: version.clone(),
                triggered_by_device_id,
                triggered_by_device_label: triggered_by_device_label.clone(),
                expires_at_ms,
            },
        );
        let online = self.online_device_set();
        if let Ok(devices) = self.db.get_user_devices(user_id, &online) {
            for d in devices {
                if d.device_id != triggered_by_device_id {
                    self.send_to_device(
                        d.device_id,
                        ServerWsMessage::UpdateTriggered {
                            version: version.clone(),
                            triggered_by_device_id,
                            triggered_by_device_label: triggered_by_device_label.clone(),
                        },
                    );
                }
            }
        }
    }

    pub fn pending_account_update_for(
        &self,
        user_id: Uuid,
        device_id: Uuid,
    ) -> Option<PendingAccountUpdate> {
        let now = Utc::now().timestamp_millis();
        self.pending_account_updates.get(&user_id).and_then(|entry| {
            let p = entry.value();
            if p.expires_at_ms > now && p.triggered_by_device_id != device_id {
                Some(p.clone())
            } else {
                None
            }
        })
    }

    pub fn online_device_set(&self) -> HashSet<Uuid> {
        self.connections.iter().map(|e| *e.key()).collect()
    }

    pub fn send_to_device(&self, device_id: Uuid, msg: ServerWsMessage) -> bool {
        if let Some(tx) = self.connections.get(&device_id) {
            tx.send(msg).is_ok()
        } else {
            false
        }
    }

    pub fn broadcast_to_user_devices(&self, user_id: Uuid, msg_factory: impl Fn() -> ServerWsMessage) {
        let online = self.online_device_set();
        if let Ok(devices) = self.db.get_user_devices(user_id, &online) {
            for d in devices {
                self.send_to_device(d.device_id, msg_factory());
            }
        }
    }

    /// Notifies all of `user_id`'s own devices of updated device list, and notifies
    /// every mutually linked peer with a fresh `PeerUpdated` snapshot of `user_id`.
    pub fn notify_user_and_peers_updated(&self, user_id: Uuid) {
        let online = self.online_device_set();
        if let Ok(own_devices) = self.db.get_user_devices(user_id, &online) {
            for d in &own_devices {
                self.send_to_device(
                    d.device_id,
                    ServerWsMessage::OwnDevicesUpdated {
                        devices: own_devices.clone(),
                    },
                );
            }
        }

        if let Ok(peer_ids) = self.db.get_peer_ids(user_id) {
            for peer_id in peer_ids {
                if let Ok(Some(summary)) =
                    self.db.get_single_peer_summary(peer_id, user_id, &online)
                {
                    self.broadcast_to_user_devices(peer_id, || ServerWsMessage::PeerUpdated {
                        peer: summary.clone(),
                    });
                }
            }
        }

        if let Ok(group_ids) = self.db.get_user_group_ids(user_id) {
            for gid in group_ids {
                self.broadcast_group_updated(gid);
            }
        }
    }

    pub fn broadcast_group_updated(&self, group_id: Uuid) {
        let online = self.online_device_set();
        if let Ok(Some(group)) = self.db.get_group_summary(group_id, &online) {
            for member in &group.members {
                self.broadcast_to_user_devices(member.user_id, || ServerWsMessage::GroupUpdated {
                    group: group.clone(),
                });
            }
        }
    }

    pub fn store_location_envelope(
        &self,
        sender_user_id: Uuid,
        sender_device_id: Uuid,
        envelope: EncryptedEnvelope,
    ) -> i64 {
        let now = Utc::now().timestamp_millis();
        let recipient_device_id = envelope.recipient_device_id;
        self.locations.insert(
            (sender_device_id, recipient_device_id),
            CachedLocation {
                sender_user_id,
                sender_device_id,
                envelope,
                server_ts_ms: now,
            },
        );
        now
    }

    pub fn clear_sender_device_locations(&self, sender_device_id: Uuid) -> Vec<Uuid> {
        let mut affected_recipients = Vec::new();
        self.locations.retain(|(s_dev, r_dev), _| {
            if *s_dev == sender_device_id {
                affected_recipients.push(*r_dev);
                false
            } else {
                true
            }
        });
        affected_recipients
    }

    pub fn remove_device_locations(&self, device_id: Uuid) -> Vec<Uuid> {
        let mut affected_recipients = Vec::new();
        self.locations.retain(|(s_dev, r_dev), _| {
            if *s_dev == device_id {
                affected_recipients.push(*r_dev);
                false
            } else if *r_dev == device_id {
                false
            } else {
                true
            }
        });
        affected_recipients
    }

    pub fn clear_locations_between_users(&self, user_a: Uuid, user_b: Uuid) {
        let online = self.online_device_set();
        let devs_a: HashSet<Uuid> = self
            .db
            .get_user_devices(user_a, &online)
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.device_id)
            .collect();
        let devs_b: HashSet<Uuid> = self
            .db
            .get_user_devices(user_b, &online)
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.device_id)
            .collect();

        self.locations.retain(|(s_dev, r_dev), _| {
            !((devs_a.contains(s_dev) && devs_b.contains(r_dev))
                || (devs_b.contains(s_dev) && devs_a.contains(r_dev)))
        });
    }

    pub fn snapshot_locations_for_recipient(&self, recipient_device_id: Uuid) -> Vec<CachedLocation> {
        let now = Utc::now().timestamp_millis();
        self.locations
            .iter()
            .filter(|entry| {
                entry.key().1 == recipient_device_id && (now - entry.value().server_ts_ms) <= LOCATION_TTL_MS
            })
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn check_rate_limit(&self, key: &str, max_attempts: u32, window_ms: i64) -> bool {
        let now = Utc::now().timestamp_millis();
        let mut entry = self.rate_buckets.entry(key.to_string()).or_insert(RateBucket {
            count: 0,
            window_start_ms: now,
        });
        if now - entry.window_start_ms > window_ms {
            entry.count = 1;
            entry.window_start_ms = now;
            true
        } else if entry.count < max_attempts {
            entry.count += 1;
            true
        } else {
            false
        }
    }
}

fn read_manifest_version_notes(path: &Path) -> Option<(String, Option<String>)> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let ver = val.get("version")?.as_str()?.trim().to_string();
    if ver.is_empty() {
        return None;
    }
    let notes = val
        .get("notes")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    Some((ver, notes))
}

fn read_update_announcement(updates_dir: &Path) -> Option<UpdateAnnouncement> {
    let desktop = read_manifest_version_notes(&updates_dir.join("latest.json"));
    let android = read_manifest_version_notes(&updates_dir.join("android.json"));
    if desktop.is_none() && android.is_none() {
        return None;
    }
    Some(UpdateAnnouncement {
        desktop_version: desktop.as_ref().map(|(v, _)| v.clone()),
        desktop_notes: desktop.and_then(|(_, n)| n),
        android_version: android.as_ref().map(|(v, _)| v.clone()),
        android_notes: android.and_then(|(_, n)| n),
    })
}
