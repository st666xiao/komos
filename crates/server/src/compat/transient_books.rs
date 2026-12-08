use super::{admin_json, bad_request, catalog, db_error, forbidden, missing};
use crate::{error::ApiError, images, state::AppState};
use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use komga_archive::{InspectOptions, InspectionLimits, NameEncoding, Page, SUPPORTED_EXTENSIONS};
use komga_core::{AppError, AuthUser};
use komga_imaging::{ArchivePage, FileStamp, ImageSource, PageLocator, Priority};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

const CACHE_LIMIT: usize = 256;
const TREE_LIMIT: usize = 10_000;
const IDLE_TTL: Duration = Duration::from_secs(3600);
const ARCHIVE_LIMITS: InspectionLimits = InspectionLimits {
    entries: 1024,
    name_bytes: 256 * 1024,
    expanded_bytes: 512 * 1024 * 1024,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/transient-books", post(scan))
        .route("/api/v1/transient-books/{id}/analyze", post(analyze))
        .route("/api/v1/transient-books/{id}/pages/{number}", get(page))
}

#[derive(Clone, Default)]
pub(crate) struct Cache(Arc<Mutex<HashMap<String, CachedBook>>>);

struct CachedBook {
    book: Book,
    last_access: Instant,
}

#[derive(Clone)]
struct Book {
    name: String,
    path: PathBuf,
    stamp: FileStamp,
    media: Option<Arc<Media>>,
}

struct Media {
    status: &'static str,
    media_type: &'static str,
    pages: Vec<Page>,
    files: Vec<String>,
    comment: String,
    number: Option<f64>,
    series_id: Option<String>,
    analyzed_at: DateTime<Utc>,
}

impl Cache {
    fn insert(&self, books: Vec<(String, Book)>) {
        let now = Instant::now();
        let mut entries = self.0.lock().expect("transient cache");
        entries.retain(|_, entry| now.duration_since(entry.last_access) < IDLE_TTL);
        let evict = (books.len() + entries.len()).saturating_sub(CACHE_LIMIT);
        if evict > 0 {
            let mut oldest: Vec<_> = entries
                .iter()
                .map(|(id, item)| (item.last_access, id.clone()))
                .collect();
            oldest.sort_unstable();
            for (_, id) in oldest.into_iter().take(evict) {
                entries.remove(&id);
            }
        }
        entries.extend(books.into_iter().map(|(id, book)| {
            (
                id,
                CachedBook {
                    book,
                    last_access: now,
                },
            )
        }));
    }

    fn get(&self, id: &str) -> Result<Book, ApiError> {
        let now = Instant::now();
        let mut entries = self.0.lock().expect("transient cache");
        entries.retain(|_, entry| now.duration_since(entry.last_access) < IDLE_TTL);
        let item = entries.get_mut(id).ok_or_else(missing)?;
        item.last_access = now;
        Ok(item.book.clone())
    }

    fn update(&self, id: &str, media: Arc<Media>) -> Result<Book, ApiError> {
        let now = Instant::now();
        let mut entries = self.0.lock().expect("transient cache");
        entries.retain(|_, entry| now.duration_since(entry.last_access) < IDLE_TTL);
        let item = entries.get_mut(id).ok_or_else(missing)?;
        item.book.media = Some(media);
        item.last_access = now;
        Ok(item.book.clone())
    }
}

#[derive(Deserialize)]
struct ScanRequest {
    path: PathBuf,
}

async fn scan(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    body: Result<Json<ScanRequest>, JsonRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let Json(request) = admin_json(body)?;
    let roots: Vec<String> = sqlx::query_scalar("SELECT root FROM library")
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let books = blocking(&state, move || discover(&request.path, &roots)).await?;
    let books: Vec<_> = books
        .into_iter()
        .map(|book| (state.tsid.next_id(), book))
        .collect();
    let response = books.iter().map(|(id, book)| dto(id, book)).collect();
    state.transient_books.insert(books);
    Ok(Json(response))
}

