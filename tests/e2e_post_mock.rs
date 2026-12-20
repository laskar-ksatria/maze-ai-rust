//! Tukang Pos over HTTP + SSE, without the real model: the word rules (mock
//! mode) or a scripted model decide.

mod common;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::{SseClient, SseEvent, TestServer, random_messages, start, start_post};
use futures_util::future::join_all;
use pixel_maze_backend::config::Config;
use pixel_maze_backend::llm::{LabelModel, LabelRequest, LlmError};
use pixel_maze_backend::post::text::Blocklist;
use pixel_maze_backend::state;
use serde_json::{Value, json};
use uuid::Uuid;

const MS: Duration = Duration::from_millis(1);

/// Every message stays on the belt for `display`; nobody has to wait between
/// two messages.
fn post_config(display: Duration) -> Config {
    let mut cfg = Config::for_tests();
    cfg.post.enabled = true;
    (cfg.post.item_min, cfg.post.item_max) = (display, display);
    cfg.post.prefetch = display / 2;
    cfg.post.queue.cooldown = Duration::ZERO;
    cfg.post.queue.ip_per_minute = 1_000;
    cfg
}

async fn start_mock(cfg: Config) -> TestServer {
    start_post(cfg, random_messages(), Blocklist::default(), None).await
}

async fn start_model(cfg: Config, llm: Arc<FakeModel>) -> TestServer {
    start_post(cfg, random_messages(), Blocklist::default(), Some(llm)).await
}

async fn send(srv: &TestServer, session: Uuid, body: Value) -> (u16, Value) {
    let res = srv.post("/api/post/messages", session).json(&body).send().await.unwrap();
    (res.status().as_u16(), res.json().await.unwrap())
}

/// Sends a text that has to be accepted; returns its id.
async fn send_ok(srv: &TestServer, session: Uuid, text: &str) -> String {
    let (status, body) = send(srv, session, json!({ "text": text })).await;
    assert_eq!(status, 202, "{body}");
    body["id"].as_str().unwrap().to_string()
}

async fn cancel(srv: &TestServer, session: Uuid, id: &str) -> (u16, Value) {
    let url = format!("{}/api/post/messages/{id}", srv.base);
    let req = srv.client.delete(url).header("x-api-key", srv.key()).header("x-session-id", session.to_string());
    let res = req.send().await.unwrap();
    (res.status().as_u16(), res.json().await.unwrap_or(Value::Null))
}

async fn next_of(sse: &mut SseClient, kind: &str) -> SseEvent {
    loop {
        let e = sse.next().await.unwrap_or_else(|| panic!("stream closed before {kind}"));
        if e.event == kind {
            return e;
        }
    }
}

async fn items(sse: &mut SseClient, n: usize) -> Vec<Value> {
    let mut out = Vec::new();
    while out.len() < n {
        out.push(next_of(sse, "item").await.data);
    }
    out
}

fn shown_at(item: &Value) -> i64 {
    chrono::DateTime::parse_from_rfc3339(item["shown_at"].as_str().unwrap()).unwrap().timestamp_millis()
}

// ----- a scripted model -----

type Script = dyn Fn(usize) -> Result<Value, LlmError> + Send + Sync;

struct FakeModel {
    delay: Duration,
    up: AtomicBool,
    calls: AtomicUsize,
    prompts: Mutex<Vec<String>>,
    script: Box<Script>,
}

fn fake(delay: Duration, script: impl Fn(usize) -> Result<Value, LlmError> + Send + Sync + 'static) -> Arc<FakeModel> {
    let (up, calls, prompts) = (AtomicBool::new(true), AtomicUsize::new(0), Mutex::default());
    Arc::new(FakeModel { delay, up, calls, prompts, script: Box::new(script) })
}

#[async_trait]
impl LabelModel for FakeModel {
    async fn label(&self, req: &LabelRequest) -> Result<Value, LlmError> {
        assert_eq!(req.messages.len(), 2, "no history");
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        self.prompts.lock().unwrap().push(req.messages[1].content.clone().unwrap());
        tokio::time::sleep(self.delay).await;
        (self.script)(n)
    }

    async fn healthy(&self) -> bool {
        self.up.load(Ordering::SeqCst)
    }
}

