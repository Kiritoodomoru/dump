use crate::db::AuthContext;
use crate::state::AppState;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::IntoResponse,
};
use chrono::Utc;
use dump_protocol::{ClientWsMessage, EncryptedEnvelope, ServerWsMessage};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{debug, warn};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: String,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<WsQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let auth = match state.db.authenticate_token(&query.token) {
        Ok(a) => a,
        Err(_) => return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response(),
    };

    ws.max_message_size(16 * 1024 * 1024)
        .on_upgrade(move |socket| handle_socket(socket, state, auth))
        .into_response()
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>, auth: AuthContext) {
    let (mut ws_sender, mut ws_receiver) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerWsMessage>();

    // Register online device
    state.connections.insert(auth.device_id, tx.clone());
    let _ = state.db.touch_device_last_seen(auth.device_id);
    state.notify_user_and_peers_updated(auth.user_id);

    // Send Ready snapshot
    let online = state.online_device_set();
    let peers = state
        .db
        .get_peers_for_user(auth.user_id, &online)
        .unwrap_or_default();
    let own_devices = state
        .db
        .get_user_devices(auth.user_id, &online)
        .unwrap_or_default();
    let groups = state
        .db
        .get_groups_for_user(auth.user_id, &online)
        .unwrap_or_default();

    let latest_update = state.read_current_update_announcement();
    let (invited_by_callsign, invited_count, joined_at_ms) = state
        .db
        .get_user_invite_meta(auth.user_id)
        .unwrap_or((None, 0, 0));
    let theme = state.db.get_user_theme(auth.user_id).ok();

    let mut active_sender_devices: std::collections::HashSet<Uuid> = own_devices
        .iter()
        .map(|d| d.device_id)
        .filter(|id| *id != auth.device_id)
        .collect();
    for peer in &peers {
        for d in &peer.devices {
            active_sender_devices.insert(d.device_id);
        }
    }

    let _ = tx.send(ServerWsMessage::Ready {
        user_id: auth.user_id,
        device_id: auth.device_id,
        callsign: auth.callsign.clone(),
        device_label: auth.device_label.clone(),
        peers,
        own_devices,
        groups,
        latest_update,
        invited_by_callsign,
        invited_count,
        joined_at_ms,
        theme,
    });

    if let Some(pending) = state.pending_account_update_for(auth.user_id, auth.device_id) {
        let _ = tx.send(ServerWsMessage::UpdateTriggered {
            version: pending.version,
            triggered_by_device_id: pending.triggered_by_device_id,
            triggered_by_device_label: pending.triggered_by_device_label,
        });
    }

    // Flush queued offline E2EE chat envelopes for this device
    if let Ok(queued) = state.db.drain_offline_envelopes(auth.device_id) {
        for q in queued {
            let env = EncryptedEnvelope {
                recipient_device_id: q.recipient_device_id,
                sender_x25519_pubkey: q.sender_x25519_pubkey,
                nonce: q.nonce,
                ciphertext: q.ciphertext,
            };
            let msg = match q.group_id {
                Some(gid) => ServerWsMessage::GroupChatEnvelope {
                    msg_id: q.msg_id,
                    group_id: gid,
                    sender_user_id: q.sender_user_id,
                    sender_device_id: q.sender_device_id,
                    envelope: env,
                    server_ts_ms: q.created_at_ms,
                },
                None => ServerWsMessage::ChatEnvelope {
                    msg_id: q.msg_id,
                    sender_user_id: q.sender_user_id,
                    sender_device_id: q.sender_device_id,
                    envelope: env,
                    server_ts_ms: q.created_at_ms,
                },
            };
            let _ = tx.send(msg);
        }
    }

    // Flush unexpired in-memory ephemeral E2EE location envelopes for active devices only
    for loc in state.snapshot_locations_for_recipient(auth.device_id) {
        if !active_sender_devices.contains(&loc.sender_device_id) {
            continue;
        }
        let _ = tx.send(ServerWsMessage::LocationEnvelope {
            sender_user_id: loc.sender_user_id,
            sender_device_id: loc.sender_device_id,
            envelope: loc.envelope,
            server_ts_ms: loc.server_ts_ms,
        });
    }

    // Writer task
    let write_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            match serde_json::to_string(&msg) {
                Ok(text) => {
                    if ws_sender.send(Message::Text(text)).await.is_err() {
                        break;
                    }
                }
                Err(e) => warn!("ws serialize error: {}", e),
            }
        }
    });

    // Reader loop
    while let Some(Ok(frame)) = ws_receiver.next().await {
        match frame {
            Message::Text(text) => match serde_json::from_str::<ClientWsMessage>(&text) {
                Ok(client_msg) => handle_client_message(&state, &auth, &tx, client_msg),
                Err(e) => {
                    debug!("bad client ws message: {}", e);
                    let _ = tx.send(ServerWsMessage::Error {
                        code: "ERR_BAD_FRAME".into(),
                        message: "Malformed WebSocket message".into(),
                    });
                }
            },
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Clean up on disconnect ONLY if this socket is still the active registration for this device
    // (prevents a closing stale socket from evicting a newer live WebSocket and marking the device offline).
    let removed = state
        .connections
        .remove_if(&auth.device_id, |_, current_tx| current_tx.same_channel(&tx))
        .is_some();
    if removed {
        let _ = state.db.touch_device_last_seen(auth.device_id);
        state.notify_user_and_peers_updated(auth.user_id);
    }
    write_task.abort();
}

fn handle_client_message(
    state: &AppState,
    auth: &AuthContext,
    sender_tx: &mpsc::UnboundedSender<ServerWsMessage>,
    msg: ClientWsMessage,
) {
    let now = Utc::now().timestamp_millis();
    match msg {
        ClientWsMessage::SendChat {
            msg_id,
            recipient_user_id,
            envelopes,
        } => {
            // Verify mutual peer link before relaying any message (zero-search / invite-only enforcement)
            let allowed = state
                .db
                .are_peers(auth.user_id, recipient_user_id)
                .unwrap_or(false);
            if !allowed {
                let _ = sender_tx.send(ServerWsMessage::Error {
                    code: "ERR_NOT_LINKED".into(),
                    message: "You are not paired with this user".into(),
                });
                return;
            }

            for env in envelopes {
                let target_device_id = env.recipient_device_id;
                if target_device_id == auth.device_id {
                    continue;
                }
                // Ensure each envelope targets either the paired recipient OR the sender's own other linked devices (self-sync)
                let owner = match state.db.get_device_owner(target_device_id).ok().flatten() {
                    Some(o) => o,
                    None => continue,
                };
                if owner != recipient_user_id && owner != auth.user_id {
                    continue;
                }

                let delivered = state.send_to_device(
                    target_device_id,
                    ServerWsMessage::ChatEnvelope {
                        msg_id,
                        sender_user_id: auth.user_id,
                        sender_device_id: auth.device_id,
                        envelope: env.clone(),
                        server_ts_ms: now,
                    },
                );

                if !delivered {
                    let _ = state.db.enqueue_offline_envelope(
                        msg_id,
                        None,
                        auth.user_id,
                        auth.device_id,
                        target_device_id,
                        &env.sender_x25519_pubkey,
                        &env.nonce,
                        &env.ciphertext,
                    );
                }
            }
        }
        ClientWsMessage::SendGroupChat {
            msg_id,
            group_id,
            envelopes,
        } => {
            if !state
                .db
                .is_group_member(group_id, auth.user_id)
                .unwrap_or(false)
            {
                let _ = sender_tx.send(ServerWsMessage::Error {
                    code: "ERR_FORBIDDEN".into(),
                    message: "You are not a member of this group".into(),
                });
                return;
            }

            let members: std::collections::HashSet<Uuid> = state
                .db
                .get_group_member_ids(group_id)
                .unwrap_or_default()
                .into_iter()
                .collect();

            for env in envelopes {
                let target_device_id = env.recipient_device_id;
                if target_device_id == auth.device_id {
                    continue;
                }
                let owner = match state.db.get_device_owner(target_device_id).ok().flatten() {
                    Some(o) => o,
                    None => continue,
                };
                if !members.contains(&owner) {
                    continue;
                }

                let delivered = state.send_to_device(
                    target_device_id,
                    ServerWsMessage::GroupChatEnvelope {
                        msg_id,
                        group_id,
                        sender_user_id: auth.user_id,
                        sender_device_id: auth.device_id,
                        envelope: env.clone(),
                        server_ts_ms: now,
                    },
                );

                if !delivered {
                    let _ = state.db.enqueue_offline_envelope(
                        msg_id,
                        Some(group_id),
                        auth.user_id,
                        auth.device_id,
                        target_device_id,
                        &env.sender_x25519_pubkey,
                        &env.nonce,
                        &env.ciphertext,
                    );
                }
            }
        }
        ClientWsMessage::SendLocation { envelopes } => {
            let allowed_peers: std::collections::HashSet<Uuid> = state
                .db
                .get_peer_ids(auth.user_id)
                .unwrap_or_default()
                .into_iter()
                .collect();

            for env in envelopes {
                let target_device_id = env.recipient_device_id;
                if target_device_id == auth.device_id {
                    continue;
                }
                let owner = match state.db.get_device_owner(target_device_id).ok().flatten() {
                    Some(o) => o,
                    None => continue,
                };
                // Only fan out location to paired peers or the user's own other devices
                if owner != auth.user_id && !allowed_peers.contains(&owner) {
                    continue;
                }

                let ts = state.store_location_envelope(auth.user_id, auth.device_id, env.clone());
                state.send_to_device(
                    target_device_id,
                    ServerWsMessage::LocationEnvelope {
                        sender_user_id: auth.user_id,
                        sender_device_id: auth.device_id,
                        envelope: env,
                        server_ts_ms: ts,
                    },
                );
            }
        }
        ClientWsMessage::ClearLocation => {
            let affected = state.clear_sender_device_locations(auth.device_id);
            for r_dev in affected {
                state.send_to_device(
                    r_dev,
                    ServerWsMessage::LocationCleared {
                        sender_user_id: auth.user_id,
                        sender_device_id: auth.device_id,
                    },
                );
            }
        }
        ClientWsMessage::TriggerAccountUpdate { version } => {
            let trimmed = version.trim().to_string();
            if !trimmed.is_empty() && trimmed.len() <= 32 {
                state.trigger_account_update(
                    auth.user_id,
                    auth.device_id,
                    auth.device_label.clone(),
                    trimmed,
                );
            }
        }
        ClientWsMessage::Ping { ts_ms } => {
            let _ = sender_tx.send(ServerWsMessage::Pong { ts_ms });
        }
    }
}
