//! The turn limit: how long guest code may run without giving way.
//!
//! A turn starts when the host enters guest code and ends when the guest
//! returns or waits. Time in host functions is not counted, and neither is
//! any wait: the clock stands still in a host call, and starts from zero when
//! a task that gave the store up gets it back.
//!
//! Wasmtime's epoch deadline cannot do this alone. It is one absolute value
//! per store, so a deadline set for the turn also passes while the guest only
//! waits. Here an epoch does nothing but ask the clock.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::{CallHook, Store, UpdateDeadline};

use super::engine::Runtime;

/// The guest ran longer than a turn may last.
#[derive(Clone, Copy, Debug)]
pub struct TurnTooLong {
    pub limit: Duration,
}

impl std::fmt::Display for TurnTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a turn over {} ms", self.limit.as_millis())
    }
}

impl std::error::Error for TurnTooLong {}

/// Follows the turns of one store.
pub struct TurnClock {
    runtime: Arc<Runtime>,
    limit: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Set while guest code runs.
    since: Option<Instant>,
    /// From a yield at a tick until the guest goes on.
    gave_way: bool,
    /// Of this turn, before `since`.
    spent: Duration,
    total: Duration,
    longest: Duration,
}

impl TurnClock {
    /// Puts `store` under the limit. A guest that has run for a tick yields
    /// its thread at every tick; the tick after the limit traps it with
    /// [`TurnTooLong`].
    pub fn install<T: 'static>(
        store: &mut Store<T>,
        runtime: &Arc<Runtime>,
        limit: Duration,
    ) -> Arc<Self> {
        let clock = Arc::new(Self {
            runtime: Arc::clone(runtime),
            limit,
            state: Mutex::default(),
        });
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback({
            let clock = Arc::clone(&clock);
            move |_| {
                let spent = clock.spent();
                if spent > clock.limit {
                    return Err(TurnTooLong { limit: clock.limit }.into());
                }
                // Other guests moved the epoch while this one rested, so its
                // deadline is over as it starts. Yielding then would send a
                // short turn to the back of the queue, behind the busy ones.
                if spent < clock.runtime.ticker.tick() {
                    return Ok(UpdateDeadline::Continue(1));
                }
                clock.state().gave_way = true;
                Ok(UpdateDeadline::Yield(1))
            }
        });
        store.call_hook({
            let clock = Arc::clone(&clock);
            move |_, hook| {
                match hook {
                    CallHook::CallingWasm => clock.begin(),
                    CallHook::ReturningFromHost => clock.run(),
                    CallHook::CallingHost => clock.rest(),
                    CallHook::ReturningFromWasm => clock.end(),
                }
                Ok(())
            }
        });
        clock
    }

    /// A new turn, whose guest code runs from now on.
    fn begin(&self) {
        self.end();
        self.run();
    }

    fn run(&self) {
        let mut state = self.state();
        state.gave_way = false;
        if state.since.is_none() {
            state.since = Some(Instant::now());
            self.runtime.ticker.guest_runs();
        }
    }

    fn rest(&self) {
        self.pause(&mut self.state());
    }

    /// The turn is over: the guest returned, or gave the store up to wait.
    pub(super) fn end(&self) {
        let mut state = self.state();
        self.pause(&mut state);
        state.longest = state.longest.max(state.spent);
        state.spent = Duration::ZERO;
    }

    fn pause(&self, state: &mut State) {
        if let Some(since) = state.since.take() {
            let ran = since.elapsed();
            state.spent += ran;
            state.total += ran;
            self.runtime.ticker.guest_rests();
        }
    }

    /// Of the current turn.
    pub fn spent(&self) -> Duration {
        let state = self.state();
        state.spent + state.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    /// Whether the guest is in the middle of a turn and yielded at a tick.
    pub(super) fn gave_way(&self) -> bool {
        self.state().gave_way
    }

    /// Of every turn, on the wall clock: at least the processor time used.
    pub fn total(&self) -> Duration {
        self.state().total
    }

    pub fn longest(&self) -> Duration {
        self.state().longest
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A store can be dropped in the middle of a turn, while a guest yields.
impl Drop for TurnClock {
    fn drop(&mut self) {
        self.rest();
    }
}
