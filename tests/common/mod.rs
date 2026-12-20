//! Test server with `MockLlm` and a store that records writes in a channel.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use futures_util::{Stream, StreamExt};
use pixel_maze_backend::config::Config;
use pixel_maze_backend::engine::FarmModule;
use pixel_maze_backend::farm::prompt::FarmSpec;
use pixel_maze_backend::http::router;
use pixel_maze_backend::llm::{ChatModel, LabelModel, LlmClient, MockLlm};
use pixel_maze_backend::post::prompt::PostSpec;
use pixel_maze_backend::post::random::RandomMessage;
use pixel_maze_backend::post::text::Blocklist;
use pixel_maze_backend::post::{Post, random};
use pixel_maze_backend::state::{self, App, AppState, Prompts};
use pixel_maze_backend::store::{Store, WriteOp};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

pub struct TestServer {
    pub base: String,
    pub app: AppState,
    pub writes: mpsc::Receiver<WriteOp>,
    pub client: reqwest::Client,
}

pub async fn start(config: Config) -> TestServer {
    let llm = Arc::new(MockLlm::new(config.mock_delay, config.mock_error_rate));
    start_with_llm(config, llm).await
}

pub async fn start_with_llm(config: Config, llm: Arc<dyn LlmClient>) -> TestServer {
    let (tx, rx) = mpsc::channel(200_000);
    let prompts = Prompts::load(&config.prompt_dir).unwrap();
    let farm = config.farm.enabled.then(|| farm_module(&config, None));
    start_app(App::new(config, prompts, llm, Store::with_sender(tx), farm, None), rx).await
}

/// `llm`: who decides on the farm; `None` = the teacher (mock).
pub fn farm_module(config: &Config, llm: Option<Arc<dyn ChatModel>>) -> FarmModule {
    FarmModule::new(&config.farm, FarmSpec::load(&config.farm.spec_path).unwrap(), llm)
}

/// The farm only, decided by `llm` (or the teacher).
pub async fn start_farm(config: Config, llm: Option<Arc<dyn ChatModel>>) -> TestServer {
    let (tx, rx) = mpsc::channel(200_000);
    let prompts = Prompts::load(&config.prompt_dir).unwrap();
    let maze = Arc::new(MockLlm::new(config.mock_delay, config.mock_error_rate));
    let farm = farm_module(&config, llm);
    start_app(App::new(config, prompts, maze, Store::with_sender(tx), Some(farm), None), rx).await
}

/// The random messages the server is shipped with.
pub fn random_messages() -> Vec<RandomMessage> {
    random::load(&Config::for_tests().post.random_path).unwrap()
}

/// The post only, decided by `llm` (or the word rules).
pub async fn start_post(
    config: Config,
    messages: Vec<RandomMessage>,
    blocklist: Blocklist,
    llm: Option<Arc<dyn LabelModel>>,
) -> TestServer {
    let (tx, rx) = mpsc::channel(200_000);
    let prompts = Prompts::load(&config.prompt_dir).unwrap();
    let maze = Arc::new(MockLlm::new(config.mock_delay, config.mock_error_rate));
    let spec = PostSpec::load(&config.post.spec_path).unwrap();
    let post = Post::new(config.post.clone(), spec, messages, blocklist, llm);
    start_app(App::new(config, prompts, maze, Store::with_sender(tx), None, Some(post)), rx).await
}

