use futures_util::future::BoxFuture;
use komga_plugin::{Area, DataError, Plugin, PluginData, check_key, check_value};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use sqlx::SqlitePool;

const FORMAT_VERSION: u8 = 1;
const OVERHEAD: i64 = (1 + NONCE_LEN + 16) as i64;
const COOKIE_KEY: &str = "jar";

pub struct PluginDataStore {
    pool: SqlitePool,
    key: Option<[u8; 32]>,
}

impl PluginDataStore {
    pub fn new(pool: SqlitePool, key: Option<[u8; 32]>) -> Self {
        Self { pool, key }
    }

    pub(super) fn has_key(&self) -> bool {
        self.key.is_some()
    }

    pub async fn restore_cookies(&self, plugin_id: &str, plugin: &Plugin) -> Result<(), DataError> {
        if plugin_id != plugin.id() {
            return Err(DataError::Denied);
        }
        if let Some(cookies) = self.read(plugin_id, "cookies", COOKIE_KEY).await?
            && plugin.import_cookies(&cookies).is_err()
        {
            tracing::warn!("plugin cookie store could not be restored");
        }
        Ok(())
    }

    pub async fn persist_cookies(&self, plugin_id: &str, plugin: &Plugin) -> Result<(), DataError> {
        if plugin_id != plugin.id() {
            return Err(DataError::Denied);
        }
        plugin.persist_cookies(self).await
    }

    async fn read(&self, id: &str, area: &str, key: &str) -> Result<Option<Vec<u8>>, DataError> {
        if area != "storage" && !self.has_key() {
            return Ok(None);
        }

        let value: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT value FROM plugin_data WHERE plugin_id=? AND area=? AND key=?",
        )
        .bind(id)
        .bind(area)
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(value.and_then(|value| {
            if area == "storage" {
                return Some(value);
            }
            let plaintext = self.open(id, area, key, &value);
            if plaintext.is_none() {
                tracing::warn!("encrypted plugin data could not be opened");
            }
            plaintext
        }))
    }

    fn seal(&self, id: &str, area: &str, key: &str, bytes: &[u8]) -> Result<Vec<u8>, DataError> {
        let cipher = self.cipher().ok_or(DataError::Denied)?;
        let mut nonce = [0; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| crypto_error())?;
        let mut result = Vec::with_capacity(bytes.len() + OVERHEAD as usize);
        result.push(FORMAT_VERSION);
        result.extend(nonce);
        result.extend(bytes);
        let tag = cipher
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                aad(id, area, key),
                &mut result[1 + NONCE_LEN..],
            )
            .map_err(|_| crypto_error())?;
        result.extend_from_slice(tag.as_ref());
        Ok(result)
    }

    fn open(&self, id: &str, area: &str, key: &str, bytes: &[u8]) -> Option<Vec<u8>> {
        if bytes.first() != Some(&FORMAT_VERSION) {
            return None;
        }
        let (nonce, encrypted) = bytes.get(1..)?.split_at_checked(NONCE_LEN)?;
        let mut plaintext = encrypted.to_vec();
        let len = self
            .cipher()?
            .open_in_place(
                Nonce::try_assume_unique_for_key(nonce).ok()?,
                aad(id, area, key),
                &mut plaintext,
            )
            .ok()?
            .len();
        plaintext.truncate(len);
        Some(plaintext)
    }

    fn cipher(&self) -> Option<LessSafeKey> {
        UnboundKey::new(&AES_256_GCM, self.key.as_ref()?)
            .ok()
            .map(LessSafeKey::new)
    }
}

impl PluginData for PluginDataStore {
    fn get<'a>(
        &'a self,
        id: &'a str,
        area: Area,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, DataError>> {
        Box::pin(async move {
            check_key(key)?;
            self.read(id, area_name(area), key)
                .await?
                .map(|value| {
                    String::from_utf8(value)
                        .map_err(|_| DataError::Other("invalid plugin text".into()))
                })
                .transpose()
        })
    }

    fn set<'a>(
        &'a self,
        id: &'a str,
        area: Area,
        key: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), DataError>> {
        Box::pin(async move {
            check_key(key)?;
            check_value(value)?;
            let name = area_name(area);
            let (bytes, overhead) = match area {
                Area::Secrets => (self.seal(id, name, key, value.as_bytes())?, OVERHEAD),
                Area::Storage => (value.as_bytes().to_vec(), 0),
            };
            let mut tx = self
                .pool
                .begin_with("BEGIN IMMEDIATE")
                .await
                .map_err(database_error)?;
            let (count, total): (i64, i64) = sqlx::query_as(
                "SELECT count(*),
                        COALESCE(sum(length(CAST(key AS BLOB)) + max(0,length(value)-?)),0)
                 FROM plugin_data WHERE plugin_id=? AND area=? AND key<>?",
            )
            .bind(overhead)
            .bind(id)
            .bind(name)
            .bind(key)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
            if count >= 64 || total + (key.len() + value.len()) as i64 > 256 * 1024 {
                return Err(DataError::Limit);
            }
            sqlx::query(UPSERT)
                .bind(id)
                .bind(name)
                .bind(key)
                .bind(bytes)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            tx.commit().await.map_err(database_error)
        })
    }

    fn remove<'a>(
        &'a self,
        id: &'a str,
        area: Area,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), DataError>> {
        Box::pin(async move {
            check_key(key)?;
            if area == Area::Secrets && !self.has_key() {
                return Err(DataError::Denied);
            }
            sqlx::query("DELETE FROM plugin_data WHERE plugin_id=? AND area=? AND key=?")
                .bind(id)
                .bind(area_name(area))
                .bind(key)
                .execute(&self.pool)
                .await
                .map_err(database_error)?;
            Ok(())
        })
    }

    fn store_cookies<'a>(
        &'a self,
        id: &'a str,
        cookies: &'a [u8],
    ) -> BoxFuture<'a, Result<(), DataError>> {
        Box::pin(async move {
            if !self.has_key() {
                return Ok(());
            }
            if cookies.len() > 64 * 1024 {
                return Err(DataError::Limit);
            }
            let bytes = self.seal(id, "cookies", COOKIE_KEY, cookies)?;
            sqlx::query(UPSERT)
                .bind(id)
                .bind("cookies")
                .bind(COOKIE_KEY)
                .bind(bytes)
                .execute(&self.pool)
                .await
                .map_err(database_error)?;
            Ok(())
        })
    }
}

const UPSERT: &str = "INSERT INTO plugin_data(plugin_id,area,key,value) VALUES(?,?,?,?)
                     ON CONFLICT(plugin_id,area,key) DO UPDATE SET value=excluded.value";

fn area_name(area: Area) -> &'static str {
    match area {
        Area::Storage => "storage",
        Area::Secrets => "secrets",
    }
}

fn aad(id: &str, area: &str, key: &str) -> Aad<Vec<u8>> {
    Aad::from(format!("{id}\0{area}\0{key}").into_bytes())
}

fn crypto_error() -> DataError {
    DataError::Other("plugin data encryption failed".into())
}

fn database_error(_: sqlx::Error) -> DataError {
    DataError::Other("plugin data database operation failed".into())
}
