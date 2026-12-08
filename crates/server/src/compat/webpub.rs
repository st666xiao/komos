use super::{bad_request, catalog, db_error, epub, forbidden, missing, page_source};
use crate::{
    error::ApiError,
    images::{ImageRouteError, etag_matches},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Extension, OriginalUri, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use komga_archive::{epub::MIME as EPUB_MIME, pdf};
use komga_core::{AuthUser, Role};
use komga_imaging::{ImageError, ImageSource};
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    io,
    net::SocketAddr,
    time::{Duration, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

pub(super) const DIVINA: &str = "application/divina+json";
pub(super) const WEBPUB: &str = "application/webpub+json";
const CACHE: HeaderValue = HeaderValue::from_static("max-age=0, must-revalidate, private");

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/books/{id}/manifest", get(manifest))
        .route("/api/v1/books/{id}/manifest/divina", get(manifest))
        .route("/api/v1/books/{id}/manifest/pdf", get(manifest))
        .route("/api/v1/books/{id}/manifest/epub", get(manifest))
        .route("/api/v1/books/{id}/pages/{number}/raw", get(raw_page))
}

pub(super) async fn manifest(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    OriginalUri(uri): OriginalUri,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    opds: Option<Extension<super::opds2::Origin>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let book = catalog::detail(&state, &user, catalog::Kind::Book, &id).await?;
    let kind = book["media"]["mediaType"].as_str().unwrap_or_default();
    let is_pdf = kind == pdf::MIME;
    let is_epub = kind == EPUB_MIME;
    let path = uri.path();
    if (path.ends_with("/manifest/pdf") && !is_pdf)
        || (path.ends_with("/manifest/epub") && !is_epub)
    {
        return Err(bad_request(
            "Book media type is not compatible with requested profile",
        ));
    }
    let pdf_profile = is_pdf && !path.ends_with("/manifest/divina");
    let epub_profile = is_epub && !path.ends_with("/manifest/divina");
    let manifest_type = if opds.is_some() {
        super::opds2::PUBLICATION
    } else if pdf_profile || epub_profile {
        WEBPUB
    } else {
        DIVINA
    };
    if (opds.is_some() || is_epub || path.ends_with("/manifest/epub"))
        && !accepts(&headers, manifest_type)
    {
        return Ok(StatusCode::NOT_ACCEPTABLE.into_response());
    }
    let export = export_type(kind).ok_or_else(missing)?;
    let trusted = peer.is_some_and(|Extension(ConnectInfo(peer))| {
        state
            .config
            .auth
            .trusted_proxies
            .iter()
            .any(|proxy| proxy.contains(&peer.ip()))
    });
    let scheme = uri.scheme_str().unwrap_or("http");
    let scheme = if trusted
        && headers
            .get("x-forwarded-proto")
            .is_some_and(|value| value == "https")
    {
        "https"
    } else {
        scheme
    };
    let host = uri
        .authority()
        .cloned()
        .or_else(|| {
            let forwarded = trusted.then(|| headers.get("x-forwarded-host")).flatten();
            forwarded
                .or_else(|| headers.get(header::HOST))?
                .to_str()
                .ok()?
                .parse()
                .ok()
        })
        .map(|host: axum::http::uri::Authority| format!("{scheme}://{host}"))
        .unwrap_or_default();
    let base = format!("{host}/api/v1/books/{id}");
    let (language, direction): (String, Option<String>) = sqlx::query_as(
        "SELECT coalesce(sm.language,''),sm.reading_direction FROM book b
         LEFT JOIN series_metadata sm ON sm.series_id=b.series_id WHERE b.id=?",
    )
    .bind(&id)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let opds = opds.map(|Extension(origin)| origin);
    let base = opds
        .as_ref()
        .map_or(base, |origin| super::opds2::manifest_base(origin, &id));
    let parts = opds
        .as_ref()
        .map(|origin| super::opds2::publication_parts(origin, &book, &base));
    let (mut metadata, opds_links, opds_thumbnail) = match parts {
        Some((metadata, links, thumbnail)) => (metadata, Some(links), Some(thumbnail)),
        None => (publication_metadata(&book), None, None),
    };
    metadata["conformsTo"] = json!(if epub_profile {
        "https://readium.org/webpub-manifest/profiles/epub"
    } else if pdf_profile {
        "https://readium.org/webpub-manifest/profiles/pdf"
    } else {
        "https://readium.org/webpub-manifest/profiles/divina"
    });
    if !language.is_empty() {
        metadata["language"] = json!(language);
    }
    if let Some(direction) = match direction.as_deref() {
        Some("LEFT_TO_RIGHT") => Some("ltr"),
        Some("RIGHT_TO_LEFT") => Some("rtl"),
        Some("VERTICAL" | "WEBTOON") => Some("ttb"),
        _ => None,
    } {
        metadata["readingProgression"] = json!(direction);
    }
    let mut epub = if epub_profile {
        epub::manifest_data(&state, &id, &base).await?
    } else {
        epub::Manifest::default()
    };
    if let Some(fixed) = epub.fixed {
        metadata["rendition"] = json!({"layout": if fixed { "fixed" } else { "reflowable" }});
    }
    if opds.is_none()
        && !epub.fixed.unwrap_or(false)
        && let Some(direction) = epub.page_progression_direction
    {
        metadata["pageProgressionDirection"] = json!(direction);
    }
    let order: Vec<Value> = if epub_profile {
        std::mem::take(&mut epub.order)
    } else if pdf_profile {
        let count = book["media"]["pagesCount"].as_i64().unwrap_or_default();
        (1..=count)
            .map(|n| page_link(&format!("{base}/pages/{n}/raw"), pdf::MIME, None, None))
            .collect()
    } else {
        let pages: Vec<(i64, String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT page_number,media_type,width,height FROM book_page WHERE book_id=? ORDER BY page_number",
    ).bind(&id).fetch_all(&state.pools.reader).await.map_err(db_error)?;
        pages
            .into_iter()
            .map(|(n, media_type, width, height)| {
                let href = format!("{base}/pages/{n}?contentNegotiation=false");
                if is_pdf {
                    let scaled = width
                        .zip(height)
                        .and_then(|(w, h)| pdf::scaled_dimensions(w, h));
                    return page_link(
                        &href,
                        pdf::IMAGE_MIME,
                        scaled.map(|d| d.0),
                        scaled.map(|d| d.1),
                    );
                }
                let mut link = page_link(&href, &media_type, width, height);
                if matches!(
                    media_type.as_str(),
                    "image/webp" | "image/bmp" | "image/tiff" | "image/avif" | "image/heic"
                ) {
                    link["alternate"] = json!([page_link(
                        &format!("{href}&convert=jpeg"),
                        "image/jpeg",
                        width,
                        height
                    )]);
                }
                link
            })
            .collect()
    };

    let mut links = vec![json!({
        "rel": "self", "href": format!("{base}/manifest"), "type": if is_pdf || is_epub { WEBPUB } else { DIVINA }
    })];
    if is_pdf || (is_epub && book["media"]["epubDivinaCompatible"] == true) {
        links.push(json!({"href": format!("{base}/manifest/divina"), "type": DIVINA}));
    }
    links.push(json!({"rel": "http://opds-spec.org/acquisition", "href": format!("{base}/file"), "type": export}));
    let links = opds_links.unwrap_or(links);
    let mut resources = vec![
        opds_thumbnail
            .unwrap_or_else(|| json!({"href": format!("{base}/thumbnail"), "type": "image/jpeg"})),
    ];
    resources.append(&mut epub.resources);
    Ok((
        [(header::CONTENT_TYPE, manifest_type)],
        Json(json!({
            "context": "https://readium.org/webpub-manifest/context.jsonld",
            "metadata": metadata,
            "links": links,
            "images": [],
            "readingOrder": order,
            "resources": resources,
            "toc": epub.toc,
            "landmarks": epub.landmarks,
            "pageList": epub.page_list,
        })),
    )
        .into_response())
}

pub(super) fn export_type(kind: &str) -> Option<&'static str> {
    match kind {
        "application/zip" => Some("application/vnd.comicbook+zip"),
        "application/x-rar-compressed"
        | "application/x-rar-compressed; version=4"
        | "application/x-rar-compressed; version=5" => Some("application/vnd.comicbook-rar"),
        pdf::MIME => Some(pdf::MIME),
        EPUB_MIME => Some(EPUB_MIME),
        _ => None,
    }
}

