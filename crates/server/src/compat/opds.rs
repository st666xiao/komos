use super::{catalog, query::Params, references};
use crate::{error::ApiError, state::AppState};
use axum::{
    extract::{ConnectInfo, Extension, Path, Query, RawQuery, State},
    http::{header, request::Parts, uri::Authority},
    response::{IntoResponse, Response},
};
use catalog::{Kind, List, Match, Page, Search};
use komga_core::{AuthUser, Role};
use quick_xml::escape::escape;
use serde_json::Value;
use std::{fmt::Write, net::SocketAddr, path::Path as FsPath};

const PREFIX: &str = "/opds/v1.2";
const NAV: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";
const ACQ: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";
const ROOT_LINKS: [(&str, &str, &str, &str); 9] = [
    (
        "Keep Reading",
        "keep-reading",
        "keepReading",
        "Continue reading your in progress books",
    ),
    ("On Deck", "ondeck", "ondeck", "Browse what to read next"),
    ("All series", "series", "allSeries", "Browse by series"),
    (
        "Latest series",
        "series/latest",
        "latestSeries",
        "Browse latest series",
    ),
    (
        "Latest books",
        "books/latest",
        "latestBooks",
        "Browse latest books",
    ),
    (
        "All libraries",
        "libraries",
        "allLibraries",
        "Browse by library",
    ),
    (
        "All collections",
        "collections",
        "allCollections",
        "Browse by collection",
    ),
    (
        "All read lists",
        "readlists",
        "allReadLists",
        "Browse by read lists",
    ),
    (
        "All publishers",
        "publishers",
        "allPublishers",
        "Browse by publishers",
    ),
];

#[derive(Clone)]
pub(crate) struct Base(String);

impl Base {
    pub(crate) fn from_request(parts: &Parts, state: &AppState) -> Self {
        let headers = &parts.headers;
        let trusted = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|peer| {
                state
                    .config
                    .auth
                    .trusted_proxies
                    .iter()
                    .any(|net| net.contains(&peer.0.ip()))
            });
        let forwarded = |name| trusted.then(|| headers.get(name)?.to_str().ok()).flatten();
        let scheme = forwarded("x-forwarded-proto")
            .filter(|&scheme| matches!(scheme, "http" | "https"))
            .or_else(|| parts.uri.scheme_str())
            .unwrap_or("http");
        let host = forwarded("x-forwarded-host")
            .or_else(|| parts.uri.authority().map(Authority::as_str))
            .or_else(|| headers.get(header::HOST)?.to_str().ok())
            .and_then(|host| host.parse::<Authority>().ok())
            .filter(|host| !host.as_str().contains('@'));
        Self(match host {
            Some(host) => format!("{scheme}://{host}{PREFIX}"),
            None => PREFIX.into(),
        })
    }
}

fn now() -> String {
    chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

fn xml(s: &str) -> String {
    let clean = s
        .chars()
        .filter(|&c| {
            matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        })
        .collect::<String>();
    escape(&clean).into_owned()
}

fn make_response(body: String, kind: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "max-age=0, private, must-revalidate"),
        ],
        body,
    )
        .into_response()
}

fn link(out: &mut String, rel: &str, kind: &str, href: &str) {
    let _ = write!(
        out,
        "<link rel=\"{}\" type=\"{}\" href=\"{}\"/>",
        xml(rel),
        xml(kind),
        xml(href)
    );
}

fn start(base: &Base, id: &str, title: &str, route: &str) -> String {
    let now = now();
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:pse=\"http://vaemendis.net/opds-pse/ns\"><id>{}</id><title>{}</title><updated>{now}</updated><author><name>Komga</name><uri>https://github.com/gotson/komga</uri></author>",
        xml(id),
        xml(title)
    );
    link(&mut out, "self", NAV, route);
    link(&mut out, "start", NAV, &format!("{}/catalog", base.0));
    out
}

fn feed_id<'a>(base: &Base, route: &'a str) -> &'a str {
    let path = route
        .strip_prefix(&base.0)
        .unwrap_or(route)
        .trim_start_matches('/');
    ROOT_LINKS
        .iter()
        .find_map(|(_, route, id, _)| (*route == path).then_some(*id))
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path))
}

