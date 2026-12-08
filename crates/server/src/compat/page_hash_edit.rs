use super::{
    admin_json, db_error,
    file_delete::check_book_writable,
    file_transaction::{FileChanges, contained_path, path_error, record_history},
    library_files::require_writable,
    missing,
    page_hashes::ACTIVE_PAGES,
};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::post,
};
use komga_archive::{
    Archive, InspectOptions, Inspection, PAGE_HASH_VERSION, Status, hash_file, inspect,
};
use komga_core::AppError;
use komga_core::events::{Change, Event};
use komga_jobs::{Claim, LOW_PRIORITY, Task, enqueue_in};
use komga_scanner::{save_archive_index, stamp, tree::updated_time};
use serde::Deserialize;
use sqlx::{FromRow, QueryBuilder, SqliteConnection};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path as FsPath, PathBuf},
};
use tempfile::TempPath;
use zip::result::ZipError;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/page-hashes/{pageHash}/delete-all",
            post(delete_all),
        )
        .route(
            "/api/v1/page-hashes/{pageHash}/delete-match",
            post(delete_match),
        )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Match {
    book_id: String,
    #[serde(rename = "url")]
    _url: String,
    page_number: i32,
    file_name: String,
    #[serde(rename = "fileSize")]
    _file_size: i64,
    media_type: String,
}

enum Selection {
    All(String),
    Match(String, Match),
    Automatic(String),
}

