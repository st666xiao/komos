pub mod format;
pub mod store;

use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{
        DefaultBodyLimit, FromRequest, Multipart, Path, Query, State, multipart::MultipartRejection,
    },
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use komga_core::{AppError, AuthUser};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path as FsPath;
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::{
    compat::{bad_request, db_error, forbidden, missing},
    error::ApiError,
    m5_personal::APPEARANCE_PREFERENCE,
    state::AppState,
};

use self::format::{
    MAX_IMAGE_BYTES, MAX_INSTALLED_THEMES, MAX_THEME_UPLOAD_BYTES, SemVer, ThemePack, ThemeScheme,
    ValidationError, ValidationIssue, is_builtin_theme_id, is_valid_theme_id,
    validate_image_header, validate_upload_package,
};
use self::store::{InstalledAvailable, InstalledTheme};

const RR_APPEARANCE_KEY: &str = "rr.appearance";
const MULTIPART_OVERHEAD_BYTES: usize = 256 * 1024;
const EXPECTED_VERSION_MAX_BYTES: usize = 128;

pub struct ThemeService {
    id_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    bg_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    dir_mutation_lock: Arc<Mutex<()>>,
}

impl ThemeService {
    pub fn new(data_dir: &FsPath) -> Self {
        store::cleanup_temp_dirs(data_dir);
        Self {
            id_locks: Mutex::new(HashMap::new()),
            bg_locks: Mutex::new(HashMap::new()),
            dir_mutation_lock: Arc::default(),
        }
    }

    async fn lock_for_id(&self, id: &str) -> Arc<Mutex<()>> {
        let mut guard = self.id_locks.lock().await;
        Arc::clone(
            guard
                .entry(id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    async fn lock_for_bg(&self, key: &str) -> Arc<Mutex<()>> {
        let mut guard = self.bg_locks.lock().await;
        Arc::clone(
            guard
                .entry(key.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }
}

pub async fn startup_cleanup(state: &AppState) {
    let data_dir = state.config.storage.data_dir.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || store::cleanup_temp_dirs(&data_dir)).await
    {
        tracing::warn!(error = %err, "failed to clean up theme temp dirs at startup");
    }
}

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    let public_routes = Router::new().route("/api/rr/v1/themes/site", get(get_site_theme));

    let authed_routes = Router::new()
        .route(
            "/api/rr/v1/themes",
            get(list_themes)
                .post(install_theme)
                .layer(upload_limit(MAX_THEME_UPLOAD_BYTES)),
        )
        .route(
            "/api/rr/v1/themes/check",
            post(check_theme).layer(upload_limit(MAX_THEME_UPLOAD_BYTES)),
        )
        .route("/api/rr/v1/themes/{id}", delete(delete_theme))
        .route(
            "/api/rr/v1/themes/{id}/background/{mode}",
            get(get_theme_background),
        )
        .route(
            "/api/rr/v1/appearance/background",
            get(get_user_background)
                .put(put_user_background)
                .delete(delete_user_background)
                .layer(upload_limit(MAX_IMAGE_BYTES)),
        )
        .route(
            "/api/rr/v1/appearance/site-background",
            get(get_site_background)
                .put(put_site_background)
                .delete(delete_site_background)
                .layer(upload_limit(MAX_IMAGE_BYTES)),
        )
        .route_layer(middleware::from_fn_with_state(
            state,
            crate::compat::authenticate,
        ));

    public_routes.merge(authed_routes)
}

/// Caps the whole multipart body, including part headers and ignored fields.
fn upload_limit(max_bytes: usize) -> DefaultBodyLimit {
    DefaultBodyLimit::max(max_bytes + MULTIPART_OVERHEAD_BYTES)
}

fn internal_error(msg: impl Into<String>) -> ApiError {
    ApiError(AppError::Internal(msg.into()))
}

fn payload_too_large(msg: &str) -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(json!({
            "status": 413,
            "error": "Payload Too Large",
            "message": msg,
        })),
    )
        .into_response()
}

fn validation_error_response(err: ValidationError) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "status": 400,
            "error": "Bad Request",
            "code": err.code,
            "message": err.message,
            "issues": err.issues,
        })),
    )
        .into_response()
}

fn conflict_response(msg: &str, current_version: Option<&str>) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "status": 409,
            "error": "Conflict",
            "code": "version_conflict",
            "message": msg,
            "currentVersion": current_version,
        })),
    )
        .into_response()
}

