use crate::novel::security::url_domain;
use komga_legado::BookChapter;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TocVerdict {
    Ok,
    Warn,
    Mismatch,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TocCheckFailure {
    Fetch,
    Empty,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TocCheck {
    pub(crate) verdict: TocVerdict,
    pub(crate) current_chapters: usize,
    pub(crate) candidate_chapters: usize,
    pub(crate) current_chapter_found: bool,
    pub(crate) title_overlap: Option<f64>,
    pub(crate) reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) failure: Option<TocCheckFailure>,
    #[serde(skip)]
    pub(crate) only_numbers_fake: bool,
}

pub(crate) fn normalize_chapter_title(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '：' | ':' | '、' | '，' | ',' | '.' | '．'))
        .collect::<String>()
        .to_lowercase()
}

fn is_chapter_numeral(c: char) -> bool {
    c.is_ascii_digit()
        || ('０'..='９').contains(&c)
        || matches!(
            c,
            '零' | '〇'
                | '一'
                | '二'
                | '三'
                | '四'
                | '五'
                | '六'
                | '七'
                | '八'
                | '九'
                | '十'
                | '百'
                | '千'
                | '万'
                | '两'
                | '兩'
                | '壹'
                | '贰'
                | '叁'
                | '肆'
                | '伍'
                | '陆'
                | '柒'
                | '捌'
                | '玖'
                | '拾'
                | '佰'
                | '仟'
        )
}

fn is_chapter_unit(c: char) -> bool {
    matches!(
        c,
        '章' | '节' | '節' | '回' | '卷' | '集' | '话' | '話' | '篇'
    )
}

fn is_leading_sep(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '.' | '．'
                | '、'
                | ':'
                | '：'
                | ','
                | '，'
                | '-'
                | '—'
                | '_'
                | '·'
                | ')'
                | '）'
                | ']'
                | '】'
        )
}

