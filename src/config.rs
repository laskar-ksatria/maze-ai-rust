//! Configuration, read once at start from the environment (`.env` in
//! development). An invalid value stops the process with a clear message.

use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use axum::http::HeaderValue;

use crate::maze::{Difficulty, Level};
use crate::post::queue::QueueLimits;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlmMode {
    Http,
    Mock,
}

impl LlmMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LlmMode::Http => "http",
            LlmMode::Mock => "mock",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardMode {
    Off,
    Refuse,
    Override,
}

/// `shared`: one farm (`main`) for every viewer. `per_session`: each session
/// makes its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FarmMode {
    Shared,
    PerSession,
}

impl FarmMode {
    pub fn as_str(self) -> &'static str {
        match self {
            FarmMode::Shared => "shared",
            FarmMode::PerSession => "per_session",
        }
    }
}

/// The farm module (`FARM_*`).
#[derive(Clone, Debug)]
pub struct FarmConfig {
    pub enabled: bool,
    pub mode: FarmMode,
    pub llm_mode: LlmMode,
    pub llm_base_url: String,
    pub llm_model: String,
    /// HTTP limit of one call.
    pub llm_timeout: Duration,
    /// How long the robot waits before the teacher decides instead.
    pub decision_deadline: Duration,
    pub llm_max_concurrency: usize,
    pub llm_max_tokens: u32,
    pub spec_path: PathBuf,
    /// Real time per tick. Always `FARM_TICK` (farm time = real time, the same
    /// for every viewer); only tests make it shorter.
    pub tick_every: Duration,
    pub pause_when_idle: bool,
    /// Without viewers for this long the farm pauses. Always `FARM_IDLE`; only
    /// tests make it shorter.
    pub idle_after: Duration,
    /// `per_session` only.
    pub max_instances: usize,
    /// How often the farm is saved to Mongo.
    pub snapshot_every: Duration,
    pub store_decisions: bool,
    /// `X-Admin-Key` for resetting the shared farm. `None` = reset is off.
    pub admin_key: Option<String>,
}

impl FarmConfig {
    fn from_env() -> Result<FarmConfig, String> {
        let at_least_one = |key: &str, default: &str| match parse::<usize>(key, default)? {
            0 => Err(format!("{key} must be at least 1")),
            n => Ok(n),
        };
        Ok(FarmConfig {
            enabled: parse_bool("FARM_ENABLED", true)?,
            mode: match opt("FARM_MODE", "shared").as_str() {
                "shared" => FarmMode::Shared,
                "per_session" => FarmMode::PerSession,
                other => return Err(format!("FARM_MODE must be shared or per_session, got {other:?}")),
            },
            llm_mode: llm_mode("FARM_LLM_MODE")?,
            llm_base_url: opt("FARM_LLM_BASE_URL", "http://127.0.0.1:4011/v1").trim_end_matches('/').to_string(),
            llm_model: opt("FARM_LLM_MODEL", "farm-lfm2.5-350m"),
            llm_timeout: Duration::from_millis(parse("FARM_LLM_TIMEOUT_MS", "8000")?),
            decision_deadline: Duration::from_millis(parse("FARM_DECISION_DEADLINE_MS", "5000")?),
            llm_max_concurrency: at_least_one("FARM_LLM_MAX_CONCURRENCY", "2")?,
            llm_max_tokens: parse("FARM_LLM_MAX_TOKENS", "96")?,
            spec_path: PathBuf::from(opt("FARM_SPEC_PATH", "./prompts/farm/spec.json")),
            tick_every: FARM_TICK,
            pause_when_idle: parse_bool("FARM_PAUSE_WHEN_IDLE", true)?,
            idle_after: FARM_IDLE,
            max_instances: at_least_one("FARM_MAX_INSTANCES", "10")?,
            snapshot_every: Duration::from_secs(at_least_one("FARM_SNAPSHOT_SEC", "30")? as u64),
            store_decisions: parse_bool("FARM_STORE_DECISIONS", true)?,
            admin_key: Some(opt("ADMIN_KEY", "")).filter(|k| !k.is_empty()),
        })
    }

