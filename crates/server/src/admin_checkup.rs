use crate::{
    compat::{authenticate, bad_request, db_error, delete_duplicate, forbidden, missing},
    error::ApiError,
    images::{self, ImageRouteError, PosterTrack},
    state::AppState,
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    middleware,
    routing::{delete, get, post},
};
use chrono::{SecondsFormat, Utc};
use komga_core::AuthUser;
use komga_imaging::{Format, ImageError, Priority};
use komga_jobs::{BACKGROUND_PRIORITY, Claim, LOW_PRIORITY, Task, enqueue_in};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, QueryBuilder, Sqlite};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    time::{Duration, Instant, SystemTime},
};

const STATS_CACHE_TTL: Duration = Duration::from_secs(60);
const BACKFILL_BATCH_SIZE: usize = 16;

#[derive(Clone)]
pub(crate) struct CachedStats {
    computed_at: Instant,
    payload: Value,
}

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/admin/checkup", get(checkup))
        .route("/api/rr/v1/admin/media-problems", get(media_problems))
        .route("/api/rr/v1/admin/duplicates", get(duplicates))
        .route(
            "/api/rr/v1/admin/duplicates/{id}/file",
            delete(delete_duplicate),
        )
        .route("/api/rr/v1/admin/missing-posters", get(missing_posters))
        .route(
            "/api/rr/v1/admin/missing-posters/backfill",
            post(enqueue_backfill),
        )
        .route(
            "/api/rr/v1/admin/missing-posters/regenerate",
            post(regenerate_missing_posters),
        )
        .route("/api/rr/v1/admin/stats", get(stats))
        .route("/api/rr/v1/admin/series/{id}/readers", get(series_readers))
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

fn require_admin(user: &AuthUser) -> Result<(), ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    Ok(())
}

fn page_params(page: Option<u32>, size: Option<u32>, default_size: u32) -> (i64, i64) {
    let page = i64::from(page.unwrap_or(0));
    let size = i64::from(size.unwrap_or(default_size).clamp(1, 100));
    (page, size)
}

fn total_pages(total: i64, size: i64) -> i64 {
    if total == 0 {
        0
    } else {
        (total + size - 1) / size
    }
}

fn has_own_generated_cover_sql(alias: &str, media_alias: &str) -> String {
    format!(
        "({media_alias}.status='READY' AND (
            EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id={alias}.id AND e.cover_name IS NOT NULL)
            OR EXISTS(
                SELECT 1 FROM book_page p INDEXED BY idx_book_page_cover
                WHERE p.book_id={alias}.id AND p.page_number=1
                  AND (
                      {media_alias}.media_type='application/pdf'
                      OR ({media_alias}.media_type IN ('application/epub+zip', 'application/zip', 'application/x-rar-compressed', 'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5') AND p.file_size IS NOT NULL)
                  )
            )
        ))"
    )
}

