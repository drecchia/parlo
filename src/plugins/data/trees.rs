//! Stored trees: the last thing a plugin drew for a message, a chat or `*`,
//! so the host can paint it with no plugin running.
//!
//! A tree is kept as the JSON it came in. `plugins::ui` validated it before it
//! got here.

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

use super::{
    Error, Writer, atomically, calls, canonical, check_owner, check_usage, install, ready, usage,
};
use crate::plugins::types::code;

pub const BYTES_PER_TREE: usize = 32 * 1024;
/// The same of a row between the messages, which can hold a tool's answer.
pub const BYTES_PER_ITEM: usize = 128 * 1024;

/// What a message says, to tell whether a tree drawn for it still holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// Of what the sender sent and nothing else: the kind, the text or
    /// caption, and what identifies the file (the SHA-256 the message gives
    /// for it). Never where the file is, whether it was downloaded, the
    /// delivery status or the reactions, which change on their own.
    pub fn of(kind: &str, text: Option<&str>, media: Option<&[u8]>) -> Self {
        let mut hash = Sha256::new();
        for part in [Some(kind.as_bytes()), text.map(str::as_bytes), media] {
            // The length keeps the end of one part from reading as the start
            // of the next, and a missing part from an empty one.
            hash.update(
                part.map_or(u64::MAX, |part| part.len() as u64)
                    .to_le_bytes(),
            );
            hash.update(part.unwrap_or_default());
        }
        Self(hash.finalize().into())
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// What a tree is drawn for. `Default` is `*`, kept in the app's database;
/// the others go to their account's archive.
#[derive(Clone, Copy, Debug)]
pub enum TreeKey<'a> {
    Default,
    Chat(&'a str),
    Message {
        chat: &'a str,
        id: &'a str,
        content: Fingerprint,
    },
    /// A call, whatever message stands for it.
    Call {
        chat: &'a str,
        call: &'a str,
    },
    /// A row between the messages, `at` in Unix milliseconds.
    Item {
        chat: &'a str,
        item: &'a str,
        at: Option<i64>,
    },
}

/// `chat` is empty for a `*` tree, `message` for one that is not a message's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredTree {
    pub plugin: String,
    pub anchor: String,
    pub chat: String,
    pub message: String,
    /// The plugin's own id of a row between the messages, and where it stands.
    pub item: Option<(String, i64)>,
    /// The call it is of. `message` is empty then.
    pub call: Option<String>,
    pub tree: String,
}

