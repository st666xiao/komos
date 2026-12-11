use super::{catalog, db_error, forbidden, missing, references};
use crate::{error::ApiError, state::AppState};
use axum::{
    Extension,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderValue, header},
    response::Response,
};
use komga_core::{AuthUser, Role};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufReader, BufWriter, Write},
    path::Path as FsPath,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use unicode_normalization::UnicodeNormalization;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const BUFFER_SIZE: usize = 64 * 1024;

pub(super) async fn download(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    if !user.roles.contains(&Role::FileDownload) {
        return Err(forbidden());
    }
    let list = references::group_detail(&state, &user, &id, false).await?;
    let books: Vec<(i64, String)> = sqlx::query_as(
        "SELECT m.position,b.path FROM readlist_book m
         JOIN book b ON b.id=m.book_id JOIN library l ON l.id=b.library_id
         WHERE m.readlist_id=? AND b.id IN (SELECT value FROM json_each(?))
           AND b.deleted_at IS NULL AND l.unavailable_at IS NULL
         ORDER BY m.position,b.id",
    )
    .bind(id)
    .bind(list["bookIds"].to_string())
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;

    let books = books
        .into_iter()
        .map(|(position, path)| (Some(position + 1), path))
        .collect();
    let name = list["name"].as_str().unwrap_or("readlist");
    Ok(stream(books, name))
}

pub(super) async fn download_series(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    if !user.roles.contains(&Role::FileDownload) {
        return Err(forbidden());
    }
    catalog::require(&state, &user, catalog::Kind::Series, &id).await?;
    let title: String = sqlx::query_scalar("SELECT title FROM series_metadata WHERE series_id=?")
        .bind(&id)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let mut query = catalog::scoped(&user);
    query
        .push(
            " SELECT b.path FROM book b JOIN series_scope s ON s.id=b.series_id
          JOIN library l ON l.id=b.library_id CROSS JOIN viewer v
          WHERE b.deleted_at IS NULL AND l.unavailable_at IS NULL AND ",
        )
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push(" AND b.series_id=")
        .push_bind(id)
        .push(" ORDER BY b.number,b.id");
    let paths: Vec<String> = query
        .build_query_scalar()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(stream(
        paths.into_iter().map(|path| (None, path)).collect(),
        &title,
    ))
}

fn stream(books: Vec<(Option<i64>, String)>, title: &str) -> Response {
    let (sender, receiver) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        if let Err(error) = write_zip(books, sender.clone())
            && error.kind() != io::ErrorKind::BrokenPipe
        {
            tracing::warn!(%error, "catalog ZIP stream failed");
            let _ = sender.blocking_send(Err(error));
        }
    });
    let mut response = Response::new(Body::from_stream(ReceiverStream::new(receiver)));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let filename = format!("{title}.zip");
    let encoded = url::form_urlencoded::byte_serialize(filename.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    if let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded}"))
    {
        headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    response
}

fn write_zip(
    books: Vec<(Option<i64>, String)>,
    sender: mpsc::Sender<io::Result<Bytes>>,
) -> io::Result<()> {
    let mut zip = ZipWriter::new_stream(BufWriter::with_capacity(BUFFER_SIZE, BodyWriter(sender)));
    let mut entry_names = HashSet::new();
    for (position, path) in books {
        let path = FsPath::new(&path);
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let file = match File::open(path).and_then(|file| {
            if file.metadata()?.is_file() {
                Ok(file)
            } else {
                Err(io::Error::other("not a regular file"))
            }
        }) {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!(%error, ?position, "skipping unavailable ZIP book file");
                continue;
            }
        };
        let name = name.replace('\\', "_");
        let name = match position {
            Some(position) => format!("{position} - {name}"),
            None => name,
        };
        let name = unique_entry_name(name, &mut entry_names);
        zip.start_file(
            name,
            SimpleFileOptions::default()
                .compression_method(CompressionMethod::Stored)
                .large_file(true),
        )?;
        // Bound each read and write independently of the file length. The ZIP writer
        // computes the CRC as it writes and emits the sizes in a data descriptor.
        io::copy(&mut BufReader::with_capacity(BUFFER_SIZE, file), &mut zip)?;
    }
    zip.finish()?.into_inner().flush()
}

fn unique_entry_name(name: String, used: &mut HashSet<String>) -> String {
    if used.insert(extraction_name_key(&name)) {
        return name;
    }
    let stem = FsPath::new(&name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(&name);
    let extension = &name[stem.len()..];
    let mut number = 2;
    loop {
        let candidate = format!("{stem} ({number}){extension}");
        if used.insert(extraction_name_key(&candidate)) {
            return candidate;
        }
        number += 1;
    }
}

fn extraction_name_key(name: &str) -> String {
    // Case-insensitive and Unicode-normalizing filesystems can collapse distinct ZIP entries.
    name.nfd().flat_map(char::to_uppercase).nfd().collect()
}

struct BodyWriter(mpsc::Sender<io::Result<Bytes>>);

impl Write for BodyWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let bytes = &bytes[..bytes.len().min(BUFFER_SIZE)];
        self.0
            .blocking_send(Ok(Bytes::copy_from_slice(bytes)))
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
