use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role, TsidGenerator};
use komga_db::{AuthRepo, DbPools};
use komga_server::auth::{BasicAuthCache, sha512_hex};
use komga_server::{AppState, build_app_router};
use serde_json::Value;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use tower::ServiceExt;

async fn setup_test_app(
    max_failures: u32,
    lockout_secs: u64,
    web_dir: &Path,
) -> (axum::Router, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.sqlite");
    let mut cfg = AppConfig::default();
    cfg.database.path = db_path;
    cfg.server.web_dist_dir = web_dir.to_path_buf();
    cfg.auth.basic_cache_ttl_secs = 60;
    cfg.auth.rate_limit_window_secs = 300;
    cfg.auth.rate_limit_max_failures = max_failures;
    cfg.auth.rate_limit_lockout_secs = lockout_secs;

    let pools = DbPools::connect(&cfg.database).await.unwrap();
    let state = AppState::new(cfg, pools);
    let app = build_app_router(state.clone());
    (app, state, dir)
}

fn build_temp_web_dist() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(
        dir.path().join("index.html"),
        "<!doctype html><html><body>komga-rs M1</body></html>",
    )
    .unwrap();
    let js_name = "index-abc12345.js";
    fs::write(assets.join(js_name), "console.log('komga-rs');").unwrap();
    (dir, js_name.to_string())
}

fn basic_header(email: &str, password: &str) -> String {
    let encoded = B64_STANDARD.encode(format!("{email}:{password}"));
    format!("Basic {encoded}")
}

#[tokio::test]
async fn health_and_static_cache_headers_work() {
    let (web_dir, js_name) = build_temp_web_dist();
    let (app, _state, _db_dir) = setup_test_app(5, 60, web_dir.path()).await;

    // 1. /api/health returns 200 OK
    let resp = app
        .clone()
        .oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["db"], "ok");

    // 2. /, /index.html and SPA fallback return Cache-Control: no-store
    for path in ["/", "/index.html", "/libraries/0MQ8HABZM8Z20/series"] {
        let resp = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "path={path}");
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store"),
            "path={path}"
        );
    }

    // 3. Hashed /assets/* returns immutable 1-year Cache-Control
    let asset_uri = format!("/assets/{js_name}");
    let resp = app
        .clone()
        .oneshot(Request::get(&asset_uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );

    // 4. Unknown /api/* /opds/* /sse/* must return 404 (not SPA index.html)
    for missing in [
        "/api/does-not-exist",
        "/opds/v1.2/missing",
        "/sse/v1/missing",
    ] {
        let resp = app
            .clone()
            .oneshot(Request::get(missing).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "missing={missing}");
    }
}

