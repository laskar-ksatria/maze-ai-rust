//! The life of a farm: one tokio task per farm moves time, asks for decisions
//! and tells the viewers. The robot never stops working: when the model is
//! late, down or wrong, the teacher decides.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::SecondsFormat;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout_at};
use tracing::Instrument;

use super::farm_registry::{
    FarmHandle, FarmModule, FarmStop, Live, MAIN, Quality, crop_json, feeder_json, needs_json, time_json,
};
use crate::config::FarmMode;
use crate::farm::parse::{Answer, Source, Verdict, judge, read_answer, teacher_verdict};
use crate::farm::prompt::state_prompt;
use crate::farm::world::{FarmState, TICK_MS, Tasks, WorldEvent};
use crate::farm::{Tool, teacher};
use crate::llm::LlmError;
use crate::llm::types::ResponseMessage;
use crate::state::AppState;
use crate::store::models::{FarmDayDoc, FarmDecisionDoc, TeacherDoc};
use crate::store::mongo::short;

/// Ticks run at once when the farm is behind, so a busy CPU does not slow
/// down farm time.
const MAX_TICKS_AT_ONCE: u32 = 25;
const CLOCK_EVERY: Duration = Duration::from_secs(1);
const NEEDS_EVERY: Duration = Duration::from_secs(2);
const METRICS_EVERY: Duration = Duration::from_secs(60);
/// A `per_session` farm nobody watches for this long makes room for others.
const ABANDONED_AFTER: Duration = Duration::from_secs(600);

/// Counts a task that shutdown has to wait for.
struct Running(AppState);

impl Running {
    fn new(app: &AppState) -> Running {
        app.runners.fetch_add(1, Ordering::SeqCst);
        Running(app.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.runners.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.runners_done.notify_waiters();
        }
    }
}

// ----- start -----

/// Checks the farm model every 10 s, and starts the shared farm.
pub fn boot(app: &AppState) {
    let Some(module) = &app.farm else { return };
    if let Some(llm) = module.llm.clone() {
        let app = app.clone();
        tokio::spawn(async move {
            let Some(module) = &app.farm else { return };
            let mut tick = interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                let up = llm.healthy().await;
                if module.llm_up.swap(up, Ordering::Relaxed) != up {
                    if up {
                        tracing::info!("farm model is up");
                    } else {
                        tracing::warn!(url = %app.config.farm.llm_base_url, "farm model is down, the teacher decides");
                    }
                }
            }
        });
    }
    if app.config.farm.mode == FarmMode::Shared {
        tokio::spawn(start_shared(app.clone()));
    }
}

/// The shared farm continues from Mongo. While Mongo does not answer, a fresh
/// one runs unsaved, so the saved farm is never overwritten by accident.
async fn start_shared(app: AppState) {
    let Some(module) = &app.farm else { return };
    let store = app.store.clone();
    let loaded = app.store.find_farm(MAIN).await;
    let farm = match loaded {
        Ok(Some(doc)) if doc.state.is_valid() => {
            tracing::info!(farm_id = MAIN, day = doc.state.day(), "continuing the saved farm");
            FarmHandle::continued(store, doc)
        }
        Ok(found) => {
            if found.is_some() {
                tracing::warn!(farm_id = MAIN, "the saved farm does not fit this map, starting a new one");
            }
            FarmHandle::shared(store, true)
        }
        Err(e) => {
            tracing::warn!(farm_id = MAIN, error = %short(&e), "saved farm not readable yet, starting an unsaved one");
            let farm = FarmHandle::shared(store, false);
            tokio::spawn(find_saved(app.clone(), farm.clone()));
            farm
        }
    };
    module.insert(farm.clone());
    spawn(&app, farm);
}

