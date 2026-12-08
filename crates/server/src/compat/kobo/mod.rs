mod kepub;
mod metadata;
mod proxy;
mod reading;
mod sync;
mod token;

use super::{bad_request, catalog, catalog_thumbnails, db_error, query::Params};
use crate::{auth, error::ApiError, images::ImageRouteError, state::AppState};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{ConnectInfo, OriginalUri, Path, RawQuery, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodFilter, get, on, post},
};
use komga_core::{AuthUser, Role, config::oauth2_url};
use serde_json::{Value, json};
use std::{collections::HashMap, net::SocketAddr, sync::Arc};

type Key = Arc<komga_db::auth_repo::ApiKeyIdentity>;
const SYNC_TOKEN: &str = "x-kobo-synctoken";
const SYNC_STATUS: &str = "x-kobo-sync";

#[derive(Clone)]
struct Client {
    key: Key,
    origin: String,
    prefix: String,
    store: Option<proxy::Store>,
    can_convert: bool,
}

impl Client {
    fn user(&self) -> &AuthUser {
        &self.key.user
    }

    fn url(&self, suffix: &str) -> String {
        format!("{}{}/v1/{suffix}", self.origin, self.prefix)
    }
}

pub(super) fn routes(state: AppState) -> Router<AppState> {
    let fallback = || {
        on(
            MethodFilter::GET
                .or(MethodFilter::PUT)
                .or(MethodFilter::POST)
                .or(MethodFilter::DELETE)
                .or(MethodFilter::PATCH),
            catch_all,
        )
    };
    Router::new()
        .route("/kobo/{key}/ping", get(ping).fallback(catch_unhandled))
        .route(
            "/kobo/{key}/v1/initialization",
            get(initialization).fallback(catch_unhandled),
        )
        .route(
            "/kobo/{key}/v1/auth/device",
            post(device).fallback(catch_unhandled),
        )
        .route(
            "/kobo/{key}/v1/library/sync",
            get(sync::library).fallback(catch_unhandled),
        )
        .route(
            "/kobo/{key}/v1/library/{id}/metadata",
            get(book_metadata).fallback(catch_unhandled),
        )
        .route(
            "/kobo/{key}/v1/library/{id}/state",
            get(reading::get)
                .put(reading::put)
                .fallback(catch_unhandled),
        )
        .route(
            "/kobo/{key}/v1/books/{id}/file/epub",
            get(download).fallback(catch_unhandled),
        )
        .route(
            "/kobo/{key}/v1/books/{id}/thumbnail/{width}/{height}/{gray}/image.jpg",
            get(cover).fallback(catch_unhandled),
        )
        .route(
            "/kobo/{key}/v1/books/{id}/thumbnail/{width}/{height}/{quality}/{gray}/image.jpg",
            get(cover).fallback(catch_unhandled),
        )
        .route("/kobo/{key}", fallback())
        .route("/kobo/{key}/", fallback())
        .route("/kobo/{key}/{*path}", fallback())
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

async fn authenticate(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let key = request.uri().path().split('/').nth(2).unwrap_or_default();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| peer.0);
    let identity = auth::kobo_identity(&state, key, request.headers(), peer).await?;
    #[cfg(test)]
    let test_store = request.extensions().get::<proxy::Store>().cloned();
    #[cfg(not(test))]
    let test_store = None;
    let client = Client {
        key: Arc::new(identity),
        origin: origin(&state, &request, peer),
        prefix: format!("/kobo/{key}"),
        store: proxy::Store::configured(&state, test_store).await?,
        can_convert: kepub::available(&state).await,
    };
    request.extensions_mut().insert(client);
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

fn origin(state: &AppState, request: &Request, peer: Option<SocketAddr>) -> String {
    if let Some(url) = state
        .config
        .oauth2
        .public_url
        .as_deref()
        .and_then(oauth2_url)
        .filter(|url| url.path() == "/" && url.query().is_none())
    {
        return url.origin().ascii_serialization();
    }
    let headers = request.headers();
    let trusted = peer.is_some_and(|peer| {
        state
            .config
            .auth
            .trusted_proxies
            .iter()
            .any(|net| net.contains(&peer.ip().to_canonical()))
    });
    let forwarded = |name| {
        trusted
            .then(|| {
                headers
                    .get_all(name)
                    .iter()
                    .next_back()
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.rsplit(',').next())
                    .map(str::trim)
            })
            .flatten()
    };
    let scheme = forwarded("x-forwarded-proto")
        .filter(|s| matches!(*s, "http" | "https"))
        .or_else(|| request.uri().scheme_str())
        .unwrap_or("http");
    let authority = forwarded("x-forwarded-host")
        .or_else(|| request.uri().authority().map(|v| v.as_str()))
        .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok()))
        .and_then(|host| host.parse::<axum::http::uri::Authority>().ok())
        .filter(|host| !host.as_str().contains('@'));
    authority
        .map(|host| format!("{scheme}://{host}"))
        .unwrap_or_default()
}

async fn ping() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        "pong",
    )
}

