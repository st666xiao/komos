use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use komga_core::AppError;
use serde_json::json;

#[derive(Debug)]
pub struct ApiError(pub AppError);

impl From<AppError> for ApiError {
    fn from(value: AppError) -> Self {
        Self(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self.0 {
            AppError::Unauthorized(msg) => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "status": 401, "error": "Unauthorized", "message": msg })),
            )
                .into_response(),
            AppError::CaptchaChallenge {
                message,
                captcha_error,
            } => {
                let mut resp = (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "status": 401, "error": "Unauthorized", "message": message })),
                )
                    .into_response();
                resp.headers_mut().insert(
                    header::HeaderName::from_static("x-rr-captcha-required"),
                    HeaderValue::from_static("1"),
                );
                if let Some(reason) = captcha_error {
                    resp.headers_mut().insert(
                        header::HeaderName::from_static("x-rr-captcha-error"),
                        HeaderValue::from_static(reason),
                    );
                }
                resp
            }
            AppError::Forbidden(msg) => (
                StatusCode::FORBIDDEN,
                Json(json!({ "status": 403, "error": "Forbidden", "message": msg })),
            )
                .into_response(),
            AppError::RateLimited {
                retry_after_secs,
                captcha_required,
                captcha_error,
            } => {
                let mut resp = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({
                        "status": 429,
                        "error": "Too Many Requests",
                        "message": "Too many failed login attempts. Try again later.",
                        "retryAfterSecs": retry_after_secs
                    })),
                )
                    .into_response();
                if let Ok(v) = HeaderValue::from_str(&retry_after_secs.max(1).to_string()) {
                    resp.headers_mut().insert(header::RETRY_AFTER, v);
                }
                if captcha_required {
                    resp.headers_mut().insert(
                        header::HeaderName::from_static("x-rr-captcha-required"),
                        HeaderValue::from_static("1"),
                    );
                }
                if let Some(reason) = captcha_error {
                    resp.headers_mut().insert(
                        header::HeaderName::from_static("x-rr-captcha-error"),
                        HeaderValue::from_static(reason),
                    );
                }
                resp
            }
            AppError::BadRequest(msg) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "status": 400, "error": "Bad Request", "message": msg })),
            )
                .into_response(),
            AppError::UnsupportedMediaType(msg) => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                Json(json!({ "status": 415, "error": "Unsupported Media Type", "message": msg })),
            )
                .into_response(),
            AppError::Conflict(msg) => (
                StatusCode::CONFLICT,
                Json(json!({ "status": 409, "error": "Conflict", "message": msg })),
            )
                .into_response(),
            AppError::NotFound(msg) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "status": 404, "error": "Not Found", "message": msg })),
            )
                .into_response(),
            AppError::GatewayTimeout(msg) => (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({ "status": 504, "error": "Gateway Timeout", "message": msg })),
            )
                .into_response(),
            AppError::Config(msg) | AppError::Database(msg) | AppError::Internal(msg) => {
                tracing::error!(error = %msg, "internal server error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "status": 500, "error": "Internal Server Error" })),
                )
                    .into_response()
            }
        }
    }
}
