use super::{admin_json, bad_request, catalog, db_error, missing, query::Params};
use crate::{auth::CurrentUser, error::ApiError, images, state::AppState};
use axum::{
    Json, Router,
    extract::{Path, Query, RawQuery, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use komga_archive::PAGE_HASH_VERSION;
use komga_core::AuthUser;
use komga_imaging::Priority;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{FromRow, QueryBuilder, Sqlite};

const ACTIONS: &[&str] = &["DELETE_AUTO", "DELETE_MANUAL", "IGNORE"];
const KNOWN_THUMBNAIL_WIDTH: u32 = 500;
pub(super) const ACTIVE_PAGES: &str = " FROM book_page p JOIN book b ON b.id=p.book_id
    JOIN library l ON l.id=b.library_id JOIN media m ON m.book_id=b.id
    WHERE p.file_hash<>'' AND l.hash_pages AND l.unavailable_at IS NULL
      AND b.deleted_at IS NULL AND m.status='READY'";

fn visible_pages<'q, 'a>(
    query: &'q mut QueryBuilder<'a, Sqlite>,
) -> &'q mut QueryBuilder<'a, Sqlite> {
    query
        .push(ACTIVE_PAGES)
        .push(" AND b.series_id IN (SELECT id FROM series_scope) AND (SELECT ")
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push(" FROM viewer v)")
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/page-hashes", get(known).put(mark))
        .route("/api/v1/page-hashes/unknown", get(unknown))
        .route("/api/v1/page-hashes/{pageHash}", get(matches))
        .route(
            "/api/v1/page-hashes/{pageHash}/thumbnail",
            get(known_thumbnail),
        )
        .route(
            "/api/v1/page-hashes/unknown/{pageHash}/thumbnail",
            get(unknown_thumbnail),
        )
}

#[derive(Deserialize)]
struct Mark {
    hash: String,
    size: Option<i64>,
    action: String,
}

#[derive(Clone, Copy)]
enum Listing<'a> {
    Known,
    Unknown,
    Matches(&'a str),
}

impl Listing<'_> {
    fn push_rows(self, query: &mut QueryBuilder<'_, Sqlite>, actions: Option<&[&str]>) {
        query.push("SELECT ");
        match self {
            Self::Known => {
                query.push(
                    "h.hash,h.size,h.action,h.delete_count,h.created_at,h.updated_at,
                       (SELECT count(*)",
                );
                visible_pages(query)
                    .push(" AND p.file_hash=h.hash) AS match_count FROM page_hash h");
                if let Some(actions) = actions {
                    query.push(" WHERE h.action IN (");
                    let mut binds = query.separated(",");
                    for action in actions {
                        binds.push_bind((*action).to_owned());
                    }
                    query.push(")");
                }
            }
            Self::Unknown => {
                query.push(
                    "p.file_hash AS hash,p.file_size AS size,count(*) AS match_count,
                        b.path AS url,p.book_id,p.page_number",
                );
                visible_pages(query).push(
                    " AND NOT EXISTS (SELECT 1 FROM page_hash h WHERE h.hash=p.file_hash)
                            GROUP BY p.file_hash HAVING count(*)>1",
                );
            }
            Self::Matches(hash) => {
                query.push(
                    "p.file_hash AS hash,p.book_id,b.path AS url,p.page_number,p.file_name,
                        coalesce(p.file_size,0) AS size,p.media_type",
                );
                visible_pages(query)
                    .push(" AND p.file_hash=")
                    .push_bind(hash.to_owned());
            }
        }
    }

    fn json_expression(self) -> &'static str {
        match self {
            Self::Known => {
                "json_object('hash',hash,'size',size,'matchCount',match_count,
                'action',action,'deleteCount',delete_count,
                'created',replace(rtrim(created_at,'Z'),' ','T'),
                'lastModified',replace(rtrim(updated_at,'Z'),' ','T'))"
            }
            Self::Unknown => "json_object('hash',hash,'size',size,'matchCount',match_count)",
            Self::Matches(_) => {
                "json_object('bookId',book_id,'url',url,'pageNumber',page_number,
                'fileName',file_name,'fileSize',size,'mediaType',media_type)"
            }
        }
    }

    fn sort(self, key: &str) -> Option<&'static str> {
        Some(match (self, key) {
            (_, "hash") => "hash",
            (_, "fileSize" | "size") => "size",
            (Self::Known | Self::Unknown, "matchCount") => "match_count",
            (Self::Known, "deleteCount") => "delete_count",
            (Self::Known, "deleteSize") => "size * delete_count",
            (Self::Known, "created" | "createdDate") => "julianday(created_at)",
            (Self::Known, "lastModified" | "lastModifiedDate") => "julianday(updated_at)",
            (Self::Unknown, "totalSize") => "size * match_count",
            (Self::Unknown | Self::Matches(_), "url") => "url",
            (Self::Unknown | Self::Matches(_), "bookId") => "book_id",
            (Self::Unknown | Self::Matches(_), "pageNumber") => "page_number",
            _ => return None,
        })
    }
}

