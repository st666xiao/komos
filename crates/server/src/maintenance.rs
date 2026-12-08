use komga_db::AuthRepo;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use tokio::time::{self, MissedTickBehavior};

pub(super) async fn run(
    auth_repo: AuthRepo,
    login_attempt_retention_days: u32,
    shutdown: oneshot::Receiver<()>,
) {
    let mut interval = time::interval(Duration::from_secs(3600));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);

    tokio::select! {
        biased;
        _ = shutdown => {}
        _ = async {
            loop {
                // Tokio delivers the first tick immediately on startup.
                interval.tick().await;
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64;
                match auth_repo.cleanup_expired_auth(now, login_attempt_retention_days).await {
                    Ok((sessions, login_attempts, authentication_activity)) => {
                        tracing::info!(sessions, login_attempts, authentication_activity, "auth cleanup complete");
                    }
                    Err(error) => tracing::warn!(%error, "auth cleanup failed"),
                }
            }
        } => {}
    }
}
