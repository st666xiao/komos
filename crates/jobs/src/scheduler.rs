use crate::{DEFAULT_PRIORITY, JobQueue, Task, enqueue_in};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

const SCHEDULE_POLL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct ScanSchedule {
    deadlines: HashMap<String, (Duration, Instant)>,
}

pub fn scan_interval(value: &str) -> Option<Duration> {
    let hours = match value {
        "HOURLY" => 1,
        "EVERY_6H" => 6,
        "EVERY_12H" => 12,
        "DAILY" => 24,
        "WEEKLY" => 7 * 24,
        _ => return None,
    };
    Some(Duration::from_secs(hours * 3600))
}

impl JobQueue {
    pub async fn enqueue_startup(&self) -> Result<(), sqlx::Error> {
        let mut transaction = self.pools.writer.begin().await?;
        let ids = sqlx::query_scalar::<_, String>(
            "SELECT id FROM library WHERE scan_on_startup = 1 ORDER BY id",
        )
        .fetch_all(&mut *transaction)
        .await?;

        for library_id in ids {
            enqueue_in(
                &mut transaction,
                &Task::ScanLibrary {
                    library_id,
                    deep: false,
                },
                DEFAULT_PRIORITY,
            )
            .await?;
        }
        transaction.commit().await
    }

    pub(crate) async fn schedule_due(
        &self,
        schedule: &mut ScanSchedule,
        now: Instant,
    ) -> Result<(), sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, String)>(
            "SELECT id, scan_interval FROM library WHERE scan_interval <> 'DISABLED' ORDER BY id",
        )
        .fetch_all(&self.pools.reader)
        .await?;

        let mut configured = HashSet::new();
        for (library_id, interval) in rows {
            let Some(interval) = scan_interval(&interval) else {
                continue;
            };
            configured.insert(library_id.clone());
            let (configured_interval, deadline) = schedule
                .deadlines
                .entry(library_id.clone())
                .or_insert((interval, now + interval));
            if interval != *configured_interval {
                (*configured_interval, *deadline) = (interval, now + interval);
            }
            if *deadline <= now {
                self.enqueue(
                    &Task::ScanLibrary {
                        library_id,
                        deep: false,
                    },
                    DEFAULT_PRIORITY,
                )
                .await?;
                *deadline = now + interval;
            }
        }

        schedule.deadlines.retain(|id, _| configured.contains(id));
        Ok(())
    }

    /// Enqueue configured startup scans and poll library intervals until shutdown.
    pub async fn schedule(&self, mut shutdown: watch::Receiver<bool>) -> Result<(), sqlx::Error> {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return Ok(());
        }
        self.enqueue_startup().await?;
        let mut schedule = ScanSchedule::default();
        let mut tick = tokio::time::interval(SCHEDULE_POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        while !*shutdown.borrow_and_update() && shutdown.has_changed().is_ok() {
            tokio::select! {
                _ = shutdown.changed() => {}
                _ = tick.tick() => self.schedule_due(&mut schedule, Instant::now()).await?,
            }
        }
        Ok(())
    }
}
