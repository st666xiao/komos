mod book_detail;
mod books;
mod browse;
mod query_parser;

use crate::{
    compat::{
        authenticate, bad_request,
        catalog::{self, BOOK_LIBRARY_ACCESS},
        db_error,
    },
    error::ApiError,
    m5_personal::{BlockedTag, load_blocked_tags},
    state::AppState,
};
use axum::{Router, middleware, routing::get};
use komga_core::AuthUser;
use komga_metadata::{normalize_title_key, parse_event_key};
use serde::Serialize;
use serde_json::json;
use sqlx::{QueryBuilder, Sqlite, SqlitePool};
use std::collections::{BTreeSet, HashMap, HashSet};

pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/rr/v1/doujin/parse-query",
            get(query_parser::parse_query),
        )
        .route("/api/rr/v1/doujin/books", get(books::list_books))
        .route("/api/rr/v1/doujin/facets", get(books::list_facets))
        .route("/api/rr/v1/doujin/parodies", get(browse::list_parodies))
        .route(
            "/api/rr/v1/doujin/parodies/{name}",
            get(browse::detail_parody),
        )
        .route("/api/rr/v1/doujin/events", get(browse::list_events))
        .route("/api/rr/v1/doujin/events/{name}", get(browse::detail_event))
        .route(
            "/api/rr/v1/doujin/translators",
            get(browse::list_translators),
        )
        .route(
            "/api/rr/v1/doujin/translators/{name}",
            get(browse::detail_translator),
        )
        .route(
            "/api/rr/v1/books/{id}/doujin",
            get(book_detail::get_book_doujin),
        )
        .route_layer(middleware::from_fn_with_state(state, authenticate))
}

pub(crate) const NAMESPACE_ORDER: &[&str] = &[
    "parody",
    "character",
    "group",
    "artist",
    "female",
    "male",
    "mixed",
    "other",
    "cosplayer",
    "location",
    "reclass",
    "language",
    "misc",
];

pub(crate) fn namespace_zh(ns: &str) -> &'static str {
    match ns {
        "parody" => "原作",
        "character" => "角色",
        "group" => "社团",
        "artist" => "作者",
        "female" => "女性",
        "male" => "男性",
        "mixed" => "混合",
        "other" => "其他",
        "cosplayer" => "Coser",
        "location" => "地点",
        "reclass" => "分类",
        "language" => "语言",
        "misc" => "杂项",
        _ => "其他",
    }
}

pub(crate) fn namespace_rank(ns: &str) -> usize {
    NAMESPACE_ORDER
        .iter()
        .position(|&item| item == ns)
        .unwrap_or(NAMESPACE_ORDER.len())
}

pub(crate) fn language_zh(code: &str) -> &'static str {
    match code.trim().to_ascii_lowercase().as_str() {
        "chinese" | "zh" | "zh-cn" | "zh-tw" => "中文",
        "japanese" | "ja" => "日文",
        "english" | "en" => "英文",
        "korean" | "ko" => "韩文",
        "spanish" | "es" => "西班牙文",
        "russian" | "ru" => "俄文",
        "french" | "fr" => "法文",
        "vietnamese" | "vi" => "越南文",
        "thai" | "th" => "泰文",
        "translated" => "翻译",
        _ => "",
    }
}

pub(crate) fn normalize_language_input(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim().to_lowercase();
    match trimmed.as_str() {
        "chinese" | "中文" | "汉化" | "漢化" | "中国語" | "中国翻訳" | "zh" | "zh-cn" | "zh-tw" => {
            Some("chinese")
        }
        "japanese" | "日文" | "日语" | "日本語" | "日" | "ja" => Some("japanese"),
        "english" | "英文" | "英语" | "eng" | "en" => Some("english"),
        "korean" | "韩文" | "韩语" | "韓国語" | "ko" => Some("korean"),
        "spanish" | "西班牙文" | "西班牙语" | "es" => Some("spanish"),
        "russian" | "俄文" | "俄语" | "ru" => Some("russian"),
        "french" | "法文" | "法语" | "fr" => Some("french"),
        "vietnamese" | "越南文" | "越南语" | "vi" => Some("vietnamese"),
        "thai" | "泰文" | "泰语" | "th" => Some("thai"),
        "translated" | "翻译" | "翻譯" => Some("translated"),
        _ => None,
    }
}

