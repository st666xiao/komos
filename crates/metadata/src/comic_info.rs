use chrono::NaiveDate;
use icu_locale::{Locale, LocaleCanonicalizer};
use quick_xml::{Reader, events::Event};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::Cursor;

pub(crate) trait MetadataProvider {
    fn read(&self, bytes: &[u8]) -> Option<ProviderPatch>;
}

pub(crate) struct ComicInfoProvider;

impl MetadataProvider for ComicInfoProvider {
    fn read(&self, bytes: &[u8]) -> Option<ProviderPatch> {
        let bytes = xml_bytes(bytes)?;
        if !is_comic_info(&bytes) {
            return None;
        }
        let info: ComicInfo = match bytes {
            Cow::Borrowed(bytes) => quick_xml::de::from_reader(Cursor::new(bytes)).ok()?,
            Cow::Owned(bytes) => quick_xml::de::from_str(std::str::from_utf8(&bytes).ok()?).ok()?,
        };
        let book = info.book_patch();
        let cached = info.cached_patch(book.as_ref());
        Some(ProviderPatch { book, cached })
    }
}

pub(crate) struct ProviderPatch {
    pub book: Option<BookPatch>,
    pub cached: CachedPatch,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct CachedPatch {
    pub number: Option<String>,
    pub number_sort: Option<f64>,
    pub title: Option<String>,
    pub volume: Option<i32>,
    pub publisher: Option<String>,
    pub language: Option<String>,
    pub reading_direction: Option<String>,
    pub age_rating: Option<i32>,
    pub total_book_count: Option<i32>,
    pub genres: BTreeSet<String>,
    pub collections: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct BookPatch {
    pub title: Option<String>,
    pub summary: Option<String>,
    pub number: Option<String>,
    pub number_sort: Option<f64>,
    pub release_date: Option<String>,
    pub authors: Vec<Author>,
    pub entities: Vec<NotableEntity>,
    pub tags: BTreeSet<String>,
    pub isbn: Option<String>,
    pub links: Vec<Link>,
    pub read_lists: Vec<ReadListEntry>,
}

#[derive(Debug, PartialEq, Eq, Hash, Serialize, sqlx::FromRow)]
pub(crate) struct Author {
    pub name: String,
    pub role: String,
}

#[derive(Debug, PartialEq, Eq, Hash, Serialize, sqlx::FromRow)]
pub(crate) struct NotableEntity {
    pub kind: String,
    pub name: String,
}

#[derive(Debug)]
pub(crate) struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Debug)]
pub(crate) struct ReadListEntry {
    pub name: String,
    pub position: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ComicInfo {
    title: Option<String>,
    series: Option<String>,
    number: Option<String>,
    count: Option<i32>,
    volume: Option<i32>,
    alternate_series: Option<String>,
    alternate_number: Option<String>,
    #[serde(rename = "AlternateCount")]
    _alternate_count: Option<i32>,
    summary: Option<String>,
    year: Option<i32>,
    month: Option<i32>,
    day: Option<i32>,
    writer: Option<String>,
    penciller: Option<String>,
    inker: Option<String>,
    colorist: Option<String>,
    letterer: Option<String>,
    cover_artist: Option<String>,
    editor: Option<String>,
    translator: Option<String>,
    publisher: Option<String>,
    genre: Option<String>,
    tags: Option<String>,
    web: Option<String>,
    #[serde(rename = "PageCount")]
    _page_count: Option<i32>,
    #[serde(rename = "LanguageISO")]
    language: Option<String>,
    manga: Option<String>,
    characters: Option<String>,
    teams: Option<String>,
    locations: Option<String>,
    story_arc: Option<String>,
    story_arc_number: Option<String>,
    series_group: Option<String>,
    age_rating: Option<String>,
    #[serde(rename = "GTIN")]
    gtin: Option<String>,
}

impl ComicInfo {
    fn book_patch(&self) -> Option<BookPatch> {
        let release_date = match self.year {
            Some(year) => Some(
                NaiveDate::from_ymd_opt(
                    year,
                    self.month.unwrap_or(1).try_into().ok()?,
                    self.day.unwrap_or(1).try_into().ok()?,
                )?
                .to_string(),
            ),
            None => None,
        };
        let authors = [
            ("writer", &self.writer),
            ("penciller", &self.penciller),
            ("inker", &self.inker),
            ("colorist", &self.colorist),
            ("letterer", &self.letterer),
            ("cover", &self.cover_artist),
            ("editor", &self.editor),
            ("translator", &self.translator),
        ]
        .into_iter()
        .flat_map(|(role, names)| {
            values(names).map(move |name| Author {
                name: name.to_owned(),
                role: role.to_owned(),
            })
        })
        .collect();
        let entities = [
            ("location", &self.locations),
            ("team", &self.teams),
            ("character", &self.characters),
        ]
        .into_iter()
        .flat_map(|(kind, names)| {
            values(names).map(move |name| NotableEntity {
                kind: kind.to_owned(),
                name: name.to_owned(),
            })
        })
        .collect();
        Some(BookPatch {
            title: text(&self.title),
            summary: text(&self.summary),
            number: self.number.clone().filter(|value| !value.trim().is_empty()),
            number_sort: numeric_sort(&self.number),
            release_date,
            authors,
            entities,
            tags: values(&self.tags).map(str::to_lowercase).collect(),
            isbn: self.gtin.as_deref().and_then(isbn13),
            links: self
                .web
                .as_deref()
                .unwrap_or_default()
                .split(' ')
                .filter_map(web_link)
                .collect(),
            read_lists: self.read_lists(),
        })
    }

