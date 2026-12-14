use crate::location::{resolve_device_location, DeviceLocationFix};
pub use crate::storage::{LiveDeviceTelemetry, MyLocation};
use crate::storage::{record_location_dwell, ProfileStore, StoredProfile};
use chrono::Utc;
use dump_crypto::{safety_fingerprint, DeviceKeyBundle, CONTEXT_CHAT, CONTEXT_LOCATION};
use dump_geo::{
    compass_cardinal, format_distance, fuzz_coordinates, haversine_distance_m, initial_bearing_deg,
};
use dump_protocol::{
    AddGroupMemberRequest, ApiError, AuthSessionResponse, CallKind, CallSignalKind,
    ChallengeRequest, ChallengeResponse, ChatControl, ChatPayload, ClientWsMessage, CodeType,
    CreateCodeRequest, CreateCodeResponse, CreateGroupRequest, CreateGroupResponse, DeviceInfo,
    EncryptedEnvelope, GroupChatPayload, GroupSummary, HomeLocation, LeaveGroupRequest,
    LocationPayload, LocationPrecision, PeerSummary, Platform, RedeemGroupRequest,
    RedeemGroupResponse, RedeemLinkRequest, RedeemOnboardingRequest, RedeemPairRequest,
    RedeemPairResponse, RevokeDeviceRequest, RevokePeerRequest, ServerWsMessage,
    UpdateAnnouncement, UpdateShareModeRequest, UpdateThemeRequest, VerifyChallengeRequest,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, RwLock};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tracing::{info, warn};
