//! What happens to plugin data when a chat, a message or the account goes or
//! changes its id.
//!
//! What the user does never waits for plugin data nor fails because of it, not
//! even when it is damaged. A step here runs inside the user's transaction,
//! after the archive's own rows changed, and only writes down in `meta` what
//! that means, so both commit or neither does. [`settle`] then removes or
//! re-keys the rows in transactions of its own, before anything reads them
//! again. After a crash in between, [`open()`] does it. No plugin has to be
//! running.
//!
//! When that fails the plugin data is off: this connection reads and writes
//! none of it, what has to go is written down all the same, and the next
//! `open` tries again. So nothing of a chat that was cleared, or that was
//! deleted and came back, is ever shown.
//!
//! The sends held in [`outbox`] follow the same steps, by its own `meta` keys.
//!
//! What a feature left that is a plugin now follows them too, in `legacy`.
//! None of this touches a table of any other feature. A message
//! deleted for everyone keeps its row and so keeps its records; its stored
//! trees stop being drawn, since its content changed.

use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter};

use super::{MARKER, ROWS_AT_ONCE, atomically, tables};
use crate::plugins::legacy::archive as legacy;
use crate::plugins::outbox;

const TABLES: [&str; 3] = ["plugin_records", "plugin_trees", "plugin_settings"];

/// The `meta` keys of what is owed: this and a chat. Whoever unlinks the
/// account empties `meta`, and then all of the plugin data goes.
const OWED: &str = "parlo_plugins_owed/";
/// The first key after them.
const OWED_END: &str = "parlo_plugins_owed0";

/// Some messages of the chat went or moved, or the chat has another id now.
const MESSAGES: &str = "0";
/// And what belongs to the chat itself goes, but for its settings.
const CLEARED: &str = "1";
/// And its settings.
const DELETED: &str = "2";

/// What [`open()`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// No plugin ever wrote here.
    Empty,
    Kept,
    /// The account was unlinked by a program that does not know the tables, or
    /// here while they could not be dropped.
    Wiped,
    /// It cannot be used. The archive can.
    Off,
}

/// Brings the tables in line with an archive another program may have used in
/// between. Runs when the archive opens, before anything reads them. Trouble
/// with them is an answer, [`Opened::Off`], never an error.
pub fn open(connection: &Connection) -> Result<Opened> {
    let opened = catch_up(connection).unwrap_or_else(|error| {
        turn_off(connection, &error);
        Opened::Off
    });
    legacy::open(connection);
    Ok(opened)
}

fn catch_up(connection: &Connection) -> Result<Opened> {
    if !tables(connection)?.installed {
        return Ok(Opened::Empty);
    }
    let marked: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1)",
        [MARKER],
        |row| row.get(0),
    )?;
    if marked {
        pay(connection, true)?;
    } else {
        drop_tables(connection)?;
    }
    connection.execute_batch("DROP TABLE IF EXISTS temp.plugin_off")?;
    Ok(if marked { Opened::Kept } else { Opened::Wiped })
}

/// Removes and re-keys the rows the steps below wrote down. Every access does
/// it first; the worker calls it once the user's transaction is committed, so
/// that what was cleared does not lie there until then. Inside a transaction it
/// does nothing.
pub fn settle(connection: &Connection) {
    if !connection.is_autocommit() {
        return;
    }
    legacy::settle(connection);
    let settled = tables(connection).and_then(|tables| {
        if tables.installed && tables.account && !tables.off && owes(connection)? {
            pay(connection, false)?;
        }
        Ok(())
    });
    if let Err(error) = settled {
        turn_off(connection, &error);
    }
}

/// A message was deleted here, under each id its chat goes by.
pub fn message_deleted(connection: &Connection, chats: &[String], _id: &str) -> Result<()> {
    chats
        .iter()
        .try_for_each(|chat| owe(connection, chat, MESSAGES))
}

/// Some messages of a chat were moved to another.
pub fn messages_left(connection: &Connection, chat: &str) -> Result<()> {
    owe(connection, chat, MESSAGES)
}

/// A chat was deleted, with everything in it.
pub fn chat_deleted(connection: &Connection, chat: &str) -> Result<()> {
    mark_emptied(connection, chat)?;
    outbox::chat_gone(connection, chat)?;
    owe(connection, chat, DELETED)
}

/// A chat was cleared, whole or up to a moment. What its remaining messages
/// have stays, and so do its settings: a chat must not lose a switch in
/// silence.
pub fn chat_cleared(connection: &Connection, chat: &str) -> Result<()> {
    mark_emptied(connection, chat)?;
    outbox::chat_gone(connection, chat)?;
    owe(connection, chat, CLEARED)
}

