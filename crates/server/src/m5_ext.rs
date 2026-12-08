//! Same-origin access to the separately configured Komga scraper.

use crate::{
    auth::sha256_hex,
    compat::{
        authenticate, bad_request,
        catalog::{self, BOOK_LIBRARY_ACCESS, Kind},
        db_error, forbidden, missing, record_history_optional,
    },
    error::ApiError,
    state::AppState,
};
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{OriginalUri, Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use komga_core::{AppError, AuthUser};
use komga_ext::{
    DETAIL_LIMIT, DisplayTitles, RATINGS_PATH, Ratings, SNAPSHOT_LIMIT, Scraper, TITLES_PATH,
    mirror,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    time::{Duration, Instant},
};
use tokio::{
    sync::{Notify, watch},
    time::MissedTickBehavior,
};
use url::{Url, form_urlencoded};

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/ext/health", get(health))
        .route("/api/ext/ratings", get(ratings))
        .route("/api/ext/ratings/movers", get(ratings_movers))
        .route(
            "/api/ext/ratings/refresh/status",
            get(ratings_refresh_status),
        )
        .route("/api/ext/ratings/refresh", post(ratings_refresh))
        .route("/api/ext/display-titles", get(titles))
        .route("/api/ext/display-titles/search", get(search_titles))
        .route(
            "/api/ext/books/{id}/display-title",
            put(write_display_title).delete(write_display_title),
        )
        .route(
            "/api/ext/series/{id}/display-title",
            put(write_display_title).delete(write_display_title),
        )
        .route("/api/ext/books/{id}", get(details))
        .route("/api/ext/books/{id}/comments", get(details))
        .route(
            "/api/ext/books/{id}/dlsite",
            get(details).delete(dlsite_unbind),
        )
        .route(
            "/api/ext/series/{id}/bangumi",
            get(details).delete(bangumi_unbind),
        )
        .route("/api/ext/books/{id}/match", post(ehentai_match))
        .route("/api/ext/books/{id}/bind", post(ehentai_bind))
        .route("/api/ext/books/{id}/binding", delete(ehentai_unbind))
        .route("/api/ext/books/{id}/refresh", post(ehentai_refresh))
        .route("/api/ext/books/{id}/dlsite/match", post(dlsite_match))
        .route("/api/ext/books/{id}/dlsite/bind", post(dlsite_bind))
        .route("/api/ext/books/{id}/dlsite/refresh", post(dlsite_refresh))
        .route("/api/ext/series/{id}/bangumi/match", post(bangumi_match))
        .route("/api/ext/series/{id}/bangumi/bind", post(bangumi_bind))
        .route(
            "/api/ext/series/{id}/bangumi/refresh",
            post(bangumi_refresh),
        )
        .route("/api/ext/unmatched", get(unmatched))
        .route("/api/ext/unmatched/count", get(unmatched_count))
        .route("/api/ext/idle-match/status", get(idle_match_status))
        .route("/api/ext/idle-match/pause", post(idle_match_pause))
        .route("/api/ext/idle-match/resume", post(idle_match_resume))
        .route("/api/ext/idle-match/run-now", post(idle_match_run_now))
        .route("/api/ext/img", get(image))
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

fn mark_ext_sync_needed(state: &AppState) {
    state.notify_ext_sync();
}

const SINGLE_REGISTER_TTL: Duration = Duration::from_secs(600);
const MAX_REGISTER_NAME_CHARS: usize = 500;
const MAX_REGISTER_BATCH_SIZE: usize = 200;

#[derive(Clone, Copy, Debug)]
pub struct RegisterOptions {
    pub initial_delay: Duration,
    pub batch_interval: Duration,
    pub batch_size: usize,
}

impl Default for RegisterOptions {
    fn default() -> Self {
        Self {
            initial_delay: Duration::from_secs(30),
            batch_interval: Duration::from_secs(1),
            batch_size: MAX_REGISTER_BATCH_SIZE,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RegisterBookItem {
    id: String,
    name: String,
    pages: i64,
    series_id: String,
}

#[derive(sqlx::FromRow)]
struct RegisterBookRow {
    id: String,
    name: String,
    meta_title: String,
    pages: i64,
    series_id: String,
}

fn build_register_item(row: RegisterBookRow) -> Option<(RegisterBookItem, String)> {
    let trimmed_name = row.name.trim();
    let resolved = if trimmed_name.is_empty() {
        row.meta_title.trim()
    } else {
        trimmed_name
    };
    if resolved.is_empty() || resolved.chars().count() > MAX_REGISTER_NAME_CHARS {
        return None;
    }
    let name = resolved.to_owned();
    let digest = sha256_hex(&format!(
        "{}\0{}\0{}\0{}",
        row.id, name, row.pages, row.series_id
    ));
    Some((
        RegisterBookItem {
            id: row.id,
            name,
            pages: row.pages,
            series_id: row.series_id,
        },
        digest,
    ))
}

async fn register_changed_books(
    state: &AppState,
    client: &Scraper,
    registered: &mut HashMap<String, String>,
    options: RegisterOptions,
) {
    let rows = match sqlx::query_as::<_, RegisterBookRow>(
        "SELECT b.id, b.name, COALESCE(bm.title, '') AS meta_title, m.page_count AS pages, b.series_id
         FROM book b
         JOIN media m ON m.book_id = b.id
         LEFT JOIN book_metadata bm ON bm.book_id = b.id
         WHERE b.deleted_at IS NULL AND m.status = 'READY'
         ORDER BY b.id",
    )
    .fetch_all(&state.pools.reader)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(%error, "failed to load books for scraper registration");
            return;
        }
    };

    let mut active_ids = HashSet::with_capacity(rows.len());
    let mut pending: Vec<(RegisterBookItem, String)> = Vec::new();
    for row in rows {
        active_ids.insert(row.id.clone());
        let Some((item, digest)) = build_register_item(row) else {
            continue;
        };
        if registered
            .get(&item.id)
            .is_none_or(|existing| existing != &digest)
        {
            pending.push((item, digest));
        }
    }
    registered.retain(|id, _| active_ids.contains(id));

    if pending.is_empty() {
        return;
    }

    let batch_size = options.batch_size.clamp(1, MAX_REGISTER_BATCH_SIZE);
    for (idx, chunk) in pending.chunks(batch_size).enumerate() {
        if idx > 0 && !options.batch_interval.is_zero() {
            tokio::time::sleep(options.batch_interval).await;
        }
        let books: Vec<&RegisterBookItem> = chunk.iter().map(|(item, _)| item).collect();
        let payload = json!({ "books": books, "bulk": true });
        match client
            .post_json("/api/books/register", Some(&payload), DETAIL_LIMIT)
            .await
        {
            Ok(resp) if resp.status.is_success() => {
                for (item, digest) in chunk {
                    registered.insert(item.id.clone(), digest.clone());
                }
            }
            Ok(resp) => {
                tracing::debug!(status = %resp.status, "scraper rejected book registration batch");
                break;
            }
            Err(error) => {
                tracing::debug!(%error, "scraper book registration batch failed");
                break;
            }
        }
    }
}

fn should_register_single_book(state: &AppState, book_id: &str) -> bool {
    let now = Instant::now();
    let mut cache = state
        .ext_single_register_at
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if cache
        .get(book_id)
        .is_some_and(|at| now.duration_since(*at) < SINGLE_REGISTER_TTL)
    {
        return false;
    }
    if cache.len() >= 2048 {
        cache.retain(|_, at| now.duration_since(*at) < SINGLE_REGISTER_TTL);
    }
    cache.insert(book_id.to_owned(), now);
    true
}

fn spawn_single_book_register(state: &AppState, client: &Scraper, book_id: &str) {
    if !should_register_single_book(state, book_id) {
        return;
    }
    let state = state.clone();
    let client = client.clone();
    let book_id = book_id.to_owned();
    tokio::spawn(async move {
        let row = match sqlx::query_as::<_, RegisterBookRow>(
            "SELECT b.id, b.name, COALESCE(bm.title, '') AS meta_title, m.page_count AS pages, b.series_id
             FROM book b
             JOIN media m ON m.book_id = b.id
             LEFT JOIN book_metadata bm ON bm.book_id = b.id
             WHERE b.id = ? AND b.deleted_at IS NULL AND m.status = 'READY'",
        )
        .bind(&book_id)
        .fetch_optional(&state.pools.reader)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(error) => {
                tracing::debug!(book_id, %error, "failed to load single book for registration");
                return;
            }
        };
        let Some((item, _)) = build_register_item(row) else {
            return;
        };
        if !scraper_enabled(&state) {
            return;
        }
        let payload = json!({ "books": [item], "bulk": false });
        match client
            .post_json("/api/books/register", Some(&payload), DETAIL_LIMIT)
            .await
        {
            Ok(resp) if resp.status.is_success() => {}
            Ok(resp) => {
                tracing::debug!(book_id, status = %resp.status, "single book registration rejected");
            }
            Err(error) => {
                tracing::debug!(book_id, %error, "single book registration failed");
            }
        }
    });
}

/// Starts a full refresh immediately, then periodically, while the sidecar is configured.
/// Shut down without waiting for an unreachable sidecar's network timeout.
pub async fn run(state: AppState, shutdown: watch::Receiver<bool>) {
    run_with_register_options(state, shutdown, RegisterOptions::default()).await;
}

pub async fn run_with_register_options(
    state: AppState,
    mut shutdown: watch::Receiver<bool>,
    options: RegisterOptions,
) {
    let Some(config) = state.config.ext.base_url.as_deref() else {
        return;
    };
    let client = match Scraper::new(config) {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "scraper synchronization disabled");
            return;
        }
    };
    let work = async {
        if let Some(mut changes) = state
            .plugins
            .as_ref()
            .and_then(|plugins| plugins.scraper_changes())
        {
            while changes.wait_for(|enabled| *enabled).await.is_ok() {
                tokio::select! {
                    biased;
                    _ = changes.changed() => {},
                    _ = run_configured(&state, &client, options) => {},
                }
            }
        } else {
            run_configured(&state, &client, options).await;
        }
    };
    tokio::select! {
        biased;
        _ = shutdown.wait_for(|stopped| *stopped) => {},
        _ = work => {},
    }
}

