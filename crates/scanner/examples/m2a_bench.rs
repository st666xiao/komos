//! Run the production scan handlers against the generated M2a-only workload.

use anyhow::{Context, Result, ensure};
use komga_archive::{read_counters, reset_read_counters};
use komga_core::{AppConfig, DatabaseConfig, HeavyWorkGate, TsidGenerator};
use komga_db::DbPools;
use komga_jobs::{JobQueue, Task};
use komga_scanner::Scanner;
use serde::Deserialize;
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

const LIBRARY_ID: &str = "m2a-synthetic";

#[derive(Deserialize)]
struct Manifest {
    book_count: i64,
    series_count: i64,
    page_count: i64,
    largest_archive_bytes: i64,
    largest_page_bytes: Option<i64>,
}

#[derive(Default)]
struct Counts {
    scan_library: usize,
    analyze_book: usize,
    refresh_book: usize,
    refresh_series: usize,
    empty_trash: usize,
    hash_files: usize,
}

impl Counts {
    fn record(&mut self, task: &Task) {
        match task {
            Task::ScanLibrary { .. } => self.scan_library += 1,
            Task::AnalyzeBook { .. } | Task::ReanalyzeBook { .. } => self.analyze_book += 1,
            Task::RefreshBook { .. } => self.refresh_book += 1,
            Task::RefreshSeries { .. } | Task::RefreshSeriesWithArtwork { .. } => {
                self.refresh_series += 1
            }
            Task::EmptyTrash { .. } => self.empty_trash += 1,
            Task::HashBookFiles { .. } => self.hash_files += 1,
            Task::HashKoreader { .. }
            | Task::RegenerateThumbnails { .. }
            | Task::RegenerateBookThumbnail { .. }
            | Task::ReparseFilenames { .. }
            | Task::ScanBlankPosters
            | Task::AnalyzeBookArt => {}
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let started = Instant::now();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [phase, dataset, database] = args.as_slice() else {
        anyhow::bail!("Usage: m2a_bench <fresh|rescan> <dataset-dir> <database-path>");
    };
    let fresh = match phase.to_str() {
        Some("fresh") => true,
        Some("rescan") => false,
        _ => anyhow::bail!("phase must be fresh or rescan"),
    };
    let dataset = Path::new(dataset);
    let database = Path::new(database);
    let manifest: Manifest = serde_json::from_slice(&fs::read(dataset.join("manifest.json"))?)?;
    let library = dataset.join("library").canonicalize()?;
    let library_path = library.to_str().context("library path must be UTF-8")?;
    ensure!(
        database.exists() != fresh,
        "fresh needs a new database and rescan needs an existing one"
    );

    let mut app_config = AppConfig::default();
    app_config.apply_env()?;
    let resolved = app_config.resolve_resources();
    let pools = DbPools::connect_with_cache_size_mb(
        &DatabaseConfig {
            path: database.to_owned(),
            ..DatabaseConfig::default()
        },
        resolved.db_cache_size_mb,
    )
    .await?;
    if fresh {
        sqlx::query(
            "INSERT INTO library(id, name, root, hash_files, hash_pages, analyze_dimensions)
             VALUES (?, 'Synthetic M2a', ?, 1, 1, 1)",
        )
        .bind(LIBRARY_ID)
        .bind(library_path)
        .execute(&pools.writer)
        .await?;
    } else {
        let root: String = sqlx::query_scalar("SELECT root FROM library WHERE id = ?")
            .bind(LIBRARY_ID)
            .fetch_one(&pools.reader)
            .await?;
        ensure!(
            root == library_path,
            "rescan needs the same synthetic library root"
        );
    }
    let jobs_at_start: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM job")
        .fetch_one(&pools.reader)
        .await?;
    ensure!(jobs_at_start == 0, "database already has jobs");

    let config = app_config.worker;
    let queue = JobQueue::new(pools.clone());
    let scanner = Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::new_random_node()),
        config.scan_io_permits,
        HeavyWorkGate::new(resolved.heavy_permits),
    );
    let mut counts = Counts::default();
    let scan_task_us = Arc::new(AtomicU64::new(0));
    let bg_hash_us = Arc::new(AtomicU64::new(0));
    let scan_fp_bytes = Arc::new(AtomicU64::new(0));
    let scan_full_bytes = Arc::new(AtomicU64::new(0));
    let bg_hash_bytes = Arc::new(AtomicU64::new(0));
    let mut ready_elapsed = None;
    let scan_started = Instant::now();
    queue.request_scan(LIBRARY_ID, false).await?;
    while queue
        .run_once(|claim| {
            counts.record(&claim.task);
            let is_scan = matches!(claim.task, Task::ScanLibrary { .. });
            let is_hash = matches!(claim.task, Task::HashBookFiles { .. });
            if is_hash && ready_elapsed.is_none() {
                ready_elapsed = Some(scan_started.elapsed());
            }
            let step_started = Instant::now();
            reset_read_counters();
            let scan_task_us = Arc::clone(&scan_task_us);
            let bg_hash_us = Arc::clone(&bg_hash_us);
            let scan_fp_bytes = Arc::clone(&scan_fp_bytes);
            let scan_full_bytes = Arc::clone(&scan_full_bytes);
            let bg_hash_bytes = Arc::clone(&bg_hash_bytes);
            let fut = scanner.execute(claim);
            async move {
                let res = fut.await;
                let (fp_bytes, full_bytes) = read_counters();
                let us = u64::try_from(step_started.elapsed().as_micros()).unwrap_or(u64::MAX);
                if is_scan {
                    scan_task_us.fetch_add(us, Ordering::Relaxed);
                    scan_fp_bytes.fetch_add(fp_bytes, Ordering::Relaxed);
                    scan_full_bytes.fetch_add(full_bytes, Ordering::Relaxed);
                } else if is_hash {
                    bg_hash_us.fetch_add(us, Ordering::Relaxed);
                    bg_hash_bytes.fetch_add(full_bytes, Ordering::Relaxed);
                }
                res
            }
        })
        .await?
    {}
    let scan_elapsed = scan_started.elapsed();
    let ready_elapsed = ready_elapsed.unwrap_or(scan_elapsed);
    let failures = queue.failures().await?;
    ensure!(failures.is_empty(), "scan task failures: {failures:?}");
    ensure!(counts.scan_library == 1, "expected one library scan task");
    if !fresh {
        ensure!(
            counts.analyze_book == 0,
            "unchanged rescan scheduled book analysis"
        );
    }

