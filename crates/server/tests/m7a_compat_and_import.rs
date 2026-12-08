use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use komga_archive::{FILE_FINGERPRINT_VERSION, fingerprint_file, hash_file};
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_imaging::FileStamp;
use komga_importer::{ImportOptions, import};
use komga_jobs::{BACKGROUND_PRIORITY, Task};
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use std::fs;
use std::io::Write;
use std::path::Path;
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ADMIN_KEY: &str = "m7a-admin-key";
const KOBO_KEY: &str = "m7a-kobo-key";
const TS: &str = "2026-01-02 03:04:05.000";

const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn write_cbz(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, data) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

async fn api(
    app: &Router,
    method: Method,
    path: &str,
    key: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("X-API-Key", key);
    let payload = if let Some(body) = body {
        req = req.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(req.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, json)
}

async fn setup_server(dir: &Path, allow_writes: bool) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "storage": {"allow_file_writes": allow_writes},
        "database": {"path": dir.join("app.sqlite")}
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    state
        .auth_repo
        .create_user(
            "admin",
            "admin@example.invalid",
            "unused",
            &[
                Role::Admin,
                Role::PageStreaming,
                Role::KoboSync,
                Role::KoreaderSync,
                Role::FileDownload,
            ],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("admin-key", "admin", &sha512_hex(ADMIN_KEY), "admin")
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("kobo-key", "admin", &sha512_hex(KOBO_KEY), "kobo")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

#[tokio::test]
async fn legacy_import_preserves_file_hash_computes_fingerprint_and_supports_move() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy.sqlite");
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&source)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("m4a_legacy_schema.sql"))
        .execute(&mut db)
        .await
        .unwrap();

    let shelf = dir.path().join("shelf");
    let series = shelf.join("Series");
    fs::create_dir_all(&series).unwrap();
    let archive = series.join("legacy.cbz");
    write_cbz(&archive, &[("01.png", PNG), ("02.png", PNG)]);
    let expected_hash = hash_file(&archive).unwrap();
    let expected_fp = fingerprint_file(&archive).unwrap().digest;
    let stamp = FileStamp::observed(&fs::metadata(&archive).unwrap()).unwrap();
    let mut modified = chrono::DateTime::from_timestamp_millis(stamp.modified_ms)
        .unwrap()
        .with_timezone(&chrono::FixedOffset::east_opt(10 * 3600).unwrap())
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, false);
    // The scanner truncates extra precision while SQLite strftime rounds it.
    modified.insert(modified.len() - "+10:00".len(), '9');
    let changed = series.join("changed.cbz");
    write_cbz(&changed, &[("fresh.png", PNG)]);
    let changed_stamp = FileStamp::observed(&fs::metadata(&changed).unwrap()).unwrap();
    let legacy_modified =
        chrono::DateTime::from_timestamp_millis(changed_stamp.modified_ms - 1_000)
            .unwrap()
            .to_rfc3339();

    sqlx::query("INSERT INTO LIBRARY(ID,NAME,ROOT,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('l','Library','file:/old',?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO SERIES(ID,NAME,URL,LIBRARY_ID,BOOK_COUNT,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('s','Series','file:/old/Series','l',2,?1,?2,?2)")
        .bind(&modified).bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO BOOK(ID,NAME,URL,LIBRARY_ID,SERIES_ID,NUMBER,FILE_SIZE,FILE_HASH,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('b','legacy','file:/old/Series/legacy.cbz','l','s',1,?1,?2,?3,?4,?4)")
        .bind(stamp.size as i64).bind(&expected_hash).bind(&modified).bind(TS)
        .execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO MEDIA(BOOK_ID,MEDIA_TYPE,STATUS,PAGE_COUNT,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('b','application/zip','READY',2,?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO MEDIA_PAGE(BOOK_ID,NUMBER,FILE_NAME,MEDIA_TYPE,FILE_SIZE) VALUES ('b',0,'01.png','image/png',?1),('b',1,'02.png','image/png',?1)")
        .bind(PNG.len() as i64).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO BOOK(ID,NAME,URL,LIBRARY_ID,SERIES_ID,NUMBER,FILE_SIZE,FILE_HASH,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('changed','changed','file:/old/Series/changed.cbz','l','s',2,?1,'',?2,?3,?3)")
        .bind(changed_stamp.size as i64).bind(&legacy_modified).bind(TS)
        .execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO MEDIA(BOOK_ID,MEDIA_TYPE,STATUS,PAGE_COUNT,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('changed','application/zip','READY',1,?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO MEDIA_PAGE(BOOK_ID,NUMBER,FILE_NAME,MEDIA_TYPE,FILE_SIZE) VALUES ('changed',0,'stale.png','image/png',?1)")
        .bind(PNG.len() as i64).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO USER(ID,EMAIL,PASSWORD,CREATED_DATE,LAST_MODIFIED_DATE) VALUES ('u','reader@example.invalid','!',?1,?1)")
        .bind(TS).execute(&mut db).await.unwrap();
    sqlx::query("INSERT INTO USER_ROLE VALUES ('u','ADMIN')")
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();

    let target = dir.path().join("target.sqlite");
    let options = || ImportOptions {
        source: source.clone(),
        target: target.clone(),
        data_dir: dir.path().join("data"),
        path_rewrite: Some(("/old".into(), shelf.clone())),
        owner_id: Some("u".into()),
    };
    assert!(!import(options()).await.unwrap().already_imported);

    let pools = DbPools::connect(&komga_core::DatabaseConfig {
        path: target.clone(),
        ..Default::default()
    })
    .await
    .unwrap();
    for backfill in [false, true] {
        if backfill {
            sqlx::raw_sql(
                "UPDATE book SET file_fingerprint='',file_fingerprint_version=NULL;
                 UPDATE komga_import_receipt SET fingerprints_imported=0",
            )
            .execute(&pools.writer)
            .await
            .unwrap();
            assert!(import(options()).await.unwrap().already_imported);
        }
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT file_hash,file_fingerprint,file_fingerprint_version FROM book ORDER BY id",
        )
        .fetch_all(&pools.reader)
        .await
        .unwrap();
        assert_eq!(
            rows,
            [
                (
                    expected_hash.clone(),
                    expected_fp.clone(),
                    Some(FILE_FINGERPRINT_VERSION.to_owned())
                ),
                (String::new(), String::new(), None),
            ],
            "backfill={backfill}",
        );
    }

    let scanner = komga_scanner::Scanner::new(
        pools.clone(),
        std::sync::Arc::new(komga_core::TsidGenerator::new_random_node()),
        1,
        komga_core::HeavyWorkGate::new(1),
    );
    let queue = komga_jobs::JobQueue::new(pools.clone());
    queue.request_scan("l", false).await.unwrap();
    while queue.run_once(|c| scanner.execute(c)).await.unwrap() {}
    let first_pages: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT b.id,b.archive_revision,p.file_name FROM book b JOIN book_page p ON p.book_id=b.id
         WHERE p.page_number=1 ORDER BY b.id",
    )
    .fetch_all(&pools.reader)
    .await
    .unwrap();
    assert_eq!(
        first_pages,
        [
            ("b".to_owned(), 0, "01.png".to_owned()),
            ("changed".to_owned(), 1, "fresh.png".to_owned())
        ],
    );

    // A subsequent move of the unchanged import must still preserve the original ID.
    let moved_dir = shelf.join("MovedSeries");
    fs::create_dir_all(&moved_dir).unwrap();
    fs::rename(&archive, moved_dir.join("renamed.cbz")).unwrap();
    queue.request_scan("l", false).await.unwrap();
    while queue.run_once(|c| scanner.execute(c)).await.unwrap() {}
    let preserved_id: String =
        sqlx::query_scalar("SELECT id FROM book WHERE deleted_at IS NULL AND name='renamed'")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(preserved_id, "b");
}

#[tokio::test]
async fn compat_routes_handle_empty_and_colliding_hashes_and_task_list_shows_hash_job() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    fs::create_dir_all(root.join("S1")).unwrap();
    fs::create_dir_all(root.join("S2")).unwrap();

    write_cbz(&root.join("S1/unique.cbz"), &[("01.png", PNG)]);

    let (state, app) = setup_server(dir.path(), false).await;
    let (status, created) = api(
        &app,
        Method::POST,
        "/api/v1/libraries",
        ADMIN_KEY,
        Some(json!({"name": "Shelf", "root": root})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["hashFiles"], true);
    let lib_id = created["id"].as_str().unwrap().to_owned();

    // Run only ScanLibrary (leave HashBookFiles queued).
    let ran = state
        .jobs
        .run_once(|claim| {
            let state = state.clone();
            async move { state.execute_job(claim).await }
        })
        .await
        .unwrap();
    assert!(ran);

    let (status, tasks) = api(&app, Method::GET, "/api/rr/v1/tasks", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    let hash_task = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "HashBookFiles")
        .expect("HashBookFiles should appear in /api/rr/v1/tasks");
    assert_eq!(hash_task["targetType"], "LIBRARY");
    assert_eq!(hash_task["targetId"], lib_id);
    assert_eq!(hash_task["cancellable"], true);
    assert_eq!(hash_task["priority"], BACKGROUND_PRIORITY);

    // Cancel the queued HashBookFiles job and inspect book / duplicates while fileHash is empty.
    let task_key = hash_task["key"].as_str().unwrap();
    let (status, _) = api(
        &app,
        Method::DELETE,
        &format!("/api/rr/v1/tasks/{task_key}"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, books) = api(&app, Method::GET, "/api/v1/books", ADMIN_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(books["content"][0]["fileHash"], "");

    let (status, dups) = api(
        &app,
        Method::GET,
        "/api/v1/books/duplicates",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dups["totalElements"], 0);

    // Turning hashFiles off -> on enqueues HashBookFiles.
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/v1/libraries/{lib_id}"),
        ADMIN_KEY,
        Some(json!({"hashFiles": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = api(
        &app,
        Method::PATCH,
        &format!("/api/v1/libraries/{lib_id}"),
        ADMIN_KEY,
        Some(json!({"hashFiles": true})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        state
            .jobs
            .list_active()
            .await
            .unwrap()
            .iter()
            .any(|job| job.task
                == Task::HashBookFiles {
                    library_id: lib_id.clone()
                })
    );

    // Add a duplicate of unique.cbz: scan detects fingerprint collision and computes full hashes immediately.
    fs::copy(root.join("S1/unique.cbz"), root.join("S2/dup.cbz")).unwrap();
    state.jobs.request_scan(&lib_id, false).await.unwrap();
    assert!(
        state
            .jobs
            .run_once(|claim| {
                let state = state.clone();
                async move { state.execute_job(claim).await }
            })
            .await
            .unwrap()
    );
    let (status, dups_after) = api(
        &app,
        Method::GET,
        "/api/v1/books/duplicates",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dups_after["totalElements"], 2);
}

#[tokio::test]
async fn file_import_thumbnail_cache_koreader_and_kobo_work_with_pending_full_hash() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    let series_dir = root.join("Series");
    fs::create_dir_all(&series_dir).unwrap();
    let existing_cbz = series_dir.join("01.cbz");
    write_cbz(&existing_cbz, &[("01.png", PNG)]);

    let incoming = dir.path().join("incoming.cbz");
    write_cbz(&incoming, &[("01.png", PNG), ("02.png", PNG)]);

    let (state, app) = setup_server(dir.path(), true).await;
    sqlx::query(
        "INSERT INTO library(id,name,root,allow_file_writes,hash_files,hash_koreader)
         VALUES ('lib','Shelf',?,1,1,1)",
    )
    .bind(root.to_str().unwrap())
    .execute(&state.pools.writer)
    .await
    .unwrap();

    state.jobs.request_scan("lib", false).await.unwrap();
    // Run ScanLibrary + AnalyzeBook + RefreshSeries + HashKoreader, stop before HashBookFiles.
    while let Some(next) = state.jobs.list_active().await.unwrap().into_iter().next() {
        if matches!(next.task, Task::HashBookFiles { .. }) {
            break;
        }
        assert!(
            state
                .jobs
                .run_once(|claim| {
                    let state = state.clone();
                    async move { state.execute_job(claim).await }
                })
                .await
                .unwrap()
        );
    }

    let (book_id, series_id, file_hash, ko_hash): (String, String, String, String) = sqlx::query_as(
        "SELECT id, series_id, file_hash, file_hash_koreader FROM book WHERE deleted_at IS NULL",
    )
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(file_hash, "");
    assert_eq!(ko_hash.len(), 32);

    // Thumbnail endpoint succeeds while file_hash is empty (uses file_fingerprint).
    let thumb_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/books/{book_id}/thumbnail"))
        .header("X-API-Key", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let thumb_resp = app.clone().oneshot(thumb_req).await.unwrap();
    assert_eq!(thumb_resp.status(), StatusCode::OK);

    // KOReader sync lookup works via file_hash_koreader even while file_hash is empty.
    let ko_get = Request::builder()
        .method(Method::GET)
        .uri(format!("/koreader/syncs/progress/{ko_hash}"))
        .header("x-auth-user", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let status = app.clone().oneshot(ko_get).await.unwrap().status();
    // No progress yet -> 404 or 200 without progress, never 500; write then read succeeds.
    assert!(
        matches!(status, StatusCode::OK | StatusCode::NOT_FOUND),
        "{status}"
    );
    let ko_put = Request::builder()
        .method(Method::PUT)
        .uri("/koreader/syncs/progress")
        .header("x-auth-user", ADMIN_KEY)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "document": ko_hash,
                "percentage": 0.5,
                "progress": "1",
                "device": "reader",
                "device_id": "dev1"
            })
            .to_string(),
        ))
        .unwrap();
    let ko_put_resp = app.clone().oneshot(ko_put).await.unwrap();
    assert_eq!(ko_put_resp.status(), StatusCode::OK);

    // Kobo sync works even with empty file_hash.
    let kobo_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/kobo/{KOBO_KEY}/v1/library/sync"))
        .body(Body::empty())
        .unwrap();
    let kobo_resp = app.clone().oneshot(kobo_req).await.unwrap();
    assert_eq!(kobo_resp.status(), StatusCode::OK);

    // Import file via /api/v1/books/import: sets fingerprint immediately, leaves file_hash='' and queues HashBookFiles.
    let (status, _) = api(
        &app,
        Method::POST,
        "/api/v1/books/import",
        ADMIN_KEY,
        Some(json!({
            "copyMode": "COPY",
            "books": [{
                "sourceFile": incoming,
                "seriesId": series_id,
                "destinationName": "02"
            }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (imported_hash, imported_fp): (String, String) =
        sqlx::query_as("SELECT file_hash, file_fingerprint FROM book WHERE name='02'")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(imported_hash, "");
    assert_eq!(imported_fp.len(), 32);
}
