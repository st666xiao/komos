#[path = "support/fake_site.rs"]
mod fake_site;

use fake_site::FakeSite;
use futures_util::future::BoxFuture;
use komga_plugin::manifest::{Kind, Manifest, Source, Wasm};
use komga_plugin::{
    Area, CallError, Compiler, Detail, DnsResolver, Listing, LoadError, MemoryData, Plugin,
    PluginData, Runtime, RuntimeOptions, SourceError,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const BASE: &str = "http://site.test";
const WORKER: &str = env!("CARGO_BIN_EXE_plugin-compile");

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/fixtures")
}

fn manifest(name: &str) -> Manifest {
    Manifest::parse(&fs::read(fixture_dir().join(format!("{name}.json"))).unwrap()).unwrap()
}

fn source(manifest: &mut Manifest) -> &mut Source {
    match &mut manifest.kind {
        Kind::Source(source) => source,
        Kind::Service(_) => panic!("expected source fixture"),
    }
}

fn fixture_wasm(name: &str) -> PathBuf {
    fixture_dir().join(format!("{name}.wasm"))
}

struct Harness {
    scratch: TempDir,
    site: FakeSite,
    compiled_dir: PathBuf,
    runtime: Runtime,
    data: Arc<MemoryData>,
}

impl Harness {
    async fn new() -> Self {
        Self::with_options(|_| {}).await
    }

    async fn with_options(edit: impl FnOnce(&mut RuntimeOptions)) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let site = FakeSite::start().await;
        let compiled_dir = scratch.path().join("compiled");
        let data = Arc::new(MemoryData::default());
        let mut options = RuntimeOptions {
            compiled_dir: compiled_dir.clone(),
            compiler: Compiler {
                program: WORKER.into(),
                args: vec![],
            },
            http_proxy: None,
            max_concurrent_calls: 4,
            data: data.clone(),
            test_hosts: site.test_hosts(),
        };
        edit(&mut options);
        let runtime = Runtime::new(options);
        Self {
            scratch,
            site,
            compiled_dir,
            runtime,
            data,
        }
    }

    async fn load(&self, name: &str) -> Plugin {
        loaded(&self.runtime, &manifest(name), &fixture_wasm(name)).await
    }

    async fn bad(&self) -> Plugin {
        let mut manifest = manifest("bad");
        source(&mut manifest).limits.call_secs = 2;
        source(&mut manifest).limits.memory_mb = 64;
        source(&mut manifest).limits.requests = 9;
        loaded(&self.runtime, &manifest, &fixture_wasm("bad")).await
    }

    fn paths_since(&self, start: usize) -> Vec<String> {
        self.site.received()[start..]
            .iter()
            .map(|request| request.path.clone())
            .collect()
    }
}

async fn loaded(runtime: &Runtime, manifest: &Manifest, wasm: &Path) -> Plugin {
    let result = runtime.load(manifest, wasm).await;
    assert!(
        result.is_ok(),
        "fixture {} failed to load: {:?}",
        manifest.id,
        result.err()
    );
    result.unwrap()
}

fn ok<T: std::fmt::Debug>(result: Result<T, CallError>, operation: &str) -> T {
    assert!(result.is_ok(), "{operation}: {:?}", result.as_ref().err());
    result.unwrap()
}

fn expect_fields(value: impl Serialize, expected: Value) {
    assert_eq!(serde_json::to_value(value).unwrap(), expected);
}

fn expected_cards(label: &str, page: u32, has_more: bool) -> Value {
    json!({
        "items": [
            {"id": format!("b{page}-0"), "title": format!("{label} {page}-0"), "subtitle": "副标题", "cover": format!("{BASE}/img/0.png")},
            {"id": format!("b{page}-1"), "title": format!("{label} {page}-1"), "subtitle": null, "cover": null}
        ],
        "hasMore": has_more
    })
}

