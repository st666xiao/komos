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
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

const READER_KEY: &str = "m5-ext-reader-fixture";
const ADMIN_KEY: &str = "m5-ext-admin-fixture";

struct Upstream {
    address: String,
    phase: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn upstream() -> Upstream {
    let phase = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .fallback(mock_response)
        .with_state((phase.clone(), requests.clone()));
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", tcp.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    Upstream {
        address,
        phase,
        requests,
        task,
    }
}

async fn mock_response(
    State((phase, requests)): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>,
    request: Request,
) -> Response {
    requests.fetch_add(1, Ordering::Relaxed);
    assert!(!request.headers().contains_key("X-API-Key"));
    assert!(!request.headers().contains_key(header::COOKIE));
    assert!(!request.headers().contains_key(header::AUTHORIZATION));
    let phase = phase.load(Ordering::Relaxed);
    let path = request.uri().path();
    let payload = match path {
        "/health" => json!({"status": "ok", "cookies": true}),
        "/api/ratings/refresh/status" if phase == 5 => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"detail":"private upstream error"})),
            )
                .into_response();
        }
        "/api/ratings/refresh/status" => json!({
            "running": false, "forced": true, "galleries": 123, "due": 44, "never_fetched": 5,
            "history_days": 7, "last_error": "private job error", "newest_fetch_at": 100,
            "last": {"at": 100, "refreshed": 10, "changed": 9, "new_high": 2},
            "future_internal_field": "private",
        }),
        "/api/ratings" if phase == 1 => json!({"book-b":{"eh":3.1}}),
        "/api/ratings" if phase != 3 => json!({
            "book-a": {"eh": 4.5, "eh_fav": 42, "dl": 4.75, "dl_count": 12, "w2": "dl:RJ123"},
            "book-b": {"eh": 2.0},
            "missing-book": {"eh": 5.0},
        }),
        "/api/display-titles" if phase == 0 => json!({
            "version": "version-a", "books": {
                "book-a": {"zh":"漫画甲", "source":"manual"},
                "book-b": {"zh":"漫画乙", "source":"ehentai"},
                "missing-book": {"zh":"不在库中", "source":"mt"}
            },
            "series": {"series-a": {"zh":"系列甲", "source":"manual"},
                       "series-b": {"zh":"系列乙", "source":"bangumi"}}
        }),
        "/api/display-titles" if phase == 1 => {
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                "{\"books\":{}}",
            )
                .into_response();
        }
        "/api/display-titles" => json!({"version":"version-b", "books": {}, "series": {}}),
        "/api/ratings" => json!({"book-b":{"eh": 2.1}}),
        "/api/motion" if phase == 0 => json!({
            "series-a": {"size": 123, "mtime": 456},
            "missing-series": {"size": 3, "mtime": 456}
        }),
        "/api/motion" if phase == 1 => {
            return ([("X-Motion-Stale", "1")], Json(json!({}))).into_response();
        }
        "/api/motion" => json!({}),
        "/api/img" if request.uri().query().unwrap_or_default().contains("unsafe") => {
            return ([(header::CONTENT_TYPE, "image/svg+xml")], "svg bytes").into_response();
        }
        "/api/img" => return ([(header::CONTENT_TYPE, "image/png")], "mock image").into_response(),
        "/api/books/book-a" if phase == 4 => {
            return (StatusCode::FOUND, [(header::LOCATION, "/api/ratings")]).into_response();
        }
        "/api/books/book-a" => json!({"matched":true, "rating":4.5}),
        "/api/books/book-a/comments" => json!({"matched":true, "comments":[]}),
        "/api/books/book-a/dlsite" => json!({"matched":true, "rating":4.75}),
        "/api/series/series-a/bangumi" => json!({"matched":true, "rating":8.75}),
        "/api/display-titles/search" => json!([
            {"kind":"book", "target_id":"book-a", "zh":"漫画甲", "source":"manual"},
            {"kind":"book", "target_id":"book-b", "zh":"漫画乙", "source":"ehentai"},
            {"kind":"series", "target_id":"series-a", "zh":"系列甲", "source":"manual"},
        ]),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mut response = Json(payload).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, "upstream=ignored".parse().unwrap());
    response
}

