//! SQLite-backed task queue for library maintenance.

mod scheduler;

use anyhow::Result;
use komga_core::events::{Event, EventBus};
use komga_db::DbPools;
use sqlx::{FromRow, SqliteConnection};
use std::{collections::BTreeMap, future::Future, time::Duration};
use tokio::sync::watch;

pub use scheduler::scan_interval;

pub const HIGHEST_PRIORITY: i32 = 8;
pub const HIGH_PRIORITY: i32 = 6;
pub const DEFAULT_PRIORITY: i32 = 4;
pub const LOW_PRIORITY: i32 = 2;
pub const LOWEST_PRIORITY: i32 = 0;
pub const BACKGROUND_PRIORITY: i32 = -2;

const DEFAULT_LEASE: Duration = Duration::from_secs(30);
const IDLE_POLL: Duration = Duration::from_millis(250);
const MAX_ATTEMPTS: i64 = 5;
const STATUS_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Task {
    ScanLibrary {
        library_id: String,
        deep: bool,
    },
    AnalyzeBook {
        book_id: String,
    },
    ReanalyzeBook {
        book_id: String,
    },
    HashKoreader {
        book_id: String,
    },
    RefreshBook {
        book_id: String,
    },
    RefreshSeries {
        series_id: String,
    },
    RefreshSeriesWithArtwork {
        series_id: String,
    },
    EmptyTrash {
        library_id: String,
    },
    RegenerateThumbnails {
        for_bigger_result_only: bool,
    },
    RegenerateBookThumbnail {
        book_id: String,
        for_bigger_result_only: bool,
    },
    HashBookFiles {
        library_id: String,
    },
    ReparseFilenames {
        library_id: String,
    },
    ScanBlankPosters,
    AnalyzeBookArt,
}

impl Task {
    fn parts(&self) -> (&'static str, &str, bool) {
        match self {
            Self::ScanLibrary { library_id, deep } => ("scan_library", library_id, *deep),
            Self::AnalyzeBook { book_id } => ("analyze_book", book_id, false),
            Self::ReanalyzeBook { book_id } => ("analyze_book", book_id, true),
            Self::HashKoreader { book_id } => ("hash_koreader", book_id, false),
            Self::RefreshBook { book_id } => ("refresh_book", book_id, false),
            Self::RefreshSeries { series_id } => ("refresh_series", series_id, false),
            Self::RefreshSeriesWithArtwork { series_id } => ("refresh_series", series_id, true),
            Self::EmptyTrash { library_id } => ("empty_trash", library_id, false),
            Self::RegenerateThumbnails {
                for_bigger_result_only,
            } => ("regenerate_thumbnails", "", *for_bigger_result_only),
            Self::RegenerateBookThumbnail {
                book_id,
                for_bigger_result_only,
            } => (
                "regenerate_book_thumbnail",
                book_id,
                *for_bigger_result_only,
            ),
            Self::HashBookFiles { library_id } => ("hash_book_files", library_id, false),
            Self::ReparseFilenames { library_id } => ("reparse_filenames", library_id, false),
            Self::ScanBlankPosters => ("scan_blank_posters", "", false),
            Self::AnalyzeBookArt => ("analyze_book_art", "", false),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::ScanLibrary { .. } => "ScanLibrary",
            Self::AnalyzeBook { .. } | Self::ReanalyzeBook { .. } => "AnalyzeBook",
            Self::HashKoreader { .. } => "HashBookKoreader",
            Self::RefreshBook { .. } => "RefreshBookMetadata",
            Self::RefreshSeries { .. } | Self::RefreshSeriesWithArtwork { .. } => {
                "RefreshSeriesMetadata"
            }
            Self::EmptyTrash { .. } => "EmptyTrash",
            Self::RegenerateThumbnails { .. } => "FindBookThumbnailsToRegenerate",
            Self::RegenerateBookThumbnail { .. } => "GenerateBookThumbnail",
            Self::HashBookFiles { .. } => "HashBookFiles",
            Self::ReparseFilenames { .. } => "ReparseFilenames",
            Self::ScanBlankPosters => "ScanBlankPosters",
            Self::AnalyzeBookArt => "AnalyzeBookArt",
        }
    }

