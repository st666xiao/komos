#[path = "../../plugin/tests/support/fake_site.rs"]
#[allow(dead_code)]
mod fake_site;

use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use fake_site::FakeSite;
use http_body_util::BodyExt;
use komga_archive::probe_image_reader;
use komga_core::{AppConfig, DatabaseConfig, Role};
use komga_db::{AuthRepo, DbPools};
use komga_plugin::Compiler;
use komga_server::{AppState, auth::sha512_hex, build_app_router, m8_plugins::PluginTestOptions};
use serde_json::{Value, json};
use sha2::Digest;
use sqlx::{
    Connection,
    migrate::{Migrate, Migrator},
    sqlite::{SqliteConnectOptions, SqliteConnection},
};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File, FileTimes},
    net::SocketAddr,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::Semaphore, task::JoinHandle, time::timeout};
use tower::ServiceExt;

const ROOT: &str = "/api/rr/v1/sources";
const ADMIN_PLUGINS: &str = "/api/rr/v1/admin/plugins";
const RUST: &str = "fake-rust";
const TS: &str = "fake-ts";
const BAD: &str = "bad";
const ADMIN: &str = "admin";
const READER: &str = "reader";
const LOGIN_FIELDS: &[(&str, &str)] = &[("user", "fixture user"), ("password", "fixture&=密")];
const WAIT: Duration = Duration::from_secs(8);

struct Harness {
    _dir: TempDir,
    config: AppConfig,
    pools: DbPools,
}

impl Harness {
    async fn new(enabled: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig {
            plugins: serde_json::from_value(json!({
                "enabled": enabled, "secret_key": STANDARD.encode([31; 32]),
            }))
            .unwrap(),
            ..AppConfig::default()
        };
        config.database.path = dir.path().join("fixture.sqlite");
        config.storage.data_dir = dir.path().join("data");
        config.storage.cache_dir = dir.path().join("cache");
        config.server.web_dist_dir = dir.path().join("web");
        let pools = DbPools::connect(&config.database).await.unwrap();
        let auth = AuthRepo::new(pools.clone());
        for (id, roles) in [
            (ADMIN, &[Role::Admin][..]),
            (READER, &[Role::PageStreaming][..]),
            ("age", &[Role::PageStreaming][..]),
            ("allow", &[Role::PageStreaming][..]),
            ("exclude", &[Role::Admin][..]),
        ] {
            auth.create_user(id, &format!("{id}@example.test"), "unused", roles, true)
                .await
                .unwrap();
            auth.insert_api_key(id, id, &sha512_hex(&key(id)), "synthetic")
                .await
                .unwrap();
        }
        sqlx::raw_sql(
            "UPDATE user SET age_restriction=18, age_restriction_allow_only=0 WHERE id='age';
             INSERT INTO user_label_restriction VALUES ('allow','synthetic',1),('exclude','synthetic',0);",
        )
        .execute(&pools.writer)
        .await
        .unwrap();
        Self {
            _dir: dir,
            config,
            pools,
        }
    }

    fn state(&self) -> AppState {
        AppState::new(self.config.clone(), self.pools.clone())
    }

    fn app(&self, hosts: HashMap<String, SocketAddr>) -> Router {
        build_with_hosts(self.state(), hosts)
    }

    fn page_cache(&self) -> PathBuf {
        self.config.storage.cache_dir.join("plugin-pages")
    }
}

fn key(user: &str) -> String {
    format!("synthetic-m85-key-{user}")
}

fn build_with_hosts(state: AppState, test_hosts: HashMap<String, SocketAddr>) -> Router {
    build_app_router(state).layer(Extension(PluginTestOptions {
        compiler: Compiler {
            program: env!("CARGO_BIN_EXE_komga-server").into(),
            args: vec!["--plugin-compile".into()],
        },
        test_hosts,
    }))
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Reply {
    fn expect(&self, expected: StatusCode, case: &str) {
        assert_eq!(self.status, expected, "{case}");
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).expect("expected a JSON response")
    }

    fn ok_json(&self, case: &str) -> Value {
        self.expect(StatusCode::OK, case);
        self.json()
    }

    fn error(&self, status: StatusCode, code: &str) {
        self.expect(status, code);
        let body = self.json();
        assert_eq!(body["code"], code);
        let message = body["message"]
            .as_str()
            .expect("human-readable error message");
        assert!(!message.trim().is_empty());
        assert!(message.chars().count() <= 200);
        assert!(!message.contains("://"));
        assert!(!message.contains("site.test"));
        if status == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(self.headers[header::RETRY_AFTER], "2");
        }
    }
}

async fn reply(response: Response) -> Reply {
    let (parts, body) = response.into_parts();
    Reply {
        status: parts.status,
        headers: parts.headers,
        bytes: body.collect().await.unwrap().to_bytes().to_vec(),
    }
}

fn signed(method: Method, uri: &str, user: &str) -> axum::http::request::Builder {
    let mut request = Request::builder().method(method).uri(uri);
    if !user.is_empty() {
        request = request.header("x-api-key", key(user));
    }
    request
}

async fn api(app: &Router, method: Method, uri: &str, user: &str, body: Option<Value>) -> Reply {
    let mut request = signed(method, uri, user);
    let body = body.map_or(Body::empty(), |json| {
        request
            .headers_mut()
            .unwrap()
            .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        Body::from(json.to_string())
    });
    reply(
        app.clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap(),
    )
    .await
}

async fn get_as(app: &Router, uri: &str, user: &str) -> Reply {
    api(app, Method::GET, uri, user, None).await
}

fn source(id: &str, suffix: &str) -> String {
    format!("{ROOT}/{id}/{suffix}")
}

