//! Shared heavy work gate and memory pressure gate for scanners, image workers, and novel tasks.
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

#[derive(Debug, Clone)]
pub struct HeavyWorkGate {
    semaphore: Arc<Semaphore>,
}

impl HeavyWorkGate {
    pub fn new(permits: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(permits.max(1))),
        }
    }

    pub fn semaphore(&self) -> &Arc<Semaphore> {
        &self.semaphore
    }
}

pub type RssReader = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

pub fn parse_proc_statm_rss_bytes(raw: &str, page_size: u64) -> Option<u64> {
    let resident_pages = raw.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    resident_pages.checked_mul(page_size.max(1))
}

pub fn read_proc_statm_rss_bytes_from(path: &Path, page_size: u64) -> Option<u64> {
    let raw = std::fs::read_to_string(path).ok()?;
    parse_proc_statm_rss_bytes(&raw, page_size)
}

#[cfg(target_os = "linux")]
fn linux_page_size() -> u64 {
    static PAGE_SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *PAGE_SIZE.get_or_init(|| {
        unsafe extern "C" {
            fn getpagesize() -> std::ffi::c_int;
        }
        let sz = unsafe { getpagesize() };
        if sz > 0 { sz as u64 } else { 4096 }
    })
}

pub fn read_self_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        read_proc_statm_rss_bytes_from(Path::new("/proc/self/statm"), linux_page_size())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Background work competes for memory in separate lanes: each lane may always keep one task
/// running, so an hours-long library scan cannot stop a novel search from making progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundLane {
    /// Library jobs.
    Jobs = 0,
    /// Unattended novel work: cache-ahead, tests, update checks.
    Novel = 1,
    /// A person is waiting for these: novel search and swap candidates.
    Search = 2,
}

const LANES: usize = 3;

struct MemoryPressureState {
    active_background: [usize; LANES],
    closed: bool,
    reader: RssReader,
}

struct MemoryPressureInner {
    target_bytes: u64,
    threshold_bytes: u64,
    poll_interval: Duration,
    state: Mutex<MemoryPressureState>,
    notify: Notify,
}

/// Soft memory pressure gate for background work.
///
/// When RSS exceeds 85% of `target_bytes`, new background tasks wait until RSS drops below 85%
/// or no other background tasks of the same lane remain active (always allowing 1 per lane).
/// Foreground requests never wait on this gate.
#[derive(Clone)]
pub struct MemoryPressureGate {
    inner: Arc<MemoryPressureInner>,
    lane: BackgroundLane,
}

pub struct BackgroundWorkGuard {
    inner: Arc<MemoryPressureInner>,
    lane: BackgroundLane,
}

impl Drop for BackgroundWorkGuard {
    fn drop(&mut self) {
        let mut st = self.inner.state.lock().unwrap();
        st.active_background[self.lane as usize] -= 1;
        self.inner.notify.notify_waiters();
    }
}

impl MemoryPressureGate {
    pub fn new(target_bytes: u64) -> Self {
        Self::with_reader(target_bytes, Arc::new(read_self_rss_bytes))
    }

    pub fn with_reader(target_bytes: u64, reader: RssReader) -> Self {
        let threshold_bytes = target_bytes.saturating_mul(85) / 100;
        Self {
            inner: Arc::new(MemoryPressureInner {
                target_bytes,
                threshold_bytes,
                poll_interval: Duration::from_millis(100),
                state: Mutex::new(MemoryPressureState {
                    active_background: [0; LANES],
                    closed: false,
                    reader,
                }),
                notify: Notify::new(),
            }),
            lane: BackgroundLane::Jobs,
        }
    }

