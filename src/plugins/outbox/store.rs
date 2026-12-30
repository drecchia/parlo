//! Tickets in the account's archive, beside the tables of `plugins::data` and
//! by its rules: each write is a transaction of its own that holds nothing of
//! upstream's, so a damaged table never costs the user a message or a clear.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::old::Stands;
use super::ticket::{Ask, Kind, Part, PartKind, PartState, Quote, Sender, State, Ticket, Way};
use super::verdict;
use super::{DAY, KEPT};
use crate::plugins::types::{CancelledBy, Error, IfParked, SendTicket};

/// Its presence in upstream's `meta` says the tickets belong to the account
/// linked now: whoever unlinks an account empties `meta`.
const MARKER: &str = "parlo_outbox";

/// The `meta` keys of the chats whose tickets have to go, and the first key
/// after them.
const GONE: &str = "parlo_outbox_gone/";
const GONE_END: &str = "parlo_outbox_gone0";

/// The `meta` keys of the privacy ids that became a number: what upstream had
/// cleared of the number's chat then. A chat cleared since has more.
const MOVED: &str = "parlo_outbox_moved/";
const MOVED_END: &str = "parlo_outbox_moved0";

/// The names start with `plugin_`, so `plugins::data` drops these tables too
/// when the account is unlinked. `removal` is what upstream had cleared of the
/// chat when the ticket was made, or last moved: more than that says the chat was
/// cleared since, whatever the clocks say.
const SCHEMA: &str = "
CREATE TABLE plugin_tickets (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    chat TEXT NOT NULL,
    origin TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL,
    holder TEXT,
    passed TEXT NOT NULL,
    transformed INTEGER NOT NULL,
    typed TEXT NOT NULL,
    typed_mentions TEXT NOT NULL,
    text TEXT NOT NULL,
    mentions TEXT NOT NULL,
    quote TEXT,
    quote_chat TEXT,
    editing TEXT,
    reason TEXT,
    findings TEXT NOT NULL,
    checked_by TEXT NOT NULL,
    checked_at INTEGER,
    created_at INTEGER NOT NULL,
    removal INTEGER,
    token TEXT,
    sender TEXT
);
CREATE TABLE plugin_ticket_parts (
    ticket TEXT NOT NULL,
    part INTEGER NOT NULL,
    state TEXT NOT NULL,
    message TEXT,
    kind TEXT NOT NULL,
    path TEXT,
    document INTEGER NOT NULL DEFAULT 0,
    view_once INTEGER NOT NULL DEFAULT 0,
    width INTEGER,
    height INTEGER,
    png BLOB,
    made TEXT,
    outcome TEXT,
    PRIMARY KEY (ticket, part)
);
";

/// What the sends of plugins add to the tables of the user's own.
const COLUMNS: &str = "
ALTER TABLE plugin_tickets ADD COLUMN token TEXT;
ALTER TABLE plugin_tickets ADD COLUMN sender TEXT;
ALTER TABLE plugin_ticket_parts ADD COLUMN made TEXT;
ALTER TABLE plugin_ticket_parts ADD COLUMN outcome TEXT;
";

/// - `plugin_ticket_ends`: what an ended send of a plugin still answers, with
///   no word of what it said.
/// - `plugin_sent`: each part handed over without a click, for the limits.
/// - `plugin_confirmations` and `plugin_credits`: what the user confirmed in the
///   Forward dialog, and which ticket took each message for each chat.
const SENDS: &str = "
CREATE UNIQUE INDEX IF NOT EXISTS plugin_tickets_token ON plugin_tickets (origin, token)
    WHERE token IS NOT NULL;
CREATE TABLE IF NOT EXISTS plugin_ticket_ends (
    id TEXT PRIMARY KEY,
    plugin TEXT NOT NULL,
    token TEXT,
    ended_at INTEGER NOT NULL,
    answer TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS plugin_ticket_ends_token ON plugin_ticket_ends (plugin, token)
    WHERE token IS NOT NULL;
CREATE TABLE IF NOT EXISTS plugin_sent (
    at INTEGER NOT NULL,
    plugin TEXT NOT NULL,
    chat TEXT NOT NULL,
    cold INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS plugin_sent_at ON plugin_sent (at);
CREATE TABLE IF NOT EXISTS plugin_confirmations (
    plugin TEXT NOT NULL,
    cause TEXT NOT NULL,
    account TEXT NOT NULL,
    chat TEXT NOT NULL,
    until INTEGER NOT NULL,
    PRIMARY KEY (plugin, cause)
);
CREATE TABLE IF NOT EXISTS plugin_credits (
    plugin TEXT NOT NULL,
    cause TEXT NOT NULL,
    message TEXT NOT NULL,
    chat TEXT NOT NULL,
    print BLOB NOT NULL,
    name TEXT,
    ticket TEXT,
    PRIMARY KEY (plugin, cause, message, chat)
);
";

/// How a plugin's part went.
#[derive(Default, Serialize, Deserialize)]
struct Went {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<Error>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<CancelledBy>,
    #[serde(default)]
    tries: u32,
}

fn installed(connection: &Connection) -> Result<bool> {
    exists(connection, "plugin_tickets")
}

fn exists(connection: &Connection, table: &str) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = ?1)")?
        .query_row([table], |row| row.get(0))
}

