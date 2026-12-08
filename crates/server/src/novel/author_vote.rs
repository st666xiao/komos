//! Correct a wrong author when a book is added to the shelf.
//!
//! Some sources return site text ("全文免费阅读") as the author, which then rejects every honest
//! swap candidate. Recent searches know what the other sources say about the same title, but a
//! majority alone is not proof: a lesser-known book may share its title with a famous one. The
//! majority author is only used when the book's own table of contents also contains the latest
//! chapters that the majority's sources report.

use super::{
    title_match::{clean_author_field, normalize_author, normalize_title},
    toc_check::chapter_name_core,
};
use komga_legado::{BookChapter, SearchBook};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_SEARCHES: usize = 4;
const MAX_VOTES_PER_SEARCH: usize = 5_000;
const MIN_MAJORITY_SOURCES: usize = 5;
/// The majority must be at least 3 of 5 sources that name an author for this title.
const MAJORITY_NUMERATOR: usize = 3;
const MAJORITY_DENOMINATOR: usize = 5;
/// An author that two sources agree on is not treated as site noise.
const MAX_CURRENT_AUTHOR_SOURCES: usize = 1;
const MIN_TOC_EVIDENCE_SOURCES: usize = 2;
const MIN_EVIDENCE_CORE_CHARS: usize = 3;
const MIN_EVIDENCE_NAME_CHARS: usize = 2;
/// One shared chapter name is only evidence when it is long and more sources agree on it.
const SINGLE_CORE_SOURCES: usize = 3;
const SINGLE_CORE_CHARS: usize = 4;
const CHAPTER_NUMBERING: &str =
    "零〇一二三四五六七八九十百千万两壹贰叁肆伍陆柒捌玖拾第章节回话話卷集篇上中下";
const PLACEHOLDER_AUTHORS: &[&str] = &[
    "佚名", "未知", "匿名", "无名", "無名", "不详", "不詳", "未详", "暂无", "作者", "网络", "网友",
    "其他", "本站", "unknown", "null", "none",
];
const SITE_TEXT_WORDS: &[&str] = &[
    "免费",
    "全文",
    "最新章节",
    "小说网",
    "在线阅读",
    "txt",
    "下载",
    "www.",
    ".com",
];
/// Latest chapters that unrelated books share.
const GENERIC_CHAPTER_WORDS: &[&str] = &[
    "感言",
    "大结局",
    "完结",
    "完本",
    "结束",
    "后记",
    "尾声",
    "终章",
    "番外",
    "新书",
    "请假",
    "公告",
    "通知",
    "最终章",
    "全书完",
    "上架",
    "月票",
    "订阅",
    "推荐",
    "更新",
    "最新章节",
    "连载",
];

#[derive(Debug, Clone)]
struct Vote {
    source_url: String,
    author_key: String,
    author: String,
    last_chapter_core: String,
}

#[derive(Debug, Default)]
pub(crate) struct SearchVotes {
    by_title: HashMap<String, Vec<Vote>>,
    count: usize,
}

impl SearchVotes {
    pub(crate) fn record(&mut self, source_url: &str, book: &SearchBook) {
        let author = clean_author_field(&book.author);
        let author_key = normalize_author(&author);
        let title_key = normalize_title(&book.name).base_normalized;
        if title_key.is_empty() || self.count >= MAX_VOTES_PER_SEARCH {
            return;
        }
        self.by_title.entry(title_key).or_default().push(Vote {
            source_url: source_url.to_owned(),
            author_key,
            author,
            last_chapter_core: evidence_core(book.last_chapter.as_deref().unwrap_or_default()),
        });
        self.count += 1;
    }
}

/// The last few searches, updated while they are still running.
#[derive(Debug, Default)]
pub(crate) struct RecentSearches {
    searches: Mutex<VecDeque<Arc<Mutex<SearchVotes>>>>,
}