pub(super) fn publication_metadata(book: &Value) -> Value {
    let mut metadata = json!({
        "title": book["metadata"]["title"],
        "numberOfPages": book["media"]["pagesCount"],
        "modified": book["lastModified"],
        "belongsTo": {"series": [{
            "name": book["seriesTitle"], "position": book["metadata"]["numberSort"],
        }]},
    });
    for (key, value) in [
        ("description", &book["metadata"]["summary"]),
        ("published", &book["metadata"]["releaseDate"]),
    ] {
        if value.as_str().is_some_and(|text| !text.is_empty()) {
            metadata[key] = value.clone();
        }
    }
    if let Some(isbn) = book["metadata"]["isbn"]
        .as_str()
        .filter(|isbn| !isbn.is_empty())
    {
        metadata["identifier"] = json!(format!("urn:isbn:{isbn}"));
    }
    if book["metadata"]["tags"]
        .as_array()
        .is_some_and(|tags| !tags.is_empty())
    {
        metadata["subject"] = book["metadata"]["tags"].clone();
    }
    if let Some(authors) = book["metadata"]["authors"].as_array() {
        for author in authors {
            let role = match author["role"].as_str() {
                Some(
                    role @ ("author" | "translator" | "editor" | "artist" | "illustrator"
                    | "letterer" | "penciler" | "colorist" | "inker"),
                ) => role,
                Some("penciller") => "penciler",
                _ => "contributor",
            };
            let entry = metadata
                .as_object_mut()
                .expect("metadata object")
                .entry(role)
                .or_insert_with(|| json!([]));
            entry
                .as_array_mut()
                .expect("contributor list")
                .push(author["name"].clone());
        }
    }

    metadata
}

