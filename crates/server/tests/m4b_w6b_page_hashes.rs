use axum::{Router, body::Body, http::Request, response::Response};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_jobs::{DEFAULT_PRIORITY, Task};
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tower::ServiceExt;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const KEY: &str = "w6b-fixture-key";
const ROUTE: &str = "/api/v1/page-hashes";
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

struct Fixture {
    _temp: tempfile::TempDir,
    state: AppState,
    app: Router,
    path: PathBuf,
    book: String,
    hash: String,
}

impl Fixture {
    async fn new(global: bool, library: bool, ext: &str, payload_mib: u64) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let shelf = temp.path().join("shelf");
        fs::create_dir_all(shelf.join("Series")).unwrap();
        let path = shelf.join("Series").join(format!("book.{ext}"));
        if ext == "cbr" {
            assert!(
                std::process::Command::new("python3")
                    .arg(
                        Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../tests/fixtures/gen_rar.py")
                    )
                    .arg(&path)
                    .args(["--version", "4"])
                    .status()
                    .unwrap()
                    .success()
            );
        } else {
            archive(&path, payload_mib);
        }
        let mut config: AppConfig = serde_json::from_value(json!({
            "storage": {"allow_file_writes": global},
            "database": {"path": temp.path().join("test.sqlite")}
        }))
        .unwrap();
        config.storage.cache_dir = temp.path().join("cache");
        let state = AppState::new(
            config.clone(),
            DbPools::connect(&config.database).await.unwrap(),
        );
        state
            .auth_repo
            .create_user(
                "admin",
                "admin@example.invalid",
                "unused",
                &[Role::Admin, Role::PageStreaming],
                true,
            )
            .await
            .unwrap();
        state
            .auth_repo
            .insert_api_key("key", "admin", &sha512_hex(KEY), "fixture")
            .await
            .unwrap();
        sqlx::query("INSERT INTO library(id,name,root,hash_pages,allow_file_writes) VALUES ('lib','shelf',?,1,?)")
            .bind(shelf.to_str().unwrap()).bind(library)
            .execute(&state.pools.writer).await.unwrap();
        state.jobs.request_scan("lib", false).await.unwrap();
        drain(&state).await;
        let (book, hash) = sqlx::query_as(
            "SELECT b.id,p.file_hash FROM book b JOIN book_page p ON p.book_id=b.id AND p.page_number=1",
        )
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
        let app = build_app_router(state.clone());
        Self {
            _temp: temp,
            state,
            app,
            path,
            book,
            hash,
        }
    }

    async fn request(&self, method: &str, path: &str, body: Value) -> Response {
        self.app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("X-API-Key", KEY)
                    .header("Content-Type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn mark(&self, action: &str, size: i64) {
        assert_eq!(
            self.request(
                "PUT",
                ROUTE,
                json!({"hash":self.hash,"size":size,"action":action})
            )
            .await
            .status(),
            202
        );
    }

    async fn matches(&self) -> Vec<Value> {
        let list = body(
            self.request(
                "GET",
                &format!("{ROUTE}/{}?sort=pageNumber", self.hash),
                Value::Null,
            )
            .await,
        )
        .await;
        list["content"].as_array().unwrap().clone()
    }

    async fn delete_all(&self) -> u16 {
        self.request(
            "POST",
            &format!("{ROUTE}/{}/delete-all", self.hash),
            Value::Null,
        )
        .await
        .status()
        .as_u16()
    }

    async fn analyze(&self) {
        self.state
            .jobs
            .enqueue(
                &Task::ReanalyzeBook {
                    book_id: self.book.clone(),
                },
                DEFAULT_PRIORITY,
            )
            .await
            .unwrap();
        drain(&self.state).await;
    }
}

