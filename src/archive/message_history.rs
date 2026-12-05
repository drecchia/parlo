//! Parlo (fork): earlier versions of edited and deleted messages
//! ([`crate::message_history`]).
//!
//! Triggers on `messages` write the versions, so every way an edit or a
//! deletion reaches the archive (live, from history, from another of our
//! devices, sent from here, or a copy merged from a privacy id) keeps the
//! version it replaced, and nothing else has to remember to. They act only
//! while the `message_history` meta flag is `1`, which the worker sets from
//! Settings. With it off, the archive behaves exactly as before.
//!
//! - An edit keeps the text or caption it replaced, whoever edited it. A
//!   change that leaves the text alone (a download filling in a path) is
//!   not a version.
//! - A deletion for everyone keeps the whole row it replaced (content,
//!   protobuf, preview picture), but only for someone else's message: our
//!   own deletions are ours to make.
//! - A message removed from the archive takes its versions along, unless
//!   it is only moving to another chat id (a privacy id merged into a phone
//!   number), when they follow it.
//!
//! A deleted message's downloaded file stays in the media cache while one
//! of its versions points at it; `message_history_files` remembers the files
//! held that way, so they go once nothing needs them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::params;

use super::{Archive, Batch, Result};
use crate::message_history::{Revision, RevisionKind, Setting};

/// The meta key that turns the triggers on (`1`) or off.
const ENABLED_KEY: &str = "message_history";
/// The meta key holding the retention in days; empty keeps versions.
const DAYS_KEY: &str = "message_history_days";
/// The meta key holding the time of the last expiry pass, in Unix seconds.
const PURGED_KEY: &str = "message_history_purged";
/// How often versions past their retention are deleted.
const EXPIRY_INTERVAL: i64 = 86_400;

/// Content kinds that are no version worth keeping: nothing to show, or
/// not a message at all.
const NOT_A_VERSION: &str = "('revoked', 'unsupported', 'phoneonly', 'disappearing_timer', 'call')";

pub(super) fn schema() -> String {
    format!(
        "
CREATE TABLE IF NOT EXISTS message_revisions (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    number INTEGER NOT NULL,
    kind TEXT NOT NULL,
    content TEXT NOT NULL,
    raw BLOB,
    thumbnail BLOB,
    mentions TEXT,
    at INTEGER NOT NULL,
    PRIMARY KEY (chat, id, number)
);
CREATE INDEX IF NOT EXISTS message_revisions_at ON message_revisions(at);
CREATE TABLE IF NOT EXISTS message_history_files (
    path TEXT PRIMARY KEY
);
CREATE TRIGGER IF NOT EXISTS message_history_edit
AFTER UPDATE OF content ON messages
WHEN (SELECT value FROM meta WHERE key = '{ENABLED_KEY}') = '1'
    AND new.edited = 1
    AND json_valid(old.content) AND json_valid(new.content)
    AND json_extract(old.content, '$.kind') NOT IN {NOT_A_VERSION}
    AND json_extract(new.content, '$.kind') NOT IN {NOT_A_VERSION}
    AND COALESCE(json_extract(old.content, '$.text'), json_extract(old.content, '$.caption'), '')
        IS NOT COALESCE(json_extract(new.content, '$.text'), json_extract(new.content, '$.caption'), '')
BEGIN
    INSERT INTO message_revisions (chat, id, number, kind, content, raw, thumbnail, mentions, at)
    VALUES (
        new.chat, new.id,
        COALESCE((SELECT MAX(number) FROM message_revisions WHERE chat = new.chat AND id = new.id), 0) + 1,
        'edited', old.content, NULL, NULL, old.mentions, CAST(strftime('%s', 'now') AS INTEGER)
    );
END;
CREATE TRIGGER IF NOT EXISTS message_history_revoke
AFTER UPDATE OF content ON messages
WHEN (SELECT value FROM meta WHERE key = '{ENABLED_KEY}') = '1'
    AND old.from_me = 0
    AND json_valid(old.content) AND json_valid(new.content)
    AND json_extract(new.content, '$.kind') = 'revoked'
    AND json_extract(old.content, '$.kind') NOT IN {NOT_A_VERSION}
BEGIN
    INSERT INTO message_revisions (chat, id, number, kind, content, raw, thumbnail, mentions, at)
    VALUES (
        new.chat, new.id,
        COALESCE((SELECT MAX(number) FROM message_revisions WHERE chat = new.chat AND id = new.id), 0) + 1,
        'deleted', old.content, old.raw, old.thumbnail, old.mentions, CAST(strftime('%s', 'now') AS INTEGER)
    );
END;
CREATE TRIGGER IF NOT EXISTS message_history_follow
AFTER DELETE ON messages
WHEN EXISTS (SELECT 1 FROM message_revisions WHERE chat = old.chat AND id = old.id)
BEGIN
    UPDATE OR IGNORE message_revisions
    SET chat = (SELECT m.chat FROM messages m WHERE m.id = old.id AND m.chat != old.chat LIMIT 1)
    WHERE chat = old.chat AND id = old.id
        AND EXISTS (SELECT 1 FROM messages m WHERE m.id = old.id AND m.chat != old.chat);
    DELETE FROM message_revisions WHERE chat = old.chat AND id = old.id;
END;
"
    )
}

