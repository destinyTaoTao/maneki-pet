//! `maneki-protocol` 统一错误类型。

use thiserror::Error;

/// 线协议、凭证文件编解码与同连接传输错误。
#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid loopback runtime URL (must be http://127.0.0.1:<port>): {0}")]
    InvalidLoopbackUrl(String),

    #[error("invalid HTTP request path: {0}")]
    InvalidRequestPath(String),

    #[error("invalid protocol file or schema: {0}")]
    InvalidFile(String),

    #[error("file exceeds maximum allowed size ({actual} > {max} bytes)")]
    FileTooLarge { actual: usize, max: usize },

    #[error("refused to read root-token as a paired client credential")]
    RootTokenRefused,

    #[error("invalid cryptographic input: {0}")]
    InvalidCryptoInput(String),

    #[error("runtime identity verification failed: {0}")]
    IdentityVerificationFailed(String),

    #[error("runtime health check failed with HTTP {0}")]
    HealthCheckFailed(u16),

    #[error("runtime closed health connection before authenticated request")]
    ConnectionNotKeptAlive,

    #[error("HTTP redirect (status {0}) is forbidden on loopback transport")]
    RedirectRejected(u16),

    #[error("response exceeds maximum allowed size ({max} bytes)")]
    ResponseTooLarge { max: usize },

    #[error("malformed HTTP/1.1 message: {0}")]
    MalformedHttp(String),

    #[error("JSON codec error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("request timed out")]
    Timeout,

    #[error("transport I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("runtime rejected request with HTTP {status} ({code})")]
    ApiError { status: u16, code: String },

    #[error("runtime_upgrade_required: target runtime does not support testPing")]
    RuntimeUpgradeRequired,

    #[error("websocket protocol error: {0}")]
    WebSocket(String),
}

impl ProtocolError {
    /// 若错误对应明确的 HTTP 状态码则返回之。
    pub const fn http_status(&self) -> Option<u16> {
        match self {
            Self::HealthCheckFailed(s)
            | Self::RedirectRejected(s)
            | Self::ApiError { status: s, .. } => Some(*s),
            Self::RuntimeUpgradeRequired => Some(400),
            _ => None,
        }
    }

    /// 是否属于超时错误。
    pub const fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }
}
