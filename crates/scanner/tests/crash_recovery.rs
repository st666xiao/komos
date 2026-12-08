use komga_core::{DatabaseConfig, HeavyWorkGate, TsidGenerator};
use komga_db::DbPools;
use komga_jobs::{JobQueue, Task};
use komga_scanner::Scanner;
use std::fs;
use std::future::pending;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{sleep, timeout};

const WORKER_MODE: &str = "KOMGA_M2A_CRASH_WORKER_MODE";
const WORKER_DB: &str = "KOMGA_M2A_CRASH_WORKER_DB";
const WORKER_MARKER: &str = "KOMGA_M2A_CRASH_WORKER_MARKER";
const LEASE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(20);
const DEADLINE: Duration = Duration::from_secs(20);

#[tokio::test]
async fn process_kill_replays_scan_and_analysis_to_the_same_catalog() {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let root = prepare_library(scratch.path());
    let baseline_db = scratch.path().join("baseline.sqlite");
    let baseline = create_catalog(&baseline_db, &root).await;
    assert!(
        wait_for_exit(&mut spawn_worker(&baseline_db, "uninterrupted", None))
            .await
            .success()
    );
    assert!(jobs(&baseline).await.is_empty());
    let expected = snapshot(&baseline).await;
    assert_eq!(expected.len(), 9);

    for (mode, kind, ready_count) in [
        ("scan-commit", "scan_library", 0),
        ("analysis-commit", "analyze_book", 1),
    ] {
        let db = scratch.path().join(format!("{mode}.sqlite"));
        let marker = scratch.path().join(format!("{mode}.marker"));
        let pools = create_catalog(&db, &root).await;
        let mut worker = spawn_worker(&db, mode, Some(&marker));
        wait_for_marker(&mut worker, &marker).await;

        let state: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*), SUM(status='READY'), SUM(status='UNKNOWN') FROM media",
        )
        .fetch_one(&pools.reader)
        .await
        .unwrap();
        assert_eq!(state, (3, ready_count, 3 - ready_count), "{mode}");
        let leased: (String, i64) = sqlx::query_as(
            "SELECT kind, attempts FROM job
             WHERE owner IS NOT NULL AND lease_until_ms > CAST(unixepoch('subsec') * 1000 AS INTEGER)",
        )
        .fetch_one(&pools.reader)
        .await
        .unwrap();
        assert_eq!(leased, (kind.to_owned(), 1), "{mode}");
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM book ORDER BY path")
            .fetch_all(&pools.reader)
            .await
            .unwrap();

        worker.0.kill().unwrap();
        let killed = wait_for_exit(&mut worker).await;
        assert!(!killed.success(), "{mode}");
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(killed.signal(), Some(9), "{mode}");
        }

        let mut restarted = spawn_worker(&db, "drain", None);
        assert!(wait_for_exit(&mut restarted).await.success(), "{mode}");
        assert!(jobs(&pools).await.is_empty(), "{mode}");
        let after: Vec<(String, i64)> =
            sqlx::query_as("SELECT id, archive_revision FROM book ORDER BY path")
                .fetch_all(&pools.reader)
                .await
                .unwrap();
        assert_eq!(
            after,
            ids.into_iter().map(|id| (id, 1)).collect::<Vec<_>>(),
            "{mode}"
        );
        assert_eq!(snapshot(&pools).await, expected, "{mode}");
        pools.close().await;
    }
    baseline.close().await;
}

#[tokio::test]
async fn worker_subprocess() {
    let Ok(mode) = std::env::var(WORKER_MODE) else {
        return;
    };
    let db = PathBuf::from(std::env::var_os(WORKER_DB).unwrap());
    let marker = std::env::var_os(WORKER_MARKER).map(PathBuf::from);
    let pools = connect(&db).await;
    let queue = JobQueue::with_lease_duration(pools.clone(), LEASE);
    let scanner = Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::default()),
        1,
        HeavyWorkGate::new(1),
    );
    loop {
        let ran = queue
            .run_once(|claim| async {
                let pause = matches!(
                    (mode.as_str(), &claim.task),
                    ("scan-commit", Task::ScanLibrary { .. })
                        | ("analysis-commit", Task::AnalyzeBook { .. })
                );
                scanner.execute(claim).await?;
                if pause {
                    // The handler committed its SQLite transaction. The queue
                    // owns the claim until the callback returns.
                    fs::write(marker.as_ref().unwrap(), &mode)?;
                    pending::<()>().await;
                }
                Ok(())
            })
            .await
            .unwrap();
        assert!(queue.failures().await.unwrap().is_empty());
        if !ran {
            if jobs(&pools).await.is_empty() {
                break;
            }
            sleep(POLL).await;
        }
    }
    pools.close().await;
}

