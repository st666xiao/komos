use super::{display_tag_zh, normalize_flag_input, normalize_language_input, resolve_tag_value};
use crate::{compat::bad_request, error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Query, State},
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::HashMap;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct ParseQueryParams {
    q: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedQueryTerm {
    pub(crate) raw: String,
    pub(crate) namespace: String,
    pub(crate) value: String,
    pub(crate) canonical_value: String,
    pub(crate) display_zh: String,
    pub(crate) negated: bool,
}

#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedFiltersSummary {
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
    pub(crate) event_from: Option<String>,
    pub(crate) event_to: Option<String>,
    pub(crate) language: Vec<String>,
    pub(crate) exclude_language: Vec<String>,
    pub(crate) translator: Vec<String>,
    pub(crate) exclude_translator: Vec<String>,
    pub(crate) tag: Vec<String>,
    pub(crate) exclude_tag: Vec<String>,
    pub(crate) flag: Vec<String>,
    pub(crate) exclude_flag: Vec<String>,
    pub(crate) min_pages: Option<i64>,
    pub(crate) max_pages: Option<i64>,
    pub(crate) read_status: Option<String>,
    pub(crate) text: Vec<String>,
    pub(crate) exclude_text: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedDoujinQuery {
    pub(crate) raw: String,
    pub(crate) canonical_query: String,
    pub(crate) terms: Vec<ParsedQueryTerm>,
    pub(crate) filters: ParsedFiltersSummary,
}

pub(super) async fn parse_query(
    State(state): State<AppState>,
    Query(params): Query<ParseQueryParams>,
) -> Result<Json<ParsedDoujinQuery>, ApiError> {
    if params.q.len() > 2048 {
        return Err(bad_request("query string is too long"));
    }
    let parsed = parse_doujin_query(&state.pools.reader, &params.q).await?;
    Ok(Json(parsed))
}

fn tokenize_query(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in input.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn normalize_namespace_prefix(raw: &str) -> Option<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "parody" | "原作" | "同人" => Some("parody"),
        "character" | "char" | "角色" => Some("character"),
        "group" | "circle" | "社团" | "社團" => Some("group"),
        "artist" | "author" | "作者" | "画师" | "畫師" => Some("artist"),
        "event" | "展会" | "展會" => Some("event"),
        "language" | "lang" | "语言" | "語言" => Some("language"),
        "translator" | "汉化" | "漢化" | "汉化组" | "漢化組" => Some("translator"),
        "flag" | "mark" | "标记" | "標記" => Some("flag"),
        "female" | "f" | "女性" | "女" => Some("female"),
        "male" | "m" | "男性" | "男" => Some("male"),
        "mixed" | "x" | "混合" => Some("mixed"),
        "other" | "o" | "其他" => Some("other"),
        "cosplayer" | "coser" => Some("cosplayer"),
        "location" | "loc" | "地点" | "地點" => Some("location"),
        "reclass" | "分类" | "分類" => Some("reclass"),
        "misc" | "杂项" | "雜項" => Some("misc"),
        "pages" | "page" | "页数" | "頁數" => Some("pages"),
        "read" | "status" | "readstatus" | "阅读" | "閱讀" => Some("read"),
        _ => None,
    }
}

fn format_canonical_token(negated: bool, ns: &str, val: &str) -> String {
    let prefix = if negated { "-" } else { "" };
    let needs_quote = val.chars().any(char::is_whitespace);
    let quoted = if needs_quote {
        format!("\"{val}\"")
    } else {
        val.to_owned()
    };
    if ns == "text" {
        format!("{prefix}{quoted}")
    } else {
        format!("{prefix}{ns}:{quoted}")
    }
}

