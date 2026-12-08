use super::{
    db_error, duplicate_transfer,
    file_transaction::{FileChanges, contained_path, path_error, record_history},
    forbidden,
    library_files::require_writable,
    missing,
};
use crate::{error::ApiError, state::AppState};
use axum::{
    Extension,
    extract::{Path, Query, State},
    http::StatusCode,
};
use komga_core::events::{Change, Event};
use komga_core::{AppError, AuthUser};
use komga_scanner::{recount_series, stamp};
use serde::Deserialize;
use sqlx::FromRow;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path as FsPath, PathBuf},
};

pub(super) async fn book(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    delete(state, user, id, false, None).await
}

pub(super) async fn series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    delete(state, user, id, true, None).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DuplicateQuery {
    keep_book_id: Option<String>,
}

/// Same deletion as the compat route. Naming the kept copy also moves every
/// user's state to it.
pub(crate) async fn duplicate(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(query): Query<DuplicateQuery>,
) -> Result<StatusCode, ApiError> {
    delete(state, user, id, false, query.keep_book_id).await
}

#[derive(FromRow)]
struct Series {
    id: String,
    library_id: String,
    path: String,
    oneshot: bool,
    artwork: Option<String>,
}

#[derive(FromRow)]
struct Book {
    id: String,
    library_id: String,
    path: String,
    artwork: Option<String>,
}

async fn delete(
    state: AppState,
    user: AuthUser,
    id: String,
    whole_series: bool,
    keep: Option<String>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    tokio::spawn(delete_files(state, id, whole_series, keep))
        .await
        .map_err(|error| AppError::Internal(error.to_string()))??;
    Ok(StatusCode::ACCEPTED)
}

