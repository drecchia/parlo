//! Kills Parlo after so many commits and changes to files: from then on none
//! happens.

use std::cell::Cell;

thread_local! {
    static LEFT: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Parlo dies right after the `steps`th step from now.
pub(crate) fn light(steps: u32) {
    LEFT.set(Some(steps));
}

/// Whether it died. The next Parlo starts.
pub(crate) fn remove() -> bool {
    LEFT.take() == Some(0)
}

fn burnt() -> bool {
    LEFT.get() == Some(0)
}

fn step() {
    LEFT.set(LEFT.get().map(|left| left.saturating_sub(1)));
}

pub(crate) fn before_a_commit() -> rusqlite::Result<()> {
    match burnt() {
        true => Err(rusqlite::Error::ExecuteReturnedResults),
        false => Ok(()),
    }
}

pub(crate) fn committed() {
    step();
}

pub(crate) fn before_a_file() -> std::io::Result<()> {
    if burnt() {
        return Err(std::io::ErrorKind::Other.into());
    }
    step();
    Ok(())
}
