use std::collections::BTreeSet;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedFilename {
    pub raw: String,
    pub titles: Vec<String>,
    pub event: Option<String>,
    pub groups: Vec<String>,
    pub artists: Vec<String>,
    pub parody: Option<String>,
    pub language: Option<String>,
    pub translators: Vec<String>,
    pub flags: BTreeSet<String>,
}

impl ParsedFilename {
    pub fn names(&self) -> Vec<String> {
        self.groups
            .iter()
            .chain(self.artists.iter())
            .cloned()
            .collect()
    }
}

const LANG_WORDS: &[(&str, &[&str])] = &[
    (
        "chinese",
        &[
            "chinese",
            "中国翻訳",
            "中国翻译",
            "中國翻譯",
            "中国語",
            "中文",
            "汉化",
            "漢化",
            "翻译",
            "翻譯",
            "个人汉化",
            "個人漢化",
        ],
    ),
    ("english", &["english", "英訳", "英译", "eng"]),
    (
        "korean",
        &["korean", "韓国翻訳", "韓国語", "韩文", "韓國翻譯"],
    ),
    ("japanese", &["japanese", "日本語", "日文"]),
    ("spanish", &["spanish", "español"]),
    ("russian", &["russian", "русский"]),
    ("french", &["french", "français"]),
    ("vietnamese", &["vietnamese", "tiếng việt"]),
    ("thai", &["thai"]),
];

const FLAG_WORDS: &[(&str, &[&str])] = &[
    ("digital", &["dl版", "digital", "dl", "電子版", "电子版"]),
    (
        "uncensored",
        &[
            "無修正",
            "无修正",
            "uncensored",
            "decensored",
            "無碼",
            "无码",
        ],
    ),
    (
        "colorized",
        &["カラー化", "colorized", "彩色化", "全彩", "full color"],
    ),
    (
        "ai",
        &[
            "ai生成",
            "ai generated",
            "ai-generated",
            "aiイラスト",
            "ai translation",
        ],
    ),
    (
        "ongoing",
        &["ongoing", "連載中", "连载中", "updating", "进行中"],
    ),
];

const CJK_TRANSLATOR_HINTS: &[&str] = &[
    "汉化", "漢化", "翻译", "翻譯", "翻訳", "個人", "个人", "嵌字",
];
const ASCII_TRANSLATOR_HINTS: &[&str] = &["scanlat", "translat"];

const NON_CREATOR_MARKERS: &[&str] = &[
    "pixiv",
    "fanbox",
    "fantia",
    "patreon",
    "booth",
    "dlsite",
    "skeb",
    "twitter",
    "gumroad",
    "ci-en",
    "raw",
    "raws",
    "web",
    "scan",
    "scans",
    "magazine",
    "anthology",
    "合集",
    "总集篇",
    "総集編",
    "单行本",
    "単行本",
    "完结",
    "完結",
];

const ARCHIVE_EXTS: &[&str] = &[
    ".zip", ".cbz", ".rar", ".cbr", ".7z", ".pdf", ".epub", ".cb7", ".cbt",
];

