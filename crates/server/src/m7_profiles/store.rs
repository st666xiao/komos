use crate::compat::db_error;
use crate::error::ApiError;
use crate::m7_creators::CreatorKind;
use crate::state::AppState;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, QueryBuilder, Sqlite, Transaction};
use std::collections::HashMap;
use std::path::PathBuf;

use super::{CreatorLink, CreatorProfileResponse, ProfileSummary};

#[derive(Clone, Debug, FromRow)]
pub(crate) struct ProfileRow {
    pub(crate) kind: String,
    pub(crate) canonical: String,
    pub(crate) user_bio: Option<String>,
    pub(crate) user_links_json: Option<String>,
    pub(crate) user_avatar_hash: Option<String>,
    pub(crate) user_avatar_file: Option<String>,
    pub(crate) user_json_file: Option<String>,
    pub(crate) user_source: Option<String>,
    pub(crate) user_updated_at: Option<String>,
    pub(crate) pixiv_user_id: Option<String>,
    pub(crate) pixiv_bio: Option<String>,
    pub(crate) pixiv_links_json: Option<String>,
    pub(crate) pixiv_avatar_hash: Option<String>,
    pub(crate) pixiv_avatar_url: Option<String>,
    pub(crate) pixiv_updated_at: Option<String>,
    pub(crate) pixiv_last_error: Option<String>,
    pub(crate) ehtag_tag: Option<String>,
    pub(crate) ehtag_bind_source: Option<String>,
    pub(crate) ehtag_bio: Option<String>,
    pub(crate) ehtag_links_json: Option<String>,
    pub(crate) ehtag_avatar_hash: Option<String>,
    pub(crate) ehtag_avatar_url: Option<String>,
    pub(crate) ehtag_updated_at: Option<String>,
}

const SELECT_PROFILE_COLS: &str = "
    kind, canonical,
    user_bio, user_links_json, user_avatar_hash, user_avatar_file, user_json_file, user_source, user_updated_at,
    pixiv_user_id, pixiv_bio, pixiv_links_json, pixiv_avatar_hash, pixiv_avatar_url, pixiv_updated_at, pixiv_last_error,
    ehtag_tag, ehtag_bind_source, ehtag_bio, ehtag_links_json, ehtag_avatar_hash, ehtag_avatar_url, ehtag_updated_at
";

pub(crate) fn avatar_cache_dir(state: &AppState) -> PathBuf {
    state.config.storage.cache_dir.join("creator-avatars")
}

pub(crate) fn avatar_url_for_hash(hash: &str) -> String {
    format!("/api/rr/v1/creator-profiles/avatars/{hash}")
}

pub(crate) fn is_valid_avatar_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) async fn store_resized_avatar(
    state: &AppState,
    raw_bytes: Vec<u8>,
) -> anyhow::Result<String> {
    let resized = state
        .imaging
        .resize_bounded(raw_bytes, 512, komga_imaging::Format::Jpeg)
        .await?;
    let hash = hex::encode(Sha256::digest(&resized));
    let dir = avatar_cache_dir(state);
    tokio::fs::create_dir_all(&dir).await?;
    let dest = dir.join(format!("{hash}.jpg"));
    if !tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        let tmp = dir.join(format!(".{hash}.{}.tmp", std::process::id()));
        tokio::fs::write(&tmp, &resized).await?;
        tokio::fs::rename(&tmp, &dest).await?;
    }
    Ok(hash)
}

pub(crate) async fn store_resized_avatar_bytes_and_raw(
    state: &AppState,
    raw_bytes: Vec<u8>,
) -> anyhow::Result<(String, Vec<u8>)> {
    let resized = state
        .imaging
        .resize_bounded(raw_bytes, 512, komga_imaging::Format::Jpeg)
        .await?;
    let hash = hex::encode(Sha256::digest(&resized));
    let dir = avatar_cache_dir(state);
    tokio::fs::create_dir_all(&dir).await?;
    let dest = dir.join(format!("{hash}.jpg"));
    if !tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        let tmp = dir.join(format!(".{hash}.{}.tmp", std::process::id()));
        tokio::fs::write(&tmp, &resized).await?;
        tokio::fs::rename(&tmp, &dest).await?;
    }
    Ok((hash, resized.to_vec()))
}