async fn known(
    State(state): State<AppState>,
    current: CurrentUser,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    let params = Params::parse(raw);
    let actions: Vec<_> = params
        .values("action")
        .into_iter()
        .map(str::trim)
        .filter(|action| !action.is_empty())
        .collect();
    if actions.iter().any(|action| !ACTIONS.contains(action)) {
        return Err(bad_request("invalid page hash action"));
    }
    let filter = (!params.repeated("action").is_empty()).then_some(actions.as_slice());
    list(&state, &current.user, Listing::Known, &params, filter).await
}

async fn unknown(
    State(state): State<AppState>,
    current: CurrentUser,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    list(
        &state,
        &current.user,
        Listing::Unknown,
        &Params::parse(raw),
        None,
    )
    .await
}

async fn matches(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(hash): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    current.require_admin()?;
    list(
        &state,
        &current.user,
        Listing::Matches(&hash),
        &Params::parse(raw),
        None,
    )
    .await
}

async fn list(
    state: &AppState,
    user: &AuthUser,
    listing: Listing<'_>,
    params: &Params,
    actions: Option<&[&str]>,
) -> Result<Json<Value>, ApiError> {
    let paging = params.pageable();
    let number = i64::from(paging.page);
    let size = i64::from(paging.size.unwrap_or(20));
    let mut tx = state.pools.reader.begin().await.map_err(db_error)?;
    let visible_only =
        matches!(listing, Listing::Known) && catalog::has_content_restrictions(state, user).await?;
    let condition = if visible_only {
        " WHERE match_count>0"
    } else {
        ""
    };
    let mut count = catalog::scoped(user);
    count.push(" SELECT count(*) FROM (");
    listing.push_rows(&mut count, actions);
    count.push(")").push(condition);
    let total = count
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;

    let mut query = catalog::scoped(user);
    query.push(" SELECT ");
    query.push(listing.json_expression()).push(" FROM (");
    listing.push_rows(&mut query, actions);
    query.push(")").push(condition).push(" ORDER BY ");
    let mut sorted = false;
    for (column, desc) in params
        .sort_fields()
        .filter_map(|(key, desc)| Some((listing.sort(key)?, desc)))
    {
        query
            .push(column)
            .push(if desc { " DESC," } else { " ASC," });
        sorted = true;
    }
    query.push(match listing {
        Listing::Matches(_) => "book_id,page_number",
        _ => "hash",
    });
    let rows = query
        .push(" LIMIT ")
        .push_bind(size)
        .push(" OFFSET ")
        .push_bind(number * size)
        .build_query_scalar::<String>()
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(
        catalog::Page {
            rows: catalog::decode(rows)?,
            total,
            number,
            size,
            sorted,
        }
        .json(),
    ))
}

#[derive(FromRow)]
struct ImageMatch {
    book_id: String,
    page_number: u32,
    hash_version: Option<String>,
}

