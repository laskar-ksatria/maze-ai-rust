//! The belt: takes the next message, has it classified once, shows it to every
//! viewer for a while, and has the one after it ready in time. It never waits
//! for the model longer than the deadline.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::{Map, Value, json};
use tokio::sync::futures::Notified;
use tokio::sync::{Notify, watch};
use tokio::time::{interval, sleep_until, timeout};

use super::mock::mock_classify;
use super::parse::{Label, Verdict, decide, read_response};
use super::prompt::PostSpec;
use super::queue::{Cancelled, NewMessage, Queue, Refused};
use super::random::{RandomMessage, ShuffleBag};
use super::text::{Blocklist, word_count};
use crate::config::PostConfig;
use crate::engine::events::{CatchUp, EventLog, Feed};
use crate::llm::{LabelModel, LlmError};

const HEALTH_EVERY: Duration = Duration::from_secs(10);
/// Rough time one waiting message takes, for `eta_ms`.
const TYPICAL_DISPLAY_MS: u64 = 7_000;

/// Who decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Model,
    /// The word rules, because the model was late, down or unreadable.
    Fallback,
    /// The word rules, because `POST_LLM_MODE=mock`.
    Mock,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Model => "model",
            Source::Fallback => "fallback",
            Source::Mock => "mock",
        }
    }
}

struct Outcome {
    verdict: Verdict,
    source: Source,
    /// Why it is a fallback.
    reason: Option<&'static str>,
    /// How long the model took, when it answered.
    latency_ms: Option<u64>,
}

enum Origin {
    User { seq: u64, name: String },
    Random { truth: Label, category: String },
}

struct Message {
    id: String,
    text: String,
    origin: Origin,
}

/// A classified message, waiting for its turn.
struct Ready {
    message: Message,
    outcome: Outcome,
}

/// The message on the belt.
struct Shown {
    item: Value,
    since: Instant,
    display: Duration,
}

impl Shown {
    fn elapsed(&self) -> Duration {
        self.since.elapsed().min(self.display)
    }
}

/// Numbers only, since some moment (the start, or the last minute).
#[derive(Clone, Debug)]
struct Stats {
    since: DateTime<Utc>,
    items: u64,
    user_items: u64,
    by_model: u64,
    by_fallback: u64,
    by_mock: u64,
    /// Random messages decided by the model, and how many of them rightly.
    random_scored: u64,
    random_correct: u64,
    spam: u64,
    latency_total_ms: u64,
}

impl Stats {
    fn new() -> Stats {
        Stats {
            since: Utc::now(),
            items: 0,
            user_items: 0,
            by_model: 0,
            by_fallback: 0,
            by_mock: 0,
            random_scored: 0,
            random_correct: 0,
            spam: 0,
            latency_total_ms: 0,
        }
    }

    fn count(&mut self, next: &Ready) {
        let Ready { message, outcome } = next;
        self.items += 1;
        self.spam += u64::from(outcome.verdict.label == Label::Spam);
        match outcome.source {
            Source::Model => {
                self.by_model += 1;
                self.latency_total_ms += outcome.latency_ms.unwrap_or(0);
            }
            Source::Fallback => self.by_fallback += 1,
            Source::Mock => self.by_mock += 1,
        }
        match &message.origin {
            Origin::User { .. } => self.user_items += 1,
            Origin::Random { truth, .. } if outcome.source == Source::Model => {
                self.random_scored += 1;
                self.random_correct += u64::from(*truth == outcome.verdict.label);
            }
            Origin::Random { .. } => {}
        }
    }

    fn accuracy(&self) -> Option<f64> {
        (self.random_scored > 0).then(|| round(self.random_correct as f64 / self.random_scored as f64, 3))
    }

    fn avg_latency_ms(&self) -> Option<u64> {
        self.latency_total_ms.checked_div(self.by_model)
    }

    fn json(&self) -> Value {
        json!({
            "since": self.since.to_rfc3339_opts(SecondsFormat::Secs, true),
            "items": self.items,
            "user_items": self.user_items,
            "by_source": { "model": self.by_model, "fallback": self.by_fallback, "mock": self.by_mock },
            "random_scored": self.random_scored,
            "random_correct": self.random_correct,
            "random_accuracy": self.accuracy(),
            "spam_shredded": self.spam,
            "ham_delivered": self.items - self.spam,
            "avg_latency_ms": self.avg_latency_ms(),
        })
    }
}

