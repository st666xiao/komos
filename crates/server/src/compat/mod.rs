mod api_keys;
pub(crate) mod authentication_activity;
mod book_lists;
mod book_navigation;
pub(crate) mod catalog;
mod catalog_thumbnails;
pub(crate) mod cbz_conversion;
mod client_settings;
mod comicrack;
mod dictionaries;
mod duplicate_transfer;
mod epub;
pub(crate) mod extension_repair;
mod file_delete;
pub(crate) use file_delete::duplicate as delete_duplicate;
pub(crate) mod file_import;
mod file_transaction;
pub(crate) use file_transaction::record_history_optional;
mod filesystem;
pub(crate) mod fonts;
mod group_thumbnails;
mod group_writes;
mod kobo;
mod koreader;
mod library_admin;
mod library_files;
mod metadata_writes;
mod multipart;
mod opds;
mod opds2;
pub(crate) mod page_hash_edit;
mod page_hashes;
mod progress;
mod progression;
mod query;
mod readlist_zip;
pub(crate) mod references;
pub(crate) mod search_syntax;
mod series_facets;
mod series_lists;
mod server_info;
pub(crate) mod server_settings;
mod startup;
mod task_admin;
pub(crate) mod text_match;
pub(crate) mod transient_books;
pub(crate) mod users;
mod webpub;