async fn checkup(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&user)?;

    let media_rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT m.status, COUNT(*)
         FROM media m JOIN book b ON b.id=m.book_id
         WHERE b.deleted_at IS NULL AND m.status IN ('ERROR','UNSUPPORTED','OUTDATED')
         GROUP BY m.status",
    )
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let mut err_cnt = 0_i64;
    let mut unsup_cnt = 0_i64;
    let mut out_cnt = 0_i64;
    for (status, count) in media_rows {
        match status.as_str() {
            "ERROR" => err_cnt = count,
            "UNSUPPORTED" => unsup_cnt = count,
            "OUTDATED" => out_cnt = count,
            _ => {}
        }
    }

    let (confirmed_groups, confirmed_books, extra_bytes): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(cnt), 0), COALESCE(SUM((cnt - 1) * file_size), 0)
         FROM (
             SELECT COUNT(*) AS cnt, file_size
             FROM book
             WHERE deleted_at IS NULL AND file_hash <> ''
             GROUP BY file_size, file_hash
             HAVING COUNT(*) > 1
         )",
    )
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let (pending_groups, pending_books): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(cnt), 0)
         FROM (
             SELECT COUNT(*) AS cnt
             FROM book
             WHERE deleted_at IS NULL AND file_fingerprint <> ''
             GROUP BY file_size, file_fingerprint
             HAVING COUNT(*) > 1 AND SUM(CASE WHEN file_hash = '' THEN 1 ELSE 0 END) > 0
         )",
    )
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let unavailable_libraries: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM library WHERE unavailable_at IS NOT NULL")
            .fetch_one(&state.pools.reader)
            .await
            .map_err(db_error)?;

    let generated_pred = has_own_generated_cover_sql("b", "m");
    let cb_generated_pred = has_own_generated_cover_sql("cb", "cm");
    let (
        book_failed,
        book_blank,
        book_none,
        backfill_pending_books,
        hash_total,
        hashed,
        series_none,
        series_failed,
        series_blank,
    ): (i64, i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(&format!(
        "WITH book_eval AS MATERIALIZED (
             SELECT b.series_id,
                    b.poster_status,
                    l.hash_files,
                    (b.file_hash <> '') AS has_hash,
                    (l.unavailable_at IS NULL) AS lib_online,
                    (
                        EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='book' AND ct.owner_id=b.id)
                        OR EXISTS(SELECT 1 FROM book_artwork ba WHERE ba.book_id=b.id)
                        OR {generated_pred}
                    ) AS has_source
             FROM book b
             JOIN library l ON l.id=b.library_id
             LEFT JOIN media m ON m.book_id=b.id
             WHERE b.deleted_at IS NULL
         ),
         suspect_series AS MATERIALIZED (
             SELECT DISTINCT series_id FROM book_eval
             WHERE poster_status IN ('FAILED', 'BLANK') OR NOT has_source
         ),
         series_pick AS MATERIALIZED (
             SELECT s.id,
                    s.poster_status AS own_status,
                    (
                        EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='series' AND ct.owner_id=s.id)
                        OR EXISTS(SELECT 1 FROM series_artwork sa WHERE sa.series_id=s.id)
                    ) AS has_own,
                    CASE WHEN l.series_cover IN ('LAST', 'FIRST_UNREAD_OR_LAST') THEN (
                        SELECT b.id FROM book b LEFT JOIN book_metadata bm ON bm.book_id=b.id
                        WHERE b.series_id=s.id AND b.deleted_at IS NULL
                        ORDER BY COALESCE(bm.number_sort, b.number) DESC, b.number DESC, b.id DESC LIMIT 1
                    ) ELSE (
                        SELECT b.id FROM book b LEFT JOIN book_metadata bm ON bm.book_id=b.id
                        WHERE b.series_id=s.id AND b.deleted_at IS NULL
                        ORDER BY COALESCE(bm.number_sort, b.number) ASC, b.number ASC, b.id ASC LIMIT 1
                    ) END AS cover_book_id
             FROM series s JOIN library l ON l.id=s.library_id
             WHERE s.deleted_at IS NULL
               AND (
                   s.poster_status IN ('FAILED', 'BLANK')
                   OR s.id IN (SELECT series_id FROM suspect_series)
                   OR NOT EXISTS(
                       SELECT 1 FROM book b INDEXED BY idx_book_series_active
                       WHERE b.series_id=s.id AND b.deleted_at IS NULL
                   )
               )
         ),
         series_eval AS MATERIALIZED (
             SELECT CASE
                 WHEN sp.has_own THEN
                     CASE sp.own_status
                         WHEN 'FAILED' THEN 'failed'
                         WHEN 'BLANK' THEN 'blank'
                         ELSE 'ok'
                     END
                 WHEN cb.id IS NULL THEN 'none'
                 WHEN cb.poster_status = 'FAILED' THEN 'failed'
                 WHEN cb.poster_status = 'BLANK' THEN 'blank'
                 WHEN EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='book' AND ct.owner_id=cb.id)
                      OR EXISTS(SELECT 1 FROM book_artwork ba WHERE ba.book_id=cb.id)
                      OR {cb_generated_pred}
                      THEN 'ok'
                 ELSE 'none'
             END AS reason
             FROM series_pick sp
             LEFT JOIN book cb ON cb.id=sp.cover_book_id
             LEFT JOIN media cm ON cm.book_id=cb.id
         )
         SELECT b_agg.*, s_agg.*
         FROM (
             SELECT
                 COALESCE(SUM(CASE WHEN poster_status='FAILED' THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN poster_status='BLANK' THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN COALESCE(poster_status, '') NOT IN ('FAILED', 'BLANK') AND NOT has_source THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN lib_online AND poster_status IS NULL AND has_source THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN hash_files THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN hash_files AND has_hash THEN 1 ELSE 0 END), 0)
             FROM book_eval
         ) b_agg
         CROSS JOIN (
             SELECT
                 COALESCE(SUM(CASE WHEN reason='none' THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN reason='failed' THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN reason='blank' THEN 1 ELSE 0 END), 0)
             FROM series_eval
         ) s_agg"
    ))
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let book_total = book_none + book_failed + book_blank;
    let series_total = series_none + series_failed + series_blank;

    Ok(Json(json!({
        "mediaProblems": {
            "error": err_cnt,
            "unsupported": unsup_cnt,
            "outdated": out_cnt,
            "total": err_cnt + unsup_cnt + out_cnt,
        },
        "duplicateFiles": {
            "confirmedGroups": confirmed_groups,
            "confirmedBooks": confirmed_books,
            "extraBytes": extra_bytes,
            "pendingGroups": pending_groups,
            "pendingBooks": pending_books,
        },
        "missingPosters": {
            "books": {
                "none": book_none,
                "failed": book_failed,
                "blank": book_blank,
                "total": book_total,
            },
            "series": {
                "none": series_none,
                "failed": series_failed,
                "blank": series_blank,
                "total": series_total,
            },
            "none": book_none + series_none,
            "failed": book_failed + series_failed,
            "blank": book_blank + series_blank,
            "total": book_total + series_total,
            "backfillPendingBooks": backfill_pending_books,
            "blankThreshold": state.config.poster.blank_luma_stddev_threshold,
        },
        "unavailableLibraries": unavailable_libraries,
        "fullHashProgress": {
            "hashed": hashed,
            "total": hash_total,
            "remaining": (hash_total - hashed).max(0),
        }
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaProblemsQuery {
    status: Option<String>,
    library_id: Option<String>,
    check_disk: Option<bool>,
    page: Option<u32>,
    size: Option<u32>,
}

#[derive(FromRow)]
struct MediaProblemDbRow {
    book_id: String,
    series_id: String,
    series_title: String,
    library_id: String,
    library_name: String,
    library_allow_file_writes: bool,
    title: String,
    name: String,
    path: String,
    media_status: String,
    comment: String,
    file_size: i64,
    file_last_modified: String,
    updated_at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MediaProblemItem {
    book_id: String,
    series_id: String,
    series_title: String,
    library_id: String,
    library_name: String,
    library_allow_file_writes: bool,
    title: String,
    name: String,
    path: String,
    media_status: String,
    comment: String,
    file_size: i64,
    file_last_modified: String,
    updated_at: String,
    stale_on_disk: bool,
    disk_size: Option<i64>,
    disk_last_modified: Option<String>,
}

impl From<MediaProblemDbRow> for MediaProblemItem {
    fn from(r: MediaProblemDbRow) -> Self {
        Self {
            book_id: r.book_id,
            series_id: r.series_id,
            series_title: r.series_title,
            library_id: r.library_id,
            library_name: r.library_name,
            library_allow_file_writes: r.library_allow_file_writes,
            title: r.title,
            name: r.name,
            path: r.path,
            media_status: r.media_status,
            comment: r.comment,
            file_size: r.file_size,
            file_last_modified: r.file_last_modified,
            updated_at: r.updated_at,
            stale_on_disk: false,
            disk_size: None,
            disk_last_modified: None,
        }
    }
}

async fn media_problems(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<MediaProblemsQuery>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&user)?;
    let status_filter = match query
        .status
        .as_deref()
        .unwrap_or("all")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "all" => None,
        "error" => Some("ERROR"),
        "unsupported" => Some("UNSUPPORTED"),
        "outdated" => Some("OUTDATED"),
        other => {
            return Err(bad_request(&format!(
                "Invalid status filter '{other}', expected all|error|unsupported|outdated"
            )));
        }
    };
    let (page, size) = page_params(query.page, query.size, 20);
    let check_disk = query.check_disk.unwrap_or(false);
    let library_id = query
        .library_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut items: Vec<MediaProblemItem> = {
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT b.id AS book_id, b.series_id, COALESCE(sm.title, s.name) AS series_title,
                    b.library_id, l.name AS library_name, l.allow_file_writes AS library_allow_file_writes,
                    COALESCE(bm.title, b.name) AS title, b.name, b.path,
                    m.status AS media_status, COALESCE(m.comment, '') AS comment,
                    b.file_size, b.file_last_modified, b.updated_at
             FROM book b
             JOIN series s ON s.id=b.series_id
             JOIN library l ON l.id=b.library_id
             JOIN media m ON m.book_id=b.id
             LEFT JOIN book_metadata bm ON bm.book_id=b.id
             LEFT JOIN series_metadata sm ON sm.series_id=s.id
             WHERE b.deleted_at IS NULL ",
        );
        if let Some(status) = status_filter {
            qb.push(" AND m.status = ").push_bind(status);
        } else {
            qb.push(" AND m.status IN ('ERROR','UNSUPPORTED','OUTDATED')");
        }
        if let Some(ref lib) = library_id {
            qb.push(" AND b.library_id = ").push_bind(lib);
        }
        qb.push(" ORDER BY b.updated_at DESC, b.id ASC");
        if !check_disk {
            let total: i64 = {
                let mut cq = QueryBuilder::<Sqlite>::new(
                    "SELECT COUNT(*) FROM book b JOIN media m ON m.book_id=b.id WHERE b.deleted_at IS NULL ",
                );
                if let Some(status) = status_filter {
                    cq.push(" AND m.status = ").push_bind(status);
                } else {
                    cq.push(" AND m.status IN ('ERROR','UNSUPPORTED','OUTDATED')");
                }
                if let Some(ref lib) = library_id {
                    cq.push(" AND b.library_id = ").push_bind(lib);
                }
                cq.build_query_scalar()
                    .fetch_one(&state.pools.reader)
                    .await
                    .map_err(db_error)?
            };
            qb.push(" LIMIT ")
                .push_bind(size)
                .push(" OFFSET ")
                .push_bind(page * size);
            let rows: Vec<MediaProblemDbRow> = qb
                .build_query_as()
                .fetch_all(&state.pools.reader)
                .await
                .map_err(db_error)?;
            let content: Vec<MediaProblemItem> = rows.into_iter().map(Into::into).collect();
            return Ok(Json(json!({
                "content": content,
                "number": page,
                "size": size,
                "totalElements": total,
                "totalPages": total_pages(total, size),
            })));
        }
        qb.build_query_as::<MediaProblemDbRow>()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(Into::into)
            .collect()
    };

    if check_disk && matches!(status_filter, None | Some("OUTDATED")) {
        let mut rq = QueryBuilder::<Sqlite>::new(
            "SELECT b.id AS book_id, b.series_id, COALESCE(sm.title, s.name) AS series_title,
                    b.library_id, l.name AS library_name, l.allow_file_writes AS library_allow_file_writes,
                    COALESCE(bm.title, b.name) AS title, b.name, b.path,
                    m.status AS media_status, COALESCE(m.comment, '') AS comment,
                    b.file_size, b.file_last_modified, b.updated_at
             FROM book b
             JOIN series s ON s.id=b.series_id
             JOIN library l ON l.id=b.library_id
             JOIN media m ON m.book_id=b.id
             LEFT JOIN book_metadata bm ON bm.book_id=b.id
             LEFT JOIN series_metadata sm ON sm.series_id=s.id
             WHERE b.deleted_at IS NULL AND l.unavailable_at IS NULL AND m.status='READY'",
        );
        if let Some(ref lib) = library_id {
            rq.push(" AND b.library_id = ").push_bind(lib);
        }
        let candidates: Vec<MediaProblemDbRow> = rq
            .build_query_as()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;
        let stale = tokio::task::spawn_blocking(move || {
            let mut found = Vec::new();
            for row in candidates {
                let Ok(meta) = std::fs::metadata(&row.path) else {
                    continue;
                };
                let disk_size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
                let disk_mod = meta.modified().ok().map(|t| {
                    let dt: chrono::DateTime<Utc> = t.into();
                    (
                        dt.timestamp_millis(),
                        dt.to_rfc3339_opts(SecondsFormat::Millis, true),
                    )
                });
                let expected_ms = chrono::DateTime::parse_from_rfc3339(&row.file_last_modified)
                    .ok()
                    .map(|dt| dt.timestamp_millis());
                let size_changed = disk_size != row.file_size;
                let time_changed = match (disk_mod.as_ref().map(|(ms, _)| *ms), expected_ms) {
                    (Some(a), Some(b)) => a != b,
                    _ => false,
                };
                if size_changed || time_changed {
                    let reason = if size_changed {
                        format!("文件大小变化 {} → {}（未重扫）", row.file_size, disk_size)
                    } else {
                        "文件修改时间已变更（未重扫）".to_owned()
                    };
                    let mut item = MediaProblemItem::from(row);
                    item.media_status = "OUTDATED".to_owned();
                    item.comment = reason;
                    item.stale_on_disk = true;
                    item.disk_size = Some(disk_size);
                    item.disk_last_modified = disk_mod.map(|(_, s)| s);
                    found.push(item);
                }
            }
            found
        })
        .await
        .map_err(|error| ApiError(komga_core::AppError::Internal(error.to_string())))?;
        items.extend(stale);
        items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.book_id.cmp(&b.book_id))
        });
    }

    let total = items.len() as i64;
    let start = usize::try_from(page * size).unwrap_or(usize::MAX);
    let page_items: Vec<MediaProblemItem> =
        items.into_iter().skip(start).take(size as usize).collect();

    Ok(Json(json!({
        "content": page_items,
        "number": page,
        "size": size,
        "totalElements": total,
        "totalPages": total_pages(total, size),
    })))
}

