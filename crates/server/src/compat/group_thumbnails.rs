use super::{
    bad_request, catalog, db_error,
    group_writes::{GroupKind, owner_name},
    missing, multipart, references, series_cover,
};
use crate::{auth::CurrentUser, error::ApiError, images, state::AppState};
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, RawQuery, State, multipart::MultipartRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use komga_core::events::Event;
use komga_core::{AppError, AuthUser};
use komga_db::custom_thumbnail::CustomThumbnail;
use multipart::UploadError;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, SqliteConnection, Transaction};
use std::io;
use tokio_util::io::ReaderStream;

pub(super) fn routes() -> Router<AppState> {
    thumbnail_routes("/api/v1/collections/{id}", GroupKind::Collection)
        .route("/api/v1/collections/{id}/thumbnail", get(collection_cover))
        .merge(thumbnail_routes(
            "/api/v1/readlists/{id}",
            GroupKind::Readlist,
        ))
}

fn thumbnail_routes(base: &str, kind: GroupKind) -> Router<AppState> {
    Router::new()
        .route(
            &format!("{base}/thumbnails"),
            get(list)
                .post(upload)
                .layer(DefaultBodyLimit::max(multipart::REQUEST_LIMIT)),
        )
        .route(
            &format!("{base}/thumbnails/{{thumbnailId}}"),
            get(by_id).delete(delete),
        )
        .route(
            &format!("{base}/thumbnails/{{thumbnailId}}/selected"),
            put(select),
        )
        .layer(Extension(kind))
}

async fn collection_cover(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    let group = references::group_detail(&state, &user, &id, true).await?;
    if let Some(image) = selected_cover(&state, GroupKind::Collection, &id, &headers).await? {
        return Ok(image);
    }
    let series = group["seriesIds"][0].as_str().ok_or_else(missing)?;
    series_cover(
        State(state),
        Extension(user),
        Path(series.to_owned()),
        headers,
    )
    .await
}

pub(super) async fn selected_cover(
    state: &AppState,
    kind: GroupKind,
    owner: &str,
    headers: &HeaderMap,
) -> Result<Option<Response>, ApiError> {
    let thumbnail = sqlx::query_as::<_, CustomThumbnail>(
        "SELECT * FROM custom_thumbnail WHERE owner_kind=? AND owner_id=? AND selected ORDER BY rowid LIMIT 1",
    ).bind(kind.table()).bind(owner).fetch_optional(&state.pools.reader).await.map_err(db_error)?;
    match thumbnail {
        Some(thumbnail) => serve(state, &thumbnail, headers).await,
        None => Ok(None),
    }
}

async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(kind): Extension<GroupKind>,
    Path(owner): Path<String>,
) -> Result<Json<Vec<Value>>, ApiError> {
    references::group_detail(&state, &user, &owner, kind == GroupKind::Collection).await?;
    let rows = sqlx::query_as::<_, CustomThumbnail>(
        "SELECT * FROM custom_thumbnail WHERE owner_kind=? AND owner_id=? ORDER BY rowid",
    )
    .bind(kind.table())
    .bind(owner)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok(Json(rows.iter().map(dto).collect()))
}

