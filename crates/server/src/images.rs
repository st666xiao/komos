use crate::auth::CurrentUser;
use crate::compat::catalog::{self, Kind};
use crate::error::ApiError;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use komga_archive::pdf;
use komga_core::AppError;
use komga_imaging::{
    ArchivePage, FileStamp, Format, ImageError, ImageSource, PageLocator, Priority,
};
use komga_scanner::CoverSource;
use serde::Deserialize;
use sqlx::FromRow;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::io::ReaderStream;

pub(crate) const COVER_WIDTH: u32 = 480;
pub(crate) const PAGE_THUMBNAIL_WIDTH: u32 = 300;

#[derive(Clone, Debug)]
pub(crate) enum PosterTrack {
    Book {
        id: String,
        archive_revision: Option<i64>,
    },
    Series {
        id: String,
    },
}

pub(crate) async fn record_poster_stddev(state: &AppState, track: &PosterTrack, stddev: f64) {
    let status = if stddev < state.config.poster.blank_luma_stddev_threshold {
        "BLANK"
    } else {
        "OK"
    };
    let result = match track {
        PosterTrack::Book {
            id,
            archive_revision,
        } => {
            sqlx::query(
                "UPDATE book SET poster_status=?,poster_luma_stddev=?,poster_error=NULL,
                 poster_checked_revision=COALESCE(?,archive_revision) WHERE id=?",
            )
            .bind(status)
            .bind(stddev)
            .bind(*archive_revision)
            .bind(id)
            .execute(&state.pools.writer)
            .await
        }
        PosterTrack::Series { id } => {
            sqlx::query(
                "UPDATE series SET poster_status=?,poster_luma_stddev=?,poster_error=NULL WHERE id=?",
            )
            .bind(status)
            .bind(stddev)
            .bind(id)
            .execute(&state.pools.writer)
            .await
        }
    };
    if let Err(error) = result {
        tracing::warn!(%error, ?track, "failed to record poster luma status");
    }
}

pub(crate) async fn record_poster_failure(state: &AppState, track: &PosterTrack, message: &str) {
    let truncated: String = message.chars().take(500).collect();
    let result = match track {
        PosterTrack::Book {
            id,
            archive_revision,
        } => {
            sqlx::query(
                "UPDATE book SET poster_status='FAILED',poster_luma_stddev=NULL,poster_error=?,
                 poster_checked_revision=COALESCE(?,archive_revision) WHERE id=?",
            )
            .bind(&truncated)
            .bind(*archive_revision)
            .bind(id)
            .execute(&state.pools.writer)
            .await
        }
        PosterTrack::Series { id } => {
            sqlx::query(
                "UPDATE series SET poster_status='FAILED',poster_luma_stddev=NULL,poster_error=? WHERE id=?",
            )
            .bind(&truncated)
            .bind(id)
            .execute(&state.pools.writer)
            .await
        }
    };
    if let Err(error) = result {
        tracing::warn!(%error, ?track, "failed to record poster failure status");
    }
}

pub(crate) async fn reset_poster_status(
    db: &mut sqlx::SqliteConnection,
    owner_kind: &str,
    owner_id: &str,
) -> Result<(), ApiError> {
    let sql = match owner_kind {
        "book" => {
            "UPDATE book SET poster_status=NULL,poster_luma_stddev=NULL,poster_error=NULL,poster_checked_revision=NULL WHERE id=?"
        }
        "series" => {
            "UPDATE series SET poster_status=NULL,poster_luma_stddev=NULL,poster_error=NULL WHERE id=?"
        }
        _ => return Ok(()),
    };
    sqlx::query(sql)
        .bind(owner_id)
        .execute(db)
        .await
        .map_err(|error| AppError::Database(error.to_string()))?;
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct ImageQuery {
    w: Option<u32>,
    v: Option<String>,
}

type RouteResult<T> = Result<T, ImageRouteError>;

pub(crate) enum ImageRouteError {
    Api(ApiError),
    Image(ImageError),
}

impl From<ApiError> for ImageRouteError {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl From<ImageError> for ImageRouteError {
    fn from(error: ImageError) -> Self {
        Self::Image(error)
    }
}

impl IntoResponse for ImageRouteError {
    fn into_response(self) -> Response {
        let mut response = match self {
            Self::Api(error) => error.into_response(),
            Self::Image(error) => match error {
                ImageError::Changed => StatusCode::NOT_FOUND.into_response(),
                ImageError::Width => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
                ImageError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                ImageError::Busy => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::RETRY_AFTER, "1")],
                )
                    .into_response(),
                ImageError::Render(_) => {
                    tracing::warn!(%error, "could not derive image");
                    StatusCode::UNPROCESSABLE_ENTITY.into_response()
                }
                _ => {
                    tracing::warn!(%error, "image unavailable");
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                }
            },
        };
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}

