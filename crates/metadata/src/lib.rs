//! Book and series metadata providers and transactional patch application.

mod applier;
mod artwork;
mod comic_info;
mod epub;
mod filename_parser;
mod membership;
mod mylar;
pub use comic_info::{normalize_language_tag, valid_isbn13};
pub use filename_parser::{
    DoujinFields, EventKeyInfo, ParsedFilename, extract_doujin_fields, has_ai_marker,
    normalize_title_key, parse_event_key, parse_filename,
};
use komga_core::events::{Change, Event};
pub use membership::{group_members, refresh_group_counts};
pub use mylar::{MylarPatch, read_mylar_series};

use applier::{
    BookAggregation, SeriesPatch, apply_book, apply_book_aggregation, apply_series,
    cache_book_patch, read_cache,
};
pub use applier::{ensure_book, ensure_series};
pub use artwork::{Artwork, LocalArtworkProvider};
use comic_info::{
    Author, BookPatch, CachedPatch, ComicInfoProvider, MetadataProvider, NotableEntity,
};
use sqlx::SqliteConnection;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

fn book_filename_source<'a>(path: &'a str, name: &'a str) -> &'a str {
    Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or(name)
}

async fn resolve_fallback_book_authors(
    tx: &mut SqliteConnection,
    book_id: &str,
    parse_filename_enabled: bool,
) -> sqlx::Result<Vec<Author>> {
    let ext_artists: Vec<String> = sqlx::query_scalar(
        "SELECT value FROM ext_book_tag WHERE book_id = ? AND namespace = 'artist'
         ORDER BY ord, value",
    )
    .bind(book_id)
    .fetch_all(&mut *tx)
    .await?;
    if !ext_artists.is_empty() {
        return Ok(ext_artists
            .into_iter()
            .map(|name| Author {
                name,
                role: "writer".to_owned(),
            })
            .collect());
    }
    if !parse_filename_enabled {
        return Ok(Vec::new());
    }
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT path, name FROM book WHERE id = ? AND deleted_at IS NULL")
            .bind(book_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((path, name)) = row else {
        return Ok(Vec::new());
    };
    let parsed = parse_filename(book_filename_source(&path, &name));
    Ok(parsed
        .artists
        .into_iter()
        .map(|artist| Author {
            name: artist,
            role: "writer".to_owned(),
        })
        .collect())
}

async fn resolve_fallback_series_publisher(
    tx: &mut SqliteConnection,
    series_id: &str,
    parse_filename_enabled: bool,
) -> sqlx::Result<Option<String>> {
    let ext_groups: Vec<String> = sqlx::query_scalar(
        "SELECT t.value
         FROM ext_book_tag t
         JOIN book b ON b.id = t.book_id
         WHERE b.series_id = ? AND b.deleted_at IS NULL AND t.namespace = 'group'
         ORDER BY b.number, b.id, t.ord, t.value",
    )
    .bind(series_id)
    .fetch_all(&mut *tx)
    .await?;
    if !ext_groups.is_empty() {
        return Ok(most_frequent(ext_groups.iter()));
    }
    if !parse_filename_enabled {
        return Ok(None);
    }
    let books: Vec<(String, String)> = sqlx::query_as(
        "SELECT path, name FROM book WHERE series_id = ? AND deleted_at IS NULL
         ORDER BY number, id",
    )
    .bind(series_id)
    .fetch_all(&mut *tx)
    .await?;
    let groups: Vec<String> = books
        .iter()
        .flat_map(|(path, name)| parse_filename(book_filename_source(path, name)).groups)
        .collect();
    Ok(most_frequent(groups.iter()))
}

fn encode_json_list(values: &[String]) -> sqlx::Result<String> {
    serde_json::to_string(values)
        .map_err(|err| sqlx::Error::Protocol(format!("failed to encode doujin JSON list: {err}")))
}

/// Persist parsed filename doujin fields for a single book inside the caller's transaction.
pub async fn upsert_book_doujin(
    tx: &mut SqliteConnection,
    book_id: &str,
    path: &str,
    name: &str,
) -> sqlx::Result<()> {
    let fields = extract_doujin_fields(book_filename_source(path, name));
    let translators_json = encode_json_list(&fields.translators)?;
    let flags_json = encode_json_list(&fields.flags)?;
    let groups_json = encode_json_list(&fields.groups)?;
    let artists_json = encode_json_list(&fields.artists)?;
    sqlx::query(
        "INSERT INTO rr_book_doujin(
            book_id, event, event_kind, event_num, event_key, event_sort,
            parody, language, translators_json, flags_json, groups_json, artists_json,
            clean_title, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
         ON CONFLICT(book_id) DO UPDATE SET
            event = excluded.event,
            event_kind = excluded.event_kind,
            event_num = excluded.event_num,
            event_key = excluded.event_key,
            event_sort = excluded.event_sort,
            parody = excluded.parody,
            language = excluded.language,
            translators_json = excluded.translators_json,
            flags_json = excluded.flags_json,
            groups_json = excluded.groups_json,
            artists_json = excluded.artists_json,
            clean_title = excluded.clean_title,
            updated_at = excluded.updated_at",
    )
    .bind(book_id)
    .bind(&fields.event)
    .bind(&fields.event_kind)
    .bind(fields.event_num)
    .bind(&fields.event_key)
    .bind(fields.event_sort)
    .bind(&fields.parody)
    .bind(&fields.language)
    .bind(&translators_json)
    .bind(&flags_json)
    .bind(&groups_json)
    .bind(&artists_json)
    .bind(&fields.clean_title)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM rr_book_doujin_translator WHERE book_id = ?")
        .bind(book_id)
        .execute(&mut *tx)
        .await?;
    for name in &fields.translators {
        sqlx::query(
            "INSERT INTO rr_book_doujin_translator(book_id, name) VALUES (?, ?)
             ON CONFLICT(book_id, name) DO NOTHING",
        )
        .bind(book_id)
        .bind(name)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query("DELETE FROM rr_book_doujin_flag WHERE book_id = ?")
        .bind(book_id)
        .execute(&mut *tx)
        .await?;
    for flag in &fields.flags {
        sqlx::query(
            "INSERT INTO rr_book_doujin_flag(book_id, flag) VALUES (?, ?)
             ON CONFLICT(book_id, flag) DO NOTHING",
        )
        .bind(book_id)
        .bind(flag)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Look up a book's path/name and persist its parsed filename doujin fields.
pub async fn upsert_book_doujin_for_book(
    tx: &mut SqliteConnection,
    book_id: &str,
) -> sqlx::Result<()> {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT path, name FROM book WHERE id = ? AND deleted_at IS NULL")
            .bind(book_id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((path, name)) = row {
        upsert_book_doujin(tx, book_id, &path, &name).await?;
    }
    Ok(())
}

/// Fill empty unlocked author and circle fields for a single series from ext tags or filenames.
pub async fn reparse_series_filenames(
    tx: &mut SqliteConnection,
    library_id: &str,
    series_id: &str,
) -> sqlx::Result<Vec<Event>> {
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT l.parse_filename_metadata
         FROM library l
         JOIN series s ON s.library_id = l.id
         WHERE l.id = ? AND s.id = ? AND l.unavailable_at IS NULL AND s.deleted_at IS NULL",
    )
    .bind(library_id)
    .bind(series_id)
    .fetch_optional(&mut *tx)
    .await?;
    if !enabled.unwrap_or(false) {
        return Ok(Vec::new());
    }

    let books: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM book WHERE series_id = ? AND library_id = ? AND deleted_at IS NULL
         ORDER BY number, id",
    )
    .bind(series_id)
    .bind(library_id)
    .fetch_all(&mut *tx)
    .await?;

    let mut events = Vec::new();
    let mut series_dirty = false;
    for book_id in books {
        ensure_book(tx, &book_id).await?;
        upsert_book_doujin_for_book(tx, &book_id).await?;
        let (authors_lock, has_authors): (bool, bool) = sqlx::query_as(
            "SELECT m.authors_lock,
                    EXISTS(SELECT 1 FROM book_author a WHERE a.book_id = m.book_id)
             FROM book_metadata m
             WHERE m.book_id = ?",
        )
        .bind(&book_id)
        .fetch_one(&mut *tx)
        .await?;
        if authors_lock || has_authors {
            continue;
        }
        let authors = resolve_fallback_book_authors(tx, &book_id, true).await?;
        if !authors.is_empty() {
            let patch = BookPatch {
                authors,
                ..Default::default()
            };
            apply_book(tx, &book_id, &patch).await?;
            series_dirty = true;
            events.push(Event::book(
                Change::Changed,
                &book_id,
                series_id,
                library_id,
            ));
        }
    }

    ensure_series(tx, series_id).await?;
    let (publisher, publisher_lock): (String, bool) =
        sqlx::query_as("SELECT publisher, publisher_lock FROM series_metadata WHERE series_id = ?")
            .bind(series_id)
            .fetch_one(&mut *tx)
            .await?;
    if !publisher_lock
        && publisher.trim().is_empty()
        && let Some(circle) = resolve_fallback_series_publisher(tx, series_id, true).await?
    {
        let patch = SeriesPatch {
            publisher: Some(circle),
            ..Default::default()
        };
        apply_series(tx, series_id, &patch).await?;
        series_dirty = true;
    }

    if series_dirty {
        refresh_book_aggregation(tx, series_id).await?;
        events.push(Event::series(Change::Changed, series_id, library_id));
    }
    Ok(events)
}

/// Share of file names carrying an event or a circle from which a library is a
/// doujin library. Both are all but absent from ordinary comics, while a real
/// doujin library has plenty of magazine and digital works without them.
pub const DOUJIN_RATIO: f64 = 0.3;

/// Whether a doujin library still has books whose file names were never read.
/// Books imported from another server arrive that way, which leaves every
/// doujin page empty until someone asks for a reparse.
pub async fn doujin_backfill_needed(
    tx: &mut SqliteConnection,
    library_id: &str,
) -> sqlx::Result<bool> {
    let library: Option<(bool, String)> = sqlx::query_as(
        "SELECT parse_filename_metadata, rr_kind FROM library
         WHERE id = ? AND unavailable_at IS NULL",
    )
    .bind(library_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((true, kind)) = library else {
        return Ok(false);
    };
    if kind == "normal" {
        return Ok(false);
    }
    let unread: Vec<(String, String)> = sqlx::query_as(
        "SELECT b.path, b.name FROM book b JOIN series s ON s.id = b.series_id
         WHERE b.library_id = ? AND b.deleted_at IS NULL AND s.deleted_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM rr_book_doujin d WHERE d.book_id = b.id)",
    )
    .bind(library_id)
    .fetch_all(&mut *tx)
    .await?;
    if unread.is_empty() || kind == "doujin" {
        return Ok(!unread.is_empty());
    }
    let (read, matched): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(d.event IS NOT NULL OR d.groups_json <> '[]'), 0)
         FROM book b JOIN rr_book_doujin d ON d.book_id = b.id
         WHERE b.library_id = ? AND b.deleted_at IS NULL",
    )
    .bind(library_id)
    .fetch_one(&mut *tx)
    .await?;
    let unread_matched = unread
        .iter()
        .filter(|(path, name)| {
            let parsed = parse_filename(book_filename_source(path, name));
            parsed.event.is_some() || !parsed.groups.is_empty()
        })
        .count();
    let total = read as f64 + unread.len() as f64;
    Ok((matched as f64 + unread_matched as f64) / total >= DOUJIN_RATIO)
}

/// Fill empty unlocked author and circle fields across all series in a library.
pub async fn reparse_library_filenames(
    tx: &mut SqliteConnection,
    library_id: &str,
) -> sqlx::Result<Vec<Event>> {
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT parse_filename_metadata FROM library WHERE id = ? AND unavailable_at IS NULL",
    )
    .bind(library_id)
    .fetch_optional(&mut *tx)
    .await?;
    if !enabled.unwrap_or(false) {
        return Ok(Vec::new());
    }
    let series_ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM series WHERE library_id = ? AND deleted_at IS NULL ORDER BY id",
    )
    .bind(library_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut events = Vec::new();
    for series_id in series_ids {
        events.extend(reparse_series_filenames(tx, library_id, &series_id).await?);
    }
    Ok(events)
}

