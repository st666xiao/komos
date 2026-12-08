use crate::{import_value, LegadoError};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct CorpusOptions {
    pub since_ms: Option<i64>,
}

impl Default for CorpusOptions {
    fn default() -> Self {
        Self {
            since_ms: Some(1_735_689_600_000),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NameCount {
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureReason {
    pub url: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleFailureSample {
    pub url: String,
    pub field: String,
    pub kind: String,
    pub rule: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CorpusReport {
    pub files_scanned: usize,
    pub files_with_sources: usize,
    pub raw_objects: usize,
    pub unique_sources: usize,
    pub filtered_sources: usize,
    pub import_failures: usize,
    pub import_failure_reasons: Vec<FailureReason>,
    pub rule_compile_failures_by_kind: BTreeMap<String, usize>,
    pub rule_compile_failure_samples: Vec<RuleFailureSample>,
    pub unknown_fields_top: Vec<NameCount>,
    pub missing_java_apis: Vec<NameCount>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceCheckCategory {
    Ready,
    Limited,
    Invalid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStaticCheck {
    pub category: SourceCheckCategory,
    pub source_url: Option<String>,
    pub name: Option<String>,
    pub group: Option<String>,
    pub last_update_time: i64,
    pub needs_js: bool,
    pub needs_login: bool,
    pub needs_browser: bool,
    pub missing_java_apis: Vec<String>,
    pub rule_compile_failures: Vec<RuleFailureSample>,
    pub unknown_fields: Vec<String>,
    pub import_error: Option<String>,
}

pub fn inspect_source_value(
    index: usize,
    value: &Value,
) -> (SourceStaticCheck, Option<crate::BookSource>) {
    let source_url = value
        .get("bookSourceUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let name = value
        .get("bookSourceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let group = value
        .get("bookSourceGroup")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let last_update_time = value
        .get("lastUpdateTime")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))
        .unwrap_or_default();

    let Some(obj) = value.as_object() else {
        return (
            SourceStaticCheck {
                category: SourceCheckCategory::Invalid,
                source_url,
                name,
                group,
                last_update_time,
                needs_js: false,
                needs_login: false,
                needs_browser: false,
                missing_java_apis: Vec::new(),
                rule_compile_failures: Vec::new(),
                unknown_fields: Vec::new(),
                import_error: Some("书源条目必须是 JSON 对象".into()),
            },
            None,
        );
    };

    let mut unknown_fields = Vec::new();
    let imported = match import_value(index, value.clone()) {
        Ok(src) => {
            for k in src.extra.keys() {
                unknown_fields.push(k.clone());
            }
            let groups = [
                src.rule_search.as_ref().map(|r| &r.extra),
                src.rule_explore.as_ref().map(|r| &r.extra),
                src.rule_book_info.as_ref().map(|r| &r.extra),
                src.rule_toc.as_ref().map(|r| &r.extra),
                src.rule_content.as_ref().map(|r| &r.extra),
                src.rule_review.as_ref().map(|r| &r.extra),
            ];
            for (gname, fields) in RULE_GROUPS.iter().zip(groups) {
                if let Some(map) = fields {
                    for field in map.keys() {
                        unknown_fields.push(format!("{gname}.{field}"));
                    }
                }
            }
            Some(src)
        }
        Err(err) => {
            return (
                SourceStaticCheck {
                    category: SourceCheckCategory::Invalid,
                    source_url: err.url.or(source_url),
                    name,
                    group,
                    last_update_time,
                    needs_js: false,
                    needs_login: false,
                    needs_browser: false,
                    missing_java_apis: Vec::new(),
                    rule_compile_failures: Vec::new(),
                    unknown_fields,
                    import_error: Some(err.message),
                },
                None,
            );
        }
    };

    let known_java: BTreeSet<_> = crate::parser::js::java_members().collect();
    let mut missing = BTreeSet::new();
    scan_java(value, &known_java, &mut missing);
    let missing_java_apis: Vec<String> = missing.into_iter().collect();

    let url_for_report = imported
        .as_ref()
        .map(|s| s.book_source_url.as_str())
        .or(source_url.as_deref())
        .unwrap_or("");
    let mut tmp_report = CorpusReport::default();
    for &field in SOURCE_RULES {
        if let Some(raw) = obj
            .get(field)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
        {
            record_rule(&mut tmp_report, url_for_report, field, raw, false);
        }
    }
    for &gname in RULE_GROUPS {
        if let Some(gval) = obj.get(gname) {
            let decoded = gval
                .as_str()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
            let group_val = decoded.as_ref().unwrap_or(gval);
            let regex_list_mode = group_uses_regex_list(gname, group_val);
            scan_rules(
                group_val,
                gname,
                url_for_report,
                regex_list_mode,
                &mut tmp_report,
            );
        }
    }

    let mut needs_js = false;
    let mut needs_browser = false;
    let mut needs_login = false;
    if let Some(src) = imported.as_ref() {
        if src
            .login_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || src
                .login_ui
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            needs_login = true;
        }
        if src.js_lib.as_deref().is_some_and(|s| !s.trim().is_empty())
            || src
                .login_check_js
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || src
                .cover_decode_js
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || src.rule_toc.as_ref().is_some_and(|r| {
                r.pre_update_js
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                    || r.format_js.as_deref().is_some_and(|s| !s.trim().is_empty())
            })
            || src
                .rule_content
                .as_ref()
                .is_some_and(|r| r.web_js.as_deref().is_some_and(|s| !s.trim().is_empty()))
        {
            needs_js = true;
        }
        if src
            .rule_content
            .as_ref()
            .is_some_and(|r| r.web_js.as_deref().is_some_and(|s| !s.trim().is_empty()))
        {
            needs_browser = true;
        }
    }
    scan_needs_flags(value, &mut needs_js, &mut needs_browser);

    let rule_compile_failures = tmp_report.rule_compile_failure_samples;
    let category = if needs_login
        || needs_browser
        || !missing_java_apis.is_empty()
        || !rule_compile_failures.is_empty()
    {
        SourceCheckCategory::Limited
    } else {
        SourceCheckCategory::Ready
    };

    (
        SourceStaticCheck {
            category,
            source_url: imported
                .as_ref()
                .map(|s| s.book_source_url.clone())
                .or(source_url),
            name: imported
                .as_ref()
                .map(|s| s.book_source_name.clone())
                .filter(|s| !s.is_empty())
                .or(name),
            group: imported
                .as_ref()
                .and_then(|s| s.book_source_group.clone())
                .filter(|s| !s.is_empty())
                .or(group),
            last_update_time,
            needs_js,
            needs_login,
            needs_browser,
            missing_java_apis,
            rule_compile_failures,
            unknown_fields,
            import_error: None,
        },
        imported,
    )
}

fn scan_needs_flags(value: &Value, needs_js: &mut bool, needs_browser: &mut bool) {
    match value {
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            if lower.contains("@js:") || lower.contains("<js>") || text.contains("{{") {
                *needs_js = true;
            }
            if lower.contains("java.webview(")
                || lower.contains("java.startbrowser(")
                || lower.contains("java.startbrowserawait(")
                || lower.contains("\"webview\":true")
                || lower.contains("\"webview\": true")
                || lower.contains("'webview':true")
                || lower.contains("'webview': true")
            {
                *needs_browser = true;
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_needs_flags(item, needs_js, needs_browser);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if k == "webView" && v.as_bool() == Some(true) {
                    *needs_browser = true;
                }
                scan_needs_flags(v, needs_js, needs_browser);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    JsLib,
    Js,
    Regex,
    ReplaceRegex,
    UrlTemplate,
    PlainText,
    ListRule,
    ItemField,
    SelectorRule,
}

const RULE_GROUPS: &[&str] = &[
    "ruleSearch",
    "ruleExplore",
    "ruleBookInfo",
    "ruleToc",
    "ruleContent",
    "ruleReview",
];
const SOURCE_RULES: &[&str] = &[
    "searchUrl",
    "exploreUrl",
    "loginUrl",
    "header",
    "jsLib",
    "loginCheckJs",
    "coverDecodeJs",
    "bookUrlPattern",
    "exploreScreen",
];
const CUTOFF_2100: i64 = 4_102_444_800_000;
const MAX_RULE_SAMPLE_LEN: usize = 200;
const MAX_SAMPLES_PER_KIND: usize = 30;

pub fn parse_since_date(date_str: &str) -> Result<i64, LegadoError> {
    chrono::NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|date| date.and_utc().timestamp_millis())
        .ok_or_else(|| LegadoError::InvalidArgument("日期格式应为 YYYY-MM-DD".into()))
}

pub fn check_corpus_dir(dir: &Path, opts: &CorpusOptions) -> Result<CorpusReport, LegadoError> {
    let mut report = CorpusReport::default();
    let mut files = Vec::new();
    source_files(dir, &mut files).map_err(|err| LegadoError::Internal(err.into()))?;
    files.sort();
    let mut sources = BTreeMap::new();
    for path in files {
        report.files_scanned += 1;
        let bytes = std::fs::read(path).map_err(|err| LegadoError::Internal(err.into()))?;
        let text = String::from_utf8_lossy(&bytes);
        let Ok(value) = serde_json::from_str(text.trim_start_matches('\u{feff}')) else {
            continue;
        };
        let before = report.raw_objects;
        collect_sources(value, &mut sources, &mut report.raw_objects);
        report.files_with_sources += usize::from(report.raw_objects > before);
    }

    report.unique_sources = sources.len();
    let mut missing = BTreeMap::new();
    let mut unknown = BTreeMap::new();
    let known_java: BTreeSet<_> = crate::parser::js::java_members().collect();
    for (index, (url, (updated, source))) in sources
        .into_iter()
        .filter(|(_, (time, _))| {
            opts.since_ms
                .is_none_or(|since| (since..CUTOFF_2100).contains(time))
        })
        .enumerate()
    {
        report.filtered_sources += 1;
        match import_value(index, Value::Object(source.clone())) {
            Ok(imported) => {
                for name in imported.extra.keys() {
                    *unknown.entry(name.clone()).or_default() += 1;
                }
                let groups = [
                    imported.rule_search.map(|r| r.extra),
                    imported.rule_explore.map(|r| r.extra),
                    imported.rule_book_info.map(|r| r.extra),
                    imported.rule_toc.map(|r| r.extra),
                    imported.rule_content.map(|r| r.extra),
                    imported.rule_review.map(|r| r.extra),
                ];
                for (name, fields) in RULE_GROUPS.iter().zip(groups) {
                    for field in fields.iter().flat_map(Map::keys) {
                        *unknown.entry(format!("{name}.{field}")).or_default() += 1;
                    }
                }
            }
            Err(err) => {
                report.import_failures += 1;
                if report.import_failure_reasons.len() < 20 {
                    report.import_failure_reasons.push(FailureReason {
                        url: err.url,
                        reason: err.message,
                    });
                }
            }
        }
        let mut used = BTreeSet::new();
        scan_java(&Value::Object(source.clone()), &known_java, &mut used);
        for name in used {
            *missing.entry(name).or_default() += 1;
        }
        for (&field, value) in SOURCE_RULES
            .iter()
            .filter_map(|field| source.get(*field).map(|value| (field, value)))
        {
            if let Some(raw) = value.as_str().filter(|value| !value.trim().is_empty()) {
                record_rule(&mut report, &url, field, raw, false);
            }
        }
        for &group in RULE_GROUPS {
            if let Some(value) = source.get(group) {
                let decoded = value
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
                let group_val = decoded.as_ref().unwrap_or(value);
                let regex_list_mode = group_uses_regex_list(group, group_val);
                scan_rules(group_val, group, &url, regex_list_mode, &mut report);
            }
        }
        let _ = updated;
    }
    report.unknown_fields_top = ranked(unknown);
    report.unknown_fields_top.truncate(20);
    report.missing_java_apis = ranked(missing);
    Ok(report)
}

fn group_uses_regex_list(group: &str, value: &Value) -> bool {
    let list_key = match group {
        "ruleSearch" | "ruleExplore" => "bookList",
        "ruleToc" => "chapterList",
        _ => return false,
    };
    let Some(raw) = value
        .as_object()
        .and_then(|map| map.get(list_key))
        .and_then(Value::as_str)
    else {
        return false;
    };
    let trimmed = raw.trim().trim_start_matches(['+', '-']).trim();
    trimmed.starts_with(':') || trimmed.starts_with("@regex:") || trimmed.starts_with("@Regex:")
}

fn classify_field(field: &str, raw: &str) -> FieldKind {
    let Some((group, leaf)) = field.split_once('.') else {
        return match field {
            "jsLib" => FieldKind::JsLib,
            "loginCheckJs" | "coverDecodeJs" => FieldKind::Js,
            "bookUrlPattern" => FieldKind::Regex,
            "searchUrl" | "exploreUrl" | "loginUrl" | "header" => FieldKind::UrlTemplate,
            _ => FieldKind::PlainText,
        };
    };
    match (group, leaf) {
        ("ruleSearch" | "ruleExplore", "checkKeyWord") => FieldKind::PlainText,
        ("ruleSearch" | "ruleExplore", "bookList") => FieldKind::ListRule,
        (
            "ruleSearch" | "ruleExplore",
            "name" | "author" | "intro" | "kind" | "lastChapter" | "updateTime" | "bookUrl"
            | "coverUrl" | "wordCount",
        ) => FieldKind::ItemField,
        ("ruleBookInfo", "canReName") => FieldKind::PlainText,
        (
            "ruleBookInfo",
            "init" | "name" | "author" | "intro" | "kind" | "lastChapter" | "updateTime"
            | "coverUrl" | "wordCount" | "tocUrl" | "downloadUrls",
        ) => FieldKind::SelectorRule,
        ("ruleToc", "preUpdateJs" | "formatJs") => FieldKind::Js,
        ("ruleToc", "chapterList") => FieldKind::ListRule,
        (
            "ruleToc",
            "init" | "chapterName" | "chapterUrl" | "isVolume" | "isVip" | "isPay" | "updateTime"
            | "nextTocUrl",
        ) => FieldKind::ItemField,
        ("ruleContent", "webJs" | "imageDecode") => FieldKind::Js,
        ("ruleContent", "payAction") => {
            if raw.starts_with("http://")
                || raw.starts_with("https://")
                || (raw.contains("{{") && !raw.contains("@js:") && !raw.contains("<js>"))
            {
                FieldKind::UrlTemplate
            } else {
                FieldKind::Js
            }
        }
        ("ruleContent", "sourceRegex") => FieldKind::Regex,
        ("ruleContent", "replaceRegex") => FieldKind::ReplaceRegex,
        ("ruleContent", "imageStyle") => FieldKind::PlainText,
        ("ruleContent", "content" | "title" | "nextContentUrl") => FieldKind::SelectorRule,
        (
            "ruleReview",
            "reviewUrl" | "reviewQuoteUrl" | "voteUpUrl" | "voteDownUrl" | "postReviewUrl"
            | "postQuoteUrl" | "deleteUrl",
        ) => FieldKind::UrlTemplate,
        ("ruleReview", "avatarRule" | "contentRule" | "postTimeRule") => FieldKind::SelectorRule,
        _ => FieldKind::PlainText,
    }
}

fn scan_rules(
    value: &Value,
    path: &str,
    url: &str,
    regex_list_mode: bool,
    report: &mut CorpusReport,
) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                scan_rules(
                    value,
                    &format!("{path}.{name}"),
                    url,
                    regex_list_mode,
                    report,
                );
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_rules(item, path, url, regex_list_mode, report);
            }
        }
        Value::String(rule) if !rule.trim().is_empty() => {
            record_rule(report, url, path, rule, regex_list_mode);
        }
        _ => {}
    }
}

fn record_rule(
    report: &mut CorpusReport,
    url: &str,
    field: &str,
    raw: &str,
    regex_list_mode: bool,
) {
    use crate::parser::{
        js,
        rule_engine::{
            precompile_regex_template_rule, precompile_rule, precompile_url_template_rule,
        },
    };
    let raw = raw.trim();
    let compile_js = |script: &str| {
        let trimmed = script.trim();
        if trimmed.is_empty() {
            return None;
        }
        js::check_syntax(trimmed)
            .err()
            .map(|err| ("js", err.to_string()))
    };
    let compile_regex = |regex| {
        crate::util::regex::compile_legado(regex)
            .err()
            .map(|err| ("regex", err))
    };
    let errors = match classify_field(field, raw) {
        FieldKind::PlainText => Vec::new(),
        FieldKind::JsLib => {
            if let Ok(Value::Object(entries)) = serde_json::from_str(raw) {
                entries
                    .values()
                    .filter_map(Value::as_str)
                    .filter(|value| !value.starts_with("http"))
                    .filter_map(compile_js)
                    .collect()
            } else {
                compile_js(raw).into_iter().collect()
            }
        }
        FieldKind::Js => compile_js(crate::service::book_service::js_body(raw))
            .into_iter()
            .collect(),
        FieldKind::Regex => compile_regex(raw).into_iter().collect(),
        FieldKind::ReplaceRegex => {
            if raw.starts_with("@js:") || raw.starts_with("<js>") || raw.starts_with("js:") {
                precompile_rule(raw)
            } else if raw.contains("##") {
                precompile_regex_template_rule(raw)
            } else {
                compile_regex(raw).into_iter().collect()
            }
        }
        FieldKind::UrlTemplate => {
            if field == "exploreUrl" && raw.starts_with('[') {
                if let Ok(kinds) =
                    serde_json::from_str::<Vec<crate::model::book_source::ExploreKind>>(raw)
                {
                    kinds
                        .into_iter()
                        .filter_map(|k| k.url)
                        .flat_map(|u| precompile_url_template_rule(&u))
                        .collect()
                } else {
                    precompile_url_template_rule(raw)
                }
            } else {
                precompile_url_template_rule(raw)
            }
        }
        FieldKind::ItemField if regex_list_mode => precompile_regex_template_rule(raw),
        FieldKind::ListRule | FieldKind::ItemField | FieldKind::SelectorRule => {
            precompile_rule(raw)
        }
    };
    let mut seen = BTreeSet::new();
    for (kind, reason) in errors {
        if !seen.insert(kind) {
            continue;
        }
        *report
            .rule_compile_failures_by_kind
            .entry(kind.into())
            .or_default() += 1;
        let kind_samples = report
            .rule_compile_failure_samples
            .iter()
            .filter(|s| s.kind == kind)
            .count();
        if kind_samples < MAX_SAMPLES_PER_KIND {
            report.rule_compile_failure_samples.push(RuleFailureSample {
                url: url.into(),
                field: field.into(),
                kind: kind.into(),
                rule: truncate_rule(raw, MAX_RULE_SAMPLE_LEN),
                reason,
            });
        }
    }
}

fn truncate_rule(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_string();
    }
    let prefix: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn source_files(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && entry.file_name() != ".git" {
            source_files(&entry.path(), files)?;
        } else if kind.is_file()
            && entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("txt")
                })
        {
            files.push(entry.path());
        }
    }
    Ok(())
}

fn collect_sources(
    value: Value,
    out: &mut BTreeMap<String, (i64, Map<String, Value>)>,
    count: &mut usize,
) {
    match value {
        Value::Object(object) if object.contains_key("bookSourceUrl") => {
            *count += 1;
            let Some(url) = object
                .get("bookSourceUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|url| !url.is_empty())
            else {
                return;
            };
            let updated = object
                .get("lastUpdateTime")
                .and_then(|value| {
                    value
                        .as_i64()
                        .or_else(|| value.as_str()?.trim().parse().ok())
                })
                .unwrap_or_default();
            if out.get(url).is_none_or(|(current, _)| updated >= *current) {
                out.insert(url.into(), (updated, object));
            }
        }
        Value::Object(object) => {
            for value in object.into_values() {
                collect_sources(value, out, count);
            }
        }
        Value::Array(items) => {
            for value in items {
                collect_sources(value, out, count);
            }
        }
        _ => {}
    }
}

fn scan_java(value: &Value, known: &BTreeSet<&str>, found: &mut BTreeSet<String>) {
    static JAVA: OnceLock<regex::Regex> = OnceLock::new();
    match value {
        Value::String(text) => {
            let pattern =
                JAVA.get_or_init(|| regex::Regex::new(r"\bjava\.([A-Za-z_$][\w$]*)\s*\(").unwrap());
            found.extend(
                pattern
                    .captures_iter(text)
                    .filter(|call| !known.contains(&call[1]))
                    .map(|call| call[1].to_owned()),
            );
        }
        Value::Array(items) => {
            for value in items {
                scan_java(value, known, found);
            }
        }
        Value::Object(object) => {
            for value in object.values() {
                scan_java(value, known, found);
            }
        }
        _ => {}
    }
}

fn ranked(map: BTreeMap<String, usize>) -> Vec<NameCount> {
    let mut list: Vec<_> = map
        .into_iter()
        .map(|(name, count)| NameCount { name, count })
        .collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    list
}
