//! `App`: everything the handlers and game loops share, plus the background
//! tasks (health checks, janitor, metrics) and graceful shutdown.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{Notify, Semaphore};

use crate::config::{Config, LlmMode};
use crate::engine::farm_registry::FarmStop;
use crate::engine::{EndReason, FarmModule, Registry, Status, farm_runner};
use crate::llm::LlmClient;
use crate::llm::client::llm_health_url;
use crate::post::Post;
use crate::store::Store;
use crate::util::RateLimiter;

/// A ready game that is not started within this time expires.
pub const READY_TIMEOUT: Duration = Duration::from_secs(120);
/// A playing game nobody watches for this long is stopped.
pub const DISCONNECT_GRACE: Duration = Duration::from_secs(60);
/// Ended games stay in memory this long (for replay), then Mongo serves them.
pub const KEEP_ENDED: Duration = Duration::from_secs(300);
/// How often old events and model calls are purged (`DATA_PURGE_AFTER_MIN`).
pub const PURGE_EVERY: Duration = Duration::from_secs(60);

pub type AppState = Arc<App>;

/// `system.txt` and `tools.json`, identical to the ones used in training.
pub struct Prompts {
    pub system: String,
    pub tools: Value,
}

impl Prompts {
    pub fn load(dir: &Path) -> Result<Prompts, String> {
        let system_path = dir.join("system.txt");
        let tools_path = dir.join("tools.json");
        // Read as is: no trimming, the bytes must match training.
        let system = std::fs::read_to_string(&system_path).map_err(|e| format!("{}: {e}", system_path.display()))?;
        let raw = std::fs::read_to_string(&tools_path).map_err(|e| format!("{}: {e}", tools_path.display()))?;
        let tools: Value = serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", tools_path.display()))?;
        let names: Vec<&str> = tools
            .as_array()
            .map(|a| a.iter().filter_map(|t| t["function"]["name"].as_str()).collect())
            .unwrap_or_default();
        if names != ["move_up", "move_down", "move_left", "move_right"] {
            return Err(format!("{}: expected the 4 move tools, found {names:?}", tools_path.display()));
        }
        Ok(Prompts { system, tools })
    }
}

/// Counters for the per-minute log line.
#[derive(Default)]
pub struct Metrics {
    pub latency_total_ms: AtomicU64,
    pub latency_count: AtomicU64,
    pub guard_refusals: AtomicU64,
    pub overrides: AtomicU64,
    pub format_fallbacks: AtomicU64,
    pub llm_errors: AtomicU64,
    /// Maze decisions the teacher took over.
    pub teacher_fallbacks: AtomicU64,
}

impl Metrics {
    pub fn record_latency(&self, ms: u64) {
        self.latency_total_ms.fetch_add(ms, Ordering::Relaxed);
        self.latency_count.fetch_add(1, Ordering::Relaxed);
    }
}

pub struct App {
    pub config: Config,
    pub prompts: Prompts,
    pub registry: Registry,
    pub llm: Arc<dyn LlmClient>,
    pub llm_sem: Arc<Semaphore>,
    /// Model calls waiting for a slot.
    pub llm_waiting: AtomicUsize,
    pub store: Store,
    pub llm_up: AtomicBool,
    pub mongo_up: AtomicBool,
    pub metrics: Metrics,
    pub create_limiter: RateLimiter,
    pub visit_limiter: RateLimiter,
    pub shutting_down: AtomicBool,
    /// `None` when `FARM_ENABLED=false`.
    pub farm: Option<FarmModule>,
    /// `None` when `POST_ENABLED=false`.
    pub post: Option<Arc<Post>>,
    /// Game and farm loops still running, and a signal when the last one ends.
    pub runners: AtomicUsize,
    pub runners_done: Notify,
}

impl App {
    pub fn new(
        config: Config,
        prompts: Prompts,
        llm: Arc<dyn LlmClient>,
        store: Store,
        farm: Option<FarmModule>,
        post: Option<Arc<Post>>,
    ) -> AppState {
        let mock = config.llm_mode == LlmMode::Mock;
        Arc::new(App {
            llm_sem: Arc::new(Semaphore::new(config.llm_max_concurrency)),
            create_limiter: RateLimiter::per_minute(config.create_rate_per_min),
            visit_limiter: RateLimiter::per_minute(config.visit_rate_per_min),
            config,
            prompts,
            registry: Registry::default(),
            llm,
            llm_waiting: AtomicUsize::new(0),
            store,
            llm_up: AtomicBool::new(mock),
            mongo_up: AtomicBool::new(false),
            metrics: Metrics::default(),
            shutting_down: AtomicBool::new(false),
            farm,
            post,
            runners: AtomicUsize::new(0),
            runners_done: Notify::new(),
        })
    }

    pub fn llm_ready(&self) -> bool {
        self.config.llm_mode == LlmMode::Mock || self.llm_up.load(Ordering::Relaxed)
    }
}