    fn from_parts(kind: &str, id: String, deep: bool) -> Result<Self, sqlx::Error> {
        Ok(match kind {
            "scan_library" => Self::ScanLibrary {
                library_id: id,
                deep,
            },
            "analyze_book" if deep => Self::ReanalyzeBook { book_id: id },
            "analyze_book" => Self::AnalyzeBook { book_id: id },
            "hash_koreader" => Self::HashKoreader { book_id: id },
            "refresh_book" => Self::RefreshBook { book_id: id },
            "refresh_series" if deep => Self::RefreshSeriesWithArtwork { series_id: id },
            "refresh_series" => Self::RefreshSeries { series_id: id },
            "empty_trash" => Self::EmptyTrash { library_id: id },
            "regenerate_thumbnails" => Self::RegenerateThumbnails {
                for_bigger_result_only: deep,
            },
            "regenerate_book_thumbnail" => Self::RegenerateBookThumbnail {
                book_id: id,
                for_bigger_result_only: deep,
            },
            "hash_book_files" => Self::HashBookFiles { library_id: id },
            "reparse_filenames" => Self::ReparseFilenames { library_id: id },
            "scan_blank_posters" => Self::ScanBlankPosters,
            "analyze_book_art" => Self::AnalyzeBookArt,
            _ => return Err(sqlx::Error::Protocol(format!("unknown job type {kind}"))),
        })
    }
}

#[derive(Debug, Clone)]
pub struct JobQueue {
    pools: DbPools,
    lease: Duration,
}

#[derive(Debug, Clone)]
pub struct Claim {
    pub task: Task,
    pub priority: i32,
    key: String,
    owner: String,
    generation: i64,
    attempts: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub task: Task,
    pub attempts: i64,
    pub error: String,
    pub permanent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveJob {
    pub key: String,
    pub task: Task,
    pub kind: String,
    pub entity_id: String,
    pub deep: bool,
    pub priority: i32,
    pub running: bool,
    pub enqueued_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub attempts: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelQueuedResult {
    Cancelled,
    Running,
    NotFound,
}

impl Claim {
    /// Call inside a writer transaction before applying changes computed outside it.
    /// The write lock fences the transaction against a worker taking an expired lease.
    pub async fn guard(&self, connection: &mut SqliteConnection) -> Result<(), sqlx::Error> {
        let count = sqlx::query(
            "UPDATE job SET owner = owner WHERE key = ? AND owner = ?
             AND lease_until_ms > CAST(unixepoch('subsec') * 1000 AS INTEGER)",
        )
        .bind(&self.key)
        .bind(&self.owner)
        .execute(connection)
        .await?
        .rows_affected();

        if count != 1 {
            return Err(sqlx::Error::Protocol(format!(
                "lost job lease for {}",
                self.key
            )));
        }
        Ok(())
    }
}

impl JobQueue {
    pub fn new(pools: DbPools) -> Self {
        Self::with_lease_duration(pools, DEFAULT_LEASE)
    }

    pub fn with_lease_duration(pools: DbPools, lease: Duration) -> Self {
        Self {
            pools,
            lease: lease.max(Duration::from_millis(3)),
        }
    }

    pub async fn enqueue(&self, task: &Task, priority: i32) -> Result<(), sqlx::Error> {
        let mut connection = self.pools.writer.acquire().await?;
        enqueue_in(&mut connection, task, priority).await
    }

    /// Manual scan entry point. A pending normal scan becomes deep on demand.
    pub async fn request_scan(&self, library_id: &str, deep: bool) -> Result<(), sqlx::Error> {
        self.enqueue(
            &Task::ScanLibrary {
                library_id: library_id.into(),
                deep,
            },
            HIGHEST_PRIORITY,
        )
        .await
    }

    /// Active claims and permanently failed records are retained.
    pub async fn clear_queued(&self) -> Result<u64, sqlx::Error> {
        Ok(
            sqlx::query("DELETE FROM job WHERE owner IS NULL AND failed_at_ms IS NULL")
                .execute(&self.pools.writer)
                .await?
                .rows_affected(),
        )
    }

    pub async fn list_active(&self) -> Result<Vec<ActiveJob>, sqlx::Error> {
        let rows: Vec<ActiveRow> = sqlx::query_as(
            "SELECT key, kind, entity_id, deep, priority,
                    (owner IS NOT NULL AND lease_until_ms > CAST(unixepoch('subsec') * 1000 AS INTEGER)) AS running,
                    enqueued_at_ms, started_at_ms, attempts
             FROM job
             WHERE failed_at_ms IS NULL
             ORDER BY running DESC, priority DESC, enqueued_at_ms ASC, key ASC",
        )
        .fetch_all(&self.pools.reader)
        .await?;

        rows.into_iter()
            .map(|row| {
                let task = Task::from_parts(&row.kind, row.entity_id.clone(), row.deep)?;
                Ok(ActiveJob {
                    key: row.key,
                    task,
                    kind: row.kind,
                    entity_id: row.entity_id,
                    deep: row.deep,
                    priority: row.priority,
                    running: row.running,
                    enqueued_at_ms: row.enqueued_at_ms,
                    started_at_ms: row.running.then_some(row.started_at_ms).flatten(),
                    attempts: row.attempts,
                })
            })
            .collect()
    }

    pub async fn cancel_queued(&self, key: &str) -> Result<CancelQueuedResult, sqlx::Error> {
        let mut tx = self.pools.writer.begin_with("BEGIN IMMEDIATE").await?;
        let deleted = sqlx::query(
            "DELETE FROM job
             WHERE key = ?
               AND failed_at_ms IS NULL
               AND (owner IS NULL OR lease_until_ms <= CAST(unixepoch('subsec') * 1000 AS INTEGER))",
        )
        .bind(key)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if deleted != 0 {
            tx.commit().await?;
            return Ok(CancelQueuedResult::Cancelled);
        }
        let running: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                 SELECT 1 FROM job
                 WHERE key = ?
                   AND failed_at_ms IS NULL
                   AND owner IS NOT NULL
                   AND lease_until_ms > CAST(unixepoch('subsec') * 1000 AS INTEGER)
             )",
        )
        .bind(key)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(if running {
            CancelQueuedResult::Running
        } else {
            CancelQueuedResult::NotFound
        })
    }

