//! Live farms in memory. A `FarmHandle` holds the simulation, its event buffer
//! and its viewers; `FarmModule` holds all farms and the farm model.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore, watch};
use uuid::Uuid;

pub use super::events::CatchUp;
use super::events::{EventLog, Feed};
use crate::config::{FarmConfig, FarmMode};
use crate::error::ApiError;
use crate::farm::prompt::{FarmSpec, TOP_NEEDS};
use crate::farm::world::{Crop, Feeder};
use crate::farm::{Farm, FarmState, map};
use crate::llm::ChatModel;
use crate::store::Store;
use crate::store::models::{FarmInstanceDoc, FarmQualityDoc, FarmTodayDoc, LatencyDoc};

/// The id of the one farm in `shared` mode.
pub const MAIN: &str = "main";
/// Events kept per farm for reconnects (a few minutes).
pub const MAX_BUFFERED_EVENTS: usize = 2_000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Decision quality since some moment (a farm day, or the last minute).
#[derive(Clone, Debug)]
pub struct Quality {
    pub since: DateTime<Utc>,
    pub counts: FarmQualityDoc,
    /// Every answer that came in time.
    pub latencies_ms: Vec<i64>,
}

impl Default for Quality {
    fn default() -> Self {
        Quality { since: Utc::now(), counts: FarmQualityDoc::default(), latencies_ms: Vec::new() }
    }
}

impl Quality {
    pub fn latency(&self) -> LatencyDoc {
        let mut sorted = self.latencies_ms.clone();
        sorted.sort_unstable();
        let n = sorted.len();
        if n == 0 {
            return LatencyDoc::default();
        }
        LatencyDoc { avg: sorted.iter().sum::<i64>() / n as i64, p95: sorted[(n * 95).div_ceil(100) - 1] }
    }
}

/// Everything that changes while a farm lives, behind one lock, so a snapshot
/// always matches the event number it carries.
pub struct Live {
    pub farm: Farm,
    pub log: EventLog,
    pub paused: bool,
    /// Decisions so far.
    pub calls: i64,
    /// Goes up when the farm is replaced; answers for an older one are dropped.
    pub generation: u64,
    pub today: Quality,
    pub minute: Quality,
    /// The last `decision` event, for viewers who come in the middle of a task.
    pub last_decision: Value,
    /// False while it is unknown whether Mongo has a saved farm to continue.
    pub may_save: bool,
}

impl Live {
    fn new(farm: Farm) -> Live {
        Live {
            farm,
            // Numbers start at the current time, so an id from before a restart
            // is never taken for one of this run.
            log: EventLog::new(Utc::now().timestamp_millis().max(0) as u64, MAX_BUFFERED_EVENTS),
            paused: false,
            calls: 0,
            generation: 0,
            today: Quality::default(),
            minute: Quality::default(),
            last_decision: Value::Null,
            may_save: true,
        }
    }

    pub fn emit(&mut self, kind: &'static str, data: Value) {
        self.log.push(kind, data);
    }

    /// Puts another farm in place of this one and shows it to every viewer.
    fn replace(&mut self, id: &str, mode: FarmMode, farm: Farm) {
        self.farm = farm;
        self.calls = 0;
        self.generation += 1;
        self.today = Quality::default();
        self.last_decision = Value::Null;
        self.may_save = true;
        let snapshot = self.snapshot(id, mode, self.log.last_seq() + 1);
        self.emit("snapshot", snapshot);
    }

    fn load(&mut self, doc: FarmInstanceDoc) {
        self.calls = doc.calls;
        self.today = Quality {
            since: doc.today.started_at.to_chrono(),
            counts: doc.today.quality,
            latencies_ms: doc.today.latencies_ms,
        };
    }

