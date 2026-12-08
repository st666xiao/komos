//! Browsing source plugins, proxying their page images and remembering where each user stopped.

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex as SyncMutex};
use std::time::{Duration, Instant, SystemTime};

use axum::{
    Json, Router,
    body::Body,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::future::{BoxFuture, FutureExt, Shared as SharedFuture};
use hashlink::LruCache;
use komga_core::AppConfig;
use komga_plugin::CallError;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use super::service::{SourceHandle, SourceInfo, call_error};
use super::{PluginError, TestOptions, db_error, plugins};
use crate::{AppState, auth::CurrentUser};

const MAX_ID: usize = 1024;
const MAX_QUERY_CHARS: usize = 200;
const MAX_PAGE: u32 = 1000;
const MAX_CACHE_BYTES: usize = 4 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 100_000_000;
const IMAGE_TIMEOUT: Duration = Duration::from_secs(30);
const SESSION_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const SESSIONS_PER_USER: usize = 8;
const SESSIONS_TOTAL: usize = 64;
const COVER_EDGE: u32 = 320;
const RECENT_PROGRESS: i64 = 50;
const PROGRESS_ITEMS: i64 = 500;
const PROGRESS_CHAPTERS: i64 = 5000;

#[derive(Clone)]
struct Failure {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

impl From<Failure> for PluginError {
    fn from(failure: Failure) -> Self {
        PluginError::new(failure.status, failure.code, failure.message)
    }
}

type CallFuture = SharedFuture<BoxFuture<'static, Result<Arc<Value>, Failure>>>;

struct PageSession {
    user: String,
    plugin: String,
    revision: String,
    pages: Vec<komga_plugin::Page>,
    used: Instant,
}

pub(crate) struct Shared {
    cache_root: PathBuf,
    results: SyncMutex<Results>,
    inflight: SyncMutex<HashMap<String, CallFuture>>,
    generations: SyncMutex<HashMap<String, u64>>,
    sessions: SyncMutex<HashMap<String, PageSession>>,
    covers: SyncMutex<LruCache<(String, String), String>>,
    image_slots: SyncMutex<HashMap<String, Arc<Semaphore>>>,
    images: Arc<Semaphore>,
    disk: tokio::sync::Mutex<()>,
}

struct Results {
    entries: LruCache<String, (Instant, Arc<Value>, usize)>,
    bytes: usize,
}

impl Shared {
    pub(crate) fn new(config: &AppConfig) -> Self {
        Self {
            cache_root: config.storage.cache_dir.join("plugin-pages"),
            results: SyncMutex::new(Results {
                entries: LruCache::new_unbounded(),
                bytes: 0,
            }),
            inflight: SyncMutex::default(),
            generations: SyncMutex::default(),
            sessions: SyncMutex::default(),
            covers: SyncMutex::new(LruCache::new(4096)),
            image_slots: SyncMutex::default(),
            images: Arc::new(Semaphore::new(6)),
            disk: tokio::sync::Mutex::new(()),
        }
    }

    fn generation(&self, id: &str) -> u64 {
        lock(&self.generations).get(id).copied().unwrap_or(0)
    }

    fn bump(&self, id: &str) {
        *lock(&self.generations).entry(id.to_owned()).or_default() += 1;
    }

    /// Drops everything kept for an uninstalled plugin, including its cached pages.
    pub(crate) async fn forget(&self, id: &str) {
        self.bump(id);
        lock(&self.sessions).retain(|_, session| session.plugin != id);
        let _disk = self.disk.lock().await;
        let _ = tokio::fs::remove_dir_all(self.cache_root.join(id)).await;
    }

    /// Removes cached pages that nobody read within the configured number of days.
    pub(crate) async fn prune_disk_older_than(&self, days: u64) {
        let _disk = self.disk.lock().await;
        let root = self.cache_root.clone();
        let cutoff = SystemTime::now() - Duration::from_secs(days.saturating_mul(86_400));
        let _ = tokio::task::spawn_blocking(move || {
            for (path, _, modified) in cache_files(&root) {
                if modified < cutoff || path.extension().is_some_and(|ext| ext == "tmp") {
                    let _ = std::fs::remove_file(path);
                }
            }
        })
        .await;
    }

    fn cached(&self, key: &str) -> Option<Arc<Value>> {
        let mut results = lock(&self.results);
        let (expires, value, _) = results.entries.get(key)?.clone();
        if expires > Instant::now() {
            return Some(value);
        }
        if let Some((_, _, size)) = results.entries.remove(key) {
            results.bytes -= size;
        }
        None
    }

    fn remember(&self, key: String, value: Arc<Value>, ttl: Duration) {
        let size = value.to_string().len();
        if size > MAX_CACHE_BYTES {
            return;
        }
        let mut results = lock(&self.results);
        if let Some((_, _, old)) = results
            .entries
            .insert(key, (Instant::now() + ttl, value, size))
        {
            results.bytes -= old;
        }
        results.bytes += size;
        while results.bytes > MAX_CACHE_BYTES {
            let Some((_, (_, _, size))) = results.entries.remove_lru() else {
                break;
            };
            results.bytes -= size;
        }
    }
}

pub(super) fn lock<T>(mutex: &SyncMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/sources", get(list))
        .route("/api/rr/v1/sources/{id}/sections", get(sections))
        .route("/api/rr/v1/sources/{id}/browse", get(browse))
        .route("/api/rr/v1/sources/{id}/search", get(search))
        .route("/api/rr/v1/sources/{id}/item", get(item))
        .route("/api/rr/v1/sources/{id}/chapters", get(chapters))
        .route("/api/rr/v1/sources/{id}/pages", post(pages))
        .route("/api/rr/v1/sources/{id}/image/{session}/{n}", get(image))
        .route("/api/rr/v1/sources/{id}/cover", get(cover))
        .route("/api/rr/v1/sources/{id}/login", post(login).delete(logout))
        .route(
            "/api/rr/v1/sources/{id}/progress",
            get(read_progress)
                .put(write_progress)
                .delete(delete_progress),
        )
}

pub(super) fn bad_input() -> PluginError {
    PluginError::bad("invalid-input", "Invalid source request")
}

fn hidden() -> PluginError {
    PluginError::missing("source-not-found", "Source not found")
}

pub(super) fn valid_id(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= MAX_ID
}

fn valid_page(page: u32) -> bool {
    (1..=MAX_PAGE).contains(&page)
}

/// Whether this user may see the source at all; hidden sources answer 404 everywhere.
pub(super) async fn visible(
    state: &AppState,
    user: &CurrentUser,
    id: &str,
) -> Result<SourceInfo, PluginError> {
    let service = plugins(state)?;
    let info = service.source_info(id).await?.ok_or_else(hidden)?;
    if !info.enabled || (info.admin_only && !user.user.is_admin()) {
        return Err(hidden());
    }
    if info.adult && service.restricted(&user.user).await? {
        return Err(hidden());
    }
    Ok(info)
}

fn failure(error: &CallError) -> Failure {
    let code = call_error(error);
    let (status, message) = match code {
        "not-found" => (StatusCode::NOT_FOUND, "The source does not have this"),
        "login-required" => (
            StatusCode::CONFLICT,
            "The source needs an administrator to sign in",
        ),
        "timeout" => (StatusCode::GATEWAY_TIMEOUT, "The source took too long"),
        "busy" => (
            StatusCode::TOO_MANY_REQUESTS,
            "The source is busy, try again shortly",
        ),
        "internal" => (StatusCode::INTERNAL_SERVER_ERROR, "Plugin failure"),
        _ => (StatusCode::BAD_GATEWAY, "The source returned an error"),
    };
    Failure {
        status,
        code,
        message,
    }
}

fn busy() -> Failure {
    Failure {
        status: StatusCode::TOO_MANY_REQUESTS,
        code: "busy",
        message: "The server is busy, try again shortly",
    }
}

#[derive(Clone)]
pub(super) enum Call {
    Sections,
    Browse(String, u32),
    Search(String, u32),
    Detail(String),
    Chapters(String),
}

impl Call {
    fn key(&self) -> String {
        let part = |text: &str| hex::encode(Sha256::digest(text.as_bytes()));
        match self {
            Self::Sections => "sections".into(),
            Self::Browse(section, page) => format!("browse|{}|{page}", part(section)),
            Self::Search(query, page) => format!("search|{}|{page}", part(query)),
            Self::Detail(item) => format!("item|{}", part(item)),
            Self::Chapters(item) => format!("chapters|{}", part(item)),
        }
    }

    fn ttl(&self) -> Duration {
        match self {
            Self::Sections => Duration::from_secs(600),
            Self::Browse(..) | Self::Search(..) => Duration::from_secs(60),
            Self::Detail(_) | Self::Chapters(_) => Duration::from_secs(300),
        }
    }
}

/// Raw cover addresses never leave the server; clients get our own cover route instead.
fn hide_covers(shared: &Shared, plugin: &str, items: &mut [Value]) {
    for item in items {
        let id = item["id"].as_str().unwrap_or_default().to_owned();
        let cover = match item.get("cover").and_then(Value::as_str) {
            Some(url) => {
                lock(&shared.covers).insert((plugin.to_owned(), id.clone()), url.to_owned());
                let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
                json!(format!("/api/rr/v1/sources/{plugin}/cover?item={encoded}"))
            }
            None => Value::Null,
        };
        item["cover"] = cover;
    }
}

async fn invoke(handle: &SourceHandle, call: &Call) -> Result<Value, CallError> {
    let (runtime, plugin) = (&handle.runtime, &handle.plugin);
    let value = match call {
        Call::Sections => json!(runtime.sections(plugin).await?),
        Call::Browse(section, page) => json!(runtime.browse(plugin, section, *page).await?),
        Call::Search(query, page) => json!(runtime.search(plugin, query, *page).await?),
        Call::Detail(item) => json!(runtime.detail(plugin, item).await?),
        Call::Chapters(item) => json!(runtime.chapters(plugin, item).await?),
    };
    Ok(value)
}

/// One plugin call per distinct request at a time; concurrent callers share the result.
pub(super) async fn cached_call(
    state: &AppState,
    test: &TestOptions,
    info: &SourceInfo,
    call: Call,
) -> Result<Arc<Value>, PluginError> {
    let service = plugins(state)?.clone();
    let shared = &service.sources;
    let key = format!(
        "{}|{}|{}|{}",
        info.id,
        info.revision,
        shared.generation(&info.id),
        call.key()
    );
    if let Some(value) = shared.cached(&key) {
        return Ok(value);
    }
    let existing = lock(&shared.inflight).get(&key).cloned();
    let future = match existing {
        Some(future) => future,
        None => {
            if state.memory_gate.is_over_threshold() {
                return Err(busy().into());
            }
            let handle = service
                .source_handle(&info.id, test.as_ref().map(|test| &test.0))
                .await?;
            let (owner, id, key_owned) = (service.clone(), info.id.clone(), key.clone());
            let future = async move {
                let result = invoke(&handle, &call).await;
                drop(handle);
                owner
                    .record_call(&id, result.as_ref().err().map(call_error))
                    .await;
                let mut value = result.map_err(|error| failure(&error))?;
                match &call {
                    Call::Browse(..) | Call::Search(..) => {
                        if let Some(items) = value["items"].as_array_mut() {
                            hide_covers(&owner.sources, &id, items);
                        }
                    }
                    Call::Detail(_) => {
                        hide_covers(
                            &owner.sources,
                            &id,
                            std::slice::from_mut(&mut value["item"]),
                        );
                    }
                    _ => {}
                }
                let value = Arc::new(value);
                owner
                    .sources
                    .remember(key_owned.clone(), value.clone(), call.ttl());
                lock(&owner.sources.inflight).remove(&key_owned);
                Ok(value)
            }
            .boxed()
            .shared();
            // Another request may have started the same call while this one loaded the plugin.
            lock(&shared.inflight)
                .entry(key.clone())
                .or_insert(future)
                .clone()
        }
    };
    let result = future.await;
    if result.is_err() {
        lock(&shared.inflight).remove(&key);
    }
    result.map_err(PluginError::from)
}

async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, PluginError> {
    let service = plugins(&state)?;
    let restricted = service.restricted(&user.user).await?;
    let admin = user.user.is_admin();
    let mut out = Vec::new();
    for info in service.source_infos().await? {
        if !info.enabled || (info.admin_only && !admin) || (info.adult && restricted) {
            continue;
        }
        let fields: Vec<Value> = if admin {
            info.login
                .iter()
                .map(|field| json!({"id": field.id, "label": field.label, "secret": field.secret}))
                .collect()
        } else {
            Vec::new()
        };
        out.push(json!({
            "id": info.id,
            "name": info.name,
            "languages": info.languages,
            "adult": info.adult,
            "requiresLogin": !info.login.is_empty(),
            "loggedIn": !info.login.is_empty() && service.has_login(&info.id).await?,
            "loginFields": fields,
        }));
    }
    Ok(Json(Value::Array(out)))
}

#[derive(Deserialize)]
struct PageQuery {
    section: Option<String>,
    q: Option<String>,
    page: Option<u32>,
}

#[derive(Deserialize)]
struct ItemQuery {
    item: Option<String>,
}

/// Administrators also see which items and chapters are already saved into a library.
async fn marked(
    state: &AppState,
    user: &CurrentUser,
    info: &SourceInfo,
    value: Arc<Value>,
    call: Call,
) -> Result<Json<Value>, PluginError> {
    let mut value = Arc::unwrap_or_clone(value);
    if user.user.is_admin() {
        super::save::annotate(state, &info.id, &call, &mut value).await;
    }
    Ok(Json(value))
}

async fn sections(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
) -> Result<Json<Value>, PluginError> {
    let info = visible(&state, &user, &id).await?;
    {
        let call = Call::Sections;
        marked(
            &state,
            &user,
            &info,
            cached_call(&state, &test, &info, call.clone()).await?,
            call,
        )
        .await
    }
}

async fn browse(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Value>, PluginError> {
    let info = visible(&state, &user, &id).await?;
    let Query(query) = query.map_err(|_| bad_input())?;
    let section = query
        .section
        .filter(|section| valid_id(section))
        .ok_or_else(bad_input)?;
    let page = query
        .page
        .filter(|page| valid_page(*page))
        .ok_or_else(bad_input)?;
    {
        let call = Call::Browse(section, page);
        marked(
            &state,
            &user,
            &info,
            cached_call(&state, &test, &info, call.clone()).await?,
            call,
        )
        .await
    }
}

async fn search(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Value>, PluginError> {
    let info = visible(&state, &user, &id).await?;
    let Query(query) = query.map_err(|_| bad_input())?;
    let text = query
        .q
        .filter(|q| !q.trim().is_empty() && q.chars().count() <= MAX_QUERY_CHARS)
        .ok_or_else(bad_input)?;
    let page = query
        .page
        .filter(|page| valid_page(*page))
        .ok_or_else(bad_input)?;
    {
        let call = Call::Search(text, page);
        marked(
            &state,
            &user,
            &info,
            cached_call(&state, &test, &info, call.clone()).await?,
            call,
        )
        .await
    }
}

fn item_id(query: Result<Query<ItemQuery>, QueryRejection>) -> Result<String, PluginError> {
    query
        .ok()
        .and_then(|Query(query)| query.item)
        .filter(|item| valid_id(item))
        .ok_or_else(bad_input)
}

async fn item(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    query: Result<Query<ItemQuery>, QueryRejection>,
) -> Result<Json<Value>, PluginError> {
    let info = visible(&state, &user, &id).await?;
    let item = item_id(query)?;
    {
        let call = Call::Detail(item);
        marked(
            &state,
            &user,
            &info,
            cached_call(&state, &test, &info, call.clone()).await?,
            call,
        )
        .await
    }
}

async fn chapters(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    query: Result<Query<ItemQuery>, QueryRejection>,
) -> Result<Json<Value>, PluginError> {
    let info = visible(&state, &user, &id).await?;
    let item = item_id(query)?;
    {
        let call = Call::Chapters(item);
        marked(
            &state,
            &user,
            &info,
            cached_call(&state, &test, &info, call.clone()).await?,
            call,
        )
        .await
    }
}

#[derive(Deserialize)]
struct PagesBody {
    item: String,
    chapter: String,
}

async fn pages(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    body: Result<Json<PagesBody>, JsonRejection>,
) -> Result<Json<Value>, PluginError> {
    let info = visible(&state, &user, &id).await?;
    let Json(body) = body.map_err(|_| bad_input())?;
    if !valid_id(&body.item) || !valid_id(&body.chapter) {
        return Err(bad_input());
    }
    if state.memory_gate.is_over_threshold() {
        return Err(busy().into());
    }
    let service = plugins(&state)?;
    let handle = service
        .source_handle(&id, test.as_ref().map(|test| &test.0))
        .await?;
    let result = handle
        .runtime
        .pages(&handle.plugin, &body.item, &body.chapter)
        .await;
    drop(handle);
    service
        .record_call(&id, result.as_ref().err().map(call_error))
        .await;
    let pages = result.map_err(|error| PluginError::from(failure(&error)))?;
    let count = pages.len();
    let mut token = [0u8; 16];
    rand::rng().fill_bytes(&mut token);
    let token = hex::encode(token);
    {
        let now = Instant::now();
        let mut sessions = lock(&service.sources.sessions);
        sessions.retain(|_, session| now.duration_since(session.used) < SESSION_TTL);
        for (owner, cap) in [
            (Some(user.user.id.as_str()), SESSIONS_PER_USER),
            (None, SESSIONS_TOTAL),
        ] {
            loop {
                let mine = sessions
                    .iter()
                    .filter(|(_, session)| owner.is_none_or(|owner| session.user == owner));
                if mine.clone().count() < cap {
                    break;
                }
                let oldest = mine
                    .min_by_key(|(_, session)| session.used)
                    .map(|(token, _)| token.clone());
                match oldest {
                    Some(oldest) => sessions.remove(&oldest),
                    None => break,
                };
            }
        }
        sessions.insert(
            token.clone(),
            PageSession {
                user: user.user.id.clone(),
                plugin: id.clone(),
                revision: info.revision.clone(),
                pages,
                used: now,
            },
        );
    }
    let numbers: Vec<Value> = (1..=count)
        .map(|number| json!({"number": number}))
        .collect();
    Ok(Json(json!({"session": token, "pages": numbers})))
}

struct Fetched {
    bytes: Vec<u8>,
    content_type: &'static str,
    etag: String,
}

fn image_failure() -> PluginError {
    PluginError::new(
        StatusCode::BAD_GATEWAY,
        "bad-image",
        "The source did not return a usable image",
    )
}

fn content_type(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "avif" => "image/avif",
        _ => return None,
    })
}

fn extension(media_type: &str) -> Option<&'static str> {
    Some(match media_type {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/avif" => "avif",
        _ => return None,
    })
}

fn cache_files(root: &FsPath) -> Vec<(PathBuf, u64, SystemTime)> {
    let mut found = Vec::new();
    let Ok(plugins) = std::fs::read_dir(root) else {
        return found;
    };
    for plugin in plugins.flatten() {
        let Ok(files) = std::fs::read_dir(plugin.path()) else {
            continue;
        };
        for file in files.flatten() {
            if let Ok(meta) = file.metadata()
                && meta.is_file()
            {
                found.push((
                    file.path(),
                    meta.len(),
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ));
            }
        }
    }
    found
}

/// Reads a cached image, marking it as recently used.
async fn read_cached(shared: &Shared, plugin: &str, hash: &str) -> Option<Fetched> {
    let _disk = shared.disk.lock().await;
    let dir = shared.cache_root.join(plugin);
    for ext in ["webp", "jpg", "png", "gif", "avif"] {
        let path = dir.join(format!("{hash}.{ext}"));
        if let Ok(bytes) = tokio::fs::read(&path).await {
            let _ = std::fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(SystemTime::now()));
            return Some(Fetched {
                bytes,
                content_type: content_type(ext)?,
                etag: hash.to_owned(),
            });
        }
    }
    None
}