#[derive(Deserialize)]
struct DuplicatesQuery {
    status: Option<String>,
    page: Option<u32>,
    size: Option<u32>,
}

#[derive(FromRow)]
struct DuplicateCopyRow {
    book_id: String,
    series_id: String,
    series_title: String,
    library_id: String,
    library_name: String,
    library_allow_file_writes: bool,
    title: String,
    name: String,
    path: String,
    file_size: i64,
    file_hash: String,
    file_fingerprint: String,
    created_at: String,
    pages_count: i64,
    rp_page: Option<i64>,
    rp_completed: Option<bool>,
    rp_read_at: Option<String>,
    any_user_read_progress: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DuplicateCopyDto {
    book_id: String,
    series_id: String,
    series_title: String,
    library_id: String,
    library_name: String,
    library_allow_file_writes: bool,
    title: String,
    name: String,
    path: String,
    file_size: i64,
    file_hash: String,
    file_fingerprint: String,
    created_at: String,
    pages_count: i64,
    has_read_progress: bool,
    any_user_read_progress: bool,
    read_progress: Option<Value>,
    recommended_keep: bool,
}

async fn duplicates(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<DuplicatesQuery>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&user)?;
    let status = match query
        .status
        .as_deref()
        .unwrap_or("confirmed")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "confirmed" => "confirmed",
        "pending" => "pending",
        other => {
            return Err(bad_request(&format!(
                "Invalid duplicates status '{other}', expected confirmed|pending"
            )));
        }
    };
    let (page, size) = page_params(query.page, query.size, 20);

    let (total, keys): (i64, Vec<(i64, String, i64)>) = if status == "confirmed" {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM (
                 SELECT 1 FROM book
                 WHERE deleted_at IS NULL AND file_hash <> ''
                 GROUP BY file_size, file_hash
                 HAVING COUNT(*) > 1
             )",
        )
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
        let keys = sqlx::query_as(
            "SELECT file_size, file_hash, COUNT(*) AS cnt
             FROM book
             WHERE deleted_at IS NULL AND file_hash <> ''
             GROUP BY file_size, file_hash
             HAVING COUNT(*) > 1
             ORDER BY (COUNT(*) - 1) * file_size DESC, file_size DESC, file_hash ASC
             LIMIT ? OFFSET ?",
        )
        .bind(size)
        .bind(page * size)
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
        (total, keys)
    } else {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM (
                 SELECT 1 FROM book
                 WHERE deleted_at IS NULL AND file_fingerprint <> ''
                 GROUP BY file_size, file_fingerprint
                 HAVING COUNT(*) > 1 AND SUM(CASE WHEN file_hash = '' THEN 1 ELSE 0 END) > 0
             )",
        )
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
        let keys = sqlx::query_as(
            "SELECT file_size, file_fingerprint, COUNT(*) AS cnt
             FROM book
             WHERE deleted_at IS NULL AND file_fingerprint <> ''
             GROUP BY file_size, file_fingerprint
             HAVING COUNT(*) > 1 AND SUM(CASE WHEN file_hash = '' THEN 1 ELSE 0 END) > 0
             ORDER BY file_size DESC, file_fingerprint ASC
             LIMIT ? OFFSET ?",
        )
        .bind(size)
        .bind(page * size)
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
        (total, keys)
    };

    let mut groups = Vec::with_capacity(keys.len());
    if !keys.is_empty() {
        let key_col = if status == "confirmed" {
            "b.file_hash"
        } else {
            "b.file_fingerprint"
        };
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT b.id AS book_id, b.series_id, COALESCE(sm.title, s.name) AS series_title,
                    b.library_id, l.name AS library_name, l.allow_file_writes AS library_allow_file_writes,
                    COALESCE(bm.title, b.name) AS title, b.name, b.path,
                    b.file_size, b.file_hash, b.file_fingerprint, b.created_at,
                    COALESCE(m.page_count, 0) AS pages_count,
                    rp.page AS rp_page, rp.completed AS rp_completed, rp.read_at AS rp_read_at,
                    EXISTS(SELECT 1 FROM read_progress rpa WHERE rpa.book_id=b.id) AS any_user_read_progress
             FROM book b
             JOIN series s ON s.id=b.series_id
             JOIN library l ON l.id=b.library_id
             LEFT JOIN book_metadata bm ON bm.book_id=b.id
             LEFT JOIN series_metadata sm ON sm.series_id=s.id
             LEFT JOIN media m ON m.book_id=b.id
             LEFT JOIN read_progress rp ON rp.book_id=b.id AND rp.user_id=",
        );
        qb.push_bind(&user.id)
            .push(" WHERE b.deleted_at IS NULL AND (");
        for (idx, (file_size, digest, _)) in keys.iter().enumerate() {
            if idx > 0 {
                qb.push(" OR ");
            }
            qb.push("(b.file_size = ")
                .push_bind(*file_size)
                .push(" AND ")
                .push(key_col)
                .push(" = ")
                .push_bind(digest)
                .push(")");
        }
        qb.push(")");
        let rows: Vec<DuplicateCopyRow> = qb
            .build_query_as()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;

        let mut by_group: HashMap<(i64, String), Vec<DuplicateCopyRow>> = HashMap::new();
        for row in rows {
            let key = if status == "confirmed" {
                (row.file_size, row.file_hash.clone())
            } else {
                (row.file_size, row.file_fingerprint.clone())
            };
            by_group.entry(key).or_default().push(row);
        }

        for (file_size, digest, _) in keys {
            let Some(mut copies) = by_group.remove(&(file_size, digest.clone())) else {
                continue;
            };
            // Recommendation priority: reading progress > earlier added > shorter path.
            copies.sort_by(|a, b| {
                b.any_user_read_progress
                    .cmp(&a.any_user_read_progress)
                    .then_with(|| a.created_at.cmp(&b.created_at))
                    .then_with(|| a.path.chars().count().cmp(&b.path.chars().count()))
                    .then_with(|| a.path.cmp(&b.path))
                    .then_with(|| a.book_id.cmp(&b.book_id))
            });
            let copy_count = copies.len() as i64;
            let extra_bytes = (copy_count - 1).max(0) * file_size;
            let keep_id = copies[0].book_id.clone();
            let title = copies[0].title.clone();
            let copy_dtos: Vec<DuplicateCopyDto> = copies
                .into_iter()
                .enumerate()
                .map(|(idx, c)| {
                    let read_progress = c.rp_page.map(|page| {
                        json!({
                            "page": page,
                            "completed": c.rp_completed.unwrap_or(false),
                            "readDate": c.rp_read_at,
                        })
                    });
                    DuplicateCopyDto {
                        book_id: c.book_id,
                        series_id: c.series_id,
                        series_title: c.series_title,
                        library_id: c.library_id,
                        library_name: c.library_name,
                        library_allow_file_writes: c.library_allow_file_writes,
                        title: c.title,
                        name: c.name,
                        path: c.path,
                        file_size: c.file_size,
                        file_hash: c.file_hash,
                        file_fingerprint: c.file_fingerprint,
                        created_at: c.created_at,
                        pages_count: c.pages_count,
                        has_read_progress: read_progress.is_some() || c.any_user_read_progress,
                        any_user_read_progress: c.any_user_read_progress,
                        read_progress,
                        recommended_keep: idx == 0,
                    }
                })
                .collect();
            groups.push(json!({
                "groupKey": format!("{file_size}:{digest}"),
                "status": status,
                "title": title,
                "fileSize": file_size,
                "copyCount": copy_count,
                "extraBytes": extra_bytes,
                "recommendedKeepBookId": keep_id,
                "copies": copy_dtos,
            }));
        }
    }

    Ok(Json(json!({
        "status": status,
        "content": groups,
        "number": page,
        "size": size,
        "totalElements": total,
        "totalPages": total_pages(total, size),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MissingPostersQuery {
    kind: Option<String>,
    reason: Option<String>,
    library_id: Option<String>,
    page: Option<u32>,
    size: Option<u32>,
}

#[derive(FromRow)]
struct MissingPosterRow {
    id: String,
    book_id: Option<String>,
    series_id: String,
    series_title: String,
    library_id: String,
    library_name: String,
    title: String,
    reason: String,
    luma_stddev: Option<f64>,
    error: Option<String>,
    media_status: Option<String>,
    cover_book_id: Option<String>,
}

async fn missing_posters(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<MissingPostersQuery>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&user)?;
    let kind = match query
        .kind
        .as_deref()
        .unwrap_or("book")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "book" => "book",
        "series" => "series",
        other => {
            return Err(bad_request(&format!(
                "Invalid kind '{other}', expected book|series"
            )));
        }
    };
    let reason = match query
        .reason
        .as_deref()
        .unwrap_or("all")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "all" => "all",
        "none" => "none",
        "failed" => "failed",
        "blank" => "blank",
        other => {
            return Err(bad_request(&format!(
                "Invalid reason '{other}', expected all|none|failed|blank"
            )));
        }
    };
    let library_id = query
        .library_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let (page, size) = page_params(query.page, query.size, 24);

    let (total, rows): (i64, Vec<MissingPosterRow>) = if kind == "book" {
        let gen_pred = has_own_generated_cover_sql("b", "m");
        let cte = format!(
            "WITH missing_books AS (
                SELECT b.id,
                       b.id AS book_id,
                       b.series_id,
                       COALESCE(sm.title, s.name) AS series_title,
                       b.library_id,
                       l.name AS library_name,
                       COALESCE(bm.title, b.name) AS title,
                       CASE
                           WHEN b.poster_status = 'FAILED' THEN 'failed'
                           WHEN b.poster_status = 'BLANK' THEN 'blank'
                           WHEN EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='book' AND ct.owner_id=b.id)
                                OR EXISTS(SELECT 1 FROM book_artwork ba WHERE ba.book_id=b.id)
                                OR {gen_pred}
                                THEN 'ok'
                           ELSE 'none'
                       END AS reason,
                       b.poster_luma_stddev AS luma_stddev,
                       b.poster_error AS error,
                       COALESCE(m.status, 'UNKNOWN') AS media_status,
                       b.id AS cover_book_id,
                       b.created_at
                FROM book b
                JOIN series s ON s.id=b.series_id
                JOIN library l ON l.id=b.library_id
                LEFT JOIN book_metadata bm ON bm.book_id=b.id
                LEFT JOIN series_metadata sm ON sm.series_id=s.id
                LEFT JOIN media m ON m.book_id=b.id
                WHERE b.deleted_at IS NULL
            )"
        );
        let mut cq = QueryBuilder::<Sqlite>::new(&cte);
        cq.push(" SELECT COUNT(*) FROM missing_books WHERE reason <> 'ok'");
        if reason != "all" {
            cq.push(" AND reason = ").push_bind(reason);
        }
        if let Some(ref lib) = library_id {
            cq.push(" AND library_id = ").push_bind(lib);
        }
        let total: i64 = cq
            .build_query_scalar()
            .fetch_one(&state.pools.reader)
            .await
            .map_err(db_error)?;

        let mut q = QueryBuilder::<Sqlite>::new(&cte);
        q.push(
            " SELECT id, book_id, series_id, series_title, library_id, library_name, title,
                     reason, luma_stddev, error, media_status, cover_book_id
              FROM missing_books WHERE reason <> 'ok'",
        );
        if reason != "all" {
            q.push(" AND reason = ").push_bind(reason);
        }
        if let Some(ref lib) = library_id {
            q.push(" AND library_id = ").push_bind(lib);
        }
        q.push(" ORDER BY created_at DESC, id ASC LIMIT ")
            .push_bind(size)
            .push(" OFFSET ")
            .push_bind(page * size);
        let rows: Vec<MissingPosterRow> = q
            .build_query_as()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;
        (total, rows)
    } else {
        let gen_pred = has_own_generated_cover_sql("cb", "cm");
        let cte = format!(
            "WITH series_pick AS (
                SELECT s.id,
                       s.library_id,
                       l.name AS library_name,
                       COALESCE(sm.title, s.name) AS title,
                       s.poster_status AS own_status,
                       s.poster_luma_stddev AS own_stddev,
                       s.poster_error AS own_error,
                       s.created_at,
                       (
                           EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='series' AND ct.owner_id=s.id)
                           OR EXISTS(SELECT 1 FROM series_artwork sa WHERE sa.series_id=s.id)
                       ) AS has_own,
                       CASE WHEN l.series_cover IN ('LAST', 'FIRST_UNREAD_OR_LAST') THEN (
                           SELECT b.id FROM book b LEFT JOIN book_metadata bm ON bm.book_id=b.id
                           WHERE b.series_id=s.id AND b.deleted_at IS NULL
                           ORDER BY COALESCE(bm.number_sort, b.number) DESC, b.number DESC, b.id DESC LIMIT 1
                       ) ELSE (
                           SELECT b.id FROM book b LEFT JOIN book_metadata bm ON bm.book_id=b.id
                           WHERE b.series_id=s.id AND b.deleted_at IS NULL
                           ORDER BY COALESCE(bm.number_sort, b.number) ASC, b.number ASC, b.id ASC LIMIT 1
                       ) END AS cover_book_id
                FROM series s
                JOIN library l ON l.id=s.library_id
                LEFT JOIN series_metadata sm ON sm.series_id=s.id
                WHERE s.deleted_at IS NULL
            ),
            missing_series AS (
                SELECT sp.id,
                       sp.cover_book_id AS book_id,
                       sp.id AS series_id,
                       sp.title AS series_title,
                       sp.library_id,
                       sp.library_name,
                       sp.title,
                       CASE
                           WHEN sp.has_own THEN
                               CASE sp.own_status
                                   WHEN 'FAILED' THEN 'failed'
                                   WHEN 'BLANK' THEN 'blank'
                                   ELSE 'ok'
                               END
                           WHEN cb.id IS NULL THEN 'none'
                           WHEN cb.poster_status = 'FAILED' THEN 'failed'
                           WHEN cb.poster_status = 'BLANK' THEN 'blank'
                           WHEN EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='book' AND ct.owner_id=cb.id)
                                OR EXISTS(SELECT 1 FROM book_artwork ba WHERE ba.book_id=cb.id)
                                OR {gen_pred}
                                THEN 'ok'
                           ELSE 'none'
                       END AS reason,
                       CASE WHEN sp.has_own THEN sp.own_stddev ELSE cb.poster_luma_stddev END AS luma_stddev,
                       CASE WHEN sp.has_own THEN sp.own_error ELSE cb.poster_error END AS error,
                       cm.status AS media_status,
                       sp.cover_book_id,
                       sp.created_at
                FROM series_pick sp
                LEFT JOIN book cb ON cb.id=sp.cover_book_id
                LEFT JOIN media cm ON cm.book_id=cb.id
            )"
        );
        let mut cq = QueryBuilder::<Sqlite>::new(&cte);
        cq.push(" SELECT COUNT(*) FROM missing_series WHERE reason <> 'ok'");
        if reason != "all" {
            cq.push(" AND reason = ").push_bind(reason);
        }
        if let Some(ref lib) = library_id {
            cq.push(" AND library_id = ").push_bind(lib);
        }
        let total: i64 = cq
            .build_query_scalar()
            .fetch_one(&state.pools.reader)
            .await
            .map_err(db_error)?;

        let mut q = QueryBuilder::<Sqlite>::new(&cte);
        q.push(
            " SELECT id, book_id, series_id, series_title, library_id, library_name, title,
                     reason, luma_stddev, error, media_status, cover_book_id
              FROM missing_series WHERE reason <> 'ok'",
        );
        if reason != "all" {
            q.push(" AND reason = ").push_bind(reason);
        }
        if let Some(ref lib) = library_id {
            q.push(" AND library_id = ").push_bind(lib);
        }
        q.push(" ORDER BY created_at DESC, id ASC LIMIT ")
            .push_bind(size)
            .push(" OFFSET ")
            .push_bind(page * size);
        let rows: Vec<MissingPosterRow> = q
            .build_query_as()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;
        (total, rows)
    };

    let content: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "kind": kind,
                "id": r.id,
                "bookId": r.book_id,
                "seriesId": r.series_id,
                "seriesTitle": r.series_title,
                "libraryId": r.library_id,
                "libraryName": r.library_name,
                "title": r.title,
                "reason": r.reason,
                "lumaStddev": r.luma_stddev,
                "error": r.error,
                "mediaStatus": r.media_status,
                "coverBookId": r.cover_book_id,
            })
        })
        .collect();

    Ok(Json(json!({
        "kind": kind,
        "reason": reason,
        "content": content,
        "number": page,
        "size": size,
        "totalElements": total,
        "totalPages": total_pages(total, size),
    })))
}

