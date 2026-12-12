//! In-memory games: each `GameHandle` holds the live state, the event buffer
//! and the stop signal. The registry is the only place live games are found.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use uuid::Uuid;

use super::events::{EventLog, GameEvent};
use crate::error::ApiError;
use crate::maze::{MazeGame, MazeMap, WalkMode};
use crate::store::Store;
use crate::store::models::{EventDoc, GameDoc, LlmDoc, MapDoc, SessionOp, StateDoc, StatsDoc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ready,
    Queued,
    Running,
    Ended,
    Expired,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ready => "ready",
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Ended => "ended",
            Status::Expired => "expired",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Status::Ready | Status::Queued | Status::Running)
    }

    pub fn is_over(self) -> bool {
        matches!(self, Status::Ended | Status::Expired)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Exit,
    Stopped,
    Limit,
    Expired,
    Interrupted,
}

impl EndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            EndReason::Exit => "exit",
            EndReason::Stopped => "stopped",
            EndReason::Limit => "limit",
            EndReason::Expired => "expired",
            EndReason::Interrupted => "interrupted",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LlmStats {
    pub latency_total_ms: u64,
    pub latency_count: u64,
    pub format_fallbacks: u32,
    pub guard_refusals: u32,
    pub overrides: u32,
    pub teacher_fallbacks: u32,
}

impl LlmStats {
    pub fn avg_latency_ms(&self) -> u64 {
        self.latency_total_ms.checked_div(self.latency_count).unwrap_or(0)
    }
}

/// Everything about a game that changes while it plays.
pub struct GameState {
    pub status: Status,
    pub reason: Option<EndReason>,
    pub game: MazeGame,
    /// How far one model call walks; chosen at start.
    pub walk: WalkMode,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub model_calls: u32,
    pub rounds: u32,
    pub llm: LlmStats,
}

pub struct GameHandle {
    pub id: Uuid,
    pub session_id: Uuid,
    pub created_at: DateTime<Utc>,
    created: Instant,
    state: Mutex<GameState>,
    log: Mutex<EventLog>,
    notify: Notify,
    watchers: AtomicUsize,
    /// Since when nobody watches the stream (`None` while someone does).
    unwatched_since: Mutex<Option<Instant>>,
    ended: Mutex<Option<Instant>>,
    stop_tx: watch::Sender<Option<EndReason>>,
    store: Store,
    store_events: bool,
    llm_mode: &'static str,
    llm_model: String,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl GameHandle {
    pub fn new(
        session_id: Uuid,
        map: MazeMap,
        store: Store,
        store_events: bool,
        llm_mode: &'static str,
        llm_model: String,
    ) -> Arc<GameHandle> {
        let (stop_tx, _) = watch::channel(None);
        Arc::new(GameHandle {
            id: Uuid::new_v4(),
            session_id,
            created_at: Utc::now(),
            created: Instant::now(),
            state: Mutex::new(GameState {
                status: Status::Ready,
                reason: None,
                game: MazeGame::new(map),
                walk: WalkMode::Corridor,
                started_at: None,
                ended_at: None,
                model_calls: 0,
                rounds: 0,
                llm: LlmStats::default(),
            }),
            log: Mutex::new(EventLog::default()),
            notify: Notify::new(),
            watchers: AtomicUsize::new(0),
            unwatched_since: Mutex::new(Some(Instant::now())),
            ended: Mutex::new(None),
            stop_tx,
            store,
            store_events,
            llm_mode,
            llm_model,
        })
    }

    /// Short access to the live state. Never hold it across an `.await`.
    pub fn with_state<R>(&self, f: impl FnOnce(&mut GameState) -> R) -> R {
        f(&mut lock(&self.state))
    }

    pub fn status(&self) -> Status {
        lock(&self.state).status
    }

    pub fn age(&self) -> Duration {
        self.created.elapsed()
    }

    // ----- events -----

    /// Numbers, buffers, broadcasts and (optionally) stores one event.
    /// Returns its number, or 0 when the stream is already closed.
    pub fn emit(&self, kind: &'static str, data: Value) -> u64 {
        let Some(event) = lock(&self.log).push(kind, data) else { return 0 };
        self.notify.notify_waiters();
        if self.store_events {
            self.store.save_event(EventDoc {
                game_id: self.id.to_string(),
                seq: event.seq as i64,
                kind: kind.to_string(),
                data: bson::to_bson(&event.data).unwrap_or(bson::Bson::Null),
                ts: bson::DateTime::from_chrono(event.ts),
            });
        }
        event.seq
    }

    /// Buffered events after `seq`, and whether the stream is closed.
    pub fn events_after(&self, seq: u64) -> (Vec<Arc<GameEvent>>, bool) {
        let log = lock(&self.log);
        (log.after(seq), log.is_closed())
    }

    pub fn last_seq(&self) -> u64 {
        lock(&self.log).last_seq()
    }

    /// Wakes up when a new event arrives or the stream closes. Enable it
    /// before reading `events_after` so nothing slips between the two.
    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }

