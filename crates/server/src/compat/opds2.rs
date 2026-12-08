use super::catalog::{self, Kind, List, Match, Page, Search};
use super::query::Params;
use super::references::{self, GroupFilter};
use super::{db_error, epub, progression, webpub};
use crate::{error::ApiError, state::AppState};
use axum::{
    Extension, Json, Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use komga_core::{AuthUser, config::oauth2_url};
use serde_json::{Value, json};

const FEED: &str = "application/opds+json";
const AUTH: &str = "application/opds-authentication+json";
pub(super) const PUBLICATION: &str = "application/opds-publication+json";
const PREFIX: &str = "/opds/v2";
const AUTH_REL: &str = "http://opds-spec.org/auth/document";

#[derive(Clone)]
pub(super) struct Origin(String);

impl Origin {
    pub(super) fn new(state: &AppState) -> Self {
        Self(
            state
                .config
                .oauth2
                .public_url
                .as_deref()
                .and_then(oauth2_url)
                .filter(|url| url.path() == "/" && url.query().is_none())
                .map(|url| url.origin().ascii_serialization())
                .unwrap_or_default(),
        )
    }

    fn href(&self, path: &str) -> String {
        format!("{}{PREFIX}{path}", self.0)
    }

    fn auth_url(&self) -> String {
        self.href("/auth")
    }

    fn auth_document(&self) -> Value {
        json!({
            "id": self.auth_url(), "title": "Komga",
            "description": "Enter your email and password to authenticate.",
            "links": [
                {"rel":"help","href":"https://komga.org"},
                {"rel":"logo","href":format!("{}/android-chrome-512x512.png", self.0)}
            ],
            "authentication":[{
                "type":"http://opds-spec.org/auth/basic","labels":{"login":"Email","password":"Password"}
            }],
        })
    }

    pub(super) fn challenge(&self) -> Response {
        let mut reply = (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, AUTH)],
            Json(self.auth_document()),
        )
            .into_response();
        reply.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"Realm\""),
        );
        if let Ok(value) = HeaderValue::from_str(&format!(
            "<{}>; rel=\"{AUTH_REL}\"; type=\"{AUTH}\"",
            self.auth_url()
        )) {
            reply.headers_mut().insert(header::LINK, value);
        }
        reply
    }
}

async fn auth(State(state): State<AppState>, headers: HeaderMap) -> Response {
    media_response(&headers, AUTH, Origin::new(&state).auth_document())
}

fn media_response(headers: &HeaderMap, kind: &'static str, payload: Value) -> Response {
    if !webpub::accepts(headers, kind) {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    }
    ([(header::CONTENT_TYPE, kind)], Json(payload)).into_response()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Recommended,
    KeepReading,
    OnDeck,
    LatestBooks,
    LatestSeries,
    Browse,
    Collections,
    ReadLists,
}

impl Section {
    fn path(self) -> &'static str {
        match self {
            Self::Recommended => "",
            Self::KeepReading => "/keep-reading",
            Self::OnDeck => "/on-deck",
            Self::LatestBooks => "/books/latest",
            Self::LatestSeries => "/series/latest",
            Self::Browse => "/browse",
            Self::Collections => "/collections",
            Self::ReadLists => "/readlists",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Recommended => "Recommended",
            Self::KeepReading => "Keep Reading",
            Self::OnDeck => "On Deck",
            Self::LatestBooks => "Latest Books",
            Self::LatestSeries => "Latest Series",
            Self::Browse => "Browse",
            Self::Collections => "Collections",
            Self::ReadLists => "Read Lists",
        }
    }
}

