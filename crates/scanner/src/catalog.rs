use crate::plan::{BookPlan, Reconciliation, SeriesPlan, stamp};
use crate::tree::ScanOptions;
use anyhow::Result;
use komga_core::natural::{compare, normalize_book_name};
use komga_core::{
    TsidGenerator,
    events::{Change, Event},
};
use komga_jobs::{BACKGROUND_PRIORITY, DEFAULT_PRIORITY, LOW_PRIORITY, Task, enqueue_in};
use komga_metadata::{Artwork, refresh_book_number, refresh_group_counts};
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::SystemTime;

pub(crate) struct Library {
    pub id: String,
    pub root: String,
    pub hash_files: bool,
    pub hash_koreader: bool,
    pub import_local_artwork: bool,
    pub parse_filename_metadata: bool,
    pub scan_require_marker: bool,
    pub(crate) options: ScanOptions,
}

impl Library {
    pub async fn get(db: &mut SqliteConnection, id: &str) -> sqlx::Result<Option<Self>> {
        let Some(row) = sqlx::query_as::<_, LibrarySettings>(
            "SELECT id,root,hash_files,hash_koreader,import_local_artwork,parse_filename_metadata,
             scan_cbx,scan_pdf,scan_epub,oneshots_directory,scan_force_modified_time,scan_require_marker
             FROM library WHERE id=?",
        )
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        else {
            return Ok(None);
        };
        let exclusions = sqlx::query_scalar(
            "SELECT pattern FROM library_exclusion WHERE library_id=? ORDER BY pattern",
        )
        .bind(id)
        .fetch_all(db)
        .await?;
        Ok(Some(Self {
            id: row.id,
            root: row.root,
            hash_files: row.hash_files,
            hash_koreader: row.hash_koreader,
            import_local_artwork: row.import_local_artwork,
            parse_filename_metadata: row.parse_filename_metadata,
            scan_require_marker: row.scan_require_marker,
            options: ScanOptions {
                scan_cbx: row.scan_cbx,
                scan_pdf: row.scan_pdf,
                scan_epub: row.scan_epub,
                exclusions,
                oneshots_directory: row.oneshots_directory,
                scan_force_modified_time: row.scan_force_modified_time,
            },
        }))
    }
}

#[derive(FromRow)]
struct LibrarySettings {
    id: String,
    root: String,
    hash_files: bool,
    hash_koreader: bool,
    import_local_artwork: bool,
    parse_filename_metadata: bool,
    scan_cbx: bool,
    scan_pdf: bool,
    scan_epub: bool,
    oneshots_directory: Option<String>,
    scan_force_modified_time: bool,
    scan_require_marker: bool,
}

#[derive(Clone, FromRow)]
pub(crate) struct BookRow {
    pub id: String,
    pub library_id: String,
    pub series_id: String,
    pub name: String,
    pub path: String,
    pub file_size: i64,
    pub file_last_modified: String,
    pub archive_revision: i64,
    pub hash: String,
    pub fingerprint: String,
    pub fingerprint_version: Option<String>,
    pub oneshot: bool,
    pub deleted_at: Option<String>,
    pub status: Option<String>,
}

impl BookRow {
    pub fn size(&self) -> u64 {
        self.file_size.try_into().unwrap_or_default()
    }
}

#[derive(Clone, FromRow)]
pub(crate) struct SeriesRow {
    pub id: String,
    pub library_id: String,
    pub name: String,
    pub path: String,
    pub file_last_modified: String,
    pub oneshot: bool,
    pub deleted_at: Option<String>,
}

pub(crate) struct Snapshot {
    pub roots: HashMap<String, (String, bool)>,
    pub series: Vec<SeriesRow>,
    pub books: Vec<BookRow>,
}

