//! Full games over HTTP + SSE with `MockLlm`.

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::{SseEvent, start, start_with_llm};
use pixel_maze_backend::config::{Config, GuardMode};
use pixel_maze_backend::llm::{ChatRequest, Decision, LlmClient, LlmError};
use pixel_maze_backend::maze::MazeGame;
use pixel_maze_backend::store::WriteOp;
use pixel_maze_backend::store::models::LlmCallDoc;
use serde_json::Value;
use uuid::Uuid;

/// Ids of numbered events must run 1, 2, 3, ... without gaps or repeats.
fn assert_contiguous(events: &[SseEvent], from: u64) {
    let ids: Vec<u64> = events.iter().filter_map(|e| e.id).collect();
    let expected: Vec<u64> = (from..from + ids.len() as u64).collect();
    assert_eq!(ids, expected, "event ids must be contiguous");
}

fn kinds(events: &[SseEvent]) -> Vec<&str> {
    events.iter().map(|e| e.event.as_str()).collect()
}

#[tokio::test]
async fn full_game_reaches_the_exit_and_is_stored() {
    let mut srv = start(Config::for_tests()).await;
    let session = Uuid::new_v4();
    let snap = srv.create(session).await;
    assert_eq!(snap["status"], "ready");
    assert_eq!(snap["level"], "forest");
    assert_eq!((snap["width"].as_u64(), snap["height"].as_u64()), (Some(21), Some(15)));
    assert_eq!(snap["stats"]["steps"], 0);
    assert!(snap["reason"].is_null());
    assert_eq!(snap["walk"], "corridor");
    let id = snap["game_id"].as_str().unwrap().to_string();

    let mut sse = srv.stream(&id, None).await;
    let first = sse.next().await.unwrap();
    assert_eq!(first.event, "snapshot");
    assert_eq!(first.id, None, "snapshot carries no id");
    srv.start_game(session, &id).await;

    let events = sse.collect().await;
    assert_contiguous(&events, 1);
    let k = kinds(&events);
    assert_eq!(k[0], "start");
    assert_eq!(events[0].data, serde_json::json!({ "round": 1 }), "/start: same start event as before");
    assert_eq!(*k.last().unwrap(), "end", "stream closes right after end");
    let end = &events.last().unwrap().data;
    assert_eq!(end["reason"], "exit");
    assert!(end["stats"]["steps"].as_u64().unwrap() >= snap["shortest_path"].as_u64().unwrap());

    // Every decision: thinking -> (thought) -> step/bump... -> move.
    let mut last_thinking = 0;
    let mut t_ms = 0;
    for e in &events {
        match e.event.as_str() {
            "thinking" => last_thinking = e.data["call"].as_u64().unwrap(),
            "thought" | "move" => assert_eq!(e.data["call"].as_u64().unwrap(), last_thinking),
            "step" => {
                let t = e.data["t_ms"].as_u64().unwrap();
                assert!(t > t_ms, "t_ms grows");
                t_ms = t;
                for cell in e.data["revealed"].as_array().unwrap() {
                    let v = cell[2].as_i64().unwrap();
                    assert!(v == 0 || v == 1);
                }
            }
            _ => {}
        }
    }
    let moves: Vec<&SseEvent> = events.iter().filter(|e| e.event == "move").collect();
    assert!(!moves.is_empty());
    assert_eq!(moves.last().unwrap().data["result"], "exit");
    assert_eq!(end["stats"]["game_ms"].as_u64().unwrap(), t_ms, "game_ms = time of the last step (no bumps)");

    // The snapshot now says ended/exit.
    let res = srv.get(&format!("/api/games/{id}"), session).send().await.unwrap();
    let snap: Value = res.json().await.unwrap();
    assert_eq!(snap["status"], "ended");
    assert_eq!(snap["reason"], "exit");
    assert_eq!(snap["pos"], snap["exit"]);
    assert_eq!(snap["walk"], "corridor");
    assert!(
        events.iter().any(|e| e.event == "move" && e.data["cells"].as_u64().unwrap() > 1),
        "/start still follows corridors"
    );

    // History lists it.
    let list: Value = srv.get("/api/games?limit=5", session).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["games"][0]["game_id"], id.as_str());
    assert_eq!(list["games"][0]["reason"], "exit");

    // Mongo would receive the game, every event, every model call and the session.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let writes = srv.drain_writes();
    let last_game =
        writes.iter().filter_map(|w| if let WriteOp::Game(g) = w { Some(g) } else { None }).next_back().unwrap();
    assert_eq!(last_game.status, "ended");
    assert_eq!(last_game.reason.as_deref(), Some("exit"));
    assert_eq!(last_game.llm.mode, "mock");
    let stored_events = writes.iter().filter(|w| matches!(w, WriteOp::Event(_))).count();
    assert_eq!(stored_events, events.len());
    let llm_calls = writes.iter().filter(|w| matches!(w, WriteOp::LlmCall(_))).count();
    assert_eq!(llm_calls as u64, end["stats"]["model_calls"].as_u64().unwrap());
    assert!(writes.iter().any(|w| matches!(w, WriteOp::Session(_))));

    // A stream opened after the end replays from the buffer and closes.
    let replay = srv.stream(&id, Some(0)).await.collect().await;
    assert_eq!(replay[0].event, "snapshot");
    assert_eq!(replay.len(), events.len() + 1);
}