async fn state(dir: &std::path::Path, config_url: Option<&str>) -> AppState {
    let mut config = AppConfig::default();
    config.database.path = dir.join("test.sqlite");
    config.storage.cache_dir = dir.join("cache");
    config.ext.base_url = config_url.map(str::to_owned);
    config.ext.sync_interval_secs = 1;
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES('a','A','/fixtures/a'),('b','B','/fixtures/b');
         INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES
            ('series-a','a','A','/fixtures/a/A','2026-01-01'),
            ('series-b','b','B','/fixtures/b/B','2026-01-01');
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified) VALUES
            ('book-a','series-a','a','A','/fixtures/a/A/a.cbz','2026-01-01'),
            ('book-b','series-b','b','B','/fixtures/b/B/b.cbz','2026-01-01');
         INSERT INTO user(id,email,password_hash,shared_all_libraries) VALUES
            ('reader','reader@example.invalid','fixture',0),('admin','admin@example.invalid','fixture',1);
         INSERT INTO user_role VALUES('reader','PAGE_STREAMING'),('admin','ADMIN');
         INSERT INTO user_library_access VALUES('reader','a');",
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

async fn get(app: &Router, path: &str) -> Value {
    let response = request(app, Method::GET, path, Some(READER_KEY)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    let data = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&data).unwrap()
}