/// What llama-server sends for this text and P(spam).
fn response(content: &str, p_spam: f64) -> Value {
    let top = json!([{ "token": "spam", "logprob": p_spam.ln() }, { "token": "ham", "logprob": (1.0 - p_spam).ln() }]);
    json!({ "choices": [{
        "message": { "role": "assistant", "content": content },
        "logprobs": { "content": [{ "top_logprobs": top }] },
    }] })
}

// ----- the belt -----

#[tokio::test]
async fn visitors_go_first_and_in_order() {
    let mut srv = start_mock(post_config(300 * MS)).await;
    let mut sse = srv.post_stream(None).await;
    let first = sse.next().await.unwrap();
    assert_eq!(first.event, "snapshot");

    let mut sent = Vec::new();
    for i in 0..10 {
        let body = json!({ "text": format!("message number {i}"), "name": format!("visitor {i}") });
        let (status, body) = send(&srv, Uuid::new_v4(), body).await;
        assert_eq!(status, 202);
        sent.push(body["id"].clone());
    }
    let seen = items(&mut sse, 14).await;
    let start = seen.iter().position(|i| i["origin"] == "user").unwrap();
    assert!(start <= 2, "at most the message on the belt and the prefetched one come before");
    let users = &seen[start..start + 10];
    assert_eq!(users.iter().map(|i| i["id"].clone()).collect::<Vec<_>>(), sent);
    for (i, item) in users.iter().enumerate() {
        assert_eq!(item["text"], format!("message number {i}"));
        assert_eq!(json!([item["name"], item["truth"]]), json!([format!("visitor {i}"), null]));
    }
    assert!(seen[start + 10..].iter().all(|i| i["origin"] == "random"), "random messages fill the rest");
    assert!(seen.windows(2).all(|w| w[1]["seq"] == w[0]["seq"].as_u64().unwrap() + 1));
    assert!(srv.drain_writes().is_empty(), "nothing goes to the database");
}

