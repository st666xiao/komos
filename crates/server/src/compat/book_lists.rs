use super::{
    bad_request,
    catalog::{self, Kind, List, Match, Search},
    db_error, missing,
    query::Params,
    references,
};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Extension, Path, RawQuery, State},
};
use chrono::NaiveDate;
use komga_core::{AppError, AuthUser};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};

#[derive(Clone, Copy)]
pub(super) enum Parent {
    Series,
    ReadList,
}

#[derive(Debug, Default)]
pub(super) struct BookFilters {
    libraries: Vec<String>,
    media_status: Vec<String>,
    read_status: Vec<String>,
    tags: Vec<String>,
    authors: Vec<(String, String)>,
    released_after: Option<NaiveDate>,
}

impl BookFilters {
    fn parse(params: &Params) -> Result<Self, ApiError> {
        let strings = |values: Vec<&str>| values.into_iter().map(str::to_owned).collect();
        let media_status = params.enum_values(
            "media_status",
            &["UNKNOWN", "ERROR", "READY", "UNSUPPORTED", "OUTDATED"],
        );
        let read_status = params.enum_values("read_status", &["UNREAD", "READ", "IN_PROGRESS"]);
        // Report binding failures across all enum parameters before a null
        // element can fail inside the controller.
        let (media_status, read_status) = match (media_status, read_status) {
            (Err(error @ ApiError(AppError::BadRequest(_))), _)
            | (_, Err(error @ ApiError(AppError::BadRequest(_)))) => return Err(error),
            (media, read) => (media?, read?),
        };
        Ok(Self {
            media_status: strings(media_status),
            read_status: strings(read_status),
            tags: strings(params.values("tag")),
            ..Self::default()
        })
    }

    pub(super) fn apply(&self, q: &mut QueryBuilder<'_, Sqlite>) {
        filter_values(
            q,
            "b.library_id IN (SELECT value FROM json_each(?))",
            &self.libraries,
        );
        filter_values(
            q,
            "m.status IN (SELECT value FROM json_each(?))",
            &self.media_status,
        );
        filter_values(
            q,
            "CASE rp.completed WHEN 1 THEN 'READ' WHEN 0 THEN 'IN_PROGRESS' ELSE 'UNREAD' END
                IN (SELECT value FROM json_each(?))",
            &self.read_status,
        );
        filter_values(
            q,
            "EXISTS (SELECT 1 FROM book_tag t WHERE t.book_id=b.id AND
                t.tag COLLATE KOMGA_MATCH IN (SELECT value FROM json_each(?)))",
            &self.tags,
        );
        filter_values(
            q,
            "EXISTS (SELECT 1 FROM book_author a, json_each(?) f WHERE a.book_id=b.id
                AND a.name COLLATE KOMGA_MATCH=f.value->>0
                AND a.role COLLATE KOMGA_MATCH=f.value->>1)",
            &self.authors,
        );
        if let Some(date) = self.released_after {
            q.push(" AND bm.release_date>").push_bind(date.to_string());
        }
    }
}

fn filter_values<T: Serialize>(q: &mut QueryBuilder<'_, Sqlite>, sql: &str, values: &[T]) {
    if !values.is_empty() {
        let (before, after) = sql.split_once('?').expect("one parameter per filter");
        q.push(" AND ")
            .push(before)
            .push_bind(json!(values).to_string())
            .push(after);
    }
}

#[derive(Debug)]
pub(super) struct BookSort {
    key: BookSortKey,
    descending: bool,
}