    /// Defaults for tests: off, teacher only.
    pub fn for_tests() -> FarmConfig {
        FarmConfig {
            enabled: false,
            mode: FarmMode::Shared,
            llm_mode: LlmMode::Mock,
            llm_base_url: "http://127.0.0.1:4011/v1".into(),
            llm_model: "farm-lfm2.5-350m".into(),
            llm_timeout: Duration::from_secs(8),
            decision_deadline: Duration::from_secs(5),
            llm_max_concurrency: 2,
            llm_max_tokens: 96,
            spec_path: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/prompts/farm/spec.json")),
            tick_every: FARM_TICK,
            pause_when_idle: true,
            idle_after: FARM_IDLE,
            max_instances: 10,
            snapshot_every: Duration::from_secs(30),
            store_decisions: true,
            admin_key: None,
        }
    }
}

/// The message filter (`POST_*`).
#[derive(Clone, Debug)]
pub struct PostConfig {
    pub enabled: bool,
    pub llm_mode: LlmMode,
    pub llm_base_url: String,
    pub llm_model: String,
    pub llm_api_key: Option<String>,
    /// HTTP limit of one call.
    pub llm_timeout: Duration,
    /// After this long the word rules decide instead.
    pub decision_deadline: Duration,
    pub llm_temperature: f64,
    pub spec_path: PathBuf,
    /// Instead of the threshold in the spec.
    pub threshold: Option<f64>,
    pub random_path: PathBuf,
    /// How long a message stays on the belt: base + words x per word, within
    /// min and max.
    pub item_base: Duration,
    pub item_per_word: Duration,
    pub item_min: Duration,
    pub item_max: Duration,
    /// The next message is classified this long before its turn.
    pub prefetch: Duration,
    /// Without viewers for this long the belt pauses.
    pub idle_pause: Duration,
    /// Unicode characters a visitor may send.
    pub max_chars: usize,
    pub queue: QueueLimits,
    /// Messages in the snapshot that already had their turn.
    pub history: usize,
    /// Events kept for reconnects.
    pub sse_replay: usize,
    pub blocklist_path: Option<PathBuf>,
    /// `X-Admin-Key`. `None` = the admin endpoints are off.
    pub admin_key: Option<String>,
}

impl PostConfig {
    fn from_env() -> Result<PostConfig, String> {
        let at_least = |min: u64, key: &str, default: &str| match parse::<u64>(key, default)? {
            n if n < min => Err(format!("{key} must be at least {min}")),
            n => Ok(n),
        };
        let millis = |key: &str, default: &str| parse(key, default).map(Duration::from_millis);
        let seconds = |key: &str, default: &str| parse(key, default).map(Duration::from_secs);
        let path = |key: &str| Some(opt(key, "")).filter(|p| !p.is_empty()).map(PathBuf::from);
        let threshold = match opt("POST_THRESHOLD", "").as_str() {
            "" => None,
            v => match v.parse::<f64>() {
                Ok(t) if (0.0..=1.0).contains(&t) => Some(t),
                _ => return Err(format!("POST_THRESHOLD must be between 0 and 1, got {v:?}")),
            },
        };
        let item_min = Duration::from_millis(at_least(1_000, "POST_ITEM_MIN_MS", "5000")?);
        let item_max = millis("POST_ITEM_MAX_MS", "12000")?;
        if item_max < item_min {
            return Err("POST_ITEM_MAX_MS must not be less than POST_ITEM_MIN_MS".into());
        }
        Ok(PostConfig {
            enabled: parse_bool("POST_ENABLED", true)?,
            llm_mode: llm_mode("POST_LLM_MODE")?,
            llm_base_url: opt("POST_LLM_BASE_URL", "http://127.0.0.1:4012/v1").trim_end_matches('/').to_string(),
            llm_model: opt("POST_LLM_MODEL", "spam-gemma3-270m"),
            llm_api_key: Some(opt("POST_LLM_API_KEY", "")).filter(|k| !k.is_empty()),
            llm_timeout: millis("POST_LLM_TIMEOUT_MS", "6000")?,
            decision_deadline: millis("POST_DECISION_DEADLINE_MS", "4000")?,
            llm_temperature: parse("POST_LLM_TEMPERATURE", "0")?,
            spec_path: PathBuf::from(opt("POST_SPEC_PATH", "./prompts/post/spec.json")),
            threshold,
            random_path: PathBuf::from(opt("POST_RANDOM_PATH", "./data/post/random_messages_en.json")),
            item_base: millis("POST_ITEM_BASE_MS", "4000")?,
            item_per_word: millis("POST_ITEM_PER_WORD_MS", "230")?,
            item_min,
            item_max,
            prefetch: millis("POST_PREFETCH_MS", "2000")?,
            idle_pause: seconds("POST_IDLE_PAUSE_SEC", "60")?,
            max_chars: at_least(1, "POST_MAX_CHARS", "280")? as usize,
            queue: QueueLimits {
                max: at_least(1, "POST_QUEUE_MAX", "50")? as usize,
                ttl: Duration::from_secs(at_least(1, "POST_QUEUE_TTL_SEC", "600")?),
                max_pending_per_session: at_least(1, "POST_MAX_PENDING_PER_SESSION", "2")? as usize,
                cooldown: seconds("POST_USER_COOLDOWN_SEC", "10")?,
                ip_per_minute: at_least(1, "POST_IP_RATE_PER_MIN", "6")? as usize,
            },
            history: parse("POST_HISTORY", "20")?,
            // Live viewers read from this buffer too, and one message brings
            // three events at once.
            sse_replay: at_least(10, "POST_SSE_REPLAY", "100")? as usize,
            blocklist_path: path("POST_BLOCKLIST_PATH"),
            admin_key: Some(opt("ADMIN_KEY", "")).filter(|k| !k.is_empty()),
        })
    }

