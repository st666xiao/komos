use super::bad_request;
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json, Router,
    body::Bytes,
    extract::rejection::BytesRejection,
    http::{HeaderMap, header::CONTENT_TYPE},
    routing::post,
};
use komga_core::AppError;
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/filesystem", post(list))
}

#[derive(Default, Deserialize)]
struct DirectoryRequest {
    #[serde(default)]
    path: String,
}

#[derive(Serialize)]
struct DirectoryListing {
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    directories: Vec<DirectoryEntry>,
    files: [DirectoryEntry; 0],
}

#[derive(Serialize)]
struct DirectoryEntry {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
    path: String,
}

impl DirectoryEntry {
    fn new(path: &Path) -> Self {
        Self {
            kind: "directory",
            name: path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            path: path.to_string_lossy().into_owned(),
        }
    }
}

async fn list(
    current: CurrentUser,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<DirectoryListing>, ApiError> {
    current.require_admin()?;
    let body = body.map_err(|_| bad_request("Invalid request body"))?;
    if let Some(content_type) = headers.get(CONTENT_TYPE) {
        let mime = content_type
            .to_str()
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let json = mime == "application/json"
            || mime.starts_with("application/") && mime.ends_with("+json");
        if !json {
            return Err(AppError::UnsupportedMediaType("Expected a JSON request".into()).into());
        }
    } else if !body.is_empty() {
        return Err(AppError::UnsupportedMediaType("Expected a JSON request".into()).into());
    }
    let request = if body.is_empty() {
        DirectoryRequest::default()
    } else {
        serde_json::from_slice::<Option<DirectoryRequest>>(&body)
            .map_err(|_| bad_request("Invalid JSON request"))?
            .unwrap_or_default()
    };
    let path = PathBuf::from(request.path);
    if path.as_os_str().is_empty() {
        return Ok(Json(DirectoryListing {
            parent: None,
            directories: roots()
                .iter()
                .map(|path| DirectoryEntry::new(path))
                .collect(),
            files: [],
        }));
    }
    if !path.is_absolute() {
        return Err(bad_request("Path must be absolute"));
    }
    let parent = path.parent().unwrap_or(Path::new(""));
    let directory = if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
        &path
    } else {
        parent
    };
    let directories = list_directories(directory)
        .await
        .map_err(|_| bad_request("Path does not exist"))?;
    Ok(Json(DirectoryListing {
        parent: Some(parent.to_string_lossy().into_owned()),
        directories,
        files: [],
    }))
}

async fn list_directories(directory: &Path) -> io::Result<Vec<DirectoryEntry>> {
    let mut entries = tokio::fs::read_dir(directory).await?;
    let mut directories = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        // Like Java Files.isDirectory, this resolves directory symlinks.
        let path = entry.path();
        if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
            directories.push(DirectoryEntry::new(&path));
        }
    }
    directories.sort_by_cached_key(|entry| entry.path.to_lowercase());
    Ok(directories)
}

#[cfg(not(windows))]
fn roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

#[cfg(windows)]
fn roots() -> Vec<PathBuf> {
    (b'A'..=b'Z')
        .map(|drive| PathBuf::from(format!("{}:\\", char::from(drive))))
        .filter(|path| path.is_dir())
        .collect()
}
