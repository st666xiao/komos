use super::{
    admin_json, bad_request, db_error,
    file_transaction::{FileChanges, contained_path, path_error, record_history},
    forbidden,
    library_files::require_writable,
    missing,
};
use crate::{error::ApiError, state::AppState};
use axum::{
    Extension, Json,
    extract::{Path as UrlPath, State, rejection::JsonRejection},
    http::StatusCode,
};
use komga_core::events::{Change, Event};
use komga_core::{AppError, AuthUser};
use komga_jobs::{BACKGROUND_PRIORITY, HIGH_PRIORITY, Task, enqueue_in};
use komga_metadata::LocalArtworkProvider;
use komga_scanner::{recount_series, stamp, tree::updated_time};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, SqliteConnection};
use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};
use tempfile::TempPath;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Mode {
    Copy,
    Move,
    Hardlink,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Batch {
    copy_mode: Mode,
    #[serde(default)]
    books: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    source_file: PathBuf,
    series_id: String,
    destination_name: Option<String>,
    upgrade_book_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewSeriesBatch {
    copy_mode: Mode,
    name: String,
    books: Vec<NewSeriesEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewSeriesEntry {
    source_file: PathBuf,
    destination_name: Option<String>,
}

struct NewSeries {
    id: String,
    library_id: String,
    name: String,
}

#[derive(FromRow)]
struct Series {
    library_id: String,
    path: String,
    oneshot: bool,
    hash_files: bool,
}

#[derive(FromRow)]
struct Upgrade {
    id: String,
    series_id: String,
    library_id: String,
    path: String,
}

pub(super) async fn import(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    body: Result<Json<Batch>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let Json(batch) = admin_json(body)?;
    if !batch.books.is_empty() {
        tokio::spawn(import_batch(state, batch, None))
            .await
            .map_err(|error| AppError::Internal(error.to_string()))??;
    }
    Ok(StatusCode::ACCEPTED)
}

/// Import into a series whose folder does not exist yet. Folder, series and
/// books appear together or not at all.
pub(super) async fn import_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    UrlPath(library_id): UrlPath<String>,
    body: Result<Json<NewSeriesBatch>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let Json(batch) = admin_json(body)?;
    validate_folder_name(&batch.name)?;
    if batch.books.is_empty() {
        return Err(bad_request("At least one book is required"));
    }
    let id = state.tsid.next_id();
    let new_series = NewSeries {
        id: id.clone(),
        library_id,
        name: batch.name,
    };
    let books = batch
        .books
        .into_iter()
        .map(|book| Entry {
            source_file: book.source_file,
            series_id: id.clone(),
            destination_name: book.destination_name,
            upgrade_book_id: None,
        })
        .collect();
    let batch = Batch {
        copy_mode: batch.copy_mode,
        books,
    };
    tokio::spawn(import_batch(state, batch, Some(new_series)))
        .await
        .map_err(|error| AppError::Internal(error.to_string()))??;
    Ok((StatusCode::CREATED, Json(json!({ "seriesId": id }))))
}

/// Where `import_one` puts the file.
pub(crate) enum ImportTarget {
    Series(String),
    NewSeries { library_id: String, name: String },
}

/// Copies one archive from outside every library into a series through the normal import,
/// with the same write switches, path checks, history and events. Returns (series, book).
pub(crate) async fn import_one(
    state: &AppState,
    file: PathBuf,
    name: String,
    target: ImportTarget,
) -> Result<(String, String), ApiError> {
    let (series_id, new_series) = match target {
        ImportTarget::Series(id) => (id, None),
        ImportTarget::NewSeries { library_id, name } => {
            let id = state.tsid.next_id();
            (
                id.clone(),
                Some(NewSeries {
                    id,
                    library_id,
                    name,
                }),
            )
        }
    };
    let batch = Batch {
        copy_mode: Mode::Copy,
        books: vec![Entry {
            source_file: file,
            series_id: series_id.clone(),
            destination_name: Some(name.clone()),
            upgrade_book_id: None,
        }],
    };
    import_batch(state.clone(), batch, new_series).await?;
    let book: String = sqlx::query_scalar(
        "SELECT id FROM book WHERE series_id=? AND name=? AND deleted_at IS NULL",
    )
    .bind(&series_id)
    .bind(&name)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok((series_id, book))
}

async fn import_batch(
    state: AppState,
    batch: Batch,
    new_series: Option<NewSeries>,
) -> Result<(), ApiError> {
    let _guard = state.library_file_mutation.lock().await;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let mut targets = HashMap::new();
    let mut events = Vec::new();
    // Declared before the file changes, so a rollback empties the folder first.
    let mut folder = None;
    if let Some(new) = new_series {
        let (created, series, root) = create_series(&state, &mut tx, &new).await?;
        folder = Some(created);
        events.push(Event::series(Change::Added, &new.id, &new.library_id));
        targets.insert(new.id, (series, root));
    }
    for entry in &batch.books {
        if targets.contains_key(&entry.series_id) {
            continue;
        }
        let series: Series = sqlx::query_as(
            "SELECT s.library_id,s.path,s.oneshot,l.hash_files FROM series s
             JOIN library l ON l.id=s.library_id WHERE s.id=? AND s.deleted_at IS NULL",
        )
        .bind(&entry.series_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
        let root = require_writable(&state, &mut tx, &series.library_id).await?;
        targets.insert(entry.series_id.clone(), (series, root));
    }
    let roots: Vec<String> = sqlx::query_scalar("SELECT root FROM library")
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut changes = FileChanges::default();
    let mut affected = BTreeSet::new();
    for entry in batch.books {
        let (series, root) = &targets[&entry.series_id];
        let upgrade = resolve_upgrade(&mut tx, &entry, series).await?;
        let plan = ImportPlan {
            entry,
            root: root.clone(),
            series_path: series.path.clone(),
            oneshot: series.oneshot,
            upgrade_path: upgrade.as_ref().map(|book| book.path.clone()),
            mode: batch.copy_mode,
        };
        let owned_roots = roots.clone();
        let (applied, staged, entry) = tokio::task::spawn_blocking(move || {
            let applied = plan.stage(&mut changes, &owned_roots)?;
            Ok::<_, ApiError>((applied, changes, plan.entry))
        })
        .await
        .map_err(|error| AppError::Internal(error.to_string()))??;
        changes = staged;
        let replacing = upgrade.is_some();
        let id = save_import(&state, &mut tx, &entry, series, upgrade, applied).await?;
        let change = if replacing {
            Change::Changed
        } else {
            Change::Added
        };
        events.push(Event::book(
            change,
            &id,
            &entry.series_id,
            &series.library_id,
        ));
        if series.oneshot {
            events.push(Event::series(
                Change::Changed,
                &entry.series_id,
                &series.library_id,
            ));
        }
        events.push(Event::book_imported(
            Some(&id),
            &entry.source_file.to_string_lossy(),
            true,
            None,
        ));
        affected.insert(entry.series_id);
    }
    let now = stamp(SystemTime::now());
    for id in affected {
        events.extend(recount_series(&mut tx, &id, &now).await.map_err(db_error)?);
    }
    tx.commit().await.map_err(db_error)?;
    if let Some(folder) = folder {
        folder.keep();
    }
    state.events.publish_all(events);
    tokio::task::spawn_blocking(move || changes.commit())
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?;
    Ok(())
}

/// A folder made by this request. Dropping it removes the folder only while
/// it is empty.
struct CreatedFolder(Option<PathBuf>);

impl CreatedFolder {
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for CreatedFolder {
    fn drop(&mut self) {
        if let Some(path) = self.0.take()
            && let Err(error) = fs::remove_dir(&path)
        {
            tracing::error!(?path, %error, "failed to remove the new series folder during rollback");
        }
    }
}

async fn create_series(
    state: &AppState,
    tx: &mut SqliteConnection,
    new: &NewSeries,
) -> Result<(CreatedFolder, Series, String), ApiError> {
    let root = require_writable(state, tx, &new.library_id).await?;
    let (hash_files, unavailable, oneshots): (bool, bool, Option<String>) = sqlx::query_as(
        "SELECT hash_files,unavailable_at IS NOT NULL,oneshots_directory FROM library WHERE id=?",
    )
    .bind(&new.library_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if unavailable {
        return Err(AppError::Conflict("Library is unavailable".into()).into());
    }
    let path = Path::new(&root).join(&new.name);
    let catalog_path = file_text(Some(path.as_os_str()))?.to_owned();

    // The scanner would skip an excluded folder and split a one-shot folder.
    let exclusions: Vec<String> =
        sqlx::query_scalar("SELECT pattern FROM library_exclusion WHERE library_id=?")
            .bind(&new.library_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
    let folded = catalog_path.to_lowercase();
    if exclusions
        .iter()
        .chain(oneshots.iter())
        .any(|rule| !rule.trim().is_empty() && folded.contains(&rule.to_lowercase()))
    {
        return Err(bad_request("Invalid series folder name"));
    }

    // A catalogued or configured path can be missing on disk, such as an offline mount.
    let used: Vec<String> = sqlx::query_scalar(
        "SELECT root FROM library WHERE id<>?1
         UNION ALL SELECT path FROM series WHERE library_id=?1 AND deleted_at IS NULL
         UNION ALL SELECT path FROM book WHERE library_id=?1 AND deleted_at IS NULL",
    )
    .bind(&new.library_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    if used.iter().any(|used| Path::new(used).starts_with(&path)) {
        return Err(AppError::Conflict("Series folder already exists".into()).into());
    }

    let library_root = root.clone();
    let (folder, modified) =
        tokio::task::spawn_blocking(move || create_folder(Path::new(&library_root), &path))
            .await
            .map_err(|error| AppError::Internal(error.to_string()))??;
    sqlx::query(
        "INSERT INTO series(id,library_id,name,path,file_last_modified) VALUES (?,?,?,?,?)",
    )
    .bind(&new.id)
    .bind(&new.library_id)
    .bind(&new.name)
    .bind(&catalog_path)
    .bind(&modified)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    komga_metadata::ensure_series(tx, &new.id)
        .await
        .map_err(db_error)?;
    let series = Series {
        library_id: new.library_id.clone(),
        path: catalog_path,
        oneshot: false,
        hash_files,
    };
    Ok((folder, series, root))
}

fn create_folder(root: &Path, path: &Path) -> Result<(CreatedFolder, String), ApiError> {
    let exists = || AppError::Conflict("Series folder already exists".into());
    let root = fs::canonicalize(root).map_err(path_error)?;
    match fs::symlink_metadata(path) {
        Ok(_) => return Err(exists().into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(path_error(error)),
    }
    let target = contained_path(&root, path)?;
    if target.parent() != Some(root.as_path()) {
        return Err(AppError::Forbidden("Path is outside the library write scope".into()).into());
    }
    // Never adopts an existing entry, also when only letter case differs.
    fs::create_dir(&target).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            exists().into()
        } else {
            path_error(error)
        }
    })?;
    let folder = CreatedFolder(Some(target.clone()));
    if fs::canonicalize(&target).map_err(path_error)?.parent() != Some(root.as_path()) {
        return Err(AppError::Forbidden("Path is outside the library write scope".into()).into());
    }
    let metadata = fs::metadata(&target).map_err(path_error)?;
    let modified = stamp(updated_time(&metadata).map_err(path_error)?);
    Ok((folder, modified))
}

async fn resolve_upgrade(
    tx: &mut SqliteConnection,
    entry: &Entry,
    series: &Series,
) -> Result<Option<Upgrade>, ApiError> {
    let Some(id) = &entry.upgrade_book_id else {
        if series.oneshot {
            return Err(bad_request(
                "An upgrade book is required for a one-shot series",
            ));
        }
        return Ok(None);
    };
    let book: Upgrade = sqlx::query_as("SELECT id,series_id,library_id,path FROM book WHERE id=?")
        .bind(id)
        .fetch_optional(tx)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    if book.series_id != entry.series_id || book.library_id != series.library_id {
        return Err(bad_request("ERR_1020"));
    }
    Ok(Some(book))
}

struct ImportPlan {
    entry: Entry,
    root: String,
    series_path: String,
    oneshot: bool,
    upgrade_path: Option<String>,
    mode: Mode,
}

struct Applied {
    name: String,
    path: String,
    size: i64,
    modified: String,
    fingerprint: String,
    fingerprint_version: &'static str,
    refresh_artwork: bool,
    replaced: bool,
}

impl ImportPlan {
    fn stage(&self, changes: &mut FileChanges, roots: &[String]) -> Result<Applied, ApiError> {
        let submitted = &self.entry.source_file;
        if !submitted.is_absolute() {
            return Err(bad_request("Import source must be an absolute file path"));
        }
        let root = fs::canonicalize(&self.root).map_err(path_error)?;
        let source = submitted.canonicalize().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                AppError::NotFound("ERR_1018".into()).into()
            } else {
                path_error(error)
            }
        })?;
        if path_in_library(submitted, &source, roots) {
            return Err(bad_request("ERR_1019"));
        }
        if !fs::symlink_metadata(submitted)
            .map_err(path_error)?
            .is_file()
        {
            return Err(bad_request("Import source must be a regular file"));
        }
        let extension = submitted
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| {
                komga_archive::SUPPORTED_EXTENSIONS
                    .iter()
                    .any(|supported| ext.eq_ignore_ascii_case(supported))
            })
            .ok_or_else(|| bad_request("ERR_1022"))?;
        let source_name = file_text(submitted.file_stem())?;
        let name = self
            .entry
            .destination_name
            .as_deref()
            .unwrap_or(source_name);
        validate_name(name)?;
        let series_path = Path::new(&self.series_path);
        let directory = if self.oneshot {
            series_path
                .parent()
                .ok_or_else(|| bad_request("Invalid one-shot path"))?
        } else {
            series_path
        };
        let catalog_path = directory.join(format!("{name}.{extension}"));
        let destination = contained_path(&root, &catalog_path)?;
        let upgrade = self
            .upgrade_path
            .as_deref()
            .map(|path| contained_path(&root, Path::new(path)))
            .transpose()?;
        let exists = destination.try_exists().map_err(path_error)?;
        if exists && upgrade.as_ref() != Some(&destination) {
            return Err(AppError::Conflict("ERR_1021".into()).into());
        }

        let source_sidecars = artwork(&source)?;
        let old_artwork = upgrade
            .as_deref()
            .map(artwork)
            .transpose()?
            .unwrap_or_default();
        let mut copies = vec![(source.clone(), destination.clone())];
        for sidecar in source_sidecars {
            if path_in_library(&sidecar, &sidecar, roots) {
                return Err(bad_request("ERR_1019"));
            }
            let stem = file_text(sidecar.file_stem())?;
            let ext = file_text(sidecar.extension())?;
            let renamed = if stem.to_lowercase() == source_name.to_lowercase() {
                format!("{name}.{ext}")
            } else {
                let (_, ordinal) = stem
                    .rsplit_once('-')
                    .ok_or_else(|| bad_request("Invalid sidecar name"))?;
                format!("{name}-{ordinal}.{ext}")
            };
            let target = contained_path(&root, &directory.join(renamed))?;
            copies.push((sidecar, target));
        }
        let refresh_artwork = !old_artwork.is_empty() || copies.len() > 1 || upgrade.is_some();
        let mut staged = Vec::with_capacity(copies.len());
        for (source, target) in &copies {
            staged.push(stage_copy(source, target, self.mode).map_err(path_error)?);
        }
        let fp = komga_archive::fingerprint_file(&staged[0]).map_err(path_error)?;
        let replaced = if let Some(old_path) = &upgrade {
            changes.remove(old_path).map_err(path_error)?
        } else {
            false
        };
        for old in old_artwork {
            let path = contained_path(&root, &old)?;
            changes.remove(&path).map_err(path_error)?;
        }
        for (index, ((source, target), temp)) in copies.into_iter().zip(staged).enumerate() {
            if index > 0 {
                changes.remove(&target).map_err(path_error)?;
            }
            changes.install(temp, target).map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    AppError::Conflict("ERR_1021".into()).into()
                } else {
                    path_error(error)
                }
            })?;
            if matches!(self.mode, Mode::Move) && !changes.remove(&source).map_err(path_error)? {
                return Err(AppError::NotFound("ERR_1018".into()).into());
            }
        }
        let metadata = fs::metadata(&destination).map_err(path_error)?;
        Ok(Applied {
            name: name.into(),
            path: file_text(Some(catalog_path.as_os_str()))?.into(),
            size: i64::try_from(metadata.len()).map_err(|_| bad_request("File is too large"))?,
            modified: stamp(updated_time(&metadata).map_err(path_error)?),
            fingerprint: fp.digest,
            fingerprint_version: fp.version,
            refresh_artwork,
            replaced,
        })
    }
}