    // ----- viewers -----

    pub fn watch(self: &Arc<Self>) -> WatchGuard {
        self.watchers.fetch_add(1, Ordering::SeqCst);
        *lock(&self.unwatched_since) = None;
        WatchGuard { handle: self.clone() }
    }

    pub fn watchers(&self) -> usize {
        self.watchers.load(Ordering::SeqCst)
    }

    /// How long nobody has been watching (`None` while someone is).
    pub fn unwatched_for(&self) -> Option<Duration> {
        lock(&self.unwatched_since).map(|t| t.elapsed())
    }

    /// Restarts the "nobody watching" clock (when the game starts).
    pub fn reset_unwatched_clock(&self) {
        let mut since = lock(&self.unwatched_since);
        if since.is_some() {
            *since = Some(Instant::now());
        }
    }

    // ----- stop and end -----

    pub fn stop_rx(&self) -> watch::Receiver<Option<EndReason>> {
        self.stop_tx.subscribe()
    }

    /// Asks the game loop to stop; the first reason wins.
    pub fn request_stop(&self, reason: EndReason) {
        self.stop_tx.send_if_modified(|current| {
            if current.is_none() {
                *current = Some(reason);
                true
            } else {
                false
            }
        });
    }

    /// Time since the game ended, `None` while it is not over.
    pub fn ended_for(&self) -> Option<Duration> {
        lock(&self.ended).map(|t| t.elapsed())
    }

    /// Ends the game once: sends `end`, stores the game, closes the stream.
    /// Returns false when it was already over.
    pub fn finish(&self, reason: EndReason) -> bool {
        let end = self.with_state(|s| {
            if s.status.is_over() {
                return None;
            }
            let now = Utc::now();
            s.status = if reason == EndReason::Expired { Status::Expired } else { Status::Ended };
            s.reason = Some(reason);
            s.ended_at = Some(now);
            let duration_ms = s.started_at.map(|t| (now - t).num_milliseconds().max(0)).unwrap_or(0);
            Some(json!({ "reason": reason.as_str(), "stats": stats_json(s), "duration_ms": duration_ms }))
        });
        let Some(end) = end else { return false };

        *lock(&self.ended) = Some(Instant::now());
        self.request_stop(reason);
        self.emit("end", end);
        self.persist();
        if reason == EndReason::Exit {
            self.store.session(SessionOp::GameExited { session_id: self.session_id.to_string() });
        }
        lock(&self.log).close();
        self.notify.notify_waiters();
        true
    }

    // ----- views -----