pub(crate) async fn parse_doujin_query(
    reader: &SqlitePool,
    raw_q: &str,
) -> Result<ParsedDoujinQuery, ApiError> {
    let raw = raw_q.trim().to_owned();
    let tokens = tokenize_query(&raw);
    let mut terms = Vec::with_capacity(tokens.len());
    let mut filters = ParsedFiltersSummary::default();
    let mut canonical_parts = Vec::with_capacity(tokens.len());
    let mut zh_pairs = Vec::new();

    for token in tokens {
        let (negated, body_str) = if let Some(rest) = token.strip_prefix('-') {
            (true, rest.to_owned())
        } else {
            (false, token.clone())
        };
        let body = body_str.as_str();
        if body.is_empty() {
            continue;
        }
        if let Some((ns_raw, val_raw)) = body.split_once([':', '：'])
            && let Some(ns) = normalize_namespace_prefix(ns_raw)
        {
            let val = val_raw.trim();
            if val.is_empty() {
                continue;
            }
            match ns {
                "parody" => {
                    let (canon, _) = resolve_tag_value(reader, "parody", val).await?;
                    zh_pairs.push(("parody".to_owned(), canon.clone()));
                    if negated {
                        filters.exclude_parody.push(canon.clone());
                    } else {
                        filters.parody.push(canon.clone());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &canon));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: canon.clone(),
                        display_zh: canon,
                        negated,
                    });
                }
                "character" => {
                    let (canon, _) = resolve_tag_value(reader, "character", val).await?;
                    zh_pairs.push(("character".to_owned(), canon.clone()));
                    if negated {
                        filters.exclude_character.push(canon.clone());
                    } else {
                        filters.character.push(canon.clone());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &canon));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: canon.clone(),
                        display_zh: canon,
                        negated,
                    });
                }
                "group" => {
                    let v = val.to_owned();
                    if negated {
                        filters.exclude_group.push(v.clone());
                    } else {
                        filters.group.push(v.clone());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &v));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: v.clone(),
                        canonical_value: v.clone(),
                        display_zh: v,
                        negated,
                    });
                }
                "artist" => {
                    let v = val.to_owned();
                    if negated {
                        filters.exclude_artist.push(v.clone());
                    } else {
                        filters.artist.push(v.clone());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &v));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: v.clone(),
                        canonical_value: v.clone(),
                        display_zh: v,
                        negated,
                    });
                }
                "event" => {
                    if !negated
                        && let Some((from, to)) =
                            val.split_once("..").or_else(|| val.split_once('-'))
                        && !from.trim().is_empty()
                        && !to.trim().is_empty()
                        && komga_metadata::parse_event_key(from.trim()).is_some()
                        && komga_metadata::parse_event_key(to.trim()).is_some()
                    {
                        filters.event_from = Some(from.trim().to_owned());
                        filters.event_to = Some(to.trim().to_owned());
                    } else if negated {
                        filters.exclude_event.push(val.to_owned());
                    } else {
                        filters.event.push(val.to_owned());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, val));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: val.to_owned(),
                        display_zh: val.to_owned(),
                        negated,
                    });
                }
                "language" => {
                    let canon = normalize_language_input(val)
                        .map(str::to_owned)
                        .unwrap_or_else(|| val.to_lowercase());
                    zh_pairs.push(("language".to_owned(), canon.clone()));
                    if negated {
                        filters.exclude_language.push(canon.clone());
                    } else {
                        filters.language.push(canon.clone());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &canon));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: canon.clone(),
                        display_zh: canon,
                        negated,
                    });
                }
                "translator" => {
                    let v = val.to_owned();
                    if negated {
                        filters.exclude_translator.push(v.clone());
                    } else {
                        filters.translator.push(v.clone());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &v));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: v.clone(),
                        canonical_value: v.clone(),
                        display_zh: v,
                        negated,
                    });
                }
                "flag" => {
                    let canon = normalize_flag_input(val)
                        .map(str::to_owned)
                        .unwrap_or_else(|| val.to_lowercase());
                    zh_pairs.push(("flag".to_owned(), canon.clone()));
                    if negated {
                        filters.exclude_flag.push(canon.clone());
                    } else {
                        filters.flag.push(canon.clone());
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &canon));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: canon.clone(),
                        display_zh: canon,
                        negated,
                    });
                }
                "pages" => {
                    if !negated {
                        if let Some((a, b)) = val.split_once("..").or_else(|| val.split_once('-')) {
                            if let Ok(min_v) = a.trim().parse::<i64>() {
                                filters.min_pages = Some(min_v.max(0));
                            }
                            if let Ok(max_v) = b.trim().parse::<i64>() {
                                filters.max_pages = Some(max_v.max(0));
                            }
                        } else if let Some(rest) = val.strip_prefix(">=") {
                            if let Ok(min_v) = rest.trim().parse::<i64>() {
                                filters.min_pages = Some(min_v.max(0));
                            }
                        } else if let Some(rest) = val.strip_prefix("<=") {
                            if let Ok(max_v) = rest.trim().parse::<i64>() {
                                filters.max_pages = Some(max_v.max(0));
                            }
                        } else if let Ok(exact) = val.parse::<i64>() {
                            let v = exact.max(0);
                            filters.min_pages = Some(v);
                            filters.max_pages = Some(v);
                        }
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, val));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: val.to_owned(),
                        display_zh: val.to_owned(),
                        negated,
                    });
                }
                "read" => {
                    if !negated {
                        let status = match val.to_lowercase().as_str() {
                            "unread" | "未读" | "没读过" => Some("UNREAD"),
                            "in_progress" | "reading" | "在读" => Some("IN_PROGRESS"),
                            "read" | "completed" | "已读" | "读过" => Some("READ"),
                            _ => None,
                        };
                        if let Some(s) = status {
                            filters.read_status = Some(s.to_owned());
                        }
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, val));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: val.to_owned(),
                        display_zh: val.to_owned(),
                        negated,
                    });
                }
                _ => {
                    // female / male / mixed / other / cosplayer / location / reclass / misc
                    let (canon, _) = resolve_tag_value(reader, ns, val).await?;
                    zh_pairs.push((ns.to_owned(), canon.clone()));
                    let full = format!("{ns}:{canon}");
                    if negated {
                        filters.exclude_tag.push(full);
                    } else {
                        filters.tag.push(full);
                    }
                    canonical_parts.push(format_canonical_token(negated, ns, &canon));
                    terms.push(ParsedQueryTerm {
                        raw: token,
                        namespace: ns.to_owned(),
                        value: val.to_owned(),
                        canonical_value: canon.clone(),
                        display_zh: canon,
                        negated,
                    });
                }
            }
        } else {
            if negated {
                filters.exclude_text.push(body.to_owned());
            } else {
                filters.text.push(body.to_owned());
            }
            canonical_parts.push(format_canonical_token(negated, "text", body));
            terms.push(ParsedQueryTerm {
                raw: token,
                namespace: "text".to_owned(),
                value: body.to_owned(),
                canonical_value: body.to_owned(),
                display_zh: body.to_owned(),
                negated,
            });
        }
    }

    let zh_map: HashMap<(String, String), String> =
        super::batch_tag_zh_names(reader, &zh_pairs).await?;
    for term in &mut terms {
        if term.namespace != "text"
            && term.namespace != "event"
            && term.namespace != "pages"
            && term.namespace != "read"
            && term.namespace != "group"
            && term.namespace != "artist"
            && term.namespace != "translator"
        {
            term.display_zh = display_tag_zh(&zh_map, &term.namespace, &term.canonical_value);
        }
    }

    Ok(ParsedDoujinQuery {
        raw,
        canonical_query: canonical_parts.join(" "),
        terms,
        filters,
    })
}
