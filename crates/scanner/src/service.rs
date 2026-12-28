use crate::barcode::find_isbn;
use crate::catalog::{
    ArtworkTarget, Library, Snapshot, apply_scan, empty_trash, enqueue_book_file_hashes,
    enqueue_koreader_hash, generated_thumbnail_event, set_artwork,
};
use crate::cover::{self, CoverSource};
use crate::plan::{ScanPlan, inspect_artwork_paths, verify_file};
use crate::progress::Running;
use anyhow::{Context, Result};
use komga_archive::{InspectOptions, Inspection, PAGE_HASH_VERSION, inspect_with_pdf, pdf::Pdfium};
use komga_core::{
    HeavyWorkGate, TsidGenerator,
    events::{Change, Event, EventBus, ScanProgress},
};
use komga_db::DbPools;
use komga_jobs::{Claim, LOW_PRIORITY, LOWEST_PRIORITY, Task, enqueue_in};
use komga_metadata::{
    Artwork, LocalArtworkProvider, doujin_backfill_needed, read_mylar_series, refresh_book,
    refresh_epub_book, refresh_series, reparse_series_filenames,
};
use md5::{Digest, Md5};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub struct Scanner {
    pools: DbPools,
    tsid: Arc<TsidGenerator>,
    io: Arc<Semaphore>,
    heavy: HeavyWorkGate,
    hash_lock: Arc<tokio::sync::Mutex<()>>,
    events: EventBus,
    pdfium: Pdfium,
    running: Running,
}

impl Scanner {
    pub fn new(
        pools: DbPools,
        tsid: Arc<TsidGenerator>,
        io_permits: usize,
        heavy: HeavyWorkGate,
    ) -> Self {
        Self::with_events(pools, tsid, io_permits, heavy, EventBus::default())
    }

    pub fn with_events(
        pools: DbPools,
        tsid: Arc<TsidGenerator>,
        io_permits: usize,
        heavy: HeavyWorkGate,
        events: EventBus,
    ) -> Self {
        Self {
            pools,
            tsid,
            io: Arc::new(Semaphore::new(io_permits.max(1))),
            heavy,
            hash_lock: Arc::new(tokio::sync::Mutex::new(())),
            events,
            pdfium: Pdfium::default(),
            running: Running::default(),
        }
    }

    pub fn with_pdfium(mut self, pdfium: Pdfium) -> Self {
        self.pdfium = pdfium;
        self
    }

    /// Library scans running now, by library.
    pub fn scan_progress(&self) -> HashMap<String, ScanProgress> {
        self.running.snapshot()
    }

    pub async fn book_cover(&self, book_id: &str) -> sqlx::Result<Option<CoverSource>> {
        cover::book_cover(&self.pools.reader, book_id).await
    }

    pub async fn series_cover(
        &self,
        series_id: &str,
        user_id: Option<&str>,
    ) -> sqlx::Result<Option<CoverSource>> {
        cover::series_cover(&self.pools.reader, series_id, user_id).await
    }

    pub async fn series_cover_book(
        &self,
        series_id: &str,
        user_id: &str,
    ) -> sqlx::Result<Option<String>> {
        cover::series_cover_book(&self.pools.reader, series_id, user_id).await
    }

