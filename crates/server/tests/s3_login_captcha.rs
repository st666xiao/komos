use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use http_body_util::BodyExt;
use komga_core::{AppConfig, Role, TsidGenerator};
use komga_db::DbPools;
use komga_server::auth::{hash_password_argon2, sha512_hex};
use komga_server::{AppState, build_app_router};
use serde_json::Value;
use std::net::SocketAddr;
use tower::ServiceExt;

const READER_EMAIL: &str = "reader@example.test";
const READER_PASS: &str = "correct-horse-battery-staple";

fn basic_header(email: &str, password: &str) -> String {
    let encoded = B64_STANDARD.encode(format!("{email}:{password}"));
    format!("Basic {encoded}")
}

async fn setup_app_with_toml(auth_toml: &str) -> (axum::Router, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("test.toml");
    std::fs::write(&cfg_path, format!("[auth]\n{auth_toml}")).unwrap();
    let mut cfg = AppConfig::load(Some(&cfg_path)).unwrap();
    cfg.database.path = dir.path().join("test.sqlite");
    cfg.auth.upgrade_legacy_bcrypt = false;
    let pools = DbPools::connect(&cfg.database).await.unwrap();
    let state = AppState::new(cfg, pools);
    let tsid = TsidGenerator::new(1);
    let hash = hash_password_argon2(READER_PASS).unwrap();
    state
        .auth_repo
        .create_user(
            &tsid.next_id(),
            READER_EMAIL,
            &hash,
            &[Role::PageStreaming],
            true,
        )
        .await
        .unwrap();
    (build_app_router(state.clone()), state, dir)
}

async fn setup_app() -> (axum::Router, AppState, tempfile::TempDir) {
    setup_app_with_toml(r#"trusted_proxies = ["192.0.2.0/24"]"#).await
}

async fn body_bytes(resp: Response) -> Vec<u8> {
    resp.into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

async fn body_json(resp: Response) -> Value {
    let bytes = body_bytes(resp).await;
    serde_json::from_slice(&bytes).unwrap()
}

fn header_str<'a>(resp: &'a Response, name: &str) -> Option<&'a str> {
    resp.headers().get(name).and_then(|v| v.to_str().ok())
}

