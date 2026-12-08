//! Komga's referential GET endpoints share visibility, filtering and paging.
use super::{bad_request, catalog, db_error, query::Params};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json, Router,
    extract::{Extension, RawQuery, State},
    routing::get,
};
use komga_core::{AppError, AuthUser};
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};
use tokio_stream::StreamExt;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Term {
    Author,
    AuthorName,
    AuthorRole,
    Genre,
    Language,
    Publisher,
    AgeRating,
    SharingLabel,
    Tag,
    SeriesTag,
    BookTag,
    ReleaseYear,
    Entity,
    EntityKind,
    EntityName,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    Legacy,
    V2,
    V3,
}

pub(super) fn routes() -> Router<AppState> {
    use Term::*;
    use Version::*;

    let mut router = Router::new();
    for (path, version, term) in [
        ("/api/v1/authors/names", Legacy, AuthorName),
        ("/api/v1/authors/roles", Legacy, AuthorRole),
        ("/api/v1/tags/series", Legacy, SeriesTag),
        ("/api/v2/authors", V2, Author),
        ("/api/v2/authors/names", V2, AuthorName),
        ("/api/v2/authors/roles", V2, AuthorRole),
        ("/api/v2/genres", V2, Genre),
        ("/api/v2/languages", V2, Language),
        ("/api/v2/publishers", V2, Publisher),
        ("/api/v2/age-ratings", V2, AgeRating),
        ("/api/v2/sharing-labels", V2, SharingLabel),
        ("/api/v2/tags", V2, Tag),
        ("/api/v2/series/release-years", V2, ReleaseYear),
        ("/api/v3/notable-entities", V3, Entity),
        ("/api/v3/notable-entities/kinds", V3, EntityKind),
        ("/api/v3/notable-entities/names", V3, EntityName),
    ] {
        router = router.route(path, get(list).layer(Extension((version, term))));
    }
    router
}