/// Starts the background tasks: model and Mongo health every 10 s, the
/// janitor every second, the metrics log every minute, the shared farm, and the
/// belt of the post.
pub fn spawn_background(app: &AppState) {
    farm_runner::boot(app);
    if let Some(post) = &app.post {
        post.spawn();
    }

    if app.config.llm_mode == LlmMode::Http {
        let app = app.clone();
        tokio::spawn(async move {
            let client = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().expect("reqwest client");
            let url = llm_health_url(&app.config.llm_base_url);
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                let up = matches!(client.get(&url).send().await, Ok(r) if r.status().is_success());
                if app.llm_up.swap(up, Ordering::Relaxed) != up {
                    if up {
                        tracing::info!("model is up");
                    } else {
                        tracing::warn!(url = %url, "model is down");
                    }
                }
            }
        });
    }

    if app.store.db().is_some() {
        let app = app.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                let up = app.store.ping().await;
                if app.mongo_up.swap(up, Ordering::Relaxed) != up {
                    if up {
                        tracing::info!("mongo is up");
                    } else {
                        tracing::warn!("mongo is down");
                    }
                }
            }
        });
    }

    if let (Some(after), Some(_)) = (app.config.data_purge_after, app.store.db()) {
        let app = app.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(PURGE_EVERY);
            loop {
                tick.tick().await;
                let cutoff = chrono::Utc::now() - after;
                match app.store.purge_before(cutoff).await {
                    Ok((0, 0)) => {}
                    Ok((events, llm_calls)) => tracing::info!(events, llm_calls, "purged old events and model calls"),
                    Err(e) => tracing::warn!(error = %crate::store::mongo::short(&e), "purging old data failed"),
                }
            }
        });
    }

    let janitor = app.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut n: u64 = 0;
        loop {
            tick.tick().await;
            sweep(&janitor);
            if let Some(post) = &janitor.post {
                post.sweep();
            }
            n += 1;
            if n.is_multiple_of(60) {
                janitor.create_limiter.cleanup();
                janitor.visit_limiter.cleanup();
            }
        }
    });

    let metrics = app.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.tick().await;
        loop {
            tick.tick().await;
            log_metrics(&metrics);
            if let Some(post) = &metrics.post {
                post.log_metrics();
            }
        }
    });
}

/// Expires unstarted games, stops unwatched ones, forgets old ended ones.
pub fn sweep(app: &App) {
    for h in app.registry.all() {
        match h.status() {
            Status::Ready if h.age() >= READY_TIMEOUT => {
                if h.finish(EndReason::Expired) {
                    tracing::info!(game_id = %h.id, "game expired (never started)");
                }
            }
            Status::Queued | Status::Running => {
                if h.unwatched_for().is_some_and(|d| d >= DISCONNECT_GRACE) {
                    tracing::info!(game_id = %h.id, "nobody watching, stopping game");
                    h.request_stop(EndReason::Stopped);
                }
            }
            Status::Ended | Status::Expired if h.ended_for().is_some_and(|d| d >= KEEP_ENDED) => {
                app.registry.remove(&h.id);
            }
            _ => {}
        }
    }
}

fn log_metrics(app: &App) {
    let m = &app.metrics;
    let count = m.latency_count.swap(0, Ordering::Relaxed);
    let total = m.latency_total_ms.swap(0, Ordering::Relaxed);
    let active = app.registry.count(|_, s| matches!(s, Status::Queued | Status::Running));
    let ready = app.registry.count(|_, s| s == Status::Ready);
    tracing::info!(
        active_games = active,
        ready_games = ready,
        model_queue = app.llm_waiting.load(Ordering::Relaxed),
        model_calls = count,
        avg_model_latency_ms = total.checked_div(count).unwrap_or(0),
        guard_refusals = m.guard_refusals.swap(0, Ordering::Relaxed),
        overrides = m.overrides.swap(0, Ordering::Relaxed),
        format_fallbacks = m.format_fallbacks.swap(0, Ordering::Relaxed),
        llm_errors = m.llm_errors.swap(0, Ordering::Relaxed),
        teacher_fallbacks = m.teacher_fallbacks.swap(0, Ordering::Relaxed),
        "metrics (last minute)"
    );
}

/// SIGTERM: refuse new games, end every active game with `interrupted`, save
/// the farms, close the post, wait for the loops (max 5 s), then flush Mongo
/// (max 3 s).
pub async fn shutdown(app: &AppState) {
    app.shutting_down.store(true, Ordering::SeqCst);
    for h in app.registry.all() {
        match h.status() {
            Status::Ready => {
                h.finish(EndReason::Interrupted);
            }
            Status::Queued | Status::Running => h.request_stop(EndReason::Interrupted),
            _ => {}
        }
    }
    for farm in app.farm.iter().flat_map(FarmModule::all) {
        farm.request_stop(FarmStop::Shutdown);
    }
    if let Some(post) = &app.post {
        post.close();
    }
    let wait = async {
        loop {
            let done = app.runners_done.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            if app.runners.load(Ordering::SeqCst) == 0 {
                break;
            }
            done.await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(5), wait).await.is_err() {
        tracing::warn!("some loops did not stop in time");
    }
    app.store.flush(Duration::from_secs(3)).await;
}
