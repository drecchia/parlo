//! What plugins keep: records, stored trees and settings.
//!
//! An account's rows live in its own `archive.db`, so a table never names the
//! account: the file does. Rows of no account (app records, app settings, the
//! `*` trees) live in one database of the app's, with the same tables.
//!
//! Every function works on the connection it is given, with no transaction open
//! there, but for the steps of [`lifecycle`], which are called inside the
//! user's. That is the only place that removes or re-keys rows because of what
//! happened to a chat, a message or the account.

pub mod blobs;
pub mod calls;
pub mod lifecycle;
pub mod schedules;
pub mod settings;
pub mod shared;
pub mod store;
#[cfg(test)]
pub(crate) mod tests;
pub mod trees;

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use serde_json::json;

use super::types::{self, code};

/// Its presence in upstream's `meta` says the tables belong to the account
/// linked now: whoever unlinks an account empties `meta`, ZapFast included.
const MARKER: &str = "parlo_plugins";

/// No chat and no message are `''`, not NULL, which a UNIQUE index would let
/// repeat. `seq` grows with every write, so of two rows the higher is newer.
/// `plugin_usage` counts what a plugin holds here, for its limit: the value or
/// tree, what names it three times (the row and its indexes), and 100 bytes a
/// row for the rest.
///
/// `ticket`, `call` and `item` name a held send, a call and a plugin's own row
/// among the messages. A NULL tree will mean that the plugin has nothing to
/// draw. Until then every query leaves such rows of a newer Parlo out, and
/// [`lifecycle`] takes them along.
///
/// Every table of the host has a name that starts with `plugin_`, by which
/// [`lifecycle`] finds those of a newer Parlo too.
const SCHEMA: &str = "
CREATE TABLE plugin_records (
    seq INTEGER PRIMARY KEY,
    plugin TEXT NOT NULL,
    key TEXT NOT NULL,
    chat TEXT NOT NULL,
    message TEXT NOT NULL,
    ticket TEXT NOT NULL DEFAULT '',
    call TEXT NOT NULL DEFAULT '',
    value TEXT NOT NULL,
    UNIQUE (plugin, key, chat, message, ticket, call)
);
CREATE INDEX plugin_records_by_owner ON plugin_records (chat, message, plugin, key);
CREATE TABLE plugin_trees (
    seq INTEGER PRIMARY KEY,
    plugin TEXT NOT NULL,
    anchor TEXT NOT NULL,
    chat TEXT NOT NULL,
    message TEXT NOT NULL,
    call TEXT NOT NULL DEFAULT '',
    item TEXT NOT NULL DEFAULT '',
    content BLOB,
    tree TEXT,
    UNIQUE (chat, message, plugin, anchor, call, item)
);
CREATE INDEX plugin_trees_by_plugin ON plugin_trees (plugin);
CREATE TABLE plugin_settings (
    seq INTEGER PRIMARY KEY,
    plugin TEXT NOT NULL,
    key TEXT NOT NULL,
    chat TEXT NOT NULL,
    value TEXT NOT NULL,
    UNIQUE (chat, plugin, key)
);
CREATE TABLE plugin_usage (
    plugin TEXT PRIMARY KEY,
    bytes INTEGER NOT NULL
);
CREATE TRIGGER plugin_records_added AFTER INSERT ON plugin_records BEGIN
    INSERT INTO plugin_usage (plugin, bytes) VALUES (NEW.plugin, octet_length(NEW.value) + 100 + 3 * octet_length(
        NEW.plugin || NEW.key || NEW.chat || NEW.message || NEW.ticket || NEW.call))
    ON CONFLICT (plugin) DO UPDATE SET bytes = bytes + excluded.bytes;
END;
CREATE TRIGGER plugin_records_removed AFTER DELETE ON plugin_records BEGIN
    UPDATE plugin_usage SET bytes = bytes - (octet_length(OLD.value) + 100 + 3 * octet_length(
        OLD.plugin || OLD.key || OLD.chat || OLD.message || OLD.ticket || OLD.call))
    WHERE plugin = OLD.plugin;