async fn body(response: Response) -> Value {
    assert_eq!(response.status(), 200);
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

async fn drain(state: &AppState) {
    for _ in 0..20 {
        if !state
            .jobs
            .run_once(|claim| state.execute_job(claim))
            .await
            .unwrap()
        {
            return;
        }
    }
    panic!("fixture queue did not drain");
}

fn archive(path: &Path, payload_mib: u64) {
    let mut zip = ZipWriter::new(Sparse(File::create(path).unwrap()));
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.add_directory("folder/", stored).unwrap();
    for name in ["folder/02.png", "folder/01.png", "folder/03.png"] {
        zip.start_file(name, deflated).unwrap();
        zip.write_all(PNG).unwrap();
        if name.ends_with("03.png") {
            zip.write_all(b"distinct page bytes").unwrap();
        }
    }
    zip.start_file("notes.txt", deflated).unwrap();
    zip.write_all(b"keep exactly as stored").unwrap();
    if payload_mib > 0 {
        zip.start_file("payload.dat", stored.large_file(payload_mib >= 4096))
            .unwrap();
        io::copy(&mut io::repeat(0).take(payload_mib * 1024 * 1024), &mut zip).unwrap();
        zip.start_file("after.dat", stored).unwrap();
        zip.write_all(b"after").unwrap();
    }
    zip.finish().unwrap();
}

struct Sparse(File);

impl Seek for Sparse {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

impl Write for Sparse {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() >= 4096 && bytes.iter().all(|&byte| byte == 0) {
            self.0.seek(SeekFrom::Current(bytes.len() as i64))?;
            Ok(bytes.len())
        } else {
            self.0.write(bytes)
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn raw_entry(path: &Path, name: &str) -> Vec<u8> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path).unwrap())).unwrap();
    let index = zip.index_for_name(name).unwrap();
    let mut data = Vec::new();
    zip.by_index_raw(index)
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    data
}

