use komga_legado::model::book_source::book_source_from_value;
use komga_legado::{
    BoxFuture, EngineConfig, HttpRequest, HttpResponse, HttpTransport, JsSandboxConfig,
    LegadoEngine, LegadoError, PriorityGate, RequestPriority, SearchContext, TocContext,
    VerificationCodeProvider, VerificationRequest,
};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

/// Only a guard against hanging; no test waits this long when it passes.
const HANG_GUARD: Duration = Duration::from_secs(30);

/// `/ajax-slow` blocks until the test adds a permit to `ajax_release`.
struct MockTransport {
    ajax_release: Semaphore,
    ajax_started: Semaphore,
    ajax_count: AtomicUsize,
}

impl MockTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            ajax_release: Semaphore::new(0),
            ajax_started: Semaphore::new(0),
            ajax_count: AtomicUsize::new(0),
        })
    }
}

impl HttpTransport for MockTransport {
    fn send<'a>(&'a self, req: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
        Box::pin(async move {
            if req.url.contains("/ajax-slow") {
                self.ajax_count.fetch_add(1, Ordering::SeqCst);
                self.ajax_started.add_permits(1);
                self.ajax_release.acquire().await.unwrap().forget();
                return Ok(HttpResponse {
                    url: req.url,
                    status: 200,
                    headers: Vec::new(),
                    body: b"ajax-ok".to_vec(),
                });
            }
            if req.url.contains("/ajax-quick") {
                return Ok(HttpResponse {
                    url: req.url,
                    status: 200,
                    headers: Vec::new(),
                    body: br#"{"token":"ok"}"#.to_vec(),
                });
            }
            Ok(HttpResponse {
                url: req.url,
                status: 200,
                headers: Vec::new(),
                body: br#"<div class="book"><a class="name" href="/b/1">TestBook</a></div>"#
                    .to_vec(),
            })
        })
    }
}

struct GateVerificationProvider {
    started: Arc<Notify>,
    release: Arc<Notify>,
    released: Arc<AtomicBool>,
}