fn encoded(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

fn fixture(id: &str) -> (Value, &'static [u8]) {
    let (manifest, wasm): (&str, &[u8]) = match id {
        RUST => (
            include_str!("../../../plugins/fixtures/fake-rust.json"),
            include_bytes!("../../../plugins/fixtures/fake-rust.wasm"),
        ),
        TS => (
            include_str!("../../../plugins/fixtures/fake-ts.json"),
            include_bytes!("../../../plugins/fixtures/fake-ts.wasm"),
        ),
        BAD => (
            include_str!("../../../plugins/fixtures/bad.json"),
            include_bytes!("../../../plugins/fixtures/bad.wasm"),
        ),
        _ => unreachable!(),
    };
    (serde_json::from_str(manifest).unwrap(), wasm)
}

async fn install(app: &Router, id: &str, access: &str, manifest: Value, wasm: &[u8]) {
    const BOUNDARY: &str = "synthetic-m85-parts";
    let manifest = manifest.to_string();
    let mut body = Vec::new();
    for (name, filename, bytes) in [
        ("manifest", "plugin.json", manifest.as_bytes()),
        ("wasm", "plugin.wasm", wasm),
    ] {
        body.extend_from_slice(format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n\r\n"
        ).as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    for (name, value) in [("consent", "true"), ("access", access)] {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    let request = signed(Method::POST, ADMIN_PLUGINS, ADMIN)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap();
    let result = reply(app.clone().oneshot(request).await.unwrap()).await;
    result.expect(StatusCode::OK, id);
}

async fn install_fixture(app: &Router, id: &str) {
    let (manifest, wasm) = fixture(id);
    install(app, id, "all", manifest, wasm).await;
}

async fn change(app: &Router, id: &str, patch: Value) {
    api(
        app,
        Method::PATCH,
        &format!("{ADMIN_PLUGINS}/{id}"),
        ADMIN,
        Some(patch),
    )
    .await
    .expect(StatusCode::OK, "change installed plugin");
}

async fn uninstall(app: &Router, id: &str) {
    let response = api(
        app,
        Method::DELETE,
        &format!("{ADMIN_PLUGINS}/{id}"),
        ADMIN,
        None,
    )
    .await;
    assert!(
        response.status.is_success(),
        "uninstall plugin: {}",
        response.status
    );
}

async fn ordered_pages(app: &Router, id: &str, user: &str, chapter: &str) -> Value {
    let response = api(
        app,
        Method::POST,
        &source(id, "pages"),
        user,
        Some(json!({"item":"b1-0", "chapter":chapter})),
    )
    .await;
    let body = response.ok_json("open page session");
    let pages = body["pages"].as_array().expect("page metadata");
    assert!(!pages.is_empty());
    for (index, page) in pages.iter().enumerate() {
        assert_eq!(page["number"], index + 1);
        assert!(
            page.as_object()
                .unwrap()
                .keys()
                .all(|key| { matches!(key.as_str(), "number" | "width" | "height") })
        );
    }
    assert!(
        body.as_object()
            .unwrap()
            .keys()
            .all(|key| matches!(key.as_str(), "session" | "pages"))
    );
    body
}

fn image_path(id: &str, session: &Value, n: u32) -> String {
    let token = session["session"].as_str().expect("opaque reader session");
    assert!(!token.is_empty());
    source(id, &format!("image/{}/{n}", encoded(token)))
}

#[tokio::test]
async fn default_off_has_no_source_routes_or_page_cache() {
    let h = Harness::new(false).await;
    let app = h.app(HashMap::new());
    for (method, suffix) in [
        (Method::GET, ""),
        (Method::GET, "/fake-rust/sections"),
        (Method::GET, "/fake-rust/browse"),
        (Method::GET, "/fake-rust/search"),
        (Method::GET, "/fake-rust/item"),
        (Method::GET, "/fake-rust/chapters"),
        (Method::POST, "/fake-rust/pages"),
        (Method::GET, "/fake-rust/image/token/1"),
        (Method::GET, "/fake-rust/cover"),
        (Method::POST, "/fake-rust/login"),
        (Method::DELETE, "/fake-rust/login"),
        (Method::GET, "/fake-rust/progress"),
        (Method::PUT, "/fake-rust/progress"),
        (Method::DELETE, "/fake-rust/progress"),
    ] {
        api(&app, method, &format!("{ROOT}{suffix}"), ADMIN, None)
            .await
            .expect(StatusCode::NOT_FOUND, suffix);
    }
    assert!(!h.page_cache().exists());
}

#[tokio::test]
async fn features_report_whether_plugins_are_enabled() {
    for enabled in [false, true] {
        let h = Harness::new(enabled).await;
        let app = h.app(HashMap::new());
        let features = get_as(&app, "/api/rr/v1/features", ADMIN)
            .await
            .ok_json("features");
        assert_eq!(features["pluginsEnabled"], enabled);
    }
}

#[tokio::test]
async fn enabled_source_routes_require_login() {
    let h = Harness::new(true).await;
    let app = h.app(HashMap::new());
    get_as(&app, ROOT, "")
        .await
        .expect(StatusCode::UNAUTHORIZED, "anonymous source list");
    api(&app, Method::PUT, &source(RUST, "progress"), "", None)
        .await
        .expect(StatusCode::UNAUTHORIZED, "anonymous progress");
}

async fn browse_and_read(id: &str) {
    let site = FakeSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.test_hosts());
    install_fixture(&app, id).await;
    let sections = get_as(&app, &source(id, "sections"), READER)
        .await
        .ok_json("sections");
    assert_eq!(sections[0]["id"], "latest");
    let browse = get_as(&app, &source(id, "browse?section=latest&page=1"), READER)
        .await
        .ok_json("browse");
    assert_eq!(browse["items"][0]["id"], "b1-0");
    assert_eq!(browse["items"][0]["title"], "latest 1-0");
    assert_eq!(browse["hasMore"], false);
    assert!(!browse.to_string().contains("site.test"));
    let search = get_as(&app, &source(id, "search?q=fixture&page=2"), READER)
        .await
        .ok_json("search");
    assert_eq!(search["items"][0]["id"], "b2-0");
    assert_eq!(search["hasMore"], true);
    let detail = get_as(&app, &source(id, "item?item=b1-0"), READER)
        .await
        .ok_json("detail");
    assert_eq!(detail["item"]["id"], "b1-0");
    assert_eq!(detail["authors"], json!(["作者甲", "作者乙"]));
    assert!(!detail.to_string().contains("site.test"));
    let chapters = get_as(&app, &source(id, "chapters?item=b1-0"), READER)
        .await
        .ok_json("chapters");
    assert_eq!(chapters[0]["id"], "c1");
    let pages = ordered_pages(&app, id, READER, "c1").await;
    assert_eq!(pages["pages"].as_array().unwrap().len(), 2);
    assert!(
        !site
            .received()
            .iter()
            .any(|request| request.path.starts_with("/img/"))
    );
    let first = get_as(&app, &image_path(id, &pages, 1), READER).await;
    first.expect(StatusCode::OK, "unscrambled page");
    assert_eq!(first.headers[header::CONTENT_TYPE], "image/webp");
    assert_eq!(&first.bytes[8..12], b"WEBP");
    let second = get_as(&app, &image_path(id, &pages, 2), READER).await;
    second.expect(StatusCode::OK, "original page");
    assert_eq!(second.headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(second.bytes, scrambled_png());
}

#[tokio::test]
async fn rust_sample_browses_and_reads() {
    browse_and_read(RUST).await;
}

#[tokio::test]
async fn typescript_sample_browses_and_reads() {
    browse_and_read(TS).await;
}

#[tokio::test]
async fn visibility_matches_access_adult_restrictions_and_enabled_matrix() {
    let h = Harness::new(true).await;
    let app = h.app(HashMap::new());
    let mut configurations = Vec::new();
    for access in ["all", "admin"] {
        for adult in [false, true] {
            for enabled in [false, true] {
                let id = format!("{access}-{}-{}", u8::from(adult), u8::from(enabled));
                let (mut manifest, wasm) = fixture(RUST);
                manifest["id"] = json!(id);
                manifest["adult"] = json!(adult);
                install(&app, &id, access, manifest, wasm).await;
                if !enabled {
                    change(&app, &id, json!({"enabled":false})).await;
                }
                configurations.push((id, access, adult, enabled));
            }
        }
    }
    for (user, is_admin, restricted) in [
        (ADMIN, true, false),
        (READER, false, false),
        ("age", false, true),
        ("allow", false, true),
        ("exclude", true, true),
    ] {
        let list = get_as(&app, ROOT, user)
            .await
            .ok_json("visible source list");
        let items = list.as_array().expect("source list");
        let ids: BTreeSet<_> = items
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        let mut expected = BTreeSet::new();
        for (id, access, adult, enabled) in &configurations {
            let visible = *enabled && (*access == "all" || is_admin) && !(*adult && restricted);
            let section = get_as(&app, &source(id, "sections"), user).await;
            if visible {
                expected.insert(id.as_str());
                section.expect(StatusCode::OK, "visible sections");
                let entry = items.iter().find(|item| item["id"] == *id).unwrap();
                assert_eq!(entry["adult"], *adult);
                assert_eq!(entry["languages"], json!(["zh"]));
                assert_eq!(entry["name"], "合成假站（Rust）");
            } else {
                section.expect(StatusCode::NOT_FOUND, "hidden sections");
                get_as(&app, &source(id, "progress"), user)
                    .await
                    .expect(StatusCode::NOT_FOUND, "hidden progress");
            }
        }
        assert_eq!(ids, expected, "{user}");
    }
}

fn fields() -> Value {
    json!({"fields": LOGIN_FIELDS.iter().copied().collect::<HashMap<_, _>>()})
}

#[tokio::test]
async fn login_is_global_and_admin_only_and_logout_clears_cookies_and_secrets() {
    let site = FakeSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.test_hosts());
    install_fixture(&app, RUST).await;
    let login = source(RUST, "login");
    let locked = source(RUST, "item?item=locked");
    let before = get_as(&app, ROOT, ADMIN)
        .await
        .ok_json("source list before login");
    assert_eq!(before[0]["requiresLogin"], true);
    assert_eq!(before[0]["loggedIn"], false);
    assert_eq!(
        before[0]["loginFields"][1],
        json!({"id":"password","label":"密码","secret":true})
    );
    let reader = get_as(&app, ROOT, READER)
        .await
        .ok_json("reader source list");
    assert!(
        reader[0]["loginFields"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    api(&app, Method::POST, &login, READER, Some(fields()))
        .await
        .expect(StatusCode::FORBIDDEN, "reader cannot log in to a source");
    api(&app, Method::DELETE, &login, READER, None)
        .await
        .expect(StatusCode::FORBIDDEN, "reader cannot log out of a source");
    get_as(&app, &locked, READER)
        .await
        .error(StatusCode::CONFLICT, "login-required");
    let login_response = api(&app, Method::POST, &login, ADMIN, Some(fields())).await;
    assert!(login_response.status.is_success());
    assert!(!login_response.headers.contains_key(header::SET_COOKIE));
    assert_eq!(
        get_as(&app, ROOT, READER)
            .await
            .ok_json("source list after login")[0]["loggedIn"],
        true
    );
    get_as(&app, &locked, READER)
        .await
        .expect(StatusCode::OK, "shared upstream login");
    assert!(
        api(&app, Method::DELETE, &login, ADMIN, None)
            .await
            .status
            .is_success()
    );
    get_as(&app, &locked, READER)
        .await
        .error(StatusCode::CONFLICT, "login-required");
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM plugin_data WHERE plugin_id=? AND area IN ('cookies','secrets')",
    )
    .bind(RUST)
    .fetch_one(&h.pools.reader)
    .await
    .unwrap();
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn input_limits_are_checked_before_calling_the_plugin() {
    let site = FakeSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.test_hosts());
    install_fixture(&app, RUST).await;
    for query in [
        "search?q=&page=1".to_owned(),
        format!("search?q={}&page=1", encoded(&"书".repeat(201))),
        "search?q=x&page=0".to_owned(),
        "search?q=x&page=1001".to_owned(),
        "browse?section=latest&page=1001".to_owned(),
        format!("item?item={}", encoded(&"书".repeat(342))),
        format!("chapters?item={}", "a".repeat(1025)),
        format!("browse?section={}&page=1", "a".repeat(1025)),
    ] {
        get_as(&app, &source(RUST, &query), READER)
            .await
            .expect(StatusCode::BAD_REQUEST, "invalid input");
    }
    api(
        &app,
        Method::POST,
        &source(RUST, "pages"),
        READER,
        Some(json!({"item":"a", "chapter":"x".repeat(1025)})),
    )
    .await
    .expect(StatusCode::BAD_REQUEST, "oversized chapter ID");
    assert!(site.received().is_empty());
    for query in [
        format!("search?q={}&page=1000", encoded(&"书".repeat(200))),
        // A 1,024-byte item id is accepted; the detail page would make an over-long title.
        format!("chapters?item={}", "a".repeat(1024)),
    ] {
        get_as(&app, &source(RUST, &query), READER)
            .await
            .expect(StatusCode::OK, "valid boundary input");
    }
}

#[tokio::test]
async fn browse_cache_is_shared_and_invalidated_by_login_logout_upgrade_and_disable() {
    let site = FakeSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.test_hosts());
    install_fixture(&app, RUST).await;
    let browse = source(RUST, "browse?section=latest&page=1");
    let login = source(RUST, "login");
    for (expected, user) in [(1, ADMIN), (1, READER)] {
        get_as(&app, &browse, user)
            .await
            .expect(StatusCode::OK, "cached browse");
        assert_eq!(
            site.received()
                .iter()
                .filter(|r| r.path == "/list/latest")
                .count(),
            expected
        );
    }
    assert!(
        api(&app, Method::POST, &login, ADMIN, Some(fields()))
            .await
            .status
            .is_success()
    );
    get_as(&app, &browse, READER)
        .await
        .expect(StatusCode::OK, "browse after login");
    assert!(
        api(&app, Method::DELETE, &login, ADMIN, None)
            .await
            .status
            .is_success()
    );
    get_as(&app, &browse, READER)
        .await
        .expect(StatusCode::OK, "browse after logout");
    let old_session = ordered_pages(&app, RUST, READER, "c1").await;
    let (mut manifest, wasm) = fixture(RUST);
    manifest["version"] = json!("0.2.0");
    install(&app, RUST, "all", manifest, wasm).await;
    get_as(&app, &image_path(RUST, &old_session, 1), READER)
        .await
        .expect(StatusCode::NOT_FOUND, "session for old plugin version");
    get_as(&app, &browse, READER)
        .await
        .expect(StatusCode::OK, "browse after upgrade");
    change(&app, RUST, json!({"enabled":false})).await;
    get_as(&app, &browse, READER)
        .await
        .expect(StatusCode::NOT_FOUND, "disabled source");
    change(&app, RUST, json!({"enabled":true})).await;
    get_as(&app, &browse, READER)
        .await
        .expect(StatusCode::OK, "browse after re-enable");
    assert_eq!(
        site.received()
            .iter()
            .filter(|r| r.path == "/list/latest")
            .count(),
        5
    );
}

#[tokio::test]
async fn failed_calls_are_not_cached_and_usage_updates_are_throttled() {
    let site = FakeSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.test_hosts());
    install_fixture(&app, RUST).await;
    let missing = source(RUST, "item?item=missing");
    let stats = || async {
        sqlx::query_as::<_, (Option<String>, i64)>(
            "SELECT last_used_at, failures FROM plugin WHERE id=?",
        )
        .bind(RUST)
        .fetch_one(&h.pools.reader)
        .await
        .unwrap()
    };
    get_as(&app, &missing, READER)
        .await
        .error(StatusCode::NOT_FOUND, "not-found");
    let (used, failures) = stats().await;
    assert!(used.is_some());
    assert_eq!(failures, 1);
    get_as(&app, &missing, READER)
        .await
        .error(StatusCode::NOT_FOUND, "not-found");
    assert_eq!(
        site.received()
            .iter()
            .filter(|r| r.path == "/book/missing")
            .count(),
        2
    );
    assert_eq!(stats().await, (used.clone(), 2));
    get_as(&app, &source(RUST, "item?item=b1-0"), READER)
        .await
        .expect(StatusCode::OK, "plugin recovers");
    assert_eq!(stats().await, (used, 0));
}

#[derive(Clone)]
struct SpecialState {
    paths: Arc<Mutex<Vec<String>>>,
    entered: Arc<Semaphore>,
    release: Arc<Semaphore>,
    cancelled: Arc<Semaphore>,
}

struct SpecialSite {
    state: SpecialState,
    address: SocketAddr,
    server: JoinHandle<()>,
}

impl SpecialSite {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = SpecialState {
            paths: Arc::default(),
            entered: Arc::new(Semaphore::new(0)),
            release: Arc::new(Semaphore::new(0)),
            cancelled: Arc::new(Semaphore::new(0)),
        };
        let app = Router::new()
            .route("/api/pages/{id}", get(special_pages))
            .route("/img/{id}", get(special_image))
            .route("/search", get(special_search))
            .route("/book/{id}", get(special_detail))
            .route("/slow", get(special_slow))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                |State(state): State<SpecialState>,
                 req: Request<Body>,
                 next: axum::middleware::Next| async move {
                    state
                        .paths
                        .lock()
                        .unwrap()
                        .push(req.uri().path().to_owned());
                    next.run(req).await
                },
            ))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            state,
            address,
            server,
        }
    }

    fn hosts(&self) -> HashMap<String, SocketAddr> {
        ["site.test", "undeclared.test"]
            .into_iter()
            .map(|host| (host.into(), self.address))
            .collect()
    }

    fn count(&self, path: &str) -> usize {
        self.state
            .paths
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| *seen == path)
            .count()
    }

    async fn wait(&self, semaphore: &Semaphore, count: u32, event: &str) {
        timeout(WAIT, semaphore.acquire_many(count))
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {event}"))
            .unwrap()
            .forget();
    }
}

