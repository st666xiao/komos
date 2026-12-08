use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{Method, Request, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path as StdPath;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tower::ServiceExt;

const ADMIN_KEY: &str = "l4a-admin-key";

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

async fn setup_server_with(dir: &StdPath, tune: impl FnOnce(&mut AppConfig)) -> (AppState, Router) {
    let mut config: AppConfig = serde_json::from_value(json!({
        "database": {"path": dir.join("app.sqlite")},
    }))
    .unwrap();
    config.storage.cache_dir = dir.join("cache");
    config.storage.data_dir = dir.join("data");
    config.novel.enabled = true;
    // Small fixed budgets: these tests use sub-second limits, which the automatic ones would
    // strain in an unoptimized build.
    config.novel.search_concurrency = 32;
    config.novel.http_concurrency = 48;
    config.novel.js_concurrency = 4;
    config.novel.allow_private_networks = true;
    tune(&mut config);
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

async fn setup_server(dir: &StdPath) -> (AppState, Router) {
    setup_server_with(dir, |_| {}).await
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

#[derive(Debug)]
struct SseSummary {
    start: Option<Value>,
    done: Option<Value>,
    results: Vec<Value>,
    source_errors: Vec<Value>,
}

async fn collect_sse_events(app: &Router, path: &str) -> SseSummary {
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

    let mut summary = SseSummary {
        start: None,
        done: None,
        results: Vec::new(),
        source_errors: Vec::new(),
    };
    for frame in text.split("\n\n") {
        let mut event_type = "";
        let mut data_lines = Vec::new();
        for line in frame.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                event_type = ev.trim();
            } else if let Some(data) = line.strip_prefix("data:") {
                data_lines.push(data.trim());
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        let payload: Value = serde_json::from_str(&data_lines.join("\n")).unwrap();
        match event_type {
            "start" => summary.start = Some(payload),
            "result" => summary.results.push(payload),
            "source_error" => summary.source_errors.push(payload),
            "done" => summary.done = Some(payload),
            _ => {}
        }
    }
    summary
}

#[derive(Clone)]
struct MockSearchState {
    inflight_slow: Arc<AtomicUsize>,
    total_hits: Arc<AtomicUsize>,
    slow_delay_ms: u64,
    order_log: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Default for MockSearchState {
    fn default() -> Self {
        Self {
            inflight_slow: Arc::new(AtomicUsize::new(0)),
            total_hits: Arc::new(AtomicUsize::new(0)),
            slow_delay_ms: 1200,
            order_log: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }
}

async fn start_mock_search_site(mock: MockSearchState) -> String {
    let router =
        Router::new()
            .route(
                "/s/{idx}",
                get(
                    |State(st): State<MockSearchState>,
                     Path(idx): Path<usize>,
                     Query(q): Query<HashMap<String, String>>| async move {
                        st.total_hits.fetch_add(1, Ordering::SeqCst);
                        st.order_log.lock().unwrap().push(format!("s/{idx}"));
                        let delay = q
                            .get("delayMs")
                            .and_then(|v| v.parse::<u64>().ok())
                            .unwrap_or(50);
                        if delay > 0 {
                            tokio::time::sleep(Duration::from_millis(delay)).await;
                        }
                        if q.get("fail").map(String::as_str) == Some("1") {
                            return (StatusCode::INTERNAL_SERVER_ERROR, "fail").into_response();
                        }
                        let kw = q.get("q").cloned().unwrap_or_default();
                        let html = format!(
                            r#"<div class="book">
                            <a class="name" href="/book/{idx}">{kw}</a>
                            <span class="author">作者</span>
                            <span class="latest">第 10 章</span>
                        </div>"#
                        );
                        ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
                    },
                ),
            )
            .route(
                "/slow-ajax",
                get(|State(st): State<MockSearchState>| async move {
                    st.inflight_slow.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(st.slow_delay_ms)).await;
                    st.inflight_slow.fetch_sub(1, Ordering::SeqCst);
                    "ok"
                }),
            )
            .route(
                "/fast",
                get(
                    |State(st): State<MockSearchState>,
                     Query(q): Query<HashMap<String, String>>| async move {
                        st.total_hits.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        let kw = q.get("q").cloned().unwrap_or_default();
                        let html = format!(
                            r#"<div class="book">
                            <a class="name" href="/book/fast">{kw}</a>
                            <span class="author">作者</span>
                            <span class="latest">第 10 章</span>
                        </div>"#
                        );
                        ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                    },
                ),
            )
            .route(
                "/book/{idx}",
                get(|Path(idx): Path<String>| async move {
                    let html = format!(
                        r#"<html>
                        <h1 class="title">测试书</h1>
                        <div class="author">作者</div>
                        <a class="toc" href="/book/{idx}/toc">目录</a>
                    </html>"#
                    );
                    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                }),
            )
            .route(
                "/book/{idx}/toc",
                get(|Path(idx): Path<String>| async move {
                    let html = format!(
                        r#"<ul id="toc"><li><a href="/book/{idx}/ch/1">第 1 章 起点</a></li></ul>"#
                    );
                    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                }),
            )
            .route(
                "/book/{idx}/ch/1",
                get(|| async move {
                    (
                        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        r#"<div id="content">这是前台正文第一页内容。</div>"#,
                    )
                }),
            )
            .with_state(mock);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

fn make_search_source(name: &str, group: &str, source_url: &str, search_url: &str) -> Value {
    json!({
        "bookSourceName": name,
        "bookSourceUrl": source_url,
        "bookSourceGroup": group,
        "concurrentRate": "0",
        "enabled": true,
        "searchUrl": search_url,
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
            "tocUrl": "a.toc@href"
        },
        "ruleToc": {
            "chapterList": "#toc li",
            "chapterName": "a@text",
            "chapterUrl": "a@href"
        },
        "ruleContent": {
            "content": "#content@text"
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_200_sources_queue_wait_does_not_cause_timeouts() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server(dir.path()).await;
    let base = start_mock_search_site(MockSearchState::default()).await;

    let sources: Vec<Value> = (0..200)
        .map(|i| {
            make_search_source(
                &format!("模拟源{i}"),
                "mock200",
                &format!("{base}#s{i}"),
                &format!("{base}/s/{i}?q={{{{key}}}}"),
            )
        })
        .collect();
    import_sources(&app, Value::Array(sources)).await;

    state.novel_set_search_timeout(Duration::from_millis(300));
    let t0 = Instant::now();
    let sse = collect_sse_events(
        &app,
        "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95%E4%B9%A6&group=mock200",
    )
    .await;
    let elapsed = t0.elapsed();

    let total_sources = sse.start.as_ref().unwrap()["totalSources"]
        .as_u64()
        .unwrap();
    assert_eq!(total_sources, 200);

    let timeout_count = sse
        .source_errors
        .iter()
        .filter(|e| e["timeout"].as_bool() == Some(true))
        .count();
    let mut hit_sources = HashSet::new();
    for r in &sse.results {
        if let Some(arr) = r["sources"].as_array() {
            for s in arr {
                if let Some(id) = s["sourceId"].as_str() {
                    hit_sources.insert(id.to_string());
                }
            }
        }
    }
    assert_eq!(
        timeout_count,
        0,
        "expected 0 timeouts, got {timeout_count} timeouts and {} hits in {:?}",
        hit_sources.len(),
        elapsed
    );
    assert_eq!(
        hit_sources.len(),
        200,
        "expected 200 hits, got {}",
        hit_sources.len()
    );
    assert!(elapsed < Duration::from_secs(10), "elapsed {elapsed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timed_out_js_source_does_not_keep_occupying_slots() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server(dir.path()).await;
    let inflight_slow = Arc::new(AtomicUsize::new(0));
    let base = start_mock_search_site(MockSearchState {
        inflight_slow: Arc::clone(&inflight_slow),
        ..Default::default()
    })
    .await;

    let mut sources: Vec<Value> = (0..16)
        .map(|i| {
            make_search_source(
                &format!("慢JS源{i}"),
                "slow",
                &format!("{base}#slow{i}"),
                &format!(
                    "@js: java.ajax(\"{base}/slow-ajax\"); \"{base}/fast?q=\" + encodeURIComponent(key)"
                ),
            )
        })
        .collect();
    sources.push(make_search_source(
        "快源",
        "fast",
        &format!("{base}#fast0"),
        &format!("{base}/fast?q={{{{key}}}}"),
    ));
    import_sources(&app, Value::Array(sources)).await;

    state.novel_set_search_timeout(Duration::from_millis(200));
    let sse_slow = collect_sse_events(
        &app,
        "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=slow",
    )
    .await;
    let slow_timeouts = sse_slow
        .source_errors
        .iter()
        .filter(|e| e["timeout"].as_bool() == Some(true))
        .count();
    assert_eq!(slow_timeouts, 16, "all 16 slow JS sources should time out");

    state.novel_set_search_timeout(Duration::from_millis(350));
    let t0 = Instant::now();
    let sse_fast = collect_sse_events(
        &app,
        "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=fast",
    )
    .await;
    let fast_elapsed = t0.elapsed();

    let fast_timeouts = sse_fast
        .source_errors
        .iter()
        .filter(|e| e["timeout"].as_bool() == Some(true))
        .count();
    let fast_hits = sse_fast.done.as_ref().unwrap()["totalResults"]
        .as_u64()
        .unwrap();

    assert_eq!(
        fast_timeouts, 0,
        "fast search timed out ({fast_timeouts} timeouts, fast_hits={fast_hits}, fast_elapsed={fast_elapsed:?})"
    );
    assert_eq!(fast_hits, 1, "expected fast source hit");
    assert!(
        fast_elapsed < Duration::from_millis(300),
        "fast search blocked by lingering slow tasks: {fast_elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn foreground_chapter_read_not_starved_by_saturated_search() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 8;
        cfg.novel.http_concurrency = 4;
        cfg.novel.js_concurrency = 4;
    })
    .await;

    let inflight_slow = Arc::new(AtomicUsize::new(0));
    let base = start_mock_search_site(MockSearchState {
        inflight_slow: Arc::clone(&inflight_slow),
        slow_delay_ms: 800,
        ..Default::default()
    })
    .await;

    let mut sources: Vec<Value> = (0..12)
        .map(|i| {
            make_search_source(
                &format!("后台慢源{i}"),
                "bg",
                &format!("{base}#bg{i}"),
                &format!("{base}/slow-ajax?i={i}"),
            )
        })
        .collect();
    sources.push(make_search_source(
        "前台快源",
        "fg",
        &format!("{base}#fg0"),
        &format!("{base}/fast?q={{{{key}}}}"),
    ));
    let conf = import_sources(&app, Value::Array(sources)).await;
    let fg_source_id = conf["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "前台快源")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        ADMIN_KEY,
        Some(json!({
            "sourceId": fg_source_id,
            "bookUrl": format!("{base}/book/fg"),
            "name": "测试书",
            "author": "作者",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "add shelf failed: {added}");
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    state.novel_set_search_timeout(Duration::from_secs(5));
    let app_bg = app.clone();
    let bg_handle = tokio::spawn(async move {
        collect_sse_events(
            &app_bg,
            "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=bg",
        )
        .await
    });

    // Wait until background search saturates the 3 background HTTP slots.
    for _ in 0..50 {
        if inflight_slow.load(Ordering::SeqCst) >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        inflight_slow.load(Ordering::SeqCst) >= 3,
        "expected background search to saturate background slots"
    );

    let t0 = Instant::now();
    let (st, ch) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/0"),
        ADMIN_KEY,
        None,
    )
    .await;
    let fg_elapsed = t0.elapsed();
    assert_eq!(st, StatusCode::OK, "foreground chapter failed: {ch}");
    assert!(
        ch["content"]
            .as_str()
            .unwrap()
            .contains("这是前台正文第一页内容"),
        "unexpected content: {ch}"
    );
    assert!(
        fg_elapsed < Duration::from_millis(350),
        "foreground chapter starved by background search: {fg_elapsed:?}"
    );

    let _ = bg_handle.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn all_concurrency_limits_one_completes_without_deadlock() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 1;
        cfg.novel.http_concurrency = 1;
        cfg.novel.js_concurrency = 1;
    })
    .await;

    let base = start_mock_search_site(MockSearchState {
        slow_delay_ms: 30,
        ..Default::default()
    })
    .await;

    let src_js = make_search_source(
        "极限1源",
        "one",
        &format!("{base}#one0"),
        &format!(
            "@js: java.ajax(\"{base}/slow-ajax\"); \"{base}/fast?q=\" + encodeURIComponent(key)"
        ),
    );
    let conf = import_sources(&app, json!([src_js])).await;
    let source_id = conf["sources"][0]["id"].as_str().unwrap().to_string();

    state.novel_set_search_timeout(Duration::from_secs(5));
    let sse = tokio::time::timeout(
        Duration::from_secs(5),
        collect_sse_events(
            &app,
            "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=one",
        ),
    )
    .await
    .expect("search with 1/1/1 limits must not deadlock");
    assert_eq!(sse.done.as_ref().unwrap()["totalResults"], 1);

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        ADMIN_KEY,
        Some(json!({
            "sourceId": source_id,
            "bookUrl": format!("{base}/book/one"),
            "name": "测试书",
            "author": "作者",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap();
    let (st, ch) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/chapters/0"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ch["content"].as_str().unwrap().contains("前台正文"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn search_total_timeout_returns_partial_and_discards_queue() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 4;
        cfg.novel.http_concurrency = 16;
    })
    .await;

    let total_hits = Arc::new(AtomicUsize::new(0));
    let base = start_mock_search_site(MockSearchState {
        total_hits: Arc::clone(&total_hits),
        ..Default::default()
    })
    .await;

    let sources: Vec<Value> = (0..50)
        .map(|i| {
            make_search_source(
                &format!("慢排队源{i}"),
                "cap",
                &format!("{base}#cap{i}"),
                &format!("{base}/s/{i}?q={{{{key}}}}&delayMs=100"),
            )
        })
        .collect();
    import_sources(&app, Value::Array(sources)).await;

    state.novel_set_search_timeout(Duration::from_secs(5));
    state.novel_set_search_total_timeout(Duration::from_millis(250));

    let sse = collect_sse_events(
        &app,
        "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=cap",
    )
    .await;
    let done = sse.done.as_ref().expect("done event should be emitted");
    let unfinished = done["unfinishedSources"].as_u64().unwrap();
    assert!(
        unfinished >= 30,
        "expected >= 30 unfinished sources on 250ms total timeout, got {done}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let hits = total_hits.load(Ordering::SeqCst);
    assert!(
        hits <= 16,
        "expected queued sources discarded after total timeout, but mock saw {hits}/50 requests"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn search_disconnect_discards_queued_sources() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 4;
        cfg.novel.http_concurrency = 16;
    })
    .await;

    let total_hits = Arc::new(AtomicUsize::new(0));
    let base = start_mock_search_site(MockSearchState {
        total_hits: Arc::clone(&total_hits),
        ..Default::default()
    })
    .await;

    let sources: Vec<Value> = (0..80)
        .map(|i| {
            make_search_source(
                &format!("断开丢弃源{i}"),
                "disc",
                &format!("{base}#disc{i}"),
                &format!("{base}/s/{i}?q={{{{key}}}}&delayMs=150"),
            )
        })
        .collect();
    import_sources(&app, Value::Array(sources)).await;

    state.novel_set_search_timeout(Duration::from_secs(5));
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=disc")
        .header("X-API-Key", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let mut resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _first_frame = resp.body_mut().frame().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(resp);

    tokio::time::sleep(Duration::from_millis(250)).await;
    let hits = total_hits.load(Ordering::SeqCst);
    assert!(
        hits <= 8,
        "expected queued sources discarded on client disconnect, but mock saw {hits}/80 requests"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_health_orders_success_before_failed_without_skipping() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 1;
        cfg.novel.http_concurrency = 4;
    })
    .await;

    let order_log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let base = start_mock_search_site(MockSearchState {
        order_log: Arc::clone(&order_log),
        ..Default::default()
    })
    .await;

    // Import order: s/0 (will fail), s/1 (will fail), s/2 (will succeed).
    let sources = json!([
        make_search_source(
            "源0-先失败",
            "ord",
            &format!("{base}#ord0"),
            &format!("{base}/s/0?q={{{{key}}}}&delayMs=0&fail=1"),
        ),
        make_search_source(
            "源1-也失败",
            "ord",
            &format!("{base}#ord1"),
            &format!("{base}/s/1?q={{{{key}}}}&delayMs=0&fail=1"),
        ),
        make_search_source(
            "源2-成功",
            "ord",
            &format!("{base}#ord2"),
            &format!("{base}/s/2?q={{{{key}}}}&delayMs=0"),
        ),
    ]);
    import_sources(&app, sources).await;
    state.novel_set_search_timeout(Duration::from_secs(5));

    // Round 1 establishes in-memory health records (500 triggers legado retry, so dedup consecutive hits).
    let sse1 = collect_sse_events(
        &app,
        "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=ord",
    )
    .await;
    assert_eq!(sse1.done.as_ref().unwrap()["completedSources"], 3);
    let mut log1 = order_log.lock().unwrap().clone();
    log1.dedup();
    assert_eq!(
        log1,
        vec!["s/0", "s/1", "s/2"],
        "first round follows custom_order"
    );

    order_log.lock().unwrap().clear();

    // Round 2 must run s/2 first, followed by s/0 then s/1 (same tier preserves custom_order, none skipped).
    let sse2 = collect_sse_events(
        &app,
        "/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95&group=ord",
    )
    .await;
    assert_eq!(sse2.done.as_ref().unwrap()["completedSources"], 3);
    let mut log2 = order_log.lock().unwrap().clone();
    log2.dedup();
    assert_eq!(
        log2,
        vec!["s/2", "s/0", "s/1"],
        "second round should prioritize healthy source s/2 while keeping failed sources in custom_order"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_all_sources_uses_shared_concurrency_and_keeps_format() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 4;
    })
    .await;

    let base = start_mock_search_site(MockSearchState::default()).await;
    let sources: Vec<Value> = (0..4)
        .map(|i| {
            make_search_source(
                &format!("全测源{i}"),
                "batch",
                &format!("{base}#batch{i}"),
                &format!("{base}/s/{i}?q={{{{key}}}}&delayMs=80"),
            )
        })
        .collect();
    import_sources(&app, Value::Array(sources)).await;

    let (st, started) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/test-all",
        ADMIN_KEY,
        Some(json!({ "keyword": "测试书" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(started["started"], true);
    assert_eq!(started["total"], 4);

    let mut final_status = Value::Null;
    for _ in 0..80 {
        let (st, status) = api(
            &app,
            Method::GET,
            "/api/rr/v1/novel/sources/test-all/status",
            ADMIN_KEY,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if status["running"] == false && status["completed"] == 4 {
            final_status = status;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(final_status["passed"], 4, "status: {final_status}");
    assert_eq!(final_status["failed"], 0, "status: {final_status}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn swap_candidates_stream_emits_incrementally_and_matches_json() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server(dir.path()).await;
    let base = start_mock_search_site(MockSearchState::default()).await;

    let conf = import_sources(
        &app,
        json!([
            make_search_source(
                "当前慢源",
                "swap",
                &format!("{base}#cur"),
                &format!("{base}/s/0?q={{{{key}}}}&delayMs=320"),
            ),
            make_search_source(
                "快速候选源",
                "swap",
                &format!("{base}#fastcand"),
                &format!("{base}/s/1?q={{{{key}}}}&delayMs=20"),
            ),
        ]),
    )
    .await;
    let cur_source_id = conf["sources"][0]["id"].as_str().unwrap().to_string();

    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        ADMIN_KEY,
        Some(json!({
            "sourceId": cur_source_id,
            "bookUrl": format!("{base}/book/0"),
            "name": "测试书",
            "author": "作者",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap().to_string();
    state.novel_set_search_timeout(Duration::from_secs(5));

    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "/api/rr/v1/novel/books/{book_id}/swap-candidates/stream"
        ))
        .header("X-API-Key", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let mut resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let t0 = Instant::now();
    let mut saw_fast_before_slow = false;
    let mut raw_text = String::new();
    let mut done_payload = Value::Null;
    let mut streamed_candidates = Vec::new();
    while let Some(frame_res) = resp.body_mut().frame().await {
        let frame = frame_res.unwrap();
        if let Some(data) = frame.data_ref() {
            let chunk = String::from_utf8_lossy(data);
            raw_text.push_str(&chunk);
            while let Some(idx) = raw_text.find("\n\n") {
                let block = raw_text[..idx].to_string();
                raw_text = raw_text[idx + 2..].to_string();
                let mut ev_type = "";
                let mut data_lines = Vec::new();
                for line in block.lines() {
                    if let Some(ev) = line.strip_prefix("event:") {
                        ev_type = ev.trim();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        data_lines.push(d.trim());
                    }
                }
                if data_lines.is_empty() {
                    continue;
                }
                let val: Value = serde_json::from_str(&data_lines.join("\n")).unwrap();
                if ev_type == "candidate" {
                    if val["sourceName"] == "快速候选源"
                        && t0.elapsed() < Duration::from_millis(250)
                    {
                        saw_fast_before_slow = true;
                    }
                    streamed_candidates.push(val);
                } else if ev_type == "done" {
                    done_payload = val;
                }
            }
        }
    }

    assert!(
        saw_fast_before_slow,
        "fast candidate should stream before slow source finishes"
    );
    assert_eq!(streamed_candidates.len(), 2);
    assert_eq!(done_payload["totalCandidates"], 2);
    assert_eq!(done_payload["unfinishedSources"], 0);

    let (st, json_res) = api(
        &app,
        Method::GET,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-candidates"),
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(json_res["bookId"], book_id);
    assert_eq!(json_res["unfinishedSources"], 0);
    let json_cands = json_res["candidates"].as_array().unwrap();
    assert_eq!(json_cands.len(), 2);
    assert_eq!(json_cands[0]["isCurrent"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn swap_candidates_stream_total_timeout_and_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 4;
        cfg.novel.http_concurrency = 16;
    })
    .await;

    let total_hits = Arc::new(AtomicUsize::new(0));
    let base = start_mock_search_site(MockSearchState {
        total_hits: Arc::clone(&total_hits),
        ..Default::default()
    })
    .await;

    let sources: Vec<Value> = (0..40)
        .map(|i| {
            make_search_source(
                &format!("换源测试{i}"),
                "swaptmo",
                &format!("{base}#sw{i}"),
                &format!("{base}/s/{i}?q={{{{key}}}}&delayMs=120"),
            )
        })
        .collect();
    let conf = import_sources(&app, Value::Array(sources)).await;
    let first_id = conf["sources"][0]["id"].as_str().unwrap().to_string();
    let (st, added) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/shelf",
        ADMIN_KEY,
        Some(json!({
            "sourceId": first_id,
            "bookUrl": format!("{base}/book/0"),
            "name": "测试书",
            "author": "作者",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let book_id = added["book"]["id"].as_str().unwrap().to_string();

    state.novel_set_search_timeout(Duration::from_secs(5));
    state.novel_set_swap_candidates_total_timeout(Duration::from_millis(220));

    let sse = collect_sse_events(
        &app,
        &format!("/api/rr/v1/novel/books/{book_id}/swap-candidates/stream"),
    )
    .await;
    let done = sse.done.as_ref().expect("done frame should arrive");
    let unfinished = done["unfinishedSources"].as_u64().unwrap();
    assert!(
        unfinished >= 20,
        "expected >= 20 unfinishedSources on 220ms cap, got {done}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let hits_after_timeout = total_hits.load(Ordering::SeqCst);
    assert!(
        hits_after_timeout <= 16,
        "expected queued candidate searches discarded, saw {hits_after_timeout}/40"
    );

    // Disconnect test
    total_hits.store(0, Ordering::SeqCst);
    state.novel_set_swap_candidates_total_timeout(Duration::from_secs(10));
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "/api/rr/v1/novel/books/{book_id}/swap-candidates/stream"
        ))
        .header("X-API-Key", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let mut resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _first = resp.body_mut().frame().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(resp);

    tokio::time::sleep(Duration::from_millis(220)).await;
    let hits_after_disc = total_hits.load(Ordering::SeqCst);
    assert!(
        hits_after_disc <= 8,
        "expected queued candidate searches discarded on disconnect, saw {hits_after_disc}/40"
    );
}
