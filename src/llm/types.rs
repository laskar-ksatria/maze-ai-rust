//! OpenAI-compatible request/response structs for llama-server
//! (`POST /v1/chat/completions`). Hand-written so the format stays exact.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::maze::Dir;

#[derive(Clone, Debug, Serialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Value,
    pub tool_choice: &'static str,
    pub temperature: u8,
    pub max_tokens: u32,
    pub stream: bool,
}

/// Asks for one short line and the odds of its first token (the post).
/// `Debug` is left out: the messages of visitors must not reach the log.
#[derive(Clone, Serialize)]
pub struct LabelRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub temperature: f64,
    pub max_tokens: u32,
    pub logprobs: bool,
    pub top_logprobs: u32,
    pub stream: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

impl ChatMessage {
    pub fn system(content: &str) -> Self {
        ChatMessage {
            role: "system".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn user(content: String) -> Self {
        ChatMessage { role: "user".into(), content: Some(content), tool_calls: None, tool_call_id: None, name: None }
    }

    /// `{content, tool_calls: [{"id": "call_{n}", "type": "function", "function": {"name": "move_x", "arguments": "{}"}}]}`
    pub fn assistant(content: String, call: u32, dir: Dir) -> Self {
        ChatMessage {
            role: "assistant".into(),
            content: Some(content),
            tool_calls: Some(vec![ToolCall {
                id: format!("call_{call}"),
                kind: "function".into(),
                function: FunctionCall { name: dir.tool_name().into(), arguments: "{}".into() },
            }]),
            tool_call_id: None,
            name: None,
        }
    }

    /// `{"role": "tool", "tool_call_id": "call_{n}", "name": "move_x", "content": "..."}`
    pub fn tool(call: u32, dir: Dir, content: String) -> Self {
        ChatMessage {
            role: "tool".into(),
            content: Some(content),
            tool_calls: None,
            tool_call_id: Some(format!("call_{call}")),
            name: Some(dir.tool_name().into()),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ChatResponse {
    #[serde(default)]
    pub choices: Vec<Choice>,
}

#[derive(Debug, Deserialize)]
pub struct Choice {
    pub message: ResponseMessage,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct ResponseMessage {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub tool_calls: Option<Vec<ResponseToolCall>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ResponseToolCall {
    pub function: ResponseFunction,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ResponseFunction {
    #[serde(default)]
    pub name: String,
    /// JSON text (the OpenAI format) or an object. The maze moves have none.
    #[serde(default)]
    pub arguments: Value,
}