/// Read the ComicInfo hints used to suggest a destination for a preview.
pub fn preview_comic_info(bytes: &[u8]) -> (Option<f64>, Vec<String>) {
    let Some(patch) = ComicInfoProvider.read(bytes).map(|patch| patch.cached) else {
        return (None, Vec::new());
    };
    let titles = patch
        .title
        .into_iter()
        .flat_map(|title| {
            let with_volume = patch
                .volume
                .filter(|volume| *volume != 1)
                .map(|volume| format!("{title} ({volume})"));
            with_volume.into_iter().chain(std::iter::once(title))
        })
        .collect();
    (patch.number_sort, titles)
}

/// Apply a book's metadata within the caller's transaction. Pass None for a
/// book verified to lack ComicInfo.xml, including when the archive no longer contains it.
pub async fn refresh_book(
    tx: &mut SqliteConnection,
    book_id: &str,
    xml: Option<&[u8]>,
    mut barcode_isbn: Option<String>,
) -> sqlx::Result<Vec<Event>> {
    let switches: Option<(bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT l.import_comicinfo_book, l.import_comicinfo_readlist,
                l.import_barcode_isbn, l.parse_filename_metadata
         FROM book b JOIN library l ON b.library_id = l.id
         WHERE b.id = ? AND b.deleted_at IS NULL",
    )
    .bind(book_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((import_book, import_readlist, import_barcode, parse_filename_enabled)) = switches
    else {
        return Ok(Vec::new());
    };
    ensure_book(tx, book_id).await?;

    let patch = xml.and_then(|bytes| ComicInfoProvider.read(bytes));
    cache_book_patch(tx, book_id, patch.as_ref().map(|patch| &patch.cached)).await?;
    if !import_barcode {
        barcode_isbn = None;
    }
    let mut book = patch.and_then(|patch| patch.book);
    let comicinfo_wrote_authors =
        import_book && book.as_ref().is_some_and(|patch| !patch.authors.is_empty());
    if import_book && let Some(book) = book.as_mut() {
        // ComicInfo has priority over barcode data for the ISBN field.
        let barcode = barcode_isbn.take();
        book.isbn = book.isbn.take().or(barcode);
        apply_book(tx, book_id, book).await?;
    }
    if let Some(isbn) = barcode_isbn {
        let patch = comic_info::BookPatch {
            isbn: Some(isbn),
            ..Default::default()
        };
        apply_book(tx, book_id, &patch).await?;
    }
    if !comicinfo_wrote_authors {
        let fallback_authors =
            resolve_fallback_book_authors(tx, book_id, parse_filename_enabled).await?;
        if !fallback_authors.is_empty() {
            let patch = BookPatch {
                authors: fallback_authors,
                ..Default::default()
            };
            apply_book(tx, book_id, &patch).await?;
        }
    }
    if parse_filename_enabled {
        upsert_book_doujin_for_book(tx, book_id).await?;
    }
    let mut events = Vec::new();
    if import_readlist && let Some(book) = book {
        for entry in &book.read_lists {
            events.extend(membership::add_to_readlist(tx, book_id, entry).await?);
        }
    }
    Ok(events)
}

/// Cache the OPF series patch and apply book fields independently of the series switch.
pub async fn refresh_epub_book(
    tx: &mut SqliteConnection,
    book_id: &str,
    metadata: Option<&komga_archive::epub::PackageMetadata>,
) -> sqlx::Result<()> {
    if let Some(metadata) = metadata {
        let (book, series) = epub::patches(metadata);
        sqlx::query(
            "INSERT INTO book_epub_metadata(book_id, patch_json) VALUES (?, ?)
             ON CONFLICT(book_id) DO UPDATE SET patch_json = excluded.patch_json
             WHERE patch_json != excluded.patch_json",
        )
        .bind(book_id)
        .bind(applier::encode(&series)?)
        .execute(&mut *tx)
        .await?;
        let enabled: bool = sqlx::query_scalar(
            "SELECT l.import_epub_book FROM book b JOIN library l ON l.id=b.library_id
             WHERE b.id=?",
        )
        .bind(book_id)
        .fetch_one(&mut *tx)
        .await?;
        if enabled {
            apply_book(tx, book_id, &book).await?;
        }
    } else {
        sqlx::query("DELETE FROM book_epub_metadata WHERE book_id=?")
            .bind(book_id)
            .execute(tx)
            .await?;
    }
    Ok(())
}

/// Reapply the new filename order and the ComicInfo number override after a reorder.
pub async fn refresh_book_number(tx: &mut SqliteConnection, book_id: &str) -> sqlx::Result<()> {
    let source: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT b.number, COALESCE(CASE WHEN l.import_epub_book THEN epub.patch_json END,
                         CASE WHEN l.import_comicinfo_book THEN info.patch_json END)
         FROM book b
         JOIN library l ON b.library_id = l.id
         LEFT JOIN book_comicinfo info ON info.book_id = b.id
         LEFT JOIN book_epub_metadata epub ON epub.book_id = b.id
         WHERE b.id = ? AND b.deleted_at IS NULL",
    )
    .bind(book_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((number, json)) = source else {
        return Ok(());
    };
    ensure_book(tx, book_id).await?;
    let patch = json
        .as_deref()
        .map(read_cache)
        .transpose()?
        .unwrap_or_default();
    sqlx::query(
        "UPDATE book_metadata
         SET number = CASE WHEN number_lock THEN number ELSE ? END,
             number_sort = CASE WHEN number_sort_lock THEN number_sort ELSE ? END,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
         WHERE book_id = ?",
    )
    .bind(patch.number.unwrap_or_else(|| number.to_string()))
    .bind(patch.number_sort.unwrap_or(number as f64))
    .bind(book_id)
    .execute(tx)
    .await?;
    Ok(())
}

/// Recompute series fields from the available books and the persisted provider patches.
pub async fn refresh_series(
    tx: &mut SqliteConnection,
    series_id: &str,
    mylar: Option<&MylarPatch>,
) -> sqlx::Result<Vec<Event>> {
    #[derive(sqlx::FromRow)]
    struct SeriesSettings {
        oneshot: bool,
        import_comicinfo_series: bool,
        import_comicinfo_series_append_volume: bool,
        import_comicinfo_collection: bool,
        import_epub_series: bool,
        import_mylar_series: bool,
        parse_filename_metadata: bool,
    }

    let settings: Option<SeriesSettings> = sqlx::query_as(
        "SELECT s.oneshot, l.import_comicinfo_series, l.import_comicinfo_series_append_volume,
                l.import_comicinfo_collection, l.import_epub_series, l.import_mylar_series,
                l.parse_filename_metadata
         FROM series s JOIN library l ON l.id = s.library_id
         WHERE s.id = ? AND s.deleted_at IS NULL",
    )
    .bind(series_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(settings) = settings else {
        return Ok(Vec::new());
    };

    ensure_series(tx, series_id).await?;
    let mut events = Vec::new();
    if settings.import_comicinfo_series || settings.import_comicinfo_collection {
        let caches: Vec<String> = sqlx::query_scalar(
            "SELECT info.patch_json FROM book_comicinfo info JOIN book b ON b.id = info.book_id
             WHERE b.series_id = ? AND b.deleted_at IS NULL
             ORDER BY b.number, b.id",
        )
        .bind(series_id)
        .fetch_all(&mut *tx)
        .await?;
        let patches: Vec<CachedPatch> = caches
            .iter()
            .map(|json| read_cache(json))
            .collect::<Result<_, _>>()?;
        if settings.import_comicinfo_series && !patches.is_empty() {
            let patch = aggregate_series(&patches, settings.import_comicinfo_series_append_volume);
            apply_series(tx, series_id, &patch).await?;
        }
        if settings.import_comicinfo_collection {
            let names: BTreeSet<_> = patches
                .iter()
                .flat_map(|patch| patch.collections.iter())
                .collect();
            for name in names {
                events.extend(membership::add_to_collection(tx, series_id, name).await?);
            }
        }
    }
    if settings.import_epub_series {
        let caches: Vec<String> = sqlx::query_scalar(
            "SELECT info.patch_json FROM book_epub_metadata info JOIN book b ON b.id=info.book_id
             WHERE b.series_id=? AND b.deleted_at IS NULL ORDER BY b.number, b.id",
        )
        .bind(series_id)
        .fetch_all(&mut *tx)
        .await?;
        if !caches.is_empty() {
            let patches = caches
                .iter()
                .map(|json| read_cache(json))
                .collect::<sqlx::Result<Vec<_>>>()?;
            apply_series(tx, series_id, &aggregate_series(&patches, false)).await?;
        }
    }
    if settings.oneshot
        && let Some((title, summary)) = oneshot_book(tx, series_id).await?
    {
        let patch = SeriesPatch {
            title: Some(title),
            summary: Some(summary),
            status: Some("ENDED"),
            total_book_count: Some(1),
            ..Default::default()
        };
        apply_series(tx, series_id, &patch).await?;
    }
    if !settings.oneshot
        && settings.import_mylar_series
        && let Some(mylar) = mylar
    {
        apply_series(tx, series_id, mylar.fields()).await?;
    }
    let (publisher, publisher_lock): (String, bool) =
        sqlx::query_as("SELECT publisher, publisher_lock FROM series_metadata WHERE series_id = ?")
            .bind(series_id)
            .fetch_one(&mut *tx)
            .await?;
    if !publisher_lock
        && publisher.trim().is_empty()
        && let Some(circle) =
            resolve_fallback_series_publisher(tx, series_id, settings.parse_filename_metadata)
                .await?
    {
        let patch = SeriesPatch {
            publisher: Some(circle),
            ..Default::default()
        };
        apply_series(tx, series_id, &patch).await?;
    }
    refresh_book_aggregation(tx, series_id).await?;
    Ok(events)
}

pub async fn refresh_book_aggregation(
    tx: &mut SqliteConnection,
    series_id: &str,
) -> sqlx::Result<()> {
    let aggregate = aggregate_books(tx, series_id).await?;
    apply_book_aggregation(tx, series_id, aggregate).await
}

fn aggregate_series(patches: &[CachedPatch], append_volume: bool) -> SeriesPatch {
    let titles: Vec<_> = patches
        .iter()
        .filter_map(|patch| {
            patch.title.as_ref().map(|title| {
                if append_volume && let Some(volume) = patch.volume.filter(|&v| v != 1) {
                    format!("{title} ({volume})")
                } else {
                    title.clone()
                }
            })
        })
        .collect();

    SeriesPatch {
        title: most_frequent(titles.iter()),
        publisher: most_frequent(patches.iter().filter_map(|x| x.publisher.as_ref())),
        language: most_frequent(patches.iter().filter_map(|x| x.language.as_ref())),
        reading_direction: most_frequent(
            patches.iter().filter_map(|x| x.reading_direction.as_ref()),
        ),
        age_rating: patches.iter().filter_map(|x| x.age_rating).max(),
        total_book_count: patches.iter().filter_map(|x| x.total_book_count).max(),
        genres: patches
            .iter()
            .flat_map(|x| x.genres.iter().cloned())
            .collect(),
        ..Default::default()
    }
}

fn most_frequent<'a>(values: impl Iterator<Item = &'a String> + Clone) -> Option<String> {
    let mut counts = HashMap::new();
    for value in values.clone() {
        *counts.entry(value).or_insert(0) += 1;
    }
    // max_by_key chooses the last equal value. The reverse encounter index
    // gives priority to a tied value whose first occurrence came earlier.
    values
        .enumerate()
        .max_by_key(|(index, value)| (counts[value], std::cmp::Reverse(*index)))
        .map(|(_, value)| value.clone())
}

async fn oneshot_book(
    tx: &mut SqliteConnection,
    series_id: &str,
) -> sqlx::Result<Option<(String, String)>> {
    sqlx::query_as(
        "SELECT COALESCE(m.title, trim(b.name)), COALESCE(m.summary, '')
         FROM book b LEFT JOIN book_metadata m ON m.book_id = b.id
         WHERE b.series_id = ? AND b.deleted_at IS NULL ORDER BY b.number, b.id LIMIT 1",
    )
    .bind(series_id)
    .fetch_optional(tx)
    .await
}

async fn aggregate_books(
    tx: &mut SqliteConnection,
    series_id: &str,
) -> sqlx::Result<BookAggregation> {
    let (summary, summary_number): (String, String) = sqlx::query_as(
        "SELECT m.summary, m.number
         FROM book_metadata m JOIN book b ON b.id = m.book_id
         WHERE b.series_id = ? AND b.deleted_at IS NULL AND trim(m.summary) != ''
         ORDER BY m.number_sort, b.number, b.id LIMIT 1",
    )
    .bind(series_id)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_default();
    let release_date: Option<String> = sqlx::query_scalar(
        "SELECT MIN(m.release_date)
         FROM book_metadata m JOIN book b ON b.id = m.book_id
         WHERE b.series_id = ? AND b.deleted_at IS NULL",
    )
    .bind(series_id)
    .fetch_one(&mut *tx)
    .await?;
    let authors: Vec<Author> = sqlx::query_as(
        "SELECT a.role, a.name FROM book_author a JOIN book b ON b.id = a.book_id
         WHERE b.series_id = ? AND b.deleted_at IS NULL ORDER BY b.number, b.id, a.ord, a.name",
    )
    .bind(series_id)
    .fetch_all(&mut *tx)
    .await?;
    let entities: Vec<NotableEntity> = sqlx::query_as(
        "SELECT e.kind, e.name FROM book_notable_entity e JOIN book b ON b.id = e.book_id
         WHERE b.series_id = ? AND b.deleted_at IS NULL ORDER BY b.number, b.id, e.ord, e.name",
    )
    .bind(series_id)
    .fetch_all(&mut *tx)
    .await?;
    let tags = sqlx::query_scalar(
        "SELECT DISTINCT t.tag FROM book_tag t JOIN book b ON b.id = t.book_id
         WHERE b.series_id = ? AND b.deleted_at IS NULL ORDER BY t.tag",
    )
    .bind(series_id)
    .fetch_all(tx)
    .await?;

    let mut known_authors = HashSet::new();
    let authors = authors
        .into_iter()
        .filter(|author| known_authors.insert((author.role.clone(), author.name.clone())))
        .collect();
    let mut known_entities = HashSet::new();
    let entities = entities
        .into_iter()
        .filter(|entity| known_entities.insert((entity.kind.clone(), entity.name.clone())))
        .collect();
    Ok(BookAggregation {
        summary,
        summary_number,
        release_date,
        authors,
        entities,
        tags,
    })
}