#[tokio::test]
async fn start_step_moves_one_cell_per_model_call() {
    let mut srv = start(Config::for_tests()).await;
    let session = Uuid::new_v4();
    let snap = srv.create(session).await;
    let id = snap["game_id"].as_str().unwrap().to_string();

    // Owner only.
    let res = srv.post(&format!("/api/games/{id}/start-step"), Uuid::new_v4()).send().await.unwrap();
    assert_eq!(res.status(), 403);

    let mut sse = srv.stream(&id, None).await;
    assert_eq!(sse.next().await.unwrap().event, "snapshot");
    let body = srv.start_game_step(session, &id).await;
    assert_eq!(body, serde_json::json!({ "status": "queued", "walk": "cell" }));
    // Only once, by either endpoint.
    for path in ["start-step", "start"] {
        let res = srv.post(&format!("/api/games/{id}/{path}"), session).send().await.unwrap();
        assert_eq!(res.status(), 409, "{path} after start-step");
    }

    let events = sse.collect().await;
    assert_contiguous(&events, 1);
    assert_eq!(events[0].event, "start");
    assert_eq!(events[0].data, serde_json::json!({ "round": 1, "walk": "cell" }));
    let end = &events.last().unwrap().data;
    assert_eq!(end["reason"], "exit");

    // Every decision moves at most one cell, and streams exactly that many steps.
    let mut steps_since_move = 0;
    let mut moves = 0;
    for e in &events {
        match e.event.as_str() {
            "step" => steps_since_move += 1,
            "move" => {
                let cells = e.data["cells"].as_u64().unwrap();
                assert!(cells <= 1, "call {} moved {cells} cells", e.data["call"]);
                assert_eq!(steps_since_move, cells);
                steps_since_move = 0;
                moves += 1;
            }
            _ => {}
        }
    }
    let steps = events.iter().filter(|e| e.event == "step").count() as u64;
    assert_eq!(steps, end["stats"]["steps"].as_u64().unwrap(), "the teacher never bumps");
    assert_eq!(moves, end["stats"]["model_calls"].as_u64().unwrap(), "one model call per cell");
    assert!(steps >= snap["shortest_path"].as_u64().unwrap());

    let snap: Value = srv.get(&format!("/api/games/{id}"), session).send().await.unwrap().json().await.unwrap();
    assert_eq!(snap["walk"], "cell");
    let list: Value = srv.get("/api/games?limit=5", session).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["games"][0]["walk"], "cell");

    tokio::time::sleep(Duration::from_millis(50)).await;
    let last_game = srv
        .drain_writes()
        .into_iter()
        .filter_map(|w| if let WriteOp::Game(g) = w { Some(g) } else { None })
        .next_back()
        .unwrap();
    assert_eq!(last_game.walk, "cell");
}

#[tokio::test]
async fn reconnect_with_last_event_id_loses_nothing() {
    let mut cfg = Config::for_tests();
    cfg.mock_delay = Duration::from_millis(10);
    let srv = start(cfg).await;
    let session = Uuid::new_v4();
    let id = srv.create(session).await["game_id"].as_str().unwrap().to_string();

    let mut sse = srv.stream(&id, None).await;
    assert_eq!(sse.next().await.unwrap().event, "snapshot");
    srv.start_game(session, &id).await;
    let mut seen = Vec::new();
    while seen.len() < 15 {
        seen.push(sse.next().await.unwrap());
    }
    drop(sse); // connection lost
    tokio::time::sleep(Duration::from_millis(100)).await;

    let last = seen.last().unwrap().id.unwrap();
    let mut sse = srv.stream(&id, Some(last)).await;
    let snap = sse.next().await.unwrap();
    assert_eq!(snap.event, "snapshot");
    assert!(snap.data["seq"].as_u64().unwrap() >= last);
    seen.extend(sse.collect().await);

    assert_contiguous(&seen, 1);
    let ids: HashSet<u64> = seen.iter().filter_map(|e| e.id).collect();
    assert_eq!(ids.len(), seen.len(), "no duplicates");
    assert_eq!(seen.last().unwrap().event, "end");
    assert_eq!(seen.last().unwrap().data["reason"], "exit");
}