pub(super) fn accepts(headers: &HeaderMap, media: &str) -> bool {
    let Some(value) = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
    else {
        return true;
    };
    let (kind, subtype) = media.split_once('/').expect("media type");
    value.split(',').any(|range| {
        let mut fields = range.split(';').map(str::trim);
        let matches = fields
            .next()
            .and_then(|value| value.split_once('/'))
            .is_some_and(|(ty, sub)| {
                (ty == "*" || ty.eq_ignore_ascii_case(kind))
                    && (sub == "*"
                        || sub.eq_ignore_ascii_case(subtype)
                        || sub.strip_prefix('*').is_some_and(|suffix| {
                            suffix.starts_with('+') && subtype.ends_with(suffix)
                        }))
            });
        matches
            && fields
                .find_map(|field| field.strip_prefix("q="))
                .is_none_or(|q| q.parse::<f32>().is_ok_and(|quality| quality > 0.0))
    })
}

fn page_link(href: &str, kind: &str, width: Option<i64>, height: Option<i64>) -> Value {
    let mut link = json!({"href": href, "type": kind});
    if let Some(width) = width {
        link["width"] = json!(width);
    }
    if let Some(height) = height {
        link["height"] = json!(height);
    }
    link
}

pub(super) async fn raw_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response, ImageRouteError> {
    if !user.roles.contains(&Role::PageStreaming) {
        return Err(forbidden().into());
    }
    catalog::require(&state, &user, catalog::Kind::Book, &id).await?;
    let source = match page_source(&state, &id, number).await {
        Ok(source) => source,
        Err(error) => {
            let failed_without_profile = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM media WHERE book_id=? AND status='ERROR' AND media_type IS NULL)",
            ).bind(&id).fetch_one(&state.pools.reader).await.map_err(db_error)?;
            if failed_without_profile {
                return Err(
                    bad_request("Extractor does not support raw extraction of pages").into(),
                );
            }
            return Err(error);
        }
    };
    let export = source.is_pdf();
    page_response(&state, &id, number, source, export, &headers).await
}