pub(super) fn path_in_library(path: &Path, canonical: &Path, roots: &[String]) -> bool {
    roots.iter().any(|root| {
        path.starts_with(root)
            || fs::canonicalize(root).is_ok_and(|root| canonical.starts_with(root))
    })
}

fn file_text(value: Option<&std::ffi::OsStr>) -> Result<&str, ApiError> {
    value
        .and_then(|name| name.to_str())
        .ok_or_else(|| bad_request("Invalid filename"))
}

fn validate_name(name: &str) -> Result<(), ApiError> {
    if name.trim().is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', '\0'])
        || !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
    {
        return Err(bad_request("Invalid destination filename"));
    }
    Ok(())
}

/// One visible folder name that every supported filesystem and share can hold.
fn validate_folder_name(name: &str) -> Result<(), ApiError> {
    let device = name.split('.').next().unwrap_or_default().trim_end();
    let numbered = |prefix: &str| {
        device.len() == 4
            && device
                .get(..3)
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            && matches!(device.as_bytes()[3], b'1'..=b'9')
    };
    let reserved = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|reserved| device.eq_ignore_ascii_case(reserved))
        || numbered("COM")
        || numbered("LPT")
        || komga_scanner::DEFAULT_DIRECTORY_EXCLUSIONS
            .iter()
            .any(|excluded| name.eq_ignore_ascii_case(excluded));
    if name.trim().is_empty()
        || name.trim() != name
        || name.len() > 255
        || name.starts_with('.')
        || name.ends_with('.')
        || name.chars().any(char::is_control)
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || reserved
    {
        return Err(bad_request("Invalid series folder name"));
    }
    Ok(())
}

