use axum::{
    Json, Router,
    body::Body,
    extract::Path,
    http::{Method, Request, StatusCode, header},
    routing::get,
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::path::Path as StdPath;
use tokio::net::TcpListener;
use tower::ServiceExt;

const ADMIN_KEY: &str = "l4d-admin-key";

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
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, json)
}

async fn setup_server(dir: &StdPath) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.join("app.sqlite")},
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    config.novel.enabled = true;
    config.novel.allow_private_networks = true;
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    state
        .auth_repo
        .create_user(
            "admin",
            "admin@example.invalid",
            "unused",
            &[Role::Admin, Role::PageStreaming, Role::FileDownload],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("k-admin", "admin", &sha512_hex(ADMIN_KEY), "admin")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

async fn import_sources(app: &Router, sources: Value) -> Value {
    let (st, prev) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/preview",
        ADMIN_KEY,
        Some(json!({ "json": sources.to_string() })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "preview failed: {prev}");
    let preview_id = prev["previewId"].as_str().unwrap();
    let (st, conf) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/confirm",
        ADMIN_KEY,
        Some(json!({
            "previewId": preview_id,
            "duplicateStrategy": "overwrite",
            "testAfterImport": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "confirm failed: {conf}");
    conf
}

async fn collect_sse_frames(app: &Router, path: &str) -> Vec<(String, Value)> {
    let req = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header("X-API-Key", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    let mut frames = Vec::new();
    for block in text.split("\n\n") {
        let mut ev_type = String::new();
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                ev_type = ev.trim().to_string();
            } else if let Some(d) = line.strip_prefix("data:") {
                data_lines.push(d.trim());
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&data_lines.join("\n")) {
            frames.push((ev_type, val));
        }
    }
    frames
}

const LAST: &str = "第144章 灰雾之上";

/// Seven sources know 《雾都》 by 墨鱼; `noisy` writes site text as the author of the same book and
/// `other` has an unrelated book with the same title.
async fn start_site() -> String {
    let router = Router::new()
        .route(
            "/api/search/{site}",
            get(|Path(site): Path<String>| async move {
                let author = match site.as_str() {
                    "noisy" => "全文免费阅读",
                    "other" => "小作者",
                    _ => "作者：墨鱼",
                };
                let last = if site == "other" {
                    "第9章 山村少年"
                } else {
                    LAST
                };
                Json(json!({ "items": [{
                    "name": "雾都", "author": author, "lastChapter": last,
                    "bookUrl": format!("/book/{site}"),
                }] }))
            }),
        )
        .route(
            "/book/{site}",
            get(|Path(site): Path<String>| async move {
                let author = match site.as_str() {
                    "noisy" => "全文免费阅读",
                    "other" => "小作者",
                    _ => "墨鱼",
                };
                let html = format!(
                    r#"<html><h1 class="title">雾都</h1><div class="author">{author}</div>
                    <a class="toc" href="/book/{site}/toc">目录</a></html>"#
                );
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/book/{site}/toc",
            get(|Path(site): Path<String>| async move {
                let last = if site == "other" {
                    "第9章 山村少年"
                } else {
                    LAST
                };
                let html = format!(
                    r#"<ul id="toc"><li><a href="/book/{site}/ch/1">第1章 绯红之月</a></li>
                    <li><a href="/book/{site}/ch/2">{last}</a></li></ul>"#
                );
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

fn source(base: &str, site: &str) -> Value {
    json!({
        "bookSourceName": site,
        "bookSourceUrl": format!("{base}#{site}"),
        "concurrentRate": "0",
        "enabled": true,
        "searchUrl": format!("{base}/api/search/{site}?q={{{{key}}}}"),
        "ruleSearch": {
            "bookList": "$.items", "name": "$.name", "author": "$.author",
            "lastChapter": "$.lastChapter", "bookUrl": "$.bookUrl"
        },
        "ruleBookInfo": {
            "name": "h1.title@text", "author": "div.author@text", "tocUrl": "a.toc@href"
        },
        "ruleToc": { "chapterList": "#toc li", "chapterName": "a@text", "chapterUrl": "a@href" },
        "ruleContent": { "content": "#content@text" }
    })
}

async fn add_author(app: &Router, base: &str, site: &str) -> String {
    let (status, body) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        ADMIN_KEY,
        Some(json!({
            "sourceUrl": format!("{base}#{site}"), "bookUrl": format!("{base}/book/{site}"),
        })),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    body["book"]["author"].as_str().unwrap().to_owned()
}

async fn remove_all(app: &Router) {
    let (_, shelf) = api(app, Method::GET, "/api/rr/v1/novel/shelf", ADMIN_KEY, None).await;
    let books = shelf["items"].as_array();
    for book in books.unwrap_or_else(|| panic!("{shelf}")) {
        let path = format!("/api/rr/v1/novel/shelf/{}", book["id"].as_str().unwrap());
        api(app, Method::DELETE, &path, ADMIN_KEY, None).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn add_to_shelf_uses_the_majority_author_only_with_toc_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;
    let base = start_site().await;
    let sites = ["a", "b", "c", "d", "e", "f", "g", "noisy", "other"];
    import_sources(
        &app,
        Value::Array(sites.iter().map(|s| source(&base, s)).collect()),
    )
    .await;

    // Without a search there is nothing to vote with.
    assert_eq!(add_author(&app, &base, "noisy").await, "全文免费阅读");
    remove_all(&app).await;

    let q = "/api/rr/v1/novel/search?q=%E9%9B%BE%E9%83%BD";
    let frames = collect_sse_frames(&app, q).await;
    assert!(frames.iter().any(|(ev, _)| ev == "done"));

    assert_eq!(add_author(&app, &base, "noisy").await, "墨鱼");
    assert_eq!(add_author(&app, &base, "other").await, "小作者");
    assert_eq!(add_author(&app, &base, "a").await, "墨鱼");
}
