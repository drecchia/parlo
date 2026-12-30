//! Kills Parlo after so many commits and effects: from then on nothing is
//! written and nothing outside happens.

use std::cell::{Cell, RefCell};

thread_local! {
    static WATCHER: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static LEFT: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Calls `watcher` before and after each commit, with nothing half written.
pub(crate) fn watch(watcher: impl Fn() + 'static) {
    WATCHER.set(Some(Box::new(watcher)));
}

pub(crate) fn unwatch() {
    WATCHER.set(None);
}

fn tell() {
    WATCHER.with_borrow(|watcher| watcher.iter().for_each(|watcher| watcher()));
}

/// Parlo dies right after the `steps`th step from now.
pub(crate) fn light(steps: u32) {
    LEFT.set(Some(steps));
}

pub(crate) fn remove() {
    LEFT.set(None);
}

pub(crate) fn burnt() -> bool {
    LEFT.get() == Some(0)
}

/// Whether an effect still happens.
pub(crate) fn effect() -> bool {
    let happens = !burnt();
    LEFT.set(LEFT.get().map(|left| left.saturating_sub(1)));
    happens
}

pub(crate) fn before_a_commit() -> rusqlite::Result<()> {
    tell();
    if burnt() {
        return Err(rusqlite::Error::ExecuteReturnedResults);
    }
    Ok(())
}

pub(crate) fn committed() {
    tell();
    LEFT.set(LEFT.get().map(|left| left.saturating_sub(1)));
}
