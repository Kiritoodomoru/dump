pub mod db;
pub mod routes;
pub mod state;
pub mod ws;

use axum::{
    routing::{get, post},
    Router,
};
use state::AppState;
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};

pub fn build_router(state: Arc<AppState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/health", get(routes::health))
        .route("/v1/redeem/onboarding", post(routes::redeem_onboarding))
        .route("/v1/redeem/link", post(routes::redeem_link))
        .route("/v1/auth/challenge", post(routes::auth_challenge))
        .route("/v1/auth/verify", post(routes::auth_verify))
        .route("/v1/me", get(routes::get_me))
        .route("/v1/me/theme", post(routes::update_theme))
        .route("/v1/codes", post(routes::create_code))
        .route("/v1/peers/redeem", post(routes::redeem_pair))
        .route("/v1/peers/share-mode", post(routes::update_share_mode))
        .route("/v1/peers/revoke", post(routes::revoke_peer))
        .route("/v1/devices/revoke", post(routes::revoke_device))
        .route("/v1/groups", post(routes::create_group))
        .route("/v1/groups/add-member", post(routes::add_group_member))
        .route("/v1/groups/redeem", post(routes::redeem_group))
        .route("/v1/groups/leave", post(routes::leave_group))
        .route("/v1/updates/latest.json", get(routes::get_latest_manifest))
        .route("/v1/updates/android.json", get(routes::get_android_manifest))
        .route("/v1/updates/version.json", get(routes::get_android_version_manifest))
        .route("/v1/updates/notify", post(routes::notify_updates))
        .route("/v1/updates/files/:filename", get(routes::get_update_file))
        .route("/v1/logs/error", post(routes::submit_error_log))
        .route("/v1/logs/errors", get(routes::list_error_logs))
        .route("/v1/ws", get(ws::ws_handler))
        .layer(cors)
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use db::Database;
    use dump_crypto::{generate_redeem_code, DeviceKeyBundle, CONTEXT_CHAT};
    use dump_protocol::{
        AuthSessionResponse, CodeType, CreateCodeRequest, CreateCodeResponse, Platform,
        RedeemLinkRequest, RedeemOnboardingRequest, RedeemPairRequest, RedeemPairResponse,
        ServerWsMessage,
    };
    use tower::ServiceExt;
    use uuid::Uuid;

    async fn json_post<T: serde::Serialize, R: serde::de::DeserializeOwned>(
        app: &Router,
        uri: &str,
        bearer: Option<&str>,
        payload: &T,
    ) -> (StatusCode, Option<R>) {
        let mut req_builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(tok) = bearer {
            req_builder = req_builder.header("authorization", format!("Bearer {}", tok));
        }
        let req = req_builder
            .body(Body::from(serde_json::to_vec(payload).unwrap()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let parsed = if status.is_success() {
            serde_json::from_slice::<R>(&bytes).ok()
        } else {
            None
        };
        (status, parsed)
    }

    #[tokio::test]
    async fn full_redeem_invite_pair_and_multidevice_link_flow() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state.clone());

        // 1. Kirito activates account on mac using ROOT code
        let kirito_mac_keys = DeviceKeyBundle::generate();
        let (st, kirito_mac_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code.clone(),
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: kirito_mac_keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: kirito_mac_keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let kirito_mac = kirito_mac_opt.unwrap();
        assert_eq!(kirito_mac.callsign, "kirito");
        assert_eq!(kirito_mac.device_label, "mac");

        // Reusing ROOT code must fail
        let (st_reuse, _) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "eve".into(),
                device_label: "linux".into(),
                platform: Platform::Linux,
                ed25519_pubkey: DeviceKeyBundle::generate().ed25519_pubkey_b64,
                x25519_pubkey: DeviceKeyBundle::generate().x25519_pubkey_b64,
            },
        )
        .await;
        assert_eq!(st_reuse, StatusCode::BAD_REQUEST);

        // 2. Kirito generates LINK code and links iphone to the SAME account
        let (st, link_code_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&kirito_mac.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Link,
                ttl_secs: Some(300),
                group_id: None,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let link_code = link_code_opt.unwrap().code;

        let kirito_iphone_keys = DeviceKeyBundle::generate();
        let (st, kirito_iphone_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/link",
            None,
            &RedeemLinkRequest {
                code: link_code,
                device_label: "iphone".into(),
                platform: Platform::Ios,
                ed25519_pubkey: kirito_iphone_keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: kirito_iphone_keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let kirito_iphone = kirito_iphone_opt.unwrap();
        assert_eq!(kirito_iphone.user_id, kirito_mac.user_id);
        assert_ne!(kirito_iphone.device_id, kirito_mac.device_id);
        assert_eq!(kirito_iphone.own_devices.len(), 2);

        // 3. Kirito mints an INV code -> Alice redeems and is auto-paired with Kirito (seeing both mac + iphone devices!)
        let (st, inv_code_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&kirito_mac.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Inv,
                ttl_secs: Some(3600),
                group_id: None,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let inv_code = inv_code_opt.unwrap().code;

        let alice_keys = DeviceKeyBundle::generate();
        let (st, alice_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: inv_code,
                callsign: "alice".into(),
                device_label: "windows".into(),
                platform: Platform::Windows,
                ed25519_pubkey: alice_keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: alice_keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let alice = alice_opt.unwrap();
        assert_eq!(alice.peers.len(), 1);
        assert_eq!(alice.peers[0].callsign, "kirito");
        assert_eq!(alice.peers[0].devices.len(), 2);
        assert_eq!(alice.invited_by_callsign.as_deref(), Some("kirito"));
        assert_eq!(alice.peers[0].invited_by_callsign, None);
        assert_eq!(alice.peers[0].invited_count, 1);

        // 4. Verify Alice can encrypt a chat message to BOTH of Kirito's devices
        for dev in &alice.peers[0].devices {
            let env = alice_keys
                .encrypt_for(dev.device_id, &dev.x25519_pubkey, CONTEXT_CHAT, b"hello kirito")
                .unwrap();
            let plain = if dev.device_id == kirito_mac.device_id {
                kirito_mac_keys.decrypt(&env, CONTEXT_CHAT).unwrap()
            } else {
                kirito_iphone_keys.decrypt(&env, CONTEXT_CHAT).unwrap()
            };
            assert_eq!(plain, b"hello kirito");
        }

        // 5. Alice mints INV for Bob, then Bob pairs with Kirito via PAIR code (no user search!)
        let (_, bob_inv_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&alice.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Inv,
                ttl_secs: Some(3600),
                group_id: None,
            },
        )
        .await;
        let bob_keys = DeviceKeyBundle::generate();
        let (_, bob_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: bob_inv_opt.unwrap().code,
                callsign: "bob".into(),
                device_label: "android".into(),
                platform: Platform::Android,
                ed25519_pubkey: bob_keys.ed25519_pubkey_b64,
                x25519_pubkey: bob_keys.x25519_pubkey_b64,
            },
        )
        .await;
        let bob = bob_opt.unwrap();
        assert_eq!(bob.peers.len(), 1); // Only Alice so far, NOT Kirito

        let (_, pair_code_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&kirito_mac.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Pair,
                ttl_secs: Some(900),
                group_id: None,
            },
        )
        .await;
        let (st, paired_opt) = json_post::<_, RedeemPairResponse>(
            &app,
            "/v1/peers/redeem",
            Some(&bob.auth_token),
            &RedeemPairRequest {
                code: pair_code_opt.unwrap().code,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(paired_opt.unwrap().peer.callsign, "kirito");
    }

    #[tokio::test]
    async fn updates_endpoints_handle_missing_present_and_traversal() {
        let dir = std::env::temp_dir().join(format!("dump-updates-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let db = Database::open_in_memory().unwrap();
        let state = AppState::with_updates_dir(db, dir.clone());
        let app = build_router(state);

        // Missing manifests return 204 No Content
        for uri in ["/v1/updates/latest.json", "/v1/updates/android.json"] {
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        }

        // Directory traversal attempt returns 400 Bad Request
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/updates/files/..secret.bin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Missing valid artifact returns 404
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/updates/files/missing.apk")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // Present manifest & artifact return 200 with exact bytes
        std::fs::write(dir.join("latest.json"), br#"{"version":"0.2.0"}"#).unwrap();
        std::fs::write(dir.join("android.json"), br#"{"version":"0.2.0"}"#).unwrap();
        std::fs::write(dir.join("Dump-v0.2.0.apk"), b"apk-payload").unwrap();

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/updates/latest.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], br#"{"version":"0.2.0"}"#);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/updates/files/Dump-v0.2.0.apk")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"apk-payload");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn group_create_invite_code_and_e2ee_flow() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state);

        // User A (kirito) onboards
        let a_keys = DeviceKeyBundle::generate();
        let (st, a_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: a_keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: a_keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let a = a_opt.unwrap();

        // User A invites User B (alice)
        let (_, inv_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&a.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Inv,
                ttl_secs: Some(3600),
                group_id: None,
            },
        )
        .await;
        let b_keys = DeviceKeyBundle::generate();
        let (_, b_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: inv_opt.unwrap().code,
                callsign: "alice".into(),
                device_label: "windows".into(),
                platform: Platform::Windows,
                ed25519_pubkey: b_keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: b_keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        let b = b_opt.unwrap();

        // User A creates a group directly with User B
        let (st, grp_opt) = json_post::<_, dump_protocol::CreateGroupResponse>(
            &app,
            "/v1/groups",
            Some(&a.auth_token),
            &dump_protocol::CreateGroupRequest {
                name: "squad".into(),
                member_user_ids: vec![b.user_id],
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let grp = grp_opt.unwrap().group;
        assert_eq!(grp.name, "squad");
        assert_eq!(grp.members.len(), 2);

        // User B mints a GRP code and User C (bob) redeems it to join
        let (_, inv_c_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&b.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Inv,
                ttl_secs: Some(3600),
                group_id: None,
            },
        )
        .await;
        let c_keys = DeviceKeyBundle::generate();
        let (_, c_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: inv_c_opt.unwrap().code,
                callsign: "bob".into(),
                device_label: "android".into(),
                platform: Platform::Android,
                ed25519_pubkey: c_keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: c_keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        let c = c_opt.unwrap();

        let (st, grp_code_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&b.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Grp,
                ttl_secs: Some(3600),
                group_id: Some(grp.group_id),
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let grp_code = grp_code_opt.unwrap().code;
        assert!(grp_code.starts_with("GRP-"));

        let (st, joined_opt) = json_post::<_, dump_protocol::RedeemGroupResponse>(
            &app,
            "/v1/groups/redeem",
            Some(&c.auth_token),
            &dump_protocol::RedeemGroupRequest { code: grp_code },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let joined_grp = joined_opt.unwrap().group;
        assert_eq!(joined_grp.members.len(), 3);

        // Verify User A can encrypt a group payload for User C
        let c_dev = &joined_grp
            .members
            .iter()
            .find(|m| m.user_id == c.user_id)
            .unwrap()
            .devices[0];
        let env = a_keys
            .encrypt_for(c_dev.device_id, &c_dev.x25519_pubkey, CONTEXT_CHAT, b"squad check")
            .unwrap();
        assert_eq!(c_keys.decrypt(&env, CONTEXT_CHAT).unwrap(), b"squad check");
    }

    #[tokio::test]
    async fn duplicate_name_rejected_without_burning_code() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state);

        // Onboard "kirito"
        let k_keys = DeviceKeyBundle::generate();
        let (st, k_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: k_keys.ed25519_pubkey_b64,
                x25519_pubkey: k_keys.x25519_pubkey_b64,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let k = k_opt.unwrap();

        // Mint INV code
        let (st, inv_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&k.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Inv,
                ttl_secs: Some(3600),
                group_id: None,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let inv_code = inv_opt.unwrap().code;

        // Attempt onboarding with duplicate name "kirito" -> 409 Conflict
        let a_keys = DeviceKeyBundle::generate();
        let (st_dup, _) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: inv_code.clone(),
                callsign: "kirito".into(),
                device_label: "iphone".into(),
                platform: Platform::Ios,
                ed25519_pubkey: a_keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: a_keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        assert_eq!(st_dup, StatusCode::CONFLICT);

        // Retry with the exact same INV code and new name "asuna" -> 200 OK & paired with kirito
        let (st_ok, a_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: inv_code,
                callsign: "asuna".into(),
                device_label: "iphone".into(),
                platform: Platform::Ios,
                ed25519_pubkey: a_keys.ed25519_pubkey_b64,
                x25519_pubkey: a_keys.x25519_pubkey_b64,
            },
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK);
        let asuna = a_opt.unwrap();
        assert_eq!(asuna.callsign, "asuna");
        assert_eq!(asuna.peers.len(), 1);
        assert_eq!(asuna.peers[0].callsign, "kirito");
    }

    #[tokio::test]
    async fn update_watcher_and_account_trigger_work() {
        let dir = std::env::temp_dir().join(format!("dump-upd-push-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::with_updates_dir(db, dir.clone());
        let app = build_router(state.clone());

        // Onboard Alice (dev1) + link dev2 + invite Bob (dev_bob)
        let a1_keys = DeviceKeyBundle::generate();
        let (_, a1_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "alice".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: a1_keys.ed25519_pubkey_b64,
                x25519_pubkey: a1_keys.x25519_pubkey_b64,
            },
        )
        .await;
        let a1 = a1_opt.unwrap();

        let (_, link_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&a1.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Link,
                ttl_secs: Some(300),
                group_id: None,
            },
        )
        .await;
        let a2_keys = DeviceKeyBundle::generate();
        let (_, a2_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/link",
            None,
            &RedeemLinkRequest {
                code: link_opt.unwrap().code,
                device_label: "windows".into(),
                platform: Platform::Windows,
                ed25519_pubkey: a2_keys.ed25519_pubkey_b64,
                x25519_pubkey: a2_keys.x25519_pubkey_b64,
            },
        )
        .await;
        let a2 = a2_opt.unwrap();

        let (_, inv_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&a1.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Inv,
                ttl_secs: Some(3600),
                group_id: None,
            },
        )
        .await;
        let b_keys = DeviceKeyBundle::generate();
        let (_, b_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: inv_opt.unwrap().code,
                callsign: "bob".into(),
                device_label: "android".into(),
                platform: Platform::Android,
                ed25519_pubkey: b_keys.ed25519_pubkey_b64,
                x25519_pubkey: b_keys.x25519_pubkey_b64,
            },
        )
        .await;
        let bob = b_opt.unwrap();

        let (tx_a1, mut rx_a1) = tokio::sync::mpsc::unbounded_channel();
        let (tx_a2, mut rx_a2) = tokio::sync::mpsc::unbounded_channel();
        let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
        state.connections.insert(a1.device_id, tx_a1);
        state.connections.insert(a2.device_id, tx_a2);
        state.connections.insert(bob.device_id, tx_b);

        // Publishing new manifests pushes UpdateAvailable to all connected devices across all users
        std::fs::write(dir.join("latest.json"), br#"{"version":"1.3.0","notes":"sync"}"#).unwrap();
        let ann = state.check_and_broadcast_updates().unwrap();
        assert_eq!(ann.desktop_version.as_deref(), Some("1.3.0"));
        assert!(matches!(rx_a1.try_recv(), Ok(ServerWsMessage::UpdateAvailable { .. })));
        assert!(matches!(rx_a2.try_recv(), Ok(ServerWsMessage::UpdateAvailable { .. })));
        assert!(matches!(rx_b.try_recv(), Ok(ServerWsMessage::UpdateAvailable { .. })));

        // Re-running check without changes does not re-broadcast
        state.check_and_broadcast_updates();
        assert!(rx_a1.try_recv().is_err());

        // Triggering account update on Alice's Mac pushes UpdateTriggered ONLY to Alice's Windows
        state.trigger_account_update(a1.user_id, a1.device_id, "mac".into(), "1.3.0".into());
        assert!(rx_a1.try_recv().is_err());
        assert!(rx_b.try_recv().is_err());
        match rx_a2.try_recv() {
            Ok(ServerWsMessage::UpdateTriggered {
                version,
                triggered_by_device_label,
                ..
            }) => {
                assert_eq!(version, "1.3.0");
                assert_eq!(triggered_by_device_label, "mac");
            }
            other => panic!("Expected UpdateTriggered for a2, got {:?}", other),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn only_first_logged_device_can_delete_linked_devices() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state.clone());

        // First logged device (mac)
        let mac_keys = DeviceKeyBundle::generate();
        let (st, mac_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: mac_keys.ed25519_pubkey_b64,
                x25519_pubkey: mac_keys.x25519_pubkey_b64,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let mac = mac_opt.unwrap();

        // Second logged device (iphone) via LINK code
        let (_, link_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&mac.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Link,
                ttl_secs: Some(300),
                group_id: None,
            },
        )
        .await;
        let phone_keys = DeviceKeyBundle::generate();
        let (st, phone_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/link",
            None,
            &RedeemLinkRequest {
                code: link_opt.unwrap().code,
                device_label: "iphone".into(),
                platform: Platform::Ios,
                ed25519_pubkey: phone_keys.ed25519_pubkey_b64,
                x25519_pubkey: phone_keys.x25519_pubkey_b64,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let phone = phone_opt.unwrap();

        // Secondary device cannot delete the first device or itself
        let (st_phone_del_mac, _) = json_post::<_, serde_json::Value>(
            &app,
            "/v1/devices/revoke",
            Some(&phone.auth_token),
            &dump_protocol::RevokeDeviceRequest {
                device_id: mac.device_id,
            },
        )
        .await;
        assert_eq!(st_phone_del_mac, StatusCode::FORBIDDEN);

        let (st_phone_del_self, _) = json_post::<_, serde_json::Value>(
            &app,
            "/v1/devices/revoke",
            Some(&phone.auth_token),
            &dump_protocol::RevokeDeviceRequest {
                device_id: phone.device_id,
            },
        )
        .await;
        assert_eq!(st_phone_del_self, StatusCode::FORBIDDEN);

        // First logged device cannot delete itself
        let (st_mac_del_self, _) = json_post::<_, serde_json::Value>(
            &app,
            "/v1/devices/revoke",
            Some(&mac.auth_token),
            &dump_protocol::RevokeDeviceRequest {
                device_id: mac.device_id,
            },
        )
        .await;
        assert_eq!(st_mac_del_self, StatusCode::BAD_REQUEST);

        // First logged device CAN delete the linked secondary device, and notifies it over WS
        let (tx_phone, mut rx_phone) = tokio::sync::mpsc::unbounded_channel();
        state.connections.insert(phone.device_id, tx_phone);

        let (st_mac_del_phone, _) = json_post::<_, serde_json::Value>(
            &app,
            "/v1/devices/revoke",
            Some(&mac.auth_token),
            &dump_protocol::RevokeDeviceRequest {
                device_id: phone.device_id,
            },
        )
        .await;
        assert_eq!(st_mac_del_phone, StatusCode::OK);
        assert!(matches!(
            rx_phone.try_recv(),
            Ok(ServerWsMessage::Error { code, .. }) if code == "ERR_DEVICE_REVOKED"
        ));
        assert!(!state.connections.contains_key(&phone.device_id));
        assert!(state.db.authenticate_token(&phone.auth_token).is_err());
        let remaining = state
            .db
            .get_user_devices(mac.user_id, &state.online_device_set())
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].device_id, mac.device_id);
    }

    #[tokio::test]
    async fn account_theme_persists_and_syncs_across_devices() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state.clone());

        let k1 = DeviceKeyBundle::generate();
        let (_, d1_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: k1.ed25519_pubkey_b64,
                x25519_pubkey: k1.x25519_pubkey_b64,
            },
        )
        .await;
        let d1 = d1_opt.unwrap();
        assert_eq!(d1.theme.as_deref(), Some("phosphor"));

        // Change theme to amber on device 1
        let (st, _) = json_post::<_, serde_json::Value>(
            &app,
            "/v1/me/theme",
            Some(&d1.auth_token),
            &dump_protocol::UpdateThemeRequest {
                theme: "amber".into(),
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // Linking a second device inherits the account's locked theme ("amber")
        let (_, link_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&d1.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Link,
                ttl_secs: Some(300),
                group_id: None,
            },
        )
        .await;
        let k2 = DeviceKeyBundle::generate();
        let (_, d2_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/link",
            None,
            &RedeemLinkRequest {
                code: link_opt.unwrap().code,
                device_label: "android".into(),
                platform: Platform::Android,
                ed25519_pubkey: k2.ed25519_pubkey_b64,
                x25519_pubkey: k2.x25519_pubkey_b64,
            },
        )
        .await;
        let d2 = d2_opt.unwrap();
        assert_eq!(d2.theme.as_deref(), Some("amber"));

        // Changing theme on device 2 broadcasts ThemeUpdated to device 1
        let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel();
        state.connections.insert(d1.device_id, tx1);
        let (st, _) = json_post::<_, serde_json::Value>(
            &app,
            "/v1/me/theme",
            Some(&d2.auth_token),
            &dump_protocol::UpdateThemeRequest {
                theme: "cyan".into(),
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(matches!(
            rx1.try_recv(),
            Ok(ServerWsMessage::ThemeUpdated { theme }) if theme == "cyan"
        ));
    }

    #[tokio::test]
    async fn uppercase_callsign_rejected_without_burning_code() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state);

        let keys = DeviceKeyBundle::generate();
        let (st_upper, _) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code.clone(),
                callsign: "Kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: keys.ed25519_pubkey_b64.clone(),
                x25519_pubkey: keys.x25519_pubkey_b64.clone(),
            },
        )
        .await;
        assert_eq!(st_upper, StatusCode::BAD_REQUEST);

        // Same code still works once username is lowercase
        let (st_lower, resp_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: keys.ed25519_pubkey_b64,
                x25519_pubkey: keys.x25519_pubkey_b64,
            },
        )
        .await;
        assert_eq!(st_lower, StatusCode::OK);
        assert_eq!(resp_opt.unwrap().callsign, "kirito");
    }

    #[tokio::test]
    async fn client_error_reports_store_auth_and_anon_and_list_for_user() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state.clone());

        let keys = DeviceKeyBundle::generate();
        let (st, session_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: keys.ed25519_pubkey_b64,
                x25519_pubkey: keys.x25519_pubkey_b64,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let session = session_opt.unwrap();

        // 1. Authenticated crash report
        let (st_auth, resp_auth) = json_post::<_, dump_protocol::ClientErrorReportResponse>(
            &app,
            "/v1/logs/error",
            Some(&session.auth_token),
            &dump_protocol::ClientErrorReport {
                level: "fatal".into(),
                source: "rust_panic".into(),
                app_version: "1.9.27".into(),
                platform: "macos".into(),
                os_info: Some("macos aarch64".into()),
                message: "index out of bounds".into(),
                stack: Some("stack frame 0\nstack frame 1".into()),
                context: Some("thread=main".into()),
                client_ts_ms: 1_700_000_000_000,
            },
        )
        .await;
        assert_eq!(st_auth, StatusCode::OK);
        assert!(resp_auth.unwrap().ok);

        // 2. Unauthenticated crash report (e.g., before login)
        let (st_anon, resp_anon) = json_post::<_, dump_protocol::ClientErrorReportResponse>(
            &app,
            "/v1/logs/error",
            None,
            &dump_protocol::ClientErrorReport {
                level: "error".into(),
                source: "webview_error".into(),
                app_version: "1.9.27".into(),
                platform: "android".into(),
                os_info: None,
                message: "TypeError: null is not an object".into(),
                stack: None,
                context: None,
                client_ts_ms: 1_700_000_001_000,
            },
        )
        .await;
        assert_eq!(st_anon, StatusCode::OK);
        assert!(resp_anon.unwrap().ok);

        // 3. Authenticated user lists only their own logs via HTTP
        let req = Request::builder()
            .method("GET")
            .uri("/v1/logs/errors?limit=20")
            .header("authorization", format!("Bearer {}", session.auth_token))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let listed: dump_protocol::ListErrorLogsResponse =
            serde_json::from_slice(&bytes).unwrap();
        assert_eq!(listed.logs.len(), 1);
        assert_eq!(listed.logs[0].source, "rust_panic");
        assert_eq!(listed.logs[0].callsign.as_deref(), Some("kirito"));

        // 4. Server DB admin listing sees both reports
        let all = state.db.list_client_error_logs(20, None).unwrap();
        assert_eq!(all.len(), 2);
    }

    #[tokio::test]
    async fn revoking_device_broadcasts_location_cleared_even_without_ram_cache() {
        let db = Database::open_in_memory().unwrap();
        let root_code = generate_redeem_code(CodeType::Root);
        db.insert_redeem_code(&root_code, CodeType::Root, None, 3600)
            .unwrap();
        let state = AppState::new(db);
        let app = build_router(state.clone());

        let k1 = DeviceKeyBundle::generate();
        let (_, d1_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/onboarding",
            None,
            &RedeemOnboardingRequest {
                code: root_code,
                callsign: "kirito".into(),
                device_label: "mac".into(),
                platform: Platform::Macos,
                ed25519_pubkey: k1.ed25519_pubkey_b64,
                x25519_pubkey: k1.x25519_pubkey_b64,
            },
        )
        .await;
        let d1 = d1_opt.unwrap();

        let (_, link_opt) = json_post::<_, CreateCodeResponse>(
            &app,
            "/v1/codes",
            Some(&d1.auth_token),
            &CreateCodeRequest {
                code_type: CodeType::Link,
                ttl_secs: Some(300),
                group_id: None,
            },
        )
        .await;
        let k2 = DeviceKeyBundle::generate();
        let (_, d2_opt) = json_post::<_, AuthSessionResponse>(
            &app,
            "/v1/redeem/link",
            None,
            &RedeemLinkRequest {
                code: link_opt.unwrap().code,
                device_label: "old-phone".into(),
                platform: Platform::Android,
                ed25519_pubkey: k2.ed25519_pubkey_b64,
                x25519_pubkey: k2.x25519_pubkey_b64,
            },
        )
        .await;
        let d2 = d2_opt.unwrap();

        let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel();
        state.connections.insert(d1.device_id, tx1);

        // Even with NO entry in state.locations (simulating a server restart), revoking d2
        // must still send LocationCleared + updated OwnDevicesUpdated to d1.
        let (st, _) = json_post::<_, serde_json::Value>(
            &app,
            "/v1/devices/revoke",
            Some(&d1.auth_token),
            &dump_protocol::RevokeDeviceRequest {
                device_id: d2.device_id,
            },
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let mut saw_cleared = false;
        let mut saw_own_updated_without_d2 = false;
        while let Ok(msg) = rx1.try_recv() {
            match msg {
                ServerWsMessage::LocationCleared { sender_device_id, .. }
                    if sender_device_id == d2.device_id =>
                {
                    saw_cleared = true;
                }
                ServerWsMessage::OwnDevicesUpdated { devices }
                    if devices.iter().all(|d| d.device_id != d2.device_id) =>
                {
                    saw_own_updated_without_d2 = true;
                }
                _ => {}
            }
        }
        assert!(saw_cleared);
        assert!(saw_own_updated_without_d2);
    }
}
