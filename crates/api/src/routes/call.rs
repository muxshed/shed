// Licensed under the GNU Affero General Public License v3.0 — see LICENSE.

//! Two-way guest call endpoints. Subscriptions are WHEP style: POST an SDP
//! offer, get a 201 with the answer and a `Location` to DELETE when done.
//! Guests are scoped by their join token, OBS feeds by the guest's feed token,
//! and the host side sits behind normal auth.

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use crate::call::{self, CallError, Participant, Viewer};
use crate::error::ApiError;
use crate::routes::webrtc_config::IceServer;
use crate::state::AppState;
use muxshed_common::MuxshedError;

#[derive(Serialize)]
pub struct GuestCallView {
    /// This guest's participant id.
    pub id: Uuid,
    pub on_air: bool,
    /// Whether the host is talking to this guest only.
    pub private: bool,
    pub participants: Vec<Participant>,
}

#[derive(Serialize)]
pub struct HostCallView {
    pub host_joined: bool,
    pub talk_to: Option<Uuid>,
    pub participants: Vec<Participant>,
}

#[derive(Serialize)]
pub struct FeedInfo {
    pub name: String,
    pub ice_servers: Vec<IceServer>,
}

#[derive(Deserialize)]
pub struct OnAir {
    pub on_air: bool,
}

#[derive(Deserialize)]
pub struct TalkTo {
    pub guest_id: Option<Uuid>,
}

fn sdp_created(answer: String, location: String) -> Response {
    Response::builder()
        .status(StatusCode::CREATED)
        .header(header::CONTENT_TYPE, "application/sdp")
        .header(header::LOCATION, location)
        .body(axum::body::Body::from(answer))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn subscribe_response(
    state: Arc<AppState>,
    viewer: Viewer,
    publisher: Uuid,
    offer: String,
) -> Response {
    match call::subscribe(state, viewer, publisher, offer).await {
        Ok((session, answer)) => sdp_created(answer, format!("/api/v1/whep/{}", session)),
        Err(CallError::NotFound) => (StatusCode::NOT_FOUND, "feed is not live").into_response(),
        Err(CallError::Forbidden) => (StatusCode::FORBIDDEN, "not available").into_response(),
        Err(CallError::Failed(e)) => {
            tracing::warn!("call subscribe to {} failed: {}", publisher, e);
            (StatusCode::BAD_REQUEST, e).into_response()
        }
    }
}

async fn guest_id_for_token(state: &AppState, token: &str) -> Option<Uuid> {
    let (id,) = sqlx::query_as::<_, (String,)>("SELECT id FROM guests WHERE token = ?")
        .bind(token)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()?;
    Uuid::parse_str(&id).ok()
}

// ── Public (guest, by join token) ─────────────────────────────────────────────

/// Who this guest can see and hear right now.
pub async fn guest_view(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Result<Json<GuestCallView>, ApiError> {
    let id = guest_id_for_token(&state, &token)
        .await
        .ok_or_else(|| MuxshedError::NotFound("guest link not found".to_string()))?;
    let room = state.call.room();
    Ok(Json(GuestCallView {
        id,
        on_air: room.on_air(id),
        private: room.talk_to() == Some(id),
        participants: state.call.participants(Viewer::Guest(id)).await,
    }))
}

/// A guest subscribes to another participant's feed.
pub async fn guest_whep(
    State(state): State<Arc<AppState>>,
    Path((token, participant)): Path<(String, Uuid)>,
    offer: String,
) -> Response {
    let Some(id) = guest_id_for_token(&state, &token).await else {
        return (StatusCode::NOT_FOUND, "guest link not found").into_response();
    };
    subscribe_response(state, Viewer::Guest(id), participant, offer).await
}

// ── Public (OBS feed, by feed token) ──────────────────────────────────────────

async fn guest_for_feed_token(state: &AppState, token: &str) -> Option<(Uuid, String)> {
    let (id, name) = sqlx::query_as::<_, (String, String)>(
        "SELECT id, name FROM guests WHERE feed_token = ?",
    )
    .bind(token)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()?;
    Some((Uuid::parse_str(&id).ok()?, name))
}

pub async fn feed_info(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Result<Json<FeedInfo>, ApiError> {
    let (_, name) = guest_for_feed_token(&state, &token)
        .await
        .ok_or_else(|| MuxshedError::NotFound("feed not found".to_string()))?;
    let ice_servers = crate::routes::webrtc_config::load(&state).await.ice_servers;
    Ok(Json(FeedInfo { name, ice_servers }))
}

/// WHEP endpoint for one guest's audio and video, for OBS or any WHEP player.
pub async fn feed_whep(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    offer: String,
) -> Response {
    let Some((id, _)) = guest_for_feed_token(&state, &token).await else {
        return (StatusCode::NOT_FOUND, "feed not found").into_response();
    };
    subscribe_response(state, Viewer::Output, id, offer).await
}

/// WHEP teardown. The session id is unguessable and scoped to one subscriber.
pub async fn whep_teardown(
    State(state): State<Arc<AppState>>,
    Path(session): Path<Uuid>,
) -> StatusCode {
    if state.call.close_session(&session).await {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

// ── Authenticated (host) ──────────────────────────────────────────────────────

pub async fn host_view(State(state): State<Arc<AppState>>) -> Json<HostCallView> {
    Json(HostCallView {
        host_joined: state.call.feed(&call::HOST_ID).await.is_some(),
        talk_to: state.call.room().talk_to(),
        participants: state.call.participants(Viewer::Host).await,
    })
}

/// The host joins the call from the talkback page. Body is the SDP offer.
pub async fn host_join(State(state): State<Arc<AppState>>, offer: String) -> Response {
    match call::publish_host(state, "Host".to_string(), offer).await {
        Ok(answer) => sdp_created(answer, "/api/v1/call/host".to_string()),
        Err(e) => {
            tracing::warn!("host talkback failed: {}", e);
            (StatusCode::BAD_REQUEST, e).into_response()
        }
    }
}

pub async fn host_leave(State(state): State<Arc<AppState>>) -> StatusCode {
    call::leave_host(&state).await;
    StatusCode::NO_CONTENT
}

/// The host subscribes to a guest's feed.
pub async fn host_whep(
    State(state): State<Arc<AppState>>,
    Path(participant): Path<Uuid>,
    offer: String,
) -> Response {
    subscribe_response(state, Viewer::Host, participant, offer).await
}

/// Move a guest between the stage and the green room.
pub async fn set_on_air(
    State(state): State<Arc<AppState>>,
    Path(guest): Path<Uuid>,
    Json(body): Json<OnAir>,
) -> StatusCode {
    state.call.set_on_air(guest, body.on_air);
    StatusCode::NO_CONTENT
}

/// Talk to one guest privately, or to everyone with `guest_id: null`.
pub async fn set_talk_to(
    State(state): State<Arc<AppState>>,
    Json(body): Json<TalkTo>,
) -> StatusCode {
    state.call.set_talk_to(body.guest_id);
    StatusCode::NO_CONTENT
}
