use crate::host::rr::source::types as wit;
use crate::manifest::Source;
use crate::network::{MAX_URL, forbidden_header};
use crate::{CallError, Chapter, Detail, Direction, Item, Listing, Page, Section, Tile};
use reqwest::header::{HeaderName, HeaderValue};
use std::collections::HashSet;
use url::Url;

pub(crate) fn sections(sections: Vec<wit::Section>) -> Result<Vec<Section>, CallError> {
    limit(sections.len(), 100, "too many sections")?;
    sections
        .into_iter()
        .map(|section| {
            Ok(Section {
                id: id(section.id)?,
                title: title(section.title)?,
            })
        })
        .collect()
}

pub(crate) fn listing(listing: wit::Listing, source: &Source) -> Result<Listing, CallError> {
    limit(listing.items.len(), 200, "too many listing items")?;
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for value in listing.items {
        let item = item(value, source)?;
        if seen.insert(item.id.clone()) {
            items.push(item);
        }
    }
    Ok(Listing {
        items,
        has_more: listing.has_more,
    })
}

pub(crate) fn detail(detail: wit::Detail, source: &Source) -> Result<Detail, CallError> {
    limit(detail.authors.len(), 200, "too many authors")?;
    limit(detail.tags.len(), 200, "too many tags")?;
    let summary = clean(detail.summary);
    limit(summary.chars().count(), 20_000, "summary is too long")?;
    Ok(Detail {
        item: item(detail.item, source)?,
        summary,
        authors: detail.authors.into_iter().map(clean).collect(),
        tags: detail.tags.into_iter().map(clean).collect(),
        status: detail.status.map(clean),
        direction: match detail.direction {
            wit::Direction::Auto => Direction::Auto,
            wit::Direction::LeftToRight => Direction::LeftToRight,
            wit::Direction::RightToLeft => Direction::RightToLeft,
            wit::Direction::Vertical => Direction::Vertical,
        },
    })
}

pub(crate) fn chapters(chapters: Vec<wit::Chapter>) -> Result<Vec<Chapter>, CallError> {
    limit(chapters.len(), 5000, "too many chapters")?;
    let mut seen = HashSet::new();
    let mut output = Vec::new();
    for chapter in chapters {
        let chapter = Chapter {
            id: id(chapter.id)?,
            title: title(chapter.title)?,
            group: chapter.group.map(clean),
            published: chapter.published,
        };
        if seen.insert(chapter.id.clone()) {
            output.push(chapter);
        }
    }
    Ok(output)
}

pub(crate) fn pages(pages: Vec<wit::Page>, source: &Source) -> Result<Vec<Page>, CallError> {
    limit(pages.len(), 2000, "too many pages")?;
    pages
        .into_iter()
        .map(|page| {
            let url = clean(page.url);
            if !allowed_url(&url, source) {
                return Err(invalid("page image URL is not allowed"));
            }
            limit(page.headers.len(), 20, "too many page headers")?;
            let headers = page
                .headers
                .into_iter()
                .map(|(name, value)| {
                    let name = clean(name);
                    let value = clean(value);
                    let parsed = HeaderName::from_bytes(name.as_bytes())
                        .map_err(|_| invalid("invalid page header"))?;
                    if forbidden_header(&parsed) || HeaderValue::from_str(&value).is_err() {
                        return Err(invalid("invalid page header"));
                    }
                    Ok((name, value))
                })
                .collect::<Result<_, _>>()?;
            limit(page.tiles.len(), 1024, "too many tiles")?;
            let tiles = page.tiles.into_iter().map(tile).collect::<Result<_, _>>()?;
            Ok(Page {
                url,
                headers,
                tiles,
            })
        })
        .collect()
}

fn tile(tile: wit::Tile) -> Result<Tile, CallError> {
    fn fits(start: u32, size: u32) -> bool {
        start.checked_add(size).is_some_and(|end| end <= 65_535)
    }

    if tile.w == 0
        || tile.h == 0
        || !fits(tile.src_x, tile.w)
        || !fits(tile.dst_x, tile.w)
        || !fits(tile.src_y, tile.h)
        || !fits(tile.dst_y, tile.h)
    {
        return Err(invalid("tile rectangle is outside the allowed bounds"));
    }
    Ok(Tile {
        src_x: tile.src_x,
        src_y: tile.src_y,
        dst_x: tile.dst_x,
        dst_y: tile.dst_y,
        w: tile.w,
        h: tile.h,
    })
}

fn item(item: wit::Item, source: &Source) -> Result<Item, CallError> {
    Ok(Item {
        id: id(item.id)?,
        title: title(item.title)?,
        subtitle: item.subtitle.map(clean),
        cover: item.cover.map(clean).filter(|url| allowed_url(url, source)),
    })
}

fn allowed_url(url: &str, source: &Source) -> bool {
    url.len() <= MAX_URL && Url::parse(url).is_ok_and(|url| source.allows(&url))
}

fn id(value: String) -> Result<String, CallError> {
    let value = clean(value);
    if value.is_empty() || value.len() > 1024 {
        return Err(invalid("invalid item, chapter or section ID"));
    }
    Ok(value)
}

fn title(value: String) -> Result<String, CallError> {
    let value = clean(value);
    if value.is_empty() || value.chars().count() > 500 {
        return Err(invalid("invalid title"));
    }
    Ok(value)
}

fn clean(mut value: String) -> String {
    value.retain(|c| !c.is_control());
    value
}

fn limit(length: usize, max: usize, message: &'static str) -> Result<(), CallError> {
    if length > max {
        return Err(invalid(message));
    }
    Ok(())
}

fn invalid(message: &'static str) -> CallError {
    CallError::Invalid(message.into())
}
