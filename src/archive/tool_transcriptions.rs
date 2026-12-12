//! External tools read the transcriptions Parlo already made of audio and
//! voice messages, so a forward carries them (`docs/EXTERNAL-TOOLS.md`,
//! "Audio transcriptions").
//!
//! The transcriptions belong to another fork feature, remote transcription
//! (`feat/remote-transcription`), which files each finished one in its own
//! `transcriptions` table of this archive (`chat`, `message`, `text`). This
//! branch builds without that feature, so it shares no type with it: it reads
//! the table by its columns, and a build without the table, or with one of
//! another shape, has no transcriptions to send, never an error.

use std::collections::HashMap;

use super::{Archive, Result, params};
use crate::model::Content;

/// The columns read from remote transcription's table.
const COLUMNS: [&str; 3] = ["chat", "message", "text"];

impl Archive {
    /// The finished transcriptions of those of `ids` that are audio or voice
    /// messages of `chat`, by message id. Blank ones are left out.
    pub fn audio_transcriptions(
        &self,
        chat: &str,
        ids: &[String],
    ) -> Result<HashMap<String, String>> {
        let mut found = HashMap::new();
        if ids.is_empty() || !self.has_transcriptions_table()? {
            return Ok(found);
        }
        let mut statement = self
            .connection
            .prepare_cached("SELECT text FROM transcriptions WHERE chat = ?1 AND message = ?2")?;
        for id in ids {
            if found.contains_key(id) {
                continue;
            }
            let mut rows = statement.query(params![chat, id])?;
            let Some(row) = rows.next()? else {
                continue;
            };
            // A text column holding something else is no transcription.
            let Ok(text) = row.get::<_, String>(0) else {
                continue;
            };
            if text.trim().is_empty() {
                continue;
            }
            // Only for a row found: a message no longer audio (deleted for
            // everyone, say) keeps no transcription to send.
            let audio = self
                .message(chat, id)?
                .is_some_and(|message| matches!(message.content, Content::Audio { .. }));
            if audio {
                found.insert(id.clone(), text);
            }
        }
        Ok(found)
    }

    /// Whether remote transcription's table is here with the columns read.
    fn has_transcriptions_table(&self) -> Result<bool> {
        let mut statement = self
            .connection
            .prepare("SELECT name FROM pragma_table_info('transcriptions')")?;
        let columns = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        Ok(COLUMNS
            .iter()
            .all(|column| columns.iter().any(|name| name == column)))
    }

    /// Files a transcription as remote transcription does, making its table
    /// as that feature makes it first, for tests elsewhere.
    #[cfg(test)]
    pub(crate) fn file_transcription_for_tests(&self, chat: &str, id: &str, text: &str) {
        self.connection
            .execute_batch(tests::TABLE)
            .expect("transcriptions table");
        self.connection
            .execute(
                "INSERT INTO transcriptions
                    (chat, message, text, provider_kind, model, source_sha256, created_at)
                 VALUES (?1, ?2, ?3, 'openai', 'whisper-1', 'x', 1)",
                params![chat, id, text],
            )
            .expect("transcription filed");
    }

    /// Takes remote transcription's table away, as a build without that
    /// feature has none, for tests elsewhere.
    #[cfg(test)]
    pub(crate) fn drop_transcriptions_for_tests(&self) {
        self.connection
            .execute_batch("DROP TABLE IF EXISTS transcriptions;")
            .expect("transcriptions dropped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::message;

    const CHAT: &str = "1@s.whatsapp.net";

    fn audio(id: &str, voice_note: bool) -> crate::model::Message {
        let mut audio = message(CHAT, id, 10, false);
        audio.content = Content::Audio {
            media: crate::model::Media {
                mime: "audio/ogg; codecs=opus".into(),
                size: 1,
                width: None,
                height: None,
                album: None,
                path: None,
                state: crate::model::MediaState::Idle,
            },
            seconds: Some(3),
            voice_note,
            waveform: Vec::new(),
        };
        audio
    }

    /// Remote transcription's table as that feature creates it
    /// (`feat/remote-transcription`, `src/archive.rs`).
    pub(super) const TABLE: &str = "CREATE TABLE IF NOT EXISTS transcriptions (
        chat TEXT NOT NULL,
        message TEXT NOT NULL,
        text TEXT NOT NULL,
        provider_kind TEXT NOT NULL,
        model TEXT NOT NULL,
        source_sha256 TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (chat, message)
    );";

    fn with_transcriptions(archive: &Archive) {
        archive.connection.execute_batch(TABLE).unwrap();
    }

    fn transcribe(archive: &Archive, chat: &str, id: &str, text: &str) {
        archive.file_transcription_for_tests(chat, id, text);
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    /// In `release`, where remote transcription makes its table, the table
    /// must still have the columns read here: a rename there would silently
    /// stop forwards from carrying transcriptions. Without that feature there
    /// is no table and nothing to check.
    #[test]
    fn remote_transcriptions_table_when_present_has_the_columns_read() {
        let archive = Archive::in_memory().unwrap();
        let present = archive
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'transcriptions'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            > 0;
        if present {
            assert!(archive.has_transcriptions_table().unwrap());
        }
    }

    #[test]
    fn a_build_without_remote_transcription_has_none() {
        let archive = Archive::in_memory().unwrap();
        archive.drop_transcriptions_for_tests();
        archive.ensure_chat(CHAT, "Ada").unwrap();
        archive.insert_message(&audio("v1", true), None).unwrap();
        assert!(
            archive
                .audio_transcriptions(CHAT, &ids(&["v1"]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_table_of_another_shape_is_not_read() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(CHAT, "Ada").unwrap();
        archive.insert_message(&audio("v1", true), None).unwrap();
        archive
            .connection
            .execute_batch(
                "DROP TABLE IF EXISTS transcriptions;
                 CREATE TABLE transcriptions (id TEXT, body TEXT);",
            )
            .unwrap();
        assert!(
            archive
                .audio_transcriptions(CHAT, &ids(&["v1"]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn only_finished_transcriptions_of_this_chats_audio_are_read() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(CHAT, "Ada").unwrap();
        archive.ensure_chat("2@s.whatsapp.net", "Bob").unwrap();
        with_transcriptions(&archive);
        archive.insert_message(&audio("voice", true), None).unwrap();
        archive.insert_message(&audio("song", false), None).unwrap();
        archive.insert_message(&audio("blank", true), None).unwrap();
        // Under way, or never asked for: nothing is filed for it either way,
        // which is all this branch can see (docs: "Audio transcriptions").
        archive
            .insert_message(&audio("pending", true), None)
            .unwrap();
        archive
            .insert_message(&message(CHAT, "words", 11, false), None)
            .unwrap();
        transcribe(&archive, CHAT, "voice", "olá, tudo bem?");
        transcribe(&archive, CHAT, "song", "la la la");
        transcribe(&archive, CHAT, "blank", "  \n");
        // A row for a message that is no audio is not one.
        transcribe(&archive, CHAT, "words", "stray");
        // The same id in another chat is another message.
        transcribe(&archive, "2@s.whatsapp.net", "pending", "elsewhere");
        let found = archive
            .audio_transcriptions(
                CHAT,
                &ids(&["voice", "song", "blank", "pending", "words", "missing"]),
            )
            .unwrap();
        assert_eq!(
            found,
            HashMap::from([
                ("voice".to_owned(), "olá, tudo bem?".to_owned()),
                ("song".to_owned(), "la la la".to_owned()),
            ])
        );
        assert!(archive.audio_transcriptions(CHAT, &[]).unwrap().is_empty());
    }
}
