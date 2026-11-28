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
//!
//! Remote transcription is also a plugin (`parlo.remote-transcription`), which
//! files each finished one as a record in `plugin_records` of this archive.
//! Those are read first, the same way, and only as far as the user lets the
//! plugin see ([`PluginGrant`]).

use std::collections::HashMap;
use std::path::Path;

use rusqlite::OptionalExtension;
use serde_json::Value;

use super::{Archive, Result, params};
use crate::model::Content;

/// The columns read from remote transcription's table.
const COLUMNS: [&str; 3] = ["chat", "message", "text"];

/// The plugin, the key of its transcripts, and the columns read from the
/// plugins' table.
const PLUGIN: &str = "parlo.remote-transcription";
const RECORD: &str = "transcript";
const RECORD_COLUMNS: [&str; 5] = ["plugin", "key", "chat", "message", "value"];

/// What the user lets the transcription plugin see in one account, as the
/// plugins' list (`installed.json`) says. Read by its keys alone: a list that
/// is missing, or that says something else, allows nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginGrant {
    account: String,
    /// `None` without the plugin, or once the user removed it.
    grant: Option<Value>,
}

impl PluginGrant {
    /// Of the account whose folder is `<state>/accounts/<account>`.
    pub fn read(account_folder: &Path, account: &str) -> Self {
        let list = account_folder
            .parent()
            .and_then(Path::parent)
            .and_then(|state| std::fs::read(state.join("plugins/installed.json")).ok())
            .and_then(|list| serde_json::from_slice::<Value>(&list).ok());
        let grant = list.as_ref().and_then(|list| {
            let plugins = list["plugins"].as_array()?;
            let plugin = plugins.iter().find(|plugin| plugin["id"] == PLUGIN)?;
            plugin["removing"]
                .is_null()
                .then(|| plugin["grant"].clone())
        });
        Self {
            account: account.to_owned(),
            grant,
        }
    }

    fn covers(&self, chat: &str, locked: bool) -> bool {
        let Some(grant) = &self.grant else {
            return false;
        };
        let holds = |list: &Value, id: &str| {
            let list = list.as_array();
            list.is_some_and(|list| list.iter().any(|known| known == id))
        };
        let scope = &grant["scope"];
        let in_scope = scope == "every-account"
            || holds(&scope["accounts"], &self.account)
            || holds(&scope["chats"][self.account.as_str()], chat);
        in_scope && (!locked || grant["locked-chats"] == true)
    }
}

impl Archive {
    /// The finished transcriptions of those of `ids` that are audio or voice
    /// messages of `chat`, by message id. Blank ones are left out. The
    /// plugin's come before those of the feature it takes the place of.
    pub fn audio_transcriptions(
        &self,
        chat: &str,
        ids: &[String],
        plugin: &PluginGrant,
    ) -> Result<HashMap<String, String>> {
        let mut found = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        if self.has_columns("plugin_records", &RECORD_COLUMNS)?
            && plugin.covers(chat, self.is_locked(chat)?)
        {
            let query = format!(
                "SELECT value FROM plugin_records
                 WHERE plugin = '{PLUGIN}' AND key = '{RECORD}' AND chat = ?1 AND message = ?2"
            );
            self.read_transcriptions(&query, chat, ids, &mut found, |value| {
                let value: Value = serde_json::from_str(&value).ok()?;
                value["text"].as_str().map(str::to_owned)
            })?;
        }
        if self.has_columns("transcriptions", &COLUMNS)? {
            let query = "SELECT text FROM transcriptions WHERE chat = ?1 AND message = ?2";
            self.read_transcriptions(query, chat, ids, &mut found, Some)?;
        }
        Ok(found)
    }

