use komga_core::{
    AppConfig, HeavyWorkGate, MemoryPressureGate, ResolvedResources, RssReader, TsidGenerator,
};
use komga_db::{AuthRepo, DbPools};
use komga_imaging::Imaging;
use komga_jobs::{Claim, JobQueue, Task};
use komga_scanner::Scanner;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, atomic::AtomicBool};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, watch};

use crate::auth::{BasicAuthCache, RateLimiter, captcha::LoginCaptchaService};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub resources: ResolvedResources,
    pub listener_port: Option<u16>,
    pub pools: DbPools,
    pub auth_repo: AuthRepo,
    pub tsid: Arc<TsidGenerator>,
    pub basic_cache: Arc<BasicAuthCache>,
    pub rate_limiter: Arc<RateLimiter>,
    pub login_captcha: Arc<LoginCaptchaService>,
    pub heavy_gate: HeavyWorkGate,
    pub memory_gate: MemoryPressureGate,
    pub jobs: JobQueue,
    pub events: komga_core::events::EventBus,
    pub scanner: Scanner,
    pub imaging: Imaging,
    pub(crate) oauth2: Arc<crate::auth::oauth2::OAuth2>,
    pub(crate) fonts: Arc<crate::compat::fonts::Fonts>,
    pub(crate) transient_books: crate::compat::transient_books::Cache,
    pub(crate) library_file_mutation: Arc<tokio::sync::Mutex<()>>,
    pub(crate) creator_profiles: Arc<crate::m7_profiles::CreatorProfilesService>,
    pub(crate) plugins: Option<Arc<crate::m8_plugins::PluginService>>,
    pub(crate) themes: Arc<crate::m9_themes::ThemeService>,
    pub(crate) novel: Arc<crate::novel::NovelService>,
    pub started_at: std::time::Instant,
    pub(crate) admin_stats_cache:
        Arc<tokio::sync::Mutex<Option<crate::admin_checkup::CachedStats>>>,
    pub(crate) ext_sync_dirty: Arc<AtomicBool>,
    pub(crate) ext_sync_notify: Arc<Notify>,
    pub(crate) ext_single_register_at: Arc<Mutex<HashMap<String, Instant>>>,
    shutdown_tx: Arc<watch::Sender<bool>>,
    shutdown_rx: watch::Receiver<bool>,
}

impl AppState {
    pub fn request_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub fn shutdown_receiver(&self) -> watch::Receiver<bool> {
        self.shutdown_rx.clone()
    }

    pub fn notify_ext_sync(&self) {
        self.ext_sync_dirty
            .store(true, std::sync::atomic::Ordering::Release);
        self.ext_sync_notify.notify_one();
    }

    pub async fn execute_job(&self, claim: Claim) -> anyhow::Result<()> {
        let _bg_guard = self.memory_gate.acquire_background().await;
        match &claim.task {
            Task::RegenerateBookThumbnail {
                book_id,
                for_bigger_result_only,
            } => {
                crate::images::regenerate_book_thumbnail(self, book_id, *for_bigger_result_only)
                    .await
            }
            Task::ScanLibrary { library_id, .. } => {
                let _guard = self.library_file_mutation.lock().await;
                self.scanner.execute(claim.clone()).await?;
                crate::compat::page_hash_edit::schedule_after_scan(self, library_id, &claim)
                    .await?;
                crate::compat::server_settings::cleanup_empty_groups(self, &claim, library_id)
                    .await?;
                crate::home::art::schedule_if_needed(self).await;
                Ok(())
            }
            Task::EmptyTrash { library_id } => {
                let _guard = self.library_file_mutation.lock().await;
                self.scanner.execute(claim.clone()).await?;
                crate::compat::server_settings::cleanup_empty_groups(self, &claim, library_id).await
            }
            Task::AnalyzeBook { book_id } | Task::ReanalyzeBook { book_id } => {
                crate::m5_ext::sync_book_ext_tags(self, book_id, false).await;
                self.scanner.execute(claim.clone()).await?;
                crate::compat::cbz_conversion::convert(self, book_id, &claim).await?;
                crate::compat::extension_repair::repair(self, book_id, &claim).await?;
                crate::compat::page_hash_edit::delete_automatically(self, book_id, &claim).await?;
                crate::home::art::schedule_if_needed(self).await;
                Ok(())
            }
            Task::RefreshBook { book_id } => {
                crate::m5_ext::sync_book_ext_tags(self, book_id, true).await;
                self.scanner.execute(claim).await
            }
            Task::ScanBlankPosters => {
                crate::admin_checkup::run_blank_poster_backfill(self, &claim).await
            }
            Task::AnalyzeBookArt => crate::home::art::run_analyze_book_art(self, &claim).await,
            _ => self.scanner.execute(claim).await,
        }
    }