async fn write_cached(shared: &Shared, plugin: &str, fetched: &Fetched, max_bytes: u64) {
    let _disk = shared.disk.lock().await;
    let dir = shared.cache_root.join(plugin);
    let Some(ext) = extension(fetched.content_type) else {
        return;
    };
    let path = dir.join(format!("{}.{ext}", fetched.etag));
    let temp = dir.join(format!("{}.tmp", fetched.etag));
    let bytes = fetched.bytes.clone();
    let root = shared.cache_root.clone();
    let _ = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&temp, &bytes)?;
        std::fs::rename(&temp, &path)?;
        let mut files = cache_files(&root);
        let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
        files.sort_by_key(|(_, _, modified)| *modified);
        for (file, size, _) in files {
            if total <= max_bytes {
                break;
            }
            if file != path && std::fs::remove_file(&file).is_ok() {
                total -= size;
            }
        }
        if total > max_bytes {
            std::fs::remove_file(&path)?;
        }
        Ok(())
    })
    .await;
}

fn not_modified(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|tag| tag.trim().trim_matches('"') == etag)
        })
}

fn image_response(fetched: Fetched) -> Response {
    let etag = format!("\"{}\"", fetched.etag);
    let mut response = Response::new(Body::from(fetched.bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(fetched.content_type),
    );
    image_headers(headers, &etag);
    response
}

fn image_headers(headers: &mut HeaderMap, etag: &str) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'"),
    );
    if let Ok(etag) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, etag);
    }
}

