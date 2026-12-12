//! The game loop: one tokio task per game, not tied to any browser
//! connection. Events go to the game's buffer; viewers come and go.
//!
//! When the model is late, down or fails, the teacher decides that call. The
//! events are the same either way; who decided is only in the log and Mongo.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio::time::timeout_at;
use tracing::Instrument;

use super::guard;
use super::registry::{EndReason, GameHandle, Status};
use crate::config::{GuardMode, LlmMode};
use crate::llm::{ChatMessage, ChatRequest, Decision, LlmError};
use crate::maze::labels::guide;
use crate::maze::teacher::{expert_action, thought_for};
use crate::maze::{Dir, MazeGame, Trace, WalkMode, WalkResult, text};
use crate::state::AppState;
use crate::store::models::LlmCallDoc;

/// Model calls per round; a new round starts a clean conversation plus the map.
pub const STEPS_PER_ROUND: u32 = 16;
/// Rounds in a row without a single step before the game ends `limit`.
pub const MAX_IDLE_ROUNDS: u32 = 3;
/// Model calls per game (safety net) before the game ends `limit`.
pub const MAX_MODEL_CALLS: u32 = 200;
/// The same in cell mode (`/start-step`): one call per cell. A forest map
/// has about 140 path cells; searching all of it takes about 280 steps.
pub const MAX_MODEL_CALLS_CELL: u32 = 600;

pub fn max_model_calls(walk: WalkMode) -> u32 {
    match walk {
        WalkMode::Corridor => MAX_MODEL_CALLS,
        WalkMode::Cell => MAX_MODEL_CALLS_CELL,
    }
}
/// Refusals or bumps in a row (guard `refuse`) before a fresh round.
const MAX_BAD_IN_A_ROW: u32 = 2;

/// Who made a decision (`maze_llm_calls.source`). Never sent to the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Model,
    Mock,
    /// No answer before `LLM_DECISION_DEADLINE_MS`.
    TeacherTimeout,
    /// The model is down or its answer was an error.
    TeacherError,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Model => "model",
            Source::Mock => "mock",
            Source::TeacherTimeout => "teacher_timeout",
            Source::TeacherError => "teacher_error",
        }
    }

    fn is_teacher(self) -> bool {
        matches!(self, Source::TeacherTimeout | Source::TeacherError)
    }
}

pub fn spawn(app: AppState, handle: Arc<GameHandle>) {
    let span = tracing::info_span!("game", game_id = %handle.id);
    app.runners.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(
        async move {
            tracing::info!("game loop started");
            let reason = play(&app, &handle).await;
            handle.finish(reason);
            let stats = handle.with_state(|s| (s.game.steps, s.model_calls, s.rounds));
            tracing::info!(
                reason = reason.as_str(),
                steps = stats.0,
                model_calls = stats.1,
                rounds = stats.2,
                "game ended"
            );
            if app.runners.fetch_sub(1, Ordering::SeqCst) == 1 {
                app.runners_done.notify_waiters();
            }
        }
        .instrument(span),
    );
}

