use super::{Client, SYNC_STATUS, SYNC_TOKEN, metadata, reading, token::Token};
use crate::{
    compat::{catalog, db_error},
    error::ApiError,
    state::AppState,
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
};
use chrono::{SecondsFormat, Utc};
use komga_core::AuthUser;
use serde_json::{Value, json};
use sqlx::SqliteConnection;

const ITEM_LIMIT: usize = 100;
const ON_DECK: &str = "KOMGA-ONDECK";

pub(super) async fn library(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let mut token = headers
        .get(SYNC_TOKEN)
        .and_then(|header| header.to_str().ok())
        .map(Token::decode)
        .unwrap_or_default();
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let previous = verified(
        &mut tx,
        token.last_successful_sync_point_id.as_deref(),
        client.user(),
    )
    .await?;
    let ongoing = verified(
        &mut tx,
        token.ongoing_sync_point_id.as_deref(),
        client.user(),
    )
    .await?;
    let point = if let Some(ongoing) = ongoing.filter(|id| Some(id) != previous.as_ref()) {
        prune_unavailable(&mut tx, client.user(), &ongoing).await?;
        ongoing
    } else {
        create(&state, &mut tx, &client).await?
    };
    let mut pending: Vec<Change> = sqlx::query_as(include_str!("pending.sql"))
        .bind(&point)
        .bind(previous.as_deref())
        .bind((ITEM_LIMIT + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut more = pending.len() > ITEM_LIMIT;
    pending.truncate(ITEM_LIMIT);
    let mut items = items(&mut tx, &client, &point, &pending).await?;
    acknowledge(&mut tx, &point, &pending).await?;
    if !more && client.store.is_none() {
        cleanup(&mut tx, previous.as_deref()).await?;
    }
    tx.commit().await.map_err(db_error)?;
    if !more && let Some(store) = &client.store {
        // Do not hold the SQLite writer while waiting for the store.
        if let Ok(reply) = store
            .send(
                &client,
                Method::GET,
                &uri.0,
                &headers,
                Bytes::new(),
                Some(&token.raw_kobo_sync_token),
            )
            .await
        {
            let kobo_items = match reply.json {
                None => Some(Vec::new()),
                Some(Value::Array(items)) => Some(items),
                Some(_) => None,
            };
            if let Some(kobo_items) = kobo_items {
                items.extend(kobo_items);
                if let Some(raw) = reply
                    .headers
                    .get(SYNC_TOKEN)
                    .and_then(|header| header.to_str().ok())
                {
                    token.raw_kobo_sync_token = raw.to_owned();
                }
                more = reply
                    .headers
                    .get(SYNC_STATUS)
                    .and_then(|header| header.to_str().ok())
                    .is_some_and(|status| status.eq_ignore_ascii_case("continue"));
            }
        }
        if !more {
            let mut db = state.pools.writer.acquire().await.map_err(db_error)?;
            cleanup(&mut db, previous.as_deref()).await?;
        }
    }
    if more {
        token.ongoing_sync_point_id = Some(point);
        token.last_successful_sync_point_id = previous;
    } else {
        token.ongoing_sync_point_id = None;
        token.last_successful_sync_point_id = Some(point);
    }
    let mut headers = HeaderMap::new();
    if more {
        headers.insert(
            SYNC_STATUS,
            axum::http::HeaderValue::from_static("continue"),
        );
    }
    headers.insert(
        SYNC_TOKEN,
        token
            .encode()
            .parse()
            .expect("base64 token is a header value"),
    );
    Ok((headers, Json(items)).into_response())
}

async fn cleanup(db: &mut SqliteConnection, previous: Option<&str>) -> Result<(), ApiError> {
    if let Some(id) = previous {
        sqlx::query("DELETE FROM sync_point WHERE id=?")
            .bind(id)
            .execute(db)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

async fn verified(
    db: &mut SqliteConnection,
    id: Option<&str>,
    user: &AuthUser,
) -> Result<Option<String>, ApiError> {
    let Some(id) = id else {
        return Ok(None);
    };
    sqlx::query_scalar("SELECT id FROM sync_point WHERE id=? AND user_id=?")
        .bind(id)
        .bind(&user.id)
        .fetch_optional(db)
        .await
        .map_err(db_error)
}

const VISIBLE_EPUBS: &str = "
    b.deleted_at IS NULL AND l.unavailable_at IS NULL AND
    m.status='READY' AND m.media_type='application/epub+zip' AND
    b.series_id IN (SELECT id FROM series_scope) AND ";

async fn create(
    state: &AppState,
    db: &mut SqliteConnection,
    client: &Client,
) -> Result<String, ApiError> {
    let point = state.tsid.next_id();
    let now = now();
    sqlx::query("INSERT INTO sync_point(id,user_id,api_key_id,created_date) VALUES (?,?,?,?)")
        .bind(&point)
        .bind(&client.user().id)
        .bind(&client.key.id)
        .bind(&now)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;

    let mut snapshot = catalog::scoped(client.user());
    snapshot
        .push(
            " INSERT INTO sync_point_book(
            sync_point_id,book_id,book_created_date,book_last_modified_date,
            book_file_last_modified,book_file_size,book_file_hash,book_metadata_last_modified_date,
            book_read_progress_last_modified_date,book_thumbnail_id
        ) SELECT ",
        )
        .push_bind(&point)
        .push(
            ",b.id,b.created_at,b.updated_at,b.file_last_modified,b.file_size,b.file_hash,
               bm.updated_at,r.updated_at,kt.thumbnail_id
            FROM book b JOIN book_metadata bm ON bm.book_id=b.id
            JOIN library l ON l.id=b.library_id JOIN media m ON m.book_id=b.id
            LEFT JOIN kobo_thumbnail kt ON kt.book_id=b.id
            CROSS JOIN viewer v LEFT JOIN read_progress r ON r.book_id=b.id AND r.user_id=v.id
            WHERE ",
        )
        .push(VISIBLE_EPUBS)
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .build()
        .execute(&mut *db)
        .await
        .map_err(db_error)?;

    let mut deck = catalog::scoped(client.user());
    catalog::on_deck_candidates(&mut deck, None, false, false);
    let deck: Vec<(String, String)> = deck
        .push(
            " SELECT d.book_id,d.read_at FROM deck_candidates d
          JOIN sync_point_book b ON b.book_id=d.book_id AND b.sync_point_id=",
        )
        .push_bind(&point)
        .build_query_as()
        .fetch_all(&mut *db)
        .await
        .map_err(db_error)?;
    if let Some(last) = deck.iter().map(|(_, read_at)| read_at).max() {
        sqlx::query(
            "INSERT INTO sync_point_readlist(sync_point_id,readlist_id,readlist_name,
                readlist_created_date,readlist_last_modified_date) VALUES (?,?,'On Deck',?,?)",
        )
        .bind(&point)
        .bind(ON_DECK)
        .bind(&now)
        .bind(last)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
        let books = json!(deck.iter().map(|(id, _)| id).collect::<Vec<_>>()).to_string();
        sqlx::query("INSERT INTO sync_point_readlist_book SELECT ?,?,value FROM json_each(?)")
            .bind(&point)
            .bind(ON_DECK)
            .bind(books)
            .execute(&mut *db)
            .await
            .map_err(db_error)?;
    }
    Ok(point)
}

/// Recheck access while resuming an existing page sequence.
async fn prune_unavailable(
    db: &mut SqliteConnection,
    user: &AuthUser,
    point: &str,
) -> Result<(), ApiError> {
    let mut query = catalog::scoped(user);
    query
        .push(" DELETE FROM sync_point_book WHERE sync_point_id=")
        .push_bind(point)
        .push(
            " AND NOT EXISTS (SELECT 1 FROM book b JOIN library l ON l.id=b.library_id
              JOIN media m ON m.book_id=b.id JOIN book_metadata bm ON bm.book_id=b.id
              CROSS JOIN viewer v WHERE b.id=sync_point_book.book_id AND ",
        )
        .push(VISIBLE_EPUBS)
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push(")")
        .build()
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
    sqlx::query(
        "DELETE FROM sync_point_readlist_book WHERE sync_point_id=?1 AND NOT EXISTS (
            SELECT 1 FROM sync_point_book b WHERE b.sync_point_id=?1 AND b.book_id=sync_point_readlist_book.book_id
         )",
    ).bind(point).execute(&mut *db).await.map_err(db_error)?;
    sqlx::query(
        "DELETE FROM sync_point_readlist WHERE sync_point_id=?1 AND NOT EXISTS (
            SELECT 1 FROM sync_point_readlist_book b WHERE b.sync_point_id=?1
            AND b.readlist_id=sync_point_readlist.readlist_id
         )",
    )
    .bind(point)
    .execute(db)
    .await
    .map_err(db_error)?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Change {
    kind: i64,
    id: String,
    created: String,
    modified: String,
    name: Option<String>,
}

async fn items(
    db: &mut SqliteConnection,
    client: &Client,
    point: &str,
    changes: &[Change],
) -> Result<Vec<Value>, ApiError> {
    let mut entitlements = Vec::new();
    let mut changed_metadata = Vec::new();
    let mut removed = Vec::new();
    let mut states = Vec::new();
    let mut tags = Vec::new();
    let now = now();
    for change in changes {
        let id = &change.id;
        match change.kind {
            0 | 1 => {
                let book = metadata::book(db, client, id).await?;
                let saved = reading::saved(db, id, &client.user().id).await?;
                let state = saved
                    .clone()
                    .unwrap_or_else(|| metadata::empty_reading_state(id, &change.created));
                entitlements.push(json!({"NewEntitlement": {
                    "BookEntitlement": entitlement(change, &now, false),
                    "BookMetadata": book,
                    "ReadingState": state,
                }}));
                if change.kind == 1 {
                    changed_metadata.push(json!({"ChangedProductMetadata": book}));
                    if let Some(saved) = saved {
                        states.push(json!({"ChangedReadingState": {"ReadingState": saved}}));
                    }
                }
            }
            2 => removed.push(json!({"ChangedEntitlement": {
                "BookEntitlement": entitlement(change, &now, true),
                "BookMetadata": metadata::removed(id),
                "ReadingState": null,
            }})),
            3 => {
                if let Some(saved) = reading::saved(db, id, &client.user().id).await? {
                    states.push(json!({"ChangedReadingState": {"ReadingState": saved}}));
                }
            }
            4..=6 => {
                let (kind, members) = if change.kind == 6 {
                    ("DeletedTag", None)
                } else {
                    let members: Vec<String> = sqlx::query_scalar(
                        "SELECT book_id FROM sync_point_readlist_book
                         WHERE sync_point_id=? AND readlist_id=? ORDER BY book_id",
                    )
                    .bind(point)
                    .bind(id)
                    .fetch_all(&mut *db)
                    .await
                    .map_err(db_error)?;
                    let members = members
                        .into_iter()
                        .map(|id| {
                            json!({
                                "RevisionId": id, "Type": "ProductRevisionTagItem",
                            })
                        })
                        .collect::<Vec<_>>();
                    (
                        if change.kind == 4 {
                            "NewTag"
                        } else {
                            "ChangedTag"
                        },
                        Some(members),
                    )
                };
                tags.push(json!({(kind): {"Tag": {
                    "Id": id, "Name": change.name, "Created": change.created,
                    "LastModified": change.modified, "Type": "UserTag", "Items": members,
                }}}));
            }
            _ => unreachable!("SQL enumerates sync change types"),
        }
    }
    entitlements.append(&mut changed_metadata);
    entitlements.append(&mut removed);
    entitlements.append(&mut states);
    entitlements.append(&mut tags);
    Ok(entitlements)
}

fn entitlement(change: &Change, now: &str, removed: bool) -> Value {
    json!({
        "Accessibility": "Full", "ActivePeriod": {"From": now}, "Created": change.created,
        "CrossRevisionId": change.id, "Id": change.id, "IsHiddenFromArchive": false,
        "IsLocked": false, "IsRemoved": removed, "LastModified": change.modified,
        "OriginCategory": "Imported", "RevisionId": change.id, "Status": "Active",
    })
}

async fn acknowledge(
    db: &mut SqliteConnection,
    point: &str,
    pending: &[Change],
) -> Result<(), ApiError> {
    for (kinds, sql) in [
        (
            &[0, 1, 3][..],
            "UPDATE sync_point_book SET synced=1 WHERE sync_point_id=? AND book_id IN (SELECT value FROM json_each(?))",
        ),
        (
            &[2][..],
            "INSERT INTO sync_point_book_removed_synced SELECT ?,value FROM json_each(?)",
        ),
        (
            &[4, 5][..],
            "UPDATE sync_point_readlist SET synced=1 WHERE sync_point_id=? AND readlist_id IN (SELECT value FROM json_each(?))",
        ),
        (
            &[6][..],
            "INSERT INTO sync_point_readlist_removed_synced SELECT ?,value FROM json_each(?)",
        ),
    ] {
        let ids: Vec<_> = pending
            .iter()
            .filter(|change| kinds.contains(&change.kind))
            .map(|change| &change.id)
            .collect();
        if !ids.is_empty() {
            sqlx::query(sql)
                .bind(point)
                .bind(json!(ids).to_string())
                .execute(&mut *db)
                .await
                .map_err(db_error)?;
        }
    }
    Ok(())
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
