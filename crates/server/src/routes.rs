use crate::db::{AuthContext, DbError};
use crate::state::{AppState, PendingChallenge};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use dump_crypto::{
    generate_redeem_code, random_token_b64, validate_pubkey_b64, verify_ed25519_signature,
};
use dump_protocol::{
    AddGroupMemberRequest, ApiError, AuthSessionResponse, ChallengeRequest, ChallengeResponse,
    ClientErrorReport, ClientErrorReportResponse, CodeType, CreateCodeRequest, CreateCodeResponse,
    CreateGroupRequest, CreateGroupResponse, LeaveGroupRequest, ListErrorLogsResponse,
    RedeemGroupRequest, RedeemGroupResponse, RedeemLinkRequest, RedeemOnboardingRequest,
    RedeemPairRequest, RedeemPairResponse, RevokeDeviceRequest, RevokePeerRequest, ServerWsMessage,
    UpdateShareModeRequest, UpdateThemeRequest, VerifyChallengeRequest,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

pub type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

fn err_resp(status: StatusCode, code: &str, message: impl Into<String>) -> (StatusCode, Json<ApiError>) {
    (
        status,
        Json(ApiError {
            code: code.to_string(),
            message: message.into(),
        }),
    )
}

fn map_db_err(e: DbError) -> (StatusCode, Json<ApiError>) {
    match e {
        DbError::InvalidCode => err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_INVALID_OR_EXPIRED_CODE",
            "Invalid or expired redeem code",
        ),
        DbError::SelfPairNotAllowed => err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_SELF_PAIR",
            "Cannot redeem your own pair code",
        ),
        DbError::PeerNotFound => err_resp(StatusCode::NOT_FOUND, "ERR_PEER_NOT_FOUND", "Peer not found"),
        DbError::DeviceNotFound => err_resp(StatusCode::NOT_FOUND, "ERR_DEVICE_NOT_FOUND", "Device not found"),
        DbError::GroupNotFound => err_resp(StatusCode::NOT_FOUND, "ERR_GROUP_NOT_FOUND", "Group not found"),
        DbError::Forbidden => err_resp(StatusCode::FORBIDDEN, "ERR_FORBIDDEN", "Forbidden"),
        DbError::PrimaryDeviceRequired => err_resp(
            StatusCode::FORBIDDEN,
            "ERR_PRIMARY_DEVICE_REQUIRED",
            "Only the first logged device can delete devices",
        ),
        DbError::CannotRevokePrimaryDevice => err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_CANNOT_DELETE_PRIMARY",
            "Cannot delete the first logged device",
        ),
        DbError::Unauthorized => err_resp(StatusCode::UNAUTHORIZED, "ERR_UNAUTHORIZED", "Unauthorized"),
        DbError::NameTaken => err_resp(
            StatusCode::CONFLICT,
            "ERR_NAME_TAKEN",
            "That name is already taken. Please choose another name.",
        ),
        DbError::Sqlite(inner) => err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            "ERR_INTERNAL",
            format!("Database error: {}", inner),
        ),
    }
}

fn sanitize_name(raw: &str, max_len: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn sanitize_callsign(raw: &str, max_len: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | ' '))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn extract_auth(headers: &HeaderMap, state: &AppState) -> Result<AuthContext, (StatusCode, Json<ApiError>)> {
    let header_val = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| err_resp(StatusCode::UNAUTHORIZED, "ERR_UNAUTHORIZED", "Missing Authorization header"))?;

    let token = header_val
        .strip_prefix("Bearer ")
        .ok_or_else(|| err_resp(StatusCode::UNAUTHORIZED, "ERR_UNAUTHORIZED", "Invalid Bearer token"))?;

    state.db.authenticate_token(token).map_err(map_db_err)
}

pub async fn health() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "dump-relay",
        "version": env!("CARGO_PKG_VERSION")
    }))
}

