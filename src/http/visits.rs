//! Visitor tracking: how many people visit the site.
//!
//! - `POST /api/visits` once per page load, with the same `X-Session-Id` as
//!   the game (the visitor's UUID in localStorage).
//! - `GET /api/visits/stats?days=30`: totals plus one row per day.

use std::net::SocketAddr;

use axum::Json;
use axum::extract::{ConnectInfo, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::FixedOffset;
use serde_json::{Value, json};

use super::{client_ip, query_param, session_id, user_agent};
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::hash_ip;

fn offset(app: &AppState) -> FixedOffset {
    FixedOffset::east_opt(app.config.visit_utc_offset_hours * 3600).unwrap_or(FixedOffset::east_opt(0).unwrap())
}

fn offset_label(hours: i32) -> String {
    format!("{}{:02}:00", if hours < 0 { '-' } else { '+' }, hours.abs())
}

/// `POST /api/visits` -> `201 {"new_visitor": true, "first_visit_today": true, "date": "2026-12-01"}`
pub async fn record(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let visitor = session_id(&headers)?;
    let ip_hash = hash_ip(&app.config.ip_hash_salt, &client_ip(&headers, peer));
    if !app.visit_limiter.check(&ip_hash) {
        return Err(ApiError::rate_limited());
    }
    if app.store.db().is_none() {
        return Err(ApiError::store_unavailable());
    }
    let rec =
        app.store.record_visit(&visitor.to_string(), &ip_hash, &user_agent(&headers), offset(&app)).await.map_err(
            |e| {
                tracing::warn!(error = %crate::store::mongo::short(&e), "recording a visit failed");
                ApiError::store_unavailable()
            },
        )?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "new_visitor": rec.new_visitor, "first_visit_today": rec.first_visit_today, "date": rec.day })),
    ))
}

/// `GET /api/visits/stats?days=30`
pub async fn stats(State(app): State<AppState>, RawQuery(query): RawQuery) -> Result<Json<Value>, ApiError> {
    let days = match query_param(query.as_deref(), "days") {
        None => 30,
        Some(v) => v
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=365).contains(n))
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_query", "days harus 1 sampai 365"))?,
    };
    if app.store.db().is_none() {
        return Err(ApiError::store_unavailable());
    }
    let s = app.store.visit_stats(days, offset(&app)).await.map_err(|e| {
        tracing::warn!(error = %crate::store::mongo::short(&e), "reading visit stats failed");
        ApiError::store_unavailable()
    })?;
    Ok(Json(json!({
        "timezone": offset_label(app.config.visit_utc_offset_hours),
        "total_visits": s.total_visits,
        "unique_visitors": s.unique_visitors,
        "today": s.today,
        "daily": s.daily,
    })))
}