    /// The snapshot sent to the frontend. `seq` = last event it reflects.
    pub fn snapshot(&self) -> Value {
        let s = lock(&self.state);
        let seq = self.last_seq();
        let g = &s.game;
        json!({
            "game_id": self.id,
            "status": s.status.as_str(),
            "walk": s.walk,
            "level": g.map.level,
            "difficulty": g.map.difficulty,
            "width": g.map.width,
            "height": g.map.height,
            "start": g.map.start,
            "exit": g.map.exit,
            "shortest_path": g.map.shortest_path,
            "junctions": g.map.junctions,
            "dead_ends": g.map.dead_ends,
            "grid": g.map.grid,
            "memory": g.memory,
            "pos": g.pos,
            "stats": stats_json(&s),
            "reason": s.reason.map(EndReason::as_str),
            "created_at": self.created_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "seq": seq,
        })
    }

    pub fn to_doc(&self) -> GameDoc {
        let s = lock(&self.state);
        let g = &s.game;
        let stats = g.stats();
        GameDoc {
            id: self.id.to_string(),
            session_id: self.session_id.to_string(),
            level: g.map.level.as_str().to_string(),
            status: s.status.as_str().to_string(),
            reason: s.reason.map(|r| r.as_str().to_string()),
            walk: s.walk.as_str().to_string(),
            created_at: bson::DateTime::from_chrono(self.created_at),
            started_at: s.started_at.map(bson::DateTime::from_chrono),
            ended_at: s.ended_at.map(bson::DateTime::from_chrono),
            map: MapDoc {
                width: g.map.width as i32,
                height: g.map.height as i32,
                start: g.map.start,
                exit: g.map.exit,
                shortest_path: g.map.shortest_path as i32,
                dead_ends: g.map.dead_ends as i32,
                difficulty: g.map.difficulty.as_str().to_string(),
                junctions: g.map.junctions as i32,
                grid: g.map.grid.iter().map(|r| r.iter().map(|&v| v as i32).collect()).collect(),
            },
            stats: StatsDoc {
                steps: stats.steps as i64,
                wall_hits: stats.wall_hits as i64,
                mapped_pct: stats.mapped_pct as i64,
                game_ms: stats.game_ms as i64,
                model_calls: s.model_calls as i64,
                rounds: s.rounds as i64,
            },
            llm: LlmDoc {
                mode: self.llm_mode.to_string(),
                model: self.llm_model.clone(),
                avg_latency_ms: s.llm.avg_latency_ms() as i64,
                format_fallbacks: s.llm.format_fallbacks as i64,
                guard_refusals: s.llm.guard_refusals as i64,
                overrides: s.llm.overrides as i64,
                teacher_fallbacks: s.llm.teacher_fallbacks as i64,
            },
            state: Some(StateDoc {
                pos: g.pos,
                memory: g.memory.iter().map(|r| r.iter().map(|&v| v as i32).collect()).collect(),
            }),
            last_seq: self.last_seq() as i64,
        }
    }

    pub fn persist(&self) {
        self.store.save_game(self.to_doc());
    }

    pub fn store(&self) -> &Store {
        &self.store
    }
}

pub fn stats_json(s: &GameState) -> Value {
    let st = s.game.stats();
    json!({
        "steps": st.steps,
        "wall_hits": st.wall_hits,
        "mapped_pct": st.mapped_pct,
        "game_ms": st.game_ms,
        "model_calls": s.model_calls,
        "rounds": s.rounds,
    })
}

