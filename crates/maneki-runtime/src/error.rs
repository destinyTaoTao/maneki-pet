//! Runtime 生命周期与 HTTP API 错误类型定义。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use maneki_protocol::ApiErrorResponse;
use maneki_storage::StorageError;
use thiserror::Error;

/// Runtime 启动、配置与生命周期错误。
#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),

    #[error("protocol error: {0}")]
    Protocol(#[from] maneki_protocol::ProtocolError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("runtime cleanup failed: {0}")]
    CleanupFailed(String),
}

/// 统一 HTTP API 错误响应（序列化为 `{"error": "<code>"}`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
        }
    }

    pub fn bad_request(code: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code)
    }

    pub fn unauthorized(code: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code)
    }

    pub fn forbidden(code: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code)
    }

    pub fn not_found(code: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code)
    }

    pub fn conflict(code: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code)
    }

    pub fn gone(code: impl Into<String>) -> Self {
        Self::new(StatusCode::GONE, code)
    }

    pub fn payload_too_large(code: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, code)
    }

    pub fn too_many_requests(code: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, code)
    }

    pub fn service_unavailable(code: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, code)
    }

    pub fn internal(code: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, code)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(ApiErrorResponse { error: self.code })).into_response()
    }
}

impl From<StorageError> for ApiError {
    fn from(err: StorageError) -> Self {
        match err {
            StorageError::ClientNameConflict(_) => Self::conflict("client_name_conflict"),
            StorageError::ProtectedClient(_) => Self::conflict("cannot revoke root identity"),
            StorageError::ClientNotFound(_) => Self::not_found("unknown client"),
            StorageError::ReminderLimitReached { .. } => Self::conflict("reminder_limit"),
            StorageError::RequestIdConflict => Self::conflict("request_id_conflict"),
            StorageError::VersionConflict { .. } => Self::conflict("version_conflict"),
            StorageError::NotFound(_) => Self::not_found("not_found"),
            StorageError::InvalidUsageConfig { code, status } => {
                let st = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
                Self::new(st, code)
            }
            StorageError::CorruptData(_) => Self::service_unavailable("storage_unavailable"),
            _ => Self::service_unavailable("storage_unavailable"),
        }
    }
}
