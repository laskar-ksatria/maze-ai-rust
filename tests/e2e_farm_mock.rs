//! The farm over HTTP + SSE, without the real model: the teacher (mock mode)
//! or a scripted model decides.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::{SseClient, SseEvent, TestServer, start, start_farm};
use futures_util::future::join_all;
use pixel_maze_backend::config::{Config, FarmMode};
use pixel_maze_backend::engine::FarmHandle;
use pixel_maze_backend::engine::farm_registry::CatchUp;
use pixel_maze_backend::farm::map::{Cell, reachable};
use pixel_maze_backend::farm::world::{BAG, FEED, TANK};
use pixel_maze_backend::llm::types::ResponseMessage;
use pixel_maze_backend::llm::{ChatModel, ChatRequest, LlmError};
use pixel_maze_backend::state;
use pixel_maze_backend::store::models::{FarmDecisionDoc, FarmInstanceDoc};
use pixel_maze_backend::store::{Store, WriteOp};
use serde_json::{Value, json};
use uuid::Uuid;

/// Farm time runs `times` as fast as real time (tests only).
fn farm_config(times: u32) -> Config {
    let mut cfg = Config::for_tests();
    cfg.farm.enabled = true;
    cfg.farm.tick_every = Duration::from_millis(40) / times;
    cfg
}

async fn call(srv: &TestServer, method: &str, path: &str, session: Uuid) -> (u16, Value) {
    let req = if method == "POST" { srv.post(path, session) } else { srv.get(path, session) };
    let res = req.send().await.unwrap();
    (res.status().as_u16(), res.json().await.unwrap())
}

