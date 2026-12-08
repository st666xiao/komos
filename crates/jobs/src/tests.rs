use super::*;
use crate::scheduler::ScanSchedule;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

async fn fixture() -> JobQueue {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::migrate!("../db/migrations").run(&pool).await.unwrap();
    JobQueue::new(DbPools {
        reader: pool.clone(),
        writer: pool,
    })
}

fn scan(id: &str, deep: bool) -> Task {
    Task::ScanLibrary {
        library_id: id.into(),
        deep,
    }
}

#[tokio::test]
async fn dedupe_preserves_deep_scan_and_priority() {
    let queue = fixture().await;
    queue
        .enqueue(&scan("standard", false), DEFAULT_PRIORITY)
        .await
        .unwrap();
    queue.request_scan("manual", true).await.unwrap();
    queue
        .enqueue(&scan("manual", false), DEFAULT_PRIORITY)
        .await
        .unwrap();

    let claim = queue.claim().await.unwrap().unwrap();
    assert_eq!(claim.task, scan("manual", true));
    assert_eq!(claim.priority, HIGHEST_PRIORITY);
    assert!(queue.claim().await.unwrap().is_none());

    queue.finish(&claim).await.unwrap();
    let claim = queue.claim().await.unwrap().unwrap();
    assert_eq!(claim.task, scan("standard", false));
    queue.finish(&claim).await.unwrap();
    assert!(queue.claim().await.unwrap().is_none());
}

#[tokio::test]
async fn old_claim_does_not_confirm_a_new_generation() {
    let queue = fixture().await;
    queue
        .enqueue(&scan("same", false), DEFAULT_PRIORITY)
        .await
        .unwrap();
    let old = queue.claim().await.unwrap().unwrap();
    queue.request_scan("same", true).await.unwrap();
    assert!(queue.claim().await.unwrap().is_none());
    queue.finish(&old).await.unwrap();

    let new = queue.claim().await.unwrap().unwrap();
    assert_eq!(new.task, scan("same", true));
    assert_ne!(new.owner, old.owner);
    assert!(new.generation > old.generation);
    queue.finish(&old).await.unwrap();
    assert!(queue.renew(&new).await.unwrap());
    queue.finish(&new).await.unwrap();
    assert!(queue.claim().await.unwrap().is_none());
}

#[tokio::test]
async fn expired_owner_is_replaced_and_cannot_write() {
    let queue = fixture().await;
    queue.request_scan("interrupted", false).await.unwrap();
    let interrupted = queue.claim().await.unwrap().unwrap();
    sqlx::query("UPDATE job SET lease_until_ms = 0")
        .execute(&queue.pools.writer)
        .await
        .unwrap();
    assert!(!queue.renew(&interrupted).await.unwrap());
    let new_queue = JobQueue::new(queue.pools.clone());
    let recovered = new_queue.claim().await.unwrap().unwrap();
    assert_eq!(recovered.task, interrupted.task);
    assert_ne!(recovered.owner, interrupted.owner);
    let mut transaction = queue.pools.writer.begin().await.unwrap();
    assert!(interrupted.guard(&mut transaction).await.is_err());
    recovered.guard(&mut transaction).await.unwrap();
    transaction.rollback().await.unwrap();
    new_queue.finish(&recovered).await.unwrap();
    assert!(queue.claim().await.unwrap().is_none());
}

#[tokio::test]
async fn failures_back_off_and_remain_visible_until_resubmitted() {
    let queue = fixture().await;
    queue.request_scan("failed", false).await.unwrap();

    for attempt in 1..=MAX_ATTEMPTS {
        assert!(
            queue
                .run_once(|_| async { anyhow::bail!("synthetic failure") })
                .await
                .unwrap()
        );
        let failures = queue.failures().await.unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].attempts, attempt);
        assert_eq!(failures[0].error, "synthetic failure");
        assert_eq!(failures[0].permanent, attempt == MAX_ATTEMPTS);
        assert!(queue.claim().await.unwrap().is_none());
        sqlx::query("UPDATE job SET available_at_ms = 0")
            .execute(&queue.pools.writer)
            .await
            .unwrap();
    }

    assert!(queue.claim().await.unwrap().is_none());
    queue.request_scan("failed", false).await.unwrap();
    assert!(queue.failures().await.unwrap().is_empty());
    assert!(queue.run_once(|_| async { Ok(()) }).await.unwrap());
    assert!(queue.claim().await.unwrap().is_none());
}