use crate::auth::{AuthSource, CurrentUser};
use crate::error::ApiError;
use crate::images;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Extension, FromRequestParts, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use book_navigation::Direction;
use catalog::{Kind, List, Match, Search};
use komga_archive::pdf;
use komga_core::{AppError, AuthUser, Role};
use komga_imaging::Priority;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::io::ReaderStream;

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    use references::LegacyFacet;

    Router::new()
        .route("/api/v1/libraries", get(libraries))
        .route("/api/v1/libraries/{id}", get(library))
        .route("/api/v1/series/list", post(series_search))
        .route("/api/rr/v1/series/list", post(series_facets::list))
        .route("/api/rr/v1/series/facets", post(series_facets::facets))
        .route("/api/v1/series", get(series_lists::global))
        .route(
            "/api/v1/series/alphabetical-groups",
            get(series_lists::global_groups),
        )
        .route(
            "/api/v1/series/list/alphabetical-groups",
            post(series_alphabetical_groups),
        )
        .route(
            "/api/v1/series/latest",
            get(series_lists::feed).layer(Extension(series_lists::Feed::Latest)),
        )
        .route(
            "/api/v1/series/new",
            get(series_lists::feed).layer(Extension(series_lists::Feed::New)),
        )
        .route(
            "/api/v1/series/updated",
            get(series_lists::feed).layer(Extension(series_lists::Feed::Updated)),
        )
        .route(
            "/api/v1/collections/{id}/series",
            get(series_lists::collection),
        )
        .route("/api/v1/books/list", post(book_search))
        .route("/api/v1/books", get(book_lists::global))
        .route("/api/v1/books/duplicates", get(book_lists::duplicates))
        .route("/api/v1/books/latest", get(book_navigation::latest))
        .route("/api/v1/books/ondeck", get(book_navigation::on_deck))
        .route("/api/v1/series/{id}", get(series_detail))
        .route(
            "/api/v1/series/{id}/books",
            get(book_lists::list).layer(Extension(book_lists::Parent::Series)),
        )
        .route(
            "/api/v1/series/{id}/collections",
            get(references::series_collections),
        )
        .route("/api/v1/books/{id}", get(book_detail))
        .route(
            "/api/v1/books/{id}/readlists",
            get(references::book_readlists),
        )
        .route(
            "/api/v1/books/{id}/previous",
            get(book_navigation::series).layer(Extension(Direction::Previous)),
        )
        .route(
            "/api/v1/books/{id}/next",
            get(book_navigation::series).layer(Extension(Direction::Next)),
        )
        .route("/api/v1/books/{id}/pages", get(pages))
        .route("/api/v1/books/{id}/pages/{number}", get(page))
        .route(
            "/api/v1/books/{id}/pages/{number}/thumbnail",
            get(page_thumbnail),
        )
        .route(
            "/api/v1/books/{id}/file",
            get(download_without_name).delete(file_delete::book),
        )
        .route("/api/v1/books/import", post(file_import::import))
        .route(
            "/api/rr/v1/libraries/{id}/import-series",
            post(file_import::import_series),
        )
        .route(
            "/api/v1/series/{id}/file",
            get(readlist_zip::download_series).delete(file_delete::series),
        )
        .route("/api/v1/books/{id}/file/{filename}", get(download))
        .route("/api/v1/books/{id}/metadata", patch(metadata_writes::book))
        .route("/api/v1/books/metadata", patch(metadata_writes::books))
        .route(
            "/api/v1/series/{id}/metadata",
            patch(metadata_writes::series),
        )
        .route("/api/v1/books/{id}/thumbnail", get(book_cover))
        .route("/api/v1/series/{id}/thumbnail", get(series_cover))
        .route(
            "/api/v1/books/{id}/read-progress",
            patch(progress::mark_page).delete(progress::unread),
        )
        .route(
            "/api/v1/series/{id}/read-progress",
            post(progress::complete_series).delete(progress::unread_series),
        )
        .route(
            "/api/v2/series/{id}/read-progress/tachiyomi",
            get(progress::series_tracking).put(progress::mark_series),
        )
        .route(
            "/api/v1/readlists/{id}/read-progress/tachiyomi",
            get(progress::list_tracking).put(progress::mark_list),
        )
        .route(
            "/api/v1/readlists",
            get(references::readlists).post(group_writes::create_readlist),
        )
        .route(
            "/api/v1/readlists/{id}",
            get(references::readlist)
                .patch(group_writes::update)
                .delete(group_writes::delete)
                .layer(Extension(group_writes::GroupKind::Readlist)),
        )
        .route(
            "/api/v1/readlists/match/comicrack",
            post(comicrack::match_list).layer(axum::extract::DefaultBodyLimit::max(
                multipart::REQUEST_LIMIT,
            )),
        )
        .route("/api/v1/readlists/{id}/file", get(readlist_zip::download))
        .route(
            "/api/rr/v1/readlists/{id}/slots",
            get(references::readlist_slots),
        )
        .route(
            "/api/v1/readlists/{id}/books",
            get(book_lists::list).layer(Extension(book_lists::Parent::ReadList)),
        )
        .route(
            "/api/v1/readlists/{id}/books/{book_id}/previous",
            get(book_navigation::readlist).layer(Extension(Direction::Previous)),
        )
        .route(
            "/api/v1/readlists/{id}/books/{book_id}/next",
            get(book_navigation::readlist).layer(Extension(Direction::Next)),
        )
        .route(
            "/api/v1/readlists/{id}/thumbnail",
            get(references::readlist_cover),
        )
        .route(
            "/api/v1/collections",
            get(references::collections).post(group_writes::create_collection),
        )
        .route(
            "/api/v1/collections/{id}",
            get(references::collection)
                .patch(group_writes::update)
                .delete(group_writes::delete)
                .layer(Extension(group_writes::GroupKind::Collection)),
        )
        .merge(group_thumbnails::routes())
        .merge(webpub::routes())
        .merge(epub::routes())
        .route("/api/v1/fonts/families", get(fonts::families))
        .merge(progression::routes())
        .merge(library_admin::routes())
        .merge(library_files::routes())
        .merge(page_hashes::routes())
        .merge(page_hash_edit::routes())
        .merge(filesystem::routes())
        .merge(task_admin::routes())
        .merge(transient_books::routes())
        .merge(catalog_thumbnails::routes())
        .route("/api/v1/genres", get(references::genres))
        .route("/api/v1/tags", get(references::tags))
        .route("/api/v1/publishers", get(references::publishers))
        .route("/api/v1/authors", get(references::authors))
        .merge(dictionaries::routes())
        .route(
            "/api/v1/languages",
            get(references::legacy_facet).layer(Extension(LegacyFacet::Languages)),
        )
        .route(
            "/api/v1/age-ratings",
            get(references::legacy_facet).layer(Extension(LegacyFacet::AgeRatings)),
        )
        .route(
            "/api/v1/series/release-dates",
            get(references::legacy_facet).layer(Extension(LegacyFacet::ReleaseYears)),
        )
        .route(
            "/api/v1/sharing-labels",
            get(references::legacy_facet).layer(Extension(LegacyFacet::SharingLabels)),
        )
        .route(
            "/api/v1/tags/book",
            get(references::legacy_facet).layer(Extension(LegacyFacet::BookTags)),
        )
        .route("/opds/v1.2/catalog", get(opds::root))
        .route("/opds/v1.2/search", get(opds::search))
        .route("/opds/v1.2/series", get(opds::series))
        .route("/opds/v1.2/series/latest", get(opds::latest_series))
        .route("/opds/v1.2/series/{id}", get(opds::series_books))
        .route("/opds/v1.2/libraries", get(opds::libraries))
        .route("/opds/v1.2/libraries/{id}", get(opds::library))
        .route("/opds/v1.2/collections", get(opds::collections))
        .route("/opds/v1.2/collections/{id}", get(opds::collection))
        .route("/opds/v1.2/readlists", get(opds::readlists))
        .route("/opds/v1.2/readlists/{id}", get(opds::readlist))
        .route("/opds/v1.2/publishers", get(opds::publishers))
        .route("/opds/v1.2/books/latest", get(opds::latest_books))
        .route("/opds/v1.2/keep-reading", get(opds::keep_reading))
        .route("/opds/v1.2/ondeck", get(opds::on_deck))
        .route("/opds/v1.2/books/{id}/thumbnail", get(book_cover))
        .route(
            "/opds/v1.2/books/{id}/thumbnail/small",
            get(small_book_cover),
        )
        .route("/opds/v1.2/books/{id}/pages/{number}", get(opds_page))
        .route("/opds/v1.2/books/{id}/file/{*filename}", get(download))
        .route("/opds/v1.2/books/{id}/file", get(download_without_name))
        .route(
            "/api/v1/client-settings/user/list",
            get(startup::user_settings),
        )
        .route("/api/v1/history", get(server_info::history))
        .route("/api/v1/releases", get(server_info::offline_feed))
        .route(
            "/api/v1/announcements",
            get(server_info::offline_feed).put(server_settings::mark_announcements_read),
        )
        .merge(server_settings::routes())
        .route("/actuator/info", get(server_info::actuator_info))
        .route("/api/v1/syncpoints/me", axum::routing::delete(kobo::reset))
        .merge(opds2::routes())
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .route("/actuator/health", get(server_info::actuator_health))
        .merge(opds2::public_routes())
        .merge(kobo::routes(state.clone()))
        .merge(koreader::routes(state))
        .merge(epub::resource_routes())
        .merge(fonts::resource_routes())
        .route("/api/v2/users", get(users::list).post(users::create))
        .route(
            "/api/v2/users/{id}",
            patch(users::update).delete(users::delete),
        )
        .route("/api/v2/users/me/password", patch(users::own_password))
        .route("/api/v2/users/{id}/password", patch(users::user_password))
        .route(
            "/api/v2/users/authentication-activity",
            get(authentication_activity::all),
        )
        .route(
            "/api/v2/users/me/authentication-activity",
            get(authentication_activity::own),
        )
        .route(
            "/api/v2/users/{id}/authentication-activity/latest",
            get(authentication_activity::latest),
        )
        .route(
            "/api/v2/users/me/api-keys",
            get(api_keys::list).post(api_keys::create),
        )
        .route(
            "/api/v2/users/me/api-keys/{keyId}",
            axum::routing::delete(api_keys::delete),
        )
        .route(
            "/api/v1/client-settings/global",
            patch(client_settings::save_global).delete(client_settings::delete_global),
        )
        .route(
            "/api/v1/client-settings/user",
            patch(client_settings::save_user).delete(client_settings::delete_user),
        )
        .route(
            "/api/v1/claim",
            get(startup::claim_status).post(startup::claim),
        )
        .route(
            "/api/v1/oauth2/providers",
            get(server_info::oauth_providers),
        )
        .route(
            "/api/v1/client-settings/global/list",
            get(startup::global_settings),
        )
}

