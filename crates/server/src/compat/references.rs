use super::{catalog, db_error, group_writes, images, missing, render_book_cover};
use crate::{auth::CurrentUser, error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use catalog::{Kind, List, Page};
use komga_core::AuthUser;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Copy)]
pub(crate) enum GroupFilter<'a> {
    All,
    Id(&'a str),
    Member(&'a str),
}

pub(crate) async fn groups(
    state: &AppState,
    user: &AuthUser,
    params: &List,
    collection: bool,
    filter: GroupFilter<'_>,
) -> Result<Page, ApiError> {
    groups_impl(state, user, params, collection, filter, false).await
}

async fn groups_impl(
    state: &AppState,
    user: &AuthUser,
    params: &List,
    collection: bool,
    filter: GroupFilter<'_>,
    search_summary: bool,
) -> Result<Page, ApiError> {
    let mut q = catalog::discovery_scope(user);
    let by_member = matches!(filter, GroupFilter::Member(_));
    let (table, members, id_key, target, child, not_hidden) = if collection {
        (
            "collection",
            "collection_series",
            "collection_id",
            "seriesIds",
            "series_id",
            " AND m.series_id NOT IN (SELECT series_id FROM hidden_series)",
        )
    } else {
        (
            "readlist",
            "readlist_book",
            "readlist_id",
            "bookIds",
            "book_id",
            " AND m.book_id NOT IN (SELECT book_id FROM hidden_books)
              AND NOT EXISTS (SELECT 1 FROM book b JOIN hidden_series h ON h.series_id=b.series_id
                              WHERE b.id=m.book_id)",
        )
    };
    q.push(
        ", matched AS MATERIALIZED (SELECT g.*, (SELECT json_group_array(child) FROM (
       SELECT m.",
    )
    .push(child)
    .push(" AS child FROM ")
    .push(members)
    .push(" m WHERE m.")
    .push(id_key)
    .push("=g.id AND ");
    if collection {
        q.push("m.series_id IN (SELECT id FROM series_scope)");
        if !by_member {
            q.push(" AND EXISTS(SELECT 1 FROM series s WHERE s.id=m.series_id AND s.deleted_at IS NULL)");
        }
    } else {
        q.push(
            "EXISTS(SELECT 1 FROM book b CROSS JOIN viewer v WHERE b.id=m.book_id
                AND b.series_id IN (SELECT id FROM series_scope) AND ",
        )
        .push(catalog::BOOK_LIBRARY_ACCESS);
        if !by_member {
            q.push(" AND b.deleted_at IS NULL");
        }
        q.push(")");
    }
    if !params.preserve_tracking_members {
        q.push(not_hidden);
    }
    q.push(" ORDER BY m.position,m.")
        .push(child)
        .push(")) AS children FROM ")
        .push(table)
        .push(" g WHERE 1=1");
    match filter {
        GroupFilter::All => {}
        GroupFilter::Id(id) => {
            q.push(" AND g.id=").push_bind(id);
        }
        GroupFilter::Member(id) => {
            q.push(" AND g.id IN (SELECT ")
                .push(id_key)
                .push(" FROM ")
                .push(members)
                .push(" WHERE ")
                .push(child)
                .push("=")
                .push_bind(id)
                .push(")");
        }
    }
    if let Some(term) = &params.search {
        q.push(if search_summary {
            " AND (instr(lower(g.name),lower("
        } else {
            " AND instr(lower(g.name),lower("
        })
        .push_bind(term)
        .push("))>0");
        if search_summary {
            q.push(" OR instr(lower(g.summary),lower(")
                .push_bind(term)
                .push("))>0)");
        }
    }
    q.push("), visible AS (SELECT * FROM matched WHERE json_array_length(children)>0");
    if let Some(libraries) = &params.library_id {
        let libraries: Vec<_> = libraries.split(',').map(str::trim).collect();
        // Upstream uses the filter to choose lists, then returns all authorized members.
        q.push(" AND EXISTS(SELECT 1 FROM json_each(matched.children) child JOIN ")
            .push(if collection { "series" } else { "book" })
            .push(" item ON item.id=child.value WHERE item.library_id IN (SELECT value FROM json_each(")
            .push_bind(serde_json::to_string(&libraries).expect("library IDs"))
            .push(")))");
    }
    let requested_sort = params.sort.as_deref().unwrap_or("name");
    let (sort_key, direction) = requested_sort
        .split_once(',')
        .unwrap_or((requested_sort, "asc"));
    let order = match sort_key {
        "name" => Some("lower(name)"),
        "createdDate" => Some("created_at"),
        "lastModifiedDate" => Some("updated_at"),
        "relevance" if params.search.as_ref().is_some_and(|s| !s.trim().is_empty()) => {
            Some("lower(name)")
        }
        _ => None,
    };
    q.push("), paged AS (SELECT * FROM visible ORDER BY ");
    if by_member {
        q.push("id");
    } else {
        q.push(order.unwrap_or("lower(name)"));
        if order.is_some() && direction.eq_ignore_ascii_case("desc") {
            q.push(" DESC");
        }
        q.push(",id");
    }
    let size = i64::from(params.size.unwrap_or(20).clamp(1, 1000));
    let number = if params.unpaged {
        0
    } else {
        i64::from(params.page)
    };
    if !params.unpaged && matches!(filter, GroupFilter::All) {
        q.push(" LIMIT ")
            .push_bind(size)
            .push(" OFFSET ")
            .push_bind(size * number);
    }
    q.push(
        ") SELECT (SELECT count(*) FROM visible),coalesce((SELECT json_group_array(json_object(
       'id',p.id,'name',p.name,'ordered',json(CASE WHEN p.ordered THEN 'true' ELSE 'false' END),
       'createdDate',strftime('%Y-%m-%dT%H:%M:%SZ',p.created_at),
       'lastModifiedDate',strftime('%Y-%m-%dT%H:%M:%SZ',p.updated_at),",
    )
    .push(if !collection || search_summary {
        "'summary',p.summary,"
    } else {
        ""
    })
    .push("'")
    .push(target)
    .push(
        "',json(p.children),
       'filtered',json(CASE WHEN json_array_length(p.children)<(SELECT count(*) FROM ",
    )
    .push(members)
    .push(" x WHERE x.")
    .push(id_key)
    .push(
        "=p.id) THEN 'true' ELSE 'false' END)
       )) FROM paged p),'[]')",
    );
    let (total, rows): (i64, String) = q
        .build_query_as()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let rows = serde_json::from_str(&rows).map_err(super::json_error)?;
    Ok(Page {
        rows,
        total,
        number,
        size: if params.unpaged { total.max(20) } else { size },
        sorted: order.is_some(),
    })
}

