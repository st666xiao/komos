pub mod art;
mod finished;

use axum::{
    Extension, Json, Router,
    extract::{Query, State},
    middleware,
    routing::get,
};
use chrono::{Duration, SecondsFormat, Utc};
use komga_core::AuthUser;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Sqlite};
use std::collections::HashMap;

use crate::{
    compat::{authenticate, db_error},
    error::ApiError,
    state::AppState,
};

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/home/following", get(following))
        .route("/api/rr/v1/home/finished", get(finished))
        .route("/api/rr/v1/home/art", get(art::get_home_art))
        .route("/api/rr/v1/me/finished-count", get(finished::count))
        .route("/api/rr/v1/me/finished-months", get(finished::months))
        .route("/api/rr/v1/me/finished", get(finished::list))
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct HomeParams {
    days: Option<i64>,
    limit: Option<usize>,
    library_id: Option<String>,
}

impl HomeParams {
    fn days(&self) -> i64 {
        self.days.unwrap_or(30).clamp(1, 365)
    }

    fn limit(&self, default: usize) -> usize {
        self.limit.unwrap_or(default).clamp(1, 50)
    }

    fn libraries(&self) -> Vec<String> {
        self.library_id
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(ToOwned::to_owned)
            .collect()
    }
}

fn cutoff_iso(days: i64) -> String {
    (Utc::now() - Duration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn push_series_access<'a>(q: &mut QueryBuilder<'a, Sqlite>, user: &'a AuthUser) {
    if !user.is_admin() && !user.shared_all_libraries {
        q.push(" AND EXISTS (SELECT 1 FROM user_library_access a WHERE a.user_id = ")
            .push_bind(&user.id)
            .push(" AND a.library_id = s.library_id)");
    }
    // Same rules as catalog::SCOPE: age and label restrictions apply to admins too.
    {
        let allow_only = user.age_restriction_allow_only.unwrap_or(false);
        if let Some(age) = user.age_restriction {
            if allow_only {
                q.push(" AND ((sm.age_rating IS NOT NULL AND sm.age_rating <= ")
                    .push_bind(age)
                    .push(") OR EXISTS (SELECT 1 FROM user_label_restriction u JOIN series_sharing_label sl ON lower(trim(sl.label))=lower(trim(u.label)) WHERE u.user_id=")
                    .push_bind(&user.id)
                    .push(" AND u.allow=1 AND sl.series_id=s.id))");
            } else {
                q.push(" AND NOT coalesce(sm.age_rating >= ")
                    .push_bind(age)
                    .push(", 0)");
            }
        }
        q.push(" AND (NOT EXISTS (SELECT 1 FROM user_label_restriction u WHERE u.user_id=")
            .push_bind(&user.id)
            .push(" AND u.allow=1)");
        if let Some(age) = user.age_restriction.filter(|_| allow_only) {
            q.push(" OR (sm.age_rating IS NOT NULL AND sm.age_rating <= ")
                .push_bind(age)
                .push(")");
        }
        q.push(" OR EXISTS (SELECT 1 FROM user_label_restriction u JOIN series_sharing_label sl ON lower(trim(sl.label))=lower(trim(u.label)) WHERE u.user_id=")
            .push_bind(&user.id)
            .push(" AND u.allow=1 AND sl.series_id=s.id))")
            .push(" AND NOT EXISTS (SELECT 1 FROM user_label_restriction u JOIN series_sharing_label sl ON lower(trim(sl.label))=lower(trim(u.label)) WHERE u.user_id=")
            .push_bind(&user.id)
            .push(" AND u.allow=0 AND sl.series_id=s.id)");
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FollowingItem {
    series_id: String,
    series_title: String,
    library_id: String,
    new_count: usize,
    unit: &'static str,
    first_new_book_id: String,
    first_new_created_at: String,
    first_new_number: String,
    last_new_number: String,
    latest_new_at: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FollowingResponse {
    total: usize,
    days: i64,
    items: Vec<FollowingItem>,
}

#[derive(Debug, FromRow)]
struct FollowingRow {
    series_id: String,
    series_title: String,
    library_id: String,
    book_id: String,
    book_name: String,
    book_title: String,
    book_number: String,
    number_sort: f64,
    book_seq: i64,
    created_at: String,
}

fn looks_like_chapter(title: &str, name: &str) -> bool {
    let combined = format!("{title} {name}").to_lowercase();
    let has_volume = combined.contains('卷') || combined.contains("vol");
    if has_volume {
        return false;
    }
    combined.contains('话')
        || combined.contains('話')
        || combined.contains("chapter")
        || combined.contains("ch.")
        || combined.contains("ep.")
}

async fn following(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HomeParams>,
) -> Result<Json<FollowingResponse>, ApiError> {
    let days = params.days();
    let limit = params.limit(12);
    let libraries = params.libraries();
    let cutoff = cutoff_iso(days);

    let mut q = QueryBuilder::new(
        "WITH user_read_series AS MATERIALIZED (
            SELECT DISTINCT b.series_id
            FROM read_progress rp
            JOIN book b ON b.id = rp.book_id
            WHERE rp.user_id = ",
    );
    q.push_bind(&user.id)
        .push(
            " AND b.deleted_at IS NULL
        )
        SELECT b.series_id,
               COALESCE(NULLIF(sm.title, ''), s.name) AS series_title,
               s.library_id,
               b.id AS book_id,
               b.name AS book_name,
               COALESCE(bm.title, '') AS book_title,
               COALESCE(NULLIF(bm.number, ''), CAST(b.number AS TEXT)) AS book_number,
               COALESCE(bm.number_sort, CAST(b.number AS REAL)) AS number_sort,
               b.number AS book_seq,
               b.created_at
        FROM user_read_series urs
        CROSS JOIN series s ON s.id = urs.series_id
        LEFT JOIN series_metadata sm ON sm.series_id = s.id
        CROSS JOIN book b ON b.series_id = s.id
        CROSS JOIN media m ON m.book_id = b.id
        LEFT JOIN book_metadata bm ON bm.book_id = b.id
        WHERE s.deleted_at IS NULL
          AND b.deleted_at IS NULL
          AND +m.status = 'READY'
          AND b.created_at >= ",
        )
        .push_bind(&cutoff)
        .push(" AND NOT EXISTS (SELECT 1 FROM user_series_state hs WHERE hs.user_id = ")
        .push_bind(&user.id)
        .push(" AND hs.series_id = s.id AND hs.hidden = 1)")
        .push(" AND NOT EXISTS (SELECT 1 FROM user_book_state hb WHERE hb.user_id = ")
        .push_bind(&user.id)
        .push(" AND hb.book_id = b.id AND hb.hidden = 1)")
        .push(" AND NOT EXISTS (SELECT 1 FROM read_progress rp WHERE rp.book_id = b.id AND rp.user_id = ")
        .push_bind(&user.id)
        .push(")");

    push_series_access(&mut q, &user);

    if !libraries.is_empty() {
        let libs_json = serde_json::to_string(&libraries).unwrap_or_else(|_| "[]".into());
        q.push(" AND s.library_id IN (SELECT value FROM json_each(")
            .push_bind(libs_json)
            .push("))");
    }

    let rows: Vec<FollowingRow> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut grouped: HashMap<String, Vec<FollowingRow>> = HashMap::new();
    for row in rows {
        grouped.entry(row.series_id.clone()).or_default().push(row);
    }

    let mut items: Vec<FollowingItem> = grouped
        .into_values()
        .map(|mut books| {
            books.sort_by(|a, b| {
                a.number_sort
                    .total_cmp(&b.number_sort)
                    .then_with(|| a.book_seq.cmp(&b.book_seq))
                    .then_with(|| a.created_at.cmp(&b.created_at))
                    .then_with(|| a.book_id.cmp(&b.book_id))
            });
            let latest_new_at = books
                .iter()
                .map(|b| b.created_at.as_str())
                .max()
                .unwrap_or("")
                .to_owned();
            let chapter_mode = books
                .iter()
                .all(|b| looks_like_chapter(&b.book_title, &b.book_name));
            let first = &books[0];
            let last = &books[books.len() - 1];
            FollowingItem {
                series_id: first.series_id.clone(),
                series_title: first.series_title.clone(),
                library_id: first.library_id.clone(),
                new_count: books.len(),
                unit: if chapter_mode { "chapter" } else { "volume" },
                first_new_book_id: first.book_id.clone(),
                first_new_created_at: first.created_at.clone(),
                first_new_number: first.book_number.clone(),
                last_new_number: last.book_number.clone(),
                latest_new_at,
            }
        })
        .collect();

    items.sort_by(|a, b| {
        b.latest_new_at
            .cmp(&a.latest_new_at)
            .then_with(|| a.series_id.cmp(&b.series_id))
    });
    let total = items.len();
    items.truncate(limit);

    Ok(Json(FollowingResponse { total, days, items }))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FinishedItem {
    book_id: String,
    series_id: String,
    library_id: String,
    book_title: String,
    series_title: String,
    book_number: String,
    finished_at: String,
    next_status: &'static str,
    next_book_id: Option<String>,
    next_book_number: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FinishedResponse {
    total: usize,
    days: i64,
    items: Vec<FinishedItem>,
}

#[derive(Debug, FromRow)]
struct FinishedRow {
    book_id: String,
    series_id: String,
    library_id: String,
    book_title: String,
    series_title: String,
    book_number: String,
    number_sort: f64,
    book_seq: i64,
    finished_at: String,
    series_status: String,
    is_oneshot: i64,
}

#[derive(Debug, FromRow)]
struct NextCandidateRow {
    book_id: String,
    book_number: String,
    completed: Option<i64>,
}

async fn finished(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HomeParams>,
) -> Result<Json<FinishedResponse>, ApiError> {
    let days = params.days();
    let limit = params.limit(6);
    let libraries = params.libraries();
    let cutoff = cutoff_iso(days);

    let mut q = QueryBuilder::new(
        "SELECT rp.book_id,
                b.series_id,
                s.library_id,
                COALESCE(NULLIF(bm.title, ''), b.name) AS book_title,
                COALESCE(NULLIF(sm.title, ''), s.name) AS series_title,
                COALESCE(NULLIF(bm.number, ''), CAST(b.number AS TEXT)) AS book_number,
                COALESCE(bm.number_sort, CAST(b.number AS REAL)) AS number_sort,
                b.number AS book_seq,
                rp.read_at AS finished_at,
                COALESCE(sm.status, '') AS series_status,
                (s.oneshot OR b.oneshot) AS is_oneshot
         FROM read_progress rp
         CROSS JOIN book b ON b.id = rp.book_id
         CROSS JOIN media m ON m.book_id = b.id
         CROSS JOIN series s ON s.id = b.series_id
         LEFT JOIN series_metadata sm ON sm.series_id = s.id
         LEFT JOIN book_metadata bm ON bm.book_id = b.id
         WHERE rp.user_id = ",
    );
    q.push_bind(&user.id)
        .push(" AND rp.completed = 1 AND rp.read_at >= ")
        .push_bind(&cutoff)
        .push(" AND b.deleted_at IS NULL AND s.deleted_at IS NULL AND +m.status = 'READY'")
        .push(" AND NOT EXISTS (SELECT 1 FROM user_series_state hs WHERE hs.user_id = ")
        .push_bind(&user.id)
        .push(" AND hs.series_id = s.id AND hs.hidden = 1)")
        .push(" AND NOT EXISTS (SELECT 1 FROM user_book_state hb WHERE hb.user_id = ")
        .push_bind(&user.id)
        .push(" AND hb.book_id = b.id AND hb.hidden = 1)");

    push_series_access(&mut q, &user);

    if !libraries.is_empty() {
        let libs_json = serde_json::to_string(&libraries).unwrap_or_else(|_| "[]".into());
        q.push(" AND s.library_id IN (SELECT value FROM json_each(")
            .push_bind(libs_json)
            .push("))");
    }
    q.push(" ORDER BY rp.read_at DESC, rp.book_id ASC");

    let rows: Vec<FinishedRow> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let total = rows.len();
    let mut items = Vec::with_capacity(limit.min(total));

    for row in rows.into_iter().take(limit) {
        let next: Option<NextCandidateRow> = sqlx::query_as(
            "SELECT b.id AS book_id,
                    COALESCE(NULLIF(bm.number, ''), CAST(b.number AS TEXT)) AS book_number,
                    rp.completed AS completed
             FROM book b
             CROSS JOIN media m ON m.book_id = b.id
             LEFT JOIN book_metadata bm ON bm.book_id = b.id
             LEFT JOIN read_progress rp ON rp.book_id = b.id AND rp.user_id = ?1
             WHERE b.series_id = ?2
               AND b.deleted_at IS NULL
               AND +m.status = 'READY'
               AND NOT EXISTS (
                 SELECT 1 FROM user_book_state hb
                 WHERE hb.user_id = ?1 AND hb.book_id = b.id AND hb.hidden = 1
               )
               AND (
                 COALESCE(bm.number_sort, CAST(b.number AS REAL)) > ?3
                 OR (COALESCE(bm.number_sort, CAST(b.number AS REAL)) = ?3 AND b.number > ?4)
                 OR (COALESCE(bm.number_sort, CAST(b.number AS REAL)) = ?3 AND b.number = ?4 AND b.id > ?5)
               )
               AND (rp.book_id IS NULL OR rp.completed = 0)
             ORDER BY COALESCE(bm.number_sort, CAST(b.number AS REAL)) ASC, b.number ASC, b.id ASC
             LIMIT 1",
        )
        .bind(&user.id)
        .bind(&row.series_id)
        .bind(row.number_sort)
        .bind(row.book_seq)
        .bind(&row.book_id)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?;

        let (next_status, next_book_id, next_book_number) = match next {
            Some(cand) => match cand.completed {
                None => ("unread_next", Some(cand.book_id), Some(cand.book_number)),
                Some(_) => ("reading_next", Some(cand.book_id), Some(cand.book_number)),
            },
            None if row.series_status == "ENDED" || row.is_oneshot != 0 => ("ended", None, None),
            None => ("awaiting_next", None, None),
        };

        items.push(FinishedItem {
            book_id: row.book_id,
            series_id: row.series_id,
            library_id: row.library_id,
            book_title: row.book_title,
            series_title: row.series_title,
            book_number: row.book_number,
            finished_at: row.finished_at,
            next_status,
            next_book_id,
            next_book_number,
        });
    }

    Ok(Json(FinishedResponse { total, days, items }))
}
