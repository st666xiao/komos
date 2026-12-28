use super::text_match::{push_contains, push_exact_first};
use super::{bad_request, db_error, forbidden, missing};
use crate::error::ApiError;
use crate::state::AppState;
use komga_core::{AppError, AuthUser};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{QueryBuilder, Sqlite};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Book,
    Series,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct List {
    pub page: u32,
    pub size: Option<u32>,
    pub unpaged: bool,
    pub sort: Option<String>,
    pub search: Option<String>,
    pub publisher: Option<String>,
    #[serde(skip)]
    pub(super) opds_title_words: Vec<String>,
    #[serde(skip)]
    pub(super) opds_publishers: Vec<String>,
    pub library_id: Option<String>,
    pub deleted: Option<bool>,
    pub media_status: Option<String>,
    pub(super) wall_feed: Option<WallFeed>,
    pub(super) hide_read_except_favorites: bool,
    /// Our home page: a book left on its last few pages counts as read, so it
    /// leaves "keep reading" and the next volume can take its place.
    pub(super) credits_as_read: bool,
    #[serde(skip)]
    pub opds: bool,
    #[serde(skip)]
    pub(super) preserve_tracking_members: bool,
    #[serde(skip)]
    pub(super) room_series: bool,
    #[serde(skip)]
    pub series_filters: super::series_lists::SeriesFilters,
    #[serde(skip)]
    pub(super) book_filters: super::book_lists::BookFilters,
    #[serde(skip)]
    pub(super) book_order: Option<Vec<super::book_lists::BookSort>>,
    #[serde(skip)]
    pub(super) series_order: Option<Vec<super::series_lists::SeriesSort>>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WallFeed {
    OnDeck,
    New,
    Updated,
    Read,
}

fn title_column(kind: Kind) -> &'static str {
    match kind {
        Kind::Book => "coalesce(bm.title,b.name)",
        Kind::Series => "coalesce(sm.title,s.name)",
    }
}

const SERIES_LAST_READ: &str = "(SELECT max(r.read_at) FROM read_progress r
    JOIN book n ON n.id=r.book_id CROSS JOIN viewer v
    WHERE n.series_id=s.id AND n.deleted_at IS NULL AND r.user_id=v.id AND r.completed=1
      AND n.id NOT IN (SELECT book_id FROM hidden_books)
      AND (v.admin OR v.all_libraries OR EXISTS (
        SELECT 1 FROM user_library_access a WHERE a.user_id=v.id AND a.library_id=n.library_id)))";

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Search {
    pub condition: Option<Value>,
    pub full_text_search: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Match<'a> {
    All,
    Id(&'a str),
    Series(&'a str),
    Library(&'a str),
    Collection(&'a str),
    ReadList(&'a str),
    Duplicates,
    InProgress,
    OnDeck(Option<&'a [&'a str]>),
    Updated,
}

pub(super) const SERIES_READ_STATUS: &str = "(SELECT CASE WHEN count(*)=0 THEN 'UNREAD' WHEN sum(r.completed)=s.book_count
                THEN 'READ' ELSE 'IN_PROGRESS' END
              FROM book n JOIN read_progress r ON r.book_id=n.id
              WHERE n.series_id=s.id AND n.deleted_at IS NULL AND r.user_id=(SELECT id FROM viewer))";

/// Stopped within the last three pages, after at least three quarters of the
/// book. Those pages are usually credits. EPUB positions are not pages.
fn left_at_credits(progress: &str, media: &str) -> String {
    format!(
        "({progress}.completed=0 AND {media}.page_count-{progress}.page<=3
          AND {progress}.page*4>={media}.page_count*3
          AND {media}.media_type<>'application/epub+zip')"
    )
}

pub(crate) const BOOK_LIBRARY_ACCESS: &str = "(v.admin OR v.all_libraries OR EXISTS (
    SELECT 1 FROM user_library_access a WHERE a.user_id=v.id AND a.library_id=b.library_id))";

pub(super) const UNRESTRICTED_ACCESS: &str =
    "((v.admin OR v.all_libraries) AND v.age IS NULL AND NOT EXISTS (
        SELECT 1 FROM user_label_restriction r WHERE r.user_id=v.id))";

const SCOPE: &str = "
 series_scope AS (
   SELECT s.id
   FROM series s LEFT JOIN series_metadata sm ON sm.series_id=s.id CROSS JOIN viewer v
   WHERE
      (v.admin OR v.all_libraries OR EXISTS (
       SELECT 1 FROM user_library_access a WHERE a.user_id=v.id AND a.library_id=s.library_id))
   AND (
      NOT (v.age IS NOT NULL AND v.allow_only=1 OR EXISTS (
          SELECT 1 FROM user_label_restriction u WHERE u.user_id=v.id AND u.allow=1))
      OR (v.age IS NOT NULL AND v.allow_only=1 AND sm.age_rating IS NOT NULL AND sm.age_rating<=v.age)
      OR EXISTS (SELECT 1 FROM user_label_restriction u JOIN series_sharing_label sl
          ON lower(trim(sl.label))=lower(trim(u.label))
          WHERE u.user_id=v.id AND u.allow=1 AND sl.series_id=s.id)
   )
   AND NOT (v.age IS NOT NULL AND v.allow_only=0 AND coalesce(sm.age_rating>=v.age,0))
   AND NOT EXISTS (SELECT 1 FROM user_label_restriction u JOIN series_sharing_label sl
       ON lower(trim(sl.label))=lower(trim(u.label))
       WHERE u.user_id=v.id AND u.allow=0 AND sl.series_id=s.id)
 )";