    pub fn new(config: AppConfig, pools: DbPools) -> Self {
        let resources = config.resolve_resources();
        Self::new_with_resources(config, pools, resources)
    }

    pub fn new_with_resources(
        config: AppConfig,
        pools: DbPools,
        resources: ResolvedResources,
    ) -> Self {
        let events = komga_core::events::EventBus::default();
        let auth_repo = AuthRepo::with_events(pools.clone(), events.clone());
        let basic_cache = Arc::new(BasicAuthCache::new(config.auth.basic_cache_ttl_secs));
        let rate_limiter = Arc::new(RateLimiter::new(
            config.auth.rate_limit_window_secs,
            config.auth.rate_limit_max_failures,
            config.auth.rate_limit_lockout_secs,
        ));
        let login_captcha = Arc::new(LoginCaptchaService::from_auth_config(&config.auth));
        let heavy_gate = HeavyWorkGate::new(resources.heavy_permits);
        let memory_gate = MemoryPressureGate::new(resources.memory_target_mb * 1024 * 1024);
        let tsid = Arc::new(TsidGenerator::new_random_node());
        let pdfium = komga_archive::pdf::Pdfium::new(config.pdf.library.clone());
        let imaging = Imaging::with_limits(
            config.storage.cache_dir.clone(),
            config.storage.cache_max_bytes,
            heavy_gate.clone(),
            pdfium.clone(),
            Duration::from_millis(config.worker.image_queue_wait_ms),
            resources.raw_image_permits,
        );
        let jobs = JobQueue::new(pools.clone());
        let scanner = Scanner::with_events(
            pools.clone(),
            tsid.clone(),
            config.worker.scan_io_permits,
            heavy_gate.clone(),
            events.clone(),
        )
        .with_pdfium(pdfium);
        let fonts = crate::compat::fonts::Fonts::scan(&config);
        let config = Arc::new(config);
        let plugins = config.plugins.enabled.then(|| {
            Arc::new(crate::m8_plugins::PluginService::new(
                config.clone(),
                pools.clone(),
            ))
        });
        let creator_profiles = Arc::new(crate::m7_profiles::CreatorProfilesService::new(&config));
        let themes = Arc::new(crate::m9_themes::ThemeService::new(
            &config.storage.data_dir,
        ));
        let novel = Arc::new(crate::novel::NovelService::new_with_resources(
            Arc::clone(&config),
            pools.clone(),
            tsid.clone(),
            events.clone(),
            &resources,
            memory_gate.clone(),
        ));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        Self {
            fonts: Arc::new(fonts),
            oauth2: Arc::new(crate::auth::oauth2::OAuth2::new(&config.oauth2)),
            config,
            resources,
            listener_port: None,
            pools,
            auth_repo,
            tsid,
            basic_cache,
            rate_limiter,
            login_captcha,
            heavy_gate,
            memory_gate,
            jobs,
            events,
            scanner,
            imaging,
            transient_books: Default::default(),
            library_file_mutation: Arc::default(),
            creator_profiles,
            plugins,
            themes,
            novel,
            started_at: std::time::Instant::now(),
            admin_stats_cache: Arc::default(),
            ext_sync_dirty: Arc::new(AtomicBool::new(false)),
            ext_sync_notify: Arc::new(Notify::new()),
            ext_single_register_at: Arc::default(),
            shutdown_tx: Arc::new(shutdown_tx),
            shutdown_rx,
        }
    }

    pub fn set_memory_pressure_reader(&self, reader: RssReader) {
        self.memory_gate.set_reader(reader);
    }

    pub fn novel_add_host_override(&self, host: &str, ip: std::net::IpAddr) {
        self.novel.add_host_override(host, ip);
    }

    pub fn novel_set_swap_fetch_timeout(&self, timeout: Duration) {
        self.novel.set_swap_fetch_timeout(timeout);
    }

    pub fn novel_set_search_timeout(&self, timeout: Duration) {
        self.novel.set_search_timeout(timeout);
    }

    pub fn novel_set_search_total_timeout(&self, timeout: Duration) {
        self.novel.set_search_total_timeout(timeout);
    }

    pub fn novel_set_swap_candidates_total_timeout(&self, timeout: Duration) {
        self.novel.set_swap_candidates_total_timeout(timeout);
    }

    #[doc(hidden)]
    pub fn plugins_set_free_disk_for_test(&self, bytes: Option<u64>) {
        if let Some(plugins) = &self.plugins {
            plugins.set_free_disk_for_test(bytes);
        }
    }

    pub fn peek_captcha_answer_for_test(&self, id: &str) -> Option<String> {
        self.login_captcha.peek_answer_for_test(id)
    }

    pub fn expire_captcha_for_test(&self, id: &str) -> bool {
        self.login_captcha.expire_for_test(id)
    }

    pub fn captcha_challenge_count_for_test(&self) -> usize {
        self.login_captcha.challenge_count_for_test()
    }
}
