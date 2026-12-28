use super::{catalog, db_error, forbidden, missing};
use crate::{error::ApiError, state::AppState};
use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, patch, post},
};
use komga_core::events::{Change, Event};
use komga_core::{AppError, AuthUser};
use komga_jobs::{LOW_PRIORITY, Task, enqueue_in};
use komga_metadata::{DOUJIN_RATIO, parse_filename};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::{HashMap, HashSet};
use std::path::Path as FsPath;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/libraries", get(list))
        .route("/api/rr/v1/libraries/{id}", get(detail))
        .route("/api/rr/v1/libraries/{id}/file-writes", patch(set))
        .route("/api/rr/v1/libraries/{id}/kind", patch(set_kind))
        .route(
            "/api/rr/v1/libraries/{id}/filename-metadata",
            patch(set_filename_metadata),
        )
        .route(
            "/api/rr/v1/libraries/{id}/reparse-filenames",
            post(reparse_filenames),
        )
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct FileWrites {
    allow_file_writes: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilenameMetadataSwitch {
    parse_filename_metadata: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryKindPatch {
    rr_kind: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LibraryKindEvidence {
    total_books: i64,
    matched_books: i64,
    ratio: f64,
    threshold: f64,
    reason: &'static str,
}

struct LibraryExtra {
    allow_file_writes: bool,
    last_scan_at: Option<String>,
    last_scan_status: Option<String>,
    parse_filename_metadata: bool,
    scan_require_marker: bool,
    rr_kind: String,
    resolved_kind: String,
    kind_evidence: LibraryKindEvidence,
    scan: Value,
}

type LibraryExtraRow = (
    String,
    bool,
    Option<String>,
    Option<String>,
    bool,
    bool,
    String,
    i64,
    i64,
    i64,
);

async fn load_library_extras(
    state: &AppState,
    only_id: Option<&str>,
) -> Result<HashMap<String, LibraryExtra>, ApiError> {
    let reader = &state.pools.reader;
    let mut rows: Vec<LibraryExtraRow> = Vec::new();
    let sql = if only_id.is_some() {
        "SELECT l.id, l.allow_file_writes, l.last_scan_at, l.last_scan_status,
                l.parse_filename_metadata, l.scan_require_marker, l.rr_kind,
                COUNT(b.id) AS total_books,
                COALESCE(SUM(CASE WHEN d.book_id IS NOT NULL AND (d.event IS NOT NULL OR d.groups_json <> '[]') THEN 1 ELSE 0 END), 0) AS matched_books,
                COALESCE(SUM(CASE WHEN b.id IS NOT NULL AND d.book_id IS NULL THEN 1 ELSE 0 END), 0) AS missing_doujin
         FROM library l
         LEFT JOIN book b ON b.library_id = l.id AND b.deleted_at IS NULL
         LEFT JOIN rr_book_doujin d ON d.book_id = b.id
         WHERE l.id = ?
         GROUP BY l.id"
    } else {
        "SELECT l.id, l.allow_file_writes, l.last_scan_at, l.last_scan_status,
                l.parse_filename_metadata, l.scan_require_marker, l.rr_kind,
                COUNT(b.id) AS total_books,
                COALESCE(SUM(CASE WHEN d.book_id IS NOT NULL AND (d.event IS NOT NULL OR d.groups_json <> '[]') THEN 1 ELSE 0 END), 0) AS matched_books,
                COALESCE(SUM(CASE WHEN b.id IS NOT NULL AND d.book_id IS NULL THEN 1 ELSE 0 END), 0) AS missing_doujin
         FROM library l
         LEFT JOIN book b ON b.library_id = l.id AND b.deleted_at IS NULL
         LEFT JOIN rr_book_doujin d ON d.book_id = b.id
         GROUP BY l.id"
    };
    let mut query = sqlx::query_as(sql);
    if let Some(id) = only_id {
        query = query.bind(id);
    }
    rows.extend(query.fetch_all(reader).await.map_err(db_error)?);

    let running = state.scanner.scan_progress();
    let waiting: HashSet<String> = sqlx::query_scalar(
        "SELECT entity_id FROM job WHERE kind='scan_library' AND owner IS NULL AND failed_at_ms IS NULL",
    )
    .fetch_all(reader)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();

    let mut out = HashMap::with_capacity(rows.len());
    for (
        id,
        allow,
        scan_at,
        scan_status,
        parse_filename_meta,
        scan_require_marker,
        rr_kind,
        total_books,
        mut matched_books,
        missing_doujin,
    ) in rows
    {
        if missing_doujin > 0 {
            let missing_rows: Vec<(String, String, bool)> = sqlx::query_as(
                "SELECT b.path, b.name,
                        EXISTS(SELECT 1 FROM ext_book_tag e WHERE e.book_id = b.id AND e.namespace = 'group')
                 FROM book b
                 LEFT JOIN rr_book_doujin d ON d.book_id = b.id
                 WHERE b.library_id = ? AND b.deleted_at IS NULL AND d.book_id IS NULL",
            )
            .bind(&id)
            .fetch_all(reader)
            .await
            .map_err(db_error)?;
            for (path, name, has_ext_group) in missing_rows {
                if has_ext_group {
                    matched_books += 1;
                    continue;
                }
                let source = FsPath::new(&path)
                    .file_name()
                    .and_then(|v| v.to_str())
                    .filter(|v| !v.is_empty())
                    .unwrap_or(&name);
                let parsed = parse_filename(source);
                if parsed.event.is_some() || !parsed.groups.is_empty() {
                    matched_books += 1;
                }
            }
        }
        let ratio = if total_books > 0 {
            (matched_books as f64 / total_books as f64 * 10_000.0).round() / 10_000.0
        } else {
            0.0
        };
        let (resolved_kind, reason) = match rr_kind.as_str() {
            "normal" => ("normal".to_owned(), "manual"),
            "doujin" => ("doujin".to_owned(), "manual"),
            _ if total_books == 0 => ("normal".to_owned(), "empty_library"),
            _ if ratio >= DOUJIN_RATIO => ("doujin".to_owned(), "auto_filename_ratio"),
            _ => ("normal".to_owned(), "auto_filename_ratio"),
        };
        let scan = match running.get(&id) {
            Some(progress) => progress.json(),
            None if waiting.contains(&id) => json!({"phase": "QUEUED", "done": 0, "total": null}),
            None => Value::Null,
        };
        out.insert(
            id,
            LibraryExtra {
                scan,
                allow_file_writes: allow,
                last_scan_at: scan_at,
                last_scan_status: scan_status,
                parse_filename_metadata: parse_filename_meta,
                scan_require_marker,
                rr_kind,
                resolved_kind,
                kind_evidence: LibraryKindEvidence {
                    total_books,
                    matched_books,
                    ratio,
                    threshold: DOUJIN_RATIO,
                    reason,
                },
            },
        );
    }
    Ok(out)
}

fn apply_library_extra(library: &mut Value, extra: &LibraryExtra) {
    library["allowFileWrites"] = extra.allow_file_writes.into();
    library["lastScanAt"] = extra.last_scan_at.clone().into();
    library["lastScanStatus"] = extra.last_scan_status.clone().into();
    library["parseFilenameMetadata"] = extra.parse_filename_metadata.into();
    library["scanRequireMarker"] = extra.scan_require_marker.into();
    library["rrKind"] = extra.rr_kind.clone().into();
    library["resolvedKind"] = extra.resolved_kind.clone().into();
    library["scan"] = extra.scan.clone();
    library["kindEvidence"] = json!(extra.kind_evidence);
}

async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let mut libraries = catalog::libraries(&state, &user).await?;
    let extras = load_library_extras(&state, None).await?;
    for library in &mut libraries {
        if let Some(id) = library["id"].as_str()
            && let Some(extra) = extras.get(id)
        {
            apply_library_extra(library, extra);
        }
    }
    Ok(Json(libraries))
}

async fn detail(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let mut library = catalog::library(&state, &user, &id).await?;
    let extras = load_library_extras(&state, Some(&id)).await?;
    let extra = extras.get(&id).ok_or_else(missing)?;
    apply_library_extra(&mut library, extra);
    Ok(Json(library))
}

async fn set_kind(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Result<Json<LibraryKindPatch>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = super::admin_json(body)?.0.rr_kind;
    let kind = kind.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "normal" | "doujin" | "auto") {
        return Err(super::bad_request(
            "rrKind must be one of normal, doujin, auto",
        ));
    }
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let result = sqlx::query("UPDATE library SET rr_kind=? WHERE id=?")
        .bind(&kind)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err(missing());
    }
    if kind == "doujin" {
        // Books imported from another server were never parsed, which would
        // leave every doujin page empty.
        let unparsed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM book b WHERE b.library_id=? AND b.deleted_at IS NULL
               AND NOT EXISTS(SELECT 1 FROM rr_book_doujin d WHERE d.book_id=b.id))",
        )
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if unparsed {
            enqueue_in(
                &mut tx,
                &Task::ReparseFilenames {
                    library_id: id.clone(),
                },
                LOW_PRIORITY,
            )
            .await
            .map_err(db_error)?;
        }
    }
    tx.commit().await.map_err(db_error)?;
    state.events.publish(Event::library(Change::Changed, &id));
    Ok(StatusCode::NO_CONTENT)
}

