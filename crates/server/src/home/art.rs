use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use axum::{
    Extension, Json,
    extract::{Query, State},
};
use chrono::{Datelike, Local, NaiveDate, Timelike};
use komga_core::AuthUser;
use komga_imaging::{ART_MAX_PAGE_BYTES, ImageError};
use komga_jobs::{BACKGROUND_PRIORITY, Claim, Task, enqueue_in};
use komga_scanner::check_scan_marker;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Sqlite};
use tokio::sync::watch;

use crate::{
    compat::{bad_request, db_error},
    error::ApiError,
    images::ImageRouteError,
    m5_personal::personal_scope,
    state::AppState,
};

pub const ART_SCAN_VERSION: i64 = 1;
const MAX_SAMPLE_PAGES: usize = 8;
const ART_BATCH_BOOKS: i64 = 20;
const STARTUP_DELAY: Duration = Duration::from_secs(120);
const HOURLY_CHECK_INTERVAL: Duration = Duration::from_secs(3600);
const YIELD_POLL_INTERVAL: Duration = Duration::from_millis(50);
const DUTY_SLEEP_SLICE: Duration = Duration::from_millis(100);
const POOL_SCAN_WINDOW: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageCandidate {
    pub page_number: u32,
    pub media_type: String,
    pub file_size: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
}

pub fn is_analyzable_image_media_type(media_type: &str) -> bool {
    let mt = media_type.trim();
    mt.to_ascii_lowercase().starts_with("image/") && !mt.eq_ignore_ascii_case("image/svg+xml")
}

pub fn is_wide_dimensions(width: Option<i64>, height: Option<i64>) -> bool {
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => w.saturating_mul(5) > h.saturating_mul(6),
        _ => false,
    }
}

/// Select up to 8 sample pages per book:
/// - Pages 2..=4
/// - Up to 3 evenly spaced wide pages (`width > height * 1.2`)
/// - 1 page near 2/3 of the book
///
/// Skips page 1, pages > 16 MB, and non-image pages.
pub fn select_sample_pages(pages: &[PageCandidate]) -> Vec<u32> {
    let total_pages = pages.iter().map(|p| p.page_number).max().unwrap_or(0);
    let max_bytes = i64::try_from(ART_MAX_PAGE_BYTES).unwrap_or(i64::MAX);

    let mut eligible: Vec<&PageCandidate> = pages
        .iter()
        .filter(|p| {
            p.page_number > 1
                && is_analyzable_image_media_type(&p.media_type)
                && !p.file_size.is_some_and(|sz| sz < 0 || sz > max_bytes)
        })
        .collect();
    eligible.sort_by_key(|p| p.page_number);

    if eligible.is_empty() {
        return Vec::new();
    }

    let mut selected = BTreeSet::new();

    for p in &eligible {
        if (2..=4).contains(&p.page_number) {
            selected.insert(p.page_number);
        }
    }

    let wide: Vec<u32> = eligible
        .iter()
        .filter(|p| is_wide_dimensions(p.width, p.height))
        .map(|p| p.page_number)
        .collect();
    if wide.len() <= 3 {
        selected.extend(wide);
    } else {
        let last = wide.len() - 1;
        selected.insert(wide[0]);
        selected.insert(wide[last / 2]);
        selected.insert(wide[last]);
    }

    let target = (u64::from(total_pages) * 2).div_ceil(3) as u32;
    if let Some(two_thirds) = eligible
        .iter()
        .min_by_key(|p| (p.page_number.abs_diff(target), p.page_number))
    {
        selected.insert(two_thirds.page_number);
    }

    selected.into_iter().take(MAX_SAMPLE_PAGES).collect()
}

fn now_local_hms() -> (u8, u8, u8) {
    let t = Local::now().time();
    (t.hour() as u8, t.minute() as u8, t.second() as u8)
}

fn now_local_hm() -> (u8, u8) {
    let (h, m, _) = now_local_hms();
    (h, m)
}

#[derive(Debug, FromRow)]
struct PendingBookRow {
    id: String,
    file_size: i64,
    file_fingerprint: String,
    was_scanned: bool,
    marker_root: Option<String>,
}

#[derive(Debug, FromRow)]
struct CandidatePageRow {
    page_number: i64,
    media_type: String,
    file_size: Option<i64>,
    width: Option<i64>,
    height: Option<i64>,
}