impl VerificationCodeProvider for GateVerificationProvider {
    fn solve<'a>(
        &'a self,
        _req: VerificationRequest,
    ) -> BoxFuture<'a, Result<String, LegadoError>> {
        Box::pin(async move {
            self.started.notify_waiters();
            while !self.released.load(Ordering::Acquire) {
                let n = self.release.notified();
                tokio::pin!(n);
                n.as_mut().enable();
                if self.released.load(Ordering::Acquire) {
                    break;
                }
                n.await;
            }
            Ok("4242".to_string())
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn priority_gate_reserves_quarter_for_foreground_and_handles_one() {
    for (limit, expected_fg, expected_bg) in
        [(1, 0, 1), (2, 1, 1), (4, 1, 3), (5, 2, 3), (48, 12, 36)]
    {
        let gate = PriorityGate::new(limit);
        assert_eq!(gate.total_limit(), limit);
        assert_eq!(gate.reserved_for_foreground(), expected_fg);
        assert_eq!(gate.bg_limit(), expected_bg);
    }

    // limit = 4: saturate 3 Background permits, 1 Foreground permit still succeeds immediately.
    let gate = Arc::new(PriorityGate::new(4));
    let b1 = gate.acquire(RequestPriority::Background).await;
    let b2 = gate.acquire(RequestPriority::Background).await;
    let b3 = gate.acquire(RequestPriority::Background).await;
    let fg = tokio::time::timeout(HANG_GUARD, gate.acquire(RequestPriority::Foreground))
        .await
        .expect("foreground permit should remain available when background is full");
    drop((b1, b2, b3, fg));

    // limit = 1: shared cleanly without deadlock.
    let gate1 = Arc::new(PriorityGate::new(1));
    let p = gate1.acquire(RequestPriority::Background).await;
    let g1 = Arc::clone(&gate1);
    let fg_fut = tokio::spawn(async move { g1.acquire(RequestPriority::Foreground).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!fg_fut.is_finished());
    drop(p);
    let fg_permit = tokio::time::timeout(HANG_GUARD, fg_fut)
        .await
        .unwrap()
        .unwrap();
    drop(fg_permit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_ajax_yields_js_permit_and_reacquires_without_deadlock() {
    let transport = MockTransport::new();

    let engine = Arc::new(
        LegadoEngine::new(EngineConfig {
            js_concurrency: 1,
            ..Default::default()
        })
        .unwrap()
        .with_transport(Arc::clone(&transport) as Arc<dyn HttpTransport>),
    );

    let slow_src = book_source_from_value(json!({
        "bookSourceName": "slow-ajax-js",
        "bookSourceUrl": "https://slow-ajax.example",
        "concurrentRate": "0",
        "searchUrl": "@js: java.ajax('https://slow-ajax.example/ajax-slow'); 'https://slow-ajax.example/list'",
        "ruleSearch": { "bookList": "div.book", "name": "a.name@text", "bookUrl": "a.name@href" }
    }))
    .unwrap();

    let fast_src = book_source_from_value(json!({
        "bookSourceName": "fast-js",
        "bookSourceUrl": "https://fast-js.example",
        "concurrentRate": "0",
        "searchUrl": "@js: 'https://fast-js.example/list?x=' + (1 + 2)",
        "ruleSearch": { "bookList": "div.book", "name": "a.name@text", "bookUrl": "a.name@href" }
    }))
    .unwrap();

    let eng_slow = Arc::clone(&engine);
    let slow_task = tokio::spawn(async move {
        eng_slow
            .search(
                &slow_src,
                &SearchContext {
                    keyword: "k".into(),
                    page: 1,
                },
            )
            .await
    });

    // Wait until slow_src has entered java.ajax and yielded the sole JS permit.
    tokio::time::timeout(HANG_GUARD, transport.ajax_started.acquire())
        .await
        .expect("slow java.ajax should start")
        .unwrap()
        .forget();

    // java.ajax returns only after the fast source has finished on the same sole permit.
    let fast_res = tokio::time::timeout(
        HANG_GUARD,
        engine.search(
            &fast_src,
            &SearchContext {
                keyword: "k".into(),
                page: 1,
            },
        ),
    )
    .await
    .expect("fast JS source should acquire yielded JS permit while slow java.ajax waits")
    .unwrap();
    assert_eq!(fast_res.len(), 1);
    assert!(!slow_task.is_finished());

    transport.ajax_release.add_permits(1);
    let slow_res = tokio::time::timeout(HANG_GUARD, slow_task)
        .await
        .expect("slow task should not hang")
        .unwrap()
        .expect("slow task should reacquire and finish");
    assert_eq!(slow_res.len(), 1);
    assert_eq!(transport.ajax_count.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_wait_yields_js_permit() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let released = Arc::new(AtomicBool::new(false));
    let provider = Arc::new(GateVerificationProvider {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        released: Arc::clone(&released),
    });
    let transport = MockTransport::new();

    let engine = Arc::new(
        LegadoEngine::new(EngineConfig {
            js_concurrency: 1,
            ..Default::default()
        })
        .unwrap()
        .with_transport(transport)
        .with_verification_code_provider(provider),
    );

    let captcha_src = book_source_from_value(json!({
        "bookSourceName": "captcha-js",
        "bookSourceUrl": "https://captcha.example",
        "concurrentRate": "0",
        "searchUrl": "@js: var code = java.getVerificationCode('data:image/png;base64,AAAA'); 'https://captcha.example/s?c=' + code",
        "ruleSearch": { "bookList": "div.book", "name": "a.name@text", "bookUrl": "a.name@href" }
    }))
    .unwrap();

    let other_src = book_source_from_value(json!({
        "bookSourceName": "other-js",
        "bookSourceUrl": "https://other.example",
        "concurrentRate": "0",
        "searchUrl": "@js: 'https://other.example/s'",
        "ruleSearch": { "bookList": "div.book", "name": "a.name@text", "bookUrl": "a.name@href" }
    }))
    .unwrap();

    let wait_started = started.notified();
    tokio::pin!(wait_started);
    wait_started.as_mut().enable();

    let eng1 = Arc::clone(&engine);
    let captcha_task = tokio::spawn(async move {
        eng1.search(
            &captcha_src,
            &SearchContext {
                keyword: "a".into(),
                page: 1,
            },
        )
        .await
    });

    tokio::time::timeout(HANG_GUARD, wait_started)
        .await
        .expect("captcha verification should begin");

    // The captcha stays unsolved until the other source has finished.
    let other_res = tokio::time::timeout(
        HANG_GUARD,
        engine.search(
            &other_src,
            &SearchContext {
                keyword: "a".into(),
                page: 1,
            },
        ),
    )
    .await
    .expect("other JS task should not be blocked by captcha wait")
    .unwrap();
    assert_eq!(other_res.len(), 1);

    released.store(true, Ordering::Release);
    release.notify_waiters();
    let cap_res = captcha_task
        .await
        .unwrap()
        .expect("captcha task should finish");
    assert_eq!(cap_res.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nested_js_and_ajax_complete_with_limit_one() {
    let transport = MockTransport::new();
    let engine = LegadoEngine::new(EngineConfig {
        js_concurrency: 1,
        ..Default::default()
    })
    .unwrap()
    .with_transport(transport);

    let nested_src = book_source_from_value(json!({
        "bookSourceName": "nested-js",
        "bookSourceUrl": "https://nested.example",
        "concurrentRate": "0",
        "searchUrl": "@js: java.ajax('https://nested.example/ajax-quick'); 'https://nested.example/list'",
        "ruleSearch": {
            "bookList": "div.book",
            "name": "a.name@text\n@js: var inner = java.getString('a.name@text'); var extra = JSON.parse(java.ajax('https://nested.example/ajax-quick')).token; inner + '-' + extra",
            "bookUrl": "a.name@href"
        }
    }))
    .unwrap();

    let res = tokio::time::timeout(
        HANG_GUARD,
        engine.search(
            &nested_src,
            &SearchContext {
                keyword: "k".into(),
                page: 1,
            },
        ),
    )
    .await
    .expect("nested JS + java.ajax with js_concurrency=1 must not deadlock")
    .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].name, "TestBook-ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_search_cancels_spinning_js_and_releases_permit() {
    let transport = MockTransport::new();
    let engine = LegadoEngine::new(EngineConfig {
        js_concurrency: 1,
        // Past HANG_GUARD, so that only the cancellation can stop the loop in time.
        sandbox: JsSandboxConfig {
            timeout: HANG_GUARD * 2,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap()
    .with_transport(transport);

    let spin_src = book_source_from_value(json!({
        "bookSourceName": "spin-js",
        "bookSourceUrl": "https://spin.example",
        "concurrentRate": "0",
        "searchUrl": "@js: while (true) {} 'https://spin.example/list'",
        "ruleSearch": { "bookList": "div.book", "name": "a.name@text", "bookUrl": "a.name@href" }
    }))
    .unwrap();

    let ok_src = book_source_from_value(json!({
        "bookSourceName": "ok-js",
        "bookSourceUrl": "https://ok.example",
        "concurrentRate": "0",
        "searchUrl": "@js: 'https://ok.example/list'",
        "ruleSearch": { "bookList": "div.book", "name": "a.name@text", "bookUrl": "a.name@href" }
    }))
    .unwrap();

    let timed = tokio::time::timeout(
        Duration::from_millis(80),
        engine.search(
            &spin_src,
            &SearchContext {
                keyword: "k".into(),
                page: 1,
            },
        ),
    )
    .await;
    assert!(
        timed.is_err(),
        "spinning JS search should be dropped on timeout"
    );

    // Cooperative cancel interrupts QuickJS promptly and returns the sole JS permit.
    let res = tokio::time::timeout(
        HANG_GUARD,
        engine.search(
            &ok_src,
            &SearchContext {
                keyword: "k".into(),
                page: 1,
            },
        ),
    )
    .await
    .expect("JS permit should be released promptly after dropped spinning JS")
    .unwrap();
    assert_eq!(res.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_only_budget_excludes_queue_wait_from_pausable_timeout() {
    use komga_legado::concurrency::run_with_pausable_timeout;
    use komga_legado::{
        ExecutionBudget, PriorityGate, RequestContext, RequestPriority, acquire_with_budget_pause,
        with_request_context,
    };

    let gate = Arc::new(PriorityGate::new(1));
    let blocker = gate.acquire(RequestPriority::Background).await;

    let budget = ExecutionBudget::pause_only();
    let ctx = RequestContext {
        priority: RequestPriority::Background,
        budget: Some(Arc::clone(&budget)),
    };
    let limit = Duration::from_millis(50);
    let mut queued = std::pin::pin!(with_request_context(
        ctx,
        run_with_pausable_timeout(limit, acquire_with_budget_pause(&gate)),
    ));

    // Queue for much longer than the limit; the first poll already pauses the budget.
    let still_queued = tokio::time::timeout(limit * 6, queued.as_mut()).await;
    assert!(
        still_queued.is_err(),
        "queue wait must not use up the limit"
    );
    assert!(budget.is_paused());
    let frozen = budget.active_elapsed();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(budget.active_elapsed(), frozen);

    drop(blocker);
    let permit = tokio::time::timeout(HANG_GUARD, queued)
        .await
        .expect("queued task must get the released permit");
    assert!(permit.is_ok());
    assert!(!budget.is_paused());
}

/// `/gated` requests block until the test adds a permit; every URL is recorded on arrival.
struct GatedTransport {
    gate: tokio::sync::Semaphore,
    seen: std::sync::Mutex<Vec<String>>,
}

impl GatedTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            gate: tokio::sync::Semaphore::new(0),
            seen: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn seen(&self, part: &str) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|u| u.contains(part)).cloned().collect()
    }

    async fn wait_for(&self, part: &str, count: usize) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.seen(part).len() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("expected request was never sent");
    }
}

impl HttpTransport for GatedTransport {
    fn send<'a>(&'a self, req: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
        Box::pin(async move {
            self.seen.lock().unwrap().push(req.url.clone());
            if req.url.contains("/gated") {
                self.gate.acquire().await.unwrap().forget();
            }
            let body = if req.url.ends_with("/toc") {
                let items: Vec<_> = (0..140)
                    .map(|i| json!({ "title": format!("c{i}") }))
                    .collect();
                json!({ "chapters": items }).to_string()
            } else if req.url.contains("/list") {
                r#"<div class="book"><a class="name" href="/b/1">TestBook</a></div>"#.to_string()
            } else {
                req.url.rsplit('/').next().unwrap_or_default().to_string()
            };
            Ok(HttpResponse {
                url: req.url,
                status: 200,
                headers: Vec::new(),
                body: body.into_bytes(),
            })
        })
    }
}

fn limit_one_engine(transport: Arc<GatedTransport>) -> Arc<LegadoEngine> {
    let engine = LegadoEngine::new(EngineConfig {
        js_concurrency: 1,
        request_timeout: Duration::from_secs(60),
        sandbox: komga_legado::JsSandboxConfig {
            timeout: Duration::from_secs(60),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap()
    .with_transport(transport);
    Arc::new(engine)
}

async fn run_search(engine: &LegadoEngine, name: &str, search_url: &str) -> usize {
    let source = book_source_from_value(json!({
        "bookSourceName": name,
        "bookSourceUrl": format!("https://{name}.example"),
        "concurrentRate": "0",
        "searchUrl": search_url,
        "ruleSearch": { "bookList": "div.book", "name": "a.name@text", "bookUrl": "a.name@href" }
    }))
    .unwrap();
    let ctx = SearchContext {
        keyword: "k".into(),
        page: 1,
    };
    engine.search(&source, &ctx).await.unwrap().len()
}

/// Another script must get the sole JS permit while the first one is waiting.
async fn assert_other_script_runs(engine: &LegadoEngine) {
    let other = run_search(engine, "other", "@js: 'https://other.example/list'");
    let found = tokio::time::timeout(Duration::from_secs(20), other)
        .await
        .expect("the waiting script must yield its JS permit");
    assert_eq!(found, 1);
}

const AJAX_ALL: &str = "@js: var rs = java.ajaxAll(['https://all.example/gated/a', 'https://all.example/gated/b', 'https://all.example/gated/c']); 'https://all.example/list?o=' + rs[0].body() + rs[1].body() + rs[2].body()";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ajax_all_yields_js_permit_for_every_request_and_keeps_order() {
    let transport = GatedTransport::new();
    let engine = limit_one_engine(Arc::clone(&transport));
    let eng = Arc::clone(&engine);
    let task = tokio::spawn(async move { run_search(&eng, "all", AJAX_ALL).await });

    for sent in 1..=3 {
        transport.wait_for("/gated", sent).await;
        assert_other_script_runs(&engine).await;
        transport.gate.add_permits(1);
    }
    let found = tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .expect("ajaxAll must finish with js_concurrency=1")
        .unwrap();
    assert_eq!(found, 1);
    assert_eq!(
        transport.seen("all.example/list"),
        ["https://all.example/list?o=abc"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_during_ajax_all_frees_permit_and_sends_nothing_more() {
    let transport = GatedTransport::new();
    let engine = limit_one_engine(Arc::clone(&transport));
    let eng = Arc::clone(&engine);
    let task = tokio::spawn(async move { run_search(&eng, "all", AJAX_ALL).await });

    transport.wait_for("/gated", 1).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_other_script_runs(&engine).await;
    transport.gate.add_permits(3);
    assert_other_script_runs(&engine).await;
    assert_eq!(transport.seen("/gated").len(), 1);
    assert!(transport.seen("all.example/list").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_sleep_yields_js_permit() {
    let transport = GatedTransport::new();
    let engine = limit_one_engine(Arc::clone(&transport));
    let eng = Arc::clone(&engine);
    let task = tokio::spawn(async move {
        let script = "@js: java.ajax('https://nap.example/quick'); java.sleep(4000); 'https://nap.example/list'";
        run_search(&eng, "nap", script).await
    });

    transport.wait_for("/quick", 1).await;
    assert_other_script_runs(&engine).await;
    assert!(!task.is_finished());
    assert!(transport.seen("nap.example/list").is_empty());
    assert_eq!(task.await.unwrap(), 1);
}

fn spawn_parallel_toc(engine: &Arc<LegadoEngine>) -> tokio::task::JoinHandle<Vec<String>> {
    // >= 120 chapters with JS rules run on worker threads; several of them hit java.ajax.
    let source = book_source_from_value(json!({
        "bookSourceName": "toc",
        "bookSourceUrl": "https://toc.example",
        "concurrentRate": "0",
        "ruleToc": {
            "chapterList": "$.chapters[*]",
            "chapterName": "$.title",
            "chapterUrl": "@js: var t = JSON.parse(result).title; if (t === 'c0' || t === 'c139') { java.ajax('https://toc.example/gated/' + t); } 'https://toc.example/' + t"
        }
    }))
    .unwrap();
    let engine = Arc::clone(engine);
    tokio::spawn(async move {
        let ctx = TocContext {
            book_url: "https://toc.example/book".into(),
            toc_url: Some("https://toc.example/toc".into()),
            ..Default::default()
        };
        let chapters = engine.toc(&source, &ctx).await.unwrap();
        chapters.into_iter().map(|c| c.url).collect()
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_toc_yields_js_permit_while_workers_wait() {
    let transport = GatedTransport::new();
    let engine = limit_one_engine(Arc::clone(&transport));
    let task = spawn_parallel_toc(&engine);

    transport.wait_for("/gated", 1).await;
    assert_other_script_runs(&engine).await;
    transport.gate.add_permits(2);
    let urls = tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .expect("workers must share one permit without deadlock")
        .unwrap();
    let expected: Vec<_> = (0..140)
        .map(|i| format!("https://toc.example/c{i}"))
        .collect();
    assert_eq!(urls, expected);
    // The permit must be fully returned afterwards.
    assert_other_script_runs(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_parallel_toc_returns_js_permit() {
    let transport = GatedTransport::new();
    let engine = limit_one_engine(Arc::clone(&transport));
    let task = spawn_parallel_toc(&engine);

    transport.wait_for("/gated", 1).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_other_script_runs(&engine).await;
}
