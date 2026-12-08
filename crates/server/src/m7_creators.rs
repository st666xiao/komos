use axum::{
    Extension, Json, Router,
    extract::{Query, State},
    http::StatusCode,
    middleware,
    routing::get,
};
use komga_core::{AppError, AuthUser, nfkc};
use komga_metadata::parse_filename;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};
use std::collections::{BTreeMap, HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

use crate::{
    compat::{
        authenticate, bad_request,
        catalog::{self, BOOK_LIBRARY_ACCESS, Page},
        db_error, forbidden, json_error, missing,
    },
    error::ApiError,
    state::AppState,
};

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/rr/v1/creator-aliases",
            get(list_aliases).post(upsert_alias).delete(delete_alias),
        )
        .route(
            "/api/rr/v1/creator-aliases/suggestions",
            get(alias_suggestions),
        )
        .route("/api/rr/v1/authors", get(list_authors))
        .route("/api/rr/v1/authors/detail", get(author_detail))
        .route("/api/rr/v1/authors/series", get(author_series))
        .route("/api/rr/v1/authors/books", get(author_books))
        .route("/api/rr/v1/circles", get(list_circles))
        .route("/api/rr/v1/circles/detail", get(circle_detail))
        .route("/api/rr/v1/circles/series", get(circle_series))
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CreatorKind {
    Author,
    Circle,
}

impl CreatorKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Circle => "circle",
        }
    }
}

#[derive(Deserialize)]
struct AliasListQuery {
    kind: Option<CreatorKind>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AliasItem {
    kind: String,
    alias: String,
    canonical: String,
    created_at: String,
}

#[derive(Deserialize)]
struct UpsertAliasRequest {
    kind: CreatorKind,
    alias: String,
    canonical: String,
}

#[derive(Serialize)]
struct UpsertAliasResponse {
    kind: &'static str,
    alias: String,
    canonical: String,
}

#[derive(Deserialize)]
struct DeleteAliasQuery {
    kind: CreatorKind,
    alias: String,
}

async fn list_aliases(
    State(state): State<AppState>,
    Query(query): Query<AliasListQuery>,
) -> Result<Json<Vec<AliasItem>>, ApiError> {
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT kind, alias, canonical, created_at FROM rr_creator_alias",
    );
    if let Some(kind) = query.kind {
        qb.push(" WHERE kind = ").push_bind(kind.as_str());
    }
    qb.push(" ORDER BY kind, canonical COLLATE KOMGA_SORT, alias COLLATE KOMGA_SORT");
    let rows: Vec<(String, String, String, String)> = qb
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|(kind, alias, canonical, created_at)| AliasItem {
                kind,
                alias,
                canonical,
                created_at,
            })
            .collect(),
    ))
}

async fn upsert_alias(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<UpsertAliasRequest>,
) -> Result<Json<UpsertAliasResponse>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let alias = req.alias.trim();
    let canonical = req.canonical.trim();
    if alias.is_empty() || canonical.is_empty() || alias == canonical {
        return Err(bad_request(
            "alias and canonical must be non-empty and distinct",
        ));
    }
    let kind = req.kind.as_str();
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;

    let existing_target: Option<String> =
        sqlx::query_scalar("SELECT canonical FROM rr_creator_alias WHERE kind = ? AND alias = ?")
            .bind(kind)
            .bind(canonical)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
    if let Some(target) = existing_target {
        let message = if target == alias {
            "Alias cycle is not allowed"
        } else {
            "Target canonical name is already an alias of another name"
        };
        return Err(AppError::Conflict(message.into()).into());
    }

    sqlx::query(
        "INSERT INTO rr_creator_alias(kind, alias, canonical) VALUES (?, ?, ?)
         ON CONFLICT(kind, alias) DO UPDATE SET canonical = excluded.canonical",
    )
    .bind(kind)
    .bind(alias)
    .bind(canonical)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    sqlx::query("UPDATE rr_creator_alias SET canonical = ? WHERE kind = ? AND canonical = ?")
        .bind(canonical)
        .bind(kind)
        .bind(alias)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;

    crate::m7_profiles::store::merge_alias_profile_tx(&mut tx, req.kind, alias, canonical).await?;

    tx.commit().await.map_err(db_error)?;
    Ok(Json(UpsertAliasResponse {
        kind,
        alias: alias.to_owned(),
        canonical: canonical.to_owned(),
    }))
}