/// The privacy id `from` turned out to be the number `to`, and its messages
/// were moved there. Where both have a row for the same thing, the one
/// written last stays.
pub fn chat_merged(connection: &Connection, from: &str, to: &str) -> Result<()> {
    if has_marks(connection)? {
        connection.execute(
            "INSERT INTO temp.plugin_emptied (chat, at)
             SELECT ?2, at FROM temp.plugin_emptied WHERE chat = ?1
             ON CONFLICT (chat) DO UPDATE SET at = MAX(at, excluded.at)",
            params![from, to],
        )?;
    }
    outbox::chat_moved(connection, from, to)?;
    owe(connection, from, MESSAGES)?;
    owe(connection, to, MESSAGES)
}

/// The account was unlinked. Drops the tables, so the archive is again as if
/// no plugin had written to it. Where they cannot be dropped they stay off, and
/// each open tries again, since the marker is gone.
pub fn account_unlinked(connection: &Connection) -> Result<()> {
    // Every chat, and the account's own records.
    mark_emptied(connection, "")?;
    legacy::unlinked(connection);
    if !connection.is_autocommit() {
        connection.execute_batch(TURN_OFF)?;
    } else if let Err(error) = drop_tables(connection) {
        turn_off(connection, &error);
    }
    connection.execute(
        "DELETE FROM meta WHERE key = ?1 OR (key >= ?2 AND key < ?3)",
        [MARKER, OWED, OWED_END],
    )?;
    Ok(())
}

fn owe(connection: &Connection, chat: &str, what: &str) -> Result<()> {
    legacy::owe(connection, chat, what == DELETED)?;
    if tables(connection)?.installed {
        connection
            .prepare_cached(
                "INSERT INTO meta (key, value) VALUES (?1 || ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET value = MAX(value, excluded.value)",
            )?
            .execute([OWED, chat, what])?;
    }
    Ok(())
}

/// Whether something waits for [`settle`].
pub(super) fn owes(connection: &Connection) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key >= ?1 AND key < ?2)")?
        .query_row([OWED, OWED_END], |row| row.get(0))
}

/// Does what is owed, in parts that commit alone. Each can be done again, and
/// what is owed is struck out last, so a crash loses nothing. With `all`, looks
/// also for what another program changed.
///
/// Nothing is written while something is owed, so every row is from before.
fn pay(connection: &Connection, all: bool) -> Result<()> {
    let owed: Vec<(String, String)> = connection
        .prepare(
            "SELECT substr(key, length(?1) + 1), value FROM meta WHERE key >= ?1 AND key < ?2",
        )?
        .query_map([OWED, OWED_END], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()?;
    let mapped = if all {
        connection
            .prepare(
                "SELECT l.lid || '@lid', l.pn || '@s.whatsapp.net' FROM lids l
                 WHERE l.lid || '@lid' IN (SELECT chat FROM plugin_records
                    UNION SELECT chat FROM plugin_trees UNION SELECT chat FROM plugin_settings)",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<(String, String)>>>()?
    } else {
        let mut mapped = Vec::new();
        for (chat, _) in &owed {
            let now = super::canonical(connection, chat)?;
            if now != *chat {
                mapped.push((chat.clone(), now));
            }
        }
        mapped
    };

    for (chat, what) in owed.iter().filter(|(_, what)| what != MESSAGES) {
        // Its rows may still be under the privacy id it was merged from.
        let ids = mapped
            .iter()
            .filter(|(_, to)| to == chat)
            .map(|(from, _)| from)
            .chain([chat]);
        for id in ids {
            for table in &TABLES[..2] {
                delete(connection, table, "chat = ?1 AND message = ''", &[id])?;
            }
            if what == DELETED {
                for table in TABLES {
                    delete(connection, table, "chat = ?1", &[id])?;
                }
            }
        }
    }
    for (from, to) in &mapped {
        atomically(connection, || rekey(connection, from, to))?;
    }
    for table in &TABLES[..2] {
        let messageless = format!(
            "message <> '' AND NOT EXISTS (SELECT 1 FROM messages m
             WHERE m.chat = {table}.chat AND m.id = {table}.message)"
        );
        if all {
            delete(connection, table, &messageless, &[])?;
        } else {
            let messageless = format!("chat = ?1 AND {messageless}");
            for (chat, _) in &owed {
                delete(connection, table, &messageless, &[chat])?;
            }
        }
    }
    if all {
        for table in TABLES {
            let removed = "chat IN (SELECT r.chat FROM chat_removals r
                 WHERE NOT EXISTS (SELECT 1 FROM chats c WHERE c.id = r.chat))";
            delete(connection, table, removed, &[])?;
        }
    }
    connection.execute(
        "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
        [OWED, OWED_END],
    )?;
    Ok(())
}

