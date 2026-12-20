//! Golden test of the post (blocks release): the Rust port must agree with
//! `spam_data.py`, recorded by `export_golden_spam.py` into
//! `fixtures/golden_post/golden_spam.json`.

use std::path::{Path, PathBuf};

use pixel_maze_backend::post::mock::{CATEGORY_RULES, DOMAIN_REGEX, SPAM_WORDS, mock_classify};
use pixel_maze_backend::post::parse::{CATEGORIES, parse_answer, read_response};
use pixel_maze_backend::post::prompt::{PostSpec, user_prompt};
use pixel_maze_backend::post::text::{MODEL_MAX_CHARS, clean_text};
use serde_json::{Value, json};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn golden() -> Value {
    let path = root().join("fixtures/golden_post/golden_spam.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// The cases of one section, with the number the requirement promises.
fn cases(golden: &Value, name: &str, count: usize) -> Vec<Value> {
    let cases = golden[name].as_array().unwrap().clone();
    assert_eq!(cases.len(), count, "{name}");
    cases
}

fn same_p(got: Option<f64>, want: &Value, at: &Value) {
    match (got, want.as_f64()) {
        (Some(got), Some(want)) => assert!((got - want).abs() < 1e-6, "{at}: p_spam {got}, not {want}"),
        (got, want) => assert_eq!(got, want, "{at}"),
    }
}

#[test]
fn spec_matches_training() {
    let golden = golden();
    let spec = PostSpec::load(&root().join("prompts/post/spec.json")).unwrap();
    assert_eq!(golden["system_prompt"], spec.system_prompt.as_str());
    assert_eq!(golden["category_id"].to_string(), Value::Object(spec.category_id.clone()).to_string());
    assert_eq!(golden["categories"], json!(CATEGORIES));
    assert_eq!(golden["max_chars_model"], MODEL_MAX_CHARS);

    let req = json!(spec.request("spam-gemma3-270m", 0.0, "  hi\tthere "));
    assert_eq!(req["messages"][0], json!({ "role": "system", "content": golden["system_prompt"] }));
    assert_eq!(req["messages"][1], json!({ "role": "user", "content": "Message:\nhi there" }));
    let keys: Vec<&String> = req.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["model", "messages", "temperature", "max_tokens", "logprobs", "top_logprobs", "stream"]);
    assert_eq!(json!([req["max_tokens"], req["logprobs"], req["top_logprobs"]]), json!([8, true, 10]));
}

#[test]
fn clean_text_matches_python() {
    for case in cases(&golden(), "clean_cases", 42) {
        let input = case["input"].as_str().unwrap();
        assert_eq!(user_prompt(input), case["user_content"].as_str().unwrap(), "{input:?}");
        assert_eq!(clean_text(input).chars().count(), case["chars"], "{input:?}");
    }
}

#[test]
fn parse_answer_matches_python() {
    for case in cases(&golden(), "parse_cases", 18) {
        let (label, category) = parse_answer(case["raw"].as_str().unwrap()).unzip();
        assert_eq!(json!([label, category]), json!([case["label"], case["category"]]), "{case}");
    }
}

#[test]
fn p_spam_matches_python() {
    for case in cases(&golden(), "logprob_cases", 7) {
        let answer = read_response(&case["response"]);
        same_p(answer.p_spam, &case["p_spam"], &case);
        let (label, category) = answer.text.unzip();
        assert_eq!(json!([label, category]), json!([case["text_label"], case["text_category"]]), "{case}");
    }
}

#[test]
fn word_rules_match_python() {
    let golden = golden();
    let rule =
        json!({ "spam_words": SPAM_WORDS.as_slice(), "category_rules": CATEGORY_RULES, "domain_regex": DOMAIN_REGEX });
    assert_eq!(golden["mock_rule"], rule);
    for case in cases(&golden, "mock_cases", 41) {
        let v = mock_classify(case["input"].as_str().unwrap());
        assert_eq!(json!([v.label, v.category]), json!([case["label"], case["category"]]), "{case}");
        same_p(v.p_spam, &case["p_spam"], &case);
    }
}