pub async fn redeem_onboarding(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RedeemOnboardingRequest>,
) -> ApiResult<AuthSessionResponse> {
    if !state.check_rate_limit("redeem_onboarding", 30, 60_000) {
        return Err(err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            "ERR_RATE_LIMITED",
            "Too many redeem attempts; wait a moment",
        ));
    }

    let callsign = sanitize_callsign(&req.callsign, 24).ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_INVALID_CALLSIGN",
            "Username cannot contain capital letters (use lowercase a-z, 0-9, ._-)",
        )
    })?;
    let device_label = sanitize_name(&req.device_label, 24).ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_INVALID_LABEL",
            "Device label must be 1-24 ASCII alphanumeric/._- characters",
        )
    })?;

    validate_pubkey_b64(&req.ed25519_pubkey)
        .map_err(|_| err_resp(StatusCode::BAD_REQUEST, "ERR_INVALID_KEY", "Invalid Ed25519 public key"))?;
    validate_pubkey_b64(&req.x25519_pubkey)
        .map_err(|_| err_resp(StatusCode::BAD_REQUEST, "ERR_INVALID_KEY", "Invalid X25519 public key"))?;

    let (auth, token, inviter_opt) = state
        .db
        .redeem_onboarding(
            &req.code,
            &callsign,
            &device_label,
            req.platform,
            &req.ed25519_pubkey,
            &req.x25519_pubkey,
        )
        .map_err(map_db_err)?;

    let online = state.online_device_set();

    // If redeemed via INV code, push live PeerUpdated to the inviter's online devices and refresh inviter's peers (updated invite count).
    if let Some(inviter_id) = inviter_opt {
        if let Ok(Some(new_peer_for_inviter)) =
            state.db.get_single_peer_summary(inviter_id, auth.user_id, &online)
        {
            state.broadcast_to_user_devices(inviter_id, || ServerWsMessage::PeerUpdated {
                peer: new_peer_for_inviter.clone(),
            });
        }
        state.notify_user_and_peers_updated(inviter_id);
    }

    let peers = state
        .db
        .get_peers_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let own_devices = state
        .db
        .get_user_devices(auth.user_id, &online)
        .map_err(map_db_err)?;
    let groups = state
        .db
        .get_groups_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let (invited_by_callsign, invited_count, joined_at_ms) = state
        .db
        .get_user_invite_meta(auth.user_id)
        .map_err(map_db_err)?;
    let theme = state.db.get_user_theme(auth.user_id).ok();

    Ok(Json(AuthSessionResponse {
        user_id: auth.user_id,
        device_id: auth.device_id,
        callsign: auth.callsign,
        device_label: auth.device_label,
        auth_token: token,
        peers,
        own_devices,
        groups,
        invited_by_callsign,
        invited_count,
        joined_at_ms,
        theme,
    }))
}

pub async fn redeem_link(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RedeemLinkRequest>,
) -> ApiResult<AuthSessionResponse> {
    if !state.check_rate_limit("redeem_link", 30, 60_000) {
        return Err(err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            "ERR_RATE_LIMITED",
            "Too many link attempts; wait a moment",
        ));
    }

    let device_label = sanitize_name(&req.device_label, 24).ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_INVALID_LABEL",
            "Device label must be 1-24 ASCII alphanumeric/._- characters",
        )
    })?;
    validate_pubkey_b64(&req.ed25519_pubkey)
        .map_err(|_| err_resp(StatusCode::BAD_REQUEST, "ERR_INVALID_KEY", "Invalid Ed25519 public key"))?;
    validate_pubkey_b64(&req.x25519_pubkey)
        .map_err(|_| err_resp(StatusCode::BAD_REQUEST, "ERR_INVALID_KEY", "Invalid X25519 public key"))?;

    let (auth, token) = state
        .db
        .redeem_device_link(
            &req.code,
            &device_label,
            req.platform,
            &req.ed25519_pubkey,
            &req.x25519_pubkey,
        )
        .map_err(map_db_err)?;

    // Broadcast updated device roster to own devices & all mutually linked peers
    state.notify_user_and_peers_updated(auth.user_id);

    let online = state.online_device_set();
    let peers = state
        .db
        .get_peers_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let own_devices = state
        .db
        .get_user_devices(auth.user_id, &online)
        .map_err(map_db_err)?;
    let groups = state
        .db
        .get_groups_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let (invited_by_callsign, invited_count, joined_at_ms) = state
        .db
        .get_user_invite_meta(auth.user_id)
        .map_err(map_db_err)?;
    let theme = state.db.get_user_theme(auth.user_id).ok();

    Ok(Json(AuthSessionResponse {
        user_id: auth.user_id,
        device_id: auth.device_id,
        callsign: auth.callsign,
        device_label: auth.device_label,
        auth_token: token,
        peers,
        own_devices,
        groups,
        invited_by_callsign,
        invited_count,
        joined_at_ms,
        theme,
    }))
}

