use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use wasmtime::Engine;

#[derive(Default)]
struct State {
    calls: usize,
    ticks: u64,
    stopped: bool,
}

type Clock = (Mutex<State>, Condvar);

pub(crate) struct Epoch {
    clock: Arc<Clock>,
    thread: Option<JoinHandle<()>>,
}

impl Epoch {
    pub(crate) fn new(engine: Engine) -> io::Result<Self> {
        let clock = Arc::new(Clock::default());
        let thread_clock = Arc::clone(&clock);
        let thread = thread::Builder::new()
            .name("plugin-epoch".into())
            .spawn(move || tick(&thread_clock, &engine))?;
        Ok(Self {
            clock,
            thread: Some(thread),
        })
    }

    pub(crate) fn active(&self) -> Active<'_> {
        let (lock, ready) = &*self.clock;
        let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
        state.calls += 1;
        if state.calls == 1 {
            ready.notify_one();
        }
        Active(self)
    }

    pub(crate) fn ticks(&self) -> u64 {
        self.clock
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .ticks
    }
}

impl Drop for Epoch {
    fn drop(&mut self) {
        let (lock, ready) = &*self.clock;
        lock.lock()
            .unwrap_or_else(|error| error.into_inner())
            .stopped = true;
        ready.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) struct Active<'a>(&'a Epoch);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let (lock, ready) = &*self.0.clock;
        let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
        state.calls -= 1;
        if state.calls == 0 {
            ready.notify_one();
        }
    }
}

fn tick(clock: &Clock, engine: &Engine) {
    let (lock, ready) = clock;
    let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
    loop {
        state = ready
            .wait_while(state, |state| !state.stopped && state.calls == 0)
            .unwrap_or_else(|error| error.into_inner());
        if state.stopped {
            return;
        }
        let (next, elapsed) = ready
            .wait_timeout_while(state, Duration::from_millis(10), |state| {
                !state.stopped && state.calls != 0
            })
            .unwrap_or_else(|error| error.into_inner());
        state = next;
        if elapsed.timed_out() && state.calls != 0 && !state.stopped {
            engine.increment_epoch();
            state.ticks += 1;
        }
    }
}
