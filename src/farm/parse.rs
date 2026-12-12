//! Reads the farm model's answer (requirement 6.4) and decides what the robot
//! does with it (7.2).

use rand::Rng;
use serde_json::{Map, Value};

use super::map::Cell;
use super::route::{Leg, RouteCheck, check_route, parse_route, route, route_text};
use super::teacher;
use super::world::{FarmState, Task, Tool};
use crate::llm::client::strip_think;
use crate::llm::types::ResponseMessage;

/// Where the model starts writing a tool call as text.
const CALL_MARKERS: [&str; 3] = ["<|tool_call_start|>", "<tool_call>", "<start_function_call>"];

/// The tool call as the model wrote it, not yet checked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// The plan sentence. May be empty.
    pub thought: String,
    /// Tool name, possibly one that does not exist. `None` = no call at all.
    pub tool: Option<String>,
    pub args: Map<String, Value>,
    /// The call was found in the text, not in a real tool call.
    pub format_fallback: bool,
}

pub fn read_answer(message: &ResponseMessage) -> Answer {
    let text = strip_think(message.content.as_deref().unwrap_or_default());
    if let Some(call) = message.tool_calls.iter().flatten().next() {
        return Answer {
            thought: clean(cut_at_marker(&text)),
            tool: Some(call.function.name.trim().to_string()),
            args: as_object(&call.function.arguments).unwrap_or_default(),
            format_fallback: false,
        };
    }
    match python_call(&text).or_else(|| json_call(&text)) {
        Some((start, tool, args)) => {
            let before = cut_at_marker(&text);
            let thought = if start < before.len() { &before[..start] } else { before };
            Answer { thought: clean(thought), tool: Some(tool.as_str().into()), args, format_fallback: true }
        }
        None => Answer { thought: clean(cut_at_marker(&text)), ..Answer::default() },
    }
}

fn cut_at_marker(text: &str) -> &str {
    let cut = CALL_MARKERS.iter().filter_map(|m| text.find(m)).min().unwrap_or(text.len());
    &text[..cut]
}

/// Without special tokens (`<|...|>`) and the `[` that opens a call list.
fn clean(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<|") {
        let Some(len) = rest[start..].find("|>") else { break };
        out.push_str(&rest[..start]);
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out.trim().trim_matches('[').trim().to_string()
}

/// Arguments come as a JSON string (OpenAI) or as an object.
fn as_object(v: &Value) -> Option<Map<String, Value>> {
    match v {
        Value::Object(m) => Some(m.clone()),
        Value::String(s) => serde_json::from_str(s).ok(),
        _ => None,
    }
}

type FoundCall = (usize, Tool, Map<String, Value>);

/// First `tool(key=value, ...)` in the text, e.g. `water(x=5, route='left 5')`.
fn python_call(text: &str) -> Option<FoundCall> {
    let mut found: Vec<FoundCall> = Vec::new();
    for tool in Tool::ALL {
        for (start, name) in text.match_indices(tool.as_str()) {
            let inside_word = text[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
            let Some(list) = text[start + name.len()..].trim_start().strip_prefix('(') else { continue };
            if !inside_word && let Some(args) = keyword_args(list) {
                found.push((start, tool, args));
            }
        }
    }
    found.into_iter().min_by_key(|(start, ..)| *start)
}

/// `x=5, y="8", route='left 5')` up to the closing parenthesis.
fn keyword_args(text: &str) -> Option<Map<String, Value>> {
    let mut args = Map::new();
    let mut rest = text.trim_start();
    loop {
        if rest.starts_with(')') {
            return Some(args);
        }
        let (key, after) = rest.split_once('=')?;
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let after = after.trim_start();
        let value;
        (value, rest) = match after.chars().next()? {
            quote @ ('\'' | '"') => quoted(&after[1..], quote)?,
            _ => {
                let end = after.find([',', ')'])?;
                let word = after[..end].trim();
                (serde_json::from_str(word).unwrap_or_else(|_| Value::from(word)), &after[end..])
            }
        };
        args.insert(key.to_string(), value);
        rest = rest.trim_start();
        match rest.strip_prefix(',') {
            Some(r) => rest = r.trim_start(),
            None if rest.starts_with(')') => {}
            None => return None,
        }
    }
}

/// A string up to its closing quote, and the text after it.
fn quoted(text: &str, quote: char) -> Option<(Value, &str)> {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => out.push(match chars.next()?.1 {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                other => other,
            }),
            c if c == quote => return Some((Value::from(out), &text[i + c.len_utf8()..])),
            c => out.push(c),
        }
    }
    None
}