impl Drop for SpecialSite {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn scrambled_png() -> Vec<u8> {
    hex::decode(concat!(
        "89504e470d0a1a0a0000000d49484452000000100000001408020000000b002a20",
        "0000004a49444154789c95d0311180401004c1b3810d6c60636d60031b242be26db",
        "c130a095d356927333ba586c14a29076f4a397852cac19d520e92520eae947270a",
        "6948323a51cccbf5652f001b417eab04edb41070000000049454e44ae426082",
    ))
    .unwrap()
}

async fn special_pages(Path(id): Path<String>) -> Response {
    if id == "parse-error" {
        return "malformed fixture response".into_response();
    }
    let tiles = match id.as_str() {
        "bad-tile" => json!([[16, 0, 0, 0, 1, 1]]),
        "tile-pixels" => json!([[0, 0, 0, 0, 1, 1]]),
        _ => json!([]),
    };
    let plain = json!({"pages": [{"u": format!("/img/{id}"), "t": tiles}]}).to_string();
    let ciphertext =
        cbc::Encryptor::<aes::Aes128>::new(b"fake-aes-key--16".into(), b"fake-aes-iv---16".into())
            .encrypt_padded_vec_mut::<Pkcs7>(plain.as_bytes());
    Json(json!({
        "md5": hex::encode(md5::Md5::digest(&ciphertext)),
        "data": STANDARD.encode(ciphertext),
    }))
    .into_response()
}

fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut header = Vec::from(*b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::from(width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut header, b"IHDR", &ihdr);
    header
}

fn png_chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(data);
    png.extend_from_slice(&(data.len() as u32).to_be_bytes());
    png.extend_from_slice(kind);
    png.extend_from_slice(data);
    png.extend_from_slice(&crc.sum().to_be_bytes());
}