struct UploadPayload {
    bytes: Vec<u8>,
    expected_version: Option<String>,
}

async fn read_upload_payload(
    headers: &HeaderMap,
    request: Request<Body>,
    state: &AppState,
    max_bytes: usize,
    want_expected_version: bool,
) -> Result<UploadPayload, Box<Response>> {
    let is_multipart = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|ct| ct.trim().eq_ignore_ascii_case("multipart/form-data"));

    if let Some(len_hdr) = headers.get(header::CONTENT_LENGTH)
        && let Ok(len_str) = len_hdr.to_str()
        && let Ok(len) = len_str.trim().parse::<u64>()
    {
        let cap = if is_multipart {
            (max_bytes + MULTIPART_OVERHEAD_BYTES) as u64
        } else {
            max_bytes as u64
        };
        if len > cap {
            return Err(Box::new(payload_too_large("上传文件超过大小上限")));
        }
    }

    if !is_multipart {
        let Ok(body_bytes) = axum::body::to_bytes(request.into_body(), max_bytes).await else {
            return Err(Box::new(payload_too_large("上传文件超过大小上限")));
        };
        return Ok(UploadPayload {
            bytes: body_bytes.to_vec(),
            expected_version: None,
        });
    }

    let mp: Result<Multipart, MultipartRejection> = Multipart::from_request(request, state).await;
    let mut multipart =
        mp.map_err(|_| Box::new(bad_request("无效的 multipart 请求").into_response()))?;
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut expected_version: Option<String> = None;

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| Box::new(bad_request("无法读取 multipart 字段").into_response()))?
    {
        let field_name = field.name().unwrap_or_default().to_owned();
        if file_bytes.is_none() && (field_name == "file" || field.file_name().is_some()) {
            let mut buf = Vec::new();
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|_| Box::new(bad_request("读取上传文件失败").into_response()))?
            {
                if buf.len() + chunk.len() > max_bytes {
                    return Err(Box::new(payload_too_large("上传文件超过大小上限")));
                }
                buf.extend_from_slice(&chunk);
            }
            file_bytes = Some(buf);
        } else if want_expected_version && field_name == "expectedVersion" {
            let mut buf = Vec::new();
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|_| Box::new(bad_request("读取 expectedVersion 失败").into_response()))?
            {
                if buf.len() + chunk.len() > EXPECTED_VERSION_MAX_BYTES {
                    return Err(Box::new(
                        bad_request("expectedVersion 过长").into_response(),
                    ));
                }
                buf.extend_from_slice(&chunk);
            }
            let text = String::from_utf8(buf).map_err(|_| {
                Box::new(bad_request("expectedVersion 必须是 UTF-8").into_response())
            })?;
            expected_version = Some(text);
        } else {
            while let Some(_chunk) = field
                .chunk()
                .await
                .map_err(|_| Box::new(bad_request("读取表单字段失败").into_response()))?
            {
            }
        }
    }

    let Some(bytes) = file_bytes else {
        return Err(Box::new(
            bad_request("缺少上传文件字段 file").into_response(),
        ));
    };

    Ok(UploadPayload {
        bytes,
        expected_version,
    })
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct InstallQuery {
    expected_version: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HashQuery {
    h: Option<String>,
}

fn scheme_json(scheme: &ThemeScheme, bg_url: Option<&str>, bg_hash: Option<&str>) -> Value {
    let mut obj = Map::new();
    obj.insert("colors".into(), json!(scheme.colors));
    obj.insert("lineAlpha".into(), json!(scheme.line_alpha));
    obj.insert("grid".into(), json!(scheme.grid));
    obj.insert("shadow".into(), json!(scheme.shadow));
    if let Some(bg) = &scheme.background {
        obj.insert("background".into(), json!(bg));
    }
    if let Some(url) = bg_url {
        obj.insert("backgroundUrl".into(), json!(url));
    }
    if let Some(hash) = bg_hash {
        obj.insert("backgroundHash".into(), json!(hash));
    }
    Value::Object(obj)
}

fn theme_bg_url(id: &str, mode: &str, hash: &str) -> String {
    format!("/api/rr/v1/themes/{id}/background/{mode}?h={hash}")
}

fn theme_pack_json(
    theme: &ThemePack,
    light_hash: Option<&str>,
    dark_hash: Option<&str>,
    include_available: bool,
) -> Value {
    let light_url = light_hash.map(|h| theme_bg_url(&theme.id, "light", h));
    let dark_url = dark_hash.map(|h| theme_bg_url(&theme.id, "dark", h));

    let mut obj = Map::new();
    obj.insert("spec".into(), json!(theme.spec));
    obj.insert("id".into(), json!(theme.id));
    if include_available {
        obj.insert("available".into(), json!(true));
    }
    obj.insert("name".into(), json!(theme.name));
    obj.insert("version".into(), json!(theme.version));
    if let Some(author) = &theme.author {
        obj.insert("author".into(), json!(author));
    }
    if let Some(desc) = &theme.description {
        obj.insert("description".into(), json!(desc));
    }
    obj.insert(
        "light".into(),
        scheme_json(&theme.light, light_url.as_deref(), light_hash),
    );
    obj.insert(
        "dark".into(),
        scheme_json(&theme.dark, dark_url.as_deref(), dark_hash),
    );
    obj.insert("headingFont".into(), json!(theme.heading_font));
    obj.insert("posterRadius".into(), json!(theme.poster_radius));
    if let Some(button) = &theme.button {
        obj.insert("button".into(), json!(button));
    }
    if let Some(density) = &theme.density {
        obj.insert("density".into(), json!(density));
    }
    Value::Object(obj)
}

fn installed_item_json(
    item: &InstalledTheme,
    usage_counts: Option<&HashMap<String, usize>>,
) -> Value {
    let mut val = match item {
        InstalledTheme::Available(avail) => {
            let mut obj = theme_pack_json(
                &avail.theme,
                avail.light_hash.as_deref(),
                avail.dark_hash.as_deref(),
                true,
            );
            if let Some(map) = obj.as_object_mut() {
                map.insert("sizeBytes".into(), json!(avail.size_bytes));
            }
            obj
        }
        InstalledTheme::Unavailable(unavail) => {
            let mut obj = Map::new();
            obj.insert("id".into(), json!(unavail.id));
            obj.insert("available".into(), json!(false));
            obj.insert("unavailableReason".into(), json!(unavail.reason));
            if let Some(name) = &unavail.name_hint {
                obj.insert("name".into(), json!(name));
            }
            if let Some(version) = &unavail.version_hint {
                obj.insert("version".into(), json!(version));
            }
            Value::Object(obj)
        }
    };
    if let (Some(counts), Some(map)) = (usage_counts, val.as_object_mut()) {
        let count = counts.get(item.id()).copied().unwrap_or(0);
        map.insert("usedByCount".into(), json!(count));
    }
    val
}

fn determine_action(
    existing: Option<&InstalledTheme>,
    incoming: SemVer,
) -> (&'static str, Option<String>) {
    let Some(cur) = existing else {
        return ("install", None);
    };
    let existing_ver = cur.version_str().map(str::to_owned);
    let action = match cur.version_parsed() {
        Some(cur_sv) => {
            if incoming > cur_sv {
                "replace"
            } else if incoming == cur_sv {
                "reinstall"
            } else {
                "downgrade"
            }
        }
        None => "replace",
    };
    (action, existing_ver)
}

struct ReencodedAssets {
    bytes_by_path: BTreeMap<String, Vec<u8>>,
    image_summaries: Vec<Value>,
}

async fn reencode_package_assets(
    state: &AppState,
    pkg: &format::ValidatedPackage,
) -> Result<ReencodedAssets, Box<Response>> {
    let mut bytes_by_path = BTreeMap::new();
    let mut image_summaries = Vec::new();

    for (rel_path, raw_bytes) in &pkg.referenced_assets {
        let info = &pkg.asset_headers[rel_path];
        let encoded = state
            .imaging
            .reencode_theme_webp(raw_bytes.clone())
            .await
            .map_err(|e| {
                Box::new(validation_error_response(ValidationError::single(
                    "invalid_theme_pack",
                    "主题包背景图片重编码失败",
                    rel_path,
                    "可解码的 PNG / JPEG / WebP 图片",
                    e.to_string(),
                )))
            })?;

        let hash = store::sha256_hex32(&encoded.bytes);
        let modes: Vec<&str> = [
            (pkg.theme.light.background.as_deref() == Some(rel_path.as_str())).then_some("light"),
            (pkg.theme.dark.background.as_deref() == Some(rel_path.as_str())).then_some("dark"),
        ]
        .into_iter()
        .flatten()
        .collect();

        image_summaries.push(json!({
            "path": rel_path,
            "modes": modes,
            "sourceMediaType": info.media_type,
            "sourceWidth": info.width,
            "sourceHeight": info.height,
            "width": encoded.width,
            "height": encoded.height,
            "sizeBytes": encoded.bytes.len(),
            "hash": hash,
        }));
        bytes_by_path.insert(rel_path.clone(), encoded.bytes.to_vec());
    }

    Ok(ReencodedAssets {
        bytes_by_path,
        image_summaries,
    })
}

async fn list_themes(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Value>, ApiError> {
    let data_dir = state.config.storage.data_dir.clone();
    let user_id = user.id.clone();
    let (items, user_bg_hash, site_bg_hash) = tokio::task::spawn_blocking(move || {
        let items = store::list_installed_packs(&data_dir)?;
        let user_bg_hash = if store::is_safe_user_id(&user_id) {
            store::find_single_webp_hash(&data_dir, &store::user_bg_dir(&data_dir, &user_id))?
        } else {
            None
        };
        let site_bg_hash = store::find_single_webp_hash(&data_dir, &store::site_bg_dir(&data_dir))?;
        Ok::<_, std::io::Error>((items, user_bg_hash, site_bg_hash))
    })
    .await
    .map_err(|e| internal_error(e.to_string()))?
    .map_err(|e| internal_error(e.to_string()))?;

    let usage_counts = if user.is_admin() {
        let user_rows: Vec<String> =
            sqlx::query_scalar("SELECT value FROM user_pref WHERE key = ?")
                .bind(APPEARANCE_PREFERENCE)
                .fetch_all(&state.pools.reader)
                .await
                .map_err(db_error)?;
        let mut counts = HashMap::new();
        for raw in &user_rows {
            if let Some(style) = extract_style_from_appearance_json(raw) {
                *counts.entry(style).or_insert(0) += 1;
            }
        }
        Some(counts)
    } else {
        None
    };

    let themes: Vec<Value> = items
        .iter()
        .map(|item| installed_item_json(item, usage_counts.as_ref()))
        .collect();
    let user_bg_url = user_bg_hash.map(|h| format!("/api/rr/v1/appearance/background?h={h}"));
    let site_bg_url = site_bg_hash.map(|h| format!("/api/rr/v1/appearance/site-background?h={h}"));

    Ok(Json(json!({
        "themes": themes,
        "maxInstalled": MAX_INSTALLED_THEMES,
        "userBackgroundUrl": user_bg_url,
        "siteBackgroundUrl": site_bg_url,
    })))
}

async fn check_theme(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    request: Request<Body>,
) -> Result<Response, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let payload =
        match read_upload_payload(&headers, request, &state, MAX_THEME_UPLOAD_BYTES, false).await {
            Ok(p) => p,
            Err(resp) => return Ok(*resp),
        };

    let pkg = match validate_upload_package(&payload.bytes) {
        Ok(pkg) => pkg,
        Err(err) => {
            tracing::info!(
                result = "rejected",
                code = err.code,
                "theme pack check failed"
            );
            return Ok(validation_error_response(err));
        }
    };

    let reencoded = match reencode_package_assets(&state, &pkg).await {
        Ok(r) => r,
        Err(resp) => {
            tracing::info!(
                theme_id = %pkg.theme.id,
                version = %pkg.theme.version,
                result = "rejected",
                "theme pack image reencode check failed"
            );
            return Ok(*resp);
        }
    };

    let data_dir = state.config.storage.data_dir.clone();
    let id = pkg.theme.id.clone();
    let (existing, others_count) = tokio::task::spawn_blocking(move || {
        let existing = store::load_installed_pack(&data_dir, &id);
        let count = store::count_installed_packs(&data_dir, Some(&id))?;
        Ok::<_, std::io::Error>((existing, count))
    })
    .await
    .map_err(|e| internal_error(e.to_string()))?
    .map_err(|e| internal_error(e.to_string()))?;

    if existing.is_none() && others_count >= MAX_INSTALLED_THEMES {
        tracing::info!(
            theme_id = %pkg.theme.id,
            version = %pkg.theme.version,
            result = "limit_reached",
            "theme pack check rejected by installed limit"
        );
        return Ok(validation_error_response(ValidationError::single(
            "limit_reached",
            format!("已装主题包数量已达上限 {MAX_INSTALLED_THEMES} 个"),
            "id",
            format!("< {MAX_INSTALLED_THEMES} 个已装主题包"),
            pkg.theme.id,
        )));
    }

    let (action, existing_version) = determine_action(existing.as_ref(), pkg.version_parsed);
    tracing::info!(
        theme_id = %pkg.theme.id,
        version = %pkg.theme.version,
        action,
        result = "ok",
        "theme pack check passed"
    );

    let mut preview_theme = pkg.theme.clone();
    let mut light_hash = None;
    let mut dark_hash = None;
    for (orig_path, bytes) in &reencoded.bytes_by_path {
        let hash = store::sha256_hex32(bytes);
        if preview_theme.light.background.as_deref() == Some(orig_path.as_str()) {
            light_hash = Some(hash.clone());
        }
        if preview_theme.dark.background.as_deref() == Some(orig_path.as_str()) {
            dark_hash = Some(hash);
        }
    }
    if let Some(h) = &light_hash {
        preview_theme.light.background = Some(format!("assets/{h}.webp"));
    }
    if let Some(h) = &dark_hash {
        preview_theme.dark.background = Some(format!("assets/{h}.webp"));
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "action": action,
            "existingVersion": existing_version,
            "ignoredFields": pkg.ignored_fields,
            "images": reencoded.image_summaries,
            "theme": theme_pack_json(&preview_theme, light_hash.as_deref(), dark_hash.as_deref(), true),
        })),
    )
        .into_response())
}

