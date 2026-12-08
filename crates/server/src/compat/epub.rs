use super::{catalog, db_error, missing};
use crate::{error::ApiError, state::AppState};
use axum::{
    Router,
    extract::{Extension as User, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use komga_archive::epub::{self, Extension, Navigation};
use komga_core::AuthUser;
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt::Write;
use std::time::SystemTime;

const POSITION_LIST: &str = "application/vnd.readium.position-list+json";
pub(super) const CACHE: HeaderValue =
    HeaderValue::from_static("max-age=0, must-revalidate, private");

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/books/{id}/positions", get(positions))
}

pub(super) async fn load_extension(
    db: &mut sqlx::SqliteConnection,
    id: &str,
) -> Result<Option<Extension>, ApiError> {
    let payload: Option<String> =
        sqlx::query_scalar("SELECT payload FROM epub_extension WHERE book_id=?")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(db_error)?;
    payload
        .map(|json| serde_json::from_str(&json).map_err(super::json_error))
        .transpose()
}

#[derive(Serialize)]
struct Positions {
    total: usize,
    positions: Vec<epub::Locator>,
}

async fn positions(
    State(state): State<AppState>,
    User(user): User<AuthUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    catalog::require(&state, &user, catalog::Kind::Book, &id).await?;
    let mut db = state.pools.reader.acquire().await.map_err(db_error)?;
    let Some((modified, payload)) = sqlx::query_as::<_, (String, String)>(
        "SELECT m.updated_at,e.payload FROM media m JOIN epub_extension e ON e.book_id=m.book_id WHERE m.book_id=?",
    ).bind(&id).fetch_optional(&mut *db).await.map_err(db_error)? else {
        return Err(missing());
    };
    let (mut out, not_modified) = cache_headers(&modified, &headers);
    if not_modified {
        return Ok((StatusCode::NOT_MODIFIED, out).into_response());
    }
    if !super::webpub::accepts(&headers, POSITION_LIST) {
        return Ok(StatusCode::NOT_ACCEPTABLE.into_response());
    }
    let extension: Extension = serde_json::from_str(&payload).map_err(super::json_error)?;
    use md5::{Digest, Md5};
    let body = serde_json::to_vec(&Positions {
        total: extension.positions.len(),
        positions: extension.positions,
    })
    .map_err(super::json_error)?;
    let etag = format!(r#""0{:x}""#, Md5::digest(&body));
    out.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("hex ETag"),
    );
    if crate::images::etag_matches(&headers, &etag) {
        return Ok((StatusCode::NOT_MODIFIED, out).into_response());
    }
    out.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(POSITION_LIST),
    );
    Ok((out, body).into_response())
}

pub(super) fn cache_headers(modified: &str, request: &HeaderMap) -> (HeaderMap, bool) {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, CACHE);
    let mut not_modified = false;
    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(modified)
        && let Some(seconds) = u64::try_from(date.timestamp()).ok()
        && let Some(modified) =
            SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(seconds))
    {
        headers.insert(
            header::LAST_MODIFIED,
            HeaderValue::from_str(&httpdate::fmt_http_date(modified)).expect("HTTP date"),
        );
        not_modified = !request.contains_key(header::IF_NONE_MATCH)
            && request
                .get(header::IF_MODIFIED_SINCE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| httpdate::parse_http_date(value).ok())
                .is_some_and(|value| value >= modified);
    }
    (headers, not_modified)
}

#[derive(Default)]
pub(super) struct Manifest {
    pub order: Vec<Value>,
    pub resources: Vec<Value>,
    pub toc: Vec<Value>,
    pub landmarks: Vec<Value>,
    pub page_list: Vec<Value>,
    pub fixed: Option<bool>,
    pub page_progression_direction: Option<&'static str>,
}

async fn cached_page_progression(
    db: &mut sqlx::SqliteConnection,
    id: &str,
) -> sqlx::Result<Option<&'static str>> {
    let direction = sqlx::query_scalar::<_, Option<String>>(
        "SELECT json_extract(patch_json, '$.reading_direction') FROM book_epub_metadata WHERE book_id=?",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .flatten();
    Ok(match direction.as_deref() {
        Some("RIGHT_TO_LEFT") => Some("rtl"),
        Some("LEFT_TO_RIGHT") => Some("ltr"),
        _ => None,
    })
}