    /// Publish one committed queue snapshot. Claimed and retryable tasks are
    /// included until removed or permanently failed.
    pub async fn publish_status(&self, events: &EventBus) -> Result<(), sqlx::Error> {
        if !events.has_subscribers() {
            return Ok(());
        }
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT kind,count(*) FROM job WHERE failed_at_ms IS NULL GROUP BY kind",
        )
        .fetch_all(&self.pools.reader)
        .await?;
        let mut counts = BTreeMap::new();
        for (kind, count) in rows {
            let name = match kind.as_str() {
                "scan_library" => "ScanLibrary",
                "analyze_book" => "AnalyzeBook",
                "hash_koreader" => "HashBookKoreader",
                "refresh_book" => "RefreshBookMetadata",
                "refresh_series" => "RefreshSeriesMetadata",
                "empty_trash" => "EmptyTrash",
                "regenerate_thumbnails" => "FindBookThumbnailsToRegenerate",
                "regenerate_book_thumbnail" => "GenerateBookThumbnail",
                "hash_book_files" => "HashBookFiles",
                "reparse_filenames" => "ReparseFilenames",
                "scan_blank_posters" => "ScanBlankPosters",
                "analyze_book_art" => "AnalyzeBookArt",
                _ => return Err(sqlx::Error::Protocol(format!("Unknown task kind {kind}"))),
            };
            *counts.entry(name).or_insert(0) += count;
        }
        events.publish(Event::task_queue(counts));
        Ok(())
    }

    pub async fn run_status(&self, events: EventBus, mut shutdown: watch::Receiver<bool>) {
        let mut interval = tokio::time::interval_at(
            tokio::time::Instant::now() + STATUS_INTERVAL,
            STATUS_INTERVAL,
        );
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !*shutdown.borrow() {
            tokio::select! {
                biased;
                stopped = shutdown.changed() => {
                    if stopped.is_err() {
                        break;
                    }
                }
                _ = interval.tick() => {
                    if let Err(error) = self.publish_status(&events).await {
                        tracing::warn!(%error, "could not publish SSE task queue status");
                    }
                }
            }
        }
    }

    async fn claim(&self) -> Result<Option<Claim>, sqlx::Error> {
        let owner = format!("{:032x}", rand::random::<u128>());

        // A single write statement acquires the lease across every process using the queue.
        // Expired claims remain eligible as soon as a worker restarts.
        let row = sqlx::query_as::<_, ClaimRow>(
            "UPDATE job SET owner = ?, attempts = attempts + 1,
                 lease_until_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER) + ?,
                 started_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
             WHERE key = (
                 SELECT key FROM job
                 WHERE failed_at_ms IS NULL
                   AND available_at_ms <= CAST(unixepoch('subsec') * 1000 AS INTEGER)
                 ORDER BY priority DESC, enqueued_at_ms, key
                 LIMIT 1
             ) AND NOT EXISTS (
                 SELECT 1 FROM job WHERE owner IS NOT NULL
                   AND lease_until_ms > CAST(unixepoch('subsec') * 1000 AS INTEGER)
             )
             RETURNING key, kind, entity_id, deep, priority, generation, attempts",
        )
        .bind(&owner)
        .bind(self.lease_ms())
        .fetch_optional(&self.pools.writer)
        .await?;

        row.map(|row| {
            Ok(Claim {
                task: Task::from_parts(&row.kind, row.entity_id, row.deep)?,
                priority: row.priority,
                key: row.key,
                owner,
                generation: row.generation,
                attempts: row.attempts,
            })
        })
        .transpose()
    }

    async fn renew(&self, claim: &Claim) -> Result<bool, sqlx::Error> {
        let count = sqlx::query(
            "UPDATE job SET lease_until_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER) + ?
             WHERE key = ? AND owner = ?
               AND lease_until_ms > CAST(unixepoch('subsec') * 1000 AS INTEGER)",
        )
        .bind(self.lease_ms())
        .bind(&claim.key)
        .bind(&claim.owner)
        .execute(&self.pools.writer)
        .await?
        .rows_affected();

        Ok(count == 1)
    }

    fn lease_ms(&self) -> i64 {
        i64::try_from(self.lease.as_millis()).unwrap_or(i64::MAX / 2)
    }

    async fn finish(&self, claim: &Claim) -> Result<(), sqlx::Error> {
        let mut transaction = self.pools.writer.begin().await?;
        let count = sqlx::query("DELETE FROM job WHERE key = ? AND owner = ? AND generation = ?")
            .bind(&claim.key)
            .bind(&claim.owner)
            .bind(claim.generation)
            .execute(&mut *transaction)
            .await?
            .rows_affected();

        if count == 0 {
            sqlx::query(
                "UPDATE job SET owner = NULL, lease_until_ms = NULL, started_at_ms = NULL
                 WHERE key = ? AND owner = ?",
            )
            .bind(&claim.key)
            .bind(&claim.owner)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await
    }

    async fn fail(&self, claim: &Claim, error: &anyhow::Error) -> Result<(), sqlx::Error> {
        let terminal = claim.attempts >= MAX_ATTEMPTS;
        // 1, 2, 4, 8 seconds before the remaining attempts.
        let delay_ms = 1000 << (claim.attempts - 1).clamp(0, MAX_ATTEMPTS - 1);
        let message = format!("{error:#}");

        // A newly requested generation keeps its own retry window and failure state.
        sqlx::query(
            "UPDATE job SET owner = NULL, lease_until_ms = NULL, started_at_ms = NULL,
                 last_error = CASE WHEN generation = ?1 THEN ?2 ELSE last_error END,
                 failed_at_ms = CASE WHEN generation = ?1 AND ?3
                     THEN CAST(unixepoch('subsec') * 1000 AS INTEGER) ELSE failed_at_ms END,
                 available_at_ms = CASE WHEN generation = ?1
                     THEN CAST(unixepoch('subsec') * 1000 AS INTEGER) + ?4 ELSE available_at_ms END
             WHERE key = ?5 AND owner = ?6",
        )
        .bind(claim.generation)
        .bind(&message)
        .bind(terminal)
        .bind(delay_ms)
        .bind(&claim.key)
        .bind(&claim.owner)
        .execute(&self.pools.writer)
        .await?;

        tracing::warn!(job_key = %claim.key, claim.attempts, terminal, error = %message, "job handler failed");
        Ok(())
    }

    /// Includes tasks in backoff and terminal failures. Enqueuing the same task clears its failure.
    pub async fn failures(&self) -> Result<Vec<Failure>, sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, String, bool, i64, String, bool)>(
            "SELECT kind, entity_id, deep, attempts, last_error, failed_at_ms IS NOT NULL
             FROM job WHERE last_error IS NOT NULL ORDER BY enqueued_at_ms, key",
        )
        .fetch_all(&self.pools.reader)
        .await?;

        rows.into_iter()
            .map(|(kind, id, deep, attempts, error, permanent)| {
                Ok(Failure {
                    task: Task::from_parts(&kind, id, deep)?,
                    attempts,
                    error,
                    permanent,
                })
            })
            .collect()
    }

    /// Claim and execute one ready task. Handler failures are recorded for retry.
    pub async fn run_once<F, Fut>(&self, handler: F) -> Result<bool>
    where
        F: FnOnce(Claim) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let Some(claim) = self.claim().await? else {
            return Ok(false);
        };

        let result = {
            let heartbeat = async {
                loop {
                    tokio::time::sleep(self.lease / 3).await;
                    if !self.renew(&claim).await? {
                        return Ok::<(), sqlx::Error>(());
                    }
                }
            };
            tokio::select! {
                biased;
                result = handler(claim.clone()) => result,
                lease = heartbeat => {
                    lease?;
                    tracing::warn!(job_key = %claim.key, "job lease expired");
                    return Ok(true);
                }
            }
        };

        match result {
            Ok(()) => self.finish(&claim).await?,
            Err(error) => self.fail(&claim, &error).await?,
        }
        Ok(true)
    }

    /// Process tasks until shutdown and let the active task finish.
    pub async fn run<F, Fut>(
        &self,
        mut handler: F,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<()>
    where
        F: FnMut(Claim) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        while !*shutdown.borrow_and_update() && shutdown.has_changed().is_ok() {
            if !self.run_once(&mut handler).await? {
                tokio::select! {
                    _ = shutdown.changed() => {}
                    _ = tokio::time::sleep(IDLE_POLL) => {}
                }
            }
        }
        Ok(())
    }
}

