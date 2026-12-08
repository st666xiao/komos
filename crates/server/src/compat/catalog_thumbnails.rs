use super::{
    bad_request, catalog, db_error, file_transaction::record_history, group_thumbnails as shared,
    missing, multipart,
};
use crate::{auth::CurrentUser, error::ApiError, images, state::AppState};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, RawQuery, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, put},
};
use komga_core::AuthUser;
use komga_core::events::Event;
use komga_db::custom_thumbnail::CustomThumbnail;
use komga_imaging::{ImageError, Priority};
use komga_scanner::CoverSource;
use serde_json::Value;
use sqlx::SqliteConnection;

use catalog::Kind;
use images::ImageRouteError;

pub(super) fn routes() -> Router<AppState> {
    routes_for("/api/v1/books/{id}", Kind::Book)
        .merge(routes_for("/api/v1/series/{id}", Kind::Series))
}

fn routes_for(base: &str, kind: Kind) -> Router<AppState> {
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

fn table(kind: Kind) -> &'static str {
    match kind {
        Kind::Book => "book",
        Kind::Series => "series",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Builtin {
    Sidecar,
    Generated,
}

impl Builtin {
    fn id(self, owner: &str) -> String {
        match self {
            Self::Sidecar => format!("sidecar-{owner}"),
            Self::Generated => format!("generated-{owner}"),
        }
    }

    fn from_id(id: &str) -> Option<(Self, &str)> {
        if let Some(owner) = id.strip_prefix("sidecar-") {
            Some((Self::Sidecar, owner))
        } else {
            id.strip_prefix("generated-")
                .map(|owner| (Self::Generated, owner))
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Sidecar => "SIDECAR",
            Self::Generated => "GENERATED",
        }
    }
}

#[derive(sqlx::FromRow)]
struct Sidecar {
    path: String,
    file_size: i64,
    media_type: String,
    width: Option<i64>,
    height: Option<i64>,
}

#[derive(Default, sqlx::FromRow)]
struct Choice {
    source: Option<String>,
    revision: Option<String>,
}

struct Posters {
    sidecar: Option<Sidecar>,
    choice: Choice,
    uploads: Vec<CustomThumbnail>,
}

impl Posters {
    fn preferred_builtin(&self) -> Builtin {
        if self.sidecar.is_some() && self.choice.source.as_deref() != Some("GENERATED") {
            Builtin::Sidecar
        } else {
            Builtin::Generated
        }
    }

    fn series_sidecar_selected(&self) -> bool {
        self.sidecar.is_some()
            && self.selected_upload().is_none()
            && (self.choice.revision.is_none() || self.choice.source.is_some())
    }

    fn selected_upload(&self) -> Option<&CustomThumbnail> {
        self.uploads.iter().find(|poster| poster.selected)
    }
}

async fn sidecar(
    db: &mut SqliteConnection,
    kind: Kind,
    owner: &str,
) -> Result<Option<Sidecar>, ApiError> {
    let kind = table(kind);
    let row: Option<Sidecar> = sqlx::query_as(&format!(
        "SELECT a.path,a.file_size,a.media_type,a.width,a.height
         FROM {kind}_artwork a JOIN {kind} o ON o.id=a.{kind}_id
         WHERE o.id=? AND o.deleted_at IS NULL"
    ))
    .bind(owner)
    .fetch_optional(db)
    .await
    .map_err(db_error)?;
    if let Some(row) = row
        && tokio::fs::symlink_metadata(&row.path)
            .await
            .is_ok_and(|m| m.is_file())
    {
        return Ok(Some(row));
    }
    Ok(None)
}

async fn posters(state: &AppState, kind: Kind, owner: &str) -> Result<Posters, ApiError> {
    let mut tx = state.pools.reader.begin().await.map_err(db_error)?;
    let posters = load_posters(&mut tx, kind, owner).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(posters)
}

async fn load_posters(
    db: &mut SqliteConnection,
    kind: Kind,
    owner: &str,
) -> Result<Posters, ApiError> {
    let sidecar = sidecar(db, kind, owner).await?;
    let choice = sqlx::query_as(
        "SELECT source,revision FROM catalog_thumbnail_choice WHERE owner_kind=? AND owner_id=?",
    )
    .bind(table(kind))
    .bind(owner)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?
    .unwrap_or_default();
    let uploads = sqlx::query_as(
        "SELECT * FROM custom_thumbnail WHERE owner_kind=? AND owner_id=? ORDER BY rowid",
    )
    .bind(table(kind))
    .bind(owner)
    .fetch_all(&mut *db)
    .await
    .map_err(db_error)?;
    Ok(Posters {
        sidecar,
        choice,
        uploads,
    })
}

enum PosterImage {
    Page(CoverSource),
    Sidecar(Sidecar),
    Upload(CustomThumbnail),
}

impl PosterImage {
    async fn serve(
        self,
        state: &AppState,
        width: u32,
        revision: Option<String>,
        force_jpeg: bool,
        headers: &HeaderMap,
        track: Option<images::PosterTrack>,
    ) -> Result<Option<Response>, ImageRouteError> {
        let (source, width) = match self {
            Self::Page(source) => (source, Some(width)),
            Self::Sidecar(sidecar) => (
                CoverSource::Sidecar(sidecar.path.into()),
                (width != images::COVER_WIDTH).then_some(width),
            ),
            Self::Upload(upload) if force_jpeg && upload.media_type != "image/jpeg" => {
                let path = upload
                    .path(&state.config.storage.data_dir)
                    .map_err(shared::internal_error)?;
                let metadata = match tokio::fs::symlink_metadata(&path).await {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(ImageError::from(error).into()),
                };
                let stamp = komga_imaging::FileStamp::observed(&metadata)?;
                let image = komga_imaging::ImageSource::sidecar(path, stamp, upload.media_type)
                    .with_cover_revision(revision);
                let width = u32::try_from(upload.width).unwrap_or(2048).clamp(1, 2048);
                return images::serve_tracked(
                    state,
                    image,
                    Some(width),
                    Priority::Cover,
                    None,
                    headers,
                    track,
                )
                .await
                .map(Some);
            }
            Self::Upload(upload) => {
                return Ok(
                    shared::serve_versioned(state, &upload, revision.as_deref(), headers).await?,
                );
            }
        };
        let image = images::cover_source(state, Some(source))
            .await?
            .with_cover_revision(revision);
        let width = match width {
            None if force_jpeg && image.content_type() != "image/jpeg" => Some(2048),
            Some(images::COVER_WIDTH) => Some(images::thumbnail_width(state, &image).await?),
            width => width,
        };
        images::serve_tracked(state, image, width, Priority::Cover, None, headers, track)
            .await
            .map(Some)
    }

    async fn describe_generated(
        self,
        state: &AppState,
        kind: Kind,
        owner: &str,
        revision: Option<String>,
    ) -> Result<CustomThumbnail, ImageRouteError> {
        let (mime, size, dimensions) = match self {
            Self::Sidecar(image) => (
                image.media_type,
                image.file_size,
                (image.width.unwrap_or(0), image.height.unwrap_or(0)),
            ),
            Self::Upload(image) => (
                image.media_type,
                image.file_size,
                (image.width, image.height),
            ),
            Self::Page(source) => {
                let picture = images::cover_source(state, Some(source))
                    .await?
                    .with_cover_revision(revision);
                let width = images::thumbnail_width(state, &picture).await?;
                let bytes = state
                    .imaging
                    .derived(picture, width, Priority::Cover)
                    .await?;
                let header = komga_archive::probe_image_reader(bytes.as_ref())
                    .map_err(shared::internal_error)?
                    .ok_or_else(|| shared::internal_error("generated cover is not an image"))?;
                (
                    "image/jpeg".into(),
                    bytes.len() as i64,
                    (
                        i64::from(header.width.unwrap_or(0)),
                        i64::from(header.height.unwrap_or(0)),
                    ),
                )
            }
        };
        Ok(builtin_dto(
            kind,
            owner,
            Builtin::Generated,
            false,
            mime,
            size,
            dimensions,
        ))
    }
}

async fn generated_book(state: &AppState, book: &str) -> Result<Option<PosterImage>, ApiError> {
    let generated: Option<(bool, bool)> = sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id=b.id AND e.cover_name IS NOT NULL),
                EXISTS(SELECT 1 FROM book_page p WHERE p.book_id=b.id AND p.page_number=1
                 AND (m.media_type='application/pdf' OR (m.media_type IN ('application/epub+zip', 'application/zip', 'application/x-rar-compressed', 'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5') AND p.file_size IS NOT NULL)))
         FROM book b JOIN media m ON m.book_id=b.id
         WHERE b.id=? AND b.deleted_at IS NULL AND m.status='READY'",
    )
    .bind(book)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok(match generated {
        Some((true, _)) => Some(PosterImage::Page(CoverSource::Epub {
            book_id: book.to_owned(),
        })),
        Some((false, true)) => Some(PosterImage::Page(CoverSource::Page {
            book_id: book.to_owned(),
            page_number: 1,
        })),
        _ => None,
    })
}