fn cover_png() -> Vec<u8> {
    use std::io::Write;
    let mut png = png_header(640, 320);
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for _ in 0..320 {
        zlib.write_all(&[0; 640 * 3 + 1]).unwrap();
    }
    png_chunk(&mut png, b"IDAT", &zlib.finish().unwrap());
    png_chunk(&mut png, b"IEND", &[]);
    png
}

struct DetectDrop(Arc<Semaphore>);

impl Drop for DetectDrop {
    fn drop(&mut self) {
        self.0.add_permits(1);
    }
}

async fn special_image(
    Path(id): Path<String>,
    State(state): State<SpecialState>,
    headers: HeaderMap,
) -> Response {
    match id.as_str() {
        "html" => (
            [(header::CONTENT_TYPE, "image/png")],
            "<html>synthetic</html>",
        )
            .into_response(),
        "svg" => (
            [(header::CONTENT_TYPE, "image/svg+xml")],
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
            .into_response(),
        "pixels" => png_header(10_001, 10_000).into_response(),
        "tile-pixels" => png_header(6_500, 6_500).into_response(),
        "undeclared" => (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "http://undeclared.test/never")],
        )
            .into_response(),
        "private" => (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "http://127.0.0.1/never")],
        )
            .into_response(),
        "oversize" => {
            let bytes = axum::body::Bytes::from(vec![0; 1024 * 1024]);
            let bodies = std::iter::once(axum::body::Bytes::from(scrambled_png()))
                .chain(std::iter::repeat_n(bytes, 32))
                .map(Ok::<_, std::io::Error>);
            Body::from_stream(futures_util::stream::iter(bodies)).into_response()
        }
        "slow" => {
            let drop_signal = DetectDrop(state.cancelled);
            let stream = futures_util::stream::once(async move {
                state.entered.add_permits(1);
                let _drop_signal = drop_signal;
                std::future::pending::<Result<axum::body::Bytes, std::io::Error>>().await
            });
            (
                [(header::CONTENT_TYPE, "image/png")],
                Body::from_stream(stream),
            )
                .into_response()
        }
        "cover" => ([(header::CONTENT_TYPE, "text/plain")], cover_png()).into_response(),
        "requires-headers"
            if headers
                .get(header::REFERER)
                .is_none_or(|value| value != "http://site.test/") =>
        {
            StatusCode::FORBIDDEN.into_response()
        }
        _ => ([(header::CONTENT_TYPE, "text/plain")], scrambled_png()).into_response(),
    }
}

