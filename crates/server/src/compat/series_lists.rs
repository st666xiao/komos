//! Query binding for the series GET endpoints in Komga 1.30.1.
use super::query::Params;
use super::{catalog, db_error, missing};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Extension, Path, RawQuery, State},
};
use catalog::{Kind, List, Match, Search};
use komga_core::{AppError, AuthUser};
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};

#[derive(Clone, Copy)]
pub(super) enum Feed {
    Latest,
    New,
    Updated,
}

impl Params {
    fn list(&self, collection: bool) -> Result<List, ApiError> {
        let pagination = self.pagination()?;
        Ok(List {
            deleted: self.boolean("deleted")?,
            series_filters: SeriesFilters::parse(self, collection)?,
            ..pagination
        })
    }
}

#[derive(Default, Debug)]
pub(crate) struct SeriesFilters {
    // SQL predicates are static. Each takes one bound scalar or JSON array.
    terms: Vec<(&'static str, Value)>,
    read_status: Vec<String>,
}

impl SeriesFilters {
    fn parse(params: &Params, collection: bool) -> Result<Self, ApiError> {
        let mut result = Self::default();
        result.strings(
            params,
            "library_id",
            "s.library_id IN (SELECT value FROM json_each(?))",
        );
        if !collection {
            if let Some(flag) = params.boolean("oneshot")? {
                result.terms.push(("s.oneshot = ?", json!(flag)));
            }
            return Ok(result);
        }
        if let Some(flag) = params.boolean("complete")? {
            result
                .terms
                .push(("(sm.total_book_count = s.book_count) = ?", json!(flag)));
        }
        let statuses =
            params.enum_values("status", &["ENDED", "ONGOING", "ABANDONED", "HIATUS"])?;
        if !statuses.is_empty() {
            result.terms.push((
                "sm.status IN (SELECT value FROM json_each(?))",
                json!(statuses),
            ));
        }
        result.read_status = params
            .enum_values("read_status", &["READ", "UNREAD", "IN_PROGRESS"])?
            .into_iter()
            .map(str::to_owned)
            .collect();
        for (key, predicate) in [
            (
                "publisher",
                "sm.publisher COLLATE KOMGA_MATCH IN (SELECT value FROM json_each(?))",
            ),
            (
                "language",
                "sm.language COLLATE KOMGA_MATCH IN (SELECT value FROM json_each(?))",
            ),
            (
                "genre",
                "EXISTS (SELECT 1 FROM series_genre g WHERE g.series_id=s.id AND g.genre COLLATE KOMGA_MATCH IN (SELECT value FROM json_each(?)))",
            ),
            (
                "tag",
                "EXISTS (SELECT 1 FROM (SELECT t.tag AS tag FROM series_tag t WHERE t.series_id=s.id UNION ALL SELECT tag.value FROM json_each(agg.tags_json) tag) WHERE tag COLLATE KOMGA_MATCH IN (SELECT value FROM json_each(?)))",
            ),
        ] {
            result.strings(params, key, predicate);
        }
        let ages = params.values("age_rating");
        if !ages.is_empty() {
            let ages: Vec<_> = ages.iter().map(|v| v.parse::<i32>().ok()).collect();
            result.terms.push((
                "EXISTS (SELECT 1 FROM json_each(?) WHERE value IS sm.age_rating)",
                json!(ages),
            ));
        }
        let years: Vec<_> = params
            .values("release_year")
            .iter()
            .filter_map(|v| v.parse::<i32>().ok())
            .collect();
        if years
            .iter()
            .any(|v| !(-999_999_998..=999_999_998).contains(v))
        {
            return Err(AppError::Internal("release year out of range".into()).into());
        }
        if !years.is_empty() {
            result.terms.push(("CAST(strftime('%Y',agg.release_date) AS INTEGER) IN (SELECT value FROM json_each(?))", json!(years)));
        }
        let authors: Vec<_> = params.authors().collect();
        if !authors.is_empty() {
            result.terms.push((
                "EXISTS (SELECT 1 FROM json_each(agg.authors_json) a, json_each(?) f
                WHERE a.value->>'name' COLLATE KOMGA_MATCH = f.value->>0
                AND a.value->>'role' COLLATE KOMGA_MATCH = f.value->>1)",
                json!(authors),
            ));
        }
        Ok(result)
    }

    fn strings(&mut self, params: &Params, key: &str, predicate: &'static str) {
        let values = params.values(key);
        if !values.is_empty() {
            self.terms.push((predicate, json!(values)));
        }
    }

    pub(super) fn apply(&self, q: &mut QueryBuilder<'_, Sqlite>) {
        if !self.read_status.is_empty() {
            q.push(" AND ")
                .push(catalog::SERIES_READ_STATUS)
                .push(" IN (SELECT value FROM json_each(")
                .push_bind(json!(self.read_status).to_string())
                .push("))");
        }
        for (predicate, value) in &self.terms {
            let (before, after) = predicate
                .split_once('?')
                .expect("one parameter per predicate");
            q.push(" AND ").push(before);
            match value.as_bool() {
                Some(flag) => q.push_bind(flag),
                None => q.push_bind(
                    value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string()),
                ),
            }
            .push(after);
        }
    }
}

