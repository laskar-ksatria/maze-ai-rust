//! Documents stored in MongoDB.

use bson::oid::ObjectId;
use bson::{Bson, DateTime};
use serde::{Deserialize, Serialize};

use crate::farm::FarmState;
use crate::farm::world::Tasks;
use crate::maze::Point;

pub const SESSIONS: &str = "maze_sessions";
pub const GAMES: &str = "maze_games";
pub const EVENTS: &str = "maze_game_events";
pub const LLM_CALLS: &str = "maze_llm_calls";
pub const VISITORS: &str = "maze_visitors";
pub const VISIT_DAYS: &str = "maze_visit_days";
pub const FARM_INSTANCES: &str = "farm_instances";
pub const FARM_DECISIONS: &str = "farm_decisions";
pub const FARM_DAYS: &str = "farm_days";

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
    /// Decisions the teacher took over (model late, down or failing).
    #[serde(default)]
    pub teacher_fallbacks: i64,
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
    /// `model`, `mock`, `teacher_timeout` or `teacher_error`. Empty in older
    /// documents. Keep only `model` when retraining.
    #[serde(default)]
    pub source: String,
    pub latency_ms: i64,
    pub ts: DateTime,
}

/// A change to `maze_sessions`.
#[derive(Clone, Debug)]
pub enum SessionOp {
    GameCreated { session_id: String, ip_hash: String, user_agent: String },
    GameExited { session_id: String },
}

/// `farm_instances`: the whole state of a farm, replaced every
/// `FARM_SNAPSHOT_SEC`. The shared farm continues from it after a restart.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FarmInstanceDoc {
    #[serde(rename = "_id")]
    pub id: String,
    pub mode: String,
    /// `running`, `paused`, `stopped`, or `interrupted` (a `per_session` farm
    /// left over from a previous run).
    pub status: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub created_at: DateTime,
    pub updated_at: DateTime,
    pub state: FarmState,
    /// Number of the last decision.
    #[serde(default)]
    pub calls: i64,
    /// The numbers of the day so far (they end up in `farm_days`).
    pub today: FarmTodayDoc,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FarmTodayDoc {
    pub started_at: DateTime,
    #[serde(flatten)]
    pub quality: FarmQualityDoc,
    /// Latency of every answer that came in time, for the average and p95.
    #[serde(default)]
    pub latencies_ms: Vec<i64>,
}

/// How good the decisions of one day were.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FarmQualityDoc {
    pub decisions: i64,
    pub by_source: BySourceDoc,
    pub route_corrected: i64,
    pub format_fallback: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BySourceDoc {
    pub model: i64,
    pub teacher_timeout: i64,
    pub teacher_invalid: i64,
    pub mock: i64,
}

/// `farm_decisions`: the situation, the model's answer and the teacher's
/// answer (training material for the next version).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FarmDecisionDoc {
    /// Generated here so a retried insert is recognised as a duplicate.
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub farm_id: String,
    pub call: i64,
    #[serde(rename = "T")]
    pub t: f64,
    pub day: i64,
    pub ts: DateTime,
    pub prompt: String,
    pub response_content: Option<String>,
    pub model_tool: Option<String>,
    pub model_args: Option<Bson>,
    pub source: String,
    pub reason: String,
    pub route_corrected: bool,
    pub format_fallback: bool,
    /// What the teacher would do in the same situation.
    pub teacher: TeacherDoc,
    /// `None` when no answer came.
    pub latency_ms: Option<i64>,
    /// The answer came after the deadline and was not used.
    pub late: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeacherDoc {
    pub tool: String,
    pub args: Bson,
}

/// `farm_days`: one farm day.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FarmDayDoc {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub farm_id: String,
    pub day: i64,
    pub started_at: DateTime,
    pub ended_at: DateTime,
    pub tasks: Tasks,
    #[serde(flatten)]
    pub quality: FarmQualityDoc,
    pub latency_ms: LatencyDoc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatencyDoc {
    pub avg: i64,
    pub p95: i64,
}