async fn special_search(
    State(state): State<SpecialState>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    match params.get("q").map(String::as_str) {
        Some("coalesce") => {
            state.entered.add_permits(1);
            state.release.acquire().await.unwrap().forget();
        }
        Some("network-error") => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Some("long-title") => {
            let title = "x".repeat(501);
            return Html(format!(
                r#"<li class="card"><a class="t" href="/book/b1-0">{title}</a></li>"#
            ))
            .into_response();
        }
        _ => {}
    }
    Html(r#"<li class="card"><a class="t" href="/book/b1-0">fixture</a><img class="c" src="/img/cover"></li>"#).into_response()
}

async fn special_detail(Path(id): Path<String>) -> Html<String> {
    Html(format!(
        r#"<h1>{id}</h1><img class="c" src="/img/cover"><p class="sum">fixture</p>"#
    ))
}

async fn special_slow(State(state): State<SpecialState>) -> &'static str {
    state.entered.add_permits(1);
    state.release.acquire().await.unwrap().forget();
    "released"
}

#[tokio::test]
async fn concurrent_identical_requests_call_the_plugin_once() {
    let site = SpecialSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    let uri = source(RUST, "search?q=coalesce&page=1");
    let mut batch = tokio::task::JoinSet::new();
    let ready = Arc::new(tokio::sync::Barrier::new(7));
    for user in [ADMIN, READER, ADMIN, READER, ADMIN, READER] {
        let (app, uri, ready) = (app.clone(), uri.clone(), ready.clone());
        batch.spawn(async move {
            ready.wait().await;
            get_as(&app, &uri, user).await
        });
    }
    ready.wait().await;
    tokio::select! {
        first = batch.join_next() => first.unwrap().unwrap().expect(StatusCode::OK, "in-flight search"),
        _ = site.state.entered.acquire() => {}
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    site.state.release.add_permits(6);
    while let Some(result) = timeout(WAIT, batch.join_next()).await.unwrap() {
        let result = result.unwrap();
        assert_eq!(result.ok_json("coalesced search")["items"][0]["id"], "b1-0");
    }
    assert_eq!(site.count("/search"), 1);
}

#[tokio::test]
async fn search_under_memory_pressure_returns_busy_without_using_the_plugin() {
    let site = SpecialSite::start().await;
    let mut h = Harness::new(true).await;
    h.config.resources.memory_target_mb = 512;
    let state = h.state();
    state.set_memory_pressure_reader(Arc::new(|| Some(512 * 1024 * 1024)));
    let app = build_with_hosts(state, site.hosts());
    install_fixture(&app, RUST).await;
    let uri = source(RUST, "search?q=pressure&page=1");
    let result = timeout(WAIT, get_as(&app, &uri, READER)).await.unwrap();
    result.error(StatusCode::TOO_MANY_REQUESTS, "busy");
    assert_eq!(site.count("/search"), 0);
}

async fn bad_search(query: &str, status: StatusCode, code: &str) {
    let site = FakeSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.test_hosts());
    let (mut manifest, wasm) = fixture(BAD);
    // 64 MiB like the runtime tests, so a huge result runs out of hostcall fuel before memory.
    manifest["limits"] = json!({"callSecs":1, "memoryMb":64});
    install(&app, BAD, "all", manifest, wasm).await;
    let uri = source(BAD, &format!("search?q={}&page=1", encoded(query)));
    get_as(&app, &uri, READER).await.error(status, code);
}

macro_rules! bad_search_cases {
    ($($name:ident: $query:literal, $status:ident, $code:literal;)*) => {$(
        #[tokio::test]
        async fn $name() {
            bad_search($query, StatusCode::$status, $code).await;
        }
    )*};
}

bad_search_cases! {
    denied_maps_to_502: "header Host", BAD_GATEWAY, "denied";
    limit_maps_to_502: "big-body", BAD_GATEWAY, "limit";
    other_maps_to_502: "unknown-fixture-case", BAD_GATEWAY, "other";
    trap_maps_to_502: "trap", BAD_GATEWAY, "trap";
    memory_limit_maps_to_502: "alloc-big", BAD_GATEWAY, "out-of-memory";
    fuel_exhaustion_maps_to_502: "big-return", BAD_GATEWAY, "out-of-fuel";
    timeout_maps_to_504: "sleep", GATEWAY_TIMEOUT, "timeout";
}

#[tokio::test]
async fn network_parse_and_invalid_plugin_results_map_to_502() {
    let site = SpecialSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    for (query, code) in [
        ("network-error", "network"),
        ("long-title", "invalid-result"),
    ] {
        let uri = source(RUST, &format!("search?q={query}&page=1"));
        get_as(&app, &uri, READER)
            .await
            .error(StatusCode::BAD_GATEWAY, code);
    }
    api(
        &app,
        Method::POST,
        &source(RUST, "pages"),
        READER,
        Some(json!({"item":"b1-0", "chapter":"parse-error"})),
    )
    .await
    .error(StatusCode::BAD_GATEWAY, "parse");
}

