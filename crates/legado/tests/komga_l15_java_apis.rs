use komga_legado::corpus::{check_corpus_dir, CorpusOptions};
use komga_legado::model::book_source::book_source_from_value;
use komga_legado::parser::js::{take_explore_intents, with_source};
use komga_legado::{
    BookSource, BoxFuture, CookieStoreProvider, EngineConfig, HttpRequest, HttpResponse,
    HttpTransport, LegadoEngine, LegadoError, MemoryCookieStore, TocContext,
    VerificationCodeProvider, VerificationRequest,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct MockHttp {
    routes: HashMap<String, HttpResponse>,
    seen_ua: Mutex<Vec<Option<String>>>,
}

impl MockHttp {
    fn new(routes: HashMap<String, HttpResponse>) -> Self {
        Self {
            routes,
            seen_ua: Mutex::new(Vec::new()),
        }
    }
}

impl HttpTransport for MockHttp {
    fn send<'a>(&'a self, req: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, LegadoError>> {
        let ua = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.clone());
        self.seen_ua.lock().unwrap().push(ua);
        let resp = self
            .routes
            .get(&req.url)
            .cloned()
            .ok_or_else(|| LegadoError::Http(format!("unexpected url: {}", req.url)));
        Box::pin(async move { resp })
    }
}

fn test_source(url: &str) -> BookSource {
    book_source_from_value(json!({
        "bookSourceName": "L1.5 Java API测试源",
        "bookSourceUrl": url,
        "header": r#"{"User-Agent": "CustomLegadoUA/1.5"}"#
    }))
    .unwrap()
}

#[test]
fn java_base64_decoder_and_sleep_and_refresh_intents() {
    // 1. base64Decoder
    let engine = LegadoEngine::new(EngineConfig::default()).unwrap();
    let decoded = engine
        .eval_js(
            "java.base64Decoder('5L2g5aW9')",
            None,
            Some("https://api.example.com"),
        )
        .expect("java.base64Decoder should succeed");
    assert_eq!(decoded, "你好");

    // 2. sleep 正常等待且受沙箱总时间预算约束（超过沙箱预算不阻塞 5 秒）
    let t0 = Instant::now();
    let ok = engine
        .eval_js("java.sleep(30); 'slept'", None, None)
        .expect("short sleep should succeed");
    assert_eq!(ok, "slept");
    assert!(t0.elapsed() >= Duration::from_millis(20));

    let tight = LegadoEngine::new(EngineConfig {
        sandbox: komga_legado::JsSandboxConfig {
            timeout: Duration::from_millis(120),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let t1 = Instant::now();
    let _ = tight.eval_js("java.sleep(5000); 'after'", None, None);
    assert!(
        t1.elapsed() < Duration::from_millis(900),
        "java.sleep 必须计入单次执行预算，不能阻塞满 5 秒: {:?}",
        t1.elapsed()
    );

    // 3. refreshBookInfo / refreshContent / refreshBookUrl 登记意图
    let src = test_source("https://intent.example.com");
    with_source(&src, || {
        take_explore_intents();
        komga_legado::parser::js::eval_js(
            "java.refreshBookInfo(); java.refreshContent(); java.refreshBookUrl(); 'ok'",
            "",
            "https://intent.example.com/book/1",
        )
        .expect("refresh methods should exist and return cleanly");
        let intents = take_explore_intents();
        let kinds: Vec<_> = intents.iter().map(|(k, _)| k.as_str()).collect();
        assert!(
            kinds.contains(&"refreshBookInfo"),
            "missing refreshBookInfo intent: {intents:?}"
        );
        assert!(
            kinds.contains(&"refreshContent"),
            "missing refreshContent intent: {intents:?}"
        );
        assert!(
            kinds.contains(&"refreshBookUrl"),
            "missing refreshBookUrl intent: {intents:?}"
        );
    });
}

#[tokio::test]
async fn java_remove_cookie_get_user_agent_init_url_and_import_script() {
    let mut routes = HashMap::new();
    routes.insert(
        "https://api.example.com/lib.js".to_string(),
        HttpResponse {
            url: "https://api.example.com/lib.js".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "application/javascript".into())],
            body: b"function importedHelper(x) { return 'LIB:' + x; }".to_vec(),
        },
    );
    routes.insert(
        "https://api.example.com/book/1".to_string(),
        HttpResponse {
            url: "https://api.example.com/book/1".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: r#"<a class="toc" href="/book/1/new-toc">新目录</a>"#
                .as_bytes()
                .to_vec(),
        },
    );
    routes.insert(
        "https://api.example.com/book/1/new-toc".to_string(),
        HttpResponse {
            url: "https://api.example.com/book/1/new-toc".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: r#"<ul id="toc"><li><a href="/c/1">刷新后第一章</a></li></ul>"#
                .as_bytes()
                .to_vec(),
        },
    );
    routes.insert(
        "https://api.example.com/search?q=ok".to_string(),
        HttpResponse {
            url: "https://api.example.com/search?q=ok".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html".into())],
            body: b"<div class=\"item\">init-ok</div>".to_vec(),
        },
    );

    let cookies: Arc<dyn CookieStoreProvider> = Arc::new(MemoryCookieStore::default());
    cookies.set_from_header(
        "https://api.example.com",
        "https://api.example.com/home",
        "sid=abc123; Path=/",
    );

    let source = book_source_from_value(json!({
        "bookSourceName": "HTTP Java APIs",
        "bookSourceUrl": "https://api.example.com",
        "header": r#"{"User-Agent": "CustomLegadoUA/1.5"}"#,
        "searchUrl": "https://api.example.com/search?q={{key}}",
        "ruleSearch": {
            "bookList": "div.item",
            "name": "@js:\nvar ua = java.getUserAgent();\neval(java.importScript('https://api.example.com/lib.js'));\nvar before = java.getCookie('https://api.example.com', 'sid');\njava.removeCookie('https://api.example.com/home');\nvar after = java.getCookie('https://api.example.com', 'sid');\nvar initRes = java.initUrl('/search?q=ok');\nvar localDenied = false;\ntry { java.importScript('/etc/passwd'); } catch (e) { localDenied = true; }\nimportedHelper(ua + '|' + before + '|' + after + '|' + initRes + '|' + java.ruleUrl + '|' + localDenied)",
            "bookUrl": "/book/1"
        },
        "ruleBookInfo": {
            "tocUrl": "a.toc@href"
        },
        "ruleToc": {
            "preUpdateJs": "java.refreshTocUrl()",
            "chapterList": "#toc li a",
            "chapterName": "text",
            "chapterUrl": "href"
        }
    }))
    .unwrap();

    let engine = LegadoEngine::new(EngineConfig::default())
        .unwrap()
        .with_transport(Arc::new(MockHttp::new(routes)))
        .with_cookie_store(cookies);

    let books = engine
        .search(
            &source,
            &komga_legado::SearchContext {
                keyword: "ok".into(),
                page: 1,
            },
        )
        .await
        .expect("search");
    assert_eq!(books.len(), 1);
    assert_eq!(
        books[0].name,
        "LIB:CustomLegadoUA/1.5|abc123||https://api.example.com/search?q=ok|https://api.example.com/search?q=ok|true"
    );

    // refreshTocUrl 在 preUpdateJs 中重抓详情页拿到新 tocUrl，进而拿到“刷新后第一章”
    let chapters = engine
        .toc(
            &source,
            &TocContext {
                book_url: "https://api.example.com/book/1".into(),
                toc_url: Some("https://api.example.com/book/1/stale-toc".into()),
                book_name: Some("书".into()),
                variable: None,
            },
        )
        .await
        .expect("toc after refreshTocUrl");
    assert_eq!(chapters.len(), 1);
    assert_eq!(chapters[0].title, "刷新后第一章");
}

struct MockVerifier;

impl VerificationCodeProvider for MockVerifier {
    fn solve<'a>(&'a self, req: VerificationRequest) -> BoxFuture<'a, Result<String, LegadoError>> {
        Box::pin(async move {
            assert!(
                req.image_url.contains("captcha.png"),
                "unexpected image_url: {}",
                req.image_url
            );
            Ok("4291".to_string())
        })
    }
}

