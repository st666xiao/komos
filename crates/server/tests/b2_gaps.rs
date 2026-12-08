use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_importer::{ImportOptions, import};
use komga_jobs::{HIGHEST_PRIORITY, Task};
use komga_server::{
    AppState,
    auth::{hash_password_argon2, sha512_hex},
    build_app_router,
};
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use std::{
    fs,
    io::{Cursor, Write},
    net::SocketAddr,
    path::Path,
};
use tower::ServiceExt;

const ADMIN_ID: &str = "b2-admin";
const ADMIN_EMAIL: &str = "admin@b2.test";
const ADMIN_PASS: &str = "Admin-b2-pass-1";
const ADMIN_KEY: &str = "b2-admin-key";

struct PermissionGuard {
    path: std::path::PathBuf,
}

impl Drop for PermissionGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o700));
        }
    }
}

struct TestApp {
    dir: tempfile::TempDir,
    state: AppState,
    app: Router,
}

impl TestApp {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        config.database.path = dir.path().join("komga.sqlite");
        config.storage.cache_dir = dir.path().join("cache");
        config.storage.data_dir = dir.path().join("data");
        config.auth.upgrade_legacy_bcrypt = false;
        let pools = DbPools::connect(&config.database).await.unwrap();
        let state = AppState::new(config, pools);
        let hash = hash_password_argon2(ADMIN_PASS).unwrap();
        state
            .auth_repo
            .create_user(
                ADMIN_ID,
                ADMIN_EMAIL,
                &hash,
                &[
                    Role::Admin,
                    Role::FileDownload,
                    Role::PageStreaming,
                    Role::KoboSync,
                    Role::KoreaderSync,
                ],
                true,
            )
            .await
            .unwrap();
        state
            .auth_repo
            .insert_api_key("admin-key-id", ADMIN_ID, &sha512_hex(ADMIN_KEY), "admin")
            .await
            .unwrap();
        let app = build_app_router(state.clone());
        Self { dir, state, app }
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let peer: SocketAddr = "127.0.0.1:41234".parse().unwrap();
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .extension(ConnectInfo(peer));
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let body = match body {
            Some(json_body) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(json_body.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let (parts, resp_body) = resp.into_parts();
        let bytes = resp_body.collect().await.unwrap().to_bytes();
        let parsed = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
        (parts.status, parts.headers, parsed)
    }

    async fn admin_get(&self, path: &str) -> (StatusCode, Value) {
        let (status, _, body) = self
            .call(Method::GET, path, &[("X-API-Key", ADMIN_KEY)], None)
            .await;
        (status, body)
    }

    async fn drain_jobs(&self) {
        while self
            .state
            .jobs
            .run_once(|claim| self.state.execute_job(claim))
            .await
            .unwrap()
        {}
    }
}

fn write_cbz(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("01.png", opts).unwrap();
        zip.write_all(b"\x89PNG\r\n\x1a\n").unwrap();
        zip.finish().unwrap();
    }
    fs::write(path, buf.into_inner()).unwrap();
}

fn basic_auth(email: &str, password: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{email}:{password}")))
}