async fn install_theme(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<InstallQuery>,
    headers: HeaderMap,
    request: Request<Body>,
) -> Result<Response, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let payload =
        match read_upload_payload(&headers, request, &state, MAX_THEME_UPLOAD_BYTES, true).await {
            Ok(p) => p,
            Err(resp) => return Ok(*resp),
        };
    let expected_version = payload.expected_version.or(query.expected_version);

    let pkg = match validate_upload_package(&payload.bytes) {
        Ok(pkg) => pkg,
        Err(err) => {
            tracing::info!(
                result = "rejected",
                code = err.code,
                "theme pack install validation failed"
            );
            return Ok(validation_error_response(err));
        }
    };

    let reencoded = match reencode_package_assets(&state, &pkg).await {
        Ok(r) => r,
        Err(resp) => {
            tracing::info!(
                theme_id = %pkg.theme.id,
                version = %pkg.theme.version,
                result = "rejected",
                "theme pack image reencode failed"
            );
            return Ok(*resp);
        }
    };

    let id_lock = state.themes.lock_for_id(&pkg.theme.id).await;
    let id_guard = id_lock.lock_owned().await;
    let dir_guard = Arc::clone(&state.themes.dir_mutation_lock)
        .lock_owned()
        .await;

    let data_dir = state.config.storage.data_dir.clone();
    let id_for_check = pkg.theme.id.clone();
    let (existing, others_count) = tokio::task::spawn_blocking(move || {
        let existing = store::load_installed_pack(&data_dir, &id_for_check);
        let count = store::count_installed_packs(&data_dir, Some(&id_for_check))?;
        Ok::<_, std::io::Error>((existing, count))
    })
    .await
    .map_err(|e| internal_error(e.to_string()))?
    .map_err(|e| internal_error(e.to_string()))?;

    let (action, previous_version) = determine_action(existing.as_ref(), pkg.version_parsed);

    if let Some(expected) = expected_version.as_deref() {
        let matches = match (expected, previous_version.as_deref()) {
            // Either not installed, or installed but broken with no readable version;
            // /check reports both as a null version.
            ("", None) => true,
            ("", Some(_)) => false,
            (exp, Some(cur)) => exp == cur,
            (_, None) => false,
        };
        if !matches {
            tracing::info!(
                theme_id = %pkg.theme.id,
                version = %pkg.theme.version,
                result = "conflict",
                "theme pack install version conflict"
            );
            return Ok(conflict_response(
                "主题包已安装状态或版本在检查后发生变化",
                previous_version.as_deref(),
            ));
        }
    }

    if existing.is_none() && others_count >= MAX_INSTALLED_THEMES {
        tracing::info!(
            theme_id = %pkg.theme.id,
            version = %pkg.theme.version,
            result = "limit_reached",
            "theme pack install rejected by installed limit"
        );
        return Ok(validation_error_response(ValidationError::single(
            "limit_reached",
            format!("已装主题包数量已达上限 {MAX_INSTALLED_THEMES} 个"),
            "id",
            format!("< {MAX_INSTALLED_THEMES} 个已装主题包"),
            pkg.theme.id,
        )));
    }

    let data_dir = state.config.storage.data_dir.clone();
    let theme_to_store = pkg.theme.clone();
    let encoded_assets = reencoded.bytes_by_path;
    let stored_theme = tokio::task::spawn_blocking(move || {
        // Held until the write ends even if the client disconnects.
        let _guards = (id_guard, dir_guard);
        store::install_pack_atomic(&data_dir, &theme_to_store, &encoded_assets)
    })
    .await
    .map_err(|e| internal_error(e.to_string()))?
    .map_err(|e| internal_error(e.to_string()))?;

    let light_hash = stored_theme
        .light
        .background
        .as_deref()
        .and_then(|p| p.strip_prefix("assets/"))
        .and_then(|p| p.strip_suffix(".webp"))
        .map(str::to_owned);
    let dark_hash = stored_theme
        .dark
        .background
        .as_deref()
        .and_then(|p| p.strip_prefix("assets/"))
        .and_then(|p| p.strip_suffix(".webp"))
        .map(str::to_owned);

    tracing::info!(
        theme_id = %stored_theme.id,
        version = %stored_theme.version,
        action,
        result = "ok",
        "installed theme pack"
    );

    let status = if existing.is_none() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };

    Ok((
        status,
        Json(json!({
            "action": action,
            "previousVersion": previous_version,
            "ignoredFields": pkg.ignored_fields,
            "theme": theme_pack_json(&stored_theme, light_hash.as_deref(), dark_hash.as_deref(), true),
        })),
    )
        .into_response())
}

