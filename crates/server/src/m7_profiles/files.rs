use crate::m7_creators::CreatorKind;
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::{CreatorLink, store};

const MAX_PROFILE_JSON_BYTES: u64 = 512 * 1024;
const MAX_AVATAR_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UserProfileFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) bio: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) links: Vec<CreatorLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) updated_at: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReloadSummary {
    pub(crate) loaded: usize,
    pub(crate) skipped: usize,
}

fn kind_subdir(kind: CreatorKind) -> &'static str {
    match kind {
        CreatorKind::Author => "authors",
        CreatorKind::Circle => "circles",
    }
}

pub(crate) fn safe_filename_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if matches!(ch, '/' | '\\' | '\0' | ':') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "_creator".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn is_safe_relative_filename(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && !trimmed.contains('\0')
        && !trimmed.contains("..")
}

async fn resolve_canonical_for_file(
    state: &AppState,
    kind: CreatorKind,
    stem: &str,
    parsed: &UserProfileFile,
) -> Result<String, sqlx::Error> {
    let mut candidates = Vec::new();
    if let Some(name) = parsed
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        candidates.push(name.to_owned());
    }
    if !stem.trim().is_empty() && !candidates.iter().any(|c| c == stem.trim()) {
        candidates.push(stem.trim().to_owned());
    }
    for alias in &parsed.aliases {
        let trimmed = alias.trim();
        if !trimmed.is_empty() && !candidates.iter().any(|c| c == trimmed) {
            candidates.push(trimmed.to_owned());
        }
    }

    for cand in &candidates {
        if let Some(canon) = sqlx::query_scalar::<_, String>(
            "SELECT canonical FROM rr_creator_alias WHERE kind = ? AND alias = ?",
        )
        .bind(kind.as_str())
        .bind(cand)
        .fetch_optional(&state.pools.reader)
        .await?
        {
            return Ok(canon);
        }
    }
    for cand in &candidates {
        let is_canon: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM rr_creator_alias WHERE kind = ? AND canonical = ?)",
        )
        .bind(kind.as_str())
        .bind(cand)
        .fetch_one(&state.pools.reader)
        .await?;
        if is_canon {
            return Ok(cand.clone());
        }
    }

    Ok(candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| stem.to_owned()))
}

async fn find_avatar_in_dir(
    dir: &Path,
    stem: &str,
    explicit: Option<&str>,
) -> Option<(String, Vec<u8>)> {
    if let Some(rel) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        if !is_safe_relative_filename(rel) {
            return None;
        }
        let path = dir.join(rel);
        let meta = tokio::fs::metadata(&path).await.ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_AVATAR_BYTES {
            return None;
        }
        let bytes = tokio::fs::read(&path).await.ok()?;
        return Some((rel.to_owned(), bytes));
    }

    for ext in ["jpg", "jpeg", "png", "webp", "gif", "avif"] {
        let filename = format!("{stem}.{ext}");
        let path = dir.join(&filename);
        if let Ok(meta) = tokio::fs::metadata(&path).await
            && meta.is_file()
            && meta.len() > 0
            && meta.len() <= MAX_AVATAR_BYTES
            && let Ok(bytes) = tokio::fs::read(&path).await
        {
            return Some((filename, bytes));
        }
    }
    None
}

