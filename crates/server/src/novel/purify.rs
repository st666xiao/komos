use crate::{
    compat::db_error,
    error::ApiError,
    novel::{bad_req as bad_request, not_found as missing},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use komga_core::AuthUser;
use komga_db::DbPools;
use komga_legado::BookSource;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PurifyRuleRecord {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) pattern: String,
    pub(crate) replacement: String,
    pub(crate) is_regex: bool,
    pub(crate) scope_type: String,
    pub(crate) scope_target: String,
    pub(crate) enabled: bool,
    pub(crate) sort_order: i64,
    pub(crate) origin_source_url: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

pub(crate) fn extract_source_replace_rules(source: &BookSource) -> Vec<(String, String, String)> {
    let Some(raw) = source
        .rule_content
        .as_ref()
        .and_then(|c| c.replace_regex.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };
    if raw.starts_with("@js:") || raw.starts_with("<js>") || raw.starts_with("js:") {
        return Vec::new();
    }
    let parts: Vec<&str> = raw.split("##").collect();
    let pattern = parts.first().copied().unwrap_or("").trim();
    if pattern.is_empty() {
        return Vec::new();
    }
    let replacement = parts.get(1).copied().unwrap_or("");
    let title = if source.book_source_name.trim().is_empty() {
        "书源自带净化".to_string()
    } else {
        format!("{} · 正文替换", source.book_source_name.trim())
    };
    vec![(title, pattern.to_owned(), replacement.to_owned())]
}

pub(crate) fn source_has_js_replace_regex(source: &BookSource) -> bool {
    source
        .rule_content
        .as_ref()
        .and_then(|c| c.replace_regex.as_deref())
        .map(str::trim)
        .is_some_and(|s| s.starts_with("@js:") || s.starts_with("<js>") || s.starts_with("js:"))
}

pub(crate) async fn load_applicable_rules(
    pools: &DbPools,
    source_id: Option<&str>,
    book_id: &str,
) -> Result<Vec<PurifyRuleRecord>, sqlx::Error> {
    let sid = source_id.unwrap_or("");
    sqlx::query_as::<_, PurifyRuleRecord>(
        "SELECT id, name, pattern, replacement, is_regex, scope_type, scope_target, enabled, sort_order, origin_source_url, created_at, updated_at
         FROM novel_purify_rule
         WHERE enabled = 1
           AND (
             scope_type = 'global'
             OR (scope_type = 'source' AND scope_target = ?)
             OR (scope_type = 'book' AND scope_target = ?)
           )
         ORDER BY
           CASE scope_type WHEN 'global' THEN 0 WHEN 'source' THEN 1 ELSE 2 END,
           sort_order ASC,
           created_at ASC",
    )
    .bind(sid)
    .bind(book_id)
    .fetch_all(&pools.reader)
    .await
}

pub(crate) fn apply_purify_rules(text: &str, rules: &[PurifyRuleRecord]) -> (String, usize) {
    let mut current = text.to_owned();
    let mut removed = 0usize;
    for rule in rules {
        if !rule.enabled || rule.pattern.is_empty() {
            continue;
        }
        if rule.is_regex {
            let Ok(re) = komga_legado::util::regex::compile_legado(&rule.pattern) else {
                continue;
            };
            let hits = re.captures_iter(&current).count();
            if hits > 0 {
                current = re.replace_all(&current, &rule.replacement).into_owned();
                removed += hits;
            }
        } else {
            let hits = current.matches(&rule.pattern).count();
            if hits > 0 {
                current = current.replace(&rule.pattern, &rule.replacement);
                removed += hits;
            }
        }
    }
    (current, removed)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListPurifyQuery {
    scope_type: Option<String>,
    scope_target: Option<String>,
}

pub(crate) async fn list_rules(
    State(state): State<AppState>,
    Query(query): Query<ListPurifyQuery>,
) -> Result<Json<Value>, ApiError> {
    let scope_type = query
        .scope_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let scope_target = query
        .scope_target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
        "SELECT id, name, pattern, replacement, is_regex, scope_type, scope_target, enabled, sort_order, origin_source_url, created_at, updated_at
         FROM novel_purify_rule WHERE 1=1",
    );
    if let Some(ref st) = scope_type {
        qb.push(" AND scope_type = ").push_bind(st.as_str());
    }
    if let Some(ref target) = scope_target {
        qb.push(" AND scope_target = ").push_bind(target.as_str());
    }
    qb.push(" ORDER BY sort_order ASC, created_at ASC");

    let items = qb
        .build_query_as::<PurifyRuleRecord>()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatePurifyRuleBody {
    name: String,
    pattern: String,
    #[serde(default)]
    replacement: String,
    #[serde(default = "default_true")]
    is_regex: bool,
    scope_type: String,
    #[serde(default)]
    scope_target: String,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    sort_order: i64,
}

fn default_true() -> bool {
    true
}

fn validate_purify_input(
    name: &str,
    pattern: &str,
    is_regex: bool,
    scope_type: &str,
    scope_target: &str,
) -> Result<(), ApiError> {
    if name.trim().is_empty() {
        return Err(bad_request("净化规则名称不能为空"));
    }
    if pattern.is_empty() {
        return Err(bad_request("净化规则匹配内容不能为空"));
    }
    if !matches!(scope_type, "global" | "source" | "book") {
        return Err(bad_request("scopeType 必须是 global、source 或 book"));
    }
    if scope_type != "global" && scope_target.trim().is_empty() {
        return Err(bad_request("非全局规则必须指定 scopeTarget"));
    }
    if is_regex {
        komga_legado::util::regex::compile_legado(pattern)
            .map_err(|e| bad_request(format!("正则表达式无效: {e}")))?;
    }
    Ok(())
}

pub(crate) async fn create_rule(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<CreatePurifyRuleBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !user.is_admin() {
        return Err(crate::compat::forbidden());
    }
    let scope_target = if body.scope_type == "global" {
        String::new()
    } else {
        body.scope_target.trim().to_owned()
    };
    validate_purify_input(
        &body.name,
        &body.pattern,
        body.is_regex,
        &body.scope_type,
        &scope_target,
    )?;
    let id = state.tsid.next_id();
    sqlx::query(
        "INSERT INTO novel_purify_rule (id, name, pattern, replacement, is_regex, scope_type, scope_target, enabled, sort_order)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(body.name.trim())
    .bind(&body.pattern)
    .bind(&body.replacement)
    .bind(body.is_regex)
    .bind(&body.scope_type)
    .bind(&scope_target)
    .bind(body.enabled)
    .bind(body.sort_order)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    let rule = sqlx::query_as::<_, PurifyRuleRecord>(
        "SELECT id, name, pattern, replacement, is_regex, scope_type, scope_target, enabled, sort_order, origin_source_url, created_at, updated_at
         FROM novel_purify_rule WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok((StatusCode::CREATED, Json(json!({ "rule": rule }))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdatePurifyRuleBody {
    name: Option<String>,
    pattern: Option<String>,
    replacement: Option<String>,
    is_regex: Option<bool>,
    scope_type: Option<String>,
    scope_target: Option<String>,
    enabled: Option<bool>,
    sort_order: Option<i64>,
}

pub(crate) async fn update_rule(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(body): Json<UpdatePurifyRuleBody>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(crate::compat::forbidden());
    }
    let existing = sqlx::query_as::<_, PurifyRuleRecord>(
        "SELECT id, name, pattern, replacement, is_regex, scope_type, scope_target, enabled, sort_order, origin_source_url, created_at, updated_at
         FROM novel_purify_rule WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.pools.reader)
    .await
    .map_err(db_error)?
    .ok_or_else(|| missing("Purify rule not found"))?;

    let name = body.name.unwrap_or(existing.name);
    let pattern = body.pattern.unwrap_or(existing.pattern);
    let replacement = body.replacement.unwrap_or(existing.replacement);
    let is_regex = body.is_regex.unwrap_or(existing.is_regex);
    let scope_type = body.scope_type.unwrap_or(existing.scope_type);
    let scope_target = if scope_type == "global" {
        String::new()
    } else {
        body.scope_target.unwrap_or(existing.scope_target)
    };
    let enabled = body.enabled.unwrap_or(existing.enabled);
    let sort_order = body.sort_order.unwrap_or(existing.sort_order);

    validate_purify_input(&name, &pattern, is_regex, &scope_type, &scope_target)?;

    sqlx::query(
        "UPDATE novel_purify_rule
         SET name = ?, pattern = ?, replacement = ?, is_regex = ?, scope_type = ?, scope_target = ?, enabled = ?, sort_order = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE id = ?",
    )
    .bind(name.trim())
    .bind(&pattern)
    .bind(&replacement)
    .bind(is_regex)
    .bind(&scope_type)
    .bind(scope_target.trim())
    .bind(enabled)
    .bind(sort_order)
    .bind(&id)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    let updated = sqlx::query_as::<_, PurifyRuleRecord>(
        "SELECT id, name, pattern, replacement, is_regex, scope_type, scope_target, enabled, sort_order, origin_source_url, created_at, updated_at
         FROM novel_purify_rule WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.pools.reader)
    .await
    .map_err(db_error)?;
    Ok(Json(json!({ "rule": updated })))
}

pub(crate) async fn delete_rule(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(crate::compat::forbidden());
    }
    let res = sqlx::query("DELETE FROM novel_purify_rule WHERE id = ?")
        .bind(&id)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    if res.rows_affected() == 0 {
        return Err(missing("Purify rule not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_tier_purify_rules_apply_and_count() {
        let mk = |id: &str, scope: &str, pat: &str, rep: &str, is_regex: bool| PurifyRuleRecord {
            id: id.into(),
            name: id.into(),
            pattern: pat.into(),
            replacement: rep.into(),
            is_regex,
            scope_type: scope.into(),
            scope_target: String::new(),
            enabled: true,
            sort_order: 0,
            origin_source_url: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let rules = vec![
            mk("g", "global", "广告A", "", false),
            mk("s", "source", r"(?<=。)推广.*", "", true),
            mk("b", "book", "本书水印", "", false),
        ];
        let input = "第一段。推广尾巴\n广告A 本书水印 广告A";
        let (out, count) = apply_purify_rules(input, &rules);
        assert_eq!(out, "第一段。\n  ");
        assert_eq!(count, 4);
    }
}