    pub async fn execute(&self, claim: Claim) -> Result<()> {
        match &claim.task {
            Task::ScanLibrary { library_id, deep } => self.scan(&claim, library_id, *deep).await,
            Task::AnalyzeBook { book_id } => self.analyze(&claim, book_id, false, false).await,
            Task::ReanalyzeBook { book_id } => self.analyze(&claim, book_id, false, true).await,
            Task::HashKoreader { book_id } => self.hash_koreader(&claim, book_id).await,
            Task::HashBookFiles { library_id } => self.hash_book_files(&claim, library_id).await,
            Task::ReparseFilenames { library_id } => {
                self.reparse_filenames(&claim, library_id).await
            }
            Task::RefreshBook { book_id } => self.analyze(&claim, book_id, true, false).await,
            Task::RefreshSeries { series_id } => {
                self.refresh_series(&claim, series_id, false).await
            }
            Task::RefreshSeriesWithArtwork { series_id } => {
                self.refresh_series(&claim, series_id, true).await
            }
            Task::EmptyTrash { library_id } => {
                let mut tx = self.pools.writer.begin().await?;
                claim.guard(&mut tx).await?;
                let events = empty_trash(&mut tx, library_id).await?;
                tx.commit().await?;
                self.events.publish_all(events);
                Ok(())
            }
            Task::RegenerateThumbnails {
                for_bigger_result_only,
            } => {
                let mut tx = self.pools.writer.begin().await?;
                claim.guard(&mut tx).await?;
                let ids: Vec<String> = sqlx::query_scalar(
                    "SELECT b.id FROM book b JOIN media m ON m.book_id=b.id
                     LEFT JOIN book_page p ON p.book_id=b.id AND p.page_number=1
                     JOIN library l ON l.id=b.library_id
                     WHERE b.deleted_at IS NULL AND l.unavailable_at IS NULL
                       AND m.status='READY' AND (EXISTS(SELECT 1 FROM epub_extension e WHERE e.book_id=m.book_id AND e.cover_name IS NOT NULL) OR (p.page_number=1 AND (m.media_type='application/pdf' OR (m.media_type IN ('application/epub+zip', 'application/zip', 'application/x-rar-compressed', 'application/x-rar-compressed; version=4', 'application/x-rar-compressed; version=5') AND p.file_size IS NOT NULL))))
                     ORDER BY b.id",
                ).fetch_all(&mut *tx).await?;
                for book_id in ids {
                    enqueue_in(
                        &mut tx,
                        &Task::RegenerateBookThumbnail {
                            book_id,
                            for_bigger_result_only: *for_bigger_result_only,
                        },
                        LOWEST_PRIORITY,
                    )
                    .await?;
                }
                tx.commit().await?;
                Ok(())
            }
            Task::RegenerateBookThumbnail { .. } => {
                anyhow::bail!("thumbnail rendering requires the server worker")
            }
            Task::ScanBlankPosters => {
                anyhow::bail!("blank poster scan requires the server worker")
            }
            Task::AnalyzeBookArt => {
                anyhow::bail!("book art analysis requires the server worker")
            }
        }
    }

