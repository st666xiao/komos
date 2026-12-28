//! Periodic online snapshots of the SQLite database.
//!
//! `VACUUM INTO` runs on a reader connection. Under WAL it only holds a read
//! transaction, so scans and reading-progress writes carry on while it copies.
//! SQLite does not fsync the file it writes, so the snapshot goes to a
//! `.partial` file, is synced, and is then renamed into place: a crash or a
//! full disk never leaves a truncated file that looks like a backup.

use anyhow::Context;
use chrono::{DateTime, NaiveDateTime, Utc};
use komga_core::BackupConfig;
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::sync::watch;

const PREFIX: &str = "komos-db-";
const SUFFIX: &str = ".sqlite";
const PARTIAL_SUFFIX: &str = ".sqlite.partial";
const STAMP_FORMAT: &str = "%Y%m%dT%H%M%SZ";
/// Leave start-up (migrations, first scans) alone before the first snapshot.
const STARTUP_DELAY: Duration = Duration::from_secs(10 * 60);
const CHECK_INTERVAL: Duration = Duration::from_secs(3600);

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A snapshot newer than `interval_hours` already exists.
    Skipped {
        newest: PathBuf,
    },
    Created {
        file: PathBuf,
        pruned: usize,
    },
}

pub async fn run(
    pool: SqlitePool,
    cfg: BackupConfig,
    dir: PathBuf,
    mut shutdown: watch::Receiver<bool>,
) {
    if !cfg.enabled {
        tracing::info!("database backups disabled");
        return;
    }
    let mut wait = STARTUP_DELAY;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.wait_for(|stopped| *stopped) => return,
            _ = tokio::time::sleep(wait) => {}
        }
        match backup_if_due(&pool, &cfg, &dir, SystemTime::now().into()).await {
            Ok(Outcome::Created { file, pruned }) => {
                tracing::info!(file = %file.display(), pruned, "database backup written");
            }
            Ok(Outcome::Skipped { .. }) => {}
            Err(error) => {
                tracing::warn!(error = format!("{error:#}"), dir = %dir.display(), "database backup failed");
            }
        }
        wait = CHECK_INTERVAL;
    }
}

/// Takes a snapshot unless one younger than `cfg.interval_hours` exists, then
/// keeps the newest `cfg.keep` snapshots. Files in `dir` that do not follow the
/// `komos-db-<UTC stamp>.sqlite` pattern are never touched.
pub async fn backup_if_due(
    pool: &SqlitePool,
    cfg: &BackupConfig,
    dir: &Path,
    now: DateTime<Utc>,
) -> anyhow::Result<Outcome> {
    tokio::fs::create_dir_all(dir)
        .await
        .with_context(|| format!("cannot create {}", dir.display()))?;
    let (snapshots, partials) = scan_dir(dir).await?;
    let interval = chrono::Duration::hours(i64::from(cfg.interval_hours));
    // A snapshot stamped in the future (clock moved back) does not count as recent.
    if let Some((taken, path)) = snapshots.iter().max_by_key(|(taken, _)| *taken)
        && *taken <= now
        && now.signed_duration_since(*taken) < interval
    {
        return Ok(Outcome::Skipped {
            newest: path.clone(),
        });
    }

    for stale in partials {
        let _ = tokio::fs::remove_file(stale).await;
    }

    let stamp = now.format(STAMP_FORMAT).to_string();
    let file = dir.join(format!("{PREFIX}{stamp}{SUFFIX}"));
    let partial = dir.join(format!("{PREFIX}{stamp}{PARTIAL_SUFFIX}"));
    let target = partial
        .to_str()
        .context("backup path is not valid UTF-8")?
        .to_owned();
    let written = async {
        sqlx::query("VACUUM INTO ?")
            .bind(&target)
            .execute(pool)
            .await
            .context("VACUUM INTO failed")?;
        tokio::fs::File::open(&partial)
            .await?
            .sync_all()
            .await
            .context("cannot sync snapshot")?;
        tokio::fs::rename(&partial, &file)
            .await
            .context("cannot move snapshot into place")?;
        anyhow::Ok(())
    }
    .await;
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(error);
    }
    if let Ok(handle) = tokio::fs::File::open(dir).await {
        let _ = handle.sync_all().await;
    }

    let pruned = prune(snapshots, &file, cfg.keep).await;
    Ok(Outcome::Created { file, pruned })
}

