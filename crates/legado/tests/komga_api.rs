use komga_legado::{
    import_sources, BookInfoContext, BoxFuture, BrowserProvider, BrowserRequest, BrowserResponse,
    ContentContext, CookieStoreProvider, EngineConfig, ExploreContext, HttpRequest, HttpResponse,
    HttpTransport, JsSandboxConfig, LegadoEngine, LegadoError, MemoryCookieStore, SearchContext,
    TocContext,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct MockTransport {
    routes: HashMap<String, HttpResponse>,
    calls: Mutex<Vec<(Instant, HttpRequest)>>,
}

impl MockTransport {
    fn new(routes: HashMap<String, HttpResponse>) -> Self {
        Self {
            routes,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl HttpTransport for MockTransport {
    fn send<'a>(&'a self, req: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
        let now = Instant::now();
        self.calls.lock().unwrap().push((now, req.clone()));
        let res = self
            .routes
            .get(&req.url)
            .cloned()
            .ok_or_else(|| LegadoError::Http(format!("unexpected mock url: {}", req.url)));
        Box::pin(async move { res })
    }
}

struct MockBrowserProvider {
    seen: Mutex<Vec<BrowserRequest>>,
}

impl MockBrowserProvider {
    fn new() -> Self {
        Self {
            seen: Mutex::new(Vec::new()),
        }
    }
}

impl BrowserProvider for MockBrowserProvider {
    fn open<'a>(
        &'a self,
        req: BrowserRequest,
    ) -> BoxFuture<'a, Result<BrowserResponse, LegadoError>> {
        self.seen.lock().unwrap().push(req.clone());
        let resp = BrowserResponse {
            url: req.url,
            body: "<html><body>custom-browser-ok</body></html>".to_string(),
        };
        Box::pin(async move { Ok(resp) })
    }
}

#[test]
fn import_single_array_unknown_fields_and_errors() {
    let single = json!({
        "bookSourceName": "单源",
        "bookSourceUrl": "https://single.example.com",
        "customVendorTag": "keep-me",
        "ruleSearch": {
            "bookList": ".item",
            "name": ".title@text",
            "bookUrl": "a@href",
            "extraRuleHint": 42
        }
    })
    .to_string();

    let parsed = import_sources(&single);
    assert_eq!(parsed.len(), 1);
    let src = parsed.into_iter().next().unwrap().expect("single source");
    assert_eq!(src.book_source_url, "https://single.example.com");
    assert_eq!(
        src.extra.get("customVendorTag").and_then(|v| v.as_str()),
        Some("keep-me")
    );
    let roundtrip = serde_json::to_value(&src).unwrap();
    assert_eq!(roundtrip["customVendorTag"], "keep-me");
    assert_eq!(roundtrip["ruleSearch"]["extraRuleHint"], 42);

    let array = json!([
        {
            "bookSourceName": "有效源",
            "bookSourceUrl": "https://valid.example.com"
        },
        {
            "bookSourceName": "缺地址"
        },
        "not-an-object"
    ])
    .to_string();

    let results = import_sources(&array);
    assert_eq!(results.len(), 3);
    assert!(results[0].is_ok());
    assert!(results[1].is_err());
    assert!(results[2].is_err());
}

#[tokio::test]
async fn full_pipeline_uses_mock_transport_without_network() {
    let source_json = json!({
        "bookSourceName": "Mock小说站",
        "bookSourceUrl": "https://mock.example.com",
        "searchUrl": "https://mock.example.com/search?q={{key}}&p={{page}}",
        "exploreUrl": "玄幻::https://mock.example.com/explore/xuanhuan?p={{page}}",
        "ruleSearch": {
            "bookList": ".book-item",
            "name": ".title@text",
            "author": ".author@text",
            "bookUrl": "a.link@href"
        },
        "ruleExplore": {
            "bookList": ".book-item",
            "name": ".title@text",
            "author": ".author@text",
            "bookUrl": "a.link@href"
        },
        "ruleBookInfo": {
            "name": "h1.book-title@text",
            "author": ".book-author@text",
            "intro": ".book-intro@text",
            "tocUrl": "a.toc-link@href"
        },
        "ruleToc": {
            "chapterList": "#toc li a",
            "chapterName": "text",
            "chapterUrl": "href"
        },
        "ruleContent": {
            "content": "#chapter-body@html"
        }
    })
    .to_string();

    let source = import_sources(&source_json)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();

    let mut routes = HashMap::new();
    routes.insert(
        "https://mock.example.com/search?q=%E5%89%91%E6%9D%A5&p=1".to_string(),
        HttpResponse {
            url: "https://mock.example.com/search?q=%E5%89%91%E6%9D%A5&p=1".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: r#"<div class="book-item"><a class="link" href="/book/1"><span class="title">剑来</span></a><span class="author">烽火</span></div>"#.as_bytes().to_vec(),
        },
    );
    routes.insert(
        "https://mock.example.com/explore/xuanhuan?p=1".to_string(),
        HttpResponse {
            url: "https://mock.example.com/explore/xuanhuan?p=1".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: r#"<div class="book-item"><a class="link" href="/book/2"><span class="title">雪中</span></a><span class="author">烽火</span></div>"#.as_bytes().to_vec(),
        },
    );
    routes.insert(
        "https://mock.example.com/book/1".to_string(),
        HttpResponse {
            url: "https://mock.example.com/book/1".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: r#"<h1 class="book-title">剑来</h1><div class="book-author">烽火戏诸侯</div><div class="book-intro">大千世界</div><a class="toc-link" href="/book/1/toc">目录</a>"#.as_bytes().to_vec(),
        },
    );
    routes.insert(
        "https://mock.example.com/book/1/toc".to_string(),
        HttpResponse {
            url: "https://mock.example.com/book/1/toc".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: r#"<ul id="toc"><li><a href="/book/1/ch1">第一章 惊蛰</a></li></ul>"#
                .as_bytes()
                .to_vec(),
        },
    );
    routes.insert(
        "https://mock.example.com/book/1/ch1".to_string(),
        HttpResponse {
            url: "https://mock.example.com/book/1/ch1".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: r#"<div id="chapter-body"><p>二月二，龙抬头。</p></div>"#
                .as_bytes()
                .to_vec(),
        },
    );

    let transport = Arc::new(MockTransport::new(routes));
    let cookies: Arc<dyn CookieStoreProvider> = Arc::new(MemoryCookieStore::default());
    let browser = Arc::new(MockBrowserProvider::new());
    let engine = LegadoEngine::new(EngineConfig::default())
        .unwrap()
        .with_transport(transport.clone())
        .with_cookie_store(cookies)
        .with_browser_provider(browser.clone());

    let searched = engine
        .search(
            &source,
            &SearchContext {
                keyword: "剑来".to_string(),
                page: 1,
            },
        )
        .await
        .expect("search");
    assert_eq!(searched.len(), 1);
    assert_eq!(searched[0].name, "剑来");
    assert_eq!(searched[0].book_url, "https://mock.example.com/book/1");

    let explored = engine
        .explore(
            &source,
            &ExploreContext {
                explore_url: "https://mock.example.com/explore/xuanhuan?p={{page}}".to_string(),
                page: 1,
            },
        )
        .await
        .expect("explore");
    assert_eq!(explored.len(), 1);
    assert_eq!(explored[0].name, "雪中");

    let info = engine
        .book_info(
            &source,
            &BookInfoContext {
                book_url: searched[0].book_url.clone(),
                ..Default::default()
            },
        )
        .await
        .expect("book_info");
    assert_eq!(info.name, "剑来");
    assert_eq!(
        info.toc_url.as_deref(),
        Some("https://mock.example.com/book/1/toc")
    );

    let chapters = engine
        .toc(
            &source,
            &TocContext {
                book_url: info.book_url.clone(),
                toc_url: info.toc_url.clone(),
                book_name: Some(info.name.clone()),
                variable: None,
            },
        )
        .await
        .expect("toc");
    assert_eq!(chapters.len(), 1);
    assert_eq!(chapters[0].title, "第一章 惊蛰");
    assert_eq!(chapters[0].url, "https://mock.example.com/book/1/ch1");

    let body = engine
        .content(
            &source,
            &ContentContext {
                book_url: info.book_url.clone(),
                chapter_url: chapters[0].url.clone(),
                chapter_title: Some(chapters[0].title.clone()),
                chapter_index: 0,
                next_chapter_url: None,
                variable: None,
            },
        )
        .await
        .expect("content");
    assert!(body.content.contains("二月二，龙抬头。"));
    assert_eq!(transport.call_count(), 5);

    let browser_res = engine
        .open_browser(BrowserRequest {
            url: "https://mock.example.com/login".to_string(),
            source_url: source.book_source_url.clone(),
            ..Default::default()
        })
        .await
        .expect("custom browser provider");
    assert!(browser_res.body.contains("custom-browser-ok"));
    assert_eq!(browser.seen.lock().unwrap().len(), 1);
}

#[test]
fn js_sandbox_enforces_timeout_memory_and_no_host_fs() {
    let engine = LegadoEngine::new(EngineConfig {
        sandbox: JsSandboxConfig {
            timeout: Duration::from_millis(80),
            memory_limit_bytes: 2 * 1024 * 1024,
            max_stack_size_bytes: 512 * 1024,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();

    // 1. 死循环必须在超时上限内中断
    let t0 = Instant::now();
    let loop_err = engine
        .eval_js("while (true) {}", None, None)
        .expect_err("infinite loop should time out");
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "timeout took too long: {:?}, err={loop_err}",
        t0.elapsed()
    );

    // 2. 内存上限拦截
    let mem_err = engine
        .eval_js(
            "var a = []; for (var i = 0; i < 200000; i++) { a.push('0123456789abcdef'.repeat(16)); } a.length;",
            None,
            None,
        )
        .expect_err("huge allocation should hit memory limit");
    assert!(!mem_err.to_string().is_empty());

    // 3. 禁止读写本机文件
    let dir = tempfile::tempdir().unwrap();
    let secret_path = dir.path().join("secret.txt");
    std::fs::write(&secret_path, "top-secret").unwrap();
    let p_json = serde_json::to_string(secret_path.to_str().unwrap()).unwrap();
    let read_res = engine.eval_js(&format!("java.readFile({p_json})"), None, None);
    if let Ok(val) = read_res {
        assert!(!val.contains("top-secret"), "must not read host file");
    }
    let write_target = dir.path().join("pwn.txt");
    let w_json = serde_json::to_string(write_target.to_str().unwrap()).unwrap();
    let _ = engine.eval_js(&format!("java.writeFile({w_json}, 'x')"), None, None);
    assert!(!write_target.exists(), "must not write host file");
}
