//! Saving source chapters into a library as CBZ files, through the normal import.

use std::io::Write;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{delete, get, post},
};
use futures_util::{StreamExt, stream};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::sources::{self, Call, Shape, admin_only, bad_input, lock, valid_id, visible};
use super::{PluginError, PluginTestOptions, TestOptions, db_error, plugins};
use crate::compat::file_import::{ImportTarget, import_one};
use crate::{AppState, auth::CurrentUser, error::ApiError};

const MAX_CHAPTERS: usize = 50;
const MAX_QUEUE: usize = 200;
const MAX_PAGES: usize = 2000;
const MAX_CHAPTER_BYTES: u64 = 1024 * 1024 * 1024;
const MIN_FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_NAME_BYTES: usize = 120;

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

struct Job {
    id: String,
    plugin: String,
    item: String,
    chapter: String,
    library: String,
    state: JobState,
    done: usize,
    total: usize,
    error: Option<&'static str>,
    book: Option<String>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn json(&self) -> Value {
        json!({
            "id": self.id, "plugin": self.plugin, "item": self.item, "chapter": self.chapter,
            "libraryId": self.library, "state": self.state.as_str(), "done": self.done,
            "total": self.total, "error": self.error, "bookId": self.book,
        })
    }
}

/// The save queue lives in memory: a restart forgets queued work.
#[derive(Default)]
pub(crate) struct Saves {
    jobs: std::sync::Mutex<Vec<Job>>,
    wake: Notify,
    started: AtomicBool,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/sources/{id}/save", post(save))
        .route("/api/rr/v1/sources/saves", get(list))
        .route("/api/rr/v1/sources/saves/{job}", delete(remove))
        .route("/api/rr/v1/sources/writable-libraries", get(writable))
}

fn failure(status: StatusCode, code: &'static str, message: &'static str) -> PluginError {
    PluginError::new(status, code, message)
}

