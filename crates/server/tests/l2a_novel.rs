use axum::{
    Router,
    body::Body,
    extract::{Query, Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;

const ADMIN_KEY: &str = "l2a-admin-key";
const USER_A_KEY: &str = "l2a-user-a-key";
const USER_B_KEY: &str = "l2a-user-b-key";

const PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0,
    0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0, 0, 2, 0, 1, 72,
    175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

async fn api_raw(
    app: &Router,
    method: Method,
    path: &str,
    key: &str,
    content_type: Option<&str>,
    body: Body,
) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("X-API-Key", key);
    if let Some(ct) = content_type {
        req = req.header(header::CONTENT_TYPE, ct);
    }
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, bytes, headers)
}

async fn api(
    app: &Router,
    method: Method,
    path: &str,
    key: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (ct, payload) = if let Some(body) = body {
        (Some("application/json"), Body::from(body.to_string()))
    } else {
        (None, Body::empty())
    };
    let (status, bytes, _) = api_raw(app, method, path, key, ct, payload).await;
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, json)
}

fn multipart_body(boundary: &str, field: &str, filename: &str, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(data);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

async fn setup_server(dir: &Path, mut customize: impl FnMut(&mut AppConfig)) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.join("app.sqlite")},
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    config.novel.enabled = true;
    config.novel.allow_private_networks = true;
    customize(&mut config);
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
        .create_user(
            "user-a",
            "usera@example.invalid",
            "unused",
            &[Role::PageStreaming, Role::FileDownload],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .create_user(
            "user-b",
            "userb@example.invalid",
            "unused",
            &[Role::PageStreaming, Role::FileDownload],
            true,
        )
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("k-admin", "admin", &sha512_hex(ADMIN_KEY), "admin")
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("k-user-a", "user-a", &sha512_hex(USER_A_KEY), "user-a")
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("k-user-b", "user-b", &sha512_hex(USER_B_KEY), "user-b")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

#[derive(Clone, Default)]
struct MockSiteState {
    chapter_fetches: Arc<AtomicUsize>,
    extra_chapters: Arc<AtomicUsize>,
    slow_delay_ms: Arc<AtomicUsize>,
    down: Arc<AtomicBool>,
    redirect_to_private: Arc<Mutex<Option<String>>>,
}

async fn start_mock_site(site: MockSiteState) -> String {
    let router = Router::new()
        .route(
            "/search",
            get(
                |State(st): State<MockSiteState>, Query(q): Query<HashMap<String, String>>| async move {
                    if st.down.load(Ordering::SeqCst) {
                        return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
                    }
                    let delay = st.slow_delay_ms.load(Ordering::SeqCst);
                    if delay > 0 {
                        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
                    }
                    let kw = q.get("q").cloned().unwrap_or_default();
                    let extra = st.extra_chapters.load(Ordering::SeqCst);
                    let latest = format!("第 {} 章", 10 + extra);
                    let html = format!(
                        r#"<div class="book">
                            <a class="name" href="/book/1">{kw}</a>
                            <span class="author">作者甲</span>
                            <span class="latest">{latest}</span>
                            <span class="intro">简介内容 广告尾巴</span>
                        </div>"#
                    );
                    (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                        .into_response()
                },
            ),
        )
        .route(
            "/explore/xuanhuan",
            get(|| async {
                let html = r#"<div class="book">
                    <a class="name" href="/book/1">发现之书</a>
                    <span class="author">发现作者</span>
                    <span class="latest">第 10 章</span>
                </div>"#;
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/book/1",
            get(|State(st): State<MockSiteState>| async move {
                if st.down.load(Ordering::SeqCst) {
                    return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
                }
                let html = r#"<html>
                    <h1 class="title">蛊真人</h1>
                    <div class="author">作者甲</div>
                    <div class="intro">简介内容 源尾推广</div>
                    <a class="toc" href="/book/1/toc">目录</a>
                </html>"#;
                (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                    .into_response()
            }),
        )
        .route(
            "/book/1/toc",
            get(|State(st): State<MockSiteState>| async move {
                if st.down.load(Ordering::SeqCst) {
                    return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
                }
                let total = 10 + st.extra_chapters.load(Ordering::SeqCst);
                let mut items = String::from("<li class=\"vol\" data-vol=\"1\">第一卷 起步</li>");
                for i in 1..=total {
                    items.push_str(&format!(
                        r#"<li><a href="/ch/{i}">第 {i} 章 章节名{i}</a></li>"#
                    ));
                }
                let html = format!("<ul id=\"toc\">{items}</ul>");
                (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                    .into_response()
            }),
        )
        .route(
            "/ch/{idx}",
            get(
                |State(st): State<MockSiteState>, axum::extract::Path(idx): axum::extract::Path<usize>| async move {
                    if st.down.load(Ordering::SeqCst) {
                        return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
                    }
                    st.chapter_fetches.fetch_add(1, Ordering::SeqCst);
                    let html = format!(
                        "<div id=\"content\">第{idx}章正文内容 源尾推广 本章未完，点击下一页 本书广告词 全局垃圾</div>"
                    );
                    (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                        .into_response()
                },
            ),
        )
        .route(
            "/login",
            post(|body: String| async move {
                if body.contains("user=reader") && body.contains("pass=secret123") {
                    (
                        StatusCode::OK,
                        [(header::SET_COOKIE, "session=tok_abc_999; Path=/")],
                        "ok",
                    )
                        .into_response()
                } else {
                    (StatusCode::UNAUTHORIZED, "bad credentials").into_response()
                }
            }),
        )
        .route(
            "/captcha.png",
            get(|| async {
                ([(header::CONTENT_TYPE, "image/png")], PNG_1X1)
            }),
        )
        .route(
            "/captcha-search",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let code = q.get("code").cloned().unwrap_or_default();
                let html = format!(
                    r#"<div class="book"><a class="name" href="/book/1">验证码书籍:{code}</a><span class="author">作者</span></div>"#
                );
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/redir",
            get(|State(st): State<MockSiteState>| async move {
                let target = st
                    .redirect_to_private
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "http://127.0.0.1:9/".to_string());
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, target)
                    .body(Body::empty())
                    .unwrap()
            }),
        )
        .route(
            "/sources.json",
            get(|| async {
                let payload = json!([sample_source("远程导入源", "http://remote.example.com", None)]);
                ([(header::CONTENT_TYPE, "application/json")], payload.to_string())
            }),
        )
        .with_state(site);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

fn sample_source(name: &str, base_url: &str, replace_regex: Option<&str>) -> Value {
    let mut rule_content = json!({
        "content": "#content@text"
    });
    if let Some(rr) = replace_regex {
        rule_content["replaceRegex"] = json!(rr);
    }
    json!({
        "bookSourceName": name,
        "bookSourceUrl": base_url,
        "bookSourceGroup": "测试分组",
        "concurrentRate": "0",
        "enabled": true,
        "enabledExplore": true,
        "searchUrl": format!("{base_url}/search?q={{{{key}}}}"),
        "exploreUrl": format!("玄幻::{base_url}/explore/xuanhuan"),
        "ruleSearch": {
            "bookList": "div.book",
            "name": "a.name@text",
            "author": "span.author@text",
            "lastChapter": "span.latest@text",
            "intro": "span.intro@text",
            "bookUrl": "a.name@href"
        },
        "ruleExplore": {
            "bookList": "div.book",
            "name": "a.name@text",
            "author": "span.author@text",
            "lastChapter": "span.latest@text",
            "bookUrl": "a.name@href"
        },
        "ruleBookInfo": {
            "name": "h1.title@text",
            "author": "div.author@text",
            "intro": "div.intro@text",
            "tocUrl": "a.toc@href"
        },
        "ruleToc": {
            "chapterList": "#toc li",
            "chapterName": "text",
            "chapterUrl": "a@href",
            "isVolume": "@js:result.indexOf('第一卷') >= 0"
        },
        "ruleContent": rule_content
    })
}

async fn import_and_confirm(app: &Router, sources: Value, duplicate_strategy: &str) -> Value {
    let (status, prev) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/preview",
        ADMIN_KEY,
        Some(json!({ "json": sources.to_string() })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "preview failed: {prev}");
    let preview_id = prev["previewId"].as_str().unwrap();
    let (status, conf) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/confirm",
        ADMIN_KEY,
        Some(json!({
            "previewId": preview_id,
            "duplicateStrategy": duplicate_strategy,
            "testAfterImport": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm failed: {conf}");
    conf
}

fn parse_sse_events(body: &[u8]) -> Vec<(String, Value)> {
    let text = String::from_utf8_lossy(body);
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        let mut ev = None;
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("event:") {
                ev = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim());
            }
        }
        if !data_lines.is_empty() {
            let joined = data_lines.join("\n");
            let val = serde_json::from_str(&joined).unwrap_or(json!(joined));
            out.push((ev.unwrap_or_else(|| "message".into()), val));
        }
    }
    out
}

#[tokio::test]
async fn disabled_plugin_returns_404_and_features_reports_false() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |cfg| cfg.novel.enabled = false).await;

    let (status, feat) = api(&app, Method::GET, "/api/rr/v1/features", USER_A_KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(feat["novelEnabled"], json!(false));

    for (method, path) in [
        (Method::GET, "/api/rr/v1/novel/shelf"),
        (Method::GET, "/api/rr/v1/novel/sources"),
        (Method::GET, "/api/rr/v1/novel/search?q=test"),
        (Method::GET, "/api/rr/v1/novel/purify-rules"),
    ] {
        let (st, _) = api(&app, method, path, ADMIN_KEY, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "expected 404 for {path}");
    }
}

#[tokio::test]
async fn non_admin_cannot_manage_sources_or_purify_rules() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |_| {}).await;

    for (method, path, body) in [
        (Method::GET, "/api/rr/v1/novel/sources", None),
        (
            Method::POST,
            "/api/rr/v1/novel/sources/import/preview",
            Some(json!({"json":"[]"})),
        ),
        (
            Method::POST,
            "/api/rr/v1/novel/sources/import/confirm",
            Some(json!({"json":"[]","duplicateStrategy":"overwrite"})),
        ),
        (
            Method::PATCH,
            "/api/rr/v1/novel/sources/1",
            Some(json!({"enabled":false})),
        ),
        (Method::DELETE, "/api/rr/v1/novel/sources/1", None),
        (
            Method::POST,
            "/api/rr/v1/novel/purify-rules",
            Some(json!({"name":"r","pattern":"x","scopeType":"global"})),
        ),
        (
            Method::PATCH,
            "/api/rr/v1/novel/purify-rules/1",
            Some(json!({"enabled":false})),
        ),
        (Method::DELETE, "/api/rr/v1/novel/purify-rules/1", None),
    ] {
        let (st, _) = api(&app, method, path, USER_A_KEY, body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "expected 403 for {path}");
    }
}

#[tokio::test]
async fn import_preview_categories_duplicates_overwrite_vs_keep_and_browser_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |_| {}).await;

    let ready_src = sample_source("可用源", "https://ready.example.com", None);
    let mut browser_src = sample_source("浏览器源", "https://browser.example.com", None);
    browser_src["ruleContent"]["webJs"] = json!("document.body.innerHTML");
    let mut missing_java_src = sample_source("缺函数源", "https://missing.example.com", None);
    missing_java_src["ruleContent"]["content"] = json!("@js:java.queryTTF('x')");
    let invalid_src = json!({
        "bookSourceName": "损坏源",
        "bookSourceUrl": "https://invalid.example.com",
        "ruleSearch": ["not-an-object"]
    });

    let batch = json!([ready_src, browser_src, missing_java_src, invalid_src]);
    let (st, prev) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/preview",
        ADMIN_KEY,
        Some(json!({ "json": batch.to_string() })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev["counts"]["ready"], json!(1));
    assert_eq!(prev["counts"]["limited"], json!(2));
    assert_eq!(prev["counts"]["invalid"], json!(1));
    assert_eq!(prev["counts"]["duplicates"], json!(0));

    let items = prev["items"].as_array().unwrap();
    let browser_item = items
        .iter()
        .find(|i| i["sourceUrl"] == "https://browser.example.com")
        .unwrap();
    assert_eq!(browser_item["needsBrowser"], json!(true));
    let missing_item = items
        .iter()
        .find(|i| i["sourceUrl"] == "https://missing.example.com")
        .unwrap();
    assert!(
        missing_item["missingJavaApis"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "queryTTF")
    );

    // Confirm import
    let (st, conf) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/confirm",
        ADMIN_KEY,
        Some(json!({
            "previewId": prev["previewId"],
            "group": "我的分组",
            "duplicateStrategy": "overwrite"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(conf["imported"], json!(3));
    assert_eq!(conf["failed"], json!(1));

    // Verify browser source is disabled by default
    let (st, list) = api(
        &app,
        Method::GET,
        "/api/rr/v1/novel/sources",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let listed = list["items"].as_array().unwrap();
    let b = listed
        .iter()
        .find(|s| s["sourceUrl"] == "https://browser.example.com")
        .unwrap();
    assert_eq!(b["enabled"], json!(false));

    // Re-import duplicate with keep_existing
    let updated_ready = sample_source("可用源-新名字", "https://ready.example.com", None);
    let (st, prev2) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/preview",
        ADMIN_KEY,
        Some(json!({ "json": json!([updated_ready]).to_string() })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev2["counts"]["duplicates"], json!(1));

    let conf2 = import_and_confirm(&app, json!([updated_ready]), "keep_existing").await;
    assert_eq!(conf2["skipped"], json!(1));
    let (_, list2) = api(
        &app,
        Method::GET,
        "/api/rr/v1/novel/sources",
        ADMIN_KEY,
        None,
    )
    .await;
    let r = list2["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["sourceUrl"] == "https://ready.example.com")
        .unwrap();
    assert_eq!(r["name"], json!("可用源"));

    // Now overwrite
    let conf3 = import_and_confirm(&app, json!([updated_ready]), "overwrite").await;
    assert_eq!(conf3["updated"], json!(1));
    let (_, list3) = api(
        &app,
        Method::GET,
        "/api/rr/v1/novel/sources",
        ADMIN_KEY,
        None,
    )
    .await;
    let r3 = list3["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["sourceUrl"] == "https://ready.example.com")
        .unwrap();
    assert_eq!(r3["name"], json!("可用源-新名字"));

    // Multipart file upload preview
    let boundary = "----L2aImportBoundary";
    let body = multipart_body(
        boundary,
        "file",
        "sources.json",
        json!([sample_source("文件源", "https://file.example.com", None)])
            .to_string()
            .as_bytes(),
    );
    let (st, bytes, _) = api_raw(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/preview",
        ADMIN_KEY,
        Some(&format!("multipart/form-data; boundary={boundary}")),
        Body::from(body),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let file_prev: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(file_prev["counts"]["ready"], json!(1));

    // URL import preview succeeds when allow_private_networks = true
    let site_url = start_mock_site(MockSiteState::default()).await;
    let (st, url_prev) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/import/preview",
        ADMIN_KEY,
        Some(json!({ "url": format!("{site_url}/sources.json") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(url_prev["counts"]["ready"], json!(1));
}

#[tokio::test]
async fn streaming_search_merges_same_book_times_out_slow_source_and_skips_unlogged() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |cfg| {
        cfg.novel.search_timeout_secs = 1;
    })
    .await;

    let fast_a = start_mock_site(MockSiteState::default()).await;
    let fast_b = start_mock_site(MockSiteState::default()).await;
    let slow_c = start_mock_site(MockSiteState {
        slow_delay_ms: Arc::new(AtomicUsize::new(2500)),
        ..Default::default()
    })
    .await;

    let mut need_login = sample_source("需登录源", "http://login-needed.example.com", None);
    need_login["loginUrl"] = json!("http://login-needed.example.com/login");
    need_login["loginUi"] = json!([{"name": "账号", "type": "text"}]);

    import_and_confirm(
        &app,
        json!([
            sample_source("快源A", &fast_a, None),
            sample_source("快源B", &fast_b, None),
            sample_source("慢源C", &slow_c, None),
            need_login
        ]),
        "overwrite",
    )
    .await;

    let (st, bytes, headers) = api_raw(
        &app,
        Method::GET,
        "/api/rr/v1/novel/search?q=%E8%9B%8A%E7%9C%9F%E4%BA%BA",
        USER_A_KEY,
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        headers
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );
    let events = parse_sse_events(&bytes);
    let start_ev = events.iter().find(|(k, _)| k == "start").unwrap();
    assert_eq!(start_ev.1["skippedNeedLogin"].as_array().unwrap().len(), 1);

    let result_evs: Vec<_> = events.iter().filter(|(k, _)| k == "result").collect();
    assert!(!result_evs.is_empty());
    let last_merged = &result_evs.last().unwrap().1;
    assert_eq!(last_merged["name"], json!("蛊真人"));
    assert_eq!(last_merged["sources"].as_array().unwrap().len(), 2);

    let err_evs: Vec<_> = events.iter().filter(|(k, _)| k == "source_error").collect();
    assert!(
        err_evs
            .iter()
            .any(|(_, v)| v["sourceName"] == "慢源C" && v["timeout"] == json!(true)),
        "expected timeout source_error for 慢源C: {err_evs:?}"
    );
}

#[tokio::test]
async fn explore_book_toc_content_cache_and_three_tier_purify_and_user_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |_| {}).await;

    let site = MockSiteState::default();
    let base = start_mock_site(site.clone()).await;
    let conf = import_and_confirm(
        &app,
        json!([sample_source(
            "主书源",
            &base,
            Some("源尾推广|本章未完，点击下一页")
        )]),
        "overwrite",
    )
    .await;
    let source_id = conf["sources"][0]["id"].as_str().unwrap().to_string();

    // Test single source 4-step probe
    let (st, test_res) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/sources/{source_id}/test"),
        ADMIN_KEY,
        Some(json!({"keyword": "蛊真人"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(test_res["status"], json!("ok"));
    assert_eq!(test_res["steps"]["search"]["ok"], json!(true));
    assert_eq!(test_res["steps"]["bookInfo"]["ok"], json!(true));
    assert_eq!(test_res["steps"]["toc"]["ok"], json!(true));
    assert_eq!(test_res["steps"]["content"]["ok"], json!(true));

    // Explore kinds & books
    let (st, kinds) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/explore/{source_id}/kinds"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let kind_url = kinds["kinds"][0]["url"].as_str().unwrap();
    let (st, exp_books) = api(
        &app,
        Method::GET,
        &format!(
            "/api/rr/v1/novel/explore/{source_id}/books?url={}",
            url::form_urlencoded::byte_serialize(kind_url.as_bytes()).collect::<String>()
        ),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exp_books["items"][0]["name"], json!("发现之书"));

    // Add book to User A's shelf
    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        USER_A_KEY,
        Some(json!({
            "sourceId": source_id,
            "bookUrl": format!("{base}/book/1"),
            "name": "蛊真人",
            "author": "作者甲"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "add shelf failed: {added}");
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    // User B cannot see or access User A's book
    let (st, shelf_b) = api(
        &app,
        Method::GET,
        "/api/rr/v1/novel/shelf",
        USER_B_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(shelf_b["items"].as_array().unwrap().is_empty());
    let (st, _) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}"),
        USER_B_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Add global & book-scoped purify rules (source-scoped rule was auto-imported from replaceRegex!)
    let (st, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/purify-rules",
        ADMIN_KEY,
        Some(json!({
            "name": "去全局垃圾",
            "pattern": "全局垃圾",
            "replacement": "",
            "isRegex": false,
            "scopeType": "global"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/purify-rules",
        ADMIN_KEY,
        Some(json!({
            "name": "去本书广告",
            "pattern": "本书广告词",
            "replacement": "",
            "isRegex": true,
            "scopeType": "book",
            "scopeTarget": book_id
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // First read of chapter 1 (index 1, since index 0 is volume header)
    site.chapter_fetches.store(0, Ordering::SeqCst);
    let (st, ch1) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/1"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ch1["fromCache"], json!(false));
    let content = ch1["content"].as_str().unwrap();
    assert!(content.contains("第1章正文内容"));
    assert!(!content.contains("源尾推广"));
    assert!(!content.contains("本章未完"));
    assert!(!content.contains("本书广告词"));
    assert!(!content.contains("全局垃圾"));
    assert!(ch1["purifyRemovedCount"].as_u64().unwrap() >= 3);

    // Poll (up to 10 s) for the background prefetch of the next 5 chapters (indices 2..=6);
    // a fixed short sleep was flaky under parallel test load.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let toc = loop {
        let (st, toc) = api(
            &app,
            Method::GET,
            &format!("/api/rr/v1/novel/books/{book_id}/toc"),
            USER_A_KEY,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let done = toc["items"]
            .as_array()
            .unwrap()
            .iter()
            .take(7)
            .skip(2)
            .all(|item| item["isCached"] == json!(true));
        if done || std::time::Instant::now() >= deadline {
            break toc;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let toc_items = toc["items"].as_array().unwrap();
    for (idx, item) in toc_items.iter().enumerate().take(7).skip(2) {
        assert_eq!(
            item["isCached"],
            json!(true),
            "chapter {idx} should be prefetched"
        );
    }

    // Take site down; second read of chapter 1 must hit cache
    site.down.store(true, Ordering::SeqCst);
    let before = site.chapter_fetches.load(Ordering::SeqCst);
    let (st, ch1_cached) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/1"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ch1_cached["fromCache"], json!(true));
    assert_eq!(site.chapter_fetches.load(Ordering::SeqCst), before);

    // Progress write/read
    let (st, _) = api(
        &app,
        Method::PUT,
        &format!("/api/rr/v1/novel/books/{book_id}/progress"),
        USER_A_KEY,
        Some(json!({"chapterIndex": 3, "chapterOffset": 120})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, prog) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/progress"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prog["chapterIndex"], json!(3));
    assert_eq!(prog["chapterOffset"], json!(120));

    // Export TXT streaming
    let (st, txt_bytes, _) = api_raw(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/export.txt"),
        USER_A_KEY,
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let exported = String::from_utf8(txt_bytes).unwrap();
    assert!(exported.contains("第1章正文内容"));
}

#[tokio::test]
async fn source_swap_matches_chapter_by_title_and_update_check_counts_new_chapters() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server(dir.path(), |_| {}).await;

    let site_a = MockSiteState::default();
    let base_a = start_mock_site(site_a.clone()).await;

    // Site B shifts chapter indices by prepending an extra prologue chapter!
    let router_b = Router::new()
        .route(
            "/search",
            get(|| async {
                let html = r#"<div class="book"><a class="name" href="/b/1">蛊真人</a><span class="author">作者甲</span><span class="latest">第 10 章</span></div>"#;
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/b/1",
            get(|| async {
                let html = r#"<h1 class="title">蛊真人</h1><div class="author">作者甲</div><a class="toc" href="/b/1/toc">目录</a>"#;
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/b/1/toc",
            get(|| async {
                let mut items = String::from("<li><a href=\"/bch/0\">楔子</a></li>");
                for i in 1..=10 {
                    items.push_str(&format!(
                        "<li><a href=\"/bch/{i}\">第 {i} 章 章节名{i}</a></li>"
                    ));
                }
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], format!("<ul id=\"toc\">{items}</ul>"))
            }),
        )
        .route(
            "/bch/{idx}",
            get(|axum::extract::Path(idx): axum::extract::Path<usize>| async move {
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], format!("<div id=\"content\">B源第{idx}章内容</div>"))
            }),
        );
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_b = format!("http://{}", listener_b.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener_b, router_b).await;
    });

    let mut src_b = sample_source("源B", &base_b, None);
    src_b["ruleToc"]["chapterList"] = json!("#toc li a");
    src_b["ruleToc"]["chapterUrl"] = json!("href");
    src_b["ruleToc"]["isVolume"] = Value::Null;

    let conf = import_and_confirm(
        &app,
        json!([sample_source("源A", &base_a, None), src_b]),
        "overwrite",
    )
    .await;
    let src_a_id = conf["sources"][0]["id"].as_str().unwrap().to_string();
    let src_b_id = conf["sources"][1]["id"].as_str().unwrap().to_string();

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        USER_A_KEY,
        Some(json!({
            "sourceId": src_a_id,
            "bookUrl": format!("{base_a}/book/1"),
            "name": "蛊真人",
            "author": "作者甲"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    // Update check: add 2 chapters on site A
    site_a.extra_chapters.store(2, Ordering::SeqCst);
    let updated_count = komga_server::novel::check_all_shelf_updates(&state)
        .await
        .unwrap();
    assert_eq!(updated_count, 1);
    let (st, book_after_upd) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(book_after_upd["book"]["unreadNewChapters"], json!(2));

    // Set progress to "第 3 章 章节名3" (index 3 on source A due to volume header at index 0)
    let _ = api(
        &app,
        Method::PUT,
        &format!("/api/rr/v1/novel/books/{book_id}/progress"),
        USER_A_KEY,
        Some(json!({"chapterIndex": 3, "chapterTitle": "第 3 章 章节名3"})),
    )
    .await;

    // Candidates include 源B
    let (st, cands) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-candidates"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cand_b = cands["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["sourceId"] == src_b_id)
        .unwrap();

    // Swap to 源B: chapter "第 3 章 章节名3" is at index 3 in B too (0=楔子, 1=第1章, 2=第2章, 3=第3章)
    let (st, swapped) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": src_b_id,
            "bookUrl": cand_b["bookUrl"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(swapped["matchedBy"], json!("title"));
    assert_eq!(swapped["newChapterTitle"], json!("第 3 章 章节名3"));

    // Single chapter fetch from alternate source (源A)
    let (st, alt_ch) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/1/from-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": src_a_id,
            "bookUrl": format!("{base_a}/book/1")
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "from-source failed: {alt_ch}");
    assert!(
        alt_ch["content"]
            .as_str()
            .unwrap()
            .contains("第1章正文内容")
    );
}

#[tokio::test]
async fn local_txt_gbk_upload_split_and_read() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |_| {}).await;

    let sample = "第一章 初入山谷\n山风微凉，青松摇曳。\n\n第二章 石阶尽头\n药庐门前的雾散开了。\n";
    let (gbk_bytes, _, had_errors) = encoding_rs::GBK.encode(sample);
    assert!(!had_errors);

    let boundary = "----TxtUploadBoundary";
    let body = multipart_body(boundary, "file", "山居记.txt", &gbk_bytes);
    let (st, bytes, _) = api_raw(
        &app,
        Method::POST,
        "/api/rr/v1/novel/local-txt",
        USER_A_KEY,
        Some(&format!("multipart/form-data; boundary={boundary}")),
        Body::from(body),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let uploaded: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(uploaded["encoding"], json!("GB18030"));
    assert_eq!(uploaded["totalChapters"], json!(2));
    let book_id = uploaded["book"]["id"].as_str().unwrap();

    let (st, ch0) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/0"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ch0["content"].as_str().unwrap().contains("山风微凉"));
}

#[tokio::test]
async fn cache_eviction_lru_respects_cache_max_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |cfg| {
        cfg.novel.cache_max_bytes = 120;
    })
    .await;

    let site = MockSiteState::default();
    let base = start_mock_site(site.clone()).await;
    let conf = import_and_confirm(
        &app,
        json!([sample_source("LRU源", &base, None)]),
        "overwrite",
    )
    .await;
    let src_id = conf["sources"][0]["id"].as_str().unwrap();

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        USER_A_KEY,
        Some(json!({"sourceId": src_id, "bookUrl": format!("{base}/book/1")})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap();

    // Read chapter 1, then chapter 2, then chapter 3 (each ~70+ bytes, so max_bytes=120 keeps only newest ~1)
    for idx in [1, 2, 3] {
        let (st, _) = api(
            &app,
            Method::GET,
            &format!("/api/rr/v1/novel/books/{book_id}/chapters/{idx}"),
            USER_A_KEY,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;

    let (st, toc) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/toc"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cached_count = toc["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["isCached"] == json!(true))
        .count();
    assert!(
        cached_count <= 2,
        "expected LRU eviction to cap cached chapters, got {cached_count}"
    );
}

#[tokio::test]
async fn verification_code_flow_completes_and_times_out_per_source() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path(), |cfg| {
        cfg.novel.verification_timeout_secs = 1;
        cfg.novel.search_timeout_secs = 4;
    })
    .await;

    let base = start_mock_site(MockSiteState::default()).await;
    let mut cap_src = sample_source("验证码源", &base, None);
    cap_src["searchUrl"] = json!(format!(
        "{base}/captcha-search?code={{{{java.getVerificationCode('{base}/captcha.png')}}}}&q={{{{key}}}}"
    ));
    let conf = import_and_confirm(&app, json!([cap_src]), "overwrite").await;
    let src_id = conf["sources"][0]["id"].as_str().unwrap().to_string();

    // 1. Submit answer flow
    let app_clone = app.clone();
    let sid = src_id.clone();
    let test_task = tokio::spawn(async move {
        api(
            &app_clone,
            Method::POST,
            &format!("/api/rr/v1/novel/sources/{sid}/test"),
            ADMIN_KEY,
            Some(json!({"keyword": "测试"})),
        )
        .await
    });

    let mut req_id = None;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (st, pending) = api(
            &app,
            Method::GET,
            "/api/rr/v1/novel/verifications",
            ADMIN_KEY,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if let Some(first) = pending["items"].as_array().and_then(|a| a.first()) {
            assert!(
                first["imageDataUrl"]
                    .as_str()
                    .unwrap()
                    .starts_with("data:image/png;base64,")
            );
            req_id = Some(first["requestId"].as_str().unwrap().to_string());
            break;
        }
    }
    let req_id = req_id.expect("expected pending verification request");
    let (st, _) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/verifications/{req_id}"),
        ADMIN_KEY,
        Some(json!({"code": "K7Q4"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, test_res) = test_task.await.unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(test_res["status"], json!("ok"));

    // 2. Timeout flow without submitting: fails only this source
    let (st, timeout_res) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/sources/{src_id}/test"),
        ADMIN_KEY,
        Some(json!({"keyword": "测试"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(timeout_res["status"], json!("failed"));
}

#[tokio::test]
async fn login_credentials_and_cookies_are_encrypted_at_rest() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server(dir.path(), |_| {}).await;
    let base = start_mock_site(MockSiteState::default()).await;

    let mut src = sample_source("登录加密源", &base, None);
    src["loginUrl"] = json!(format!(
        "{base}/login,{{\"method\":\"POST\",\"body\":\"user={{{{source.getLoginInfoMap().账号}}}}&pass={{{{source.getLoginInfoMap().密码}}}}\"}}"
    ));
    src["loginUi"] = json!([
        {"name": "账号", "type": "text"},
        {"name": "密码", "type": "password"}
    ]);
    let conf = import_and_confirm(&app, json!([src]), "overwrite").await;
    let src_id = conf["sources"][0]["id"].as_str().unwrap();

    let (st, ui) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/sources/{src_id}/login-ui"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ui["fields"].as_array().unwrap().len(), 2);

    let (st, login_res) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/sources/{src_id}/login"),
        ADMIN_KEY,
        Some(json!({"values": {"账号": "reader", "密码": "secret123"}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "login failed: {login_res}");
    assert_eq!(login_res["loggedIn"], json!(true));

    // Verify DB does NOT contain plaintext secret or cookie
    let (info_blob,): (Vec<u8>,) =
        sqlx::query_as("SELECT login_info_enc FROM novel_source_secret WHERE source_url = ?")
            .bind(&base)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    let raw_str = String::from_utf8_lossy(&info_blob);
    assert!(!raw_str.contains("secret123"));
    assert!(!raw_str.contains("reader"));

    let (cookie_blob,): (Vec<u8>,) =
        sqlx::query_as("SELECT cookies_enc FROM novel_source_cookie WHERE source_url = ?")
            .bind(&base)
            .fetch_one(&state.pools.reader)
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&cookie_blob).contains("tok_abc_999"));

    // Simulate server restart: new AppState + startup_load restores login status and cookies
    let mut cfg2: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.path().join("app.sqlite")},
    }))
    .unwrap();
    cfg2.storage.cache_dir = dir.path().join("cache");
    cfg2.storage.data_dir = dir.path().join("data");
    cfg2.novel.enabled = true;
    cfg2.novel.allow_private_networks = true;
    let pools2 = DbPools::connect(&cfg2.database).await.unwrap();
    let state2 = AppState::new(cfg2, pools2);
    komga_server::novel::startup_load(&state2).await;
    let app2 = build_app_router(state2);

    let (st, status_res) = api(
        &app2,
        Method::GET,
        &format!("/api/rr/v1/novel/sources/{src_id}/login-status"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(status_res["loggedIn"], json!(true));
    assert_eq!(status_res["hasCookies"], json!(true));
}

#[tokio::test]
async fn ssrf_blocks_private_networks_and_redirects_when_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server(dir.path(), |cfg| {
        cfg.novel.allow_private_networks = false;
    })
    .await;

    let site = MockSiteState::default();
    let local_base = start_mock_site(site.clone()).await;
    let port: u16 = local_base.rsplit(':').next().unwrap().parse().unwrap();
    *site.redirect_to_private.lock().unwrap() = Some(format!("http://127.0.0.1:{port}/search?q=x"));

    // Map example.com -> 127.0.0.1 in resolver override to simulate public domain pointing to private IP
    state.novel_add_host_override("public-redir.example.com", IpAddr::V4(Ipv4Addr::LOCALHOST));

    for bad_url in [
        format!("http://127.0.0.1:{port}/sources.json"),
        "http://10.0.0.1/sources.json".to_string(),
        "http://192.168.1.1/sources.json".to_string(),
        "http://100.64.0.1/sources.json".to_string(),
        format!("http://public-redir.example.com:{port}/redir"),
    ] {
        let (st, body) = api(
            &app,
            Method::POST,
            "/api/rr/v1/novel/sources/import/preview",
            ADMIN_KEY,
            Some(json!({ "url": bad_url })),
        )
        .await;
        assert_ne!(
            st,
            StatusCode::OK,
            "expected SSRF rejection for {bad_url}, got {body}"
        );
    }

    // Also verify a source pointing to private IP fails test
    let conf = import_and_confirm(
        &app,
        json!([sample_source("内网源", "http://10.0.0.1", None)]),
        "overwrite",
    )
    .await;
    let sid = conf["sources"][0]["id"].as_str().unwrap();
    let (st, test_res) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/sources/{sid}/test"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(test_res["status"], json!("failed"));
}