async fn has_pending_art_books(state: &AppState) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1
             FROM book b
             JOIN series s ON s.id = b.series_id
             JOIN library l ON l.id = b.library_id
             JOIN media m ON m.book_id = b.id
             LEFT JOIN book_art_scan bas ON bas.book_id = b.id
             WHERE b.deleted_at IS NULL
               AND s.deleted_at IS NULL
               AND l.unavailable_at IS NULL
               AND m.status = 'READY'
               AND (
                   bas.book_id IS NULL
                   OR bas.file_size <> b.file_size
                   OR bas.file_fingerprint <> b.file_fingerprint
                   OR bas.version <> ?
               )
         )",
    )
    .bind(ART_SCAN_VERSION)
    .fetch_one(&state.pools.reader)
    .await
}

pub async fn schedule_if_needed(state: &AppState) {
    if !state.config.art.enabled {
        return;
    }
    let (hour, minute) = now_local_hm();
    if !state.config.art.is_in_window_hm(hour, minute) {
        return;
    }
    match has_pending_art_books(state).await {
        Ok(true) => {
            if let Err(error) = state
                .jobs
                .enqueue(&Task::AnalyzeBookArt, BACKGROUND_PRIORITY)
                .await
            {
                tracing::warn!(%error, "failed to enqueue AnalyzeBookArt");
            }
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(%error, "failed to check pending books for AnalyzeBookArt");
        }
    }
}

pub async fn run_scheduler(state: AppState, mut shutdown: watch::Receiver<bool>) {
    if !state.config.art.enabled {
        return;
    }
    if sleep_until_shutdown(STARTUP_DELAY, &mut shutdown).await {
        return;
    }
    loop {
        if *shutdown.borrow() {
            return;
        }
        let (hour, minute, second) = now_local_hms();
        let wait = if state.config.art.is_in_window_hm(hour, minute) {
            schedule_if_needed(&state).await;
            HOURLY_CHECK_INTERVAL
        } else if let Ok(Some(window)) = state.config.art.parsed_window() {
            window
                .duration_until_open_hms(hour, minute, second)
                .saturating_add(Duration::from_secs(1))
                .min(HOURLY_CHECK_INTERVAL)
        } else {
            HOURLY_CHECK_INTERVAL
        };
        if sleep_until_shutdown(wait, &mut shutdown).await {
            return;
        }
    }
}

async fn sleep_until_shutdown(duration: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    if *shutdown.borrow() {
        return true;
    }
    if duration.is_zero() {
        return false;
    }
    tokio::select! {
        biased;
        res = shutdown.changed() => res.is_err() || *shutdown.borrow(),
        _ = tokio::time::sleep(duration) => *shutdown.borrow(),
    }
}

async fn has_higher_priority_job(state: &AppState, current_priority: i32) -> anyhow::Result<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM job
             WHERE failed_at_ms IS NULL
               AND priority > ?
               AND available_at_ms <= CAST(unixepoch('subsec') * 1000 AS INTEGER)
         )",
    )
    .bind(current_priority)
    .fetch_one(&state.pools.reader)
    .await?;
    Ok(exists)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PauseReason {
    Continue,
    Shutdown,
    WindowClosed,
    Preempted,
}

async fn check_yield_gate<F>(
    state: &AppState,
    claim_priority: i32,
    shutdown: &mut watch::Receiver<bool>,
    clock: &mut F,
) -> anyhow::Result<PauseReason>
where
    F: FnMut() -> (u8, u8),
{
    loop {
        if *shutdown.borrow() {
            return Ok(PauseReason::Shutdown);
        }
        let (h, m) = clock();
        if !state.config.art.enabled || !state.config.art.is_in_window_hm(h, m) {
            return Ok(PauseReason::WindowClosed);
        }
        if has_higher_priority_job(state, claim_priority).await? {
            return Ok(PauseReason::Preempted);
        }
        let image_busy = state.imaging.has_pending_image_requests().await;
        let mem_busy = state.memory_gate.is_over_threshold() && !state.memory_gate.is_closed();
        if !image_busy && !mem_busy {
            return Ok(PauseReason::Continue);
        }
        if sleep_until_shutdown(YIELD_POLL_INTERVAL, shutdown).await {
            return Ok(PauseReason::Shutdown);
        }
    }
}

async fn duty_pause<F>(
    state: &AppState,
    claim_priority: i32,
    elapsed: Duration,
    shutdown: &mut watch::Receiver<bool>,
    clock: &mut F,
) -> anyhow::Result<PauseReason>
where
    F: FnMut() -> (u8, u8),
{
    let mut remaining = state.config.art.duty_sleep(elapsed);
    while !remaining.is_zero() {
        let step = remaining.min(DUTY_SLEEP_SLICE);
        if sleep_until_shutdown(step, shutdown).await {
            return Ok(PauseReason::Shutdown);
        }
        remaining = remaining.saturating_sub(step);
        let (h, m) = clock();
        if !state.config.art.enabled || !state.config.art.is_in_window_hm(h, m) {
            return Ok(PauseReason::WindowClosed);
        }
        if has_higher_priority_job(state, claim_priority).await? {
            return Ok(PauseReason::Preempted);
        }
    }
    Ok(PauseReason::Continue)
}

