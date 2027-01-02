use std::path::Path;

use super::super::blobs::{About, BYTES_KEPT, Kept, Source, drop_files};
use super::*;
use crate::plugins::host::blobs::{Blob, Blobs};

/// A profile on the disk, with an account's archive and a media cache.
struct Profile {
    root: tempfile::TempDir,
    connection: Connection,
    folder: Folder,
}

const CACHE: [(&str, &str); 2] = [("photo.jpg", "a photo"), ("clip.mp4", "a longer clip")];

impl Profile {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let connection = Connection::open(root.path().join("archive.db")).unwrap();
        connection.execute_batch(ARCHIVE).unwrap();
        for chat in [ANA, BIA] {
            add_chat(&connection, chat);
            add_message(&connection, chat, "m1", 10);
            add_message(&connection, chat, "m2", 20);
        }
        for (name, bytes) in CACHE {
            std::fs::write(root.path().join(name), bytes).unwrap();
        }
        let folder = Folder::new(root.path().join("records"), Files::default());
        Self {
            root,
            connection,
            folder,
        }
    }

    /// Parlo ended, however it did, and starts again.
    fn restart(&mut self) {
        let path = self.root.path().join("archive.db");
        self.connection = Connection::open(path).unwrap();
        self.folder = Folder::new(self.root.path().join("records"), Files::default());
        assert_ne!(lifecycle::open(&self.connection).unwrap(), Opened::Off);
        self.folder.sweep(&self.connection).unwrap();
    }

    fn store(&self) -> Store<'_> {
        Store {
            account: Some("1"),
            connection: &self.connection,
            folder: &self.folder,
        }
    }

    fn cached(&self, name: &str) -> Source {
        Source::Ours(self.root.path().join(name))
    }

    /// Puts one record with one file, `b`, of which the blob id is `id`.
    fn keep(&self, owner: Value, key: &str, from: Source) -> Result<(), Error> {
        self.keep_since(owner, key, from, None, || {})
    }

    fn keep_since(
        &self,
        owner: Value,
        key: &str,
        from: Source,
        began: Option<i64>,
        between: impl FnOnce(),
    ) -> Result<(), Error> {
        let about = About {
            mime: Some("image/jpeg".into()),
            name: Some("photo.jpg".into()),
        };
        let staged = self.folder.stage([("id".to_owned(), from, about)])?;
        between();
        let put = ops(json!([{
            "op": "put", "account": "1", "owner": owner, "key": key, "value": key,
            "blobs": {"b": "id"}
        }]));
        store::batch(self.store(), &writer(began), &put, staged).map_err(error)
    }

    /// The files of a record, as an instance that reads it gets them.
    fn files(&self, key: &str) -> Option<Vec<Kept>> {
        let query = Query {
            prefix: key.into(),
            ..Query::default()
        };
        let listed = store::list(&[self.store()], PLUGIN, &query, |_, _| true).unwrap();
        let mut records = listed.records.into_iter();
        let found = records.find(|found| found.record.at.key == key)?;
        Some(found.files.into_iter().map(|(_, file)| file).collect())
    }

    fn on_disk(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.root.path().join("records"));
        let mut names: Vec<String> = entries
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Every file is named by a record and every record has its files, whole,
    /// and they are counted right.
    fn check(&self) {
        let tables = "SELECT COUNT(*) FROM sqlite_master WHERE name = 'plugin_records'";
        if count(&self.connection, tables) == 0 {
            assert!(self.on_disk().is_empty());
            return;
        }
        let mut statement = self
            .connection
            .prepare("SELECT DISTINCT file, size FROM plugin_record_files ORDER BY file")
            .unwrap();
        let named: Vec<(String, i64)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let names: Vec<&str> = named.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(self.on_disk(), names);
        for (name, size) in &named {
            let bytes = std::fs::read(self.root.path().join("records").join(name)).unwrap();
            assert_eq!(bytes.len() as i64, *size);
            assert!(CACHE.iter().any(|(_, known)| known.as_bytes() == bytes));
        }
        let bytes: i64 = named.iter().map(|(_, size)| size).sum();
        assert_eq!(self.folder.files().bytes_of(PLUGIN), bytes);
        let gone = "SELECT COUNT(*) FROM plugin_files_gone";
        assert_eq!(count(&self.connection, gone), 0);
        let astray = "SELECT COUNT(*) FROM plugin_record_files
             WHERE record NOT IN (SELECT seq FROM plugin_records)";
        assert_eq!(count(&self.connection, astray), 0);
    }

    fn delete(&self, key: &str, owner: Value) {
        let delete = json!([{"op": "delete", "account": "1", "owner": owner, "key": key}]);
        batch(self.store(), &writer(None), &ops(delete)).unwrap();
    }
}

