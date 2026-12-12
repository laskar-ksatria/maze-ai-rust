//! MongoDB access. Live game state lives in memory; Mongo keeps history,
//! replays and analysis. Writes go through a background writer that batches
//! them and retries while Mongo is down, so the game loop never waits on it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bson::{Document, doc};
use chrono::{DateTime as ChronoDateTime, FixedOffset, NaiveDate, Utc};
use futures_util::TryStreamExt;
use mongodb::error::{Error as MongoError, ErrorKind, WriteFailure};
use mongodb::options::{ClientOptions, IndexOptions, ReturnDocument};
use mongodb::{Client, Database, IndexModel};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::models::*;

/// Pending writes kept while Mongo is down; the oldest events go first beyond it.
const MAX_PENDING: usize = 50_000;
const BATCH_EVENTS: usize = 50;
const FLUSH_EVERY: Duration = Duration::from_secs(2);
const SESSION_TTL_DAYS: u64 = 90;

#[derive(Debug)]
pub enum WriteOp {
    Game(Box<GameDoc>),
    Event(EventDoc),
    LlmCall(Box<LlmCallDoc>),
    Session(SessionOp),
    Farm(Box<FarmInstanceDoc>),
    FarmDecision(Box<FarmDecisionDoc>),
    FarmDay(Box<FarmDayDoc>),
    Flush(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    tx: Option<mpsc::Sender<WriteOp>>,
    db: Option<Database>,
}

impl Store {
    /// No database at all: writes are dropped, reads fail with `store_unavailable`.
    pub fn disabled() -> Store {
        Store { inner: Arc::new(StoreInner { tx: None, db: None }) }
    }

    /// Writes go to `tx` (tests read them from the other end).
    pub fn with_sender(tx: mpsc::Sender<WriteOp>) -> Store {
        Store { inner: Arc::new(StoreInner { tx: Some(tx), db: None }) }
    }

    /// Connects lazily (the driver connects on first use), starts the writer,
    /// and in the background creates indexes and marks games of a previous run
    /// as interrupted, retrying until Mongo answers.
    pub async fn connect(
        uri: &str,
        db_name: &str,
        ttl_days: u32,
        boot: ChronoDateTime<Utc>,
    ) -> Result<(Store, JoinHandle<()>), MongoError> {
        let mut options = ClientOptions::parse(uri).await?;
        options.app_name = Some("maze-api".into());
        options.server_selection_timeout = Some(Duration::from_secs(5));
        options.connect_timeout = Some(Duration::from_secs(5));
        let client = Client::with_options(options)?;
        let db = client.database(db_name);

        let (tx, rx) = mpsc::channel(10_000);
        let writer = tokio::spawn(Writer::new(db.clone()).run(rx));

        let init_db = db.clone();
        tokio::spawn(async move {
            let mut wait = Duration::from_secs(2);
            loop {
                match init(&init_db, ttl_days, boot).await {
                    Ok(n) => {
                        tracing::info!(interrupted_games = n, "mongo ready: indexes ensured");
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(error = %short(&e), "mongo init failed, retrying");
                        tokio::time::sleep(wait).await;
                        wait = (wait * 2).min(Duration::from_secs(30));
                    }
                }
            }
        });

        Ok((Store { inner: Arc::new(StoreInner { tx: Some(tx), db: Some(db) }) }, writer))
    }

    pub fn db(&self) -> Option<&Database> {
        self.inner.db.as_ref()
    }

    fn enqueue(&self, op: WriteOp) {
        if let Some(tx) = &self.inner.tx
            && let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(op)
        {
            tracing::warn!("mongo write queue full, dropping a write");
        }
    }

    pub fn save_game(&self, doc: GameDoc) {
        self.enqueue(WriteOp::Game(Box::new(doc)));
    }

    pub fn save_event(&self, doc: EventDoc) {
        self.enqueue(WriteOp::Event(doc));
    }

    pub fn save_llm_call(&self, doc: LlmCallDoc) {
        self.enqueue(WriteOp::LlmCall(Box::new(doc)));
    }

    pub fn session(&self, op: SessionOp) {
        self.enqueue(WriteOp::Session(op));
    }

    pub fn save_farm(&self, doc: FarmInstanceDoc) {
        self.enqueue(WriteOp::Farm(Box::new(doc)));
    }

    pub fn save_farm_decision(&self, doc: FarmDecisionDoc) {
        self.enqueue(WriteOp::FarmDecision(Box::new(doc)));
    }

