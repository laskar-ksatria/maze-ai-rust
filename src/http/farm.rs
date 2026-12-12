//! REST and SSE of the farm. The server simulates; the frontend only draws
//! what the stream says.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::{ConnectInfo, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::response::sse::Event;
use futures_util::stream::{self, Stream};
use serde_json::{Value, json};

use super::stream::{SseItem, last_event_id, sse_response, to_sse};
use super::{client_ip, session_id};
use crate::config::FarmMode;
use crate::engine::farm_registry::{CatchUp, FarmStop, FarmViewer, MAIN};
use crate::engine::{FarmHandle, FarmModule, farm_runner};
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::{constant_time_eq, hash_ip};

fn module(app: &AppState) -> Result<&FarmModule, ApiError> {
    app.farm.as_ref().ok_or_else(ApiError::farm_disabled)
}

fn find(app: &AppState, id: &str) -> Result<Arc<FarmHandle>, ApiError> {
    module(app)?.get(id).ok_or_else(|| {
        // The shared farm is read from Mongo first, which can take a moment.
        let starting = id == MAIN && app.config.farm.mode == FarmMode::Shared;
        if starting { ApiError::farm_starting() } else { ApiError::farm_not_found() }
    })
}

/// A farm of the session that asks.
fn owned(app: &AppState, id: &str, headers: &HeaderMap) -> Result<Arc<FarmHandle>, ApiError> {
    let session = session_id(headers)?;
    let farm = find(app, id)?;
    if farm.owner != Some(session) {
        return Err(ApiError::farm_not_owner());
    }
    Ok(farm)
}

/// `GET /api/farms` -> `{"mode": "shared", "farms": [...]}`: the shared farm,
/// or the farm of this session.
pub async fn list(State(app): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let module = module(&app)?;
    let farm = match app.config.farm.mode {
        FarmMode::Shared => module.get(MAIN),
        FarmMode::PerSession => module.of_session(session_id(&headers)?),
    };
    let farms: Vec<Value> = farm.iter().map(|f| f.info()).collect();
    Ok(Json(json!({ "mode": app.config.farm.mode.as_str(), "farms": farms })))
}

/// `POST /api/farms` (`per_session` only) -> `201` + snapshot.
pub async fn create(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let module = module(&app)?;
    let session = session_id(&headers)?;
    if app.config.farm.mode == FarmMode::Shared {
        return Err(ApiError::invalid_state(format!("Server memakai satu kebun bersama: {MAIN}")));
    }
    if app.shutting_down.load(Ordering::SeqCst) {
        return Err(ApiError::shutting_down());
    }
    if !app.create_limiter.check(&hash_ip(&app.config.ip_hash_salt, &client_ip(&headers, peer))) {
        return Err(ApiError::rate_limited());
    }
    let farm = FarmHandle::for_session(session, app.store.clone());
    module.insert_for_session(farm.clone(), app.config.farm.max_instances)?;
    farm.save();
    let snapshot = farm.snapshot();
    farm_runner::spawn(&app, farm);
    Ok((StatusCode::CREATED, Json(snapshot)))
}

pub async fn get_one(State(app): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    Ok(Json(find(&app, &id)?.snapshot()))
}

/// `POST /api/farms/{id}/stop` (`per_session`, owner only).
pub async fn stop(
    State(app): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if app.config.farm.mode == FarmMode::Shared {
        return Err(ApiError::invalid_state("Kebun bersama tidak bisa dihentikan"));
    }
    owned(&app, &id, &headers)?.request_stop(FarmStop::Stopped);
    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "stopping" }))))
}

/// `POST /api/farms/{id}/reset` -> snapshot of a new farm with the same id.
/// The shared farm needs `X-Admin-Key`; without `ADMIN_KEY` it is never reset.
pub async fn reset(
    State(app): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let farm = match app.config.farm.mode {
        FarmMode::PerSession => owned(&app, &id, &headers)?,
        FarmMode::Shared => {
            let given = headers.get("x-admin-key").map(|v| v.as_bytes()).unwrap_or_default();
            let admin = app.config.farm.admin_key.as_deref();
            if !admin.is_some_and(|key| constant_time_eq(key.as_bytes(), given)) {
                return Err(ApiError::admin_only());
            }
            find(&app, &id)?
        }
    };
    tracing::info!(farm_id = %farm.id, "farm reset");
    Ok(Json(farm.reset()))
}

/// `GET /api/farms/{id}/stream`. Every event has an id.
///
/// - A new viewer gets a `snapshot` first, then every event.
/// - With a known `Last-Event-ID` only the missed events follow. When some of
///   them are gone (too old, or from before a restart), a new `snapshot` comes
///   instead. So every `snapshot` replaces everything the viewer knows.
pub async fn stream(
    State(app): State<AppState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let farm = find(&app, &id)?;
    let seen = last_event_id(&headers, query.as_deref());
    Ok(sse_response(live(farm, seen)))
}

struct Viewing {
    farm: Arc<FarmHandle>,
    seen: Option<u64>,
    pending: VecDeque<Event>,
    _viewer: FarmViewer,
}

fn live(farm: Arc<FarmHandle>, seen: Option<u64>) -> impl Stream<Item = SseItem> + Send {
    let viewer = farm.watch();
    let state = Viewing { farm, seen, pending: VecDeque::new(), _viewer: viewer };
    stream::unfold(state, |mut v| async move {
        loop {
            if let Some(event) = v.pending.pop_front() {
                return Some((Ok(event), v));
            }
            let farm = v.farm.clone();
            let notified = farm.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (news, over) = farm.catch_up(v.seen);
            match news {
                CatchUp::Snapshot(snapshot, seq) => {
                    v.seen = Some(seq);
                    let event = Event::default().id(seq.to_string()).event("snapshot").data(snapshot.to_string());
                    v.pending.push_back(event);
                }
                CatchUp::Events(events) => {
                    if let Some(last) = events.last() {
                        v.seen = Some(last.seq);
                        v.pending.extend(events.iter().map(|e| to_sse(e)));
                    } else if over {
                        return None;
                    } else {
                        notified.await;
                    }
                }
            }
        }
    })
}