pub(crate) fn scoped<'a>(user: &'a AuthUser) -> QueryBuilder<'a, Sqlite> {
    let mut q =
        QueryBuilder::new("WITH viewer(id,admin,all_libraries,age,allow_only) AS (VALUES (");
    q.push_bind(&user.id)
        .push(",")
        .push_bind(user.is_admin())
        .push(",")
        .push_bind(user.shared_all_libraries)
        .push(",")
        .push_bind(user.age_restriction)
        .push(",")
        .push_bind(user.age_restriction_allow_only.unwrap_or(false))
        .push(")),")
        .push(SCOPE);
    q
}

pub(crate) const SHOW_HIDDEN_PREFERENCE: &str = "showHiddenInCompatibleClients";

/// Keep discovery filters separate from authorization, so an existing direct link works.
pub(crate) fn discovery_scope(user: &AuthUser) -> QueryBuilder<'_, Sqlite> {
    hidden_scope(user, true)
}

pub(super) fn hidden_scope(
    user: &AuthUser,
    respect_client_preference: bool,
) -> QueryBuilder<'_, Sqlite> {
    let mut q = scoped(user);
    q.push(", hide_for AS (SELECT v.id FROM viewer v");
    if respect_client_preference {
        q.push(
            " WHERE NOT EXISTS (
               SELECT 1 FROM user_pref p WHERE p.user_id=v.id AND p.key=",
        )
        .push_bind(SHOW_HIDDEN_PREFERENCE)
        .push(" AND p.value='true')");
    }
    q.push(
        "), hidden_series AS (
           SELECT s.series_id FROM user_series_state s JOIN hide_for h ON h.id=s.user_id
           WHERE s.hidden=1
         ), hidden_books AS (
           SELECT b.book_id FROM user_book_state b JOIN hide_for h ON h.id=b.user_id
           WHERE b.hidden=1
         )",
    );
    q
}

pub(crate) fn on_deck_candidates(
    q: &mut QueryBuilder<'_, Sqlite>,
    libraries: Option<&[&str]>,
    hide_books: bool,
    credits_as_read: bool,
) {
    // Aggregate the current user's progress before choosing the first
    // unread book in each eligible series.
    q.push(
        ", deck_progress AS MATERIALIZED (
                SELECT x.series_id,count(*) AS completed_count,max(r.read_at) AS read_at
                FROM read_progress r JOIN book x ON x.id=r.book_id",
    );
    let finished = if credits_as_read {
        q.push(" LEFT JOIN media xd ON xd.book_id=x.id");
        format!("r.completed OR coalesce({},0)", left_at_credits("r", "xd"))
    } else {
        "r.completed".to_owned()
    };
    q.push(
        " WHERE r.user_id=(SELECT id FROM viewer)
                  AND x.series_id IN (SELECT id FROM series_scope)
                GROUP BY x.series_id HAVING min(",
    )
    .push(finished)
    .push(
        ")=1
            ), deck_candidates AS MATERIALIZED (
                SELECT ds.id AS series_id, progress.read_at, (
                    SELECT x.id FROM book x JOIN book_metadata xm ON xm.book_id=x.id
                    WHERE x.series_id=ds.id
                      AND NOT EXISTS(SELECT 1 FROM read_progress r
                        WHERE r.book_id=x.id AND r.user_id=(SELECT id FROM viewer))",
    );
    if hide_books {
        q.push(" AND x.id NOT IN (SELECT book_id FROM hidden_books)");
    }
    q.push(
        " ORDER BY xm.number_sort,x.id LIMIT 1
                ) AS book_id
                FROM deck_progress progress JOIN series ds ON ds.id=progress.series_id
                JOIN series_metadata dm ON dm.series_id=ds.id
                WHERE progress.completed_count<>ds.book_count",
    );
    if let Some(libraries) = libraries {
        q.push(" AND ds.library_id IN (SELECT value FROM json_each(")
            .push_bind(json!(libraries).to_string())
            .push("))");
    }
    q.push(")");
}

pub(crate) async fn require(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
    id: &str,
) -> Result<(), ApiError> {
    let mut q = scoped(user);
    match kind {
        Kind::Series => {
            q.push(" SELECT EXISTS(SELECT 1 FROM series_scope v WHERE v.id=s.id) FROM series s WHERE s.id=")
        }
        Kind::Book => q
            .push(" SELECT EXISTS(SELECT 1 FROM series_scope s WHERE s.id=b.series_id) AND ")
            .push(BOOK_LIBRARY_ACCESS)
            .push(" FROM book b CROSS JOIN viewer v WHERE b.id="),
    }
    .push_bind(id);
    match q
        .build_query_scalar::<bool>()
        .fetch_optional(&state.pools.reader)
        .await
        .map_err(db_error)?
    {
        Some(true) => Ok(()),
        Some(false) => Err(forbidden()),
        None => Err(missing()),
    }
}

pub(crate) async fn has_content_restrictions(
    state: &AppState,
    user: &AuthUser,
) -> Result<bool, ApiError> {
    if user.age_restriction.is_some() {
        return Ok(true);
    }
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM user_label_restriction WHERE user_id=?)")
        .bind(&user.id)
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)
}

pub(super) async fn check_listing_parent(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
    id: &str,
) -> Result<(), ApiError> {
    match require(state, user, kind, id).await {
        Err(ApiError(AppError::NotFound(_))) if user.is_admin() || user.shared_all_libraries => {
            // Upstream permits an empty result when no restriction requires a
            // lookup. A series lookup with content rules reads metadata directly.
            match (has_content_restrictions(state, user).await?, kind) {
                (false, _) => Ok(()),
                (true, Kind::Book) => Err(missing()),
                (true, Kind::Series) => {
                    Err(AppError::Internal("missing series metadata".into()).into())
                }
            }
        }
        outcome => outcome,
    }
}

pub(crate) async fn libraries(state: &AppState, user: &AuthUser) -> Result<Vec<Value>, ApiError> {
    library_rows(&state.pools.reader, user, None).await
}

