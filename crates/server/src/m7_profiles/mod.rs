pub(crate) mod ehtag;
pub(crate) mod files;
pub(crate) mod pixiv;
pub(crate) mod store;

use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State, multipart::MultipartRejection},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use komga_core::{AppConfig, AppError, AuthUser};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::Duration;
use tokio::sync::{Mutex, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::{
    compat::{
        bad_request,
        catalog::{self, Page},
        db_error, forbidden, missing,
    },
    error::ApiError,
    m7_creators::{
        CreatorKind, load_alias_map, parse_library_ids, push_visible_scope, resolve_creator_group,
    },
    state::AppState,
};

fn internal_error(msg: String) -> ApiError {
    ApiError(AppError::Internal(msg))
}

const MAX_AVATAR_UPLOAD_BYTES: usize = 5 * 1024 * 1024;
const AVATAR_BODY_LIMIT: usize = 6 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct CreatorLink {
    pub(crate) label: String,
    pub(crate) url: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProfileSummary {
    pub(crate) has_profile: bool,
    pub(crate) avatar_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatorProfileResponse {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) has_profile: bool,
    pub(crate) bio: Option<String>,
    pub(crate) bio_source: Option<String>,
    pub(crate) bio_source_detail: Option<String>,
    pub(crate) bio_updated_at: Option<String>,
    pub(crate) links: Vec<CreatorLink>,
    pub(crate) links_source: Option<String>,
    pub(crate) links_source_detail: Option<String>,
    pub(crate) links_updated_at: Option<String>,
    pub(crate) avatar_url: Option<String>,
    pub(crate) avatar_source: Option<String>,
    pub(crate) avatar_source_detail: Option<String>,
    pub(crate) avatar_updated_at: Option<String>,
    pub(crate) ehtag_tag: Option<String>,
    pub(crate) ehtag_bind_source: Option<String>,
    pub(crate) pixiv_user_id: Option<String>,
    pub(crate) pixiv_last_error: Option<String>,
}

impl CreatorProfileResponse {
    pub(crate) fn empty(kind: CreatorKind, canonical: &str) -> Self {
        Self {
            kind: kind.as_str().to_owned(),
            name: canonical.to_owned(),
            has_profile: false,
            bio: None,
            bio_source: None,
            bio_source_detail: None,
            bio_updated_at: None,
            links: Vec::new(),
            links_source: None,
            links_source_detail: None,
            links_updated_at: None,
            avatar_url: None,
            avatar_source: None,
            avatar_source_detail: None,
            avatar_updated_at: None,
            ehtag_tag: None,
            ehtag_bind_source: None,
            pixiv_user_id: None,
            pixiv_last_error: None,
        }
    }
}

pub(crate) struct CreatorProfilesService {
    pub(crate) http_client: reqwest::Client,
    pub(crate) pixiv_min_interval: Duration,
    pixiv_last_call: Mutex<Option<Instant>>,
    pub(crate) ehtag_sync_lock: Mutex<()>,
}

impl CreatorProfilesService {
    pub(crate) fn new(config: &AppConfig) -> Self {
        let http_client = build_external_http_client(config.network.http_proxy.as_deref())
            .expect("creator profiles HTTP client initialization should not fail");
        Self {
            http_client,
            pixiv_min_interval: Duration::from_millis(
                config.creator_profiles.pixiv_min_interval_ms,
            ),
            pixiv_last_call: Mutex::new(None),
            ehtag_sync_lock: Mutex::new(()),
        }
    }

    pub(crate) async fn acquire_pixiv_slot(&self) {
        let mut last = self.pixiv_last_call.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.pixiv_min_interval {
                tokio::time::sleep(self.pixiv_min_interval - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }
}

pub(crate) fn is_pbs_twimg_host(host: &str) -> bool {
    host.trim_end_matches('.')
        .eq_ignore_ascii_case("pbs.twimg.com")
}

pub(crate) fn is_blocked_external_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    ["twitter.com", "x.com", "twimg.com", "t.co"]
        .iter()
        .any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

pub(crate) fn is_blocked_image_host(host: &str) -> bool {
    !is_pbs_twimg_host(host) && is_blocked_external_host(host)
}

fn build_external_http_client(proxy_url: Option<&str>) -> Result<reqwest::Client, reqwest::Error> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .expect("TLS 1.2 and 1.3 share suites with ring")
    .with_root_certificates(roots)
    .with_no_client_auth();

    let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        if let Some(host) = attempt.url().host_str()
            && is_blocked_image_host(host)
        {
            return attempt.error("blocked external host");
        }
        attempt.follow()
    });

    let mut builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .redirect(redirect_policy)
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(60))
        .user_agent("komga-rs/0.1");

    if let Some(proxy_raw) = proxy_url.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(proxy) = reqwest::Proxy::all(proxy_raw) {
            builder = builder.proxy(proxy);
        }
    } else {
        builder = builder.no_proxy();
    }

    builder.build()
}

