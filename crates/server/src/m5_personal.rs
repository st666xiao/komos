use komga_core::events::{Change, Event};
pub(crate) mod annotations;
mod sessions;

use crate::{
    compat::{
        authenticate, bad_request,
        catalog::{self, BOOK_LIBRARY_ACCESS, Kind, SHOW_HIDDEN_PREFERENCE},
        db_error,
    },
    error::ApiError,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    middleware,
    routing::{get, put},
};
use komga_core::AuthUser;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection, SqlitePool};
use std::collections::{HashMap, HashSet};

pub(crate) const DOUJIN_BLOCKED_TAGS_PREFERENCE: &str = "doujinBlockedTags";
pub(crate) const APPEARANCE_PREFERENCE: &str = "appearance";

fn valid_theme_style_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (2..=39).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn validate_appearance_value(value: &Value) -> Result<(), ApiError> {
    let obj = value
        .as_object()
        .ok_or_else(|| bad_request("appearance must be a JSON object"))?;
    for (key, field) in obj {
        match key.as_str() {
            "style" => {
                let s = field
                    .as_str()
                    .ok_or_else(|| bad_request("appearance.style must be a string"))?;
                if !valid_theme_style_id(s) {
                    return Err(bad_request("invalid appearance.style"));
                }
            }
            "button" => {
                let s = field
                    .as_str()
                    .ok_or_else(|| bad_request("appearance.button must be a string"))?;
                if !matches!(s, "ink" | "thin" | "round") {
                    return Err(bad_request("invalid appearance.button"));
                }
            }
            "density" => {
                let s = field
                    .as_str()
                    .ok_or_else(|| bad_request("appearance.density must be a string"))?;
                if !matches!(s, "tight" | "std" | "loose") {
                    return Err(bad_request("invalid appearance.density"));
                }
            }
            "background" => {
                let bg = field
                    .as_object()
                    .ok_or_else(|| bad_request("appearance.background must be an object"))?;
                for (bg_key, bg_val) in bg {
                    match bg_key.as_str() {
                        "kind" => {
                            let s = bg_val.as_str().ok_or_else(|| {
                                bad_request("appearance.background.kind must be a string")
                            })?;
                            if !matches!(s, "grid" | "plain" | "theme" | "own") {
                                return Err(bad_request("invalid appearance.background.kind"));
                            }
                        }
                        "sheet" => {
                            let n = bg_val.as_i64().ok_or_else(|| {
                                bad_request("appearance.background.sheet must be an integer")
                            })?;
                            if !(90..=100).contains(&n) {
                                return Err(bad_request(
                                    "appearance.background.sheet must be between 90 and 100",
                                ));
                            }
                        }
                        "fit" => {
                            let s = bg_val.as_str().ok_or_else(|| {
                                bad_request("appearance.background.fit must be a string")
                            })?;
                            if !matches!(s, "cover" | "tile") {
                                return Err(bad_request("invalid appearance.background.fit"));
                            }
                        }
                        _ => return Err(bad_request("unknown field in appearance.background")),
                    }
                }
            }
            _ => return Err(bad_request("unknown field in appearance")),
        }
    }
    Ok(())
}

pub(crate) fn validate_appearance_json_str(raw: &str) -> Result<(), ApiError> {
    if raw.len() > 65536 {
        return Err(bad_request("appearance value is too large"));
    }
    let value: Value =
        serde_json::from_str(raw).map_err(|_| bad_request("appearance must be valid JSON"))?;
    validate_appearance_value(&value)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BlockedTag {
    pub(crate) namespace: String,
    pub(crate) value: String,
}

fn parse_and_normalize_blocked_tags(value: &Value) -> Result<Vec<BlockedTag>, ApiError> {
    let arr = value
        .as_array()
        .ok_or_else(|| bad_request("doujinBlockedTags must be an array"))?;
    if arr.len() > 500 {
        return Err(bad_request("doujinBlockedTags cannot exceed 500 items"));
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let obj = item
            .as_object()
            .ok_or_else(|| bad_request("each blocked tag must be an object"))?;
        let ns_raw = obj
            .get("namespace")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request("blocked tag namespace must be a string"))?;
        let val_raw = obj
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request("blocked tag value must be a string"))?;
        let ns = ns_raw.trim().to_ascii_lowercase();
        let val = val_raw.trim().to_lowercase();
        if ns.is_empty()
            || ns.len() > 64
            || ns.chars().any(char::is_control)
            || val.is_empty()
            || val.len() > 256
            || val.chars().any(char::is_control)
        {
            return Err(bad_request("invalid blocked tag namespace or value"));
        }
        if seen.insert((ns.clone(), val.clone())) {
            out.push(BlockedTag {
                namespace: ns,
                value: val,
            });
        }
    }
    Ok(out)
}