pub(super) fn atomically<T>(
    connection: &Connection,
    work: impl FnOnce() -> Result<T>,
) -> Result<T> {
    #[cfg(test)]
    super::tests::fuse::before_a_commit()?;
    let transaction = connection.unchecked_transaction()?;
    let value = work()?;
    transaction.commit()?;
    #[cfg(test)]
    super::tests::fuse::committed();
    Ok(value)
}

/// Says, in the transaction that clears or deletes a chat, that its tickets go
/// too. `settle` takes them out.
pub fn chat_gone(connection: &Connection, chat: &str) -> Result<()> {
    if installed(connection)? {
        connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1 || ?2, '1') ON CONFLICT (key) DO NOTHING",
            [GONE, chat],
        )?;
    }
    Ok(())
}

/// Says, in the transaction that merges a privacy id's chat into a number's,
/// how much of the number's was cleared by then. A start needs it for the
/// tickets nobody moved before Parlo ended.
pub fn chat_moved(connection: &Connection, from: &str, to: &str) -> Result<()> {
    if installed(connection)? {
        connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1 || ?2,
                ifnull((SELECT through FROM chat_removals WHERE chat = ?3), ''))
             ON CONFLICT (key) DO NOTHING",
            [MOVED, from, to],
        )?;
    }
    Ok(())
}

/// Forgets the merges, once every ticket followed its chat.
pub(super) fn forget_moves(connection: &Connection) -> Result<()> {
    let any: bool = connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key >= ?1 AND key < ?2)")?
        .query_row([MOVED, MOVED_END], |row| row.get(0))?;
    if any {
        atomically(connection, || strike_moves(connection))?;
    }
    Ok(())
}

fn strike_moves(connection: &Connection) -> Result<()> {
    // The limits and the confirmations count a merged chat as one.
    for table in ["plugin_sent", "plugin_credits"] {
        connection.execute(
            &format!(
                "UPDATE OR IGNORE {table} SET chat =
                    (SELECT pn || '@s.whatsapp.net' FROM lids WHERE lid || '@lid' = chat)
                 WHERE chat IN (SELECT lid || '@lid' FROM lids)"
            ),
            [],
        )?;
    }
    connection.execute(
        "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
        [MOVED, MOVED_END],
    )?;
    Ok(())
}

/// Whether a cleared chat still has tickets here.
pub fn chat_owed(connection: &Connection) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key >= ?1 AND key < ?2)")?
        .query_row([GONE, GONE_END], |row| row.get(0))
}

/// Takes out the tickets of the chats that were cleared or deleted, by any id
/// they went by, and answers whether there may have been some.
pub(super) fn settle(connection: &Connection, at: i64) -> Result<bool> {
    if !installed(connection)? || !chat_owed(connection)? {
        return Ok(false);
    }
    atomically(connection, || {
        let gone = "EXISTS (
                SELECT 1 FROM meta WHERE key IN ('parlo_outbox_gone/' || chat, 'parlo_outbox_gone/'
                    || (SELECT pn || '@s.whatsapp.net' FROM lids WHERE lid || '@lid' = chat))
             ) OR chat IN (
                SELECT l.pn || '@s.whatsapp.net' FROM lids l JOIN meta m
                ON m.key = 'parlo_outbox_gone/' || l.lid || '@lid')";
        take_out(connection, gone, at)?;
        connection.execute(
            "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
            [GONE, GONE_END],
        )?;
        sweep(connection)
    })?;
    sweep_records(connection);
    Ok(true)
}

/// Takes out the tickets of cleared chats. A plugin's keeps its answer, or its
/// token would send the same again into a chat the user just cleared.
fn take_out(connection: &Connection, which: &str, at: i64) -> Result<()> {
    let ended = format!("sender IS NOT NULL AND ({which})");
    for mut ticket in load(connection, &ended)? {
        for part in &mut ticket.parts {
            match part.state {
                PartState::Waiting => part.cancel(CancelledBy::User),
                PartState::Sending | PartState::Stored => part.state = PartState::Unknown,
                _ => {}
            }
        }
        end_rows(connection, &mut ticket, at)?;
    }
    connection.execute(&format!("DELETE FROM plugin_tickets WHERE {which}"), [])?;
    Ok(())
}