#[tokio::test]
async fn runtime_contention_maps_to_429_with_retry_after() {
    let site = SpecialSite::start().await;
    let mut h = Harness::new(true).await;
    h.config.plugins.max_concurrent_calls = 1;
    let app = h.app(site.hosts());
    install_fixture(&app, BAD).await;
    let slow = source(
        BAD,
        &format!("search?q={}&page=1", encoded("get http://site.test/slow")),
    );
    let first = tokio::spawn({
        let app = app.clone();
        async move { get_as(&app, &slow, READER).await }
    });
    tokio::select! {
        early = first => {
            early.unwrap().expect(StatusCode::OK, "slow call already ended");
            panic!("upstream did not block");
        }
        _ = site.wait(&site.state.entered, 1, "slow network call") => {}
    }
    let quick = source(BAD, "search?q=ok&page=1");
    let response = timeout(WAIT, get_as(&app, &quick, READER)).await.unwrap();
    site.state.release.add_permits(1);
    response.error(StatusCode::TOO_MANY_REQUESTS, "busy");
}

async fn rejects_image(case: &str) {
    let site = SpecialSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    let session = ordered_pages(&app, RUST, READER, case).await;
    let response = get_as(&app, &image_path(RUST, &session, 1), READER).await;
    response.expect(StatusCode::BAD_GATEWAY, case);
    assert_eq!(site.count("/never"), 0);
    assert!(cache_files(&h.page_cache()).is_empty());
}

macro_rules! rejected_images {
    ($($name:ident: $case:literal;)*) => {$(
        #[tokio::test]
        async fn $name() {
            rejects_image($case).await;
        }
    )*};
}

rejected_images! {
    rejects_html_with_image_content_type: "html";
    rejects_svg: "svg";
    rejects_image_over_32_mib: "oversize";
    rejects_image_over_100_million_pixels: "pixels";
    rejects_tiled_image_over_40_million_pixels: "tile-pixels";
    rejects_tile_outside_image: "bad-tile";
    rejects_redirect_to_undeclared_image_domain: "undeclared";
    rejects_redirect_to_loopback: "private";
}

#[tokio::test]
async fn image_uses_guest_headers_signature_and_private_conditional_response() {
    let site = SpecialSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    let session = ordered_pages(&app, RUST, READER, "requires-headers").await;
    let path = image_path(RUST, &session, 1);
    let result = get_as(&app, &path, READER).await;
    result.expect(StatusCode::OK, "image signature and referer");
    assert_eq!(result.bytes, scrambled_png());
    for (name, value) in [
        ("content-type", "image/png"),
        ("cache-control", "private, max-age=3600"),
        ("x-content-type-options", "nosniff"),
        ("content-disposition", "inline"),
        ("content-security-policy", "default-src 'none'"),
    ] {
        assert_eq!(result.headers[name], value, "{name}");
    }
    let etag = result.headers[header::ETAG].clone();
    let request = signed(Method::GET, &path, READER)
        .header(header::IF_NONE_MATCH, etag.clone())
        .body(Body::empty())
        .unwrap();
    let unchanged = reply(app.clone().oneshot(request).await.unwrap()).await;
    unchanged.expect(StatusCode::NOT_MODIFIED, "conditional image response");
    assert_eq!(unchanged.headers[header::ETAG], etag);
    assert!(unchanged.bytes.is_empty());
    assert_eq!(site.count("/img/requires-headers"), 1);
}

#[tokio::test]
async fn session_is_bound_to_owner_source_and_page_range() {
    let site = FakeSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.test_hosts());
    install_fixture(&app, RUST).await;
    let (mut manifest, wasm) = fixture(RUST);
    manifest["id"] = json!("second-source");
    install(&app, "second-source", "all", manifest, wasm).await;
    let session = ordered_pages(&app, RUST, READER, "c1").await;
    for (id, user, n) in [
        (RUST, ADMIN, 1),
        ("second-source", READER, 1),
        (RUST, READER, 0),
        (RUST, READER, 3),
    ] {
        get_as(&app, &image_path(id, &session, n), user)
            .await
            .expect(StatusCode::NOT_FOUND, "invalid image session or page");
    }
    assert!(site.received().iter().all(|r| !r.path.starts_with("/img/")));
    get_as(&app, &image_path(RUST, &session, 2), READER)
        .await
        .expect(StatusCode::OK, "owner sees page");
}

#[tokio::test]
async fn session_cap_evicts_oldest_for_that_user() {
    let site = SpecialSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    let admin = ordered_pages(&app, RUST, ADMIN, "plain").await;
    let first = ordered_pages(&app, RUST, READER, "plain").await;
    let mut latest = None;
    for n in 1..=8 {
        latest = Some(ordered_pages(&app, RUST, READER, &format!("plain-{n}")).await);
    }
    get_as(&app, &image_path(RUST, &first, 1), READER)
        .await
        .expect(StatusCode::NOT_FOUND, "ninth session evicts oldest");
    for (session, user) in [(admin, ADMIN), (latest.unwrap(), READER)] {
        get_as(&app, &image_path(RUST, &session, 1), user)
            .await
            .expect(StatusCode::OK, "session remains within cap");
    }
}

#[tokio::test]
async fn disconnect_cancels_the_upstream_image_body() {
    use tokio::io::AsyncWriteExt;
    let site = SpecialSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    let session = ordered_pages(&app, RUST, READER, "slow").await;
    let path = image_path(RUST, &session, 1);
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut connection = tokio::net::TcpStream::connect(address).await.unwrap();
    connection
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: {address}\r\nX-API-Key: {}\r\n\r\n",
                key(READER),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    site.wait(&site.state.entered, 1, "upstream image body to begin")
        .await;
    drop(connection);
    site.wait(&site.state.cancelled, 1, "upstream image body cancellation")
        .await;
    server.abort();
    assert!(cache_files(&h.page_cache()).is_empty());
}