/// A snapshot rebuilt from Mongo for a game no longer in memory.
pub fn snapshot_from_doc(doc: &GameDoc) -> Value {
    let state = doc.state.clone();
    json!({
        "game_id": doc.id,
        "status": doc.status,
        "walk": doc.walk,
        "level": doc.level,
        "difficulty": doc.map.difficulty,
        "width": doc.map.width,
        "height": doc.map.height,
        "start": doc.map.start,
        "exit": doc.map.exit,
        "shortest_path": doc.map.shortest_path,
        "junctions": doc.map.junctions,
        "dead_ends": doc.map.dead_ends,
        "grid": doc.map.grid,
        "memory": state.as_ref().map(|s| json!(s.memory)).unwrap_or(Value::Null),
        "pos": state.as_ref().map(|s| json!(s.pos)).unwrap_or(json!(doc.map.start)),
        "stats": {
            "steps": doc.stats.steps,
            "wall_hits": doc.stats.wall_hits,
            "mapped_pct": doc.stats.mapped_pct,
            "game_ms": doc.stats.game_ms,
            "model_calls": doc.stats.model_calls,
            "rounds": doc.stats.rounds,
        },
        "reason": doc.reason,
        "created_at": doc.created_at.to_chrono().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "seq": doc.last_seq,
    })
}

/// Counts a stream viewer while alive.
pub struct WatchGuard {
    handle: Arc<GameHandle>,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        if self.handle.watchers.fetch_sub(1, Ordering::SeqCst) == 1 {
            *lock(&self.handle.unwatched_since) = Some(Instant::now());
        }
    }
}

#[derive(Default)]
pub struct Registry {
    games: RwLock<HashMap<Uuid, Arc<GameHandle>>>,
}

impl Registry {
    pub fn get(&self, id: &Uuid) -> Option<Arc<GameHandle>> {
        self.games.read().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    pub fn all(&self) -> Vec<Arc<GameHandle>> {
        self.games.read().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }

    pub fn remove(&self, id: &Uuid) {
        self.games.write().unwrap_or_else(|e| e.into_inner()).remove(id);
    }

    pub fn count(&self, pred: impl Fn(&GameHandle, Status) -> bool) -> usize {
        let games = self.games.read().unwrap_or_else(|e| e.into_inner());
        games.values().filter(|h| pred(h, h.status())).count()
    }

    /// Adds a new (ready) game if the limits allow it. Ready, queued and
    /// running games all count as active.
    pub fn insert_checked(
        &self,
        handle: Arc<GameHandle>,
        max_total: usize,
        max_per_session: usize,
    ) -> Result<(), ApiError> {
        let mut games = self.games.write().unwrap_or_else(|e| e.into_inner());
        let active: Vec<_> = games.values().filter(|h| h.status().is_active()).collect();
        if active.len() >= max_total {
            return Err(ApiError::too_many_active_games("Server sedang penuh, coba lagi sebentar lagi"));
        }
        if active.iter().filter(|h| h.session_id == handle.session_id).count() >= max_per_session {
            return Err(ApiError::too_many_active_games("Session ini masih punya game yang berjalan"));
        }
        games.insert(handle.id, handle);
        Ok(())
    }

    /// Moves a ready game to `queued` with the given walk mode, if the limits
    /// allow it (only queued and running games count here).
    pub fn start_checked(
        &self,
        handle: &GameHandle,
        walk: WalkMode,
        max_total: usize,
        max_per_session: usize,
    ) -> Result<(), ApiError> {
        let games = self.games.write().unwrap_or_else(|e| e.into_inner());
        let playing: Vec<_> = games
            .values()
            .filter(|h| h.id != handle.id && matches!(h.status(), Status::Queued | Status::Running))
            .collect();
        if playing.len() >= max_total {
            return Err(ApiError::too_many_active_games("Server sedang penuh, coba lagi sebentar lagi"));
        }
        if playing.iter().filter(|h| h.session_id == handle.session_id).count() >= max_per_session {
            return Err(ApiError::too_many_active_games("Session ini masih punya game yang berjalan"));
        }
        handle.with_state(|s| {
            if s.status != Status::Ready {
                return Err(ApiError::invalid_state(format!(
                    "Game berstatus {}, tidak bisa dimulai",
                    s.status.as_str()
                )));
            }
            s.status = Status::Queued;
            s.walk = walk;
            s.started_at = Some(Utc::now());
            Ok(())
        })?;
        drop(games);
        handle.reset_unwatched_clock();
        Ok(())
    }
}
