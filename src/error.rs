//! API errors, always shaped `{"error": {"code": "...", "message": "..."}}`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        ApiError { status, code, message: message.into() }
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", "API key tidak valid atau tidak dikirim")
    }

    pub fn invalid_session() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_session", "Header X-Session-Id harus berisi UUID yang valid")
    }

    pub fn invalid_body(detail: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_body", format!("Body request tidak valid: {detail}"))
    }

    pub fn invalid_level(allowed: &str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_level", format!("Level tidak tersedia. Pilihan: {allowed}"))
    }

    pub fn invalid_difficulty() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_difficulty", "Difficulty tidak dikenal. Pilihan: normal, hard")
    }

    pub fn game_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "game_not_found", "Game tidak ditemukan")
    }

    pub fn not_owner() -> Self {
        Self::new(StatusCode::FORBIDDEN, "not_owner", "Game ini milik session lain")
    }

    pub fn invalid_state(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "invalid_state", message)
    }

    pub fn too_many_active_games(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "too_many_active_games", message)
    }

    pub fn rate_limited() -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "Terlalu banyak request, coba lagi sebentar lagi")
    }

    pub fn llm_unavailable() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "llm_unavailable", "Model AI sedang tidak tersedia")
    }

    pub fn store_unavailable() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "store_unavailable", "Database sedang tidak tersedia")
    }

    pub fn shutting_down() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "shutting_down", "Server sedang dimatikan, coba lagi sebentar lagi")
    }

    pub fn farm_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "farm_not_found", "Kebun tidak ditemukan")
    }

    pub fn farm_not_owner() -> Self {
        Self::new(StatusCode::FORBIDDEN, "not_owner", "Kebun ini milik session lain")
    }

    pub fn farm_disabled() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "farm_disabled", "Modul kebun sedang dimatikan")
    }

    pub fn farm_starting() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "farm_starting", "Kebun sedang disiapkan, coba lagi sebentar lagi")
    }

    pub fn too_many_farms() -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "too_many_farms", "Jumlah kebun sudah penuh, coba lagi nanti")
    }

    pub fn admin_only() -> Self {
        Self::new(StatusCode::FORBIDDEN, "admin_only", "Reset kebun bersama butuh X-Admin-Key yang benar")
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Endpoint tidak ditemukan")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({ "error": { "code": self.code, "message": self.message } });
        (self.status, Json(body)).into_response()
    }
}
