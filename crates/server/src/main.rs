use anyhow::Result;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, build_app_router};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use tokio::sync::{oneshot, watch};
use tracing_subscriber::EnvFilter;

mod import_command;
mod maintenance;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("--pdf-worker") => std::process::exit(komga_archive::pdf::worker(args)),
        Some("--plugin-compile") => std::process::exit(komga_plugin::compile_worker(args)),
        _ => {}
    }
    serve()
}

#[tokio::main]
async fn serve() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--healthcheck") {
        let url = args.get(2).map(String::as_str).unwrap_or("127.0.0.1:25620");
        return run_healthcheck(url);
    }
    if args.get(1).map(String::as_str) == Some("import-komga") {
        return import_command::run(&args[2..]).await;
    }

    // Before anything slow: PID 1 ignores signals that have no handler.
    let mut signal = ShutdownSignal::install()?;

    let config_path = parse_config_arg(&args);
    let config = AppConfig::load(config_path.as_deref())?;
    init_tracing(&config);

    let resolved = config.resolve_resources();
    if let Some(warning) = &resolved.container_limit_warning {
        tracing::warn!("{warning}");
    }
    tracing::info!(
        profile = %resolved.profile,
        memory_target_mb = resolved.memory_target_mb,
        source = resolved.source.as_label(),
        cpu_cores = resolved.cpu_cores,
        heavy_permits = resolved.heavy_permits,
        raw_image_permits = resolved.raw_image_permits,
        db_cache_size_mb = resolved.db_cache_size_mb,
        novel_search_concurrency = resolved.novel_search_concurrency,
        novel_http_concurrency = resolved.novel_http_concurrency,
        novel_js_concurrency = resolved.novel_js_concurrency,
        swap_toc_cache_entries = resolved.swap_toc_cache_entries,
        "resolved resource budget"
    );

    tracing::info!(
        bind_addr = %config.server.bind_addr,
        db_path = %config.database.path.display(),
        web_dist = %config.server.web_dist_dir.display(),
        heavy_permits = resolved.heavy_permits,
        "starting komga-rs server"
    );

    let startup = async move {
        let pools =
            DbPools::connect_with_cache_size_mb(&config.database, resolved.db_cache_size_mb)
                .await?;
        let bind_addr: SocketAddr = config.server.bind_addr.parse()?;
        let mut state = AppState::new_with_resources(config, pools.clone(), resolved);
        komga_server::m7_profiles::startup_load(&state).await;
        komga_server::novel::startup_load(&state).await;
        komga_server::m9_themes::startup_cleanup(&state).await;
        if state.config.plugins.enabled
            && let Err(error) = komga_server::m8_plugins::startup(&state).await
        {
            tracing::warn!(%error, "plugin startup failed");
        }

        let listener = tokio::net::TcpListener::bind(bind_addr).await?;
        let local_address = listener.local_addr()?;
        state.listener_port = Some(local_address.port());
        tracing::info!(listening = %local_address, "komga-rs listening");
        anyhow::Ok((pools, state, listener))
    };
    // Dropping `startup` mid-migration is safe: sqlx rolls the transaction back, and if the
    // process exits first SQLite discards the uncommitted WAL frames on the next open.
    let (pools, state, listener) = tokio::select! {
        biased;
        _ = signal.recv() => {
            tracing::info!("shutdown requested during start-up");
            return Ok(());
        }
        started = startup => started?,
    };

    let (stop_maintenance, shutdown) = oneshot::channel();
    let maintenance = tokio::spawn(maintenance::run(
        state.auth_repo.clone(),
        state.config.auth.login_attempt_retention_days,
        shutdown,
    ));
    let (stop_jobs, jobs_shutdown) = watch::channel(false);
    let ext_sync = tokio::spawn(komga_server::m5_ext::run(
        state.clone(),
        jobs_shutdown.clone(),
    ));
    let profile_sync = tokio::spawn(komga_server::m7_profiles::run(
        state.clone(),
        jobs_shutdown.clone(),
    ));
    let novel_sync = tokio::spawn(komga_server::novel::run(
        state.clone(),
        jobs_shutdown.clone(),
    ));
    let art_scheduler = tokio::spawn(komga_server::home::art::run_scheduler(
        state.clone(),
        jobs_shutdown.clone(),
    ));
    let db_backup = tokio::spawn(komga_server::backup::run(
        state.pools.reader.clone(),
        state.config.backup.clone(),
        state
            .config
            .backup
            .resolved_dir(&state.config.storage.data_dir),
        jobs_shutdown.clone(),
    ));
    let status_queue = state.jobs.clone();
    let status_bus = state.events.clone();
    let status_shutdown = jobs_shutdown.clone();
    let queue_status = tokio::spawn(async move {
        status_queue.run_status(status_bus, status_shutdown).await;
    });
    let scheduler = state.jobs.clone();
    let schedule_shutdown = jobs_shutdown.clone();
    let schedule = tokio::spawn(async move {
        if let Err(error) = scheduler.schedule(schedule_shutdown).await {
            tracing::error!(%error, "scan scheduler stopped");
        }
    });
    let jobs = state.jobs.clone();
    let worker_state = state.clone();
    let worker = tokio::spawn(async move {
        if let Err(error) = jobs
            .run(
                move |claim| {
                    let state = worker_state.clone();
                    async move { state.execute_job(claim).await }
                },
                jobs_shutdown,
            )
            .await
        {
            tracing::error!(%error, "library job worker stopped");
        }
    });
    let events = state.events.clone();
    let shutdown_memory_gate = state.memory_gate.clone();
    let shutdown_state = state.clone();
    let app = build_app_router(state);

    let serve_result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        signal.recv().await;
        shutdown_memory_gate.close();
        shutdown_state.request_shutdown();
        events.shutdown();
        let _ = stop_maintenance.send(());
        let _ = stop_jobs.send(true);
        tokio::spawn(async move {
            signal.recv().await;
            tracing::warn!("second shutdown signal, exiting without draining");
            std::process::exit(1);
        });
    })
    .await;

    let (
        maintenance_result,
        worker_result,
        schedule_result,
        ext_result,
        profile_result,
        novel_result,
        art_result,
        status_result,
        backup_result,
    ) = tokio::join!(
        maintenance,
        worker,
        schedule,
        ext_sync,
        profile_sync,
        novel_sync,
        art_scheduler,
        queue_status,
        db_backup
    );
    pools.close().await;
    serve_result?;
    maintenance_result?;
    worker_result?;
    schedule_result?;
    ext_result?;
    profile_result?;
    novel_result?;
    art_result?;
    status_result?;
    backup_result?;
    tracing::info!("komga-rs shutdown complete");
    Ok(())
}