    async fn scan(&self, claim: &Claim, id: &str, deep: bool) -> Result<()> {
        let mut snapshot_tx = self.pools.reader.begin().await?;
        let library = Library::get(&mut snapshot_tx, id).await?;
        snapshot_tx.commit().await?;
        let Some(library) = library else {
            return Ok(());
        };
        let snapshot = Snapshot::load(&self.pools.reader).await?;
        let mut reporter = self.running.start(id, self.events.clone());
        // Held until the writes below have ended.
        let (library, plan, _reporter) = match self
            .blocking(move || {
                let plan =
                    ScanPlan::build(&library, &snapshot, deep, &mut |step| reporter.report(step));
                Ok((library, plan, reporter))
            })
            .await
        {
            Ok(built) => built,
            Err(error) => {
                let mut tx = self.pools.writer.begin().await?;
                claim.guard(&mut tx).await?;
                sqlx::query("UPDATE library SET last_scan_status='FAILED' WHERE id=?")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                self.events.publish(Event::library(Change::Changed, id));
                return Err(error);
            }
        };
        let mut tx = self.pools.writer.begin().await?;
        claim.guard(&mut tx).await?;
        if !Library::get(&mut tx, id).await?.is_some_and(|current| {
            current.root == library.root
                && current.options == library.options
                && current.hash_koreader == library.hash_koreader
                && current.scan_require_marker == library.scan_require_marker
        }) {
            return Ok(());
        }
        let events = match plan {
            ScanPlan::Unavailable(error) => {
                tracing::warn!(library_id = id, %error, "library root unavailable");
                let changed = sqlx::query(
                    "UPDATE library
                     SET unavailable_at=COALESCE(unavailable_at, strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                         last_scan_status='FAILED'
                     WHERE id=?",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                if changed.rows_affected() != 0 {
                    vec![Event::library(Change::Changed, id)]
                } else {
                    Vec::new()
                }
            }
            ScanPlan::Available(scan) => {
                let events = apply_scan(&mut tx, &library, scan, &self.tsid).await?;
                if doujin_backfill_needed(&mut tx, id).await? {
                    enqueue_in(
                        &mut tx,
                        &Task::ReparseFilenames {
                            library_id: id.to_owned(),
                        },
                        LOW_PRIORITY,
                    )
                    .await?;
                }
                events
            }
        };
        tx.commit().await?;
        self.events.publish_all(events);
        Ok(())
    }

    async fn hash_koreader(&self, claim: &Claim, book_id: &str) -> Result<()> {
        let target: Option<(String, i64, String, i64)> = sqlx::query_as(
            "SELECT b.path,b.file_size,b.file_last_modified,b.archive_revision
             FROM book b JOIN library l ON l.id=b.library_id
             WHERE b.id=? AND b.deleted_at IS NULL AND b.file_hash_koreader=''
               AND l.hash_koreader AND l.unavailable_at IS NULL",
        )
        .bind(book_id)
        .fetch_optional(&self.pools.reader)
        .await?;
        let Some((path, size, modified, revision)) = target else {
            return Ok(());
        };
        let (path, modified, digest) = self
            .blocking(move || {
                let file_path = Path::new(&path);
                let size = u64::try_from(size)?;
                verify_file(file_path, size, &modified)?;
                let mut file = std::fs::File::open(file_path)?;
                let mut digest = Md5::new();
                let mut buffer = [0; 1024];
                // Kotlin's first shifted offset overflows to zero, then offsets grow by 4.
                for offset in std::iter::once(0).chain((0..=10).map(|index| 1024 << (2 * index))) {
                    let count = size.saturating_sub(offset).min(1024) as usize;
                    if count == 0 {
                        break;
                    }
                    file.seek(SeekFrom::Start(offset))?;
                    file.read_exact(&mut buffer[..count])?;
                    digest.update(&buffer[..count]);
                }
                verify_file(file_path, size, &modified)?;
                Ok((path, modified, format!("{:x}", digest.finalize())))
            })
            .await?;
        let mut tx = self.pools.writer.begin().await?;
        claim.guard(&mut tx).await?;
        sqlx::query(
            "UPDATE book SET file_hash_koreader=? WHERE id=? AND path=? AND file_size=?
             AND file_last_modified=? AND archive_revision=? AND deleted_at IS NULL
             AND file_hash_koreader='' AND library_id IN (
                 SELECT id FROM library WHERE hash_koreader AND unavailable_at IS NULL
             )",
        )
        .bind(digest)
        .bind(book_id)
        .bind(path)
        .bind(size)
        .bind(modified)
        .bind(revision)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn hash_book_files(&self, claim: &Claim, library_id: &str) -> Result<()> {
        const BATCH_SIZE: usize = 16;
        let _hash_guard = self.hash_lock.lock().await;
        let mut rows: Vec<(String, String, i64, String, i64)> = sqlx::query_as(
            "SELECT b.id,b.path,b.file_size,b.file_last_modified,b.archive_revision
             FROM book b JOIN library l ON l.id=b.library_id
             WHERE b.library_id=? AND b.deleted_at IS NULL AND b.file_hash=''
               AND l.hash_files AND l.unavailable_at IS NULL
             ORDER BY b.id LIMIT ?",
        )
        .bind(library_id)
        .bind((BATCH_SIZE + 1) as i64)
        .fetch_all(&self.pools.reader)
        .await?;

        if rows.is_empty() {
            return Ok(());
        }
        let has_more = rows.len() > BATCH_SIZE;
        rows.truncate(BATCH_SIZE);

        let mut preempted = false;
        let mut updated = 0usize;
        for (book_id, path, size, modified, revision) in rows {
            let higher_priority: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM job WHERE failed_at_ms IS NULL AND priority > ?
                 AND available_at_ms <= CAST(unixepoch('subsec') * 1000 AS INTEGER))",
            )
            .bind(claim.priority)
            .fetch_one(&self.pools.reader)
            .await?;
            if higher_priority {
                preempted = true;
                break;
            }
            tokio::task::yield_now().await;

            let hashed = self
                .blocking(move || {
                    let file_path = Path::new(&path);
                    let expected_size = u64::try_from(size)?;
                    if verify_file(file_path, expected_size, &modified).is_err() {
                        return Ok(None);
                    }
                    let Ok(digest) = komga_archive::hash_file(file_path) else {
                        return Ok(None);
                    };
                    if verify_file(file_path, expected_size, &modified).is_err() {
                        return Ok(None);
                    }
                    Ok(Some((path, modified, digest)))
                })
                .await?;
            let Some((path, modified, digest)) = hashed else {
                continue;
            };

            let mut tx = self.pools.writer.begin().await?;
            claim.guard(&mut tx).await?;
            let result = sqlx::query(
                "UPDATE book SET file_hash=? WHERE id=? AND path=? AND file_size=?
                 AND file_last_modified=? AND archive_revision=? AND deleted_at IS NULL
                 AND file_hash='' AND library_id IN (
                     SELECT id FROM library WHERE hash_files AND unavailable_at IS NULL
                 )",
            )
            .bind(digest)
            .bind(&book_id)
            .bind(&path)
            .bind(size)
            .bind(&modified)
            .bind(revision)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            if result.rows_affected() == 1 {
                updated += 1;
            }
        }

        if preempted || (has_more && updated > 0) {
            let mut tx = self.pools.writer.begin().await?;
            claim.guard(&mut tx).await?;
            enqueue_book_file_hashes(&mut tx, library_id).await?;
            tx.commit().await?;
        }
        Ok(())
    }