pub(crate) async fn library(
    state: &AppState,
    user: &AuthUser,
    id: &str,
) -> Result<Value, ApiError> {
    if let Some(library) = library_rows(&state.pools.reader, user, Some(id))
        .await?
        .pop()
    {
        return Ok(library);
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library WHERE id=?)")
        .bind(id)
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Err(if exists { forbidden() } else { missing() })
}

pub(super) async fn library_rows<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    user: &AuthUser,
    id: Option<&str>,
) -> Result<Vec<Value>, ApiError> {
    let mut q = scoped(user);
    q.push(" SELECT json_object(
       'id',l.id,'name',l.name,'root',CASE WHEN v.admin THEN coalesce(nullif(rtrim(l.root,'/'),''),'/') ELSE '' END,
       'importComicInfoBook',json(CASE WHEN l.import_comicinfo_book THEN 'true' ELSE 'false' END),
       'importComicInfoSeries',json(CASE WHEN l.import_comicinfo_series THEN 'true' ELSE 'false' END),
       'importComicInfoCollection',json(CASE WHEN l.import_comicinfo_collection THEN 'true' ELSE 'false' END),
       'importComicInfoReadList',json(CASE WHEN l.import_comicinfo_readlist THEN 'true' ELSE 'false' END),
       'importComicInfoSeriesAppendVolume',json(CASE WHEN l.import_comicinfo_series_append_volume THEN 'true' ELSE 'false' END),
       'importEpubBook',json(CASE WHEN l.import_epub_book THEN 'true' ELSE 'false' END),
       'importEpubSeries',json(CASE WHEN l.import_epub_series THEN 'true' ELSE 'false' END),
       'importMylarSeries',json(CASE WHEN l.import_mylar_series THEN 'true' ELSE 'false' END),
       'importLocalArtwork',json(CASE WHEN l.import_local_artwork THEN 'true' ELSE 'false' END),
       'importBarcodeIsbn',json(CASE WHEN l.import_barcode_isbn THEN 'true' ELSE 'false' END),
       'scanForceModifiedTime',json(CASE WHEN l.scan_force_modified_time THEN 'true' ELSE 'false' END),
       'scanOnStartup',json(CASE WHEN l.scan_on_startup THEN 'true' ELSE 'false' END),
       'scanCbx',json(CASE WHEN l.scan_cbx THEN 'true' ELSE 'false' END),
       'scanPdf',json(CASE WHEN l.scan_pdf THEN 'true' ELSE 'false' END),
       'scanEpub',json(CASE WHEN l.scan_epub THEN 'true' ELSE 'false' END),
       'repairExtensions',json(CASE WHEN l.repair_extensions THEN 'true' ELSE 'false' END),
       'convertToCbz',json(CASE WHEN l.convert_to_cbz THEN 'true' ELSE 'false' END),
       'emptyTrashAfterScan',json(CASE WHEN l.empty_trash_after_scan THEN 'true' ELSE 'false' END),
       'hashFiles',json(CASE WHEN l.hash_files THEN 'true' ELSE 'false' END),
       'hashPages',json(CASE WHEN l.hash_pages THEN 'true' ELSE 'false' END),
       'hashKoreader',json(CASE WHEN l.hash_koreader THEN 'true' ELSE 'false' END),
       'analyzeDimensions',json(CASE WHEN l.analyze_dimensions THEN 'true' ELSE 'false' END),
       'scanInterval',l.scan_interval,'seriesCover',l.series_cover,'oneshotsDirectory',l.oneshots_directory,
       'scanDirectoryExclusions',json((SELECT json_group_array(pattern) FROM (
             SELECT pattern FROM library_exclusion WHERE library_id=l.id ORDER BY pattern))),
       'unavailable',json(CASE WHEN l.unavailable_at IS NULL THEN 'false' ELSE 'true' END))
       FROM library l CROSS JOIN viewer v
       WHERE (v.admin OR v.all_libraries OR EXISTS (SELECT 1 FROM user_library_access a WHERE a.user_id=v.id AND a.library_id=l.id))");
    if let Some(id) = id {
        q.push(" AND l.id=").push_bind(id);
    }
    q.push(" ORDER BY lower(l.name),l.id");
    decode(
        q.build_query_scalar::<String>()
            .fetch_all(db)
            .await
            .map_err(db_error)?,
    )
}

pub(crate) struct Page {
    pub rows: Vec<Value>,
    pub total: i64,
    pub number: i64,
    pub size: i64,
    pub sorted: bool,
}

impl Page {
    pub fn has_next(&self) -> bool {
        (self.number + 1) * self.size < self.total
    }
    pub fn json(self) -> Value {
        let pages = (self.total + self.size - 1) / self.size;
        let sort = json!({"sorted":self.sorted,"unsorted":!self.sorted,"empty":!self.sorted});
        json!({
            "pageable": {"pageNumber":self.number,"pageSize":self.size,"offset":self.number*self.size,"sort":sort,"paged":true,"unpaged":false},
            "last": !self.has_next(), "first": self.number==0, "totalPages":pages,
            "totalElements":self.total, "size":self.size, "number":self.number, "sort":sort,
            "numberOfElements":self.rows.len(), "empty":self.rows.is_empty(), "content":self.rows,
        })
    }
}