impl Snapshot {
    pub async fn load(reader: &SqlitePool) -> sqlx::Result<Self> {
        let mut tx = reader.begin().await?;
        let series = sqlx::query_as(
            "SELECT id,library_id,name,path,file_last_modified,oneshot,deleted_at
             FROM series ORDER BY id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let books = sqlx::query_as(
            "SELECT b.id,b.library_id,b.series_id,b.name,b.path,b.file_size,b.file_last_modified,b.archive_revision,
                b.file_hash AS hash,b.file_fingerprint AS fingerprint,b.file_fingerprint_version AS fingerprint_version,
                b.oneshot,b.deleted_at,m.status
             FROM book b LEFT JOIN media m ON m.book_id=b.id ORDER BY b.id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let roots: Vec<(String, String, bool)> =
            sqlx::query_as("SELECT id,root,scan_require_marker FROM library")
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(Self {
            roots: roots
                .into_iter()
                .map(|(id, root, marker)| (id, (root, marker)))
                .collect(),
            series,
            books,
        })
    }
}

pub(crate) async fn apply_scan(
    db: &mut SqliteConnection,
    library: &Library,
    scan: Reconciliation,
    tsids: &TsidGenerator,
) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    let now = stamp(SystemTime::now());
    let generation: i64 = sqlx::query_scalar(
        "UPDATE scan_clock SET generation=generation+1 WHERE id=1 RETURNING generation",
    )
    .fetch_one(&mut *db)
    .await?;
    let scan_status = if scan.incomplete {
        "INCOMPLETE"
    } else {
        "SUCCESS"
    };
    if scan.incomplete {
        sqlx::query(
            "UPDATE library SET unavailable_at=NULL,last_scan_incomplete=1,last_scan_status='INCOMPLETE' WHERE id=?1",
        )
        .bind(&library.id)
        .execute(&mut *db)
        .await?;
    } else {
        sqlx::query(
            "UPDATE library SET unavailable_at=NULL,last_scan_incomplete=0 WHERE id=?1
             AND (unavailable_at IS NOT NULL OR last_scan_incomplete<>0)",
        )
        .bind(&library.id)
        .execute(&mut *db)
        .await?;
    }
    let _ = scan_status;
    let mut affected = BTreeSet::new();
    for book in scan.missing_books {
        sqlx::query("UPDATE book SET deleted_at=?1,updated_at=?1,deleted_scan=?2 WHERE id=?3")
            .bind(&now)
            .bind(generation)
            .bind(&book.id)
            .execute(&mut *db)
            .await?;
        record_history(
            db,
            tsids,
            "BookDeleted",
            Some(&book.id),
            &book.series_id,
            &[
                ("name", &book.path),
                ("reason", "File was not found during scan"),
            ],
        )
        .await?;
        events.push(Event::book(
            Change::Changed,
            &book.id,
            &book.series_id,
            &book.library_id,
        ));
        affected.insert(book.series_id);
    }
    for series in scan.series {
        let (series_id, change) = upsert_series(db, library, &series, tsids, &now).await?;
        if let Some(change) = change {
            events.push(Event::series(change, &series_id, &library.id));
        }
        if series.old.as_ref().is_none_or(|old| {
            old.library_id != library.id || old.deleted_at.is_some() || old.name != series.disk.name
        }) {
            affected.insert(series_id.clone());
        }
        events.extend(
            set_artwork(
                db,
                ArtworkTarget::Series,
                &series_id,
                series.artwork.as_ref(),
            )
            .await?,
        );
        for book in series.books {
            let (book_id, change) = upsert_book(
                db,
                library,
                &series_id,
                series.disk.oneshot,
                &book,
                tsids,
                &now,
            )
            .await?;
            if let Some(change) = change {
                events.push(Event::book(change, &book_id, &series_id, &library.id));
            }
            events.extend(
                set_artwork(db, ArtworkTarget::Book, &book_id, book.artwork.as_ref()).await?,
            );
            if library.hash_koreader {
                enqueue_koreader_hash(db, &book_id).await?;
            }
            match book.old {
                None => {
                    affected.insert(series_id.clone());
                }
                Some(old)
                    if old.series_id != series_id
                        || old.deleted_at.is_some()
                        || old.name != book.disk.name
                        || old.library_id != library.id =>
                {
                    affected.insert(old.series_id);
                    affected.insert(series_id.clone());
                }
                _ => {}
            }
        }
    }
    for extra in scan.extra_hashes {
        sqlx::query(
            "UPDATE book SET file_hash=?
             WHERE id=? AND path=? AND file_size=? AND file_last_modified=?
               AND deleted_at IS NULL AND file_hash=''",
        )
        .bind(&extra.hash)
        .bind(&extra.book_id)
        .bind(&extra.path)
        .bind(extra.file_size)
        .bind(&extra.file_last_modified)
        .execute(&mut *db)
        .await?;
    }
    for id in affected {
        events.extend(recount_series(db, &id, &now).await?);
    }
    if !scan.incomplete {
        events.extend(complete_scan(db, &library.id, generation).await?);
    }
    if library.hash_files {
        enqueue_book_file_hashes(db, &library.id).await?;
    }
    events.push(Event::library(Change::Changed, &library.id));
    Ok(events)
}

pub(crate) async fn enqueue_book_file_hashes(
    db: &mut SqliteConnection,
    library_id: &str,
) -> Result<()> {
    let required: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM book b JOIN library l ON l.id=b.library_id
         WHERE b.library_id=? AND b.deleted_at IS NULL AND b.file_hash=''
           AND l.hash_files AND l.unavailable_at IS NULL)",
    )
    .bind(library_id)
    .fetch_one(&mut *db)
    .await?;
    if required {
        enqueue_in(
            db,
            &Task::HashBookFiles {
                library_id: library_id.into(),
            },
            BACKGROUND_PRIORITY,
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn enqueue_koreader_hash(db: &mut SqliteConnection, book_id: &str) -> Result<()> {
    let required: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM book b JOIN library l ON l.id=b.library_id
         WHERE b.id=? AND b.deleted_at IS NULL AND b.file_hash_koreader='' AND l.hash_koreader)",
    )
    .bind(book_id)
    .fetch_one(&mut *db)
    .await?;
    if required {
        enqueue_in(
            db,
            &Task::HashKoreader {
                book_id: book_id.into(),
            },
            LOW_PRIORITY,
        )
        .await?;
    }
    Ok(())
}

