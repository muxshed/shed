// Licensed under the GNU Affero General Public License v3.0 — see LICENSE.

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;
use muxshed_common::MuxshedError;

#[derive(Deserialize)]
pub struct CreateGuest {
    pub name: String,
}

#[derive(Serialize)]
pub struct GuestResponse {
    pub id: String,
    pub name: String,
    pub token: String,
    pub url: String,
    /// Token for the guest's OBS feed page (`/feed/{feed_token}`).
    pub feed_token: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Serialize)]
pub struct GuestListItem {
    pub id: String,
    pub name: String,
    pub token: String,
    pub feed_token: String,
    pub status: String,
    pub created_at: String,
}

/// Public, token-scoped info for the guest join page (no auth).
#[derive(Serialize)]
pub struct GuestInfo {
    pub name: String,
    pub status: String,
    /// ICE servers (STUN/TURN) the guest browser should use — matches the peer.
    pub ice_servers: Vec<crate::routes::webrtc_config::IceServer>,
    /// Studio Channel branding (same settings as the public watch page).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_logo_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_accent: Option<String>,
}

// ── Authenticated (operator) ──────────────────────────────────────────────────

pub async fn invite(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateGuest>,
) -> Result<(StatusCode, Json<GuestResponse>), ApiError> {
    if body.name.trim().is_empty() {
        return Err(MuxshedError::BadRequest("guest name is required".to_string()).into());
    }
    let id = Uuid::new_v4();
    let token = generate_token();

    sqlx::query("INSERT INTO guests (id, name, token, feed_token) VALUES (?, ?, ?, ?)")
        .bind(id.to_string())
        .bind(body.name.trim())
        .bind(&token)
        .bind(generate_token())
        .execute(&state.db)
        .await?;

    let row = fetch_row(&state, &id.to_string()).await?;
    Ok((
        StatusCode::CREATED,
        Json(GuestResponse {
            url: format!("/guest/{}", row.token),
            id: row.id,
            name: row.name,
            token: row.token,
            feed_token: row.feed_token,
            status: row.status,
            created_at: row.created_at,
        }),
    ))
}

