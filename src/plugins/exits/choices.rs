//! The values of a setting of type `choices`: which items of a list the user
//! ticked in a chat, and since when.
//!
//! It is a chat setting like any other, so a cleared chat keeps it, a merged id
//! takes it along, and a deleted chat or an unlinked account ends it. The item
//! is only a name here: one that left the list counts nowhere from that moment,
//! and [`tidy`] removes its marks when each archive can be written.

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::{list, stored};
use crate::plugins::manifest::Setting;
use crate::plugins::types::{Choice, Choices, Error};

/// The marks that count: those of items the list still has. Nothing else of
/// what is saved comes out.
pub fn view(marks: &Value, list: &Value) -> Choices {
    list::items(list)
        .filter_map(|(id, _)| Some((id.to_owned(), read(marks.get(id)?)?)))
        .collect()
}

fn read(mark: &Value) -> Option<Choice> {
    Some(Choice {
        since: mark.get("since")?.as_i64()?,
    })
}

/// Ticks an item, or unticks it: what to save for the chat, `None` when nothing
/// is ticked any more. One that was ticked keeps its moment.
pub fn mark(marks: &Value, list: &Value, item: &str, on: bool, now: i64) -> Option<Value> {
    let mut marks = view(marks, list);
    if !on {
        marks.remove(item);
    } else if list::item(list, item).is_some() {
        marks
            .entry(item.to_owned())
            .or_insert(Choice { since: now });
    }
    (!marks.is_empty()).then(|| json!(marks))
}

/// A line of the chat's submenu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub item: String,
    pub name: String,
    pub on: bool,
    /// The manifest's `unusable` holds for it: its text stands beside the name.
    pub unusable: bool,
}

/// Every item with whether this chat has it. The count in the submenu's name
/// is that of the rows that are on. `list` is the setting the items are from.
pub fn rows(choices: &Setting, list: &Setting, items: &Value, marks: &Value) -> Vec<Row> {
    let marks = view(marks, items);
    list::items(items)
        .map(|(id, item)| Row {
            item: id.to_owned(),
            name: list::name(list, item).to_owned(),
            on: marks.contains_key(id),
            unusable: choices
                .unusable
                .as_ref()
                .is_some_and(|rule| *list::value_of(list, item, &rule.field) == rule.is),
        })
        .collect()
}

/// A chat with something ticked, for the plugin's Settings page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marked {
    pub chat: String,
    pub since: i64,
    pub marks: Choices,
}

/// The chats of one account with any mark, the one ticked first at the top.
pub fn marked(
    archive: &Connection,
    plugin: &str,
    key: &str,
    list: &Value,
) -> Result<Vec<Marked>, Error> {
    let mut found: Vec<Marked> = saved(archive, plugin, key)
        .map_err(stored)?
        .into_iter()
        .filter_map(|(chat, marks)| {
            let marks = view(&marks, list);
            let since = marks.values().map(|mark| mark.since).min()?;
            Some(Marked { chat, since, marks })
        })
        .collect();
    found.sort_by(|a, b| a.since.cmp(&b.since).then_with(|| a.chat.cmp(&b.chat)));
    Ok(found)
}

/// Removes the marks of items the list does not have, in one account's archive,
/// and answers the chats that changed. After an item is removed, and when an
/// archive opens: it may have been closed then. A list that could not be read
/// is `null`, and removes nothing.
pub fn tidy(
    archive: &Connection,
    plugin: &str,
    key: &str,
    list: &Value,
) -> Result<Vec<String>, Error> {
    if !list.is_array() {
        return Ok(Vec::new());
    }
    let work = || {
        let transaction = archive.unchecked_transaction()?;
        let mut changed = Vec::new();
        for (chat, marks) in saved(archive, plugin, key)? {
            let kept = view(&marks, list);
            if marks.as_object().is_some_and(|all| all.len() == kept.len()) {
                continue;
            }
            if kept.is_empty() {
                archive.execute(
                    "DELETE FROM plugin_settings WHERE plugin = ?1 AND key = ?2 AND chat = ?3",
                    params![plugin, key, chat],
                )?;
            } else {
                archive.execute(
                    "UPDATE plugin_settings SET value = ?4
                     WHERE plugin = ?1 AND key = ?2 AND chat = ?3",
                    params![plugin, key, chat, json!(kept).to_string()],
                )?;
            }
            changed.push(chat);
        }
        transaction.commit()?;
        Ok(changed)
    };
    work().map_err(stored)
}

fn saved(archive: &Connection, plugin: &str, key: &str) -> rusqlite::Result<Vec<(String, Value)>> {
    archive
        .prepare_cached(
            "SELECT chat, value FROM plugin_settings
             WHERE plugin = ?1 AND key = ?2 AND chat <> ''",
        )?
        .query_map([plugin, key], |row| {
            let marks: String = row.get(1)?;
            Ok((
                row.get(0)?,
                serde_json::from_str(&marks).unwrap_or_default(),
            ))
        })?
        .collect()
}