fn strip_leading_di_prefix(s: &str) -> Option<&str> {
    let rest = s.strip_prefix('第')?;
    let mut iter = rest.char_indices();
    let mut num_end = 0;
    for (idx, ch) in iter.by_ref() {
        if is_chapter_numeral(ch) {
            num_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    let after_num = &rest[num_end..];
    let unit = after_num.chars().next()?;
    if !is_chapter_unit(unit) {
        return None;
    }
    Some(&after_num[unit.len_utf8()..])
}

fn strip_leading_digits_and_sep(raw: &str) -> Option<&str> {
    let trimmed = raw.trim_start();
    let mut digit_end = 0;
    for (idx, ch) in trimmed.char_indices() {
        if ch.is_ascii_digit() || ('０'..='９').contains(&ch) {
            digit_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if digit_end == 0 {
        return None;
    }
    let after_digits = &trimmed[digit_end..];
    if after_digits.is_empty() {
        return Some("");
    }
    let first_sep = after_digits.chars().next()?;
    if !is_leading_sep(first_sep) {
        return None;
    }
    Some(after_digits.trim_start_matches(is_leading_sep))
}

const CORE_LEADING_SEPS: &[char] = &['-', '—', '_', '·', ')', '）', ']', '】'];

fn is_chapter_marker_unit(c: char) -> bool {
    matches!(c, '章' | '节' | '節' | '回' | '话' | '話' | '集')
}

fn is_pure_chapter_marker_unit(c: char) -> bool {
    matches!(c, '章' | '节' | '節' | '回' | '话' | '話')
}

fn is_volume_marker_unit(c: char) -> bool {
    matches!(c, '卷' | '部' | '篇' | '集')
}

fn is_prefix_sep(c: char) -> bool {
    is_leading_sep(c) || matches!(c, '(' | '（' | '[' | '【' | '/' | '|' | '｜')
}

/// Match `第 + optional whitespace + numerals + optional whitespace + unit` at the start of `s`.
fn match_di_marker(s: &str, unit_pred: fn(char) -> bool) -> Option<(usize, char)> {
    let mut rest = s.strip_prefix('第')?;
    let mut consumed = '第'.len_utf8();

    let ws1 = rest.len() - rest.trim_start().len();
    rest = &rest[ws1..];
    consumed += ws1;

    let mut num_end = 0;
    for (idx, ch) in rest.char_indices() {
        if is_chapter_numeral(ch) {
            num_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    rest = &rest[num_end..];
    consumed += num_end;

    let ws2 = rest.len() - rest.trim_start().len();
    rest = &rest[ws2..];
    consumed += ws2;

    let unit = rest.chars().next()?;
    if !unit_pred(unit) {
        return None;
    }
    Some((consumed + unit.len_utf8(), unit))
}

/// Match `卷 + optional whitespace + numerals` at the start of `s`.
fn match_juan_marker(s: &str) -> Option<usize> {
    let mut rest = s.strip_prefix('卷')?;
    let mut consumed = '卷'.len_utf8();

    let ws = rest.len() - rest.trim_start().len();
    rest = &rest[ws..];
    consumed += ws;

    let mut num_end = 0;
    for (idx, ch) in rest.char_indices() {
        if is_chapter_numeral(ch) {
            num_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    Some(consumed + num_end)
}

fn starts_with_volume_marker(s: &str) -> bool {
    match_di_marker(s, is_volume_marker_unit).is_some() || match_juan_marker(s).is_some()
}

fn contains_pure_chapter_marker(s: &str) -> bool {
    for (pos, ch) in s.char_indices() {
        if ch == '第' && match_di_marker(&s[pos..], is_pure_chapter_marker_unit).is_some() {
            return true;
        }
    }
    false
}

fn strip_zhengwen_token(s: &str) -> Option<&str> {
    for token in ["作品正文", "正文卷", "正文"] {
        if let Some(after) = s.strip_prefix(token) {
            let boundary_ok = after.is_empty()
                || after.chars().next().is_some_and(is_prefix_sep)
                || (token != "正文卷" && starts_with_volume_marker(after));
            if boundary_ok {
                return Some(after);
            }
        }
    }
    None
}

fn is_valid_chapter_prefix(prefix: &str) -> bool {
    let mut s = prefix.trim_start_matches(is_prefix_sep);
    if s.is_empty() {
        return true;
    }
    while let Some(after) = strip_zhengwen_token(s) {
        s = after.trim_start_matches(is_prefix_sep);
        if s.is_empty() {
            return true;
        }
    }
    starts_with_volume_marker(s) && !contains_pure_chapter_marker(s)
}

fn strip_consecutive_di_prefixes(raw_after: &str) -> String {
    let mut norm = normalize_chapter_title(raw_after);
    loop {
        let stripped = norm.trim_start_matches(CORE_LEADING_SEPS);
        if let Some(after_di) = strip_leading_di_prefix(stripped) {
            norm = after_di.to_string();
        } else {
            norm = stripped.to_string();
            break;
        }
    }
    norm.trim_start_matches(CORE_LEADING_SEPS).to_string()
}

/// Drop the promo badge that rules reading the whole link text append to the title.
fn strip_promo_badge(title: &str) -> &str {
    const BADGE: &str = "app限免";
    let trimmed = title.trim();
    if let Some(start) = trimmed.len().checked_sub(BADGE.len())
        && let Some(tail) = trimmed.get(start..)
        && tail.eq_ignore_ascii_case(BADGE)
    {
        return trimmed[..start].trim_end();
    }
    trimmed
}

/// The un-normalized text after the chapter marker, and whether a marker was found.
fn split_chapter_marker(title: &str) -> (&str, bool) {
    let trimmed = strip_promo_badge(title);
    let raw = strip_leading_digits_and_sep(trimmed).unwrap_or(trimmed);
    let mut fallback_leading_ji: Option<&str> = None;
    for (pos, ch) in raw.char_indices() {
        if ch != '第' {
            continue;
        }
        let Some((len, unit)) = match_di_marker(&raw[pos..], is_chapter_marker_unit) else {
            continue;
        };
        let prefix = &raw[..pos];
        if !is_valid_chapter_prefix(prefix) {
            continue;
        }
        let after = &raw[pos + len..];
        if pos == 0 && unit == '集' {
            fallback_leading_ji = Some(after);
            continue;
        }
        return (after, true);
    }
    if let Some(after) = fallback_leading_ji {
        return (after, true);
    }

    (raw, false)
}

pub(crate) fn chapter_name_core(title: &str) -> String {
    strip_consecutive_di_prefixes(split_chapter_marker(title).0)
}

/// For `第N章 <token> <rest>`, returns `(token, rest)`.
fn split_first_token(title: &str) -> Option<(&str, &str)> {
    let (after, true) = split_chapter_marker(title) else {
        return None;
    };
    let (token, rest) = after.trim().split_once(char::is_whitespace)?;
    let long_enough = token.chars().filter(|c| c.is_alphanumeric()).count() >= 2;
    long_enough.then_some((token, rest.trim()))
}

/// Some sources write the bare volume name after the chapter number
/// (`第1273章 <volume> <title>`). A volume name is only recognized when many
/// chapters in one mostly contiguous run share it as their first token.
fn repeated_volume_names(titles: &[String]) -> HashSet<&str> {
    const MIN_CHAPTERS: usize = 20;
    let mut runs: HashMap<&str, (usize, usize, usize)> = HashMap::new();
    for (i, title) in titles.iter().enumerate() {
        if let Some((token, _)) = split_first_token(title) {
            let run = runs.entry(token).or_insert((0, i, i));
            run.0 += 1;
            run.2 = i;
        }
    }
    runs.into_iter()
        .filter(|(_, (count, first, last))| {
            *count >= MIN_CHAPTERS && last - first < count.saturating_mul(2)
        })
        .map(|(token, _)| token)
        .collect()
}

/// The chapter name with a recognized volume name removed. Rejects leftovers that
/// are only a part marker such as `（三）` or `上`, which would match unrelated books.
fn core_without_volume_name(title: &str, volume_names: &HashSet<&str>) -> Option<String> {
    if volume_names.is_empty() {
        return None;
    }
    let (token, rest) = split_first_token(title)?;
    if !volume_names.contains(token) {
        return None;
    }
    let core = strip_consecutive_di_prefixes(rest);
    let is_part_marker = |c: char| {
        is_chapter_numeral(c)
            || is_chapter_unit(c)
            || matches!(
                c,
                '第' | '上' | '中' | '下' | '之' | '其' | '续' | '終' | '终'
            )
    };
    let letters = core.chars().filter(|c| c.is_alphanumeric()).count();
    let has_name = core
        .chars()
        .any(|c| c.is_alphanumeric() && !is_part_marker(c));
    (letters >= 2 && has_name).then_some(core)
}

fn pick_nearest_index<'a>(
    chapters: &'a [BookChapter],
    old_index: i64,
    mut pred: impl FnMut(&BookChapter) -> bool,
) -> Option<(usize, &'a BookChapter)> {
    let mut best: Option<(u64, usize, &'a BookChapter)> = None;
    for (i, ch) in chapters.iter().enumerate() {
        if ch.is_volume || !pred(ch) {
            continue;
        }
        let dist = (i as i64).abs_diff(old_index);
        if best.is_none_or(|(best_dist, _, _)| dist < best_dist) {
            best = Some((dist, i, ch));
        }
    }
    best.map(|(_, i, ch)| (i, ch))
}

pub(crate) fn find_chapter_in_toc(
    chapters: &[BookChapter],
    old_title: &str,
    old_index: i64,
) -> (i64, String, &'static str, bool) {
    if !old_title.trim().is_empty() {
        let trimmed = old_title.trim();
        if let Some((i, ch)) =
            pick_nearest_index(chapters, old_index, |c| c.title.trim() == trimmed)
        {
            return (i as i64, ch.title.clone(), "title", true);
        }
        let norm = normalize_chapter_title(trimmed);
        if !norm.is_empty()
            && let Some((i, ch)) = pick_nearest_index(chapters, old_index, |c| {
                normalize_chapter_title(&c.title) == norm
            })
        {
            return (i as i64, ch.title.clone(), "title", true);
        }
        let core = chapter_name_core(trimmed);
        if !core.is_empty()
            && let Some((i, ch)) =
                pick_nearest_index(chapters, old_index, |c| chapter_name_core(&c.title) == core)
        {
            return (i as i64, ch.title.clone(), "title", true);
        }
    }

    if chapters.is_empty() {
        return (0, String::new(), "index", false);
    }
    let clamped = (old_index.max(0) as usize).min(chapters.len() - 1);
    (
        clamped as i64,
        chapters[clamped].title.clone(),
        "index",
        false,
    )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_chars).collect();
        format!("{prefix}…")
    }
}

pub(crate) fn check_toc(
    current_titles: &[String],
    current_chapter_title: Option<&str>,
    candidate_titles: &[String],
    current_chapter_found: bool,
) -> TocCheck {
    let cur_total = current_titles.len();
    let cand_total = candidate_titles.len();
    let cur_volumes = repeated_volume_names(current_titles);
    let cur_cores: Vec<(String, Option<String>)> = current_titles
        .iter()
        .map(|t| {
            (
                chapter_name_core(t),
                core_without_volume_name(t, &cur_volumes),
            )
        })
        .filter(|(c, _)| !c.is_empty())
        .collect();

    if cur_total == 0 || cur_cores.len() < 5 {
        return TocCheck {
            verdict: TocVerdict::Unknown,
            current_chapters: cur_total,
            candidate_chapters: cand_total,
            current_chapter_found,
            title_overlap: None,
            reasons: Vec::new(),
            failure: None,
            only_numbers_fake: false,
        };
    }

    if cand_total == 0 {
        return TocCheck {
            verdict: TocVerdict::Mismatch,
            current_chapters: cur_total,
            candidate_chapters: 0,
            current_chapter_found: false,
            title_overlap: Some(0.0),
            reasons: vec!["新源目录为空".to_string()],
            failure: Some(TocCheckFailure::Empty),
            only_numbers_fake: false,
        };
    }

    let sample_limit = 200usize;
    let sampled: Vec<&(String, Option<String>)> = if cur_cores.len() <= sample_limit {
        cur_cores.iter().collect()
    } else {
        let n = cur_cores.len();
        (0..sample_limit)
            .map(|i| &cur_cores[i * (n - 1) / (sample_limit - 1)])
            .collect()
    };

    let cand_volumes = repeated_volume_names(candidate_titles);
    let mut cand_non_empty_count = 0usize;
    let mut cand_core_set = HashSet::with_capacity(cand_total);
    for title in candidate_titles {
        let core = chapter_name_core(title);
        if !core.is_empty() {
            cand_non_empty_count += 1;
            cand_core_set.insert(core);
            if let Some(alt) = core_without_volume_name(title, &cand_volumes) {
                cand_core_set.insert(alt);
            }
        }
    }

    let hits = sampled
        .iter()
        .filter(|(core, alt)| {
            cand_core_set.contains(core) || alt.as_ref().is_some_and(|a| cand_core_set.contains(a))
        })
        .count();
    let raw_overlap = hits as f64 / sampled.len() as f64;
    let title_overlap = Some((raw_overlap * 1000.0).round() / 1000.0);

    let cur_core_ratio = cur_cores.len() as f64 / cur_total as f64;
    let cand_core_ratio = cand_non_empty_count as f64 / cand_total as f64;
    let only_numbers_fake = cand_core_ratio < 0.10 && cur_core_ratio >= 0.50;

    let is_mismatch = (!current_chapter_found && raw_overlap < 0.3) || only_numbers_fake;
    let short_chapters = (cand_total as f64) < (cur_total as f64) * 0.8;
    let is_warn = !is_mismatch && (!current_chapter_found || raw_overlap < 0.6 || short_chapters);

    let verdict = if is_mismatch {
        TocVerdict::Mismatch
    } else if is_warn {
        TocVerdict::Warn
    } else {
        TocVerdict::Ok
    };

    let mut reasons = Vec::new();
    if verdict != TocVerdict::Ok {
        if only_numbers_fake {
            reasons.push("新源目录只有序号".to_string());
        }
        if raw_overlap < 0.3 {
            reasons.push("目录章名对不上".to_string());
        } else if raw_overlap < 0.6 {
            reasons.push("目录章名吻合度低".to_string());
        }
        if !current_chapter_found {
            let label = current_chapter_title
                .map(|t| truncate_chars(t, 20))
                .filter(|t| !t.is_empty());
            match label {
                Some(name) => reasons.push(format!("找不到当前章「{name}」")),
                None => reasons.push("找不到当前章".to_string()),
            }
        }
        if short_chapters {
            let diff = cur_total.saturating_sub(cand_total);
            reasons.push(format!("章数少 {diff} 章"));
        }
    }

    TocCheck {
        verdict,
        current_chapters: cur_total,
        candidate_chapters: cand_total,
        current_chapter_found,
        title_overlap,
        reasons,
        failure: None,
        only_numbers_fake,
    }
}

pub(crate) fn sanitize_fetch_error(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find("http://").or_else(|| rest.find("https://")) {
        // Find earliest scheme occurrence
        let http_pos = rest.find("http://");
        let https_pos = rest.find("https://");
        let start = match (http_pos, https_pos) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => pos,
        };
        out.push_str(&rest[..start]);
        let after_scheme = &rest[start..];
        let end = after_scheme
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>' | '(' | ')' | '[' | ']')
            })
            .unwrap_or(after_scheme.len());
        let url_slice = &after_scheme[..end];
        let domain = url_domain(url_slice);
        if domain.is_empty() {
            out.push_str("<url>");
        } else {
            out.push_str(&domain);
        }
        rest = &after_scheme[end..];
    }
    out.push_str(rest);
    truncate_chars(&out, 80)
}

#[cfg(test)]
mod toc_check_tests {
    use super::{
        TocVerdict, chapter_name_core, check_toc, find_chapter_in_toc, sanitize_fetch_error,
    };
    use komga_legado::BookChapter;

    fn make_titles(prefix: &str, count: usize) -> Vec<String> {
        (1..=count)
            .map(|i| format!("第 {i} 章 {prefix}{i}"))
            .collect()
    }

    #[test]
    fn core_strips_numeral_prefixes_and_rejects_empty_numbers() {
        assert_eq!(
            chapter_name_core("第一节：青云初起破迷雾"),
            "青云初起破迷雾"
        );
        assert_eq!(chapter_name_core("第1节 青云初起破迷雾"), "青云初起破迷雾");
        assert_eq!(chapter_name_core("第十二回 - 灵石暗流"), "灵石暗流");
        assert_eq!(chapter_name_core("12. 青松药庐"), "青松药庐");
        assert_eq!(chapter_name_core("012 青松药庐"), "青松药庐");
        assert_eq!(chapter_name_core("12、青松药庐"), "青松药庐");
        assert_eq!(chapter_name_core("第 12 章"), "");
        assert_eq!(chapter_name_core("第十二章"), "");
        assert_eq!(chapter_name_core("012"), "");
        assert_eq!(chapter_name_core("12."), "");
        assert_eq!(chapter_name_core("12、"), "");
    }

    #[test]
    fn real_source_with_varied_numeral_style_is_ok() {
        let mut current = make_titles("青云初起", 20);
        current[0] = "第一节：青云初起破迷雾".to_string();

        let mut cand = make_titles("青云初起", 20);
        cand[0] = "第1节 青云初起破迷雾".to_string();

        let chapters: Vec<BookChapter> = cand
            .iter()
            .enumerate()
            .map(|(i, t)| BookChapter {
                title: t.clone(),
                url: format!("/c/{i}"),
                ..Default::default()
            })
            .collect();
        let (idx, matched_title, matched_by, found) =
            find_chapter_in_toc(&chapters, "第一节：青云初起破迷雾", 0);
        assert_eq!(idx, 0);
        assert_eq!(matched_title, "第1节 青云初起破迷雾");
        assert_eq!(matched_by, "title");
        assert!(found);

        let res = check_toc(&current, Some("第一节：青云初起破迷雾"), &cand, found);
        assert_eq!(res.verdict, TocVerdict::Ok);
        assert!(res.current_chapter_found);
        assert_eq!(res.title_overlap, Some(1.0));
        assert!(res.reasons.is_empty());
    }

    #[test]
    fn fake_source_only_chapter_numbers_is_mismatch() {
        let current = make_titles("青云初起", 30);
        let cand: Vec<String> = (1..=30).map(|i| format!("第 {i} 章")).collect();

        let res = check_toc(&current, Some("第 5 章 青云初起5"), &cand, false);
        assert_eq!(res.verdict, TocVerdict::Mismatch);
        assert!(res.reasons.iter().any(|r| r.contains("只有序号")));
    }

    #[test]
    fn candidate_short_30_percent_is_warn() {
        let current = make_titles("青云初起", 100);
        let cand = make_titles("青云初起", 70);

        let res = check_toc(&current, Some("第 5 章 青云初起5"), &cand, true);
        assert_eq!(res.verdict, TocVerdict::Warn);
        assert!(res.reasons.iter().any(|r| r == "章数少 30 章"));
    }

    #[test]
    fn empty_or_too_short_current_toc_is_unknown() {
        let cand = make_titles("青云初起", 20);
        let empty_res = check_toc(&[], None, &cand, false);
        assert_eq!(empty_res.verdict, TocVerdict::Unknown);
        assert_eq!(empty_res.title_overlap, None);

        let few_res = check_toc(
            &make_titles("青云初起", 4),
            Some("第 1 章 青云初起1"),
            &cand,
            true,
        );
        assert_eq!(few_res.verdict, TocVerdict::Unknown);
        assert_eq!(few_res.title_overlap, None);
    }

    #[test]
    fn simulated_baidu_image_fake_source_is_mismatch() {
        // 模拟「百度图片（优）」：书名/作者与搜索词相同，目录只有序号或完全无关图片页标题
        let current = make_titles("山谷药庐", 50);
        let baidu_num_toc: Vec<String> = (1..=50).map(|i| format!("第{i}章")).collect();
        let res1 = check_toc(&current, Some("第 10 章 山谷药庐10"), &baidu_num_toc, false);
        assert_eq!(res1.verdict, TocVerdict::Mismatch);

        let baidu_unrelated_toc: Vec<String> =
            (1..=50).map(|i| format!("高清壁纸图集{i}")).collect();
        let res2 = check_toc(
            &current,
            Some("第 10 章 山谷药庐10"),
            &baidu_unrelated_toc,
            false,
        );
        assert_eq!(res2.verdict, TocVerdict::Mismatch);
        assert!(res2.title_overlap.unwrap() < 0.3);
    }

    #[test]
    fn sanitize_error_strips_full_urls() {
        let msg = sanitize_fetch_error("GET https://example.com/book/123/toc?token=abc failed");
        assert!(!msg.contains("https://"));
        assert!(msg.contains("example.com"));
    }

    #[test]
    fn core_strips_volume_and_zhengwen_prefixes_and_preserves_negatives() {
        // 规则 1：卷标 + 卷名 + 章序
        assert_eq!(
            chapter_name_core("第六卷 通天灵宝 第九百八十一章 尸狼"),
            "尸狼"
        );
        assert_eq!(
            chapter_name_core("第六卷\u{3000}通天灵宝\u{3000}第九百八十一章\u{3000}尸狼"),
            "尸狼"
        );
        assert_eq!(chapter_name_core("第六卷 通天灵宝 第九百八十一章"), "");
        assert_eq!(chapter_name_core("卷三 元婴期 第12章 名字"), "名字");
        assert_eq!(chapter_name_core("卷 3 元婴期 第 12 节 名字"), "名字");
        assert_eq!(chapter_name_core("第一部 第二卷 某某 第三章 名字"), "名字");
        assert_eq!(chapter_name_core("第一篇 起始 第五回 名字"), "名字");
        assert_eq!(chapter_name_core("第一集 序篇 第三章 名字"), "名字");
        assert_eq!(chapter_name_core("第一集 第三集 名字"), "名字");
        assert_eq!(chapter_name_core("第一卷 第一章 论第二章"), "论第二章");

        // 规则 2：正文 / 正文卷 / 作品正文（可带卷标或分隔符）
        assert_eq!(chapter_name_core("正文 第一章 名字"), "名字");
        assert_eq!(chapter_name_core("正文卷 第一章 名字"), "名字");
        assert_eq!(chapter_name_core("作品正文 第一章 名字"), "名字");
        assert_eq!(
            chapter_name_core("正文 第一卷 通天灵宝 第九百八十一章 尸狼"),
            "尸狼"
        );
        assert_eq!(
            chapter_name_core("作品正文：卷三 元婴期 第12章 名字"),
            "名字"
        );
        assert_eq!(chapter_name_core("正文 第三章"), "");

        // 反例与既有行为保持
        assert_eq!(chapter_name_core("他说第一章不算"), "他说第一章不算");
        assert_eq!(chapter_name_core("番外 第一章 重逢"), "番外第一章重逢");
        assert_eq!(chapter_name_core("上架感言"), "上架感言");
        assert_eq!(
            chapter_name_core("正文内容 第一章 名字"),
            "正文内容第一章名字"
        );
        assert_eq!(chapter_name_core("第一卷 起步"), "起步");
        assert_eq!(chapter_name_core("第一部 起步"), "第一部起步");
        assert_eq!(chapter_name_core("卷三 元婴期"), "卷三元婴期");
    }

    #[test]
    fn check_toc_bidirectional_volume_prefix_200_chapters_is_ok() {
        let volumes = [
            "第一卷 灵气初醒",
            "第二卷 丹道初成",
            "第三卷 沧海寻道",
            "第四卷 飞升前夜",
        ];
        let mut with_vol = Vec::with_capacity(220);
        let mut bare = Vec::with_capacity(220);
        for i in 1..=220usize {
            let vol = volumes[(i - 1) / 55];
            with_vol.push(format!("{vol} 第 {i} 章 青溪试剑{i}"));
            bare.push(format!("第 {i} 章 青溪试剑{i}"));
        }

        let res_forward = check_toc(&with_vol, Some(&with_vol[10]), &bare, true);
        assert_eq!(res_forward.verdict, TocVerdict::Ok);
        assert_eq!(res_forward.title_overlap, Some(1.0));

        let res_reverse = check_toc(&bare, Some(&bare[10]), &with_vol, true);
        assert_eq!(res_reverse.verdict, TocVerdict::Ok);
        assert_eq!(res_reverse.title_overlap, Some(1.0));

        // 防回归：只有序号的假目录仍判 mismatch
        let pure_numbers: Vec<String> = (1..=220).map(|i| format!("第 {i} 章")).collect();
        let res_fake = check_toc(&with_vol, Some(&with_vol[10]), &pure_numbers, false);
        assert_eq!(res_fake.verdict, TocVerdict::Mismatch);

        // 防回归：两本带卷名前缀的不同书仍判 mismatch
        let other_book: Vec<String> = (1..=220)
            .map(|i| {
                let vol = volumes[(i - 1) / 55];
                format!("{vol} 第 {i} 章 墨雨风云{i}")
            })
            .collect();
        let res_diff = check_toc(&with_vol, Some(&with_vol[10]), &other_book, false);
        assert_eq!(res_diff.verdict, TocVerdict::Mismatch);
        assert_eq!(res_diff.title_overlap, Some(0.0));
    }

    #[test]
    fn find_chapter_in_toc_picks_nearest_on_duplicates_and_handles_reversed_toc() {
        let mut chapters: Vec<BookChapter> = (0..100)
            .map(|i| BookChapter {
                title: format!("第{}章 寻常路径{}", i + 1, i + 1),
                url: format!("/c/{i}"),
                ..Default::default()
            })
            .collect();
        // 在下标 10 和 80 放同核心章，以及完全同标题章
        chapters[10].title = "第11章 大战".to_string();
        chapters[80].title = "第81章 大战".to_string();
        chapters[20].title = "第21章 突破".to_string();
        chapters[70].title = "第21章 突破".to_string();

        // 靠近后者时命中后者
        let (idx_near_late, title_near_late, by_late, found_late) =
            find_chapter_in_toc(&chapters, "第九十九章 大战", 75);
        assert_eq!(
            (idx_near_late, title_near_late.as_str(), by_late, found_late),
            (80, "第81章 大战", "title", true)
        );

        // 靠近前者时命中前者
        let (idx_near_early, title_near_early, _, _) =
            find_chapter_in_toc(&chapters, "第九十九章 大战", 15);
        assert_eq!(
            (idx_near_early, title_near_early.as_str()),
            (10, "第11章 大战")
        );

        // 距离相等取前一个 (|10 - 45| == 35 == |80 - 45|)
        let (idx_tie, _, _, _) = find_chapter_in_toc(&chapters, "第九十九章 大战", 45);
        assert_eq!(idx_tie, 10);

        // 原章名完全相等也取最近
        let (idx_exact_late, _, _, _) = find_chapter_in_toc(&chapters, "第21章 突破", 65);
        assert_eq!(idx_exact_late, 70);

        // 唯一命中时结果不变
        let (idx_unique, title_unique, by_unique, found_unique) =
            find_chapter_in_toc(&chapters, "第5章 寻常路径5", 90);
        assert_eq!(
            (idx_unique, title_unique.as_str(), by_unique, found_unique),
            (4, "第5章 寻常路径5", "title", true)
        );

        // 倒序目录：下标 0 为第100章，下标 99 为第1章
        let mut reversed: Vec<BookChapter> = (0..100)
            .map(|i| BookChapter {
                title: format!("第{}章 倒序{}", 100 - i, 100 - i),
                url: format!("/r/{i}"),
                ..Default::default()
            })
            .collect();
        reversed[10].title = "第90章 大战".to_string();
        reversed[90].title = "第10章 大战".to_string();

        // 1) 精确唯一标题匹配（"第10章 大战"），哪怕离 old_index=9 较远，也命中唯一对应的下标 90
        let (rev_exact_idx, rev_exact_title, rev_exact_by, rev_exact_found) =
            find_chapter_in_toc(&reversed, "第10章 大战", 9);
        assert_eq!(
            (
                rev_exact_idx,
                rev_exact_title.as_str(),
                rev_exact_by,
                rev_exact_found
            ),
            (90, "第10章 大战", "title", true)
        );

        // 2) 同核心重名（"第十章 大战" 规范化不等，落到核心 "大战"），按离 old_index 最近选取：
        // old_index=9 离下标 10 最近（1 < 81），old_index=85 离下标 90 最近（5 < 75）
        let (rev_core_early, _, _, _) = find_chapter_in_toc(&reversed, "第十章 大战", 9);
        assert_eq!(rev_core_early, 10);
        let (rev_core_late, _, _, _) = find_chapter_in_toc(&reversed, "第十章 大战", 85);
        assert_eq!(rev_core_late, 90);
    }

    /// Distinct two-character names; no digits so part-marker filtering is not involved.
    fn cjk_name(seed: u32, i: u32) -> String {
        let pick = |v: u32| char::from_u32(0x5000 + v).expect("CJK code point");
        [pick(seed + i / 50), pick(seed + 100 + i % 50)]
            .iter()
            .collect()
    }

    fn plain_titles(seed: u32) -> Vec<String> {
        (0..100)
            .map(|i| format!("第{}章 {}", i + 1, cjk_name(seed, i)))
            .collect()
    }

    fn inline_volume_titles(seed: u32) -> Vec<String> {
        (0..100)
            .map(|i| format!("第{}章 试炼群山 {}", i + 1, cjk_name(seed, i)))
            .collect()
    }

    #[test]
    fn inline_volume_names_match_in_both_directions_and_reversed() {
        let plain = plain_titles(0);
        let mut inline = inline_volume_titles(0);
        for (cur, cand) in [(&plain, &inline), (&inline, &plain)] {
            let res = check_toc(cur, None, cand, true);
            assert_eq!(res.verdict, TocVerdict::Ok);
            assert_eq!(res.title_overlap, Some(1.0));
        }
        inline.reverse();
        let res = check_toc(&plain, None, &inline, true);
        assert_eq!(res.title_overlap, Some(1.0));
    }

    #[test]
    fn inline_volume_names_do_not_make_different_books_match() {
        let res = check_toc(&plain_titles(0), None, &inline_volume_titles(1000), false);
        assert_eq!(res.verdict, TocVerdict::Mismatch);
        assert_eq!(res.title_overlap, Some(0.0));
        let res = check_toc(
            &inline_volume_titles(0),
            None,
            &inline_volume_titles(1000),
            false,
        );
        assert_eq!(res.verdict, TocVerdict::Mismatch);
        assert_eq!(res.title_overlap, Some(0.0));
    }

    #[test]
    fn inline_volume_names_ignore_rare_tokens_and_part_markers() {
        // Only 10 chapters share the token.
        let res = check_toc(
            &plain_titles(0)[..10],
            None,
            &inline_volume_titles(0)[..10],
            true,
        );
        assert_eq!(res.title_overlap, Some(0.0));

        // The token recurs all over the book instead of in one run.
        let plain = plain_titles(0);
        let scattered: Vec<String> = (0..100)
            .map(|i| {
                let name = cjk_name(0, i);
                if i % 4 == 0 {
                    format!("第{}章 试炼群山 {name}", i + 1)
                } else {
                    format!("第{}章 {name}", i + 1)
                }
            })
            .collect();
        let res = check_toc(&plain, None, &scattered, true);
        assert_eq!(res.title_overlap, Some(0.75));

        // Two different multi-part arcs must not match on their part markers.
        let arc = |name: &str| -> Vec<String> {
            (1..=40)
                .map(|i| format!("第{i}章 {name} （{i}）"))
                .collect()
        };
        let res = check_toc(&arc("试炼群山"), None, &arc("远海来客"), false);
        assert_eq!(res.verdict, TocVerdict::Mismatch);
        assert_eq!(res.title_overlap, Some(0.0));
    }

    #[test]
    fn core_strips_trailing_app_promo_badge_only() {
        assert_eq!(chapter_name_core("第12章 青松药庐  App限免"), "青松药庐");
        assert_eq!(chapter_name_core("第12章 青松药庐APP限免"), "青松药庐");
        assert_eq!(chapter_name_core("第12章 App限免"), "");
        assert_eq!(chapter_name_core("第12章 App限免风波"), "app限免风波");
        assert_eq!(chapter_name_core("第12章 青松限免"), "青松限免");

        let fake: Vec<String> = (1..=100).map(|i| format!("第{i}章 App限免")).collect();
        let res = check_toc(&plain_titles(0), None, &fake, false);
        assert_eq!(res.verdict, TocVerdict::Mismatch);
        assert!(res.only_numbers_fake);
    }
}