pub(crate) fn flag_zh(flag: &str) -> &'static str {
    match flag {
        "uncensored" => "无修正",
        "colorized" => "全彩",
        "digital" => "DL 版",
        "ai" => "AI 生成",
        "tankoubon" => "单行本",
        "anthology" => "合志",
        "cg" => "CG 集",
        "ongoing" => "连载中",
        _ => "",
    }
}

pub(crate) fn flag_to_other_tags(flag: &str) -> &'static [&'static str] {
    match flag {
        "uncensored" => &["uncensored", "decensored"],
        "colorized" => &["full color", "colorized"],
        "digital" => &["digital", "dl"],
        "ai" => &["ai generated"],
        "tankoubon" => &["tankoubon"],
        "anthology" => &["anthology"],
        "cg" => &["artist cg"],
        _ => &[],
    }
}

pub(crate) fn other_tag_to_flag(tag: &str) -> Option<&'static str> {
    match tag.trim().to_lowercase().as_str() {
        "uncensored" | "decensored" => Some("uncensored"),
        "full color" | "colorized" => Some("colorized"),
        "digital" | "dl" => Some("digital"),
        "ai generated" => Some("ai"),
        "tankoubon" => Some("tankoubon"),
        "anthology" => Some("anthology"),
        "artist cg" => Some("cg"),
        _ => None,
    }
}

pub(crate) fn normalize_flag_input(raw: &str) -> Option<&'static str> {
    let compact = compact_key(raw);
    match compact.as_str() {
        "uncensored" | "decensored" | "无修正" | "無修正" | "无修" | "无码" | "無碼" => {
            Some("uncensored")
        }
        "colorized" | "fullcolor" | "全彩" | "彩色化" => Some("colorized"),
        "digital" | "dl" | "dl版" | "电子版" | "電子版" => Some("digital"),
        "ai" | "aigenerated" | "ai生成" => Some("ai"),
        "tankoubon" | "单行本" | "単行本" => Some("tankoubon"),
        "anthology" | "合志" | "合集" | "合同誌" | "总集篇" | "総集編" => {
            Some("anthology")
        }
        "cg" | "cg集" | "artistcg" => Some("cg"),
        "ongoing" | "连载中" | "連載中" => Some("ongoing"),
        _ => None,
    }
}

pub(crate) fn compact_key(raw: &str) -> String {
    komga_core::nfkc(raw)
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '・'))
        .collect()
}