pub(crate) async fn list(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
    filter: Match<'_>,
    params: &List,
    search: &Search,
) -> Result<Page, ApiError> {
    let short = match kind {
        Kind::Book => "b",
        Kind::Series => "s",
    };
    let sort = params
        .sort
        .as_deref()
        .or_else(|| {
            search
                .full_text_search
                .as_ref()
                .is_some_and(|term| !term.trim().is_empty())
                .then_some("relevance,asc")
        })
        .map(|sort| sort.split_once(',').unwrap_or((sort, "asc")))
        .filter(|(key, _)| kind != Kind::Series || *key != "metadata.title");
    let mut q = if params.room_series {
        super::series_facets::room_scope(user)
    } else {
        discovery_scope(user)
    };
    if matches!(filter, Match::Duplicates) {
        q.push(
            ", duplicate_hashes AS (SELECT b.file_hash FROM book b CROSS JOIN viewer v
               WHERE b.file_hash<>'' AND b.series_id IN (SELECT id FROM series_scope)
               AND b.series_id NOT IN (SELECT series_id FROM hidden_series)
               AND b.id NOT IN (SELECT book_id FROM hidden_books) AND ",
        )
        .push(BOOK_LIBRARY_ACCESS)
        .push(" GROUP BY b.file_hash,b.file_size HAVING count(*)>1)");
    }
    if params.wall_feed == Some(WallFeed::OnDeck) {
        wall_deck(&mut q, params);
    } else if let Match::OnDeck(libraries) = filter {
        on_deck_candidates(&mut q, libraries, true, params.credits_as_read);
    }
    q.push(", matched AS MATERIALIZED (SELECT ")
        .push(short)
        .push(".id FROM ");
    match kind {
        Kind::Book => {
            q.push(
                "book b JOIN series s ON s.id=b.series_id
             LEFT JOIN book_metadata bm ON bm.book_id=b.id LEFT JOIN media m ON m.book_id=b.id
             LEFT JOIN read_progress rp ON rp.book_id=b.id AND rp.user_id=(SELECT id FROM viewer)
             LEFT JOIN series_metadata sm ON sm.series_id=s.id",
            );
        }
        Kind::Series => {
            q.push("series s LEFT JOIN series_metadata sm ON sm.series_id=s.id");
            super::series_facets::join_aggregation(&mut q, params.room_series)
        }
    };
    if let Match::ReadList(id) = filter {
        q.push(" JOIN readlist_book member ON member.book_id=b.id AND member.readlist_id=")
            .push_bind(id);
    }
    if let Match::Collection(id) = filter {
        q.push(" JOIN collection_series member ON member.series_id=s.id AND member.collection_id=")
            .push_bind(id);
    }
    if matches!(filter, Match::OnDeck(_)) {
        q.push(" JOIN deck_candidates deck ON deck.book_id=b.id");
    }
    q.push(" WHERE s.id IN(SELECT id FROM series_scope)");
    if kind == Kind::Book {
        q.push(" AND EXISTS (SELECT 1 FROM viewer v WHERE ")
            .push(BOOK_LIBRARY_ACCESS)
            .push(")");
    }
    if !params.preserve_tracking_members && !matches!(filter, Match::Id(_)) {
        q.push(" AND s.id NOT IN (SELECT series_id FROM hidden_series)");
        if kind == Kind::Book {
            q.push(" AND b.id NOT IN (SELECT book_id FROM hidden_books)");
        }
    }
    match filter {
        Match::Id(id) => {
            q.push(" AND ").push(short).push(".id=").push_bind(id);
        }
        Match::Series(id) => {
            q.push(" AND s.id=").push_bind(id);
        }
        Match::Library(id) => {
            q.push(" AND ")
                .push(short)
                .push(".library_id=")
                .push_bind(id);
        }
        Match::Updated => {
            q.push(" AND s.created_at <> s.updated_at");
        }
        Match::InProgress => {
            q.push(" AND rp.completed=0 AND m.status='READY' AND b.deleted_at IS NULL");
        }
        Match::OnDeck(_) => {
            q.push(" AND m.book_id IS NOT NULL");
        }
        Match::Duplicates => {
            q.push(" AND b.file_hash IN (SELECT file_hash FROM duplicate_hashes)");
        }
        _ => {}
    }
    params.series_filters.apply(&mut q);
    params.book_filters.apply(&mut q);
    if let Some(deleted) = params.deleted {
        q.push(" AND ").push(short).push(if deleted {
            ".deleted_at IS NOT NULL"
        } else {
            ".deleted_at IS NULL"
        });
    }
    if let Some(status) = &params.media_status
        && kind == Kind::Book
    {
        q.push(" AND m.status=").push_bind(status);
    }
    if let Some(pub_name) = &params.publisher {
        q.push(" AND lower(sm.publisher)=lower(")
            .push_bind(pub_name)
            .push(")");
    }
    apply_library_filter(&mut q, params, short);
    apply_wall_feed(&mut q, kind, params.wall_feed);
    if kind == Kind::Book && params.hide_read_except_favorites {
        apply_hide_read_except_favorites(&mut q);
    }
    if kind == Kind::Book && params.credits_as_read {
        q.push(" AND NOT coalesce(")
            .push(left_at_credits("rp", "m"))
            .push(",0)");
    }
    for publisher in &params.opds_publishers {
        q.push(" AND sm.publisher=").push_bind(publisher);
    }
    for word in &params.opds_title_words {
        q.push(" AND ");
        push_contains(&mut q, title_column(kind), word);
    }
    apply_search(
        &mut q,
        kind,
        search,
        params.search.as_deref(),
        params.room_series.then(|| user.is_admin()),
    )?;
    let default_order = match filter {
        Match::ReadList(_) | Match::Collection(_) => "member.position",
        Match::InProgress => "rp.read_at DESC",
        Match::OnDeck(_) => "deck.read_at DESC",
        _ if kind == Kind::Book => "coalesce(bm.number_sort,b.number)",
        _ => "lower(coalesce(sm.title_sort,s.name))",
    };
    q.push(" ORDER BY ");
    if let Some(feed) = params.wall_feed {
        q.push(wall_order(kind, feed)).push(" DESC,");
    } else if let Some(orders) = &params.book_order {
        for order in orders {
            order.apply(&mut q, search.full_text_search.as_deref());
        }
    } else if let Some(orders) = &params.series_order {
        for order in orders {
            order.apply(&mut q, default_order);
        }
    } else {
        // Searching without another order: the work itself comes before works that mention it.
        if matches!(sort, None | Some(("relevance", _)))
            && let Some(text) = search
                .full_text_search
                .as_deref()
                .or(params.search.as_deref())
            && !text.trim().is_empty()
        {
            let target = match kind {
                Kind::Book => ("book", "b.id"),
                Kind::Series => ("series", "s.id"),
            };
            push_exact_first(&mut q, title_column(kind), target, text);
        }
        if let Some(("collection.number", direction)) = sort
            && kind == Kind::Series
        {
            if matches!(filter, Match::Collection(_)) {
                q.push("member.position");
            } else {
                let collection = search
                    .condition
                    .as_ref()
                    .and_then(collection_id)
                    .ok_or_else(|| bad_request("collection sort requires a collection filter"))?;
                q.push(
                    "(SELECT position FROM collection_series WHERE series_id=s.id AND collection_id=",
                )
                .push_bind(collection)
                .push(")");
            }
            if direction.eq_ignore_ascii_case("desc") {
                q.push(" DESC");
            }
        } else if let Some((key, direction)) = sort {
            let column = match (kind, key) {
                (Kind::Book, "name") => "b.name COLLATE KOMGA_SORT",
                (Kind::Book, "fileSize") => "b.file_size",
                (Kind::Book, "media.pagesCount") => "m.page_count",
                (Kind::Book, "metadata.title") => "lower(coalesce(bm.title,b.name))",
                (Kind::Book, "metadata.numberSort") => "coalesce(bm.number_sort,b.number)",
                (Kind::Book, "metadata.releaseDate") => "bm.release_date",
                (Kind::Book, "readProgress.readDate") => "rp.read_at",
                (Kind::Book, "readList.number") if matches!(filter, Match::ReadList(_)) => {
                    "member.position"
                }
                (Kind::Series, "metadata.titleSort") => {
                    "coalesce(sm.title_sort,s.name) COLLATE KOMGA_SORT"
                }
                (_, "createdDate" | "created") => {
                    if kind == Kind::Book {
                        "b.created_at"
                    } else {
                        "s.created_at"
                    }
                }
                (_, "lastModifiedDate" | "lastModified") => {
                    if kind == Kind::Book {
                        "b.updated_at"
                    } else {
                        "s.updated_at"
                    }
                }
                (Kind::Series, "booksCount") => "s.book_count",
                (Kind::Series, "name") if params.room_series => "s.name COLLATE KOMGA_SORT",
                (Kind::Series, "booksMetadata.releaseDate") if params.room_series => {
                    super::series_facets::RELEASE_DATE
                }
                (Kind::Series, "random") => "random()",
                (_, "relevance") => default_order,
                _ => return Err(bad_request("unsupported sort")),
            };
            q.push(column);
            if direction.eq_ignore_ascii_case("desc") {
                q.push(" DESC");
            }
        } else {
            q.push(default_order);
        }
        q.push(",");
    }
    q.push(short).push(
        ".id), selected AS MATERIALIZED (SELECT id,row_number() OVER () AS ordinal FROM matched",
    );
    let page_size = i64::from(params.size.unwrap_or(20).clamp(1, 2000));
    let number = if params.unpaged {
        0
    } else {
        i64::from(params.page)
    };
    if !params.unpaged && !matches!(filter, Match::Id(_)) {
        q.push(" LIMIT ")
            .push_bind(page_size)
            .push(" OFFSET ")
            .push_bind(number * page_size);
    }
    q.push(
        ") SELECT (SELECT count(*) FROM matched), (SELECT json_group_array(json(item)) FROM (
      SELECT ",
    );
    if (kind == Kind::Book && params.opds) || params.room_series {
        q.push("json_set(");
    }
    q.push(match kind {
        Kind::Book => include_str!("book.sql"),
        Kind::Series => include_str!("series.sql"),
    });
    if kind == Kind::Book && params.opds {
        q.push(", '$.opdsPath', b.path, '$.opdsPageType',
           (SELECT CASE
              WHEN count(*)=0 THEN NULL
              WHEN count(DISTINCT media_type)=1 AND min(media_type) IN ('image/jpeg','image/png','image/gif') THEN min(media_type)
              ELSE 'convert'
            END FROM book_page WHERE book_id=b.id))");
    }
    if params.room_series {
        q.push(", '$.booksMetadata.releaseDate',")
            .push(super::series_facets::RELEASE_DATE)
            .push(")");
    }
    q.push(" AS item FROM selected p ");
    match kind {
        Kind::Book => {
            q.push("JOIN book b ON b.id=p.id JOIN series s ON s.id=b.series_id
          LEFT JOIN series_metadata sm ON sm.series_id=s.id LEFT JOIN book_metadata bm ON bm.book_id=b.id
          LEFT JOIN media m ON m.book_id=b.id
          LEFT JOIN read_progress rp ON rp.book_id=b.id AND rp.user_id=(SELECT id FROM viewer)");
        }
        Kind::Series => {
            q.push("JOIN series s ON s.id=p.id LEFT JOIN series_metadata sm ON sm.series_id=s.id");
            super::series_facets::join_aggregation(&mut q, params.room_series);
        }
    }
    q.push(" ORDER BY p.ordinal))");
    let (total, rows): (i64, String) = q
        .build_query_as()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    let mut rows: Vec<Value> = serde_json::from_str(&rows).map_err(super::json_error)?;
    if kind == Kind::Book && !user.is_admin() {
        for book in &mut rows {
            if let Some(Value::String(path)) = book.get_mut("url") {
                // Komga exposes the archive filename, including its extension.
                *path = path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
            }
        }
    }
    if params.room_series && !user.is_admin() {
        for series in &mut rows {
            series["metadata"]["sharingLabels"] = json!([]);
        }
    }
    let size = if params.unpaged {
        total.max(20)
    } else {
        page_size
    };
    Ok(Page {
        rows,
        total,
        number,
        size,
        sorted: params.wall_feed.is_some()
            || params
                .book_order
                .as_ref()
                .map(|order| !order.is_empty())
                .or_else(|| params.series_order.as_ref().map(|order| !order.is_empty()))
                .unwrap_or(sort.is_some()),
    })
}

pub(super) fn wall_deck(q: &mut QueryBuilder<'_, Sqlite>, params: &List) {
    let libraries: Option<Vec<_>> = params
        .library_id
        .as_deref()
        .map(|ids| ids.split(',').collect());
    on_deck_candidates(q, libraries.as_deref(), true, params.credits_as_read);
}

pub(crate) fn wall_order(kind: Kind, feed: WallFeed) -> &'static str {
    match (kind, feed) {
        (Kind::Book, WallFeed::OnDeck) => {
            "(SELECT read_at FROM deck_candidates WHERE book_id=b.id)"
        }
        (Kind::Series, WallFeed::OnDeck) => {
            "(SELECT read_at FROM deck_candidates WHERE series_id=s.id)"
        }
        (Kind::Book, WallFeed::New) => "b.created_at",
        (Kind::Series, WallFeed::New) => "s.created_at",
        (Kind::Book, WallFeed::Updated) => "b.updated_at",
        (Kind::Series, WallFeed::Updated) => "s.updated_at",
        (Kind::Book, WallFeed::Read) => "rp.read_at",
        (Kind::Series, WallFeed::Read) => SERIES_LAST_READ,
    }
}

