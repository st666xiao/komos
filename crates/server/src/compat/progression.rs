use super::{bad_request, catalog, db_error, missing};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json, Router,
    extract::{Extension, Path, State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, SecondsFormat, Utc};
use komga_core::{AppError, AuthUser, events::Event};
use serde::{Deserialize, Serialize};

pub(super) const CONTENT_TYPE: &str = "application/vnd.readium.progression+json";

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/books/{id}/progression", get(read).put(write))
}

#[derive(Deserialize, Serialize)]
pub(super) struct Progression {
    pub(super) modified: String,
    pub(super) device: Device,
    pub(super) locator: Locator,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Device {
    pub(super) id: String,
    pub(super) name: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Locator {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) href: String,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    pub(super) kind: String,
    #[serde(default, skip_serializing_if = "missing_text")]
    pub(super) title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) locations: Option<Locations>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) text: Option<LocatorText>,
    #[serde(default, skip_serializing_if = "missing_text")]
    pub(super) kobo_span: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Locations {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) fragments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) position: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) progression: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) total_progression: Option<f32>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct LocatorText {
    #[serde(default, skip_serializing_if = "missing_text")]
    before: Option<String>,
    #[serde(default, skip_serializing_if = "missing_text")]
    highlight: Option<String>,
    #[serde(default, skip_serializing_if = "missing_text")]
    after: Option<String>,
}

fn missing_text(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(String::is_empty)
}

#[derive(sqlx::FromRow)]
struct Saved {
    page: i64,
    read_at: String,
    device_id: String,
    device_name: String,
    locator_json: Option<String>,
    file_name: Option<String>,
    media_type: Option<String>,
}

