use crate::comic_info::{Author, BookPatch, CachedPatch, isbn13, normalize_language_tag};
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use komga_archive::epub::PackageMetadata;
use quick_xml::{Reader, events::Event};

pub(crate) fn patches(metadata: &PackageMetadata) -> (BookPatch, CachedPatch) {
    let number_sort = metadata
        .position
        .as_deref()
        .and_then(|number| number.parse::<f32>().ok())
        .filter(|number| number.is_finite())
        .map(f64::from);
    let book = BookPatch {
        title: metadata.title.clone(),
        summary: metadata.description.as_deref().and_then(description),
        release_date: metadata.date.as_deref().and_then(parse_date),
        number: metadata.position.clone(),
        number_sort,
        authors: metadata
            .creators
            .iter()
            .map(|creator| Author {
                name: creator.name.clone(),
                role: match creator.role.as_str() {
                    "clr" => "colorist",
                    "cov" => "cover",
                    "edt" => "editor",
                    "art" | "ill" => "penciller",
                    "trl" => "translator",
                    _ => "writer",
                }
                .into(),
            })
            .collect(),
        isbn: metadata.identifiers.iter().find_map(|identifier| {
            let lowercase = identifier.to_ascii_lowercase();
            let value = lowercase.strip_prefix("isbn:").unwrap_or(&lowercase);
            isbn13(&value.to_ascii_uppercase())
        }),
        ..Default::default()
    };
    let series = CachedPatch {
        number: book.number.clone(),
        number_sort,
        title: metadata.collection.clone(),
        publisher: metadata.publisher.clone(),
        language: metadata
            .language
            .as_deref()
            .and_then(normalize_language_tag),
        reading_direction: match metadata.page_direction.as_str() {
            "rtl" => Some("RIGHT_TO_LEFT".into()),
            "ltr" => Some("LEFT_TO_RIGHT".into()),
            _ => None,
        },
        genres: metadata
            .subjects
            .iter()
            .map(|subject| subject.to_lowercase())
            .collect(),
        ..Default::default()
    };
    (book, series)
}

fn parse_date(value: &str) -> Option<String> {
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .or_else(|_| DateTime::parse_from_rfc3339(value).map(|time| time.date_naive()))
        .or_else(|_| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f").map(|time| time.date())
        })
        .or_else(|_| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M").map(|time| time.date())
        });
    date.ok().map(|date| date.to_string())
}

fn description(value: &str) -> Option<String> {
    let mut reader = Reader::from_str(value);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut text = String::new();
    let mut hidden = false;
    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(tag)) if matches!(tag.local_name().as_ref(), "script" | "style") => {
                hidden = true;
            }
            Ok(Event::End(tag)) if matches!(tag.local_name().as_ref(), "script" | "style") => {
                hidden = false;
            }
            Ok(Event::Start(tag) | Event::Empty(tag))
                if !hidden && matches!(tag.local_name().as_ref(), "p" | "br" | "div" | "li") =>
            {
                text.push(' ');
            }
            Ok(Event::Text(value)) if !hidden => text.push_str(&value),
            Ok(Event::GeneralRef(value)) if !hidden => {
                if let Ok(Some(character)) = value.resolve_char_ref() {
                    text.push(character);
                } else {
                    text.push_str(match value.as_ref() {
                        "nbsp" => " ",
                        entity => quick_xml::escape::resolve_xml_entity(entity).unwrap_or(""),
                    });
                }
            }
            Err(_) => break,
            _ => {}
        }
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}
