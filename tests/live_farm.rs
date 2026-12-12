//! The farm with its real model. Ignored by default because it needs
//! llama-server (`farm-lfm2.5/scripts/start.sh`):
//!
//! ```sh
//! cargo test --test live_farm -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `FARM_LLM_BASE_URL` (default `http://127.0.0.1:4011/v1`), `FARM_LLM_MODEL`,
//! and `FARM_SAMPLE_PROMPT` (the `sample_prompt.txt` of the model repository;
//! without it the template check is skipped).

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::start_farm;
use pixel_maze_backend::config::Config;
use pixel_maze_backend::farm::parse::{Source, judge, read_answer};
use pixel_maze_backend::farm::prompt::{FarmSpec, state_prompt};
use pixel_maze_backend::farm::{FarmState, teacher};
use pixel_maze_backend::llm::client::llm_health_url;
use pixel_maze_backend::llm::{ChatModel, ChatRequest, HttpLlm};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::{Value, json};

fn env(key: &str, default: &str) -> String {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| default.to_string())
}

fn base_url() -> String {
    env("FARM_LLM_BASE_URL", "http://127.0.0.1:4011/v1")
}

fn root_url() -> String {
    llm_health_url(&base_url()).trim_end_matches("/health").to_string()
}

fn request(prompt: String) -> ChatRequest {
    let spec = FarmSpec::load(&Config::for_tests().farm.spec_path).unwrap();
    spec.request(&env("FARM_LLM_MODEL", "farm-lfm2.5-350m"), 96, prompt)
}

fn llm() -> Arc<HttpLlm> {
    Arc::new(HttpLlm::new(&base_url(), Duration::from_secs(8), None).unwrap())
}

async fn post(path: &str, body: &Value) -> Value {
    let url = format!("{}{path}", root_url());
    let res = reqwest::Client::new().post(&url).json(body).send().await;
    let res = res.unwrap_or_else(|e| panic!("POST {url}: {e} (is llama-server running?)"));
    assert!(res.status().is_success(), "POST {url}: HTTP {}", res.status());
    res.json().await.unwrap()
}

fn states() -> Vec<FarmState> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/golden_farm/states.json");
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    cases.into_iter().map(|c| serde_json::from_value(c["state"].clone()).unwrap()).collect()
}

#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_farm -- --ignored --nocapture --test-threads=1"]
async fn server_is_set_up_like_training() {
    assert!(llm().healthy().await, "{} does not answer", llm_health_url(&base_url()));
    let get = async |path: &str| -> Value {
        reqwest::get(format!("{}{path}", root_url())).await.unwrap().json().await.unwrap()
    };
    let models = get("/v1/models").await;
    assert_eq!(models["data"][0]["id"], env("FARM_LLM_MODEL", "farm-lfm2.5-350m"), "FARM_LLM_MODEL = --alias");
    let props = get("/props").await;
    let slot = props["default_generation_settings"]["n_ctx"].as_u64().unwrap();

    let tokens = async |text: &str, special: bool| {
        let body = json!({ "content": text, "add_special": special, "parse_special": true });
        post("/tokenize", &body).await["tokens"].as_array().unwrap().clone()
    };
    let mut longest = 0;
    for s in states().iter().step_by(25) {
        let prompt = post("/apply-template", &json!(request(state_prompt(s)))).await;
        longest = longest.max(tokens(prompt["prompt"].as_str().unwrap(), true).await.len());
    }
    println!("longest prompt: {longest} tokens, slot: {slot}");
    assert!(longest as u64 + 96 <= slot, "a prompt of {longest} tokens does not fit a slot of {slot}");

    let Ok(path) = std::env::var("FARM_SAMPLE_PROMPT") else {
        return println!("FARM_SAMPLE_PROMPT is not set: template check skipped");
    };
    let sample = std::fs::read_to_string(path).unwrap();
    let user = sample.split_once("<|im_start|>user\n").unwrap().1.split_once("<|im_end|>").unwrap().0;
    let turn = "<|im_start|>assistant\n";
    let want = &sample[..sample.find(turn).unwrap() + turn.len()];
    let got = post("/apply-template", &json!(request(user.into()))).await;
    // The template leaves the first token to the tokenizer, so compare tokens.
    let got = tokens(got["prompt"].as_str().unwrap(), true).await;
    assert_eq!(got, tokens(want, false).await, "the server builds another prompt than training");
}

#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_farm -- --ignored --nocapture --test-threads=1"]
async fn model_agrees_with_the_teacher() {
    let llm = llm();
    let mut rng = StdRng::seed_from_u64(0);
    let states = states();
    let (mut by_model, mut corrected, mut fallback, mut same) = (0, 0, 0, 0);
    let mut latency = Vec::new();
    for s in &states {
        let asked = Instant::now();
        let message = llm.chat(&request(state_prompt(s))).await.unwrap();
        latency.push(asked.elapsed().as_millis());
        let answer = read_answer(&message);
        let v = judge(s, &answer, &mut rng);
        let t = teacher::decide(s);
        by_model += usize::from(v.source == Source::Model);
        corrected += usize::from(v.route_corrected);
        fallback += usize::from(answer.format_fallback);
        same += usize::from(v.task == t.task);
        if v.source != Source::Model || v.route_corrected || v.task != t.task {
            println!("({},{}) {}: {:?} {:?}", s.robot.x, s.robot.y, v.reason, answer.tool, answer.args);
        }
    }
    latency.sort_unstable();
    let n = states.len();
    println!(
        "{n} states: model {by_model}, same task {same}, route corrected {corrected}, format fallback {fallback}, latency p50 {} ms, p95 {} ms",
        latency[n / 2],
        latency[n * 95 / 100]
    );
    assert!(by_model * 100 >= n * 98, "only {by_model} of {n} answers could be used");
    assert!(same * 100 >= n * 98, "only {same} of {n} like the teacher");
    assert!(corrected * 100 <= n * 8, "{corrected} of {n} routes corrected");
    assert_eq!(fallback, 0, "llama-server should return real tool calls");
}

/// One farm day at four times the speed, with the limits of the requirement (11.3).
#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_farm -- --ignored --nocapture --test-threads=1"]
async fn one_day_on_the_farm() {
    let mut cfg = Config::for_tests();
    cfg.farm.enabled = true;
    cfg.farm.tick_every /= 4;
    let srv = start_farm(cfg, Some(llm())).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut sse = srv.farm_stream("main", None).await;
    let day = loop {
        let e = sse.next().await.unwrap();
        if e.event == "day_end" {
            break e.data;
        }
    };
    println!("{day:#}");
    let model = day["by_source"]["model"].as_f64().unwrap() / day["decisions"].as_f64().unwrap();
    assert!(model >= 0.95, "model decided only {:.0}%", model * 100.0);
    assert!(day["route_corrected"].as_i64().unwrap() <= 2);
    assert_eq!(day["tasks"]["sleep"], 1);
}
