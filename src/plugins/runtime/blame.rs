//! Which delivery the code of a store runs for: whom a call to the host comes
//! from, and what a store died of. A trap ends every task in the store, and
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

use super::Origin;
use super::turn::TurnClock;

/// Names the task groups of one store by the delivery that started them.
#[derive(Clone, Default)]
pub(super) struct Blame(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    names: HashMap<TaskGroupId, Arc<Origin>>,
    last: Option<TaskGroupId>,
    /// The name of `last`, once its group is gone.
    last_name: Option<Arc<Origin>>,
}

impl Blame {
    /// Also tells `clock` which task runs: one that waits inside a call never
    /// returns from it, so the call hook alone does not see the wait.
    pub(super) fn install<T: 'static>(store: &mut Store<T>, clock: &Arc<TurnClock>) -> Self {
        let blame = Self::default();
        store.task_group_hook(Hook {
            blame: blame.clone(),
            clock: Arc::clone(clock),
        });
        blame
    }

    /// Call it before the store runs again, or the group may be gone.
    pub(super) fn name(&self, group: TaskGroupId, delivery: Arc<Origin>) {
        self.state().names.insert(group, delivery);
    }

    /// The delivery whose code runs or ran last, also when it was answered
    /// long ago and this is a task it left behind. In a call to the host that
    /// is the caller, and once the store has failed the culprit.
    pub(super) fn last(&self) -> Option<Arc<Origin>> {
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
        self.clock.task_enters(id);
        let mut state = self.blame.state();
        state.last = Some(id);
        state.last_name = None;
        Ok(())
    }

    fn handle_exit(&mut self, id: TaskGroupId) -> Result<()> {
        self.clock.task_leaves(id);
        Ok(())
    }

    /// Ids are used again, so a finished group keeps no name.
    fn handle_finish(&mut self, id: TaskGroupId) -> Result<()> {
        self.clock.task_ends(id);
        let mut state = self.blame.state();
        let name = state.names.remove(&id);
        if state.last == Some(id) {
            state.last = None;
            state.last_name = name;
        }
        Ok(())
    }
}
