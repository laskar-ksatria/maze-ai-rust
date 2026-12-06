//! REST: create, start, stop, snapshot, and history of games.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{client_ip, query_param, session_id, user_agent};
use crate::engine::registry::snapshot_from_doc;
use crate::engine::{EndReason, GameHandle, Status, runner};
use crate::error::ApiError;
use crate::maze::{Difficulty, Level, WalkMode, generate_maze};
use crate::state::AppState;
use crate::store::models::{GameDoc, SessionOp};
use crate::util::hash_ip;

#[derive(Debug, Default, Deserialize)]
struct CreateBody {
    level: Option<String>,
    difficulty: Option<String>,
}

pub fn parse_game_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| ApiError::game_not_found())
}

/// `POST /api/games` (body optional: `{"level": "forest", "difficulty": "hard"}`)
/// -> `201` + snapshot. No difficulty = `MAZE_DIFFICULTY`.
pub async fn create(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session = session_id(&headers)?;
    if app.shutting_down.load(Ordering::SeqCst) {
        return Err(ApiError::shutting_down());
    }
    let ip_hash = hash_ip(&app.config.ip_hash_salt, &client_ip(&headers, peer));
    if !app.create_limiter.check(&ip_hash) {
        return Err(ApiError::rate_limited());
    }

    let body: CreateBody = if body.iter().all(u8::is_ascii_whitespace) {
        CreateBody::default()
    } else {
        serde_json::from_slice(&body).map_err(ApiError::invalid_body)?
    };
    let level = app.config.maze_level;
    if let Some(requested) = body.level.as_deref()
        && Level::parse(requested) != Some(level)
    {
        return Err(ApiError::invalid_level(level.as_str()));
    }
    let difficulty = match body.difficulty.as_deref() {
        None => app.config.maze_difficulty,
        Some(d) => Difficulty::parse(d).ok_or_else(ApiError::invalid_difficulty)?,
    };
    if !app.llm_ready() {
        return Err(ApiError::llm_unavailable());
    }

    // "Generate" again replaces this session's map that was never started.
    for old in app.registry.all() {
        if old.session_id == session && old.status() == Status::Ready {
            old.finish(EndReason::Expired);
        }
    }

    let map = generate_maze(level, difficulty, &mut StdRng::from_entropy());
    let handle = GameHandle::new(
        session,
        map,
        app.store.clone(),
        app.config.store_events,
        app.config.llm_mode.as_str(),
        app.config.llm_model.clone(),
    );
    app.registry.insert_checked(handle.clone(), app.config.max_active_games, app.config.max_active_per_session)?;
    handle.persist();
    app.store.session(SessionOp::GameCreated {
        session_id: session.to_string(),
        ip_hash,
        user_agent: user_agent(&headers),
    });
    tracing::info!(game_id = %handle.id, level = level.as_str(), difficulty = difficulty.as_str(), "game created");
    Ok((StatusCode::CREATED, Json(handle.snapshot())))
}

fn owned_game(app: &AppState, id: &str, headers: &HeaderMap) -> Result<std::sync::Arc<GameHandle>, ApiError> {
    let session = session_id(headers)?;
    let id = parse_game_id(id)?;
    let handle = app.registry.get(&id).ok_or_else(ApiError::game_not_found)?;
    if handle.session_id != session {
        return Err(ApiError::not_owner());
    }
    Ok(handle)
}

/// `POST /api/games/{id}/start` -> `202 {"status":"queued"}`. Each model
/// call follows a corridor to the next junction (as in training).
pub async fn start(
    State(app): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    start_with(app, &id, &headers, WalkMode::Corridor)
}

/// `POST /api/games/{id}/start-step` -> `202 {"status":"queued","walk":"cell"}`.
/// For testing: the model decides every single cell, so a straight corridor
/// streams one `thinking`/`thought`/`step`/`move` per cell.
pub async fn start_step(
    State(app): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    start_with(app, &id, &headers, WalkMode::Cell)
}