#[tokio::test]
async fn what_an_item_looks_like() {
    let mut cfg = post_config(200 * MS);
    (cfg.post.item_base, cfg.post.item_per_word) = (40 * MS, 23 * MS);
    (cfg.post.item_min, cfg.post.item_max) = (50 * MS, 400 * MS);
    let srv = start_model(cfg, fake(MS, |_| Ok(response("spam | phishing", 0.973)))).await;
    let mut sse = srv.post_stream(None).await;
    let me = Uuid::new_v4();
    send_ok(&srv, me, " Your parcel is on hold,\tpay the fee at parcel-fee.site ").await;

    let random = next_of(&mut sse, "item").await.data;
    assert_eq!((random["origin"].as_str(), &random["name"]), (Some("random"), &Value::Null));
    let key = random_messages().into_iter().find(|m| m.id == random["id"]).unwrap();
    assert_eq!(random["truth"], json!({ "label": key.truth, "category": key.category }));

    let mut item = random;
    while item["origin"] != "user" {
        item = next_of(&mut sse, "item").await.data;
    }
    let result = &item["result"];
    assert!(result["latency_ms"].as_u64().unwrap() < 1_000);
    assert_eq!(
        *result,
        json!({
            "verdict": "spam", "p_spam": 0.973, "category": "phishing", "category_id": "pancingan data",
            "source": "model", "reason": null, "p_missing": false, "latency_ms": result["latency_ms"],
        })
    );
    assert_eq!(item["text"], "Your parcel is on hold,\tpay the fee at parcel-fee.site");
    assert_eq!(json!([item["words"], item["display_ms"]]), json!([10, 270]));
    let name = item["name"].as_str().unwrap();
    assert!(name.starts_with("Pengunjung-") && name.len() == 15 && !me.to_string().ends_with(&name[11..]), "{name}");

    let stats = next_of(&mut sse, "stats").await.data;
    assert_eq!(json!([stats["user_items"], stats["by_source"]["fallback"]]), json!([1, 0]));
    assert_eq!(stats["items"], item["seq"]);
    assert_eq!(stats["items"], stats["spam_shredded"]);
    assert_eq!(stats["random_scored"], stats["items"].as_u64().unwrap() - 1);

    let snapshot = srv.app.post.as_ref().unwrap().snapshot();
    assert_eq!(json!([snapshot["status"], snapshot["threshold"]]), json!(["running", 0.78]));
    assert_eq!(snapshot["categories"]["loan"], "pinjol");
    assert_eq!(snapshot["limits"], json!({ "max_chars": 280, "cooldown_sec": 0, "max_pending": 2 }));
    let mut current = snapshot["current"].clone();
    assert!(current.as_object_mut().unwrap().remove("elapsed_ms").unwrap().as_u64().unwrap() <= 270);
    assert_eq!(current, item);
    assert_eq!(
        snapshot["history"][0]["seq"],
        item["seq"].as_u64().unwrap() - 1,
        "newest first, without the current one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn one_call_for_fifty_viewers() {
    // Every call gets another P(spam), so two calls for one message would show.
    let llm = fake(MS, |n| Ok(response("ham | none", 0.001 * (n + 1) as f64)));
    let srv = start_model(post_config(100 * MS), llm.clone()).await;
    let watch = async |_| items(&mut srv.post_stream(None).await, 20).await;
    let seen = join_all((0..50).map(watch)).await;

    let prompts = llm.prompts.lock().unwrap().clone();
    let last = seen.iter().flatten().map(|i| i["seq"].as_u64().unwrap()).max().unwrap() as usize;
    assert!(prompts.len() >= last && prompts.len() <= last + 2, "{} calls for {last} messages", prompts.len());
    for item in seen.iter().flatten() {
        let n = item["seq"].as_u64().unwrap() as usize;
        assert_eq!(item["result"]["p_spam"], (0.001 * n as f64 * 1e4).round() / 1e4, "message {n} is call {n}");
        assert_eq!(prompts[n - 1], format!("Message:\n{}", item["text"].as_str().unwrap()));
        let same = seen.iter().flatten().filter(|i| i["seq"] == item["seq"]);
        assert!(same.into_iter().all(|i| i == item), "everyone sees the same");
    }
    assert_eq!(seen.iter().map(Vec::len).collect::<HashSet<_>>(), HashSet::from([20]));
}

/// Requirement 14: 200 viewers, and every message reaches all of them within
/// half a second.
#[tokio::test(flavor = "multi_thread")]
async fn two_hundred_viewers() {
    let srv = start_mock(post_config(200 * MS)).await;
    let watch = async |_| {
        let mut sse = srv.post_stream(None).await;
        let mut delays = Vec::new();
        for _ in 0..10 {
            let item = next_of(&mut sse, "item").await.data;
            delays.push(chrono::Utc::now().timestamp_millis() - shown_at(&item));
        }
        delays
    };
    let send = async |i: usize| send_ok(&srv, Uuid::new_v4(), &format!("message {i}")).await;
    let (delays, _) = tokio::join!(join_all((0..200).map(watch)), join_all((0..5).map(send)));
    let slowest = delays.iter().flatten().max().unwrap();
    println!("{} items received, slowest {slowest} ms", delays.iter().flatten().count());
    assert!(*slowest < 500, "a message took {slowest} ms");
}

#[tokio::test]
async fn a_slow_model_is_hidden_by_the_prefetch() {
    let cfg = post_config(400 * MS);
    let srv = start_model(cfg, fake(120 * MS, |_| Ok(response("ham | none", 0.1)))).await;
    let seen = items(&mut srv.post_stream(None).await, 5).await;
    for w in seen.windows(2) {
        let gap = shown_at(&w[1]) - shown_at(&w[0]);
        assert!((395..480).contains(&gap), "{gap} ms between two messages of 400 ms");
        assert_eq!(w[1]["result"]["source"], "model");
    }
}

#[tokio::test]
async fn a_late_model_is_replaced_by_the_word_rules() {
    let mut cfg = post_config(100 * MS);
    cfg.post.decision_deadline = 150 * MS;
    let llm = fake(Duration::from_secs(10), |_| Ok(response("spam | loan", 0.99)));
    let srv = start_model(cfg, llm.clone()).await;
    let mut sse = srv.post_stream(None).await;
    let seen = items(&mut sse, 4).await;
    for w in seen.windows(2) {
        let gap = shown_at(&w[1]) - shown_at(&w[0]);
        assert!((195..320).contains(&gap), "50 ms + the deadline, not {gap} ms");
    }
    for item in &seen {
        let r = &item["result"];
        assert_eq!(json!([r["source"], r["reason"], r["latency_ms"]]), json!(["fallback", "timeout", null]));
    }
    let stats = next_of(&mut sse, "stats").await.data;
    assert_eq!(json!([stats["random_scored"], stats["random_accuracy"]]), json!([0, null]), "only the model is graded");
}

#[tokio::test]
async fn every_reason_for_a_fallback() {
    let llm = fake(MS, |n| match n {
        0 => Ok(json!({ "choices": [{ "message": { "content": "hello" } }] })),
        1 => Err(LlmError::Status(500)),
        2 => Err(LlmError::Unreachable("refused".into())),
        3 => Err(LlmError::BadResponse("not JSON".into())),
        4 => Err(LlmError::Timeout),
        // No odds, but a readable text.
        5 => Ok(json!({ "choices": [{ "message": { "content": "spam | loan" } }] })),
        // The odds say spam, the text does not.
        _ => Ok(response("ham | none", 0.9)),
    });
    let srv = start_model(post_config(60 * MS), llm).await;
    let mut sse = srv.post_stream(None).await;
    let first = sse.next().await.unwrap().data;
    let mut seen: Vec<Value> = first["history"].as_array().unwrap().iter().rev().cloned().collect();
    seen.extend(Some(first["current"].clone()).filter(Value::is_object));
    while seen.len() < 7 {
        seen.push(next_of(&mut sse, "item").await.data);
    }
    let field = |key: &str| seen.iter().take(7).map(|i| i["result"][key].clone()).collect::<Vec<_>>();
    assert_eq!(json!(field("reason")[..5]), json!(["bad_output", "llm_down", "llm_down", "bad_output", "timeout"]));
    assert!(field("source")[..5].iter().all(|s| s == "fallback") && field("source")[5..].iter().all(|s| s == "model"));
    let last = |i: usize| ["verdict", "p_spam", "category", "category_id", "p_missing"].map(|k| field(k)[i].clone());
    assert_eq!(json!(last(5)), json!(["spam", null, "loan", "pinjol", true]));
    assert_eq!(json!(last(6)), json!(["spam", 0.9, null, null, false]));
}

#[tokio::test]
async fn a_model_that_is_down_is_not_asked() {
    let llm = fake(Duration::from_secs(10), |_| Ok(response("ham | none", 0.1)));
    llm.up.store(false, Ordering::SeqCst);
    let mut cfg = post_config(60 * MS);
    cfg.post.decision_deadline = 100 * MS;
    let srv = start_model(cfg, llm.clone()).await;
    tokio::time::sleep(150 * MS).await;
    let before = llm.calls.load(Ordering::SeqCst);
    let seen = items(&mut srv.post_stream(None).await, 4).await;
    assert!(seen[2..].iter().all(|i| i["result"]["reason"] == "llm_down"));
    assert!(shown_at(&seen[3]) - shown_at(&seen[2]) < 100, "no waiting for the deadline");
    assert_eq!(llm.calls.load(Ordering::SeqCst), before);
    let health: Value = srv.get("/health", Uuid::new_v4()).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["post_llm"], "down");
}