pub async fn auth_challenge(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ChallengeRequest>,
) -> ApiResult<ChallengeResponse> {
    if !state.check_rate_limit(&format!("chal:{}", req.device_id), 20, 60_000) {
        return Err(err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            "ERR_RATE_LIMITED",
            "Too many auth challenges",
        ));
    }

    // Ensure device exists
    state.db.get_device_auth_info(req.device_id).map_err(map_db_err)?;

    let challenge_id = Uuid::now_v7();
    let nonce = random_token_b64(32);
    let expires_at_ms = Utc::now().timestamp_millis() + 60_000;

    state.challenges.insert(
        challenge_id,
        PendingChallenge {
            device_id: req.device_id,
            nonce: nonce.clone(),
            expires_at_ms,
        },
    );

    Ok(Json(ChallengeResponse {
        challenge_id,
        nonce,
        expires_at_ms,
    }))
}

pub async fn auth_verify(
    State(state): State<Arc<AppState>>,
    Json(req): Json<VerifyChallengeRequest>,
) -> ApiResult<AuthSessionResponse> {
    let (_, chal) = state
        .challenges
        .remove(&req.challenge_id)
        .ok_or_else(|| err_resp(StatusCode::UNAUTHORIZED, "ERR_INVALID_CHALLENGE", "Challenge expired or invalid"))?;

    let now = Utc::now().timestamp_millis();
    if chal.device_id != req.device_id || chal.expires_at_ms <= now {
        return Err(err_resp(
            StatusCode::UNAUTHORIZED,
            "ERR_INVALID_CHALLENGE",
            "Challenge expired or mismatched",
        ));
    }

    let (auth, ed25519_pubkey) = state.db.get_device_auth_info(req.device_id).map_err(map_db_err)?;
    verify_ed25519_signature(&ed25519_pubkey, chal.nonce.as_bytes(), &req.signature)
        .map_err(|_| err_resp(StatusCode::UNAUTHORIZED, "ERR_INVALID_SIGNATURE", "Signature verification failed"))?;

    let token = state
        .db
        .create_session(auth.user_id, auth.device_id)
        .map_err(map_db_err)?;
    let online = state.online_device_set();
    let peers = state
        .db
        .get_peers_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let own_devices = state
        .db
        .get_user_devices(auth.user_id, &online)
        .map_err(map_db_err)?;
    let groups = state
        .db
        .get_groups_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let (invited_by_callsign, invited_count, joined_at_ms) = state
        .db
        .get_user_invite_meta(auth.user_id)
        .map_err(map_db_err)?;
    let theme = state.db.get_user_theme(auth.user_id).ok();

    Ok(Json(AuthSessionResponse {
        user_id: auth.user_id,
        device_id: auth.device_id,
        callsign: auth.callsign,
        device_label: auth.device_label,
        auth_token: token,
        peers,
        own_devices,
        groups,
        invited_by_callsign,
        invited_count,
        joined_at_ms,
        theme,
    }))
}

