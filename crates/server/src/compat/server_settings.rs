use super::{admin_json, bad_request, db_error, group_thumbnails, multipart};
use crate::auth::remember_me;
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
    routing::get,
};
use komga_core::events::{Change, Event};
use komga_db::custom_thumbnail::CustomThumbnail;
use komga_jobs::Claim;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::SqliteConnection;
use std::collections::{BTreeSet, HashMap};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/settings", get(get_settings).patch(update))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ThumbnailSize {
    Default,
    Medium,
    Large,
    Xlarge,
}

impl ThumbnailSize {
    fn name(self) -> &'static str {
        match self {
            Self::Default => "DEFAULT",
            Self::Medium => "MEDIUM",
            Self::Large => "LARGE",
            Self::Xlarge => "XLARGE",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    delete_empty_collections: Option<bool>,
    delete_empty_read_lists: Option<bool>,
    remember_me_duration_days: Option<i64>,
    renew_remember_me_key: Option<bool>,
    thumbnail_size: Option<ThumbnailSize>,
    task_pool_size: Option<i32>,
    server_port: Option<u16>,
    server_context_path: Option<String>,
    kobo_proxy: Option<bool>,
    kobo_port: Option<u16>,
    kepubify_path: Option<String>,
    next_ui_as_default: Option<bool>,
}

fn value_sources<T: serde::Serialize>(
    configured: Option<T>,
    database: Option<T>,
    effective: Option<T>,
) -> Value {
    json!({"configurationSource":configured,"databaseSource":database,"effectiveValue":effective})
}

async fn get_settings(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    if !current.user.is_admin() {
        return Ok(Json(
            json!({"maxUploadFileSizeBytes":multipart::FILE_LIMIT}),
        ));
    }
    let settings: HashMap<String, String> =
        sqlx::query_as("SELECT key,value FROM server_setting WHERE key<>'REMEMBER_ME_KEY'")
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?
            .into_iter()
            .collect();
    let text = |key| settings.get(key).map(String::as_str);
    let number = |key| text(key).and_then(|s| s.parse::<i64>().ok());
    let enabled = |key| text(key).is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1");
    let configured_port = state
        .config
        .server
        .bind_addr
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<i64>().ok());
    let actual_port = state.listener_port.map(i64::from).or(configured_port);
    let kepubify_path = text("KEPUBIFY_PATH");
    let configured_kepubify = state
        .config
        .kobo
        .kepubify_path
        .as_deref()
        .and_then(std::path::Path::to_str);
    let mut item = json!({
        "deleteEmptyCollections":enabled("DELETE_EMPTY_COLLECTIONS"),
        "deleteEmptyReadLists":enabled("DELETE_EMPTY_READLISTS"),
        "rememberMeDurationDays":remember_me::duration_days(number("REMEMBER_ME_DURATION")),
        "thumbnailSize":text("THUMBNAIL_SIZE").unwrap_or("DEFAULT"),
        "taskPoolSize":number("TASK_POOL_SIZE").unwrap_or(1),
        "serverPort":value_sources(configured_port,number("SERVER_PORT"),actual_port),
        "serverContextPath":value_sources(None,text("SERVER_CONTEXT_PATH"),Some("")),
        "koboProxy":enabled("KOBO_PROXY"),
        "kepubifyPath":value_sources(configured_kepubify,kepubify_path,configured_kepubify.or_else(|| kepubify_path.filter(|path| !path.trim().is_empty()))),
        "maxUploadFileSizeBytes":multipart::FILE_LIMIT,
        "nextUiAsDefault":enabled("NEXTUI_AS_DEFAULT"),
        "allowFileWrites":state.config.storage.allow_file_writes,
    });
    if let Some(port) = number("KOBO_PORT") {
        item["koboPort"] = json!(port);
    }
    Ok(Json(item))
}

fn valid_context_path(path: &str) -> bool {
    path.starts_with('/')
        && path
            .bytes()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/_-".contains(&c))
}