#[tokio::test]
async fn known_unknown_and_matches_use_active_libraries() {
    let f = Fixture::new(false, false, "cbz", 0).await;
    assert_eq!(f.hash.len(), 32);
    assert_eq!(
        f.matches()
            .await
            .iter()
            .map(|p| p["pageNumber"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );
    let unknown = body(
        f.request("GET", &format!("{ROUTE}/unknown"), Value::Null)
            .await,
    )
    .await;
    assert_eq!(unknown["content"][0]["matchCount"], 2);
    f.mark("DELETE_MANUAL", 123).await;
    f.mark("IGNORE", 999).await;
    let known = body(
        f.request("GET", &format!("{ROUTE}?action=IGNORE"), Value::Null)
            .await,
    )
    .await;
    assert_eq!(known["content"][0]["size"], 123);
    assert_eq!(known["content"][0]["action"], "IGNORE");
    assert_eq!(known["content"][0]["matchCount"], 2);
    let unknown = body(
        f.request("GET", &format!("{ROUTE}/unknown"), Value::Null)
            .await,
    )
    .await;
    assert_eq!(unknown["totalElements"], 0);
    sqlx::query("UPDATE library SET hash_pages=0")
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    assert!(f.matches().await.is_empty());
    let known = body(f.request("GET", ROUTE, Value::Null).await).await;
    assert_eq!(known["content"][0]["matchCount"], 0);
    sqlx::query("UPDATE book_page SET file_hash='',hash_version=NULL")
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    assert_eq!(
        f.request("PUT", "/api/v1/libraries/lib", json!({"hashPages":true}))
            .await
            .status(),
        204
    );
    drain(&f.state).await;
    assert_eq!(f.matches().await.len(), 2);
}

#[tokio::test]
async fn deletes_only_with_both_switches_and_keeps_the_book_readable() {
    for (global, library) in [(false, false), (false, true), (true, false), (true, true)] {
        let f = Fixture::new(global, library, "cbz", 0).await;
        sqlx::query(
            "INSERT INTO read_progress(book_id,user_id,page,completed) VALUES (?,'admin',3,1)",
        )
        .bind(&f.book)
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
        f.state
            .auth_repo
            .create_user("reader", "reader@example.invalid", "unused", &[], true)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO read_progress(book_id,user_id,page,completed) VALUES (?,'reader',3,0)",
        )
        .bind(&f.book)
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
        let before = fs::read(&f.path).unwrap();
        let raw = raw_entry(&f.path, "notes.txt");
        let status = f.delete_all().await;
        if !(global && library) {
            assert_eq!(status, 403);
            assert_eq!(fs::read(&f.path).unwrap(), before);
            continue;
        }
        assert_eq!(status, 202);
        assert_ne!(fs::read(&f.path).unwrap(), before);
        assert_eq!(raw_entry(&f.path, "notes.txt"), raw);
        let mut zip = ZipArchive::new(File::open(&f.path).unwrap()).unwrap();
        let names = (0..zip.len())
            .map(|i| zip.by_index_raw(i).unwrap().name().unwrap().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, ["folder/", "folder/03.png", "notes.txt"]);
        let response = f
            .request(
                "GET",
                &format!("/api/v1/books/{}/pages/1", f.book),
                Value::Null,
            )
            .await;
        assert_eq!(response.status(), 200);
        assert!(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .starts_with(PNG)
        );
        let (page, count, hash, size): (i64, i64, String, i64) = sqlx::query_as(
            "SELECT r.page,m.page_count,b.file_hash,b.file_size FROM book b JOIN media m ON m.book_id=b.id
             JOIN read_progress r ON r.book_id=b.id WHERE b.id=? AND r.user_id='admin'",
        ).bind(&f.book).fetch_one(&f.state.pools.reader).await.unwrap();
        assert_eq!((page, count), (1, 1));
        let unfinished: (i64, bool) = sqlx::query_as(
            "SELECT page,completed FROM read_progress WHERE book_id=? AND user_id='reader'",
        )
        .bind(&f.book)
        .fetch_one(&f.state.pools.reader)
        .await
        .unwrap();
        assert_eq!(unfinished, (1, false));

        assert_eq!(hash, komga_archive::hash_file(&f.path).unwrap());
        assert_eq!(size, fs::metadata(&f.path).unwrap().len() as i64);
    }
}

#[tokio::test]
async fn rar_conversion_respects_switches_and_keeps_book_id() {
    for (global, library) in [(false, false), (false, true), (true, false), (true, true)] {
        let f = Fixture::new(global, library, "cbr", 0).await;
        let original = fs::read(&f.path).unwrap();
        assert_eq!(
            f.request("PUT", "/api/v1/libraries/lib", json!({"convertToCbz":true}))
                .await
                .status(),
            204
        );
        drain(&f.state).await;
        let target = f.path.with_extension("cbz");
        if global && library {
            assert!(!f.path.exists());
            let actual: (String, String, i64) = sqlx::query_as(
                "SELECT b.path,m.media_type,m.page_count FROM book b JOIN media m ON m.book_id=b.id WHERE b.id=?",
            ).bind(&f.book).fetch_one(&f.state.pools.reader).await.unwrap();
            assert_eq!(
                actual,
                (
                    target.to_str().unwrap().to_owned(),
                    "application/zip".into(),
                    2
                )
            );
            let mut zip = ZipArchive::new(File::open(target).unwrap()).unwrap();
            assert_eq!(
                zip.by_index(0).unwrap().compression(),
                CompressionMethod::Deflated
            );
        } else {
            assert_eq!(fs::read(&f.path).unwrap(), original);
            assert!(!target.exists());
        }
    }
}

#[tokio::test]
async fn failed_rar_conversion_leaves_files_untouched() {
    let f = Fixture::new(true, true, "cbr", 0).await;
    let original = fs::read(&f.path).unwrap();
    let target = f.path.with_extension("cbz");
    fs::write(&target, b"collision").unwrap();
    sqlx::query("UPDATE library SET convert_to_cbz=1")
        .execute(&f.state.pools.writer)
        .await
        .unwrap();
    f.analyze().await;
    assert_eq!(fs::read(&f.path).unwrap(), original);
    assert_eq!(fs::read(&target).unwrap(), b"collision");
    assert_eq!(fs::read_dir(f.path.parent().unwrap()).unwrap().count(), 2);
}

#[tokio::test]
async fn converted_file_is_rolled_back_if_catalog_update_fails() {
    let f = Fixture::new(true, true, "cbr", 0).await;
    let original = fs::read(&f.path).unwrap();
    sqlx::raw_sql(
        "UPDATE library SET convert_to_cbz=1;
         CREATE TRIGGER reject_conversion BEFORE UPDATE OF path ON book
         WHEN NEW.path LIKE '%.cbz' BEGIN SELECT RAISE(ABORT,'fixture catalog failure'); END;",
    )
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    f.analyze().await;
    let error: String = sqlx::query_scalar("SELECT last_error FROM job WHERE kind='analyze_book'")
        .fetch_one(&f.state.pools.writer)
        .await
        .unwrap();
    assert!(error.contains("fixture catalog failure"), "{error}");
    assert_eq!(fs::read(&f.path).unwrap(), original);
    assert!(!f.path.with_extension("cbz").exists());
    assert_eq!(fs::read_dir(f.path.parent().unwrap()).unwrap().count(), 1);
}

#[tokio::test]
async fn delete_all_skips_rar_and_deletes_zip_matches() {
    let f = Fixture::new(true, true, "cbz", 0).await;
    let rar = f.path.with_file_name("rar.cbr");
    assert!(
        std::process::Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen_rar.py"))
            .arg(&rar)
            .args(["--version", "4"])
            .status()
            .unwrap()
            .success()
    );
    f.state.jobs.request_scan("lib", false).await.unwrap();
    drain(&f.state).await;
    // Share a hash between one RAR and two ZIP pages.
    sqlx::query("UPDATE book_page SET file_hash=? WHERE page_number=1 AND book_id IN (SELECT id FROM book WHERE path=?)")
        .bind(&f.hash).bind(rar.to_str().unwrap()).execute(&f.state.pools.writer).await.unwrap();
    let original = fs::read(&rar).unwrap();
    let matches = f.matches().await;
    assert_eq!(matches.len(), 3);
    let rar_match = matches
        .iter()
        .find(|row| row["fileName"] == "2.png")
        .unwrap()
        .clone();
    assert_eq!(
        f.request(
            "POST",
            &format!("{ROUTE}/{}/delete-match", f.hash),
            rar_match
        )
        .await
        .status(),
        202
    );
    assert_eq!(f.delete_all().await, 202);
    assert_eq!(fs::read(&rar).unwrap(), original);
    assert_eq!(f.matches().await.len(), 1);
}

#[tokio::test]
async fn staged_archive_is_rolled_back_when_catalog_write_fails() {
    let f = Fixture::new(true, true, "cbz", 0).await;
    let before = fs::read(&f.path).unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_w6b BEFORE INSERT ON historical_event
         WHEN NEW.type='DuplicatePageDeleted' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END",
    )
    .execute(&f.state.pools.writer)
    .await
    .unwrap();
    assert_eq!(f.delete_all().await, 500);
    assert_eq!(fs::read(&f.path).unwrap(), before);
    assert_eq!(f.path.parent().unwrap().read_dir().unwrap().count(), 1);
    assert_eq!(f.matches().await.len(), 2);
}

