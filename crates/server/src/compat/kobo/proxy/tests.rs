use super::{MAX_RESPONSE, Store};
use crate::{AppState, auth::sha512_hex, build_app_router};
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

use crate::compat::kobo::{SYNC_STATUS, SYNC_TOKEN, token::Token};

async fn store(Extension(hits): Extension<Arc<AtomicUsize>>, request: Request) -> Response {
    hits.fetch_add(1, Ordering::SeqCst);
    let (request, body) = request.into_parts();
    assert!(!request.headers.contains_key("cookie"));
    assert!(!request.headers.contains_key("x-api-key"));
    assert!(!request.headers.contains_key("x-auth-token"));
    assert!(!request.headers.contains_key("x-forwarded-for"));
    assert_ne!(
        request.headers.get(header::AUTHORIZATION),
        Some(&"Basic dGVzdA==".parse().unwrap())
    );
    let body = body.collect().await.unwrap().to_bytes();
    match request.uri.path() {
        "/v1/mock" => {
            assert_eq!(request.uri.query(), Some("a=%2F"));
            assert_eq!(request.headers["x-kobo-deviceid"], "mock-device");
            assert_eq!(request.headers[header::AUTHORIZATION], "Bearer store-auth");
            assert!(!request.headers.contains_key(SYNC_TOKEN));
            assert_eq!(request.method, "PATCH");
            assert_eq!(body, Bytes::from_static(b"{\"sent\":true}"));
            (
                [("x-kobo-mock", "yes"), ("set-cookie", "store-cookie=value")],
                Json(json!({"forwarded":true})),
            )
                .into_response()
        }
        "/v1/initialization" => match request.uri.query() {
            Some("fail=1") => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            Some("auth=1") => StatusCode::UNAUTHORIZED.into_response(),
            _ => Json(json!({"Resources":{"source":"mock"}})).into_response(),
        },
        "/v1/auth/device" => StatusCode::BAD_REQUEST.into_response(),
        "/v1/library/sync" => {
            match request
                .headers
                .get(SYNC_TOKEN)
                .and_then(|value| value.to_str().ok())
            {
                Some("first.raw") => (
                    [(SYNC_STATUS, "continue"), (SYNC_TOKEN, "second.raw")],
                    Json(json!([{"StoreFirst":true}])),
                )
                    .into_response(),
                Some("second.raw") => (
                    [(SYNC_TOKEN, "third.raw")],
                    Json(json!([{"StoreSecond":true}])),
                )
                    .into_response(),
                Some("third.raw") => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                _ => panic!("proxy did not forward the raw store token"),
            }
        }
        "/v1/library/store-id/metadata" | "/v1/library/store-id/state" => {
            Json(json!([{"store":true}])).into_response()
        }
        "/v1/large" => Body::from(vec![b'x'; MAX_RESPONSE + 1]).into_response(),
        "/v1/error" => StatusCode::NOT_FOUND.into_response(),
        path => panic!("unexpected mock store path {path}"),
    }
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: &'static str,
) -> (StatusCode, HeaderMap, Value) {
    let authorization = if path.starts_with("/v1/mock") {
        "Bearer store-auth"
    } else {
        "Basic dGVzdA=="
    };
    let request = Request::builder()
        .method(method)
        .uri(format!("/kobo/test-key{path}"))
        .header(SYNC_TOKEN, token)
        .header("x-kobo-deviceid", "mock-device")
        .header(header::AUTHORIZATION, authorization)
        .header(header::COOKIE, "KOMGA-SESSION=test-session")
        .header("x-api-key", "local-key")
        .header("x-auth-token", "local-session")
        .header("x-forwarded-for", "192.0.2.1")
        .body(Body::from(body))
        .unwrap();
    let (parts, body) = app.clone().oneshot(request).await.unwrap().into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        parts.headers,
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn local_store_covers_forwarding_fallback_limits_and_token_pagination() {
    let hits = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = Router::new().fallback(store).layer(Extension(hits.clone()));
    let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });

    let tmp = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = tmp.path().join("catalog.sqlite");
    config.storage.cache_dir = tmp.path().join("cache");
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO user(id,email,password_hash) VALUES ('reader','reader@example.invalid','!');
         INSERT INTO user_role VALUES ('reader','KOBO_SYNC');",
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES ('device','reader',?)")
        .bind(sha512_hex("test-key"))
        .execute(&pools.writer)
        .await
        .unwrap();
    let app = build_app_router(AppState::new(config, pools.clone())).layer(Extension(Store {
        origin,
        http: crate::auth::oauth2::http_client().unwrap(),
    }));
    let (_, _, body) = call(&app, "PATCH", "/v1/mock?a=%2F", "local", "{\"sent\":true}").await;
    assert_eq!(body, json!({}));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    sqlx::query("INSERT INTO server_setting VALUES ('KOBO_PROXY','true')")
        .execute(&pools.writer)
        .await
        .unwrap();
    let (status, headers, body) =
        call(&app, "PATCH", "/v1/mock?a=%2F", "local", "{\"sent\":true}").await;
    assert_eq!(status, 200);
    assert_eq!(headers["x-kobo-mock"], "yes");
    assert!(!headers.contains_key(header::SET_COOKIE));
    assert_eq!(body, json!({"forwarded":true}));
    for (path, expected) in [
        ("/v1/large", StatusCode::BAD_GATEWAY),
        ("/v1/error", StatusCode::NOT_FOUND),
        ("/v1/initialization?auth=1", StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(call(&app, "GET", path, "", "").await.0, expected);
    }
    assert_eq!(
        call(&app, "GET", "/v1/initialization", "", "").await.2["Resources"]["source"],
        "mock"
    );
    assert!(
        call(&app, "GET", "/v1/initialization?fail=1", "", "")
            .await
            .2["Resources"]["library_sync"]
            .is_string()
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/v1/auth/device",
            "",
            "{\"UserKey\":\"local\"}"
        )
        .await
        .2["UserKey"],
        "local"
    );
    assert_eq!(
        call(&app, "GET", "/v1/library/store-id/metadata", "", "")
            .await
            .2,
        json!([{"store":true}])
    );
    assert_eq!(
        call(&app, "PUT", "/v1/library/store-id/state", "", "{}")
            .await
            .2,
        json!([{"store":true}])
    );
    let (status, headers, _) = call(
        &app,
        "GET",
        "/v1/books/external/thumbnail/120/160/false/image.jpg",
        "",
        "",
    )
    .await;
    assert_eq!(status, 307);
    assert_eq!(
        headers[header::LOCATION],
        "https://cdn.kobo.com/book-images/external/120/160/false/image.jpg"
    );

    let (_, headers, body) = call(&app, "GET", "/v1/library/sync", "first.raw", "").await;
    assert_eq!(headers[SYNC_STATUS], "continue");
    let token = headers[SYNC_TOKEN].to_str().unwrap();
    let parsed = Token::decode(token);
    assert_eq!(parsed.raw_kobo_sync_token, "second.raw");
    assert!(parsed.ongoing_sync_point_id.is_some());
    assert_eq!(body, json!([{"StoreFirst":true}]));
    let (_, headers, body) = call(&app, "GET", "/v1/library/sync", token, "").await;
    assert!(!headers.contains_key(SYNC_STATUS));
    let token = headers[SYNC_TOKEN].to_str().unwrap();
    let parsed = Token::decode(token);
    assert_eq!(parsed.raw_kobo_sync_token, "third.raw");
    assert!(parsed.ongoing_sync_point_id.is_none());
    assert!(parsed.last_successful_sync_point_id.is_some());
    assert_eq!(body, json!([{"StoreSecond":true}]));
    let (status, headers, body) = call(&app, "GET", "/v1/library/sync", token, "").await;
    assert_eq!(status, 200);
    assert_eq!(
        Token::decode(headers[SYNC_TOKEN].to_str().unwrap()).raw_kobo_sync_token,
        "third.raw"
    );
    assert_eq!(body, json!([]));
    task.abort();
}
