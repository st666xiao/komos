use crate::compat::db_error;
use crate::error::ApiError;
use crate::m7_creators::{CreatorKind, names_similar, normalize_creator_key};
use crate::state::AppState;
use flate2::read::GzDecoder;
use komga_core::nfkc;
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, QueryBuilder, Sqlite};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use unicode_normalization::UnicodeNormalization;

use super::{CreatorLink, infer_link_label, is_blocked_image_host, pixiv, store};

const MAX_EHTAG_GZ_BYTES: usize = 64 * 1024 * 1024;
const MAX_EHTAG_JSON_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct ParsedEhTagEntry {
    pub(crate) namespace: String,
    pub(crate) tag: String,
    pub(crate) name: String,
    pub(crate) raw_name: String,
    pub(crate) intro: String,
    pub(crate) links: Vec<CreatorLink>,
    pub(crate) image_urls: Vec<String>,
    pub(crate) groups: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EhTagSyncSummary {
    pub(crate) version: String,
    pub(crate) entries_count: i64,
    pub(crate) tag_names_count: i64,
    pub(crate) bound_profiles: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EhTagStatusResponse {
    pub(crate) synced_at: Option<String>,
    pub(crate) version: String,
    pub(crate) entries_count: i64,
    pub(crate) tag_names_count: i64,
    pub(crate) last_error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateItem {
    pub(crate) tag: String,
    pub(crate) name: String,
    pub(crate) intro: String,
    pub(crate) links: Vec<CreatorLink>,
    pub(crate) avatar_url: Option<String>,
    pub(crate) has_avatar: bool,
    pub(crate) reasons: Vec<&'static str>,
    pub(crate) shared_circles: Vec<String>,
    pub(crate) has_pixiv: bool,
    pub(crate) has_x: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidatesResponse {
    pub(crate) kind: &'static str,
    pub(crate) name: String,
    pub(crate) already_bound: bool,
    pub(crate) candidates: Vec<CandidateItem>,
}

fn is_allowed_http_url(raw: &str) -> Option<url::Url> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    Some(url)
}

fn parse_markdown_constructs(input: &str) -> (String, Vec<String>, Vec<CreatorLink>) {
    let mut cleaned = String::with_capacity(input.len());
    let mut images = Vec::new();
    let mut links = Vec::new();
    let mut seen_urls = HashSet::new();

    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'!'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && let Some(close_bracket) = input[i + 2..].find(']')
        {
            let after_bracket = i + 2 + close_bracket + 1;
            if after_bracket < bytes.len()
                && bytes[after_bracket] == b'('
                && let Some(close_paren) = input[after_bracket + 1..].find(')')
            {
                let url_raw = input[after_bracket + 1..after_bracket + 1 + close_paren].trim();
                if let Some(parsed) = is_allowed_http_url(url_raw)
                    && let Some(host) = parsed.host_str()
                    && !is_blocked_image_host(host)
                {
                    let url_str = parsed.to_string();
                    if !images.contains(&url_str) {
                        images.push(url_str);
                    }
                }
                i = after_bracket + 1 + close_paren + 1;
                continue;
            }
        }
        if bytes[i] == b'['
            && let Some(close_bracket) = input[i + 1..].find(']')
        {
            let label = input[i + 1..i + 1 + close_bracket].trim();
            let after_bracket = i + 1 + close_bracket + 1;
            if after_bracket < bytes.len()
                && bytes[after_bracket] == b'('
                && let Some(close_paren) = input[after_bracket + 1..].find(')')
            {
                let url_raw = input[after_bracket + 1..after_bracket + 1 + close_paren].trim();
                if let Some(parsed) = is_allowed_http_url(url_raw) {
                    let url_str = parsed.to_string();
                    if seen_urls.insert(url_str.clone()) {
                        let final_label = if label.is_empty() {
                            infer_link_label(&url_str)
                        } else {
                            label.to_owned()
                        };
                        links.push(CreatorLink {
                            label: final_label,
                            url: url_str,
                        });
                    }
                }
                cleaned.push_str(label);
                i = after_bracket + 1 + close_paren + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        cleaned.push(ch);
        i += ch.len_utf8();
    }

    (cleaned.trim().to_owned(), images, links)
}

fn extract_bracketed_groups(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (open, close) in [('「', '」'), ('『', '』'), ('【', '】')] {
        let mut rest = text;
        while let Some(start) = rest.find(open) {
            let after = &rest[start + open.len_utf8()..];
            let Some(end) = after.find(close) else {
                break;
            };
            let item = after[..end].trim();
            if !item.is_empty() && item.chars().count() <= 40 && !out.iter().any(|x| x == item) {
                out.push(item.to_owned());
            }
            rest = &after[end + close.len_utf8()..];
        }
    }
    let mut rest = text;
    while let Some(pos) = rest.find("group:") {
        let after = &rest[pos + 6..];
        let end = after
            .find(['\n', '\r', ',', ';', ']', ')', '`', ' '])
            .unwrap_or(after.len());
        let item = after[..end].trim();
        if !item.is_empty() && !out.iter().any(|x| x == item) {
            out.push(item.to_owned());
        }
        rest = &after[end..];
    }
    out
}

pub(crate) fn prioritize_image_urls(urls: &[String]) -> Vec<String> {
    let mut filtered: Vec<(u8, usize, String)> = urls
        .iter()
        .enumerate()
        .filter_map(|(idx, raw)| {
            let parsed = is_allowed_http_url(raw)?;
            let host = parsed.host_str()?;
            if is_blocked_image_host(host) {
                return None;
            }
            let path = parsed.path();
            let priority = if path.contains("/profile_images/") {
                0
            } else if path.contains("/media/") {
                1
            } else {
                2
            };
            Some((priority, idx, parsed.to_string()))
        })
        .collect();
    filtered.sort_by_key(|(priority, idx, _)| (*priority, *idx));
    filtered.into_iter().map(|(_, _, url)| url).collect()
}

pub(crate) fn parse_ehtag_entry(
    namespace: &str,
    tag: &str,
    raw_name: &str,
    raw_intro: &str,
    raw_links: &str,
) -> ParsedEhTagEntry {
    let (clean_name, mut name_imgs, _) = parse_markdown_constructs(raw_name);
    let (clean_intro, intro_imgs, intro_links) = parse_markdown_constructs(raw_intro);
    let (_, link_imgs, mut parsed_links) = parse_markdown_constructs(raw_links);

    let mut raw_image_urls = Vec::new();
    for url in intro_imgs
        .into_iter()
        .chain(name_imgs.drain(..))
        .chain(link_imgs)
    {
        if !raw_image_urls.contains(&url) {
            raw_image_urls.push(url);
        }
    }
    let image_urls = prioritize_image_urls(&raw_image_urls);

    let mut seen_urls: HashSet<String> = parsed_links.iter().map(|l| l.url.clone()).collect();
    for link in intro_links {
        if seen_urls.insert(link.url.clone()) {
            parsed_links.push(link);
        }
    }
    // Also accept bare URLs in raw_links lines.
    for token in raw_links.split_whitespace() {
        if (token.starts_with("http://") || token.starts_with("https://"))
            && let Some(parsed) = is_allowed_http_url(token)
        {
            let url_str = parsed.to_string();
            if seen_urls.insert(url_str.clone()) {
                parsed_links.push(CreatorLink {
                    label: infer_link_label(&url_str),
                    url: url_str,
                });
            }
        }
    }

    let mut groups = extract_bracketed_groups(&clean_intro);
    for g in extract_bracketed_groups(&clean_name) {
        if !groups.contains(&g) {
            groups.push(g);
        }
    }

    let display_name = if clean_name.is_empty() {
        tag.to_owned()
    } else {
        clean_name
    };

    ParsedEhTagEntry {
        namespace: namespace.to_owned(),
        tag: tag.trim().to_lowercase(),
        name: display_name,
        raw_name: raw_name.to_owned(),
        intro: clean_intro,
        links: parsed_links,
        image_urls,
        groups,
    }
}

pub(crate) type ParsedEhTagTagName = (String, String, String);
pub(crate) type ParsedEhTagPayload = (String, Vec<ParsedEhTagEntry>, Vec<ParsedEhTagTagName>);

pub(crate) fn parse_ehtag_gz_payload(gz_bytes: &[u8]) -> anyhow::Result<ParsedEhTagPayload> {
    let decoder = GzDecoder::new(gz_bytes);
    let mut raw = Vec::new();
    decoder
        .take(MAX_EHTAG_JSON_BYTES + 1)
        .read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_EHTAG_JSON_BYTES {
        anyhow::bail!("EhTag JSON exceeds size limit");
    }
    let payload: Value = serde_json::from_slice(&raw)?;
    let version = payload
        .get("head")
        .and_then(|h| h.get("sha"))
        .and_then(Value::as_str)
        .map(|s| s.chars().take(12).collect::<String>())
        .filter(|s| !s.is_empty())
        .or_else(|| payload.get("version").map(|v| v.to_string()))
        .unwrap_or_default();

    let mut entries = Vec::new();
    let mut tag_names = Vec::new();
    let mut seen_tag_names = HashSet::new();
    let Some(data_arr) = payload.get("data").and_then(Value::as_array) else {
        anyhow::bail!("EhTag JSON missing data array");
    };
    for ns_block in data_arr {
        let Some(ns_raw) = ns_block.get("namespace").and_then(Value::as_str) else {
            continue;
        };
        let ns = ns_raw.trim().to_ascii_lowercase();
        if ns.is_empty() || ns == "rows" {
            continue;
        }
        let Some(map) = ns_block.get("data").and_then(Value::as_object) else {
            continue;
        };
        for (tag, info) in map {
            let tag_key = tag.trim().to_lowercase();
            if tag_key.is_empty() {
                continue;
            }
            let raw_name = info.get("name").and_then(Value::as_str).unwrap_or("");
            let clean_name = parse_markdown_constructs(raw_name).0;
            let name_zh = if clean_name.is_empty() {
                tag_key.clone()
            } else {
                clean_name
            };
            if seen_tag_names.insert((ns.clone(), tag_key.clone())) {
                tag_names.push((ns.clone(), tag_key.clone(), name_zh));
            }
            if matches!(ns.as_str(), "artist" | "group") {
                let raw_intro = info.get("intro").and_then(Value::as_str).unwrap_or("");
                let raw_links = info.get("links").and_then(Value::as_str).unwrap_or("");
                entries.push(parse_ehtag_entry(
                    &ns, &tag_key, raw_name, raw_intro, raw_links,
                ));
            }
        }
    }
    Ok((version, entries, tag_names))
}

pub(crate) async fn sync_ehtag_db(state: &AppState) -> anyhow::Result<EhTagSyncSummary> {
    let _guard = state.creator_profiles.ehtag_sync_lock.lock().await;
    let url = state.config.creator_profiles.ehtag_db_url.clone();

    let result: anyhow::Result<EhTagSyncSummary> = async {
        let gz_bytes = super::http_get_bytes(
            &state.creator_profiles.http_client,
            &url,
            None,
            MAX_EHTAG_GZ_BYTES,
        )
        .await?;
        let (version, entries, tag_names) =
            tokio::task::spawn_blocking(move || parse_ehtag_gz_payload(&gz_bytes)).await??;
        let entries_count = entries.len() as i64;
        let tag_names_count = tag_names.len() as i64;

        {
            let mut tx = state.pools.writer.begin_with("BEGIN IMMEDIATE").await?;
            sqlx::query("DELETE FROM rr_ehtag_entry")
                .execute(&mut *tx)
                .await?;
            for entry in &entries {
                sqlx::query(
                    "INSERT INTO rr_ehtag_entry(
                        namespace, tag, name, raw_name, intro, links_json, image_urls_json, groups_json
                     ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&entry.namespace)
                .bind(&entry.tag)
                .bind(&entry.name)
                .bind(&entry.raw_name)
                .bind(&entry.intro)
                .bind(serde_json::to_string(&entry.links)?)
                .bind(serde_json::to_string(&entry.image_urls)?)
                .bind(serde_json::to_string(&entry.groups)?)
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query("DELETE FROM rr_ehtag_tag_name")
                .execute(&mut *tx)
                .await?;
            for chunk in tag_names.chunks(250) {
                let mut qb = QueryBuilder::<Sqlite>::new(
                    "INSERT OR REPLACE INTO rr_ehtag_tag_name(namespace, tag, name_zh) ",
                );
                qb.push_values(chunk, |mut b, (ns, tag, name_zh)| {
                    b.push_bind(ns).push_bind(tag).push_bind(name_zh);
                });
                qb.build().execute(&mut *tx).await?;
            }
            sqlx::query(
                "INSERT INTO rr_ehtag_meta(id, version, source_url, synced_at, entries_count, last_error)
                 VALUES (1, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?, NULL)
                 ON CONFLICT(id) DO UPDATE SET
                   version = excluded.version,
                   source_url = excluded.source_url,
                   synced_at = excluded.synced_at,
                   entries_count = excluded.entries_count,
                   last_error = NULL",
            )
            .bind(&version)
            .bind(&url)
            .bind(entries_count)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }

        let bound_profiles = rebind_and_apply_ehtag(state).await?;
        Ok(EhTagSyncSummary {
            version,
            entries_count,
            tag_names_count,
            bound_profiles,
        })
    }
    .await;

    if let Err(ref err) = result {
        let msg = super::sanitize_error(err);
        let _ = sqlx::query(
            "INSERT INTO rr_ehtag_meta(id, source_url, last_error) VALUES (1, ?, ?)
             ON CONFLICT(id) DO UPDATE SET last_error = excluded.last_error",
        )
        .bind(&url)
        .bind(&msg)
        .execute(&state.pools.writer)
        .await;
    }

    result
}

pub(crate) async fn get_status(state: &AppState) -> Result<EhTagStatusResponse, ApiError> {
    let row: Option<(Option<String>, String, i64, Option<String>)> = sqlx::query_as(
        "SELECT synced_at, version, entries_count, last_error FROM rr_ehtag_meta WHERE id = 1",
    )
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let tag_names_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rr_ehtag_tag_name")
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(match row {
        Some((synced_at, version, entries_count, last_error)) => EhTagStatusResponse {
            synced_at,
            version,
            entries_count,
            tag_names_count,
            last_error,
        },
        None => EhTagStatusResponse {
            synced_at: None,
            version: String::new(),
            entries_count: 0,
            tag_names_count,
            last_error: None,
        },
    })
}

pub(crate) async fn needs_periodic_sync(state: &AppState) -> bool {
    let row: Option<(Option<String>, i64)> =
        sqlx::query_as("SELECT synced_at, entries_count FROM rr_ehtag_meta WHERE id = 1")
            .fetch_optional(&state.pools.reader)
            .await
            .ok()
            .flatten();
    let Some((Some(synced_at), count)) = row else {
        return false;
    };
    if count == 0 {
        return false;
    }
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&synced_at) else {
        return false;
    };
    let age = chrono::Utc::now().signed_duration_since(parsed.with_timezone(&chrono::Utc));
    age.num_seconds() >= (state.config.creator_profiles.ehtag_refresh_days as i64) * 86_400
}

#[derive(Debug, Clone, FromRow)]
pub(crate) struct EhTagEntryRow {
    pub(crate) tag: String,
    pub(crate) name: String,
    pub(crate) raw_name: String,
    pub(crate) intro: String,
    pub(crate) links_json: String,
    pub(crate) image_urls_json: String,
    pub(crate) groups_json: String,
}

async fn load_ehtag_entry(
    state: &AppState,
    namespace: &str,
    tag: &str,
) -> Result<Option<EhTagEntryRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT tag, name, raw_name, intro, links_json, image_urls_json, groups_json
         FROM rr_ehtag_entry WHERE namespace = ? AND tag = ?",
    )
    .bind(namespace)
    .bind(tag.trim().to_lowercase())
    .fetch_optional(&state.pools.reader)
    .await
}

pub(crate) async fn apply_ehtag_to_creator(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    tag: &str,
    bind_source: &str,
    trigger_pixiv_if_unset: bool,
) -> anyhow::Result<bool> {
    let ns = match kind {
        CreatorKind::Author => "artist",
        CreatorKind::Circle => "group",
    };
    let tag_lower = tag.trim().to_lowercase();
    let Some(entry) = load_ehtag_entry(state, ns, &tag_lower).await? else {
        return Ok(false);
    };

    let existing_avatar: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT ehtag_avatar_url, ehtag_avatar_hash FROM rr_creator_profile WHERE kind = ? AND canonical = ?",
    )
    .bind(kind.as_str())
    .bind(canonical)
    .fetch_optional(&state.pools.reader)
    .await?;

    let raw_image_urls: Vec<String> =
        serde_json::from_str(&entry.image_urls_json).unwrap_or_default();
    let ordered_urls = prioritize_image_urls(&raw_image_urls);

    let reuse = existing_avatar.as_ref().and_then(|(old_url, old_hash)| {
        let u = old_url.as_ref()?;
        let h = old_hash.as_ref()?;
        ordered_urls.contains(u).then(|| (u.clone(), h.clone()))
    });

    let (avatar_url, avatar_hash) = if let Some((u, h)) = reuse {
        (Some(u), Some(h))
    } else {
        let mut chosen: (Option<String>, Option<String>) = (None, None);
        for url in ordered_urls {
            state.creator_profiles.acquire_pixiv_slot().await;
            match super::download_and_cache_avatar(state, &url, None).await {
                Ok(hash) => {
                    chosen = (Some(url), Some(hash));
                    break;
                }
                Err(err) => {
                    tracing::debug!(
                        canonical,
                        url = %url,
                        error = %super::sanitize_error(&err),
                        "skipped ehtag avatar download"
                    );
                }
            }
        }
        chosen
    };

    {
        let mut tx = state.pools.writer.begin_with("BEGIN IMMEDIATE").await?;
        store::ensure_profile_row(&mut tx, kind, canonical).await?;
        sqlx::query(
            "UPDATE rr_creator_profile SET
                ehtag_tag = ?,
                ehtag_bind_source = ?,
                ehtag_bio = ?,
                ehtag_links_json = ?,
                ehtag_avatar_url = ?,
                ehtag_avatar_hash = ?,
                ehtag_updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE kind = ? AND canonical = ?",
        )
        .bind(&entry.tag)
        .bind(bind_source)
        .bind(if entry.intro.trim().is_empty() {
            None
        } else {
            Some(entry.intro.trim())
        })
        .bind(&entry.links_json)
        .bind(avatar_url)
        .bind(avatar_hash)
        .bind(kind.as_str())
        .bind(canonical)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }

    if trigger_pixiv_if_unset {
        let links = store::parse_links_json(Some(&entry.links_json));
        pixiv::maybe_fetch_initial_from_links(state, kind, canonical, &links).await;
    }
    Ok(true)
}

async fn compute_auto_tag_bindings(
    state: &AppState,
    kind: CreatorKind,
) -> anyhow::Result<Vec<(String, String)>> {
    let rows: Vec<(String, String, i64)> = match kind {
        CreatorKind::Author => {
            sqlx::query_as(
                "SELECT COALESCE(ca.canonical, ba.name) AS cname,
                        lower(trim(e.value)) AS tag,
                        COUNT(DISTINCT b.id) AS cnt
                 FROM book_author ba
                 JOIN book b ON b.id = ba.book_id AND b.deleted_at IS NULL
                 JOIN ext_book_tag e ON e.book_id = b.id AND e.namespace = 'artist'
                 LEFT JOIN rr_creator_alias ca ON ca.kind = 'author' AND ca.alias = ba.name
                 WHERE trim(ba.name) <> '' AND trim(e.value) <> ''
                 GROUP BY cname, tag
                 ORDER BY cname, cnt DESC, MIN(e.ord) ASC, tag ASC",
            )
            .fetch_all(&state.pools.reader)
            .await?
        }
        CreatorKind::Circle => {
            sqlx::query_as(
                "SELECT COALESCE(ca.canonical, sm.publisher) AS cname,
                        lower(trim(e.value)) AS tag,
                        COUNT(DISTINCT b.id) AS cnt
                 FROM series_metadata sm
                 JOIN series s ON s.id = sm.series_id AND s.deleted_at IS NULL
                 JOIN book b ON b.series_id = s.id AND b.deleted_at IS NULL
                 JOIN ext_book_tag e ON e.book_id = b.id AND e.namespace = 'group'
                 LEFT JOIN rr_creator_alias ca ON ca.kind = 'circle' AND ca.alias = sm.publisher
                 WHERE trim(coalesce(sm.publisher, '')) <> '' AND trim(e.value) <> ''
                 GROUP BY cname, tag
                 ORDER BY cname, cnt DESC, MIN(e.ord) ASC, tag ASC",
            )
            .fetch_all(&state.pools.reader)
            .await?
        }
    };
    let mut best: Vec<(String, String)> = Vec::new();
    let mut seen = HashSet::new();
    for (cname, tag, _) in rows {
        if seen.insert(cname.clone()) {
            best.push((cname, tag));
        }
    }
    Ok(best)
}

pub(crate) async fn rebind_and_apply_ehtag(state: &AppState) -> anyhow::Result<usize> {
    let mut updated = 0usize;
    for kind in [CreatorKind::Author, CreatorKind::Circle] {
        let auto_bindings = compute_auto_tag_bindings(state, kind).await?;
        let existing: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT canonical, ehtag_tag, ehtag_bind_source FROM rr_creator_profile
             WHERE kind = ? AND ehtag_tag IS NOT NULL",
        )
        .bind(kind.as_str())
        .fetch_all(&state.pools.reader)
        .await?;
        let existing_map: HashMap<String, (Option<String>, Option<String>)> =
            existing.into_iter().map(|(c, t, s)| (c, (t, s))).collect();

        let mut targets: Vec<(String, String, &'static str, bool)> = Vec::new();
        let mut handled = HashSet::new();
        for (canonical, tag) in auto_bindings {
            if let Some((Some(manual_tag), Some(src))) = existing_map.get(&canonical)
                && src == "manual"
            {
                targets.push((canonical.clone(), manual_tag.clone(), "manual", false));
                handled.insert(canonical);
                continue;
            }
            let is_new = !existing_map.contains_key(&canonical);
            targets.push((canonical.clone(), tag, "auto", is_new));
            handled.insert(canonical);
        }
        for (canonical, (tag_opt, src_opt)) in existing_map {
            if !handled.contains(&canonical)
                && let Some(tag) = tag_opt
                && src_opt.as_deref() == Some("manual")
            {
                targets.push((canonical, tag, "manual", false));
            }
        }

        let mut inline_pixiv = 0usize;
        let mut deferred_pixiv: Vec<(CreatorKind, String, Vec<CreatorLink>)> = Vec::new();
        for (canonical, tag, bind_src, trigger_pixiv) in targets {
            let fetch_inline = trigger_pixiv && inline_pixiv < 5;
            if apply_ehtag_to_creator(state, kind, &canonical, &tag, bind_src, fetch_inline).await?
            {
                updated += 1;
                if trigger_pixiv {
                    let ns = match kind {
                        CreatorKind::Author => "artist",
                        CreatorKind::Circle => "group",
                    };
                    if let Ok(Some(entry)) = load_ehtag_entry(state, ns, &tag).await {
                        let links = store::parse_links_json(Some(&entry.links_json));
                        if pixiv::extract_pixiv_target(&links).is_some() {
                            if fetch_inline {
                                inline_pixiv += 1;
                            } else {
                                deferred_pixiv.push((kind, canonical, links));
                            }
                        }
                    }
                }
            }
        }
        if !deferred_pixiv.is_empty() {
            let bg_state = state.clone();
            tokio::spawn(async move {
                for (k, c, links) in deferred_pixiv {
                    pixiv::maybe_fetch_initial_from_links(&bg_state, k, &c, &links).await;
                }
            });
        }
    }
    Ok(updated)
}

fn kana_to_hiragana(raw: &str) -> String {
    nfkc(raw)
        .chars()
        .map(|ch| match ch {
            '\u{30A1}'..='\u{30F6}' => char::from_u32(ch as u32 - 0x60).unwrap_or(ch),
            _ => ch,
        })
        .collect()
}

pub(crate) fn kana_to_romaji(raw: &str) -> String {
    let hira: Vec<char> = kana_to_hiragana(raw).chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < hira.len() {
        let c = hira[i];
        if c == 'っ' {
            if i + 1 < hira.len()
                && let Some(next_roma) =
                    lookup_kana_pair(hira[i + 1], None).or_else(|| lookup_kana_single(hira[i + 1]))
                && let Some(first) = next_roma.chars().next()
                && first.is_ascii_alphabetic()
            {
                out.push(first);
            }
            i += 1;
            continue;
        }
        if c == 'ー' {
            if let Some(last) = out.chars().last()
                && matches!(last, 'a' | 'i' | 'u' | 'e' | 'o')
            {
                out.push(last);
            }
            i += 1;
            continue;
        }
        if i + 1 < hira.len()
            && let Some(pair) = lookup_kana_pair(c, Some(hira[i + 1]))
        {
            out.push_str(pair);
            i += 2;
            continue;
        }
        if let Some(single) = lookup_kana_single(c) {
            out.push_str(single);
        } else {
            out.push(c.to_ascii_lowercase());
        }
        i += 1;
    }
    out
}

fn lookup_kana_pair(a: char, b: Option<char>) -> Option<&'static str> {
    let b = b?;
    Some(match (a, b) {
        ('き', 'ゃ') => "kya",
        ('き', 'ゅ') => "kyu",
        ('き', 'ょ') => "kyo",
        ('ぎ', 'ゃ') => "gya",
        ('ぎ', 'ゅ') => "gyu",
        ('ぎ', 'ょ') => "gyo",
        ('し', 'ゃ') => "sha",
        ('し', 'ゅ') => "shu",
        ('し', 'ょ') => "sho",
        ('じ', 'ゃ') => "ja",
        ('じ', 'ゅ') => "ju",
        ('じ', 'ょ') => "jo",
        ('ち', 'ゃ') => "cha",
        ('ち', 'ゅ') => "chu",
        ('ち', 'ょ') => "cho",
        ('に', 'ゃ') => "nya",
        ('に', 'ゅ') => "nyu",
        ('に', 'ょ') => "nyo",
        ('ひ', 'ゃ') => "hya",
        ('ひ', 'ゅ') => "hyu",
        ('ひ', 'ょ') => "hyo",
        ('び', 'ゃ') => "bya",
        ('び', 'ゅ') => "byu",
        ('び', 'ょ') => "byo",
        ('ぴ', 'ゃ') => "pya",
        ('ぴ', 'ゅ') => "pyu",
        ('ぴ', 'ょ') => "pyo",
        ('み', 'ゃ') => "mya",
        ('み', 'ゅ') => "myu",
        ('み', 'ょ') => "myo",
        ('り', 'ゃ') => "rya",
        ('り', 'ゅ') => "ryu",
        ('り', 'ょ') => "ryo",
        _ => return None,
    })
}

