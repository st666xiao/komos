use super::{Client, local_book, metadata, proxy};
use crate::{
    compat::{bad_request, catalog, db_error, epub, json_error, missing, progression},
    error::ApiError,
    state::AppState,
};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{OriginalUri, Path, State},
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
};
use komga_core::events::Event;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::SqliteConnection;

#[derive(sqlx::FromRow)]
struct Progress {
    completed: bool,
    locator_json: Option<String>,
    created_at: String,
    updated_at: String,
}

pub(super) async fn saved(
    db: &mut SqliteConnection,
    id: &str,
    user: &str,
) -> Result<Option<Value>, ApiError> {
    let saved: Option<Progress> = sqlx::query_as(
        "SELECT completed,locator_json,created_at,updated_at FROM read_progress WHERE book_id=? AND user_id=?",
    ).bind(id).bind(user).fetch_optional(db).await.map_err(db_error)?;
    saved.map(|progress| {
        let modified = &progress.updated_at;
        let mut bookmark = json!({"LastModified": modified});
        if let Some(locator) = progress.locator_json {
            let locator: progression::Locator = serde_json::from_str(&locator).map_err(json_error)?;
            bookmark["Location"] = json!({"Source": locator.href, "Value": locator.kobo_span, "Type": "KoboSpan"});
            if let Some(locations) = locator.locations {
                if let Some(percent) = locations.total_progression {
                    bookmark["ProgressPercent"] = json!(percent * 100.0);
                }
                if let Some(percent) = locations.progression {
                    bookmark["ContentSourceProgressPercent"] = json!(percent * 100.0);
                }
            }
        }
        Ok(json!({
            "Created": progress.created_at, "CurrentBookmark": bookmark,
            "EntitlementId": id, "LastModified": modified, "PriorityTimestamp": modified,
            "Statistics": {"LastModified": modified},
            "StatusInfo": {"LastModified": modified,
                "Status": if progress.completed {"Finished"} else {"Reading"}, "TimesStartedReading": 1},
        }))
    }).transpose()
}

pub(super) async fn get(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((_key, id)): Path<(String, String)>,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if client.store.is_some() && !local_book(&state, &id).await? {
        return Ok(proxy::relay(&client, Method::GET, uri, &headers, Bytes::new()).await);
    }
    catalog::require(&state, client.user(), catalog::Kind::Book, &id).await?;
    let mut db = state.pools.reader.begin().await.map_err(db_error)?;
    let created: String = sqlx::query_scalar("SELECT created_at FROM book WHERE id=?")
        .bind(&id)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let reading_state = saved(&mut db, &id, &client.user().id)
        .await?
        .unwrap_or_else(|| metadata::empty_reading_state(&id, &created));
    Ok(Json(json!([reading_state])).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Update {
    #[serde(default)]
    reading_states: Vec<ReadingState>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ReadingState {
    last_modified: String,
    current_bookmark: Bookmark,
    status_info: StatusInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Bookmark {
    location: Option<Location>,
    content_source_progress_percent: Option<f32>,
    progress_percent: Option<f32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Location {
    source: String,
    #[serde(rename = "Type", default = "kobo_span_type")]
    kind: Option<String>,
    value: Option<String>,
}

fn kobo_span_type() -> Option<String> {
    Some("KoboSpan".into())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StatusInfo {
    status: Status,
}

#[derive(Deserialize)]
enum Status {
    ReadyToRead,
    Reading,
    Finished,
}

pub(super) async fn put(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((_key, id)): Path<(String, String)>,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let Update { reading_states } =
        serde_json::from_slice(&body).map_err(|_| bad_request("Invalid Kobo reading state"))?;
    if client.store.is_some() && !local_book(&state, &id).await? {
        return Ok(proxy::relay(&client, Method::PUT, uri, &headers, body).await);
    }
    catalog::require(&state, client.user(), catalog::Kind::Book, &id).await?;
    let update = reading_states
        .into_iter()
        .next()
        .ok_or_else(|| bad_request("ReadingStates is empty"))?;
    let (Some(location), Some(percent)) = (
        update.current_bookmark.location,
        update.current_bookmark.content_source_progress_percent,
    ) else {
        return Err(bad_request(
            "Location and ContentSourceProgressPercent are required",
        ));
    };
    let mut tx = state
        .pools
        .writer
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let locator = if matches!(update.status_info.status, Status::Finished) {
        let extension = epub::load_extension(&mut tx, &id)
            .await?
            .ok_or_else(|| bad_request("Epub extension not found"))?;
        let last = extension
            .positions
            .into_iter()
            .last()
            .ok_or_else(|| bad_request("Epub positions not found"))?;
        progression::Locator {
            href: last.href,
            kind: last.media_type,
            kobo_span: last.kobo_span,
            locations: Some(progression::Locations {
                position: i64::try_from(last.locations.position).ok(),
                progression: Some(last.locations.progression),
                total_progression: Some(last.locations.total_progression),
                ..Default::default()
            }),
            ..Default::default()
        }
    } else {
        progression::Locator {
            href: location.source,
            kind: "application/xhtml+xml".into(),
            kobo_span: location
                .kind
                .filter(|kind| kind.eq_ignore_ascii_case("kobospan"))
                .and(location.value),
            locations: Some(progression::Locations {
                progression: Some(percent / 100.0),
                total_progression: update
                    .current_bookmark
                    .progress_percent
                    .map(|percent| percent / 100.0),
                ..Default::default()
            }),
            ..Default::default()
        }
    };
    let input = progression::Progression {
        modified: update.last_modified,
        device: progression::Device {
            id: client.key.id.clone(),
            name: client.key.comment.clone(),
        },
        locator,
    };
    let (result, statistics) = if progression::store(&mut tx, &id, &client.user().id, input)
        .await
        .is_ok()
    {
        tx.commit().await.map_err(db_error)?;
        state
            .events
            .publish(Event::progress(&id, &client.user().id, false));
        ("Success", "Ignored")
    } else {
        ("Failure", "Failure")
    };
    Ok(Json(json!({
        "RequestResult": result, "UpdateResults": [{
            "EntitlementId": id, "CurrentBookmarkResult": {"Result": result},
            "StatisticsResult": {"Result": statistics}, "StatusInfoResult": {"Result": result},
        }],
    }))
    .into_response())
}
