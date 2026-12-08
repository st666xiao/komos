use crate::{
    compat::{
        bad_request,
        catalog::{self, Kind},
        db_error, json_error, missing,
    },
    error::ApiError,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    routing::{get, patch},
};
use komga_core::{AppError, AuthUser};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::HashSet;

const PREFERENCE_PREFIX: &str = "epub.annotations.";
const MAX_ENTRIES: i64 = 5_000;
const MAX_ENTRY_BYTES: usize = 16 * 1024;
const MAX_LEGACY_NOTES: usize = 50;
const COLORS: [&str; 4] = ["red", "gold", "green", "blue"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/books/{id}/annotations", get(list).post(create))
        .route(
            "/api/rr/v1/books/{id}/annotations/{annotation}",
            patch(update).delete(remove),
        )
}

/// The entry id, if this value is an entry the reader can show.
fn entry_id(value: &Value) -> Option<&str> {
    let kind = value["kind"].as_str();
    let known = matches!(kind, Some("bookmark" | "highlight"))
        || matches!(value["k"].as_str(), Some("b" | "h"));
    value["locator"]["href"].as_str()?;
    value["id"].as_str().filter(|id| known && !id.is_empty())
}

fn note_of(value: &Value) -> &str {
    value["note"].as_str().unwrap_or_default()
}

fn check_size(data: &str) -> Result<(), ApiError> {
    if data.len() > MAX_ENTRY_BYTES {
        return Err(bad_request("annotation is too large"));
    }
    Ok(())
}

async fn check_count(
    connection: &mut SqliteConnection,
    user: &str,
    book: &str,
) -> Result<(), ApiError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM epub_annotation WHERE user_id=?1 AND book_id=?2 AND deleted=0",
    )
    .bind(user)
    .bind(book)
    .fetch_one(connection)
    .await
    .map_err(db_error)?;
    if count > MAX_ENTRIES {
        return Err(bad_request("too many annotations in this book"));
    }
    Ok(())
}