pub(crate) async fn resolve_tag_value(
    reader: &SqlitePool,
    namespace: &str,
    raw_value: &str,
) -> Result<(String, Vec<String>), ApiError> {
    let ns = namespace.trim().to_ascii_lowercase();
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return Err(bad_request("tag value must not be empty"));
    }
    let lowered = trimmed.to_lowercase();
    let mut variants = BTreeSet::new();
    variants.insert(lowered.clone());

    if ns == "language"
        && let Some(code) = normalize_language_input(trimmed)
    {
        variants.insert(code.to_owned());
        let zh = language_zh(code);
        if !zh.is_empty() {
            variants.insert(zh.to_lowercase());
        }
        return Ok((code.to_owned(), variants.into_iter().collect()));
    }

    if ns == "other"
        && let Some(flag) = normalize_flag_input(trimmed)
    {
        for tag in flag_to_other_tags(flag) {
            variants.insert((*tag).to_owned());
        }
    }

    // 1. Direct tag match in rr_ehtag_tag_name
    let direct_zh: Option<String> =
        sqlx::query_scalar("SELECT name_zh FROM rr_ehtag_tag_name WHERE namespace = ? AND tag = ?")
            .bind(&ns)
            .bind(&lowered)
            .fetch_optional(reader)
            .await
            .map_err(db_error)?;
    if let Some(zh) = direct_zh {
        variants.insert(zh.trim().to_lowercase());
        return Ok((lowered, variants.into_iter().collect()));
    }

    // 2. Exact Chinese name match in rr_ehtag_tag_name
    let rev_tags: Vec<(String, String)> = sqlx::query_as(
        "SELECT tag, name_zh FROM rr_ehtag_tag_name
         WHERE namespace = ? AND name_zh = ? COLLATE NOCASE
         ORDER BY tag LIMIT 8",
    )
    .bind(&ns)
    .bind(trimmed)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;
    if let Some((canonical_tag, name_zh)) = rev_tags.first() {
        let canonical = canonical_tag.clone();
        let first_zh = name_zh.trim().to_lowercase();
        for (tag, zh) in rev_tags {
            variants.insert(tag);
            variants.insert(zh.trim().to_lowercase());
        }
        variants.insert(first_zh);
        return Ok((canonical, variants.into_iter().collect()));
    }

    // 3. Space/hyphen-insensitive match against rr_ehtag_tag_name (e.g. "ai生成" -> "AI 生成")
    let compact = compact_key(trimmed);
    if !compact.is_empty() {
        let candidates: Vec<(String, String)> = sqlx::query_as(
            "SELECT tag, name_zh FROM rr_ehtag_tag_name
             WHERE namespace = ? AND (
                 replace(replace(lower(name_zh), ' ', ''), '-', '') = ?
                 OR replace(replace(lower(tag), ' ', ''), '-', '') = ?
             )
             ORDER BY tag LIMIT 8",
        )
        .bind(&ns)
        .bind(&compact)
        .bind(&compact)
        .fetch_all(reader)
        .await
        .map_err(db_error)?;
        if let Some((canonical_tag, _)) = candidates.first() {
            let canonical = canonical_tag.clone();
            for (tag, zh) in candidates {
                variants.insert(tag);
                variants.insert(zh.trim().to_lowercase());
            }
            return Ok((canonical, variants.into_iter().collect()));
        }
    }

    if let Some(flag) = normalize_flag_input(trimmed)
        && ns == "other"
        && let Some(first) = flag_to_other_tags(flag).first()
    {
        return Ok(((*first).to_owned(), variants.into_iter().collect()));
    }

    Ok((lowered, variants.into_iter().collect()))
}