/// First `{"name": ..., "arguments": {...}}` in the text.
fn json_call(text: &str) -> Option<FoundCall> {
    text.match_indices('{').find_map(|(start, _)| {
        let obj = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>().next()?.ok()?;
        let tool = Tool::parse(obj["name"].as_str()?)?;
        let args = obj.get("arguments").or_else(|| obj.get("parameters"));
        Some((start, tool, args.and_then(as_object).unwrap_or_default()))
    })
}

/// Who decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Model,
    TeacherTimeout,
    TeacherInvalid,
    /// `FARM_LLM_MODE=mock`: no model was asked.
    Mock,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Model => "model",
            Source::TeacherTimeout => "teacher_timeout",
            Source::TeacherInvalid => "teacher_invalid",
            Source::Mock => "mock",
        }
    }
}

/// What the robot is going to do, after all checks.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub source: Source,
    /// `ok`, or why the model's answer was not used (or its route corrected).
    pub reason: &'static str,
    pub task: Task,
    pub legs: Vec<Leg>,
    pub thought: String,
    pub route_corrected: bool,
}

impl Verdict {
    pub fn route(&self) -> String {
        route_text(&self.legs)
    }
}

/// The teacher decides instead of the model.
pub fn teacher_verdict(farm: &FarmState, source: Source, reason: &'static str, rng: &mut impl Rng) -> Verdict {
    let d = teacher::decide(farm);
    let thought = teacher::thought(farm, &d, rng);
    Verdict { source, reason, task: d.task, legs: d.legs, thought, route_corrected: false }
}

/// Checks an answer against the farm as it is now. A wrong action falls back
/// to the teacher; a wrong route keeps the action and takes the teacher's route.
pub fn judge(farm: &FarmState, answer: &Answer, rng: &mut impl Rng) -> Verdict {
    let (task, text) = match checked_task(farm, answer) {
        Ok(ok) => ok,
        Err(reason) => return teacher_verdict(farm, Source::TeacherInvalid, reason, rng),
    };
    let start = farm.robot.cell();
    let (reason, legs) = match task.target {
        None => ("ok", Vec::new()),
        Some(target) => match check_route(start, target, text).0 {
            RouteCheck::Ok => ("ok", parse_route(text).unwrap_or_default()),
            wrong => {
                let reason = match wrong {
                    RouteCheck::BadFormat => "route_bad_format",
                    RouteCheck::Blocked => "route_blocked",
                    _ => "route_not_adjacent",
                };
                (reason, route(start, target).unwrap_or_default())
            }
        },
    };
    Verdict {
        source: Source::Model,
        reason,
        task,
        legs,
        thought: answer.thought.clone(),
        route_corrected: reason != "ok",
    }
}