async fn find_saved(app: AppState, farm: Arc<FarmHandle>) {
    let mut wait = Duration::from_secs(5);
    loop {
        tokio::time::sleep(wait).await;
        match app.store.find_farm(MAIN).await {
            Ok(Some(doc)) if doc.state.is_valid() => {
                tracing::info!(farm_id = MAIN, "saved farm found, continuing it");
                return farm.take_over(doc);
            }
            Ok(_) => return farm.with_live(|live| live.may_save = true),
            Err(e) => tracing::warn!(farm_id = MAIN, error = %short(&e), "saved farm still not readable"),
        }
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}

pub fn spawn(app: &AppState, farm: Arc<FarmHandle>) {
    let span = tracing::info_span!("farm", farm_id = %farm.id);
    let running = Running::new(app);
    // Started while the server was already going down.
    if app.shutting_down.load(Ordering::SeqCst) {
        farm.request_stop(FarmStop::Shutdown);
    }
    let app = app.clone();
    tokio::spawn(
        async move {
            let _running = running;
            tracing::info!("farm started");
            let why = run(&app, &farm).await;
            finish(&app, &farm, why);
            tracing::info!(reason = ?why, "farm stopped");
        }
        .instrument(span),
    );
}

fn finish(app: &AppState, farm: &FarmHandle, why: FarmStop) {
    if why == FarmStop::Stopped {
        farm.save_as(Some("stopped"));
        farm.with_live(|live| live.emit("end", json!({ "reason": "stopped" })));
        if let Some(module) = &app.farm {
            module.remove(&farm.id);
        }
    } else {
        farm.save();
    }
    // Ends every stream; a browser connects again by itself after a restart.
    farm.with_live(|live| live.log.close());
}

async fn stopped(stop: &mut watch::Receiver<Option<FarmStop>>) -> FarmStop {
    match stop.wait_for(|why| why.is_some()).await {
        Ok(why) => why.unwrap_or(FarmStop::Shutdown),
        Err(_) => FarmStop::Shutdown,
    }
}

// ----- the loop -----

/// How many ticks are due. Real time and farm time run at the same pace.
struct Pace {
    tick: Duration,
    next: Instant,
}

impl Pace {
    fn new(tick: Duration) -> Pace {
        Pace { tick, next: Instant::now() + tick }
    }

    fn due(&mut self) -> u32 {
        let now = Instant::now();
        let mut n = 0;
        while self.next <= now && n < MAX_TICKS_AT_ONCE {
            self.next += self.tick;
            n += 1;
        }
        n
    }
}

/// True every `period`.
struct Every {
    period: Duration,
    last: Instant,
}

impl Every {
    fn new(period: Duration) -> Every {
        Every { period, last: Instant::now() }
    }

    fn due(&mut self) -> bool {
        let due = self.last.elapsed() >= self.period;
        if due {
            self.last = Instant::now();
        }
        due
    }
}

async fn run(app: &AppState, farm: &Arc<FarmHandle>) -> FarmStop {
    let cfg = &app.config.farm;
    let Some(module) = &app.farm else { return FarmStop::Shutdown };
    let d = Decider { app, module, farm };
    let mut stop = farm.stop_rx();
    let mut wake = interval(cfg.tick_every.max(Duration::from_millis(1)));
    wake.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut pace = Pace::new(cfg.tick_every);
    let mut pending: Option<Pending> = None;
    let (mut clock, mut needs) = (Every::new(CLOCK_EVERY), Every::new(NEEDS_EVERY));
    let (mut save, mut metrics) = (Every::new(cfg.snapshot_every), Every::new(METRICS_EVERY));

    loop {
        tokio::select! {
            biased;
            why = stopped(&mut stop) => return why,
            reply = replied(&mut pending) => {
                if let Some(p) = pending.take() {
                    d.answered(p, reply);
                }
            }
            _ = wake.tick() => {}
        }

        // The farm was reset: whoever is still thinking thinks about the old one.
        let generation = farm.with_live(|live| live.generation);
        if let Some(old) = pending.take_if(|p| p.generation != generation) {
            old.task.abort();
        }

        let idle = farm.unwatched_for();
        if farm.mode == FarmMode::PerSession && idle.is_some_and(|t| t >= ABANDONED_AFTER) {
            tracing::info!("nobody came back, stopping the farm");
            return FarmStop::Stopped;
        }
        if farm.with_live(|live| live.paused) {
            if idle.is_some() {
                continue;
            }
            farm.with_live(|live| {
                live.paused = false;
                live.emit("resumed", json!({}));
            });
            tracing::info!("someone is watching, farm resumed");
            pace = Pace::new(cfg.tick_every);
        } else if cfg.pause_when_idle && pending.is_none() && idle.is_some_and(|t| t >= cfg.idle_after) {
            farm.with_live(|live| {
                live.paused = true;
                live.emit("paused", json!({}));
            });
            farm.save();
            tracing::info!("nobody is watching, farm paused");
            continue;
        }

        let ticks = pace.due();
        if ticks > 0 {
            farm.with_live(|live| {
                for _ in 0..ticks {
                    for event in live.farm.tick(pending.is_some()) {
                        if event == WorldEvent::Decide {
                            pending = d.ask(live);
                        } else {
                            d.tell(live, event);
                        }
                    }
                }
            });
        }
        if clock.due() {
            farm.with_live(|live| live.emit("clock", time_json(&live.farm.state)));
        }
        if needs.due() {
            farm.with_live(|live| live.emit("needs", needs_json(&live.farm.state)));
        }
        if save.due() {
            farm.save();
        }
        if metrics.due() {
            log_metrics(farm);
        }
    }
}

// ----- decisions -----

/// An answer, or why there is none.
enum Reply {
    Mock,
    Model {
        result: Result<ResponseMessage, LlmError>,
        latency_ms: i64,
    },
    /// No answer before the deadline.
    Late,
    /// The health check says the model is down, so it was not asked.
    Down,
}

/// A decision somebody is thinking about.
struct Pending {
    generation: u64,
    deadline: Instant,
    question: Question,
    task: JoinHandle<Reply>,
}

/// The situation the decision is about.
struct Question {
    call: i64,
    t: f64,
    day: i64,
    prompt: String,
    teacher: TeacherDoc,
}

impl Question {
    fn new(call: i64, farm: &FarmState) -> Question {
        let d = teacher::decide(farm);
        Question {
            call,
            t: farm.t,
            day: farm.day(),
            prompt: state_prompt(farm),
            teacher: TeacherDoc { tool: d.task.tool.as_str().into(), args: to_bson(&d.args()) },
        }
    }
}

/// Waits for the answer until the deadline; forever without a question.
async fn replied(pending: &mut Option<Pending>) -> Reply {
    match pending {
        None => std::future::pending().await,
        Some(p) => match timeout_at(p.deadline, &mut p.task).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) | Err(_) => Reply::Late,
        },
    }
}