    async fn reparse_filenames(&self, claim: &Claim, library_id: &str) -> Result<()> {
        const BATCH_SIZE: usize = 32;
        let enabled: Option<bool> = sqlx::query_scalar(
            "SELECT parse_filename_metadata FROM library WHERE id = ? AND unavailable_at IS NULL",
        )
        .bind(library_id)
        .fetch_optional(&self.pools.reader)
        .await?;
        if !enabled.unwrap_or(false) {
            return Ok(());
        }
        let series_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM series WHERE library_id = ? AND deleted_at IS NULL ORDER BY id",
        )
        .bind(library_id)
        .fetch_all(&self.pools.reader)
        .await?;

        for batch in series_ids.chunks(BATCH_SIZE) {
            tokio::task::yield_now().await;
            let mut tx = self.pools.writer.begin().await?;
            claim.guard(&mut tx).await?;
            let mut events = Vec::new();
            for series_id in batch {
                events.extend(reparse_series_filenames(&mut tx, library_id, series_id).await?);
            }
            tx.commit().await?;
            self.events.publish_all(events);
        }
        Ok(())
    }

    async fn analyze(
        &self,
        claim: &Claim,
        book_id: &str,
        metadata_only: bool,
        force: bool,
    ) -> Result<()> {
        let Some(target) = AnalysisTarget::get(&self.pools, book_id).await? else {
            return Ok(());
        };
        if !metadata_only
            && !force
            && !matches!(
                target.status.as_deref(),
                None | Some("UNKNOWN" | "OUTDATED")
            )
        {
            // A process may have committed the book and died before acknowledging its job.
            if target.needs_koreader_hash {
                let mut tx = self.pools.writer.begin().await?;
                claim.guard(&mut tx).await?;
                enqueue_koreader_hash(&mut tx, book_id).await?;
                tx.commit().await?;
            }
            return Ok(());
        }
        let pdfium = self.pdfium.clone();
        let (target, result, artwork, isbn) = self
            .blocking(move || {
                let options = InspectOptions {
                    encoding: target
                        .archive_name_encoding
                        .parse()
                        .map_err(anyhow::Error::msg)?,
                    dimensions: !metadata_only && target.analyze_dimensions,
                    hash_pages: !metadata_only && target.hash_pages,
                };
                let path = Path::new(&target.path);
                let size = u64::try_from(target.file_size)?;
                verify_file(path, size, &target.file_last_modified)?;
                let result = inspect_with_pdf(path, options, None, &pdfium)
                    .with_context(|| format!("analyzing {}", path.display()))?;
                let isbn = if target.scan_barcode {
                    find_isbn(path, options.encoding, &result, &pdfium)?
                } else {
                    None
                };
                verify_file(path, size, &target.file_last_modified)?;
                let artwork = if metadata_only && target.import_local_artwork {
                    path.parent()
                        .map(|directory| find_artwork(directory, Some(&target.name)))
                        .transpose()?
                        .flatten()
                } else {
                    None
                };
                Ok((target, result, artwork, isbn))
            })
            .await?;

        let mut tx = self.pools.writer.begin().await?;
        claim.guard(&mut tx).await?;
        let current = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM book WHERE id=? AND path=? AND file_last_modified=?
             AND archive_revision=? AND file_size=? AND deleted_at IS NULL)",
        )
        .bind(book_id)
        .bind(&target.path)
        .bind(&target.file_last_modified)
        .bind(target.archive_revision)
        .bind(target.file_size)
        .fetch_one(&mut *tx)
        .await?;
        if !current {
            return Ok(());
        }
        // A forced refresh of a readable index replaces it only with a readable result.
        anyhow::ensure!(
            !force
                || target.status.as_deref() != Some("READY")
                || result.status == komga_archive::Status::Ready,
            "forced analysis could not refresh the readable index for book {book_id}: {}",
            result.status.as_str()
        );
        let mut events = if metadata_only {
            set_artwork(&mut tx, ArtworkTarget::Book, book_id, artwork.as_ref())
                .await?
                .into_iter()
                .collect()
        } else {
            let mut events = save_analysis(&mut tx, book_id, &target, &result).await?;
            events.extend(generated_thumbnail_event(&mut tx, book_id, None).await?);
            events
        };
        if target.needs_koreader_hash {
            enqueue_koreader_hash(&mut tx, book_id).await?;
        }
        events.extend(refresh_book(&mut tx, book_id, result.comic_info.as_deref(), isbn).await?);
        refresh_epub_book(
            &mut tx,
            book_id,
            result.epub.as_ref().map(|epub| &epub.metadata),
        )
        .await?;
        events.push(Event::book(
            Change::Changed,
            book_id,
            &target.series_id,
            &target.library_id,
        ));
        enqueue_in(
            &mut tx,
            &Task::RefreshSeries {
                series_id: target.series_id,
            },
            LOW_PRIORITY,
        )
        .await?;
        tx.commit().await?;
        self.events.publish_all(events);
        Ok(())
    }

    async fn refresh_series(&self, claim: &Claim, id: &str, artwork: bool) -> Result<()> {
        let target: Option<(String, bool, bool)> = sqlx::query_as(
            "SELECT s.path,l.import_local_artwork,l.import_mylar_series
             FROM series s JOIN library l ON l.id=s.library_id
             WHERE s.id=? AND s.deleted_at IS NULL AND NOT s.oneshot AND l.unavailable_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&self.pools.reader)
        .await?;
        let mut update = None;
        if let Some((path, local_artwork, import_mylar)) = target
            && (artwork || import_mylar)
        {
            update = Some(
                self.blocking(move || {
                    let directory = Path::new(&path);
                    let mylar = import_mylar.then(|| read_mylar_series(directory)).flatten();
                    let poster = if artwork && local_artwork {
                        find_artwork(directory, None)?
                    } else {
                        None
                    };
                    Ok((path, poster, mylar))
                })
                .await?,
            );
        }
        let mut tx = self.pools.writer.begin().await?;
        claim.guard(&mut tx).await?;
        let library: Option<String> =
            sqlx::query_scalar("SELECT library_id FROM series WHERE id=? AND deleted_at IS NULL")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        let mut events = Vec::new();
        let mut mylar = None;
        if let Some((path, poster, sidecar)) = update {
            let current: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM series s JOIN library l ON l.id=s.library_id
                 WHERE s.id=? AND s.path=? AND s.deleted_at IS NULL AND l.unavailable_at IS NULL)",
            )
            .bind(id)
            .bind(path)
            .fetch_one(&mut *tx)
            .await?;
            if current {
                mylar = sidecar;
            }
            if current && artwork {
                events.extend(
                    set_artwork(&mut tx, ArtworkTarget::Series, id, poster.as_ref()).await?,
                );
            }
        }
        events.extend(refresh_series(&mut tx, id, mylar.as_ref()).await?);
        if let Some(library) = library {
            events.push(Event::series(Change::Changed, id, &library));
        }
        tx.commit().await?;
        self.events.publish_all(events);
        Ok(())
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let io = Arc::clone(&self.io).acquire_owned().await?;
        let heavy = Arc::clone(self.heavy.semaphore()).acquire_owned().await?;
        tokio::task::spawn_blocking(move || {
            let (_io, _heavy) = (io, heavy);
            work()
        })
        .await?
    }
}

