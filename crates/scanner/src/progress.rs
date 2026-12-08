//! Progress of running library scans, kept in memory and announced at most once a second.

use komga_core::events::{Event, EventBus, ScanProgress};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Default)]
pub(crate) struct Running(Arc<Mutex<HashMap<String, ScanProgress>>>);

impl Running {
    pub fn snapshot(&self) -> HashMap<String, ScanProgress> {
        self.0.lock().expect("scan progress").clone()
    }

    pub fn start(&self, library: &str, events: EventBus) -> Reporter {
        let reporter = Reporter {
            running: self.clone(),
            library: library.to_owned(),
            events,
            announced: false,
            last: Instant::now(),
        };
        reporter.store(ScanProgress::Discovering { found: 0 });
        reporter
    }
}

/// Reports one scan. Dropping it, also after an error, ends the scan's progress.
pub(crate) struct Reporter {
    running: Running,
    library: String,
    events: EventBus,
    announced: bool,
    last: Instant,
}

impl Reporter {
    fn store(&self, progress: ScanProgress) {
        self.running
            .0
            .lock()
            .expect("scan progress")
            .insert(self.library.clone(), progress);
    }

    pub fn report(&mut self, progress: ScanProgress) {
        self.store(progress);
        // A scan shorter than the interval announces nothing.
        if self.last.elapsed() >= INTERVAL {
            self.announced = true;
            self.last = Instant::now();
            self.events
                .publish(Event::library_scan(&self.library, Some(progress)));
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        self.running
            .0
            .lock()
            .expect("scan progress")
            .remove(&self.library);
        if self.announced {
            self.events
                .publish(Event::library_scan(&self.library, None));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_is_visible_while_it_runs_and_gone_once_dropped() {
        let running = Running::default();
        let mut reporter = running.start("lib", EventBus::default());
        assert_eq!(
            running.snapshot()["lib"],
            ScanProgress::Discovering { found: 0 }
        );
        for done in 0..3 {
            reporter.report(ScanProgress::Processing { done, total: 3 });
        }
        // Announcements are throttled; the stored value never is.
        assert_eq!(
            running.snapshot()["lib"],
            ScanProgress::Processing { done: 2, total: 3 }
        );
        drop(reporter);
        assert!(running.snapshot().is_empty());
    }
}