pub async fn create_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateCodeRequest>,
) -> ApiResult<CreateCodeResponse> {
    let auth = extract_auth(&headers, &state)?;
    if req.code_type == CodeType::Root {
        return Err(err_resp(
            StatusCode::FORBIDDEN,
            "ERR_FORBIDDEN",
            "ROOT codes can only be minted via server CLI",
        ));
    }

    let ttl = req
        .ttl_secs
        .unwrap_or_else(|| req.code_type.default_ttl_secs())
        .clamp(60, 7 * 24 * 3600);
    let code = generate_redeem_code(req.code_type);

    let expires_at_ms = if req.code_type == CodeType::Grp {
        let group_id = req.group_id.ok_or_else(|| {
            err_resp(
                StatusCode::BAD_REQUEST,
                "ERR_MISSING_GROUP",
                "group_id is required for GRP codes",
            )
        })?;
        if !state
            .db
            .is_group_member(group_id, auth.user_id)
            .map_err(map_db_err)?
        {
            return Err(err_resp(
                StatusCode::FORBIDDEN,
                "ERR_FORBIDDEN",
                "You are not a member of this group",
            ));
        }
        state
            .db
            .insert_group_redeem_code(&code, auth.user_id, group_id, ttl)
            .map_err(map_db_err)?
    } else {
        state
            .db
            .insert_redeem_code(&code, req.code_type, Some(auth.user_id), ttl)
            .map_err(map_db_err)?
    };

    Ok(Json(CreateCodeResponse {
        code,
        code_type: req.code_type,
        expires_at_ms,
    }))
}

pub async fn redeem_pair(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RedeemPairRequest>,
) -> ApiResult<RedeemPairResponse> {
    let auth = extract_auth(&headers, &state)?;
    if !state.check_rate_limit(&format!("pair:{}", auth.user_id), 20, 60_000) {
        return Err(err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            "ERR_RATE_LIMITED",
            "Too many pair attempts; wait a moment",
        ));
    }

    let peer_user_id = state
        .db
        .redeem_pair_code(auth.user_id, &req.code)
        .map_err(map_db_err)?;

    let online = state.online_device_set();
    let peer_for_me = state
        .db
        .get_single_peer_summary(auth.user_id, peer_user_id, &online)
        .map_err(map_db_err)?
        .ok_or_else(|| err_resp(StatusCode::INTERNAL_SERVER_ERROR, "ERR_INTERNAL", "Failed to load peer"))?;

    // Notify both sides' online devices
    state.broadcast_to_user_devices(auth.user_id, || ServerWsMessage::PeerUpdated {
        peer: peer_for_me.clone(),
    });
    if let Ok(Some(me_for_peer)) =
        state.db.get_single_peer_summary(peer_user_id, auth.user_id, &online)
    {
        state.broadcast_to_user_devices(peer_user_id, || ServerWsMessage::PeerUpdated {
            peer: me_for_peer.clone(),
        });
    }

    Ok(Json(RedeemPairResponse { peer: peer_for_me }))
}

pub async fn update_share_mode(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateShareModeRequest>,
) -> ApiResult<Value> {
    let auth = extract_auth(&headers, &state)?;
    state
        .db
        .update_share_mode(auth.user_id, req.peer_user_id, req.mode)
        .map_err(map_db_err)?;

    Ok(Json(json!({ "ok": true, "mode": req.mode })))
}

pub async fn revoke_peer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RevokePeerRequest>,
) -> ApiResult<Value> {
    let auth = extract_auth(&headers, &state)?;
    state.clear_locations_between_users(auth.user_id, req.peer_user_id);
    state
        .db
        .revoke_peer(auth.user_id, req.peer_user_id)
        .map_err(map_db_err)?;

    state.broadcast_to_user_devices(auth.user_id, || ServerWsMessage::PeerRemoved {
        peer_user_id: req.peer_user_id,
    });
    state.broadcast_to_user_devices(req.peer_user_id, || ServerWsMessage::PeerRemoved {
        peer_user_id: auth.user_id,
    });

    Ok(Json(json!({ "ok": true })))
}

