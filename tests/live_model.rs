//! Integration with a real llama-server (docs: `qwen3.5-0.8b-maze/docs/api.md`).
//! Ignored by default because it needs the model running:
//!
//! ```sh
//! cargo test --test live_model -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `LLM_BASE_URL` (default `http://127.0.0.1:4010/v1`), `LLM_MODEL`,
//! `LLM_API_KEY` (if the server has one), `LIVE_GAMES` (default 4),
//! `LIVE_DIFFICULTY` (`normal` or `hard`, default `normal`),
//! `LIVE_WALK` (`corridor` = `/start`, `cell` = `/start-step`, default `corridor`).
//! One test at a time: the prefix-cache check needs the slots to itself.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use pixel_maze_backend::config::{Config, LlmMode};
use pixel_maze_backend::llm::client::parse_decision;
use pixel_maze_backend::llm::types::ChatResponse;
use pixel_maze_backend::llm::{ChatMessage, ChatRequest, HttpLlm, LlmClient};
use pixel_maze_backend::maze::labels::labels;
use pixel_maze_backend::maze::{Difficulty, Label, Level, MazeGame, generate_maze_map, text};
use pixel_maze_backend::state::Prompts;
use pixel_maze_backend::store::WriteOp;
use pixel_maze_backend::store::models::LlmCallDoc;
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::{Value, json};
use uuid::Uuid;

/// What a correctly configured server appends: an empty thinking block.
const GENERATION_PROMPT: &str = "<|im_start|>assistant\n<think>\n\n</think>\n\n";

fn env(key: &str, default: &str) -> String {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| default.to_string())
}

fn base_url() -> String {
    env("LLM_BASE_URL", "http://127.0.0.1:4010/v1").trim_end_matches('/').to_string()
}

/// `…/v1` -> `…` (where `/health`, `/props`, `/apply-template` live).
fn root_url() -> String {
    let base = base_url();
    base.strip_suffix("/v1").unwrap_or(&base).to_string()
}

fn model() -> String {
    env("LLM_MODEL", "maze-qwen3.5-0.8b")
}

fn api_key() -> Option<String> {
    std::env::var("LLM_API_KEY").ok().filter(|k| !k.trim().is_empty())
}

fn prompts() -> Prompts {
    Prompts::load(&Config::for_tests().prompt_dir).unwrap()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(60)).build().unwrap()
}

async fn get(path: &str) -> Value {
    let mut req = client().get(path);
    if let Some(k) = api_key() {
        req = req.bearer_auth(k);
    }
    let res = req.send().await.unwrap_or_else(|e| panic!("GET {path}: {e} (is llama-server running?)"));
    assert!(res.status().is_success(), "GET {path}: HTTP {}", res.status());
    res.json().await.unwrap()
}

async fn post(path: &str, body: &Value) -> Value {
    let mut req = client().post(path).json(body);
    if let Some(k) = api_key() {
        req = req.bearer_auth(k);
    }
    let res = req.send().await.unwrap_or_else(|e| panic!("POST {path}: {e}"));
    let status = res.status();
    let body: Value = res.json().await.unwrap();
    assert!(status.is_success(), "POST {path}: HTTP {status}: {body}");
    body
}

/// The prompt text llama-server builds from a request (no model run).
async fn render(req: &Value) -> String {
    post(&format!("{}/apply-template", root_url()), req).await["prompt"].as_str().unwrap().to_string()
}

async fn token_count(prompt: &str) -> usize {
    let body = json!({ "content": prompt, "add_special": false, "parse_special": true });
    post(&format!("{}/tokenize", root_url()), &body).await["tokens"].as_array().unwrap().len()
}

/// The request the game loop sends for the first turn of a game.
fn first_turn(prompts: &Prompts, game: &MazeGame) -> ChatRequest {
    ChatRequest {
        model: model(),
        messages: vec![ChatMessage::system(&prompts.system), ChatMessage::user(text::first_prompt(game))],
        tools: prompts.tools.clone(),
        tool_choice: "auto",
        temperature: 0,
        max_tokens: 128,
        stream: false,
    }
}