fn finish(mut out: String, kind: &'static str) -> Response {
    out.push_str("</feed>");
    make_response(out, kind)
}

fn nav(out: &mut String, id: &str, title: &str, href: &str, description: &str) {
    let _ = write!(
        out,
        "<entry><id>{}</id><title>{}</title><updated>{}</updated><content type=\"text\">{}</content>",
        xml(id),
        xml(title),
        now(),
        xml(description)
    );
    link(out, "subsection", NAV, href);
    out.push_str("</entry>");
}

fn get_str<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

fn acquire(base: &Base, out: &mut String, book: &Value, user: &AuthUser, show_series: bool) {
    let id = get_str(book, "id");
    let book_url = format!("{}/books/{id}", base.0);
    let metadata = &book["metadata"];
    let title = get_str(metadata, "title");
    let title = if show_series {
        format!(
            "{} {}: {title}",
            get_str(book, "seriesTitle"),
            get_str(metadata, "number")
        )
    } else {
        title.into()
    };
    let file = FsPath::new(get_str(book, "opdsPath"));
    let extension = file
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_lowercase();
    let summary = get_str(metadata, "summary");
    let mut content = format!("{extension} - {}", get_str(book, "size"));
    if !summary.trim().is_empty() {
        let _ = write!(content, "\n\n{summary}");
    }
    let _ = write!(
        out,
        "<entry><id>{}</id><title>{}</title><updated>{}</updated><content type=\"text\">{}</content>",
        xml(id),
        xml(&title),
        xml(get_str(book, "lastModified")),
        xml(&content)
    );
    if let Some(authors) = metadata["authors"].as_array() {
        for author in authors {
            let _ = write!(
                out,
                "<author><name>{}</name></author>",
                xml(get_str(author, "name"))
            );
        }
    }
    link(
        out,
        "http://opds-spec.org/image/thumbnail",
        "image/jpeg",
        &format!("{book_url}/thumbnail/small"),
    );
    link(
        out,
        "http://opds-spec.org/image",
        "image/jpeg",
        &format!("{book_url}/thumbnail"),
    );
    if user.roles.contains(&Role::FileDownload)
        && let Some(filename) = file.file_name()
        && let Some(filename) = filename.to_str()
    {
        let escaped = url::form_urlencoded::byte_serialize(filename.replace(';', "").as_bytes())
            .collect::<String>()
            .replace('+', "%20");
        link(
            out,
            "http://opds-spec.org/acquisition",
            get_str(&book["media"], "mediaType"),
            &format!("{book_url}/file/{escaped}"),
        );
    }
    let total = book["media"]["pagesCount"].as_u64().unwrap_or(0);
    if total > 0
        && user.roles.contains(&Role::PageStreaming)
        && let Some(media_type) = book["opdsPageType"].as_str()
    {
        let (media_type, query) = if media_type == "convert" {
            ("image/jpeg", "?convert=jpeg")
        } else {
            (media_type, "")
        };
        let _ = write!(
            out,
            "<link rel=\"http://vaemendis.net/opds-pse/stream\" type=\"{media_type}\" href=\"{}/pages/{{pageNumber}}{query}\" pse:count=\"{total}\"",
            xml(&book_url)
        );
        if let Some(page) = book["readProgress"]["page"].as_u64() {
            let _ = write!(
                out,
                " pse:lastRead=\"{page}\" pse:lastReadDate=\"{}\"",
                xml(get_str(&book["readProgress"], "readDate"))
            );
        }
        out.push_str("/>");
    }
    out.push_str("</entry>");
}

fn encode_query(pair: &str, value: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair(pair, value)
        .finish()
}

fn paging(out: &mut String, route: &str, page: &Page, params: &List) {
    let mut prefix = format!("{route}?");
    if let Some(search) = &params.search {
        prefix.push_str(&encode_query("search", search));
        prefix.push('&');
    }
    if let Some(publisher) = &params.publisher {
        prefix.push_str(&encode_query("publisher", publisher));
        prefix.push('&');
    }
    if page.number > 0 {
        link(
            out,
            "previous",
            NAV,
            &format!("{prefix}page={}", page.number - 1),
        );
    }
    if page.has_next() {
        link(
            out,
            "next",
            NAV,
            &format!("{prefix}page={}", page.number + 1),
        );
    }
}

