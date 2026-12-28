//! Parlo (fork): the transcripts of recorded calls
//! ([`crate::call_transcription`]), keyed by chat and call id, never by the
//! call's entry in the chat (the phone's own call-log message replaces the
//! entry filed here, under another id).

use std::path::PathBuf;

use super::{Archive, Result, params};
use crate::call_transcription::{Record, State};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS call_transcriptions (
    chat TEXT NOT NULL,
    call_id TEXT NOT NULL,
    began INTEGER NOT NULL,
    from_me INTEGER NOT NULL,
    state TEXT NOT NULL,
    text TEXT,
    error TEXT,
    audio TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (chat, call_id)
);
";

fn record(row: &rusqlite::Row) -> Result<Record> {
    let state: String = row.get(4)?;
    let audio: String = row.get(7)?;
    Ok(Record {
        chat: row.get(0)?,
        call_id: row.get(1)?,
        began: row.get(2)?,
        from_me: row.get(3)?,
        state: State::parse(&state).unwrap_or(State::Failed),
        text: row.get(5)?,
        error: row.get(6)?,
        audio: PathBuf::from(audio),
    })
}

const COLUMNS: &str = "chat, call_id, began, from_me, state, text, error, audio";

impl Archive {
    /// Files or replaces a call's record.
    pub fn save_call_transcription(&self, record: &Record) -> Result<()> {
        self.connection.execute(
            "INSERT INTO call_transcriptions
                (chat, call_id, began, from_me, state, text, error, audio, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(chat, call_id) DO UPDATE SET
                began = excluded.began, from_me = excluded.from_me,
                state = excluded.state, text = excluded.text,
                error = excluded.error, audio = excluded.audio,
                updated_at = excluded.updated_at",
            params![
                record.chat,
                record.call_id,
                record.began,
                record.from_me,
                record.state.as_str(),
                record.text,
                record.error,
                record.audio.to_string_lossy(),
                crate::util::now(),
            ],
        )?;
        Ok(())
    }

    pub fn call_transcription(&self, chat: &str, call_id: &str) -> Result<Option<Record>> {
        use rusqlite::OptionalExtension;
        self.connection
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM call_transcriptions WHERE chat = ?1 AND call_id = ?2"
                ),
                params![chat, call_id],
                record,
            )
            .optional()
    }

    /// Every record, oldest call first.
    pub fn call_transcriptions(&self) -> Result<Vec<Record>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM call_transcriptions ORDER BY began, call_id"
        ))?;
        let rows = statement.query_map([], record)?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(state: State) -> Record {
        Record {
            chat: "5511999990000@s.whatsapp.net".into(),
            call_id: "CALL1".into(),
            began: 1_700_000_000,
            from_me: true,
            state,
            text: None,
            error: None,
            audio: "/calls/account-1/x/a.ogg".into(),
        }
    }

    #[test]
    fn a_record_is_kept_by_chat_and_call_and_replaced_in_place() {
        let archive = Archive::in_memory().unwrap();
        archive
            .save_call_transcription(&sample(State::Transcribing))
            .unwrap();
        let mut done = sample(State::Done);
        done.text = Some("Hello".into());
        archive.save_call_transcription(&done).unwrap();
        assert_eq!(archive.call_transcriptions().unwrap(), vec![done.clone()]);
        assert_eq!(
            archive
                .call_transcription(&done.chat, "CALL1")
                .unwrap()
                .unwrap(),
            done
        );
        assert!(
            archive
                .call_transcription(&done.chat, "OTHER")
                .unwrap()
                .is_none()
        );
    }
}
