use super::{bad_request, catalog, db_error, missing, references};
use crate::error::ApiError;
use crate::state::AppState;
use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use catalog::{Kind, List, Match, Search};
use komga_core::{AuthUser, events::Event};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

#[derive(Deserialize)]
pub(crate) struct PageProgress {
    page: Option<i64>,
    completed: Option<bool>,
}

pub(crate) async fn mark_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(input): Json<PageProgress>,
) -> Result<StatusCode, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let (total, kind, divina): (i64, Option<String>, bool) = sqlx::query_as(
        "SELECT page_count,media_type,epub_divina_compatible FROM media m JOIN book b ON b.id=m.book_id
         WHERE m.book_id=? AND m.status='READY' AND b.deleted_at IS NULL",
    )
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    let page = if input.completed == Some(true) {
        total
    } else {
        input.page.ok_or_else(|| bad_request("page is required"))?
    };
    let is_epub = kind.as_deref() == Some(komga_archive::epub::MIME);
    if !(is_epub && input.completed == Some(true)) && !(1..=total).contains(&page) {
        return Err(bad_request("page is outside the book"));
    }
    let locator = if is_epub && input.completed != Some(true) {
        if !divina {
            return Err(bad_request("epub book is not Divina compatible"));
        }
        let extension = super::epub::load_extension(&mut tx, &id)
            .await?
            .ok_or_else(|| bad_request("Epub extension not found"))?;
        let position = extension
            .positions
            .get((page - 1) as usize)
            .ok_or_else(|| bad_request("Page argument is outside the book"))?;
        Some(serde_json::to_string(position).map_err(super::json_error)?)
    } else {
        None
    };
    save(
        &mut tx,
        &user.id,
        &id,
        page,
        page == total,
        true,
        locator.as_deref(),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    state.events.publish(Event::progress(&id, &user.id, false));
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn unread(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    let removed = remove(
        &mut *state.pools.writer.acquire().await.map_err(db_error)?,
        &user.id,
        &id,
    )
    .await?;
    if removed {
        state.events.publish(Event::progress(&id, &user.id, true));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(db: &mut SqliteConnection, user: &str, book: &str) -> Result<bool, ApiError> {
    let result = sqlx::query("DELETE FROM read_progress WHERE user_id=? AND book_id=?")
        .bind(user)
        .bind(book)
        .execute(db)
        .await
        .map_err(db_error)?;
    Ok(result.rows_affected() != 0)
}

async fn save(
    db: &mut SqliteConnection,
    user: &str,
    book: &str,
    page: i64,
    completed: bool,
    reset_device: bool,
    locator: Option<&str>,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO read_progress(user_id,book_id,page,completed,locator_json) VALUES (?,?,?,?,?)
        ON CONFLICT(book_id,user_id) DO UPDATE SET page=excluded.page,completed=excluded.completed,
        read_at=excluded.read_at,updated_at=excluded.updated_at,locator_json=excluded.locator_json,
        device_id=CASE WHEN ? THEN excluded.device_id ELSE read_progress.device_id END,
        device_name=CASE WHEN ? THEN excluded.device_name ELSE read_progress.device_name END",
    )
    .bind(user)
    .bind(book)
    .bind(page)
    .bind(completed)
    .bind(locator)
    .bind(reset_device)
    .bind(reset_device)
    .execute(db)
    .await
    .map_err(db_error)?;
    Ok(())
}

async fn trackable(
    state: &AppState,
    user: &AuthUser,
    id: &str,
    is_series: bool,
) -> Result<Vec<Value>, ApiError> {
    // Tracking addresses an existing series/list rather than discovering
    // books, and needs stable positions even after a user hides a volume.
    let params = List {
        deleted: Some(false),
        unpaged: true,
        preserve_tracking_members: true,
        ..List::default()
    };
    let filter = if is_series {
        catalog::require(state, user, Kind::Series, id).await?;
        Match::Series(id)
    } else {
        let lists =
            references::groups(state, user, &params, false, references::GroupFilter::Id(id))
                .await?;
        if lists.rows.is_empty() {
            return Err(missing());
        }
        Match::ReadList(id)
    };
    Ok(
        catalog::list(state, user, Kind::Book, filter, &params, &Search::default())
            .await?
            .rows,
    )
}

fn tracker(rows: &[Value], is_series: bool) -> Value {
    let is_completed = |row: &Value| row["readProgress"]["completed"].as_bool() == Some(true);
    let count = rows.iter().filter(|row| is_completed(row)).count();
    let ongoing = rows
        .iter()
        .filter(|row| row["readProgress"]["completed"].as_bool() == Some(false))
        .count();
    let continuous = rows.iter().take_while(|row| is_completed(row)).count();
    let number = |row: &Value| row["metadata"]["numberSort"].as_f64().unwrap_or(0.0);
    let mut out = json!({
        "booksCount":rows.len(),"booksReadCount":count,
        "booksUnreadCount":rows.len()-count-ongoing,"booksInProgressCount":ongoing
    });
    if is_series {
        out["lastReadContinuousNumberSort"] = json!(
            continuous
                .checked_sub(1)
                .and_then(|i| rows.get(i))
                .map_or(0.0, number)
        );
        out["maxNumberSort"] = json!(rows.iter().map(number).reduce(f64::max).unwrap_or(0.0));
    } else {
        out["lastReadContinuousIndex"] = json!(continuous);
    }
    out
}

pub(crate) async fn complete_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let mut events = Vec::new();
    for row in trackable(&state, &user, &id, true).await? {
        if row["readProgress"]["completed"].as_bool() == Some(true) {
            continue;
        }
        let book = row["id"].as_str().ok_or_else(missing)?;
        let pages: Option<i64> = sqlx::query_scalar("SELECT page_count FROM media WHERE book_id=?")
            .bind(book)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        if let Some(pages) = pages {
            save(&mut tx, &user.id, book, pages, true, true, None).await?;
            events.push(Event::progress(book, &user.id, false));
        }
    }
    tx.commit().await.map_err(db_error)?;
    if !events.is_empty() {
        events.push(Event::series_progress(&id, &user.id, false));
    }
    state.events.publish_all(events);
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn unread_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let mut events = Vec::new();
    for row in trackable(&state, &user, &id, true).await? {
        let book = row["id"].as_str().ok_or_else(missing)?;
        if remove(&mut tx, &user.id, book).await? {
            events.push(Event::progress(book, &user.id, true));
        }
    }
    tx.commit().await.map_err(db_error)?;
    if !events.is_empty() {
        events.push(Event::series_progress(&id, &user.id, true));
    }
    state.events.publish_all(events);
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn series_tracking(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(tracker(
        &trackable(&state, &user, &id, true).await?,
        true,
    )))
}
pub(crate) async fn list_tracking(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(tracker(
        &trackable(&state, &user, &id, false).await?,
        false,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SeriesMark {
    last_book_number_sort_read: f64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListMark {
    last_book_read: usize,
}

pub(crate) async fn mark_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(mark): Json<SeriesMark>,
) -> Result<StatusCode, ApiError> {
    if !mark.last_book_number_sort_read.is_finite() {
        return Err(bad_request("invalid chapter number"));
    }
    let rows = trackable(&state, &user, &id, true).await?;
    mark_until(&state, &user, &rows, |_, row| {
        row["metadata"]["numberSort"]
            .as_f64()
            .is_some_and(|n| n <= mark.last_book_number_sort_read)
    })
    .await
}
pub(crate) async fn mark_list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(mark): Json<ListMark>,
) -> Result<StatusCode, ApiError> {
    let rows = trackable(&state, &user, &id, false).await?;
    mark_until(&state, &user, &rows, |index, _| index < mark.last_book_read).await
}

async fn mark_until(
    state: &AppState,
    user: &AuthUser,
    rows: &[Value],
    completed: impl Fn(usize, &Value) -> bool,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let mut events = Vec::new();
    let mut series = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let book = row["id"].as_str().ok_or_else(missing)?;
        if completed(index, row) && row["readProgress"]["completed"].as_bool() != Some(true) {
            let page = row["media"]["pagesCount"].as_i64().unwrap_or(0);
            if page > 0 {
                save(&mut tx, &user.id, book, page, true, false, None).await?;
                events.push(Event::progress(book, &user.id, false));
                if let Some(id) = row["seriesId"].as_str() {
                    series.insert(id);
                }
            }
        }
    }
    tx.commit().await.map_err(db_error)?;
    events.extend(
        series
            .into_iter()
            .map(|id| Event::series_progress(id, &user.id, false)),
    );
    state.events.publish_all(events);
    Ok(StatusCode::NO_CONTENT)
}