fn expect_detail(detail: Detail, id: &str) {
    expect_fields(
        detail,
        json!({
            "item": {"id": id, "title": format!("合成作品 {id}"), "subtitle": null, "cover": format!("{BASE}/img/0.png")},
            "summary": "合成简介",
            "authors": ["作者甲", "作者乙"],
            "tags": ["冒险", "测试"],
            "status": "连载中",
            "direction": "rightToLeft"
        }),
    );
}

fn login_fields() -> [(String, String); 2] {
    [
        ("user".into(), "fixture user".into()),
        ("password".into(), "fixture&=密".into()),
    ]
}

#[tokio::test]
async fn rust_and_ts_match_the_site_contract_field_by_field() {
    let h = Harness::new().await;
    for name in ["fake-rust", "fake-ts"] {
        let plugin = h.load(name).await;
        let rt = &h.runtime;
        expect_fields(
            ok(rt.sections(&plugin).await, "sections"),
            json!([
                {"id": "latest", "title": "最近更新"}, {"id": "popular", "title": "热门"}
            ]),
        );
        expect_fields(
            ok(rt.browse(&plugin, "latest", 1).await, "browse"),
            expected_cards("latest", 1, false),
        );
        for page in 1..=3 {
            let query = "合成 & <漫画>";
            expect_fields(
                ok(rt.search(&plugin, query, page).await, "search"),
                expected_cards(query, page, page <= 2),
            );
        }
        expect_detail(ok(rt.detail(&plugin, "b1-0").await, "detail"), "b1-0");
        assert!(matches!(
            rt.detail(&plugin, "missing").await,
            Err(CallError::Source(SourceError::NotFound(_)))
        ));
        assert!(matches!(
            rt.detail(&plugin, "locked").await,
            Err(CallError::Source(SourceError::LoginRequired(_)))
        ));
        expect_fields(
            ok(rt.chapters(&plugin, "b1-0").await, "chapters"),
            json!([
                {"id": "c1", "title": "第 1 话", "group": "卷一", "published": 1_700_000_000_i64},
                {"id": "c2", "title": "第 2 话", "group": null, "published": null}
            ]),
        );
        let tiles: Vec<_> = (0..10)
            .map(|i| {
                json!({
                    "srcX": 0, "srcY": (9-i)*2, "dstX": 0, "dstY": i*2, "w": 16, "h": 2
                })
            })
            .collect();
        expect_fields(
            ok(rt.pages(&plugin, "b1-0", "c1").await, "pages"),
            json!([
                {"url": format!("{BASE}/img/0.png"), "headers": [["referer", format!("{BASE}/")]], "tiles": tiles},
                {"url": format!("{BASE}/img/1.png"), "headers": [["referer", format!("{BASE}/")]], "tiles": []}
            ]),
        );
        ok(rt.login(&plugin, &login_fields()).await, "login");
        expect_detail(
            ok(rt.detail(&plugin, "locked").await, "authenticated detail"),
            "locked",
        );
    }
}

#[tokio::test]
async fn cookies_round_trip_and_login_token_is_plugin_scoped() {
    let h = Harness::new().await;
    let plugin = h.load("fake-rust").await;
    assert!(!plugin.cookies_changed());
    ok(h.runtime.login(&plugin, &login_fields()).await, "login");
    assert!(plugin.cookies_changed());
    let cookies = plugin.export_cookies();
    assert!(!cookies.is_empty());
    assert_eq!(
        h.data
            .get("fake-rust", Area::Secrets, "token")
            .await
            .unwrap()
            .as_deref(),
        Some("fixture-token")
    );
    assert_eq!(
        h.data.get("fake-ts", Area::Secrets, "token").await.unwrap(),
        None
    );
    let other = h.load("fake-ts").await;
    assert!(matches!(
        h.runtime.detail(&other, "locked").await,
        Err(CallError::Source(SourceError::LoginRequired(_)))
    ));
    ok(other.import_cookies(&cookies), "import cookies");
    expect_detail(
        ok(
            h.runtime.detail(&other, "locked").await,
            "detail after cookie import",
        ),
        "locked",
    );
}

