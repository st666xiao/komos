//! Template source plugin. Talks to the synthetic site in `crates/plugin/tests/support`.
wit_bindgen::generate!({ path: "../../wit", world: "source-plugin" });

use exports::rr::source::source::{
    Chapter, Detail, Guest, Listing, Page, Section, SourceError,
};
use rr::source::{
    host_crypto::{self, BlockMode},
    host_encoding, host_env,
    host_html::{Document, Field},
    host_http::{self, Request},
    host_secrets, host_storage,
    types::{Direction, Item, Tile},
};
use serde::Deserialize;

const BASE: &str = "http://site.test";

fn request(url: String, headers: Vec<(String, String)>) -> Request {
    Request { method: "GET".into(), url, headers, body: None }
}

fn check(status: u16) -> Result<(), SourceError> {
    match status {
        200 => Ok(()),
        401 => Err(SourceError::LoginRequired("sign in first".into())),
        404 => Err(SourceError::NotFound("404".into())),
        other => Err(SourceError::Network(format!("status {other}"))),
    }
}

fn text(url: String, headers: Vec<(String, String)>) -> Result<String, SourceError> {
    let response = host_http::fetch_text(&request(url, headers))?;
    check(response.status)?;
    Ok(response.text)
}

fn parse<E: std::fmt::Display>(error: E) -> SourceError {
    SourceError::Parse(error.to_string())
}

fn field(css: &str, attr: Option<&str>) -> Field {
    Field { css: css.into(), attr: attr.map(Into::into) }
}

fn cards(html: &str) -> Result<Listing, SourceError> {
    let document = Document::parse(html)?;
    let rows = document.rows(
        "li.card",
        &[field("a.t", None), field("a.t", Some("href")), field("img.c", Some("src")), field("small", None)],
    )?;
    let items = rows
        .into_iter()
        .filter_map(|row| {
            let [title, href, cover, subtitle]: [Option<String>; 4] = row.try_into().ok()?;
            Some(Item {
                id: href?.strip_prefix("/book/")?.into(),
                title: title?,
                subtitle,
                cover: cover.map(|path| format!("{BASE}{path}")),
            })
        })
        .collect();
    Ok(Listing { items, has_more: !document.texts("a.next")?.is_empty() })
}

#[derive(Deserialize)]
struct ChapterList { list: Vec<ChapterRow> }
#[derive(Deserialize)]
struct ChapterRow { id: String, title: String, group: Option<String>, at: Option<i64> }
#[derive(Deserialize)]
struct Sealed { md5: String, data: String }
#[derive(Deserialize)]
struct PageList { pages: Vec<PageRow> }
#[derive(Deserialize)]
struct PageRow { u: String, t: Vec<[u32; 6]> }

struct Source;

impl Guest for Source {
    fn sections() -> Result<Vec<Section>, SourceError> {
        Ok(vec![
            Section { id: "latest".into(), title: "最近更新".into() },
            Section { id: "popular".into(), title: "热门".into() },
        ])
    }

    fn browse(section: String, page: u32) -> Result<Listing, SourceError> {
        cards(&text(format!("{BASE}/list/{}?page={page}", host_encoding::url_encode(&section)), vec![])?)
    }

    fn search(query: String, page: u32) -> Result<Listing, SourceError> {
        let _ = host_storage::set("last-query", &query);
        cards(&text(format!("{BASE}/search?page={page}&q={}", host_encoding::url_encode(&query)), vec![])?)
    }

    fn get_detail(item: String) -> Result<Detail, SourceError> {
        let document = Document::parse(&text(format!("{BASE}/book/{}", host_encoding::url_encode(&item)), vec![])?)?;
        let first = |css: &str| -> Result<String, SourceError> {
            document.texts(css)?.into_iter().next().ok_or_else(|| SourceError::Parse(css.into()))
        };
        Ok(Detail {
            item: Item {
                title: first("h1")?,
                subtitle: None,
                cover: document.attrs("img.c", "src")?.first().map(|path| format!("{BASE}{path}")),
                id: item,
            },
            summary: first("p.sum")?,
            authors: document.texts("a.au")?,
            tags: document.texts("i.tag")?,
            status: document.texts("b.status")?.into_iter().next(),
            direction: Direction::RightToLeft,
        })
    }

    fn get_chapters(item: String) -> Result<Vec<Chapter>, SourceError> {
        let path = format!("/api/chapters/{}", host_encoding::url_encode(&item));
        let time = (host_env::now() / 1000).to_string();
        let signature = host_encoding::hex_encode(&host_crypto::hmac_sha256(
            b"fake-site-hmac-key",
            format!("{path}|{time}").as_bytes(),
        ));
        let body = text(format!("{BASE}{path}"), vec![("x-time".into(), time), ("x-sign".into(), signature)])?;
        let chapters: ChapterList = serde_json::from_str(&body).map_err(parse)?;
        Ok(chapters
            .list
            .into_iter()
            .map(|row| Chapter { id: row.id, title: row.title, group: row.group, published: row.at })
            .collect())
    }

    fn get_pages(item: String, chapter: String) -> Result<Vec<Page>, SourceError> {
        let _ = item;
        let body = text(format!("{BASE}/api/pages/{}", host_encoding::url_encode(&chapter)), vec![])?;
        let sealed: Sealed = serde_json::from_str(&body).map_err(parse)?;
        let data = host_encoding::base64_decode(&sealed.data).map_err(parse)?;
        if host_encoding::hex_encode(&host_crypto::md5(&data)) != sealed.md5 {
            return Err(SourceError::Parse("md5".into()));
        }
        let plain = host_crypto::aes_decrypt(BlockMode::Cbc, b"fake-aes-key--16", b"fake-aes-iv---16", &data)
            .map_err(parse)?;
        let list: PageList = serde_json::from_slice(&plain).map_err(parse)?;
        Ok(list
            .pages
            .into_iter()
            .map(|page| Page {
                url: format!("{BASE}{}", page.u),
                headers: vec![("referer".into(), format!("{BASE}/"))],
                tiles: page
                    .t
                    .iter()
                    .map(|t| Tile { src_x: t[0], src_y: t[1], dst_x: t[2], dst_y: t[3], w: t[4], h: t[5] })
                    .collect(),
            })
            .collect())
    }

    fn login(fields: Vec<(String, String)>) -> Result<(), SourceError> {
        let body = fields
            .iter()
            .map(|(name, value)| format!("{name}={}", host_encoding::url_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let response = host_http::fetch_text(&Request {
            method: "POST".into(),
            url: format!("{BASE}/login"),
            headers: vec![("content-type".into(), "application/x-www-form-urlencoded".into())],
            body: Some(body.into_bytes()),
        })?;
        check(response.status)?;
        host_secrets::set("token", &response.text)
    }
}

export!(Source);
