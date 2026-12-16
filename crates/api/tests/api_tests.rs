// Licensed under the GNU Affero General Public License v3.0 — see LICENSE.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use muxshed_api::auth::{generate_api_key, hash_key};
use muxshed_api::egress::EgressManager;
use muxshed_api::routes::build_router;
use muxshed_api::state::AppState;
use muxshed_common::{MuxshedConfig, WsEvent};
use muxshed_processor::StubPipelineController;
use sqlx::SqlitePool;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{broadcast, RwLock};
use tower::ServiceExt;

async fn setup() -> (axum::Router<()>, String, Arc<AppState>) {
    let db = SqlitePool::connect("sqlite::memory:").await.unwrap();
    sqlx::migrate!("../../migrations").run(&db).await.unwrap();

    let (ws_tx, _) = broadcast::channel::<WsEvent>(64);
    let (program_tx, _) = broadcast::channel::<bytes::Bytes>(64);
    let (program_source_tx, _) = tokio::sync::watch::channel::<Option<uuid::Uuid>>(None);
    let (program_intent_tx, _) = tokio::sync::watch::channel::<Option<uuid::Uuid>>(None);
    let (failover_active_tx, _) = tokio::sync::watch::channel::<bool>(false);
    let (active_schedule_tx, _) = tokio::sync::watch::channel::<Option<uuid::Uuid>>(None);
    let (schedule_nudge_tx, _) = tokio::sync::watch::channel::<u64>(0);
    let (audio_routing_tx, _) = tokio::sync::watch::channel(muxshed_api::state::AudioRouting::default());
    let pipeline = Arc::new(StubPipelineController::new(ws_tx.clone()));

    let config = MuxshedConfig {
        listen_addr: "127.0.0.1:0".to_string(),
        rtmp_port: 1935,
        srt_port_range_start: 9000,
        db_path: PathBuf::from(":memory:"),
        data_dir: PathBuf::from("/tmp/muxshed-test"),
        web_dir: None,
        log_level: "error".to_string(),
        headless: false,
        bootstrap_api_key: None,
    };

    let key = generate_api_key();
    let key_hash = hash_key(&key);
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO api_keys (id, name, key_hash, scopes) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind("test")
        .bind(&key_hash)
        .bind("[\"read\",\"control\",\"admin\"]")
        .execute(&db)
        .await
        .unwrap();

    let state = Arc::new(AppState {
        pipeline,
        config: Arc::new(RwLock::new(config)),
        db,
        egress: EgressManager::new(ws_tx.clone()),
        channel_hls: muxshed_api::channel_hls::ChannelHls::new(),
        ws_tx,
        source_states: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        media_relays: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        sequence_headers: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        source_media_info: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        media_players: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        source_normalizers: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        srt_listeners: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        guest_peers: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        whip_sessions: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        call: Default::default(),
        scene_compositors: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        browser_sources: tokio::sync::RwLock::new(std::collections::HashMap::new()),
        program_tx,
        program_source: program_source_tx,
        program_intent: program_intent_tx,
        failover_active: failover_active_tx,
        active_schedule: active_schedule_tx,
        schedule_nudge: schedule_nudge_tx,
        preview_source: tokio::sync::RwLock::new(None),
        audio_routing: audio_routing_tx,
        system_token: None,
    });

    (build_router(state.clone(), None, false), key, state)
}