pub(crate) async fn group_detail(
    state: &AppState,
    user: &AuthUser,
    id: &str,
    collection: bool,
) -> Result<Value, ApiError> {
    groups(
        state,
        user,
        &List::default(),
        collection,
        GroupFilter::Id(id),
    )
    .await?
    .rows
    .into_iter()
    .next()
    .ok_or_else(missing)
}

pub(crate) async fn readlists(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        groups(&state, &user, &params, false, GroupFilter::All)
            .await?
            .json(),
    ))
}
pub(crate) async fn search_groups(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Json<Value>, ApiError> {
    if params
        .search
        .as_deref()
        .is_none_or(|term| term.trim().is_empty() || term.chars().count() > 256)
    {
        return Err(super::bad_request("invalid search text"));
    }
    let (collections, readlists) = tokio::try_join!(
        groups_impl(&state, &user, &params, true, GroupFilter::All, true),
        groups_impl(&state, &user, &params, false, GroupFilter::All, true),
    )?;
    Ok(Json(json!({
        "collections": collections.json(),
        "readlists": readlists.json(),
    })))
}

#[derive(Deserialize)]
pub(crate) struct CollectionSummary {
    summary: String,
}

pub(crate) async fn update_collection_summary(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(input): Json<CollectionSummary>,
) -> Result<StatusCode, ApiError> {
    current.require_admin()?;
    if input.summary.chars().count() > 4096 {
        return Err(super::bad_request("collection summary is too long"));
    }
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let affected = sqlx::query("UPDATE collection SET summary=?,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?")
        .bind(input.summary)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if affected.rows_affected() == 0 {
        return Err(missing());
    }
    let members = komga_metadata::group_members(&mut tx, true, &id)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    use komga_core::events::{Change, Event};
    state
        .events
        .publish(Event::group(Change::Changed, true, &id, &members));
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn collections(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        groups(&state, &user, &params, true, GroupFilter::All)
            .await?
            .json(),
    ))
}
pub(crate) async fn collection(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(group_detail(&state, &user, &id, true).await?))
}