#[derive(Debug)]
enum BookSortKey {
    Column(&'static str),
    Relevance,
}

impl BookSort {
    pub(super) fn apply(&self, q: &mut QueryBuilder<'_, Sqlite>, text: Option<&str>) {
        match self.key {
            BookSortKey::Column(column) => q.push(column),
            BookSortKey::Relevance => {
                let term = text.unwrap_or_default().trim();
                q.push("CASE WHEN bm.title COLLATE KOMGA_MATCH=")
                    .push_bind(term.to_owned())
                    .push(" OR bm.isbn=")
                    .push_bind(term.to_owned())
                    .push(" THEN 0 ELSE 1 END")
            }
        };
        if self.descending {
            q.push(" DESC");
        }
        q.push(",");
    }
}

fn book_sort(params: &Params, default: Option<BookSortKey>, searchable: bool) -> Vec<BookSort> {
    let mut requested = false;
    let mut order = Vec::new();
    for (field, descending) in params.sort_fields() {
        requested = true;
        if field == "relevance" && searchable {
            order.push(BookSort {
                key: BookSortKey::Relevance,
                descending,
            });
            continue;
        }
        let column = match field {
            "name" => "b.name COLLATE KOMGA_SORT",
            "series" => "sm.title_sort COLLATE KOMGA_SORT",
            "created" | "createdDate" => "b.created_at",
            "lastModified" | "lastModifiedDate" => "b.updated_at",
            "fileSize" | "size" => "b.file_size",
            "fileHash" => "b.file_hash",
            "url" => "b.path COLLATE KOMGA_FILE_URI",
            "media.status" => "m.status COLLATE NOCASE",
            "media.comment" => "m.comment COLLATE NOCASE",
            "media.mediaType" => "m.media_type COLLATE NOCASE",
            "media.pagesCount" => "m.page_count",
            "metadata.title" => "bm.title COLLATE KOMGA_SORT",
            "metadata.numberSort" => "bm.number_sort",
            "metadata.releaseDate" => "bm.release_date",
            "readProgress.lastModified" => "rp.updated_at",
            "readProgress.readDate" => "rp.read_at",
            _ => continue,
        };
        order.push(BookSort {
            key: BookSortKey::Column(column),
            descending,
        });
    }
    if !requested && let Some(key) = default {
        order.push(BookSort {
            key,
            descending: false,
        });
    }
    order
}

fn parse_list(query: &Params, parent: Parent) -> Result<List, ApiError> {
    let pagination = query.pagination()?;
    let deleted = query.boolean("deleted")?;
    let mut book_filters = BookFilters::parse(query)?;
    if matches!(parent, Parent::ReadList) {
        book_filters.libraries = query
            .values("library_id")
            .into_iter()
            .map(str::to_owned)
            .collect();
    }
    book_filters.authors = query
        .authors()
        .map(|(name, role)| (name.to_owned(), role.to_owned()))
        .collect();
    Ok(List {
        deleted,
        book_filters,
        book_order: matches!(parent, Parent::Series)
            .then(|| book_sort(query, Some(BookSortKey::Column("bm.number_sort")), false)),
        ..pagination
    })
}

pub(super) async fn global(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let query = Params::parse(raw);
    let mut params = query.pagination()?;
    let released_after = query
        .repeated("released_after")
        .first()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(parse_release_date)
        .transpose()?;
    let mut book_filters = BookFilters::parse(&query)?;
    book_filters.released_after = released_after;
    book_filters.libraries = query
        .values("library_id")
        .into_iter()
        .map(str::to_owned)
        .collect();
    params.book_filters = book_filters;
    let search = Search {
        full_text_search: query
            .repeated("search")
            .first()
            .filter(|value| !value.trim().is_empty())
            .cloned(),
        ..Search::default()
    };
    let searchable = search.full_text_search.is_some();
    let order = book_sort(
        &query,
        searchable.then_some(BookSortKey::Relevance),
        searchable,
    );
    let relevance_only = order
        .iter()
        .all(|item| matches!(item.key, BookSortKey::Relevance));
    params.book_order = Some(order);
    let mut page = catalog::list(&state, &user, Kind::Book, Match::All, &params, &search).await?;
    if relevance_only && page.total == 0 {
        page.sorted = false;
    }
    Ok(Json(page.json()))
}

pub(super) async fn duplicates(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(super::forbidden());
    }
    let query = Params::parse(raw);
    let mut list = query.pagination()?;
    list.book_order = Some(if list.unpaged {
        Vec::new()
    } else {
        book_sort(&query, Some(BookSortKey::Column("b.file_hash")), false)
    });
    Ok(Json(
        catalog::list(
            &state,
            &user,
            Kind::Book,
            Match::Duplicates,
            &list,
            &Search::default(),
        )
        .await?
        .json(),
    ))
}

fn parse_release_date(value: &str) -> Result<NaiveDate, ApiError> {
    let (date, suffix) = NaiveDate::parse_and_remainder(value, "%Y-%m-%d")
        .map_err(|_| bad_request("released_after must be an ISO date"))?;
    // ISO_DATE permits an offset, which Java LocalDate does not use.
    let offset = suffix.is_empty()
        || suffix.eq_ignore_ascii_case("z")
        || NaiveDate::parse_from_str(value, "%Y-%m-%d%:z").is_ok();
    if !value.starts_with(&date.to_string()) || !offset {
        return Err(bad_request("released_after must be an ISO date"));
    }
    Ok(date)
}

pub(super) async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(parent): Extension<Parent>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let parsed = parse_list(&Params::parse(raw), parent);
    // Spring rejects conversion errors at binding, then checks the parent
    // before constructing filters (which can fail on null enum list entries).
    if let Err(error @ ApiError(AppError::BadRequest(_))) = parsed {
        return Err(error);
    }
    let (filter, order) = match parent {
        Parent::Series => {
            catalog::check_listing_parent(&state, &user, Kind::Series, &id).await?;
            (Match::Series(&id), None)
        }
        Parent::ReadList => {
            let ordered = visible_readlist_order(&state, &user, &id).await?;
            (
                Match::ReadList(&id),
                Some(references::readlist_order(ordered).into()),
            )
        }
    };
    let mut params = parsed?;
    params.sort = order;
    Ok(Json(
        catalog::list(
            &state,
            &user,
            Kind::Book,
            filter,
            &params,
            &Search::default(),
        )
        .await?
        .json(),
    ))
}

async fn visible_readlist_order(
    state: &AppState,
    user: &AuthUser,
    id: &str,
) -> Result<bool, ApiError> {
    let mut query = catalog::scoped(user);
    query
        .push(" SELECT rl.ordered FROM readlist rl CROSS JOIN viewer v WHERE rl.id=")
        .push_bind(id)
        .push(" AND (")
        .push(catalog::UNRESTRICTED_ACCESS)
        .push(
            " OR EXISTS (SELECT 1 FROM readlist_book member JOIN book b ON b.id=member.book_id
              WHERE member.readlist_id=rl.id AND b.series_id IN (SELECT id FROM series_scope) AND ",
        )
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push("))");
    query
        .build_query_scalar()
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)
}