#[tokio::test]
async fn pauses_without_viewers() {
    let llm = fake(MS, |_| Ok(response("ham | none", 0.1)));
    let mut cfg = post_config(60 * MS);
    cfg.post.idle_pause = 150 * MS;
    let srv = start_model(cfg, llm.clone()).await;
    let post = srv.app.post.clone().unwrap();
    tokio::time::sleep(500 * MS).await;
    let paused = post.snapshot();
    assert_eq!(json!([paused["status"], paused["current"]]), json!(["paused", null]));
    let calls = llm.calls.load(Ordering::SeqCst);
    assert!(calls >= 2);
    // A message can wait during the pause.
    let id = send_ok(&srv, Uuid::new_v4(), "anybody there?").await;
    tokio::time::sleep(200 * MS).await;
    assert_eq!(llm.calls.load(Ordering::SeqCst), calls, "nobody watches, nobody asks the model");
    assert_eq!(post.snapshot()["queue"], json!({ "length": 1, "ids": [id] }));

    let mut sse = srv.post_stream(None).await;
    let first = sse.next().await.unwrap();
    assert_eq!(first.event, "snapshot");
    if first.data["status"] == "paused" {
        assert_eq!(sse.next().await.unwrap().event, "resumed");
    }
    assert_eq!(next_of(&mut sse, "item").await.data["id"], id.as_str());
    drop(sse);
    tokio::time::sleep(500 * MS).await;
    assert_eq!(post.snapshot()["status"], "paused");
}