fn discover(submitted: &FsPath, roots: &[String]) -> Result<Vec<Book>, ApiError> {
    if !submitted.is_absolute() {
        return Err(bad_request("ERR_1016"));
    }
    let root = submitted
        .canonicalize()
        .map_err(|_| bad_request("ERR_1016"))?;
    if super::file_import::path_in_library(submitted, &root, roots) {
        return Err(bad_request("ERR_1017"));
    }
    let libraries: Vec<_> = roots
        .iter()
        .filter_map(|path| fs::canonicalize(path).ok())
        .collect();
    let is_hidden = |path: &FsPath| {
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
    };
    let mut books = Vec::new();
    let mut visited = 0;
    let mut directories = vec![root.clone()];
    while let Some(dir) = directories.pop() {
        if is_hidden(&dir) || libraries.iter().any(|library| dir.starts_with(library)) {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if dir == root => return Err(bad_request("ERR_1016")),
            Err(_) => continue,
        };
        for entry in entries {
            visited += 1;
            if visited > TREE_LIMIT {
                return Err(bad_request("Preview folder exceeds the scan limit"));
            }
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if is_hidden(&path) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                directories.push(path);
                continue;
            }
            if !kind.is_file() || !supported(&path) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let Ok(stamp) = FileStamp::observed(&metadata) else {
                continue;
            };
            let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
                continue;
            };
            if books.len() >= CACHE_LIMIT {
                return Err(bad_request("Preview folder contains too many books"));
            }
            let display_path = submitted.join(path.strip_prefix(&root).expect("descendant"));
            books.push(Book {
                name: name.into(),
                path: display_path,
                stamp,
                media: None,
            });
        }
    }
    books.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(books)
}

fn supported(path: &FsPath) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
}