pub(crate) async fn read_bounded_response(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("HTTP {}", status.as_u16());
    }
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        anyhow::bail!("response exceeds size limit");
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if out.len() + chunk.len() > max_bytes {
            anyhow::bail!("response exceeds size limit");
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn http_get_bytes_inner(
    client: &reqwest::Client,
    url_raw: &str,
    referer: Option<&str>,
    max_bytes: usize,
    allow_pbs_twimg: bool,
) -> anyhow::Result<Vec<u8>> {
    let parsed = url::Url::parse(url_raw)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!("unsupported URL scheme");
    }
    let Some(host) = parsed.host_str() else {
        anyhow::bail!("URL missing host");
    };
    let is_blocked = |h: &str| {
        if allow_pbs_twimg {
            is_blocked_image_host(h)
        } else {
            is_blocked_external_host(h)
        }
    };
    if is_blocked(host) {
        anyhow::bail!("blocked external host");
    }
    let mut req = client.get(parsed);
    if let Some(r) = referer {
        req = req.header(reqwest::header::REFERER, r);
    }
    let resp = req.send().await?;
    if let Some(final_host) = resp.url().host_str()
        && is_blocked(final_host)
    {
        anyhow::bail!("blocked external host");
    }
    read_bounded_response(resp, max_bytes).await
}

pub(crate) async fn http_get_bytes(
    client: &reqwest::Client,
    url_raw: &str,
    referer: Option<&str>,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    http_get_bytes_inner(client, url_raw, referer, max_bytes, false).await
}

pub(crate) async fn http_get_image_bytes(
    client: &reqwest::Client,
    url_raw: &str,
    referer: Option<&str>,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    http_get_bytes_inner(client, url_raw, referer, max_bytes, true).await
}

pub(crate) async fn download_and_cache_avatar(
    state: &AppState,
    url: &str,
    referer: Option<&str>,
) -> anyhow::Result<String> {
    let bytes = http_get_image_bytes(
        &state.creator_profiles.http_client,
        url,
        referer,
        MAX_AVATAR_UPLOAD_BYTES,
    )
    .await?;
    store::store_resized_avatar(state, bytes).await
}

pub(crate) fn infer_link_label(url_raw: &str) -> String {
    let host = url::Url::parse(url_raw)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default();
    let h = host.strip_prefix("www.").unwrap_or(&host);
    if h == "x.com" || h == "twitter.com" || h == "mobile.twitter.com" {
        "X".into()
    } else if h == "pixiv.net" || h == "pixiv.me" {
        "Pixiv".into()
    } else if h.ends_with("fanbox.cc") {
        "Fanbox".into()
    } else if h == "skeb.jp" {
        "Skeb".into()
    } else if h == "dlsite.com" {
        "DLsite".into()
    } else if h == "melonbooks.co.jp" {
        "Melonbooks".into()
    } else if h == "fantia.jp" {
        "Fantia".into()
    } else if h == "booth.pm" || h.ends_with(".booth.pm") {
        "BOOTH".into()
    } else if h.is_empty() {
        "Link".into()
    } else {
        h.to_owned()
    }
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("://") {
        let after_scheme = pos + 3;
        out.push_str(&rest[..after_scheme]);
        let tail = &rest[after_scheme..];
        let stop = tail
            .find(['/', '?', '#', ' ', '\t', '\r', '\n'])
            .unwrap_or(tail.len());
        let authority = &tail[..stop];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &tail[stop..];
    }
    out.push_str(rest);
    out
}

