//! Parlo is killed between any two things that reach the disk or the plugin.
//! Each time the whole folder is copied, as the kill would leave it, and Parlo
//! starts again there.

use super::*;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else if entry.path().extension().is_none_or(|end| end != "db-shm") {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// Runs `story` on a prepared world and answers the folders its kills leave.
fn kills(
    folder: &TempDir,
    prepare: impl FnOnce(&mut World),
    story: impl FnOnce(&mut World),
) -> Vec<TempDir> {
    let home = folder.path().join("home");
    let mut world = World::new(&home);
    prepare(&mut world);
    let left = Rc::new(RefCell::new(Vec::new()));
    let (into, from) = (Rc::clone(&left), home);
    let kill = move || {
        let to = tempfile::tempdir().unwrap();
        copy(&from, to.path());
        into.borrow_mut().push(to);
    };
    kill();
    HOOK.set(Some(Rc::new(kill)));
    story(&mut world);
    HOOK.set(None);
    drop(world);
    left.take()
}

/// The cached paths in a copied archive are those of the original.
fn reopen(folder: &Path, home: &Path) -> World {
    let archive = plugin_fixture(&folder.join("archive.db")).unwrap();
    let from = serde_json::to_string(&home.to_string_lossy()).unwrap();
    let to = serde_json::to_string(&folder.to_string_lossy()).unwrap();
    let (from, to) = (from.trim_matches('"'), to.trim_matches('"'));
    let connection = archive.plugin_data();
    connection
        .execute(
            "UPDATE messages SET content = replace(content, ?1, ?2)",
            [from, to],
        )
        .unwrap();
    let plain = [home.to_string_lossy(), folder.to_string_lossy()];
    connection
        .execute(
            "UPDATE plugin_changes SET path = replace(path, ?1, ?2)",
            plain.clone(),
        )
        .unwrap();
    connection
        .execute(
            "UPDATE records SET file = replace(file, ?1, ?2), picture = replace(picture, ?1, ?2)",
            plain,
        )
        .unwrap();
    drop(archive);
    World::new(folder)
}

fn check_photo(world: &World) {
    let kept: Vec<(String, String, String)> = world
        .archive
        .plugin_data()
        .prepare("SELECT message, file, picture FROM records")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_>>()
        .unwrap();
    assert_eq!(kept.len(), 1, "kept once");
    assert_eq!(std::fs::read(&kept[0].1).unwrap(), b"photo");
    assert_eq!(std::fs::read(&kept[0].2).unwrap(), PICTURE);
    assert!(
        world.held().is_empty(),
        "nothing is left in the log's folder"
    );
    assert_eq!(
        std::fs::read_dir(world.folder.join("cache"))
            .unwrap()
            .count(),
        0,
        "nor in the cache"
    );
    assert_eq!(world.open_entries(), 0);
}

fn a_photo(world: &mut World) {
    let file = world.cached("p.jpg", b"photo");
    let mut row = message(ANA, "p", photo(Some("x"), Some(&file)));
    row.thumbnail = Some(PICTURE.to_vec());
    world.insert(&row);
}

/// The story of the specification, section 7.
#[test]
fn a_photo_deleted_for_everyone_is_kept_once_whenever_parlo_is_killed() {
    let folder = temporary();
    let home = folder.path().join("home");
    let left = kills(&folder, a_photo, |world| {
        world.revoke_here(ANA, "p");
        world.work();
    });
    assert!(left.len() > 10, "{} kills", left.len());
    let (mut again, mut deleted) = (0, 0);
    for left in &left {
        let mut world = reopen(left.path(), &home);
        let row = world.archive.message(ANA, "p").unwrap().unwrap();
        if row.content != Here::Revoked {
            // The deletion comes again from the phone.
            again += 1;
            assert_eq!(world.open_entries(), 0);
            world.revoke_here(ANA, "p");
        } else {
            deleted += 1;
        }
        world.work();
        check_photo(&world);
    }
    assert!(again > 0 && deleted > 0);
}

/// `start_revoke`, which upstream leaves as deleted when it is killed.
#[test]
fn so_is_one_deleted_here() {
    let folder = temporary();
    let home = folder.path().join("home");
    let left = kills(&folder, a_photo, |world| {
        let pending = world.start_revoke(ANA, "p");
        world.accept(ANA, pending);
        world.work();
    });
    for left in &left {
        let mut world = reopen(left.path(), &home);
        let row = world.archive.message(ANA, "p").unwrap().unwrap();
        if row.content != Here::Revoked {
            let pending = world.start_revoke(ANA, "p");
            world.accept(ANA, pending);
        }
        world.work();
        check_photo(&world);
    }
}

#[test]
fn a_batch_is_there_whole_or_not_at_all_and_each_change_once() {
    let folder = temporary();
    let home = folder.path().join("home");
    let batch = |world: &mut World| {
        world.archive.begin_batch().unwrap();
        world.edit(ANA, "a", &Here::text("two"));
        world.edit(ANA, "a", &Here::text("three"));
        world.revoke_here(ANA, "p");
        world.close_batch();
    };
    let left = kills(
        &folder,
        |world| {
            a_photo(world);
            world.insert(&text(ANA, "a", "one"));
        },
        |world| {
            batch(world);
            world.work();
        },
    );
    for left in &left {
        let mut world = reopen(left.path(), &home);
        let row = world.archive.message(ANA, "a").unwrap().unwrap();
        if row.content == Here::text("one") {
            assert_eq!(world.count("SELECT count(*) FROM plugin_changes"), 0);
            batch(&mut world);
        } else {
            assert_eq!(row.content, Here::text("three"), "never half of it");
        }
        world.work();
        let kept = world.kept();
        let texts: Vec<_> = kept.iter().map(|kept| kept.2.as_str()).collect();
        assert_eq!(texts, ["one", "two", "x"]);
        assert!(world.held().is_empty());
    }
}

/// A kill while the setting is turned off: the app's database says so already,
/// this archive may not.
#[test]
fn what_was_turned_off_never_comes_back() {
    let folder = temporary();
    let home = folder.path().join("home");
    let left = kills(
        &folder,
        |world| {
            a_photo(world);
            world.revoke_here(ANA, "p");
        },
        |world| {
            world.pump();
            world.listen(Listeners::Nobody);
            world.pump();
            world.answer(HISTORY, 1, Outcome::Handled);
        },
    );
    for left in &left {
        drop(reopen(left.path(), &home));
        let mut world = World::unknown(left.path());
        assert_eq!(world.next(), None);
        world.listen(Listeners::Nobody);
        world.listen(everyone(&[HISTORY]));
        assert_eq!(world.next(), None);
        assert!(world.held().is_empty());
    }
}

/// An entry that takes Parlo down with it is not the first of every start.
#[test]
fn one_that_kills_parlo_ends_up_behind_the_others() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    for id in ["bad", "good"] {
        world.insert(&text(ANA, id, "one"));
        world.edit(ANA, id, &Here::text("two"));
    }
    for _ in 0..TRIES {
        assert_eq!(world.next().unwrap().change.message, "bad");
        drop(world);
        world = World::new(folder.path());
    }
    let all: Vec<_> = world
        .all()
        .into_iter()
        .map(|change| change.message)
        .collect();
    assert_eq!(all, ["good", "bad"]);
}
