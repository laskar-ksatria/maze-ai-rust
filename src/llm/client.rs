//! `LlmClient`: one decision per call. `HttpLlm` asks llama-server.

use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use thiserror::Error;

use super::types::{ChatRequest, ChatResponse, LabelRequest, ResponseMessage};
use crate::maze::{Dir, MazeGame};

/// What the model decided in one call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// The plan sentence, `<think>` blocks removed and trimmed. May be empty.
    pub content: String,
    /// `None` = no move at all: the round ends.
    pub direction: Option<Dir>,
    /// The move was found in the text, not in a real tool call.
    pub format_fallback: bool,
}

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("model call timed out")]
    Timeout,
    #[error("model server answered HTTP {0}")]
    Status(u16),
    #[error("model server unreachable: {0}")]
    Unreachable(String),
    #[error("model answer could not be read: {0}")]
    BadResponse(String),
}

impl LlmError {
    pub fn code(&self) -> &'static str {
        match self {
            LlmError::Timeout => "llm_timeout",
            LlmError::Status(_) => "llm_http_error",
            LlmError::Unreachable(_) => "llm_unreachable",
            LlmError::BadResponse(_) => "llm_bad_response",
        }
    }
}

/// The maze player: one direction per call.
#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn decide(&self, req: &ChatRequest, game: &MazeGame) -> Result<Decision, LlmError>;
}

/// A chat model behind an OpenAI-compatible API. The raw answer, for callers
/// that read it themselves (the farm).
#[async_trait]
pub trait ChatModel: Send + Sync {
    async fn chat(&self, req: &ChatRequest) -> Result<ResponseMessage, LlmError>;

    async fn healthy(&self) -> bool {
        true
    }
}

/// A model that labels one text. The whole response body, because the caller
/// also needs the token odds in it.
#[async_trait]
pub trait LabelModel: Send + Sync {
    async fn label(&self, req: &LabelRequest) -> Result<Value, LlmError>;

    async fn healthy(&self) -> bool {
        true
    }
}

pub struct HttpLlm {
    client: reqwest::Client,
    url: String,
    health_url: String,
}

impl HttpLlm {
    /// `api_key`: llama-server's `--api-key` (`LLAMA_API_KEY`), sent as
    /// `Authorization: Bearer`. `None` when the server runs without one.
    pub fn new(base_url: &str, timeout: Duration, api_key: Option<&str>) -> Result<Self, String> {
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(key) = api_key {
            let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|_| "the model API key contains characters not allowed in a header".to_string())?;
            value.set_sensitive(true);
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        let client =
            reqwest::Client::builder().timeout(timeout).default_headers(headers).build().map_err(|e| e.to_string())?;
        Ok(HttpLlm {
            client,
            url: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            health_url: llm_health_url(base_url),
        })
    }

    async fn complete<R: DeserializeOwned>(&self, req: &(impl Serialize + Sync)) -> Result<R, LlmError> {
        let res = self.client.post(&self.url).json(req).send().await.map_err(map_reqwest)?;
        let status = res.status();
        if !status.is_success() {
            return Err(LlmError::Status(status.as_u16()));
        }
        res.json()
            .await
            .map_err(|e| if e.is_timeout() { LlmError::Timeout } else { LlmError::BadResponse(e.to_string()) })
    }

    async fn is_up(&self) -> bool {
        let req = self.client.get(&self.health_url).timeout(Duration::from_secs(3));
        matches!(req.send().await, Ok(r) if r.status().is_success())
    }
}

/// llama-server's `/health`, derived from the base URL (`…/v1` -> `…/health`).
pub fn llm_health_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    format!("{base}/health")
}

#[async_trait]
impl LlmClient for HttpLlm {
    async fn decide(&self, req: &ChatRequest, _game: &MazeGame) -> Result<Decision, LlmError> {
        Ok(parse_decision(self.chat(req).await?))
    }
}

#[async_trait]
impl ChatModel for HttpLlm {
    async fn chat(&self, req: &ChatRequest) -> Result<ResponseMessage, LlmError> {
        let body: ChatResponse = self.complete(req).await?;
        let choice = body.choices.into_iter().next().ok_or_else(|| LlmError::BadResponse("no choices".into()))?;
        Ok(choice.message)
    }

    async fn healthy(&self) -> bool {
        self.is_up().await
    }
}

