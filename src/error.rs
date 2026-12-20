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
    /// Sent as `error.retry_after_sec`.
    pub retry_after_sec: Option<u64>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        ApiError { status, code, message: message.into(), retry_after_sec: None }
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
        Self::new(StatusCode::FORBIDDEN, "admin_only", "Endpoint ini butuh X-Admin-Key yang benar")
    }

    pub fn post_disabled() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "post_disabled", "Modul Tukang Pos sedang dimatikan")
    }

    /// The detail is left out: it could quote the message of a visitor.
    pub fn bad_message_body() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", r#"Body harus JSON {"text": string, "name"?: string}"#)
    }

    pub fn message_bad_text() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_text", "Pesan berisi karakter yang tidak diizinkan")
    }

    pub fn message_empty() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "empty", "Pesan masih kosong")
    }

    pub fn message_too_long(max: usize) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "too_long", format!("Pesan maksimal {max} karakter"))
    }

    pub fn message_rejected() -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, "message_rejected", "Pesan berisi kata yang tidak diizinkan")
    }

    pub fn message_too_soon(retry_after_sec: u64) -> Self {
        let message = format!("Terlalu sering mengirim pesan, coba lagi {retry_after_sec} detik lagi");
        ApiError {
            retry_after_sec: Some(retry_after_sec),
            ..Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", message)
        }
    }

    pub fn too_many_pending(max: usize) -> Self {
        let message = format!("Masih ada {max} pesanmu yang menunggu giliran");
        Self::new(StatusCode::TOO_MANY_REQUESTS, "too_many_pending", message)
    }

    pub fn queue_full() -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "queue_full", "Antrian pesan sedang penuh, coba lagi nanti")
    }

    pub fn message_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "message_not_found", "Pesan tidak ditemukan di antrian")
    }

    pub fn already_processing() -> Self {
        Self::new(StatusCode::CONFLICT, "already_processing", "Pesan sudah diproses, tidak bisa dibatalkan")
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Endpoint tidak ditemukan")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": { "code": self.code, "message": self.message } });
        if let Some(secs) = self.retry_after_sec {
            body["error"]["retry_after_sec"] = secs.into();
        }
        (self.status, Json(body)).into_response()
    }
}