#[tokio::test]
async fn fetch_text_uses_the_response_charset() {
    let h = Harness::new().await;
    let plugin = h.load("fake-rust").await;
    expect_detail(
        ok(h.runtime.detail(&plugin, "gbk").await, "GBK detail"),
        "gbk",
    );
}

#[derive(Debug, PartialEq, Eq)]
enum Fault {
    Busy,
    Denied,
    Limit,
    Parse,
    Timeout,
    Memory,
    Fuel,
    Trap,
    Other,
}

fn fault(error: &CallError) -> Fault {
    match error {
        CallError::Busy => Fault::Busy,
        CallError::Source(SourceError::Denied(_)) => Fault::Denied,
        CallError::Source(SourceError::Limit(_)) => Fault::Limit,
        CallError::Source(SourceError::Parse(_)) => Fault::Parse,
        CallError::Timeout => Fault::Timeout,
        CallError::OutOfMemory => Fault::Memory,
        CallError::OutOfFuel => Fault::Fuel,
        CallError::Trapped(_) => Fault::Trap,
        _ => Fault::Other,
    }
}

fn expect_fault(result: Result<Listing, CallError>, expected: Fault, case: &str) {
    assert_eq!(
        result.as_ref().err().map(fault),
        Some(expected),
        "case {case}: {result:?}"
    );
}

async fn expect_ok_after_fault(rt: &Runtime, plugin: &Plugin) {
    let next = ok(rt.search(plugin, "ok", 1).await, "recovery search");
    assert_eq!(next.items.len(), 1);
    assert_eq!(next.items[0].id, "ok");
}

async fn bad_case(h: &Harness, plugin: &Plugin, case: &str, expected: Fault, requests: &[&str]) {
    let start = Instant::now();
    let before = h.site.received().len();
    let result = h.runtime.search(plugin, case, 1).await;
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "case {case} exceeded four seconds"
    );
    expect_fault(result, expected, case);
    expect_ok_after_fault(&h.runtime, plugin).await;
    assert_eq!(h.paths_since(before), requests, "case {case}: requests");
}

#[tokio::test(flavor = "current_thread")]
async fn cpu_loop_times_out_without_starving_the_heartbeat() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    let ticks = Arc::new(Mutex::new(vec![Instant::now()]));
    let sampled = ticks.clone();
    let heartbeat = tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_millis(10));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            timer.tick().await;
            sampled.lock().unwrap().push(Instant::now());
        }
    });
    let started = Instant::now();
    let result = h.runtime.search(&plugin, "loop", 1).await;
    let finished = Instant::now();
    heartbeat.abort();
    expect_fault(result, Fault::Timeout, "loop");
    assert!(finished - started < Duration::from_secs(4));
    let mut ticks = ticks.lock().unwrap().clone();
    ticks.push(finished);
    let longest = ticks
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .max()
        .unwrap();
    assert!(
        longest < Duration::from_millis(100),
        "heartbeat gap: {longest:?}"
    );
    expect_ok_after_fault(&h.runtime, &plugin).await;
    assert!(h.site.received().is_empty());
}

#[tokio::test]
async fn host_loops_sleep_and_slow_http_respect_call_timeout() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    for case in ["host-loop", "log-loop", "sleep"] {
        bad_case(&h, &plugin, case, Fault::Timeout, &[]).await;
    }
    bad_case(
        &h,
        &plugin,
        "get http://site.test/slow",
        Fault::Timeout,
        &["/slow"],
    )
    .await;
}

#[tokio::test]
async fn memory_exhaustion_fuel_exhaustion_and_guest_traps_are_distinct() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    for case in ["alloc", "alloc-big"] {
        bad_case(&h, &plugin, case, Fault::Memory, &[]).await;
    }
    for case in ["recurse", "trap", "random 1025"] {
        bad_case(&h, &plugin, case, Fault::Trap, &[]).await;
    }
    for case in ["big-return", "many-empty"] {
        bad_case(&h, &plugin, case, Fault::Fuel, &[]).await;
    }
}