pub async fn list(State(state): State<Arc<AppState>>) -> Result<Json<Vec<GuestListItem>>, ApiError> {
    let rows = sqlx::query_as::<_, GuestRow>(
        "SELECT id, name, token, feed_token, status, created_at FROM guests ORDER BY created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;

    Ok(Json(
        rows.into_iter()
            .map(|r| GuestListItem {
                id: r.id,
                name: r.name,
                token: r.token,
                feed_token: r.feed_token,
                status: r.status,
                created_at: r.created_at,
            })
            .collect(),
    ))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if let Ok(guest) = Uuid::parse_str(&id) {
        state.call.forget(guest);
    }
    let result = sqlx::query("DELETE FROM guests WHERE id = ?")
        .bind(&id)
        .execute(&state.db)
        .await?;

    if result.rows_affected() == 0 {
        return Err(MuxshedError::NotFound(format!("guest {}", id)).into());
    }

    Ok(StatusCode::NO_CONTENT)
}

// ── Public (guest, by token) ──────────────────────────────────────────────────

/// Validate a guest link and return its name + status for the join page.
pub async fn public_info(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Result<Json<GuestInfo>, ApiError> {
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT name, status FROM guests WHERE token = ?",
    )
    .bind(&token)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| MuxshedError::NotFound("guest link not found".to_string()))?;

    let ice_servers = crate::routes::webrtc_config::load(&state).await.ice_servers;

    // Channel branding is optional — guest join still works if the channel row is absent.
    // Only exposed for a public channel: the logo URL embeds the channel token, so a
    // disabled or password-locked channel must not leak it (or its title) to guests.
    let channel = sqlx::query_as::<_, (String, Option<String>, Option<String>, String)>(
        "SELECT title, logo_path, accent, token FROM channel \
         WHERE id = 1 AND enabled != 0 AND password_hash IS NULL",
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();

    let (channel_title, channel_logo_url, channel_accent) = match channel {
        Some((title, logo_path, accent, channel_token)) => {
            let logo = logo_path.map(|_| format!("/api/v1/public/channel/{}/logo", channel_token));
            let title = if title.trim().is_empty() {
                None
            } else {
                Some(title)
            };
            (title, logo, accent)
        }
        None => (None, None, None),
    };

    Ok(Json(GuestInfo {
        name: row.0,
        status: row.1,
        ice_servers,
        channel_title,
        channel_logo_url,
        channel_accent,
    }))
}

/// WHIP endpoint — a guest publishes their camera/mic here over WebRTC.
///
/// Creates an ephemeral `web_rtc` Source for the guest, terminates the peer, and
/// bridges the guest's RTP into the media relay via FFmpeg (see
/// `crate::guest_webrtc`). Returns the SDP answer per the WHIP spec. The live
/// media path is verifiable only against a real browser; see `docs/guests-webrtc.md`.
pub async fn whip(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    offer: String,
) -> Response {
    let guest = sqlx::query_as::<_, (String, String)>("SELECT id, name FROM guests WHERE token = ?")
        .bind(&token)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten();

    let Some((guest_id, name)) = guest else {
        return (StatusCode::NOT_FOUND, "guest link not found").into_response();
    };
    let Ok(guest_id) = Uuid::parse_str(&guest_id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "bad guest id").into_response();
    };

    // Ephemeral source row so the guest appears in the switcher while connected.
    let source_id = Uuid::new_v4();
    let kind = muxshed_common::SourceKind::WebRtc {
        token: token.clone(),
    };
    let kind_json = match serde_json::to_string(&kind) {
        Ok(j) => j,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    if sqlx::query("INSERT INTO sources (id, name, kind) VALUES (?, ?, ?)")
        .bind(source_id.to_string())
        .bind(format!("{} (guest)", name))
        .bind(&kind_json)
        .execute(&state.db)
        .await
        .is_err()
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, "could not create source").into_response();
    }

    let _ = sqlx::query("UPDATE guests SET status = 'connecting', source_id = ? WHERE token = ?")
        .bind(source_id.to_string())
        .bind(&token)
        .execute(&state.db)
        .await;

    let has_video = crate::call::offer_has_video(&offer);
    let feed = state
        .call
        .publish(guest_id, name, Some(source_id), has_video)
        .await;

    match crate::guest_webrtc::start_guest_ingest(state.clone(), source_id, offer, feed).await {
        Ok(answer) => Response::builder()
            .status(StatusCode::CREATED)
            .header(header::CONTENT_TYPE, "application/sdp")
            .header(header::LOCATION, format!("/api/v1/guest/{}/whip", token))
            .body(axum::body::Body::from(answer))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(e) => {
            tracing::warn!("guest ingest failed for {}: {}", source_id, e);
            crate::guest_webrtc::stop_guest_ingest(&state, &source_id).await;
            (StatusCode::BAD_REQUEST, format!("could not start ingest: {}", e)).into_response()
        }
    }
}

fn generate_token() -> String {
    use rand::RngExt;
    let mut rng = rand::rng();
    (0..32)
        .map(|_| {
            let idx = rng.random_range(0..36u8);
            if idx < 10 {
                (b'0' + idx) as char
            } else {
                (b'a' + idx - 10) as char
            }
        })
        .collect()
}

async fn fetch_row(state: &AppState, id: &str) -> Result<GuestRow, ApiError> {
    let row = sqlx::query_as::<_, GuestRow>(
        "SELECT id, name, token, feed_token, status, created_at FROM guests WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    Ok(row)
}

#[derive(sqlx::FromRow)]
struct GuestRow {
    id: String,
    name: String,
    token: String,
    feed_token: String,
    status: String,
    created_at: String,
}