async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let Json(fields) = admin_json(body)?;
    let server_port_set = fields.contains_key("serverPort");
    let server_context_path_set = fields.contains_key("serverContextPath");
    let kobo_port_set = fields.contains_key("koboPort");
    let kepubify_path_set = fields.contains_key("kepubifyPath");
    let patch: SettingsPatch = serde_json::from_value(Value::Object(fields))
        .map_err(|_| bad_request("Invalid server settings"))?;
    if patch
        .remember_me_duration_days
        .is_some_and(|days| !(1..=remember_me::MAX_DAYS).contains(&days))
        || patch.task_pool_size.is_some_and(|size| size <= 0)
        || patch.server_port == Some(0)
        || patch.kobo_port == Some(0)
        || patch
            .server_context_path
            .as_deref()
            .is_some_and(|path| !valid_context_path(path))
    {
        return Err(bad_request("Invalid server settings"));
    }
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    for (key, value) in [
        (
            "DELETE_EMPTY_COLLECTIONS",
            patch.delete_empty_collections.map(|v| v.to_string()),
        ),
        (
            "DELETE_EMPTY_READLISTS",
            patch.delete_empty_read_lists.map(|v| v.to_string()),
        ),
        (
            "REMEMBER_ME_DURATION",
            patch.remember_me_duration_days.map(|v| v.to_string()),
        ),
        (
            "THUMBNAIL_SIZE",
            patch.thumbnail_size.map(|v| v.name().to_owned()),
        ),
        (
            "TASK_POOL_SIZE",
            patch.task_pool_size.map(|v| v.to_string()),
        ),
        ("KOBO_PROXY", patch.kobo_proxy.map(|v| v.to_string())),
        (
            "NEXTUI_AS_DEFAULT",
            patch.next_ui_as_default.map(|v| v.to_string()),
        ),
    ] {
        if let Some(value) = value {
            save(&mut tx, key, Some(value)).await?;
        }
    }
    for (set, key, value) in [
        (
            server_port_set,
            "SERVER_PORT",
            patch.server_port.map(|v| v.to_string()),
        ),
        (
            server_context_path_set,
            "SERVER_CONTEXT_PATH",
            patch.server_context_path,
        ),
        (
            kobo_port_set,
            "KOBO_PORT",
            patch.kobo_port.map(|v| v.to_string()),
        ),
        (kepubify_path_set, "KEPUBIFY_PATH", patch.kepubify_path),
    ] {
        if set {
            save(&mut tx, key, value).await?;
        }
    }
    if patch.renew_remember_me_key == Some(true) {
        let key = remember_me::generate_key();
        save(&mut tx, "REMEMBER_ME_KEY", Some(key)).await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn save(db: &mut SqliteConnection, key: &str, value: Option<String>) -> Result<(), ApiError> {
    if let Some(value) = value {
        sqlx::query(
            "INSERT INTO server_setting(key,value) VALUES (?,?)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(db)
        .await
        .map_err(db_error)?;
    } else {
        sqlx::query("DELETE FROM server_setting WHERE key=?")
            .bind(key)
            .execute(db)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

pub(super) async fn mark_announcements_read(
    State(state): State<AppState>,
    current: CurrentUser,
    body: Result<Json<BTreeSet<String>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let Json(ids) = admin_json(body)?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    for id in ids {
        sqlx::query(
            "INSERT OR IGNORE INTO announcements_read(user_id,announcement_id) VALUES (?,?)",
        )
        .bind(&current.user.id)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn cleanup_empty_groups(
    state: &AppState,
    claim: &Claim,
    library_id: &str,
) -> anyhow::Result<()> {
    let mut tx = state.pools.writer.begin().await?;
    claim.guard(&mut tx).await?;
    let settings: Vec<String> = sqlx::query_scalar(
        "SELECT key FROM server_setting
         WHERE key IN ('DELETE_EMPTY_COLLECTIONS','DELETE_EMPTY_READLISTS') AND lower(value) IN ('true','1')
           AND EXISTS(SELECT 1 FROM library WHERE id=? AND unavailable_at IS NULL)",
    ).bind(library_id).fetch_all(&mut *tx).await?;
    let mut thumbnails = Vec::new();
    let mut events = Vec::new();
    for (setting, kind, members, owner) in [
        (
            "DELETE_EMPTY_COLLECTIONS",
            "collection",
            "collection_series",
            "collection_id",
        ),
        (
            "DELETE_EMPTY_READLISTS",
            "readlist",
            "readlist_book",
            "readlist_id",
        ),
    ] {
        if !settings.iter().any(|key| key == setting) {
            continue;
        }
        let empty = format!("NOT EXISTS(SELECT 1 FROM {members} WHERE {owner}={kind}.id)");
        thumbnails.extend(
            sqlx::query_as::<_, CustomThumbnail>(&format!(
                "DELETE FROM custom_thumbnail WHERE owner_kind=? AND owner_id IN
             (SELECT id FROM {kind} WHERE {empty}) RETURNING *",
            ))
            .bind(kind)
            .fetch_all(&mut *tx)
            .await?,
        );
        let deleted: Vec<String> =
            sqlx::query_scalar(&format!("DELETE FROM {kind} WHERE {empty} RETURNING id"))
                .fetch_all(&mut *tx)
                .await?;
        events.extend(
            deleted
                .iter()
                .map(|id| Event::group(Change::Deleted, kind == "collection", id, &[])),
        );
    }
    events.extend(thumbnails.iter().map(|thumbnail| {
        Event::group_thumbnail(
            thumbnail.owner_kind == "collection",
            &thumbnail.owner_id,
            thumbnail.selected,
            true,
        )
    }));
    group_thumbnails::commit_and_remove(state, tx, thumbnails, events)
        .await
        .map_err(|error| error.0.into())
}