    /// Defaults for tests: off, word rules only.
    pub fn for_tests() -> PostConfig {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        PostConfig {
            enabled: false,
            llm_mode: LlmMode::Mock,
            llm_base_url: "http://127.0.0.1:4012/v1".into(),
            llm_model: "spam-gemma3-270m".into(),
            llm_api_key: None,
            llm_timeout: Duration::from_secs(6),
            decision_deadline: Duration::from_secs(4),
            llm_temperature: 0.0,
            spec_path: root.join("prompts/post/spec.json"),
            threshold: None,
            random_path: root.join("data/post/random_messages_en.json"),
            item_base: Duration::from_millis(4_000),
            item_per_word: Duration::from_millis(230),
            item_min: Duration::from_millis(5_000),
            item_max: Duration::from_millis(12_000),
            prefetch: Duration::from_millis(2_000),
            idle_pause: Duration::from_secs(60),
            max_chars: 280,
            queue: QueueLimits {
                max: 50,
                ttl: Duration::from_secs(600),
                max_pending_per_session: 2,
                cooldown: Duration::from_secs(10),
                ip_per_minute: 6,
            },
            history: 20,
            sse_replay: 100,
            blocklist_path: None,
            admin_key: None,
        }
    }

    pub fn display_time(&self, words: usize) -> Duration {
        let words = u32::try_from(words).unwrap_or(u32::MAX);
        self.item_base.saturating_add(self.item_per_word.saturating_mul(words)).clamp(self.item_min, self.item_max)
    }
}

/// One tick is 40 ms of farm time (`farm::world::TICK_MS`).
const FARM_TICK: Duration = Duration::from_millis(40);
const FARM_IDLE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct Config {
    pub mongodb_uri: String,
    pub mongodb_db_name: String,
    /// Required on every `/api/*` request (`X-API-Key`, `Authorization: Bearer`,
    /// or `?api_key=` for SSE, since `EventSource` cannot send headers).
    pub api_key: String,
    pub bind_addr: SocketAddr,
    pub cors_origins: Vec<HeaderValue>,
    pub llm_mode: LlmMode,
    pub llm_base_url: String,
    pub llm_model: String,
    /// llama-server's `LLAMA_API_KEY`, if it has one (sent as `Authorization: Bearer`).
    pub llm_api_key: Option<String>,
    pub llm_timeout: Duration,
    /// How long one decision may take (waiting for a slot included) before the
    /// teacher decides instead.
    pub llm_decision_deadline: Duration,
    pub llm_max_tokens: u32,
    pub llm_max_concurrency: usize,
    pub mock_delay: Duration,
    pub mock_error_rate: f64,
    pub maze_level: Level,
    /// Used when `POST /api/games` does not ask for one.
    pub maze_difficulty: Difficulty,
    pub maze_guard: GuardMode,
    pub prompt_dir: PathBuf,
    pub max_active_games: usize,
    pub max_active_per_session: usize,
    pub create_rate_per_min: usize,
    pub visit_rate_per_min: usize,
    pub store_events: bool,
    pub store_llm_calls: bool,
    pub data_ttl_days: u32,
    /// Scheduler: events and model calls older than this are deleted every
    /// minute. `None` (`DATA_PURGE_AFTER_MIN=0`) = only the `DATA_TTL_DAYS` index.
    pub data_purge_after: Option<Duration>,
    /// Salt for hashing IP addresses (they are never stored raw).
    pub ip_hash_salt: String,
    /// Offset from UTC used to cut days in the visit statistics (WIB = 7).
    pub visit_utc_offset_hours: i32,
    pub farm: FarmConfig,
    pub post: PostConfig,
}