async fn post_captcha(app: &axum::Router, peer: &str, forwarded_for: Option<&str>) -> Response {
    let peer: SocketAddr = peer.parse().unwrap();
    let mut req = Request::post("/api/rr/v1/login-captcha").extension(ConnectInfo(peer));
    if let Some(ip) = forwarded_for {
        req = req.header("x-forwarded-for", ip);
    }
    app.clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn issue_captcha(
    app: &axum::Router,
    peer: &str,
    forwarded_for: Option<&str>,
) -> (String, String) {
    let resp = post_captcha(app, peer, forwarded_for).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    (
        json["id"].as_str().unwrap().to_owned(),
        json["image"].as_str().unwrap().to_owned(),
    )
}

async fn web_me_login(
    app: &axum::Router,
    peer: &str,
    forwarded_for: Option<&str>,
    email: &str,
    password: &str,
    captcha: Option<&str>,
) -> Response {
    let peer: SocketAddr = peer.parse().unwrap();
    let mut req = Request::get("/api/v2/users/me?remember-me=true")
        .header(header::AUTHORIZATION, basic_header(email, password))
        .header("x-rr-web-login", "1")
        .extension(ConnectInfo(peer));
    if let Some(ip) = forwarded_for {
        req = req.header("x-forwarded-for", ip);
    }
    if let Some(cap) = captcha {
        req = req.header("x-rr-captcha", cap);
    }
    app.clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn basic_me(
    app: &axum::Router,
    peer: &str,
    forwarded_for: Option<&str>,
    email: &str,
    password: &str,
) -> Response {
    let peer: SocketAddr = peer.parse().unwrap();
    let mut req = Request::get("/api/v2/users/me")
        .header(header::AUTHORIZATION, basic_header(email, password))
        .extension(ConnectInfo(peer));
    if let Some(ip) = forwarded_for {
        req = req.header("x-forwarded-for", ip);
    }
    app.clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[test]
fn config_auth_captcha_defaults_and_overrides() {
    let defaults = AppConfig::default();
    assert_eq!(defaults.auth.captcha_window_secs, 600);
    assert_eq!(defaults.auth.captcha_trigger_failures, 3);
    assert_eq!(defaults.auth.captcha_max_failures, 15);
    assert_eq!(defaults.auth.captcha_ttl_secs, 180);
    assert_eq!(defaults.auth.captcha_max_challenges, 1024);
    assert_eq!(defaults.auth.captcha_max_unused_per_ip, 10);
    assert_eq!(defaults.auth.captcha_max_requests_per_minute, 20);

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("custom.toml");
    std::fs::write(
        &cfg_path,
        r#"
[auth]
captcha_window_secs = 900
captcha_trigger_failures = 4
captcha_max_failures = 20
captcha_ttl_secs = 120
captcha_max_challenges = 512
captcha_max_unused_per_ip = 5
captcha_max_requests_per_minute = 10
"#,
    )
    .unwrap();
    let custom = AppConfig::load(Some(&cfg_path)).unwrap();
    assert_eq!(custom.auth.captcha_window_secs, 900);
    assert_eq!(custom.auth.captcha_trigger_failures, 4);
    assert_eq!(custom.auth.captcha_max_failures, 20);
    assert_eq!(custom.auth.captcha_ttl_secs, 120);
    assert_eq!(custom.auth.captcha_max_challenges, 512);
    assert_eq!(custom.auth.captcha_max_unused_per_ip, 5);
    assert_eq!(custom.auth.captcha_max_requests_per_minute, 10);
}

#[tokio::test]
async fn captcha_endpoint_returns_valid_png_and_never_leaks_answer() {
    let (app, state, _dir) = setup_app().await;
    let resp = post_captcha(&app, "203.0.113.10:1234", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(header_str(&resp, "cache-control"), Some("no-store"));

    let headers_dump = format!("{:?}", resp.headers());
    let raw_body = body_bytes(resp).await;
    let raw_text = String::from_utf8_lossy(&raw_body);
    let json: Value = serde_json::from_slice(&raw_body).unwrap();

    let id = json["id"].as_str().unwrap();
    let image = json["image"].as_str().unwrap();
    let expires = json["expiresInSecs"].as_u64().unwrap();
    assert_eq!(expires, 180);
    assert!(!id.is_empty());
    assert!(image.starts_with("data:image/png;base64,"));

    let png_bytes = B64_STANDARD
        .decode(image.strip_prefix("data:image/png;base64,").unwrap())
        .unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    // Verify IHDR dimensions (width = 312, height = 108)
    assert_eq!(&png_bytes[12..16], b"IHDR");
    let width = u32::from_be_bytes(png_bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png_bytes[20..24].try_into().unwrap());
    assert_eq!((width, height), (312, 108));

    // Ensure no PNG text chunks carry metadata/answer
    for forbidden_chunk in [b"tEXt", b"iTXt", b"zTXt"] {
        assert!(!png_bytes.windows(4).any(|w| w == forbidden_chunk));
    }

    let answer = state.peek_captcha_answer_for_test(id).unwrap();
    assert_eq!(answer.len(), 4);
    const ALLOWED: &str = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    for ch in answer.chars() {
        assert!(ALLOWED.contains(ch), "unexpected char {ch}");
        assert!(!['0', 'O', '1', 'I', 'L'].contains(&ch));
    }
    let lower = answer.to_ascii_lowercase();
    assert!(!raw_text.contains(&answer) && !raw_text.contains(&lower));
    assert!(!headers_dump.contains(&answer) && !headers_dump.contains(&lower));
    assert!(
        !png_bytes
            .windows(4)
            .any(|w| w == answer.as_bytes() || w == lower.as_bytes())
    );
}

#[tokio::test]
async fn threshold_boundary_same_ip_and_success_clears_counts() {
    let (app, state, _dir) = setup_app().await;
    let peer = "203.0.113.20:4000";

    // Failures 1 & 2: no captcha required yet
    for _ in 0..2 {
        let resp = web_me_login(&app, peer, None, READER_EMAIL, "wrong", None).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(header_str(&resp, "x-rr-captcha-required"), None);
        assert_eq!(header_str(&resp, "x-rr-captcha-error"), None);
    }

    // Failure 3: reaches threshold -> requires captcha from next attempt onward
    let resp3 = web_me_login(&app, peer, None, READER_EMAIL, "wrong", None).await;
    assert_eq!(resp3.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&resp3, "x-rr-captcha-required"), Some("1"));
    assert_eq!(header_str(&resp3, "x-rr-captcha-error"), None);

    // Attempt 4 without captcha even with RIGHT password -> blocked with required
    let resp4 = web_me_login(&app, peer, None, READER_EMAIL, READER_PASS, None).await;
    assert_eq!(resp4.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&resp4, "x-rr-captcha-required"), Some("1"));
    assert_eq!(header_str(&resp4, "x-rr-captcha-error"), Some("required"));

    // Issue captcha and submit lowercase answer with right password -> 200 OK
    let (id, _) = issue_captcha(&app, peer, None).await;
    let answer = state.peek_captcha_answer_for_test(&id).unwrap();
    let header_val = format!("{id}:{}", answer.to_ascii_lowercase());
    let ok_resp = web_me_login(
        &app,
        peer,
        None,
        READER_EMAIL,
        READER_PASS,
        Some(&header_val),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert!(ok_resp.headers().contains_key(header::SET_COOKIE));

    // After success, counts are cleared -> next wrong attempt does NOT require captcha
    let after = web_me_login(&app, peer, None, READER_EMAIL, "wrong", None).await;
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&after, "x-rr-captcha-required"), None);
}

#[tokio::test]
async fn cross_ip_account_trigger_never_locks_and_no_email_enumeration() {
    let (app, state, _dir) = setup_app().await;
    let proxy = "192.0.2.1:5000";

    // Existing account: 3 failures from 3 different client IPs
    for i in 1..=3 {
        let ip = format!("198.51.100.{i}");
        let resp = web_me_login(&app, proxy, Some(&ip), READER_EMAIL, "wrong", None).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let expected_req = (i == 3).then_some("1");
        assert_eq!(header_str(&resp, "x-rr-captcha-required"), expected_req);
    }

    // 4th IP without captcha (right password) -> required
    let fourth = web_me_login(
        &app,
        proxy,
        Some("198.51.100.4"),
        READER_EMAIL,
        READER_PASS,
        None,
    )
    .await;
    assert_eq!(fourth.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&fourth, "x-rr-captcha-required"), Some("1"));
    assert_eq!(header_str(&fourth, "x-rr-captcha-error"), Some("required"));

    // Unknown account: identical responses for 3 failures + 4th IP (no email enumeration)
    let unknown_email = "nobody-here@example.test";
    for i in 1..=3 {
        let ip = format!("198.51.101.{i}");
        let resp = web_me_login(&app, proxy, Some(&ip), unknown_email, "wrong", None).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let expected_req = (i == 3).then_some("1");
        assert_eq!(header_str(&resp, "x-rr-captcha-required"), expected_req);
        let json = body_json(resp).await;
        assert_eq!(json["status"], 401);
        assert_eq!(json["message"], "Invalid credentials");
    }
    let unknown_fourth = web_me_login(
        &app,
        proxy,
        Some("198.51.101.4"),
        unknown_email,
        "wrong",
        None,
    )
    .await;
    assert_eq!(unknown_fourth.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        header_str(&unknown_fourth, "x-rr-captcha-required"),
        Some("1")
    );
    assert_eq!(
        header_str(&unknown_fourth, "x-rr-captcha-error"),
        Some("required")
    );

    // Attack existing account from 20 different IPs (> 15) -> 21st IP with valid captcha STILL succeeds
    for i in 10..30 {
        let ip = format!("198.51.102.{i}");
        let (id, _) = issue_captcha(&app, proxy, Some(&ip)).await;
        let code = state.peek_captcha_answer_for_test(&id).unwrap();
        let resp = web_me_login(
            &app,
            proxy,
            Some(&ip),
            READER_EMAIL,
            "wrong",
            Some(&format!("{id}:{code}")),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    let ip21 = "198.51.102.99";
    let (id, _) = issue_captcha(&app, proxy, Some(ip21)).await;
    let code = state.peek_captcha_answer_for_test(&id).unwrap();
    let ok = web_me_login(
        &app,
        proxy,
        Some(ip21),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id}:{code}")),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn captcha_wrong_expired_replay_bad_id_and_cross_ip_isolation() {
    let (app, state, _dir) = setup_app().await;
    let proxy = "192.0.2.1:5000";
    let ip1 = "198.51.100.10";
    let ip2 = "198.51.100.11";

    for _ in 0..3 {
        web_me_login(&app, proxy, Some(ip1), READER_EMAIL, "wrong", None).await;
    }

    // 1. Wrong code invalidates the challenge immediately (answer-on-wrong consumes it)
    let (id1, _) = issue_captcha(&app, proxy, Some(ip1)).await;
    let ans1 = state.peek_captcha_answer_for_test(&id1).unwrap();
    let wrong_code = if ans1 == "AAAA" { "BBBB" } else { "AAAA" };
    let r_wrong = web_me_login(
        &app,
        proxy,
        Some(ip1),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id1}:{wrong_code}")),
    )
    .await;
    assert_eq!(r_wrong.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&r_wrong, "x-rr-captcha-required"), Some("1"));
    assert_eq!(header_str(&r_wrong, "x-rr-captcha-error"), Some("invalid"));

    // Reusing id1 with right code now fails as invalid
    let r_reuse = web_me_login(
        &app,
        proxy,
        Some(ip1),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id1}:{ans1}")),
    )
    .await;
    assert_eq!(r_reuse.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&r_reuse, "x-rr-captcha-error"), Some("invalid"));

    // 2. Expired challenge
    let (id2, _) = issue_captcha(&app, proxy, Some(ip1)).await;
    let ans2 = state.peek_captcha_answer_for_test(&id2).unwrap();
    assert!(state.expire_captcha_for_test(&id2));
    let r_exp = web_me_login(
        &app,
        proxy,
        Some(ip1),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id2}:{ans2}")),
    )
    .await;
    assert_eq!(r_exp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&r_exp, "x-rr-captcha-required"), Some("1"));
    assert_eq!(header_str(&r_exp, "x-rr-captcha-error"), Some("expired"));

    // 3. Malformed / unknown id
    for bad in ["", "nocolon", ":ABCD", "missingid:", "nonexistent-id:ABCD"] {
        let r_bad =
            web_me_login(&app, proxy, Some(ip1), READER_EMAIL, READER_PASS, Some(bad)).await;
        assert_eq!(r_bad.status(), StatusCode::UNAUTHORIZED, "bad={bad}");
        assert_eq!(header_str(&r_bad, "x-rr-captcha-required"), Some("1"));
        assert_eq!(header_str(&r_bad, "x-rr-captcha-error"), Some("invalid"));
    }

    // 4. Cross-IP theft does not work and does NOT burn IP1's challenge
    let (id3, _) = issue_captcha(&app, proxy, Some(ip1)).await;
    let ans3 = state.peek_captcha_answer_for_test(&id3).unwrap();
    let r_steal = web_me_login(
        &app,
        proxy,
        Some(ip2),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id3}:{ans3}")),
    )
    .await;
    assert_eq!(r_steal.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&r_steal, "x-rr-captcha-error"), Some("invalid"));

    // IP1 can still use id3 once, then replay fails
    let r_ok = web_me_login(
        &app,
        proxy,
        Some(ip1),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id3}:{ans3}")),
    )
    .await;
    assert_eq!(r_ok.status(), StatusCode::OK);

    let r_replay = web_me_login(
        &app,
        proxy,
        Some(ip1),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id3}:{ans3}")),
    )
    .await;
    assert_eq!(r_replay.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&r_replay, "x-rr-captcha-error"), Some("invalid"));
}