#[derive(Debug)]
enum SeriesSortKey {
    Column(&'static str),
    Collection(String),
    Relevance,
}

#[derive(Debug)]
pub(super) struct SeriesSort {
    key: SeriesSortKey,
    descending: bool,
}

impl SeriesSort {
    pub(super) fn apply(&self, query: &mut QueryBuilder<'_, Sqlite>, default: &str) {
        match &self.key {
            SeriesSortKey::Column(column) => {
                query.push(*column);
            }
            SeriesSortKey::Collection(id) => {
                query.push("(SELECT position FROM collection_series WHERE series_id=s.id AND collection_id=")
                    .push_bind(id.clone()).push(")");
            }
            SeriesSortKey::Relevance => {
                query.push(default);
            }
        }
        if self.descending {
            query.push(" DESC");
        }
        query.push(",");
    }
}

fn global_query(params: &Params, groups: bool) -> Result<(List, Search), ApiError> {
    let mut filters = SeriesFilters::parse(params, true)?;
    filters.strings(params, "collection_id", "EXISTS (SELECT 1 FROM collection_series c WHERE c.series_id=s.id AND c.collection_id IN (SELECT value FROM json_each(?)))");
    filters.strings(params, "sharing_label", "EXISTS (SELECT 1 FROM series_sharing_label sl WHERE sl.series_id=s.id AND sl.label COLLATE KOMGA_MATCH IN (SELECT value FROM json_each(?)))");
    if let Some(flag) = params.boolean("oneshot")? {
        filters.terms.push(("s.oneshot = ?", json!(flag)));
    }
    if let Some((pattern, field)) = params
        .repeated("search_regex")
        .first()
        .and_then(|value| value.rsplit_once(','))
    {
        let predicate = match field.to_ascii_lowercase().as_str() {
            "title" => Some("coalesce(sm.title,'') REGEXP ?"),
            "title_sort" => Some("coalesce(sm.title_sort,'') REGEXP ?"),
            _ => None,
        };
        if let Some(predicate) = predicate {
            filters
                .terms
                .push((predicate, json!(format!("(?i){pattern}"))));
        }
    }
    let search = Search {
        full_text_search: params
            .repeated("search")
            .first()
            .filter(|value| !value.trim().is_empty())
            .cloned(),
        ..Search::default()
    };
    let pagination = if groups {
        params.pageable()
    } else {
        params.pagination()?
    };
    let list = List {
        deleted: params.boolean("deleted")?,
        series_filters: filters,
        series_order: Some(global_order(params, search.full_text_search.is_some())),
        ..pagination
    };
    Ok((list, search))
}

fn global_order(params: &Params, searchable: bool) -> Vec<SeriesSort> {
    let collection = params.values("collection_id").first().copied();
    let mut fields = params.sort_fields().peekable();
    if searchable && fields.peek().is_none() {
        return vec![SeriesSort {
            key: SeriesSortKey::Relevance,
            descending: false,
        }];
    }
    fields.filter_map(|(field, descending)| {
        let key = match field {
            "collection.number" => SeriesSortKey::Collection(collection?.to_owned()),
            "relevance" if searchable => SeriesSortKey::Relevance,
            _ => SeriesSortKey::Column(match field {
                "metadata.titleSort" => "sm.title_sort COLLATE KOMGA_SORT",
                "name" => "s.name COLLATE KOMGA_SORT",
                "created" | "createdDate" => "s.created_at",
                "lastModified" | "lastModifiedDate" => "s.updated_at",
                "booksMetadata.releaseDate" => "agg.release_date",
                "readDate" => "(SELECT max(r.read_at) FROM read_progress r JOIN book b ON b.id=r.book_id WHERE b.series_id=s.id AND r.user_id=(SELECT id FROM viewer))",
                "booksCount" => "s.book_count",
                "random" => "random()",
                _ => return None,
            }),
        };
        Some(SeriesSort { key, descending })
    }).collect()
}

pub(super) async fn global(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let (list, search) = global_query(&Params::parse(raw), false)?;
    Ok(Json(
        catalog::list(&state, &user, Kind::Series, Match::All, &list, &search)
            .await?
            .json(),
    ))
}

pub(super) async fn global_groups(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (list, search) = global_query(&Params::parse(raw), true)?;
    Ok(Json(
        catalog::alphabetical_groups(&state, &user, &list, &search).await?,
    ))
}

pub(super) async fn feed(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension(feed): Extension<Feed>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let mut list = Params::parse(raw).list(false)?;
    list.sort = Some(
        match feed {
            Feed::New => "created,desc",
            _ => "lastModified,desc",
        }
        .into(),
    );
    let scope = if matches!(feed, Feed::Updated) {
        Match::Updated
    } else {
        Match::All
    };
    Ok(Json(
        catalog::list(
            &state,
            &user,
            Kind::Series,
            scope,
            &list,
            &Search::default(),
        )
        .await?
        .json(),
    ))
}

pub(super) async fn collection(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let parsed = Params::parse(raw).list(true);
    // Spring binds query parameters before the controller looks up the
    // collection. Errors constructing a filter occur only for visible groups.
    if let Err(error @ ApiError(AppError::BadRequest(_))) = parsed {
        return Err(error);
    }
    // An unrestricted account can open an empty collection. Other accounts
    // need a visible member, before any request-specific filters are applied.
    let mut lookup = catalog::scoped(&user);
    lookup
        .push(" SELECT c.ordered FROM collection c CROSS JOIN viewer v WHERE c.id=")
        .push_bind(&id)
        .push(" AND (")
        .push(catalog::UNRESTRICTED_ACCESS)
        .push(
            " OR EXISTS (SELECT 1 FROM collection_series cs WHERE cs.collection_id=c.id
                AND cs.series_id IN (SELECT id FROM series_scope)))",
        );
    let ordered = lookup
        .build_query_scalar::<bool>()
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let mut list = parsed?;
    list.sort = Some(
        if ordered {
            "collection.number,asc"
        } else {
            "metadata.titleSort,asc"
        }
        .into(),
    );
    Ok(Json(
        catalog::list(
            &state,
            &user,
            Kind::Series,
            Match::Collection(&id),
            &list,
            &Search::default(),
        )
        .await?
        .json(),
    ))
}
