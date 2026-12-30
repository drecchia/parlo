//! Which call a message stands for. Parlo files a call as a row of its own,
//! and drops that row once the phone's comes, or never files one because the
//! phone's was first. So what plugins keep of a call hangs from the call, and
//! this says which row shows it now.
//!
//! The archive's worker tells of each entry it files or retires, inside its own
//! transaction, where nothing here may touch the plugins' tables: it is written
//! down in `meta`, as in [`super::lifecycle`], which has it done afterwards.

use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::json;

use super::{Error, atomically, canonical, install, ready, tables};
use crate::model::CALL_ENTRY_PREFIX;

/// `began` is in seconds, as messages have their time. `entry` is the message
/// that stands for the call, and NULL while there is none.
pub(super) const SCHEMA: &str = "
CREATE TABLE plugin_calls (
    chat TEXT NOT NULL,
    call TEXT NOT NULL,
    began INTEGER NOT NULL,
    from_me INTEGER NOT NULL,
    entry TEXT,
    PRIMARY KEY (chat, call)
) WITHOUT ROWID;
CREATE INDEX plugin_calls_by_entry ON plugin_calls (chat, entry) WHERE entry IS NOT NULL;
";

/// Seconds between a call and an entry that can stand for it, as the archive
/// itself takes two entries for one call.
const WINDOW: i64 = 120;

/// The `meta` keys of what is owed here: this, then the chat and either the
/// entry that is about to go or the time of one that was filed.
const OWED: &str = "parlo_plugins_calls/";
const OWED_END: &str = "parlo_plugins_calls0";

/// The calls whose entry is another one now, until [`take_moved`].
const MOVED: &str = "CREATE TEMP TABLE IF NOT EXISTS plugin_calls_moved (chat, call)";

/// A call of this device's: from here on it can own records and trees.
pub fn note(
    connection: &Connection,
    chat: &str,
    call: &str,
    began: i64,
    from_me: bool,
) -> std::result::Result<(), Error> {
    let installed = ready(connection)?;
    atomically(connection, || {
        if !installed {
            install(connection, true)?;
        }
        let chat = canonical(connection, chat)?;
        let new = connection.execute(
            "INSERT OR IGNORE INTO plugin_calls (chat, call, began, from_me) VALUES (?1, ?2, ?3, ?4)",
            params![chat, call, began, from_me],
        )?;
        if new > 0 {
            assign(connection, &chat, None)?;
        }
        Ok(())
    })
}

/// The call this message stands for, or was filed as. `chat` is canonical.
pub(super) fn of_entry(
    connection: &Connection,
    chat: &str,
    message: &str,
) -> Result<Option<String>> {
    if message.is_empty() || !tables(connection)?.called {
        return Ok(None);
    }
    connection
        .prepare_cached(
            "SELECT call FROM plugin_calls WHERE chat = ?1 AND (entry = ?2 OR call = ?3)
             ORDER BY entry IS NOT ?2 LIMIT 1",
        )?
        .query_row(
            [
                chat,
                message,
                message.strip_prefix(CALL_ENTRY_PREFIX).unwrap_or(""),
            ],
            |row| row.get(0),
        )
        .optional()
}

/// The same for whoever is outside a write.
pub fn call_of(
    connection: &Connection,
    chat: &str,
    message: &str,
) -> std::result::Result<Option<String>, Error> {
    if !ready(connection)? {
        return Ok(None);
    }
    Ok(of_entry(
        connection,
        &canonical(connection, chat)?,
        message,
    )?)
}

/// A call that can own records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    pub from_me: bool,
    /// The message that stands for it.
    pub entry: Option<String>,
}

/// The call, if it is one of `chat`'s that was not removed.
pub fn find(
    connection: &Connection,
    chat: &str,
    call: &str,
) -> std::result::Result<Option<Known>, Error> {
    if !ready(connection)? {
        return Ok(None);
    }
    let chat = canonical(connection, chat)?;
    Ok(connection
        .prepare_cached("SELECT from_me, entry FROM plugin_calls WHERE chat = ?1 AND call = ?2")?
        .query_row([&chat, call], |row| {
            Ok(Known {
                from_me: row.get(0)?,
                entry: row.get(1)?,
            })
        })
        .optional()?)
}