pub async fn run_analyze_book_art(state: &AppState, claim: &Claim) -> anyhow::Result<()> {
    run_analyze_book_art_with_clock(state, claim, now_local_hm).await
}

pub async fn run_analyze_book_art_at(
    state: &AppState,
    claim: &Claim,
    local_hm: (u8, u8),
) -> anyhow::Result<()> {
    run_analyze_book_art_with_clock(state, claim, move || local_hm).await
}

async fn run_analyze_book_art_with_clock<F>(
    state: &AppState,
    claim: &Claim,
    mut clock: F,
) -> anyhow::Result<()>
where
    F: FnMut() -> (u8, u8),
{
    let mut shutdown = state.shutdown_receiver();
    if *shutdown.borrow() {
        return Ok(());
    }
    let (h, m) = clock();
    if !state.config.art.enabled || !state.config.art.is_in_window_hm(h, m) {
        return Ok(());
    }

    // An unmounted library must not have its books recorded as sampled.
    let libraries: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT id, root, scan_require_marker FROM library WHERE unavailable_at IS NULL",
    )
    .fetch_all(&state.pools.reader)
    .await?;
    let reachable = tokio::task::spawn_blocking(move || {
        libraries
            .into_iter()
            .filter(|(_, root, require_marker)| {
                let root = Path::new(root);
                root.try_exists().unwrap_or(false)
                    && check_scan_marker(root, *require_marker).is_ok()
            })
            .map(|(id, _, _)| id)
            .collect::<Vec<_>>()
    })
    .await?;
    let reachable = serde_json::to_string(&reachable)?;

    let mut books: Vec<PendingBookRow> = sqlx::query_as(
        "SELECT b.id,
                b.file_size,
                b.file_fingerprint,
                (bas.book_id IS NOT NULL) AS was_scanned,
                CASE WHEN l.scan_require_marker THEN l.root END AS marker_root
         FROM book b
         JOIN series s ON s.id = b.series_id
         JOIN library l ON l.id = b.library_id
         JOIN media m ON m.book_id = b.id
         LEFT JOIN book_art_scan bas ON bas.book_id = b.id
         WHERE b.deleted_at IS NULL
           AND s.deleted_at IS NULL
           AND l.id IN (SELECT value FROM json_each(?))
           AND m.status = 'READY'
           AND (
               bas.book_id IS NULL
               OR bas.file_size <> b.file_size
               OR bas.file_fingerprint <> b.file_fingerprint
               OR bas.version <> ?
           )
         ORDER BY b.id
         LIMIT ?",
    )
    .bind(&reachable)
    .bind(ART_SCAN_VERSION)
    .bind(ART_BATCH_BOOKS + 1)
    .fetch_all(&state.pools.reader)
    .await?;

    let has_more = books.len() > ART_BATCH_BOOKS as usize;
    books.truncate(ART_BATCH_BOOKS as usize);

    let mut stop_reason = PauseReason::Continue;

    for book in books {
        let page_rows: Vec<CandidatePageRow> = sqlx::query_as(
            "SELECT page_number, media_type, file_size, width, height
             FROM book_page
             WHERE book_id = ?
             ORDER BY page_number",
        )
        .bind(&book.id)
        .fetch_all(&state.pools.reader)
        .await?;

        let candidates: Vec<PageCandidate> = page_rows
            .into_iter()
            .filter_map(|r| {
                u32::try_from(r.page_number)
                    .ok()
                    .map(|page_number| PageCandidate {
                        page_number,
                        media_type: r.media_type,
                        file_size: r.file_size,
                        width: r.width,
                        height: r.height,
                    })
            })
            .collect();
        let sample_pages = select_sample_pages(&candidates);

        let mut page_results: Vec<(u32, bool, bool)> = Vec::with_capacity(sample_pages.len());
        let mut renderer_unavailable = false;

        for page_number in sample_pages {
            let pause = check_yield_gate(state, claim.priority, &mut shutdown, &mut clock).await?;
            if pause != PauseReason::Continue {
                stop_reason = pause;
                break;
            }

            let started = Instant::now();
            let picture = match crate::images::book_page(state, &book.id, page_number).await {
                Ok(pic) => Some(pic),
                Err(ImageRouteError::Image(error)) => {
                    tracing::debug!(book_id = %book.id, page_number, %error, "skipping unreadable art page");
                    None
                }
                Err(ImageRouteError::Api(error)) => {
                    tracing::debug!(book_id = %book.id, page_number, ?error, "skipping unavailable art page");
                    None
                }
            };

            if let Some(pic) = picture {
                match state.imaging.analyze_page_art(pic).await {
                    Ok(metrics) => {
                        page_results.push((page_number, metrics.is_color, metrics.is_ad_suspect));
                    }
                    Err(ImageError::RendererUnavailable(err)) => {
                        tracing::warn!(error = %err, "libvips unavailable for art analysis");
                        renderer_unavailable = true;
                        break;
                    }
                    Err(error) => {
                        // Treat decode / limit errors as unscanned without failing or retrying endlessly.
                        tracing::debug!(book_id = %book.id, page_number, %error, "art page decode failed; leaving NULL");
                    }
                }
            }

            let elapsed = started.elapsed();
            let pause =
                duty_pause(state, claim.priority, elapsed, &mut shutdown, &mut clock).await?;
            if pause != PauseReason::Continue {
                stop_reason = pause;
                break;
            }
        }

        if renderer_unavailable || stop_reason != PauseReason::Continue {
            break;
        }
        if let Some(root) = book.marker_root
            && !tokio::task::spawn_blocking(move || {
                check_scan_marker(Path::new(&root), true).is_ok()
            })
            .await?
        {
            continue;
        }

        let mut tx = state.pools.writer.begin().await?;
        claim.guard(&mut tx).await?;
        if book.was_scanned {
            sqlx::query(
                "UPDATE book_page SET is_color = NULL, is_ad_suspect = NULL WHERE book_id = ?",
            )
            .bind(&book.id)
            .execute(&mut *tx)
            .await?;
        }
        for (page_number, is_color, is_ad_suspect) in page_results {
            sqlx::query(
                "UPDATE book_page SET is_color = ?, is_ad_suspect = ?
                 WHERE book_id = ? AND page_number = ?",
            )
            .bind(i64::from(is_color))
            .bind(i64::from(is_ad_suspect))
            .bind(&book.id)
            .bind(i64::from(page_number))
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO book_art_scan(book_id, file_size, file_fingerprint, scanned_at, version)
             VALUES (?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?)
             ON CONFLICT(book_id) DO UPDATE SET
                 file_size = excluded.file_size,
                 file_fingerprint = excluded.file_fingerprint,
                 scanned_at = excluded.scanned_at,
                 version = excluded.version",
        )
        .bind(&book.id)
        .bind(book.file_size)
        .bind(&book.file_fingerprint)
        .bind(ART_SCAN_VERSION)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }

    let should_requeue =
        stop_reason == PauseReason::Preempted || (has_more && stop_reason == PauseReason::Continue);
    if should_requeue {
        let mut tx = state.pools.writer.begin().await?;
        claim.guard(&mut tx).await?;
        enqueue_in(&mut tx, &Task::AnalyzeBookArt, BACKGROUND_PRIORITY).await?;
        tx.commit().await?;
    }

    Ok(())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct HomeArtParams {
    day: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtItem {
    book_id: String,
    series_id: String,
    page: i64,
    width: Option<i64>,
    height: Option<i64>,
    is_color: bool,
    kind: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HomeArtResponse {
    lead: Option<ArtItem>,
    pool: Vec<ArtItem>,
}

#[derive(Debug, Clone, FromRow)]
struct ArtRow {
    book_id: String,
    series_id: String,
    page: i64,
    width: Option<i64>,
    height: Option<i64>,
    is_color: i64,
}

impl ArtRow {
    fn into_item(self) -> ArtItem {
        let kind = if is_wide_dimensions(self.width, self.height) {
            "wide"
        } else {
            "page"
        };
        ArtItem {
            book_id: self.book_id,
            series_id: self.series_id,
            page: self.page,
            width: self.width,
            height: self.height,
            is_color: self.is_color != 0,
            kind,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ArtBucket {
    ColorAll,
    ColorWide,
    ColorSingle,
    GrayWide,
}

impl ArtBucket {
    fn label(self) -> &'static str {
        match self {
            Self::ColorAll => "ca",
            Self::ColorWide => "cw",
            Self::ColorSingle => "cs",
            Self::GrayWide => "gw",
        }
    }

    fn predicate(self) -> &'static str {
        match self {
            Self::ColorAll => "bp.is_color = 1",
            Self::ColorWide => {
                "bp.is_color = 1 AND bp.width IS NOT NULL AND bp.height IS NOT NULL AND bp.height > 0 AND bp.width * 5 > bp.height * 6"
            }
            Self::ColorSingle => {
                "bp.is_color = 1 AND NOT (bp.width IS NOT NULL AND bp.height IS NOT NULL AND bp.height > 0 AND bp.width * 5 > bp.height * 6)"
            }
            Self::GrayWide => {
                "bp.is_color = 0 AND bp.width IS NOT NULL AND bp.height IS NOT NULL AND bp.height > 0 AND bp.width * 5 > bp.height * 6"
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ReadFilter {
    Unread,
    Read,
}

impl ReadFilter {
    fn label(self) -> &'static str {
        match self {
            Self::Unread => "u",
            Self::Read => "r",
        }
    }
}

fn fnv1a_64(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for part in parts {
        for &b in *part {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn build_art_base_query<'a>(
    user: &'a AuthUser,
    bucket: ArtBucket,
    read_filter: ReadFilter,
    select_expr: &str,
) -> QueryBuilder<'a, Sqlite> {
    let mut q = personal_scope(user, false);
    q.push(" SELECT ")
        .push(select_expr)
        .push(
            " FROM book_page bp
              CROSS JOIN book b ON b.id = bp.book_id
              CROSS JOIN media m ON m.book_id = b.id
              CROSS JOIN library l ON l.id = b.library_id
              WHERE ",
        )
        .push(bucket.predicate())
        .push(" AND COALESCE(bp.is_ad_suspect, 0) = 0")
        .push(" AND bp.book_id IN (SELECT id FROM personal_books)")
        .push(" AND +m.status = 'READY'")
        .push(" AND l.unavailable_at IS NULL");
    match read_filter {
        ReadFilter::Unread => {
            q.push(" AND NOT EXISTS (SELECT 1 FROM read_progress rp WHERE rp.user_id = ")
                .push_bind(&user.id)
                .push(" AND rp.book_id = bp.book_id)");
        }
        ReadFilter::Read => {
            q.push(" AND EXISTS (SELECT 1 FROM read_progress rp WHERE rp.user_id = ")
                .push_bind(&user.id)
                .push(" AND rp.book_id = bp.book_id)");
        }
    }
    q
}

async fn fetch_slice(
    state: &AppState,
    user: &AuthUser,
    bucket: ArtBucket,
    read_filter: ReadFilter,
    limit: usize,
    offset: usize,
) -> Result<Vec<ArtRow>, ApiError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut q = build_art_base_query(
        user,
        bucket,
        read_filter,
        "bp.book_id, b.series_id, bp.page_number AS page, bp.width, bp.height, bp.is_color",
    );
    q.push(" ORDER BY bp.book_id ASC, bp.page_number ASC LIMIT ")
        .push_bind(limit as i64)
        .push(" OFFSET ")
        .push_bind(offset as i64);
    q.build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)
}

async fn fetch_series_grouped_slice(
    state: &AppState,
    user: &AuthUser,
    bucket: ArtBucket,
    read_filter: ReadFilter,
    limit: usize,
    offset: usize,
) -> Result<Vec<ArtRow>, ApiError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut q = build_art_base_query(
        user,
        bucket,
        read_filter,
        "bp.book_id, b.series_id, bp.page_number AS page, bp.width, bp.height, bp.is_color",
    );
    q.push(" GROUP BY b.series_id ORDER BY b.series_id ASC LIMIT ")
        .push_bind(limit as i64)
        .push(" OFFSET ")
        .push_bind(offset as i64);
    q.build_query_as()
        .fetch_all(&state.pools.reader)
        .await
        .map_err(db_error)
}

fn daily_start(user_id: &str, day_num: u64, tag: &str, total: usize, stride: usize) -> usize {
    if total <= 1 {
        return 0;
    }
    let seed = fnv1a_64(&[user_id.as_bytes(), tag.as_bytes()]);
    let t = total as u64;
    let step = (stride as u64) % t;
    ((seed % t + (day_num % t).wrapping_mul(step)) % t) as usize
}

#[derive(Debug, Clone, Copy, Default)]
struct ColorCounts {
    cw_unread: usize,
    cw_read: usize,
    cs_unread: usize,
    cs_read: usize,
}

async fn count_color_buckets(state: &AppState, user: &AuthUser) -> Result<ColorCounts, ApiError> {
    let mut q = personal_scope(user, false);
    q.push(
        " SELECT
            COALESCE(SUM(CASE WHEN is_wide AND unread THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN is_wide AND NOT unread THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN NOT is_wide AND unread THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN NOT is_wide AND NOT unread THEN 1 ELSE 0 END), 0)
          FROM (
            SELECT
              (bp.width IS NOT NULL AND bp.height IS NOT NULL AND bp.height > 0 AND bp.width * 5 > bp.height * 6) AS is_wide,
              NOT EXISTS (SELECT 1 FROM read_progress rp WHERE rp.user_id = ",
    )
    .push_bind(&user.id)
    .push(
        " AND rp.book_id = bp.book_id) AS unread
            FROM book_page bp
            CROSS JOIN book b ON b.id = bp.book_id
            CROSS JOIN media m ON m.book_id = b.id
            CROSS JOIN library l ON l.id = b.library_id
            WHERE bp.is_color = 1
              AND COALESCE(bp.is_ad_suspect, 0) = 0
              AND bp.book_id IN (SELECT id FROM personal_books)
              AND +m.status = 'READY'
              AND l.unavailable_at IS NULL
          )",
    );
    let (cw_u, cw_r, cs_u, cs_r): (i64, i64, i64, i64) = q
        .build_query_as()
        .fetch_one(&state.pools.reader)
        .await
        .map_err(db_error)?;
    Ok(ColorCounts {
        cw_unread: usize::try_from(cw_u.max(0)).unwrap_or(0),
        cw_read: usize::try_from(cw_r.max(0)).unwrap_or(0),
        cs_unread: usize::try_from(cs_u.max(0)).unwrap_or(0),
        cs_read: usize::try_from(cs_r.max(0)).unwrap_or(0),
    })
}

fn sort_and_dedup_rows(
    mut rows: Vec<ArtRow>,
    user_id: &str,
    day_str: &str,
    tag: &str,
    needed: usize,
    used_series: &HashSet<String>,
) -> Vec<ArtItem> {
    rows.sort_by(|a, b| {
        let ha = fnv1a_64(&[
            user_id.as_bytes(),
            day_str.as_bytes(),
            tag.as_bytes(),
            a.book_id.as_bytes(),
            &a.page.to_be_bytes(),
        ]);
        let hb = fnv1a_64(&[
            user_id.as_bytes(),
            day_str.as_bytes(),
            tag.as_bytes(),
            b.book_id.as_bytes(),
            &b.page.to_be_bytes(),
        ]);
        ha.cmp(&hb)
            .then_with(|| a.book_id.cmp(&b.book_id))
            .then_with(|| a.page.cmp(&b.page))
    });

    let mut local_series: HashSet<String> = used_series.clone();
    let mut picked = Vec::with_capacity(needed);
    for row in rows {
        if local_series.insert(row.series_id.clone()) {
            picked.push(row.into_item());
            if picked.len() >= needed {
                break;
            }
        }
    }
    picked
}

#[derive(Clone, Copy)]
struct PickCtx<'a> {
    state: &'a AppState,
    user: &'a AuthUser,
    day: NaiveDate,
    day_str: &'a str,
}

async fn fetch_bounded_window(
    ctx: PickCtx<'_>,
    bucket: ArtBucket,
    read_filter: ReadFilter,
    total: usize,
    tag: &str,
) -> Result<Vec<ArtRow>, ApiError> {
    if total == 0 {
        return Ok(Vec::new());
    }
    let day_num = u64::from(ctx.day.num_days_from_ce().unsigned_abs());
    let window = POOL_SCAN_WINDOW.min(total);
    let stride = if total <= POOL_SCAN_WINDOW {
        1
    } else {
        (total / 7).max(17) | 1
    };
    let start = daily_start(&ctx.user.id, day_num, tag, total, stride);

    let first_len = window.min(total - start);
    let mut rows = fetch_slice(ctx.state, ctx.user, bucket, read_filter, first_len, start).await?;
    if rows.len() < window {
        let rem = window - rows.len();
        let wrap = fetch_slice(ctx.state, ctx.user, bucket, read_filter, rem, 0).await?;
        rows.extend(wrap);
    }
    Ok(rows)
}

async fn pick_candidates_with_total(
    ctx: PickCtx<'_>,
    bucket: ArtBucket,
    read_filter: ReadFilter,
    total: usize,
    needed: usize,
    used_series: &HashSet<String>,
) -> Result<Vec<ArtItem>, ApiError> {
    if needed == 0 || total == 0 {
        return Ok(Vec::new());
    }
    let day_num = u64::from(ctx.day.num_days_from_ce().unsigned_abs());
    let tag = format!("{}:{}", bucket.label(), read_filter.label());
    let window = POOL_SCAN_WINDOW.min(total);
    let rows = fetch_bounded_window(ctx, bucket, read_filter, total, &tag).await?;
    let mut picked =
        sort_and_dedup_rows(rows, &ctx.user.id, ctx.day_str, &tag, needed, used_series);

    // Fallback when a huge single series fills the bounded page window.
    if total > window && picked.len() < needed {
        let mut local_series: HashSet<String> = used_series.clone();
        for item in &picked {
            local_series.insert(item.series_id.clone());
        }
        let series_total_i64: i64 =
            build_art_base_query(ctx.user, bucket, read_filter, "COUNT(DISTINCT b.series_id)")
                .build_query_scalar()
                .fetch_one(&ctx.state.pools.reader)
                .await
                .map_err(db_error)?;
        let series_total = usize::try_from(series_total_i64.max(0)).unwrap_or(0);
        if series_total > 0 {
            let fetch_n = (needed * 2 + local_series.len())
                .min(series_total)
                .min(POOL_SCAN_WINDOW);
            let s_stride = if series_total <= fetch_n {
                1
            } else {
                (series_total / 5).max(3) | 1
            };
            let s_start = daily_start(
                &ctx.user.id,
                day_num,
                &format!("{tag}:s"),
                series_total,
                s_stride,
            );
            let s_first = fetch_n.min(series_total - s_start);
            let mut s_rows = fetch_series_grouped_slice(
                ctx.state,
                ctx.user,
                bucket,
                read_filter,
                s_first,
                s_start,
            )
            .await?;
            if s_rows.len() < fetch_n {
                let rem = fetch_n - s_rows.len();
                let wrap =
                    fetch_series_grouped_slice(ctx.state, ctx.user, bucket, read_filter, rem, 0)
                        .await?;
                s_rows.extend(wrap);
            }
            s_rows.sort_by(|a, b| {
                let ha = fnv1a_64(&[
                    ctx.user.id.as_bytes(),
                    ctx.day_str.as_bytes(),
                    tag.as_bytes(),
                    a.series_id.as_bytes(),
                ]);
                let hb = fnv1a_64(&[
                    ctx.user.id.as_bytes(),
                    ctx.day_str.as_bytes(),
                    tag.as_bytes(),
                    b.series_id.as_bytes(),
                ]);
                ha.cmp(&hb).then_with(|| a.series_id.cmp(&b.series_id))
            });
            for row in s_rows {
                if local_series.insert(row.series_id.clone()) {
                    picked.push(row.into_item());
                    if picked.len() >= needed {
                        break;
                    }
                }
            }
        }
    }

    Ok(picked)
}

async fn pick_candidates(
    ctx: PickCtx<'_>,
    bucket: ArtBucket,
    read_filter: ReadFilter,
    needed: usize,
    used_series: &HashSet<String>,
) -> Result<Vec<ArtItem>, ApiError> {
    if needed == 0 {
        return Ok(Vec::new());
    }
    let total_i64: i64 = build_art_base_query(ctx.user, bucket, read_filter, "COUNT(*)")
        .build_query_scalar()
        .fetch_one(&ctx.state.pools.reader)
        .await
        .map_err(db_error)?;
    let total = usize::try_from(total_i64.max(0)).unwrap_or(0);
    pick_candidates_with_total(ctx, bucket, read_filter, total, needed, used_series).await
}

fn merge_interleaved(
    primary: Vec<ArtItem>,
    secondary: Vec<ArtItem>,
    limit: usize,
    used_series: &mut HashSet<String>,
    out: &mut Vec<ArtItem>,
) {
    let mut i = 0;
    let mut j = 0;
    let mut take_primary = true;
    while out.len() < limit && (i < primary.len() || j < secondary.len()) {
        let candidate = if take_primary {
            if i < primary.len() {
                let item = &primary[i];
                i += 1;
                take_primary = false;
                Some(item)
            } else if j < secondary.len() {
                let item = &secondary[j];
                j += 1;
                take_primary = true;
                Some(item)
            } else {
                None
            }
        } else if j < secondary.len() {
            let item = &secondary[j];
            j += 1;
            take_primary = true;
            Some(item)
        } else if i < primary.len() {
            let item = &primary[i];
            i += 1;
            take_primary = false;
            Some(item)
        } else {
            None
        };

        if let Some(item) = candidate
            && used_series.insert(item.series_id.clone())
        {
            out.push(item.clone());
        }
    }
}

pub(crate) async fn get_home_art(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<HomeArtParams>,
) -> Result<Json<HomeArtResponse>, ApiError> {
    let day = match params
        .day
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d")
            .map_err(|_| bad_request("day must be YYYY-MM-DD"))?,
        None => Local::now().date_naive(),
    };
    let day_str = day.format("%Y-%m-%d").to_string();
    let limit = params.limit.unwrap_or(12).clamp(1, 50);
    let ctx = PickCtx {
        state: &state,
        user: &user,
        day,
        day_str: &day_str,
    };

    let counts = count_color_buckets(&state, &user).await?;
    let empty_series = HashSet::new();

    // Common path: fetch one bounded slice of unread color pages and split wide vs single.
    let unread_total = counts.cw_unread + counts.cs_unread;
    let mut wide_unread_rows = Vec::new();
    let mut single_unread_rows = Vec::new();
    if unread_total > 0 {
        let shared = fetch_bounded_window(
            ctx,
            ArtBucket::ColorAll,
            ReadFilter::Unread,
            unread_total,
            "ca:u",
        )
        .await?;
        for row in shared {
            if is_wide_dimensions(row.width, row.height) {
                wide_unread_rows.push(row);
            } else {
                single_unread_rows.push(row);
            }
        }
    }

    let mut wide_unread = sort_and_dedup_rows(
        wide_unread_rows,
        &user.id,
        &day_str,
        "cw:u",
        limit + 1,
        &empty_series,
    );
    let mut single_unread = sort_and_dedup_rows(
        single_unread_rows,
        &user.id,
        &day_str,
        "cs:u",
        limit + 1,
        &empty_series,
    );

    // If wide pages are sparse in the shared unread slice, top up with one targeted wide query.
    let target_half = limit.div_ceil(2);
    if counts.cw_unread > 0 && wide_unread.len() < target_half.max(1) {
        wide_unread = pick_candidates_with_total(
            ctx,
            ArtBucket::ColorWide,
            ReadFilter::Unread,
            counts.cw_unread,
            limit + 1,
            &empty_series,
        )
        .await?;
    }
    if counts.cs_unread > 0 && single_unread.len() < target_half.max(1) {
        single_unread = pick_candidates_with_total(
            ctx,
            ArtBucket::ColorSingle,
            ReadFilter::Unread,
            counts.cs_unread,
            limit + 1,
            &empty_series,
        )
        .await?;
    }

    // Lead priority: ColorWide(Unread) -> ColorWide(Read) -> ColorSingle(Unread) -> ColorSingle(Read) -> GrayWide(Unread/Read).
    let lead = if let Some(first_wide) = wide_unread.first() {
        Some(first_wide.clone())
    } else if counts.cw_read > 0 {
        pick_candidates_with_total(
            ctx,
            ArtBucket::ColorWide,
            ReadFilter::Read,
            counts.cw_read,
            1,
            &empty_series,
        )
        .await?
        .into_iter()
        .next()
    } else if let Some(first_single) = single_unread.first() {
        Some(first_single.clone())
    } else if counts.cs_read > 0 {
        pick_candidates_with_total(
            ctx,
            ArtBucket::ColorSingle,
            ReadFilter::Read,
            counts.cs_read,
            1,
            &empty_series,
        )
        .await?
        .into_iter()
        .next()
    } else {
        let gw_u = pick_candidates(
            ctx,
            ArtBucket::GrayWide,
            ReadFilter::Unread,
            1,
            &empty_series,
        )
        .await?
        .into_iter()
        .next();
        if gw_u.is_some() {
            gw_u
        } else {
            pick_candidates(ctx, ArtBucket::GrayWide, ReadFilter::Read, 1, &empty_series)
                .await?
                .into_iter()
                .next()
        }
    };

    let mut used_series = HashSet::new();
    if let Some(ref lead_item) = lead {
        used_series.insert(lead_item.series_id.clone());
    }

    let mut pool = Vec::with_capacity(limit);
    merge_interleaved(
        single_unread,
        wide_unread,
        limit,
        &mut used_series,
        &mut pool,
    );

    // Fill remaining slots with already-read color candidates if needed.
    if pool.len() < limit && (counts.cw_read + counts.cs_read) > 0 {
        let remaining = limit - pool.len();
        let single_read = pick_candidates_with_total(
            ctx,
            ArtBucket::ColorSingle,
            ReadFilter::Read,
            counts.cs_read,
            remaining,
            &used_series,
        )
        .await?;
        let wide_read = pick_candidates_with_total(
            ctx,
            ArtBucket::ColorWide,
            ReadFilter::Read,
            counts.cw_read,
            remaining,
            &used_series,
        )
        .await?;
        merge_interleaved(single_read, wide_read, limit, &mut used_series, &mut pool);
    }

    // If only the lead series exists in the library, allow 1 non-lead color page from it.
    if pool.is_empty()
        && let Some(ref lead_item) = lead
    {
        for (bucket, rf, total) in [
            (ArtBucket::ColorSingle, ReadFilter::Unread, counts.cs_unread),
            (ArtBucket::ColorWide, ReadFilter::Unread, counts.cw_unread),
            (ArtBucket::ColorSingle, ReadFilter::Read, counts.cs_read),
            (ArtBucket::ColorWide, ReadFilter::Read, counts.cw_read),
        ] {
            if total == 0 {
                continue;
            }
            let candidates =
                pick_candidates_with_total(ctx, bucket, rf, total, 4, &empty_series).await?;
            if let Some(other) = candidates
                .into_iter()
                .find(|it| it.book_id != lead_item.book_id || it.page != lead_item.page)
            {
                pool.push(other);
                break;
            }
        }
    }

    Ok(Json(HomeArtResponse { lead, pool }))
}
