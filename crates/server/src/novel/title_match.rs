use komga_legado::SearchBook;

const FIXED_GENRE_PREFIXES: &[&str] = &[
    "玄幻",
    "奇幻",
    "武侠",
    "仙侠",
    "都市",
    "言情",
    "历史",
    "军事",
    "科幻",
    "网游",
    "游戏",
    "竞技",
    "灵异",
    "悬疑",
    "修真",
    "修仙",
    "穿越",
    "重生",
    "架空",
    "推理",
    "恐怖",
    "惊悚",
    "校园",
    "青春",
    "职场",
    "官场",
    "末世",
    "体育",
    "现实",
    "女频",
    "男频",
    "古言",
    "现言",
    "幻言",
    "玄幻奇幻",
    "武侠仙侠",
    "都市言情",
    "历史军事",
    "科幻灵异",
    "科幻末世",
    "游戏竞技",
    "网游竞技",
    "悬疑灵异",
    "玄幻魔法",
    "武侠修真",
    "东方玄幻",
    "西方奇幻",
    "古典仙侠",
    "传统武侠",
    "都市异能",
    "现代言情",
    "古代言情",
    "幻想言情",
    "轻小说",
];

const TRAILING_BRACKET_BLOCK_SUBSTRINGS: &[&str] = &[
    "同人",
    "番外",
    "续",
    "續",
    "外传",
    "外傳",
    "前传",
    "前傳",
    "后传",
    "後傳",
    "修改",
    "加料",
    "漫画",
    "漫畫",
    "动漫",
    "動漫",
    "有声",
    "有聲",
    "广播剧",
    "廣播劇",
    "短篇",
    "仙界篇",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NormalizedTitle {
    pub(crate) normalized: String,
    pub(crate) base_normalized: String,
    pub(crate) stripped_trailing_bracket: bool,
    pub(crate) stripped_structural: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitleMatchKind {
    Exact,
    Loose { stripped_trailing_bracket: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CandidateMatch {
    pub(crate) title_match: TitleMatchKind,
    pub(crate) author_matched: bool,
    pub(crate) loose_bracket_author_missing: bool,
}

impl CandidateMatch {
    pub(crate) fn is_loose(self) -> bool {
        matches!(self.title_match, TitleMatchKind::Loose { .. })
    }

    pub(crate) fn stripped_trailing_bracket(self) -> bool {
        matches!(
            self.title_match,
            TitleMatchKind::Loose {
                stripped_trailing_bracket: true
            }
        )
    }

    fn priority_key(self) -> (u8, u8, u8) {
        (
            u8::from(self.is_loose()),
            u8::from(!self.author_matched),
            u8::from(self.loose_bracket_author_missing),
        )
    }
}

/// Clean a book title or author returned by a source: strip real HTML tags,
/// decode HTML entities, and trim surrounding whitespace.
pub(crate) fn clean_book_field(raw: &str) -> String {
    let stripped = strip_real_html_tags(raw);
    let decoded = decode_html_entities(&stripped);
    decoded.trim().to_string()
}

/// Clean an author and drop the label Legado drops (`^\s*作\s*者[:：\s]+` and a trailing
/// `\s+著`). Nothing else is guessed, so `@name` and narrators stay different authors.
pub(crate) fn clean_author_field(raw: &str) -> String {
    let cleaned = clean_book_field(raw);
    let mut author = cleaned.as_str();
    if let Some(rest) = author
        .strip_prefix('作')
        .and_then(|r| r.trim_start().strip_prefix('者'))
    {
        let name = rest.trim_start_matches(|c: char| c == ':' || c == '：' || c.is_whitespace());
        if name.len() < rest.len() {
            author = name;
        }
    }
    if let Some(rest) = author.strip_suffix('著')
        && rest.ends_with(char::is_whitespace)
    {
        author = rest;
    }
    author.trim().to_string()
}

pub(crate) fn clean_search_book(book: &mut SearchBook) {
    book.name = clean_book_field(&book.name);
    book.author = clean_author_field(&book.author);
}

pub(crate) fn clean_search_books(books: &mut [SearchBook]) {
    for book in books {
        clean_search_book(book);
    }
}

fn strip_real_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(end) = match_html_tag_end(bytes, i)
        {
            i = end;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn match_html_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if start + 1 >= len {
        return None;
    }
    if bytes[start..].starts_with(b"<!--") {
        let mut j = start + 4;
        while j + 2 < len {
            if &bytes[j..j + 3] == b"-->" {
                return Some(j + 3);
            }
            j += 1;
        }
        return None;
    }
    let mut j = start + 1;
    let is_closing = bytes[j] == b'/';
    if is_closing {
        j += 1;
    }
    if j >= len || !bytes[j].is_ascii_alphabetic() {
        return None;
    }
    j += 1;
    while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b':') {
        j += 1;
    }
    if j >= len {
        return None;
    }
    if is_closing {
        while j < len && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        return (j < len && bytes[j] == b'>').then_some(j + 1);
    }

    if bytes[j] == b'>' {
        return Some(j + 1);
    }
    if bytes[j] == b'/' {
        j += 1;
        while j < len && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        return (j < len && bytes[j] == b'>').then_some(j + 1);
    }
    if !bytes[j].is_ascii_whitespace() {
        return None;
    }

    let mut quote: Option<u8> = None;
    while j < len {
        let b = bytes[j];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'<' {
                    return None;
                } else if b == b'>' {
                    return Some(j + 1);
                }
            }
        }
        j += 1;
    }
    None
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp..];
        if let Some(semi) = after_amp[1..].find(';')
            && semi > 0
            && semi <= 12
            && let Some(decoded) = decode_entity_token(&after_amp[1..1 + semi])
        {
            out.push_str(&decoded);
            rest = &after_amp[1 + semi + 1..];
            continue;
        }
        out.push('&');
        rest = &rest[amp + 1..];
    }
    out.push_str(rest);
    out
}