    pub fn save_farm_day(&self, doc: FarmDayDoc) {
        self.enqueue(WriteOp::FarmDay(Box::new(doc)));
    }

    /// Waits (at most `timeout`) until everything queued so far was attempted.
    pub async fn flush(&self, timeout: Duration) {
        let Some(tx) = &self.inner.tx else { return };
        let (done_tx, done_rx) = oneshot::channel();
        if tx.send(WriteOp::Flush(done_tx)).await.is_ok() {
            let _ = tokio::time::timeout(timeout, done_rx).await;
        }
    }

    /// Deletes `maze_game_events` and `maze_llm_calls` with `ts` before
    /// `cutoff`. Returns how many of each were deleted.
    pub async fn purge_before(&self, cutoff: ChronoDateTime<Utc>) -> Result<(u64, u64), MongoError> {
        let Some(db) = self.db() else { return Ok((0, 0)) };
        let filter = doc! { "ts": { "$lt": bson::DateTime::from_chrono(cutoff) } };
        let events = db.collection::<Document>(EVENTS).delete_many(filter.clone()).await?.deleted_count;
        let calls = db.collection::<Document>(LLM_CALLS).delete_many(filter).await?.deleted_count;
        Ok((events, calls))
    }

    pub async fn ping(&self) -> bool {
        let Some(db) = self.db() else { return false };
        matches!(tokio::time::timeout(Duration::from_secs(3), db.run_command(doc! { "ping": 1 })).await, Ok(Ok(_)))
    }

    // ----- reads -----

    pub async fn find_game(&self, id: &str) -> Result<Option<GameDoc>, MongoError> {
        let Some(db) = self.db() else { return Ok(None) };
        db.collection::<GameDoc>(GAMES).find_one(doc! { "_id": id }).await
    }

    pub async fn find_farm(&self, id: &str) -> Result<Option<FarmInstanceDoc>, MongoError> {
        let Some(db) = self.db() else { return Ok(None) };
        db.collection::<FarmInstanceDoc>(FARM_INSTANCES).find_one(doc! { "_id": id }).await
    }

    pub async fn list_games(&self, session_id: &str, limit: i64) -> Result<Vec<GameDoc>, MongoError> {
        let Some(db) = self.db() else { return Ok(Vec::new()) };
        db.collection::<GameDoc>(GAMES)
            .find(doc! { "session_id": session_id })
            .sort(doc! { "created_at": -1 })
            .limit(limit)
            .await?
            .try_collect()
            .await
    }

    pub async fn load_events(&self, game_id: &str, after_seq: i64) -> Result<Vec<EventDoc>, MongoError> {
        let Some(db) = self.db() else { return Ok(Vec::new()) };
        db.collection::<EventDoc>(EVENTS)
            .find(doc! { "game_id": game_id, "seq": { "$gt": after_seq } })
            .sort(doc! { "seq": 1 })
            .limit(20_000)
            .await?
            .try_collect()
            .await
    }

    // ----- visits -----

    /// Counts one visit of `visitor_id` (the frontend's session UUID).
    pub async fn record_visit(
        &self,
        visitor_id: &str,
        ip_hash: &str,
        user_agent: &str,
        offset: FixedOffset,
    ) -> Result<VisitRecord, MongoError> {
        let db = self.db().ok_or_else(no_db)?;
        let now = Utc::now();
        let day = day_key(now, offset);
        let visitors = db.collection::<Document>(VISITORS);
        let update = doc! {
            "$setOnInsert": { "first_seen_at": bson_now(now), "first_day": &day },
            "$set": { "last_seen_at": bson_now(now), "last_day": &day, "ip_hash": ip_hash, "user_agent": user_agent },
            "$inc": { "visits": 1_i64 },
        };
        let find = || {
            visitors
                .find_one_and_update(doc! { "_id": visitor_id }, update.clone())
                .upsert(true)
                .return_document(ReturnDocument::Before)
        };
        // Two first visits at the same moment race on the upsert: retry once.
        let before = match find().await {
            Err(e) if is_duplicate(&e) => find().await?,
            other => other?,
        };

        let new_visitor = before.is_none();
        let first_today = match &before {
            None => true,
            Some(d) => d.get_str("last_day").map(|d| d != day).unwrap_or(true),
        };
        db.collection::<Document>(VISIT_DAYS)
            .update_one(
                doc! { "_id": &day },
                doc! { "$inc": {
                    "visits": 1_i64,
                    "unique_visitors": first_today as i64,
                    "new_visitors": new_visitor as i64,
                } },
            )
            .upsert(true)
            .await?;
        Ok(VisitRecord { new_visitor, first_visit_today: first_today, day })
    }

