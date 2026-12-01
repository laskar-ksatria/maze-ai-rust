//! `API_KEY` check for every `/api/*` route. Accepted from:
//! - header `X-API-Key: <key>`
//! - header `Authorization: Bearer <key>`
//! - query `?api_key=<key>` (for SSE: `EventSource` cannot send headers)

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::query_param;
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::constant_time_eq;

pub async fn require_api_key(State(app): State<AppState>, req: Request, next: Next) -> Response {
    let expected = app.config.api_key.as_bytes();
    let headers = req.headers();
    let from_header = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    let from_bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let from_query = query_param(req.uri().query(), "api_key");

    let ok = [from_header, from_bearer, from_query]
        .into_iter()
        .flatten()
        .any(|k| constant_time_eq(k.trim().as_bytes(), expected));
    if !ok {
        return ApiError::unauthorized().into_response();
    }
    next.run(req).await
}
