use axum::extract::{Extension, Query, State};
use axum::middleware;
use axum::routing::{get, patch};
use axum::{Json, Router};
use komga_core::{AuthUser, han};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{QueryBuilder, Sqlite};

use crate::compat::text_match::{exact_glob, push_contains};
use crate::compat::{
    authenticate, bad_request, catalog, db_error, json_error, references, search_syntax,
};
use crate::error::ApiError;
use crate::state::AppState;

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/rr/v1/search", get(search))
        .route("/api/rr/v1/search/groups", get(references::search_groups))
        .route(
            "/api/rr/v1/collections/{id}/summary",
            patch(references::update_collection_summary),
        )
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

/// Spellings of one term looked up in the index before scanning is cheaper.
const MAX_SPELLINGS: usize = 64;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SearchQuery {
    q: String,
    /// Query in the syntax of the compatible catalog search, applied besides `q`.
    syntax: Option<String>,
    include_hidden: bool,
    hidden: Option<bool>,
    favorite: Option<bool>,
    want: Option<bool>,
    library_id: Option<String>,
    library_ids: Option<String>,
    count_by_library: bool,
    count_format: Option<String>,
    count_finished: bool,
    format: Option<String>,
    finished: bool,
    /// Also count results per format and reading status, each without its own filter.
    facets: bool,
    series_id: Option<String>,
    tag: Option<String>,
    read_status: Option<ReadStatus>,
    excluded_read_status: Option<ReadStatus>,
    ai_generated: Option<bool>,
    min_score: Option<f64>,
    rating_source: Option<String>,
    sort: Sort,
    page: u32,
    size: Option<u16>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Sort {
    #[default]
    Relevance,
    Title,
    Score,
    CreatedDate,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ReadStatus {
    Unread,
    InProgress,
    Read,
}

impl ReadStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Unread => "UNREAD",
            Self::InProgress => "IN_PROGRESS",
            Self::Read => "READ",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchPage {
    content: Vec<Value>,
    total_elements: i64,
    page: u32,
    size: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_counts: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    facets: Option<Value>,
}

// The media type decides, then the file extension.
const FORMAT: &str = "CASE substr(m.media_type,1,instr(m.media_type||';',';')-1)
    WHEN 'application/zip' THEN 'CBZ' WHEN 'application/x-rar-compressed' THEN 'CBR'
    WHEN 'application/pdf' THEN 'PDF' WHEN 'application/epub+zip' THEN 'EPUB'
    ELSE CASE WHEN b.path LIKE '%.cbz' THEN 'CBZ' WHEN b.path LIKE '%.cbr' THEN 'CBR'
              WHEN b.path LIKE '%.pdf' THEN 'PDF' WHEN b.path LIKE '%.epub' THEN 'EPUB' END
    END";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Facet {
    Library,
    Status,
    Format,
}

/// Narrow `filtered` to the chosen facets, except the one being counted.
fn facet_filters(
    query: &mut QueryBuilder<'_, Sqlite>,
    params: &SearchQuery,
    counted: Option<Facet>,
) -> Result<(), ApiError> {
    if counted != Some(Facet::Library)
        && let Some(library_ids) = &params.library_ids
    {
        let ids: Vec<_> = library_ids.split(',').filter(|id| !id.is_empty()).collect();
        if !ids.is_empty() {
            query
                .push(" AND library_id IN (SELECT value FROM json_each(")
                .push_bind(serde_json::to_string(&ids).map_err(json_error)?)
                .push("))");
        }
    }
    if counted != Some(Facet::Status)
        && let Some(status) = params.read_status
    {
        query.push(" AND read_status=").push_bind(status.label());
    }
    // Older clients only ask for these two in the library counts.
    let for_libraries = counted == Some(Facet::Library);
    let format = params.format.as_ref().or(if for_libraries {
        params.count_format.as_ref()
    } else {
        None
    });
    if counted != Some(Facet::Format)
        && let Some(format) = format
    {
        query.push(" AND format=").push_bind(format.clone());
    }
    if params.finished || for_libraries && params.count_finished {
        query.push(" AND finished");
    }
    Ok(())
}

// These are the bracketed title markers and exact tags used by the old client.
pub(crate) const AI_MATCH: &str = "(EXISTS(
    SELECT 1 FROM (SELECT lower(b.name || char(10) || b.title) AS text)
    WHERE text GLOB '*[[(（【]ai生成*' OR text GLOB '*[[(（【]ai绘画*'
       OR text GLOB '*[[(（【]ai generated*' OR text GLOB '*[[(（【]ai-generated*'
) OR EXISTS(
    SELECT 1 FROM book_tag t WHERE t.book_id=b.id AND t.tag IN ('AI生成','AI Generated')
))";

