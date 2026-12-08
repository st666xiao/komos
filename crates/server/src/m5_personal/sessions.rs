use super::{PrivateList, personal_scope, validate_page};
use crate::{
    compat::{
        bad_request,
        catalog::{self, Kind},
        db_error, missing,
    },
    error::ApiError,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    routing::{get, patch, post},
};
use komga_core::AuthUser;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/read-sessions", get(recent_sessions))
        .route(
            "/api/rr/v1/books/{id}/read-sessions",
            get(book_sessions).post(start),
        )
        .route(
            "/api/rr/v1/books/{id}/read-sessions/{session}",
            patch(sample),
        )
        .route(
            "/api/rr/v1/books/{id}/read-sessions/{session}/end",
            post(end),
        )
        .route("/api/rr/v1/books/{id}/read-stats", get(book_stats))
}

const ACTIVE_DURATION: &str = "coalesce(e.active_ms,
    CAST(max(0,round((julianday(e.ended_at)-julianday(e.started_at))*86400000)) AS INTEGER),0)";

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadSession {
    id: String,
    book_id: String,
    started_at: String,
    ended_at: Option<String>,
    last_read_at: String,
    pages_seen: i64,
    last_page: i64,
    active_millis: i64,
}

fn session_select(query: &mut QueryBuilder<'_, Sqlite>) {
    query.push(
        "SELECT e.id,e.book_id,e.started_at,CASE WHEN NOT e.active THEN e.ended_at END AS ended_at,
                e.ended_at AS last_read_at,e.pages_seen,e.last_page,",
    )
    .push(ACTIVE_DURATION)
    .push(" AS active_millis FROM read_event e");
}

async fn read_one(
    connection: &mut SqliteConnection,
    user: &str,
    book: &str,
    id: Option<&str>,
    key: Option<&str>,
) -> Result<ReadSession, ApiError> {
    let mut q = QueryBuilder::new("");
    session_select(&mut q);
    q.push(" WHERE e.user_id=").push_bind(user);
    q.push(" AND e.book_id=").push_bind(book);
    if let Some(id) = id {
        q.push(" AND e.id=").push_bind(id);
    } else {
        q.push(" AND e.client_session_id=").push_bind(key);
    }
    q.build_query_as()
        .fetch_optional(connection)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Start {
    page: i64,
    client_session_id: Option<String>,
}

async fn start(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book): Path<String>,
    Json(input): Json<Start>,
) -> Result<(StatusCode, Json<ReadSession>), ApiError> {
    catalog::require(&state, &user, Kind::Book, &book).await?;
    validate_page(&state, &book, input.page).await?;
    let key = input.client_session_id.as_deref();
    if key.is_some_and(|key| {
        key.trim().is_empty() || key.len() > 128 || key.chars().any(char::is_control)
    }) {
        return Err(bad_request("invalid client session ID"));
    }
    let id = state.tsid.next_id();
    let mut transaction = state.pools.writer.begin().await.map_err(db_error)?;
    let inserted = sqlx::query(
        "INSERT INTO read_event(
            id,user_id,book_id,started_at,ended_at,pages_seen,last_page,active,active_ms,client_session_id
         ) VALUES (
            ?1,?2,?3,strftime('%Y-%m-%dT%H:%M:%fZ','now'),strftime('%Y-%m-%dT%H:%M:%fZ','now'),1,?4,1,0,?5
         ) ON CONFLICT(user_id,book_id,client_session_id) WHERE client_session_id IS NOT NULL DO NOTHING",
    )
    .bind(&id)
    .bind(&user.id)
    .bind(&book)
    .bind(input.page)
    .bind(key)
    .execute(&mut *transaction)
    .await
    .map_err(db_error)?
    .rows_affected() == 1;
    let row = read_one(
        &mut transaction,
        &user.id,
        &book,
        inserted.then_some(id.as_str()),
        key,
    )
    .await?;
    transaction.commit().await.map_err(db_error)?;
    let status = if inserted {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(row)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    page: i64,
}