#[tokio::test]
async fn same_origin_proxy_preserves_contract_and_scopes_catalog_data() {
    let mock = upstream().await;
    let temp = tempfile::tempdir().unwrap();
    let state = state(temp.path(), Some(&mock.address)).await;
    let app = build_app_router(state.clone());
    let status = request(&app, Method::GET, "/api/ext/ratings", None).await;
    assert_eq!(status.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(get(&app, "/api/ext/health").await, json!({"status":"ok"}));
    let ratings = get(&app, "/api/ext/ratings").await;
    assert_eq!(ratings["book-a"]["w2"], "dl:RJ123");
    assert_eq!(ratings.as_object().unwrap().len(), 1);
    let titles = get(&app, "/api/ext/display-titles").await;
    assert_eq!(titles["books"]["book-a"]["zh"], "漫画甲");
    assert_eq!(titles["books"].as_object().unwrap().len(), 1);
    assert_eq!(titles["series"].as_object().unwrap().len(), 1);
    assert_eq!(
        get(&app, "/api/ext/display-titles/search?q=test")
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(get(&app, "/api/ext/books/book-a").await["rating"], 4.5);
    assert_eq!(
        get(&app, "/api/ext/books/book-a/comments").await["matched"],
        true
    );
    assert_eq!(
        get(&app, "/api/ext/books/book-a/dlsite").await["rating"],
        4.75
    );
    assert_eq!(
        get(&app, "/api/ext/series/series-a/bangumi").await["rating"],
        8.75
    );

    let image = request(
        &app,
        Method::GET,
        "/api/ext/img?url=https%3A%2F%2Fimg.dlsite.jp%2Fthumb.png",
        Some(READER_KEY),
    )
    .await;
    assert_eq!(image.status(), StatusCode::OK);
    assert_eq!(image.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(image.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let svg = request(
        &app,
        Method::GET,
        "/api/ext/img?url=https%3A%2F%2Fimg.dlsite.jp%2Funsafe.svg",
        Some(READER_KEY),
    )
    .await;
    assert_eq!(svg.status(), StatusCode::BAD_GATEWAY);

    let titles_path = "/api/ext/display-titles";
    let response = request(&app, Method::GET, titles_path, Some(READER_KEY)).await;
    let etag = response.headers()[header::ETAG].clone();
    let conditional_titles = |key| {
        app.clone().oneshot(
            Request::get(titles_path)
                .header("X-API-Key", key)
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(
        conditional_titles(READER_KEY).await.unwrap().status(),
        StatusCode::NOT_MODIFIED
    );
    assert_eq!(
        conditional_titles(ADMIN_KEY).await.unwrap().status(),
        StatusCode::OK
    );

    let previous_requests = mock.requests.load(Ordering::Relaxed);
    for (path, status) in [
        ("/api/ext/books/book-b", StatusCode::FORBIDDEN),
        ("/api/ext/series/series-b/bangumi", StatusCode::FORBIDDEN),
        ("/api/ext/books/missing-book", StatusCode::NOT_FOUND),
        ("/api/ext/books/book-a%2F..%2Fbook-b", StatusCode::NOT_FOUND),
        ("/api/ext/debug/net", StatusCode::NOT_FOUND),
        (
            "/api/ext/img?url=http%3A%2F%2F127.0.0.1%2Fthumb",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(
            request(&app, Method::GET, path, Some(READER_KEY))
                .await
                .status(),
            status,
            "{path}"
        );
    }
    assert_eq!(mock.requests.load(Ordering::Relaxed), previous_requests);

    sqlx::query("INSERT INTO user_book_state(user_id,book_id,hidden) VALUES('reader','book-a',1)")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    assert_eq!(get(&app, "/api/ext/ratings").await, json!({}));
    assert_eq!(get(&app, "/api/ext/books/book-a").await["rating"], 4.5);

    mock.phase.store(4, Ordering::Relaxed);
    let previous_requests = mock.requests.load(Ordering::Relaxed);
    let response = request(&app, Method::GET, "/api/ext/books/book-a", Some(READER_KEY)).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(!response.headers().contains_key(header::LOCATION));
    assert_eq!(mock.requests.load(Ordering::Relaxed), previous_requests + 1);
}

#[tokio::test]
async fn disabled_scraper_has_a_stable_response() {
    let temp = tempfile::tempdir().unwrap();
    let app = build_app_router(state(temp.path(), None).await);
    let response = request(&app, Method::GET, "/api/ext/ratings", Some(ADMIN_KEY)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn scheduled_mirror_keeps_the_last_good_snapshot_and_reconciles_recovery() {
    use std::time::Duration;
    use tokio::{sync::watch, time};
    let mock = upstream().await;
    let temp = tempfile::tempdir().unwrap();
    let state = state(temp.path(), Some(&mock.address)).await;
    let (stop, shutdown) = watch::channel(false);
    let runner = tokio::spawn(komga_server::m5_ext::run(state.clone(), shutdown));

    let ratings_count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ext_rating")
            .fetch_one(&state.pools.reader)
    };
    time::timeout(Duration::from_secs(8), async {
        while ratings_count().await.unwrap() != 3 {
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let title_count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM display_title")
            .fetch_one(&state.pools.reader)
    };
    let motion = || {
        sqlx::query_scalar::<_, String>(
            "SELECT series_id FROM ext_series_motion ORDER BY series_id",
        )
        .fetch_all(&state.pools.reader)
    };
    time::timeout(Duration::from_secs(8), async {
        while motion().await.unwrap() != ["series-a"] {
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(title_count().await.unwrap(), 4);
    let score_and_sales: (f64, i64) = sqlx::query_as(
        "SELECT score, sales FROM ext_rating WHERE source='dlsite' AND book_id='book-a'",
    )
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(score_and_sales, (4.75, 12));

    // One endpoint succeeds, but the other response is only a partial snapshot.
    mock.phase.store(1, Ordering::Relaxed);
    let before = mock.requests.load(Ordering::Relaxed);
    time::timeout(Duration::from_secs(8), async {
        while mock.requests.load(Ordering::Relaxed) < before + 4 {
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(title_count().await.unwrap(), 4);
    assert_eq!(ratings_count().await.unwrap(), 3);
    assert_eq!(motion().await.unwrap(), ["series-a"]);

    // A subsequent complete snapshot may legitimately be empty and remove old rows.
    mock.phase.store(3, Ordering::Relaxed);
    time::timeout(Duration::from_secs(8), async {
        while ratings_count().await.unwrap() != 1 || !motion().await.unwrap().is_empty() {
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(title_count().await.unwrap(), 0);
    let score: f64 = sqlx::query_scalar("SELECT score FROM ext_rating WHERE book_id='book-b'")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(score, 2.1);
    stop.send(true).unwrap();
    runner.await.unwrap();
}

#[tokio::test]
async fn ratings_refresh_status_limits_reader_fields_and_hides_upstream_errors() {
    let mock = upstream().await;
    let temp = tempfile::tempdir().unwrap();
    let app = build_app_router(state(temp.path(), Some(&mock.address)).await);
    let path = "/api/ext/ratings/refresh/status";
    let reader = get(&app, path).await;
    assert_eq!(
        reader,
        json!({"running":false,"forced":true,"failed":true,"newest_fetch_at":100})
    );

    let admin = request(&app, Method::GET, path, Some(ADMIN_KEY)).await;
    assert_eq!(admin.status(), StatusCode::OK);
    assert_eq!(admin.headers()[header::CACHE_CONTROL], "no-store");
    let bytes = admin.into_body().collect().await.unwrap().to_bytes();
    let admin: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(admin["galleries"], 123);
    assert_eq!(admin["last"]["changed"], 9);
    assert_eq!(admin["last_error"], "private job error");
    assert_eq!(admin["future_internal_field"], "private");

    mock.phase.store(5, Ordering::Relaxed);
    for (key, detail) in [
        (READER_KEY, "Scraper request failed"),
        (ADMIN_KEY, "private upstream error"),
    ] {
        let response = request(&app, Method::GET, path, Some(key)).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data, json!({"detail":detail}));
    }
}