pub(crate) async fn authenticate(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = request.into_parts();
    let current = match CurrentUser::from_request_parts(&mut parts, &state).await {
        Ok(current) => current,
        Err(error) => {
            let xhr = parts
                .headers
                .get("X-Requested-With")
                .is_some_and(|v| v == "XMLHttpRequest");
            let mut response = error.into_response();
            if response.status() == StatusCode::UNAUTHORIZED
                && parts.uri.path().starts_with("/opds/v2/")
            {
                return opds2::Origin::new(&state).challenge();
            }
            if response.status() == StatusCode::UNAUTHORIZED && !xhr {
                response.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static("Basic realm=\"Realm\""),
                );
            }
            return response;
        }
    };
    if parts.uri.path().starts_with("/opds/v2/") {
        parts.extensions.insert(current.clone());
        parts.extensions.insert(opds2::Origin::new(&state));
    }
    parts.extensions.insert(current.user);
    if parts.uri.path().starts_with("/opds/v1.2/") {
        let base = opds::Base::from_request(&parts, &state);
        parts.extensions.insert(base);
    }
    let mut response = next.run(Request::from_parts(parts, body)).await;
    if let AuthSource::Basic {
        maybe_new_session_cookie: Some(cookie),
    } = current.source
        && let Ok(value) = HeaderValue::from_str(&cookie)
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("private, no-cache"));
    response
}