async fn sample(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((book, id)): Path<(String, String)>,
    Json(input): Json<Sample>,
) -> Result<Json<ReadSession>, ApiError> {
    save_sample(&state, &user, &book, &id, Some(input.page), false).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    page: Option<i64>,
}

async fn end(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((book, id)): Path<(String, String)>,
    input: Option<Json<End>>,
) -> Result<Json<ReadSession>, ApiError> {
    save_sample(
        &state,
        &user,
        &book,
        &id,
        input.and_then(|input| input.page),
        true,
    )
    .await
}

async fn save_sample(
    state: &AppState,
    user: &AuthUser,
    book: &str,
    id: &str,
    page: Option<i64>,
    close: bool,
) -> Result<Json<ReadSession>, ApiError> {
    catalog::require(state, user, Kind::Book, book).await?;
    if let Some(page) = page {
        validate_page(state, book, page).await?;
    }
    let mut transaction = state.pools.writer.begin().await.map_err(db_error)?;
    // Persist at most one regular sample per two seconds. Cap idle gaps, so
    // resuming after sleep or a dropped connection cannot inflate reading time.
    sqlx::query(
        "UPDATE read_event SET
            active_ms=active_ms+CAST(min(60000,max(0,round(
                (julianday('now')-julianday(ended_at))*86400000))) AS INTEGER),
            ended_at=max(ended_at,strftime('%Y-%m-%dT%H:%M:%fZ','now')),
            pages_seen=pages_seen+(last_page<>coalesce(?4,last_page)),
            last_page=coalesce(?4,last_page),active=NOT ?5
         WHERE user_id=?1 AND book_id=?2 AND id=?3 AND active
           AND (?5 OR ended_at<=strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 seconds'))",
    )
    .bind(&user.id)
    .bind(book)
    .bind(id)
    .bind(page)
    .bind(close)
    .execute(&mut *transaction)
    .await
    .map_err(db_error)?;
    let row = read_one(&mut transaction, &user.id, book, Some(id), None).await?;
    transaction.commit().await.map_err(db_error)?;
    Ok(Json(row))
}

async fn history(
    state: &AppState,
    user: &AuthUser,
    book: Option<&str>,
    list: &PrivateList,
) -> Result<Json<Vec<ReadSession>>, ApiError> {
    let mut q = personal_scope(user, list.include_hidden);
    session_select(&mut q);
    q.push(
        " WHERE e.user_id=(SELECT id FROM viewer) AND e.book_id IN (SELECT id FROM personal_books)",
    );
    if let Some(book) = book {
        q.push(" AND e.book_id=").push_bind(book);
    }
    q.push(" ORDER BY e.ended_at DESC,e.id DESC");
    list.apply(&mut q);
    Ok(Json(
        q.build_query_as()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?,
    ))
}

async fn book_sessions(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book): Path<String>,
    Query(list): Query<PrivateList>,
) -> Result<Json<Vec<ReadSession>>, ApiError> {
    catalog::require(&state, &user, Kind::Book, &book).await?;
    history(&state, &user, Some(&book), &list).await
}

async fn recent_sessions(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(list): Query<PrivateList>,
) -> Result<Json<Vec<ReadSession>>, ApiError> {
    history(&state, &user, None, &list).await
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadStats {
    read_count: i64,
    last_read_at: Option<String>,
    active_millis: i64,
}

async fn book_stats(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book): Path<String>,
) -> Result<Json<ReadStats>, ApiError> {
    catalog::require(&state, &user, Kind::Book, &book).await?;
    let mut q = QueryBuilder::new(
        "SELECT count(*) AS read_count,max(e.ended_at) AS last_read_at,coalesce(sum(",
    );
    q.push(ACTIVE_DURATION)
        .push("),0) AS active_millis FROM read_event e WHERE user_id=")
        .push_bind(&user.id)
        .push(" AND book_id=")
        .push_bind(book);
    Ok(Json(
        q.build_query_as()
            .fetch_one(&state.pools.reader)
            .await
            .map_err(db_error)?,
    ))
}