pub(crate) async fn readlist(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    // Only admins can edit. Read the version first: if a write lands in between, the editor
    // gets a needless conflict instead of a version newer than the body it saw.
    let version = if user.is_admin() {
        let mut db = state.pools.reader.acquire().await.map_err(db_error)?;
        group_writes::readlist_version(&mut db, &id).await?
    } else {
        None
    };
    let body = Json(group_detail(&state, &user, &id, false).await?);
    Ok(match version {
        Some(version) => ([(group_writes::VERSION_HEADER, version)], body).into_response(),
        None => body.into_response(),
    })
}

/// The list's positions in order, with null where the caller may not see the book.
pub(super) async fn readlist_slots(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let group = group_detail(&state, &user, &id, false).await?;
    let visible: HashSet<&str> = group["bookIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let members: Vec<String> = sqlx::query_scalar(
        "SELECT m.book_id FROM readlist_book m JOIN book b ON b.id=m.book_id
         WHERE m.readlist_id=? AND b.deleted_at IS NULL ORDER BY m.position,m.book_id",
    )
    .bind(&id)
    .fetch_all(&state.pools.reader)
    .await
    .map_err(db_error)?;
    let slots: Vec<Option<&str>> = members
        .iter()
        .map(|member| visible.get(member.as_str()).copied())
        .collect();
    Ok(Json(json!({"slots": slots})))
}

pub(super) async fn book_readlists(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(
        containing_groups(&state, &user, Kind::Book, &id).await?,
    ))
}

pub(super) async fn series_collections(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(
        containing_groups(&state, &user, Kind::Series, &id).await?,
    ))
}

async fn containing_groups(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
    id: &str,
) -> Result<Vec<Value>, ApiError> {
    catalog::check_listing_parent(state, user, kind, id).await?;
    Ok(groups(
        state,
        user,
        &List::default(),
        kind == Kind::Series,
        GroupFilter::Member(id),
    )
    .await?
    .rows)
}

pub(crate) fn readlist_order(ordered: bool) -> &'static str {
    if ordered {
        "readList.number,asc"
    } else {
        "metadata.releaseDate,asc"
    }
}

pub(crate) async fn readlist_cover(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, images::ImageRouteError> {
    let group = group_detail(&state, &user, &id, false).await?;
    if let Some(image) = super::group_thumbnails::selected_cover(
        &state,
        super::group_writes::GroupKind::Readlist,
        &id,
        &headers,
    )
    .await?
    {
        return Ok(image);
    }
    let first = group["bookIds"][0].as_str().ok_or_else(missing)?;
    render_book_cover(&state, &user, first, images::COVER_WIDTH, &headers).await
}

pub(crate) async fn terms(
    state: &AppState,
    user: &AuthUser,
    column: &str,
) -> Result<Vec<Value>, ApiError> {
    let sql = match column {
        "genres" => "SELECT DISTINCT json_quote(g.genre) FROM series_genre g JOIN visible_series s ON s.id=g.series_id",
        "tags" => "SELECT json_quote(t.tag) FROM series_tag t JOIN visible_series s ON s.id=t.series_id
                   UNION SELECT json_quote(t.tag) FROM book_tag t JOIN visible_book b ON b.id=t.book_id",
        "publishers" => "SELECT DISTINCT json_quote(m.publisher) FROM series_metadata m
                         JOIN visible_series s ON s.id=m.series_id WHERE m.publisher<>''",
        "authors" => "SELECT DISTINCT json_object('name',a.name,'role',a.role)
                      FROM book_author a JOIN visible_book b ON b.id=a.book_id",
        _ => unreachable!("internal referential path"),
    };
    let mut q = catalog::discovery_scope(user);
    q.push(", visible_series AS (
          SELECT s.id FROM series s WHERE s.id IN(SELECT id FROM series_scope) AND s.deleted_at IS NULL
          AND s.id NOT IN (SELECT series_id FROM hidden_series)
        ), visible_book AS (
          SELECT b.id FROM book b JOIN visible_series s ON s.id=b.series_id CROSS JOIN viewer v
          WHERE b.deleted_at IS NULL AND (v.admin OR v.all_libraries OR EXISTS(
              SELECT 1 FROM user_library_access a WHERE a.user_id=v.id AND a.library_id=b.library_id))
          AND b.id NOT IN (SELECT book_id FROM hidden_books)
        ) ")
        .push(sql)
        .push(" ORDER BY 1");
    catalog::decode(
        q.build_query_scalar::<String>()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?,
    )
}

pub(crate) async fn genres(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(terms(&state, &user, "genres").await?))
}
pub(crate) async fn tags(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(terms(&state, &user, "tags").await?))
}
pub(crate) async fn publishers(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(terms(&state, &user, "publishers").await?))
}
pub(crate) async fn authors(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(terms(&state, &user, "authors").await?))
}

