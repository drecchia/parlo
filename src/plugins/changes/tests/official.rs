//! The archive between two starts of Parlo, in the hands of a program that
//! knows nothing of the log: upstream's own code over the same file, and a plain
//! SQLite with none of our functions.

use rusqlite::Connection;

use super::*;

fn schema(connection: &Connection) -> Vec<(String, Option<String>)> {
    connection
        .prepare("SELECT name, sql FROM sqlite_master WHERE name NOT GLOB 'plugin_*' AND name <> 'records' AND tbl_name NOT GLOB 'plugin_*' AND tbl_name <> 'records' ORDER BY name")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_>>()
        .unwrap()
}

#[test]
fn official_zapfast_opens_and_uses_the_archive_after() {
    let folder = temporary();
    let path = folder.path().join("archive.db");
    let mut world = World::new(folder.path());
    let file = world.cached("p.jpg", b"photo");
    for id in ["gone", "stays", "changed"] {
        world.insert(&text(ANA, id, "one"));
        world.edit(ANA, id, &Here::text("two"));
    }
    world.insert(&message(LID, "moved", photo(None, Some(&file))));
    world.revoke_here(LID, "moved");
    let pending = world.start_revoke(ANA, "stays");
    drop(pending);
    drop(world);

    // Nothing of ours but tables nobody else reads.
    let fresh = folder.path().join("fresh.db");
    drop(plugin_fixture(&fresh).unwrap());
    let plain = Connection::open(&path).unwrap();
    assert_eq!(schema(&plain), schema(&Connection::open(&fresh).unwrap()));
    let ours: i64 = plain
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type IN ('trigger', 'view') AND sql GLOB '*plugin_*'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(ours, 0);
    // Without the function a trigger of ours would call.
    plain
        .execute("UPDATE messages SET content = content || ' '", [])
        .unwrap();
    let sound: String = plain
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sound, "ok");
    drop(plain);

    let official = plugin_fixture(&path).unwrap();
    official
        .set_edited_content(ANA, "changed", &Here::text("three"), &[])
        .unwrap();
    official.delete_message(ANA, "gone").unwrap();
    official.put_lid("71", "15550000071").unwrap();
    official
        .insert_message(&text(ANA, "new", "hi"), None)
        .unwrap();
    assert_eq!(official.search_messages("three", 5).unwrap().len(), 1);
    drop(official);

    // Back in Parlo: entries of what is gone are gone, the others followed.
    let mut world = World::new(folder.path());
    let all = world.all();
    let told: Vec<_> = all
        .iter()
        .map(|change| (change.chat.as_str(), change.message.as_str()))
        .collect();
    assert_eq!(
        told,
        [
            (ANA, "stays"),
            (ANA, "changed"),
            (NUMBER, "moved"),
            (ANA, "stays")
        ]
    );
    assert!(matches!(all[2].now, Changed::Revoked { file: Some(_), .. }));
    // Nobody saw what official ZapFast changed, so nobody makes it up.
    assert_eq!(edits(&all[1..2]), pairs(&[("one", "two")]));
    let seqs: BTreeSet<_> = all.iter().map(|change| change.seq).collect();
    assert_eq!(seqs.len(), 4);
}

/// Official ZapFast unlinked the account: `data::lifecycle::open` finds no
/// marker and drops the tables, before the log opens.
#[test]
fn an_account_unlinked_there_starts_empty_here() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    let file = world.cached("p.jpg", b"photo");
    world.insert(&message(ANA, "p", photo(None, Some(&file))));
    world.revoke_here(ANA, "p");
    drop(world);
    let official = plugin_fixture(&folder.path().join("archive.db")).unwrap();
    official.clear().unwrap();
    official
        .plugin_data()
        .execute_batch("DROP TABLE plugin_changes; DROP TABLE plugin_change_log")
        .unwrap();
    drop(official);
    let mut world = World::new(folder.path());
    assert_eq!(world.all(), []);
    assert!(world.held().is_empty());
}
