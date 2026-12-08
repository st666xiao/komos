pub(crate) mod author_vote;
pub(crate) mod cookies;
pub(crate) mod crypto;
pub(crate) mod purify;
pub(crate) mod search_explore;
pub(crate) mod security;
pub(crate) mod shelf_reader;
pub(crate) mod sources;
pub(crate) mod tasks;
pub(crate) mod title_match;
pub(crate) mod toc_check;
pub(crate) mod verification;

use crate::{compat::authenticate, state::AppState};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};
use komga_core::{
    AppConfig, BackgroundLane, MemoryPressureGate, ResolvedResources, TsidGenerator,
    events::EventBus,
};
use komga_db::DbPools;
use komga_legado::{EngineConfig, JsSandboxConfig, LegadoEngine, SimulatedBrowserProvider};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::sync::watch;

pub use tasks::{check_all_shelf_updates, run};

pub(crate) const SWAP_FETCH_TIMEOUT: Duration = Duration::from_secs(45);
const SOURCE_HEALTH_CAP: usize = 2048;

#[derive(Default)]
pub(crate) struct SourceHealthTracker {
    entries: HashMap<String, SourceHealthEntry>,
    seq: u64,
}

struct SourceHealthEntry {
    consecutive_failures: u32,
    last_had_hits: bool,
    updated_seq: u64,
}

impl SourceHealthTracker {
    fn touch_slot(&mut self, source_url: &str) -> &mut SourceHealthEntry {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        if !self.entries.contains_key(source_url)
            && self.entries.len() >= SOURCE_HEALTH_CAP
            && let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.updated_seq)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest_key);
        }
        let entry = self
            .entries
            .entry(source_url.to_string())
            .or_insert(SourceHealthEntry {
                consecutive_failures: 0,
                last_had_hits: false,
                updated_seq: seq,
            });
        entry.updated_seq = seq;
        entry
    }

    pub(crate) fn record_success(&mut self, source_url: &str, had_hits: bool) {
        let entry = self.touch_slot(source_url);
        entry.consecutive_failures = 0;
        entry.last_had_hits = had_hits;
    }

    pub(crate) fn record_failure(&mut self, source_url: &str) {
        let entry = self.touch_slot(source_url);
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        entry.last_had_hits = false;
    }

    pub(crate) fn rank_tier(&self, source_url: &str, last_test_status: Option<&str>) -> u8 {
        if let Some(entry) = self.entries.get(source_url) {
            if entry.consecutive_failures == 0 {
                if entry.last_had_hits || last_test_status == Some("ok") {
                    0
                } else {
                    1
                }
            } else if entry.consecutive_failures <= 2 {
                3
            } else {
                4
            }
        } else if last_test_status == Some("ok") {
            1
        } else if last_test_status == Some("failed") {
            3
        } else {
            2
        }
    }
}

pub struct NovelService {
    pub(crate) crypto: Arc<crypto::NovelCrypto>,
    pub(crate) transport: Arc<security::SafeHttpTransport>,
    pub(crate) cookies: Arc<cookies::DbCookieStore>,
    pub(crate) verification: Arc<verification::ServerVerificationProvider>,
    pub(crate) engine: Arc<LegadoEngine>,
    pub(crate) search_semaphore: Arc<tokio::sync::Semaphore>,
    pub(crate) memory_gate: MemoryPressureGate,
    pub(crate) search_gate: MemoryPressureGate,
    pub(crate) swap_toc_cache_max_entries: usize,
    pub(crate) source_health: Mutex<SourceHealthTracker>,
    pub(crate) import_previews: Mutex<HashMap<String, sources::ImportPreviewCache>>,
    pub(crate) test_all_state: Mutex<sources::TestAllStatus>,
    pub(crate) recent_searches: author_vote::RecentSearches,
    pub(crate) active_searches: Mutex<HashMap<String, watch::Sender<bool>>>,
    pub(crate) prefetch_inflight: Mutex<HashSet<String>>,
    pub(crate) cache_ahead_states: Mutex<HashMap<String, shelf_reader::CacheAheadStatus>>,
    pub(crate) swap_toc_cache:
        Mutex<HashMap<shelf_reader::SwapTocCacheKey, shelf_reader::SwapTocCacheEntry>>,
    pub(crate) cache_evict_lock: tokio::sync::Mutex<()>,
    pub(crate) swap_fetch_timeout_ms: AtomicU64,
    pub(crate) search_timeout_ms: AtomicU64,
    pub(crate) search_total_timeout_ms: AtomicU64,
    pub(crate) swap_candidates_total_timeout_ms: AtomicU64,
}