#[derive(Clone, Copy)]
pub(super) enum LegacyFacet {
    Languages,
    AgeRatings,
    ReleaseYears,
    SharingLabels,
    BookTags,
}

pub(super) async fn legacy_facet(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(facet): Extension<LegacyFacet>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Result<Json<Vec<String>>, ApiError> {
    use LegacyFacet::*;
    let params = super::query::Params::parse(raw);
    let mut q = catalog::discovery_scope(&user);
    q.push(match facet {
        Languages => {
            " SELECT DISTINCT m.language AS value FROM series_metadata m
                       JOIN series i ON i.id=m.series_id CROSS JOIN viewer v WHERE m.language<>''"
        }
        AgeRatings => {
            " SELECT DISTINCT coalesce(CAST(m.age_rating AS TEXT),'None') AS value
                        FROM series_metadata m JOIN series i ON i.id=m.series_id
                        CROSS JOIN viewer v WHERE 1=1"
        }
        ReleaseYears => {
            " SELECT DISTINCT substr(m.release_date,1,4) AS value
                          FROM series_book_metadata_aggregation m JOIN series i ON i.id=m.series_id
                          CROSS JOIN viewer v WHERE m.release_date IS NOT NULL"
        }
        SharingLabels => {
            " SELECT DISTINCT m.label AS value FROM series_sharing_label m
                           JOIN series i ON i.id=m.series_id CROSS JOIN viewer v WHERE 1=1"
        }
        BookTags => {
            " SELECT DISTINCT m.tag AS value FROM book_tag m
                      JOIN book i ON i.id=m.book_id CROSS JOIN viewer v WHERE 1=1"
        }
    });
    q.push(
        " AND (v.admin OR v.all_libraries OR EXISTS(SELECT 1 FROM user_library_access a
                    WHERE a.user_id=v.id AND a.library_id=i.library_id))",
    );
    q.push(match facet {
        BookTags => {
            " AND i.series_id IN (SELECT id FROM series_scope)
                       AND i.id NOT IN (SELECT book_id FROM hidden_books)
                       AND i.series_id NOT IN (SELECT series_id FROM hidden_series)"
        }
        _ => {
            " AND i.id IN (SELECT id FROM series_scope)
                   AND i.id NOT IN (SELECT series_id FROM hidden_series)"
        }
    });
    let libraries = params.values("library_id");
    let collection = params.repeated("collection_id").first();
    let series = params.repeated("series_id").first();
    let readlist = params.repeated("readlist_id").first();
    match facet {
        BookTags if series.is_some() => {
            q.push(" AND i.series_id=").push_bind(series);
        }
        BookTags if readlist.is_some() => {
            q.push(
                " AND EXISTS(SELECT 1 FROM readlist_book r WHERE r.book_id=i.id AND r.readlist_id=",
            )
            .push_bind(readlist)
            .push(")");
        }
        _ if !libraries.is_empty() => {
            q.push(" AND i.library_id IN (SELECT value FROM json_each(")
                .push_bind(serde_json::json!(libraries).to_string())
                .push("))");
        }
        BookTags => {}
        _ if collection.is_some() => {
            q.push(" AND EXISTS(SELECT 1 FROM collection_series c WHERE c.series_id=i.id AND c.collection_id=")
                .push_bind(collection)
                .push(")");
        }
        _ => {}
    }
    q.push(match facet {
        AgeRatings => " ORDER BY value<>'None', CAST(value AS INTEGER)",
        ReleaseYears => " ORDER BY value DESC",
        BookTags | SharingLabels => " ORDER BY value COLLATE KOMGA_SORT",
        Languages => " ORDER BY value",
    });
    Ok(Json(
        q.build_query_scalar::<String>()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?,
    ))
}