fn bytes(file: &Kept) -> std::io::Result<Vec<u8>> {
    std::fs::read(file.path())
}

#[test]
fn a_record_keeps_its_file_after_the_cache_and_a_restart() {
    let mut profile = Profile::new();
    profile
        .keep(of_message(ANA, "m1"), "v", profile.cached("photo.jpg"))
        .unwrap();
    std::fs::remove_file(profile.root.path().join("photo.jpg")).unwrap();
    profile.check();
    profile.restart();
    profile.check();
    let files = profile.files("v").unwrap();
    assert_eq!(bytes(&files[0]).unwrap(), b"a photo");
    assert_eq!(files[0].size(), 7);
    assert_eq!(files[0].about().mime.as_deref(), Some("image/jpeg"));
    drop(files);

    // Written without it, the record lets it go.
    let put = ops(json!([
        {"op": "put", "owner": of_message(ANA, "m1"), "key": "v", "value": 1}
    ]));
    batch(profile.store(), &writer(None), &put).unwrap();
    assert!(profile.on_disk().is_empty());
    assert_eq!(profile.files("v").unwrap(), []);
    assert_eq!(profile.folder.files().bytes_of(PLUGIN), 0);
}

#[test]
fn what_an_instance_read_outlives_the_record_and_can_be_kept_again() {
    let mut profile = Profile::new();
    profile
        .keep(json!("none"), "a", profile.cached("photo.jpg"))
        .unwrap();
    let file = profile.files("a").unwrap().remove(0);
    // Read and written back: the same file, and nothing copied.
    profile
        .keep(json!("none"), "a", Source::Kept(file.clone()))
        .unwrap();
    assert_eq!(profile.on_disk().len(), 1);
    profile
        .keep(json!("none"), "b", Source::Kept(file.clone()))
        .unwrap();
    assert_eq!(profile.folder.files().bytes_of(PLUGIN), 7, "counted once");
    profile.check();

    profile.delete("a", json!("none"));
    profile.delete("b", json!("none"));
    assert_eq!(profile.folder.files().bytes_of(PLUGIN), 0);
    assert_eq!(bytes(&file).unwrap(), b"a photo", "still lent");
    profile
        .keep(json!("none"), "c", Source::Kept(file.clone()))
        .unwrap();
    drop(file);
    profile.check();
    assert_eq!(bytes(&profile.files("c").unwrap()[0]).unwrap(), b"a photo");

    // Without a record it goes with the instance.
    let file = profile.files("c").unwrap().remove(0);
    profile.delete("c", json!("none"));
    assert_eq!(profile.on_disk().len(), 1);
    drop(file);
    assert!(profile.on_disk().is_empty());

    // Or at the next start, when Parlo ended first.
    profile
        .keep(json!("none"), "d", profile.cached("clip.mp4"))
        .unwrap();
    let file = profile.files("d").unwrap().remove(0);
    profile.delete("d", json!("none"));
    std::mem::forget(file);
    profile.restart();
    profile.check();
    assert!(profile.on_disk().is_empty());
}

#[test]
fn a_file_of_the_users_is_copied_and_theirs_stays_theirs() {
    let profile = Profile::new();
    let theirs = profile.root.path().join("clip.mp4");
    profile
        .keep(json!("none"), "k", Source::Users(theirs.clone()))
        .unwrap();
    std::fs::write(&theirs, "edited since").unwrap();
    let kept = profile.files("k").unwrap().remove(0);
    assert_eq!(bytes(&kept).unwrap(), b"a longer clip");
    drop(kept);
    profile.delete("k", json!("none"));
    assert!(theirs.exists() && profile.on_disk().is_empty());
}

