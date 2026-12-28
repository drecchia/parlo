//! Which delivery a store died of. A trap ends every task in the store, and
//! Wasmtime's error does not say whose it was.
//!
//! Wasmtime puts a call from the host, and all it causes, in a task group and
//! tells a hook which group it switches to. The group entered last is the
//! one that failed: a guest's trap leaves its group entered, and the future
//! of a host function is polled inside the group of its caller.
//!
//! One thing it cannot name: an error of a task the *host* spawned in the
//! store has no group. Such a task must not return one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wasmtime::component::{TaskGroupHook, TaskGroupId};
use wasmtime::{Result, Store};

use super::turn::TurnClock;

/// Names the task groups of one store by the delivery that started them.
#[derive(Clone, Default)]
pub struct Blame(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    names: HashMap<TaskGroupId, String>,
    last: Option<TaskGroupId>,
    /// The name of `last`, once its group is gone.
    last_name: Option<String>,
}

impl Blame {
    /// Also tells `clock` when a task gives the store up: a guest that waits
    /// inside a call never returns from it, so the call hook alone would add
    /// the turns before and after the wait together.
    pub fn install<T: 'static>(store: &mut Store<T>, clock: &Arc<TurnClock>) -> Self {
        let blame = Self::default();
        store.task_group_hook(Hook {
            blame: blame.clone(),
            clock: Arc::clone(clock),
        });
        blame
    }

    /// Call it before the store runs again, or the group may be gone.
    pub fn name(&self, group: TaskGroupId, delivery: &str) {
        self.state().names.insert(group, delivery.to_owned());
    }

    /// The delivery that ran last, also when it had already been answered and
    /// a task it left behind did the damage. Ask once the store has failed.
    pub fn culprit(&self) -> Option<String> {
        let state = self.state();
        let named = state.last.and_then(|last| state.names.get(&last));
        named.or(state.last_name.as_ref()).cloned()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Hook {
    blame: Blame,
    clock: Arc<TurnClock>,
}

impl TaskGroupHook for Hook {
    fn handle_start(&mut self, _: TaskGroupId) -> Result<()> {
        Ok(())
    }

    fn handle_enter(&mut self, id: TaskGroupId) -> Result<()> {
        let mut state = self.blame.state();
        state.last = Some(id);
        state.last_name = None;
        Ok(())
    }

    fn handle_exit(&mut self, _: TaskGroupId) -> Result<()> {
        self.clock.end();
        Ok(())
    }

    /// Ids are used again, so a finished group keeps no name.
    fn handle_finish(&mut self, id: TaskGroupId) -> Result<()> {
        let mut state = self.blame.state();
        let name = state.names.remove(&id);
        if state.last == Some(id) {
            state.last = None;
            state.last_name = name;
        }
        Ok(())
    }
}
