//! Reading the model's answer: `parse_answer` of `spam_data.py`, and P(spam)
//! from the odds of the first token.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    Spam,
    Ham,
}

impl Label {
    pub fn as_str(self) -> &'static str {
        match self {
            Label::Spam => "spam",
            Label::Ham => "ham",
        }
    }
}

/// The category of every ham message.
pub const NONE: &str = "none";
/// The category of spam that names no known one.
pub const SCAM: &str = "scam";
/// All categories, as in `spam_spec.json`. The last one is for ham.
pub const CATEGORIES: [&str; 6] = [SCAM, "phishing", "promo", "gambling", "loan", NONE];

/// `spam | phishing` -> label and category; `None` when it starts with neither
/// label. Like the Python pattern, it does not look at what follows the label:
/// `spamming | promo` is spam without a known category.
pub fn parse_answer(text: &str) -> Option<(Label, &'static str)> {
    let text = text.trim().to_lowercase();
    if text.starts_with("ham") {
        return Some((Label::Ham, NONE));
    }
    let rest = text.strip_prefix("spam")?.trim_start();
    let named = rest.strip_prefix('|').map(str::trim_start).unwrap_or_default();
    let word = &named[..named.find(|c: char| !c.is_ascii_lowercase()).unwrap_or(named.len())];
    Some((Label::Spam, CATEGORIES.into_iter().find(|c| *c == word && *c != NONE).unwrap_or(SCAM)))
}

/// What one response says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Answer {
    pub text: Option<(Label, &'static str)>,
    /// P(spam) against P(ham) as the first token. `None` when the server sent
    /// neither of the two.
    pub p_spam: Option<f64>,
}

/// Reads a `/v1/chat/completions` body. Missing parts are `None`.
pub fn read_response(body: &Value) -> Answer {
    let choice = &body["choices"][0];
    Answer {
        text: choice["message"]["content"].as_str().and_then(parse_answer),
        p_spam: p_spam(&choice["logprobs"]["content"][0]["top_logprobs"]),
    }
}

fn p_spam(top: &Value) -> Option<f64> {
    let logprob = |label: &str| {
        let mut entries = top.as_array()?.iter();
        let entry = entries.find(|e| e["token"].as_str().is_some_and(|t| t.trim().to_lowercase() == label))?;
        entry["logprob"].as_f64()
    };
    match (logprob("spam"), logprob("ham")) {
        (Some(spam), Some(ham)) => Some(1.0 / (1.0 + (ham - spam).exp())),
        (Some(_), None) => Some(1.0),
        (None, Some(_)) => Some(0.0),
        (None, None) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    pub label: Label,
    pub p_spam: Option<f64>,
    /// `None`: spam by its odds, but the text names no category.
    pub category: Option<&'static str>,
    /// The odds were missing, so the text decided.
    pub p_missing: bool,
}

/// P(spam) decides, because the threshold was chosen on it; the text only when
/// there are no odds. `None`: the answer is useless.
pub fn decide(answer: Answer, threshold: f64) -> Option<Verdict> {
    let label = match (answer.p_spam, answer.text) {
        (Some(p), _) if p >= threshold => Label::Spam,
        (Some(_), _) => Label::Ham,
        (None, Some((label, _))) => label,
        (None, None) => return None,
    };
    let category = match (label, answer.text) {
        (Label::Ham, _) => Some(NONE),
        (Label::Spam, Some((Label::Spam, category))) => Some(category),
        (Label::Spam, _) => None,
    };
    Some(Verdict { label, p_spam: answer.p_spam, category, p_missing: answer.p_spam.is_none() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_odds_decide() {
        let spam = Some((Label::Spam, "loan"));
        let ham = Some((Label::Ham, NONE));
        let decide =
            |text, p_spam| decide(Answer { text, p_spam }, 0.78).map(|v| (v.label.as_str(), v.category, v.p_missing));
        assert_eq!(decide(spam, Some(0.78)), Some(("spam", Some("loan"), false)), "the threshold itself is spam");
        assert_eq!(decide(spam, Some(0.77)), Some(("ham", Some("none"), false)));
        assert_eq!(decide(ham, Some(0.9)), Some(("spam", None, false)));
        assert_eq!(decide(None, Some(0.9)), Some(("spam", None, false)));
        assert_eq!(decide(None, Some(0.1)), Some(("ham", Some("none"), false)));
        assert_eq!(decide(spam, None), Some(("spam", Some("loan"), true)));
        assert_eq!(decide(ham, None), Some(("ham", Some("none"), true)));
        assert_eq!(decide(None, None), None);
    }

    #[test]
    fn broken_responses_are_empty_answers() {
        for body in [
            json!(null),
            json!({}),
            json!({ "choices": [] }),
            json!({ "choices": [{ "message": { "content": null }, "logprobs": null }] }),
            json!({ "choices": [{ "message": { "content": "?" }, "logprobs": { "content": [] } }] }),
            json!({ "choices": [{ "logprobs": { "content": [{ "top_logprobs": [{ "token": 1 }, {}] }] } }] }),
        ] {
            assert_eq!(read_response(&body), Answer::default(), "{body}");
        }
    }
}