pub(crate) fn apply_wall_feed(
    q: &mut QueryBuilder<'_, Sqlite>,
    kind: Kind,
    feed: Option<WallFeed>,
) {
    match (kind, feed) {
        (Kind::Book, Some(WallFeed::OnDeck)) => {
            q.push(" AND m.book_id IS NOT NULL AND b.id IN (SELECT book_id FROM deck_candidates)");
        }
        (Kind::Series, Some(WallFeed::OnDeck)) => {
            q.push(" AND s.id IN (
                SELECT d.series_id FROM deck_candidates d JOIN media m ON m.book_id=d.book_id
                JOIN book n ON n.id=d.book_id CROSS JOIN viewer v WHERE n.deleted_at IS NULL
                  AND (v.admin OR v.all_libraries OR EXISTS (
                    SELECT 1 FROM user_library_access a WHERE a.user_id=v.id AND a.library_id=n.library_id)))");
        }
        (Kind::Book, Some(WallFeed::New)) => {
            q.push(" AND rp.book_id IS NULL");
            apply_recent(q, "b.created_at");
        }
        (Kind::Series, Some(WallFeed::New)) => {
            q.push(" AND s.book_count>0 AND ")
                .push(SERIES_READ_STATUS)
                .push("='UNREAD'");
            apply_recent(q, "s.created_at");
        }
        (Kind::Book, Some(WallFeed::Read)) => {
            q.push(" AND rp.completed=1");
        }
        (Kind::Series, Some(WallFeed::Read)) => {
            q.push(" AND ").push(SERIES_LAST_READ).push(" IS NOT NULL");
        }
        (_, Some(WallFeed::Updated)) => {
            apply_recent(q, wall_order(kind, WallFeed::Updated));
        }
        (_, None) => {}
    }
}

