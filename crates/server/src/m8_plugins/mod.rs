mod data;
mod files;
mod forward;
mod repo;
mod save;
mod scraper;
mod service;
mod sources;

pub(crate) use service::PluginService;

pub use data::PluginDataStore;
pub(crate) use forward::ROUTE as SERVICE_ROUTE;

use axum::extract::{
    DefaultBodyLimit, Extension, FromRequest, FromRequestParts, Multipart, Path, Request, State,
};
use axum::http::{StatusCode, header, request::Parts};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use komga_plugin::{
    Compiler,
    manifest::{Issue, Kind, MAX_MANIFEST_BYTES, MAX_WASM_BYTES, Manifest, Version},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use service::{Access, InstallOptions, source_required};
use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;

use crate::{AppState, auth::CurrentUser, error::ApiError};

const MULTIPART_LIMIT: usize = 8 * 1024 * 1024 + 256 * 1024;

#[doc(hidden)]
#[derive(Clone)]
pub struct PluginTestOptions {
    pub compiler: Compiler,
    pub test_hosts: HashMap<String, SocketAddr>,
}

#[derive(Debug)]
pub struct PluginError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    details: Option<ErrorDetails>,
}

#[derive(Debug)]
enum ErrorDetails {
    Issues(Vec<Issue>),
    Widened(Vec<String>),
    Elapsed(u64),
}

impl PluginError {
    fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            details: None,
        }
    }

    fn bad(code: &'static str, message: &'static str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    fn missing(code: &'static str, message: &'static str) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message)
    }

    fn conflict(code: &'static str, message: &'static str) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Plugin operation failed",
        )
    }

    fn manifest(issues: Vec<Issue>) -> Self {
        let mut error = Self::bad("invalid-manifest", "Plugin manifest is invalid");
        error.details = Some(ErrorDetails::Issues(issues));
        error
    }

    fn consent(widened: Vec<String>) -> Self {
        let mut error = Self::conflict(
            "consent-required",
            "New plugin permissions require approval",
        );
        error.details = Some(ErrorDetails::Widened(widened));
        error
    }

    fn test_failed(kind: &'static str, elapsed: u64) -> Self {
        let mut error = Self::new(StatusCode::UNPROCESSABLE_ENTITY, kind, "Plugin test failed");
        error.details = Some(ErrorDetails::Elapsed(elapsed));
        error
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl IntoResponse for PluginError {
    fn into_response(self) -> Response {
        let mut value = json!({
            "status": self.status.as_u16(),
            "error": self.status.canonical_reason().unwrap_or("Plugin error"),
            "message": self.message,
            "code": self.code,
        });
        match self.details {
            Some(ErrorDetails::Issues(issues)) => value["issues"] = json!(issues),
            Some(ErrorDetails::Widened(widened)) => value["widened"] = json!(widened),
            Some(ErrorDetails::Elapsed(elapsed)) => value["elapsedMs"] = json!(elapsed),
            None => {}
        }
        let mut response = (self.status, Json(value)).into_response();
        if self.status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, header::HeaderValue::from_static("2"));
        }
        response
    }
}

pub(super) fn db_error(_: sqlx::Error) -> PluginError {
    tracing::warn!("plugin database operation failed");
    PluginError::internal()
}

pub(super) struct ApprovedManifest {
    raw: String,
    parsed: Manifest,
}

impl ApprovedManifest {
    fn parse(raw: String) -> Result<Self, PluginError> {
        let parsed = Manifest::parse(raw.as_bytes()).map_err(|error| {
            let mut issues = error.issues;
            for issue in &mut issues {
                if !issue.path.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'$' | b'.' | b'-' | b'_' | b'[' | b']' | b'/' | b'~')
                }) {
                    issue.path = "$".into();
                }
            }
            PluginError::manifest(issues)
        })?;
        reject_reserved_id(&parsed.id)?;
        Ok(Self { raw, parsed })
    }

    fn verify(&self, bytes: &[u8]) -> Result<(), PluginError> {
        let Kind::Source(source) = &self.parsed.kind else {
            return Err(source_required());
        };
        source.wasm.verify(bytes).map_err(|_| {
            PluginError::bad("wasm-integrity", "Plugin file did not match its manifest")
        })
    }

    fn json(&self) -> Result<Value, PluginError> {
        serde_json::from_str(&self.raw).map_err(|_| PluginError::internal())
    }
}

fn reject_reserved_id(id: &str) -> Result<(), PluginError> {
    if id == scraper::ID {
        return Err(PluginError::bad("plugin-id", "Plugin id is reserved"));
    }
    Ok(())
}

