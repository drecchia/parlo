//! What the user sends, held while plugins look at it: the tickets of draft
//! D4 in `docs/PLUGINS.md`. And what plugins send themselves, D5: `sends`.
//!
//! A ticket is written before the first hook is called, and every step is
//! committed before anything outside hears of it. So wherever Parlo is
//! killed, the text is in a ticket, in the message box or in a message.
//!
//! Three rules hold in every function here:
//!
//! - A ticket is `sending` on disk before it is handed to the worker, and one
//!   that was `sending` when Parlo ended is never sent again by itself. A
//!   plugin's says so of each part, and one that surely did not leave goes on.
//! - Nothing of the user's leaves because Parlo started, a connection came back
//!   or a plugin went away: whatever was under way when Parlo ended waits for a
//!   click.
//! - When a step cannot be written, the ticket waits for the user.
//!
//! [`Outbox`] decides and [`Outside`] does. It holds no connection: each call
//! gets the archive's, with no transaction open on it.

mod caps;
mod credit;
mod flow;
mod old;
mod ports;
mod sends;
mod store;
#[cfg(test)]
pub(crate) mod tests;
mod ticket;
mod verdict;

use std::time::Duration;

pub use caps::{Caps, Held};
pub use credit::{Confirmation, Seen, confirm, holds_until, seen, source_gone};
pub use flow::{About, Accepted, New, Outbox, Status};
pub(in crate::plugins) use old::{Old, Stands, forget, stands, take_over};
pub use ports::{Blob, Cause, Failure, InLine, Line, MadeBy, Outcome, Standing, Turn};
pub use ports::{End, GiveBack, HookCall, NoBox, Notice, Now, Outside, Release, ReleasedPart};
pub use sends::{Change, Proposal, unseen};
pub(super) use store::ensure_tables;
pub(in crate::plugins) use store::{MadeRow, made_row};
pub use store::{chat_gone, chat_moved, chat_owed};
pub use ticket::{Ask, HOST, Hook, Made, Quote, Sender, Way};
pub use ticket::{Finding, Kind, Level, OnError, Part, PartKind, PartState, Stage, State, Ticket};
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

/// In milliseconds, as every moment that is kept: what the limits count, how
/// long a chat stays warm, and how long a confirmation holds.
pub const DAY: i64 = 24 * 60 * 60 * 1000;

/// How long an ended send answers its plugin, and its token stays its own.
const KEPT: i64 = 7 * DAY;

/// How long the next part of a send, and what the user writes after it, wait
/// for WhatsApp to answer for the last one.
const PATIENCE: i64 = 30 * 1000;

/// Longest an `outbox.status` may wait.
const WAIT: Duration = Duration::from_secs(5 * 60);

/// Bytes of a client token.
const TOKEN: usize = 200;

/// Messages of one send, but for a confirmed one, which has those confirmed.
const PARTS: usize = 100;

/// Sends of one plugin that are not over.
const TICKETS: usize = 1000;

/// Proposals of one plugin that wait in one chat.
const PROPOSALS: usize = 3;

/// Bytes of the files that the sends of one plugin hold.
const BLOBS: u64 = 1 << 30;
