use super::{
    Archive, Entry, Image, InspectOptions, Inspection, InspectionLimits, NameEncoding, Page, Status,
};
use percent_encoding::percent_decode_str;
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read},
};

pub const MIME: &str = "application/epub+zip";
pub const MAX_POSITIONS: usize = 100_000;
pub const EXTENSION_BYTES: u64 = 24 * 1024 * 1024;
const XML_BYTES: u64 = 2 * 1024 * 1024;
const SPINE_XML_BYTES: u64 = 64 * 1024 * 1024;
const PATH_BYTES: usize = 4096;
const XML_DEPTH: usize = 64;
const XML_NODES: usize = 131_072;
const LIMITS: InspectionLimits = InspectionLimits {
    entries: 20_000,
    name_bytes: 4 * 1024 * 1024,
    expanded_bytes: u64::MAX,
};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Extension {
    pub toc: Vec<Navigation>,
    pub landmarks: Vec<Navigation>,
    pub page_list: Vec<Navigation>,
    #[serde(rename = "isFixedLayout")]
    pub fixed: bool,
    pub positions: Vec<Locator>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Navigation {
    pub title: String,
    pub href: Option<String>,
    #[serde(default)]
    pub children: Vec<Navigation>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Locator {
    pub href: String,
    #[serde(rename = "type")]
    pub media_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kobo_span: Option<String>,
    pub locations: Location,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Location {
    pub position: usize,
    pub progression: f32,
    pub total_progression: f32,
}

#[derive(Debug)]
pub struct Resource {
    pub entry: Entry,
    pub media_type: String,
    pub spine: bool,
}

#[derive(Debug)]
pub struct Analysis {
    pub extension: Extension,
    pub resources: Vec<Resource>,
    pub page_count: usize,
    pub kepub: bool,
    pub cover: Option<String>,
    pub metadata: PackageMetadata,
}

#[derive(Debug, Default)]
pub struct PackageMetadata {
    pub title: Option<String>,
    pub description: Option<String>,
    pub date: Option<String>,
    pub identifiers: Vec<String>,
    pub creators: Vec<Creator>,
    pub collection: Option<String>,
    pub position: Option<String>,
    pub publisher: Option<String>,
    pub language: Option<String>,
    pub subjects: Vec<String>,
    pub page_direction: String,
}

#[derive(Debug)]
pub struct Creator {
    pub name: String,
    pub role: String,
}

pub(super) fn archive_limits(limits: Option<InspectionLimits>) -> InspectionLimits {
    limits.map_or(LIMITS, |limits| InspectionLimits {
        entries: LIMITS.entries.min(limits.entries),
        name_bytes: LIMITS.name_bytes.min(limits.name_bytes),
        expanded_bytes: limits.expanded_bytes,
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn safe_name(name: &str) -> bool {
    name.len() <= PATH_BYTES
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub fn decode_href(href: &str) -> Option<String> {
    let bytes = href.as_bytes();
    for (index, _) in bytes.iter().enumerate().filter(|(_, b)| **b == b'%') {
        if !bytes
            .get(index + 1..index + 3)
            .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        {
            return None;
        }
    }
    percent_decode_str(&href.replace('+', " "))
        .decode_utf8()
        .ok()
        .map(|name| name.into_owned())
}

fn resolve(base: &str, href: &str) -> Option<String> {
    let (path, fragment) = href.rsplit_once('#').unwrap_or((href, ""));
    if path.starts_with('/') || path.contains(['\\', ':']) {
        return None;
    }
    let mut parts = base
        .rsplit_once('/')
        .map(|(dir, _)| dir.split('/').collect::<Vec<_>>())
        .unwrap_or_default();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    let mut result = if path.is_empty() {
        base.to_owned()
    } else {
        parts.join("/")
    };
    if !safe_name(&result) {
        return None;
    }
    if !fragment.trim().is_empty() {
        result.push('#');
        result.push_str(fragment);
    }
    Some(result)
}

/// Open only the member named by the publication's manifest.
pub fn with_resource<T, E: From<io::Error>>(
    file: File,
    encoding: NameEncoding,
    name: &str,
    size: u64,
    consume: impl FnOnce(&mut dyn Read) -> Result<T, E>,
) -> Result<T, E> {
    if !safe_name(name) {
        return Err(io::Error::from(io::ErrorKind::NotFound).into());
    }
    if size > super::MAX_PAGE_BYTES {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge).into());
    }
    let mut zip = Archive::read_index(file, encoding, Some(LIMITS)).map_err(io::Error::from)?;
    let entry = zip
        .entries()
        .iter()
        .find(|entry| !entry.is_directory && entry.name == name)
        .filter(|entry| entry.size == size)
        .ok_or(io::ErrorKind::NotFound)
        .map_err(io::Error::from)?;
    consume(&mut zip.read_entry(entry.index).map_err(io::Error::from)?)
}

pub(super) fn is_epub(zip: &mut Archive) -> bool {
    zip.entries()
        .iter()
        .find(|entry| entry.name == "mimetype" && entry.size <= 128)
        .map(|entry| entry.index)
        .and_then(|index| read_entry(zip, index).ok())
        .is_some_and(|mime| mime.trim() == MIME)
}

pub(super) fn inspect(mut zip: Archive, options: InspectOptions) -> Inspection {
    match analyze(&mut zip, options) {
        Ok(result) => result,
        Err(error) => {
            tracing::warn!(%error, "could not analyze EPUB");
            Inspection::failed(Status::Error, "ERR_1005", Some(MIME))
        }
    }
}

#[derive(Default)]
struct Node {
    name: String,
    attrs: HashMap<String, String>,
    children: Vec<Node>,
    text: std::ops::Range<usize>,
    end: usize,
}

impl Node {
    fn attr(&self, key: &str) -> &str {
        self.attrs.get(key).map(String::as_str).unwrap_or("")
    }

    fn children(&self, name: &str) -> impl Iterator<Item = &Node> {
        self.children.iter().filter(move |node| node.name == name)
    }

    fn descendants<'a>(&'a self, name: &str, output: &mut Vec<&'a Node>) {
        for node in &self.children {
            if node.name == name {
                output.push(node);
            }
            node.descendants(name, output);
        }
    }

    fn first(&self, name: &str) -> Option<&Node> {
        self.children.iter().find_map(|node| {
            if node.name == name {
                Some(node)
            } else {
                node.first(name)
            }
        })
    }

    fn normalized_text(&self, text: &str) -> String {
        text[self.text.clone()]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn node(tag: &BytesStart<'_>, end: usize, text_start: usize) -> io::Result<Node> {
    let mut result = Node {
        name: tag.local_name().as_ref().to_owned(),
        end,
        text: text_start..text_start,
        ..Node::default()
    };
    for attr in tag.attributes() {
        let attr = attr.map_err(io::Error::other)?;
        let key = attr.key.as_ref();
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(io::Error::other)?;
        result.attrs.insert(key.to_owned(), value.into_owned());
    }
    Ok(result)
}

fn package_metadata(opf: &Document, spine: &Node) -> PackageMetadata {
    let mut result = PackageMetadata {
        page_direction: spine.attr("page-progression-direction").to_owned(),
        ..Default::default()
    };
    let Some(metadata) = opf.root.first("metadata") else {
        return result;
    };
    let text = |node: &Node| {
        let value = node.normalized_text(&opf.text);
        (!value.is_empty()).then_some(value)
    };
    let first = |name| metadata.children(name).next().and_then(text);
    let mut roles = HashMap::new();
    for role in metadata
        .children("meta")
        .filter(|node| node.attr("property") == "role" && node.attr("scheme") == "marc:relators")
    {
        roles.insert(role.attr("refines").trim_start_matches('#'), role);
    }
    result.creators = metadata
        .children("creator")
        .filter_map(|creator| {
            let name = text(creator)?;
            let role = creator.attr("opf:role").trim();
            let role = if role.is_empty() {
                roles
                    .get(creator.attr("id"))
                    .and_then(|node| text(node))
                    .unwrap_or_default()
            } else {
                role.to_owned()
            };
            Some(Creator { name, role })
        })
        .collect();
    if let Some(collection) = metadata
        .children("meta")
        .find(|meta| meta.attr("property") == "belongs-to-collection")
    {
        result.collection = text(collection);
        let id = format!("#{}", collection.attr("id"));
        result.position = metadata
            .children("meta")
            .find(|meta| meta.attr("property") == "group-position" && meta.attr("refines") == id)
            .and_then(text);
    }
    result.title = first("title");
    result.description = first("description");
    result.date = first("date");
    result.publisher = first("publisher");
    result.language = first("language");
    result.identifiers = metadata.children("identifier").filter_map(text).collect();
    result.subjects = metadata.children("subject").filter_map(text).collect();
    result
}

fn read_entry(zip: &mut Archive, index: usize) -> io::Result<String> {
    let size = zip.entries()[index].size;
    if size > XML_BYTES {
        return Err(invalid("EPUB XML byte limit"));
    }
    let mut bytes = Vec::new();
    zip.read_entry(index)?
        .take(size + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err(invalid("incorrect EPUB XML length"));
    }
    let text = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let encoding = if bytes[0] == 0xff {
            encoding_rs::UTF_16LE
        } else {
            encoding_rs::UTF_16BE
        };
        encoding
            .decode_without_bom_handling_and_without_replacement(&bytes[2..])
            .ok_or_else(|| invalid("invalid UTF-16 EPUB XML"))?
            .into_owned()
    } else {
        String::from_utf8(bytes).map_err(io::Error::other)?
    };
    Ok(text)
}

fn is_allowed_epub_doctype(text: &str) -> bool {
    if text.contains('[')
        || text.contains(']')
        || text.contains("<!")
        || text
            .as_bytes()
            .windows(5)
            .any(|w| w.eq_ignore_ascii_case(b"file:"))
    {
        return false;
    }
    let mut parts = text.split_whitespace();
    let Some(root) = parts.next() else {
        return false;
    };
    if !(root.eq_ignore_ascii_case("ncx")
        || root.eq_ignore_ascii_case("html")
        || root.eq_ignore_ascii_case("svg"))
    {
        return false;
    }
    match parts.next() {
        None => true,
        Some(kind) => kind.eq_ignore_ascii_case("PUBLIC"),
    }
}

struct Document {
    root: Node,
    text: String,
}

fn parse(text: &str) -> io::Result<Document> {
    let mut contents = String::new();
    let mut reader = Reader::from_str(text);
    let mut stack = vec![Node::default()];
    let mut count = 0;
    let mut end_chars = 0;
    let mut last_byte = 0;
    loop {
        let event = reader.read_event().map_err(io::Error::other)?;
        let index = reader.buffer_position() as usize;
        end_chars += text[last_byte..index].encode_utf16().count();
        last_byte = index;
        if matches!(event, Event::Start(_) | Event::Empty(_)) {
            count += 1;
            if count > XML_NODES || stack.len() > XML_DEPTH {
                return Err(invalid("EPUB XML structural limit"));
            }
        }
        let current = stack.last_mut().expect("XML document node");
        match event {
            Event::Start(tag) => stack.push(node(&tag, end_chars, contents.len())?),
            Event::Empty(tag) => current
                .children
                .push(node(&tag, end_chars, contents.len())?),
            Event::End(_) => {
                let mut child = stack
                    .pop()
                    .filter(|_| !stack.is_empty())
                    .ok_or_else(|| invalid("unbalanced EPUB XML"))?;
                let parent = stack.last_mut().expect("XML document node");
                child.text.end = contents.len();
                parent.children.push(child);
            }
            Event::Text(text) => contents.push_str(&text),
            Event::CData(text) => contents.push_str(&text),
            Event::DocType(dt) => {
                if !is_allowed_epub_doctype(dt.as_ref()) {
                    return Err(invalid("DTD forbidden in EPUB XML"));
                }
            }
            Event::GeneralRef(value) => {
                if let Some(c) = value.resolve_char_ref().map_err(io::Error::other)? {
                    contents.push(c);
                } else {
                    contents.push_str(
                        quick_xml::escape::resolve_xml_entity(&value)
                            .ok_or_else(|| invalid("unknown EPUB XML entity"))?,
                    );
                }
            }
            Event::Eof if stack.len() == 1 => {
                return Ok(Document {
                    root: stack.pop().expect("XML document node"),
                    text: contents,
                });
            }
            Event::Eof => return Err(invalid("unclosed EPUB XML element")),
            _ => {}
        }
    }
}

struct Item<'a> {
    id: &'a str,
    raw: Option<String>,
    decoded: Option<String>,
    media_type: &'a str,
    properties: &'a str,
}

fn analyze(zip: &mut Archive, options: InspectOptions) -> io::Result<Inspection> {
    if zip.entries().len() > LIMITS.entries
        || zip
            .entries()
            .iter()
            .map(|e| e.name.len() + e.raw_name.len())
            .sum::<usize>()
            > LIMITS.name_bytes
    {
        return Err(invalid("EPUB ZIP index limit"));
    }
    let mut entries = HashMap::new();
    for entry in zip
        .entries()
        .iter()
        .filter(|e| !e.is_directory && safe_name(&e.name))
    {
        entries.entry(entry.name.clone()).or_insert(entry.index);
    }
    let read_xml = |zip: &mut Archive, name: &str| {
        let index = *entries.get(name).ok_or(io::ErrorKind::NotFound)?;
        parse(&read_entry(zip, index)?)
    };
    let container = read_xml(zip, "META-INF/container.xml")?.root;
    let opf_path = container
        .first("rootfile")
        .ok_or_else(|| invalid("missing EPUB rootfile"))?
        .attr("full-path");
    let opf = read_xml(zip, opf_path)?;
    let manifest = opf
        .root
        .first("manifest")
        .ok_or_else(|| invalid("missing EPUB manifest"))?;
    let spine = opf
        .root
        .first("spine")
        .ok_or_else(|| invalid("missing EPUB spine"))?;
    let items: Vec<_> = manifest
        .children("item")
        .map(|node| {
            let href = node.attr("href");
            Item {
                id: node.attr("id"),
                raw: resolve(opf_path, href),
                decoded: decode_href(href).and_then(|href| resolve(opf_path, &href)),
                media_type: node.attr("media-type"),
                properties: node.attr("properties"),
            }
        })
        .collect();
    let by_id: HashMap<_, _> = items.iter().map(|item| (item.id, item)).collect();
    let reading: Vec<_> = spine
        .children("itemref")
        .filter_map(|node| by_id.get(node.attr("idref")).copied())
        .collect();
    let spine_ids: HashSet<_> = reading.iter().map(|item| item.id).collect();
    let mut resources = Vec::new();
    let mut resource_bytes = 0usize;
    let mut missing = Vec::new();
    for (item, spine) in reading.iter().copied().map(|item| (item, true)).chain(
        items
            .iter()
            .filter(|item| !spine_ids.contains(item.id))
            .map(|item| (item, false)),
    ) {
        let Some(href) = &item.decoded else {
            continue;
        };
        if let Some(index) = entries.get(href) {
            resource_bytes +=
                href.len() + zip.entries()[*index].raw_name.len() + item.media_type.len();
            if resources.len() == LIMITS.entries || resource_bytes > LIMITS.name_bytes {
                return Err(invalid("EPUB manifest resource limit"));
            }
            resources.push(Resource {
                entry: zip.entries()[*index].clone(),
                media_type: item.media_type.to_owned(),
                spine,
            });
        } else {
            missing.push(href.as_str());
        }
    }

    let mut spans = HashMap::new();
    let mut scanned_xml = 0u64;
    let mut is_kepub = false;
    let mut image_names = Vec::new();
    let mut matched = HashSet::new();
    let mut divina = !reading.is_empty();
    for item in &reading {
        let raw = item
            .raw
            .as_deref()
            .filter(|name| entries.contains_key(*name));
        if let Some(name) = raw {
            matched.insert(name);
        }
        let decoded = item
            .decoded
            .as_deref()
            .and_then(|name| entries.get(name).map(|index| (name, index)));
        let mut images = Vec::new();
        if item.media_type.starts_with("image") {
            images.extend(raw.map(str::to_owned));
        } else if let Some((name, index)) = decoded
            && let Some(doc) = {
                let size = zip.entries()[*index].size;
                if size <= XML_BYTES {
                    scanned_xml = scanned_xml.saturating_add(size);
                    if scanned_xml > SPINE_XML_BYTES {
                        return Err(invalid("EPUB spine XML byte limit"));
                    }
                }
                read_entry(zip, *index).and_then(|xml| parse(&xml)).ok()
            }
        {
            let mut nodes = Vec::new();
            doc.root.descendants("span", &mut nodes);
            let tags: Vec<_> = nodes
                .into_iter()
                .filter(|tag| {
                    tag.attr("class")
                        .split_whitespace()
                        .any(|class| class.eq_ignore_ascii_case("koboSpan"))
                })
                .collect();
            is_kepub |= !tags.is_empty();
            let size = zip.entries()[*index].size as f32;
            let positions = tags
                .into_iter()
                .filter(|tag| !tag.attr("id").trim().is_empty())
                .map(|tag| (tag.attr("id").to_owned(), tag.end as f32 / size))
                .collect::<Vec<_>>();
            if !positions.is_empty() {
                spans.insert(name, positions);
            }
            if raw == Some(name)
                && doc.root.first("body").is_some_and(|body| {
                    body.normalized_text(&doc.text).encode_utf16().count() <= 15
                })
            {
                let mut img = Vec::new();
                doc.root.descendants("img", &mut img);
                images.extend(
                    img.into_iter()
                        .filter_map(|tag| resolve(name, tag.attr("src"))),
                );
                let mut svg = Vec::new();
                doc.root.descendants("svg", &mut svg);
                images.extend(
                    svg.into_iter()
                        .flat_map(|tag| tag.children("image"))
                        .filter_map(|tag| tag.attrs.get("xlink:href"))
                        .filter_map(|href| resolve(name, href)),
                );
            }
        }
        let mut distinct = HashSet::new();
        for image in images {
            if distinct.insert(image.clone()) {
                image_names.push(image);
            }
        }
    }
    divina &= matched.len() == reading.len() && image_names.len() == reading.len();
    let types: HashMap<_, _> = items
        .iter()
        .rev()
        .filter_map(|item| Some((item.raw.as_deref()?, item.media_type)))
        .collect();
    let mut pages = Vec::new();
    if divina {
        for name in image_names {
            let Some(index) = entries.get(&name).copied() else {
                break;
            };
            let Some(media_type) = types.get(name.as_str()).and_then(|mime| image_mime(mime))
            else {
                break;
            };
            let entry = zip.entries()[index].clone();
            if entry.size > super::MAX_PAGE_BYTES {
                break;
            }
            let dimensions = if options.dimensions {
                super::probe_image_reader(zip.read_entry(index)?)?
                    .map(|h| (h.width, h.height))
                    .unwrap_or_default()
            } else {
                (None, None)
            };
            let hash = if options.hash_pages && super::hash_position(pages.len(), reading.len()) {
                Some(super::hash_reader(
                    zip.read_entry(index)?.take(entry.size + 1),
                )?)
            } else {
                None
            };
            pages.push(Page {
                index,
                name,
                raw_name: entry.raw_name,
                size: entry.size,
                image: Image { media_type },
                width: dimensions.0,
                height: dimensions.1,
                hash,
            });
        }
        if pages.len() != reading.len() {
            pages.clear();
        }
    }

    let fixed = !pages.is_empty()
        || opf.root.first("metadata").is_some_and(|metadata| {
            let layout = metadata
                .children("meta")
                .find(|meta| meta.attr("property") == "rendition:layout");
            let legacy = metadata
                .children("meta")
                .find(|meta| meta.attr("name") == "fixed-layout");
            layout.is_some_and(|meta| meta.normalized_text(&opf.text) == "pre-paginated")
                || legacy.is_some_and(|meta| meta.attr("content") == "true")
        });
    let page_count = if pages.is_empty() {
        zip.central_entries
            .iter()
            .zip(zip.entries())
            .filter(|(_, e)| matched.contains(e.name.as_str()))
            .map(|(entry, _)| entry.compressed_size().div_ceil(1024) as usize)
            .sum()
    } else {
        pages.len()
    };
    let cover = items
        .iter()
        .find(|item| {
            item.properties
                .split(' ')
                .any(|property| property == "cover-image")
        })
        .or_else(|| {
            let id = opf
                .root
                .first("metadata")?
                .children("meta")
                .find(|meta| meta.attr("name") == "cover")?
                .attr("content");
            by_id.get(id).copied()
        })
        .or_else(|| by_id.get("cover-image").copied())
        .and_then(|item| item.decoded.as_ref())
        .filter(|href| {
            resources.iter().any(|resource| {
                resource.entry.name == **href && resource.media_type.starts_with("image/")
            })
        })
        .cloned();
    let positions = compute_positions(&resources, fixed, &spans)?;
    let nav = items
        .iter()
        .find(|item| item.properties.split(' ').any(|p| p == "nav"))
        .and_then(|item| item.raw.as_deref())
        .and_then(|path| match read_xml(zip, path) {
            Ok(doc) => Some((path, doc)),
            Err(err) => {
                tracing::warn!(
                    toc_kind = "nav",
                    path,
                    error_kind = ?err.kind(),
                    "failed to parse EPUB navigation XML"
                );
                None
            }
        });
    let ncx = items
        .iter()
        .find(|item| item.media_type == "application/x-dtbncx+xml")
        .or_else(|| {
            items
                .iter()
                .find(|item| matches!(item.id, "toc" | "ncx" | "ncxtoc"))
        })
        .and_then(|item| item.raw.as_deref())
        .and_then(|path| match read_xml(zip, path) {
            Ok(doc) => Some((path, doc)),
            Err(err) => {
                tracing::warn!(
                    toc_kind = "ncx",
                    path,
                    error_kind = ?err.kind(),
                    "failed to parse EPUB navigation XML"
                );
                None
            }
        });
    let mut toc = nav
        .as_ref()
        .map(|(path, doc)| nav_entries(path, doc, "toc"))
        .unwrap_or_default();
    let mut page_list = nav
        .as_ref()
        .map(|(path, doc)| nav_entries(path, doc, "page-list"))
        .unwrap_or_default();
    let mut landmarks = nav
        .as_ref()
        .map(|(path, doc)| nav_entries(path, doc, "landmarks"))
        .unwrap_or_default();
    if let Some((path, doc)) = ncx.as_ref() {
        if toc.is_empty() {
            toc = ncx_entries(path, doc, "navMap", "navPoint");
        }
        if page_list.is_empty() {
            page_list = ncx_entries(path, doc, "pageList", "pageTarget");
        }
    }
    if landmarks.is_empty()
        && let Some(guide) = opf.root.first("guide")
    {
        let mut refs = Vec::new();
        guide.descendants("reference", &mut refs);
        landmarks = refs
            .into_iter()
            .map(|node| Navigation {
                title: node.attr("title").to_owned(),
                href: navigation_href(opf_path, node.attr("href")),
                children: Vec::new(),
            })
            .collect();
    }
    Ok(Inspection {
        status: Status::Ready,
        comment: (!missing.is_empty()).then(|| format!("ERR_1033 [{}]", missing.join(", "))),
        media_type: Some(MIME),
        pages,
        other_entries: Vec::new(),
        comic_info: None,
        epub: Some(Analysis {
            extension: Extension {
                toc,
                landmarks,
                page_list,
                fixed,
                positions,
            },
            resources,
            page_count,
            kepub: is_kepub,
            cover,
            metadata: package_metadata(&opf, spine),
        }),
    })
}

fn compute_positions(
    resources: &[Resource],
    fixed: bool,
    spans: &HashMap<&str, Vec<(String, f32)>>,
) -> io::Result<Vec<Locator>> {
    let mut positions = Vec::new();
    let mut bytes = 0u64;
    for file in resources.iter().filter(|resource| resource.spine) {
        let count = if fixed {
            1
        } else {
            file.entry.size.div_ceil(1024).max(1)
        };
        if count > (MAX_POSITIONS - positions.len()) as u64 {
            return Err(invalid("EPUB position limit"));
        }
        let href = &file.entry.name;
        let media_type = if file.media_type.is_empty() {
            "application/octet-stream"
        } else {
            &file.media_type
        };
        // Budget the in-memory fields and their serialized representation.
        bytes = bytes
            .saturating_add(count.saturating_mul(192 + 6 * (href.len() + media_type.len()) as u64));
        if bytes > EXTENSION_BYTES {
            return Err(invalid("EPUB position data limit"));
        }
        for offset in 0..count {
            let progression = offset as f32 / count as f32;
            let kobo_span = if offset == 0 {
                Some("kobo.1.1".to_owned())
            } else {
                spans
                    .get(href.as_str())
                    .and_then(|spans| {
                        let pivot = spans.partition_point(|span| span.1 < progression);
                        let before = pivot.checked_sub(1).and_then(|index| spans.get(index));
                        let after = spans.get(pivot);
                        before.into_iter().chain(after).min_by(|a, b| {
                            (a.1 - progression)
                                .abs()
                                .total_cmp(&(b.1 - progression).abs())
                        })
                    })
                    .map(|span| span.0.clone())
            };
            if let Some(span) = &kobo_span {
                bytes = bytes.saturating_add(6 * span.len() as u64);
                if bytes > EXTENSION_BYTES {
                    return Err(invalid("EPUB position data limit"));
                }
            }
            positions.push(Locator {
                href: href.clone(),
                media_type: media_type.to_owned(),
                kobo_span,
                locations: Location {
                    progression,
                    position: positions.len() + 1,
                    total_progression: 0.0,
                },
            });
        }
    }
    let total = positions.len() as f32;
    for locator in &mut positions {
        locator.locations.total_progression = locator.locations.position as f32 / total;
    }
    Ok(positions)
}

fn image_mime(mime: &str) -> Option<&'static str> {
    [
        "image/jpeg",
        "image/png",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/tiff",
        "image/avif",
        "image/heic",
        "image/svg+xml",
    ]
    .into_iter()
    .find(|supported| *supported == mime)
}

fn navigation_href(path: &str, href: &str) -> Option<String> {
    (!href.trim().is_empty())
        .then(|| decode_href(href).and_then(|href| resolve(path, &href)))
        .flatten()
}

fn nav_entries(path: &str, doc: &Document, kind: &str) -> Vec<Navigation> {
    let mut nav = Vec::new();
    doc.root.descendants("nav", &mut nav);
    nav.into_iter()
        .find(|node| {
            node.attrs
                .iter()
                .any(|(key, value)| key.ends_with("type") && value == kind)
        })
        .map(|node| nav_children(path, node, &doc.text))
        .unwrap_or_default()
}

fn nav_children(path: &str, node: &Node, text: &str) -> Vec<Navigation> {
    node.children("ol")
        .flat_map(|ol| ol.children("li"))
        .filter_map(|li| {
            let label = li
                .children
                .iter()
                .find(|node| matches!(node.name.as_str(), "a" | "span"))
                .or_else(|| li.first("span"))?;
            Some(Navigation {
                title: label.normalized_text(text),
                href: li
                    .children("a")
                    .next()
                    .and_then(|a| navigation_href(path, a.attr("href"))),
                children: nav_children(path, li, text),
            })
        })
        .collect()
}

fn ncx_entries(path: &str, doc: &Document, section: &str, name: &str) -> Vec<Navigation> {
    let mut sections = Vec::new();
    doc.root.descendants(section, &mut sections);
    sections
        .into_iter()
        .flat_map(|node| ncx_children(path, node, name, &doc.text))
        .collect()
}

fn ncx_children(path: &str, node: &Node, name: &str, text: &str) -> Vec<Navigation> {
    node.children(name)
        .filter_map(|entry| {
            let label = entry.first("navLabel")?.children("text").next()?;
            Some(Navigation {
                title: label.normalized_text(text),
                href: entry
                    .first("content")
                    .and_then(|content| navigation_href(path, content.attr("src"))),
                children: ncx_children(path, entry, name, text),
            })
        })
        .collect()
}