END;
CREATE TRIGGER plugin_records_moved AFTER UPDATE OF chat ON plugin_records BEGIN
    UPDATE plugin_usage
    SET bytes = bytes + 3 * (octet_length(NEW.chat) - octet_length(OLD.chat))
    WHERE plugin = NEW.plugin;
END;
CREATE TRIGGER plugin_trees_added AFTER INSERT ON plugin_trees BEGIN
    INSERT INTO plugin_usage (plugin, bytes) VALUES (NEW.plugin, ifnull(octet_length(NEW.tree), 0) + 100 + 3 * octet_length(
        NEW.plugin || NEW.anchor || NEW.chat || NEW.message || NEW.call || NEW.item))
    ON CONFLICT (plugin) DO UPDATE SET bytes = bytes + excluded.bytes;
END;
CREATE TRIGGER plugin_trees_removed AFTER DELETE ON plugin_trees BEGIN
    UPDATE plugin_usage SET bytes = bytes - (ifnull(octet_length(OLD.tree), 0) + 100 + 3 * octet_length(
        OLD.plugin || OLD.anchor || OLD.chat || OLD.message || OLD.call || OLD.item))
    WHERE plugin = OLD.plugin;
END;
CREATE TRIGGER plugin_trees_moved AFTER UPDATE OF chat ON plugin_trees BEGIN
    UPDATE plugin_usage
    SET bytes = bytes + 3 * (octet_length(NEW.chat) - octet_length(OLD.chat))
    WHERE plugin = NEW.plugin;
END;
";

/// What phase 5 added, over the tables above as an earlier Parlo made them. It
/// only adds, and what must hold is held by triggers: a user who goes back a
/// version runs that Parlo's code over these tables, and it writes a record
/// with none of the new columns, deletes one without looking for its files, and
/// forgets a plugin without knowing that there are schedules.
///
/// The files of a record are in [`blobs`]. `share`, `state`, `source` and `at`
/// are only there on a shared record, see [`shared`]. `plugin_counter` makes the
/// ids of [`schedules`], which never come twice: it starts anywhere, so that
/// not even an account linked anew repeats one.
const PHASE_5: &str = "
ALTER TABLE plugin_records ADD COLUMN share TEXT;
ALTER TABLE plugin_records ADD COLUMN state TEXT;
ALTER TABLE plugin_records ADD COLUMN source TEXT;
ALTER TABLE plugin_records ADD COLUMN at INTEGER;
ALTER TABLE plugin_trees ADD COLUMN at INTEGER;
CREATE INDEX plugin_records_by_share ON plugin_records (share, key, chat, message, plugin)
    WHERE share IS NOT NULL;
