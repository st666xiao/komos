use super::{bad_request, db_error, users::body};
use crate::{
    auth::CurrentUser,
    error::ApiError,
    m5_personal::{APPEARANCE_PREFERENCE, validate_appearance_json_str},
    state::AppState,
};
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const RR_APPEARANCE_KEY: &str = "rr.appearance";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GlobalSetting {
    value: String,
    #[serde(default)]
    allow_unauthorized: bool,
}

#[derive(Deserialize)]
pub(super) struct UserSetting {
    value: String,
}

fn valid_key(key: &str) -> bool {
    let Some(first) = key.bytes().next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    key.split('.').all(|segment| {
        let bytes = segment.as_bytes();
        bytes.first().copied().is_some_and(alphanumeric)
            && bytes.last().copied().is_some_and(alphanumeric)
            && segment
                .bytes()
                .all(|byte| alphanumeric(byte) || matches!(byte, b'_' | b'-'))
    })
}

fn check_keys<'a>(keys: impl IntoIterator<Item = &'a String>) -> Result<(), ApiError> {
    if keys.into_iter().any(|key| !valid_key(key)) {
        return Err(bad_request("Invalid client setting key"));
    }
    Ok(())
}

fn check_value(value: &str) -> Result<(), ApiError> {
    if value.trim().is_empty() {
        return Err(bad_request("Client setting values must not be blank"));
    }
    Ok(())
}

pub(super) async fn save_global(
    State(state): State<AppState>,
    current: CurrentUser,
    payload: Result<Json<BTreeMap<String, GlobalSetting>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let settings = body(payload)?;
    check_keys(settings.keys())?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    for (key, setting) in settings {
        check_value(&setting.value)?;
        if key == RR_APPEARANCE_KEY {
            validate_appearance_json_str(&setting.value)?;
            sqlx::query(
                "INSERT INTO global_pref(key,value,allow_unauthorized) VALUES (?,?,1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, allow_unauthorized=1",
            )
            .bind(key)
            .bind(setting.value)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        } else {
            sqlx::query(
                "INSERT INTO global_pref(key,value,allow_unauthorized) VALUES (?,?,?)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            )
            .bind(key)
            .bind(setting.value)
            .bind(setting.allow_unauthorized)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn save_user(
    State(state): State<AppState>,
    CurrentUser { user, .. }: CurrentUser,
    payload: Result<Json<BTreeMap<String, UserSetting>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let settings = body(payload)?;
    check_keys(settings.keys())?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    for (key, setting) in settings {
        check_value(&setting.value)?;
        if key == APPEARANCE_PREFERENCE {
            validate_appearance_json_str(&setting.value)?;
        }
        sqlx::query(
            "INSERT INTO user_pref(user_id,key,value) VALUES (?,?,?)
             ON CONFLICT(user_id,key) DO UPDATE SET value=excluded.value",
        )
        .bind(&user.id)
        .bind(key)
        .bind(setting.value)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn delete_global(
    State(state): State<AppState>,
    current: CurrentUser,
    payload: Result<Json<BTreeSet<String>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    remove(&state, None, body(payload)?).await
}

pub(super) async fn delete_user(
    State(state): State<AppState>,
    CurrentUser { user, .. }: CurrentUser,
    payload: Result<Json<BTreeSet<String>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    remove(&state, Some(&user.id), body(payload)?).await
}

async fn remove(
    state: &AppState,
    user_id: Option<&str>,
    keys: BTreeSet<String>,
) -> Result<StatusCode, ApiError> {
    check_keys(&keys)?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    for key in keys {
        let query = if let Some(user_id) = user_id {
            sqlx::query("DELETE FROM user_pref WHERE user_id=? AND key=?").bind(user_id)
        } else {
            sqlx::query("DELETE FROM global_pref WHERE key=?")
        };
        query.bind(key).execute(&mut *tx).await.map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}
