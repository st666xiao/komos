//! Finished books by month. The client picks the moments (its own month starts),
//! so months follow its time zone.

use axum::{
    Extension, Json,
    extract::{Query, State},
};
use chrono::{DateTime, SecondsFormat, Utc};
use komga_core::AuthUser;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Row, Sqlite};

use crate::{
    compat::{bad_request, catalog, db_error},
    error::ApiError,
    state::AppState,
};

fn moment(value: &str) -> Result<String, ApiError> {
    Ok(DateTime::parse_from_rfc3339(value)
        .map_err(|_| bad_request("times must be RFC 3339"))?
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// `columns` over the caller's finishes, with the same visibility as the book list.
fn finishes<'a>(
    user: &'a AuthUser,
    columns: impl FnOnce(&mut QueryBuilder<'a, Sqlite>),
) -> QueryBuilder<'a, Sqlite> {
    let mut q = catalog::discovery_scope(user);
    q.push(" SELECT ");
    columns(&mut q);
    q.push(
        " FROM viewer v
          JOIN read_finish rf ON rf.user_id=v.id
          JOIN book b ON b.id=rf.book_id
          JOIN series s ON s.id=b.series_id
          LEFT JOIN book_metadata bm ON bm.book_id=b.id
          LEFT JOIN series_metadata sm ON sm.series_id=s.id
          WHERE b.deleted_at IS NULL
            AND b.series_id IN (SELECT id FROM series_scope)
            AND b.series_id NOT IN (SELECT series_id FROM hidden_series)
            AND b.id NOT IN (SELECT book_id FROM hidden_books) AND ",
    )
    .push(catalog::BOOK_LIBRARY_ACCESS);
    q
}

#[derive(Deserialize)]
pub(super) struct Since {
    since: String,
}

#[derive(Serialize)]
pub(super) struct Count {
    count: i64,
}

pub(super) async fn count(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<Since>,
) -> Result<Json<Count>, ApiError> {
    let since = moment(&params.since)?;
    let mut q = finishes(&user, |q| {
        q.push("count(*)");
    });
    q.push(" AND rf.finished_at>=").push_bind(since);
    let count = q
        .build_query_scalar()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(Json(Count { count }))
}

#[derive(Deserialize)]
pub(super) struct Bounds {
    /// Month starts separated by commas; each adjacent pair is one month.
    bounds: String,
}

#[derive(Serialize)]
pub(super) struct Months {
    counts: Vec<i64>,
    earliest: Option<String>,
}

pub(super) async fn months(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<Bounds>,
) -> Result<Json<Months>, ApiError> {
    let bounds = params
        .bounds
        .split(',')
        .map(moment)
        .collect::<Result<Vec<_>, _>>()?;
    if !(2..=25).contains(&bounds.len()) || !bounds.is_sorted() {
        return Err(bad_request("bounds must be 2 to 25 ascending times"));
    }
    let mut q = finishes(&user, |q| {
        q.push("min(rf.finished_at)");
        for pair in bounds.windows(2) {
            q.push(",coalesce(sum(rf.finished_at>=")
                .push_bind(pair[0].clone())
                .push(" AND rf.finished_at<")
                .push_bind(pair[1].clone())
                .push("),0)");
        }
    });
    let row = q
        .build()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let counts = (1..bounds.len())
        .map(|column| row.try_get(column))
        .collect::<Result<_, _>>()
        .map_err(db_error)?;
    Ok(Json(Months {
        earliest: row.try_get(0).map_err(db_error)?,
        counts,
    }))
}

#[derive(Deserialize)]
pub(super) struct Range {
    since: String,
    until: String,
    #[serde(default)]
    page: u32,
    size: Option<u16>,
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct Finish {
    book_id: String,
    library_id: String,
    title: String,
    series_title: String,
    finished_at: String,
}

#[derive(Serialize)]
pub(super) struct Finishes {
    content: Vec<Finish>,
}

pub(super) async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<Range>,
) -> Result<Json<Finishes>, ApiError> {
    let size = params.size.unwrap_or(100);
    if !(1..=500).contains(&size) {
        return Err(bad_request("size must be between 1 and 500"));
    }
    let since = moment(&params.since)?;
    let until = moment(&params.until)?;
    let mut q = finishes(&user, |q| {
        q.push(
            "b.id AS book_id,b.library_id,
             coalesce((SELECT t.title FROM display_title t WHERE t.entity='book' AND t.target_id=b.id),bm.title,b.name) AS title,
             coalesce((SELECT t.title FROM display_title t WHERE t.entity='series' AND t.target_id=s.id),sm.title,s.name) AS series_title,
             rf.finished_at",
        );
    });
    q.push(" AND rf.finished_at>=")
        .push_bind(since)
        .push(" AND rf.finished_at<")
        .push_bind(until)
        .push(" ORDER BY rf.finished_at DESC,rf.id DESC LIMIT ")
        .push_bind(i64::from(size))
        .push(" OFFSET ")
        .push_bind(i64::from(params.page) * i64::from(size));
    let content = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(Json(Finishes { content }))
}
