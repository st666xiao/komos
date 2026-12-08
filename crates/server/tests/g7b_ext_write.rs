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
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::watch, time};
use tower::ServiceExt;

const READER_KEY: &str = "g7b-reader-fixture";
const ADMIN_KEY: &str = "g7b-admin-fixture";
const RESTRICTED_ADMIN_KEY: &str = "g7b-restricted-admin-fixture";

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct RecordedCall {
    method: String,
    path: String,
    query: Option<String>,
    body: Option<Value>,
}

type QueuedError = (StatusCode, &'static str, String);

#[derive(Clone)]
struct MockState {
    phase: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    next_error: Arc<Mutex<VecDeque<QueuedError>>>,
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
        phase: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(AtomicUsize::new(0)),
        calls: Arc::new(Mutex::new(Vec::new())),
        next_error: Arc::new(Mutex::new(VecDeque::new())),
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
    mock.requests.fetch_add(1, Ordering::Relaxed);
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

    let is_sync_snapshot = matches!(
        path.as_str(),
        "/api/ratings" | "/api/display-titles" | "/api/motion"
    );
    if !is_sync_snapshot
        && let Some((status, ct, msg)) = mock.next_error.lock().unwrap().pop_front()
    {
        return (status, [(header::CONTENT_TYPE, ct)], msg).into_response();
    }

    let phase = mock.phase.load(Ordering::Relaxed);
    let payload = match (method, path.as_str()) {
        (Method::GET, "/api/ratings") if phase == 0 => json!({
            "book-a": {"eh": 4.2, "eh_fav": 10}
        }),
        (Method::GET, "/api/ratings") => json!({
            "book-a": {"eh": 4.9, "eh_fav": 99, "dl": 4.8, "dl_count": 30}
        }),
        (Method::GET, "/api/display-titles") if phase == 0 => json!({
            "version": "v1",
            "books": {"book-a": {"zh": "夏日尾声", "source": "manual"}},
            "series": {"series-a": {"zh": "系列译名甲", "source": "manual"}}
        }),
        (Method::GET, "/api/display-titles") => json!({
            "version": "v2",
            "books": {"book-a": {"zh": "夏日尾声·改", "source": "ehentai"}},
            "series": {"series-a": {"zh": "系列译名甲·新版", "source": "bangumi"}}
        }),
        (Method::GET, "/api/motion") => json!({}),
        (Method::POST, "/api/books/book-a/match") => json!({
            "matched": true,
            "gid": 12345,
            "token": "abcdef1234",
            "url": "https://e-hentai.org/g/12345/abcdef1234/",
            "rating": 4.7,
            "category": "Doujinshi",
            "posted": "2024-01-01",
            "tags": [
                {"namespace": "artist", "value": "mock_artist"},
                {"namespace": "group", "value": "mock_circle"},
                {"namespace": "female", "value": "glasses"}
            ]
        }),
        (Method::POST, "/api/books/book-a/bind") => json!({
            "matched": true,
            "gid": 67890,
            "token": "deadbeef00",
            "url": "https://e-hentai.org/g/67890/deadbeef00/",
            "rating": 4.85,
            "category": "Manga",
            "posted": "2024-05-02",
            "tags": [
                {"namespace": "artist", "value": "bound_artist"},
                {"namespace": "group", "value": "bound_circle"}
            ]
        }),
        (Method::POST, "/api/books/book-a/refresh") => json!({
            "matched": true,
            "gid": 67890,
            "token": "deadbeef00",
            "url": "https://e-hentai.org/g/67890/deadbeef00/",
            "rating": 4.95,
            "tags": [
                {"namespace": "artist", "value": "refreshed_artist"}
            ]
        }),
        (Method::DELETE, "/api/books/book-a/binding") => json!({
            "matched": false
        }),
        (Method::POST, "/api/books/book-a/dlsite/match") => json!({
            "matched": true,
            "workno": "RJ01234567",
            "rating": 4.8
        }),
        (Method::POST, "/api/books/book-a/dlsite/bind") => json!({
            "matched": true,
            "workno": "RJ01234567",
            "rating": 4.8
        }),
        (Method::POST, "/api/books/book-a/dlsite/refresh") => json!({
            "matched": true,
            "workno": "RJ01234567",
            "rating": 4.9
        }),
        (Method::DELETE, "/api/books/book-a/dlsite") => json!({
            "matched": false
        }),
        (Method::POST, "/api/series/series-a/bangumi/match") => json!({
            "matched": true,
            "id": 424242,
            "rating": 8.4
        }),
        (Method::POST, "/api/series/series-a/bangumi/bind") => json!({
            "matched": true,
            "id": 424242,
            "rating": 8.6
        }),
        (Method::POST, "/api/series/series-a/bangumi/refresh") => json!({
            "matched": true,
            "id": 424242,
            "rating": 8.7
        }),
        (Method::DELETE, "/api/series/series-a/bangumi") => json!({
            "matched": false
        }),
        (Method::GET, "/api/unmatched") => json!([
            {
                "source": "ehentai",
                "target_id": "book-a",
                "book_id": "book-a",
                "reason": "needs_review",
                "at": 1732700000,
                "candidates": [
                    {
                        "gid": 1001,
                        "token": "aaa",
                        "title": "Candidate EH",
                        "thumb": "https://ehgt.org/t/10/01/cover.jpg",
                        "score": 0.78
                    },
                    {
                        "gid": 1002,
                        "token": "bbb",
                        "title": "Bad URL EH",
                        "thumb": "http://127.0.0.1/bad.png",
                        "score": 0.65
                    }
                ]
            },
            {
                "source": "dlsite",
                "target_id": "book-deleted",
                "reason": "needs_review",
                "at": 1732699900,
                "candidates": []
            },
            {
                "source": "dlsite",
                "target_id": "book-restricted",
                "reason": "needs_review",
                "at": 1732699800,
                "candidates": [
                    {
                        "workno": "RJ111111",
                        "title": "Restricted DL",
                        "cover": "//img.dlsite.jp/modpub/images2/work/doujin/RJ111111_img_main.jpg",
                        "score": 0.72
                    }
                ]
            },
            {
                "source": "bangumi",
                "target_id": "series-a",
                "reason": "needs_review",
                "at": 1732699700,
                "candidates": [
                    {
                        "id": 555,
                        "title": "Candidate BGM",
                        "cover": "https://lain.bgm.tv/pic/cover/l/55/55/555.jpg",
                        "score": 0.71
                    }
                ]
            },
            {
                "source": "bangumi",
                "target_id": "series-missing",
                "reason": "no_results",
                "at": 1732699600,
                "candidates": []
            }
        ]),
        (Method::GET, "/api/unmatched/count") => json!({
            "ehentai": 1,
            "dlsite": 1,
            "bangumi": 1,
            "total": 3
        }),
        (Method::GET, "/api/idle-match/status") => json!({
            "running": true,
            "paused": false,
            "processed_today": 12,
            "remaining": 40
        }),
        (Method::POST, "/api/idle-match/pause") => json!({
            "paused": true,
            "hours": body.as_ref().and_then(|v| v.get("hours")).and_then(Value::as_i64).unwrap_or(0)
        }),
        (Method::POST, "/api/idle-match/resume") => json!({
            "paused": false
        }),
        (Method::POST, "/api/idle-match/run-now") => json!({
            "triggered": true
        }),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(payload).into_response()
}

async fn setup_state(
    dir: &std::path::Path,
    config_url: Option<&str>,
    sync_interval_secs: u64,
) -> AppState {
    let mut config = AppConfig::default();
    config.database.path = dir.join("test.sqlite");
    config.storage.cache_dir = dir.join("cache");
    config.ext.base_url = config_url.map(str::to_owned);
    config.ext.sync_interval_secs = sync_interval_secs;
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO library(id,name,root) VALUES('a','A','/fixtures/a');
         INSERT INTO series(id,library_id,name,path,file_last_modified,oneshot,deleted_at) VALUES
            ('series-a','a','(C103) [社团甲] 系列名原名','/fixtures/a/series-a','2026-01-01',0,NULL),
            ('series-restricted','a','Restricted Series','/fixtures/a/series-restricted','2026-01-01',0,NULL),
            ('series-deleted','a','Deleted Series','/fixtures/a/series-deleted','2026-01-01',0,'2026-01-02');
         INSERT INTO series_metadata(series_id,title,title_sort,age_rating,language) VALUES
            ('series-a','海港町物语','海港町物语',NULL,'ja'),
            ('series-restricted','Restricted Series','Restricted Series',18,'ja'),
            ('series-deleted','Deleted Series','Deleted Series',NULL,'ja');
         INSERT INTO series_alternate_title(series_id,label,title,ord) VALUES
            ('series-a','ja','港町ものがたり',0);
         INSERT INTO book(id,series_id,library_id,name,path,file_last_modified,deleted_at) VALUES
            ('book-a','series-a','a','(C103) [社团甲 (画师乙)] 夏の終わりに [中国翻訳]','/fixtures/a/series-a/(C103) [社团甲 (画师乙)] 夏の終わりに [中国翻訳].cbz','2026-01-01',NULL),
            ('book-restricted','series-restricted','a','Restricted Book','/fixtures/a/series-restricted/r.cbz','2026-01-01',NULL),
            ('book-deleted','series-a','a','Deleted Book','/fixtures/a/series-a/deleted.cbz','2026-01-01','2026-01-02');
         INSERT INTO book_metadata(book_id,title) VALUES
            ('book-a','夏之终焉 本地标题'),
            ('book-restricted','Restricted Book Title'),
            ('book-deleted','Deleted Book Title');
         INSERT INTO media(book_id,media_type,status,page_count) VALUES
            ('book-a','application/zip','READY',32),
            ('book-restricted','application/zip','READY',24),
            ('book-deleted','application/zip','READY',12);
         INSERT INTO display_title(entity,target_id,title,source) VALUES
            ('book','book-a','夏日尾声','manual'),
            ('series','series-a','系列译名甲','manual');
         INSERT INTO user(id,email,password_hash,shared_all_libraries,age_restriction,age_restriction_allow_only) VALUES
            ('reader','reader@example.invalid','fixture',1,NULL,NULL),
            ('admin','admin@example.invalid','fixture',1,NULL,NULL),
            ('restricted-admin','radmin@example.invalid','fixture',1,15,0);
         INSERT INTO user_role VALUES
            ('reader','PAGE_STREAMING'),
            ('admin','ADMIN'),
            ('restricted-admin','ADMIN');",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for (id, key) in [
        ("reader", READER_KEY),
        ("admin", ADMIN_KEY),
        ("restricted-admin", RESTRICTED_ADMIN_KEY),
    ] {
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

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    key: Option<&str>,
    body: Option<Value>,
) -> Response {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        builder = builder.header("X-API-Key", key);
    }
    let body = match body {
        Some(val) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(val.to_string())
        }
        None => Body::empty(),
    };
    app.clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

async fn json_body(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn ext_write_acl_validation_id_guards_and_unmatched_enrichment() {
    let mock = upstream().await;
    let temp = tempfile::tempdir().unwrap();
    let state = setup_state(temp.path(), Some(&mock.address), 3600).await;
    let app = build_app_router(state.clone());

    // 1. Unauthenticated -> 401; non-admin reader -> 403 on all write/queue/idle-match routes.
    let before = mock.state.requests.load(Ordering::Relaxed);
    let reader_cases: Vec<(Method, &str, Option<Value>)> = vec![
        (Method::POST, "/api/ext/books/book-a/match", None),
        (
            Method::POST,
            "/api/ext/books/book-a/bind",
            Some(json!({"gallery": "12345/abcdef1234"})),
        ),
        (Method::DELETE, "/api/ext/books/book-a/binding", None),
        (Method::POST, "/api/ext/books/book-a/refresh", None),
        (Method::POST, "/api/ext/books/book-a/dlsite/match", None),
        (
            Method::POST,
            "/api/ext/books/book-a/dlsite/bind",
            Some(json!({"work": "RJ01234567"})),
        ),
        (Method::POST, "/api/ext/books/book-a/dlsite/refresh", None),
        (Method::DELETE, "/api/ext/books/book-a/dlsite", None),
        (Method::POST, "/api/ext/series/series-a/bangumi/match", None),
        (
            Method::POST,
            "/api/ext/series/series-a/bangumi/bind",
            Some(json!({"subject": "424242"})),
        ),
        (
            Method::POST,
            "/api/ext/series/series-a/bangumi/refresh",
            None,
        ),
        (Method::DELETE, "/api/ext/series/series-a/bangumi", None),
        (Method::GET, "/api/ext/unmatched", None),
        (Method::GET, "/api/ext/unmatched/count", None),
        (Method::GET, "/api/ext/idle-match/status", None),
        (
            Method::POST,
            "/api/ext/idle-match/pause",
            Some(json!({"hours": 24})),
        ),
        (Method::POST, "/api/ext/idle-match/resume", None),
        (Method::POST, "/api/ext/idle-match/run-now", None),
    ];
    assert_eq!(
        send(
            &app,
            Method::POST,
            "/api/ext/books/book-a/match",
            None,
            None
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    for (method, path, body) in &reader_cases {
        let resp = send(&app, method.clone(), path, Some(READER_KEY), body.clone()).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {path}");
    }
    assert_eq!(mock.state.requests.load(Ordering::Relaxed), before);

    // 2. Missing, restricted, deleted, and malformed IDs -> 404 (no upstream calls).
    let long_id = format!("/api/ext/books/{}/match", "a".repeat(65));
    let id_404_cases: Vec<(Method, &str, &str, Option<Value>)> = vec![
        (
            Method::POST,
            "/api/ext/books/missing-book/match",
            ADMIN_KEY,
            None,
        ),
        (
            Method::POST,
            "/api/ext/series/missing-series/bangumi/match",
            ADMIN_KEY,
            None,
        ),
        (
            Method::POST,
            "/api/ext/books/book-deleted/match",
            ADMIN_KEY,
            None,
        ),
        (
            Method::DELETE,
            "/api/ext/series/series-deleted/bangumi",
            ADMIN_KEY,
            None,
        ),
        (
            Method::POST,
            "/api/ext/books/book-restricted/match",
            RESTRICTED_ADMIN_KEY,
            None,
        ),
        (
            Method::POST,
            "/api/ext/series/series-restricted/bangumi/bind",
            RESTRICTED_ADMIN_KEY,
            Some(json!({"subject": "123"})),
        ),
        (
            Method::POST,
            "/api/ext/books/book-a%2F..%2Fbook-b/match",
            ADMIN_KEY,
            None,
        ),
        (Method::POST, "/api/ext/books/bad$id/match", ADMIN_KEY, None),
        (Method::POST, long_id.as_str(), ADMIN_KEY, None),
    ];
    for (method, path, key, body) in id_404_cases {
        let resp = send(&app, method.clone(), path, Some(key), body).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert_eq!(mock.state.requests.load(Ordering::Relaxed), before);

    // 3. Input validation -> 400 (no upstream calls).
    let over_512 = "x".repeat(513);
    let validation_400_cases: Vec<(Method, &str, Option<Value>)> = vec![
        (Method::POST, "/api/ext/books/book-a/bind", Some(json!({}))),
        (
            Method::POST,
            "/api/ext/books/book-a/bind",
            Some(json!({"gallery": "   "})),
        ),
        (
            Method::POST,
            "/api/ext/books/book-a/bind",
            Some(json!({"gallery": "123/abc", "extra": true})),
        ),
        (
            Method::POST,
            "/api/ext/books/book-a/bind",
            Some(json!({"gallery": over_512})),
        ),
        (
            Method::POST,
            "/api/ext/books/book-a/dlsite/bind",
            Some(json!({"work": over_512})),
        ),
        (
            Method::POST,
            "/api/ext/books/book-a/dlsite/bind",
            Some(json!({"gallery": "RJ123456"})),
        ),
        (
            Method::POST,
            "/api/ext/series/series-a/bangumi/bind",
            Some(json!({"subject": ""})),
        ),
        (
            Method::POST,
            "/api/ext/series/series-a/bangumi/bind",
            Some(json!({"subject": over_512})),
        ),
        (
            Method::POST,
            "/api/ext/idle-match/pause",
            Some(json!({"hours": 0})),
        ),
        (
            Method::POST,
            "/api/ext/idle-match/pause",
            Some(json!({"hours": 169})),
        ),
        (
            Method::POST,
            "/api/ext/idle-match/pause",
            Some(json!({"hours": 24, "extra": 1})),
        ),
        (Method::GET, "/api/ext/unmatched?source=invalid", None),
    ];
    for (method, path, body) in validation_400_cases {
        let resp = send(&app, method.clone(), path, Some(ADMIN_KEY), body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{method} {path}");
    }
    assert_eq!(mock.state.requests.load(Ordering::Relaxed), before);

    // 4. Server-assembled match payloads ignore client-spoofed fields.
    let eh_match = send(
        &app,
        Method::POST,
        "/api/ext/books/book-a/match",
        Some(ADMIN_KEY),
        Some(json!({"titles": ["client-spoof"], "pages": 999, "language": "english"})),
    )
    .await;
    assert_eq!(eh_match.status(), StatusCode::OK);
    assert_eq!(json_body(eh_match).await["gid"], 12345);

    let dl_match = send(
        &app,
        Method::POST,
        "/api/ext/books/book-a/dlsite/match",
        Some(ADMIN_KEY),
        Some(json!({"titles": ["client-spoof"]})),
    )
    .await;
    assert_eq!(dl_match.status(), StatusCode::OK);

    let bgm_match = send(
        &app,
        Method::POST,
        "/api/ext/series/series-a/bangumi/match",
        Some(ADMIN_KEY),
        Some(json!({"titles": ["client-spoof"]})),
    )
    .await;
    assert_eq!(bgm_match.status(), StatusCode::OK);

    {
        let calls = mock.state.calls.lock().unwrap();
        let eh_call = calls
            .iter()
            .find(|c| c.path == "/api/books/book-a/match")
            .unwrap();
        let eh_body = eh_call.body.as_ref().unwrap();
        let eh_titles: Vec<&str> = eh_body["titles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!eh_titles.contains(&"client-spoof"));
        assert!(eh_titles.contains(&"夏日尾声"), "{eh_titles:?}");
        assert!(eh_titles.contains(&"夏之终焉 本地标题"), "{eh_titles:?}");
        assert!(
            eh_titles.iter().any(|t| t.contains("夏の終わりに")),
            "{eh_titles:?}"
        );
        assert_eq!(eh_body["pages"], 32);
        assert_eq!(eh_body["language"], "chinese");

        let dl_call = calls
            .iter()
            .find(|c| c.path == "/api/books/book-a/dlsite/match")
            .unwrap();
        let dl_titles: Vec<&str> = dl_call.body.as_ref().unwrap()["titles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!dl_titles.contains(&"client-spoof"));
        assert!(dl_titles.contains(&"夏日尾声"));

        let bgm_call = calls
            .iter()
            .find(|c| c.path == "/api/series/series-a/bangumi/match")
            .unwrap();
        let bgm_titles: Vec<&str> = bgm_call.body.as_ref().unwrap()["titles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!bgm_titles.contains(&"client-spoof"));
        assert!(bgm_titles.contains(&"海港町物语"), "{bgm_titles:?}");
        assert!(bgm_titles.contains(&"系列译名甲"), "{bgm_titles:?}");
        assert!(bgm_titles.contains(&"港町ものがたり"), "{bgm_titles:?}");
    }

    // 5. E-Hentai tag cache persisted on match/bind/refresh and cleared on unbind.
    let eh_bind = send(
        &app,
        Method::POST,
        "/api/ext/books/book-a/bind",
        Some(ADMIN_KEY),
        Some(json!({"gallery": "https://e-hentai.org/g/67890/deadbeef00/"})),
    )
    .await;
    assert_eq!(eh_bind.status(), StatusCode::OK);
    let artist: String = sqlx::query_scalar(
        "SELECT value FROM ext_book_tag WHERE book_id='book-a' AND namespace='artist'",
    )
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(artist, "bound_artist");

    let eh_refresh = send(
        &app,
        Method::POST,
        "/api/ext/books/book-a/refresh",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(eh_refresh.status(), StatusCode::OK);
    let artist: String = sqlx::query_scalar(
        "SELECT value FROM ext_book_tag WHERE book_id='book-a' AND namespace='artist'",
    )
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(artist, "refreshed_artist");

    let eh_unbind = send(
        &app,
        Method::DELETE,
        "/api/ext/books/book-a/binding",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(eh_unbind.status(), StatusCode::OK);
    let remaining_tags: i64 =
        sqlx::query_scalar("SELECT count(*) FROM rr_book_tag WHERE book_id='book-a'")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(remaining_tags, 0);

    // 6. Remaining DLsite, Bangumi, and idle-match endpoints succeed for admin.
    for (method, path, body) in [
        (
            Method::POST,
            "/api/ext/books/book-a/dlsite/bind",
            Some(json!({"work": "RJ01234567"})),
        ),
        (Method::POST, "/api/ext/books/book-a/dlsite/refresh", None),
        (Method::DELETE, "/api/ext/books/book-a/dlsite", None),
        (
            Method::POST,
            "/api/ext/series/series-a/bangumi/bind",
            Some(json!({"subject": "424242"})),
        ),
        (
            Method::POST,
            "/api/ext/series/series-a/bangumi/refresh",
            None,
        ),
        (Method::DELETE, "/api/ext/series/series-a/bangumi", None),
        (Method::GET, "/api/ext/unmatched/count", None),
        (Method::GET, "/api/ext/idle-match/status", None),
        (
            Method::POST,
            "/api/ext/idle-match/pause",
            Some(json!({"hours": 24})),
        ),
        (Method::POST, "/api/ext/idle-match/resume", None),
        (Method::POST, "/api/ext/idle-match/run-now", None),
    ] {
        let resp = send(&app, method.clone(), path, Some(ADMIN_KEY), body).await;
        assert_eq!(resp.status(), StatusCode::OK, "{method} {path}");
    }

    // 7. /api/ext/unmatched filters deleted/missing/hidden entries, enriches fields, and rewrites candidate covers.
    let unmatched_admin = send(
        &app,
        Method::GET,
        "/api/ext/unmatched?source=all&limit=50",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(unmatched_admin.status(), StatusCode::OK);
    let items = json_body(unmatched_admin).await;
    let arr = items.as_array().unwrap();
    let ids: Vec<(&str, &str)> = arr
        .iter()
        .map(|item| {
            (
                item["source"].as_str().unwrap(),
                item["target_id"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        ids,
        vec![
            ("ehentai", "book-a"),
            ("dlsite", "book-restricted"),
            ("bangumi", "series-a")
        ]
    );
    assert_eq!(arr[0]["title"], "夏之终焉 本地标题");
    assert_eq!(arr[0]["display_title"], "夏日尾声");
    assert_eq!(arr[0]["library_id"], "a");
    assert_eq!(arr[0]["series_id"], "series-a");
    assert_eq!(arr[0]["target_kind"], "book");
    assert_eq!(arr[0]["cover_url"], "/api/v1/books/book-a/thumbnail");
    assert_eq!(
        arr[0]["candidates"][0]["thumb"],
        "/api/ext/img?url=https%3A%2F%2Fehgt.org%2Ft%2F10%2F01%2Fcover.jpg"
    );
    assert_eq!(arr[0]["candidates"][1]["thumb"], Value::Null);
    assert_eq!(
        arr[1]["candidates"][0]["cover"],
        "/api/ext/img?url=https%3A%2F%2Fimg.dlsite.jp%2Fmodpub%2Fimages2%2Fwork%2Fdoujin%2FRJ111111_img_main.jpg"
    );
    assert_eq!(arr[2]["title"], "海港町物语");
    assert_eq!(arr[2]["display_title"], "系列译名甲");
    assert_eq!(arr[2]["cover_url"], "/api/v1/series/series-a/thumbnail");
    assert_eq!(
        arr[2]["candidates"][0]["cover"],
        "/api/ext/img?url=https%3A%2F%2Flain.bgm.tv%2Fpic%2Fcover%2Fl%2F55%2F55%2F555.jpg"
    );

    // Restricted admin cannot see book-restricted in /api/ext/unmatched.
    let unmatched_restricted = send(
        &app,
        Method::GET,
        "/api/ext/unmatched?source=all",
        Some(RESTRICTED_ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(unmatched_restricted.status(), StatusCode::OK);
    let restricted_items = json_body(unmatched_restricted).await;
    let restricted_ids: Vec<&str> = restricted_items
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["target_id"].as_str().unwrap())
        .collect();
    assert_eq!(restricted_ids, vec!["book-a", "series-a"]);

    // 8. History recorded for every successful write (15 total: 4 EH + 4 DLsite + 4 BGM + 3 idle-match).
    let history = send(
        &app,
        Method::GET,
        "/api/v1/history?size=50&sort=timestamp,desc",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(history.status(), StatusCode::OK);
    let hist_json = json_body(history).await;
    let content = hist_json["content"].as_array().unwrap();
    assert_eq!(content.len(), 15, "history events: {content:?}");
    assert!(content.iter().any(|e| e["type"] == "ExtMetadataUpdated"
        && e["bookId"] == "book-a"
        && e["properties"]["source"] == "ehentai"
        && e["properties"]["action"] == "bind"
        && e["properties"]["userId"] == "admin"));
    assert!(content.iter().any(|e| e["type"] == "ExtMetadataUpdated"
        && e["seriesId"] == "series-a"
        && e["properties"]["source"] == "bangumi"
        && e["properties"]["action"] == "unbind"));
    assert!(content.iter().any(|e| e["type"] == "ExtIdleMatchUpdated"
        && e["properties"]["source"] == "idle-match"
        && e["properties"]["action"] == "pause"
        && e["properties"]["hours"] == "24"));
}

#[tokio::test]
async fn disabled_and_upstream_errors_and_sync_refresh() {
    // 1. Disabled scraper returns 503 consistently across write/queue/idle-match endpoints.
    let temp_disabled = tempfile::tempdir().unwrap();
    let app_disabled = build_app_router(setup_state(temp_disabled.path(), None, 3600).await);
    for (method, path, body) in [
        (Method::POST, "/api/ext/books/book-a/match", None),
        (
            Method::POST,
            "/api/ext/books/book-a/bind",
            Some(json!({"gallery": "123/abc"})),
        ),
        (Method::DELETE, "/api/ext/books/book-a/binding", None),
        (Method::POST, "/api/ext/books/book-a/dlsite/refresh", None),
        (
            Method::POST,
            "/api/ext/series/series-a/bangumi/bind",
            Some(json!({"subject": "42"})),
        ),
        (Method::GET, "/api/ext/unmatched", None),
        (Method::GET, "/api/ext/idle-match/status", None),
        (
            Method::POST,
            "/api/ext/idle-match/pause",
            Some(json!({"hours": 1})),
        ),
    ] {
        let resp = send(&app_disabled, method, path, Some(ADMIN_KEY), body).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(json_body(resp).await["detail"], "Scraper is not configured");
    }

    // 2. Upstream 5xx (JSON + plain text) are passed through without swallowing or writing history.
    let mock = upstream().await;
    let temp = tempfile::tempdir().unwrap();
    let state = setup_state(temp.path(), Some(&mock.address), 3600).await;
    let app = build_app_router(state.clone());

    mock.state.next_error.lock().unwrap().push_back((
        StatusCode::SERVICE_UNAVAILABLE,
        "application/json",
        json!({"detail": "E 站暂时封禁了当前出口 IP"}).to_string(),
    ));
    let banned = send(
        &app,
        Method::POST,
        "/api/ext/books/book-a/match",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(banned.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        json_body(banned).await["detail"],
        "E 站暂时封禁了当前出口 IP"
    );

    mock.state.next_error.lock().unwrap().push_back((
        StatusCode::INTERNAL_SERVER_ERROR,
        "text/plain",
        "internal boom".to_owned(),
    ));
    let err_500 = send(
        &app,
        Method::POST,
        "/api/ext/books/book-a/dlsite/refresh",
        Some(ADMIN_KEY),
        None,
    )
    .await;
    assert_eq!(err_500.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(json_body(err_500).await["detail"], "internal boom");

    let hist_count: i64 = sqlx::query_scalar("SELECT count(*) FROM historical_event")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(hist_count, 0);

    // 3. Write success triggers immediate m5_ext::run mirror sync without waiting 3600s.
    let (stop, shutdown) = watch::channel(false);
    let runner = tokio::spawn(komga_server::m5_ext::run(state.clone(), shutdown));

    time::timeout(Duration::from_secs(5), async {
        loop {
            let score: Option<f64> = sqlx::query_scalar(
                "SELECT score FROM ext_rating WHERE book_id='book-a' AND source='ehentai'",
            )
            .fetch_optional(&state.pools.reader)
            .await
            .unwrap();
            if score == Some(4.2) {
                break;
            }
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    mock.state.phase.store(1, Ordering::Relaxed);
    let bind_resp = send(
        &app,
        Method::POST,
        "/api/ext/books/book-a/bind",
        Some(ADMIN_KEY),
        Some(json!({"gallery": "67890/deadbeef00"})),
    )
    .await;
    assert_eq!(bind_resp.status(), StatusCode::OK);

    time::timeout(Duration::from_secs(5), async {
        loop {
            let score: Option<f64> = sqlx::query_scalar(
                "SELECT score FROM ext_rating WHERE book_id='book-a' AND source='ehentai'",
            )
            .fetch_optional(&state.pools.reader)
            .await
            .unwrap();
            let title: Option<String> = sqlx::query_scalar(
                "SELECT title FROM display_title WHERE entity='book' AND target_id='book-a'",
            )
            .fetch_optional(&state.pools.reader)
            .await
            .unwrap();
            if score == Some(4.9) && title.as_deref() == Some("夏日尾声·改") {
                break;
            }
            time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    stop.send(true).unwrap();
    runner.await.unwrap();
}