pub(super) fn routes() -> Router<AppState> {
    let mut router = Router::new()
        .route(
            "/opds/v2/catalog",
            get(library_feed).layer(Extension(Section::Recommended)),
        )
        .route("/opds/v2/search", get(search))
        .route(
            "/opds/v2/series/{id}",
            get(member_feed).layer(Extension(Member::Series)),
        )
        .route(
            "/opds/v2/collections/{id}",
            get(member_feed).layer(Extension(Member::Collection)),
        )
        .route(
            "/opds/v2/readlists/{id}",
            get(member_feed).layer(Extension(Member::ReadList)),
        )
        .route("/opds/v2/books/{id}/pages/{number}", get(super::opds2_page))
        .route(
            "/opds/v2/books/{id}/pages/{number}/raw",
            get(webpub::raw_page),
        )
        .route(
            "/opds/v2/books/{id}/resource/{*resource}",
            get(epub::resource),
        )
        .route("/opds/v2/books/{id}/thumbnail", get(thumbnail))
        .route(
            "/opds/v2/books/{id}/file",
            get(super::download_without_name),
        )
        .route("/opds/v2/books/{id}/file/{filename}", get(super::download))
        .route(
            "/opds/v2/books/{id}/progression",
            get(progression::read).put(progression::write),
        );
    for profile in ["", "/epub", "/pdf", "/divina"] {
        router = router.route(
            &format!("/opds/v2/books/{{id}}/manifest{profile}"),
            get(webpub::manifest),
        );
    }
    for section in [
        Section::Recommended,
        Section::KeepReading,
        Section::OnDeck,
        Section::LatestBooks,
        Section::LatestSeries,
        Section::Browse,
        Section::Collections,
        Section::ReadLists,
    ] {
        for library in ["/libraries", "/libraries/{id}"] {
            router = router.route(
                &format!("{PREFIX}{library}{}", section.path()),
                get(library_feed).layer(Extension(section)),
            );
        }
    }
    router
}