#[test]
fn a_file_moves_from_one_account_to_the_app_as_one_of_its_own() {
    let profile = Profile::new();
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    let app = Connection::open_in_memory().unwrap();
    let folder = Folder::new(
        profile.root.path().join("app"),
        profile.folder.files().clone(),
    );
    // What was read is the last that holds it when it moves.
    let kept = profile.files("k").unwrap().remove(0);
    profile.delete("k", json!("none"));
    let staged = folder
        .stage([("id".to_owned(), Source::Kept(kept), About::default())])
        .unwrap();
    let store = Store {
        account: None,
        connection: &app,
        folder: &folder,
    };
    let put = ops(json!([{"op": "put", "key": "k", "value": 1, "blobs": {"b": "id"}}]));
    store::batch(store, &writer(None), &put, staged).unwrap();
    assert!(profile.on_disk().is_empty());
    let listed = store::list(&[store], PLUGIN, &Query::default(), |_, _| true).unwrap();
    assert_eq!(bytes(&listed.records[0].files[0].1).unwrap(), b"a photo");
    assert_eq!(
        profile.folder.files().bytes_of(PLUGIN),
        7,
        "in both together"
    );
}

#[test]
fn past_the_limit_a_batch_is_full_and_writes_nothing() {
    let profile = Profile::new();
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    // As if it were large.
    let grow = |bytes: i64| {
        profile
            .connection
            .execute("UPDATE plugin_record_files SET size = ?1", [bytes])
            .unwrap();
        profile.folder.sweep(&profile.connection).unwrap();
    };
    grow(BYTES_KEPT - 10);
    let error = profile
        .keep(json!("none"), "l", profile.cached("clip.mp4"))
        .unwrap_err();
    assert_eq!(error.code, code::FULL);
    assert_eq!(error.detail, Some(json!({"limit": BYTES_KEPT})));
    assert_eq!(profile.files("l"), None);
    assert_eq!(profile.on_disk().len(), 1);
    assert_eq!(profile.folder.files().bytes_of(PLUGIN), BYTES_KEPT - 10);
    // The seven bytes of the photo still fit, another plugin has its own room,
    // and the files of another account count too.
    profile
        .keep(json!("none"), "l", profile.cached("photo.jpg"))
        .unwrap();
    let other = Folder::new(
        profile.root.path().join("2"),
        profile.folder.files().clone(),
    );
    let second = archive();
    let store = Store {
        account: Some("2"),
        connection: &second,
        folder: &other,
    };
    let write = |plugin: &'static str| {
        let clip = profile.cached("clip.mp4");
        let staged = other
            .stage([("id".to_owned(), clip, About::default())])
            .unwrap();
        let put = json!([
            {"op": "put", "account": "2", "key": "k", "value": 1, "blobs": {"b": "id"}}
        ]);
        let writer = Writer {
            plugin,
            began: None,
        };
        store::batch(store, &writer, &ops(put), staged).map_err(super::error)
    };
    assert_eq!(write(PLUGIN).unwrap_err().code, code::FULL);
    write("acme.other").unwrap();
    // One over the limit can still make room, bit by bit.
    grow(BYTES_KEPT + 100);
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    // Nor does a file that never fits get copied first.
    let huge = profile.root.path().join("huge");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(BYTES_KEPT as u64 + 1)
        .unwrap();
    let error = profile
        .keep(json!("none"), "h", Source::Ours(huge))
        .unwrap_err();
    assert_eq!(error.code, code::FULL);
}

#[test]
fn a_chat_cleared_while_a_blob_is_written_keeps_nothing_of_it() {
    let mut profile = Profile::new();
    for whole in [false, true] {
        let began = lifecycle::began();
        let connection = &profile.connection;
        let late = profile.keep_since(
            of_chat(ANA),
            "late",
            profile.cached("photo.jpg"),
            Some(began),
            || {
                remove_chat(connection, ANA, 15, whole);
                match whole {
                    true => lifecycle::chat_deleted(connection, ANA).unwrap(),
                    false => lifecycle::chat_cleared(connection, ANA).unwrap(),
                }
                assert_eq!(profile.on_disk().len(), 1, "it is on its way");
            },
        );
        assert_eq!(late.unwrap_err().code, code::GONE);
        assert!(profile.on_disk().is_empty());
        profile.check();
    }
    // Cleared after it: the file goes when the worker tidies, or at the next
    // start.
    for start in [false, true] {
        profile
            .keep(of_chat(BIA), "note", profile.cached("photo.jpg"))
            .unwrap();
        lifecycle::chat_cleared(&profile.connection, BIA).unwrap();
        assert_eq!(profile.on_disk().len(), 1);
        match start {
            true => profile.restart(),
            false => profile.folder.tidy(&profile.connection).unwrap(),
        }
        profile.check();
        assert!(profile.on_disk().is_empty());
    }
}