    pub async fn visit_stats(&self, days: u32, offset: FixedOffset) -> Result<VisitStats, MongoError> {
        let db = self.db().ok_or_else(no_db)?;
        let today = Utc::now().with_timezone(&offset).date_naive();
        let from = today - chrono::Duration::days(days as i64 - 1);
        let day_coll = db.collection::<Document>(VISIT_DAYS);

        let total_visits = day_coll
            .aggregate(vec![doc! { "$group": { "_id": null, "v": { "$sum": "$visits" } } }])
            .await?
            .try_next()
            .await?
            .and_then(|d| d.get("v").and_then(bson_i64))
            .unwrap_or(0);
        let unique_visitors = db.collection::<Document>(VISITORS).count_documents(doc! {}).await? as i64;

        let mut by_day: HashMap<String, DayStats> = HashMap::new();
        let mut cursor = day_coll.find(doc! { "_id": { "$gte": from.format("%Y-%m-%d").to_string() } }).await?;
        while let Some(d) = cursor.try_next().await? {
            let Ok(date) = d.get_str("_id") else { continue };
            by_day.insert(
                date.to_string(),
                DayStats {
                    date: date.to_string(),
                    visits: d.get("visits").and_then(bson_i64).unwrap_or(0),
                    unique_visitors: d.get("unique_visitors").and_then(bson_i64).unwrap_or(0),
                    new_visitors: d.get("new_visitors").and_then(bson_i64).unwrap_or(0),
                },
            );
        }
        let daily: Vec<DayStats> = (0..days as i64)
            .map(|i| {
                let date: NaiveDate = from + chrono::Duration::days(i);
                let key = date.format("%Y-%m-%d").to_string();
                by_day.remove(&key).unwrap_or(DayStats { date: key, ..DayStats::default() })
            })
            .collect();
        let today_stats = daily.last().cloned().unwrap_or_default();
        Ok(VisitStats { total_visits, unique_visitors, today: today_stats, daily })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct VisitRecord {
    pub new_visitor: bool,
    pub first_visit_today: bool,
    pub day: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DayStats {
    pub date: String,
    pub visits: i64,
    pub unique_visitors: i64,
    pub new_visitors: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct VisitStats {
    pub total_visits: i64,
    pub unique_visitors: i64,
    pub today: DayStats,
    pub daily: Vec<DayStats>,
}

pub fn day_key(now: ChronoDateTime<Utc>, offset: FixedOffset) -> String {
    now.with_timezone(&offset).format("%Y-%m-%d").to_string()
}

fn bson_now(now: ChronoDateTime<Utc>) -> bson::DateTime {
    bson::DateTime::from_chrono(now)
}

fn bson_i64(b: &bson::Bson) -> Option<i64> {
    match b {
        bson::Bson::Int32(v) => Some(*v as i64),
        bson::Bson::Int64(v) => Some(*v),
        bson::Bson::Double(v) => Some(*v as i64),
        _ => None,
    }
}

fn no_db() -> MongoError {
    MongoError::custom("mongo is not configured")
}

/// The error without anything that could carry the connection string.
pub fn short(e: &MongoError) -> String {
    match e.kind.as_ref() {
        ErrorKind::ServerSelection { .. } => "server selection timed out (mongo unreachable)".into(),
        ErrorKind::Authentication { .. } => "authentication failed".into(),
        _ => e.to_string().chars().take(300).collect(),
    }
}

fn is_duplicate(e: &MongoError) -> bool {
    match e.kind.as_ref() {
        ErrorKind::Write(WriteFailure::WriteError(w)) => w.code == 11000,
        ErrorKind::Command(c) => c.code == 11000,
        _ => false,
    }
}

/// True when an insert_many failed only because some documents already exist
/// (a retry after a partial success).
fn only_duplicates(e: &MongoError) -> bool {
    match e.kind.as_ref() {
        ErrorKind::InsertMany(im) => {
            im.write_concern_error.is_none()
                && im.write_errors.as_ref().is_some_and(|errs| errs.iter().all(|w| w.code == 11000))
        }
        _ => is_duplicate(e),
    }
}

/// Indexes (idempotent) and games left `ready`/`queued`/`running` by a previous
/// run, which become `ended` with reason `interrupted`. The same for farms of
/// single sessions; the shared farm continues instead.
async fn init(db: &Database, ttl_days: u32, boot: ChronoDateTime<Utc>) -> Result<u64, MongoError> {
    let ttl = Duration::from_secs(ttl_days as u64 * 86_400);
    ensure_index(db, SESSIONS, doc! { "last_seen_at": 1 }, Some(Duration::from_secs(SESSION_TTL_DAYS * 86_400)), false)
        .await?;
    ensure_index(db, GAMES, doc! { "session_id": 1, "created_at": -1 }, None, false).await?;
    ensure_index(db, GAMES, doc! { "status": 1 }, None, false).await?;
    ensure_index(db, GAMES, doc! { "created_at": -1 }, None, false).await?;
    ensure_index(db, EVENTS, doc! { "game_id": 1, "seq": 1 }, None, true).await?;
    ensure_index(db, EVENTS, doc! { "ts": 1 }, Some(ttl), false).await?;
    ensure_index(db, LLM_CALLS, doc! { "game_id": 1, "call": 1 }, None, false).await?;
    ensure_index(db, LLM_CALLS, doc! { "ts": 1 }, Some(ttl), false).await?;
    ensure_index(db, FARM_DECISIONS, doc! { "farm_id": 1, "ts": -1 }, None, false).await?;
    ensure_index(db, FARM_DECISIONS, doc! { "ts": 1 }, Some(ttl), false).await?;
    ensure_index(db, FARM_DAYS, doc! { "farm_id": 1, "ended_at": -1 }, None, false).await?;

    db.collection::<Document>(FARM_INSTANCES)
        .update_many(
            doc! {
                "mode": "per_session",
                "status": { "$in": ["running", "paused"] },
                "created_at": { "$lt": bson_now(boot) },
            },
            doc! { "$set": { "status": "interrupted", "updated_at": bson_now(Utc::now()) } },
        )
        .await?;

    let res = db
        .collection::<Document>(GAMES)
        .update_many(
            doc! {
                "status": { "$in": ["ready", "queued", "running"] },
                "created_at": { "$lt": bson_now(boot) },
            },
            doc! { "$set": { "status": "ended", "reason": "interrupted", "ended_at": bson_now(Utc::now()) } },
        )
        .await?;
    Ok(res.modified_count)
}

async fn ensure_index(
    db: &Database,
    coll: &str,
    keys: Document,
    ttl: Option<Duration>,
    unique: bool,
) -> Result<(), MongoError> {
    let options = IndexOptions::builder().expire_after(ttl).unique(unique.then_some(true)).build();
    let model = IndexModel::builder().keys(keys.clone()).options(options).build();
    match db.collection::<Document>(coll).create_index(model).await {
        Ok(_) => Ok(()),
        // The TTL changed since the index was created (IndexOptionsConflict): update it in place.
        Err(e) if ttl.is_some() && matches!(e.kind.as_ref(), ErrorKind::Command(c) if c.code == 85) => {
            db.run_command(doc! {
                "collMod": coll,
                "index": { "keyPattern": keys, "expireAfterSeconds": ttl.unwrap().as_secs() as i64 },
            })
            .await?;
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Batches writes: events every 50 or every 2 seconds, everything else at
/// least every 2 seconds. Failed writes stay queued and are retried.
struct Writer {
    db: Database,
    games: HashMap<String, GameDoc>,
    sessions: Vec<SessionOp>,
    events: Vec<EventDoc>,
    llm_calls: Vec<LlmCallDoc>,
    farms: HashMap<String, FarmInstanceDoc>,
    farm_decisions: Vec<FarmDecisionDoc>,
    farm_days: Vec<FarmDayDoc>,
    failing: bool,
}

impl Writer {
    fn new(db: Database) -> Self {
        Writer {
            db,
            games: HashMap::new(),
            sessions: Vec::new(),
            events: Vec::new(),
            llm_calls: Vec::new(),
            farms: HashMap::new(),
            farm_decisions: Vec::new(),
            farm_days: Vec::new(),
            failing: false,
        }
    }

    async fn run(mut self, mut rx: mpsc::Receiver<WriteOp>) {
        let mut tick = tokio::time::interval(FLUSH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                op = rx.recv() => match op {
                    None => {
                        self.flush().await;
                        return;
                    }
                    Some(WriteOp::Flush(done)) => {
                        self.flush().await;
                        let _ = done.send(());
                    }
                    Some(op) => {
                        self.push(op);
                        if self.events.len() >= BATCH_EVENTS && !self.failing {
                            self.flush().await;
                        }
                    }
                },
                _ = tick.tick() => self.flush().await,
            }
        }
    }

    fn push(&mut self, op: WriteOp) {
        match op {
            WriteOp::Game(doc) => {
                self.games.insert(doc.id.clone(), *doc);
            }
            WriteOp::Event(doc) => self.events.push(doc),
            WriteOp::LlmCall(doc) => self.llm_calls.push(*doc),
            WriteOp::Session(op) => self.sessions.push(op),
            WriteOp::Farm(doc) => {
                self.farms.insert(doc.id.clone(), *doc);
            }
            WriteOp::FarmDecision(doc) => self.farm_decisions.push(*doc),
            WriteOp::FarmDay(doc) => self.farm_days.push(*doc),
            WriteOp::Flush(_) => {}
        }
        let pending = self.events.len()
            + self.llm_calls.len()
            + self.sessions.len()
            + self.games.len()
            + self.farm_decisions.len()
            + self.farm_days.len();
        if pending > MAX_PENDING {
            let drop_n = (pending - MAX_PENDING).min(self.events.len());
            self.events.drain(..drop_n);
            if pending - drop_n > MAX_PENDING {
                if !self.llm_calls.is_empty() {
                    self.llm_calls.remove(0);
                } else if !self.farm_decisions.is_empty() {
                    self.farm_decisions.remove(0);
                }
            }
        }
    }

    async fn flush(&mut self) {
        let mut errors = Vec::new();

        let games: Vec<GameDoc> = self.games.drain().map(|(_, d)| d).collect();
        let coll = self.db.collection::<GameDoc>(GAMES);
        for doc in games {
            if let Err(e) = coll.replace_one(doc! { "_id": &doc.id }, &doc).upsert(true).await {
                errors.push(short(&e));
                // A newer version may have arrived meanwhile; keep that one.
                self.games.entry(doc.id.clone()).or_insert(doc);
            }
        }

        let sessions = std::mem::take(&mut self.sessions);
        let coll = self.db.collection::<Document>(SESSIONS);
        for (i, op) in sessions.iter().enumerate() {
            let now = bson_now(Utc::now());
            let (id, update) = match op {
                SessionOp::GameCreated { session_id, ip_hash, user_agent } => (
                    session_id,
                    doc! {
                        "$setOnInsert": { "created_at": now, "games_exited": 0_i64 },
                        "$set": { "last_seen_at": now, "ip_hash": ip_hash, "user_agent": user_agent },
                        "$inc": { "games_total": 1_i64 },
                    },
                ),
                SessionOp::GameExited { session_id } => (
                    session_id,
                    doc! {
                        "$setOnInsert": { "created_at": now, "games_total": 0_i64 },
                        "$set": { "last_seen_at": now },
                        "$inc": { "games_exited": 1_i64 },
                    },
                ),
            };
            if let Err(e) = coll.update_one(doc! { "_id": id }, update).upsert(true).await {
                errors.push(short(&e));
                self.sessions.extend(sessions[i..].iter().cloned());
                break;
            }
        }

        let farms: Vec<FarmInstanceDoc> = self.farms.drain().map(|(_, d)| d).collect();
        let coll = self.db.collection::<FarmInstanceDoc>(FARM_INSTANCES);
        for doc in farms {
            if let Err(e) = coll.replace_one(doc! { "_id": &doc.id }, &doc).upsert(true).await {
                errors.push(short(&e));
                self.farms.entry(doc.id.clone()).or_insert(doc);
            }
        }

        insert_batch(&self.db, EVENTS, &mut self.events, &mut errors).await;
        insert_batch(&self.db, LLM_CALLS, &mut self.llm_calls, &mut errors).await;
        insert_batch(&self.db, FARM_DECISIONS, &mut self.farm_decisions, &mut errors).await;
        insert_batch(&self.db, FARM_DAYS, &mut self.farm_days, &mut errors).await;

        if errors.is_empty() {
            if self.failing {
                tracing::info!("mongo writes recovered");
            }
            self.failing = false;
        } else {
            if !self.failing {
                tracing::warn!(error = %errors[0], "mongo write failed, will retry in the background");
            }
            self.failing = true;
        }
    }
}

/// Inserts everything in `docs`; what could not be written stays there.
async fn insert_batch<T: Serialize + Send + Sync>(
    db: &Database,
    coll: &str,
    docs: &mut Vec<T>,
    errors: &mut Vec<String>,
) {
    if docs.is_empty() {
        return;
    }
    match db.collection::<T>(coll).insert_many(docs.iter()).ordered(false).await {
        Err(e) if !only_duplicates(&e) => errors.push(short(&e)),
        _ => docs.clear(),
    }
}
