use super::{bad_request, db_error, missing};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Extension, Json, Router,
    extract::{Path, RawQuery, State},
    http::StatusCode,
    routing::{delete, get, post, put},
};
use chrono::SecondsFormat;
use komga_core::AppError;
use komga_jobs::{
    CancelQueuedResult, HIGH_PRIORITY, HIGHEST_PRIORITY, LOWEST_PRIORITY, Task, enqueue_in,
};
use serde::Serialize;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};
use std::collections::{BTreeSet, HashMap};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/libraries/{id}/scan", post(scan))
        .route("/api/v1/libraries/{id}/empty-trash", post(empty_trash))
        .merge(catalog_routes("libraries", Target::Library))
        .merge(catalog_routes("series", Target::Series))
        .merge(catalog_routes("books", Target::Book))
        .route("/api/v1/books/thumbnails", put(regenerate_thumbnails))
        .route("/api/v1/tasks", delete(clear))
        .route("/api/rr/v1/tasks", get(list_rr_tasks))
        .route("/api/rr/v1/tasks/{key}", delete(cancel_rr_task))
}

fn catalog_routes(entity: &str, target: Target) -> Router<AppState> {
    Router::new()
        .route(&format!("/api/v1/{entity}/{{id}}/analyze"), post(analyze))
        .route(
            &format!("/api/v1/{entity}/{{id}}/metadata/refresh"),
            post(refresh),
        )
        .layer(Extension(target))
}

#[derive(Clone, Copy)]
enum Target {
    Library,
    Series,
    Book,
}

fn boolean_query(query: Option<&str>, field: &str) -> Result<bool, ApiError> {
    let Some(value) = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find_map(|(key, value)| (key == field).then_some(value))
    else {
        return Ok(false);
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "" | "false" | "off" | "no" | "0" => Ok(false),
        _ => Err(bad_request("Invalid boolean query parameter")),
    }
}

async fn scan(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let deep = boolean_query(query.as_deref(), "deep")?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    require_library(&mut tx, &id).await?;
    enqueue_in(
        &mut tx,
        &Task::ScanLibrary {
            library_id: id,
            deep,
        },
        HIGHEST_PRIORITY,
    )
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::ACCEPTED)
}

async fn empty_trash(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    require_library(&mut tx, &id).await?;
    enqueue_in(&mut tx, &Task::EmptyTrash { library_id: id }, HIGH_PRIORITY)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::ACCEPTED)
}

async fn require_library(db: &mut SqliteConnection, id: &str) -> Result<(), ApiError> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library WHERE id=?)")
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(db_error)?;
    if !exists {
        return Err(missing());
    }
    Ok(())
}

async fn analyze(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(target): Extension<Target>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    for book_id in book_ids(&mut tx, target, &id).await? {
        enqueue_in(&mut tx, &Task::ReanalyzeBook { book_id }, HIGH_PRIORITY)
            .await
            .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::ACCEPTED)
}

async fn refresh(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(target): Extension<Target>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    for book_id in book_ids(&mut tx, target, &id).await? {
        enqueue_in(&mut tx, &Task::RefreshBook { book_id }, HIGH_PRIORITY)
            .await
            .map_err(db_error)?;
    }
    let series_sql = match target {
        Target::Book => None,
        Target::Library => Some("SELECT id FROM series WHERE library_id=? ORDER BY id"),
        Target::Series => Some("SELECT id FROM series WHERE id=?"),
    };
    if let Some(sql) = series_sql {
        let ids: Vec<String> = sqlx::query_scalar(sql)
            .bind(&id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
        for series_id in ids {
            enqueue_in(
                &mut tx,
                &Task::RefreshSeriesWithArtwork { series_id },
                HIGH_PRIORITY,
            )
            .await
            .map_err(db_error)?;
        }
    }
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::ACCEPTED)
}

async fn book_ids(
    db: &mut SqliteConnection,
    target: Target,
    id: &str,
) -> Result<Vec<String>, ApiError> {
    let sql = match target {
        Target::Book => "SELECT id FROM book WHERE id=?",
        Target::Library => "SELECT id FROM book WHERE library_id=? ORDER BY id",
        Target::Series => "SELECT id FROM book WHERE series_id=? ORDER BY id",
    };
    let ids: Vec<String> = sqlx::query_scalar(sql)
        .bind(id)
        .fetch_all(db)
        .await
        .map_err(db_error)?;
    if matches!(target, Target::Book) && ids.is_empty() {
        return Err(missing());
    }
    Ok(ids)
}

async fn regenerate_thumbnails(
    State(state): State<AppState>,
    current: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let flag = boolean_query(query.as_deref(), "for_bigger_result_only")?;
    state
        .jobs
        .enqueue(
            &Task::RegenerateThumbnails {
                for_bigger_result_only: flag,
            },
            LOWEST_PRIORITY,
        )
        .await
        .map_err(db_error)?;
    Ok(StatusCode::ACCEPTED)
}