fn sweep(connection: &Connection) -> Result<()> {
    connection.execute(
        "DELETE FROM plugin_ticket_parts WHERE ticket NOT IN (SELECT id FROM plugin_tickets)",
        [],
    )?;
    Ok(())
}

/// Drops what plugins kept for tickets that ended. What stays behind for a
/// failure goes the next time.
fn sweep_records(connection: &Connection) {
    let swept = exists(connection, "plugin_records").and_then(|there| {
        if there {
            atomically(connection, || {
                connection.execute(
                    "DELETE FROM plugin_records WHERE ticket <> ''
                     AND ticket NOT IN (SELECT id FROM plugin_tickets)",
                    [],
                )
            })?;
        }
        Ok(())
    });
    if let Err(error) = swept {
        warn("could not drop the records of an ended send", &error);
    }
}

/// Never SQLite's own text, which may quote what is stored.
pub(super) fn warn(what: &str, error: &rusqlite::Error) {
    log::warn!("outbox: {what}: {:?}", error.sqlite_error_code());
}

/// Brings the tickets in line with an archive another program may have used
/// in between, and with what was under way when Parlo ended. Nothing is sent.
pub(super) fn open(connection: &Connection, at: i64) -> Result<Vec<Ticket>> {
    if !installed(connection)? {
        return Ok(Vec::new());
    }
    if !marked(connection)? {
        atomically(connection, || drop_tables(connection))?;
        return Ok(Vec::new());
    }
    atomically(connection, || {
        let new = "SELECT EXISTS(SELECT 1 FROM pragma_table_info('plugin_tickets')
             WHERE name = 'sender')";
        if !connection.query_row(new, [], |row| row.get::<_, bool>(0))? {
            connection.execute_batch(COLUMNS)?;
        }
        connection.execute_batch(SENDS)
    })?;
    settle(connection, at)?;
    atomically(connection, || {
        connection.execute(
            "UPDATE plugin_tickets SET (chat, removal) =
                (SELECT l.pn || '@s.whatsapp.net', CASE
                    WHEN m.key IS NOT NULL THEN CAST(nullif(m.value, '') AS INTEGER)
                    ELSE (SELECT through FROM chat_removals
                          WHERE chat = l.pn || '@s.whatsapp.net') END
                 FROM lids l LEFT JOIN meta m ON m.key = ?1 || l.lid || '@lid'
                 WHERE l.lid || '@lid' = plugin_tickets.chat)
             WHERE chat IN (SELECT lid || '@lid' FROM lids)",
            [MOVED],
        )?;
        strike_moves(connection)?;
        // Cleared or deleted by a program that does not know the tickets.
        let cleared = "EXISTS (SELECT 1 FROM chat_removals r
                WHERE r.chat = plugin_tickets.chat
                AND r.through > ifnull(plugin_tickets.removal, -1))";
        take_out(connection, cleared, at)?;
        purge(connection, at)?;
        sweep(connection)
    })?;
    let mut tickets = load(connection, "1")?;
    atomically(connection, || {
        let mut kept = Vec::with_capacity(tickets.len());
        for mut ticket in tickets.drain(..) {
            if ticket.sender.is_some() {
                if resume(connection, &mut ticket)? {
                    update(connection, &ticket)?;
                    kept.push(ticket);
                } else {
                    end_rows(connection, &mut ticket, at)?;
                }
            } else if recover(connection, &mut ticket)? {
                update(connection, &ticket)?;
                kept.push(ticket);
            } else {
                delete_rows(connection, &ticket.id)?;
            }
        }
        tickets = kept;
        Ok(())
    })?;
    sweep_records(connection);
    Ok(tickets)
}

/// What is left of a ticket at a start; false when all of it had left.
fn recover(connection: &Connection, ticket: &mut Ticket) -> Result<bool> {
    let was = ticket.state;
    if was == State::Sending {
        let mut left = Vec::with_capacity(ticket.parts.len());
        for mut part in std::mem::take(&mut ticket.parts) {
            if part.state == PartState::Sending {
                if became_a_message(connection, &ticket.chat, &part)? {
                    continue;
                }
                part.state = match part.kind {
                    // Upstream sends a text even when its message could not
                    // be stored, and an edit leaves no trace until it is
                    // accepted.
                    PartKind::Text => PartState::Unknown,
                    // A file is sent only once its message is stored.
                    _ => PartState::Waiting,
                };
            }
            part.message = None;
            left.push(part);
        }
        ticket.parts = left;
        if ticket.parts.is_empty() {
            return Ok(false);
        }
    }
    if was != State::Parked {
        ticket.state = State::Parked;
        ticket.findings.retain(|finding| !finding.passing());
        let unknown = |part: &Part| part.state == PartState::Unknown;
        ticket.findings.push(if ticket.parts.iter().any(unknown) {
            verdict::maybe_sent()
        } else {
            verdict::interrupted()
        });
    }
    if ticket.waits_for_a_picture() && !ticket.findings.iter().any(|f| f.id == "picture") {
        ticket.findings.push(verdict::picture());
    }
    Ok(true)
}