fn lookup_kana_single(c: char) -> Option<&'static str> {
    Some(match c {
        'あ' => "a",
        'い' => "i",
        'う' => "u",
        'え' => "e",
        'お' => "o",
        'か' => "ka",
        'き' => "ki",
        'く' => "ku",
        'け' => "ke",
        'こ' => "ko",
        'が' => "ga",
        'ぎ' => "gi",
        'ぐ' => "gu",
        'げ' => "ge",
        'ご' => "go",
        'さ' => "sa",
        'し' => "shi",
        'す' => "su",
        'せ' => "se",
        'そ' => "so",
        'ざ' => "za",
        'じ' => "ji",
        'ず' => "zu",
        'ぜ' => "ze",
        'ぞ' => "zo",
        'た' => "ta",
        'ち' => "chi",
        'つ' => "tsu",
        'て' => "te",
        'と' => "to",
        'だ' => "da",
        'ぢ' => "ji",
        'づ' => "zu",
        'で' => "de",
        'ど' => "do",
        'な' => "na",
        'に' => "ni",
        'ぬ' => "nu",
        'ね' => "ne",
        'の' => "no",
        'は' => "ha",
        'ひ' => "hi",
        'ふ' => "fu",
        'へ' => "he",
        'ほ' => "ho",
        'ば' => "ba",
        'び' => "bi",
        'ぶ' => "bu",
        'べ' => "be",
        'ぼ' => "bo",
        'ぱ' => "pa",
        'ぴ' => "pi",
        'ぷ' => "pu",
        'ぺ' => "pe",
        'ぽ' => "po",
        'ま' => "ma",
        'み' => "mi",
        'む' => "mu",
        'め' => "me",
        'も' => "mo",
        'や' => "ya",
        'ゆ' => "yu",
        'よ' => "yo",
        'ら' => "ra",
        'り' => "ri",
        'る' => "ru",
        'れ' => "re",
        'ろ' => "ro",
        'わ' => "wa",
        'を' => "o",
        'ん' => "n",
        'ぁ' => "a",
        'ぃ' => "i",
        'ぅ' => "u",
        'ぇ' => "e",
        'ぉ' => "o",
        'ゔ' => "vu",
        _ => return None,
    })
}

