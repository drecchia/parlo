//! Parlo (fork): each message's latest translation
//! ([`crate::translation`]).
//!
//! Translations are message text, so they live in the encrypted archive
//! beside the messages, one per message and language, and go with them: a
//! trigger drops a message's translations when the message row is deleted
//! (Delete for me, a cleared or deleted chat, unlinking). The original is
//! the message itself, never replaced. For a message we sent translated,
//! the row in our language holds what we wrote.

use super::{Archive, Result, params};
use crate::translation::{Answer, Stored};

/// The table is `_v2`: the first one, never released, kept one row per
/// message; it and its trigger are dropped.
pub const SCHEMA: &str = "
DROP TRIGGER IF EXISTS parlo_delete_translations;
DROP TABLE IF EXISTS parlo_translations;
CREATE TABLE IF NOT EXISTS parlo_translations_v2 (
    chat TEXT NOT NULL,
    message TEXT NOT NULL,
    target TEXT NOT NULL COLLATE NOCASE,
    source TEXT NOT NULL,
    text TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (chat, message, target)
);
CREATE TRIGGER IF NOT EXISTS parlo_delete_translations_v2 AFTER DELETE ON messages BEGIN
    DELETE FROM parlo_translations_v2 WHERE chat = OLD.chat AND message = OLD.id;
END;
";

impl Archive {
    /// Keeps a message's translation, replacing an earlier one into the
    /// same language. A text already in the target language is kept as such
    /// (`text` NULL), so it is not asked about again.
    pub fn set_translation(&self, chat: &str, stored: &Stored, at: i64) -> Result<()> {
        let text = match &stored.answer {
            Answer::Same => None,
            Answer::Text(text) => Some(text.as_str()),
        };
        self.connection.execute(
            "INSERT INTO parlo_translations_v2 (chat, message, target, source, text, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(chat, message, target) DO UPDATE SET
                source = excluded.source,
                text = excluded.text,
                created_at = excluded.created_at",
            params![chat, stored.message, stored.target, stored.source, text, at],
        )?;
        Ok(())
    }

    /// The `limit` newest translations kept for a chat's messages, the
    /// newest first.
    pub fn translations(&self, chat: &str, limit: usize) -> Result<Vec<Stored>> {
        let mut statement = self.connection.prepare(
            "SELECT message, target, source, text FROM parlo_translations_v2
             WHERE chat = ?1 ORDER BY created_at DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![chat, limit as i64], stored)?;
        rows.collect()
    }

    /// One message's kept translation into `target`.
    pub fn translation(&self, chat: &str, message: &str, target: &str) -> Result<Option<Stored>> {
        let mut statement = self.connection.prepare(
            "SELECT message, target, source, text FROM parlo_translations_v2
             WHERE chat = ?1 AND message = ?2 AND target = ?3",
        )?;
        let mut rows = statement.query_map(params![chat, message, target.trim()], stored)?;
        rows.next().transpose()
    }
}

fn stored(row: &rusqlite::Row<'_>) -> rusqlite::Result<Stored> {
    Ok(Stored {
        message: row.get(0)?,
        target: row.get(1)?,
        source: row.get(2)?,
        answer: row
            .get::<_, Option<String>>(3)?
            .map_or(Answer::Same, Answer::Text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(message: &str, answer: Answer) -> Stored {
        kept(message, "English", answer)
    }

    fn kept(message: &str, target: &str, answer: Answer) -> Stored {
        Stored {
            message: message.into(),
            target: target.into(),
            source: crate::translation::digest("olá"),
            answer,
        }
    }

    #[test]
    fn translations_round_trip_replace_and_go_with_their_message() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").unwrap();
        for id in ["m1", "m2"] {
            archive
                .insert_message(&super::super::tests::message(chat, id, 1, false), None)
                .unwrap();
        }
        archive
            .set_translation(chat, &stored("m1", Answer::Text("hi".into())), 1)
            .unwrap();
        archive
            .set_translation(chat, &stored("m2", Answer::Same), 1)
            .unwrap();
        assert_eq!(
            archive.translation(chat, "m1", "english").unwrap(),
            Some(stored("m1", Answer::Text("hi".into())))
        );
        assert_eq!(
            archive
                .translation(chat, "m2", "English")
                .unwrap()
                .map(|s| s.answer),
            Some(Answer::Same)
        );
        archive
            .set_translation(chat, &stored("m1", Answer::Text("hello".into())), 2)
            .unwrap();
        // Another language is another row: a manual translation keeps the
        // automatic one.
        archive
            .set_translation(chat, &kept("m1", "French", Answer::Text("salut".into())), 3)
            .unwrap();
        let all = archive.translations(chat, 10).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(archive.translations(chat, 1).unwrap(), all[..1]);
        assert_eq!(all[0], kept("m1", "French", Answer::Text("salut".into())));
        assert_eq!(
            archive
                .translation(chat, "m1", "English")
                .unwrap()
                .map(|s| s.answer),
            Some(Answer::Text("hello".into()))
        );
        assert_eq!(archive.translation(chat, "m1", "German").unwrap(), None);
        assert!(
            archive
                .translations("2@s.whatsapp.net", 10)
                .unwrap()
                .is_empty()
        );
        archive.delete_message(chat, "m1").unwrap();
        assert_eq!(archive.translation(chat, "m1", "English").unwrap(), None);
        assert_eq!(archive.translation(chat, "m1", "French").unwrap(), None);
        assert!(
            archive
                .translation(chat, "m2", "English")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn the_first_tables_rows_are_dropped_for_the_new_one() {
        let archive = Archive::in_memory().unwrap();
        archive
            .connection
            .execute_batch(
                "CREATE TABLE parlo_translations (chat TEXT, message TEXT, target TEXT,
                     source TEXT, text TEXT, created_at INTEGER, PRIMARY KEY (chat, message));
                 CREATE TRIGGER parlo_delete_translations AFTER DELETE ON messages BEGIN
                     DELETE FROM parlo_translations WHERE chat = OLD.chat; END;",
            )
            .unwrap();
        archive.connection.execute_batch(SCHEMA).unwrap();
        let chat = "1@s.whatsapp.net";
        archive
            .set_translation(chat, &stored("m1", Answer::Same), 1)
            .unwrap();
        archive
            .set_translation(chat, &kept("m1", "French", Answer::Same), 1)
            .unwrap();
        assert_eq!(archive.translations(chat, 10).unwrap().len(), 2);
    }
}