impl Config {
    pub fn from_env() -> Result<Config, String> {
        let api_key = required("API_KEY")?;
        if api_key.len() < 32 {
            return Err("API_KEY must be at least 32 characters".into());
        }
        let cors_origins = parse_origins(&opt("CORS_ORIGINS", "https://maze-ai-web-dun.vercel.app"))?;

        let mock_error_rate: f64 = parse("MOCK_ERROR_RATE", "0")?;
        if !(0.0..=1.0).contains(&mock_error_rate) {
            return Err("MOCK_ERROR_RATE must be between 0 and 1".into());
        }
        let llm_max_concurrency: usize = parse("LLM_MAX_CONCURRENCY", "2")?;
        if llm_max_concurrency == 0 {
            return Err("LLM_MAX_CONCURRENCY must be at least 1".into());
        }
        let visit_utc_offset_hours: i32 = parse("VISIT_UTC_OFFSET_HOURS", "7")?;
        if !(-12..=14).contains(&visit_utc_offset_hours) {
            return Err("VISIT_UTC_OFFSET_HOURS must be between -12 and 14".into());
        }

        Ok(Config {
            mongodb_uri: required("MONGODB_URI")?,
            mongodb_db_name: required("MONGODB_DB_NAME")?,
            api_key,
            bind_addr: parse("BIND_ADDR", "127.0.0.1:8080")?,
            cors_origins,
            llm_mode: llm_mode("LLM_MODE")?,
            llm_base_url: opt("LLM_BASE_URL", "http://127.0.0.1:4010/v1").trim_end_matches('/').to_string(),
            llm_model: opt("LLM_MODEL", "maze-qwen3.5-0.8b"),
            llm_api_key: Some(opt("LLM_API_KEY", "")).filter(|k| !k.is_empty()),
            llm_timeout: Duration::from_millis(parse("LLM_TIMEOUT_MS", "30000")?),
            llm_decision_deadline: Duration::from_millis(parse("LLM_DECISION_DEADLINE_MS", "5000")?),
            llm_max_tokens: parse("LLM_MAX_TOKENS", "128")?,
            llm_max_concurrency,
            mock_delay: Duration::from_millis(parse("MOCK_DELAY_MS", "400")?),
            mock_error_rate,
            maze_level: {
                let v = opt("MAZE_LEVEL", "forest");
                Level::parse(&v).ok_or(format!("MAZE_LEVEL must be forest or cave, got {v:?}"))?
            },
            maze_difficulty: {
                let v = opt("MAZE_DIFFICULTY", "normal");
                Difficulty::parse(&v).ok_or(format!("MAZE_DIFFICULTY must be normal or hard, got {v:?}"))?
            },
            maze_guard: match opt("MAZE_GUARD", "refuse").as_str() {
                "off" => GuardMode::Off,
                "refuse" => GuardMode::Refuse,
                "override" => GuardMode::Override,
                other => return Err(format!("MAZE_GUARD must be off, refuse or override, got {other:?}")),
            },
            prompt_dir: PathBuf::from(opt("MAZE_PROMPT_DIR", "./prompts")),
            max_active_games: parse("MAX_ACTIVE_GAMES", "20")?,
            max_active_per_session: parse("MAX_ACTIVE_PER_SESSION", "1")?,
            create_rate_per_min: parse("CREATE_RATE_PER_MIN", "10")?,
            visit_rate_per_min: parse("VISIT_RATE_PER_MIN", "30")?,
            store_events: parse_bool("STORE_EVENTS", true)?,
            store_llm_calls: parse_bool("STORE_LLM_CALLS", true)?,
            data_ttl_days: parse("DATA_TTL_DAYS", "14")?,
            data_purge_after: match parse::<u64>("DATA_PURGE_AFTER_MIN", "5")? {
                0 => None,
                min => Some(Duration::from_secs(min * 60)),
            },
            ip_hash_salt: opt("IP_HASH_SALT", ""),
            visit_utc_offset_hours,
            farm: FarmConfig::from_env()?,
            post: PostConfig::from_env()?,
        })
    }