    fn status(&self) -> &'static str {
        if self.paused { "paused" } else { "running" }
    }

    /// Requirement 8.1. `seq` = the last event it reflects.
    fn snapshot(&self, id: &str, mode: FarmMode, seq: u64) -> Value {
        let s = &self.farm.state;
        let r = &s.robot;
        json!({
            "id": id,
            "mode": mode.as_str(),
            "status": self.status(),
            "width": map::W,
            "height": map::H,
            "map": map::codes(),
            "time": time_json(s),
            "robot": {
                "x": r.x, "y": r.y, "mode": r.mode, "inside": r.inside,
                "tank": r.tank, "feed": r.feed, "bag": r.bag,
            },
            "crops": s.crops.iter().map(|c| {
                json!({ "x": c.x, "y": c.y, "bed": c.bed, "type": c.kind, "stage": c.stage, "wet": c.wet })
            }).collect::<Vec<_>>(),
            "feeders": s.feeders.iter().map(|f| {
                json!({ "name": f.name, "x": f.x, "y": f.y, "full": f.full })
            }).collect::<Vec<_>>(),
            "needs": needs_json(s),
            "stats_today": s.stats.today,
            "decision": self.last_decision,
            "seq": seq,
        })
    }
}

pub fn time_json(s: &FarmState) -> Value {
    json!({ "T": s.t as i64, "day": s.day(), "clock": s.clock(), "phase": s.phase(), "bedtime": s.bedtime() })
}

/// The most urgent needs, as in the prompt.
pub fn needs_json(s: &FarmState) -> Value {
    let top = s.needs().into_iter().take(TOP_NEEDS);
    top.map(|n| json!({ "label": n.label, "score": (n.score * 10.0).round() / 10.0 })).collect()
}

pub fn crop_json(c: &Crop) -> Value {
    json!({ "x": c.x, "y": c.y, "type": c.kind, "stage": c.stage, "wet": c.wet })
}