pub(crate) fn sanitize_error(err: &anyhow::Error) -> String {
    let msg = redact_url_userinfo(&err.to_string());
    let first_line = msg.lines().next().unwrap_or("request failed");
    first_line.chars().take(200).collect()
}

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/creator-profiles/missing", get(list_missing))
        .route("/api/rr/v1/creator-profiles/reload", post(reload_profiles))
        .route("/api/rr/v1/creator-profiles/ehtag/sync", post(sync_ehtag))
        .route(
            "/api/rr/v1/creator-profiles/ehtag/status",
            get(ehtag_status),
        )
        .route(
            "/api/rr/v1/creator-profiles/avatars/{hash}",
            get(serve_avatar),
        )
        .route(
            "/api/rr/v1/creator-profiles/{kind}/{name}",
            get(get_profile).put(put_profile).delete(delete_profile),
        )
        .route(
            "/api/rr/v1/creator-profiles/{kind}/{name}/avatar",
            put(put_avatar).layer(DefaultBodyLimit::max(AVATAR_BODY_LIMIT)),
        )
        .route(
            "/api/rr/v1/creator-profiles/{kind}/{name}/refresh",
            post(refresh_profile),
        )
        .route(
            "/api/rr/v1/creator-profiles/{kind}/{name}/candidates",
            get(get_candidates),
        )
        .route(
            "/api/rr/v1/creator-profiles/{kind}/{name}/candidates/{tag}/accept",
            post(accept_candidate),
        )
        .route(
            "/api/rr/v1/creator-profiles/{kind}/{name}/candidates/{tag}/reject",
            post(reject_candidate),
        )
        .route_layer(middleware::from_fn_with_state(
            state,
            crate::compat::authenticate,
        ))
}

pub async fn startup_load(state: &AppState) {
    match files::reload_user_profiles(state).await {
        Ok(summary) => {
            tracing::info!(
                loaded = summary.loaded,
                skipped = summary.skipped,
                "loaded creator profiles directory"
            );
        }
        Err(error) => {
            tracing::warn!(error = %sanitize_error(&error), "failed to load creator profiles directory at startup");
        }
    }
}

pub async fn run(state: AppState, mut shutdown: watch::Receiver<bool>) {
    let mut timer = tokio::time::interval(Duration::from_secs(6 * 3600));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let loop_fut = async {
        loop {
            timer.tick().await;
            if ehtag::needs_periodic_sync(&state).await
                && let Err(err) = ehtag::sync_ehtag_db(&state).await
            {
                tracing::warn!(error = %sanitize_error(&err), "periodic EhTag sync failed");
            }
        }
    };
    tokio::select! {
        biased;
        _ = shutdown.wait_for(|stopped| *stopped) => {},
        _ = loop_fut => {},
    }
}

fn parse_kind(raw: &str) -> Result<CreatorKind, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "author" | "authors" => Ok(CreatorKind::Author),
        "circle" | "circles" => Ok(CreatorKind::Circle),
        _ => Err(bad_request("kind must be author or circle")),
    }
}