#[tokio::test]
async fn api_key_session_and_state_rules() {
    let srv = start(Config::for_tests()).await;
    let session = Uuid::new_v4();
    let url = format!("{}/api/games", srv.base);

    // API key
    let res = srv.client.post(&url).header("x-session-id", session.to_string()).send().await.unwrap();
    assert_eq!(res.status(), 401);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "unauthorized");
    let res = srv.client.post(&url).header("x-api-key", "wrong").send().await.unwrap();
    assert_eq!(res.status(), 401);
    let res = srv.client.get(format!("{}/api/visits/stats", srv.base)).bearer_auth(srv.key()).send().await.unwrap();
    assert_ne!(res.status(), 401, "Bearer works too");
    // /health stays public.
    let res = srv.client.get(format!("{}/health", srv.base)).send().await.unwrap();
    let health: Value = res.json().await.unwrap();
    assert_eq!(health["mode"], "mock");
    assert_eq!(health["llm"], "up");

    // Session header
    let res = srv.client.post(&url).header("x-api-key", srv.key()).send().await.unwrap();
    assert_eq!(res.status(), 400);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "invalid_session");
    let res = srv.client.post(&url).header("x-api-key", srv.key()).header("x-session-id", "abc").send().await.unwrap();
    assert_eq!(res.status(), 400);

    // Level
    let res = srv.post("/api/games", session).json(&serde_json::json!({"level": "cave"})).send().await.unwrap();
    assert_eq!(res.status(), 400);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "invalid_level");
    let res = srv.post("/api/games", session).body("{not json").send().await.unwrap();
    assert_eq!(res.status(), 400);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "invalid_body");
    let res = srv.post("/api/games", session).json(&serde_json::json!({"level": "forest"})).send().await.unwrap();
    assert_eq!(res.status(), 201);
    let first: Value = res.json().await.unwrap();

    // Generating again replaces the unstarted map.
    let second = srv.create(session).await;
    let old: Value = srv
        .get(&format!("/api/games/{}", first["game_id"].as_str().unwrap()), session)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(old["status"], "expired");
    let id = second["game_id"].as_str().unwrap();

    // Owner only, and only once.
    let res = srv.post(&format!("/api/games/{id}/start"), Uuid::new_v4()).send().await.unwrap();
    assert_eq!(res.status(), 403);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "not_owner");
    srv.start_game(session, id).await;
    let res = srv.post(&format!("/api/games/{id}/start"), session).send().await.unwrap();
    assert_eq!(res.status(), 409);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "invalid_state");

    // Unknown game
    let res = srv.get(&format!("/api/games/{}", Uuid::new_v4()), session).send().await.unwrap();
    assert_eq!(res.status(), 404);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "game_not_found");

    // Oversized body
    let res = srv.post("/api/games", Uuid::new_v4()).body("x".repeat(5000)).send().await.unwrap();
    assert_eq!(res.status(), 413);
}

#[tokio::test]
async fn one_active_game_per_session() {
    let mut cfg = Config::for_tests();
    cfg.mock_delay = Duration::from_millis(50);
    let srv = start(cfg).await;
    let session = Uuid::new_v4();
    let id = srv.create(session).await["game_id"].as_str().unwrap().to_string();
    let _watch = srv.stream(&id, None).await;
    srv.start_game(session, &id).await;
    let res = srv.post("/api/games", session).send().await.unwrap();
    assert_eq!(res.status(), 429);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "too_many_active_games");
}

#[tokio::test]
async fn create_rate_limit_per_ip() {
    let mut cfg = Config::for_tests();
    cfg.create_rate_per_min = 2;
    let srv = start(cfg).await;
    srv.create(Uuid::new_v4()).await;
    srv.create(Uuid::new_v4()).await;
    let res = srv.post("/api/games", Uuid::new_v4()).send().await.unwrap();
    assert_eq!(res.status(), 429);
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], "rate_limited");
}

