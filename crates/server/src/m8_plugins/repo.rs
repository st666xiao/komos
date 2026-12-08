use std::collections::HashSet;

use base64::{Engine, engine::general_purpose::STANDARD};
use komga_plugin::{RepositoryHttp, RepositoryHttpError, manifest::Kind};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use sqlx::{FromRow, SqlitePool};
use url::Url;

use super::{ApprovedManifest, PluginError, db_error};

const MAX_DESCRIPTOR_BYTES: usize = 64 * 1024;
const MAX_INDEX_BYTES: usize = 1024 * 1024;
const MAX_SIGNATURE_BYTES: usize = 1024;

#[derive(FromRow)]
pub(super) struct RepoRow {
    pub id: String,
    pub url: String,
    name: String,
    pub(crate) public_key: String,
    pub serial: i64,
    pub index_json: String,
    checked_at: String,
    pub error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Descriptor {
    schema: u8,
    name: String,
    public_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index<'a> {
    schema: u8,
    serial: i64,
    #[serde(borrow)]
    plugins: Vec<IndexEntry<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexEntry<'a> {
    #[serde(borrow)]
    manifest: &'a RawValue,
    wasm: Option<String>,
}

pub(super) struct Entry {
    pub manifest: ApprovedManifest,
    wasm: Option<String>,
}

pub(super) struct Repository {
    pub row: RepoRow,
    pub entries: Vec<Entry>,
}

impl Repository {
    pub fn from_row(row: RepoRow) -> Result<Self, PluginError> {
        let (_, entries) = parse_index(&row.index_json).map_err(|_| PluginError::internal())?;
        Ok(Self { row, entries })
    }

    pub fn summary(&self) -> Value {
        json!({
            "id": self.row.id,
            "url": self.row.url,
            "name": self.row.name,
            "publicKey": self.row.public_key,
            "serial": self.row.serial,
            "checkedAt": self.row.checked_at,
            "error": self.row.error,
            "pluginCount": self.entries.len(),
        })
    }

    pub fn can_install(&self) -> Result<(), PluginError> {
        if self.row.error.as_deref() == Some("key-changed") {
            return Err(key_changed());
        }
        Ok(())
    }

    pub async fn download(
        &self,
        http: &RepositoryHttp,
        entry: &Entry,
    ) -> Result<Option<Vec<u8>>, PluginError> {
        self.can_install()?;
        let Kind::Source(source) = &entry.manifest.parsed.kind else {
            return Ok(None);
        };
        let wasm = entry.wasm.as_deref().ok_or_else(invalid_index)?;
        let base = Url::parse(&self.row.url).map_err(|_| PluginError::internal())?;
        let url = base.join(wasm).map_err(|_| invalid_index())?;
        http.get(url, source.wasm.size as usize)
            .await
            .map(Some)
            .map_err(http_error)
    }
}

pub(super) async fn list(pool: &SqlitePool) -> Result<Vec<Repository>, PluginError> {
    sqlx::query_as::<_, RepoRow>("SELECT * FROM plugin_repo ORDER BY id")
        .fetch_all(pool)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(Repository::from_row)
        .collect()
}

pub(super) async fn load(pool: &SqlitePool, id: &str) -> Result<Repository, PluginError> {
    Repository::from_row(fetch_row(pool, id).await?)
}

async fn fetch_row(pool: &SqlitePool, id: &str) -> Result<RepoRow, PluginError> {
    sqlx::query_as::<_, RepoRow>("SELECT * FROM plugin_repo WHERE id=?")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| PluginError::missing("repository-not-found", "Repository not found"))
}

pub(super) async fn add(
    pool: &SqlitePool,
    http: &RepositoryHttp,
    id: &str,
    input: &str,
) -> Result<Repository, PluginError> {
    let url = normalize_url(http, input)?;
    let already_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM plugin_repo WHERE url=?)")
            .bind(url.as_str())
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    if already_exists {
        return Err(PluginError::conflict(
            "repository-exists",
            "Repository is already registered",
        ));
    }
    let (descriptor, key) = fetch_descriptor(http, &url).await?;
    let (index, serial) = fetch_index(http, &url, &key).await?;
    sqlx::query(
        "INSERT INTO plugin_repo(id,url,name,public_key,serial,index_json,checked_at)
         VALUES(?,?,?,?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
    )
    .bind(id)
    .bind(url.as_str())
    .bind(descriptor.name)
    .bind(STANDARD.encode(key))
    .bind(serial)
    .bind(index)
    .execute(pool)
    .await
    .map_err(db_error)?;
    load(pool, id).await
}

pub(super) async fn refresh(
    pool: &SqlitePool,
    http: &RepositoryHttp,
    id: &str,
) -> Result<Repository, PluginError> {
    let current = fetch_row(pool, id).await?;
    let outcome = verified_refresh(http, &current).await;
    match outcome {
        Ok((descriptor, index, serial)) => {
            sqlx::query(
                "UPDATE plugin_repo SET name=?,serial=?,index_json=?,error=NULL,
                        checked_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
            )
            .bind(descriptor.name)
            .bind(serial)
            .bind(index)
            .bind(id)
            .execute(pool)
            .await
            .map_err(db_error)?;
            load(pool, id).await
        }
        Err(error) => {
            let code = if current.error.as_deref() == Some("key-changed") {
                "key-changed"
            } else {
                error.code
            };
            sqlx::query(
                "UPDATE plugin_repo SET error=?,checked_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
            ).bind(code).bind(id).execute(pool).await.map_err(db_error)?;
            Err(error)
        }
    }
}

