//! The entries in the account's archive. What the user does writes them
//! ([`super::capture`]); everything else here is a write of its own, never in a
//! transaction that holds something of the user's.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, Result, params};

use super::capture::{Facts, What, Who, moved_to};
use super::{BYTES, ENTRIES, KEPT_FOR, files, step};
use crate::plugins::content;
use crate::plugins::types::Content;

/// The name starts with `plugin_`, so `data::lifecycle` drops both when the
/// account is unlinked. `next` is the only thing that must never go back.
///
/// `seq` is an entry's place in the log; without one it still waits for
/// WhatsApp. `turns` has the plugins it is for, each with the tries so far;
/// NULL while it is not known who listens. `path` is where the cache has or
/// had the file, `file` its name in the log's folder.
///
/// An answered entry stays without its content (`previous` is NULL) as long as
/// any would: a merge that meets the same change in the other copy of the
/// message finds its `print`.
const SCHEMA: &str = "
CREATE TABLE plugin_changes (
    id INTEGER PRIMARY KEY,
    seq INTEGER,
    what TEXT NOT NULL,
    chat TEXT NOT NULL,
    message TEXT NOT NULL,
    from_me INTEGER NOT NULL,
    at INTEGER NOT NULL,
    previous TEXT,
    current TEXT,
    print TEXT NOT NULL,
    turns TEXT,
    path TEXT,
    file TEXT,
    thumbnail BLOB
);
CREATE INDEX plugin_changes_by_message ON plugin_changes (message, chat, seq);
CREATE INDEX plugin_changes_open ON plugin_changes (seq) WHERE previous IS NOT NULL;
CREATE TABLE plugin_change_log (next INTEGER NOT NULL, listening INTEGER NOT NULL);
INSERT INTO plugin_change_log (next, listening) VALUES (1, 0);
";

pub type Turns = BTreeMap<String, u32>;

pub fn turns(turns: impl IntoIterator<Item = (String, u32)>) -> String {
    let turns: Turns = turns.into_iter().collect();
    serde_json::to_string(&turns).unwrap_or_default()
}

fn read_turns(turns: &str) -> Turns {
    serde_json::from_str(turns).unwrap_or_default()
}

pub fn installed(connection: &Connection) -> Result<bool> {
    connection
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'plugin_change_log')",
        )?
        .query_row([], |row| row.get(0))
}

pub fn install(connection: &Connection) -> Result<()> {
    if installed(connection)? {
        return Ok(());
    }
    connection.execute_batch(SCHEMA)
}

/// The triggers write here within the user's own writes, which a damaged page
/// would undo. So it is looked through before they are set. It is small.
pub fn is_sound(connection: &Connection) -> Result<bool> {
    for table in ["plugin_changes", "plugin_change_log"] {
        let found: String =
            connection.query_row(&format!("PRAGMA quick_check('{table}')"), [], |row| {
                row.get(0)
            })?;
        if found != "ok" {
            return Ok(false);
        }
    }
    connection.query_row("SELECT count(*) = 1 FROM plugin_change_log", [], |row| {
        row.get(0)
    })
}

pub fn listening(connection: &Connection) -> Result<bool> {
    connection.query_row("SELECT listening FROM plugin_change_log", [], |row| {
        row.get(0)
    })
}

pub fn set_listening(connection: &Connection, listening: bool) -> Result<()> {
    connection.execute(
        "UPDATE plugin_change_log SET listening = ?1 WHERE listening <> ?1",
        [listening],
    )?;
    Ok(())
}

/// Runs `work` whole or not at all: alone, or as a part of the transaction
/// the caller has open.
pub fn atomically<T>(connection: &Connection, work: impl FnOnce() -> Result<T>) -> Result<T> {
    connection.execute_batch("SAVEPOINT plugin_changes_write")?;
    let done = work().and_then(|value| {
        connection.execute_batch("RELEASE plugin_changes_write")?;
        Ok(value)
    });
    if done.is_err() {
        let _ = connection
            .execute_batch("ROLLBACK TO plugin_changes_write; RELEASE plugin_changes_write");
    }
    step();
    done
}

/// Every entry goes. The numbers go on.
pub fn empty(connection: &Connection) -> Result<()> {
    connection.execute("DELETE FROM plugin_changes", [])?;
    Ok(())
}

/// Brings the entries in line with an archive that was closed, or that a
/// program without the triggers wrote to.
pub fn catch_up(connection: &Connection) -> Result<()> {
    atomically(connection, || {
        connection.execute(
            concat!(
                "UPDATE plugin_changes SET chat = coalesce(",
                moved_to!("plugin_changes.chat", "plugin_changes.message"),
                ", chat)
                 WHERE NOT EXISTS (SELECT 1 FROM messages m
                    WHERE m.chat = plugin_changes.chat AND m.id = plugin_changes.message)"
            ),
            [],
        )?;
        connection.execute(
            "DELETE FROM plugin_changes WHERE NOT EXISTS (SELECT 1 FROM messages m
                WHERE m.chat = plugin_changes.chat AND m.id = plugin_changes.message)",
            [],
        )?;
        // What to put back if WhatsApp refused was only in memory: the message
        // stays deleted.
        let waiting: Vec<i64> = connection
            .prepare("SELECT id FROM plugin_changes WHERE seq IS NULL ORDER BY id")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_>>()?;
        for id in waiting {
            connection.execute(
                "UPDATE plugin_changes SET seq = (SELECT next FROM plugin_change_log) WHERE id = ?1",
                [id],
            )?;
            connection.execute("UPDATE plugin_change_log SET next = next + 1", [])?;
        }
        Ok(())
    })
}