#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_model -- --ignored --nocapture --test-threads=1"]
async fn server_is_set_up_like_training() {
    let root = root_url();
    let health = get(&format!("{root}/health")).await;
    assert_eq!(health["status"], "ok", "/health: {health}");

    let models = get(&format!("{}/models", base_url())).await;
    assert_eq!(models["data"][0]["id"], model(), "LLM_MODEL must match the server's alias");

    let props = get(&format!("{root}/props")).await;
    let slots = props["total_slots"].as_u64().unwrap();
    let n_ctx = props["default_generation_settings"]["n_ctx"].as_u64().unwrap();
    println!("server: {} slots, {n_ctx} tokens per slot, build {}", slots, props["build_info"]);
    assert_eq!(slots, 2, "LLM_MAX_CONCURRENCY (default 2) should equal llama-server -np");

    let prompts = prompts();
    let mut rng = StdRng::seed_from_u64(7);
    let game = MazeGame::new(generate_maze_map(Level::Forest, &mut rng));
    let req = first_turn(&prompts, &game);
    let body = serde_json::to_value(&req).unwrap();
    assert!(body.get("chat_template_kwargs").is_none(), "must not override the server's enable_thinking");

    // Thinking off, system prompt and the 4 tools rendered.
    let prompt = render(&body).await;
    assert!(prompt.ends_with(GENERATION_PROMPT), "thinking is on: prompt ends with {:?}", &prompt[prompt.len() - 60..]);
    assert!(prompt.contains(&prompts.system), "system prompt not rendered as is");
    for name in ["move_up", "move_down", "move_left", "move_right"] {
        assert!(prompt.contains(name), "tool {name} missing from the prompt");
    }

    // Tool call ids are not part of the prompt (ours are per game, the
    // reference client's restart per round).
    let mut a = body.clone();
    let mut b = body.clone();
    for (v, id) in [(&mut a, "call_1"), (&mut b, "call_99")] {
        let turn = [
            json!({"role": "assistant", "content": "Going right.", "tool_calls": [{"id": id, "type": "function", "function": {"name": "move_right", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": id, "name": "move_right", "content": "{\"result\": \"moved\", \"message\": \"x\"}"}),
        ];
        v["messages"].as_array_mut().unwrap().extend(turn);
    }
    assert_eq!(render(&a).await, render(&b).await, "tool call ids change the prompt");

    // One real decision, read the raw way and through HttpLlm.
    let t0 = Instant::now();
    let raw = post(&format!("{}/chat/completions", base_url()), &body).await;
    let first_ms = t0.elapsed().as_millis();
    println!("first turn ({first_ms} ms): {}", raw["choices"][0]["message"]);
    assert_eq!(raw["choices"][0]["finish_reason"], "tool_calls");
    assert!(raw["choices"][0]["message"].get("reasoning_content").is_none(), "thinking is on");
    let parsed: ChatResponse = serde_json::from_value(raw.clone()).unwrap();
    let decision = parse_decision(parsed.choices.into_iter().next().unwrap().message);
    let dir = decision.direction.expect("no move in the answer");
    assert!(!decision.format_fallback);
    let around = labels(&game);
    let label = around.iter().find(|(d, _)| *d == dir).unwrap().1;
    assert_ne!(label, Label::Wall, "first move into a wall; around: {around:?}");

    let llm = HttpLlm::new(&base_url(), Duration::from_secs(30), api_key().as_deref()).unwrap();
    let via_client = llm.decide(&req, &game).await.unwrap();
    assert_eq!(via_client, decision, "temperature 0 must give the same answer");

    // Second turn: history appended as is, so the slot cache is reused.
    let mut next = game.clone();
    let outcome = next.walk(dir);
    let mut req2 = req.clone();
    req2.messages.push(ChatMessage::assistant(decision.content.clone(), 1, dir));
    req2.messages.push(ChatMessage::tool(1, dir, text::tool_content(outcome.result.as_str(), &outcome.message)));
    let body2 = serde_json::to_value(&req2).unwrap();
    let prompt2 = render(&body2).await;
    assert!(prompt2.starts_with(&prompt), "turn 1's prompt is not a prefix of turn 2's: no cache reuse");
    let t0 = Instant::now();
    let raw2 = post(&format!("{}/chat/completions", base_url()), &body2).await;
    let cached = raw2["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
    let total = raw2["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
    println!("second turn ({} ms): {cached}/{total} prompt tokens from cache", t0.elapsed().as_millis());
    assert!(cached > 0, "prefix cache not used");
}

#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_model -- --ignored --nocapture --test-threads=1"]
async fn full_games_over_http_and_sse() {
    let games: usize = env("LIVE_GAMES", "4").parse().unwrap();
    let mut cfg = Config::for_tests();
    cfg.llm_mode = LlmMode::Http;
    cfg.llm_base_url = base_url();
    cfg.llm_model = model();
    cfg.llm_api_key = api_key();
    cfg.maze_difficulty =
        Difficulty::parse(&env("LIVE_DIFFICULTY", "normal")).expect("LIVE_DIFFICULTY: normal or hard");
    let llm = Arc::new(HttpLlm::new(&cfg.llm_base_url, cfg.llm_timeout, cfg.llm_api_key.as_deref()).unwrap());
    let mut srv = common::start_with_llm(cfg, llm).await;

    // The health poller marks the model up on its first tick.
    let t0 = Instant::now();
    while !srv.app.llm_ready() {
        assert!(t0.elapsed() < Duration::from_secs(5), "model never reported up on /health");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let t0 = Instant::now();
    let cell = match env("LIVE_WALK", "corridor").as_str() {
        "corridor" => false,
        "cell" => true,
        other => panic!("LIVE_WALK: corridor or cell, not {other}"),
    };
    let results = join_all((0..games).map(|_| play_one(&srv, cell))).await;
    let wall_ms = t0.elapsed().as_millis();

    let mut calls: Vec<LlmCallDoc> = srv
        .drain_writes()
        .into_iter()
        .filter_map(|op| match op {
            WriteOp::LlmCall(c) => Some(*c),
            _ => None,
        })
        .collect();
    calls.sort_by_key(|c| (c.game_id.clone(), c.call));

    println!(
        "\n{:<38} {:>6} {:>5} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7}",
        "game", "result", "junc", "route", "calls", "steps", "walls", "map%", "ms"
    );
    let mut escaped = 0;
    for (id, events) in &results {
        let map = &events[0].data;
        let end = &events.last().unwrap().data;
        let stats = &end["stats"];
        let reason = end["reason"].as_str().unwrap();
        escaped += (reason == "exit") as usize;
        let cols: Vec<String> =
            [&stats["model_calls"], &stats["steps"], &stats["wall_hits"], &stats["mapped_pct"], &end["duration_ms"]]
                .iter()
                .map(|v| v.to_string())
                .collect();
        println!(
            "{id:<38} {reason:>6} {:>5} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7}",
            map["junctions"].to_string(),
            map["shortest_path"].to_string(),
            cols[0],
            cols[1],
            cols[2],
            cols[3],
            cols[4]
        );
        assert!(matches!(reason, "exit" | "limit"), "game {id} ended with {reason}");
        let errors: Vec<_> = events.iter().filter(|e| e.event == "error").map(|e| &e.data).collect();
        assert!(errors.is_empty(), "game {id}: model errors {errors:?}");
        let thoughts = events.iter().filter(|e| e.event == "thought");
        assert!(thoughts.clone().all(|e| !e.data["text"].as_str().unwrap().contains("<think>")));
        let model_calls = stats["model_calls"].as_u64().unwrap() as usize;
        assert_eq!(calls.iter().filter(|c| &c.game_id == id).count(), model_calls, "one LLM record per call");
    }

    let mut lat: Vec<i64> = calls.iter().map(|c| c.latency_ms).collect();
    lat.sort();
    let pct = |p: f64| lat[((lat.len() - 1) as f64 * p).round() as usize];
    let fallbacks = calls.iter().filter(|c| c.format_fallback).count();
    let no_move = calls.iter().filter(|c| c.tool_name.is_none()).count();
    let refused = calls.iter().filter(|c| c.guard == "refused").count();
    println!(
        "\n{escaped}/{games} escaped in {wall_ms} ms | {} model calls, p50 {} ms, p95 {} ms, max {} ms | \
         refused {refused}, format fallbacks {fallbacks}, no move {no_move}",
        lat.len(),
        pct(0.5),
        pct(0.95),
        lat.last().unwrap()
    );
    assert_eq!(fallbacks, 0, "the model wrote tool calls as text");
    assert_eq!(no_move, 0, "the model answered without a tool call");

    // Every request fits a slot's context, and within a round each prompt
    // extends the previous one (the slot cache is reused).
    let props = get(&format!("{}/props", root_url())).await;
    let n_ctx = props["default_generation_settings"]["n_ctx"].as_u64().unwrap() as usize;
    let tools = prompts().tools;
    let body = |c: &LlmCallDoc| json!({ "model": model(), "messages": c.request_messages.clone().into_relaxed_extjson(), "tools": tools });
    let longest = calls.iter().max_by_key(|c| body(c).to_string().len()).unwrap();
    let tokens = token_count(&render(&body(longest)).await).await;
    println!("longest prompt: {tokens} tokens (+128 answer) of {n_ctx}");
    assert!(tokens + 128 <= n_ctx, "longest prompt does not fit the slot");

    let first_game = &results[0].0;
    let round1: Vec<&LlmCallDoc> = calls.iter().filter(|c| &c.game_id == first_game && c.round == 1).collect();
    let mut prev: Option<String> = None;
    for c in round1 {
        let p = render(&body(c)).await;
        if let Some(prev) = &prev {
            assert!(p.starts_with(prev.as_str()), "call {}: history changed between turns", c.call);
        }
        prev = Some(p);
    }
}

/// Plays one game the way the frontend does: create, open the stream, start
/// (`start-step` when `cell`).
async fn play_one(srv: &common::TestServer, cell: bool) -> (String, Vec<common::SseEvent>) {
    let session = Uuid::new_v4();
    let snap = srv.create(session).await;
    let id = snap["game_id"].as_str().unwrap().to_string();
    let mut stream = srv.stream(&id, None).await;
    let first = stream.next().await.unwrap();
    assert_eq!(first.event, "snapshot");
    if cell {
        srv.start_game_step(session, &id).await;
    } else {
        srv.start_game(session, &id).await;
    }
    let mut events = vec![first];
    events.extend(stream.collect().await);
    assert_eq!(events.last().unwrap().event, "end", "stream closed before end");
    let ids: Vec<u64> = events.iter().filter_map(|e| e.id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "event ids not increasing");
    (id, events)
}