pub async fn revoke_device(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RevokeDeviceRequest>,
) -> ApiResult<Value> {
    let auth = extract_auth(&headers, &state)?;
    state
        .db
        .revoke_device(auth.user_id, auth.device_id, req.device_id)
        .map_err(map_db_err)?;

    // Notify and drop active connection, then clear ephemeral locations for the revoked device
    state.send_to_device(
        req.device_id,
        ServerWsMessage::Error {
            code: "ERR_DEVICE_REVOKED".into(),
            message: "This device was deleted by your first logged device.".into(),
        },
    );
    state.connections.remove(&req.device_id);
    let _ = state.remove_device_locations(req.device_id);

    // Broadcast LocationCleared to all remaining own devices and all paired peers' devices
    // (even if the server restarted since the revoked device last sent a GPS update).
    state.broadcast_to_user_devices(auth.user_id, || ServerWsMessage::LocationCleared {
        sender_user_id: auth.user_id,
        sender_device_id: req.device_id,
    });
    if let Ok(peer_ids) = state.db.get_peer_ids(auth.user_id) {
        for peer_id in peer_ids {
            state.broadcast_to_user_devices(peer_id, || ServerWsMessage::LocationCleared {
                sender_user_id: auth.user_id,
                sender_device_id: req.device_id,
            });
        }
    }

    state.notify_user_and_peers_updated(auth.user_id);
    Ok(Json(json!({ "ok": true })))
}

pub async fn get_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    let auth = extract_auth(&headers, &state)?;
    let online = state.online_device_set();
    let peers = state
        .db
        .get_peers_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let own_devices = state
        .db
        .get_user_devices(auth.user_id, &online)
        .map_err(map_db_err)?;
    let groups = state
        .db
        .get_groups_for_user(auth.user_id, &online)
        .map_err(map_db_err)?;
    let (invited_by_callsign, invited_count, joined_at_ms) = state
        .db
        .get_user_invite_meta(auth.user_id)
        .map_err(map_db_err)?;
    let theme = state.db.get_user_theme(auth.user_id).ok();

    Ok(Json(json!({
        "user_id": auth.user_id,
        "device_id": auth.device_id,
        "callsign": auth.callsign,
        "device_label": auth.device_label,
        "peers": peers,
        "own_devices": own_devices,
        "groups": groups,
        "invited_by_callsign": invited_by_callsign,
        "invited_count": invited_count,
        "joined_at_ms": joined_at_ms,
        "theme": theme,
    })))
}

pub async fn update_theme(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateThemeRequest>,
) -> ApiResult<Value> {
    let auth = extract_auth(&headers, &state)?;
    let theme = req.theme.trim().to_ascii_lowercase();
    if !matches!(theme.as_str(), "phosphor" | "amber" | "cyan" | "mono") {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_INVALID_THEME",
            "Theme must be one of: phosphor, amber, cyan, mono",
        ));
    }

    state
        .db
        .set_user_theme(auth.user_id, &theme)
        .map_err(map_db_err)?;

    state.broadcast_to_user_devices(auth.user_id, || ServerWsMessage::ThemeUpdated {
        theme: theme.clone(),
    });

    Ok(Json(json!({ "ok": true, "theme": theme })))
}

pub async fn create_group(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateGroupRequest>,
) -> ApiResult<CreateGroupResponse> {
    let auth = extract_auth(&headers, &state)?;
    let name = sanitize_name(&req.name, 32).ok_or_else(|| {
        err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_INVALID_GROUP_NAME",
            "Group name must be 1-32 ASCII alphanumeric/._- characters",
        )
    })?;

    let group_id = state
        .db
        .create_group(auth.user_id, &name, &req.member_user_ids)
        .map_err(map_db_err)?;

    let online = state.online_device_set();
    let group = state
        .db
        .get_group_summary(group_id, &online)
        .map_err(map_db_err)?
        .ok_or_else(|| err_resp(StatusCode::INTERNAL_SERVER_ERROR, "ERR_INTERNAL", "Failed to load group"))?;

    state.broadcast_group_updated(group_id);
    Ok(Json(CreateGroupResponse { group }))
}