#[tokio::test]
async fn forbidden_headers_and_methods_never_go_on_the_wire() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    for header in [
        "Host",
        "Content-Length",
        "Connection",
        "Transfer-Encoding",
        "Proxy-Authorization",
        "Cookie",
    ] {
        bad_case(&h, &plugin, &format!("header {header}"), Fault::Denied, &[]).await;
    }
    bad_case(&h, &plugin, "method CONNECT", Fault::Denied, &[]).await;
    let reply = ok(
        h.runtime.search(&plugin, "header x-fixture", 1).await,
        "allowed header",
    );
    assert_eq!(reply.items[0].id, "200 2");
    assert_eq!(h.paths_since(0), ["/ok"]);
}

#[tokio::test]
async fn http_limits_apply_before_send_and_after_decompression() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    bad_case(&h, &plugin, "big-body", Fault::Limit, &[]).await;
    bad_case(&h, &plugin, "big-headers", Fault::Limit, &[]).await;
    bad_case(
        &h,
        &plugin,
        "get http://site.test/huge",
        Fault::Limit,
        &["/huge"],
    )
    .await;
}

#[tokio::test]
async fn per_call_request_and_byte_limits_stop_further_requests() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    bad_case(&h, &plugin, "bytes-many", Fault::Limit, &["/blob"; 6]).await;
    // The rate bucket is per plugin and survives calls.
    tokio::time::sleep(Duration::from_secs(2)).await;
    bad_case(&h, &plugin, "fetch-many 12", Fault::Limit, &["/ok"; 9]).await;
}

#[tokio::test]
async fn html_document_size_count_and_selectors_have_typed_errors() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    for case in ["html-many", "html-big"] {
        bad_case(&h, &plugin, case, Fault::Limit, &[]).await;
    }
    bad_case(&h, &plugin, "html-css", Fault::Parse, &[]).await;
    let reply = ok(
        h.runtime.search(&plugin, "random 1024", 1).await,
        "valid random length",
    );
    assert_eq!(reply.items[0].id, "1024");
}

#[tokio::test]
async fn plugin_data_persists_across_calls_with_key_value_and_count_limits() {
    let h = Harness::new().await;
    let plugin = h.bad().await;
    for (case, id) in [
        ("store-get fixture-key", "none"),
        ("store-set fixture-key", "set"),
        ("store-get fixture-key", "1"),
        ("secret-set synthetic", "set"),
        ("secret-get", "synthetic"),
    ] {
        let result = ok(h.runtime.search(&plugin, case, 1).await, case);
        assert_eq!(result.items[0].id, id);
    }
    for case in ["store-set", "store-set 中文", "store-big", "store-many"] {
        bad_case(&h, &plugin, case, Fault::Limit, &[]).await;
    }
    let mut manifest = manifest("bad");
    source(&mut manifest).storage = false;
    source(&mut manifest).secrets = false;
    let denied = loaded(&h.runtime, &manifest, &fixture_wasm("bad")).await;
    for case in [
        "store-get fixture-key",
        "store-set fixture-key",
        "secret-get",
        "secret-set synthetic",
    ] {
        bad_case(&h, &denied, case, Fault::Denied, &[]).await;
    }
}

struct TestResolver {
    results: Vec<Vec<SocketAddr>>,
    queries: AtomicUsize,
}

impl DnsResolver for TestResolver {
    fn resolve<'a>(&'a self, host: &'a str) -> BoxFuture<'a, std::io::Result<Vec<SocketAddr>>> {
        Box::pin(async move {
            assert_eq!(
                host, "private.test",
                "fixture DNS received an unexpected query"
            );
            let index = self.queries.fetch_add(1, Ordering::SeqCst);
            self.results
                .get(index)
                .cloned()
                .ok_or_else(|| std::io::Error::other("unexpected fixture DNS lookup"))
        })
    }
}