pub(crate) fn db_error(error: sqlx::Error) -> ApiError {
    AppError::Database(error.to_string()).into()
}
pub(crate) fn json_error(error: serde_json::Error) -> ApiError {
    AppError::Internal(error.to_string()).into()
}
pub(crate) fn forbidden() -> ApiError {
    AppError::Forbidden("Content unavailable for this account".into()).into()
}
pub(crate) fn missing() -> ApiError {
    AppError::NotFound("Resource not found".into()).into()
}
pub(crate) fn bad_request(reason: &str) -> ApiError {
    AppError::BadRequest(reason.into()).into()
}

fn admin_json<T>(
    body: Result<Json<T>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<T>, ApiError> {
    body.map_err(admin_json_rejection)
}

fn admin_json_rejection(error: axum::extract::rejection::JsonRejection) -> ApiError {
    if error.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        ApiError(AppError::UnsupportedMediaType(
            "Expected a JSON request".into(),
        ))
    } else {
        bad_request("Invalid JSON request")
    }
}

async fn libraries(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(catalog::libraries(&state, &user).await?))
}

async fn library(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(catalog::library(&state, &user, &id).await?))
}

async fn series_search(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
    Json(search): Json<Search>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        catalog::list(&state, &user, Kind::Series, Match::All, &params, &search)
            .await?
            .json(),
    ))
}

async fn series_alphabetical_groups(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    search: Result<Json<Search>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(search) = match search {
        Ok(search) => search,
        Err(error) if error.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            return error.into_response();
        }
        Err(_) => return bad_request("invalid series search").into_response(),
    };
    catalog::alphabetical_groups(&state, &user, &List::default(), &search)
        .await
        .map(Json)
        .into_response()
}

async fn book_search(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
    Json(search): Json<Search>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        catalog::list(&state, &user, Kind::Book, Match::All, &params, &search)
            .await?
            .json(),
    ))
}

async fn series_detail(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        catalog::detail(&state, &user, Kind::Series, &id).await?,
    ))
}

async fn book_detail(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(catalog::detail(&state, &user, Kind::Book, &id).await?))
}

#[derive(Deserialize)]
struct PageListQuery {
    #[serde(default)]
    analysis: bool,
}

