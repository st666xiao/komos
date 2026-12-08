use axum::{
    Router,
    body::Body,
    extract::{Path, Query, Request, State},
    http::{Method, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path as StdPath;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::net::TcpListener;
use tower::ServiceExt;

const ADMIN_KEY: &str = "l3-admin-key";
const USER_A_KEY: &str = "l3-user-a-key";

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
        .insert_api_key("k-admin", "admin", &sha512_hex(ADMIN_KEY), "admin")
        .await
        .unwrap();
    state
        .auth_repo
        .insert_api_key("k-user-a", "user-a", &sha512_hex(USER_A_KEY), "user-a")
        .await
        .unwrap();
    let app = build_app_router(state.clone());
    (state, app)
}

#[derive(Clone, Copy)]
enum SiteKind {
    RealA,
    RealB,
    FakeNumbers,
    FakeNumbersShort,
    FakeUnrelated,
    EmptyContent,
    EmptyChapterTitle,
    SlowToc,
    EmptyToc,
    FailToc,
}

#[derive(Clone)]
struct MockSiteState {
    kind: SiteKind,
    toc_fetches: Arc<AtomicUsize>,
    toc_page2_fetches: Arc<AtomicUsize>,
    book_info_fetches: Arc<AtomicUsize>,
    content_fetches: Arc<AtomicUsize>,
    down: Arc<AtomicBool>,
}

impl MockSiteState {
    fn new(kind: SiteKind) -> Self {
        Self {
            kind,
            toc_fetches: Arc::new(AtomicUsize::new(0)),
            toc_page2_fetches: Arc::new(AtomicUsize::new(0)),
            book_info_fetches: Arc::new(AtomicUsize::new(0)),
            content_fetches: Arc::new(AtomicUsize::new(0)),
            down: Arc::new(AtomicBool::new(false)),
        }
    }
}

async fn start_site(site: MockSiteState) -> String {
    let router = Router::new()
        .route(
            "/search",
            get(
                |State(st): State<MockSiteState>, Query(q): Query<HashMap<String, String>>| async move {
                    let kw = q.get("q").cloned().unwrap_or_default();
                    let author = match st.kind {
                        SiteKind::FakeNumbers => kw.clone(),
                        _ => "测试作者".to_string(),
                    };
                    let html = format!(
                        r#"<div class="book">
                            <a class="name" href="/book/1">{kw}</a>
                            <span class="author">{author}</span>
                            <span class="latest">第 12 章</span>
                        </div>"#
                    );
                    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                },
            ),
        )
        .route(
            "/book/1",
            get(|State(st): State<MockSiteState>| async move {
                if st.down.load(Ordering::SeqCst) {
                    return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
                }
                st.book_info_fetches.fetch_add(1, Ordering::SeqCst);
                let html = r#"<html>
                    <h1 class="title">测试小说</h1>
                    <div class="author">测试作者</div>
                    <div class="intro">简介内容</div>
                    <a class="toc" href="/book/1/toc">目录</a>
                </html>"#;
                (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                    .into_response()
            }),
        )
        .route(
            "/book/1/toc",
            get(|State(st): State<MockSiteState>| async move {
                st.toc_fetches.fetch_add(1, Ordering::SeqCst);
                match st.kind {
                    SiteKind::FailToc => {
                        (StatusCode::INTERNAL_SERVER_ERROR, "upstream toc error").into_response()
                    }
                    SiteKind::EmptyToc => (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<ul id=\"toc\"></ul>",
                    )
                        .into_response(),
                    SiteKind::FakeNumbers => {
                        let mut items = String::new();
                        for i in 1..=12 {
                            items.push_str(&format!(
                                r#"<li><a href="/ch/{i}">第 {i} 章</a></li>"#
                            ));
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            format!("<ul id=\"toc\">{items}</ul>"),
                        )
                            .into_response()
                    }
                    SiteKind::FakeNumbersShort => {
                        let mut items = String::new();
                        for i in 1..=3 {
                            items.push_str(&format!(
                                r#"<li><a href="/ch/{i}">第 {i} 章</a></li>"#
                            ));
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            format!("<ul id=\"toc\">{items}</ul>"),
                        )
                            .into_response()
                    }
                    SiteKind::FakeUnrelated => {
                        let mut items = String::new();
                        for i in 1..=10 {
                            items.push_str(&format!(
                                r#"<li><a href="/ch/{i}">高清壁纸图集{i}</a></li>"#
                            ));
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            format!("<ul id=\"toc\">{items}</ul>"),
                        )
                            .into_response()
                    }
                    SiteKind::EmptyChapterTitle => {
                        let mut items = String::from("<li class=\"vol\">第一卷 起步</li>");
                        for i in 1..=10 {
                            let label = if i == 3 {
                                "".to_string()
                            } else {
                                format!("第 {i} 章 山谷微风{i}")
                            };
                            items.push_str(&format!(r#"<li><a href="/ch/{i}">{label}</a></li>"#));
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            format!("<ul id=\"toc\">{items}</ul>"),
                        )
                            .into_response()
                    }
                    SiteKind::RealA | SiteKind::EmptyContent => {
                        let mut items = String::from("<li class=\"vol\">第一卷 起步</li>");
                        for i in 1..=10 {
                            items.push_str(&format!(
                                r#"<li><a href="/ch/{i}">第 {i} 章 山谷微风{i}</a></li>"#
                            ));
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            format!("<ul id=\"toc\">{items}</ul>"),
                        )
                            .into_response()
                    }
                    SiteKind::SlowToc => {
                        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            "<ul id=\"toc\"><li><a href=\"/ch/1\">第 1 章 山谷微风1</a></li></ul><a class=\"next-toc\" href=\"/book/1/toc2\">下一页</a>",
                        )
                            .into_response()
                    }
                    SiteKind::RealB => {
                        let mut items = String::from("<li><a href=\"/ch/0\">楔子</a></li>");
                        for i in 1..=10 {
                            let label = if i == 3 {
                                "第三节：山谷微风3".to_string()
                            } else {
                                format!("第 {i} 章 山谷微风{i}")
                            };
                            items.push_str(&format!(r#"<li><a href="/ch/{i}">{label}</a></li>"#));
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            format!("<ul id=\"toc\">{items}</ul>"),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/book/1/toc2",
            get(|State(st): State<MockSiteState>| async move {
                st.toc_page2_fetches.fetch_add(1, Ordering::SeqCst);
                let mut items = String::new();
                for i in 2..=10 {
                    items.push_str(&format!(
                        r#"<li><a href="/ch/{i}">第 {i} 章 山谷微风{i}</a></li>"#
                    ));
                }
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    format!("<ul id=\"toc\">{items}</ul>"),
                )
            }),
        )
        .route(
            "/ch/{idx}",
            get(|State(st): State<MockSiteState>, Path(idx): Path<usize>| async move {
                st.content_fetches.fetch_add(1, Ordering::SeqCst);
                let body = match st.kind {
                    SiteKind::EmptyContent => "<div id=\"content\">待净化空正文</div>".to_string(),
                    _ => format!("<div id=\"content\">第{idx}章正文内容</div>"),
                };
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body)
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

fn sample_source(name: &str, base_url: &str, volume_js: Option<&str>) -> Value {
    json!({
        "bookSourceName": name,
        "bookSourceUrl": base_url,
        "bookSourceGroup": "测试分组",
        "concurrentRate": "0",
        "enabled": true,
        "searchUrl": format!("{base_url}/search?q={{{{key}}}}"),
        "ruleSearch": {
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
            "nextTocUrl": "a.next-toc@href",
            "isVolume": volume_js
        },
        "ruleContent": {
            "content": "#content@text"
        }
    })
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

#[tokio::test]
async fn real_source_swap_check_ok_and_swap_uses_cache() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_a = MockSiteState::new(SiteKind::RealA);
    let site_b = MockSiteState::new(SiteKind::RealB);
    let base_a = start_site(site_a).await;
    let base_b = start_site(site_b.clone()).await;

    let conf = import_sources(
        &app,
        json!([
            sample_source("真源A", &base_a, Some("@js:result.indexOf('第一卷') >= 0")),
            sample_source("真源B", &base_b, None),
        ]),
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
            "name": "测试小说",
            "author": "测试作者"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    let (st, _) = api(
        &app,
        Method::PUT,
        &format!("/api/rr/v1/novel/books/{book_id}/progress"),
        USER_A_KEY,
        Some(json!({ "chapterIndex": 3, "chapterTitle": "第 3 章 山谷微风3" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, check) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
        USER_A_KEY,
        Some(json!({
            "sourceId": src_b_id,
            "bookUrl": format!("{base_b}/book/1")
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "swap-check failed: {check}");
    assert_eq!(check["tocCheck"]["verdict"], json!("ok"));
    assert_eq!(check["tocCheck"]["currentChapterFound"], json!(true));
    assert_eq!(check["tocCheck"]["currentChapters"], json!(10));
    assert_eq!(check["tocCheck"]["candidateChapters"], json!(11));
    assert!(check["tocCheck"]["titleOverlap"].as_f64().unwrap() >= 0.9);
    assert_eq!(check["candidateChapters"], json!(11));
    assert_eq!(check["matchedBy"], json!("title"));
    assert_eq!(check["newChapterTitle"], json!("第三节：山谷微风3"));
    assert_eq!(site_b.toc_fetches.load(Ordering::SeqCst), 1);

    // swap-check must not mutate the book or progress in DB
    let (st, book_after_check) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(book_after_check["book"]["sourceUrl"], json!(base_a));

    // Subsequent swap-source hits in-memory cache and does NOT fetch TOC again
    let (st, swapped) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": src_b_id,
            "bookUrl": format!("{base_b}/book/1")
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "swap-source failed: {swapped}");
    assert_eq!(swapped["matchedBy"], json!("title"));
    assert_eq!(swapped["newChapterTitle"], json!("第三节：山谷微风3"));
    assert_eq!(swapped["tocCheck"]["verdict"], json!("ok"));
    assert_eq!(site_b.toc_fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn fake_source_mismatch_blocks_swap_with_409_and_force_allows() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_a = MockSiteState::new(SiteKind::RealA);
    let site_fake = MockSiteState::new(SiteKind::FakeNumbers);
    let base_a = start_site(site_a).await;
    let base_fake = start_site(site_fake).await;

    let conf = import_sources(
        &app,
        json!([
            sample_source("真源A", &base_a, Some("@js:result.indexOf('第一卷') >= 0")),
            sample_source("假源图搜", &base_fake, None),
        ]),
    )
    .await;
    let src_a_id = conf["sources"][0]["id"].as_str().unwrap().to_string();
    let src_fake_id = conf["sources"][1]["id"].as_str().unwrap().to_string();

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        USER_A_KEY,
        Some(json!({
            "sourceId": src_a_id,
            "bookUrl": format!("{base_a}/book/1"),
            "name": "测试小说",
            "author": "测试作者"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    let _ = api(
        &app,
        Method::PUT,
        &format!("/api/rr/v1/novel/books/{book_id}/progress"),
        USER_A_KEY,
        Some(json!({ "chapterIndex": 3, "chapterTitle": "第 3 章 山谷微风3" })),
    )
    .await;

    let (st, check) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
        USER_A_KEY,
        Some(json!({
            "sourceId": src_fake_id,
            "bookUrl": format!("{base_fake}/book/1")
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "swap-check failed: {check}");
    assert_eq!(check["tocCheck"]["verdict"], json!("mismatch"));
    assert!(!check["tocCheck"]["reasons"].as_array().unwrap().is_empty());

    // swap-source without force -> 409 Conflict
    let (st, conflict_resp) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": src_fake_id,
            "bookUrl": format!("{base_fake}/book/1")
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "expected 409, got {conflict_resp}"
    );
    assert_eq!(conflict_resp["status"], json!(409));
    assert!(
        conflict_resp["message"]
            .as_str()
            .unwrap()
            .starts_with("目录对不上："),
        "unexpected 409 message: {conflict_resp}"
    );

    // Book source, TOC, and progress remain untouched
    let (st, book_res) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(book_res["book"]["sourceUrl"], json!(base_a));

    let (st, toc_res) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/toc"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(toc_res["items"][1]["title"], json!("第 1 章 山谷微风1"));

    let (st, prog_res) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/progress"),
        USER_A_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prog_res["chapterIndex"], json!(3));
    assert_eq!(prog_res["chapterTitle"], json!("第 3 章 山谷微风3"));

    // swap-source with force: true succeeds
    let (st, forced) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": src_fake_id,
            "bookUrl": format!("{base_fake}/book/1"),
            "force": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "forced swap failed: {forced}");
    assert_eq!(forced["book"]["sourceUrl"], json!(base_fake));
    assert_eq!(forced["tocCheck"]["verdict"], json!("mismatch"));
}

#[tokio::test]
async fn swap_check_toc_error_or_empty_returns_200_mismatch_without_full_url() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_a = MockSiteState::new(SiteKind::RealA);
    let site_empty = MockSiteState::new(SiteKind::EmptyToc);
    let site_fail = MockSiteState::new(SiteKind::FailToc);
    let base_a = start_site(site_a).await;
    let base_empty = start_site(site_empty).await;
    let base_fail = start_site(site_fail).await;

    let conf = import_sources(
        &app,
        json!([
            sample_source("真源A", &base_a, Some("@js:result.indexOf('第一卷') >= 0")),
            sample_source("空目录源", &base_empty, None),
            sample_source("报错源", &base_fail, None),
        ]),
    )
    .await;
    let src_a_id = conf["sources"][0]["id"].as_str().unwrap().to_string();
    let src_empty_id = conf["sources"][1]["id"].as_str().unwrap().to_string();
    let src_fail_id = conf["sources"][2]["id"].as_str().unwrap().to_string();

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        USER_A_KEY,
        Some(json!({
            "sourceId": src_a_id,
            "bookUrl": format!("{base_a}/book/1"),
            "name": "测试小说",
            "author": "测试作者"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    for (sid, b_url) in [
        (src_empty_id, format!("{base_empty}/book/1")),
        (src_fail_id, format!("{base_fail}/book/1")),
    ] {
        let (st, check) = api(
            &app,
            Method::POST,
            &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
            USER_A_KEY,
            Some(json!({ "sourceId": sid, "bookUrl": b_url })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "swap-check should return 200: {check}");
        assert_eq!(check["tocCheck"]["verdict"], json!("mismatch"));
        let reasons = check["tocCheck"]["reasons"].as_array().unwrap();
        assert!(!reasons.is_empty(), "reasons should not be empty: {check}");
        for reason in reasons {
            let s = reason.as_str().unwrap();
            assert!(
                !s.contains("http://") && !s.contains("https://"),
                "reason leaked URL: {s}"
            );
        }
    }
}

async fn setup_real_a_book(app: &Router, extra_sources: Vec<Value>) -> (String, Vec<String>) {
    let site_a = MockSiteState::new(SiteKind::RealA);
    let base_a = start_site(site_a).await;
    let mut all_sources = vec![sample_source(
        "真源A",
        &base_a,
        Some("@js:result.indexOf('第一卷') >= 0"),
    )];
    all_sources.extend(extra_sources);
    let conf = import_sources(app, Value::Array(all_sources)).await;
    let src_a_id = conf["sources"][0]["id"].as_str().unwrap().to_string();
    let extra_ids = conf["sources"].as_array().unwrap()[1..]
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect();

    let (st, added) = api(
        app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        USER_A_KEY,
        Some(json!({
            "sourceId": src_a_id,
            "bookUrl": format!("{base_a}/book/1"),
            "name": "测试小说",
            "author": "测试作者"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap().to_string();
    (book_id, extra_ids)
}

#[tokio::test]
async fn from_source_blocks_fake_source_with_409_without_fetching_content() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_fake = MockSiteState::new(SiteKind::FakeUnrelated);
    let base_fake = start_site(site_fake.clone()).await;
    let (book_id, ids) =
        setup_real_a_book(&app, vec![sample_source("假源图集", &base_fake, None)]).await;

    let (st, resp) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": ids[0],
            "bookUrl": format!("{base_fake}/book/1"),
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "expected 409, got {resp}");
    assert!(
        resp["message"]
            .as_str()
            .unwrap_or("")
            .starts_with("目录对不上："),
        "unexpected 409 message: {resp}"
    );
    assert_eq!(site_fake.content_fetches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn from_source_title_match_uses_cache_and_sets_matched_by_title() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_b = MockSiteState::new(SiteKind::RealB);
    let base_b = start_site(site_b.clone()).await;
    let (book_id, ids) = setup_real_a_book(&app, vec![sample_source("真源B", &base_b, None)]).await;

    for _ in 0..2 {
        let (st, resp) = api(
            &app,
            Method::POST,
            &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
            USER_A_KEY,
            Some(json!({
                "sourceId": ids[0],
                "bookUrl": format!("{base_b}/book/1"),
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "from-source failed: {resp}");
        assert_eq!(resp["matchedBy"], json!("title"));
        assert_eq!(resp["title"], json!("第三节：山谷微风3"));
        assert!(resp["content"].as_str().unwrap().contains("第3章正文内容"));
    }
    assert_eq!(site_b.toc_fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn from_source_pure_numbers_enough_chapters_allows_index_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_num = MockSiteState::new(SiteKind::FakeNumbers);
    let base_num = start_site(site_num.clone()).await;
    let (book_id, ids) =
        setup_real_a_book(&app, vec![sample_source("纯序号源", &base_num, None)]).await;

    let (st, resp) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": ids[0],
            "bookUrl": format!("{base_num}/book/1"),
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "expected 200, got {resp}");
    assert_eq!(resp["matchedBy"], json!("index"));
    assert!(resp["content"].as_str().unwrap().contains("正文内容"));
}

#[tokio::test]
async fn from_source_pure_numbers_short_chapters_blocks_with_409() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_short = MockSiteState::new(SiteKind::FakeNumbersShort);
    let base_short = start_site(site_short.clone()).await;
    let (book_id, ids) =
        setup_real_a_book(&app, vec![sample_source("短纯序号源", &base_short, None)]).await;

    let (st, resp) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": ids[0],
            "bookUrl": format!("{base_short}/book/1"),
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "expected 409, got {resp}");
    assert_eq!(site_short.content_fetches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn from_source_empty_content_returns_400_and_empty_title_falls_back_to_current() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_empty_content = MockSiteState::new(SiteKind::EmptyContent);
    let site_empty_title = MockSiteState::new(SiteKind::EmptyChapterTitle);
    let base_ec = start_site(site_empty_content).await;
    let base_et = start_site(site_empty_title).await;
    let (book_id, ids) = setup_real_a_book(
        &app,
        vec![
            sample_source(
                "空正文源",
                &base_ec,
                Some("@js:result.indexOf('第一卷') >= 0"),
            ),
            sample_source(
                "空标题源",
                &base_et,
                Some("@js:result.indexOf('第一卷') >= 0"),
            ),
        ],
    )
    .await;

    let (st, rule_resp) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/purify-rules",
        ADMIN_KEY,
        Some(json!({
            "name": "清空占位正文",
            "pattern": "待净化空正文",
            "replacement": "   ",
            "isRegex": false,
            "scopeType": "book",
            "scopeTarget": book_id,
            "enabled": true
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CREATED,
        "create purify rule failed: {rule_resp}"
    );

    let (st, resp_ec) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": ids[0],
            "bookUrl": format!("{base_ec}/book/1"),
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400, got {resp_ec}");
    assert_eq!(resp_ec["message"], json!("这个源没有这一章的正文"));

    let (st, resp_et) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
        USER_A_KEY,
        Some(json!({
            "sourceId": ids[1],
            "bookUrl": format!("{base_et}/book/1"),
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "expected 200, got {resp_et}");
    assert_eq!(resp_et["title"], json!("第 3 章 山谷微风3"));
}

#[tokio::test]
async fn swap_check_reports_failure_fetch_and_empty_separately() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server(dir.path()).await;

    let site_b = MockSiteState::new(SiteKind::RealB);
    let site_empty = MockSiteState::new(SiteKind::EmptyToc);
    let site_fail = MockSiteState::new(SiteKind::FailToc);
    let base_b = start_site(site_b).await;
    let base_empty = start_site(site_empty).await;
    let base_fail = start_site(site_fail).await;

    let (book_id, ids) = setup_real_a_book(
        &app,
        vec![
            sample_source("真源B", &base_b, None),
            sample_source("空目录源", &base_empty, None),
            sample_source("报错源", &base_fail, None),
        ],
    )
    .await;

    let (st, ok_resp) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[0], "bookUrl": format!("{base_b}/book/1") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ok_resp["tocCheck"].get("failure").is_none());

    let (st, empty_resp) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[1], "bookUrl": format!("{base_empty}/book/1") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty_resp["tocCheck"]["verdict"], json!("mismatch"));
    assert_eq!(empty_resp["tocCheck"]["failure"], json!("empty"));

    let (st, fail_resp) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[2], "bookUrl": format!("{base_fail}/book/1") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fail_resp["tocCheck"]["verdict"], json!("mismatch"));
    assert_eq!(fail_resp["tocCheck"]["failure"], json!("fetch"));
}

#[tokio::test]
async fn slow_source_times_out_with_504_drops_fetch_and_keeps_cache_clean() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server(dir.path()).await;
    state.novel_set_swap_fetch_timeout(std::time::Duration::from_millis(250));

    let site_slow = MockSiteState::new(SiteKind::SlowToc);
    let site_b = MockSiteState::new(SiteKind::RealB);
    let base_slow = start_site(site_slow.clone()).await;
    let base_b = start_site(site_b).await;

    let (book_id, ids) = setup_real_a_book(
        &app,
        vec![
            sample_source("慢源", &base_slow, None),
            sample_source("真源B", &base_b, None),
        ],
    )
    .await;

    let t0 = std::time::Instant::now();
    let (st, resp_from) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[0], "bookUrl": format!("{base_slow}/book/1") })),
    )
    .await;
    let elapsed = t0.elapsed();
    assert_eq!(
        st,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504, got {resp_from}"
    );
    assert_eq!(resp_from["message"], json!("这个源太慢，45 秒没拉完"));
    assert!(
        elapsed < std::time::Duration::from_millis(700),
        "timeout took too long: {elapsed:?}"
    );

    // Wait longer than page-1 delay (800ms) and verify page-2 was never requested (task dropped)
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    assert_eq!(site_slow.toc_page2_fetches.load(Ordering::SeqCst), 0);

    // Subsequent normal source still succeeds immediately
    let (st, resp_b) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/3/from-source"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[1], "bookUrl": format!("{base_b}/book/1") })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "normal source failed after timeout: {resp_b}"
    );
    assert_eq!(resp_b["matchedBy"], json!("title"));

    // swap-check on slow source returns 200 + mismatch + failure="fetch"
    let (st, check_slow) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[0], "bookUrl": format!("{base_slow}/book/1") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(check_slow["tocCheck"]["verdict"], json!("mismatch"));
    assert_eq!(check_slow["tocCheck"]["failure"], json!("fetch"));
    assert_eq!(
        check_slow["tocCheck"]["reasons"],
        json!(["获取目录失败：太慢，45 秒没拉完"])
    );

    // swap-source on slow source returns 504
    let (st, swap_slow) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-source"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[0], "bookUrl": format!("{base_slow}/book/1") })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504, got {swap_slow}"
    );
    assert_eq!(swap_slow["message"], json!("这个源太慢，45 秒没拉完"));

    // With sufficient timeout, slow source re-fetches full TOC (no partial TOC left in cache)
    let prev_toc_fetches = site_slow.toc_fetches.load(Ordering::SeqCst);
    state.novel_set_swap_fetch_timeout(std::time::Duration::from_secs(5));
    let (st, check_ok) = api(
        &app,
        Method::POST,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-check"),
        USER_A_KEY,
        Some(json!({ "sourceId": ids[0], "bookUrl": format!("{base_slow}/book/1") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "check_ok failed: {check_ok}");
    assert_eq!(check_ok["tocCheck"]["verdict"], json!("ok"));
    assert_eq!(
        site_slow.toc_fetches.load(Ordering::SeqCst),
        prev_toc_fetches + 1
    );
    assert_eq!(site_slow.toc_page2_fetches.load(Ordering::SeqCst), 1);
}