fn decode_entity_token(token: &str) -> Option<String> {
    if let Some(hex) = token
        .strip_prefix("#x")
        .or_else(|| token.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        let ch = char::from_u32(code)?;
        return Some(ch.to_string());
    }
    if let Some(dec) = token.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        let ch = char::from_u32(code)?;
        return Some(ch.to_string());
    }
    let ch = match token.to_ascii_lowercase().as_str() {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" | "ensp" | "emsp" | "thinsp" => " ",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "middot" => "·",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "laquo" => "«",
        "raquo" => "»",
        "bull" => "•",
        "times" => "×",
        "divide" => "÷",
        "copy" => "©",
        "reg" => "®",
        "deg" => "°",
        "yen" => "¥",
        _ => return None,
    };
    Some(ch.to_string())
}

fn is_cjk_or_kana(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3100..=0x312F // Bopomofo
            | 0x31F0..=0x31FF // Katakana Phonetic Extensions
            | 0x3400..=0x4DBF // CJK Unified Ideographs Ext A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2EBEF // CJK Extensions B..F
    )
}

fn to_halfwidth_lowercase(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        };
        for lc in mapped.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn collapse_cjk_and_latin_spaces(input: &str) -> (String, bool) {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut dropped_cjk_space = false;
    let mut i = 0;

    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }

    while i < chars.len() {
        if chars[i].is_whitespace() {
            let left = out.chars().last();
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let right = chars[i];
            if left.is_some_and(is_cjk_or_kana) || is_cjk_or_kana(right) {
                dropped_cjk_space = true;
            } else {
                out.push(' ');
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }

    (out, dropped_cjk_space)
}

fn strip_outer_book_quotes(s: &str) -> Option<&str> {
    for (open, close) in [('《', '》'), ('「', '」')] {
        if s.starts_with(open) && s.ends_with(close) {
            let mut depth = 0usize;
            let mut closes_before_end = false;
            let total_chars = s.chars().count();
            for (idx, ch) in s.chars().enumerate() {
                if ch == open {
                    depth += 1;
                } else if ch == close {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && idx + 1 < total_chars {
                        closes_before_end = true;
                        break;
                    }
                }
            }
            if !closes_before_end && depth == 0 {
                let inner = &s[open.len_utf8()..s.len() - close.len_utf8()];
                let inner = inner.trim();
                if !inner.is_empty() {
                    return Some(inner);
                }
            }
        }
    }
    None
}

fn is_fixed_genre_prefix(raw_inner: &str) -> bool {
    let inner = raw_inner.trim();
    if inner.is_empty() {
        return false;
    }
    if FIXED_GENRE_PREFIXES.contains(&inner) {
        return true;
    }
    if let Some(stem) = inner.strip_suffix("小说") {
        return FIXED_GENRE_PREFIXES.contains(&stem.trim());
    }
    false
}

fn strip_leading_genre_prefix(s: &str) -> Option<&str> {
    for (open, close) in [('[', ']'), ('【', '】'), ('(', ')')] {
        if let Some(after_open) = s.strip_prefix(open)
            && let Some(close_idx) = after_open.find(close)
        {
            let inner = &after_open[..close_idx];
            if is_fixed_genre_prefix(inner) {
                let rest = after_open[close_idx + close.len_utf8()..].trim();
                if !rest.is_empty() {
                    return Some(rest);
                }
            }
        }
    }
    None
}

fn is_chinese_or_arabic_numeral(ch: char) -> bool {
    ch.is_ascii_digit()
        || matches!(
            ch,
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

fn contains_di_part_volume_season(inner: &str) -> bool {
    let chars: Vec<char> = inner.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == '第' {
            let mut j = i + 1;
            let mut digits = 0;
            while j < chars.len() && is_chinese_or_arabic_numeral(chars[j]) {
                digits += 1;
                j += 1;
            }
            if digits > 0 && j < chars.len() && matches!(chars[j], '部' | '卷' | '季') {
                return true;
            }
        }
    }
    false
}

fn is_part_order_token(token: &str) -> bool {
    matches!(
        token,
        "上" | "中"
            | "下"
            | "上下"
            | "上中"
            | "中下"
            | "上中下"
            | "全上"
            | "全中"
            | "全下"
            | "上册"
            | "中册"
            | "下册"
            | "上冊"
            | "中冊"
            | "下冊"
            | "上部"
            | "中部"
            | "下部"
            | "上卷"
            | "中卷"
            | "下卷"
            | "上篇"
            | "中篇"
            | "下篇"
            | "上集"
            | "中集"
            | "下集"
            | "上本"
            | "中本"
            | "下本"
            | "卷上"
            | "卷中"
            | "卷下"
            | "篇上"
            | "篇中"
            | "篇下"
            | "册上"
            | "册中"
            | "册下"
            | "冊上"
            | "冊中"
            | "冊下"
            | "部上"
            | "部中"
            | "部下"
    )
}

fn contains_blocked_trailing_bracket_word(inner: &str) -> bool {
    if TRAILING_BRACKET_BLOCK_SUBSTRINGS
        .iter()
        .any(|kw| inner.contains(kw))
    {
        return true;
    }
    if contains_di_part_volume_season(inner) {
        return true;
    }
    inner
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '/' | '|'
                        | '·'
                        | ','
                        | '、'
                        | '-'
                        | '_'
                        | ':'
                        | ';'
                        | '+'
                        | '&'
                        | '.'
                        | '~'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '【'
                        | '】'
                        | '《'
                        | '》'
                        | '「'
                        | '」'
                )
        })
        .any(is_part_order_token)
}