fn json_request(method: &str, uri: &str, key: &str, body: Option<&str>) -> Request<Body> {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("X-API-Key", key);

    match body {
        Some(b) => builder
            .header("Content-Type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn response_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
}

// --- Auth tests ---

#[tokio::test]
async fn test_unauthorized_without_key() {
    let (app, _key, _state2) = setup().await;
    let req = Request::builder()
        .uri("/api/v1/status")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_unauthorized_with_bad_key() {
    let (app, _key, _state2) = setup().await;
    let req = json_request("GET", "/api/v1/status", "mxs_invalid_key_here", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_authorized_with_valid_key() {
    let (app, key, _state) = setup().await;
    let req = json_request("GET", "/api/v1/status", &key, None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

// --- Status tests ---

#[tokio::test]
async fn test_status_returns_idle() {
    let (app, key, _state) = setup().await;
    let req = json_request("GET", "/api/v1/status", &key, None);
    let resp = app.oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["pipeline"]["state"], "idle");
}

// --- Source CRUD tests ---

#[tokio::test]
async fn test_source_crud() {
    let (app, key, _state) = setup().await;

    // Create
    let req = json_request(
        "POST",
        "/api/v1/sources",
        &key,
        Some(r#"{"name":"OBS","kind":{"type":"rtmp","stream_key":""}}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    let id = body["id"].as_str().unwrap().to_string();
    assert_eq!(body["name"], "OBS");
    assert!(!body["kind"]["stream_key"].as_str().unwrap().is_empty());

    // List
    let req = json_request("GET", "/api/v1/sources", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body.as_array().unwrap().len(), 1);

    // Get one
    let req = json_request("GET", &format!("/api/v1/sources/{}", id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Update
    let req = json_request(
        "PUT",
        &format!("/api/v1/sources/{}", id),
        &key,
        Some(r#"{"name":"OBS Updated"}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["name"], "OBS Updated");

    // Delete
    let req = json_request("DELETE", &format!("/api/v1/sources/{}", id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify deleted
    let req = json_request("GET", &format!("/api/v1/sources/{}", id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// --- Destination CRUD tests ---

#[tokio::test]
async fn test_destination_crud() {
    let (app, key, _state) = setup().await;

    let req = json_request(
        "POST",
        "/api/v1/destinations",
        &key,
        Some(r#"{"name":"YouTube","kind":{"type":"rtmp","url":"rtmp://a.rtmp.youtube.com/live2","stream_key":"test123"}}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    let id = body["id"].as_str().unwrap().to_string();
    assert_eq!(body["enabled"], true);

    // Disable
    let req = json_request("POST", &format!("/api/v1/destinations/{}/disable", id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Enable
    let req = json_request("POST", &format!("/api/v1/destinations/{}/enable", id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Delete
    let req = json_request("DELETE", &format!("/api/v1/destinations/{}", id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// --- Stream lifecycle tests ---

#[tokio::test]
async fn test_stream_start_requires_destinations() {
    let (app, key, _state) = setup().await;

    let req = json_request("POST", "/api/v1/stream/start", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_stream_lifecycle() {
    let (app, key, state) = setup().await;

    // Create destination
    let req = json_request(
        "POST",
        "/api/v1/destinations",
        &key,
        Some(r#"{"name":"Test","kind":{"type":"rtmp","url":"rtmp://localhost","stream_key":"key"}}"#),
    );
    app.clone().oneshot(req).await.unwrap();

    // Create a source and simulate it being live
    let req = json_request(
        "POST",
        "/api/v1/sources",
        &key,
        Some(r#"{"name":"OBS","kind":{"type":"rtmp","stream_key":"testkey"}}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    let source_id: uuid::Uuid = body["id"].as_str().unwrap().parse().unwrap();

    // Simulate live source with media relay
    {
        let mut states = state.source_states.write().await;
        states.insert(source_id, muxshed_common::SourceState::Live);
    }
    let _ = state.get_or_create_media_relay(source_id).await;

    // Start — egress may fail (no real RTMP server) but pipeline state transitions
    let req = json_request("POST", "/api/v1/stream/start", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    if resp.status() != StatusCode::OK {
        let body = response_json(resp).await;
        panic!("stream start failed: {:?}", body);
    }

    // Wait for stub to transition to live
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    // Status should be live
    let req = json_request("GET", "/api/v1/status", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["pipeline"]["state"], "live");

    // Stop
    let req = json_request("POST", "/api/v1/stream/stop", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    // Status should be idle
    let req = json_request("GET", "/api/v1/status", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["pipeline"]["state"], "idle");
}

// --- Scene CRUD tests ---

#[tokio::test]
async fn test_scene_crud() {
    let (app, key, _state) = setup().await;

    // Create scene
    let req = json_request(
        "POST",
        "/api/v1/scenes",
        &key,
        Some(r#"{"name":"Main"}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    let scene_id = body["id"].as_str().unwrap().to_string();

    // Create source for layer
    let req = json_request(
        "POST",
        "/api/v1/sources",
        &key,
        Some(r#"{"name":"Cam1","kind":{"type":"rtmp","stream_key":""}}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    let source_body = response_json(resp).await;
    let source_id = source_body["id"].as_str().unwrap();

    // Add layer
    let req = json_request(
        "POST",
        &format!("/api/v1/scenes/{}/layers", scene_id),
        &key,
        Some(&format!(r#"{{"source_id":"{}","width":1920,"height":1080}}"#, source_id)),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let layer_body = response_json(resp).await;
    let layer_id = layer_body["id"].as_str().unwrap().to_string();

    // Get scene with layers
    let req = json_request("GET", &format!("/api/v1/scenes/{}", scene_id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["layers"].as_array().unwrap().len(), 1);

    // Delete layer
    let req = json_request(
        "DELETE",
        &format!("/api/v1/scenes/{}/layers/{}", scene_id, layer_id),
        &key,
        None,
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Delete scene
    let req = json_request("DELETE", &format!("/api/v1/scenes/{}", scene_id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// --- Stinger CRUD tests ---

#[tokio::test]
async fn test_stinger_crud() {
    let (app, key, _state) = setup().await;

    let req = json_request(
        "POST",
        "/api/v1/stingers",
        &key,
        Some(r#"{"name":"Wipe","file_path":"/stingers/wipe.webm","opaque_ms":500,"clear_ms":1000,"end_ms":1500}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    let id = body["id"].as_str().unwrap().to_string();

    // Update markers
    let req = json_request(
        "PUT",
        &format!("/api/v1/stingers/{}", id),
        &key,
        Some(r#"{"opaque_ms":600}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["opaque_ms"], 600);

    // Delete
    let req = json_request("DELETE", &format!("/api/v1/stingers/{}", id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// --- Guest tests ---

#[tokio::test]
async fn test_guest_invite() {
    let (app, key, _state) = setup().await;

    let req = json_request(
        "POST",
        "/api/v1/guests/invite",
        &key,
        Some(r#"{"name":"John"}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    let token = body["token"].as_str().unwrap();
    assert!(!token.is_empty());
    assert_eq!(body["url"], format!("/guest/{}", token));

    // List
    let req = json_request("GET", "/api/v1/guests", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body.as_array().unwrap().len(), 1);
}

// --- API Key tests ---

#[tokio::test]
async fn test_key_crud() {
    let (app, key, _state) = setup().await;

    // Create new key
    let req = json_request(
        "POST",
        "/api/v1/keys",
        &key,
        Some(r#"{"name":"StreamDeck","scopes":["read","control"]}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    let new_key = body["key"].as_str().unwrap();
    assert!(new_key.starts_with("mxs_"));
    let new_id = body["id"].as_str().unwrap().to_string();

    // List (should have 2: test + new)
    let req = json_request("GET", "/api/v1/keys", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    assert_eq!(body.as_array().unwrap().len(), 2);

    // Delete new key
    let req = json_request("DELETE", &format!("/api/v1/keys/{}", new_id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// --- Auth login tests ---

#[tokio::test]
async fn test_setup_and_login() {
    let (app, _key, _state2) = setup().await;

    // Setup status should show not needed (test setup already created a key)
    let req = Request::builder()
        .uri("/api/v1/setup/status")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = response_json(resp).await;
    // needs_setup checks users table, which is empty in test setup
    assert_eq!(body["needs_setup"], true);

    // Run setup init
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/setup/init")
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{"instance_name":"Test Studio"}"#))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    assert_eq!(body["username"], "admin");
    assert!(!body["api_key"].as_str().unwrap().is_empty());

    // Login with default credentials
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{"username":"admin","password":"admin"}"#))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    let token = body["token"].as_str().unwrap();
    assert!(!token.is_empty());
    assert_eq!(body["username"], "admin");

    // Use session token to access protected endpoint
    let req = Request::builder()
        .uri("/api/v1/status")
        .header("Authorization", format!("Bearer {}", token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Bad login
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{"username":"admin","password":"wrong"}"#))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Setup init should fail (already done)
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/setup/init")
        .header("Content-Type", "application/json")
        .body(Body::from(r#"{}"#))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// --- Not found tests ---

#[tokio::test]
async fn test_not_found_responses() {
    let (app, key, _state) = setup().await;
    let fake_id = "00000000-0000-0000-0000-000000000000";

    let req = json_request("GET", &format!("/api/v1/sources/{}", fake_id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let req = json_request("DELETE", &format!("/api/v1/destinations/{}", fake_id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let req = json_request("GET", &format!("/api/v1/scenes/{}", fake_id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let req = json_request("GET", &format!("/api/v1/stingers/{}", fake_id), &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// --- Guest tests ---

async fn invite_guest(app: &axum::Router, key: &str, name: &str) -> serde_json::Value {
    let req = json_request(
        "POST",
        "/api/v1/guests/invite",
        key,
        Some(&format!("{{\"name\":\"{}\"}}", name)),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    response_json(resp).await
}

#[tokio::test]
async fn test_guest_invite_and_list() {
    let (app, key, _s) = setup().await;
    let body = invite_guest(&app, &key, "Alex").await;
    assert_eq!(body["name"], "Alex");
    assert_eq!(body["status"], "invited");
    let token = body["token"].as_str().unwrap();
    assert!(!token.is_empty());
    assert_eq!(body["url"], format!("/guest/{}", token));

    let resp = app
        .clone()
        .oneshot(json_request("GET", "/api/v1/guests", &key, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let list = response_json(resp).await;
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "Alex");
    assert_eq!(arr[0]["status"], "invited");
}

#[tokio::test]
async fn test_guest_invite_requires_name() {
    let (app, key, _s) = setup().await;
    let resp = app
        .oneshot(json_request(
            "POST",
            "/api/v1/guests/invite",
            &key,
            Some("{\"name\":\"   \"}"),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_guest_public_info() {
    let (app, key, _s) = setup().await;
    let body = invite_guest(&app, &key, "Sam").await;
    let token = body["token"].as_str().unwrap().to_string();

    // Public — no API key required.
    let req = Request::builder()
        .uri(format!("/api/v1/guest/{}", token))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let info = response_json(resp).await;
    assert_eq!(info["name"], "Sam");
    assert_eq!(info["status"], "invited");
    // The join page receives the configured ICE servers (empty by default; the
    // browser falls back to its own STUN for remote guests).
    assert!(info["ice_servers"].is_array());

    // Unknown token → 404.
    let req = Request::builder()
        .uri("/api/v1/guest/doesnotexist")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_guest_whip_unknown_token() {
    let (app, _key, _s) = setup().await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/guest/nope/whip")
        .body(Body::from("v=0"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_guest_whip_malformed_offer() {
    let (app, key, _s) = setup().await;
    let body = invite_guest(&app, &key, "Jo").await;
    let token = body["token"].as_str().unwrap().to_string();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/guest/{}/whip", token))
        .body(Body::from("v=0"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    // A malformed SDP offer is rejected during negotiation; the ephemeral
    // source is rolled back.
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_webrtc_config_default_and_update() {
    let (app, key, _s) = setup().await;

    // Default config has no ICE servers, so LAN and offline installs have no
    // external dependency. STUN/TURN are opt-in.
    let resp = app
        .clone()
        .oneshot(json_request("GET", "/api/v1/webrtc/config", &key, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cfg = response_json(resp).await;
    assert!(cfg["ice_servers"].as_array().unwrap().is_empty());

    // Add a TURN server and read it back.
    let body = r#"{"ice_servers":[{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:turn.example.com:3478"],"username":"u","credential":"p"}]}"#;
    let resp = app
        .clone()
        .oneshot(json_request("PUT", "/api/v1/webrtc/config", &key, Some(body)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .oneshot(json_request("GET", "/api/v1/webrtc/config", &key, None))
        .await
        .unwrap();
    let cfg = response_json(resp).await;
    let servers = cfg["ice_servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[1]["urls"][0], "turn:turn.example.com:3478");
    assert_eq!(servers[1]["username"], "u");
}

#[tokio::test]
async fn test_guest_delete() {
    let (app, key, _s) = setup().await;
    let body = invite_guest(&app, &key, "Kim").await;
    let id = body["id"].as_str().unwrap().to_string();

    let resp = app
        .clone()
        .oneshot(json_request(
            "DELETE",
            &format!("/api/v1/guests/{}", id),
            &key,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let resp = app
        .oneshot(json_request(
            "DELETE",
            &format!("/api/v1/guests/{}", id),
            &key,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// --- Scene + layer tests ---

async fn make_source(app: &axum::Router, key: &str) -> String {
    let req = json_request(
        "POST",
        "/api/v1/sources",
        key,
        Some(r#"{"name":"S","kind":{"type":"rtmp","stream_key":""}}"#),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    response_json(resp).await["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn test_scene_crud_and_layers() {
    let (app, key, _s) = setup().await;
    let src = make_source(&app, &key).await;

    // create scene with one layer
    let body = format!(
        r#"{{"name":"Main","layers":[{{"source_id":"{}","x":0,"y":0,"width":1920,"height":1080,"z_index":0,"opacity":1.0}}]}}"#,
        src
    );
    let resp = app
        .clone()
        .oneshot(json_request("POST", "/api/v1/scenes", &key, Some(&body)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let scene = response_json(resp).await;
    let sid = scene["id"].as_str().unwrap().to_string();
    assert_eq!(scene["name"], "Main");
    assert_eq!(scene["layers"].as_array().unwrap().len(), 1);

    // list + get
    let resp = app.clone().oneshot(json_request("GET", "/api/v1/scenes", &key, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 1);
    let resp = app.clone().oneshot(json_request("GET", &format!("/api/v1/scenes/{}", sid), &key, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // rename
    let resp = app
        .clone()
        .oneshot(json_request("PUT", &format!("/api/v1/scenes/{}", sid), &key, Some(r#"{"name":"Renamed"}"#)))
        .await
        .unwrap();
    assert_eq!(response_json(resp).await["name"], "Renamed");

    // add a second layer
    let lbody = format!(r#"{{"source_id":"{}","x":1240,"y":700,"width":640,"height":360,"z_index":1,"opacity":1.0}}"#, src);
    let resp = app
        .clone()
        .oneshot(json_request("POST", &format!("/api/v1/scenes/{}/layers", sid), &key, Some(&lbody)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let layer_id = response_json(resp).await["id"].as_str().unwrap().to_string();

    // update + delete the layer
    let resp = app
        .clone()
        .oneshot(json_request("PUT", &format!("/api/v1/scenes/{}/layers/{}", sid, layer_id), &key, Some(r#"{"opacity":0.5}"#)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = app
        .clone()
        .oneshot(json_request("DELETE", &format!("/api/v1/scenes/{}/layers/{}", sid, layer_id), &key, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // delete the scene
    let resp = app.clone().oneshot(json_request("DELETE", &format!("/api/v1/scenes/{}", sid), &key, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = app.oneshot(json_request("GET", &format!("/api/v1/scenes/{}", sid), &key, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_scene_activate_unknown_404() {
    let (app, key, _s) = setup().await;
    let resp = app
        .oneshot(json_request("POST", "/api/v1/scenes/00000000-0000-0000-0000-000000000000/activate", &key, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_scene_activate_no_live_layers_400() {
    let (app, key, _s) = setup().await;
    let src = make_source(&app, &key).await;
    let body = format!(
        r#"{{"name":"X","layers":[{{"source_id":"{}","x":0,"y":0,"width":100,"height":100,"z_index":0,"opacity":1.0}}]}}"#,
        src
    );
    let resp = app.clone().oneshot(json_request("POST", "/api/v1/scenes", &key, Some(&body))).await.unwrap();
    let sid = response_json(resp).await["id"].as_str().unwrap().to_string();
    // source is not live -> compositor can't start -> 400
    let resp = app.oneshot(json_request("POST", &format!("/api/v1/scenes/{}/activate", sid), &key, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_browser_source_create() {
    let (app, key, _s) = setup().await;
    let resp = app
        .clone()
        .oneshot(json_request(
            "POST",
            "/api/v1/sources",
            &key,
            Some(r#"{"name":"Web","kind":{"type":"browser","url":"https://example.com/overlay"}}"#),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    assert_eq!(body["kind"]["type"], "browser");
    assert_eq!(body["kind"]["url"], "https://example.com/overlay");
    let id = body["id"].as_str().unwrap().to_string();
    let resp = app.oneshot(json_request("GET", &format!("/api/v1/sources/{}", id), &key, None)).await.unwrap();
    assert_eq!(response_json(resp).await["kind"]["url"], "https://example.com/overlay");
}

#[tokio::test]
async fn test_schedule_crud_and_timezone() {
    let (app, key, _state) = setup().await;

    // set system timezone
    let req = json_request("PUT", "/api/v1/settings/timezone", &key, Some(r#"{"timezone":"Europe/London"}"#));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // create a valid cron schedule
    let body = r#"{"name":"Nightly","enabled":true,"trigger":{"kind":"cron","expr":"0 20 * * *"},"destination_ids":[],"end_behavior":"stop","items":[{"kind":"vod","ref_id":"00000000-0000-0000-0000-000000000000"}]}"#;
    let req = json_request("POST", "/api/v1/schedules", &key, Some(body));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created = response_json(resp).await;
    assert_eq!(created["name"], "Nightly");
    assert_eq!(created["items"].as_array().unwrap().len(), 1);

    // list
    let req = json_request("GET", "/api/v1/schedules", &key, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let list = response_json(resp).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // reject bad cron
    let bad = r#"{"name":"x","trigger":{"kind":"cron","expr":"nope nope nope"},"destination_ids":[],"items":[]}"#;
    let req = json_request("POST", "/api/v1/schedules", &key, Some(bad));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// --- WHIP ingest tests ---

#[tokio::test]
async fn test_whip_requires_bearer() {
    let (app, _key, _state) = setup().await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/whip")
        .body(Body::from("v=0\r\n"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_whip_rejects_unknown_token() {
    let (app, _key, _state) = setup().await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/whip")
        .header("Authorization", "Bearer nope_not_a_real_token")
        .body(Body::from("v=0\r\n"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_whip_conflict_when_already_live() {
    let (app, _key, state) = setup().await;

    // Insert a persistent web_rtc source with a known token.
    let id = uuid::Uuid::new_v4();
    let token = "whip_test_token_1234";
    let kind = format!(r#"{{"type":"web_rtc","token":"{}"}}"#, token);
    sqlx::query("INSERT INTO sources (id, name, kind) VALUES (?, ?, ?)")
        .bind(id.to_string())
        .bind("WHIP Cam")
        .bind(&kind)
        .execute(&state.db)
        .await
        .unwrap();

    // Mark it already live so publish must return 409 before touching ffmpeg.
    state
        .source_states
        .write()
        .await
        .insert(id, muxshed_common::SourceState::Live);

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/whip")
        .header("Authorization", format!("Bearer {}", token))
        .body(Body::from("v=0\r\n"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_whip_rejects_guest_token() {
    // A guest's ephemeral source uses SourceKind::WebRtc with the guest's token,
    // but /whip must not accept it (guests publish via /guest/{token}/whip). If it
    // did, teardown would run as Persistent and leak the guest row.
    let (app, _key, state) = setup().await;

    let sid = uuid::Uuid::new_v4();
    let token = "guest_token_abcdef12";
    let kind = format!(r#"{{"type":"web_rtc","token":"{}"}}"#, token);
    sqlx::query("INSERT INTO sources (id, name, kind) VALUES (?, ?, ?)")
        .bind(sid.to_string())
        .bind("Bob (guest)")
        .bind(&kind)
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO guests (id, name, token, source_id) VALUES (?, ?, ?, ?)")
        .bind(uuid::Uuid::new_v4().to_string())
        .bind("Bob")
        .bind(token)
        .bind(sid.to_string())
        .execute(&state.db)
        .await
        .unwrap();

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/whip")
        .header("Authorization", format!("Bearer {}", token))
        .body(Body::from("v=0\r\n"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_startup_keeps_whip_sources_removes_guest_orphans() {
    // A persistent WHIP source (web_rtc, no guest link) must survive a restart;
    // a guest-linked ephemeral source (same kind) must be cleaned. This locks in
    // the fix for the startup cleanup that used to delete every web_rtc source.
    let (_app, _key, state) = setup().await;

    let whip = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO sources (id, name, kind) VALUES (?, ?, ?)")
        .bind(whip.to_string())
        .bind("Cam")
        .bind(r#"{"type":"web_rtc","token":"keepme"}"#)
        .execute(&state.db)
        .await
        .unwrap();

    let guest = uuid::Uuid::new_v4();
    let guest_src = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO sources (id, name, kind) VALUES (?, ?, ?)")
        .bind(guest_src.to_string())
        .bind("Bob (guest)")
        .bind(r#"{"type":"web_rtc","token":"guesttok"}"#)
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO guests (id, name, token, source_id) VALUES (?, ?, ?, ?)")
        .bind(guest.to_string())
        .bind("Bob")
        .bind("guesttok")
        .bind(guest_src.to_string())
        .execute(&state.db)
        .await
        .unwrap();

    muxshed_api::startup::cleanup_orphan_guest_sources(&state.db).await;

    let ids: Vec<String> = sqlx::query_as::<_, (String,)>("SELECT id FROM sources")
        .fetch_all(&state.db)
        .await
        .unwrap()
        .into_iter()
        .map(|(i,)| i)
        .collect();
    assert!(ids.contains(&whip.to_string()), "persistent WHIP source must survive restart");
    assert!(!ids.contains(&guest_src.to_string()), "guest ephemeral source must be removed");
}

#[tokio::test]
async fn test_whip_teardown_unknown_session_is_noop() {
    let (app, _key, _state) = setup().await;
    let req = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/whip/{}", uuid::Uuid::new_v4()))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// --- Two-way call tests ---

mod call_client {
    use bytes::Bytes;
    use std::sync::Arc;
    use tokio::sync::mpsc;
    use webrtc::api::interceptor_registry::register_default_interceptors;
    use webrtc::api::media_engine::MediaEngine;
    use webrtc::api::APIBuilder;
    use webrtc::interceptor::registry::Registry;
    use webrtc::peer_connection::configuration::RTCConfiguration;
    use webrtc::peer_connection::RTCPeerConnection;
    use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTPCodecType};
    use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
    use webrtc::rtp_transceiver::RTCRtpTransceiverInit;
    use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
    use webrtc::track::track_local::TrackLocal;

    pub fn vp8() -> RTCRtpCodecCapability {
        RTCRtpCodecCapability {
            mime_type: "video/VP8".to_owned(),
            clock_rate: 90000,
            ..Default::default()
        }
    }

    pub fn opus() -> RTCRtpCodecCapability {
        RTCRtpCodecCapability {
            mime_type: "audio/opus".to_owned(),
            clock_rate: 48000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
            ..Default::default()
        }
    }

    async fn peer() -> Arc<RTCPeerConnection> {
        let mut m = MediaEngine::default();
        m.register_default_codecs().unwrap();
        let registry = register_default_interceptors(Registry::new(), &mut m).unwrap();
        let api = APIBuilder::new()
            .with_media_engine(m)
            .with_interceptor_registry(registry)
            .build();
        Arc::new(api.new_peer_connection(RTCConfiguration::default()).await.unwrap())
    }

    async fn gathered_offer(pc: &Arc<RTCPeerConnection>) -> String {
        let offer = pc.create_offer(None).await.unwrap();
        let mut gather = pc.gathering_complete_promise().await;
        pc.set_local_description(offer).await.unwrap();
        let _ = gather.recv().await;
        pc.local_description().await.unwrap().sdp
    }

    /// A WHEP-style receiver. Yields (kind, payload) for every RTP packet.
    pub async fn receiver() -> (
        Arc<RTCPeerConnection>,
        String,
        mpsc::UnboundedReceiver<(RTPCodecType, Bytes)>,
    ) {
        let pc = peer().await;
        for kind in [RTPCodecType::Audio, RTPCodecType::Video] {
            pc.add_transceiver_from_kind(
                kind,
                Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Recvonly,
                    send_encodings: vec![],
                }),
            )
            .await
            .unwrap();
        }
        let (tx, rx) = mpsc::unbounded_channel();
        pc.on_track(Box::new(move |track, _, _| {
            let tx = tx.clone();
            tokio::spawn(async move {
                while let Ok((p, _)) = track.read_rtp().await {
                    if tx.send((track.kind(), p.payload.clone())).is_err() {
                        break;
                    }
                }
            });
            Box::pin(async {})
        }));
        let offer = gathered_offer(&pc).await;
        (pc, offer, rx)
    }

    /// A publisher sending Opus and VP8 RTP with fixed payloads until dropped.
    pub async fn publisher() -> (Arc<RTCPeerConnection>, String, tokio::task::JoinHandle<()>) {
        let pc = peer().await;
        let audio = Arc::new(TrackLocalStaticRTP::new(opus(), "audio".into(), "pub".into()));
        let video = Arc::new(TrackLocalStaticRTP::new(vp8(), "video".into(), "pub".into()));
        pc.add_track(audio.clone() as Arc<dyn TrackLocal + Send + Sync>).await.unwrap();
        pc.add_track(video.clone() as Arc<dyn TrackLocal + Send + Sync>).await.unwrap();
        let offer = gathered_offer(&pc).await;
        let task = tokio::spawn(async move {
            use webrtc::track::track_local::TrackLocalWriter;
            for (seq, ts) in (0u16..).zip((0u32..).step_by(960)) {
                let mut p = super::rtp_packet(seq, ts, &[0x78, 1, 2, 3]);
                let _ = audio.write_rtp(&p).await;
                p.payload = Bytes::from_static(&[0x10, 0, 0x9d, 1, 0x2a]);
                p.header.marker = true;
                let _ = video.write_rtp(&p).await;
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        });
        (pc, offer, task)
    }
}

fn rtp_packet(seq: u16, ts: u32, payload: &'static [u8]) -> webrtc::rtp::packet::Packet {
    webrtc::rtp::packet::Packet {
        header: webrtc::rtp::header::Header {
            version: 2,
            sequence_number: seq,
            timestamp: ts,
            ssrc: 1234,
            ..Default::default()
        },
        payload: bytes::Bytes::from_static(payload),
    }
}

/// Stand in for a connected guest: publish a feed and push packets into it.
async fn fake_guest_feed(
    state: &Arc<AppState>,
    guest_id: uuid::Uuid,
) -> tokio::task::JoinHandle<()> {
    use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;
    let feed = state
        .call
        .publish(guest_id, "Guest".into(), Some(uuid::Uuid::new_v4()), true)
        .await;
    feed.set_codec(RTPCodecType::Audio, call_client::opus());
    feed.set_codec(RTPCodecType::Video, call_client::vp8());
    tokio::spawn(async move {
        for (seq, ts) in (0u16..).zip((0u32..).step_by(960)) {
            feed.push(RTPCodecType::Audio, &rtp_packet(seq, ts, &[0x78, 9, 9, 9]));
            feed.push(RTPCodecType::Video, &rtp_packet(seq, ts, &[0x10, 0, 0x9d, 1, 0x2a]));
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
}

async fn sdp_post(app: &axum::Router, uri: &str, key: Option<&str>, sdp: String) -> (StatusCode, String) {
    let mut b = Request::builder()
        .method("POST")
        .uri(uri)
        .header("Content-Type", "application/sdp");
    if let Some(k) = key {
        b = b.header("X-API-Key", k);
    }
    let resp = app.clone().oneshot(b.body(Body::from(sdp)).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// Wait for an audio and a video packet; returns the first audio payload.
async fn first_media(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<(webrtc::rtp_transceiver::rtp_codec::RTPCodecType, bytes::Bytes)>,
) -> bytes::Bytes {
    use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;
    let mut audio = None;
    let mut video = false;
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while audio.is_none() || !video {
            let (kind, payload) = rx.recv().await.expect("media channel closed");
            match kind {
                RTPCodecType::Audio => audio = Some(payload),
                _ => video = true,
            }
        }
    })
    .await
    .expect("no media within 15s");
    audio.unwrap()
}

async fn answer(pc: &webrtc::peer_connection::RTCPeerConnection, sdp: String) {
    let a = webrtc::peer_connection::sdp::session_description::RTCSessionDescription::answer(sdp).unwrap();
    pc.set_remote_description(a).await.unwrap();
}

#[tokio::test]
async fn test_call_guest_receives_other_guest_not_self() {
    let (app, key, state) = setup().await;
    let a = invite_guest(&app, &key, "Ana").await;
    let b = invite_guest(&app, &key, "Ben").await;
    let a_id: uuid::Uuid = a["id"].as_str().unwrap().parse().unwrap();
    let b_token = b["token"].as_str().unwrap();
    let a_token = a["token"].as_str().unwrap();
    let _feed = fake_guest_feed(&state, a_id).await;

    // Ben sees Ana in his roster; Ana does not see herself.
    let resp = app.clone().oneshot(Request::builder().uri(format!("/api/v1/guest/{}/call", b_token)).body(Body::empty()).unwrap()).await.unwrap();
    let view = response_json(resp).await;
    assert_eq!(view["participants"].as_array().unwrap().len(), 1);
    assert_eq!(view["participants"][0]["id"], a_id.to_string());
    let resp = app.clone().oneshot(Request::builder().uri(format!("/api/v1/guest/{}/call", a_token)).body(Body::empty()).unwrap()).await.unwrap();
    assert!(response_json(resp).await["participants"].as_array().unwrap().is_empty());

    // Ana cannot subscribe to her own feed (mix-minus).
    let (_pc, offer, _rx) = call_client::receiver().await;
    let (status, _) = sdp_post(&app, &format!("/api/v1/guest/{}/whep/{}", a_token, a_id), None, offer).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Ben gets Ana's audio and video over WebRTC.
    let (pc, offer, mut rx) = call_client::receiver().await;
    let (status, sdp) = sdp_post(&app, &format!("/api/v1/guest/{}/whep/{}", b_token, a_id), None, offer).await;
    assert_eq!(status, StatusCode::CREATED, "{}", sdp);
    answer(&pc, sdp).await;
    assert_eq!(&first_media(&mut rx).await[..], &[0x78, 9, 9, 9]);
    pc.close().await.unwrap();
}

#[tokio::test]
async fn test_call_green_room_hides_guest_and_silences_feed() {
    let (app, key, state) = setup().await;
    let a = invite_guest(&app, &key, "Ana").await;
    let b = invite_guest(&app, &key, "Ben").await;
    let a_id: uuid::Uuid = a["id"].as_str().unwrap().parse().unwrap();
    let _feed = fake_guest_feed(&state, a_id).await;

    let resp = app
        .clone()
        .oneshot(json_request("PUT", &format!("/api/v1/call/guests/{}/on-air", a_id), &key, Some(r#"{"on_air":false}"#)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Other guests can no longer reach Ana.
    let (_pc, offer, _rx) = call_client::receiver().await;
    let (status, _) = sdp_post(&app, &format!("/api/v1/guest/{}/whep/{}", b["token"].as_str().unwrap(), a_id), None, offer).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Her OBS feed keeps video but carries silence.
    let feed_token = a["feed_token"].as_str().unwrap();
    let (pc, offer, mut rx) = call_client::receiver().await;
    let (status, sdp) = sdp_post(&app, &format!("/api/v1/feed/{}/whep", feed_token), None, offer).await;
    assert_eq!(status, StatusCode::CREATED, "{}", sdp);
    answer(&pc, sdp).await;
    assert_eq!(&first_media(&mut rx).await[..], &muxshed_api::call::OPUS_SILENCE);
    pc.close().await.unwrap();

    // The host still hears her.
    let (pc, offer, mut rx) = call_client::receiver().await;
    let (status, sdp) = sdp_post(&app, &format!("/api/v1/call/whep/{}", a_id), Some(&key), offer).await;
    assert_eq!(status, StatusCode::CREATED, "{}", sdp);
    answer(&pc, sdp).await;
    assert_eq!(&first_media(&mut rx).await[..], &[0x78, 9, 9, 9]);
    pc.close().await.unwrap();
}

#[tokio::test]
async fn test_call_host_talkback_and_talk_to() {
    let (app, key, _state) = setup().await;
    let a = invite_guest(&app, &key, "Ana").await;
    let b = invite_guest(&app, &key, "Ben").await;
    let host = muxshed_api::call::HOST_ID;

    // Host joins over WebRTC from the talkback page.
    let (host_pc, offer, _task) = call_client::publisher().await;
    let (status, sdp) = sdp_post(&app, "/api/v1/call/host", Some(&key), offer).await;
    assert_eq!(status, StatusCode::CREATED, "{}", sdp);
    answer(&host_pc, sdp).await;

    // Talk to Ana only: Ben gets the host's video with silent audio.
    let body = format!(r#"{{"guest_id":"{}"}}"#, a["id"].as_str().unwrap());
    let resp = app.clone().oneshot(json_request("PUT", "/api/v1/call/talk-to", &key, Some(&body))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    for (guest, expect) in [(&a, &[0x78u8, 1, 2, 3][..]), (&b, &muxshed_api::call::OPUS_SILENCE[..])] {
        let (pc, offer, mut rx) = call_client::receiver().await;
        let uri = format!("/api/v1/guest/{}/whep/{}", guest["token"].as_str().unwrap(), host);
        let (status, sdp) = sdp_post(&app, &uri, None, offer).await;
        assert_eq!(status, StatusCode::CREATED, "{}", sdp);
        answer(&pc, sdp).await;
        assert_eq!(&first_media(&mut rx).await[..], expect);
        pc.close().await.unwrap();
    }

    // Host shows in the call; leaving removes it.
    let resp = app.clone().oneshot(json_request("GET", "/api/v1/call", &key, None)).await.unwrap();
    assert_eq!(response_json(resp).await["host_joined"], true);
    let resp = app.clone().oneshot(json_request("DELETE", "/api/v1/call/host", &key, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = app.clone().oneshot(json_request("GET", "/api/v1/call", &key, None)).await.unwrap();
    assert_eq!(response_json(resp).await["host_joined"], false);
    host_pc.close().await.unwrap();
}

#[tokio::test]
async fn test_call_feed_requires_valid_token_and_live_guest() {
    let (app, key, _state) = setup().await;
    let a = invite_guest(&app, &key, "Ana").await;
    let (_pc, offer, _rx) = call_client::receiver().await;
    let (status, _) = sdp_post(&app, "/api/v1/feed/nope/whep", None, offer.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Known feed token, guest not connected.
    let uri = format!("/api/v1/feed/{}/whep", a["feed_token"].as_str().unwrap());
    let (status, _) = sdp_post(&app, &uri, None, offer).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Host endpoints need auth.
    let req = Request::builder().method("POST").uri("/api/v1/call/talk-to").body(Body::from("{}")).unwrap();
    assert_eq!(app.oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED);
}