CREATE TABLE plugin_record_files (
    record INTEGER NOT NULL,
    name TEXT NOT NULL,
    plugin TEXT NOT NULL,
    file TEXT NOT NULL,
    size INTEGER NOT NULL,
    mime TEXT,
    called TEXT,
    PRIMARY KEY (record, name)
) WITHOUT ROWID;
CREATE INDEX plugin_record_files_by_file ON plugin_record_files (file);
CREATE INDEX plugin_record_files_by_plugin ON plugin_record_files (plugin, file, size);
CREATE TABLE plugin_files_gone (file TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE plugin_schedules (
    seq INTEGER PRIMARY KEY,
    plugin TEXT NOT NULL,
    key TEXT NOT NULL,
    at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next INTEGER,
    UNIQUE (plugin, key)
);
CREATE TABLE plugin_counter (last INTEGER NOT NULL);
INSERT INTO plugin_counter VALUES (1 + abs(random() % 1099511627776));
CREATE TRIGGER plugin_records_shared AFTER INSERT ON plugin_records WHEN NEW.share IS NOT NULL BEGIN
    INSERT INTO plugin_usage (plugin, bytes) VALUES (NEW.plugin,
        2 * octet_length(NEW.share) + ifnull(octet_length(NEW.source), 0))
    ON CONFLICT (plugin) DO UPDATE SET bytes = bytes + excluded.bytes;
END;
CREATE TRIGGER plugin_records_unshared AFTER DELETE ON plugin_records WHEN OLD.share IS NOT NULL BEGIN
    UPDATE plugin_usage
    SET bytes = bytes - (2 * octet_length(OLD.share) + ifnull(octet_length(OLD.source), 0))
    WHERE plugin = OLD.plugin;
END;
CREATE TRIGGER plugin_records_let_go AFTER DELETE ON plugin_records BEGIN
    DELETE FROM plugin_record_files WHERE record = OLD.seq;
END;
CREATE TRIGGER plugin_record_files_added AFTER INSERT ON plugin_record_files BEGIN
    DELETE FROM plugin_files_gone WHERE file = NEW.file;
    INSERT INTO plugin_usage (plugin, bytes) VALUES (NEW.plugin, 100 + 3 * octet_length(
        NEW.plugin || NEW.name || NEW.file || ifnull(NEW.mime, '') || ifnull(NEW.called, '')))
    ON CONFLICT (plugin) DO UPDATE SET bytes = bytes + excluded.bytes;
END;
CREATE TRIGGER plugin_record_files_removed AFTER DELETE ON plugin_record_files BEGIN
    INSERT OR IGNORE INTO plugin_files_gone SELECT OLD.file
    WHERE NOT EXISTS (SELECT 1 FROM plugin_record_files WHERE file = OLD.file);
    UPDATE plugin_usage SET bytes = bytes - (100 + 3 * octet_length(
        OLD.plugin || OLD.name || OLD.file || ifnull(OLD.mime, '') || ifnull(OLD.called, '')))
    WHERE plugin = OLD.plugin;
END;
CREATE TRIGGER plugin_schedules_added AFTER INSERT ON plugin_schedules BEGIN
    INSERT INTO plugin_usage (plugin, bytes)
    VALUES (NEW.plugin, 100 + 2 * octet_length(NEW.plugin || NEW.key))
    ON CONFLICT (plugin) DO UPDATE SET bytes = bytes + excluded.bytes;
END;
CREATE TRIGGER plugin_schedules_removed AFTER DELETE ON plugin_schedules BEGIN
    UPDATE plugin_usage SET bytes = bytes - (100 + 2 * octet_length(OLD.plugin || OLD.key))
    WHERE plugin = OLD.plugin;
END;
CREATE TRIGGER plugin_usage_forgotten AFTER DELETE ON plugin_usage BEGIN
    DELETE FROM plugin_schedules WHERE plugin = OLD.plugin;
END;
";

/// Rows deleted at a time, each part in a transaction of its own.
const ROWS_AT_ONCE: usize = 500;

/// Most a plugin keeps in one account, or in the app's database: its records
/// and stored trees together.
pub const BYTES_PER_PLUGIN: i64 = 64 * 1024 * 1024;

/// Who writes, and since when.
#[derive(Clone, Copy, Debug)]
pub struct Writer<'a> {
    pub plugin: &'a str,
    /// What [`lifecycle::began`] answered when the delivery that writes left:
    /// a chat emptied after that refuses the write. `None` for a write no
    /// delivery asked for.
    pub began: Option<i64>,
}

/// What a plugin hears when its data cannot be read or written. A type of its
/// own, which SQLite's errors turn into: [`types::Error`] is another crate's.
#[derive(Clone, Debug, PartialEq)]
pub struct Error(types::Error);

impl Error {
    pub(super) fn new(code: &str, message: impl Into<String>) -> Self {
        Self(types::Error::new(code, message))
    }

    pub(super) fn retryable(self) -> Self {
        Self(self.0.retryable())
    }
}

impl std::ops::Deref for Error {
    type Target = types::Error;

    fn deref(&self) -> &types::Error {
        &self.0
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl From<Error> for types::Error {
    fn from(error: Error) -> Self {
        error.0
    }
}

impl From<types::Error> for Error {
    fn from(error: types::Error) -> Self {
        Self(error)
    }
}

impl From<rusqlite::Error> for Error {
    /// Says nothing of SQLite's own text, which may quote what is stored.
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                Error::new(code::UNAVAILABLE, "the plugin data is busy").retryable()
            }
            _ => Error::new(code::FAILED, "the plugin data could not be read or written"),
        }
    }
}