#[tokio::test]
async fn auto_delete_checks_writes_and_counts_known_hash_per_book() {
    for enabled in [false, true] {
        let f = Fixture::new(true, enabled, "cbz", 0).await;
        f.mark("DELETE_AUTO", 64).await;
        let before = fs::read(&f.path).unwrap();
        f.analyze().await;
        let known = body(f.request("GET", ROUTE, Value::Null).await).await;
        assert_eq!(
            known["content"][0]["deleteCount"],
            if enabled { 1 } else { 0 }
        );

        let events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM historical_event WHERE type='DuplicatePageDeleted'",
        )
        .fetch_one(&f.state.pools.reader)
        .await
        .unwrap();
        assert_eq!(events, if enabled { 2 } else { 0 });
        assert_eq!(f.matches().await.len(), if enabled { 0 } else { 2 });
        assert_eq!(fs::read(&f.path).unwrap() != before, enabled);
    }
}

#[tokio::test]
async fn extension_repair_checks_writes_and_target_conflicts() {
    for (enabled, conflict) in [(false, false), (true, true), (true, false)] {
        let f = Fixture::new(true, enabled, "zip", 0).await;
        let corrected = f.path.with_extension("cbz");
        if conflict {
            fs::write(&corrected, b"existing target").unwrap();
        }
        let before = fs::read(&f.path).unwrap();
        sqlx::query("UPDATE library SET repair_extensions=1")
            .execute(&f.state.pools.writer)
            .await
            .unwrap();
        f.analyze().await;
        let stored: String = sqlx::query_scalar("SELECT path FROM book WHERE id=?")
            .bind(&f.book)
            .fetch_one(&f.state.pools.reader)
            .await
            .unwrap();
        if enabled && !conflict {
            assert!(!f.path.exists());
            assert_eq!(stored, corrected.to_str().unwrap());
            assert_eq!(fs::read(corrected).unwrap(), before);
        } else {
            assert_eq!(stored, f.path.to_str().unwrap());
            assert_eq!(fs::read(f.path).unwrap(), before);
            if conflict {
                assert_eq!(fs::read(corrected).unwrap(), b"existing target");
            }
        }
    }
}

