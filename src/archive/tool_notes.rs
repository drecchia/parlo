//! External tools asked by mention (`crate::tool_mentions`): the local notes
//! of each chat (queries, answers, warnings, and the mark on a message a tool
//! sent by itself), the tools each chat's people may ask, and the Orca bot
//! chat that takes each chat's messages for each bot
//! (`crate::external_tools::OrcaThread`).
//!
//! Both live only here, in the encrypted archive of the account they belong
//! to, and never reach WhatsApp or another device. A note is stored as JSON,
//! so a later kind of note needs no migration; a row this build cannot read
//! is skipped, not an error.

use super::{Archive, Result, params};
use crate::tool_mentions::Note;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tool_notes (
    id TEXT PRIMARY KEY,
    chat TEXT NOT NULL,
    at INTEGER NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS tool_notes_chat ON tool_notes(chat, at);
CREATE TABLE IF NOT EXISTS tool_mention_chats (
    chat TEXT PRIMARY KEY,
    since INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS tool_mention_tools (
    chat TEXT NOT NULL,
    tool TEXT NOT NULL,
    since INTEGER NOT NULL,
    PRIMARY KEY (chat, tool)
);
CREATE TABLE IF NOT EXISTS tool_orca_chats (
    chat TEXT NOT NULL,
    bot TEXT NOT NULL,
    orca_chat TEXT NOT NULL,
    PRIMARY KEY (chat, bot)
);
";

impl Archive {
    /// Every note of the account, oldest first.
    pub fn tool_notes(&self) -> Result<Vec<Note>> {
        let mut statement = self
            .connection
            .prepare("SELECT body FROM tool_notes ORDER BY at, id")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut notes = Vec::new();
        for body in rows {
            if let Ok(note) = serde_json::from_str::<Note>(&body?) {
                notes.push(note);
            }
        }
        Ok(notes)
    }

    /// Stores a note, or replaces the one with its id.
    pub fn put_tool_note(&self, note: &Note) -> Result<()> {
        let body = serde_json::to_string(note)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        self.connection.execute(
            "INSERT INTO tool_notes (id, chat, at, body) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                chat = excluded.chat, at = excluded.at, body = excluded.body",
            params![note.id, note.chat, note.at, body],
        )?;
        Ok(())
    }

    pub fn delete_tool_note(&self, chat: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM tool_notes WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )?;
        Ok(())
    }

    /// Forgets every note and allowed tool, as unlinking forgets the rest.
    pub fn clear_tool_notes(&self) -> Result<()> {
        self.connection.execute_batch(
            "DELETE FROM tool_notes; DELETE FROM tool_mention_chats;
             DELETE FROM tool_mention_tools; DELETE FROM tool_orca_chats;",
        )
    }

    /// The Orca chat of `bot` that took this chat's messages before.
    pub fn tool_orca_chat(&self, chat: &str, bot: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        self.connection
            .query_row(
                "SELECT orca_chat FROM tool_orca_chats WHERE chat = ?1 AND bot = ?2",
                params![chat, bot],
                |row| row.get(0),
            )
            .optional()
    }

    /// Remembers the Orca chat of `bot` for this chat, or forgets it.
    pub fn set_tool_orca_chat(&self, chat: &str, bot: &str, orca_chat: Option<&str>) -> Result<()> {
        match orca_chat {
            Some(orca_chat) => self.connection.execute(
                "INSERT INTO tool_orca_chats (chat, bot, orca_chat) VALUES (?1, ?2, ?3)
                 ON CONFLICT(chat, bot) DO UPDATE SET orca_chat = excluded.orca_chat",
                params![chat, bot, orca_chat],
            )?,
            None => self.connection.execute(
                "DELETE FROM tool_orca_chats WHERE chat = ?1 AND bot = ?2",
                params![chat, bot],
            )?,
        };
        Ok(())
    }

    /// The chats allowed by the switch that came before tools were allowed
    /// one by one, with when; [`Archive::migrate_tool_mention_chats`] turns
    /// them into allowed tools.
    pub fn tool_mention_chats(&self) -> Result<Vec<(String, i64)>> {
        let mut statement = self
            .connection
            .prepare("SELECT chat, since FROM tool_mention_chats ORDER BY since, chat")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    /// Each chat's allowed tools (by `crate::tool_mentions::tool_key`), with
    /// when each was allowed.
    pub fn tool_mention_tools(&self) -> Result<Vec<(String, String, i64)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, tool, since FROM tool_mention_tools ORDER BY since, chat, tool",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Allows a chat's mentions of `tool` from `since`, or stops allowing
    /// them.
    pub fn set_tool_mention_tool(&self, chat: &str, tool: &str, since: Option<i64>) -> Result<()> {
        match since {
            Some(since) => self.connection.execute(
                "INSERT INTO tool_mention_tools (chat, tool, since) VALUES (?1, ?2, ?3)
                 ON CONFLICT(chat, tool) DO UPDATE SET since = excluded.since",
                params![chat, tool, since],
            )?,
            None => self.connection.execute(
                "DELETE FROM tool_mention_tools WHERE chat = ?1 AND tool = ?2",
                params![chat, tool],
            )?,
        };
        Ok(())
    }

    /// Stops allowing a chat's mentions of every tool.
    pub fn clear_tool_mention_chat(&self, chat: &str) -> Result<()> {
        let batch = super::Batch::begin(&self.connection)?;
        self.connection.execute(
            "DELETE FROM tool_mention_tools WHERE chat = ?1",
            params![chat],
        )?;
        self.connection.execute(
            "DELETE FROM tool_mention_chats WHERE chat = ?1",
            params![chat],
        )?;
        batch.commit()
    }

    /// Forgets `tool` in every chat, once Settings no longer has it.
    pub fn forget_tool_mention_tool(&self, tool: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM tool_mention_tools WHERE tool = ?1",
            params![tool],
        )?;
        Ok(())
    }

    /// Every chat allowed by the earlier switch is allowed each of `tools`
    /// from the same moment, and the switch's rows go, in one step. A tool
    /// a chat already allows keeps its own moment.
    pub fn migrate_tool_mention_chats(&self, tools: &[String]) -> Result<()> {
        let batch = super::Batch::begin(&self.connection)?;
        for tool in tools {
            self.connection.execute(
                "INSERT OR IGNORE INTO tool_mention_tools (chat, tool, since)
                 SELECT chat, ?1, since FROM tool_mention_chats",
                params![tool],
            )?;
        }
        self.connection
            .execute("DELETE FROM tool_mention_chats", [])?;
        batch.commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_mentions::{NoteKind, QueryState};

    #[test]
    fn a_chats_orca_chat_is_kept_per_bot() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        assert_eq!(archive.tool_orca_chat(chat, "Helper").unwrap(), None);
        archive
            .set_tool_orca_chat(chat, "Helper", Some("a"))
            .unwrap();
        archive
            .set_tool_orca_chat(chat, "Other", Some("b"))
            .unwrap();
        archive
            .set_tool_orca_chat(chat, "Helper", Some("c"))
            .unwrap();
        assert_eq!(
            archive.tool_orca_chat(chat, "Helper").unwrap().as_deref(),
            Some("c")
        );
        assert_eq!(
            archive.tool_orca_chat(chat, "Other").unwrap().as_deref(),
            Some("b")
        );
        assert_eq!(
            archive
                .tool_orca_chat("2@s.whatsapp.net", "Helper")
                .unwrap(),
            None
        );
        archive.set_tool_orca_chat(chat, "Other", None).unwrap();
        assert_eq!(archive.tool_orca_chat(chat, "Other").unwrap(), None);
        archive.clear_tool_notes().unwrap();
        assert_eq!(archive.tool_orca_chat(chat, "Helper").unwrap(), None);
    }

    #[test]
    fn notes_and_allowed_chats_survive_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fixture.db");
        let key = [23; 32];
        let mut query = Note::new(
            "1@s.whatsapp.net",
            "Bot",
            NoteKind::Query {
                text: "@Bot oi".into(),
                state: QueryState::Waiting,
            },
        );
        query.at = 10;
        let mut answer = Note::new(
            "1@s.whatsapp.net",
            "Bot",
            NoteKind::Answer {
                text: "olá".into(),
                query: query.id.clone(),
            },
        );
        answer.at = 11;
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat("1@s.whatsapp.net", "A").unwrap();
            archive.put_tool_note(&answer).unwrap();
            archive.put_tool_note(&query).unwrap();
            query.kind = NoteKind::Query {
                text: "@Bot oi".into(),
                state: QueryState::Answered,
            };
            archive.put_tool_note(&query).unwrap();
            archive
                .set_tool_mention_tool("1@s.whatsapp.net", "bot", Some(5))
                .unwrap();
            archive
                .set_tool_mention_tool("2@s.whatsapp.net", "bot", Some(6))
                .unwrap();
            archive
                .set_tool_mention_tool("2@s.whatsapp.net", "bot", None)
                .unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert_eq!(archive.tool_notes().unwrap(), [query.clone(), answer]);
        assert_eq!(
            archive.tool_mention_tools().unwrap(),
            [("1@s.whatsapp.net".to_owned(), "bot".to_owned(), 5)]
        );
        archive
            .delete_tool_note("1@s.whatsapp.net", &query.id)
            .unwrap();
        assert_eq!(archive.tool_notes().unwrap().len(), 1);
        // Clearing the chat drops its notes too.
        archive.clear_chat("1@s.whatsapp.net").unwrap();
        assert!(archive.tool_notes().unwrap().is_empty());
        // Unlinking forgets the allowed tools too.
        archive.clear_tool_notes().unwrap();
        assert!(archive.tool_mention_tools().unwrap().is_empty());
    }

    /// Inserts a chat allowed by the switch that came before tools were
    /// allowed one by one.
    fn legacy(archive: &Archive, chat: &str, since: i64) {
        archive
            .connection
            .execute(
                "INSERT INTO tool_mention_chats (chat, since) VALUES (?1, ?2)",
                params![chat, since],
            )
            .unwrap();
    }

    #[test]
    fn a_chat_allowed_before_allows_every_tool_after_the_migration() {
        let archive = Archive::in_memory().unwrap();
        legacy(&archive, "a", 5);
        legacy(&archive, "b", 6);
        // Already allowed one by one: keeps its own moment.
        archive.set_tool_mention_tool("a", "bot", Some(9)).unwrap();
        archive
            .migrate_tool_mention_chats(&["bot".into(), "research".into()])
            .unwrap();
        assert!(archive.tool_mention_chats().unwrap().is_empty());
        let mut allowed = archive.tool_mention_tools().unwrap();
        allowed.sort();
        assert_eq!(
            allowed,
            [
                ("a".to_owned(), "bot".to_owned(), 9),
                ("a".to_owned(), "research".to_owned(), 5),
                ("b".to_owned(), "bot".to_owned(), 6),
                ("b".to_owned(), "research".to_owned(), 6),
            ]
        );
        // Done twice, or with no tools at all, it changes nothing more.
        archive.migrate_tool_mention_chats(&["bot".into()]).unwrap();
        assert_eq!(archive.tool_mention_tools().unwrap().len(), 4);
        legacy(&archive, "c", 1);
        archive.migrate_tool_mention_chats(&[]).unwrap();
        assert!(archive.tool_mention_chats().unwrap().is_empty());
        assert_eq!(archive.tool_mention_tools().unwrap().len(), 4);
    }

    #[test]
    fn a_removed_tool_and_a_cleared_chat_are_forgotten() {
        let archive = Archive::in_memory().unwrap();
        for (chat, tool) in [("a", "bot"), ("a", "other"), ("b", "bot")] {
            archive.set_tool_mention_tool(chat, tool, Some(1)).unwrap();
        }
        archive.forget_tool_mention_tool("bot").unwrap();
        assert_eq!(
            archive.tool_mention_tools().unwrap(),
            [("a".to_owned(), "other".to_owned(), 1)]
        );
        legacy(&archive, "a", 1);
        archive.clear_tool_mention_chat("a").unwrap();
        assert!(archive.tool_mention_tools().unwrap().is_empty());
        assert!(archive.tool_mention_chats().unwrap().is_empty());
    }

    #[test]
    fn a_row_this_build_cannot_read_is_skipped() {
        let archive = Archive::in_memory().unwrap();
        archive
            .connection
            .execute(
                "INSERT INTO tool_notes (id, chat, at, body) VALUES ('x', 'c', 1, '{\"kind\":\"later\"}')",
                [],
            )
            .unwrap();
        let note = Note::new("c", "Bot", NoteKind::AutoLimited { sender: "B".into() });
        archive.put_tool_note(&note).unwrap();
        assert_eq!(archive.tool_notes().unwrap(), [note]);
    }
}
