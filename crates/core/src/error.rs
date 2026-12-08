use thiserror::Error;

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("configuration error: {0}")]
    Config(String),

    #[error("database error: {0}")]
    Database(String),

    #[error("authentication failed: {0}")]
    Unauthorized(String),

    #[error("captcha authentication failed: {message}")]
    CaptchaChallenge {
        message: String,
        captcha_error: Option<&'static str>,
    },

    #[error("access forbidden: {0}")]
    Forbidden(String),

    #[error("too many requests; retry after {retry_after_secs}s")]
    RateLimited {
        retry_after_secs: u64,
        captcha_required: bool,
        captcha_error: Option<&'static str>,
    },

    #[error("bad request: {0}")]
    BadRequest(String),

    #[error("unsupported media type: {0}")]
    UnsupportedMediaType(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("gateway timeout: {0}")]
    GatewayTimeout(String),

    #[error("internal error: {0}")]
    Internal(String),
}