struct Tables {
    /// They do not exist until a plugin first writes.
    installed: bool,
    /// With what [`PHASE_5`] adds.
    extended: bool,
    /// With what [`calls`] adds.
    called: bool,
    /// They cannot be used on this connection, see [`lifecycle::open`].
    off: bool,
    /// The app's own database has no `meta`, and no lifecycles.
    account: bool,
}

fn tables(connection: &Connection) -> rusqlite::Result<Tables> {
    connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'plugin_records'),
                EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'plugin_counter'),
                EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'plugin_calls'),
                EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name = 'plugin_off'),
                EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'meta')",
        )?
        .query_row([], |row| {
            Ok(Tables {
                installed: row.get(0)?,
                extended: row.get(1)?,
                called: row.get(2)?,
                off: row.get(3)?,
                account: row.get(4)?,
            })
        })
}

/// Stands before every access: whether the tables exist, once what still has
/// to go from them went. A connection that only reads cannot see to that, so
/// it reads nothing until the one that writes did, see [`settled`].
///
/// SQLite refuses every statement of a transaction, its commit too, after one
/// of them met a damaged page. So nothing reads or writes these tables in a
/// transaction that also holds something of the user's.
pub(super) fn ready(connection: &Connection) -> Result<bool, Error> {
    if !connection.is_autocommit() {
        return Err(Error::new(code::UNAVAILABLE, "the archive is being written").retryable());
    }
    let reads_only = connection.is_readonly("main")?;
    if !reads_only {
        lifecycle::settle(connection);
    }
    let tables = tables(connection)?;
    if tables.off {
        return Err(Error::new(code::UNAVAILABLE, "the plugin data is off"));
    }
    let whole = tables.extended && tables.called;
    if tables.installed && !whole && !reads_only {
        extend(connection, &tables)?;
    }
    let untidy = tables.installed && (!whole || tables.account && lifecycle::owes(connection)?);
    if reads_only && untidy {
        return Err(Error::new(code::UNAVAILABLE, "the plugin data is being tidied").retryable());
    }
    Ok(tables.installed)
}

/// Adds to the tables of an earlier Parlo what they do not have.
fn extend(connection: &Connection, tables: &Tables) -> rusqlite::Result<()> {
    atomically(connection, || {
        if !tables.extended {
            connection.execute_batch(PHASE_5)?;
        }
        if !tables.called {
            connection.execute_batch(calls::SCHEMA)?;
        }
        Ok(())
    })
}

/// Removes and re-keys what is owed, on the connection that writes, for one
/// that only reads. An error says that the plugin data cannot be used.
pub fn settled(connection: &Connection) -> Result<(), Error> {
    ready(connection).map(drop)
}

/// Creates the tables, in an account's archive together with the marker.
/// Called inside [`atomically`].
fn install(connection: &Connection, account: bool) -> rusqlite::Result<()> {
    connection.execute_batch(SCHEMA)?;
    connection.execute_batch(PHASE_5)?;
    connection.execute_batch(calls::SCHEMA)?;
    if account {
        connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, '1')
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [MARKER],
        )?;
    }
    Ok(())
}

/// Creates an account's tables if there are none, inside the transaction of
/// who then writes to them.
pub(super) fn ensure_tables(connection: &Connection) -> rusqlite::Result<()> {
    let tables = tables(connection)?;
    if tables.off {
        return Err(rusqlite::Error::StatementChangedRows(0));
    }
    if tables.installed {
        return Ok(());
    }
    install(connection, true)
}

/// Runs `work` in a transaction of its own, which a failure undoes.
fn atomically<T, E: From<rusqlite::Error>>(
    connection: &Connection,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    #[cfg(test)]
    tests::fuse::before_a_commit()?;
    let transaction = connection.unchecked_transaction()?;
    let value = work()?;
    transaction.commit()?;
    #[cfg(test)]
    tests::fuse::committed();
    Ok(value)
}