#[tokio::test]
async fn cover_uses_cached_browse_or_search_result_then_detail_and_ignores_client_url() {
    let site = SpecialSite::start().await;
    let h = Harness::new(true).await;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    get_as(&app, &source(RUST, "search?q=fixture&page=1"), READER)
        .await
        .expect(StatusCode::OK, "search provides a cover");
    let supplied = encoded("http://undeclared.test/never");
    let found = source(RUST, &format!("cover?item=b1-0&url={supplied}"));
    let normal = source(RUST, "cover?item=b1-0");
    let supplied_reply = get_as(&app, &found, READER).await;
    if supplied_reply.status == StatusCode::BAD_REQUEST {
        assert_eq!(site.count("/img/cover"), 0);
    } else {
        supplied_reply.expect(StatusCode::OK, "ignoring a client-supplied URL");
    }
    let cover = get_as(&app, &normal, READER).await;
    cover.expect(StatusCode::OK, "cover from search cache");
    assert_eq!(cover.headers[header::CONTENT_TYPE], "image/webp");
    let image = probe_image_reader(cover.bytes.as_slice()).unwrap().unwrap();
    assert_eq!(image.image.media_type, "image/webp");
    assert_eq!((image.width, image.height), (Some(320), Some(160)));
    assert_eq!(site.count("/book/b1-0"), 0);
    assert_eq!(site.count("/never"), 0);
    let fallback = get_as(&app, &source(RUST, "cover?item=uncached"), READER).await;
    fallback.expect(StatusCode::OK, "uncached cover falls back to detail");
    assert_eq!(site.count("/book/uncached"), 1);
    assert_eq!(
        site.count("/img/cover"),
        1,
        "same upstream cover uses the disk cache"
    );
}

fn cache_files(dir: &FsPath) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return files;
    };
    for entry in entries {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            files.extend(cache_files(&entry.path()));
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    files
}

#[tokio::test]
async fn disk_cache_enforces_byte_cap_and_uninstall_clears_plugin_files() {
    let site = SpecialSite::start().await;
    let mut h = Harness::new(true).await;
    h.config.plugins.page_cache_max_bytes = scrambled_png().len() as u64 + 8;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    let first = ordered_pages(&app, RUST, READER, "plain-a").await;
    let second = ordered_pages(&app, RUST, READER, "plain-b").await;
    for session in [&first, &second, &second] {
        get_as(&app, &image_path(RUST, session, 1), READER)
            .await
            .expect(StatusCode::OK, "read cached page");
    }
    assert_eq!(site.count("/img/plain-b"), 1);
    let root = h.page_cache();
    let files = cache_files(&root);
    assert!(!files.is_empty());
    let bytes: u64 = files
        .iter()
        .map(|path| fs::metadata(path).unwrap().len())
        .sum();
    assert!(
        bytes <= h.config.plugins.page_cache_max_bytes,
        "cached {bytes} bytes"
    );
    get_as(&app, &image_path(RUST, &first, 1), READER)
        .await
        .expect(StatusCode::OK, "evicted page can be fetched");
    assert_eq!(site.count("/img/plain-a"), 2);
    uninstall(&app, RUST).await;
    assert!(cache_files(&root).is_empty());
}

#[tokio::test]
async fn disk_cache_prunes_expired_pages_at_startup() {
    let site = SpecialSite::start().await;
    let mut h = Harness::new(true).await;
    h.config.plugins.page_cache_days = 1;
    let app = h.app(site.hosts());
    install_fixture(&app, RUST).await;
    let session = ordered_pages(&app, RUST, READER, "plain").await;
    get_as(&app, &image_path(RUST, &session, 1), READER)
        .await
        .expect(StatusCode::OK, "first image read");
    let files = cache_files(&h.page_cache());
    assert!(!files.is_empty());
    let expired = SystemTime::now() - Duration::from_secs(2 * 86_400);
    let times = FileTimes::new().set_accessed(expired).set_modified(expired);
    for file in files {
        File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_times(times)
            .unwrap();
    }
    drop(app);
    let state = h.state();
    komga_server::m8_plugins::startup(&state).await.unwrap();
    assert!(cache_files(&h.page_cache()).is_empty());
    let app = build_with_hosts(state, site.hosts());
    let session = ordered_pages(&app, RUST, READER, "plain").await;
    get_as(&app, &image_path(RUST, &session, 1), READER)
        .await
        .expect(StatusCode::OK, "refresh after startup pruning");
    assert_eq!(site.count("/img/plain"), 2);
}

fn progress(item: &str, chapter: &str, page: u32, pages: u32) -> Value {
    json!({
        "item":item, "itemTitle":"synthetic book", "chapter":chapter,
        "chapterTitle":"synthetic chapter", "page":page, "pages":pages,
    })
}

async fn put_progress(app: &Router, user: &str, body: Value) -> Reply {
    api(
        app,
        Method::PUT,
        &source(RUST, "progress"),
        user,
        Some(body),
    )
    .await
}

async fn progress_counts(pools: &DbPools) -> (i64, i64) {
    sqlx::query_as("SELECT (SELECT count(*) FROM plugin_progress), (SELECT count(*) FROM plugin_chapter_progress)")
        .fetch_one(&pools.reader).await.unwrap()
}

#[tokio::test]
async fn progress_is_per_user_and_records_each_chapter_and_completion() {
    let h = Harness::new(true).await;
    let app = h.app(HashMap::new());
    install_fixture(&app, RUST).await;
    for (user, body) in [
        (READER, progress("book-a", "c1", 19, 20)),
        (READER, progress("book-a", "c1", 20, 20)),
        (READER, progress("book-a", "c2", 2, 10)),
        (ADMIN, progress("book-a", "c1", 1, 20)),
    ] {
        let response = put_progress(&app, user, body).await;
        assert!(
            response.status.is_success(),
            "write progress: {}",
            response.status
        );
    }
    let recent = get_as(&app, &source(RUST, "progress"), READER)
        .await
        .ok_json("recent progress");
    assert_eq!(recent.as_array().unwrap().len(), 1);
    assert_eq!(recent[0]["page"], 2);
    let per_item = source(RUST, "progress?item=book-a");
    let reader = get_as(&app, &per_item, READER)
        .await
        .ok_json("reader progress");
    let chapters = reader["chapters"].as_array().expect("per-chapter progress");
    assert_eq!(chapters.len(), 2);
    assert!(
        chapters
            .iter()
            .any(|entry| entry["chapter"] == "c1" && entry["completed"] == true)
    );
    assert!(
        chapters
            .iter()
            .any(|entry| entry["chapter"] == "c2" && entry["completed"] == false)
    );
    let admin = get_as(&app, &per_item, ADMIN)
        .await
        .ok_json("administrator's own progress");
    assert_eq!(admin["chapters"].as_array().unwrap().len(), 1);
    assert_eq!(admin["chapters"][0]["page"], 1);
    assert_eq!(progress_counts(&h.pools).await, (2, 3));
    let library_records: i64 = sqlx::query_scalar("SELECT count(*) FROM read_progress")
        .fetch_one(&h.pools.reader)
        .await
        .unwrap();
    assert_eq!(library_records, 0);
    let deleted = api(&app, Method::DELETE, &per_item, READER, None).await;
    assert!(
        deleted.status.is_success(),
        "delete progress: {}",
        deleted.status
    );
    assert_eq!(progress_counts(&h.pools).await, (1, 1));
    assert_eq!(
        get_as(&app, &per_item, ADMIN)
            .await
            .ok_json("administrator progress survives"),
        admin
    );
}