fn delete(connection: &Connection, table: &str, which: &str, bound: &[&String]) -> Result<()> {
    let mut statement = connection.prepare_cached(&format!(
        "DELETE FROM {table} WHERE seq IN
         (SELECT seq FROM {table} WHERE {which} LIMIT {ROWS_AT_ONCE})"
    ))?;
    while statement.execute(params_from_iter(bound))? == ROWS_AT_ONCE {}
    Ok(())
}

/// For this connection, and not on disk: that may be what is wrong.
const TURN_OFF: &str = "CREATE TEMP TABLE IF NOT EXISTS plugin_off (off)";

fn turn_off(connection: &Connection, error: &rusqlite::Error) {
    // Never SQLite's own text, which may quote what is stored.
    log::warn!(
        "plugin data is off for an account until it opens again: {:?}",
        error.sqlite_error_code()
    );
    if connection.execute_batch(TURN_OFF).is_err() {
        // What is owed still stands, so the next access comes here again.
        log::warn!("could not turn plugin data off");
    }
}

/// A number to keep with a delivery and hand back in
/// [`Writer::began`](super::Writer::began), so a handler that was still
/// running when the user cleared a chat cannot write about it. Read it on the
/// connection that writes, with no transaction open.
pub fn began(connection: &Connection) -> Result<i64> {
    if !has_marks(connection)? {
        return Ok(0);
    }
    connection
        .prepare_cached("SELECT COALESCE(MAX(at), 0) FROM temp.plugin_emptied")?
        .query_row([], |row| row.get(0))
}

/// Whether `chat`, by the id it goes by now, was cleared or deleted, or the
/// account unlinked, after [`began`] answered this. It holds for a session
/// tree as for what is stored.
pub fn emptied_since(connection: &Connection, chat: &str, began: Option<i64>) -> Result<bool> {
    let Some(began) = began else {
        return Ok(false);
    };
    if !has_marks(connection)? {
        return Ok(false);
    }
    connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM temp.plugin_emptied WHERE chat IN ('', ?1) AND at > ?2)",
        )?
        .query_row(params![chat, began], |row| row.get(0))
}

/// Notes the order in which chats were emptied. No handler outlives the
/// process, so neither does the table; it rolls back with the caller.
fn mark_emptied(connection: &Connection, chat: &str) -> Result<()> {
    connection.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS plugin_emptied (
            chat TEXT PRIMARY KEY,
            at INTEGER NOT NULL
        )",
    )?;
    connection.execute(
        "INSERT INTO temp.plugin_emptied (chat, at)
         SELECT ?1, COALESCE(MAX(at), 0) + 1 FROM temp.plugin_emptied WHERE true
         ON CONFLICT (chat) DO UPDATE SET at = excluded.at",
        [chat],
    )?;
    Ok(())
}

fn has_marks(connection: &Connection) -> Result<bool> {
    Ok(connection
        .prepare_cached("SELECT 1 FROM sqlite_temp_master WHERE name = 'plugin_emptied'")?
        .query_row([], |_| Ok(()))
        .optional()?
        .is_some())
}

fn drop_tables(connection: &Connection) -> Result<()> {
    let tables: Vec<String> = connection
        .prepare(
            "SELECT name FROM main.sqlite_master WHERE type = 'table' AND name GLOB 'plugin_*'",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_>>()?;
    atomically(connection, || {
        for table in tables {
            connection.execute_batch(&format!("DROP TABLE main.\"{table}\""))?;
        }
        Ok(())
    })
}

fn rekey(connection: &Connection, from: &str, to: &str) -> Result<()> {
    for (table, same) in [
        (
            "plugin_records",
            "n.plugin = o.plugin AND n.key = o.key AND n.message = o.message
             AND n.ticket = o.ticket AND n.call = o.call",
        ),
        (
            "plugin_trees",
            "n.plugin = o.plugin AND n.anchor = o.anchor AND n.message = o.message
             AND n.call = o.call AND n.item = o.item",
        ),
        ("plugin_settings", "n.plugin = o.plugin AND n.key = o.key"),
    ] {
        connection.execute(
            &format!(
                "DELETE FROM {table} AS o WHERE o.chat IN (?1, ?2) AND EXISTS
                 (SELECT 1 FROM {table} n WHERE n.chat = iif(o.chat = ?1, ?2, ?1)
                  AND {same} AND n.seq > o.seq)"
            ),
            params![from, to],
        )?;
        connection.execute(
            &format!("UPDATE {table} SET chat = ?2 WHERE chat = ?1"),
            params![from, to],
        )?;
    }
    Ok(())
}