/// Who gets each entry, asked again: a plugin that no longer listens to it does
/// not get it, and one that began to later does not either. Entries whose
/// listeners were not known get theirs.
pub fn ask_again(connection: &Connection, who: &Who) -> Result<()> {
    let mut read = connection.prepare(
        "SELECT id, what, chat, from_me, previous, turns FROM plugin_changes
         WHERE previous IS NOT NULL",
    )?;
    let mut rows = read.query([])?;
    let mut changed = Vec::new();
    while let Some(row) = rows.next()? {
        let before = row
            .get::<_, Option<String>>(5)?
            .map(|turns| read_turns(&turns));
        let after = asked(
            who,
            &row.get::<_, String>(1)?,
            &row.get::<_, String>(2)?,
            row.get(3)?,
            &row.get::<_, String>(4)?,
        );
        let after: Turns = match &before {
            Some(before) => before
                .iter()
                .filter(|(plugin, _)| after.contains(plugin))
                .map(|(plugin, tries)| (plugin.clone(), *tries))
                .collect(),
            None => after.into_iter().map(|plugin| (plugin, 0)).collect(),
        };
        if before.as_ref() != Some(&after) {
            changed.push((row.get::<_, i64>(0)?, after));
        }
    }
    drop(rows);
    for (id, after) in changed {
        if after.is_empty() {
            // Nobody was told of it, so nothing may remember it.
            connection.execute("DELETE FROM plugin_changes WHERE id = ?1", [id])?;
        } else {
            connection.execute(
                "UPDATE plugin_changes SET turns = ?2 WHERE id = ?1",
                params![id, turns(after)],
            )?;
        }
    }
    Ok(())
}

fn asked(who: &Who, what: &str, chat: &str, from_me: bool, previous: &str) -> Vec<String> {
    let (Some(what), Ok(previous)) = (
        What::from_name(what),
        serde_json::from_str::<Content>(previous),
    ) else {
        return Vec::new();
    };
    who(&Facts {
        what,
        chat,
        from_me,
        kind: content::kind_told(&previous),
        has_text: content::text_told(&previous).is_some_and(|text| !text.trim().is_empty()),
    })
}

/// The deleted messages whose cached file is not in the log's folder yet.
pub fn to_take(connection: &Connection) -> Result<Vec<(i64, PathBuf)>> {
    connection
        .prepare_cached(
            "SELECT seq, path FROM plugin_changes
             WHERE previous IS NOT NULL AND seq IS NOT NULL AND path IS NOT NULL AND file IS NULL",
        )?
        .query_map([], |row| {
            Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?)))
        })?
        .collect()
}

/// `None`: there is no file to be had.
pub fn taken(connection: &Connection, seq: i64, file: Option<&str>) -> Result<()> {
    connection.execute(
        "UPDATE plugin_changes SET file = ?2, path = iif(?2 IS NULL, NULL, path) WHERE seq = ?1",
        params![seq, file],
    )?;
    step();
    Ok(())
}

/// Where the cache had the files the log took over.
pub fn left_behind(connection: &Connection) -> Result<Vec<PathBuf>> {
    connection
        .prepare("SELECT path FROM plugin_changes WHERE path IS NOT NULL AND file IS NOT NULL")?
        .query_map([], |row| Ok(PathBuf::from(row.get::<_, String>(0)?)))?
        .collect()
}

/// The names in the log's folder that an entry still needs.
pub fn files_named(connection: &Connection) -> Result<HashSet<String>> {
    let mut named = HashSet::new();
    let mut read = connection.prepare_cached(
        "SELECT seq, file, thumbnail IS NOT NULL FROM plugin_changes
         WHERE previous IS NOT NULL AND seq IS NOT NULL",
    )?;
    let mut rows = read.query([])?;
    while let Some(row) = rows.next()? {
        if let Some(file) = row.get::<_, Option<String>>(1)? {
            named.insert(file);
        }
        if row.get(2)? {
            named.insert(files::preview_name(row.get(0)?));
        }
    }
    Ok(named)
}

