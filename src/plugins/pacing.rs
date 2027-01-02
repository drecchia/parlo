//! One pace per number: the hours, intervals and quotas that hold what
//! plugins send, by draft D5 in `docs/PLUGINS.md`.
//!
//! [`turn`] says which of the waiting sends goes next, or when to ask again.
//! The one that goes is reserved ([`Reservation::write`]) in the transaction
//! that marks its ticket as sending, and only then handed to WhatsApp. So
//! wherever Parlo is killed, whatever may have left is counted.
//!
//! Four rules hold in every function here:
//!
//! - A reservation is never given back, whatever came of the send.
//! - Nothing is kept in memory: each call reads the archive it is given, so a
//!   limit that was just lowered holds the very next send.
//! - The user may take the pace off one batch, or off all that the HTTP API
//!   sends. Those skip the waits and nothing else: they go one by one, are
//!   counted like the others, and stop at WhatsApp's first refusal.
//! - No plugin, HTTP or MCP call reaches the settings. Only the page of the
//!   host changes them, and WhatsApp's refusal, which only ever lowers them.
//!
//! The tickets themselves are the outbox's. It says what waits and in which
//! order, and this says when.

mod ledger;
mod line;
mod page;
mod settings;
#[cfg(test)]
mod tests;

pub use ledger::{
    Reservation, Saved, Stopped, caps, chat_moved, open, own, raise_caps, refused, retry_at,
    take_over, take_sends,
};
pub use ledger::{save, save_caps, set_api_paced, settings, start_again, stopped};
pub use line::{Batch, By, Cause, Hold, Late, Moment, TooLate, Turn, Waiting};
pub use line::{by, default_deadline, forecast, outgoing, status, turn};
pub use page::{
    ApiAccount, ApiPace, BatchReview, Confirmation, HoursRow, Notes, Page, Row, Stop, UNREAD,
    api_pace, page,
};
pub use settings::{Ask, Back, Fault, Limit, Marks, Review, Settings, Zone};

/// Longest an automatic answer waits before it is parked, and longest after
/// its hour that a send for a picked hour still goes.
pub const LONGEST_WAIT_MS: i64 = 10 * 60 * 1000;

const DAY: i64 = 24 * 60 * 60 * 1000;