async fn run_configured(state: &AppState, client: &Scraper, options: RegisterOptions) {
    let mut timer = tokio::time::interval(Duration::from_secs(
        state.config.ext.sync_interval_secs.max(1),
    ));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let register_trigger = Notify::new();
    let refresh = async {
        let mut first = true;
        loop {
            if first {
                timer.tick().await;
                first = false;
            } else {
                tokio::select! {
                    _ = timer.tick() => {},
                    _ = state.ext_sync_notify.notified() => {},
                }
            }
            state
                .ext_sync_dirty
                .store(false, std::sync::atomic::Ordering::Release);
            let (metadata, motion) = tokio::join!(
                synchronize(state, client),
                synchronize_motion(state, client),
            );
            if let Err(error) = metadata {
                tracing::warn!(%error, "scraper synchronization failed");
            }
            if let Err(error) = motion {
                tracing::warn!(%error, "scraper motion synchronization failed");
            }
            register_trigger.notify_one();
        }
    };
    let register = async {
        if !options.initial_delay.is_zero() {
            tokio::time::sleep(options.initial_delay).await;
        }
        let mut registered: HashMap<String, String> = HashMap::new();
        register_changed_books(state, client, &mut registered, options).await;
        loop {
            register_trigger.notified().await;
            register_changed_books(state, client, &mut registered, options).await;
        }
    };
    tokio::join!(refresh, register);
}

async fn synchronize(state: &AppState, client: &Scraper) -> Result<(), komga_ext::Error> {
    let (ratings, titles) = client.snapshot().await?;
    mirror(&state.pools.writer, &ratings, &titles).await
}

#[derive(Deserialize)]
struct MotionVideo {
    size: u64,
    #[serde(rename = "mtime")]
    _modified_at: i64,
}