struct Decider<'a> {
    app: &'a AppState,
    module: &'a FarmModule,
    farm: &'a Arc<FarmHandle>,
}

impl Decider<'_> {
    /// Asks for a decision. `None` when it was already made (mock without a
    /// delay, or the model is down).
    fn ask(&self, live: &mut Live) -> Option<Pending> {
        live.calls += 1;
        live.emit("thinking", json!({ "call": live.calls }));
        let question = Question::new(live.calls, &live.farm.state);
        let cfg = &self.app.config.farm;
        let mut deadline = Instant::now() + cfg.decision_deadline;

        let task = match &self.module.llm {
            None if self.app.config.mock_delay.is_zero() => {
                self.settle_now(live, question, Reply::Mock);
                return None;
            }
            None => {
                let delay = self.app.config.mock_delay;
                deadline += delay;
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    Reply::Mock
                })
            }
            Some(_) if !self.module.llm_ready() => {
                self.settle_now(live, question, Reply::Down);
                return None;
            }
            Some(llm) => {
                let (llm, sem) = (llm.clone(), self.module.llm_sem.clone());
                let req = self.module.spec.request(&cfg.llm_model, cfg.llm_max_tokens, question.prompt.clone());
                tokio::spawn(async move {
                    // Without a free slot before the deadline the answer would
                    // be useless: do not bother the model.
                    let Ok(Ok(_permit)) = timeout_at(deadline, sem.acquire_owned()).await else { return Reply::Late };
                    let asked = Instant::now();
                    let result = llm.chat(&req).await;
                    Reply::Model { result, latency_ms: asked.elapsed().as_millis() as i64 }
                })
            }
        };
        Some(Pending { generation: live.generation, deadline, question, task })
    }

    fn settle_now(&self, live: &mut Live, question: Question, reply: Reply) {
        if let Some(doc) = self.settle(live, question, reply) {
            self.app.store.save_farm_decision(doc);
        }
    }

    /// The answer arrived, or the deadline passed.
    fn answered(&self, p: Pending, reply: Reply) {
        self.farm.with_live(|live| {
            if live.generation != p.generation {
                return p.task.abort();
            }
            let late = matches!(reply, Reply::Late) && !p.task.is_finished();
            match self.settle(live, p.question, reply) {
                // The model is still busy with it: keep the answer for analysis.
                Some(doc) if late => self.record_late(doc, p.task),
                Some(doc) => self.app.store.save_farm_decision(doc),
                None => p.task.abort(),
            }
        });
    }

    /// Checks the reply against the farm as it is now and starts the task.
    /// Returns what to store (`None` when `FARM_STORE_DECISIONS` is off).
    fn settle(&self, live: &mut Live, q: Question, reply: Reply) -> Option<FarmDecisionDoc> {
        let (farm, rng) = live.farm.split();
        let mut answer = Answer::default();
        let mut content = None;
        let mut latency = None;
        let verdict = match reply {
            Reply::Mock => teacher_verdict(farm, Source::Mock, "ok", rng),
            Reply::Late => teacher_verdict(farm, Source::TeacherTimeout, "deadline", rng),
            Reply::Down => teacher_verdict(farm, Source::TeacherTimeout, "llm_down", rng),
            Reply::Model { result: Err(e), .. } => {
                tracing::warn!(call = q.call, error = %e, "farm model call failed, the teacher decides");
                teacher_verdict(farm, Source::TeacherTimeout, e.code(), rng)
            }
            Reply::Model { result: Ok(message), latency_ms } => {
                answer = read_answer(&message);
                content = Some(message.content.unwrap_or_default());
                latency = Some(latency_ms);
                judge(farm, &answer, rng)
            }
        };
        if verdict.source == Source::TeacherInvalid || verdict.route_corrected {
            tracing::info!(call = q.call, reason = verdict.reason, "model answer not used as it is");
        }

        live.farm.start_task(verdict.task, &verdict.legs);
        let decision = json!({
            "call": q.call,
            "source": verdict.source.as_str(),
            "thought": verdict.thought,
            "tool": verdict.task.tool,
            "target": verdict.task.target,
            "route": verdict.route(),
            "route_corrected": verdict.route_corrected,
            "latency_ms": latency,
        });
        live.last_decision = decision.clone();
        live.emit("decision", decision);
        if verdict.task.tool != Tool::Wait {
            live.emit("robot", json!(live.farm.state.robot.info()));
        }
        live.emit("needs", needs_json(&live.farm.state));
        count(&mut live.today, &verdict, &answer, latency);
        count(&mut live.minute, &verdict, &answer, latency);

        self.app.config.farm.store_decisions.then(|| FarmDecisionDoc {
            id: bson::oid::ObjectId::new(),
            farm_id: self.farm.id.clone(),
            call: q.call,
            t: q.t,
            day: q.day,
            ts: bson::DateTime::now(),
            prompt: q.prompt,
            response_content: content,
            model_args: answer.tool.is_some().then(|| to_bson(&answer.args)),
            model_tool: answer.tool,
            source: verdict.source.as_str().into(),
            reason: verdict.reason.into(),
            route_corrected: verdict.route_corrected,
            format_fallback: answer.format_fallback,
            teacher: q.teacher,
            latency_ms: latency,
            late: false,
        })
    }

    /// Stores the decision once the late answer is there (the HTTP timeout
    /// ends the wait), or at shutdown.
    fn record_late(&self, mut doc: FarmDecisionDoc, mut task: JoinHandle<Reply>) {
        let running = Running::new(self.app);
        let store = self.app.store.clone();
        let mut stop = self.farm.stop_rx();
        tokio::spawn(async move {
            let _running = running;
            let reply = tokio::select! {
                r = &mut task => r.ok(),
                _ = stopped(&mut stop) => {
                    task.abort();
                    None
                }
            };
            if let Some(Reply::Model { result: Ok(message), latency_ms }) = reply {
                let answer = read_answer(&message);
                doc.late = true;
                doc.latency_ms = Some(latency_ms);
                doc.response_content = Some(message.content.unwrap_or_default());
                doc.model_args = answer.tool.is_some().then(|| to_bson(&answer.args));
                doc.model_tool = answer.tool;
                doc.format_fallback = answer.format_fallback;
            }
            store.save_farm_decision(doc);
        });
    }

    // ----- events -----

    /// Tells the viewers what a tick changed.
    fn tell(&self, live: &mut Live, event: WorldEvent) {
        let s = &live.farm.state;
        let (kind, data) = match event {
            WorldEvent::Crop(i) => ("crop", crop_json(&s.crops[i])),
            WorldEvent::Feeder(i) => ("feeder", feeder_json(&s.feeders[i])),
            WorldEvent::Step(cell) => ("step", json!({ "x": cell.x, "y": cell.y, "t_ms": s.t as i64 })),
            WorldEvent::Act(task) => {
                ("act", json!({ "tool": task.tool, "target": task.target, "dur_ms": task.tool.duration_ms() as i64 }))
            }
            WorldEvent::Robot => ("robot", json!(s.robot.info())),
            WorldEvent::DayEnd { day, tasks } => ("day_end", self.end_day(&mut live.today, day, tasks)),
            WorldEvent::Decide => return,
        };
        live.emit(kind, data);
    }

    /// Stores the numbers of the day and starts counting again.
    fn end_day(&self, today: &mut Quality, day: i64, tasks: Tasks) -> Value {
        let q = std::mem::take(today);
        let latency = q.latency();
        let started_at = q.since.to_rfc3339_opts(SecondsFormat::Secs, true);
        let ended_at = today.since.to_rfc3339_opts(SecondsFormat::Secs, true);
        let summary = json!({
            "farm_id": self.farm.id,
            "day": day,
            "started_at": started_at,
            "ended_at": ended_at,
            "tasks": tasks,
            "decisions": q.counts.decisions,
            "by_source": q.counts.by_source,
            "route_corrected": q.counts.route_corrected,
            "format_fallback": q.counts.format_fallback,
            "latency_ms": latency,
        });
        tracing::info!(
            day,
            tasks = tasks.work(),
            decisions = q.counts.decisions,
            model = q.counts.by_source.model,
            route_corrected = q.counts.route_corrected,
            "farm day ended"
        );
        self.app.store.save_farm_day(FarmDayDoc {
            id: bson::oid::ObjectId::new(),
            farm_id: self.farm.id.clone(),
            day,
            started_at: bson::DateTime::from_chrono(q.since),
            ended_at: bson::DateTime::from_chrono(today.since),
            tasks,
            quality: q.counts,
            latency_ms: latency,
        });
        summary
    }
}