fn extract_style_from_appearance_json(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    val.get("style")?.as_str().map(str::to_owned)
}

async fn delete_theme(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    if !is_valid_theme_id(&id) || is_builtin_theme_id(&id) {
        return Err(bad_request("无效或不可删除的主题 ID"));
    }

    let id_lock = state.themes.lock_for_id(&id).await;
    let _id_guard = id_lock.lock().await;
    let _dir_guard = state.themes.dir_mutation_lock.lock().await;

    let data_dir = state.config.storage.data_dir.clone();
    let id_del = id.clone();
    let deleted =
        tokio::task::spawn_blocking(move || store::delete_pack_atomic(&data_dir, &id_del))
            .await
            .map_err(|e| internal_error(e.to_string()))?
            .map_err(|e| internal_error(e.to_string()))?;

    if !deleted {
        return Err(missing());
    }

    let user_rows: Vec<String> = sqlx::query_scalar("SELECT value FROM user_pref WHERE key = ?")
        .bind(APPEARANCE_PREFERENCE)
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let affected_users = user_rows
        .iter()
        .filter(|raw| extract_style_from_appearance_json(raw).as_deref() == Some(id.as_str()))
        .count();

    let global_raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM global_pref WHERE key = ?")
            .bind(RR_APPEARANCE_KEY)
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(db_error)?;
    let was_site_default = global_raw
        .as_deref()
        .and_then(extract_style_from_appearance_json)
        .as_deref()
        == Some(id.as_str());

    tracing::info!(theme_id = %id, result = "deleted", "deleted theme pack");

    Ok(Json(json!({
        "id": id,
        "affectedUsers": affected_users,
        "wasSiteDefault": was_site_default,
    })))
}

