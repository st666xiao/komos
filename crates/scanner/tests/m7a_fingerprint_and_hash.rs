use komga_archive::{FILE_FINGERPRINT_VERSION, read_counters, reset_read_counters};
use komga_core::{DatabaseConfig, HeavyWorkGate, TsidGenerator};
use komga_db::DbPools;
use komga_jobs::{BACKGROUND_PRIORITY, JobQueue, LOWEST_PRIORITY, Task};
use komga_scanner::Scanner;
use std::fs::{self, File, FileTimes};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::Mutex;

static COUNTER_SERIALIZE: Mutex<()> = Mutex::const_new(());

const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn write_stored_cbz(path: &Path, entries: &[(&str, &[u8])]) {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let size = data.len() as u32;
        let crc = crc32(data);

        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    fs::write(path, out).unwrap();
}

async fn open(path: &Path) -> DbPools {
    DbPools::connect(&DatabaseConfig {
        path: path.into(),
        ..Default::default()
    })
    .await
    .unwrap()
}

fn make_scanner(pools: &DbPools) -> Scanner {
    Scanner::new(
        pools.clone(),
        Arc::new(TsidGenerator::new_random_node()),
        2,
        HeavyWorkGate::new(2),
    )
}

async fn add_library(pools: &DbPools, id: &str, root: &Path, hash_files: bool) {
    sqlx::query("INSERT INTO library(id,name,root,hash_files,hash_pages) VALUES (?1,?1,?2,?3,0)")
        .bind(id)
        .bind(root.to_str().unwrap())
        .bind(hash_files)
        .execute(&pools.writer)
        .await
        .unwrap();
}

async fn drain(pools: &DbPools) {
    let queue = JobQueue::new(pools.clone());
    let scanner = make_scanner(pools);
    while queue
        .run_once(|claim| scanner.execute(claim))
        .await
        .unwrap()
    {}
    assert!(queue.failures().await.unwrap().is_empty());
}

#[tokio::test]
async fn scan_computes_only_fingerprints_and_enqueues_background_hash_job() {
    let _guard = COUNTER_SERIALIZE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    let series = root.join("Series");
    fs::create_dir_all(&series).unwrap();

    let mut big_payload = vec![0x41_u8; 2 * 1024 * 1024];
    big_payload[..PNG.len()].copy_from_slice(PNG);
    write_stored_cbz(&series.join("zip_book.cbz"), &[("01.png", &big_payload)]);
    fs::write(
        series.join("nonzip_book.cbr"),
        vec![0x7f_u8; 2 * 1024 * 1024],
    )
    .unwrap();

    let pools = open(&dir.path().join("db.sqlite")).await;
    add_library(&pools, "lib", &root, true).await;

    let queue = JobQueue::new(pools.clone());
    let scanner = make_scanner(&pools);
    queue.request_scan("lib", false).await.unwrap();

    reset_read_counters();
    assert!(
        queue
            .run_once(|claim| scanner.execute(claim))
            .await
            .unwrap()
    );
    let (fp_bytes, full_hash_bytes) = read_counters();
    assert_eq!(full_hash_bytes, 0, "scan should not read full files");
    assert!(
        fp_bytes > 0 && fp_bytes < 128 * 1024,
        "fingerprint read {fp_bytes} bytes, expected bounded reads"
    );

    let books: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT file_hash, file_fingerprint, file_fingerprint_version FROM book ORDER BY name",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(books.len(), 2);
    for (hash, fp, ver) in &books {
        assert_eq!(hash, "");
        assert_eq!(fp.len(), 32);
        assert_eq!(ver.as_deref(), Some(FILE_FINGERPRINT_VERSION));
    }

    let jobs = queue.list_active().await.unwrap();
    let hash_job = jobs
        .iter()
        .find(|job| {
            job.task
                == Task::HashBookFiles {
                    library_id: "lib".into(),
                }
        })
        .expect("HashBookFiles job should be enqueued after scan");
    assert_eq!(hash_job.priority, BACKGROUND_PRIORITY);
    assert!(hash_job.priority < LOWEST_PRIORITY);
}