async fn pages(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(query): Query<PageListQuery>,
) -> Result<Json<Vec<Value>>, ApiError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    let mut read = state.pools.reader.begin().await.map_err(db_error)?;
    let (media_type, status): (Option<String>, String) =
        sqlx::query_as("SELECT media_type,status FROM media WHERE book_id=?")
            .bind(&id)
            .fetch_optional(&mut *read)
            .await
            .map_err(db_error)?
            .ok_or_else(missing)?;
    if status != "READY" {
        return Err(missing());
    }
    let rows = sqlx::query_scalar::<_,String>(
        "SELECT json_patch(
                json_object('number',page_number,'fileName',file_name,'mediaType',media_type,'width',width,'height',height,
                    'sizeBytes',file_size,'size',CASE WHEN file_size IS NULL THEN '' ELSE printf('%d B',file_size) END),
                CASE WHEN ? THEN json_object(
                    'isColor',json(CASE is_color WHEN 1 THEN 'true' WHEN 0 THEN 'false' END),
                    'isAdSuspect',json(CASE is_ad_suspect WHEN 1 THEN 'true' WHEN 0 THEN 'false' END)
                ) ELSE '{}' END)
         FROM book_page WHERE book_id=? ORDER BY page_number"
    ).bind(query.analysis).bind(id).fetch_all(&mut *read).await.map_err(db_error)?;
    let mut pages: Vec<Value> = catalog::decode(rows)?;
    if media_type.as_deref() == Some(pdf::MIME) {
        for page in &mut pages {
            page["mediaType"] = pdf::IMAGE_MIME.into();
            let dimensions = page["width"]
                .as_i64()
                .zip(page["height"].as_i64())
                .and_then(|(w, h)| pdf::scaled_dimensions(w, h));
            page["width"] = dimensions.map(|d| d.0).into();
            page["height"] = dimensions.map(|d| d.1).into();
        }
    }
    Ok(Json(pages))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageQuery {
    convert: Option<String>,
    content_negotiation: Option<bool>,
    #[serde(rename = "zero_based")]
    zero_based: Option<bool>,
}

async fn page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(String, i32)>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    let number = i64::from(number) + i64::from(query.zero_based.unwrap_or_default());
    page_inner(&state, &user, &id, number, query, &headers).await
}

async fn opds2_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(String, i32)>,
    Query(mut query): Query<PageQuery>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    query.content_negotiation = Some(false);
    page_inner(&state, &user, &id, i64::from(number), query, &headers).await
}

async fn page_thumbnail(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(String, i32)>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    catalog::require(&state, &user, Kind::Book, &id).await?;
    let source = page_source(&state, &id, i64::from(number)).await?;
    images::serve(
        &state,
        source,
        Some(images::PAGE_THUMBNAIL_WIDTH),
        Priority::PageThumbnail,
        None,
        &headers,
    )
    .await
}

async fn opds_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, number)): Path<(String, i32)>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    page_inner(&state, &user, &id, i64::from(number) + 1, query, &headers).await
}

async fn page_inner(
    state: &AppState,
    user: &AuthUser,
    id: &str,
    number: i64,
    query: PageQuery,
    headers: &HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    if !user.roles.contains(&Role::PageStreaming) {
        return Err(forbidden().into());
    }
    catalog::require(state, user, Kind::Book, id).await?;
    let image = page_source(state, id, number).await?;
    if image.is_pdf() && query.content_negotiation.unwrap_or(true) && accepts_pdf(headers) {
        return webpub::page_response(state, id, number, image, true, headers).await;
    }
    let converted = query.convert.as_deref().map(str::to_ascii_lowercase);
    let convert = match converted.as_deref() {
        None | Some("") => None,
        Some("jpeg" | "png") => converted.as_deref(),
        _ => return Err(bad_request("unsupported conversion").into()),
    };
    match convert {
        Some("jpeg") if image.content_type() != "image/jpeg" => {
            images::serve(
                state,
                image,
                Some(2048),
                Priority::ReadingPage,
                None,
                headers,
            )
            .await
        }
        Some("png") if image.content_type() != "image/png" => {
            images::serve_png(state, image, headers).await
        }
        _ if image.is_pdf() => {
            webpub::page_response(state, id, number, image, false, headers).await
        }
        _ => images::serve(state, image, None, Priority::ReadingPage, None, headers).await,
    }
}

fn accepts_pdf(headers: &HeaderMap) -> bool {
    use mime_guess::mime::{APPLICATION, IMAGE, STAR};

    // Spring compares quality before wildcard specificity. Equally specific
    // PDF and image ranges retain their order in Accept.
    let mut best: Option<(f32, u8, String, usize, bool)> = None;
    for range in headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|value| value.trim().parse::<mime_guess::Mime>().ok())
    {
        let kind = range.type_();
        let subtype = range.subtype();
        let pdf = kind == STAR
            || kind == APPLICATION
                && (subtype == "pdf"
                    || subtype == STAR && range.suffix().is_none_or(|s| s == "pdf"));
        if !pdf && kind != IMAGE {
            continue;
        }
        let quality = range
            .get_param("q")
            .and_then(|q| q.as_str().parse::<f32>().ok())
            .unwrap_or(1.0);
        let specificity = if kind == STAR {
            0
        } else if subtype == STAR {
            1
        } else {
            2
        };
        let parameters = range.params().count();
        let prefer = best.as_ref().is_none_or(|(q, s, current, n, _)| {
            quality > *q
                || quality == *q
                    && (specificity > *s
                        || specificity == *s && range.essence_str() == current && parameters > *n)
        });
        if prefer {
            best = Some((
                quality,
                specificity,
                range.essence_str().to_owned(),
                parameters,
                pdf,
            ));
        }
    }
    best.is_some_and(|(_, _, _, _, pdf)| pdf)
}