pub(crate) async fn root(Extension(base): Extension<Base>) -> Response {
    let mut out = start(
        &base,
        "root",
        "Komga OPDS catalog",
        &format!("{}/catalog", base.0),
    );
    link(
        &mut out,
        "search",
        "application/opensearchdescription+xml",
        &format!("{}/search", base.0),
    );
    for (title, route, id, description) in ROOT_LINKS {
        nav(
            &mut out,
            id,
            title,
            &format!("{}/{route}", base.0),
            description,
        );
    }
    finish(out, NAV)
}

pub(crate) async fn search(Extension(base): Extension<Base>) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><OpenSearchDescription xmlns=\"http://a9.com/-/spec/opensearch/1.1/\"><ShortName>Search</ShortName><Description>Search for series</Description><InputEncoding>UTF-8</InputEncoding><OutputEncoding>UTF-8</OutputEncoding><Url type=\"{ACQ}\" template=\"{}/series?search={{searchTerms}}\"/></OpenSearchDescription>",
        xml(&base.0)
    );
    make_response(body, "application/opensearchdescription+xml")
}

async fn series_feed(
    base: &Base,
    state: &AppState,
    user: &AuthUser,
    route: &str,
    title: &str,
    filter: Match<'_>,
    mut params: List,
) -> Result<Response, ApiError> {
    params.deleted = Some(false);
    let page = catalog::list(
        state,
        user,
        Kind::Series,
        filter,
        &params,
        &Search::default(),
    )
    .await?;
    let mut out = start(base, feed_id(base, route), title, route);
    paging(&mut out, route, &page, &params);
    for row in page.rows {
        let id = get_str(&row, "id");
        nav(
            &mut out,
            id,
            get_str(&row["metadata"], "title"),
            &format!("{}/series/{id}", base.0),
            "",
        );
    }
    Ok(finish(out, NAV))
}

async fn books_feed(
    base: &Base,
    state: &AppState,
    user: &AuthUser,
    route: &str,
    title: &str,
    filter: Match<'_>,
    mut params: List,
) -> Result<Response, ApiError> {
    if !matches!(filter, Match::OnDeck(_)) {
        params.deleted = Some(false);
        params.media_status = Some("READY".into());
    }
    params.opds = true;
    let page = catalog::list(state, user, Kind::Book, filter, &params, &Search::default()).await?;
    let mut out = start(base, feed_id(base, route), title, route);
    paging(&mut out, route, &page, &params);
    for row in page.rows {
        acquire(
            base,
            &mut out,
            &row,
            user,
            !matches!(filter, Match::Series(_)),
        );
    }
    Ok(finish(out, ACQ))
}