// ----- messages of visitors -----

#[tokio::test]
async fn messages_are_checked() {
    let blocklist = Blocklist::parse("jelek").unwrap();
    let mut cfg = post_config(Duration::from_secs(60));
    cfg.post.queue.max_pending_per_session = 100;
    let srv = start_post(cfg, random_messages(), blocklist, None).await;
    let me = Uuid::new_v4();
    let text = |t: &str| json!({ "text": t });

    for (body, status, code) in [
        (json!({}), 400, "bad_request"),
        (json!([1]), 400, "bad_request"),
        (json!({ "text": 5 }), 400, "bad_request"),
        (json!({ "text": "hi", "name": 5 }), 400, "bad_request"),
        (text("a\u{0}b"), 400, "bad_text"),
        (text("\u{1b}[31mred"), 400, "bad_text"),
        (text(""), 400, "empty"),
        (text(" \r\n\u{200b}\t"), 400, "empty"),
        (text(&"😂".repeat(281)), 400, "too_long"),
        (text(&"x".repeat(5_000)), 400, "too_long"),
        (text("kamu JELEK!"), 422, "message_rejected"),
    ] {
        let (got, answer) = send(&srv, me, body.clone()).await;
        assert_eq!((got, &answer["error"]["code"]), (status, &json!(code)), "{body}");
    }
    let raw = |body: String| srv.post("/api/post/messages", me).body(body).send();
    assert_eq!(raw("{\"text\": ".into()).await.unwrap().status(), 400, "not JSON");
    assert_eq!(srv.app.post.as_ref().unwrap().snapshot()["queue"]["length"], 0);

    let (status, first) = send(&srv, me, text(&"😂".repeat(280))).await;
    assert_eq!((status, &first["position"]), (202, &json!(1)));
    assert!((55_000..=60_000).contains(&first["eta_ms"].as_u64().unwrap()), "{first}");
    // The same, with every emoji written as two JSON escapes: 3,360 bytes.
    let escaped = format!(r#"{{"text": "{}", "name": null}}"#, r"\ud83d\ude02".repeat(280));
    let second: Value = raw(escaped).await.unwrap().json().await.unwrap();
    assert_eq!(second["position"], 2);
    assert_eq!(second["eta_ms"].as_u64().unwrap() / 1_000, first["eta_ms"].as_u64().unwrap() / 1_000 + 7);

    let no_session = srv.client.post(format!("{}/api/post/messages", srv.base)).header("x-api-key", srv.key());
    let answer: Value = no_session.json(&text("hi")).send().await.unwrap().json().await.unwrap();
    assert_eq!(answer["error"]["code"], "invalid_session");
    let res = srv.client.post(format!("{}/api/post/messages", srv.base)).json(&text("hi")).send().await.unwrap();
    assert_eq!(res.status(), 401, "the API key is needed here too");
}

#[tokio::test]
async fn limits() {
    let error = |(status, body): (u16, Value)| (status, body["error"]["code"].as_str().unwrap().to_string());
    let hi = || json!({ "text": "hi" });
    let wait = Duration::from_secs(60);

    let mut cfg = post_config(wait);
    cfg.post.queue.cooldown = Duration::from_secs(10);
    cfg.post.queue.ip_per_minute = 2;
    let srv = start_mock(cfg).await;
    let me = Uuid::new_v4();
    assert_eq!(send(&srv, me, hi()).await.0, 202);
    let (status, body) = send(&srv, me, hi()).await;
    assert_eq!((status, &body["error"]["code"]), (429, &json!("rate_limited")));
    assert_eq!(body["error"]["retry_after_sec"], 10);
    assert_eq!(send(&srv, Uuid::new_v4(), hi()).await.0, 202);
    let (_, body) = send(&srv, Uuid::new_v4(), hi()).await;
    assert_eq!(body["error"]["retry_after_sec"], 60, "two a minute from this IP");
    let other_ip = srv.post("/api/post/messages", Uuid::new_v4()).header("x-forwarded-for", "9.9.9.9").json(&hi());
    assert_eq!(other_ip.send().await.unwrap().status(), 202);

    let mut cfg = post_config(wait);
    cfg.post.queue.max = 3;
    let srv = start_mock(cfg).await;
    assert_eq!((send(&srv, me, hi()).await.0, send(&srv, me, hi()).await.0), (202, 202));
    assert_eq!(error(send(&srv, me, hi()).await), (429, "too_many_pending".into()));
    assert_eq!(send(&srv, Uuid::new_v4(), hi()).await.0, 202);
    assert_eq!(error(send(&srv, Uuid::new_v4(), hi()).await), (429, "queue_full".into()));
}

#[tokio::test]
async fn messages_that_wait_too_long_are_dropped() {
    let mut cfg = post_config(Duration::from_secs(60));
    cfg.post.queue.ttl = 300 * MS;
    let srv = start_mock(cfg).await;
    let mut sse = srv.post_stream(None).await;
    send_ok(&srv, Uuid::new_v4(), "too late").await;
    assert_eq!(next_of(&mut sse, "queue").await.data["length"], 1);
    let asked = Instant::now();
    assert_eq!(next_of(&mut sse, "queue").await.data, json!({ "length": 0, "ids": [] }));
    assert!(asked.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn cancelling() {
    let srv = start_mock(post_config(400 * MS)).await;
    let mut sse = srv.post_stream(None).await;
    let (me, other) = (Uuid::new_v4(), Uuid::new_v4());
    let first = send_ok(&srv, me, "first").await;
    let second = send_ok(&srv, me, "second").await;
    let (status, body) = cancel(&srv, other, &second).await;
    assert_eq!((status, &body["error"]["code"]), (404, &json!("message_not_found")));
    assert_eq!(cancel(&srv, me, &second).await, (204, Value::Null));
    assert_eq!(cancel(&srv, me, &second).await.0, 404);

    while next_of(&mut sse, "item").await.data["id"] != first.as_str() {}
    let (status, body) = cancel(&srv, me, &first).await;
    assert_eq!((status, &body["error"]["code"]), (409, &json!("already_processing")));
    assert_eq!(cancel(&srv, other, &first).await.0, 404);
    let after = items(&mut sse, 2).await;
    assert!(after.iter().all(|i| i["origin"] == "random"), "the cancelled message never shows up");

    let url = format!("{}/api/post/messages/{first}", srv.base);
    let preflight = srv.client.request(reqwest::Method::OPTIONS, url).header("origin", "http://localhost:3000");
    let res = preflight.header("access-control-request-method", "DELETE").send().await.unwrap();
    assert!(res.headers()["access-control-allow-methods"].to_str().unwrap().contains("DELETE"), "a browser may cancel");
}

// ----- streams -----

#[tokio::test]
async fn texts_stay_secret_until_their_turn() {
    let srv = start_mock(post_config(400 * MS)).await;
    let mut sse = srv.post_stream(None).await;
    let id = send_ok(&srv, Uuid::new_v4(), "geheimnis").await;
    loop {
        let e = sse.next().await.unwrap();
        if e.event == "item" && e.data["id"] == id.as_str() {
            break;
        }
        assert!(!e.data.to_string().contains("geheimnis"), "{e:?}");
    }
}

#[tokio::test]
async fn reconnecting() {
    let mut cfg = post_config(50 * MS);
    cfg.post.sse_replay = 12;
    let srv = start_mock(cfg).await;
    let mut sse = srv.post_stream(None).await;
    let first = sse.next().await.unwrap().id.unwrap();
    assert!(first > 1_700_000_000_000, "ids start at the clock, so a restarted server never reuses one");
    for id in first + 1..first + 5 {
        assert_eq!(sse.next().await.unwrap().id, Some(id), "no gap and no repeat");
    }
    drop(sse);
    let e = srv.post_stream(Some(first + 2)).await.next().await.unwrap();
    assert_eq!(e.id, Some(first + 3), "only what was missed");
    assert_ne!(e.event, "snapshot");
    tokio::time::sleep(600 * MS).await;
    for id in [0, first, first + 1_000_000] {
        assert_eq!(srv.post_stream(Some(id)).await.next().await.unwrap().event, "snapshot", "last id {id}");
    }

    // SIGTERM: every stream ends, and no new messages are taken.
    let mut sse = srv.post_stream(None).await;
    state::shutdown(&srv.app).await;
    while sse.next().await.is_some() {}
    let (status, body) = send(&srv, Uuid::new_v4(), json!({ "text": "hi" })).await;
    assert_eq!((status, &body["error"]["code"]), (503, &json!("shutting_down")));
}

// ----- admin -----

async fn admin(srv: &TestServer, action: &str, key: &str) -> (u16, Value) {
    let req = srv.post(&format!("/api/post/admin/{action}"), Uuid::new_v4()).header("x-admin-key", key);
    let res = req.send().await.unwrap();
    (res.status().as_u16(), res.json().await.unwrap())
}

#[tokio::test]
async fn purging_empties_every_screen() {
    let mut cfg = post_config(300 * MS);
    cfg.post.admin_key = Some("broom".into());
    let srv = start_mock(cfg).await;
    let mut sse = srv.post_stream(None).await;
    let id = send_ok(&srv, Uuid::new_v4(), "something nasty").await;
    while next_of(&mut sse, "item").await.data["id"] != id.as_str() {}
    let before = next_of(&mut sse, "stats").await.id.unwrap();

    assert_eq!(admin(&srv, "purge", "wrong").await.0, 403);
    assert_eq!(admin(&srv, "purge", "broom").await.0, 200);
    let purged = Instant::now();
    next_of(&mut sse, "purge").await;
    let snapshot = sse.next().await.unwrap();
    assert_eq!(snapshot.event, "snapshot");
    assert_eq!(json!([snapshot.data["current"], snapshot.data["history"]]), json!([null, []]));
    assert_eq!(next_of(&mut sse, "item").await.data["origin"], "random");
    assert!(purged.elapsed() < 250 * MS, "the next message does not wait for the purged one");

    // Nobody gets it back by connecting again.
    for last in [None, Some(before - 3), Some(before)] {
        let mut again = srv.post_stream(last).await;
        for _ in 0..3 {
            let e = again.next().await.unwrap();
            assert!(!e.data.to_string().contains("nasty"), "after {last:?}: {e:?}");
        }
    }
}

#[tokio::test]
async fn clearing_the_queue() {
    let mut cfg = post_config(400 * MS);
    cfg.post.admin_key = Some("broom".into());
    let srv = start_mock(cfg).await;
    let mut sse = srv.post_stream(None).await;
    next_of(&mut sse, "item").await;
    for i in 0..3 {
        send_ok(&srv, Uuid::new_v4(), &format!("nasty {i}")).await;
    }
    // Until the first one has left the queue and waits for its turn.
    while next_of(&mut sse, "queue").await.data["length"] != 3 {}
    assert_eq!(next_of(&mut sse, "queue").await.data["length"], 2);
    assert_eq!(admin(&srv, "clear-queue", "").await.0, 403);
    assert_eq!(admin(&srv, "clear-queue", "broom").await, (200, json!({ "cleared": 2 })));
    assert_eq!(next_of(&mut sse, "queue").await.data["length"], 0);
    assert!(items(&mut sse, 3).await.iter().all(|i| i["origin"] == "random"), "not even the prefetched one");
    // Later messages are welcome.
    let id = send_ok(&srv, Uuid::new_v4(), "hello").await;
    while next_of(&mut sse, "item").await.data["id"] != id.as_str() {}
}

#[tokio::test]
async fn without_admin_key_nobody_is_admin() {
    let srv = start_mock(post_config(400 * MS)).await;
    for action in ["purge", "clear-queue"] {
        let (status, body) = admin(&srv, action, "").await;
        assert_eq!((status, &body["error"]["code"]), (403, &json!("admin_only")), "{action}");
    }
}

#[tokio::test]
async fn switched_off() {
    let srv = start(Config::for_tests()).await;
    let me = Uuid::new_v4();
    let snapshot: Value = srv.get("/api/post", me).send().await.unwrap().json().await.unwrap();
    assert_eq!(snapshot, json!({ "status": "disabled" }));
    let (status, body) = send(&srv, me, json!({ "text": "hi" })).await;
    assert_eq!((status, &body["error"]["code"]), (503, &json!("post_disabled")));
    assert_eq!(srv.get("/api/post/stream", me).send().await.unwrap().status(), 503);
    let health: Value = srv.get("/health", me).send().await.unwrap().json().await.unwrap();
    assert_eq!(json!([health["post_llm"], health["post_llm_mode"]]), json!(["off", "mock"]));
}
