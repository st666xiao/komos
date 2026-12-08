use super::{bad_request, db_error, missing, users::body};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use komga_core::{
    AppError,
    events::{Change, Event},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;
use std::collections::HashSet;

/// Reading-list version, on the detail response and on a guarded PATCH response.
pub(super) const VERSION_HEADER: &str = "x-rr-version";
/// Optional PATCH precondition: the version the editor last saw.
const IF_VERSION_HEADER: &str = "x-rr-if-version";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupKind {
    Collection,
    Readlist,
}

impl GroupKind {
    pub(super) fn table(self) -> &'static str {
        match self {
            Self::Collection => "collection",
            Self::Readlist => "readlist",
        }
    }

    fn member_columns(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Collection => (
                "collection_series",
                "collection_id",
                "series_id",
                "series_count",
            ),
            Self::Readlist => ("readlist_book", "readlist_id", "book_id", "book_count"),
        }
    }

    fn duplicate_name(self) -> &'static str {
        match self {
            Self::Collection => "Collection name already exists",
            Self::Readlist => "Read list name already exists",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CollectionCreation {
    name: String,
    #[serde(default)]
    ordered: bool,
    series_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReadlistCreation {
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default = "default_ordered")]
    ordered: bool,
    book_ids: Vec<String>,
}

fn default_ordered() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GroupPatch {
    name: Option<String>,
    summary: Option<String>,
    ordered: Option<bool>,
    series_ids: Option<Vec<String>>,
    book_ids: Option<Vec<String>>,
}

pub(super) async fn create_collection(
    State(state): State<AppState>,
    current: CurrentUser,
    input: Result<Json<CollectionCreation>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    let data = body(input)?;
    create(
        &state,
        GroupKind::Collection,
        &data.name,
        "",
        data.ordered,
        &data.series_ids,
    )
    .await
}

pub(super) async fn create_readlist(
    State(state): State<AppState>,
    current: CurrentUser,
    input: Result<Json<ReadlistCreation>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    let data = body(input)?;
    create(
        &state,
        GroupKind::Readlist,
        &data.name,
        &data.summary,
        data.ordered,
        &data.book_ids,
    )
    .await
}

async fn create(
    state: &AppState,
    kind: GroupKind,
    name: &str,
    summary: &str,
    ordered: bool,
    members: &[String],
) -> Result<Json<Value>, ApiError> {
    validate(Some(name), Some(members))?;
    let id = state.tsid.next_id();
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    check_name(&mut tx, kind, name, &id).await?;
    let stmt = match kind {
        GroupKind::Collection => {
            "INSERT INTO collection (id,name,ordered,series_count)
            VALUES (?1,?2,?3,?4)"
        }
        GroupKind::Readlist => {
            "INSERT INTO readlist (id,name,ordered,book_count,summary)
            VALUES (?1,?2,?3,?4,?5)"
        }
    };
    let stmt = format!("{stmt} RETURNING strftime('%Y-%m-%dT%H:%M:%SZ',created_at)");
    let query = sqlx::query_scalar::<_, String>(&stmt)
        .bind(&id)
        .bind(name)
        .bind(ordered)
        .bind(members.len() as i64);
    let query = if kind == GroupKind::Readlist {
        query.bind(summary)
    } else {
        query
    };
    let stamp = query.fetch_one(&mut *tx).await.map_err(db_error)?;
    insert_members(&mut tx, kind, &id, members).await?;
    tx.commit().await.map_err(db_error)?;
    state.events.publish(Event::group(
        Change::Added,
        kind == GroupKind::Collection,
        &id,
        members,
    ));
    let mut dto = json!({"id": id, "name": name, "ordered": ordered, "createdDate": stamp,
        "lastModifiedDate": stamp, "filtered": false});
    match kind {
        GroupKind::Collection => dto["seriesIds"] = json!(members),
        GroupKind::Readlist => {
            dto["bookIds"] = json!(members);
            dto["summary"] = json!(summary);
        }
    }
    Ok(Json(dto))
}