pub async fn add_group_member(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<AddGroupMemberRequest>,
) -> ApiResult<CreateGroupResponse> {
    let auth = extract_auth(&headers, &state)?;
    state
        .db
        .add_group_member(auth.user_id, req.group_id, req.user_id)
        .map_err(map_db_err)?;

    let online = state.online_device_set();
    let group = state
        .db
        .get_group_summary(req.group_id, &online)
        .map_err(map_db_err)?
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "ERR_GROUP_NOT_FOUND", "Group not found"))?;

    state.broadcast_group_updated(req.group_id);
    Ok(Json(CreateGroupResponse { group }))
}

pub async fn redeem_group(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RedeemGroupRequest>,
) -> ApiResult<RedeemGroupResponse> {
    let auth = extract_auth(&headers, &state)?;
    if !state.check_rate_limit(&format!("grp:{}", auth.user_id), 20, 60_000) {
        return Err(err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            "ERR_RATE_LIMITED",
            "Too many group redeem attempts; wait a moment",
        ));
    }

    let group_id = state
        .db
        .redeem_group_code(auth.user_id, &req.code)
        .map_err(map_db_err)?;

    let online = state.online_device_set();
    let group = state
        .db
        .get_group_summary(group_id, &online)
        .map_err(map_db_err)?
        .ok_or_else(|| err_resp(StatusCode::NOT_FOUND, "ERR_GROUP_NOT_FOUND", "Group not found"))?;

    state.broadcast_group_updated(group_id);
    Ok(Json(RedeemGroupResponse { group }))
}

pub async fn leave_group(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LeaveGroupRequest>,
) -> ApiResult<Value> {
    let auth = extract_auth(&headers, &state)?;
    let _remaining = state
        .db
        .leave_group(auth.user_id, req.group_id)
        .map_err(map_db_err)?;

    state.broadcast_to_user_devices(auth.user_id, || ServerWsMessage::GroupRemoved {
        group_id: req.group_id,
    });
    state.broadcast_group_updated(req.group_id);
    Ok(Json(json!({ "ok": true })))
}

async fn serve_update_manifest(state: &AppState, name: &str) -> Response {
    let path = state.updates_dir.join(name);
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            bytes,
        )
            .into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            (StatusCode::NO_CONTENT, "").into_response()
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to read update manifest",
        )
            .into_response(),
    }
}

pub async fn get_latest_manifest(State(state): State<Arc<AppState>>) -> Response {
    serve_update_manifest(&state, "latest.json").await
}

pub async fn get_android_manifest(State(state): State<Arc<AppState>>) -> Response {
    serve_update_manifest(&state, "android.json").await
}

pub async fn get_android_version_manifest(State(state): State<Arc<AppState>>) -> Response {
    serve_update_manifest(&state, "version.json").await
}

pub async fn notify_updates(State(state): State<Arc<AppState>>) -> Json<Value> {
    let ann = state.check_and_broadcast_updates();
    Json(json!({ "ok": true, "announced": ann }))
}

pub async fn get_update_file(
    State(state): State<Arc<AppState>>,
    Path(filename): Path<String>,
) -> Response {
    if filename.is_empty()
        || filename.len() > 128
        || filename.contains("..")
        || !filename
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return (StatusCode::BAD_REQUEST, "Invalid update filename").into_response();
    }

    let primary = state.updates_dir.join(&filename);
    let fallback = state.updates_dir.join("files").join(&filename);
    let file = match tokio::fs::File::open(&primary).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match tokio::fs::File::open(&fallback).await {
                Ok(f) => f,
                Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => {
                    return (StatusCode::NOT_FOUND, "Update artifact not found").into_response();
                }
                Err(_) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to open update artifact",
                    )
                        .into_response();
                }
            }
        }
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to open update artifact",
            )
                .into_response();
        }
    };

    let len = file.metadata().await.map(|m| m.len()).ok();
    let stream = futures_util::stream::try_unfold(file, |mut f| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 64 * 1024];
        let n = f.read(&mut buf).await?;
        if n == 0 {
            Ok::<_, std::io::Error>(None)
        } else {
            buf.truncate(n);
            Ok(Some((axum::body::Bytes::from(buf), f)))
        }
    });

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream");
    if let Some(size) = len {
        builder = builder.header(header::CONTENT_LENGTH, size);
    }
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn truncate_utf8(raw: &str, max_bytes: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &trimmed[..end])
}