#[test]
fn a_file_follows_its_chat_to_the_number() {
    let profile = Profile::new();
    add_chat(&profile.connection, ANA_LID);
    profile
        .keep(of_chat(ANA_LID), "k", profile.cached("photo.jpg"))
        .unwrap();
    profile
        .keep(of_chat(ANA), "k", profile.cached("clip.mp4"))
        .unwrap();
    profile
        .keep(of_chat(ANA_LID), "other", profile.cached("photo.jpg"))
        .unwrap();
    map_lid(&profile.connection, true);
    lifecycle::chat_merged(&profile.connection, ANA_LID, ANA).unwrap();
    lifecycle::settle(&profile.connection);
    profile.folder.tidy(&profile.connection).unwrap();
    profile.check();
    // The one written last stays, with its file.
    let kept = |key| bytes(&profile.files(key).unwrap()[0]).unwrap();
    assert_eq!(kept("k"), b"a longer clip");
    assert_eq!(kept("other"), b"a photo");
    assert_eq!(profile.on_disk().len(), 2);
}

#[test]
fn unlinking_or_removing_the_plugin_takes_the_files() {
    let profile = Profile::new();
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    forget_plugin(&profile.connection, PLUGIN).unwrap();
    profile.folder.tidy(&profile.connection).unwrap();
    profile.check();
    assert!(profile.on_disk().is_empty());

    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    drop_files(&profile.connection, PLUGIN).unwrap();
    profile.folder.tidy(&profile.connection).unwrap();
    assert!(profile.on_disk().is_empty());
    assert_eq!(profile.files("k").unwrap(), [], "the record stays");

    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    let lent = profile.files("k").unwrap();
    lifecycle::account_unlinked(&profile.connection).unwrap();
    profile.folder.empty().unwrap();
    assert!(!profile.root.path().join("records").exists());
    assert_eq!(profile.folder.files().bytes_of(PLUGIN), 0);
    drop(lent);
    // An unlink by another program leaves the files, until this one opens.
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    profile.connection.execute("DELETE FROM meta", []).unwrap();
    assert_eq!(lifecycle::open(&profile.connection).unwrap(), Opened::Wiped);
    profile.folder.sweep(&profile.connection).unwrap();
    assert!(profile.on_disk().is_empty());
}

#[test]
fn tables_that_cannot_be_read_cost_no_file() {
    let profile = Profile::new();
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    profile
        .connection
        .execute_batch("CREATE TEMP TABLE plugin_off (off)")
        .unwrap();
    profile.folder.sweep(&profile.connection).unwrap_err();
    assert_eq!(profile.on_disk().len(), 1);
}

#[test]
fn a_file_the_disk_lost_leaves_the_record_without_it() {
    let mut profile = Profile::new();
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    let path = profile.files("k").unwrap()[0].path();
    std::fs::remove_file(path).unwrap();
    profile.restart();
    profile.check();
    assert_eq!(profile.files("k").unwrap(), []);
}

#[test]
fn a_folder_swept_while_a_batch_was_under_way_refuses_it() {
    let profile = Profile::new();
    let sweep = || profile.folder.sweep(&profile.connection).unwrap();
    let photo = profile.cached("photo.jpg");
    let error = profile
        .keep_since(json!("none"), "k", photo, None, sweep)
        .unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.retryable),
        (code::UNAVAILABLE, true)
    );
    assert_eq!(profile.files("k"), None);
}

