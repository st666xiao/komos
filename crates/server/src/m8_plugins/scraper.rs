use std::time::{Duration, Instant};

use komga_ext::{DETAIL_LIMIT, Scraper};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tokio::sync::{Mutex, watch};

use super::{PluginError, db_error};

pub(super) const ID: &str = "scraper";
const HEALTH_TTL: Duration = Duration::from_secs(30);

pub(super) struct BuiltinScraper {
    client: Option<Scraper>,
    enabled: watch::Sender<bool>,
    health: Mutex<Option<(Instant, bool)>>,
}

impl BuiltinScraper {
    pub fn new(origin: &str) -> Self {
        Self {
            client: Scraper::new(origin).ok(),
            enabled: watch::Sender::new(true),
            health: Mutex::default(),
        }
    }

    pub fn enabled(&self) -> bool {
        *self.enabled.borrow()
    }

    pub fn changes(&self) -> watch::Receiver<bool> {
        self.enabled.subscribe()
    }

    pub async fn load(&self, pool: &SqlitePool) -> Result<(), PluginError> {
        let enabled = sqlx::query_scalar("SELECT enabled FROM plugin_scraper WHERE id=1")
            .fetch_optional(pool)
            .await;
        match enabled {
            Ok(enabled) => {
                self.enabled.send_replace(enabled.unwrap_or(true));
                Ok(())
            }
            Err(error) => {
                self.enabled.send_replace(false);
                Err(db_error(error))
            }
        }
    }

    pub async fn change(&self, pool: &SqlitePool, enabled: bool) -> Result<(), PluginError> {
        if enabled != self.enabled() {
            sqlx::query(
                "INSERT INTO plugin_scraper(id,enabled) VALUES(1,?)
                         ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled",
            )
            .bind(enabled)
            .execute(pool)
            .await
            .map_err(db_error)?;
            self.enabled.send_replace(enabled);
            tracing::info!(
                plugin_id = ID,
                enabled,
                action = "configure",
                "plugin changed"
            );
        }
        Ok(())
    }

    pub async fn describe(&self) -> Value {
        let mut changes = self.changes();
        let healthy = tokio::select! {
            biased;
            _ = changes.wait_for(|enabled| !*enabled) => false,
            healthy = self.healthy() => healthy,
        };
        let enabled = self.enabled();
        let status = if !enabled {
            "disabled"
        } else if healthy {
            "ok"
        } else {
            "unavailable"
        };
        Self::metadata(enabled, status)
    }

    pub fn summary(&self) -> Value {
        let enabled = self.enabled();
        Self::metadata(enabled, if enabled { "unknown" } else { "disabled" })
    }

    fn metadata(enabled: bool, status: &str) -> Value {
        json!({
            "id": ID,
            "kind": "service",
            "name": "采集器",
            "builtin": true,
            "access": "all",
            "enabled": enabled,
            "status": status,
        })
    }

    async fn healthy(&self) -> bool {
        let Some(client) = &self.client else {
            return false;
        };
        let mut cache = self.health.lock().await;
        if let Some((at, healthy)) = *cache
            && at.elapsed() < HEALTH_TTL
        {
            return healthy;
        }
        let healthy = client
            .get("/health", DETAIL_LIMIT)
            .await
            .and_then(|response| response.json::<Value>())
            .is_ok_and(|body| body["status"] == "ok");
        *cache = Some((Instant::now(), healthy));
        healthy
    }
}
