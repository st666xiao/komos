use super::{Client, SYNC_TOKEN};
use crate::{compat::db_error, error::ApiError, state::AppState};
use axum::{
    Json,
    body::Bytes,
    extract::OriginalUri,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use std::sync::OnceLock;

const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Store {
    origin: String,
    http: reqwest::Client,
}

impl Store {
    fn production() -> Option<Self> {
        static CLIENT: OnceLock<Option<Store>> = OnceLock::new();
        CLIENT
            .get_or_init(|| {
                Some(Store {
                    origin: "https://storeapi.kobo.com".into(),
                    http: crate::auth::oauth2::http_client().ok()?,
                })
            })
            .clone()
    }

    pub(super) async fn configured(
        state: &AppState,
        test_store: Option<Self>,
    ) -> Result<Option<Self>, ApiError> {
        let enabled: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM server_setting WHERE key='KOBO_PROXY' AND lower(value) IN ('true','1'))",
        )
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
        if !enabled {
            return Ok(None);
        }
        Ok(test_store.or_else(Self::production))
    }

    pub(super) async fn send(
        &self,
        client: &Client,
        method: Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: Bytes,
        raw_sync_token: Option<&str>,
    ) -> Result<Reply, StatusCode> {
        let suffix = uri
            .path()
            .strip_prefix(&client.prefix)
            .ok_or(StatusCode::BAD_GATEWAY)?;
        let mut url = url::Url::parse(&format!(
            "{}{}",
            self.origin,
            if suffix.is_empty() { "/" } else { suffix }
        ))
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
        url.set_query(uri.query());
        let mut outgoing = HeaderMap::new();
        for (name, value) in headers {
            if name == SYNC_TOKEN {
                continue;
            }
            let allowed = match *name {
                header::AUTHORIZATION => value
                    .to_str()
                    .ok()
                    .and_then(|v| v.split_once(' '))
                    .is_some_and(|(kind, token)| {
                        kind.eq_ignore_ascii_case("bearer")
                            && !token.is_empty()
                            && Some(token.trim()) != client.prefix.rsplit('/').next()
                    }),
                header::USER_AGENT
                | header::ACCEPT
                | header::ACCEPT_LANGUAGE
                | header::CONTENT_TYPE => true,
                _ => name.as_str().starts_with("x-kobo-"),
            };
            if allowed {
                outgoing.append(name.clone(), value.clone());
            }
        }
        if let Some(token) = raw_sync_token.filter(|s| !s.trim().is_empty()) {
            outgoing.insert(
                SYNC_TOKEN,
                token.parse().map_err(|_| StatusCode::BAD_GATEWAY)?,
            );
        }
        let request = self.http.request(method, url).headers(outgoing);
        let request = if body.is_empty() {
            request
        } else {
            request.body(body)
        };
        let mut reply = request.send().await.map_err(transport_status)?;
        let status = reply.status();
        if !status.is_success() {
            return Err(if status.is_client_error() || status.is_server_error() {
                status
            } else {
                StatusCode::BAD_GATEWAY
            });
        }
        if reply
            .content_length()
            .is_some_and(|size| size > MAX_RESPONSE as u64)
        {
            return Err(StatusCode::BAD_GATEWAY);
        }
        let mut headers = HeaderMap::new();
        for (name, value) in reply.headers() {
            if name.as_str().starts_with("x-kobo-") {
                headers.append(name.clone(), value.clone());
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(transport_status)? {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return Err(StatusCode::BAD_GATEWAY);
            }
            bytes.extend_from_slice(&chunk);
        }
        let json = if bytes.is_empty() {
            None
        } else {
            Some(serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_GATEWAY)?)
        };
        Ok(Reply {
            status,
            headers,
            json,
        })
    }
}

fn transport_status(error: reqwest::Error) -> StatusCode {
    if error.is_timeout() {
        StatusCode::GATEWAY_TIMEOUT
    } else {
        StatusCode::BAD_GATEWAY
    }
}

pub(super) struct Reply {
    status: StatusCode,
    pub headers: HeaderMap,
    pub json: Option<Value>,
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let mut response = self
            .json
            .map_or_else(|| ().into_response(), |value| Json(value).into_response());
        *response.status_mut() = self.status;
        response.headers_mut().extend(self.headers);
        response
    }
}

pub(super) async fn relay(
    client: &Client,
    method: Method,
    uri: OriginalUri,
    headers: &HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &client.store else {
        return Json(serde_json::json!({})).into_response();
    };
    store
        .send(client, method, &uri.0, headers, body, None)
        .await
        .into_response()
}

#[cfg(test)]
mod tests;