fn parse_config_arg(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--config" {
            return iter.next().map(PathBuf::from);
        }
        if let Some(val) = arg.strip_prefix("--config=") {
            return Some(PathBuf::from(val));
        }
    }
    None
}

fn init_tracing(config: &AppConfig) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(config.logging.level.clone()));

    if config.logging.json {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .with_current_span(false)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
}

/// SIGTERM or SIGINT, caught from `install` on, even while nobody is waiting in `recv`.
struct ShutdownSignal {
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}

impl ShutdownSignal {
    fn install() -> std::io::Result<Self> {
        #[cfg(unix)]
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            #[cfg(unix)]
            terminate: signal(SignalKind::terminate())?,
            #[cfg(unix)]
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    async fn recv(&mut self) {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.terminate.recv() => {},
                _ = self.interrupt.recv() => {},
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

/// Zero-dependency TCP healthcheck for Docker HEALTHCHECK without needing curl in Debian slim.
fn run_healthcheck(target: &str) -> Result<()> {
    let host_port = target
        .strip_prefix("http://")
        .unwrap_or(target)
        .split('/')
        .next()
        .unwrap_or("127.0.0.1:25620");

    let mut stream = TcpStream::connect(host_port)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    let req = format!("GET /api/health HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes())?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf)?;
    if buf.starts_with("HTTP/1.1 200") || buf.starts_with("HTTP/1.0 200") {
        Ok(())
    } else {
        anyhow::bail!(
            "healthcheck failed: {}",
            buf.lines().next().unwrap_or("empty")
        )
    }
}
