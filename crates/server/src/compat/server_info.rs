use super::{
    catalog::{self, Page},
    db_error, forbidden,
    query::Params,
};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Extension, OriginalUri, RawQuery, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use chrono::{DateTime, SecondsFormat, Utc};
use komga_core::AuthUser;
use serde_json::{Value, json};
use std::time::SystemTime;

pub(super) async fn history(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let params = Params::parse(raw);
    let page = params.pageable();
    let size = i64::from(page.size.unwrap_or(20));
    let number = i64::from(page.page);
    let mut fields = params.sort_fields().peekable();
    let mut query = catalog::scoped(&user);
    query.push(", visible AS NOT MATERIALIZED (SELECT e.* FROM historical_event e");
    if catalog::has_content_restrictions(&state, &user).await? {
        query.push(
            " WHERE (e.series_id IS NULL OR EXISTS(
                 SELECT 1 FROM series_scope s WHERE s.id=e.series_id))
               AND (e.book_id IS NULL OR EXISTS(
                 SELECT 1 FROM book b JOIN series_scope s ON s.id=b.series_id WHERE b.id=e.book_id))",
        );
    }
    query.push("), selected AS MATERIALIZED (SELECT e.* FROM visible e ORDER BY ");
    let mut sorted = fields.peek().is_none();
    if sorted {
        query.push("e.timestamp DESC,");
    }
    for (key, descending) in fields {
        let column = match key {
            "timestamp" => "e.timestamp",
            "type" => "e.type",
            "bookId" => "e.book_id",
            "seriesId" => "e.series_id",
            _ => continue,
        };
        sorted = true;
        query.push(column);
        if descending {
            query.push(" DESC");
        }
        query.push(",");
    }
    query
        .push("e.id LIMIT ")
        .push_bind(size)
        .push(" OFFSET ")
        .push_bind(number * size)
        .push(
            ") SELECT (SELECT count(*) FROM visible),
                (SELECT json_group_array(json_object(
                    'id',e.id, 'type',e.type, 'timestamp',e.timestamp,
                    'bookId',e.book_id, 'seriesId',e.series_id,
                    'properties', json((SELECT json_group_object(p.key,p.value)
                      FROM historical_event_property p WHERE p.event_id=e.id))))
                 FROM selected e)",
        );
    let (total, data): (i64, String) = query
        .build_query_as()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(Json(
        Page {
            rows: serde_json::from_str(&data).map_err(super::json_error)?,
            total,
            number,
            size,
            sorted,
        }
        .json(),
    ))
}

pub(super) async fn offline_feed(
    Extension(user): Extension<AuthUser>,
    OriginalUri(uri): OriginalUri,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let now: DateTime<Utc> = SystemTime::now().into();
    Ok((
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({
            "timestamp": now.to_rfc3339_opts(SecondsFormat::Millis, false),
            "status": 500,
            "error": "Internal Server Error",
            "message": "Remote feed unavailable in offline mode",
            "path": uri.path(),
        })),
    ))
}

pub(super) async fn oauth_providers(State(state): State<AppState>) -> Json<Value> {
    Json(Value::Array(
        state
            .config
            .oauth2
            .providers
            .iter()
            .map(|provider| json!({"name": provider.name, "registrationId": provider.id}))
            .collect(),
    ))
}

pub(super) async fn actuator_info(
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let os = match std::env::consts::OS {
        "macos" => "Mac OS X",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        other => other,
    };
    Ok(Json(json!({
        "git": {
            "branch": option_env!("KOMGA_RS_GIT_BRANCH").unwrap_or("unknown"),
            "commit": {
                "id": option_env!("KOMGA_RS_GIT_COMMIT").unwrap_or("unknown"),
                "time": option_env!("KOMGA_RS_GIT_COMMIT_TIME").unwrap_or("unknown"),
            },
        },
        "build": {
            "artifact": "komga",
            "name": "komga",
            "group": "komga",
            "version": env!("CARGO_PKG_VERSION"),
        },
        // Retain the upstream schema for legacy clients. This server has no JVM.
        "java": {
            "version": "",
            "vendor": {"name": "", "version": ""},
            "runtime": {"name": "", "version": ""},
            "jvm": {"name": "", "vendor": "", "version": ""},
        },
        "os": {"name":os, "version":"unknown", "arch":arch},
    })))
}

pub(super) async fn actuator_health() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "application/vnd.spring-boot.actuator.v3+json",
        )],
        r#"{"status":"UP"}"#,
    )
}