fn etag_matches(headers: &HeaderMap, current_etag: &str) -> bool {
    let Some(raw) = headers.get(header::IF_NONE_MATCH) else {
        return false;
    };
    let Ok(text) = raw.to_str() else {
        return false;
    };
    let trimmed = text.trim();
    if trimmed == "*" {
        return true;
    }
    trimmed.split(',').any(|part| {
        let token = part.trim();
        let token = token.strip_prefix("W/").unwrap_or(token).trim();
        token == current_etag
    })
}

fn serve_webp_response(
    headers: &HeaderMap,
    hash_query: Option<&str>,
    hash: &str,
    bytes: Vec<u8>,
) -> Response {
    let etag = format!("\"{hash}\"");
    let cache_control = if hash_query == Some(hash) {
        "private, max-age=31536000, immutable"
    } else {
        "private, max-age=3600, must-revalidate"
    };

    if etag_matches(headers, &etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        resp.headers_mut().insert(
            header::ETAG,
            HeaderValue::from_str(&etag).expect("valid etag"),
        );
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control),
        );
        resp.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        return resp;
    }

    let mut resp = ([(header::CONTENT_TYPE, "image/webp")], Body::from(bytes)).into_response();
    resp.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("valid etag"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    resp
}

async fn get_theme_background(
    State(state): State<AppState>,
    Path((id, mode)): Path<(String, String)>,
    Query(query): Query<HashQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !is_valid_theme_id(&id) || is_builtin_theme_id(&id) {
        return Err(missing());
    }
    if !matches!(mode.as_str(), "light" | "dark") {
        return Err(missing());
    }

    let data_dir = state.config.storage.data_dir.clone();
    let found =
        tokio::task::spawn_blocking(move || store::read_theme_background(&data_dir, &id, &mode))
            .await
            .map_err(|e| internal_error(e.to_string()))?
            .map_err(|e| internal_error(e.to_string()))?;

    let Some((hash, bytes)) = found else {
        return Err(missing());
    };
    Ok(serve_webp_response(
        &headers,
        query.h.as_deref(),
        &hash,
        bytes,
    ))
}