fn artwork(path: &Path) -> Result<Vec<PathBuf>, ApiError> {
    let name = file_text(path.file_stem())?;
    let parent = path
        .parent()
        .ok_or_else(|| bad_request("Invalid artwork directory"))?;
    let mut paths = Vec::new();
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(paths),
        Err(error) => return Err(path_error(error)),
    };
    for entry in entries {
        let entry = entry.map_err(path_error)?;
        if LocalArtworkProvider::is_book_candidate(&entry.path(), name)
            && entry.file_type().map_err(path_error)?.is_file()
        {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

fn stage_copy(source: &Path, target: &Path, mode: Mode) -> io::Result<TempPath> {
    let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let temp = tempfile::Builder::new()
        .prefix(".komga-w6a-")
        .tempfile_in(parent)?
        .into_temp_path();
    if matches!(mode, Mode::Hardlink) {
        fs::remove_file(&temp)?;
        if fs::hard_link(source, &temp).is_ok() {
            return Ok(temp);
        }
    }
    fs::copy(source, &temp)?;
    fs::File::open(&temp)?.sync_all()?;
    Ok(temp)
}

async fn save_import(
    state: &AppState,
    tx: &mut SqliteConnection,
    entry: &Entry,
    series: &Series,
    upgrade: Option<Upgrade>,
    file: Applied,
) -> Result<String, ApiError> {
    let replacing = upgrade.is_some();
    let id = if let Some(book) = upgrade {
        if file.replaced {
            record_history(
                state,
                tx,
                "BookFileDeleted",
                Some(&book.id),
                &entry.series_id,
                &[
                    ("name", &book.path),
                    ("reason", "File was deleted to import an upgrade"),
                ],
            )
            .await
            .map_err(db_error)?;
        }
        sqlx::query(
            "UPDATE book SET name=?,path=?,file_size=?,file_last_modified=?,file_hash='',
             file_fingerprint=?,file_fingerprint_version=?,
             file_hash_koreader='',archive_revision=archive_revision+1,deleted_at=NULL,deleted_scan=NULL,
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        ).bind(&file.name).bind(&file.path).bind(file.size).bind(&file.modified)
            .bind(&file.fingerprint).bind(file.fingerprint_version)
            .bind(&book.id).execute(&mut *tx).await.map_err(db_error)?;
        sqlx::query("UPDATE media SET status='OUTDATED' WHERE book_id=?")
            .bind(&book.id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        if series.oneshot {
            sqlx::query("UPDATE series SET path=?,file_last_modified=? WHERE id=?")
                .bind(&file.path)
                .bind(&file.modified)
                .bind(&entry.series_id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        book.id
    } else {
        let id = state.tsid.next_id();
        sqlx::query(
            "INSERT INTO book(id,series_id,library_id,name,path,file_size,file_last_modified,file_hash,file_fingerprint,file_fingerprint_version)
             VALUES (?,?,?,?,?,?,?,'',?,?)",
        ).bind(&id).bind(&entry.series_id).bind(&series.library_id).bind(&file.name)
            .bind(&file.path).bind(file.size).bind(&file.modified)
            .bind(&file.fingerprint).bind(file.fingerprint_version)
            .execute(&mut *tx).await.map_err(db_error)?;
        sqlx::query("INSERT INTO media(book_id) VALUES (?)")
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        id
    };
    enqueue_in(
        tx,
        &Task::AnalyzeBook {
            book_id: id.clone(),
        },
        HIGH_PRIORITY,
    )
    .await
    .map_err(db_error)?;
    if series.hash_files {
        enqueue_in(
            tx,
            &Task::HashBookFiles {
                library_id: series.library_id.clone(),
            },
            BACKGROUND_PRIORITY,
        )
        .await
        .map_err(db_error)?;
    }
    if file.refresh_artwork {
        enqueue_in(
            tx,
            &Task::RefreshBook {
                book_id: id.clone(),
            },
            HIGH_PRIORITY,
        )
        .await
        .map_err(db_error)?;
    }
    record_history(
        state,
        tx,
        "BookImported",
        Some(&id),
        &entry.series_id,
        &[
            ("name", &file.path),
            ("source", &entry.source_file.to_string_lossy()),
            ("upgrade", if replacing { "Yes" } else { "No" }),
        ],
    )
    .await
    .map_err(db_error)?;
    Ok(id)
}
