use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use komga_core::{AppError, AuthUser, events::Event};
use serde_json::Value;
use std::{convert::Infallible, time::Duration};

use crate::{
    AppState,
    auth::{AuthSource, CurrentUser, sha256_hex, unix_now_secs},
    compat::{
        catalog::{self, Kind},
        db_error, references,
    },
    error::ApiError,
};

const HEARTBEAT: Duration = Duration::from_secs(15);

pub(crate) async fn events(State(state): State<AppState>, current: CurrentUser) -> Response {
    let user_id = current.user.id.clone();
    let revision = current.user.auth_revision;
    let session = match current.source {
        AuthSource::SessionCookie { token } => Some(sha256_hex(&token)),
        _ => None,
    };
    let Some(subscription) = state
        .events
        .subscribe(current.user.clone(), session.clone())
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // Close a registration that raced with logout or account changes.
    let user = if let Some(session) = session {
        state
            .auth_repo
            .find_user_by_session(&session, unix_now_secs())
            .await
            .map(|result| result.map(|(user, _)| user))
    } else {
        state
            .auth_repo
            .find_by_id(&user_id)
            .await
            .map(|result| result.map(|record| record.user))
    };
    let user = match user {
        Ok(Some(user)) if !user.disabled && user.auth_revision == revision => user,
        Ok(_) => return ApiError(AppError::Unauthorized("Session expired".into())).into_response(),
        Err(err) => return ApiError(err).into_response(),
    };
    let restricted = match catalog::has_content_restrictions(&state, &user).await {
        Ok(restricted) => restricted,
        Err(error) => return error.into_response(),
    };

    let mut heartbeat =
        tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let stream = stream::unfold(
        (subscription, heartbeat, state, user),
        move |(mut subscription, mut heartbeat, state, user)| async move {
            let frame = loop {
                let event = tokio::select! {
                    biased;
                    _ = heartbeat.tick() => break ":heartbeat\n\n".to_owned(),
                    event = subscription.recv() => event?,
                };
                if !restricted {
                    break format!("event:{}\ndata:{}\n\n", event.name, event.data);
                }
                match restricted_event(&state, &user, &event).await {
                    Ok(Some(data)) => break format!("event:{}\ndata:{}\n\n", event.name, data),
                    Ok(None) | Err(ApiError(AppError::Forbidden(_) | AppError::NotFound(_))) => {}
                    Err(_) => {
                        tracing::warn!("could not check SSE content visibility");
                        return None;
                    }
                }
            };
            Some((
                Ok::<_, Infallible>(frame),
                (subscription, heartbeat, state, user),
            ))
        },
    );
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

async fn restricted_event(
    state: &AppState,
    user: &AuthUser,
    event: &Event,
) -> Result<Option<Value>, ApiError> {
    for (key, kind) in [("bookId", Kind::Book), ("seriesId", Kind::Series)] {
        if let Some(id) = event.data[key].as_str() {
            catalog::require(state, user, kind, id).await?;
        }
    }
    for (key, collection) in [("seriesIds", true), ("bookIds", false)] {
        if let Some(ids) = event.data[key].as_array() {
            let mut query = catalog::scoped(user);
            query
                .push(" SELECT member.value FROM json_each(")
                .push_bind(event.data[key].to_string())
                .push(") member WHERE ");
            if collection {
                query.push("EXISTS(SELECT 1 FROM series_scope s WHERE s.id=member.value)");
            } else {
                query
                    .push(
                        "EXISTS(SELECT 1 FROM book b CROSS JOIN viewer v
                            WHERE b.id=member.value AND EXISTS(
                                SELECT 1 FROM series_scope s WHERE s.id=b.series_id
                            ) AND ",
                    )
                    .push(catalog::BOOK_LIBRARY_ACCESS)
                    .push(")");
            }
            let visible: Vec<String> = query
                .push(" ORDER BY member.key")
                .build_query_scalar()
                .fetch_all(&state.pools.reader)
                .await
                .map_err(db_error)?;
            if visible.is_empty() {
                return Ok(None);
            }
            let mut data = event.data.clone();
            if visible.len() != ids.len() {
                data[key] = serde_json::json!(visible);
            }
            return Ok(Some(data));
        }
    }
    for (key, collection) in [("collectionId", true), ("readListId", false)] {
        if let Some(id) = event.data[key].as_str() {
            references::group_detail(state, user, id, collection).await?;
        }
    }
    Ok(Some(event.data.clone()))
}