fn prepare_library(scratch: &Path) -> PathBuf {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    let fixtures = scratch.join("generated");
    let generated = Command::new("python3")
        .arg(scripts.join("generate.py"))
        .arg(&fixtures)
        .output()
        .unwrap();
    assert!(generated.status.success(), "{generated:?}");
    let generated_root = fixtures.join("root");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            generated_root.join("Series_Locked"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
    let root = scratch.join("library");
    let series = root.join("Series");
    fs::create_dir_all(&series).unwrap();
    for (name, source) in [
        ("1.cbz", "Series_Complete/Complete.cbz"),
        ("2.cbz", "Series_Partial/Partial.cbz"),
        ("3.cbz", "Series_CoverWebP/Book.cbz"),
        ("cover.webp", "Series_CoverWebP/cover.webp"),
    ] {
        fs::copy(generated_root.join(source), series.join(name)).unwrap();
    }
    root
}

async fn connect(db: &Path) -> DbPools {
    DbPools::connect(&DatabaseConfig {
        path: db.to_path_buf(),
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn create_catalog(db: &Path, root: &Path) -> DbPools {
    let pools = connect(db).await;
    sqlx::query("INSERT INTO library(id,name,root,hash_pages) VALUES ('fixture','Fixture',?,1)")
        .bind(root.to_str().unwrap())
        .execute(&pools.writer)
        .await
        .unwrap();
    JobQueue::new(pools.clone())
        .request_scan("fixture", false)
        .await
        .unwrap();
    pools
}

struct RunningWorker(Child);

impl Drop for RunningWorker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_worker(db: &Path, mode: &str, marker: Option<&Path>) -> RunningWorker {
    let mut worker = Command::new(std::env::current_exe().unwrap());
    worker
        .args(["--exact", "worker_subprocess", "--nocapture"])
        .env(WORKER_MODE, mode)
        .env(WORKER_DB, db)
        .stdout(Stdio::null());
    if let Some(marker) = marker {
        worker.env(WORKER_MARKER, marker);
    }
    RunningWorker(worker.spawn().unwrap())
}

async fn wait_for_marker(worker: &mut RunningWorker, marker: &Path) {
    timeout(DEADLINE, async {
        while !marker.is_file() {
            let finished = worker.0.try_wait().unwrap();
            assert!(
                finished.is_none(),
                "worker exited before marker: {finished:?}"
            );
            sleep(POLL).await;
        }
    })
    .await
    .expect("worker did not reach a commit boundary");
}

async fn wait_for_exit(worker: &mut RunningWorker) -> ExitStatus {
    timeout(DEADLINE, async {
        loop {
            if let Some(status) = worker.0.try_wait().unwrap() {
                return status;
            }
            sleep(POLL).await;
        }
    })
    .await
    .expect("worker process did not exit")
}

async fn jobs(pools: &DbPools) -> Vec<String> {
    sqlx::query_scalar("SELECT key FROM job ORDER BY key")
        .fetch_all(&pools.reader)
        .await
        .unwrap()
}

async fn snapshot(pools: &DbPools) -> Vec<String> {
    // Use path-based relationships so independently generated TSIDs and
    // wall-clock audit timestamps can differ between the two catalogs.
    sqlx::query_scalar(
        "SELECT row FROM (
            SELECT 0 AS section, s.path AS path, 0 AS ord, json_array(
                s.path,s.name,s.book_count,s.oneshot,s.deleted_at,
                m.title,m.title_sort,m.summary,m.total_book_count,
                a.path,a.file_size,a.media_type,ag.summary,ag.summary_number,
                ag.release_date,ag.authors_json,ag.notable_entities_json,ag.tags_json) AS row
            FROM series s JOIN series_metadata m ON m.series_id=s.id
                LEFT JOIN series_artwork a ON a.series_id=s.id
                LEFT JOIN series_book_metadata_aggregation ag ON ag.series_id=s.id
            UNION ALL
            SELECT 1, b.path, 0, json_array(
                b.path,s.path,b.name,b.number,b.archive_revision,b.file_hash,b.file_size,b.deleted_at,
                m.status,m.media_type,m.page_count,m.comment,
                bm.title,bm.summary,bm.number,bm.number_sort,bm.release_date,bm.isbn)
            FROM book b JOIN series s ON s.id=b.series_id
                JOIN media m ON m.book_id=b.id JOIN book_metadata bm ON bm.book_id=b.id
            UNION ALL
            SELECT 2, b.path, p.page_number, json_array(
                b.path,p.page_number,p.file_name,p.file_size,p.media_type,p.width,p.height,
                p.file_hash,p.hash_version,p.archive_entry_index,hex(p.archive_raw_name))
            FROM book_page p JOIN book b ON b.id=p.book_id
        ) ORDER BY section,path,ord",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap()
}
