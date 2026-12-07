//! Parlo (fork): the texts the tone guard holds ([`crate::tone_guard`]):
//! checking, or blocked. They are message text, so they live in the
//! encrypted archive, and go with their chat: a trigger drops them when the
//! chat's row is deleted (a deleted chat, unlinking). A link preview is never
//! kept: a text sent after a restart goes without one.
//!
//! Each chat's own scenario (#107) is kept here too, with the classifier's
//! questions compiled from it (as JSON), and goes with its chat the same
//! way.

use rusqlite::Connection;

use super::{Archive, Result, params};
use crate::model::{ChatId, ReplyTarget};
use crate::tone_guard::{ChatScenario, Compiled, Held, Status};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS parlo_tone_guard (
    id TEXT PRIMARY KEY,
    chat TEXT NOT NULL,
    text TEXT NOT NULL,
    quote_id TEXT,
    quote_chat TEXT,
    mentions TEXT NOT NULL,
    editing TEXT,
    blocked INTEGER NOT NULL,
    reason TEXT,
    created_at INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS parlo_tone_guard_chat_gone AFTER DELETE ON chats BEGIN
    DELETE FROM parlo_tone_guard WHERE chat = OLD.id;
END;
CREATE TABLE IF NOT EXISTS parlo_tone_guard_scenarios (
    chat TEXT PRIMARY KEY,
    scenario TEXT NOT NULL,
    compiled TEXT
);
CREATE TRIGGER IF NOT EXISTS parlo_tone_guard_scenario_chat_gone AFTER DELETE ON chats BEGIN
    DELETE FROM parlo_tone_guard_scenarios WHERE chat = OLD.id;
END;
";

/// Creates the tables, and adds the columns later versions added to an
/// archive made before them.
pub fn prepare(connection: &Connection) -> Result<()> {
    connection.execute_batch(SCHEMA)?;
    let columns: Vec<String> = connection
        .prepare("PRAGMA table_info(parlo_tone_guard)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<_>>()?;
    // The chat's own scenario a text was checked against; NULL, the global.
    if !columns.iter().any(|column| column == "scenario") {
        connection.execute_batch("ALTER TABLE parlo_tone_guard ADD COLUMN scenario TEXT")?;
    }
    Ok(())
}

impl Archive {
    /// Keeps a held text, replacing one with its id.
    pub fn hold_tone_guard(&self, held: &Held) -> Result<()> {
        let (blocked, reason) = match &held.status {
            Status::Checking | Status::Approved => (false, None),
            Status::Blocked(reason) => (true, reason.as_deref()),
        };
        let mentions = serde_json::to_string(&held.mentions).unwrap_or_else(|_| "[]".into());
        self.connection.execute(
            "INSERT INTO parlo_tone_guard
                 (id, chat, text, quote_id, quote_chat, mentions, editing, blocked, reason, created_at,
                  scenario)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET blocked = excluded.blocked, reason = excluded.reason,
                 scenario = excluded.scenario",
            params![
                held.id,
                held.chat,
                held.text,
                held.quoting.as_ref().map(|quote| quote.id.as_str()),
                held.quoting.as_ref().and_then(|quote| quote.chat.as_deref()),
                mentions,
                held.editing,
                blocked,
                reason,
                held.at,
                held.scenario,
            ],
        )?;
        Ok(())
    }

    /// Marks a held text blocked, with the classifier's reason.
    pub fn block_tone_guard(&self, id: &str, reason: Option<&str>) -> Result<()> {
        self.connection.execute(
            "UPDATE parlo_tone_guard SET blocked = 1, reason = ?2 WHERE id = ?1",
            params![id, reason],
        )?;
        Ok(())
    }

    /// Drops a held text.
    pub fn forget_tone_guard(&self, id: &str) -> Result<()> {
        self.connection
            .execute("DELETE FROM parlo_tone_guard WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Drops a chat's held texts, or every one with `None`.
    pub fn forget_tone_guard_chat(&self, chat: Option<&str>) -> Result<()> {
        match chat {
            Some(chat) => self.connection.execute(
                "DELETE FROM parlo_tone_guard WHERE chat = ?1",
                params![chat],
            )?,
            None => self
                .connection
                .execute("DELETE FROM parlo_tone_guard", [])?,
        };
        Ok(())
    }

    /// Every held text of the account, oldest first.
    pub fn tone_guard_held(&self) -> Result<Vec<Held>> {
        let mut statement = self.connection.prepare(
            "SELECT id, chat, text, quote_id, quote_chat, mentions, editing, blocked, reason,
                    created_at, scenario
             FROM parlo_tone_guard ORDER BY created_at, rowid",
        )?;
        let rows = statement.query_map([], |row| {
            let quote: Option<String> = row.get(3)?;
            let mentions: String = row.get(5)?;
            let blocked: bool = row.get(7)?;
            Ok(Held {
                id: row.get(0)?,
                chat: row.get(1)?,
                text: row.get(2)?,
                quoting: quote.map(|id| ReplyTarget {
                    id,
                    chat: row.get(4).ok().flatten(),
                }),
                mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                editing: row.get(6)?,
                preview: None,
                status: if blocked {
                    Status::Blocked(row.get(8)?)
                } else {
                    Status::Checking
                },
                at: row.get(9)?,
                scenario: row.get(10)?,
            })
        })?;
        rows.collect()
    }

    /// Keeps a chat's own scenario, with its compiled questions when there
    /// are some, or removes it with `None`.
    pub fn store_tone_guard_scenario(
        &self,
        chat: &str,
        scenario: Option<&ChatScenario>,
    ) -> Result<()> {
        let Some(scenario) = scenario else {
            self.connection.execute(
                "DELETE FROM parlo_tone_guard_scenarios WHERE chat = ?1",
                params![chat],
            )?;
            return Ok(());
        };
        let compiled = scenario
            .compiled
            .as_ref()
            .and_then(|compiled| serde_json::to_string(compiled).ok());
        self.connection.execute(
            "INSERT INTO parlo_tone_guard_scenarios (chat, scenario, compiled)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(chat) DO UPDATE SET scenario = excluded.scenario,
                 compiled = excluded.compiled",
            params![chat, scenario.text, compiled],
        )?;
        Ok(())
    }

    /// Every chat's own scenario.
    pub fn tone_guard_scenarios(&self) -> Result<Vec<(ChatId, ChatScenario)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, scenario, compiled
             FROM parlo_tone_guard_scenarios ORDER BY chat",
        )?;
        let rows = statement.query_map([], |row| {
            // Questions that no longer read are compiled again.
            let compiled = row
                .get::<_, Option<String>>(2)?
                .and_then(|json| serde_json::from_str::<Compiled>(&json).ok());
            Ok((
                row.get(0)?,
                ChatScenario {
                    text: row.get(1)?,
                    compiled,
                },
            ))
        })?;
        rows.collect()
    }

    /// Drops every chat's own scenario, when the account is unlinked.
    pub fn forget_tone_guard_scenarios(&self) -> Result<()> {
        self.connection
            .execute("DELETE FROM parlo_tone_guard_scenarios", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(id: &str, chat: &str, at: i64) -> Held {
        Held {
            id: id.into(),
            chat: chat.into(),
            text: "seu @5511 idiota".into(),
            quoting: Some(ReplyTarget {
                id: "q".into(),
                chat: Some("g@g.us".into()),
            }),
            mentions: vec!["5511@s.whatsapp.net".into()],
            editing: Some("e".into()),
            preview: None,
            status: Status::Checking,
            at,
            scenario: None,
        }
    }

    #[test]
    fn held_texts_round_trip_block_and_go_with_their_chat() {
        let archive = Archive::in_memory().unwrap();
        let (a, b) = ("1@s.whatsapp.net", "2@s.whatsapp.net");
        archive.ensure_chat(a, "A").unwrap();
        archive.ensure_chat(b, "B").unwrap();
        archive.hold_tone_guard(&held("x", a, 2)).unwrap();
        archive.hold_tone_guard(&held("y", b, 1)).unwrap();
        // Holding it again, as a check asked again does, keeps one row.
        archive.hold_tone_guard(&held("x", a, 2)).unwrap();
        archive.block_tone_guard("x", Some("Rude")).unwrap();
        let stored = archive.tone_guard_held().unwrap();
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[0].id, "y");
        let mut expected = held("x", a, 2);
        expected.status = Status::Blocked(Some("Rude".into()));
        assert_eq!(stored[1], expected);
        archive.forget_tone_guard("y").unwrap();
        archive.delete_chat(a).unwrap();
        assert!(archive.tone_guard_held().unwrap().is_empty());
    }

    #[test]
    fn unlinking_forgets_every_held_text() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").unwrap();
        archive.hold_tone_guard(&held("x", chat, 1)).unwrap();
        archive.clear().unwrap();
        assert!(archive.tone_guard_held().unwrap().is_empty());
    }

    #[test]
    fn a_held_text_keeps_the_scenario_it_was_checked_against() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").unwrap();
        archive.hold_tone_guard(&held("x", chat, 1)).unwrap();
        assert_eq!(archive.tone_guard_held().unwrap()[0].scenario, None);
        // Checked again with the chat's own scenario.
        let mut again = held("x", chat, 1);
        again.scenario = Some("casual".into());
        archive.hold_tone_guard(&again).unwrap();
        assert_eq!(
            archive.tone_guard_held().unwrap()[0].scenario.as_deref(),
            Some("casual")
        );
    }

    #[test]
    fn chat_scenarios_round_trip_and_go_with_their_chat() {
        let archive = Archive::in_memory().unwrap();
        let (a, b) = ("1@s.whatsapp.net", "2@s.whatsapp.net");
        archive.ensure_chat(a, "A").unwrap();
        archive.ensure_chat(b, "B").unwrap();
        let pending = ChatScenario {
            text: "casual".into(),
            compiled: None,
        };
        let compiled = ChatScenario {
            text: "formal".into(),
            compiled: Some(Compiled {
                questions: crate::tone_guard::decisions::parse_compiled(
                    crate::tone_guard::decisions::SAMPLE,
                )
                .unwrap(),
                scenario: "formal".into(),
                model: crate::tone_guard::DEFAULT_CLASSIFIER.into(),
                source: "s".into(),
                at: 7,
                legacy_prompt: String::new(),
            }),
        };
        archive
            .store_tone_guard_scenario(a, Some(&pending))
            .unwrap();
        archive
            .store_tone_guard_scenario(b, Some(&pending))
            .unwrap();
        // Saving again replaces it.
        archive
            .store_tone_guard_scenario(b, Some(&compiled))
            .unwrap();
        assert_eq!(
            archive.tone_guard_scenarios().unwrap(),
            vec![(a.to_owned(), pending), (b.to_owned(), compiled.clone())]
        );
        archive.store_tone_guard_scenario(a, None).unwrap();
        assert_eq!(
            archive.tone_guard_scenarios().unwrap(),
            vec![(b.to_owned(), compiled)]
        );
        archive.delete_chat(b).unwrap();
        assert!(archive.tone_guard_scenarios().unwrap().is_empty());
        archive
            .store_tone_guard_scenario(
                a,
                Some(&ChatScenario {
                    text: "x".into(),
                    compiled: None,
                }),
            )
            .unwrap();
        archive.forget_tone_guard_scenarios().unwrap();
        assert!(archive.tone_guard_scenarios().unwrap().is_empty());
    }

    #[test]
    fn an_archive_from_before_scenarios_gains_the_column() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE parlo_tone_guard (id TEXT PRIMARY KEY, chat TEXT NOT NULL,
                     text TEXT NOT NULL, quote_id TEXT, quote_chat TEXT, mentions TEXT NOT NULL,
                     editing TEXT, blocked INTEGER NOT NULL, reason TEXT,
                     created_at INTEGER NOT NULL);
                 CREATE TABLE chats (id TEXT PRIMARY KEY);",
            )
            .unwrap();
        prepare(&connection).unwrap();
        prepare(&connection).unwrap();
        connection
            .execute_batch("SELECT scenario FROM parlo_tone_guard")
            .unwrap();
    }
}
