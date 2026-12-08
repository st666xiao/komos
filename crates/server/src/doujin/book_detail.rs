use super::{
    DoujinLabeledValue, batch_tag_zh_names, decode_json_string_vec, display_tag_zh,
    hydrate_book_cards, is_tag_blocked, load_alias_reverse_map, namespace_rank, namespace_zh,
    normalize_title_for_match, parse_event_label, push_book_matches_any_blocked,
    push_visible_doujin_scope, resolve_blocked_tags,
};
use crate::{
    compat::{
        catalog::{self, Kind},
        db_error,
    },
    error::ApiError,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use komga_core::AuthUser;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TagEntry {
    value: String,
    name_zh: String,
    library_count: i64,
    blocked: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TagGroup {
    namespace: String,
    label: &'static str,
    tags: Vec<TagEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtherLanguageEdition {
    id: String,
    title: String,
    language: Option<String>,
    language_zh: Option<String>,
    translators: Vec<String>,
    event: Option<String>,
    page_count: i64,
}

pub(super) async fn get_book_doujin(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(book_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    catalog::require(&state, &user, Kind::Book, &book_id).await?;
    let reader = &state.pools.reader;

    #[derive(sqlx::FromRow)]
    struct BookDetailRow {
        id: String,
        series_id: String,
        library_id: String,
        name: String,
        path: String,
        title: String,
        release_date: Option<String>,
        isbn: String,
        publisher: String,
        page_count: i64,
        event: Option<String>,
        event_kind: Option<String>,
        event_key: Option<String>,
        parody: Option<String>,
        language: Option<String>,
        translators_json: Option<String>,
        flags_json: Option<String>,
        groups_json: Option<String>,
        artists_json: Option<String>,
        clean_title: Option<String>,
        eh_gid: Option<i64>,
        eh_token: Option<String>,
        eh_url: Option<String>,
        eh_category: Option<String>,
        eh_posted: Option<String>,
        eh_rating: Option<f64>,
        mirrored_rating: Option<f64>,
    }

    let row: BookDetailRow = sqlx::query_as(
        "SELECT b.id, b.series_id, b.library_id, b.name, b.path,
                COALESCE(NULLIF(trim(dt.title), ''), NULLIF(trim(bm.title), ''), b.name) AS title,
                bm.release_date,
                COALESCE(bm.isbn, '') AS isbn,
                COALESCE(sm.publisher, '') AS publisher,
                COALESCE(m.page_count, 0) AS page_count,
                d.event, d.event_kind, d.event_key, d.parody, d.language,
                d.translators_json, d.flags_json, d.groups_json, d.artists_json, d.clean_title,
                em.eh_gid, em.eh_token, em.eh_url, em.eh_category, em.eh_posted, em.eh_rating,
                (SELECT MAX(er.score) FROM ext_rating er WHERE er.book_id = b.id AND er.score IS NOT NULL) AS mirrored_rating
         FROM book b
         LEFT JOIN book_metadata bm ON bm.book_id = b.id
         LEFT JOIN series_metadata sm ON sm.series_id = b.series_id
         LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id
         LEFT JOIN media m ON m.book_id = b.id
         LEFT JOIN rr_book_doujin d ON d.book_id = b.id
         LEFT JOIN rr_book_ext_meta em ON em.book_id = b.id
         WHERE b.id = ? AND b.deleted_at IS NULL",
    )
    .bind(&book_id)
    .fetch_one(reader)
    .await
    .map_err(db_error)?;

    let (_, resolved_blocked) = resolve_blocked_tags(reader, &user.id, false).await?;

    let rr_tags: Vec<(String, String)> = sqlx::query_as(
        "SELECT namespace, value FROM rr_book_tag WHERE book_id = ? ORDER BY ord, namespace, value",
    )
    .bind(&book_id)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;

    let ext_tags: Vec<(String, String)> = sqlx::query_as(
        "SELECT namespace, value FROM ext_book_tag WHERE book_id = ? ORDER BY namespace, ord, value",
    )
    .bind(&book_id)
    .fetch_all(reader)
    .await
    .map_err(db_error)?;

    let book_authors: Vec<String> =
        sqlx::query_scalar("SELECT name FROM book_author WHERE book_id = ? ORDER BY ord, name")
            .bind(&book_id)
            .fetch_all(reader)
            .await
            .map_err(db_error)?;

    let (circle_alias_map, circle_c2a) = load_alias_reverse_map(reader, "circle").await?;
    let (author_alias_map, author_c2a) = load_alias_reverse_map(reader, "author").await?;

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

    let mut is_anthology = flags_set.contains("anthology");
    let mut is_tankoubon = flags_set.contains("tankoubon") || is_anthology;
    for (ns, val) in &rr_tags {
        if ns == "other" {
            if val == "anthology" {
                is_anthology = true;
                is_tankoubon = true;
                flags_set.insert("anthology".to_owned());
            } else if val == "tankoubon" {
                is_tankoubon = true;
                flags_set.insert("tankoubon".to_owned());
            }
        }
    }
    let kind = if is_anthology {
        "anthology"
    } else if is_tankoubon {
        "tankoubon"
    } else {
        "doujinshi"
    };

    let mut circles = Vec::new();
    for g in parsed_groups
        .into_iter()
        .chain(
            ext_tags
                .iter()
                .filter(|(ns, _)| ns == "group")
                .map(|(_, v)| v.clone()),
        )
        .chain(
            rr_tags
                .iter()
                .filter(|(ns, _)| ns == "group")
                .map(|(_, v)| v.clone()),
        )
    {
        let canon = circle_alias_map.get(&g).cloned().unwrap_or(g);
        if !canon.trim().is_empty() && !circles.contains(&canon) {
            circles.push(canon);
        }
    }
    if circles.is_empty() && !is_tankoubon && !row.publisher.trim().is_empty() {
        let pub_t = row.publisher.trim();
        let canon = circle_alias_map
            .get(pub_t)
            .cloned()
            .unwrap_or_else(|| pub_t.to_owned());
        circles.push(canon);
    }

    let mut authors = Vec::new();
    for a in book_authors
        .into_iter()
        .chain(parsed_artists)
        .chain(
            ext_tags
                .iter()
                .filter(|(ns, _)| ns == "artist")
                .map(|(_, v)| v.clone()),
        )
        .chain(
            rr_tags
                .iter()
                .filter(|(ns, _)| ns == "artist")
                .map(|(_, v)| v.clone()),
        )
    {
        let canon = author_alias_map.get(&a).cloned().unwrap_or(a);
        if !canon.trim().is_empty() && !authors.contains(&canon) {
            authors.push(canon);
        }
    }

    // Collect zh names & library counts for rr_book_tag ONLY (empty if book has no E-Hentai data)
    let mut zh_pairs: Vec<(String, String)> = rr_tags.clone();
    if let Some(ref p) = row.parody {
        zh_pairs.push(("parody".to_owned(), p.trim().to_lowercase()));
    }
    if let Some(ref l) = row.language {
        zh_pairs.push(("language".to_owned(), l.trim().to_lowercase()));
    }
    let zh_map = batch_tag_zh_names(reader, &zh_pairs).await?;

    let tag_groups: Vec<TagGroup> = if rr_tags.is_empty() {
        Vec::new()
    } else {
        let mut cq = QueryBuilder::<Sqlite>::new("");
        let lib_slice = std::slice::from_ref(&row.library_id);
        push_visible_doujin_scope(&mut cq, &user, lib_slice, false);
        cq.push(
            " SELECT t.namespace, t.value, COUNT(DISTINCT t.book_id)
              FROM json_each(",
        )
        .push_bind(json!(rr_tags).to_string())
        .push(
            ") j
              JOIN rr_book_tag t
                ON t.namespace = json_extract(j.value, '$[0]')
               AND t.value = json_extract(j.value, '$[1]')
              JOIN base_books b ON b.id = t.book_id
              GROUP BY t.namespace, t.value",
        );
        let counts_rows: Vec<(String, String, i64)> = cq
            .build_query_as()
            .fetch_all(reader)
            .await
            .map_err(db_error)?;
        let count_map: HashMap<(String, String), i64> = counts_rows
            .into_iter()
            .map(|(ns, val, c)| ((ns, val), c))
            .collect();

        let mut grouped: BTreeMap<(usize, String), Vec<TagEntry>> = BTreeMap::new();
        for (ns, val) in &rr_tags {
            let entry = TagEntry {
                name_zh: display_tag_zh(&zh_map, ns, val),
                library_count: *count_map.get(&(ns.clone(), val.clone())).unwrap_or(&1),
                blocked: is_tag_blocked(&resolved_blocked, ns, val),
                value: val.clone(),
            };
            grouped
                .entry((namespace_rank(ns), ns.clone()))
                .or_default()
                .push(entry);
        }
        grouped
            .into_iter()
            .map(|((_, ns), tags)| TagGroup {
                label: namespace_zh(&ns),
                namespace: ns,
                tags,
            })
            .collect()
    };

    let parodies: Vec<DoujinLabeledValue> = {
        let mut list = Vec::new();
        let mut seen = BTreeSet::new();
        for (ns, val) in &rr_tags {
            if ns == "parody" {
                let name_zh = display_tag_zh(&zh_map, "parody", val);
                if seen.insert(name_zh.to_lowercase()) {
                    list.push(DoujinLabeledValue {
                        value: val.clone(),
                        name_zh,
                    });
                }
            }
        }
        if list.is_empty()
            && let Some(ref p) = row.parody
            && !p.trim().is_empty()
        {
            let val = p.trim().to_owned();
            let name_zh = display_tag_zh(&zh_map, "parody", &val);
            list.push(DoujinLabeledValue {
                value: val,
                name_zh,
            });
        }
        list
    };

    let primary_parody = parodies.first().map(|p| p.value.clone());
    let primary_parody_zh = parodies.first().map(|p| p.name_zh.clone());
    let language = rr_tags
        .iter()
        .find(|(ns, val)| ns == "language" && val != "translated" && val != "rewrite")
        .map(|(_, val)| val.clone())
        .or_else(|| row.language.clone());
    let language_zh = language
        .as_deref()
        .map(|l| display_tag_zh(&zh_map, "language", l))
        .filter(|s| !s.is_empty());

    // Other language / translator editions
    let title_key = row
        .clean_title
        .clone()
        .or_else(|| normalize_title_for_match(&row.title));
    let other_languages: Vec<OtherLanguageEdition> = if let Some(ref tk) = title_key
        && tk.chars().count() >= 2
    {
        let mut oq = QueryBuilder::<Sqlite>::new("");
        push_visible_doujin_scope(&mut oq, &user, &[], false);
        oq.push(
            " SELECT b.id,
                     COALESCE(NULLIF(trim(dt.title), ''), NULLIF(trim(bm.title), ''), b.name) AS title,
                     d.language,
                     d.translators_json,
                     d.event,
                     d.event_key,
                     COALESCE(m.page_count, 0) AS page_count,
                     b.series_id,
                     d.groups_json,
                     d.artists_json
              FROM base_books b
              JOIN rr_book_doujin d ON d.book_id = b.id
              LEFT JOIN book_metadata bm ON bm.book_id = b.id
              LEFT JOIN display_title dt ON dt.entity = 'book' AND dt.target_id = b.id
              LEFT JOIN media m ON m.book_id = b.id
              WHERE b.id <> ",
        )
        .push_bind(&book_id)
        .push(" AND d.clean_title = ")
        .push_bind(tk)
        .push(" AND NOT (");
        push_book_matches_any_blocked(&mut oq, "b", "b.series_id", "d", &resolved_blocked);
        oq.push(") ORDER BY b.created_at DESC LIMIT 24");

        #[derive(sqlx::FromRow)]
        struct OtherRow {
            id: String,
            title: String,
            language: Option<String>,
            translators_json: String,
            event: Option<String>,
            event_key: Option<String>,
            page_count: i64,
            series_id: String,
            groups_json: String,
            artists_json: String,
        }
        let candidates: Vec<OtherRow> = oq
            .build_query_as()
            .fetch_all(reader)
            .await
            .map_err(db_error)?;
        let circle_expanded = super::expand_creator_names(&circles, &circle_alias_map, &circle_c2a);
        let author_expanded = super::expand_creator_names(&authors, &author_alias_map, &author_c2a);

        candidates
            .into_iter()
            .filter(|c| {
                let c_groups = decode_json_string_vec(&c.groups_json);
                let c_artists = decode_json_string_vec(&c.artists_json);
                let c_tr = decode_json_string_vec(&c.translators_json);
                let same_creator = c_groups.iter().any(|g| circle_expanded.contains(g))
                    || c_artists.iter().any(|a| author_expanded.contains(a))
                    || (row.event_key.is_some() && c.event_key == row.event_key)
                    || c.series_id == row.series_id;
                let differs = c.language != language || c_tr != translators;
                same_creator && differs
            })
            .map(|c| {
                let c_tr = decode_json_string_vec(&c.translators_json);
                let l_zh = c
                    .language
                    .as_deref()
                    .map(|code| display_tag_zh(&zh_map, "language", code))
                    .filter(|s| !s.is_empty());
                OtherLanguageEdition {
                    id: c.id,
                    title: c.title,
                    language: c.language,
                    language_zh: l_zh,
                    translators: c_tr,
                    event: c.event,
                    page_count: c.page_count,
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    // Related: sameCircle (or sameAuthor), sameParody, sameCharacter
    let same_circle_res = if !circles.is_empty() {
        let expanded = super::expand_creator_names(&circles, &circle_alias_map, &circle_c2a);
        let lower_json = json!(
            expanded
                .iter()
                .map(|s| s.to_lowercase())
                .collect::<Vec<_>>()
        )
        .to_string();
        let mut rq = QueryBuilder::<Sqlite>::new("");
        push_visible_doujin_scope(&mut rq, &user, &[], false);
        rq.push(
            " , matched AS (
                SELECT b.id, b.created_at, d.event_sort
                FROM base_books b
                LEFT JOIN rr_book_doujin d ON d.book_id = b.id
                LEFT JOIN series_metadata sm ON sm.series_id = b.series_id
                WHERE b.id <> ",
        )
        .push_bind(&book_id)
        .push(" AND NOT (");
        push_book_matches_any_blocked(&mut rq, "b", "b.series_id", "d", &resolved_blocked);
        rq.push(
            ") AND (lower(coalesce(sm.publisher, '')) IN (SELECT value FROM json_each(")
            .push_bind(lower_json.clone())
            .push(")) OR EXISTS (SELECT 1 FROM ext_book_tag eb WHERE eb.book_id = b.id AND eb.namespace = 'group' AND lower(eb.value) IN (SELECT value FROM json_each(")
            .push_bind(lower_json.clone())
            .push("))) OR EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = b.id AND rt.namespace = 'group' AND lower(rt.value) IN (SELECT value FROM json_each(")
            .push_bind(lower_json)
            .push("))))) SELECT id FROM matched ORDER BY (event_sort IS NULL) ASC, COALESCE(event_sort, 0) DESC, created_at DESC, id DESC");
        let all_ids: Vec<String> = rq
            .build_query_scalar()
            .fetch_all(reader)
            .await
            .map_err(db_error)?;
        let total = all_ids.len();
        let cards = hydrate_book_cards(
            reader,
            &user.id,
            &all_ids.into_iter().take(12).collect::<Vec<_>>(),
        )
        .await?;
        json!({"totalCount": total, "books": cards})
    } else if !authors.is_empty() {
        let expanded = super::expand_creator_names(&authors, &author_alias_map, &author_c2a);
        let lower_json = json!(
            expanded
                .iter()
                .map(|s| s.to_lowercase())
                .collect::<Vec<_>>()
        )
        .to_string();
        let mut rq = QueryBuilder::<Sqlite>::new("");
        push_visible_doujin_scope(&mut rq, &user, &[], false);
        rq.push(
            " , matched AS (
                SELECT b.id, b.created_at
                FROM base_books b
                LEFT JOIN rr_book_doujin d ON d.book_id = b.id
                WHERE b.id <> ",
        )
        .push_bind(&book_id)
        .push(" AND NOT (");
        push_book_matches_any_blocked(&mut rq, "b", "b.series_id", "d", &resolved_blocked);
        rq.push(") AND (EXISTS (SELECT 1 FROM book_author ba WHERE ba.book_id = b.id AND lower(ba.name) IN (SELECT value FROM json_each(")
            .push_bind(lower_json.clone())
            .push("))) OR EXISTS (SELECT 1 FROM ext_book_tag eb WHERE eb.book_id = b.id AND eb.namespace = 'artist' AND lower(eb.value) IN (SELECT value FROM json_each(")
            .push_bind(lower_json)
            .push("))))) SELECT id FROM matched ORDER BY created_at DESC, id DESC");
        let all_ids: Vec<String> = rq
            .build_query_scalar()
            .fetch_all(reader)
            .await
            .map_err(db_error)?;
        let total = all_ids.len();
        let cards = hydrate_book_cards(
            reader,
            &user.id,
            &all_ids.into_iter().take(12).collect::<Vec<_>>(),
        )
        .await?;
        json!({"totalCount": total, "books": cards})
    } else {
        json!({"totalCount": 0, "books": []})
    };

    let same_parody_res = if let Some(ref p) = primary_parody {
        let (_, variants) = super::resolve_tag_value(reader, "parody", p).await?;
        let vj = json!(variants).to_string();
        let mut rq = QueryBuilder::<Sqlite>::new("");
        push_visible_doujin_scope(&mut rq, &user, &[], false);
        rq.push(
            " , matched AS (
                SELECT b.id, b.created_at, d.event_sort
                FROM base_books b
                LEFT JOIN rr_book_doujin d ON d.book_id = b.id
                WHERE b.id <> ",
        )
        .push_bind(&book_id)
        .push(" AND NOT (");
        push_book_matches_any_blocked(&mut rq, "b", "b.series_id", "d", &resolved_blocked);
        rq.push(") AND (EXISTS (SELECT 1 FROM rr_book_tag rt WHERE rt.book_id = b.id AND rt.namespace = 'parody' AND rt.value IN (SELECT value FROM json_each(")
            .push_bind(vj.clone())
            .push("))) OR lower(coalesce(d.parody, '')) IN (SELECT value FROM json_each(")
            .push_bind(vj)
            .push(")))) SELECT id FROM matched ORDER BY (event_sort IS NULL) ASC, COALESCE(event_sort, 0) DESC, created_at DESC, id DESC");
        let all_ids: Vec<String> = rq
            .build_query_scalar()
            .fetch_all(reader)
            .await
            .map_err(db_error)?;
        let total = all_ids.len();
        let cards = hydrate_book_cards(
            reader,
            &user.id,
            &all_ids.into_iter().take(12).collect::<Vec<_>>(),
        )
        .await?;
        json!({"totalCount": total, "books": cards})
    } else {
        json!({"totalCount": 0, "books": []})
    };

    let char_vals: Vec<String> = rr_tags
        .iter()
        .filter(|(ns, _)| ns == "character")
        .map(|(_, v)| v.clone())
        .collect();
    let same_character_res = if !char_vals.is_empty() {
        let cj = json!(char_vals).to_string();
        let mut rq = QueryBuilder::<Sqlite>::new("");
        push_visible_doujin_scope(&mut rq, &user, &[], false);
        rq.push(
            " , matched AS (
                SELECT b.id, b.created_at, COUNT(DISTINCT rt.value) AS overlap
                FROM base_books b
                JOIN rr_book_tag rt ON rt.book_id = b.id AND rt.namespace = 'character'
                LEFT JOIN rr_book_doujin d ON d.book_id = b.id
                WHERE b.id <> ",
        )
        .push_bind(&book_id)
        .push(" AND rt.value IN (SELECT value FROM json_each(")
        .push_bind(cj)
        .push(")) AND NOT (");
        push_book_matches_any_blocked(&mut rq, "b", "b.series_id", "d", &resolved_blocked);
        rq.push(") GROUP BY b.id) SELECT id FROM matched ORDER BY overlap DESC, created_at DESC, id DESC");
        let all_ids: Vec<String> = rq
            .build_query_scalar()
            .fetch_all(reader)
            .await
            .map_err(db_error)?;
        let total = all_ids.len();
        let cards = hydrate_book_cards(
            reader,
            &user.id,
            &all_ids.into_iter().take(12).collect::<Vec<_>>(),
        )
        .await?;
        json!({"totalCount": total, "books": cards})
    } else {
        json!({"totalCount": 0, "books": []})
    };

    let publisher_opt = (!row.publisher.trim().is_empty()).then(|| row.publisher.trim().to_owned());
    let publisher_book_count: i64 = if let Some(ref pub_name) = publisher_opt {
        let mut pq = QueryBuilder::<Sqlite>::new("");
        let lib_slice = std::slice::from_ref(&row.library_id);
        push_visible_doujin_scope(&mut pq, &user, lib_slice, false);
        pq.push(
            " SELECT COUNT(*) FROM base_books b
              JOIN series_metadata sm ON sm.series_id = b.series_id
              WHERE sm.publisher = ",
        )
        .push_bind(pub_name);
        pq.build_query_scalar()
            .fetch_one(reader)
            .await
            .map_err(db_error)?
    } else {
        0
    };

    let original_filename = row
        .path
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(&row.name)
        .to_owned();
    let rating = row.mirrored_rating.or(row.eh_rating);
    let event_label = row.event.as_deref().map(parse_event_label);

    Ok(Json(json!({
        "bookId": row.id,
        "seriesId": row.series_id,
        "libraryId": row.library_id,
        "title": row.title,
        "originalFilename": original_filename,
        "pageCount": row.page_count,
        "kind": kind,
        "isTankoubon": is_tankoubon,
        "tankoubon": if is_tankoubon || publisher_opt.is_some() || !row.isbn.trim().is_empty() {
            json!({
                "kind": kind,
                "publisher": publisher_opt,
                "publisherBookCount": publisher_book_count,
                "releaseDate": row.release_date,
                "isbn": (!row.isbn.trim().is_empty()).then_some(row.isbn.trim()),
            })
        } else {
            Value::Null
        },
        "parsed": {
            "event": row.event,
            "eventKey": row.event_key,
            "eventKind": row.event_kind,
            "eventLabel": event_label,
            "parody": primary_parody,
            "parodyZh": primary_parody_zh,
            "parodies": parodies,
            "language": language,
            "languageZh": language_zh,
            "translators": translators,
            "flags": flags_set.into_iter().collect::<Vec<_>>(),
            "circles": circles,
            "authors": authors,
        },
        "tagGroups": tag_groups,
        "otherLanguages": other_languages,
        "related": {
            "sameCircle": same_circle_res,
            "sameParody": same_parody_res,
            "sameCharacter": same_character_res,
        },
        "ext": if row.eh_gid.is_some() || row.eh_url.is_some() || rating.is_some() {
            json!({
                "ehGid": row.eh_gid,
                "ehToken": row.eh_token,
                "ehUrl": row.eh_url,
                "category": row.eh_category,
                "posted": row.eh_posted,
                "rating": rating,
            })
        } else {
            Value::Null
        },
    })))
}
