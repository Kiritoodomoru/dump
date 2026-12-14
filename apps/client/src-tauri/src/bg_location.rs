#![allow(dead_code)]

use crate::engine::{format_notification_body, ClientEngine, IncomingCallSignalEvent};
use crate::storage::{
    record_location_dwell, LiveDeviceTelemetry, MyLocation, ProfileStore, StoredProfile,
};
use chrono::Utc;
use dump_crypto::{CONTEXT_CHAT, CONTEXT_LOCATION};
use dump_geo::fuzz_coordinates;
#[cfg(target_os = "android")]
use dump_protocol::CallKind;
use dump_protocol::{
    AuthSessionResponse, CallSignalKind, ChallengeRequest, ChallengeResponse,
    ChatControl, ChatPayload, ClientWsMessage, EncryptedEnvelope, GroupChatPayload,
    LocationPayload, LocationPrecision, ServerWsMessage, VerifyChallengeRequest,
};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use uuid::Uuid;

static GLOBAL_ENGINE: OnceLock<Arc<ClientEngine>> = OnceLock::new();
static BG_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

static ANDROID_UI_ACTIVE: AtomicBool = AtomicBool::new(false);
static BG_RELAY_RUNNING: AtomicBool = AtomicBool::new(false);
static BG_RELAY_WANT_STOP: AtomicBool = AtomicBool::new(false);
static BG_RELAY_STOP_NOTIFY: OnceLock<Notify> = OnceLock::new();
static BG_RELAY_WAKE_NOTIFY: OnceLock<Notify> = OnceLock::new();
static BG_WS_TX: OnceLock<Mutex<Option<mpsc::UnboundedSender<ClientWsMessage>>>> = OnceLock::new();
static BG_DATA_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

#[derive(Debug, Clone)]
struct PendingIncomingCall {
    call_id: Uuid,
    received_at_ms: i64,
    offer: IncomingCallSignalEvent,
    candidates: Vec<IncomingCallSignalEvent>,
}

static PENDING_BG_CALL: OnceLock<Mutex<Option<PendingIncomingCall>>> = OnceLock::new();

fn pending_call_lock() -> &'static Mutex<Option<PendingIncomingCall>> {
    PENDING_BG_CALL.get_or_init(|| Mutex::new(None))
}

fn bg_ws_tx_lock() -> &'static Mutex<Option<mpsc::UnboundedSender<ClientWsMessage>>> {
    BG_WS_TX.get_or_init(|| Mutex::new(None))
}

fn bg_data_dir_lock() -> &'static Mutex<Option<PathBuf>> {
    BG_DATA_DIR.get_or_init(|| Mutex::new(None))
}

fn bg_stop_notify() -> &'static Notify {
    BG_RELAY_STOP_NOTIFY.get_or_init(Notify::new)
}

fn bg_wake_notify() -> &'static Notify {
    BG_RELAY_WAKE_NOTIFY.get_or_init(Notify::new)
}

pub fn register_global_engine(engine: Arc<ClientEngine>) {
    let _ = GLOBAL_ENGINE.set(engine);
    BG_RELAY_WANT_STOP.store(true, Ordering::SeqCst);
    bg_stop_notify().notify_waiters();
}

pub fn set_android_ui_active(active: bool) {
    ANDROID_UI_ACTIVE.store(active, Ordering::SeqCst);
}

pub fn is_android_ui_active() -> bool {
    ANDROID_UI_ACTIVE.load(Ordering::SeqCst)
}

/// Records incoming call offers/ICE candidates in memory so if Android was in the background
/// or MainActivity was swiped away and is now waking up, CallManager gets the full offer + ICE.
pub fn handle_call_signal_for_bg(ev: &IncomingCallSignalEvent) {
    let mut guard = pending_call_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now_ms = Utc::now().timestamp_millis();
    match ev.kind {
        CallSignalKind::Offer if !ev.from_own_account => {
            *guard = Some(PendingIncomingCall {
                call_id: ev.call_id,
                received_at_ms: now_ms,
                offer: ev.clone(),
                candidates: Vec::new(),
            });
        }
        CallSignalKind::IceCandidate if !ev.from_own_account => {
            if let Some(pending) = guard.as_mut() {
                if pending.call_id == ev.call_id && pending.candidates.len() < 64 {
                    pending.candidates.push(ev.clone());
                }
            }
        }
        CallSignalKind::Hangup
        | CallSignalKind::Reject
        | CallSignalKind::Busy
        | CallSignalKind::AnsweredElsewhere => {
            if let Some(pending) = guard.as_ref() {
                if pending.call_id == ev.call_id {
                    *guard = None;
                }
            }
        }
        _ => {}
    }
}

/// Drains any fresh (<= 55s old) pending incoming call offer + ICE candidates for the frontend.
pub fn take_pending_incoming_call() -> Vec<IncomingCallSignalEvent> {
    let mut guard = pending_call_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(pending) = guard.take() else {
        return Vec::new();
    };
    let now_ms = Utc::now().timestamp_millis();
    if now_ms.saturating_sub(pending.received_at_ms) > 55_000 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(1 + pending.candidates.len());
    out.push(pending.offer);
    out.extend(pending.candidates);
    out
}

pub fn clear_pending_incoming_call(call_id: Option<Uuid>) {
    let mut guard = pending_call_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match (call_id, guard.as_ref()) {
        (None, _) => *guard = None,
        (Some(cid), Some(p)) if p.call_id == cid => *guard = None,
        _ => {}
    }
}

pub(crate) fn bg_runtime() -> &'static tokio::runtime::Runtime {
    BG_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to create background relay tokio runtime")
    })
}

fn http_to_ws_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{}", rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{}", rest)
    } else {
        format!("wss://{}", trimmed)
    }
}

