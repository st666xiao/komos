#[path = "../../plugin/tests/support/fake_site.rs"]
#[allow(dead_code)]
mod fake_site;
#[path = "support/m8_repo.rs"]
mod m8_repo;

use axum::{Extension, Router, body::Body, http::Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use fake_site::FakeSite;
use http_body_util::BodyExt;
use komga_core::{AppConfig, DatabaseConfig, Role};
use komga_db::{AuthRepo, DbPools};
use komga_plugin::{
    Area, CallError, Compiler, DataError, PluginData, Runtime, RuntimeOptions, SourceError,
};
use komga_server::auth::sha512_hex;
use komga_server::m8_plugins::{PluginDataStore, PluginTestOptions};
use komga_server::{AppState, build_app_router};
use m8_repo::{OTHER_URL, Repo, URL};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use sqlx::migrate::{Migrate, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tower::ServiceExt;

const PLUGINS: &str = "/api/rr/v1/admin/plugins";
const REPOS: &str = "/api/rr/v1/admin/plugin-repos";
const SETTINGS: &str = "/api/rr/v1/admin/startup-settings";
const CHECK: &str = "/api/rr/v1/admin/plugins/check";
const PLUGIN: &str = "/api/rr/v1/admin/plugins/fake-rust";
const UPGRADE: &str = "/api/rr/v1/admin/plugins/fake-rust/upgrade";
const TEST: &str = "/api/rr/v1/admin/plugins/fake-rust/test";
const ADMIN_KEY: &str = "synthetic-m8-admin-key";
const READER_KEY: &str = "synthetic-m8-reader-key";
const MANIFEST: &str = include_str!("../../../plugins/fixtures/fake-rust.json");
const WASM: &[u8] = include_bytes!("../../../plugins/fixtures/fake-rust.wasm");
const TS_MANIFEST: &str = include_str!("../../../plugins/fixtures/fake-ts.json");
const TS_WASM: &[u8] = include_bytes!("../../../plugins/fixtures/fake-ts.wasm");
const BAD_MANIFEST: &str = include_str!("../../../plugins/fixtures/bad.json");
const BAD_WASM: &[u8] = include_bytes!("../../../plugins/fixtures/bad.wasm");
const MULTIPART_LIMIT: usize = 8 * 1024 * 1024 + 256 * 1024;
const STORE_KEY: [u8; 32] = [32; 32];
const CHILD: &str = env!("CARGO_BIN_EXE_komga-server");

const ROUTES: [(&str, &str); 12] = [
    ("GET", PLUGINS),
    ("POST", PLUGINS),
    ("POST", CHECK),
    ("GET", PLUGIN),
    ("PATCH", PLUGIN),
    ("DELETE", PLUGIN),
    ("POST", UPGRADE),
    ("POST", TEST),
    ("GET", REPOS),
    ("POST", REPOS),
    ("POST", "/api/rr/v1/admin/plugin-repos/sample/refresh"),
    ("DELETE", "/api/rr/v1/admin/plugin-repos/sample"),
];

struct Payload {
    content_type: &'static str,
    bytes: Vec<u8>,
}

fn body(value: Value) -> Payload {
    Payload {
        content_type: "application/json",
        bytes: value.to_string().into_bytes(),
    }
}

fn upload(manifest: &str, wasm: &[u8], fields: &[(&str, &str)]) -> Payload {
    let boundary = "m8-synthetic-parts";
    let mut bytes = Vec::new();
    for (name, filename, content) in [
        ("manifest", "plugin.json", manifest.as_bytes()),
        ("wasm", "plugin.wasm", wasm),
    ] {
        bytes.extend_from_slice(format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n\r\n"
        ).as_bytes());
        bytes.extend_from_slice(content);
        bytes.extend_from_slice(b"\r\n");
    }
    for (name, value) in fields {
        bytes.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    bytes.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Payload {
        content_type: "multipart/form-data; boundary=m8-synthetic-parts",
        bytes,
    }
}

struct Reply {
    status: u16,
    bytes: Vec<u8>,
}

impl Reply {
    fn empty_or_json(self) -> Value {
        if self.bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&self.bytes).unwrap()
        }
    }

    fn ok(self) -> Value {
        assert!(
            (200..300).contains(&self.status),
            "expected success, got {}: {}",
            self.status,
            String::from_utf8_lossy(&self.bytes)
        );
        self.empty_or_json()
    }

    fn error(self, status: Option<u16>) -> Value {
        if let Some(status) = status {
            assert_eq!(
                self.status,
                status,
                "{}",
                String::from_utf8_lossy(&self.bytes)
            );
        } else {
            assert!(
                (400..500).contains(&self.status),
                "expected client error, got {}",
                self.status
            );
        }
        let actual = self.status;
        let result = self.empty_or_json();
        assert_eq!(result["status"], actual);
        assert!(result["error"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(result["message"].as_str().is_some_and(|s| !s.is_empty()));
        let code = result["code"].as_str().unwrap_or("");
        assert!(
            !code.is_empty()
                && code.split('-').all(|part| !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
        );
        result
    }
}

struct Harness {
    dir: TempDir,
    config: AppConfig,
    pools: DbPools,
}

impl Harness {
    async fn new(enabled: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = AppConfig::default();
        config.plugins.enabled = enabled;
        config.database.path = dir.path().join("fixture.sqlite");
        config.storage.data_dir = dir.path().join("data");
        config.storage.cache_dir = dir.path().join("cache");
        config.server.web_dist_dir = dir.path().join("web");
        let pools = DbPools::connect(&config.database).await.unwrap();
        let auth = AuthRepo::new(pools.clone());
        for (id, roles, key) in [
            ("admin", &[Role::Admin][..], ADMIN_KEY),
            ("reader", &[Role::PageStreaming][..], READER_KEY),
        ] {
            auth.create_user(id, &format!("{id}@example.test"), "unused", roles, true)
                .await
                .unwrap();
            auth.insert_api_key(id, id, &sha512_hex(key), "m8-fixture")
                .await
                .unwrap();
        }
        Self { dir, config, pools }
    }

    fn plugins_dir(&self) -> PathBuf {
        self.config.storage.data_dir.join("plugins")
    }

    fn app(&self, repo: Option<&Repo>) -> Router {
        let app = build_app_router(AppState::new(self.config.clone(), self.pools.clone()));
        app.layer(Extension(PluginTestOptions {
            compiler: compiler(),
            test_hosts: repo.map_or_else(Default::default, Repo::hosts),
        }))
    }

    fn command(&self, config: &str) -> Command {
        let config_path = self.dir.path().join("test.toml");
        fs::write(&config_path, config).unwrap();
        let mut command = Command::new(CHILD);
        command
            .arg("--config")
            .arg(config_path)
            .env("KOMGA_RS_BIND_ADDR", "127.0.0.1:0")
            .env("KOMGA_RS_LOG_JSON", "true")
            .env("RUST_LOG", "info")
            .env("KOMGA_RS_DB_PATH", &self.config.database.path)
            .env("KOMGA_RS_WEB_DIST_DIR", &self.config.server.web_dist_dir)
            .env("KOMGA_RS_DATA_DIR", &self.config.storage.data_dir)
            .env("KOMGA_RS_CACHE_DIR", &self.config.storage.cache_dir)
            .env_remove("KOMGA_RS_PLUGINS_ENABLED")
            .env_remove("KOMGA_RS_PLUGINS_SECRET_KEY")
            .env_remove("KOMGA_RS_PLUGINS_TEST_HOSTS");
        command
    }

    async fn seed_plugin(&self, id: &str) {
        let mut manifest = manifest("0.1.0");
        manifest["id"] = json!(id);
        sqlx::query("INSERT INTO plugin(id,kind,manifest,version,granted) VALUES (?, 'source', ?, '0.1.0', ?)")
            .bind(id).bind(manifest.to_string()).bind(manifest.to_string())
            .execute(&self.pools.writer).await.unwrap();
    }
}

struct RunningServer {
    child: Child,
    url: String,
    client: reqwest::Client,
}

impl RunningServer {
    async fn start(command: &mut Command, dir: &Path) -> Self {
        let path = dir.join("child.log");
        let log = File::create(&path).unwrap();
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .timeout(Duration::from_secs(65))
            .build()
            .unwrap();
        let child = command
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let mut server = Self {
            child,
            url: String::new(),
            client,
        };
        server.url = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let log = fs::read_to_string(&path).unwrap();
                assert!(
                    server.child.try_wait().unwrap().is_none(),
                    "server exited: {log}"
                );
                if let Some(address) = log
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .find_map(|line| line["fields"]["listening"].as_str().map(str::to_owned))
                {
                    break format!("http://{address}");
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("server did not start");
        server
    }

    async fn request(&self, method: &str, path: &str, payload: Option<Payload>) -> Reply {
        let mut request = self
            .client
            .request(method.parse().unwrap(), format!("{}{path}", self.url))
            .header("x-api-key", ADMIN_KEY);
        if let Some(payload) = payload {
            request = request
                .header("content-type", payload.content_type)
                .body(payload.bytes);
        }
        let response = request.send().await.unwrap();
        Reply {
            status: response.status().as_u16(),
            bytes: response.bytes().await.unwrap().to_vec(),
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn request(
    app: &Router,
    method: &str,
    path: &str,
    key: Option<&str>,
    payload: Option<Payload>,
) -> Reply {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    let body = if let Some(payload) = payload {
        request = request.header("content-type", payload.content_type);
        Body::from(payload.bytes)
    } else {
        Body::empty()
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    Reply {
        status: response.status().as_u16(),
        bytes: response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    }
}

async fn admin(app: &Router, method: &str, path: &str, payload: Option<Payload>) -> Reply {
    request(app, method, path, Some(ADMIN_KEY), payload).await
}

fn compiler() -> Compiler {
    Compiler {
        program: CHILD.into(),
        args: vec!["--plugin-compile".into()],
    }
}

fn manifest(version: &str) -> Value {
    let mut value: Value = serde_json::from_str(MANIFEST).unwrap();
    value["version"] = json!(version);
    value
}

fn string_field<'a>(json: &'a Value, field: &str) -> &'a str {
    assert!(
        json[field].is_string(),
        "expected string field {field}: {json}"
    );
    json[field].as_str().unwrap()
}

async fn add_repo(app: &Router, url: &str) -> String {
    let info = admin(app, "POST", REPOS, Some(body(json!({"url": url}))))
        .await
        .ok();
    assert_eq!(info["name"], "合成插件仓库");
    string_field(&info, "id").to_owned()
}

async fn refresh(app: &Router, repo: &str) -> Reply {
    admin(app, "POST", &format!("{REPOS}/{repo}/refresh"), None).await
}

async fn repo_install(
    app: &Router,
    repo: &str,
    version: &str,
    consent: bool,
    force: bool,
) -> Reply {
    admin(
        app,
        "POST",
        PLUGINS,
        Some(body(json!({
            "repo": repo, "id": "fake-rust", "version": version, "consent": consent, "force": force,
        }))),
    )
    .await
}

async fn upgrade(app: &Router, version: &str, consent: bool) -> Reply {
    admin(
        app,
        "POST",
        UPGRADE,
        Some(body(json!({"version": version, "consent": consent}))),
    )
    .await
}

async fn first_repo(harness: &Harness) -> (Repo, Router, String) {
    let repo = Repo::start().await;
    repo.publish(1, 7, &[(&manifest("0.1.0"), "source.wasm")]);
    repo.bytes("/source.wasm", WASM.to_vec());
    let app = harness.app(Some(&repo));
    let id = add_repo(&app, URL).await;
    (repo, app, id)
}

#[tokio::test]
async fn default_off_has_no_routes_or_plugin_directory() {
    let harness = Harness::new(false).await;
    let server = RunningServer::start(&mut harness.command(""), harness.dir.path()).await;
    for (method, path) in ROUTES {
        assert_eq!(
            server.request(method, path, None).await.status,
            404,
            "{method} {path}"
        );
    }
    assert!(!harness.plugins_dir().exists());
}

#[tokio::test]
async fn every_route_requires_an_administrator_before_reading_the_body() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    for (method, path) in ROUTES {
        request(&app, method, path, None, None)
            .await
            .error(Some(401));
        request(&app, method, path, Some(READER_KEY), None)
            .await
            .error(Some(403));
    }
    admin(&app, "GET", PLUGINS, None).await.ok();
}

#[tokio::test]
async fn reads_defaults_and_hides_the_key_from_debug_serialization_and_startup_settings() {
    let harness = Harness::new(true).await;
    let defaults = AppConfig::default().plugins;
    assert!(!defaults.enabled);
    assert_eq!(defaults.page_cache_max_bytes, 1024 * 1024 * 1024);
    assert_eq!(defaults.page_cache_days, 7);
    assert_eq!(defaults.max_concurrent_calls, 4);
    assert_eq!(defaults.secret_key().unwrap(), None);

    let encoded = STANDARD.encode(STORE_KEY);
    let parsed: AppConfig =
        serde_json::from_value(json!({"plugins": {"secret_key": encoded}})).unwrap();
    assert_eq!(parsed.plugins.secret_key().unwrap(), Some(STORE_KEY));
    assert!(!format!("{parsed:?}").contains(&encoded));
    let serialized = serde_json::to_value(&parsed).unwrap();
    assert!(serialized["plugins"].get("secret_key").is_none());
    assert!(!serialized.to_string().contains(&encoded));

    let mut command = harness.command("[plugins]\nenabled = false\nsecret_key = \"bad-file-key\"");
    command
        .env("KOMGA_RS_PLUGINS_ENABLED", "true")
        .env("KOMGA_RS_PLUGINS_SECRET_KEY", &encoded);
    let server = RunningServer::start(&mut command, harness.dir.path()).await;
    let settings = server.request("GET", SETTINGS, None).await.ok();
    assert!(!settings.to_string().contains(&encoded));
    assert!(settings.get("secretKey").is_none());
    let list = server.request("GET", PLUGINS, None).await.ok();
    assert_eq!(list["secretsConfigured"], true);
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn debug_test_hosts_route_plugin_and_signed_repository_to_loopback() {
    let harness = Harness::new(true).await;
    let site = FakeSite::start().await;
    let repo = Repo::start().await;
    let fixture: Value = serde_json::from_str(TS_MANIFEST).unwrap();
    repo.publish(1, 7, &[(&fixture, "source.wasm")]);
    repo.bytes("/source.wasm", TS_WASM.to_vec());
    let repo_address = repo.hosts()["repo.test"];
    let hosts = format!(
        "SITE.test={}, cdn.img.test={}, invalid, repo.test={repo_address}, repo.test=192.0.2.1:80",
        site.address, site.address,
    );
    let mut command = harness.command("");
    command
        .env("KOMGA_RS_PLUGINS_ENABLED", "true")
        .env("KOMGA_RS_PLUGINS_TEST_HOSTS", hosts);
    let server = RunningServer::start(&mut command, harness.dir.path()).await;
    let added = server
        .request("POST", REPOS, Some(body(json!({"url": URL}))))
        .await
        .ok();
    assert_eq!(added["name"], "合成插件仓库");
    let installed = server
        .request(
            "POST",
            PLUGINS,
            Some(body(
                json!({"repo": added["id"], "id": "fake-ts", "version": "0.1.0", "consent": true}),
            )),
        )
        .await
        .ok();
    assert_eq!(installed["version"], "0.1.0");
    let listing = server
        .request(
            "GET",
            "/api/rr/v1/sources/fake-ts/browse?section=latest&page=1",
            None,
        )
        .await
        .ok();
    assert_eq!(listing["items"][0]["title"], "latest 1-0");
    assert!(
        site.received()
            .iter()
            .any(|request| { request.host == "site.test" && request.path == "/list/latest" })
    );
}

#[tokio::test]
async fn bad_key_and_out_of_range_concurrency_fail_startup_without_echoing_key() {
    let harness = Harness::new(false).await;
    for (config, field) in [
        (
            "[plugins]\nsecret_key = \"synthetic-malformed-key\"",
            "secret_key",
        ),
        (
            "[plugins]\nmax_concurrent_calls = 0",
            "max_concurrent_calls",
        ),
        (
            "[plugins]\nmax_concurrent_calls = 9",
            "max_concurrent_calls",
        ),
    ] {
        let result = command_output(harness.command(config)).await;
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(field), "{stderr}");
        assert!(!stderr.contains("synthetic-malformed-key"));
    }
    let valid = STANDARD.encode(STORE_KEY);
    let mut command = harness.command(&format!("[plugins]\nsecret_key = \"{valid}\""));
    command.env("KOMGA_RS_PLUGINS_SECRET_KEY", "synthetic-invalid-env");
    let result = command_output(command).await;
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("secret_key"));
    assert!(!stderr.contains("synthetic-invalid-env"));
    assert!(!stderr.contains(&valid));
}

async fn command_output(command: Command) -> std::process::Output {
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .expect("invalid configuration did not stop startup")
        .unwrap()
}

#[tokio::test]
async fn upload_check_compiles_and_returns_consent_information_without_installing() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    let mut fixture = manifest("0.1.0");
    fixture["adult"] = json!(true);
    let info = admin(
        &app,
        "POST",
        CHECK,
        Some(upload(&fixture.to_string(), WASM, &[])),
    )
    .await
    .ok();
    assert_eq!(
        info["manifest"], fixture,
        "the confirmation view needs the manifest and its declared permissions"
    );
    let warnings = info["warnings"].as_array().expect("warnings array");
    for warning in ["unsigned", "insecure-http", "no-secret-key", "adult"] {
        assert!(
            warnings.contains(&json!(warning)),
            "{warning}: {warnings:?}"
        );
    }
    assert_eq!(info["widened"], json!([]));
    assert_eq!(plugin_count(&harness).await, 0);
    assert!(!harness.plugins_dir().join("fake-rust").exists());
    assert_eq!(compiled_count(&harness), 1);
}

#[tokio::test]
async fn local_install_requires_explicit_consent() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    for fields in [&[][..], &[("consent", "false")][..]] {
        admin(&app, "POST", PLUGINS, Some(upload(MANIFEST, WASM, fields)))
            .await
            .error(None);
    }
    assert_eq!(plugin_count(&harness).await, 0);
    assert!(!harness.plugins_dir().join("fake-rust").exists());
}

#[tokio::test]
async fn local_install_test_disable_enable_and_uninstall() {
    let harness = Harness::new(true).await;
    let server = RunningServer::start(
        &mut harness.command("[plugins]\nenabled = true"),
        harness.dir.path(),
    )
    .await;
    server
        .request(
            "POST",
            PLUGINS,
            Some(upload(MANIFEST, WASM, &[("consent", "true")])),
        )
        .await
        .ok();
    let path = harness.plugins_dir().join("fake-rust/0.1.0/plugin.wasm");
    assert_eq!(fs::read(path).unwrap(), WASM);
    let list = server.request("GET", PLUGINS, None).await.ok();
    assert_eq!(list["installed"][0]["id"], "fake-rust");
    assert_eq!(list["available"], json!([]));
    assert_eq!(list["secretsConfigured"], false);
    assert!(
        list["bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes >= WASM.len() as u64)
    );
    let detail = server.request("GET", PLUGIN, None).await.ok();
    assert_eq!(detail["access"], "admin");
    assert_eq!(detail["enabled"], true);
    assert_eq!(
        detail["manifest"]["permissions"],
        manifest("0.1.0")["permissions"]
    );

    let tested = server.request("POST", TEST, None).await.ok();
    assert_eq!(tested["count"], 2);
    assert!(tested["elapsedMs"].is_u64());
    assert!(server.request("GET", PLUGIN, None).await.ok()["lastUsedAt"].is_string());
    server
        .request(
            "PATCH",
            PLUGIN,
            Some(body(json!({"enabled":false,"access":"all"}))),
        )
        .await
        .ok();
    let detail = server.request("GET", PLUGIN, None).await.ok();
    assert_eq!(detail["enabled"], false);
    assert_eq!(detail["access"], "all");
    server.request("POST", TEST, None).await.error(None);

    server
        .request("PATCH", PLUGIN, Some(body(json!({"enabled":true}))))
        .await
        .ok();
    assert_eq!(server.request("POST", TEST, None).await.ok()["count"], 2);
    sqlx::query("INSERT INTO plugin_data VALUES ('fake-rust', 'cookies', 'test', X'01')")
        .execute(&harness.pools.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO plugin_data VALUES ('fake-rust', 'storage', 'test', X'02')")
        .execute(&harness.pools.writer)
        .await
        .unwrap();
    server.request("DELETE", PLUGIN, None).await.ok();
    server.request("GET", PLUGIN, None).await.error(Some(404));
    assert_eq!(plugin_count(&harness).await, 0);
    assert!(!harness.plugins_dir().join("fake-rust").exists());
    assert_eq!(compiled_count(&harness), 0);
    let data_count: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_data")
        .fetch_one(&harness.pools.reader)
        .await
        .unwrap();
    assert_eq!(data_count, 0);
}

#[tokio::test]
async fn malformed_manifest_has_issues_and_creates_no_installation() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    let mut invalid = manifest("0.1.0");
    invalid["permissions"]["unknown"] = json!(true);
    for (method, path) in [("POST", CHECK), ("POST", PLUGINS)] {
        let result = admin(
            &app,
            method,
            path,
            Some(upload(&invalid.to_string(), WASM, &[("consent", "true")])),
        )
        .await
        .error(None);
        assert!(
            result["issues"]
                .as_array()
                .is_some_and(|issues| !issues.is_empty())
        );
    }
    assert_eq!(plugin_count(&harness).await, 0);
    assert_eq!(compiled_count(&harness), 0);
}

#[tokio::test]
async fn wasm_hash_mismatch_is_rejected_before_compiling() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    let mut wrong = WASM.to_vec();
    wrong[0] ^= 1;
    admin(&app, "POST", CHECK, Some(upload(MANIFEST, &wrong, &[])))
        .await
        .error(None);
    assert_eq!(plugin_count(&harness).await, 0);
    assert_eq!(compiled_count(&harness), 0);
}

#[tokio::test]
async fn valid_hash_for_core_wasm_module_still_requires_a_component() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    let module = b"\0asm\x01\0\0\0";
    let mut fixture = manifest("0.1.0");
    fixture["wasm"] = json!({"size": module.len(), "sha256": hex::encode(Sha256::digest(module))});
    admin(
        &app,
        "POST",
        CHECK,
        Some(upload(&fixture.to_string(), module, &[])),
    )
    .await
    .error(None);
    assert_eq!(plugin_count(&harness).await, 0);
    assert_eq!(compiled_count(&harness), 0);
}

#[tokio::test]
async fn over_limit_multipart_is_rejected_at_both_endpoints() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    let large = vec![0; MULTIPART_LIMIT + 1];
    for path in [CHECK, PLUGINS] {
        admin(
            &app,
            "POST",
            path,
            Some(upload(MANIFEST, &large, &[("consent", "true")])),
        )
        .await
        .error(Some(413));
    }
    assert_eq!(plugin_count(&harness).await, 0);
}

