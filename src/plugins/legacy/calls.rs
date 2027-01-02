//! The calls the feature recorded: they were rows of its own, and a plugin keeps
//! what it has of a call with the call.

use rusqlite::Connection;
use serde_json::{Value, json};

use super::archive::{canonical, exists};
use crate::plugins::data::{Error, calls};

/// The setting that has it listen to calls.
pub(super) const SWITCH: &str = "enabled";
/// Kept while the user has yet to read the recording notice: the switch is off
/// until they agree, whatever the feature had.
pub(crate) const NOTICE: &str = "@recording-notice";
/// Of any plugin that hears calls while it is on: the user read what it means to
/// record one, since they turned it on last.
pub(crate) const ALLOWED: &str = "@recording-allowed";
pub(crate) const PLUGIN: &str = "parlo.call-transcription";
pub(super) const TABLE: &str = "call_transcriptions";

/// One call. `audio` is where its sound is, which the plugin is told only as a
/// file of a folder it may read.
pub(super) fn call(account: &str, row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let mut call = json!({
        "call": {
            "account": account, "chat": row.get::<_, String>(1)?, "call": row.get::<_, String>(2)?,
        },
        "at": row.get::<_, i64>(3)?,
        "from-me": row.get::<_, bool>(4)?,
        "state": row.get::<_, String>(5)?,
    });
    for (at, name) in [(6, "text"), (7, "error"), (8, AUDIO)] {
        if let Some(said) = row
            .get::<_, Option<String>>(at)?
            .filter(|said| !said.is_empty())
        {
            call[name] = said.into();
        }
    }
    Ok(call)
}

/// Where [`call`] has the path.
pub(crate) const AUDIO: &str = "audio";

/// Lets the calls own records and trees: their rows are older than the list of
/// calls.
pub(super) fn note_all(connection: &Connection) -> Result<(), Error> {
    if !exists(connection, TABLE)? {
        return Ok(());
    }
    let query = format!(
        "SELECT c.id, t.call_id, t.began, t.from_me FROM {TABLE} t JOIN chats c ON c.id = {}",
        canonical("t.chat")
    );
    let mut statement = connection.prepare(&query)?;
    let rows = statement.query_map([], |row| {
        let call: (String, String, i64, bool) =
            (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
        Ok(call)
    })?;
    let rows: Vec<_> = rows.filter_map(Result::ok).collect();
    for (chat, call, began, from_me) in rows {
        calls::note(connection, &chat, &call, began, from_me)?;
    }
    Ok(())
}