/// Deletes all but the newest `keep - 1` older snapshots, so `keep` remain
/// together with the one just written.
async fn prune(mut older: Vec<(DateTime<Utc>, PathBuf)>, written: &Path, keep: u32) -> usize {
    older.retain(|(_, path)| path != written);
    older.sort_by_key(|(taken, _)| std::cmp::Reverse(*taken));
    let mut pruned = 0;
    for (_, path) in older.into_iter().skip(keep.saturating_sub(1) as usize) {
        match tokio::fs::remove_file(&path).await {
            Ok(()) => pruned += 1,
            Err(error) => {
                tracing::warn!(%error, file = %path.display(), "cannot delete old database backup");
            }
        }
    }
    pruned
}

type Snapshots = Vec<(DateTime<Utc>, PathBuf)>;

async fn scan_dir(dir: &Path) -> anyhow::Result<(Snapshots, Vec<PathBuf>)> {
    let mut snapshots = Vec::new();
    let mut partials = Vec::new();
    let mut entries = tokio::fs::read_dir(dir)
        .await
        .with_context(|| format!("cannot list {}", dir.display()))?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix(PREFIX) else {
            continue;
        };
        if let Some(stamp) = rest.strip_suffix(PARTIAL_SUFFIX) {
            if parse_stamp(stamp).is_some() {
                partials.push(entry.path());
            }
        } else if let Some(stamp) = rest.strip_suffix(SUFFIX)
            && let Some(taken) = parse_stamp(stamp)
        {
            snapshots.push((taken, entry.path()));
        }
    }
    Ok((snapshots, partials))
}