pub(super) async fn manifest_data(
    state: &AppState,
    id: &str,
    base: &str,
) -> Result<Manifest, ApiError> {
    let mut db = state.pools.reader.begin().await.map_err(db_error)?;
    let extension = load_extension(&mut db, id).await?;
    let mut result = Manifest {
        page_progression_direction: cached_page_progression(&mut db, id)
            .await
            .map_err(db_error)?,
        ..Manifest::default()
    };
    let base = format!("{base}/resource/");
    let resources: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT file_name,media_type,spine FROM epub_resource WHERE book_id=? ORDER BY ordinal",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await
    .map_err(db_error)?;
    for (name, media_type, spine) in resources {
        let mut link = json!({"href": format!("{base}{}", encode_path(&name))});
        if !media_type.is_empty() {
            link["type"] = json!(media_type);
        }
        if spine {
            result.order.push(link);
        } else {
            result.resources.push(link);
        }
    }
    if let Some(extension) = extension {
        result.fixed = Some(extension.fixed);
        result.toc = nav_links(&base, extension.toc);
        result.landmarks = nav_links(&base, extension.landmarks);
        result.page_list = nav_links(&base, extension.page_list);
    }
    Ok(result)
}

fn nav_links(base: &str, nodes: Vec<Navigation>) -> Vec<Value> {
    nodes
        .into_iter()
        .map(|node| {
            let mut link = json!({"title": node.title});
            if let Some(href) = node.href {
                let (path, suffix) = href
                    .split_once('#')
                    .map_or((href.as_str(), ""), |(path, fragment)| {
                        (path, &href[href.len() - fragment.len() - 1..])
                    });
                if epub::safe_name(path) {
                    link["href"] = json!(format!("{base}{}{suffix}", encode_path(path)));
                }
            }
            if !node.children.is_empty() {
                link["children"] = json!(nav_links(base, node.children));
            }
            link
        })
        .collect()
}

pub(super) fn encode_path(path: &str) -> String {
    let mut output = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~!$&'()*+,;=@:".contains(&byte) {
            output.push(char::from(byte));
        } else {
            write!(output, "%{byte:02X}").expect("writing URL path");
        }
    }
    output
}

pub(super) fn resource_routes() -> Router<AppState> {
    Router::new().route("/api/v1/books/{id}/resource/{*resource}", get(resource))
}

const CSP: HeaderValue = HeaderValue::from_static("script-src 'none'; object-src 'none';");

#[derive(sqlx::FromRow)]
struct ResourceRow {
    path: String,
    book_size: i64,
    file_last_modified: String,
    archive_revision: i64,
    archive_name_encoding: String,
    media_type: Option<String>,
    updated_at: String,
    file_size: Option<i64>,
    resource_type: Option<String>,
}

