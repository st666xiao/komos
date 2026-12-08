use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use komga_core::{AppConfig, Role};
use komga_db::{AuthRepo, DbPools};
use komga_server::{AppState, auth::sha512_hex, build_app_router, m5_ext, m8_plugins};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle, time};
use tower::ServiceExt;

const PLUGINS: &str = "/api/rr/v1/admin/plugins";
const PLUGIN: &str = "/api/rr/v1/admin/plugins/fake-service";
const SCRAPER: &str = "/api/rr/v1/admin/plugins/scraper";
const SERVICE: &str = "/api/rr/v1/plugins/fake-service/service";
const ADMIN: &str = "m8-service-admin-fixture";
const READER: &str = "m8-service-reader-fixture";
const RESTRICTED: &str = "m8-service-restricted-fixture";
const REQUEST_LIMIT: usize = 2 * 1024 * 1024;
const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;

struct Call {
    method: Method,
    target: String,
    headers: HeaderMap,
    body: Bytes,
}

#[derive(Default)]
struct FakeState {
    calls: Mutex<Vec<Call>>,
    unhealthy: AtomicBool,
    active: AtomicUsize,
    peak: AtomicUsize,
}

struct FakeService {
    origin: String,
    state: Arc<FakeState>,
    task: JoinHandle<()>,
}

impl FakeService {
    async fn start() -> Self {
        let state = Arc::new(FakeState::default());
        let app = Router::new()
            .fallback(fake_response)
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            origin,
            state,
            task,
        }
    }

    fn count(&self, path: &str) -> usize {
        self.state
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.target.split('?').next() == Some(path))
            .count()
    }

    fn assert_no_calls(&self) {
        assert!(self.state.calls.lock().unwrap().is_empty());
    }
}

impl Drop for FakeService {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fake_response(State(state): State<Arc<FakeState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let target = parts.uri.path_and_query().unwrap().as_str().to_owned();
    let body = to_bytes(body, REQUEST_LIMIT + 1).await.unwrap();
    state.calls.lock().unwrap().push(Call {
        method: parts.method,
        target,
        headers: parts.headers,
        body,
    });

    let mut reply = match parts.uri.path() {
        "/health" if state.unhealthy.load(Relaxed) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status":"unavailable"})),
        )
            .into_response(),
        "/health" => Json(json!({"status":"ok"})).into_response(),
        "/api/display-titles" => {
            Json(json!({"version":"fixture","books":{},"series":{}})).into_response()
        }
        "/api/ratings" | "/api/motion" => Json(json!({})).into_response(),
        "/large-request" => Json(json!({"accepted":true})).into_response(),
        "/max-response" | "/oversize-response" => {
            let size = RESPONSE_LIMIT + usize::from(parts.uri.path() == "/oversize-response");
            (
                [(header::CONTENT_TYPE, "application/json")],
                format!("\"{}\"", "x".repeat(size - 2)),
            )
                .into_response()
        }
        "/slow" => {
            time::sleep(Duration::from_secs(30)).await;
            Json(json!({"late":true})).into_response()
        }
        "/bounded" => {
            let active = state.active.fetch_add(1, Relaxed) + 1;
            state.peak.fetch_max(active, Relaxed);
            time::sleep(Duration::from_millis(250)).await;
            state.active.fetch_sub(1, Relaxed);
            Json(json!({"ok":true})).into_response()
        }
        "/redirect" => (StatusCode::FOUND, [(header::LOCATION, "/landing")]).into_response(),
        "/html" => ([(header::CONTENT_TYPE, "text/html")], "<p>fixture</p>").into_response(),
        "/image/jpeg" => image("image/jpeg"),
        "/image/png" => image("image/png"),
        "/image/webp" => image("image/webp"),
        "/image/gif" => image("image/gif"),
        "/image/svg" => image("image/svg+xml"),
        _ => (StatusCode::CREATED, Json(json!({"fixture":true}))).into_response(),
    };
    reply.headers_mut().insert(
        header::SET_COOKIE,
        "upstream-fixture=ignored; Path=/".parse().unwrap(),
    );
    reply
}

fn image(content_type: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type)], [1_u8, 2, 3]).into_response()
}

struct Harness {
    _dir: tempfile::TempDir,
    config: AppConfig,
    pools: DbPools,
}

