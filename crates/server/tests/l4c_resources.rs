use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{Method, Request, StatusCode, header},
    routing::get,
};
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role, resources::ResourceProfile};
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path as StdPath;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tower::ServiceExt;

const ADMIN_KEY: &str = "l4c-admin-key";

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

/// Only a guard against hanging; no test waits this long when it passes.
const HANG_GUARD: Duration = Duration::from_secs(60);
/// Long enough that counting it as a source's own time is unmistakable.
const FIRST_SEARCH_HOLD: Duration = Duration::from_secs(3);

/// Holds the first search it receives for [`FIRST_SEARCH_HOLD`].
#[derive(Clone, Default)]
struct MockTestSite {
    first_search: Arc<OnceLock<String>>,
}

impl MockTestSite {
    fn without_hold() -> Self {
        Self {
            first_search: Arc::new(OnceLock::from(String::new())),
        }
    }
}

async fn start_mock_test_site(site: MockTestSite) -> String {
    let router = Router::new()
        .route(
            "/search/{tag}",
            get(
                |State(site): State<MockTestSite>,
                 Path(tag): Path<String>,
                 Query(q): Query<HashMap<String, String>>| async move {
                    if site.first_search.set(tag.clone()).is_ok() {
                        tokio::time::sleep(FIRST_SEARCH_HOLD).await;
                    }
                    let kw = q.get("q").cloned().unwrap_or_default();
                    let html = format!(
                        r#"<div class="book">
                            <a class="name" href="/book/{tag}">{kw}</a>
                            <span class="author">作者</span>
                            <span class="latest">第 1 章</span>
                        </div>"#
                    );
                    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                },
            ),
        )
        .route(
            "/book/{tag}",
            get(|Path(tag): Path<String>| async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let html = format!(
                    r#"<html>
                        <h1 class="title">测试书</h1>
                        <div class="author">作者</div>
                        <a class="toc" href="/book/{tag}/toc">目录</a>
                    </html>"#
                );
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/book/{tag}/toc",
            get(|Path(tag): Path<String>| async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let html = format!(
                    r#"<ul id="toc"><li><a href="/book/{tag}/ch/1">第 1 章 起点</a></li></ul>"#
                );
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
            }),
        )
        .route(
            "/book/{tag}/ch/1",
            get(|| async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    r#"<div id="content">这是正文内容。</div>"#,
                )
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

fn make_source(name: &str, source_url: &str, search_url: &str) -> Value {
    json!({
        "bookSourceName": name,
        "bookSourceUrl": source_url,
        "bookSourceGroup": "testall",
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

/// The HTTP transport's unit test proves that queue wait pauses the budget; this one checks
/// that test-all reports the budget's time instead of the wall clock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_all_with_single_http_permit_excludes_queue_wait_from_elapsed() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 4;
        cfg.novel.http_concurrency = 1;
        cfg.novel.js_concurrency = 1;
    })
    .await;

    let site = MockTestSite::default();
    let base = start_mock_test_site(site.clone()).await;
    let sources: Vec<Value> = (0..4)
        .map(|n| {
            make_source(
                &format!("源-{n}"),
                &format!("{base}#s{n}"),
                &format!("{base}/search/s{n}?q={{{{key}}}}"),
            )
        })
        .collect();
    import_sources(&app, json!(sources)).await;

    let started = Instant::now();

    let (st, resp) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/test-all",
        ADMIN_KEY,
        Some(json!({ "keyword": "测试" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "test-all start failed: {resp}");

    let deadline = Instant::now() + HANG_GUARD;
    loop {
        let (st, status) = api(
            &app,
            Method::GET,
            "/api/rr/v1/novel/sources/test-all/status",
            ADMIN_KEY,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if status["running"].as_bool() == Some(false)
            && status["completed"].as_u64().unwrap_or(0) >= 4
        {
            break;
        }
        assert!(Instant::now() < deadline, "test-all timed out: {status}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let wall = started.elapsed();

    let (st, list) = api(
        &app,
        Method::GET,
        "/api/rr/v1/novel/sources",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);

    // The other three sources queued behind the held one, so each of their own times is
    // shorter than the whole run by the hold; the last one to finish would otherwise report
    // nearly all of it. Half the hold is left for the sources not starting at the same time.
    let held = site.first_search.get().unwrap();
    let limit = wall - FIRST_SEARCH_HOLD / 2;
    for item in items {
        assert_eq!(
            item["lastTestStatus"].as_str(),
            Some("ok"),
            "source failed: {item}"
        );
        for step in ["search", "bookInfo", "toc", "content"] {
            let detail = &item["lastTestDetail"][step];
            assert_eq!(detail["ok"].as_bool(), Some(true), "{step}: {item}");
            assert!(detail["elapsedMs"].is_u64(), "{step}: {item}");
        }
        let total = Duration::from_millis(item["lastTestMs"].as_u64().unwrap());
        let own = item["name"].as_str().unwrap().replace("源-", "s");
        if own == *held {
            assert!(total >= FIRST_SEARCH_HOLD, "held time is missing: {item}");
        } else {
            let search = item["lastTestDetail"]["search"]["elapsedMs"].as_u64();
            let search = Duration::from_millis(search.unwrap());
            assert!(
                total < limit && search < limit,
                "queue wait counted in {search:?} or {total:?} of {wall:?}: {item}"
            );
        }
    }
}

#[test]
fn config_accepts_zero_auto_overrides_for_worker_and_novel() {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        tmp,
        r#"
[resources]
profile = "low"
memory_target_mb = 0

[worker]
heavy_permits = 0

[novel]
search_concurrency = 0
http_concurrency = 0
js_concurrency = 0
"#
    )
    .unwrap();
    let res = AppConfig::load(Some(tmp.path()));
    assert!(res.is_ok(), "0 should be valid as auto override: {res:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_all_all_concurrency_one_no_deadlock() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.novel.search_concurrency = 1;
        cfg.novel.http_concurrency = 1;
        cfg.novel.js_concurrency = 1;
    })
    .await;

    let base = start_mock_test_site(MockTestSite::without_hold()).await;
    let js_source = make_source(
        "JS源-1",
        &format!("{base}#js1"),
        &format!(
            "@js: java.ajax(\"{base}/book/js1\"); \"{base}/search/js1?q=\" + encodeURIComponent(key)"
        ),
    );
    import_sources(&app, json!([js_source])).await;

    let (st, resp) = api(
        &app,
        Method::POST,
        "/api/rr/v1/novel/sources/test-all",
        ADMIN_KEY,
        Some(json!({ "keyword": "测试" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "test-all failed: {resp}");

    let deadline = Instant::now() + HANG_GUARD;
    loop {
        let (st, status) = api(
            &app,
            Method::GET,
            "/api/rr/v1/novel/sources/test-all/status",
            ADMIN_KEY,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if status["running"].as_bool() == Some(false)
            && status["completed"].as_u64().unwrap_or(0) >= 1
        {
            break;
        }
        assert!(Instant::now() < deadline, "test-all deadlocked: {status}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (st, list) = api(
        &app,
        Method::GET,
        "/api/rr/v1/novel/sources",
        ADMIN_KEY,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let item = &list["items"].as_array().unwrap()[0];
    assert_eq!(item["lastTestStatus"].as_str(), Some("ok"), "{item}");
}

#[test]
fn swap_toc_cache_capacity_and_raw_image_permits_follow_profile_and_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for (profile, exp_heavy, exp_raw, exp_db_mb, exp_swap) in [
            (ResourceProfile::Low, 1usize, 2usize, 8usize, 8usize),
            (ResourceProfile::Balanced, 2, 4, 16, 16),
            (ResourceProfile::High, 3, 8, 32, 64),
        ] {
            let sub = dir.path().join(profile.as_str());
            std::fs::create_dir_all(&sub).unwrap();
            let mut cfg = AppConfig::default();
            cfg.database.path = sub.join("app.sqlite");
            cfg.storage.cache_dir = sub.join("cache");
            cfg.storage.data_dir = sub.join("data");
            cfg.resources.profile = profile;
            let resolved = cfg.resolve_resources_with(komga_core::SystemMemoryProbe {
                cgroup_limit_mb: None,
                physical_memory_mb: None,
                cpu_cores: 4,
            });
            assert_eq!(resolved.heavy_permits, exp_heavy);
            assert_eq!(resolved.raw_image_permits, exp_raw);
            assert_eq!(resolved.db_cache_size_mb, exp_db_mb);
            assert_eq!(resolved.swap_toc_cache_entries, exp_swap);

            let pools =
                DbPools::connect_with_cache_size_mb(&cfg.database, resolved.db_cache_size_mb)
                    .await
                    .unwrap();
            let (pragma_cache,): (i64,) = sqlx::query_as("PRAGMA cache_size;")
                .fetch_one(&pools.reader)
                .await
                .unwrap();
            assert_eq!(pragma_cache, -(exp_db_mb as i64 * 1000));

            let state = AppState::new_with_resources(cfg, pools, resolved);
            assert_eq!(state.imaging.raw_image_permits(), exp_raw);
        }

        // Explicit non-zero overrides beat low profile derived values.
        let ov_dir = dir.path().join("override");
        std::fs::create_dir_all(&ov_dir).unwrap();
        let mut cfg = AppConfig::default();
        cfg.database.path = ov_dir.join("app.sqlite");
        cfg.database.cache_size_mb = 12;
        cfg.storage.cache_dir = ov_dir.join("cache");
        cfg.storage.data_dir = ov_dir.join("data");
        cfg.resources.profile = ResourceProfile::Low;
        cfg.worker.heavy_permits = 3;
        cfg.worker.raw_image_permits = 7;
        let resolved = cfg.resolve_resources_with(komga_core::SystemMemoryProbe {
            cgroup_limit_mb: None,
            physical_memory_mb: None,
            cpu_cores: 4,
        });
        let pools = DbPools::connect_with_cache_size_mb(&cfg.database, resolved.db_cache_size_mb)
            .await
            .unwrap();
        let (pragma_cache,): (i64,) = sqlx::query_as("PRAGMA cache_size;")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
        assert_eq!(pragma_cache, -12000);
        let state = AppState::new_with_resources(cfg, pools, resolved);
        assert_eq!(state.resources.heavy_permits, 3);
        assert_eq!(state.imaging.raw_image_permits(), 7);
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn memory_pressure_pauses_new_background_tasks_but_keeps_one_and_never_blocks_foreground() {
    #[derive(Clone)]
    struct GateSite {
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
        first_entered: Arc<Notify>,
        release_first: Arc<Notify>,
        released: Arc<AtomicBool>,
    }

    let dir = tempfile::tempdir().unwrap();
    let (state, app) = setup_server_with(dir.path(), |cfg| {
        cfg.resources.profile = ResourceProfile::Low; // 512 MiB target -> 435.2 MiB 85% threshold
        cfg.novel.search_concurrency = 4;
        cfg.novel.http_concurrency = 4;
        cfg.novel.js_concurrency = 4;
    })
    .await;

    // Seed a comic CBZ library and scan it while memory is normal so we can test foreground cover fetch later.
    let fixtures = StdPath::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    let comic_root = dir.path().join("comics");
    std::fs::create_dir_all(&comic_root).unwrap();
    assert!(
        std::process::Command::new("python3")
            .args([
                "-B",
                "-c",
                "import sys, zipfile\nfrom generate import PNG\nwith zipfile.ZipFile(sys.argv[1], 'w') as z: z.writestr('001.png', PNG)\n",
            ])
            .env("PYTHONPATH", fixtures)
            .arg(comic_root.join("book.cbz"))
            .status()
            .unwrap()
            .success()
    );
    sqlx::query("INSERT INTO library (id, name, root) VALUES ('lib-comic', 'Comic', ?)")
        .bind(comic_root.to_str().unwrap())
        .execute(&state.pools.writer)
        .await
        .unwrap();
    state.jobs.request_scan("lib-comic", false).await.unwrap();
    while state
        .jobs
        .run_once(|claim| state.execute_job(claim))
        .await
        .unwrap()
    {}
    let comic_book_id: String = sqlx::query_scalar("SELECT id FROM book LIMIT 1")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();

    // Start mock novel site where source 0 blocks until `release_first` fires.
    let gate_site = GateSite {
        active: Arc::new(AtomicUsize::new(0)),
        max_active: Arc::new(AtomicUsize::new(0)),
        first_entered: Arc::new(Notify::new()),
        release_first: Arc::new(Notify::new()),
        released: Arc::new(AtomicBool::new(false)),
    };
    let router = Router::new()
        .route(
            "/bg/{idx}",
            get(
                |State(gs): State<GateSite>, Path(idx): Path<usize>| async move {
                    let cur = gs.active.fetch_add(1, Ordering::SeqCst) + 1;
                    gs.max_active.fetch_max(cur, Ordering::SeqCst);
                    if idx == 0 {
                        gs.first_entered.notify_waiters();
                        let _ = tokio::time::timeout(
                            HANG_GUARD,
                            gs.release_first.notified(),
                        )
                        .await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        // Once released, stay open until another one joins, so that
                        // overlap is not a race.
                        for _ in 0..500 {
                            if !gs.released.load(Ordering::SeqCst)
                                || gs.max_active.load(Ordering::SeqCst) >= 2
                            {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                    gs.active.fetch_sub(1, Ordering::SeqCst);
                    (
                        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        r#"<div class="book"><a class="name" href="/book/1">测试书</a><span class="author">作者</span></div>"#,
                    )
                },
            ),
        )
        .route(
            "/fg/book",
            get(|| async move {
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    r#"<html><h1 class="title">前台书</h1><div class="author">作者</div><a class="toc" href="/fg/toc">目录</a></html>"#,
                )
            }),
        )
        .route(
            "/fg/toc",
            get(|| async move {
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    r#"<ul id="toc"><li><a href="/fg/ch/1">第1章</a></li></ul>"#,
                )
            }),
        )
        .route(
            "/fg/ch/1",
            get(|| async move {
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    r#"<div id="content">前台正文立即返回。</div>"#,
                )
            }),
        )
        .with_state(gate_site.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let mut sources: Vec<Value> = (0..4)
        .map(|i| {
            make_source(
                &format!("压力源{i}"),
                &format!("{base}#p{i}"),
                &format!("{base}/bg/{i}?q={{{{key}}}}"),
            )
        })
        .collect();
    sources.push(make_source(
        "前台阅读源",
        &format!("{base}#fg"),
        &format!("{base}/bg/99?q={{{{key}}}}"),
    ));
    let conf = import_sources(&app, Value::Array(sources)).await;
    let fg_source_id = conf["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "前台阅读源")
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
            "bookUrl": format!("{base}/fg/book"),
            "name": "前台书",
            "author": "作者",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "add shelf failed: {added}");
    let novel_book_id = added["book"]["id"].as_str().unwrap().to_string();

    // Inject RSS = 500 MiB (> 85% of 512 MiB = 435.2 MiB).
    let rss_bytes = Arc::new(AtomicU64::new(500 * 1024 * 1024));
    let rss_reader = Arc::clone(&rss_bytes);
    state.set_memory_pressure_reader(Arc::new(move || Some(rss_reader.load(Ordering::SeqCst))));
    state.novel_set_search_timeout(HANG_GUARD * 2);

    // Launch background novel search (5 sources, concurrency 4 -> must cap at 1 under pressure).
    let first_fut = gate_site.first_entered.notified();
    let app_bg = app.clone();
    let search_task = tokio::spawn(async move {
        let req = Request::builder()
            .method(Method::GET)
            .uri("/api/rr/v1/novel/search?q=%E6%B5%8B%E8%AF%95")
            .header("X-API-Key", ADMIN_KEY)
            .body(Body::empty())
            .unwrap();
        let resp = app_bg.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        resp.into_body().collect().await.unwrap().to_bytes()
    });

    tokio::time::timeout(HANG_GUARD, first_fut)
        .await
        .expect("at least 1 background task must start even above 85% RSS");

    // A library scan is another lane: it may keep one job running beside the search.
    state.jobs.request_scan("lib-comic", false).await.unwrap();
    let st_job = state.clone();
    let scan_job_task = tokio::spawn(async move {
        st_job
            .jobs
            .run_once(|claim| st_job.execute_job(claim))
            .await
    });

    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        gate_site.max_active.load(Ordering::SeqCst),
        1,
        "no second background source task may open while RSS > 85%"
    );
    tokio::time::timeout(HANG_GUARD, scan_job_task)
        .await
        .expect("a running search must not stop the only scan job")
        .unwrap()
        .unwrap();

    // Foreground novel chapter read AND foreground comic cover must NOT be blocked!
    // The background search stays open until they have finished.
    let (st, ch) = tokio::time::timeout(
        HANG_GUARD,
        api(
            &app,
            Method::GET,
            &format!("/api/rr/v1/novel/books/{novel_book_id}/chapters/0"),
            ADMIN_KEY,
            None,
        ),
    )
    .await
    .expect("foreground chapter must not wait for background work");
    assert_eq!(st, StatusCode::OK, "foreground chapter failed: {ch}");
    assert!(ch["content"].as_str().unwrap().contains("前台正文立即返回"));

    let cover_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/books/{comic_book_id}/thumbnail"))
        .header("X-API-Key", ADMIN_KEY)
        .body(Body::empty())
        .unwrap();
    let cover_resp = tokio::time::timeout(HANG_GUARD, app.clone().oneshot(cover_req))
        .await
        .expect("foreground cover must not wait for background work")
        .unwrap();
    assert_eq!(cover_resp.status(), StatusCode::OK);
    assert!(!search_task.is_finished());
    assert_eq!(gate_site.active.load(Ordering::SeqCst), 1);

    // Drop RSS to 50% (256 MiB) and release source 0 -> remaining background tasks run concurrently!
    rss_bytes.store(256 * 1024 * 1024, Ordering::SeqCst);
    state.memory_gate.notify_rss_changed();
    gate_site.released.store(true, Ordering::SeqCst);
    gate_site.release_first.notify_one();

    let search_bytes = tokio::time::timeout(HANG_GUARD, search_task)
        .await
        .expect("search should finish after RSS drops")
        .unwrap();
    let search_text = String::from_utf8_lossy(&search_bytes);
    assert!(search_text.contains("event:done"), "{search_text}");
    assert!(
        gate_site.max_active.load(Ordering::SeqCst) >= 2,
        "expected concurrent background execution after RSS dropped below 85%, got max_active={}",
        gate_site.max_active.load(Ordering::SeqCst)
    );
}