#[tokio::test]
async fn progress_validates_limits_and_rejects_hidden_sources() {
    let h = Harness::new(true).await;
    let app = h.app(HashMap::new());
    install_fixture(&app, RUST).await;
    for (page, pages) in [(0, 1), (2, 1), (1, 0), (2001, 2001)] {
        put_progress(&app, READER, progress("a", "c1", page, pages))
            .await
            .expect(StatusCode::BAD_REQUEST, "invalid progress page count");
    }
    put_progress(&app, READER, progress(&"x".repeat(1025), "c1", 1, 1))
        .await
        .expect(StatusCode::BAD_REQUEST, "invalid progress item ID");
    assert_eq!(progress_counts(&h.pools).await, (0, 0));
    change(&app, RUST, json!({"access":"admin"})).await;
    put_progress(&app, READER, progress("a", "c1", 1, 1))
        .await
        .expect(StatusCode::NOT_FOUND, "reader cannot write hidden progress");
    api(
        &app,
        Method::DELETE,
        &source(RUST, "progress?item=a"),
        READER,
        None,
    )
    .await
    .expect(
        StatusCode::NOT_FOUND,
        "reader cannot delete hidden progress",
    );
    assert_eq!(progress_counts(&h.pools).await, (0, 0));
    let boundary = put_progress(&app, ADMIN, progress("a", "c1", 2000, 2000)).await;
    assert!(
        boundary.status.is_success(),
        "valid progress boundary: {}",
        boundary.status
    );
}

#[tokio::test]
async fn progress_caps_evict_oldest_item_and_chapter_and_list_only_fifty() {
    let h = Harness::new(true).await;
    let app = h.app(HashMap::new());
    install_fixture(&app, RUST).await;
    sqlx::raw_sql(
        "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<500)
         INSERT INTO plugin_progress(user_id,plugin_id,item_id,item_title,chapter_id,chapter_title,page,pages,updated_at)
         SELECT 'reader','fake-rust','old-'||n,'title','c1','chapter',1,2,
                strftime('%Y-%m-%dT%H:%M:%fZ','2020-01-01','+'||n||' seconds') FROM seq;
         WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<5000)
         INSERT INTO plugin_chapter_progress(user_id,plugin_id,item_id,chapter_id,page,pages,completed,updated_at)
         SELECT 'reader','fake-rust','new','c'||n,1,2,0,
                strftime('%Y-%m-%dT%H:%M:%fZ','2020-01-01','+'||n||' seconds') FROM seq;",
    ).execute(&h.pools.writer).await.unwrap();
    let write = put_progress(&app, READER, progress("new", "c5001", 1, 2)).await;
    assert!(
        write.status.is_success(),
        "write above progress cap: {}",
        write.status
    );
    assert_eq!(progress_counts(&h.pools).await, (500, 5000));
    let stale: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM plugin_progress WHERE item_id='old-1'),
                (SELECT count(*) FROM plugin_chapter_progress WHERE chapter_id='c1')",
    )
    .fetch_one(&h.pools.reader)
    .await
    .unwrap();
    assert_eq!(stale, (0, 0));
    let recent = get_as(&app, &source(RUST, "progress"), READER)
        .await
        .ok_json("recent progress limit");
    assert_eq!(recent.as_array().unwrap().len(), 50);
    assert_eq!(recent[0]["item"], "new");
}

#[tokio::test]
async fn removing_user_and_uninstalling_source_remove_their_progress() {
    let h = Harness::new(true).await;
    let app = h.app(HashMap::new());
    install_fixture(&app, RUST).await;
    for user in [ADMIN, READER] {
        let write = put_progress(&app, user, progress("a", "c1", 1, 1)).await;
        assert!(write.status.is_success(), "seed progress: {}", write.status);
    }
    AuthRepo::new(h.pools.clone())
        .delete_user(READER)
        .await
        .unwrap();
    assert_eq!(progress_counts(&h.pools).await, (1, 1));
    uninstall(&app, RUST).await;
    assert_eq!(progress_counts(&h.pools).await, (0, 0));
}

#[tokio::test]
async fn migration_0040_preserves_0039_data_and_cascades_by_both_parents() {
    static MIGRATIONS: Migrator = sqlx::migrate!("../db/migrations");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("existing.sqlite");
    let mut old = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    old.ensure_migrations_table().await.unwrap();
    for migration in MIGRATIONS
        .iter()
        .filter(|migration| migration.version <= 39)
    {
        old.apply(migration).await.unwrap();
    }
    sqlx::raw_sql(
        "INSERT INTO user(id,email,password_hash) VALUES ('u1','u1@example.test','fixture'),('u2','u2@example.test','fixture');
         INSERT INTO plugin(id,kind,manifest,version,granted) VALUES ('p','source','{}','0.1.0','{}');
         INSERT INTO plugin_data VALUES ('p','storage','keep',X'01');"
    ).execute(&mut old).await.unwrap();
    old.close().await.unwrap();

    let pools = DbPools::connect(&DatabaseConfig {
        path,
        ..Default::default()
    })
    .await
    .unwrap();
    let version: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert!(version >= 40, "{version}");
    let previous: Vec<u8> = sqlx::query_scalar("SELECT value FROM plugin_data WHERE key='keep'")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert_eq!(previous, [1]);
    assert_eq!(progress_counts(&pools).await, (0, 0));
    sqlx::raw_sql(
        "INSERT INTO plugin_progress(user_id,plugin_id,item_id,item_title,chapter_id,chapter_title,page,pages)
         VALUES ('u1','p','a','title','c','chapter',1,2),('u2','p','a','title','c','chapter',2,2);
         INSERT INTO plugin_chapter_progress(user_id,plugin_id,item_id,chapter_id,page,pages,completed)
         VALUES ('u1','p','a','c',1,2,0),('u2','p','a','c',2,2,1);
         DELETE FROM user WHERE id='u1';"
    ).execute(&pools.writer).await.unwrap();
    assert_eq!(progress_counts(&pools).await, (1, 1));
    sqlx::query("DELETE FROM plugin WHERE id='p'")
        .execute(&pools.writer)
        .await
        .unwrap();
    assert_eq!(progress_counts(&pools).await, (0, 0));
    pools.close().await;
}