/// What an expiry pass removed: the messages (chat, id) that lost
/// versions, and the cache files only those versions held.
pub type Expired = (Vec<(String, String)>, Vec<PathBuf>);

impl Archive {
    /// Applies the setting: on keeps versions from now on, off deletes every
    /// version kept so far. Returns the cache files only those versions held.
    pub fn set_message_history(&self, setting: Setting) -> Result<Vec<PathBuf>> {
        let batch = Batch::begin(&self.connection)?;
        self.set_meta(ENABLED_KEY, if setting.enabled { "1" } else { "0" })?;
        self.set_meta(
            DAYS_KEY,
            &setting
                .retention_days
                .map(|days| days.to_string())
                .unwrap_or_default(),
        )?;
        let files = if setting.enabled {
            Vec::new()
        } else {
            batch.execute("DELETE FROM message_revisions", [])?;
            self.release_history_files()?
        };
        batch.commit()?;
        Ok(files)
    }

    /// Whether versions are being kept.
    pub fn message_history_enabled(&self) -> bool {
        self.cached_meta(ENABLED_KEY).as_deref() == Some("1")
    }

    /// The setting last applied; off when none was.
    pub fn message_history_setting(&self) -> Setting {
        Setting {
            enabled: self.message_history_enabled(),
            retention_days: self
                .cached_meta(DAYS_KEY)
                .and_then(|days| days.parse().ok()),
        }
    }

    fn cached_meta(&self, key: &str) -> Option<String> {
        self.connection
            .prepare_cached("SELECT value FROM meta WHERE key = ?1")
            .and_then(|mut statement| statement.query_row(params![key], |row| row.get(0)))
            .ok()
    }

    /// Whether a day has passed since versions were last expired.
    pub fn message_history_expiry_due(&self, now: i64) -> bool {
        let last = self
            .cached_meta(PURGED_KEY)
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        now - last >= EXPIRY_INTERVAL
    }