/// The calls the messages of a page stand for: message and call.
pub fn of_page(
    connection: &Connection,
    chat: &str,
    ids: &[&str],
) -> std::result::Result<Vec<(String, String)>, Error> {
    if !ready(connection)? {
        return Ok(Vec::new());
    }
    let page = connection
        .prepare_cached(
            "SELECT c.entry, c.call FROM json_each(?2) AS page CROSS JOIN plugin_calls AS c
             WHERE c.chat = ?1 AND c.entry = page.value AND c.entry IS NOT NULL",
        )?
        .query_map([chat, &json!(ids).to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_>>()?;
    Ok(page)
}

/// An entry of a call was filed, or was there when the call's own was to be.
/// Inside the archive's transaction or outside of one.
pub fn filed(connection: &Connection, chat: &str, at: i64) -> Result<()> {
    owe(connection, &json!([chat, at]).to_string())
}

/// This entry is about to be deleted in favour of another: not by the user, so
/// what plugins keep of the call stays. Before the deletion.
pub fn retired(connection: &Connection, chat: &str, entry: &str) -> Result<()> {
    owe(connection, &json!([chat, entry]).to_string())
}

fn owe(connection: &Connection, what: &str) -> Result<()> {
    if tables(connection)?.installed {
        connection
            .prepare_cached("INSERT OR IGNORE INTO meta (key, value) VALUES (?1 || ?2, '1')")?
            .execute([OWED, what])?;
    }
    Ok(())
}

pub(super) fn owes(connection: &Connection) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key >= ?1 AND key < ?2)")?
        .query_row([OWED, OWED_END], |row| row.get(0))
}

pub(super) fn owes_nothing(connection: &Connection) -> Result<()> {
    connection.execute(
        "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
        [OWED, OWED_END],
    )?;
    Ok(())
}

fn has_any(connection: &Connection) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM plugin_calls)")?
        .query_row([], |row| row.get(0))
}

/// Points each call at the entry that shows it now, once the chats have the ids
/// they go by. `cleared` are the chats the user emptied, `touched` those that
/// lost a message; with `all` every chat, since another program may have
/// changed any.
pub(super) fn settle(
    connection: &Connection,
    cleared: &[String],
    touched: &[String],
    all: bool,
) -> Result<()> {
    if !has_any(connection)? {
        return owes_nothing(connection);
    }
    atomically(connection, || {
        let owed: Vec<String> = connection
            .prepare("SELECT substr(key, length(?1) + 1) FROM meta WHERE key >= ?1 AND key < ?2")?
            .query_map([OWED, OWED_END], |row| row.get(0))?
            .collect::<Result<_>>()?;
        let owed = owed
            .iter()
            .filter_map(|what| serde_json::from_str::<(String, serde_json::Value)>(what).ok());
        let (retired, filed): (Vec<_>, Vec<_>) = owed.partition(|(_, what)| what.is_string());
        for (chat, entry) in &retired {
            connection.execute(
                "UPDATE plugin_calls SET entry = NULL WHERE chat = ?1 AND entry = ?2",
                params![canonical(connection, chat)?, entry.as_str()],
            )?;
        }
        for (chat, _) in &retired {
            assign(connection, &canonical(connection, chat)?, None)?;
        }
        for (chat, at) in &filed {
            assign(connection, &canonical(connection, chat)?, at.as_i64())?;
        }
        let missing = "entry IS NOT NULL AND NOT EXISTS
            (SELECT 1 FROM messages m WHERE m.chat = plugin_calls.chat AND m.id = plugin_calls.entry)";
        if all {
            // Official ZapFast retires entries too, and says nothing of it.
            connection.execute_batch(&format!(
                "CREATE TEMP TABLE plugin_calls_lost AS SELECT chat, call FROM plugin_calls WHERE {missing};
                 UPDATE plugin_calls SET entry = NULL WHERE {missing};"
            ))?;
            let chats: Vec<String> = connection
                .prepare("SELECT DISTINCT chat FROM plugin_calls WHERE entry IS NULL")?
                .query_map([], |row| row.get(0))?
                .collect::<Result<_>>()?;
            for chat in &chats {
                assign(connection, chat, None)?;
            }
            connection.execute_batch(
                "DELETE FROM plugin_calls WHERE entry IS NULL AND EXISTS (SELECT 1 FROM temp.plugin_calls_lost l
                    WHERE l.chat = plugin_calls.chat AND l.call = plugin_calls.call)
                 OR chat IN (SELECT r.chat FROM chat_removals r
                    WHERE NOT EXISTS (SELECT 1 FROM chats c WHERE c.id = r.chat));
                 DROP TABLE temp.plugin_calls_lost;",
            )?;
        }
        for chat in touched {
            connection.execute(
                &format!("DELETE FROM plugin_calls WHERE chat = ?1 AND {missing}"),
                [chat],
            )?;
        }
        for chat in cleared {
            connection.execute(
                "DELETE FROM plugin_calls WHERE chat = ?1 AND entry IS NULL",
                [chat],
            )?;
        }
        owes_nothing(connection)
    })
}