async fn get_profile(
    State(state): State<AppState>,
    Path((kind_raw, name)): Path<(String, String)>,
) -> Result<Json<CreatorProfileResponse>, ApiError> {
    let kind = parse_kind(&kind_raw)?;
    let (canonical, _, _) = resolve_creator_group(&state, kind, &name).await?;
    Ok(Json(
        store::load_profile_response(&state, kind, &canonical).await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpsertProfileRequest {
    bio: Option<String>,
    links: Option<Vec<CreatorLink>>,
    source: Option<String>,
    updated_at: Option<String>,
}

async fn put_profile(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((kind_raw, name)): Path<(String, String)>,
    Json(req): Json<UpsertProfileRequest>,
) -> Result<Json<CreatorProfileResponse>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = parse_kind(&kind_raw)?;
    let (canonical, aliases, _) = resolve_creator_group(&state, kind, &name).await?;

    let bio = req
        .bio
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut clean_links = Vec::new();
    let mut seen_urls = HashSet::new();
    for link in req.links.unwrap_or_default() {
        let raw_url = link.url.trim();
        if raw_url.is_empty() {
            continue;
        }
        let parsed = url::Url::parse(raw_url).map_err(|_| bad_request("invalid link URL"))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(bad_request("link URL must use http or https"));
        }
        let u = parsed.to_string();
        if seen_urls.insert(u.clone()) {
            let label = if link.label.trim().is_empty() {
                infer_link_label(&u)
            } else {
                link.label.trim().to_owned()
            };
            clean_links.push(CreatorLink { label, url: u });
        }
    }

    let source = req
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("api")
        .to_owned();
    let updated_at = req
        .updated_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%d").to_string());

    let existing = store::load_profile_row(&state, kind, &canonical).await?;
    let existing_avatar_file = existing.as_ref().and_then(|r| r.user_avatar_file.clone());
    let existing_json_file = existing.as_ref().and_then(|r| r.user_json_file.clone());

    let file_payload = files::UserProfileFile {
        name: Some(canonical.clone()),
        aliases,
        bio: bio.clone(),
        links: clean_links.clone(),
        avatar: existing_avatar_file.clone(),
        source: Some(source.clone()),
        updated_at: Some(updated_at.clone()),
    };
    let json_file = files::sync_json_to_dir(
        &state,
        kind,
        &canonical,
        existing_json_file.as_deref(),
        &file_payload,
    )
    .await
    .map_err(|e| internal_error(sanitize_error(&e)))?;

    let links_json =
        serde_json::to_string(&clean_links).map_err(|e| internal_error(e.to_string()))?;
    {
        let mut tx = state
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        store::ensure_profile_row(&mut tx, kind, &canonical)
            .await
            .map_err(db_error)?;
        sqlx::query(
            "UPDATE rr_creator_profile SET
                user_bio = ?,
                user_links_json = ?,
                user_json_file = ?,
                user_source = ?,
                user_updated_at = ?,
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE kind = ? AND canonical = ?",
        )
        .bind(bio)
        .bind(links_json)
        .bind(json_file)
        .bind(source)
        .bind(updated_at)
        .bind(kind.as_str())
        .bind(&canonical)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
    }

    pixiv::maybe_fetch_initial_from_links(&state, kind, &canonical, &clean_links).await;

    Ok(Json(
        store::load_profile_response(&state, kind, &canonical).await?,
    ))
}

async fn put_avatar(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((kind_raw, name)): Path<(String, String)>,
    headers: HeaderMap,
    request: Request<Body>,
) -> Result<Response, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = parse_kind(&kind_raw)?;
    let (canonical, aliases, _) = resolve_creator_group(&state, kind, &name).await?;

    let is_multipart = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|ct| ct.trim().eq_ignore_ascii_case("multipart/form-data"));

    let raw_bytes = if is_multipart {
        use axum::extract::FromRequest;
        let mp: Result<Multipart, MultipartRejection> =
            Multipart::from_request(request, &state).await;
        let mut multipart = mp.map_err(|_| bad_request("invalid multipart payload"))?;
        let mut collected: Option<Vec<u8>> = None;
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|_| bad_request("invalid multipart field"))?
        {
            let field_name = field.name().unwrap_or_default();
            if matches!(field_name, "file" | "avatar") || field.file_name().is_some() {
                let mut buf = Vec::new();
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|_| bad_request("failed to read uploaded avatar"))?
                {
                    if buf.len() + chunk.len() > MAX_AVATAR_UPLOAD_BYTES {
                        return Ok((
                            StatusCode::PAYLOAD_TOO_LARGE,
                            Json(json!({"status": 413, "error": "Payload Too Large", "message": "avatar exceeds 5 MiB limit"})),
                        )
                            .into_response());
                    }
                    buf.extend_from_slice(&chunk);
                }
                collected = Some(buf);
                break;
            }
        }
        collected.ok_or_else(|| bad_request("missing multipart avatar file"))?
    } else {
        let Ok(body_bytes) =
            axum::body::to_bytes(request.into_body(), MAX_AVATAR_UPLOAD_BYTES + 1).await
        else {
            return Ok((
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({"status": 413, "error": "Payload Too Large", "message": "avatar exceeds 5 MiB limit"})),
            )
                .into_response());
        };
        if body_bytes.len() > MAX_AVATAR_UPLOAD_BYTES {
            return Ok((
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({"status": 413, "error": "Payload Too Large", "message": "avatar exceeds 5 MiB limit"})),
            )
                .into_response());
        }
        body_bytes.to_vec()
    };

    if raw_bytes.is_empty() {
        return Err(bad_request("empty avatar upload"));
    }
    let header_info = komga_archive::probe_image_reader(raw_bytes.as_slice())
        .map_err(|_| bad_request("invalid image file"))?
        .ok_or_else(|| bad_request("unsupported image format"))?;
    if !matches!(
        header_info.image.media_type,
        "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/avif"
    ) {
        return Err(bad_request("unsupported image format"));
    }

    let (hash, resized_jpeg) = store::store_resized_avatar_bytes_and_raw(&state, raw_bytes)
        .await
        .map_err(|e| {
            bad_request(&format!(
                "failed to process avatar image: {}",
                sanitize_error(&e)
            ))
        })?;

    let avatar_file = files::sync_avatar_to_dir(&state, kind, &canonical, &resized_jpeg)
        .await
        .map_err(|e| internal_error(sanitize_error(&e)))?;

    let existing = store::load_profile_row(&state, kind, &canonical).await?;
    let existing_json_file = existing.as_ref().and_then(|r| r.user_json_file.clone());
    let existing_bio = existing.as_ref().and_then(|r| r.user_bio.clone());
    let existing_links =
        store::parse_links_json(existing.as_ref().and_then(|r| r.user_links_json.as_deref()));
    let existing_source = existing
        .as_ref()
        .and_then(|r| r.user_source.clone())
        .unwrap_or_else(|| "api".into());
    let updated_at = chrono::Utc::now().format("%Y-%m-%d").to_string();

    let file_payload = files::UserProfileFile {
        name: Some(canonical.clone()),
        aliases,
        bio: existing_bio,
        links: existing_links,
        avatar: Some(avatar_file.clone()),
        source: Some(existing_source.clone()),
        updated_at: Some(updated_at.clone()),
    };
    let json_file = files::sync_json_to_dir(
        &state,
        kind,
        &canonical,
        existing_json_file.as_deref(),
        &file_payload,
    )
    .await
    .map_err(|e| internal_error(sanitize_error(&e)))?;

    {
        let mut tx = state
            .pools
            .writer
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_error)?;
        store::ensure_profile_row(&mut tx, kind, &canonical)
            .await
            .map_err(db_error)?;
        sqlx::query(
            "UPDATE rr_creator_profile SET
                user_avatar_hash = ?,
                user_avatar_file = ?,
                user_json_file = ?,
                user_source = COALESCE(user_source, ?),
                user_updated_at = COALESCE(user_updated_at, ?),
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE kind = ? AND canonical = ?",
        )
        .bind(&hash)
        .bind(&avatar_file)
        .bind(&json_file)
        .bind(&existing_source)
        .bind(&updated_at)
        .bind(kind.as_str())
        .bind(&canonical)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
    }

    Ok(Json(store::load_profile_response(&state, kind, &canonical).await?).into_response())
}