async fn synchronize_motion(state: &AppState, client: &Scraper) -> Result<(), komga_ext::Error> {
    let response = client.get("/api/motion", SNAPSHOT_LIMIT).await?;
    // Scrapers predating the motion endpoint, and stale snapshots after a
    // scraper-side failure, leave the last complete local index intact.
    if response.status == StatusCode::NOT_FOUND || response.headers.contains_key("X-Motion-Stale") {
        return Ok(());
    }
    let index: BTreeMap<String, MotionVideo> = response.json()?;
    let ids: Vec<_> = index
        .iter()
        .filter_map(|(id, video)| (video.size > 0).then_some(id))
        .collect();
    let ids = serde_json::to_string(&ids).map_err(|_| komga_ext::Error::InvalidJson)?;
    let mut tx = state.pools.writer.begin().await?;
    sqlx::query(
        "DELETE FROM ext_series_motion WHERE series_id NOT IN (SELECT value FROM json_each(?))",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO ext_series_motion(series_id)
        SELECT s.id FROM json_each(?) motion JOIN series s ON s.id=motion.value",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug)]
enum ProxyError {
    Local(ApiError),
    Disabled,
    Upstream(komga_ext::Error),
}

impl From<ApiError> for ProxyError {
    fn from(error: ApiError) -> Self {
        Self::Local(error)
    }
}

impl From<komga_ext::Error> for ProxyError {
    fn from(error: komga_ext::Error) -> Self {
        Self::Upstream(error)
    }
}

impl IntoResponse for ProxyError {
    fn into_response(self) -> Response {
        let (status, detail) = match self {
            Self::Local(error) => return error.into_response(),
            Self::Disabled => (StatusCode::SERVICE_UNAVAILABLE, "Scraper is not configured"),
            Self::Upstream(komga_ext::Error::Timeout(_)) => {
                (StatusCode::GATEWAY_TIMEOUT, "Scraper request timed out")
            }
            Self::Upstream(error) => {
                tracing::debug!(%error, "scraper proxy request failed");
                (StatusCode::BAD_GATEWAY, "Scraper request failed")
            }
        };
        (status, Json(json!({"detail":detail}))).into_response()
    }
}

fn scraper(state: &AppState) -> Result<Scraper, ProxyError> {
    if !scraper_enabled(state) {
        return Err(ProxyError::Disabled);
    }
    Ok(Scraper::new(
        state
            .config
            .ext
            .base_url
            .as_deref()
            .ok_or(ProxyError::Disabled)?,
    )?)
}

fn scraper_enabled(state: &AppState) -> bool {
    state
        .plugins
        .as_ref()
        .is_none_or(|plugins| plugins.scraper_enabled())
}

async fn health(State(state): State<AppState>) -> Result<Json<Value>, ProxyError> {
    let status: Value = scraper(&state)?
        .get("/health", DETAIL_LIMIT)
        .await?
        .json()?;
    if status["status"] != "ok" {
        return Err(komga_ext::Error::InvalidJson.into());
    }
    Ok(Json(json!({"status":"ok"})))
}

async fn visible_ids(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
) -> Result<HashSet<String>, ApiError> {
    let mut q = catalog::scoped(user);
    // The remaining upstream endpoints scoped to a single explicit ID use require().
    // These payloads are discovery lists, so apply the user's own hidden marks.
    match kind {
        Kind::Book => q
            .push(
                " SELECT b.id FROM book b JOIN series s ON s.id=b.series_id CROSS JOIN viewer v
                    WHERE b.deleted_at IS NULL AND ",
            )
            .push(BOOK_LIBRARY_ACCESS)
            .push(
                " AND NOT EXISTS (SELECT 1 FROM user_book_state h
                    WHERE h.user_id=v.id AND h.book_id=b.id AND h.hidden=1)",
            ),
        Kind::Series => q.push(" SELECT s.id FROM series s CROSS JOIN viewer v WHERE true"),
    };
    q.push(
        " AND s.id IN (SELECT id FROM series_scope) AND s.deleted_at IS NULL
             AND NOT EXISTS (SELECT 1 FROM user_series_state h
                WHERE h.user_id=v.id AND h.series_id=s.id AND h.hidden=1)",
    );
    Ok(q.build_query_scalar::<String>()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?
        .into_iter()
        .collect())
}

async fn ratings(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> Result<Response, ProxyError> {
    let mut data: Ratings = scraper(&state)?
        .get(RATINGS_PATH, SNAPSHOT_LIMIT)
        .await?
        .json()?;
    let visible = visible_ids(&state, &user, Kind::Book).await?;
    data.retain(|id, _| visible.contains(id));
    let version = scoped_version(&data)?;
    Ok(conditional(&headers, &version, data))
}

async fn ratings_movers(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, ProxyError> {
    let dir = match params.get("dir").map(String::as_str) {
        None => "all",
        Some(value @ ("all" | "up" | "down" | "new")) => value,
        Some(_) => return Err(bad_request("dir must be one of all, up, down, new").into()),
    };
    let days = match params.get("days") {
        None => 7,
        Some(raw) => {
            let parsed = raw
                .parse::<i64>()
                .map_err(|_| bad_request("days must be an integer between 1 and 365"))?;
            if !(1..=365).contains(&parsed) {
                return Err(bad_request("days must be between 1 and 365").into());
            }
            parsed
        }
    };
    let limit = match params.get("limit") {
        None => 50,
        Some(raw) => {
            let parsed = raw
                .parse::<i64>()
                .map_err(|_| bad_request("limit must be an integer between 1 and 500"))?;
            if !(1..=500).contains(&parsed) {
                return Err(bad_request("limit must be between 1 and 500").into());
            }
            parsed
        }
    };
    let client = scraper(&state)?;
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("days", &days.to_string())
        .append_pair("dir", dir)
        .append_pair("limit", "500")
        .finish();
    let upstream = client
        .get(&format!("/api/ratings/movers?{query}"), DETAIL_LIMIT)
        .await?;
    if !upstream.status.is_success() {
        return proxy_json_response(upstream);
    }
    if !upstream.is_json() {
        return Err(komga_ext::Error::InvalidJson.into());
    }
    let mut data: Value =
        serde_json::from_slice(&upstream.body).map_err(|_| komga_ext::Error::InvalidJson)?;
    let visible = visible_ids(&state, &user, Kind::Book).await?;
    if let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) {
        items.retain(|item| {
            item.get("book_id")
                .and_then(Value::as_str)
                .is_some_and(|id| visible.contains(id))
        });
        items.truncate(limit as usize);
    }
    Ok(Json(data).into_response())
}

#[derive(Deserialize)]
struct UpstreamRefreshStatus {
    running: bool,
    forced: bool,
    newest_fetch_at: Option<serde_json::Number>,
    last_error: Option<String>,
}

async fn ratings_refresh_status(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Response, ProxyError> {
    let upstream = scraper(&state)?
        .get("/api/ratings/refresh/status", DETAIL_LIMIT)
        .await?;
    let mut response = if user.is_admin() {
        proxy_json_response(upstream)?
    } else if upstream.status.is_client_error() || upstream.status.is_server_error() {
        (
            upstream.status,
            Json(json!({"detail": "Scraper request failed"})),
        )
            .into_response()
    } else {
        let status: UpstreamRefreshStatus = upstream.json()?;
        (
            upstream.status,
            Json(json!({
                "running": status.running,
                "forced": status.forced,
                "newest_fetch_at": status.newest_fetch_at,
                "failed": status.last_error.is_some_and(|error| !error.is_empty()),
            })),
        )
            .into_response()
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn ratings_refresh(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Response, ProxyError> {
    require_admin(&user)?;
    let upstream = scraper(&state)?
        .post_json("/api/ratings/refresh", None, DETAIL_LIMIT)
        .await?;
    proxy_json_response(upstream)
}

async fn titles(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> Result<Response, ProxyError> {
    let mut data: DisplayTitles = scraper(&state)?
        .get(TITLES_PATH, SNAPSHOT_LIMIT)
        .await?
        .json()?;
    let books = visible_ids(&state, &user, Kind::Book).await?;
    let series = visible_ids(&state, &user, Kind::Series).await?;
    data.books.retain(|id, _| books.contains(id));
    data.series.retain(|id, entry| {
        series.contains(id) && entry.via_book.as_ref().is_none_or(|id| books.contains(id))
    });
    // Use the filtered representation as the version. Other accounts' title changes
    // must not invalidate this account's response.
    let version = scoped_version(&(&data.books, &data.series))?;
    data.version.clone_from(&version);
    Ok(conditional(&headers, &version, data))
}

#[derive(Deserialize)]
struct DisplayTitleBody {
    zh: String,
}

async fn write_display_title(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    method: Method,
    body: Result<Json<DisplayTitleBody>, JsonRejection>,
) -> Result<Response, ProxyError> {
    let (kind, entity) = if uri.path().starts_with("/api/ext/books/") {
        (Kind::Book, "books")
    } else {
        (Kind::Series, "series")
    };
    require_admin_target(&state, &user, kind, &id).await?;
    let path = format!("/api/{entity}/{id}/display-title");
    let client = scraper(&state)?;
    let upstream = if method == Method::PUT {
        let body = parse_json_body(body, "Invalid display title payload")?;
        let zh = body.zh.trim();
        if zh.is_empty() || zh.chars().count() > 200 {
            return Err(bad_request("Display title must contain 1 to 200 characters").into());
        }
        client
            .put_json(&path, &json!({ "zh": zh }), DETAIL_LIMIT)
            .await?
    } else {
        client.delete(&path, DETAIL_LIMIT).await?
    };
    if upstream.status.is_success() {
        mark_ext_sync_needed(&state);
    }
    proxy_json_response(upstream)
}

fn scoped_version(data: &impl Serialize) -> Result<String, ProxyError> {
    let body = serde_json::to_string(data).map_err(|_| komga_ext::Error::InvalidJson)?;
    Ok(sha256_hex(&body))
}

fn conditional(headers: &HeaderMap, version: &str, data: impl Serialize) -> Response {
    let etag = format!(r#""{version}""#);
    let unchanged = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|tags| tags.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag);
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Json(data).into_response()
    };
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("scoped ETag is a quoted hash"),
    );
    response
}

#[derive(Deserialize)]
struct TitleQuery {
    #[serde(default)]
    q: String,
    limit: Option<u16>,
}

#[derive(Deserialize, Serialize)]
struct TitleMatch {
    kind: String,
    target_id: String,
    zh: String,
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<i64>,
}

async fn search_titles(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<TitleQuery>,
) -> Result<Json<Vec<TitleMatch>>, ProxyError> {
    let client = scraper(&state)?;
    let text = params.q.trim();
    if text.is_empty() {
        return Ok(Json(Vec::new()));
    }
    if text.len() > 512 {
        return Err(bad_request("Title search is too long").into());
    }
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("q", text)
        .append_pair("limit", "50")
        .finish();
    let mut data: Vec<TitleMatch> = client
        .get(&format!("{TITLES_PATH}/search?{query}"), DETAIL_LIMIT)
        .await?
        .json()?;
    let books = visible_ids(&state, &user, Kind::Book).await?;
    let series = visible_ids(&state, &user, Kind::Series).await?;
    data.retain(|entry| match entry.kind.as_str() {
        "book" => books.contains(&entry.target_id),
        "series" => series.contains(&entry.target_id),
        _ => false,
    });
    data.truncate(usize::from(params.limit.unwrap_or(50).clamp(1, 50)));
    Ok(Json(data))
}

async fn details(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, ProxyError> {
    let path = uri.path().strip_prefix("/api/ext/").ok_or_else(missing)?;
    let segments: Vec<_> = path.split('/').collect();
    let (kind, id) = match segments.as_slice() {
        ["books", id] | ["books", id, "comments" | "dlsite"] => (Kind::Book, *id),
        ["series", id, "bangumi"] => (Kind::Series, *id),
        _ => return Err(missing().into()),
    };
    // IDs are plain Komga TSIDs; forbid escaped path separators before forwarding.
    if id.len() > 64
        || !id
            .bytes()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, b'-' | b'_'))
    {
        return Err(missing().into());
    }
    catalog::require(&state, &user, kind, id).await?;
    let client = scraper(&state)?;
    if matches!(segments.as_slice(), ["books", _]) {
        spawn_single_book_register(&state, &client, id);
    }
    let upstream = client.get(&format!("/api/{path}"), DETAIL_LIMIT).await?;
    if matches!(segments.as_slice(), ["books", _])
        && upstream.status.is_success()
        && upstream.is_json()
        && let Ok(data) = serde_json::from_slice::<Value>(&upstream.body)
    {
        persist_book_ext_tags(&state.pools.writer, id, &data).await;
    }
    json_response(upstream)
}

struct ExtractedExtBook {
    artists: Vec<String>,
    groups: Vec<String>,
    all_tags: Vec<(String, String)>,
    eh_gid: Option<i64>,
    eh_token: Option<String>,
    eh_url: Option<String>,
    eh_category: Option<String>,
    eh_posted: Option<String>,
    eh_rating: Option<f64>,
}

fn extract_all_ext_tags(data: &Value) -> Option<ExtractedExtBook> {
    if data.get("matched").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let tags = data.get("tags").and_then(Value::as_array)?;
    let mut artists = Vec::new();
    let mut groups = Vec::new();
    let mut all_tags = Vec::new();
    let mut seen_all = HashSet::new();
    for item in tags {
        let (ns, val) = if let Some(obj) = item.as_object() {
            let ns = obj
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let val = obj
                .get("value")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if !ns.is_empty() && !val.is_empty() {
                (ns, val)
            } else if !val.is_empty() {
                ("misc", val)
            } else if let Some(raw) = obj.get("raw").and_then(Value::as_str) {
                if let Some((ns, val)) = raw.split_once(':') {
                    (ns.trim(), val.trim())
                } else {
                    ("misc", raw.trim())
                }
            } else {
                continue;
            }
        } else if let Some(raw) = item.as_str() {
            if let Some((ns, val)) = raw.split_once(':') {
                (ns.trim(), val.trim())
            } else {
                ("misc", raw.trim())
            }
        } else {
            continue;
        };
        if val.is_empty() {
            continue;
        }
        let ns_norm = if ns.is_empty() {
            "misc".to_owned()
        } else {
            ns.to_ascii_lowercase()
        };
        let val_norm = val.to_lowercase();
        if seen_all.insert((ns_norm.clone(), val_norm.clone())) {
            all_tags.push((ns_norm.clone(), val_norm));
        }
        match ns_norm.as_str() {
            "artist" if !artists.iter().any(|existing| existing == val) => {
                artists.push(val.to_owned());
            }
            "group" if !groups.iter().any(|existing| existing == val) => {
                groups.push(val.to_owned());
            }
            _ => {}
        }
    }
    let eh_gid = data.get("gid").and_then(Value::as_i64);
    let eh_token = data
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let eh_url = data
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let eh_category = data
        .get("category")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let eh_posted = data
        .get("posted")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let eh_rating = data.get("rating").and_then(Value::as_f64);
    Some(ExtractedExtBook {
        artists,
        groups,
        all_tags,
        eh_gid,
        eh_token,
        eh_url,
        eh_category,
        eh_posted,
        eh_rating,
    })
}

async fn persist_book_ext_tags(writer: &sqlx::SqlitePool, book_id: &str, data: &Value) {
    let Some(extracted) = extract_all_ext_tags(data) else {
        return;
    };
    let result: Result<(), sqlx::Error> = async {
        let mut tx = writer.begin().await?;
        sqlx::query("DELETE FROM ext_book_tag WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *tx)
            .await?;
        for (ord, value) in extracted.artists.iter().enumerate() {
            sqlx::query(
                "INSERT INTO ext_book_tag(book_id, namespace, value, ord) VALUES (?, 'artist', ?, ?)
                 ON CONFLICT(book_id, namespace, value) DO NOTHING",
            )
            .bind(book_id)
            .bind(value)
            .bind(ord as i64)
            .execute(&mut *tx)
            .await?;
        }
        for (ord, value) in extracted.groups.iter().enumerate() {
            sqlx::query(
                "INSERT INTO ext_book_tag(book_id, namespace, value, ord) VALUES (?, 'group', ?, ?)
                 ON CONFLICT(book_id, namespace, value) DO NOTHING",
            )
            .bind(book_id)
            .bind(value)
            .bind(ord as i64)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("DELETE FROM rr_book_tag WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *tx)
            .await?;
        for (ord, (namespace, value)) in extracted.all_tags.iter().enumerate() {
            sqlx::query(
                "INSERT INTO rr_book_tag(book_id, namespace, value, ord) VALUES (?, ?, ?, ?)
                 ON CONFLICT(book_id, namespace, value) DO NOTHING",
            )
            .bind(book_id)
            .bind(namespace)
            .bind(value)
            .bind(ord as i64)
            .execute(&mut *tx)
            .await?;
        }
        if extracted.eh_gid.is_some() || extracted.eh_url.is_some() || extracted.eh_rating.is_some()
        {
            sqlx::query(
                "INSERT INTO rr_book_ext_meta(
                    book_id, eh_gid, eh_token, eh_url, eh_category, eh_posted, eh_rating, fetched_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
                 ON CONFLICT(book_id) DO UPDATE SET
                    eh_gid = excluded.eh_gid,
                    eh_token = excluded.eh_token,
                    eh_url = excluded.eh_url,
                    eh_category = excluded.eh_category,
                    eh_posted = excluded.eh_posted,
                    eh_rating = excluded.eh_rating,
                    fetched_at = excluded.fetched_at",
            )
            .bind(book_id)
            .bind(extracted.eh_gid)
            .bind(&extracted.eh_token)
            .bind(&extracted.eh_url)
            .bind(&extracted.eh_category)
            .bind(&extracted.eh_posted)
            .bind(extracted.eh_rating)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        tracing::debug!(book_id, %error, "failed to persist ext book tags");
    }
}

pub(crate) async fn sync_book_ext_tags(state: &AppState, book_id: &str, force: bool) {
    let Ok(client) = scraper(state) else {
        return;
    };
    if !force
        && sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM rr_book_tag WHERE book_id=?)")
            .bind(book_id)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap_or(false)
    {
        return;
    }
    match client
        .get(&format!("/api/books/{book_id}"), DETAIL_LIMIT)
        .await
    {
        Ok(upstream) if upstream.status.is_success() && upstream.is_json() => {
            if let Ok(data) = serde_json::from_slice::<Value>(&upstream.body) {
                persist_book_ext_tags(&state.pools.writer, book_id, &data).await;
            }
        }
        Ok(_) => {}
        Err(error) => {
            tracing::debug!(book_id, %error, "skipped ext tag sync for book");
        }
    }
}

fn json_response(upstream: komga_ext::Response) -> Result<Response, ProxyError> {
    if upstream.status.is_redirection() || !upstream.is_json() {
        return Err(komga_ext::Error::InvalidJson.into());
    }
    let data: Value =
        serde_json::from_slice(&upstream.body).map_err(|_| komga_ext::Error::InvalidJson)?;
    Ok((upstream.status, Json(data)).into_response())
}

fn upstream_error_snippet(body: &[u8], status: StatusCode) -> String {
    let text = String::from_utf8_lossy(body);
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return status
            .canonical_reason()
            .unwrap_or("Scraper request failed")
            .to_owned();
    }
    if collapsed.chars().count() <= 240 {
        collapsed
    } else {
        let mut truncated: String = collapsed.chars().take(240).collect();
        truncated.push('…');
        truncated
    }
}

fn proxy_json_response(upstream: komga_ext::Response) -> Result<Response, ProxyError> {
    if upstream.status.is_redirection() {
        return Err(komga_ext::Error::InvalidJson.into());
    }
    if upstream.is_json()
        && let Ok(data) = serde_json::from_slice::<Value>(&upstream.body)
    {
        return Ok((upstream.status, Json(data)).into_response());
    }
    if upstream.status.is_client_error() || upstream.status.is_server_error() {
        let detail = upstream_error_snippet(&upstream.body, upstream.status);
        return Ok((upstream.status, Json(json!({ "detail": detail }))).into_response());
    }
    Err(komga_ext::Error::InvalidJson.into())
}

fn parse_allowed_ext_image_url(raw: &str, allow_protocol_relative: bool) -> Option<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if allow_protocol_relative && trimmed.starts_with("//") {
        Cow::Owned(format!("https:{trimmed}"))
    } else {
        Cow::Borrowed(trimmed)
    };
    if candidate.len() > 4096 {
        return None;
    }
    let url = Url::parse(&candidate).ok()?;
    let host = url.host_str().unwrap_or_default();
    let allowed = matches!(
        host,
        "e-hentai.org" | "exhentai.org" | "img.dlsite.jp" | "lain.bgm.tv" | "ehgt.org"
    ) || host.ends_with(".ehgt.org");
    if !allowed
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url)
}

#[derive(Deserialize)]
struct ImageQuery {
    url: String,
}

async fn image(
    State(state): State<AppState>,
    Query(query): Query<ImageQuery>,
) -> Result<Response, ProxyError> {
    let url = parse_allowed_ext_image_url(&query.url, false)
        .ok_or_else(|| bad_request("Image URL is outside scraper allowlist"))?;
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("url", url.as_str())
        .finish();
    let upstream = scraper(&state)?
        .get(&format!("/api/img?{query}"), SNAPSHOT_LIMIT)
        .await?;
    if !upstream.status.is_success() {
        return json_response(upstream);
    }
    let content_type = upstream
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .filter(|value| {
            matches!(
                *value,
                "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/avif"
            )
        })
        .ok_or(komga_ext::Error::InvalidJson)?;
    let mut response = (
        [(header::CONTENT_TYPE, content_type)],
        Body::from(upstream.body),
    )
        .into_response();
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

const MAX_BIND_REF_LEN: usize = 512;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EhBindBody {
    gallery: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DlsiteBindBody {
    work: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BangumiBindBody {
    subject: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdlePauseBody {
    hours: u16,
}

#[derive(Deserialize)]
struct UnmatchedQuery {
    source: Option<String>,
    limit: Option<i64>,
}

struct TargetMeta {
    series_id: String,
    title: String,
}

fn require_admin(user: &AuthUser) -> Result<(), ProxyError> {
    if user.is_admin() {
        Ok(())
    } else {
        Err(forbidden().into())
    }
}

fn validate_id(id: &str) -> Result<(), ProxyError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, b'-' | b'_'))
    {
        return Err(missing().into());
    }
    Ok(())
}

async fn require_admin_target(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
    id: &str,
) -> Result<TargetMeta, ProxyError> {
    require_admin(user)?;
    validate_id(id)?;
    match catalog::require(state, user, kind, id).await {
        Ok(()) => {}
        Err(ApiError(AppError::Forbidden(_))) => return Err(missing().into()),
        Err(error) => return Err(error.into()),
    }
    let meta = match kind {
        Kind::Book => sqlx::query_as::<_, (String, String)>(
            "SELECT b.series_id, COALESCE(NULLIF(trim(bm.title), ''), b.name)
             FROM book b
             JOIN series s ON s.id = b.series_id
             LEFT JOIN book_metadata bm ON bm.book_id = b.id
             WHERE b.id = ? AND b.deleted_at IS NULL AND s.deleted_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?,
        Kind::Series => sqlx::query_as::<_, (String, String)>(
            "SELECT s.id, COALESCE(NULLIF(trim(sm.title), ''), s.name)
             FROM series s
             LEFT JOIN series_metadata sm ON sm.series_id = s.id
             WHERE s.id = ? AND s.deleted_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?,
    };
    let Some((series_id, title)) = meta else {
        return Err(missing().into());
    };
    Ok(TargetMeta { series_id, title })
}

fn parse_bind_ref(raw: &str, field: &str) -> Result<String, ProxyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_BIND_REF_LEN
        || trimmed.chars().count() > MAX_BIND_REF_LEN
    {
        return Err(bad_request(&format!("Invalid {field} length")).into());
    }
    Ok(trimmed.to_owned())
}

fn parse_json_body<T>(payload: Result<Json<T>, JsonRejection>, msg: &str) -> Result<T, ProxyError> {
    payload
        .map(|Json(value)| value)
        .map_err(|_| bad_request(msg).into())
}

fn push_unique_title(titles: &mut Vec<String>, candidate: Option<&str>) {
    let Some(raw) = candidate else {
        return;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || titles.iter().any(|existing| existing == trimmed) {
        return;
    }
    titles.push(trimmed.to_owned());
}

fn filename_stem(path: &str, fallback: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn normalize_match_language(raw: &str) -> Option<String> {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    if low == "zh" || low.starts_with("zh-") || low.starts_with("zh_") || low == "chinese" {
        return Some("chinese".to_owned());
    }
    if low == "ja" || low == "jp" || low.starts_with("ja-") || low == "japanese" {
        return Some("japanese".to_owned());
    }
    if low == "en" || low.starts_with("en-") || low == "english" {
        return Some("english".to_owned());
    }
    if low == "ko" || low.starts_with("ko-") || low == "korean" {
        return Some("korean".to_owned());
    }
    None
}

async fn build_book_match_payload(
    state: &AppState,
    book_id: &str,
    include_eh_features: bool,
    custom_title: Option<&str>,
) -> Result<Value, ProxyError> {
    #[derive(sqlx::FromRow)]
    struct BookMatchRow {
        book_name: String,
        book_path: String,
        book_title: Option<String>,
        book_display_title: Option<String>,
        page_count: Option<i64>,
        doujin_clean_title: Option<String>,
        doujin_language: Option<String>,
        series_name: String,
        series_title: Option<String>,
        series_display_title: Option<String>,
        series_language: Option<String>,
    }

    let row = sqlx::query_as::<_, BookMatchRow>(
        "SELECT b.name AS book_name, b.path AS book_path,
                bm.title AS book_title,
                dt_b.title AS book_display_title,
                m.page_count AS page_count,
                d.clean_title AS doujin_clean_title,
                d.language AS doujin_language,
                s.name AS series_name,
                sm.title AS series_title,
                dt_s.title AS series_display_title,
                sm.language AS series_language
         FROM book b
         JOIN series s ON s.id = b.series_id
         LEFT JOIN book_metadata bm ON bm.book_id = b.id
         LEFT JOIN media m ON m.book_id = b.id
         LEFT JOIN rr_book_doujin d ON d.book_id = b.id
         LEFT JOIN display_title dt_b ON dt_b.entity = 'book' AND dt_b.target_id = b.id
         LEFT JOIN series_metadata sm ON sm.series_id = s.id
         LEFT JOIN display_title dt_s ON dt_s.entity = 'series' AND dt_s.target_id = s.id
         WHERE b.id = ? AND b.deleted_at IS NULL AND s.deleted_at IS NULL",
    )
    .bind(book_id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;

    let source_name = filename_stem(&row.book_path, &row.book_name);
    let parsed = komga_metadata::parse_filename(&source_name);
    let extracted = komga_metadata::extract_doujin_fields(&source_name);

    let mut titles = Vec::new();
    push_unique_title(&mut titles, row.book_title.as_deref());
    push_unique_title(&mut titles, row.book_display_title.as_deref());
    push_unique_title(&mut titles, row.doujin_clean_title.as_deref());
    for title in &parsed.titles {
        push_unique_title(&mut titles, Some(title));
    }
    push_unique_title(&mut titles, extracted.clean_title.as_deref());
    push_unique_title(&mut titles, Some(&row.book_name));
    push_unique_title(&mut titles, row.series_title.as_deref());
    push_unique_title(&mut titles, row.series_display_title.as_deref());
    push_unique_title(&mut titles, Some(&row.series_name));

    if let Some(title) = custom_title {
        titles = vec![parse_bind_ref(title, "title")?];
    }

    if !include_eh_features {
        return Ok(json!({ "titles": titles }));
    }

    let pages = row.page_count.filter(|&n| n > 0);
    let language = row
        .doujin_language
        .filter(|s| !s.trim().is_empty())
        .or(parsed.language)
        .or_else(|| {
            row.series_language
                .as_deref()
                .and_then(normalize_match_language)
        });

    Ok(json!({
        "titles": titles,
        "pages": pages,
        "language": language,
    }))
}

async fn build_series_match_payload(
    state: &AppState,
    series_id: &str,
) -> Result<Value, ProxyError> {
    #[derive(sqlx::FromRow)]
    struct SeriesMatchRow {
        series_name: String,
        series_path: String,
        oneshot: bool,
        series_title: Option<String>,
        series_display_title: Option<String>,
    }

    let row = sqlx::query_as::<_, SeriesMatchRow>(
        "SELECT s.name AS series_name, s.path AS series_path, s.oneshot AS oneshot,
                sm.title AS series_title,
                dt_s.title AS series_display_title
         FROM series s
         LEFT JOIN series_metadata sm ON sm.series_id = s.id
         LEFT JOIN display_title dt_s ON dt_s.entity = 'series' AND dt_s.target_id = s.id
         WHERE s.id = ? AND s.deleted_at IS NULL",
    )
    .bind(series_id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;

    let alt_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM series_alternate_title
         WHERE series_id = ?
         ORDER BY ord, label, title",
    )
    .bind(series_id)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let source_name = filename_stem(&row.series_path, &row.series_name);
    let parsed = komga_metadata::parse_filename(&source_name);
    let extracted = komga_metadata::extract_doujin_fields(&source_name);

    let mut titles = Vec::new();
    push_unique_title(&mut titles, row.series_title.as_deref());
    push_unique_title(&mut titles, row.series_display_title.as_deref());
    for alt in &alt_titles {
        push_unique_title(&mut titles, Some(alt));
    }
    for title in &parsed.titles {
        push_unique_title(&mut titles, Some(title));
    }
    push_unique_title(&mut titles, extracted.clean_title.as_deref());
    push_unique_title(&mut titles, Some(&row.series_name));

    if row.oneshot
        && let Some((book_name, book_path, book_title, book_display)) =
            sqlx::query_as::<_, (String, String, Option<String>, Option<String>)>(
                "SELECT b.name, b.path, bm.title, dt.title
                 FROM book b
                 LEFT JOIN book_metadata bm ON bm.book_id = b.id
                 LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id
                 WHERE b.series_id = ? AND b.deleted_at IS NULL
                 ORDER BY b.number, b.id LIMIT 1",
            )
            .bind(series_id)
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(db_error)?
    {
        push_unique_title(&mut titles, book_title.as_deref());
        push_unique_title(&mut titles, book_display.as_deref());
        let book_source = filename_stem(&book_path, &book_name);
        for title in komga_metadata::parse_filename(&book_source).titles {
            push_unique_title(&mut titles, Some(&title));
        }
        push_unique_title(&mut titles, Some(&book_name));
    }

    Ok(json!({ "titles": titles }))
}

async fn clear_book_ext_tags(writer: &sqlx::SqlitePool, book_id: &str) {
    let result: Result<(), sqlx::Error> = async {
        let mut tx = writer.begin().await?;
        sqlx::query("DELETE FROM ext_book_tag WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM rr_book_tag WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM rr_book_ext_meta WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        tracing::debug!(book_id, %error, "failed to clear ext book tags");
    }
}

struct ExtHistoryEntry<'a> {
    kind: &'a str,
    book_id: Option<&'a str>,
    series_id: Option<&'a str>,
    action: &'a str,
    source: &'a str,
    target_kind: &'a str,
    title: &'a str,
    extra: Option<(&'a str, &'a str)>,
}

struct ExtWrite<'a> {
    method: &'a str,
    path: &'a str,
    body: Option<&'a Value>,
    source: &'a str,
    action: &'a str,
    extra: Option<(&'a str, &'a str)>,
}

async fn record_ext_history(
    state: &AppState,
    user: &AuthUser,
    entry: ExtHistoryEntry<'_>,
) -> Result<(), ProxyError> {
    let ExtHistoryEntry {
        kind,
        book_id,
        series_id,
        action,
        source,
        target_kind,
        title,
        extra,
    } = entry;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let mut props = vec![
        ("userId", user.id.as_str()),
        ("user", user.email.as_str()),
        ("action", action),
        ("source", source),
        ("targetKind", target_kind),
        ("title", title),
    ];
    if let Some(pair) = extra {
        props.push(pair);
    }
    record_history_optional(state, &mut tx, kind, book_id, series_id, &props)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

async fn forward_book_write(
    state: &AppState,
    user: &AuthUser,
    book_id: &str,
    write: ExtWrite<'_>,
) -> Result<Response, ProxyError> {
    let ExtWrite {
        method: upstream_method,
        path: upstream_path,
        body,
        source,
        action,
        extra: extra_prop,
    } = write;
    let meta = require_admin_target(state, user, Kind::Book, book_id).await?;
    let client = scraper(state)?;
    let upstream = match upstream_method {
        "POST" => client.post_json(upstream_path, body, DETAIL_LIMIT).await?,
        "DELETE" => client.delete(upstream_path, DETAIL_LIMIT).await?,
        _ => unreachable!(),
    };
    if !upstream.status.is_success() {
        return proxy_json_response(upstream);
    }
    if source == "ehentai" {
        if action == "unbind" {
            clear_book_ext_tags(&state.pools.writer, book_id).await;
        } else if upstream.is_json()
            && let Ok(data) = serde_json::from_slice::<Value>(&upstream.body)
        {
            persist_book_ext_tags(&state.pools.writer, book_id, &data).await;
        }
    }
    mark_ext_sync_needed(state);
    record_ext_history(
        state,
        user,
        ExtHistoryEntry {
            kind: "ExtMetadataUpdated",
            book_id: Some(book_id),
            series_id: Some(&meta.series_id),
            action,
            source,
            target_kind: "book",
            title: &meta.title,
            extra: extra_prop,
        },
    )
    .await?;
    proxy_json_response(upstream)
}

async fn forward_series_write(
    state: &AppState,
    user: &AuthUser,
    series_id: &str,
    write: ExtWrite<'_>,
) -> Result<Response, ProxyError> {
    let ExtWrite {
        method: upstream_method,
        path: upstream_path,
        body,
        source,
        action,
        extra: extra_prop,
    } = write;
    let meta = require_admin_target(state, user, Kind::Series, series_id).await?;
    let client = scraper(state)?;
    let upstream = match upstream_method {
        "POST" => client.post_json(upstream_path, body, DETAIL_LIMIT).await?,
        "DELETE" => client.delete(upstream_path, DETAIL_LIMIT).await?,
        _ => unreachable!(),
    };
    if !upstream.status.is_success() {
        return proxy_json_response(upstream);
    }
    mark_ext_sync_needed(state);
    record_ext_history(
        state,
        user,
        ExtHistoryEntry {
            kind: "ExtMetadataUpdated",
            book_id: None,
            series_id: Some(&meta.series_id),
            action,
            source,
            target_kind: "series",
            title: &meta.title,
            extra: extra_prop,
        },
    )
    .await?;
    proxy_json_response(upstream)
}

#[derive(Deserialize)]
struct BookMatchQuery {
    title: Option<String>,
}

async fn ehentai_match(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(query): Query<BookMatchQuery>,
) -> Result<Response, ProxyError> {
    require_admin_target(&state, &user, Kind::Book, &id).await?;
    let _ = scraper(&state)?;
    let payload = build_book_match_payload(&state, &id, true, query.title.as_deref()).await?;
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/books/{id}/match"),
            body: Some(&payload),
            source: "ehentai",
            action: "match",
            extra: None,
        },
    )
    .await
}

async fn ehentai_bind(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Result<Json<EhBindBody>, JsonRejection>,
) -> Result<Response, ProxyError> {
    require_admin_target(&state, &user, Kind::Book, &id).await?;
    let body = parse_json_body(body, "Invalid gallery bind payload")?;
    let gallery = parse_bind_ref(&body.gallery, "gallery")?;
    let payload = json!({ "gallery": gallery });
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/books/{id}/bind"),
            body: Some(&payload),
            source: "ehentai",
            action: "bind",
            extra: Some(("ref", &gallery)),
        },
    )
    .await
}

async fn ehentai_unbind(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ProxyError> {
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "DELETE",
            path: &format!("/api/books/{id}/binding"),
            body: None,
            source: "ehentai",
            action: "unbind",
            extra: None,
        },
    )
    .await
}

async fn ehentai_refresh(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ProxyError> {
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/books/{id}/refresh"),
            body: None,
            source: "ehentai",
            action: "refresh",
            extra: None,
        },
    )
    .await
}

async fn dlsite_match(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(query): Query<BookMatchQuery>,
) -> Result<Response, ProxyError> {
    require_admin_target(&state, &user, Kind::Book, &id).await?;
    let _ = scraper(&state)?;
    let payload = build_book_match_payload(&state, &id, false, query.title.as_deref()).await?;
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/books/{id}/dlsite/match"),
            body: Some(&payload),
            source: "dlsite",
            action: "match",
            extra: None,
        },
    )
    .await
}

async fn dlsite_bind(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Result<Json<DlsiteBindBody>, JsonRejection>,
) -> Result<Response, ProxyError> {
    require_admin_target(&state, &user, Kind::Book, &id).await?;
    let body = parse_json_body(body, "Invalid DLsite bind payload")?;
    let work = parse_bind_ref(&body.work, "work")?;
    let payload = json!({ "work": work });
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/books/{id}/dlsite/bind"),
            body: Some(&payload),
            source: "dlsite",
            action: "bind",
            extra: Some(("ref", &work)),
        },
    )
    .await
}

