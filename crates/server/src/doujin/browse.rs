use super::{
    DoujinBookCard, batch_tag_zh_names, display_tag_zh, hydrate_book_cards, load_alias_reverse_map,
    parse_event_label, push_book_matches_any_blocked, push_visible_doujin_scope,
    resolve_blocked_tags, resolve_tag_value,
};
use crate::{compat::bad_request, compat::db_error, error::ApiError, state::AppState};
use axum::{
    Extension, Json,
    extract::{Path, RawQuery, State},
};
use komga_core::AuthUser;
use komga_metadata::parse_event_key;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BrowseKind {
    Parody,
    Event,
    Translator,
}

impl BrowseKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Parody => "parody",
            Self::Event => "event",
            Self::Translator => "translator",
        }
    }
}

#[derive(Default)]
struct BrowseListParams {
    library_ids: Vec<String>,
    search: Option<String>,
    sort: Option<String>,
    page: u32,
    size: u32,
    unpaged: bool,
    ignore_blocked: bool,
    include_hidden: bool,
}

fn parse_browse_list_params(raw_query: Option<&str>) -> Result<BrowseListParams, ApiError> {
    let mut out = BrowseListParams {
        size: 40,
        ..Default::default()
    };
    let Some(raw) = raw_query else {
        return Ok(out);
    };
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        let val = v.trim();
        match k.as_ref() {
            "libraryId" | "library_id" if !val.is_empty() => out.library_ids.push(val.to_owned()),
            "search" | "q" if !val.is_empty() => out.search = Some(val.to_owned()),
            "sort" if !val.is_empty() => out.sort = Some(val.to_owned()),
            "page" if !val.is_empty() => {
                out.page = val
                    .parse::<u32>()
                    .map_err(|_| bad_request("page must be a non-negative integer"))?;
            }
            "size" if !val.is_empty() => {
                out.size = val
                    .parse::<u32>()
                    .map_err(|_| bad_request("size must be a positive integer"))?
                    .clamp(1, 200);
            }
            "unpaged" => {
                out.unpaged = matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            "ignoreBlocked" => {
                out.ignore_blocked =
                    matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            "includeHidden" => {
                out.include_hidden =
                    matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            _ => {}
        }
    }
    Ok(out)
}

#[derive(Default)]
struct BrowseDetailParams {
    library_ids: Vec<String>,
    group_by: Option<String>,
    event: Option<String>,
    circle: Option<String>,
    character: Option<String>,
    ignore_blocked: bool,
    include_hidden: bool,
}

fn parse_browse_detail_params(raw_query: Option<&str>) -> BrowseDetailParams {
    let mut out = BrowseDetailParams::default();
    let Some(raw) = raw_query else {
        return out;
    };
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        let val = v.trim();
        match k.as_ref() {
            "libraryId" | "library_id" if !val.is_empty() => out.library_ids.push(val.to_owned()),
            "groupBy" if !val.is_empty() => out.group_by = Some(val.to_ascii_lowercase()),
            "event" if !val.is_empty() => out.event = Some(val.to_owned()),
            "circle" | "group" if !val.is_empty() => out.circle = Some(val.to_owned()),
            "character" if !val.is_empty() => out.character = Some(val.to_owned()),
            "ignoreBlocked" => {
                out.ignore_blocked =
                    matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            "includeHidden" => {
                out.include_hidden =
                    matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            _ => {}
        }
    }
    out
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BrowseSummaryItem {
    name: String,
    name_zh: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort_order: Option<i64>,
    book_count: usize,
    circle_count: usize,
    latest_event: Option<String>,
    latest_event_key: Option<String>,
    latest_event_label: Option<String>,
    cover_book_ids: Vec<String>,
    top_circles: Vec<String>,
}

pub(super) async fn list_parodies(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    list_browse(state, user, raw_query, BrowseKind::Parody).await
}

pub(super) async fn list_events(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    list_browse(state, user, raw_query, BrowseKind::Event).await
}

pub(super) async fn list_translators(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    list_browse(state, user, raw_query, BrowseKind::Translator).await
}

async fn list_browse(
    state: AppState,
    user: AuthUser,
    raw_query: Option<String>,
    kind: BrowseKind,
) -> Result<Json<Value>, ApiError> {
    let params = parse_browse_list_params(raw_query.as_deref())?;
    let (raw_blocked, resolved_blocked) =
        resolve_blocked_tags(&state.pools.reader, &user.id, params.ignore_blocked).await?;
    let blocked_active = !params.ignore_blocked && !resolved_blocked.is_empty();

    let blocked_count: i64 = if resolved_blocked.is_empty() {
        0
    } else {
        let mut bq = QueryBuilder::<Sqlite>::new("");
        push_visible_doujin_scope(&mut bq, &user, &params.library_ids, params.include_hidden);
        bq.push(" SELECT COUNT(*) FROM base_books b LEFT JOIN rr_book_doujin d ON d.book_id = b.id WHERE ");
        push_book_matches_any_blocked(&mut bq, "b", "b.series_id", "d", &resolved_blocked);
        bq.build_query_scalar()
            .fetch_one(&state.pools.reader)
            .await
            .map_err(db_error)?
    };

    #[derive(sqlx::FromRow)]
    struct RawRow {
        key_val: String,
        display_val: String,
        event_kind: Option<String>,
        book_id: String,
        created_at: String,
        event: Option<String>,
        event_key: Option<String>,
        event_sort: Option<i64>,
        circle: Option<String>,
    }

    let mut q = QueryBuilder::<Sqlite>::new("");
    push_visible_doujin_scope(&mut q, &user, &params.library_ids, params.include_hidden);
    q.push(", non_blocked AS MATERIALIZED (SELECT b.id, b.series_id, b.created_at FROM base_books b LEFT JOIN rr_book_doujin d ON d.book_id = b.id WHERE NOT (");
    push_book_matches_any_blocked(&mut q, "b", "b.series_id", "d", &resolved_blocked);
    q.push(")) ");

    match kind {
        BrowseKind::Parody => {
            q.push(
                "SELECT p.val AS key_val, p.val AS display_val, NULL AS event_kind,
                        nb.id AS book_id, nb.created_at,
                        d.event, d.event_key, d.event_sort,
                        COALESCE(NULLIF(trim(sm.publisher), ''), (SELECT eb.value FROM ext_book_tag eb WHERE eb.book_id = nb.id AND eb.namespace = 'group' ORDER BY eb.ord LIMIT 1)) AS circle
                 FROM (
                     SELECT nb.id AS book_id, rt.value AS val
                     FROM non_blocked nb
                     JOIN rr_book_tag rt ON rt.book_id = nb.id AND rt.namespace = 'parody'
                     UNION ALL
                     SELECT nb.id AS book_id, trim(d.parody) AS val
                     FROM non_blocked nb
                     JOIN rr_book_doujin d ON d.book_id = nb.id
                     WHERE d.parody IS NOT NULL AND trim(d.parody) <> ''
                       AND NOT EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = nb.id AND rt.namespace = 'parody')
                 ) p
                 JOIN non_blocked nb ON nb.id = p.book_id
                 JOIN book b ON b.id = nb.id
                 LEFT JOIN rr_book_doujin d ON d.book_id = nb.id
                 LEFT JOIN series_metadata sm ON sm.series_id = b.series_id",
            );
        }
        BrowseKind::Event => {
            q.push(
                "SELECT d.event_key AS key_val, d.event AS display_val, d.event_kind,
                        nb.id AS book_id, nb.created_at,
                        d.event, d.event_key, d.event_sort,
                        COALESCE(NULLIF(trim(sm.publisher), ''), (SELECT eb.value FROM ext_book_tag eb WHERE eb.book_id = nb.id AND eb.namespace = 'group' ORDER BY eb.ord LIMIT 1)) AS circle
                 FROM non_blocked nb
                 JOIN rr_book_doujin d ON d.book_id = nb.id
                 JOIN book b ON b.id = nb.id
                 LEFT JOIN series_metadata sm ON sm.series_id = b.series_id
                 WHERE d.event IS NOT NULL AND d.event_key IS NOT NULL",
            );
        }
        BrowseKind::Translator => {
            q.push(
                "SELECT tr.name AS key_val, tr.name AS display_val, NULL AS event_kind,
                        nb.id AS book_id, nb.created_at,
                        d.event, d.event_key, d.event_sort,
                        COALESCE(NULLIF(trim(sm.publisher), ''), (SELECT eb.value FROM ext_book_tag eb WHERE eb.book_id = nb.id AND eb.namespace = 'group' ORDER BY eb.ord LIMIT 1)) AS circle
                 FROM non_blocked nb
                 JOIN rr_book_doujin_translator tr ON tr.book_id = nb.id
                 JOIN book b ON b.id = nb.id
                 LEFT JOIN rr_book_doujin d ON d.book_id = nb.id
                 LEFT JOIN series_metadata sm ON sm.series_id = b.series_id",
            );
        }
    }

    let rows: Vec<RawRow> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let (circle_alias_map, _) = load_alias_reverse_map(&state.pools.reader, "circle").await?;

    struct GroupAccum {
        display: String,
        event_kind: Option<String>,
        event_sort: i64,
        books: Vec<(String, String)>, // (created_at, book_id)
        circles: HashMap<String, usize>,
        latest_event: Option<(i64, String, String)>, // (sort, key, name)
    }

    let mut parody_canon_cache: HashMap<String, String> = HashMap::new();
    let mut groups: HashMap<String, GroupAccum> = HashMap::new();
    let mut zh_pairs: Vec<(String, String)> = Vec::new();

    for row in rows {
        let group_key = match kind {
            BrowseKind::Parody => {
                if let Some(cached) = parody_canon_cache.get(&row.key_val) {
                    cached.clone()
                } else {
                    let (canon, _) =
                        resolve_tag_value(&state.pools.reader, "parody", &row.key_val).await?;
                    parody_canon_cache.insert(row.key_val.clone(), canon.clone());
                    canon
                }
            }
            BrowseKind::Event => row.key_val.clone(),
            BrowseKind::Translator => row.key_val.clone(),
        };
        if kind == BrowseKind::Parody {
            zh_pairs.push(("parody".to_owned(), group_key.clone()));
        }
        let entry = groups.entry(group_key).or_insert_with(|| GroupAccum {
            display: row.display_val.clone(),
            event_kind: row.event_kind.clone(),
            event_sort: row.event_sort.unwrap_or(0),
            books: Vec::new(),
            circles: HashMap::new(),
            latest_event: None,
        });
        entry.books.push((row.created_at, row.book_id));
        if let Some(circle) = row
            .circle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let canon = circle_alias_map
                .get(circle)
                .cloned()
                .unwrap_or_else(|| circle.to_owned());
            *entry.circles.entry(canon).or_insert(0) += 1;
        }
        if let (Some(ev), Some(ev_key)) = (row.event, row.event_key) {
            let ev_sort = row.event_sort.unwrap_or(0);
            let replace = match &entry.latest_event {
                Some((cur_sort, cur_key, _)) => {
                    ev_sort > *cur_sort || (ev_sort == *cur_sort && ev_key > *cur_key)
                }
                None => true,
            };
            if replace {
                entry.latest_event = Some((ev_sort, ev_key, ev));
            }
        }
    }

    let zh_map = batch_tag_zh_names(&state.pools.reader, &zh_pairs).await?;
    let search_needle = params
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let mut items: Vec<BrowseSummaryItem> = groups
        .into_iter()
        .filter_map(|(k, mut acc)| {
            let (name, name_zh) = match kind {
                BrowseKind::Parody => {
                    let zh = display_tag_zh(&zh_map, "parody", &k);
                    (k.clone(), zh)
                }
                BrowseKind::Event => (acc.display.clone(), parse_event_label(&acc.display)),
                BrowseKind::Translator => (k.clone(), k.clone()),
            };
            if let Some(ref needle) = search_needle {
                let matches = name.to_lowercase().contains(needle)
                    || name_zh.to_lowercase().contains(needle)
                    || k.to_lowercase().contains(needle);
                if !matches {
                    return None;
                }
            }
            acc.books
                .sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            let mut seen_books = BTreeSet::new();
            let mut cover_book_ids = Vec::new();
            let mut book_count = 0usize;
            for (_, bid) in acc.books {
                if seen_books.insert(bid.clone()) {
                    book_count += 1;
                    if cover_book_ids.len() < 3 {
                        cover_book_ids.push(bid);
                    }
                }
            }
            let circle_count = acc.circles.len();
            let mut top_circles_vec: Vec<(String, usize)> = acc.circles.into_iter().collect();
            top_circles_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let top_circles = top_circles_vec
                .into_iter()
                .take(4)
                .map(|(c, _)| c)
                .collect();
            let (latest_event, latest_event_key, latest_event_label) = match acc.latest_event {
                Some((_, ev_key, ev)) => {
                    let label = parse_event_label(&ev);
                    (Some(ev), Some(ev_key), Some(label))
                }
                None => (None, None, None),
            };
            Some(BrowseSummaryItem {
                name: name.clone(),
                name_zh: name_zh.clone(),
                key: (kind == BrowseKind::Event).then_some(k),
                kind: acc.event_kind,
                label: (kind == BrowseKind::Event).then_some(name_zh),
                sort_order: (kind == BrowseKind::Event).then_some(acc.event_sort),
                book_count,
                circle_count,
                latest_event,
                latest_event_key,
                latest_event_label,
                cover_book_ids,
                top_circles,
            })
        })
        .collect();

    match params
        .sort
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("name") | Some("name,asc") => {
            items.sort_by(|a, b| a.name_zh.cmp(&b.name_zh).then_with(|| a.name.cmp(&b.name)));
        }
        Some("latest") | Some("event") => {
            items.sort_by(|a, b| {
                b.sort_order
                    .unwrap_or(0)
                    .cmp(&a.sort_order.unwrap_or(0))
                    .then_with(|| b.latest_event_key.cmp(&a.latest_event_key))
                    .then_with(|| b.book_count.cmp(&a.book_count))
            });
        }
        _ => {
            if kind == BrowseKind::Event {
                items.sort_by(|a, b| {
                    b.sort_order
                        .unwrap_or(0)
                        .cmp(&a.sort_order.unwrap_or(0))
                        .then_with(|| b.key.cmp(&a.key))
                });
            } else {
                items.sort_by(|a, b| {
                    b.book_count
                        .cmp(&a.book_count)
                        .then_with(|| a.name_zh.cmp(&b.name_zh))
                });
            }
        }
    }

    let total_elements = items.len();
    let size = if params.unpaged {
        total_elements.max(1)
    } else {
        params.size as usize
    };
    let page = if params.unpaged {
        0
    } else {
        params.page as usize
    };
    let start = page.saturating_mul(size).min(total_elements);
    let end = (start + size).min(total_elements);
    let content = items.drain(start..end).collect::<Vec<_>>();
    let total_pages = if total_elements == 0 {
        0
    } else {
        total_elements.div_ceil(size)
    };

    Ok(Json(json!({
        "kind": kind.as_str(),
        "content": content,
        "totalElements": total_elements,
        "totalPages": total_pages,
        "number": page,
        "size": size,
        "blockedCount": blocked_count,
        "blockedTagsActive": blocked_active,
        "blockedTagsCount": raw_blocked.len(),
    })))
}

pub(super) async fn detail_parody(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    detail_browse(state, user, name, raw_query, BrowseKind::Parody).await
}

pub(super) async fn detail_event(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    detail_browse(state, user, name, raw_query, BrowseKind::Event).await
}

pub(super) async fn detail_translator(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(name): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    detail_browse(state, user, name, raw_query, BrowseKind::Translator).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailEventStat {
    value: String,
    key: String,
    label: String,
    count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailCharacterStat {
    value: String,
    name_zh: String,
    count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailSection {
    key: String,
    label: String,
    book_count: usize,
    books: Vec<DoujinBookCard>,
}

type BrowseDetailRow = (
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<i64>,
    String,
);

async fn detail_browse(
    state: AppState,
    user: AuthUser,
    raw_name: String,
    raw_query: Option<String>,
    kind: BrowseKind,
) -> Result<Json<Value>, ApiError> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return Err(bad_request("name must not be empty"));
    }
    let params = parse_browse_detail_params(raw_query.as_deref());
    let (raw_blocked, resolved_blocked) =
        resolve_blocked_tags(&state.pools.reader, &user.id, params.ignore_blocked).await?;
    let blocked_active = !params.ignore_blocked && !resolved_blocked.is_empty();

    let group_by = match params.group_by.as_deref() {
        Some("event") => "event",
        Some("circle") | Some("group") => "circle",
        Some("character") => "character",
        _ => {
            if kind == BrowseKind::Event {
                "circle"
            } else {
                "event"
            }
        }
    };

    let (canon_name, variants) = match kind {
        BrowseKind::Parody => resolve_tag_value(&state.pools.reader, "parody", trimmed).await?,
        BrowseKind::Event => {
            let mut v = vec![trimmed.to_lowercase()];
            if let Some(info) = parse_event_key(trimmed) {
                v.push(info.key.clone());
                v.push(info.display.to_lowercase());
                (info.display, v)
            } else {
                (trimmed.to_owned(), v)
            }
        }
        BrowseKind::Translator => (trimmed.to_owned(), vec![trimmed.to_lowercase()]),
    };

    let mut q = QueryBuilder::<Sqlite>::new("");
    push_visible_doujin_scope(&mut q, &user, &params.library_ids, params.include_hidden);
    q.push(", target_books AS MATERIALIZED (SELECT b.id, b.created_at, (");
    push_book_matches_any_blocked(&mut q, "b", "b.series_id", "d", &resolved_blocked);
    q.push(
        ") AS is_blocked, d.event, d.event_key, d.event_sort
         FROM base_books b
         LEFT JOIN rr_book_doujin d ON d.book_id = b.id
         WHERE ",
    );
    match kind {
        BrowseKind::Parody => {
            let vj = json!(variants).to_string();
            q.push("(EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = b.id AND rt.namespace = 'parody' AND rt.value IN (SELECT value FROM json_each(")
                .push_bind(vj.clone())
                .push("))) OR lower(coalesce(d.parody, '')) IN (SELECT value FROM json_each(")
                .push_bind(vj)
                .push(")))");
        }
        BrowseKind::Event => {
            let vj = json!(variants).to_string();
            q.push("(lower(coalesce(d.event, '')) IN (SELECT value FROM json_each(")
                .push_bind(vj.clone())
                .push(")) OR d.event_key IN (SELECT value FROM json_each(")
                .push_bind(vj)
                .push(")))");
        }
        BrowseKind::Translator => {
            q.push("EXISTS (SELECT 1 FROM rr_book_doujin_translator tr WHERE tr.book_id = b.id AND tr.name = ")
                .push_bind(trimmed.to_owned())
                .push(" COLLATE NOCASE)");
        }
    }
    q.push(") SELECT id, is_blocked, event, event_key, event_sort, created_at FROM target_books ORDER BY (event_key IS NULL) ASC, COALESCE(event_sort, 0) DESC, event_key DESC, created_at DESC, id DESC");

    let rows: Vec<BrowseDetailRow> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut blocked_count = 0i64;
    let mut visible_ids = Vec::new();
    for (id, is_blocked, _, _, _, _) in &rows {
        if *is_blocked != 0 {
            blocked_count += 1;
        } else {
            visible_ids.push(id.clone());
        }
    }

    let all_cards = hydrate_book_cards(&state.pools.reader, &user.id, &visible_ids).await?;
    let all_ids_json = json!(visible_ids).to_string();

    // Load character tags for visible books (for topCharacters & groupBy=character)
    let char_rows: Vec<(String, String)> = if visible_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT book_id, value FROM rr_book_tag
             WHERE namespace = 'character'
               AND book_id IN (SELECT value FROM json_each(?))
             ORDER BY book_id, ord, value",
        )
        .bind(&all_ids_json)
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?
    };
    let mut book_chars: HashMap<String, Vec<String>> = HashMap::new();
    let mut zh_pairs: Vec<(String, String)> = Vec::new();
    if kind == BrowseKind::Parody {
        zh_pairs.push(("parody".to_owned(), canon_name.clone()));
    }
    for (bid, ch) in char_rows {
        zh_pairs.push(("character".to_owned(), ch.clone()));
        book_chars.entry(bid).or_default().push(ch);
    }
    let zh_map = batch_tag_zh_names(&state.pools.reader, &zh_pairs).await?;

    // Compute event breakdown & topCharacters before sub-filters (or across target books)
    let mut ev_counts: HashMap<String, (String, i64, usize)> = HashMap::new();
    let mut char_counts: HashMap<String, usize> = HashMap::new();
    let mut circles_set = BTreeSet::new();
    let mut latest_event: Option<(i64, String, String)> = None;

    for card in &all_cards {
        for c in &card.circles {
            circles_set.insert(c.clone());
        }
        if let (Some(ev), Some(ev_key)) = (&card.event, &card.event_key) {
            let sort_order = parse_event_key(ev).map(|i| i.sort_order).unwrap_or(0);
            let e = ev_counts
                .entry(ev_key.clone())
                .or_insert_with(|| (ev.clone(), sort_order, 0));
            e.2 += 1;
            let replace = match &latest_event {
                Some((s, k, _)) => sort_order > *s || (sort_order == *s && ev_key > k),
                None => true,
            };
            if replace {
                latest_event = Some((sort_order, ev_key.clone(), ev.clone()));
            }
        }
        if let Some(chs) = book_chars.get(&card.id) {
            for ch in chs {
                *char_counts.entry(ch.clone()).or_insert(0) += 1;
            }
        }
    }

    let mut events_breakdown: Vec<(i64, DetailEventStat)> = ev_counts
        .into_iter()
        .map(|(key, (value, sort_order, count))| {
            (
                sort_order,
                DetailEventStat {
                    label: parse_event_label(&value),
                    value,
                    key,
                    count,
                },
            )
        })
        .collect();
    events_breakdown.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.key.cmp(&a.1.key)));
    let events_list: Vec<DetailEventStat> = events_breakdown.into_iter().map(|(_, s)| s).collect();

    let mut top_characters: Vec<DetailCharacterStat> = char_counts
        .into_iter()
        .map(|(val, count)| DetailCharacterStat {
            name_zh: display_tag_zh(&zh_map, "character", &val),
            value: val,
            count,
        })
        .collect();
    top_characters.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    top_characters.truncate(20);

    // Apply optional sub-filters for sections
    let ev_filter_key = params
        .event
        .as_deref()
        .and_then(|e| parse_event_key(e).map(|k| k.key));
    let char_filter = if let Some(ref c) = params.character {
        Some(
            resolve_tag_value(&state.pools.reader, "character", c)
                .await?
                .1,
        )
    } else {
        None
    };

    let filtered_cards: Vec<DoujinBookCard> = all_cards
        .into_iter()
        .filter(|card| {
            if let Some(ref ev_raw) = params.event {
                let matches_ev = card
                    .event
                    .as_deref()
                    .is_some_and(|e| e.eq_ignore_ascii_case(ev_raw))
                    || (ev_filter_key.is_some() && card.event_key == ev_filter_key);
                if !matches_ev {
                    return false;
                }
            }
            if let Some(ref circle_raw) = params.circle
                && !card
                    .circles
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(circle_raw))
            {
                return false;
            }
            if let Some(ref ch_variants) = char_filter {
                let has_ch = book_chars
                    .get(&card.id)
                    .is_some_and(|chs| chs.iter().any(|c| ch_variants.contains(c)));
                if !has_ch {
                    return false;
                }
            }
            true
        })
        .collect();

    // Group into sections
    let sections: Vec<DetailSection> = match group_by {
        "circle" => {
            let mut map: BTreeMap<String, Vec<DoujinBookCard>> = BTreeMap::new();
            for card in filtered_cards {
                let key = card
                    .circles
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "未归类社团".to_owned());
                map.entry(key).or_default().push(card);
            }
            let mut list: Vec<DetailSection> = map
                .into_iter()
                .map(|(k, books)| DetailSection {
                    label: k.clone(),
                    key: k,
                    book_count: books.len(),
                    books,
                })
                .collect();
            list.sort_by(|a, b| {
                b.book_count
                    .cmp(&a.book_count)
                    .then_with(|| a.key.cmp(&b.key))
            });
            list
        }
        "character" => {
            let mut map: BTreeMap<String, Vec<DoujinBookCard>> = BTreeMap::new();
            for card in filtered_cards {
                if let Some(chs) = book_chars.get(&card.id)
                    && !chs.is_empty()
                {
                    for ch in chs {
                        map.entry(ch.clone()).or_default().push(card.clone());
                    }
                } else {
                    map.entry("_none".to_owned()).or_default().push(card);
                }
            }
            let mut list: Vec<DetailSection> = map
                .into_iter()
                .map(|(k, books)| {
                    let label = if k == "_none" {
                        "其他 / 未标注角色".to_owned()
                    } else {
                        display_tag_zh(&zh_map, "character", &k)
                    };
                    DetailSection {
                        key: k,
                        label,
                        book_count: books.len(),
                        books,
                    }
                })
                .collect();
            list.sort_by(|a, b| {
                (a.key == "_none")
                    .cmp(&(b.key == "_none"))
                    .then_with(|| b.book_count.cmp(&a.book_count))
                    .then_with(|| a.label.cmp(&b.label))
            });
            list
        }
        _ => {
            // event
            let mut map: HashMap<String, (i64, String, Vec<DoujinBookCard>)> = HashMap::new();
            for card in filtered_cards {
                if let (Some(ev), Some(ev_key)) = (&card.event, &card.event_key) {
                    let sort_order = parse_event_key(ev).map(|i| i.sort_order).unwrap_or(0);
                    let label = parse_event_label(ev);
                    map.entry(ev_key.clone())
                        .or_insert_with(|| (sort_order, label, Vec::new()))
                        .2
                        .push(card);
                } else {
                    map.entry("_none".to_owned())
                        .or_insert_with(|| (-1, "DL / 网络 / 无展会".to_owned(), Vec::new()))
                        .2
                        .push(card);
                }
            }
            let mut ordered: Vec<(i64, DetailSection)> = map
                .into_iter()
                .map(|(k, (sort_order, label, books))| {
                    (
                        sort_order,
                        DetailSection {
                            key: k,
                            label,
                            book_count: books.len(),
                            books,
                        },
                    )
                })
                .collect();
            ordered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.key.cmp(&a.1.key)));
            ordered.into_iter().map(|(_, s)| s).collect()
        }
    };

    let name_zh = match kind {
        BrowseKind::Parody => display_tag_zh(&zh_map, "parody", &canon_name),
        BrowseKind::Event => parse_event_label(&canon_name),
        BrowseKind::Translator => canon_name.clone(),
    };
    let (latest_ev, latest_ev_key, latest_ev_label) = match latest_event {
        Some((_, k, v)) => (Some(v.clone()), Some(k), Some(parse_event_label(&v))),
        None => (None, None, None),
    };

    Ok(Json(json!({
        "kind": kind.as_str(),
        "name": canon_name,
        "nameZh": name_zh,
        "bookCount": visible_ids.len(),
        "circleCount": circles_set.len(),
        "latestEvent": latest_ev,
        "latestEventKey": latest_ev_key,
        "latestEventLabel": latest_ev_label,
        "groupBy": group_by,
        "blockedCount": blocked_count,
        "blockedTagsActive": blocked_active,
        "blockedTagsCount": raw_blocked.len(),
        "events": events_list,
        "topCharacters": top_characters,
        "sections": sections,
    })))
}