async fn image_match(
    state: &AppState,
    user: &AuthUser,
    hash: &str,
) -> Result<Option<ImageMatch>, ApiError> {
    let mut query = catalog::scoped(user);
    query.push(" SELECT p.book_id,p.page_number,p.hash_version");
    visible_pages(&mut query)
        .push(" AND p.file_hash=")
        .push_bind(hash)
        .push(" ORDER BY p.book_id,p.page_number LIMIT 1")
        .build_query_as()
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)
}

#[derive(Deserialize)]
struct Resize {
    resize: Option<i32>,
}

async fn unknown_thumbnail(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(hash): Path<String>,
    query: Result<Query<Resize>, axum::extract::rejection::QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    current.require_admin()?;
    let Query(query) = query.map_err(|_| bad_request("invalid resize"))?;
    let width = query
        .resize
        .map(u32::try_from)
        .transpose()
        .map_err(|_| bad_request("invalid resize"))?;
    let first = image_match(&state, &current.user, &hash)
        .await?
        .ok_or_else(missing)?;
    let source = images::book_page(&state, &first.book_id, first.page_number).await?;
    images::serve(
        &state,
        source,
        width,
        Priority::PageThumbnail,
        None,
        &headers,
    )
    .await
}

async fn known_thumbnail(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(hash): Path<String>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    current.require_admin()?;
    let bytes =
        sqlx::query_scalar::<_, Option<Vec<u8>>>("SELECT thumbnail FROM page_hash WHERE hash=?")
            .bind(&hash)
            .fetch_optional(&state.pools.reader)
            .await
            .map_err(db_error)?
            .ok_or_else(missing)?;
    let restricted = catalog::has_content_restrictions(&state, &current.user).await?;
    if let Some(bytes) = bytes
        && !restricted
    {
        return Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response());
    }
    let first = image_match(&state, &current.user, &hash)
        .await?
        .ok_or_else(missing)?;
    let source = images::book_page(&state, &first.book_id, first.page_number).await?;
    images::serve(
        &state,
        source,
        Some(KNOWN_THUMBNAIL_WIDTH),
        Priority::PageThumbnail,
        None,
        &headers,
    )
    .await
}

async fn mark(
    State(state): State<AppState>,
    current: CurrentUser,
    body: Result<Json<Mark>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    let Json(mark) = admin_json(body)?;
    if mark.hash.trim().is_empty() || !ACTIONS.contains(&mark.action.as_str()) {
        return Err(bad_request("invalid page hash or action"));
    }
    let _guard = state.library_file_mutation.lock().await;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM page_hash WHERE hash=?)")
        .bind(&mark.hash)
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut algorithm = PAGE_HASH_VERSION.to_owned();
    let mut thumbnail = None;
    if !exists && let Some(first) = image_match(&state, &current.user, &mark.hash).await? {
        if let Some(version) = first.hash_version {
            algorithm = version;
        }
        thumbnail = match render_known_thumbnail(&state, first.book_id, first.page_number).await {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                tracing::warn!(hash = %mark.hash, "could not retain known page hash thumbnail");
                None
            }
        };
    }
    sqlx::query(
        "INSERT INTO page_hash(hash,size,action,algorithm,thumbnail) VALUES (?,?,?,?,?)
         ON CONFLICT(hash) DO UPDATE SET action=excluded.action,updated_at=excluded.updated_at",
    )
    .bind(mark.hash)
    .bind(mark.size)
    .bind(mark.action)
    .bind(algorithm)
    .bind(thumbnail)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;
    Ok(StatusCode::ACCEPTED)
}

async fn render_known_thumbnail(
    state: &AppState,
    book_id: String,
    page_number: u32,
) -> Result<Vec<u8>, images::ImageRouteError> {
    let source = images::book_page(state, &book_id, page_number).await?;
    Ok(state
        .imaging
        .derived(source, KNOWN_THUMBNAIL_WIDTH, Priority::PageThumbnail)
        .await?
        .to_vec())
}