#[tokio::test]
async fn signed_repo_install_is_listed_tested_and_survives_repo_removal() {
    let harness = Harness::new(true).await;
    let (repo, app, id) = first_repo(&harness).await;
    let available = admin(&app, "GET", PLUGINS, None).await.ok();
    assert_eq!(available["available"][0]["id"], "fake-rust");
    assert_eq!(available["available"][0]["version"], "0.1.0");
    repo_install(&app, &id, "0.1.0", false, false)
        .await
        .error(None);
    repo_install(&app, &id, "0.1.0", true, false).await.ok();
    assert_eq!(admin(&app, "POST", TEST, None).await.ok()["count"], 2);
    assert_eq!(
        admin(&app, "GET", PLUGINS, None).await.ok()["available"],
        json!([])
    );

    let repos = admin(&app, "GET", REPOS, None).await.ok();
    assert_eq!(repos[0]["id"], id);
    assert_eq!(repos[0]["serial"], 7);
    admin(&app, "DELETE", &format!("{REPOS}/{id}"), None)
        .await
        .ok();
    assert_eq!(admin(&app, "GET", REPOS, None).await.ok(), json!([]));
    assert_eq!(
        admin(&app, "GET", PLUGIN, None).await.ok()["version"],
        "0.1.0"
    );
    assert!(
        repo.requests()
            .iter()
            .any(|(path, _)| path.ends_with("/source.wasm"))
    );
    assert!(repo.requests().iter().all(|(_, cookie)| !cookie));
    admin(&app, "DELETE", PLUGIN, None).await.ok();
    assert_eq!(plugin_count(&harness).await, 0);
}

