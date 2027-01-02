//! What the external tools left that no other feature did: a list the user
//! made, with addresses that may hold a key, and which of its tools each chat
//! may ask.
//!
//! An item gets its id before anything is written, beside what was copied, so
//! that a second try and an account that opens later mean the same ones.

use std::collections::BTreeMap;

use rusqlite::{Connection, Result, params};
use serde_json::{Map, Value, json};

use super::archive::{canonical, exists, step};
use super::{Chosen, chat_ref};
use crate::plugins::data::{Error, settings};
use crate::plugins::exits::address::Target;
use crate::plugins::exits::list;
use crate::plugins::exits::secrets::{self, Entry, Keyring};
use crate::plugins::manifest::Setting;
use crate::plugins::types::code;

pub(crate) const PLUGIN: &str = "parlo.external-tools";
/// The key of `settings.json`.
const OLD_LIST: &str = "external_tools";

/// What the plugin declares.
const LIST: &str = "tools";
const ADDRESS: &str = "url";
const ALLOWED: &str = "allowed";

/// Since when a chat may ask a tool, by the tool's name.
pub(super) const TOOLS: &str = "tool_mention_tools";
/// Since when a chat may ask any, from before they were chosen one by one.
pub(super) const CHATS: &str = "tool_mention_chats";
pub(super) const NOTES: &str = "tool_notes";
pub(super) const ORCA: &str = "tool_orca_chats";

struct Tool<'a> {
    id: &'a str,
    name: &'a str,
    /// The address, or the bot's name.
    target: &'a str,
    webhook: bool,
    old: &'a Value,
}

/// The tools the feature itself read: it dropped one of another kind.
fn tools(old: &Value) -> impl Iterator<Item = Tool<'_>> {
    old[OLD_LIST]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|old| {
            let webhook = match old.get("kind").map(Value::as_str) {
                None | Some(Some("webhook")) => true,
                Some(Some("orca")) => false,
                _ => return None,
            };
            Some(Tool {
                id: old["id"].as_str()?,
                name: old["name"].as_str().unwrap_or_default(),
                target: old["target"].as_str().unwrap_or_default().trim(),
                webhook,
                old,
            })
        })
}

/// Gives each tool the id of the item it becomes, once.
pub(super) fn give_ids(app: &Connection, old: &mut Value) -> std::result::Result<(), Error> {
    let mut any = false;
    let tools = old.get_mut(OLD_LIST).and_then(Value::as_array_mut);
    for tool in tools.into_iter().flatten().filter_map(Value::as_object_mut) {
        if !tool.contains_key("id") {
            let id = list::new_id().map_err(|_| Error::new(code::FAILED, "no random number"))?;
            tool.insert("id".into(), id.into());
            any = true;
        }
    }
    if any {
        step(|| {
            app.execute(
                "UPDATE plugin_legacy SET data = ?2 WHERE plugin = ?1 AND account = ''",
                [PLUGIN, &old.to_string()],
            )
        })?;
    }
    Ok(())
}

