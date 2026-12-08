use crate::m7_creators::CreatorKind;
use crate::state::AppState;
use reqwest::header;
use serde_json::Value;
use std::collections::HashSet;

use super::{CreatorLink, infer_link_label, is_blocked_image_host, store};

const MAX_PIXIV_JSON_BYTES: usize = 512 * 1024;
const MAX_PIXIV_HTML_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub(crate) enum PixivTarget {
    UserId(String),
    PixivMe(String),
}

pub(crate) fn extract_pixiv_target(links: &[CreatorLink]) -> Option<PixivTarget> {
    for link in links {
        if let Some(target) = parse_pixiv_url(&link.url) {
            return Some(target);
        }
    }
    None
}

pub(crate) fn parse_pixiv_url(raw: &str) -> Option<PixivTarget> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "pixiv.me" || host == "www.pixiv.me" {
        let slug = parsed.path().trim_matches('/');
        if !slug.is_empty()
            && !slug.contains('/')
            && slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Some(PixivTarget::PixivMe(slug.to_owned()));
        }
    }
    if host == "pixiv.net" || host.ends_with(".pixiv.net") || parsed.path().contains("/users/") {
        let segments: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
        for pair in segments.windows(2) {
            if pair[0] == "users"
                && pair[1].bytes().all(|b| b.is_ascii_digit())
                && !pair[1].is_empty()
            {
                return Some(PixivTarget::UserId(pair[1].to_owned()));
            }
        }
        if parsed.path() == "/member.php" {
            for (k, v) in parsed.query_pairs() {
                if k == "id" && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                    return Some(PixivTarget::UserId(v.into_owned()));
                }
            }
        }
    }
    None
}

async fn resolve_pixiv_me(state: &AppState, slug: &str) -> anyhow::Result<String> {
    let base = state
        .config
        .creator_profiles
        .pixiv_base_url
        .trim_end_matches('/');
    let url = if base.eq_ignore_ascii_case("https://www.pixiv.net") {
        format!("https://pixiv.me/{slug}")
    } else {
        format!("{base}/pixiv.me/{slug}")
    };

    let resp = state
        .creator_profiles
        .http_client
        .get(&url)
        .header(header::REFERER, "https://www.pixiv.net/")
        .send()
        .await?;

    if resp.status().is_redirection()
        && let Some(loc) = resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
    {
        if let Some(PixivTarget::UserId(id)) = parse_pixiv_url(loc) {
            return Ok(id);
        }
        if let Ok(base_url) = url::Url::parse(&url)
            && let Ok(joined) = base_url.join(loc)
            && let Some(PixivTarget::UserId(id)) = parse_pixiv_url(joined.as_str())
        {
            return Ok(id);
        }
    }

    if let Some(PixivTarget::UserId(id)) = parse_pixiv_url(resp.url().as_str()) {
        return Ok(id);
    }

    let bytes = super::read_bounded_response(resp, MAX_PIXIV_HTML_BYTES).await?;
    let text = String::from_utf8_lossy(&bytes);
    if let Some(pos) = text.find("/users/") {
        let rest = &text[pos + 7..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Ok(digits);
        }
    }
    anyhow::bail!("could not resolve pixiv.me target")
}

pub(crate) async fn maybe_fetch_initial_from_links(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    links: &[CreatorLink],
) {
    let Some(target) = extract_pixiv_target(links) else {
        return;
    };
    let existing: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT pixiv_user_id, pixiv_updated_at FROM rr_creator_profile WHERE kind = ? AND canonical = ?",
    )
    .bind(kind.as_str())
    .bind(canonical)
    .fetch_optional(&state.pools.reader)
    .await
    .ok()
    .flatten();
    if let Some((Some(_), Some(_))) = existing {
        return;
    }
    if let Err(err) = fetch_and_store_pixiv(state, kind, canonical, target).await {
        tracing::debug!(canonical, error = %super::sanitize_error(&err), "skipped initial pixiv fetch");
    }
}

pub(crate) async fn refresh_from_links_or_id(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    links: &[CreatorLink],
    existing_pixiv_id: Option<&str>,
) {
    let target = extract_pixiv_target(links)
        .or_else(|| existing_pixiv_id.map(|id| PixivTarget::UserId(id.to_owned())));
    let Some(target) = target else {
        return;
    };
    if let Err(err) = fetch_and_store_pixiv(state, kind, canonical, target).await {
        tracing::debug!(canonical, error = %super::sanitize_error(&err), "pixiv refresh failed");
    }
}

