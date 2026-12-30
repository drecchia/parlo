//! What the user confirmed in the Forward dialog: these messages, as they were
//! then, for these chats, each once, for 24 hours. It lies in the archive the
//! copies leave from, so that a ticket and the credit it takes are one write.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, Result, params};

use super::DAY;
use super::ports::Blob;
use super::store::{self, atomically, ensure_tables};
use super::ticket::blob_of;
use crate::plugins::data::trees::Fingerprint;
use crate::plugins::types::{ChatRef, Content, Error, Part, PartContent, code};

/// One the plugin has just accepted.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirmation {
    pub plugin: String,
    /// The delivery's id.
    pub cause: String,
    pub from: ChatRef,
    /// By their ids, as they were when the user clicked.
    pub messages: Vec<(String, Seen)>,
    /// Canonical ids. None for a row that takes the messages itself.
    pub to: Vec<String>,
}

/// A message as the user saw it when they confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    print: Fingerprint,
    /// A document's name, when it had one. Without, the plugin picks it.
    name: Option<String>,
}

/// Keeps one. The same again changes nothing.
pub fn confirm(connection: &Connection, confirmed: &Confirmation, at: i64) -> Result<()> {
    let Confirmation {
        plugin,
        cause,
        from,
        messages,
        to,
    } = confirmed;
    atomically(connection, || {
        ensure_tables(connection)?;
        let new = connection.execute(
            "INSERT INTO plugin_confirmations (plugin, cause, account, chat, until)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![plugin, cause, from.account, from.chat, at + DAY],
        )?;
        if new == 0 {
            return Ok(());
        }
        let mut credit = connection.prepare_cached(
            "INSERT INTO plugin_credits (plugin, cause, message, chat, print, name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT DO NOTHING",
        )?;
        for chat in to {
            for (message, seen) in messages {
                let print = seen.print.bytes();
                credit.execute(params![plugin, cause, message, chat, print, seen.name])?;
            }
        }
        Ok(())
    })
}

/// The chat the messages came from was cleared or deleted, or with none its
/// account was unlinked: what was not handed over yet is not any more.
pub fn source_gone(connection: &Connection, account: &str, chat: Option<&str>) -> Result<()> {
    let known = "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'plugin_credits')";
    if !connection.query_row(known, [], |row| row.get::<_, bool>(0))? {
        return Ok(());
    }
    atomically(connection, || {
        connection.execute(
            "DELETE FROM plugin_credits WHERE EXISTS (SELECT 1 FROM plugin_confirmations c
                WHERE c.plugin = plugin_credits.plugin AND c.cause = plugin_credits.cause
                AND c.account = ?1 AND c.chat = ifnull(?2, c.chat))",
            params![account, chat],
        )?;
        connection.execute(
            "DELETE FROM plugin_confirmations WHERE account = ?1 AND chat = ifnull(?2, chat)",
            params![account, chat],
        )?;
        Ok(())
    })
}

/// Until when a confirmation holds, for `http.fetch` and `process.run` too.
/// None when there is none, or no more.
pub fn holds_until(
    connection: &Connection,
    plugin: &str,
    cause: &str,
    at: i64,
) -> Result<Option<i64>> {
    let known =
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = 'plugin_confirmations')";
    if !connection.query_row(known, [], |row| row.get::<_, bool>(0))? {
        return Ok(None);
    }
    connection
        .prepare_cached(
            "SELECT until FROM plugin_confirmations
             WHERE plugin = ?1 AND cause = ?2 AND until > ?3",
        )?
        .query_row(params![plugin, cause, at], |row| row.get(0))
        .optional()
}