pub(crate) fn bad_req(msg: impl Into<String>) -> crate::error::ApiError {
    crate::error::ApiError(komga_core::AppError::BadRequest(msg.into()))
}

pub(crate) fn not_found(msg: impl Into<String>) -> crate::error::ApiError {
    crate::error::ApiError(komga_core::AppError::NotFound(msg.into()))
}

impl NovelService {
    pub fn new(
        config: Arc<AppConfig>,
        pools: DbPools,
        tsid: Arc<TsidGenerator>,
        events: EventBus,
    ) -> Self {
        let resources = config.resolve_resources();
        let memory_gate = MemoryPressureGate::new(resources.memory_target_mb * 1024 * 1024);
        Self::new_with_resources(config, pools, tsid, events, &resources, memory_gate)
    }

    pub fn new_with_resources(
        config: Arc<AppConfig>,
        pools: DbPools,
        tsid: Arc<TsidGenerator>,
        events: EventBus,
        resources: &ResolvedResources,
        memory_gate: MemoryPressureGate,
    ) -> Self {
        let crypto = Arc::new(crypto::NovelCrypto::new(config.novel_key_path()));
        let transport = Arc::new(
            security::SafeHttpTransport::new(
                config.novel.allow_private_networks,
                config.network.http_proxy.as_deref(),
                resources.novel_http_concurrency,
            )
            .expect("novel HTTP transport initialization should not fail"),
        );
        let cookies = Arc::new(cookies::DbCookieStore::new(
            pools.clone(),
            Arc::clone(&crypto),
        ));
        let verification = Arc::new(verification::ServerVerificationProvider::new(
            tsid,
            events,
            Arc::clone(&transport),
            config.novel.verification_timeout_secs,
        ));
        let engine_cfg = EngineConfig {
            request_timeout: Duration::from_secs(30),
            min_request_interval: Duration::ZERO,
            default_request_interval: Some(Duration::from_secs(1)),
            js_concurrency: resources.novel_js_concurrency,
            sandbox: JsSandboxConfig {
                timeout: Duration::from_secs(5),
                verification_timeout: Duration::from_secs(config.novel.verification_timeout_secs),
                ..Default::default()
            },
        };
        let engine = Arc::new(
            LegadoEngine::new(engine_cfg)
                .expect("LegadoEngine initialization should not fail")
                .with_transport(Arc::clone(&transport) as Arc<dyn komga_legado::HttpTransport>)
                .with_cookie_store(
                    Arc::clone(&cookies) as Arc<dyn komga_legado::CookieStoreProvider>
                )
                .with_browser_provider(Arc::new(SimulatedBrowserProvider))
                .with_verification_code_provider(
                    Arc::clone(&verification) as Arc<dyn komga_legado::VerificationCodeProvider>
                ),
        );

        Self {
            crypto,
            transport,
            cookies,
            verification,
            engine,
            search_semaphore: Arc::new(tokio::sync::Semaphore::new(
                resources.novel_search_concurrency.max(1),
            )),
            memory_gate: memory_gate.with_lane(BackgroundLane::Novel),
            search_gate: memory_gate.with_lane(BackgroundLane::Search),
            swap_toc_cache_max_entries: resources.swap_toc_cache_entries.max(1),
            source_health: Mutex::new(SourceHealthTracker::default()),
            import_previews: Mutex::new(HashMap::new()),
            test_all_state: Mutex::new(sources::TestAllStatus::default()),
            recent_searches: author_vote::RecentSearches::default(),
            active_searches: Mutex::new(HashMap::new()),
            prefetch_inflight: Mutex::new(HashSet::new()),
            cache_ahead_states: Mutex::new(HashMap::new()),
            swap_toc_cache: Mutex::new(HashMap::new()),
            cache_evict_lock: tokio::sync::Mutex::new(()),
            swap_fetch_timeout_ms: AtomicU64::new(SWAP_FETCH_TIMEOUT.as_millis() as u64),
            search_timeout_ms: AtomicU64::new(config.novel.search_timeout_secs.max(1) * 1000),
            search_total_timeout_ms: AtomicU64::new(config.novel.search_total_secs.max(1) * 1000),
            swap_candidates_total_timeout_ms: AtomicU64::new(
                config.novel.swap_candidates_total_secs.max(1) * 1000,
            ),
        }
    }