fn sanitize_hex_color(opt: Option<String>) -> Option<String> {
    let raw = opt?;
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(|b| b.is_ascii_hexdigit()) {
        Some(s.to_ascii_lowercase())
    } else {
        None
    }
}

fn sanitize_avatar_url(opt: Option<String>) -> Option<String> {
    opt.and_then(|raw| {
        let t = raw.trim();
        if t.starts_with("data:image/") && t.len() <= 250_000 {
            Some(t.to_string())
        } else {
            None
        }
    })
}

fn sanitize_theme(opt: Option<String>) -> Option<String> {
    let raw = opt?;
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "phosphor" | "amber" | "cyan" | "mono" => Some(s),
        _ => None,
    }
}

fn find_profile_store(data_dir: &Path) -> Option<(ProfileStore, StoredProfile)> {
    let mut candidate_dirs = vec![data_dir.to_path_buf()];
    if let Some(parent) = data_dir.parent() {
        candidate_dirs.push(parent.to_path_buf());
    }
    candidate_dirs.push(data_dir.join("files"));

    for dir in candidate_dirs {
        let s = ProfileStore::new(&dir);
        if let Some(p) = s.load() {
            return Some((s, p));
        }
    }
    None
}

async fn refresh_token_standalone(profile: &mut StoredProfile) -> Result<String, String> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let base = profile.server_url.trim_end_matches('/');
    let chal_resp = http
        .post(format!("{}/v1/auth/challenge", base))
        .json(&ChallengeRequest {
            device_id: profile.device_id,
        })
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !chal_resp.status().is_success() {
        let status = chal_resp.status();
        let text = chal_resp.text().await.unwrap_or_default();
        return Err(format!("challenge status {} {}", status, text));
    }
    let chal: ChallengeResponse = chal_resp.json().await.map_err(|e| e.to_string())?;
    let sig = profile
        .keys
        .sign(chal.nonce.as_bytes())
        .map_err(|e| e.to_string())?;
    let verify_resp = http
        .post(format!("{}/v1/auth/verify", base))
        .json(&VerifyChallengeRequest {
            device_id: profile.device_id,
            challenge_id: chal.challenge_id,
            signature: sig,
        })
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !verify_resp.status().is_success() {
        let status = verify_resp.status();
        let text = verify_resp.text().await.unwrap_or_default();
        return Err(format!("verify status {} {}", status, text));
    }
    let auth: AuthSessionResponse = verify_resp.json().await.map_err(|e| e.to_string())?;
    profile.auth_token = auth.auth_token.clone();
    profile.cached_peers = auth.peers;
    profile.cached_own_devices = auth.own_devices;
    Ok(auth.auth_token)
}