async fn series_fallback(
    state: &AppState,
    owner: &str,
    user: &AuthUser,
) -> Result<Option<(PosterImage, String)>, ApiError> {
    let Some(book) = state
        .scanner
        .series_cover_book(owner, &user.id)
        .await
        .map_err(db_error)?
    else {
        return Ok(None);
    };
    catalog::require(state, user, Kind::Book, &book).await?;
    let mut posters = posters(state, Kind::Book, &book).await?;
    if let Some(index) = posters.uploads.iter().position(|poster| poster.selected) {
        return Ok(Some((
            PosterImage::Upload(posters.uploads.swap_remove(index)),
            book,
        )));
    }
    if posters.preferred_builtin() == Builtin::Sidecar {
        return Ok(posters.sidecar.map(|s| (PosterImage::Sidecar(s), book)));
    }
    Ok(generated_book(state, &book)
        .await?
        .or_else(|| posters.sidecar.map(PosterImage::Sidecar))
        .or_else(|| posters.uploads.into_iter().next().map(PosterImage::Upload))
        .map(|img| (img, book)))
}

pub(super) async fn cover(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
    owner: &str,
    width: u32,
    force_jpeg: bool,
    headers: &HeaderMap,
) -> Result<Response, ImageRouteError> {
    catalog::require(state, user, kind, owner).await?;
    let mut posters = posters(state, kind, owner).await?;
    let revision = posters.choice.revision.clone();
    let owner_track = Some(match kind {
        Kind::Book => images::PosterTrack::Book {
            id: owner.to_owned(),
            archive_revision: None,
        },
        Kind::Series => images::PosterTrack::Series {
            id: owner.to_owned(),
        },
    });
    if let Some(index) = posters.uploads.iter().position(|poster| poster.selected)
        && let Some(response) = PosterImage::Upload(posters.uploads.remove(index))
            .serve(
                state,
                width,
                revision.clone(),
                force_jpeg,
                headers,
                owner_track.clone(),
            )
            .await?
    {
        return Ok(response);
    }

    if kind == Kind::Series {
        if posters.series_sidecar_selected()
            && let Some(sidecar) = posters.sidecar.take()
        {
            return PosterImage::Sidecar(sidecar)
                .serve(state, width, revision, force_jpeg, headers, owner_track)
                .await?
                .ok_or_else(|| missing().into());
        }
        if posters.sidecar.is_some() || !posters.uploads.is_empty() {
            let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
            // Recheck under the writer lock so housekeeping cannot replace a
            // selection made by a concurrent administrator.
            posters = load_posters(&mut tx, kind, owner).await?;
            let image =
                if let Some(index) = posters.uploads.iter().position(|upload| upload.selected) {
                    Some(PosterImage::Upload(posters.uploads.remove(index)))
                } else if let Some(sidecar) = posters.sidecar {
                    if posters.choice.source.as_deref() != Some("SIDECAR") {
                        change_choice(state, &mut tx, kind, owner, Some(Builtin::Sidecar)).await?;
                    }
                    Some(PosterImage::Sidecar(sidecar))
                } else if let Some(upload) = posters.uploads.into_iter().next() {
                    shared::mark_selected(&mut tx, &upload)
                        .await
                        .map_err(db_error)?;
                    change_choice(state, &mut tx, kind, owner, None).await?;
                    Some(PosterImage::Upload(upload))
                } else {
                    None
                };
            let current_revision = if image.is_some() {
                sqlx::query_scalar::<_, String>(
                    "SELECT revision FROM catalog_thumbnail_choice WHERE owner_kind='series' AND owner_id=?",
                ).bind(owner).fetch_optional(&mut *tx).await.map_err(db_error)?
            } else {
                None
            };
            tx.commit().await.map_err(db_error)?;
            if let Some(image) = image
                && let Some(response) = image
                    .serve(
                        state,
                        width,
                        current_revision,
                        force_jpeg,
                        headers,
                        owner_track,
                    )
                    .await?
            {
                return Ok(response);
            }
        }
        return match series_fallback(state, owner, user).await? {
            Some((image, book_id)) => image
                .serve(
                    state,
                    width,
                    revision,
                    force_jpeg,
                    headers,
                    Some(images::PosterTrack::Book {
                        id: book_id,
                        archive_revision: None,
                    }),
                )
                .await?
                .ok_or_else(|| missing().into()),
            None => Err(missing().into()),
        };
    }

    let generated = if posters.preferred_builtin() == Builtin::Generated {
        generated_book(state, owner).await?
    } else {
        None
    };
    if let Some(poster) = generated.or_else(|| posters.sidecar.map(PosterImage::Sidecar))
        && let Some(response) = poster
            .serve(
                state,
                width,
                revision.clone(),
                force_jpeg,
                headers,
                owner_track.clone(),
            )
            .await?
    {
        return Ok(response);
    }
    for upload in posters.uploads {
        if let Some(response) = PosterImage::Upload(upload)
            .serve(
                state,
                width,
                revision.clone(),
                force_jpeg,
                headers,
                owner_track.clone(),
            )
            .await?
        {
            return Ok(response);
        }
    }
    Err(missing().into())
}