#[tokio::test]
async fn move_and_rename_preserve_book_id_and_progress_without_full_hash() {
    let _guard = COUNTER_SERIALIZE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    fs::create_dir_all(root.join("OldSeries")).unwrap();

    let first = root.join("OldSeries/01.cbz");
    write_stored_cbz(&first, &[("01.png", PNG)]);
    let pools = open(&dir.path().join("db.sqlite")).await;
    add_library(&pools, "lib", &root, false).await;

    let queue = JobQueue::new(pools.clone());
    queue.request_scan("lib", false).await.unwrap();
    drain(&pools).await;

    let (book_id, series_id, file_hash, fp): (String, String, String, String) = sqlx::query_as(
        "SELECT id, series_id, file_hash, file_fingerprint FROM book WHERE deleted_at IS NULL",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!(file_hash, "");
    assert_eq!(fp.len(), 32);

    sqlx::query(
        "INSERT INTO \"user\"(id,email,password_hash) VALUES ('u','u@example.invalid','x')",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    sqlx::query("INSERT INTO read_progress(book_id,user_id,page,completed) VALUES (?1,'u',1,1)")
        .bind(&book_id)
        .execute(&pools.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_book_state(user_id,book_id,favorite) VALUES ('u',?1,1)")
        .bind(&book_id)
        .execute(&pools.writer)
        .await
        .unwrap();

    // Rename & move to a new series directory.
    fs::create_dir_all(root.join("NewSeries")).unwrap();
    fs::rename(&first, root.join("NewSeries/renamed.cbz")).unwrap();
    fs::remove_dir(root.join("OldSeries")).unwrap();

    queue.request_scan("lib", false).await.unwrap();
    drain(&pools).await;

    let (kept_book, kept_series, kept_path): (String, String, String) =
        sqlx::query_as("SELECT id, series_id, path FROM book WHERE deleted_at IS NULL")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(kept_book, book_id);
    assert_eq!(kept_series, series_id);
    assert!(kept_path.ends_with("NewSeries/renamed.cbz"));

    let (page, fav): (i64, bool) = sqlx::query_as(
        "SELECT p.page, s.favorite FROM read_progress p JOIN user_book_state s ON s.book_id=p.book_id WHERE p.book_id=?1",
    )
    .bind(&book_id)
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    assert_eq!((page, fav), (1, true));

    // Same fingerprint forced in DB but different file_size on disk must NOT match as same book.
    sqlx::query("UPDATE book SET file_size=file_size+100 WHERE id=?1")
        .bind(&book_id)
        .execute(&pools.writer)
        .await
        .unwrap();
    fs::rename(
        root.join("NewSeries/renamed.cbz"),
        root.join("NewSeries/different_size.cbz"),
    )
    .unwrap();
    queue.request_scan("lib", false).await.unwrap();
    drain(&pools).await;
    let active_id: String = sqlx::query_scalar("SELECT id FROM book WHERE deleted_at IS NULL")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert_ne!(active_id, book_id);
}

#[tokio::test]
async fn background_hash_runs_last_in_batches_and_discards_changed_files() {
    let _guard = COUNTER_SERIALIZE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    let series = root.join("Batch");
    fs::create_dir_all(&series).unwrap();
    for i in 0..20_u8 {
        let mut payload = PNG.to_vec();
        payload.push(i);
        write_stored_cbz(&series.join(format!("{i:02}.cbz")), &[("01.png", &payload)]);
    }

    let pools = open(&dir.path().join("db.sqlite")).await;
    add_library(&pools, "lib", &root, true).await;

    let queue = JobQueue::new(pools.clone());
    let scanner = make_scanner(&pools);
    queue.request_scan("lib", false).await.unwrap();

    // Run ScanLibrary, AnalyzeBook, RefreshSeries first; HashBookFiles must wait until last.
    let mut executed = Vec::new();
    let mut ran_first_hash_batch = false;
    while queue
        .run_once(|claim| {
            let task = claim.task.clone();
            executed.push((task, claim.priority));
            scanner.execute(claim)
        })
        .await
        .unwrap()
    {
        if matches!(
            executed.last().map(|(task, _)| task),
            Some(Task::HashBookFiles { .. })
        ) {
            ran_first_hash_batch = true;
            let hashed_so_far: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM book WHERE deleted_at IS NULL AND file_hash <> ''",
            )
            .fetch_one(&pools.reader)
            .await
            .unwrap();
            assert_eq!(hashed_so_far, 16, "first batch should process 16 books");
            break;
        }
    }
    assert!(ran_first_hash_batch);
    assert!(
        executed
            .iter()
            .take(executed.len() - 1)
            .all(|(task, prio)| !matches!(task, Task::HashBookFiles { .. })
                && *prio >= LOWEST_PRIORITY)
    );
    assert!(matches!(
        executed.last().unwrap().0,
        Task::HashBookFiles { .. }
    ));

    // Mutate one remaining unhashed file before the second batch runs -> result must be discarded.
    let unhashed_path: String = sqlx::query_scalar(
        "SELECT path FROM book WHERE deleted_at IS NULL AND file_hash = '' ORDER BY id LIMIT 1",
    )
    .fetch_one(&pools.reader)
    .await
    .unwrap();
    let new_mtime = SystemTime::now() + Duration::from_secs(10);
    fs::write(&unhashed_path, b"mutated-before-bg-hash").unwrap();
    File::open(&unhashed_path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(new_mtime))
        .unwrap();

    drain(&pools).await;

    let mutated_hash: String = sqlx::query_scalar("SELECT file_hash FROM book WHERE path = ?1")
        .bind(&unhashed_path)
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert_eq!(mutated_hash, "");

    let untouched: Vec<(String, String)> =
        sqlx::query_as("SELECT path, file_hash FROM book WHERE deleted_at IS NULL AND path <> ?1")
            .bind(&unhashed_path)
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    assert_eq!(untouched.len(), 19);
    for (path, hash) in untouched {
        assert_eq!(hash, komga_archive::hash_file(Path::new(&path)).unwrap());
    }
}

#[tokio::test]
async fn fingerprint_collision_computes_on_demand_full_hash_for_duplicates_and_moves() {
    let _guard = COUNTER_SERIALIZE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    let series = root.join("Collision");
    fs::create_dir_all(&series).unwrap();

    // 128 KiB non-ZIP files: same head/mid/tail 16 KiB, different unsampled gap at offset 20 KiB.
    let mut base = vec![0x55_u8; 128 * 1024];
    let mut fake_dup = base.clone();
    fake_dup[20 * 1024] ^= 0xaa;
    let mut unique = vec![0x66_u8; 128 * 1024];
    unique[0] = 0x77;

    fs::write(series.join("a1.cbr"), &base).unwrap();
    fs::write(series.join("a2.cbr"), &base).unwrap();
    fs::write(series.join("fake.cbr"), &fake_dup).unwrap();
    fs::write(series.join("unique.cbr"), &unique).unwrap();

    let pools = open(&dir.path().join("db.sqlite")).await;
    add_library(&pools, "lib", &root, true).await;

    let queue = JobQueue::new(pools.clone());
    let scanner = make_scanner(&pools);
    queue.request_scan("lib", false).await.unwrap();
    assert!(
        queue
            .run_once(|claim| scanner.execute(claim))
            .await
            .unwrap()
    );

    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, file_hash FROM book WHERE deleted_at IS NULL ORDER BY name")
            .fetch_all(&pools.reader)
            .await
            .unwrap();
    assert_eq!(rows.len(), 4);
    let map: std::collections::HashMap<_, _> = rows.into_iter().collect();
    assert_eq!(map["a1"].len(), 32);
    assert_eq!(map["a1"], map["a2"]);
    assert_eq!(map["fake"].len(), 32);
    assert_ne!(map["a1"], map["fake"]);
    assert_eq!(map["unique"], "");

    // Drain remaining background jobs so `a1` has full hash, then test move false-collision rejection.
    drain(&pools).await;
    let a1_id: String = sqlx::query_scalar("SELECT id FROM book WHERE name='a1'")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    fs::remove_file(series.join("a1.cbr")).unwrap();
    base[20 * 1024] ^= 0x3c;
    fs::write(series.join("impostor.cbr"), &base).unwrap();

    queue.request_scan("lib", false).await.unwrap();
    drain(&pools).await;

    let a1_deleted: bool =
        sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM book WHERE id=?1")
            .bind(&a1_id)
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    let impostor_id: String = sqlx::query_scalar("SELECT id FROM book WHERE name='impostor'")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert!(a1_deleted);
    assert_ne!(impostor_id, a1_id);
}