pub async fn startup(state: &AppState) -> Result<(), PluginError> {
    if let Some(plugins) = &state.plugins {
        plugins.startup().await?;
    }
    Ok(())
}

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    if state.plugins.is_none() {
        return Router::new();
    }

    Router::new()
        .route(
            "/api/rr/v1/admin/plugins",
            get(list)
                .post(install)
                .layer(DefaultBodyLimit::max(MULTIPART_LIMIT)),
        )
        .route(
            "/api/rr/v1/admin/plugins/check",
            post(check).layer(DefaultBodyLimit::max(MULTIPART_LIMIT)),
        )
        .route(
            "/api/rr/v1/admin/plugins/{id}",
            get(detail).patch(change).delete(uninstall),
        )
        .route("/api/rr/v1/admin/plugins/{id}/upgrade", post(upgrade))
        .route("/api/rr/v1/admin/plugins/{id}/test", post(test_plugin))
        .route(
            "/api/rr/v1/admin/plugin-repos",
            get(list_repos).post(add_repo),
        )
        .route(
            "/api/rr/v1/admin/plugin-repos/{id}/refresh",
            post(refresh_repo),
        )
        .route("/api/rr/v1/admin/plugin-repos/{id}", delete(remove_repo))
        .route_layer(middleware::from_fn_with_state(state, require_admin))
        .route(SERVICE_ROUTE, any(forward::proxy))
        .merge(sources::routes())
        .merge(save::routes())
}

async fn require_admin(
    current: Result<CurrentUser, ApiError>,
    request: Request,
    next: Next,
) -> Result<Response, PluginError> {
    match current {
        Ok(user) if user.user.is_admin() => Ok(next.run(request).await),
        Ok(_) => Err(PluginError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Administrator role required",
        )),
        Err(error) => {
            let status = error.into_response().status();
            let (code, message) = match status {
                StatusCode::UNAUTHORIZED => ("unauthorized", "Authentication required"),
                StatusCode::TOO_MANY_REQUESTS => ("rate-limited", "Too many requests"),
                _ => ("authentication-failed", "Authentication failed"),
            };
            Err(PluginError::new(status, code, message))
        }
    }
}

type JsonResult = Result<Json<Value>, PluginError>;

fn plugins(state: &AppState) -> Result<&std::sync::Arc<PluginService>, PluginError> {
    state
        .plugins
        .as_ref()
        .ok_or_else(|| PluginError::missing("plugins-disabled", "Plugins are disabled"))
}

type TestOptions = Option<Extension<PluginTestOptions>>;

struct RouteId(String);