fn find_artwork(directory: &Path, book: Option<&str>) -> Result<Option<Artwork>> {
    let paths = std::fs::read_dir(directory)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| match book {
            Some(name) => LocalArtworkProvider::is_book_candidate(path, name),
            None => LocalArtworkProvider::is_series_candidate(path),
        });
    let artwork = inspect_artwork_paths(paths);
    Ok(match book {
        Some(name) => LocalArtworkProvider::book_cover(&artwork, name),
        None => LocalArtworkProvider::series_cover(&artwork),
    }
    .cloned())
}

#[derive(FromRow)]
struct AnalysisTarget {
    path: String,
    name: String,
    import_local_artwork: bool,
    scan_barcode: bool,
    file_size: i64,
    file_last_modified: String,
    series_id: String,
    library_id: String,
    archive_revision: i64,
    status: Option<String>,
    page_count: Option<i64>,
    archive_name_encoding: String,
    analyze_dimensions: bool,
    hash_pages: bool,
    needs_koreader_hash: bool,
}

impl AnalysisTarget {
    async fn get(pools: &DbPools, id: &str) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(
            "SELECT b.path,b.name,l.import_local_artwork,b.file_size,b.file_last_modified,b.series_id,b.library_id,b.archive_revision,
             m.status,m.page_count,l.archive_name_encoding,l.analyze_dimensions,l.hash_pages,
             (l.hash_koreader AND b.file_hash_koreader='') AS needs_koreader_hash,
             l.import_barcode_isbn AND NOT EXISTS(SELECT 1 FROM book_metadata WHERE book_id=b.id AND isbn_lock) AS scan_barcode
             FROM book b JOIN library l ON l.id=b.library_id LEFT JOIN media m ON m.book_id=b.id
             WHERE b.id=? AND b.deleted_at IS NULL AND l.unavailable_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&pools.reader)
        .await
    }
}

