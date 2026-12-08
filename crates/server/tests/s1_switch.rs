use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::watch, time};
use tower::ServiceExt;

const READER_KEY: &str = "s1-reader-fixture";
const ADMIN_KEY: &str = "s1-admin-fixture";

#[derive(Clone, Debug)]
struct RecordedCall {
    method: String,
    path: String,
    #[allow(dead_code)]
    query: Option<String>,
    body: Option<Value>,
}

#[derive(Clone)]
struct MockState {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    register_fail: Arc<AtomicBool>,
    register_delay_ms: Arc<AtomicUsize>,
    movers_items: Arc<Mutex<Vec<Value>>>,
}

struct Upstream {
    address: String,
    state: MockState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn upstream() -> Upstream {
    let state = MockState {
        calls: Arc::new(Mutex::new(Vec::new())),
        register_fail: Arc::new(AtomicBool::new(false)),
        register_delay_ms: Arc::new(AtomicUsize::new(0)),
        movers_items: Arc::new(Mutex::new(vec![
            json!({"book_id": "book-a", "gid": 1001, "eh": 4.82, "was": 4.50, "delta": 0.32, "since": "2026-11-24", "new": false}),
            json!({"book_id": "book-hidden", "gid": 1002, "eh": 4.91, "was": 4.20, "delta": 0.71, "since": "2026-11-24", "new": false}),
            json!({"book_id": "book-b", "gid": 1003, "eh": 4.65, "was": 4.40, "delta": 0.25, "since": "2026-11-24", "new": false}),
        ])),
    };
    let app = Router::new()
        .fallback(mock_response)
        .with_state(state.clone());
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", tcp.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    Upstream {
        address,
        state,
        task,
    }
}

