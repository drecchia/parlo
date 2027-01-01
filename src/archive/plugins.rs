//! Parlo (fork): what `plugins::data` needs of the archive: its connection,
//! readers beside it, the app's own database, and what a message says.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use whatsapp_rust::prelude::{MessageExt, wa};
use whatsapp_rust::waproto::protobuf::Message as _;

use super::{Archive, Result, encryption};
use crate::plugins::data::trees::Fingerprint;

/// The parts of an archived content that the sender wrote, in whatever kind,
/// also one this build does not know.
#[derive(Deserialize)]
struct Said {
    kind: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    caption: Option<String>,
}

/// Where a message stands among all of them: its time, its place in the history
/// and its row.
pub(crate) type At = (i64, i64, i64);

/// What a plugin looks for among the messages.
pub(crate) struct Sought<'a> {
    /// Only these, by their canonical ids.
    pub chats: &'a [String],
    /// Found as the window's search finds them; all of them when empty.
    pub words: &'a str,
    /// Unix seconds, with the first and without the second.
    pub since: Option<i64>,
    pub until: Option<i64>,
    /// Only those that come after this one, newest first.
    pub before: Option<At>,
}

impl Archive {
    /// The newest messages that are sought and `wanted`, `most` of them, newest
    /// first.
    pub(crate) fn plugin_search(
        &self,
        sought: &Sought<'_>,
        most: usize,
        wanted: &mut dyn FnMut(&crate::model::Message) -> bool,
    ) -> Result<Vec<(At, crate::model::Message)>> {
        const LAST: i64 = i64::MAX;
        let text = super::SEARCHED_TEXT;
        // The index gives those of one chat in order. For the others only the
        // places are sorted, and each message is read once it is its turn.
        let (of_chat, chats) = match sought.chats {
            [chat] => ("chat = ?1", chat.clone()),
            chats => (
                "chat IN (SELECT value FROM json_each(?1))",
                serde_json::json!(chats).to_string(),
            ),
        };
        let mut places = self.connection.prepare(&format!(
            "SELECT timestamp, COALESCE(history_order, {LAST}), rowid FROM messages
             WHERE {of_chat} AND timestamp >= ?2 AND timestamp < ?3
             AND (timestamp, COALESCE(history_order, {LAST}), rowid) < (?5, ?6, ?7)
             AND json_valid(content)
             AND json_extract(content, '$.kind') != 'disappearing_timer'
             AND (?4 IS NULL OR holds_words({text}, ?4))
             ORDER BY timestamp DESC, COALESCE(history_order, {LAST}) DESC, rowid DESC"
        ))?;
        let mut row = self.connection.prepare(&format!(
            "SELECT {} FROM messages WHERE rowid = ?1",
            super::SEARCH_COLUMNS
        ))?;
        let (at, order, id) = sought.before.unwrap_or((LAST, LAST, LAST));
        let mut places = places.query(params![
            chats,
            sought.since.unwrap_or(i64::MIN),
            sought.until.unwrap_or(LAST),
            super::search_words(sought.words),
            at,
            order,
            id,
        ])?;
        let mut found = Vec::new();
        while found.len() < most
            && let Some(place) = places.next()?
        {
            let at: At = (place.get(0)?, place.get(1)?, place.get(2)?);
            let message = row.query_row([at.2], super::searched_message)?;
            if wanted(&message) {
                found.push((at, message));
            }
        }
        Ok(found)
    }

    /// Where a message is in the order of [`Self::plugin_search`].
    pub(crate) fn plugin_place(&self, chat: &str, id: &str) -> Result<Option<At>> {
        self.connection
            .prepare_cached(
                "SELECT timestamp, COALESCE(history_order, ?3), rowid FROM messages
                 WHERE chat = ?1 AND id = ?2",
            )?
            .query_row(params![chat, id, i64::MAX], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()
    }

    /// The connection an account's plugin data is written on.
    pub(crate) fn plugin_data(&self) -> &Connection {
        &self.connection
    }

    /// Whether the original message can be viewed once, also ours, which is
    /// filed as a photo or a video.
    pub(crate) fn plugin_view_once(&self, chat: &str, id: &str) -> Result<bool> {
        let raw = self.raw(chat, id)?;
        let Some(message) = raw.and_then(|raw| wa::Message::decode_from_slice(&raw).ok()) else {
            return Ok(false);
        };
        let base = message.get_base_message();
        let image = base.image_message.as_option();
        let video = base.video_message.as_option();
        let audio = base.audio_message.as_option();
        Ok(message.is_view_once()
            || image.is_some_and(|image| image.view_once == Some(true))
            || video.is_some_and(|video| video.view_once == Some(true))
            || audio.is_some_and(|audio| audio.view_once == Some(true)))
    }

    /// The SHA-256 the original message gives for its file.
    pub(crate) fn plugin_file_hash(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.raw(chat, id)?.as_deref().and_then(file_hash))
    }

