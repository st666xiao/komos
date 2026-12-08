use crate::util::regex::{compile_legado, LegadoRegex};
use crate::LegadoError;
use encoding_rs::{Encoding, BIG5, GB18030, UTF_16BE, UTF_16LE, UTF_8};
use serde::{Deserialize, Serialize};

const SAMPLE_BYTES: usize = 512 * 1024;
const MAX_CHAPTER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TxtRule {
    pub name: String,
    pub pattern: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TxtChapter {
    pub index: usize,
    pub title: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub is_volume: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TxtSplitResult {
    pub encoding: String,
    pub chapters: Vec<TxtChapter>,
}

pub fn default_txt_rules() -> Vec<TxtRule> {
    vec![TxtRule {
        name: "章节与分卷".into(),
        pattern: HEADING_PATTERN.into(),
        enabled: true,
    }]
}

pub fn split_txt(bytes: &[u8], rules: &[TxtRule]) -> Result<TxtSplitResult, LegadoError> {
    let (encoding, bom) = detect_encoding(bytes);
    let patterns = rules
        .iter()
        .filter(|rule| rule.enabled)
        .map(|rule| {
            compile_legado(&rule.pattern)
                .map_err(|e| LegadoError::Parse(format!("{}: {e}", rule.name)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let lines = || byte_lines(bytes, bom, encoding);
    let mut hits = vec![0; patterns.len()];
    for (start, end) in lines().take_while(|(start, _)| *start < SAMPLE_BYTES) {
        if end > SAMPLE_BYTES {
            break;
        }
        let (text, _) = encoding.decode_without_bom_handling(&bytes[start..end]);
        let title = text.trim();
        for (regex, hits) in patterns.iter().zip(&mut hits) {
            if is_chapter_heading(title, regex) || is_bracketed_heading(title, regex) {
                *hits += 1;
            }
        }
    }
    let mut ranges = Vec::new();
    let choice = hits
        .iter()
        .enumerate()
        .max_by_key(|(index, hits)| (**hits, std::cmp::Reverse(*index)));
    let mut title = "正文".to_owned();
    let mut start = bom;
    if let Some((index, _)) = choice {
        let regex = &patterns[index];
        for (line_start, line_end) in lines() {
            if line_end - line_start > 1024 {
                continue;
            }
            let (text, _) = encoding.decode_without_bom_handling(&bytes[line_start..line_end]);
            let heading = text.trim();
            if is_chapter_heading(heading, regex) || is_bracketed_heading(heading, regex) {
                let end = trim_line_end(bytes, start, line_start, encoding);
                if title != "正文"
                    || !encoding
                        .decode_without_bom_handling(&bytes[start..end])
                        .0
                        .trim()
                        .is_empty()
                {
                    if title == "正文" {
                        title = "序章".into();
                    }
                    ranges.push((title, start, end));
                }
                title = heading.to_owned();
                start = line_end;
            }
        }
    }
    ranges.push((
        title,
        start,
        trim_line_end(bytes, start, bytes.len(), encoding),
    ));

    let mut chapters = Vec::new();
    for (title, mut start, end) in ranges {
        let mut part = 1;
        loop {
            let stop = piece_end(bytes, start, end, encoding);
            chapters.push(TxtChapter {
                index: chapters.len(),
                title: if part == 1 {
                    title.clone()
                } else {
                    format!("{title}（{part}）")
                },
                byte_start: start,
                byte_end: stop,
                is_volume: start == stop && is_volume_title(&title),
            });
            if stop == end {
                break;
            }
            start = stop;
            part += 1;
        }
    }
    Ok(TxtSplitResult {
        encoding: if encoding == GB18030 {
            "GB18030"
        } else {
            encoding.name()
        }
        .to_owned(),
        chapters,
    })
}

pub fn read_txt_chapter(
    bytes: &[u8],
    encoding: &str,
    chapter: &TxtChapter,
) -> Result<String, LegadoError> {
    let encoding = Encoding::for_label(encoding.as_bytes())
        .ok_or_else(|| LegadoError::InvalidArgument("未知 TXT 编码".into()))?;
    let range = bytes
        .get(chapter.byte_start..chapter.byte_end)
        .ok_or_else(|| LegadoError::InvalidArgument("TXT 章节区间越界".into()))?;
    Ok(encoding.decode_without_bom_handling(range).0.into_owned())
}

fn detect_encoding(bytes: &[u8]) -> (&'static Encoding, usize) {
    if let Some(result) = Encoding::for_bom(bytes) {
        return result;
    }
    if std::str::from_utf8(bytes).is_ok() {
        return (UTF_8, 0);
    }
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(bytes, true);
    let encoding = if detector.guess(None, false) == BIG5 {
        BIG5
    } else {
        GB18030
    };
    (encoding, 0)
}

fn byte_lines<'a>(
    bytes: &'a [u8],
    start: usize,
    encoding: &'static Encoding,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    let mut offset = start;
    std::iter::from_fn(move || {
        if offset >= bytes.len() {
            return None;
        }
        let start = offset;
        while offset < bytes.len() {
            if let Some((ch, width)) = line_marker(&bytes[offset..], encoding) {
                offset += width;
                if ch == b'\r' {
                    if let Some((b'\n', width)) = line_marker(&bytes[offset..], encoding) {
                        offset += width;
                    }
                }
                break;
            }
            offset += if is_utf16(encoding) {
                2.min(bytes.len() - offset)
            } else {
                1
            };
        }
        Some((start, offset))
    })
}

fn is_utf16(encoding: &'static Encoding) -> bool {
    encoding == UTF_16BE || encoding == UTF_16LE
}

fn line_marker(bytes: &[u8], encoding: &'static Encoding) -> Option<(u8, usize)> {
    let (ch, width) = if encoding == UTF_16LE {
        if bytes.get(1) != Some(&0) {
            return None;
        }
        (*bytes.first()?, 2)
    } else if encoding == UTF_16BE {
        if bytes.first() != Some(&0) {
            return None;
        }
        (*bytes.get(1)?, 2)
    } else {
        (*bytes.first()?, 1)
    };
    matches!(ch, b'\r' | b'\n').then_some((ch, width))
}

fn trim_line_end(bytes: &[u8], start: usize, mut end: usize, encoding: &'static Encoding) -> usize {
    let width = if is_utf16(encoding) { 2 } else { 1 };
    while end >= start + width && line_marker(&bytes[end - width..end], encoding).is_some() {
        end -= width;
    }
    end
}

fn piece_end(bytes: &[u8], start: usize, end: usize, encoding: &'static Encoding) -> usize {
    if end - start <= MAX_CHAPTER_BYTES {
        return end;
    }
    let mut offset = start;
    let mut last_line = start;
    while offset < start + MAX_CHAPTER_BYTES {
        let tail = &bytes[offset..end];
        if let Some((ch, width)) = line_marker(tail, encoding) {
            offset += width;
            if ch == b'\n'
                || !matches!(line_marker(&bytes[offset..end], encoding), Some((b'\n', _)))
            {
                last_line = offset;
            }
        } else {
            offset += char_width(tail, encoding).min(end - offset);
        }
    }
    if last_line > start {
        last_line
    } else {
        offset
    }
}

fn char_width(bytes: &[u8], encoding: &'static Encoding) -> usize {
    let first = bytes[0];
    if is_utf16(encoding) {
        let high_byte = if encoding == UTF_16LE {
            bytes.get(1).copied().unwrap_or(0)
        } else {
            first
        };
        if (0xd8..=0xdb).contains(&high_byte) {
            4
        } else {
            2
        }
    } else if encoding == UTF_8 {
        match first {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 1,
        }
    } else if (0x81..=0xfe).contains(&first) {
        match bytes.get(1) {
            Some(b'0'..=b'9') if encoding == GB18030 => 4,
            Some(0x40..=0xfe) => 2,
            _ => 1,
        }
    } else {
        1
    }
}

const HEADING_PATTERN: &str = r"^(?:第[\p{N}零〇一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]+[章节回卷部集篇]|卷[\p{N}零〇一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟]+)(?:$|[\s:：、.．\-—].*|[^\s:：、.．\-—](?:.*[^。！？!?；;，,、])?)$";

/// 整行被成对括号包住的标题，如 `【第一卷】`、`（第二章 初见）`、`「楔子」`。
///
/// 这类写法在中医/出版排版里很常见，裸正则因为开头是 `【` 匹配不上，整行会被
/// 当成正文吞进上一章。legado 有对应规则（`特殊符号 标题(成对)`，默认关闭）；
/// 这里只在**去掉括号后整行仍是一个标题**时才认，因此不会把 `【此处删除】`
/// 这种夹在正文里的提示语误判成分章。
fn is_bracketed_heading(line: &str, heading_re: &LegadoRegex) -> bool {
    const PAIRS: &[(char, char)] = &[
        ('【', '】'),
        ('〔', '〕'),
        ('〖', '〗'),
        ('「', '」'),
        ('『', '』'),
        ('《', '》'),
        ('〈', '〉'),
        ('（', '）'),
        ('(', ')'),
        ('[', ']'),
        ('［', '］'),
    ];
    let mut chars = line.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let Some(last) = line.chars().next_back() else {
        return false;
    };
    if !PAIRS
        .iter()
        .any(|(open, close)| *open == first && *close == last)
    {
        return false;
    }
    // `【】` 里除了标题不该再有换行/多余空白，直接取内层再走一遍标题判定。
    let inner = line[first.len_utf8()..line.len() - last.len_utf8()].trim();
    !inner.is_empty() && is_chapter_heading(inner, heading_re)
}

/// 标题本身是不是"卷/部/篇/集"这一层，而不是具体的"章/回/节"。
///
/// 用来决定空正文的章节是**卷标题页**还是**真正的解析异常**：只有卷级标题
/// 后面紧跟下一章（正文天然为空）才属于正常排版。
fn is_volume_title(line: &str) -> bool {
    // 先剥掉成对括号，`【第一卷】` 与 `第一卷` 判定一致。
    let trimmed = line.trim();
    let inner = trimmed
        .strip_prefix([
            '【', '〔', '〖', '「', '『', '《', '〈', '（', '(', '[', '［',
        ])
        .and_then(|rest| {
            rest.strip_suffix([
                '】', '〕', '〗', '」', '』', '》', '〉', '）', ')', ']', '］',
            ])
        })
        .unwrap_or(trimmed);
    let rest = inner.trim();
    // 卷名可能带副标题（`第一卷 风起云涌`），只看开头那一段。
    let head: String = rest
        .chars()
        .take_while(|ch| !ch.is_whitespace() && !matches!(ch, ':' | '：' | '、' | '.' | '．'))
        .collect();
    let is_digit = |ch: char| {
        ch.is_ascii_digit()
            || "零〇一二两三四五六七八九十百千万壹贰叁肆伍陆柒捌玖拾佰仟".contains(ch)
    };
    // 两种卷级写法都要认：
    //   `第一卷` / `第二部` —— 序号在单位前面（末位是单位字）
    //   `卷五`              —— 单位在序号前面（首位是单位字）
    let chars: Vec<char> = head.chars().collect();
    let ends_with_unit = chars
        .last()
        .is_some_and(|ch| matches!(ch, '卷' | '部' | '篇' | '集'));
    let starts_with_unit = chars.first() == Some(&'卷');
    if !ends_with_unit && !starts_with_unit {
        return false;
    }
    // 必须有数字部分，否则「卷」单独一个字不认。
    chars.iter().any(|ch| is_digit(*ch))
}

fn is_chapter_heading(line: &str, re: &LegadoRegex) -> bool {
    if line.is_empty() || line.chars().count() > 80 {
        return false;
    }
    re.is_match(line)
}