pub(crate) async fn series(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Response, ApiError> {
    series_feed(
        &base,
        &state,
        &user,
        &format!("{}/series", base.0),
        "All series",
        Match::All,
        params,
    )
    .await
}
pub(crate) async fn latest_series(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Query(mut params): Query<List>,
) -> Result<Response, ApiError> {
    params.sort = Some("lastModifiedDate,desc".into());
    series_feed(
        &base,
        &state,
        &user,
        &format!("{}/series/latest", base.0),
        "Latest series",
        Match::All,
        params,
    )
    .await
}
pub(crate) async fn series_books(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(params): Query<List>,
) -> Result<Response, ApiError> {
    let row = catalog::detail(&state, &user, Kind::Series, &id).await?;
    books_feed(
        &base,
        &state,
        &user,
        &format!("{}/series/{id}", base.0),
        get_str(&row["metadata"], "title"),
        Match::Series(&id),
        params,
    )
    .await
}
pub(crate) async fn latest_books(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Query(mut params): Query<List>,
) -> Result<Response, ApiError> {
    params.sort = Some("createdDate,desc".into());
    books_feed(
        &base,
        &state,
        &user,
        &format!("{}/books/latest", base.0),
        "Latest books",
        Match::All,
        params,
    )
    .await
}
pub(crate) async fn keep_reading(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Response, ApiError> {
    books_feed(
        &base,
        &state,
        &user,
        &format!("{}/keep-reading", base.0),
        "Keep Reading",
        Match::InProgress,
        params,
    )
    .await
}
pub(crate) async fn on_deck(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    books_feed(
        &base,
        &state,
        &user,
        &format!("{}/ondeck", base.0),
        "On Deck",
        Match::OnDeck(None),
        Params::parse(raw).pageable(),
    )
    .await
}
pub(crate) async fn libraries(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
) -> Result<Response, ApiError> {
    let route = format!("{}/libraries", base.0);
    let mut out = start(&base, "allLibraries", "All libraries", &route);
    for row in catalog::libraries(&state, &user).await? {
        let id = get_str(&row, "id");
        nav(
            &mut out,
            id,
            get_str(&row, "name"),
            &format!("{route}/{id}"),
            "",
        );
    }
    Ok(finish(out, NAV))
}
pub(crate) async fn library(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(params): Query<List>,
) -> Result<Response, ApiError> {
    let row = catalog::library(&state, &user, &id).await?;
    series_feed(
        &base,
        &state,
        &user,
        &format!("{}/libraries/{id}", base.0),
        get_str(&row, "name"),
        Match::Library(&id),
        params,
    )
    .await
}

async fn groups_feed(
    base: &Base,
    state: &AppState,
    user: &AuthUser,
    params: List,
    collection: bool,
) -> Result<Response, ApiError> {
    let (part, title) = if collection {
        ("collections", "All collections")
    } else {
        ("readlists", "All read lists")
    };
    let route = format!("{}/{part}", base.0);
    let page = references::groups(
        state,
        user,
        &params,
        collection,
        references::GroupFilter::All,
    )
    .await?;
    let mut out = start(base, feed_id(base, &route), title, &route);
    paging(&mut out, &route, &page, &params);
    for row in page.rows {
        let id = get_str(&row, "id");
        nav(
            &mut out,
            id,
            get_str(&row, "name"),
            &format!("{route}/{id}"),
            "",
        );
    }
    Ok(finish(out, NAV))
}
pub(crate) async fn collections(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Response, ApiError> {
    groups_feed(&base, &state, &user, params, true).await
}
pub(crate) async fn readlists(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Response, ApiError> {
    groups_feed(&base, &state, &user, params, false).await
}
pub(crate) async fn collection(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(mut params): Query<List>,
) -> Result<Response, ApiError> {
    let row = references::group_detail(&state, &user, &id, true).await?;
    if row["ordered"] != true {
        params.sort = Some("metadata.titleSort,asc".into());
    }
    series_feed(
        &base,
        &state,
        &user,
        &format!("{}/collections/{id}", base.0),
        get_str(&row, "name"),
        Match::Collection(&id),
        params,
    )
    .await
}
pub(crate) async fn readlist(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    Query(mut params): Query<List>,
) -> Result<Response, ApiError> {
    let row = references::group_detail(&state, &user, &id, false).await?;
    params.sort = Some(references::readlist_order(row["ordered"] == true).into());
    books_feed(
        &base,
        &state,
        &user,
        &format!("{}/readlists/{id}", base.0),
        get_str(&row, "name"),
        Match::ReadList(&id),
        params,
    )
    .await
}
pub(crate) async fn publishers(
    State(state): State<AppState>,
    Extension(base): Extension<Base>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<List>,
) -> Result<Response, ApiError> {
    let route = format!("{}/publishers", base.0);
    let rows = references::terms(&state, &user, "publishers").await?;
    let page = Page {
        total: rows.len() as i64,
        number: i64::from(params.page),
        size: 20,
        rows: Vec::new(),
        sorted: true,
    };
    let mut out = start(&base, "allPublishers", "All publishers", &route);
    paging(&mut out, &route, &page, &params);
    for name in rows
        .iter()
        .skip(params.page as usize * 20)
        .take(20)
        .filter_map(Value::as_str)
    {
        nav(
            &mut out,
            &format!(
                "publisher:{}",
                encode_query("publisher", name)
                    .trim_start_matches("publisher=")
                    .replace('+', "%20")
            ),
            name,
            &format!("{}/series?{}", base.0, encode_query("publisher", name)),
            "",
        );
    }
    Ok(finish(out, NAV))
}