    /// The same gate (shared RSS target and reader), admitting work in another lane.
    pub fn with_lane(&self, lane: BackgroundLane) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            lane,
        }
    }

    pub fn target_bytes(&self) -> u64 {
        self.inner.target_bytes
    }

    pub fn threshold_bytes(&self) -> u64 {
        self.inner.threshold_bytes
    }

    pub fn active_background(&self) -> usize {
        self.inner.state.lock().unwrap().active_background[self.lane as usize]
    }

    pub fn is_over_threshold(&self) -> bool {
        let reader = Arc::clone(&self.inner.state.lock().unwrap().reader);
        reader().is_some_and(|rss| rss > self.inner.threshold_bytes)
    }

    pub fn set_reader(&self, reader: RssReader) {
        self.inner.state.lock().unwrap().reader = reader;
        self.inner.notify.notify_waiters();
    }

    pub fn notify_rss_changed(&self) {
        self.inner.notify.notify_waiters();
    }

    pub fn close(&self) {
        self.inner.state.lock().unwrap().closed = true;
        self.inner.notify.notify_waiters();
    }

    pub fn is_closed(&self) -> bool {
        self.inner.state.lock().unwrap().closed
    }

    pub async fn acquire_background(&self) -> BackgroundWorkGuard {
        let lane = self.lane as usize;
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let reader = {
                let mut st = self.inner.state.lock().unwrap();
                if st.closed || st.active_background[lane] == 0 {
                    st.active_background[lane] += 1;
                    return BackgroundWorkGuard {
                        inner: Arc::clone(&self.inner),
                        lane: self.lane,
                    };
                }
                Arc::clone(&st.reader)
            };

            if !reader().is_some_and(|rss| rss > self.inner.threshold_bytes) {
                let mut st = self.inner.state.lock().unwrap();
                if st.closed
                    || st.active_background[lane] == 0
                    || !(st.reader)().is_some_and(|rss| rss > self.inner.threshold_bytes)
                {
                    st.active_background[lane] += 1;
                    return BackgroundWorkGuard {
                        inner: Arc::clone(&self.inner),
                        lane: self.lane,
                    };
                }
            }

            tokio::select! {
                biased;
                _ = notified => {}
                _ = tokio::time::sleep(self.inner.poll_interval) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn parse_proc_statm_extracts_resident_bytes() {
        assert_eq!(
            parse_proc_statm_rss_bytes("12000 3500 1000 500 0 2000 0\n", 4096),
            Some(3500 * 4096)
        );
        assert_eq!(parse_proc_statm_rss_bytes("12000", 4096), None);
        assert_eq!(parse_proc_statm_rss_bytes("", 4096), None);

        let dir = tempfile::tempdir().unwrap();
        let statm = dir.path().join("statm");
        std::fs::write(&statm, "2048 1024 512 1 0 512 0\n").unwrap();
        assert_eq!(
            read_proc_statm_rss_bytes_from(&statm, 4096),
            Some(1024 * 4096)
        );
    }

    #[tokio::test]
    async fn memory_pressure_gate_keeps_one_active_and_unblocks_when_dropped_or_rss_falls() {
        // None reader (macOS-like) never blocks background concurrency.
        let none_gate = MemoryPressureGate::with_reader(1000, Arc::new(|| None));
        let _n1 = none_gate.acquire_background().await;
        let _n2 = tokio::time::timeout(Duration::from_millis(50), none_gate.acquire_background())
            .await
            .expect("None RSS reader must not block");
        assert_eq!(none_gate.active_background(), 2);

        // 1000 byte target -> 850 byte threshold.
        let rss = Arc::new(AtomicU64::new(800));
        let rss_reader = Arc::clone(&rss);
        let gate = MemoryPressureGate::with_reader(
            1000,
            Arc::new(move || Some(rss_reader.load(Ordering::SeqCst))),
        );
        assert_eq!(gate.threshold_bytes(), 850);

        // Under threshold (800 <= 850): multiple background guards allowed.
        let g1 = gate.acquire_background().await;
        let g2 = tokio::time::timeout(Duration::from_millis(50), gate.acquire_background())
            .await
            .expect("<= 85% RSS should allow concurrent background work");
        assert_eq!(gate.active_background(), 2);
        drop(g2);
        drop(g1);
        assert_eq!(gate.active_background(), 0);

        // Over threshold (900 > 850): 1st background task is admitted, 2nd waits.
        rss.store(900, Ordering::SeqCst);
        let first = gate.acquire_background().await;
        assert_eq!(gate.active_background(), 1);

        let gate_clone = gate.clone();
        let second_task = tokio::spawn(async move { gate_clone.acquire_background().await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(
            !second_task.is_finished(),
            "2nd background task must pause when RSS > 85%"
        );

        // Dropping a cancelled waiter does not leak active_background.
        assert!(
            tokio::time::timeout(Duration::from_millis(20), gate.acquire_background())
                .await
                .is_err()
        );
        assert_eq!(gate.active_background(), 1);

        // Dropping the 1st guard unblocks the waiting 2nd task immediately (active stays 1).
        drop(first);
        let second = tokio::time::timeout(Duration::from_millis(200), second_task)
            .await
            .expect("2nd task should unblock when 1st finishes")
            .unwrap();
        assert_eq!(gate.active_background(), 1);

        // While 2nd holds the slot and RSS > 85%, a 3rd waits until RSS drops <= 85%.
        let gate_clone2 = gate.clone();
        let third_task = tokio::spawn(async move { gate_clone2.acquire_background().await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!third_task.is_finished());

        rss.store(800, Ordering::SeqCst);
        gate.notify_rss_changed();
        let third = tokio::time::timeout(Duration::from_millis(200), third_task)
            .await
            .expect("3rd task should unblock immediately when RSS drops <= 85%")
            .unwrap();
        assert_eq!(gate.active_background(), 2);
        drop(second);
        drop(third);
        assert_eq!(gate.active_background(), 0);
    }

    #[tokio::test]
    async fn each_lane_keeps_one_task_under_pressure() {
        let jobs = MemoryPressureGate::with_reader(1000, Arc::new(|| Some(900)));
        let novel = jobs.with_lane(BackgroundLane::Novel);

        let _scan = jobs.acquire_background().await;
        let wait = Duration::from_millis(200);
        let _search = tokio::time::timeout(wait, novel.acquire_background())
            .await
            .expect("a running scan must not stop the first novel task");
        assert_eq!(
            (jobs.active_background(), novel.active_background()),
            (1, 1)
        );

        for gate in [&jobs, &novel] {
            assert!(
                tokio::time::timeout(wait, gate.acquire_background())
                    .await
                    .is_err()
            );
        }
        // A running novel task is not a reason to hold back a lane that is empty either.
        drop(_scan);
        tokio::time::timeout(wait, jobs.acquire_background())
            .await
            .expect("the jobs lane is empty again");
    }
}