fn round(x: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    (x * scale).round() / scale
}

/// Everything that changes, behind one lock, so a snapshot always matches the
/// event number it carries.
struct Live {
    log: EventLog,
    queue: Queue,
    bag: ShuffleBag,
    paused: bool,
    current: Option<Shown>,
    /// Newest first, without the current one.
    history: VecDeque<Value>,
    /// Messages shown so far.
    shown: u64,
    stats: Stats,
    minute: Stats,
    minute_latencies_ms: Vec<u64>,
    viewers: usize,
    unwatched_since: Option<Instant>,
    /// Take the current message off the belt now.
    skip: bool,
    /// Messages of visitors up to this number were cleared away by the admin,
    /// also one that is already being classified.
    cleared_up_to: u64,
}

impl Live {
    fn emit(&mut self, kind: &'static str, data: Value) {
        self.log.push(kind, data);
    }

    /// Ids only: a text is public when it is its turn, not before.
    fn queue_json(&self) -> Value {
        let ids = self.queue.ids();
        json!({ "length": ids.len(), "ids": ids })
    }

    fn emit_queue(&mut self) {
        let queue = self.queue_json();
        self.emit("queue", queue);
    }

    /// The message on the belt becomes history.
    fn retire_current(&mut self, keep: usize) {
        if let Some(shown) = self.current.take() {
            self.history.push_front(shown.item);
            self.history.truncate(keep);
        }
    }
}

/// The module. It has no way to reach the database: see the arguments of `new`.
pub struct Post {
    pub config: PostConfig,
    spec: PostSpec,
    threshold: f64,
    blocklist: Blocklist,
    /// `None` in mock mode.
    llm: Option<Arc<dyn LabelModel>>,
    /// Believed up until a health check says otherwise.
    llm_up: AtomicBool,
    live: Mutex<Live>,
    /// For viewers: there is a new event.
    news: Notify,
    /// For the belt: a viewer came, or the current message has to go.
    wake: Notify,
    closing: watch::Sender<bool>,
}

impl Post {
    /// `messages`: the random ones, at least one.
    pub fn new(
        config: PostConfig,
        spec: PostSpec,
        messages: Vec<RandomMessage>,
        blocklist: Blocklist,
        llm: Option<Arc<dyn LabelModel>>,
    ) -> Arc<Post> {
        let live = Live {
            // Numbers start at the current time, so an id from before a restart
            // is never taken for one of this run.
            log: EventLog::new(Utc::now().timestamp_millis().max(0) as u64, config.sse_replay),
            queue: Queue::new(config.queue),
            bag: ShuffleBag::new(messages, StdRng::from_entropy()),
            paused: false,
            current: None,
            history: VecDeque::new(),
            shown: 0,
            stats: Stats::new(),
            minute: Stats::new(),
            minute_latencies_ms: Vec::new(),
            viewers: 0,
            unwatched_since: Some(Instant::now()),
            skip: false,
            cleared_up_to: 0,
        };
        Arc::new(Post {
            threshold: config.threshold.unwrap_or(spec.threshold),
            config,
            spec,
            blocklist,
            llm,
            llm_up: AtomicBool::new(true),
            live: Mutex::new(live),
            news: Notify::new(),
            wake: Notify::new(),
            closing: watch::channel(false).0,
        })
    }

    /// Starts the belt and the health check of its model.
    pub fn spawn(self: &Arc<Self>) {
        let post = self.clone();
        tokio::spawn(async move {
            let mut closing = post.closing.subscribe();
            tokio::select! {
                _ = post.run() => {}
                _ = closing.wait_for(|closing| *closing) => {}
            }
        });
        if let Some(llm) = self.llm.clone() {
            let post = self.clone();
            tokio::spawn(async move {
                let mut tick = interval(HEALTH_EVERY);
                loop {
                    tick.tick().await;
                    let up = llm.healthy().await;
                    if post.llm_up.swap(up, Ordering::Relaxed) != up {
                        if up {
                            tracing::info!("post model is up");
                        } else {
                            tracing::warn!(url = %post.config.llm_base_url, "post model is down, the word rules decide");
                        }
                    }
                }
            });
        }
    }