pub(crate) fn parse_links_json(raw: Option<&str>) -> Vec<CreatorLink> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<CreatorLink>>(raw).unwrap_or_default()
}

fn non_empty_str(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl ProfileRow {
    pub(crate) fn into_response(self) -> CreatorProfileResponse {
        // Bio priority: user > pixiv > ehtag
        let (bio, bio_source, bio_source_detail, bio_updated_at) =
            if let Some(b) = non_empty_str(self.user_bio.as_deref()) {
                (
                    Some(b),
                    Some("user".into()),
                    non_empty_str(self.user_source.as_deref()).or_else(|| Some("manual".into())),
                    self.user_updated_at.clone(),
                )
            } else if let Some(b) = non_empty_str(self.pixiv_bio.as_deref()) {
                (
                    Some(b),
                    Some("pixiv".into()),
                    Some("pixiv".into()),
                    self.pixiv_updated_at.clone(),
                )
            } else if let Some(b) = non_empty_str(self.ehtag_bio.as_deref()) {
                (
                    Some(b),
                    Some("ehtag".into()),
                    Some("ehtag".into()),
                    self.ehtag_updated_at.clone(),
                )
            } else {
                (None, None, None, None)
            };

        // Links priority: user > pixiv > ehtag
        let user_links = parse_links_json(self.user_links_json.as_deref());
        let pixiv_links = parse_links_json(self.pixiv_links_json.as_deref());
        let ehtag_links = parse_links_json(self.ehtag_links_json.as_deref());
        let (links, links_source, links_source_detail, links_updated_at) = if !user_links.is_empty()
        {
            (
                user_links,
                Some("user".into()),
                non_empty_str(self.user_source.as_deref()).or_else(|| Some("manual".into())),
                self.user_updated_at.clone(),
            )
        } else if !pixiv_links.is_empty() {
            (
                pixiv_links,
                Some("pixiv".into()),
                Some("pixiv".into()),
                self.pixiv_updated_at.clone(),
            )
        } else if !ehtag_links.is_empty() {
            (
                ehtag_links,
                Some("ehtag".into()),
                Some("ehtag".into()),
                self.ehtag_updated_at.clone(),
            )
        } else {
            (Vec::new(), None, None, None)
        };

        // Avatar priority: user > pixiv > ehtag
        let (avatar_url, avatar_source, avatar_source_detail, avatar_updated_at) =
            if let Some(h) = non_empty_str(self.user_avatar_hash.as_deref()) {
                (
                    Some(avatar_url_for_hash(&h)),
                    Some("user".into()),
                    non_empty_str(self.user_source.as_deref()).or_else(|| Some("manual".into())),
                    self.user_updated_at.clone(),
                )
            } else if let Some(h) = non_empty_str(self.pixiv_avatar_hash.as_deref()) {
                (
                    Some(avatar_url_for_hash(&h)),
                    Some("pixiv".into()),
                    Some("pixiv".into()),
                    self.pixiv_updated_at.clone(),
                )
            } else if let Some(h) = non_empty_str(self.ehtag_avatar_hash.as_deref()) {
                (
                    Some(avatar_url_for_hash(&h)),
                    Some("ehtag".into()),
                    Some("ehtag".into()),
                    self.ehtag_updated_at.clone(),
                )
            } else {
                (None, None, None, None)
            };

        let has_profile = bio.is_some() || !links.is_empty() || avatar_url.is_some();

        CreatorProfileResponse {
            kind: self.kind,
            name: self.canonical,
            has_profile,
            bio,
            bio_source,
            bio_source_detail,
            bio_updated_at,
            links,
            links_source,
            links_source_detail,
            links_updated_at,
            avatar_url,
            avatar_source,
            avatar_source_detail,
            avatar_updated_at,
            ehtag_tag: self.ehtag_tag,
            ehtag_bind_source: self.ehtag_bind_source,
            pixiv_user_id: self.pixiv_user_id,
            pixiv_last_error: self.pixiv_last_error,
        }
    }

    pub(crate) fn summary(&self) -> ProfileSummary {
        let resp = self.clone().into_response();
        ProfileSummary {
            has_profile: resp.has_profile,
            avatar_url: resp.avatar_url,
        }
    }
}

pub(crate) async fn load_profile_row(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
) -> Result<Option<ProfileRow>, ApiError> {
    let sql = format!(
        "SELECT {SELECT_PROFILE_COLS} FROM rr_creator_profile WHERE kind = ? AND canonical = ?"
    );
    sqlx::query_as::<_, ProfileRow>(&sql)
        .bind(kind.as_str())
        .bind(canonical)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)
}