impl FromRequestParts<AppState> for RouteId {
    type Rejection = PluginError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, PluginError> {
        Path::<String>::from_request_parts(parts, state)
            .await
            .map(|Path(id)| Self(id))
            .map_err(|_| PluginError::bad("invalid-id", "Invalid plugin or repository id"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepoInstall {
    repo: String,
    id: String,
    version: String,
    #[serde(default)]
    consent: bool,
    #[serde(default)]
    force: bool,
    access: Option<Access>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upgrade {
    version: String,
    #[serde(default)]
    consent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    enabled: Option<bool>,
    access: Option<Access>,
    origin: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddRepo {
    url: String,
}

async fn list(State(state): State<AppState>) -> JsonResult {
    plugins(&state)?.list().await.map(Json)
}

async fn detail(State(state): State<AppState>, RouteId(id): RouteId) -> JsonResult {
    plugins(&state)?.detail(&id).await.map(Json)
}

async fn install(State(state): State<AppState>, test: TestOptions, request: Request) -> JsonResult {
    let plugins = plugins(&state)?.clone();
    let test = test.map(|Extension(options)| options);
    if request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("multipart/form-data"))
    {
        let Upload {
            manifest,
            wasm,
            options,
        } = upload(state, request).await?;
        finish_mutation(async move {
            plugins
                .install_local(manifest, wasm, options, test.as_ref())
                .await
        })
        .await
        .map(Json)
    } else {
        let input: RepoInstall = read_json(state, request).await?;
        let version = parse_version(&input.version)?;
        let options = InstallOptions {
            consent: input.consent,
            force: input.force,
            access: input.access,
            ..Default::default()
        };
        finish_mutation(async move {
            plugins
                .install_from_repo(&input.repo, &input.id, version, options, test.as_ref())
                .await
        })
        .await
        .map(Json)
    }
}

async fn check(State(state): State<AppState>, test: TestOptions, request: Request) -> JsonResult {
    let plugins = plugins(&state)?.clone();
    let Upload { manifest, wasm, .. } = upload(state, request).await?;
    plugins
        .check(manifest, wasm, test.as_deref())
        .await
        .map(Json)
}

async fn change(
    State(state): State<AppState>,
    RouteId(id): RouteId,
    request: Request,
) -> JsonResult {
    let plugins = plugins(&state)?.clone();
    let changes: Change = read_json(state, request).await?;
    finish_mutation(async move { plugins.change(&id, changes).await })
        .await
        .map(Json)
}

async fn uninstall(
    State(state): State<AppState>,
    RouteId(id): RouteId,
    test: TestOptions,
) -> Result<StatusCode, PluginError> {
    let plugins = plugins(&state)?.clone();
    finish_mutation(async move { plugins.uninstall(&id, test.as_deref()).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn upgrade(
    State(state): State<AppState>,
    RouteId(id): RouteId,
    test: TestOptions,
    request: Request,
) -> JsonResult {
    let plugins = plugins(&state)?.clone();
    let input: Upgrade = read_json(state, request).await?;
    let version = parse_version(&input.version)?;
    finish_mutation(async move {
        plugins
            .upgrade(&id, version, input.consent, test.as_deref())
            .await
    })
    .await
    .map(Json)
}

async fn test_plugin(
    State(state): State<AppState>,
    RouteId(id): RouteId,
    test: TestOptions,
) -> JsonResult {
    plugins(&state)?.test(&id, test.as_deref()).await.map(Json)
}

async fn list_repos(State(state): State<AppState>) -> JsonResult {
    plugins(&state)?.list_repos().await.map(Json)
}

async fn add_repo(
    State(state): State<AppState>,
    test: TestOptions,
    request: Request,
) -> JsonResult {
    let plugins = plugins(&state)?.clone();
    let id = state.tsid.next_id();
    let input: AddRepo = read_json(state, request).await?;
    plugins
        .add_repo(&id, &input.url, test.as_deref())
        .await
        .map(Json)
}

async fn refresh_repo(
    State(state): State<AppState>,
    RouteId(id): RouteId,
    test: TestOptions,
) -> JsonResult {
    plugins(&state)?
        .refresh_repo(&id, test.as_deref())
        .await
        .map(Json)
}

async fn remove_repo(
    State(state): State<AppState>,
    RouteId(id): RouteId,
) -> Result<StatusCode, PluginError> {
    plugins(&state)?.remove_repo(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Keep the filesystem and database transition together if the request is dropped.
async fn finish_mutation<T: Send + 'static>(
    task: impl Future<Output = Result<T, PluginError>> + Send + 'static,
) -> Result<T, PluginError> {
    tokio::spawn(task)
        .await
        .map_err(|_| PluginError::internal())?
}

fn parse_version(raw: &str) -> Result<Version, PluginError> {
    Version::parse(raw)
        .ok_or_else(|| PluginError::bad("plugin-version", "Plugin version is invalid"))
}

async fn read_json<T: DeserializeOwned>(
    state: AppState,
    request: Request,
) -> Result<T, PluginError> {
    Json::<T>::from_request(request, &state)
        .await
        .map(|Json(input)| input)
        .map_err(|error| {
            body_error(
                error.status(),
                "invalid-json",
                "Invalid plugin request JSON",
            )
        })
}

struct Upload {
    manifest: ApprovedManifest,
    wasm: Option<Vec<u8>>,
    options: InstallOptions,
}

async fn upload(state: AppState, request: Request) -> Result<Upload, PluginError> {
    let mut input = Multipart::from_request(request, &state)
        .await
        .map_err(|error| multipart_error(error.status()))?;
    let mut manifest = None;
    let mut wasm = None;
    let mut options = InstallOptions::default();
    let mut seen = std::collections::HashSet::new();
    while let Some(mut field) = input
        .next_field()
        .await
        .map_err(|error| multipart_error(error.status()))?
    {
        let name = field.name().ok_or_else(invalid_part)?.to_owned();
        if !seen.insert(name.clone()) {
            return Err(invalid_part());
        }
        let limit = match name.as_str() {
            "manifest" => MAX_MANIFEST_BYTES,
            "wasm" => MAX_WASM_BYTES as usize,
            "access" | "consent" | "force" => 8,
            _ => return Err(invalid_part()),
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|error| multipart_error(error.status()))?
        {
            if chunk.len() > limit - bytes.len() {
                return Err(body_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "upload-limit",
                    "Plugin upload exceeds its size limit",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        match name.as_str() {
            "manifest" => {
                let raw = String::from_utf8(bytes).map_err(|_| {
                    PluginError::manifest(vec![Issue {
                        path: "$".to_owned(),
                        message: "Manifest must use UTF-8".to_owned(),
                    }])
                })?;
                manifest = Some(ApprovedManifest::parse(raw)?);
            }
            "wasm" => wasm = Some(bytes),
            "consent" => options.consent = form_bool(&bytes)?,
            "force" => options.force = form_bool(&bytes)?,
            "access" => {
                options.access = Some(match bytes.as_slice() {
                    b"admin" => Access::Admin,
                    b"all" => Access::All,
                    _ => return Err(invalid_part()),
                })
            }
            _ => return Err(invalid_part()),
        }
    }
    let manifest = manifest.ok_or_else(invalid_part)?;
    if matches!(manifest.parsed.kind, Kind::Source(_)) != wasm.is_some() {
        return Err(invalid_part());
    }
    Ok(Upload {
        manifest,
        wasm,
        options,
    })
}

fn form_bool(bytes: &[u8]) -> Result<bool, PluginError> {
    match bytes {
        b"true" => Ok(true),
        b"false" => Ok(false),
        _ => Err(invalid_part()),
    }
}

fn invalid_part() -> PluginError {
    PluginError::bad(
        "invalid-upload",
        "Plugin upload fields are missing or invalid",
    )
}

fn multipart_error(status: StatusCode) -> PluginError {
    body_error(status, "invalid-upload", "Plugin multipart body is invalid")
}

fn body_error(status: StatusCode, code: &'static str, message: &'static str) -> PluginError {
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        PluginError::new(
            status,
            "upload-limit",
            "Plugin upload exceeds its size limit",
        )
    } else {
        PluginError::new(status, code, message)
    }
}
