use std::borrow::Cow;

pub const DEFAULT_BACKTRACK_LIMIT: usize = 100_000;

#[derive(Debug, Clone)]
pub struct LegadoRegex(InnerRegex);

#[derive(Debug, Clone)]
enum InnerRegex {
    Fast(regex::Regex),
    Fancy(fancy_regex::Regex),
}

#[derive(Debug, Clone, Copy)]
pub struct LegadoMatch<'t> {
    start: usize,
    end: usize,
    matched: &'t str,
}

impl<'t> LegadoMatch<'t> {
    pub fn as_str(&self) -> &'t str {
        self.matched
    }

    pub fn start(&self) -> usize {
        self.start
    }

    pub fn end(&self) -> usize {
        self.end
    }
}

pub enum LegadoCaptures<'t> {
    Fast(regex::Captures<'t>),
    Fancy(fancy_regex::Captures<'t, str>),
}

impl<'t> LegadoCaptures<'t> {
    pub fn get(&self, index: usize) -> Option<LegadoMatch<'t>> {
        match self {
            Self::Fast(caps) => caps.get(index).map(|m| LegadoMatch {
                start: m.start(),
                end: m.end(),
                matched: m.as_str(),
            }),
            Self::Fancy(caps) => caps.get(index).map(|m| LegadoMatch {
                start: m.start(),
                end: m.end(),
                matched: m.as_str(),
            }),
        }
    }
}

pub enum LegadoCapturesIter<'r, 't> {
    Fast(regex::CaptureMatches<'r, 't>),
    Fancy(fancy_regex::CaptureMatches<'r, 't, str>),
}

impl<'r, 't> Iterator for LegadoCapturesIter<'r, 't> {
    type Item = LegadoCaptures<'t>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Fast(iter) => iter.next().map(LegadoCaptures::Fast),
            Self::Fancy(iter) => match iter.next() {
                Some(Ok(caps)) => Some(LegadoCaptures::Fancy(caps)),
                // 回溯超限或运行时错误按无更多匹配处理，不能卡死或 panic
                Some(Err(_)) | None => None,
            },
        }
    }
}

/// 编译书源或用户提供的正则表达式：优先使用线性时间 `regex`，不支持的特性
/// （如前后查找 `(?=…)` / `(?<=…)`、反向引用 `\1`、占有量词 `*+`）回退到
/// 带 `backtrack_limit` 保护的 `fancy-regex`。
pub fn compile_legado(pattern: &str) -> Result<LegadoRegex, String> {
    if let Ok(re) = regex::Regex::new(pattern) {
        return Ok(LegadoRegex(InnerRegex::Fast(re)));
    }
    fancy_regex::RegexBuilder::new(pattern)
        .backtrack_limit(DEFAULT_BACKTRACK_LIMIT)
        .build()
        .map(|re| LegadoRegex(InnerRegex::Fancy(re)))
        .map_err(|err| err.to_string())
}

impl LegadoRegex {
    pub fn is_match(&self, text: &str) -> bool {
        match &self.0 {
            InnerRegex::Fast(re) => re.is_match(text),
            InnerRegex::Fancy(re) => re.is_match(text).unwrap_or(false),
        }
    }

    pub fn find<'t>(&self, text: &'t str) -> Option<LegadoMatch<'t>> {
        match &self.0 {
            InnerRegex::Fast(re) => re.find(text).map(|m| LegadoMatch {
                start: m.start(),
                end: m.end(),
                matched: m.as_str(),
            }),
            InnerRegex::Fancy(re) => re.find(text).ok().flatten().map(|m| LegadoMatch {
                start: m.start(),
                end: m.end(),
                matched: m.as_str(),
            }),
        }
    }

    pub fn captures<'t>(&self, text: &'t str) -> Option<LegadoCaptures<'t>> {
        match &self.0 {
            InnerRegex::Fast(re) => re.captures(text).map(LegadoCaptures::Fast),
            InnerRegex::Fancy(re) => re.captures(text).ok().flatten().map(LegadoCaptures::Fancy),
        }
    }

    pub fn captures_iter<'r, 't>(&'r self, text: &'t str) -> LegadoCapturesIter<'r, 't> {
        match &self.0 {
            InnerRegex::Fast(re) => LegadoCapturesIter::Fast(re.captures_iter(text)),
            InnerRegex::Fancy(re) => LegadoCapturesIter::Fancy(re.captures_iter(text)),
        }
    }

    pub fn replace<'t>(&self, text: &'t str, replacement: &str) -> Cow<'t, str> {
        match &self.0 {
            InnerRegex::Fast(re) => re.replace(text, replacement),
            InnerRegex::Fancy(re) => {
                let Ok(Some(caps)) = re.captures(text) else {
                    return Cow::Borrowed(text);
                };
                let Some(whole) = caps.get(0) else {
                    return Cow::Borrowed(text);
                };
                let mut out = String::with_capacity(text.len());
                out.push_str(&text[..whole.start()]);
                caps.expand(replacement, &mut out);
                out.push_str(&text[whole.end()..]);
                Cow::Owned(out)
            }
        }
    }

    pub fn replace_all<'t>(&self, text: &'t str, replacement: &str) -> Cow<'t, str> {
        match &self.0 {
            InnerRegex::Fast(re) => re.replace_all(text, replacement),
            InnerRegex::Fancy(re) => {
                let mut out = String::new();
                let mut last = 0usize;
                let mut matched_any = false;
                for cap_res in re.captures_iter(text) {
                    let Ok(caps) = cap_res else {
                        // 若首轮即超回溯上限，直接保留原文；若已替换部分，补齐剩余文本。
                        if !matched_any {
                            return Cow::Borrowed(text);
                        }
                        break;
                    };
                    let Some(whole) = caps.get(0) else {
                        continue;
                    };
                    matched_any = true;
                    out.push_str(&text[last..whole.start()]);
                    caps.expand(replacement, &mut out);
                    last = whole.end();
                }
                if !matched_any {
                    return Cow::Borrowed(text);
                }
                out.push_str(&text[last..]);
                Cow::Owned(out)
            }
        }
    }
}