async fn delete_alias(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<DeleteAliasQuery>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let alias = query.alias.trim();
    if alias.is_empty() {
        return Err(bad_request("alias must not be empty"));
    }
    let result = sqlx::query("DELETE FROM rr_creator_alias WHERE kind = ? AND alias = ?")
        .bind(query.kind.as_str())
        .bind(alias)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err(missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct BrowseCreatorsQuery {
    search: Option<String>,
    initial: Option<String>,
    library_id: Option<String>,
    role: Option<String>,
    sort: Option<String>,
    page: u32,
    size: Option<u32>,
    unpaged: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CreatorDetailQuery {
    name: String,
    library_id: Option<String>,
    role: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CreatorWorksQuery {
    name: String,
    library_id: Option<String>,
    role: Option<String>,
    sort: Option<String>,
    unread: bool,
    page: u32,
    size: Option<u32>,
    unpaged: bool,
}

#[derive(Deserialize)]
struct SuggestionsQuery {
    kind: CreatorKind,
    name: String,
    library_id: Option<String>,
}

fn fold(value: &str) -> String {
    value
        .nfd()
        .filter(|ch| !('\u{0300}'..='\u{036f}').contains(ch))
        .map(|ch| match ch {
            'ł' | 'Ł' => 'l',
            _ => ch.to_ascii_lowercase(),
        })
        .collect()
}

pub(crate) fn parse_library_ids(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn clamp_size(size: Option<u32>) -> i64 {
    i64::from(size.unwrap_or(20).clamp(1, 200))
}

fn parse_sort<'a>(raw: Option<&'a str>, default_key: &'static str) -> (&'a str, bool) {
    let raw = raw.unwrap_or(default_key);
    let (key, dir) = raw.split_once(',').unwrap_or((raw, "asc"));
    (key, dir.eq_ignore_ascii_case("desc"))
}

fn push_creator_list_order(
    q: &mut QueryBuilder<'_, Sqlite>,
    sort: Option<&str>,
) -> Result<(), ApiError> {
    let (sort_key, desc) = parse_sort(sort, "name");
    let dir = if desc { " DESC" } else { " ASC" };
    match sort_key {
        "booksCount" => q
            .push(" ORDER BY books_count")
            .push(dir)
            .push(", name COLLATE KOMGA_SORT"),
        "seriesCount" => q
            .push(" ORDER BY series_count")
            .push(dir)
            .push(", name COLLATE KOMGA_SORT"),
        "latestDate" => q
            .push(" ORDER BY coalesce(latest_date, '')")
            .push(dir)
            .push(", name COLLATE KOMGA_SORT"),
        "name" => q.push(" ORDER BY name COLLATE KOMGA_SORT").push(dir),
        _ => return Err(bad_request("unsupported sort")),
    };
    Ok(())
}

const ASCII_BUCKETS: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];
const KANA_BUCKETS: [&str; 10] = ["あ", "か", "さ", "た", "な", "は", "ま", "や", "ら", "わ"];

fn initial_bucket(name: &str) -> &'static str {
    let normalized = nfkc(name);
    let Some(first) = normalized.trim().chars().next() else {
        return "other";
    };
    // Strip Latin diacritics so accented first letters map to A-Z.
    let base = first
        .to_string()
        .nfd()
        .find(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .unwrap_or(first);
    if base.is_ascii_alphabetic() {
        let idx = (base.to_ascii_uppercase() as u8 - b'A') as usize;
        return ASCII_BUCKETS.get(idx).copied().unwrap_or("other");
    }
    let ch = match base {
        '\u{30A1}'..='\u{30F6}' => char::from_u32(base as u32 - 0x60).unwrap_or(base),
        _ => base,
    };
    match ch {
        'ぁ'..='お' | 'ゔ' => "あ",
        'か'..='ご' | 'ゕ' | 'ゖ' => "か",
        'さ'..='ぞ' => "さ",
        'た'..='ど' => "た",
        'な'..='の' => "な",
        'は'..='ぽ' => "は",
        'ま'..='も' => "ま",
        'ゃ'..='よ' => "や",
        'ら'..='ろ' => "ら",
        'ゎ'..='ん' => "わ",
        _ => "other",
    }
}

fn normalize_initial_filter(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("other") || trimmed == "其他" {
        return Some("other");
    }
    Some(initial_bucket(trimmed))
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn event_from_book_or_series(
    path: Option<&str>,
    book_name: Option<&str>,
    series_name: Option<&str>,
) -> Option<String> {
    for candidate in [path.map(basename), book_name, series_name]
        .into_iter()
        .flatten()
    {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(ev) = parse_filename(trimmed).event
            && !ev.trim().is_empty()
        {
            return Some(ev);
        }
    }
    None
}

pub(crate) async fn load_alias_map(
    state: &AppState,
    kind: CreatorKind,
) -> Result<HashMap<String, Vec<String>>, ApiError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT canonical, alias FROM rr_creator_alias WHERE kind = ?
         ORDER BY alias COLLATE KOMGA_SORT",
    )
    .bind(kind.as_str())
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for (canonical, alias) in rows {
        map.entry(canonical).or_default().push(alias);
    }
    Ok(map)
}

pub(crate) async fn resolve_creator_group(
    state: &AppState,
    kind: CreatorKind,
    name: &str,
) -> Result<(String, Vec<String>, Vec<String>), ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(bad_request("name parameter must not be empty"));
    }
    let canonical = sqlx::query_scalar::<_, String>(
        "SELECT canonical FROM rr_creator_alias WHERE kind = ? AND alias = ?",
    )
    .bind(kind.as_str())
    .bind(trimmed)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .unwrap_or_else(|| trimmed.to_owned());

    let aliases: Vec<String> = sqlx::query_scalar(
        "SELECT alias FROM rr_creator_alias WHERE kind = ? AND canonical = ?
         ORDER BY alias COLLATE KOMGA_SORT",
    )
    .bind(kind.as_str())
    .bind(&canonical)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let mut all_names = vec![canonical.clone()];
    all_names.extend(aliases.iter().cloned());
    Ok((canonical, aliases, all_names))
}

async fn resolve_creator_names(
    state: &AppState,
    kind: CreatorKind,
    name: &str,
) -> Result<Vec<String>, ApiError> {
    Ok(resolve_creator_group(state, kind, name).await?.2)
}