pub(crate) async fn batch_tag_zh_names(
    reader: &SqlitePool,
    pairs: &[(String, String)],
) -> Result<HashMap<(String, String), String>, ApiError> {
    if pairs.is_empty() {
        return Ok(HashMap::new());
    }
    let unique: Vec<(String, String)> = pairs
        .iter()
        .map(|(ns, val)| (ns.trim().to_ascii_lowercase(), val.trim().to_lowercase()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut out = HashMap::with_capacity(unique.len());
    for chunk in unique.chunks(400) {
        let payload = serde_json::to_string(chunk).unwrap_or_else(|_| "[]".to_owned());
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT e.namespace, e.tag, e.name_zh
             FROM json_each(?) j
             JOIN rr_ehtag_tag_name e
               ON e.namespace = json_extract(j.value, '$[0]')
              AND e.tag = json_extract(j.value, '$[1]')",
        )
        .bind(payload)
        .fetch_all(reader)
        .await
        .map_err(db_error)?;
        for (ns, tag, name_zh) in rows {
            out.insert((ns, tag), name_zh);
        }
    }
    Ok(out)
}

pub(crate) fn display_tag_zh(
    zh_map: &HashMap<(String, String), String>,
    ns: &str,
    raw_value: &str,
) -> String {
    let ns_low = ns.trim().to_ascii_lowercase();
    let val_low = raw_value.trim().to_lowercase();
    if let Some(zh) = zh_map.get(&(ns_low.clone(), val_low.clone())) {
        return zh.clone();
    }
    if ns_low == "language" {
        let zh = language_zh(&val_low);
        if !zh.is_empty() {
            return zh.to_owned();
        }
    }
    if ns_low == "flag" {
        let zh = flag_zh(&val_low);
        if !zh.is_empty() {
            return zh.to_owned();
        }
    }
    raw_value.to_owned()
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedBlockedTag {
    pub(crate) namespace: String,
    pub(crate) canonical: String,
    pub(crate) variants: Vec<String>,
    pub(crate) flag_equiv: Option<&'static str>,
}

pub(crate) async fn resolve_blocked_tags(
    reader: &SqlitePool,
    user_id: &str,
    ignore_blocked: bool,
) -> Result<(Vec<BlockedTag>, Vec<ResolvedBlockedTag>), ApiError> {
    let raw = load_blocked_tags(reader, user_id).await?;
    if ignore_blocked || raw.is_empty() {
        return Ok((raw, Vec::new()));
    }
    let mut resolved = Vec::with_capacity(raw.len());
    for item in &raw {
        let (canonical, variants) = resolve_tag_value(reader, &item.namespace, &item.value).await?;
        let flag_equiv = if item.namespace == "other" {
            other_tag_to_flag(&canonical).or_else(|| normalize_flag_input(&item.value))
        } else if item.namespace == "flag" {
            normalize_flag_input(&item.value)
        } else {
            None
        };
        resolved.push(ResolvedBlockedTag {
            namespace: item.namespace.clone(),
            canonical,
            variants,
            flag_equiv,
        });
    }
    Ok((raw, resolved))
}

pub(crate) fn is_tag_blocked(blocked: &[ResolvedBlockedTag], namespace: &str, value: &str) -> bool {
    let ns = namespace.trim().to_ascii_lowercase();
    let val = value.trim().to_lowercase();
    blocked
        .iter()
        .any(|b| b.namespace == ns && (b.canonical == val || b.variants.iter().any(|v| v == &val)))
}

pub(crate) fn push_book_matches_any_blocked(
    q: &mut QueryBuilder<'_, Sqlite>,
    book_alias: &str,
    series_id_col: &str,
    doujin_alias: &str,
    blocked: &[ResolvedBlockedTag],
) {
    if blocked.is_empty() {
        q.push("0");
        return;
    }
    q.push("(");
    for (idx, item) in blocked.iter().enumerate() {
        if idx > 0 {
            q.push(" OR ");
        }
        let variants_json = json!(item.variants).to_string();
        q.push("EXISTS (SELECT 1 FROM rr_book_tag bt WHERE bt.book_id = ")
            .push(book_alias)
            .push(".id AND bt.namespace = ")
            .push_bind(item.namespace.clone())
            .push(" AND bt.value IN (SELECT value FROM json_each(")
            .push_bind(variants_json.clone())
            .push(")))");

        match item.namespace.as_str() {
            "parody" => {
                q.push(" OR lower(coalesce(")
                    .push(doujin_alias)
                    .push(".parody, '')) IN (SELECT value FROM json_each(")
                    .push_bind(variants_json.clone())
                    .push("))");
            }
            "language" => {
                q.push(" OR lower(coalesce(")
                    .push(doujin_alias)
                    .push(".language, '')) IN (SELECT value FROM json_each(")
                    .push_bind(variants_json.clone())
                    .push("))");
            }
            "group" => {
                q.push(" OR EXISTS (SELECT 1 FROM ext_book_tag eb WHERE eb.book_id = ")
                    .push(book_alias)
                    .push(".id AND eb.namespace = 'group' AND lower(eb.value) IN (SELECT value FROM json_each(")
                    .push_bind(variants_json.clone())
                    .push("))) OR EXISTS (SELECT 1 FROM series_metadata bsm WHERE bsm.series_id = ")
                    .push(series_id_col)
                    .push(" AND lower(bsm.publisher) IN (SELECT value FROM json_each(")
                    .push_bind(variants_json.clone())
                    .push(")))");
            }
            "artist" => {
                q.push(" OR EXISTS (SELECT 1 FROM ext_book_tag eb WHERE eb.book_id = ")
                    .push(book_alias)
                    .push(".id AND eb.namespace = 'artist' AND lower(eb.value) IN (SELECT value FROM json_each(")
                    .push_bind(variants_json.clone())
                    .push("))) OR EXISTS (SELECT 1 FROM book_author ba WHERE ba.book_id = ")
                    .push(book_alias)
                    .push(".id AND lower(ba.name) IN (SELECT value FROM json_each(")
                    .push_bind(variants_json.clone())
                    .push(")))");
            }
            _ => {}
        }

        if let Some(flag) = item.flag_equiv {
            q.push(" OR EXISTS (SELECT 1 FROM rr_book_doujin_flag bf WHERE bf.book_id = ")
                .push(book_alias)
                .push(".id AND bf.flag = ")
                .push_bind(flag)
                .push(")");
        }
    }
    q.push(")");
}

pub(crate) fn push_visible_doujin_scope<'a>(
    q: &mut QueryBuilder<'a, Sqlite>,
    user: &'a AuthUser,
    library_ids: &[String],
    include_hidden: bool,
) {
    *q = catalog::scoped(user);
    q.push(
        ", base_books AS MATERIALIZED (
            SELECT b.id, b.series_id, b.library_id, b.name, b.path, b.created_at, b.updated_at, b.oneshot
            FROM book b
            JOIN series s ON s.id = b.series_id
            CROSS JOIN viewer v
            WHERE b.deleted_at IS NULL
              AND s.deleted_at IS NULL
              AND s.id IN (SELECT id FROM series_scope)
              AND ",
    )
    .push(BOOK_LIBRARY_ACCESS);
    if !library_ids.is_empty() {
        q.push(" AND b.library_id IN (SELECT value FROM json_each(")
            .push_bind(json!(library_ids).to_string())
            .push("))");
    }
    if !include_hidden {
        q.push(
            " AND NOT EXISTS (SELECT 1 FROM user_series_state hs
                              WHERE hs.user_id = v.id AND hs.series_id = s.id AND hs.hidden = 1)
              AND NOT EXISTS (SELECT 1 FROM user_book_state hb
                              WHERE hb.user_id = v.id AND hb.book_id = b.id AND hb.hidden = 1)",
        );
    }
    q.push(")");
}