/// The id a chat goes by now: its number, once its privacy id was mapped.
fn canonical(connection: &Connection, chat: &str) -> rusqlite::Result<String> {
    let mapped: Option<String> = match chat.strip_suffix("@lid") {
        Some(lid) => connection
            .prepare_cached("SELECT pn FROM lids WHERE lid = ?1")?
            .query_row([lid], |row| row.get(0))
            .optional()?,
        None => None,
    };
    Ok(mapped.map_or_else(|| chat.to_owned(), |pn| format!("{pn}@s.whatsapp.net")))
}

/// Refuses a write for what the user removed. `chat` is canonical, and empty
/// for a row of the account itself; `message` is empty for a row of the chat or
/// of one of its calls.
fn check_owner(
    connection: &Connection,
    chat: &str,
    message: &str,
    call: &str,
    began: Option<i64>,
) -> Result<(), Error> {
    let gone = if !call.is_empty() {
        !connection
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM plugin_calls WHERE chat = ?1 AND call = ?2)",
            )?
            .query_row([chat, call], |row| row.get(0))?
            || lifecycle::emptied_since(connection, chat, began)?
    } else if message.is_empty() {
        let removed: bool = !chat.is_empty()
            && connection
                .prepare_cached(
                    "SELECT NOT EXISTS(SELECT 1 FROM chats WHERE id = ?1)
                     AND EXISTS(SELECT 1 FROM chat_removals WHERE chat = ?1)",
                )?
                .query_row([chat], |row| row.get(0))?;
        removed || lifecycle::emptied_since(connection, chat, began)?
    } else {
        // Nothing reaches a plugin before its message is committed, so one
        // that is missing was removed.
        connection
            .prepare_cached(
                "SELECT NOT EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)",
            )?
            .query_row([chat, message], |row| row.get(0))?
    };
    if gone {
        return Err(Error::new(
            code::GONE,
            "the chat, message or call was removed",
        ));
    }
    Ok(())
}

fn usage(connection: &Connection, plugin: &str) -> rusqlite::Result<i64> {
    Ok(connection
        .prepare_cached("SELECT bytes FROM plugin_usage WHERE plugin = ?1")?
        .query_row([plugin], |row| row.get(0))
        .optional()?
        .unwrap_or(0))
}

/// Refuses what grew past the limit. What shrank is let through, or a plugin
/// over it could not make room.
fn check_usage(connection: &Connection, plugin: &str, before: i64) -> Result<(), Error> {
    let after = usage(connection, plugin)?;
    if after > BYTES_PER_PLUGIN && after > before {
        let mut error = Error::new(code::TOO_LARGE, "the plugin keeps too much data");
        error.0.detail = Some(json!({ "limit": BYTES_PER_PLUGIN }));
        return Err(error);
    }
    Ok(())
}

/// Deletes everything a plugin keeps here, when the user removes it with its
/// data. For a connection nobody else waits for; a worker calls
/// [`forget_some`] between its other work.
pub fn forget_plugin(connection: &Connection, plugin: &str) -> Result<(), Error> {
    while !forget_some(connection, plugin)? {}
    Ok(())
}

/// Deletes a part of it, and answers whether nothing is left. Each part commits
/// alone, so after a crash the next call goes on. The plugin must be off until
/// then.
pub fn forget_some(connection: &Connection, plugin: &str) -> Result<bool, Error> {
    if !ready(connection)? {
        return Ok(true);
    }
    atomically(connection, || {
        let mut room = ROWS_AT_ONCE;
        for table in [
            "plugin_records",
            "plugin_trees",
            "plugin_settings",
            "plugin_schedules",
        ] {
            room -= connection.execute(
                &format!(
                    "DELETE FROM {table} WHERE seq IN
                     (SELECT seq FROM {table} WHERE plugin = ?1 LIMIT ?2)"
                ),
                params![plugin, room as i64],
            )?;
            if room == 0 {
                return Ok(false);
            }
        }
        connection.execute("DELETE FROM plugin_usage WHERE plugin = ?1", [plugin])?;
        Ok(true)
    })
}