async fn initialization(
    Extension(client): Extension<Client>,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    let mut resources = None;
    if let Some(store) = &client.store {
        match store
            .send(&client, Method::GET, &uri.0, &headers, Bytes::new(), None)
            .await
        {
            Ok(reply) => {
                resources = reply
                    .json
                    .and_then(|mut value| value.get_mut("Resources").map(Value::take))
                    .filter(Value::is_object)
            }
            Err(StatusCode::UNAUTHORIZED) => return Err(StatusCode::UNAUTHORIZED),
            Err(_) => {}
        }
    }
    let mut resources: Value = resources.unwrap_or_else(|| {
        serde_json::from_str(include_str!("resources.json"))
            .expect("embedded upstream resources are valid JSON")
    });
    resources["image_host"] = json!(client.origin);
    resources["image_url_template"] =
        json!(client.url("books/{ImageId}/thumbnail/{Width}/{Height}/false/image.jpg"));
    resources["image_url_quality_template"] = json!(
        client.url("books/{ImageId}/thumbnail/{Width}/{Height}/{Quality}/{IsGreyscale}/image.jpg")
    );
    Ok((
        [("x-kobo-apitoken", "e30=")],
        Json(json!({"Resources": resources})),
    ))
}

async fn device(
    Extension(client): Extension<Client>,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    if let Some(store) = &client.store
        && let Ok(reply) = store
            .send(&client, Method::POST, &uri.0, &headers, body.clone(), None)
            .await
    {
        return Ok(reply.into_response());
    }
    let payload: Value =
        serde_json::from_slice(&body).map_err(|_| bad_request("Invalid Kobo device request"))?;
    let random = || -> String {
        use rand::distr::{Alphanumeric, SampleString};
        Alphanumeric.sample_string(&mut rand::rng(), 24)
    };
    let tracking = rand::random::<u128>();
    let tracking = format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        tracking >> 96,
        (tracking >> 80) & 0xffff,
        (tracking >> 64) & 0xfff,
        ((tracking >> 48) & 0x3fff) | 0x8000,
        tracking & 0xffff_ffff_ffff
    );
    Ok(Json(json!({
        "AccessToken": random(), "RefreshToken": random(), "TokenType": "Bearer",
        "TrackingId": tracking, "UserKey": match &payload["UserKey"] {
            Value::String(text) => text.clone(),
            Value::Number(_) | Value::Bool(_) => payload["UserKey"].to_string(),
            _ => String::new(),
        },
    }))
    .into_response())
}

async fn book_metadata(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((_key, id)): Path<(String, String)>,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if local_book(&state, &id).await? {
        catalog::require(&state, client.user(), catalog::Kind::Book, &id).await?;
    } else if client.store.is_some() {
        return Ok(proxy::relay(&client, Method::GET, uri, &headers, Bytes::new()).await);
    } else {
        // Upstream omits the existence check for an unrestricted account.
        if (client.user().is_admin() || client.user().shared_all_libraries)
            && !catalog::has_content_restrictions(&state, client.user()).await?
        {
            return Ok(Json(json!([])).into_response());
        }
        return Err(super::missing());
    }
    let mut db = state.pools.reader.acquire().await.map_err(db_error)?;
    Ok(Json(json!([metadata::book(&mut db, &client, &id).await?])).into_response())
}

pub(super) async fn local_book(state: &AppState, id: &str) -> Result<bool, ApiError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM book WHERE id=?)")
        .bind(id)
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)
}

async fn download(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path((_key, id)): Path<(String, String)>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    if !client.user().roles.contains(&Role::FileDownload) {
        return Err(super::forbidden());
    }
    catalog::require(&state, client.user(), catalog::Kind::Book, &id).await?;
    match Params::parse(raw)
        .repeated("convert_kepub")
        .first()
        .map(String::as_str)
    {
        Some("true" | "on" | "yes" | "1") => {
            return kepub::download(&state, &id).await;
        }
        None | Some("" | "false" | "off" | "no" | "0") => {}
        _ => return Err(bad_request("Invalid convert_kepub parameter")),
    }
    super::download_inner(&state, client.user(), &id).await
}

async fn cover(
    State(state): State<AppState>,
    Extension(client): Extension<Client>,
    Path(args): Path<HashMap<String, String>>,
) -> Result<Response, ImageRouteError> {
    let id = &args["id"];
    if let Some(response) = catalog_thumbnails::kobo_cover(&state, client.user(), id).await? {
        return Ok(response);
    }
    if client.store.is_some() {
        let target = format!(
            "https://cdn.kobo.com/book-images/{}/{}/{}/false/image.jpg",
            segment(id),
            segment(&args["width"]),
            segment(&args["height"]),
        );
        return Ok((StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, target)]).into_response());
    }
    Err(super::missing().into())
}

async fn catch_all(
    Extension(client): Extension<Client>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy::relay(&client, method, uri, &headers, body).await
}

async fn catch_unhandled(
    Extension(client): Extension<Client>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if matches!(
        method,
        Method::GET | Method::PUT | Method::POST | Method::DELETE | Method::PATCH
    ) {
        return proxy::relay(&client, method, uri, &headers, body).await;
    }
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

pub(super) async fn reset(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<StatusCode, ApiError> {
    let params = Params::parse(raw);
    let keys = params.values("key_id");
    sqlx::query("DELETE FROM sync_point WHERE user_id=? AND (? OR api_key_id IN (SELECT value FROM json_each(?)))")
        .bind(&user.id).bind(keys.is_empty()).bind(json!(keys).to_string())
        .execute(&state.pools.writer).await.map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

fn segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