async fn writable(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, PluginError> {
    admin_only(&user)?;
    plugins(&state)?;
    if !state.config.storage.allow_file_writes {
        return Ok(Json(json!([])));
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id,name FROM library WHERE allow_file_writes=1 AND unavailable_at IS NULL ORDER BY name",
    )
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok(Json(Value::Array(
        rows.into_iter()
            .map(|(id, name)| json!({"id": id, "name": name}))
            .collect(),
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveBody {
    library_id: String,
    item: String,
    chapters: Vec<String>,
    #[serde(default)]
    force: bool,
}

#[cfg(unix)]
fn free_bytes(path: &FsPath) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // statvfs only writes into the buffer it is given.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    Some((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

#[cfg(not(unix))]
fn free_bytes(_: &FsPath) -> Option<u64> {
    None
}

async fn save(
    State(state): State<AppState>,
    user: CurrentUser,
    test: TestOptions,
    Path(id): Path<String>,
    body: Result<Json<SaveBody>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), PluginError> {
    visible(&state, &user, &id).await?;
    admin_only(&user)?;
    let Json(body) = body.map_err(|_| bad_input())?;
    if body.chapters.len() > MAX_CHAPTERS {
        return Err(bad_input());
    }
    let mut chapters = body.chapters;
    chapters.dedup();
    if !valid_id(&body.item)
        || chapters.is_empty()
        || chapters.len() > MAX_CHAPTERS
        || !chapters.iter().all(|chapter| valid_id(chapter))
    {
        return Err(bad_input());
    }
    let library: Option<bool> =
        sqlx::query_scalar("SELECT allow_file_writes FROM library WHERE id=?")
            .bind(&body.library_id)
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(db_error)?;
    let Some(allowed) = library else {
        return Err(PluginError::missing(
            "library-not-found",
            "Library not found",
        ));
    };
    if !allowed || !state.config.storage.allow_file_writes {
        return Err(PluginError::conflict(
            "not-writable",
            "File writes are off for this library",
        ));
    }
    let service = plugins(&state)?;
    let data_dir = &state.config.storage.data_dir;
    let free = service
        .free_disk_override()
        .or_else(|| free_bytes(data_dir).or_else(|| free_bytes(FsPath::new("/"))));
    if free.is_some_and(|free| free < MIN_FREE_BYTES) {
        return Err(failure(
            StatusCode::INSUFFICIENT_STORAGE,
            "disk-full",
            "Less than 2 GiB of disk space is free",
        ));
    }
    if !body.force {
        for chapter in &chapters {
            if saved_book(&state, &id, &body.item, chapter)
                .await?
                .is_some()
            {
                return Err(PluginError::conflict(
                    "already-saved",
                    "This chapter is already in a library",
                ));
            }
        }
    }
    let saves = &service.saves;
    let created = {
        let mut jobs = lock(&saves.jobs);
        if jobs.iter().filter(|job| job.state.active()).count() + chapters.len() > MAX_QUEUE {
            return Err(failure(
                StatusCode::TOO_MANY_REQUESTS,
                "queue-full",
                "Too many chapters are waiting",
            ));
        }
        let mut created = Vec::new();
        for chapter in chapters {
            let mut token = [0u8; 8];
            rand::rng().fill_bytes(&mut token);
            let job = Job {
                id: hex::encode(token),
                plugin: id.clone(),
                item: body.item.clone(),
                chapter,
                library: body.library_id.clone(),
                state: JobState::Queued,
                done: 0,
                total: 0,
                error: None,
                book: None,
                cancel: Arc::default(),
            };
            created.push(job.json());
            jobs.push(job);
        }
        created
    };
    if !saves.started.swap(true, Ordering::AcqRel) {
        tokio::spawn(worker(state.clone(), test.map(|Extension(test)| test)));
    }
    saves.wake.notify_one();
    Ok((StatusCode::ACCEPTED, Json(Value::Array(created))))
}

async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, PluginError> {
    admin_only(&user)?;
    let service = plugins(&state)?;
    let jobs = lock(&service.saves.jobs);
    Ok(Json(Value::Array(jobs.iter().map(Job::json).collect())))
}

async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(job): Path<String>,
) -> Result<StatusCode, PluginError> {
    admin_only(&user)?;
    let service = plugins(&state)?;
    let mut jobs = lock(&service.saves.jobs);
    let index = jobs
        .iter()
        .position(|candidate| candidate.id == job)
        .ok_or_else(|| PluginError::missing("job-not-found", "Save job not found"))?;
    match jobs[index].state {
        JobState::Queued => jobs[index].state = JobState::Cancelled,
        JobState::Running => jobs[index].cancel.store(true, Ordering::Release),
        _ => {
            jobs.remove(index);
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The library book saved from this chapter, if it still exists.
pub(super) async fn saved_book(
    state: &AppState,
    plugin: &str,
    item: &str,
    chapter: &str,
) -> Result<Option<String>, PluginError> {
    sqlx::query_scalar(
        "SELECT s.book_id FROM plugin_saved s JOIN book b ON b.id=s.book_id AND b.deleted_at IS NULL
         WHERE s.plugin_id=? AND s.item_id=? AND s.chapter_id=?",
    )
    .bind(plugin)
    .bind(item)
    .bind(chapter)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)
}

/// Marks chapters (with `savedBookId`) and items (with `saved`) that are already in a library.
pub(super) async fn annotate(state: &AppState, plugin: &str, call: &Call, value: &mut Value) {
    let result: Result<(), sqlx::Error> = async {
        match call {
            Call::Chapters(item) => {
                let rows: Vec<(String, String)> = sqlx::query_as(
                    "SELECT s.chapter_id,s.book_id FROM plugin_saved s
                     JOIN book b ON b.id=s.book_id AND b.deleted_at IS NULL
                     WHERE s.plugin_id=? AND s.item_id=?",
                )
                .bind(plugin)
                .bind(item)
                .fetch_all(&state.pools.reader)
                .await?;
                for chapter in value.as_array_mut().into_iter().flatten() {
                    let book = chapter["id"]
                        .as_str()
                        .and_then(|id| rows.iter().find(|(saved, _)| saved == id))
                        .map(|(_, book)| book.clone());
                    chapter["savedBookId"] = json!(book);
                }
            }
            Call::Detail(item) => {
                value["saved"] = json!(item_saved(state, plugin, item).await?);
            }
            Call::Browse(..) | Call::Search(..) => {
                for item in value["items"].as_array_mut().into_iter().flatten() {
                    let id = item["id"].as_str().unwrap_or_default().to_owned();
                    item["saved"] = json!(item_saved(state, plugin, &id).await?);
                }
            }
            Call::Sections => {}
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        tracing::warn!(plugin_id = %plugin, "saved markers could not be read");
    }
}

async fn item_saved(state: &AppState, plugin: &str, item: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM plugin_saved s JOIN book b ON b.id=s.book_id AND b.deleted_at IS NULL
         WHERE s.plugin_id=? AND s.item_id=?)",
    )
    .bind(plugin)
    .bind(item)
    .fetch_one(&state.pools.reader)
    .await
}

fn update(state: &AppState, id: &str, change: impl FnOnce(&mut Job)) {
    if let Some(service) = &state.plugins
        && let Some(job) = lock(&service.saves.jobs)
            .iter_mut()
            .find(|job| job.id == id)
    {
        change(job);
    }
}

async fn worker(state: AppState, test: Option<PluginTestOptions>) {
    let Some(service) = state.plugins.clone() else {
        return;
    };
    let mut shutdown = state.shutdown_receiver();
    loop {
        let next = {
            let mut jobs = lock(&service.saves.jobs);
            jobs.iter_mut()
                .find(|job| job.state == JobState::Queued)
                .map(|job| {
                    job.state = JobState::Running;
                    (
                        job.id.clone(),
                        job.plugin.clone(),
                        job.item.clone(),
                        job.chapter.clone(),
                        job.library.clone(),
                        job.cancel.clone(),
                    )
                })
        };
        let Some((id, plugin, item, chapter, library, cancel)) = next else {
            tokio::select! {
                _ = service.saves.wake.notified() => continue,
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        };
        let work = save_chapter(
            &state,
            test.as_ref(),
            &id,
            &plugin,
            &item,
            &chapter,
            &library,
            &cancel,
        );
        let outcome = tokio::select! {
            outcome = work => outcome,
            _ = shutdown.wait_for(|stopped| *stopped) => {
                cancel.store(true, Ordering::Release);
                Err("shutdown")
            }
        };
        update(&state, &id, |job| match outcome {
            Ok(book) => {
                job.state = JobState::Done;
                job.book = Some(book);
            }
            Err("cancelled") => job.state = JobState::Cancelled,
            Err(code) => {
                job.state = JobState::Failed;
                job.error = Some(code);
            }
        });
        if *shutdown.borrow() {
            return;
        }
    }
}

fn code(error: PluginError) -> &'static str {
    error.code
}

#[allow(clippy::too_many_arguments)]
async fn save_chapter(
    state: &AppState,
    test: Option<&PluginTestOptions>,
    job: &str,
    plugin: &str,
    item: &str,
    chapter: &str,
    library: &str,
    cancel: &AtomicBool,
) -> Result<String, &'static str> {
    let service = plugins(state).map_err(code)?;
    let info = service
        .source_info(plugin)
        .await
        .map_err(code)?
        .filter(|info| info.enabled)
        .ok_or("source-not-found")?;
    let test_options: TestOptions = test.cloned().map(Extension);
    let detail = sources::cached_call(state, &test_options, &info, Call::Detail(item.into()))
        .await
        .map_err(code)?;
    let chapters = sources::cached_call(state, &test_options, &info, Call::Chapters(item.into()))
        .await
        .map_err(code)?;
    let chapter_title = chapters
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["id"] == chapter)
        .and_then(|entry| entry["title"].as_str())
        .unwrap_or(chapter)
        .to_owned();
    let handle = service.source_handle(plugin, test).await.map_err(code)?;
    let pages = handle
        .runtime
        .pages(&handle.plugin, item, chapter)
        .await
        .map_err(|error| super::service::call_error(&error))?;
    if pages.is_empty() || pages.len() > MAX_PAGES {
        return Err("invalid-result");
    }
    update(state, job, |job| job.total = pages.len());

    let temp_dir = state.config.storage.data_dir.join("plugins/tmp");
    tokio::fs::create_dir_all(&temp_dir)
        .await
        .map_err(|_| "io")?;
    let file = tempfile::Builder::new()
        .suffix(".cbz")
        .tempfile_in(&temp_dir)
        .map_err(|_| "io")?;
    let (file, path) = file.into_parts();
    let mut zip = zip::ZipWriter::new(file);
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let comic_info = comic_info(&detail, &chapter_title, pages.len());
    zip.start_file("ComicInfo.xml", stored).map_err(|_| "io")?;
    zip.write_all(comic_info.as_bytes()).map_err(|_| "io")?;

    let mut downloads = stream::iter(pages.into_iter().map(|page| {
        let handle = &handle;
        async move {
            let tiles = page
                .tiles
                .iter()
                .map(|t| [t.src_x, t.src_y, t.dst_x, t.dst_y, t.w, t.h])
                .collect();
            sources::download(state, handle, &page.url, &page.headers, Shape::Page(tiles)).await
        }
    }))
    .buffered(2);
    let mut written = 0u64;
    let mut number = 0usize;
    while let Some(result) = downloads.next().await {
        if cancel.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let (bytes, media_type) = result.map_err(code)?;
        written += bytes.len() as u64;
        if written > MAX_CHAPTER_BYTES {
            return Err("limit");
        }
        number += 1;
        let extension = match media_type {
            "image/jpeg" => "jpg",
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => "avif",
        };
        zip.start_file(format!("{number:04}.{extension}"), stored)
            .map_err(|_| "io")?;
        zip.write_all(&bytes).map_err(|_| "io")?;
        update(state, job, |job| job.done = number);
    }
    drop(downloads);
    drop(handle);
    zip.finish().map_err(|_| "io")?;
    if cancel.load(Ordering::Acquire) {
        return Err("cancelled");
    }

    let series_title = detail["item"]["title"].as_str().unwrap_or(item);
    let book = import(
        state,
        plugin,
        item,
        library,
        &path,
        series_title,
        &chapter_title,
    )
    .await?;
    sqlx::query(
        "INSERT INTO plugin_saved(plugin_id,item_id,chapter_id,library_id,series_id,book_id)
         SELECT ?,?,?,?,series_id,id FROM book WHERE id=?
         ON CONFLICT(plugin_id,item_id,chapter_id) DO UPDATE SET library_id=excluded.library_id,
             series_id=excluded.series_id,book_id=excluded.book_id,
             saved_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
    )
    .bind(plugin)
    .bind(item)
    .bind(chapter)
    .bind(library)
    .bind(&book)
    .execute(&state.pools.writer)
    .await
    .map_err(|_| "database")?;
    drop(path);
    Ok(book)
}

/// Into the series an earlier chapter went to, or a new series folder named after the title.
async fn import(
    state: &AppState,
    plugin: &str,
    item: &str,
    library: &str,
    file: &FsPath,
    series_title: &str,
    chapter_title: &str,
) -> Result<String, &'static str> {
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT s.series_id FROM plugin_saved s JOIN series r ON r.id=s.series_id AND r.deleted_at IS NULL
         WHERE s.plugin_id=? AND s.item_id=? AND s.library_id=? ORDER BY s.saved_at DESC LIMIT 1",
    )
    .bind(plugin)
    .bind(item)
    .bind(library)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(|_| "database")?;
    let folder = safe_name(series_title);
    let book_name = safe_name(chapter_title);
    for attempt in 1..=9 {
        let suffix = |name: &str| {
            if attempt == 1 {
                name.to_owned()
            } else {
                format!("{name} ({attempt})")
            }
        };
        let target = match &existing {
            Some(series) => ImportTarget::Series(series.clone()),
            None => ImportTarget::NewSeries {
                library_id: library.to_owned(),
                name: suffix(&folder),
            },
        };
        let name = if existing.is_some() {
            suffix(&book_name)
        } else {
            book_name.clone()
        };
        match import_one(state, PathBuf::from(file), name, target).await {
            Ok((_, book)) => return Ok(book),
            Err(ApiError(komga_core::AppError::Conflict(_))) => continue,
            Err(ApiError(komga_core::AppError::Forbidden(_))) => return Err("not-writable"),
            Err(_) => return Err("import-failed"),
        }
    }
    Err("import-failed")
}

/// A single path component that every file system and the scanner accept.
fn safe_name(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut name = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    name = name.trim_matches(|c: char| c == '.' || c == ' ').to_owned();
    while name.contains("..") {
        name = name.replace("..", ".");
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        name.insert(0, '_');
    }
    if name.len() > MAX_NAME_BYTES {
        let mut end = MAX_NAME_BYTES;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
        name = name.trim_end_matches([' ', '.']).to_owned();
    }
    if name.is_empty() {
        "plugin-item".into()
    } else {
        name
    }
}

fn xml(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\'' => "&apos;".to_owned(),
            c => c.to_string(),
        })
        .collect()
}