async fn delete_files(
    state: AppState,
    id: String,
    whole_series: bool,
    keep: Option<String>,
) -> Result<(), ApiError> {
    let _guard = state.library_file_mutation.lock().await;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let series: Option<Series> = sqlx::query_as(
        "SELECT s.id,s.library_id,s.path,s.oneshot,a.path AS artwork
         FROM series s LEFT JOIN series_artwork a ON a.series_id=s.id
         WHERE s.id=CASE WHEN ? THEN ? ELSE (SELECT series_id FROM book WHERE id=?) END",
    )
    .bind(whole_series)
    .bind(&id)
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(series) = series else {
        return if keep.is_some() {
            Err(missing())
        } else {
            Ok(())
        };
    };
    let root = require_writable(&state, &mut tx, &series.library_id).await?;
    if let Some(keep) = &keep {
        duplicate_transfer::check(&mut tx, &id, keep).await?;
    }
    let whole_series = whole_series || series.oneshot;
    let books: Vec<Book> = sqlx::query_as(
        "SELECT b.id,b.library_id,b.path,a.path AS artwork
         FROM book b LEFT JOIN book_artwork a ON a.book_id=b.id
         WHERE b.series_id=? AND (? OR b.id=?)",
    )
    .bind(&series.id)
    .bind(whole_series)
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    if books
        .iter()
        .any(|book| book.library_id != series.library_id)
    {
        return Err(forbidden());
    }
    if keep.is_some() && books.iter().any(|book| book.id != id) {
        // A one-shot series is deleted as a whole.
        return Err(AppError::Conflict("The deletion would remove other books".into()).into());
    }
    let series_id = series.id.clone();
    let library_id = series.library_id.clone();
    let (changes, deleted, dirs) =
        tokio::task::spawn_blocking(move || stage_delete(root, &series, books, whole_series))
            .await
            .map_err(|error| AppError::Internal(error.to_string()))??;
    let mut events = Vec::new();
    if let Some(keep) = &keep {
        if deleted.is_empty() {
            return Err(AppError::Conflict("The duplicate files changed on disk".into()).into());
        }
        events = duplicate_transfer::move_state(&mut tx, &id, keep).await?;
    }
    for (book, path) in &deleted {
        sqlx::query(
            "UPDATE book SET deleted_at=COALESCE(deleted_at,strftime('%Y-%m-%dT%H:%M:%fZ','now')),
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(book)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record_history(
            &state,
            &mut tx,
            "BookFileDeleted",
            Some(book),
            &series_id,
            &[
                ("name", path),
                ("reason", "File was deleted by user request"),
            ],
        )
        .await
        .map_err(db_error)?;
    }
    events.extend(
        deleted
            .iter()
            .map(|(book, _)| Event::book(Change::Changed, book, &series_id, &library_id)),
    );
    if dirs.series_found {
        let missing: Vec<String> = sqlx::query_scalar(
            "UPDATE book SET deleted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE series_id=? AND deleted_at IS NULL RETURNING id",
        )
        .bind(&series_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        events.extend(
            missing
                .iter()
                .map(|book| Event::book(Change::Changed, book, &series_id, &library_id)),
        );
        let now = stamp(std::time::SystemTime::now());
        events.extend(
            recount_series(&mut tx, &series_id, &now)
                .await
                .map_err(db_error)?,
        );
    }
    tx.commit().await.map_err(db_error)?;
    state.events.publish_all(events);
    let removed = tokio::task::spawn_blocking(move || {
        changes.commit();
        remove_empty(dirs.paths)
    })
    .await
    .map_err(|error| AppError::Internal(error.to_string()))?;
    if !removed.is_empty()
        && let Err(error) = record_removed_dirs(&state, &series_id, removed).await
    {
        tracing::warn!(%error, %series_id, "could not record deleted series folders");
    }
    Ok(())
}

async fn record_removed_dirs(
    state: &AppState,
    series_id: &str,
    removed: Vec<PathBuf>,
) -> sqlx::Result<()> {
    let mut tx = state.pools.writer.begin().await?;
    for path in removed {
        record_history(
            state,
            &mut tx,
            "SeriesFolderDeleted",
            None,
            series_id,
            &[
                ("name", &path.to_string_lossy()),
                ("reason", "Folder was deleted because it was empty"),
            ],
        )
        .await?;
    }
    tx.commit().await
}

struct Directories {
    series_found: bool,
    paths: BTreeSet<PathBuf>,
}

type StagedDelete = (FileChanges, Vec<(String, String)>, Directories);

fn stage_delete(
    root: String,
    series: &Series,
    books: Vec<Book>,
    whole_series: bool,
) -> Result<StagedDelete, ApiError> {
    let root = fs::canonicalize(root).map_err(path_error)?;
    let checked = |path: &str| contained_path(&root, FsPath::new(path));
    let series_path = if fs::canonicalize(&series.path).is_ok_and(|path| path == root) {
        root.clone()
    } else {
        checked(&series.path)?
    };
    let mut dirs = Directories {
        series_found: whole_series && series_path.try_exists().map_err(path_error)?,
        paths: BTreeSet::new(),
    };
    let mut changes = FileChanges::default();
    let mut deleted = Vec::new();
    if whole_series && !dirs.series_found {
        return Ok((changes, deleted, dirs));
    }
    let series_artwork = if whole_series {
        series.artwork.as_deref().map(checked).transpose()?
    } else {
        None
    };
    let paths = books
        .into_iter()
        .map(|book| {
            let path = checked(&book.path)?;
            let artwork = book.artwork.as_deref().map(checked).transpose()?;
            Ok((book, path, artwork))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    for (book, path, artwork) in paths {
        if check_book_writable(&path).map_err(path_error)?
            && changes.remove(&path).map_err(path_error)?
        {
            if let Some(artwork) = artwork {
                remove_sidecar(&mut changes, &artwork)?;
            }
            if let Some(parent) = path.parent().filter(|parent| *parent != root) {
                dirs.paths.insert(parent.to_path_buf());
            }
            deleted.push((book.id, book.path));
        }
    }
    if let Some(artwork) = series_artwork {
        remove_sidecar(&mut changes, &artwork)?;
    }
    if whole_series && !series.oneshot && series_path != root {
        dirs.paths.insert(series_path);
    }
    Ok((changes, deleted, dirs))
}

pub(super) fn check_book_writable(path: &FsPath) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.permissions().readonly() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::OpenOptions::new().write(true).open(path)?;
    Ok(true)
}

fn remove_sidecar(changes: &mut FileChanges, path: &FsPath) -> Result<(), ApiError> {
    match check_book_writable(path) {
        Ok(true) => {
            changes.remove(path).map_err(path_error)?;
        }
        Ok(false) => {}
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            tracing::warn!(?path, %error, "skipping unwritable sidecar");
        }
        Err(error) => return Err(path_error(error)),
    }
    Ok(())
}

fn remove_empty(paths: BTreeSet<PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .rev()
        .filter(|path| match fs::remove_dir(path) {
            Ok(()) => true,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                false
            }
            Err(error) => {
                tracing::warn!(?path, %error, "could not remove series folder");
                false
            }
        })
        .collect()
}