/// A record with a file replaced by one with another, then deleted, with the
/// chat of a second one cleared in between: killed after each step in turn.
#[test]
fn a_kill_between_any_two_steps_leaves_no_file_too_many_and_none_too_few() {
    let mut steps = 0;
    loop {
        let mut profile = Profile::new();
        profile
            .keep(of_chat(BIA), "b", profile.cached("photo.jpg"))
            .unwrap();
        fuse::light(steps);
        let first = profile.keep(of_chat(ANA), "k", profile.cached("photo.jpg"));
        let second = profile.keep(of_chat(ANA), "k", profile.cached("clip.mp4"));
        let staged = profile.folder.stage([(
            "id".to_owned(),
            profile.cached("clip.mp4"),
            About::default(),
        )]);
        drop(staged);
        connection_clears(&profile.connection);
        lifecycle::settle(&profile.connection);
        let _ = profile.folder.tidy(&profile.connection);
        let killed = fuse::remove();
        profile.restart();
        profile.check();
        assert_eq!(profile.files("b"), None, "after {steps} steps");
        let kept = profile.files("k").map(|files| bytes(&files[0]).unwrap());
        let written: Option<&[u8]> = match (first, second) {
            (_, Ok(())) => Some(b"a longer clip"),
            (Ok(()), _) => Some(b"a photo"),
            _ => None,
        };
        assert_eq!(kept.as_deref(), written, "after {steps} steps");
        if !killed {
            break;
        }
        steps += 1;
    }
    assert!(steps >= 14, "{steps}");
}

/// What the user does goes through, whatever happens to the plugin data.
fn connection_clears(connection: &Connection) {
    lifecycle::chat_cleared(connection, BIA).unwrap();
}

#[test]
fn a_blob_id_is_good_for_the_instance_it_was_given_to() {
    let profile = Profile::new();
    profile
        .keep(json!("none"), "k", profile.cached("photo.jpg"))
        .unwrap();
    let blobs = Blobs::default();
    let read = |instance| {
        let query = Query::default();
        let listed = store::list(&[profile.store()], PLUGIN, &query, |_, _| true).unwrap();
        let page = listed.told(|file| blobs.give(instance, Blob::Kept(file)));
        page.records[0].blobs["b"].clone()
    };
    let id = read(1);
    assert_eq!(read(1), id);
    assert_ne!(read(2), id);
    assert!(blobs.get(1, &id).is_some() && blobs.get(2, &id).is_none());
    // A batch that names it with no blob of the instance is refused.
    let put = ops(json!([
        {"op": "put", "account": "1", "key": "l", "value": 1, "blobs": {"b": id}}
    ]));
    let error = batch(profile.store(), &writer(None), &put).unwrap_err();
    assert_eq!(error.code, code::GONE);

    profile.delete("k", json!("none"));
    blobs.ended(2);
    assert_eq!(profile.on_disk().len(), 1);
    blobs.ended(1);
    assert!(profile.on_disk().is_empty() && blobs.get(1, &id).is_none());
}

#[test]
fn a_record_has_few_files_and_their_names_are_short() {
    let profile = Profile::new();
    let put = |blobs: Value| {
        let photo = profile.cached("photo.jpg");
        let staged = profile
            .folder
            .stage([("id".to_owned(), photo, About::default())])
            .unwrap();
        let put = ops(json!([
            {"op": "put", "account": "1", "key": "k", "value": 1, "blobs": blobs}
        ]));
        store::batch(profile.store(), &writer(None), &put, staged).map_err(error)
    };
    let names = |count: usize| (0..count).map(|n| (n.to_string(), json!("id"))).collect();
    put(Value::Object(names(16))).unwrap();
    assert_eq!(profile.on_disk().len(), 1, "one file under each name");
    profile.check();
    for refused in [
        Value::Object(names(17)),
        json!({"": "id"}),
        json!({"x".repeat(65): "id"}),
    ] {
        assert_eq!(put(refused).unwrap_err().code, code::INVALID_PARAMS);
    }
    assert_eq!(profile.on_disk().len(), 1);
    let gone = profile.folder.stage([(
        "id".to_owned(),
        Source::Ours(Path::new("no/such/file").to_owned()),
        About::default(),
    )]);
    assert_eq!(gone.unwrap_err().code, code::GONE);
}