fn not_modified_response(etag: &str) -> Response {
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    image_headers(response.headers_mut(), &format!("\"{etag}\""));
    response
}

pub(super) enum Shape {
    Page(Vec<[u32; 6]>),
    Cover,
}

/// Downloads under the plugin's rules, checks it really is an image, then reshapes it.
pub(super) async fn download(
    state: &AppState,
    handle: &SourceHandle,
    url: &str,
    headers: &[(String, String)],
    shape: Shape,
) -> Result<(Vec<u8>, &'static str), PluginError> {
    let shared = &plugins(state)?.sources;
    let plugin_slots = lock(&shared.image_slots)
        .entry(handle.plugin.id().to_owned())
        .or_insert_with(|| Arc::new(Semaphore::new(4)))
        .clone();
    let _plugin_slot = tokio::time::timeout(Duration::from_secs(10), plugin_slots.acquire_owned())
        .await
        .map_err(|_| PluginError::from(busy()))?
        .map_err(|_| PluginError::from(busy()))?;
    let _slot = tokio::time::timeout(
        Duration::from_secs(10),
        shared.images.clone().acquire_owned(),
    )
    .await
    .map_err(|_| PluginError::from(busy()))?
    .map_err(|_| PluginError::from(busy()))?;
    let bytes = tokio::time::timeout(
        IMAGE_TIMEOUT,
        handle
            .runtime
            .fetch_image(&handle.plugin, url, headers, MAX_IMAGE_BYTES),
    )
    .await
    .map_err(|_| image_failure())?
    .map_err(|_| image_failure())?;
    let header = komga_archive::probe_image_reader(bytes.as_slice())
        .ok()
        .flatten()
        .ok_or_else(image_failure)?;
    let media_type = header.image.media_type;
    extension(media_type).ok_or_else(image_failure)?;
    let (width, height) = header.width.zip(header.height).ok_or_else(image_failure)?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
        return Err(image_failure());
    }
    match shape {
        Shape::Page(tiles) if tiles.is_empty() => Ok((bytes, media_type)),
        Shape::Page(tiles) => {
            if pixels > komga_imaging::MAX_TILED_PIXELS {
                return Err(image_failure());
            }
            if state.memory_gate.is_over_threshold() {
                return Err(busy().into());
            }
            let composed = state
                .imaging
                .compose_tiles(bytes, tiles)
                .await
                .map_err(|_| image_failure())?;
            Ok((composed.to_vec(), "image/webp"))
        }
        Shape::Cover => {
            let thumbnail = state
                .imaging
                .thumbnail_webp(bytes, COVER_EDGE)
                .await
                .map_err(|_| image_failure())?;
            Ok((thumbnail.to_vec(), "image/webp"))
        }
    }
}