fn apply_recent(q: &mut QueryBuilder<'_, Sqlite>, column: &'static str) {
    q.push(" AND julianday(")
        .push(column)
        .push(")>julianday('now','-7 days') AND julianday(")
        .push(column)
        .push(")<=julianday('now')");
}

pub(crate) fn apply_hide_read_except_favorites(q: &mut QueryBuilder<'_, Sqlite>) {
    q.push(
        " AND (coalesce(rp.completed,0)=0 OR EXISTS (
        SELECT 1 FROM user_book_state f
        WHERE f.book_id=b.id AND f.user_id=(SELECT id FROM viewer) AND f.favorite=1))",
    );
}

pub(super) fn apply_library_filter(q: &mut QueryBuilder<'_, Sqlite>, params: &List, alias: &str) {
    if let Some(library) = &params.library_id {
        q.push(" AND ")
            .push(alias)
            .push(".library_id IN(SELECT value FROM json_each(")
            .push_bind(
                serde_json::to_string(&library.split(',').collect::<Vec<_>>()).expect("strings"),
            )
            .push("))");
    }
}

pub(super) async fn alphabetical_groups(
    state: &AppState,
    user: &AuthUser,
    params: &List,
    search: &Search,
) -> Result<Vec<Value>, ApiError> {
    let mut q = discovery_scope(user);
    q.push(
        " SELECT json_object('group', lower(substr(sm.title_sort,1,1)), 'count', count(*))
          FROM series s JOIN series_metadata sm ON sm.series_id=s.id
          LEFT JOIN series_book_metadata_aggregation agg ON agg.series_id=s.id
          WHERE s.id IN (SELECT id FROM series_scope)
          AND s.id NOT IN (SELECT series_id FROM hidden_series)",
    );
    params.series_filters.apply(&mut q);
    if let Some(deleted) = params.deleted {
        q.push(if deleted {
            " AND s.deleted_at IS NOT NULL"
        } else {
            " AND s.deleted_at IS NULL"
        });
    }
    apply_search(&mut q, Kind::Series, search, None, None)?;
    q.push(
        " GROUP BY lower(substr(sm.title_sort,1,1))
             ORDER BY lower(substr(sm.title_sort,1,1))",
    );
    decode(
        q.build_query_scalar::<String>()
            .fetch_all(&state.pools.reader)
            .await
            .map_err(db_error)?,
    )
}