fn strip_single_trailing_bracket(s: &str) -> Option<&str> {
    let (open, close) = if s.ends_with(')') {
        ('(', ')')
    } else if s.ends_with(']') {
        ('[', ']')
    } else if s.ends_with('】') {
        ('【', '】')
    } else {
        return None;
    };

    let close_len = close.len_utf8();
    let close_idx = s.len() - close_len;
    let mut depth = 0usize;
    let mut open_idx = None;
    for (idx, ch) in s.char_indices().rev() {
        if ch == close {
            depth += 1;
        } else if ch == open {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                open_idx = Some(idx);
                break;
            }
        }
    }
    let open_idx = open_idx?;
    let prefix = s[..open_idx].trim_end();
    if prefix.is_empty() {
        return None;
    }
    let inner = s[open_idx + open.len_utf8()..close_idx].trim();
    if contains_blocked_trailing_bracket_word(inner) {
        return None;
    }
    Some(prefix)
}

/// Normalize a novel title according to L4b rules (no Traditional/Simplified conversion).
pub(crate) fn normalize_title(raw: &str) -> NormalizedTitle {
    let cleaned = clean_book_field(raw);
    let halfwidth = to_halfwidth_lowercase(&cleaned);
    let (collapsed, dropped_cjk_space) = collapse_cjk_and_latin_spaces(&halfwidth);

    let mut current = collapsed;
    let mut stripped_structural = dropped_cjk_space;

    for _ in 0..8 {
        if let Some(next) = strip_outer_book_quotes(&current) {
            current = next.to_string();
            stripped_structural = true;
            continue;
        }
        if let Some(next) = strip_leading_genre_prefix(&current) {
            current = next.to_string();
            stripped_structural = true;
            continue;
        }
        break;
    }

    let base_normalized = current.clone();
    let mut stripped_trailing_bracket = false;
    if let Some(prefix) = strip_single_trailing_bracket(&base_normalized) {
        current = prefix.to_string();
        stripped_trailing_bracket = true;
        stripped_structural = true;
    }

    NormalizedTitle {
        normalized: current,
        base_normalized,
        stripped_trailing_bracket,
        stripped_structural,
    }
}