pub fn feeder_json(f: &Feeder) -> Value {
    json!({ "name": f.name, "full": f.full })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FarmStop {
    /// Stopped for good (`per_session`).
    Stopped,
    /// The server goes down; the farm may continue later.
    Shutdown,
}

pub struct FarmHandle {
    pub id: String,
    pub mode: FarmMode,
    /// The session that made it (`per_session`).
    pub owner: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    live: Mutex<Live>,
    notify: Notify,
    viewers: AtomicUsize,
    /// Since when nobody watches (`None` while someone does).
    unwatched_since: Mutex<Option<Instant>>,
    stop_tx: watch::Sender<Option<FarmStop>>,
    store: Store,
}

impl FarmHandle {
    fn build(id: String, owner: Option<Uuid>, created_at: DateTime<Utc>, farm: Farm, store: Store) -> FarmHandle {
        FarmHandle {
            id,
            mode: if owner.is_some() { FarmMode::PerSession } else { FarmMode::Shared },
            owner,
            created_at,
            live: Mutex::new(Live::new(farm)),
            notify: Notify::new(),
            viewers: AtomicUsize::new(0),
            unwatched_since: Mutex::new(Some(Instant::now())),
            stop_tx: watch::channel(None).0,
            store,
        }
    }

    /// The shared farm, started fresh. `may_save`: false while a saved one may
    /// still turn up.
    pub fn shared(store: Store, may_save: bool) -> Arc<FarmHandle> {
        let h = FarmHandle::build(MAIN.into(), None, Utc::now(), fresh_farm(), store);
        lock(&h.live).may_save = may_save;
        Arc::new(h)
    }

    /// The shared farm, continued from Mongo. The state must be valid.
    pub fn continued(store: Store, doc: FarmInstanceDoc) -> Arc<FarmHandle> {
        let farm = Farm::restore(doc.state.clone(), StdRng::from_entropy());
        let h = FarmHandle::build(doc.id.clone(), None, doc.created_at.to_chrono(), farm, store);
        lock(&h.live).load(doc);
        Arc::new(h)
    }

    pub fn for_session(session: Uuid, store: Store) -> Arc<FarmHandle> {
        let id = Uuid::new_v4().to_string();
        Arc::new(FarmHandle::build(id, Some(session), Utc::now(), fresh_farm(), store))
    }

    /// Access to the live farm; viewers wake up when it added an event. Never
    /// hold it across an `.await`.
    pub fn with_live<R>(&self, f: impl FnOnce(&mut Live) -> R) -> R {
        let mut live = lock(&self.live);
        let before = (live.log.last_seq(), live.log.is_closed());
        let out = f(&mut live);
        let news = (live.log.last_seq(), live.log.is_closed()) != before;
        drop(live);
        if news {
            self.notify.notify_waiters();
        }
        out
    }

    pub fn snapshot(&self) -> Value {
        let live = lock(&self.live);
        live.snapshot(&self.id, self.mode, live.log.last_seq())
    }

    /// One line about the farm for `GET /api/farms`.
    pub fn info(&self) -> Value {
        let live = lock(&self.live);
        json!({
            "id": self.id,
            "mode": self.mode.as_str(),
            "status": live.status(),
            "time": time_json(&live.farm.state),
            "viewers": self.viewers(),
            "created_at": self.created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
        })
    }

    /// A new farm under the same id.
    pub fn reset(&self) -> Value {
        self.with_live(|live| live.replace(&self.id, self.mode, fresh_farm()));
        self.save();
        self.snapshot()
    }

    /// Continues the saved farm, found only after this one had started.
    /// Nothing happens when this one was reset in the meantime.
    pub fn take_over(&self, doc: FarmInstanceDoc) {
        self.with_live(|live| {
            if !live.may_save {
                live.replace(&self.id, self.mode, Farm::restore(doc.state.clone(), StdRng::from_entropy()));
                live.load(doc);
            }
        });
    }

    pub fn save(&self) {
        self.save_as(None);
    }

    /// Queues the whole state for Mongo. `status`: instead of the live one.
    pub fn save_as(&self, status: Option<&'static str>) {
        let live = lock(&self.live);
        if !live.may_save {
            return;
        }
        self.store.save_farm(FarmInstanceDoc {
            id: self.id.clone(),
            mode: self.mode.as_str().into(),
            status: status.unwrap_or(live.status()).into(),
            session_id: self.owner.map(|s| s.to_string()),
            created_at: bson::DateTime::from_chrono(self.created_at),
            updated_at: bson::DateTime::now(),
            state: live.farm.state.clone(),
            calls: live.calls,
            today: FarmTodayDoc {
                started_at: bson::DateTime::from_chrono(live.today.since),
                quality: live.today.counts.clone(),
                latencies_ms: live.today.latencies_ms.clone(),
            },
        });
    }

    // ----- events -----

    /// What a viewer gets after event `seq`: the missed events, or a fresh
    /// snapshot when some of them are gone (or `None`: nothing seen yet).
    /// Also says whether the stream is over.
    pub fn catch_up(&self, seq: Option<u64>) -> (CatchUp, bool) {
        let live = lock(&self.live);
        let log = &live.log;
        let news = match seq {
            Some(seq) if log.covers(seq) => CatchUp::Events(log.after(seq)),
            _ => CatchUp::Snapshot(live.snapshot(&self.id, self.mode, log.last_seq()), log.last_seq()),
        };
        (news, log.is_closed())
    }

    /// Wakes up when something changed. Enable it before `catch_up` so nothing
    /// slips between the two.
    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }

    // ----- viewers -----

    pub fn watch(self: &Arc<Self>) -> FarmViewer {
        self.viewers.fetch_add(1, Ordering::SeqCst);
        *lock(&self.unwatched_since) = None;
        FarmViewer { farm: self.clone() }
    }

    pub fn viewers(&self) -> usize {
        self.viewers.load(Ordering::SeqCst)
    }

    /// How long nobody has been watching (`None` while someone is).
    pub fn unwatched_for(&self) -> Option<Duration> {
        lock(&self.unwatched_since).map(|t| t.elapsed())
    }

    // ----- stop -----

    pub fn stop_rx(&self) -> watch::Receiver<Option<FarmStop>> {
        self.stop_tx.subscribe()
    }

    /// Asks the runner to stop; the first reason wins.
    pub fn request_stop(&self, why: FarmStop) {
        self.stop_tx.send_if_modified(|current| {
            let first = current.is_none();
            current.get_or_insert(why);
            first
        });
    }
}

