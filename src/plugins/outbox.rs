//! What the user sends, held while plugins look at it: the tickets of draft
//! D4 in `docs/PLUGINS.md`.
//!
//! A ticket is written before the first hook is called, and every step is
//! committed before anything outside hears of it. So wherever Parlo is
//! killed, the text is in a ticket, in the message box or in a message.
//!
//! Three rules hold in every function here:
//!
//! - A ticket is `sending` on disk before it is handed to the worker, and one
//!   that was `sending` when Parlo ended is never sent again by itself.
//! - Nothing leaves because Parlo started, a connection came back or a plugin
//!   went away: whatever was under way when Parlo ended waits for a click.
//! - When a step cannot be written, the ticket waits for the user.
//!
//! [`Outbox`] decides and [`Outside`] does. It holds no connection: each call
//! gets the archive's, with no transaction open on it.

mod flow;
mod ports;
mod store;
#[cfg(test)]
pub(crate) mod tests;
mod ticket;
mod verdict;

use std::time::Duration;

pub use flow::{About, Accepted, New, Outbox, Status};
pub use ports::{End, GiveBack, HookCall, NoBox, Notice, Now, Outside, Release, ReleasedPart};
pub(super) use store::ensure_tables;
pub use store::{chat_gone, chat_moved, chat_owed};
pub use ticket::{Finding, Kind, Level, OnError, Part, PartKind, PartState, Stage, State, Ticket};
pub use ticket::{HOST, Hook, Quote};
pub(super) use verdict::converted;
pub use verdict::{NOT_SAVED, Verdict, findings};

/// What the longest hook may ask for.
pub const LONGEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How long an action of the user lets a plugin release or give back the
/// ticket it was done on.
const GESTURE: Duration = Duration::from_secs(10 * 60);

/// How long the window may take to say whether a text went into the box.
const GIVE_BACK: Duration = Duration::from_secs(10);

/// Findings a guard may answer with.
const FINDINGS: usize = 50;