#[tokio::test]
async fn migration_and_komga_import_preserve_compat_and_null_scan_fields() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy.sqlite");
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
    let shelf = dir.path().join("shelf");
    let book_path = shelf.join("Series/vol1.cbz");
    write_cbz(&book_path);
    let ts = "2026-01-02 03:04:05.000";
    sqlx::query(
        "INSERT INTO LIBRARY(ID,NAME,ROOT,CREATED_DATE,LAST_MODIFIED_DATE)
         VALUES ('imp-lib','Imported','file:/legacy',?1,?1)",
    )
    .bind(ts)
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO SERIES(ID,NAME,URL,LIBRARY_ID,BOOK_COUNT,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE)
         VALUES ('imp-ser','Series','file:/legacy/Series','imp-lib',1,?1,?1,?1)",
    )
    .bind(ts)
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO BOOK(ID,NAME,URL,LIBRARY_ID,SERIES_ID,NUMBER,FILE_SIZE,FILE_LAST_MODIFIED,CREATED_DATE,LAST_MODIFIED_DATE)
         VALUES ('imp-book','vol1','file:/legacy/Series/vol1.cbz','imp-lib','imp-ser',1,10,?1,?1,?1)",
    )
    .bind(ts)
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO MEDIA(BOOK_ID,MEDIA_TYPE,STATUS,PAGE_COUNT,CREATED_DATE,LAST_MODIFIED_DATE)
         VALUES ('imp-book','application/zip','READY',1,?1,?1)",
    )
    .bind(ts)
    .execute(&mut legacy)
    .await
    .unwrap();
    let hash = bcrypt::hash("Legacy-pass-1", 4).unwrap();
    sqlx::query(
        "INSERT INTO USER(ID,EMAIL,PASSWORD,CREATED_DATE,LAST_MODIFIED_DATE)
         VALUES ('imp-admin','imp@b2.test',?1,?2,?2)",
    )
    .bind(&hash)
    .bind(ts)
    .execute(&mut legacy)
    .await
    .unwrap();
    sqlx::query("INSERT INTO USER_ROLE VALUES ('imp-admin','ADMIN')")
        .execute(&mut legacy)
        .await
        .unwrap();
    legacy.close().await.unwrap();

    let target = dir.path().join("target.sqlite");
    let report = import(ImportOptions {
        source: source.clone(),
        target: target.clone(),
        data_dir: dir.path().join("data"),
        path_rewrite: Some(("/legacy".into(), shelf.clone())),
        owner_id: Some("imp-admin".into()),
    })
    .await
    .unwrap();
    assert!(!report.already_imported);

    let mut config = AppConfig::default();
    config.database.path = target;
    config.storage.cache_dir = dir.path().join("cache");
    config.storage.data_dir = dir.path().join("data");
    let pools = DbPools::connect(&config.database).await.unwrap();

    let cols: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_scan_at, last_scan_status FROM library WHERE id='imp-lib'")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(cols, (None, None));
    let job_col: Option<i64> = sqlx::query_scalar("SELECT started_at_ms FROM job LIMIT 1")
        .fetch_optional(&pools.reader)
        .await
        .unwrap();
    assert_eq!(job_col, None);

    let state = AppState::new(config, pools);
    let app = build_app_router(state);
    let auth = basic_auth("imp@b2.test", "Legacy-pass-1");

    let compat_resp = app
        .clone()
        .oneshot(
            Request::get("/api/v1/libraries")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(compat_resp.status(), StatusCode::OK);
    let compat_json: Value =
        serde_json::from_slice(&compat_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let compat_obj = compat_json[0].as_object().unwrap();
    assert!(!compat_obj.contains_key("lastScanAt"));
    assert!(!compat_obj.contains_key("lastScanStatus"));

    let rr_resp = app
        .oneshot(
            Request::get("/api/rr/v1/libraries/imp-lib")
                .header(header::AUTHORIZATION, &auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rr_resp.status(), StatusCode::OK);
    let rr_json: Value =
        serde_json::from_slice(&rr_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(rr_json["id"], "imp-lib");
    assert_eq!(rr_json["lastScanAt"], Value::Null);
    assert_eq!(rr_json["lastScanStatus"], Value::Null);
}

#[tokio::test]
async fn library_last_scan_time_and_status_lifecycle() {
    let app = TestApp::new().await;
    let lib_root = app.dir.path().join("shelf");
    write_cbz(&lib_root.join("SeriesA/01.cbz"));

    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib-a','Shelf A',?)")
        .bind(lib_root.to_str().unwrap())
        .execute(&app.state.pools.writer)
        .await
        .unwrap();

    // 1. Before any scan: null in rr endpoints, omitted in compat endpoint
    let (status, rr_list) = app.admin_get("/api/rr/v1/libraries").await;
    assert_eq!(status, StatusCode::OK);
    let arr = rr_list.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["lastScanAt"], Value::Null);
    assert_eq!(arr[0]["lastScanStatus"], Value::Null);

    let (status, rr_detail) = app.admin_get("/api/rr/v1/libraries/lib-a").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rr_detail["lastScanAt"], Value::Null);
    assert_eq!(rr_detail["lastScanStatus"], Value::Null);

    let (status, compat_detail) = app.admin_get("/api/v1/libraries/lib-a").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !compat_detail
            .as_object()
            .unwrap()
            .contains_key("lastScanAt")
    );
    assert!(
        !compat_detail
            .as_object()
            .unwrap()
            .contains_key("lastScanStatus")
    );

    // 2. Complete successful scan
    app.state
        .jobs
        .enqueue(
            &Task::ScanLibrary {
                library_id: "lib-a".into(),
                deep: false,
            },
            HIGHEST_PRIORITY,
        )
        .await
        .unwrap();
    app.drain_jobs().await;

    let (_, after_ok) = app.admin_get("/api/rr/v1/libraries/lib-a").await;
    let first_scan_at = after_ok["lastScanAt"]
        .as_str()
        .expect("lastScanAt must be set after successful scan")
        .to_owned();
    assert!(first_scan_at.ends_with('Z'), "{first_scan_at}");
    assert_eq!(after_ok["lastScanStatus"], "SUCCESS");

    // 3. Incomplete scan (unreadable subdir) -> status INCOMPLETE, lastScanAt preserved
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = lib_root.join("SeriesLocked");
        fs::create_dir_all(&locked).unwrap();
        let _guard = PermissionGuard {
            path: locked.clone(),
        };
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        app.state
            .jobs
            .enqueue(
                &Task::ScanLibrary {
                    library_id: "lib-a".into(),
                    deep: false,
                },
                HIGHEST_PRIORITY,
            )
            .await
            .unwrap();
        app.drain_jobs().await;

        let (_, after_incomplete) = app.admin_get("/api/rr/v1/libraries/lib-a").await;
        assert_eq!(after_incomplete["lastScanStatus"], "INCOMPLETE");
        assert_eq!(after_incomplete["lastScanAt"], first_scan_at);
    }

    // 4. Failed scan (root directory missing / unavailable) -> status FAILED, lastScanAt preserved
    let moved = app.dir.path().join("shelf-moved");
    fs::rename(&lib_root, &moved).unwrap();
    app.state
        .jobs
        .enqueue(
            &Task::ScanLibrary {
                library_id: "lib-a".into(),
                deep: false,
            },
            HIGHEST_PRIORITY,
        )
        .await
        .unwrap();
    app.drain_jobs().await;

    let (_, after_failed) = app.admin_get("/api/rr/v1/libraries/lib-a").await;
    assert_eq!(after_failed["lastScanStatus"], "FAILED");
    assert_eq!(after_failed["lastScanAt"], first_scan_at);

    // 5. Interrupted scan (lost lease during scan) -> does not overwrite lastScanAt
    fs::rename(&moved, &lib_root).unwrap();
    sqlx::query(
        "INSERT INTO job(key,kind,entity_id,deep,priority,owner,lease_until_ms,started_at_ms)
         VALUES ('scan_library:lib-a','scan_library','lib-a',0,8,'expired-owner',1,1)",
    )
    .execute(&app.state.pools.writer)
    .await
    .unwrap();
    let _ = app.drain_jobs().await;
    let (_, after_recovered) = app.admin_get("/api/rr/v1/libraries/lib-a").await;
    // Wait until a fresh scan runs cleanly
    assert_eq!(after_recovered["lastScanStatus"], "SUCCESS");
    assert!(
        after_recovered["lastScanAt"].as_str().unwrap() >= first_scan_at.as_str(),
        "{after_recovered}"
    );
}