async fn set(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Result<Json<FileWrites>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let allowed = super::admin_json(body)?.0.allow_file_writes;
    let result = sqlx::query("UPDATE library SET allow_file_writes=? WHERE id=?")
        .bind(allowed)
        .bind(&id)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err(missing());
    }
    state.events.publish(Event::library(Change::Changed, &id));
    Ok(StatusCode::NO_CONTENT)
}

async fn set_filename_metadata(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Result<Json<FilenameMetadataSwitch>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let enabled = super::admin_json(body)?.0.parse_filename_metadata;
    let result = sqlx::query("UPDATE library SET parse_filename_metadata=? WHERE id=?")
        .bind(enabled)
        .bind(&id)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err(missing());
    }
    state.events.publish(Event::library(Change::Changed, &id));
    Ok(StatusCode::NO_CONTENT)
}

async fn reparse_filenames(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library WHERE id=?)")
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    if !exists {
        return Err(missing());
    }
    enqueue_in(
        &mut tx,
        &Task::ReparseFilenames { library_id: id },
        LOW_PRIORITY,
    )
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::ACCEPTED)
}

/// All library file mutations check this inside the same write transaction
/// that records their catalog changes. No filesystem access precedes the check.
pub(super) async fn require_writable(
    state: &AppState,
    db: &mut SqliteConnection,
    id: &str,
) -> Result<String, ApiError> {
    let (root, allowed): (String, bool) =
        sqlx::query_as("SELECT root,allow_file_writes FROM library WHERE id=?")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(db_error)?
            .ok_or_else(missing)?;
    let global = state.config.storage.allow_file_writes;
    if !global || !allowed {
        tracing::warn!(
            library_id = id,
            global,
            library_enabled = allowed,
            "library file write denied"
        );
        return Err(AppError::Forbidden("Library file writes are disabled".into()).into());
    }
    Ok(root)
}
