//! The values of declared settings: an app setting in the app's database, a
//! chat's own value in its account's archive.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::{Error, atomically, canonical, check_owner, install, ready};
use crate::plugins::condition::{Stored, effective};
use crate::plugins::manifest::{Setting, SettingScope};
use crate::plugins::types::code;

/// One saved value; `chat` is `None` for an app setting.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub plugin: String,
    pub key: String,
    pub chat: Option<String>,
    pub value: Value,
}

/// The value in force, by the one rule of [`effective`]; `None` when there is
/// none. `app` is `None` while the app's database does not exist; `chat` is
/// the chat asked about, with its account's archive.
pub fn setting(
    app: Option<&Connection>,
    chat: Option<(&Connection, &str)>,
    plugin: &str,
    declared: &Setting,
) -> Result<Option<Value>, Error> {
    if declared.scope == SettingScope::Chat && chat.is_none() {
        return Err(Error::new(
            code::INVALID_PARAMS,
            "this setting is asked about a chat",
        ));
    }
    let app = match app {
        Some(app) if declared.scope != SettingScope::Chat => value(app, plugin, &declared.key, "")?,
        _ => None,
    };
    let chat = match chat {
        Some((account, chat)) if declared.scope != SettingScope::App => {
            value(account, plugin, &declared.key, &canonical(account, chat)?)?
        }
        _ => None,
    };
    let stored = Stored {
        app: app.as_ref(),
        chat: chat.as_ref(),
    };
    Ok(effective(declared, stored).cloned())
}

/// Saves a value, or with `None` goes back to the default. With a chat,
/// `connection` is its account's archive; without one, the app's database.
/// `also` is done with it, or neither is.
pub fn set_setting(
    connection: &Connection,
    plugin: &str,
    key: &str,
    chat: Option<&str>,
    value: Option<&Value>,
    also: impl FnOnce(&Connection) -> rusqlite::Result<()>,
) -> Result<(), Error> {
    let installed = ready(connection)?;
    atomically(connection, || {
        also(connection)?;
        if !installed {
            if value.is_none() {
                return Ok(());
            }
            install(connection, chat.is_some())?;
        }
        let owner = match chat {
            Some(chat) => canonical(connection, chat)?,
            None => String::new(),
        };
        connection.execute(
            "DELETE FROM plugin_settings WHERE plugin = ?1 AND key = ?2 AND chat = ?3",
            params![plugin, key, owner],
        )?;
        let Some(value) = value else {
            return Ok(());
        };
        if chat.is_some() {
            check_owner(connection, &owner, "", "", None)?;
        }
        connection.execute(
            "INSERT INTO plugin_settings (plugin, key, chat, value) VALUES (?1, ?2, ?3, ?4)",
            params![plugin, key, owner, value.to_string()],
        )?;
        Ok(())
    })
}

/// Writes what a feature that was part of Parlo had chosen, all of it together
/// with `also`: the chat, or `""` in the app's database, the key and the value.
/// What is saved already stays, and a chat that was removed gets nothing.
pub(in crate::plugins) fn take_over(
    connection: &Connection,
    plugin: &str,
    chosen: &[(String, &'static str, Value)],
    also: impl FnOnce(&Connection) -> rusqlite::Result<()>,
) -> Result<(), Error> {
    let installed = ready(connection)?;
    atomically(connection, || {
        if !installed && !chosen.is_empty() {
            install(connection, chosen.iter().any(|(chat, ..)| !chat.is_empty()))?;
        }
        for (chat, key, value) in chosen {
            let mut owner = String::new();
            if !chat.is_empty() {
                owner = canonical(connection, chat)?;
                // It was chosen in a chat that was there.
                let there: bool = connection
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM chats WHERE id = ?1)")?
                    .query_row([&owner], |row| row.get(0))?;
                if !there {
                    continue;
                }
            }
            connection
                .prepare_cached(
                    "INSERT INTO plugin_settings (plugin, key, chat, value)
                     VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
                )?
                .execute(params![plugin, key, owner, value.to_string()])?;
        }
        also(connection)?;
        Ok(())
    })
}

/// The plugin, the key and the chat of a value that does not read.
pub type Damaged = (String, String, Option<String>);

/// Every value saved here, for the host to keep beside what it draws, and whose
/// does not read. An error is one of the database, and says nothing of any.
pub fn settings(connection: &Connection) -> Result<(Vec<Saved>, Vec<Damaged>), Error> {
    let (mut all, mut damaged) = (Vec::new(), Vec::new());
    if !ready(connection)? {
        return Ok((all, damaged));
    }
    let mut statement = connection.prepare(
        "SELECT plugin, key, chat, value FROM plugin_settings ORDER BY chat, plugin, key",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let (plugin, key, chat): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let chat = (!chat.is_empty()).then_some(chat);
        let value = row.get_ref(3)?.as_str().ok();
        match value.and_then(|value| parse(value).ok()) {
            Some(value) => all.push(Saved {
                plugin,
                key,
                chat,
                value,
            }),
            None => damaged.push((plugin, key, chat)),
        }
    }
    Ok((all, damaged))
}

/// What is saved for the app, where a value that does not read is null: it is no
/// other value, and there is one.
pub(in crate::plugins) fn saved_or_damaged(
    app: &Connection,
    plugin: &str,
    key: &str,
) -> Result<Option<Value>, Error> {
    if !ready(app)? {
        return Ok(None);
    }
    let saved = text(app, plugin, key, "")?;
    Ok(saved.map(|saved| parse(&saved).unwrap_or_default()))
}

pub(in crate::plugins) fn value(
    connection: &Connection,
    plugin: &str,
    key: &str,
    chat: &str,
) -> Result<Option<Value>, Error> {
    if !ready(connection)? {
        return Ok(None);
    }
    let value = text(connection, plugin, key, chat)?;
    value.as_deref().map(parse).transpose()
}

fn text(
    connection: &Connection,
    plugin: &str,
    key: &str,
    chat: &str,
) -> rusqlite::Result<Option<String>> {
    connection
        .prepare_cached(
            "SELECT value FROM plugin_settings WHERE plugin = ?1 AND key = ?2 AND chat = ?3",
        )?
        .query_row([plugin, key, chat], |row| row.get(0))
        .optional()
}

pub(super) fn parse(value: &str) -> Result<Value, Error> {
    serde_json::from_str(value).map_err(|_| Error::new(code::FAILED, "a stored value is damaged"))
}
