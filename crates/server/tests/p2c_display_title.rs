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
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time};
use tower::ServiceExt;

const ADMIN_KEY: &str = "p2c-admin-fixture";
const READER_KEY: &str = "p2c-reader-fixture";
const BOOK_PATH: &str = "/api/books/book-a/display-title";
const SERIES_PATH: &str = "/api/series/series-a/display-title";

#[derive(Debug, PartialEq)]
struct Write {
    method: Method,
    path: String,
    body: Option<Value>,
}

#[derive(Default)]
struct ScraperData {
    writes: Vec<Write>,
    manual: BTreeMap<String, String>,
}

impl ScraperData {
    fn display_title(&self, path: &str, automatic: &str) -> Value {
        match self.manual.get(path) {
            Some(title) => json!({"zh": title, "source": "manual"}),
            None => json!({"zh": automatic, "source": "ehentai"}),
        }
    }
}

async fn scraper_response(
    State(state): State<Arc<Mutex<ScraperData>>>,
    request: Request,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let body: Option<Value> = (!bytes.is_empty()).then(|| serde_json::from_slice(&bytes).unwrap());
    let mut data = state.lock().unwrap();
    match (method.clone(), path.as_str()) {
        (Method::GET, "/api/ratings" | "/api/motion") => Json(json!({})).into_response(),
        (Method::GET, "/api/display-titles") => Json(json!({
            "version": "p2c-fixture",
            "books": {"book-a": data.display_title(BOOK_PATH, "单本自动译名")},
            "series": {"series-a": data.display_title(SERIES_PATH, "系列自动译名")},
        }))
        .into_response(),
        (Method::PUT | Method::DELETE, BOOK_PATH | SERIES_PATH) => {
            if method == Method::PUT {
                data.manual.insert(
                    path.clone(),
                    body.as_ref().unwrap()["zh"].as_str().unwrap().to_owned(),
                );
            } else {
                data.manual.remove(&path);
            }
            let automatic = if path == BOOK_PATH {
                "单本自动译名"
            } else {
                "系列自动译名"
            };
            let title = data.display_title(&path, automatic);
            data.writes.push(Write { method, path, body });
            Json(json!({"display_title": title})).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

struct Harness {
    state: AppState,
    app: Router,
    scraper: Arc<Mutex<ScraperData>>,
    scraper_task: tokio::task::JoinHandle<()>,
    _temp: tempfile::TempDir,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.scraper_task.abort();
    }
}

impl Harness {
    async fn new() -> Self {
        Self::with_scraper(true).await
    }

    async fn with_scraper(configured: bool) -> Self {
        let scraper = Arc::new(Mutex::new(ScraperData::default()));
        let upstream = Router::new()
            .fallback(scraper_response)
            .with_state(scraper.clone());
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        config.database.path = temp.path().join("test.sqlite");
        config.storage.cache_dir = temp.path().join("cache");
        if configured {
            config.ext.base_url = Some(format!("http://{}", tcp.local_addr().unwrap()));
        }
        config.ext.sync_interval_secs = 3600;

        let pools = DbPools::connect(&config.database).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO library(id,name,root) VALUES ('lib','合成书库','/fixtures/lib');
             INSERT INTO series(id,library_id,name,path,file_last_modified)
             VALUES ('series-a','lib','系列原名','/fixtures/lib/series','2026-01-01');
             INSERT INTO series_metadata(series_id,title,title_sort)
             VALUES ('series-a','系列原名','系列原名');
             INSERT INTO book(id,series_id,library_id,name,path,file_last_modified)
             VALUES ('book-a','series-a','lib','单本原名','/fixtures/lib/series/book.cbz','2026-01-01');
             INSERT INTO book_metadata(book_id,title) VALUES ('book-a','单本原名');
             INSERT INTO user(id,email,password_hash,shared_all_libraries)
             VALUES ('admin','p2c-admin@example.test','fixture',1),
                    ('reader','p2c-reader@example.test','fixture',1);
             INSERT INTO user_role VALUES ('admin','ADMIN'), ('reader','PAGE_STREAMING');",
        )
        .execute(&pools.writer)
        .await
        .unwrap();
        for (id, key) in [("admin", ADMIN_KEY), ("reader", READER_KEY)] {
            sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES (?,?,?)")
                .bind(id)
                .bind(id)
                .bind(sha512_hex(key))
                .execute(&pools.writer)
                .await
                .unwrap();
        }
        let state = AppState::new(config, pools);
        let app = build_app_router(state.clone());
        let scraper_task = tokio::spawn(async move { axum::serve(tcp, upstream).await.unwrap() });
        Self {
            state,
            app,
            scraper,
            scraper_task,
            _temp: temp,
        }
    }

    async fn send(
        &self,
        method: Method,
        upstream_path: &str,
        key: Option<&str>,
        json: Option<Value>,
    ) -> Response {
        let path = upstream_path.replacen("/api/", "/api/ext/", 1);
        let mut request = Request::builder().method(method).uri(path);
        if let Some(key) = key {
            request = request.header("X-API-Key", key);
        }
        let body = if let Some(json) = json {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(json.to_string())
        } else {
            Body::empty()
        };
        self.app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap()
    }

    async fn expect_cached_title(&self, entity: &str, id: &str, title: &str, source: &str) {
        time::timeout(Duration::from_secs(5), async {
            loop {
                let cached: Option<(String, String)> = sqlx::query_as(
                    "SELECT title, source FROM display_title WHERE entity=? AND target_id=?",
                )
                .bind(entity)
                .bind(id)
                .fetch_optional(&self.state.pools.reader)
                .await
                .unwrap();
                if cached
                    .as_ref()
                    .is_some_and(|(t, s)| t == title && s == source)
                {
                    return;
                }
                time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{entity}/{id} 的缓存没有更新为 {title}（{source}）"));
    }
}

async fn assert_title(response: Response, title: &str, source: &str) {
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["display_title"]["zh"], title);
    assert_eq!(parsed["display_title"]["source"], source);
}

#[tokio::test]
async fn display_title_writes_require_admin_for_books_and_series() {
    let fixture = Harness::new().await;
    for path in [BOOK_PATH, SERIES_PATH] {
        for (method, body) in [
            (Method::PUT, Some(json!({"zh": "手改译名"}))),
            (Method::DELETE, None),
        ] {
            for (key, status) in [
                (None, StatusCode::UNAUTHORIZED),
                (Some(READER_KEY), StatusCode::FORBIDDEN),
            ] {
                let response = fixture.send(method.clone(), path, key, body.clone()).await;
                assert_eq!(response.status(), status, "{method} {path}");
            }
        }
    }
    assert!(fixture.scraper.lock().unwrap().writes.is_empty());
}

#[tokio::test]
async fn display_title_put_and_delete_forward_and_refresh_both_cached_titles() {
    let fixture = Harness::new().await;
    let (stop, shutdown) = watch::channel(false);
    let runner = tokio::spawn(komga_server::m5_ext::run(fixture.state.clone(), shutdown));

    let targets = [
        (BOOK_PATH, "book", "book-a", "单本自动译名", "单本手改译名"),
        (
            SERIES_PATH,
            "series",
            "series-a",
            "系列自动译名",
            "系列手改译名",
        ),
    ];
    for (_, entity, id, automatic, _) in targets {
        fixture
            .expect_cached_title(entity, id, automatic, "ehentai")
            .await;
    }

    let mut expected = Vec::new();
    for (path, entity, id, automatic, manual) in targets {
        let payload = json!({"zh": manual});
        let saved = fixture
            .send(Method::PUT, path, Some(ADMIN_KEY), Some(payload.clone()))
            .await;
        assert_title(saved, manual, "manual").await;
        fixture
            .expect_cached_title(entity, id, manual, "manual")
            .await;
        expected.push(Write {
            method: Method::PUT,
            path: path.to_owned(),
            body: Some(payload),
        });

        let restored = fixture
            .send(Method::DELETE, path, Some(ADMIN_KEY), None)
            .await;
        assert_title(restored, automatic, "ehentai").await;
        fixture
            .expect_cached_title(entity, id, automatic, "ehentai")
            .await;
        expected.push(Write {
            method: Method::DELETE,
            path: path.to_owned(),
            body: None,
        });
    }

    assert_eq!(fixture.scraper.lock().unwrap().writes, expected);
    stop.send(true).unwrap();
    runner.await.unwrap();
}

#[tokio::test]
async fn display_title_writes_return_503_when_scraper_is_not_configured() {
    let fixture = Harness::with_scraper(false).await;
    for path in [BOOK_PATH, SERIES_PATH] {
        for (method, body) in [
            (Method::PUT, Some(json!({"zh": "手改译名"}))),
            (Method::DELETE, None),
        ] {
            let response = fixture
                .send(method.clone(), path, Some(ADMIN_KEY), body)
                .await;
            assert_eq!(
                response.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{method} {path}"
            );
            // 非管理员仍先被拒，不泄露采集器配置状态以外的信息。
            let denied = fixture
                .send(method.clone(), path, Some(READER_KEY), None)
                .await;
            assert_eq!(denied.status(), StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
}

async fn page_list(fixture: &Harness, query: &str) -> Vec<Value> {
    let request = Request::builder()
        .uri(format!("/api/v1/books/book-a/pages{query}"))
        .header("X-API-Key", READER_KEY)
        .body(Body::empty())
        .unwrap();
    let response = fixture.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn page_list_adds_analysis_fields_only_when_requested() {
    let fixture = Harness::with_scraper(false).await;
    sqlx::raw_sql(
        "INSERT INTO media(book_id,media_type,status,page_count) VALUES ('book-a','application/zip','READY',3);
         INSERT INTO book_page(book_id,page_number,file_name,media_type,width,height,file_size,is_color,is_ad_suspect)
         VALUES ('book-a',1,'001.jpg','image/jpeg',800,1200,2048,1,0),
                ('book-a',2,'002.jpg','image/jpeg',800,1200,NULL,0,1),
                ('book-a',3,'003.jpg','image/jpeg',NULL,NULL,4096,NULL,NULL);",
    )
    .execute(&fixture.state.pools.writer)
    .await
    .unwrap();

    // Komga 兼容形状：不带参数（或显式 false）时字段集合不变。
    let expected = json!([
        {"number":1,"fileName":"001.jpg","mediaType":"image/jpeg","width":800,"height":1200,"sizeBytes":2048,"size":"2048 B"},
        {"number":2,"fileName":"002.jpg","mediaType":"image/jpeg","width":800,"height":1200,"sizeBytes":null,"size":""},
        {"number":3,"fileName":"003.jpg","mediaType":"image/jpeg","width":null,"height":null,"sizeBytes":4096,"size":"4096 B"}
    ]);
    for query in ["", "?analysis=false"] {
        let pages = page_list(&fixture, query).await;
        assert_eq!(Value::Array(pages), expected, "{query}");
    }

    let analysed = page_list(&fixture, "?analysis=true").await;
    assert_eq!(analysed[0]["isColor"], true);
    assert_eq!(analysed[0]["isAdSuspect"], false);
    assert_eq!(analysed[1]["isColor"], false);
    assert_eq!(analysed[1]["isAdSuspect"], true);
    // 未分析的页不带标记字段。
    assert!(analysed[2].get("isColor").is_none());
    assert!(analysed[2].get("isAdSuspect").is_none());
    for (page, original) in analysed.iter().zip(expected.as_array().unwrap()) {
        for (key, value) in original.as_object().unwrap() {
            assert_eq!(&page[key], value, "{key}");
        }
    }
}