async fn dlsite_refresh(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ProxyError> {
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/books/{id}/dlsite/refresh"),
            body: None,
            source: "dlsite",
            action: "refresh",
            extra: None,
        },
    )
    .await
}

async fn dlsite_unbind(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ProxyError> {
    forward_book_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "DELETE",
            path: &format!("/api/books/{id}/dlsite"),
            body: None,
            source: "dlsite",
            action: "unbind",
            extra: None,
        },
    )
    .await
}

async fn bangumi_match(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ProxyError> {
    require_admin_target(&state, &user, Kind::Series, &id).await?;
    let _ = scraper(&state)?;
    let payload = build_series_match_payload(&state, &id).await?;
    forward_series_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/series/{id}/bangumi/match"),
            body: Some(&payload),
            source: "bangumi",
            action: "match",
            extra: None,
        },
    )
    .await
}

async fn bangumi_bind(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Result<Json<BangumiBindBody>, JsonRejection>,
) -> Result<Response, ProxyError> {
    require_admin_target(&state, &user, Kind::Series, &id).await?;
    let body = parse_json_body(body, "Invalid Bangumi bind payload")?;
    let subject = parse_bind_ref(&body.subject, "subject")?;
    let payload = json!({ "subject": subject });
    forward_series_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/series/{id}/bangumi/bind"),
            body: Some(&payload),
            source: "bangumi",
            action: "bind",
            extra: Some(("ref", &subject)),
        },
    )
    .await
}

