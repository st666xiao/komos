use super::{bad_request, db_error, users::claim_account};
use crate::{
    auth::{CurrentUser, UserDto},
    error::ApiError,
    state::AppState,
};
use axum::{
    Json,
    extract::{Extension, State},
    http::{HeaderMap, HeaderName, HeaderValue, header},
};
use komga_core::{AppError, AuthUser};
use serde_json::{Value, json};

pub(super) async fn claim_status(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let claimed = state.auth_repo.count_users().await? != 0;
    Ok(Json(json!({"isClaimed": claimed})))
}

pub(super) async fn claim(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<UserDto>, ApiError> {
    let header = |name| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| bad_request("Missing or invalid claim header"))
    };
    Ok(Json(
        claim_account(
            &state,
            header("x-komga-email")?,
            header("x-komga-password")?,
        )
        .await?,
    ))
}

pub(super) async fn global_settings(
    State(state): State<AppState>,
    current: Result<CurrentUser, ApiError>,
) -> Result<([(HeaderName, HeaderValue); 1], Json<Value>), ApiError> {
    let authenticated = match current {
        Ok(_) => true,
        Err(ApiError(AppError::Unauthorized(_) | AppError::CaptchaChallenge { .. })) => false,
        Err(error) => return Err(error),
    };
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT key,value,allow_unauthorized FROM global_pref WHERE allow_unauthorized OR ?",
    )
    .bind(authenticated)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let settings = rows
        .into_iter()
        .map(|(key, value, public)| (key, json!({"value":value,"allowUnauthorized":public})))
        .collect();
    Ok((
        [(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        )],
        Json(Value::Object(settings)),
    ))
}

pub(super) async fn user_settings(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Value>, ApiError> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key,value FROM user_pref WHERE user_id=?")
            .bind(user.id)
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;
    Ok(Json(Value::Object(
        rows.into_iter()
            .map(|(key, value)| (key, json!({"value":value})))
            .collect(),
    )))
}