#[tokio::test]
async fn stop_ends_the_game_as_stopped() {
    let mut cfg = Config::for_tests();
    cfg.mock_delay = Duration::from_millis(30);
    let srv = start(cfg).await;
    let session = Uuid::new_v4();
    let id = srv.create(session).await["game_id"].as_str().unwrap().to_string();
    let mut sse = srv.stream(&id, None).await;
    srv.start_game(session, &id).await;
    for _ in 0..5 {
        sse.next().await.unwrap();
    }
    let res = srv.post(&format!("/api/games/{id}/stop"), Uuid::new_v4()).send().await.unwrap();
    assert_eq!(res.status(), 403, "only the owner may stop");
    let res = srv.post(&format!("/api/games/{id}/stop"), session).send().await.unwrap();
    assert_eq!(res.status(), 202);
    let events = sse.collect().await;
    let end = events.last().unwrap();
    assert_eq!(end.event, "end");
    assert_eq!(end.data["reason"], "stopped");
}

/// With many deliberate mistakes, `refuse` turns sure-waste moves into
/// `refused` events and the game still ends.
#[tokio::test]
async fn guard_refuse_with_a_clumsy_model() {
    let mut cfg = Config::for_tests();
    cfg.mock_error_rate = 0.6;
    cfg.maze_guard = GuardMode::Refuse;
    let srv = start(cfg).await;
    let mut refused = 0;
    let mut ends = Vec::new();
    for _ in 0..4 {
        let session = Uuid::new_v4();
        let id = srv.create(session).await["game_id"].as_str().unwrap().to_string();
        let mut sse = srv.stream(&id, None).await;
        srv.start_game(session, &id).await;
        let events = sse.collect().await;
        assert_contiguous(&events[1..], 1);
        refused += events.iter().filter(|e| e.event == "refused").count();
        for e in events.iter().filter(|e| e.event == "refused") {
            let reason = e.data["reason"].as_str().unwrap();
            assert!(
                [
                    "that is a wall you already hit",
                    "that way is explored, nothing left there",
                    "there is a new way here"
                ]
                .contains(&reason)
            );
        }
        ends.push(events.last().unwrap().data["reason"].as_str().unwrap().to_string());
    }
    assert!(refused > 0, "a 60% error rate must trigger the guard");
    assert!(ends.iter().all(|r| r == "exit" || r == "limit"), "{ends:?}");
}

/// `override` replaces sure-waste moves with the teacher's: always escapes.
#[tokio::test]
async fn guard_override_always_escapes() {
    let mut cfg = Config::for_tests();
    cfg.mock_error_rate = 0.6;
    cfg.maze_guard = GuardMode::Override;
    let srv = start(cfg).await;
    let mut overridden = 0;
    for _ in 0..4 {
        let session = Uuid::new_v4();
        let id = srv.create(session).await["game_id"].as_str().unwrap().to_string();
        let mut sse = srv.stream(&id, None).await;
        srv.start_game(session, &id).await;
        let events = sse.collect().await;
        overridden += events.iter().filter(|e| e.event == "move" && e.data["overridden"] == true).count();
        assert!(!events.iter().any(|e| e.event == "refused"));
        let end = events.last().unwrap();
        assert!(end.data["reason"] == "exit" || end.data["reason"] == "limit", "{:?}", end.data);
    }
    assert!(overridden > 0);
}

/// 20 mock games at once: no stream stalls for a second, memory stays small.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_games_at_once() {
    let mut cfg = Config::for_tests();
    cfg.mock_delay = Duration::from_millis(20);
    let srv = std::sync::Arc::new(start(cfg).await);
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let srv = srv.clone();
        tasks.push(tokio::spawn(async move {
            let session = Uuid::new_v4();
            let id = srv.create(session).await["game_id"].as_str().unwrap().to_string();
            let mut sse = srv.stream(&id, None).await;
            sse.next().await.unwrap();
            srv.start_game(session, &id).await;
            let mut worst = Duration::ZERO;
            let mut last = Instant::now();
            let mut end = None;
            while let Some(e) = sse.next().await {
                worst = worst.max(last.elapsed());
                last = Instant::now();
                if e.event == "end" {
                    end = Some(e.data["reason"].as_str().unwrap().to_string());
                }
            }
            (end, worst)
        }));
    }
    for t in tasks {
        let (end, worst) = t.await.unwrap();
        assert_eq!(end.as_deref(), Some("exit"));
        assert!(worst < Duration::from_secs(1), "an event waited {worst:?}");
    }
    if let Some(rss_kb) = rss_kb() {
        assert!(rss_kb < 100 * 1024, "RSS {rss_kb} KB");
    }
}