async fn bangumi_refresh(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ProxyError> {
    forward_series_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "POST",
            path: &format!("/api/series/{id}/bangumi/refresh"),
            body: None,
            source: "bangumi",
            action: "refresh",
            extra: None,
        },
    )
    .await
}

async fn bangumi_unbind(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ProxyError> {
    forward_series_write(
        &state,
        &user,
        &id,
        ExtWrite {
            method: "DELETE",
            path: &format!("/api/series/{id}/bangumi"),
            body: None,
            source: "bangumi",
            action: "unbind",
            extra: None,
        },
    )
    .await
}

struct VisibleTargetInfo {
    title: String,
    display_title: Option<String>,
    library_id: String,
    series_id: String,
}

async fn visible_unmatched_targets(
    state: &AppState,
    user: &AuthUser,
) -> Result<
    (
        HashMap<String, VisibleTargetInfo>,
        HashMap<String, VisibleTargetInfo>,
    ),
    ProxyError,
> {
    #[derive(sqlx::FromRow)]
    struct BookRow {
        id: String,
        title: String,
        display_title: Option<String>,
        library_id: String,
        series_id: String,
    }
    #[derive(sqlx::FromRow)]
    struct SeriesRow {
        id: String,
        title: String,
        display_title: Option<String>,
        library_id: String,
    }

    let mut book_q = catalog::scoped(user);
    book_q
        .push(
            " SELECT b.id,
                     COALESCE(NULLIF(trim(bm.title), ''), b.name) AS title,
                     dt.title AS display_title,
                     b.library_id,
                     b.series_id
              FROM book b
              JOIN series s ON s.id = b.series_id
              CROSS JOIN viewer v
              LEFT JOIN book_metadata bm ON bm.book_id = b.id
              LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id
              WHERE b.deleted_at IS NULL AND s.deleted_at IS NULL AND ",
        )
        .push(BOOK_LIBRARY_ACCESS)
        .push(
            " AND s.id IN (SELECT id FROM series_scope)
              AND NOT EXISTS (SELECT 1 FROM user_book_state h WHERE h.user_id = v.id AND h.book_id = b.id AND h.hidden = 1)
              AND NOT EXISTS (SELECT 1 FROM user_series_state h WHERE h.user_id = v.id AND h.series_id = s.id AND h.hidden = 1)",
        );
    let book_rows: Vec<BookRow> = book_q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let books = book_rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                VisibleTargetInfo {
                    title: row.title,
                    display_title: row.display_title,
                    library_id: row.library_id,
                    series_id: row.series_id,
                },
            )
        })
        .collect();

    let mut series_q = catalog::scoped(user);
    series_q.push(
        " SELECT s.id,
                 COALESCE(NULLIF(trim(sm.title), ''), s.name) AS title,
                 dt.title AS display_title,
                 s.library_id
          FROM series s
          CROSS JOIN viewer v
          LEFT JOIN series_metadata sm ON sm.series_id = s.id
          LEFT JOIN display_title dt ON dt.entity = 'series' AND dt.target_id = s.id
          WHERE s.deleted_at IS NULL
            AND s.id IN (SELECT id FROM series_scope)
            AND NOT EXISTS (SELECT 1 FROM user_series_state h WHERE h.user_id = v.id AND h.series_id = s.id AND h.hidden = 1)",
    );
    let series_rows: Vec<SeriesRow> = series_q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let series = series_rows
        .into_iter()
        .map(|row| {
            let id = row.id.clone();
            (
                row.id,
                VisibleTargetInfo {
                    title: row.title,
                    display_title: row.display_title,
                    library_id: row.library_id,
                    series_id: id,
                },
            )
        })
        .collect();

    Ok((books, series))
}