async fn mock_response(State(mock): State<MockState>, request: Request) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().map(str::to_owned);
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
        None
    } else {
        serde_json::from_slice::<Value>(&bytes).ok()
    };

    mock.calls.lock().unwrap().push(RecordedCall {
        method: method.to_string(),
        path: path.clone(),
        query: query.clone(),
        body: body.clone(),
    });

    match (method, path.as_str()) {
        (Method::GET, "/api/ratings") => Json(json!({
            "book-a": {"eh": 4.82, "eh_fav": 42, "dl": 4.75, "dl_count": 12, "w": "t:a", "w2": "dl:RJ1", "ba": 1732752000},
            "book-b": {"eh": 4.65, "ba": 1732752001},
            "book-hidden": {"eh": 4.91, "ba": 1732752002}
        }))
        .into_response(),
        (Method::GET, "/api/display-titles") => Json(json!({
            "version": "v1",
            "books": {},
            "series": {}
        }))
        .into_response(),
        (Method::GET, "/api/motion") => Json(json!({})).into_response(),
        (Method::GET, "/api/ratings/movers") => {
            let items = mock.movers_items.lock().unwrap().clone();
            Json(json!({
                "days": 7,
                "dir": "all",
                "history_days": 7,
                "first_day": "2026-11-24",
                "items": items
            }))
            .into_response()
        }
        (Method::GET, "/api/ratings/refresh/status") => Json(json!({
            "running": false,
            "forced": false,
            "galleries": 120,
            "due": 0,
            "never_fetched": 0,
            "history_days": 7,
            "last_error": null,
            "newest_fetch_at": 1733000000,
            "last": {"at": 1733000000, "refreshed": 120, "changed": 4, "new_high": 1}
        }))
        .into_response(),
        (Method::POST, "/api/ratings/refresh") => Json(json!({
            "running": true,
            "forced": true,
            "galleries": 120,
            "due": 120,
            "never_fetched": 0,
            "history_days": 7,
            "last_error": null,
            "newest_fetch_at": 1733000000,
            "last": null
        }))
        .into_response(),
        (Method::GET, "/api/books/book-a") => Json(json!({
            "matched": true,
            "gid": 1001,
            "token": "abc",
            "rating": 4.82,
            "tags": []
        }))
        .into_response(),
        (Method::POST, "/api/books/register") => {
            let delay = mock.register_delay_ms.load(Ordering::Relaxed);
            if delay > 0 {
                time::sleep(Duration::from_millis(delay as u64)).await;
            }
            if mock.register_fail.load(Ordering::Relaxed) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"detail": "register failed"})),
                )
                    .into_response();
            }
            let count = body
                .as_ref()
                .and_then(|v| v.get("books"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Json(json!({"registered": count, "skipped": 0})).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn setup_state(
    dir: &std::path::Path,
    ext_url: Option<&str>,
    web_dir: Option<&std::path::Path>,
) -> AppState {
    let mut config = AppConfig::default();
    config.database.path = dir.join("test.sqlite");
    config.storage.cache_dir = dir.join("cache");
    config.ext.base_url = ext_url.map(str::to_owned);
    config.ext.sync_interval_secs = 1;
    if let Some(web_dir) = web_dir {
        config.server.web_dist_dir = web_dir.to_path_buf();
    }
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES('a','A','/fixtures/a'),('b','B','/fixtures/b');
         INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES
            ('series-a','a','A','/fixtures/a/A','2026-01-01'),
            ('series-b','b','B','/fixtures/b/B','2026-01-01');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
            ('book-a','series-a','a','Book Alpha','/fixtures/a/A/a.cbz','2026-01-01'),
            ('book-hidden','series-a','a','Hidden Book','/fixtures/a/A/hidden.cbz','2026-01-01'),
            ('book-b','series-b','b','Book Beta','/fixtures/b/B/b.cbz','2026-01-01');
         INSERT INTO book_metadata(book_id,title) VALUES
            ('book-a','Meta Alpha'),
            ('book-hidden','Meta Hidden'),
            ('book-b','Meta Beta');
         INSERT INTO media(book_id,status,page_count) VALUES
            ('book-a','READY',28),
            ('book-hidden','READY',32),
            ('book-b','READY',40);
         INSERT INTO user(id,email,password_hash,shared_all_libraries) VALUES
            ('reader','reader@example.invalid','fixture',0),
            ('admin','admin@example.invalid','fixture',1);
         INSERT INTO user_role VALUES('reader','PAGE_STREAMING'),('admin','ADMIN');
         INSERT INTO user_library_access VALUES('reader','a');
         INSERT INTO user_book_state(user_id,book_id,hidden) VALUES('reader','book-hidden',1);",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for (id, key) in [("reader", READER_KEY), ("admin", ADMIN_KEY)] {
        sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES (?,?,?)")
            .bind(id)
            .bind(id)
            .bind(sha512_hex(key))
            .execute(&pools.writer)
            .await
            .unwrap();
    }
    AppState::new(config, pools)
}

async fn request(app: &Router, method: Method, path: &str, key: Option<&str>) -> Response {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        builder = builder.header("X-API-Key", key);
    }
    app.clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn actuator_health_and_unknown_actuator_paths() {
    let dir = tempfile::tempdir().unwrap();
    let web_dir = tempfile::tempdir().unwrap();
    fs::write(
        web_dir.path().join("index.html"),
        "<!doctype html><html><body>SPA</body></html>",
    )
    .unwrap();
    let state = setup_state(dir.path(), None, Some(web_dir.path())).await;
    let app = build_app_router(state);

    for key in [None, Some(READER_KEY), Some(ADMIN_KEY)] {
        let resp = request(&app, Method::GET, "/actuator/health", key).await;
        assert_eq!(resp.status(), StatusCode::OK, "key={key:?}");
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/vnd.spring-boot.actuator.v3+json"),
            "key={key:?}"
        );
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json, json!({"status": "UP"}));
    }

    for unknown in [
        "/actuator",
        "/actuator/",
        "/actuator/metrics",
        "/actuator/env",
        "/actuator/health/liveness",
    ] {
        let resp = request(&app, Method::GET, unknown, Some(ADMIN_KEY)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path={unknown}");
    }

    assert_eq!(
        request(&app, Method::GET, "/actuator/info", None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&app, Method::GET, "/actuator/info", Some(READER_KEY))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&app, Method::GET, "/actuator/info", Some(ADMIN_KEY))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn ratings_ba_field_movers_visibility_and_refresh_auth() {
    let mock = upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let state = setup_state(dir.path(), Some(&mock.address), None).await;
    let app = build_app_router(state);

    // 1. /api/ext/ratings retains `ba` and filters hidden/inaccessible books
    let ratings_resp = request(&app, Method::GET, "/api/ext/ratings", Some(READER_KEY)).await;
    assert_eq!(ratings_resp.status(), StatusCode::OK);
    let ratings: Value =
        serde_json::from_slice(&ratings_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(ratings["book-a"]["ba"], 1732752000);
    assert_eq!(ratings["book-a"]["eh"], 4.82);
    assert!(ratings.get("book-hidden").is_none());
    assert!(ratings.get("book-b").is_none());

    // 2. /api/ext/ratings/movers auth & visibility filtering & limit after filter
    assert_eq!(
        request(&app, Method::GET, "/api/ext/ratings/movers", None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let reader_movers = request(
        &app,
        Method::GET,
        "/api/ext/ratings/movers?days=7&dir=up&limit=50",
        Some(READER_KEY),
    )
    .await;
    assert_eq!(reader_movers.status(), StatusCode::OK);
    let reader_json: Value = serde_json::from_slice(
        &reader_movers
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let reader_ids: Vec<&str> = reader_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["book_id"].as_str().unwrap())
        .collect();
    assert_eq!(reader_ids, vec!["book-a"]);

    let admin_movers = request(
        &app,
        Method::GET,
        "/api/ext/ratings/movers?days=7&dir=all&limit=2",
        Some(ADMIN_KEY),
    )
    .await;
    assert_eq!(admin_movers.status(), StatusCode::OK);
    let admin_json: Value =
        serde_json::from_slice(&admin_movers.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(admin_json["items"].as_array().unwrap().len(), 2);

    // 3. Movers parameter whitelist validation (no upstream call on invalid params)
    let before = mock.state.calls.lock().unwrap().len();
    for bad_query in [
        "dir=sideways",
        "days=0",
        "days=-1",
        "days=366",
        "days=abc",
        "limit=0",
        "limit=501",
    ] {
        let resp = request(
            &app,
            Method::GET,
            &format!("/api/ext/ratings/movers?{bad_query}"),
            Some(ADMIN_KEY),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "query={bad_query}");
    }
    assert_eq!(mock.state.calls.lock().unwrap().len(), before);

    // 4. /api/ext/ratings/refresh/status & POST /api/ext/ratings/refresh auth
    assert_eq!(
        request(&app, Method::GET, "/api/ext/ratings/refresh/status", None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &app,
            Method::GET,
            "/api/ext/ratings/refresh/status",
            Some(READER_KEY)
        )
        .await
        .status(),
        StatusCode::OK
    );

    let before_refresh = mock.state.calls.lock().unwrap().len();
    assert_eq!(
        request(&app, Method::POST, "/api/ext/ratings/refresh", None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &app,
            Method::POST,
            "/api/ext/ratings/refresh",
            Some(READER_KEY)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(mock.state.calls.lock().unwrap().len(), before_refresh);

    let admin_refresh = request(
        &app,
        Method::POST,
        "/api/ext/ratings/refresh",
        Some(ADMIN_KEY),
    )
    .await;
    assert_eq!(admin_refresh.status(), StatusCode::OK);
    let refresh_json: Value = serde_json::from_slice(
        &admin_refresh
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(refresh_json["forced"], true);

    // 5. Disabled scraper returns 503
    let disabled_dir = tempfile::tempdir().unwrap();
    let disabled_app = build_app_router(setup_state(disabled_dir.path(), None, None).await);
    assert_eq!(
        request(
            &disabled_app,
            Method::GET,
            "/api/ext/ratings/movers",
            Some(ADMIN_KEY)
        )
        .await
        .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn single_book_ext_get_registers_once_within_ten_minutes_without_blocking() {
    let mock = upstream().await;
    mock.state.register_delay_ms.store(300, Ordering::Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let state = setup_state(dir.path(), Some(&mock.address), None).await;
    let app = build_app_router(state);

    let start = tokio::time::Instant::now();
    let resp = request(&app, Method::GET, "/api/ext/books/book-a", Some(READER_KEY)).await;
    let elapsed = start.elapsed();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        elapsed < Duration::from_millis(200),
        "GET /api/ext/books/book-a blocked on register: {elapsed:?}"
    );

    time::timeout(Duration::from_secs(3), async {
        loop {
            let count = mock
                .state
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| c.method == "POST" && c.path == "/api/books/register")
                .count();
            if count == 1 {
                break;
            }
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let register_call = mock
        .state
        .calls
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.method == "POST" && c.path == "/api/books/register")
        .cloned()
        .unwrap();
    assert_eq!(
        register_call.body,
        Some(json!({
            "books": [{"id": "book-a", "name": "Book Alpha", "pages": 28, "seriesId": "series-a"}],
            "bulk": false
        }))
    );

    // Second GET within 10 minutes must not send another register request.
    mock.state.register_delay_ms.store(0, Ordering::Relaxed);
    let resp2 = request(&app, Method::GET, "/api/ext/books/book-a", Some(READER_KEY)).await;
    assert_eq!(resp2.status(), StatusCode::OK);
    time::sleep(Duration::from_millis(120)).await;
    let register_count = mock
        .state
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.method == "POST" && c.path == "/api/books/register")
        .count();
    assert_eq!(register_count, 1);
}

#[derive(Clone)]
struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufWriter {
    type Writer = BufGuard;
    fn make_writer(&'a self) -> Self::Writer {
        BufGuard(self.0.clone())
    }
}

struct BufGuard(Arc<Mutex<Vec<u8>>>);

impl Write for BufGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn background_book_registration_batches_incremental_rename_retry_offline_shutdown() {
    let mock = upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let state = setup_state(dir.path(), Some(&mock.address), None).await;

    // Replace fixture books with 205 READY books + edge cases:
    // - 203 normal READY books
    // - 1 READY book with empty name -> fallback to bm.title ("Fallback Book Title")
    // - 1 READY book with exact 500-char name (included => total 205)
    // - 1 READY book with 501-char name (skipped)
    // - 1 deleted book (skipped)
    // - 1 non-READY book (skipped)
    sqlx::raw_sql("DELETE FROM book;")
        .execute(&state.pools.writer)
        .await
        .unwrap();

    for i in 0..203 {
        let id = format!("b-{i:03}");
        let name = format!("Book {i:03}");
        sqlx::query(
            "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES (?,?,?,?,?,?)",
        )
        .bind(&id)
        .bind("series-a")
        .bind("a")
        .bind(&name)
        .bind(format!("/fixtures/a/A/{id}.cbz"))
        .bind("2026-01-01")
        .execute(&state.pools.writer)
        .await
        .unwrap();
        sqlx::query("INSERT INTO media(book_id,status,page_count) VALUES (?,'READY',?)")
            .bind(&id)
            .bind(10 + i)
            .execute(&state.pools.writer)
            .await
            .unwrap();
    }

    // Empty name -> fallback to metadata title
    sqlx::raw_sql(
        "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
            ('b-empty','series-a','a','   ','/fixtures/a/A/empty.cbz','2026-01-01'),
            ('b-long-ok','series-a','a','ok-temp','/fixtures/a/A/longok.cbz','2026-01-01'),
            ('b-long-skip','series-a','a','skip-temp','/fixtures/a/A/longskip.cbz','2026-01-01'),
            ('b-deleted','series-a','a','Deleted Book','/fixtures/a/A/del.cbz','2026-01-01'),
            ('b-unready','series-a','a','Unready Book','/fixtures/a/A/unready.cbz','2026-01-01');
         UPDATE book SET deleted_at='2026-01-02' WHERE id='b-deleted';
         INSERT INTO book_metadata(book_id,title) VALUES ('b-empty','Fallback Book Title');
         INSERT INTO media(book_id,status,page_count) VALUES
            ('b-empty','READY',15),
            ('b-long-ok','READY',16),
            ('b-long-skip','READY',17),
            ('b-deleted','READY',18),
            ('b-unready','UNSUPPORTED',19);",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let name_500 = "x".repeat(500);
    let name_501 = "y".repeat(501);
    sqlx::query("UPDATE book SET name=? WHERE id='b-long-ok'")
        .bind(&name_500)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query("UPDATE book SET name=? WHERE id='b-long-skip'")
        .bind(&name_501)
        .execute(&state.pools.writer)
        .await
        .unwrap();

    let error_buf = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::ERROR)
        .with_writer(BufWriter(error_buf.clone()))
        .finish();
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let (stop, shutdown) = watch::channel(false);
    let runner = tokio::spawn(komga_server::m5_ext::run_with_register_options(
        state.clone(),
        shutdown,
        komga_server::m5_ext::RegisterOptions {
            initial_delay: Duration::from_millis(20),
            batch_interval: Duration::from_millis(40),
            batch_size: 200,
        },
    ));

    let register_calls = || {
        mock.state
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.method == "POST" && c.path == "/api/books/register")
            .cloned()
            .collect::<Vec<_>>()
    };

    // 1. Initial registration: 205 eligible books -> 2 batches (200 + 5), bulk=true
    time::timeout(Duration::from_secs(5), async {
        while register_calls().len() < 2 {
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let first_batches = register_calls();
    assert_eq!(first_batches.len(), 2);
    assert_eq!(first_batches[0].body.as_ref().unwrap()["bulk"], true);
    assert_eq!(
        first_batches[0].body.as_ref().unwrap()["books"]
            .as_array()
            .unwrap()
            .len(),
        200
    );
    assert_eq!(first_batches[1].body.as_ref().unwrap()["bulk"], true);
    assert_eq!(
        first_batches[1].body.as_ref().unwrap()["books"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    let all_sent_ids: Vec<String> = first_batches
        .iter()
        .flat_map(|c| {
            c.body.as_ref().unwrap()["books"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b["id"].as_str().unwrap().to_owned())
        })
        .collect();
    assert!(!all_sent_ids.contains(&"b-long-skip".to_owned()));
    assert!(!all_sent_ids.contains(&"b-deleted".to_owned()));
    assert!(!all_sent_ids.contains(&"b-unready".to_owned()));
    let empty_entry = first_batches
        .iter()
        .flat_map(|c| {
            c.body.as_ref().unwrap()["books"]
                .as_array()
                .unwrap()
                .clone()
        })
        .find(|b| b["id"] == "b-empty")
        .unwrap();
    assert_eq!(empty_entry["name"], "Fallback Book Title");
    assert_eq!(empty_entry["pages"], 15);
    assert_eq!(empty_entry["seriesId"], "series-a");

    // 2. Incremental: triggering sync again with no changes sends 0 register requests
    let before_noop = register_calls().len();
    state.notify_ext_sync();
    time::sleep(Duration::from_millis(120)).await;
    assert_eq!(register_calls().len(), before_noop);

    // 3. Rename / page count change: resends ONLY changed book
    sqlx::query("UPDATE book SET name='Renamed 001' WHERE id='b-001'")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    sqlx::query("UPDATE media SET page_count=99 WHERE book_id='b-002'")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    state.notify_ext_sync();
    time::timeout(Duration::from_secs(3), async {
        while register_calls().len() < before_noop + 1 {
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let changed_call = register_calls().pop().unwrap();
    let changed_books = changed_call.body.unwrap()["books"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(changed_books.len(), 2);
    assert!(
        changed_books
            .iter()
            .any(|b| b["id"] == "b-001" && b["name"] == "Renamed 001")
    );
    assert!(
        changed_books
            .iter()
            .any(|b| b["id"] == "b-002" && b["pages"] == 99)
    );

    // 4. Failure retry + offline without ERROR logs
    mock.state.register_fail.store(true, Ordering::Relaxed);
    sqlx::query(
        "INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
         VALUES ('b-retry','series-a','a','Retry Book','/fixtures/a/A/retry.cbz','2026-01-01');
         INSERT INTO media(book_id,status,page_count) VALUES ('b-retry','READY',22);",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    let before_fail = register_calls().len();
    state.notify_ext_sync();
    time::timeout(Duration::from_secs(3), async {
        while register_calls().len() < before_fail + 1 {
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Second offline failure cycle still must not emit ERROR logs
    state.notify_ext_sync();
    time::sleep(Duration::from_millis(120)).await;

    // Recover upstream -> b-retry must be sent because previous failure did not record it
    mock.state.register_fail.store(false, Ordering::Relaxed);
    let before_recover = register_calls().len();
    state.notify_ext_sync();
    time::timeout(Duration::from_secs(3), async {
        while register_calls().len() < before_recover + 1 {
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let retry_call = register_calls().pop().unwrap();
    let retry_books = retry_call.body.unwrap()["books"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(retry_books.len(), 1);
    assert_eq!(retry_books[0]["id"], "b-retry");

    // 5. Shutdown stops promptly even while 30s initial delay is pending on default `run()`
    stop.send(true).unwrap();
    time::timeout(Duration::from_millis(300), runner)
        .await
        .unwrap()
        .unwrap();

    let (stop2, shutdown2) = watch::channel(false);
    let default_runner = tokio::spawn(komga_server::m5_ext::run(state, shutdown2));
    time::sleep(Duration::from_millis(50)).await;
    stop2.send(true).unwrap();
    time::timeout(Duration::from_millis(300), default_runner)
        .await
        .unwrap()
        .unwrap();

    let err_text = String::from_utf8_lossy(&error_buf.lock().unwrap()).to_string();
    assert!(err_text.is_empty(), "unexpected ERROR logs: {err_text}");
}