fn comic_info(detail: &Value, chapter_title: &str, pages: usize) -> String {
    let list = |key: &str| {
        detail[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let manga = match detail["direction"].as_str() {
        Some("right-to-left" | "rightToLeft") => "YesAndRightToLeft",
        _ => "Unknown",
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ComicInfo>\n  <Title>{}</Title>\n  <Series>{}</Series>\n  <Writer>{}</Writer>\n  <Summary>{}</Summary>\n  <Tags>{}</Tags>\n  <PageCount>{pages}</PageCount>\n  <Manga>{manga}</Manga>\n</ComicInfo>\n",
        xml(chapter_title),
        xml(detail["item"]["title"].as_str().unwrap_or_default()),
        xml(&list("authors")),
        xml(detail["summary"].as_str().unwrap_or_default()),
        xml(&list("tags")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names_stay_one_component() {
        for (raw, want) in [
            ("../a/b: <x>", "a b x"),
            ("  ..hidden.. ", "hidden"),
            ("CON", "_CON"),
            ("com1.txt", "_com1.txt"),
            ("", "plugin-item"),
            ("a\u{0}b", "a b"),
        ] {
            assert_eq!(safe_name(raw), want, "{raw:?}");
        }
        let long = safe_name(&"书".repeat(100));
        assert!(long.len() <= MAX_NAME_BYTES);
    }

    #[test]
    fn comic_info_escapes_text() {
        let detail = json!({"item": {"title": "A & <B>"}, "summary": "\"q\"", "authors": ["x"], "tags": [], "direction": "right-to-left"});
        let info = comic_info(&detail, "第 1 话", 3);
        assert!(info.contains("<Series>A &amp; &lt;B&gt;</Series>"));
        assert!(info.contains("<Summary>&quot;q&quot;</Summary>"));
        assert!(info.contains("<Manga>YesAndRightToLeft</Manga>"));
    }
}