#[tokio::test]
async fn private_dns_answer_is_denied_before_connecting() {
    let h = Harness::new().await;
    let resolver = Arc::new(TestResolver {
        results: vec![vec![h.site.address]],
        queries: AtomicUsize::new(0),
    });
    let rt = h.runtime.clone().with_resolver(resolver.clone());
    let port = h.site.address.port();
    let mut raw: Value =
        serde_json::from_slice(&fs::read(fixture_dir().join("bad.json")).unwrap()).unwrap();
    raw["permissions"]["domains"] = json!(["site.test", format!("private.test:{port}")]);
    let manifest = Manifest::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
    let plugin = loaded(&rt, &manifest, &fixture_wasm("bad")).await;

    let started = Instant::now();
    let reply = rt
        .search(&plugin, &format!("get http://private.test:{port}/ok"), 1)
        .await;
    expect_fault(reply, Fault::Denied, "private DNS");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(resolver.queries.load(Ordering::SeqCst), 1);
    expect_ok_after_fault(&rt, &plugin).await;
    assert!(h.site.received().is_empty());
}

#[tokio::test]
async fn dns_checks_each_lookup_and_rejects_a_mixed_answer() {
    let h = Harness::new().await;
    let public = "1.0.0.1:0".parse().unwrap();
    let private = h.site.address;
    let resolver = Arc::new(TestResolver {
        results: vec![vec![public], vec![private], vec![public, private]],
        queries: AtomicUsize::new(0),
    });
    let rt = h.runtime.clone().with_resolver(resolver.clone());
    // Exercise the checked addresses handed to the connector without dialing the public IP.
    let first = rt.resolve_checked("private.test").await;
    assert_eq!(
        first.as_ref().ok().map(Vec::as_slice),
        Some([public].as_slice()),
        "{first:?}"
    );
    assert_eq!(resolver.queries.load(Ordering::SeqCst), 1);
    for expected_lookups in [2, 3] {
        assert!(matches!(
            rt.resolve_checked("private.test").await,
            Err(SourceError::Denied(_))
        ));
        assert_eq!(resolver.queries.load(Ordering::SeqCst), expected_lookups);
    }
    assert!(h.site.received().is_empty());
}

fn redirect_case(target: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("to", target)
        .finish();
    format!("get {BASE}/redir?{query}")
}

#[tokio::test]
async fn redirect_rechecks_the_scheme_ip_and_domain_of_each_hop() {
    let h = Harness::with_options(|options| {
        options
            .test_hosts
            .insert("undeclared.test".into(), options.test_hosts["site.test"]);
    })
    .await;
    let denied = h.bad().await;
    bad_case(&h, &denied, "get file:///fixture-only", Fault::Denied, &[]).await;
    bad_case(
        &h,
        &denied,
        "get http://undeclared.test/ok",
        Fault::Denied,
        &[],
    )
    .await;
    for target in [
        format!("http://{}/ok", h.site.address),
        "http://undeclared.test/ok".into(),
        "file:///fixture-only".into(),
    ] {
        bad_case(
            &h,
            &denied,
            &redirect_case(&target),
            Fault::Denied,
            &["/redir"],
        )
        .await;
    }

    let mut raw: Value =
        serde_json::from_slice(&fs::read(fixture_dir().join("bad.json")).unwrap()).unwrap();
    raw["permissions"]["domains"] = json!(["site.test", "*.img.test"]);
    let allowed = Manifest::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
    let plugin = loaded(&h.runtime, &allowed, &fixture_wasm("bad")).await;
    let before = h.site.received().len();
    let result = ok(
        h.runtime
            .search(&plugin, &redirect_case("http://cdn.img.test/ok"), 1)
            .await,
        "allowed redirect",
    );
    assert_eq!(result.items[0].id, "200 2");
    let received = h.site.received();
    assert_eq!(h.paths_since(before), ["/redir", "/ok"]);
    assert_eq!(received[before + 1].host, "cdn.img.test");
}