#[tokio::test]
async fn legacy_basic_lock_allows_web_captcha_and_web_hard_lock_blocks_basic() {
    let (app, state, _dir) = setup_app().await;
    let proxy = "192.0.2.1:5000";

    // Part A: Basic 5 failures lock Basic on IP1, but Web with valid captcha still succeeds
    let ip1 = "198.51.100.30";
    for attempt in 1..=5 {
        let resp = basic_me(&app, proxy, Some(ip1), READER_EMAIL, "wrong").await;
        if attempt < 5 {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        } else {
            assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
            assert!(resp.headers().contains_key(header::RETRY_AFTER));
        }
        assert_eq!(header_str(&resp, "x-rr-captcha-required"), None);
    }
    assert_eq!(
        basic_me(&app, proxy, Some(ip1), READER_EMAIL, READER_PASS)
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    let (id1, _) = issue_captcha(&app, proxy, Some(ip1)).await;
    let ans1 = state.peek_captcha_answer_for_test(&id1).unwrap();
    let web_ok = web_me_login(
        &app,
        proxy,
        Some(ip1),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id1}:{ans1}")),
    )
    .await;
    assert_eq!(web_ok.status(), StatusCode::OK);

    // Part B: Web 3 wrong + 14 captcha-backed wrong + wrong captchas do NOT lock Basic yet; 15th locks IP
    let ip2 = "198.51.100.31";
    for _ in 0..3 {
        let r = web_me_login(&app, proxy, Some(ip2), READER_EMAIL, "wrong", None).await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
    // Wrong captcha attempts must NOT increment password failure count (2 wrong = 4 quota hits)
    for _ in 0..2 {
        let (id, _) = issue_captcha(&app, proxy, Some(ip2)).await;
        let answer = state.peek_captcha_answer_for_test(&id).unwrap();
        let wrong = if answer == "AAAA" { "BBBB" } else { "AAAA" };
        let r = web_me_login(
            &app,
            proxy,
            Some(ip2),
            READER_EMAIL,
            "wrong",
            Some(&format!("{id}:{wrong}")),
        )
        .await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(header_str(&r, "x-rr-captcha-error"), Some("invalid"));
    }
    for _ in 0..14 {
        let (id, _) = issue_captcha(&app, proxy, Some(ip2)).await;
        let ans = state.peek_captcha_answer_for_test(&id).unwrap();
        let r = web_me_login(
            &app,
            proxy,
            Some(ip2),
            READER_EMAIL,
            "wrong",
            Some(&format!("{id}:{ans}")),
        )
        .await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
    // Total captcha quota hits on ip2 so far: 4 + 14 = 18 <= 20.
    // 15th captcha-backed wrong password locks ip2 for 15 minutes
    let (id_15, _) = issue_captcha(&app, proxy, Some(ip2)).await; // 19th quota hit
    let ans_15 = state.peek_captcha_answer_for_test(&id_15).unwrap();
    let r15 = web_me_login(
        &app,
        proxy,
        Some(ip2),
        READER_EMAIL,
        "wrong",
        Some(&format!("{id_15}:{ans_15}")),
    )
    .await;
    assert_eq!(r15.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(r15.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(header_str(&r15, "x-rr-captcha-required"), None);

    // Hard locked ip2 blocks even with valid captcha & right password, and uncached Basic also returns 429
    let (id_16, _) = issue_captcha(&app, proxy, Some(ip2)).await; // 20th quota hit
    let ans_16 = state.peek_captcha_answer_for_test(&id_16).unwrap();
    let blocked_web = web_me_login(
        &app,
        proxy,
        Some(ip2),
        READER_EMAIL,
        READER_PASS,
        Some(&format!("{id_16}:{ans_16}")),
    )
    .await;
    assert_eq!(blocked_web.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(header_str(&blocked_web, "x-rr-captcha-required"), None);

    let blocked_basic = basic_me(&app, proxy, Some(ip2), READER_EMAIL, READER_PASS).await;
    assert_eq!(blocked_basic.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked_basic.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(header_str(&blocked_basic, "x-rr-captcha-required"), None);

    // Another IP3 can still log in cleanly with captcha
    let ip3 = "198.51.100.32";
    let (id3, _) = issue_captcha(&app, proxy, Some(ip3)).await;
    let ans3 = state.peek_captcha_answer_for_test(&id3).unwrap();
    assert_eq!(
        web_me_login(
            &app,
            proxy,
            Some(ip3),
            READER_EMAIL,
            READER_PASS,
            Some(&format!("{id3}:{ans3}"))
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Part C: Account triggered across 3 IPs does NOT block pure Basic from a fresh IP
    for i in 40..43 {
        web_me_login(
            &app,
            proxy,
            Some(&format!("198.51.100.{i}")),
            READER_EMAIL,
            "wrong",
            None,
        )
        .await;
    }
    assert_eq!(
        basic_me(
            &app,
            proxy,
            Some("198.51.100.44"),
            READER_EMAIL,
            READER_PASS
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn session_remember_me_and_api_key_unaffected_by_locks() {
    let (app, state, _dir) = setup_app().await;
    let proxy = "192.0.2.1:5000";
    let ip = "198.51.100.50";

    // Obtain session cookie, remember-me cookie, and API key
    let login_resp = web_me_login(&app, proxy, Some(ip), READER_EMAIL, READER_PASS, None).await;
    assert_eq!(login_resp.status(), StatusCode::OK);
    let mut session_cookie = None;
    let mut remember_cookie = None;
    for val in login_resp.headers().get_all(header::SET_COOKIE) {
        let s = val.to_str().unwrap();
        let kv = s.split_once(';').unwrap().0.to_owned();
        if kv.starts_with("KOMGA-SESSION=") {
            session_cookie = Some(kv);
        } else if kv.starts_with("komga-remember-me=") {
            remember_cookie = Some(kv);
        }
    }
    let session_cookie = session_cookie.unwrap();
    let remember_cookie = remember_cookie.unwrap();

    let user = state
        .auth_repo
        .find_by_email(READER_EMAIL)
        .await
        .unwrap()
        .unwrap();
    let raw_key = "test-api-key-unaffected-by-lock";
    state
        .auth_repo
        .insert_api_key("key-s3", &user.user.id, &sha512_hex(raw_key), "mihon")
        .await
        .unwrap();

    // Lock the IP using a mix of Basic and captcha-backed password failures.
    for _ in 0..5 {
        basic_me(&app, proxy, Some(ip), READER_EMAIL, "wrong").await;
    }
    for _ in 0..10 {
        let (id, _) = issue_captcha(&app, proxy, Some(ip)).await;
        let ans = state.peek_captcha_answer_for_test(&id).unwrap();
        let _ = web_me_login(
            &app,
            proxy,
            Some(ip),
            READER_EMAIL,
            "wrong",
            Some(&format!("{id}:{ans}")),
        )
        .await;
    }

    // Confirm Basic is locked on this IP
    assert_eq!(
        basic_me(&app, proxy, Some(ip), READER_EMAIL, READER_PASS)
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    // Session cookie, remember-me cookie, and API key are all unaffected
    for req_headers in [
        vec![(
            header::COOKIE,
            HeaderValue::from_str(&session_cookie).unwrap(),
        )],
        vec![(
            header::COOKIE,
            HeaderValue::from_str(&remember_cookie).unwrap(),
        )],
        vec![(
            "x-api-key".parse().unwrap(),
            HeaderValue::from_static(raw_key),
        )],
    ] {
        let peer: SocketAddr = proxy.parse().unwrap();
        let mut req = Request::get("/api/v2/users/me")
            .header("x-forwarded-for", ip)
            .extension(ConnectInfo(peer));
        for (k, v) in req_headers {
            req = req.header(k, v);
        }
        let resp = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn captcha_quota_per_ip_unused_cap_and_global_memory_cap() {
    let (app, state, _dir) = setup_app().await;
    let proxy = "192.0.2.1:5000";

    // 1. Per-IP 20/min rate limit on /login-captcha
    let ip1 = "198.51.100.60";
    for _ in 0..20 {
        let r = post_captcha(&app, proxy, Some(ip1)).await;
        assert_eq!(r.status(), StatusCode::OK);
    }
    let r21 = post_captcha(&app, proxy, Some(ip1)).await;
    assert_eq!(r21.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(r21.headers().contains_key(header::RETRY_AFTER));

    // 2. Wrong captcha submissions share the 20/min quota
    let ip2 = "198.51.100.61";
    for _ in 0..15 {
        let r = post_captcha(&app, proxy, Some(ip2)).await;
        assert_eq!(r.status(), StatusCode::OK);
    }
    for _ in 0..5 {
        let r = web_me_login(
            &app,
            proxy,
            Some(ip2),
            READER_EMAIL,
            READER_PASS,
            Some("bad:ZZZZ"),
        )
        .await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
    let over_quota = web_me_login(
        &app,
        proxy,
        Some(ip2),
        READER_EMAIL,
        READER_PASS,
        Some("bad:ZZZZ"),
    )
    .await;
    assert_eq!(over_quota.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(over_quota.headers().contains_key(header::RETRY_AFTER));

    // 3. Per-IP max 10 unused challenges: 12 issued -> first 2 evicted, last 10 remain valid
    let ip3 = "198.51.100.62";
    let mut ids = Vec::new();
    for _ in 0..12 {
        let (id, _) = issue_captcha(&app, proxy, Some(ip3)).await;
        ids.push(id);
    }
    assert!(state.peek_captcha_answer_for_test(&ids[0]).is_none());
    assert!(state.peek_captcha_answer_for_test(&ids[1]).is_none());
    for id in &ids[2..] {
        assert!(state.peek_captcha_answer_for_test(id).is_some());
    }

    // 4. Global memory cap 1024 across many IPs
    let mut oldest_ids = Vec::new();
    for bucket in 0..115 {
        let ip = format!("198.51.{}.{}", 110 + (bucket / 250), bucket % 250);
        for k in 0..10 {
            let (id, _) = issue_captcha(&app, proxy, Some(&ip)).await;
            if bucket == 0 && k < 5 {
                oldest_ids.push(id);
            }
        }
    }
    assert!(state.captcha_challenge_count_for_test() <= 1024);
    for old_id in oldest_ids {
        assert!(state.peek_captcha_answer_for_test(&old_id).is_none());
    }
}

async fn json_login(
    app: &axum::Router,
    peer: &str,
    password: &str,
    web_header: Option<&str>,
    captcha: Option<&str>,
) -> Response {
    let peer: SocketAddr = peer.parse().unwrap();
    let mut req = Request::post("/api/rr/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(peer));
    if let Some(value) = web_header {
        req = req.header("x-rr-web-login", value);
    }
    if let Some(value) = captcha {
        req = req.header("x-rr-captcha", value);
    }
    let body = serde_json::json!({ "email": READER_EMAIL, "password": password });
    app.clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn json_login_always_uses_web_rules_and_shares_the_ipv6_source() {
    let (app, state, _dir) = setup_app_with_toml(
        "captcha_trigger_failures = 1
         captcha_max_failures = 2
         captcha_max_requests_per_minute = 3
         captcha_max_unused_per_ip = 2",
    )
    .await;
    let peer = "[2001:db8:12:34::1]:4000";
    let sibling = "[2001:db8:12:34::2]:4000";
    let other = "[2001:db8:12:35::2]:4000";
    // Target two different account names so this can only trip a source-wide trigger.
    let failure = basic_me(&app, peer, None, "unknown@example.test", "wrong").await;
    assert_eq!(failure.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header_str(&failure, "x-rr-captcha-required"), None);
    for web_header in [None, Some("0")] {
        let resp = json_login(&app, sibling, READER_PASS, web_header, None).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(header_str(&resp, "x-rr-captcha-error"), Some("required"));
    }
    assert_eq!(
        json_login(&app, other, READER_PASS, None, None)
            .await
            .status(),
        StatusCode::OK
    );

    let (evicted, _) = issue_captcha(&app, peer, None).await;
    let (id, _) = issue_captcha(&app, peer, None).await;
    let answer = state.peek_captcha_answer_for_test(&id).unwrap();
    let (second_id, _) = issue_captcha(&app, sibling, None).await;
    assert!(state.peek_captcha_answer_for_test(&evicted).is_none());
    let second_answer = state.peek_captcha_answer_for_test(&second_id).unwrap();
    assert_eq!(
        post_captcha(&app, sibling, None).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        post_captcha(&app, other, None).await.status(),
        StatusCode::OK
    );

    let wrong = json_login(
        &app,
        sibling,
        "wrong",
        None,
        Some(&format!("{id}:{answer}")),
    )
    .await;
    assert_eq!(wrong.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(wrong.headers().contains_key(header::RETRY_AFTER));
    let correct = json_login(
        &app,
        peer,
        READER_PASS,
        Some("0"),
        Some(&format!("{second_id}:{second_answer}")),
    )
    .await;
    assert_eq!(correct.status(), StatusCode::TOO_MANY_REQUESTS);
    let uncached = basic_me(&app, peer, None, READER_EMAIL, READER_PASS).await;
    assert_eq!(uncached.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(header_str(&uncached, "x-rr-captcha-required"), None);

    let ips: Vec<String> = sqlx::query_scalar("SELECT client_ip FROM login_attempt ORDER BY id")
        .fetch_all(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(
        ips,
        [
            "2001:db8:12:34::1",
            "2001:db8:12:35::2",
            "2001:db8:12:34::2"
        ]
    );
}

#[tokio::test]
async fn success_keeps_other_accounts_source_failures_and_the_shared_hard_budget() {
    let (app, state, _dir) =
        setup_app_with_toml("captcha_trigger_failures = 2\ncaptcha_max_failures = 3").await;
    let peer = "203.0.113.80:4000";
    assert_eq!(
        basic_me(&app, peer, None, READER_EMAIL, READER_PASS)
            .await
            .status(),
        StatusCode::OK
    );
    for account in ["unknown-1@example.test", "unknown-2@example.test"] {
        let resp = basic_me(&app, peer, None, account, "wrong").await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(header_str(&resp, "x-rr-captcha-required"), None);
    }
    let (id, _) = issue_captcha(&app, peer, None).await;
    let answer = state.peek_captcha_answer_for_test(&id).unwrap();
    let ok = json_login(
        &app,
        peer,
        READER_PASS,
        None,
        Some(&format!("{id}:{answer}")),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    let still_required = json_login(&app, peer, READER_PASS, None, None).await;
    assert_eq!(
        header_str(&still_required, "x-rr-captcha-error"),
        Some("required")
    );

    let (id, _) = issue_captcha(&app, peer, None).await;
    let answer = state.peek_captcha_answer_for_test(&id).unwrap();
    let locked = json_login(&app, peer, "wrong", None, Some(&format!("{id}:{answer}"))).await;
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(locked.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(
        basic_me(&app, peer, None, READER_EMAIL, READER_PASS)
            .await
            .status(),
        StatusCode::OK
    );
    let still_locked = json_login(&app, peer, READER_PASS, None, None).await;
    assert_eq!(still_locked.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn concurrent_web_attempts_reserve_the_last_failure_and_refund_successes() {
    let (app, state, _dir) = setup_app_with_toml("captcha_trigger_failures = 1").await;
    let peer = "203.0.113.90:4000";
    let (a, b, c) = tokio::join!(
        json_login(&app, peer, READER_PASS, None, None),
        json_login(&app, peer, READER_PASS, None, None),
        json_login(&app, peer, READER_PASS, None, None),
    );
    for response in [a, b, c] {
        assert_eq!(response.status(), StatusCode::OK);
    }

    let (a, b, c) = tokio::join!(
        json_login(&app, peer, "wrong", None, None),
        json_login(&app, peer, "wrong", None, None),
        json_login(&app, peer, "wrong", None, None),
    );
    for response in [&a, &b, &c] {
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(header_str(response, "x-rr-captcha-required"), Some("1"));
    }
    let failures: i64 = sqlx::query_scalar("SELECT count(*) FROM login_attempt WHERE success = 0")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(failures, 1);
}

#[tokio::test]
async fn concurrent_basic_and_captcha_attempts_cannot_exceed_the_shared_budget() {
    let (app, state, _dir) = setup_app_with_toml("captcha_max_failures = 1").await;
    let peer = "203.0.113.91:4000";
    let (id, _) = issue_captcha(&app, peer, None).await;
    let answer = state.peek_captcha_answer_for_test(&id).unwrap();
    let captcha = format!("{id}:{answer}");
    let (basic, web) = tokio::join!(
        basic_me(&app, peer, None, READER_EMAIL, "wrong"),
        json_login(&app, peer, "wrong", None, Some(&captcha)),
    );
    for response in [&basic, &web] {
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(response.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(header_str(response, "x-rr-captcha-required"), None);
    }
    let failures: i64 = sqlx::query_scalar("SELECT count(*) FROM login_attempt WHERE success = 0")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(failures, 1);
}

#[tokio::test]
async fn concurrent_basic_attempts_respect_the_legacy_ipv6_bucket() {
    let (app, state, _dir) = setup_app_with_toml("rate_limit_max_failures = 1").await;
    let (a, b) = tokio::join!(
        basic_me(&app, "[2001:db8:15::1]:4000", None, READER_EMAIL, "wrong"),
        basic_me(&app, "[2001:db8:15::2]:4000", None, READER_EMAIL, "wrong"),
    );
    for response in [&a, &b] {
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(header_str(response, "x-rr-captcha-required"), None);
    }
    let failures: i64 = sqlx::query_scalar("SELECT count(*) FROM login_attempt WHERE success = 0")
        .fetch_one(&state.pools.reader)
        .await
        .unwrap();
    assert_eq!(failures, 1);
}
