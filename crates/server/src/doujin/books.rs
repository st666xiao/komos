use super::{
    DoujinBookCard, ResolvedBlockedTag, batch_tag_zh_names, display_tag_zh, expand_creator_names,
    flag_to_other_tags, hydrate_book_cards, load_alias_reverse_map, normalize_flag_input,
    normalize_language_input, other_tag_to_flag, parse_event_label, push_book_matches_any_blocked,
    push_visible_doujin_scope, query_parser::parse_doujin_query, resolve_blocked_tags,
    resolve_tag_value,
};
use crate::{
    compat::{
        bad_request,
        catalog::{self, Kind, WallFeed},
        db_error,
    },
    error::ApiError,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{RawQuery, State},
};
use komga_core::AuthUser;
use komga_metadata::parse_event_key;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Default)]
pub(crate) struct RawDoujinParams {
    pub(crate) library_ids: Vec<String>,
    pub(crate) parody: Vec<String>,
    pub(crate) exclude_parody: Vec<String>,
    pub(crate) character: Vec<String>,
    pub(crate) exclude_character: Vec<String>,
    pub(crate) group: Vec<String>,
    pub(crate) exclude_group: Vec<String>,
    pub(crate) artist: Vec<String>,
    pub(crate) exclude_artist: Vec<String>,
    pub(crate) event: Vec<String>,
    pub(crate) exclude_event: Vec<String>,
    pub(crate) event_kind: Option<String>,
    pub(crate) event_from: Option<String>,
    pub(crate) event_to: Option<String>,
    pub(crate) language: Vec<String>,
    pub(crate) exclude_language: Vec<String>,
    pub(crate) translator: Vec<String>,
    pub(crate) exclude_translator: Vec<String>,
    pub(crate) tag: Vec<String>,
    pub(crate) exclude_tag: Vec<String>,
    pub(crate) tag_mode_any: bool,
    pub(crate) flag: Vec<String>,
    pub(crate) exclude_flag: Vec<String>,
    pub(crate) min_pages: Option<i64>,
    pub(crate) max_pages: Option<i64>,
    pub(crate) read_status: Option<String>,
    pub(crate) q: Option<String>,
    pub(crate) text: Vec<String>,
    pub(crate) exclude_text: Vec<String>,
    pub(crate) sort: Option<String>,
    pub(crate) page: u32,
    pub(crate) size: u32,
    pub(crate) unpaged: bool,
    pub(crate) group_by: Option<String>,
    pub(crate) ignore_blocked: bool,
    pub(crate) include_hidden: bool,
    wall_feed: Option<WallFeed>,
    hide_read_except_favorites: bool,
}