async fn delete_profile(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((kind_raw, name)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = parse_kind(&kind_raw)?;
    let (canonical, _, _) = resolve_creator_group(&state, kind, &name).await?;

    let existing = store::load_profile_row(&state, kind, &canonical).await?;
    let json_file = existing.as_ref().and_then(|r| r.user_json_file.as_deref());
    let avatar_file = existing
        .as_ref()
        .and_then(|r| r.user_avatar_file.as_deref());
    files::remove_user_files_from_dir(&state, kind, &canonical, json_file, avatar_file).await;

    sqlx::query(
        "UPDATE rr_creator_profile SET
            user_bio = NULL,
            user_links_json = NULL,
            user_avatar_hash = NULL,
            user_avatar_file = NULL,
            user_json_file = NULL,
            user_source = NULL,
            user_updated_at = NULL,
            updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE kind = ? AND canonical = ?",
    )
    .bind(kind.as_str())
    .bind(&canonical)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    Ok(StatusCode::NO_CONTENT)
}

async fn serve_avatar(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Response, ApiError> {
    if !store::is_valid_avatar_hash(&hash) {
        return Err(missing());
    }
    let path = store::avatar_cache_dir(&state).join(format!("{hash}.jpg"));
    let bytes = tokio::fs::read(&path).await.map_err(|_| missing())?;
    let mut resp = ([(header::CONTENT_TYPE, "image/jpeg")], Body::from(bytes)).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MissingQuery {
    kind: Option<String>,
    library_id: Option<String>,
    format: Option<String>,
    page: u32,
    size: Option<u32>,
    unpaged: bool,
}

async fn list_missing(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<MissingQuery>,
) -> Result<Response, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = match params.kind.as_deref() {
        Some(k) => parse_kind(k)?,
        None => CreatorKind::Author,
    };
    let libraries = parse_library_ids(params.library_id.as_deref());

    let mut q = catalog::discovery_scope(&user);
    push_visible_scope(&mut q, &libraries);
    match kind {
        CreatorKind::Author => q.push(
            " SELECT COALESCE(ca.canonical, ba.name) AS name,
                     COUNT(DISTINCT vb.id) AS books_count,
                     COUNT(DISTINCT vb.series_id) AS series_count
              FROM book_author ba
              JOIN visible_book vb ON vb.id = ba.book_id
              LEFT JOIN rr_creator_alias ca ON ca.kind = 'author' AND ca.alias = ba.name
              WHERE trim(ba.name) <> ''
              GROUP BY COALESCE(ca.canonical, ba.name)
              ORDER BY books_count DESC, name COLLATE KOMGA_SORT ASC",
        ),
        CreatorKind::Circle => q.push(
            " SELECT COALESCE(ca.canonical, sm.publisher) AS name,
                     COUNT(DISTINCT vb.id) AS books_count,
                     COUNT(DISTINCT vs.id) AS series_count
              FROM series_metadata sm
              JOIN visible_series vs ON vs.id = sm.series_id
              LEFT JOIN visible_book vb ON vb.series_id = vs.id
              LEFT JOIN rr_creator_alias ca ON ca.kind = 'circle' AND ca.alias = sm.publisher
              WHERE trim(coalesce(sm.publisher, '')) <> ''
              GROUP BY COALESCE(ca.canonical, sm.publisher)
              ORDER BY books_count DESC, name COLLATE KOMGA_SORT ASC",
        ),
    };

    let rows: Vec<(String, i64, i64)> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let profiled = store::load_all_profiled_canonicals(&state, kind).await?;
    let alias_map = load_alias_map(&state, kind).await?;

    let missing_rows: Vec<(String, i64, i64, Vec<String>)> = rows
        .into_iter()
        .filter(|(name, _, _)| !profiled.contains_key(name))
        .map(|(name, books_count, series_count)| {
            let aliases = alias_map.get(&name).cloned().unwrap_or_default();
            (name, books_count, series_count, aliases)
        })
        .collect();

    if params
        .format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("text"))
    {
        let body = if params.unpaged || params.size.is_none() {
            missing_rows
                .iter()
                .map(|(name, _, _, _)| name.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            let size = usize::try_from(params.size.unwrap_or(50).clamp(1, 500)).unwrap_or(50);
            let start = usize::try_from(params.page)
                .unwrap_or(0)
                .saturating_mul(size);
            missing_rows
                .iter()
                .skip(start)
                .take(size)
                .map(|(name, _, _, _)| name.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        return Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body).into_response());
    }

    let total = missing_rows.len() as i64;
    let size = if params.unpaged {
        total.max(20)
    } else {
        i64::from(params.size.unwrap_or(50).clamp(1, 500))
    };
    let number = if params.unpaged {
        0
    } else {
        i64::from(params.page)
    };
    let page_items: Vec<Value> = if params.unpaged {
        missing_rows
            .into_iter()
            .map(|(name, books_count, series_count, aliases)| {
                json!({
                    "name": name,
                    "booksCount": books_count,
                    "seriesCount": series_count,
                    "aliases": aliases,
                })
            })
            .collect()
    } else {
        let start = usize::try_from(number.saturating_mul(size)).unwrap_or(usize::MAX);
        let limit = usize::try_from(size).unwrap_or(50);
        missing_rows
            .into_iter()
            .skip(start)
            .take(limit)
            .map(|(name, books_count, series_count, aliases)| {
                json!({
                    "name": name,
                    "booksCount": books_count,
                    "seriesCount": series_count,
                    "aliases": aliases,
                })
            })
            .collect()
    };

    Ok(Json(
        Page {
            rows: page_items,
            total,
            number,
            size,
            sorted: true,
        }
        .json(),
    )
    .into_response())
}

async fn reload_profiles(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<files::ReloadSummary>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let summary = files::reload_user_profiles(&state)
        .await
        .map_err(|e| internal_error(sanitize_error(&e)))?;
    Ok(Json(summary))
}

async fn sync_ehtag(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<ehtag::EhTagSyncSummary>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let summary = ehtag::sync_ehtag_db(&state)
        .await
        .map_err(|e| internal_error(sanitize_error(&e)))?;
    Ok(Json(summary))
}

async fn ehtag_status(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<ehtag::EhTagStatusResponse>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    Ok(Json(ehtag::get_status(&state).await?))
}

async fn refresh_profile(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((kind_raw, name)): Path<(String, String)>,
) -> Result<Json<CreatorProfileResponse>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = parse_kind(&kind_raw)?;
    let (canonical, _, _) = resolve_creator_group(&state, kind, &name).await?;

    let row = store::load_profile_row(&state, kind, &canonical).await?;
    if let Some(ref r) = row
        && let Some(ref tag) = r.ehtag_tag
    {
        let bind_src = r.ehtag_bind_source.as_deref().unwrap_or("auto");
        let _ = ehtag::apply_ehtag_to_creator(&state, kind, &canonical, tag, bind_src, false).await;
    }

    let updated_row = store::load_profile_row(&state, kind, &canonical).await?;
    if let Some(r) = updated_row {
        let mut combined_links = store::parse_links_json(r.user_links_json.as_deref());
        combined_links.extend(store::parse_links_json(r.ehtag_links_json.as_deref()));
        pixiv::refresh_from_links_or_id(
            &state,
            kind,
            &canonical,
            &combined_links,
            r.pixiv_user_id.as_deref(),
        )
        .await;
    }

    Ok(Json(
        store::load_profile_response(&state, kind, &canonical).await?,
    ))
}

async fn get_candidates(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((kind_raw, name)): Path<(String, String)>,
) -> Result<Json<ehtag::CandidatesResponse>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = parse_kind(&kind_raw)?;
    let (canonical, _, all_names) = resolve_creator_group(&state, kind, &name).await?;
    Ok(Json(
        ehtag::find_candidates(&state, kind, &canonical, &all_names).await?,
    ))
}

