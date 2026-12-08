use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role};
use komga_db::DbPools;
use komga_server::auth::{sha256_hex, sha512_hex};
use komga_server::{AppState, build_app_router};
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};
use tower::ServiceExt;

const USER_ID: &str = "session-test-user";
const EMAIL: &str = "reader@example.test";
const PASSWORD: &str = "reader-test-password";

async fn setup() -> (Router, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = dir.path().join("test.sqlite");
    config.auth.upgrade_legacy_bcrypt = false;
    config.auth.rate_limit_max_failures = 1;
    let pools = DbPools::connect(&config.database).await.unwrap();
    let state = AppState::new(config, pools);
    create_reader(&state, USER_ID, EMAIL).await;
    (build_app_router(state.clone()), state, dir)
}

async fn create_reader(state: &AppState, id: &str, email: &str) {
    let hash = bcrypt::hash(PASSWORD, 4).unwrap();
    state
        .auth_repo
        .create_user(id, email, &hash, &[Role::PageStreaming], true)
        .await
        .unwrap();
}

async fn me(app: &Router, basic: Option<(&str, &str)>, cookie: Option<&str>) -> Response {
    let peer: SocketAddr = "203.0.113.5:43210".parse().unwrap();
    let mut req = Request::get("/api/v2/users/me").extension(ConnectInfo(peer));
    if let Some((email, password)) = basic {
        let credentials = STANDARD.encode(format!("{email}:{password}"));
        req = req.header(header::AUTHORIZATION, format!("Basic {credentials}"));
    }
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    app.clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn login(app: &Router) -> String {
    let response = me(app, Some((EMAIL, PASSWORD)), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split_once(';')
        .unwrap()
        .0
        .to_owned()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test]
async fn basic_reuses_cookie_across_one_hundred_requests_without_cache() {
    let (app, state, _dir) = setup().await;
    let cookie = login(&app).await;
    // A cache miss on the first reused request reproduces the post-TTL case without waiting.
    state.basic_cache.invalidate_user(USER_ID);

    for _ in 0..100 {
        let response = me(&app, Some((EMAIL, PASSWORD)), Some(&cookie)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }

    let response = me(
        &app,
        Some(("READER@EXAMPLE.TEST", "wrong-password")),
        Some(&cookie),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(state.basic_cache.len(), 0);
    let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    let attempts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM login_attempt")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(sessions, 1);
    assert_eq!(attempts, 1);
}

#[tokio::test]
async fn a_second_browser_gets_a_cookie_when_basic_auth_is_cached() {
    let (app, state, _dir) = setup().await;
    let first = login(&app).await;
    assert_eq!(state.basic_cache.len(), 1);

    let second = login(&app).await;
    assert_ne!(first, second);
    assert_eq!(me(&app, None, Some(&second)).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn basic_with_another_users_cookie_checks_the_password() {
    let (app, state, _dir) = setup().await;
    const OTHER_EMAIL: &str = "other@example.test";
    create_reader(&state, "other-test-user", OTHER_EMAIL).await;
    let cookie = login(&app).await;

    let response = me(&app, Some((OTHER_EMAIL, PASSWORD)), Some(&cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().contains_key(header::SET_COOKIE));
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["email"], OTHER_EMAIL);

    let response = me(&app, Some((OTHER_EMAIL, "wrong-password")), Some(&cookie)).await;
    // The test's one-failure threshold locks the account as soon as the password fails.
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let attempts: Vec<i64> =
        sqlx::query_scalar("SELECT success FROM login_attempt WHERE account_lower = ? ORDER BY id")
            .bind(OTHER_EMAIL)
            .fetch_all(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(attempts, [1, 0]);
}

#[tokio::test]
async fn ip_lock_blocks_password_checks_but_allows_sessions_and_cached_basic() {
    let (app, _state, _dir) = setup().await;
    let cookie = login(&app).await;
    for account in ["first@example.test", "second@example.test"] {
        let response = me(&app, Some((account, "wrong-password")), None).await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    assert_eq!(
        me(&app, Some((EMAIL, "wrong-password")), None)
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(me(&app, None, Some(&cookie)).await.status(), StatusCode::OK);
    assert_eq!(
        me(&app, Some((EMAIL, "wrong-password")), Some(&cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        me(&app, Some((EMAIL, PASSWORD)), None).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn session_renewal_updates_expiry_only_when_due() {
    let (app, state, _dir) = setup().await;
    let cookie = login(&app).await;
    let token_hash = sha256_hex(cookie.strip_prefix("KOMGA-SESSION=").unwrap());
    let ttl = state.config.auth.session_ttl_secs as i64;

    for basic in [None, Some((EMAIL, "wrong-password"))] {
        let before = unix_now();
        sqlx::query("UPDATE session SET expires_at = ? WHERE token_hash = ?")
            .bind(before + 60)
            .bind(&token_hash)
            .execute(&state.pools.writer)
            .await
            .unwrap();

        assert_eq!(
            me(&app, basic, Some(&cookie)).await.status(),
            StatusCode::OK
        );
        let renewed = session_expiry(&state, &token_hash).await;
        assert!((before + ttl..=unix_now() + ttl).contains(&renewed));
    }

    let recent_expiry = unix_now() + ttl - 120;
    sqlx::query("UPDATE session SET expires_at = ? WHERE token_hash = ?")
        .bind(recent_expiry)
        .bind(&token_hash)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    assert_eq!(me(&app, None, Some(&cookie)).await.status(), StatusCode::OK);
    assert_eq!(session_expiry(&state, &token_hash).await, recent_expiry);
}

async fn session_expiry(state: &AppState, token_hash: &str) -> i64 {
    sqlx::query_scalar("SELECT expires_at FROM session WHERE token_hash = ?")
        .bind(token_hash)
        .fetch_one(&state.pools.reader)
        .await
        .unwrap()
}

#[tokio::test]
async fn disabled_user_cannot_authenticate_with_a_cookie() {
    let (app, state, _dir) = setup().await;
    let cookie = login(&app).await;
    assert_eq!(me(&app, None, Some(&cookie)).await.status(), StatusCode::OK);

    // Keep the stored session to exercise the disabled-user check even with a stale row.
    sqlx::query(r#"UPDATE "user" SET disabled = 1 WHERE id = ?"#)
        .bind(USER_ID)
        .execute(&state.pools.writer)
        .await
        .unwrap();
    assert_eq!(
        me(&app, None, Some(&cookie)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        me(&app, Some((EMAIL, PASSWORD)), Some(&cookie))
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn cleanup_removes_expired_sessions_and_old_attempts_in_batches() {
    let (_app, state, _dir) = setup().await;
    let now = unix_now();
    let retention_days = 12;
    let cutoff = now - i64::from(retention_days) * 86_400;
    // Each table has more than one batch of rows to delete.
    sqlx::query(
        "WITH RECURSIVE seed(n) AS (
             SELECT 1 UNION ALL SELECT n + 1 FROM seed WHERE n < 5001
         )
         INSERT INTO session (token_hash, user_id, expires_at)
         SELECT 'expired-' || n, ?, ? FROM seed",
    )
    .bind(USER_ID)
    .bind(now - 1)
    .execute(&state.pools.writer)
    .await
    .unwrap();
    state
        .auth_repo
        .create_session("expires-now", USER_ID, now)
        .await
        .unwrap();
    state
        .auth_repo
        .create_session("keep-session", USER_ID, now + 1)
        .await
        .unwrap();

    sqlx::query(
        "WITH RECURSIVE seed(n) AS (
             SELECT 1 UNION ALL SELECT n + 1 FROM seed WHERE n < 5001
         )
         INSERT INTO login_attempt (client_ip, account_lower, success, attempted_at)
         SELECT '203.0.113.5', ?, n % 2, ? FROM seed",
    )
    .bind(EMAIL)
    .bind(cutoff - 1)
    .execute(&state.pools.writer)
    .await
    .unwrap();
    for attempted_at in [cutoff, now] {
        state
            .auth_repo
            .record_login_attempt("203.0.113.5", EMAIL, false, attempted_at)
            .await
            .unwrap();
    }

    let deleted = state
        .auth_repo
        .cleanup_expired_auth(now, retention_days)
        .await
        .unwrap();
    assert_eq!(deleted, (5002, 5001, 0));
    let sessions: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM session")
        .fetch_all(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(sessions, ["keep-session"]);
    let attempts: Vec<i64> =
        sqlx::query_scalar("SELECT attempted_at FROM login_attempt ORDER BY attempted_at")
            .fetch_all(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(attempts, [cutoff, now]);
    assert_eq!(
        state
            .auth_repo
            .cleanup_expired_auth(now, retention_days)
            .await
            .unwrap(),
        (0, 0, 0)
    );
}

#[tokio::test]
async fn cleanup_retains_authentication_activity_for_one_calendar_month() {
    let (_app, state, _dir) = setup().await;
    let now = 1_711_886_400; // 2024-03-31 12:00:00 UTC
    sqlx::query(
        "WITH RECURSIVE seed(n) AS (
             SELECT 1 UNION ALL SELECT n + 1 FROM seed WHERE n < 5001
         )
         INSERT INTO authentication_activity (success, date_time)
         SELECT n % 2, '2024-02-29 11:59:59.999' FROM seed",
    )
    .execute(&state.pools.writer)
    .await
    .unwrap();
    for date in ["2024-02-29 12:00:00.000", "2024-02-29 12:00:00.001"] {
        sqlx::query("INSERT INTO authentication_activity (success, date_time) VALUES (0, ?)")
            .bind(date)
            .execute(&state.pools.writer)
            .await
            .unwrap();
    }

    assert_eq!(
        state.auth_repo.cleanup_expired_auth(now, 12).await.unwrap(),
        (0, 0, 5001)
    );

    let dates: Vec<String> =
        sqlx::query_scalar("SELECT date_time FROM authentication_activity ORDER BY date_time")
            .fetch_all(&state.pools.reader)
            .await
            .unwrap();
    assert_eq!(dates.len(), 2);
    assert_eq!(
        dates,
        ["2024-02-29 12:00:00.000", "2024-02-29 12:00:00.001"]
    );
}

async fn remember_login(app: &Router) -> (String, String) {
    let credentials = STANDARD.encode(format!("{EMAIL}:{PASSWORD}"));
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me?remember-me=true")
                .header(header::AUTHORIZATION, format!("Basic {credentials}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    (
        cookie(&response, "komga-remember-me").expect("remember-me=true must issue a cookie"),
        cookie(&response, "KOMGA-SESSION").unwrap(),
    )
}

fn cookie(response: &Response, name: &str) -> Option<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok()?.split(';').next())
        .find(|value| value.split_once('=').is_some_and(|(key, _)| key == name))
        .map(str::to_owned)
}

#[tokio::test]
async fn remember_me_replaces_an_expired_session_and_records_login() {
    let (app, state, _dir) = setup().await;
    assert!(
        cookie(
            &me(&app, Some((EMAIL, PASSWORD)), None).await,
            "komga-remember-me"
        )
        .is_none()
    );
    let (remember, session) = remember_login(&app).await;
    sqlx::query("UPDATE session SET expires_at=0")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v1/libraries")
                .header(header::COOKIE, format!("{session}; {remember}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let replacement = cookie(&response, "KOMGA-SESSION").unwrap();
    assert_ne!(replacement, session);
    assert_eq!(
        me(&app, None, Some(&replacement)).await.status(),
        StatusCode::OK
    );
    let sources: Vec<String> = sqlx::query_scalar(
        "SELECT source FROM authentication_activity WHERE user_id=? ORDER BY id",
    )
    .bind(USER_ID)
    .fetch_all(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(sources, ["Password", "RememberMe"]);

    let logout = app
        .clone()
        .oneshot(
            Request::post("/api/logout")
                .header(header::COOKIE, format!("{replacement}; {remember}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        cookie(&logout, "komga-remember-me").as_deref(),
        Some("komga-remember-me=")
    );
    assert!(
        logout
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|value| {
                let value = value.to_str().unwrap();
                value.starts_with("komga-remember-me=;") && value.contains("Max-Age=0")
            })
    );
}

#[tokio::test]
async fn remember_me_invalidates_after_password_key_disable_and_delete() {
    let (app, state, _dir) = setup().await;
    let (before_password, _) = remember_login(&app).await;
    let replacement_hash = bcrypt::hash(PASSWORD, 4).unwrap();
    state
        .auth_repo
        .change_password(USER_ID, None, &replacement_hash)
        .await
        .unwrap();
    assert_eq!(
        me(&app, None, Some(&before_password)).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let (before_key, _) = remember_login(&app).await;
    state
        .auth_repo
        .create_user(
            "admin",
            "w9-admin@example.invalid",
            &replacement_hash,
            &[Role::Admin],
            true,
        )
        .await
        .unwrap();
    let credentials = STANDARD.encode(format!("w9-admin@example.invalid:{PASSWORD}"));
    let settings = app
        .clone()
        .oneshot(
            Request::patch("/api/v1/settings")
                .header(header::AUTHORIZATION, format!("Basic {credentials}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"rememberMeDurationDays":2,"renewRememberMeKey":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(settings.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        me(&app, None, Some(&before_key)).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let response = app
        .clone()
        .oneshot(
            Request::get("/api/v2/users/me?remember-me=true")
                .header(
                    header::AUTHORIZATION,
                    format!("Basic {}", STANDARD.encode(format!("{EMAIL}:{PASSWORD}"))),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let remember = cookie(&response, "komga-remember-me").unwrap();
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|value| value.to_str().unwrap().starts_with(&remember)
                && value.to_str().unwrap().contains("Max-Age=172800"))
    );
    state.auth_repo.set_disabled(USER_ID, true).await.unwrap();
    assert_eq!(
        me(&app, None, Some(&remember)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    state.auth_repo.delete_user(USER_ID).await.unwrap();
    assert_eq!(
        me(&app, None, Some(&remember)).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn remember_me_uses_secure_cookies_only_for_a_secure_request() {
    let (app, mut state, _dir) = setup().await;
    let credentials = STANDARD.encode(format!("{EMAIL}:{PASSWORD}"));
    let peer: SocketAddr = "203.0.113.5:43210".parse().unwrap();
    let request = || {
        Request::get("/api/v2/users/me?remember-me=true")
            .extension(ConnectInfo(peer))
            .header("x-forwarded-proto", "https")
            .header(header::AUTHORIZATION, format!("Basic {credentials}"))
            .body(Body::empty())
            .unwrap()
    };
    let attributes = |response: &Response| {
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .find_map(|value| {
                let value = value.to_str().ok()?;
                value
                    .strip_prefix("komga-remember-me=")
                    .and_then(|value| value.split_once(';'))
                    .map(|(_, attributes)| attributes.to_owned())
            })
            .unwrap()
    };
    let response = app.oneshot(request()).await.unwrap();
    let plain = attributes(&response);
    assert!(plain.contains("HttpOnly") && plain.contains("Path=/") && plain.contains("Expires="));
    assert!(!plain.contains("Secure"));
    std::sync::Arc::make_mut(&mut state.config)
        .auth
        .trusted_proxies = vec!["203.0.113.0/24".parse().unwrap()];
    let response = build_app_router(state).oneshot(request()).await.unwrap();
    assert!(attributes(&response).contains("Secure"));
}

const ADMIN_EMAIL: &str = "admin@example.test";
const READER_KEY: &str = "fixture-reader-key";

async fn create_admin(state: &AppState) {
    let hash = bcrypt::hash(PASSWORD, 4).unwrap();
    state
        .auth_repo
        .create_user("admin", ADMIN_EMAIL, &hash, &[Role::Admin], true)
        .await
        .unwrap();
}

async fn create_key(state: &AppState) {
    state
        .auth_repo
        .insert_api_key("reader-key", USER_ID, &sha512_hex(READER_KEY), "reader")
        .await
        .unwrap();
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    credential: (&str, &str),
    body: Option<&str>,
) -> Response {
    let peer: SocketAddr = "203.0.113.5:43210".parse().unwrap();
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(peer))
        .header(credential.0, credential.1);
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_owned()));
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

async fn json_body(response: Response) -> serde_json::Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn basic(email: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{email}:{PASSWORD}")))
}

const LOGOUT_OTHERS: &str = "/api/rr/v1/auth/logout-others";

#[tokio::test]
async fn logout_others_keeps_this_browser_and_the_api_keys() {
    let (app, state, _dir) = setup().await;
    create_key(&state).await;
    create_reader(&state, "bystander", "bystander@example.test").await;
    let bystander = me(&app, Some(("bystander@example.test", PASSWORD)), None).await;
    let bystander = cookie(&bystander, "KOMGA-SESSION").unwrap();
    let (other_remember, other_session) = remember_login(&app).await;
    let (own_remember, own_session) = remember_login(&app).await;

    let own = format!("{own_session}; {own_remember}");
    let response = send(&app, "POST", LOGOUT_OTHERS, ("cookie", &own), None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(cookie(&response, "KOMGA-SESSION").is_none());
    let renewed = cookie(&response, "komga-remember-me").unwrap();
    assert_ne!(renewed, own_remember);

    for (stale, status) in [
        (&own_session, StatusCode::OK),
        (&renewed, StatusCode::OK),
        (&bystander, StatusCode::OK),
        (&other_session, StatusCode::UNAUTHORIZED),
        (&other_remember, StatusCode::UNAUTHORIZED),
        (&own_remember, StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(me(&app, None, Some(stale)).await.status(), status);
    }
    let by_key = send(
        &app,
        "GET",
        "/api/v2/users/me",
        ("x-api-key", READER_KEY),
        None,
    )
    .await;
    assert_eq!(by_key.status(), StatusCode::OK);
}

#[tokio::test]
async fn logout_others_needs_a_live_browser_session() {
    let (app, state, _dir) = setup().await;
    create_key(&state).await;
    let first = login(&app).await;
    let second = login(&app).await;

    let by_key = send(&app, "POST", LOGOUT_OTHERS, ("x-api-key", READER_KEY), None).await;
    assert_eq!(by_key.status(), StatusCode::FORBIDDEN);
    assert_eq!(me(&app, None, Some(&first)).await.status(), StatusCode::OK);

    let response = send(&app, "POST", LOGOUT_OTHERS, ("cookie", &first), None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(cookie(&response, "komga-remember-me").is_none());
    let response = send(&app, "POST", LOGOUT_OTHERS, ("cookie", &second), None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(me(&app, None, Some(&first)).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn logout_others_ignores_another_users_remember_cookie() {
    let (app, state, _dir) = setup().await;
    let (foreign, _) = remember_login(&app).await;
    create_reader(&state, "bystander", "bystander@example.test").await;
    let session = me(&app, Some(("bystander@example.test", PASSWORD)), None).await;
    let session = cookie(&session, "KOMGA-SESSION").unwrap();

    let both = format!("{session}; {foreign}");
    let response = send(&app, "POST", LOGOUT_OTHERS, ("cookie", &both), None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(cookie(&response, "komga-remember-me").is_none());
    assert_eq!(
        me(&app, None, Some(&foreign)).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn api_key_use_is_listed_and_written_at_most_once_per_interval() {
    let (app, state, _dir) = setup().await;
    create_key(&state).await;
    let session = login(&app).await;
    const USE: &str = "/api/rr/v1/auth/api-keys";
    const ME: &str = "/api/v2/users/me";
    let stored = async || -> Option<String> {
        sqlx::query_scalar("SELECT last_used_at FROM api_key WHERE id='reader-key'")
            .fetch_one(&state.pools.reader)
            .await
            .unwrap()
    };
    let age = async |modifier: &str| {
        sqlx::query("UPDATE api_key SET last_used_at=strftime('%Y-%m-%dT%H:%M:%fZ','now',?)")
            .bind(modifier)
            .execute(&state.pools.writer)
            .await
            .unwrap();
    };

    let listed = json_body(send(&app, "GET", USE, ("cookie", &session), None).await).await;
    assert_eq!(
        listed,
        serde_json::json!([{"id": "reader-key", "lastUsedAt": null}])
    );
    send(&app, "GET", ME, ("x-api-key", READER_KEY), None).await;
    let listed = json_body(send(&app, "GET", USE, ("cookie", &session), None).await).await;
    assert_eq!(listed[0]["lastUsedAt"].as_str(), stored().await.as_deref());
    assert!(listed[0]["lastUsedAt"].is_string());

    age("-4 minutes").await;
    let recent = stored().await;
    send(&app, "GET", ME, ("x-api-key", READER_KEY), None).await;
    assert_eq!(stored().await, recent);
    age("-6 minutes").await;
    let old = stored().await;
    send(&app, "GET", ME, ("x-api-key", READER_KEY), None).await;
    assert_ne!(stored().await, old);

    // Without a stored time the list falls back to the login history.
    sqlx::query("UPDATE api_key SET last_used_at=NULL")
        .execute(&state.pools.writer)
        .await
        .unwrap();
    let listed = json_body(send(&app, "GET", USE, ("cookie", &session), None).await).await;
    assert!(listed[0]["lastUsedAt"].is_string());

    create_reader(&state, "bystander", "bystander@example.test").await;
    let basic = basic("bystander@example.test");
    let listed = json_body(send(&app, "GET", USE, ("authorization", &basic), None).await).await;
    assert_eq!(listed, serde_json::json!([]));
}

#[tokio::test]
async fn admin_changes_an_email_and_ends_that_users_logins() {
    let (app, state, _dir) = setup().await;
    create_admin(&state).await;
    create_key(&state).await;
    let (remember, session) = remember_login(&app).await;
    let path = format!("/api/rr/v1/admin/users/{USER_ID}/email");
    let admin = basic(ADMIN_EMAIL);
    let reader = basic(EMAIL);
    let change = async |credential: (&str, &str), path: &str, email: &str| {
        let body = serde_json::json!({ "email": email }).to_string();
        send(&app, "PATCH", path, credential, Some(&body))
            .await
            .status()
    };
    let by_admin = ("authorization", admin.as_str());

    let missing = "/api/rr/v1/admin/users/missing/email";
    let own = "/api/rr/v1/admin/users/admin/email";
    for (credential, path, email, status) in [
        (
            ("authorization", reader.as_str()),
            path.as_str(),
            "new@example.test",
            StatusCode::FORBIDDEN,
        ),
        (
            ("x-api-key", READER_KEY),
            path.as_str(),
            "new@example.test",
            StatusCode::FORBIDDEN,
        ),
        (
            by_admin,
            path.as_str(),
            "ADMIN@example.test",
            StatusCode::BAD_REQUEST,
        ),
        (
            by_admin,
            path.as_str(),
            "not-an-email",
            StatusCode::BAD_REQUEST,
        ),
        (by_admin, missing, "new@example.test", StatusCode::NOT_FOUND),
        (by_admin, own, "new@example.test", StatusCode::BAD_REQUEST),
        // Saving the same address changes nothing and keeps the logins.
        (by_admin, path.as_str(), EMAIL, StatusCode::NO_CONTENT),
    ] {
        assert_eq!(change(credential, path, email).await, status);
    }
    assert_eq!(
        me(&app, None, Some(&session)).await.status(),
        StatusCode::OK
    );

    let changed = change(by_admin, &path, " new@example.test ").await;
    assert_eq!(changed, StatusCode::NO_CONTENT);
    for stale in [&session, &remember] {
        assert_eq!(
            me(&app, None, Some(stale)).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    // One failure reaches this fixture's lockout limit, so the status is 429.
    assert_eq!(
        me(&app, Some((EMAIL, PASSWORD)), None).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let by_key = send(
        &app,
        "GET",
        "/api/v2/users/me",
        ("x-api-key", READER_KEY),
        None,
    )
    .await;
    assert_eq!(json_body(by_key).await["email"], "new@example.test");
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM authentication_activity WHERE user_id=? AND email=?",
    )
    .bind(USER_ID)
    .bind(EMAIL)
    .fetch_one(&state.pools.reader)
    .await
    .unwrap();
    assert_eq!(left, 0);

    // The old address coming back does not revive the old cookie.
    state
        .auth_repo
        .change_email(USER_ID, EMAIL, "another-salt")
        .await
        .unwrap();
    assert_eq!(
        me(&app, None, Some(&remember)).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn startup_settings_are_read_only_and_admin_only() {
    let (_, mut state, _dir) = setup().await;
    create_admin(&state).await;
    let oauth2 = &mut std::sync::Arc::make_mut(&mut state.config).oauth2;
    oauth2.public_url = Some("https://manga.example.test".into());
    oauth2.oauth2_account_creation = true;
    let app = build_app_router(state);
    let path = "/api/rr/v1/admin/startup-settings";
    let admin = basic(ADMIN_EMAIL);
    let reader = basic(EMAIL);

    let response = send(&app, "GET", path, ("authorization", &admin), None).await;
    assert_eq!(
        json_body(response).await,
        serde_json::json!({"publicUrl": "https://manga.example.test", "oauth2AccountCreation": true})
    );
    let response = send(&app, "GET", path, ("authorization", &reader), None).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = send(&app, "PATCH", path, ("authorization", &admin), Some("{}")).await;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}
