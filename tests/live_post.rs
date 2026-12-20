//! Tukang Pos with its real model. Ignored by default because it needs
//! llama-server (`spam-gemma3-270m/scripts/start.sh`):
//!
//! ```sh
//! cargo test --test live_post -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `POST_LLM_BASE_URL` (default `http://127.0.0.1:4012/v1`), `POST_LLM_MODEL`,
//! `POST_LLM_API_KEY`, and `POST_THRESHOLD` to try another threshold.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{random_messages, start_post};
use pixel_maze_backend::config::Config;
use pixel_maze_backend::llm::client::llm_health_url;
use pixel_maze_backend::llm::{HttpLlm, LabelModel};
use pixel_maze_backend::post::parse::{Label, decide, read_response};
use pixel_maze_backend::post::prompt::PostSpec;
use pixel_maze_backend::post::text::Blocklist;
use serde_json::{Value, json};
use uuid::Uuid;

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn base_url() -> String {
    env("POST_LLM_BASE_URL").unwrap_or_else(|| "http://127.0.0.1:4012/v1".into())
}

fn model() -> String {
    env("POST_LLM_MODEL").unwrap_or_else(|| "spam-gemma3-270m".into())
}

fn llm() -> Arc<HttpLlm> {
    Arc::new(HttpLlm::new(&base_url(), Duration::from_secs(6), env("POST_LLM_API_KEY").as_deref()).unwrap())
}

fn threshold() -> Option<f64> {
    env("POST_THRESHOLD").map(|t| t.parse().expect("POST_THRESHOLD is a number"))
}

#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_post -- --ignored --nocapture --test-threads=1"]
async fn server_is_set_up_like_training() {
    let root = llm_health_url(&base_url()).trim_end_matches("/health").to_string();
    assert!(llm().healthy().await, "{root} does not answer");
    let spec_path = Config::for_tests().post.spec_path;
    let spec = PostSpec::load(&spec_path).unwrap();
    let sample: Value = serde_json::from_slice(&std::fs::read(spec_path).unwrap()).unwrap();
    let sample = sample["sample_prompt"].as_str().unwrap();

    let post = async |path: &str, body: Value| -> Value {
        let mut ask = reqwest::Client::new().post(format!("{root}{path}")).json(&body);
        if let Some(key) = env("POST_LLM_API_KEY") {
            ask = ask.bearer_auth(key);
        }
        ask.send().await.unwrap().json().await.unwrap()
    };
    // The prompt the server builds from our request, against the one in training.
    let req = spec.request(&model(), 0.0, "Paket Anda tertahan, bayar ongkir di bit.ly/xx");
    let got = post("/apply-template", json!(req)).await;
    let turn = "<start_of_turn>model\n";
    let want = &sample[..sample.rfind(turn).unwrap() + turn.len()];
    let no_bos = |s: &str| s.strip_prefix("<bos>").unwrap_or(s).to_string();
    assert_eq!(no_bos(got["prompt"].as_str().unwrap()), no_bos(want));
    // The same text can still be other tokens, when the GGUF lost its list of
    // special ones.
    for (text, token) in [("<start_of_turn>", 105), ("<end_of_turn>", 106)] {
        let body = json!({ "content": text, "add_special": false, "parse_special": true });
        assert_eq!(post("/tokenize", body).await["tokens"], json!([token]), "{text}");
    }

    let answer = read_response(&llm().label(&req).await.unwrap());
    assert!(answer.p_spam.is_some_and(|p| p > 0.0 && p < 1.0), "no usable odds: {answer:?}");
}

/// The limits of the requirement (13.3): 90% right, p95 under 1.5 s.
#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_post -- --ignored --nocapture --test-threads=1"]
async fn model_knows_the_random_messages() {
    let spec = PostSpec::load(&Config::for_tests().post.spec_path).unwrap();
    let threshold = threshold().unwrap_or(spec.threshold);
    let llm = llm();
    let messages = random_messages();
    let (mut missed, mut false_alarms, mut same_category, mut latency) = (0, 0, 0, Vec::new());
    for m in &messages {
        let asked = Instant::now();
        let answer = read_response(&llm.label(&spec.request(&model(), 0.0, &m.text)).await.unwrap());
        latency.push(asked.elapsed().as_millis());
        let verdict = decide(answer, threshold).expect("a readable answer");
        assert!(!verdict.p_missing, "{}: no odds", m.id);
        same_category += usize::from(verdict.category == Some(m.category.as_str()));
        if verdict.label != m.truth {
            *(if m.truth == Label::Spam { &mut missed } else { &mut false_alarms }) += 1;
            println!("{} is {}: p_spam {:.3}, {}", m.id, m.truth.as_str(), answer.p_spam.unwrap(), m.text);
        }
    }
    latency.sort_unstable();
    let n = messages.len();
    let right = n - missed - false_alarms;
    let percent = right as f64 * 100.0 / n as f64;
    println!(
        "threshold {threshold}: {right} of {n} right ({percent:.1}%), {missed} spam missed, {false_alarms} false alarms, \
         category right {same_category}, latency p50 {} ms, p95 {} ms",
        latency[n / 2],
        latency[n * 95 / 100]
    );
    assert!(latency[n * 95 / 100] < 1_500, "too slow");
    assert!(percent >= 90.0, "only {percent:.1}% right, the requirement asks for 90%");
}

/// The belt with short displays: every message decided by the model, without
/// gaps between them.
#[tokio::test]
#[ignore = "needs llama-server: cargo test --test live_post -- --ignored --nocapture --test-threads=1"]
async fn the_belt_runs_on_the_model() {
    let mut cfg = Config::for_tests();
    cfg.post.enabled = true;
    cfg.post.llm_model = model();
    cfg.post.threshold = threshold();
    (cfg.post.item_min, cfg.post.item_max) = (Duration::from_millis(800), Duration::from_millis(800));
    cfg.post.prefetch = Duration::from_millis(700);
    let srv = start_post(cfg, random_messages(), Blocklist::default(), Some(llm())).await;
    let mut sse = srv.post_stream(None).await;
    let body = json!({ "text": "Akun bank Anda diblokir. Kirim kode OTP segera agar aktif kembali.", "name": "Dina" });
    let sent = srv.post("/api/post/messages", Uuid::new_v4()).json(&body).send().await.unwrap();
    assert_eq!(sent.status(), 202);

    let mut own = None;
    let stats = loop {
        let e = sse.next().await.unwrap();
        match e.event.as_str() {
            "item" if e.data["origin"] == "user" => own = Some(e.data),
            "stats" if e.data["items"].as_u64() >= Some(20) => break e.data,
            _ => {}
        }
    };
    println!("{stats:#}");
    let own = own.expect("the message had its turn");
    assert_eq!(json!([own["result"]["verdict"], own["result"]["category"]]), json!(["spam", "phishing"]), "{own:#}");
    assert_eq!(stats["by_source"]["fallback"], 0);
}