#[tokio::test]
async fn task_list_and_single_cancellation() {
    let app = TestApp::new().await;
    let hash = hash_password_argon2("Reader-pass-1").unwrap();
    app.state
        .auth_repo
        .create_user(
            "reader",
            "reader@b2.test",
            &hash,
            &[Role::PageStreaming],
            true,
        )
        .await
        .unwrap();
    app.state
        .auth_repo
        .insert_api_key("reader-key-id", "reader", &sha512_hex("reader-key"), "r")
        .await
        .unwrap();

    sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib-1','Manga Shelf','/tmp/lib-1')")
        .execute(&app.state.pools.writer)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO series(id,library_id,name,path,file_last_modified)
         VALUES ('ser-1','lib-1','Series One','/tmp/lib-1/Series One','2026-01-01T00:00:00Z')",
    )
    .execute(&app.state.pools.writer)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
         VALUES ('book-1','ser-1','lib-1','Book One','/tmp/lib-1/Series One/01.cbz','2026-01-01T00:00:00Z')",
    )
    .execute(&app.state.pools.writer)
    .await
    .unwrap();

    // Non-admin rejected
    let (status, _, _) = app
        .call(
            Method::GET,
            "/api/rr/v1/tasks",
            &[("X-API-Key", "reader-key")],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = app
        .call(
            Method::DELETE,
            "/api/rr/v1/tasks/scan_library:lib-1",
            &[("X-API-Key", "reader-key")],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Seed 1 running task (valid future lease) and 2 queued tasks
    sqlx::query(
        "INSERT INTO job(key,kind,entity_id,deep,priority,owner,lease_until_ms,enqueued_at_ms,started_at_ms,attempts)
         VALUES ('scan_library:lib-1','scan_library','lib-1',1,8,'worker-1',9999999999999,1700000000000,1700000001000,1)",
    )
    .execute(&app.state.pools.writer)
    .await
    .unwrap();
    app.state
        .jobs
        .enqueue(
            &Task::AnalyzeBook {
                book_id: "book-1".into(),
            },
            4,
        )
        .await
        .unwrap();
    app.state
        .jobs
        .enqueue(
            &Task::RefreshSeries {
                series_id: "ser-1".into(),
            },
            2,
        )
        .await
        .unwrap();

    let (status, tasks) = app.admin_get("/api/rr/v1/tasks").await;
    assert_eq!(status, StatusCode::OK);
    let list = tasks.as_array().unwrap();
    assert_eq!(list.len(), 3, "{tasks}");

    assert_eq!(list[0]["key"], "scan_library:lib-1");
    assert_eq!(list[0]["type"], "ScanLibrary");
    assert_eq!(list[0]["status"], "RUNNING");
    assert_eq!(list[0]["cancellable"], false);
    assert_eq!(list[0]["deep"], true);
    assert_eq!(list[0]["targetType"], "LIBRARY");
    assert_eq!(list[0]["targetId"], "lib-1");
    assert_eq!(list[0]["targetName"], "Manga Shelf");
    assert!(list[0]["enqueuedAt"].as_str().unwrap().ends_with('Z'));
    assert!(list[0]["startedAt"].as_str().unwrap().ends_with('Z'));

    let queued_book = list
        .iter()
        .find(|item| item["key"] == "analyze_book:book-1")
        .unwrap();
    assert_eq!(queued_book["status"], "QUEUED");
    assert_eq!(queued_book["cancellable"], true);
    assert_eq!(queued_book["targetType"], "BOOK");
    assert_eq!(queued_book["targetName"], "Book One");
    assert_eq!(queued_book["startedAt"], Value::Null);

    // Cancel running task -> 409 Conflict
    let (status, _, _) = app
        .call(
            Method::DELETE,
            "/api/rr/v1/tasks/scan_library:lib-1",
            &[("X-API-Key", ADMIN_KEY)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Cancel missing task -> 404 Not Found
    let (status, _, _) = app
        .call(
            Method::DELETE,
            "/api/rr/v1/tasks/does_not_exist",
            &[("X-API-Key", ADMIN_KEY)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Cancel single queued task -> 204
    let (status, _, _) = app
        .call(
            Method::DELETE,
            "/api/rr/v1/tasks/analyze_book:book-1",
            &[("X-API-Key", ADMIN_KEY)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, remaining) = app.admin_get("/api/rr/v1/tasks").await;
    let remaining = remaining.as_array().unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(
        !remaining
            .iter()
            .any(|item| item["key"] == "analyze_book:book-1")
    );

    // Existing DELETE /api/v1/tasks still clears only queued tasks and returns count
    let (status, _, cleared) = app
        .call(
            Method::DELETE,
            "/api/v1/tasks",
            &[("X-API-Key", ADMIN_KEY)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared, json!(1));

    let (_, final_list) = app.admin_get("/api/rr/v1/tasks").await;
    assert_eq!(final_list.as_array().unwrap().len(), 1);
    assert_eq!(final_list[0]["key"], "scan_library:lib-1");
}

#[tokio::test]
async fn user_disabled_blocks_all_auth_and_protects_last_admin() {
    let app = TestApp::new().await;
    let reader_pass = "Reader-pass-1";
    let reader_hash = hash_password_argon2(reader_pass).unwrap();
    app.state
        .auth_repo
        .create_user(
            "reader-1",
            "reader1@b2.test",
            &reader_hash,
            &[Role::PageStreaming, Role::KoboSync, Role::KoreaderSync],
            true,
        )
        .await
        .unwrap();
    let reader_key = "reader-1-api-key";
    app.state
        .auth_repo
        .insert_api_key("rk-1", "reader-1", &sha512_hex(reader_key), "reader")
        .await
        .unwrap();

    // Compat endpoints must NOT leak `disabled`
    let (status, v2_users) = app.admin_get("/api/v2/users").await;
    assert_eq!(status, StatusCode::OK);
    for user in v2_users.as_array().unwrap() {
        assert!(!user.as_object().unwrap().contains_key("disabled"));
    }
    let (status, v2_me) = app.admin_get("/api/v2/users/me").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!v2_me.as_object().unwrap().contains_key("disabled"));

    // Non-admin rejected from /api/rr/v1/admin/users
    let (status, _, _) = app
        .call(
            Method::GET,
            "/api/rr/v1/admin/users",
            &[("X-API-Key", reader_key)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Admin list returns disabled status
    let (status, rr_users) = app.admin_get("/api/rr/v1/admin/users").await;
    assert_eq!(status, StatusCode::OK);
    let reader_entry = rr_users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == "reader-1")
        .unwrap();
    assert_eq!(reader_entry["disabled"], false);

    // Acquire session cookie + remember-me cookie before disabling
    let (status, login_headers, _) = app
        .call(
            Method::POST,
            "/api/rr/v1/auth/login",
            &[],
            Some(json!({ "email": "reader1@b2.test", "password": reader_pass })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let session_cookie = login_headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("KOMGA-SESSION="))
        .unwrap()
        .split_once(';')
        .unwrap()
        .0
        .to_owned();

    let reader_basic = basic_auth("reader1@b2.test", reader_pass);
    let (status, remember_headers, _) = app
        .call(
            Method::GET,
            "/api/v2/users/me?remember-me=true",
            &[("Authorization", &reader_basic)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let remember_cookie = remember_headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("komga-remember-me="))
        .unwrap()
        .split_once(';')
        .unwrap()
        .0
        .to_owned();

    // Verify all auth mechanisms work before disable
    for (path, headers) in [
        (
            "/api/v2/users/me",
            vec![("Cookie", session_cookie.as_str())],
        ),
        (
            "/api/v2/users/me",
            vec![("Cookie", remember_cookie.as_str())],
        ),
        (
            "/api/v2/users/me",
            vec![("Authorization", reader_basic.as_str())],
        ),
        ("/api/v2/users/me", vec![("X-API-Key", reader_key)]),
        (
            "/opds/v1.2/catalog",
            vec![("Authorization", reader_basic.as_str())],
        ),
        ("/opds/v1.2/catalog", vec![("X-API-Key", reader_key)]),
        (
            "/opds/v2/catalog",
            vec![("Authorization", reader_basic.as_str())],
        ),
        ("/opds/v2/catalog", vec![("X-API-Key", reader_key)]),
        ("/koreader/users/auth", vec![("x-auth-user", reader_key)]),
    ] {
        let (code, _, _) = app.call(Method::GET, path, &headers, None).await;
        assert_eq!(code, StatusCode::OK, "pre-disable failed on {path}");
    }
    let (code, _, _) = app
        .call(Method::GET, &format!("/kobo/{reader_key}/ping"), &[], None)
        .await;
    assert_eq!(code, StatusCode::OK);

    // Disable user
    let (status, _, _) = app
        .call(
            Method::PATCH,
            "/api/rr/v1/admin/users/reader-1/disabled",
            &[("X-API-Key", ADMIN_KEY)],
            Some(json!({ "disabled": true })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, rr_users_after) = app.admin_get("/api/rr/v1/admin/users").await;
    let reader_after = rr_users_after
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == "reader-1")
        .unwrap();
    assert_eq!(reader_after["disabled"], true);

    // Every auth mechanism must now reject
    let (code, _, _) = app
        .call(
            Method::POST,
            "/api/rr/v1/auth/login",
            &[],
            Some(json!({ "email": "reader1@b2.test", "password": reader_pass })),
        )
        .await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    for (path, headers, expected) in [
        (
            "/api/v2/users/me",
            vec![("Cookie", session_cookie.as_str())],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/api/v2/users/me",
            vec![("Cookie", remember_cookie.as_str())],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/api/v2/users/me",
            vec![("Authorization", reader_basic.as_str())],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/api/v2/users/me",
            vec![("X-API-Key", reader_key)],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/opds/v1.2/catalog",
            vec![("Authorization", reader_basic.as_str())],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/opds/v1.2/catalog",
            vec![("X-API-Key", reader_key)],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/opds/v2/catalog",
            vec![("Authorization", reader_basic.as_str())],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/opds/v2/catalog",
            vec![("X-API-Key", reader_key)],
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/koreader/users/auth",
            vec![("x-auth-user", reader_key)],
            StatusCode::FORBIDDEN,
        ),
    ] {
        let (code, _, _) = app.call(Method::GET, path, &headers, None).await;
        assert_eq!(code, expected, "post-disable failed on {path}");
    }
    let (code, _, _) = app
        .call(Method::GET, &format!("/kobo/{reader_key}/ping"), &[], None)
        .await;
    assert_eq!(code, StatusCode::FORBIDDEN);

    // Cannot disable self
    let (code, _, _) = app
        .call(
            Method::PATCH,
            &format!("/api/rr/v1/admin/users/{ADMIN_ID}/disabled"),
            &[("X-API-Key", ADMIN_KEY)],
            Some(json!({ "disabled": true })),
        )
        .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    // Cannot disable the last enabled admin even directly via AuthRepo
    let err = app
        .state
        .auth_repo
        .set_disabled(ADMIN_ID, true)
        .await
        .unwrap_err();
    assert!(
        matches!(err, komga_core::AppError::BadRequest(_)),
        "expected BadRequest when disabling last enabled admin, got {err:?}"
    );

    // Add second enabled admin; concurrent cross-disable must still leave >= 1 enabled admin
    let admin2_hash = hash_password_argon2("Admin2-pass-1").unwrap();
    app.state
        .auth_repo
        .create_user(
            "admin-2",
            "admin2@b2.test",
            &admin2_hash,
            &[Role::Admin],
            true,
        )
        .await
        .unwrap();
    app.state
        .auth_repo
        .insert_api_key("ak-2", "admin-2", &sha512_hex("admin2-key"), "a2")
        .await
        .unwrap();

    let admin_disable_path = format!("/api/rr/v1/admin/users/{ADMIN_ID}/disabled");
    let (r1, r2) = tokio::join!(
        app.call(
            Method::PATCH,
            "/api/rr/v1/admin/users/admin-2/disabled",
            &[("X-API-Key", ADMIN_KEY)],
            Some(json!({ "disabled": true })),
        ),
        app.call(
            Method::PATCH,
            &admin_disable_path,
            &[("X-API-Key", "admin2-key")],
            Some(json!({ "disabled": true })),
        ),
    );
    let statuses = [r1.0, r2.0];
    assert!(
        statuses.contains(&StatusCode::NO_CONTENT) && statuses.contains(&StatusCode::BAD_REQUEST),
        "expected one 204 and one 400 under concurrent last-admin disable, got {statuses:?}"
    );
    let enabled_admins: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"user\" u JOIN user_role r ON r.user_id=u.id
         WHERE r.role='ADMIN' AND u.disabled=0",
    )
    .fetch_one(&app.state.pools.reader)
    .await
    .unwrap();
    assert_eq!(enabled_admins, 1);

    // Re-enable reader and verify Basic works again (web login now wants a captcha)
    let active_key = if r1.0 == StatusCode::NO_CONTENT {
        ADMIN_KEY
    } else {
        "admin2-key"
    };
    let (status, _, _) = app
        .call(
            Method::PATCH,
            "/api/rr/v1/admin/users/reader-1/disabled",
            &[("X-API-Key", active_key)],
            Some(json!({ "disabled": false })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (code, _, _) = app
        .call(
            Method::GET,
            "/api/v2/users/me",
            &[("Authorization", reader_basic.as_str())],
            None,
        )
        .await;
    assert_eq!(code, StatusCode::OK);
}