fn site_scheme_json(scheme: &ThemeScheme) -> Value {
    json!({
        "colors": scheme.colors,
        "lineAlpha": scheme.line_alpha,
        "grid": scheme.grid,
        "shadow": scheme.shadow,
    })
}

fn site_theme_payload(avail: &InstalledAvailable) -> Value {
    let mut obj = Map::new();
    obj.insert("spec".into(), json!(avail.theme.spec));
    obj.insert("id".into(), json!(avail.theme.id));
    obj.insert("light".into(), site_scheme_json(&avail.theme.light));
    obj.insert("dark".into(), site_scheme_json(&avail.theme.dark));
    obj.insert("headingFont".into(), json!(avail.theme.heading_font));
    obj.insert("posterRadius".into(), json!(avail.theme.poster_radius));
    if let Some(button) = &avail.theme.button {
        obj.insert("button".into(), json!(button));
    }
    if let Some(density) = &avail.theme.density {
        obj.insert("density".into(), json!(density));
    }
    Value::Object(obj)
}

async fn get_site_theme(State(state): State<AppState>) -> Result<Response, ApiError> {
    let global_raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM global_pref WHERE key = ?")
            .bind(RR_APPEARANCE_KEY)
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(db_error)?;

    let Some(style) = global_raw
        .as_deref()
        .and_then(extract_style_from_appearance_json)
    else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };

    if !is_valid_theme_id(&style) || is_builtin_theme_id(&style) {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }

    let data_dir = state.config.storage.data_dir.clone();
    let loaded = tokio::task::spawn_blocking(move || store::load_installed_pack(&data_dir, &style))
        .await
        .map_err(|e| internal_error(e.to_string()))?;

    let Some(InstalledTheme::Available(avail)) = loaded else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };

    let mut resp = (StatusCode::OK, Json(site_theme_payload(&avail))).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