async fn serve_image(
    state: &AppState,
    handle: &SourceHandle,
    request: &HeaderMap,
    key: String,
    url: &str,
    headers: &[(String, String)],
    shape: Shape,
) -> Result<Response, PluginError> {
    let service = plugins(state)?;
    let shared = &service.sources;
    let plugin = handle.plugin.id().to_owned();
    let hash = hex::encode(&Sha256::digest(key.as_bytes())[..16]);
    if let Some(cached) = read_cached(shared, &plugin, &hash).await {
        if not_modified(request, &hash) {
            return Ok(not_modified_response(&hash));
        }
        return Ok(image_response(cached));
    }
    let (bytes, content_type) = download(state, handle, url, headers, shape).await?;
    let fetched = Fetched {
        bytes,
        content_type,
        etag: hash,
    };
    let (max_bytes, _) = service.page_cache_limits();
    write_cached(shared, &plugin, &fetched, max_bytes).await;
    Ok(image_response(fetched))
}

async fn image(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path((id, token, number)): Path<(String, String, usize)>,
    request: HeaderMap,
) -> Result<Response, PluginError> {
    let info = visible(&state, &user, &id).await?;
    let service = plugins(&state)?;
    let page = {
        let mut sessions = lock(&service.sources.sessions);
        let session = sessions
            .get_mut(&token)
            .filter(|session| {
                session.user == user.user.id
                    && session.plugin == id
                    && session.revision == info.revision
                    && session.used.elapsed() < SESSION_TTL
            })
            .ok_or_else(hidden)?;
        session.used = Instant::now();
        number
            .checked_sub(1)
            .and_then(|index| session.pages.get(index))
            .cloned()
            .ok_or_else(hidden)?
    };
    let handle = service
        .source_handle(&id, test.as_ref().map(|test| &test.0))
        .await?;
    let tiles: Vec<[u32; 6]> = page
        .tiles
        .iter()
        .map(|t| [t.src_x, t.src_y, t.dst_x, t.dst_y, t.w, t.h])
        .collect();
    let key = format!(
        "page|{id}|{}|{}|{}",
        info.revision.split('|').next().unwrap_or_default(),
        page.url,
        json!(tiles)
    );
    serve_image(
        &state,
        &handle,
        &request,
        key,
        &page.url,
        &page.headers,
        Shape::Page(tiles),
    )
    .await
}