pub(super) fn apply_search<'a>(
    q: &mut QueryBuilder<'a, Sqlite>,
    kind: Kind,
    search: &'a Search,
    fallback: Option<&str>,
    room_admin: Option<bool>,
) -> Result<(), ApiError> {
    if let Some(term) = search.full_text_search.as_deref() {
        super::search_syntax::apply(q, kind, term, room_admin)?;
    } else if let Some(term) = fallback {
        for word in term.split_whitespace().take(32) {
            let mut characters = word.chars();
            let mut literal = String::with_capacity(word.len());
            while let Some(character) = characters.next() {
                literal.push(if character == '\\' {
                    characters.next().unwrap_or(character)
                } else {
                    character
                });
            }
            q.push(" AND ");
            push_contains(q, title_column(kind), &literal);
        }
    }
    if let Some(condition) = &search.condition {
        q.push(" AND ");
        expression(q, kind, condition, 0, &mut 128, room_admin)?;
    }
    Ok(())
}

fn collection_id(condition: &Value) -> Option<&str> {
    if let Some(collection) = condition.get("collectionId") {
        return (collection["operator"] == "is")
            .then(|| collection["value"].as_str())
            .flatten();
    }
    condition["allOf"]
        .as_array()?
        .iter()
        .find_map(collection_id)
}

// jOOQ omits empty groups, including empty groups nested under OR.
fn has_predicate(condition: &Value) -> bool {
    if let Some(object) = condition.as_object()
        && object.len() == 1
        && let Some(children) = object
            .get("allOf")
            .or_else(|| object.get("anyOf"))
            .and_then(Value::as_array)
    {
        return children.iter().any(has_predicate);
    }
    true
}