impl RecentSearches {
    pub(crate) fn start(&self) -> Arc<Mutex<SearchVotes>> {
        let votes = Arc::new(Mutex::new(SearchVotes::default()));
        let mut searches = self.searches.lock().unwrap();
        searches.push_front(Arc::clone(&votes));
        searches.truncate(MAX_SEARCHES);
        votes
    }

    /// Sources that recently returned a book with this title; they are worth asking first.
    pub(crate) fn sources_with_title(&self, title: &str) -> HashSet<String> {
        self.votes_for(title)
            .into_iter()
            .map(|vote| vote.source_url)
            .collect()
    }

    fn votes_for(&self, title: &str) -> Vec<Vote> {
        let title_key = normalize_title(title).base_normalized;
        if title_key.is_empty() {
            return Vec::new();
        }
        let searches: Vec<_> = self.searches.lock().unwrap().iter().cloned().collect();
        let mut votes = Vec::new();
        for search in searches {
            let search = search.lock().unwrap();
            votes.extend(
                search
                    .by_title
                    .get(&title_key)
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
        }
        votes
    }

    /// The author to store instead of `author`, or `None` to keep it.
    pub(crate) fn corrected_author(
        &self,
        title: &str,
        author: &str,
        chapters: &[BookChapter],
    ) -> Option<String> {
        let mut votes = self.votes_for(title);
        votes.retain(|v| !is_placeholder_author(&v.author_key));
        decide(&votes, &normalize_author(author), chapters)
    }
}

/// A chapter name distinctive enough to identify a book, or an empty string.
fn evidence_core(title: &str) -> String {
    let core = chapter_name_core(title);
    // "123章", "Chapter 12" or "（上）" say nothing once numbering is taken away.
    let name = core.replace("chapter", "").replace("正文", "");
    let name_chars = name
        .chars()
        .filter(|c| c.is_alphabetic() && !CHAPTER_NUMBERING.contains(*c))
        .count();
    if core.chars().count() < MIN_EVIDENCE_CORE_CHARS
        || name_chars < MIN_EVIDENCE_NAME_CHARS
        || GENERIC_CHAPTER_WORDS.iter().any(|w| core.contains(w))
    {
        return String::new();
    }
    core
}

/// "佚名" or site text: no reason to replace anything, and nothing worth protecting.
fn is_placeholder_author(author_key: &str) -> bool {
    author_key.is_empty()
        || PLACEHOLDER_AUTHORS.contains(&author_key)
        || SITE_TEXT_WORDS.iter().any(|w| author_key.contains(w))
}

fn decide(votes: &[Vote], current: &str, chapters: &[BookChapter]) -> Option<String> {
    let mut sources = HashSet::new();
    let mut by_author: HashMap<&str, HashSet<&str>> = HashMap::new();
    for vote in votes {
        sources.insert(vote.source_url.as_str());
        by_author
            .entry(&vote.author_key)
            .or_default()
            .insert(&vote.source_url);
    }
    let (&majority, supporters) = by_author
        .iter()
        .max_by(|a, b| a.1.len().cmp(&b.1.len()).then(b.0.cmp(a.0)))?;
    let current_support = by_author.get(current).map_or(0, HashSet::len);
    if majority == current
        || supporters.len() < MIN_MAJORITY_SOURCES
        || supporters.len() * MAJORITY_DENOMINATOR < sources.len() * MAJORITY_NUMERATOR
        || current_support > MAX_CURRENT_AUTHOR_SOURCES
    {
        return None;
    }

    let toc: HashSet<String> = chapters
        .iter()
        .filter(|c| !c.is_volume)
        .map(|c| evidence_core(&c.title))
        .filter(|core| !core.is_empty())
        .collect();
    let mut evidence: HashMap<&str, HashSet<&str>> = HashMap::new();
    for vote in votes {
        if vote.author_key == majority && toc.contains(&vote.last_chapter_core) {
            evidence
                .entry(&vote.last_chapter_core)
                .or_default()
                .insert(&vote.source_url);
        }
    }
    let evidence_sources: HashSet<&str> = evidence.values().flatten().copied().collect();
    let proven = (evidence.len() >= 2 && evidence_sources.len() >= MIN_TOC_EVIDENCE_SOURCES)
        || evidence.iter().any(|(core, sources)| {
            sources.len() >= SINGLE_CORE_SOURCES && core.chars().count() >= SINGLE_CORE_CHARS
        });
    if !proven {
        return None;
    }

    // Sources may write the same author with different spacing; store the most common spelling.
    let mut spellings: HashMap<&str, usize> = HashMap::new();
    for vote in votes.iter().filter(|v| v.author_key == majority) {
        *spellings.entry(&vote.author).or_default() += 1;
    }
    spellings
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))
        .map(|(author, _)| author.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, author: &str, last_chapter: &str) -> SearchBook {
        serde_json::from_value(serde_json::json!({
            "name": name, "author": author, "bookUrl": "https://example.invalid/b",
            "lastChapter": last_chapter,
        }))
        .unwrap()
    }

    fn toc(titles: &[&str]) -> Vec<BookChapter> {
        titles
            .iter()
            .map(|t| {
                serde_json::from_value(serde_json::json!({
                    "title": t, "url": "u", "index": 0, "isVolume": false,
                }))
                .unwrap()
            })
            .collect()
    }

    fn searches(hits: &[(&str, &str, &str)]) -> RecentSearches {
        let recent = RecentSearches::default();
        let votes = recent.start();
        for (i, (name, author, last)) in hits.iter().enumerate() {
            votes
                .lock()
                .unwrap()
                .record(&format!("https://s{i}.invalid"), &hit(name, author, last));
        }
        recent
    }

    const LAST: &str = "第144章 灰雾之上";

    fn majority() -> Vec<(&'static str, &'static str, &'static str)> {
        vec![
            ("雾都", "墨鱼", LAST),
            ("《雾都》", "作者：墨鱼", "第一百四十四章 灰雾之上"),
            ("雾都", "墨 鱼", "第140章 旧日"),
            ("雾都", "墨鱼", LAST),
            ("雾都", "墨鱼", "完本感言"),
            ("雾都", "全文免费阅读", LAST),
        ]
    }

    #[test]
    fn site_text_is_replaced_by_the_author_most_sources_name() {
        let r = searches(&majority());
        let chapters = toc(&["第1章 绯红之月", LAST]);
        for author in ["全文免费阅读", "佚名", ""] {
            assert_eq!(
                r.corrected_author("雾都", author, &chapters).as_deref(),
                Some("墨鱼"),
                "{author}"
            );
        }
        assert_eq!(r.corrected_author("雾都", "作者: 墨鱼", &chapters), None);
    }

    #[test]
    fn another_book_with_the_same_title_keeps_its_author() {
        let r = searches(&majority());
        // Neither its chapters, nor one only sharing a generic closing chapter, are evidence.
        let other = toc(&["第1章 山村少年", "第2章 完本感言", "第3章 旧日"]);
        assert_eq!(r.corrected_author("雾都", "小作者", &other), None);
        // Two sources quoting the same chapter are not enough; two different chapters are.
        let mut two = majority();
        two[3].2 = "";
        let r = searches(&two);
        assert_eq!(r.corrected_author("雾都", "小作者", &toc(&[LAST])), None);
        assert!(
            r.corrected_author("雾都", "小作者", &toc(&[LAST, "第9章 旧日之主"]))
                .is_none()
        );
        two[2].2 = "第140章 旧日之主";
        let r = searches(&two);
        assert!(
            r.corrected_author("雾都", "小作者", &toc(&[LAST, "第9章 旧日之主"]))
                .is_some()
        );
    }

    #[test]
    fn bare_numbering_and_placeholders_prove_nothing() {
        for title in [
            "123章",
            "一百二十三章",
            "Chapter 123",
            "第900章（求月票）",
            "第9章（上）",
            "第12章",
        ] {
            assert_eq!(evidence_core(title), "", "{title}");
        }
        assert_ne!(evidence_core("第144章 在现代（二十二）"), "");

        // "佚名" never wins, and several sources saying it do not protect it.
        let mut anonymous = vec![("雾都", "佚名", LAST); 6];
        anonymous.push(("雾都", "墨鱼", LAST));
        let chapters = toc(&[LAST]);
        let r = searches(&anonymous);
        assert_eq!(r.corrected_author("雾都", "墨鱼", &chapters), None);
        let mut known = majority();
        known.extend([("雾都", "佚名", LAST); 4]);
        let r = searches(&known);
        assert_eq!(
            r.corrected_author("雾都", "佚名", &chapters).as_deref(),
            Some("墨鱼")
        );
    }

    #[test]
    fn weak_or_disputed_majorities_change_nothing() {
        let chapters = toc(&[LAST]);
        let few = searches(&majority()[..4]);
        assert_eq!(few.corrected_author("雾都", "佚名", &chapters), None);

        // Two sources agree on the current author.
        let mut agreed = majority();
        agreed.extend([("雾都", "小作者", LAST); 2]);
        let r = searches(&agreed);
        assert_eq!(r.corrected_author("雾都", "小作者", &chapters), None);

        // Five supporters out of nine is under 60 %.
        let mut split = majority();
        for name in ["甲", "乙", "丙", "丁"] {
            split.push(("雾都", name, LAST));
        }
        let r = searches(&split);
        assert_eq!(r.corrected_author("雾都", "佚名", &chapters), None);
    }

    #[test]
    fn repeats_from_one_source_and_other_titles_do_not_count() {
        let chapters = toc(&[LAST]);
        let recent = RecentSearches::default();
        let votes = recent.start();
        for _ in 0..8 {
            let mut votes = votes.lock().unwrap();
            votes.record("https://one.invalid", &hit("雾都", "墨鱼", LAST));
        }
        for i in 0..8 {
            let mut votes = votes.lock().unwrap();
            votes.record(
                &format!("https://s{i}.invalid"),
                &hit("雾都（同人）", "墨鱼", LAST),
            );
        }
        assert_eq!(recent.corrected_author("雾都", "佚名", &chapters), None);
        assert_eq!(
            RecentSearches::default().corrected_author("雾都", "佚名", &chapters),
            None
        );
    }

    #[test]
    fn sources_that_returned_the_title_are_known_even_without_an_author() {
        let r = searches(&[
            ("雾都", "墨鱼", LAST),
            ("《雾都》", "", ""),
            ("雾都（同人）", "墨鱼", LAST),
            ("别的书", "墨鱼", LAST),
        ]);
        let known = r.sources_with_title("雾都");
        assert_eq!(
            known,
            HashSet::from(["https://s0.invalid".into(), "https://s1.invalid".into()])
        );
        assert!(r.sources_with_title("").is_empty());
    }

    #[test]
    fn searches_are_bounded_and_readable_while_running() {
        let recent = RecentSearches::default();
        let votes = recent.start();
        for i in 0..6 {
            votes
                .lock()
                .unwrap()
                .record(&format!("https://s{i}.invalid"), &hit("雾都", "墨鱼", LAST));
        }
        let chapters = toc(&[LAST]);
        assert!(recent.corrected_author("雾都", "佚名", &chapters).is_some());
        for _ in 0..MAX_SEARCHES {
            recent.start();
        }
        assert!(recent.corrected_author("雾都", "佚名", &chapters).is_none());
        let mut full = SearchVotes::default();
        for i in 0..MAX_VOTES_PER_SEARCH + 10 {
            full.record(&format!("s{i}"), &hit("雾都", "墨鱼", LAST));
        }
        assert_eq!(full.count, MAX_VOTES_PER_SEARCH);
    }
}