/// Settles what was under way of a plugin's send, by the archive; false when
/// nothing of it is left to do. What surely did not leave goes on, except what
/// needs somebody who was there: a request that is over, or the user.
fn resume(connection: &Connection, ticket: &mut Ticket) -> Result<bool> {
    let Some(sender) = ticket.sender.clone() else {
        return Ok(false);
    };
    for part in &mut ticket.parts {
        match part.state {
            // Its id is written before the message is stored, and that before
            // it is sent: with neither, nobody but this computer saw it.
            PartState::Sending if part.message.is_none() => part.state = PartState::Waiting,
            PartState::Sending | PartState::Stored => {
                let id = part.message.as_deref().unwrap_or_default();
                part.state = match row(connection, &ticket.chat, id)? {
                    Row::Sent => PartState::Sent,
                    Row::Unsent | Row::Removed | Row::None => PartState::Unknown,
                };
            }
            _ => {}
        }
        if part.state == PartState::Waiting && sender.way == Way::Awaited && !sender.clicked {
            part.call_off();
        }
    }
    let Some(state) = ticket.under_way() else {
        return Ok(false);
    };
    ticket.state = state;
    if state != State::Parked && !sender.goes_on() {
        ticket.state = State::Parked;
        ticket.findings.retain(|finding| !finding.passing());
        ticket.findings.push(verdict::interrupted());
    }
    Ok(true)
}

/// What the archive has of a message of ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    None,
    /// The user deleted it here.
    Removed,
    /// It waits, or failed.
    Unsent,
    /// WhatsApp took it.
    Sent,
}

/// What the archive says of a message that a feature with a queue of its own
/// made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::plugins) enum MadeRow {
    /// It is not there, or the user deleted it.
    None,
    /// WhatsApp did not take it.
    Failed,
    /// Nothing was heard of it yet.
    Waits,
    Sent,
}

pub(in crate::plugins) fn made_row(
    connection: &Connection,
    chat: &str,
    id: &str,
) -> Result<MadeRow> {
    let status: Option<i64> = connection
        .prepare_cached("SELECT status FROM messages WHERE chat = ?1 AND id = ?2")?
        .query_row([chat, id], |row| row.get(0))
        .optional()?;
    // As `status_rank` in `src/archive.rs` has them.
    Ok(match status {
        None => MadeRow::None,
        Some(2..=5) => MadeRow::Sent,
        Some(6) => MadeRow::Failed,
        Some(_) => MadeRow::Waits,
    })
}

pub(super) fn row(connection: &Connection, chat: &str, id: &str) -> Result<Row> {
    let status: Option<i64> = connection
        .prepare_cached("SELECT status FROM messages WHERE chat = ?1 AND id = ?2")?
        .query_row([chat, id], |row| row.get(0))
        .optional()?;
    // As `status_rank` in `src/archive.rs` has them.
    if let Some(status) = status {
        return Ok(if (2..=5).contains(&status) {
            Row::Sent
        } else {
            Row::Unsent
        });
    }
    let removed: bool = connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM message_removals WHERE chat = ?1 AND id = ?2)",
        )?
        .query_row([chat, id], |row| row.get(0))?;
    Ok(if removed { Row::Removed } else { Row::None })
}

/// Whether somebody else wrote in a chat since this second: anything, or that
/// message of theirs.
pub(super) fn heard(
    connection: &Connection,
    chat: &str,
    message: Option<&str>,
    since: i64,
) -> Result<bool> {
    // What Parlo files itself, like a call or a timer, is nobody's word.
    connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND from_me = 0
                AND timestamp > ?2 AND id = ifnull(?3, id) AND id NOT LIKE 'zapfast-%')",
        )?
        .query_row(params![chat, since, message], |row| row.get(0))
}

fn became_a_message(connection: &Connection, chat: &str, part: &Part) -> Result<bool> {
    let Some(id) = &part.message else {
        return Ok(false);
    };
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)
             OR EXISTS(SELECT 1 FROM message_removals WHERE chat = ?1 AND id = ?2)",
        params![chat, id],
        |row| row.get(0),
    )
}

fn create(connection: &Connection) -> Result<()> {
    connection.execute_batch(SCHEMA)?;
    connection.execute_batch(SENDS)?;
    connection.execute(
        "INSERT INTO meta (key, value) VALUES (?1, '1')
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [MARKER],
    )?;
    Ok(())
}

fn marked(connection: &Connection) -> Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1)",
        [MARKER],
        |row| row.get(0),
    )
}