fn rewrite_candidate_cover_field(cand: &mut serde_json::Map<String, Value>, key: &str) {
    let Some(val) = cand.get_mut(key) else {
        return;
    };
    if val.is_null() {
        return;
    }
    let rewritten = val
        .as_str()
        .and_then(|raw| parse_allowed_ext_image_url(raw, true))
        .map(|url| {
            let query = form_urlencoded::Serializer::new(String::new())
                .append_pair("url", url.as_str())
                .finish();
            Value::String(format!("/api/ext/img?{query}"))
        })
        .unwrap_or(Value::Null);
    *val = rewritten;
}

async fn unmatched(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<UnmatchedQuery>,
) -> Result<Response, ProxyError> {
    require_admin(&user)?;
    let source = params.source.as_deref().unwrap_or("all").trim();
    if !matches!(source, "all" | "ehentai" | "dlsite" | "bangumi") {
        return Err(bad_request("source must be all, ehentai, dlsite, or bangumi").into());
    }
    let limit = params.limit.unwrap_or(100).clamp(1, 500);
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("source", source)
        .append_pair("limit", &limit.to_string())
        .finish();
    let upstream = scraper(&state)?
        .get(&format!("/api/unmatched?{query}"), DETAIL_LIMIT)
        .await?;
    if !upstream.status.is_success() {
        return proxy_json_response(upstream);
    }
    let items: Vec<Value> = upstream.json()?;
    let (books, series) = visible_unmatched_targets(&state, &user).await?;

    let mut filtered = Vec::with_capacity(items.len());
    for mut item in items {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        let item_source = obj
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let target_id = obj
            .get("target_id")
            .and_then(Value::as_str)
            .or_else(|| obj.get("book_id").and_then(Value::as_str))
            .map(str::to_owned);
        let Some(target_id) = target_id else {
            continue;
        };
        let (target_kind, info) = match item_source {
            "ehentai" | "dlsite" => match books.get(&target_id) {
                Some(info) => ("book", info),
                None => continue,
            },
            "bangumi" => match series.get(&target_id) {
                Some(info) => ("series", info),
                None => continue,
            },
            _ => continue,
        };

        let cover_url = match target_kind {
            "book" => format!("/api/v1/books/{target_id}/thumbnail"),
            "series" => format!("/api/v1/series/{target_id}/thumbnail"),
            _ => unreachable!(),
        };
        obj.insert(
            "target_kind".to_owned(),
            Value::String(target_kind.to_owned()),
        );
        obj.insert("title".to_owned(), Value::String(info.title.clone()));
        if let Some(display_title) = &info.display_title {
            obj.insert(
                "display_title".to_owned(),
                Value::String(display_title.clone()),
            );
        }
        obj.insert(
            "library_id".to_owned(),
            Value::String(info.library_id.clone()),
        );
        obj.insert(
            "series_id".to_owned(),
            Value::String(info.series_id.clone()),
        );
        obj.insert("cover_url".to_owned(), Value::String(cover_url));

        if let Some(candidates) = obj.get_mut("candidates").and_then(Value::as_array_mut) {
            for cand in candidates {
                if let Some(cand_obj) = cand.as_object_mut() {
                    rewrite_candidate_cover_field(cand_obj, "thumb");
                    rewrite_candidate_cover_field(cand_obj, "cover");
                }
            }
        }
        filtered.push(item);
    }

    Ok((StatusCode::OK, Json(Value::Array(filtered))).into_response())
}

