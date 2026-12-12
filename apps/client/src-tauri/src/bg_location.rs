#![allow(dead_code)]

use crate::engine::ClientEngine;
use crate::storage::{
    record_location_dwell, LiveDeviceTelemetry, MyLocation, ProfileStore, StoredProfile,
};
use chrono::Utc;
use dump_crypto::{CONTEXT_CHAT, CONTEXT_LOCATION};
use dump_geo::fuzz_coordinates;
use dump_protocol::{
    AuthSessionResponse, ChallengeRequest, ChallengeResponse, ChatControl, ChatPayload,
    ClientWsMessage, GroupChatPayload, LocationPayload, LocationPrecision, ServerWsMessage,
    VerifyChallengeRequest,
};
use futures_util::{SinkExt, StreamExt};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};

static GLOBAL_ENGINE: OnceLock<Arc<ClientEngine>> = OnceLock::new();
static BG_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn register_global_engine(engine: Arc<ClientEngine>) {
    let _ = GLOBAL_ENGINE.set(engine);
}

fn bg_runtime() -> &'static tokio::runtime::Runtime {
    BG_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to create background location tokio runtime")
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
        return Err(format!("challenge status {}", chal_resp.status()));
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
        return Err(format!("verify status {}", verify_resp.status()));
    }
    let auth: AuthSessionResponse = verify_resp.json().await.map_err(|e| e.to_string())?;
    profile.auth_token = auth.auth_token.clone();
    profile.cached_peers = auth.peers;
    profile.cached_own_devices = auth.own_devices;
    Ok(auth.auth_token)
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
    // If the engine's WebSocket is currently disconnected (e.g. app backgrounded), fall through
    // to standalone one-shot WebSocket publish so the fix still reaches the server.
    let mut updated_via_engine = false;
    if let Some(engine) = GLOBAL_ENGINE.get() {
        if let Ok((_, sent_over_ws)) = engine
            .publish_location_checked(lat, lon, accuracy_m, heading_deg, speed_mps, false)
            .await
        {
            updated_via_engine = true;
            if sent_over_ws {
                return Ok("ok:engine".to_string());
            }
        }
    }

    // Case 2: App UI / process was closed (or foreground WS is currently down) -> standalone E2EE publish!
    let mut candidate_dirs = vec![data_dir.to_path_buf()];
    if let Some(parent) = data_dir.parent() {
        candidate_dirs.push(parent.to_path_buf());
    }
    candidate_dirs.push(data_dir.join("files"));

    let mut found: Option<(ProfileStore, StoredProfile)> = None;
    for dir in candidate_dirs {
        let s = ProfileStore::new(&dir);
        if let Some(p) = s.load() {
            found = Some((s, p));
            break;
        }
    }
    let Some((store, mut profile)) = found else {
        return Ok("skip:no_profile".to_string());
    };

    if profile.precision == LocationPrecision::Ghost {
        return Ok("skip:ghost".to_string());
    }

    let now = Utc::now().timestamp_millis();
    if !updated_via_engine {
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
    }

    // Connect one-shot TLS WebSocket to relay server (re-authenticating via Ed25519 if token expired)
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
            if !updated_via_engine {
                let _ = store.save(&profile);
            }
            let retry_url = format!("{}/v1/ws?token={}", ws_base, urlencoding::encode(&fresh_token));
            tokio::time::timeout(Duration::from_secs(10), connect_async(&retry_url))
                .await
                .map_err(|_| "ws connect timeout".to_string())?
                .map_err(|e| format!("ws connect error: {}", e))?
                .0
        }
    };

    let (mut write, mut read) = ws_stream.split();

    // Drain initial frames (server sends OwnDevicesUpdated before Ready, followed by cached LocationEnvelopes)
    // so we encrypt with the freshest peer device public keys and cache any peer locations while closed.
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
                    match msg {
                        ServerWsMessage::Ready {
                            peers, own_devices, ..
                        } => {
                            profile.cached_peers = peers;
                            profile.cached_own_devices = own_devices;
                            profile_dirty = true;
                            got_ready = true;
                        }
                        ServerWsMessage::ChatEnvelope {
                            envelope,
                            server_ts_ms,
                            ..
                        } => {
                            if let Ok(bytes) = profile.keys.decrypt(&envelope, CONTEXT_CHAT) {
                                if let Ok(mut payload) = serde_json::from_slice::<ChatPayload>(&bytes)
                                {
                                    if server_ts_ms > 0 {
                                        payload.sent_at_ms = server_ts_ms;
                                    }
                                    match payload.control.clone() {
                                        Some(ChatControl::SyncAvatar {
                                            avatar_data_url,
                                            updated_at_ms,
                                        }) => {
                                            if payload.sender_user_id == profile.user_id {
                                                let valid_avatar =
                                                    sanitize_avatar_url(avatar_data_url);
                                                let effective_ts = if updated_at_ms > 0 {
                                                    updated_at_ms
                                                } else if valid_avatar.is_some() {
                                                    1
                                                } else {
                                                    0
                                                };
                                                let should_apply = effective_ts
                                                    > profile.my_avatar_updated_at_ms
                                                    || (effective_ts
                                                        == profile.my_avatar_updated_at_ms
                                                        && profile.my_avatar.is_none()
                                                        && valid_avatar.is_some());
                                                if should_apply {
                                                    profile.my_avatar = valid_avatar.clone();
                                                    profile.my_avatar_updated_at_ms = effective_ts;
                                                    let my_uid = profile.user_id;
                                                    for existing in profile.peer_locations.values_mut()
                                                    {
                                                        if existing.user_id == my_uid {
                                                            existing.avatar_data_url =
                                                                valid_avatar.clone();
                                                        }
                                                    }
                                                    profile_dirty = true;
                                                }
                                            }
                                        }
                                        None => {
                                            let now_ms = Utc::now().timestamp_millis();
                                            let still_valid = payload
                                                .expires_at_ms
                                                .map_or(true, |exp| exp > now_ms);
                                            if still_valid {
                                                let thread_peer_id = if payload.sender_user_id
                                                    == profile.user_id
                                                {
                                                    payload.conversation_peer_id
                                                } else {
                                                    payload.sender_user_id
                                                };
                                                let list = profile
                                                    .messages
                                                    .entry(thread_peer_id)
                                                    .or_default();
                                                if !list.iter().any(|m| m.msg_id == payload.msg_id)
                                                {
                                                    list.push(payload);
                                                    profile_dirty = true;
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
                                if let Ok(mut payload) =
                                    serde_json::from_slice::<GroupChatPayload>(&bytes)
                                {
                                    if server_ts_ms > 0 {
                                        payload.sent_at_ms = server_ts_ms;
                                    }
                                    if payload.control.is_none() {
                                        let now_ms = Utc::now().timestamp_millis();
                                        let still_valid = payload
                                            .expires_at_ms
                                            .map_or(true, |exp| exp > now_ms);
                                        if still_valid {
                                            let list = profile
                                                .group_messages
                                                .entry(group_id)
                                                .or_default();
                                            if !list.iter().any(|m| m.msg_id == payload.msg_id) {
                                                list.push(payload);
                                                profile_dirty = true;
                                            }
                                        }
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
                                                    existing.avatar_data_url =
                                                        incoming_avatar.clone();
                                                }
                                            }
                                            profile_dirty = true;
                                        }
                                    }
                                    let effective_avatar = if loc.sender_user_id == profile.user_id
                                    {
                                        profile.my_avatar.clone()
                                    } else {
                                        incoming_avatar
                                    };
                                    let should_update = profile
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
                                        profile_dirty = true;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => break,
        }
    }
    if profile_dirty && !updated_via_engine {
        let _ = store.save(&profile);
    }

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
            ts_ms: now,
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
        ts_ms: now,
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

    if !envelopes.is_empty() {
        let count = envelopes.len();
        let frame = serde_json::to_string(&ClientWsMessage::SendLocation { envelopes })
            .map_err(|e| e.to_string())?;
        tokio::time::timeout(Duration::from_secs(6), write.send(Message::Text(frame)))
            .await
            .map_err(|_| "ws send timeout".to_string())?
            .map_err(|e| format!("ws send error: {}", e))?;
        let _ = tokio::time::timeout(Duration::from_secs(3), write.flush()).await;
        // Brief pause so the server finishes processing the frame before TCP close
        tokio::time::sleep(Duration::from_millis(250)).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), write.send(Message::Close(None))).await;
        return Ok(format!("ok:standalone:{}", count));
    }

    let _ = tokio::time::timeout(Duration::from_secs(2), write.send(Message::Close(None))).await;
    Ok("ok:no_peers".to_string())
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_app_dump_terminal_location_BackgroundLocationBridge_nativePublishLocation<
    'local,
>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    data_dir: jni::objects::JString<'local>,
    lat: jni::sys::jdouble,
    lon: jni::sys::jdouble,
    accuracy_m: jni::sys::jfloat,
    has_heading: jni::sys::jboolean,
    heading_deg: jni::sys::jfloat,
    has_speed: jni::sys::jboolean,
    speed_mps: jni::sys::jfloat,
) -> jni::sys::jstring {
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
