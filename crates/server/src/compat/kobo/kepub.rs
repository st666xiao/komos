use crate::{
    compat::{bad_request, db_error, download_response, open_download},
    error::ApiError,
    state::AppState,
};
use axum::{
    body::Body,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use komga_archive::epub;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::sync::Semaphore;
use tokio_util::io::ReaderStream;

static CONVERSION: Semaphore = Semaphore::const_new(1);

pub(super) async fn available(state: &AppState) -> bool {
    let Some(path) = state
        .config
        .kobo
        .kepubify_path
        .as_deref()
        .filter(|path| path.is_absolute())
    else {
        return false;
    };
    tokio::fs::metadata(path).await.is_ok_and(|meta| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        meta.is_file()
    })
}

pub(super) async fn download(state: &AppState, id: &str) -> Result<Response, ApiError> {
    let mut source = open_download(state, id).await?;
    let kepub: bool = sqlx::query_scalar("SELECT epub_is_kepub FROM media WHERE book_id=?")
        .bind(id)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .unwrap_or(false);
    if source.kind != epub::MIME || kepub {
        return Err(bad_request("Conversion requires a regular EPUB"));
    }
    let Some(converter) = state.config.kobo.kepubify_path.as_deref() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let filename = format!(
        "{}.kepub.epub",
        Path::new(&source.filename)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("book")
    );
    let Ok(_permit) = CONVERSION.try_acquire() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let result = async {
        let temp = tempfile::tempdir().ok()?;
        // The converter only receives a private copy and cannot replace the
        // source through its output argument, even for a writable library.
        let input = temp.path().join("source.epub");
        let output = temp.path().join("converted.kepub.epub");
        let mut copy = tokio::fs::File::create(&input).await.ok()?;
        let copied = tokio::io::copy(&mut source.file, &mut copy).await.ok()?;
        drop(copy);
        if copied != source.size as u64 {
            return None;
        }
        let status = tokio::process::Command::new(converter)
            .arg(&input)
            .arg("-o")
            .arg(&output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status()
            .await
            .ok()?;
        if !status.success() || !tokio::fs::symlink_metadata(&output).await.ok()?.is_file() {
            return None;
        }
        let file = tokio::fs::File::open(&output).await.ok()?;
        let size = i64::try_from(file.metadata().await.ok()?.len()).ok()?;
        if size == 0 {
            return None;
        }
        let body = Body::from_stream(ReaderStream::new(file).map(move |chunk| {
            let _keep_temp_until_stream_closes = &temp;
            chunk
        }));
        Some(download_response(body, size, epub::MIME, &filename))
    };
    Ok(tokio::time::timeout(Duration::from_secs(10), result)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| StatusCode::SERVICE_UNAVAILABLE.into_response()))
}