pub(super) async fn resource(
    State(state): State<AppState>,
    current: Result<crate::auth::CurrentUser, ApiError>,
    opds: Option<User<super::opds2::Origin>>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, crate::images::ImageRouteError> {
    use super::webpub::{header_value, inline_filename, spool_raw};
    use crate::images::etag_matches;
    use komga_imaging::{ArchivePage, FileStamp, ImageError, ImageSource, PageLocator};
    use md5::Digest;

    if !epub::safe_name(&name) {
        return Err(super::bad_request("Invalid EPUB resource path").into());
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    let font = matches!(
        extension.as_deref(),
        Some("otf" | "woff" | "woff2" | "eot" | "ttf" | "svg")
    );
    if !font || opds.is_some() {
        let user = current
            .as_ref()
            .map_err(|_| komga_core::AppError::Unauthorized("Authentication required".into()))
            .map_err(ApiError)?;
        catalog::require(&state, &user.user, catalog::Kind::Book, &id).await?;
    }
    let row: ResourceRow = sqlx::query_as(
        "SELECT b.path,b.file_size AS book_size,b.file_last_modified,b.archive_revision,
                l.archive_name_encoding,m.media_type,m.updated_at,
                r.file_size,r.media_type AS resource_type
         FROM book b JOIN library l ON l.id=b.library_id JOIN series s ON s.id=b.series_id
         JOIN media m ON m.book_id=b.id
         LEFT JOIN epub_resource r ON r.book_id=b.id AND r.file_name=?
         WHERE b.id=? AND b.deleted_at IS NULL AND l.unavailable_at IS NULL AND s.deleted_at IS NULL
         ORDER BY r.ordinal LIMIT 1",
    )
    .bind(&name)
    .bind(&id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;

    // Upstream fonts are public. A declared HTML resource cannot become public
    // simply by choosing a filename with a font suffix.
    if font
        && !row
            .resource_type
            .as_deref()
            .is_some_and(|mime| public_font(&name, mime))
    {
        if let Ok(user) = &current {
            catalog::require(&state, &user.user, catalog::Kind::Book, &id).await?;
        } else if row.media_type.as_deref() == Some(epub::MIME) && row.file_size.is_some() {
            return Err(ApiError(komga_core::AppError::Unauthorized(
                "Authentication required".into(),
            ))
            .into());
        }
    }
    if row.media_type.as_deref() != Some(epub::MIME) {
        return Err(
            super::bad_request("Book media type is not compatible with requested profile").into(),
        );
    }
    let size = row
        .file_size
        .and_then(|size| u64::try_from(size).ok())
        .ok_or_else(missing)?;
    let mime = row
        .resource_type
        .filter(|value| {
            value
                .split_once('/')
                .is_some_and(|(ty, sub)| !ty.is_empty() && !sub.is_empty())
                && HeaderValue::from_str(value).is_ok()
        })
        .unwrap_or_else(|| "application/octet-stream".into());
    let stamp = FileStamp {
        size: row.book_size.try_into().map_err(|_| ImageError::Changed)?,
        modified_ms: chrono::DateTime::parse_from_rfc3339(&row.file_last_modified)
            .map_err(|_| ImageError::Changed)?
            .timestamp_millis(),
    };
    let source = ImageSource::cbz(
        row.path.into(),
        stamp,
        ArchivePage {
            book_id: id,
            fingerprint: String::new(),
            locator: PageLocator::EpubResource(name.clone()),
            size,
            encoding: row
                .archive_name_encoding
                .parse()
                .map_err(|_| ImageError::Changed)?,
            revision: row.archive_revision,
        },
        mime.clone(),
    );
    source.verify().await?;
    let (mut out, not_modified) = cache_headers(&row.updated_at, &headers);
    out.insert(header::CONTENT_SECURITY_POLICY, CSP);
    if not_modified {
        return Ok((StatusCode::NOT_MODIFIED, out).into_response());
    }
    let (file, size, digest) = spool_raw(&state, &source).await?;
    source.verify().await?;
    let etag = format!("\"0{:x}\"", digest.finalize());
    out.insert(header::ETAG, header_value(&etag)?);
    if etag_matches(&headers, &etag) {
        return Ok((StatusCode::NOT_MODIFIED, out).into_response());
    }
    let filename = name.rsplit('/').next().expect("resource basename");
    out.insert(header::CONTENT_TYPE, header_value(&mime)?);
    out.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    out.insert(
        header::CONTENT_DISPOSITION,
        header_value(&inline_filename(filename))?,
    );
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok((
        out,
        axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(file)),
    )
        .into_response())
}

fn public_font(name: &str, mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    mime.starts_with("font/")
        || matches!(
            mime.as_str(),
            "application/font-woff"
                | "application/x-font-ttf"
                | "application/vnd.ms-opentype"
                | "application/x-font-opentype"
                | "application/vnd.ms-fontobject"
        )
        || (mime == "image/svg+xml" && name.to_ascii_lowercase().ends_with(".svg"))
}

#[cfg(test)]
mod tests {
    use super::cached_page_progression;
    use sqlx::{Connection, SqliteConnection};

    #[tokio::test]
    async fn page_progression_is_read_from_each_book_opf_cache() -> sqlx::Result<()> {
        let mut db = SqliteConnection::connect("sqlite::memory:").await?;
        sqlx::query("CREATE TABLE book_epub_metadata (book_id TEXT PRIMARY KEY, patch_json TEXT)")
            .execute(&mut db)
            .await?;
        for (id, direction) in [
            ("rtl", Some("RIGHT_TO_LEFT")),
            ("ltr", Some("LEFT_TO_RIGHT")),
            ("default", None),
        ] {
            sqlx::query(
                "INSERT INTO book_epub_metadata VALUES (?, json_object('reading_direction', ?))",
            )
            .bind(id)
            .bind(direction)
            .execute(&mut db)
            .await?;
        }
        assert_eq!(cached_page_progression(&mut db, "rtl").await?, Some("rtl"));
        assert_eq!(cached_page_progression(&mut db, "ltr").await?, Some("ltr"));
        assert_eq!(cached_page_progression(&mut db, "default").await?, None);
        assert_eq!(cached_page_progression(&mut db, "legacy").await?, None);
        Ok(())
    }
}