    let stats = verify(&pools, &manifest).await?;
    pools.close().await;
    println!(
        "phase={} scan_task_wall_ms={} ready_wall_ms={} bg_hash_wall_ms={} scan_wall_ms={} process_wall_ms={} peak_rss_kib={} scan_io_permits={} heavy_permits={}",
        phase.to_string_lossy(),
        scan_task_us.load(Ordering::Relaxed) / 1000,
        ready_elapsed.as_millis(),
        bg_hash_us.load(Ordering::Relaxed) / 1000,
        scan_elapsed.as_millis(),
        started.elapsed().as_millis(),
        linux_peak_rss_kib().map_or_else(|| "unavailable".into(), |rss| rss.to_string()),
        config.scan_io_permits,
        resolved.heavy_permits
    );
    println!(
        "scan_fingerprint_bytes={} scan_full_hash_bytes={} bg_hash_bytes={}",
        scan_fp_bytes.load(Ordering::Relaxed),
        scan_full_bytes.load(Ordering::Relaxed),
        bg_hash_bytes.load(Ordering::Relaxed)
    );
    println!(
        "books={} series={} pages={} ready={} page_hashes={} largest_archive_bytes={} jobs_left={}",
        manifest.book_count,
        manifest.series_count,
        manifest.page_count,
        stats.ready,
        stats.page_hashes,
        manifest.largest_archive_bytes,
        stats.jobs_left
    );
    println!(
        "tasks_scan={} tasks_analyze={} tasks_refresh_book={} tasks_refresh_series={} tasks_empty_trash={} tasks_hash_files={}",
        counts.scan_library,
        counts.analyze_book,
        counts.refresh_book,
        counts.refresh_series,
        counts.empty_trash,
        counts.hash_files
    );
    Ok(())
}

struct Verified {
    ready: i64,
    page_hashes: i64,
    jobs_left: i64,
}

async fn verify(pools: &DbPools, manifest: &Manifest) -> Result<Verified> {
    let (books, largest_archive_bytes, fingerprinted_books, hashed_books): (i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT COUNT(*), COALESCE(MAX(file_size), 0),
                    COALESCE(SUM(length(file_fingerprint) = 32 AND file_fingerprint_version = 'fp-v1'), 0),
                    COALESCE(SUM(length(file_hash) = 32), 0)
             FROM book WHERE library_id = ? AND deleted_at IS NULL",
        )
        .bind(LIBRARY_ID)
        .fetch_one(&pools.reader)
        .await?;
    let series: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM series WHERE library_id = ? AND deleted_at IS NULL",
    )
    .bind(LIBRARY_ID)
    .fetch_one(&pools.reader)
    .await?;
    let (ready, media_pages): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(m.page_count), 0)
         FROM media m JOIN book b ON b.id = m.book_id
         WHERE b.library_id = ? AND b.deleted_at IS NULL AND m.status = 'READY'",
    )
    .bind(LIBRARY_ID)
    .fetch_one(&pools.reader)
    .await?;
    let (pages, page_hashes, largest_page): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(p.hash_version = 'rr-v1' AND length(p.file_hash) = 32), 0),
                COALESCE(MAX(p.file_size), 0)
         FROM book_page p JOIN book b ON b.id = p.book_id
         WHERE b.library_id = ? AND b.deleted_at IS NULL",
    )
    .bind(LIBRARY_ID)
    .fetch_one(&pools.reader)
    .await?;

    ensure!(
        books == manifest.book_count
            && fingerprinted_books == books
            && hashed_books == books
            && ready == books,
        "expected {} ready, fingerprinted, hashed books; got total={books} ready={ready} fingerprinted={fingerprinted_books} hashed={hashed_books}",
        manifest.book_count
    );
    ensure!(
        series == manifest.series_count,
        "expected {} series, got {series}",
        manifest.series_count
    );
    ensure!(
        pages == manifest.page_count && media_pages == pages,
        "expected {} pages, got page rows={pages} media total={media_pages}",
        manifest.page_count
    );
    ensure!(
        page_hashes == books * 6,
        "expected {} rr-v1 hashes, got {page_hashes}",
        books * 6
    );
    ensure!(
        largest_archive_bytes == manifest.largest_archive_bytes,
        "largest archive byte count differs"
    );
    if let Some(expected) = manifest.largest_page_bytes {
        ensure!(
            largest_page == expected,
            "expected largest page {expected} bytes, got {largest_page}"
        );
    }
    let jobs_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM job")
        .fetch_one(&pools.reader)
        .await?;
    ensure!(jobs_left == 0, "{jobs_left} unfinished jobs");
    Ok(Verified {
        ready,
        page_hashes,
        jobs_left,
    })
}

fn linux_peak_rss_kib() -> Option<u64> {
    fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}