async fn upload_and_store_background(
    state: &AppState,
    headers: &HeaderMap,
    request: Request<Body>,
    lock_key: &str,
    target_dir: std::path::PathBuf,
    url_prefix: &str,
) -> Result<Response, ApiError> {
    let payload = match read_upload_payload(headers, request, state, MAX_IMAGE_BYTES, false).await {
        Ok(p) => p,
        Err(resp) => return Ok(*resp),
    };

    if let Err(issue) = validate_image_header("file", &payload.bytes, false) {
        return Ok(validation_error_response(ValidationError::new(
            "invalid_background_image",
            "背景图片校验未通过",
            vec![issue],
        )));
    }

    let encoded = match state.imaging.reencode_theme_webp(payload.bytes).await {
        Ok(res) => res,
        Err(err) => {
            return Ok(validation_error_response(ValidationError::new(
                "invalid_background_image",
                "背景图片重编码失败",
                vec![ValidationIssue::new(
                    "file",
                    "可解码的 PNG / JPEG / WebP 图片",
                    err.to_string(),
                )],
            )));
        }
    };

    let lock = state.themes.lock_for_bg(lock_key).await;
    let _guard = lock.lock().await;
    let data_dir = state.config.storage.data_dir.clone();
    let width = encoded.width;
    let height = encoded.height;
    let webp_bytes = encoded.bytes;

    let stored = tokio::task::spawn_blocking(move || {
        store::write_single_webp(&data_dir, &target_dir, &webp_bytes)
    })
    .await
    .map_err(|e| internal_error(e.to_string()))?
    .map_err(|e| internal_error(e.to_string()))?;

    let url = format!("{url_prefix}?h={}", stored.hash);
    Ok((
        StatusCode::OK,
        Json(json!({
            "hash": stored.hash,
            "url": url,
            "width": width,
            "height": height,
            "sizeBytes": stored.size_bytes,
        })),
    )
        .into_response())
}