async fn analyze(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let book = state.transient_books.get(&id)?;
    let result = blocking(&state, move || {
        verify(&book)?;
        let result = komga_archive::inspect_with_limits(
            &book.path,
            InspectOptions {
                dimensions: true,
                ..InspectOptions::default()
            },
            Some(ARCHIVE_LIMITS),
        )
        .map_err(|error| match error.kind() {
            io::ErrorKind::FileTooLarge => bad_request("Archive exceeds preview limits"),
            io::ErrorKind::NotFound => missing(),
            _ => bad_request("Could not analyze transient book"),
        })?;
        verify(&book)?;
        Ok(result)
    })
    .await?;
    let (number, titles) = result
        .comic_info
        .as_deref()
        .map(komga_metadata::preview_comic_info)
        .unwrap_or_default();
    let series_id = if titles.is_empty() {
        None
    } else {
        catalog::scoped(&user)
            .push(
                " SELECT s.id FROM series s JOIN series_scope allowed ON allowed.id=s.id
                 JOIN series_metadata m ON m.series_id=s.id JOIN json_each(",
            )
            .push_bind(json!(titles).to_string())
            .push(
                ") title ON title.value=m.title COLLATE KOMGA_MATCH
                    OR instr(lower(m.title),lower(title.value))>0
                 WHERE s.deleted_at IS NULL
                 ORDER BY (title.value=m.title COLLATE KOMGA_MATCH) DESC,m.title_sort COLLATE KOMGA_SORT,s.id
                 LIMIT 1",
            )
            .build_query_scalar()
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(db_error)?
    };
    let media = Arc::new(Media {
        status: result.status.as_str(),
        media_type: result.media_type.unwrap_or_default(),
        pages: result.pages,
        files: result
            .other_entries
            .into_iter()
            .map(|entry| entry.name)
            .collect(),
        comment: result.comment.unwrap_or_default(),
        number,
        series_id,
        analyzed_at: DateTime::<Utc>::from(SystemTime::now()),
    });
    let updated = state.transient_books.update(&id, media)?;
    Ok(Json(dto(&id, &updated)))
}

fn verify(book: &Book) -> Result<(), ApiError> {
    let metadata = fs::symlink_metadata(&book.path).map_err(|_| missing())?;
    if FileStamp::observed(&metadata).ok() != Some(book.stamp) {
        return Err(missing());
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    state: &AppState,
    run: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let permit = state
        .heavy_gate
        .semaphore()
        .clone()
        .acquire_owned()
        .await
        .map_err(|error| AppError::Internal(error.to_string()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        run()
    })
    .await
    .map_err(|error| AppError::Internal(error.to_string()))?
}

async fn page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(String, i32)>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    if !user.is_admin() {
        return Err(forbidden().into());
    }
    let book = state.transient_books.get(&id)?;
    let media = book
        .media
        .filter(|media| media.status == "READY")
        .ok_or_else(missing)?;
    let last_modified = media.analyzed_at.format("%a, %d %b %Y %H:%M:%S GMT");
    let fresh = !headers.contains_key(header::IF_NONE_MATCH)
        && headers
            .get(header::IF_MODIFIED_SINCE)
            .and_then(|header| header.to_str().ok())
            .and_then(|header| {
                NaiveDateTime::parse_from_str(header, "%a, %d %b %Y %H:%M:%S GMT").ok()
            })
            .is_some_and(|date| date.and_utc().timestamp() >= media.analyzed_at.timestamp());
    let mut response = if fresh {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let index = usize::try_from(i64::from(number) - 1).ok();
        let page = index
            .and_then(|index| media.pages.get(index))
            .ok_or_else(|| bad_request("Page number does not exist"))?;
        let image = ImageSource::cbz(
            book.path,
            book.stamp,
            ArchivePage {
                book_id: id,
                fingerprint: String::new(),
                locator: PageLocator::Indexed {
                    index: page.index,
                    raw_name: page.raw_name.clone(),
                },
                size: page.size,
                encoding: NameEncoding::default(),
                revision: 0,
            },
            page.image.media_type.into(),
        );
        images::serve(&state, image, None, Priority::ReadingPage, None, &headers).await?
    };
    response.headers_mut().insert(
        header::LAST_MODIFIED,
        HeaderValue::from_str(&last_modified.to_string()).expect("valid HTTP date"),
    );
    Ok(response)
}

fn dto(id: &str, book: &Book) -> Value {
    let media = book.media.as_deref();
    let pages: Vec<_> = media.into_iter().flat_map(|media| &media.pages).enumerate()
        .map(|(index, page)| json!({
            "number": index + 1, "fileName": page.name, "mediaType": page.image.media_type,
            "width": page.width, "height": page.height, "sizeBytes": page.size, "size": readable_size(page.size),
        })).collect();
    let modified =
        DateTime::from_timestamp_millis(book.stamp.modified_ms).expect("file timestamps");
    json!({
        "id": id, "name": book.name, "url": book.path,
        "fileLastModified": modified.to_rfc3339_opts(SecondsFormat::Millis,true),
        "sizeBytes": book.stamp.size, "size": readable_size(book.stamp.size),
        "status": media.map_or("UNKNOWN", |media| media.status),
        "mediaType": media.map_or("", |media| media.media_type), "pages": pages,
        "files": media.map_or(&[] as &[String], |media| &media.files),
        "comment": media.map_or("", |media| &media.comment),
        "number": media.and_then(|media| media.number),
        "seriesId": media.and_then(|media| media.series_id.as_deref()),
    })
}

fn readable_size(size: u64) -> String {
    let (divisor, unit) = [
        (1 << 60, "EiB"),
        (1 << 50, "PiB"),
        (1 << 40, "TiB"),
        (1 << 30, "GiB"),
        (1 << 20, "MiB"),
        (1 << 10, "KiB"),
    ]
    .into_iter()
    .find(|(divisor, _)| size >= *divisor)
    .unwrap_or((1, "B"));
    let display = if divisor == 1 {
        size.to_string()
    } else {
        format!("{:.1}", size as f64 / divisor as f64)
    };
    let (whole, fraction) = display.split_once('.').unwrap_or((&display, "0"));
    let mut formatted = String::new();
    for (index, digit) in whole.bytes().enumerate() {
        if index != 0 && (whole.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(char::from(digit));
    }
    if fraction != "0" {
        formatted.push('.');
        formatted.push_str(fraction);
    }
    format!("{formatted} {unit}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn transient_sizes_match_binary_byte_units() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1,023 B"),
            (1024, "1 KiB"),
            (1235, "1.2 KiB"),
            (1_000_000, "976.6 KiB"),
            (1_048_576, "1 MiB"),
        ] {
            assert_eq!(super::readable_size(bytes), expected);
        }
    }
}