async fn page_source(
    state: &AppState,
    id: &str,
    number: i64,
) -> Result<komga_imaging::ImageSource, images::ImageRouteError> {
    let image_result = match u32::try_from(number) {
        Ok(number) if number > 0 => images::book_page(state, id, number).await,
        _ => Err(komga_imaging::ImageError::Changed.into()),
    };
    match image_result {
        Err(images::ImageRouteError::Image(komga_imaging::ImageError::Changed)) => {
            let page_count: Option<i64> = sqlx::query_scalar(
                "SELECT page_count FROM media WHERE book_id=? AND status='READY'",
            )
            .bind(id)
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(db_error)?;
            if page_count.is_some_and(|count| !(1..=count).contains(&number)) {
                return Err(bad_request("page number does not exist").into());
            }
            Err(missing().into())
        }
        other => other,
    }
}

async fn book_cover(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    render_book_cover(&state, &user, &id, images::COVER_WIDTH, &headers).await
}

async fn small_book_cover(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    render_book_cover(&state, &user, &id, 240, &headers).await
}

pub(crate) async fn render_book_cover(
    state: &AppState,
    user: &AuthUser,
    id: &str,
    width: u32,
    headers: &HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    catalog_thumbnails::cover(state, user, Kind::Book, id, width, false, headers).await
}

async fn series_cover(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    catalog_thumbnails::cover(
        &state,
        &user,
        Kind::Series,
        &id,
        images::COVER_WIDTH,
        false,
        &headers,
    )
    .await
}

async fn download(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path((id, _)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    download_inner(&state, &user, &id).await
}

async fn download_without_name(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    download_inner(&state, &user, &id).await
}

async fn download_inner(state: &AppState, user: &AuthUser, id: &str) -> Result<Response, ApiError> {
    if !user.roles.contains(&Role::FileDownload) {
        return Err(forbidden());
    }
    catalog::require(state, user, Kind::Book, id).await?;
    let download = open_download(state, id).await?;
    let response = download_response(
        Body::from_stream(ReaderStream::new(download.file)),
        download.size,
        &download.kind,
        &download.filename,
    );
    Ok(response)
}

struct Download {
    file: tokio::fs::File,
    filename: String,
    kind: String,
    size: i64,
}

async fn open_download(state: &AppState, id: &str) -> Result<Download, ApiError> {
    let (path,size,modified,kind): (String,i64,String,String) = sqlx::query_as(
        "SELECT b.path,b.file_size,b.file_last_modified,coalesce(m.media_type,'application/octet-stream') FROM book b
         JOIN library l ON l.id=b.library_id LEFT JOIN media m ON m.book_id=b.id
         WHERE b.id=? AND b.deleted_at IS NULL AND l.unavailable_at IS NULL"
    ).bind(id).fetch_optional(&state.pools.reader).await.map_err(db_error)?.ok_or_else(missing)?;
    let file = tokio::fs::File::open(&path).await.map_err(|_| missing())?;
    let metadata = file.metadata().await.map_err(|_| missing())?;
    let stamp = komga_imaging::FileStamp::observed(&metadata).map_err(|_| missing())?;
    let version = chrono::DateTime::parse_from_rfc3339(&modified).map_err(|_| missing())?;
    if stamp.size as i64 != size || stamp.modified_ms != version.timestamp_millis() {
        return Err(missing());
    }
    let filename = std::path::Path::new(&path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("book.cbz")
        .to_owned();
    Ok(Download {
        file,
        filename,
        kind,
        size,
    })
}

fn download_response(body: Body, size: i64, kind: &str, filename: &str) -> Response {
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(kind).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let encoded = url::form_urlencoded::byte_serialize(filename.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded}")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}
