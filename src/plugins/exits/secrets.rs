//! Addresses the user typed, in the system's keyring.
//!
//! Each has an entry of its own, and a row that is written before the entry and
//! removed after it. The row says nothing of the address: it is how an entry is
//! found again once its owner, an item of a list or the plugin itself, is gone.
//! Everything here but [`ensure_table`] blocks on the keyring.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use zeroize::Zeroizing;

use super::address::Target;
use super::{list, stored};
use crate::plugins::manifest::{Setting, SettingType};
use crate::plugins::types::{self, Error, SecretState, code};

/// The system's keyring, under Parlo's own service.
pub trait Keyring: Send + Sync {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Locked>;
    fn set(&self, entry: &str, secret: &[u8]) -> Result<(), Locked>;
    /// An entry that is not there is a success.
    fn delete(&self, entry: &str) -> Result<(), Locked>;
}

/// The keyring did not answer, or refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Locked;

pub const SAVE_FAILED: &str = "Could not save the address in the OS keyring.";
pub const REMOVE_FAILED: &str = "Could not remove the address from the OS keyring.";
/// The item was removed while its address was typed.
pub const ITEM_GONE: &str = "This item was removed.";

/// Where a secret belongs. `item` and `field` are empty for a setting that is
/// no list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    pub plugin: String,
    pub setting: String,
    pub item: String,
    pub field: String,
}

impl Entry {
    pub fn of_setting(plugin: &str, setting: &str) -> Self {
        Self::of_item(plugin, setting, "", "")
    }

    pub fn of_item(plugin: &str, setting: &str, item: &str, field: &str) -> Self {
        Self {
            plugin: plugin.to_owned(),
            setting: setting.to_owned(),
            item: item.to_owned(),
            field: field.to_owned(),
        }
    }

    /// Its name in the keyring. No part can hold a `/`.
    fn name(&self) -> String {
        format!(
            "plugin-secret/{}/{}/{}/{}",
            self.plugin, self.setting, self.item, self.field
        )
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS plugin_secrets (
    plugin TEXT NOT NULL,
    setting TEXT NOT NULL,
    item TEXT NOT NULL,
    field TEXT NOT NULL,
    PRIMARY KEY (plugin, setting, item, field)
) WITHOUT ROWID;
";

/// In the app's database, beside `plugin_settings`.
pub fn ensure_table(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(SCHEMA)
}

/// Saves what the user typed. The item it belongs to has to be in the saved
/// list already. The error is for the user.
pub fn save(
    connection: &Connection,
    keyring: &dyn Keyring,
    entry: &Entry,
    typed: &str,
    lan: bool,
) -> Result<(), &'static str> {
    Target::typed(typed, lan)?;
    let row = || {
        ensure_table(connection)?;
        if !entry.item.is_empty() && !owned(connection, entry)? {
            return Ok(false);
        }
        note(connection, entry)?;
        Ok::<_, rusqlite::Error>(true)
    };
    if !row().map_err(|_| SAVE_FAILED)? {
        return Err(ITEM_GONE);
    }
    put(keyring, entry, typed)
}

/// Saves the address of an item whose list is saved right after. If that never
/// happens, [`sweep`] removes it.
pub(in crate::plugins) fn bring(
    connection: &Connection,
    keyring: &dyn Keyring,
    entry: &Entry,
    address: &str,
) -> Result<(), &'static str> {
    ensure_table(connection)
        .and_then(|()| note(connection, entry))
        .map_err(|_| SAVE_FAILED)?;
    put(keyring, entry, address)
}

fn note(connection: &Connection, entry: &Entry) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT OR IGNORE INTO plugin_secrets (plugin, setting, item, field)
         VALUES (?1, ?2, ?3, ?4)",
        params![entry.plugin, entry.setting, entry.item, entry.field],
    )?;
    Ok(())
}

fn put(keyring: &dyn Keyring, entry: &Entry, typed: &str) -> Result<(), &'static str> {
    let (name, secret) = (entry.name(), typed.trim().as_bytes());
    keyring.set(&name, secret).map_err(|Locked| SAVE_FAILED)?;
    // Some keyrings take an entry and drop it.
    match keyring.get(&name) {
        Ok(Some(kept)) if kept.as_slice() == secret => Ok(()),
        _ => Err(SAVE_FAILED),
    }
}

/// The user emptied it.
pub fn clear(
    connection: &Connection,
    keyring: &dyn Keyring,
    entry: &Entry,
) -> Result<(), &'static str> {
    forget(connection, keyring, entry)
        .ok()
        .filter(|gone| *gone)
        .map(|_| ())
        .ok_or(REMOVE_FAILED)
}

/// What is kept, for the host itself. One that is no text counts as none.
pub(in crate::plugins) fn kept(
    keyring: &dyn Keyring,
    entry: &Entry,
) -> Result<Option<Zeroizing<String>>, Locked> {
    let kept = keyring.get(&entry.name())?;
    Ok(kept.and_then(|kept| Some(Zeroizing::new(std::str::from_utf8(&kept).ok()?.to_owned()))))
}

/// All a plugin may know of it.
pub fn state(keyring: &dyn Keyring, entry: &Entry) -> SecretState {
    match keyring.get(&entry.name()) {
        Ok(None) => SecretState::NotSet,
        Ok(Some(secret)) if std::str::from_utf8(&secret).is_ok() => SecretState::Set,
        Ok(Some(_)) | Err(Locked) => SecretState::Unreadable,
    }
}