async fn get_user_background(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<HashQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !store::is_safe_user_id(&user.id) {
        return Err(missing());
    }
    let data_dir = state.config.storage.data_dir.clone();
    let dir = store::user_bg_dir(&data_dir, &user.id);
    let found = tokio::task::spawn_blocking(move || store::read_single_webp(&data_dir, &dir))
        .await
        .map_err(|e| internal_error(e.to_string()))?
        .map_err(|e| internal_error(e.to_string()))?;

    let Some((hash, bytes)) = found else {
        return Err(missing());
    };
    Ok(serve_webp_response(
        &headers,
        query.h.as_deref(),
        &hash,
        bytes,
    ))
}

async fn put_user_background(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    request: Request<Body>,
) -> Result<Response, ApiError> {
    if !store::is_safe_user_id(&user.id) {
        return Err(bad_request("无效的用户 ID"));
    }
    let dir = store::user_bg_dir(&state.config.storage.data_dir, &user.id);
    let lock_key = format!("user:{}", user.id);
    upload_and_store_background(
        &state,
        &headers,
        request,
        &lock_key,
        dir,
        "/api/rr/v1/appearance/background",
    )
    .await
}

async fn delete_user_background(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<StatusCode, ApiError> {
    if !store::is_safe_user_id(&user.id) {
        return Err(bad_request("无效的用户 ID"));
    }
    let lock_key = format!("user:{}", user.id);
    let lock = state.themes.lock_for_bg(&lock_key).await;
    let _guard = lock.lock().await;

    let data_dir = state.config.storage.data_dir.clone();
    let dir = store::user_bg_dir(&data_dir, &user.id);
    tokio::task::spawn_blocking(move || store::delete_single_webp_dir(&data_dir, &dir))
        .await
        .map_err(|e| internal_error(e.to_string()))?
        .map_err(|e| internal_error(e.to_string()))?;

    Ok(StatusCode::NO_CONTENT)
}

async fn get_site_background(
    State(state): State<AppState>,
    Query(query): Query<HashQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let data_dir = state.config.storage.data_dir.clone();
    let dir = store::site_bg_dir(&data_dir);
    let found = tokio::task::spawn_blocking(move || store::read_single_webp(&data_dir, &dir))
        .await
        .map_err(|e| internal_error(e.to_string()))?
        .map_err(|e| internal_error(e.to_string()))?;

    let Some((hash, bytes)) = found else {
        return Err(missing());
    };
    Ok(serve_webp_response(
        &headers,
        query.h.as_deref(),
        &hash,
        bytes,
    ))
}

async fn put_site_background(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    request: Request<Body>,
) -> Result<Response, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let dir = store::site_bg_dir(&state.config.storage.data_dir);
    upload_and_store_background(
        &state,
        &headers,
        request,
        "site",
        dir,
        "/api/rr/v1/appearance/site-background",
    )
    .await
}

async fn delete_site_background(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let lock = state.themes.lock_for_bg("site").await;
    let _guard = lock.lock().await;

    let data_dir = state.config.storage.data_dir.clone();
    let dir = store::site_bg_dir(&data_dir);
    tokio::task::spawn_blocking(move || store::delete_single_webp_dir(&data_dir, &dir))
        .await
        .map_err(|e| internal_error(e.to_string()))?
        .map_err(|e| internal_error(e.to_string()))?;

    Ok(StatusCode::NO_CONTENT)
}