fn drop_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "DROP TABLE plugin_tickets; DROP TABLE plugin_ticket_parts;
         DROP TABLE IF EXISTS plugin_ticket_ends; DROP TABLE IF EXISTS plugin_sent;
         DROP TABLE IF EXISTS plugin_confirmations; DROP TABLE IF EXISTS plugin_credits",
    )
}

/// Has the tables there, and of the account linked now, inside the transaction
/// of who then writes to them.
pub(in crate::plugins) fn ensure_tables(connection: &Connection) -> Result<()> {
    if installed(connection)? {
        if marked(connection)? {
            return Ok(());
        }
        drop_tables(connection)?;
    }
    create(connection)
}

/// Writes a new ticket and what goes with it, and answers its place in line.
pub(super) fn insert(
    connection: &Connection,
    ticket: &Ticket,
    also: impl FnOnce() -> Result<()>,
) -> Result<i64> {
    atomically(connection, || {
        if installed(connection)? {
            if chat_owed(connection)? {
                // It would go with the chat that was cleared before it was made.
                return Err(rusqlite::Error::StatementChangedRows(0));
            }
        } else {
            create(connection)?;
        }
        let seq = insert_rows(connection, ticket)?;
        also()?;
        Ok(seq)
    })
}

/// The same inside the caller's transaction, with the tables there.
pub(super) fn insert_rows(connection: &Connection, ticket: &Ticket) -> Result<i64> {
    connection.execute(
        "INSERT INTO plugin_tickets (id, chat, kind, state, holder, passed, transformed,
            typed, typed_mentions, text, mentions, quote, quote_chat, editing, reason, findings,
            checked_by, checked_at, created_at, origin, token, sender, removal)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21, ?22, (SELECT through FROM chat_removals WHERE chat = ?2))",
        params![
            ticket.id,
            ticket.chat,
            word(&ticket.kind),
            word(&ticket.state),
            ticket.holder,
            json(&ticket.passed),
            ticket.transformed,
            ticket.typed,
            json(&ticket.typed_mentions),
            ticket.text,
            json(&ticket.mentions),
            ticket.quote.as_ref().map(|quote| &quote.id),
            ticket.quote.as_ref().and_then(|quote| quote.chat.as_ref()),
            ticket.editing,
            ticket.reason.as_ref().map(json),
            json(&ticket.findings),
            json(&ticket.checked_by),
            ticket.checked_at,
            ticket.created_at,
            origin(ticket),
            ticket
                .sender
                .as_ref()
                .and_then(|sender| sender.token.as_ref()),
            ticket.sender.as_ref().map(json),
        ],
    )?;
    let seq = connection.last_insert_rowid();
    for part in &ticket.parts {
        let (kind, path, document, view_once, width, height) = match &part.kind {
            PartKind::Text => ("text", None, false, false, None, None),
            PartKind::File {
                path,
                document,
                view_once,
            } => {
                let path = serde_json::to_string(path)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
                ("file", Some(path), *document, *view_once, None, None)
            }
            PartKind::Picture {
                width,
                height,
                view_once,
                ..
            } => (
                "picture",
                None,
                false,
                *view_once,
                Some(*width),
                Some(*height),
            ),
            PartKind::Made(_) => ("made", None, false, false, None, None),
        };
        connection.execute(
            "INSERT INTO plugin_ticket_parts
                (ticket, part, state, kind, path, document, view_once, width, height, made,
                 message)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                ticket.id,
                part.number,
                word(&part.state),
                kind,
                path,
                document,
                view_once,
                width,
                height,
                part.made().map(json),
                part.message,
            ],
        )?;
    }
    Ok(seq)
}

fn origin(ticket: &Ticket) -> String {
    match &ticket.sender {
        None => "user".to_owned(),
        Some(sender) => of_plugin(&sender.plugin),
    }
}

fn of_plugin(plugin: &str) -> String {
    format!("{OF_PLUGIN}{plugin}")
}

const OF_PLUGIN: &str = "plugin:";

/// The sender of a plugin's send that cannot be read, as one of a newer Parlo:
/// it waits for the user's click, and is still not their own.
fn unread(origin: &str, token: Option<String>) -> Option<Sender> {
    Some(Sender {
        plugin: origin.strip_prefix(OF_PLUGIN)?.to_owned(),
        token,
        cause: None,
        way: Way::Proposed,
        retry: false,
        if_parked: IfParked::Wait,
        band: None,
        clicked: false,
        ask: None,
        attempts: 0,
        retry_at: None,
        ended: 0,
        updated_at: 0,
    })
}

/// Writes what can change of a ticket and of its parts. Parts it has no more
/// are deleted.
pub(super) fn save(connection: &Connection, ticket: &Ticket) -> Result<()> {
    save_with(connection, ticket, || Ok(()))
}