#[tokio::test]
async fn repo_upgrade_without_new_permissions_and_idempotent_install() {
    let harness = Harness::new(true).await;
    let (repo, app, id) = first_repo(&harness).await;
    repo_install(&app, &id, "0.1.0", true, false).await.ok();
    let before = admin(&app, "GET", PLUGIN, None).await.ok();
    repo_install(&app, &id, "0.1.0", true, false).await.ok();
    let same = admin(&app, "GET", PLUGIN, None).await.ok();
    assert_eq!(same["updatedAt"], before["updatedAt"]);
    assert_eq!(plugin_count(&harness).await, 1);

    repo.publish(1, 8, &[(&manifest("0.2.0"), "source.wasm")]);
    assert_eq!(
        admin(&app, "GET", PLUGINS, None).await.ok()["installed"][0]["update"],
        Value::Null
    );
    refresh(&app, &id).await.ok();
    let list = admin(&app, "GET", PLUGINS, None).await.ok();
    assert_eq!(list["installed"][0]["update"]["version"], "0.2.0");
    assert_eq!(list["installed"][0]["update"]["widened"], json!([]));
    upgrade(&app, "0.2.0", false).await.ok();
    assert_eq!(
        admin(&app, "GET", PLUGIN, None).await.ok()["version"],
        "0.2.0"
    );
}