async fn by_id(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(kind): Extension<GroupKind>,
    Path((owner, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    references::group_detail(&state, &user, &owner, kind == GroupKind::Collection).await?;
    let mut db = state.pools.reader.acquire().await.map_err(db_error)?;
    let row = lookup(&mut db, kind, &owner, &id).await?;
    drop(db);
    serve(&state, &row, &headers).await?.ok_or_else(missing)
}

async fn upload(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<GroupKind>,
    Path(owner): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    upload: Result<Multipart, MultipartRejection>,
) -> Result<Json<Value>, UploadError> {
    current.require_admin()?;
    if catalog::has_content_restrictions(&state, &current.user).await? {
        references::group_detail(&state, &current.user, &owner, kind == GroupKind::Collection)
            .await?;
    }
    let (bytes, selected) = parse_upload(upload, &headers, query.as_deref()).await?;
    Ok(Json(store(&state, kind, owner, bytes, selected).await?))
}

pub(super) async fn parse_upload(
    upload: Result<Multipart, MultipartRejection>,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<(Vec<u8>, bool), UploadError> {
    let selected = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "selected")
        .map(|(_, value)| multipart::parse_selected(&value))
        .transpose()?
        .flatten();
    multipart::file(upload, headers, selected).await
}

async fn store(
    state: &AppState,
    kind: GroupKind,
    owner: String,
    bytes: Vec<u8>,
    selected: bool,
) -> Result<Value, UploadError> {
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    owner_name(&mut tx, kind, &owner).await?;
    let thumbnail = new_thumbnail(state, &mut tx, kind.table(), owner, &bytes, selected).await?;
    thumbnail.insert(&mut tx).await.map_err(db_error)?;
    if selected {
        mark_selected(&mut tx, &thumbnail).await.map_err(db_error)?;
    }
    let event = Event::group_thumbnail(
        kind == GroupKind::Collection,
        &thumbnail.owner_id,
        selected,
        false,
    );
    persist(state, tx, thumbnail, bytes, event).await
}

pub(super) async fn new_thumbnail(
    state: &AppState,
    tx: &mut SqliteConnection,
    kind: &str,
    owner: String,
    bytes: &[u8],
    selected: bool,
) -> Result<CustomThumbnail, UploadError> {
    let image = komga_archive::probe_image_reader(bytes)
        .ok()
        .flatten()
        .ok_or(UploadError::Status(StatusCode::UNSUPPORTED_MEDIA_TYPE))?;
    let stamp: String = sqlx::query_scalar("SELECT strftime('%Y-%m-%d %H:%M:%f', 'now')")
        .fetch_one(tx)
        .await
        .map_err(db_error)?;
    let thumbnail = CustomThumbnail {
        id: state.tsid.next_id(),
        owner_kind: kind.to_owned(),
        owner_id: owner,
        thumbnail_type: "USER_UPLOADED".to_owned(),
        selected,
        media_type: image.image.media_type.to_owned(),
        file_size: bytes.len() as i64,
        width: i64::from(image.width.unwrap_or(0)),
        height: i64::from(image.height.unwrap_or(0)),
        created_at: stamp.clone(),
        updated_at: stamp,
    };
    Ok(thumbnail)
}

pub(super) async fn persist(
    state: &AppState,
    tx: Transaction<'static, Sqlite>,
    thumbnail: CustomThumbnail,
    bytes: Vec<u8>,
    event: Event,
) -> Result<Value, UploadError> {
    let data = state.config.storage.data_dir.clone();
    let dto = dto(&thumbnail);
    let file = tokio::task::spawn_blocking(move || thumbnail.write(&data, &bytes))
        .await
        .map_err(internal_error)?
        .map_err(internal_error)?;
    let events = state.events.clone();
    let dto = tokio::spawn(async move {
        tx.commit().await.map_err(db_error)?;
        file.keep();
        events.publish(event);
        Ok::<_, ApiError>(dto)
    })
    .await
    .map_err(internal_error)??;
    Ok(dto)
}

async fn select(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<GroupKind>,
    Path((owner, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    owner_name(&mut tx, kind, &owner).await?;
    let thumbnail = lookup(&mut tx, kind, &owner, &id).await?;
    mark_selected(&mut tx, &thumbnail).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    state.events.publish(Event::group_thumbnail(
        kind == GroupKind::Collection,
        &owner,
        true,
        false,
    ));
    Ok(StatusCode::ACCEPTED)
}

async fn delete(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<GroupKind>,
    Path((owner, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    owner_name(&mut tx, kind, &owner).await?;
    let thumbnail = lookup(&mut tx, kind, &owner, &id).await?;
    sqlx::query("DELETE FROM custom_thumbnail WHERE owner_kind=? AND id=?")
        .bind(kind.table())
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if let Some(next) = sqlx::query_as::<_, CustomThumbnail>(
        "SELECT * FROM custom_thumbnail WHERE owner_kind=? AND owner_id=? ORDER BY selected DESC,rowid LIMIT 1",
    ).bind(kind.table()).bind(&owner).fetch_optional(&mut *tx).await.map_err(db_error)? {
        mark_selected(&mut tx, &next).await.map_err(db_error)?;
    }
    let event = Event::group_thumbnail(
        kind == GroupKind::Collection,
        &owner,
        thumbnail.selected,
        true,
    );
    commit_and_remove(&state, tx, vec![thumbnail], vec![event]).await?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn remove_owner(
    tx: &mut SqliteConnection,
    kind: GroupKind,
    owner: &str,
) -> Result<Vec<CustomThumbnail>, ApiError> {
    sqlx::query_as("DELETE FROM custom_thumbnail WHERE owner_kind=? AND owner_id=? RETURNING *")
        .bind(kind.table())
        .bind(owner)
        .fetch_all(tx)
        .await
        .map_err(db_error)
}

pub(super) async fn commit_and_remove(
    state: &AppState,
    tx: Transaction<'static, Sqlite>,
    thumbnails: Vec<CustomThumbnail>,
    events: Vec<Event>,
) -> Result<(), ApiError> {
    let data = state.config.storage.data_dir.clone();
    let bus = state.events.clone();
    tokio::spawn(async move {
        tx.commit().await.map_err(db_error)?;
        bus.publish_all(events);
        for thumbnail in thumbnails {
            let result = match thumbnail.path(&data) {
                Ok(path) => tokio::fs::remove_file(path).await,
                Err(error) => Err(error),
            };
            if let Err(error) = result
                && error.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(%error, thumbnail_id = %thumbnail.id, "could not remove custom thumbnail file");
            }
        }
        Ok(())
    }).await.map_err(internal_error)?
}

async fn lookup(
    db: &mut SqliteConnection,
    kind: GroupKind,
    owner: &str,
    id: &str,
) -> Result<CustomThumbnail, ApiError> {
    let row = sqlx::query_as::<_, CustomThumbnail>(
        "SELECT * FROM custom_thumbnail WHERE owner_kind=? AND id=?",
    )
    .bind(kind.table())
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    if row.owner_id != owner {
        return Err(bad_request("Thumbnail belongs to a different resource"));
    }
    Ok(row)
}

pub(super) async fn mark_selected(
    db: &mut SqliteConnection,
    thumbnail: &CustomThumbnail,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE custom_thumbnail SET selected=(id=?1), updated_at=strftime('%Y-%m-%d %H:%M:%f','now')
         WHERE owner_kind=?2 AND owner_id=?3 AND selected<>(id=?1)",
    ).bind(&thumbnail.id).bind(&thumbnail.owner_kind).bind(&thumbnail.owner_id).execute(db).await?;
    Ok(())
}

pub(super) fn dto(thumbnail: &CustomThumbnail) -> Value {
    let mut value = json!({"id": thumbnail.id, "type": thumbnail.thumbnail_type, "selected": thumbnail.selected,
        "mediaType": thumbnail.media_type, "fileSize": thumbnail.file_size, "width": thumbnail.width, "height": thumbnail.height});
    let key = match thumbnail.owner_kind.as_str() {
        "collection" => "collectionId",
        "book" => "bookId",
        "series" => "seriesId",
        _ => "readListId",
    };
    value[key] = json!(thumbnail.owner_id);
    value
}

pub(super) async fn serve(
    state: &AppState,
    thumbnail: &CustomThumbnail,
    headers: &HeaderMap,
) -> Result<Option<Response>, ApiError> {
    serve_versioned(state, thumbnail, None, headers).await
}

pub(super) async fn serve_versioned(
    state: &AppState,
    thumbnail: &CustomThumbnail,
    revision: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<Response>, ApiError> {
    let path = thumbnail
        .path(&state.config.storage.data_dir)
        .map_err(internal_error)?;
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(internal_error(error)),
    };
    let mut key = format!(
        "{}:{}:{}:{}",
        thumbnail.owner_kind, thumbnail.owner_id, thumbnail.id, thumbnail.updated_at
    );
    if let Some(revision) = revision {
        key.push(':');
        key.push_str(revision);
    }
    let etag = format!("\"{:x}\"", Sha256::digest(key));
    let mut response = if images::etag_matches(headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let size = file.metadata().await.map_err(internal_error)?.len();
        let mut response = Response::new(Body::from_stream(ReaderStream::new(file)));
        let media_type = &thumbnail.media_type;
        let media = HeaderValue::from_str(media_type).ok().filter(|_| {
            media_type.starts_with("image/") && !media_type.eq_ignore_ascii_case("image/svg+xml")
        });
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            media.unwrap_or(HeaderValue::from_static("application/octet-stream")),
        );
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        response.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        response
    };
    let out = response.headers_mut();
    out.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("SHA-256 ETag"),
    );
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    out.insert(
        header::VARY,
        HeaderValue::from_static("Authorization, Cookie, X-API-Key"),
    );
    if let Ok(stamp) =
        chrono::NaiveDateTime::parse_from_str(&thumbnail.updated_at, "%Y-%m-%d %H:%M:%S%.f")
    {
        let value = stamp.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        if let Ok(value) = HeaderValue::from_str(&value) {
            out.insert(header::LAST_MODIFIED, value);
        }
    }
    Ok(Some(response))
}

pub(super) fn internal_error(error: impl std::fmt::Display) -> ApiError {
    AppError::Internal(error.to_string()).into()
}
