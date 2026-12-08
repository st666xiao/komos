use super::{
    db_error,
    file_delete::check_book_writable,
    file_transaction::{FileChanges, contained_path, path_error, record_history},
    library_files::require_writable,
    missing,
};
use crate::{error::ApiError, state::AppState};
use komga_archive::{InspectOptions, Inspection, MediaArchive, fingerprint_file, inspect};
use komga_core::{
    AppError,
    events::{Change, Event},
};
use komga_jobs::{BACKGROUND_PRIORITY, Claim, LOW_PRIORITY, Task, enqueue_in};
use komga_scanner::{save_archive_index, stamp, tree::updated_time};
use sqlx::{FromRow, SqliteConnection};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use tempfile::TempPath;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub(super) const CONVERSION_CANDIDATE: &str = "l.convert_to_cbz AND
    m.media_type IN ('application/x-rar-compressed; version=4','application/x-rar-compressed; version=5')";

#[derive(FromRow, PartialEq, Eq)]
struct Book {
    library_id: String,
    series_id: String,
    oneshot: bool,
    path: String,
    file_size: i64,
    file_last_modified: String,
    archive_revision: i64,
    archive_name_encoding: String,
    analyze_dimensions: bool,
    hash_file: bool,
}

impl Book {
    async fn load(db: &mut SqliteConnection, id: &str) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(&format!(
            "SELECT b.library_id,b.series_id,b.oneshot,b.path,b.file_size,b.file_last_modified,
                    b.archive_revision,l.archive_name_encoding,l.analyze_dimensions,
                    (l.hash_files OR b.file_hash<>'') AS hash_file
             FROM book b JOIN library l ON l.id=b.library_id JOIN media m ON m.book_id=b.id
             WHERE b.id=? AND b.deleted_at IS NULL AND l.unavailable_at IS NULL
               AND m.status='READY' AND {CONVERSION_CANDIDATE}",
        ))
        .bind(id)
        .fetch_optional(db)
        .await
    }

    fn paths(&self, root: &str) -> Result<(PathBuf, PathBuf, fs::Metadata), ApiError> {
        let root = Path::new(root).canonicalize().map_err(path_error)?;
        let source = contained_path(&root, Path::new(&self.path))?;
        if !check_book_writable(&source).map_err(path_error)? {
            return Err(missing());
        }
        let metadata = fs::symlink_metadata(&source).map_err(path_error)?;
        if metadata.len() as i64 != self.file_size
            || stamp(updated_time(&metadata).map_err(path_error)?) != self.file_last_modified
        {
            return Err(conflict("Book file changed since analysis"));
        }
        let destination = contained_path(&root, &Path::new(&self.path).with_extension("cbz"))?;
        if destination.exists() {
            return Err(conflict("CBZ destination already exists"));
        }
        Ok((source, destination, metadata))
    }
}

type IndexedPage = (String, String, Option<i64>);

struct Staged {
    temp: TempPath,
    inspection: Inspection,
    size: i64,
    modified: String,
    fingerprint: String,
    fingerprint_version: &'static str,
}

pub(crate) async fn convert(state: &AppState, id: &str, claim: &Claim) -> anyhow::Result<()> {
    match try_convert(state, id, claim).await {
        Ok(()) => Ok(()),
        Err(ApiError(error @ (AppError::Forbidden(_) | AppError::Conflict(_)))) => {
            tracing::warn!(book_id = id, %error, "CBZ conversion skipped");
            Ok(())
        }
        Err(ApiError(error)) => Err(error.into()),
    }
}