fn start_slow(
    runtime: &Runtime,
    plugin: &Plugin,
) -> tokio::task::JoinHandle<Result<Listing, CallError>> {
    let rt = runtime.clone();
    let plugin = plugin.clone();
    tokio::spawn(async move {
        rt.search(&plugin, "get http://site.test/slow?gate=true", 1)
            .await
    })
}

async fn wait_for_requests(site: &FakeSite, count: usize) {
    let start = Instant::now();
    while site.received().len() < count && start.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(site.received().len(), count);
}

async fn expect_busy(rt: &Runtime, plugin: &Plugin) {
    let start = Instant::now();
    expect_fault(
        rt.search(plugin, "get http://site.test/ok", 1).await,
        Fault::Busy,
        "queued call",
    );
    assert!(
        (Duration::from_millis(4800)..Duration::from_secs(7)).contains(&start.elapsed()),
        "busy after {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn third_call_to_one_plugin_queues_then_returns_busy() {
    let h = Harness::new().await;
    let plugin = h.load("bad").await;
    let active = [
        start_slow(&h.runtime, &plugin),
        start_slow(&h.runtime, &plugin),
    ];
    wait_for_requests(&h.site, 2).await;
    expect_busy(&h.runtime, &plugin).await;
    assert_eq!(h.paths_since(0), ["/slow"; 2]);
    h.site.release_slow(2);
    for task in active {
        ok(task.await.unwrap(), "released slow call");
    }
    expect_ok_after_fault(&h.runtime, &plugin).await;
}

#[tokio::test]
async fn four_calls_across_plugins_use_all_global_slots() {
    let h = Harness::new().await;
    let first = h.load("bad").await;
    let mut alt = manifest("bad");
    alt.id = "bad-alt".into();
    let second = loaded(&h.runtime, &alt, &fixture_wasm("bad")).await;
    alt.id = "bad-third".into();
    let third = loaded(&h.runtime, &alt, &fixture_wasm("bad")).await;
    let active = [
        start_slow(&h.runtime, &first),
        start_slow(&h.runtime, &first),
        start_slow(&h.runtime, &second),
        start_slow(&h.runtime, &second),
    ];
    wait_for_requests(&h.site, 4).await;
    expect_busy(&h.runtime, &third).await;
    assert_eq!(h.paths_since(0), ["/slow"; 4]);
    h.site.release_slow(4);
    for task in active {
        ok(task.await.unwrap(), "released slow call");
    }
    expect_ok_after_fault(&h.runtime, &third).await;
}

fn cache_files(dir: &Path) -> Vec<PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => panic!("cannot read fixture cache: {error}"),
    };
    let mut paths: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
    paths.sort_unstable();
    paths
}

#[cfg(unix)]
fn counting_compiler(dir: &Path) -> (Compiler, PathBuf) {
    let script = dir.join("count-worker.sh");
    let counter = dir.join("worker-count");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '1\\n' >> \"$1\"\nworker=$2\nshift 2\nexec \"$worker\" \"$@\"\n",
    )
    .unwrap();
    let compiler = Compiler {
        program: "/bin/sh".into(),
        args: vec![
            script.into_os_string(),
            counter.clone().into_os_string(),
            WORKER.into(),
        ],
    };
    (compiler, counter)
}

#[cfg(unix)]
fn worker_count(counter: &Path) -> usize {
    fs::read_to_string(counter).unwrap().lines().count()
}

