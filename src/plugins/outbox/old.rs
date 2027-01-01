//! Sends of a feature that was part of Parlo and had a queue of its own: they
//! go on as those of the plugin that takes its place.

use rusqlite::{Connection, Result};

use super::flow::{New, Outbox, made};
use super::store;
use super::ticket::{Ask, Kind, Made, Part, PartKind, Sender, Way};
use super::{Now, Outside};
use crate::plugins::types::{IfParked, PartContent};

/// One message that waited there.
pub(in crate::plugins) struct Old {
    /// Its ticket's id, which names the old one: it is never made twice.
    pub id: String,
    pub plugin: &'static str,
    pub token: String,
    /// The canonical id.
    pub chat: String,
    /// How its chat is asked for; none when it is here and the plugin sees it.
    pub ask: Option<Ask>,
    pub what: PartContent,
    /// Bytes of its file.
    pub size: u64,
    pub attempts: u32,
    pub retry_at: Option<i64>,
    /// The message an earlier try made, which WhatsApp surely did not take.
    pub message: Option<String>,
    pub created_at: i64,
    /// Up to where the sends of its plugin were ended before.
    pub ended: i64,
}

/// Writes it at the end of the line. Inside the caller's transaction, with the
/// tables there.
pub(in crate::plugins) fn take_over(connection: &Connection, old: Old, now: i64) -> Result<()> {
    let is_text = matches!(old.what, PartContent::Text { .. });
    let what = PartKind::Made(Box::new(Made {
        what: old.what,
        of: None,
        size: old.size,
    }));
    let new = New {
        chat: old.chat,
        kind: if is_text { Kind::Text } else { Kind::Media },
        text: String::new(),
        mentions: Vec::new(),
        quote: None,
        editing: None,
        parts: Vec::new(),
        pressed_at: None,
    };
    let at = Now {
        at: old.created_at,
        clock: std::time::Duration::ZERO,
    };
    let mut ticket = made(old.id, new, at);
    let mut part = Part::new(0, what);
    part.message = old.message;
    part.tries = old.attempts;
    ticket.parts.push(part);
    ticket.text = ticket.words_left();
    ticket.typed.clone_from(&ticket.text);
    ticket.sender = Some(Box::new(Sender {
        plugin: old.plugin.to_owned(),
        token: Some(old.token),
        cause: None,
        way: Way::Paced,
        retry: true,
        if_parked: IfParked::Fail,
        band: None,
        clicked: false,
        ask: old.ask,
        attempts: old.attempts,
        retry_at: old.retry_at,
        ended: old.ended,
        updated_at: now,
    }));
    store::insert_rows(connection, &ticket).map(drop)
}

impl Outbox {
    /// Has what [`Self::take_in`] brought go through the hooks, unless nothing
    /// of the plugins' goes yet.
    pub(in crate::plugins) fn go_on(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
    ) {
        if self.resumed {
            self.resume(connection, outside, now);
        }
    }

    /// Reads what [`take_over`] wrote since the outbox was opened.
    pub(in crate::plugins) fn take_in(&mut self, connection: &Connection) {
        match store::all(connection) {
            Ok(all) => {
                // One of them may have ended there too, for the same message.
                self.tickets.retain(|known| {
                    let ended = known.sender.is_some() && !all.iter().any(|one| one.id == known.id);
                    !ended || !store::has_end(connection, &known.id).unwrap_or(true)
                });
                let new = |id: &str| !self.tickets.iter().any(|known| known.id == id);
                let new: Vec<_> = all.into_iter().filter(|ticket| new(&ticket.id)).collect();
                self.tickets.extend(new);
                self.tickets.sort_by_key(|ticket| ticket.seq);
            }
            Err(error) => store::warn("what was queued before could not be read", &error),
        }
    }
}

/// How a send of a plugin stands on the disk.
pub(in crate::plugins) enum Stands {
    /// Nothing of it was handed over. Its ticket.
    Waits(String),
    /// Something of it left, or may have.
    Left,
    /// It ended, and nothing left.
    Over,
}

/// How the send with this token stands. None when nobody knows of it, as a week
/// after its end.
pub(in crate::plugins) fn stands(
    connection: &Connection,
    plugin: &str,
    token: &str,
) -> Result<Option<Stands>> {
    store::stands(connection, plugin, token)
}

/// Drops a ticket, in the transaction that writes how it ended.
pub(in crate::plugins) fn forget(connection: &Connection, ticket: &str) -> Result<()> {
    store::delete_rows(connection, ticket)
}