fn rss_kb() -> Option<u64> {
    let out =
        std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[tokio::test]
async fn hard_maze_on_request_or_by_default() {
    let srv = start(Config::for_tests()).await;
    let session = Uuid::new_v4();

    let res =
        srv.post("/api/games", session).json(&serde_json::json!({ "difficulty": "extreme" })).send().await.unwrap();
    assert_eq!(res.status(), 400);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "invalid_difficulty");

    let normal = srv.create(session).await;
    assert_eq!(normal["difficulty"], "normal");

    let res = srv
        .post("/api/games", session)
        .json(&serde_json::json!({ "level": "forest", "difficulty": "hard" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let snap: Value = res.json().await.unwrap();
    assert_eq!(snap["difficulty"], "hard");
    assert!(snap["junctions"].as_u64().unwrap() >= 12, "junctions {}", snap["junctions"]);
    assert!(snap["dead_ends"].as_u64().unwrap() > 0);

    // The teacher still finds the exit.
    let id = snap["game_id"].as_str().unwrap().to_string();
    let mut sse = srv.stream(&id, None).await;
    assert_eq!(sse.next().await.unwrap().event, "snapshot");
    srv.start_game(session, &id).await;
    let events = sse.collect().await;
    assert_eq!(events.last().unwrap().data["reason"], "exit");

    // MAZE_DIFFICULTY=hard: no body gives a hard map.
    let mut cfg = Config::for_tests();
    cfg.maze_difficulty = pixel_maze_backend::maze::Difficulty::Hard;
    let srv = start(cfg).await;
    assert_eq!(srv.create(Uuid::new_v4()).await["difficulty"], "hard");
}

/// Never answers in time, or always fails.
enum BrokenLlm {
    Hangs,
    Fails,
}

#[async_trait]
impl LlmClient for BrokenLlm {
    async fn decide(&self, _req: &ChatRequest, _game: &MazeGame) -> Result<Decision, LlmError> {
        match self {
            BrokenLlm::Hangs => std::future::pending().await,
            BrokenLlm::Fails => Err(LlmError::Status(500)),
        }
    }
}

/// Plays one game and checks that viewers see an ordinary game.
async fn teacher_takes_over(llm: BrokenLlm, hold_slots: bool, source: &str) {
    let mut cfg = Config::for_tests();
    cfg.llm_decision_deadline = Duration::from_millis(20);
    let mut srv = start_with_llm(cfg, Arc::new(llm)).await;
    let slots = hold_slots.then(|| srv.app.llm_sem.clone().try_acquire_many_owned(2).unwrap());
    let session = Uuid::new_v4();
    let id = srv.create(session).await["game_id"].as_str().unwrap().to_string();
    let mut sse = srv.stream(&id, None).await;
    srv.start_game(session, &id).await;
    let events = sse.collect().await;
    drop(slots);

    let end = &events.last().unwrap().data;
    assert_eq!(end["reason"], "exit");
    let calls = end["stats"]["model_calls"].as_u64().unwrap();
    let k = kinds(&events);
    let count = |kind: &str| k.iter().filter(|e| **e == kind).count() as u64;
    assert_eq!((count("thinking"), count("thought"), count("move")), (calls, calls, calls));
    assert_eq!(count("error"), 0);
    for e in &events {
        assert!(!e.data.to_string().contains("teacher"), "viewers are not told: {}", e.data);
    }

    // Mongo knows who decided.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let writes = srv.drain_writes();
    let stored: Vec<&LlmCallDoc> =
        writes.iter().filter_map(|w| if let WriteOp::LlmCall(c) = w { Some(&**c) } else { None }).collect();
    assert_eq!(stored.len() as u64, calls);
    assert!(stored.iter().all(|c| c.source == source), "source is {source}");
    let game = writes.iter().filter_map(|w| if let WriteOp::Game(g) = w { Some(g) } else { None }).next_back().unwrap();
    assert_eq!(game.llm.teacher_fallbacks as u64, calls);
}

#[tokio::test]
async fn teacher_decides_when_the_model_is_late() {
    teacher_takes_over(BrokenLlm::Hangs, false, "teacher_timeout").await;
}

#[tokio::test]
async fn teacher_decides_when_the_model_fails() {
    teacher_takes_over(BrokenLlm::Fails, false, "teacher_error").await;
}

#[tokio::test]
async fn teacher_decides_when_no_slot_is_free() {
    teacher_takes_over(BrokenLlm::Hangs, true, "teacher_timeout").await;
}