impl Harness {
    async fn new(enabled: bool, scraper: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        config.database.path = dir.path().join("fixture.sqlite");
        config.storage.data_dir = dir.path().join("data");
        config.storage.cache_dir = dir.path().join("cache");
        config.server.web_dist_dir = dir.path().join("web");
        config.ext.base_url = scraper.map(str::to_owned);
        config.ext.sync_interval_secs = 3600;
        config.plugins.enabled = enabled;
        let pools = DbPools::connect(&config.database).await.unwrap();
        let auth = AuthRepo::new(pools.clone());
        for (id, role, key) in [
            ("admin", Role::Admin, ADMIN),
            ("reader", Role::PageStreaming, READER),
            ("restricted", Role::PageStreaming, RESTRICTED),
        ] {
            auth.create_user(id, &format!("{id}@example.test"), "unused", &[role], true)
                .await
                .unwrap();
            auth.insert_api_key(id, id, &sha512_hex(key), "m8-service")
                .await
                .unwrap();
        }
        sqlx::query(
            "UPDATE user SET age_restriction=16,age_restriction_allow_only=1 WHERE id='restricted'",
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

    async fn seed_service(&self, fake: &FakeService, access: &str, adult: bool) {
        let manifest = manifest("fake-service", adult).to_string();
        sqlx::query(
            "INSERT INTO plugin(id,kind,version,manifest,granted,access,origin)
                     VALUES ('fake-service','service','1.0.0',?,?,?,?)",
        )
        .bind(&manifest)
        .bind(&manifest)
        .bind(access)
        .bind(&fake.origin)
        .execute(&self.pools.writer)
        .await
        .unwrap();
    }
}

fn manifest(id: &str, adult: bool) -> Value {
    let mut routes = json!([
        {"method":"GET", "path":"/items/{id}", "access":"user"},
        {"method":"POST", "path":"/items/{id}", "access":"user"},
        {"method":"POST", "path":"/large-request", "access":"user"},
        {"method":"GET", "path":"/admin", "access":"admin"}
    ]);
    for path in [
        "/max-response",
        "/oversize-response",
        "/slow",
        "/bounded",
        "/redirect",
        "/html",
        "/image/{format}",
    ] {
        routes
            .as_array_mut()
            .unwrap()
            .push(json!({"method":"GET","path":path,"access":"user"}));
    }
    json!({
        "schema":1, "id":id, "name":"Fixture service", "version":"1.0.0",
        "description":"Local fixture", "author":"Tests", "license":"MIT",
        "kind":"service", "adult":adult, "service":{"routes":routes},
    })
}

async fn send(app: &Router, method: &str, path: &str, key: Option<&str>) -> Response {
    request(app, method, path, key, &[], Body::empty()).await
}

async fn request(
    app: &Router,
    method: &str,
    path: &str,
    key: Option<&str>,
    headers: &[(&str, &str)],
    body: Body,
) -> Response {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "komga.test");
    if let Some(key) = key {
        builder = builder.header("x-api-key", key);
    }
    for &(name, value) in headers {
        builder = builder.header(name, value);
    }
    app.clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

async fn patch(app: &Router, path: &str, key: &str, body: Value) -> Response {
    request(
        app,
        "PATCH",
        path,
        Some(key),
        &[("content-type", "application/json")],
        Body::from(body.to_string()),
    )
    .await
}

async fn install(app: &Router, manifest: Value) -> Response {
    let form = format!(
        "--m8-service\r\nContent-Disposition: form-data; name=\"manifest\"\r\n\r\n{manifest}\r\n\
         --m8-service\r\nContent-Disposition: form-data; name=\"consent\"\r\n\r\ntrue\r\n--m8-service--\r\n"
    );
    request(
        app,
        "POST",
        PLUGINS,
        Some(ADMIN),
        &[("content-type", "multipart/form-data; boundary=m8-service")],
        Body::from(form),
    )
    .await
}

async fn json_body(reply: Response) -> Value {
    serde_json::from_slice(&to_bytes(reply.into_body(), RESPONSE_LIMIT).await.unwrap()).unwrap()
}

async fn proxied(app: &Router, method: &str, path: &str, key: &str) -> Response {
    send(app, method, &format!("{SERVICE}{path}"), Some(key)).await
}

async fn configured(fake: &FakeService) -> (Harness, Router) {
    let fixture = Harness::new(true, None).await;
    fixture.seed_service(fake, "all", false).await;
    let app = build_app_router(fixture.state());
    (fixture, app)
}

#[tokio::test]
async fn installs_a_service_from_a_manifest_without_wasm() {
    let fixture = Harness::new(true, None).await;
    let app = build_app_router(fixture.state());
    let reply = install(&app, manifest("fake-service", false)).await;
    assert_eq!(reply.status(), StatusCode::OK);
    let installed = json_body(reply).await;
    assert_eq!(installed["id"], "fake-service");
    assert_eq!(installed["kind"], "service");
    assert!(
        !fixture
            .config
            .storage
            .data_dir
            .join("plugins/fake-service/1.0.0/plugin.wasm")
            .exists()
    );
}

#[tokio::test]
async fn rejects_a_manifest_origin_and_the_reserved_scraper_id() {
    let fixture = Harness::new(true, None).await;
    let app = build_app_router(fixture.state());
    let mut with_origin = manifest("fake-service", false);
    with_origin["origin"] = json!("http://127.0.0.1:1");
    assert_eq!(
        install(&app, with_origin).await.status(),
        StatusCode::BAD_REQUEST
    );
    let reserved = install(&app, manifest("scraper", false)).await;
    assert!(
        reserved.status().is_client_error(),
        "reserved id returned {}",
        reserved.status()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin")
        .fetch_one(&fixture.pools.reader)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn only_admin_can_set_a_fixed_http_origin_and_it_survives_restart() {
    let old = FakeService::start().await;
    let new = FakeService::start().await;
    let (fixture, app) = configured(&old).await;
    let change = json!({"origin":new.origin});
    assert_eq!(
        patch(&app, PLUGIN, READER, change.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        patch(&app, PLUGIN, ADMIN, change).await.status(),
        StatusCode::OK
    );
    for invalid in [
        "https://127.0.0.1:1",
        "http://fixture@127.0.0.1:1",
        "http://127.0.0.1:1/path",
        "http://127.0.0.1:1/?fixture=1",
        "http://127.0.0.1:1/#fixture",
    ] {
        let status = patch(&app, PLUGIN, ADMIN, json!({"origin":invalid}))
            .await
            .status();
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    drop(app);
    let state = reopen(&fixture).await;
    let app = build_app_router(state);
    assert_eq!(
        proxied(&app, "GET", "/items/one", READER).await.status(),
        StatusCode::CREATED
    );
    old.assert_no_calls();
    assert_eq!(new.count("/items/one"), 1);
}

#[tokio::test]
async fn forwards_raw_target_body_and_only_allowed_headers() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    let reply = request(
        &app,
        "POST",
        &format!("{SERVICE}/items/%61Bc?tag=%2f&tag=two+words"),
        Some(READER),
        &[
            ("origin", "http://komga.test"),
            ("content-type", "application/octet-stream"),
            ("cookie", "local-fixture=ignored"),
            ("authorization", "Bearer synthetic"),
            ("x-rr-user", "untrusted-user"),
            ("x-rr-admin", "true"),
            ("x-fixture-extra", "ignored"),
        ],
        Body::from(&b"\0sample\xff"[..]),
    )
    .await;
    assert_eq!(reply.status(), StatusCode::CREATED);
    assert_eq!(reply.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(reply.headers()["x-content-type-options"], "nosniff");
    assert_eq!(reply.headers()[header::CACHE_CONTROL], "private, no-store");
    assert!(!reply.headers().contains_key(header::SET_COOKIE));
    assert_eq!(json_body(reply).await, json!({"fixture":true}));

    let calls = fake.state.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.method, Method::POST);
    assert_eq!(call.target, "/items/%61Bc?tag=%2f&tag=two+words");
    assert_eq!(&call.body[..], b"\0sample\xff");
    assert_eq!(
        call.headers[header::CONTENT_TYPE],
        "application/octet-stream"
    );
    assert_eq!(call.headers.get_all("x-rr-user").iter().count(), 1);
    assert_eq!(call.headers.get_all("x-rr-admin").iter().count(), 1);
    assert_eq!(call.headers["x-rr-user"], "reader");
    assert_eq!(call.headers["x-rr-admin"], "false");
    for name in [
        "cookie",
        "authorization",
        "x-api-key",
        "x-fixture-extra",
        "origin",
    ] {
        assert!(
            !call.headers.contains_key(name),
            "unexpected forwarded header {name}"
        );
    }
}

#[tokio::test]
async fn rejects_unsafe_raw_paths_undeclared_methods_and_routes() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    for (method, path) in [
        ("GET", "/items/%2f"),
        ("GET", "/items/%5c"),
        ("GET", "/items/%2e%2e"),
        ("GET", "/items/%252f"),
        ("GET", "/%69tems/one"),
        ("GET", "/not-declared"),
        ("PUT", "/items/one"),
        ("HEAD", "/items/one"),
    ] {
        let reply = proxied(&app, method, path, ADMIN).await;
        assert!(
            reply.status().is_client_error(),
            "{method} {path} returned {}",
            reply.status()
        );
    }
    fake.assert_no_calls();
}

#[tokio::test]
async fn requires_authentication_and_admin_access_per_route() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    assert_eq!(
        send(&app, "GET", &format!("{SERVICE}/items/one"), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let reader = proxied(&app, "GET", "/admin", READER).await.status();
    assert!(
        matches!(reader, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
        "reader returned {reader}"
    );
    fake.assert_no_calls();
    assert_eq!(
        proxied(&app, "GET", "/admin", ADMIN).await.status(),
        StatusCode::CREATED
    );
    let calls = fake.state.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].headers["x-rr-user"], "admin");
    assert_eq!(calls[0].headers["x-rr-admin"], "true");
}

#[tokio::test]
async fn applies_plugin_visibility_and_enablement_to_user_routes() {
    let fake = FakeService::start().await;
    let fixture = Harness::new(true, None).await;
    fixture.seed_service(&fake, "admin", true).await;
    let app = build_app_router(fixture.state());
    let reader = proxied(&app, "GET", "/items/one", READER).await.status();
    assert!(
        matches!(reader, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
        "reader returned {reader}"
    );
    assert_eq!(
        patch(&app, PLUGIN, ADMIN, json!({"access":"all"}))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        proxied(&app, "GET", "/items/one", RESTRICTED)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    fake.assert_no_calls();
    assert_eq!(
        proxied(&app, "GET", "/items/one", READER).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        patch(&app, PLUGIN, ADMIN, json!({"enabled":false}))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(
        proxied(&app, "GET", "/items/one", ADMIN)
            .await
            .status()
            .is_client_error()
    );
    assert_eq!(fake.count("/items/one"), 1);
}

#[tokio::test]
async fn rejects_cross_origin_writes_before_forwarding() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    let reply = request(
        &app,
        "POST",
        &format!("{SERVICE}/items/one"),
        Some(READER),
        &[("origin", "http://other.test")],
        Body::empty(),
    )
    .await;
    assert_eq!(reply.status(), StatusCode::FORBIDDEN);
    fake.assert_no_calls();
}

#[tokio::test]
async fn request_bodies_are_capped_at_two_mib() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    for (size, status) in [
        (REQUEST_LIMIT + 1, StatusCode::PAYLOAD_TOO_LARGE),
        (REQUEST_LIMIT, StatusCode::OK),
    ] {
        let reply = request(
            &app,
            "POST",
            &format!("{SERVICE}/large-request"),
            Some(READER),
            &[("origin", "http://komga.test")],
            Body::from(vec![b'x'; size]),
        )
        .await;
        assert_eq!(reply.status(), status, "body size {size}");
    }
    let calls = fake.state.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].body.len(), REQUEST_LIMIT);
}

#[tokio::test]
async fn response_bodies_are_capped_at_eight_mib() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    let large = proxied(&app, "GET", "/oversize-response", READER).await;
    assert_eq!(large.status(), StatusCode::BAD_GATEWAY);
    let max = proxied(&app, "GET", "/max-response", READER).await;
    assert_eq!(max.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(max.into_body(), RESPONSE_LIMIT)
            .await
            .unwrap()
            .len(),
        RESPONSE_LIMIT
    );
    assert_eq!(fake.count("/oversize-response"), 1);
    assert_eq!(fake.count("/max-response"), 1);
}

#[tokio::test]
async fn times_out_a_slow_upstream_after_fifteen_seconds() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    let started = Instant::now();
    let reply = time::timeout(
        Duration::from_secs(20),
        proxied(&app, "GET", "/slow", ADMIN),
    )
    .await
    .expect("service did not enforce its timeout");
    assert_eq!(reply.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(started.elapsed() >= Duration::from_secs(14));
    assert_eq!(fake.count("/slow"), 1);
}

#[tokio::test]
async fn keeps_upstream_concurrency_at_four() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    let mut requests = tokio::task::JoinSet::new();
    for _ in 0..6 {
        let app = app.clone();
        requests.spawn(async move { proxied(&app, "GET", "/bounded", ADMIN).await.status() });
    }
    let mut succeeded = 0;
    while let Some(result) = requests.join_next().await {
        let status = result.unwrap();
        assert!(
            matches!(
                status,
                StatusCode::OK | StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            ),
            "service returned {status}"
        );
        succeeded += usize::from(status == StatusCode::OK);
    }
    assert!(succeeded >= 4);
    assert_eq!(fake.state.peak.load(Relaxed), 4);
}

#[tokio::test]
async fn only_json_and_allowed_image_types_are_returned() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    for path in ["/html", "/image/svg"] {
        assert_eq!(
            proxied(&app, "GET", path, ADMIN).await.status(),
            StatusCode::BAD_GATEWAY
        );
    }
    for format in ["jpeg", "png", "webp", "gif"] {
        let reply = proxied(&app, "GET", &format!("/image/{format}"), ADMIN).await;
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(
            reply.headers()[header::CONTENT_TYPE].to_str().unwrap(),
            format!("image/{format}")
        );
        assert_eq!(reply.headers()["x-content-type-options"], "nosniff");
        assert_eq!(reply.headers()[header::CACHE_CONTROL], "private, no-store");
        assert!(!reply.headers().contains_key(header::SET_COOKIE));
        assert_eq!(
            &to_bytes(reply.into_body(), 3).await.unwrap()[..],
            &[1, 2, 3]
        );
    }
}