fn normalize_text(raw: &str) -> String {
    let normalized = komga_core::nfkc(raw)
        .replace('【', "[")
        .replace('】', "]")
        .replace('〔', "[")
        .replace('〕', "]");
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_archive_ext(s: &str) -> &str {
    let lower = s.to_ascii_lowercase();
    for ext in ARCHIVE_EXTS {
        if lower.ends_with(ext) {
            return s[..s.len() - ext.len()].trim();
        }
    }
    s.trim()
}

fn matching_closer(opener: char) -> Option<char> {
    match opener {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn matching_opener(closer: char) -> Option<char> {
    match closer {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

fn match_close(s: &str, start_byte: usize) -> Option<usize> {
    let opener = s[start_byte..].chars().next()?;
    let closer = matching_closer(opener)?;
    let mut depth = 0_usize;
    for (offset, ch) in s[start_byte..].char_indices() {
        if ch == opener {
            depth += 1;
        } else if ch == closer {
            depth -= 1;
            if depth == 0 {
                return Some(start_byte + offset);
            }
        }
    }
    None
}

fn match_open(s: &str, end_byte: usize) -> Option<usize> {
    let closer = s[end_byte..].chars().next()?;
    let opener = matching_opener(closer)?;
    let mut depth = 0_usize;
    let end_limit = end_byte + closer.len_utf8();
    for (idx, ch) in s[..end_limit].char_indices().rev() {
        if ch == closer {
            depth += 1;
        } else if ch == opener {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn classify_words(text: &str, table: &[(&'static str, &[&str])]) -> Option<&'static str> {
    let low = text.to_lowercase();
    let low = low.trim();
    for (key, words) in table {
        for w in *words {
            if low == *w || (w.chars().count() > 3 && low.contains(w)) {
                return Some(key);
            }
        }
    }
    None
}

fn has_cjk_translator_hint(text: &str) -> bool {
    CJK_TRANSLATOR_HINTS.iter().any(|hint| text.contains(hint))
}

fn has_translator_hint(text: &str) -> bool {
    if has_cjk_translator_hint(text) {
        return true;
    }
    let low = text.to_ascii_lowercase();
    ASCII_TRANSLATOR_HINTS.iter().any(|hint| low.contains(hint))
}

fn is_event(text: &str) -> bool {
    let trimmed = text.trim();
    let low = trimmed.to_lowercase();
    let bytes = low.as_bytes();

    // C99 / C104
    if bytes.starts_with(b"c")
        && (3..=4).contains(&bytes.len())
        && bytes[1..].iter().all(u8::is_ascii_digit)
    {
        return true;
    }
    // comic<digit>*
    if let Some(rest) = low.strip_prefix("comic")
        && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
    {
        return true;
    }
    // comitia<digits>
    if let Some(rest) = low.strip_prefix("comitia") {
        let rest = rest.trim_start();
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    // reitaisai<digits>
    if let Some(rest) = low.strip_prefix("reitaisai") {
        let rest = rest.trim_start();
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    // comic market <digits>
    if let Some(rest) = low.strip_prefix("comic") {
        let rest = rest.trim_start();
        if let Some(rest) = rest.strip_prefix("market") {
            let rest = rest.trim_start();
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    // ac<digit>
    if let Some(rest) = low.strip_prefix("ac")
        && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
    {
        return true;
    }
    // Japanese event prefixes
    if trimmed.starts_with("例大祭")
        || trimmed.starts_with("サンクリ")
        || trimmed.starts_with("コミ")
        || trimmed.starts_with("紅楼夢")
    {
        return true;
    }
    // YYYY-MM or YYYY.MM
    for (idx, _) in low.match_indices(['-', '.']) {
        if idx >= 4 {
            let before = &bytes[idx - 4..idx];
            let after = &bytes[idx + 1..];
            let month_len = after.iter().take_while(|b| b.is_ascii_digit()).count();
            if before.iter().all(u8::is_ascii_digit) && (1..=2).contains(&month_len) {
                return true;
            }
        }
    }
    false
}

fn is_volume_or_numeric_tag(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '~' | ' ' | '_'))
    {
        return true;
    }
    let low = trimmed.to_ascii_lowercase();
    for prefix in ["vol.", "vol ", "v", "ch.", "ch "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let rest = rest.trim();
            if rest.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    trimmed.starts_with('第')
        && (trimmed.ends_with('卷')
            || trimmed.ends_with('巻')
            || trimmed.ends_with('话')
            || trimmed.ends_with('話'))
}

fn is_non_creator_bracket(inner: &str) -> bool {
    let low = inner.trim().to_lowercase();
    NON_CREATOR_MARKERS.contains(&low.as_str()) || is_volume_or_numeric_tag(inner)
}

fn split_artist_names(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in s.split([',', '、', '&', '×']) {
        let name = part.trim();
        if !name.is_empty() && !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    out
}

fn split_creator(inner: &str) -> (Vec<String>, Vec<String>) {
    let inner = inner.trim();
    if inner.ends_with(')')
        && let Some(end_byte) = inner.char_indices().next_back().map(|(idx, _)| idx)
        && let Some(open_idx) = match_open(inner, end_byte)
    {
        let group_part = inner[..open_idx].trim();
        let artist_part = inner[open_idx + 1..end_byte].trim();
        if !group_part.is_empty() && !artist_part.is_empty() {
            return (vec![group_part.to_owned()], split_artist_names(artist_part));
        }
        if !artist_part.is_empty() {
            return (Vec::new(), split_artist_names(artist_part));
        }
    }
    (Vec::new(), split_artist_names(inner))
}

pub fn has_ai_marker(raw: &str) -> bool {
    let low = normalize_text(raw).to_lowercase();
    if low.contains("ai生成")
        || low.contains("ai generated")
        || low.contains("ai-generated")
        || low.contains("ai_generated")
        || low.contains("novel ai")
        || low.contains("novelai")
        || low.contains("stable diffusion")
    {
        return true;
    }
    let bytes = low.as_bytes();
    for (idx, _) in low.match_indices("ai") {
        let before = idx
            .checked_sub(1)
            .and_then(|i| bytes.get(i))
            .copied()
            .unwrap_or(b' ');
        let after = bytes.get(idx + 2).copied().unwrap_or(b' ');
        if matches!(before, b'[' | b'(' | b' ')
            && matches!(after, b']' | b')' | b' ')
            && (low[..idx].ends_with('[')
                || low[..idx].ends_with('(')
                || low[..idx].trim_end().ends_with('['))
        {
            return true;
        }
    }
    false
}

/// Parse a comic/doujinshi filename into structured creator, event, parody, language, and flag fields.
pub fn parse_filename(raw: &str) -> ParsedFilename {
    let normalized = normalize_text(raw);
    let mut s = strip_archive_ext(&normalized);
    let mut parsed = ParsedFilename {
        raw: raw.to_owned(),
        ..Default::default()
    };

    // ---- Head: (Event) [Circle (Author)] ----
    let mut creator_taken = false;
    while let Some(bracket) = s.chars().next() {
        if matching_closer(bracket).is_none() {
            break;
        }
        let Some(end_byte) = match_close(s, 0) else {
            break;
        };
        let open_len = bracket.len_utf8();
        let close_len = s[end_byte..].chars().next().map_or(1, char::len_utf8);
        let inner = s[open_len..end_byte].trim();
        let rest = s[end_byte + close_len..].trim();

        let lang = classify_words(inner, LANG_WORDS);
        let flag = classify_words(inner, FLAG_WORDS);
        if let Some(lang) = lang {
            if parsed.language.is_none() {
                parsed.language = Some(lang.to_owned());
            }
            if has_translator_hint(inner) {
                let is_exact_lang = LANG_WORDS
                    .iter()
                    .find(|(k, _)| *k == lang)
                    .is_some_and(|(_, words)| words.contains(&inner.to_lowercase().as_str()));
                if !is_exact_lang {
                    parsed.translators.push(inner.to_owned());
                }
            }
            s = rest;
        } else if let Some(flag) = flag {
            parsed.flags.insert(flag.to_owned());
            s = rest;
        } else if has_translator_hint(inner) {
            parsed.translators.push(inner.to_owned());
            if parsed.language.is_none() && has_cjk_translator_hint(inner) {
                parsed.language = Some("chinese".to_owned());
            }
            s = rest;
        } else if parsed.event.is_none() && ((bracket == '(' && !creator_taken) || is_event(inner))
        {
            parsed.event = Some(inner.to_owned());
            s = rest;
        } else if bracket == '[' && !creator_taken {
            if is_non_creator_bracket(inner) {
                parsed
                    .flags
                    .insert(format!("misc:{}", inner.to_lowercase()));
                s = rest;
            } else {
                let (groups, artists) = split_creator(inner);
                if rest.is_empty() && groups.is_empty() {
                    // Do not treat a standalone `[Title].cbz` with nothing after it as an author.
                    break;
                }
                parsed.groups = groups;
                parsed.artists = artists;
                creator_taken = true;
                s = rest;
            }
        } else {
            parsed
                .flags
                .insert(format!("platform:{}", inner.to_lowercase()));
            s = rest;
        }
    }

    // ---- Tail: (Parody) [Language] [Translator] [Flag] ----
    while let Some((last_idx, closer)) = s.char_indices().next_back() {
        if matching_opener(closer).is_none() {
            break;
        }
        let Some(start_byte) = match_open(s, last_idx) else {
            break;
        };
        if start_byte == 0 {
            break;
        }
        let bracket = s[start_byte..].chars().next().unwrap_or('(');
        let open_len = bracket.len_utf8();
        let inner = s[start_byte + open_len..last_idx].trim();
        let lang = classify_words(inner, LANG_WORDS);
        let flag = classify_words(inner, FLAG_WORDS);

        if let Some(lang) = lang {
            if parsed.language.is_none() {
                parsed.language = Some(lang.to_owned());
            }
            if has_translator_hint(inner) {
                let is_exact_lang = LANG_WORDS
                    .iter()
                    .find(|(k, _)| *k == lang)
                    .is_some_and(|(_, words)| words.contains(&inner.to_lowercase().as_str()));
                if !is_exact_lang {
                    parsed.translators.push(inner.to_owned());
                }
            }
        } else if let Some(flag) = flag {
            parsed.flags.insert(flag.to_owned());
        } else if has_translator_hint(inner) {
            parsed.translators.push(inner.to_owned());
            if parsed.language.is_none() && has_cjk_translator_hint(inner) {
                parsed.language = Some("chinese".to_owned());
            }
        } else if bracket == '(' && parsed.parody.is_none() && !inner.is_empty() {
            parsed.parody = Some(inner.to_owned());
        } else {
            parsed
                .flags
                .insert(format!("misc:{}", inner.to_lowercase()));
        }
        s = s[..start_byte].trim();
    }

    let core = s.trim_matches(|c: char| matches!(c, ' ' | '-' | '_' | '~' | '|'));
    let titles: Vec<String> = core
        .split(" | ")
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    if titles.is_empty() && !core.is_empty() {
        parsed.titles = vec![core.to_owned()];
    } else {
        parsed.titles = titles;
    }

    if has_ai_marker(raw) {
        parsed.flags.insert("ai".to_owned());
    }
    parsed
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventKeyInfo {
    pub display: String,
    pub kind: String,
    pub num: Option<i64>,
    pub key: String,
    pub sort_order: i64,
    pub label: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DoujinFields {
    pub event: Option<String>,
    pub event_kind: Option<String>,
    pub event_num: Option<i64>,
    pub event_key: Option<String>,
    pub event_sort: Option<i64>,
    pub parody: Option<String>,
    pub language: Option<String>,
    pub translators: Vec<String>,
    pub flags: Vec<String>,
    pub groups: Vec<String>,
    pub artists: Vec<String>,
    pub clean_title: Option<String>,
}

fn parse_leading_or_trailing_digits(s: &str) -> Option<i64> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<i64>().ok()
    }
}

fn comiket_sort_and_label(n: i64, display: &str) -> (i64, String) {
    let (year, month, season) = if n >= 99 {
        let y = 2021 + (n - 98) / 2;
        if n % 2 == 0 {
            (y, 8, Some("夏"))
        } else {
            (y, 12, Some("冬"))
        }
    } else if n == 98 {
        (2020, 5, Some("春"))
    } else {
        // C70 was August 2006 and C97 December 2019, two a year.
        let y = 1971 + n / 2;
        if n % 2 == 0 {
            (y, 8, (70..=97).contains(&n).then_some("夏"))
        } else {
            (y, 12, (70..=97).contains(&n).then_some("冬"))
        }
    };
    let sort_order = year * 100 + month;
    let label = match season {
        Some(s) => format!("C{n}（{year} {s}）"),
        None => display.to_owned(),
    };
    (sort_order, label)
}

/// Parse an event name into a sortable key and chronological estimate.
pub fn parse_event_key(raw: &str) -> Option<EventKeyInfo> {
    let normalized = normalize_text(raw);
    let display = normalized.trim();
    if display.is_empty() {
        return None;
    }
    let low = display.to_lowercase();

    // Comiket: C104, Comic Market 104, コミケ104, コミケット104
    let comiket_num = if let Some(rest) = low.strip_prefix('c')
        && rest.bytes().all(|b| b.is_ascii_digit())
        && !rest.is_empty()
    {
        rest.parse::<i64>().ok()
    } else if let Some(rest) = low.strip_prefix("comic market") {
        rest.trim().parse::<i64>().ok()
    } else if let Some(rest) = display.strip_prefix("コミケット") {
        rest.trim().parse::<i64>().ok()
    } else if let Some(rest) = display.strip_prefix("コミケ") {
        rest.trim().parse::<i64>().ok()
    } else {
        None
    };
    if let Some(n) = comiket_num {
        let (sort_order, label) = comiket_sort_and_label(n, display);
        return Some(EventKeyInfo {
            display: format!("C{n}"),
            kind: "comiket".to_owned(),
            num: Some(n),
            key: format!("comiket:{n:06}"),
            sort_order,
            label,
        });
    }

    // COMITIA145 / COMITIA 145
    if let Some(rest) = low.strip_prefix("comitia")
        && let Ok(n) = rest.trim().parse::<i64>()
    {
        let year = 2023 + (n - 145).div_euclid(4);
        let month = [2, 5, 9, 11][(n - 143).rem_euclid(4) as usize];
        return Some(EventKeyInfo {
            display: display.to_owned(),
            kind: "comitia".to_owned(),
            num: Some(n),
            key: format!("comitia:{n:06}"),
            sort_order: year * 100 + month,
            label: display.to_owned(),
        });
    }

    // Reitaisai: 例大祭21, 秋季例大祭10, Reitaisai 21
    let reitaisai_num = if let Some(rest) = display.strip_prefix("秋季例大祭") {
        parse_leading_or_trailing_digits(rest.trim())
    } else if let Some(rest) = display.strip_prefix("例大祭") {
        parse_leading_or_trailing_digits(rest.trim())
    } else if let Some(rest) = low.strip_prefix("reitaisai") {
        rest.trim().parse::<i64>().ok()
    } else {
        None
    };
    if let Some(n) = reitaisai_num {
        return Some(EventKeyInfo {
            display: display.to_owned(),
            kind: "reitaisai".to_owned(),
            num: Some(n),
            key: format!("reitaisai:{n:06}"),
            sort_order: (2003 + n) * 100 + 5,
            label: display.to_owned(),
        });
    }

    // Fancy Frontier: FF42
    if let Some(rest) = low.strip_prefix("ff")
        && let Ok(n) = rest.trim().parse::<i64>()
    {
        let year = 2002 + n / 2;
        let month = if n % 2 == 0 { 2 } else { 8 };
        return Some(EventKeyInfo {
            display: display.to_owned(),
            kind: "ff".to_owned(),
            num: Some(n),
            key: format!("ff:{n:06}"),
            sort_order: year * 100 + month,
            label: display.to_owned(),
        });
    }

    // Suncre: サンクリ / SC
    let suncre_num = if let Some(rest) = display.strip_prefix("サンクリ") {
        parse_leading_or_trailing_digits(rest.trim())
    } else if let Some(rest) = low.strip_prefix("sc")
        && !rest.trim().is_empty()
        && rest.trim().bytes().all(|b| b.is_ascii_digit())
    {
        rest.trim().parse::<i64>().ok()
    } else {
        None
    };
    if let Some(n) = suncre_num {
        return Some(EventKeyInfo {
            display: display.to_owned(),
            kind: "suncre".to_owned(),
            num: Some(n),
            key: format!("suncre:{n:06}"),
            sort_order: 100_000 + n,
            label: display.to_owned(),
        });
    }

    // Kouroumu: 紅楼夢19
    if let Some(rest) = display.strip_prefix("紅楼夢")
        && let Some(n) = parse_leading_or_trailing_digits(rest.trim())
    {
        return Some(EventKeyInfo {
            display: display.to_owned(),
            kind: "kouroumu".to_owned(),
            num: Some(n),
            key: format!("kouroumu:{n:06}"),
            sort_order: (2004 + n) * 100 + 10,
            label: display.to_owned(),
        });
    }

    // Comic1: COMIC1☆23
    if let Some(rest) = low.strip_prefix("comic1") {
        let rest = rest.trim_start_matches(['☆', '★', ' ', '_', '-']);
        if let Some(n) = parse_leading_or_trailing_digits(rest) {
            return Some(EventKeyInfo {
                display: display.to_owned(),
                kind: "comic1".to_owned(),
                num: Some(n),
                key: format!("comic1:{n:06}"),
                sort_order: (2006 + n) * 100 + 5,
                label: display.to_owned(),
            });
        }
    }

    // Date-based: YYYY-MM or YYYY.MM
    for sep in ['-', '.'] {
        if let Some((y_str, m_str)) = display.split_once(sep)
            && y_str.len() == 4
            && y_str.bytes().all(|b| b.is_ascii_digit())
            && (1..=2).contains(&m_str.len())
            && m_str.bytes().all(|b| b.is_ascii_digit())
            && let (Ok(yyyy), Ok(mm)) = (y_str.parse::<i64>(), m_str.parse::<i64>())
            && (1..=12).contains(&mm)
        {
            return Some(EventKeyInfo {
                display: display.to_owned(),
                kind: "date".to_owned(),
                num: Some(yyyy * 100 + mm),
                key: format!("date:{yyyy:04}-{mm:02}"),
                sort_order: yyyy * 100 + mm,
                label: display.to_owned(),
            });
        }
    }

    // Fallback: split trailing digits if present.
    let digit_start = low
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_digit())
        .map(|(i, _)| i)
        .last();
    if let Some(idx) = digit_start
        && let Ok(n) = low[idx..].parse::<i64>()
    {
        let prefix = low[..idx].trim();
        let key = if prefix.is_empty() {
            format!("other:{n:06}")
        } else {
            format!("other:{prefix}:{n:06}")
        };
        return Some(EventKeyInfo {
            display: display.to_owned(),
            kind: "other".to_owned(),
            num: Some(n),
            key,
            sort_order: n,
            label: display.to_owned(),
        });
    }

    Some(EventKeyInfo {
        display: display.to_owned(),
        kind: "other".to_owned(),
        num: None,
        key: format!("other:{low}"),
        sort_order: 0,
        label: display.to_owned(),
    })
}

/// Normalize a title for matching different language/translator editions of the same work.
pub fn normalize_title_key(raw: &str) -> Option<String> {
    let nfkc = komga_core::nfkc(raw).to_lowercase();
    let cleaned: String = nfkc
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '(' | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                        | '【'
                        | '】'
                        | '・'
                        | ':'
                        | '：'
                        | '!'
                        | '！'
                        | '?'
                        | '？'
                        | '~'
                        | '～'
                        | '-'
                        | '_'
                        | '.'
                        | ','
                        | '，'
                        | '。'
                        | '/'
                        | '\\'
                        | '☆'
                        | '★'
                        | '♪'
                )
        })
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn canonical_flag_from_parsed(raw: &str) -> Option<String> {
    if let Some(rest) = raw.strip_prefix("misc:") {
        return match rest.trim() {
            "单行本" | "単行本" | "tankoubon" => Some("tankoubon".to_owned()),
            "anthology" | "合志" | "合集" | "合同誌" | "总集篇" | "総集編" => {
                Some("anthology".to_owned())
            }
            "cg" | "cg集" | "cg 集" | "artist cg" => Some("cg".to_owned()),
            _ => None,
        };
    }
    if raw.starts_with("platform:") {
        return None;
    }
    Some(raw.to_owned())
}

/// Parse a filename into normalized doujinshi database fields.
pub fn extract_doujin_fields(raw: &str) -> DoujinFields {
    let parsed = parse_filename(raw);
    let event_info = parsed.event.as_deref().and_then(parse_event_key);
    let mut translators = Vec::new();
    for tr in parsed.translators {
        let trimmed = tr.trim();
        if !trimmed.is_empty() && !translators.iter().any(|existing| existing == trimmed) {
            translators.push(trimmed.to_owned());
        }
    }
    let mut flags_set = BTreeSet::new();
    for flag in parsed.flags {
        if let Some(canon) = canonical_flag_from_parsed(&flag) {
            flags_set.insert(canon);
        }
    }
    let clean_title = parsed.titles.first().and_then(|t| normalize_title_key(t));

    DoujinFields {
        event: event_info
            .as_ref()
            .map(|e| e.display.clone())
            .or(parsed.event),
        event_kind: event_info.as_ref().map(|e| e.kind.clone()),
        event_num: event_info.as_ref().and_then(|e| e.num),
        event_key: event_info.as_ref().map(|e| e.key.clone()),
        event_sort: event_info.as_ref().map(|e| e.sort_order),
        parody: parsed
            .parody
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty()),
        language: parsed.language,
        translators,
        flags: flags_set.into_iter().collect(),
        groups: parsed.groups,
        artists: parsed.artists,
        clean_title,
    }
}

#[cfg(test)]
mod doujin_tests {
    use super::*;

    #[test]
    fn event_keys_sort_within_series_and_chronologically() {
        let c99 = parse_event_key("C99").unwrap();
        let c103 = parse_event_key("C103").unwrap();
        let c104 = parse_event_key("C104").unwrap();
        let c105 = parse_event_key("Comic Market 105").unwrap();
        assert_eq!(c104.key, "comiket:000104");
        assert_eq!(c105.key, "comiket:000105");
        assert!(c99.key < c103.key && c103.key < c104.key && c104.key < c105.key);
        assert!(c99.sort_order < c103.sort_order && c103.sort_order < c104.sort_order);

        for (name, label, sort_order) in [
            ("C84", "C84（2013 夏）", 201308),
            ("C93", "C93（2017 冬）", 201712),
            ("C97", "C97（2019 冬）", 201912),
            ("C98", "C98（2020 春）", 202005),
            ("C99", "C99（2021 冬）", 202112),
            ("C108", "C108（2026 夏）", 202608),
        ] {
            let info = parse_event_key(name).unwrap();
            assert_eq!((info.label.as_str(), info.sort_order), (label, sort_order));
        }

        let com145 = parse_event_key("COMITIA145").unwrap();
        let com150 = parse_event_key("COMITIA 150").unwrap();
        assert_eq!(com145.key, "comitia:000145");
        assert!(com145.key < com150.key);
        assert!(com145.sort_order < com150.sort_order);

        let r21 = parse_event_key("例大祭21").unwrap();
        assert_eq!(r21.kind, "reitaisai");
        assert_eq!(r21.key, "reitaisai:000021");

        let ff42 = parse_event_key("FF42").unwrap();
        assert_eq!(ff42.kind, "ff");
        assert_eq!(ff42.key, "ff:000042");

        let dt = parse_event_key("2024-08").unwrap();
        assert_eq!(dt.kind, "date");
        assert_eq!(dt.sort_order, 202408);
    }

    #[test]
    fn extract_doujin_fields_maps_flags_and_clean_title() {
        let f = extract_doujin_fields(
            "(C104) [某某工房 (青空ミナト)] 夏の終わりの約束 (原神) [某某汉化组] [DL版] [全彩] [无修正].cbz",
        );
        assert_eq!(f.event.as_deref(), Some("C104"));
        assert_eq!(f.event_key.as_deref(), Some("comiket:000104"));
        assert_eq!(f.parody.as_deref(), Some("原神"));
        assert_eq!(f.language.as_deref(), Some("chinese"));
        assert_eq!(f.translators, vec!["某某汉化组"]);
        assert_eq!(f.flags, vec!["colorized", "digital", "uncensored"]);
        assert_eq!(f.groups, vec!["某某工房"]);
        assert_eq!(f.artists, vec!["青空ミナト"]);
        assert_eq!(f.clean_title.as_deref(), Some("夏の終わりの約束"));
    }
}