async fn delete_all(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(hash): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    remove(&state, Selection::All(hash), None).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn delete_match(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(hash): Path<String>,
    body: Result<Json<Match>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let Json(page) = admin_json(body)?;
    remove(&state, Selection::Match(hash, page), None).await?;
    Ok(StatusCode::ACCEPTED)
}

pub(crate) async fn schedule_after_scan(
    state: &AppState,
    library_id: &str,
    claim: &Claim,
) -> anyhow::Result<()> {
    let mut tx = state.pools.writer.begin_with("BEGIN IMMEDIATE").await?;
    claim.guard(&mut tx).await?;
    let repair = super::extension_repair::REPAIR_CANDIDATE;
    let convert = super::cbz_conversion::CONVERSION_CANDIDATE;
    // The archive inspector hashes the first and last three pages.
    let books: Vec<(String, bool)> = sqlx::query_as(&format!(
        "WITH ready AS (
           SELECT b.id,
             l.hash_pages AND EXISTS(
               SELECT 1 FROM book_page p WHERE p.book_id=b.id AND p.file_hash=''
                 AND (p.page_number<=3 OR p.page_number>m.page_count-3)
             ) AS needs_hashes,
             ? AND l.allow_file_writes AND (
               ({convert}) OR (m.media_type='application/zip' AND ({repair})) OR (m.media_type='application/zip' AND l.hash_pages AND EXISTS(
                 SELECT 1 FROM book_page p JOIN page_hash h
                   ON h.hash=p.file_hash AND h.algorithm=p.hash_version AND h.action='DELETE_AUTO'
                 WHERE p.book_id=b.id
               ))
             ) AS needs_write
           FROM book b JOIN library l ON l.id=b.library_id JOIN media m ON m.book_id=b.id
           WHERE b.library_id=? AND b.deleted_at IS NULL AND l.unavailable_at IS NULL
             AND m.status='READY' AND m.media_type IN ('application/zip', 'application/x-rar-compressed', 'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5')
         )
         SELECT id,needs_hashes FROM ready WHERE needs_hashes OR needs_write"
    ))
    .bind(state.config.storage.allow_file_writes)
    .bind(library_id)
    .fetch_all(&mut *tx)
    .await?;
    for (book_id, needs_hashes) in books {
        let task = if needs_hashes {
            Task::ReanalyzeBook { book_id }
        } else {
            Task::AnalyzeBook { book_id }
        };
        enqueue_in(&mut tx, &task, LOW_PRIORITY).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn delete_automatically(
    state: &AppState,
    book: &str,
    claim: &Claim,
) -> anyhow::Result<()> {
    match remove(state, Selection::Automatic(book.to_owned()), Some(claim)).await {
        Ok(()) | Err(ApiError(AppError::Forbidden(_))) => Ok(()),
        Err(ApiError(error)) => Err(error.into()),
    }
}

#[derive(FromRow, PartialEq, Eq)]
struct Book {
    id: String,
    library_id: String,
    series_id: String,
    path: String,
    file_size: i64,
    file_last_modified: String,
    archive_revision: i64,
    page_count: i64,
    media_type: Option<String>,
    archive_name_encoding: String,
    analyze_dimensions: bool,
}

impl Book {
    async fn current(db: &mut SqliteConnection, id: &str) -> Result<Self, ApiError> {
        sqlx::query_as(
            "SELECT b.id,b.library_id,b.series_id,b.path,b.file_size,b.file_last_modified,
                    b.archive_revision,m.page_count,m.media_type,l.archive_name_encoding,l.analyze_dimensions
             FROM book b JOIN library l ON l.id=b.library_id JOIN media m ON m.book_id=b.id
             WHERE b.id=? AND b.deleted_at IS NULL AND l.unavailable_at IS NULL
               AND l.hash_pages AND m.status='READY'",
        ).bind(id).fetch_optional(db).await.map_err(db_error)?.ok_or_else(missing)
    }

    fn writable_path(&self, root: &str) -> Result<(PathBuf, fs::Metadata), ApiError> {
        let root = FsPath::new(root).canonicalize().map_err(path_error)?;
        let path = contained_path(&root, FsPath::new(&self.path))?;
        if !check_book_writable(&path).map_err(path_error)? {
            return Err(missing());
        }
        let metadata = fs::symlink_metadata(&path).map_err(path_error)?;
        let observed = stamp(updated_time(&metadata).map_err(path_error)?);
        if !metadata.is_file()
            || observed != self.file_last_modified
            || metadata.len() as i64 != self.file_size
        {
            return Err(AppError::Conflict("Book file changed since analysis".into()).into());
        }
        Ok((path, metadata))
    }
}

#[derive(FromRow)]
struct Page {
    book_id: String,
    page_number: i64,
    file_name: String,
    media_type: String,
    file_hash: String,
    hash_version: Option<String>,
    file_size: Option<i64>,
    archive_entry_index: Option<i64>,
    archive_raw_name: Option<Vec<u8>>,
}

async fn candidates(
    db: &mut SqliteConnection,
    selection: Selection,
) -> Result<BTreeMap<String, Vec<Page>>, ApiError> {
    let mut query = QueryBuilder::new(
        "SELECT p.book_id,p.page_number,p.file_name,p.media_type,p.file_hash,p.hash_version,p.file_size,
                p.archive_entry_index,p.archive_raw_name",
    );
    query.push(ACTIVE_PAGES);
    match selection {
        Selection::All(hash) => {
            query.push(" AND p.file_hash=").push_bind(hash);
        }
        Selection::Match(hash, entry) => {
            query
                .push(" AND p.file_hash=")
                .push_bind(hash)
                .push(" AND p.book_id=")
                .push_bind(entry.book_id)
                .push(" AND p.page_number=")
                .push_bind(entry.page_number)
                .push(" AND p.file_name=")
                .push_bind(entry.file_name)
                .push(" AND p.media_type=")
                .push_bind(entry.media_type);
        }
        Selection::Automatic(book) => {
            query.push(" AND p.book_id=").push_bind(book).push(
                " AND m.media_type='application/zip' AND EXISTS (SELECT 1 FROM page_hash h WHERE h.hash=p.file_hash
                       AND h.algorithm=p.hash_version AND h.action='DELETE_AUTO')",
            );
        }
    }
    let rows = query
        .push(" ORDER BY p.book_id,p.page_number")
        .build_query_as::<Page>()
        .fetch_all(db)
        .await
        .map_err(db_error)?;
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for row in rows {
        groups.entry(row.book_id.clone()).or_default().push(row);
    }
    Ok(groups)
}

async fn remove(
    state: &AppState,
    selection: Selection,
    claim: Option<&Claim>,
) -> Result<(), ApiError> {
    // The request or job may stop waiting. Once the file replacement and
    // catalog commit start, keep them in one independently owned task.
    let state = state.clone();
    let claim = claim.cloned();
    tokio::spawn(async move { apply(&state, selection, claim.as_ref()).await })
        .await
        .map_err(internal)?
}

async fn apply(
    state: &AppState,
    selection: Selection,
    claim: Option<&Claim>,
) -> Result<(), ApiError> {
    let _guard = state.library_file_mutation.lock().await;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let single = matches!(selection, Selection::Match(..));
    let mut targets = Vec::new();
    for (id, pages) in candidates(&mut tx, selection).await? {
        let book = Book::current(&mut tx, &id).await?;
        if book.media_type.as_deref() != Some("application/zip") {
            if single {
                // The upstream request accepts the job before checking its format.
                tracing::warn!(book_id = id, "requested page deletion is unsupported");
                return Ok(());
            }
            tracing::warn!(book_id = id, "skipping page deletion for non-ZIP book");
            continue;
        }
        let root = require_writable(state, &mut tx, &book.library_id).await?;
        if pages.len() as i64 >= book.page_count {
            tracing::warn!(
                book_id = id,
                "skipping page deletion that would leave no readable pages"
            );
            continue;
        }
        targets.push((book, root, pages));
    }
    tx.commit().await.map_err(db_error)?;
    if targets.is_empty() {
        return Ok(());
    }

    let heavy = state
        .heavy_gate
        .semaphore()
        .clone()
        .acquire_owned()
        .await
        .map_err(internal)?;
    let staged = tokio::task::spawn_blocking(move || {
        let _heavy = heavy;
        targets
            .into_iter()
            .map(|(book, root, pages)| stage(book, root, pages))
            .collect::<Result<Vec<_>, _>>()
    })
    .await
    .map_err(internal)??;

    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    if let Some(claim) = claim {
        claim.guard(&mut tx).await.map_err(db_error)?;
    }
    let mut changes = FileChanges::default();
    let mut events = Vec::new();
    for rewrite in staged {
        let root = require_writable(state, &mut tx, &rewrite.book.library_id).await?;
        if root != rewrite.root || Book::current(&mut tx, &rewrite.book.id).await? != rewrite.book {
            return Err(AppError::Conflict("Book changed since staging".into()).into());
        }
        let (path, _) = rewrite.book.writable_path(&root)?;
        let (temp, info) = rewrite.archive;
        changes.replace(temp, path).map_err(path_error)?;
        events.extend(save(state, &mut tx, &rewrite.book, &rewrite.pages, info).await?);
        events.push(Event::book(
            Change::Changed,
            &rewrite.book.id,
            &rewrite.book.series_id,
            &rewrite.book.library_id,
        ));
    }
    tx.commit().await.map_err(db_error)?;
    changes.commit();
    state.events.publish_all(events);
    Ok(())
}

struct Staged {
    book: Book,
    root: String,
    pages: Vec<Page>,
    archive: (TempPath, Replacement),
}

struct Replacement {
    inspection: Inspection,
    size: i64,
    modified: String,
    hash: String,
    fingerprint: String,
    fingerprint_version: &'static str,
}

fn stage(book: Book, root: String, pages: Vec<Page>) -> Result<Staged, ApiError> {
    let (path, metadata) = book.writable_path(&root)?;
    let options = InspectOptions {
        encoding: book.archive_name_encoding.parse().map_err(internal)?,
        dimensions: book.analyze_dimensions,
        hash_pages: true,
    };
    let mut source = Archive::open(&path, options.encoding).map_err(zip_error)?;
    let mut removed = BTreeSet::new();
    for page in &pages {
        let index = entry_index(&source, page)?;
        if page.hash_version.as_deref() == Some(PAGE_HASH_VERSION)
            && source.hash_entry(index).map_err(path_error)? != page.file_hash
        {
            return Err(AppError::Conflict("ZIP page hash changed since analysis".into()).into());
        }
        removed.insert(index);
    }
    if removed.len() != pages.len() {
        return Err(AppError::Conflict("Multiple pages reference one archive entry".into()).into());
    }
    let parent = path
        .parent()
        .ok_or_else(|| internal("book has no parent"))?;
    let mut temp = tempfile::Builder::new()
        .prefix(".komga-w6b-")
        .tempfile_in(parent)
        .map_err(path_error)?;
    source
        .copy_except(&removed, temp.as_file_mut())
        .map_err(zip_error)?;
    let inspection = inspect(temp.path(), options).map_err(path_error)?;
    if inspection.status != Status::Ready
        || inspection.pages.len() as i64 != book.page_count - pages.len() as i64
    {
        return Err(
            AppError::Conflict("Rewritten archive failed page count validation".into()).into(),
        );
    }
    let hash = hash_file(temp.path()).map_err(path_error)?;
    let fp = komga_archive::fingerprint_file(temp.path()).map_err(path_error)?;
    temp.as_file()
        .set_permissions(metadata.permissions())
        .map_err(path_error)?;
    temp.as_file().sync_all().map_err(path_error)?;
    let info = temp.as_file().metadata().map_err(path_error)?;
    let size = info.len().try_into().map_err(internal)?;
    let modified = stamp(updated_time(&info).map_err(path_error)?);
    book.writable_path(&root)?;
    Ok(Staged {
        book,
        root,
        pages,
        archive: (
            temp.into_temp_path(),
            Replacement {
                inspection,
                size,
                modified,
                hash,
                fingerprint: fp.digest,
                fingerprint_version: fp.version,
            },
        ),
    })
}

fn entry_index(source: &Archive, page: &Page) -> Result<usize, ApiError> {
    let entries = source.entries();
    let matches = |entry: &&komga_archive::Entry| {
        !entry.is_directory
            && entry.name == page.file_name
            && page
                .file_size
                .is_none_or(|size| size >= 0 && entry.size == size as u64)
    };
    let found = match (&page.archive_entry_index, &page.archive_raw_name) {
        (Some(index), Some(name)) => usize::try_from(*index)
            .ok()
            .and_then(|index| entries.get(index))
            .filter(matches)
            .filter(|entry| &entry.raw_name == name),
        (None, None) => {
            let mut candidates = entries.iter().filter(matches);
            candidates.next().filter(|_| candidates.next().is_none())
        }
        _ => None,
    };
    found
        .map(|entry| entry.index)
        .ok_or_else(|| AppError::Conflict("Could not identify the selected ZIP page".into()).into())
}

async fn save(
    state: &AppState,
    db: &mut SqliteConnection,
    book: &Book,
    pages: &[Page],
    info: Replacement,
) -> Result<Vec<Event>, ApiError> {
    sqlx::query(
        "UPDATE book SET file_size=?,file_last_modified=?,file_hash=?,
         file_fingerprint=?,file_fingerprint_version=?,file_hash_koreader='',
         updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
    )
    .bind(info.size)
    .bind(info.modified)
    .bind(info.hash)
    .bind(info.fingerprint)
    .bind(info.fingerprint_version)
    .bind(&book.id)
    .execute(&mut *db)
    .await
    .map_err(db_error)?;
    save_archive_index(db, &book.id, &info.inspection)
        .await
        .map_err(internal)?;
    let users: Vec<String> = sqlx::query_scalar(
        "UPDATE read_progress SET page=CASE WHEN completed THEN ?1 ELSE 1 END,
         updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE book_id=?2 AND page>?1
         RETURNING user_id",
    )
    .bind(info.inspection.pages.len() as i64)
    .bind(&book.id)
    .fetch_all(&mut *db)
    .await
    .map_err(db_error)?;
    // Upstream increments each known hash once per rewritten book. History
    // still records every removed page, including repeated matches in one book.
    let hashes: BTreeSet<_> = pages.iter().map(|page| &page.file_hash).collect();
    for hash in hashes {
        sqlx::query(
            "UPDATE page_hash SET delete_count=delete_count+1,
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE hash=?",
        )
        .bind(hash)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
    }
    for page in pages {
        record_history(
            state,
            db,
            "DuplicatePageDeleted",
            Some(&book.id),
            &book.series_id,
            &[
                ("name", &book.path),
                ("page number", &page.page_number.to_string()),
                ("page file name", &page.file_name),
                ("page file hash", &page.file_hash),
                (
                    "page file size",
                    &page.file_size.unwrap_or_default().to_string(),
                ),
                ("page media type", &page.media_type),
            ],
        )
        .await
        .map_err(db_error)?;
    }
    enqueue_in(
        db,
        &Task::ReanalyzeBook {
            book_id: book.id.clone(),
        },
        LOW_PRIORITY,
    )
    .await
    .map_err(db_error)?;
    if pages.iter().any(|page| page.page_number == 1) {
        enqueue_in(
            db,
            &Task::RegenerateBookThumbnail {
                book_id: book.id.clone(),
                for_bigger_result_only: false,
            },
            LOW_PRIORITY,
        )
        .await
        .map_err(db_error)?;
    }
    Ok(users
        .iter()
        .map(|user| Event::progress(&book.id, user, false))
        .collect())
}

fn zip_error(error: ZipError) -> ApiError {
    match error {
        ZipError::Io(error) => path_error(error),
        _ => path_error(io::Error::new(io::ErrorKind::InvalidData, error)),
    }
}

fn internal(error: impl std::fmt::Display) -> ApiError {
    AppError::Internal(error.to_string()).into()
}