/// The same, with something else in its transaction.
pub(super) fn save_with(
    connection: &Connection,
    ticket: &Ticket,
    also: impl FnOnce() -> Result<()>,
) -> Result<()> {
    atomically(connection, || {
        update(connection, ticket)?;
        also()
    })
}

/// Counts a part that leaves without a click.
pub(super) fn count(
    connection: &Connection,
    plugin: &str,
    chat: &str,
    cold: bool,
    at: i64,
) -> Result<()> {
    connection
        .prepare_cached("INSERT INTO plugin_sent (at, plugin, chat, cold) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![at, plugin, chat, cold])?;
    Ok(())
}

/// Ends a plugin's send: what it said goes, and what it answers stays.
pub(super) fn end(
    connection: &Connection,
    ticket: &mut Ticket,
    at: i64,
    also: impl FnOnce() -> Result<()>,
) -> Result<()> {
    atomically(connection, || {
        end_rows(connection, ticket, at)?;
        also()
    })?;
    sweep_records(connection);
    Ok(())
}

fn end_rows(connection: &Connection, ticket: &mut Ticket, at: i64) -> Result<()> {
    if let Some(sender) = &mut ticket.sender {
        sender.updated_at = at;
    }
    if let (Some(sender), Some(answer)) = (&ticket.sender, ticket.answer("")) {
        let mut answer = serde_json::to_value(answer).unwrap_or_default();
        if sender.ask == Some(Ask::Hidden) {
            answer[HIDDEN] = true.into();
        }
        connection
            .prepare_cached(
                "INSERT OR REPLACE INTO plugin_ticket_ends (id, plugin, token, ended_at, answer)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                ticket.id,
                sender.plugin,
                sender.token,
                at,
                answer.to_string()
            ])?;
    }
    purge(connection, at)?;
    delete_rows(connection, &ticket.id)
}

/// Drops what nobody asks about any more.
fn purge(connection: &Connection, at: i64) -> Result<()> {
    connection.execute(
        "DELETE FROM plugin_ticket_ends WHERE ended_at <= ?1",
        [at - KEPT],
    )?;
    connection.execute("DELETE FROM plugin_sent WHERE at <= ?1", [at - DAY])?;
    connection.execute("DELETE FROM plugin_confirmations WHERE until <= ?1", [at])?;
    connection.execute(
        "DELETE FROM plugin_credits WHERE NOT EXISTS (SELECT 1 FROM plugin_confirmations c
            WHERE c.plugin = plugin_credits.plugin AND c.cause = plugin_credits.cause)",
        [],
    )?;
    Ok(())
}

/// In the answer of an ended send, beside what the plugin is told: its chat was
/// hidden from the plugin all along.
const HIDDEN: &str = "was-hidden";

/// Whether an ended send was to a chat its plugin could not see from the start.
pub(super) fn was_hidden(connection: &Connection, ticket: &str) -> Result<bool> {
    let answer: Option<String> = connection
        .prepare_cached("SELECT answer FROM plugin_ticket_ends WHERE id = ?1")?
        .query_row([ticket], |row| row.get(0))
        .optional()?;
    let answer: Option<serde_json::Value> =
        answer.and_then(|answer| serde_json::from_str(&answer).ok());
    Ok(answer.is_some_and(|answer| answer[HIDDEN] == true))
}

/// The answer of an ended send, by its id or its token.
pub(super) fn ended(
    connection: &Connection,
    plugin: &str,
    ticket: Option<&str>,
    token: Option<&str>,
    at: i64,
) -> Result<Option<SendTicket>> {
    if !installed(connection)? {
        return Ok(None);
    }
    let answer: Option<String> = connection
        .prepare_cached(
            "SELECT answer FROM plugin_ticket_ends
             WHERE plugin = ?1 AND ended_at > ?4 AND (id = ?2 OR token = ?3)",
        )?
        .query_row(params![plugin, ticket, token, at - KEPT], |row| row.get(0))
        .optional()?;
    let answer: Option<SendTicket> = answer.and_then(|answer| serde_json::from_str(&answer).ok());
    answer
        .map(|mut answer| {
            if let Some(chat) = moved(connection, &answer.chat.chat)? {
                for message in answer
                    .parts
                    .iter_mut()
                    .filter_map(|part| part.message.as_mut())
                {
                    message.chat.clone_from(&chat);
                }
                answer.chat.chat = chat;
            }
            Ok(answer)
        })
        .transpose()
}

