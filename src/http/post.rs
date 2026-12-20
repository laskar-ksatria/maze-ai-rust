//! REST and SSE of Tukang Pos. Everyone watches the same belt; whoever sends a
//! message waits in line for it.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::stream::{follow, last_event_id, sse_response};
use super::{client_ip, require_admin, session_id};
use crate::error::ApiError;
use crate::post::Post;
use crate::post::queue::{Cancelled, NewMessage, Refused};
use crate::post::text::{BadText, check_text, display_name, hash_session};
use crate::state::AppState;
use crate::util::hash_ip;

/// Room for `POST_MAX_CHARS` emoji written as JSON escapes, and for an answer
/// `too_long` instead of a bare 413 when somebody pastes a whole page.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/post", get(snapshot))
        .route("/post/stream", get(stream))
        .route("/post/messages", post(send))
        .route("/post/messages/{id}", axum::routing::delete(cancel))
        .route("/post/admin/clear-queue", post(clear_queue))
        .route("/post/admin/purge", post(purge))
}

fn module(app: &AppState) -> Result<&Arc<Post>, ApiError> {
    app.post.as_ref().ok_or_else(ApiError::post_disabled)
}

/// `GET /api/post`. `{"status": "disabled"}` when the module is off.
async fn snapshot(State(app): State<AppState>) -> Json<Value> {
    Json(match &app.post {
        Some(post) => post.snapshot(),
        None => json!({ "status": "disabled" }),
    })
}

/// `GET /api/post/stream`: a `snapshot`, then every event. With a known
/// `Last-Event-ID` only the missed events follow.
async fn stream(
    State(app): State<AppState>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let post = module(&app)?;
    let seen = last_event_id(&headers, query.as_deref());
    Ok(sse_response(follow(post.clone(), post.watch(), seen)))
}

#[derive(Deserialize)]
struct MessageBody {
    text: String,
    name: Option<String>,
}

/// `POST /api/post/messages` -> `202 {"id", "position", "eta_ms"}`.
async fn send(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let post = module(&app)?;
    let session_hash = hash_session(&session_id(&headers)?);
    if app.shutting_down.load(Ordering::SeqCst) {
        return Err(ApiError::shutting_down());
    }
    let body: MessageBody = serde_json::from_slice(&body).map_err(|_| ApiError::bad_message_body())?;
    let max_chars = post.config.max_chars;
    let text = check_text(&body.text, max_chars).map_err(|e| match e {
        BadText::Control => ApiError::message_bad_text(),
        BadText::Empty => ApiError::message_empty(),
        BadText::TooLong => ApiError::message_too_long(max_chars),
    })?;
    if post.blocklist().matches(&text) {
        return Err(ApiError::message_rejected());
    }
    let name = display_name(body.name.as_deref(), &session_hash, post.blocklist());
    let ip_hash = hash_ip(&app.config.ip_hash_salt, &client_ip(&headers, peer));
    let accepted = post.submit(NewMessage { text, name, session_hash, ip_hash }).map_err(|e| match e {
        Refused::RateLimited { retry_after } => ApiError::message_too_soon(retry_after.as_secs_f64().ceil() as u64),
        Refused::TooManyPending => ApiError::too_many_pending(post.config.queue.max_pending_per_session),
        Refused::Full => ApiError::queue_full(),
    })?;
    Ok((StatusCode::ACCEPTED, Json(accepted)))
}

/// `DELETE /api/post/messages/{id}`: own message, while it waits.
async fn cancel(
    State(app): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let session_hash = hash_session(&session_id(&headers)?);
    match module(&app)?.cancel(&id, &session_hash) {
        Cancelled::Done => Ok(StatusCode::NO_CONTENT),
        Cancelled::AlreadyPicked => Err(ApiError::already_processing()),
        Cancelled::NotFound => Err(ApiError::message_not_found()),
    }
}

/// `POST /api/post/admin/clear-queue` -> `{"cleared": 3}`.
async fn clear_queue(State(app): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let post = admin(&app, &headers)?;
    let cleared = post.clear_queue();
    tracing::info!(cleared, "post queue cleared");
    Ok(Json(json!({ "cleared": cleared })))
}

/// `POST /api/post/admin/purge`: everything shown so far disappears.
async fn purge(State(app): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    admin(&app, &headers)?.purge();
    tracing::info!("post purged");
    Ok(Json(json!({ "status": "purged" })))
}

fn admin<'a>(app: &'a AppState, headers: &HeaderMap) -> Result<&'a Arc<Post>, ApiError> {
    let post = module(app)?;
    require_admin(headers, post.config.admin_key.as_deref())?;
    Ok(post)
}
