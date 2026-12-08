use std::future::Future;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RequestPriority {
    #[default]
    Foreground,
    Background,
}

#[derive(Debug)]
pub struct PriorityPermit {
    _total: OwnedSemaphorePermit,
    _bg: Option<OwnedSemaphorePermit>,
}

/// Deadlock-free tiered concurrency gate reserving at least 1/4 of permits
/// (minimum 1 when total >= 2; shared 1/1 when total == 1) for Foreground work.
#[derive(Debug)]
pub struct PriorityGate {
    total_limit: usize,
    bg_limit: usize,
    total_sem: Arc<Semaphore>,
    bg_sem: Arc<Semaphore>,
}

impl PriorityGate {
    pub fn new(limit: usize) -> Self {
        let total_limit = limit.max(1);
        let reserved = if total_limit <= 1 {
            0
        } else {
            total_limit.div_ceil(4).max(1)
        };
        let bg_limit = (total_limit - reserved).max(1);
        Self {
            total_limit,
            bg_limit,
            total_sem: Arc::new(Semaphore::new(total_limit)),
            bg_sem: Arc::new(Semaphore::new(bg_limit)),
        }
    }

    pub fn total_limit(&self) -> usize {
        self.total_limit
    }

    pub fn bg_limit(&self) -> usize {
        self.bg_limit
    }

    pub fn reserved_for_foreground(&self) -> usize {
        if self.total_limit <= 1 {
            0
        } else {
            self.total_limit - self.bg_limit
        }
    }

    /// Lock ordering is always `bg_sem` -> `total_sem` (never reversed), preventing deadlock.
    pub async fn acquire(&self, priority: RequestPriority) -> PriorityPermit {
        match priority {
            RequestPriority::Foreground => {
                let total = self
                    .total_sem
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("priority gate total semaphore closed");
                PriorityPermit {
                    _total: total,
                    _bg: None,
                }
            }
            RequestPriority::Background => {
                let bg = self
                    .bg_sem
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("priority gate bg semaphore closed");
                let total = self
                    .total_sem
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("priority gate total semaphore closed");
                PriorityPermit {
                    _total: total,
                    _bg: Some(bg),
                }
            }
        }
    }
}

#[derive(Debug)]
struct BudgetState {
    remaining: Duration,
    active_elapsed: Duration,
    active_since: Option<Instant>,
    pause_count: usize,
}

#[derive(Debug)]
struct ExecutionBudgetInner {
    state: Mutex<BudgetState>,
    notify: Notify,
}

/// Active execution budget that pauses whenever a task is waiting in a concurrency queue.
#[derive(Debug)]
pub struct ExecutionBudget {
    inner: Arc<ExecutionBudgetInner>,
}

pub struct BudgetPauseGuard {
    inner: Arc<ExecutionBudgetInner>,
}

impl Drop for BudgetPauseGuard {
    fn drop(&mut self) {
        let mut st = self.inner.state.lock().unwrap();
        if st.pause_count > 0 {
            st.pause_count -= 1;
        }
        if st.pause_count == 0 && st.active_since.is_none() {
            st.active_since = Some(Instant::now());
            self.inner.notify.notify_waiters();
        }
    }
}