#[tokio::test]
async fn delete_streams_large_sparse_cbz_and_keeps_zip64_payload() {
    let mib = std::env::var("KOMGA_W6B_ZIP_TEST_MIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let f = Fixture::new(true, true, "cbz", mib).await;
    assert_eq!(f.delete_all().await, 202);
    let mut archive = ZipArchive::new(File::open(&f.path).unwrap()).unwrap();
    let mut after = Vec::new();
    archive
        .by_name("after.dat")
        .unwrap()
        .read_to_end(&mut after)
        .unwrap();
    assert_eq!(after, b"after");
    let mut payload = archive.by_name("payload.dat").unwrap();
    assert_eq!(payload.size(), mib * 1024 * 1024);
    assert_eq!(payload.compression(), CompressionMethod::Stored);
    assert_eq!(
        io::copy(&mut payload, &mut io::sink()).unwrap(),
        mib * 1024 * 1024
    );
}

#[tokio::test]
async fn offline_import_preserves_legacy_known_hashes_and_thumbnails() {
    use komga_importer::{ImportOptions, import};
    use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source.sqlite");
    let mut legacy = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("m4a_legacy_schema.sql"))
        .execute(&mut legacy)
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE PAGE_HASH(HASH TEXT PRIMARY KEY,SIZE INTEGER,ACTION TEXT,DELETE_COUNT INTEGER,
         CREATED_DATE TEXT,LAST_MODIFIED_DATE TEXT);
         CREATE TABLE PAGE_HASH_THUMBNAIL(HASH TEXT PRIMARY KEY,THUMBNAIL BLOB);
         INSERT INTO PAGE_HASH VALUES ('Ab01legacy',123,'DELETE_MANUAL',4,'2026-01-02 03:04:05','2026-02-03 04:05:06');
         INSERT INTO PAGE_HASH_THUMBNAIL VALUES ('Ab01legacy',x'ffd8ffd9');",
    ).execute(&mut legacy).await.unwrap();
    legacy.close().await.unwrap();

    let target = tmp.path().join("target.sqlite");
    let options = || ImportOptions {
        data_dir: tmp.path().join("data"),
        source: source.clone(),
        target: target.clone(),
        path_rewrite: None,
        owner_id: None,
    };
    let before = fs::read(&source).unwrap();
    assert!(!import(options()).await.unwrap().already_imported);
    let mut config = AppConfig::default();
    config.database.path = target.clone();
    let pools = DbPools::connect(&config.database).await.unwrap();
    let row: (String, i64, String, i64, String, Vec<u8>) =
        sqlx::query_as("SELECT hash,size,action,delete_count,algorithm,thumbnail FROM page_hash")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            "Ab01legacy".into(),
            123,
            "DELETE_MANUAL".into(),
            4,
            "komga-legacy".into(),
            vec![255, 216, 255, 217]
        )
    );
    let dates: (String, String) =
        sqlx::query_as("SELECT datetime(created_at),datetime(updated_at) FROM page_hash")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(
        dates,
        ("2026-01-02 03:04:05".into(), "2026-02-03 04:05:06".into())
    );
    sqlx::query("UPDATE page_hash SET action='IGNORE'")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert!(import(options()).await.unwrap().already_imported);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT action FROM page_hash")
            .fetch_one(&pools.reader)
            .await
            .unwrap(),
        "IGNORE"
    );
    assert_eq!(fs::read(source).unwrap(), before);
}