fn update(connection: &Connection, ticket: &Ticket) -> Result<()> {
    let changed = connection
        .prepare_cached(
            "UPDATE plugin_tickets SET state = ?2, holder = ?3, passed = ?4, transformed = ?5,
                text = ?6, mentions = ?7, reason = ?8, findings = ?9, checked_by = ?10,
                checked_at = ?11, sender = ?12 WHERE id = ?1",
        )?
        .execute(params![
            ticket.id,
            word(&ticket.state),
            ticket.holder,
            json(&ticket.passed),
            ticket.transformed,
            ticket.text,
            json(&ticket.mentions),
            ticket.reason.as_ref().map(json),
            json(&ticket.findings),
            json(&ticket.checked_by),
            ticket.checked_at,
            ticket.sender.as_ref().map(json),
        ])?;
    if changed == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    let kept: Vec<u32> = ticket.parts.iter().map(|part| part.number).collect();
    connection
        .prepare_cached(
            "DELETE FROM plugin_ticket_parts WHERE ticket = ?1
             AND part NOT IN (SELECT value FROM json_each(?2))",
        )?
        .execute(params![ticket.id, json(&kept)])?;
    for part in &ticket.parts {
        connection
            .prepare_cached(
                "UPDATE plugin_ticket_parts SET state = ?3, message = ?4, made = ?5, outcome = ?6
                 WHERE ticket = ?1 AND part = ?2",
            )?
            .execute(params![
                ticket.id,
                part.number,
                word(&part.state),
                part.message,
                part.made().map(json),
                part.made().map(|_| json(&Went {
                    error: part.error.clone(),
                    by: part.by,
                    tries: part.tries,
                })),
            ])?;
    }
    Ok(())
}

/// The privacy id of its chat was mapped to a number.
pub(super) fn move_chat(connection: &Connection, ticket: &str, chat: &str) -> Result<()> {
    atomically(connection, || {
        connection.execute(
            "UPDATE plugin_tickets SET chat = ?2,
                removal = (SELECT through FROM chat_removals WHERE chat = ?2) WHERE id = ?1",
            [ticket, chat],
        )?;
        Ok(())
    })
}

pub(super) fn keep_picture(
    connection: &Connection,
    ticket: &str,
    part: u32,
    png: &[u8],
) -> Result<()> {
    atomically(connection, || {
        connection.execute(
            "UPDATE plugin_ticket_parts SET png = ?3 WHERE ticket = ?1 AND part = ?2",
            params![ticket, part, png],
        )?;
        Ok(())
    })
}

pub(super) fn ids(connection: &Connection) -> Result<HashSet<String>> {
    connection
        .prepare_cached("SELECT id FROM plugin_tickets")?
        .query_map([], |row| row.get(0))?
        .collect()
}

pub(super) fn picture(connection: &Connection, ticket: &str, part: u32) -> Result<Vec<u8>> {
    connection.query_row(
        "SELECT png FROM plugin_ticket_parts WHERE ticket = ?1 AND part = ?2",
        params![ticket, part],
        |row| row.get(0),
    )
}

pub(super) fn delete(connection: &Connection, ticket: &str) -> Result<()> {
    atomically(connection, || delete_rows(connection, ticket))?;
    sweep_records(connection);
    Ok(())
}

pub(super) fn delete_rows(connection: &Connection, ticket: &str) -> Result<()> {
    connection.execute("DELETE FROM plugin_tickets WHERE id = ?1", [ticket])?;
    connection.execute(
        "DELETE FROM plugin_ticket_parts WHERE ticket = ?1",
        [ticket],
    )?;
    Ok(())
}

/// The number a chat goes by now, when its privacy id was mapped to one.
pub(super) fn moved(connection: &Connection, chat: &str) -> Result<Option<String>> {
    let Some(lid) = chat.strip_suffix("@lid") else {
        return Ok(None);
    };
    connection
        .prepare_cached("SELECT pn || '@s.whatsapp.net' FROM lids WHERE lid = ?1")?
        .query_row([lid], |row| row.get(0))
        .optional()
}

/// Every ticket as it is stored, in its order.
pub(super) fn all(connection: &Connection) -> Result<Vec<Ticket>> {
    load(connection, "1")
}

