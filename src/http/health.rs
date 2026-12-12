use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::state::AppState;

/// `200 {"status":"ok","llm":"up","mongo":"up","mode":"http",
/// "farm_llm":"up","farm_llm_mode":"http"}`, or `503` with
/// `"status":"degraded"` when the maze model or Mongo is down. The farm goes on
/// without its model, so `farm_llm` does not change the status.
pub async fn health(State(app): State<AppState>) -> (StatusCode, Json<Value>) {
    let llm = app.llm_ready();
    let mongo = app.mongo_up.load(Ordering::Relaxed);
    let ok = llm && mongo && !app.shutting_down.load(Ordering::Relaxed);
    let body = json!({
        "status": if ok { "ok" } else { "degraded" },
        "llm": if llm { "up" } else { "down" },
        "mongo": if mongo { "up" } else { "down" },
        "mode": app.config.llm_mode.as_str(),
        "farm_llm": match &app.farm {
            None => "off",
            Some(farm) if farm.llm_ready() => "up",
            Some(_) => "down",
        },
        "farm_llm_mode": app.config.farm.llm_mode.as_str(),
    });
    (if ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }, Json(body))
}