pub(crate) async fn load_blocked_tags(
    reader: &SqlitePool,
    user_id: &str,
) -> Result<Vec<BlockedTag>, ApiError> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM user_pref WHERE user_id=?1 AND key=?2")
            .bind(user_id)
            .bind(DOUJIN_BLOCKED_TAGS_PREFERENCE)
            .fetch_optional(reader)
            .await
            .map_err(db_error)?;
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return Ok(Vec::new());
    };
    Ok(parse_and_normalize_blocked_tags(&parsed).unwrap_or_default())
}

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/rr/v1/books/{id}/state",
            get(get_book).patch(patch_book),
        )
        .route(
            "/api/rr/v1/series/{id}/state",
            get(get_series).patch(patch_series),
        )
        .route("/api/rr/v1/personal-series", get(list_series))
        .route(
            "/api/rr/v1/preferences",
            get(get_preferences).patch(patch_preferences),
        )
        .route("/api/rr/v1/pinned-pages", get(list_pins))
        .route("/api/rr/v1/books/{id}/pinned-pages", get(list_book_pins))
        .route(
            "/api/rr/v1/books/{id}/pinned-pages/{page}",
            put(pin_page).delete(unpin_page),
        )
        .merge(annotations::routes())
        .merge(sessions::routes())
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