#[tokio::test]
async fn repo_upgrade_requires_new_consent_for_widened_permissions() {
    let harness = Harness::new(true).await;
    let (repo, app, id) = first_repo(&harness).await;
    repo_install(&app, &id, "0.1.0", true, false).await.ok();
    let mut widened = manifest("0.2.0");
    widened["permissions"]["domains"]
        .as_array_mut()
        .unwrap()
        .push(json!("extra.test"));
    repo.publish(1, 8, &[(&widened, "source.wasm")]);
    refresh(&app, &id).await.ok();
    let list = admin(&app, "GET", PLUGINS, None).await.ok();
    let pending = &list["installed"][0]["update"];
    assert_eq!(pending["version"], "0.2.0");
    assert!(
        pending["widened"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    assert!(pending["widened"].to_string().contains("extra.test"));
    let rejected = upgrade(&app, "0.2.0", false).await.error(Some(409));
    assert_eq!(rejected["widened"], pending["widened"]);
    assert_eq!(
        admin(&app, "GET", PLUGIN, None).await.ok()["version"],
        "0.1.0"
    );
    upgrade(&app, "0.2.0", true).await.ok();
    let detail = admin(&app, "GET", PLUGIN, None).await.ok();
    assert_eq!(
        detail["manifest"]["permissions"]["domains"],
        widened["permissions"]["domains"]
    );
}

#[tokio::test]
async fn downgrade_and_same_version_replacement_require_the_documented_rules() {
    let harness = Harness::new(true).await;
    let (repo, app, id) = first_repo(&harness).await;
    repo_install(&app, &id, "0.1.0", true, false).await.ok();
    repo.publish(1, 8, &[(&manifest("0.0.9"), "source.wasm")]);
    refresh(&app, &id).await.ok();
    upgrade(&app, "0.0.9", true).await.error(Some(409));

    let mut replacement: Value = serde_json::from_str(TS_MANIFEST).unwrap();
    replacement["id"] = json!("fake-rust");
    repo.publish(1, 9, &[(&replacement, "source.wasm")]);
    repo.bytes("/source.wasm", TS_WASM.to_vec());
    refresh(&app, &id).await.ok();
    repo_install(&app, &id, "0.1.0", true, true)
        .await
        .error(Some(409));
    let detail = admin(&app, "GET", PLUGIN, None).await.ok();
    assert_eq!(detail["manifest"]["wasm"], manifest("0.1.0")["wasm"]);
    let replacement = replacement.to_string();
    admin(
        &app,
        "POST",
        PLUGINS,
        Some(upload(&replacement, TS_WASM, &[("consent", "true")])),
    )
    .await
    .error(Some(409));
    admin(
        &app,
        "POST",
        PLUGINS,
        Some(upload(
            &replacement,
            TS_WASM,
            &[("consent", "true"), ("force", "true")],
        )),
    )
    .await
    .ok();
    assert_eq!(
        fs::read(harness.plugins_dir().join("fake-rust/0.1.0/plugin.wasm")).unwrap(),
        TS_WASM,
    );
}

#[tokio::test]
async fn changing_repo_or_switching_to_local_requires_force_and_consent() {
    let harness = Harness::new(true).await;
    let (repo, app, first) = first_repo(&harness).await;
    repo_install(&app, &first, "0.1.0", true, false).await.ok();
    repo.publish(1, 8, &[(&manifest("0.2.0"), "source.wasm")]);
    let second = add_repo(&app, OTHER_URL).await;
    assert_ne!(first, second);
    repo_install(&app, &second, "0.2.0", true, false)
        .await
        .error(Some(409));
    repo_install(&app, &second, "0.2.0", false, true)
        .await
        .error(None);
    assert_eq!(
        admin(&app, "GET", PLUGIN, None).await.ok()["version"],
        "0.1.0"
    );
    repo_install(&app, &second, "0.2.0", true, true).await.ok();
    let local = manifest("0.3.0").to_string();
    admin(
        &app,
        "POST",
        PLUGINS,
        Some(upload(&local, WASM, &[("consent", "true")])),
    )
    .await
    .error(Some(409));
    admin(
        &app,
        "POST",
        PLUGINS,
        Some(upload(
            &local,
            WASM,
            &[("consent", "false"), ("force", "true")],
        )),
    )
    .await
    .error(None);
    admin(
        &app,
        "POST",
        PLUGINS,
        Some(upload(
            &local,
            WASM,
            &[("consent", "true"), ("force", "true")],
        )),
    )
    .await
    .ok();
    assert_eq!(
        admin(&app, "GET", PLUGIN, None).await.ok()["version"],
        "0.3.0"
    );
}

async fn plugin_count(harness: &Harness) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM plugin")
        .fetch_one(&harness.pools.reader)
        .await
        .unwrap()
}

fn compiled_count(harness: &Harness) -> usize {
    match fs::read_dir(harness.plugins_dir().join("compiled")) {
        Ok(entries) => entries
            .map(Result::unwrap)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "cwasm"))
            .count(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => panic!("reading compiled files: {error}"),
    }
}

