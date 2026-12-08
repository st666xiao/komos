use crate::error::ApiError;
use komga_core::AppError;
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};
use tempfile::{TempDir, TempPath};

pub(super) fn path_error(error: io::Error) -> ApiError {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            tracing::warn!(%error, "file operation denied by filesystem");
            AppError::Forbidden("File operation denied by filesystem".into())
        }
        io::ErrorKind::NotFound => AppError::NotFound("File or directory not found".into()),
        _ => AppError::Internal(error.to_string()),
    }
    .into()
}

/// Resolve parent links and check the effective location, even for a missing
/// leaf. The leaf itself must be a regular file or directory, never a link.
pub(super) fn contained_path(root: &Path, path: &Path) -> Result<PathBuf, ApiError> {
    fn resolve(path: &Path) -> io::Result<PathBuf> {
        match path.canonicalize() {
            Ok(path) => Ok(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let parent = path.parent().ok_or(error)?;
                let Some(Component::Normal(name)) = path.components().next_back() else {
                    return Err(io::ErrorKind::PermissionDenied.into());
                };
                if fs::symlink_metadata(path).is_ok() {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                Ok(resolve(parent)?.join(name))
            }
            Err(error) => Err(error),
        }
    }

    let resolved = resolve(path).map_err(path_error)?;
    if !path.is_absolute()
        || !resolved.starts_with(root)
        || fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink())
    {
        tracing::warn!("rejected library path outside its write scope or pointing to a symlink");
        return Err(AppError::Forbidden("Path is outside the library write scope".into()).into());
    }
    Ok(resolved)
}

// Backups share the original filesystem. Drop restores staged changes when the
// filesystem operation or catalog transaction fails.
#[derive(Default)]
pub(super) struct FileChanges {
    changes: Vec<Change>,
}

enum Change {
    Removed(PathBuf, TempPath),
    Replaced(PathBuf, TempDir),
    Installed(PathBuf),
}

impl FileChanges {
    pub(super) fn remove(&mut self, path: &Path) -> io::Result<bool> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err),
        };
        if !metadata.is_file() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let backup = tempfile::Builder::new()
            .prefix(".komga-w6a-")
            .tempfile_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?
            .into_temp_path();
        fs::rename(path, &backup)?;
        self.changes
            .push(Change::Removed(path.to_path_buf(), backup));
        Ok(true)
    }

    pub(super) fn install(&mut self, temp: TempPath, path: PathBuf) -> io::Result<()> {
        temp.persist_noclobber(&path).map_err(|error| error.error)?;
        self.changes.push(Change::Installed(path));
        Ok(())
    }

    pub(super) fn rename_noclobber(&mut self, path: &Path, destination: PathBuf) -> io::Result<()> {
        fs::hard_link(path, &destination)?;
        self.changes.push(Change::Installed(destination));
        if !self.remove(path)? {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(())
    }

    /// Keep the old inode reachable until the database commits, and rename
    /// the staged file over its live path in one filesystem operation.
    pub(super) fn replace(&mut self, temp: TempPath, path: PathBuf) -> io::Result<()> {
        let backup = tempfile::Builder::new()
            .prefix(".komga-w6b-backup-")
            .tempdir_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        fs::hard_link(&path, backup.path().join("original"))?;
        temp.persist(&path).map_err(|error| error.error)?;
        self.changes.push(Change::Replaced(path, backup));
        Ok(())
    }

    pub(super) fn commit(mut self) {
        for change in self.changes.drain(..) {
            let result = match change {
                Change::Removed(path, backup) => (path, backup.close()),
                Change::Replaced(path, backup) => (path, backup.close()),
                Change::Installed(_) => continue,
            };
            if let (path, Err(error)) = result {
                tracing::error!(?path, %error, "failed to clean up file backup after commit");
            }
        }
    }
}

impl Drop for FileChanges {
    fn drop(&mut self) {
        for change in self.changes.drain(..).rev() {
            match change {
                Change::Installed(path) => {
                    if let Err(error) = fs::remove_file(&path)
                        && error.kind() != io::ErrorKind::NotFound
                    {
                        tracing::error!(?path, %error, "failed to remove installed file during rollback");
                    }
                }
                Change::Replaced(path, backup) => {
                    if let Err(error) = fs::rename(backup.path().join("original"), &path) {
                        let saved = backup.keep();
                        tracing::error!(?path, ?saved, %error, "failed to restore replaced file");
                    }
                }
                Change::Removed(path, backup) => {
                    if let Err(error) = fs::rename(&backup, &path) {
                        let saved = backup.to_path_buf();
                        let _ = backup.keep();
                        tracing::error!(?path, ?saved, %error, "failed to restore file backup");
                    }
                }
            }
        }
    }
}

pub(super) async fn record_history(
    state: &crate::state::AppState,
    db: &mut sqlx::SqliteConnection,
    kind: &str,
    book: Option<&str>,
    series: &str,
    properties: &[(&str, &str)],
) -> sqlx::Result<()> {
    record_history_optional(state, db, kind, book, Some(series), properties).await
}

/// Record a historical event with optional book and series references.
pub(crate) async fn record_history_optional(
    state: &crate::state::AppState,
    db: &mut sqlx::SqliteConnection,
    kind: &str,
    book: Option<&str>,
    series: Option<&str>,
    properties: &[(&str, &str)],
) -> sqlx::Result<()> {
    let id = state.tsid.next_id();
    sqlx::query(
        "INSERT INTO historical_event(id,type,book_id,series_id,timestamp)
         VALUES (?,?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
    )
    .bind(&id)
    .bind(kind)
    .bind(book)
    .bind(series)
    .execute(&mut *db)
    .await?;
    for (key, value) in properties {
        sqlx::query("INSERT INTO historical_event_property(event_id,key,value) VALUES (?,?,?)")
            .bind(&id)
            .bind(key)
            .bind(value)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}
