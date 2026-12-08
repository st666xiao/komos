use super::progression::{self, Device, Locations, Locator, Progression};
use super::{bad_request, catalog, db_error};
use crate::{auth, error::ApiError, state::AppState};
use axum::{
    Extension, Json, Router,
    extract::{Path, Request, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::Utc;
use komga_archive::epub;
use komga_core::{AppError, AuthUser, events::Event};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqliteConnection;
use std::collections::HashSet;

const SYNC_JSON: &str = "application/vnd.koreader.v1+json";

pub(super) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/koreader/users/auth", get(authorize))
        .route("/koreader/syncs/progress/{hash}", get(read))
        .route("/koreader/syncs/progress", put(write))
        .route_layer(middleware::from_fn_with_state(state, authenticate))
        .route("/koreader/users/create", post(register))
}

async fn authenticate(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    match auth::koreader_user(&state, &parts).await {
        Ok(user) => {
            parts.extensions.insert(user);
            next.run(Request::from_parts(parts, body)).await
        }
        Err(error) => error.into_response(),
    }
}

async fn register() -> ApiError {
    AppError::Forbidden("User creation is disabled".into()).into()
}

fn json_response(headers: &HeaderMap, payload: impl Serialize) -> Response {
    let media_type = if headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(',').next().is_some_and(|first| {
                first
                    .split(';')
                    .next()
                    .is_some_and(|kind| kind.trim() == SYNC_JSON)
            })
        }) {
        SYNC_JSON
    } else {
        "application/json"
    };
    ([(header::CONTENT_TYPE, media_type)], Json(payload)).into_response()
}

async fn authorize(headers: HeaderMap) -> Response {
    json_response(&headers, json!({"authorized":"OK"}))
}

#[derive(Deserialize, Serialize)]
struct DocumentProgress {
    document: String,
    percentage: f32,
    progress: String,
    device: String,
    device_id: String,
}

struct Book {
    id: String,
    kind: Option<String>,
    pages: i64,
}

async fn book(db: &mut SqliteConnection, user: &AuthUser, hash: &str) -> Result<Book, ApiError> {
    let mut query = catalog::scoped(user);
    query
        .push(
            " SELECT b.id,m.media_type,coalesce(m.page_count,0) FROM book b
          LEFT JOIN media m ON m.book_id=b.id CROSS JOIN viewer v
          WHERE b.file_hash_koreader<>'' AND b.file_hash_koreader=",
        )
        .push_bind(hash)
        .push(" AND b.deleted_at IS NULL AND b.series_id IN (SELECT id FROM series_scope) AND ")
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push(" LIMIT 2");
    let books: Vec<(String, Option<String>, i64)> = query
        .build_query_as()
        .fetch_all(db)
        .await
        .map_err(db_error)?;
    match books.len() {
        0 => Err(AppError::NotFound("Book not found".into()).into()),
        1 => {
            let (id, kind, pages) = books.into_iter().next().expect("one book");
            Ok(Book { id, kind, pages })
        }
        _ => Err(AppError::Conflict("More than 1 book found with the same hash".into()).into()),
    }
}

async fn epub_hrefs(db: &mut SqliteConnection, id: &str) -> Result<Vec<String>, ApiError> {
    let mut seen = HashSet::new();
    let extension = super::epub::load_extension(db, id)
        .await?
        .ok_or_else(|| bad_request("Epub extension not found"))?;
    Ok(extension
        .positions
        .into_iter()
        .filter_map(|position| seen.insert(position.href.clone()).then_some(position.href))
        .collect())
}

async fn read(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(hash): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let mut tx = state.pools.reader.begin().await.map_err(db_error)?;
    let book = book(&mut tx, &user, &hash).await?;
    let value: Option<(i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT page,device_name,device_id,locator_json FROM read_progress WHERE book_id=? AND user_id=?",
    ).bind(&book.id).bind(&user.id).fetch_optional(&mut *tx).await.map_err(db_error)?;
    let Some((page, device, device_id, locator)) = value else {
        return Ok(StatusCode::OK.into_response());
    };
    let locator: Option<Locator> = locator
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(super::json_error)?;
    let progress = match book.kind.as_deref() {
        Some(epub::MIME) => {
            let href = locator.as_ref().map(|saved| saved.href.as_str());
            let number = epub_hrefs(&mut tx, &book.id)
                .await?
                .iter()
                .position(|resource| Some(resource.as_str()) == href)
                .map_or(0, |index| index + 1);
            format!("/body/DocFragment[{number}].0")
        }
        Some(
            "application/pdf"
            | "application/zip"
            | "application/x-rar-compressed"
            | "application/x-rar-compressed; version=4"
            | "application/x-rar-compressed; version=5",
        ) => page.to_string(),
        _ => return Err(AppError::NotFound("Book has no media profile".into()).into()),
    };
    let percentage = locator
        .filter(|saved| !saved.href.is_empty() && !saved.kind.is_empty())
        .and_then(|saved| saved.locations)
        .and_then(|locations| locations.total_progression)
        .unwrap_or_else(|| {
            if book.pages > 0 {
                page as f32 / book.pages as f32
            } else {
                0.0
            }
        });
    Ok(json_response(
        &headers,
        DocumentProgress {
            document: hash,
            percentage,
            progress,
            device,
            device_id,
        },
    ))
}

fn resource_index(progress: &str) -> Option<usize> {
    let progress = progress.to_ascii_lowercase();
    let indices = |prefix: &str, suffix: char| {
        progress.match_indices(prefix).find_map(|(start, _)| {
            let digits = progress[start + prefix.len()..].split_once(suffix)?.0;
            if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
                return None;
            }
            digits.parse::<usize>().ok()
        })
    };
    if let Some(number) = indices("docfragment[", ']') {
        return number.checked_sub(1);
    }
    if progress.contains("docfragment/") {
        return Some(0);
    }
    indices("#_doc_fragment_", '_')
}

async fn write(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    payload: Result<Json<DocumentProgress>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(input) = payload.map_err(|_| bad_request("Invalid KOReader progress"))?;
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let book = book(&mut tx, &user, &input.document).await?;
    let mut locations = Locations::default();
    let mut locator = Locator::default();
    if book.kind.as_deref() == Some(epub::MIME) {
        let index =
            resource_index(&input.progress).ok_or_else(|| bad_request("Invalid EPUB location"))?;
        locator.href = epub_hrefs(&mut tx, &book.id)
            .await?
            .into_iter()
            .nth(index)
            .ok_or_else(|| bad_request("Invalid EPUB resource index"))?;
        locator.kind = "application/xhtml+xml".into();
        locations.progression = Some(0.0);
        locations.total_progression = Some(input.percentage);
    } else {
        locations.position = Some(
            input
                .progress
                .parse()
                .map_err(|_| bad_request("Invalid page number"))?,
        );
    }
    locator.locations = Some(locations);
    progression::store(
        &mut tx,
        &book.id,
        &user.id,
        Progression {
            modified: Utc::now().to_rfc3339(),
            device: Device {
                id: input.device_id,
                name: input.device,
            },
            locator,
        },
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    state
        .events
        .publish(Event::progress(&book.id, &user.id, false));
    Ok(StatusCode::OK)
}