    fn cached_patch(&self, book: Option<&BookPatch>) -> CachedPatch {
        // A bad release date makes the book patch invalid without affecting the independently
        // built series patch. Only cache reordering numbers that the book provider would apply.
        CachedPatch {
            number: book.and_then(|patch| patch.number.clone()),
            number_sort: book.and_then(|patch| patch.number_sort),
            title: text(&self.series),
            volume: self.volume,
            publisher: text(&self.publisher),
            language: self.language.as_deref().and_then(language_tag),
            reading_direction: match self.manga.as_deref() {
                Some("No") => Some("LEFT_TO_RIGHT".into()),
                Some("YesAndRightToLeft") => Some("RIGHT_TO_LEFT".into()),
                _ => None,
            },
            age_rating: self.age_rating.as_deref().and_then(age_rating),
            total_book_count: self.count,
            genres: values(&self.genre).map(str::to_lowercase).collect(),
            collections: values(&self.series_group).map(str::to_owned).collect(),
        }
    }

    fn read_lists(&self) -> Vec<ReadListEntry> {
        let mut lists = Vec::new();
        if let Some(name) = text(&self.alternate_series) {
            lists.push(ReadListEntry {
                name,
                position: self
                    .alternate_number
                    .as_deref()
                    .and_then(|n| n.parse().ok()),
            });
        }
        let arcs = self
            .story_arc
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(str::trim);
        if let Some(numbers) = &self.story_arc_number {
            lists.extend(
                arcs.zip(numbers.split(','))
                    .filter(|(name, _)| !name.is_empty())
                    .filter_map(|(name, number)| {
                        Some(ReadListEntry {
                            name: name.to_owned(),
                            position: Some(number.trim().parse().ok()?),
                        })
                    }),
            );
        } else {
            lists.extend(
                arcs.filter(|name| !name.is_empty())
                    .map(|name| ReadListEntry {
                        name: name.to_owned(),
                        position: None,
                    }),
            );
        }
        lists
    }
}

fn text(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn values(value: &Option<String>) -> impl Iterator<Item = &str> {
    value
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn numeric_sort(value: &Option<String>) -> Option<f64> {
    value
        .as_deref()?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .map(f64::from)
}

fn web_link(value: &str) -> Option<Link> {
    let value = value.trim();
    if value
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    Some(Link {
        label: url.host_str()?.to_owned(),
        url: value.to_owned(),
    })
}

pub fn normalize_language_tag(value: &str) -> Option<String> {
    if value.is_empty() {
        return Some(String::new());
    }
    language_tag(value)
}

pub fn valid_isbn13(value: &str) -> bool {
    let digits: String = value.chars().filter(|&c| c != '-' && c != ' ').collect();
    digits.len() == 13 && isbn13(&digits).is_some()
}

fn language_tag(value: &str) -> Option<String> {
    let mut locale: Locale = value.parse().ok()?;
    LocaleCanonicalizer::new_common().canonicalize(&mut locale);
    let code = locale.id.language.as_str();
    isolang::Language::from_639_1(code)?;
    Some(locale.to_string())
}

fn age_rating(value: &str) -> Option<i32> {
    match value.to_lowercase().replace(' ', "").as_str() {
        "everyone" | "g" => Some(0),
        "earlychildhood" => Some(3),
        "kidstoadults" => Some(6),
        "pg" => Some(8),
        "everyone10+" => Some(10),
        "teen" => Some(13),
        "ma15+" => Some(15),
        "m" | "mature17+" => Some(17),
        "adultsonly18+" | "r18+" | "x18+" => Some(18),
        _ => None,
    }
}

pub(crate) fn isbn13(value: &str) -> Option<String> {
    let digits: String = value.chars().filter(|&c| c != '-' && c != ' ').collect();
    let decimal = |digit: u8| digit.is_ascii_digit().then(|| u32::from(digit - b'0'));
    let bytes = digits.as_bytes();
    if bytes.len() == 10 {
        let sum = bytes
            .iter()
            .enumerate()
            .try_fold(0, |sum, (index, &digit)| {
                let digit = match (index, digit) {
                    (9, b'X') => Some(10),
                    _ => decimal(digit),
                }?;
                Some(sum + digit * (10 - index as u32))
            })?;
        if !sum.is_multiple_of(11) {
            return None;
        }
        let first_twelve = format!("978{}", &digits[..9]);
        let check = isbn13_check(first_twelve.as_bytes())?;
        return Some(format!("{first_twelve}{check}"));
    }
    if bytes.len() == 13 && (bytes.starts_with(b"978") || bytes.starts_with(b"979")) {
        let check = isbn13_check(&bytes[..12])?;
        return (decimal(bytes[12])? == check).then_some(digits);
    }
    None
}

fn isbn13_check(digits: &[u8]) -> Option<u32> {
    let sum = digits
        .iter()
        .enumerate()
        .try_fold(0, |sum, (index, &digit)| {
            let value = u32::from(digit.checked_sub(b'0')?);
            (value <= 9).then_some(sum + value * if index % 2 == 0 { 1 } else { 3 })
        })?;
    Some((10 - sum % 10) % 10)
}

fn xml_bytes(bytes: &[u8]) -> Option<Cow<'_, [u8]>> {
    let (little_endian, bytes) = match bytes {
        [0xff, 0xfe, remaining @ ..] => (true, remaining),
        [0xfe, 0xff, remaining @ ..] => (false, remaining),
        [b'<', 0, b'?', 0, ..] => (true, bytes),
        [0, b'<', 0, b'?', ..] => (false, bytes),
        _ => return Some(Cow::Borrowed(bytes)),
    };
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let decode_pair = if little_endian {
        u16::from_le_bytes
    } else {
        u16::from_be_bytes
    };
    let words: Vec<u16> = pairs.iter().copied().map(decode_pair).collect();
    Some(Cow::Owned(String::from_utf16(&words).ok()?.into_bytes()))
}

fn is_comic_info(bytes: &[u8]) -> bool {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(true);
    reader.config_mut().expand_empty_elements = true;
    let mut depth = 0_usize;
    let mut seen_root = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) if depth == 0 => {
                if seen_root || element.local_name().as_ref() != "ComicInfo" {
                    return false;
                }
                seen_root = true;
                // The reader tracks empty tags as Start/End when this option is set.
                depth = 1;
            }
            Ok(Event::Start(_)) => depth += 1,
            Ok(Event::End(_)) if depth == 0 => return false,
            Ok(Event::End(_)) => depth -= 1,
            Ok(Event::Eof) => return seen_root && depth == 0,
            Ok(Event::DocType(_)) | Err(_) => return false,
            Ok(Event::Text(_) | Event::CData(_) | Event::GeneralRef(_)) if depth == 0 => {
                return false;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_utf16_and_rejects_unclosed_or_non_comicinfo_documents() {
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(
            r#"<?xml version="1.0" encoding="UTF-16"?><ComicInfo><Title>異 &amp; 彩</Title></ComicInfo>"#
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        let patch = ComicInfoProvider.read(&utf16).unwrap();
        assert_eq!(patch.book.unwrap().title.as_deref(), Some("異 & 彩"));
        assert!(ComicInfoProvider.read(b"<ComicInfo/>").is_some());
        for invalid in [
            b"<ComicInfo><Unclosed>".as_slice(),
            b"<Other><Title>A</Title></Other>",
            b"<ComicInfo/> <ComicInfo/>",
            b"</ComicInfo>",
            b"<!DOCTYPE ComicInfo [<!ENTITY custom 'entity'>]><ComicInfo/>",
            b"<ComicInfo><Count>none</Count></ComicInfo>",
        ] {
            assert!(ComicInfoProvider.read(invalid).is_none(), "{invalid:?}");
        }
    }

    #[test]
    fn keeps_series_patch_when_a_book_date_is_invalid_and_handles_manga_values() {
        let patch = ComicInfoProvider
            .read(b"<ComicInfo><Title>Book</Title><Year>2020</Year><Month>13</Month><Series>Series</Series><Manga>No</Manga><LanguageISO>japanese</LanguageISO></ComicInfo>")
            .unwrap();
        assert!(patch.book.is_none());
        assert_eq!(patch.cached.title.as_deref(), Some("Series"));
        assert_eq!(
            patch.cached.reading_direction.as_deref(),
            Some("LEFT_TO_RIGHT")
        );
        assert_eq!(patch.cached.language, None);

        let patch = ComicInfoProvider
            .read(b"<ComicInfo><Manga>Yes</Manga><AgeRating>unknown</AgeRating><LanguageISO>JA</LanguageISO></ComicInfo>")
            .unwrap();
        assert!(patch.book.is_some());
        assert_eq!(patch.cached.reading_direction, None);
        assert_eq!(patch.cached.age_rating, None);
        assert_eq!(patch.cached.language.as_deref(), Some("ja"));
    }
}
