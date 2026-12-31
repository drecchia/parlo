//! What the message history left: versions, and the files only they need.

use super::super::archive::{self, State};
use super::super::{Turn, history};
use super::*;

/// `src/archive/message_history.rs` of `origin/feat/message-history`, but for
/// the bodies of its triggers.
pub(crate) const SQL: &str = "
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
CREATE TABLE IF NOT EXISTS message_history_files (path TEXT PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS message_history_edit AFTER UPDATE OF content ON messages BEGIN
    SELECT 1;
END;
";

const VERSIONS: &str = "SELECT count(*) FROM message_revisions";

/// An edited text, and a deleted photo whose file is at `photo`.
fn filled(folder: &Path, photo: &Path) -> Archive {
    let path = folder.join("archive.db");
    let archive = Archive::open_encrypted_for_test(&path, &KEY).unwrap();
    archive.ensure_chat(ANA, "Ana").unwrap();
    for id in ["m1", "m2"] {
        archive
            .insert_message(&message(ANA, id, 10, false), None)
            .unwrap();
    }
    let connection = archive.plugin_data();
    connection.execute_batch(SQL).unwrap();
    let image = json!({"kind": "image", "caption": "the menu", "media":
        {"mime": "image/jpeg", "size": 5, "width": null, "height": null, "path": photo}});
    let text = json!({"kind": "text", "text": "at five"});
    for (id, kind, content, thumbnail, at) in [
        (
            "m2",
            "deleted",
            image,
            Some(b"small".as_slice()),
            1_700_000_100,
        ),
        ("m1", "edited", text, None, 1_700_000_200_i64),
    ] {
        connection
            .execute(
                "INSERT INTO message_revisions (chat, id, number, kind, content, thumbnail, at)
                 VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6)",
                params![ANA, id, kind, content.to_string(), thumbnail, at],
            )
            .unwrap();
    }
    connection
        .execute(
            "INSERT INTO message_history_files (path) VALUES (?1)",
            [photo.to_string_lossy()],
        )
        .unwrap();
    archive
}

fn page(archive: &Archive) -> archive::Page {
    let feature = left_to(history::PLUGIN).unwrap();
    let item = &feature.items[0];
    archive::page(
        archive.plugin_data(),
        ACCOUNT,
        feature.plugin,
        item,
        0,
        |_| true,
    )
    .unwrap()
}

#[test]
fn versions_come_oldest_first_with_the_files_of_what_was_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let photo = folder.path().join("photo.jpg");
    std::fs::write(&photo, b"photo").unwrap();
    let archive = filled(folder.path(), &photo);
    let page = page(&archive);
    let said: Vec<_> = page
        .rows
        .iter()
        .map(|row| (&row["message"]["id"], &row["kind"], &row["at"]))
        .collect();
    assert_eq!(
        said,
        [
            (
                &json!("m2"),
                &json!("deleted"),
                &json!(1_700_000_100_000_i64)
            ),
            (
                &json!("m1"),
                &json!("edited"),
                &json!(1_700_000_200_000_i64)
            ),
        ]
    );
    assert_eq!(page.rows[0]["content"]["caption"], "the menu");
    assert!(!page.rows[0].to_string().contains("photo.jpg"), "no path");
    let (at, held) = &page.files[0];
    assert_eq!((*at, held.file.as_ref()), (0, Some(&photo)));
    assert_eq!(held.about.mime.as_deref(), Some("image/jpeg"));
    assert_eq!(held.thumbnail.as_deref(), Some(b"small".as_slice()));
    let (_, edited) = &page.files[1];
    assert!(edited.file.is_none() && edited.thumbnail.is_none());
}

/// "Off" is what nobody chose until the settings were taken over.
#[test]
fn turning_it_off_deletes_the_versions_and_lets_their_files_go() {
    let folder = tempfile::tempdir().unwrap();
    let photo = folder.path().join("photo.jpg");
    std::fs::write(&photo, b"photo").unwrap();
    let archive = filled(folder.path(), &photo);
    let connection = archive.plugin_data();
    history::turned_off(connection);
    assert_eq!(count(connection, VERSIONS), 2);
    assert_eq!(
        history::unneeded(connection).unwrap(),
        Vec::<PathBuf>::new()
    );

    let feature = left_to(history::PLUGIN).unwrap();
    let state = archive::adopt_chats(connection, feature, &Value::Null, None).unwrap();
    assert_eq!(state, State::Written);
    history::turned_off(connection);
    assert_eq!(count(connection, VERSIONS), 0);
    // Named until the file is gone, so that a Parlo that ends here goes on
    // with it at the next start.
    let unneeded = history::unneeded(connection).unwrap();
    assert_eq!(unneeded, [photo]);
    history::let_go(connection, &unneeded).unwrap();
    assert!(history::unneeded(connection).unwrap().is_empty());
}

#[test]
fn a_deleted_message_takes_its_versions_and_their_files_along() {
    let folder = tempfile::tempdir().unwrap();
    let photo = folder.path().join("photo.jpg");
    std::fs::write(&photo, b"photo").unwrap();
    drop(filled(folder.path(), &photo));
    // Open again: the feature's triggers are gone, and this does their work.
    let path = folder.path().join("archive.db");
    let archive = Archive::open_encrypted_for_test(&path, &KEY).unwrap();
    let connection = archive.plugin_data();
    let triggers = "SELECT count(*) FROM sqlite_master WHERE name LIKE 'message_history_%'
        AND type = 'trigger'";
    assert_eq!(count(connection, triggers), 0);
    archive.delete_message(ANA, "m2").unwrap();
    crate::plugins::data::lifecycle::settle(connection);
    assert_eq!(count(connection, VERSIONS), 1);
    assert_eq!(history::unneeded(connection).unwrap(), [photo]);
}

#[test]
fn how_long_it_kept_becomes_a_choice_or_a_number() {
    for (old, choice, days) in [
        (json!(7), "7", Some(7)),
        (json!(30), "30", Some(30)),
        (json!(null), "never", None),
        (json!(45), "other", Some(45)),
        (json!(0), "other", Some(1)),
    ] {
        assert_eq!(Turn::Retention.turn(&old), Some(choice.into()), "{old}");
        assert_eq!(Turn::OtherDays.turn(&old), days.map(Value::from), "{old}");
    }
    assert_eq!(Turn::Retention.turn(&json!("long")), None);
}
