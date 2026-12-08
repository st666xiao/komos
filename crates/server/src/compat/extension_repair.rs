use super::{
    db_error,
    file_delete::check_book_writable,
    file_transaction::{FileChanges, contained_path, path_error},
    library_files::require_writable,
};
use crate::{error::ApiError, state::AppState};
use komga_core::AppError;
use komga_core::events::{Change, Event};
use komga_jobs::Claim;
use komga_scanner::{stamp, tree::updated_time};
use sqlx::FromRow;
use std::{fs, io, path::Path};

#[derive(FromRow)]
struct Book {
    library_id: String,
    series_id: String,
    oneshot: bool,
    path: String,
    file_size: i64,
    file_last_modified: String,
}

pub(crate) const REPAIR_CANDIDATE: &str = "l.repair_extensions
    AND lower(b.path) NOT GLOB '*.cbz' AND lower(b.path) NOT GLOB '*.epub'";

pub(crate) async fn repair(state: &AppState, book_id: &str, claim: &Claim) -> anyhow::Result<()> {
    match try_repair(state, book_id, claim).await {
        Ok(()) => Ok(()),
        Err(ApiError(error @ (AppError::Forbidden(_) | AppError::Conflict(_)))) => {
            tracing::warn!(%book_id, %error, "extension repair skipped");
            Ok(())
        }
        Err(ApiError(error)) => Err(error.into()),
    }
}

async fn try_repair(state: &AppState, book_id: &str, claim: &Claim) -> Result<(), ApiError> {
    let _guard = state.library_file_mutation.lock().await;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let query = format!(
        "SELECT b.library_id,b.series_id,b.oneshot,b.path,b.file_size,b.file_last_modified
         FROM book b JOIN library l ON l.id=b.library_id JOIN media m ON m.book_id=b.id
         WHERE b.id=? AND b.deleted_at IS NULL AND l.unavailable_at IS NULL
           AND m.status='READY' AND m.media_type='application/zip' AND {REPAIR_CANDIDATE}",
    );
    let Some(book) = sqlx::query_as::<_, Book>(&query)
        .bind(book_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
    else {
        return Ok(());
    };
    let root = require_writable(state, &mut tx, &book.library_id).await?;
    claim.guard(&mut tx).await.map_err(db_error)?;
    let root = Path::new(&root).canonicalize().map_err(path_error)?;
    let source = contained_path(&root, Path::new(&book.path))?;
    if !check_book_writable(&source).map_err(path_error)? {
        return Err(super::missing());
    }
    let metadata = fs::symlink_metadata(&source).map_err(path_error)?;
    let modified = stamp(updated_time(&metadata).map_err(path_error)?);
    if !metadata.is_file()
        || metadata.len() as i64 != book.file_size
        || modified != book.file_last_modified
    {
        return Err(AppError::Conflict("Book file changed since analysis".into()).into());
    }

    let catalog_destination = Path::new(&book.path).with_extension("cbz");
    let destination = contained_path(&root, &catalog_destination)?;
    let catalog_destination = catalog_destination
        .to_str()
        .ok_or_else(|| AppError::Internal("Invalid catalog path after extension repair".into()))?;
    let occupied: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM book WHERE id<>? AND path=? AND deleted_at IS NULL)",
    )
    .bind(book_id)
    .bind(catalog_destination)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if occupied {
        return Err(
            AppError::Conflict("Extension repair destination already exists".into()).into(),
        );
    }
    let mut changes = FileChanges::default();
    changes
        .rename_noclobber(&source, destination)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                AppError::Conflict("Extension repair destination already exists".into()).into()
            } else {
                path_error(error)
            }
        })?;
    sqlx::query(
        "UPDATE book SET path=?,archive_revision=archive_revision+1,
         updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
    )
    .bind(catalog_destination)
    .bind(book_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    if book.oneshot {
        sqlx::query("UPDATE series SET path=? WHERE id=?")
            .bind(catalog_destination)
            .bind(&book.series_id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    changes.commit();
    state.events.publish(Event::book(
        Change::Changed,
        book_id,
        &book.series_id,
        &book.library_id,
    ));
    if book.oneshot {
        state.events.publish(Event::series(
            Change::Changed,
            &book.series_id,
            &book.library_id,
        ));
    }
    Ok(())
}