    /// Ends the belt and every stream. There is nothing to save.
    pub fn close(&self) {
        self.closing.send_replace(true);
        self.with_live(|live| live.log.close());
    }

    pub fn llm_ready(&self) -> bool {
        self.llm_up.load(Ordering::Relaxed)
    }

    pub fn blocklist(&self) -> &Blocklist {
        &self.blocklist
    }

    fn lock(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Viewers wake up when `f` added an event. Never hold it across an `.await`.
    fn with_live<R>(&self, f: impl FnOnce(&mut Live) -> R) -> R {
        let mut live = self.lock();
        let before = (live.log.last_seq(), live.log.is_closed());
        let out = f(&mut live);
        let news = (live.log.last_seq(), live.log.is_closed()) != before;
        drop(live);
        if news {
            self.news.notify_waiters();
        }
        out
    }

    // ----- the belt -----

    async fn run(&self) {
        let mut ready = None;
        loop {
            let next = match ready.take() {
                Some(next) => next,
                None => {
                    self.wait_for_viewers().await;
                    self.prepare().await
                }
            };
            if let Some(until) = self.show(next) {
                ready = self.prepare_during_display(until).await;
            }
        }
    }

    /// Pauses the belt when nobody has been watching for a while, until
    /// somebody comes.
    async fn wait_for_viewers(&self) {
        if !self.is_idle() {
            return;
        }
        self.with_live(|live| {
            live.retire_current(self.config.history);
            live.paused = true;
            live.emit("paused", json!({}));
        });
        tracing::info!("nobody is watching, post paused");
        while self.lock().viewers == 0 {
            self.wake.notified().await;
        }
        self.with_live(|live| {
            live.paused = false;
            live.emit("resumed", json!({}));
        });
        tracing::info!("someone is watching, post resumed");
    }

    fn is_idle(&self) -> bool {
        self.lock().unwatched_since.is_some_and(|t| t.elapsed() >= self.config.idle_pause)
    }

    /// Waits until the current message is done, and gets the next one ready
    /// shortly before. `None` when the belt should look around first.
    async fn prepare_during_display(&self, until: Instant) -> Option<Ready> {
        let start = until.checked_sub(self.config.prefetch).unwrap_or(until);
        if self.sleep_or_skip(start).await {
            return None;
        }
        if self.is_idle() {
            self.sleep_or_skip(until).await;
            return None;
        }
        let (next, _) = tokio::join!(self.prepare(), self.sleep_or_skip(until));
        Some(next)
    }

    /// True when the current message has to go before `until`.
    async fn sleep_or_skip(&self, until: Instant) -> bool {
        loop {
            tokio::select! {
                _ = sleep_until(until.into()) => return false,
                _ = self.wake.notified() => {
                    if self.lock().skip {
                        return true;
                    }
                }
            }
        }
    }

    async fn prepare(&self) -> Ready {
        let message = self.pick();
        let outcome = self.classify(&message.text).await;
        Ready { message, outcome }
    }

    /// The message that waited longest, or a random one when nobody sent any.
    fn pick(&self) -> Message {
        self.with_live(|live| {
            let now = Instant::now();
            let expired = live.queue.expire(now);
            let picked = live.queue.pop(now);
            if expired > 0 || picked.is_some() {
                live.emit_queue();
            }
            match picked {
                Some(m) => Message { id: m.id, text: m.text, origin: Origin::User { seq: m.seq, name: m.name } },
                None => {
                    let RandomMessage { id, text, truth, category } = live.bag.draw();
                    Message { id, text, origin: Origin::Random { truth, category } }
                }
            }
        })
    }

    async fn classify(&self, text: &str) -> Outcome {
        let by_rules =
            |source, reason, latency_ms| Outcome { verdict: mock_classify(text), source, reason, latency_ms };
        let fallback = |reason, latency_ms| by_rules(Source::Fallback, Some(reason), latency_ms);
        let Some(llm) = &self.llm else { return by_rules(Source::Mock, None, None) };
        if !self.llm_ready() {
            return fallback("llm_down", None);
        }
        let req = self.spec.request(&self.config.llm_model, self.config.llm_temperature, text);
        let asked = Instant::now();
        // Dropping the call at the deadline closes the connection, so the
        // server stops working on it and is free for the next message.
        let reply = timeout(self.config.decision_deadline, llm.label(&req)).await;
        let latency_ms = Some(asked.elapsed().as_millis() as u64);
        match reply {
            Err(_) | Ok(Err(LlmError::Timeout)) => fallback("timeout", None),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "post model call failed");
                fallback(if matches!(e, LlmError::BadResponse(_)) { "bad_output" } else { "llm_down" }, None)
            }
            Ok(Ok(body)) => match decide(read_response(&body), self.threshold) {
                Some(verdict) => Outcome { verdict, source: Source::Model, reason: None, latency_ms },
                None => fallback("bad_output", latency_ms),
            },
        }
    }

    /// Puts a message on the belt and returns until when it stays. `None` when
    /// the admin cleared it away while it was being classified.
    fn show(&self, next: Ready) -> Option<Instant> {
        let words = word_count(&next.message.text);
        let display = self.config.display_time(words);
        let until = self.with_live(|live| {
            if matches!(next.message.origin, Origin::User { seq, .. } if seq <= live.cleared_up_to) {
                return None;
            }
            live.retire_current(self.config.history);
            live.skip = false;
            live.shown += 1;
            live.stats.count(&next);
            live.minute.count(&next);
            if next.outcome.source == Source::Model {
                live.minute_latencies_ms.extend(next.outcome.latency_ms);
            }
            let item = self.item_json(&next, live.shown, words, display);
            live.emit("item", item.clone());
            let stats = live.stats.json();
            live.emit("stats", stats);
            let since = Instant::now();
            live.current = Some(Shown { item, since, display });
            Some(since + display)
        })?;
        log_item(&next);
        Some(until)
    }

    fn item_json(&self, next: &Ready, seq: u64, words: usize, display: Duration) -> Value {
        let Ready { message, outcome } = next;
        let Verdict { label, p_spam, category, p_missing } = outcome.verdict;
        let (origin, name, truth) = match &message.origin {
            Origin::User { name, .. } => ("user", json!(name), Value::Null),
            Origin::Random { truth, category } => {
                ("random", Value::Null, json!({ "label": truth, "category": category }))
            }
        };
        json!({
            "id": message.id,
            "seq": seq,
            "origin": origin,
            "name": name,
            "text": message.text,
            "words": words,
            "display_ms": display.as_millis() as u64,
            "shown_at": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            "result": {
                "verdict": label,
                "p_spam": p_spam.map(|p| round(p, 4)),
                "category": category,
                "category_id": category.map(|c| &self.spec.category_id[c]),
                "source": outcome.source.as_str(),
                "reason": outcome.reason,
                "p_missing": p_missing,
                "latency_ms": outcome.latency_ms,
            },
            "truth": truth,
        })
    }

    // ----- for the API -----

    /// `{id, position, eta_ms}` of a checked message that is now waiting.
    pub fn submit(&self, message: NewMessage) -> Result<Value, Refused> {
        self.with_live(|live| {
            let now = Instant::now();
            let expired = live.queue.expire(now);
            let added = live.queue.push(message, now);
            if expired > 0 || added.is_ok() {
                live.emit_queue();
            }
            let (id, position) = added?;
            let left = live.current.as_ref().map_or(Duration::ZERO, |c| c.display - c.elapsed());
            let eta_ms = left.as_millis() as u64 + (position as u64 - 1) * TYPICAL_DISPLAY_MS;
            Ok(json!({ "id": id, "position": position, "eta_ms": eta_ms }))
        })
    }

    pub fn cancel(&self, id: &str, session_hash: &str) -> Cancelled {
        self.with_live(|live| {
            let done = live.queue.cancel(id, session_hash);
            if done == Cancelled::Done {
                live.emit_queue();
            }
            done
        })
    }

    /// Drops every message of a visitor that is not shown yet, also the one
    /// that already left the queue to be classified. Returns how many waited.
    pub fn clear_queue(&self) -> usize {
        self.with_live(|live| {
            live.cleared_up_to = live.queue.last_seq();
            let cleared = live.queue.clear();
            live.emit_queue();
            cleared
        })
    }

    /// Takes everything shown so far away from every screen and from memory.
    pub fn purge(&self) {
        self.with_live(|live| {
            live.history.clear();
            live.skip = live.current.take().is_some();
            live.log.clear();
            live.emit("purge", json!({}));
            let snapshot = self.snapshot_of(live);
            live.emit("snapshot", snapshot);
        });
        self.wake.notify_one();
    }

    pub fn snapshot(&self) -> Value {
        self.snapshot_of(&self.lock())
    }

    fn snapshot_of(&self, live: &Live) -> Value {
        let current = live.current.as_ref().map(|shown| {
            let mut item = shown.item.clone();
            item["elapsed_ms"] = json!(shown.elapsed().as_millis() as u64);
            item
        });
        json!({
            "status": if live.paused { "paused" } else { "running" },
            "threshold": self.threshold,
            "categories": self.category_names(),
            "current": current,
            "history": live.history,
            "queue": live.queue_json(),
            "stats": live.stats.json(),
            "limits": {
                "max_chars": self.config.max_chars,
                "cooldown_sec": self.config.queue.cooldown.as_secs(),
                "max_pending": self.config.queue.max_pending_per_session,
            },
        })
    }

    fn category_names(&self) -> &Map<String, Value> {
        &self.spec.category_id
    }

    /// Counts a viewer for as long as the result lives.
    pub fn watch(self: &Arc<Self>) -> PostViewer {
        let mut live = self.lock();
        live.viewers += 1;
        live.unwatched_since = None;
        drop(live);
        self.wake.notify_one();
        PostViewer { post: self.clone() }
    }

    // ----- housekeeping -----

    /// Every second: messages that waited too long do not stay in memory, also
    /// while the belt is paused.
    pub fn sweep(&self) {
        self.with_live(|live| {
            if live.queue.expire(Instant::now()) > 0 {
                live.emit_queue();
            }
        });
    }

    /// Every minute. Numbers only.
    pub fn log_metrics(&self) {
        let mut live = self.lock();
        let minute = std::mem::replace(&mut live.minute, Stats::new());
        let mut latencies = std::mem::take(&mut live.minute_latencies_ms);
        let (viewers, queued, accuracy) = (live.viewers, live.queue.ids().len(), live.stats.accuracy());
        drop(live);
        latencies.sort_unstable();
        tracing::info!(
            viewers,
            queued,
            items = minute.items,
            user_items = minute.user_items,
            by_model = minute.by_model,
            by_fallback = minute.by_fallback,
            by_mock = minute.by_mock,
            avg_latency_ms = minute.avg_latency_ms().unwrap_or(0),
            p95_latency_ms = (latencies.len() * 95).div_ceil(100).checked_sub(1).map_or(0, |i| latencies[i]),
            random_accuracy = accuracy,
            "post metrics (last minute)"
        );
    }
}