#[derive(Default, FromRow, Serialize)]
struct BookState {
    favorite: bool,
    hidden: bool,
    want: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BookPatch {
    favorite: Option<bool>,
    hidden: Option<bool>,
    want: Option<bool>,
}

async fn book_state(state: &AppState, user: &AuthUser, id: &str) -> Result<BookState, ApiError> {
    let row = sqlx::query_as(
        "SELECT favorite,hidden,want FROM user_book_state WHERE user_id=?1 AND book_id=?2",
    )
    .bind(&user.id)
    .bind(id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok(row.unwrap_or_default())
}

async fn get_book(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<BookState>, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    Ok(Json(book_state(&state, &user, &id).await?))
}

async fn patch_book(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(patch): Json<BookPatch>,
) -> Result<Json<BookState>, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    if patch.favorite.is_none() && patch.hidden.is_none() && patch.want.is_none() {
        return Ok(Json(book_state(&state, &user, &id).await?));
    }
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let previous = if patch.hidden.is_some() {
        sqlx::query_scalar::<_, bool>(
            "SELECT hidden FROM user_book_state WHERE user_id=? AND book_id=?",
        )
        .bind(&user.id)
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .unwrap_or_default()
    } else {
        false
    };
    let row = sqlx::query_as::<_, BookState>(
        "INSERT INTO user_book_state(user_id,book_id,favorite,hidden,want)
         VALUES(?1,?2,coalesce(?3,0),coalesce(?4,0),coalesce(?5,0))
         ON CONFLICT(user_id,book_id) DO UPDATE SET
             favorite=coalesce(?3,favorite), hidden=coalesce(?4,hidden), want=coalesce(?5,want),
             -- While hidden, preserve the timestamp of the transition into this list.
             updated_at=CASE WHEN hidden<>coalesce(?4,hidden)
                                  OR (hidden=0 AND (favorite<>coalesce(?3,favorite) OR want<>coalesce(?5,want)))
                             THEN excluded.updated_at ELSE updated_at END
         RETURNING favorite,hidden,want",
    )
    .bind(&user.id)
    .bind(&id)
    .bind(patch.favorite)
    .bind(patch.hidden)
    .bind(patch.want)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let event = if patch.hidden.is_some() && previous != row.hidden {
        let (series, library): (String, String) =
            sqlx::query_as("SELECT series_id,library_id FROM book WHERE id=?")
                .bind(&id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        Some(Event::book(Change::Changed, &id, &series, &library))
    } else {
        None
    };
    tx.commit().await.map_err(db_error)?;
    if let Some(event) = event {
        state.events.publish(event);
    }
    Ok(Json(row))
}

#[derive(Default, FromRow, Serialize)]
struct SeriesState {
    hidden: bool,
    want: bool,
    favorite: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeriesPatch {
    hidden: Option<bool>,
    want: Option<bool>,
    favorite: Option<bool>,
}

async fn series_state(
    state: &AppState,
    user: &AuthUser,
    id: &str,
) -> Result<SeriesState, ApiError> {
    let row = sqlx::query_as(
        "SELECT hidden,want,favorite FROM user_series_state WHERE user_id=?1 AND series_id=?2",
    )
    .bind(&user.id)
    .bind(id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok(row.unwrap_or_default())
}

async fn get_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<SeriesState>, ApiError> {
    catalog::require(&state, &user, Kind::Series, &id).await?;
    Ok(Json(series_state(&state, &user, &id).await?))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SeriesList {
    Hidden,
    Want,
    Favorite,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeriesListQuery {
    state: SeriesList,
    library_id: Option<String>,
    #[serde(default)]
    page: u32,
    size: Option<u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SeriesListPage {
    content: Vec<PersonalSeries>,
    total_elements: i64,
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct PersonalSeries {
    id: String,
    library_id: String,
    title: String,
    display_title: Option<String>,
    books_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    hidden_updated_at: Option<String>,
}

async fn list_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<SeriesListQuery>,
) -> Result<Json<SeriesListPage>, ApiError> {
    let size = params.size.unwrap_or(20);
    if !(1..=100).contains(&size) {
        return Err(bad_request("size must be between 1 and 100"));
    }
    let build = |columns: &str| {
        let mut q = catalog::scoped(&user);
        q.push(" SELECT ").push(columns).push(
            " FROM user_series_state us JOIN series s ON s.id=us.series_id
              LEFT JOIN series_metadata sm ON sm.series_id=s.id
              WHERE us.user_id=(SELECT id FROM viewer) AND s.id IN (SELECT id FROM series_scope)",
        );
        q.push(match params.state {
            // Scanning marks a series deleted once its last book is gone. It must
            // stay listed, or a hidden choice could not be taken back.
            SeriesList::Hidden => " AND us.hidden=1",
            SeriesList::Want => " AND us.want=1 AND s.deleted_at IS NULL",
            SeriesList::Favorite => " AND us.favorite=1 AND s.deleted_at IS NULL",
        });
        if let Some(library_id) = &params.library_id {
            q.push(" AND s.library_id=").push_bind(library_id.clone());
        }
        q
    };
    let total_elements = build("count(*)")
        .build_query_scalar()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut q = build(
        "s.id,s.library_id,coalesce(sm.title,s.name) AS title,
         (SELECT t.title FROM display_title t WHERE t.entity='series' AND t.target_id=s.id) AS display_title,
         (SELECT count(*) FROM book b WHERE b.series_id=s.id AND b.deleted_at IS NULL) AS books_count,
         CASE WHEN us.hidden=1 THEN us.updated_at END AS hidden_updated_at",
    );
    q.push(" ORDER BY coalesce(display_title,coalesce(sm.title,s.name)) COLLATE KOMGA_SORT,s.id LIMIT ")
        .push_bind(i64::from(size))
        .push(" OFFSET ")
        .push_bind(i64::from(params.page) * i64::from(size));
    let content = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(Json(SeriesListPage {
        content,
        total_elements,
    }))
}

async fn patch_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(patch): Json<SeriesPatch>,
) -> Result<Json<SeriesState>, ApiError> {
    catalog::require(&state, &user, Kind::Series, &id).await?;
    if patch.hidden.is_none() && patch.want.is_none() && patch.favorite.is_none() {
        return Ok(Json(series_state(&state, &user, &id).await?));
    }
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let previous = if patch.hidden.is_some() {
        sqlx::query_scalar::<_, bool>(
            "SELECT hidden FROM user_series_state WHERE user_id=? AND series_id=?",
        )
        .bind(&user.id)
        .bind(&id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .unwrap_or_default()
    } else {
        false
    };
    let row = sqlx::query_as::<_, SeriesState>(
        "INSERT INTO user_series_state(user_id,series_id,hidden,want,favorite)
         VALUES(?1,?2,coalesce(?3,0),coalesce(?4,0),coalesce(?5,0))
         ON CONFLICT(user_id,series_id) DO UPDATE SET
             hidden=coalesce(?3,hidden), want=coalesce(?4,want), favorite=coalesce(?5,favorite),
             updated_at=CASE WHEN hidden<>coalesce(?3,hidden)
                                  OR (hidden=0 AND (want<>coalesce(?4,want) OR favorite<>coalesce(?5,favorite)))
                             THEN excluded.updated_at ELSE updated_at END
         RETURNING hidden,want,favorite",
    )
    .bind(&user.id)
    .bind(&id)
    .bind(patch.hidden)
    .bind(patch.want)
    .bind(patch.favorite)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let event = if patch.hidden.is_some() && previous != row.hidden {
        let library: String = sqlx::query_scalar("SELECT library_id FROM series WHERE id=?")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        Some(Event::series(Change::Changed, &id, &library))
    } else {
        None
    };
    tx.commit().await.map_err(db_error)?;
    if let Some(event) = event {
        state.events.publish(event);
    }
    Ok(Json(row))
}

async fn preferences(
    connection: &mut SqliteConnection,
    user: &str,
) -> Result<Map<String, Value>, ApiError> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key,value FROM user_pref WHERE user_id=?")
            .bind(user)
            .fetch_all(connection)
            .await
            .map_err(db_error)?;
    let mut prefs: Map<String, Value> = rows
        .into_iter()
        .map(|(key, value)| {
            let decoded = serde_json::from_str(&value).unwrap_or(Value::String(value));
            (key, decoded)
        })
        .collect();
    let show_hidden = prefs.get(SHOW_HIDDEN_PREFERENCE) == Some(&Value::Bool(true));
    prefs.insert(SHOW_HIDDEN_PREFERENCE.to_owned(), Value::Bool(show_hidden));
    Ok(prefs)
}

async fn get_preferences(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Map<String, Value>>, ApiError> {
    let mut reader = state.pools.reader.acquire().await.map_err(db_error)?;
    Ok(Json(preferences(&mut reader, &user.id).await?))
}

async fn patch_preferences(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(patch): Json<Map<String, Value>>,
) -> Result<Json<Map<String, Value>>, ApiError> {
    if patch.len() > 64 {
        return Err(bad_request("too many preferences in one patch"));
    }
    if let Some(value) = patch.get(SHOW_HIDDEN_PREFERENCE)
        && !value.is_boolean()
        && !value.is_null()
    {
        return Err(bad_request(
            "showHiddenInCompatibleClients must be a Boolean",
        ));
    }
    // Clients that predate the annotation table still send whole lists here.
    let mut annotated = HashMap::new();
    for key in patch.keys() {
        if let Some(book) = annotations::legacy_book(&state, &user, key).await? {
            annotated.insert(key.clone(), book);
        }
    }
    let mut transaction = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    for (key, mut value) in patch {
        if key.is_empty() || key.len() > 128 || key.chars().any(char::is_control) {
            return Err(bad_request("invalid preference key"));
        }
        if let Some(book) = annotated.get(&key) {
            if value.to_string().len() > 65536 {
                return Err(bad_request("preference value is too large"));
            }
            annotations::write_legacy(&mut transaction, &user.id, book, value).await?;
            continue;
        }
        // A tab opened before the upgrade still stores favourite series as preferences.
        if let Some(series) = key.strip_prefix("seriesFavorite.") {
            sqlx::query(
                "INSERT INTO user_series_state(user_id,series_id,favorite)
                 SELECT ?1,id,?3 FROM series WHERE id=?2
                 ON CONFLICT(user_id,series_id) DO UPDATE SET favorite=excluded.favorite",
            )
            .bind(&user.id)
            .bind(series)
            .bind(value == Value::Bool(true))
            .execute(&mut *transaction)
            .await
            .map_err(db_error)?;
            continue;
        }
        if key == DOUJIN_BLOCKED_TAGS_PREFERENCE && !value.is_null() {
            let normalized = parse_and_normalize_blocked_tags(&value)?;
            value = serde_json::to_value(normalized)
                .map_err(|_| bad_request("invalid blocked tags"))?;
        }
        if key == APPEARANCE_PREFERENCE && !value.is_null() {
            validate_appearance_value(&value)?;
        }
        if value.is_null() {
            sqlx::query("DELETE FROM user_pref WHERE user_id=?1 AND key=?2")
                .bind(&user.id)
                .bind(key)
                .execute(&mut *transaction)
                .await
                .map_err(db_error)?;
        } else {
            let text = value.to_string();
            if text.len() > 65536 {
                return Err(bad_request("preference value is too large"));
            }
            sqlx::query(
                "INSERT INTO user_pref(user_id,key,value) VALUES(?1,?2,?3)
                 ON CONFLICT(user_id,key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at
                 WHERE value<>excluded.value",
            )
            .bind(&user.id)
            .bind(key)
            .bind(text)
            .execute(&mut *transaction)
            .await
            .map_err(db_error)?;
        }
    }
    let result = preferences(&mut transaction, &user.id).await?;
    transaction.commit().await.map_err(db_error)?;
    Ok(Json(result))
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PrivateList {
    include_hidden: bool,
    limit: Option<u16>,
    offset: Option<u32>,
}

impl PrivateList {
    fn apply(&self, query: &mut QueryBuilder<'_, Sqlite>) {
        query
            .push(" LIMIT ")
            .push_bind(i64::from(self.limit.unwrap_or(50).clamp(1, 200)))
            .push(" OFFSET ")
            .push_bind(i64::from(self.offset.unwrap_or_default()));
    }
}

pub(crate) fn personal_scope(user: &AuthUser, include_hidden: bool) -> QueryBuilder<'_, Sqlite> {
    let mut q = catalog::scoped(user);
    q.push(
        ", personal_books AS (
         SELECT b.id FROM book b JOIN series s ON b.series_id=s.id CROSS JOIN viewer v
         WHERE b.deleted_at IS NULL AND s.deleted_at IS NULL
           AND s.id IN (SELECT id FROM series_scope) AND ",
    )
    .push(BOOK_LIBRARY_ACCESS);
    if !include_hidden {
        q.push(
            " AND NOT EXISTS (SELECT 1 FROM user_series_state h
                               WHERE h.user_id=v.id AND h.series_id=s.id AND h.hidden=1)
              AND NOT EXISTS (SELECT 1 FROM user_book_state h
                               WHERE h.user_id=v.id AND h.book_id=b.id AND h.hidden=1)",
        );
    }
    q.push(") ");
    q
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct PinnedPage {
    book_id: String,
    page: i64,
    created_at: String,
    width: Option<i64>,
    height: Option<i64>,
    is_color: Option<bool>,
    is_ad_suspect: Option<bool>,
}

async fn pins(
    state: &AppState,
    user: &AuthUser,
    id: Option<&str>,
    list: &PrivateList,
) -> Result<Json<Vec<PinnedPage>>, ApiError> {
    let mut q = personal_scope(user, list.include_hidden);
    q.push(
        "SELECT p.book_id,p.page,p.created_at,bp.width,bp.height,bp.is_color,bp.is_ad_suspect
         FROM pinned_page p LEFT JOIN book_page bp
             ON bp.book_id=p.book_id AND bp.page_number=p.page
         WHERE p.user_id=(SELECT id FROM viewer)
           AND p.book_id IN (SELECT id FROM personal_books)",
    );
    if let Some(id) = id {
        q.push(" AND p.book_id=").push_bind(id);
    }
    q.push(" ORDER BY p.created_at DESC,p.book_id,p.page");
    list.apply(&mut q);
    Ok(Json(
        q.build_query_as()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?,
    ))
}

async fn list_pins(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(list): Query<PrivateList>,
) -> Result<Json<Vec<PinnedPage>>, ApiError> {
    pins(&state, &user, None, &list).await
}

async fn list_book_pins(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(list): Query<PrivateList>,
) -> Result<Json<Vec<PinnedPage>>, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    pins(&state, &user, Some(&id), &list).await
}

async fn validate_page(state: &AppState, book: &str, page: i64) -> Result<(), ApiError> {
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM media m JOIN book b ON b.id=m.book_id
                WHERE b.id=?1 AND b.deleted_at IS NULL AND m.status='READY' AND ?2 BETWEEN 1 AND m.page_count)",
    )
    .bind(book)
    .bind(page)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;
    if !available {
        return Err(bad_request("page is outside the book"));
    }
    Ok(())
}

async fn pin_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, page)): Path<(String, i64)>,
) -> Result<StatusCode, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    validate_page(&state, &id, page).await?;
    sqlx::query(
        "INSERT INTO pinned_page(user_id,book_id,page) VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
    )
    .bind(&user.id)
    .bind(id)
    .bind(page)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unpin_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, page)): Path<(String, i64)>,
) -> Result<StatusCode, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    if page <= 0 {
        return Err(bad_request("page must be positive"));
    }
    sqlx::query("DELETE FROM pinned_page WHERE user_id=?1 AND book_id=?2 AND page=?3")
        .bind(&user.id)
        .bind(id)
        .bind(page)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}