/// The shared farm appears a moment after the server starts.
async fn wait_for_main(srv: &TestServer) -> Arc<FarmHandle> {
    for _ in 0..200 {
        if let Some(f) = srv.app.farm.as_ref().unwrap().get("main") {
            return f;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the shared farm did not start");
}

async fn next_of(sse: &mut SseClient, kind: &str) -> SseEvent {
    loop {
        let e = sse.next().await.unwrap_or_else(|| panic!("stream closed before {kind}"));
        if e.event == kind {
            return e;
        }
    }
}

fn decisions(srv: &mut TestServer) -> Vec<FarmDecisionDoc> {
    let writes = srv.drain_writes().into_iter();
    writes.filter_map(|w| if let WriteOp::FarmDecision(d) = w { Some(*d) } else { None }).collect()
}

/// What a frontend keeps: the snapshot, changed by events only.
struct Screen {
    robot: Value,
    crops: HashMap<(i64, i64), Value>,
    feeders: HashMap<String, Value>,
    decision: Value,
}

impl Screen {
    fn new(snapshot: &Value) -> Screen {
        let list = |key: &str| snapshot[key].as_array().unwrap().clone();
        Screen {
            robot: snapshot["robot"].clone(),
            crops: list("crops")
                .into_iter()
                .map(|c| {
                    ((c["x"].as_i64().unwrap(), c["y"].as_i64().unwrap()), json!([c["type"], c["stage"], c["wet"]]))
                })
                .collect(),
            feeders: list("feeders").into_iter().map(|f| (f["name"].to_string(), f["full"].clone())).collect(),
            decision: snapshot["decision"].clone(),
        }
    }

    fn apply(&mut self, e: &SseEvent) {
        let d = &e.data;
        match e.event.as_str() {
            "step" => {
                self.robot["x"] = d["x"].clone();
                self.robot["y"] = d["y"].clone();
            }
            "robot" => {
                for key in ["tank", "feed", "bag", "mode", "inside"] {
                    self.robot[key] = d[key].clone();
                }
            }
            "crop" => {
                let at = (d["x"].as_i64().unwrap(), d["y"].as_i64().unwrap());
                self.crops.insert(at, json!([d["type"], d["stage"], d["wet"]]));
            }
            "feeder" => {
                self.feeders.insert(d["name"].to_string(), d["full"].clone());
            }
            "decision" => self.decision = d.clone(),
            _ => {}
        }
    }

    fn assert_same(&self, snapshot: &Value) {
        let other = Screen::new(snapshot);
        assert_eq!(self.robot, other.robot);
        assert_eq!(self.crops, other.crops);
        assert_eq!(self.feeders, other.feeders);
        assert_eq!(self.decision, other.decision);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn three_days_of_the_teacher() {
    let mut srv = start(farm_config(200)).await;
    let main = wait_for_main(&srv).await;
    let mut sse = srv.farm_stream("main", None).await;
    let first = sse.next().await.unwrap();
    assert_eq!(first.event, "snapshot");
    let snap = &first.data;
    assert_eq!(json!([snap["id"], snap["mode"], snap["status"]]), json!(["main", "shared", "running"]));
    assert_eq!((snap["map"].as_array().unwrap().len(), snap["map"][0].as_array().unwrap().len()), (15, 24));
    assert_eq!((snap["crops"].as_array().unwrap().len(), snap["feeders"].as_array().unwrap().len()), (32, 3));

    let mut screen = Screen::new(snap);
    let mut last_id = first.id.unwrap();
    assert_eq!(snap["seq"], last_id);
    let (mut at, mut days, mut thinking) = (screen.robot.clone(), Vec::new(), 0);
    // The robot may already be on its way when we connect.
    let mut walking = snap["robot"]["mode"] == "walk";
    let (mut naps, mut wakes) = (0, 0);
    while days.len() < 3 {
        let e = sse.next().await.unwrap();
        assert_eq!(e.id, Some(last_id + 1), "no gap and no repeat");
        last_id += 1;
        let was_inside = screen.robot["inside"] == true;
        screen.apply(&e);
        let d = &e.data;
        match e.event.as_str() {
            "step" => {
                let (x, y) = (d["x"].as_i64().unwrap() as i32, d["y"].as_i64().unwrap() as i32);
                assert!(reachable(Cell::new(x, y)), "robot at ({x},{y})");
                let moved = (x as i64 - at["x"].as_i64().unwrap()).abs() + (y as i64 - at["y"].as_i64().unwrap()).abs();
                assert_eq!(moved, 1, "one cell at a time");
                assert!(walking);
                at = screen.robot.clone();
            }
            "robot" => {
                for (key, max) in [("tank", TANK), ("feed", FEED), ("bag", BAG)] {
                    let n = d[key].as_i64().unwrap();
                    assert!((0..=max as i64).contains(&n), "{key} = {n}");
                }
                walking = d["mode"] == "walk";
                let inside = d["inside"] == true;
                naps += usize::from(inside && !was_inside);
                wakes += usize::from(!inside && was_inside);
            }
            "thinking" => thinking = d["call"].as_i64().unwrap(),
            "decision" => {
                assert_eq!(d["call"], thinking);
                assert_eq!(json!([d["source"], d["route_corrected"]]), json!(["mock", false]));
                assert!(!d["thought"].as_str().unwrap().is_empty());
            }
            "day_end" => days.push(d.clone()),
            _ => {}
        }
    }
    for (i, day) in days.iter().enumerate() {
        assert_eq!(day["day"], i as i64 + 1);
        let work: i64 = ["water", "sow", "harvest", "feed"].iter().map(|k| day["tasks"][k].as_i64().unwrap()).sum();
        assert!((50..=100).contains(&work), "day {}: {work} tasks", i + 1);
        assert_eq!(day["tasks"]["sleep"], 1);
        assert_eq!(day["by_source"]["mock"], day["decisions"]);
    }
    assert_eq!((naps, wakes >= 2), (3, true), "sleeps every night and wakes every morning");

    // Someone who only applied events sees exactly what the server has.
    let snapshot = main.snapshot();
    while last_id < snapshot["seq"].as_u64().unwrap() {
        let e = sse.next().await.unwrap();
        last_id = e.id.unwrap();
        screen.apply(&e);
    }
    screen.assert_same(&snapshot);

    let writes = srv.drain_writes();
    let stored_days = writes.iter().filter(|w| matches!(w, WriteOp::FarmDay(_))).count();
    assert_eq!(stored_days, 3);
    let stored: Vec<&FarmDecisionDoc> =
        writes.iter().filter_map(|w| if let WriteOp::FarmDecision(d) = w { Some(&**d) } else { None }).collect();
    assert!(stored.len() as i64 >= days.iter().map(|d| d["decisions"].as_i64().unwrap()).sum::<i64>());
    assert!(stored.windows(2).all(|w| w[1].call == w[0].call + 1));
    assert!(stored[0].prompt.starts_with("Robot at (3,4). Water 6/6, feed 3/3, basket 0/6. Day 1, "));
}

// ----- a scripted model -----

type Script = dyn Fn(usize, &str) -> Result<ResponseMessage, LlmError> + Send + Sync;

struct FakeModel {
    delay: Duration,
    calls: AtomicUsize,
    script: Box<Script>,
}

fn fake(
    delay: Duration,
    script: impl Fn(usize, &str) -> Result<ResponseMessage, LlmError> + Send + Sync + 'static,
) -> Option<Arc<dyn ChatModel>> {
    Some(Arc::new(FakeModel { delay, calls: AtomicUsize::new(0), script: Box::new(script) }))
}

#[async_trait]
impl ChatModel for FakeModel {
    async fn chat(&self, req: &ChatRequest) -> Result<ResponseMessage, LlmError> {
        assert_eq!(req.messages.len(), 2, "no history");
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        (self.script)(n, req.messages[1].content.as_deref().unwrap())
    }
}

fn tool_call(thought: &str, name: &str, args: Value) -> ResponseMessage {
    serde_json::from_value(json!({
        "content": thought,
        "tool_calls": [{ "function": { "name": name, "arguments": args.to_string() } }],
    }))
    .unwrap()
}

#[tokio::test]
async fn a_slow_model_never_stops_the_robot() {
    let mut cfg = farm_config(10);
    cfg.farm.decision_deadline = Duration::from_millis(60);
    let llm =
        fake(Duration::from_millis(250), |_, _| Ok(tool_call("Too late.", "deposit", json!({ "route": "left 1" }))));
    let mut srv = start_farm(cfg, llm).await;
    wait_for_main(&srv).await;
    let mut sse = srv.farm_stream("main", None).await;

    let d = next_of(&mut sse, "decision").await.data;
    assert_eq!(json!([d["source"], d["latency_ms"]]), json!(["teacher_timeout", null]));
    assert_ne!(d["thought"], "Too late.");
    next_of(&mut sse, "step").await;
    next_of(&mut sse, "act").await;
    assert_eq!(next_of(&mut sse, "decision").await.data["source"], "teacher_timeout");

    // The late answer is not used, but it is kept.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let first = decisions(&mut srv).into_iter().find(|d| d.call == 1).expect("stored once the answer came");
    assert_eq!((first.source.as_str(), first.reason.as_str(), first.late), ("teacher_timeout", "deadline", true));
    assert_eq!(first.model_tool.as_deref(), Some("deposit"));
    assert!(first.latency_ms.unwrap() >= 250);
}

#[tokio::test]
async fn model_answers_are_checked() {
    // 1: deposit with a wrong route. 2: a tool that does not exist. 3: the
    // server fails. 4: fine, but written as text.
    let llm = fake(Duration::from_millis(5), |n, prompt| {
        assert!(prompt.starts_with("Robot at ("), "{prompt}");
        match n {
            0 => Ok(tool_call("To the barn.", "deposit", json!({ "route": "up 9" }))),
            1 => Ok(tool_call("Jumping.", "jump", json!({}))),
            2 => Err(LlmError::Status(500)),
            _ => Ok(ResponseMessage {
                content: Some("Resting.<|tool_call_start|>[wait()]<|tool_call_end|>".into()),
                tool_calls: None,
            }),
        }
    });
    let mut srv = start_farm(farm_config(20), llm).await;
    wait_for_main(&srv).await;
    let mut sse = srv.farm_stream("main", None).await;
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(next_of(&mut sse, "decision").await.data);
    }
    let field = |key: &str| seen.iter().map(|d| d[key].clone()).collect::<Vec<_>>();
    assert_eq!(field("source"), ["model", "teacher_invalid", "teacher_timeout", "model"]);
    assert_eq!(field("route_corrected"), [true, false, false, false]);
    // (3,4) to the barn door (2,3): the teacher stands at (2,4).
    assert_eq!(json!([seen[0]["thought"], seen[0]["route"]]), json!(["To the barn.", "left 1"]));
    assert_eq!(seen[0]["target"], json!({ "x": 2, "y": 3 }));
    assert_eq!(json!([seen[3]["tool"], seen[3]["target"], seen[3]["thought"]]), json!(["wait", null, "Resting."]));

    tokio::time::sleep(Duration::from_millis(20)).await;
    let stored = decisions(&mut srv);
    let reasons: Vec<&str> = stored.iter().take(4).map(|d| d.reason.as_str()).collect();
    assert_eq!(reasons, ["route_blocked", "bad_tool", "llm_http_error", "ok"]);
    assert_eq!(stored.iter().take(4).map(|d| d.format_fallback).collect::<Vec<_>>(), [false, false, false, true]);
    let prompt_day: Vec<bool> = stored.iter().map(|d| d.prompt.contains(&format!("Day {}", d.day))).collect();
    assert!(prompt_day.iter().all(|ok| *ok));
}

#[tokio::test]
async fn a_saved_farm_continues_where_it_was() {
    let mut srv = start(farm_config(200)).await;
    let main = wait_for_main(&srv).await;
    let mut sse = srv.farm_stream("main", None).await;
    for _ in 0..20 {
        next_of(&mut sse, "decision").await;
    }
    next_of(&mut sse, "step").await;

    // SIGTERM: the stream ends, and the last thing written is the farm itself.
    state::shutdown(&srv.app).await;
    while sse.next().await.is_some() {}
    let before = main.snapshot();
    let writes = srv.drain_writes();
    let saved =
        writes.iter().filter_map(|w| if let WriteOp::Farm(d) = w { Some(d) } else { None }).next_back().unwrap();
    assert_eq!((saved.id.as_str(), saved.mode.as_str(), saved.status.as_str()), ("main", "shared", "running"));

    let doc: FarmInstanceDoc = bson::from_document(bson::to_document(saved).unwrap()).unwrap();
    assert!(doc.state.is_valid());
    let calls = doc.calls;
    let continued = FarmHandle::continued(Store::disabled(), doc.clone());
    let after = continued.snapshot();
    for key in ["id", "time", "crops", "feeders", "stats_today"] {
        assert_eq!(after[key], before[key], "{key}");
    }
    for key in ["x", "y", "tank", "feed", "bag", "inside"] {
        assert_eq!(after["robot"][key], before["robot"][key], "{key}");
    }
    assert!(after["robot"]["mode"] == "think" || after["robot"]["mode"] == "sleep");
    continued.with_live(|live| {
        assert_eq!(live.calls, calls);
        assert!(live.today.counts.decisions >= 20);
    });

    // Mongo was down at the start: the saved farm takes over from the unsaved one.
    let unsaved = FarmHandle::shared(Store::disabled(), false);
    unsaved.take_over(doc.clone());
    assert_eq!(unsaved.snapshot()["crops"], before["crops"]);
    // But not after somebody made a new one.
    let reset = unsaved.reset();
    unsaved.take_over(doc);
    assert_eq!(unsaved.snapshot()["crops"], reset["crops"]);
}

#[tokio::test]
async fn pauses_without_viewers() {
    let mut cfg = farm_config(10);
    cfg.farm.idle_after = Duration::from_millis(150);
    let srv = start(cfg).await;
    let main = wait_for_main(&srv).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let paused = main.snapshot();
    assert_eq!(paused["status"], "paused");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(main.snapshot()["time"], paused["time"], "time stands still");

    let mut sse = srv.farm_stream("main", None).await;
    let first = sse.next().await.unwrap();
    assert_eq!(json!([first.event, first.data["time"]]), json!(["snapshot", paused["time"]]));
    let news = if first.data["status"] == "paused" { sse.next().await.unwrap().event } else { "resumed".into() };
    assert_eq!(news, "resumed");
    let t = next_of(&mut sse, "step").await.data["t_ms"].as_i64().unwrap();
    assert!(t < paused["time"]["T"].as_i64().unwrap() + 4_000, "no jump ahead after the pause: {t}");
    drop(sse);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(main.snapshot()["status"], "paused");
}

#[tokio::test]
async fn reconnecting() {
    let srv = start(farm_config(50)).await;
    let main = wait_for_main(&srv).await;
    let mut sse = srv.farm_stream("main", None).await;
    let first = sse.next().await.unwrap().id.unwrap();
    for _ in 0..30 {
        sse.next().await.unwrap();
    }
    drop(sse);

    // Known id: the missed events, no snapshot.
    let mut again = srv.farm_stream("main", Some(first + 10)).await;
    for i in 11..40 {
        let e = again.next().await.unwrap();
        assert_eq!(e.id, Some(first + i));
        assert_ne!(e.event, "snapshot");
    }
    // Ids the buffer does not know (before a restart, or from the future).
    for id in [0, 7, first + 1_000_000, u64::MAX] {
        let e = srv.farm_stream("main", Some(id)).await.next().await.unwrap();
        assert_eq!(e.event, "snapshot", "last id {id}");
        assert!(e.id.unwrap() >= first);
    }
    // Ids start at the clock, so a restarted server never reuses one.
    assert!(first > 1_700_000_000_000);

    // Far behind: the oldest events are gone, a snapshot replaces them.
    main.with_live(|live| (0..2_001).for_each(|i| live.emit("clock", json!(i))));
    assert!(matches!(main.catch_up(Some(first + 10)), (CatchUp::Snapshot(..), false)));
}

#[tokio::test]
async fn shared_mode_rules() {
    let mut cfg = farm_config(1);
    cfg.farm.admin_key = Some("let-me-reset-it".into());
    let srv = start(cfg).await;
    wait_for_main(&srv).await;
    let me = Uuid::new_v4();

    let res = srv.client.get(format!("{}/api/farms", srv.base)).send().await.unwrap();
    assert_eq!(res.status(), 401, "the API key is needed here too");
    let (status, list) = call(&srv, "GET", "/api/farms", me).await;
    assert_eq!((status, &list["mode"]), (200, &json!("shared")));
    assert_eq!(json!([list["farms"][0]["id"], list["farms"][0]["status"]]), json!(["main", "running"]));
    assert_eq!(call(&srv, "GET", "/api/farms/main", me).await.0, 200);

    for (method, path, status, code) in [
        ("GET", "/api/farms/other", 404, "farm_not_found"),
        ("GET", "/api/farms/other/stream", 404, "farm_not_found"),
        ("POST", "/api/farms", 409, "invalid_state"),
        ("POST", "/api/farms/main/stop", 409, "invalid_state"),
        ("POST", "/api/farms/main/reset", 403, "admin_only"),
    ] {
        let (got, body) = call(&srv, method, path, me).await;
        assert_eq!((got, body["error"]["code"].as_str().unwrap()), (status, code), "{method} {path}");
    }

    let mut sse = srv.farm_stream("main", None).await;
    let first = sse.next().await.unwrap();
    let reset = |key: &'static str| srv.post("/api/farms/main/reset", me).header("x-admin-key", key).send();
    assert_eq!(reset("wrong").await.unwrap().status(), 403);
    assert_eq!(reset("let-me-reset-it").await.unwrap().status(), 200);
    let new = next_of(&mut sse, "snapshot").await;
    assert_ne!(new.data["crops"], first.data["crops"], "every viewer sees the new farm");
    assert_eq!(new.data["seq"], new.id.unwrap());
    assert!(new.data["time"]["T"].as_i64().unwrap() < 1_000);

    let health: Value = srv.get("/health", me).send().await.unwrap().json().await.unwrap();
    assert_eq!(json!([health["farm_llm"], health["farm_llm_mode"]]), json!(["up", "mock"]));
}

#[tokio::test]
async fn without_admin_key_nobody_resets() {
    let srv = start(farm_config(1)).await;
    wait_for_main(&srv).await;
    let res = srv.post("/api/farms/main/reset", Uuid::new_v4()).header("x-admin-key", "").send().await.unwrap();
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn switched_off() {
    let srv = start(Config::for_tests()).await;
    let (status, body) = call(&srv, "GET", "/api/farms", Uuid::new_v4()).await;
    assert_eq!((status, &body["error"]["code"]), (503, &json!("farm_disabled")));
    let health: Value = srv.get("/health", Uuid::new_v4()).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["farm_llm"], "off");
}

#[tokio::test]
async fn per_session_mode() {
    let mut cfg = farm_config(1);
    cfg.farm.mode = FarmMode::PerSession;
    cfg.farm.max_instances = 2;
    let mut srv = start(cfg).await;
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

    assert_eq!(call(&srv, "GET", "/api/farms", a).await.1, json!({ "mode": "per_session", "farms": [] }));
    let (status, farm) = call(&srv, "POST", "/api/farms", a).await;
    assert_eq!((status, &farm["mode"]), (201, &json!("per_session")));
    let id = farm["id"].as_str().unwrap().to_string();
    assert_eq!(call(&srv, "GET", "/api/farms", a).await.1["farms"][0]["id"], id.as_str());
    assert_eq!(call(&srv, "POST", "/api/farms", a).await.0, 409, "one farm per session");
    assert_eq!(call(&srv, "POST", "/api/farms", b).await.0, 201);
    let (status, body) = call(&srv, "POST", "/api/farms", c).await;
    assert_eq!((status, &body["error"]["code"]), (429, &json!("too_many_farms")));

    let mut sse = srv.farm_stream(&id, None).await;
    assert_eq!(sse.next().await.unwrap().event, "snapshot");
    for action in ["stop", "reset"] {
        assert_eq!(call(&srv, "POST", &format!("/api/farms/{id}/{action}"), b).await.0, 403, "{action}: not the owner");
    }
    assert_eq!(call(&srv, "POST", &format!("/api/farms/{id}/reset"), a).await.0, 200);
    next_of(&mut sse, "snapshot").await;
    assert_eq!(call(&srv, "POST", &format!("/api/farms/{id}/stop"), a).await.0, 202);
    let last = sse.collect().await.pop().unwrap();
    assert_eq!(json!([last.event, last.data]), json!(["end", { "reason": "stopped" }]));
    assert_eq!(call(&srv, "GET", &format!("/api/farms/{id}"), a).await.0, 404);
    assert_eq!(call(&srv, "POST", "/api/farms", c).await.0, 201, "there is room again");

    let writes = srv.drain_writes();
    let mut saved = writes.iter().filter_map(|w| match w {
        WriteOp::Farm(d) if d.id == id => Some(d),
        _ => None,
    });
    let last = saved.next_back().unwrap();
    assert_eq!((last.status.as_str(), last.session_id.clone()), ("stopped", Some(a.to_string())));
}

/// 50 viewers and 5 maze games at once: nobody waits a second for an event.
#[tokio::test(flavor = "multi_thread")]
async fn fifty_viewers_and_five_mazes() {
    let mut cfg = farm_config(5);
    cfg.mock_delay = Duration::from_millis(5);
    let srv = start(cfg).await;
    let main = wait_for_main(&srv).await;
    let watch = async |_| {
        let mut sse = srv.farm_stream("main", None).await;
        let until = Instant::now() + Duration::from_secs(4);
        let mut got = Vec::new();
        while Instant::now() < until {
            got.push((sse.next().await.unwrap().id.unwrap(), chrono::Utc::now()));
        }
        assert!(got.windows(2).all(|w| w[1].0 == w[0].0 + 1), "no gaps");
        got
    };
    let play = async |_| {
        let me = Uuid::new_v4();
        let id = srv.create(me).await["game_id"].as_str().unwrap().to_string();
        let mut sse = srv.stream(&id, None).await;
        srv.start_game(me, &id).await;
        sse.collect().await.pop().unwrap().data["reason"].clone()
    };
    let (viewers, games) = tokio::join!(join_all((0..50).map(watch)), join_all((0..5).map(play)));
    assert!(games.iter().all(|r| r == "exit"), "{games:?}");

    let CatchUp::Events(events) = main.catch_up(Some(viewers[0][0].0)).0 else { panic!("still buffered") };
    let sent: HashMap<u64, _> = events.iter().map(|e| (e.seq, e.ts)).collect();
    let delays = viewers.iter().flatten().filter_map(|(id, at)| Some((*at - *sent.get(id)?).num_milliseconds()));
    let delays: Vec<i64> = delays.collect();
    assert!(delays.len() > 1_000, "only {} events compared", delays.len());
    let max = delays.iter().max().unwrap();
    println!("{} events, slowest {max} ms", delays.len());
    assert!(*max < 1_000, "an event took {max} ms");
}