/// Gives the calls of a chat that have no entry the nearest one there is, each
/// its own. With `around` also those that an entry filed then can fit better
/// than the one they have.
fn assign(connection: &Connection, chat: &str, around: Option<i64>) -> Result<()> {
    struct Call {
        id: String,
        began: i64,
        from_me: bool,
        had: Option<String>,
        now: Option<String>,
    }
    let is_own = |call: &str, entry: &str| {
        entry == call || entry.strip_prefix(CALL_ENTRY_PREFIX) == Some(call)
    };
    let calls: Vec<Call> = connection
        .prepare_cached(
            "SELECT call, began, from_me, entry FROM plugin_calls
             WHERE chat = ?1 AND (entry IS NULL OR began BETWEEN ?2 - ?3 AND ?2 + ?3)",
        )?
        .query_map(params![chat, around, WINDOW], |row| {
            Ok(Call {
                id: row.get(0)?,
                began: row.get(1)?,
                from_me: row.get(2)?,
                had: row.get(3)?,
                now: None,
            })
        })?
        .collect::<Result<_>>()?;
    let mut free: Vec<Call> = calls
        .into_iter()
        .filter(|call| !call.had.as_ref().is_some_and(|had| is_own(&call.id, had)))
        .collect();
    // Not those of the calls that keep theirs.
    let mut near = connection.prepare_cached(
        "SELECT m.id, abs(m.timestamp - ?3) FROM messages m
         WHERE m.chat = ?1 AND m.from_me = ?2 AND m.timestamp BETWEEN ?3 - ?4 AND ?3 + ?4
         AND json_extract(m.content, '$.kind') = 'call'
         AND NOT EXISTS (SELECT 1 FROM plugin_calls c WHERE c.chat = m.chat AND c.entry = m.id
            AND c.call NOT IN (SELECT value FROM json_each(?5)))",
    )?;
    let names = json!(free.iter().map(|call| &call.id).collect::<Vec<_>>()).to_string();
    let mut pairs: Vec<(bool, i64, usize, String)> = Vec::new();
    for (index, call) in free.iter().enumerate() {
        let found = near.query_map(
            params![chat, call.from_me, call.began, WINDOW, names],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
        )?;
        for entry in found {
            let (entry, distance) = entry?;
            pairs.push((!is_own(&call.id, &entry), distance, index, entry));
        }
    }
    pairs.sort();
    let mut taken: Vec<String> = Vec::new();
    for (_, _, index, entry) in pairs {
        let call = &mut free[index];
        if call.now.is_none() && !taken.contains(&entry) {
            taken.push(entry.clone());
            call.now = Some(entry);
        }
    }
    for call in free.iter().filter(|call| call.now != call.had) {
        connection
            .prepare_cached("UPDATE plugin_calls SET entry = ?3 WHERE chat = ?1 AND call = ?2")?
            .execute(params![chat, call.id, call.now])?;
        if call.now.is_some() {
            connection.execute_batch(MOVED)?;
            connection.execute(
                "INSERT INTO temp.plugin_calls_moved (chat, call) VALUES (?1, ?2)",
                [chat, &call.id],
            )?;
        }
    }
    Ok(())
}

/// The calls that are shown by another message than when this was asked last,
/// by chat and id.
pub fn take_moved(connection: &Connection) -> Vec<(String, String)> {
    let taken = || -> Result<_> {
        let there: bool = connection
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name = 'plugin_calls_moved')",
            )?
            .query_row([], |row| row.get(0))?;
        if !there {
            return Ok(Vec::new());
        }
        let moved = connection
            .prepare("SELECT DISTINCT chat, call FROM temp.plugin_calls_moved")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_>>()?;
        connection.execute_batch("DROP TABLE temp.plugin_calls_moved")?;
        Ok(moved)
    };
    taken().unwrap_or_default()
}

/// The calls of a chat got the id it goes by now.
pub(super) fn rekey(connection: &Connection, from: &str, to: &str) -> Result<()> {
    connection.execute(
        "UPDATE OR IGNORE plugin_calls SET chat = ?2 WHERE chat = ?1",
        [from, to],
    )?;
    connection.execute("DELETE FROM plugin_calls WHERE chat = ?1", [from])?;
    Ok(())
}
