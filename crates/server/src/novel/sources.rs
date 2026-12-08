use crate::{
    compat::{db_error, forbidden},
    error::ApiError,
    novel::{bad_req as bad_request, not_found as missing, purify, security::url_domain},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use chrono::Utc;
use komga_core::{AuthUser, events::Event};
use komga_legado::{
    BookInfoContext, BookSource, ContentContext, ExecutionBudget, RequestContext, SearchContext,
    TocContext,
    corpus::{SourceCheckCategory, inspect_source_value},
    current_request_context,
    model::book_source::book_source_from_value,
    with_request_context,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_IMPORT_BYTES: usize = 16 * 1024 * 1024;
const PREVIEW_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_CACHED_PREVIEWS: usize = 20;

#[derive(Clone)]
pub(crate) struct ImportPreviewCache {
    pub(crate) created_at: Instant,
    pub(crate) raw_values: Vec<Value>,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TestAllStatus {
    pub(crate) running: bool,
    pub(crate) total: usize,
    pub(crate) completed: usize,
    pub(crate) passed: usize,
    pub(crate) failed: usize,
    pub(crate) current_source_name: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub(crate) struct SourceRow {
    pub(crate) id: String,
    pub(crate) source_url: String,
    pub(crate) name: String,
    pub(crate) group_name: String,
    pub(crate) enabled: bool,
    pub(crate) custom_order: i64,
    pub(crate) last_update_time: i64,
    pub(crate) raw_json: String,
    pub(crate) needs_js: bool,
    pub(crate) needs_login: bool,
    pub(crate) needs_browser: bool,
    pub(crate) missing_java_apis_json: String,
    pub(crate) check_category: String,
    pub(crate) check_issues_json: String,
    pub(crate) last_test_status: Option<String>,
    pub(crate) last_test_ms: Option<i64>,
    pub(crate) last_test_detail_json: Option<String>,
    pub(crate) last_tested_at: Option<String>,
    pub(crate) logged_in: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceSummary {
    pub(crate) id: String,
    pub(crate) source_url: String,
    pub(crate) name: String,
    pub(crate) group: String,
    pub(crate) enabled: bool,
    pub(crate) custom_order: i64,
    pub(crate) last_update_time: i64,
    pub(crate) needs_js: bool,
    pub(crate) needs_login: bool,
    pub(crate) needs_browser: bool,
    pub(crate) missing_java_apis: Vec<String>,
    pub(crate) check_category: String,
    pub(crate) check_issues: Value,
    pub(crate) last_test_status: Option<String>,
    pub(crate) last_test_ms: Option<i64>,
    pub(crate) last_test_detail: Option<Value>,
    pub(crate) last_tested_at: Option<String>,
    pub(crate) logged_in: bool,
}

impl SourceRow {
    pub(crate) fn to_summary(&self) -> SourceSummary {
        let missing_java_apis: Vec<String> =
            serde_json::from_str(&self.missing_java_apis_json).unwrap_or_default();
        let check_issues: Value =
            serde_json::from_str(&self.check_issues_json).unwrap_or_else(|_| json!([]));
        let last_test_detail: Option<Value> = self
            .last_test_detail_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        SourceSummary {
            id: self.id.clone(),
            source_url: self.source_url.clone(),
            name: self.name.clone(),
            group: self.group_name.clone(),
            enabled: self.enabled,
            custom_order: self.custom_order,
            last_update_time: self.last_update_time,
            needs_js: self.needs_js,
            needs_login: self.needs_login,
            needs_browser: self.needs_browser,
            missing_java_apis,
            check_category: self.check_category.clone(),
            check_issues,
            last_test_status: self.last_test_status.clone(),
            last_test_ms: self.last_test_ms,
            last_test_detail,
            last_tested_at: self.last_tested_at.clone(),
            logged_in: self.logged_in,
        }
    }

    pub(crate) fn parse_book_source(&self) -> Result<BookSource, ApiError> {
        let val: Value = serde_json::from_str(&self.raw_json)
            .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?;
        book_source_from_value(val)
            .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))
    }
}

const SOURCE_SELECT: &str = "
    SELECT s.id, s.source_url, s.name, s.group_name, s.enabled, s.custom_order,
           s.last_update_time, s.raw_json, s.needs_js, s.needs_login, s.needs_browser,
           s.missing_java_apis_json, s.check_category, s.check_issues_json,
           s.last_test_status, s.last_test_ms, s.last_test_detail_json, s.last_tested_at,
           COALESCE(sec.logged_in, 0) AS logged_in
    FROM novel_source s
    LEFT JOIN novel_source_secret sec ON sec.source_url = s.source_url
";

pub(crate) async fn load_source_by_id(state: &AppState, id: &str) -> Result<SourceRow, ApiError> {
    let sql = format!("{SOURCE_SELECT} WHERE s.id = ?");
    sqlx::query_as::<_, SourceRow>(&sql)
        .bind(id)
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
        .ok_or_else(|| missing("Book source not found"))
}

pub(crate) async fn load_source_by_url(
    state: &AppState,
    url: &str,
) -> Result<Option<SourceRow>, ApiError> {
    let sql = format!("{SOURCE_SELECT} WHERE s.source_url = ?");
    sqlx::query_as::<_, SourceRow>(&sql)
        .bind(url.trim())
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)
}

#[derive(FromRow)]
struct EncryptedSecretRow {
    login_info_enc: Option<Vec<u8>>,
    login_header_enc: Option<Vec<u8>>,
}

pub(crate) async fn hydrate_source_login(state: &AppState, source: &BookSource) {
    if state
        .novel
        .engine
        .get_login_info(&source.book_source_url)
        .is_some()
    {
        return;
    }
    let row = sqlx::query_as::<_, EncryptedSecretRow>(
        "SELECT login_info_enc, login_header_enc FROM novel_source_secret WHERE source_url = ? AND logged_in = 1",
    )
    .bind(&source.book_source_url)
    .fetch_optional(&state.pools.reader)
    .await
    .ok()
    .flatten();
    let Some(EncryptedSecretRow {
        login_info_enc: info_enc,
        login_header_enc: header_enc,
    }) = row
    else {
        return;
    };
    if let Some(blob) = info_enc
        && let Ok(plain) = state.novel.crypto.decrypt(&blob)
        && let Ok(text) = String::from_utf8(plain)
    {
        state.novel.engine.set_login_info(source, &text);
    }
    if let Some(blob) = header_enc
        && let Ok(plain) = state.novel.crypto.decrypt(&blob)
        && let Ok(text) = String::from_utf8(plain)
    {
        state.novel.engine.set_login_header(source, &text);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListSourcesQuery {
    group: Option<String>,
    status: Option<String>,
    q: Option<String>,
}

pub(crate) async fn list_sources(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<ListSourcesQuery>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let sql = format!("{SOURCE_SELECT} ORDER BY s.custom_order ASC, s.name ASC");
    let rows = sqlx::query_as::<_, SourceRow>(&sql)
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)?;

    let mut groups = std::collections::BTreeSet::new();
    for r in &rows {
        for g in r.group_name.split([',', '，', ';', '；']) {
            let trimmed = g.trim();
            if !trimmed.is_empty() {
                groups.insert(trimmed.to_owned());
            }
        }
    }

    let group_filter = query
        .group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");
    let q_filter = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase());

    let items: Vec<SourceSummary> = rows
        .iter()
        .filter(|r| {
            if let Some(g) = group_filter {
                let has_group = r
                    .group_name
                    .split([',', '，', ';', '；'])
                    .any(|part| part.trim() == g);
                if !has_group && r.group_name != g {
                    return false;
                }
            }
            if let Some(st) = status_filter {
                let needs_attention = r.needs_login
                    || r.needs_browser
                    || r.missing_java_apis_json != "[]"
                    || matches!(r.last_test_status.as_deref(), Some("failed" | "partial"));
                match st {
                    "usable" if !r.enabled || r.last_test_status.as_deref() != Some("ok") => {
                        return false;
                    }
                    "attention" if !r.enabled || !needs_attention => {
                        return false;
                    }
                    "disabled" if r.enabled => {
                        return false;
                    }
                    _ => {}
                }
            }
            if let Some(ref q) = q_filter {
                let matches = r.name.to_lowercase().contains(q)
                    || r.source_url.to_lowercase().contains(q)
                    || r.group_name.to_lowercase().contains(q);
                if !matches {
                    return false;
                }
            }
            true
        })
        .map(SourceRow::to_summary)
        .collect();

    Ok(Json(json!({
        "items": items,
        "groups": groups.into_iter().collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
struct JsonPreviewInput {
    json: Option<String>,
    url: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportPreviewItem {
    index: usize,
    source_url: Option<String>,
    name: Option<String>,
    group: Option<String>,
    last_update_time: i64,
    category: SourceCheckCategory,
    duplicate: bool,
    existing_updated_at: Option<i64>,
    needs_js: bool,
    needs_login: bool,
    needs_browser: bool,
    missing_java_apis: Vec<String>,
    rule_compile_failures: Value,
    import_error: Option<String>,
}

fn parse_raw_source_array(raw: &str) -> Result<Vec<Value>, ApiError> {
    let trimmed = raw.trim().trim_start_matches('\u{feff}');
    let parsed: Value = serde_json::from_str(trimmed)
        .map_err(|e| bad_request(format!("书源 JSON 解析失败: {e}")))?;
    match parsed {
        Value::Array(items) => Ok(items),
        obj @ Value::Object(_) => Ok(vec![obj]),
        _ => Err(bad_request("书源 JSON 必须是对象或数组")),
    }
}

pub(crate) async fn import_preview(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }

    let is_multipart = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("multipart/form-data"));

    let raw_json_text = if is_multipart {
        use axum::extract::FromRequest;
        let mut mp = Multipart::from_request(request, &state)
            .await
            .map_err(|_| bad_request("无效的 multipart 请求"))?;
        let mut file_text = None;
        let mut json_field = None;
        let mut url_field = None;
        while let Some(field) = mp
            .next_field()
            .await
            .map_err(|_| bad_request("读取上传字段失败"))?
        {
            match field.name() {
                Some("file") => {
                    let bytes = field
                        .bytes()
                        .await
                        .map_err(|_| bad_request("读取上传文件失败"))?;
                    if bytes.len() > MAX_IMPORT_BYTES {
                        return Err(bad_request("书源文件超过 16 MiB 上限"));
                    }
                    file_text = Some(String::from_utf8_lossy(&bytes).into_owned());
                }
                Some("json") => {
                    json_field = Some(
                        field
                            .text()
                            .await
                            .map_err(|_| bad_request("读取 json 字段失败"))?,
                    );
                }
                Some("url") => {
                    url_field = Some(
                        field
                            .text()
                            .await
                            .map_err(|_| bad_request("读取 url 字段失败"))?,
                    );
                }
                _ => {}
            }
        }
        if let Some(txt) = file_text.or(json_field) {
            txt
        } else if let Some(url) = url_field.filter(|u| !u.trim().is_empty()) {
            let (bytes, _) = state
                .novel
                .transport
                .fetch_url_bytes(url.trim(), MAX_IMPORT_BYTES)
                .await
                .map_err(|e| bad_request(format!("拉取书源链接失败: {e}")))?;
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            return Err(bad_request("请提供书源文件、JSON 或链接"));
        }
    } else {
        let bytes = axum::body::to_bytes(request.into_body(), MAX_IMPORT_BYTES)
            .await
            .map_err(|_| bad_request("请求体过大或无法读取"))?;
        let input: JsonPreviewInput =
            serde_json::from_slice(&bytes).map_err(|_| bad_request("无效的 JSON 请求体"))?;
        if let Some(j) = input.json.filter(|s| !s.trim().is_empty()) {
            j
        } else if let Some(url) = input.url.filter(|s| !s.trim().is_empty()) {
            let (fetched, _) = state
                .novel
                .transport
                .fetch_url_bytes(url.trim(), MAX_IMPORT_BYTES)
                .await
                .map_err(|e| bad_request(format!("拉取书源链接失败: {e}")))?;
            String::from_utf8_lossy(&fetched).into_owned()
        } else {
            return Err(bad_request("请提供 json 或 url"));
        }
    };

    let raw_values = parse_raw_source_array(&raw_json_text)?;
    let existing_rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT source_url, last_update_time FROM novel_source")
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;
    let existing_map: HashMap<String, i64> = existing_rows.into_iter().collect();

    let mut ready = 0usize;
    let mut limited = 0usize;
    let mut invalid = 0usize;
    let mut duplicates = 0usize;
    let mut items = Vec::with_capacity(raw_values.len());

    for (idx, val) in raw_values.iter().enumerate() {
        let (check, _) = inspect_source_value(idx, val);
        match check.category {
            SourceCheckCategory::Ready => ready += 1,
            SourceCheckCategory::Limited => limited += 1,
            SourceCheckCategory::Invalid => invalid += 1,
        }
        let existing_updated_at = check
            .source_url
            .as_deref()
            .and_then(|u| existing_map.get(u).copied());
        let duplicate = existing_updated_at.is_some();
        if duplicate {
            duplicates += 1;
        }
        items.push(ImportPreviewItem {
            index: idx,
            source_url: check.source_url,
            name: check.name,
            group: check.group,
            last_update_time: check.last_update_time,
            category: check.category,
            duplicate,
            existing_updated_at,
            needs_js: check.needs_js,
            needs_login: check.needs_login,
            needs_browser: check.needs_browser,
            missing_java_apis: check.missing_java_apis,
            rule_compile_failures: json!(check.rule_compile_failures),
            import_error: check.import_error,
        });
    }

    let preview_id = state.tsid.next_id();
    {
        let mut cache = state.novel.import_previews.lock().unwrap();
        let now = Instant::now();
        cache.retain(|_, entry| now.duration_since(entry.created_at) < PREVIEW_TTL);
        if cache.len() >= MAX_CACHED_PREVIEWS
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, e)| e.created_at)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(
            preview_id.clone(),
            ImportPreviewCache {
                created_at: now,
                raw_values,
            },
        );
    }

    Ok(Json(json!({
        "previewId": preview_id,
        "counts": {
            "ready": ready,
            "limited": limited,
            "invalid": invalid,
            "duplicates": duplicates,
        },
        "items": items,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportConfirmBody {
    preview_id: Option<String>,
    json: Option<String>,
    group: Option<String>,
    #[serde(default = "default_overwrite")]
    duplicate_strategy: String,
    #[serde(default)]
    test_after_import: bool,
}

fn default_overwrite() -> String {
    "overwrite".into()
}

pub(crate) async fn import_confirm(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<ImportConfirmBody>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    if !matches!(
        body.duplicate_strategy.as_str(),
        "overwrite" | "keep_existing"
    ) {
        return Err(bad_request(
            "duplicateStrategy 必须是 overwrite 或 keep_existing",
        ));
    }

    let raw_values = if let Some(pid) = body.preview_id.as_deref() {
        state
            .novel
            .import_previews
            .lock()
            .unwrap()
            .remove(pid)
            .map(|c| c.raw_values)
            .ok_or_else(|| bad_request("预检会话不存在或已过期，请重新预检"))?
    } else if let Some(raw) = body.json.as_deref() {
        parse_raw_source_array(raw)?
    } else {
        return Err(bad_request("请提供 previewId 或 json"));
    };

    let group_override = body
        .group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut imported_cnt = 0usize;
    let mut updated_cnt = 0usize;
    let mut skipped_cnt = 0usize;
    let mut failed_cnt = 0usize;
    let mut touched_ids = Vec::new();

    for (idx, mut val) in raw_values.into_iter().enumerate() {
        if let Some(g) = group_override
            && let Some(obj) = val.as_object_mut()
        {
            obj.insert("bookSourceGroup".into(), json!(g));
        }
        let (check, parsed_source) = inspect_source_value(idx, &val);
        let Some(parsed_source) = parsed_source else {
            failed_cnt += 1;
            continue;
        };
        if check.category == SourceCheckCategory::Invalid {
            failed_cnt += 1;
            continue;
        }
        let source_url = parsed_source.book_source_url.clone();
        let name = if parsed_source.book_source_name.trim().is_empty() {
            source_url.clone()
        } else {
            parsed_source.book_source_name.trim().to_owned()
        };
        let group_name = parsed_source
            .book_source_group
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let enabled = !check.needs_browser && parsed_source.is_enabled();
        let custom_order = i64::from(parsed_source.custom_order.unwrap_or(0));
        let last_update_time = check.last_update_time;
        let raw_json = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
        let missing_json =
            serde_json::to_string(&check.missing_java_apis).unwrap_or_else(|_| "[]".into());
        let issues_json =
            serde_json::to_string(&check.rule_compile_failures).unwrap_or_else(|_| "[]".into());
        let category_str = match check.category {
            SourceCheckCategory::Ready => "ready",
            SourceCheckCategory::Limited => "limited",
            SourceCheckCategory::Invalid => "invalid",
        };

        let existing_id: Option<String> =
            sqlx::query_scalar("SELECT id FROM novel_source WHERE source_url = ?")
                .bind(&source_url)
                .fetch_optional(&state.pools.reader)
                .await
                .map_err(db_error)?;

        let row_id = if let Some(eid) = existing_id {
            if body.duplicate_strategy == "keep_existing" {
                skipped_cnt += 1;
                touched_ids.push(eid);
                continue;
            }
            sqlx::query(
                "UPDATE novel_source
                 SET name = ?, group_name = ?, enabled = ?, custom_order = ?, last_update_time = ?,
                     raw_json = ?, needs_js = ?, needs_login = ?, needs_browser = ?,
                     missing_java_apis_json = ?, check_category = ?, check_issues_json = ?,
                     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE id = ?",
            )
            .bind(&name)
            .bind(&group_name)
            .bind(enabled)
            .bind(custom_order)
            .bind(last_update_time)
            .bind(&raw_json)
            .bind(check.needs_js)
            .bind(check.needs_login)
            .bind(check.needs_browser)
            .bind(&missing_json)
            .bind(category_str)
            .bind(&issues_json)
            .bind(&eid)
            .execute(&state.pools.writer)
            .await
            .map_err(db_error)?;
            updated_cnt += 1;
            eid
        } else {
            let new_id = state.tsid.next_id();
            sqlx::query(
                "INSERT INTO novel_source (
                    id, source_url, name, group_name, enabled, custom_order, last_update_time,
                    raw_json, needs_js, needs_login, needs_browser, missing_java_apis_json,
                    check_category, check_issues_json
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&new_id)
            .bind(&source_url)
            .bind(&name)
            .bind(&group_name)
            .bind(enabled)
            .bind(custom_order)
            .bind(last_update_time)
            .bind(&raw_json)
            .bind(check.needs_js)
            .bind(check.needs_login)
            .bind(check.needs_browser)
            .bind(&missing_json)
            .bind(category_str)
            .bind(&issues_json)
            .execute(&state.pools.writer)
            .await
            .map_err(db_error)?;
            imported_cnt += 1;
            new_id
        };

        // Sync auto-imported source replaceRegex purify rules.
        sqlx::query(
            "DELETE FROM novel_purify_rule WHERE scope_type = 'source' AND origin_source_url = ?",
        )
        .bind(&source_url)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;

        for (rule_idx, (rule_name, pattern, replacement)) in
            purify::extract_source_replace_rules(&parsed_source)
                .into_iter()
                .enumerate()
        {
            let rid = state.tsid.next_id();
            sqlx::query(
                "INSERT INTO novel_purify_rule (
                    id, name, pattern, replacement, is_regex, scope_type, scope_target,
                    enabled, sort_order, origin_source_url
                 ) VALUES (?, ?, ?, ?, 1, 'source', ?, 1, ?, ?)",
            )
            .bind(&rid)
            .bind(&rule_name)
            .bind(&pattern)
            .bind(&replacement)
            .bind(&row_id)
            .bind(rule_idx as i64)
            .bind(&source_url)
            .execute(&state.pools.writer)
            .await
            .map_err(db_error)?;
        }

        touched_ids.push(row_id);
    }

    let mut summaries = Vec::with_capacity(touched_ids.len());
    for id in &touched_ids {
        if let Ok(row) = load_source_by_id(&state, id).await {
            summaries.push(row.to_summary());
        }
    }

    if body.test_after_import && !touched_ids.is_empty() {
        spawn_batch_test(state.clone(), Some(touched_ids), None);
    }

    Ok(Json(json!({
        "imported": imported_cnt,
        "updated": updated_cnt,
        "skipped": skipped_cnt,
        "failed": failed_cnt,
        "sources": summaries,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateSourceBody {
    enabled: Option<bool>,
    group: Option<String>,
    custom_order: Option<i64>,
}

pub(crate) async fn update_source(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(body): Json<UpdateSourceBody>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let existing = load_source_by_id(&state, &id).await?;
    let enabled = body.enabled.unwrap_or(existing.enabled);
    let group_name = body
        .group
        .map(|g| g.trim().to_owned())
        .unwrap_or(existing.group_name);
    let custom_order = body.custom_order.unwrap_or(existing.custom_order);

    let mut raw_val: Value = serde_json::from_str(&existing.raw_json).unwrap_or_else(|_| json!({}));
    if let Some(obj) = raw_val.as_object_mut() {
        obj.insert("enabled".into(), json!(enabled));
        obj.insert("bookSourceGroup".into(), json!(group_name));
        obj.insert("customOrder".into(), json!(custom_order));
    }
    let raw_json = serde_json::to_string(&raw_val).unwrap_or(existing.raw_json);

    sqlx::query(
        "UPDATE novel_source
         SET enabled = ?, group_name = ?, custom_order = ?, raw_json = ?,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE id = ?",
    )
    .bind(enabled)
    .bind(&group_name)
    .bind(custom_order)
    .bind(&raw_json)
    .bind(&id)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    let updated = load_source_by_id(&state, &id).await?;
    Ok(Json(json!({ "source": updated.to_summary() })))
}

#[derive(Deserialize)]
pub(crate) struct ReorderSourcesBody {
    ids: Vec<String>,
}

pub(crate) async fn reorder_sources(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<ReorderSourcesBody>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let mut tx = state.pools.writer.begin().await.map_err(db_error)?;
    let mut updated = 0usize;
    for (idx, id) in body.ids.iter().enumerate() {
        let res = sqlx::query(
            "UPDATE novel_source SET custom_order = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(idx as i64)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        updated += res.rows_affected() as usize;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(Json(json!({ "updated": updated })))
}

pub(crate) async fn delete_source(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let row = load_source_by_id(&state, &id).await?;
    sqlx::query("DELETE FROM novel_source WHERE id = ?")
        .bind(&id)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM novel_source_secret WHERE source_url = ?")
        .bind(&row.source_url)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM novel_purify_rule WHERE scope_type = 'source' AND scope_target = ?")
        .bind(&id)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    state.novel.engine.clear_login_state(&row.source_url);
    let _ = state.novel.cookies.flush().await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct TestSourceBody {
    keyword: Option<String>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct StepResult {
    ok: bool,
    elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

pub(crate) async fn run_source_test_internal(
    state: &AppState,
    row: &SourceRow,
    keyword_override: Option<&str>,
) -> Value {
    let Ok(source) = row.parse_book_source() else {
        return json!({
            "id": row.id,
            "status": "failed",
            "elapsedMs": 0,
            "steps": { "search": { "ok": false, "elapsedMs": 0, "message": "书源 JSON 解析失败" } }
        });
    };
    hydrate_source_login(state, &source).await;

    let keyword = keyword_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| source.check_keyword());

    let mut search_step = StepResult::default();
    let mut info_step = StepResult::default();
    let mut toc_step = StepResult::default();
    let mut content_step = StepResult::default();

    let budget = ExecutionBudget::pause_only();
    let priority = current_request_context().priority;
    let req_ctx = RequestContext {
        priority,
        budget: Some(Arc::clone(&budget)),
    };

    let all_ok = with_request_context(req_ctx, async {
        let mut all_ok = false;

        let s0 = budget.active_elapsed();
        let search_res = state
            .novel
            .engine
            .search(
                &source,
                &SearchContext {
                    keyword: keyword.clone(),
                    page: 1,
                },
            )
            .await;
        search_step.elapsed_ms = budget.active_elapsed().saturating_sub(s0).as_millis() as u64;

        match search_res {
            Ok(books) if !books.is_empty() => {
                search_step.ok = true;
                search_step.count = Some(books.len());
                let first = &books[0];

                let s1 = budget.active_elapsed();
                let info_res = state
                    .novel
                    .engine
                    .book_info(
                        &source,
                        &BookInfoContext {
                            book_url: first.book_url.clone(),
                            name: Some(first.name.clone()),
                            author: Some(first.author.clone()),
                            variable: None,
                        },
                    )
                    .await;
                info_step.elapsed_ms =
                    budget.active_elapsed().saturating_sub(s1).as_millis() as u64;

                match info_res {
                    Ok(book) => {
                        info_step.ok = true;
                        let s2 = budget.active_elapsed();
                        let toc_res = state
                            .novel
                            .engine
                            .toc(
                                &source,
                                &TocContext {
                                    book_url: book.book_url.clone(),
                                    toc_url: book.toc_url.clone(),
                                    book_name: Some(book.name.clone()),
                                    variable: None,
                                },
                            )
                            .await;
                        toc_step.elapsed_ms =
                            budget.active_elapsed().saturating_sub(s2).as_millis() as u64;

                        match toc_res {
                            Ok(chapters) if !chapters.is_empty() => {
                                toc_step.ok = true;
                                toc_step.count = Some(chapters.len());
                                let first_ch = chapters
                                    .iter()
                                    .find(|c| !c.is_volume && !c.url.trim().is_empty())
                                    .unwrap_or(&chapters[0]);
                                let s3 = budget.active_elapsed();
                                let ch_res = state
                                    .novel
                                    .engine
                                    .content(
                                        &source,
                                        &ContentContext {
                                            book_url: book.book_url.clone(),
                                            chapter_url: first_ch.url.clone(),
                                            chapter_title: Some(first_ch.title.clone()),
                                            chapter_index: first_ch.index,
                                            next_chapter_url: chapters
                                                .get(1)
                                                .map(|c| c.url.clone()),
                                            variable: None,
                                        },
                                    )
                                    .await;
                                content_step.elapsed_ms =
                                    budget.active_elapsed().saturating_sub(s3).as_millis() as u64;
                                match ch_res {
                                    Ok(ch) if !ch.content.trim().is_empty() => {
                                        content_step.ok = true;
                                        all_ok = true;
                                    }
                                    Ok(_) => {
                                        content_step.message = Some("正文为空".into());
                                    }
                                    Err(e) => {
                                        content_step.message = Some(e.to_string());
                                    }
                                }
                            }
                            Ok(_) => {
                                toc_step.message = Some("目录为空".into());
                            }
                            Err(e) => {
                                toc_step.message = Some(e.to_string());
                            }
                        }
                    }
                    Err(e) => {
                        info_step.message = Some(e.to_string());
                    }
                }
            }
            Ok(_) => {
                search_step.message = Some("搜索结果为空".into());
            }
            Err(e) => {
                search_step.message = Some(e.to_string());
            }
        }

        all_ok
    })
    .await;

    let total_ms = budget.active_elapsed().as_millis() as i64;
    let status = if all_ok { "ok" } else { "failed" };
    let detail = json!({
        "keyword": keyword,
        "search": search_step,
        "bookInfo": info_step,
        "toc": toc_step,
        "content": content_step,
    });
    let detail_str = serde_json::to_string(&detail).unwrap_or_else(|_| "{}".into());
    let now_str = Utc::now().to_rfc3339();

    let _ = sqlx::query(
        "UPDATE novel_source
         SET last_test_status = ?, last_test_ms = ?, last_test_detail_json = ?, last_tested_at = ?,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE id = ?",
    )
    .bind(status)
    .bind(total_ms)
    .bind(&detail_str)
    .bind(&now_str)
    .bind(&row.id)
    .execute(&state.pools.writer)
    .await;

    let _ = state.novel.cookies.flush().await;
    {
        let mut health = state.novel.source_health.lock().unwrap();
        if all_ok {
            health.record_success(&row.source_url, search_step.count.unwrap_or(0) > 0);
        } else {
            health.record_failure(&row.source_url);
        }
    }
    tracing::debug!(
        domain = %url_domain(&row.source_url),
        status,
        elapsed_ms = total_ms,
        "tested novel source"
    );

    json!({
        "id": row.id,
        "status": status,
        "elapsedMs": total_ms,
        "steps": detail,
    })
}

pub(crate) async fn test_source(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    body: Option<Json<TestSourceBody>>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let row = load_source_by_id(&state, &id).await?;
    let kw = body.and_then(|b| b.0.keyword);
    let result = run_source_test_internal(&state, &row, kw.as_deref()).await;
    Ok(Json(result))
}

fn spawn_batch_test(
    state: AppState,
    only_ids: Option<Vec<String>>,
    keyword_override: Option<String>,
) -> usize {
    {
        let mut st = state.novel.test_all_state.lock().unwrap();
        if st.running {
            return st.total;
        }
        *st = TestAllStatus {
            running: true,
            total: 0,
            completed: 0,
            passed: 0,
            failed: 0,
            current_source_name: None,
        };
    }

    tokio::spawn(async move {
        let sql =
            format!("{SOURCE_SELECT} WHERE s.enabled = 1 ORDER BY s.custom_order ASC, s.name ASC");
        let rows = sqlx::query_as::<_, SourceRow>(&sql)
            .fetch_all(&state.pools.reader)
            .await
            .unwrap_or_default();
        let targets: Vec<SourceRow> = match only_ids {
            Some(ids) => {
                let set: HashSet<String> = ids.into_iter().collect();
                rows.into_iter().filter(|r| set.contains(&r.id)).collect()
            }
            None => rows,
        };
        let total = targets.len();
        {
            let mut st = state.novel.test_all_state.lock().unwrap();
            st.total = total;
        }

        let mut remaining: std::collections::VecDeque<SourceRow> = targets.into_iter().collect();
        let mut join_set: tokio::task::JoinSet<(String, bool)> = tokio::task::JoinSet::new();
        let search_sem = std::sync::Arc::clone(&state.novel.search_semaphore);

        loop {
            let has_remaining = !remaining.is_empty();
            let has_inflight = !join_set.is_empty();
            if !has_remaining && !has_inflight {
                break;
            }
            tokio::select! {
                biased;
                Some(joined) = join_set.join_next(), if has_inflight => {
                    let Ok((name, ok)) = joined else {
                        continue;
                    };
                    let snapshot = {
                        let mut st = state.novel.test_all_state.lock().unwrap();
                        st.completed += 1;
                        if ok {
                            st.passed += 1;
                        } else {
                            st.failed += 1;
                        }
                        st.current_source_name = Some(name);
                        st.clone()
                    };
                    state
                        .events
                        .publish(Event::novel_source_test_progress(json!(snapshot)));
                }
                slot_res = async {
                    let permit = search_sem.clone().acquire_owned().await.ok()?;
                    let bg_guard = state.novel.memory_gate.acquire_background().await;
                    Some((permit, bg_guard))
                }, if has_remaining => {
                    let Some((permit, bg_guard)) = slot_res else {
                        break;
                    };
                    let Some(row) = remaining.pop_front() else {
                        drop(bg_guard);
                        drop(permit);
                        continue;
                    };
                    {
                        let mut st = state.novel.test_all_state.lock().unwrap();
                        st.current_source_name = Some(row.name.clone());
                    }
                    let st = state.clone();
                    let kw = keyword_override.clone();
                    join_set.spawn(async move {
                        let _permit = permit;
                        let _bg_guard = bg_guard;
                        let req_ctx = komga_legado::RequestContext {
                            priority: komga_legado::RequestPriority::Background,
                            budget: None,
                        };
                        let res = komga_legado::with_request_context(
                            req_ctx,
                            run_source_test_internal(&st, &row, kw.as_deref()),
                        )
                        .await;
                        let ok = res["status"].as_str() == Some("ok");
                        (row.name, ok)
                    });
                }
            }
        }

        let final_snapshot = {
            let mut st = state.novel.test_all_state.lock().unwrap();
            st.running = false;
            st.current_source_name = None;
            st.clone()
        };
        state
            .events
            .publish(Event::novel_source_test_progress(json!(final_snapshot)));
    });
    0
}

pub(crate) async fn test_all_sources(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    body: Option<Json<TestSourceBody>>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM novel_source WHERE enabled = 1")
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let kw = body.and_then(|b| b.0.keyword);
    spawn_batch_test(state.clone(), None, kw);
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "started": true, "total": count })),
    ))
}

pub(crate) async fn test_all_status(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let snapshot = state.novel.test_all_state.lock().unwrap().clone();
    Ok(Json(json!(snapshot)))
}

pub(crate) async fn get_login_ui(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let row = load_source_by_id(&state, &id).await?;
    let source = row.parse_book_source()?;
    let fields: Value = source
        .login_ui
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!([]));
    Ok(Json(json!({
        "sourceId": row.id,
        "name": row.name,
        "loginUrl": source.login_url,
        "fields": fields,
    })))
}

pub(crate) async fn login_source(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let row = load_source_by_id(&state, &id).await?;
    let source = row.parse_book_source()?;

    let mut form = HashMap::new();
    let map = payload
        .get("values")
        .and_then(Value::as_object)
        .or_else(|| payload.as_object())
        .ok_or_else(|| bad_request("登录表单格式无效"))?;
    for (k, v) in map {
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        form.insert(k.clone(), s);
    }

    let result = state
        .novel
        .engine
        .login(&source, &form)
        .await
        .map_err(|e| bad_request(format!("登录失败: {e}")))?;

    state.novel.cookies.flush().await.map_err(|e| {
        ApiError(komga_core::AppError::Internal(format!(
            "保存 Cookie 失败: {e}"
        )))
    })?;

    let info_enc = match result.login_info_json.as_deref() {
        Some(text) => Some(
            state
                .novel
                .crypto
                .encrypt(text.as_bytes())
                .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?,
        ),
        None => None,
    };
    let header_enc = match result.login_header_json.as_deref() {
        Some(text) => Some(
            state
                .novel
                .crypto
                .encrypt(text.as_bytes())
                .map_err(|e| ApiError(komga_core::AppError::Internal(e.to_string())))?,
        ),
        None => None,
    };

    sqlx::query(
        "INSERT INTO novel_source_secret (source_url, login_info_enc, login_header_enc, logged_in, updated_at)
         VALUES (?, ?, ?, 1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         ON CONFLICT(source_url) DO UPDATE SET
           login_info_enc = excluded.login_info_enc,
           login_header_enc = excluded.login_header_enc,
           logged_in = 1,
           updated_at = excluded.updated_at",
    )
    .bind(&row.source_url)
    .bind(&info_enc)
    .bind(&header_enc)
    .execute(&state.pools.writer)
    .await
    .map_err(db_error)?;

    tracing::info!(domain = %url_domain(&row.source_url), "novel source login succeeded");

    Ok(Json(json!({
        "loggedIn": true,
        "message": result.message,
    })))
}

pub(crate) async fn login_status(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let row = load_source_by_id(&state, &id).await?;
    let has_cookies = state.novel.cookies.has_cookies(&row.source_url);
    Ok(Json(json!({
        "sourceId": row.id,
        "needsLogin": row.needs_login,
        "loggedIn": row.logged_in,
        "hasCookies": has_cookies,
    })))
}

pub(crate) async fn logout_source(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !user.is_admin() {
        return Err(forbidden());
    }
    let row = load_source_by_id(&state, &id).await?;
    state.novel.engine.clear_login_state(&row.source_url);
    let _ = state.novel.cookies.flush().await;
    sqlx::query("DELETE FROM novel_source_secret WHERE source_url = ?")
        .bind(&row.source_url)
        .execute(&state.pools.writer)
        .await
        .map_err(db_error)?;
    Ok(Json(json!({ "loggedIn": false })))
}
