//! Ошибки. Текст Op и отказов показывается пользователю как есть.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// Операция невозможна (OperationError в Django). API отвечает 400 {"error": текст}.
    #[error("{0}")]
    Op(String),
    /// Готовый ответ API с телом.
    #[error("ответ {0}")]
    Reply(StatusCode, Value),
    /// Нет действующего входа: 401 {"detail": текст} и WWW-Authenticate: Token, как у DRF.
    #[error("{0}")]
    Unauthorized(String),
    /// Нет прав: 403 {"error": текст}.
    #[error("{0}")]
    Forbidden(String),
    #[error("не найдено")]
    NotFound,
    #[error("неверный запрос: {0}")]
    BadRequest(String),
    #[error("база: {0}")]
    Db(#[from] diesel::result::Error),
    #[error("пул соединений: {0}")]
    Pool(#[from] diesel::r2d2::PoolError),
    #[error("{0}")]
    Internal(#[from] anyhow::Error),
}

pub type AppResult<T> = Result<T, AppError>;

/// Ошибка операции с текстом для пользователя.
pub fn op<T>(message: impl Into<String>) -> AppResult<T> {
    Err(AppError::Op(message.into()))
}

impl AppError {
    pub fn op(message: impl Into<String>) -> AppError {
        AppError::Op(message.into())
    }

    /// Статус и тело ответа API. Одинаково для HTTP и WebSocket.
    pub fn api_parts(&self) -> (StatusCode, Value) {
        match self {
            AppError::Op(message) => (StatusCode::BAD_REQUEST, json!({"error": message})),
            AppError::Reply(status, body) => (*status, body.clone()),
            AppError::Unauthorized(message) => (StatusCode::UNAUTHORIZED, json!({"detail": message})),
            AppError::Forbidden(message) => (StatusCode::FORBIDDEN, json!({"error": message})),
            AppError::NotFound => (StatusCode::NOT_FOUND, json!({"detail": "Не найдено."})),
            AppError::BadRequest(message) => (StatusCode::BAD_REQUEST, json!({"detail": message})),
            AppError::Db(_) | AppError::Pool(_) | AppError::Internal(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "Ошибка на сервере."}))
            }
        }
    }

    pub fn is_server_error(&self) -> bool {
        matches!(self, AppError::Db(_) | AppError::Pool(_) | AppError::Internal(_))
    }

    pub fn log(&self) {
        if self.is_server_error() {
            tracing::error!(error = %self, "ошибка на сервере");
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        self.log();
        let (status, body) = self.api_parts();
        let mut response = (status, axum::Json(body)).into_response();
        if status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Token"));
        }
        response
    }
}