/// The task and route text, or the reason they cannot be used.
fn checked_task<'a>(farm: &FarmState, answer: &'a Answer) -> Result<(Task, &'a str), &'static str> {
    let tool = answer.tool.as_deref().and_then(Tool::parse).ok_or("bad_tool")?;
    let target = if tool.needs_xy() {
        let x = answer.args.get("x").and_then(integer).ok_or("bad_target")?;
        let y = answer.args.get("y").and_then(integer).ok_or("bad_target")?;
        Some(Cell::new(x, y))
    } else {
        tool.fixed_target()
    };
    let text = match (target, answer.args.get("route")) {
        (None, _) => "",
        (Some(_), Some(Value::String(s))) => s,
        _ => return Err("bad_target"),
    };
    let task = Task { tool, target };
    farm.action_ok(task)?;
    Ok((task, text))
}

/// `5`, `5.0` and `"5"` are all five.
fn integer(v: &Value) -> Option<i32> {
    let n = match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    i32::try_from(n).ok()
}

#[cfg(test)]
mod tests {
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use serde_json::json;

    use super::*;
    use crate::farm::world::{CropKind, DAY_MS, Farm};

    fn structured(content: &str, name: &str, arguments: Value) -> ResponseMessage {
        serde_json::from_value(json!({
            "content": content,
            "tool_calls": [{ "type": "function", "id": "x", "function": { "name": name, "arguments": arguments } }],
        }))
        .unwrap()
    }

    fn text(content: &str) -> ResponseMessage {
        ResponseMessage { content: Some(content.into()), tool_calls: None }
    }

    fn water_args() -> Map<String, Value> {
        json!({ "x": 5, "y": 8, "route": "left 5, up 3, right 4" }).as_object().unwrap().clone()
    }

    #[test]
    fn structured_call() {
        let args = "{\"x\": 5, \"y\": 8, \"route\": \"left 5, up 3, right 4\"}";
        // A sentence that looks like a call must not be cut.
        let a = read_answer(&structured("Off to water (5,8).<|im_end|>", "water", args.into()));
        let want = Answer {
            thought: "Off to water (5,8).".into(),
            tool: Some("water".into()),
            args: water_args(),
            format_fallback: false,
        };
        assert_eq!(a, want);
        assert_eq!(read_answer(&structured("", "water", Value::Object(water_args()))).args, water_args());
        assert_eq!(read_answer(&structured("", "water", "{broken".into())).args, Map::new());
    }

    #[test]
    fn python_call_in_the_text() {
        for content in [
            "Watering.<|tool_call_start|>[water(x=5, y=8, route='left 5, up 3, right 4')]<|tool_call_end|>",
            "Watering. [water(x=5, y=8, route=\"left 5, up 3, right 4\")]",
            "Watering.\nwater( x = 5 ,y=8,route='left 5, up 3, right 4' )",
        ] {
            let a = read_answer(&text(content));
            assert_eq!((a.tool.as_deref(), &a.args), (Some("water"), &water_args()), "{content}");
            assert_eq!((a.thought.as_str(), a.format_fallback), ("Watering.", true), "{content}");
        }
        let a = read_answer(&text("refill_water(route='it\\'s (here), ok')"));
        assert_eq!((a.tool.as_deref(), &a.args["route"]), (Some("refill_water"), &json!("it's (here), ok")));
        // The sentence mentions a place; the call comes later.
        let a = read_answer(&text("Off to water (5,8). [feed(x=\"14\", y='5', route='')]"));
        assert_eq!((a.tool.as_deref(), a.thought.as_str()), (Some("feed"), "Off to water (5,8)."));
        assert_eq!(read_answer(&text("wait()")).tool.as_deref(), Some("wait"));
    }

    #[test]
    fn json_call_in_the_text() {
        let a = read_answer(&text(
            "Going.<tool_call>{\"name\": \"water\", \"arguments\": {\"x\": 5, \"y\": 8, \"route\": \"left 5, up 3, right 4\"}}</tool_call>",
        ));
        assert_eq!((a.tool.as_deref(), &a.args), (Some("water"), &water_args()));
        assert_eq!((a.thought.as_str(), a.format_fallback), ("Going.", true));
    }

    #[test]
    fn no_call() {
        for content in ["", "I will water the corn.", "water(5, 8)", "jump(x=1)", "water(x=5", "<think>wait()</think>"]
        {
            let a = read_answer(&text(content));
            assert_eq!((a.tool, a.format_fallback), (None, false), "{content}");
        }
        assert_eq!(read_answer(&ResponseMessage::default()), Answer::default());
    }

    /// Daytime, robot at (3,4), dry corn at (3,5), ripe wheat at (4,8),
    /// empty bed at (2,5), everything else busy.
    fn farm() -> FarmState {
        let mut s = Farm::new(StdRng::seed_from_u64(1)).state;
        s.t = DAY_MS;
        for c in &mut s.crops {
            (c.kind, c.stage, c.wet) = (Some(c.bed), 1, true);
            match (c.x, c.y) {
                (3, 5) => c.wet = false,
                (4, 8) => (c.stage, c.wet) = (3, false),
                (2, 5) => (c.kind, c.stage, c.wet) = (None, 0, false),
                _ => {}
            }
        }
        s.feeders.iter_mut().for_each(|f| f.full = f.name != "fish");
        s
    }

    fn judged(farm: &FarmState, tool: &str, args: Value) -> Verdict {
        judge(farm, &read_answer(&structured("Plan.", tool, args)), &mut StdRng::seed_from_u64(0))
    }

    #[test]
    fn every_row_of_the_validation_table() {
        let s = farm();
        let ok = judged(&s, "water", json!({ "x": "3", "y": 5, "route": "" }));
        assert_eq!((ok.source, ok.reason, ok.route_corrected), (Source::Model, "ok", false));
        assert_eq!((ok.thought.as_str(), ok.route().as_str()), ("Plan.", ""));

        let empty = |f: &dyn Fn(&mut FarmState)| {
            let mut s = farm();
            f(&mut s);
            s
        };
        let dry_tank = empty(&|s| s.robot.tank = 0);
        let full_bag = empty(&|s| s.robot.bag = 6);
        let no_feed = empty(&|s| s.robot.feed = 0);
        for (state, tool, args, reason) in [
            (&s, "jump", json!({}), "bad_tool"),
            (&s, "water", json!({ "y": 5, "route": "" }), "bad_target"),
            (&s, "water", json!({ "x": "three", "y": 5, "route": "" }), "bad_target"),
            (&s, "water", json!({ "x": 3.5, "y": 5, "route": "" }), "bad_target"),
            (&s, "water", json!({ "x": 3, "y": 5 }), "bad_target"),
            (&s, "refill_water", json!({ "route": 7 }), "bad_target"),
            (&s, "water", json!({ "x": 4, "y": 5, "route": "right 1" }), "target_not_dry_crop"),
            (&s, "water", json!({ "x": 20, "y": 14, "route": "" }), "target_not_dry_crop"),
            (&dry_tank, "water", json!({ "x": 3, "y": 5, "route": "" }), "no_water"),
            (&s, "sow", json!({ "x": 3, "y": 5, "route": "" }), "target_not_empty_soil"),
            (&s, "harvest", json!({ "x": 3, "y": 5, "route": "" }), "target_not_ripe"),
            (&full_bag, "harvest", json!({ "x": 4, "y": 8, "route": "" }), "basket_full"),
            (&s, "feed", json!({ "x": 14, "y": 5, "route": "right 11" }), "target_not_hungry"),
            (&no_feed, "feed", json!({ "x": 17, "y": 11, "route": "" }), "no_feed"),
            (&s, "sleep", json!({ "route": "right 6" }), "not_bedtime"),
        ] {
            let v = judged(state, tool, args.clone());
            assert_eq!((v.source, v.reason), (Source::TeacherInvalid, reason), "{tool} {args}");
            assert_eq!(v.task, teacher::decide(state).task, "{tool} {args}: the teacher decides");
            assert!(!v.route_corrected && v.thought != "Plan.");
        }

        for (route, reason) in
            [("kanan 3", "route_bad_format"), ("down 1", "route_blocked"), ("right 5", "route_not_adjacent")]
        {
            let v = judged(&s, "sow", json!({ "x": 2, "y": 5, "route": route }));
            assert_eq!((v.source, v.reason, v.route_corrected), (Source::Model, reason, true), "{route}");
            assert_eq!((v.task.tool, v.route().as_str()), (Tool::Sow, "left 1"), "same target, teacher's route");
            assert_eq!(v.thought, "Plan.");
        }

        let wait = judged(&s, "wait", json!({}));
        assert_eq!((wait.source, wait.task), (Source::Model, Task { tool: Tool::Wait, target: None }));
        assert_eq!(s.crop_at(Cell::new(2, 5)).unwrap().bed, CropKind::Corn);
    }
}