/// Clean and strip all whitespace from an author name for equality comparison.
pub(crate) fn normalize_author(raw: &str) -> String {
    clean_author_field(raw)
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Match candidate title against target title.
pub(crate) fn match_title(target: &str, candidate: &str) -> Option<TitleMatchKind> {
    let clean_target = clean_book_field(target);
    let clean_cand = clean_book_field(candidate);
    if clean_target.is_empty() || clean_cand.is_empty() {
        return None;
    }
    if clean_target.to_lowercase() == clean_cand.to_lowercase() {
        return Some(TitleMatchKind::Exact);
    }

    let norm_target = normalize_title(&clean_target);
    let norm_cand = normalize_title(&clean_cand);
    if norm_target.normalized.is_empty() || norm_cand.normalized.is_empty() {
        return None;
    }
    if norm_target.base_normalized == norm_cand.base_normalized {
        return Some(TitleMatchKind::Loose {
            stripped_trailing_bracket: false,
        });
    }
    if norm_target.normalized == norm_cand.normalized {
        return Some(TitleMatchKind::Loose {
            stripped_trailing_bracket: true,
        });
    }
    None
}

/// Evaluate a candidate hit for swap-source matching against the shelf book's title & author.
pub(crate) fn evaluate_swap_candidate(
    book_title: &str,
    book_author: &str,
    hit_title: &str,
    hit_author: &str,
) -> Option<CandidateMatch> {
    let title_match = match_title(book_title, hit_title)?;
    let target_author = normalize_author(book_author);
    let cand_author = normalize_author(hit_author);

    if !target_author.is_empty() && !cand_author.is_empty() && target_author != cand_author {
        return None;
    }

    let author_matched = !target_author.is_empty() && target_author == cand_author;
    let stripped_trailing_bracket = matches!(
        title_match,
        TitleMatchKind::Loose {
            stripped_trailing_bracket: true
        }
    );
    let loose_bracket_author_missing = stripped_trailing_bracket && !author_matched;

    Some(CandidateMatch {
        title_match,
        author_matched,
        loose_bracket_author_missing,
    })
}

/// Pick the best matching hit from a single source's search results:
/// exact before loose, matched author before empty author, non-bracket loose before bracket-stripped.
pub(crate) fn select_best_swap_hit<'a>(
    book_title: &str,
    book_author: &str,
    hits: &'a [SearchBook],
) -> Option<(&'a SearchBook, CandidateMatch)> {
    let mut best: Option<(usize, &'a SearchBook, CandidateMatch)> = None;
    for (idx, hit) in hits.iter().enumerate() {
        let Some(m) = evaluate_swap_candidate(book_title, book_author, &hit.name, &hit.author)
        else {
            continue;
        };
        let replace = match best {
            None => true,
            Some((best_idx, _, best_m)) => {
                (m.priority_key(), idx) < (best_m.priority_key(), best_idx)
            }
        };
        if replace {
            best = Some((idx, hit, m));
        }
    }
    best.map(|(_, hit, m)| (hit, m))
}

/// Compute `merge_key` for search result grouping, plus whether `name` was structurally stripped
/// (so an unstripped title can replace it for display if another hit merges into the same bucket).
pub(crate) fn search_merge_key(name: &str, author: &str) -> (String, bool) {
    let clean_name = clean_book_field(name);
    let norm_author = normalize_author(author);
    if norm_author.is_empty() {
        return (format!("{}|", clean_name.to_lowercase()), false);
    }
    let norm = normalize_title(&clean_name);
    let key_title = if norm.stripped_trailing_bracket {
        // Keep trailing bracket distinct so spin-offs / fanworks never merge with the main book.
        norm.base_normalized
    } else {
        norm.normalized
    };
    (
        format!("{key_title}|{norm_author}"),
        norm.stripped_structural,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CleanCase {
        input: String,
        expected: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct NormalizeCase {
        input: String,
        normalized: String,
        base_normalized: String,
        stripped_trailing_bracket: bool,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct MatchCase {
        target: String,
        candidate: String,
        expected: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixtureCases {
        clean_cases: Vec<CleanCase>,
        normalize_cases: Vec<NormalizeCase>,
        match_cases: Vec<MatchCase>,
    }

    #[test]
    fn shared_json_cases_match_rust_rules() {
        let raw = include_str!("../../tests/fixtures/novel-title-match-cases.json");
        let fixture: FixtureCases = serde_json::from_str(raw).unwrap();

        for case in &fixture.clean_cases {
            assert_eq!(
                clean_book_field(&case.input),
                case.expected,
                "clean case failed for {:?}",
                case.input
            );
        }

        for case in &fixture.normalize_cases {
            let norm = normalize_title(&case.input);
            assert_eq!(
                norm.normalized, case.normalized,
                "normalized mismatch for {:?}",
                case.input
            );
            assert_eq!(
                norm.base_normalized, case.base_normalized,
                "base_normalized mismatch for {:?}",
                case.input
            );
            assert_eq!(
                norm.stripped_trailing_bracket, case.stripped_trailing_bracket,
                "stripped_trailing_bracket mismatch for {:?}",
                case.input
            );
        }

        for case in &fixture.match_cases {
            let got = match_title(&case.target, &case.candidate).map(|m| match m {
                TitleMatchKind::Exact => "exact",
                TitleMatchKind::Loose { .. } => "loose",
            });
            assert_eq!(
                got,
                case.expected.as_deref(),
                "match_title({:?}, {:?}) mismatch",
                case.target,
                case.candidate
            );
        }
    }

    #[test]
    fn table_driven_author_by_title_match_matrix() {
        struct Row {
            cand_title: &'static str,
            cand_author: &'static str,
            expected: Option<(TitleMatchKind, bool, bool)>,
        }

        let cases = [
            // exact
            Row {
                cand_title: "凡人修仙传",
                cand_author: "忘语",
                expected: Some((TitleMatchKind::Exact, true, false)),
            },
            Row {
                cand_title: "凡人修仙传",
                cand_author: " 忘 语 ",
                expected: Some((TitleMatchKind::Exact, true, false)),
            },
            Row {
                cand_title: "凡人修仙传",
                cand_author: "",
                expected: Some((TitleMatchKind::Exact, false, false)),
            },
            Row {
                cand_title: "凡人修仙传",
                cand_author: "张三",
                expected: None,
            },
            // genre prefix stripped
            Row {
                cand_title: "[玄幻]凡人修仙传",
                cand_author: "忘语",
                expected: Some((
                    TitleMatchKind::Loose {
                        stripped_trailing_bracket: false,
                    },
                    true,
                    false,
                )),
            },
            Row {
                cand_title: "[玄幻]凡人修仙传",
                cand_author: "",
                expected: Some((
                    TitleMatchKind::Loose {
                        stripped_trailing_bracket: false,
                    },
                    false,
                    false,
                )),
            },
            Row {
                cand_title: "[玄幻]凡人修仙传",
                cand_author: "张三",
                expected: None,
            },
            // trailing bracket stripped
            Row {
                cand_title: "凡人修仙传（精校版）",
                cand_author: "忘语",
                expected: Some((
                    TitleMatchKind::Loose {
                        stripped_trailing_bracket: true,
                    },
                    true,
                    false,
                )),
            },
            Row {
                cand_title: "凡人修仙传（精校版）",
                cand_author: "",
                expected: Some((
                    TitleMatchKind::Loose {
                        stripped_trailing_bracket: true,
                    },
                    false,
                    true,
                )),
            },
            Row {
                cand_title: "凡人修仙传（精校版）",
                cand_author: "张三",
                expected: None,
            },
        ];

        for row in &cases {
            let got =
                evaluate_swap_candidate("凡人修仙传", "忘语", row.cand_title, row.cand_author).map(
                    |m| {
                        (
                            m.title_match,
                            m.author_matched,
                            m.loose_bracket_author_missing,
                        )
                    },
                );
            assert_eq!(
                got, row.expected,
                "cand_title={:?}, cand_author={:?}",
                row.cand_title, row.cand_author
            );
        }

        // Book with empty author vs candidate with trailing bracket -> allowed, marked loose_bracket_author_missing
        let book_empty_author =
            evaluate_swap_candidate("凡人修仙传", "", "凡人修仙传（精校版）", "忘语").unwrap();
        assert!(!book_empty_author.author_matched);
        assert!(book_empty_author.loose_bracket_author_missing);
    }

    #[test]
    fn author_label_is_dropped_before_comparing() {
        for (raw, expected) in [
            ("作者：忘语", "忘语"),
            ("作者:忘语", "忘语"),
            (" 作 者： 忘语 ", "忘语"),
            ("<b>作者</b>：忘语", "忘语"),
            ("忘语 著", "忘语"),
            ("作者：", ""),
            ("作者甲", "作者甲"),
            ("作家", "作家"),
            ("名著", "名著"),
            ("@忘语", "@忘语"),
        ] {
            assert_eq!(clean_author_field(raw), expected, "{raw:?}");
        }
        for (book, hit, matched) in [
            ("作者：忘语", "忘语", true),
            ("忘语", "作者:忘语", true),
            ("作者：忘语", "张三", false),
            ("忘语", "@忘语", false),
        ] {
            let m = evaluate_swap_candidate("凡人修仙传", book, "凡人修仙传", hit);
            assert_eq!(m.map(|m| m.author_matched), matched.then_some(true));
        }
        assert_eq!(
            search_merge_key("凡人修仙传", "作者：忘语").0,
            search_merge_key("凡人修仙传", "忘语").0
        );
    }

    #[test]
    fn single_source_multi_hit_prefers_exact_then_matched_author() {
        let mk = |name: &str, author: &str, url: &str| SearchBook {
            name: name.to_string(),
            author: author.to_string(),
            book_url: url.to_string(),
            ..Default::default()
        };

        // Exact (no author) beats loose (with author) per spec: "先 exact 再 loose，同级先作者相等"
        let hits1 = vec![
            mk("[玄幻]凡人修仙传", "忘语", "/loose"),
            mk("凡人修仙传", "", "/exact"),
        ];
        let (picked1, m1) = select_best_swap_hit("凡人修仙传", "忘语", &hits1).unwrap();
        assert_eq!(picked1.book_url, "/exact");
        assert_eq!(m1.title_match, TitleMatchKind::Exact);

        // Same level (both exact): matched author beats empty author
        let hits2 = vec![
            mk("凡人修仙传", "", "/exact-empty"),
            mk("凡人修仙传", "忘语", "/exact-auth"),
        ];
        let (picked2, m2) = select_best_swap_hit("凡人修仙传", "忘语", &hits2).unwrap();
        assert_eq!(picked2.book_url, "/exact-auth");
        assert!(m2.author_matched);

        // Both loose: non-bracket-stripped empty author beats bracket-stripped empty author
        let hits3 = vec![
            mk("凡人修仙传（精校版）", "", "/loose-bracket-empty"),
            mk("[玄幻]凡人修仙传", "", "/loose-genre-empty"),
        ];
        let (picked3, _) = select_best_swap_hit("凡人修仙传", "忘语", &hits3).unwrap();
        assert_eq!(picked3.book_url, "/loose-genre-empty");
    }
}
