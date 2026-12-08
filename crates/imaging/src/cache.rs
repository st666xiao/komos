use crate::render::MAX_OUTPUT;
use bytes::Bytes;
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use sqlx::{Connection, QueryBuilder, SqliteConnection};
use std::io;
use std::path::{Path, PathBuf};
use tokio::fs;
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, OnceCell};

pub(crate) struct DiskCache {
    root: PathBuf,
    limit: u64,
    index: OnceCell<Mutex<SqliteConnection>>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CacheError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Index(#[from] sqlx::Error),
}

type Result<T> = std::result::Result<T, CacheError>;

impl DiskCache {
    pub(crate) fn new(root: PathBuf, limit: u64) -> Self {
        Self {
            root,
            limit: limit.min(i64::MAX as u64),
            index: OnceCell::new(),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, key: &str) -> PathBuf {
        self.root.join(&key[..2]).join(format!("{key}.jpg"))
    }

    fn staging(&self) -> PathBuf {
        self.root.join("publish.tmp")
    }

    async fn index(&self) -> Result<&Mutex<SqliteConnection>> {
        self.index
            .get_or_try_init(|| async {
                fs::create_dir_all(&self.root).await?;
                remove_if_present(&self.staging()).await?;
                let mut db = SqliteConnection::connect_with(
                    &SqliteConnectOptions::new()
                        .filename(self.root.join("lru.sqlite"))
                        .create_if_missing(true)
                        .journal_mode(SqliteJournalMode::Wal)
                        .synchronous(SqliteSynchronous::Normal),
                )
                .await?;
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS entry (
                   key TEXT PRIMARY KEY, size INTEGER NOT NULL, accessed INTEGER NOT NULL, source TEXT
                 )",
                )
                .execute(&mut db)
                .await?;
                let has_source: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('entry') WHERE name='source')",
                ).fetch_one(&mut db).await?;
                if !has_source {
                    sqlx::query("ALTER TABLE entry ADD COLUMN source TEXT").execute(&mut db).await?;
                }
                sqlx::query("CREATE INDEX IF NOT EXISTS entry_source ON entry(source)")
                    .execute(&mut db).await?;
                sqlx::query("CREATE INDEX IF NOT EXISTS entry_lru ON entry(accessed)")
                    .execute(&mut db)
                    .await?;
                self.prune(&mut db, self.limit).await?;
                Ok(Mutex::new(db))
            })
            .await
    }

    pub(crate) async fn get(&self, key: &str) -> Result<Option<Bytes>> {
        if self.limit == 0 {
            return Ok(None);
        }
        let mut db = self.index().await?.lock().await;
        let size: Option<i64> = sqlx::query_scalar("SELECT size FROM entry WHERE key=?")
            .bind(key)
            .fetch_optional(&mut *db)
            .await?;
        let Some(size) = size else { return Ok(None) };
        let path = self.path(key);
        match fs::File::open(&path).await {
            Ok(file) => {
                let mut data = Vec::new();
                file.take(MAX_OUTPUT + 1).read_to_end(&mut data).await?;
                if data.len() as i64 == size && !data.is_empty() && data.len() as u64 <= MAX_OUTPUT
                {
                    sqlx::query("UPDATE entry SET accessed=(SELECT COALESCE(MAX(accessed),0)+1 FROM entry) WHERE key=?")
                        .bind(key).execute(&mut *db).await?;
                    return Ok(Some(data.into()));
                }
                remove_if_present(&path).await?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        sqlx::query("DELETE FROM entry WHERE key=?")
            .bind(key)
            .execute(&mut *db)
            .await?;
        Ok(None)
    }

    pub(crate) async fn put(&self, key: &str, data: &Bytes, source: &Path) -> Result<()> {
        let size = data.len() as u64;
        if size > self.limit || size == 0 {
            return Ok(());
        }
        let mut db = self.index().await?.lock().await;
        let path = self.path(key);
        remove_if_present(&path).await?;
        sqlx::query("DELETE FROM entry WHERE key=?")
            .bind(key)
            .execute(&mut *db)
            .await?;
        self.prune(&mut db, self.limit - size).await?;
        fs::create_dir_all(path.parent().expect("cache shard")).await?;

        // Record the file first. A crash can leave a missing entry, which get()
        // discards, but it cannot publish a JPEG that the capacity index missed.
        sqlx::query(
            "INSERT INTO entry(key,size,accessed,source) VALUES (?,?,(SELECT COALESCE(MAX(accessed),0)+1 FROM entry),?)",
        ).bind(key).bind(size as i64).bind(source_key(source)).execute(&mut *db).await?;
        let staging = self.staging();
        fs::write(&staging, data).await?;
        fs::rename(staging, path).await?;
        Ok(())
    }

    pub(crate) async fn discard(&self, key: &str) -> Result<()> {
        if self.limit == 0 {
            return Ok(());
        }
        let mut db = self.index().await?.lock().await;
        self.remove_entry(&mut db, key).await
    }

    pub(crate) async fn remove_sources(&self, paths: &[String]) -> Result<()> {
        if self.limit == 0 || paths.is_empty() {
            return Ok(());
        }
        let sources: Vec<_> = paths
            .iter()
            .map(|path| source_key(Path::new(path)))
            .collect();
        let mut db = self.index().await?.lock().await;
        for batch in sources.chunks(500) {
            let mut query = QueryBuilder::new("SELECT key FROM entry WHERE source IN (");
            let mut values = query.separated(", ");
            for source in batch {
                values.push_bind(source);
            }
            query.push(")");
            let keys: Vec<String> = query.build_query_scalar().fetch_all(&mut *db).await?;
            for key in keys {
                self.remove_entry(&mut db, &key).await?;
            }
        }
        Ok(())
    }

    async fn remove_entry(&self, db: &mut SqliteConnection, key: &str) -> Result<()> {
        remove_if_present(&self.path(key)).await?;
        sqlx::query("DELETE FROM entry WHERE key=?")
            .bind(key)
            .execute(db)
            .await?;
        Ok(())
    }

    async fn prune(&self, db: &mut SqliteConnection, target: u64) -> Result<()> {
        let mut total: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(size),0) FROM entry")
            .fetch_one(&mut *db)
            .await?;
        while total > target as i64 {
            let (key, size): (String, i64) =
                sqlx::query_as("SELECT key,size FROM entry ORDER BY accessed LIMIT 1")
                    .fetch_one(&mut *db)
                    .await?;
            remove_if_present(&self.path(&key)).await?;
            sqlx::query("DELETE FROM entry WHERE key=?")
                .bind(key)
                .execute(&mut *db)
                .await?;
            total -= size;
        }
        Ok(())
    }
}