/// The book named by an old annotation preference key, when the user may see that book.
pub(super) async fn legacy_book(
    state: &AppState,
    user: &AuthUser,
    key: &str,
) -> Result<Option<String>, ApiError> {
    let Some(book) = key.strip_prefix(PREFERENCE_PREFIX) else {
        return Ok(None);
    };
    match catalog::require(state, user, Kind::Book, book).await {
        Ok(()) => Ok(Some(book.to_owned())),
        Err(ApiError(AppError::Forbidden(_) | AppError::NotFound(_))) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Merges entries written in the old whole-list format. Never removes a row: an old client's
/// list may be stale or truncated, so a missing entry does not mean a deleted one. A note
/// replaces the stored one only when no old client has written it before; repeating a known
/// note is a stale resave. Returns the entries that cannot be stored as rows.
async fn merge_legacy(
    connection: &mut SqliteConnection,
    user: &str,
    book: &str,
    items: Vec<Value>,
) -> Result<Vec<Value>, ApiError> {
    let mut leftover = Vec::new();
    let mut used = HashSet::new();
    for mut item in items {
        let Some(original) = entry_id(&item).map(str::to_owned) else {
            leftover.push(item);
            continue;
        };
        // Two entries sharing an id in one list are both kept.
        let mut id = original.clone();
        let mut copy = 1;
        while !used.insert(id.clone()) {
            copy += 1;
            id = format!("{original}~{copy}");
        }
        if id != original {
            item["id"] = Value::String(id.clone());
        }
        let note = note_of(&item).to_owned();
        let row: Option<(String, Option<String>, bool)> = sqlx::query_as(
            "SELECT data,legacy_notes,deleted FROM epub_annotation
             WHERE user_id=?1 AND book_id=?2 AND id=?3",
        )
        .bind(user)
        .bind(book)
        .bind(&id)
        .fetch_optional(&mut *connection)
        .await
        .map_err(db_error)?;
        let Some((data, notes, deleted)) = row else {
            sqlx::query(
                "INSERT INTO epub_annotation(user_id,book_id,id,data,legacy_notes)
                 VALUES(?1,?2,?3,?4,?5)",
            )
            .bind(user)
            .bind(book)
            .bind(&id)
            .bind(item.to_string())
            .bind(json!([note]).to_string())
            .execute(&mut *connection)
            .await
            .map_err(db_error)?;
            continue;
        };
        let mut notes: Vec<String> = match notes {
            Some(notes) => serde_json::from_str(&notes).map_err(json_error)?,
            None => Vec::new(),
        };
        if notes.contains(&note) || (notes.is_empty() && note.is_empty()) {
            continue;
        }
        let data = if deleted {
            item
        } else {
            let mut data: Value = serde_json::from_str(&data).map_err(json_error)?;
            data["note"] = Value::String(note.clone());
            data
        };
        notes.push(note);
        if notes.len() > MAX_LEGACY_NOTES {
            notes.remove(0);
        }
        sqlx::query(
            "UPDATE epub_annotation SET data=?4,legacy_notes=?5,deleted=0,
                 updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE user_id=?1 AND book_id=?2 AND id=?3",
        )
        .bind(user)
        .bind(book)
        .bind(&id)
        .bind(data.to_string())
        .bind(json!(notes).to_string())
        .execute(&mut *connection)
        .await
        .map_err(db_error)?;
    }
    Ok(leftover)
}

async fn legacy_items(
    connection: &mut SqliteConnection,
    user: &str,
    book: &str,
) -> Result<Vec<Value>, ApiError> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM user_pref WHERE user_id=?1 AND key=?2")
            .bind(user)
            .bind(format!("{PREFERENCE_PREFIX}{book}"))
            .fetch_optional(connection)
            .await
            .map_err(db_error)?;
    Ok(raw
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default())
}

/// Moves an old preference into rows in the caller's transaction. The preference goes away
/// together with the inserts; entries that cannot become rows stay in it.
pub(crate) async fn migrate_in(
    connection: &mut SqliteConnection,
    user: &str,
    book: &str,
) -> Result<(), ApiError> {
    let items = legacy_items(&mut *connection, user, book).await?;
    if !items.iter().any(|item| entry_id(item).is_some()) {
        return Ok(());
    }
    let leftover = merge_legacy(connection, user, book, items).await?;
    let key = format!("{PREFERENCE_PREFIX}{book}");
    let query = if leftover.is_empty() {
        sqlx::query("DELETE FROM user_pref WHERE user_id=?1 AND key=?2")
            .bind(user)
            .bind(key)
    } else {
        sqlx::query("UPDATE user_pref SET value=?3 WHERE user_id=?1 AND key=?2")
            .bind(user)
            .bind(key)
            .bind(Value::Array(leftover).to_string())
    };
    query.execute(connection).await.map_err(db_error)?;
    Ok(())
}

/// A write of the old preference by a client that predates the table. `null` (the old client
/// emptied its list) removes nothing, for the reason given at `merge_legacy`.
pub(super) async fn write_legacy(
    connection: &mut SqliteConnection,
    user: &str,
    book: &str,
    value: Value,
) -> Result<(), ApiError> {
    migrate_in(&mut *connection, user, book).await?;
    let items = match value {
        Value::Null => return Ok(()),
        Value::Array(items) => items,
        _ => return Err(bad_request("annotations must be an array")),
    };
    if !merge_legacy(&mut *connection, user, book, items)
        .await?
        .is_empty()
    {
        return Err(bad_request("invalid annotation"));
    }
    check_count(connection, user, book).await
}

async fn open(state: &AppState, user: &AuthUser, book: &str) -> Result<(), ApiError> {
    catalog::require(state, user, Kind::Book, book).await?;
    let mut reader = state.pools.reader.acquire().await.map_err(db_error)?;
    let items = legacy_items(&mut reader, &user.id, book).await?;
    drop(reader);
    if items.iter().any(|item| entry_id(item).is_some()) {
        let mut tx = state
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        migrate_in(&mut tx, &user.id, book).await?;
        tx.commit().await.map_err(db_error)?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Page {
    after: Option<String>,
    limit: Option<u16>,
}

async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Value>>, ApiError> {
    open(&state, &user, &id).await?;
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT data FROM epub_annotation
         WHERE user_id=?1 AND book_id=?2 AND deleted=0 AND id>?3 ORDER BY id LIMIT ?4",
    )
    .bind(&user.id)
    .bind(&id)
    .bind(page.after.unwrap_or_default())
    .bind(i64::from(page.limit.unwrap_or(500).clamp(1, 500)))
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let entries = rows
        .iter()
        .map(|row| serde_json::from_str(row))
        .collect::<Result<Vec<Value>, _>>()
        .map_err(json_error)?;
    Ok(Json(entries))
}

/// Creating is repeatable: sending the same entry again returns it with 200.
async fn create(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(entry): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    open(&state, &user, &id).await?;
    let Some(entry_id) = entry_id(&entry) else {
        return Err(bad_request("invalid annotation"));
    };
    let valid_text = |name: &str| entry.get(name).is_none_or(Value::is_string);
    let valid_color = entry
        .get("color")
        .is_none_or(|color| color.as_str().is_some_and(|color| COLORS.contains(&color)));
    if entry_id.len() > 128
        || entry_id.chars().any(char::is_control)
        || !valid_color
        || !["quote", "note", "chapterTitle"]
            .into_iter()
            .all(valid_text)
    {
        return Err(bad_request("invalid annotation"));
    }
    let data = entry.to_string();
    check_size(&data)?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT data FROM epub_annotation
         WHERE user_id=?1 AND book_id=?2 AND id=?3 AND deleted=0",
    )
    .bind(&user.id)
    .bind(&id)
    .bind(entry_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(stored) = stored {
        if stored == data {
            return Ok((StatusCode::OK, Json(entry)));
        }
        return Err(AppError::Conflict("annotation already exists".into()).into());
    }
    sqlx::query(
        "INSERT INTO epub_annotation(user_id,book_id,id,data) VALUES(?1,?2,?3,?4)
         ON CONFLICT(user_id,book_id,id) DO UPDATE SET
             data=excluded.data,deleted=0,updated_at=excluded.updated_at",
    )
    .bind(&user.id)
    .bind(&id)
    .bind(entry_id)
    .bind(data)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    check_count(&mut tx, &user.id, &id).await?;
    tx.commit().await.map_err(db_error)?;
    Ok((StatusCode::CREATED, Json(entry)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnnotationPatch {
    note: Option<String>,
    color: Option<String>,
}

async fn update(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, annotation)): Path<(String, String)>,
    Json(changes): Json<AnnotationPatch>,
) -> Result<Json<Value>, ApiError> {
    open(&state, &user, &id).await?;
    if changes
        .color
        .as_deref()
        .is_some_and(|color| !COLORS.contains(&color))
    {
        return Err(bad_request("invalid annotation"));
    }
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT data FROM epub_annotation
         WHERE user_id=?1 AND book_id=?2 AND id=?3 AND deleted=0",
    )
    .bind(&user.id)
    .bind(&id)
    .bind(&annotation)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut entry: Value =
        serde_json::from_str(&stored.ok_or_else(missing)?).map_err(json_error)?;
    if let Some(note) = changes.note {
        entry["note"] = Value::String(note);
    }
    if let Some(color) = changes.color {
        entry["color"] = Value::String(color);
    }
    let data = entry.to_string();
    check_size(&data)?;
    sqlx::query(
        "UPDATE epub_annotation SET data=?4,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE user_id=?1 AND book_id=?2 AND id=?3 AND data<>?4",
    )
    .bind(&user.id)
    .bind(&id)
    .bind(&annotation)
    .bind(data)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(entry))
}

async fn remove(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, annotation)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    open(&state, &user, &id).await?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    for sql in [
        "DELETE FROM epub_annotation
         WHERE user_id=?1 AND book_id=?2 AND id=?3 AND legacy_notes IS NULL",
        "UPDATE epub_annotation SET data='{}',deleted=1,
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE user_id=?1 AND book_id=?2 AND id=?3 AND deleted=0",
    ] {
        sqlx::query(sql)
            .bind(&user.id)
            .bind(&id)
            .bind(&annotation)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}