/// The list as the plugin has it, once every address is in the keyring. Parlo
/// may end before the list is saved: then the addresses are of no item, and go
/// at the next start, before this is done again.
pub(super) fn listed(
    app: &Connection,
    keyring: &dyn Keyring,
    old: &Value,
    declared: &[Setting],
) -> std::result::Result<Option<(&'static str, Value)>, Error> {
    let Some(setting) = declared.iter().find(|setting| setting.key == LIST) else {
        return Ok(None);
    };
    let mut all = json!([]);
    for tool in tools(old) {
        list::add_as(setting, &mut all, tool.id);
        let limit = tool.old["auto_limit"].as_u64().unwrap_or(10).min(100);
        let mut fields = vec![
            ("kind", if tool.webhook { "webhook" } else { "orca" }.into()),
            ("name", tool.name.into()),
            ("answer", (tool.old["answer"] != false).into()),
            ("limit", limit.into()),
            (
                "prefix",
                tool.old["auto_prefix"].as_str().unwrap_or_default().into(),
            ),
        ];
        if !tool.webhook {
            fields.push(("bot", tool.target.into()));
        }
        for (key, value) in fields {
            if list::set(setting, &mut all, tool.id, key, value).is_err() {
                log::warn!("a tool's old `{key}` is not possible any more");
            }
        }
        if !tool.webhook || tool.target.is_empty() {
            continue;
        }
        // Whether it may be on the local network is asked at each request.
        if Target::typed(tool.target, true).is_err() {
            log::warn!("a tool's old address is not possible any more, and was left out");
            continue;
        }
        let entry = Entry::of_item(PLUGIN, LIST, tool.id, ADDRESS);
        step(|| {
            secrets::bring(app, keyring, &entry, tool.target)
                .map_err(|why| Error::new(code::KEYRING_UNAVAILABLE, why).retryable())
        })?;
    }
    if all.as_array().is_none_or(Vec::is_empty) {
        return Ok(None);
    }
    // What the user added while the keyring was locked comes after them.
    let (there, damaged) = settings::settings(app)?;
    if damaged
        .iter()
        .any(|(plugin, key, _)| plugin == PLUGIN && key == LIST)
    {
        // Nobody knows what it holds besides, so it stays.
        return Err(Error::new(code::FAILED, "a stored value is damaged"));
    }
    let there = there
        .into_iter()
        .find(|saved| saved.plugin == PLUGIN && saved.key == LIST);
    if let (Some(all), Some(Value::Array(there))) =
        (all.as_array_mut(), there.map(|saved| saved.value))
    {
        all.extend(there);
    }
    Ok(Some((LIST, all)))
}

/// Which tools each chat may ask, and since when. `old` is what
/// `settings.json` said, with the ids.
pub(super) fn allowed(connection: &Connection, old: &Value) -> Result<Vec<Chosen>> {
    let ids: Vec<(String, &str)> = tools(old)
        .map(|tool| (tool.name.trim().to_lowercase(), tool.id))
        .collect();
    let mut chats: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    // One by one goes before all of them, and the first of a chat's two ids.
    for (table, tool) in [(TOOLS, "CAST(t.tool AS TEXT)"), (CHATS, "NULL")] {
        if !exists(connection, table)? {
            continue;
        }
        let chat = canonical("t.chat");
        let mut rows = connection.prepare(&format!(
            "SELECT {chat}, {tool}, CAST(t.since AS INTEGER) FROM {table} t ORDER BY t.since"
        ))?;
        let rows = rows.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (chat, tool, since) = row?;
            let since = json!({ "since": since.saturating_mul(1000) });
            for (name, id) in &ids {
                if tool.as_ref().is_none_or(|tool| tool == name) {
                    let marks = chats.entry(chat.clone()).or_default();
                    marks.entry(*id).or_insert_with(|| since.clone());
                }
            }
        }
    }
    let chosen = chats
        .into_iter()
        .map(|(chat, marks)| (chat, ALLOWED, marks.into()));
    Ok(chosen.collect())
}

/// Adds to what the user ticked in a chat since, which stays.
pub(super) fn add_marks(connection: &Connection, chosen: &[Chosen]) -> Result<()> {
    for (chat, _, marks) in chosen.iter().filter(|(_, key, _)| *key == ALLOWED) {
        connection.execute(
            "UPDATE plugin_settings SET value = json_patch(?4, value)
             WHERE plugin = ?1 AND key = ?2 AND chat = ?3",
            params![PLUGIN, ALLOWED, chat, marks.to_string()],
        )?;
    }
    Ok(())
}

/// Puts the whole list in the place of the one the user began.
pub(super) fn replace(app: &Connection, (key, all): &(&'static str, Value)) -> Result<()> {
    app.execute(
        "UPDATE plugin_settings SET value = ?3 WHERE plugin = ?1 AND key = ?2 AND chat = ''",
        params![PLUGIN, key, all.to_string()],
    )?;
    Ok(())
}

pub(super) fn note(account: &str, row: &rusqlite::Row<'_>) -> Result<Value> {
    let body: String = row.get(2)?;
    let note: Value = serde_json::from_str(&body).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, error.into())
    })?;
    Ok(json!({ "chat": chat_ref(account, row)?, "note": note }))
}