async fn unmatched_count(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Response, ProxyError> {
    require_admin(&user)?;
    let upstream = scraper(&state)?
        .get("/api/unmatched/count", DETAIL_LIMIT)
        .await?;
    proxy_json_response(upstream)
}

async fn idle_match_status(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Response, ProxyError> {
    require_admin(&user)?;
    let upstream = scraper(&state)?
        .get("/api/idle-match/status", DETAIL_LIMIT)
        .await?;
    proxy_json_response(upstream)
}

async fn idle_match_pause(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    body: Result<Json<IdlePauseBody>, JsonRejection>,
) -> Result<Response, ProxyError> {
    require_admin(&user)?;
    let body = parse_json_body(body, "Invalid idle-match pause payload")?;
    if !(1..=168).contains(&body.hours) {
        return Err(bad_request("hours must be between 1 and 168").into());
    }
    let payload = json!({ "hours": body.hours });
    let upstream = scraper(&state)?
        .post_json("/api/idle-match/pause", Some(&payload), DETAIL_LIMIT)
        .await?;
    if !upstream.status.is_success() {
        return proxy_json_response(upstream);
    }
    let hours_str = body.hours.to_string();
    record_ext_history(
        &state,
        &user,
        ExtHistoryEntry {
            kind: "ExtIdleMatchUpdated",
            book_id: None,
            series_id: None,
            action: "pause",
            source: "idle-match",
            target_kind: "global",
            title: "后台配对",
            extra: Some(("hours", &hours_str)),
        },
    )
    .await?;
    proxy_json_response(upstream)
}

async fn idle_match_resume(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Response, ProxyError> {
    require_admin(&user)?;
    let upstream = scraper(&state)?
        .post_json("/api/idle-match/resume", None, DETAIL_LIMIT)
        .await?;
    if !upstream.status.is_success() {
        return proxy_json_response(upstream);
    }
    record_ext_history(
        &state,
        &user,
        ExtHistoryEntry {
            kind: "ExtIdleMatchUpdated",
            book_id: None,
            series_id: None,
            action: "resume",
            source: "idle-match",
            target_kind: "global",
            title: "后台配对",
            extra: None,
        },
    )
    .await?;
    proxy_json_response(upstream)
}

async fn idle_match_run_now(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Response, ProxyError> {
    require_admin(&user)?;
    let upstream = scraper(&state)?
        .post_json("/api/idle-match/run-now", None, DETAIL_LIMIT)
        .await?;
    if !upstream.status.is_success() {
        return proxy_json_response(upstream);
    }
    mark_ext_sync_needed(&state);
    record_ext_history(
        &state,
        &user,
        ExtHistoryEntry {
            kind: "ExtIdleMatchUpdated",
            book_id: None,
            series_id: None,
            action: "run_now",
            source: "idle-match",
            target_kind: "global",
            title: "后台配对",
            extra: None,
        },
    )
    .await?;
    proxy_json_response(upstream)
}