pub(crate) async fn page(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((book, page)): Path<(String, u32)>,
    Query(query): Query<ImageQuery>,
    headers: HeaderMap,
) -> RouteResult<Response> {
    current.require_admin()?;
    catalog::require(&state, &current.user, Kind::Book, &book).await?;
    let picture = book_page(&state, &book, page).await?;
    serve(
        &state,
        picture,
        query.w,
        Priority::ReadingPage,
        query.v,
        &headers,
    )
    .await
}

pub(crate) async fn page_thumbnail(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((book, page)): Path<(String, u32)>,
    Query(query): Query<ImageQuery>,
    headers: HeaderMap,
) -> RouteResult<Response> {
    current.require_admin()?;
    catalog::require(&state, &current.user, Kind::Book, &book).await?;
    let picture = book_page(&state, &book, page).await?;
    serve(
        &state,
        picture,
        Some(PAGE_THUMBNAIL_WIDTH),
        Priority::PageThumbnail,
        query.v,
        &headers,
    )
    .await
}

pub(crate) async fn thumbnail_width(
    state: &AppState,
    source: &ImageSource,
) -> Result<u32, ApiError> {
    let size: Option<String> =
        sqlx::query_scalar("SELECT value FROM server_setting WHERE key='THUMBNAIL_SIZE'")
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(database_error)?;
    Ok(match size.as_deref() {
        Some("DEFAULT") => 300,
        Some("MEDIUM") => 600,
        Some("LARGE") => 900,
        Some("XLARGE") => 1200,
        _ if source.is_pdf() => PAGE_THUMBNAIL_WIDTH,
        _ => COVER_WIDTH,
    })
}

pub(crate) async fn book_thumbnail(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(book): Path<String>,
    Query(query): Query<ImageQuery>,
    headers: HeaderMap,
) -> RouteResult<Response> {
    current.require_admin()?;
    catalog::require(&state, &current.user, Kind::Book, &book).await?;
    let cover = state
        .scanner
        .book_cover(&book)
        .await
        .map_err(database_error)?;
    let picture = cover_source(&state, cover).await?;
    let width = thumbnail_width(&state, &picture).await?;
    serve_tracked(
        &state,
        picture,
        Some(width),
        Priority::Cover,
        query.v,
        &headers,
        Some(PosterTrack::Book {
            id: book,
            archive_revision: None,
        }),
    )
    .await
}

pub(crate) async fn series_thumbnail(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(series): Path<String>,
    Query(query): Query<ImageQuery>,
    headers: HeaderMap,
) -> RouteResult<Response> {
    current.require_admin()?;
    catalog::require(&state, &current.user, Kind::Series, &series).await?;
    let cover = state
        .scanner
        .series_cover(&series, Some(&current.user.id))
        .await
        .map_err(database_error)?;
    let track = match &cover {
        Some(CoverSource::Page { book_id, .. }) | Some(CoverSource::Epub { book_id }) => {
            Some(PosterTrack::Book {
                id: book_id.clone(),
                archive_revision: None,
            })
        }
        Some(CoverSource::Sidecar(_)) => Some(PosterTrack::Series { id: series }),
        None => None,
    };
    let picture = cover_source(&state, cover).await?;
    let width = thumbnail_width(&state, &picture).await?;
    serve_tracked(
        &state,
        picture,
        Some(width),
        Priority::Cover,
        query.v,
        &headers,
        track,
    )
    .await
}