async fn cover(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    query: Result<Query<ItemQuery>, QueryRejection>,
    request: HeaderMap,
) -> Result<Response, PluginError> {
    let info = visible(&state, &user, &id).await?;
    let item = item_id(query)?;
    let service = plugins(&state)?;
    let known = lock(&service.sources.covers)
        .get(&(id.clone(), item.clone()))
        .cloned();
    let url = match known {
        Some(url) => url,
        None => {
            cached_call(&state, &test, &info, Call::Detail(item.clone())).await?;
            lock(&service.sources.covers)
                .get(&(id.clone(), item))
                .cloned()
                .ok_or_else(|| PluginError::missing("no-cover", "This item has no cover"))?
        }
    };
    let handle = service
        .source_handle(&id, test.as_ref().map(|test| &test.0))
        .await?;
    let key = format!(
        "cover|{id}|{}|{url}",
        info.revision.split('|').next().unwrap_or_default()
    );
    serve_image(&state, &handle, &request, key, &url, &[], Shape::Cover).await
}

#[derive(Deserialize)]
struct LoginBody {
    fields: HashMap<String, String>,
}

pub(super) fn admin_only(user: &CurrentUser) -> Result<(), PluginError> {
    if user.user.is_admin() {
        Ok(())
    } else {
        Err(PluginError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Administrator role required",
        ))
    }
}