#[cfg(unix)]
#[tokio::test]
async fn repeated_load_uses_disk_cache_without_starting_a_worker() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let (compiler, counter) = counting_compiler(temp.path());
    let h = Harness::with_options(|options| options.compiler = compiler.clone()).await;
    let mut fixture = manifest("fake-ts");
    let hash = source(&mut fixture).wasm.sha256.clone();
    let started = Instant::now();
    h.load("fake-ts").await;
    eprintln!("fake-ts cold load: {:?}", started.elapsed());
    assert_eq!(worker_count(&counter), 1);
    let files = cache_files(&h.compiled_dir);
    assert_eq!(files.len(), 1);
    let file = &files[0];
    let compatibility = file
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix(&format!("{hash}-"))
        .unwrap();
    assert_eq!(compatibility.len(), 16);
    assert!(compatibility.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(file.extension().unwrap(), "cwasm");
    assert_eq!(
        fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // A fresh runtime has no in-process cache to satisfy this load.
    let rt = Runtime::new(RuntimeOptions {
        compiled_dir: h.compiled_dir.clone(),
        compiler,
        http_proxy: None,
        max_concurrent_calls: 4,
        data: Arc::new(MemoryData::default()),
        test_hosts: h.site.test_hosts(),
    });
    let plugin = loaded(&rt, &fixture, &fixture_wasm("fake-ts")).await;
    assert_eq!(
        ok(rt.sections(&plugin).await, "cached plugin sections").len(),
        2
    );
    assert_eq!(worker_count(&counter), 1);
    assert_eq!(cache_files(&h.compiled_dir), files);
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_or_corrupt_cache_file_is_recompiled_once() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let (compiler, counter) = counting_compiler(temp.path());
    let h = Harness::with_options(|options| options.compiler = compiler.clone()).await;
    h.load("fake-rust").await;
    let files = cache_files(&h.compiled_dir);
    assert_eq!(files.len(), 1);
    let file = &files[0];
    let original = fs::read(file).unwrap();
    let outside = temp.path().join("outside.cwasm");
    fs::rename(file, &outside).unwrap();
    symlink(&outside, file).unwrap();

    for count in [2, 3] {
        let rt = Runtime::new(RuntimeOptions {
            compiled_dir: h.compiled_dir.clone(),
            compiler: compiler.clone(),
            http_proxy: None,
            max_concurrent_calls: 4,
            data: Arc::new(MemoryData::default()),
            test_hosts: h.site.test_hosts(),
        });
        let plugin = loaded(&rt, &manifest("fake-rust"), &fixture_wasm("fake-rust")).await;
        assert_eq!(
            ok(rt.sections(&plugin).await, "rebuilt plugin sections").len(),
            2
        );
        assert_eq!(worker_count(&counter), count);
        assert!(fs::symlink_metadata(file).unwrap().is_file());
        assert_eq!(fs::read(&outside).unwrap(), original);
        assert_eq!(cache_files(&h.compiled_dir), files);
        if count == 2 {
            let mut corrupt = fs::read(file).unwrap();
            corrupt[..4].fill(0);
            // Replace the inode so Wasmtime's existing mapping remains valid.
            let replacement = temp.path().join("corrupt.cwasm");
            fs::write(&replacement, corrupt).unwrap();
            fs::set_permissions(&replacement, fs::metadata(file).unwrap().permissions()).unwrap();
            fs::rename(replacement, file).unwrap();
        }
    }
}

#[tokio::test]
async fn prune_keeps_requested_cache_and_unrelated_files() {
    let h = Harness::new().await;
    h.load("fake-rust").await;
    h.load("bad").await;

    let keep = source(&mut manifest("fake-rust")).wasm.sha256.clone();
    let orphan = source(&mut manifest("bad")).wasm.sha256.clone();
    let files = cache_files(&h.compiled_dir);
    assert_eq!(files.len(), 2);
    let mut retained: Vec<_> = files
        .iter()
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(&keep)
        })
        .cloned()
        .collect();
    assert_eq!(retained.len(), 1);
    let tmp = h
        .compiled_dir
        .join(format!("{orphan}-0000000000000000.cwasm.tmp"));
    fs::write(tmp, b"interrupted compile").unwrap();
    let unrelated = h.compiled_dir.join("keep.txt");
    fs::write(&unrelated, b"unrelated").unwrap();
    retained.push(unrelated);
    retained.sort_unstable();
    let result = h.runtime.prune(&[keep]).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(cache_files(&h.compiled_dir), retained);
}