async fn upsert_series(
    db: &mut SqliteConnection,
    library: &Library,
    series: &SeriesPlan,
    tsids: &TsidGenerator,
    now: &str,
) -> sqlx::Result<(String, Option<Change>)> {
    let disk = &series.disk;
    let path = disk.path.to_str().expect("validated path");
    let modified = stamp(disk.modified);
    if let Some(old) = &series.old
        && old.library_id == library.id
        && old.name == disk.name
        && old.path == path
        && old.file_last_modified == modified
        && old.oneshot == disk.oneshot
        && old.deleted_at.is_none()
    {
        return Ok((old.id.clone(), None));
    }
    let id = series
        .old
        .as_ref()
        .map(|old| old.id.clone())
        .unwrap_or_else(|| tsids.next_id());
    sqlx::query(
        "INSERT INTO series(id, library_id,name,path,file_last_modified,oneshot)
         VALUES (?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET
           library_id=excluded.library_id,name=excluded.name,path=excluded.path,
           file_last_modified=excluded.file_last_modified,oneshot=excluded.oneshot,
           updated_at=?,deleted_at=NULL",
    )
    .bind(&id)
    .bind(&library.id)
    .bind(&disk.name)
    .bind(path)
    .bind(modified)
    .bind(disk.oneshot)
    .bind(now)
    .execute(&mut *db)
    .await?;
    if let Some(old) = &series.old
        && old.name != disk.name
    {
        sqlx::query(
            "UPDATE series_metadata SET title=CASE WHEN title_lock THEN title ELSE ?1 END,
             title_sort=CASE WHEN title_sort_lock THEN title_sort ELSE ?1 END, updated_at=?2
             WHERE series_id=?3",
        )
        .bind(disk.name.trim())
        .bind(now)
        .bind(&id)
        .execute(&mut *db)
        .await?;
    }
    let change = if series.old.is_none() {
        Change::Added
    } else {
        Change::Changed
    };
    Ok((id, Some(change)))
}

async fn upsert_book(
    db: &mut SqliteConnection,
    library: &Library,
    series_id: &str,
    oneshot: bool,
    book: &BookPlan,
    tsids: &TsidGenerator,
    now: &str,
) -> Result<(String, Option<Change>)> {
    let disk = &book.disk;
    let path = disk.path.to_str().expect("validated path");
    let modified = stamp(disk.modified);
    let size = i64::try_from(disk.size)?;
    if let Some(old) = &book.old
        && !book.analyze
        && old.library_id == library.id
        && old.series_id == series_id
        && old.name == disk.name
        && old.path == path
        && old.file_size == size
        && old.file_last_modified == modified
        && old.hash == book.hash
        && old.fingerprint == book.fingerprint
        && old.fingerprint_version.as_deref() == Some(book.fingerprint_version.as_str())
        && old.oneshot == oneshot
        && old.deleted_at.is_none()
    {
        return Ok((old.id.clone(), None));
    }
    let id = book
        .old
        .as_ref()
        .map(|old| old.id.clone())
        .unwrap_or_else(|| tsids.next_id());
    sqlx::query(
        "INSERT INTO book(id,series_id,library_id,name,path,file_size,file_hash,file_fingerprint,file_fingerprint_version,file_last_modified,oneshot)
         VALUES (?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET
           series_id=excluded.series_id,library_id=excluded.library_id,name=excluded.name,
           path=excluded.path,file_size=excluded.file_size,file_hash=excluded.file_hash,
           file_fingerprint=excluded.file_fingerprint,file_fingerprint_version=excluded.file_fingerprint_version,
           file_last_modified=excluded.file_last_modified,oneshot=excluded.oneshot,
           file_hash_koreader=CASE WHEN ? THEN '' ELSE book.file_hash_koreader END,
           updated_at=?,deleted_at=NULL,deleted_scan=NULL",
    ).bind(&id).bind(series_id).bind(&library.id).bind(&disk.name).bind(path).bind(size)
    .bind(&book.hash).bind(&book.fingerprint).bind(&book.fingerprint_version).bind(&modified).bind(oneshot)
    .bind(book.content_changed)
    .bind(now).execute(&mut *db).await?;
    if library.parse_filename_metadata {
        komga_metadata::upsert_book_doujin(db, &id, path, &disk.name).await?;
    }
    if let Some(old) = &book.old
        && old.name != disk.name
    {
        sqlx::query(
            "UPDATE book_metadata SET title=?1,updated_at=?2 WHERE book_id=?3 AND title_lock=0",
        )
        .bind(disk.name.trim())
        .bind(now)
        .bind(&id)
        .execute(&mut *db)
        .await?;
        if !book.analyze {
            enqueue_in(
                db,
                &Task::RefreshBook {
                    book_id: id.clone(),
                },
                DEFAULT_PRIORITY,
            )
            .await?;
        }
    }
    if book.analyze {
        let task = if book.preserve_ready {
            Task::ReanalyzeBook {
                book_id: id.clone(),
            }
        } else {
            sqlx::query(
                "INSERT INTO media(book_id,status) VALUES (?,'UNKNOWN') ON CONFLICT(book_id)
                 DO UPDATE SET status='OUTDATED',updated_at=?",
            )
            .bind(&id)
            .bind(now)
            .execute(&mut *db)
            .await?;
            Task::AnalyzeBook {
                book_id: id.clone(),
            }
        };
        enqueue_in(db, &task, DEFAULT_PRIORITY).await?;
    }
    let change = if let Some(old) = &book.old {
        if old.path != path {
            record_history(
                db,
                tsids,
                "BookMoved",
                Some(&id),
                series_id,
                &[
                    ("name", path),
                    ("previous name", &old.path),
                    ("previous series", &old.series_id),
                    ("previous library", &old.library_id),
                ],
            )
            .await?;
        }
        Change::Changed
    } else {
        record_history(
            db,
            tsids,
            "BookAdded",
            Some(&id),
            series_id,
            &[("name", path), ("title", &disk.name)],
        )
        .await?;
        Change::Added
    };
    Ok((id, Some(change)))
}

async fn record_history(
    db: &mut SqliteConnection,
    tsids: &TsidGenerator,
    kind: &str,
    book_id: Option<&str>,
    series_id: &str,
    properties: &[(&str, &str)],
) -> sqlx::Result<()> {
    let id = tsids.next_id();
    sqlx::query(
        "INSERT INTO historical_event(id,type,book_id,series_id,timestamp)
         VALUES (?,?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
    )
    .bind(&id)
    .bind(kind)
    .bind(book_id)
    .bind(series_id)
    .execute(&mut *db)
    .await?;
    for (key, value) in properties {
        sqlx::query("INSERT INTO historical_event_property(event_id,key,value) VALUES (?,?,?)")
            .bind(&id)
            .bind(key)
            .bind(value)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

pub(crate) enum ArtworkTarget {
    Book,
    Series,
}

pub(crate) async fn set_artwork(
    db: &mut SqliteConnection,
    target: ArtworkTarget,
    id: &str,
    artwork: Option<&Artwork>,
) -> sqlx::Result<Option<Event>> {
    let (table, column) = match target {
        ArtworkTarget::Book => ("book_artwork", "book_id"),
        ArtworkTarget::Series => ("series_artwork", "series_id"),
    };
    let result = if let Some(artwork) = artwork {
        let sql = format!(
            "INSERT INTO {table}({column},path,file_size,media_type,width,height) VALUES (?,?,?,?,?,?)
             ON CONFLICT({column}) DO UPDATE SET path=excluded.path,file_size=excluded.file_size,
               media_type=excluded.media_type,width=excluded.width,height=excluded.height
             WHERE path IS NOT excluded.path OR file_size IS NOT excluded.file_size
               OR media_type IS NOT excluded.media_type OR width IS NOT excluded.width
               OR height IS NOT excluded.height"
        );
        sqlx::query(&sql)
            .bind(id)
            .bind(artwork.path.to_string_lossy().as_ref())
            .bind(artwork.file_size)
            .bind(&artwork.media_type)
            .bind(artwork.width)
            .bind(artwork.height)
            .execute(&mut *db)
            .await?
    } else {
        sqlx::query(&format!("DELETE FROM {table} WHERE {column}=?"))
            .bind(id)
            .execute(&mut *db)
            .await?
    };
    if result.rows_affected() == 0 {
        return Ok(None);
    }

    match target {
        ArtworkTarget::Book => {
            sqlx::query(
                "UPDATE book SET poster_status=NULL,poster_luma_stddev=NULL,poster_error=NULL,poster_checked_revision=NULL WHERE id=?",
            )
            .bind(id)
            .execute(&mut *db)
            .await?;
        }
        ArtworkTarget::Series => {
            sqlx::query(
                "UPDATE series SET poster_status=NULL,poster_luma_stddev=NULL,poster_error=NULL WHERE id=?",
            )
            .bind(id)
            .execute(&mut *db)
            .await?;
        }
    }

    let deleted = artwork.is_none();
    let event = match target {
        ArtworkTarget::Book => {
            let (series, selected): (String, bool) = sqlx::query_as(
                "SELECT b.series_id, NOT EXISTS(
                   SELECT 1 FROM custom_thumbnail WHERE owner_kind='book' AND owner_id=?1 AND selected
                 ) AND (c.source IS NOT 'GENERATED' OR NOT EXISTS(
                   SELECT 1 FROM media m LEFT JOIN book_page p ON p.book_id=m.book_id AND p.page_number=1
                   WHERE m.book_id=?1 AND m.status='READY' AND (EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id=m.book_id AND e.cover_name IS NOT NULL) OR (p.page_number=1 AND (m.media_type='application/pdf' OR (m.media_type IN ('application/epub+zip', 'application/zip', 'application/x-rar-compressed', 'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5') AND p.file_size IS NOT NULL))))
                 ))
                 FROM book b LEFT JOIN catalog_thumbnail_choice c ON c.owner_kind='book' AND c.owner_id=b.id
                 WHERE b.id=?1",
            ).bind(id).fetch_one(&mut *db).await?;
            Event::book_thumbnail(id, &series, selected, deleted)
        }
        ArtworkTarget::Series => {
            let selected: bool = sqlx::query_scalar(
                "SELECT NOT EXISTS(
                   SELECT 1 FROM custom_thumbnail WHERE owner_kind='series' AND owner_id=?1 AND selected
                 ) AND NOT EXISTS(
                   SELECT 1 FROM catalog_thumbnail_choice
                   WHERE owner_kind='series' AND owner_id=?1 AND source IS NULL
                 )",
            ).bind(id).fetch_one(db).await?;
            Event::series_thumbnail(id, selected, deleted)
        }
    };
    Ok(Some(event))
}

/// Resolve the generated poster's current selection from the same catalog rules as the UI.
pub async fn generated_thumbnail_event(
    db: &mut SqliteConnection,
    book: &str,
    expected_revision: Option<i64>,
) -> sqlx::Result<Option<Event>> {
    let owner: Option<(String, bool)> = sqlx::query_as(
        "SELECT b.series_id,
         NOT EXISTS (SELECT 1 FROM custom_thumbnail WHERE owner_kind='book' AND owner_id=b.id AND selected)
         AND (c.source IS 'GENERATED' OR NOT EXISTS (SELECT 1 FROM book_artwork WHERE book_id=b.id))
         FROM book b JOIN media m ON m.book_id=b.id LEFT JOIN book_page p ON p.book_id=b.id AND p.page_number=1
         LEFT JOIN catalog_thumbnail_choice c ON c.owner_kind='book' AND c.owner_id=b.id
         WHERE b.id=?1 AND b.deleted_at IS NULL AND (?2 IS NULL OR b.archive_revision=?2)
           AND m.status='READY' AND (EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id=m.book_id AND e.cover_name IS NOT NULL) OR (p.page_number=1 AND (m.media_type='application/pdf' OR (m.media_type IN ('application/epub+zip', 'application/zip', 'application/x-rar-compressed', 'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5') AND p.file_size IS NOT NULL))))",
    )
    .bind(book)
    .bind(expected_revision)
    .fetch_optional(db)
    .await?;
    Ok(owner.map(|(series, selected)| Event::book_thumbnail(book, &series, selected, false)))
}

pub async fn recount_series(
    db: &mut SqliteConnection,
    id: &str,
    now: &str,
) -> sqlx::Result<Vec<Event>> {
    let previous: Option<(String, i64, bool)> = sqlx::query_as(
        "SELECT library_id, book_count, deleted_at IS NOT NULL FROM series WHERE id=?",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    let Some((library, previous_count, previously_deleted)) = previous else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    let books: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT id,name,path,number FROM book WHERE series_id=? AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    let mut books: Vec<_> = books
        .into_iter()
        .map(|(id, name, path, number)| (normalize_book_name(&name), path, id, number))
        .collect();
    books.sort_unstable_by(|a, b| {
        compare(&a.0, &b.0).then_with(|| Path::new(&a.1).cmp(Path::new(&b.1)))
    });
    let count = books.len() as i64;
    sqlx::query(
        "UPDATE series SET book_count=?1,deleted_at=CASE WHEN ?1=0 THEN COALESCE(deleted_at,?2)
         ELSE NULL END,updated_at=?2 WHERE id=?3",
    )
    .bind(count)
    .bind(now)
    .bind(id)
    .execute(&mut *db)
    .await?;
    if count != previous_count || previously_deleted != (count == 0) {
        events.push(Event::series(Change::Changed, id, &library));
    }
    for (index, (_, _, book_id, old_number)) in books.into_iter().enumerate() {
        let number = index as i64 + 1;
        if number != old_number {
            let book_library: String = sqlx::query_scalar(
                "UPDATE book SET number=?,updated_at=? WHERE id=? RETURNING library_id",
            )
            .bind(number)
            .bind(now)
            .bind(&book_id)
            .fetch_one(&mut *db)
            .await?;
            refresh_book_number(db, &book_id).await?;
            if old_number != 0 {
                events.push(Event::book(Change::Changed, &book_id, id, &book_library));
            }
        }
    }
    if count > 0 {
        enqueue_in(
            db,
            &Task::RefreshSeries {
                series_id: id.into(),
            },
            LOW_PRIORITY,
        )
        .await?;
    }
    Ok(events)
}

async fn complete_scan(
    db: &mut SqliteConnection,
    library_id: &str,
    generation: i64,
) -> sqlx::Result<Vec<Event>> {
    sqlx::query(
        "UPDATE library
         SET last_complete_scan=?,
             last_scan_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
             last_scan_status='SUCCESS'
         WHERE id=?",
    )
    .bind(generation)
    .bind(library_id)
    .execute(&mut *db)
    .await?;
    // Give trashed books from earlier databases the same reconciliation window.
    sqlx::query(
        "UPDATE book SET deleted_scan=? WHERE library_id=? AND deleted_at IS NOT NULL AND deleted_scan IS NULL",
    )
    .bind(generation)
    .bind(library_id)
    .execute(&mut *db)
    .await?;

    // Reconciliation runs before cleanup. Every other CBZ library gets a complete
    // scan after a book goes missing, so it can claim a move before the source
    // book and its user state are removed.
    // A different library's scan cannot vouch for a protected source's mount.
    // Only its own complete, marker-checked scan may purge its books or series.
    let books: Vec<(String, String, String)> = sqlx::query_as(
        "DELETE FROM book WHERE deleted_at IS NOT NULL AND deleted_scan IS NOT NULL
         AND EXISTS (
             SELECT 1 FROM library source WHERE source.id=book.library_id
             AND source.empty_trash_after_scan=1 AND source.unavailable_at IS NULL
             AND (source.scan_require_marker=0 OR source.id=?)
             AND source.last_scan_incomplete=0
             AND source.last_complete_scan>=book.deleted_scan
         )
         AND ((file_fingerprint='' AND file_hash='') OR NOT EXISTS (
             SELECT 1 FROM library target WHERE target.id<>book.library_id AND CASE
             WHEN lower(substr(book.path,-4))='.pdf' THEN target.scan_pdf=1
             WHEN lower(substr(book.path,-5))='.epub' THEN target.scan_epub=1
             ELSE target.scan_cbx=1 END
             AND target.last_complete_scan<=book.deleted_scan
         )) RETURNING id,series_id,library_id",
    )
    .bind(library_id)
    .fetch_all(&mut *db)
    .await?;
    let series: Vec<(String, String)> = sqlx::query_as(
        "DELETE FROM series WHERE deleted_at IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM book WHERE book.series_id=series.id)
         AND EXISTS (
             SELECT 1 FROM library source WHERE source.id=series.library_id
             AND source.empty_trash_after_scan=1 AND source.unavailable_at IS NULL
             AND (source.scan_require_marker=0 OR source.id=?)
             AND source.last_scan_incomplete=0
         ) RETURNING id,library_id",
    )
    .bind(library_id)
    .fetch_all(&mut *db)
    .await?;
    purge_events(db, &books, &series).await
}

pub(crate) async fn empty_trash(
    db: &mut SqliteConnection,
    library_id: &str,
) -> sqlx::Result<Vec<Event>> {
    let books: Vec<(String, String, String)> = sqlx::query_as("DELETE FROM book WHERE library_id=? AND deleted_at IS NOT NULL RETURNING id,series_id,library_id")
        .bind(library_id)
        .fetch_all(&mut *db)
        .await?;
    let series: Vec<(String, String)> = sqlx::query_as(
        "DELETE FROM series WHERE library_id=? AND deleted_at IS NOT NULL
         AND NOT EXISTS(SELECT 1 FROM book WHERE book.series_id=series.id) RETURNING id,library_id",
    )
    .bind(library_id)
    .fetch_all(&mut *db)
    .await?;
    purge_events(db, &books, &series).await
}

async fn purge_events(
    db: &mut SqliteConnection,
    books: &[(String, String, String)],
    series: &[(String, String)],
) -> sqlx::Result<Vec<Event>> {
    let mut events = Vec::with_capacity(books.len() + series.len());
    events.extend(
        books
            .iter()
            .map(|(book, series, library)| Event::book(Change::Deleted, book, series, library)),
    );
    events.extend(
        series
            .iter()
            .map(|(series, library)| Event::series(Change::Deleted, series, library)),
    );
    if !books.is_empty() {
        events.extend(refresh_group_counts(db, false).await?);
    }
    if !series.is_empty() {
        events.extend(refresh_group_counts(db, true).await?);
    }
    Ok(events)
}