#[tokio::test]
async fn legacy_bcrypt_basic_cookie_apikey_and_cache_invalidation() {
    let (web_dir, _) = build_temp_web_dist();
    let (app, state, _db_dir) = setup_test_app(5, 60, web_dir.path()).await;
    let tsid = TsidGenerator::new(1);

    // Seed an admin user with a Komga-style raw $2a$10$ bcrypt hash (no "{bcrypt}" prefix)
    let admin_id = tsid.next_id();
    let raw_bcrypt = bcrypt::hash("secret-komga-123", 4).unwrap();
    assert!(raw_bcrypt.starts_with("$2"));

    state
        .auth_repo
        .create_user(
            &admin_id,
            "admin@example.com",
            &raw_bcrypt,
            &[Role::Admin, Role::FileDownload, Role::PageStreaming],
            true,
        )
        .await
        .unwrap();

    // Seed a legacy-compatible API key (DB stores 128-char lowercase SHA-512 hex)
    let raw_api_key = "3b7c8a1f9e4d4c2a8b7f1e2d3c4b5a6f";
    let key_hash = sha512_hex(raw_api_key);
    assert_eq!(key_hash.len(), 128);
    state
        .auth_repo
        .insert_api_key(&tsid.next_id(), &admin_id, &key_hash, "mihon-test")
        .await
        .unwrap();

    // 1. Unauthenticated /api/v2/users/me -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. X-API-Key works AND does NOT set KOMGA-SESSION cookie
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header("X-API-Key", raw_api_key)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get(header::SET_COOKIE).is_none());

    // 3. Basic Auth verifies raw bcrypt, upgrades to argon2id, populates SHA-256 Basic cache, and issues KOMGA-SESSION cookie
    let basic_val = basic_header("admin@example.com", "secret-komga-123");
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header(header::AUTHORIZATION, &basic_val)
                .header("x-forwarded-for", "10.0.0.10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("Basic Auth should set KOMGA-SESSION cookie")
        .to_str()
        .unwrap()
        .to_string();
    let session_cookie = set_cookie.split(';').next().unwrap().to_string();
    assert!(session_cookie.starts_with("KOMGA-SESSION="));

    // Verify lazy upgrade from $2* to $argon2id$
    let updated_rec = state
        .auth_repo
        .find_by_id(&admin_id)
        .await
        .unwrap()
        .unwrap();
    assert!(updated_rec.password_hash.starts_with("$argon2id$"));

    // Verify cache key is SHA-256 digest of Authorization header (contains 1 entry)
    assert_eq!(state.basic_cache.len(), 1);
    let cache_key = BasicAuthCache::key_for_header(&basic_val);
    assert_eq!(
        state.basic_cache.get(&cache_key).as_deref(),
        Some(admin_id.as_str())
    );

    // 4. Subsequent request using only the KOMGA-SESSION Cookie works (Mihon tracker CookieJar flow)
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header(header::COOKIE, &session_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 5. Password change (requires currentPassword) immediately purges Basic cache and sessions
    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/rr/v1/auth/password")
                .header(header::COOKIE, &session_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"currentPassword":"wrong","newPassword":"new-secret-456"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/rr/v1/auth/password")
                .header(header::COOKIE, &session_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"currentPassword":"secret-komga-123","newPassword":"new-secret-456"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(state.basic_cache.is_empty());

    // Old Basic header and old Session cookie must both fail immediately after password change
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header(header::AUTHORIZATION, &basic_val)
                .header("x-forwarded-for", "10.0.0.10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header(header::COOKIE, &session_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 6. Disabling or deleting a secondary user also purges their Basic cache & sessions immediately
    let reader_id = tsid.next_id();
    let reader_hash = komga_server::auth::hash_password_argon2("reader-pass").unwrap();
    state
        .auth_repo
        .create_user(
            &reader_id,
            "reader@example.com",
            &reader_hash,
            &[Role::PageStreaming],
            true,
        )
        .await
        .unwrap();

    let reader_basic = basic_header("reader@example.com", "reader-pass");
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header(header::AUTHORIZATION, &reader_basic)
                .header("x-forwarded-for", "10.0.0.11")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(state.basic_cache.len(), 1);

    // Admin disables reader -> Basic cache must clear immediately
    let new_admin_basic = basic_header("admin@example.com", "new-secret-456");
    let resp = app
        .clone()
        .oneshot(
            Request::patch(format!("/api/rr/v1/admin/users/{reader_id}/disabled"))
                .header(header::AUTHORIZATION, &new_admin_basic)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", "10.0.0.10")
                .body(Body::from(r#"{"disabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(
        state
            .basic_cache
            .get(&BasicAuthCache::key_for_header(&reader_basic))
            .is_none()
    );

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header(header::AUTHORIZATION, &reader_basic)
                .header("x-forwarded-for", "10.0.0.11")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Re-enable, populate cache again, then delete user -> cache cleared again
    state
        .auth_repo
        .set_disabled(&reader_id, false)
        .await
        .unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me")
                .header(header::AUTHORIZATION, &reader_basic)
                .header("x-forwarded-for", "10.0.0.99")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/rr/v1/admin/users/{reader_id}"))
                .header(header::AUTHORIZATION, &new_admin_basic)
                .header("x-forwarded-for", "10.0.0.10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(
        state
            .basic_cache
            .get(&BasicAuthCache::key_for_header(&reader_basic))
            .is_none()
    );
}

#[tokio::test]
async fn login_rate_limiter_locks_and_blocks_even_correct_password() {
    let (web_dir, _) = build_temp_web_dist();
    let (app, state, _db_dir) = setup_test_app(3, 600, web_dir.path()).await;
    let tsid = TsidGenerator::new(2);
    let peer: SocketAddr = "203.0.113.5:43210".parse().unwrap();

    let uid = tsid.next_id();
    let hash = komga_server::auth::hash_password_argon2("right-password").unwrap();
    state
        .auth_repo
        .create_user(&uid, "user@example.com", &hash, &[Role::Admin], true)
        .await
        .unwrap();

    for (password, expected) in [
        ("wrong-password", StatusCode::UNAUTHORIZED),
        ("wrong-password", StatusCode::UNAUTHORIZED),
        ("wrong-password", StatusCode::TOO_MANY_REQUESTS),
        ("right-password", StatusCode::TOO_MANY_REQUESTS),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::get("/api/v2/users/me")
                    .header(
                        header::AUTHORIZATION,
                        basic_header("user@example.com", password),
                    )
                    .extension(ConnectInfo(peer))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), expected);
        assert!(!resp.headers().contains_key("x-rr-captcha-required"));
        assert_eq!(
            resp.headers().contains_key(header::RETRY_AFTER),
            expected == StatusCode::TOO_MANY_REQUESTS
        );
        assert!(state.basic_cache.is_empty());
    }

    // Verify failure attempts were persisted to `login_attempt` table
    let repo_count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM login_attempt WHERE success = 0")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(repo_count.0, 3);
    assert!(state.basic_cache.is_empty());
    let _ = AuthRepo::new(state.pools.clone());
}

const LOGIN_EMAIL: &str = "login-test@example.test";
const LOGIN_PASSWORD: &str = "test-password";

async fn setup_client_ip_test(auth_toml: &str) -> (axum::Router, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("test.toml");
    fs::write(&config_path, format!("[auth]\n{auth_toml}")).unwrap();
    let mut config = AppConfig::load(Some(&config_path)).unwrap();
    config.database.path = dir.path().join("test.sqlite");
    config.auth.rate_limit_max_failures = 2;
    config.auth.upgrade_legacy_bcrypt = false;
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    let hash = bcrypt::hash(LOGIN_PASSWORD, 4).unwrap();
    state
        .auth_repo
        .create_user("login-test", LOGIN_EMAIL, &hash, &[], true)
        .await
        .unwrap();

    (build_app_router(state.clone()), state, dir)
}

async fn login_from(
    app: &axum::Router,
    peer: &str,
    email: &str,
    password: &str,
    forwarded_for: &[&str],
) -> StatusCode {
    let peer: SocketAddr = peer.parse().unwrap();
    let mut req = Request::get("/api/v2/users/me")
        .header(header::AUTHORIZATION, basic_header(email, password))
        .extension(ConnectInfo(peer));
    for value in forwarded_for {
        req = req.header("x-forwarded-for", *value);
    }
    app.clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn direct_login_keeps_the_same_rate_limit_when_forwarded_for_changes() {
    let (app, _, _dir) = setup_client_ip_test("").await;
    let peer = "198.51.100.10:40000";
    let first = login_from(&app, peer, LOGIN_EMAIL, "wrong", &["192.0.2.1"]).await;
    let second = login_from(&app, peer, LOGIN_EMAIL, "wrong", &["192.0.2.2"]).await;
    assert_eq!(first, StatusCode::UNAUTHORIZED);
    assert_eq!(second, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn direct_login_cannot_attribute_failures_to_another_peer() {
    let (app, _, _dir) = setup_client_ip_test("").await;
    for _ in 0..2 {
        login_from(
            &app,
            "198.51.100.10:40000",
            LOGIN_EMAIL,
            "wrong",
            &["198.51.100.20"],
        )
        .await;
    }
    let other_peer = login_from(
        &app,
        "198.51.100.20:40000",
        LOGIN_EMAIL,
        LOGIN_PASSWORD,
        &["198.51.100.20"],
    )
    .await;
    assert_eq!(other_peer, StatusCode::OK);
}

#[tokio::test]
async fn login_with_no_forwarding_header_keeps_lockout_local_to_the_peer() {
    let (app, _, _dir) = setup_client_ip_test("").await;
    for n in 0..4 {
        let email = format!("unregistered-{n}@example.test");
        let status = login_from(&app, "198.51.100.10:40000", &email, "wrong", &[]).await;
        let expected = if n == 3 {
            StatusCode::TOO_MANY_REQUESTS
        } else {
            StatusCode::UNAUTHORIZED
        };
        assert_eq!(status, expected);
    }

    let locked_peer = login_from(
        &app,
        "198.51.100.10:40001",
        LOGIN_EMAIL,
        LOGIN_PASSWORD,
        &[],
    )
    .await;
    let other_peer = login_from(
        &app,
        "198.51.100.20:40000",
        LOGIN_EMAIL,
        LOGIN_PASSWORD,
        &[],
    )
    .await;
    assert_eq!(locked_peer, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(other_peer, StatusCode::OK);
}

#[tokio::test]
async fn trusted_peer_uses_rightmost_untrusted_address_across_forwarding_headers() {
    let (app, state, _dir) =
        setup_client_ip_test(r#"trusted_proxies = ["192.0.2.0/24", "2001:db8:1::/48"]"#).await;
    let status = login_from(
        &app,
        "[2001:db8:1::2]:40000",
        LOGIN_EMAIL,
        LOGIN_PASSWORD,
        &[
            "198.51.100.20, 2001:0db8:0002::1",
            "192.0.2.5, 2001:db8:1::1",
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let client_ip: String = sqlx::query_scalar("SELECT client_ip FROM login_attempt")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(client_ip, "2001:db8:2::1");
}
