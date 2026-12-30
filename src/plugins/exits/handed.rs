//! `process.file`: a copy of a message's file for another program, which may
//! open it long after the command that named it.
//!
//! Each is a row in the archive of the account and a file in a folder of that
//! account, `<folder>/<random>/<name>`. The row comes first, so a file without
//! one is a file nobody may have any more, and [`sweep`] removes it.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use super::process::private_folder;
use super::{random, stored};
use crate::plugins::types::{Error, code};

/// How long another program may take to open one, in milliseconds.
pub const KEPT: i64 = 7 * 24 * 60 * 60 * 1000;
/// How often to look for what is past its time, in milliseconds.
pub const LOOK: i64 = 24 * 60 * 60 * 1000;
/// Characters of a name.
const LONGEST_NAME: usize = 100;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS plugin_handed (
    place TEXT PRIMARY KEY,
    plugin TEXT NOT NULL,
    chat TEXT NOT NULL,
    size INTEGER NOT NULL,
    until INTEGER NOT NULL
) WITHOUT ROWID;
";

/// In the account's archive; in the app's database for files of no account.
pub fn ensure_table(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(SCHEMA)
}

/// The file to hand over.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    pub path: &'a Path,
    /// The canonical id of the chat it is from; empty for a file of none.
    pub chat: &'a str,
}

/// Puts the file where another program finds it, under this name, and answers
/// its path. `room` is what the plugin may still keep, with what its records
/// hold and [`held`] counted.
pub fn hand(
    connection: &Connection,
    folder: &Path,
    plugin: &str,
    source: Source<'_>,
    name: &str,
    room: u64,
    now: i64,
) -> Result<PathBuf, Error> {
    if !is_plain(name) {
        return Err(Error::new(
            code::INVALID_PARAMS,
            "this is not a file's name",
        ));
    }
    let gone = |_| Error::new(code::GONE, "the file is no longer there");
    let size = source.path.metadata().map_err(gone)?.len();
    if size > room {
        return Err(Error::new(code::FULL, "the plugin keeps too many files"));
    }
    let place = random::<16>()?;
    ensure_table(connection)
        .and_then(|()| {
            connection.execute(
                "INSERT INTO plugin_handed (place, plugin, chat, size, until)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![place, plugin, source.chat, size as i64, now + KEPT],
            )
        })
        .map_err(stored)?;
    let path = folder.join(&place).join(name);
    let put = private_folder(&folder.join(&place)).and_then(|()| {
        // A link takes no room. Some disks have none, and some folders are on
        // another disk.
        std::fs::hard_link(source.path, &path)
            .or_else(|_| std::fs::copy(source.path, &path).map(drop))
    });
    if put.is_err() {
        remove(connection, folder, &place)?;
        return Err(Error::new(
            code::FAILED,
            "the file could not be handed over",
        ));
    }
    Ok(path)
}

/// One name, on every system.
fn is_plain(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    let device = ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|device| stem.trim_end().eq_ignore_ascii_case(device))
        || (stem.chars().count() == 4
            && ["com", "lpt"]
                .iter()
                .any(|port| stem.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(port))));
    !name.is_empty()
        && !device
        && name.chars().count() <= LONGEST_NAME
        && !name.starts_with([' ', '.'])
        && !name.ends_with([' ', '.'])
        && !name.contains(|c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c))
}

/// The bytes a plugin's files take, for its limit.
pub fn held(connection: &Connection, plugin: &str) -> Result<u64, Error> {
    let size: i64 = ensure_table(connection)
        .and_then(|()| {
            connection
                .prepare_cached("SELECT ifnull(sum(size), 0) FROM plugin_handed WHERE plugin = ?1")?
                .query_row([plugin], |row| row.get(0))
        })
        .map_err(stored)?;
    Ok(size.unsigned_abs())
}

/// The chat was cleared or deleted. Its files go with the next [`sweep`].
pub fn chat_gone(connection: &Connection, chat: &str) -> rusqlite::Result<()> {
    ensure_table(connection)?;
    connection
        .prepare_cached("DELETE FROM plugin_handed WHERE chat = ?1 AND chat <> ''")?
        .execute([chat])
        .map(drop)
}

/// A privacy id became a number.
pub fn chat_moved(connection: &Connection, from: &str, to: &str) -> rusqlite::Result<()> {
    ensure_table(connection)?;
    connection
        .prepare_cached("UPDATE plugin_handed SET chat = ?2 WHERE chat = ?1")?
        .execute([from, to])
        .map(drop)
}

/// The plugin is removed, with its data. Its files go with the next [`sweep`].
pub fn forget_plugin(connection: &Connection, plugin: &str) -> Result<(), Error> {
    ensure_table(connection)
        .and_then(|()| connection.execute("DELETE FROM plugin_handed WHERE plugin = ?1", [plugin]))
        .map(drop)
        .map_err(stored)
}

/// Removes what is past its time, and what a kill left: rows without a file and
/// files without a row. When the archive opens, after a chat or a plugin went,
/// and once a day. On the connection that hands files over, so that none is being handed over.
pub fn sweep(connection: &Connection, folder: &Path, now: i64) -> Result<(), Error> {
    let work = || {
        ensure_table(connection)?;
        connection
            .prepare("SELECT place, until FROM plugin_handed")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, i64)>>>()
    };
    let rows = work().map_err(stored)?;
    let mut kept = std::collections::HashSet::new();
    for (place, until) in rows {
        // One from further ahead than possible is of a clock that was wrong.
        let there =
            std::fs::read_dir(folder.join(&place)).is_ok_and(|mut files| files.next().is_some());
        if there && (now..=now + KEPT).contains(&until) {
            kept.insert(place);
        } else {
            remove(connection, folder, &place)?;
        }
    }
    for place in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if !place
            .file_name()
            .to_str()
            .is_some_and(|name| kept.contains(name))
        {
            let _ = std::fs::remove_dir_all(place.path());
        }
    }
    Ok(())
}

/// The file first; its row stays while a program has the file open.
fn remove(connection: &Connection, folder: &Path, place: &str) -> Result<(), Error> {
    match std::fs::remove_dir_all(folder.join(place)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Ok(()),
    }
    connection
        .execute("DELETE FROM plugin_handed WHERE place = ?1", [place])
        .map(drop)
        .map_err(stored)
}