async fn enqueue_backfill(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require_admin(&user)?;
    let generated_pred = has_own_generated_cover_sql("b", "m");
    let pending_books: i64 = sqlx::query_scalar(&format!(
        "SELECT COUNT(*)
         FROM book b
         JOIN library l ON l.id=b.library_id
         LEFT JOIN media m ON m.book_id=b.id
         WHERE b.deleted_at IS NULL
           AND l.unavailable_at IS NULL
           AND b.poster_status IS NULL
           AND (
               EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='book' AND ct.owner_id=b.id AND ct.selected)
               OR EXISTS(SELECT 1 FROM book_artwork ba WHERE ba.book_id=b.id)
               OR {generated_pred}
           )"
    ))
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    state
        .jobs
        .enqueue(&Task::ScanBlankPosters, BACKGROUND_PRIORITY)
        .await
        .map_err(db_error)?;
    let _ = state.jobs.publish_status(&state.events).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "enqueued": true,
            "pendingBooks": pending_books,
        })),
    ))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RegenerateRequest {
    book_id: Option<String>,
}

async fn regenerate_missing_posters(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require_admin(&user)?;
    let req: RegenerateRequest = if body.is_empty() {
        RegenerateRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| bad_request("Invalid JSON request body"))?
    };

    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let enqueued_count = if let Some(book_id) = req
        .book_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM book WHERE id=? AND deleted_at IS NULL)",
        )
        .bind(book_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if !exists {
            return Err(missing());
        }
        enqueue_in(
            &mut tx,
            &Task::RegenerateBookThumbnail {
                book_id: book_id.to_owned(),
                for_bigger_result_only: false,
            },
            LOW_PRIORITY,
        )
        .await
        .map_err(db_error)?;
        1usize
    } else {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT b.id
             FROM book b
             JOIN library l ON l.id=b.library_id
             WHERE b.deleted_at IS NULL
               AND l.unavailable_at IS NULL
               AND b.poster_status IN ('FAILED', 'BLANK')
             ORDER BY b.id",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        let count = ids.len();
        for book_id in ids {
            enqueue_in(
                &mut tx,
                &Task::RegenerateBookThumbnail {
                    book_id,
                    for_bigger_result_only: false,
                },
                LOW_PRIORITY,
            )
            .await
            .map_err(db_error)?;
        }
        count
    };
    tx.commit().await.map_err(db_error)?;
    let _ = state.jobs.publish_status(&state.events).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "enqueuedCount": enqueued_count,
        })),
    ))
}

