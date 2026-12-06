//! Documents stored in MongoDB.

use bson::oid::ObjectId;
use bson::{Bson, DateTime};
use serde::{Deserialize, Serialize};

use crate::maze::Point;

pub const SESSIONS: &str = "maze_sessions";
pub const GAMES: &str = "maze_games";
pub const EVENTS: &str = "maze_game_events";
pub const LLM_CALLS: &str = "maze_llm_calls";
pub const VISITORS: &str = "maze_visitors";
pub const VISIT_DAYS: &str = "maze_visit_days";

/// `maze_games`: one document per game, replaced on every status change.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GameDoc {
    #[serde(rename = "_id")]
    pub id: String,
    pub session_id: String,
    pub level: String,
    pub status: String,
    pub reason: Option<String>,
    /// `corridor` or `cell` (missing in games saved before the cell mode existed).
    #[serde(default = "corridor")]
    pub walk: String,
    pub created_at: DateTime,
    pub started_at: Option<DateTime>,
    pub ended_at: Option<DateTime>,
    pub map: MapDoc,
    pub stats: StatsDoc,
    pub llm: LlmDoc,
    /// Last known position and memory, so a snapshot can be rebuilt after the
    /// game left the in-memory registry.
    #[serde(default)]
    pub state: Option<StateDoc>,
    /// Number of the last event of the game.
    #[serde(default)]
    pub last_seq: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MapDoc {
    pub width: i32,
    pub height: i32,
    pub start: Point,
    pub exit: Point,
    pub shortest_path: i32,
    pub dead_ends: i32,
    /// `normal` or `hard` (missing in games saved before hard maps existed).
    #[serde(default = "normal")]
    pub difficulty: String,
    #[serde(default)]
    pub junctions: i32,
    pub grid: Vec<Vec<i32>>,
}

fn normal() -> String {
    "normal".into()
}

fn corridor() -> String {
    "corridor".into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StatsDoc {
    pub steps: i64,
    pub wall_hits: i64,
    pub mapped_pct: i64,
    pub game_ms: i64,
    pub model_calls: i64,
    pub rounds: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LlmDoc {
    pub mode: String,
    pub model: String,
    pub avg_latency_ms: i64,
    pub format_fallbacks: i64,
    pub guard_refusals: i64,
    pub overrides: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StateDoc {
    pub pos: Point,
    pub memory: Vec<Vec<i32>>,
}

/// `maze_game_events`: every SSE event (replay and debugging).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventDoc {
    pub game_id: String,
    pub seq: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Bson,
    pub ts: DateTime,
}

/// `maze_llm_calls`: request and answer of every model call (retraining material).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmCallDoc {
    /// Generated here so a retried insert is recognised as a duplicate.
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub game_id: String,
    pub call: i64,
    pub round: i64,
    pub request_messages: Bson,
    pub response_content: String,
    pub tool_name: Option<String>,
    pub format_fallback: bool,
    /// `none`, `refused` or `overridden`.
    pub guard: String,
    pub latency_ms: i64,
    pub ts: DateTime,
}

/// A change to `maze_sessions`.
#[derive(Clone, Debug)]
pub enum SessionOp {
    GameCreated { session_id: String, ip_hash: String, user_agent: String },
    GameExited { session_id: String },
}