fn expression<'a>(
    q: &mut QueryBuilder<'a, Sqlite>,
    kind: Kind,
    condition: &'a Value,
    depth: usize,
    remaining: &mut usize,
    room_admin: Option<bool>,
) -> Result<(), ApiError> {
    if depth > 12 || *remaining == 0 {
        return Err(bad_request("search condition is too large"));
    }
    *remaining -= 1;
    let condition = condition
        .as_object()
        .filter(|o| o.len() == 1)
        .ok_or_else(|| bad_request("expected one search condition"))?;
    let (field, data) = condition.iter().next().expect("one condition");
    if field == "allOf" || field == "anyOf" {
        let children = data
            .as_array()
            .ok_or_else(|| bad_request("expected conditions array"))?;
        let mut predicates = children
            .iter()
            .filter(|child| has_predicate(child))
            .peekable();
        if predicates.peek().is_none() {
            q.push("1");
            return Ok(());
        }
        q.push("(");
        for (i, child) in predicates.enumerate() {
            if i > 0 {
                q.push(if field == "allOf" { " AND " } else { " OR " });
            }
            expression(q, kind, child, depth + 1, remaining, room_admin)?;
        }
        q.push(")");
        return Ok(());
    }
    let operator = data
        .get("operator")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request("missing operator"))?;
    if let Some(is_admin) = room_admin
        && super::series_facets::apply_condition(q, field, operator, data.get("value"), is_admin)?
    {
        return Ok(());
    }
    let value = data.get("value");
    let alias = if kind == Kind::Book { "b" } else { "s" };
    if field == "releaseDate" {
        q.push(if kind == Kind::Book {
            "bm.release_date"
        } else if room_admin.is_some() {
            super::series_facets::RELEASE_DATE
        } else {
            "agg.release_date"
        });
        match operator {
            "after" | "before" => {
                let date = data
                    .get("dateTime")
                    .and_then(Value::as_str)
                    .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok())
                    .ok_or_else(|| bad_request("invalid release date"))?;
                q.push(if operator == "after" { ">" } else { "<" })
                    .push_bind(date.to_utc().date_naive().to_string());
            }
            "isNull" => {
                q.push(" IS NULL");
            }
            "isNotNull" => {
                q.push(" IS NOT NULL");
            }
            _ => return Err(bad_request("unsupported release date operator")),
        }
        return Ok(());
    }
    if kind == Kind::Series && field == "titleSort" {
        let prefix = value
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request("expected title sort value"))?;
        match operator {
            "beginsWith" | "doesNotBeginWith" => {
                q.push("substr(sm.title_sort,1,")
                    .push_bind(prefix.chars().count() as i64)
                    .push(")");
            }
            "is" | "isNot" => {
                q.push("sm.title_sort");
            }
            _ => return Err(bad_request("unsupported title sort operator")),
        }
        q.push(" COLLATE KOMGA_MATCH")
            .push(if matches!(operator, "isNot" | "doesNotBeginWith") {
                "<>"
            } else {
                "="
            })
            .push_bind(prefix);
        return Ok(());
    }
    let comparison = match operator {
        "is" => "=",
        "isNot" => "<>",
        "isTrue" => " IS NOT NULL",
        "isFalse" => " IS NULL",
        _ => return Err(bad_request("unsupported search operator")),
    };
    if field == "deleted" || field == "oneShot" {
        if !matches!(operator, "isTrue" | "isFalse") {
            return Err(bad_request("invalid Boolean search"));
        }
        if field == "deleted" {
            q.push(alias).push(".deleted_at").push(comparison);
        } else {
            q.push(alias)
                .push(".oneshot=")
                .push_bind(operator == "isTrue");
        }
        return Ok(());
    }
    if !matches!(operator, "is" | "isNot") {
        return Err(bad_request("expected is or isNot"));
    }
    if field == "author" {
        let author = value
            .and_then(Value::as_object)
            .ok_or_else(|| bad_request("invalid author search"))?;
        if operator == "isNot" {
            q.push("NOT ");
        }
        q.push("EXISTS(SELECT 1 FROM book_author a ");
        if kind == Kind::Series {
            q.push(
                "JOIN book sb ON sb.id=a.book_id WHERE sb.series_id=s.id AND sb.deleted_at IS NULL",
            );
            if room_admin.is_some() {
                q.push(" AND sb.id NOT IN (SELECT id FROM rr_excluded_books)");
            }
        } else {
            q.push("WHERE a.book_id=b.id");
        }
        for (attribute, column) in [("name", "a.name"), ("role", "a.role")] {
            if let Some(value) = author.get(attribute).and_then(Value::as_str) {
                q.push(" AND lower(")
                    .push(column)
                    .push(")=lower(")
                    .push_bind(value)
                    .push(")");
            }
        }
        q.push(")");
        return Ok(());
    }
    let value = value
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request("expected string search value"))?;
    if kind == Kind::Series && field == "tag" {
        if operator == "isNot" {
            q.push("NOT ");
        }
        q.push("(EXISTS(SELECT 1 FROM series_tag t WHERE t.series_id=s.id AND t.tag=")
            .push_bind(value);
        if room_admin.is_some() {
            q.push(") OR EXISTS(SELECT 1 FROM json_each(agg.tags_json) t WHERE t.value=");
        } else {
            q.push(") OR EXISTS(SELECT 1 FROM series_book_metadata_aggregation a, json_each(a.tags_json) t
                WHERE a.series_id=s.id AND t.value=");
        }
        q.push_bind(value).push(
            ") OR EXISTS(SELECT 1 FROM book b JOIN book_tag t ON t.book_id=b.id
                WHERE b.series_id=s.id AND b.deleted_at IS NULL",
        );
        if room_admin.is_some() {
            q.push(" AND b.id NOT IN (SELECT id FROM rr_excluded_books)");
        }
        q.push(" AND t.tag=").push_bind(value).push("))");
        return Ok(());
    }
    let subquery = match (kind, field.as_str()) {
        (Kind::Book, "tag") => "SELECT 1 FROM book_tag e WHERE e.book_id=b.id AND e.tag=",
        (Kind::Series, "genre") => {
            "SELECT 1 FROM series_genre e WHERE e.series_id=s.id AND e.genre="
        }
        (Kind::Series, "sharingLabel") => {
            "SELECT 1 FROM series_sharing_label e WHERE e.series_id=s.id AND e.label="
        }
        (Kind::Series, "collectionId") => {
            "SELECT 1 FROM collection_series e WHERE e.series_id=s.id AND e.collection_id="
        }
        (Kind::Book, "readListId") => {
            "SELECT 1 FROM readlist_book e WHERE e.book_id=b.id AND e.readlist_id="
        }
        _ => "",
    };
    if !subquery.is_empty() {
        if operator == "isNot" {
            q.push("NOT ");
        }
        q.push("EXISTS(").push(subquery).push_bind(value).push(")");
        return Ok(());
    }
    if kind == Kind::Series && field == "mediaStatus" && room_admin.is_some() {
        if operator == "isNot" {
            q.push("NOT ");
        }
        q.push(
            "EXISTS(SELECT 1 FROM book sb LEFT JOIN media smedia ON smedia.book_id=sb.id
            WHERE sb.series_id=s.id AND sb.id NOT IN (SELECT id FROM rr_excluded_books)
            AND coalesce(smedia.status,'UNKNOWN')=",
        )
        .push_bind(value)
        .push(")");
        return Ok(());
    }
    if kind == Kind::Book && field == "format" {
        q.push(
            "CASE
            WHEN m.media_type='application/zip' THEN 'CBZ'
            WHEN m.media_type='application/x-rar-compressed'
              OR m.media_type LIKE 'application/x-rar-compressed;%' THEN 'CBR'
            WHEN m.media_type='application/pdf' THEN 'PDF'
            WHEN m.media_type='application/epub+zip' THEN 'EPUB'
            WHEN coalesce(m.media_type,'')='' AND lower(substr(b.path,-4))='.zip' THEN 'CBZ'
            WHEN coalesce(m.media_type,'')='' AND lower(substr(b.path,-4))='.rar' THEN 'CBR'
            WHEN lower(substr(b.path,-4)) IN ('.cbz','.cbr','.pdf') THEN upper(substr(b.path,-3))
            WHEN lower(substr(b.path,-5))='.epub' THEN 'EPUB'
            ELSE '' END",
        )
        .push(comparison)
        .push("upper(")
        .push_bind(value)
        .push(")");
        return Ok(());
    }
    let simple = match (kind, field.as_str()) {
        (_, "libraryId") => {
            if kind == Kind::Book {
                "b.library_id"
            } else {
                "s.library_id"
            }
        }
        (Kind::Book, "seriesId") => "b.series_id",
        (Kind::Book, "mediaStatus") => "coalesce(m.status,'UNKNOWN')",
        (Kind::Series, "seriesStatus") => "coalesce(sm.status,'ONGOING')",
        (Kind::Series, "publisher") => "coalesce(sm.publisher,'')",
        (Kind::Series, "language") => "coalesce(sm.language,'')",
        (Kind::Book, "readStatus") => {
            "CASE WHEN rp.completed THEN 'READ' WHEN rp.page IS NOT NULL THEN 'IN_PROGRESS' ELSE 'UNREAD' END"
        }
        (Kind::Series, "readStatus") => SERIES_READ_STATUS,
        _ => return Err(bad_request("unsupported search condition")),
    };
    q.push(simple).push(comparison).push_bind(value);
    Ok(())
}

pub(crate) async fn detail(
    state: &AppState,
    user: &AuthUser,
    kind: Kind,
    id: &str,
) -> Result<Value, ApiError> {
    require(state, user, kind, id).await?;
    list(
        state,
        user,
        kind,
        Match::Id(id),
        &List::default(),
        &Search::default(),
    )
    .await?
    .rows
    .into_iter()
    .next()
    .ok_or_else(missing)
}

pub(crate) fn decode(rows: Vec<String>) -> Result<Vec<Value>, ApiError> {
    rows.into_iter()
        .map(|row| serde_json::from_str(&row).map_err(super::json_error))
        .collect()
}