pub(crate) async fn run_blank_poster_backfill(
    state: &AppState,
    claim: &Claim,
) -> anyhow::Result<()> {
    let generated_pred = has_own_generated_cover_sql("b", "m");
    let mut book_ids: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT b.id
         FROM book b
         JOIN library l ON l.id=b.library_id
         LEFT JOIN media m ON m.book_id=b.id
         WHERE b.deleted_at IS NULL
           AND l.unavailable_at IS NULL
           AND b.poster_status IS NULL
           AND (
               EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='book' AND ct.owner_id=b.id AND ct.selected)
               OR EXISTS(SELECT 1 FROM book_artwork ba WHERE ba.book_id=b.id)
               OR {generated_pred}
           )
         ORDER BY b.id
         LIMIT ?"
    ))
    .bind((BACKFILL_BATCH_SIZE + 1) as i64)
    .fetch_all(&state.pools.reader)
    .await?;

    let has_more_books = book_ids.len() > BACKFILL_BATCH_SIZE;
    book_ids.truncate(BACKFILL_BATCH_SIZE);

    let mut preempted = false;
    let mut updated = 0_usize;
    let interval_ms = state.config.poster.backfill_interval_ms;

    for (idx, book_id) in book_ids.iter().enumerate() {
        let higher_priority: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM job WHERE failed_at_ms IS NULL AND priority > ?
             AND available_at_ms <= CAST(unixepoch('subsec') * 1000 AS INTEGER))",
        )
        .bind(claim.priority)
        .fetch_one(&state.pools.reader)
        .await?;
        if higher_priority {
            preempted = true;
            break;
        }
        if idx > 0 && interval_ms > 0 {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
        } else {
            tokio::task::yield_now().await;
        }

        if evaluate_book_poster_for_backfill(state, book_id).await? {
            updated += 1;
        }
    }

    let mut has_more_series = false;
    if !preempted && book_ids.is_empty() {
        let mut series_ids: Vec<String> = sqlx::query_scalar(
            "SELECT s.id
             FROM series s
             JOIN library l ON l.id=s.library_id
             WHERE s.deleted_at IS NULL
               AND l.unavailable_at IS NULL
               AND s.poster_status IS NULL
               AND (
                   EXISTS(SELECT 1 FROM custom_thumbnail ct WHERE ct.owner_kind='series' AND ct.owner_id=s.id AND ct.selected)
                   OR EXISTS(SELECT 1 FROM series_artwork sa WHERE sa.series_id=s.id)
               )
             ORDER BY s.id
             LIMIT ?",
        )
        .bind((BACKFILL_BATCH_SIZE + 1) as i64)
        .fetch_all(&state.pools.reader)
        .await?;
        has_more_series = series_ids.len() > BACKFILL_BATCH_SIZE;
        series_ids.truncate(BACKFILL_BATCH_SIZE);
        for (idx, series_id) in series_ids.iter().enumerate() {
            let higher_priority: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM job WHERE failed_at_ms IS NULL AND priority > ?
                 AND available_at_ms <= CAST(unixepoch('subsec') * 1000 AS INTEGER))",
            )
            .bind(claim.priority)
            .fetch_one(&state.pools.reader)
            .await?;
            if higher_priority {
                preempted = true;
                break;
            }
            if idx > 0 && interval_ms > 0 {
                tokio::time::sleep(Duration::from_millis(interval_ms)).await;
            } else {
                tokio::task::yield_now().await;
            }
            if evaluate_series_poster_for_backfill(state, series_id).await? {
                updated += 1;
            }
        }
    }

    if preempted || ((has_more_books || has_more_series) && updated > 0) {
        let mut tx = state.pools.writer.begin().await?;
        claim.guard(&mut tx).await?;
        enqueue_in(&mut tx, &Task::ScanBlankPosters, BACKGROUND_PRIORITY).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn evaluate_book_poster_for_backfill(
    state: &AppState,
    book_id: &str,
) -> anyhow::Result<bool> {
    let track = PosterTrack::Book {
        id: book_id.to_owned(),
        archive_revision: None,
    };
    let uploaded: Option<komga_db::custom_thumbnail::CustomThumbnail> = sqlx::query_as(
        "SELECT * FROM custom_thumbnail WHERE owner_kind='book' AND owner_id=? AND selected ORDER BY rowid LIMIT 1",
    )
    .bind(book_id)
    .fetch_optional(&state.pools.reader)
    .await?;
    if let Some(upload) = uploaded {
        let path = upload.path(&state.config.storage.data_dir)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => match state.imaging.luma_stddev_bytes(bytes.into()).await {
                Ok(stddev) => images::record_poster_stddev(state, &track, stddev).await,
                Err(error @ (ImageError::Render(_) | ImageError::TooLarge)) => {
                    images::record_poster_failure(state, &track, &error.to_string()).await;
                }
                Err(error) => return Err(error.into()),
            },
            Err(error) => {
                images::record_poster_failure(state, &track, &error.to_string()).await;
            }
        }
        return Ok(true);
    }

    let cover = state.scanner.book_cover(book_id).await?;
    let picture = match images::cover_source(state, cover).await {
        Ok(picture) => picture,
        Err(ImageRouteError::Image(
            error @ (ImageError::Changed | ImageError::Render(_) | ImageError::TooLarge),
        )) => {
            images::record_poster_failure(state, &track, &error.to_string()).await;
            return Ok(true);
        }
        Err(ImageRouteError::Image(error)) => return Err(error.into()),
        Err(ImageRouteError::Api(error)) => return Err(error.0.into()),
    };
    let revision: Option<String> = sqlx::query_scalar(
        "SELECT revision FROM catalog_thumbnail_choice WHERE owner_kind='book' AND owner_id=?",
    )
    .bind(book_id)
    .fetch_optional(&state.pools.reader)
    .await?;
    let picture = picture.with_cover_revision(revision);
    let width = images::thumbnail_width(state, &picture)
        .await
        .map_err(|e| e.0)?;
    let key = picture.key(Some(width));

    if let Some(cached) = state.imaging.cached_bytes(&key).await {
        match state.imaging.luma_stddev_bytes(cached).await {
            Ok(stddev) => {
                images::record_poster_stddev(state, &track, stddev).await;
                return Ok(true);
            }
            Err(ImageError::Render(_) | ImageError::TooLarge) => {}
            Err(error) => return Err(error.into()),
        }
    }

    match state
        .imaging
        .derived_as_tracked(picture, width, Priority::Cover, Format::Jpeg)
        .await
    {
        Ok((bytes, maybe_stddev)) => {
            let stddev = match maybe_stddev {
                Some(s) => s,
                None => state.imaging.luma_stddev_bytes(bytes).await?,
            };
            images::record_poster_stddev(state, &track, stddev).await;
            Ok(true)
        }
        Err(error @ (ImageError::Render(_) | ImageError::TooLarge | ImageError::Changed)) => {
            images::record_poster_failure(state, &track, &error.to_string()).await;
            Ok(true)
        }
        Err(error) => Err(error.into()),
    }
}