async fn thumbnail(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, crate::images::ImageRouteError> {
    if !webpub::accepts(&headers, "image/jpeg") {
        return Ok(StatusCode::NOT_ACCEPTABLE.into_response());
    }
    super::catalog_thumbnails::cover(
        &state,
        &user,
        Kind::Book,
        &id,
        crate::images::COVER_WIDTH,
        true,
        &headers,
    )
    .await
}

pub(super) fn public_routes() -> Router<AppState> {
    Router::new().route("/opds/v2/auth", get(auth))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn link(title: &str, href: String) -> Value {
    json!({"title":title,"href":href,"type":FEED})
}

fn series_link(origin: &Origin, row: &Value) -> Value {
    link(
        text(&row["metadata"], "title"),
        origin.href(&format!("/series/{}", text(row, "id"))),
    )
}

fn group_link(origin: &Origin, row: &Value, collection: bool) -> Value {
    let part = if collection {
        "collections"
    } else {
        "readlists"
    };
    link(
        text(row, "name"),
        origin.href(&format!("/{part}/{}", text(row, "id"))),
    )
}

fn root_links(origin: &Origin) -> Vec<Value> {
    vec![
        json!({"title":"Home","rel":"start","type":FEED,"href":origin.href("/catalog")}),
        json!({"title":"Search","rel":"search","type":FEED,"href":format!("{}{{?query}}",origin.href("/search")),"templated":true}),
    ]
}

fn links(origin: &Origin, href: &str, page: Option<&Page>) -> Vec<Value> {
    let mut links = vec![json!({"rel":"self","href":href})];
    links.extend(root_links(origin));
    if let Some(page) = page {
        if page.number > 0 {
            links.push(json!({"rel":"previous","href":format!("{href}?page={}", page.number - 1)}));
        }
        if page.has_next() {
            links.push(json!({"rel":"next","href":format!("{href}?page={}", page.number + 1)}));
        }
    }
    links
}

fn with_page(mut metadata: Value, page: &Page) -> Value {
    metadata["itemsPerPage"] = json!(page.size);
    metadata["currentPage"] = json!(page.number + 1);
    metadata["numberOfItems"] = json!(page.total);
    metadata
}

fn items(object: &mut Value, field: &str, content: Vec<Value>) {
    if !content.is_empty() {
        object[field] = json!(content);
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

struct LibraryFeed<'a> {
    state: &'a AppState,
    user: &'a AuthUser,
    origin: &'a Origin,
    id: Option<&'a str>,
    base: String,
    label: &'a str,
    modified: String,
}

impl LibraryFeed<'_> {
    async fn groups_page(&self, collection: bool, mut params: List) -> Result<Page, ApiError> {
        params.library_id = self.id.map(str::to_owned);
        references::groups(self.state, self.user, &params, collection, GroupFilter::All).await
    }

    async fn navigation(&self) -> Result<Vec<Value>, ApiError> {
        let mut sections = vec![Section::Recommended, Section::Browse];
        for (section, collection) in [(Section::Collections, true), (Section::ReadLists, false)] {
            if self
                .groups_page(
                    collection,
                    List {
                        size: Some(1),
                        ..List::default()
                    },
                )
                .await?
                .total
                > 0
            {
                sections.push(section);
            }
        }
        Ok(sections.into_iter().map(|section| {
            let title = if section == Section::ReadLists { "Read lists" } else { section.title() };
            json!({"title":title,"type":FEED,"rel":"subsection","href":format!("{}{}",self.base,section.path())})
        }).collect())
    }

    fn metadata(&self, section: Section) -> Value {
        let title = if section == Section::Browse {
            self.label.to_owned()
        } else {
            format!("{} - {}", self.label, section.title())
        };
        json!({"title":title,"modified":self.modified})
    }

    async fn content(
        &self,
        section: Section,
        mut params: List,
        recommended: bool,
    ) -> Result<Page, ApiError> {
        let series = matches!(section, Section::LatestSeries | Section::Browse);
        params.deleted = Some(false);
        let mut search = Search::default();
        if section != Section::OnDeck && (series || recommended) {
            params.library_id = self.id.map(str::to_owned);
        }
        if !series && section != Section::OnDeck {
            params.media_status = Some("READY".into());
        }
        params.sort = match section {
            Section::LatestBooks => Some("createdDate,desc"),
            Section::LatestSeries => {
                search.condition = Some(json!({"oneShot":{"operator":"isFalse"}}));
                Some("lastModifiedDate,desc")
            }
            Section::Browse => Some("metadata.titleSort,asc"),
            _ => None,
        }
        .map(str::to_owned);
        let group = self.id.map(|id| [id]);
        let filter = match section {
            Section::KeepReading => Match::InProgress,
            Section::OnDeck => Match::OnDeck(group.as_ref().map(|ids| ids.as_slice())),
            _ => Match::All,
        };
        catalog::list(
            self.state,
            self.user,
            if series { Kind::Series } else { Kind::Book },
            filter,
            &params,
            &search,
        )
        .await
    }

    async fn recommended(&self) -> Result<Value, ApiError> {
        let mut feed = json!({"metadata":self.metadata(Section::Recommended),
            "links":links(self.origin,&self.base,None), "navigation":self.navigation().await?});
        let mut groups = Vec::new();
        if self.id.is_none() {
            let libraries = catalog::libraries(self.state, self.user).await?;
            let mut group = json!({"metadata":{"title":"Libraries"},
                "links":[{"rel":"self","href":self.base}]});
            items(
                &mut group,
                "navigation",
                libraries
                    .iter()
                    .map(|library| {
                        link(
                            text(library, "name"),
                            self.origin
                                .href(&format!("/libraries/{}", text(library, "id"))),
                        )
                    })
                    .collect(),
            );
            groups.push(group);
        }
        for section in [
            Section::KeepReading,
            Section::OnDeck,
            Section::LatestBooks,
            Section::LatestSeries,
        ] {
            let page = self
                .content(
                    section,
                    List {
                        size: Some(5),
                        ..List::default()
                    },
                    true,
                )
                .await?;
            if page.rows.is_empty() {
                continue;
            }
            let mut group = json!({
                "metadata":with_page(json!({"title":section.title()}),&page),
                "links":[{"title":section.title(),"rel":"self","href":format!("{}{}", self.base, section.path()),"type":FEED}]
            });
            page_content(
                self.origin,
                &mut group,
                &page,
                section == Section::LatestSeries,
            );
            groups.push(group);
        }
        items(&mut feed, "groups", groups);
        Ok(feed)
    }

    async fn publishers(&self) -> Result<Vec<Value>, ApiError> {
        let mut q = catalog::discovery_scope(self.user);
        q.push(" SELECT DISTINCT m.publisher FROM series_metadata m JOIN series s ON s.id=m.series_id
                 WHERE m.publisher<>'' AND s.deleted_at IS NULL AND s.id IN (SELECT id FROM series_scope)
                 AND s.id NOT IN (SELECT series_id FROM hidden_series)");
        if let Some(id) = self.id {
            q.push(" AND s.library_id=").push_bind(id);
        }
        q.push(" ORDER BY lower(m.publisher),m.publisher");
        let publishers: Vec<String> = q
            .build_query_scalar()
            .fetch_all(&self.state.pools.reader)
            .await
            .map_err(db_error)?;
        Ok(publishers
            .iter()
            .map(|publisher| {
                link(
                    publisher,
                    query_link(&format!("{}/browse", self.base), "publisher", publisher),
                )
            })
            .collect())
    }

    async fn paged(&self, section: Section, params: List) -> Result<Value, ApiError> {
        let group_route = matches!(section, Section::Collections | Section::ReadLists);
        let collection = section == Section::Collections;
        let page = if group_route {
            self.groups_page(collection, params).await?
        } else {
            self.content(section, params, false).await?
        };
        let mut feed = json!({
            "metadata":with_page(self.metadata(section),&page),
            "links":links(self.origin,&format!("{}{}",self.base,section.path()),Some(&page))
        });
        if group_route || section == Section::Browse {
            feed["navigation"] = json!(self.navigation().await?);
            let mut group =
                json!({"metadata":{"title":if group_route { section.title() } else { "Series" }}});
            items(
                &mut group,
                "navigation",
                page.rows
                    .iter()
                    .map(|row| {
                        if group_route {
                            group_link(self.origin, row, collection)
                        } else {
                            series_link(self.origin, row)
                        }
                    })
                    .collect(),
            );
            let mut groups = vec![group];
            if section == Section::Browse {
                let publishers = self.publishers().await?;
                if !publishers.is_empty() {
                    groups.push(json!({"metadata":{"title":"Publisher"},"navigation":publishers}));
                }
            }
            feed["groups"] = json!(groups);
        } else {
            page_content(
                self.origin,
                &mut feed,
                &page,
                section == Section::LatestSeries,
            );
        }
        Ok(feed)
    }
}

fn page_content(origin: &Origin, feed: &mut Value, page: &Page, series: bool) {
    if series {
        items(
            feed,
            "navigation",
            page.rows
                .iter()
                .map(|row| series_link(origin, row))
                .collect(),
        );
    } else {
        items(
            feed,
            "publications",
            page.rows
                .iter()
                .map(|row| publication(origin, row))
                .collect(),
        );
    }
}

async fn library_feed(
    State(state): State<AppState>,
    Extension(origin): Extension<Origin>,
    Extension(user): Extension<AuthUser>,
    Extension(section): Extension<Section>,
    path: Option<Path<String>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let id = path.as_ref().map(|path| path.0.as_str());
    let library = if let Some(id) = id {
        catalog::library(&state, &user, id).await?
    } else {
        Value::Null
    };
    let label = library["name"].as_str().unwrap_or("All libraries");
    let base =
        origin.href(&id.map_or_else(|| "/libraries".to_owned(), |id| format!("/libraries/{id}")));
    let feed = LibraryFeed {
        state: &state,
        user: &user,
        origin: &origin,
        id,
        base,
        label,
        modified: if let Some(id) = id {
            sqlx::query_scalar::<_, String>("SELECT updated_at FROM library WHERE id=?")
                .bind(id)
                .fetch_one(&state.pools.reader)
                .await
                .map_err(db_error)?
        } else {
            now()
        },
    };
    let json = if section == Section::Recommended {
        feed.recommended().await?
    } else {
        let query = Params::parse(query);
        let mut params = query.pageable();
        if section == Section::Browse {
            params.opds_publishers = query
                .values("publisher")
                .into_iter()
                .map(str::to_owned)
                .collect();
        }
        feed.paged(section, params).await?
    };
    Ok(media_response(&headers, FEED, json))
}

#[derive(Clone, Copy)]
enum Member {
    Series,
    Collection,
    ReadList,
}

async fn member_feed(
    State(state): State<AppState>,
    Extension(origin): Extension<Origin>,
    Extension(user): Extension<AuthUser>,
    Extension(member): Extension<Member>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let query = Params::parse(query);
    let mut params = query.pageable();
    params.deleted = Some(false);
    let mut search = Search::default();
    let (part, kind, filter, title, modified, description) = match member {
        Member::Series => {
            let row = catalog::detail(&state, &user, Kind::Series, &id).await?;
            if let Some(tag) = query.repeated("tag").first() {
                search.condition = Some(json!({"tag":{"operator":"is","value":tag}}));
            }
            let summary = text(&row["metadata"], "summary");
            let summary = if summary.trim().is_empty() {
                text(&row["booksMetadata"], "summary")
            } else {
                summary
            };
            (
                "series",
                Kind::Book,
                Match::Series(&id),
                text(&row["metadata"], "title").to_owned(),
                text(&row, "lastModified").to_owned(),
                summary.to_owned(),
            )
        }
        Member::Collection | Member::ReadList => {
            let collection = matches!(member, Member::Collection);
            let row = references::group_detail(&state, &user, &id, collection).await?;
            let ordered = row["ordered"] == true;
            params.sort = Some(
                if collection {
                    if ordered {
                        "collection.number,asc"
                    } else {
                        "metadata.titleSort,asc"
                    }
                } else {
                    references::readlist_order(ordered)
                }
                .into(),
            );
            let (part, kind, filter) = if collection {
                ("collections", Kind::Series, Match::Collection(&id))
            } else {
                ("readlists", Kind::Book, Match::ReadList(&id))
            };
            (
                part,
                kind,
                filter,
                text(&row, "name").to_owned(),
                text(&row, "lastModifiedDate").to_owned(),
                String::new(),
            )
        }
    };
    if kind == Kind::Book {
        params.media_status = Some("READY".into());
    }
    let href = origin.href(&format!("/{part}/{id}"));
    let page = catalog::list(&state, &user, kind, filter, &params, &search).await?;
    let mut metadata = json!({"title":title,"modified":modified});
    if !description.is_empty() {
        metadata["description"] = json!(description);
    }
    let mut feed =
        json!({"metadata":with_page(metadata,&page),"links":links(&origin,&href,Some(&page))});
    page_content(&origin, &mut feed, &page, kind == Kind::Series);
    if matches!(member, Member::Series) {
        let mut q = catalog::discovery_scope(&user);
        q.push(" SELECT DISTINCT t.tag FROM book_tag t JOIN book b ON b.id=t.book_id CROSS JOIN viewer v
            WHERE b.series_id=").push_bind(&id)
            .push(" AND b.deleted_at IS NULL AND b.id NOT IN (SELECT book_id FROM hidden_books) AND ")
            .push(catalog::BOOK_LIBRARY_ACCESS).push(" ORDER BY lower(t.tag),t.tag");
        let tags: Vec<String> = q
            .build_query_scalar()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?;
        let tag_links = tags
            .iter()
            .map(|tag| {
                let mut link = link(tag, query_link(&href, "tag", tag));
                if query.repeated("tag").first() == Some(tag) {
                    link["rel"] = json!("self");
                }
                link
            })
            .collect::<Vec<_>>();
        if !tag_links.is_empty() {
            feed["facets"] = json!([{"metadata":{"title":"Tag"},"links":tag_links}]);
        }
    }
    Ok(media_response(&headers, FEED, feed))
}

fn query_link(href: &str, key: &str, value: &str) -> String {
    format!(
        "{href}?{key}={}",
        url::form_urlencoded::byte_serialize(value.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    )
}

async fn search(
    State(state): State<AppState>,
    Extension(origin): Extension<Origin>,
    Extension(user): Extension<AuthUser>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let query = Params::parse(query);
    let term = query.repeated("query").first();
    let mut groups = Vec::new();
    for (kind, title) in [(Kind::Series, "Series"), (Kind::Book, "Books")] {
        let params = List {
            deleted: Some(false),
            sort: Some("relevance".into()),
            opds_title_words: term
                .into_iter()
                .flat_map(|term| term.split_whitespace())
                .map(str::to_owned)
                .collect(),
            ..List::default()
        };
        let search = Search {
            condition: (kind == Kind::Series).then(|| json!({"oneShot":{"operator":"isFalse"}})),
            ..Search::default()
        };
        let page = catalog::list(&state, &user, kind, Match::All, &params, &search).await?;
        if !page.rows.is_empty() {
            let mut group = json!({"metadata":{"title":title}});
            page_content(&origin, &mut group, &page, kind == Kind::Series);
            groups.push(group);
        }
    }
    let params = List {
        search: term.cloned(),
        ..List::default()
    };
    for (collection, title) in [(true, "Collections"), (false, "Read Lists")] {
        let page = references::groups(&state, &user, &params, collection, GroupFilter::All).await?;
        if !page.rows.is_empty() {
            groups.push(
                json!({"metadata":{"title":title},"navigation":page.rows.iter().map(|row|
                group_link(&origin,row,collection)).collect::<Vec<_>>()}),
            );
        }
    }
    let mut feed =
        json!({"metadata":{"title":"Search results","modified":now()},"links":root_links(&origin)});
    items(&mut feed, "groups", groups);
    Ok(media_response(&headers, FEED, feed))
}

fn publication(origin: &Origin, book: &Value) -> Value {
    let base = origin.href(&format!("/books/{}", text(book, "id")));
    let (metadata, links, thumbnail) = publication_parts(origin, book, &base);
    json!({"context":"https://readium.org/webpub-manifest/context.jsonld",
        "metadata":metadata,"links":links,"images":[thumbnail],
        "readingOrder":[],"resources":[],"toc":[],"landmarks":[],"pageList":[]})
}

pub(super) fn publication_parts(
    origin: &Origin,
    book: &Value,
    base: &str,
) -> (Value, Vec<Value>, Value) {
    let mut metadata = webpub::publication_metadata(book);
    metadata["belongsTo"]["series"][0]["links"] = json!([{
        "href":origin.href(&format!("/series/{}",text(book,"seriesId"))),"type":FEED
    }]);
    let properties = json!({"authenticate":{"href":origin.auth_url(),"type":AUTH}});
    let media = text(&book["media"], "mediaType");
    let profile = match media {
        "application/pdf" | komga_archive::epub::MIME => Some(webpub::WEBPUB),
        "application/zip"
        | "application/x-rar-compressed"
        | "application/x-rar-compressed; version=4"
        | "application/x-rar-compressed; version=5" => Some(webpub::DIVINA),
        _ => None,
    };
    let mut manifest =
        json!({"rel":"self","href":format!("{base}/manifest"),"properties":properties});
    if let Some(profile) = profile {
        manifest["type"] = json!(profile);
    }
    let mut links = vec![manifest];
    if media == "application/pdf" || book["media"]["epubDivinaCompatible"] == true {
        links.push(json!({"href":format!("{base}/manifest/divina"),"type":webpub::DIVINA,"properties":properties}));
    }
    let mut acquisition = json!({"rel":"http://opds-spec.org/acquisition","href":format!("{base}/file"),"properties":properties});
    if !media.is_empty() {
        acquisition["type"] = json!(webpub::export_type(media).unwrap_or(media));
    }
    links.push(acquisition);
    links.push(
        json!({"rel":"http://www.cantook.com/api/progression","href":format!("{base}/progression"),
        "type":progression::CONTENT_TYPE,"properties":properties}),
    );
    let thumbnail =
        json!({"href":format!("{base}/thumbnail"),"type":"image/jpeg","properties":properties});
    (metadata, links, thumbnail)
}

pub(super) fn manifest_base(origin: &Origin, id: &str) -> String {
    origin.href(&format!("/books/{id}"))
}