pub(crate) fn parse_raw_doujin_params(
    raw_query: Option<&str>,
) -> Result<RawDoujinParams, ApiError> {
    let mut out = RawDoujinParams {
        size: 24,
        ..Default::default()
    };
    let Some(raw) = raw_query else {
        return Ok(out);
    };
    for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
        let val = v.trim();
        match k.as_ref() {
            "libraryId" | "library_id" if !val.is_empty() => out.library_ids.push(val.to_owned()),
            "parody" if !val.is_empty() => out.parody.push(val.to_owned()),
            "excludeParody" if !val.is_empty() => out.exclude_parody.push(val.to_owned()),
            "character" if !val.is_empty() => out.character.push(val.to_owned()),
            "excludeCharacter" if !val.is_empty() => out.exclude_character.push(val.to_owned()),
            "group" | "circle" if !val.is_empty() => out.group.push(val.to_owned()),
            "excludeGroup" | "excludeCircle" if !val.is_empty() => {
                out.exclude_group.push(val.to_owned())
            }
            "artist" | "author" if !val.is_empty() => out.artist.push(val.to_owned()),
            "excludeArtist" | "excludeAuthor" if !val.is_empty() => {
                out.exclude_artist.push(val.to_owned())
            }
            "event" if !val.is_empty() => out.event.push(val.to_owned()),
            "excludeEvent" if !val.is_empty() => out.exclude_event.push(val.to_owned()),
            "eventKind" if !val.is_empty() => out.event_kind = Some(val.to_ascii_lowercase()),
            "eventFrom" if !val.is_empty() => out.event_from = Some(val.to_owned()),
            "eventTo" if !val.is_empty() => out.event_to = Some(val.to_owned()),
            "language" if !val.is_empty() => out.language.push(val.to_owned()),
            "excludeLanguage" if !val.is_empty() => out.exclude_language.push(val.to_owned()),
            "translator" if !val.is_empty() => out.translator.push(val.to_owned()),
            "excludeTranslator" if !val.is_empty() => out.exclude_translator.push(val.to_owned()),
            "tag" if !val.is_empty() => out.tag.push(val.to_owned()),
            "excludeTag" if !val.is_empty() => out.exclude_tag.push(val.to_owned()),
            "tagMode" if !val.is_empty() => {
                out.tag_mode_any = match val.to_ascii_lowercase().as_str() {
                    "any" | "or" => true,
                    "all" | "and" => false,
                    _ => return Err(bad_request("tagMode must be 'all' or 'any'")),
                };
            }
            "flag" if !val.is_empty() => out.flag.push(val.to_owned()),
            "excludeFlag" if !val.is_empty() => out.exclude_flag.push(val.to_owned()),
            "minPages" if !val.is_empty() => {
                out.min_pages = Some(
                    val.parse::<i64>()
                        .map_err(|_| bad_request("minPages must be an integer"))?
                        .max(0),
                );
            }
            "maxPages" if !val.is_empty() => {
                out.max_pages = Some(
                    val.parse::<i64>()
                        .map_err(|_| bad_request("maxPages must be an integer"))?
                        .max(0),
                );
            }
            "readStatus" if !val.is_empty() => {
                let norm = match val.to_ascii_uppercase().as_str() {
                    "UNREAD" => "UNREAD",
                    "IN_PROGRESS" => "IN_PROGRESS",
                    "READ" => "READ",
                    _ => {
                        return Err(bad_request(
                            "readStatus must be UNREAD, IN_PROGRESS, or READ",
                        ));
                    }
                };
                out.read_status = Some(norm.to_owned());
            }
            "q" if !val.is_empty() => out.q = Some(val.to_owned()),
            "text" | "search" if !val.is_empty() => out.text.push(val.to_owned()),
            "excludeText" if !val.is_empty() => out.exclude_text.push(val.to_owned()),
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
            "groupBy" if !val.is_empty() => out.group_by = Some(val.to_ascii_lowercase()),
            "ignoreBlocked" => {
                out.ignore_blocked =
                    matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            "includeHidden" => {
                out.include_hidden =
                    matches!(val.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            "wall_feed" if !val.is_empty() => {
                out.wall_feed = Some(
                    serde_json::from_value(json!(val))
                        .map_err(|_| bad_request("invalid wall feed"))?,
                );
            }
            "hide_read_except_favorites" => out.hide_read_except_favorites = val == "true",
            _ => {}
        }
    }
    Ok(out)
}

fn push_wall_deck(q: &mut QueryBuilder<'_, Sqlite>, params: &RawDoujinParams) {
    if params.wall_feed != Some(WallFeed::OnDeck) {
        return;
    }
    if !params.include_hidden {
        q.push(", hidden_books AS (
            SELECT book_id FROM user_book_state WHERE user_id=(SELECT id FROM viewer) AND hidden=1)");
    }
    let libraries: Vec<_> = params.library_ids.iter().map(String::as_str).collect();
    catalog::on_deck_candidates(
        q,
        (!libraries.is_empty()).then_some(libraries.as_slice()),
        !params.include_hidden,
    );
}

fn join_wall_progress(q: &mut QueryBuilder<'_, Sqlite>, params: &RawDoujinParams) {
    if matches!(params.wall_feed, Some(WallFeed::New | WallFeed::Read))
        || params.hide_read_except_favorites
    {
        q.push(
            " LEFT JOIN read_progress rp ON rp.book_id=b.id AND rp.user_id=(SELECT id FROM viewer)",
        );
    }
}

fn apply_wall_filters(q: &mut QueryBuilder<'_, Sqlite>, params: &RawDoujinParams) {
    catalog::apply_wall_feed(q, Kind::Book, params.wall_feed);
    if params.hide_read_except_favorites {
        catalog::apply_hide_read_except_favorites(q);
    }
}

#[derive(Clone)]
struct TagCondition {
    namespace: String,
    canonical: String,
    variants: Vec<String>,
    flag_equiv: Option<&'static str>,
}

#[derive(Clone)]
struct EventCondition {
    raw_lower: String,
    event_key: Option<String>,
}

#[derive(Default)]
struct ResolvedFilter {
    parodies: Vec<TagCondition>,
    exclude_parodies: Vec<TagCondition>,
    characters: Vec<TagCondition>,
    exclude_characters: Vec<TagCondition>,
    groups: Vec<String>,
    exclude_groups: Vec<String>,
    artists: Vec<String>,
    exclude_artists: Vec<String>,
    events: Vec<EventCondition>,
    exclude_events: Vec<EventCondition>,
    event_kind: Option<String>,
    event_from: Option<String>,
    event_to: Option<String>,
    languages: Vec<TagCondition>,
    exclude_languages: Vec<TagCondition>,
    translators: Vec<String>,
    exclude_translators: Vec<String>,
    tags: Vec<TagCondition>,
    exclude_tags: Vec<TagCondition>,
    tag_mode_any: bool,
    flags: Vec<String>,
    exclude_flags: Vec<String>,
    min_pages: Option<i64>,
    max_pages: Option<i64>,
    read_status: Option<String>,
    texts: Vec<String>,
    exclude_texts: Vec<String>,
}

fn split_ns_tag(raw: &str) -> Result<(&str, &str), ApiError> {
    let Some((ns, val)) = raw.split_once([':', '：']) else {
        return Err(bad_request("tag must be formatted as namespace:value"));
    };
    let ns = ns.trim();
    let val = val.trim();
    if ns.is_empty() || val.is_empty() {
        return Err(bad_request("tag namespace and value must not be empty"));
    }
    Ok((ns, val))
}

async fn resolve_tag_cond(
    reader: &SqlitePool,
    ns: &str,
    raw: &str,
) -> Result<TagCondition, ApiError> {
    let ns_low = ns.trim().to_ascii_lowercase();
    let (canonical, variants) = resolve_tag_value(reader, &ns_low, raw).await?;
    let flag_equiv = if ns_low == "other" {
        other_tag_to_flag(&canonical).or_else(|| normalize_flag_input(raw))
    } else {
        None
    };
    Ok(TagCondition {
        namespace: ns_low,
        canonical,
        variants,
        flag_equiv,
    })
}

async fn build_resolved_filter(
    reader: &SqlitePool,
    params: &mut RawDoujinParams,
) -> Result<ResolvedFilter, ApiError> {
    if let Some(ref q_str) = params.q.clone() {
        let parsed = parse_doujin_query(reader, q_str).await?;
        params.parody.extend(parsed.filters.parody);
        params.exclude_parody.extend(parsed.filters.exclude_parody);
        params.character.extend(parsed.filters.character);
        params
            .exclude_character
            .extend(parsed.filters.exclude_character);
        params.group.extend(parsed.filters.group);
        params.exclude_group.extend(parsed.filters.exclude_group);
        params.artist.extend(parsed.filters.artist);
        params.exclude_artist.extend(parsed.filters.exclude_artist);
        params.event.extend(parsed.filters.event);
        params.exclude_event.extend(parsed.filters.exclude_event);
        if params.event_from.is_none() {
            params.event_from = parsed.filters.event_from;
        }
        if params.event_to.is_none() {
            params.event_to = parsed.filters.event_to;
        }
        params.language.extend(parsed.filters.language);
        params
            .exclude_language
            .extend(parsed.filters.exclude_language);
        params.translator.extend(parsed.filters.translator);
        params
            .exclude_translator
            .extend(parsed.filters.exclude_translator);
        params.tag.extend(parsed.filters.tag);
        params.exclude_tag.extend(parsed.filters.exclude_tag);
        params.flag.extend(parsed.filters.flag);
        params.exclude_flag.extend(parsed.filters.exclude_flag);
        if params.min_pages.is_none() {
            params.min_pages = parsed.filters.min_pages;
        }
        if params.max_pages.is_none() {
            params.max_pages = parsed.filters.max_pages;
        }
        if params.read_status.is_none() {
            params.read_status = parsed.filters.read_status;
        }
        params.text.extend(parsed.filters.text);
        params.exclude_text.extend(parsed.filters.exclude_text);
    }

    let mut out = ResolvedFilter {
        event_kind: params.event_kind.clone(),
        event_from: params.event_from.clone(),
        event_to: params.event_to.clone(),
        tag_mode_any: params.tag_mode_any,
        min_pages: params.min_pages,
        max_pages: params.max_pages,
        read_status: params.read_status.clone(),
        translators: params.translator.clone(),
        exclude_translators: params.exclude_translator.clone(),
        texts: params.text.clone(),
        exclude_texts: params.exclude_text.clone(),
        ..Default::default()
    };

    for p in &params.parody {
        out.parodies
            .push(resolve_tag_cond(reader, "parody", p).await?);
    }
    for p in &params.exclude_parody {
        out.exclude_parodies
            .push(resolve_tag_cond(reader, "parody", p).await?);
    }
    for c in &params.character {
        out.characters
            .push(resolve_tag_cond(reader, "character", c).await?);
    }
    for c in &params.exclude_character {
        out.exclude_characters
            .push(resolve_tag_cond(reader, "character", c).await?);
    }
    for l in &params.language {
        out.languages
            .push(resolve_tag_cond(reader, "language", l).await?);
    }
    for l in &params.exclude_language {
        out.exclude_languages
            .push(resolve_tag_cond(reader, "language", l).await?);
    }
    for t in &params.tag {
        let (ns, val) = split_ns_tag(t)?;
        out.tags.push(resolve_tag_cond(reader, ns, val).await?);
    }
    for t in &params.exclude_tag {
        let (ns, val) = split_ns_tag(t)?;
        out.exclude_tags
            .push(resolve_tag_cond(reader, ns, val).await?);
    }
    for f in &params.flag {
        out.flags.push(
            normalize_flag_input(f)
                .map(str::to_owned)
                .unwrap_or_else(|| f.trim().to_lowercase()),
        );
    }
    for f in &params.exclude_flag {
        out.exclude_flags.push(
            normalize_flag_input(f)
                .map(str::to_owned)
                .unwrap_or_else(|| f.trim().to_lowercase()),
        );
    }
    for ev in &params.event {
        out.events.push(EventCondition {
            raw_lower: ev.trim().to_lowercase(),
            event_key: parse_event_key(ev).map(|k| k.key),
        });
    }
    for ev in &params.exclude_event {
        out.exclude_events.push(EventCondition {
            raw_lower: ev.trim().to_lowercase(),
            event_key: parse_event_key(ev).map(|k| k.key),
        });
    }

    if !params.group.is_empty() || !params.exclude_group.is_empty() {
        let (a2c, c2a) = load_alias_reverse_map(reader, "circle").await?;
        out.groups = expand_creator_names(&params.group, &a2c, &c2a);
        out.exclude_groups = expand_creator_names(&params.exclude_group, &a2c, &c2a);
    }
    if !params.artist.is_empty() || !params.exclude_artist.is_empty() {
        let (a2c, c2a) = load_alias_reverse_map(reader, "author").await?;
        out.artists = expand_creator_names(&params.artist, &a2c, &c2a);
        out.exclude_artists = expand_creator_names(&params.exclude_artist, &a2c, &c2a);
    }

    Ok(out)
}

fn push_tag_cond(
    q: &mut QueryBuilder<'_, Sqlite>,
    book_col: &str,
    doujin_alias: &str,
    cond: &TagCondition,
) {
    let variants_json = json!(cond.variants).to_string();
    q.push("(EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = ")
        .push(book_col)
        .push(" AND rt.namespace = ")
        .push_bind(cond.namespace.clone())
        .push(" AND rt.value IN (SELECT value FROM json_each(")
        .push_bind(variants_json.clone())
        .push(")))");
    if cond.namespace == "parody" {
        q.push(" OR lower(coalesce(")
            .push(doujin_alias)
            .push(".parody, '')) IN (SELECT value FROM json_each(")
            .push_bind(variants_json.clone())
            .push("))");
    } else if cond.namespace == "language" {
        q.push(" OR lower(coalesce(")
            .push(doujin_alias)
            .push(".language, '')) IN (SELECT value FROM json_each(")
            .push_bind(variants_json.clone())
            .push("))");
    }
    if let Some(flag) = cond.flag_equiv {
        q.push(" OR EXISTS (SELECT 1 FROM rr_book_doujin_flag rf WHERE rf.book_id = ")
            .push(book_col)
            .push(" AND rf.flag = ")
            .push_bind(flag)
            .push(")");
    }
    q.push(")");
}

fn push_flag_cond(q: &mut QueryBuilder<'_, Sqlite>, book_col: &str, flag: &str) {
    let other_tags = flag_to_other_tags(flag);
    q.push("(EXISTS (SELECT 1 FROM rr_book_doujin_flag rf WHERE rf.book_id = ")
        .push(book_col)
        .push(" AND rf.flag = ")
        .push_bind(flag.to_owned())
        .push(")");
    if !other_tags.is_empty() {
        let tags_json = json!(other_tags).to_string();
        q.push(" OR EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = ")
            .push(book_col)
            .push(" AND rt.namespace = 'other' AND rt.value IN (SELECT value FROM json_each(")
            .push_bind(tags_json)
            .push(")))");
    }
    q.push(")");
}

fn push_event_cond(q: &mut QueryBuilder<'_, Sqlite>, doujin_alias: &str, ev: &EventCondition) {
    q.push("(lower(coalesce(")
        .push(doujin_alias)
        .push(".event, '')) = ")
        .push_bind(ev.raw_lower.clone());
    if let Some(ref key) = ev.event_key {
        q.push(" OR ")
            .push(doujin_alias)
            .push(".event_key = ")
            .push_bind(key.clone());
    }
    q.push(")");
}

fn push_circle_cond(
    q: &mut QueryBuilder<'_, Sqlite>,
    book_col: &str,
    series_col: &str,
    names: &[String],
) {
    let names_lower: Vec<String> = names.iter().map(|s| s.to_lowercase()).collect();
    let names_json = json!(names_lower).to_string();
    q.push("(EXISTS (SELECT 1 FROM series_metadata csm WHERE csm.series_id = ")
        .push(series_col)
        .push(" AND lower(csm.publisher) IN (SELECT value FROM json_each(")
        .push_bind(names_json.clone())
        .push("))) OR EXISTS (SELECT 1 FROM ext_book_tag ceb WHERE ceb.book_id = ")
        .push(book_col)
        .push(" AND ceb.namespace = 'group' AND lower(ceb.value) IN (SELECT value FROM json_each(")
        .push_bind(names_json.clone())
        .push("))) OR EXISTS (SELECT 1 FROM rr_book_tag crt WHERE crt.book_id = ")
        .push(book_col)
        .push(" AND crt.namespace = 'group' AND lower(crt.value) IN (SELECT value FROM json_each(")
        .push_bind(names_json)
        .push("))))");
}

fn push_artist_cond(q: &mut QueryBuilder<'_, Sqlite>, book_col: &str, names: &[String]) {
    let names_lower: Vec<String> = names.iter().map(|s| s.to_lowercase()).collect();
    let names_json = json!(names_lower).to_string();
    q.push("(EXISTS (SELECT 1 FROM book_author cba WHERE cba.book_id = ")
        .push(book_col)
        .push(" AND lower(cba.name) IN (SELECT value FROM json_each(")
        .push_bind(names_json.clone())
        .push("))) OR EXISTS (SELECT 1 FROM ext_book_tag ceb WHERE ceb.book_id = ")
        .push(book_col)
        .push(" AND ceb.namespace = 'artist' AND lower(ceb.value) IN (SELECT value FROM json_each(")
        .push_bind(names_json.clone())
        .push("))) OR EXISTS (SELECT 1 FROM rr_book_tag crt WHERE crt.book_id = ")
        .push(book_col)
        .push(" AND crt.namespace = 'artist' AND lower(crt.value) IN (SELECT value FROM json_each(")
        .push_bind(names_json)
        .push("))))");
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn push_text_cond(
    q: &mut QueryBuilder<'_, Sqlite>,
    book_alias: &str,
    meta_alias: &str,
    title_alias: &str,
    series_meta_alias: &str,
    doujin_alias: &str,
    term: &str,
) {
    let pattern = format!("%{}%", escape_like(&term.to_lowercase()));
    q.push("(lower(")
        .push(book_alias)
        .push(".name) LIKE ")
        .push_bind(pattern.clone())
        .push(" ESCAPE '\\' OR lower(coalesce(")
        .push(meta_alias)
        .push(".title, '')) LIKE ")
        .push_bind(pattern.clone())
        .push(" ESCAPE '\\' OR lower(coalesce(")
        .push(title_alias)
        .push(".title, '')) LIKE ")
        .push_bind(pattern.clone())
        .push(" ESCAPE '\\' OR lower(coalesce(")
        .push(series_meta_alias)
        .push(".publisher, '')) LIKE ")
        .push_bind(pattern.clone())
        .push(" ESCAPE '\\' OR lower(coalesce(")
        .push(doujin_alias)
        .push(".parody, '')) LIKE ")
        .push_bind(pattern)
        .push(" ESCAPE '\\')");
}

struct FilterAliases<'a> {
    book: &'a str,
    series_id_col: &'a str,
    doujin: &'a str,
    media: &'a str,
    meta: &'a str,
    series_meta: &'a str,
    title: &'a str,
}

const DEFAULT_FILTER_ALIASES: FilterAliases<'static> = FilterAliases {
    book: "b",
    series_id_col: "b.series_id",
    doujin: "d",
    media: "m",
    meta: "bm",
    series_meta: "sm",
    title: "dt",
};

fn push_filter_predicates(
    q: &mut QueryBuilder<'_, Sqlite>,
    aliases: &FilterAliases<'_>,
    filter: &ResolvedFilter,
) {
    let book_alias = aliases.book;
    let series_id_col = aliases.series_id_col;
    let doujin_alias = aliases.doujin;
    let media_alias = aliases.media;
    let meta_alias = aliases.meta;
    let series_meta_alias = aliases.series_meta;
    let title_alias = aliases.title;
    let book_col = format!("{book_alias}.id");
    q.push("1=1");

    for cond in &filter.parodies {
        q.push(" AND ");
        push_tag_cond(q, &book_col, doujin_alias, cond);
    }
    for cond in &filter.exclude_parodies {
        q.push(" AND NOT ");
        push_tag_cond(q, &book_col, doujin_alias, cond);
    }
    for cond in &filter.characters {
        q.push(" AND ");
        push_tag_cond(q, &book_col, doujin_alias, cond);
    }
    for cond in &filter.exclude_characters {
        q.push(" AND NOT ");
        push_tag_cond(q, &book_col, doujin_alias, cond);
    }
    if !filter.groups.is_empty() {
        q.push(" AND ");
        push_circle_cond(q, &book_col, series_id_col, &filter.groups);
    }
    if !filter.exclude_groups.is_empty() {
        q.push(" AND NOT ");
        push_circle_cond(q, &book_col, series_id_col, &filter.exclude_groups);
    }
    if !filter.artists.is_empty() {
        q.push(" AND ");
        push_artist_cond(q, &book_col, &filter.artists);
    }
    if !filter.exclude_artists.is_empty() {
        q.push(" AND NOT ");
        push_artist_cond(q, &book_col, &filter.exclude_artists);
    }
    if !filter.events.is_empty() {
        q.push(" AND (");
        for (idx, ev) in filter.events.iter().enumerate() {
            if idx > 0 {
                q.push(" OR ");
            }
            push_event_cond(q, doujin_alias, ev);
        }
        q.push(")");
    }
    for ev in &filter.exclude_events {
        q.push(" AND NOT ");
        push_event_cond(q, doujin_alias, ev);
    }
    if let Some(ref kind) = filter.event_kind {
        if kind == "none" {
            q.push(" AND ").push(doujin_alias).push(".event IS NULL");
        } else {
            q.push(" AND ")
                .push(doujin_alias)
                .push(".event_kind = ")
                .push_bind(kind.clone());
        }
    }

    let from_info = filter.event_from.as_deref().and_then(parse_event_key);
    let to_info = filter.event_to.as_deref().and_then(parse_event_key);
    match (from_info, to_info) {
        (Some(f), Some(t)) if f.kind == t.kind => {
            let (lo, hi) = if f.key <= t.key {
                (f.key, t.key)
            } else {
                (t.key, f.key)
            };
            q.push(" AND ")
                .push(doujin_alias)
                .push(".event_kind = ")
                .push_bind(f.kind)
                .push(" AND ")
                .push(doujin_alias)
                .push(".event_key >= ")
                .push_bind(lo)
                .push(" AND ")
                .push(doujin_alias)
                .push(".event_key <= ")
                .push_bind(hi);
        }
        (Some(f), Some(t)) => {
            let (lo, hi) = if f.sort_order <= t.sort_order {
                (f.sort_order, t.sort_order)
            } else {
                (t.sort_order, f.sort_order)
            };
            q.push(" AND ")
                .push(doujin_alias)
                .push(".event_sort BETWEEN ")
                .push_bind(lo)
                .push(" AND ")
                .push_bind(hi);
        }
        (Some(f), None) => {
            q.push(" AND ")
                .push(doujin_alias)
                .push(".event_kind = ")
                .push_bind(f.kind)
                .push(" AND ")
                .push(doujin_alias)
                .push(".event_key >= ")
                .push_bind(f.key);
        }
        (None, Some(t)) => {
            q.push(" AND ")
                .push(doujin_alias)
                .push(".event_kind = ")
                .push_bind(t.kind)
                .push(" AND ")
                .push(doujin_alias)
                .push(".event_key <= ")
                .push_bind(t.key);
        }
        (None, None) => {}
    }

    if !filter.languages.is_empty() {
        q.push(" AND (");
        for (idx, cond) in filter.languages.iter().enumerate() {
            if idx > 0 {
                q.push(" OR ");
            }
            push_tag_cond(q, &book_col, doujin_alias, cond);
        }
        q.push(")");
    }
    for cond in &filter.exclude_languages {
        q.push(" AND NOT ");
        push_tag_cond(q, &book_col, doujin_alias, cond);
    }

    if !filter.translators.is_empty() {
        let tr_json = json!(filter.translators).to_string();
        q.push(" AND EXISTS (SELECT 1 FROM rr_book_doujin_translator tr WHERE tr.book_id = ")
            .push(&book_col)
            .push(" AND tr.name COLLATE NOCASE IN (SELECT value FROM json_each(")
            .push_bind(tr_json)
            .push(")))");
    }
    for tr in &filter.exclude_translators {
        q.push(" AND NOT EXISTS (SELECT 1 FROM rr_book_doujin_translator tr WHERE tr.book_id = ")
            .push(&book_col)
            .push(" AND tr.name = ")
            .push_bind(tr.clone())
            .push(" COLLATE NOCASE)");
    }

    if !filter.tags.is_empty() {
        if filter.tag_mode_any {
            q.push(" AND (");
            for (idx, cond) in filter.tags.iter().enumerate() {
                if idx > 0 {
                    q.push(" OR ");
                }
                push_tag_cond(q, &book_col, doujin_alias, cond);
            }
            q.push(")");
        } else {
            for cond in &filter.tags {
                q.push(" AND ");
                push_tag_cond(q, &book_col, doujin_alias, cond);
            }
        }
    }
    for cond in &filter.exclude_tags {
        q.push(" AND NOT ");
        push_tag_cond(q, &book_col, doujin_alias, cond);
    }

    for flag in &filter.flags {
        q.push(" AND ");
        push_flag_cond(q, &book_col, flag);
    }
    for flag in &filter.exclude_flags {
        q.push(" AND NOT ");
        push_flag_cond(q, &book_col, flag);
    }

    if let Some(min_p) = filter.min_pages {
        q.push(" AND coalesce(")
            .push(media_alias)
            .push(".page_count, 0) >= ")
            .push_bind(min_p);
    }
    if let Some(max_p) = filter.max_pages {
        q.push(" AND coalesce(")
            .push(media_alias)
            .push(".page_count, 0) <= ")
            .push_bind(max_p);
    }

    if let Some(ref status) = filter.read_status {
        match status.as_str() {
            "READ" => {
                q.push(" AND EXISTS (SELECT 1 FROM read_progress rp WHERE rp.book_id = ")
                    .push(&book_col)
                    .push(" AND rp.user_id = (SELECT id FROM viewer) AND rp.completed = 1)");
            }
            "IN_PROGRESS" => {
                q.push(" AND EXISTS (SELECT 1 FROM read_progress rp WHERE rp.book_id = ")
                    .push(&book_col)
                    .push(" AND rp.user_id = (SELECT id FROM viewer) AND rp.completed = 0 AND rp.page > 0)");
            }
            "UNREAD" => {
                q.push(" AND NOT EXISTS (SELECT 1 FROM read_progress rp WHERE rp.book_id = ")
                    .push(&book_col)
                    .push(" AND rp.user_id = (SELECT id FROM viewer) AND (rp.completed = 1 OR rp.page > 0))");
            }
            _ => {}
        }
    }

    for term in &filter.texts {
        q.push(" AND ");
        push_text_cond(
            q,
            book_alias,
            meta_alias,
            title_alias,
            series_meta_alias,
            doujin_alias,
            term,
        );
    }
    for term in &filter.exclude_texts {
        q.push(" AND NOT ");
        push_text_cond(
            q,
            book_alias,
            meta_alias,
            title_alias,
            series_meta_alias,
            doujin_alias,
            term,
        );
    }
}

fn parse_sort_spec(raw: Option<&str>) -> (&'static str, bool) {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return ("createdAt", true);
    };
    let (field_raw, dir_raw) = s
        .split_once(',')
        .map(|(a, b)| (a.trim(), Some(b.trim())))
        .unwrap_or((s, None));
    let field = match field_raw.to_ascii_lowercase().as_str() {
        "createdat" | "created_at" | "created" => "createdAt",
        "event" => "event",
        "releasedate" | "release_date" | "release" => "releaseDate",
        "pagecount" | "page_count" | "pages" => "pageCount",
        "rating" | "score" => "rating",
        "title" | "name" => "title",
        _ => "createdAt",
    };
    let desc = match dir_raw.map(|d| d.to_ascii_lowercase()).as_deref() {
        Some("asc") => false,
        Some("desc") => true,
        _ => field != "title",
    };
    (field, desc)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CircleGroupItem {
    circle: String,
    book_count: usize,
    books: Vec<DoujinBookCard>,
}

pub(super) async fn list_books(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let mut params = parse_raw_doujin_params(raw_query.as_deref())?;
    let filter = build_resolved_filter(&state.pools.reader, &mut params).await?;
    let (raw_blocked, resolved_blocked) =
        resolve_blocked_tags(&state.pools.reader, &user.id, params.ignore_blocked).await?;
    let blocked_active = !params.ignore_blocked && !resolved_blocked.is_empty();
    let (sort_field, sort_desc) = parse_sort_spec(params.sort.as_deref());
    let need_rating = sort_field == "rating";
    let group_by_circle = params.group_by.as_deref() == Some("circle");

    let mut base_qb = QueryBuilder::<Sqlite>::new("");
    push_visible_doujin_scope(
        &mut base_qb,
        &user,
        &params.library_ids,
        params.include_hidden,
    );
    push_wall_deck(&mut base_qb, &params);
    base_qb.push(
        ", pre_blocked AS MATERIALIZED (
            SELECT b.id, b.series_id, b.created_at,
                   (",
    );
    push_book_matches_any_blocked(&mut base_qb, "b", "b.series_id", "d", &resolved_blocked);
    base_qb.push(
        ") AS is_blocked,
                   d.event_key, d.event_sort,
                   coalesce(m.page_count, 0) AS page_count,
                   bm.release_date,
                   coalesce(nullif(trim(dt.title), ''), nullif(trim(bm.title), ''), b.name) AS sort_title",
    );
    if need_rating {
        base_qb.push(
            ", coalesce((SELECT MAX(er.score) FROM ext_rating er WHERE er.book_id = b.id AND er.score IS NOT NULL), em.eh_rating) AS rating",
        );
    } else {
        base_qb.push(", NULL AS rating");
    }
    if let Some(feed) = params.wall_feed {
        base_qb
            .push(",")
            .push(catalog::wall_order(Kind::Book, feed))
            .push(" AS wall_date");
    }
    base_qb.push(
        " FROM base_books b
          LEFT JOIN rr_book_doujin d ON d.book_id = b.id
          LEFT JOIN media m ON m.book_id = b.id
          LEFT JOIN book_metadata bm ON bm.book_id = b.id
          LEFT JOIN series_metadata sm ON sm.series_id = b.series_id
          LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id",
    );
    if need_rating {
        base_qb.push(" LEFT JOIN rr_book_ext_meta em ON em.book_id = b.id");
    }
    join_wall_progress(&mut base_qb, &params);
    base_qb.push(" WHERE ");
    push_filter_predicates(&mut base_qb, &DEFAULT_FILTER_ALIASES, &filter);
    apply_wall_filters(&mut base_qb, &params);
    base_qb.push(") ");

    let (pre_total, blocked_count): (i64, i64) = {
        let mut count_qb = QueryBuilder::<Sqlite>::new("");
        push_visible_doujin_scope(
            &mut count_qb,
            &user,
            &params.library_ids,
            params.include_hidden,
        );
        push_wall_deck(&mut count_qb, &params);
        count_qb.push(", matched_pre AS MATERIALIZED (SELECT b.id, (");
        push_book_matches_any_blocked(&mut count_qb, "b", "b.series_id", "d", &resolved_blocked);
        count_qb.push(
            ") AS is_blocked
             FROM base_books b
             LEFT JOIN rr_book_doujin d ON d.book_id = b.id
             LEFT JOIN media m ON m.book_id = b.id
             LEFT JOIN book_metadata bm ON bm.book_id = b.id
             LEFT JOIN series_metadata sm ON sm.series_id = b.series_id
             LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id",
        );
        join_wall_progress(&mut count_qb, &params);
        count_qb.push(" WHERE ");
        push_filter_predicates(&mut count_qb, &DEFAULT_FILTER_ALIASES, &filter);
        apply_wall_filters(&mut count_qb, &params);
        count_qb.push(") SELECT COUNT(*), COALESCE(SUM(is_blocked), 0) FROM matched_pre");
        count_qb
            .build_query_as()
            .fetch_one(&state.pools.reader)
            .await
            .map_err(db_error)?
    };
    let total_elements = (pre_total - blocked_count).max(0);

    // Fetch ordered matching IDs
    let mut order_clause = String::new();
    let dir = if sort_desc { "DESC" } else { "ASC" };
    match (params.wall_feed, sort_field) {
        (Some(_), _) => order_clause.push_str("wall_date DESC, id ASC"),
        (_, "event") => {
            order_clause.push_str(&format!(
                "(event_key IS NULL) ASC, COALESCE(event_sort, 0) {dir}, event_key {dir}, created_at DESC, id DESC"
            ));
        }
        (_, "releaseDate") => {
            order_clause.push_str(&format!(
                "(release_date IS NULL) ASC, release_date {dir}, created_at DESC, id DESC"
            ));
        }
        (_, "pageCount") => {
            order_clause.push_str(&format!("page_count {dir}, created_at DESC, id DESC"));
        }
        (_, "rating") => {
            order_clause.push_str(&format!(
                "(rating IS NULL) ASC, rating {dir}, created_at DESC, id DESC"
            ));
        }
        (_, "title") => {
            order_clause.push_str(&format!("sort_title COLLATE KOMGA_SORT {dir}, id ASC"));
        }
        _ => {
            order_clause.push_str(&format!("created_at {dir}, id {dir}"));
        }
    }

    if group_by_circle {
        base_qb.push("SELECT id FROM pre_blocked WHERE is_blocked = 0 ORDER BY ");
        base_qb.push(&order_clause);
        let all_ids: Vec<String> = base_qb
            .build_query_scalar()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;
        let cards = hydrate_book_cards(&state.pools.reader, &user.id, &all_ids).await?;
        let mut group_order: Vec<String> = Vec::new();
        let mut grouped: HashMap<String, Vec<DoujinBookCard>> = HashMap::new();
        for card in cards {
            let circle = card
                .circles
                .first()
                .cloned()
                .unwrap_or_else(|| "未归类社团".to_owned());
            if !grouped.contains_key(&circle) {
                group_order.push(circle.clone());
            }
            grouped.entry(circle).or_default().push(card);
        }
        let total_groups = group_order.len() as i64;
        let size = if params.unpaged {
            group_order.len().max(1)
        } else {
            params.size as usize
        };
        let page = if params.unpaged {
            0
        } else {
            params.page as usize
        };
        let start = page.saturating_mul(size).min(group_order.len());
        let end = (start + size).min(group_order.len());
        let mut page_groups = Vec::with_capacity(end - start);
        for name in &group_order[start..end] {
            if let Some(books) = grouped.remove(name) {
                page_groups.push(CircleGroupItem {
                    circle: name.clone(),
                    book_count: books.len(),
                    books,
                });
            }
        }
        let total_pages = if total_groups == 0 {
            0
        } else {
            (total_groups + size as i64 - 1) / size as i64
        };
        return Ok(Json(json!({
            "groupedBy": "circle",
            "groups": page_groups,
            "totalGroups": total_groups,
            "totalElements": total_elements,
            "totalPages": total_pages,
            "number": page,
            "size": size,
            "blockedCount": blocked_count,
            "blockedTagsActive": blocked_active,
            "blockedTagsCount": raw_blocked.len(),
        })));
    }

    let size = if params.unpaged {
        total_elements.max(1)
    } else {
        i64::from(params.size)
    };
    let page = if params.unpaged {
        0
    } else {
        i64::from(params.page)
    };
    let offset = page.saturating_mul(size);
    base_qb.push("SELECT id FROM pre_blocked WHERE is_blocked = 0 ORDER BY ");
    base_qb.push(&order_clause);
    base_qb
        .push(" LIMIT ")
        .push_bind(size)
        .push(" OFFSET ")
        .push_bind(offset);

    let page_ids: Vec<String> = base_qb
        .build_query_scalar()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let content = hydrate_book_cards(&state.pools.reader, &user.id, &page_ids).await?;
    let total_pages = if total_elements == 0 {
        0
    } else {
        (total_elements + size - 1) / size
    };

    Ok(Json(json!({
        "content": content,
        "totalElements": total_elements,
        "totalPages": total_pages,
        "number": page,
        "size": size,
        "first": page == 0,
        "last": page + 1 >= total_pages,
        "numberOfElements": content.len(),
        "empty": content.is_empty(),
        "blockedCount": blocked_count,
        "blockedTagsActive": blocked_active,
        "blockedTagsCount": raw_blocked.len(),
    })))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FacetItem {
    value: String,
    name_zh: String,
    count: i64,
    total_count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EventFacetItem {
    value: String,
    key: String,
    kind: String,
    label: String,
    sort_order: i64,
    count: i64,
    total_count: i64,
}

fn build_facets_scope_query<'a>(
    user: &'a AuthUser,
    params: &RawDoujinParams,
    resolved_blocked: &[ResolvedBlockedTag],
    filter: &ResolvedFilter,
) -> QueryBuilder<'a, Sqlite> {
    let mut q = QueryBuilder::<Sqlite>::new("");
    push_visible_doujin_scope(&mut q, user, &params.library_ids, params.include_hidden);
    push_wall_deck(&mut q, params);
    q.push(", scope_books AS MATERIALIZED (SELECT b.id, b.series_id, CASE WHEN (");
    push_book_matches_any_blocked(&mut q, "b", "b.series_id", "d", resolved_blocked);
    q.push(") THEN 1 ELSE 0 END AS is_blocked, CASE WHEN (");
    push_filter_predicates(&mut q, &DEFAULT_FILTER_ALIASES, filter);
    apply_wall_filters(&mut q, params);
    q.push(
        ") THEN 1 ELSE 0 END AS matches_filter
         FROM base_books b
         LEFT JOIN rr_book_doujin d ON d.book_id = b.id
         LEFT JOIN media m ON m.book_id = b.id
         LEFT JOIN book_metadata bm ON bm.book_id = b.id
         LEFT JOIN series_metadata sm ON sm.series_id = b.series_id
         LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id",
    );
    join_wall_progress(&mut q, params);
    q.push(") ");
    q
}

pub(super) async fn list_facets(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let mut params = parse_raw_doujin_params(raw_query.as_deref())?;
    let filter = build_resolved_filter(&state.pools.reader, &mut params).await?;
    let (raw_blocked, resolved_blocked) =
        resolve_blocked_tags(&state.pools.reader, &user.id, params.ignore_blocked).await?;
    let blocked_active = !params.ignore_blocked && !resolved_blocked.is_empty();

    #[derive(sqlx::FromRow)]
    struct FacetUnionRow {
        dim: String,
        k1: Option<String>,
        k2: Option<String>,
        k3: Option<String>,
        n1: i64,
        n2: i64,
        cnt: i64,
        total_cnt: i64,
    }

    let mut q = build_facets_scope_query(&user, &params, &resolved_blocked, &filter);
    q.push(
        "SELECT 'summary' AS dim, NULL AS k1, NULL AS k2, NULL AS k3,
                COALESCE(MIN(CASE WHEN sb.is_blocked = 0 THEN COALESCE(m.page_count, 0) END), 0) AS n1,
                COALESCE(MAX(CASE WHEN sb.is_blocked = 0 THEN COALESCE(m.page_count, 0) END), 0) AS n2,
                COALESCE(SUM(CASE WHEN sb.is_blocked = 0 AND sb.matches_filter = 1 THEN 1 ELSE 0 END), 0) AS cnt,
                COALESCE(SUM(CASE WHEN sb.is_blocked = 0 THEN 1 ELSE 0 END), 0) AS total_cnt
         FROM scope_books sb
         LEFT JOIN media m ON m.book_id = sb.id

         UNION ALL
         SELECT 'blocked_summary', NULL, NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.is_blocked = 1 AND sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                0
         FROM scope_books sb

         UNION ALL
         SELECT 'tag', t.namespace, t.value, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM scope_books sb
         JOIN rr_book_tag t ON t.book_id = sb.id
         WHERE sb.is_blocked = 0
         GROUP BY t.namespace, t.value

         UNION ALL
         SELECT 'fb_parody', trim(d.parody), NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM scope_books sb
         JOIN rr_book_doujin d ON d.book_id = sb.id
         WHERE sb.is_blocked = 0
           AND d.parody IS NOT NULL AND trim(d.parody) <> ''
           AND NOT EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = sb.id AND rt.namespace = 'parody')
         GROUP BY trim(d.parody)

         UNION ALL
         SELECT 'fb_lang', lower(trim(d.language)), NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM scope_books sb
         JOIN rr_book_doujin d ON d.book_id = sb.id
         WHERE sb.is_blocked = 0
           AND d.language IS NOT NULL AND trim(d.language) <> ''
           AND NOT EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = sb.id AND rt.namespace = 'language')
         GROUP BY lower(trim(d.language))

         UNION ALL
         SELECT 'event', d.event, d.event_key, d.event_kind, COALESCE(d.event_sort, 0), 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM scope_books sb
         LEFT JOIN rr_book_doujin d ON d.book_id = sb.id
         WHERE sb.is_blocked = 0
         GROUP BY d.event_key, d.event, d.event_kind, d.event_sort

         UNION ALL
         SELECT 'translator', tr.name, NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM scope_books sb
         JOIN rr_book_doujin_translator tr ON tr.book_id = sb.id
         WHERE sb.is_blocked = 0
         GROUP BY tr.name

         UNION ALL
         SELECT 'flag', bf.flag, NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM scope_books sb
         JOIN (
             SELECT book_id, flag FROM rr_book_doujin_flag
             UNION
             SELECT book_id,
                    CASE value
                        WHEN 'uncensored' THEN 'uncensored'
                        WHEN 'decensored' THEN 'uncensored'
                        WHEN 'full color' THEN 'colorized'
                        WHEN 'colorized' THEN 'colorized'
                        WHEN 'digital' THEN 'digital'
                        WHEN 'dl' THEN 'digital'
                        WHEN 'ai generated' THEN 'ai'
                        WHEN 'tankoubon' THEN 'tankoubon'
                        WHEN 'anthology' THEN 'anthology'
                        WHEN 'artist cg' THEN 'cg'
                    END AS flag
             FROM rr_book_tag
             WHERE namespace = 'other'
               AND value IN ('uncensored','decensored','full color','colorized','digital','dl','ai generated','tankoubon','anthology','artist cg')
         ) bf ON bf.book_id = sb.id
         WHERE sb.is_blocked = 0
         GROUP BY bf.flag

         UNION ALL
         SELECT 'circle', c.name, NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM (
             SELECT sb.id AS book_id, sb.matches_filter, trim(sm.publisher) AS name
             FROM scope_books sb
             JOIN series_metadata sm ON sm.series_id = sb.series_id
             WHERE sb.is_blocked = 0 AND trim(sm.publisher) <> ''
             UNION
             SELECT sb.id, sb.matches_filter, trim(eb.value)
             FROM scope_books sb
             JOIN ext_book_tag eb ON eb.book_id = sb.id AND eb.namespace = 'group'
             WHERE sb.is_blocked = 0 AND trim(eb.value) <> ''
         ) c
         JOIN scope_books sb ON sb.id = c.book_id
         GROUP BY c.name

         UNION ALL
         SELECT 'author', a.name, NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM (
             SELECT sb.id AS book_id, trim(ba.name) AS name
             FROM scope_books sb
             JOIN book_author ba ON ba.book_id = sb.id
             WHERE sb.is_blocked = 0 AND trim(ba.name) <> ''
             UNION
             SELECT sb.id, trim(eb.value)
             FROM scope_books sb
             JOIN ext_book_tag eb ON eb.book_id = sb.id AND eb.namespace = 'artist'
             WHERE sb.is_blocked = 0 AND trim(eb.value) <> ''
         ) a
         JOIN scope_books sb ON sb.id = a.book_id
         GROUP BY a.name

         UNION ALL
         SELECT 'read',
                CASE
                    WHEN rp.completed = 1 THEN 'READ'
                    WHEN rp.completed = 0 AND rp.page > 0 THEN 'IN_PROGRESS'
                    ELSE 'UNREAD'
                END,
                NULL, NULL, 0, 0,
                COALESCE(SUM(CASE WHEN sb.matches_filter = 1 THEN 1 ELSE 0 END), 0),
                COUNT(*)
         FROM scope_books sb
         LEFT JOIN read_progress rp ON rp.book_id = sb.id AND rp.user_id = (SELECT id FROM viewer)
         WHERE sb.is_blocked = 0
         GROUP BY 2",
    );

    let all_rows: Vec<FacetUnionRow> = q
        .build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut total_books = 0i64;
    let mut unfiltered_books = 0i64;
    let mut blocked_count = 0i64;
    let mut min_pages = 0i64;
    let mut max_pages = 0i64;
    let mut rr_tag_rows = Vec::new();
    let mut fallback_parodies = Vec::new();
    let mut fallback_langs = Vec::new();
    let mut event_rows = Vec::new();
    let mut translator_rows = Vec::new();
    let mut flag_rows = Vec::new();
    let mut circle_rows = Vec::new();
    let mut author_rows = Vec::new();
    let mut read_rows = Vec::new();

    for row in all_rows {
        match row.dim.as_str() {
            "summary" => {
                min_pages = row.n1;
                max_pages = row.n2;
                total_books = row.cnt;
                unfiltered_books = row.total_cnt;
            }
            "blocked_summary" => {
                blocked_count = row.cnt;
            }
            "tag" => {
                if let (Some(ns), Some(val)) = (row.k1, row.k2) {
                    rr_tag_rows.push((ns, val, row.cnt, row.total_cnt));
                }
            }
            "fb_parody" => {
                if let Some(val) = row.k1 {
                    fallback_parodies.push((val, row.cnt, row.total_cnt));
                }
            }
            "fb_lang" => {
                if let Some(val) = row.k1 {
                    fallback_langs.push((val, row.cnt, row.total_cnt));
                }
            }
            "event" => {
                event_rows.push((row.k1, row.k2, row.k3, Some(row.n1), row.cnt, row.total_cnt));
            }
            "translator" => {
                if let Some(val) = row.k1 {
                    translator_rows.push((val, row.cnt, row.total_cnt));
                }
            }
            "flag" => {
                if let Some(val) = row.k1 {
                    flag_rows.push((val, row.cnt, row.total_cnt));
                }
            }
            "circle" => {
                if let Some(val) = row.k1 {
                    circle_rows.push((val, row.cnt, row.total_cnt));
                }
            }
            "author" => {
                if let Some(val) = row.k1 {
                    author_rows.push((val, row.cnt, row.total_cnt));
                }
            }
            "read" => {
                if let Some(val) = row.k1 {
                    read_rows.push((val, row.cnt, row.total_cnt));
                }
            }
            _ => {}
        }
    }

    // Aggregate ns -> tag -> (count, total_count)
    let mut ns_counts: BTreeMap<String, HashMap<String, (i64, i64)>> = BTreeMap::new();
    let mut zh_pairs: Vec<(String, String)> = Vec::new();
    for (ns, val, cnt, tot) in rr_tag_rows {
        zh_pairs.push((ns.clone(), val.clone()));
        let entry = ns_counts
            .entry(ns)
            .or_default()
            .entry(val)
            .or_insert((0, 0));
        entry.0 += cnt;
        entry.1 += tot;
    }

    // Resolve fallback parodies through EhTag reverse lookup so Chinese/English merge cleanly
    for (raw_p, cnt, tot) in fallback_parodies {
        let (canon, _) = resolve_tag_value(&state.pools.reader, "parody", &raw_p).await?;
        zh_pairs.push(("parody".to_owned(), canon.clone()));
        let entry = ns_counts
            .entry("parody".to_owned())
            .or_default()
            .entry(canon)
            .or_insert((0, 0));
        entry.0 += cnt;
        entry.1 += tot;
    }
    for (raw_l, cnt, tot) in fallback_langs {
        let canon = normalize_language_input(&raw_l)
            .map(str::to_owned)
            .unwrap_or(raw_l);
        zh_pairs.push(("language".to_owned(), canon.clone()));
        let entry = ns_counts
            .entry("language".to_owned())
            .or_default()
            .entry(canon)
            .or_insert((0, 0));
        entry.0 += cnt;
        entry.1 += tot;
    }

    // Ensure active filter values appear even with 0 count
    for cond in filter.parodies.iter().chain(filter.exclude_parodies.iter()) {
        zh_pairs.push(("parody".to_owned(), cond.canonical.clone()));
        ns_counts
            .entry("parody".to_owned())
            .or_default()
            .entry(cond.canonical.clone())
            .or_insert((0, 0));
    }
    for cond in filter
        .characters
        .iter()
        .chain(filter.exclude_characters.iter())
    {
        zh_pairs.push(("character".to_owned(), cond.canonical.clone()));
        ns_counts
            .entry("character".to_owned())
            .or_default()
            .entry(cond.canonical.clone())
            .or_insert((0, 0));
    }
    for cond in filter
        .languages
        .iter()
        .chain(filter.exclude_languages.iter())
    {
        zh_pairs.push(("language".to_owned(), cond.canonical.clone()));
        ns_counts
            .entry("language".to_owned())
            .or_default()
            .entry(cond.canonical.clone())
            .or_insert((0, 0));
    }
    for cond in filter.tags.iter().chain(filter.exclude_tags.iter()) {
        zh_pairs.push((cond.namespace.clone(), cond.canonical.clone()));
        ns_counts
            .entry(cond.namespace.clone())
            .or_default()
            .entry(cond.canonical.clone())
            .or_insert((0, 0));
    }

    let zh_map = batch_tag_zh_names(&state.pools.reader, &zh_pairs).await?;

    let sort_facets = |items: &mut Vec<FacetItem>| {
        items.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| b.total_count.cmp(&a.total_count))
                .then_with(|| a.value.cmp(&b.value))
        });
    };

    let build_ns_list = |ns: &str, map: Option<&HashMap<String, (i64, i64)>>| -> Vec<FacetItem> {
        let mut items: Vec<FacetItem> = map
            .map(|m| {
                m.iter()
                    .filter(|(v, _)| {
                        !(ns == "language"
                            && (v.as_str() == "translated" || v.as_str() == "rewrite"))
                    })
                    .map(|(val, (cnt, tot))| FacetItem {
                        value: val.clone(),
                        name_zh: display_tag_zh(&zh_map, ns, val),
                        count: *cnt,
                        total_count: *tot,
                    })
                    .collect()
            })
            .unwrap_or_default();
        sort_facets(&mut items);
        items
    };

    let parodies = build_ns_list("parody", ns_counts.get("parody"));
    let characters = build_ns_list("character", ns_counts.get("character"));
    let languages = build_ns_list("language", ns_counts.get("language"));

    let mut tags_map: BTreeMap<String, Vec<FacetItem>> = BTreeMap::new();
    for (ns, map) in &ns_counts {
        if !matches!(ns.as_str(), "artist" | "group") {
            tags_map.insert(ns.clone(), build_ns_list(ns, Some(map)));
        }
    }

    let (circle_alias_map, _) = load_alias_reverse_map(&state.pools.reader, "circle").await?;
    let mut circle_agg: HashMap<String, (i64, i64)> = HashMap::new();
    for (name, cnt, tot) in circle_rows {
        let canon = circle_alias_map.get(&name).unwrap_or(&name).clone();
        let e = circle_agg.entry(canon).or_insert((0, 0));
        e.0 += cnt;
        e.1 += tot;
    }
    let mut circles: Vec<FacetItem> = circle_agg
        .into_iter()
        .map(|(v, (cnt, tot))| FacetItem {
            name_zh: v.clone(),
            value: v,
            count: cnt,
            total_count: tot,
        })
        .collect();
    sort_facets(&mut circles);

    let (author_alias_map, _) = load_alias_reverse_map(&state.pools.reader, "author").await?;
    let mut author_agg: HashMap<String, (i64, i64)> = HashMap::new();
    for (name, cnt, tot) in author_rows {
        let canon = author_alias_map.get(&name).unwrap_or(&name).clone();
        let e = author_agg.entry(canon).or_insert((0, 0));
        e.0 += cnt;
        e.1 += tot;
    }
    let mut authors: Vec<FacetItem> = author_agg
        .into_iter()
        .map(|(v, (cnt, tot))| FacetItem {
            name_zh: v.clone(),
            value: v,
            count: cnt,
            total_count: tot,
        })
        .collect();
    sort_facets(&mut authors);

    let mut events = Vec::new();
    let mut kind_agg: HashMap<String, (i64, i64)> = HashMap::new();
    for (ev, key, kind, sort_order, cnt, tot) in event_rows {
        let kind_str = kind.unwrap_or_else(|| "none".to_owned());
        let ke = kind_agg.entry(kind_str.clone()).or_insert((0, 0));
        ke.0 += cnt;
        ke.1 += tot;
        if let (Some(ev_name), Some(ev_key)) = (ev, key) {
            events.push(EventFacetItem {
                label: parse_event_label(&ev_name),
                value: ev_name,
                key: ev_key,
                kind: kind_str,
                sort_order: sort_order.unwrap_or(0),
                count: cnt,
                total_count: tot,
            });
        }
    }
    events.sort_by(|a, b| {
        b.sort_order
            .cmp(&a.sort_order)
            .then_with(|| b.key.cmp(&a.key))
    });
    let event_kind_label = |k: &str| match k {
        "comiket" => "Comiket",
        "comitia" => "COMITIA",
        "reitaisai" => "例大祭",
        "ff" => "FF",
        "suncre" => "サンクリ",
        "kouroumu" => "紅楼夢",
        "comic1" => "COMIC1",
        "date" => "日期",
        "other" => "其他展会",
        _ => "无展会（DL / 网络）",
    };
    let mut event_kinds: Vec<FacetItem> = kind_agg
        .into_iter()
        .map(|(k, (cnt, tot))| FacetItem {
            name_zh: event_kind_label(&k).to_owned(),
            value: k,
            count: cnt,
            total_count: tot,
        })
        .collect();
    sort_facets(&mut event_kinds);

    let mut translators: Vec<FacetItem> = translator_rows
        .into_iter()
        .map(|(v, cnt, tot)| FacetItem {
            name_zh: v.clone(),
            value: v,
            count: cnt,
            total_count: tot,
        })
        .collect();
    sort_facets(&mut translators);

    let mut flag_map: HashMap<String, (i64, i64)> = HashMap::new();
    for &canonical in &[
        "uncensored",
        "colorized",
        "digital",
        "ai",
        "tankoubon",
        "anthology",
        "cg",
        "ongoing",
    ] {
        flag_map.insert(canonical.to_owned(), (0, 0));
    }
    for (flag, cnt, tot) in flag_rows {
        let e = flag_map.entry(flag).or_insert((0, 0));
        e.0 += cnt;
        e.1 += tot;
    }
    let mut flags: Vec<FacetItem> = flag_map
        .into_iter()
        .map(|(f, (cnt, tot))| FacetItem {
            name_zh: display_tag_zh(&zh_map, "flag", &f),
            value: f,
            count: cnt,
            total_count: tot,
        })
        .collect();
    sort_facets(&mut flags);

    let mut read_map: HashMap<&'static str, (i64, i64)> = HashMap::from([
        ("UNREAD", (0, 0)),
        ("IN_PROGRESS", (0, 0)),
        ("READ", (0, 0)),
    ]);
    for (status, cnt, tot) in read_rows {
        let key = match status.as_str() {
            "READ" => "READ",
            "IN_PROGRESS" => "IN_PROGRESS",
            _ => "UNREAD",
        };
        let e = read_map.entry(key).or_insert((0, 0));
        e.0 += cnt;
        e.1 += tot;
    }
    let read_statuses: Vec<FacetItem> = ["UNREAD", "IN_PROGRESS", "READ"]
        .into_iter()
        .map(|st| {
            let (cnt, tot) = read_map[st];
            FacetItem {
                value: st.to_owned(),
                name_zh: match st {
                    "READ" => "读过".to_owned(),
                    "IN_PROGRESS" => "在读".to_owned(),
                    _ => "没读过".to_owned(),
                },
                count: cnt,
                total_count: tot,
            }
        })
        .collect();

    Ok(Json(json!({
        "parodies": parodies,
        "characters": characters,
        "circles": circles,
        "authors": authors,
        "events": events,
        "eventKinds": event_kinds,
        "languages": languages,
        "translators": translators,
        "flags": flags,
        "tags": tags_map,
        "readStatuses": read_statuses,
        "pageRange": {
            "min": min_pages,
            "max": max_pages,
        },
        "totalBooks": total_books,
        "unfilteredBooks": unfiltered_books,
        "blockedCount": blocked_count,
        "blockedTagsActive": blocked_active,
        "blockedTagsCount": raw_blocked.len(),
    })))
}