async fn evaluate_series_poster_for_backfill(
    state: &AppState,
    series_id: &str,
) -> anyhow::Result<bool> {
    let track = PosterTrack::Series {
        id: series_id.to_owned(),
    };
    let uploaded: Option<komga_db::custom_thumbnail::CustomThumbnail> = sqlx::query_as(
        "SELECT * FROM custom_thumbnail WHERE owner_kind='series' AND owner_id=? AND selected ORDER BY rowid LIMIT 1",
    )
    .bind(series_id)
    .fetch_optional(&state.pools.reader)
    .await?;
    if let Some(upload) = uploaded {
        let path = upload.path(&state.config.storage.data_dir)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => match state.imaging.luma_stddev_bytes(bytes.into()).await {
                Ok(stddev) => images::record_poster_stddev(state, &track, stddev).await,
                Err(error @ (ImageError::Render(_) | ImageError::TooLarge)) => {
                    images::record_poster_failure(state, &track, &error.to_string()).await;
                }
                Err(error) => return Err(error.into()),
            },
            Err(error) => {
                images::record_poster_failure(state, &track, &error.to_string()).await;
            }
        }
        return Ok(true);
    }

    let sidecar_path: Option<String> =
        sqlx::query_scalar("SELECT path FROM series_artwork WHERE series_id=?")
            .bind(series_id)
            .fetch_optional(&state.pools.reader)
            .await?;
    if let Some(path) = sidecar_path {
        match tokio::fs::read(&path).await {
            Ok(bytes) => match state.imaging.luma_stddev_bytes(bytes.into()).await {
                Ok(stddev) => images::record_poster_stddev(state, &track, stddev).await,
                Err(error @ (ImageError::Render(_) | ImageError::TooLarge)) => {
                    images::record_poster_failure(state, &track, &error.to_string()).await;
                }
                Err(error) => return Err(error.into()),
            },
            Err(error) => {
                images::record_poster_failure(state, &track, &error.to_string()).await;
            }
        }
        return Ok(true);
    }

    Ok(false)
}