fn fresh_farm() -> Farm {
    Farm::new(StdRng::from_entropy())
}

impl Feed for FarmHandle {
    fn catch_up(&self, seq: Option<u64>) -> (CatchUp, bool) {
        FarmHandle::catch_up(self, seq)
    }

    fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        FarmHandle::notified(self)
    }
}

/// Counts a stream viewer while alive.
pub struct FarmViewer {
    farm: Arc<FarmHandle>,
}

impl Drop for FarmViewer {
    fn drop(&mut self) {
        if self.farm.viewers.fetch_sub(1, Ordering::SeqCst) == 1 {
            *lock(&self.farm.unwatched_since) = Some(Instant::now());
        }
    }
}

/// All farms, and the model that decides for them.
pub struct FarmModule {
    pub spec: FarmSpec,
    /// `None` in mock mode: the teacher decides.
    pub llm: Option<Arc<dyn ChatModel>>,
    pub llm_sem: Arc<Semaphore>,
    /// Believed up until a health check says otherwise.
    pub llm_up: AtomicBool,
    farms: RwLock<HashMap<String, Arc<FarmHandle>>>,
}

impl FarmModule {
    pub fn new(config: &FarmConfig, spec: FarmSpec, llm: Option<Arc<dyn ChatModel>>) -> FarmModule {
        FarmModule {
            spec,
            llm,
            llm_sem: Arc::new(Semaphore::new(config.llm_max_concurrency)),
            llm_up: AtomicBool::new(true),
            farms: RwLock::default(),
        }
    }

    pub fn llm_ready(&self) -> bool {
        self.llm_up.load(Ordering::Relaxed)
    }

    pub fn get(&self, id: &str) -> Option<Arc<FarmHandle>> {
        self.farms.read().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    pub fn all(&self) -> Vec<Arc<FarmHandle>> {
        self.farms.read().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }

    pub fn of_session(&self, session: Uuid) -> Option<Arc<FarmHandle>> {
        self.all().into_iter().find(|f| f.owner == Some(session))
    }

    pub fn insert(&self, farm: Arc<FarmHandle>) {
        self.farms.write().unwrap_or_else(|e| e.into_inner()).insert(farm.id.clone(), farm);
    }

    /// One farm per session, at most `max` in all.
    pub fn insert_for_session(&self, farm: Arc<FarmHandle>, max: usize) -> Result<(), ApiError> {
        let mut farms = self.farms.write().unwrap_or_else(|e| e.into_inner());
        if farms.values().any(|f| f.owner == farm.owner) {
            return Err(ApiError::invalid_state("Session ini sudah punya kebun"));
        }
        if farms.len() >= max {
            return Err(ApiError::too_many_farms());
        }
        farms.insert(farm.id.clone(), farm);
        Ok(())
    }

    pub fn remove(&self, id: &str) {
        self.farms.write().unwrap_or_else(|e| e.into_inner()).remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p95_and_average() {
        let mut q = Quality::default();
        assert_eq!(q.latency(), LatencyDoc { avg: 0, p95: 0 });
        q.latencies_ms = (1..=100).rev().collect();
        assert_eq!(q.latency(), LatencyDoc { avg: 50, p95: 95 });
        q.latencies_ms = vec![7];
        assert_eq!(q.latency(), LatencyDoc { avg: 7, p95: 7 });
    }
}
