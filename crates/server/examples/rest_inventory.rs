//! Compare upstream OpenAPI to the real Axum routes, including path templates.
use anyhow::{Context, Result, ensure};
use axum::{
    body::Body,
    extract::{MatchedPath, Request},
    http::{Method, StatusCode, header::ALLOW},
    middleware::{self, Next},
    response::Response,
};
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{AppState, auth::sha512_hex, build_app_router};
use serde_json::{Value, json};
use std::path::PathBuf;
use tower::ServiceExt;

const METHODS: [&str; 8] = [
    "delete", "get", "head", "options", "patch", "post", "put", "trace",
];

#[derive(Clone)]
struct ObservedPath(String);

async fn inspect(request: Request, next: Next) -> Response {
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| ObservedPath(matched.as_str().to_owned()));
    let mut response = next.run(request).await;
    if let Some(path) = path {
        response.extensions_mut().insert(path);
    }
    response
}

fn format_path(path: &str, parameter: &str, catch_all: &str) -> String {
    path.split('/')
        .map(|part| {
            if part.starts_with("{*") {
                catch_all
            } else if part == "*" || part.starts_with('{') && part.ends_with('}') {
                parameter
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let input = args
        .next()
        .map(PathBuf::from)
        .context("usage: rest_inventory <upstream-openapi.json> [--strict] [--evidence path]")?;
    let mut evidence = None;
    let mut strict = false;
    while let Some(option) = args.next() {
        match option.to_str() {
            Some("--evidence") => {
                evidence = Some(PathBuf::from(args.next().context("missing evidence path")?))
            }
            Some("--strict") => strict = true,
            _ => anyhow::bail!("unknown inventory argument"),
        }
    }
    let spec: Value = serde_json::from_slice(&std::fs::read(input)?)?;
    ensure!(spec["info"]["version"] == "1.30.1", "expected Komga 1.30.1");
    let paths = spec["paths"]
        .as_object()
        .context("missing upstream paths")?;

    let root = tempfile::tempdir()?;
    let mut config = AppConfig::default();
    config.database.path = root.path().join("catalog.sqlite");
    config.storage.cache_dir = root.path().join("cache");
    config.server.web_dist_dir = root.path().join("absent");
    let pools = DbPools::connect(&config.database).await?;
    let token = format!("{:032x}", rand::random::<u128>());
    sqlx::raw_sql(
        "INSERT INTO user(id,email,password_hash) VALUES('inventory','inventory@example.invalid','!');
         INSERT INTO user_role VALUES('inventory','ADMIN');",
    )
    .execute(&pools.writer)
    .await?;
    sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES('inventory','inventory',?)")
        .bind(sha512_hex(&token))
        .execute(&pools.writer)
        .await?;

    let app =
        build_app_router(AppState::new(config, pools.clone())).layer(middleware::from_fn(inspect));

    let mut registered = Vec::new();
    let mut missing = Vec::new();
    for (path, operations) in paths {
        let request = Request::builder()
            .method(Method::OPTIONS)
            .uri(format_path(path, "route-check-01", "route-check-01/leaf"))
            .header("X-API-Key", &token)
            .body(Body::empty())?;
        let response = app.clone().oneshot(request).await?;
        let matched = response
            .extensions()
            .get::<ObservedPath>()
            .is_some_and(|actual| {
                // Spring's OpenAPI generator emits this catch-all as a plain parameter.
                let upstream = if path == "/api/v1/books/{bookId}/resource/{resource}" {
                    "/api/v1/books/{bookId}/resource/{*resource}"
                } else {
                    path
                };
                format_path(&actual.0, "{}", "{*}") == format_path(upstream, "{}", "{*}")
            });
        let allow = response
            .headers()
            .get(ALLOW)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        for method in METHODS {
            if operations.get(method).is_none() {
                continue;
            }
            let entry = format!("{} {path}", method.to_ascii_uppercase());
            if response.status() == StatusCode::METHOD_NOT_ALLOWED
                && matched
                && allow
                    .split(',')
                    .any(|allowed| allowed.trim().eq_ignore_ascii_case(method))
            {
                registered.push(entry);
            } else {
                missing.push(entry);
            }
        }
    }
    drop(app);
    pools.close().await;
    println!(
        "Komga 1.30.1 REST total={} registered={} missing={}",
        registered.len() + missing.len(),
        registered.len(),
        missing.len()
    );
    if let Some(path) = evidence {
        let report = json!({"registered": registered, "missing": missing});
        std::fs::write(path, serde_json::to_string_pretty(&report)? + "\n")?;
    }
    ensure!(
        !strict || missing.is_empty(),
        "upstream REST routes are still missing"
    );
    Ok(())
}