/// All the log may say about a message: never its text or the name with it.
fn log_item(next: &Ready) {
    let Ready { message, outcome } = next;
    let origin = if matches!(message.origin, Origin::User { .. }) { "user" } else { "random" };
    let (chars, verdict, p_spam) =
        (message.text.chars().count(), outcome.verdict.label.as_str(), outcome.verdict.p_spam);
    let (source, latency_ms) = (outcome.source.as_str(), outcome.latency_ms);
    match outcome.reason {
        Some(reason) => {
            tracing::warn!(id = %message.id, origin, chars, verdict, p_spam, source, reason, latency_ms, "post item")
        }
        None => tracing::debug!(id = %message.id, origin, chars, verdict, p_spam, source, latency_ms, "post item"),
    }
}

impl Feed for Post {
    fn catch_up(&self, seq: Option<u64>) -> (CatchUp, bool) {
        let live = self.lock();
        let news = match seq {
            Some(seq) if live.log.covers(seq) => CatchUp::Events(live.log.after(seq)),
            _ => CatchUp::Snapshot(self.snapshot_of(&live), live.log.last_seq()),
        };
        (news, live.log.is_closed())
    }

    fn notified(&self) -> Notified<'_> {
        self.news.notified()
    }
}

/// Counts a stream viewer while alive.
pub struct PostViewer {
    post: Arc<Post>,
}

impl Drop for PostViewer {
    fn drop(&mut self) {
        let mut live = self.post.lock();
        live.viewers -= 1;
        if live.viewers == 0 {
            live.unwatched_since = Some(Instant::now());
        }
    }
}