/// Stores a tree in place of the one that key had, or with `None` removes it.
pub fn set_tree(
    connection: &Connection,
    writer: &Writer<'_>,
    anchor: &str,
    key: TreeKey<'_>,
    tree: Option<&str>,
) -> Result<(), Error> {
    let most = match key {
        TreeKey::Item { .. } => BYTES_PER_ITEM,
        _ => BYTES_PER_TREE,
    };
    if tree.is_some_and(|tree| tree.len() > most) {
        return Err(Error::new(
            code::TOO_LARGE,
            format!("a stored tree has at most {} KiB here", most / 1024),
        ));
    }
    if matches!(
        key,
        TreeKey::Chat("")
            | TreeKey::Message { chat: "", .. }
            | TreeKey::Message { id: "", .. }
            | TreeKey::Call { chat: "", .. }
            | TreeKey::Call { call: "", .. }
            | TreeKey::Item { chat: "", .. }
            | TreeKey::Item { item: "", .. }
    ) {
        return Err(Error::new(
            code::INVALID_PARAMS,
            "a chat, a message, a call and an item have an id",
        ));
    }
    let installed = ready(connection)?;
    if tree.is_none() && !installed {
        return Ok(());
    }
    atomically(connection, || {
        let of_account = !matches!(key, TreeKey::Default);
        if !installed {
            install(connection, of_account)?;
        }
        let (mut item, mut at) = ("", None);
        let mut of_call = std::borrow::Cow::Borrowed("");
        let (chat, message, content) = match key {
            TreeKey::Default => (String::new(), "", None),
            TreeKey::Chat(chat) => (canonical(connection, chat)?, "", None),
            TreeKey::Item {
                chat,
                item: of,
                at: moment,
            } => {
                (item, at) = (of, moment);
                (canonical(connection, chat)?, "", None)
            }
            TreeKey::Call { chat, call } => {
                of_call = call.into();
                (canonical(connection, chat)?, "", None)
            }
            TreeKey::Message { chat, id, content } => {
                let chat = canonical(connection, chat)?;
                match calls::of_entry(connection, &chat, id)? {
                    Some(call) => {
                        of_call = call.into();
                        (chat, "", None)
                    }
                    None => (chat, id, Some(content.0)),
                }
            }
        };
        let before = usage(connection, writer.plugin)?;
        connection
            .prepare_cached(
                "DELETE FROM plugin_trees
                 WHERE chat = ?1 AND message = ?2 AND plugin = ?3 AND anchor = ?4
                 AND call = ?6 AND item = ?5",
            )?
            .execute([&chat, message, writer.plugin, anchor, item, &of_call])?;
        let Some(tree) = tree else {
            return Ok(());
        };
        if of_account {
            check_owner(connection, &chat, message, &of_call, writer.began)?;
        }
        connection
            .prepare_cached(
                "INSERT INTO plugin_trees (plugin, anchor, chat, message, content, tree, item, at, call)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?
            .execute(params![
                writer.plugin,
                anchor,
                chat,
                message,
                content,
                tree,
                item,
                at,
                of_call
            ])?;
        check_usage(connection, writer.plugin, before)
    })
}

/// Forgets that a plugin had nothing to draw at an anchor, in one chat or in
/// all of them.
pub fn forget_empty(
    connection: &Connection,
    plugin: &str,
    anchor: &str,
    empty: &str,
    chat: Option<&str>,
) -> Result<(), Error> {
    if !ready(connection)? {
        return Ok(());
    }
    atomically(connection, || {
        connection
            .prepare_cached(
                "DELETE FROM plugin_trees WHERE plugin = ?1 AND anchor = ?2 AND tree = ?3
                 AND (?4 IS NULL OR chat = ?4)",
            )?
            .execute(params![plugin, anchor, empty, chat])?;
        Ok(())
    })
}

const MESSAGE_TREES: &str = "SELECT t.plugin, t.anchor, t.chat, t.message, t.tree, t.content
     FROM json_each(?2) AS page CROSS JOIN plugin_trees AS t
     WHERE t.chat = ?1 AND t.message = page.value
     AND t.call = '' AND t.item = '' AND t.tree IS NOT NULL";

const CHAT_TREES: &str = "SELECT t.plugin, t.anchor, t.chat, t.message, t.tree
     FROM json_each(?1) AS page CROSS JOIN plugin_trees AS t
     WHERE t.chat = page.value AND t.message = ''
     AND t.call = '' AND t.item = '' AND t.tree IS NOT NULL";

const CALL_TREES: &str = "SELECT plugin, anchor, chat, message, tree FROM plugin_trees
     WHERE chat = ?1 AND message = '' AND call = ?2 AND item = '' AND tree IS NOT NULL";

const ITEM_TREES: &str = "SELECT plugin, anchor, chat, message, tree, item, at FROM plugin_trees
     WHERE chat = ?1 AND message = '' AND call = '' AND item <> ''
     AND at IS NOT NULL AND tree IS NOT NULL";

/// The rows plugins put between one chat's messages.
pub fn item_trees(connection: &Connection, chat: &str) -> Result<Vec<StoredTree>, Error> {
    if !ready(connection)? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare_cached(ITEM_TREES)?;
    let rows = statement.query_map([chat], |row| {
        Ok(StoredTree {
            item: Some((row.get(5)?, row.get(6)?)),
            ..tree_from_row(row)?
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The trees of a page of one chat's messages. `content` answers what a
/// message says now, and is asked only about those that have a tree; a tree
/// drawn for other content is left out.
pub fn message_trees(
    connection: &Connection,
    chat: &str,
    ids: &[&str],
    mut content: impl FnMut(&str) -> Option<Fingerprint>,
) -> Result<Vec<StoredTree>, Error> {
    if !ready(connection)? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare_cached(MESSAGE_TREES)?;
    let mut rows = statement.query(params![chat, serde_json::json!(ids).to_string()])?;
    let mut trees: Vec<StoredTree> = Vec::new();
    // The rows of one message come together.
    let mut now: Option<(String, Option<Fingerprint>)> = None;
    while let Some(row) = rows.next()? {
        let message: String = row.get(3)?;
        let current = match &now {
            Some((id, current)) if *id == message => *current,
            _ => {
                let current = content(&message);
                now = Some((message, current));
                current
            }
        };
        if current.is_some() && row.get::<_, Option<[u8; 32]>>(5)?.map(Fingerprint) == current {
            trees.push(tree_from_row(row)?);
        }
    }
    Ok(trees)
}

/// The trees of one call.
pub fn call_trees(
    connection: &Connection,
    chat: &str,
    call: &str,
) -> Result<Vec<StoredTree>, Error> {
    if !ready(connection)? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare_cached(CALL_TREES)?;
    let rows = statement.query_map([chat, call], |row| {
        Ok(StoredTree {
            call: Some(call.to_owned()),
            ..tree_from_row(row)?
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The trees of a set of chats, for their rows and headers.
pub fn chat_trees(connection: &Connection, chats: &[&str]) -> Result<Vec<StoredTree>, Error> {
    if !ready(connection)? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare_cached(CHAT_TREES)?;
    let rows = statement.query_map([serde_json::json!(chats).to_string()], tree_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The `*` trees, from the app's database.
pub fn default_trees(connection: &Connection) -> Result<Vec<StoredTree>, Error> {
    chat_trees(connection, &[""])
}

fn tree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredTree> {
    Ok(StoredTree {
        plugin: row.get(0)?,
        anchor: row.get(1)?,
        chat: row.get(2)?,
        message: row.get(3)?,
        item: None,
        call: None,
        tree: row.get(4)?,
    })
}

#[cfg(test)]
pub(super) const PAGE_QUERIES: [&str; 2] = [MESSAGE_TREES, CHAT_TREES];