async fn start_app(app: AppState, rx: mpsc::Receiver<WriteOp>) -> TestServer {
    state::spawn_background(&app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let service = router(app.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    TestServer { base: format!("http://{addr}"), app, writes: rx, client: reqwest::Client::new() }
}

impl TestServer {
    pub fn key(&self) -> &str {
        &self.app.config.api_key
    }

    pub fn post(&self, path: &str, session: Uuid) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base))
            .header("x-api-key", self.key())
            .header("x-session-id", session.to_string())
    }

    pub fn get(&self, path: &str, session: Uuid) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .header("x-api-key", self.key())
            .header("x-session-id", session.to_string())
    }

    pub async fn create(&self, session: Uuid) -> Value {
        let res = self.post("/api/games", session).send().await.unwrap();
        assert_eq!(res.status(), 201, "create");
        res.json().await.unwrap()
    }

    pub async fn start_game(&self, session: Uuid, id: &str) {
        let res = self.post(&format!("/api/games/{id}/start"), session).send().await.unwrap();
        assert_eq!(res.status(), 202, "start");
    }

    /// `start-step`: the model decides every single cell.
    pub async fn start_game_step(&self, session: Uuid, id: &str) -> Value {
        let res = self.post(&format!("/api/games/{id}/start-step"), session).send().await.unwrap();
        assert_eq!(res.status(), 202, "start-step");
        res.json().await.unwrap()
    }

    /// SSE with the key in the query string, like `EventSource` does.
    pub async fn stream(&self, id: &str, last_event_id: Option<u64>) -> SseClient {
        self.sse(&format!("/api/games/{id}/stream"), last_event_id).await
    }

    pub async fn farm_stream(&self, id: &str, last_event_id: Option<u64>) -> SseClient {
        self.sse(&format!("/api/farms/{id}/stream"), last_event_id).await
    }

    pub async fn post_stream(&self, last_event_id: Option<u64>) -> SseClient {
        self.sse("/api/post/stream", last_event_id).await
    }

    async fn sse(&self, path: &str, last_event_id: Option<u64>) -> SseClient {
        let mut req = self.client.get(format!("{}{path}?api_key={}", self.base, self.key()));
        if let Some(l) = last_event_id {
            req = req.header("last-event-id", l.to_string());
        }
        let res = req.send().await.unwrap();
        assert_eq!(res.status(), 200, "stream");
        assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
        SseClient { body: Box::pin(res.bytes_stream()), buf: String::new() }
    }

    /// Everything the store received so far.
    pub fn drain_writes(&mut self) -> Vec<WriteOp> {
        let mut out = Vec::new();
        while let Ok(op) = self.writes.try_recv() {
            out.push(op);
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct SseEvent {
    pub id: Option<u64>,
    pub event: String,
    pub data: Value,
}

pub struct SseClient {
    body: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    buf: String,
}

impl SseClient {
    /// Next event (comments such as `: ping` are skipped); `None` when closed.
    pub async fn next(&mut self) -> Option<SseEvent> {
        loop {
            if let Some(end) = self.buf.find("\n\n") {
                let block: String = self.buf.drain(..end + 2).collect();
                let mut ev = SseEvent { id: None, event: "message".into(), data: Value::Null };
                let mut data = String::new();
                let mut any = false;
                for line in block.lines() {
                    if line.starts_with(':') || line.is_empty() {
                        continue;
                    }
                    any = true;
                    let (k, v) = line.split_once(':').unwrap_or((line, ""));
                    let v = v.strip_prefix(' ').unwrap_or(v);
                    match k {
                        "id" => ev.id = v.parse().ok(),
                        "event" => ev.event = v.to_string(),
                        "data" => data.push_str(v),
                        _ => {}
                    }
                }
                if !any {
                    continue;
                }
                ev.data = serde_json::from_str(&data).unwrap_or(Value::String(data));
                return Some(ev);
            }
            match tokio::time::timeout(Duration::from_secs(20), self.body.next()).await {
                Ok(Some(Ok(chunk))) => self.buf.push_str(&String::from_utf8_lossy(&chunk)),
                Ok(_) => return None,
                Err(_) => panic!("no SSE data for 20 s"),
            }
        }
    }

    /// Reads until the stream closes.
    pub async fn collect(&mut self) -> Vec<SseEvent> {
        let mut out = Vec::new();
        while let Some(e) = self.next().await {
            out.push(e);
        }
        out
    }
}