fn assert_repo_error(error: &Value, code: Option<&str>) {
    if let Some(code) = code {
        assert_eq!(error["code"], code);
    }
    let body = error.to_string();
    for url in [URL, OTHER_URL, "http://127.0.0.1/"] {
        assert!(!body.contains(url), "repository URL in error body");
    }
}

async fn reject_repo(app: &Router, url: &str) -> Value {
    let error = admin(app, "POST", REPOS, Some(body(json!({"url": url}))))
        .await
        .error(None);
    assert_repo_error(&error, None);
    assert_eq!(admin(app, "GET", REPOS, None).await.ok(), json!([]));
    error
}

#[tokio::test]
async fn repo_rejects_bad_signature_and_signature_of_different_raw_bytes() {
    let harness = Harness::new(true).await;
    let repo = Repo::start().await;
    let app = harness.app(Some(&repo));
    repo.publish(1, 7, &[(&manifest("0.1.0"), "source.wasm")]);
    repo.bytes("/index.json.sig", STANDARD.encode([0; 64]).into_bytes());
    reject_repo(&app, URL).await;

    let raw = br#"{"schema":1,"serial":7,"plugins":[]}"#;
    repo.signed_index(1, raw.to_vec());
    let mut reformatted = raw.to_vec();
    reformatted.push(b'\n');
    repo.bytes("/index.json", reformatted);
    reject_repo(&app, URL).await;
}

#[tokio::test]
async fn repo_key_change_retains_the_index_and_blocks_install_and_upgrade() {
    let harness = Harness::new(true).await;
    let (repo, app, id) = first_repo(&harness).await;
    repo_install(&app, &id, "0.1.0", true, false).await.ok();
    let next = manifest("0.2.0");
    let mut another: Value = serde_json::from_str(TS_MANIFEST).unwrap();
    another["id"] = json!("fake-ts");
    repo.publish(1, 8, &[(&next, "source.wasm"), (&another, "another.wasm")]);
    refresh(&app, &id).await.ok();

    let before: (String, String) =
        sqlx::query_as("SELECT public_key,index_json FROM plugin_repo WHERE id=?")
            .bind(&id)
            .fetch_one(&harness.pools.reader)
            .await
            .unwrap();
    repo.publish(2, 9, &[]);
    let refresh_error = refresh(&app, &id).await.error(None);
    assert_repo_error(&refresh_error, Some("key-changed"));
    let stored: (String, String, i64, String) =
        sqlx::query_as("SELECT public_key,index_json,serial,error FROM plugin_repo WHERE id=?")
            .bind(&id)
            .fetch_one(&harness.pools.reader)
            .await
            .unwrap();
    assert_eq!(stored, (before.0, before.1, 8, "key-changed".into()));
    assert_repo_error(
        &upgrade(&app, "0.2.0", true).await.error(None),
        Some("key-changed"),
    );
    let install_error = admin(
        &app,
        "POST",
        PLUGINS,
        Some(body(json!({
            "repo": id, "id": "fake-ts", "version": another["version"], "consent": true,
        }))),
    )
    .await
    .error(None);
    assert_repo_error(&install_error, Some("key-changed"));
    assert_eq!(plugin_count(&harness).await, 1);
}

#[tokio::test]
async fn repo_rejects_rollback_and_same_serial_different_content() {
    let harness = Harness::new(true).await;
    let (repo, app, id) = first_repo(&harness).await;
    let original: String = sqlx::query_scalar("SELECT index_json FROM plugin_repo WHERE id=?")
        .bind(&id)
        .fetch_one(&harness.pools.reader)
        .await
        .unwrap();
    for (serial, expected) in [(6, Some("rollback")), (7, None)] {
        repo.publish(1, serial, &[(&manifest("0.2.0"), "source.wasm")]);
        assert_repo_error(&refresh(&app, &id).await.error(None), expected);
        let stored: (i64, String) =
            sqlx::query_as("SELECT serial,index_json FROM plugin_repo WHERE id=?")
                .bind(&id)
                .fetch_one(&harness.pools.reader)
                .await
                .unwrap();
        assert_eq!(stored, (7, original.clone()));
    }
    repo.publish(1, 7, &[(&manifest("0.1.0"), "source.wasm")]);
    refresh(&app, &id).await.ok();
}

#[tokio::test]
async fn repo_rejects_unsafe_relative_paths() {
    let harness = Harness::new(true).await;
    let repo = Repo::start().await;
    let app = harness.app(Some(&repo));
    for path in [
        "../source.wasm",
        "/source.wasm",
        "a\\source.wasm",
        "a%20b.wasm",
        "a.wasm?x=1",
        "a.wasm#x",
        "https://other.test/a.wasm",
    ] {
        repo.publish(1, 7, &[(&manifest("0.1.0"), path)]);
        reject_repo(&app, URL).await;
    }
    assert!(
        repo.requests()
            .iter()
            .all(|(path, _)| !path.ends_with(".wasm"))
    );
}

#[tokio::test]
async fn repo_rejects_duplicate_and_unknown_json_fields_and_duplicate_plugin_ids() {
    let harness = Harness::new(true).await;
    let repo = Repo::start().await;
    let app = harness.app(Some(&repo));
    for raw in [
        br#"{"schema":1,"serial":7,"serial":8,"plugins":[]}"#.as_slice(),
        br#"{"schema":1,"serial":7,"plugins":[],"unknown":true}"#.as_slice(),
    ] {
        repo.publish(1, 7, &[]);
        repo.signed_index(1, raw.to_vec());
        reject_repo(&app, URL).await;
    }
    let fixture = manifest("0.1.0");
    repo.publish(1, 7, &[(&fixture, "a.wasm"), (&fixture, "b.wasm")]);
    reject_repo(&app, URL).await;
    let entry = format!(
        r#"{{"schema":1,"serial":7,"plugins":[{{"manifest":{},"wasm":"a.wasm","wasm":"b.wasm"}}]}}"#,
        fixture
    );
    repo.publish(1, 7, &[]);
    repo.signed_index(1, entry.into_bytes());
    reject_repo(&app, URL).await;

    for descriptor in [
        br#"{"schema":1,"schema":1,"name":"test","publicKey":"invalid"}"#.as_slice(),
        br#"{"schema":1,"name":"test","publicKey":"invalid","unknown":1}"#.as_slice(),
    ] {
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[1; 32]).unwrap();
        use ring::signature::KeyPair;
        let descriptor = String::from_utf8_lossy(descriptor)
            .replace("invalid", &STANDARD.encode(key.public_key().as_ref()));
        repo.publish(1, 7, &[]);
        repo.bytes("/repo.json", descriptor.into_bytes());
        reject_repo(&app, URL).await;
    }
}