#[tokio::test]
async fn custom_verification_code_provider_works_in_rule_execution() {
    let mut routes = HashMap::new();
    routes.insert(
        "https://verify.example.com/search".to_string(),
        HttpResponse {
            url: "https://verify.example.com/search".to_string(),
            status: 200,
            headers: vec![("Content-Type".into(), "text/html".into())],
            body: b"<div class=\"item\">ok</div>".to_vec(),
        },
    );
    let source = book_source_from_value(json!({
        "bookSourceName": "验证码提供者测试",
        "bookSourceUrl": "https://verify.example.com",
        "searchUrl": "https://verify.example.com/search",
        "ruleSearch": {
            "bookList": "div.item",
            "name": "@js:java.getVerificationCode('/captcha.png')",
            "bookUrl": "/book/1"
        }
    }))
    .unwrap();
    let engine = LegadoEngine::new(EngineConfig::default())
        .unwrap()
        .with_transport(Arc::new(MockHttp::new(routes)))
        .with_verification_code_provider(Arc::new(MockVerifier));
    let books = engine
        .search(
            &source,
            &komga_legado::SearchContext {
                keyword: "a".into(),
                page: 1,
            },
        )
        .await
        .expect("search with custom verifier");
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].name, "4291");
}

#[test]
fn get_verification_code_default_errors_and_apis_absent_from_missing_list() {
    let engine = LegadoEngine::new(EngineConfig::default()).unwrap();
    let err = engine
        .eval_js(
            "java.getVerificationCode('https://captcha.example.com/code.png')",
            None,
            Some("https://captcha.example.com"),
        )
        .expect_err("默认未配置验证码提供者时应返回错误");
    assert!(!err.to_string().is_empty());

    // corpus_check 的 java_members() 必须识别这 11 个新增 API，不得继续报缺失
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("apis.json"),
        serde_json::to_string(&json!([{
            "bookSourceName": "全量11个API探测",
            "bookSourceUrl": "https://probe.example.com",
            "lastUpdateTime": 1_750_000_000_000_i64,
            "ruleSearch": {
                "name": "@js:java.refreshTocUrl(); java.getVerificationCode('x'); java.initUrl(); java.removeCookie('u'); java.getUserAgent(); java.importScript('https://probe.example.com/a.js'); java.refreshBookUrl(); java.sleep(1); java.refreshContent(); java.refreshBookInfo(); java.base64Decoder('YQ==');"
            }
        }])).unwrap(),
    )
    .unwrap();
    let report = check_corpus_dir(dir.path(), &CorpusOptions::default()).unwrap();
    assert!(
        report.missing_java_apis.is_empty(),
        "新增的 11 个 java.* 不应出现在 missing_java_apis 中: {:?}",
        report.missing_java_apis
    );
}