pub(crate) async fn reload_user_profiles(state: &AppState) -> anyhow::Result<ReloadSummary> {
    let root = state.config.creator_profiles_dir();
    let mut loaded = 0usize;
    let mut skipped = 0usize;
    let mut active_keys: HashSet<(String, String)> = HashSet::new();

    for kind in [CreatorKind::Author, CreatorKind::Circle] {
        let subdir = root.join(kind_subdir(kind));
        let Ok(mut entries) = tokio::fs::read_dir(&subdir).await else {
            continue;
        };
        let mut json_files: Vec<PathBuf> = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                json_files.push(path);
            }
        }
        json_files.sort();

        for path in json_files {
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown.json")
                .to_owned();
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();

            let meta = match tokio::fs::metadata(&path).await {
                Ok(m) if m.is_file() && m.len() <= MAX_PROFILE_JSON_BYTES => m,
                _ => {
                    tracing::warn!(file = %file_name, kind = kind.as_str(), "skipping unreadable or oversized creator profile file");
                    skipped += 1;
                    continue;
                }
            };
            let _ = meta;

            let bytes = match tokio::fs::read(&path).await {
                Ok(b) => b,
                Err(_) => {
                    tracing::warn!(file = %file_name, kind = kind.as_str(), "skipping unreadable creator profile file");
                    skipped += 1;
                    continue;
                }
            };
            let parsed: UserProfileFile = match serde_json::from_slice(&bytes) {
                Ok(p) => p,
                Err(_) => {
                    tracing::warn!(file = %file_name, kind = kind.as_str(), "skipping malformed creator profile JSON");
                    skipped += 1;
                    continue;
                }
            };

            let canonical = resolve_canonical_for_file(state, kind, &stem, &parsed).await?;
            let bio = parsed
                .bio
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let links: Vec<CreatorLink> = parsed
                .links
                .iter()
                .filter_map(|l| {
                    let url = l.url.trim();
                    let ok = url::Url::parse(url).ok().is_some_and(|u| {
                        matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
                    });
                    ok.then(|| CreatorLink {
                        label: if l.label.trim().is_empty() {
                            super::infer_link_label(url)
                        } else {
                            l.label.trim().to_owned()
                        },
                        url: url.to_owned(),
                    })
                })
                .collect();
            let links_json = serde_json::to_string(&links)?;
            let source = parsed
                .source
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("file")
                .to_owned();
            let updated_at = parsed
                .updated_at
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%d").to_string());

            let (avatar_file, avatar_hash) = match find_avatar_in_dir(
                &subdir,
                &stem,
                parsed.avatar.as_deref(),
            )
            .await
            {
                Some((fname, img_bytes)) => {
                    match store::store_resized_avatar(state, img_bytes).await {
                        Ok(hash) => (Some(fname), Some(hash)),
                        Err(err) => {
                            tracing::warn!(file = %file_name, error = %super::sanitize_error(&err), "skipping invalid avatar in creator profile directory");
                            (None, None)
                        }
                    }
                }
                None => (None, None),
            };

            let mut tx = state.pools.writer.begin_with("BEGIN IMMEDIATE").await?;
            store::ensure_profile_row(&mut tx, kind, &canonical).await?;
            sqlx::query(
                "UPDATE rr_creator_profile SET
                    user_bio = ?,
                    user_links_json = ?,
                    user_avatar_hash = ?,
                    user_avatar_file = ?,
                    user_json_file = ?,
                    user_source = ?,
                    user_updated_at = ?,
                    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE kind = ? AND canonical = ?",
            )
            .bind(bio)
            .bind(links_json)
            .bind(avatar_hash)
            .bind(avatar_file)
            .bind(&file_name)
            .bind(source)
            .bind(updated_at)
            .bind(kind.as_str())
            .bind(&canonical)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;

            active_keys.insert((kind.as_str().to_owned(), canonical));
            loaded += 1;
        }
    }

    // Clear user layer for entries whose JSON files were removed from the directory.
    let existing_user_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT kind, canonical FROM rr_creator_profile WHERE user_json_file IS NOT NULL",
    )
    .fetch_all(&state.pools.reader)
    .await?;

    for (kind_str, canonical) in existing_user_rows {
        if !active_keys.contains(&(kind_str.clone(), canonical.clone())) {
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
            .bind(&kind_str)
            .bind(&canonical)
            .execute(&state.pools.writer)
            .await?;
        }
    }

    Ok(ReloadSummary { loaded, skipped })
}

async fn atomic_write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{fname}.{}.tmp", std::process::id()));
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

pub(crate) async fn sync_json_to_dir(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    existing_json_file: Option<&str>,
    file: &UserProfileFile,
) -> anyhow::Result<String> {
    let subdir = state.config.creator_profiles_dir().join(kind_subdir(kind));
    let json_name = existing_json_file
        .filter(|n| is_safe_relative_filename(n))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}.json", safe_filename_stem(canonical)));
    let payload = serde_json::to_vec_pretty(file)?;
    atomic_write(&subdir.join(&json_name), &payload).await?;
    Ok(json_name)
}

pub(crate) async fn sync_avatar_to_dir(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    avatar_bytes: &[u8],
) -> anyhow::Result<String> {
    let subdir = state.config.creator_profiles_dir().join(kind_subdir(kind));
    let avatar_name = format!("{}.jpg", safe_filename_stem(canonical));
    atomic_write(&subdir.join(&avatar_name), avatar_bytes).await?;
    Ok(avatar_name)
}

pub(crate) async fn remove_user_files_from_dir(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
    json_file: Option<&str>,
    avatar_file: Option<&str>,
) {
    let subdir = state.config.creator_profiles_dir().join(kind_subdir(kind));
    let default_json = format!("{}.json", safe_filename_stem(canonical));
    let default_avatar = format!("{}.jpg", safe_filename_stem(canonical));
    for candidate in [
        json_file,
        Some(default_json.as_str()),
        avatar_file,
        Some(default_avatar.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        if is_safe_relative_filename(candidate) {
            let _ = tokio::fs::remove_file(subdir.join(candidate)).await;
        }
    }
}