    /// One the archive does not know counts as locked.
    fn is_locked(&self, chat: &str) -> Result<bool> {
        let locked = self
            .connection
            .query_row("SELECT locked FROM chats WHERE id = ?1", [chat], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(locked.unwrap_or(true))
    }

    /// Adds those of `ids` that `query` has and `found` lacks.
    fn read_transcriptions(
        &self,
        query: &str,
        chat: &str,
        ids: &[String],
        found: &mut HashMap<String, String>,
        text: impl Fn(String) -> Option<String>,
    ) -> Result<()> {
        let mut statement = self.connection.prepare_cached(query)?;
        for id in ids {
            if found.contains_key(id) {
                continue;
            }
            let mut rows = statement.query(params![chat, id])?;
            let Some(row) = rows.next()? else {
                continue;
            };
            // A column holding something else is no transcription.
            let Some(text) = row.get::<_, String>(0).ok().and_then(&text) else {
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
        Ok(())
    }

    /// Whether a table of another feature is here with the columns read.
    fn has_columns(&self, table: &str, wanted: &[&str]) -> Result<bool> {
        let mut statement = self
            .connection
            .prepare("SELECT name FROM pragma_table_info(?1)")?;
        let columns = statement
            .query_map([table], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        Ok(wanted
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

    fn none() -> PluginGrant {
        PluginGrant::default()
    }

    /// What the list of plugins says, read as the worker does.
    fn listed(list: &Value) -> PluginGrant {
        let state = tempfile::tempdir().unwrap();
        std::fs::create_dir(state.path().join("plugins")).unwrap();
        let path = state.path().join("plugins/installed.json");
        std::fs::write(path, list.to_string()).unwrap();
        PluginGrant::read(&state.path().join("accounts/1"), "1")
    }

    fn installed(scope: Value, locked_chats: bool) -> PluginGrant {
        listed(&serde_json::json!({"format": 1, "plugins": [
            {"id": "parlo.other", "grant": {"scope": "every-account"}},
            {"id": PLUGIN, "grant": {"scope": scope, "locked-chats": locked_chats}},
        ]}))
    }

    /// The plugins' table, as far as it is read here.
    fn record(archive: &Archive, id: &str, value: &str) {
        archive
            .connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS plugin_records (seq INTEGER PRIMARY KEY,
                    plugin TEXT NOT NULL, key TEXT NOT NULL, chat TEXT NOT NULL,
                    message TEXT NOT NULL, ticket TEXT NOT NULL DEFAULT '',
                    call TEXT NOT NULL DEFAULT '', value TEXT NOT NULL,
                    UNIQUE (plugin, key, chat, message, ticket, call));",
            )
            .unwrap();
        archive
            .connection
            .execute(
                "INSERT INTO plugin_records (plugin, key, chat, message, value)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![PLUGIN, RECORD, CHAT, id, value],
            )
            .unwrap();
    }

    fn voices(names: &[&str]) -> Archive {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(CHAT, "Ada").unwrap();
        for id in names {
            archive.insert_message(&audio(id, true), None).unwrap();
        }
        archive
    }

    #[test]
    fn the_plugins_transcripts_come_first_and_the_old_ones_fill_in() {
        let archive = voices(&["both", "new", "old", "blank", "odd"]);
        for id in ["both", "old", "blank", "odd"] {
            transcribe(&archive, CHAT, id, "old text");
        }
        record(&archive, "both", r#"{"text": "new text", "model": "m"}"#);
        record(&archive, "new", r#"{"text": "only here"}"#);
        record(&archive, "blank", r#"{"text": " "}"#);
        record(&archive, "odd", "not json");
        let all = ids(&["both", "new", "old", "blank", "odd"]);
        let every = installed("every-account".into(), false);
        let found = archive.audio_transcriptions(CHAT, &all, &every).unwrap();
        let text = |id: &str| found.get(id).map(String::as_str);
        assert_eq!(text("both"), Some("new text"));
        assert_eq!(text("new"), Some("only here"));
        for id in ["old", "blank", "odd"] {
            assert_eq!(text(id), Some("old text"), "{id}");
        }
    }

    #[test]
    fn the_plugins_transcripts_go_only_from_where_the_user_lets_it_see() {
        use serde_json::json;
        let archive = voices(&["v"]);
        archive.drop_transcriptions_for_tests();
        record(&archive, "v", r#"{"text": "olá"}"#);
        let sent = |grant: &PluginGrant| {
            let found = archive.audio_transcriptions(CHAT, &ids(&["v"]), grant);
            !found.unwrap().is_empty()
        };
        for (scope, goes) in [
            (json!("every-account"), true),
            (json!({"accounts": ["1", "2"]}), true),
            (json!({"accounts": ["2"]}), false),
            (json!({"chats": {"1": [CHAT]}}), true),
            (
                json!({"chats": {"1": ["3@s.whatsapp.net"], "2": [CHAT]}}),
                false,
            ),
            (json!(null), false),
        ] {
            assert_eq!(sent(&installed(scope.clone(), false)), goes, "{scope}");
        }
        // Removed, with what it keeps or without, or a list that says nothing.
        let removing = json!({"plugins": [{"id": PLUGIN, "removing": {"data": false},
            "grant": {"scope": "every-account"}}]});
        assert!(!sent(&listed(&removing)));
        for list in [json!({"plugins": [], "kept": [{"id": PLUGIN}]}), json!([])] {
            assert!(!sent(&listed(&list)));
        }
        assert!(!sent(&none()), "without a list");

        archive.set_locked(CHAT, true).unwrap();
        assert!(!sent(&installed("every-account".into(), false)));
        assert!(sent(&installed("every-account".into(), true)));
    }

    #[test]
    fn a_plugins_table_of_another_shape_is_not_read() {
        let archive = voices(&["v"]);
        transcribe(&archive, CHAT, "v", "old text");
        archive
            .connection
            .execute_batch(
                "DROP TABLE IF EXISTS plugin_records; CREATE TABLE plugin_records (id TEXT);",
            )
            .unwrap();
        let every = installed("every-account".into(), true);
        let found = archive.audio_transcriptions(CHAT, &ids(&["v"]), &every);
        assert_eq!(found.unwrap()["v"], "old text");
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
            assert!(archive.has_columns("transcriptions", &COLUMNS).unwrap());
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
                .audio_transcriptions(CHAT, &ids(&["v1"]), &none())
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
                .audio_transcriptions(CHAT, &ids(&["v1"]), &none())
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
                &none(),
            )
            .unwrap();
        assert_eq!(
            found,
            HashMap::from([
                ("voice".to_owned(), "olá, tudo bem?".to_owned()),
                ("song".to_owned(), "la la la".to_owned()),
            ])
        );
        assert!(
            archive
                .audio_transcriptions(CHAT, &[], &none())
                .unwrap()
                .is_empty()
        );
    }
}
