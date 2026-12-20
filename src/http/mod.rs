//! HTTP API. Everything under `/api` needs the API key; `/health` is public
//! (it only says up/down, for monitors and the reverse proxy).

pub mod auth;
pub mod farm;
pub mod games;
pub mod health;
pub mod post;
pub mod stream;
pub mod visits;

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::http::{HeaderMap, HeaderName, Method, header};
use axum::middleware;
use axum::routing::{get, post};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;
use crate::util::constant_time_eq;

/// Request bodies are tiny; anything bigger is refused. Only a message for the
/// post may be larger (`post::MAX_BODY_BYTES`).
pub const MAX_BODY_BYTES: usize = 4 * 1024;

pub fn router(app: AppState) -> Router {
    let api = Router::new()
        .route("/games", post(games::create).get(games::list))
        .route("/games/{id}", get(games::get_one))
        .route("/games/{id}/start", post(games::start))
        .route("/games/{id}/start-step", post(games::start_step))
        .route("/games/{id}/stop", post(games::stop))
        .route("/games/{id}/stream", get(stream::stream))
        .route("/farms", post(farm::create).get(farm::list))
        .route("/farms/{id}", get(farm::get_one))
        .route("/farms/{id}/stream", get(farm::stream))
        .route("/farms/{id}/stop", post(farm::stop))
        .route("/farms/{id}/reset", post(farm::reset))
        .route("/visits", post(visits::record))
        .route("/visits/stats", get(visits::stats))
        .route_layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .merge(post::routes().route_layer(RequestBodyLimitLayer::new(post::MAX_BODY_BYTES)))
        .route_layer(middleware::from_fn_with_state(app.clone(), auth::require_api_key));

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(app.config.cors_origins.clone()))
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            HeaderName::from_static("x-api-key"),
            HeaderName::from_static("x-session-id"),
            HeaderName::from_static("x-admin-key"),
            HeaderName::from_static("last-event-id"),
        ])
        .max_age(Duration::from_secs(3600));

    Router::new()
        .route("/health", get(health::health))
        .nest("/api", api)
        .fallback(|| async { ApiError::not_found() })
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(app)
}

/// `X-Session-Id`: a UUID made once by the frontend and kept in localStorage.
pub fn session_id(headers: &HeaderMap) -> Result<Uuid, ApiError> {
    headers
        .get("x-session-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v.trim()).ok())
        .ok_or_else(ApiError::invalid_session)
}

/// `X-Admin-Key` must be `ADMIN_KEY`; without one (`None`) nobody is admin.
pub fn require_admin(headers: &HeaderMap, admin_key: Option<&str>) -> Result<(), ApiError> {
    let given = headers.get("x-admin-key").map(|v| v.as_bytes()).unwrap_or_default();
    match admin_key {
        Some(key) if constant_time_eq(key.as_bytes(), given) => Ok(()),
        _ => Err(ApiError::admin_only()),
    }
}

/// The client's IP. Behind the reverse proxy (peer on loopback) it is the
/// last `X-Forwarded-For` entry, the one the proxy itself appended.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> String {
    if peer.ip().is_loopback() {
        let forwarded = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').map(str::trim).find(|s| !s.is_empty()))
            .or_else(|| headers.get("x-real-ip").and_then(|v| v.to_str().ok()).map(str::trim));
        if let Some(ip) = forwarded {
            return ip.to_string();
        }
    }
    peer.ip().to_string()
}

pub fn user_agent(headers: &HeaderMap) -> String {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(300).collect())
        .unwrap_or_default()
}

/// One value of the query string (no percent-decoding needed for our values).
pub fn query_param<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_behind_proxy() {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "9.9.9.9, 1.2.3.4".parse().unwrap());
        assert_eq!(client_ip(&h, "127.0.0.1:5000".parse().unwrap()), "1.2.3.4");
        assert_eq!(client_ip(&h, "8.8.8.8:5000".parse().unwrap()), "8.8.8.8");
    }

    #[test]
    fn query() {
        assert_eq!(query_param(Some("a=1&api_key=xyz"), "api_key"), Some("xyz"));
        assert_eq!(query_param(Some("a=1"), "api_key"), None);
        assert_eq!(query_param(None, "a"), None);
    }
}