/// Whether these parts are what the user confirmed for this chat, and not
/// taken yet. The messages they take, for [`take`].
pub(super) fn check(
    connection: &Connection,
    plugin: &str,
    cause: &str,
    chat: &str,
    parts: &[Part],
    mut blob: impl FnMut(&str) -> Option<Blob>,
) -> std::result::Result<Vec<String>, Error> {
    let broken = |error| Error::from(crate::plugins::data::Error::from(error));
    let from: (String, String) = connection
        .query_row(
            "SELECT account, chat FROM plugin_confirmations WHERE plugin = ?1 AND cause = ?2",
            [plugin, cause],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(broken)?;
    let mut taken = BTreeSet::new();
    let mut messages = Vec::with_capacity(parts.len());
    for part in parts {
        let of = part.of.as_ref().ok_or_else(|| {
            let why = "each part of a confirmed send names the message it copies";
            Error::new(code::INVALID_PARAMS, why)
        })?;
        let seen: Option<([u8; 32], Option<String>)> = connection
            .prepare_cached(
                "SELECT print, name FROM plugin_credits WHERE plugin = ?1 AND cause = ?2
                 AND message = ?3 AND chat = ?4 AND ticket IS NULL",
            )
            .and_then(|mut credit| {
                credit
                    .query_row([plugin, cause, &of.id, chat], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()
            })
            .map_err(broken)?;
        let same_chat = of.account == from.0
            && (of.chat == from.1
                || store::moved(connection, &from.1).map_err(broken)?.as_ref() == Some(&of.chat));
        let seen = seen.filter(|_| same_chat && taken.insert(of.id.clone()));
        let Some((print, name)) = seen else {
            let why = "the user did not confirm this message for this chat, or it went already";
            return Err(Error::new(code::OUT_OF_SCOPE, why));
        };
        let file = match blob_of(&part.what) {
            Some(id) => Some(blob(id).ok_or_else(no_blob)?.hash),
            None => None,
        };
        let renamed = matches!((&part.what, &name),
            (PartContent::Document { name: new, .. }, Some(name)) if new != name);
        if renamed || print != *print_of_part(&part.what, file.as_deref()).bytes() {
            let why = "it is not what the user confirmed";
            return Err(Error::new(code::CHANGED, why));
        }
        messages.push(of.id.clone());
    }
    Ok(messages)
}

pub(super) fn no_blob() -> Error {
    Error::new(code::GONE, "there is no such blob")
}

/// Marks messages as gone to a chat, in the transaction of their ticket.
pub(super) fn take(
    connection: &Connection,
    plugin: &str,
    cause: &str,
    chat: &str,
    messages: &[String],
    ticket: &str,
) -> Result<()> {
    let mut take = connection.prepare_cached(
        "UPDATE plugin_credits SET ticket = ?5 WHERE plugin = ?1 AND cause = ?2
         AND message = ?3 AND chat = ?4 AND ticket IS NULL",
    )?;
    for message in messages {
        if take.execute([plugin, cause, message, chat, ticket])? != 1 {
            return Err(rusqlite::Error::StatementChangedRows(0));
        }
    }
    Ok(())
}

/// What the user sees of a message now. `file` is the SHA-256 the message gives
/// for its file. None for what has no copy.
pub fn seen(content: &Content, file: Option<&[u8]>) -> Option<Seen> {
    let name = match content {
        Content::Document { name, .. } => name.clone().filter(|name| !name.trim().is_empty()),
        _ => None,
    };
    let print = match content {
        Content::Text { text } => print_of("text", Some(text), file),
        Content::Image { caption, .. } => print_of("image", caption.as_deref(), file),
        Content::Video { caption, .. } => print_of("video", caption.as_deref(), file),
        Content::Audio { .. } => print_of("audio", None, file),
        Content::Document { caption, .. } => print_of("document", caption.as_deref(), file),
        Content::Location {
            latitude,
            longitude,
            name,
            address,
        } => print_of_place(*latitude, *longitude, name.as_deref(), address.as_deref()),
        _ => return None,
    };
    Some(Seen { print, name })
}

fn print_of_part(part: &PartContent, file: Option<&[u8]>) -> Fingerprint {
    match part {
        PartContent::Text { text } => print_of("text", Some(text), file),
        PartContent::Image { caption, .. } => print_of("image", caption.as_deref(), file),
        PartContent::Video { caption, .. } => print_of("video", caption.as_deref(), file),
        PartContent::Audio { .. } => print_of("audio", None, file),
        PartContent::Document { caption, .. } => print_of("document", caption.as_deref(), file),
        PartContent::Location {
            latitude,
            longitude,
            name,
            address,
        } => print_of_place(*latitude, *longitude, name.as_deref(), address.as_deref()),
    }
}

/// An empty caption is none.
fn print_of(kind: &str, text: Option<&str>, file: Option<&[u8]>) -> Fingerprint {
    Fingerprint::of(kind, text.filter(|text| !text.is_empty()), file)
}

/// A place has no text and no file: its own fields say where it is.
fn print_of_place(
    latitude: f64,
    longitude: f64,
    name: Option<&str>,
    address: Option<&str>,
) -> Fingerprint {
    let filled = |text: Option<&str>| text.filter(|text| !text.is_empty()).map(str::to_owned);
    let place = serde_json::json!([latitude, longitude, filled(name), filled(address)]);
    Fingerprint::of("location", Some(&place.to_string()), None)
}
