//! Misbehaving plugin: `search(case)` picks what goes wrong.
wit_bindgen::generate!({ path: "../../wit", world: "source-plugin" });

use exports::rr::source::source::{Chapter, Detail, Guest, Listing, Page, Section, SourceError};
use rr::source::{
    host_crypto, host_env, host_html::Document,
    host_http::{self, Request},
    host_secrets, host_storage,
    types::Item,
};
use std::hint::black_box;

const SITE: &str = "http://site.test";

fn one(id: String) -> Result<Listing, SourceError> {
    Ok(Listing { items: vec![Item { id, title: "done".into(), subtitle: None, cover: None }], has_more: false })
}

fn send(method: &str, url: &str, headers: Vec<(String, String)>, body: Option<Vec<u8>>) -> Result<Listing, SourceError> {
    let response = host_http::fetch(&Request { method: method.into(), url: url.into(), headers, body })?;
    one(format!("{} {}", response.status, response.body.len()))
}

fn get(url: &str) -> Result<Listing, SourceError> {
    send("GET", url, vec![], None)
}

#[inline(never)]
fn recurse(n: u64) -> u64 {
    let frame = black_box([n; 16]);
    if n == u64::MAX { 0 } else { recurse(n + 1).wrapping_add(frame[3]) }
}

fn many(count: usize, title: &str) -> Result<Listing, SourceError> {
    let items = (0..count)
        .map(|i| Item { id: if title.is_empty() { String::new() } else { i.to_string() }, title: title.into(), subtitle: None, cover: None })
        .collect();
    Ok(Listing { items, has_more: false })
}

struct Bad;

impl Guest for Bad {
    fn sections() -> Result<Vec<Section>, SourceError> { Ok(vec![]) }
    fn browse(_: String, _: u32) -> Result<Listing, SourceError> { one("ok".into()) }
    fn search(case: String, _: u32) -> Result<Listing, SourceError> {
        let (case, arg) = case.split_once(' ').unwrap_or((&case, ""));
        match case {
            "ok" => one("ok".into()),
            "loop" => { let mut x = 0u64; loop { x = black_box(x + 1) } }
            "host-loop" => loop { black_box(host_crypto::md5(b"x")); },
            "log-loop" => loop { host_env::log(host_env::Level::Info, &"x".repeat(60_000)) },
            "sleep" => { host_env::sleep(3_600_000); one("woke".into()) }
            "alloc" => { let mut v: Vec<Vec<u8>> = vec![]; loop { v.push(black_box(vec![1; 1 << 20])) } }
            "alloc-big" => one(black_box(vec![1u8; 1 << 30]).len().to_string()),
            "recurse" => one(recurse(0).to_string()),
            "trap" => panic!("x"),
            "get" => get(arg),
            "fetch-many" => { for _ in 0..arg.parse::<u32>().unwrap() { get(&format!("{SITE}/ok"))?; } one("all".into()) }
            "bytes-many" => { for _ in 0..8 { get(&format!("{SITE}/blob?n=6000000"))?; } one("all".into()) }
            "header" => send("GET", &format!("{SITE}/ok"), vec![(arg.into(), "x".into())], None),
            "method" => send(arg, &format!("{SITE}/ok"), vec![], None),
            "big-body" => send("POST", &format!("{SITE}/ok"), vec![], Some(vec![0; 300_000])),
            "big-headers" => send("GET", &format!("{SITE}/ok"), (0..2000).map(|i| (format!("x-{i}"), "v".repeat(1000))).collect(), None),
            "big-return" => many(200_000, &"x".repeat(100)),
            "many-empty" => many(400_000, ""),
            "html-many" => { let mut open = vec![]; for _ in 0..5 { open.push(Document::parse("<p>x</p>")?); } one(open.len().to_string()) }
            "html-big" => { Document::parse(&"<b>x</b>".repeat(400_000))?; one("parsed".into()) }
            "html-css" => { Document::parse("<p>x</p>")?.texts("p:::")?; one("selected".into()) }
            "random" => one(host_env::random(arg.parse().unwrap()).len().to_string()),
            "store-set" => { host_storage::set(arg, "1")?; one("set".into()) }
            "store-get" => one(host_storage::get(arg)?.unwrap_or("none".into())),
            "store-big" => { host_storage::set("big", &"x".repeat(20_000))?; one("set".into()) }
            "store-many" => { for i in 0..65 { host_storage::set(&i.to_string(), "1")?; } one("set".into()) }
            "secret-set" => { host_secrets::set("token", arg)?; one("set".into()) }
            "secret-get" => one(host_secrets::get("token")?.unwrap_or("none".into())),
            _ => Err(SourceError::Other("unknown case".into())),
        }
    }
    fn get_detail(_: String) -> Result<Detail, SourceError> { Err(SourceError::NotFound("gone".into())) }
    fn get_chapters(_: String) -> Result<Vec<Chapter>, SourceError> { Ok(vec![]) }
    fn get_pages(_: String, _: String) -> Result<Vec<Page>, SourceError> { Ok(vec![]) }
    fn login(_: Vec<(String, String)>) -> Result<(), SourceError> { Err(SourceError::Other("no login".into())) }
}

export!(Bad);