#[derive(FromRow)]
struct LibraryStatsRow {
    id: String,
    name: String,
    root: String,
    unavailable: bool,
    book_count: i64,
    series_count: i64,
    page_count: i64,
    total_file_size_bytes: i64,
    last_scan_at: Option<String>,
    last_scan_status: Option<String>,
}

#[derive(Deserialize)]
struct StatsQuery {
    refresh: Option<bool>,
}

async fn stats(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<StatsQuery>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&user)?;
    let refresh = query.refresh.unwrap_or(false);

    if !refresh {
        let guard = state.admin_stats_cache.lock().await;
        if let Some(cached) = guard.as_ref()
            && cached.computed_at.elapsed() < STATS_CACHE_TTL
        {
            let mut value = cached.payload.clone();
            value["cached"] = json!(true);
            return Ok(Json(value));
        }
    }

    let (book_count, total_file_size_bytes, page_count): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(b.file_size), 0), COALESCE(SUM(COALESCE(m.page_count, 0)), 0)
         FROM book b LEFT JOIN media m ON m.book_id=b.id
         WHERE b.deleted_at IS NULL",
    )
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let series_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM series WHERE deleted_at IS NULL")
            .fetch_one(&state.pools.reader)
            .await
            .map_err(db_error)?;

    let libraries: Vec<LibraryStatsRow> = sqlx::query_as(
        "SELECT l.id, l.name, l.root, (l.unavailable_at IS NOT NULL) AS unavailable,
                COALESCE(bk.book_count, 0) AS book_count,
                COALESCE(sr.series_count, 0) AS series_count,
                COALESCE(bk.page_count, 0) AS page_count,
                COALESCE(bk.total_file_size_bytes, 0) AS total_file_size_bytes,
                l.last_scan_at, l.last_scan_status
         FROM library l
         LEFT JOIN (
             SELECT b.library_id, COUNT(*) AS book_count,
                    COALESCE(SUM(b.file_size), 0) AS total_file_size_bytes,
                    COALESCE(SUM(COALESCE(m.page_count, 0)), 0) AS page_count
             FROM book b LEFT JOIN media m ON m.book_id=b.id
             WHERE b.deleted_at IS NULL
             GROUP BY b.library_id
         ) bk ON bk.library_id = l.id
         LEFT JOIN (
             SELECT library_id, COUNT(*) AS series_count
             FROM series
             WHERE deleted_at IS NULL
             GROUP BY library_id
         ) sr ON sr.library_id = l.id
         ORDER BY l.name COLLATE KOMGA_SORT, l.id",
    )
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let format_rows: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(m.media_type, ''), 'unknown') AS media_type,
                COUNT(*), COALESCE(SUM(b.file_size), 0)
         FROM book b LEFT JOIN media m ON m.book_id=b.id
         WHERE b.deleted_at IS NULL
         GROUP BY 1
         ORDER BY 2 DESC, 1 ASC",
    )
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let cache_dir = state.config.storage.cache_dir.clone();
    let lib_roots: Vec<(String, String)> = libraries
        .iter()
        .map(|l| (l.id.clone(), l.root.clone()))
        .collect();

    let (cache_size_bytes, volumes) = tokio::task::spawn_blocking(move || {
        let cache_size = dir_size_bytes(&cache_dir);
        let mut by_dev: BTreeMap<u64, (String, Vec<String>, komga_archive::sys::VolumeSpace)> =
            BTreeMap::new();
        for (lib_id, root) in lib_roots {
            if let Some(space) = komga_archive::sys::volume_space(Path::new(&root)) {
                by_dev
                    .entry(space.device_id)
                    .and_modify(|(_, ids, _)| ids.push(lib_id.clone()))
                    .or_insert_with(|| (root, vec![lib_id], space));
            }
        }
        let volumes: Vec<Value> = by_dev
            .into_values()
            .map(|(path, library_ids, space)| {
                json!({
                    "path": path,
                    "libraryIds": library_ids,
                    "totalBytes": space.total_bytes,
                    "availableBytes": space.available_bytes,
                    "freeBytes": space.free_bytes,
                    "usedBytes": space.total_bytes.saturating_sub(space.free_bytes),
                })
            })
            .collect();
        (cache_size, volumes)
    })
    .await
    .map_err(|error| ApiError(komga_core::AppError::Internal(error.to_string())))?;

    let (cache_hits, cache_misses) = state.imaging.cache_stats();
    let rss_bytes = komga_archive::sys::process_rss_bytes();
    let now_dt: chrono::DateTime<Utc> = SystemTime::now().into();
    let generated_at = now_dt.to_rfc3339_opts(SecondsFormat::Millis, true);

    let library_dtos: Vec<Value> = libraries
        .into_iter()
        .map(|l| {
            json!({
                "id": l.id,
                "name": l.name,
                "root": l.root,
                "unavailable": l.unavailable,
                "bookCount": l.book_count,
                "seriesCount": l.series_count,
                "pageCount": l.page_count,
                "totalFileSizeBytes": l.total_file_size_bytes,
                "lastScanAt": l.last_scan_at,
                "lastScanStatus": l.last_scan_status,
            })
        })
        .collect();
    let format_dtos: Vec<Value> = format_rows
        .into_iter()
        .map(|(media_type, count, size_bytes)| {
            json!({
                "mediaType": media_type,
                "bookCount": count,
                "totalFileSizeBytes": size_bytes,
            })
        })
        .collect();

    let payload = json!({
        "generatedAt": generated_at,
        "cacheTtlSeconds": STATS_CACHE_TTL.as_secs(),
        "cached": false,
        "totals": {
            "bookCount": book_count,
            "seriesCount": series_count,
            "pageCount": page_count,
            "totalFileSizeBytes": total_file_size_bytes,
        },
        "libraries": library_dtos,
        "formats": format_dtos,
        "cache": {
            "dir": state.config.storage.cache_dir.to_string_lossy(),
            "sizeBytes": cache_size_bytes,
            "maxBytes": state.config.storage.cache_max_bytes,
            "hits": cache_hits,
            "misses": cache_misses,
        },
        "volumes": volumes,
        "process": {
            "rssBytes": rss_bytes,
            "uptimeSeconds": state.started_at.elapsed().as_secs(),
            "version": env!("CARGO_PKG_VERSION"),
            "commit": option_env!("KOMGA_RS_GIT_COMMIT").unwrap_or("unknown"),
            "buildTime": option_env!("KOMGA_RS_BUILD_TIME")
                .or(option_env!("KOMGA_RS_GIT_COMMIT_TIME"))
                .unwrap_or("unknown"),
        },
    });

    {
        let mut guard = state.admin_stats_cache.lock().await;
        *guard = Some(CachedStats {
            computed_at: Instant::now(),
            payload: payload.clone(),
        });
    }

    Ok(Json(payload))
}

async fn series_readers(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    require_admin(&user)?;
    let reader_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT rp.user_id)
         FROM read_progress rp
         JOIN book b ON b.id = rp.book_id
         WHERE b.series_id = ?",
    )
    .bind(id)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok(Json(json!({ "readerCount": reader_count })))
}

fn dir_size_bytes(root: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut total = 0_u64;
    let mut stack = vec![entries];
    while let Some(iter) = stack.pop() {
        for entry in iter.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir()
                && let Ok(sub) = std::fs::read_dir(entry.path())
            {
                stack.push(sub);
            }
        }
    }
    total
}