fn source_key(path: &Path) -> String {
    hex::encode(Sha256::digest(path.as_os_str().as_encoded_bytes()))
}

async fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path).await {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disk_limit_evicts_the_least_recently_accessed_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let first = "a".repeat(64);
        let second = "b".repeat(64);
        let third = "c".repeat(64);
        let data = Bytes::from_static(b"image");
        let cache = DiskCache::new(dir.path().into(), 10);
        cache.put(&first, &data, Path::new("first")).await.unwrap();
        cache
            .put(&second, &data, Path::new("second"))
            .await
            .unwrap();
        assert_eq!(cache.get(&first).await.unwrap(), Some(data.clone()));
        drop(cache);

        let cache = DiskCache::new(dir.path().into(), 10);
        cache.put(&third, &data, Path::new("third")).await.unwrap();
        assert!(cache.get(&second).await.unwrap().is_none());
        assert!(!cache.path(&second).exists());
        assert_eq!(cache.get(&first).await.unwrap(), Some(data.clone()));
        assert_eq!(cache.get(&third).await.unwrap(), Some(data));
        assert_eq!(
            fs::metadata(cache.path(&first)).await.unwrap().len()
                + fs::metadata(cache.path(&third)).await.unwrap().len(),
            10
        );
    }

    #[tokio::test]
    async fn removing_library_sources_only_discards_their_cached_images() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path().into(), 1024);
        let data = Bytes::from_static(b"image");
        let key = "a".repeat(64);
        let other = "b".repeat(64);
        cache
            .put(&key, &data, Path::new("/shelf/issue.cbz"))
            .await
            .unwrap();
        cache
            .put(&other, &data, Path::new("/another/issue.cbz"))
            .await
            .unwrap();
        cache
            .remove_sources(&["/shelf/issue.cbz".into()])
            .await
            .unwrap();
        assert!(!cache.path(&key).exists());
        assert!(cache.get(&key).await.unwrap().is_none());
        assert_eq!(cache.get(&other).await.unwrap(), Some(data));
    }
}