async fn try_convert(state: &AppState, id: &str, claim: &Claim) -> Result<(), ApiError> {
    let _mutation = state.library_file_mutation.lock().await;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let Some(book) = Book::load(&mut tx, id).await.map_err(db_error)? else {
        return Ok(());
    };
    let root = require_writable(state, &mut tx, &book.library_id).await?;
    claim.guard(&mut tx).await.map_err(db_error)?;
    let expected: Vec<IndexedPage> = sqlx::query_as(
        "SELECT file_name,media_type,file_size FROM book_page WHERE book_id=? ORDER BY page_number",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;

    let permit = state
        .heavy_gate
        .semaphore()
        .clone()
        .acquire_owned()
        .await
        .map_err(internal)?;
    let (book, root, staged) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let staged = stage(&book, &root, &expected)?;
        Ok::<_, ApiError>((book, root, staged))
    })
    .await
    .map_err(internal)??;

    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    claim.guard(&mut tx).await.map_err(db_error)?;
    let current_root = require_writable(state, &mut tx, &book.library_id).await?;
    if root != current_root
        || Book::load(&mut tx, id).await.map_err(db_error)?.as_ref() != Some(&book)
    {
        return Err(conflict("Book changed since conversion began"));
    }
    let (source, destination, _) = book.paths(&root)?;
    let catalog_destination = Path::new(&book.path).with_extension("cbz");
    let catalog_destination = catalog_destination
        .to_str()
        .ok_or_else(|| internal("CBZ path is not UTF-8"))?;
    let occupied: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM book WHERE id<>? AND path=? AND deleted_at IS NULL)",
    )
    .bind(id)
    .bind(catalog_destination)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if occupied {
        return Err(conflict("CBZ destination already exists in catalog"));
    }

    let mut changes = FileChanges::default();
    changes
        .install(staged.temp, destination)
        .map_err(path_error)?;
    if !changes.remove(&source).map_err(path_error)? {
        return Err(missing());
    }
    sqlx::query(
        "UPDATE book SET path=?,file_size=?,file_last_modified=?,file_hash='',
         file_fingerprint=?,file_fingerprint_version=?,file_hash_koreader='',
         updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
    )
    .bind(catalog_destination)
    .bind(staged.size)
    .bind(&staged.modified)
    .bind(&staged.fingerprint)
    .bind(staged.fingerprint_version)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    if book.oneshot {
        sqlx::query("UPDATE series SET path=?,file_last_modified=? WHERE id=?")
            .bind(catalog_destination)
            .bind(&staged.modified)
            .bind(&book.series_id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }

    let hashes: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT page_number,file_hash,hash_version FROM book_page WHERE book_id=? AND file_hash<>''",
    ).bind(id).fetch_all(&mut *tx).await.map_err(db_error)?;
    save_archive_index(&mut tx, id, &staged.inspection)
        .await
        .map_err(internal)?;
    for (number, hash, version) in hashes {
        sqlx::query(
            "UPDATE book_page SET file_hash=?,hash_version=? WHERE book_id=? AND page_number=?",
        )
        .bind(hash)
        .bind(version)
        .bind(id)
        .bind(number)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    record_history(
        state,
        &mut tx,
        "BookFileDeleted",
        Some(id),
        &book.series_id,
        &[
            ("name", &book.path),
            ("reason", "File was deleted after conversion to CBZ"),
        ],
    )
    .await
    .map_err(db_error)?;
    record_history(
        state,
        &mut tx,
        "BookConverted",
        Some(id),
        &book.series_id,
        &[("name", catalog_destination), ("previous name", &book.path)],
    )
    .await
    .map_err(db_error)?;
    enqueue_in(
        &mut tx,
        &Task::AnalyzeBook { book_id: id.into() },
        LOW_PRIORITY,
    )
    .await
    .map_err(db_error)?;
    if book.hash_file {
        enqueue_in(
            &mut tx,
            &Task::HashBookFiles {
                library_id: book.library_id.clone(),
            },
            BACKGROUND_PRIORITY,
        )
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    changes.commit();
    state.events.publish(Event::book(
        Change::Changed,
        id,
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

fn stage(book: &Book, root: &str, expected: &[IndexedPage]) -> Result<Staged, ApiError> {
    let (source, _, metadata) = book.paths(root)?;
    let options = InspectOptions {
        encoding: book.archive_name_encoding.parse().map_err(internal)?,
        dimensions: book.analyze_dimensions,
        hash_pages: false,
    };
    let mut archive = MediaArchive::open(&source, options.encoding).map_err(path_error)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".komga-convert-")
        .tempfile_in(
            source
                .parent()
                .ok_or_else(|| internal("Book has no parent"))?,
        )
        .map_err(path_error)?;
    let mut zip = ZipWriter::new(temp.as_file_mut());
    let entry_options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1));
    for index in 0..archive.entries().len() {
        let entry = &archive.entries()[index];
        if entry.is_directory {
            continue;
        }
        let size = entry.size;
        zip.start_file(
            &entry.name,
            entry_options.large_file(size >= u64::from(u32::MAX)),
        )
        .map_err(internal)?;
        let mut content = archive.read_entry(index).map_err(path_error)?;
        if io::copy(&mut (&mut content).take(size.saturating_add(1)), &mut zip)
            .map_err(path_error)?
            != size
        {
            return Err(conflict("RAR entry length changed during conversion"));
        }
    }
    zip.finish().map_err(internal)?;
    let inspection = inspect(temp.path(), options).map_err(path_error)?;
    if inspection.status != komga_archive::Status::Ready
        || inspection.pages.len() != expected.len()
        || !inspection
            .pages
            .iter()
            .zip(expected)
            .all(|(actual, (name, kind, size))| {
                actual.name == *name
                    && actual.image.media_type == kind
                    && size.is_none_or(|size| Some(actual.size) == u64::try_from(size).ok())
            })
    {
        return Err(conflict("Converted CBZ did not pass page validation"));
    }
    let fp = fingerprint_file(temp.path()).map_err(path_error)?;
    temp.as_file()
        .set_permissions(metadata.permissions())
        .map_err(path_error)?;
    temp.as_file().sync_all().map_err(path_error)?;
    let info = temp.as_file().metadata().map_err(path_error)?;
    Ok(Staged {
        temp: temp.into_temp_path(),
        inspection,
        fingerprint: fp.digest,
        fingerprint_version: fp.version,
        size: i64::try_from(info.len()).map_err(internal)?,
        modified: stamp(updated_time(&info).map_err(path_error)?),
    })
}

fn conflict(message: &str) -> ApiError {
    AppError::Conflict(message.into()).into()
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    AppError::Internal(error.to_string()).into()
}