pub(crate) async fn cover_source(
    state: &AppState,
    cover: Option<CoverSource>,
) -> RouteResult<ImageSource> {
    match cover.ok_or(ImageError::Changed)? {
        CoverSource::Page {
            book_id,
            page_number,
        } => book_page(state, &book_id, page_number).await,
        CoverSource::Epub { book_id } => epub_cover(state, &book_id).await,
        CoverSource::Sidecar(path) => {
            let metadata = tokio::fs::symlink_metadata(&path)
                .await
                .map_err(ImageError::from)?;
            let stamp = FileStamp::observed(&metadata)?;
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            Ok(ImageSource::sidecar(path, stamp, mime.to_string()))
        }
    }
}

#[derive(FromRow)]
struct PageRow {
    path: String,
    file_size: i64,
    file_last_modified: String,
    file_hash: String,
    archive_revision: i64,
    archive_name_encoding: String,
    archive_entry_index: Option<i64>,
    archive_raw_name: Option<Vec<u8>>,
    file_name: String,
    entry_size: Option<i64>,
    media_type: String,
    book_media_type: String,
}

pub(crate) async fn regenerate_book_thumbnail(
    state: &AppState,
    book_id: &str,
    for_bigger_result_only: bool,
) -> anyhow::Result<()> {
    let picture = match epub_cover(state, book_id).await {
        Err(ImageRouteError::Image(ImageError::Changed)) => book_page(state, book_id, 1).await,
        other => other,
    };
    let picture = match picture {
        Ok(picture) => picture,
        Err(ImageRouteError::Image(ImageError::Changed)) => return Ok(()),
        Err(ImageRouteError::Image(error)) => return Err(error.into()),
        Err(ImageRouteError::Api(error)) => return Err(error.0.into()),
    };
    let archive_revision = picture.archive_revision();
    let original_width: Option<i64> = sqlx::query_scalar(
        "SELECT width FROM book_page WHERE book_id=? AND page_number=1 AND width IS NOT NULL",
    )
    .bind(book_id)
    .fetch_optional(&state.pools.reader)
    .await?;
    let original_width = if picture.is_pdf() || picture.is_epub_resource() {
        // Stored PDF widths are points. Rendered pages already exceed the cover size.
        None
    } else {
        original_width.and_then(|value| u32::try_from(value).ok())
    };
    let revision: Option<String> = sqlx::query_scalar(
        "SELECT revision FROM catalog_thumbnail_choice WHERE owner_kind='book' AND owner_id=?",
    )
    .bind(book_id)
    .fetch_optional(&state.pools.reader)
    .await?;
    let width = thumbnail_width(state, &picture)
        .await
        .map_err(|error| error.0)?;
    let track = PosterTrack::Book {
        id: book_id.to_owned(),
        archive_revision,
    };
    let (regenerated, stddev) = match state
        .imaging
        .regenerate_cover_tracked(
            picture.with_cover_revision(revision),
            width,
            for_bigger_result_only,
            original_width,
        )
        .await
    {
        Ok(outcome) => outcome,
        Err(error @ (ImageError::Render(_) | ImageError::TooLarge)) => {
            record_poster_failure(state, &track, &error.to_string()).await;
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(stddev) = stddev {
        record_poster_stddev(state, &track, stddev).await;
    }
    if regenerated {
        let mut db = state.pools.reader.acquire().await?;
        if let Some(event) =
            komga_scanner::generated_thumbnail_event(&mut db, book_id, archive_revision).await?
        {
            state.events.publish(event);
        }
    }
    Ok(())
}

async fn epub_cover(state: &AppState, book: &str) -> RouteResult<ImageSource> {
    let row: PageRow = sqlx::query_as(
        "SELECT b.path,b.file_size,b.file_last_modified,
                CASE WHEN b.file_fingerprint<>'' THEN b.file_fingerprint ELSE b.file_hash END AS file_hash,
                b.archive_revision,l.archive_name_encoding,
                null AS archive_entry_index,null AS archive_raw_name,
                r.file_name,r.file_size AS entry_size,r.media_type,m.media_type AS book_media_type
         FROM book b JOIN library l ON l.id=b.library_id JOIN series s ON s.id=b.series_id
         JOIN media m ON m.book_id=b.id JOIN epub_extension e ON e.book_id=b.id
         JOIN epub_resource r ON r.book_id=b.id AND r.file_name=e.cover_name
         WHERE b.id=? AND b.deleted_at IS NULL AND s.deleted_at IS NULL
           AND l.unavailable_at IS NULL AND m.status='READY' ORDER BY r.ordinal LIMIT 1",
    ).bind(book).fetch_optional(&state.pools.reader).await.map_err(database_error)?
        .ok_or(ImageError::Changed)?;
    row.image_source(book, 1)
}

pub(crate) async fn book_page(state: &AppState, book: &str, page: u32) -> RouteResult<ImageSource> {
    let row: PageRow = sqlx::query_as(
        "SELECT b.path,b.file_size,b.file_last_modified,
                CASE WHEN b.file_fingerprint<>'' THEN b.file_fingerprint ELSE b.file_hash END AS file_hash,
                b.archive_revision,l.archive_name_encoding,
                p.archive_entry_index,p.archive_raw_name,p.file_name,p.file_size AS entry_size,p.media_type,m.media_type AS book_media_type
         FROM book_page p JOIN book b ON b.id=p.book_id JOIN series s ON s.id=b.series_id
         JOIN library l ON l.id=b.library_id JOIN media m ON m.book_id=b.id
         WHERE b.id=? AND p.page_number=? AND b.deleted_at IS NULL AND s.deleted_at IS NULL
           AND l.unavailable_at IS NULL AND m.status='READY'
           AND (m.media_type='application/pdf' OR (m.media_type IN ('application/epub+zip', 'application/zip', 'application/x-rar-compressed', 'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5') AND p.file_size IS NOT NULL))",
    )
    .bind(book)
    .bind(i64::from(page))
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(database_error)?
    .ok_or(ImageError::Changed)?;
    row.image_source(book, page)
}

impl PageRow {
    fn image_source(self, book: &str, page: u32) -> RouteResult<ImageSource> {
        let row = self;
        let stamp = FileStamp {
            size: row.file_size.try_into().map_err(|_| ImageError::Changed)?,
            modified_ms: chrono::DateTime::parse_from_rfc3339(&row.file_last_modified)
                .map_err(|_| ImageError::Changed)?
                .timestamp_millis(),
        };
        let is_pdf = row.book_media_type == pdf::MIME;
        let epub = row.book_media_type == komga_archive::epub::MIME;
        let locator = ArchivePage {
            book_id: book.to_owned(),
            fingerprint: row.file_hash,
            locator: match (is_pdf, row.archive_entry_index, row.archive_raw_name) {
                (false, _, _) if epub => PageLocator::EpubResource(row.file_name),
                (true, _, _) => PageLocator::Pdf { number: page },
                (false, Some(index), Some(raw_name)) => PageLocator::Indexed {
                    index: index.try_into().map_err(|_| ImageError::Changed)?,
                    raw_name,
                },
                (false, None, None) => PageLocator::LegacyName(row.file_name),
                _ => return Err(ImageError::Changed.into()),
            },
            size: row
                .entry_size
                .unwrap_or_default()
                .try_into()
                .map_err(|_| ImageError::Changed)?,
            encoding: row
                .archive_name_encoding
                .parse()
                .map_err(|_| ImageError::Changed)?,
            revision: row.archive_revision,
        };
        Ok(ImageSource::cbz(
            row.path.into(),
            stamp,
            locator,
            if is_pdf {
                pdf::IMAGE_MIME.to_owned()
            } else {
                row.media_type
            },
        ))
    }
}

struct ServeOptions {
    width: Option<u32>,
    priority: Priority,
    version: Option<String>,
    format: Format,
    track: Option<PosterTrack>,
}

pub(crate) async fn serve(
    state: &AppState,
    picture: ImageSource,
    width: Option<u32>,
    priority: Priority,
    version: Option<String>,
    headers: &HeaderMap,
) -> RouteResult<Response> {
    serve_format_tracked(
        state,
        picture,
        headers,
        ServeOptions {
            width,
            priority,
            version,
            format: Format::Jpeg,
            track: None,
        },
    )
    .await
}

pub(crate) async fn serve_tracked(
    state: &AppState,
    picture: ImageSource,
    width: Option<u32>,
    priority: Priority,
    version: Option<String>,
    headers: &HeaderMap,
    track: Option<PosterTrack>,
) -> RouteResult<Response> {
    serve_format_tracked(
        state,
        picture,
        headers,
        ServeOptions {
            width,
            priority,
            version,
            format: Format::Jpeg,
            track,
        },
    )
    .await
}

pub(crate) async fn serve_png(
    state: &AppState,
    picture: ImageSource,
    headers: &HeaderMap,
) -> RouteResult<Response> {
    let width = (!picture.is_pdf()).then_some(2048);
    serve_format_tracked(
        state,
        picture,
        headers,
        ServeOptions {
            width,
            priority: Priority::ReadingPage,
            version: None,
            format: Format::Png,
            track: None,
        },
    )
    .await
}

async fn serve_format_tracked(
    state: &AppState,
    picture: ImageSource,
    headers: &HeaderMap,
    opts: ServeOptions,
) -> RouteResult<Response> {
    let ServeOptions {
        width,
        priority,
        version,
        format,
        track,
    } = opts;
    if width.is_some_and(|width| !(1..=2048).contains(&width)) {
        return Err(ImageError::Width.into());
    }
    picture.verify().await?;
    let key = picture.key_as(width, format);
    if version.as_ref().is_some_and(|version| *version != key) {
        return Err(ImageError::Changed.into());
    }
    let etag = format!("\"{key}\"");
    let (mut response, content) = if etag_matches(headers, &etag) {
        (StatusCode::NOT_MODIFIED.into_response(), None)
    } else if let Some(width) = width {
        let (bytes, stddev) = match state
            .imaging
            .derived_as_tracked(picture, width, priority, format)
            .await
        {
            Ok(outcome) => outcome,
            Err(error @ (ImageError::Render(_) | ImageError::TooLarge)) => {
                if let Some(track) = &track {
                    record_poster_failure(state, track, &error.to_string()).await;
                }
                return Err(error.into());
            }
            Err(error) => return Err(error.into()),
        };
        if let (Some(track), Some(stddev)) = (&track, stddev) {
            record_poster_stddev(state, track, stddev).await;
        }
        let size = bytes.len() as u64;
        (
            Response::new(Body::from(bytes)),
            Some((
                match format {
                    Format::Jpeg => "image/jpeg",
                    Format::Png => "image/png",
                }
                .to_owned(),
                size,
            )),
        )
    } else if picture.is_pdf() {
        if format == Format::Png {
            let bytes = state.imaging.pdf_png(picture).await?;
            let size = bytes.len() as u64;
            (
                Response::new(Body::from(bytes)),
                Some(("image/png".to_owned(), size)),
            )
        } else {
            let file = state.imaging.pdf_page(picture, false).await?;
            let size = file.metadata().await.map_err(ImageError::from)?.len();
            let body = Body::from_stream(ReaderStream::new(file));
            (
                Response::new(body),
                Some((pdf::IMAGE_MIME.to_owned(), size)),
            )
        }
    } else {
        let content = (picture.content_type().to_owned(), picture.size());
        let stream = state.imaging.raw(picture).await?;
        (
            Response::new(Body::from_stream(ReceiverStream::new(stream))),
            Some(content),
        )
    };
    let out = response.headers_mut();
    if let Some((content_type, size)) = content {
        let media_type = HeaderValue::from_str(&content_type).map_err(|_| ImageError::Changed)?;
        out.insert(header::CONTENT_TYPE, media_type);
        out.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        out.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
    }
    out.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("hex digest ETag"),
    );
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if version.is_some() {
            "private, max-age=31536000, immutable"
        } else {
            "private, no-cache"
        }),
    );
    out.insert(
        header::VARY,
        HeaderValue::from_static("Authorization, Cookie, X-API-Key"),
    );
    Ok(response)
}

pub(crate) fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
        value.to_str().is_ok_and(|tags| {
            tags.split(',').any(|tag| {
                let tag = tag.trim();
                tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag
            })
        })
    })
}

fn database_error(error: sqlx::Error) -> ApiError {
    AppError::Database(error.to_string()).into()
}