pub(crate) async fn load_alias_reverse_map(
    reader: &SqlitePool,
    kind: &str,
) -> Result<(HashMap<String, String>, HashMap<String, Vec<String>>), ApiError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT alias, canonical FROM rr_creator_alias WHERE kind = ?
         ORDER BY alias COLLATE KOMGA_SORT",
    )
    .bind(kind)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;
    let mut alias_to_canonical = HashMap::with_capacity(rows.len());
    let mut canonical_to_aliases: HashMap<String, Vec<String>> = HashMap::new();
    for (alias, canonical) in rows {
        alias_to_canonical.insert(alias.clone(), canonical.clone());
        canonical_to_aliases
            .entry(canonical)
            .or_default()
            .push(alias);
    }
    Ok((alias_to_canonical, canonical_to_aliases))
}

pub(crate) fn expand_creator_names(
    raw_names: &[String],
    alias_to_canonical: &HashMap<String, String>,
    canonical_to_aliases: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut expanded = BTreeSet::new();
    for raw in raw_names {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let canon = alias_to_canonical
            .get(trimmed)
            .map(String::as_str)
            .unwrap_or(trimmed);
        expanded.insert(canon.to_owned());
        expanded.insert(trimmed.to_owned());
        if let Some(aliases) = canonical_to_aliases.get(canon) {
            for alias in aliases {
                expanded.insert(alias.clone());
            }
        }
    }
    expanded.into_iter().collect()
}

pub(crate) fn parse_event_label(raw: &str) -> String {
    parse_event_key(raw)
        .map(|info| info.label)
        .unwrap_or_else(|| raw.to_owned())
}

pub(crate) fn normalize_title_for_match(raw: &str) -> Option<String> {
    normalize_title_key(raw)
}