use uuid::Uuid;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PingEvent {
    pub user_id: Uuid,
    pub callsign: String,
    pub device_label: String,
    pub lat: f64,
    pub lon: f64,
    pub color: Option<String>,
    #[serde(default)]
    pub simulated: bool,
    #[serde(default = "default_true")]
    pub active: bool,
    pub ts_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutgoingCallSignal {
    pub peer_user_id: Uuid,
    #[serde(default)]
    pub target_device_id: Option<Uuid>,
    #[serde(default)]
    pub sync_own_devices: bool,
    pub call_id: Uuid,
    pub kind: CallSignalKind,
    #[serde(default)]
    pub call_kind: Option<CallKind>,
    #[serde(default)]
    pub sdp: Option<String>,
    #[serde(default)]
    pub candidate: Option<String>,
    #[serde(default)]
    pub sdp_mid: Option<String>,
    #[serde(default)]
    pub sdp_mline_index: Option<u32>,
    #[serde(default)]
    pub audio_muted: Option<bool>,
    #[serde(default)]
    pub video_enabled: Option<bool>,
    #[serde(default)]
    pub screen_sharing: Option<bool>,
    #[serde(default)]
    pub remote_payload: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncomingCallSignalEvent {
    pub call_id: Uuid,
    pub from_user_id: Uuid,
    pub from_device_id: Uuid,
    pub from_callsign: String,
    pub from_device_label: String,
    pub from_own_account: bool,
    pub kind: CallSignalKind,
    pub call_kind: Option<CallKind>,
    pub sdp: Option<String>,
    pub candidate: Option<String>,
    pub sdp_mid: Option<String>,
    pub sdp_mline_index: Option<u32>,
    pub audio_muted: Option<bool>,
    pub video_enabled: Option<bool>,
    pub screen_sharing: Option<bool>,
    pub remote_payload: Option<String>,
    pub reason: Option<String>,
    pub ts_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub server_url: String,
    pub user_id: Uuid,
    pub device_id: Uuid,
    pub callsign: String,
    pub device_label: String,
    pub platform: Platform,
    pub fingerprint: String,
    #[serde(default)]
    pub invited_by_callsign: Option<String>,
    #[serde(default)]
    pub invited_count: u64,
    #[serde(default)]
    pub joined_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSnapshot {
    pub session: Option<SessionSummary>,
    pub connected: bool,
    pub precision: LocationPrecision,
    pub peers: Vec<PeerSummary>,
    pub groups: Vec<GroupSummary>,
    pub own_devices: Vec<DeviceInfo>,
    pub messages: HashMap<Uuid, Vec<ChatPayload>>,
    pub group_messages: HashMap<Uuid, Vec<GroupChatPayload>>,
    #[serde(default)]
    pub chat_timers: HashMap<Uuid, u64>,
    #[serde(default)]
    pub my_color: Option<String>,
    #[serde(default)]
    pub theme: Option<String>,
    #[serde(default)]
    pub my_ping_active: bool,
    pub locations: HashMap<Uuid, LiveDeviceTelemetry>,
    pub my_location: Option<MyLocation>,
    #[serde(default)]
    pub my_home: Option<HomeLocation>,
    #[serde(default)]
    pub my_avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhoisDeviceEntry {
    pub device_id: Uuid,
    pub label: String,
    pub platform: Platform,
    pub online: bool,
    pub fingerprint: String,
    pub last_seen_ms: i64,
    pub telemetry: Option<LiveDeviceTelemetry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhoisInfo {
    pub user_id: Uuid,
    pub callsign: String,
    pub linked_at_ms: i64,
    pub share_mode_from_me: LocationPrecision,
    pub devices: Vec<WhoisDeviceEntry>,
}

struct InnerState {
    profile: Option<StoredProfile>,
    peers: Vec<PeerSummary>,
    groups: Vec<GroupSummary>,
    own_devices: Vec<DeviceInfo>,
    locations: HashMap<Uuid, LiveDeviceTelemetry>,
    my_location: Option<MyLocation>,
    my_ping_active: bool,
    invited_by_callsign: Option<String>,
    invited_count: u64,
    joined_at_ms: i64,
    connected: bool,
    ws_tx: Option<mpsc::UnboundedSender<ClientWsMessage>>,
    #[cfg(target_os = "android")]
    ws_task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(not(target_os = "android"))]
    ws_task: Option<tauri::async_runtime::JoinHandle<()>>,
}

pub struct ClientEngine {
    app: AppHandle,
    store: ProfileStore,
    http: reqwest::Client,
    inner: RwLock<InnerState>,
    address_cache: RwLock<HashMap<(i64, i64), String>>,
    last_ws_activity_ms: AtomicI64,
    last_ws_start_ms: AtomicI64,
}

impl ClientEngine {
    pub fn new(app: AppHandle, store: ProfileStore) -> Arc<Self> {
        let mut loaded = store.load();
        if let Some(p) = loaded.as_mut() {
            let mut dirty = prune_expired_messages(p, Utc::now().timestamp_millis());
            if p.my_avatar.is_none() && p.my_avatar_updated_at_ms == 0 {
                let own_uid = p.user_id;
                if let Some(cached_av) = p.peer_locations.values().find_map(|loc| {
                    if loc.user_id == own_uid {
                        loc.avatar_data_url.as_ref().and_then(|raw| {
                            let t = raw.trim();
                            if t.starts_with("data:image/") && t.len() <= 250_000 {
                                Some(t.to_string())
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    }
                }) {
                    p.my_avatar = Some(cached_av);
                    p.my_avatar_updated_at_ms = 1;
                    dirty = true;
                }
            }
            if p.my_avatar.is_some() && p.my_avatar_updated_at_ms == 0 {
                p.my_avatar_updated_at_ms = 1;
                dirty = true;
            }
            if p.my_avatar.is_some() {
                let own_uid = p.user_id;
                let av = p.my_avatar.clone();
                for loc in p.peer_locations.values_mut() {
                    if loc.user_id == own_uid && loc.avatar_data_url != av {
                        loc.avatar_data_url = av.clone();
                        dirty = true;
                    }
                }
            }
            if prune_dead_device_locations(
                &mut p.peer_locations,
                &p.cached_own_devices,
                &p.cached_peers,
                Some(p.device_id),
            ) {
                dirty = true;
            }
            if dirty {
                let _ = store.save(p);
            }
        }
        let restored_loc = loaded.as_ref().and_then(|p| p.last_location.clone());
        let mut restored_peer_locs = loaded
            .as_ref()
            .map(|p| p.peer_locations.clone())
            .unwrap_or_default();
        for telem in restored_peer_locs.values_mut() {
            recompute_relative(telem, restored_loc.as_ref());
        }
        let restored_peers = loaded
            .as_ref()
            .map(|p| p.cached_peers.clone())
            .unwrap_or_default();
        let restored_own_devices = loaded
            .as_ref()
            .map(|p| p.cached_own_devices.clone())
            .unwrap_or_default();
        crate::crash_report::sync_target_from_profile(loaded.as_ref());
        let engine = Arc::new(Self {
            app,
            store,
            http: reqwest::Client::new(),
            inner: RwLock::new(InnerState {
                profile: loaded,
                peers: restored_peers,
                groups: Vec::new(),
                own_devices: restored_own_devices,
                locations: restored_peer_locs,
                my_location: restored_loc,
                my_ping_active: false,
                invited_by_callsign: None,
                invited_count: 0,
                joined_at_ms: 0,
                connected: false,
                ws_tx: None,
                ws_task: None,
            }),
            address_cache: RwLock::new(HashMap::new()),
            last_ws_activity_ms: AtomicI64::new(0),
            last_ws_start_ms: AtomicI64::new(0),
        });

        let eng_clone = engine.clone();
        tauri::async_runtime::spawn(async move {
            if eng_clone.has_profile().await {
                eng_clone.start_ws_loop().await;
            }
        });

        let eng_prune = engine.clone();
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
            interval.tick().await;
            loop {
                interval.tick().await;
                let changed = {
                    let mut guard = eng_prune.inner.write().await;
                    if let Some(p) = guard.profile.as_mut() {
                        if prune_expired_messages(p, Utc::now().timestamp_millis()) {
                            let _ = eng_prune.store.save(p);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if changed {
                    eng_prune.emit_snapshot().await;
                }
            }
        });

        engine
    }

    async fn has_profile(&self) -> bool {
        self.inner.read().await.profile.is_some()
    }

    pub async fn snapshot(&self) -> ClientSnapshot {
        let guard = self.inner.read().await;
        let (session, precision, messages, group_messages, chat_timers) = match &guard.profile {
            Some(p) => (
                Some(SessionSummary {
                    server_url: p.server_url.clone(),
                    user_id: p.user_id,
                    device_id: p.device_id,
                    callsign: p.callsign.clone(),
                    device_label: p.device_label.clone(),
                    platform: Platform::current(),
                    fingerprint: safety_fingerprint(&p.keys.ed25519_pubkey_b64),
                    invited_by_callsign: guard.invited_by_callsign.clone(),
                    invited_count: guard.invited_count,
                    joined_at_ms: guard.joined_at_ms,
                }),
                p.precision,
                p.messages.clone(),
                p.group_messages.clone(),
                p.chat_timers.clone(),
            ),
            None => (
                None,
                LocationPrecision::Live,
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
            ),
        };

        ClientSnapshot {
            session,
            connected: guard.connected,
            precision,
            peers: guard.peers.clone(),
            groups: guard.groups.clone(),
            own_devices: guard.own_devices.clone(),
            messages,
            group_messages,
            chat_timers,
            my_color: guard.profile.as_ref().and_then(|p| p.my_color.clone()),
            theme: guard.profile.as_ref().and_then(|p| p.theme.clone()),
            my_ping_active: guard.my_ping_active,
            locations: guard.locations.clone(),
            my_location: guard.my_location.clone(),
            my_home: guard.profile.as_ref().and_then(|p| p.my_home.clone()),
            my_avatar: guard.profile.as_ref().and_then(|p| p.my_avatar.clone()),
        }
    }

    async fn emit_snapshot(&self) {
        let snap = self.snapshot().await;
        let _ = self.app.emit("dump://state", snap);
    }

    pub async fn redeem_onboarding(
        self: &Arc<Self>,
        server_url: String,
        code: String,
        callsign: String,
        device_label: String,
    ) -> Result<ClientSnapshot, String> {
        let base = normalize_server_url(&server_url);
        let keys = DeviceKeyBundle::generate();
        let req = RedeemOnboardingRequest {
            code: code.trim().to_string(),
            callsign: callsign.trim().to_string(),
            device_label: device_label.trim().to_string(),
            platform: Platform::current(),
            ed25519_pubkey: keys.ed25519_pubkey_b64.clone(),
            x25519_pubkey: keys.x25519_pubkey_b64.clone(),
        };

        let resp = self
            .http
            .post(format!("{}/v1/redeem/onboarding", base))
            .json(&req)
            .send()
            .await
            .map_err(|e| format!("Network error connecting to {}: {}", base, e))?;

        let auth: AuthSessionResponse = parse_api_response(resp).await?;
        self.apply_new_session(base, keys, auth).await?;
        Ok(self.snapshot().await)
    }

    pub async fn redeem_link(
        self: &Arc<Self>,
        server_url: String,
        code: String,
        device_label: String,
    ) -> Result<ClientSnapshot, String> {
        let base = normalize_server_url(&server_url);
        let keys = DeviceKeyBundle::generate();
        let req = RedeemLinkRequest {
            code: code.trim().to_string(),
            device_label: device_label.trim().to_string(),
            platform: Platform::current(),
            ed25519_pubkey: keys.ed25519_pubkey_b64.clone(),
            x25519_pubkey: keys.x25519_pubkey_b64.clone(),
        };

        let resp = self
            .http
            .post(format!("{}/v1/redeem/link", base))
            .json(&req)
            .send()
            .await
            .map_err(|e| format!("Network error connecting to {}: {}", base, e))?;

        let auth: AuthSessionResponse = parse_api_response(resp).await?;
        self.apply_new_session(base, keys, auth).await?;
        Ok(self.snapshot().await)
    }

    async fn apply_new_session(
        self: &Arc<Self>,
        server_url: String,
        keys: DeviceKeyBundle,
        auth: AuthSessionResponse,
    ) -> Result<(), String> {
        let profile = StoredProfile {
            server_url,
            user_id: auth.user_id,
            device_id: auth.device_id,
            callsign: auth.callsign,
            device_label: auth.device_label,
            auth_token: auth.auth_token,
            keys,
            precision: LocationPrecision::Live,
            messages: HashMap::new(),
            group_messages: HashMap::new(),
            chat_timers: HashMap::new(),
            my_color: None,
            theme: sanitize_theme(auth.theme),
            last_location: None,
            peer_locations: HashMap::new(),
            cached_peers: auth.peers.clone(),
            cached_own_devices: auth.own_devices.clone(),
            my_home: None,
            dwell_buckets: Vec::new(),
            my_avatar: None,
            my_avatar_updated_at_ms: 0,
        };
        self.store.save(&profile)?;
        crate::crash_report::sync_target_from_profile(Some(&profile));

        {
            let mut guard = self.inner.write().await;
            if let Some(task) = guard.ws_task.take() {
                task.abort();
            }
            guard.profile = Some(profile);
            guard.peers = auth.peers;
            guard.groups = auth.groups;
            guard.own_devices = auth.own_devices;
            guard.invited_by_callsign = auth.invited_by_callsign;
            guard.invited_count = auth.invited_count;
            guard.joined_at_ms = auth.joined_at_ms;
            guard.locations.clear();
            guard.connected = false;
            guard.ws_tx = None;
        }

        self.start_ws_loop().await;
        self.emit_snapshot().await;
        Ok(())
    }

    pub async fn logout(&self) -> Result<(), String> {
        let ws_task = {
            let mut guard = self.inner.write().await;
            let task = guard.ws_task.take();
            guard.profile = None;
            guard.peers.clear();
            guard.groups.clear();
            guard.own_devices.clear();
            guard.locations.clear();
            guard.my_location = None;
            guard.my_ping_active = false;
            guard.invited_by_callsign = None;
            guard.invited_count = 0;
            guard.joined_at_ms = 0;
            guard.connected = false;
            guard.ws_tx = None;
            task
        };

        self.store.clear()?;
        crate::crash_report::sync_target_from_profile(None);
        self.emit_snapshot().await;
        if let Some(task) = ws_task {
            task.abort();
        }
        Ok(())
    }

    pub async fn create_redeem_code(
        &self,
        code_type: CodeType,
        ttl_secs: Option<u64>,
        group_id: Option<Uuid>,
    ) -> Result<CreateCodeResponse, String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/codes", base))
            .bearer_auth(token)
            .json(&CreateCodeRequest {
                code_type,
                ttl_secs,
                group_id,
            })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        parse_api_response(resp).await
    }

    pub async fn create_group(
        &self,
        name: String,
        member_user_ids: Vec<Uuid>,
    ) -> Result<GroupSummary, String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/groups", base))
            .bearer_auth(token)
            .json(&CreateGroupRequest {
                name: name.trim().to_string(),
                member_user_ids,
            })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let parsed: CreateGroupResponse = parse_api_response(resp).await?;

        {
            let mut guard = self.inner.write().await;
            upsert_group(&mut guard.groups, parsed.group.clone());
        }
        self.emit_snapshot().await;
        Ok(parsed.group)
    }

    pub async fn add_group_member(
        &self,
        group_id: Uuid,
        user_id: Uuid,
    ) -> Result<GroupSummary, String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/groups/add-member", base))
            .bearer_auth(token)
            .json(&AddGroupMemberRequest { group_id, user_id })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let parsed: CreateGroupResponse = parse_api_response(resp).await?;

        {
            let mut guard = self.inner.write().await;
            upsert_group(&mut guard.groups, parsed.group.clone());
        }
        self.emit_snapshot().await;
        Ok(parsed.group)
    }

    pub async fn redeem_group_code(&self, code: String) -> Result<GroupSummary, String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/groups/redeem", base))
            .bearer_auth(token)
            .json(&RedeemGroupRequest {
                code: code.trim().to_string(),
            })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let parsed: RedeemGroupResponse = parse_api_response(resp).await?;

        {
            let mut guard = self.inner.write().await;
            upsert_group(&mut guard.groups, parsed.group.clone());
        }
        self.emit_snapshot().await;
        Ok(parsed.group)
    }

    pub async fn leave_group(&self, group_id: Uuid) -> Result<(), String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/groups/leave", base))
            .bearer_auth(token)
            .json(&LeaveGroupRequest { group_id })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let _: serde_json::Value = parse_api_response(resp).await?;

        {
            let mut guard = self.inner.write().await;
            guard.groups.retain(|g| g.group_id != group_id);
            if let Some(p_mut) = guard.profile.as_mut() {
                p_mut.group_messages.remove(&group_id);
                p_mut.chat_timers.remove(&group_id);
                let _ = self.store.save(p_mut);
            }
        }
        self.emit_snapshot().await;
        Ok(())
    }

    pub async fn send_group_message(
        &self,
        group_id: Uuid,
        body: String,
        image_data_url: Option<String>,
    ) -> Result<GroupChatPayload, String> {
        let trimmed = body.trim();
        let valid_img = validate_image_data_url(image_data_url)?;
        if trimmed.is_empty() && valid_img.is_none() {
            return Err("Message cannot be empty".into());
        }

        let (payload, envelopes, ws_tx) = {
            let mut guard = self.inner.write().await;
            let profile = guard
                .profile
                .as_ref()
                .ok_or_else(|| "Not logged in".to_string())?
                .clone();

            let group = guard
                .groups
                .iter()
                .find(|g| g.group_id == group_id)
                .ok_or_else(|| "Group not found".to_string())?
                .clone();

            let msg_id = Uuid::now_v7();
            let now_ms = Utc::now().timestamp_millis();
            let expires_at_ms = profile
                .chat_timers
                .get(&group_id)
                .map(|&s| now_ms.saturating_add((s as i64).saturating_mul(1000)));
            let payload = GroupChatPayload {
                msg_id,
                group_id,
                sender_user_id: profile.user_id,
                sender_device_id: profile.device_id,
                sender_callsign: profile.callsign.clone(),
                sender_device_label: profile.device_label.clone(),
                body: trimmed.to_string(),
                sent_at_ms: now_ms,
                image_data_url: valid_img,
                expires_at_ms,
                control: None,
            };
            let plaintext = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let envelopes = encrypt_for_group(&profile, &group, &plaintext);

            if let Some(p_mut) = guard.profile.as_mut() {
                p_mut
                    .group_messages
                    .entry(group_id)
                    .or_default()
                    .push(payload.clone());
                let _ = self.store.save(p_mut);
            }

            (payload, envelopes, guard.ws_tx.clone())
        };

        if let Some(tx) = ws_tx {
            let _ = tx.send(ClientWsMessage::SendGroupChat {
                msg_id: payload.msg_id,
                group_id,
                envelopes,
            });
        } else {
            return Err("Relay WebSocket is disconnected; message saved locally only".into());
        }

        let _ = self.app.emit("dump://group-chat", payload.clone());
        self.emit_snapshot().await;
        Ok(payload)
    }

    pub async fn redeem_pair_code(&self, code: String) -> Result<PeerSummary, String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/peers/redeem", base))
            .bearer_auth(token)
            .json(&RedeemPairRequest {
                code: code.trim().to_string(),
            })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let parsed: RedeemPairResponse = parse_api_response(resp).await?;

        {
            let mut guard = self.inner.write().await;
            upsert_peer(&mut guard.peers, parsed.peer.clone());
        }
        self.emit_snapshot().await;
        Ok(parsed.peer)
    }

    pub async fn send_chat_message(
        &self,
        peer_user_id: Uuid,
        body: String,
        image_data_url: Option<String>,
    ) -> Result<ChatPayload, String> {
        let trimmed = body.trim();
        let valid_img = validate_image_data_url(image_data_url)?;
        if trimmed.is_empty() && valid_img.is_none() {
            return Err("Message cannot be empty".into());
        }

        let (payload, envelopes, ws_tx) = {
            let mut guard = self.inner.write().await;
            let profile = guard
                .profile
                .as_ref()
                .ok_or_else(|| "Not logged in".to_string())?
                .clone();

            let peer = guard
                .peers
                .iter()
                .find(|p| p.user_id == peer_user_id)
                .ok_or_else(|| "Peer not found".to_string())?
                .clone();

            let msg_id = Uuid::now_v7();
            let now_ms = Utc::now().timestamp_millis();
            let expires_at_ms = profile
                .chat_timers
                .get(&peer_user_id)
                .map(|&s| now_ms.saturating_add((s as i64).saturating_mul(1000)));
            let payload = ChatPayload {
                msg_id,
                conversation_peer_id: peer_user_id,
                sender_user_id: profile.user_id,
                sender_device_id: profile.device_id,
                sender_callsign: profile.callsign.clone(),
                sender_device_label: profile.device_label.clone(),
                body: trimmed.to_string(),
                sent_at_ms: now_ms,
                image_data_url: valid_img,
                expires_at_ms,
                control: None,
            };
            let plaintext = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let envelopes =
                encrypt_for_peer_and_own(&profile, &peer, &guard.own_devices, &plaintext)?;

            if let Some(p_mut) = guard.profile.as_mut() {
                p_mut
                    .messages
                    .entry(peer_user_id)
                    .or_default()
                    .push(payload.clone());
                let _ = self.store.save(p_mut);
            }

            (payload, envelopes, guard.ws_tx.clone())
        };

        if let Some(tx) = ws_tx {
            let _ = tx.send(ClientWsMessage::SendChat {
                msg_id: payload.msg_id,
                recipient_user_id: peer_user_id,
                envelopes,
            });
        } else {
            return Err("Relay WebSocket is disconnected; message saved locally only".into());
        }

        let _ = self.app.emit("dump://chat", payload.clone());
        self.emit_snapshot().await;
        Ok(payload)
    }

    pub async fn delete_chat_completely(&self, kind: String, channel_id: Uuid) -> Result<(), String> {
        self.send_chat_control(&kind, channel_id, ChatControl::DeleteAll)
            .await
    }

    pub async fn set_chat_timer(
        &self,
        kind: String,
        channel_id: Uuid,
        ttl_secs: Option<u64>,
    ) -> Result<(), String> {
        let clean_ttl = ttl_secs.filter(|&s| s > 0);
        self.send_chat_control(&kind, channel_id, ChatControl::SetTimer { ttl_secs: clean_ttl })
            .await
    }

    async fn send_chat_control(
        &self,
        kind: &str,
        channel_id: Uuid,
        control: ChatControl,
    ) -> Result<(), String> {
        if kind != "peer" && kind != "group" {
            return Err("Invalid channel kind".into());
        }

        let ws_msg_opt = {
            let mut guard = self.inner.write().await;
            let now_ms = Utc::now().timestamp_millis();

            {
                let p_mut = guard
                    .profile
                    .as_mut()
                    .ok_or_else(|| "Not logged in".to_string())?;
                match &control {
                    ChatControl::DeleteAll => {
                        if kind == "group" {
                            p_mut.group_messages.remove(&channel_id);
                        } else {
                            p_mut.messages.remove(&channel_id);
                        }
                    }
                    ChatControl::SetTimer { ttl_secs } => {
                        if let Some(s) = ttl_secs {
                            p_mut.chat_timers.insert(channel_id, *s);
                        } else {
                            p_mut.chat_timers.remove(&channel_id);
                        }
                        prune_expired_messages(p_mut, now_ms);
                    }
                    ChatControl::Ping { .. }
                    | ChatControl::SyncAvatar { .. }
                    | ChatControl::CallSignal { .. } => {}
                }
                let _ = self.store.save(p_mut);
            }

            let profile = guard.profile.as_ref().unwrap().clone();
            let msg_id = Uuid::now_v7();

            if kind == "group" {
                let maybe_group = guard.groups.iter().find(|g| g.group_id == channel_id).cloned();
                if let (Some(group), Some(tx)) = (maybe_group, guard.ws_tx.clone()) {
                    let payload = GroupChatPayload {
                        msg_id,
                        group_id: channel_id,
                        sender_user_id: profile.user_id,
                        sender_device_id: profile.device_id,
                        sender_callsign: profile.callsign.clone(),
                        sender_device_label: profile.device_label.clone(),
                        body: String::new(),
                        sent_at_ms: now_ms,
                        image_data_url: None,
                        expires_at_ms: None,
                        control: Some(control),
                    };
                    if let Ok(plain) = serde_json::to_vec(&payload) {
                        let envelopes = encrypt_for_group(&profile, &group, &plain);
                        Some((
                            tx,
                            ClientWsMessage::SendGroupChat {
                                msg_id,
                                group_id: channel_id,
                                envelopes,
                            },
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                let maybe_peer = guard.peers.iter().find(|p| p.user_id == channel_id).cloned();
                if let (Some(peer), Some(tx)) = (maybe_peer, guard.ws_tx.clone()) {
                    let payload = ChatPayload {
                        msg_id,
                        conversation_peer_id: channel_id,
                        sender_user_id: profile.user_id,
                        sender_device_id: profile.device_id,
                        sender_callsign: profile.callsign.clone(),
                        sender_device_label: profile.device_label.clone(),
                        body: String::new(),
                        sent_at_ms: now_ms,
                        image_data_url: None,
                        expires_at_ms: None,
                        control: Some(control),
                    };
                    if let Ok(plain) = serde_json::to_vec(&payload) {
                        if let Ok(envelopes) =
                            encrypt_for_peer_and_own(&profile, &peer, &guard.own_devices, &plain)
                        {
                            Some((
                                tx,
                                ClientWsMessage::SendChat {
                                    msg_id,
                                    recipient_user_id: channel_id,
                                    envelopes,
                                },
                            ))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };

        if let Some((tx, ws_msg)) = ws_msg_opt {
            let _ = tx.send(ws_msg);
        }
        self.emit_snapshot().await;
        Ok(())
    }

    pub async fn publish_location(
        &self,
        lat: f64,
        lon: f64,
        accuracy_m: f32,
        heading_deg: Option<f32>,
        speed_mps: Option<f32>,
        simulated: bool,
    ) -> Result<MyLocation, String> {
        let (loc, _) = self
            .publish_location_with_ts_checked(
                lat,
                lon,
                accuracy_m,
                heading_deg,
                speed_mps,
                simulated,
                Utc::now().timestamp_millis(),
            )
            .await?;
        Ok(loc)
    }

    pub async fn publish_location_checked(
        &self,
        lat: f64,
        lon: f64,
        accuracy_m: f32,
        heading_deg: Option<f32>,
        speed_mps: Option<f32>,
        simulated: bool,
    ) -> Result<(MyLocation, bool), String> {
        self.publish_location_with_ts_checked(
            lat,
            lon,
            accuracy_m,
            heading_deg,
            speed_mps,
            simulated,
            Utc::now().timestamp_millis(),
        )
        .await
    }

    pub async fn publish_location_with_ts(
        &self,
        lat: f64,
        lon: f64,
        accuracy_m: f32,
        heading_deg: Option<f32>,
        speed_mps: Option<f32>,
        simulated: bool,
        ts_ms: i64,
    ) -> Result<MyLocation, String> {
        let (loc, _) = self
            .publish_location_with_ts_checked(
                lat,
                lon,
                accuracy_m,
                heading_deg,
                speed_mps,
                simulated,
                ts_ms,
            )
            .await?;
        Ok(loc)
    }

    pub async fn publish_location_with_ts_checked(
        &self,
        lat: f64,
        lon: f64,
        accuracy_m: f32,
        heading_deg: Option<f32>,
        speed_mps: Option<f32>,
        simulated: bool,
        ts_ms: i64,
    ) -> Result<(MyLocation, bool), String> {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if simulated {
            return Err(
                "Simulated location is disabled on mobile (only available on macOS and Windows)."
                    .into(),
            );
        }

        if !lat.is_finite() || !lon.is_finite() {
            return Err("Invalid non-finite GPS coordinates".into());
        }
        let accuracy_m = if accuracy_m.is_finite() && accuracy_m >= 0.0 {
            accuracy_m
        } else {
            25.0
        };
        let heading_deg = heading_deg.filter(|v| v.is_finite());
        let speed_mps = speed_mps.filter(|v| v.is_finite() && *v >= 0.0);

        let now = ts_ms;
        let my_loc = MyLocation {
            lat,
            lon,
            accuracy_m,
            heading_deg,
            speed_mps,
            ts_ms: now,
            simulated,
        };

        let mut newly_detected_home = false;
        let (ws_msg_opt, ws_tx, ping_active) = {
            let mut guard = self.inner.write().await;
            guard.my_location = Some(my_loc.clone());
            if let Some(p_mut) = guard.profile.as_mut() {
                p_mut.last_location = Some(my_loc.clone());
                newly_detected_home = record_location_dwell(p_mut, lat, lon, now, simulated);
                let _ = self.store.save(p_mut);
            }

            // Recompute relative distances/bearings for all known peer devices
            for telem in guard.locations.values_mut() {
                recompute_relative(telem, Some(&my_loc));
            }

            let Some(profile) = guard.profile.clone() else {
                return Err("Not logged in".into());
            };

            if profile.precision == LocationPrecision::Ghost {
                (
                    Some(ClientWsMessage::ClearLocation),
                    guard.ws_tx.clone(),
                    guard.my_ping_active,
                )
            } else {
                let mut envelopes = Vec::new();
                for peer in &guard.peers {
                    let effective_mode = match (profile.precision, peer.share_mode_from_me) {
                        (LocationPrecision::Ghost, _) | (_, LocationPrecision::Ghost) => {
                            LocationPrecision::Ghost
                        }
                        (LocationPrecision::Fuzzy, _) | (_, LocationPrecision::Fuzzy) => {
                            LocationPrecision::Fuzzy
                        }
                        _ => LocationPrecision::Live,
                    };
                    if effective_mode == LocationPrecision::Ghost {
                        continue;
                    }

                    let (send_lat, send_lon) = if effective_mode == LocationPrecision::Fuzzy {
                        fuzz_coordinates(lat, lon)
                    } else {
                        (lat, lon)
                    };

                    let payload = LocationPayload {
                        sender_user_id: profile.user_id,
                        sender_device_id: profile.device_id,
                        sender_callsign: profile.callsign.clone(),
                        sender_device_label: profile.device_label.clone(),
                        lat: send_lat,
                        lon: send_lon,
                        accuracy_m: if effective_mode == LocationPrecision::Fuzzy {
                            1000.0
                        } else {
                            accuracy_m
                        },
                        heading_deg,
                        speed_mps,
                        precision: effective_mode,
                        ts_ms: now,
                        color: sanitize_hex_color(profile.my_color.clone()),
                        simulated,
                        home: if effective_mode == LocationPrecision::Live {
                            profile.my_home.clone()
                        } else {
                            None
                        },
                        avatar_data_url: profile.my_avatar.clone(),
                        avatar_updated_at_ms: profile.my_avatar_updated_at_ms,
                    };
                    if let Ok(plain) = serde_json::to_vec(&payload) {
                        for dev in &peer.devices {
                            if let Ok(env) = profile.keys.encrypt_for(
                                dev.device_id,
                                &dev.x25519_pubkey,
                                CONTEXT_LOCATION,
                                &plain,
                            ) {
                                envelopes.push(env);
                            }
                        }
                    }
                }

                // Also share exact location with our own other linked devices
                let own_payload = LocationPayload {
                    sender_user_id: profile.user_id,
                    sender_device_id: profile.device_id,
                    sender_callsign: profile.callsign.clone(),
                    sender_device_label: profile.device_label.clone(),
                    lat,
                    lon,
                    accuracy_m,
                    heading_deg,
                    speed_mps,
                    precision: profile.precision,
                    ts_ms: now,
                    color: sanitize_hex_color(profile.my_color.clone()),
                    simulated,
                    home: profile.my_home.clone(),
                    avatar_data_url: profile.my_avatar.clone(),
                    avatar_updated_at_ms: profile.my_avatar_updated_at_ms,
                };
                if let Ok(plain) = serde_json::to_vec(&own_payload) {
                    for my_dev in &guard.own_devices {
                        if my_dev.device_id != profile.device_id {
                            if let Ok(env) = profile.keys.encrypt_for(
                                my_dev.device_id,
                                &my_dev.x25519_pubkey,
                                CONTEXT_LOCATION,
                                &plain,
                            ) {
                                envelopes.push(env);
                            }
                        }
                    }
                }

                (
                    if envelopes.is_empty() {
                        None
                    } else {
                        Some(ClientWsMessage::SendLocation { envelopes })
                    },
                    guard.ws_tx.clone(),
                    guard.my_ping_active,
                )
            }
        };

        if newly_detected_home {
            let _ = self.app.emit(
                "dump://system",
                serde_json::json!({
                    "kind": "ok",
                    "text": "Home location detected (8h+ at this position today) and marked on the map."
                }),
            );
        }
        let sent_over_ws = match (ws_msg_opt, ws_tx) {
            (Some(msg), Some(tx)) => tx.send(msg).is_ok(),
            (None, Some(_)) => true,
            _ => false,
        };
        self.emit_snapshot().await;
        if ping_active {
            let _ = self.send_ping(Some(true)).await;
        }
        Ok((my_loc, sent_over_ws))
    }

    pub async fn set_location_precision(
        &self,
        mode: LocationPrecision,
        peer_user_id: Option<Uuid>,
    ) -> Result<LocationPrecision, String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/peers/share-mode", base))
            .bearer_auth(token)
            .json(&UpdateShareModeRequest { peer_user_id, mode })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let _: serde_json::Value = parse_api_response(resp).await?;

        let ws_tx = {
            let mut guard = self.inner.write().await;
            match peer_user_id {
                Some(pid) => {
                    if let Some(peer) = guard.peers.iter_mut().find(|p| p.user_id == pid) {
                        peer.share_mode_from_me = mode;
                    }
                }
                None => {
                    if let Some(p) = guard.profile.as_mut() {
                        p.precision = mode;
                        let _ = self.store.save(p);
                    }
                    for peer in &mut guard.peers {
                        peer.share_mode_from_me = mode;
                    }
                }
            }
            guard.ws_tx.clone()
        };

        if mode == LocationPrecision::Ghost && peer_user_id.is_none() {
            if let Some(tx) = ws_tx {
                let _ = tx.send(ClientWsMessage::ClearLocation);
            }
        }
        self.emit_snapshot().await;
        Ok(mode)
    }

    pub async fn revoke_peer(&self, peer_user_id: Uuid) -> Result<(), String> {
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/peers/revoke", base))
            .bearer_auth(token)
            .json(&RevokePeerRequest { peer_user_id })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let _: serde_json::Value = parse_api_response(resp).await?;

        {
            let mut guard = self.inner.write().await;
            guard.peers.retain(|p| p.user_id != peer_user_id);
            guard.locations.retain(|_, l| l.user_id != peer_user_id);
            if let Some(p_mut) = guard.profile.as_mut() {
                p_mut.messages.remove(&peer_user_id);
                p_mut.chat_timers.remove(&peer_user_id);
                let _ = self.store.save(p_mut);
            }
        }
        self.emit_snapshot().await;
        Ok(())
    }

    pub async fn revoke_device(&self, device_id: Uuid) -> Result<(), String> {
        {
            let guard = self.inner.read().await;
            let profile = guard
                .profile
                .as_ref()
                .ok_or_else(|| "Not logged in".to_string())?;
            let primary_id = guard.own_devices.first().map(|d| d.device_id);
            if primary_id != Some(profile.device_id) {
                return Err("Only the first logged device can delete devices".into());
            }
            if device_id == profile.device_id {
                return Err("Cannot delete the first logged device".into());
            }
        }

        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/devices/revoke", base))
            .bearer_auth(token)
            .json(&RevokeDeviceRequest { device_id })
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;
        let _: serde_json::Value = parse_api_response(resp).await?;

        {
            let mut guard = self.inner.write().await;
            guard.own_devices.retain(|d| d.device_id != device_id);
            guard.locations.remove(&device_id);
            let own_clone = guard.own_devices.clone();
            if let Some(p_mut) = guard.profile.as_mut() {
                p_mut.cached_own_devices = own_clone;
                p_mut.peer_locations.remove(&device_id);
                let _ = self.store.save(p_mut);
            }
        }
        self.emit_snapshot().await;
        Ok(())
    }

    pub async fn set_theme(&self, theme: String) -> Result<String, String> {
        let clean = sanitize_theme(Some(theme))
            .ok_or_else(|| "Theme must be one of: phosphor, amber, cyan, mono".to_string())?;

        // Persist immediately on local disk so it survives restarts even if offline
        {
            let mut guard = self.inner.write().await;
            let p = guard
                .profile
                .as_mut()
                .ok_or_else(|| "Not logged in".to_string())?;
            p.theme = Some(clean.clone());
            let _ = self.store.save(p);
        }
        self.emit_snapshot().await;

        // Sync to relay server so every device logged into this account locks to this theme
        let (base, token) = self.require_auth().await?;
        let resp = self
            .http
            .post(format!("{}/v1/me/theme", base))
            .bearer_auth(token)
            .json(&UpdateThemeRequest {
                theme: clean.clone(),
            })
            .send()
            .await
            .map_err(|e| format!("Failed to sync theme to server: {}", e))?;
        let _: serde_json::Value = parse_api_response(resp).await?;

        Ok(clean)
    }

    pub async fn set_my_color(&self, color: String) -> Result<(), String> {
        let trimmed = color.trim();
        let new_color = if trimmed.is_empty() {
            None
        } else {
            Some(
                sanitize_hex_color(Some(trimmed.to_string()))
                    .ok_or_else(|| "Color must be a hex code like #39ff88".to_string())?,
            )
        };

        let (my_loc, ping_active) = {
            let mut guard = self.inner.write().await;
            let p = guard
                .profile
                .as_mut()
                .ok_or_else(|| "Not logged in".to_string())?;
            p.my_color = new_color;
            let _ = self.store.save(p);
            (guard.my_location.clone(), guard.my_ping_active)
        };

        // Re-publish immediately so friends see the new colour without waiting for the next GPS tick.
        // (publish_location also updates the active ping colour when ping_active is true.)
        if let Some(l) = my_loc {
            let _ = self
                .publish_location(
                    l.lat,
                    l.lon,
                    l.accuracy_m,
                    l.heading_deg,
                    l.speed_mps,
                    l.simulated,
                )
                .await;
        } else {
            self.emit_snapshot().await;
            if ping_active {
                let _ = self.send_ping(Some(true)).await;
            }
        }
        Ok(())
    }

    pub async fn set_my_avatar(
        &self,
        avatar_data_url: Option<String>,
    ) -> Result<Option<String>, String> {
        let cleaned = match avatar_data_url {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else if !trimmed.starts_with("data:image/") {
                    return Err("Unsupported profile photo format".into());
                } else if trimmed.len() > 250_000 {
                    return Err("Profile photo is too large (max 250 KB)".into());
                } else {
                    Some(trimmed.to_string())
                }
            }
        };

        let now_ms = Utc::now().timestamp_millis();
        let my_loc = {
            let mut guard = self.inner.write().await;
            let my_uid = guard
                .profile
                .as_ref()
                .ok_or_else(|| "Not logged in".to_string())?
                .user_id;
            {
                let p = guard.profile.as_mut().unwrap();
                p.my_avatar = cleaned.clone();
                p.my_avatar_updated_at_ms = now_ms;
                for loc in p.peer_locations.values_mut() {
                    if loc.user_id == my_uid {
                        loc.avatar_data_url = cleaned.clone();
                    }
                }
                let _ = self.store.save(p);
            }
            for loc in guard.locations.values_mut() {
                if loc.user_id == my_uid {
                    loc.avatar_data_url = cleaned.clone();
                }
            }
            guard.my_location.clone()
        };

        // Sync profile photo to all other linked devices on this account (also queued offline by relay).
        self.broadcast_avatar_sync().await;

        // Re-publish immediately so friends & own devices also get the new profile photo via LocationEnvelope
        if let Some(l) = my_loc {
            let _ = self
                .publish_location_with_ts(
                    l.lat,
                    l.lon,
                    l.accuracy_m,
                    l.heading_deg,
                    l.speed_mps,
                    l.simulated,
                    l.ts_ms,
                )
                .await;
        } else {
            self.emit_snapshot().await;
        }
        Ok(cleaned)
    }

    /// Ensures the relay WebSocket loop is active and healthy if logged in (called by Android background watchdog).
    pub async fn ensure_ws_connected(self: &Arc<Self>) {
        let (has_profile, connected, ws_tx) = {
            let g = self.inner.read().await;
            (g.profile.is_some(), g.connected, g.ws_tx.clone())
        };
        if !has_profile {
            return;
        }
        let now_ms = Utc::now().timestamp_millis();
        let last_act = self.last_ws_activity_ms.load(Ordering::SeqCst);
        let last_start = self.last_ws_start_ms.load(Ordering::SeqCst);

        if connected {
            let stale = last_act > 0 && now_ms.saturating_sub(last_act) > 55_000;
            if !stale {
                if let Some(tx) = ws_tx {
                    if tx.send(ClientWsMessage::Ping { ts_ms: now_ms }).is_ok() {
                        return;
                    }
                }
            }
            // Socket is stale/zombie -> cleanly restart WS loop
            self.start_ws_loop().await;
            return;
        }

        // Only restart if we haven't already started a reconnect within the last 12s
        if now_ms.saturating_sub(last_start) >= 12_000 {
            self.start_ws_loop().await;
        }
    }

    /// Sends a real-time E2EE WebRTC call signaling envelope to a paired peer's online device(s)
    /// (and optionally to our own other online devices so multi-device ringing stops cleanly).
    pub async fn send_call_signal(&self, req: OutgoingCallSignal) -> Result<(), String> {
        let now = Utc::now().timestamp_millis();
        let msg_id = Uuid::now_v7();

        let (ws_msg, ws_tx) = {
            let guard = self.inner.read().await;
            let profile = guard
                .profile
                .as_ref()
                .ok_or_else(|| "Not logged in".to_string())?;
            let peer = guard
                .peers
                .iter()
                .find(|p| p.user_id == req.peer_user_id)
                .ok_or_else(|| "Peer not found in your linked contacts".to_string())?;

            let payload = ChatPayload {
                msg_id,
                conversation_peer_id: req.peer_user_id,
                sender_user_id: profile.user_id,
                sender_device_id: profile.device_id,
                sender_callsign: profile.callsign.clone(),
                sender_device_label: profile.device_label.clone(),
                body: String::new(),
                sent_at_ms: now,
                image_data_url: None,
                expires_at_ms: None,
                control: Some(ChatControl::CallSignal {
                    call_id: req.call_id,
                    kind: req.kind,
                    call_kind: req.call_kind,
                    sdp: req.sdp,
                    candidate: req.candidate,
                    sdp_mid: req.sdp_mid,
                    sdp_mline_index: req.sdp_mline_index,
                    audio_muted: req.audio_muted,
                    video_enabled: req.video_enabled,
                    screen_sharing: req.screen_sharing,
                    remote_payload: req.remote_payload,
                    reason: req.reason,
                    target_device_id: req.target_device_id,
                }),
            };

            let plain = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let mut envelopes = Vec::new();

            if req.kind != CallSignalKind::AnsweredElsewhere {
                if let Some(target_dev) = req.target_device_id {
                    if let Some(dev) = peer.devices.iter().find(|d| d.device_id == target_dev) {
                        if let Ok(env) = profile.keys.encrypt_for(
                            dev.device_id,
                            &dev.x25519_pubkey,
                            CONTEXT_CHAT,
                            &plain,
                        ) {
                            envelopes.push(env);
                        }
                    }
                } else {
                    if peer.devices.is_empty() && req.kind == CallSignalKind::Offer {
                        return Err(format!(
                            "@{} has no linked devices.",
                            peer.callsign
                        ));
                    }
                    // Encrypt for all linked peer devices regardless of online flag so calls
                    // can be placed anytime (instant delivery to online devices, or immediate
                    // relay flush on reconnect within the ring window).
                    for dev in &peer.devices {
                        if let Ok(env) = profile.keys.encrypt_for(
                            dev.device_id,
                            &dev.x25519_pubkey,
                            CONTEXT_CHAT,
                            &plain,
                        ) {
                            envelopes.push(env);
                        }
                    }
                }
            }

            if req.sync_own_devices || req.kind == CallSignalKind::AnsweredElsewhere {
                for my_dev in &guard.own_devices {
                    if my_dev.device_id != profile.device_id {
                        if let Ok(env) = profile.keys.encrypt_for(
                            my_dev.device_id,
                            &my_dev.x25519_pubkey,
                            CONTEXT_CHAT,
                            &plain,
                        ) {
                            envelopes.push(env);
                        }
                    }
                }
            }

            if envelopes.is_empty() {
                return Ok(());
            }

            let tx = guard
                .ws_tx
                .clone()
                .ok_or_else(|| "Relay connection offline".to_string())?;
            (
                ClientWsMessage::SendChat {
                    msg_id,
                    recipient_user_id: req.peer_user_id,
                    envelopes,
                },
                tx,
            )
        };

        ws_tx
            .send(ws_msg)
            .map_err(|_| "Relay connection offline".to_string())?;
        Ok(())
    }

    /// Rejects an incoming call from an Android background notification action button
    /// and notifies both the remote caller and local UI (if open).
    pub async fn reject_call_from_bg(
        &self,
        call_id: Uuid,
        peer_user_id: Uuid,
        from_device_id: Option<Uuid>,
    ) {
        let _ = self
            .send_call_signal(OutgoingCallSignal {
                peer_user_id,
                target_device_id: from_device_id,
                sync_own_devices: true,
                call_id,
                kind: CallSignalKind::Reject,
                call_kind: None,
                sdp: None,
                candidate: None,
                sdp_mid: None,
                sdp_mline_index: None,
                audio_muted: None,
                video_enabled: None,
                screen_sharing: None,
                remote_payload: None,
                reason: Some("declined".to_string()),
            })
            .await;

        let my_info = {
            let g = self.inner.read().await;
            g.profile.as_ref().map(|p| {
                (
                    p.user_id,
                    p.device_id,
                    p.callsign.clone(),
                    p.device_label.clone(),
                )
            })
        };
        if let Some((uid, did, callsign, dev_label)) = my_info {
            let _ = self.app.emit(
                "dump://call-signal",
                IncomingCallSignalEvent {
                    call_id,
                    from_user_id: uid,
                    from_device_id: did,
                    from_callsign: callsign,
                    from_device_label: dev_label,
                    from_own_account: true,
                    kind: CallSignalKind::Reject,
                    call_kind: None,
                    sdp: None,
                    candidate: None,
                    sdp_mid: None,
                    sdp_mline_index: None,
                    audio_muted: None,
                    video_enabled: None,
                    screen_sharing: None,
                    remote_payload: None,
                    reason: Some("declined".to_string()),
                    ts_ms: Utc::now().timestamp_millis(),
                },
            );
        }
    }

    async fn broadcast_avatar_sync(&self) {
        let (profile, own_devices, first_peer_id, ws_tx) = {
            let guard = self.inner.read().await;
            let Some(profile) = guard.profile.clone() else {
                return;
            };
            (
                profile,
                guard.own_devices.clone(),
                guard.peers.first().map(|p| p.user_id),
                guard.ws_tx.clone(),
            )
        };

        if let (Some(tx), Some(anchor_peer_id)) = (ws_tx, first_peer_id) {
            let other_devs: Vec<&DeviceInfo> = own_devices
                .iter()
                .filter(|d| d.device_id != profile.device_id)
                .collect();
            if !other_devs.is_empty() {
                let updated_at_ms = if profile.my_avatar_updated_at_ms > 0 {
                    profile.my_avatar_updated_at_ms
                } else if profile.my_avatar.is_some() {
                    1
                } else {
                    Utc::now().timestamp_millis()
                };
                let msg_id = Uuid::now_v7();
                let sync_payload = ChatPayload {
                    msg_id,
                    conversation_peer_id: anchor_peer_id,
                    sender_user_id: profile.user_id,
                    sender_device_id: profile.device_id,
                    sender_callsign: profile.callsign.clone(),
                    sender_device_label: profile.device_label.clone(),
                    body: String::new(),
                    sent_at_ms: Utc::now().timestamp_millis(),
                    image_data_url: None,
                    expires_at_ms: None,
                    control: Some(ChatControl::SyncAvatar {
                        avatar_data_url: profile.my_avatar.clone(),
                        updated_at_ms,
                    }),
                };
                if let Ok(plain) = serde_json::to_vec(&sync_payload) {
                    let mut envelopes = Vec::new();
                    for my_dev in other_devs {
                        if let Ok(env) = profile.keys.encrypt_for(
                            my_dev.device_id,
                            &my_dev.x25519_pubkey,
                            CONTEXT_CHAT,
                            &plain,
                        ) {
                            envelopes.push(env);
                        }
                    }
                    if !envelopes.is_empty() {
                        let _ = tx.send(ClientWsMessage::SendChat {
                            msg_id,
                            recipient_user_id: anchor_peer_id,
                            envelopes,
                        });
                    }
                }
            }
        }
    }

    pub async fn get_device_location(&self) -> Result<DeviceLocationFix, String> {
        resolve_device_location(&self.http).await
    }

    pub async fn send_ping(&self, active_override: Option<bool>) -> Result<PingEvent, String> {
        let now = Utc::now().timestamp_millis();
        let (profile, peers, own_devices, my_loc, ws_tx, target_active) = {
            let g = self.inner.read().await;
            let next_active = active_override.unwrap_or(!g.my_ping_active);
            (
                g.profile
                    .clone()
                    .ok_or_else(|| "Not logged in".to_string())?,
                g.peers.clone(),
                g.own_devices.clone(),
                g.my_location.clone(),
                g.ws_tx.clone(),
                next_active,
            )
        };

        let color = sanitize_hex_color(profile.my_color.clone());
        let (lat_base, lon_base, simulated) = if target_active {
            let loc = my_loc
                .ok_or_else(|| "No location fix yet. Turn on GPS or SIM first.".to_string())?;
            if profile.precision == LocationPrecision::Ghost {
                return Err("You are in GHOST mode. Use /loc live or /loc fuzzy to ping.".into());
            }
            (loc.lat, loc.lon, loc.simulated)
        } else if let Some(loc) = my_loc {
            (loc.lat, loc.lon, loc.simulated)
        } else {
            (0.0, 0.0, false)
        };

        {
            let mut g = self.inner.write().await;
            g.my_ping_active = target_active;
        }
        self.emit_snapshot().await;

        if peers.is_empty() {
            return Ok(PingEvent {
                user_id: profile.user_id,
                callsign: profile.callsign.clone(),
                device_label: profile.device_label.clone(),
                lat: lat_base,
                lon: lon_base,
                color,
                simulated,
                active: target_active,
                ts_ms: now,
            });
        }

        if let Some(ws_tx) = ws_tx {
            let mut own_synced = false;
            let mut sent_any = false;
            for peer in &peers {
                let mode = effective_precision(profile.precision, peer.share_mode_from_me);
                if target_active && mode == LocationPrecision::Ghost {
                    continue;
                }
                let (lat, lon) = if target_active && mode == LocationPrecision::Fuzzy {
                    fuzz_coordinates(lat_base, lon_base)
                } else {
                    (lat_base, lon_base)
                };

                let msg_id = Uuid::now_v7();
                let make_payload = |plat: f64, plon: f64| ChatPayload {
                    msg_id,
                    conversation_peer_id: peer.user_id,
                    sender_user_id: profile.user_id,
                    sender_device_id: profile.device_id,
                    sender_callsign: profile.callsign.clone(),
                    sender_device_label: profile.device_label.clone(),
                    body: String::new(),
                    sent_at_ms: now,
                    image_data_url: None,
                    expires_at_ms: None,
                    control: Some(ChatControl::Ping {
                        lat: plat,
                        lon: plon,
                        color: color.clone(),
                        simulated,
                        active: target_active,
                    }),
                };

                let mut envelopes = Vec::new();
                if let Ok(plain) = serde_json::to_vec(&make_payload(lat, lon)) {
                    for dev in &peer.devices {
                        if let Ok(env) = profile.keys.encrypt_for(
                            dev.device_id,
                            &dev.x25519_pubkey,
                            CONTEXT_CHAT,
                            &plain,
                        ) {
                            envelopes.push(env);
                        }
                    }
                }

                // Own other devices get one exact-position copy, piggybacked on the first message.
                if !own_synced {
                    own_synced = true;
                    if let Ok(plain) = serde_json::to_vec(&make_payload(lat_base, lon_base)) {
                        for my_dev in &own_devices {
                            if my_dev.device_id != profile.device_id {
                                if let Ok(env) = profile.keys.encrypt_for(
                                    my_dev.device_id,
                                    &my_dev.x25519_pubkey,
                                    CONTEXT_CHAT,
                                    &plain,
                                ) {
                                    envelopes.push(env);
                                }
                            }
                        }
                    }
                }

                if envelopes.is_empty() {
                    continue;
                }
                let _ = ws_tx.send(ClientWsMessage::SendChat {
                    msg_id,
                    recipient_user_id: peer.user_id,
                    envelopes,
                });
                sent_any = true;
            }

            if target_active && !sent_any {
                let mut g = self.inner.write().await;
                g.my_ping_active = false;
                drop(g);
                self.emit_snapshot().await;
                return Err("Ping not sent: you are hidden (ghost) from every friend.".into());
            }
        } else if target_active {
            let mut g = self.inner.write().await;
            g.my_ping_active = false;
            drop(g);
            self.emit_snapshot().await;
            return Err("Relay is disconnected; ping not sent.".into());
        }

        Ok(PingEvent {
            user_id: profile.user_id,
            callsign: profile.callsign.clone(),
            device_label: profile.device_label.clone(),
            lat: lat_base,
            lon: lon_base,
            color,
            simulated,
            active: target_active,
            ts_ms: now,
        })
    }

    pub async fn reverse_geocode(&self, lat: f64, lon: f64) -> Result<String, String> {
        if !lat.is_finite() || !lon.is_finite() {
            return Err("Invalid coordinates".into());
        }
        let key = ((lat * 10000.0).round() as i64, (lon * 10000.0).round() as i64);
        if let Some(cached) = self.address_cache.read().await.get(&key).cloned() {
            return Ok(cached);
        }

        let url = format!(
            "https://nominatim.openstreetmap.org/reverse?format=jsonv2&lat={:.6}&lon={:.6}&zoom=18&addressdetails=1",
            lat, lon
        );
        let resp = self
            .http
            .get(&url)
            .timeout(std::time::Duration::from_secs(6))
            .header(
                "User-Agent",
                concat!("DumpTerminal/", env!("CARGO_PKG_VERSION")),
            )
            .header("Accept-Language", "en")
            .send()
            .await
            .map_err(|e| format!("Geocode request failed: {}", e))?;

        if !resp.status().is_success() {
            return Err(format!("Geocode HTTP {}", resp.status()));
        }

        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Geocode parse failed: {}", e))?;

        let address = val
            .get("display_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{:.5}, {:.5}", lat, lon));

        let mut cache = self.address_cache.write().await;
        if cache.len() > 256 {
            cache.clear();
        }
        cache.insert(key, address.clone());
        Ok(address)
    }

    pub async fn trigger_account_update(&self, version: String) -> Result<(), String> {
        let trimmed = version.trim().to_string();
        if trimmed.is_empty() {
            return Err("Update version cannot be empty".into());
        }
        let ws_tx = self.inner.read().await.ws_tx.clone();
        if let Some(tx) = ws_tx {
            tx.send(ClientWsMessage::TriggerAccountUpdate { version: trimmed })
                .map_err(|_| "Failed to queue account update trigger".to_string())?;
        }
        Ok(())
    }

    pub async fn get_whois(&self, peer_user_id: Uuid) -> Result<WhoisInfo, String> {
        let guard = self.inner.read().await;
        let peer = guard
            .peers
            .iter()
            .find(|p| p.user_id == peer_user_id)
            .ok_or_else(|| "Peer not found".to_string())?;

        let devices = peer
            .devices
            .iter()
            .map(|d| WhoisDeviceEntry {
                device_id: d.device_id,
                label: d.label.clone(),
                platform: d.platform,
                online: d.online,
                fingerprint: safety_fingerprint(&d.ed25519_pubkey),
                last_seen_ms: d.last_seen_ms,
                telemetry: guard.locations.get(&d.device_id).cloned(),
            })
            .collect();

        Ok(WhoisInfo {
            user_id: peer.user_id,
            callsign: peer.callsign.clone(),
            linked_at_ms: peer.linked_at_ms,
            share_mode_from_me: peer.share_mode_from_me,
            devices,
        })
    }

    async fn require_auth(&self) -> Result<(String, String), String> {
        let guard = self.inner.read().await;
        let p = guard
            .profile
            .as_ref()
            .ok_or_else(|| "Not logged in".to_string())?;
        Ok((p.server_url.clone(), p.auth_token.clone()))
    }

    async fn refresh_token_via_ed25519(&self) -> Result<String, String> {
        let (base, device_id, keys) = {
            let guard = self.inner.read().await;
            let p = guard
                .profile
                .as_ref()
                .ok_or_else(|| "No profile".to_string())?;
            (p.server_url.clone(), p.device_id, p.keys.clone())
        };

        let chal_resp = self
            .http
            .post(format!("{}/v1/auth/challenge", base))
            .json(&ChallengeRequest { device_id })
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let chal: ChallengeResponse = parse_api_response(chal_resp).await?;

        let sig = keys.sign(chal.nonce.as_bytes()).map_err(|e| e.to_string())?;
        let verify_resp = self
            .http
            .post(format!("{}/v1/auth/verify", base))
            .json(&VerifyChallengeRequest {
                device_id,
                challenge_id: chal.challenge_id,
                signature: sig,
            })
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let auth: AuthSessionResponse = parse_api_response(verify_resp).await?;

        let mut guard = self.inner.write().await;
        if let Some(p) = guard.profile.as_mut() {
            p.auth_token = auth.auth_token.clone();
            if let Some(t) = sanitize_theme(auth.theme) {
                p.theme = Some(t);
            }
            let _ = self.store.save(p);
            crate::crash_report::sync_target_from_profile(Some(p));
        }
        guard.peers = auth.peers;
        guard.groups = auth.groups;
        guard.own_devices = auth.own_devices;
        Ok(auth.auth_token)
    }

    async fn start_ws_loop(self: &Arc<Self>) {
        let had_old = {
            let mut g = self.inner.write().await;
            let old = g.ws_task.take();
            g.ws_tx = None;
            g.connected = false;
            if let Some(task) = old {
                task.abort();
                true
            } else {
                false
            }
        };
        self.last_ws_start_ms
            .store(Utc::now().timestamp_millis(), Ordering::SeqCst);
        self.last_ws_activity_ms.store(0, Ordering::SeqCst);

        let eng = self.clone();
        let ws_fut = async move {
            // Let any aborted previous socket close cleanly before opening a new one so the
            // server never evicts the new connection when the old TCP stream tears down.
            if had_old {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            loop {
                let Some((server_url, token)) = ({
                    let g = eng.inner.read().await;
                    g.profile
                        .as_ref()
                        .map(|p| (p.server_url.clone(), p.auth_token.clone()))
                }) else {
                    break;
                };

                let ws_url = format!(
                    "{}/v1/ws?token={}",
                    http_to_ws_url(&server_url),
                    urlencoding::encode(&token)
                );

                let connect_outcome = tokio::time::timeout(
                    std::time::Duration::from_secs(12),
                    connect_async(&ws_url),
                )
                .await;

                match connect_outcome {
                    Ok(Ok((ws_stream, _))) => {
                        info!("Connected to Dump relay WebSocket");
                        let (mut write, mut read) = ws_stream.split();
                        let (tx, mut rx) = mpsc::unbounded_channel::<ClientWsMessage>();

                        let tx_ping = tx.clone();
                        eng.last_ws_activity_ms
                            .store(Utc::now().timestamp_millis(), Ordering::SeqCst);
                        {
                            let mut g = eng.inner.write().await;
                            g.ws_tx = Some(tx);
                            g.connected = true;
                        }
                        eng.emit_snapshot().await;

                        let writer = tokio::spawn(async move {
                            while let Some(msg) = rx.recv().await {
                                if let Ok(txt) = serde_json::to_string(&msg) {
                                    if write.send(Message::Text(txt)).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        });

                        // Periodic keepalive ping so mobile NAT / half-open TCP sockets are detected promptly
                        let pinger = tokio::spawn(async move {
                            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(25));
                            ticker.tick().await;
                            loop {
                                ticker.tick().await;
                                if tx_ping
                                    .send(ClientWsMessage::Ping {
                                        ts_ms: Utc::now().timestamp_millis(),
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        });

                        loop {
                            match tokio::time::timeout(
                                std::time::Duration::from_secs(65),
                                read.next(),
                            )
                            .await
                            {
                                Ok(Some(Ok(frame))) => {
                                    eng.last_ws_activity_ms
                                        .store(Utc::now().timestamp_millis(), Ordering::SeqCst);
                                    if let Message::Text(txt) = frame {
                                        if let Ok(server_msg) =
                                            serde_json::from_str::<ServerWsMessage>(&txt)
                                        {
                                            eng.handle_server_ws(server_msg).await;
                                        }
                                    } else if matches!(frame, Message::Close(_)) {
                                        break;
                                    }
                                }
                                Ok(Some(Err(e))) => {
                                    warn!("WebSocket read error: {}", e);
                                    break;
                                }
                                Ok(None) => break,
                                Err(_) => {
                                    warn!("WebSocket keepalive timeout (65s); reconnecting...");
                                    break;
                                }
                            }
                        }

                        pinger.abort();
                        writer.abort();
                        {
                            let mut g = eng.inner.write().await;
                            g.connected = false;
                            g.ws_tx = None;
                        }
                        eng.emit_snapshot().await;
                    }
                    Ok(Err(e)) => {
                        warn!("WebSocket connect error: {}", e);
                        // Attempt Ed25519 challenge-response re-auth if token was rejected
                        if e.to_string().contains("401") {
                            if let Err(refresh_err) = eng.refresh_token_via_ed25519().await {
                                if refresh_err.contains("ERR_DEVICE_NOT_FOUND") {
                                    let _ = eng.app.emit(
                                        "dump://error",
                                        serde_json::json!({
                                            "code": "ERR_DEVICE_REVOKED",
                                            "message": "This device was deleted by your first logged device.",
                                        }),
                                    );
                                    let _ = eng.logout().await;
                                    break;
                                }
                            }
                        }
                        {
                            let mut g = eng.inner.write().await;
                            g.connected = false;
                            g.ws_tx = None;
                        }
                        eng.emit_snapshot().await;
                    }
                    Err(_) => {
                        warn!("WebSocket connect timeout (12s); retrying...");
                        {
                            let mut g = eng.inner.write().await;
                            g.connected = false;
                            g.ws_tx = None;
                        }
                        eng.emit_snapshot().await;
                    }
                }

                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        };

        #[cfg(target_os = "android")]
        let handle = crate::bg_location::bg_runtime().spawn(ws_fut);
        #[cfg(not(target_os = "android"))]
        let handle = tauri::async_runtime::spawn(ws_fut);

        let mut g = self.inner.write().await;
        if let Some(old) = g.ws_task.replace(handle) {
            old.abort();
        }
    }

    async fn handle_server_ws(&self, msg: ServerWsMessage) {
        match msg {
            ServerWsMessage::Ready {
                peers,
                own_devices,
                groups,
                latest_update,
                invited_by_callsign,
                invited_count,
                joined_at_ms,
                theme,
                ..
            } => {
                let (saved_loc, has_avatar) = {
                    let mut g = self.inner.write().await;
                    let my_device_id = g.profile.as_ref().map(|p| p.device_id);
                    g.peers = peers.clone();
                    g.own_devices = own_devices.clone();
                    g.groups = groups;
                    g.invited_by_callsign = invited_by_callsign;
                    g.invited_count = invited_count;
                    g.joined_at_ms = joined_at_ms;
                    prune_dead_device_locations(
                        &mut g.locations,
                        &own_devices,
                        &peers,
                        my_device_id,
                    );
                    if let Some(p) = g.profile.as_mut() {
                        if let Some(t) = sanitize_theme(theme) {
                            p.theme = Some(t);
                        }
                        p.cached_peers = peers.clone();
                        p.cached_own_devices = own_devices.clone();
                        prune_dead_device_locations(
                            &mut p.peer_locations,
                            &own_devices,
                            &peers,
                            Some(p.device_id),
                        );
                        let _ = self.store.save(p);
                    }
                    g.connected = true;
                    let has_avatar = g
                        .profile
                        .as_ref()
                        .map(|p| p.my_avatar.is_some())
                        .unwrap_or(false);
                    (g.my_location.clone(), has_avatar)
                };
                self.emit_snapshot().await;
                crate::crash_report::flush_pending_reports_async();
                // Sync our profile photo to other linked devices on reconnect so newly linked/upgraded devices get it immediately
                if has_avatar {
                    self.broadcast_avatar_sync().await;
                }
                // Re-broadcast saved last location on reconnect preserving its original timestamp
                if let Some(loc) = saved_loc {
                    let _ = self
                        .publish_location_with_ts(
                            loc.lat,
                            loc.lon,
                            loc.accuracy_m,
                            loc.heading_deg,
                            loc.speed_mps,
                            loc.simulated,
                            loc.ts_ms,
                        )
                        .await;
                }
                if let Some(ann) = latest_update {
                    self.notify_if_update_newer(&ann);
                }
            }
            ServerWsMessage::UpdateAvailable { update } => {
                self.notify_if_update_newer(&update);
            }
            ServerWsMessage::UpdateTriggered {
                version,
                triggered_by_device_id,
                triggered_by_device_label,
            } => {
                let my_device_id = self.inner.read().await.profile.as_ref().map(|p| p.device_id);
                if Some(triggered_by_device_id) != my_device_id
                    && crate::updater::is_newer_semver(env!("CARGO_PKG_VERSION"), &version)
                {
                    let _ = self.app.emit(
                        "dump://update-triggered",
                        serde_json::json!({
                            "version": version,
                            "triggered_by_device_label": triggered_by_device_label,
                        }),
                    );
                }
            }
            ServerWsMessage::ChatEnvelope {
                envelope,
                server_ts_ms,
                ..
            } => {
                let mut notice: Option<(&'static str, String)> = None;
                let mut changed = false;
                let mut should_notify = false;
                let mut republish_my_loc: Option<MyLocation> = None;
                let mut incoming_call_ev: Option<IncomingCallSignalEvent> = None;
                let decrypted_opt = {
                    let mut g = self.inner.write().await;
                    let Some(keys) = g.profile.as_ref().map(|p| p.keys.clone()) else {
                        return;
                    };
                    let my_user_id = g.profile.as_ref().unwrap().user_id;
                    let my_device_id = g.profile.as_ref().unwrap().device_id;
                    let now_ms = Utc::now().timestamp_millis();
                    match keys.decrypt(&envelope, CONTEXT_CHAT) {
                        Ok(bytes) => match serde_json::from_slice::<ChatPayload>(&bytes) {
                            Ok(mut payload) => {
                                if server_ts_ms > 0 {
                                    payload.sent_at_ms = server_ts_ms;
                                }
                                let thread_peer_id = if payload.sender_user_id == my_user_id {
                                    payload.conversation_peer_id
                                } else {
                                    payload.sender_user_id
                                };
                                match payload.control.clone() {
                                    Some(ChatControl::DeleteAll) => {
                                        if let Some(p_mut) = g.profile.as_mut() {
                                            p_mut.messages.remove(&thread_peer_id);
                                            let _ = self.store.save(p_mut);
                                        }
                                        changed = true;
                                        notice = Some((
                                            "warn",
                                            format!(
                                                "Chat with @{} was deleted completely by @{}.",
                                                payload.sender_callsign, payload.sender_callsign
                                            ),
                                        ));
                                        None
                                    }
                                    Some(ChatControl::SetTimer { ttl_secs }) => {
                                        if let Some(p_mut) = g.profile.as_mut() {
                                            if let Some(s) = ttl_secs.filter(|&v| v > 0) {
                                                p_mut.chat_timers.insert(thread_peer_id, s);
                                            } else {
                                                p_mut.chat_timers.remove(&thread_peer_id);
                                            }
                                            prune_expired_messages(p_mut, now_ms);
                                            let _ = self.store.save(p_mut);
                                        }
                                        changed = true;
                                        let label = ttl_secs
                                            .filter(|&v| v > 0)
                                            .map(format_ttl_label)
                                            .unwrap_or_else(|| "OFF".to_string());
                                        notice = Some((
                                            "info",
                                            format!(
                                                "@{} set chat auto-delete timer to {}.",
                                                payload.sender_callsign, label
                                            ),
                                        ));
                                        None
                                    }
                                    Some(ChatControl::Ping {
                                        lat,
                                        lon,
                                        color,
                                        simulated,
                                        active,
                                    }) => {
                                        let fresh =
                                            now_ms.saturating_sub(payload.sent_at_ms) <= 90_000;
                                        let valid_pos = !active
                                            || (lat.is_finite()
                                                && lon.is_finite()
                                                && (-90.0..=90.0).contains(&lat)
                                                && (-180.0..=180.0).contains(&lon));
                                        if fresh && valid_pos {
                                            let _ = self.app.emit(
                                                "dump://ping",
                                                PingEvent {
                                                    user_id: payload.sender_user_id,
                                                    callsign: payload.sender_callsign.clone(),
                                                    device_label: payload
                                                        .sender_device_label
                                                        .clone(),
                                                    lat,
                                                    lon,
                                                    color: sanitize_hex_color(color),
                                                    simulated,
                                                    active,
                                                    ts_ms: now_ms,
                                                },
                                            );
                                        }
                                        None
                                    }
                                    Some(ChatControl::SyncAvatar {
                                        avatar_data_url,
                                        updated_at_ms,
                                    }) => {
                                        if payload.sender_user_id == my_user_id {
                                            let valid_avatar = avatar_data_url.and_then(|raw| {
                                                let t = raw.trim();
                                                if t.starts_with("data:image/") && t.len() <= 250_000 {
                                                    Some(t.to_string())
                                                } else {
                                                    None
                                                }
                                            });
                                            let mut synced = false;
                                            if let Some(p_mut) = g.profile.as_mut() {
                                                let effective_ts = if updated_at_ms > 0 {
                                                    updated_at_ms
                                                } else if valid_avatar.is_some() {
                                                    1
                                                } else {
                                                    0
                                                };
                                                let should_apply = effective_ts > p_mut.my_avatar_updated_at_ms
                                                    || (effective_ts == p_mut.my_avatar_updated_at_ms
                                                        && p_mut.my_avatar.is_none()
                                                        && valid_avatar.is_some());
                                                if should_apply {
                                                    p_mut.my_avatar = valid_avatar.clone();
                                                    p_mut.my_avatar_updated_at_ms = effective_ts;
                                                    for loc in p_mut.peer_locations.values_mut() {
                                                        if loc.user_id == my_user_id {
                                                            loc.avatar_data_url = valid_avatar.clone();
                                                        }
                                                    }
                                                    let _ = self.store.save(p_mut);
                                                    synced = true;
                                                }
                                            }
                                            if synced {
                                                for loc in g.locations.values_mut() {
                                                    if loc.user_id == my_user_id {
                                                        loc.avatar_data_url = valid_avatar.clone();
                                                    }
                                                }
                                                changed = true;
                                                republish_my_loc = g.my_location.clone();
                                            }
                                        }
                                        None
                                    }
                                    Some(ChatControl::CallSignal {
                                        call_id,
                                        kind,
                                        call_kind,
                                        sdp,
                                        candidate,
                                        sdp_mid,
                                        sdp_mline_index,
                                        audio_muted,
                                        video_enabled,
                                        screen_sharing,
                                        remote_payload,
                                        reason,
                                        target_device_id,
                                    }) => {
                                        let fresh =
                                            now_ms.saturating_sub(payload.sent_at_ms) <= 90_000;
                                        let matches_target = payload.sender_user_id == my_user_id
                                            || target_device_id
                                                .map_or(true, |tid| tid == my_device_id);
                                        if fresh && matches_target {
                                            incoming_call_ev = Some(IncomingCallSignalEvent {
                                                call_id,
                                                from_user_id: payload.sender_user_id,
                                                from_device_id: payload.sender_device_id,
                                                from_callsign: payload.sender_callsign.clone(),
                                                from_device_label: payload
                                                    .sender_device_label
                                                    .clone(),
                                                from_own_account: payload.sender_user_id
                                                    == my_user_id,
                                                kind,
                                                call_kind,
                                                sdp,
                                                candidate,
                                                sdp_mid,
                                                sdp_mline_index,
                                                audio_muted,
                                                video_enabled,
                                                screen_sharing,
                                                remote_payload,
                                                reason,
                                                ts_ms: now_ms,
                                            });
                                        }
                                        None
                                    }
                                    None => {
                                        let still_valid = payload
                                            .expires_at_ms
                                            .map_or(true, |exp| exp > now_ms);
                                        if still_valid {
                                            if let Some(p_mut) = g.profile.as_mut() {
                                                let list =
                                                    p_mut.messages.entry(thread_peer_id).or_default();
                                                if !list.iter().any(|m| m.msg_id == payload.msg_id) {
                                                    list.push(payload.clone());
                                                    let _ = self.store.save(p_mut);
                                                    if payload.sender_user_id != my_user_id {
                                                        should_notify = true;
                                                    }
                                                }
                                            }
                                            Some(payload)
                                        } else {
                                            None
                                        }
                                    }
                                }
                            }
                            Err(_) => None,
                        },
                        Err(e) => {
                            warn!("Failed to decrypt incoming chat envelope: {}", e);
                            None
                        }
                    }
                };

                if let Some((kind, text)) = notice {
                    let _ = self
                        .app
                        .emit("dump://system", serde_json::json!({ "kind": kind, "text": text }));
                }
                if let Some(call_ev) = incoming_call_ev {
                    crate::bg_location::handle_call_signal_for_bg(&call_ev);
                    if call_ev.kind == CallSignalKind::Offer && !call_ev.from_own_account {
                        #[cfg(not(target_os = "android"))]
                        {
                            crate::start_desktop_ringtone(&self.app);
                            let label = match call_ev.call_kind {
                                Some(CallKind::Video) => "Incoming video call",
                                _ => "Incoming voice call",
                            };
                            let title = format!(
                                "@{} ({})",
                                call_ev.from_callsign, call_ev.from_device_label
                            );
                            self.send_chat_notification(&title, label);
                        }
                        #[cfg(target_os = "android")]
                        {
                            let show_notif = !crate::bg_location::is_android_ui_active();
                            crate::bg_location::notify_android_incoming_call(&call_ev, show_notif);
                        }
                    } else if matches!(
                        call_ev.kind,
                        CallSignalKind::Hangup
                            | CallSignalKind::Reject
                            | CallSignalKind::Busy
                            | CallSignalKind::AnsweredElsewhere
                    ) {
                        #[cfg(not(target_os = "android"))]
                        crate::stop_desktop_ringtone();
                        #[cfg(target_os = "android")]
                        crate::bg_location::cancel_android_incoming_call(
                            &call_ev.call_id.to_string(),
                        );
                    }
                    let _ = self.app.emit("dump://call-signal", call_ev);
                }
                if let Some(l) = republish_my_loc {
                    let _ = self
                        .publish_location_with_ts(
                            l.lat,
                            l.lon,
                            l.accuracy_m,
                            l.heading_deg,
                            l.speed_mps,
                            l.simulated,
                            l.ts_ms,
                        )
                        .await;
                } else if let Some(chat) = decrypted_opt {
                    if should_notify {
                        let title = format!("@{} ({})", chat.sender_callsign, chat.sender_device_label);
                        let body = format_notification_body(&chat.body, chat.image_data_url.is_some());
                        self.send_chat_notification_for_channel(
                            &title,
                            &body,
                            &chat.sender_user_id.to_string(),
                            false,
                        );
                    }
                    let _ = self.app.emit("dump://chat", chat);
                    self.emit_snapshot().await;
                } else if changed {
                    self.emit_snapshot().await;
                }
            }
            ServerWsMessage::GroupChatEnvelope {
                group_id,
                envelope,
                server_ts_ms,
                ..
            } => {
                let mut notice: Option<(&'static str, String)> = None;
                let mut changed = false;
                let mut should_notify = false;
                let mut group_name = String::from("group");
                let decrypted_opt = {
                    let mut g = self.inner.write().await;
                    let Some(keys) = g.profile.as_ref().map(|p| p.keys.clone()) else {
                        return;
                    };
                    let my_user_id = g.profile.as_ref().unwrap().user_id;
                    if let Some(grp) = g.groups.iter().find(|grp| grp.group_id == group_id) {
                        group_name = grp.name.clone();
                    }
                    let now_ms = Utc::now().timestamp_millis();
                    match keys.decrypt(&envelope, CONTEXT_CHAT) {
                        Ok(bytes) => match serde_json::from_slice::<GroupChatPayload>(&bytes) {
                            Ok(mut payload) => {
                                if server_ts_ms > 0 {
                                    payload.sent_at_ms = server_ts_ms;
                                }
                                match payload.control.clone() {
                                Some(ChatControl::DeleteAll) => {
                                    if let Some(p_mut) = g.profile.as_mut() {
                                        p_mut.group_messages.remove(&group_id);
                                        let _ = self.store.save(p_mut);
                                    }
                                    changed = true;
                                    notice = Some((
                                        "warn",
                                        format!(
                                            "Group chat was deleted completely by @{}.",
                                            payload.sender_callsign
                                        ),
                                    ));
                                    None
                                }
                                Some(ChatControl::SetTimer { ttl_secs }) => {
                                    if let Some(p_mut) = g.profile.as_mut() {
                                        if let Some(s) = ttl_secs.filter(|&v| v > 0) {
                                            p_mut.chat_timers.insert(group_id, s);
                                        } else {
                                            p_mut.chat_timers.remove(&group_id);
                                        }
                                        prune_expired_messages(p_mut, now_ms);
                                        let _ = self.store.save(p_mut);
                                    }
                                    changed = true;
                                    let label = ttl_secs
                                        .filter(|&v| v > 0)
                                        .map(format_ttl_label)
                                        .unwrap_or_else(|| "OFF".to_string());
                                    notice = Some((
                                        "info",
                                        format!(
                                            "@{} set group chat timer to {}.",
                                            payload.sender_callsign, label
                                        ),
                                    ));
                                    None
                                }
                                Some(
                                    ChatControl::Ping { .. }
                                    | ChatControl::SyncAvatar { .. }
                                    | ChatControl::CallSignal { .. },
                                ) => None,
                                None => {
                                    let still_valid =
                                        payload.expires_at_ms.map_or(true, |exp| exp > now_ms);
                                    if still_valid {
                                        if let Some(p_mut) = g.profile.as_mut() {
                                            let list =
                                                p_mut.group_messages.entry(group_id).or_default();
                                            if !list.iter().any(|m| m.msg_id == payload.msg_id) {
                                                list.push(payload.clone());
                                                let _ = self.store.save(p_mut);
                                                if payload.sender_user_id != my_user_id {
                                                    should_notify = true;
                                                }
                                            }
                                        }
                                        Some(payload)
                                    } else {
                                        None
                                    }
                                }
                                }
                            }
                            Err(_) => None,
                        },
                        Err(e) => {
                            warn!("Failed to decrypt incoming group chat envelope: {}", e);
                            None
                        }
                    }
                };

                if let Some((kind, text)) = notice {
                    let _ = self
                        .app
                        .emit("dump://system", serde_json::json!({ "kind": kind, "text": text }));
                }
                if let Some(chat) = decrypted_opt {
                    if should_notify {
                        let title = format!("@{} in #{}", chat.sender_callsign, group_name);
                        let body = format_notification_body(&chat.body, chat.image_data_url.is_some());
                        self.send_chat_notification_for_channel(
                            &title,
                            &body,
                            &group_id.to_string(),
                            true,
                        );
                    }
                    let _ = self.app.emit("dump://group-chat", chat);
                    self.emit_snapshot().await;
                } else if changed {
                    self.emit_snapshot().await;
                }
            }
            ServerWsMessage::LocationEnvelope { envelope, .. } => {
                let mut source_notice: Option<(&'static str, String)> = None;
                let mut avatar_synced_republish: Option<MyLocation> = None;
                let mut avatar_synced = false;
                let telem_opt = {
                    let mut g = self.inner.write().await;
                    let Some(keys) = g.profile.as_ref().map(|p| p.keys.clone()) else {
                        return;
                    };
                    let my_user_id = g.profile.as_ref().unwrap().user_id;
                    let my_loc = g.my_location.clone();
                    match keys.decrypt(&envelope, CONTEXT_LOCATION) {
                        Ok(bytes) => match serde_json::from_slice::<LocationPayload>(&bytes) {
                            Ok(loc) => {
                                let prev_sim = g
                                    .locations
                                    .get(&loc.sender_device_id)
                                    .map(|existing| existing.simulated);
                                if loc.sender_user_id != my_user_id && prev_sim != Some(loc.simulated)
                                {
                                    if loc.simulated {
                                        source_notice = Some((
                                            "warn",
                                            format!(
                                                "@{} ({}) is sharing a SIMULATED location.",
                                                loc.sender_callsign, loc.sender_device_label
                                            ),
                                        ));
                                    } else {
                                        source_notice = Some((
                                            "ok",
                                            format!(
                                                "@{} ({}) is sharing a REAL GPS location.",
                                                loc.sender_callsign, loc.sender_device_label
                                            ),
                                        ));
                                    }
                                }
                                let incoming_avatar = loc.avatar_data_url.clone().and_then(|raw| {
                                    let t = raw.trim();
                                    if t.starts_with("data:image/") && t.len() <= 250_000 {
                                        Some(t.to_string())
                                    } else {
                                        None
                                    }
                                });
                                if loc.sender_user_id == my_user_id {
                                    let incoming_ts = if loc.avatar_updated_at_ms > 0 {
                                        loc.avatar_updated_at_ms
                                    } else if incoming_avatar.is_some() {
                                        1
                                    } else {
                                        0
                                    };
                                    if incoming_ts > 0 {
                                        if let Some(p_mut) = g.profile.as_mut() {
                                            if incoming_ts > p_mut.my_avatar_updated_at_ms
                                                || (incoming_ts == p_mut.my_avatar_updated_at_ms
                                                    && p_mut.my_avatar.is_none()
                                                    && incoming_avatar.is_some())
                                            {
                                                p_mut.my_avatar = incoming_avatar.clone();
                                                p_mut.my_avatar_updated_at_ms = incoming_ts;
                                                for existing in p_mut.peer_locations.values_mut() {
                                                    if existing.user_id == my_user_id {
                                                        existing.avatar_data_url = incoming_avatar.clone();
                                                    }
                                                }
                                                let _ = self.store.save(p_mut);
                                                avatar_synced = true;
                                            }
                                        }
                                        if avatar_synced {
                                            for existing in g.locations.values_mut() {
                                                if existing.user_id == my_user_id {
                                                    existing.avatar_data_url = incoming_avatar.clone();
                                                }
                                            }
                                            avatar_synced_republish = g.my_location.clone();
                                        }
                                    }
                                }
                                let effective_avatar = if loc.sender_user_id == my_user_id {
                                    g.profile.as_ref().and_then(|p| p.my_avatar.clone())
                                } else {
                                    incoming_avatar
                                };
                                let mut telem = LiveDeviceTelemetry {
                                    user_id: loc.sender_user_id,
                                    device_id: loc.sender_device_id,
                                    callsign: loc.sender_callsign,
                                    device_label: loc.sender_device_label,
                                    lat: loc.lat,
                                    lon: loc.lon,
                                    accuracy_m: loc.accuracy_m,
                                    heading_deg: loc.heading_deg,
                                    speed_mps: loc.speed_mps,
                                    precision: loc.precision,
                                    ts_ms: loc.ts_ms,
                                    distance_m: None,
                                    distance_label: None,
                                    bearing_deg: None,
                                    cardinal: None,
                                    arrow: None,
                                    color: sanitize_hex_color(loc.color.clone()),
                                    simulated: loc.simulated,
                                    home: loc.home,
                                    avatar_data_url: effective_avatar,
                                };
                                recompute_relative(&mut telem, my_loc.as_ref());
                                // Only overwrite stored position if incoming timestamp is >= stored timestamp
                                // (or if the stored timestamp was erroneously in the future due to clock skew)
                                let my_device_id = g.profile.as_ref().map(|p| p.device_id);
                                let known_active = is_known_active_device(
                                    &g.own_devices,
                                    &g.peers,
                                    my_device_id,
                                    loc.sender_device_id,
                                );
                                let now_ms = Utc::now().timestamp_millis();
                                let should_update = known_active
                                    && g.locations
                                        .get(&telem.device_id)
                                        .map(|existing| {
                                            telem.ts_ms >= existing.ts_ms
                                                || existing.ts_ms > now_ms + 60_000
                                        })
                                        .unwrap_or(true);
                                if should_update {
                                    g.locations.insert(telem.device_id, telem.clone());
                                    if let Some(p_mut) = g.profile.as_mut() {
                                        p_mut.peer_locations.insert(telem.device_id, telem.clone());
                                        let _ = self.store.save(p_mut);
                                    }
                                    Some(telem)
                                } else {
                                    None
                                }
                            }
                            Err(_) => None,
                        },
                        Err(e) => {
                            warn!("Failed to decrypt location envelope: {}", e);
                            None
                        }
                    }
                };

                if let Some((kind, text)) = source_notice {
                    let _ = self
                        .app
                        .emit("dump://system", serde_json::json!({ "kind": kind, "text": text }));
                }
                if let Some(telem) = telem_opt {
                    let _ = self.app.emit("dump://location", telem);
                    self.emit_snapshot().await;
                } else if avatar_synced {
                    self.emit_snapshot().await;
                }
                if let Some(l) = avatar_synced_republish {
                    let _ = self
                        .publish_location_with_ts(
                            l.lat,
                            l.lon,
                            l.accuracy_m,
                            l.heading_deg,
                            l.speed_mps,
                            l.simulated,
                            l.ts_ms,
                        )
                        .await;
                }
            }
            ServerWsMessage::LocationCleared {
                sender_device_id, ..
            } => {
                {
                    let mut g = self.inner.write().await;
                    g.locations.remove(&sender_device_id);
                    if let Some(p_mut) = g.profile.as_mut() {
                        if p_mut.peer_locations.remove(&sender_device_id).is_some() {
                            let _ = self.store.save(p_mut);
                        }
                    }
                }
                self.emit_snapshot().await;
            }
            ServerWsMessage::PeerUpdated { peer } => {
                let rebroadcast_loc = {
                    let mut g = self.inner.write().await;
                    let prev_online_ids: std::collections::HashSet<Uuid> = g
                        .peers
                        .iter()
                        .find(|p| p.user_id == peer.user_id)
                        .map(|p| {
                            p.devices
                                .iter()
                                .filter(|d| d.online)
                                .map(|d| d.device_id)
                                .collect()
                        })
                        .unwrap_or_default();
                    let newly_online = peer
                        .devices
                        .iter()
                        .any(|d| d.online && !prev_online_ids.contains(&d.device_id));
                    let peer_uid = peer.user_id;
                    let valid_peer_devs: std::collections::HashSet<Uuid> =
                        peer.devices.iter().map(|d| d.device_id).collect();
                    upsert_peer(&mut g.peers, peer);
                    g.locations
                        .retain(|dev_id, l| l.user_id != peer_uid || valid_peer_devs.contains(dev_id));
                    let peers_clone = g.peers.clone();
                    if let Some(p_mut) = g.profile.as_mut() {
                        p_mut.cached_peers = peers_clone;
                        p_mut.peer_locations.retain(|dev_id, l| {
                            l.user_id != peer_uid || valid_peer_devs.contains(dev_id)
                        });
                        let _ = self.store.save(p_mut);
                    }
                    if newly_online {
                        g.my_location.clone()
                    } else {
                        None
                    }
                };
                self.emit_snapshot().await;
                // When a friend's device comes online, re-share our last saved position so
                // they immediately see us even if the server restarted or its cache expired.
                if let Some(loc) = rebroadcast_loc {
                    let _ = self
                        .publish_location_with_ts(
                            loc.lat,
                            loc.lon,
                            loc.accuracy_m,
                            loc.heading_deg,
                            loc.speed_mps,
                            loc.simulated,
                            loc.ts_ms,
                        )
                        .await;
                }
            }
            ServerWsMessage::PeerRemoved { peer_user_id } => {
                {
                    let mut g = self.inner.write().await;
                    g.peers.retain(|p| p.user_id != peer_user_id);
                    g.locations.retain(|_, l| l.user_id != peer_user_id);
                    let peers_clone = g.peers.clone();
                    if let Some(p_mut) = g.profile.as_mut() {
                        p_mut.cached_peers = peers_clone;
                        p_mut.peer_locations.retain(|_, l| l.user_id != peer_user_id);
                        let _ = self.store.save(p_mut);
                    }
                }
                self.emit_snapshot().await;
            }
            ServerWsMessage::GroupUpdated { group } => {
                {
                    let mut g = self.inner.write().await;
                    upsert_group(&mut g.groups, group);
                }
                self.emit_snapshot().await;
            }
            ServerWsMessage::GroupRemoved { group_id } => {
                {
                    let mut g = self.inner.write().await;
                    g.groups.retain(|grp| grp.group_id != group_id);
                }
                self.emit_snapshot().await;
            }
            ServerWsMessage::OwnDevicesUpdated { devices } => {
                let (other_device_came_online, has_avatar, saved_loc) = {
                    let mut g = self.inner.write().await;
                    let my_device_id = g.profile.as_ref().map(|p| p.device_id);
                    let prev_online: std::collections::HashSet<Uuid> = g
                        .own_devices
                        .iter()
                        .filter(|d| d.online)
                        .map(|d| d.device_id)
                        .collect();
                    let newly_online = devices.iter().any(|d| {
                        Some(d.device_id) != my_device_id
                            && d.online
                            && !prev_online.contains(&d.device_id)
                    });
                    let my_user_id = g.profile.as_ref().map(|p| p.user_id);
                    let valid_own_devs: std::collections::HashSet<Uuid> = devices
                        .iter()
                        .map(|d| d.device_id)
                        .filter(|id| Some(*id) != my_device_id)
                        .collect();
                    g.own_devices = devices.clone();
                    if let Some(uid) = my_user_id {
                        g.locations
                            .retain(|dev_id, l| l.user_id != uid || valid_own_devs.contains(dev_id));
                    }
                    if let Some(p_mut) = g.profile.as_mut() {
                        p_mut.cached_own_devices = devices;
                        let uid = p_mut.user_id;
                        p_mut.peer_locations.retain(|dev_id, l| {
                            l.user_id != uid || valid_own_devs.contains(dev_id)
                        });
                        let _ = self.store.save(p_mut);
                    }
                    let has_avatar = g
                        .profile
                        .as_ref()
                        .map(|p| p.my_avatar.is_some() || p.my_avatar_updated_at_ms > 0)
                        .unwrap_or(false);
                    (newly_online, has_avatar, g.my_location.clone())
                };
                self.emit_snapshot().await;
                // Push our current profile photo & location whenever another device on our account comes online
                if other_device_came_online {
                    if has_avatar {
                        self.broadcast_avatar_sync().await;
                    }
                    if let Some(loc) = saved_loc {
                        let _ = self
                            .publish_location_with_ts(
                                loc.lat,
                                loc.lon,
                                loc.accuracy_m,
                                loc.heading_deg,
                                loc.speed_mps,
                                loc.simulated,
                                loc.ts_ms,
                            )
                            .await;
                    }
                }
            }
            ServerWsMessage::ThemeUpdated { theme } => {
                if let Some(t) = sanitize_theme(Some(theme)) {
                    {
                        let mut g = self.inner.write().await;
                        if let Some(p) = g.profile.as_mut() {
                            p.theme = Some(t.clone());
                            let _ = self.store.save(p);
                        }
                    }
                    crate::apply_desktop_app_icon(&self.app, &t);
                    self.emit_snapshot().await;
                }
            }
            ServerWsMessage::Error { code, message } => {
                let is_revoked = code == "ERR_DEVICE_REVOKED";
                if !is_revoked {
                    crate::crash_report::report_error_async(
                        "error",
                        "relay_ws_error",
                        format!("[{}] {}", code, message),
                        None,
                        None,
                    );
                }
                let _ = self
                    .app
                    .emit("dump://error", serde_json::json!({ "code": code, "message": message }));
                if is_revoked {
                    let _ = self.logout().await;
                }
            }
            ServerWsMessage::Pong { .. } => {}
        }
    }

    fn notify_if_update_newer(&self, ann: &UpdateAnnouncement) {
        #[cfg(target_os = "android")]
        let target = (ann.android_version.as_deref(), ann.android_notes.as_deref());
        #[cfg(not(target_os = "android"))]
        let target = (ann.desktop_version.as_deref(), ann.desktop_notes.as_deref());

        if let Some(ver) = target.0 {
            if crate::updater::is_newer_semver(env!("CARGO_PKG_VERSION"), ver) {
                let _ = self.app.emit(
                    "dump://update-check-requested",
                    serde_json::json!({
                        "version": ver,
                        "notes": target.1.unwrap_or(""),
                    }),
                );
            }
        }
    }

    fn send_chat_notification_for_channel(
        &self,
        title: &str,
        body: &str,
        channel_id: &str,
        is_group: bool,
    ) {
        if body.is_empty() {
            return;
        }
        #[cfg(target_os = "android")]
        {
            if crate::bg_location::is_android_ui_active() {
                return;
            }
            if crate::bg_location::notify_android_chat(title, body, channel_id, is_group) {
                return;
            }
        }
        let _ = (channel_id, is_group);
        self.send_chat_notification(title, body);
    }

    fn send_chat_notification(&self, title: &str, body: &str) {
        if body.is_empty() {
            return;
        }
        if let Err(err) = self
            .app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show()
        {
            warn!("Failed to show chat notification: {}", err);
        }
    }
}

pub(crate) fn format_notification_body(body: &str, has_image: bool) -> String {
    let trimmed = body.trim();
    let text = if trimmed.is_empty() && has_image {
        "[Image]".to_string()
    } else if !trimmed.is_empty() && has_image {
        format!("[Image] {}", trimmed)
    } else {
        trimmed.to_string()
    };
    truncate_chars(&text, 180)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", collected)
    } else {
        collected
    }
}

fn sanitize_theme(opt: Option<String>) -> Option<String> {
    let raw = opt?;
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "phosphor" | "amber" | "cyan" | "mono" => Some(s),
        _ => None,
    }
}

fn sanitize_hex_color(opt: Option<String>) -> Option<String> {
    let raw = opt?;
    let s = raw.trim().trim_start_matches('#');
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("#{}", s.to_ascii_lowercase()))
    } else if s.len() == 3 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(7);
        out.push('#');
        for ch in s.chars() {
            let lo = ch.to_ascii_lowercase();
            out.push(lo);
            out.push(lo);
        }
        Some(out)
    } else {
        None
    }
}

fn effective_precision(mine: LocationPrecision, per_peer: LocationPrecision) -> LocationPrecision {
    match (mine, per_peer) {
        (LocationPrecision::Ghost, _) | (_, LocationPrecision::Ghost) => LocationPrecision::Ghost,
        (LocationPrecision::Fuzzy, _) | (_, LocationPrecision::Fuzzy) => LocationPrecision::Fuzzy,
        _ => LocationPrecision::Live,
    }
}

fn validate_image_data_url(opt: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = opt else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.starts_with("data:image/") {
        return Err("Unsupported image format".into());
    }
    if trimmed.len() > 2 * 1024 * 1024 {
        return Err("Image is too large (max 2 MB)".into());
    }
    Ok(Some(trimmed.to_string()))
}

fn encrypt_for_peer_and_own(
    profile: &StoredProfile,
    peer: &PeerSummary,
    own_devices: &[DeviceInfo],
    plaintext: &[u8],
) -> Result<Vec<EncryptedEnvelope>, String> {
    let mut envelopes = Vec::new();
    for dev in &peer.devices {
        let env = profile
            .keys
            .encrypt_for(dev.device_id, &dev.x25519_pubkey, CONTEXT_CHAT, plaintext)
            .map_err(|e| format!("E2EE encrypt failed: {}", e))?;
        envelopes.push(env);
    }
    for my_dev in own_devices {
        if my_dev.device_id != profile.device_id {
            if let Ok(env) = profile.keys.encrypt_for(
                my_dev.device_id,
                &my_dev.x25519_pubkey,
                CONTEXT_CHAT,
                plaintext,
            ) {
                envelopes.push(env);
            }
        }
    }
    Ok(envelopes)
}

fn encrypt_for_group(
    profile: &StoredProfile,
    group: &GroupSummary,
    plaintext: &[u8],
) -> Vec<EncryptedEnvelope> {
    let mut envelopes = Vec::new();
    for member in &group.members {
        for dev in &member.devices {
            if dev.device_id == profile.device_id {
                continue;
            }
            if let Ok(env) = profile.keys.encrypt_for(
                dev.device_id,
                &dev.x25519_pubkey,
                CONTEXT_CHAT,
                plaintext,
            ) {
                envelopes.push(env);
            }
        }
    }
    envelopes
}

fn prune_expired_messages(profile: &mut StoredProfile, now_ms: i64) -> bool {
    let mut changed = false;
    for (chan_id, list) in profile.messages.iter_mut() {
        let timer_ms = profile
            .chat_timers
            .get(chan_id)
            .map(|&s| (s as i64).saturating_mul(1000));
        let before = list.len();
        list.retain(|m| {
            let exp_ok = m.expires_at_ms.map_or(true, |exp| exp > now_ms);
            let timer_ok = timer_ms.map_or(true, |ttl| m.sent_at_ms.saturating_add(ttl) > now_ms);
            exp_ok && timer_ok
        });
        if list.len() != before {
            changed = true;
        }
    }
    for (chan_id, list) in profile.group_messages.iter_mut() {
        let timer_ms = profile
            .chat_timers
            .get(chan_id)
            .map(|&s| (s as i64).saturating_mul(1000));
        let before = list.len();
        list.retain(|m| {
            let exp_ok = m.expires_at_ms.map_or(true, |exp| exp > now_ms);
            let timer_ok = timer_ms.map_or(true, |ttl| m.sent_at_ms.saturating_add(ttl) > now_ms);
            exp_ok && timer_ok
        });
        if list.len() != before {
            changed = true;
        }
    }
    changed
}

fn format_ttl_label(secs: u64) -> String {
    if secs % 86400 == 0 {
        format!("{}d", secs / 86400)
    } else if secs % 3600 == 0 {
        format!("{}h", secs / 3600)
    } else if secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{}s", secs)
    }
}

fn recompute_relative(telem: &mut LiveDeviceTelemetry, my_loc: Option<&MyLocation>) {
    if let Some(origin) = my_loc {
        let d = haversine_distance_m(origin.lat, origin.lon, telem.lat, telem.lon);
        let b = initial_bearing_deg(origin.lat, origin.lon, telem.lat, telem.lon);
        let (card, arrow) = compass_cardinal(b);
        telem.distance_m = Some(d);
        telem.distance_label = Some(format_distance(d));
        telem.bearing_deg = Some(b);
        telem.cardinal = Some(card.to_string());
        telem.arrow = Some(arrow.to_string());
    }
}

fn upsert_peer(peers: &mut Vec<PeerSummary>, peer: PeerSummary) {
    if let Some(existing) = peers.iter_mut().find(|p| p.user_id == peer.user_id) {
        *existing = peer;
    } else {
        peers.push(peer);
    }
}

/// Removes cached telemetry for any device that no longer exists in `own_devices` or `peers`
/// (e.g. deleted/revoked devices or unpaired accounts), as well as entries for `my_device_id`.
/// Returns `true` if any entries were removed.
fn prune_dead_device_locations(
    locations: &mut HashMap<Uuid, LiveDeviceTelemetry>,
    own_devices: &[DeviceInfo],
    peers: &[PeerSummary],
    my_device_id: Option<Uuid>,
) -> bool {
    if own_devices.is_empty() && peers.is_empty() {
        return false;
    }
    let mut active_ids: std::collections::HashSet<Uuid> = own_devices
        .iter()
        .map(|d| d.device_id)
        .filter(|id| Some(*id) != my_device_id)
        .collect();
    for peer in peers {
        for d in &peer.devices {
            active_ids.insert(d.device_id);
        }
    }
    let before = locations.len();
    locations.retain(|dev_id, _| active_ids.contains(dev_id));
    locations.len() != before
}

fn is_known_active_device(
    own_devices: &[DeviceInfo],
    peers: &[PeerSummary],
    my_device_id: Option<Uuid>,
    sender_device_id: Uuid,
) -> bool {
    if Some(sender_device_id) == my_device_id {
        return false;
    }
    if own_devices.is_empty() && peers.is_empty() {
        return true;
    }
    own_devices.iter().any(|d| d.device_id == sender_device_id)
        || peers
            .iter()
            .any(|p| p.devices.iter().any(|d| d.device_id == sender_device_id))
}

fn upsert_group(groups: &mut Vec<GroupSummary>, group: GroupSummary) {
    if let Some(existing) = groups.iter_mut().find(|g| g.group_id == group.group_id) {
        *existing = group;
    } else {
        groups.push(group);
    }
}

fn normalize_server_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

fn http_to_ws_url(http_url: &str) -> String {
    if let Some(rest) = http_url.strip_prefix("https://") {
        format!("wss://{}", rest)
    } else if let Some(rest) = http_url.strip_prefix("http://") {
        format!("ws://{}", rest)
    } else {
        format!("ws://{}", http_url)
    }
}

async fn parse_api_response<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
) -> Result<T, String> {
    let url = resp.url().path().to_string();
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if status.is_success() {
        serde_json::from_str::<T>(&text).map_err(|e| {
            let msg = format!("Invalid server response on {}: {}", url, e);
            crate::crash_report::report_error_async("error", "http_parse", &msg, None, None);
            msg
        })
    } else if let Ok(api_err) = serde_json::from_str::<ApiError>(&text) {
        if status.is_server_error() {
            crate::crash_report::report_error_async(
                "error",
                "http_5xx",
                format!("HTTP {} on {}: [{}] {}", status.as_u16(), url, api_err.code, api_err.message),
                None,
                None,
            );
        }
        Err(format!("[{}] {}", api_err.code, api_err.message))
    } else {
        if status.is_server_error() {
            crate::crash_report::report_error_async(
                "error",
                "http_5xx",
                format!("HTTP {} on {}: {}", status.as_u16(), url, text),
                None,
                None,
            );
        }
        Err(format!("HTTP {}: {}", status.as_u16(), text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_hex_color_normalizes_and_rejects_invalid() {
        assert_eq!(
            sanitize_hex_color(Some("#39FF88".into())),
            Some("#39ff88".into())
        );
        assert_eq!(
            sanitize_hex_color(Some("ff00aa".into())),
            Some("#ff00aa".into())
        );
        assert_eq!(
            sanitize_hex_color(Some("#f0A".into())),
            Some("#ff00aa".into())
        );
        assert_eq!(sanitize_hex_color(Some("not-a-hex".into())), None);
        assert_eq!(sanitize_hex_color(Some("#12345".into())), None);
        assert_eq!(sanitize_hex_color(None), None);
    }

    #[test]
    fn chat_control_ping_roundtrips_json() {
        let ctrl = ChatControl::Ping {
            lat: 35.6595,
            lon: 139.7004,
            color: Some("#ff4d94".into()),
            simulated: true,
            active: true,
        };
        let json = serde_json::to_string(&ctrl).unwrap();
        let back: ChatControl = serde_json::from_str(&json).unwrap();
        assert_eq!(ctrl, back);
    }

    #[test]
    fn format_notification_body_handles_text_images_and_truncation() {
        assert_eq!(format_notification_body("  hello world  ", false), "hello world");
        assert_eq!(format_notification_body("", true), "[Image]");
        assert_eq!(format_notification_body("look at this", true), "[Image] look at this");
        let long = "a".repeat(200);
        let formatted = format_notification_body(&long, false);
        assert_eq!(formatted.chars().count(), 181);
        assert!(formatted.ends_with('…'));
    }

    #[test]
    fn prune_dead_device_locations_removes_deleted_and_self_devices() {
        let my_uid = Uuid::new_v4();
        let my_dev = Uuid::new_v4();
        let active_own_dev = Uuid::new_v4();
        let deleted_own_dev = Uuid::new_v4();
        let peer_uid = Uuid::new_v4();
        let active_peer_dev = Uuid::new_v4();
        let deleted_peer_dev = Uuid::new_v4();

        let make_dev = |user_id: Uuid, device_id: Uuid, label: &str| DeviceInfo {
            device_id,
            user_id,
            label: label.into(),
            platform: Platform::Android,
            ed25519_pubkey: String::new(),
            x25519_pubkey: String::new(),
            online: true,
            last_seen_ms: 1000,
        };
        let make_telem = |user_id: Uuid, device_id: Uuid| LiveDeviceTelemetry {
            user_id,
            device_id,
            callsign: "u".into(),
            device_label: "d".into(),
            lat: 1.0,
            lon: 2.0,
            accuracy_m: 10.0,
            heading_deg: None,
            speed_mps: None,
            precision: LocationPrecision::Live,
            ts_ms: 1000,
            distance_m: None,
            distance_label: None,
            bearing_deg: None,
            cardinal: None,
            arrow: None,
            color: None,
            simulated: false,
            home: None,
            avatar_data_url: None,
        };

        let own_devices = vec![
            make_dev(my_uid, my_dev, "mac"),
            make_dev(my_uid, active_own_dev, "iphone"),
        ];
        let peers = vec![PeerSummary {
            user_id: peer_uid,
            callsign: "bob".into(),
            share_mode_from_me: LocationPrecision::Live,
            linked_at_ms: 1000,
            devices: vec![make_dev(peer_uid, active_peer_dev, "win")],
            invited_by_callsign: None,
            invited_count: 0,
            joined_at_ms: 1000,
        }];

        let mut locs = HashMap::new();
        locs.insert(my_dev, make_telem(my_uid, my_dev));
        locs.insert(active_own_dev, make_telem(my_uid, active_own_dev));
        locs.insert(deleted_own_dev, make_telem(my_uid, deleted_own_dev));
        locs.insert(active_peer_dev, make_telem(peer_uid, active_peer_dev));
        locs.insert(deleted_peer_dev, make_telem(peer_uid, deleted_peer_dev));

        assert!(prune_dead_device_locations(
            &mut locs,
            &own_devices,
            &peers,
            Some(my_dev),
        ));
        assert_eq!(locs.len(), 2);
        assert!(locs.contains_key(&active_own_dev));
        assert!(locs.contains_key(&active_peer_dev));
        assert!(!locs.contains_key(&deleted_own_dev));
        assert!(!locs.contains_key(&deleted_peer_dev));
        assert!(!locs.contains_key(&my_dev));
    }
}
