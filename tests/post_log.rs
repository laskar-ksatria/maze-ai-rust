//! No text and no name of a visitor may reach the log, not even at level
//! `trace`. Alone in its file, because the log belongs to the whole process.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::{get, post};
use axum::{Json, Router};
use common::{random_messages, start_post};
use pixel_maze_backend::config::Config;
use pixel_maze_backend::llm::HttpLlm;
use pixel_maze_backend::post::text::Blocklist;
use serde_json::{Value, json};
use tracing_subscriber::filter::LevelFilter;
use uuid::Uuid;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Answers like llama-server, every third time with something unreadable.
async fn llama_server() -> String {
    let calls = Arc::new(Mutex::new(0));
    let answer = move |Json(req): Json<Value>| async move {
        let mut calls = calls.lock().unwrap();
        *calls += 1;
        let text = req["messages"][1]["content"].as_str().unwrap().to_string();
        if *calls % 3 == 0 {
            return Err((axum::http::StatusCode::INTERNAL_SERVER_ERROR, text));
        }
        let content = if *calls % 3 == 1 { "ham | none".into() } else { text };
        Ok(Json(json!({ "choices": [{ "message": { "content": content } }] })))
    };
    let app = Router::new().route("/health", get(|| async { "ok" })).route("/v1/chat/completions", post(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test]
async fn the_log_never_quotes_a_visitor() {
    let log = Captured::default();
    let writer = log.clone();
    tracing_subscriber::fmt().with_max_level(LevelFilter::TRACE).with_writer(move || writer.clone()).init();

    let mut cfg = Config::for_tests();
    cfg.post.enabled = true;
    (cfg.post.item_min, cfg.post.item_max, cfg.post.prefetch) =
        (Duration::from_millis(30), Duration::from_millis(30), Duration::from_millis(10));
    cfg.post.queue.ip_per_minute = 1_000;
    let llm = HttpLlm::new(&llama_server().await, Duration::from_secs(5), None).unwrap();
    let mut srv = start_post(cfg, random_messages(), Blocklist::default(), Some(Arc::new(llm))).await;
    let mut sse = srv.post_stream(None).await;

    let secret = |i: usize| (format!("rahasia{i}zq"), format!("nama{i}zq"));
    let mut ids = Vec::new();
    for i in 0..20 {
        let (text, name) = secret(i);
        let body = json!({ "text": format!("this is {text} ok"), "name": name });
        let res = srv.post("/api/post/messages", Uuid::new_v4()).json(&body).send().await.unwrap();
        assert_eq!(res.status(), 202);
        ids.push(res.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string());
        // Refused ones stay out of the log as well.
        for bad in [format!(r#"{{"text": 5, "name": "{text}"}}"#), format!(r#"{{"text": "{name}\u0000"}}"#)] {
            let res = srv.post("/api/post/messages", Uuid::new_v4()).body(bad).send().await.unwrap();
            assert_eq!(res.status(), 400);
        }
    }
    let mut left = ids.clone();
    while !left.is_empty() {
        let e = sse.next().await.unwrap();
        if e.event == "item" {
            left.retain(|id| e.data["id"] != id.as_str());
        }
    }
    let post = srv.app.post.clone().unwrap();
    post.log_metrics();
    assert!(srv.drain_writes().is_empty(), "nothing goes to the database");

    let log = String::from_utf8_lossy(&log.0.lock().unwrap()).to_string();
    for i in 0..20 {
        let (text, name) = secret(i);
        for word in [text, name] {
            let quoted = log.lines().find(|l| l.contains(&word));
            assert_eq!(quoted, None, "{word} is in the log");
        }
    }
    // The log does work: it has the items, the failed calls and the HTTP layer.
    assert!(ids.iter().all(|id| log.contains(id.as_str())), "every message is logged by its id");
    for expected in ["HTTP 500", "post metrics", "TRACE", "hyper"] {
        assert!(log.contains(expected), "{expected} is missing, so the test sees too little");
    }
}