pub(crate) fn decode_json_string_vec(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DoujinBookCard {
    pub(crate) id: String,
    pub(crate) series_id: String,
    pub(crate) library_id: String,
    pub(crate) title: String,
    pub(crate) original_filename: String,
    pub(crate) event: Option<String>,
    pub(crate) event_key: Option<String>,
    pub(crate) event_kind: Option<String>,
    pub(crate) event_label: Option<String>,
    pub(crate) circles: Vec<String>,
    pub(crate) authors: Vec<String>,
    pub(crate) parodies: Vec<DoujinLabeledValue>,
    pub(crate) language: Option<String>,
    pub(crate) language_zh: Option<String>,
    pub(crate) translators: Vec<String>,
    pub(crate) flags: Vec<String>,
    pub(crate) page_count: i64,
    pub(crate) read_status: &'static str,
    pub(crate) has_read_progress: bool,
    pub(crate) release_date: Option<String>,
    pub(crate) rating: Option<f64>,
    pub(crate) created_at: String,
    pub(crate) is_tankoubon: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DoujinLabeledValue {
    pub(crate) value: String,
    pub(crate) name_zh: String,
}

pub(crate) async fn hydrate_book_cards(
    reader: &SqlitePool,
    user_id: &str,
    book_ids: &[String],
) -> Result<Vec<DoujinBookCard>, ApiError> {
    if book_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids_json = json!(book_ids).to_string();

    #[derive(sqlx::FromRow)]
    struct BaseRow {
        id: String,
        series_id: String,
        library_id: String,
        name: String,
        path: String,
        created_at: String,
        title: String,
        release_date: Option<String>,
        publisher: String,
        page_count: i64,
        completed: Option<bool>,
        progress_page: Option<i64>,
        event: Option<String>,
        event_kind: Option<String>,
        event_key: Option<String>,
        parody: Option<String>,
        language: Option<String>,
        translators_json: Option<String>,
        flags_json: Option<String>,
        groups_json: Option<String>,
        artists_json: Option<String>,
        rating: Option<f64>,
    }

    let base_rows: Vec<BaseRow> = sqlx::query_as(
        "SELECT b.id, b.series_id, b.library_id, b.name, b.path, b.created_at,
                COALESCE(NULLIF(trim(dt.title), ''), NULLIF(trim(bm.title), ''), b.name) AS title,
                bm.release_date,
                COALESCE(sm.publisher, '') AS publisher,
                COALESCE(m.page_count, 0) AS page_count,
                rp.completed,
                rp.page AS progress_page,
                d.event,
                d.event_kind,
                d.event_key,
                d.parody,
                d.language,
                d.translators_json,
                d.flags_json,
                d.groups_json,
                d.artists_json,
                COALESCE(
                    (SELECT MAX(er.score) FROM ext_rating er WHERE er.book_id = b.id AND er.score IS NOT NULL),
                    em.eh_rating
                ) AS rating
         FROM json_each(?) j
         JOIN book b ON b.id = j.value
         LEFT JOIN book_metadata bm ON bm.book_id = b.id
         LEFT JOIN series_metadata sm ON sm.series_id = b.series_id
         LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id
         LEFT JOIN media m ON m.book_id = b.id
         LEFT JOIN read_progress rp ON rp.book_id = b.id AND rp.user_id = ?
         LEFT JOIN rr_book_doujin d ON d.book_id = b.id
         LEFT JOIN rr_book_ext_meta em ON em.book_id = b.id",
    )
    .bind(&ids_json)
    .bind(user_id)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;

    let author_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT ba.book_id, ba.name
         FROM book_author ba
         WHERE ba.book_id IN (SELECT value FROM json_each(?))
         ORDER BY ba.book_id, ba.ord, ba.name",
    )
    .bind(&ids_json)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;

    let ext_rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT e.book_id, e.namespace, e.value
         FROM ext_book_tag e
         WHERE e.book_id IN (SELECT value FROM json_each(?))
         ORDER BY e.book_id, e.namespace, e.ord, e.value",
    )
    .bind(&ids_json)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;

    let rr_tag_rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT t.book_id, t.namespace, t.value
         FROM rr_book_tag t
         WHERE t.book_id IN (SELECT value FROM json_each(?))
           AND t.namespace IN ('parody', 'language', 'other', 'group', 'artist')
         ORDER BY t.book_id, t.namespace, t.ord, t.value",
    )
    .bind(&ids_json)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;

    let (circle_alias_map, _) = load_alias_reverse_map(reader, "circle").await?;
    let (author_alias_map, _) = load_alias_reverse_map(reader, "author").await?;

    let mut book_authors: HashMap<String, Vec<String>> = HashMap::new();
    for (bid, name) in author_rows {
        let canon = author_alias_map.get(&name).cloned().unwrap_or(name);
        let list = book_authors.entry(bid).or_default();
        if !list.contains(&canon) {
            list.push(canon);
        }
    }

    let mut ext_groups: HashMap<String, Vec<String>> = HashMap::new();
    let mut ext_artists: HashMap<String, Vec<String>> = HashMap::new();
    for (bid, ns, val) in ext_rows {
        if ns == "group" {
            let canon = circle_alias_map.get(&val).cloned().unwrap_or(val);
            let list = ext_groups.entry(bid).or_default();
            if !list.contains(&canon) {
                list.push(canon);
            }
        } else if ns == "artist" {
            let canon = author_alias_map.get(&val).cloned().unwrap_or(val);
            let list = ext_artists.entry(bid).or_default();
            if !list.contains(&canon) {
                list.push(canon);
            }
        }
    }

    let mut tag_parodies: HashMap<String, Vec<String>> = HashMap::new();
    let mut tag_languages: HashMap<String, Vec<String>> = HashMap::new();
    let mut tag_flags: HashMap<String, Vec<String>> = HashMap::new();
    let mut tag_groups: HashMap<String, Vec<String>> = HashMap::new();
    let mut tag_artists: HashMap<String, Vec<String>> = HashMap::new();
    let mut zh_pairs: Vec<(String, String)> = Vec::new();

    for (bid, ns, val) in rr_tag_rows {
        match ns.as_str() {
            "parody" => {
                zh_pairs.push(("parody".to_owned(), val.clone()));
                let list = tag_parodies.entry(bid).or_default();
                if !list.contains(&val) {
                    list.push(val);
                }
            }
            "language" => {
                if val != "translated" && val != "rewrite" {
                    zh_pairs.push(("language".to_owned(), val.clone()));
                    let list = tag_languages.entry(bid).or_default();
                    if !list.contains(&val) {
                        list.push(val);
                    }
                }
            }
            "other" => {
                if let Some(flag) = other_tag_to_flag(&val) {
                    let list = tag_flags.entry(bid).or_default();
                    let s = flag.to_owned();
                    if !list.contains(&s) {
                        list.push(s);
                    }
                }
            }
            "group" => {
                let canon = circle_alias_map.get(&val).cloned().unwrap_or(val);
                let list = tag_groups.entry(bid).or_default();
                if !list.contains(&canon) {
                    list.push(canon);
                }
            }
            "artist" => {
                let canon = author_alias_map.get(&val).cloned().unwrap_or(val);
                let list = tag_artists.entry(bid).or_default();
                if !list.contains(&canon) {
                    list.push(canon);
                }
            }
            _ => {}
        }
    }

    for row in &base_rows {
        if let Some(ref parody) = row.parody {
            let trimmed = parody.trim();
            if !trimmed.is_empty() {
                zh_pairs.push(("parody".to_owned(), trimmed.to_lowercase()));
            }
        }
        if let Some(ref lang) = row.language {
            let trimmed = lang.trim();
            if !trimmed.is_empty() {
                zh_pairs.push(("language".to_owned(), trimmed.to_lowercase()));
            }
        }
    }

    let zh_map = batch_tag_zh_names(reader, &zh_pairs).await?;

    let mut by_id: HashMap<String, DoujinBookCard> = HashMap::with_capacity(base_rows.len());
    for row in base_rows {
        let parsed_groups = row
            .groups_json
            .as_deref()
            .map(decode_json_string_vec)
            .unwrap_or_default();
        let parsed_artists = row
            .artists_json
            .as_deref()
            .map(decode_json_string_vec)
            .unwrap_or_default();
        let translators = row
            .translators_json
            .as_deref()
            .map(decode_json_string_vec)
            .unwrap_or_default();
        let mut flags_set: BTreeSet<String> = row
            .flags_json
            .as_deref()
            .map(decode_json_string_vec)
            .unwrap_or_default()
            .into_iter()
            .collect();
        if let Some(extra) = tag_flags.get(&row.id) {
            for f in extra {
                flags_set.insert(f.clone());
            }
        }
        let is_tankoubon = flags_set.contains("tankoubon") || flags_set.contains("anthology");

        // Circles priority: parsed/ext/publisher -> canonicalized
        let mut circles = Vec::new();
        for g in parsed_groups
            .into_iter()
            .chain(ext_groups.remove(&row.id).unwrap_or_default())
            .chain(tag_groups.remove(&row.id).unwrap_or_default())
        {
            let canon = circle_alias_map.get(&g).cloned().unwrap_or(g);
            if !canon.trim().is_empty() && !circles.contains(&canon) {
                circles.push(canon);
            }
        }
        if circles.is_empty() && !is_tankoubon && !row.publisher.trim().is_empty() {
            let pub_trimmed = row.publisher.trim();
            let canon = circle_alias_map
                .get(pub_trimmed)
                .cloned()
                .unwrap_or_else(|| pub_trimmed.to_owned());
            circles.push(canon);
        }

        let mut authors = book_authors.remove(&row.id).unwrap_or_default();
        if authors.is_empty() {
            for a in parsed_artists
                .into_iter()
                .chain(ext_artists.remove(&row.id).unwrap_or_default())
                .chain(tag_artists.remove(&row.id).unwrap_or_default())
            {
                let canon = author_alias_map.get(&a).cloned().unwrap_or(a);
                if !canon.trim().is_empty() && !authors.contains(&canon) {
                    authors.push(canon);
                }
            }
        }

        let mut parodies = Vec::new();
        let mut seen_parody_zh = HashSet::new();
        if let Some(tag_pars) = tag_parodies.remove(&row.id) {
            for p in tag_pars {
                let name_zh = display_tag_zh(&zh_map, "parody", &p);
                if seen_parody_zh.insert(name_zh.to_lowercase()) {
                    parodies.push(DoujinLabeledValue { value: p, name_zh });
                }
            }
        }
        if parodies.is_empty()
            && let Some(p) = row
                .parody
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let name_zh = display_tag_zh(&zh_map, "parody", p);
            parodies.push(DoujinLabeledValue {
                value: p.to_owned(),
                name_zh,
            });
        }

        let language = tag_languages
            .get(&row.id)
            .and_then(|v| v.first().cloned())
            .or_else(|| row.language.clone());
        let language_zh = language
            .as_deref()
            .map(|code| display_tag_zh(&zh_map, "language", code))
            .filter(|s| !s.is_empty());

        let read_status = match (row.completed, row.progress_page) {
            (Some(true), _) => "READ",
            (Some(false), Some(p)) if p > 0 => "IN_PROGRESS",
            _ => "UNREAD",
        };
        let event_label = row.event.as_deref().map(parse_event_label);
        let original_filename = row
            .path
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&row.name)
            .to_owned();

        by_id.insert(
            row.id.clone(),
            DoujinBookCard {
                id: row.id,
                series_id: row.series_id,
                library_id: row.library_id,
                title: row.title,
                original_filename,
                event: row.event,
                event_key: row.event_key,
                event_kind: row.event_kind,
                event_label,
                circles,
                authors,
                parodies,
                language,
                language_zh,
                translators,
                flags: flags_set.into_iter().collect(),
                page_count: row.page_count,
                read_status,
                has_read_progress: row.completed.is_some(),
                release_date: row.release_date,
                rating: row.rating,
                created_at: row.created_at,
                is_tankoubon,
            },
        );
    }

    let mut ordered = Vec::with_capacity(book_ids.len());
    for id in book_ids {
        if let Some(card) = by_id.remove(id) {
            ordered.push(card);
        }
    }
    Ok(ordered)
}