#[tokio::test]
async fn repo_limits_descriptor_index_signature_and_wasm_independently() {
    let harness = Harness::new(true).await;
    let repo = Repo::start().await;
    let app = harness.app(Some(&repo));
    for (file, limit) in [
        ("/repo.json", 64 << 10),
        ("/index.json", 1 << 20),
        ("/index.json.sig", 1 << 10),
    ] {
        repo.publish(1, 7, &[]);
        // Both trailing JSON whitespace and an overlong signature must count toward the cap.
        if file == "/index.json" {
            let mut padded = br#"{"schema":1,"serial":7,"plugins":[]}"#.to_vec();
            padded.resize(limit + 1, b' ');
            repo.signed_index(1, padded);
        } else {
            repo.pad(file, limit + 1);
        }
        reject_repo(&app, URL).await;
    }
    repo.publish(1, 7, &[(&manifest("0.1.0"), "source.wasm")]);
    let id = add_repo(&app, URL).await;
    let mut oversized_wasm = WASM.to_vec();
    oversized_wasm.push(0);
    repo.bytes("/source.wasm", oversized_wasm);
    assert_repo_error(
        &repo_install(&app, &id, "0.1.0", true, false)
            .await
            .error(None),
        None,
    );
    assert_eq!(plugin_count(&harness).await, 0);
}

#[tokio::test]
async fn repo_rejects_cross_domain_redirect_before_sending_a_request() {
    let harness = Harness::new(true).await;
    let repo = Repo::start().await;
    let app = harness.app(Some(&repo));
    repo.publish(1, 7, &[]);
    repo.redirect("/repo.json", "http://other.test/foreign");
    reject_repo(&app, URL).await;
    assert_eq!(repo.requests(), [("repo.test/repo.json".into(), false)]);
}

#[tokio::test]
async fn repo_limits_same_domain_redirects_to_three_hops() {
    let harness = Harness::new(true).await;
    let repo = Repo::start().await;
    let app = harness.app(Some(&repo));
    repo.publish(1, 7, &[]);
    repo.redirect("/repo.json", "/one");
    repo.redirect("/one", "/two");
    repo.redirect("/two", "/three");
    repo.redirect("/three", "/four");
    reject_repo(&app, URL).await;
    let paths: Vec<_> = repo.requests().into_iter().map(|(path, _)| path).collect();
    assert_eq!(
        paths,
        [
            "repo.test/repo.json",
            "repo.test/one",
            "repo.test/two",
            "repo.test/three"
        ]
    );
}

#[tokio::test]
async fn repo_rejects_private_addresses_and_http_outside_the_fake_host_map() {
    let harness = Harness::new(true).await;
    let repo = Repo::start().await;
    let app = harness.app(Some(&repo));
    for url in [
        "https://127.0.0.1/",
        "https://[::1]/",
        "http://not-mapped.invalid/",
    ] {
        let error = reject_repo(&app, url).await;
        assert!(!error.to_string().contains(url));
    }
    assert!(repo.requests().is_empty());
}

#[tokio::test]
async fn secret_ciphertext_is_random_and_aad_binds_plugin_and_key() {
    let harness = Harness::new(true).await;
    harness.seed_plugin("fake-rust").await;
    harness.seed_plugin("other-plugin").await;
    let data = PluginDataStore::new(harness.pools.writer.clone(), Some(STORE_KEY));
    let secret = "synthetic-credential-never-in-sqlite";
    expect_data(
        data.set("fake-rust", Area::Secrets, "token", secret).await,
        (),
    );
    let first = data_blob(&harness, "fake-rust", "secrets", "token")
        .await
        .unwrap();
    assert!(!contains_bytes(&first, secret.as_bytes()));
    expect_data(
        data.set("fake-rust", Area::Secrets, "token", secret).await,
        (),
    );
    let second = data_blob(&harness, "fake-rust", "secrets", "token")
        .await
        .unwrap();
    assert_eq!(second[0], first[0], "cipher format version byte");
    assert_ne!(second, first);
    expect_data(
        data.get("fake-rust", Area::Secrets, "token").await,
        Some(secret.into()),
    );

    for (id, area, key) in [
        ("other-plugin", "secrets", "token"),
        ("fake-rust", "secrets", "renamed"),
    ] {
        sqlx::query("INSERT INTO plugin_data VALUES (?, ?, ?, ?)")
            .bind(id)
            .bind(area)
            .bind(key)
            .bind(&first)
            .execute(&harness.pools.writer)
            .await
            .unwrap();
    }
    expect_data(data.get("other-plugin", Area::Secrets, "token").await, None);
    expect_data(data.get("fake-rust", Area::Secrets, "renamed").await, None);
    let copied: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_data WHERE value=?")
        .bind(first)
        .fetch_one(&harness.pools.reader)
        .await
        .unwrap();
    assert_eq!(copied, 2);
}

#[tokio::test]
async fn absent_key_denies_secret_writes_and_storage_stays_plaintext() {
    let harness = Harness::new(true).await;
    harness.seed_plugin("fake-rust").await;
    let data = PluginDataStore::new(harness.pools.writer.clone(), None);
    assert_eq!(
        data.set("fake-rust", Area::Secrets, "token", "synthetic")
            .await,
        Err(DataError::Denied)
    );
    expect_data(data.get("fake-rust", Area::Secrets, "token").await, None);
    assert_eq!(
        data_blob(&harness, "fake-rust", "secrets", "token").await,
        None
    );
    expect_data(
        data.set("fake-rust", Area::Storage, "key", "plain synthetic")
            .await,
        (),
    );
    assert_eq!(
        data_blob(&harness, "fake-rust", "storage", "key")
            .await
            .unwrap(),
        b"plain synthetic"
    );
    expect_data(data.remove("fake-rust", Area::Storage, "key").await, ());
    expect_data(data.get("fake-rust", Area::Storage, "key").await, None);
}

#[tokio::test]
async fn rotated_key_treats_secrets_as_missing_and_keeps_the_old_ciphertext() {
    let harness = Harness::new(true).await;
    harness.seed_plugin("fake-rust").await;
    let previous = PluginDataStore::new(harness.pools.writer.clone(), Some(STORE_KEY));
    expect_data(
        previous
            .set("fake-rust", Area::Secrets, "token", "previous-key-value")
            .await,
        (),
    );
    let saved = data_blob(&harness, "fake-rust", "secrets", "token").await;
    let rotated = PluginDataStore::new(harness.pools.writer.clone(), Some([7; 32]));
    let absent = PluginDataStore::new(harness.pools.writer.clone(), None);
    expect_data(rotated.get("fake-rust", Area::Secrets, "token").await, None);
    expect_data(absent.get("fake-rust", Area::Secrets, "token").await, None);
    assert_eq!(
        data_blob(&harness, "fake-rust", "secrets", "token").await,
        saved
    );
    expect_data(
        previous.get("fake-rust", Area::Secrets, "token").await,
        Some("previous-key-value".into()),
    );
}