async fn verified_refresh(
    http: &RepositoryHttp,
    current: &RepoRow,
) -> Result<(Descriptor, String, i64), PluginError> {
    let url = Url::parse(&current.url).map_err(|_| PluginError::internal())?;
    let (descriptor, key) = fetch_descriptor(http, &url).await?;
    if STANDARD.encode(key) != current.public_key {
        return Err(key_changed());
    }
    let (index, serial) = fetch_index(http, &url, &key).await?;
    if serial < current.serial {
        return Err(PluginError::conflict(
            "rollback",
            "Repository index serial decreased",
        ));
    }
    if serial == current.serial && index != current.index_json {
        return Err(PluginError::conflict(
            "serial-reused",
            "Repository changed an existing index serial",
        ));
    }
    Ok((descriptor, index, serial))
}

pub(super) async fn remove(pool: &SqlitePool, id: &str) -> Result<(), PluginError> {
    let result = sqlx::query("DELETE FROM plugin_repo WHERE id=?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err(PluginError::missing(
            "repository-not-found",
            "Repository not found",
        ));
    }
    Ok(())
}

fn normalize_url(http: &RepositoryHttp, input: &str) -> Result<Url, PluginError> {
    let mut url = Url::parse(input.trim()).map_err(|_| invalid_url())?;
    if !http.allows(&url) || url.query().is_some() {
        return Err(invalid_url());
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().map_err(|_| invalid_url())?.push("");
    }
    Ok(url)
}

async fn fetch_descriptor(
    http: &RepositoryHttp,
    url: &Url,
) -> Result<(Descriptor, [u8; 32]), PluginError> {
    let bytes = fetch(http, url, "repo.json", MAX_DESCRIPTOR_BYTES).await?;
    let descriptor: Descriptor =
        serde_json::from_slice(&bytes).map_err(|_| invalid_descriptor())?;
    if descriptor.schema != 1
        || descriptor.name.trim().is_empty()
        || descriptor.name.chars().any(char::is_control)
    {
        return Err(invalid_descriptor());
    }
    let key = STANDARD
        .decode(&descriptor.public_key)
        .ok()
        .and_then(|key| key.try_into().ok())
        .ok_or_else(invalid_descriptor)?;
    Ok((descriptor, key))
}

async fn fetch_index(
    http: &RepositoryHttp,
    url: &Url,
    key: &[u8; 32],
) -> Result<(String, i64), PluginError> {
    let index = fetch(http, url, "index.json", MAX_INDEX_BYTES).await?;
    let signature = fetch(http, url, "index.json.sig", MAX_SIGNATURE_BYTES).await?;
    let invalid_signature =
        || PluginError::bad("bad-signature", "Repository index signature is invalid");
    let signature = std::str::from_utf8(&signature).map_err(|_| invalid_signature())?;
    let signature = STANDARD
        .decode(signature.trim())
        .map_err(|_| invalid_signature())?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&index, &signature)
        .map_err(|_| invalid_signature())?;
    let index = String::from_utf8(index).map_err(|_| invalid_index())?;
    let (serial, _) = parse_index(&index)?;
    Ok((index, serial))
}

async fn fetch(
    http: &RepositoryHttp,
    base: &Url,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>, PluginError> {
    let url = base.join(path).map_err(|_| invalid_url())?;
    http.get(url, limit).await.map_err(http_error)
}

fn parse_index(raw: &str) -> Result<(i64, Vec<Entry>), PluginError> {
    let index: Index<'_> = serde_json::from_str(raw).map_err(|_| invalid_index())?;
    if index.schema != 1 || index.serial < 0 {
        return Err(invalid_index());
    }
    let mut seen = HashSet::new();
    let mut entries = Vec::with_capacity(index.plugins.len());
    for entry in index.plugins {
        let manifest = ApprovedManifest::parse(entry.manifest.get().to_owned())?;
        let valid_payload = match &manifest.parsed.kind {
            Kind::Source(_) => entry.wasm.as_deref().is_some_and(valid_relative_path),
            Kind::Service(_) => entry.wasm.is_none(),
        };
        if !valid_payload || !seen.insert(manifest.parsed.id.clone()) {
            return Err(invalid_index());
        }
        entries.push(Entry {
            manifest,
            wasm: entry.wasm,
        });
    }
    Ok((index.serial, entries))
}

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains("..")
        && !path.contains(['\\', '%', '?', '#', ':'])
        && !path.bytes().any(|byte| byte.is_ascii_control())
        && path.trim() == path
        && path.split('/').all(|part| !part.is_empty() && part != ".")
}

fn invalid_url() -> PluginError {
    PluginError::bad("repository-url", "Repository URL is invalid or disallowed")
}

fn invalid_descriptor() -> PluginError {
    PluginError::bad("repository-descriptor", "Repository descriptor is invalid")
}

fn invalid_index() -> PluginError {
    PluginError::bad("repository-index", "Repository index is invalid")
}

fn key_changed() -> PluginError {
    PluginError::conflict("key-changed", "Repository public key changed")
}

fn http_error(error: RepositoryHttpError) -> PluginError {
    match error {
        RepositoryHttpError::Denied => PluginError::bad(
            "repository-network-denied",
            "Repository address or redirect is disallowed",
        ),
        RepositoryHttpError::TooLarge => PluginError::bad(
            "repository-response-limit",
            "Repository response exceeds its size limit",
        ),
        RepositoryHttpError::Unavailable => {
            PluginError::bad("repository-unavailable", "Repository request failed")
        }
    }
}