pub(crate) async fn load_profile_response(
    state: &AppState,
    kind: CreatorKind,
    canonical: &str,
) -> Result<CreatorProfileResponse, ApiError> {
    if let Some(row) = load_profile_row(state, kind, canonical).await? {
        Ok(row.into_response())
    } else {
        Ok(CreatorProfileResponse::empty(kind, canonical))
    }
}

pub(crate) async fn load_profile_summaries(
    state: &AppState,
    kind: CreatorKind,
    canonicals: &[String],
) -> Result<HashMap<String, ProfileSummary>, ApiError> {
    if canonicals.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb = QueryBuilder::<Sqlite>::new(format!(
        "SELECT {SELECT_PROFILE_COLS} FROM rr_creator_profile WHERE kind = "
    ));
    qb.push_bind(kind.as_str())
        .push(" AND canonical IN (SELECT value FROM json_each(")
        .push_bind(serde_json::json!(canonicals).to_string())
        .push("))");
    let rows: Vec<ProfileRow> = qb
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let summary = row.summary();
            (row.canonical, summary)
        })
        .collect())
}

pub(crate) async fn load_all_profiled_canonicals(
    state: &AppState,
    kind: CreatorKind,
) -> Result<HashMap<String, ProfileSummary>, ApiError> {
    let sql = format!("SELECT {SELECT_PROFILE_COLS} FROM rr_creator_profile WHERE kind = ?");
    let rows: Vec<ProfileRow> = sqlx::query_as::<_, ProfileRow>(&sql)
        .bind(kind.as_str())
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let summary = row.summary();
            summary.has_profile.then_some((row.canonical, summary))
        })
        .collect())
}

pub(crate) async fn ensure_profile_row(
    tx: &mut Transaction<'_, Sqlite>,
    kind: CreatorKind,
    canonical: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO rr_creator_profile(kind, canonical) VALUES (?, ?)
         ON CONFLICT(kind, canonical) DO NOTHING",
    )
    .bind(kind.as_str())
    .bind(canonical)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Merge profile and rejected-candidate rows when `alias` is merged into `canonical`.