fn count(q: &mut Quality, verdict: &Verdict, answer: &Answer, latency_ms: Option<i64>) {
    let c = &mut q.counts;
    c.decisions += 1;
    *match verdict.source {
        Source::Model => &mut c.by_source.model,
        Source::TeacherTimeout => &mut c.by_source.teacher_timeout,
        Source::TeacherInvalid => &mut c.by_source.teacher_invalid,
        Source::Mock => &mut c.by_source.mock,
    } += 1;
    c.route_corrected += i64::from(verdict.route_corrected);
    c.format_fallback += i64::from(answer.format_fallback);
    q.latencies_ms.extend(latency_ms);
}

fn to_bson<T: serde::Serialize>(v: &T) -> bson::Bson {
    bson::to_bson(v).unwrap_or(bson::Bson::Null)
}

fn log_metrics(farm: &FarmHandle) {
    let q = farm.with_live(|live| std::mem::take(&mut live.minute));
    let latency = q.latency();
    let percent = |n: i64| (n * 100).checked_div(q.counts.decisions).unwrap_or(0);
    let by = &q.counts.by_source;
    tracing::info!(
        decisions = q.counts.decisions,
        model_pct = percent(by.model),
        teacher_timeout_pct = percent(by.teacher_timeout),
        teacher_invalid_pct = percent(by.teacher_invalid),
        route_corrected = q.counts.route_corrected,
        format_fallback = q.counts.format_fallback,
        avg_latency_ms = latency.avg,
        p95_latency_ms = latency.p95,
        viewers = farm.viewers(),
        "farm metrics (last minute)"
    );
}

const _: () = assert!(TICK_MS == 40.0, "config::FARM_TICK is the same 40 ms");