async fn accept_candidate(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((kind_raw, name, tag)): Path<(String, String, String)>,
) -> Result<Json<CreatorProfileResponse>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = parse_kind(&kind_raw)?;
    let (canonical, _, _) = resolve_creator_group(&state, kind, &name).await?;
    ehtag::accept_candidate(&state, kind, &canonical, &tag).await?;
    Ok(Json(
        store::load_profile_response(&state, kind, &canonical).await?,
    ))
}

async fn reject_candidate(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((kind_raw, name, tag)): Path<(String, String, String)>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let kind = parse_kind(&kind_raw)?;
    let (canonical, _, _) = resolve_creator_group(&state, kind, &name).await?;
    ehtag::reject_candidate(&state, kind, &canonical, &tag).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_parser_strips_blocked_images_and_extracts_links() {
        let parsed = ehtag::parse_ehtag_entry(
            "artist",
            "mizuno mizuno",
            "![x](https://x.com/a.jpg) 水野みずの",
            "![ok](https://example.org/a.png)\n同人作家 [主页](https://example.org)",
            "[Pixiv](https://www.pixiv.net/users/123)\n[X](https://x.com/mizuno)",
        );
        assert_eq!(parsed.name, "水野みずの");
        assert_eq!(parsed.image_urls, vec!["https://example.org/a.png"]);
        assert_eq!(parsed.links.len(), 3);
        assert!(parsed.intro.contains("同人作家 主页"));
        assert!(!parsed.intro.contains("!["));
    }

    #[test]
    fn pbs_twimg_allowed_only_for_images_while_x_twitter_tco_other_twimg_blocked() {
        assert!(is_pbs_twimg_host("pbs.twimg.com"));
        assert!(is_pbs_twimg_host("PBS.TWIMG.COM."));
        assert!(!is_pbs_twimg_host("abs.twimg.com"));
        assert!(!is_pbs_twimg_host("x.com"));

        assert!(!is_blocked_image_host("pbs.twimg.com"));
        assert!(is_blocked_image_host("abs.twimg.com"));
        assert!(is_blocked_image_host("twimg.com"));
        assert!(is_blocked_image_host("x.com"));
        assert!(is_blocked_image_host("www.x.com"));
        assert!(is_blocked_image_host("twitter.com"));
        assert!(is_blocked_image_host("t.co"));

        assert!(is_blocked_external_host("pbs.twimg.com"));
        assert!(is_blocked_external_host("x.com"));
        assert!(is_blocked_external_host("twitter.com"));
        assert!(is_blocked_external_host("t.co"));
    }

    #[test]
    fn ehtag_image_priority_prefers_profile_images_then_media_then_others() {
        let parsed = ehtag::parse_ehtag_entry(
            "artist",
            "priority-test",
            "![bad-x](https://x.com/avatar.jpg) ![bad-abs](https://abs.twimg.com/a.png) テスト作家",
            "![m](https://pbs.twimg.com/media/sample.jpg)\n![other](https://example.org/c.png)\n![pf](https://pbs.twimg.com/profile_images/123/av.jpg)",
            "",
        );
        assert_eq!(
            parsed.image_urls,
            vec![
                "https://pbs.twimg.com/profile_images/123/av.jpg",
                "https://pbs.twimg.com/media/sample.jpg",
                "https://example.org/c.png",
            ]
        );
    }

    #[test]
    fn pixiv_url_parser_supports_users_member_and_pixiv_me() {
        assert!(matches!(
            pixiv::parse_pixiv_url("https://www.pixiv.net/users/12345"),
            Some(pixiv::PixivTarget::UserId(id)) if id == "12345"
        ));
        assert!(matches!(
            pixiv::parse_pixiv_url("https://www.pixiv.net/en/users/98765"),
            Some(pixiv::PixivTarget::UserId(id)) if id == "98765"
        ));
        assert!(matches!(
            pixiv::parse_pixiv_url("https://www.pixiv.net/member.php?id=555"),
            Some(pixiv::PixivTarget::UserId(id)) if id == "555"
        ));
        assert!(matches!(
            pixiv::parse_pixiv_url("https://pixiv.me/kuroi_slug"),
            Some(pixiv::PixivTarget::PixivMe(slug)) if slug == "kuroi_slug"
        ));
    }

    #[test]
    fn kana_romaji_conversion_works() {
        assert_eq!(ehtag::kana_to_romaji("みずの"), "mizuno");
        assert_eq!(ehtag::kana_to_romaji("くろねこ"), "kuroneko");
    }

    #[test]
    fn sanitize_error_redacts_proxy_userinfo() {
        let err =
            anyhow::anyhow!("error sending request via http://user:secret@127.0.0.1:7890/path");
        let sanitized = sanitize_error(&err);
        assert!(!sanitized.contains("user"));
        assert!(!sanitized.contains("secret"));
        assert!(sanitized.contains("http://***@127.0.0.1:7890/path"));
    }
}