async fn clear(State(state): State<AppState>, current: CurrentUser) -> Result<Json<u64>, ApiError> {
    current.require_admin()?;
    let cleared = state.jobs.clear_queued().await.map_err(db_error)?;
    let _ = state.jobs.publish_status(&state.events).await;
    Ok(Json(cleared))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskProgressDto {
    current: u64,
    total: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskItemDto {
    key: String,
    #[serde(rename = "type")]
    task_type: &'static str,
    status: &'static str,
    cancellable: bool,
    deep: bool,
    priority: i32,
    target_type: &'static str,
    target_id: Option<String>,
    target_name: Option<String>,
    enqueued_at: String,
    started_at: Option<String>,
    attempts: i64,
    progress: Option<TaskProgressDto>,
}

fn format_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or(chrono::DateTime::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn task_target(task: &Task) -> (&'static str, Option<&str>) {
    match task {
        Task::ScanLibrary { library_id, .. }
        | Task::EmptyTrash { library_id }
        | Task::HashBookFiles { library_id }
        | Task::ReparseFilenames { library_id } => ("LIBRARY", Some(library_id.as_str())),
        Task::AnalyzeBook { book_id }
        | Task::ReanalyzeBook { book_id }
        | Task::HashKoreader { book_id }
        | Task::RefreshBook { book_id }
        | Task::RegenerateBookThumbnail { book_id, .. } => ("BOOK", Some(book_id.as_str())),
        Task::RefreshSeries { series_id } | Task::RefreshSeriesWithArtwork { series_id } => {
            ("SERIES", Some(series_id.as_str()))
        }
        Task::RegenerateThumbnails { .. } | Task::ScanBlankPosters | Task::AnalyzeBookArt => {
            ("SYSTEM", None)
        }
    }
}

async fn load_names(
    pool: &sqlx::SqlitePool,
    table: &str,
    ids: &BTreeSet<String>,
) -> Result<HashMap<String, String>, ApiError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut query =
        QueryBuilder::<Sqlite>::new(format!("SELECT id, name FROM {table} WHERE id IN ("));
    let mut separated = query.separated(",");
    for id in ids {
        separated.push_bind(id);
    }
    separated.push_unseparated(")");
    let rows: Vec<(String, String)> = query
        .build_query_as()
        .fetch_all(pool)
        .await
        .map_err(db_error)?;
    Ok(rows.into_iter().collect())
}

async fn list_rr_tasks(
    State(state): State<AppState>,
    current: CurrentUser,
) -> Result<Json<Vec<TaskItemDto>>, ApiError> {
    current.require_admin()?;
    let jobs = state.jobs.list_active().await.map_err(db_error)?;
    let mut library_ids = BTreeSet::new();
    let mut series_ids = BTreeSet::new();
    let mut book_ids = BTreeSet::new();
    for job in &jobs {
        match task_target(&job.task) {
            ("LIBRARY", Some(id)) => {
                library_ids.insert(id.to_owned());
            }
            ("SERIES", Some(id)) => {
                series_ids.insert(id.to_owned());
            }
            ("BOOK", Some(id)) => {
                book_ids.insert(id.to_owned());
            }
            _ => {}
        }
    }
    let libraries = load_names(&state.pools.reader, "library", &library_ids).await?;
    let series = load_names(&state.pools.reader, "series", &series_ids).await?;
    let books = load_names(&state.pools.reader, "book", &book_ids).await?;

    let items = jobs
        .into_iter()
        .map(|job| {
            let (target_type, target_id_ref) = task_target(&job.task);
            let target_id = target_id_ref.map(str::to_owned);
            let target_name = target_id.as_deref().and_then(|id| match target_type {
                "LIBRARY" => libraries.get(id).cloned(),
                "SERIES" => series.get(id).cloned(),
                "BOOK" => books.get(id).cloned(),
                _ => None,
            });
            TaskItemDto {
                key: job.key,
                task_type: job.task.type_name(),
                status: if job.running { "RUNNING" } else { "QUEUED" },
                cancellable: !job.running,
                deep: job.deep,
                priority: job.priority,
                target_type,
                target_id,
                target_name,
                enqueued_at: format_ms(job.enqueued_at_ms),
                started_at: job.started_at_ms.map(format_ms),
                attempts: job.attempts,
                progress: None,
            }
        })
        .collect();
    Ok(Json(items))
}

async fn cancel_rr_task(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    match state.jobs.cancel_queued(&key).await.map_err(db_error)? {
        CancelQueuedResult::Cancelled => {
            let _ = state.jobs.publish_status(&state.events).await;
            Ok(StatusCode::NO_CONTENT)
        }
        CancelQueuedResult::Running => {
            Err(AppError::Conflict("Cannot cancel a running task".into()).into())
        }
        CancelQueuedResult::NotFound => Err(missing()),
    }
}