    pub fn add_host_override(&self, host: &str, ip: IpAddr) {
        self.transport.add_host_override(host, ip);
    }

    pub(crate) fn swap_fetch_timeout(&self) -> Duration {
        Duration::from_millis(self.swap_fetch_timeout_ms.load(Ordering::Relaxed).max(1))
    }

    pub fn set_swap_fetch_timeout(&self, timeout: Duration) {
        self.swap_fetch_timeout_ms
            .store(timeout.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    pub(crate) fn search_timeout(&self) -> Duration {
        Duration::from_millis(self.search_timeout_ms.load(Ordering::Relaxed).max(1))
    }

    pub fn set_search_timeout(&self, timeout: Duration) {
        self.search_timeout_ms
            .store(timeout.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    pub(crate) fn search_total_timeout(&self) -> Duration {
        Duration::from_millis(self.search_total_timeout_ms.load(Ordering::Relaxed).max(1))
    }

    pub fn set_search_total_timeout(&self, timeout: Duration) {
        self.search_total_timeout_ms
            .store(timeout.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    pub(crate) fn swap_candidates_total_timeout(&self) -> Duration {
        Duration::from_millis(
            self.swap_candidates_total_timeout_ms
                .load(Ordering::Relaxed)
                .max(1),
        )
    }

    pub fn set_swap_candidates_total_timeout(&self, timeout: Duration) {
        self.swap_candidates_total_timeout_ms
            .store(timeout.as_millis().max(1) as u64, Ordering::Relaxed);
    }
}

pub async fn startup_load(state: &AppState) {
    if !state.config.novel.enabled {
        return;
    }
    if let Err(err) = state.novel.cookies.load_all().await {
        tracing::warn!(error = %err, "failed to load persisted novel cookies");
    }
    let rows: Result<Vec<(String, String)>, _> = sqlx::query_as(
        "SELECT s.source_url, s.raw_json
         FROM novel_source s
         JOIN novel_source_secret sec ON sec.source_url = s.source_url
         WHERE sec.logged_in = 1",
    )
    .fetch_all(&state.pools.reader)
    .await;
    if let Ok(rows) = rows {
        for (_url, raw_json) in rows {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_json)
                && let Ok(source) = komga_legado::model::book_source::book_source_from_value(val)
            {
                sources::hydrate_source_login(state, &source).await;
            }
        }
    }
}

async fn require_novel_enabled(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if !state.config.novel.enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

async fn get_features(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({
        "novelEnabled": state.config.novel.enabled,
        "pluginsEnabled": state.config.plugins.enabled,
    }))
}

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    let novel_api = Router::new()
        .route("/api/rr/v1/novel/sources", get(sources::list_sources))
        .route(
            "/api/rr/v1/novel/sources/import/preview",
            post(sources::import_preview),
        )
        .route(
            "/api/rr/v1/novel/sources/import/confirm",
            post(sources::import_confirm),
        )
        .route(
            "/api/rr/v1/novel/sources/order",
            put(sources::reorder_sources),
        )
        .route(
            "/api/rr/v1/novel/sources/test-all",
            post(sources::test_all_sources),
        )
        .route(
            "/api/rr/v1/novel/sources/test-all/status",
            get(sources::test_all_status),
        )
        .route(
            "/api/rr/v1/novel/sources/{id}",
            patch(sources::update_source).delete(sources::delete_source),
        )
        .route(
            "/api/rr/v1/novel/sources/{id}/test",
            post(sources::test_source),
        )
        .route(
            "/api/rr/v1/novel/sources/{id}/login-ui",
            get(sources::get_login_ui),
        )
        .route(
            "/api/rr/v1/novel/sources/{id}/login",
            post(sources::login_source),
        )
        .route(
            "/api/rr/v1/novel/sources/{id}/login-status",
            get(sources::login_status),
        )
        .route(
            "/api/rr/v1/novel/sources/{id}/logout",
            post(sources::logout_source),
        )
        .route(
            "/api/rr/v1/novel/verifications",
            get(verification::list_verifications),
        )
        .route(
            "/api/rr/v1/novel/verifications/{id}",
            post(verification::submit_verification).delete(verification::cancel_verification),
        )
        .route(
            "/api/rr/v1/novel/search",
            get(search_explore::search_stream),
        )
        .route(
            "/api/rr/v1/novel/search/{search_id}/stop",
            post(search_explore::stop_search),
        )
        .route(
            "/api/rr/v1/novel/explore/sources",
            get(search_explore::explore_sources),
        )
        .route(
            "/api/rr/v1/novel/explore/{source_id}/kinds",
            get(search_explore::explore_kinds),
        )
        .route(
            "/api/rr/v1/novel/explore/{source_id}/books",
            get(search_explore::explore_books),
        )
        .route(
            "/api/rr/v1/novel/shelf",
            get(shelf_reader::list_shelf).post(shelf_reader::add_to_shelf),
        )
        .route(
            "/api/rr/v1/novel/shelf/{book_id}",
            delete(shelf_reader::remove_from_shelf),
        )
        .route(
            "/api/rr/v1/novel/shelf/check-updates",
            post(shelf_reader::check_updates_now),
        )
        .route(
            "/api/rr/v1/novel/local-txt",
            post(shelf_reader::upload_local_txt),
        )
        .route(
            "/api/rr/v1/novel/preview/book",
            post(shelf_reader::preview_book),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}",
            get(shelf_reader::get_book),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/toc",
            get(shelf_reader::get_toc),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/chapters/{index}",
            get(shelf_reader::get_chapter),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/chapters/{index}/from-source",
            post(shelf_reader::get_chapter_from_source),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/swap-candidates",
            get(shelf_reader::swap_candidates),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/swap-candidates/stream",
            get(shelf_reader::swap_candidates_stream),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/swap-check",
            post(shelf_reader::swap_check),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/swap-source",
            post(shelf_reader::swap_source),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/progress",
            get(shelf_reader::get_progress).put(shelf_reader::put_progress),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/cache-ahead",
            post(shelf_reader::cache_ahead),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/cache-ahead/status",
            get(shelf_reader::cache_ahead_status),
        )
        .route(
            "/api/rr/v1/novel/books/{book_id}/export.txt",
            get(shelf_reader::export_txt),
        )
        .route(
            "/api/rr/v1/novel/purify-rules",
            get(purify::list_rules).post(purify::create_rule),
        )
        .route(
            "/api/rr/v1/novel/purify-rules/{id}",
            patch(purify::update_rule).delete(purify::delete_rule),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_novel_enabled,
        ));

    let features_api = Router::new()
        .route("/api/rr/v1/features", get(get_features))
        .route_layer(middleware::from_fn_with_state(state, authenticate));

    novel_api.merge(features_api)
}