/// The address a request goes to: what the user typed in the setting it names,
/// if that is on screen and still may be used.
///
/// `lists` gives the saved value of a setting. `lan` is what the user granted.
pub fn target(
    keyring: &dyn Keyring,
    plugin: &str,
    settings: &[Setting],
    lists: impl FnOnce(&str) -> Option<Value>,
    asked: &types::Address,
    lan: bool,
) -> Result<Target, Error> {
    let entry = entry(plugin, settings, lists, asked)?;
    let secret = keyring.get(&entry.name()).map_err(|Locked| {
        Error::new(code::KEYRING_UNAVAILABLE, "the keyring did not answer").retryable()
    })?;
    let secret = secret.ok_or_else(not_set)?;
    let typed = std::str::from_utf8(&secret)
        .map_err(|_| Error::new(code::FAILED, "the saved address cannot be read"))?;
    Target::typed(typed, lan).map_err(|reason| refused(reason, "the address is not allowed"))
}

/// Finds the secret a plugin names, by what its manifest and the user's list
/// say of it.
fn entry(
    plugin: &str,
    settings: &[Setting],
    lists: impl FnOnce(&str) -> Option<Value>,
    asked: &types::Address,
) -> Result<Entry, Error> {
    let wrong = |message| Error::new(code::INVALID_PARAMS, message);
    let setting = settings
        .iter()
        .find(|setting| setting.key == asked.setting)
        .ok_or_else(|| wrong("there is no such setting"))?;
    match (setting.kind, &asked.item, &asked.field) {
        (SettingType::Secret, None, None) => Ok(Entry::of_setting(plugin, &setting.key)),
        (SettingType::List, Some(item), Some(field)) => {
            let known = setting
                .fields
                .iter()
                .any(|known| known.key == *field && known.kind == SettingType::Secret);
            if !known {
                return Err(wrong("the field holds no address"));
            }
            let value = lists(&setting.key).unwrap_or_default();
            let values = list::item(&value, item)
                .ok_or_else(|| Error::new(code::GONE, "the item was removed"))?;
            // One the user does not see is not one the user agrees to.
            if !list::is_shown(setting, values, field) {
                return Err(not_set());
            }
            Ok(Entry::of_item(plugin, &setting.key, item, field))
        }
        _ => Err(wrong(
            "name a secret setting, or a list with its item and field",
        )),
    }
}

fn not_set() -> Error {
    Error::new(code::NO_KEY, "the user has not typed an address there")
}

pub(super) fn refused(reason: &str, message: &str) -> Error {
    Error {
        detail: Some(serde_json::json!({ "reason": reason })),
        ..Error::new(code::REFUSED, message)
    }
}

/// Removes every secret whose item is no longer in its list, and answers how
/// many the keyring kept. After each change of a list, and once at the start:
/// a kill, or a locked keyring, may have left some.
pub fn sweep(connection: &Connection, keyring: &dyn Keyring) -> Result<usize, Error> {
    let left = || {
        let mut left = Vec::new();
        for entry in entries(connection, None)? {
            if !entry.item.is_empty() && !owned(connection, &entry)? {
                left.push(entry);
            }
        }
        Ok(left)
    };
    forget_all(connection, keyring, left().map_err(stored)?)
}

/// Removes all of a plugin's, when the user removes it with its data. Answers
/// how many are left; with any, the plugin's data is not gone yet.
pub fn forget_plugin(
    connection: &Connection,
    keyring: &dyn Keyring,
    plugin: &str,
) -> Result<usize, Error> {
    let left = entries(connection, Some(plugin)).map_err(stored)?;
    forget_all(connection, keyring, left)
}

fn forget_all(
    connection: &Connection,
    keyring: &dyn Keyring,
    entries: Vec<Entry>,
) -> Result<usize, Error> {
    let mut left = 0;
    for entry in &entries {
        if !forget(connection, keyring, entry).map_err(stored)? {
            left += 1;
        }
    }
    Ok(left)
}

/// Whether the keyring let it go. The row goes last.
fn forget(connection: &Connection, keyring: &dyn Keyring, entry: &Entry) -> rusqlite::Result<bool> {
    if keyring.delete(&entry.name()).is_err() {
        return Ok(false);
    }
    ensure_table(connection)?;
    connection.execute(
        "DELETE FROM plugin_secrets WHERE plugin = ?1 AND setting = ?2 AND item = ?3 AND field = ?4",
        params![entry.plugin, entry.setting, entry.item, entry.field],
    )?;
    Ok(true)
}

fn entries(connection: &Connection, plugin: Option<&str>) -> rusqlite::Result<Vec<Entry>> {
    ensure_table(connection)?;
    connection
        .prepare_cached(
            "SELECT plugin, setting, item, field FROM plugin_secrets
             WHERE ?1 IS NULL OR plugin = ?1",
        )?
        .query_map([plugin], |row| {
            Ok(Entry {
                plugin: row.get(0)?,
                setting: row.get(1)?,
                item: row.get(2)?,
                field: row.get(3)?,
            })
        })?
        .collect()
}

/// Whether its item is in the saved list. One that cannot be read may still
/// have it.
fn owned(connection: &Connection, entry: &Entry) -> rusqlite::Result<bool> {
    let list: Option<String> = connection
        .prepare_cached(
            "SELECT value FROM plugin_settings WHERE plugin = ?1 AND key = ?2 AND chat = ''",
        )?
        .query_row([&entry.plugin, &entry.setting], |row| row.get(0))
        .optional()?;
    Ok(list.is_some_and(|list| {
        serde_json::from_str::<Value>(&list)
            .map_or(true, |list| list::item(&list, &entry.item).is_some())
    }))
}