async fn search(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<SearchQuery>,
) -> Result<Json<SearchPage>, ApiError> {
    let size = params.size.unwrap_or(20);
    if !(1..=100).contains(&size) {
        return Err(bad_request("size must be between 1 and 100"));
    }
    if params.q.chars().count() > 256 || params.q.contains('\0') {
        return Err(bad_request("invalid search text"));
    }
    if params.min_score.is_some_and(|score| !score.is_finite()) {
        return Err(bad_request("minScore must be finite"));
    }
    if params
        .syntax
        .as_ref()
        .is_some_and(|text| text.chars().count() > 1024 || text.contains('\0'))
    {
        return Err(bad_request("invalid search syntax"));
    }
    let words: Vec<_> = params.q.split_whitespace().collect();
    let terms = words.clone();
    if terms.len() > 16 {
        return Err(bad_request("search supports up to 16 terms"));
    }
    // SQLite receives a bound conjunction of quoted literals, never query syntax.
    let (long, short): (Vec<_>, Vec<_>) = terms
        .into_iter()
        .partition(|term| term.chars().count() >= 3);
    // The index holds titles as published, so ask for every form of a character.
    // A term with too many combinations is compared against the text instead.
    let mut scanned = short;
    let fts_terms = long
        .into_iter()
        .filter_map(|term| match han::spellings(term, MAX_SPELLINGS) {
            Some(spellings) => Some(format!(
                "({})",
                spellings
                    .iter()
                    .map(|text| format!("\"{}\"", text.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(" OR ")
            )),
            None => {
                scanned.push(term);
                None
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    let using_fts = !fts_terms.is_empty();

    let mut query = catalog::scoped(&user);
    if using_fts {
        query
            .push(
                ", candidates AS MATERIALIZED (
                SELECT rowid, bm25(rr_book_search_fts) AS relevance
                FROM rr_book_search_fts WHERE rr_book_search_fts MATCH ",
            )
            .push_bind(fts_terms)
            .push(")");
    }
    query.push(
        ", matched AS (
            SELECT b.id, b.series_id, b.library_id, b.created_at, b.name,
            coalesce(bm.title,b.name) AS title,
            coalesce(sm.title,s.name) AS series_title,
            (SELECT title FROM display_title t WHERE t.entity='book' AND t.target_id=b.id) AS display_title,
            (SELECT title FROM display_title t WHERE t.entity='series' AND t.target_id=s.id) AS series_display_title,
            coalesce(ub.favorite,0) AS favorite,
            coalesce(ub.want,0) AS want,
            CASE WHEN ub.hidden=1 THEN ub.updated_at END AS hidden_updated_at,
            (coalesce(ub.hidden,0) OR coalesce(us.hidden,0)) AS hidden,
            CASE WHEN rp.completed<>0 THEN 'READ' WHEN rp.book_id IS NOT NULL THEN 'IN_PROGRESS'
                 ELSE 'UNREAD' END AS read_status,
            (SELECT max(score) FROM ext_rating r WHERE r.book_id=b.id",
    );
    if let Some(source) = &params.rating_source {
        query.push(" AND r.source=").push_bind(source);
    }
    query.push(") AS score, ");
    let need_format = params.format.is_some() || params.count_format.is_some() || params.facets;
    query.push(if need_format { FORMAT } else { "NULL" });
    query.push(" AS format, coalesce(sm.status,'')='ENDED' AS finished, ");
    if let Some(syntax) = &params.syntax {
        query
            .push("(CASE WHEN bm.title COLLATE KOMGA_MATCH=")
            .push_bind(syntax.trim().to_owned())
            .push(" OR bm.isbn=")
            .push_bind(syntax.trim().to_owned())
            .push(" THEN 0.0 ELSE 1.0 END)");
    } else {
        query.push(if using_fts { "c.relevance" } else { "0.0" });
        if !words.is_empty() {
            // A work whose whole title was typed comes before works that mention it.
            let title = exact_glob(&words.join(" "));
            for column in ["coalesce(sm.title,s.name)", "coalesce(bm.title,b.name)"] {
                query
                    .push("-1000.0*(lower(")
                    .push(column)
                    .push(") GLOB ")
                    .push_bind(title.clone())
                    .push(")");
            }
            query
                .push(
                    "-1000.0*EXISTS(SELECT 1 FROM display_title t WHERE
                     (t.entity='series' AND t.target_id=s.id OR t.entity='book' AND t.target_id=b.id)
                     AND lower(t.title) GLOB ",
                )
                .push_bind(title)
                .push(")");
        }
    }
    query.push(
        " AS relevance
            FROM book b JOIN series s ON s.id=b.series_id CROSS JOIN viewer v
            LEFT JOIN book_metadata bm ON bm.book_id=b.id
            LEFT JOIN series_metadata sm ON sm.series_id=s.id
            LEFT JOIN user_series_state us ON us.series_id=s.id AND us.user_id=v.id
            LEFT JOIN user_book_state ub ON ub.book_id=b.id AND ub.user_id=v.id
            LEFT JOIN read_progress rp ON rp.book_id=b.id AND rp.user_id=v.id",
    );
    if need_format || params.syntax.is_some() {
        query.push(" LEFT JOIN media m ON m.book_id=b.id");
    }
    if using_fts || !scanned.is_empty() {
        query.push(" JOIN rr_book_search_document d ON d.book_id=b.id");
    }
    if using_fts {
        query.push(" JOIN candidates c ON c.rowid=d.id");
    }
    query
        .push(
            " WHERE b.deleted_at IS NULL AND s.deleted_at IS NULL
              AND s.id IN (SELECT id FROM series_scope) AND ",
        )
        .push(catalog::BOOK_LIBRARY_ACCESS);
    for term in &scanned {
        query.push(" AND ");
        push_contains(&mut query, "d.document", term);
    }
    if let Some(syntax) = &params.syntax {
        search_syntax::apply(&mut query, catalog::Kind::Book, syntax, None)?;
    }
    if let Some(library_id) = &params.library_id {
        query.push(" AND b.library_id=").push_bind(library_id);
    }
    if let Some(series_id) = &params.series_id {
        query.push(" AND b.series_id=").push_bind(series_id);
    }
    if let Some(tag) = &params.tag {
        query
            .push(" AND EXISTS(SELECT 1 FROM book_tag t WHERE t.book_id=b.id AND t.tag=")
            .push_bind(tag)
            .push(" COLLATE KOMGA_MATCH)");
    }
    query.push("), filtered AS MATERIALIZED (SELECT * FROM matched b WHERE 1=1");
    let hidden = params
        .hidden
        .or_else(|| (!params.include_hidden).then_some(false));
    for (column, value) in [
        ("hidden", hidden),
        ("favorite", params.favorite),
        ("want", params.want),
    ] {
        if let Some(value) = value {
            query.push(" AND ").push(column).push("=").push_bind(value);
        }
    }
    if let Some(value) = params.ai_generated {
        query
            .push(" AND ")
            .push(AI_MATCH)
            .push("=")
            .push_bind(value);
    }
    if let Some(status) = params.excluded_read_status {
        query.push(" AND read_status<>").push_bind(status.label());
    }
    if let Some(score) = params.min_score {
        query.push(" AND score>=").push_bind(score);
    }

    query.push("), selected AS (SELECT * FROM filtered WHERE 1=1");
    facet_filters(&mut query, &params, None)?;
    let sort = match params.sort {
        Sort::Relevance => "relevance,",
        Sort::Title => "",
        Sort::Score => "score DESC,",
        Sort::CreatedDate => "created_at DESC,",
    };
    let title_sort = "coalesce(display_title,title) COLLATE KOMGA_SORT,id";
    query
        .push("), paged AS MATERIALIZED (SELECT * FROM selected ORDER BY ")
        .push(sort)
        .push(title_sort)
        .push(" LIMIT ")
        .push_bind(i64::from(size))
        .push(" OFFSET ")
        .push_bind(i64::from(params.page) * i64::from(size))
        .push(
            ")
            SELECT (SELECT count(*) FROM selected), (SELECT json_group_array(json(item)) FROM (
                SELECT json_object(
                    'id',id,'seriesId',series_id,'libraryId',library_id,
                    'title',title,'seriesTitle',series_title,
                    'displayTitle',display_title,'seriesDisplayTitle',series_display_title,
                    'favorite',json(iif(favorite,'true','false')),
                    'want',json(iif(want,'true','false')),
                    'hidden',json(iif(hidden,'true','false')),
                    'hiddenUpdatedAt',hidden_updated_at,
                    'aiGenerated',json(iif(",
        )
        .push(AI_MATCH)
        .push(
            ",'true','false')),
                    'readStatus',read_status,'score',score
                ) AS item FROM paged b ORDER BY ",
        )
        .push(sort)
        .push(title_sort)
        .push(")), ");
    if params.count_by_library {
        query.push(
            "(SELECT json_group_object(library_id, hits) FROM (
                SELECT library_id, count(*) AS hits FROM filtered WHERE 1=1",
        );
        facet_filters(&mut query, &params, Some(Facet::Library))?;
        query.push(" GROUP BY library_id))");
    } else {
        query.push("NULL");
    }
    if params.facets {
        query.push(
            ", json_object('series',(SELECT count(DISTINCT series_id) FROM selected),
            'readStatus',json((SELECT json_group_object(read_status, hits) FROM (
                SELECT read_status, count(*) AS hits FROM filtered WHERE 1=1",
        );
        facet_filters(&mut query, &params, Some(Facet::Status))?;
        query.push(
            " GROUP BY read_status))),
            'formats',json((SELECT json_group_object(format, hits) FROM (
                SELECT format, count(*) AS hits FROM filtered WHERE format IS NOT NULL",
        );
        facet_filters(&mut query, &params, Some(Facet::Format))?;
        query.push(" GROUP BY format))))");
    } else {
        query.push(", NULL");
    }
    let (total_elements, content, library_counts, facets): (
        i64,
        String,
        Option<String>,
        Option<String>,
    ) = query
        .build_query_as()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut content: Vec<Value> = serde_json::from_str(&content).map_err(json_error)?;
    let words: Vec<_> = words.into_iter().map(han::fold).collect();
    for item in &mut content {
        // Lets the search box offer the series itself, not only its volumes.
        let series_matched = !words.is_empty()
            && ["seriesTitle", "seriesDisplayTitle"].iter().any(|key| {
                item[*key].as_str().is_some_and(|title| {
                    let title = han::fold(title);
                    words.iter().all(|word| title.contains(word))
                })
            });
        item["seriesMatched"] = series_matched.into();
    }
    Ok(Json(SearchPage {
        content,
        total_elements,
        page: params.page,
        size,
        library_counts: library_counts
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .map_err(json_error)?,
        facets: facets
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .map_err(json_error)?,
    }))
}