pub(crate) async fn merge_alias_profile_tx(
    tx: &mut Transaction<'_, Sqlite>,
    kind: CreatorKind,
    alias: &str,
    canonical: &str,
) -> Result<(), ApiError> {
    let kind_str = kind.as_str();
    let alias_sql = format!(
        "SELECT {SELECT_PROFILE_COLS} FROM rr_creator_profile WHERE kind = ? AND canonical = ?"
    );
    let alias_row: Option<ProfileRow> = sqlx::query_as(&alias_sql)
        .bind(kind_str)
        .bind(alias)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;

    if let Some(a) = alias_row {
        ensure_profile_row(tx, kind, canonical).await.map_err(db_error)?;
        let canon_row: ProfileRow = sqlx::query_as(&alias_sql)
            .bind(kind_str)
            .bind(canonical)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;

        let pick = |primary: Option<String>, fallback: Option<String>| -> Option<String> {
            non_empty_str(primary.as_deref()).or_else(|| non_empty_str(fallback.as_deref()))
        };

        let user_links = if !parse_links_json(canon_row.user_links_json.as_deref()).is_empty() {
            canon_row.user_links_json.clone()
        } else {
            a.user_links_json.clone()
        };
        let pixiv_links = if !parse_links_json(canon_row.pixiv_links_json.as_deref()).is_empty() {
            canon_row.pixiv_links_json.clone()
        } else {
            a.pixiv_links_json.clone()
        };
        let ehtag_links = if !parse_links_json(canon_row.ehtag_links_json.as_deref()).is_empty() {
            canon_row.ehtag_links_json.clone()
        } else {
            a.ehtag_links_json.clone()
        };

        sqlx::query(
            "UPDATE rr_creator_profile SET
                user_bio = ?, user_links_json = ?, user_avatar_hash = ?, user_avatar_file = ?,
                user_json_file = ?, user_source = ?, user_updated_at = ?,
                pixiv_user_id = ?, pixiv_bio = ?, pixiv_links_json = ?, pixiv_avatar_hash = ?,
                pixiv_avatar_url = ?, pixiv_updated_at = ?, pixiv_last_error = ?,
                ehtag_tag = ?, ehtag_bind_source = ?, ehtag_bio = ?, ehtag_links_json = ?,
                ehtag_avatar_hash = ?, ehtag_avatar_url = ?, ehtag_updated_at = ?,
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE kind = ? AND canonical = ?",
        )
        .bind(pick(canon_row.user_bio, a.user_bio))
        .bind(user_links)
        .bind(pick(canon_row.user_avatar_hash, a.user_avatar_hash))
        .bind(pick(canon_row.user_avatar_file, a.user_avatar_file))
        .bind(pick(canon_row.user_json_file, a.user_json_file))
        .bind(pick(canon_row.user_source, a.user_source))
        .bind(pick(canon_row.user_updated_at, a.user_updated_at))
        .bind(pick(canon_row.pixiv_user_id, a.pixiv_user_id))
        .bind(pick(canon_row.pixiv_bio, a.pixiv_bio))
        .bind(pixiv_links)
        .bind(pick(canon_row.pixiv_avatar_hash, a.pixiv_avatar_hash))
        .bind(pick(canon_row.pixiv_avatar_url, a.pixiv_avatar_url))
        .bind(pick(canon_row.pixiv_updated_at, a.pixiv_updated_at))
        .bind(pick(canon_row.pixiv_last_error, a.pixiv_last_error))
        .bind(pick(canon_row.ehtag_tag, a.ehtag_tag))
        .bind(pick(canon_row.ehtag_bind_source, a.ehtag_bind_source))
        .bind(pick(canon_row.ehtag_bio, a.ehtag_bio))
        .bind(ehtag_links)
        .bind(pick(canon_row.ehtag_avatar_hash, a.ehtag_avatar_hash))
        .bind(pick(canon_row.ehtag_avatar_url, a.ehtag_avatar_url))
        .bind(pick(canon_row.ehtag_updated_at, a.ehtag_updated_at))
        .bind(kind_str)
        .bind(canonical)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;

        sqlx::query("DELETE FROM rr_creator_profile WHERE kind = ? AND canonical = ?")
            .bind(kind_str)
            .bind(alias)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }

    // Move rejected candidate records onto canonical too.
    sqlx::query(
        "INSERT OR IGNORE INTO rr_creator_profile_rejected(kind, canonical, ehtag_tag, rejected_at)
         SELECT kind, ?, ehtag_tag, rejected_at FROM rr_creator_profile_rejected
         WHERE kind = ? AND canonical = ?",
    )
    .bind(canonical)
    .bind(kind_str)
    .bind(alias)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query("DELETE FROM rr_creator_profile_rejected WHERE kind = ? AND canonical = ?")
        .bind(kind_str)
        .bind(alias)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;

    Ok(())
}
