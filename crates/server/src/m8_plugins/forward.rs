use std::net::SocketAddr;

use axum::body::to_bytes;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header, uri::Authority};
use axum::response::{IntoResponse, Response};
use komga_plugin::manifest::valid_id;

use super::{PluginError, plugins};
use crate::{AppState, auth::CurrentUser, error::ApiError};

pub(super) const PREFIX: &str = "/api/rr/v1/plugins/";
pub(crate) const ROUTE: &str = "/api/rr/v1/plugins/{id}/service/{*path}";
const MAX_REQUEST_BYTES: usize = 2 * 1024 * 1024;

pub(super) async fn proxy(
    State(state): State<AppState>,
    current: Result<CurrentUser, ApiError>,
    request: Request,
) -> Response {
    let mut reply = match current {
        Ok(current) => forward(&state, current, request).await.into_response(),
        Err(error) => error.into_response(),
    };
    reply.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    reply.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    reply
}

async fn forward(
    state: &AppState,
    current: CurrentUser,
    request: Request,
) -> Result<Response, PluginError> {
    if request.method() != Method::GET && !same_origin(state, &request) {
        return Err(PluginError::new(
            StatusCode::FORBIDDEN,
            "cross-origin",
            "Cross-origin service writes are not allowed",
        ));
    }

    let (parts, body) = request.into_parts();
    let (id, raw_target) = parts
        .uri
        .path_and_query()
        .and_then(|target| target.as_str().strip_prefix(PREFIX))
        .and_then(|target| target.split_once('/'))
        .and_then(|(id, rest)| Some((id, rest.strip_prefix("service")?)))
        .filter(|(id, _)| valid_id(id))
        .ok_or_else(|| PluginError::missing("plugin-not-found", "Plugin not found"))?;
    let raw_path = raw_target
        .split_once('?')
        .map_or(raw_target, |(path, _)| path);
    let user = &current.user;
    let client = plugins(state)?
        .service_client(id, user, &parts.method, raw_path)
        .await?;
    let mut types = parts.headers.get_all(header::CONTENT_TYPE).iter();
    let content_type = types.next();
    if types.next().is_some() {
        return Err(PluginError::bad(
            "service-content-type",
            "Expected one Content-Type",
        ));
    }
    let body = to_bytes(body, MAX_REQUEST_BYTES).await.map_err(|error| {
        if std::error::Error::source(&error)
            .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
        {
            PluginError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "service-request-limit",
                "Service request exceeds its size limit",
            )
        } else {
            PluginError::bad("service-body", "Could not read service request")
        }
    })?;
    let upstream = client
        .forward(
            parts.method,
            raw_target,
            content_type,
            body,
            &user.id,
            user.is_admin(),
        )
        .await
        .map_err(|error| match error {
            komga_ext::Error::Timeout(_) => PluginError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "service-timeout",
                "Service request timed out",
            ),
            _ => unavailable(),
        })?;

    let mut types = upstream.headers.get_all(header::CONTENT_TYPE).iter();
    let content_type = types
        .next()
        .and_then(response_type)
        .ok_or_else(unavailable)?;
    if upstream.status.is_informational()
        || upstream.status.is_redirection()
        || types.next().is_some()
    {
        return Err(unavailable());
    }
    Ok((
        upstream.status,
        [(header::CONTENT_TYPE, content_type)],
        upstream.body,
    )
        .into_response())
}

fn unavailable() -> PluginError {
    PluginError::new(
        StatusCode::BAD_GATEWAY,
        "service-upstream",
        "Service request failed",
    )
}

fn response_type(value: &HeaderValue) -> Option<&'static str> {
    let essence = value.to_str().ok()?.split(';').next()?.trim();
    [
        "application/json",
        "image/jpeg",
        "image/png",
        "image/webp",
        "image/gif",
    ]
    .into_iter()
    .find(|allowed| essence.eq_ignore_ascii_case(allowed))
}

fn same_origin(state: &AppState, request: &Request) -> bool {
    let headers = request.headers();
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return !headers
            .get("sec-fetch-site")
            .is_some_and(|site| site == "cross-site" || site == "same-site");
    };
    let Some(origin) = origin
        .to_str()
        .ok()
        .filter(|value| !value.contains('#'))
        .and_then(|value| value.parse::<Uri>().ok())
    else {
        return false;
    };
    if origins.next().is_some()
        || !matches!(
            origin.path_and_query().map(|part| part.as_str()),
            None | Some("/")
        )
    {
        return false;
    }

    let trusted = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|peer| {
            state
                .config
                .auth
                .trusted_proxies
                .iter()
                .any(|net| net.contains(&peer.0.ip().to_canonical()))
        });
    let forwarded = |name| {
        if !trusted {
            return None;
        }
        headers
            .get_all(name)
            .iter()
            .next_back()?
            .to_str()
            .ok()?
            .rsplit(',')
            .next()
            .map(str::trim)
    };
    let scheme = forwarded("x-forwarded-proto")
        .or(request.uri().scheme_str())
        .unwrap_or("http");
    let default_port = match scheme {
        "http" => 80,
        "https" => 443,
        _ => return false,
    };
    let authority = forwarded("x-forwarded-host")
        .or_else(|| request.uri().authority().map(Authority::as_str))
        .or_else(|| {
            headers
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
        })
        .and_then(|host| host.parse::<Authority>().ok());
    let (Some(authority), Some(origin_authority)) = (authority, origin.authority()) else {
        return false;
    };
    let port = |authority: &Authority| {
        let host = authority.host();
        if host.is_empty() || authority.as_str().contains('@') {
            return None;
        }
        if authority.as_str() == host {
            Some(default_port)
        } else {
            authority.port_u16()
        }
    };
    origin.scheme_str() == Some(scheme)
        && origin_authority
            .host()
            .eq_ignore_ascii_case(authority.host())
        && port(origin_authority).is_some_and(|origin_port| Some(origin_port) == port(&authority))
}