/// Enqueue a child task in the transaction that creates or updates its subject.
pub async fn enqueue_in(
    connection: &mut SqliteConnection,
    task: &Task,
    priority: i32,
) -> Result<(), sqlx::Error> {
    let (kind, id, deep) = task.parts();
    sqlx::query(
        "INSERT INTO job (key, kind, entity_id, deep, priority) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(key) DO UPDATE SET
             deep = CASE
                 WHEN job.kind IN ('regenerate_thumbnails', 'regenerate_book_thumbnail')
                 THEN MIN(job.deep, excluded.deep)
                 ELSE MAX(job.deep, excluded.deep)
             END,
             priority = MAX(job.priority, excluded.priority),
             generation = job.generation + 1,
             attempts = 0,
             available_at_ms = excluded.available_at_ms,
             last_error = NULL,
             failed_at_ms = NULL",
    )
    .bind(format!("{kind}:{id}"))
    .bind(kind)
    .bind(id)
    .bind(deep)
    .bind(priority)
    .execute(connection)
    .await?;
    Ok(())
}

#[derive(FromRow)]
struct ClaimRow {
    key: String,
    kind: String,
    entity_id: String,
    deep: bool,
    priority: i32,
    generation: i64,
    attempts: i64,
}

#[derive(FromRow)]
struct ActiveRow {
    key: String,
    kind: String,
    entity_id: String,
    deep: bool,
    priority: i32,
    running: bool,
    enqueued_at_ms: i64,
    started_at_ms: Option<i64>,
    attempts: i64,
}

#[cfg(test)]
mod tests;