async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(kind): Extension<Kind>,
    Path(owner): Path<String>,
) -> Result<Json<Vec<Value>>, ImageRouteError> {
    catalog::require(&state, &user, kind, &owner).await?;
    let mut posters = posters(&state, kind, &owner).await?;
    let selected_upload = posters.selected_upload().is_some();
    let preferred = posters.preferred_builtin();
    let mut out = Vec::new();
    if kind == Kind::Book
        && let Some(image) = generated_book(&state, &owner).await?
    {
        match image
            .describe_generated(&state, kind, &owner, posters.choice.revision.clone())
            .await
        {
            Ok(mut entry) => {
                entry.selected = !selected_upload && preferred == Builtin::Generated;
                out.push(shared::dto(&entry));
            }
            Err(ImageRouteError::Image(ImageError::Changed)) => {}
            Err(error) => return Err(error),
        }
    }
    let selected = if kind == Kind::Series {
        posters.series_sidecar_selected()
    } else {
        !selected_upload && (preferred == Builtin::Sidecar || out.is_empty())
    };
    if let Some(sidecar) = posters.sidecar {
        out.push(shared::dto(&builtin_dto(
            kind,
            &owner,
            Builtin::Sidecar,
            selected,
            sidecar.media_type,
            sidecar.file_size,
            (sidecar.width.unwrap_or(0), sidecar.height.unwrap_or(0)),
        )));
    }
    if kind == Kind::Book
        && out.is_empty()
        && !selected_upload
        && let Some(upload) = posters.uploads.first_mut()
    {
        upload.selected = true;
    }
    out.extend(posters.uploads.iter().map(shared::dto));
    Ok(Json(out))
}