pub(super) async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<GroupKind>,
    Path(id): Path<String>,
    headers: HeaderMap,
    input: Result<Json<GroupPatch>, JsonRejection>,
) -> Result<Response, ApiError> {
    current.require_admin()?;
    let data = body(input)?;
    let members = match kind {
        GroupKind::Collection => data.series_ids,
        GroupKind::Readlist => data.book_ids,
    };
    validate(data.name.as_deref(), members.as_deref())?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let existing = owner_name(&mut tx, kind, &id).await?;
    let expected = headers
        .get(IF_VERSION_HEADER)
        .filter(|_| kind == GroupKind::Readlist);
    if let Some(expected) = expected {
        let current = readlist_version(&mut tx, &id).await?.ok_or_else(missing)?;
        if expected.as_bytes() != current.as_bytes() {
            return Err(AppError::Conflict("Read list was changed elsewhere".into()).into());
        }
    }
    if let Some(name) = &data.name
        && !existing.eq_ignore_ascii_case(name)
    {
        check_name(&mut tx, kind, name, &id).await?;
    }
    let (member_table, owner_column, _, count_column) = kind.member_columns();
    let table = kind.table();
    let summary = if kind == GroupKind::Readlist {
        ",summary=coalesce(?4,summary)"
    } else {
        ""
    };
    let stmt = format!(
        "UPDATE {table} SET name=coalesce(?2,name),ordered=coalesce(?3,ordered),
        {count_column}=(SELECT count(*) FROM {member_table} WHERE {owner_column}=?1),
        updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'){summary} WHERE id=?1"
    );
    if let Some(members) = members {
        sqlx::query(&format!(
            "DELETE FROM {member_table} WHERE {owner_column}=?"
        ))
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        insert_members(&mut tx, kind, &id, &members).await?;
    }
    let query = sqlx::query(&stmt)
        .bind(&id)
        .bind(&data.name)
        .bind(data.ordered);
    let query = if kind == GroupKind::Readlist {
        query.bind(data.summary)
    } else {
        query
    };
    query.execute(&mut *tx).await.map_err(db_error)?;
    let collection = kind == GroupKind::Collection;
    let members = komga_metadata::group_members(&mut tx, collection, &id)
        .await
        .map_err(db_error)?;
    // A guarded editor may save again, so hand it the version it just wrote.
    let version = match expected {
        Some(_) => readlist_version(&mut tx, &id).await?,
        None => None,
    };
    tx.commit().await.map_err(db_error)?;
    state
        .events
        .publish(Event::group(Change::Changed, collection, &id, &members));
    Ok(match version {
        Some(version) => (StatusCode::NO_CONTENT, [(VERSION_HEADER, version)]).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

/// Digest of everything a PATCH can replace. Not `updated_at`: the API exposes it in whole
/// seconds, and removing a deleted book leaves it alone.
pub(super) async fn readlist_version(
    db: &mut SqliteConnection,
    id: &str,
) -> Result<Option<String>, ApiError> {
    let content = sqlx::query_scalar::<_, String>(
        "SELECT json_array(name,summary,ordered,(SELECT json_group_array(book_id) FROM
        (SELECT book_id FROM readlist_book WHERE readlist_id=?1 ORDER BY position,book_id)))
        FROM readlist WHERE id=?1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_error)?;
    Ok(content.map(|content| hex::encode(Sha256::digest(content))))
}

pub(super) async fn delete(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<GroupKind>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    owner_name(&mut tx, kind, &id).await?;
    let collection = kind == GroupKind::Collection;
    let members = komga_metadata::group_members(&mut tx, collection, &id)
        .await
        .map_err(db_error)?;
    let thumbnails = super::group_thumbnails::remove_owner(&mut tx, kind, &id).await?;
    sqlx::query(&format!("DELETE FROM {} WHERE id=?", kind.table()))
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut events: Vec<_> = thumbnails
        .iter()
        .map(|thumbnail| Event::group_thumbnail(collection, &id, thumbnail.selected, true))
        .collect();
    events.push(Event::group(Change::Deleted, collection, &id, &members));
    super::group_thumbnails::commit_and_remove(&state, tx, thumbnails, events).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn owner_name(
    db: &mut SqliteConnection,
    kind: GroupKind,
    id: &str,
) -> Result<String, ApiError> {
    sqlx::query_scalar::<_, String>(&format!("SELECT name FROM {} WHERE id=?", kind.table()))
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)
}

fn validate(name: Option<&str>, members: Option<&[String]>) -> Result<(), ApiError> {
    if name.is_some_and(|name| name.trim().is_empty()) {
        return Err(bad_request("Name must not be blank"));
    }
    if let Some(members) = members
        && (members.is_empty() || members.iter().collect::<HashSet<_>>().len() != members.len())
    {
        return Err(bad_request("Members must be nonempty and unique"));
    }
    Ok(())
}

async fn check_name(
    db: &mut SqliteConnection,
    kind: GroupKind,
    name: &str,
    id: &str,
) -> Result<(), ApiError> {
    let taken = sqlx::query_scalar::<_, bool>(&format!(
        "SELECT EXISTS(SELECT 1 FROM {} WHERE name=? COLLATE NOCASE AND id<>?)",
        kind.table()
    ))
    .bind(name)
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(db_error)?;
    if taken {
        return Err(bad_request(kind.duplicate_name()));
    }
    Ok(())
}

async fn insert_members(
    db: &mut SqliteConnection,
    kind: GroupKind,
    id: &str,
    members: &[String],
) -> Result<(), ApiError> {
    let (table, owner, member, _) = kind.member_columns();
    let json = serde_json::to_string(members).map_err(super::json_error)?;
    sqlx::query(&format!(
        "INSERT INTO {table} ({owner},{member},position)
        SELECT ?,value,key FROM json_each(?)"
    ))
    .bind(id)
    .bind(json)
    .execute(db)
    .await
    .map_err(db_error)?;
    Ok(())
}