    /// The print a stored tree is bound to: the kind, the text or caption and
    /// the SHA-256 of the file. `None` when there is no such message or its
    /// content cannot be read.
    pub(crate) fn plugin_print(&self, chat: &str, id: &str) -> Result<Option<Fingerprint>> {
        let row: Option<(String, Option<Vec<u8>>)> = self
            .connection
            .prepare_cached("SELECT content, raw FROM messages WHERE chat = ?1 AND id = ?2")?
            .query_row(params![chat, id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((content, raw)) = row else {
            return Ok(None);
        };
        let Ok(said) = serde_json::from_str::<Said>(&content) else {
            return Ok(None);
        };
        let file = raw.as_deref().and_then(file_hash);
        let text = said.text.or(said.caption);
        Ok(Some(Fingerprint::of(
            &said.kind,
            text.as_deref(),
            file.as_deref(),
        )))
    }
}

/// The SHA-256 a message gives for its file, which a new download address
/// does not change.
fn file_hash(raw: &[u8]) -> Option<Vec<u8>> {
    let message = wa::Message::decode_from_slice(raw).ok()?;
    let base = message.get_base_message();
    if let Some(image) = base.image_message.as_option() {
        return image.file_sha256.as_deref().map(<[u8]>::to_vec);
    }
    if let Some(video) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        return video.file_sha256.as_deref().map(<[u8]>::to_vec);
    }
    if let Some(audio) = base.audio_message.as_option() {
        return audio.file_sha256.as_deref().map(<[u8]>::to_vec);
    }
    if let Some(document) = base.document_message.as_option() {
        return document.file_sha256.as_deref().map(<[u8]>::to_vec);
    }
    let sticker = base.sticker_message.as_option()?;
    sticker.file_sha256.as_deref().map(<[u8]>::to_vec)
}

/// A read-only connection to an account's plugin data, beside the worker's.
/// Opened once the worker has opened the archive, closed before the account is
/// unlinked or removed.
pub(crate) fn plugin_reader(archive: &Path) -> anyhow::Result<Connection> {
    anyhow::ensure!(archive.is_file(), "The archive is unavailable");
    let key = encryption::key_for(archive)?;
    encryption::read_only(archive, &key)
}

/// An archive of made-up chats, for `parlo plugin test`. It has no key, so it
/// never asks the OS keyring for one.
pub(crate) fn plugin_fixture(path: &Path) -> Result<Archive> {
    Archive::prepare(Connection::open(path)?)
}

/// The app's own plugin database, created if it is missing. It needs a folder
/// no archive is in: the folder names its key in the OS keyring.
pub(crate) fn plugin_app_data(path: &Path) -> anyhow::Result<Connection> {
    let key = encryption::key_for(path)?;
    let connection = encryption::open(path, &key)?;
    connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::super::tests::message;
    use super::*;
    use crate::model::Content;
    use whatsapp_rust::prelude::MessageField;

    #[test]
    fn a_print_follows_what_was_said_and_not_the_download() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        let raw = |hash: u8, address: &str| {
            let mut audio = wa::message::AudioMessage::default();
            audio.file_sha256 = Some(vec![hash; 32]);
            audio.direct_path = Some(address.to_owned());
            let mut message = wa::Message::default();
            message.audio_message = MessageField::some(audio);
            message.encode_to_vec()
        };
        let print = || archive.plugin_print(chat, "m").unwrap();
        assert_eq!(print(), None);
        let row = message(chat, "m", 10, false);
        archive.insert_message(&row, Some(&raw(1, "/a"))).unwrap();
        let first = print();
        assert!(first.is_some());
        archive.insert_message(&row, Some(&raw(1, "/b"))).unwrap();
        assert_eq!(print(), first);
        archive.insert_message(&row, Some(&raw(2, "/b"))).unwrap();
        let other_file = print();
        assert_ne!(other_file, first);
        archive
            .set_content(chat, "m", &Content::text("edited"), true)
            .unwrap();
        assert_ne!(print(), other_file);
    }
}