#[derive(Clone, Copy)]
enum Scope<'a> {
    All,
    Library(&'a [String]),
    Collection(&'a [String]),
    Series(&'a [String]),
    ReadList(&'a [String]),
}

fn ids(params: &Params, key: &str, legacy: bool) -> Vec<String> {
    if legacy {
        return params.repeated(key).first().cloned().into_iter().collect();
    }
    params.values(key).into_iter().map(str::to_owned).collect()
}

async fn list(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Extension((version, mut term)): Extension<(Version, Term)>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    use Term::*;
    let params = Params::parse(raw);
    let legacy = version == Version::Legacy;
    let page = if legacy {
        catalog::List {
            unpaged: true,
            ..Default::default()
        }
    } else {
        params.pagination()?
    };
    if term == Tag {
        term = match first(&params, "include").unwrap_or("").trim() {
            "" | "BOTH" => Tag,
            "SERIES" => SeriesTag,
            "BOOK" => BookTag,
            _ => return Err(bad_request("invalid tags source")),
        };
    }
    let libraries = ids(&params, "library_id", legacy);
    let collections = ids(&params, "collection_id", legacy);
    let series = ids(&params, "series_id", false);
    let readlists = ids(&params, "readlist_id", false);
    let from_members = matches!(
        term,
        Author
            | AuthorName
            | AuthorRole
            | Tag
            | SeriesTag
            | BookTag
            | Entity
            | EntityKind
            | EntityName
    ) && !legacy;
    let scope = if legacy && term != SeriesTag {
        Scope::All
    } else if !libraries.is_empty() {
        Scope::Library(&libraries)
    } else if !collections.is_empty() {
        Scope::Collection(&collections)
    } else if from_members && !series.is_empty() {
        Scope::Series(&series)
    } else if from_members && !readlists.is_empty() {
        Scope::ReadList(&readlists)
    } else {
        Scope::All
    };
    let mut query = scoped(&user, scope, term);
    let category = match term {
        Author | AuthorName if !legacy => first(&params, "role"),
        Entity | EntityName => first(&params, "kind"),
        _ => None,
    };
    if let Some(category) = category {
        query.push(match term {
            Author | AuthorName => " AND t.role=",
            _ => " AND t.kind=",
        });
        query.push_bind(category);
    }
    query.push(")");
    query.push(match term {
        AgeRating => " ORDER BY CAST(value AS INTEGER)",
        ReleaseYear => " ORDER BY CAST(value AS INTEGER) DESC",
        AuthorRole | EntityKind => " ORDER BY value",
        _ => " ORDER BY value COLLATE KOMGA_SORT, category",
    });

    let search = match term {
        AgeRating | ReleaseYear | AuthorRole | EntityKind => None,
        SeriesTag if legacy => None,
        _ => first(&params, "search").map(fold),
    };
    let mut terms = query
        .build_query_as::<(Option<String>, Option<String>)>()
        .fetch(&state.pools.reader);
    let requested_size = i64::from(page.size.unwrap_or(20));
    let number = if page.unpaged {
        0
    } else {
        i64::from(page.page)
    };
    let offset = number * requested_size;
    let mut content = Vec::new();
    let mut total = 0;
    while let Some(row) = terms.next().await {
        let (value, category) = row.map_err(db_error)?;
        if let Some(search) = &search
            && !value
                .as_deref()
                .is_some_and(|value| fold(value).contains(search))
        {
            continue;
        }
        if (page.unpaged || (offset..offset + requested_size).contains(&total))
            && let Some(value) = value
        {
            content.push(match term {
                Author => json!({"name": value, "role": category}),
                Entity => json!({"name": value, "kind": category}),
                AgeRating => json!(value.parse::<i64>().map_err(|error| {
                    AppError::Database(format!("invalid dictionary age rating: {error}"))
                })?),
                _ => json!(value),
            });
        }
        total += 1;
    }
    let count = content.len() as i64;
    // Upstream counts distinct database values before discarding nulls.
    // Spring PageImpl adjusts the total on a nonempty last page.
    if page.unpaged || (count > 0 && offset + requested_size > total) {
        total = offset + count;
    }
    let size = if page.unpaged {
        total.max(20)
    } else {
        requested_size
    };
    let body = match version {
        Version::Legacy => json!(content),
        Version::V2 => catalog::Page {
            rows: content,
            total,
            number,
            size,
            sorted: true,
        }
        .json(),
        Version::V3 => {
            let size = if page.unpaged { count } else { size };
            let pages = if page.unpaged {
                i64::from(total > 0)
            } else {
                (total + size - 1) / size
            };
            json!({
                "content":content, "page":number, "size":size, "totalElements":total,
                "totalPages":pages, "first":number==0, "last":number+1>=pages,
            })
        }
    };
    Ok(Json(body))
}

fn first<'a>(params: &'a Params, key: &str) -> Option<&'a str> {
    params.repeated(key).first().map(String::as_str)
}

fn fold(value: &str) -> String {
    value
        .nfd()
        .filter(|ch| !('\u{0300}'..='\u{036f}').contains(ch))
        .map(|ch| match ch {
            'ł' | 'Ł' => 'l',
            _ => ch.to_ascii_lowercase(),
        })
        .collect()
}

fn scoped<'a>(user: &'a AuthUser, filter: Scope<'_>, term: Term) -> QueryBuilder<'a, Sqlite> {
    use Term::*;
    let mut query = catalog::discovery_scope(user);
    query
        .push(", visible_series AS (SELECT b.id FROM series b CROSS JOIN viewer v WHERE ")
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push(
            " AND b.id IN (SELECT id FROM series_scope)
                AND b.id NOT IN (SELECT series_id FROM hidden_series)",
        );
    match filter {
        Scope::Library(ids) => restrict(&mut query, "b.library_id", ids),
        Scope::Collection(ids) => {
            query.push(" AND EXISTS (SELECT 1 FROM collection_series c WHERE c.series_id=b.id");
            restrict(&mut query, "c.collection_id", ids);
            query.push(")");
        }
        Scope::Series(ids) => restrict(&mut query, "b.id", ids),
        Scope::All | Scope::ReadList(_) => {}
    }
    query
        .push(
            "), visible_book AS (
          SELECT b.id,b.series_id FROM book b JOIN visible_series s ON s.id=b.series_id
          CROSS JOIN viewer v WHERE ",
        )
        .push(catalog::BOOK_LIBRARY_ACCESS)
        .push(" AND b.id NOT IN (SELECT book_id FROM hidden_books))");
    if let Scope::ReadList(ids) = filter {
        query.push(
            ", readlist_members AS (SELECT DISTINCT b.id,b.series_id
            FROM visible_book b JOIN readlist_book r ON r.book_id=b.id WHERE 1=1",
        );
        restrict(&mut query, "r.readlist_id", ids);
        query.push(")");
    }

    query.push(" SELECT value,category FROM (");
    query.push(match term {
        Author => " SELECT DISTINCT t.name AS value,t.role AS category FROM book_author t",
        AuthorName => " SELECT DISTINCT t.name AS value,NULL AS category FROM book_author t",
        AuthorRole => " SELECT DISTINCT t.role AS value,NULL AS category FROM book_author t",
        Genre => " SELECT DISTINCT t.genre AS value,NULL AS category FROM series_genre t",
        Language => " SELECT DISTINCT t.language AS value,NULL AS category FROM series_metadata t",
        Publisher => " SELECT DISTINCT t.publisher AS value,NULL AS category FROM series_metadata t",
        AgeRating => " SELECT DISTINCT CAST(t.age_rating AS TEXT) AS value,NULL AS category FROM series_metadata t",
        SharingLabel => " SELECT DISTINCT t.label AS value,NULL AS category FROM series_sharing_label t",
        Tag | SeriesTag => " SELECT DISTINCT t.tag AS value,NULL AS category FROM series_tag t",
        BookTag => " SELECT DISTINCT t.tag AS value,NULL AS category FROM book_tag t",
        ReleaseYear => " SELECT DISTINCT CAST(CAST(substr(t.release_date,1,4) AS INTEGER) AS TEXT)
                             AS value,NULL AS category FROM (
                         SELECT a.series_id, CASE WHEN EXISTS (
                             SELECT 1 FROM book b JOIN hidden_books h ON h.book_id=b.id
                             WHERE b.series_id=a.series_id
                         ) THEN (
                             SELECT min(m.release_date) FROM visible_book b
                             JOIN book_metadata m ON m.book_id=b.id WHERE b.series_id=a.series_id
                         ) ELSE a.release_date END AS release_date
                         FROM series_book_metadata_aggregation a
                       ) t",
        Entity => " SELECT DISTINCT t.name AS value,t.kind AS category FROM book_notable_entity t",
        EntityKind => " SELECT DISTINCT t.kind AS value,NULL AS category FROM book_notable_entity t",
        EntityName => " SELECT DISTINCT t.name AS value,NULL AS category FROM book_notable_entity t",
    });
    match term {
        Author | AuthorName | AuthorRole | BookTag | Entity | EntityKind | EntityName => {
            query
                .push(" WHERE t.book_id IN (SELECT id FROM ")
                .push(if matches!(filter, Scope::ReadList(_)) {
                    "readlist_members"
                } else {
                    "visible_book"
                })
                .push(")");
        }
        _ => {
            query
                .push(" WHERE t.series_id IN (SELECT ")
                .push(if matches!(filter, Scope::ReadList(_)) {
                    "series_id FROM readlist_members"
                } else {
                    "id FROM visible_series"
                })
                .push(")");
        }
    }
    match term {
        Language => {
            query.push(" AND t.language<>''");
        }
        Publisher => {
            query.push(" AND t.publisher<>''");
        }
        Tag => {
            // BOTH filters by series membership even when the filter is a
            // readlist. Derive book tags from visible books so hidden books
            // cannot contribute values through cached series aggregation.
            query.push(
                " UNION SELECT t.tag AS value,NULL AS category FROM book_tag t
                         JOIN visible_book b ON b.id=t.book_id",
            );
            if matches!(filter, Scope::ReadList(_)) {
                query.push(" WHERE b.series_id IN (SELECT series_id FROM readlist_members)");
            }
        }
        _ => {}
    }
    query
}

fn restrict(query: &mut QueryBuilder<'_, Sqlite>, column: &'static str, ids: &[String]) {
    query
        .push(" AND ")
        .push(column)
        .push(" IN (SELECT value FROM json_each(")
        .push_bind(json!(ids).to_string())
        .push("))");
}