#[async_trait]
impl LabelModel for HttpLlm {
    async fn label(&self, req: &LabelRequest) -> Result<Value, LlmError> {
        self.complete(req).await
    }

    async fn healthy(&self) -> bool {
        self.is_up().await
    }
}

fn map_reqwest(e: reqwest::Error) -> LlmError {
    if e.is_timeout() { LlmError::Timeout } else { LlmError::Unreachable(e.without_url().to_string()) }
}

/// Reads one answer: the first real tool call wins (only one runs per turn);
/// otherwise a `move_x` written as text is accepted and flagged.
pub fn parse_decision(message: ResponseMessage) -> Decision {
    let raw = message.content.unwrap_or_default();
    let content = strip_think(&raw).trim().to_string();

    let first_call = message.tool_calls.unwrap_or_default().into_iter().next();
    if let Some(dir) = first_call.and_then(|c| Dir::from_tool_name(c.function.name.trim())) {
        return Decision { content, direction: Some(dir), format_fallback: false };
    }
    match find_move_in_text(&content) {
        Some(dir) => Decision { content: strip_tool_call_text(&content), direction: Some(dir), format_fallback: true },
        None => Decision { content, direction: None, format_fallback: false },
    }
}

/// Removes `<think>…</think>` blocks (an unclosed one runs to the end; a lone
/// `</think>` drops everything before it).
pub fn strip_think(text: &str) -> String {
    let mut s = text.to_string();
    if let Some(end) = s.find("</think>")
        && !s[..end].contains("<think>")
    {
        s = s[end + "</think>".len()..].to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        match rest[start..].find("</think>") {
            Some(end) => rest = &rest[start + end + "</think>".len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// First `move_(up|down|left|right)` in the text.
pub fn find_move_in_text(text: &str) -> Option<Dir> {
    let mut best: Option<(usize, Dir)> = None;
    for dir in Dir::ALL {
        if let Some(i) = text.find(dir.tool_name())
            && best.is_none_or(|(j, _)| i < j)
        {
            best = Some((i, dir));
        }
    }
    best.map(|(_, d)| d)
}

/// The plan sentence without a tool call the model wrote as text.
fn strip_tool_call_text(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<tool_call>") {
        out.push_str(&rest[..start]);
        match rest[start..].find("</tool_call>") {
            Some(end) => rest = &rest[start + end + "</tool_call>".len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::types::{ResponseFunction, ResponseToolCall};

    fn msg(content: Option<&str>, tools: &[&str]) -> ResponseMessage {
        ResponseMessage {
            content: content.map(str::to_string),
            tool_calls: Some(
                tools
                    .iter()
                    .map(|n| ResponseToolCall {
                        function: ResponseFunction { name: n.to_string(), ..Default::default() },
                    })
                    .collect(),
            ),
        }
    }

    #[test]
    fn first_tool_call_wins() {
        let d = parse_decision(msg(Some("<think>hmm</think>\nTrying the new path down.  "), &["move_down", "move_up"]));
        assert_eq!(
            d,
            Decision {
                content: "Trying the new path down.".into(),
                direction: Some(Dir::Down),
                format_fallback: false
            }
        );
    }

    #[test]
    fn move_written_as_text_is_a_fallback() {
        let d = parse_decision(msg(Some("Going left. <tool_call>{\"name\": \"move_left\"}</tool_call>"), &[]));
        assert_eq!(d, Decision { content: "Going left.".into(), direction: Some(Dir::Left), format_fallback: true });
    }

    #[test]
    fn no_move_at_all() {
        let d = parse_decision(msg(Some("I give up."), &["jump"]));
        assert_eq!(d.direction, None);
        assert!(!d.format_fallback);
    }

    #[test]
    fn health_url() {
        assert_eq!(llm_health_url("http://127.0.0.1:4010/v1"), "http://127.0.0.1:4010/health");
        assert_eq!(llm_health_url("http://127.0.0.1:4010/v1/"), "http://127.0.0.1:4010/health");
        assert_eq!(llm_health_url("http://host:4010"), "http://host:4010/health");
    }

    #[test]
    fn think_variants() {
        assert_eq!(strip_think("a<think>x</think>b<think>y"), "ab");
        assert_eq!(strip_think("reasoning</think>Plan."), "Plan.");
    }
}