pub(crate) fn push_visible_scope(q: &mut QueryBuilder<'_, Sqlite>, library_ids: &[String]) {
    q.push(", visible_series AS (SELECT s.id, s.library_id, s.created_at FROM series s WHERE s.deleted_at IS NULL
            AND s.id IN (SELECT id FROM series_scope)
            AND s.id NOT IN (SELECT series_id FROM hidden_series)");
    if !library_ids.is_empty() {
        q.push(" AND s.library_id IN (SELECT value FROM json_each(")
            .push_bind(json!(library_ids).to_string())
            .push("))");
    }
    q.push("), visible_book AS (SELECT b.id, b.series_id, b.created_at, b.path, b.name, b.number FROM book b JOIN visible_series s ON s.id = b.series_id
            CROSS JOIN viewer v WHERE b.deleted_at IS NULL AND ")
        .push(BOOK_LIBRARY_ACCESS)
        .push(" AND b.id NOT IN (SELECT book_id FROM hidden_books))");
}

struct CreatorRow {
    name: String,
    aliases: Vec<String>,
    books_count: i64,
    series_count: i64,
    latest_date: Option<String>,
}

fn filter_and_paginate_raw(
    rows: Vec<(String, i64, i64, Option<String>)>,
    alias_map: &HashMap<String, Vec<String>>,
    params: &BrowseCreatorsQuery,
) -> (Vec<CreatorRow>, Vec<Value>, i64, i64, i64) {
    let search = params
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(fold);

    let after_search: Vec<CreatorRow> = rows
        .into_iter()
        .filter_map(|(name, books_count, series_count, latest_date)| {
            let aliases = alias_map.get(&name).cloned().unwrap_or_default();
            if let Some(needle) = &search {
                let matches = fold(&name).contains(needle)
                    || aliases.iter().any(|alias| fold(alias).contains(needle));
                if !matches {
                    return None;
                }
            }
            Some(CreatorRow {
                name,
                aliases,
                books_count,
                series_count,
                latest_date,
            })
        })
        .collect();

    let mut bucket_counts: HashMap<&'static str, i64> = HashMap::new();
    for item in &after_search {
        *bucket_counts.entry(initial_bucket(&item.name)).or_insert(0) += 1;
    }
    let mut initials = Vec::new();
    for key in ASCII_BUCKETS
        .iter()
        .chain(KANA_BUCKETS.iter())
        .chain(std::iter::once(&"other"))
    {
        if let Some(&count) = bucket_counts.get(key) {
            initials.push(json!({
                "key": key,
                "label": if *key == "other" { "其他" } else { *key },
                "count": count,
            }));
        }
    }

    let target_initial = params.initial.as_deref().and_then(normalize_initial_filter);
    let filtered: Vec<CreatorRow> = if let Some(bucket) = target_initial {
        after_search
            .into_iter()
            .filter(|item| initial_bucket(&item.name) == bucket)
            .collect()
    } else {
        after_search
    };

    let total = filtered.len() as i64;
    let size = if params.unpaged {
        total.max(20)
    } else {
        clamp_size(params.size)
    };
    let number = if params.unpaged {
        0
    } else {
        i64::from(params.page)
    };
    let page_rows = if params.unpaged {
        filtered
    } else {
        let start = usize::try_from(number.saturating_mul(size)).unwrap_or(usize::MAX);
        let limit = usize::try_from(size).unwrap_or(20);
        filtered.into_iter().skip(start).take(limit).collect()
    };
    (page_rows, initials, total, number, size)
}

#[derive(Default)]
struct AuthorCardExtra {
    cover_book_ids: Vec<String>,
    cover_series_ids: Vec<String>,
    seen_books: HashSet<String>,
    seen_series: HashSet<String>,
    circle_counts: HashMap<String, i64>,
}

#[derive(Default)]
struct CircleCardExtra {
    cover_book_ids: Vec<String>,
    cover_series_ids: Vec<String>,
    seen_books: HashSet<String>,
    seen_series: HashSet<String>,
    author_books: HashMap<String, HashSet<String>>,
}

async fn load_author_card_extras(
    state: &AppState,
    user: &AuthUser,
    libraries: &[String],
    role: Option<&str>,
    canonicals: &[String],
) -> Result<HashMap<String, AuthorCardExtra>, ApiError> {
    if canonicals.is_empty() {
        return Ok(HashMap::new());
    }
    let mut q = catalog::discovery_scope(user);
    push_visible_scope(&mut q, libraries);
    q.push(
        " SELECT COALESCE(ca.canonical, ba.name) AS cname,
                 vb.id AS book_id,
                 vb.series_id AS series_id,
                 CASE WHEN trim(coalesce(sm.publisher, '')) = '' THEN ''
                      ELSE COALESCE(ca_c.canonical, sm.publisher) END AS circle_name
          FROM book_author ba
          JOIN visible_book vb ON vb.id = ba.book_id
          LEFT JOIN rr_creator_alias ca ON ca.kind = 'author' AND ca.alias = ba.name
          LEFT JOIN series_metadata sm ON sm.series_id = vb.series_id
          LEFT JOIN rr_creator_alias ca_c ON ca_c.kind = 'circle' AND ca_c.alias = sm.publisher
          WHERE COALESCE(ca.canonical, ba.name) IN (SELECT value FROM json_each(",
    )
    .push_bind(json!(canonicals).to_string())
    .push("))");
    if let Some(role) = role.map(str::trim).filter(|r| !r.is_empty()) {
        q.push(" AND ba.role = ").push_bind(role.to_owned());
    }
    q.push(" ORDER BY vb.created_at DESC, vb.id DESC");

    let rows: Vec<(String, String, String, String)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut map: HashMap<String, AuthorCardExtra> = HashMap::new();
    for (cname, book_id, series_id, circle_name) in rows {
        let entry = map.entry(cname).or_default();
        if entry.seen_books.insert(book_id.clone()) {
            if entry.cover_book_ids.len() < 3 {
                entry.cover_book_ids.push(book_id);
            }
            if !circle_name.is_empty() {
                *entry.circle_counts.entry(circle_name).or_insert(0) += 1;
            }
        }
        if entry.seen_series.insert(series_id.clone()) && entry.cover_series_ids.len() < 3 {
            entry.cover_series_ids.push(series_id);
        }
    }
    Ok(map)
}

async fn load_circle_card_extras(
    state: &AppState,
    user: &AuthUser,
    libraries: &[String],
    canonicals: &[String],
) -> Result<HashMap<String, CircleCardExtra>, ApiError> {
    if canonicals.is_empty() {
        return Ok(HashMap::new());
    }
    let mut q = catalog::discovery_scope(user);
    push_visible_scope(&mut q, libraries);
    q.push(
        " SELECT COALESCE(ca.canonical, sm.publisher) AS cname,
                 vb.id AS book_id,
                 vb.series_id AS series_id,
                 COALESCE(ca_a.canonical, ba.name) AS author_name
          FROM visible_book vb
          JOIN series_metadata sm ON sm.series_id = vb.series_id
          LEFT JOIN rr_creator_alias ca ON ca.kind = 'circle' AND ca.alias = sm.publisher
          LEFT JOIN book_author ba ON ba.book_id = vb.id AND trim(ba.name) <> ''
          LEFT JOIN rr_creator_alias ca_a ON ca_a.kind = 'author' AND ca_a.alias = ba.name
          WHERE COALESCE(ca.canonical, sm.publisher) IN (SELECT value FROM json_each(",
    )
    .push_bind(json!(canonicals).to_string())
    .push(")) ORDER BY vb.created_at DESC, vb.id DESC");

    let rows: Vec<(String, String, String, Option<String>)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut map: HashMap<String, CircleCardExtra> = HashMap::new();
    for (cname, book_id, series_id, author_name) in rows {
        let entry = map.entry(cname).or_default();
        if entry.seen_books.insert(book_id.clone()) && entry.cover_book_ids.len() < 3 {
            entry.cover_book_ids.push(book_id.clone());
        }
        if entry.seen_series.insert(series_id.clone()) && entry.cover_series_ids.len() < 3 {
            entry.cover_series_ids.push(series_id);
        }
        if let Some(author) = author_name.filter(|a| !a.trim().is_empty()) {
            entry
                .author_books
                .entry(author)
                .or_default()
                .insert(book_id);
        }
    }
    Ok(map)
}

async fn list_authors(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<BrowseCreatorsQuery>,
) -> Result<Json<Value>, ApiError> {
    let libraries = parse_library_ids(params.library_id.as_deref());
    let mut q = catalog::discovery_scope(&user);
    push_visible_scope(&mut q, &libraries);
    q.push(
        " SELECT COALESCE(ca.canonical, ba.name) AS name,
                 COUNT(DISTINCT vb.id) AS books_count,
                 COUNT(DISTINCT vb.series_id) AS series_count,
                 strftime('%Y-%m-%dT%H:%M:%SZ', MAX(vb.created_at)) AS latest_date
          FROM book_author ba
          JOIN visible_book vb ON vb.id = ba.book_id
          LEFT JOIN rr_creator_alias ca ON ca.kind = 'author' AND ca.alias = ba.name
          WHERE trim(ba.name) <> ''",
    );
    if let Some(role) = params
        .role
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        q.push(" AND ba.role = ").push_bind(role.to_owned());
    }
    q.push(" GROUP BY COALESCE(ca.canonical, ba.name)");
    push_creator_list_order(&mut q, params.sort.as_deref())?;

    let rows: Vec<(String, i64, i64, Option<String>)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let alias_map = load_alias_map(&state, CreatorKind::Author).await?;
    let (page_rows, initials, total, number, size) =
        filter_and_paginate_raw(rows, &alias_map, &params);
    let canonicals: Vec<String> = page_rows.iter().map(|r| r.name.clone()).collect();
    let mut extras = load_author_card_extras(
        &state,
        &user,
        &libraries,
        params.role.as_deref(),
        &canonicals,
    )
    .await?;
    let mut profiles =
        crate::m7_profiles::store::load_profile_summaries(&state, CreatorKind::Author, &canonicals)
            .await?;

    let items: Vec<Value> = page_rows
        .into_iter()
        .map(|row| {
            let extra = extras.remove(&row.name).unwrap_or_default();
            let profile =
                profiles
                    .remove(&row.name)
                    .unwrap_or(crate::m7_profiles::ProfileSummary {
                        has_profile: false,
                        avatar_url: None,
                    });
            let primary_circle = extra
                .circle_counts
                .into_iter()
                .max_by(|(n1, c1), (n2, c2)| c1.cmp(c2).then_with(|| n2.cmp(n1)))
                .map(|(n, _)| n);
            json!({
                "name": row.name,
                "aliases": row.aliases,
                "booksCount": row.books_count,
                "seriesCount": row.series_count,
                "latestDate": row.latest_date,
                "coverBookIds": extra.cover_book_ids,
                "coverSeriesIds": extra.cover_series_ids,
                "primaryCircle": primary_circle,
                "profile": profile,
            })
        })
        .collect();

    let mut page_json = Page {
        rows: items,
        total,
        number,
        size,
        sorted: true,
    }
    .json();
    if let Some(obj) = page_json.as_object_mut() {
        obj.insert("initials".into(), Value::Array(initials));
    }
    Ok(Json(page_json))
}

async fn list_circles(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<BrowseCreatorsQuery>,
) -> Result<Json<Value>, ApiError> {
    let libraries = parse_library_ids(params.library_id.as_deref());
    let mut q = catalog::discovery_scope(&user);
    push_visible_scope(&mut q, &libraries);
    q.push(
        " SELECT COALESCE(ca.canonical, sm.publisher) AS name,
                 (SELECT COUNT(DISTINCT vb.id) FROM visible_book vb
                  JOIN series_metadata sm2 ON sm2.series_id = vb.series_id
                  LEFT JOIN rr_creator_alias ca2 ON ca2.kind = 'circle' AND ca2.alias = sm2.publisher
                  WHERE COALESCE(ca2.canonical, sm2.publisher) = COALESCE(ca.canonical, sm.publisher)) AS books_count,
                 COUNT(DISTINCT vs.id) AS series_count,
                 COALESCE(
                   (SELECT strftime('%Y-%m-%dT%H:%M:%SZ', MAX(vb.created_at)) FROM visible_book vb
                    JOIN series_metadata sm2 ON sm2.series_id = vb.series_id
                    LEFT JOIN rr_creator_alias ca2 ON ca2.kind = 'circle' AND ca2.alias = sm2.publisher
                    WHERE COALESCE(ca2.canonical, sm2.publisher) = COALESCE(ca.canonical, sm.publisher)),
                   strftime('%Y-%m-%dT%H:%M:%SZ', MAX(vs.created_at))
                 ) AS latest_date
          FROM series_metadata sm
          JOIN visible_series vs ON vs.id = sm.series_id
          LEFT JOIN rr_creator_alias ca ON ca.kind = 'circle' AND ca.alias = sm.publisher
          WHERE trim(sm.publisher) <> ''
          GROUP BY COALESCE(ca.canonical, sm.publisher)",
    );
    push_creator_list_order(&mut q, params.sort.as_deref())?;

    let rows: Vec<(String, i64, i64, Option<String>)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let alias_map = load_alias_map(&state, CreatorKind::Circle).await?;
    let (page_rows, initials, total, number, size) =
        filter_and_paginate_raw(rows, &alias_map, &params);
    let canonicals: Vec<String> = page_rows.iter().map(|r| r.name.clone()).collect();
    let mut extras = load_circle_card_extras(&state, &user, &libraries, &canonicals).await?;
    let mut profiles =
        crate::m7_profiles::store::load_profile_summaries(&state, CreatorKind::Circle, &canonicals)
            .await?;

    let items: Vec<Value> = page_rows
        .into_iter()
        .map(|row| {
            let extra = extras.remove(&row.name).unwrap_or_default();
            let profile =
                profiles
                    .remove(&row.name)
                    .unwrap_or(crate::m7_profiles::ProfileSummary {
                        has_profile: false,
                        avatar_url: None,
                    });
            let mut members: Vec<(String, usize)> = extra
                .author_books
                .into_iter()
                .map(|(author, books)| (author, books.len()))
                .collect();
            members.sort_by(|(a1, c1), (a2, c2)| c2.cmp(c1).then_with(|| a1.cmp(a2)));
            let members_count = members.len() as i64;
            let top_members: Vec<String> = members.into_iter().take(3).map(|(a, _)| a).collect();
            json!({
                "name": row.name,
                "aliases": row.aliases,
                "booksCount": row.books_count,
                "seriesCount": row.series_count,
                "latestDate": row.latest_date,
                "coverBookIds": extra.cover_book_ids,
                "coverSeriesIds": extra.cover_series_ids,
                "members": top_members,
                "membersCount": members_count,
                "profile": profile,
            })
        })
        .collect();

    let mut page_json = Page {
        rows: items,
        total,
        number,
        size,
        sorted: true,
    }
    .json();
    if let Some(obj) = page_json.as_object_mut() {
        obj.insert("initials".into(), Value::Array(initials));
    }
    Ok(Json(page_json))
}

async fn author_detail(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<CreatorDetailQuery>,
) -> Result<Json<Value>, ApiError> {
    let (canonical, aliases, names) =
        resolve_creator_group(&state, CreatorKind::Author, &params.name).await?;
    let libraries = parse_library_ids(params.library_id.as_deref());
    let mut q = catalog::discovery_scope(&user);
    push_visible_scope(&mut q, &libraries);
    q.push(
        " SELECT vb.id,
                 vb.series_id,
                 strftime('%Y-%m-%dT%H:%M:%SZ', vb.created_at) AS created_iso,
                 vb.number,
                 coalesce(m.status, 'UNKNOWN') AS media_status,
                 coalesce(rp.completed, 0) AS completed,
                 rp.page AS rp_page,
                 CASE WHEN trim(coalesce(sm.publisher, '')) = '' THEN NULL
                      ELSE COALESCE(ca_c.canonical, sm.publisher) END AS circle_name
          FROM visible_book vb
          JOIN book_author ba ON ba.book_id = vb.id
          LEFT JOIN media m ON m.book_id = vb.id
          LEFT JOIN read_progress rp ON rp.book_id = vb.id AND rp.user_id = (SELECT id FROM viewer)
          LEFT JOIN series_metadata sm ON sm.series_id = vb.series_id
          LEFT JOIN rr_creator_alias ca_c ON ca_c.kind = 'circle' AND ca_c.alias = sm.publisher
          WHERE ba.name IN (SELECT value FROM json_each(",
    )
    .push_bind(json!(names).to_string())
    .push("))");
    if let Some(role) = params
        .role
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        q.push(" AND ba.role = ").push_bind(role.to_owned());
    }
    q.push(" ORDER BY vb.created_at DESC, vb.number ASC, vb.id DESC");

    type BookDetailRow = (
        String,
        String,
        Option<String>,
        i64,
        String,
        i64,
        Option<i64>,
        Option<String>,
    );
    let rows: Vec<BookDetailRow> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut seen_books = HashSet::new();
    let mut seen_series = HashSet::new();
    let mut read_count = 0_i64;
    let mut latest_date: Option<String> = None;
    let mut cover_book_ids = Vec::new();
    let mut circle_counts: HashMap<Option<String>, i64> = HashMap::new();
    let mut in_progress_candidate: Option<(String, Option<i64>)> = None;
    let mut unread_candidate: Option<(String, Option<i64>)> = None;

    for (book_id, series_id, created_iso, _number, media_status, completed, rp_page, circle_name) in
        rows
    {
        if !seen_books.insert(book_id.clone()) {
            continue;
        }
        seen_series.insert(series_id);
        if latest_date.is_none() {
            latest_date = created_iso;
        }
        if cover_book_ids.len() < 3 && media_status == "READY" {
            cover_book_ids.push(book_id.clone());
        }
        if completed == 1 {
            read_count += 1;
        } else if media_status == "READY" {
            if rp_page.is_some() && in_progress_candidate.is_none() {
                in_progress_candidate = Some((book_id.clone(), rp_page));
            }
            if unread_candidate.is_none() {
                unread_candidate = Some((book_id.clone(), rp_page));
            }
        }
        *circle_counts.entry(circle_name).or_insert(0) += 1;
    }

    let books_count = seen_books.len() as i64;
    let unread_count = books_count - read_count;
    let (first_unread_id, first_unread_page) = in_progress_candidate
        .or(unread_candidate)
        .map(|(id, p)| (Some(id), p))
        .unwrap_or((None, None));

    let mut circles: Vec<(Option<String>, i64)> = circle_counts.into_iter().collect();
    circles.sort_by(|(n1, c1), (n2, c2)| {
        n2.is_some()
            .cmp(&n1.is_some())
            .then_with(|| c2.cmp(c1))
            .then_with(|| n1.cmp(n2))
    });

    let profile = crate::m7_profiles::store::load_profile_summaries(
        &state,
        CreatorKind::Author,
        std::slice::from_ref(&canonical),
    )
    .await?
    .remove(&canonical)
    .unwrap_or(crate::m7_profiles::ProfileSummary {
        has_profile: false,
        avatar_url: None,
    });

    Ok(Json(json!({
        "name": canonical,
        "aliases": aliases,
        "booksCount": books_count,
        "seriesCount": seen_series.len() as i64,
        "readBooksCount": read_count,
        "unreadBooksCount": unread_count,
        "latestDate": latest_date,
        "coverBookIds": cover_book_ids,
        "firstUnreadBookId": first_unread_id,
        "firstUnreadBookPage": first_unread_page,
        "circles": circles.into_iter().map(|(name, count)| json!({"name": name, "booksCount": count})).collect::<Vec<_>>(),
        "profile": profile,
    })))
}

async fn circle_detail(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<CreatorDetailQuery>,
) -> Result<Json<Value>, ApiError> {
    let (canonical, aliases, names) =
        resolve_creator_group(&state, CreatorKind::Circle, &params.name).await?;
    let libraries = parse_library_ids(params.library_id.as_deref());

    let mut sq = catalog::discovery_scope(&user);
    push_visible_scope(&mut sq, &libraries);
    sq.push(
        " SELECT vs.id
          FROM visible_series vs
          JOIN series_metadata sm ON sm.series_id = vs.id
          WHERE sm.publisher IN (SELECT value FROM json_each(",
    )
    .push_bind(json!(names).to_string())
    .push("))");
    let series_ids: Vec<String> = sq
        .build_query_scalar()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut q = catalog::discovery_scope(&user);
    push_visible_scope(&mut q, &libraries);
    q.push(
        " SELECT vb.id,
                 vb.path,
                 vb.name,
                 s.name AS series_name,
                 strftime('%Y-%m-%dT%H:%M:%SZ', vb.created_at) AS created_iso,
                 coalesce(m.status, 'UNKNOWN') AS media_status,
                 coalesce(rp.completed, 0) AS completed,
                 rp.page AS rp_page,
                 CASE WHEN trim(coalesce(ba.name, '')) = '' THEN NULL
                      ELSE COALESCE(ca_a.canonical, ba.name) END AS author_name
          FROM visible_book vb
          JOIN series s ON s.id = vb.series_id
          JOIN series_metadata sm ON sm.series_id = vb.series_id
          LEFT JOIN media m ON m.book_id = vb.id
          LEFT JOIN read_progress rp ON rp.book_id = vb.id AND rp.user_id = (SELECT id FROM viewer)
          LEFT JOIN book_author ba ON ba.book_id = vb.id
          LEFT JOIN rr_creator_alias ca_a ON ca_a.kind = 'author' AND ca_a.alias = ba.name
          WHERE sm.publisher IN (SELECT value FROM json_each(",
    )
    .push_bind(json!(names).to_string())
    .push(")) ORDER BY vb.created_at DESC, vb.number ASC, vb.id DESC");

    type CircleBookRow = (
        String,
        String,
        String,
        String,
        Option<String>,
        String,
        i64,
        Option<i64>,
        Option<String>,
    );
    let rows: Vec<CircleBookRow> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut seen_books = HashSet::new();
    let mut read_count = 0_i64;
    let mut latest_date: Option<String> = None;
    let mut latest_event: Option<String> = None;
    let mut cover_book_ids = Vec::new();
    let mut member_books: HashMap<String, HashSet<String>> = HashMap::new();
    let mut in_progress_candidate: Option<(String, Option<i64>)> = None;
    let mut unread_candidate: Option<(String, Option<i64>)> = None;

    for (
        book_id,
        path,
        book_name,
        series_name,
        created_iso,
        media_status,
        completed,
        rp_page,
        author_name,
    ) in rows
    {
        if let Some(author) = author_name.filter(|a| !a.trim().is_empty()) {
            member_books
                .entry(author)
                .or_default()
                .insert(book_id.clone());
        }
        if !seen_books.insert(book_id.clone()) {
            continue;
        }
        if latest_date.is_none() {
            latest_date = created_iso;
        }
        if latest_event.is_none() {
            latest_event =
                event_from_book_or_series(Some(&path), Some(&book_name), Some(&series_name));
        }
        if cover_book_ids.len() < 3 && media_status == "READY" {
            cover_book_ids.push(book_id.clone());
        }
        if completed == 1 {
            read_count += 1;
        } else if media_status == "READY" {
            if rp_page.is_some() && in_progress_candidate.is_none() {
                in_progress_candidate = Some((book_id.clone(), rp_page));
            }
            if unread_candidate.is_none() {
                unread_candidate = Some((book_id.clone(), rp_page));
            }
        }
    }

    let books_count = seen_books.len() as i64;
    let unread_count = books_count - read_count;
    let (first_unread_id, first_unread_page) = in_progress_candidate
        .or(unread_candidate)
        .map(|(id, p)| (Some(id), p))
        .unwrap_or((None, None));

    let mut members: Vec<(String, i64)> = member_books
        .into_iter()
        .map(|(name, books)| (name, books.len() as i64))
        .collect();
    members.sort_by(|(n1, c1), (n2, c2)| c2.cmp(c1).then_with(|| n1.cmp(n2)));

    let profile = crate::m7_profiles::store::load_profile_summaries(
        &state,
        CreatorKind::Circle,
        std::slice::from_ref(&canonical),
    )
    .await?
    .remove(&canonical)
    .unwrap_or(crate::m7_profiles::ProfileSummary {
        has_profile: false,
        avatar_url: None,
    });

    Ok(Json(json!({
        "name": canonical,
        "aliases": aliases,
        "booksCount": books_count,
        "seriesCount": series_ids.len() as i64,
        "authorsCount": members.len() as i64,
        "readBooksCount": read_count,
        "unreadBooksCount": unread_count,
        "latestEvent": latest_event,
        "latestDate": latest_date,
        "coverBookIds": cover_book_ids,
        "firstUnreadBookId": first_unread_id,
        "firstUnreadBookPage": first_unread_page,
        "members": members.into_iter().map(|(name, count)| json!({"name": name, "booksCount": count})).collect::<Vec<_>>(),
        "profile": profile,
    })))
}

async fn load_series_events(
    state: &AppState,
    user: &AuthUser,
    libraries: &[String],
    series_ids: &[String],
) -> Result<HashMap<String, Option<String>>, ApiError> {
    if series_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut q = catalog::discovery_scope(user);
    push_visible_scope(&mut q, libraries);
    q.push(
        " SELECT vb.series_id, vb.path, vb.name
          FROM visible_book vb
          WHERE vb.series_id IN (SELECT value FROM json_each(",
    )
    .push_bind(json!(series_ids).to_string())
    .push(")) ORDER BY vb.created_at DESC, vb.number ASC, vb.id ASC");

    let rows: Vec<(String, String, String)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut events: HashMap<String, Option<String>> = HashMap::new();
    for (series_id, path, name) in rows {
        let entry = events.entry(series_id).or_insert(None);
        if entry.is_none() {
            *entry = event_from_book_or_series(Some(&path), Some(&name), None);
        }
    }
    Ok(events)
}

async fn list_creator_series(
    state: &AppState,
    user: &AuthUser,
    kind: CreatorKind,
    params: &CreatorWorksQuery,
) -> Result<Json<Value>, ApiError> {
    let names = resolve_creator_names(state, kind, &params.name).await?;
    let libraries = parse_library_ids(params.library_id.as_deref());
    let mut q = catalog::discovery_scope(user);
    push_visible_scope(&mut q, &libraries);
    q.push(
        ", matched AS MATERIALIZED (
            SELECT s.id
            FROM visible_series vs
            JOIN series s ON s.id = vs.id
            LEFT JOIN series_metadata sm ON sm.series_id = s.id
            WHERE ",
    );
    match kind {
        CreatorKind::Author => {
            q.push(
                "EXISTS (
                    SELECT 1 FROM visible_book vb
                    JOIN book_author ba ON ba.book_id = vb.id
                    WHERE vb.series_id = s.id
                      AND ba.name IN (SELECT value FROM json_each(",
            )
            .push_bind(json!(names).to_string())
            .push("))");
            if let Some(role) = params
                .role
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                q.push(" AND ba.role = ").push_bind(role.to_owned());
            }
            q.push(")");
        }
        CreatorKind::Circle => {
            q.push("sm.publisher IN (SELECT value FROM json_each(")
                .push_bind(json!(names).to_string())
                .push("))");
        }
    }
    if params.unread {
        q.push(
            " AND EXISTS (
                SELECT 1 FROM visible_book vb2
                LEFT JOIN read_progress rp2 ON rp2.book_id = vb2.id AND rp2.user_id = (SELECT id FROM viewer)
                WHERE vb2.series_id = s.id AND coalesce(rp2.completed, 0) = 0
            )",
        );
    }
    q.push(" ORDER BY ");
    let (sort_key, desc) = parse_sort(params.sort.as_deref(), "metadata.titleSort");
    let col = match sort_key {
        "metadata.titleSort" => "coalesce(sm.title_sort, s.name) COLLATE KOMGA_SORT",
        "createdDate" => "s.created_at",
        "lastModifiedDate" => "s.updated_at",
        "booksCount" => "s.book_count",
        _ => return Err(bad_request("unsupported sort")),
    };
    q.push(col);
    if desc {
        q.push(" DESC");
    }
    q.push(", s.id)");

    let page_size = clamp_size(params.size);
    let number = if params.unpaged {
        0
    } else {
        i64::from(params.page)
    };
    q.push(", selected AS MATERIALIZED (SELECT id, row_number() OVER () AS ordinal FROM matched");
    if !params.unpaged {
        q.push(" LIMIT ")
            .push_bind(page_size)
            .push(" OFFSET ")
            .push_bind(number * page_size);
    }
    q.push(") SELECT (SELECT count(*) FROM matched), (SELECT json_group_array(json(item)) FROM (SELECT ")
        .push(include_str!("compat/series.sql"))
        .push(
            " AS item FROM selected p JOIN series s ON s.id = p.id
              LEFT JOIN series_metadata sm ON sm.series_id = s.id
              LEFT JOIN series_book_metadata_aggregation agg ON agg.series_id = s.id
              ORDER BY p.ordinal))",
        );

    let (total, rows): (i64, String) = q
        .build_query_as()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut rows: Vec<Value> = serde_json::from_str(&rows).map_err(json_error)?;
    let series_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let mut events = load_series_events(state, user, &libraries, &series_ids).await?;
    for item in &mut rows {
        let sid = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let sname = item.get("name").and_then(Value::as_str).map(str::to_owned);
        let ev = events
            .remove(&sid)
            .flatten()
            .or_else(|| event_from_book_or_series(None, None, sname.as_deref()));
        if let Some(obj) = item.as_object_mut() {
            obj.insert("event".into(), ev.map(Value::String).unwrap_or(Value::Null));
        }
    }

    Ok(Json(
        Page {
            rows,
            total,
            number,
            size: if params.unpaged {
                total.max(20)
            } else {
                page_size
            },
            sorted: true,
        }
        .json(),
    ))
}

async fn author_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<CreatorWorksQuery>,
) -> Result<Json<Value>, ApiError> {
    list_creator_series(&state, &user, CreatorKind::Author, &params).await
}

async fn circle_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<CreatorWorksQuery>,
) -> Result<Json<Value>, ApiError> {
    list_creator_series(&state, &user, CreatorKind::Circle, &params).await
}

async fn load_series_publishers(
    state: &AppState,
    series_ids: &[String],
) -> Result<HashMap<String, Option<String>>, ApiError> {
    if series_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut q = QueryBuilder::<Sqlite>::new(
        "SELECT sm.series_id,
                CASE WHEN trim(coalesce(sm.publisher, '')) = '' THEN NULL
                     ELSE COALESCE(ca.canonical, sm.publisher) END
         FROM series_metadata sm
         LEFT JOIN rr_creator_alias ca ON ca.kind = 'circle' AND ca.alias = sm.publisher
         WHERE sm.series_id IN (SELECT value FROM json_each(",
    );
    q.push_bind(json!(series_ids).to_string()).push("))");
    let rows: Vec<(String, Option<String>)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(rows.into_iter().collect())
}

async fn author_books(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<CreatorWorksQuery>,
) -> Result<Json<Value>, ApiError> {
    let names = resolve_creator_names(&state, CreatorKind::Author, &params.name).await?;
    let libraries = parse_library_ids(params.library_id.as_deref());
    let mut q = catalog::discovery_scope(&user);
    push_visible_scope(&mut q, &libraries);
    q.push(
        ", matched AS MATERIALIZED (
            SELECT b.id
            FROM visible_book vb
            JOIN book b ON b.id = vb.id
            LEFT JOIN book_metadata bm ON bm.book_id = b.id
            WHERE EXISTS (
                SELECT 1 FROM book_author ba
                WHERE ba.book_id = b.id
                  AND ba.name IN (SELECT value FROM json_each(",
    )
    .push_bind(json!(names).to_string())
    .push("))");
    if let Some(role) = params
        .role
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        q.push(" AND ba.role = ").push_bind(role.to_owned());
    }
    q.push(")");
    if params.unread {
        q.push(
            " AND NOT EXISTS (
                SELECT 1 FROM read_progress rp
                WHERE rp.book_id = b.id AND rp.user_id = (SELECT id FROM viewer) AND rp.completed = 1
            )",
        );
    }
    q.push(" ORDER BY ");
    let (sort_key, desc) = parse_sort(params.sort.as_deref(), "metadata.title");
    let col = match sort_key {
        "metadata.title" => "coalesce(bm.title, b.name) COLLATE KOMGA_SORT",
        "metadata.numberSort" => "coalesce(bm.number_sort, b.number)",
        "createdDate" => "b.created_at",
        "lastModifiedDate" => "b.updated_at",
        _ => return Err(bad_request("unsupported sort")),
    };
    q.push(col);
    if desc {
        q.push(" DESC");
    }
    q.push(", b.id)");

    let page_size = clamp_size(params.size);
    let number = if params.unpaged {
        0
    } else {
        i64::from(params.page)
    };
    q.push(", selected AS MATERIALIZED (SELECT id, row_number() OVER () AS ordinal FROM matched");
    if !params.unpaged {
        q.push(" LIMIT ")
            .push_bind(page_size)
            .push(" OFFSET ")
            .push_bind(number * page_size);
    }
    q.push(") SELECT (SELECT count(*) FROM matched), (SELECT json_group_array(json(item)) FROM (SELECT ")
        .push(include_str!("compat/book.sql"))
        .push(
            " AS item FROM selected p
              JOIN book b ON b.id = p.id
              JOIN series s ON s.id = b.series_id
              LEFT JOIN series_metadata sm ON sm.series_id = s.id
              LEFT JOIN book_metadata bm ON bm.book_id = b.id
              LEFT JOIN media m ON m.book_id = b.id
              LEFT JOIN read_progress rp ON rp.book_id = b.id AND rp.user_id = (SELECT id FROM viewer)
              ORDER BY p.ordinal))",
        );

    let (total, rows): (i64, String) = q
        .build_query_as()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut rows: Vec<Value> = serde_json::from_str(&rows).map_err(json_error)?;
    let series_ids: Vec<String> = rows
        .iter()
        .filter_map(|b| b.get("seriesId").and_then(Value::as_str).map(str::to_owned))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let publishers = load_series_publishers(&state, &series_ids).await?;

    for book in &mut rows {
        let ev = {
            let path = book.get("url").and_then(Value::as_str);
            let name = book.get("name").and_then(Value::as_str);
            let sname = book.get("seriesTitle").and_then(Value::as_str);
            event_from_book_or_series(path, name, sname)
        };
        let pub_name = book
            .get("seriesId")
            .and_then(Value::as_str)
            .and_then(|sid| publishers.get(sid))
            .cloned()
            .flatten();
        if !user.is_admin()
            && let Some(Value::String(path)) = book.get_mut("url")
        {
            *path = basename(path).to_owned();
        }
        if let Some(obj) = book.as_object_mut() {
            obj.insert("event".into(), ev.map(Value::String).unwrap_or(Value::Null));
            obj.insert(
                "publisher".into(),
                pub_name.map(Value::String).unwrap_or(Value::Null),
            );
        }
    }
    Ok(Json(
        Page {
            rows,
            total,
            number,
            size: if params.unpaged {
                total.max(20)
            } else {
                page_size
            },
            sorted: true,
        }
        .json(),
    ))
}

pub(crate) fn normalize_creator_key(raw: &str) -> String {
    nfkc(raw)
        .chars()
        .filter_map(|ch| {
            if ch.is_whitespace()
                || matches!(
                    ch,
                    '・' | '.'
                        | '_'
                        | '-'
                        | '/'
                        | '\''
                        | '"'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                        | '【'
                        | '】'
                        | '☆'
                        | '★'
                        | '!'
                        | '?'
                        | ','
                        | ':'
                        | ';'
                        | '&'
                        | '×'
                )
            {
                return None;
            }
            let folded = match ch {
                '\u{30A1}'..='\u{30F6}' => char::from_u32(ch as u32 - 0x60).unwrap_or(ch),
                _ => ch,
            };
            Some(folded.to_ascii_lowercase())
        })
        .collect()
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

pub(crate) fn names_similar(a: &str, b: &str) -> bool {
    let ka = normalize_creator_key(a);
    let kb = normalize_creator_key(b);
    if ka.is_empty() || kb.is_empty() {
        return false;
    }
    if ka == kb {
        return true;
    }
    let ca: Vec<char> = ka.chars().collect();
    let cb: Vec<char> = kb.chars().collect();
    let (shorter, longer) = if ca.len() <= cb.len() {
        (&ka, &kb)
    } else {
        (&kb, &ka)
    };
    let min_len = ca.len().min(cb.len());
    let both_ascii = ka.is_ascii() && kb.is_ascii();
    let contain_threshold = if both_ascii { 3 } else { 2 };
    if min_len >= contain_threshold && longer.contains(shorter.as_str()) {
        return true;
    }
    let dist = levenshtein(&ca, &cb);
    (min_len >= 4 && dist <= 1) || (min_len >= 7 && dist <= 2)
}

#[derive(Default)]
struct CreatorScopeStats {
    books: HashSet<String>,
    partners: HashSet<String>,
    ext_tags: HashSet<String>,
}

async fn alias_suggestions(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<SuggestionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let (canonical, aliases, target_names) =
        resolve_creator_group(&state, params.kind, &params.name).await?;
    let libraries = parse_library_ids(params.library_id.as_deref());
    let all_aliases = load_alias_map(&state, params.kind).await?;

    let mut q = catalog::discovery_scope(&user);
    push_visible_scope(&mut q, &libraries);
    q.push(
        " SELECT vb.id AS book_id,
                 CASE WHEN trim(coalesce(ba.name, '')) = '' THEN ''
                      ELSE COALESCE(ca_a.canonical, ba.name) END AS author_name,
                 CASE WHEN trim(coalesce(sm.publisher, '')) = '' THEN ''
                      ELSE COALESCE(ca_c.canonical, sm.publisher) END AS circle_name
          FROM visible_book vb
          LEFT JOIN book_author ba ON ba.book_id = vb.id
          LEFT JOIN rr_creator_alias ca_a ON ca_a.kind = 'author' AND ca_a.alias = ba.name
          LEFT JOIN series_metadata sm ON sm.series_id = vb.series_id
          LEFT JOIN rr_creator_alias ca_c ON ca_c.kind = 'circle' AND ca_c.alias = sm.publisher",
    );
    let book_relations: Vec<(String, String, String)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let ext_ns = match params.kind {
        CreatorKind::Author => "artist",
        CreatorKind::Circle => "group",
    };
    let mut eq = catalog::discovery_scope(&user);
    push_visible_scope(&mut eq, &libraries);
    eq.push(
        " SELECT e.book_id, e.value
          FROM ext_book_tag e
          JOIN visible_book vb ON vb.id = e.book_id
          WHERE e.namespace = ",
    )
    .push_bind(ext_ns);
    let ext_rows: Vec<(String, String)> = eq
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut book_ext_tags: HashMap<String, Vec<String>> = HashMap::new();
    for (book_id, value) in ext_rows {
        let key = normalize_creator_key(&value);
        if !key.is_empty() {
            book_ext_tags.entry(book_id).or_default().push(key);
        }
    }

    let mut stats_by_name: BTreeMap<String, CreatorScopeStats> = BTreeMap::new();
    for (book_id, author_name, circle_name) in book_relations {
        let (self_name, partner_name) = match params.kind {
            CreatorKind::Author => (author_name, circle_name),
            CreatorKind::Circle => (circle_name, author_name),
        };
        if self_name.is_empty() {
            continue;
        }
        let entry = stats_by_name.entry(self_name).or_default();
        entry.books.insert(book_id.clone());
        if !partner_name.is_empty() {
            entry.partners.insert(partner_name);
        }
        if let Some(tags) = book_ext_tags.get(&book_id) {
            entry.ext_tags.extend(tags.iter().cloned());
        }
    }

    let target_stats = stats_by_name.get(&canonical);
    let target_books_count = target_stats.map_or(0, |s| s.books.len() as i64);
    let target_partners = target_stats.map(|s| &s.partners);
    let target_ext_tags = target_stats.map(|s| &s.ext_tags);
    let target_norm_keys: HashSet<String> = target_names
        .iter()
        .map(|n| normalize_creator_key(n))
        .filter(|k| !k.is_empty())
        .collect();

    struct SuggestionRow {
        name: String,
        books_count: i64,
        reasons: Vec<&'static str>,
        shared_partner: bool,
        default_checked: bool,
    }

    let mut suggestions = Vec::new();
    for (cand_name, cand_stats) in &stats_by_name {
        if cand_name == &canonical {
            continue;
        }
        let mut cand_names = vec![cand_name.clone()];
        if let Some(cand_aliases) = all_aliases.get(cand_name) {
            cand_names.extend(cand_aliases.iter().cloned());
        }
        let cand_norm_keys: HashSet<String> = cand_names
            .iter()
            .map(|n| normalize_creator_key(n))
            .filter(|k| !k.is_empty())
            .collect();

        let similar_name = target_names
            .iter()
            .any(|t| cand_names.iter().any(|c| names_similar(t, c)));
        let shared_partner =
            target_partners.is_some_and(|tp| !tp.is_disjoint(&cand_stats.partners));
        let ext_tag = target_ext_tags.is_some_and(|te| {
            !te.is_disjoint(&cand_stats.ext_tags) || !te.is_disjoint(&cand_norm_keys)
        }) || !cand_stats.ext_tags.is_disjoint(&target_norm_keys);

        if !(similar_name || shared_partner || ext_tag) {
            continue;
        }

        let mut reasons = Vec::new();
        if shared_partner {
            reasons.push(match params.kind {
                CreatorKind::Author => "same_circle",
                CreatorKind::Circle => "same_author",
            });
        }
        if similar_name {
            reasons.push("similar_name");
            if params.kind == CreatorKind::Author && !shared_partner {
                reasons.push("different_circle");
            }
        }
        if ext_tag {
            reasons.push("ext_tag");
        }
        let default_checked = ext_tag || (similar_name && shared_partner);
        suggestions.push(SuggestionRow {
            name: cand_name.clone(),
            books_count: cand_stats.books.len() as i64,
            reasons,
            shared_partner,
            default_checked,
        });
    }

    suggestions.sort_by(|a, b| {
        b.default_checked
            .cmp(&a.default_checked)
            .then_with(|| b.reasons.len().cmp(&a.reasons.len()))
            .then_with(|| b.books_count.cmp(&a.books_count))
            .then_with(|| a.name.cmp(&b.name))
    });
    suggestions.truncate(20);

    Ok(Json(json!({
        "kind": params.kind.as_str(),
        "canonical": canonical,
        "booksCount": target_books_count,
        "aliases": aliases,
        "suggestions": suggestions.into_iter().map(|s| json!({
            "name": s.name,
            "booksCount": s.books_count,
            "reasons": s.reasons,
            "sharedCircle": s.shared_partner,
            "defaultChecked": s.default_checked,
        })).collect::<Vec<_>>(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_bucket_maps_latin_kana_and_other() {
        assert_eq!(initial_bucket("alice"), "A");
        assert_eq!(initial_bucket("Élodie"), "E");
        assert_eq!(initial_bucket("みずの"), "ま");
        assert_eq!(initial_bucket("ゲスト"), "か");
        assert_eq!(initial_bucket("水野"), "other");
        assert_eq!(initial_bucket("123"), "other");
    }

    #[test]
    fn creator_name_similarity_handles_kana_and_romanji() {
        assert!(names_similar("水野 みずの", "みずの"));
        assert!(names_similar("Mizuno-Mizuno", "Mizuno Mizuno"));
        assert!(names_similar("テスト", "てすと"));
        assert!(!names_similar("Alice", "Bob"));
    }
}