fn sanitize_opt_text(opt: Option<&str>, max_bytes: usize) -> Option<String> {
    opt.and_then(|s| {
        let t = truncate_utf8(s, max_bytes);
        if t.is_empty() {
            None
        } else {
            Some(t)
        }
    })
}

fn extract_optional_auth(headers: &HeaderMap, state: &AppState) -> Option<AuthContext> {
    let header_val = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())?;
    let token = header_val.strip_prefix("Bearer ")?;
    state.db.authenticate_token(token).ok()
}

pub async fn submit_error_log(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ClientErrorReport>,
) -> ApiResult<ClientErrorReportResponse> {
    let auth = extract_optional_auth(&headers, &state);

    let (rate_key, max_per_min) = match &auth {
        Some(a) => (format!("errlog:dev:{}", a.device_id), 60),
        None => ("errlog:anon".to_string(), 30),
    };
    if !state.check_rate_limit(&rate_key, max_per_min, 60_000) {
        return Err(err_resp(
            StatusCode::TOO_MANY_REQUESTS,
            "ERR_RATE_LIMITED",
            "Too many error reports submitted; try again later",
        ));
    }

    let message = truncate_utf8(&req.message, 4096);
    if message.is_empty() {
        return Err(err_resp(
            StatusCode::BAD_REQUEST,
            "ERR_INVALID_REPORT",
            "Error message cannot be empty",
        ));
    }

    let level = match req.level.trim().to_ascii_lowercase().as_str() {
        "fatal" | "crash" => "fatal",
        "warn" | "warning" => "warn",
        _ => "error",
    }
    .to_string();

    let source = {
        let s = truncate_utf8(&req.source, 64);
        if s.is_empty() {
            "unknown".to_string()
        } else {
            s
        }
    };
    let platform = {
        let p = truncate_utf8(&req.platform, 32).to_ascii_lowercase();
        if p.is_empty() {
            "unknown".to_string()
        } else {
            p
        }
    };
    let app_version = {
        let v = truncate_utf8(&req.app_version, 32);
        if v.is_empty() {
            "unknown".to_string()
        } else {
            v
        }
    };

    let clean = ClientErrorReport {
        level,
        source,
        app_version,
        platform,
        os_info: sanitize_opt_text(req.os_info.as_deref(), 256),
        message,
        stack: sanitize_opt_text(req.stack.as_deref(), 16_384),
        context: sanitize_opt_text(req.context.as_deref(), 4096),
        client_ts_ms: req.client_ts_ms,
    };

    let id = state
        .db
        .insert_client_error_log(auth.as_ref(), &clean)
        .map_err(map_db_err)?;

    let who = match &auth {
        Some(a) => format!("{} ({})", a.callsign, a.device_label),
        None => "unauthenticated".to_string(),
    };
    warn!(
        log_id = id,
        user = %who,
        platform = %clean.platform,
        version = %clean.app_version,
        level = %clean.level,
        source = %clean.source,
        "Client error report: {}",
        clean.message
    );

    Ok(Json(ClientErrorReportResponse { ok: true, id }))
}

#[derive(Debug, Deserialize)]
pub struct ListErrorLogsQuery {
    pub limit: Option<usize>,
}

pub async fn list_error_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListErrorLogsQuery>,
) -> ApiResult<ListErrorLogsResponse> {
    let auth = extract_auth(&headers, &state)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let logs = state
        .db
        .list_client_error_logs(limit, Some(auth.user_id))
        .map_err(map_db_err)?;
    Ok(Json(ListErrorLogsResponse { logs }))
}
