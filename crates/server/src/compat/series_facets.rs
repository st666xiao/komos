use super::{bad_request, catalog, db_error, forbidden};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Extension, Query, State},
};
use catalog::{Kind, List, Match, Search};
use komga_core::AuthUser;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};
use std::collections::BTreeMap;

const COMPLETE: &str = "coalesce(sm.status='ENDED' AND sm.total_book_count=s.book_count,0)";
const COVER_ANIMATION: &str = "EXISTS(SELECT 1 FROM ext_series_motion c WHERE c.series_id=s.id)";
pub(super) const RELEASE_DATE: &str = "CASE
    WHEN EXISTS (SELECT 1 FROM rr_excluded_books x WHERE x.series_id=s.id) THEN (
        SELECT min(bm.release_date) FROM book b JOIN book_metadata bm ON bm.book_id=b.id
        WHERE b.series_id=s.id AND b.id NOT IN (SELECT id FROM rr_excluded_books)
    )
    ELSE agg.release_date
END";
const BOOK_FORMAT: &str = "CASE
    WHEN lower(substr(b.path,-4)) IN ('.cbz','.zip','.cbr','.rar','.cb7','.cbt','.tar','.pdf')
        THEN upper(substr(b.path,-3))
    WHEN lower(substr(b.path,-5))='.epub' THEN 'EPUB'
    WHEN lower(substr(b.path,-3))='.7z' THEN '7Z'
END";
const DIMENSIONS: &[&str] = &[
    "seriesStatus",
    "publisher",
    "tag",
    "genre",
    "author",
    "language",
    "ageRating",
    "releaseYear",
    "format",
    "complete",
    "coverAnimation",
    "readStatus",
    "aiGenerated",
];

#[derive(Serialize)]
struct FacetOption {
    value: Value,
    count: i64,
}

#[derive(Serialize)]
pub(super) struct Counts {
    facets: BTreeMap<String, Vec<FacetOption>>,
    total: i64,
}

fn room_list(mut params: List) -> List {
    params.room_series = true;
    params.deleted = Some(params.deleted.unwrap_or(false));
    params
}

pub(super) fn room_scope(user: &AuthUser) -> QueryBuilder<'_, Sqlite> {
    let mut q = catalog::hidden_scope(user, false);
    q.push(
        ", rr_excluded_books AS MATERIALIZED (
        SELECT b.id,b.series_id FROM book b CROSS JOIN viewer v
        WHERE b.deleted_at IS NOT NULL OR b.id IN (SELECT book_id FROM hidden_books) OR NOT ",
    )
    .push(catalog::BOOK_LIBRARY_ACCESS)
    .push(")");
    q
}

pub(super) fn join_aggregation(q: &mut QueryBuilder<'_, Sqlite>, room: bool) {
    q.push(" LEFT JOIN series_book_metadata_aggregation agg ON agg.series_id=s.id");
    if room {
        // Preserve imported aggregate-only metadata when every source book is visible.
        q.push(" AND NOT EXISTS (SELECT 1 FROM rr_excluded_books x WHERE x.series_id=s.id)");
    }
}

fn push_release_year(q: &mut QueryBuilder<'_, Sqlite>) {
    q.push("CAST(strftime('%Y',")
        .push(RELEASE_DATE)
        .push(") AS INTEGER)");
}

pub(super) async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
    Json(search): Json<Search>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        catalog::list(
            &state,
            &user,
            Kind::Series,
            Match::All,
            &room_list(params),
            &search,
        )
        .await?
        .json(),
    ))
}

/// Keep library and collection constraints in the option universe. Under an
/// OR, all branches must be able to supply their own scope constraints.
fn scope_condition(condition: &Value) -> Option<Value> {
    if condition.get("libraryId").is_some() || condition.get("collectionId").is_some() {
        return Some(condition.clone());
    }
    if let Some(children) = condition["allOf"].as_array() {
        let constraints: Vec<_> = children.iter().filter_map(scope_condition).collect();
        if !constraints.is_empty() {
            return Some(json!({"allOf":constraints}));
        }
    }
    if let Some(children) = condition["anyOf"].as_array()
        && !children.is_empty()
    {
        let constraints: Option<Vec<_>> = children.iter().map(scope_condition).collect();
        return constraints.map(|constraints| json!({"anyOf":constraints}));
    }
    None
}

