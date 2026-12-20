//! `GET /api/games/{id}/stream`: live events over SSE.
//!
//! - First event on every connection: `snapshot` (no `id`, so it does not
//!   move the browser's `Last-Event-ID`). Its `seq` is the last event it reflects.
//! - With `Last-Event-ID` (header, or `?last_event_id=` for a new
//!   `EventSource`), the buffered events after that id follow; without it,
//!   only new events. `last_event_id=0` replays the whole game.
//! - The stream closes after `end`. Games no longer in memory are replayed
//!   from Mongo (`STORE_EVENTS=true`), otherwise `snapshot` + `end` only.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, Stream, StreamExt};
use serde_json::{Value, json};

use super::games::parse_game_id;
use super::query_param;
use crate::engine::events::{CatchUp, Feed, GameEvent};
use crate::engine::registry::{GameHandle, WatchGuard, snapshot_from_doc};
use crate::error::ApiError;
use crate::state::AppState;

const PING_EVERY: Duration = Duration::from_secs(15);

pub(super) type SseItem = Result<Event, Infallible>;

pub async fn stream(
    State(app): State<AppState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let id = parse_game_id(&id)?;
    let last_id = last_event_id(&headers, query.as_deref());

    match app.registry.get(&id) {
        Some(handle) => Ok(sse_response(live(handle, last_id))),
        None => {
            let events = replay(&app, &id.to_string(), last_id).await?;
            Ok(sse_response(stream::iter(events.into_iter().map(Ok))))
        }
    }
}

/// The last event a reconnecting viewer saw: the `Last-Event-ID` header, or
/// `?last_event_id=` for a new `EventSource`.
pub(super) fn last_event_id(headers: &HeaderMap, query: Option<&str>) -> Option<u64> {
    let header = headers.get("last-event-id").and_then(|v| v.to_str().ok());
    header.or_else(|| query_param(query, "last_event_id")).and_then(|v| v.trim().parse().ok())
}

pub(super) fn sse_response(events: impl Stream<Item = SseItem> + Send + 'static) -> Response {
    let keep_alive = KeepAlive::new().interval(PING_EVERY).text("ping");
    let mut res = Sse::new(events).keep_alive(keep_alive).into_response();
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    // Tells nginx not to buffer this response.
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    res
}

fn snapshot_event(snapshot: &Value) -> Event {
    Event::default().event("snapshot").data(snapshot.to_string())
}

pub(super) fn to_sse(e: &GameEvent) -> Event {
    Event::default().id(e.seq.to_string()).event(e.kind).data(&e.json)
}

struct Live {
    handle: Arc<GameHandle>,
    cursor: u64,
    pending: VecDeque<Arc<GameEvent>>,
    _watch: WatchGuard,
}

fn live(handle: Arc<GameHandle>, last_id: Option<u64>) -> impl Stream<Item = SseItem> + Send {
    let watch = handle.watch();
    let snapshot = handle.snapshot();
    let cursor = last_id.unwrap_or_else(|| snapshot["seq"].as_u64().unwrap_or(0));
    let first = stream::once(async move { Ok(snapshot_event(&snapshot)) });

    let state = Live { handle, cursor, pending: VecDeque::new(), _watch: watch };
    let rest = stream::unfold(state, |mut st| async move {
        loop {
            if let Some(e) = st.pending.pop_front() {
                let event = to_sse(&e);
                return Some((Ok(event), st));
            }
            let handle = st.handle.clone();
            let notified = handle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (batch, closed) = handle.events_after(st.cursor);
            if let Some(last) = batch.last() {
                st.cursor = last.seq;
                st.pending.extend(batch);
                continue;
            }
            if closed {
                return None;
            }
            notified.await;
        }
    });
    first.chain(rest)
}

struct Following<F, V> {
    feed: Arc<F>,
    seen: Option<u64>,
    pending: VecDeque<Event>,
    _viewer: V,
}

/// Follows a feed until it closes (the farm, the post). Every event has an id,
/// also a `snapshot`, and every `snapshot` replaces everything the viewer
/// knows. `viewer` is kept as long as the stream is open.
pub(super) fn follow<F: Feed, V: Send + 'static>(
    feed: Arc<F>,
    viewer: V,
    seen: Option<u64>,
) -> impl Stream<Item = SseItem> + Send {
    let state = Following { feed, seen, pending: VecDeque::new(), _viewer: viewer };
    stream::unfold(state, |mut v| async move {
        loop {
            if let Some(event) = v.pending.pop_front() {
                return Some((Ok(event), v));
            }
            let feed = v.feed.clone();
            let notified = feed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (news, over) = feed.catch_up(v.seen);
            match news {
                CatchUp::Snapshot(snapshot, seq) => {
                    v.seen = Some(seq);
                    v.pending.push_back(snapshot_event(&snapshot).id(seq.to_string()));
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

/// A game that already left memory, served from Mongo.
async fn replay(app: &AppState, id: &str, last_id: Option<u64>) -> Result<Vec<Event>, ApiError> {
    let unavailable = |e: mongodb::error::Error| {
        tracing::warn!(error = %crate::store::mongo::short(&e), "replay from mongo failed");
        ApiError::store_unavailable()
    };
    let doc = app.store.find_game(id).await.map_err(unavailable)?.ok_or_else(ApiError::game_not_found)?;
    let snapshot = snapshot_from_doc(&doc);

    let mut events: Vec<Event> = Vec::new();
    if app.config.store_events {
        let after = last_id.unwrap_or(0) as i64;
        for e in app.store.load_events(id, after).await.map_err(unavailable)? {
            let data = e.data.into_relaxed_extjson();
            events.push(Event::default().id(e.seq.to_string()).event(e.kind).data(data.to_string()));
        }
    }
    if events.is_empty() && last_id.is_none_or(|l| (l as i64) < doc.last_seq) {
        let end = json!({
            "reason": doc.reason,
            "stats": snapshot["stats"],
            "duration_ms": match (doc.started_at, doc.ended_at) {
                (Some(s), Some(e)) => (e.timestamp_millis() - s.timestamp_millis()).max(0),
                _ => 0,
            },
        });
        let mut event = Event::default().event("end").data(end.to_string());
        if doc.last_seq > 0 {
            event = event.id(doc.last_seq.to_string());
        }
        events.push(event);
    }
    events.insert(0, snapshot_event(&snapshot));
    Ok(events)
}
