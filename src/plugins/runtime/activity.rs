//! Whether an instance does anything: runs, or has the host do something.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub(super) struct Activity(Mutex<State>);

struct State {
    last: Instant,
    /// Calls to the host that are open.
    calls: usize,
}

impl Activity {
    pub(super) fn new() -> Self {
        Self(Mutex::new(State {
            last: Instant::now(),
            calls: 0,
        }))
    }

    /// Code of the guest ran.
    pub(super) fn now(&self) {
        self.state().last = Instant::now();
    }

    pub(super) fn call_begins(&self) {
        self.state().calls += 1;
    }

    pub(super) fn call_ends(&self) {
        let mut state = self.state();
        state.calls -= 1;
        state.last = Instant::now();
    }

    /// Resolves once there was none for this long, from now on. What was
    /// before does not count: an answer can be here before the poll that gave
    /// it is over and noted.
    pub(super) async fn none_for(&self, long: Duration) {
        let asked = Instant::now();
        loop {
            let since = {
                let state = self.state();
                if state.calls > 0 {
                    Duration::ZERO
                } else {
                    state.last.max(asked).elapsed()
                }
            };
            match long.checked_sub(since) {
                Some(left) if !left.is_zero() => tokio::time::sleep(left).await,
                _ => return,
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