fn build_location_envelopes(
    profile: &StoredProfile,
    lat: f64,
    lon: f64,
    accuracy_m: f32,
    heading_deg: Option<f32>,
    speed_mps: Option<f32>,
    ts_ms: i64,
) -> Vec<EncryptedEnvelope> {
    let mut envelopes = Vec::new();
    for peer in &profile.cached_peers {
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
            ts_ms,
            color: sanitize_hex_color(profile.my_color.clone()),
            simulated: false,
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
        ts_ms,
        color: sanitize_hex_color(profile.my_color.clone()),
        simulated: false,
        home: profile.my_home.clone(),
        avatar_data_url: profile.my_avatar.clone(),
        avatar_updated_at_ms: profile.my_avatar_updated_at_ms,
    };
    if let Ok(plain) = serde_json::to_vec(&own_payload) {
        for my_dev in &profile.cached_own_devices {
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

    envelopes
}

fn process_standalone_server_msg(
    profile: &mut StoredProfile,
    group_names: &mut HashMap<Uuid, String>,
    msg: ServerWsMessage,
) -> (bool, bool, bool) {
    // Returns: (profile_dirty, got_ready, device_revoked)
    let mut dirty = false;
    let mut got_ready = false;
    let mut revoked = false;
    let now_ms = Utc::now().timestamp_millis();

    match msg {
        ServerWsMessage::Ready {
            peers,
            own_devices,
            groups,
            theme,
            ..
        } => {
            let mut active_ids: std::collections::HashSet<Uuid> = own_devices
                .iter()
                .map(|d| d.device_id)
                .filter(|id| *id != profile.device_id)
                .collect();
            for p in &peers {
                for d in &p.devices {
                    active_ids.insert(d.device_id);
                }
            }
            profile
                .peer_locations
                .retain(|dev_id, _| active_ids.contains(dev_id));
            profile.cached_peers = peers;
            profile.cached_own_devices = own_devices;
            if let Some(t) = sanitize_theme(theme) {
                profile.theme = Some(t);
            }
            group_names.clear();
            for grp in groups {
                group_names.insert(grp.group_id, grp.name);
            }
            dirty = true;
            got_ready = true;
        }
        ServerWsMessage::PeerUpdated { peer } => {
            let peer_uid = peer.user_id;
            let valid_devs: std::collections::HashSet<Uuid> =
                peer.devices.iter().map(|d| d.device_id).collect();
            profile
                .peer_locations
                .retain(|dev_id, loc| loc.user_id != peer_uid || valid_devs.contains(dev_id));
            if let Some(existing) = profile
                .cached_peers
                .iter_mut()
                .find(|p| p.user_id == peer.user_id)
            {
                *existing = peer;
            } else {
                profile.cached_peers.push(peer);
            }
            dirty = true;
        }
        ServerWsMessage::PeerRemoved { peer_user_id } => {
            profile
                .cached_peers
                .retain(|p| p.user_id != peer_user_id);
            profile
                .peer_locations
                .retain(|_, loc| loc.user_id != peer_user_id);
            dirty = true;
        }
        ServerWsMessage::OwnDevicesUpdated { devices } => {
            let my_uid = profile.user_id;
            let my_dev = profile.device_id;
            let valid_own: std::collections::HashSet<Uuid> = devices
                .iter()
                .map(|d| d.device_id)
                .filter(|id| *id != my_dev)
                .collect();
            profile
                .peer_locations
                .retain(|dev_id, loc| loc.user_id != my_uid || valid_own.contains(dev_id));
            profile.cached_own_devices = devices;
            dirty = true;
        }
        ServerWsMessage::GroupUpdated { group } => {
            group_names.insert(group.group_id, group.name);
        }
        ServerWsMessage::GroupRemoved { group_id } => {
            group_names.remove(&group_id);
        }
        ServerWsMessage::ThemeUpdated { theme } => {
            if let Some(t) = sanitize_theme(Some(theme)) {
                profile.theme = Some(t);
                dirty = true;
            }
        }
        ServerWsMessage::ChatEnvelope {
            envelope,
            server_ts_ms,
            ..
        } => {
            if let Ok(bytes) = profile.keys.decrypt(&envelope, CONTEXT_CHAT) {
                if let Ok(mut payload) = serde_json::from_slice::<ChatPayload>(&bytes) {
                    if server_ts_ms > 0 {
                        payload.sent_at_ms = server_ts_ms;
                    }
                    let thread_peer_id = if payload.sender_user_id == profile.user_id {
                        payload.conversation_peer_id
                    } else {
                        payload.sender_user_id
                    };
                    match payload.control.clone() {
                        Some(ChatControl::DeleteAll) => {
                            profile.messages.remove(&thread_peer_id);
                            dirty = true;
                        }
                        Some(ChatControl::SetTimer { ttl_secs }) => {
                            if let Some(s) = ttl_secs.filter(|&v| v > 0) {
                                profile.chat_timers.insert(thread_peer_id, s);
                            } else {
                                profile.chat_timers.remove(&thread_peer_id);
                            }
                            dirty = true;
                        }
                        Some(ChatControl::SyncAvatar {
                            avatar_data_url,
                            updated_at_ms,
                        }) => {
                            if payload.sender_user_id == profile.user_id {
                                let valid_avatar = sanitize_avatar_url(avatar_data_url);
                                let effective_ts = if updated_at_ms > 0 {
                                    updated_at_ms
                                } else if valid_avatar.is_some() {
                                    1
                                } else {
                                    0
                                };
                                let should_apply = effective_ts > profile.my_avatar_updated_at_ms
                                    || (effective_ts == profile.my_avatar_updated_at_ms
                                        && profile.my_avatar.is_none()
                                        && valid_avatar.is_some());
                                if should_apply {
                                    profile.my_avatar = valid_avatar.clone();
                                    profile.my_avatar_updated_at_ms = effective_ts;
                                    let my_uid = profile.user_id;
                                    for existing in profile.peer_locations.values_mut() {
                                        if existing.user_id == my_uid {
                                            existing.avatar_data_url = valid_avatar.clone();
                                        }
                                    }
                                    dirty = true;
                                }
                            }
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
                            let fresh = now_ms.saturating_sub(payload.sent_at_ms) <= 90_000;
                            let matches_target = payload.sender_user_id == profile.user_id
                                || target_device_id
                                    .map_or(true, |tid| tid == profile.device_id);
                            if fresh && matches_target {
                                let ev = IncomingCallSignalEvent {
                                    call_id,
                                    from_user_id: payload.sender_user_id,
                                    from_device_id: payload.sender_device_id,
                                    from_callsign: payload.sender_callsign.clone(),
                                    from_device_label: payload.sender_device_label.clone(),
                                    from_own_account: payload.sender_user_id == profile.user_id,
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
                                };
                                handle_call_signal_for_bg(&ev);
                                if ev.kind == CallSignalKind::Offer && !ev.from_own_account {
                                    let _ = notify_android_incoming_call(&ev, true);
                                } else if matches!(
                                    ev.kind,
                                    CallSignalKind::Hangup
                                        | CallSignalKind::Reject
                                        | CallSignalKind::Busy
                                        | CallSignalKind::AnsweredElsewhere
                                ) {
                                    cancel_android_incoming_call(&ev.call_id.to_string());
                                }
                            }
                        }
                        None => {
                            let still_valid = payload
                                .expires_at_ms
                                .map_or(true, |exp| exp > now_ms);
                            if still_valid {
                                let list = profile.messages.entry(thread_peer_id).or_default();
                                if !list.iter().any(|m| m.msg_id == payload.msg_id) {
                                    let should_notify = payload.sender_user_id != profile.user_id;
                                    let title = format!(
                                        "@{} ({})",
                                        payload.sender_callsign, payload.sender_device_label
                                    );
                                    let body = format_notification_body(
                                        &payload.body,
                                        payload.image_data_url.is_some(),
                                    );
                                    list.push(payload);
                                    dirty = true;
                                    if should_notify {
                                        let _ = notify_android_chat(
                                            &title,
                                            &body,
                                            &thread_peer_id.to_string(),
                                            false,
                                        );
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        ServerWsMessage::GroupChatEnvelope {
            group_id,
            envelope,
            server_ts_ms,
            ..
        } => {
            if let Ok(bytes) = profile.keys.decrypt(&envelope, CONTEXT_CHAT) {
                if let Ok(mut payload) = serde_json::from_slice::<GroupChatPayload>(&bytes) {
                    if server_ts_ms > 0 {
                        payload.sent_at_ms = server_ts_ms;
                    }
                    match payload.control.clone() {
                        Some(ChatControl::DeleteAll) => {
                            profile.group_messages.remove(&group_id);
                            dirty = true;
                        }
                        Some(ChatControl::SetTimer { ttl_secs }) => {
                            if let Some(s) = ttl_secs.filter(|&v| v > 0) {
                                profile.chat_timers.insert(group_id, s);
                            } else {
                                profile.chat_timers.remove(&group_id);
                            }
                            dirty = true;
                        }
                        None => {
                            let still_valid = payload
                                .expires_at_ms
                                .map_or(true, |exp| exp > now_ms);
                            if still_valid {
                                let list = profile.group_messages.entry(group_id).or_default();
                                if !list.iter().any(|m| m.msg_id == payload.msg_id) {
                                    let should_notify = payload.sender_user_id != profile.user_id;
                                    let grp_name = group_names
                                        .get(&group_id)
                                        .cloned()
                                        .unwrap_or_else(|| "group".to_string());
                                    let title = format!(
                                        "@{} in #{}",
                                        payload.sender_callsign, grp_name
                                    );
                                    let body = format_notification_body(
                                        &payload.body,
                                        payload.image_data_url.is_some(),
                                    );
                                    list.push(payload);
                                    dirty = true;
                                    if should_notify {
                                        let _ = notify_android_chat(
                                            &title,
                                            &body,
                                            &group_id.to_string(),
                                            true,
                                        );
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        ServerWsMessage::LocationEnvelope { envelope, .. } => {
            if let Ok(bytes) = profile.keys.decrypt(&envelope, CONTEXT_LOCATION) {
                if let Ok(loc) = serde_json::from_slice::<LocationPayload>(&bytes) {
                    let incoming_avatar = sanitize_avatar_url(loc.avatar_data_url);
                    if loc.sender_user_id == profile.user_id {
                        let incoming_ts = if loc.avatar_updated_at_ms > 0 {
                            loc.avatar_updated_at_ms
                        } else if incoming_avatar.is_some() {
                            1
                        } else {
                            0
                        };
                        if incoming_ts > 0
                            && (incoming_ts > profile.my_avatar_updated_at_ms
                                || (incoming_ts == profile.my_avatar_updated_at_ms
                                    && profile.my_avatar.is_none()
                                    && incoming_avatar.is_some()))
                        {
                            profile.my_avatar = incoming_avatar.clone();
                            profile.my_avatar_updated_at_ms = incoming_ts;
                            let my_uid = profile.user_id;
                            for existing in profile.peer_locations.values_mut() {
                                if existing.user_id == my_uid {
                                    existing.avatar_data_url = incoming_avatar.clone();
                                }
                            }
                            dirty = true;
                        }
                    }
                    let effective_avatar = if loc.sender_user_id == profile.user_id {
                        profile.my_avatar.clone()
                    } else {
                        incoming_avatar
                    };
                    let known_device = loc.sender_device_id != profile.device_id
                        && ((profile.cached_own_devices.is_empty() && profile.cached_peers.is_empty())
                            || profile
                                .cached_own_devices
                                .iter()
                                .any(|d| d.device_id == loc.sender_device_id)
                            || profile.cached_peers.iter().any(|p| {
                                p.devices
                                    .iter()
                                    .any(|d| d.device_id == loc.sender_device_id)
                            }));
                    let should_update = known_device
                        && profile
                            .peer_locations
                            .get(&loc.sender_device_id)
                            .map(|existing| loc.ts_ms >= existing.ts_ms)
                            .unwrap_or(true);
                    if should_update {
                        profile.peer_locations.insert(
                            loc.sender_device_id,
                            LiveDeviceTelemetry {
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
                                color: sanitize_hex_color(loc.color),
                                simulated: loc.simulated,
                                home: loc.home,
                                avatar_data_url: effective_avatar,
                            },
                        );
                        dirty = true;
                    }
                }
            }
        }
        ServerWsMessage::LocationCleared {
            sender_device_id, ..
        } => {
            if profile.peer_locations.remove(&sender_device_id).is_some() {
                dirty = true;
            }
        }
        ServerWsMessage::Error { code, .. } => {
            if code == "ERR_DEVICE_REVOKED" {
                revoked = true;
            }
        }
        _ => {}
    }

    (dirty, got_ready, revoked)
}

/// Starts a persistent standalone background WebSocket relay loop when `ClientEngine` is not
/// alive in this OS process (e.g., after the user swiped Dump away from Recents or rebooted).
/// Keeps Android continuously online for live GPS, instant chat notifications, and incoming calls.
pub fn start_standalone_relay(data_dir: PathBuf) {
    crate::crash_report::install_panic_hook();
    crate::crash_report::set_data_dir(&data_dir.join("files"));
    {
        let mut dir_guard = bg_data_dir_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *dir_guard = Some(data_dir.clone());
    }
    if GLOBAL_ENGINE.get().is_some() {
        return;
    }
    BG_RELAY_WANT_STOP.store(false, Ordering::SeqCst);
    if BG_RELAY_RUNNING.swap(true, Ordering::SeqCst) {
        bg_wake_notify().notify_waiters();
        return;
    }

    bg_runtime().spawn(async move {
        let mut backoff_secs: u64 = 2;
        let mut group_names: HashMap<Uuid, String> = HashMap::new();

        while !BG_RELAY_WANT_STOP.load(Ordering::SeqCst) && GLOBAL_ENGINE.get().is_none() {
            let dir = {
                bg_data_dir_lock()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .unwrap_or_else(|| data_dir.clone())
            };

            let Some((store, mut profile)) = find_profile_store(&dir) else {
                // Not logged in yet; wait before checking again
                tokio::select! {
                    _ = bg_stop_notify().notified() => break,
                    _ = bg_wake_notify().notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(6)) => {}
                }
                continue;
            };
            crate::crash_report::sync_target_from_profile(Some(&profile));
            crate::crash_report::flush_pending_reports_async();

            let ws_base = http_to_ws_url(&profile.server_url);
            let first_url = format!(
                "{}/v1/ws?token={}",
                ws_base,
                urlencoding::encode(&profile.auth_token)
            );

            let connect_res =
                tokio::time::timeout(Duration::from_secs(12), connect_async(&first_url)).await;

            let ws_stream_opt = match connect_res {
                Ok(Ok((stream, _))) => Some(stream),
                _ => {
                    if BG_RELAY_WANT_STOP.load(Ordering::SeqCst) || GLOBAL_ENGINE.get().is_some() {
                        break;
                    }
                    match refresh_token_standalone(&mut profile).await {
                        Ok(fresh_token) => {
                            let _ = store.save(&profile);
                            let retry_url = format!(
                                "{}/v1/ws?token={}",
                                ws_base,
                                urlencoding::encode(&fresh_token)
                            );
                            match tokio::time::timeout(
                                Duration::from_secs(12),
                                connect_async(&retry_url),
                            )
                            .await
                            {
                                Ok(Ok((stream, _))) => Some(stream),
                                _ => None,
                            }
                        }
                        Err(err) => {
                            if err.contains("ERR_DEVICE_NOT_FOUND") {
                                break;
                            }
                            None
                        }
                    }
                }
            };

            let Some(ws_stream) = ws_stream_opt else {
                tokio::select! {
                    _ = bg_stop_notify().notified() => break,
                    _ = bg_wake_notify().notified() => {
                        backoff_secs = 2;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {
                        backoff_secs = (backoff_secs * 2).min(15);
                    }
                }
                continue;
            };

            backoff_secs = 2;
            let (mut write, mut read) = ws_stream.split();
            let (tx, mut rx) = mpsc::unbounded_channel::<ClientWsMessage>();
            {
                let mut tx_guard = bg_ws_tx_lock().lock().unwrap_or_else(|e| e.into_inner());
                *tx_guard = Some(tx.clone());
            }

            let writer = tokio::spawn(async move {
                while let Some(msg) = rx.recv().await {
                    if let Ok(txt) = serde_json::to_string(&msg) {
                        if write.send(Message::Text(txt)).await.is_err() {
                            break;
                        }
                    }
                }
                let _ = write.send(Message::Close(None)).await;
            });

            let tx_ping = tx.clone();
            let pinger = tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(25));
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

            let mut device_revoked = false;
            loop {
                if BG_RELAY_WANT_STOP.load(Ordering::SeqCst) || GLOBAL_ENGINE.get().is_some() {
                    break;
                }
                tokio::select! {
                    _ = bg_stop_notify().notified() => {
                        break;
                    }
                    _ = bg_wake_notify().notified() => {
                        // Network changed or woke up: send immediate ping to verify socket health
                        if tx.send(ClientWsMessage::Ping { ts_ms: Utc::now().timestamp_millis() }).is_err() {
                            break;
                        }
                    }
                    frame_res = tokio::time::timeout(Duration::from_secs(65), read.next()) => {
                        match frame_res {
                            Ok(Some(Ok(Message::Text(text)))) => {
                                if let Ok(server_msg) = serde_json::from_str::<ServerWsMessage>(&text) {
                                    // Reload latest profile before mutating in case GPS save updated it
                                    if let Some(latest) = store.load() {
                                        profile = latest;
                                    }
                                    let (dirty, got_ready, revoked) = process_standalone_server_msg(
                                        &mut profile,
                                        &mut group_names,
                                        server_msg,
                                    );
                                    if dirty {
                                        let _ = store.save(&profile);
                                    }
                                    if got_ready && profile.precision != LocationPrecision::Ghost {
                                        if let Some(loc) = profile.last_location.clone() {
                                            let envs = build_location_envelopes(
                                                &profile,
                                                loc.lat,
                                                loc.lon,
                                                loc.accuracy_m,
                                                loc.heading_deg,
                                                loc.speed_mps,
                                                loc.ts_ms,
                                            );
                                            if !envs.is_empty() {
                                                let _ = tx.send(ClientWsMessage::SendLocation {
                                                    envelopes: envs,
                                                });
                                            }
                                        }
                                    }
                                    if revoked {
                                        device_revoked = true;
                                        break;
                                    }
                                }
                            }
                            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => {
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            {
                let mut tx_guard = bg_ws_tx_lock().lock().unwrap_or_else(|e| e.into_inner());
                *tx_guard = None;
            }
            pinger.abort();
            writer.abort();

            if device_revoked
                || BG_RELAY_WANT_STOP.load(Ordering::SeqCst)
                || GLOBAL_ENGINE.get().is_some()
            {
                break;
            }

            tokio::select! {
                _ = bg_stop_notify().notified() => break,
                _ = bg_wake_notify().notified() => {
                    backoff_secs = 2;
                }
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {
                    backoff_secs = (backoff_secs * 2).min(15);
                }
            }
        }

        {
            let mut tx_guard = bg_ws_tx_lock().lock().unwrap_or_else(|e| e.into_inner());
            *tx_guard = None;
        }
        BG_RELAY_RUNNING.store(false, Ordering::SeqCst);
    });
}

/// Stops the standalone background relay loop cleanly (called before ClientEngine takes over
/// or on explicit logout). Waits briefly so any in-flight profile save completes.
pub fn stop_standalone_relay_sync() {
    BG_RELAY_WANT_STOP.store(true, Ordering::SeqCst);
    bg_stop_notify().notify_waiters();
    for _ in 0..40 {
        if !BG_RELAY_RUNNING.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

pub fn notify_network_available() {
    bg_wake_notify().notify_waiters();
    if let Some(engine) = GLOBAL_ENGINE.get() {
        let eng = engine.clone();
        bg_runtime().spawn(async move {
            eng.ensure_ws_connected().await;
        });
    }
}

pub fn ensure_relay_connected(data_dir: PathBuf) {
    if let Some(engine) = GLOBAL_ENGINE.get() {
        let eng = engine.clone();
        bg_runtime().spawn(async move {
            eng.ensure_ws_connected().await;
        });
    } else {
        start_standalone_relay(data_dir);
    }
}

/// Sends a call rejection from the Android notification's "Decline" button without opening the UI.
pub async fn reject_background_call(
    data_dir: &Path,
    call_id_str: &str,
    peer_user_id_str: &str,
    from_device_id_str: &str,
) -> Result<(), String> {
    let call_id = Uuid::parse_str(call_id_str).map_err(|e| e.to_string())?;
    let peer_user_id = Uuid::parse_str(peer_user_id_str).map_err(|e| e.to_string())?;
    let from_device_id = Uuid::parse_str(from_device_id_str).ok();

    clear_pending_incoming_call(Some(call_id));
    cancel_android_incoming_call(call_id_str);

    // Case 1: Tauri ClientEngine is alive in this process
    if let Some(engine) = GLOBAL_ENGINE.get() {
        engine
            .reject_call_from_bg(call_id, peer_user_id, from_device_id)
            .await;
        return Ok(());
    }

    // Case 2: Standalone background relay is running
    let Some((_store, profile)) = find_profile_store(data_dir) else {
        return Ok(());
    };
    let Some(peer) = profile
        .cached_peers
        .iter()
        .find(|p| p.user_id == peer_user_id)
    else {
        return Ok(());
    };

    let now = Utc::now().timestamp_millis();
    let msg_id = Uuid::now_v7();
    let payload = ChatPayload {
        msg_id,
        conversation_peer_id: peer_user_id,
        sender_user_id: profile.user_id,
        sender_device_id: profile.device_id,
        sender_callsign: profile.callsign.clone(),
        sender_device_label: profile.device_label.clone(),
        body: String::new(),
        sent_at_ms: now,
        image_data_url: None,
        expires_at_ms: None,
        control: Some(ChatControl::CallSignal {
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
            target_device_id: from_device_id,
        }),
    };

    let plain = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let mut envelopes = Vec::new();
    for dev in &peer.devices {
        if from_device_id.map_or(true, |tid| tid == dev.device_id) {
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
    for my_dev in &profile.cached_own_devices {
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

    if envelopes.is_empty() {
        return Ok(());
    }

    let ws_msg = ClientWsMessage::SendChat {
        msg_id,
        recipient_user_id: peer_user_id,
        envelopes,
    };

    let tx_opt = {
        bg_ws_tx_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    };
    if let Some(tx) = tx_opt {
        let _ = tx.send(ws_msg);
    }
    Ok(())
}

/// Publishes a real GPS fix from a background service (even when the Tauri UI/MainActivity is closed).
pub async fn publish_background_location(
    data_dir: &Path,
    lat: f64,
    lon: f64,
    accuracy_m: f32,
    heading_deg: Option<f32>,
    speed_mps: Option<f32>,
) -> Result<String, String> {
    if !lat.is_finite() || !lon.is_finite() {
        return Err("non_finite_coords".to_string());
    }
    let accuracy_m = if accuracy_m.is_finite() && accuracy_m >= 0.0 {
        accuracy_m
    } else {
        25.0
    };
    let heading_deg = heading_deg.filter(|v| v.is_finite());
    let speed_mps = speed_mps.filter(|v| v.is_finite() && *v >= 0.0);

    // Case 1: Tauri ClientEngine is alive in this process -> publish via its live WebSocket!
    // Never fall through to a competing one-shot WS when ClientEngine owns this device_id,
    // because closing a second WS can race with server connection tracking and mark the device offline.
    if let Some(engine) = GLOBAL_ENGINE.get() {
        return match engine
            .publish_location_checked(lat, lon, accuracy_m, heading_deg, speed_mps, false)
            .await
        {
            Ok((_, true)) => Ok("ok:engine".to_string()),
            Ok((_, false)) => {
                engine.ensure_ws_connected().await;
                Ok("ok:engine_reconnecting".to_string())
            }
            Err(e) => Err(e),
        };
    }

    let Some((store, mut profile)) = find_profile_store(data_dir) else {
        return Ok("skip:no_profile".to_string());
    };

    if profile.precision == LocationPrecision::Ghost {
        return Ok("skip:ghost".to_string());
    }

    let now = Utc::now().timestamp_millis();
    profile.last_location = Some(MyLocation {
        lat,
        lon,
        accuracy_m,
        heading_deg,
        speed_mps,
        ts_ms: now,
        simulated: false,
    });
    let _ = record_location_dwell(&mut profile, lat, lon, now, false);
    let _ = store.save(&profile);

    // Case 2: Persistent standalone background relay WebSocket is already open -> send instantly!
    let bg_tx_opt = {
        bg_ws_tx_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    };
    if let Some(tx) = bg_tx_opt {
        let envelopes = build_location_envelopes(
            &profile,
            lat,
            lon,
            accuracy_m,
            heading_deg,
            speed_mps,
            now,
        );
        if envelopes.is_empty() {
            return Ok("ok:bg_relay:0".to_string());
        }
        let count = envelopes.len();
        if tx
            .send(ClientWsMessage::SendLocation { envelopes })
            .is_ok()
        {
            return Ok(format!("ok:bg_relay:{}", count));
        }
    }

    // If the persistent standalone relay loop is running & reconnecting, wake it instead of
    // opening a competing one-shot socket (saved last_location will be flushed on Ready).
    if BG_RELAY_RUNNING.load(Ordering::SeqCst) {
        bg_wake_notify().notify_waiters();
        return Ok("ok:bg_relay_reconnecting".to_string());
    }

    // Case 3: Neither engine nor persistent BG relay is connected -> one-shot WebSocket publish
    let ws_base = http_to_ws_url(&profile.server_url);
    let first_url = format!(
        "{}/v1/ws?token={}",
        ws_base,
        urlencoding::encode(&profile.auth_token)
    );

    let ws_stream = match tokio::time::timeout(Duration::from_secs(10), connect_async(&first_url))
        .await
    {
        Ok(Ok((stream, _))) => stream,
        _ => {
            let fresh_token = refresh_token_standalone(&mut profile).await?;
            let _ = store.save(&profile);
            let retry_url = format!("{}/v1/ws?token={}", ws_base, urlencoding::encode(&fresh_token));
            tokio::time::timeout(Duration::from_secs(10), connect_async(&retry_url))
                .await
                .map_err(|_| "ws connect timeout".to_string())?
                .map_err(|e| format!("ws connect error: {}", e))?
                .0
        }
    };

    let (mut write, mut read) = ws_stream.split();
    let mut group_names: HashMap<Uuid, String> = HashMap::new();

    // Drain initial frames (Ready, queued Chat/Group/Call envelopes, cached LocationEnvelopes)
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    let mut got_ready = false;
    let mut profile_dirty = false;
    while tokio::time::Instant::now() < deadline {
        let wait_ms = if got_ready { 200 } else { 3500 };
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let step = remaining.min(Duration::from_millis(wait_ms));
        match tokio::time::timeout(step, read.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let Ok(msg) = serde_json::from_str::<ServerWsMessage>(&text) {
                    let (d, r, _) =
                        process_standalone_server_msg(&mut profile, &mut group_names, msg);
                    if d {
                        profile_dirty = true;
                    }
                    if r {
                        got_ready = true;
                    }
                }
            }
            _ => break,
        }
    }
    if profile_dirty {
        let _ = store.save(&profile);
    }

    let envelopes = build_location_envelopes(
        &profile,
        lat,
        lon,
        accuracy_m,
        heading_deg,
        speed_mps,
        now,
    );

    if !envelopes.is_empty() {
        let count = envelopes.len();
        let frame = serde_json::to_string(&ClientWsMessage::SendLocation { envelopes })
            .map_err(|e| e.to_string())?;
        tokio::time::timeout(Duration::from_secs(6), write.send(Message::Text(frame)))
            .await
            .map_err(|_| "ws send timeout".to_string())?
            .map_err(|e| format!("ws send error: {}", e))?;
        let _ = tokio::time::timeout(Duration::from_secs(3), write.flush()).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), write.send(Message::Close(None))).await;
        return Ok(format!("ok:standalone:{}", count));
    }

    let _ = tokio::time::timeout(Duration::from_secs(2), write.send(Message::Close(None))).await;
    Ok("ok:no_peers".to_string())
}

// --- Android JNI Notification & Background Relay Bridge ---

#[cfg(target_os = "android")]
mod android_jni {
    use super::*;
    use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
    use jni::sys::{jboolean, jdouble, jfloat, jstring};
    use jni::{JNIEnv, JavaVM};

    struct AndroidBridgeRefs {
        vm: JavaVM,
        bridge_class: GlobalRef,
        app_context: GlobalRef,
    }

    static ANDROID_REFS: OnceLock<AndroidBridgeRefs> = OnceLock::new();

    fn cache_android_refs(env: &JNIEnv, class: &JClass, context: &JObject) {
        if ANDROID_REFS.get().is_some() {
            return;
        }
        if let (Ok(vm), Ok(cls_ref), Ok(ctx_ref)) = (
            env.get_java_vm(),
            env.new_global_ref(class),
            env.new_global_ref(context),
        ) {
            let _ = ANDROID_REFS.set(AndroidBridgeRefs {
                vm,
                bridge_class: cls_ref,
                app_context: ctx_ref,
            });
        }
    }

    pub fn notify_chat(title: &str, body: &str, channel_id: &str, is_group: bool) -> bool {
        let Some(refs) = ANDROID_REFS.get() else {
            return false;
        };
        let Ok(mut env) = refs.vm.attach_current_thread() else {
            return false;
        };
        let Ok(j_title) = env.new_string(title) else {
            return false;
        };
        let Ok(j_body) = env.new_string(body) else {
            return false;
        };
        let Ok(j_channel) = env.new_string(channel_id) else {
            return false;
        };
        let cls: &JClass = refs.bridge_class.as_obj().into();
        let res = env.call_static_method(
            cls,
            "onNativeChatNotification",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V",
            &[
                JValue::Object(refs.app_context.as_obj()),
                JValue::Object(&j_title),
                JValue::Object(&j_body),
                JValue::Object(&j_channel),
                JValue::Bool(if is_group { 1 } else { 0 }),
            ],
        );
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
            return false;
        }
        res.is_ok()
    }

    pub fn notify_incoming_call(ev: &IncomingCallSignalEvent, show_notification: bool) -> bool {
        let Some(refs) = ANDROID_REFS.get() else {
            return false;
        };
        let Ok(mut env) = refs.vm.attach_current_thread() else {
            return false;
        };
        let Ok(j_call_id) = env.new_string(ev.call_id.to_string()) else {
            return false;
        };
        let Ok(j_user_id) = env.new_string(ev.from_user_id.to_string()) else {
            return false;
        };
        let Ok(j_dev_id) = env.new_string(ev.from_device_id.to_string()) else {
            return false;
        };
        let Ok(j_callsign) = env.new_string(&ev.from_callsign) else {
            return false;
        };
        let Ok(j_dev_label) = env.new_string(&ev.from_device_label) else {
            return false;
        };
        let is_video = matches!(ev.call_kind, Some(CallKind::Video));
        let cls: &JClass = refs.bridge_class.as_obj().into();
        let res = env.call_static_method(
            cls,
            "onNativeIncomingCall",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZ)V",
            &[
                JValue::Object(refs.app_context.as_obj()),
                JValue::Object(&j_call_id),
                JValue::Object(&j_user_id),
                JValue::Object(&j_dev_id),
                JValue::Object(&j_callsign),
                JValue::Object(&j_dev_label),
                JValue::Bool(if is_video { 1 } else { 0 }),
                JValue::Bool(if show_notification { 1 } else { 0 }),
            ],
        );
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
            return false;
        }
        res.is_ok()
    }

    pub fn cancel_incoming_call(call_id: &str) {
        let Some(refs) = ANDROID_REFS.get() else {
            return;
        };
        let Ok(mut env) = refs.vm.attach_current_thread() else {
            return;
        };
        let Ok(j_call_id) = env.new_string(call_id) else {
            return;
        };
        let cls: &JClass = refs.bridge_class.as_obj().into();
        let _ = env.call_static_method(
            cls,
            "onNativeCancelIncomingCall",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[
                JValue::Object(refs.app_context.as_obj()),
                JValue::Object(&j_call_id),
            ],
        );
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativeInitContext<
        'local,
    >(
        env: JNIEnv<'local>,
        class: JClass<'local>,
        context: JObject<'local>,
    ) {
        cache_android_refs(&env, &class, &context);
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativeSetUiActive<
        'local,
    >(
        _env: JNIEnv<'local>,
        _class: JClass<'local>,
        active: jboolean,
    ) {
        set_android_ui_active(active != 0);
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativeStartRelay<
        'local,
    >(
        mut env: JNIEnv<'local>,
        class: JClass<'local>,
        context: JObject<'local>,
        data_dir: JString<'local>,
    ) {
        cache_android_refs(&env, &class, &context);
        if let Ok(dir) = env.get_string(&data_dir) {
            let dir_str: String = dir.into();
            start_standalone_relay(PathBuf::from(dir_str));
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativeStopRelay<
        'local,
    >(
        _env: JNIEnv<'local>,
        _class: JClass<'local>,
    ) {
        stop_standalone_relay_sync();
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativeNotifyNetworkAvailable<
        'local,
    >(
        _env: JNIEnv<'local>,
        _class: JClass<'local>,
    ) {
        notify_network_available();
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativeEnsureConnected<
        'local,
    >(
        mut env: JNIEnv<'local>,
        class: JClass<'local>,
        context: JObject<'local>,
        data_dir: JString<'local>,
    ) {
        cache_android_refs(&env, &class, &context);
        if let Ok(dir) = env.get_string(&data_dir) {
            let dir_str: String = dir.into();
            ensure_relay_connected(PathBuf::from(dir_str));
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativeRejectCall<
        'local,
    >(
        mut env: JNIEnv<'local>,
        class: JClass<'local>,
        context: JObject<'local>,
        data_dir: JString<'local>,
        call_id: JString<'local>,
        peer_user_id: JString<'local>,
        from_device_id: JString<'local>,
    ) {
        cache_android_refs(&env, &class, &context);
        let dir_str: String = match env.get_string(&data_dir) {
            Ok(s) => s.into(),
            Err(_) => return,
        };
        let cid_str: String = match env.get_string(&call_id) {
            Ok(s) => s.into(),
            Err(_) => return,
        };
        let pid_str: String = match env.get_string(&peer_user_id) {
            Ok(s) => s.into(),
            Err(_) => return,
        };
        let did_str: String = match env.get_string(&from_device_id) {
            Ok(s) => s.into(),
            Err(_) => String::new(),
        };
        bg_runtime().spawn(async move {
            let _ = reject_background_call(Path::new(&dir_str), &cid_str, &pid_str, &did_str).await;
        });
    }

    #[no_mangle]
    pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativePublishLocation<
        'local,
    >(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        data_dir: JString<'local>,
        lat: jdouble,
        lon: jdouble,
        accuracy_m: jfloat,
        has_heading: jboolean,
        heading_deg: jfloat,
        has_speed: jboolean,
        speed_mps: jfloat,
    ) -> jstring {
        let dir_str: String = match env.get_string(&data_dir) {
            Ok(s) => s.into(),
            Err(e) => {
                return env
                    .new_string(format!("err:invalid_dir:{}", e))
                    .map(|s| s.into_raw())
                    .unwrap_or(std::ptr::null_mut());
            }
        };
        let heading = if has_heading != 0 {
            Some(heading_deg as f32)
        } else {
            None
        };
        let speed = if has_speed != 0 {
            Some(speed_mps as f32)
        } else {
            None
        };

        let result = bg_runtime().block_on(publish_background_location(
            Path::new(&dir_str),
            lat as f64,
            lon as f64,
            accuracy_m as f32,
            heading,
            speed,
        ));

        let msg = match result {
            Ok(ok) => ok,
            Err(e) => format!("err:{}", e),
        };

        env.new_string(msg)
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }
}

pub fn notify_android_chat(title: &str, body: &str, channel_id: &str, is_group: bool) -> bool {
    #[cfg(target_os = "android")]
    {
        android_jni::notify_chat(title, body, channel_id, is_group)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (title, body, channel_id, is_group);
        false
    }
}

pub fn notify_android_incoming_call(ev: &IncomingCallSignalEvent, show_notification: bool) -> bool {
    #[cfg(target_os = "android")]
    {
        android_jni::notify_incoming_call(ev, show_notification)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (ev, show_notification);
        false
    }
}

pub fn cancel_android_incoming_call(call_id: &str) {
    #[cfg(target_os = "android")]
    {
        android_jni::cancel_incoming_call(call_id);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = call_id;
    }
}