/// Waits until a stop is requested and returns its reason.
async fn stopped(stop: &mut watch::Receiver<Option<EndReason>>) -> EndReason {
    loop {
        if let Some(r) = *stop.borrow_and_update() {
            return r;
        }
        if stop.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

fn stop_requested(stop: &watch::Receiver<Option<EndReason>>) -> Option<EndReason> {
    *stop.borrow()
}

async fn play(app: &AppState, h: &Arc<GameHandle>) -> EndReason {
    let mut stop = h.stop_rx();
    if let Some(r) = stop_requested(&stop) {
        return r;
    }
    let cfg = &app.config;
    let walk = h.with_state(|s| s.walk);
    let max_calls = max_model_calls(walk);
    match walk {
        WalkMode::Corridor => h.emit("start", json!({ "round": 1 })),
        WalkMode::Cell => h.emit("start", json!({ "round": 1, "walk": walk })),
    };

    let mut calls: u32 = 0;
    let mut idle_rounds = 0;
    let mut round: u32 = 0;
    let mut last_round_end = "steps";
    let mut running = false;

    loop {
        round += 1;
        h.with_state(|s| s.rounds = round);
        if round > 1 {
            h.emit("round", json!({ "round": round, "reason": last_round_end }));
        }
        let prompt =
            h.with_state(|s| if round == 1 { text::first_prompt(&s.game) } else { text::round_prompt(&s.game) });
        let mut messages = vec![ChatMessage::system(&app.prompts.system), ChatMessage::user(prompt)];
        let mut progressed = false;
        let mut bad_in_a_row = 0;
        last_round_end = "steps";

        for _ in 0..STEPS_PER_ROUND {
            if let Some(r) = stop_requested(&stop) {
                return r;
            }
            if calls >= max_calls {
                return EndReason::Limit;
            }
            calls += 1;
            h.with_state(|s| s.model_calls = calls);
            h.emit("thinking", json!({ "call": calls }));

            let req = ChatRequest {
                model: cfg.llm_model.clone(),
                messages: messages.clone(),
                tools: app.prompts.tools.clone(),
                tool_choice: "auto",
                temperature: 0,
                max_tokens: cfg.llm_max_tokens,
                stream: false,
            };

            let t0 = Instant::now();
            let deadline = tokio::time::Instant::now() + cfg.llm_decision_deadline;
            let permit = match acquire(app, h, deadline, &mut stop).await {
                Ok(p) => p,
                Err(r) => return r,
            };
            if !running {
                running = true;
                h.with_state(|s| {
                    if s.status == Status::Queued {
                        s.status = Status::Running;
                    }
                });
                h.persist();
            }
            let game_now = h.with_state(|s| s.game.clone());
            let t_model = Instant::now();
            let (decision, source) = match decide(app, calls, permit, deadline, &req, &game_now, &mut stop).await {
                Ok(d) => d,
                Err(r) => return r,
            };
            // Stored per call: the whole wait. Averages: only real answers.
            let latency = t0.elapsed().as_millis() as u64;
            let model_latency = t_model.elapsed().as_millis() as u64;
            if source.is_teacher() {
                app.metrics.teacher_fallbacks.fetch_add(1, Ordering::Relaxed);
            } else {
                app.metrics.record_latency(model_latency);
            }
            h.with_state(|s| {
                if source.is_teacher() {
                    s.llm.teacher_fallbacks += 1;
                } else {
                    s.llm.latency_total_ms += model_latency;
                    s.llm.latency_count += 1;
                }
                if decision.format_fallback {
                    s.llm.format_fallbacks += 1;
                }
            });
            if decision.format_fallback {
                app.metrics.format_fallbacks.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(call = calls, "model wrote the tool call as text (format_fallback)");
            }

            let Some(chosen) = decision.direction else {
                tracing::info!(call = calls, "no move in the answer, round ends");
                save_llm_call(app, h, calls, round, &req, &decision, source, None, "none", latency);
                last_round_end = "no_tool_call";
                break;
            };

            // Guard.
            let (hint_dir, wasted) = h.with_state(|s| (guide(&s.game).map(|g| g.dir), guard::check(&s.game, chosen)));
            let mut dir = chosen;
            let mut overridden = false;
            let mut guard_tag = "none";
            match (cfg.maze_guard, wasted) {
                (GuardMode::Refuse, Some(w)) => {
                    h.with_state(|s| s.llm.guard_refusals += 1);
                    app.metrics.guard_refusals.fetch_add(1, Ordering::Relaxed);
                    emit_thought(h, calls, &decision.content);
                    h.emit("refused", json!({ "call": calls, "dir": chosen, "reason": w.reason }));
                    let message = text::refused_message(chosen, w.reason, &w.choices);
                    messages.push(ChatMessage::assistant(decision.content.clone(), calls, chosen));
                    messages.push(ChatMessage::tool(calls, chosen, text::tool_content("refused", &message)));
                    save_llm_call(app, h, calls, round, &req, &decision, source, Some(chosen), "refused", latency);
                    bad_in_a_row += 1;
                    if bad_in_a_row >= MAX_BAD_IN_A_ROW {
                        last_round_end = "guard";
                        break;
                    }
                    continue;
                }
                (GuardMode::Override, Some(_)) => {
                    dir = h.with_state(|s| expert_action(&s.game).0);
                    overridden = dir != chosen;
                    if overridden {
                        guard_tag = "overridden";
                        h.with_state(|s| s.llm.overrides += 1);
                        app.metrics.overrides.fetch_add(1, Ordering::Relaxed);
                    }
                }
                _ => {}
            }

            emit_thought(h, calls, &decision.content);
            let outcome = h.with_state(|s| s.game.walk_up_to(dir, walk.max_cells()));
            for t in &outcome.trace {
                match t {
                    Trace::Step { pos, t_ms, revealed } => {
                        h.emit("step", json!({ "x": pos.x, "y": pos.y, "t_ms": t_ms, "revealed": revealed }));
                    }
                    Trace::Bump { pos, dir, t_ms } => {
                        h.emit("bump", json!({ "x": pos.x, "y": pos.y, "dir": dir, "t_ms": t_ms }));
                    }
                }
            }
            let pos = h.with_state(|s| s.game.pos);
            h.emit(
                "move",
                json!({
                    "call": calls,
                    "dir": dir,
                    "result": outcome.result.as_str(),
                    "cells": outcome.cells,
                    "pos": pos,
                    "guided": hint_dir == Some(dir),
                    "overridden": overridden,
                }),
            );
            messages.push(ChatMessage::assistant(decision.content.clone(), calls, dir));
            messages.push(ChatMessage::tool(calls, dir, text::tool_content(outcome.result.as_str(), &outcome.message)));
            save_llm_call(app, h, calls, round, &req, &decision, source, Some(dir), guard_tag, latency);

            match outcome.result {
                WalkResult::Exit => return EndReason::Exit,
                WalkResult::Stopped => return EndReason::Stopped,
                WalkResult::Moved => {
                    progressed = true;
                    bad_in_a_row = 0;
                }
                WalkResult::Wall => bad_in_a_row += 1,
            }
            if cfg.maze_guard == GuardMode::Refuse && bad_in_a_row >= MAX_BAD_IN_A_ROW {
                last_round_end = "guard";
                break;
            }
        }

        if progressed {
            idle_rounds = 0;
        } else {
            idle_rounds += 1;
            if idle_rounds >= MAX_IDLE_ROUNDS {
                return EndReason::Limit;
            }
        }
    }
}

fn emit_thought(h: &GameHandle, call: u32, content: &str) {
    if !content.is_empty() {
        h.emit("thought", json!({ "call": call, "text": content }));
    }
}

/// A model slot. Waiting viewers get `queued` with their place in line.
/// `None`: no slot before the deadline, or the model is down.
async fn acquire(
    app: &AppState,
    h: &GameHandle,
    deadline: tokio::time::Instant,
    stop: &mut watch::Receiver<Option<EndReason>>,
) -> Result<Option<OwnedSemaphorePermit>, EndReason> {
    if !app.llm_ready() {
        return Ok(None);
    }
    if let Ok(p) = app.llm_sem.clone().try_acquire_owned() {
        return Ok(Some(p));
    }
    let position = app.llm_waiting.fetch_add(1, Ordering::SeqCst) + 1;
    h.emit("queued", json!({ "position": position }));
    let res = tokio::select! {
        p = timeout_at(deadline, app.llm_sem.clone().acquire_owned()) => match p {
            Ok(Ok(p)) => Ok(Some(p)),
            Ok(Err(_)) => Err(EndReason::Interrupted),
            Err(_) => Ok(None),
        },
        r = stopped(stop) => Err(r),
    };
    app.llm_waiting.fetch_sub(1, Ordering::SeqCst);
    res
}

/// One decision: the model's, or the teacher's when the model has no slot,
/// fails, or does not answer before the deadline. Dropping the late call closes
/// the connection, so llama-server stops working on it.
async fn decide(
    app: &AppState,
    call: u32,
    permit: Option<OwnedSemaphorePermit>,
    deadline: tokio::time::Instant,
    req: &ChatRequest,
    game: &MazeGame,
    stop: &mut watch::Receiver<Option<EndReason>>,
) -> Result<(Decision, Source), EndReason> {
    let res = match &permit {
        Some(_) => tokio::select! {
            r = timeout_at(deadline, app.llm.decide(req, game)) => r.unwrap_or(Err(LlmError::Timeout)),
            r = stopped(stop) => return Err(r),
        },
        None if app.llm_ready() => Err(LlmError::Timeout),
        None => Err(LlmError::Unreachable("health check failed".into())),
    };
    drop(permit);
    let error = match res {
        Ok(d) if app.config.llm_mode == LlmMode::Mock => return Ok((d, Source::Mock)),
        Ok(d) => return Ok((d, Source::Model)),
        Err(e) => e,
    };
    app.metrics.llm_errors.fetch_add(1, Ordering::Relaxed);
    tracing::warn!(call, code = error.code(), error = %error, "no answer from the model, the teacher decides");
    let source = if matches!(error, LlmError::Timeout) { Source::TeacherTimeout } else { Source::TeacherError };
    Ok((teacher_decision(game), source))
}

/// The teacher's move with a sentence from the training data.
fn teacher_decision(game: &MazeGame) -> Decision {
    let (dir, kind) = expert_action(game);
    let content = thought_for(dir, kind, &mut rand::thread_rng());
    Decision { content, direction: Some(dir), format_fallback: false }
}

#[allow(clippy::too_many_arguments)]
fn save_llm_call(
    app: &AppState,
    h: &GameHandle,
    call: u32,
    round: u32,
    req: &ChatRequest,
    decision: &Decision,
    source: Source,
    dir: Option<Dir>,
    guard: &str,
    latency_ms: u64,
) {
    if !app.config.store_llm_calls {
        return;
    }
    h.store().save_llm_call(LlmCallDoc {
        id: bson::oid::ObjectId::new(),
        game_id: h.id.to_string(),
        call: call as i64,
        round: round as i64,
        request_messages: bson::to_bson(&req.messages).unwrap_or(bson::Bson::Null),
        response_content: decision.content.clone(),
        tool_name: dir.map(|d| d.tool_name().to_string()),
        format_fallback: decision.format_fallback,
        guard: guard.to_string(),
        source: source.as_str().to_string(),
        latency_ms: latency_ms as i64,
        ts: bson::DateTime::now(),
    });
}
