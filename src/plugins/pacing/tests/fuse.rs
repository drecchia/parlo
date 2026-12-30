//! Kills Parlo after so many commits and effects: from then on nothing is
//! written and nothing outside happens.

use std::cell::Cell;

thread_local! {
    static LEFT: Cell<Option<u32>> = const { Cell::new(None) };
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

fn burn() {
    LEFT.set(LEFT.get().map(|left| left.saturating_sub(1)));
}

/// Whether an effect still happens.
pub(crate) fn effect() -> bool {
    let happens = !burnt();
    burn();
    happens
}

pub(crate) fn before_a_commit() -> rusqlite::Result<()> {
    if burnt() {
        return Err(rusqlite::Error::ExecuteReturnedResults);
    }
    Ok(())
}

pub(crate) fn committed() {
    burn();
}