#[tokio::test]
async fn load_rejects_a_wasm_that_does_not_match_its_manifest() {
    let h = Harness::new().await;
    let reply = h
        .runtime
        .load(&manifest("fake-rust"), &fixture_wasm("bad"))
        .await;
    assert!(matches!(reply, Err(LoadError::Integrity(_))), "{reply:?}");
    assert!(cache_files(&h.compiled_dir).is_empty());
}

#[tokio::test]
async fn compiler_rejects_core_wasm_without_leaving_a_cache_file() {
    let h = Harness::new().await;
    let wasm = h.scratch.path().join("core.wasm");
    let bytes = b"\0asm\x01\0\0\0";
    fs::write(&wasm, bytes).unwrap();
    let mut fixture = manifest("fake-rust");
    source(&mut fixture).wasm = Wasm {
        sha256: hex::encode(Sha256::digest(bytes)),
        size: bytes.len() as u64,
    };
    let reply = h.runtime.load(&fixture, &wasm).await;
    assert!(matches!(reply, Err(LoadError::Compile(_))), "{reply:?}");
    assert!(cache_files(&h.compiled_dir).is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn compiler_timeout_removes_partial_output() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("slow-worker.sh");
    let marker = temp.path().join("started");
    fs::write(
        &script,
        "#!/bin/sh\nprintf started > \"$1\"\nprintf partial > \"$3\"\nexec /bin/sleep 120\n",
    )
    .unwrap();
    let h = Harness::with_options(|options| {
        options.compiler = Compiler {
            program: "/bin/sh".into(),
            args: vec![script.into_os_string(), marker.clone().into_os_string()],
        };
    })
    .await;
    let started = Instant::now();
    let reply = h
        .runtime
        .load(&manifest("fake-rust"), &fixture_wasm("fake-rust"))
        .await;
    assert!(matches!(reply, Err(LoadError::CompileTimeout)), "{reply:?}");
    assert!(
        (Duration::from_secs(59)..Duration::from_secs(70)).contains(&started.elapsed()),
        "timeout after {:?}",
        started.elapsed()
    );
    assert!(marker.is_file());
    assert!(cache_files(&h.compiled_dir).is_empty());
}

#[tokio::test]
async fn runtime_new_is_lazy() {
    let h = Harness::new().await;
    assert!(!h.compiled_dir.exists());
    assert_eq!(h.runtime.epoch_ticks(), 0);
}

#[tokio::test]
async fn epoch_ticks_advance_only_during_an_active_call() {
    let h = Harness::new().await;
    let plugin = h.load("bad").await;
    let before = h.runtime.epoch_ticks();
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert_eq!(h.runtime.epoch_ticks(), before);

    let active = start_slow(&h.runtime, &plugin);
    wait_for_requests(&h.site, 1).await;
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert!(h.runtime.epoch_ticks() > before);
    h.site.release_slow(1);
    ok(active.await.unwrap(), "released slow call");

    let after = h.runtime.epoch_ticks();
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert_eq!(h.runtime.epoch_ticks(), after);
}

#[tokio::test]
async fn fake_site_serves_the_png_and_records_loopback_requests() {
    let site = FakeSite::start().await;
    let tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(rustls::RootCertStore::empty())
    .with_no_client_auth();
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .build()
        .unwrap();
    let png = client
        .get(format!("http://{}/img/0.png", site.address))
        .send()
        .await
        .unwrap();
    assert!(png.status().is_success());
    assert_eq!(png.headers()["content-type"], "image/png");
    let body = png.bytes().await.unwrap();
    assert_eq!(&body[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&body[16..24], &[0, 0, 0, 16, 0, 0, 0, 20]);
    let requests = site.received();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, axum::http::Method::GET);
    assert_eq!(requests[0].path, "/img/0.png");
}