pub(super) async fn read(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    catalog::require(&state, &user, catalog::Kind::Book, &id).await?;
    let saved: Option<Saved> = sqlx::query_as(
        "SELECT r.page,r.read_at,r.device_id,r.device_name,r.locator_json,p.file_name,p.media_type
         FROM read_progress r LEFT JOIN media m ON m.book_id=r.book_id
         LEFT JOIN book_page p ON p.book_id=r.book_id AND p.page_number=r.page
         AND m.media_type IN ('application/zip', 'application/x-rar-compressed',
             'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5')
         WHERE r.book_id=? AND r.user_id=?",
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let Some(saved) = saved else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let locator = if let Some(json) = saved.locator_json {
        let locator: Locator = serde_json::from_str(&json).map_err(super::json_error)?;
        // Rescans and page deletion can reset the legacy page position.
        if let Some(locations) = locator.locations.as_ref()
            && locations
                .position
                .is_some_and(|position| position != saved.page)
            && saved.file_name.is_some()
        {
            saved_locator(saved.page, saved.file_name, saved.media_type)
        } else {
            locator
        }
    } else {
        saved_locator(saved.page, saved.file_name, saved.media_type)
    };
    let modified = parse_modified(&saved.read_at)
        .map(|date| date.to_rfc3339_opts(SecondsFormat::AutoSi, true))
        .unwrap_or(saved.read_at);
    Ok((
        [(header::CONTENT_TYPE, CONTENT_TYPE)],
        Json(Progression {
            modified,
            device: Device {
                id: saved.device_id,
                name: saved.device_name,
            },
            locator,
        }),
    )
        .into_response())
}

fn saved_locator(page: i64, file_name: Option<String>, media_type: Option<String>) -> Locator {
    match (file_name, media_type) {
        (Some(href), Some(kind)) => Locator {
            href,
            kind,
            locations: Some(Locations {
                position: Some(page),
                ..Locations::default()
            }),
            ..Locator::default()
        },
        _ => Locator::default(),
    }
}

pub(super) async fn write(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    payload: Result<Json<Progression>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    catalog::require(&state, &user, catalog::Kind::Book, &id).await?;
    let Json(input) = payload.map_err(|_| bad_request("Invalid progression"))?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    store(&mut tx, &id, &user.id, input).await?;
    tx.commit().await.map_err(db_error)?;
    state.events.publish(Event::progress(&id, &user.id, false));
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn store(
    db: &mut sqlx::SqliteConnection,
    id: &str,
    user_id: &str,
    mut input: Progression,
) -> Result<(), ApiError> {
    let modified_at =
        parse_modified(&input.modified).ok_or_else(|| bad_request("Invalid progression date"))?;
    let last: Option<String> =
        sqlx::query_scalar("SELECT read_at FROM read_progress WHERE book_id=? AND user_id=?")
            .bind(id)
            .bind(user_id)
            .fetch_optional(&mut *db)
            .await
            .map_err(db_error)?;
    if last
        .and_then(|date| parse_modified(&date))
        .is_some_and(|last| modified_at <= last)
    {
        return Err(AppError::Conflict("Progression is older than existing".into()).into());
    }
    let media: Option<(Option<String>, i64)> =
        sqlx::query_as("SELECT media_type,page_count FROM media WHERE book_id=?")
            .bind(id)
            .fetch_optional(&mut *db)
            .await
            .map_err(db_error)?;
    let (kind, total) = media.ok_or_else(missing)?;
    let (page, completed) = match kind.as_deref() {
        Some(komga_archive::epub::MIME) => {
            match_epub_locator(db, id, total, &mut input.locator).await?
        }
        Some(
            "application/pdf"
            | "application/zip"
            | "application/x-rar-compressed"
            | "application/x-rar-compressed; version=4"
            | "application/x-rar-compressed; version=5",
        ) => {
            let page = input
                .locator
                .locations
                .as_ref()
                .and_then(|location| location.position)
                .filter(|page| (1..=total).contains(page))
                .ok_or_else(|| bad_request("Page argument is outside the book"))?;
            (page, page == total)
        }
        _ => return Err(bad_request("Media has no profile")),
    };
    let locator = serde_json::to_string(&input.locator).map_err(super::json_error)?;

    sqlx::query(
        "INSERT INTO read_progress(book_id,user_id,page,completed,read_at,device_id,device_name,locator_json)
         VALUES (?,?,?,?,?,?,?,?) ON CONFLICT(book_id,user_id) DO UPDATE SET
         page=excluded.page,completed=excluded.completed,read_at=excluded.read_at,device_id=excluded.device_id,
         device_name=excluded.device_name,locator_json=excluded.locator_json,updated_at=excluded.updated_at",
    ).bind(id).bind(user_id).bind(page).bind(completed).bind(modified_at.to_rfc3339_opts(SecondsFormat::AutoSi, true))
     .bind(input.device.id).bind(input.device.name).bind(locator)
     .execute(&mut *db).await.map_err(db_error)?;
    Ok(())
}

async fn match_epub_locator(
    db: &mut sqlx::SqliteConnection,
    book: &str,
    total: i64,
    locator: &mut Locator,
) -> Result<(i64, bool), ApiError> {
    use komga_archive::epub;
    let href = locator.href.split('#').next().unwrap_or_default();
    let href = epub::decode_href(href)
        .filter(|href| epub::safe_name(href))
        .ok_or_else(|| bad_request("Invalid EPUB resource"))?;
    let locations = locator
        .locations
        .as_mut()
        .ok_or_else(|| bad_request("location.progression is required"))?;
    let progression = locations
        .progression
        .ok_or_else(|| bad_request("location.progression is required"))?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM epub_resource WHERE book_id=? AND file_name=?)",
    )
    .bind(book)
    .bind(&href)
    .fetch_one(&mut *db)
    .await
    .map_err(db_error)?;
    if !exists {
        return Err(bad_request("Resource does not exist in book"));
    }
    let extension = super::epub::load_extension(db, book)
        .await?
        .ok_or_else(|| bad_request("Epub extension not found"))?;
    let matches: Vec<_> = extension
        .positions
        .iter()
        .filter(|position| position.href == href)
        .collect();
    let matched = if extension.fixed && matches.len() == 1 {
        matches.first().copied()
    } else if let Some(exact) = matches
        .iter()
        .find(|position| position.locations.progression == progression)
    {
        Some(*exact)
    } else {
        let before = matches
            .iter()
            .filter(|position| position.locations.progression < progression)
            .max_by_key(|position| position.locations.position);
        let after = matches
            .iter()
            .filter(|position| position.locations.progression > progression)
            .min_by_key(|position| position.locations.position);
        before
            .zip(after)
            .filter(|(before, after)| before.locations.position <= after.locations.position)
            .map(|(before, _)| *before)
    }
    .ok_or_else(|| bad_request("Invalid progression"))?;
    let progress = matched.locations.total_progression;
    locator.kind.clone_from(&matched.media_type);
    if locator.kobo_span.is_none() {
        locator.kobo_span.clone_from(&matched.kobo_span);
    }
    locations.total_progression = Some(progress);
    Ok((
        f64::from(total as f32 * progress).round() as i64,
        progress >= 0.99,
    ))
}

fn parse_modified(date: &str) -> Option<DateTime<Utc>> {
    let date = match date.split_once('[') {
        Some((date, zone)) if zone.ends_with(']') && zone.len() > 1 => date,
        Some(_) => return None,
        None => date,
    };
    DateTime::parse_from_rfc3339(date)
        .ok()
        .map(|date| date.with_timezone(&Utc))
}
