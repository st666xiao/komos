use icu_collator::{
    Collator,
    options::{CollatorOptions, Strength},
};
use komga_core::{AppError, AppResult, DatabaseConfig};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use std::path::Path;
use std::time::Duration;

/// Chunk size safely below SQLite's default 999 host parameter limit.
pub const SQLITE_BIND_LIMIT: usize = 900;

#[derive(Debug, Clone)]
pub struct DbPools {
    pub writer: SqlitePool,
    pub reader: SqlitePool,
}

impl DbPools {
    pub async fn connect(cfg: &DatabaseConfig) -> AppResult<Self> {
        let cache_size_mb = if cfg.cache_size_mb == 0 {
            16
        } else {
            cfg.cache_size_mb
        };
        Self::connect_with_cache_size_mb(cfg, cache_size_mb).await
    }

    pub async fn connect_with_cache_size_mb(
        cfg: &DatabaseConfig,
        cache_size_mb: usize,
    ) -> AppResult<Self> {
        if let Some(parent) = cfg.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| {
                AppError::Database(format!(
                    "failed to create db parent dir {}: {e}",
                    parent.display()
                ))
            })?;
        }

        let writer_opts =
            build_connect_options(&cfg.path, cfg.busy_timeout_ms, cache_size_mb, false)?;
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(30))
            .connect_with(writer_opts)
            .await
            .map_err(|e| AppError::Database(format!("writer pool connect failed: {e}")))?;

        if cfg.run_migrations {
            sqlx::migrate!("./migrations")
                .run(&writer)
                .await
                .map_err(|e| AppError::Database(format!("database migration failed: {e}")))?;
        }

        let reader_opts =
            build_connect_options(&cfg.path, cfg.busy_timeout_ms, cache_size_mb, true)?;
        let reader = SqlitePoolOptions::new()
            .max_connections(cfg.reader_max_connections.max(1))
            .acquire_timeout(Duration::from_secs(15))
            .connect_with(reader_opts)
            .await
            .map_err(|e| AppError::Database(format!("reader pool connect failed: {e}")))?;

        Ok(Self { writer, reader })
    }

    pub async fn health_check(&self) -> AppResult<()> {
        let row: (i64,) = sqlx::query_as("SELECT 1")
            .fetch_one(&self.reader)
            .await
            .map_err(|e| AppError::Database(format!("health query failed: {e}")))?;
        if row.0 != 1 {
            return Err(AppError::Database("unexpected health probe value".into()));
        }
        Ok(())
    }

    pub async fn close(&self) {
        self.reader.close().await;
        self.writer.close().await;
    }
}

fn build_connect_options(
    path: &Path,
    busy_timeout_ms: u64,
    cache_size_mb: usize,
    read_only: bool,
) -> AppResult<SqliteConnectOptions> {
    let collator = |strength| {
        let mut options = CollatorOptions::default();
        options.strength = Some(strength);
        Collator::try_new(Default::default(), options)
            .map_err(|e| AppError::Database(format!("cannot initialize Unicode collation: {e}")))
    };
    let primary = collator(Strength::Primary)?;
    let tertiary = collator(Strength::Tertiary)?;
    let cache_kib = cache_size_mb.max(1).saturating_mul(1000);
    Ok(SqliteConnectOptions::new()
        .with_regexp()
        .collation("KOMGA_MATCH", move |a, b| primary.compare(a, b))
        .collation("KOMGA_SORT", move |a, b| tertiary.compare(a, b))
        .collation("KOMGA_FILE_URI", |a, b| {
            file_uri_sort_key(a).cmp(&file_uri_sort_key(b))
        })
        .filename(path)
        .create_if_missing(!read_only)
        .read_only(read_only)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_millis(busy_timeout_ms))
        .foreign_keys(true)
        .pragma("temp_store", "MEMORY")
        .pragma("cache_size", format!("-{cache_kib}")))
}

fn file_uri_sort_key(path: &str) -> Vec<u8> {
    // Komga sorts the escaped Java Path.toUri() string with SQLite NOCASE.
    // All catalog paths are local, so the common file URI prefix can be omitted.
    const HEX: &[u8] = b"0123456789abcdef";
    let mut key = Vec::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'():@&=+$,;/".contains(&byte) {
            key.push(byte.to_ascii_lowercase());
        } else {
            key.extend([
                b'%',
                HEX[usize::from(byte >> 4)],
                HEX[usize::from(byte & 0x0f)],
            ]);
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migrations_and_pragmas_apply_on_split_pools() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.sqlite");
        let cfg = DatabaseConfig {
            path: db_path,
            reader_max_connections: 4,
            busy_timeout_ms: 15_000,
            run_migrations: true,
            cache_size_mb: 0,
        };
        let pools = DbPools::connect(&cfg).await.unwrap();
        pools.health_check().await.unwrap();

        let (cache_size,): (i64,) = sqlx::query_as("PRAGMA cache_size;")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
        assert_eq!(cache_size, -16000);

        let (jm,): (String,) = sqlx::query_as("PRAGMA journal_mode;")
            .fetch_one(&pools.reader)
            .await
            .unwrap();
        assert_eq!(jm.to_ascii_lowercase(), "wal");

        let (fk,): (i64,) = sqlx::query_as("PRAGMA foreign_keys;")
            .fetch_one(&pools.writer)
            .await
            .unwrap();
        assert_eq!(fk, 1);

        // Writer max connections is 1, reader is 4
        assert_eq!(pools.writer.options().get_max_connections(), 1);
        assert_eq!(pools.reader.options().get_max_connections(), 4);

        // Verify reader rejects writes
        let res = sqlx::query("INSERT INTO global_pref(key, value) VALUES ('k', 'v')")
            .execute(&pools.reader)
            .await;
        assert!(res.is_err(), "reader pool should be read-only");

        for pool in [&pools.reader, &pools.writer] {
            let matched: bool = sqlx::query_scalar("SELECT 'café' = 'CAFE' COLLATE KOMGA_MATCH")
                .fetch_one(pool)
                .await
                .unwrap();
            assert!(matched);
            let titles: Vec<String> = sqlx::query_scalar(
                "WITH titles(t) AS (VALUES ('z'), ('é'), ('E'), ('e'))
                 SELECT t FROM titles ORDER BY t COLLATE KOMGA_SORT",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            assert_eq!(titles, ["e", "E", "é", "z"]);
        }

        pools.close().await;
    }

    #[tokio::test]
    async fn custom_cache_size_mb_sets_sqlite_pragma() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("cache8.sqlite");
        let cfg = DatabaseConfig {
            path: db_path,
            cache_size_mb: 8,
            ..Default::default()
        };
        let pools = DbPools::connect(&cfg).await.unwrap();
        for pool in [&pools.reader, &pools.writer] {
            let (cache_size,): (i64,) = sqlx::query_as("PRAGMA cache_size;")
                .fetch_one(pool)
                .await
                .unwrap();
            assert_eq!(cache_size, -8000);
        }
        pools.close().await;
    }
}
