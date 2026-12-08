use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use komga_core::AppError;
use mime_guess::from_path;
use std::path::{Component, Path as FsPath, PathBuf};

use crate::state::AppState;

const CACHE_NO_STORE: &str = "no-store";
const CACHE_ASSETS_IMMUTABLE: &str = "public, max-age=31536000, immutable";
const CACHE_MEDIA_LONG: &str = "public, max-age=31536000, immutable";

pub async fn serve_root(State(state): State<AppState>) -> impl IntoResponse {
    serve_index(&state.config.server.web_dist_dir).await
}

pub async fn serve_index_html(State(state): State<AppState>) -> impl IntoResponse {
    serve_index(&state.config.server.web_dist_dir).await
}

pub async fn serve_assets(
    State(state): State<AppState>,
    Path(asset_path): Path<String>,
) -> impl IntoResponse {
    let assets_dir = state.config.server.web_dist_dir.join("assets");
    match safe_join(&assets_dir, &asset_path) {
        Some(full_path) if full_path.is_file() => {
            serve_static_file(&full_path, CACHE_ASSETS_IMMUTABLE).await
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn spa_fallback(State(state): State<AppState>, uri: Uri) -> impl IntoResponse {
    let path = uri.path();
    // Never fall back backend API / OPDS / SSE routes to index.html.
    if path.starts_with("/api/")
        || path == "/api"
        || path.starts_with("/opds/")
        || path == "/opds"
        || path == "/koreader"
        || path.starts_with("/koreader/")
        || path.starts_with("/sse/")
        || path == "/sse"
        || path == "/oauth2/authorization"
        || path.starts_with("/oauth2/authorization/")
        || path == "/login/oauth2/code"
        || path.starts_with("/login/oauth2/code/")
        || path == "/actuator"
        || path.starts_with("/actuator/")
        || path.starts_with("/assets/")
    {
        return StatusCode::NOT_FOUND.into_response();
    }

    let trimmed = path.trim_start_matches('/');
    if !trimmed.is_empty()
        && let Some(full) = safe_join(&state.config.server.web_dist_dir, trimmed)
        && full.is_file()
    {
        let cc = if is_hashed_or_static_asset(trimmed) {
            CACHE_ASSETS_IMMUTABLE
        } else {
            CACHE_NO_STORE
        };
        return serve_static_file(&full, cc).await;
    }

    serve_index(&state.config.server.web_dist_dir).await
}

async fn serve_index(web_dist_dir: &FsPath) -> Response {
    let index_path = web_dist_dir.join("index.html");
    if !index_path.is_file() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CACHE_CONTROL, CACHE_NO_STORE)],
            "Frontend bundle not built yet (missing web/dist/index.html)",
        )
            .into_response();
    }
    serve_static_file(&index_path, CACHE_NO_STORE).await
}

async fn serve_static_file(path: &FsPath, cache_control: &'static str) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mime = from_path(path).first_or_octet_stream();
            let mut resp = Response::new(Body::from(bytes));
            *resp.status_mut() = StatusCode::OK;
            if let Ok(ct) = HeaderValue::from_str(mime.as_ref()) {
                resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(cache_control),
            );
            resp
        }
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "failed to read static file");
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

/// Shared response helper for future image endpoints (M3+): sets ETag + Cache-Control cleanly.
pub fn build_media_response(
    bytes: Vec<u8>,
    content_type: &str,
    etag: &str,
    versioned: bool,
) -> Result<Response, AppError> {
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    let ct = HeaderValue::from_str(content_type)
        .map_err(|e| AppError::Internal(format!("invalid content type header: {e}")))?;
    let et = HeaderValue::from_str(etag)
        .map_err(|e| AppError::Internal(format!("invalid etag header: {e}")))?;
    resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    resp.headers_mut().insert(header::ETAG, et);
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if versioned {
            CACHE_MEDIA_LONG
        } else {
            "private, max-age=300, must-revalidate"
        }),
    );
    Ok(resp)
}

/// Predicate for `CompressionLayer` to ensure images, archives and PDFs are never gzipped,
/// preserving `Content-Length` and CPU on Celeron J3455.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkipBinaryCompression;

impl tower_http::compression::Predicate for SkipBinaryCompression {
    fn should_compress<B>(&self, response: &http::Response<B>) -> bool {
        let Some(ct) = response.headers().get(header::CONTENT_TYPE) else {
            return false;
        };
        let Ok(ct_str) = ct.to_str() else {
            return false;
        };
        let lower = ct_str.to_ascii_lowercase();
        if lower.starts_with("image/")
            || lower.contains("zip")
            || lower.contains("rar")
            || lower.contains("pdf")
            || lower.contains("octet-stream")
            || lower.contains("event-stream")
        {
            return false;
        }
        lower.starts_with("text/")
            || lower.contains("json")
            || lower.contains("javascript")
            || lower.contains("xml")
            || lower.contains("svg")
    }
}

fn is_hashed_or_static_asset(rel: &str) -> bool {
    rel.starts_with("assets/")
}

fn safe_join(base: &FsPath, rel: &str) -> Option<PathBuf> {
    let mut joined = base.to_path_buf();
    for comp in FsPath::new(rel).components() {
        match comp {
            Component::Normal(seg) => joined.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(joined)
}

pub fn extract_request_path(req: &Request) -> &str {
    req.uri().path()
}
