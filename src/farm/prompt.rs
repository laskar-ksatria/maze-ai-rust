//! Every string the farm model sees, byte-identical to `farm_data.py`
//! (checked by `tests/golden_farm.rs`), plus the system prompt and tools.

use std::path::Path;

use serde_json::Value;

use super::world::{BAG, FEED, FarmState, NeedKind, TANK, Tool};
use crate::llm::{ChatMessage, ChatRequest};

/// Needs listed in the prompt and on the frontend.
pub const TOP_NEEDS: usize = 5;

/// `farm_spec.json` from the model repository, used as is.
#[derive(Clone)]
pub struct FarmSpec {
    pub system_prompt: String,
    pub tools: Value,
}

impl FarmSpec {
    pub fn load(path: &Path) -> Result<FarmSpec, String> {
        let at = path.display();
        let raw = std::fs::read_to_string(path).map_err(|e| format!("{at}: {e}"))?;
        let mut spec: Value = serde_json::from_str(&raw).map_err(|e| format!("{at}: {e}"))?;
        let system_prompt =
            spec["system_prompt"].as_str().ok_or_else(|| format!("{at}: no system_prompt"))?.to_string();
        let tools = spec["tools"].take();
        let names: Vec<&str> =
            tools.as_array().into_iter().flatten().filter_map(|t| t["function"]["name"].as_str()).collect();
        let expected = Tool::ALL.map(Tool::as_str);
        if names != expected {
            return Err(format!("{at}: expected the tools {expected:?}, found {names:?}"));
        }
        Ok(FarmSpec { system_prompt, tools })
    }

    /// One decision: no history, only the system prompt and the farm now.
    pub fn request(&self, model: &str, max_tokens: u32, prompt: String) -> ChatRequest {
        ChatRequest {
            model: model.to_string(),
            messages: vec![ChatMessage::system(&self.system_prompt), ChatMessage::user(prompt)],
            tools: self.tools.clone(),
            tool_choice: "auto",
            temperature: 0,
            max_tokens,
            stream: false,
        }
    }
}

/// `water wheat (5,8)`. `name` is the crop, the bed, or the animals.
pub fn need_label(kind: NeedKind, name: &str, x: i32, y: i32) -> String {
    let verb = match kind {
        NeedKind::Water => "water",
        NeedKind::Sow => "sow",
        NeedKind::Harvest => "harvest",
        NeedKind::Feed | NeedKind::Fish => "feed",
    };
    format!("{verb} {name} ({x},{y})")
}

/// `state_prompt()`: the user message.
pub fn state_prompt(farm: &FarmState) -> String {
    let r = &farm.robot;
    let mut lines = vec![format!(
        "Robot at ({},{}). Water {}/{TANK}, feed {}/{FEED}, basket {}/{BAG}. Day {}, {}, {}.",
        r.x,
        r.y,
        r.tank,
        r.feed,
        r.bag,
        farm.day(),
        farm.clock(),
        farm.phase()
    )];
    if farm.bedtime() {
        lines.push("It is getting dark: time to go home.".into());
    }
    let needs = farm.needs();
    if needs.is_empty() {
        lines.push("Needs: none.".into());
    } else {
        lines.push("Needs (score = seconds waiting x weight):".into());
        let top = needs.iter().take(TOP_NEEDS).enumerate();
        lines.extend(top.map(|(i, n)| format!("  {}. {}, score {:.1}", i + 1, n.label, n.score)));
    }
    lines.join("\n")
}