impl ExecutionBudget {
    pub fn new(limit: Duration) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(ExecutionBudgetInner {
                state: Mutex::new(BudgetState {
                    remaining: limit,
                    active_elapsed: Duration::ZERO,
                    active_since: Some(Instant::now()),
                    pause_count: 0,
                }),
                notify: Notify::new(),
            }),
        })
    }

    /// Creates a budget that only tracks active elapsed time and pauses
    /// `run_with_pausable_timeout` during queue waits without enforcing a total deadline.
    pub fn pause_only() -> Arc<Self> {
        Self::new(Duration::from_secs(365 * 24 * 3600))
    }

    pub fn pause(&self) -> BudgetPauseGuard {
        let mut st = self.inner.state.lock().unwrap();
        if st.pause_count == 0 {
            if let Some(since) = st.active_since.take() {
                let delta = since.elapsed();
                st.active_elapsed += delta;
                st.remaining = st.remaining.saturating_sub(delta);
            }
        }
        st.pause_count += 1;
        self.inner.notify.notify_waiters();
        BudgetPauseGuard {
            inner: Arc::clone(&self.inner),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.inner.state.lock().unwrap().pause_count > 0
    }

    pub fn active_elapsed(&self) -> Duration {
        let st = self.inner.state.lock().unwrap();
        let tail = st.active_since.map(|s| s.elapsed()).unwrap_or_default();
        st.active_elapsed + tail
    }

    pub fn remaining(&self) -> Duration {
        let st = self.inner.state.lock().unwrap();
        let tail = st.active_since.map(|s| s.elapsed()).unwrap_or_default();
        st.remaining.saturating_sub(tail)
    }

    pub async fn wait_expired(&self) {
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let wait_dur = {
                let st = self.inner.state.lock().unwrap();
                if st.pause_count > 0 {
                    None
                } else {
                    let tail = st.active_since.map(|s| s.elapsed()).unwrap_or_default();
                    let rem = st.remaining.saturating_sub(tail);
                    if rem.is_zero() {
                        return;
                    }
                    Some(rem)
                }
            };

            match wait_dur {
                None => notified.await,
                Some(rem) => {
                    tokio::select! {
                        biased;
                        _ = notified => {}
                        _ = tokio::time::sleep(rem) => {}
                    }
                }
            }
        }
    }

    pub async fn run_with_budget<F, T>(
        budget: &Arc<ExecutionBudget>,
        fut: F,
    ) -> Result<T, BudgetElapsed>
    where
        F: Future<Output = T>,
    {
        tokio::select! {
            biased;
            res = fut => Ok(res),
            _ = budget.wait_expired() => Err(BudgetElapsed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetElapsed;

async fn wait_pausable_duration(parent: &ExecutionBudget, limit: Duration) {
    let mut local_rem = limit;
    loop {
        if local_rem.is_zero() {
            return;
        }
        let notified = parent.inner.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if parent.is_paused() {
            notified.await;
            continue;
        }
        let started = Instant::now();
        tokio::select! {
            biased;
            _ = notified => {
                local_rem = local_rem.saturating_sub(started.elapsed());
            }
            _ = tokio::time::sleep(local_rem) => {
                return;
            }
        }
    }
}

/// Runs `fut` with a timeout of `limit`, pausing the countdown whenever the
/// active `RequestContext`'s `ExecutionBudget` is paused in a queue.
pub async fn run_with_pausable_timeout<F, T>(limit: Duration, fut: F) -> Result<T, BudgetElapsed>
where
    F: Future<Output = T>,
{
    if let Some(parent) = current_request_context().budget {
        tokio::select! {
            biased;
            res = fut => Ok(res),
            _ = wait_pausable_duration(&parent, limit) => Err(BudgetElapsed),
        }
    } else {
        tokio::time::timeout(limit, fut)
            .await
            .map_err(|_| BudgetElapsed)
    }
}

/// Cooperative cancellation signal used when a blocking JS future is dropped.
#[derive(Debug, Default)]
pub struct JsCancelSignal {
    cancelled: AtomicBool,
    notify: Notify,
}

impl JsCancelSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RequestContext {
    pub priority: RequestPriority,
    pub budget: Option<Arc<ExecutionBudget>>,
}

tokio::task_local! {
    static REQUEST_CTX: RequestContext;
}

pub async fn with_request_context<F: Future>(ctx: RequestContext, fut: F) -> F::Output {
    REQUEST_CTX.scope(ctx, fut).await
}

pub fn current_request_context() -> RequestContext {
    REQUEST_CTX.try_with(Clone::clone).unwrap_or_default()
}

pub async fn acquire_with_budget_pause(gate: &PriorityGate) -> PriorityPermit {
    let ctx = current_request_context();
    let _pause = ctx.budget.as_ref().map(|b| b.pause());
    gate.acquire(ctx.priority).await
}
