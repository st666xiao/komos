use super::{bad_request, catalog, db_error, group_thumbnails, missing};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{patch, post},
};
use komga_core::events::{Change, Event};
use komga_db::custom_thumbnail::CustomThumbnail;
use komga_jobs::{BACKGROUND_PRIORITY, DEFAULT_PRIORITY, Task, enqueue_in};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::{
    collections::BTreeSet,
    path::{Path as FsPath, PathBuf},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/libraries", post(create))
        .route(
            "/api/v1/libraries/{id}",
            patch(update).put(update).delete(delete),
        )
        .route("/api/rr/v1/libraries", post(create_with_marker))
        .route("/api/rr/v1/libraries/{id}", patch(update_with_marker))
}

#[derive(Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct LibraryOptions {
    name: String,
    root: String,
    import_comic_info_book: bool,
    import_comic_info_series: bool,
    import_comic_info_collection: bool,
    import_comic_info_read_list: bool,
    import_comic_info_series_append_volume: bool,
    import_epub_book: bool,
    import_epub_series: bool,
    import_mylar_series: bool,
    import_local_artwork: bool,
    import_barcode_isbn: bool,
    scan_force_modified_time: bool,
    scan_interval: ScanInterval,
    scan_on_startup: bool,
    scan_cbx: bool,
    scan_pdf: bool,
    scan_epub: bool,
    scan_directory_exclusions: BTreeSet<String>,
    repair_extensions: bool,
    convert_to_cbz: bool,
    empty_trash_after_scan: bool,
    series_cover: SeriesCover,
    hash_files: bool,
    hash_pages: bool,
    hash_koreader: bool,
    analyze_dimensions: bool,
    oneshots_directory: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ScanInterval {
    Disabled,
    Hourly,
    #[serde(rename = "EVERY_6H")]
    Every6h,
    #[serde(rename = "EVERY_12H")]
    Every12h,
    Daily,
    Weekly,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum SeriesCover {
    First,
    FirstUnreadOrFirst,
    FirstUnreadOrLast,
    Last,
}

impl Default for LibraryOptions {
    fn default() -> Self {
        Self {
            name: String::new(),
            root: String::new(),
            import_comic_info_book: true,
            import_comic_info_series: true,
            import_comic_info_collection: true,
            import_comic_info_read_list: true,
            import_comic_info_series_append_volume: true,
            import_epub_book: true,
            import_epub_series: true,
            import_mylar_series: true,
            import_local_artwork: true,
            import_barcode_isbn: true,
            scan_force_modified_time: false,
            scan_interval: ScanInterval::Every6h,
            scan_on_startup: false,
            scan_cbx: true,
            scan_pdf: true,
            scan_epub: true,
            scan_directory_exclusions: BTreeSet::new(),
            repair_extensions: false,
            convert_to_cbz: false,
            empty_trash_after_scan: false,
            series_cover: SeriesCover::First,
            hash_files: true,
            hash_pages: false,
            hash_koreader: false,
            analyze_dimensions: true,
            oneshots_directory: None,
        }
    }
}

impl LibraryOptions {
    fn rescans(&self, previous: &Self) -> bool {
        self.root != previous.root
            || self.oneshots_directory != previous.oneshots_directory
            || self.scan_cbx != previous.scan_cbx
            || self.scan_pdf != previous.scan_pdf
            || self.scan_epub != previous.scan_epub
            || self.scan_force_modified_time != previous.scan_force_modified_time
            || self.scan_directory_exclusions != previous.scan_directory_exclusions
    }

    async fn validate(&mut self, db: &mut SqliteConnection, id: &str) -> Result<(), ApiError> {
        if self.name.trim().is_empty() || self.root.trim().is_empty() {
            return Err(bad_request("Library name and root must not be blank"));
        }
        let path =
            std::path::absolute(&self.root).map_err(|_| bad_request("Invalid library root"))?;
        if !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
            return Err(bad_request("Library root is not an existing directory"));
        }
        let actual = tokio::fs::canonicalize(&path)
            .await
            .map_err(|_| bad_request("Library root is not accessible"))?;
        let roots: Vec<(String, String)> =
            sqlx::query_as("SELECT name,root FROM library WHERE id<>?")
                .bind(id)
                .fetch_all(db)
                .await
                .map_err(db_error)?;
        for (name, root) in roots {
            if self.name == name {
                return Err(bad_request("Library name already exists"));
            }
            let other = PathBuf::from(root);
            let other_actual = tokio::fs::canonicalize(&other)
                .await
                .unwrap_or_else(|_| other.clone());
            if path.starts_with(&other)
                || other.starts_with(&path)
                || actual.starts_with(&other_actual)
                || other_actual.starts_with(&actual)
            {
                return Err(bad_request("Library roots must not overlap"));
            }
        }
        self.root = path.to_string_lossy().into_owned();
        self.oneshots_directory = self
            .oneshots_directory
            .take()
            .filter(|d| !d.trim().is_empty());
        Ok(())
    }

    async fn save(
        &self,
        db: &mut SqliteConnection,
        id: &str,
        scan_require_marker: Option<bool>,
    ) -> Result<(), ApiError> {
        sqlx::query(
            "UPDATE library SET
                name=?2, root=?3, scan_interval=?4, scan_on_startup=?5, scan_force_modified_time=?6,
                scan_cbx=?7, scan_pdf=?8, scan_epub=?9, oneshots_directory=?10, series_cover=?11,
                empty_trash_after_scan=?12, hash_files=?13, hash_pages=?14, hash_koreader=?15,
                analyze_dimensions=?16, import_comicinfo_book=?17, import_comicinfo_series=?18,
                import_comicinfo_series_append_volume=?19, import_comicinfo_collection=?20,
                import_comicinfo_readlist=?21, import_local_artwork=?22, import_barcode_isbn=?23,
                import_epub_book=?24, import_epub_series=?25, import_mylar_series=?26,
                repair_extensions=?27, convert_to_cbz=?28, scan_require_marker=COALESCE(?29, scan_require_marker),
                updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=?1",
        )
        .bind(id)
        .bind(&self.name)
        .bind(&self.root)
        .bind(
            json!(self.scan_interval)
                .as_str()
                .expect("serialized scan interval"),
        )
        .bind(self.scan_on_startup)
        .bind(self.scan_force_modified_time)
        .bind(self.scan_cbx)
        .bind(self.scan_pdf)
        .bind(self.scan_epub)
        .bind(&self.oneshots_directory)
        .bind(
            json!(self.series_cover)
                .as_str()
                .expect("serialized cover policy"),
        )
        .bind(self.empty_trash_after_scan)
        .bind(self.hash_files)
        .bind(self.hash_pages)
        .bind(self.hash_koreader)
        .bind(self.analyze_dimensions)
        .bind(self.import_comic_info_book)
        .bind(self.import_comic_info_series)
        .bind(self.import_comic_info_series_append_volume)
        .bind(self.import_comic_info_collection)
        .bind(self.import_comic_info_read_list)
        .bind(self.import_local_artwork)
        .bind(self.import_barcode_isbn)
        .bind(self.import_epub_book)
        .bind(self.import_epub_series)
        .bind(self.import_mylar_series)
        .bind(self.repair_extensions)
        .bind(self.convert_to_cbz)
        .bind(scan_require_marker)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
        sqlx::query("DELETE FROM library_exclusion WHERE library_id=?")
            .bind(id)
            .execute(&mut *db)
            .await
            .map_err(db_error)?;
        for pattern in &self.scan_directory_exclusions {
            sqlx::query("INSERT INTO library_exclusion(library_id,pattern) VALUES (?,?)")
                .bind(id)
                .bind(pattern)
                .execute(&mut *db)
                .await
                .map_err(db_error)?;
        }
        Ok(())
    }
}