pub(crate) async fn fetch_and_store_pixiv(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    target: PixivTarget,
) -> anyhow::Result<()> {
    let res: anyhow::Result<()> = async {
        let user_id = match target {
            PixivTarget::UserId(id) => id,
            PixivTarget::PixivMe(slug) => resolve_pixiv_me(state, &slug).await?,
        };
        if !user_id.bytes().all(|b| b.is_ascii_digit()) || user_id.is_empty() {
            anyhow::bail!("invalid pixiv user id");
        }

        state.creator_profiles.acquire_pixiv_slot().await;

        let base = state
            .config
            .creator_profiles
            .pixiv_base_url
            .trim_end_matches('/');
        let api_url = format!("{base}/ajax/user/{user_id}?full=1");
        let bytes = super::http_get_bytes(
            &state.creator_profiles.http_client,
            &api_url,
            Some("https://www.pixiv.net/"),
            MAX_PIXIV_JSON_BYTES,
        )
        .await?;

        let payload: Value = serde_json::from_slice(&bytes)?;
        if payload.get("error").and_then(Value::as_bool) == Some(true) {
            let msg = payload
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("pixiv returned error");
            anyhow::bail!("{msg}");
        }
        let body = payload
            .get("body")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("pixiv response missing body"))?;

        let bio = body
            .get("comment")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let mut extra_links = Vec::new();
        let mut seen = HashSet::new();
        if let Some(webpage) = body
            .get("webpage")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Ok(parsed) = url::Url::parse(webpage)
            && matches!(parsed.scheme(), "http" | "https")
        {
            let u = parsed.to_string();
            if seen.insert(u.clone()) {
                extra_links.push(CreatorLink {
                    label: infer_link_label(&u),
                    url: u,
                });
            }
        }
        if let Some(social_obj) = body.get("social").and_then(Value::as_object) {
            for (k, v) in social_obj {
                let Some(url_str) = v.get("url").and_then(Value::as_str).map(str::trim) else {
                    continue;
                };
                if let Ok(parsed) = url::Url::parse(url_str)
                    && matches!(parsed.scheme(), "http" | "https")
                {
                    let u = parsed.to_string();
                    if seen.insert(u.clone()) {
                        let label = if k.eq_ignore_ascii_case("twitter") {
                            "X".to_owned()
                        } else {
                            infer_link_label(&u)
                        };
                        extra_links.push(CreatorLink { label, url: u });
                    }
                }
            }
        }

        let pixiv_links_json = if extra_links.is_empty() {
            None
        } else {
            let pixiv_home = format!("https://www.pixiv.net/users/{user_id}");
            if seen.insert(pixiv_home.clone()) {
                extra_links.insert(
                    0,
                    CreatorLink {
                        label: "Pixiv".to_owned(),
                        url: pixiv_home,
                    },
                );
            }
            Some(serde_json::to_string(&extra_links)?)
        };

        let img_url = body
            .get("imageBig")
            .and_then(Value::as_str)
            .or_else(|| body.get("image").and_then(Value::as_str))
            .map(str::trim)
            .filter(|u| !u.is_empty() && !u.contains("no_profile"))
            .and_then(|u| {
                let parsed = url::Url::parse(u).ok()?;
                let host = parsed.host_str()?;
                (!is_blocked_image_host(host) && matches!(parsed.scheme(), "http" | "https"))
                    .then(|| parsed.to_string())
            });

        let avatar_hash = match img_url.as_deref() {
            Some(url) => {
                match super::download_and_cache_avatar(state, url, Some("https://www.pixiv.net/"))
                    .await
                {
                    Ok(h) => Some(h),
                    Err(err) => {
                        tracing::debug!(canonical, error = %super::sanitize_error(&err), "pixiv avatar download failed");
                        None
                    }
                }
            }
            None => None,
        };

        let mut tx = state.pools.writer.begin_with("BEGIN IMMEDIATE").await?;
        store::ensure_profile_row(&mut tx, kind, canonical).await?;
        sqlx::query(
            "UPDATE rr_creator_profile SET
                pixiv_user_id = ?,
                pixiv_bio = COALESCE(?, pixiv_bio),
                pixiv_links_json = COALESCE(?, pixiv_links_json),
                pixiv_avatar_url = COALESCE(?, pixiv_avatar_url),
                pixiv_avatar_hash = COALESCE(?, pixiv_avatar_hash),
                pixiv_updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
                pixiv_last_error = NULL,
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE kind = ? AND canonical = ?",
        )
        .bind(&user_id)
        .bind(bio)
        .bind(pixiv_links_json)
        .bind(img_url)
        .bind(avatar_hash)
        .bind(kind.as_str())
        .bind(canonical)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;

    if let Err(ref err) = res {
        let msg = super::sanitize_error(err);
        if let Ok(mut tx) = state.pools.writer.begin_with("BEGIN IMMEDIATE").await {
            let _ = store::ensure_profile_row(&mut tx, kind, canonical).await;
            let _ = sqlx::query(
                "UPDATE rr_creator_profile SET
                    pixiv_last_error = ?,
                    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE kind = ? AND canonical = ?",
            )
            .bind(&msg)
            .bind(kind.as_str())
            .bind(canonical)
            .execute(&mut *tx)
            .await;
            let _ = tx.commit().await;
        }
    }

    res
}
