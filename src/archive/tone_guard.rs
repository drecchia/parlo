//! Parlo (fork): the texts the tone guard holds ([`crate::tone_guard`]):
//! checking, or blocked. They are message text, so they live in the
//! encrypted archive, and go with their chat: a trigger drops them when the
//! chat's row is deleted (a deleted chat, unlinking). A link preview is never
//! kept: a text sent after a restart goes without one.

use super::{Archive, Result, params};
use crate::model::ReplyTarget;
use crate::tone_guard::{Held, Status};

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
";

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
                 (id, chat, text, quote_id, quote_chat, mentions, editing, blocked, reason, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET blocked = excluded.blocked, reason = excluded.reason",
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
                    created_at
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
            })
        })?;
        rows.collect()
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
}