fn fold_key(s: &str) -> String {
    normalize_creator_key(
        &s.nfd()
            .filter(|ch| !('\u{0300}'..='\u{036f}').contains(ch))
            .collect::<String>(),
    )
}

async fn has_ext_tag_for_creator(
    state: &AppState,
    kind: CreatorKind,
    names: &[String],
) -> Result<bool, ApiError> {
    let mut qb = QueryBuilder::<Sqlite>::new("SELECT EXISTS(");
    match kind {
        CreatorKind::Author => {
            qb.push(
                "SELECT 1 FROM book_author ba
                 JOIN ext_book_tag e ON e.book_id = ba.book_id AND e.namespace = 'artist'
                 WHERE ba.name IN (SELECT value FROM json_each(",
            )
            .push_bind(serde_json::json!(names).to_string())
            .push("))");
        }
        CreatorKind::Circle => {
            qb.push(
                "SELECT 1 FROM series_metadata sm
                 JOIN book b ON b.series_id = sm.series_id
                 JOIN ext_book_tag e ON e.book_id = b.id AND e.namespace = 'group'
                 WHERE sm.publisher IN (SELECT value FROM json_each(",
            )
            .push_bind(serde_json::json!(names).to_string())
            .push("))");
        }
    }
    qb.push(")");
    qb.build_query_scalar::<bool>()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)
}

async fn local_circles_for_author(
    state: &AppState,
    author_names: &[String],
) -> Result<Vec<String>, ApiError> {
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT DISTINCT COALESCE(ca.canonical, sm.publisher) AS circle_name
         FROM book_author ba
         JOIN book b ON b.id = ba.book_id AND b.deleted_at IS NULL
         JOIN series_metadata sm ON sm.series_id = b.series_id
         LEFT JOIN rr_creator_alias ca ON ca.kind = 'circle' AND ca.alias = sm.publisher
         WHERE trim(coalesce(sm.publisher, '')) <> ''
           AND ba.name IN (SELECT value FROM json_each(",
    );
    qb.push_bind(serde_json::json!(author_names).to_string())
        .push("))");
    qb.build_query_scalar::<String>()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)
}

pub(crate) async fn find_candidates(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    all_names: &[String],
) -> Result<CandidatesResponse, ApiError> {
    let profile_row = store::load_profile_row(state, kind, canonical).await?;
    let has_bound_tag = profile_row
        .as_ref()
        .and_then(|r| r.ehtag_tag.as_ref())
        .is_some();
    if has_bound_tag || has_ext_tag_for_creator(state, kind, all_names).await? {
        return Ok(CandidatesResponse {
            kind: kind.as_str(),
            name: canonical.to_owned(),
            already_bound: true,
            candidates: Vec::new(),
        });
    }

    let rejected: HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT ehtag_tag FROM rr_creator_profile_rejected WHERE kind = ? AND canonical = ?",
    )
    .bind(kind.as_str())
    .bind(canonical)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();

    let ns = match kind {
        CreatorKind::Author => "artist",
        CreatorKind::Circle => "group",
    };

    let entries: Vec<EhTagEntryRow> = sqlx::query_as(
        "SELECT tag, name, raw_name, intro, links_json, image_urls_json, groups_json
         FROM rr_ehtag_entry WHERE namespace = ?",
    )
    .bind(ns)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let local_circles = if kind == CreatorKind::Author {
        local_circles_for_author(state, all_names).await?
    } else {
        Vec::new()
    };

    let circle_entries: Vec<EhTagEntryRow> =
        if kind == CreatorKind::Author && !local_circles.is_empty() {
            sqlx::query_as(
                "SELECT tag, name, raw_name, intro, links_json, image_urls_json, groups_json
             FROM rr_ehtag_entry WHERE namespace = 'group'",
            )
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?
        } else {
            Vec::new()
        };

    let mut search_forms = Vec::new();
    for n in all_names {
        let trimmed = n.trim();
        if trimmed.is_empty() {
            continue;
        }
        search_forms.push(trimmed.to_owned());
        let roma = kana_to_romaji(trimmed);
        if !roma.is_empty() && roma != trimmed {
            search_forms.push(roma);
        }
    }
    let search_keys: HashSet<String> = search_forms
        .iter()
        .map(|s| fold_key(s))
        .filter(|k| !k.is_empty())
        .collect();

    let local_circle_keys: Vec<(String, String)> = local_circles
        .iter()
        .filter_map(|c| {
            let k = fold_key(c);
            (!k.is_empty()).then(|| (c.clone(), k))
        })
        .collect();

    let mut matching_circle_intros: Vec<(String, String)> = Vec::new();
    for (circle_name, circle_key) in &local_circle_keys {
        for ce in &circle_entries {
            if fold_key(&ce.name) == *circle_key || fold_key(&ce.tag) == *circle_key {
                matching_circle_intros
                    .push((circle_name.clone(), format!("{} {}", ce.intro, ce.raw_name)));
            }
        }
    }

    struct ScoredCandidate {
        exact: bool,
        shared_circle: bool,
        similar: bool,
        richness: usize,
        item: CandidateItem,
    }

    let mut scored = Vec::new();
    for entry in entries {
        if rejected.contains(&entry.tag) {
            continue;
        }
        let tag_key = fold_key(&entry.tag);
        let name_key = fold_key(&entry.name);
        let name_roma_key = fold_key(&kana_to_romaji(&entry.name));

        let exact = search_keys.contains(&tag_key)
            || search_keys.contains(&name_key)
            || (!name_roma_key.is_empty() && search_keys.contains(&name_roma_key));
        let similar = exact
            || search_forms.iter().any(|sf| {
                names_similar(sf, &entry.tag)
                    || names_similar(sf, &entry.name)
                    || (!name_roma_key.is_empty() && names_similar(sf, &name_roma_key))
            });
        if !exact && !similar {
            continue;
        }

        let groups: Vec<String> = serde_json::from_str(&entry.groups_json).unwrap_or_default();
        let entry_text_folded = fold_key(&format!("{} {}", entry.intro, entry.raw_name));
        let mut shared_circles = Vec::new();
        for (circle_name, circle_key) in &local_circle_keys {
            let in_groups = groups.iter().any(|g| fold_key(g) == *circle_key);
            let in_intro =
                circle_key.chars().count() >= 2 && entry_text_folded.contains(circle_key);
            let reverse_match = matching_circle_intros.iter().any(|(cn, intro_text)| {
                cn == circle_name && {
                    let intro_k = fold_key(intro_text);
                    (!tag_key.is_empty() && intro_k.contains(&tag_key))
                        || (!name_key.is_empty() && intro_k.contains(&name_key))
                }
            });
            if (in_groups || in_intro || reverse_match) && !shared_circles.contains(circle_name) {
                shared_circles.push(circle_name.clone());
            }
        }
        let shared_circle = !shared_circles.is_empty();

        let mut reasons = Vec::new();
        if exact {
            reasons.push("exact_name");
        }
        if shared_circle {
            reasons.push("shared_circle");
        }
        if similar && !exact {
            reasons.push("similar_name");
        }

        let links: Vec<CreatorLink> = serde_json::from_str(&entry.links_json).unwrap_or_default();
        let image_urls: Vec<String> =
            serde_json::from_str(&entry.image_urls_json).unwrap_or_default();
        let has_pixiv = links
            .iter()
            .any(|l| l.url.contains("pixiv.net") || l.url.contains("pixiv.me"));
        let has_x = links
            .iter()
            .any(|l| l.url.contains("x.com/") || l.url.contains("twitter.com/"));
        let richness = links.len()
            + usize::from(!entry.intro.is_empty())
            + usize::from(!image_urls.is_empty());

        scored.push(ScoredCandidate {
            exact,
            shared_circle,
            similar,
            richness,
            item: CandidateItem {
                tag: entry.tag,
                name: entry.name,
                intro: entry.intro,
                links,
                avatar_url: None,
                has_avatar: !image_urls.is_empty(),
                reasons,
                shared_circles,
                has_pixiv,
                has_x,
            },
        });
    }

    scored.sort_by(|a, b| {
        b.exact
            .cmp(&a.exact)
            .then_with(|| b.shared_circle.cmp(&a.shared_circle))
            .then_with(|| b.similar.cmp(&a.similar))
            .then_with(|| {
                b.item
                    .shared_circles
                    .len()
                    .cmp(&a.item.shared_circles.len())
            })
            .then_with(|| b.richness.cmp(&a.richness))
            .then_with(|| a.item.tag.cmp(&b.item.tag))
    });
    scored.truncate(5);

    Ok(CandidatesResponse {
        kind: kind.as_str(),
        name: canonical.to_owned(),
        already_bound: false,
        candidates: scored.into_iter().map(|s| s.item).collect(),
    })
}

pub(crate) async fn accept_candidate(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    tag: &str,
) -> Result<(), ApiError> {
    let ns = match kind {
        CreatorKind::Author => "artist",
        CreatorKind::Circle => "group",
    };
    let tag_lower = tag.trim().to_lowercase();
    if tag_lower.is_empty() {
        return Err(crate::compat::bad_request("tag must not be empty"));
    }
    let exists = load_ehtag_entry(state, ns, &tag_lower)
        .await
        .map_err(db_error)?
        .is_some();
    if !exists {
        return Err(crate::compat::missing());
    }
    sqlx::query(
        "DELETE FROM rr_creator_profile_rejected WHERE kind = ? AND canonical = ? AND ehtag_tag = ?",
    )
    .bind(kind.as_str())
    .bind(canonical)
    .bind(&tag_lower)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    apply_ehtag_to_creator(state, kind, canonical, &tag_lower, "manual", true)
        .await
        .map_err(|e| ApiError(komga_core::AppError::Internal(super::sanitize_error(&e))))?;
    Ok(())
}

pub(crate) async fn reject_candidate(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    tag: &str,
) -> Result<(), ApiError> {
    let tag_lower = tag.trim().to_lowercase();
    if tag_lower.is_empty() {
        return Err(crate::compat::bad_request("tag must not be empty"));
    }
    sqlx::query(
        "INSERT OR IGNORE INTO rr_creator_profile_rejected(kind, canonical, ehtag_tag) VALUES (?, ?, ?)",
    )
    .bind(kind.as_str())
    .bind(canonical)
    .bind(&tag_lower)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;
    Ok(())
}