    /// Deletes the versions older than the retention allows at `now`.
    /// Returns the messages that lost versions and the cache files only
    /// they held.
    pub fn expire_message_history(&self, now: i64) -> Result<Expired> {
        let batch = Batch::begin(&self.connection)?;
        self.set_meta(PURGED_KEY, &now.to_string())?;
        let Some(cutoff) = self.message_history_setting().cutoff(now) else {
            batch.commit()?;
            return Ok((Vec::new(), Vec::new()));
        };
        let affected: Vec<(String, String)> = {
            let mut statement = batch.prepare(
                "SELECT DISTINCT chat, id FROM message_revisions WHERE at < ?1 ORDER BY chat, id",
            )?;
            let rows =
                statement.query_map(params![cutoff], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<_>>()?
        };
        batch.execute(
            "DELETE FROM message_revisions WHERE at < ?1",
            params![cutoff],
        )?;
        let files = self.release_history_files()?;
        batch.commit()?;
        Ok((affected, files))
    }

    /// Remembers that `file` stays in the cache for a deleted message's
    /// kept version.
    pub fn hold_history_file(&self, file: &Path) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO message_history_files (path) VALUES (?1)",
            params![file.to_string_lossy()],
        )?;
        Ok(())
    }

    /// The newest version of a message, if it is its deletion.
    pub fn deleted_version(&self, chat: &str, id: &str) -> Result<Option<Revision>> {
        Ok(self
            .message_revisions(chat, &[id.to_owned()])?
            .remove(id)
            .and_then(|mut revisions| revisions.pop())
            .filter(|revision| revision.kind == RevisionKind::Deleted))
    }

    /// The kept versions of these messages of `chat`, oldest first, for the
    /// messages that have any.
    pub fn message_revisions(
        &self,
        chat: &str,
        ids: &[String],
    ) -> Result<HashMap<String, Vec<Revision>>> {
        let mut found: HashMap<String, Vec<Revision>> = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        let ids = serde_json::to_string(ids).unwrap_or_default();
        let mut statement = self.connection.prepare_cached(
            "SELECT id, number, kind, content, at, thumbnail FROM message_revisions
             WHERE chat = ?1 AND id IN (SELECT value FROM json_each(?2))
             ORDER BY id, number",
        )?;
        let rows = statement.query_map(params![chat, ids], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<Vec<u8>>>(5)?,
            ))
        })?;
        for row in rows {
            let (id, number, kind, content, at, thumbnail) = row?;
            // A version this build cannot read is skipped, not fatal.
            let (Some(kind), Ok(content)) =
                (RevisionKind::parse(&kind), serde_json::from_str(&content))
            else {
                continue;
            };
            found.entry(id).or_default().push(Revision {
                number,
                kind,
                content,
                at,
                thumbnail,
            });
        }
        Ok(found)
    }

    /// Lets go of the held files no version and no message points at any
    /// more, returning them for the cache to delete.
    fn release_history_files(&self) -> Result<Vec<PathBuf>> {
        let held: Vec<String> = {
            let mut statement = self
                .connection
                .prepare("SELECT path FROM message_history_files")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_>>()?
        };
        let mut released = Vec::new();
        for path in held {
            let in_version: bool = self.connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM message_revisions
                     WHERE json_extract(content, '$.media.path') = ?1)",
                params![path],
                |row| row.get(0),
            )?;
            if in_version {
                continue;
            }
            self.connection.execute(
                "DELETE FROM message_history_files WHERE path = ?1",
                params![path],
            )?;
            let file = PathBuf::from(path);
            if !self.file_in_use(&file)? {
                released.push(file);
            }
        }
        Ok(released)
    }

    #[cfg(test)]
    pub(crate) fn backdate_revisions_for_test(&self, seconds: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE message_revisions SET at = at - ?1",
            params![seconds],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Content, Media, Message};

    const CHAT: &str = "5511999999999@s.whatsapp.net";

    fn message(id: &str, from_me: bool, content: Content) -> Message {
        let mut message = crate::archive::tests::message(CHAT, id, 100, from_me);
        message.content = content;
        message
    }

    fn setting(enabled: bool) -> Setting {
        Setting {
            enabled,
            retention_days: Some(30),
        }
    }

    fn archive(enabled: bool) -> Archive {
        let archive = Archive::in_memory().unwrap();
        archive.set_message_history(setting(enabled)).unwrap();
        archive
    }

    fn versions(archive: &Archive, id: &str) -> Vec<Revision> {
        archive
            .message_revisions(CHAT, &[id.to_owned()])
            .unwrap()
            .remove(id)
            .unwrap_or_default()
    }

    fn media(mime: &str, path: Option<&str>) -> Media {
        Media {
            mime: mime.into(),
            size: 10,
            width: None,
            height: None,
            album: None,
            path: path.map(PathBuf::from),
            state: Default::default(),
        }
    }

    fn audio(path: Option<&str>) -> Content {
        Content::Audio {
            media: media("audio/ogg", path),
            seconds: Some(3),
            voice_note: true,
            waveform: Vec::new(),
        }
    }

    #[test]
    fn off_keeps_nothing_and_a_revoke_still_forgets_the_original() {
        let archive = archive(false);
        archive
            .insert_message(&message("m", false, Content::text("secret")), Some(&[1, 2]))
            .unwrap();
        archive
            .set_edited_content(CHAT, "m", &Content::text("edited"), &[])
            .unwrap();
        archive
            .set_content(CHAT, "m", &Content::Revoked, false)
            .unwrap();
        assert!(versions(&archive, "m").is_empty());
        assert_eq!(archive.raw(CHAT, "m").unwrap(), None);
    }

    #[test]
    fn someone_elses_deletion_keeps_the_original_as_the_last_version() {
        let archive = archive(true);
        archive
            .insert_message(&message("m", false, Content::text("hello")), Some(&[7]))
            .unwrap();
        archive
            .set_content(CHAT, "m", &Content::Revoked, false)
            .unwrap();
        let kept = versions(&archive, "m");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].kind, RevisionKind::Deleted);
        assert_eq!(kept[0].content, Content::text("hello"));
        // The row itself is a deleted message like any other.
        let row = archive.message(CHAT, "m").unwrap().unwrap();
        assert_eq!(row.content, Content::Revoked);
        assert_eq!(archive.raw(CHAT, "m").unwrap(), None);
        assert!(archive.deleted_version(CHAT, "m").unwrap().is_some());
    }

    #[test]
    fn our_own_deletion_keeps_nothing() {
        let archive = archive(true);
        archive
            .insert_message(&message("mine", true, Content::text("oops")), None)
            .unwrap();
        archive
            .set_content(CHAT, "mine", &Content::Revoked, false)
            .unwrap();
        assert!(versions(&archive, "mine").is_empty());
    }

    #[test]
    fn a_message_that_arrives_deleted_has_no_original() {
        let archive = archive(true);
        archive
            .insert_message(&message("late", false, Content::Revoked), None)
            .unwrap();
        archive
            .set_content(CHAT, "late", &Content::Revoked, false)
            .unwrap();
        assert!(versions(&archive, "late").is_empty());
    }

    #[test]
    fn every_edit_keeps_the_text_it_replaced_ours_too() {
        let archive = archive(true);
        for (id, from_me) in [("theirs", false), ("mine", true)] {
            archive
                .insert_message(&message(id, from_me, Content::text("one")), None)
                .unwrap();
            archive
                .set_edited_content(CHAT, id, &Content::text("two"), &[])
                .unwrap();
            archive
                .set_edited_content(CHAT, id, &Content::text("three"), &[])
                .unwrap();
            let kept = versions(&archive, id);
            let texts: Vec<_> = kept
                .iter()
                .map(|revision| crate::message_history::text_of(&revision.content).unwrap())
                .collect();
            assert_eq!(texts, ["one", "two"], "{id}");
            assert_eq!(
                kept.iter()
                    .map(|revision| revision.number)
                    .collect::<Vec<_>>(),
                [1, 2]
            );
            assert!(
                kept.iter()
                    .all(|revision| revision.kind == RevisionKind::Edited)
            );
        }
    }

    #[test]
    fn an_edit_then_a_deletion_ends_with_the_deleted_version() {
        let archive = archive(true);
        archive
            .insert_message(&message("m", false, Content::text("first")), None)
            .unwrap();
        archive
            .set_edited_content(CHAT, "m", &Content::text("second"), &[])
            .unwrap();
        archive
            .set_content(CHAT, "m", &Content::Revoked, false)
            .unwrap();
        let kept = versions(&archive, "m");
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1].kind, RevisionKind::Deleted);
        assert_eq!(kept[1].content, Content::text("second"));
    }

    #[test]
    fn a_caption_edit_is_a_version_and_a_path_change_is_not() {
        let archive = archive(true);
        let image = |caption: &str, path: Option<&str>| Content::Image {
            caption: Some(caption.into()),
            media: media("image/jpeg", path),
            motion: None,
        };
        let mut row = message("pic", false, image("old", None));
        row.edited = true;
        archive.insert_message(&row, None).unwrap();
        // A download filling the path in is no edit.
        archive
            .set_content(CHAT, "pic", &image("old", Some("/cache/pic.jpg")), true)
            .unwrap();
        assert!(versions(&archive, "pic").is_empty());
        archive
            .set_edited_content(CHAT, "pic", &image("new", Some("/cache/pic.jpg")), &[])
            .unwrap();
        let kept = versions(&archive, "pic");
        assert_eq!(kept.len(), 1);
        assert_eq!(
            crate::message_history::text_of(&kept[0].content),
            Some("old")
        );
    }

    #[test]
    fn a_deleted_voice_message_keeps_its_file_until_its_version_expires() {
        let archive = archive(true);
        archive
            .insert_message(
                &message("voice", false, audio(Some("/cache/voice.ogg"))),
                None,
            )
            .unwrap();
        archive
            .set_content(CHAT, "voice", &Content::Revoked, false)
            .unwrap();
        archive
            .hold_history_file(Path::new("/cache/voice.ogg"))
            .unwrap();
        let kept = archive.deleted_version(CHAT, "voice").unwrap().unwrap();
        assert_eq!(
            kept.content.media().and_then(|media| media.path.clone()),
            Some(PathBuf::from("/cache/voice.ogg"))
        );
        // Within the retention nothing goes.
        let now = crate::util::now();
        let (affected, files) = archive.expire_message_history(now).unwrap();
        assert!(affected.is_empty() && files.is_empty());
        assert!(!archive.message_history_expiry_due(now + 60));
        assert!(archive.message_history_expiry_due(now + 86_400));
        archive.backdate_revisions_for_test(31 * 86_400).unwrap();
        let (affected, files) = archive.expire_message_history(now).unwrap();
        assert_eq!(affected, vec![(CHAT.to_owned(), "voice".to_owned())]);
        assert_eq!(files, vec![PathBuf::from("/cache/voice.ogg")]);
        assert!(versions(&archive, "voice").is_empty());
    }

    #[test]
    fn turning_it_off_deletes_every_version_and_their_files() {
        let archive = archive(true);
        archive
            .insert_message(&message("a", false, audio(Some("/cache/a.ogg"))), None)
            .unwrap();
        archive
            .insert_message(&message("b", true, Content::text("x")), None)
            .unwrap();
        archive
            .set_content(CHAT, "a", &Content::Revoked, false)
            .unwrap();
        archive
            .hold_history_file(Path::new("/cache/a.ogg"))
            .unwrap();
        archive
            .set_edited_content(CHAT, "b", &Content::text("y"), &[])
            .unwrap();
        let files = archive.set_message_history(setting(false)).unwrap();
        assert_eq!(files, vec![PathBuf::from("/cache/a.ogg")]);
        assert!(versions(&archive, "a").is_empty());
        assert!(versions(&archive, "b").is_empty());
        assert!(!archive.message_history_enabled());
        // And off, nothing new is kept.
        archive
            .set_edited_content(CHAT, "b", &Content::text("z"), &[])
            .unwrap();
        assert!(versions(&archive, "b").is_empty());
    }

    #[test]
    fn a_held_file_another_message_uses_stays() {
        let archive = archive(true);
        archive
            .insert_message(&message("a", false, audio(Some("/cache/shared.ogg"))), None)
            .unwrap();
        archive
            .insert_message(
                &message("fwd", true, audio(Some("/cache/shared.ogg"))),
                None,
            )
            .unwrap();
        archive
            .set_content(CHAT, "a", &Content::Revoked, false)
            .unwrap();
        archive
            .hold_history_file(Path::new("/cache/shared.ogg"))
            .unwrap();
        assert!(
            archive
                .set_message_history(setting(false))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn removing_a_message_removes_its_versions() {
        let archive = archive(true);
        archive
            .insert_message(&message("m", false, Content::text("one")), None)
            .unwrap();
        archive
            .set_edited_content(CHAT, "m", &Content::text("two"), &[])
            .unwrap();
        archive.delete_message(CHAT, "m").unwrap();
        assert!(versions(&archive, "m").is_empty());
    }
}