#[tokio::test]
async fn rejects_redirects_without_visiting_the_destination() {
    let fake = FakeService::start().await;
    let (_fixture, app) = configured(&fake).await;
    let reply = proxied(&app, "GET", "/redirect", ADMIN).await;
    assert_eq!(reply.status(), StatusCode::BAD_GATEWAY);
    assert!(!reply.headers().contains_key(header::LOCATION));
    assert_eq!(fake.count("/redirect"), 1);
    assert_eq!(fake.count("/landing"), 0);
}

async fn reopen(fixture: &Harness) -> AppState {
    let pools = DbPools::connect(&fixture.config.database).await.unwrap();
    let state = AppState::new(fixture.config.clone(), pools);
    m8_plugins::startup(&state).await.unwrap();
    state
}

async fn list(app: &Router) -> Vec<Value> {
    let reply = send(app, "GET", PLUGINS, Some(ADMIN)).await;
    assert_eq!(reply.status(), StatusCode::OK);
    json_body(reply).await["installed"]
        .as_array()
        .unwrap()
        .clone()
}

async fn scraper(app: &Router) -> Value {
    list(app)
        .await
        .into_iter()
        .find(|row| row["id"] == "scraper")
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn scraper_is_listed_only_when_configured_and_health_is_cached_on_demand() {
    let absent = Harness::new(true, None).await;
    assert!(list(&build_app_router(absent.state())).await.is_empty());
    let fake = FakeService::start().await;
    let fixture = Harness::new(true, Some(&fake.origin)).await;
    let app = build_app_router(reopen(&fixture).await);
    assert_eq!(fake.count("/health"), 0);
    let row = scraper(&app).await;
    assert_eq!(row["builtin"], true);
    assert_eq!(row["name"], "采集器");
    assert_eq!(row["kind"], "service");
    assert_eq!(row["enabled"], true);
    assert_eq!(row["status"], "ok");
    assert_eq!(fake.count("/health"), 1);
    fake.state.unhealthy.store(true, Relaxed);
    assert_eq!(scraper(&app).await["status"], "ok");
    assert_eq!(fake.count("/health"), 1);
    time::sleep(Duration::from_secs(31)).await;
    assert_eq!(fake.count("/health"), 1);
    assert_ne!(scraper(&app).await["status"], "ok");
    assert_eq!(fake.count("/health"), 2);
}

#[tokio::test]
async fn builtin_scraper_cannot_be_removed_upgraded_or_repointed() {
    let fake = FakeService::start().await;
    let fixture = Harness::new(true, Some(&fake.origin)).await;
    let app = build_app_router(reopen(&fixture).await);
    assert_eq!(scraper(&app).await["builtin"], true);
    let removed = send(&app, "DELETE", SCRAPER, Some(ADMIN)).await;
    assert!(removed.status().is_client_error());
    let upgraded = request(
        &app,
        "POST",
        &format!("{SCRAPER}/upgrade"),
        Some(ADMIN),
        &[("content-type", "application/json")],
        Body::from(r#"{"version":"2.0.0","consent":true}"#),
    )
    .await;
    assert!(upgraded.status().is_client_error());
    let repointed = patch(&app, SCRAPER, ADMIN, json!({"origin":"http://127.0.0.1:1"})).await;
    assert!(repointed.status().is_client_error());
    assert_eq!(scraper(&app).await["builtin"], true);
    assert_eq!(
        send(&app, "GET", "/api/ext/health", Some(READER))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn scraper_disable_survives_restart_and_reenable_recovers_routes_and_sync() {
    let fake = FakeService::start().await;
    let fixture = Harness::new(true, Some(&fake.origin)).await;
    let state = reopen(&fixture).await;
    let app = build_app_router(state.clone());
    let (stop, shutdown) = watch::channel(false);
    let running = tokio::spawn(m5_ext::run(state.clone(), shutdown));
    wait_for_calls(&fake, "/api/ratings", 1).await;

    assert_eq!(
        patch(&app, SCRAPER, READER, json!({"enabled":false}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        patch(&app, SCRAPER, ADMIN, json!({"enabled":false}))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(scraper(&app).await["enabled"], false);

    let absent = Harness::new(true, None).await;
    let absent_app = build_app_router(absent.state());
    for path in ["/api/ext/health", "/api/ext/ratings"] {
        let disabled = send(&app, "GET", path, Some(READER)).await;
        let missing = send(&absent_app, "GET", path, Some(READER)).await;
        assert_eq!(disabled.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(disabled.status(), missing.status());
        assert_eq!(json_body(disabled).await, json_body(missing).await);
    }

    let synced = fake.count("/api/ratings");
    state.notify_ext_sync();
    time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fake.count("/api/ratings"), synced);
    stop.send(true).unwrap();
    running.await.unwrap();

    drop(app);
    drop(state);
    let restarted = reopen(&fixture).await;
    let app = build_app_router(restarted.clone());
    assert_eq!(scraper(&app).await["enabled"], false);
    assert_eq!(
        send(&app, "GET", "/api/ext/health", Some(READER))
            .await
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let mut legacy_config = fixture.config.clone();
    legacy_config.plugins.enabled = false;
    let legacy = build_app_router(AppState::new(legacy_config, restarted.pools.clone()));
    assert_eq!(
        send(&legacy, "GET", "/api/ext/health", Some(READER))
            .await
            .status(),
        StatusCode::OK
    );
    let (stop, shutdown) = watch::channel(false);
    let running = tokio::spawn(m5_ext::run(restarted.clone(), shutdown));
    time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fake.count("/api/ratings"), synced);

    assert_eq!(
        patch(&app, SCRAPER, ADMIN, json!({"enabled":true}))
            .await
            .status(),
        StatusCode::OK
    );
    let health = send(&app, "GET", "/api/ext/health", Some(READER)).await;
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(json_body(health).await, json!({"status":"ok"}));
    restarted.notify_ext_sync();
    wait_for_calls(&fake, "/api/ratings", synced + 1).await;
    stop.send(true).unwrap();
    running.await.unwrap();
}

async fn wait_for_calls(fake: &FakeService, path: &str, count: usize) {
    time::timeout(Duration::from_secs(5), async {
        while fake.count(path) < count {
            time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("fake service did not receive the expected request");
}

#[tokio::test]
async fn plugin_switch_off_preserves_the_existing_scraper() {
    let fake = FakeService::start().await;
    let fixture = Harness::new(false, Some(&fake.origin)).await;
    let state = reopen(&fixture).await;
    let app = build_app_router(state.clone());
    assert_eq!(
        send(&app, "GET", PLUGINS, Some(ADMIN)).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        proxied(&app, "GET", "/items/one", ADMIN).await.status(),
        StatusCode::NOT_FOUND
    );
    let health = send(&app, "GET", "/api/ext/health", Some(READER)).await;
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(json_body(health).await, json!({"status":"ok"}));
    assert!(!fixture.config.storage.data_dir.join("plugins").exists());

    let (stop, shutdown) = watch::channel(false);
    let running = tokio::spawn(m5_ext::run(state, shutdown));
    wait_for_calls(&fake, "/api/ratings", 1).await;
    stop.send(true).unwrap();
    running.await.unwrap();
}