async fn save_analysis(
    db: &mut SqliteConnection,
    book_id: &str,
    target: &AnalysisTarget,
    result: &Inspection,
) -> Result<Vec<Event>> {
    save_archive_index(db, book_id, result).await?;
    let count = i64::try_from(result.page_count())?;
    let mut events = Vec::new();
    if target.status.as_deref() == Some("OUTDATED")
        && target.page_count.is_some_and(|old| old != count)
    {
        let users: Vec<String> = sqlx::query_scalar(
            "UPDATE read_progress SET page=CASE WHEN completed THEN ?1 ELSE 1 END,
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE book_id=?2 RETURNING user_id",
        )
        .bind(count.max(1))
        .bind(book_id)
        .fetch_all(&mut *db)
        .await?;
        events.extend(
            users
                .iter()
                .map(|user| Event::progress(book_id, user, false)),
        );
    }
    Ok(events)
}

pub async fn save_archive_index(
    db: &mut SqliteConnection,
    book_id: &str,
    result: &Inspection,
) -> Result<()> {
    let count = i64::try_from(result.page_count())?;
    let epub = result.epub.as_ref();
    let divina = epub.is_some() && !result.pages.is_empty();
    let kepub = epub.is_some_and(|analysis| analysis.kepub);
    sqlx::query(
        "INSERT INTO media(book_id,media_type,status,comment,page_count,epub_divina_compatible,epub_is_kepub)
         VALUES (?,?,?,?,?,?,?)
         ON CONFLICT(book_id) DO UPDATE SET media_type=excluded.media_type,status=excluded.status,
         comment=excluded.comment,page_count=excluded.page_count,epub_divina_compatible=excluded.epub_divina_compatible,
         epub_is_kepub=excluded.epub_is_kepub,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
    ).bind(book_id).bind(result.media_type).bind(result.status.as_str()).bind(&result.comment)
     .bind(count).bind(divina).bind(kepub).execute(&mut *db).await?;

    sqlx::query("DELETE FROM book_page WHERE book_id=?")
        .bind(book_id)
        .execute(&mut *db)
        .await?;
    // The page rows carried the art results, so the book has to be sampled again.
    sqlx::query("DELETE FROM book_art_scan WHERE book_id=?")
        .bind(book_id)
        .execute(&mut *db)
        .await?;
    let is_pdf = result.media_type == Some(komga_archive::pdf::MIME);
    for (i, chunk) in result.pages.chunks(80).enumerate() {
        let mut query = QueryBuilder::<Sqlite>::new(
            "INSERT INTO book_page(book_id,page_number,file_name,media_type,width,height,
             file_size,file_hash,hash_version,archive_entry_index,archive_raw_name) ",
        );
        query.push_values(chunk.iter().enumerate(), |mut row, (offset, page)| {
            row.push_bind(book_id)
                .push_bind((i * 80 + offset + 1) as i64)
                .push_bind(&page.name)
                .push_bind(page.image.media_type)
                .push_bind(page.width.map(i64::from))
                .push_bind(page.height.map(i64::from))
                .push_bind((!is_pdf).then_some(page.size as i64))
                .push_bind(page.hash.as_deref().unwrap_or(""))
                .push_bind(page.hash.as_ref().map(|_| PAGE_HASH_VERSION))
                .push_bind((!is_pdf).then_some(page.index as i64))
                .push_bind((!is_pdf).then_some(&page.raw_name));
        });
        query.build().execute(&mut *db).await?;
    }

    sqlx::query("DELETE FROM media_file WHERE book_id=?")
        .bind(book_id)
        .execute(&mut *db)
        .await?;
    for chunk in result.other_entries.chunks(160) {
        let mut query = QueryBuilder::<Sqlite>::new(
            "INSERT INTO media_file(book_id,archive_entry_index,archive_raw_name,file_name,file_size) ",
        );
        query.push_values(chunk, |mut row, file| {
            row.push_bind(book_id)
                .push_bind(file.index as i64)
                .push_bind(&file.raw_name)
                .push_bind(&file.name)
                .push_bind(file.size as i64);
        });
        query.build().execute(&mut *db).await?;
    }
    sqlx::query("DELETE FROM epub_extension WHERE book_id=?")
        .bind(book_id)
        .execute(&mut *db)
        .await?;
    if let Some(epub) = epub {
        sqlx::query("INSERT INTO epub_extension(book_id,payload,cover_name) VALUES (?,?,?)")
            .bind(book_id)
            .bind(serde_json::to_string(&epub.extension)?)
            .bind(&epub.cover)
            .execute(&mut *db)
            .await?;
        for (i, chunk) in epub.resources.chunks(100).enumerate() {
            let mut query = QueryBuilder::<Sqlite>::new(
                "INSERT INTO epub_resource(book_id,ordinal,file_name,media_type,file_size,spine) ",
            );
            query.push_values(chunk.iter().enumerate(), |mut row, (offset, resource)| {
                row.push_bind(book_id)
                    .push_bind((i * 100 + offset) as i64)
                    .push_bind(&resource.entry.name)
                    .push_bind(&resource.media_type)
                    .push_bind(resource.entry.size as i64)
                    .push_bind(resource.spine);
            });
            query.build().execute(&mut *db).await?;
        }
    }
    sqlx::query(
        "UPDATE book SET archive_revision=archive_revision+1,
         poster_status=NULL,poster_luma_stddev=NULL,poster_error=NULL,poster_checked_revision=NULL
         WHERE id=?",
    )
    .bind(book_id)
    .execute(&mut *db)
    .await?;
    Ok(())
}