#[tokio::test]
async fn storage_enforces_count_value_and_total_limits_atomically() {
    let harness = Harness::new(true).await;
    harness.seed_plugin("fake-rust").await;
    let data = PluginDataStore::new(harness.pools.writer.clone(), Some(STORE_KEY));
    expect_data(
        data.set("fake-rust", Area::Storage, "key-0", "value").await,
        (),
    );
    for index in 1..63 {
        expect_data(
            data.set("fake-rust", Area::Storage, &format!("key-{index}"), "")
                .await,
            (),
        );
    }
    let (one, two) = tokio::join!(
        data.set("fake-rust", Area::Storage, "next-one", "1"),
        data.set("fake-rust", Area::Storage, "next-two", "2"),
    );
    assert!(matches!(
        (one, two),
        (Ok(()), Err(DataError::Limit)) | (Err(DataError::Limit), Ok(()))
    ));
    expect_data(
        data.set("fake-rust", Area::Storage, "key-0", "updated")
            .await,
        (),
    );
    assert_eq!(
        data.set(
            "fake-rust",
            Area::Secrets,
            "value",
            &"x".repeat(16 * 1024 + 1)
        )
        .await,
        Err(DataError::Limit)
    );

    let large = "x".repeat(16 * 1024);
    for index in 0..15 {
        expect_data(
            data.set("fake-rust", Area::Secrets, &format!("key-{index}"), &large)
                .await,
            (),
        );
    }
    assert_eq!(
        data.set("fake-rust", Area::Secrets, "key-15", &large).await,
        Err(DataError::Limit)
    );
    expect_data(data.get("fake-rust", Area::Secrets, "key-15").await, None);
    expect_data(
        data.get("fake-rust", Area::Secrets, "key-0").await,
        Some(large),
    );
}

fn expect_data<T: std::fmt::Debug + PartialEq>(result: Result<T, DataError>, expected: T) {
    assert_eq!(result, Ok(expected));
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|bytes| bytes == needle)
}

async fn data_blob(harness: &Harness, id: &str, area: &str, key: &str) -> Option<Vec<u8>> {
    sqlx::query_scalar("SELECT value FROM plugin_data WHERE plugin_id=? AND area=? AND key=?")
        .bind(id)
        .bind(area)
        .bind(key)
        .fetch_optional(&harness.pools.reader)
        .await
        .unwrap()
}

fn cookie_runtime(site: &FakeSite, harness: &Harness, data: Arc<PluginDataStore>) -> Runtime {
    Runtime::new(RuntimeOptions {
        compiled_dir: harness.plugins_dir().join("compiled"),
        compiler: compiler(),
        http_proxy: None,
        max_concurrent_calls: 1,
        data,
        test_hosts: site.test_hosts(),
    })
}

fn fixture_file(harness: &Harness) -> PathBuf {
    let path = harness.dir.path().join("fixture.wasm");
    fs::write(&path, WASM).unwrap();
    path
}

fn login_fields() -> [(String, String); 2] {
    [
        ("user".into(), "fixture user".into()),
        ("password".into(), "fixture&=密".into()),
    ]
}

#[tokio::test]
async fn cookies_are_encrypted_only_when_changed_and_restored_after_new_runtime() {
    let harness = Harness::new(true).await;
    harness.seed_plugin("fake-rust").await;
    harness.seed_plugin("other-plugin").await;
    let site = FakeSite::start().await;
    let data = Arc::new(PluginDataStore::new(
        harness.pools.writer.clone(),
        Some(STORE_KEY),
    ));
    let path = fixture_file(&harness);
    let manifest = komga_plugin::manifest::Manifest::parse(MANIFEST.as_bytes()).unwrap();

    {
        let runtime = cookie_runtime(&site, &harness, data.clone());
        let loaded = runtime.load(&manifest, &path).await.unwrap();
        let login = runtime.login(&loaded, &login_fields()).await;
        assert!(login.is_ok(), "fixture login should succeed: {login:?}");
        assert!(loaded.cookies_changed());
        expect_data(data.persist_cookies("fake-rust", &loaded).await, ());
    }
    let (key, blob): (String, Vec<u8>) = sqlx::query_as(
        "SELECT key,value FROM plugin_data WHERE plugin_id='fake-rust' AND area='cookies'",
    )
    .fetch_one(&harness.pools.reader)
    .await
    .unwrap();
    for distinctive in ["session", "fixture"] {
        assert!(!contains_bytes(&blob, distinctive.as_bytes()));
    }
    let runtime = cookie_runtime(&site, &harness, data.clone());
    let loaded = runtime.load(&manifest, &path).await.unwrap();
    expect_data(data.restore_cookies("fake-rust", &loaded).await, ());
    assert!(runtime.detail(&loaded, "locked").await.is_ok());
    assert!(!loaded.cookies_changed());
    expect_data(data.persist_cookies("fake-rust", &loaded).await, ());
    assert_eq!(
        data_blob(&harness, "fake-rust", "cookies", &key).await,
        Some(blob.clone())
    );

    for (id, area) in [("other-plugin", "cookies"), ("fake-rust", "secrets")] {
        sqlx::query("INSERT INTO plugin_data VALUES (?, ?, ?, ?)")
            .bind(id)
            .bind(area)
            .bind(&key)
            .bind(&blob)
            .execute(&harness.pools.writer)
            .await
            .unwrap();
    }
    expect_data(data.get("fake-rust", Area::Secrets, &key).await, None);
    let mut other = manifest.clone();
    other.id = "other-plugin".into();
    let loaded_other = runtime.load(&other, &path).await.unwrap();
    expect_data(
        data.restore_cookies("other-plugin", &loaded_other).await,
        (),
    );
    assert_eq!(loaded_other.export_cookies(), b"[]");

    let rotated_data = Arc::new(PluginDataStore::new(
        harness.pools.writer.clone(),
        Some([7; 32]),
    ));
    let rotated_runtime = cookie_runtime(&site, &harness, rotated_data.clone());
    let rotated = rotated_runtime.load(&manifest, &path).await.unwrap();
    expect_data(
        rotated_data.restore_cookies("fake-rust", &rotated).await,
        (),
    );
    assert_eq!(rotated.export_cookies(), b"[]");
    assert_eq!(
        data_blob(&harness, "fake-rust", "cookies", &key).await,
        Some(blob)
    );
}

#[tokio::test]
async fn without_a_key_cookies_are_live_only_until_the_runtime_restarts() {
    let harness = Harness::new(true).await;
    harness.seed_plugin("fake-rust").await;
    let site = FakeSite::start().await;
    let data = Arc::new(PluginDataStore::new(harness.pools.writer.clone(), None));
    let path = fixture_file(&harness);
    let manifest = komga_plugin::manifest::Manifest::parse(MANIFEST.as_bytes()).unwrap();
    {
        let runtime = cookie_runtime(&site, &harness, data.clone());
        let loaded = runtime.load(&manifest, &path).await.unwrap();
        let result = runtime.login(&loaded, &login_fields()).await;
        assert!(
            matches!(result, Err(CallError::Source(SourceError::Denied(_)))),
            "{result:?}"
        );
        assert!(runtime.detail(&loaded, "locked").await.is_ok());
        expect_data(data.persist_cookies("fake-rust", &loaded).await, ());
    }
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM plugin_data WHERE plugin_id='fake-rust'")
            .fetch_one(&harness.pools.reader)
            .await
            .unwrap();
    assert_eq!(rows, 0);
    let runtime = cookie_runtime(&site, &harness, data.clone());
    let loaded = runtime.load(&manifest, &path).await.unwrap();
    expect_data(data.restore_cookies("fake-rust", &loaded).await, ());
    assert_eq!(loaded.export_cookies(), b"[]");
    assert!(runtime.detail(&loaded, "locked").await.is_err());
    assert!(!site.received().is_empty());
}