async fn enqueue_scan(db: &mut SqliteConnection, id: &str) -> Result<(), ApiError> {
    enqueue_in(
        db,
        &Task::ScanLibrary {
            library_id: id.into(),
            deep: false,
        },
        DEFAULT_PRIORITY,
    )
    .await
    .map_err(db_error)
}

async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    body: Result<Json<LibraryOptions>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    let Json(options) = super::admin_json(body)?;
    create_library(state, current, options, None).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryOptionsWithMarker {
    #[serde(flatten)]
    options: LibraryOptions,
    #[serde(default)]
    scan_require_marker: bool,
}

async fn create_with_marker(
    State(state): State<AppState>,
    current: CurrentUser,
    body: Result<Json<LibraryOptionsWithMarker>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    let Json(input) = super::admin_json(body)?;
    create_library(
        state,
        current,
        input.options,
        Some(input.scan_require_marker),
    )
    .await
}

async fn create_library(
    state: AppState,
    current: CurrentUser,
    mut options: LibraryOptions,
    scan_require_marker: Option<bool>,
) -> Result<Json<Value>, ApiError> {
    let id = state.tsid.next_id();
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    options.validate(&mut tx, &id).await?;
    sqlx::query("INSERT INTO library(id,name,root) VALUES (?,?,?)")
        .bind(&id)
        .bind(&options.name)
        .bind(&options.root)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    options.save(&mut tx, &id, scan_require_marker).await?;
    enqueue_scan(&mut tx, &id).await?;
    let mut result = catalog::library_rows(&mut *tx, &current.user, Some(&id))
        .await?
        .pop()
        .ok_or_else(missing)?;
    tx.commit().await.map_err(db_error)?;
    state.events.publish(Event::library(Change::Added, &id));
    if let Some(required) = scan_require_marker {
        result["scanRequireMarker"] = required.into();
    }
    Ok(Json(result))
}

