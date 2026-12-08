use crate::novel::crypto::NovelCrypto;
use cookie_store::CookieStore;
use komga_db::DbPools;
use komga_legado::CookieStoreProvider;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::Notify;
use url::Url;

pub(crate) struct DbCookieStore {
    stores: RwLock<HashMap<String, CookieStore>>,
    dirty: Mutex<HashSet<String>>,
    notify: Notify,
    flush_lock: tokio::sync::Mutex<()>,
    pools: DbPools,
    crypto: Arc<NovelCrypto>,
}

impl DbCookieStore {
    pub(crate) fn new(pools: DbPools, crypto: Arc<NovelCrypto>) -> Self {
        Self {
            stores: RwLock::new(HashMap::new()),
            dirty: Mutex::new(HashSet::new()),
            notify: Notify::new(),
            flush_lock: tokio::sync::Mutex::new(()),
            pools,
            crypto,
        }
    }

    pub(crate) async fn load_all(&self) -> anyhow::Result<()> {
        let rows: Vec<(String, Vec<u8>)> =
            sqlx::query_as("SELECT source_url, cookies_enc FROM novel_source_cookie")
                .fetch_all(&self.pools.reader)
                .await?;
        let mut loaded = HashMap::new();
        for (source_url, blob) in rows {
            match self.crypto.decrypt(&blob) {
                Ok(plain) => {
                    if let Ok(store) = cookie_store::serde::json::load_all(Cursor::new(plain)) {
                        loaded.insert(source_url, store);
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        domain = %crate::novel::security::url_domain(&source_url),
                        error = %err,
                        "failed to decrypt stored source cookies"
                    );
                }
            }
        }
        *self.stores.write().unwrap() = loaded;
        Ok(())
    }

    pub(crate) fn has_cookies(&self, source_url: &str) -> bool {
        let stores = self.stores.read().unwrap();
        stores
            .get(source_url.trim())
            .is_some_and(|store| store.iter_any().next().is_some())
    }

    pub(crate) fn notify_handle(&self) -> &Notify {
        &self.notify
    }

    pub(crate) async fn flush(&self) -> anyhow::Result<()> {
        let _guard = self.flush_lock.lock().await;
        let dirty_urls: Vec<String> = {
            let mut dirty = self.dirty.lock().unwrap();
            dirty.drain().collect()
        };
        if dirty_urls.is_empty() {
            return Ok(());
        }

        let mut snapshots = Vec::with_capacity(dirty_urls.len());
        {
            let stores = self.stores.read().unwrap();
            for url in dirty_urls {
                if let Some(store) = stores.get(&url).filter(|s| s.iter_any().next().is_some()) {
                    let mut buf = Vec::new();
                    if cookie_store::serde::json::save_incl_expired_and_nonpersistent(
                        store, &mut buf,
                    )
                    .is_ok()
                    {
                        snapshots.push((url, Some(buf)));
                    }
                } else {
                    snapshots.push((url, None));
                }
            }
        }

        for (url, payload) in snapshots {
            match payload {
                Some(json_bytes) => {
                    let enc = self.crypto.encrypt(&json_bytes)?;
                    sqlx::query(
                        "INSERT INTO novel_source_cookie (source_url, cookies_enc, updated_at)
                         VALUES (?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
                         ON CONFLICT(source_url) DO UPDATE SET
                           cookies_enc = excluded.cookies_enc,
                           updated_at = excluded.updated_at",
                    )
                    .bind(&url)
                    .bind(&enc)
                    .execute(&self.pools.writer)
                    .await?;
                }
                None => {
                    sqlx::query("DELETE FROM novel_source_cookie WHERE source_url = ?")
                        .bind(&url)
                        .execute(&self.pools.writer)
                        .await?;
                }
            }
        }
        Ok(())
    }

    fn mark_dirty(&self, source_url: &str) {
        self.dirty
            .lock()
            .unwrap()
            .insert(source_url.trim().to_owned());
        self.notify.notify_one();
    }
}

impl CookieStoreProvider for DbCookieStore {
    fn get_header(&self, source_url: &str, url: &str) -> Option<String> {
        let url = Url::parse(url).ok()?;
        let stores = self.stores.read().unwrap();
        let value = stores
            .get(source_url.trim())?
            .get_request_values(&url)
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        (!value.is_empty()).then_some(value)
    }

    fn set_from_header(&self, source_url: &str, url: &str, set_cookie: &str) {
        let Ok(url) = Url::parse(url) else {
            return;
        };
        let key = source_url.trim().to_owned();
        {
            let mut stores = self.stores.write().unwrap();
            let _ = stores
                .entry(key.clone())
                .or_default()
                .parse(set_cookie, &url);
        }
        self.mark_dirty(&key);
    }

    fn remove(&self, source_url: &str, url: &str, name: &str) {
        let Ok(url) = Url::parse(url) else {
            return;
        };
        let key = source_url.trim().to_owned();
        let changed = {
            let mut stores = self.stores.write().unwrap();
            let Some(store) = stores.get_mut(&key) else {
                return;
            };
            let matches: Vec<_> = store
                .matches(&url)
                .iter()
                .filter(|cookie| cookie.name() == name)
                .map(|cookie| (String::from(&cookie.domain), String::from(&cookie.path)))
                .collect();
            let any = !matches.is_empty();
            for (domain, path) in matches {
                store.remove(&domain, &path, name);
            }
            any
        };
        if changed {
            self.mark_dirty(&key);
        }
    }

    fn clear(&self, source_url: &str) {
        let key = source_url.trim().to_owned();
        self.stores.write().unwrap().remove(&key);
        self.mark_dirty(&key);
    }
}
