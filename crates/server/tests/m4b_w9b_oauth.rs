use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, build_app_router};
use serde_json::{Value, json};
use tower::ServiceExt;

#[tokio::test]
async fn provider_list_and_unconfigured_routes() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("komga.toml");
    std::fs::write(
        &path,
        r#"
[oauth2]
public_url = "http://127.0.0.1:25601"

[[oauth2.providers]]
id = "fixture"
name = "Fixture OIDC"
type = "oidc"
client_id = "fixture-client"
issuer = "http://127.0.0.1:1"
scopes = ["openid", "email"]
"#,
    )
    .unwrap();

    for (config, expected) in [
        (AppConfig::default(), json!([])),
        (
            AppConfig::load(Some(&path)).unwrap(),
            json!([{"name": "Fixture OIDC", "registrationId": "fixture"}]),
        ),
    ] {
        let mut config = config;
        config.database.path = fixture.path().join("test.sqlite");
        let pools = DbPools::connect(&config.database).await.unwrap();
        let app = build_app_router(AppState::new(config, pools));
        for path in [
            "/oauth2/authorization/absent",
            "/login/oauth2/code/absent?state=fake&code=fake",
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
        let response = app
            .oneshot(
                Request::get("/api/v1/oauth2/providers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
    }
}

#[tokio::test]
async fn fixed_callback_origin_and_trusted_proxy_cookie() {
    use axum::extract::ConnectInfo;
    use axum::http::header;
    use komga_core::config::{OAuth2Kind, OAuth2Provider};
    use std::net::SocketAddr;

    let fixture = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = fixture.path().join("test.sqlite");
    config.oauth2.public_url = Some("http://127.0.0.1:25601".into());
    config.oauth2.providers.push(OAuth2Provider {
        id: "github".into(),
        name: "Fixture GitHub".into(),
        kind: OAuth2Kind::Github,
        client_id: "fixture-client".into(),
        issuer: Some("http://127.0.0.1:1".into()),
        scopes: vec!["user:email".into()],
    });
    config.auth.trusted_proxies = vec!["192.0.2.0/24".parse().unwrap()];
    config.validate().unwrap();
    let pools = DbPools::connect(&config.database).await.unwrap();
    let app = build_app_router(AppState::new(config, pools));

    for (peer, forwarded_proto, secure) in [
        ("198.51.100.1:10000", "https", false),
        ("192.0.2.1:10000", "https, http", false),
        ("192.0.2.1:10000", "http, https", true),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get("/oauth2/authorization/github?redirect_uri=https://elsewhere.invalid")
                    .header(header::HOST, "different.invalid")
                    .header("x-forwarded-host", "other.invalid")
                    .header("x-forwarded-proto", forwarded_proto)
                    .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FOUND);
        let headers = response.headers();
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        let target = url::Url::parse(headers[header::LOCATION].to_str().unwrap()).unwrap();
        assert_eq!(target.path(), "/authorize");
        let callback = target
            .query_pairs()
            .find(|(key, _)| key == "redirect_uri")
            .unwrap()
            .1;
        assert_eq!(callback, "http://127.0.0.1:25601/login/oauth2/code/github");
        let cookie = headers[header::SET_COOKIE].to_str().unwrap();
        for attribute in [
            "Path=/login/oauth2/code/github",
            "Max-Age=300",
            "HttpOnly",
            "SameSite=Lax",
        ] {
            assert!(cookie.contains(attribute));
        }
        assert_eq!(cookie.ends_with("; Secure"), secure);
    }
}

#[test]
fn rejects_a_secret_in_toml_without_echoing_it() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("komga.toml");
    let sentinel = "sensitive-fixture-marker";
    std::fs::write(
        &path,
        format!(
            r#"
[oauth2]
public_url = "https://komga.example.invalid"

[[oauth2.providers]]
id = "fixture"
name = "Fixture OIDC"
type = "oidc"
client_id = "fixture-client"
client_secret = "{sentinel}"
issuer = "https://identity.example.invalid"
scopes = ["openid", "email"]
"#,
        ),
    )
    .unwrap();
    let error = AppConfig::load(Some(&path)).unwrap_err().to_string();
    assert!(error.contains("failed to parse TOML"));
    assert!(!error.contains(sentinel));
}
