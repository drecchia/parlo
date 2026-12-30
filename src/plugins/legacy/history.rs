//! What the message history left behind that no other feature did: files. The
//! ones of deleted messages stayed in the media cache, and a table says which.
//!
//! They stay there while a version needs them, for the plugin to file and for
//! whoever goes back to the feature. They go with the versions: when the
//! message goes, and when the user turns the history off.

use std::path::PathBuf;

use rusqlite::{Connection, Result, params};
use serde_json::{Value, json};

use super::archive::{self, atomically, exists, in_trouble, noted};
use super::{left_to, message};
use crate::model;
use crate::plugins::content;
use crate::plugins::data::blobs::About;

pub(crate) const PLUGIN: &str = "parlo.message-history";
/// The plugin's setting that says whether anything is kept.
pub(crate) const SWITCH: &str = "enabled";

pub(super) const VERSIONS: &str = "message_revisions";
/// The cached files that only versions needed.
pub(super) const FILES: &str = "message_history_files";

/// The files of one version.
#[derive(Debug)]
pub(crate) struct Held {
    pub file: Option<PathBuf>,
    pub about: About,
    /// A JPEG.
    pub thumbnail: Option<Vec<u8>>,
}

fn stored(row: &rusqlite::Row<'_>) -> Result<model::Content> {
    let content: String = row.get(5)?;
    serde_json::from_str(&content).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, error.into())
    })
}

pub(super) fn version(account: &str, row: &rusqlite::Row<'_>) -> Result<Value> {
    Ok(json!({
        "message": message(account, row)?,
        "number": row.get::<_, u32>(3)?,
        "kind": row.get::<_, String>(4)?,
        "content": content::content(&stored(row)?),
        "at": row.get::<_, i64>(6)?,
    }))
}

/// An edited message still has its file, so only a deleted one's goes along.
pub(super) fn held(row: &rusqlite::Row<'_>) -> Result<Held> {
    let content = stored(row)?;
    let media = content.media().filter(|_| {
        row.get_ref(4)
            .is_ok_and(|kind| kind.as_str() == Ok("deleted"))
    });
    let name = match &content {
        model::Content::Document { file_name, .. } => Some(file_name.clone()),
        _ => None,
    };
    Ok(Held {
        file: media
            .and_then(|media| media.path.clone())
            .filter(|path| path.is_file()),
        about: About {
            mime: media.map(|media| media.mime.clone()),
            name,
        },
        thumbnail: row.get(7)?,
    })
}

/// The user turned the history off, which deletes everything kept. Not before
/// the settings were taken over: until then "off" is only what nobody chose.
pub(crate) fn turned_off(connection: &Connection) {
    let Some(feature) = left_to(PLUGIN) else {
        return;
    };
    let emptied = (|| {
        if !exists(connection, VERSIONS)?
            || in_trouble(connection, PLUGIN)?
            || archive::state(connection, PLUGIN)?.is_none()
        {
            return Ok(());
        }
        let any = format!("SELECT EXISTS(SELECT 1 FROM main.{VERSIONS})");
        if !connection.query_row(&any, [], |row| row.get(0))? {
            return Ok(());
        }
        atomically(connection, || {
            connection.execute(&format!("DELETE FROM main.{VERSIONS}"), [])?;
            Ok(())
        })
    })();
    noted(connection, feature, "could not be deleted", emptied);
}

/// The files that no version needs any more. A message still may.
pub(crate) fn unneeded(connection: &Connection) -> Result<Vec<PathBuf>> {
    if left_to(PLUGIN).is_none() || !exists(connection, FILES)? {
        return Ok(Vec::new());
    }
    let versions = if exists(connection, VERSIONS)? {
        format!(
            "WHERE path NOT IN (SELECT json_extract(content, '$.media.path') FROM main.{VERSIONS}
             WHERE json_valid(content) AND json_extract(content, '$.media.path') IS NOT NULL)"
        )
    } else {
        String::new()
    };
    let mut files = connection.prepare(&format!("SELECT path FROM main.{FILES} {versions}"))?;
    let files = files.query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?;
    files.collect()
}

/// Forgets the files that are gone. After they are, or one of a Parlo that
/// ended in between would stay for ever.
pub(crate) fn let_go(connection: &Connection, files: &[PathBuf]) -> Result<()> {
    atomically(connection, || {
        let mut forget =
            connection.prepare(&format!("DELETE FROM main.{FILES} WHERE path = ?1"))?;
        for file in files {
            forget.execute(params![file.to_string_lossy()])?;
        }
        Ok(())
    })
}