fn builtin_dto(
    kind: Kind,
    owner: &str,
    source: Builtin,
    selected: bool,
    media_type: String,
    file_size: i64,
    (width, height): (i64, i64),
) -> CustomThumbnail {
    CustomThumbnail {
        id: source.id(owner),
        owner_kind: table(kind).to_owned(),
        owner_id: owner.to_owned(),
        thumbnail_type: source.name().to_owned(),
        selected,
        media_type,
        file_size,
        width,
        height,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

async fn by_id(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(kind): Extension<Kind>,
    Path((owner, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ImageRouteError> {
    catalog::require(&state, &user, kind, &owner).await?;
    let mut db = state.pools.reader.acquire().await.map_err(db_error)?;
    if let Some(thumbnail) = find_upload(&mut db, kind, &id).await? {
        drop(db);
        catalog::require(&state, &user, kind, &thumbnail.owner_id).await?;
        return shared::serve(&state, &thumbnail, &headers)
            .await?
            .ok_or_else(|| missing().into());
    }
    let (source, actual_owner) = Builtin::from_id(&id).ok_or_else(missing)?;
    drop(db);
    catalog::require(&state, &user, kind, actual_owner).await?;
    let posters = posters(&state, kind, actual_owner).await?;
    let picture = match source {
        Builtin::Generated if kind == Kind::Book => generated_book(&state, actual_owner).await?,
        Builtin::Generated => None,
        Builtin::Sidecar => posters.sidecar.map(PosterImage::Sidecar),
    }
    .ok_or_else(missing)?;
    picture
        .serve(
            &state,
            images::COVER_WIDTH,
            posters.choice.revision,
            false,
            &headers,
            None,
        )
        .await?
        .ok_or_else(|| missing().into())
}

async fn upload(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<Kind>,
    Path(owner): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<Json<Value>, multipart::UploadError> {
    current.require_admin()?;
    let (bytes, selected) = shared::parse_upload(multipart, &headers, query.as_deref()).await?;
    let upload_stddev = if selected {
        state
            .imaging
            .luma_stddev_bytes(bytes.clone().into())
            .await
            .ok()
    } else {
        None
    };
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    require_owner(&mut tx, kind, &owner, true).await?;
    let poster =
        shared::new_thumbnail(&state, &mut tx, table(kind), owner, &bytes, selected).await?;
    poster.insert(&mut tx).await.map_err(db_error)?;
    if selected {
        shared::mark_selected(&mut tx, &poster)
            .await
            .map_err(db_error)?;
        change_choice(&state, &mut tx, kind, &poster.owner_id, None).await?;
        if let Some(stddev) = upload_stddev {
            let track = match kind {
                Kind::Book => images::PosterTrack::Book {
                    id: poster.owner_id.clone(),
                    archive_revision: None,
                },
                Kind::Series => images::PosterTrack::Series {
                    id: poster.owner_id.clone(),
                },
            };
            let status = if stddev < state.config.poster.blank_luma_stddev_threshold {
                "BLANK"
            } else {
                "OK"
            };
            match track {
                images::PosterTrack::Book { ref id, .. } => {
                    sqlx::query(
                        "UPDATE book SET poster_status=?,poster_luma_stddev=?,poster_error=NULL,poster_checked_revision=archive_revision WHERE id=?",
                    )
                    .bind(status)
                    .bind(stddev)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                }
                images::PosterTrack::Series { ref id } => {
                    sqlx::query(
                        "UPDATE series SET poster_status=?,poster_luma_stddev=?,poster_error=NULL WHERE id=?",
                    )
                    .bind(status)
                    .bind(stddev)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                }
            }
        } else {
            images::reset_poster_status(&mut tx, table(kind), &poster.owner_id).await?;
        }
        record_thumbnail_history(
            &state,
            &mut tx,
            kind,
            &poster.owner_id,
            "uploaded",
            "USER_UPLOADED",
        )
        .await?;
    }
    let event = thumbnail_event(&mut tx, kind, &poster.owner_id, selected, false).await?;
    let dto = shared::persist(&state, tx, poster, bytes, event).await?;
    Ok(Json(dto))
}

async fn require_owner(
    db: &mut SqliteConnection,
    kind: Kind,
    owner: &str,
    upload: bool,
) -> Result<(), ApiError> {
    let query = match kind {
        Kind::Book => "SELECT 0 FROM book WHERE id=?",
        Kind::Series => "SELECT oneshot FROM series WHERE id=?",
    };
    let oneshot: bool = sqlx::query_scalar(query)
        .bind(owner)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    if oneshot && upload {
        return Err(bad_request("One-shot series use their book's poster"));
    }
    Ok(())
}

async fn find_upload(
    db: &mut SqliteConnection,
    kind: Kind,
    id: &str,
) -> Result<Option<CustomThumbnail>, ApiError> {
    sqlx::query_as("SELECT * FROM custom_thumbnail WHERE owner_kind=? AND id=?")
        .bind(table(kind))
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(db_error)
}

fn check_owner(owner: &str, actual_owner: &str) -> Result<(), ApiError> {
    if owner != actual_owner {
        return Err(bad_request("Thumbnail belongs to a different resource"));
    }
    Ok(())
}

async fn builtin_for_write(
    state: &AppState,
    db: &mut SqliteConnection,
    kind: Kind,
    owner: &str,
    id: &str,
) -> Result<Builtin, ApiError> {
    let (source, actual_owner) = Builtin::from_id(id).ok_or_else(missing)?;
    let exists = match source {
        Builtin::Sidecar => sidecar(db, kind, actual_owner).await?.is_some(),
        Builtin::Generated if kind == Kind::Book => {
            generated_book(state, actual_owner).await?.is_some()
        }
        Builtin::Generated => false,
    };
    if !exists {
        return Err(missing());
    }
    check_owner(owner, actual_owner)?;
    Ok(source)
}

async fn select(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<Kind>,
    Path((owner, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    require_owner(&mut tx, kind, &owner, false).await?;
    let source = if let Some(poster) = find_upload(&mut tx, kind, &id).await? {
        check_owner(&owner, &poster.owner_id)?;
        shared::mark_selected(&mut tx, &poster)
            .await
            .map_err(db_error)?;
        None
    } else {
        let source = builtin_for_write(&state, &mut tx, kind, &owner, &id).await?;
        sqlx::query(
            "UPDATE custom_thumbnail SET selected=0 WHERE owner_kind=? AND owner_id=? AND selected",
        )
        .bind(table(kind))
        .bind(&owner)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        Some(source)
    };
    change_choice(&state, &mut tx, kind, &owner, source).await?;
    images::reset_poster_status(&mut tx, table(kind), &owner).await?;
    let source_name = source.map_or("USER_UPLOADED", Builtin::name);
    record_thumbnail_history(&state, &mut tx, kind, &owner, "selected", source_name).await?;
    let event = thumbnail_event(&mut tx, kind, &owner, true, false).await?;
    tx.commit().await.map_err(db_error)?;
    state.events.publish(event);
    Ok(StatusCode::ACCEPTED)
}

async fn delete(
    State(state): State<AppState>,
    current: CurrentUser,
    Extension(kind): Extension<Kind>,
    Path((owner, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    require_owner(&mut tx, kind, &owner, false).await?;
    let Some(poster) = find_upload(&mut tx, kind, &id).await? else {
        builtin_for_write(&state, &mut tx, kind, &owner, &id).await?;
        return Err(bad_request("Only uploaded thumbnails can be deleted"));
    };
    check_owner(&owner, &poster.owner_id)?;
    sqlx::query("DELETE FROM custom_thumbnail WHERE owner_kind=? AND id=?")
        .bind(table(kind))
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if poster.selected {
        change_choice(&state, &mut tx, kind, &owner, None).await?;
        images::reset_poster_status(&mut tx, table(kind), &owner).await?;
        record_thumbnail_history(&state, &mut tx, kind, &owner, "deleted", "USER_UPLOADED").await?;
    }
    let event = thumbnail_event(&mut tx, kind, &owner, poster.selected, true).await?;
    shared::commit_and_remove(&state, tx, vec![poster], vec![event]).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn record_thumbnail_history(
    state: &AppState,
    db: &mut SqliteConnection,
    kind: Kind,
    owner: &str,
    action: &str,
    source: &str,
) -> Result<(), ApiError> {
    match kind {
        Kind::Book => {
            if let Some((series_id, path)) =
                sqlx::query_as::<_, (String, String)>("SELECT series_id, path FROM book WHERE id=?")
                    .bind(owner)
                    .fetch_optional(&mut *db)
                    .await
                    .map_err(db_error)?
            {
                record_history(
                    state,
                    db,
                    "BookThumbnailChanged",
                    Some(owner),
                    &series_id,
                    &[("name", &path), ("action", action), ("source", source)],
                )
                .await
                .map_err(db_error)?;
            }
        }
        Kind::Series => {
            let path: Option<String> = sqlx::query_scalar("SELECT path FROM series WHERE id=?")
                .bind(owner)
                .fetch_optional(&mut *db)
                .await
                .map_err(db_error)?;
            record_history(
                state,
                db,
                "SeriesThumbnailChanged",
                None,
                owner,
                &[
                    ("name", path.as_deref().unwrap_or("")),
                    ("action", action),
                    ("source", source),
                ],
            )
            .await
            .map_err(db_error)?;
        }
    }
    Ok(())
}

pub(super) async fn thumbnail_event(
    db: &mut SqliteConnection,
    kind: Kind,
    owner: &str,
    selected: bool,
    deleted: bool,
) -> Result<Event, ApiError> {
    Ok(match kind {
        Kind::Book => {
            let series: Option<String> =
                sqlx::query_scalar("SELECT series_id FROM book WHERE id=?")
                    .bind(owner)
                    .fetch_optional(db)
                    .await
                    .map_err(db_error)?;
            Event::book_thumbnail(
                owner,
                series.as_deref().unwrap_or_default(),
                selected,
                deleted,
            )
        }
        Kind::Series => Event::series_thumbnail(owner, selected, deleted),
    })
}

async fn change_choice(
    state: &AppState,
    db: &mut SqliteConnection,
    kind: Kind,
    owner: &str,
    source: Option<Builtin>,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO catalog_thumbnail_choice(owner_kind,owner_id,source,revision) VALUES (?,?,?,?)
         ON CONFLICT(owner_kind,owner_id) DO UPDATE SET source=excluded.source,revision=excluded.revision",
    )
    .bind(table(kind))
    .bind(owner)
    .bind(source.map(Builtin::name))
    .bind(state.tsid.next_id())
    .execute(db)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(super) async fn kobo_cover(
    state: &AppState,
    user: &AuthUser,
    id: &str,
) -> Result<Option<Response>, ImageRouteError> {
    let mut db = state.pools.reader.acquire().await.map_err(db_error)?;
    let upload = find_upload(&mut db, Kind::Book, id).await?;
    drop(db);
    if let Some(upload) = upload {
        catalog::require(state, user, Kind::Book, &upload.owner_id).await?;
        return PosterImage::Upload(upload)
            .serve(
                state,
                images::COVER_WIDTH,
                None,
                true,
                &HeaderMap::new(),
                None,
            )
            .await?
            .map(Some)
            .ok_or_else(|| missing().into());
    }

    let Some((source, owner)) = Builtin::from_id(id) else {
        return Ok(None);
    };
    if !super::kobo::local_book(state, owner).await? {
        return Ok(None);
    }
    catalog::require(state, user, Kind::Book, owner).await?;
    let posters = posters(state, Kind::Book, owner).await?;
    let picture = match source {
        Builtin::Generated => generated_book(state, owner).await?,
        Builtin::Sidecar => posters.sidecar.map(PosterImage::Sidecar),
    }
    .ok_or_else(missing)?;
    picture
        .serve(
            state,
            images::COVER_WIDTH,
            posters.choice.revision,
            true,
            &HeaderMap::new(),
            None,
        )
        .await?
        .map(Some)
        .ok_or_else(|| missing().into())
}