async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    body: Result<Json<serde_json::Map<String, Value>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let Json(patch) = super::admin_json(body)?;
    update_library(state, current, id, patch, None).await
}

async fn update_with_marker(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    body: Result<Json<serde_json::Map<String, Value>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let Json(mut patch) = super::admin_json(body)?;
    let scan_require_marker = match patch.remove("scanRequireMarker") {
        Some(Value::Bool(required)) => Some(required),
        None | Some(Value::Null) => None,
        _ => return Err(bad_request("Invalid library settings")),
    };
    update_library(state, current, id, patch, scan_require_marker).await
}

async fn update_library(
    state: AppState,
    current: CurrentUser,
    id: String,
    patch: serde_json::Map<String, Value>,
    scan_require_marker: Option<bool>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let mut row = catalog::library_rows(&mut *tx, &current.user, Some(&id))
        .await?
        .pop()
        .ok_or_else(missing)?;
    let previous: LibraryOptions = serde_json::from_value(row.clone())
        .map_err(|error| db_error(sqlx::Error::Decode(Box::new(error))))?;
    let fields = row.as_object_mut().expect("library DTO");
    for (key, value) in patch {
        match key.as_str() {
            "scanDirectoryExclusions" if value.is_null() => {
                fields.insert(key, json!([]));
            }
            "oneshotsDirectory" => {
                fields.insert(key, value);
            }
            _ if !value.is_null() => {
                fields.insert(key, value);
            }
            _ => {}
        }
    }
    let mut options: LibraryOptions =
        serde_json::from_value(row).map_err(|_| bad_request("Invalid library settings"))?;
    options.validate(&mut tx, &id).await?;
    let marker_changed = if let Some(required) = scan_require_marker {
        let previous_marker: bool =
            sqlx::query_scalar("SELECT scan_require_marker FROM library WHERE id=?")
                .bind(&id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        previous_marker != required
    } else {
        false
    };
    options.save(&mut tx, &id, scan_require_marker).await?;
    if marker_changed
        || options.rescans(&previous)
        || options.hash_pages && !previous.hash_pages
        || options.hash_koreader && !previous.hash_koreader
        || options.repair_extensions && !previous.repair_extensions
        || options.convert_to_cbz && !previous.convert_to_cbz
    {
        enqueue_scan(&mut tx, &id).await?;
    } else if options.hash_files && !previous.hash_files {
        enqueue_in(
            &mut tx,
            &Task::HashBookFiles {
                library_id: id.clone(),
            },
            BACKGROUND_PRIORITY,
        )
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    state.events.publish(Event::library(Change::Changed, &id));
    Ok(StatusCode::NO_CONTENT)
}

async fn stored_in_library(storage: &FsPath, roots: &[String]) -> bool {
    let actual_storage = tokio::fs::canonicalize(storage).await.ok();
    for root in roots {
        if storage.starts_with(root) {
            return true;
        }
        if let Some(storage) = &actual_storage
            && tokio::fs::canonicalize(root)
                .await
                .is_ok_and(|actual| storage.starts_with(actual))
        {
            return true;
        }
    }
    false
}

async fn delete(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let roots: Vec<String> = sqlx::query_scalar("SELECT root FROM library")
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let cached_sources: Vec<String> = sqlx::query_scalar(
        "SELECT path FROM book WHERE library_id=?1
         UNION SELECT a.path FROM book_artwork a JOIN book b ON b.id=a.book_id WHERE b.library_id=?1
         UNION SELECT a.path FROM series_artwork a JOIN series s ON s.id=a.series_id WHERE s.library_id=?1",
    ).bind(&id).fetch_all(&mut *tx).await.map_err(db_error)?;
    let thumbnails: Vec<CustomThumbnail> = sqlx::query_as(
        "DELETE FROM custom_thumbnail
         WHERE (owner_kind='book' AND owner_id IN (SELECT id FROM book WHERE library_id=?1))
            OR (owner_kind='series' AND owner_id IN (SELECT id FROM series WHERE library_id=?1))
         RETURNING *",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "DELETE FROM job WHERE owner IS NULL AND (
            (kind IN ('scan_library','empty_trash','hash_book_files','reparse_filenames') AND entity_id=?1)
            OR (kind IN ('analyze_book','refresh_book','regenerate_book_thumbnail') AND entity_id IN (SELECT id FROM book WHERE library_id=?1))
            OR (kind='refresh_series' AND entity_id IN (SELECT id FROM series WHERE library_id=?1))
         )",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut events = Vec::new();
    for thumbnail in &thumbnails {
        let kind = if thumbnail.owner_kind == "book" {
            catalog::Kind::Book
        } else {
            catalog::Kind::Series
        };
        events.push(
            super::catalog_thumbnails::thumbnail_event(
                &mut tx,
                kind,
                &thumbnail.owner_id,
                thumbnail.selected,
                true,
            )
            .await?,
        );
    }
    let books: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, series_id, library_id FROM book
            WHERE library_id=?1 OR series_id IN (SELECT id FROM series WHERE library_id=?1)",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let series: Vec<String> = sqlx::query_scalar("SELECT id FROM series WHERE library_id=?")
        .bind(&id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    events.extend(
        books
            .iter()
            .map(|(book, series, library)| Event::book(Change::Deleted, book, series, library)),
    );
    events.extend(
        series
            .iter()
            .map(|series| Event::series(Change::Deleted, series, &id)),
    );
    let count = sqlx::query("DELETE FROM library WHERE id=?")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?
        .rows_affected();
    if count == 0 {
        return Err(missing());
    }
    events.extend(
        komga_metadata::refresh_group_counts(&mut tx, false)
            .await
            .map_err(db_error)?,
    );
    events.extend(
        komga_metadata::refresh_group_counts(&mut tx, true)
            .await
            .map_err(db_error)?,
    );
    events.push(Event::library(Change::Deleted, &id));
    let storage = &state.config.storage;
    let thumbnails = if stored_in_library(&storage.data_dir, &roots).await {
        tracing::warn!(library_id = %id, "skipping thumbnail file removal from storage inside a library");
        Vec::new()
    } else {
        thumbnails
    };
    group_thumbnails::commit_and_remove(&state, tx, thumbnails, events).await?;
    if !stored_in_library(&storage.cache_dir, &roots).await {
        state.imaging.remove_cached_sources(&cached_sources).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