async fn login(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    body: Result<Json<LoginBody>, JsonRejection>,
) -> Result<Json<Value>, PluginError> {
    visible(&state, &user, &id).await?;
    admin_only(&user)?;
    let Json(body) = body.map_err(|_| bad_input())?;
    let fields: Vec<(String, String)> = body.fields.into_iter().collect();
    if fields
        .iter()
        .any(|(name, value)| name.len() > 64 || value.len() > 4096)
    {
        return Err(bad_input());
    }
    let service = plugins(&state)?;
    let handle = service
        .source_handle(&id, test.as_ref().map(|test| &test.0))
        .await?;
    let result = handle.runtime.login(&handle.plugin, &fields).await;
    drop(handle);
    service.sources.bump(&id);
    result.map_err(|error| PluginError::from(failure(&error)))?;
    tracing::info!(plugin_id = %id, action = "login", "plugin changed");
    Ok(Json(json!({})))
}

async fn logout(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<Value>, PluginError> {
    visible(&state, &user, &id).await?;
    admin_only(&user)?;
    let service = plugins(&state)?;
    service.clear_login(&id).await?;
    service.sources.bump(&id);
    tracing::info!(plugin_id = %id, action = "logout", "plugin changed");
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgressBody {
    item: String,
    item_title: String,
    chapter: String,
    chapter_title: String,
    page: u32,
    pages: u32,
}

async fn read_progress(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    query: Result<Query<ItemQuery>, QueryRejection>,
) -> Result<Json<Value>, PluginError> {
    visible(&state, &user, &id).await?;
    let pools = &state.pools;
    let item = query.ok().and_then(|Query(query)| query.item);
    let Some(item) = item else {
        let rows: Vec<(String, String, String, String, i64, i64, String)> = sqlx::query_as(
            "SELECT item_id,item_title,chapter_id,chapter_title,page,pages,updated_at
             FROM plugin_progress WHERE user_id=? AND plugin_id=?
             ORDER BY updated_at DESC LIMIT ?",
        )
        .bind(&user.user.id)
        .bind(&id)
        .bind(RECENT_PROGRESS)
        .fetch_all(&pools.reader)
        .await
        .map_err(db_error)?;
        return Ok(Json(Value::Array(
            rows.into_iter()
                .map(|(item, title, chapter, chapter_title, page, pages, updated)| {
                    json!({"item": item, "itemTitle": title, "chapter": chapter,
                        "chapterTitle": chapter_title, "page": page, "pages": pages, "updatedAt": updated})
                })
                .collect(),
        )));
    };
    if !valid_id(&item) {
        return Err(bad_input());
    }
    let latest: Option<(String, String, String, i64, i64, String)> = sqlx::query_as(
        "SELECT item_title,chapter_id,chapter_title,page,pages,updated_at
         FROM plugin_progress WHERE user_id=? AND plugin_id=? AND item_id=?",
    )
    .bind(&user.user.id)
    .bind(&id)
    .bind(&item)
    .fetch_optional(&pools.reader)
    .await
    .map_err(db_error)?;
    let chapters: Vec<(String, i64, i64, bool, String)> = sqlx::query_as(
        "SELECT chapter_id,page,pages,completed,updated_at FROM plugin_chapter_progress
         WHERE user_id=? AND plugin_id=? AND item_id=? ORDER BY updated_at DESC",
    )
    .bind(&user.user.id)
    .bind(&id)
    .bind(&item)
    .fetch_all(&pools.reader)
    .await
    .map_err(db_error)?;
    Ok(Json(json!({
        "item": item,
        "latest": latest.map(|(title, chapter, chapter_title, page, pages, updated)| json!({
            "itemTitle": title, "chapter": chapter, "chapterTitle": chapter_title,
            "page": page, "pages": pages, "updatedAt": updated,
        })),
        "chapters": chapters.into_iter().map(|(chapter, page, pages, completed, updated)| json!({
            "chapter": chapter, "page": page, "pages": pages, "completed": completed, "updatedAt": updated,
        })).collect::<Vec<_>>(),
    })))
}

async fn write_progress(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    body: Result<Json<ProgressBody>, JsonRejection>,
) -> Result<StatusCode, PluginError> {
    visible(&state, &user, &id).await?;
    let Json(body) = body.map_err(|_| bad_input())?;
    let title_ok = |title: &str| title.chars().count() <= 500;
    if !valid_id(&body.item)
        || !valid_id(&body.chapter)
        || !title_ok(&body.item_title)
        || !title_ok(&body.chapter_title)
        || body.page == 0
        || body.page > body.pages
        || body.pages > 2000
    {
        return Err(bad_input());
    }
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let user_id = &user.user.id;
    sqlx::query(
        "INSERT INTO plugin_progress(user_id,plugin_id,item_id,item_title,chapter_id,chapter_title,page,pages,updated_at)
         VALUES (?,?,?,?,?,?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         ON CONFLICT(user_id,plugin_id,item_id) DO UPDATE SET item_title=excluded.item_title,
             chapter_id=excluded.chapter_id,chapter_title=excluded.chapter_title,page=excluded.page,
             pages=excluded.pages,updated_at=excluded.updated_at",
    )
    .bind(user_id)
    .bind(&id)
    .bind(&body.item)
    .bind(&body.item_title)
    .bind(&body.chapter)
    .bind(&body.chapter_title)
    .bind(body.page)
    .bind(body.pages)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO plugin_chapter_progress(user_id,plugin_id,item_id,chapter_id,page,pages,completed,updated_at)
         VALUES (?,?,?,?,?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         ON CONFLICT(user_id,plugin_id,item_id,chapter_id) DO UPDATE SET page=excluded.page,
             pages=excluded.pages,completed=excluded.completed,updated_at=excluded.updated_at",
    )
    .bind(user_id)
    .bind(&id)
    .bind(&body.item)
    .bind(&body.chapter)
    .bind(body.page)
    .bind(body.pages)
    .bind(body.page == body.pages)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "DELETE FROM plugin_progress WHERE user_id=? AND plugin_id=? AND item_id IN (
             SELECT item_id FROM plugin_progress WHERE user_id=? AND plugin_id=?
             ORDER BY updated_at DESC LIMIT -1 OFFSET ?)",
    )
    .bind(user_id)
    .bind(&id)
    .bind(user_id)
    .bind(&id)
    .bind(PROGRESS_ITEMS)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "DELETE FROM plugin_chapter_progress WHERE user_id=? AND plugin_id=? AND item_id=? AND chapter_id IN (
             SELECT chapter_id FROM plugin_chapter_progress WHERE user_id=? AND plugin_id=? AND item_id=?
             ORDER BY updated_at DESC LIMIT -1 OFFSET ?)",
    )
    .bind(user_id)
    .bind(&id)
    .bind(&body.item)
    .bind(user_id)
    .bind(&id)
    .bind(&body.item)
    .bind(PROGRESS_CHAPTERS)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_progress(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    query: Result<Query<ItemQuery>, QueryRejection>,
) -> Result<StatusCode, PluginError> {
    visible(&state, &user, &id).await?;
    let item = item_id(query)?;
    for table in ["plugin_progress", "plugin_chapter_progress"] {
        sqlx::query(&format!(
            "DELETE FROM {table} WHERE user_id=? AND plugin_id=? AND item_id=?"
        ))
        .bind(&user.user.id)
        .bind(&id)
        .bind(&item)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    }
    Ok(StatusCode::NO_CONTENT)
}