#[tokio::test]
async fn restart_keeps_installed_version_access_enabled_and_usage() {
    let harness = Harness::new(true).await;
    let config = "[plugins]\nenabled = true";
    let server = RunningServer::start(&mut harness.command(config), harness.dir.path()).await;
    server
        .request(
            "POST",
            PLUGINS,
            Some(upload(MANIFEST, WASM, &[("consent", "true")])),
        )
        .await
        .ok();
    server.request("POST", TEST, None).await.ok();
    server
        .request(
            "PATCH",
            PLUGIN,
            Some(body(json!({"enabled": false, "access": "all"}))),
        )
        .await
        .ok();
    let before = server.request("GET", PLUGIN, None).await.ok();
    drop(server);

    let restarted = RunningServer::start(&mut harness.command(config), harness.dir.path()).await;
    let after = restarted.request("GET", PLUGIN, None).await.ok();
    for field in [
        "id",
        "version",
        "enabled",
        "access",
        "lastUsedAt",
        "installedAt",
    ] {
        assert_eq!(after[field], before[field], "{field}");
    }
    assert_eq!(after["enabled"], false);
    assert_eq!(after["access"], "all");
    assert!(after["lastUsedAt"].is_string());
    restarted
        .request("PATCH", PLUGIN, Some(body(json!({"enabled":true}))))
        .await
        .ok();
    assert_eq!(restarted.request("POST", TEST, None).await.ok()["count"], 2);
}

#[tokio::test]
async fn startup_removes_partial_directories_and_marks_missing_files_without_failing() {
    let harness = Harness::new(true).await;
    harness.seed_plugin("fake-rust").await;
    let partial = harness.plugins_dir().join(".tmp-fake-rust-stage");
    fs::create_dir_all(&partial).unwrap();
    fs::write(partial.join("plugin.wasm"), b"incomplete").unwrap();
    let compiled = harness.plugins_dir().join("compiled");
    fs::create_dir_all(&compiled).unwrap();
    let orphan = compiled.join(format!("{}-{}.cwasm", "0".repeat(64), "0".repeat(16)));
    fs::write(&orphan, b"incomplete").unwrap();
    let server = RunningServer::start(
        &mut harness.command("[plugins]\nenabled = true"),
        harness.dir.path(),
    )
    .await;
    assert!(
        !partial.exists(),
        "startup left a partial install directory"
    );
    assert!(!orphan.exists(), "startup left an orphan compiled artifact");
    let detail = server.request("GET", PLUGIN, None).await.ok();
    assert_eq!(detail["enabled"], false);
    assert!(detail["lastError"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(detail["lastErrorAt"].is_string());
    server.request("POST", TEST, None).await.error(None);
}

#[cfg(unix)]
#[tokio::test]
async fn install_rejects_a_symlinked_plugin_directory_without_writing_the_target() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    let outside = harness.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::create_dir_all(harness.plugins_dir()).unwrap();
    std::os::unix::fs::symlink(&outside, harness.plugins_dir().join("fake-rust")).unwrap();
    let result = admin(
        &app,
        "POST",
        PLUGINS,
        Some(upload(MANIFEST, WASM, &[("consent", "true")])),
    )
    .await;
    assert!(
        (400..500).contains(&result.status),
        "unsafe plugin path returned {}",
        result.status
    );
    assert!(harness.plugins_dir().join("fake-rust").is_symlink());
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    assert_eq!(plugin_count(&harness).await, 0);
}

#[tokio::test]
async fn simultaneous_identical_installs_leave_one_consistent_copy() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    let (first, second) = tokio::join!(
        admin(
            &app,
            "POST",
            PLUGINS,
            Some(upload(MANIFEST, WASM, &[("consent", "true")]))
        ),
        admin(
            &app,
            "POST",
            PLUGINS,
            Some(upload(MANIFEST, WASM, &[("consent", "true")]))
        ),
    );
    first.ok();
    second.ok();
    assert_eq!(plugin_count(&harness).await, 1);
    assert_eq!(compiled_count(&harness), 1);
    let bytes = fs::read(harness.plugins_dir().join("fake-rust/0.1.0/plugin.wasm")).unwrap();
    assert_eq!(bytes, WASM);
}

#[tokio::test]
async fn migration_0039_preserves_a_0038_database_and_cascades_plugin_data() {
    static MIGRATIONS: Migrator = sqlx::migrate!("../db/migrations");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("before-plugins.sqlite");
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
        .filter(|migration| migration.version <= 38)
    {
        old.apply(migration).await.unwrap();
    }
    let version: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&mut old)
        .await
        .unwrap();
    assert_eq!(version, 38);
    assert!(
        sqlx::query("SELECT id FROM plugin")
            .fetch_all(&mut old)
            .await
            .is_err()
    );
    sqlx::query("INSERT INTO global_pref(key,value) VALUES ('fixture-old-pref','preserved')")
        .execute(&mut old)
        .await
        .unwrap();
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
    assert!(version >= 39, "{version}");
    let pref: String =
        sqlx::query_scalar("SELECT value FROM global_pref WHERE key='fixture-old-pref'")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(pref, "preserved");
    sqlx::raw_sql(
        "INSERT INTO plugin_repo(id,url,name,public_key,serial,index_json,checked_at)
         VALUES ('repo','https://repo.test','fixture','key',7,'{}','2026-12-02T00:00:00Z');
         INSERT INTO plugin(id,kind,manifest,version,granted,repo_id)
         VALUES ('plug','source','{}','0.1.0','{}','repo');
         INSERT INTO plugin_data VALUES ('plug','storage','fixture',X'00');
         DELETE FROM plugin_repo WHERE id='repo';",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    let plugin: (Option<String>, String, bool) =
        sqlx::query_as("SELECT repo_id,access,enabled FROM plugin WHERE id='plug'")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
    assert_eq!(plugin, (None, "admin".into(), true));
    sqlx::query("DELETE FROM plugin WHERE id='plug'")
        .execute(&pools.writer)
        .await
        .unwrap();
    let data: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_data")
        .fetch_one(&pools.reader)
        .await
        .unwrap();
    assert_eq!(data, 0);
    pools.close().await;
}

#[tokio::test]
async fn empty_sections_fall_back_to_search_and_failures_never_disable_the_plugin() {
    let harness = Harness::new(true).await;
    let app = harness.app(None);
    admin(
        &app,
        "POST",
        PLUGINS,
        Some(upload(BAD_MANIFEST, BAD_WASM, &[("consent", "true")])),
    )
    .await
    .ok();
    let detail = format!("{PLUGINS}/bad");
    for failure in 1..=5 {
        let reply = admin(&app, "POST", &format!("{detail}/test"), None).await;
        let result = reply.empty_or_json();
        let kind = result["errorKind"]
            .as_str()
            .or_else(|| result["code"].as_str());
        assert_eq!(
            kind,
            Some("other"),
            "expected the error kind from fixture search"
        );
        let status = admin(&app, "GET", &detail, None).await.ok();
        assert_eq!(status["enabled"], true);
        assert_eq!(status["failures"], failure);
        assert_eq!(status["lastError"], "other");
        assert!(status["lastErrorAt"].is_string());
        assert!(!status.to_string().contains("unknown case"));
    }
}