    /// Defaults for tests: mock model without delay, no database.
    pub fn for_tests() -> Config {
        Config {
            mongodb_uri: String::new(),
            mongodb_db_name: String::new(),
            api_key: "test-api-key-0123456789abcdef0123456789".into(),
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            cors_origins: vec![HeaderValue::from_static("http://localhost:3000")],
            llm_mode: LlmMode::Mock,
            llm_base_url: "http://127.0.0.1:4010/v1".into(),
            llm_model: "maze-qwen3.5-0.8b".into(),
            llm_api_key: None,
            llm_timeout: Duration::from_secs(30),
            llm_decision_deadline: Duration::from_secs(5),
            llm_max_tokens: 128,
            llm_max_concurrency: 2,
            mock_delay: Duration::ZERO,
            mock_error_rate: 0.0,
            maze_level: Level::Forest,
            maze_difficulty: Difficulty::Normal,
            maze_guard: GuardMode::Refuse,
            prompt_dir: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/prompts")),
            max_active_games: 20,
            max_active_per_session: 1,
            create_rate_per_min: 1000,
            visit_rate_per_min: 1000,
            store_events: true,
            store_llm_calls: true,
            data_ttl_days: 14,
            data_purge_after: None,
            ip_hash_salt: "test".into(),
            visit_utc_offset_hours: 7,
            farm: FarmConfig::for_tests(),
            post: PostConfig::for_tests(),
        }
    }
}

/// `CORS_ORIGINS`: several origins separated by commas, e.g.
/// `http://localhost:3111,http://127.0.0.1:3111,https://maze-ai-web-dun.vercel.app`.
/// Spaces and a trailing `/` are ignored (a browser's `Origin` never has one).
pub fn parse_origins(raw: &str) -> Result<Vec<HeaderValue>, String> {
    let mut origins = Vec::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let origin = item.trim_end_matches('/');
        let host = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"));
        if host.is_none_or(|h| h.is_empty() || h.contains('/')) {
            return Err(format!(
                "CORS_ORIGINS: {item:?} is not an origin (expected scheme://host[:port], e.g. http://localhost:3111)"
            ));
        }
        let value = HeaderValue::from_str(origin).map_err(|_| format!("CORS_ORIGINS: invalid origin {item:?}"))?;
        if !origins.contains(&value) {
            origins.push(value);
        }
    }
    if origins.is_empty() {
        return Err("CORS_ORIGINS must list at least one origin".into());
    }
    Ok(origins)
}

fn llm_mode(key: &str) -> Result<LlmMode, String> {
    match opt(key, "http").as_str() {
        "http" => Ok(LlmMode::Http),
        "mock" => Ok(LlmMode::Mock),
        other => Err(format!("{key} must be http or mock, got {other:?}")),
    }
}

fn required(key: &str) -> Result<String, String> {
    match env::var(key) {
        Ok(v) if !v.trim().is_empty() => Ok(v.trim().to_string()),
        _ => Err(format!("{key} is required")),
    }
}

fn opt(key: &str, default: &str) -> String {
    env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

fn parse<T: FromStr>(key: &str, default: &str) -> Result<T, String> {
    let v = opt(key, default);
    v.parse().map_err(|_| format!("{key}: invalid value {v:?}"))
}

fn parse_bool(key: &str, default: bool) -> Result<bool, String> {
    match opt(key, if default { "true" } else { "false" }).to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        v => Err(format!("{key} must be true or false, got {v:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{PostConfig, parse_origins};

    #[test]
    fn several_origins() {
        let o = parse_origins(" http://localhost:3111/ , http://127.0.0.1:3111,https://maze-ai-web-dun.vercel.app,,")
            .unwrap();
        let o: Vec<&str> = o.iter().map(|v| v.to_str().unwrap()).collect();
        assert_eq!(o, ["http://localhost:3111", "http://127.0.0.1:3111", "https://maze-ai-web-dun.vercel.app"]);
    }

    #[test]
    fn display_time_of_messages() {
        let ms = |words| PostConfig::for_tests().display_time(words).as_millis();
        assert_eq!([ms(1), ms(4), ms(5), ms(10), ms(15)], [5_000, 5_000, 5_150, 6_300, 7_450]);
        assert_eq!([ms(34), ms(35), ms(usize::MAX)], [11_820, 12_000, 12_000]);
    }

    #[test]
    fn rejects_non_origins() {
        assert!(parse_origins("localhost:3111").is_err());
        assert!(parse_origins("http://localhost:3111/app").is_err());
        assert!(parse_origins(" , ").is_err());
    }
}
