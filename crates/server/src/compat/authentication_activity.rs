use super::{catalog::Page, db_error, missing, query::Params};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Path, RawQuery, State},
};
use komga_core::{AppError, AuthUser};
use serde_json::Value;
use sqlx::{QueryBuilder, Sqlite};

const SELECT_EVENTS: &str = "SELECT json_object(
    'userId',user_id,'email',email,'apiKeyId',api_key_id,'apiKeyComment',api_key_comment,
    'ip',ip,'userAgent',user_agent,'success',json(CASE WHEN success THEN 'true' ELSE 'false' END),
    'error',error,'dateTime',strftime('%Y-%m-%dT%H:%M:%SZ',date_time),'source',source
) FROM authentication_activity";

pub(super) async fn own(
    State(state): State<AppState>,
    CurrentUser { user, .. }: CurrentUser,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    page(&state, Some(&user), Params::parse(raw)).await
}

pub(super) async fn all(
    State(state): State<AppState>,
    current: CurrentUser,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    page(&state, None, Params::parse(raw)).await
}

pub(super) async fn latest(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    if current.user.id != id {
        current.require_admin()?;
    }
    let user = state
        .auth_repo
        .find_by_id(&id)
        .await?
        .ok_or_else(missing)?
        .user;
    let mut query = QueryBuilder::new(SELECT_EVENTS);
    by_user(&mut query, &user);
    if let Some(key_id) = Params::parse(raw).repeated("apikey_id").first() {
        query.push(" AND api_key_id=").push_bind(key_id.to_owned());
    }
    let row = query
        .push(" ORDER BY date_time DESC,id DESC LIMIT 1")
        .build_query_scalar::<String>()
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    serde_json::from_str(&row)
        .map(Json)
        .map_err(super::json_error)
}

fn by_user(query: &mut QueryBuilder<'_, Sqlite>, user: &AuthUser) {
    query
        .push(" WHERE (user_id=")
        .push_bind(user.id.clone())
        .push(" OR email=")
        .push_bind(user.email.clone())
        .push(")");
}

async fn page(
    state: &AppState,
    user: Option<&AuthUser>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let paging = params.pagination()?;
    let number = if paging.unpaged {
        0
    } else {
        i64::from(paging.page)
    };
    let size = i64::from(paging.size.unwrap_or(20));
    let mut query = QueryBuilder::new(SELECT_EVENTS);
    let mut count = QueryBuilder::new("SELECT count(*) FROM authentication_activity");
    if let Some(user) = user {
        by_user(&mut query, user);
        by_user(&mut count, user);
    }
    let requested: Vec<_> = params.sort_fields().collect();
    let sorts: Vec<_> = if requested.is_empty() {
        vec![("date_time", true)]
    } else {
        requested
            .into_iter()
            .filter_map(|(key, desc)| {
                let column = match key {
                    "dateTime" => "date_time",
                    "email" => "email",
                    "success" => "success",
                    "ip" => "ip",
                    "error" => "error",
                    "userId" => "user_id",
                    "userAgent" => "user_agent",
                    _ => return None,
                };
                Some((column, desc))
            })
            .collect()
    };
    if !sorts.is_empty() {
        query.push(" ORDER BY ");
        for (column, desc) in &sorts {
            query
                .push(*column)
                .push(if *desc { " DESC," } else { " ASC," });
        }
        query.push("id DESC");
    }
    if !paging.unpaged {
        query
            .push(" LIMIT ")
            .push_bind(size)
            .push(" OFFSET ")
            .push_bind(number * size);
    }
    let mut tx = state.pools.reader.begin().await.map_err(db_error)?;
    let events = query
        .build_query_scalar::<String>()
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let total = if paging.unpaged {
        events.len() as i64
    } else {
        count
            .build_query_scalar::<i64>()
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?
    };
    tx.commit().await.map_err(db_error)?;
    let rows = events
        .into_iter()
        .map(|json| serde_json::from_str(&json))
        .collect::<Result<Vec<_>, _>>()
        .map_err(super::json_error)?;
    Ok(Json(
        Page {
            rows,
            total,
            number,
            size: if paging.unpaged { total.max(20) } else { size },
            sorted: !sorts.is_empty(),
        }
        .json(),
    ))
}

pub(crate) struct Attempt<'a> {
    pub(crate) ip: &'a str,
    pub(crate) headers: &'a axum::http::HeaderMap,
}

pub(crate) enum Credential<'a> {
    RememberMe(&'a AuthUser),
    OAuth2 {
        user: &'a AuthUser,
        source: &'a str,
    },
    Password {
        user_id: Option<&'a str>,
        email: &'a str,
    },
    ApiKey {
        user: &'a AuthUser,
        id: &'a str,
        comment: &'a str,
    },
    RejectedApiKey {
        fingerprint: &'a str,
    },
}

impl Attempt<'_> {
    pub(crate) async fn record(
        &self,
        state: &AppState,
        credential: Credential<'_>,
        error: Option<&str>,
    ) {
        let (user_id, email, key_id, comment, source) = match credential {
            Credential::RememberMe(user) => (
                Some(user.id.as_str()),
                Some(user.email.as_str()),
                None,
                None,
                "RememberMe",
            ),
            Credential::OAuth2 { user, source } => (
                Some(user.id.as_str()),
                Some(user.email.as_str()),
                None,
                None,
                source,
            ),
            Credential::Password { user_id, email } => {
                (user_id, Some(email), None, None, "Password")
            }
            Credential::ApiKey { user, id, comment } => (
                Some(user.id.as_str()),
                Some(user.email.as_str()),
                Some(id),
                Some(comment),
                "ApiKey",
            ),
            Credential::RejectedApiKey { fingerprint } => {
                (None, None, None, Some(fingerprint), "ApiKey")
            }
        };
        let user_agent = self
            .headers
            .get(axum::http::header::USER_AGENT)
            .and_then(|value| value.to_str().ok());
        let result = sqlx::query(
            "INSERT INTO authentication_activity
               (user_id,email,api_key_id,api_key_comment,ip,user_agent,success,error,source)
             VALUES ((SELECT id FROM user WHERE id=?),?,?,?,?,?,?,?,?)",
        )
        .bind(user_id)
        .bind(email)
        .bind(key_id)
        .bind(comment)
        .bind(self.ip)
        .bind(user_agent)
        .bind(error.is_none())
        .bind(error)
        .bind(source)
        .execute(&state.pools.writer)
        .await;
        if let Err(error) = result {
            tracing::warn!(error = %AppError::Database(error.to_string()), "could not record authentication activity");
        }
    }
}