fn load(connection: &Connection, which: &str) -> Result<Vec<Ticket>> {
    let mut parts = connection.prepare(
        "SELECT part, state, message, kind, path, document, view_once, width, height,
                png IS NOT NULL, made, outcome
         FROM plugin_ticket_parts WHERE ticket = ?1 ORDER BY part",
    )?;
    let mut tickets = connection.prepare(&format!(
        "SELECT id, seq, chat, kind, state, holder, passed, transformed, typed, typed_mentions,
                text, mentions, quote, quote_chat, editing, reason, findings, checked_by,
                checked_at, created_at, sender, origin, token
         FROM plugin_tickets WHERE {which} ORDER BY seq"
    ))?;
    let tickets = tickets
        .query_map([], |row| {
            let quote: Option<String> = row.get(12)?;
            let quote_chat = row.get(13)?;
            let reason: Option<String> = row.get(15)?;
            let sender: Option<String> = row.get(20)?;
            let sender = sender.and_then(|sender| serde_json::from_str(&sender).ok());
            let (origin, token): (String, _) = (row.get(21)?, row.get(22)?);
            let findings = serde_json::from_str(&row.get::<_, String>(16)?).ok();
            // Without what they found, the guards have to look again.
            let checked_at = match findings {
                Some(_) => row.get(18)?,
                None => None,
            };
            Ok(Ticket {
                id: row.get(0)?,
                seq: row.get(1)?,
                chat: row.get(2)?,
                // One of a newer Parlo is still a text the user can take back.
                kind: read_word(&row.get::<_, String>(3)?).unwrap_or(Kind::Text),
                state: read_word(&row.get::<_, String>(4)?).unwrap_or(State::Sending),
                holder: row.get(5)?,
                passed: read(&row.get::<_, String>(6)?),
                transformed: row.get(7)?,
                typed: row.get(8)?,
                typed_mentions: read(&row.get::<_, String>(9)?),
                text: row.get(10)?,
                mentions: read(&row.get::<_, String>(11)?),
                quote: quote.map(|id| Quote {
                    id,
                    chat: quote_chat,
                }),
                editing: row.get(14)?,
                reason: reason.and_then(|reason| serde_json::from_str(&reason).ok()),
                findings: findings.unwrap_or_default(),
                checked_by: read(&row.get::<_, String>(17)?),
                checked_at,
                created_at: row.get(19)?,
                parts: Vec::new(),
                sender: sender.or_else(|| unread(&origin, token).map(Box::new)),
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    tickets
        .into_iter()
        .map(|mut ticket| {
            ticket.parts = parts
                .query_map([&ticket.id], |row| {
                    let kind: String = row.get(3)?;
                    let path: Option<String> = row.get(4)?;
                    let path = path.and_then(|path| serde_json::from_str(&path).ok());
                    let made: Option<String> = row.get(10)?;
                    let made = made.and_then(|made| serde_json::from_str(&made).ok());
                    let went: Option<String> = row.get(11)?;
                    let went: Went = went.map(|went| read(&went)).unwrap_or_default();
                    Ok(Part {
                        number: row.get(0)?,
                        state: read_word(&row.get::<_, String>(1)?).unwrap_or(PartState::Unknown),
                        message: row.get(2)?,
                        error: went.error,
                        by: went.by,
                        tries: went.tries,
                        kind: match (kind.as_str(), path) {
                            ("made", _) if made.is_some() => {
                                made.map_or(PartKind::Text, PartKind::Made)
                            }
                            ("file", Some(path)) => PartKind::File {
                                path,
                                document: row.get(5)?,
                                view_once: row.get(6)?,
                            },
                            ("picture", _) => PartKind::Picture {
                                width: row.get(7)?,
                                height: row.get(8)?,
                                view_once: row.get(6)?,
                                stored: row.get(9)?,
                            },
                            _ => PartKind::Text,
                        },
                    })
                })?
                .collect::<Result<_>>()?;
            Ok(ticket)
        })
        .collect()
}

fn json<T: Serialize>(value: &T) -> String {
    // Strings, numbers and lists of them always can be written.
    serde_json::to_string(value).unwrap_or_default()
}

/// A list that cannot be read is empty.
fn read<T: DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

fn word<T: Serialize>(value: &T) -> String {
    json(value).trim_matches('"').to_owned()
}

fn read_word<T: DeserializeOwned>(word: &str) -> Option<T> {
    T::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(word)).ok()
}

/// Whether this ticket is over.
pub(super) fn has_end(connection: &Connection, ticket: &str) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM plugin_ticket_ends WHERE id = ?1)")?
        .query_row([ticket], |row| row.get(0))
}

/// How the send with this token stands. See [`super::stands`].
pub(super) fn stands(connection: &Connection, plugin: &str, token: &str) -> Result<Option<Stands>> {
    let waits: Option<(String, bool)> = connection
        .prepare_cached(
            "SELECT id, NOT EXISTS(SELECT 1 FROM plugin_ticket_parts p
                WHERE p.ticket = t.id AND p.state <> ?3)
             FROM plugin_tickets t WHERE origin = ?1 AND token = ?2",
        )?
        .query_row(
            params![of_plugin(plugin), token, word(&PartState::Waiting)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((ticket, waits)) = waits {
        return Ok(Some(match waits {
            true => Stands::Waits(ticket),
            false => Stands::Left,
        }));
    }
    let left: Option<bool> = connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM json_each(answer, '$.parts') p
                WHERE p.value ->> 'state' IN ('sent', 'unknown'))
             FROM plugin_ticket_ends WHERE plugin = ?1 AND token = ?2",
        )?
        .query_row([plugin, token], |row| row.get(0))
        .optional()?;
    Ok(left.map(|left| match left {
        true => Stands::Left,
        false => Stands::Over,
    }))
}