/// Keeps the log within its bounds. Answers whom that cost entries, and how
/// many.
pub fn trim(connection: &Connection, now: i64) -> Result<Turns> {
    let mut lost = Turns::new();
    // Rows are read from the newest on, so all from the first that no longer
    // fits go. `octet_length` does not read the content.
    let mut read = connection.prepare_cached(
        "SELECT id, turns, at < ?1 OR rank > ?2 OR total > ?3 FROM (
            SELECT id, turns, at, row_number() OVER newest AS rank,
                sum(200 + ifnull(octet_length(previous), 0) + ifnull(octet_length(current), 0)
                    + ifnull(octet_length(thumbnail), 0)) OVER newest AS total
            FROM plugin_changes WINDOW newest AS (ORDER BY id DESC))",
    )?;
    let mut rows = read.query(params![
        now.saturating_sub(KEPT_FOR),
        ENTRIES as i64,
        BYTES as i64
    ])?;
    let mut gone = Vec::new();
    while let Some(row) = rows.next()? {
        if row.get(2)? {
            gone.push(row.get::<_, i64>(0)?);
            let turns = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            for plugin in read_turns(&turns).into_keys() {
                *lost.entry(plugin).or_default() += 1;
            }
        }
    }
    drop(rows);
    if !gone.is_empty() {
        atomically(connection, || {
            let mut delete =
                connection.prepare_cached("DELETE FROM plugin_changes WHERE id = ?1")?;
            gone.iter()
                .try_for_each(|id| delete.execute([id]).map(drop))
        })?;
    }
    Ok(lost)
}

/// The plugins an entry waits for.
pub fn waited_for(connection: &Connection) -> Result<Vec<String>> {
    connection
        .prepare_cached(
            "SELECT DISTINCT t.key FROM plugin_changes c, json_each(c.turns) t
             WHERE c.previous IS NOT NULL AND c.seq IS NOT NULL",
        )?
        .query_map([], |row| row.get(0))?
        .collect()
}

/// What this plugin is to get next: in order, but one that failed too often
/// comes after all others.
pub fn next(
    connection: &Connection,
    plugin: &str,
    most: u32,
    not: &HashSet<i64>,
) -> Result<Option<i64>> {
    let mut read = connection.prepare_cached(
        "SELECT c.seq FROM plugin_changes c, json_each(c.turns) t
         WHERE c.previous IS NOT NULL AND c.seq IS NOT NULL AND t.key = ?1
         ORDER BY t.value >= ?2, c.seq",
    )?;
    let mut rows = read.query(params![plugin, most])?;
    while let Some(row) = rows.next()? {
        let seq = row.get(0)?;
        if !not.contains(&seq) {
            return Ok(Some(seq));
        }
    }
    Ok(None)
}

pub struct Entry {
    pub what: What,
    pub chat: String,
    pub message: String,
    pub from_me: bool,
    pub at: i64,
    pub previous: Content,
    pub current: Option<Content>,
    pub file: Option<String>,
    pub thumbnail: Option<Vec<u8>>,
    pub tries: u32,
}

/// `None` when it went, or cannot be read.
pub fn entry(connection: &Connection, seq: i64, plugin: &str) -> Result<Option<Entry>> {
    let row = connection
        .prepare_cached(
            "SELECT what, chat, message, from_me, at, previous, current, file, thumbnail, turns
             FROM plugin_changes WHERE previous IS NOT NULL AND seq = ?1",
        )?
        .query_row([seq], |row| {
            Ok((
                (
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ),
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                (row.get(7)?, row.get(8)?),
                row.get::<_, String>(9)?,
            ))
        })
        .optional()?;
    Ok(row.and_then(|(facts, previous, current, blobs, turns)| {
        let (what, chat, message, from_me, at) = facts;
        let what = What::from_name(&what)?;
        let current = match current {
            Some(current) => Some(serde_json::from_str(&current).ok()?),
            None if what == What::Edited => return None,
            None => None,
        };
        Some(Entry {
            what,
            chat,
            message,
            from_me,
            at,
            previous: serde_json::from_str(&previous).ok()?,
            current,
            file: blobs.0,
            thumbnail: blobs.1,
            tries: *read_turns(&turns).get(plugin)?,
        })
    }))
}

/// Changes what one entry still has to do for a plugin: `None` when that is
/// over. Once it is over for all, the content goes.
pub fn set_turn(connection: &Connection, seq: i64, plugin: &str, tries: Option<u32>) -> Result<()> {
    atomically(connection, || {
        let row: Option<(i64, String)> = connection
            .prepare_cached(
                "SELECT id, turns FROM plugin_changes
                 WHERE previous IS NOT NULL AND seq = ?1 AND turns IS NOT NULL",
            )?
            .query_row([seq], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((id, before)) = row else {
            return Ok(());
        };
        let mut after = read_turns(&before);
        if !after.contains_key(plugin) {
            return Ok(());
        }
        match tries {
            Some(tries) => after.insert(plugin.to_owned(), tries),
            None => after.remove(plugin),
        };
        connection
            .prepare_cached(if after.is_empty() {
                "UPDATE plugin_changes SET turns = ?2, previous = NULL, current = NULL,
                    path = NULL, file = NULL, thumbnail = NULL WHERE id = ?1"
            } else {
                "UPDATE plugin_changes SET turns = ?2 WHERE id = ?1"
            })?
            .execute(params![id, turns(after)])?;
        Ok(())
    })
}
