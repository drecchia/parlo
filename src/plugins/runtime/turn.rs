//! The turn limit: how long guest code may run without giving way.
//!
//! A turn starts when the host enters guest code and ends when the guest
//! returns or waits. What the host does for the guest meanwhile is part of
//! it, and so is guest code that such a call runs in turn, as `realloc` for a
//! list it returns: neither starts a new turn. The clock runs only while the
//! store's event loop is polled, so neither a wait nor the time a guest that
//! gave way stands in line counts.
//!
//! Wasmtime's epoch deadline cannot do this alone. It is one absolute value
//! per store, so a deadline set for the turn also passes while the guest only
//! waits. Here an epoch does nothing but ask the clock.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::component::TaskGroupId;
use wasmtime::{CallHook, Store, UpdateDeadline};

use super::ticker::Ticker;

/// The guest ran longer than a turn may last.
#[derive(Clone, Copy, Debug)]
pub(super) struct TurnTooLong {
    pub(super) limit: Duration,
}

impl std::fmt::Display for TurnTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a turn over {} ms", self.limit.as_millis())
    }
}

impl std::error::Error for TurnTooLong {}

/// Follows the turns of one store.
pub(super) struct TurnClock {
    ticker: Arc<Ticker>,
    limit: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// When the poll that is going on began.
    poll: Option<Instant>,
    /// A guest's turn is on the stack.
    turn: bool,
    /// Set while the turn runs, inside a poll.
    since: Option<Instant>,
    /// Of this turn, before `since`.
    spent: Duration,
    /// Calls to the host on the stack of the task that runs.
    calls: u32,
    /// The same, of tasks that wait inside one.
    waiting: HashMap<TaskGroupId, u32>,
    /// The guest yielded at a tick in this poll.
    gave_way: bool,
    /// Guest code ran in this poll.
    ran: bool,
}

/// What a poll of the event loop was.
pub(super) struct Polled {
    pub(super) took: Duration,
    /// The guest is in the middle of a turn and yielded at a tick.
    pub(super) gave_way: bool,
    /// Guest code ran.
    pub(super) ran: bool,
}

impl TurnClock {
    /// Puts `store` under the limit. A guest whose event loop has been polled
    /// for a tick yields its thread; the tick after the limit traps it with
    /// [`TurnTooLong`]. The store must run inside [`super::eager::eagerly`].
    pub(super) fn install<T: 'static>(
        store: &mut Store<T>,
        ticker: &Arc<Ticker>,
        limit: Duration,
    ) -> Arc<Self> {
        let clock = Arc::new(Self {
            ticker: Arc::clone(ticker),
            limit,
            state: Mutex::default(),
        });
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback({
            let clock = Arc::clone(&clock);
            move |_| clock.ticked()
        });
        store.call_hook({
            let clock = Arc::clone(&clock);
            move |_, hook| {
                clock.crossed(hook);
                Ok(())
            }
        });
        clock
    }

    fn ticked(&self) -> wasmtime::Result<UpdateDeadline> {
        let mut state = self.state();
        let now = Instant::now();
        let since = |start: Option<Instant>| start.map_or(Duration::ZERO, |at| now - at);
        if state.spent + since(state.since) > self.limit {
            return Err(TurnTooLong { limit: self.limit }.into());
        }
        // Other guests moved the epoch while this one rested, so its deadline
        // is over as it starts. Yielding then would send a short turn to the
        // back of the queue, behind the busy ones.
        if since(state.poll) < self.ticker.tick() {
            return Ok(UpdateDeadline::Continue(1));
        }
        state.gave_way = true;
        Ok(UpdateDeadline::Yield(1))
    }

    fn crossed(&self, hook: CallHook) {
        let mut state = self.state();
        match hook {
            CallHook::CallingWasm => {
                state.ran = true;
                if state.calls == 0 {
                    self.pause(&mut state);
                    state.spent = Duration::ZERO;
                    state.turn = true;
                    self.run(&mut state);
                }
            }
            CallHook::ReturningFromWasm => {
                if state.calls == 0 {
                    state.turn = false;
                    self.pause(&mut state);
                }
            }
            CallHook::CallingHost => state.calls += 1,
            CallHook::ReturningFromHost => {
                state.ran = true;
                state.calls = state.calls.saturating_sub(1);
                // It may have waited in there.
                state.turn = true;
                self.run(&mut state);
            }
        }
    }

    pub(super) fn poll_begins(&self) {
        let mut state = self.state();
        state.poll = Some(Instant::now());
        state.gave_way = false;
        state.ran = false;
        if state.turn {
            self.run(&mut state);
        }
    }

    pub(super) fn poll_ends(&self) -> Polled {
        let mut state = self.state();
        self.pause(&mut state);
        Polled {
            took: state.poll.take().map_or(Duration::ZERO, |at| at.elapsed()),
            gave_way: state.gave_way,
            ran: state.ran,
        }
    }

    /// Everything in the store waits for something outside it.
    pub(super) fn waits(&self) {
        self.state().spent = Duration::ZERO;
    }

    /// A task is switched to.
    pub(super) fn task_enters(&self, task: TaskGroupId) {
        let mut state = self.state();
        state.calls = state.waiting.remove(&task).unwrap_or(0);
    }

    /// A task is switched away from: it is over, or it waits inside a call.
    /// Its turn is not over yet. It may be back at once.
    pub(super) fn task_leaves(&self, task: TaskGroupId) {
        let mut state = self.state();
        state.turn = false;
        self.pause(&mut state);
        let calls = std::mem::take(&mut state.calls);
        if calls > 0 {
            state.waiting.insert(task, calls);
        }
    }

    pub(super) fn task_ends(&self, task: TaskGroupId) {
        self.state().waiting.remove(&task);
    }

    fn run(&self, state: &mut State) {
        if state.since.is_none() && state.poll.is_some() {
            state.since = Some(Instant::now());
            self.ticker.guest_runs();
        }
    }

    fn pause(&self, state: &mut State) {
        if let Some(since) = state.since.take() {
            state.spent += since.elapsed();
            self.ticker.guest_rests();
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A store can be dropped in the middle of a turn, while a guest yields.
impl Drop for TurnClock {
    fn drop(&mut self) {
        self.pause(&mut self.state());
    }
}