#[tokio::test]
async fn enqueue_inside_handler_transaction_rolls_back_with_it() {
    let queue = fixture().await;
    let mut transaction = queue.pools.writer.begin().await.unwrap();
    enqueue_in(&mut transaction, &scan("atomic", false), DEFAULT_PRIORITY)
        .await
        .unwrap();
    transaction.rollback().await.unwrap();
    assert!(queue.claim().await.unwrap().is_none());
}

#[tokio::test]
async fn heartbeat_retains_ownership_while_handler_awaits_and_shutdown_drains() {
    let backing = fixture().await;
    let lease = Duration::from_millis(300);
    let queue = JobQueue::with_lease_duration(backing.pools.clone(), lease);
    queue.request_scan("heartbeat", false).await.unwrap();
    queue
        .enqueue(&scan("next", false), DEFAULT_PRIORITY)
        .await
        .unwrap();
    let handler_started = Arc::new(Notify::new());
    let handler_release = Arc::new(Notify::new());
    let handled = Arc::new(AtomicUsize::new(0));
    let (stop, shutdown) = watch::channel(false);
    let worker = tokio::spawn({
        let queue = queue.clone();
        let handler_started = handler_started.clone();
        let handler_release = handler_release.clone();
        let handled = handled.clone();
        async move {
            queue
                .run(
                    move |_| {
                        let handler_started = handler_started.clone();
                        let handler_release = handler_release.clone();
                        let handled = handled.clone();
                        async move {
                            handled.fetch_add(1, Ordering::Relaxed);
                            handler_started.notify_one();
                            handler_release.notified().await;
                            Ok(())
                        }
                    },
                    shutdown,
                )
                .await
                .unwrap();
        }
    });
    handler_started.notified().await;
    tokio::time::sleep(lease * 2).await;
    assert!(queue.claim().await.unwrap().is_none());
    stop.send(true).unwrap();
    handler_release.notify_one();
    worker.await.unwrap();
    assert_eq!(handled.load(Ordering::Relaxed), 1);
    assert_eq!(
        queue.claim().await.unwrap().unwrap().task,
        scan("next", false)
    );
}

#[tokio::test]
async fn startup_and_periodic_schedules_use_library_options() {
    let queue = fixture().await;
    sqlx::query(
        "INSERT INTO library (id, name, root, scan_interval, scan_on_startup) VALUES
        ('startup', 'startup', '/synthetic/a', 'DISABLED', 1),
        ('hourly', 'hourly', '/synthetic/b', 'HOURLY', 0)",
    )
    .execute(&queue.pools.writer)
    .await
    .unwrap();
    queue.enqueue_startup().await.unwrap();
    let startup = queue.claim().await.unwrap().unwrap();
    assert_eq!(startup.task, scan("startup", false));
    queue.finish(&startup).await.unwrap();

    let mut schedule = ScanSchedule::default();
    let now = Instant::now();
    queue.schedule_due(&mut schedule, now).await.unwrap();
    assert!(queue.claim().await.unwrap().is_none());
    queue
        .schedule_due(&mut schedule, now + Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(
        queue.claim().await.unwrap().unwrap().task,
        scan("hourly", false)
    );
    assert_eq!(
        scan_interval("EVERY_6H"),
        Some(Duration::from_secs(6 * 3600))
    );
    assert_eq!(
        scan_interval("EVERY_12H"),
        Some(Duration::from_secs(12 * 3600))
    );
    assert_eq!(scan_interval("DAILY"), Some(Duration::from_secs(24 * 3600)));
    assert_eq!(
        scan_interval("WEEKLY"),
        Some(Duration::from_secs(7 * 24 * 3600))
    );
    assert_eq!(scan_interval("DISABLED"), None);
}
