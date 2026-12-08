use super::{bad_request, missing, users::body};
use crate::{
    auth::{CurrentUser, sha512_hex},
    error::ApiError,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use komga_db::ApiKeyRecord;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Deserialize)]
pub(super) struct NewApiKey {
    comment: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApiKeyDto {
    id: String,
    user_id: String,
    key: String,
    comment: String,
    created_date: String,
    last_modified_date: String,
}

impl ApiKeyDto {
    fn new(record: ApiKeyRecord, key: String) -> Self {
        Self {
            id: record.id,
            user_id: record.user_id,
            key,
            comment: record.comment,
            last_modified_date: record.created_at.clone(),
            created_date: record.created_at,
        }
    }
}

pub(super) async fn list(
    State(state): State<AppState>,
    CurrentUser { user, .. }: CurrentUser,
) -> Result<Json<Vec<ApiKeyDto>>, ApiError> {
    let keys = state.auth_repo.list_api_keys(&user.id).await?;
    Ok(Json(
        keys.into_iter()
            .map(|key| ApiKeyDto::new(key, "******".into()))
            .collect(),
    ))
}

pub(super) async fn create(
    State(state): State<AppState>,
    CurrentUser { user, .. }: CurrentUser,
    payload: Result<Json<NewApiKey>, JsonRejection>,
) -> Result<Response, ApiError> {
    let request = body(payload)?;
    let comment = request.comment.trim();
    if comment.is_empty() {
        return Err(bad_request("Comment must not be blank"));
    }
    for _ in 0..10 {
        let mut bytes = [0_u8; 16];
        rand::rng().fill_bytes(&mut bytes);
        // UUID v4 and the RFC 4122 variant, serialized without dashes.
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let key = hex::encode(bytes);
        let record = state
            .auth_repo
            .create_api_key(&state.tsid.next_id(), &user.id, &sha512_hex(&key), comment)
            .await?;
        if let Some(record) = record {
            return Ok(Json(ApiKeyDto::new(record, key)).into_response());
        }
    }
    Ok((
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "status": 503, "error": "Service Unavailable", "message": "Failed to generate API key"
        })),
    )
        .into_response())
}

pub(super) async fn delete(
    State(state): State<AppState>,
    CurrentUser { user, .. }: CurrentUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !state.auth_repo.delete_api_key(&user.id, &id).await? {
        return Err(missing());
    }
    Ok(StatusCode::NO_CONTENT)
}
