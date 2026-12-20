//! Every string the spam model sees, byte-identical to `spam_data.py`
//! (checked by `tests/golden_post.rs`).

use std::path::Path;

use serde_json::{Map, Value, json};

use super::parse::CATEGORIES;
use super::text::{MODEL_MAX_CHARS, clean_text};
use crate::llm::types::{ChatMessage, LabelRequest};

const USER_PREFIX: &str = "Message:\n";
/// `spam | phishing` is five tokens.
const MAX_TOKENS: u32 = 8;
const TOP_LOGPROBS: u32 = 10;

/// `spam_spec.json` from the model repository, used as is.
#[derive(Clone)]
pub struct PostSpec {
    pub system_prompt: String,
    /// P(spam) from here on is spam.
    pub threshold: f64,
    /// Category -> its Indonesian name.
    pub category_id: Map<String, Value>,
}

impl PostSpec {
    pub fn load(path: &Path) -> Result<PostSpec, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        PostSpec::parse(&raw).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Also refuses a spec this code was not written for, for example after the
    /// model was trained again with another format.
    fn parse(raw: &str) -> Result<PostSpec, String> {
        let mut spec: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        let expected = [
            ("user_prefix", json!(USER_PREFIX)),
            ("max_chars", json!(MODEL_MAX_CHARS)),
            ("categories", json!(CATEGORIES)),
        ];
        for (key, want) in expected {
            if spec[key] != want {
                return Err(format!("{key} is {}, but this backend was built for {want}", spec[key]));
            }
        }
        let system_prompt = spec["system_prompt"].as_str().ok_or("no system_prompt")?.to_string();
        let threshold = spec["threshold"].as_f64().filter(|t| (0.0..=1.0).contains(t));
        let threshold = threshold.ok_or("threshold must be a number between 0 and 1")?;
        let Value::Object(category_id) = spec["category_id"].take() else { return Err("no category_id".into()) };
        if let Some(missing) = CATEGORIES.iter().find(|c| !category_id.get(**c).is_some_and(Value::is_string)) {
            return Err(format!("category_id has no name for {missing}"));
        }
        Ok(PostSpec { system_prompt, threshold, category_id })
    }

    /// One message, no history.
    pub fn request(&self, model: &str, temperature: f64, text: &str) -> LabelRequest {
        LabelRequest {
            model: model.to_string(),
            messages: vec![ChatMessage::system(&self.system_prompt), ChatMessage::user(user_prompt(text))],
            temperature,
            max_tokens: MAX_TOKENS,
            logprobs: true,
            top_logprobs: TOP_LOGPROBS,
            stream: false,
        }
    }
}

/// `user_prompt()` of `spam_data.py`.
pub fn user_prompt(text: &str) -> String {
    format!("{USER_PREFIX}{}", clean_text(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_for_other_code_is_refused() {
        let raw = include_str!("../../prompts/post/spec.json");
        assert!(PostSpec::parse(raw).is_ok());
        let with = |key: &str, value: Value| {
            let mut spec: Value = serde_json::from_str(raw).unwrap();
            spec[key] = value;
            PostSpec::parse(&spec.to_string()).err().unwrap_or_default()
        };
        assert!(with("max_chars", json!(500)).contains("built for 600"));
        assert!(with("user_prefix", json!("Text: ")).contains("user_prefix"));
        assert!(with("categories", json!(["scam", "none"])).contains("categories"));
        assert!(with("threshold", json!(1.5)).contains("between 0 and 1"));
        assert!(with("category_id", json!({ "scam": "penipuan" })).contains("phishing"));
        assert!(with("system_prompt", json!(null)).contains("system_prompt"));
    }
}