fn start_with(
    app: AppState,
    id: &str,
    headers: &HeaderMap,
    walk: WalkMode,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let handle = owned_game(&app, id, headers)?;
    if app.shutting_down.load(Ordering::SeqCst) {
        return Err(ApiError::shutting_down());
    }
    if handle.status() != Status::Ready {
        return Err(ApiError::invalid_state(format!(
            "Game berstatus {}, tidak bisa dimulai",
            handle.status().as_str()
        )));
    }
    if !app.llm_ready() {
        return Err(ApiError::llm_unavailable());
    }
    app.registry.start_checked(&handle, walk, app.config.max_active_games, app.config.max_active_per_session)?;
    handle.persist();
    tracing::info!(game_id = %handle.id, walk = walk.as_str(), "game started");
    runner::spawn(app, handle);
    let body = match walk {
        WalkMode::Corridor => json!({ "status": "queued" }),
        WalkMode::Cell => json!({ "status": "queued", "walk": walk }),
    };
    Ok((StatusCode::ACCEPTED, Json(body)))
}

/// `POST /api/games/{id}/stop` (owner only) -> `202 {"status":"stopping"}`.
pub async fn stop(
    State(app): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let handle = owned_game(&app, &id, &headers)?;
    match handle.status() {
        Status::Ready => {
            handle.finish(EndReason::Stopped);
        }
        Status::Queued | Status::Running => handle.request_stop(EndReason::Stopped),
        s => return Err(ApiError::invalid_state(format!("Game sudah selesai ({})", s.as_str()))),
    }
    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "stopping" }))))
}

/// `GET /api/games/{id}`: the latest snapshot, from memory or from Mongo.
pub async fn get_one(State(app): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let id = parse_game_id(&id)?;
    if let Some(handle) = app.registry.get(&id) {
        return Ok(Json(handle.snapshot()));
    }
    match app.store.find_game(&id.to_string()).await {
        Ok(Some(doc)) => Ok(Json(snapshot_from_doc(&doc))),
        Ok(None) => Err(ApiError::game_not_found()),
        Err(e) => {
            tracing::warn!(error = %crate::store::mongo::short(&e), "reading a game from mongo failed");
            Err(ApiError::store_unavailable())
        }
    }
}

/// `GET /api/games?limit=20`: this session's games, newest first.
pub async fn list(
    State(app): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let session = session_id(&headers)?;
    let limit = match query_param(query.as_deref(), "limit") {
        None => 20,
        Some(v) => v
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_query", "limit harus 1 sampai 100"))?,
    };

    let mut games: HashMap<String, Value> = HashMap::new();
    match app.store.list_games(&session.to_string(), limit as i64).await {
        Ok(docs) => {
            for doc in docs {
                games.insert(doc.id.clone(), summary_from_doc(&doc));
            }
        }
        Err(e) => tracing::warn!(error = %crate::store::mongo::short(&e), "listing games from mongo failed"),
    }
    // In-memory games are fresher (and may not be written yet).
    for h in app.registry.all().into_iter().filter(|h| h.session_id == session) {
        games.insert(h.id.to_string(), summary_from_doc(&h.to_doc()));
    }
    let mut list: Vec<Value> = games.into_values().collect();
    list.sort_by(|a, b| b["created_at"].as_str().cmp(&a["created_at"].as_str()));
    list.truncate(limit);
    Ok(Json(json!({ "games": list })))
}

fn summary_from_doc(doc: &GameDoc) -> Value {
    let rfc = |d: &bson::DateTime| d.to_chrono().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    json!({
        "game_id": doc.id,
        "status": doc.status,
        "reason": doc.reason,
        "walk": doc.walk,
        "level": doc.level,
        "difficulty": doc.map.difficulty,
        "shortest_path": doc.map.shortest_path,
        "junctions": doc.map.junctions,
        "stats": {
            "steps": doc.stats.steps,
            "wall_hits": doc.stats.wall_hits,
            "mapped_pct": doc.stats.mapped_pct,
            "game_ms": doc.stats.game_ms,
            "model_calls": doc.stats.model_calls,
            "rounds": doc.stats.rounds,
        },
        "created_at": rfc(&doc.created_at),
        "started_at": doc.started_at.as_ref().map(rfc),
        "ended_at": doc.ended_at.as_ref().map(rfc),
    })
}