fn parse_stamp(stamp: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(stamp, STAMP_FORMAT)
        .ok()
        .map(|naive| naive.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use komga_core::DatabaseConfig;
    use komga_db::DbPools;
    use sqlx::sqlite::SqlitePoolOptions;

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 21, hour, 0, 0).unwrap()
    }

    fn snapshot_name(when: DateTime<Utc>) -> String {
        format!("{PREFIX}{}{SUFFIX}", when.format(STAMP_FORMAT))
    }

    async fn pools(temp: &Path) -> DbPools {
        let cfg = DatabaseConfig {
            path: temp.join("komga.sqlite"),
            ..DatabaseConfig::default()
        };
        DbPools::connect(&cfg).await.unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn snapshot_from_reader_pool_holds_committed_rows_and_old_ones_are_pruned() {
        let temp = tempfile::tempdir().unwrap();
        let pools = pools(temp.path()).await;
        sqlx::query("CREATE TABLE backup_probe(x INTEGER NOT NULL)")
            .execute(&pools.writer)
            .await
            .unwrap();
        for x in 0..250 {
            sqlx::query("INSERT INTO backup_probe(x) VALUES (?)")
                .bind(x)
                .execute(&pools.writer)
                .await
                .unwrap();
        }
        let dir = temp.path().join("backups");
        std::fs::create_dir_all(&dir).unwrap();
        for day in 1..=5 {
            let old = Utc.with_ymd_and_hms(2026, 12, day, 3, 0, 0).unwrap();
            std::fs::write(dir.join(snapshot_name(old)), b"old").unwrap();
        }
        std::fs::write(
            dir.join(format!("{PREFIX}20261220T030000Z{PARTIAL_SUFFIX}")),
            b"x",
        )
        .unwrap();
        std::fs::write(dir.join("hand-made-copy.sqlite"), b"mine").unwrap();
        let cfg = BackupConfig {
            keep: 3,
            ..BackupConfig::default()
        };

        let outcome = backup_if_due(&pools.reader, &cfg, &dir, at(9))
            .await
            .unwrap();

        let file = dir.join(snapshot_name(at(9)));
        assert_eq!(
            outcome,
            Outcome::Created {
                file: file.clone(),
                pruned: 3
            }
        );
        assert_eq!(
            names(&dir),
            vec![
                "hand-made-copy.sqlite".to_owned(),
                "komos-db-20261204T030000Z.sqlite".to_owned(),
                "komos-db-20261205T030000Z.sqlite".to_owned(),
                "komos-db-20261221T090000Z.sqlite".to_owned(),
            ]
        );
        let copy = SqlitePoolOptions::new()
            .connect(&format!("sqlite://{}?mode=ro", file.display()))
            .await
            .unwrap();
        let (count, sum): (i64, i64) = sqlx::query_as("SELECT count(*), sum(x) FROM backup_probe")
            .fetch_one(&copy)
            .await
            .unwrap();
        assert_eq!((count, sum), (250, (0..250).sum::<i64>()));
        let (migrations,): (i64,) = sqlx::query_as("SELECT count(*) FROM _sqlx_migrations")
            .fetch_one(&copy)
            .await
            .unwrap();
        assert!(migrations > 0);
        let (check,): (String,) = sqlx::query_as("PRAGMA quick_check")
            .fetch_one(&copy)
            .await
            .unwrap();
        assert_eq!(check, "ok");
    }

    #[tokio::test]
    async fn skips_until_the_newest_snapshot_is_older_than_the_interval() {
        let temp = tempfile::tempdir().unwrap();
        let pools = pools(temp.path()).await;
        let dir = temp.path().join("backups");
        let cfg = BackupConfig::default();

        let first = backup_if_due(&pools.reader, &cfg, &dir, at(1))
            .await
            .unwrap();
        assert!(matches!(first, Outcome::Created { pruned: 0, .. }));

        let later = backup_if_due(&pools.reader, &cfg, &dir, at(23))
            .await
            .unwrap();
        assert_eq!(
            later,
            Outcome::Skipped {
                newest: dir.join(snapshot_name(at(1)))
            }
        );

        let next_day = at(1) + chrono::Duration::hours(24);
        let again = backup_if_due(&pools.reader, &cfg, &dir, next_day)
            .await
            .unwrap();
        assert!(matches!(again, Outcome::Created { pruned: 0, .. }));
        assert_eq!(names(&dir).len(), 2);
    }

    #[tokio::test]
    async fn a_snapshot_dated_in_the_future_does_not_block_new_ones() {
        let temp = tempfile::tempdir().unwrap();
        let pools = pools(temp.path()).await;
        let dir = temp.path().join("backups");
        std::fs::create_dir_all(&dir).unwrap();
        let future = Utc.with_ymd_and_hms(2027, 6, 1, 0, 0, 0).unwrap();
        std::fs::write(dir.join(snapshot_name(future)), b"future").unwrap();
        let cfg = BackupConfig {
            keep: 1,
            ..BackupConfig::default()
        };

        let outcome = backup_if_due(&pools.reader, &cfg, &dir, at(9))
            .await
            .unwrap();

        assert!(matches!(outcome, Outcome::Created { pruned: 1, .. }));
        assert_eq!(names(&dir), vec![snapshot_name(at(9))]);
    }

    #[tokio::test]
    async fn failed_snapshot_is_reported_and_not_moved_into_place() {
        let temp = tempfile::tempdir().unwrap();
        let pools = pools(temp.path()).await;
        let dir = temp.path().join("backups");
        std::fs::create_dir_all(&dir).unwrap();
        // A directory where the snapshot file should go makes VACUUM INTO fail.
        let blocker = dir.join(format!(
            "{PREFIX}{}{PARTIAL_SUFFIX}",
            at(9).format(STAMP_FORMAT)
        ));
        let cfg = BackupConfig::default();
        std::fs::create_dir(&blocker).unwrap();
        std::fs::write(blocker.join("keep"), b"x").unwrap();

        let error = backup_if_due(&pools.reader, &cfg, &dir, at(9))
            .await
            .unwrap_err();

        assert!(
            format!("{error:#}").contains("VACUUM INTO failed"),
            "{error:#}"
        );
        assert!(!dir.join(snapshot_name(at(9))).exists());
    }
}