pub(super) async fn page_response(
    state: &AppState,
    id: &str,
    number: i64,
    source: ImageSource,
    export_pdf: bool,
    headers: &HeaderMap,
) -> Result<Response, ImageRouteError> {
    let (name, modified): (String, String) = sqlx::query_as(
        "SELECT b.name,m.updated_at FROM book b JOIN media m ON m.book_id=b.id WHERE b.id=?",
    )
    .bind(id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    let modified = chrono::DateTime::parse_from_rfc3339(&modified)
        .ok()
        .and_then(|date| u64::try_from(date.timestamp()).ok())
        .map(|seconds| UNIX_EPOCH + Duration::from_secs(seconds));
    source.verify().await?;
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, CACHE);
    if let Some(modified) = modified {
        response.headers_mut().insert(
            header::LAST_MODIFIED,
            header_value(&httpdate::fmt_http_date(modified))?,
        );
        if !headers.contains_key(header::IF_NONE_MATCH)
            && headers
                .get(header::IF_MODIFIED_SINCE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| httpdate::parse_http_date(value).ok())
                .is_some_and(|since| since >= modified)
        {
            return Ok(response);
        }
    }

    // The upstream ETag is the MD5 of the response bytes. Spool only one
    // bounded page so it can be hashed and then returned without re-decoding.
    let mut digest = Md5::new();
    let (mut file, size) = if source.is_pdf() {
        let mut file = state.imaging.pdf_page(source.clone(), export_pdf).await?;
        let size = file.metadata().await.map_err(ImageError::from)?.len();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer).await.map_err(ImageError::from)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        (file, size)
    } else {
        let (file, size, raw_digest) = spool_raw(state, &source).await?;
        digest = raw_digest;
        (file, size)
    };
    source.verify().await?;
    let etag = format!("\"0{:x}\"", digest.finalize());
    response
        .headers_mut()
        .insert(header::ETAG, header_value(&etag)?);
    if etag_matches(headers, &etag) {
        return Ok(response);
    }

    file.seek(io::SeekFrom::Start(0))
        .await
        .map_err(ImageError::from)?;
    *response.status_mut() = StatusCode::OK;
    *response.body_mut() = Body::from_stream(ReaderStream::new(file));
    let out = response.headers_mut();
    let media_type = if export_pdf {
        pdf::MIME
    } else {
        source.content_type()
    };
    out.insert(header::CONTENT_TYPE, header_value(media_type)?);
    out.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    out.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
    let extension = match media_type {
        pdf::MIME => "pdf",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/avif" => "avif",
        _ => "img",
    };
    let filename = format!("{name}-{number}.{extension}");
    out.insert(
        header::CONTENT_DISPOSITION,
        header_value(&inline_filename(&filename))?,
    );
    Ok(response)
}

pub(super) async fn spool_raw(
    state: &AppState,
    source: &ImageSource,
) -> Result<(tokio::fs::File, u64, Md5), ImageRouteError> {
    let size = source.size();
    if size > komga_archive::MAX_PAGE_BYTES {
        return Err(ImageError::TooLarge.into());
    }
    let mut file = tokio::fs::File::from_std(tempfile::tempfile().map_err(ImageError::from)?);
    let mut digest = Md5::new();
    let mut stream = state.imaging.raw(source.clone()).await?;
    while let Some(bytes) = stream.recv().await {
        let bytes = bytes?;
        digest.update(&bytes);
        file.write_all(&bytes).await.map_err(ImageError::from)?;
    }
    file.seek(io::SeekFrom::Start(0))
        .await
        .map_err(ImageError::from)?;
    Ok((file, size, digest))
}

pub(super) fn inline_filename(filename: &str) -> String {
    let mut quoted = String::new();
    let mut encoded = String::new();
    for byte in filename.bytes() {
        match byte {
            b' ' => quoted.push('_'),
            33..=126 if !matches!(byte, b'=' | b'?' | b'_' | b'"') => quoted.push(char::from(byte)),
            _ => write!(quoted, "={byte:02X}").expect("write to String"),
        }
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_|~".contains(&byte) || byte == 0x60 {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("write to String");
        }
    }
    format!("inline; filename=\"=?UTF-8?Q?{quoted}?=\"; filename*=UTF-8''{encoded}")
}

pub(super) fn header_value(value: &str) -> Result<HeaderValue, ImageError> {
    HeaderValue::from_str(value).map_err(|_| ImageError::Changed)
}