pub(super) async fn facets(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
    Json(search): Json<Search>,
) -> Result<Json<Counts>, ApiError> {
    let params = room_list(params);
    let scope = Search {
        condition: search.condition.as_ref().and_then(scope_condition),
        ..Search::default()
    };
    let mut q = room_scope(&user);
    if params.wall_feed == Some(catalog::WallFeed::OnDeck) {
        catalog::wall_deck(&mut q, &params);
    }
    q.push(
        ", baseline AS MATERIALIZED (
        SELECT s.id,
            coalesce(sm.status,'ONGOING') AS status,
            nullif(sm.publisher,'') AS publisher,
            nullif(sm.language,'') AS language,
            CAST(sm.age_rating AS TEXT) AS age_rating,
            CAST(",
    );
    push_release_year(&mut q);
    q.push(
        " AS TEXT) AS release_year,
            agg.tags_json AS tags_json,
            ",
    )
    .push(COMPLETE)
    .push(
        " AS complete,
            ",
    )
    .push(COVER_ANIMATION)
    .push(
        " AS has_motion,
            ",
    )
    .push(catalog::SERIES_READ_STATUS)
    .push(" AS read_status, ");
    push_ai_generated(&mut q);
    q.push(" AS ai_generated, (1=1");
    if let Some(publisher) = &params.publisher {
        q.push(" AND lower(sm.publisher)=lower(")
            .push_bind(publisher)
            .push(")");
    }
    catalog::apply_search(
        &mut q,
        Kind::Series,
        &search,
        params.search.as_deref(),
        Some(user.is_admin()),
    )?;
    q.push(") AS is_match FROM series s LEFT JOIN series_metadata sm ON sm.series_id=s.id");
    join_aggregation(&mut q, true);
    q.push(
        " WHERE s.id IN (SELECT id FROM series_scope)
        AND s.id NOT IN (SELECT series_id FROM hidden_series)
        AND s.deleted_at IS ",
    );
    if params.deleted == Some(true) {
        q.push("NOT ");
    }
    q.push("NULL");
    catalog::apply_library_filter(&mut q, &params, "s");
    catalog::apply_wall_feed(&mut q, Kind::Series, params.wall_feed);
    catalog::apply_search(&mut q, Kind::Series, &scope, None, Some(user.is_admin()))?;

    // Group each dimension separately before joining the small result sets.
    // The dimensions sourced from books deduplicate contributions by series.
    q.push("), live_books AS MATERIALIZED (
            SELECT b.id, b.series_id, l.is_match, ").push(BOOK_FORMAT).push(" AS format
            FROM baseline l CROSS JOIN book b ON b.series_id=l.id
            WHERE b.id NOT IN (SELECT id FROM rr_excluded_books)
        ), tags(tag, series_id, is_match) AS (
            SELECT t.tag, l.id, l.is_match FROM baseline l CROSS JOIN series_tag t ON t.series_id=l.id
            UNION ALL
            SELECT t.value, l.id, l.is_match FROM baseline l CROSS JOIN json_each(l.tags_json) t WHERE t.type='text'
            UNION ALL
            SELECT t.tag, b.series_id, b.is_match FROM live_books b CROSS JOIN book_tag t ON t.book_id=b.id
        )
        SELECT 'total', NULL, NULL, count(*) FROM baseline WHERE is_match
        UNION ALL
        SELECT 'seriesStatus', status, NULL, sum(is_match IS TRUE) FROM baseline GROUP BY status
        UNION ALL
        SELECT 'publisher', publisher, NULL, sum(is_match IS TRUE) FROM baseline WHERE publisher IS NOT NULL GROUP BY publisher
        UNION ALL
        SELECT 'language', language, NULL, sum(is_match IS TRUE) FROM baseline WHERE language IS NOT NULL GROUP BY language
        UNION ALL
        SELECT 'ageRating', age_rating, NULL, sum(is_match IS TRUE) FROM baseline GROUP BY age_rating
        UNION ALL
        SELECT 'releaseYear', release_year, NULL, sum(is_match IS TRUE)
            FROM baseline WHERE release_year IS NOT NULL GROUP BY release_year
        UNION ALL
        SELECT 'tag', tag, NULL, count(DISTINCT CASE WHEN is_match THEN series_id END)
            FROM tags GROUP BY tag
        UNION ALL
        SELECT 'genre', g.genre, NULL, sum(l.is_match IS TRUE)
            FROM baseline l CROSS JOIN series_genre g ON g.series_id=l.id GROUP BY g.genre
        UNION ALL
        SELECT 'author', min(a.name), min(a.role), count(DISTINCT CASE WHEN b.is_match THEN b.series_id END)
            FROM live_books b CROSS JOIN book_author a ON a.book_id=b.id GROUP BY lower(a.name), lower(a.role)
        UNION ALL
        SELECT 'format', format, NULL, count(DISTINCT CASE WHEN is_match THEN series_id END)
            FROM live_books WHERE format IS NOT NULL GROUP BY format
        UNION ALL
        SELECT 'complete', 'true', NULL, count(*) FROM baseline WHERE complete AND is_match
        UNION ALL
        SELECT 'coverAnimation', 'true', NULL, count(*) FROM baseline WHERE has_motion AND is_match
        UNION ALL
        SELECT 'readStatus', read_status, NULL, sum(is_match IS TRUE) FROM baseline GROUP BY read_status
        UNION ALL
        SELECT 'aiGenerated', 'true', NULL, count(*) FROM baseline WHERE ai_generated AND is_match");
    if user.is_admin() {
        q.push(" UNION ALL SELECT 'sharingLabel', sl.label, NULL, sum(l.is_match IS TRUE)
                 FROM baseline l CROSS JOIN series_sharing_label sl ON sl.series_id=l.id GROUP BY sl.label");
    }
    q.push(" ORDER BY 1, 2, 3");
    let rows: Vec<(String, Option<String>, Option<String>, i64)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut counts = Counts {
        facets: DIMENSIONS
            .iter()
            .map(|key| (key.to_string(), Vec::new()))
            .collect(),
        total: 0,
    };
    if user.is_admin() {
        counts.facets.insert("sharingLabel".into(), Vec::new());
    }
    for (dimension, value, role, count) in rows {
        if dimension == "total" {
            counts.total = count;
            continue;
        }
        let value = if dimension == "author" {
            json!({"name":value,"role":role})
        } else {
            json!(value)
        };
        counts
            .facets
            .entry(dimension)
            .or_default()
            .push(FacetOption { value, count });
    }
    for (dimension, values) in [
        (
            "seriesStatus",
            &["ONGOING", "ENDED", "ABANDONED", "HIATUS"][..],
        ),
        ("readStatus", &["UNREAD", "IN_PROGRESS", "READ"][..]),
        ("complete", &["true"][..]),
        ("coverAnimation", &["true"][..]),
        ("aiGenerated", &["true"][..]),
    ] {
        let options = counts.facets.entry(dimension.into()).or_default();
        for &value in values {
            if !options.iter().any(|option| option.value == value) {
                options.push(FacetOption {
                    value: json!(value),
                    count: 0,
                });
            }
        }
    }
    Ok(Json(counts))
}

fn push_ai_generated(q: &mut QueryBuilder<'_, Sqlite>) {
    q.push(
        "EXISTS(
        SELECT 1 FROM (
            SELECT book.id, book.name, coalesce(bm.title,'') AS title, book.series_id
            FROM book LEFT JOIN book_metadata bm ON bm.book_id=book.id
            WHERE book.id NOT IN (SELECT id FROM rr_excluded_books)
        ) b WHERE b.series_id=s.id AND ",
    )
    .push(crate::m5_search::AI_MATCH)
    .push(")");
}

pub(super) fn apply_condition<'a>(
    q: &mut QueryBuilder<'a, Sqlite>,
    field: &str,
    operator: &str,
    value: Option<&'a Value>,
    is_admin: bool,
) -> Result<bool, ApiError> {
    if field == "sharingLabel" && !is_admin {
        return Err(forbidden());
    }
    match field {
        "complete" | "coverAnimation" | "aiGenerated" => {
            let value = match operator {
                "isTrue" => true,
                "isFalse" => false,
                _ => return Err(bad_request("invalid Boolean search")),
            };
            match field {
                "complete" => q.push(COMPLETE),
                "coverAnimation" => q.push(COVER_ANIMATION),
                _ => {
                    push_ai_generated(q);
                    q
                }
            }
            .push("=")
            .push_bind(value);
        }
        "ageRating" => {
            if matches!(operator, "isNull" | "isNotNull") {
                q.push(if operator == "isNull" {
                    "sm.age_rating IS NULL"
                } else {
                    "sm.age_rating IS NOT NULL"
                });
            } else {
                let comparison = match operator {
                    "is" => " IS ",
                    "isNot" => " IS NOT ",
                    _ => return Err(bad_request("invalid age rating operator")),
                };
                let age = match value {
                    Some(Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_i64()
                            .or_else(|| value.as_str()?.parse().ok())
                            .ok_or_else(|| bad_request("invalid age rating"))?,
                    ),
                    None => return Err(bad_request("expected age rating value")),
                };
                q.push("sm.age_rating").push(comparison).push_bind(age);
            }
        }
        "releaseYear" => {
            let year = value
                .and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()))
                .filter(|year| (1..=9999).contains(year))
                .ok_or_else(|| bad_request("invalid release year"))?;
            let comparison = match operator {
                "is" => "=",
                "isNot" => "<>",
                "atLeast" => ">=",
                "atMost" => "<=",
                _ => return Err(bad_request("invalid release year operator")),
            };
            push_release_year(q);
            q.push(comparison).push_bind(year);
        }
        "format" => {
            let format = value
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("expected format"))?;
            match operator {
                "is" => {}
                "isNot" => {
                    q.push("NOT ");
                }
                _ => return Err(bad_request("invalid format operator")),
            }
            q.push(
                "EXISTS(SELECT 1 FROM book b WHERE b.series_id=s.id
                    AND b.id NOT IN (SELECT id FROM rr_excluded_books) AND ",
            )
            .push(BOOK_FORMAT)
            .push("=upper(")
            .push_bind(format)
            .push("))");
        }
        _ => return Ok(false),
    }
    Ok(true)
}
