//! What makes an entry and what does not, and what takes one out.

use super::*;

#[test]
fn an_edit_of_the_text_or_the_caption_is_an_entry() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.insert(&text(ANA, "a", "one"));
    world.insert(&message(ANA, "b", photo(Some("old"), None)));
    world.insert(&message(ANA, "c", photo(None, None)));
    let mut mine = text(ANA, "d", "mine");
    mine.from_me = true;
    world.insert(&mine);
    world.edit(ANA, "a", &Here::text("two"));
    world.edit(ANA, "b", &photo(Some("new"), None));
    world.edit(ANA, "c", &photo(Some("now there is one"), None));
    world.edit(ANA, "d", &Here::text("mine, better"));
    let all = world.all();
    assert_eq!(
        all.iter().map(|change| change.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    assert_eq!(all[2].previous, content::content(&photo(None, None)));
    assert_eq!(
        all.iter().map(|change| change.from_me).collect::<Vec<_>>(),
        [false, false, false, true]
    );
    let change = all[0].clone();
    assert_eq!(
        serde_json::to_value(change.event("1", |_, _| unreachable!())).unwrap(),
        json!({
            "event": "message.edited@1", "seq": 1, "at": 1_795_000_000_000_i64,
            "ref": {"account": "1", "chat": ANA, "id": "a"}, "from-me": false,
            "previous": {"kind": "text", "text": "one"}, "current": {"kind": "text", "text": "two"}
        })
    );
}

/// Everything upstream writes to a message that is no edit of the sender's.
#[test]
fn nothing_else_is() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    let archive = &world.archive;
    let file = world.cached("p.jpg", b"photo");
    // A new message, also one that arrives edited or deleted.
    let mut row = message(ANA, "p", photo(Some("at the beach"), None));
    row.edited = true;
    world.insert(&row);
    let mut late = message(ANA, "late", Here::Revoked);
    world.insert(&late);
    late.content = Here::Revoked;
    world.insert(&late);
    // A download, an emptied cache, a motion clip.
    archive.set_media_path(ANA, "p", &file).unwrap();
    archive.clear_media_path(ANA, "p").unwrap();
    archive.put_motion_clip(ANA, "p", ANA, &[1]).unwrap();
    // Statuses, reactions, a replay of the same message.
    archive
        .set_status(ANA, "p", model::Delivery::Read, 5)
        .unwrap();
    archive.set_reaction(ANA, "p", ANA, false, "x").unwrap();
    world.insert(&row);
    // An edit to the same text, and one of a message that is not here.
    world.edit(ANA, "p", &photo(Some("at the beach"), None));
    assert!(!world.edit(ANA, "nobody", &Here::text("x")));
    // A new version of Parlo that reads the original better.
    world.insert(&message(
        ANA,
        "u",
        stored(json!({"kind": "unsupported", "what": "event"})),
    ));
    archive
        .set_derived(ANA, "u", &Here::text("An event"), &[], None, false)
        .unwrap();
    world.insert(&text(ANA, "d", "cut sho"));
    archive
        .set_derived(ANA, "d", &Here::text("cut short"), &[], None, false)
        .unwrap();
    // A placeholder that was filled in, and by an edited message.
    world.insert(&message(
        ANA,
        "w",
        stored(json!({"kind": "unsupported", "what": "message"})),
    ));
    let mut opened = text(ANA, "w", "opened");
    opened.edited = true;
    world.insert(&opened);
    // An edit after a deletion changes nothing.
    assert!(!world.edit(ANA, "late", &Here::text("too late")));
    // What no build of ours can read, and what is no text at all.
    // Upstream's own indexes refuse some of it: the log refuses nothing more.
    let bare = plugin_fixture(&folder.path().join("bare.db")).unwrap();
    bare.insert_message(&text(ANA, "d", "x"), None).unwrap();
    for odd in ["'{\"kind\":\"later\"}'", "x'00'", "'{'", "''", "7"] {
        let written = [archive, &bare].map(|archive| {
            let sql = format!("UPDATE messages SET content = {odd}, edited = 1 WHERE id = 'd'");
            archive.plugin_data().execute(&sql, []).is_ok()
        });
        assert_eq!(written[0], written[1], "{odd}");
    }
    assert_eq!(world.all(), []);
    assert_eq!(world.count("SELECT count(*) FROM plugin_changes"), 0);
    assert_eq!(world.count("SELECT next FROM plugin_change_log"), 1);
}

#[test]
fn a_deletion_for_everyone_is_an_entry_whole_ours_too() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    let contents = [
        Here::text("secret"),
        stored(json!({"kind": "poll", "question": "When?", "options": ["Now"]})),
        stored(json!({"kind": "contact", "display_name": "Ada", "vcard": "BEGIN:VCARD"})),
        stored(json!({"kind": "unsupported", "what": "event"})),
    ];
    for (index, content) in contents.iter().enumerate() {
        let mut row = message(ANA, &format!("m{index}"), content.clone());
        row.from_me = index == 0;
        world.insert(&row);
        world.revoke_here(ANA, &row.id);
        // The phone says it again.
        world.revoke_here(ANA, &row.id);
    }
    let all = world.all();
    assert_eq!(all.len(), contents.len());
    for (change, content) in all.iter().zip(&contents) {
        assert_eq!(change.previous, super::content::content(content));
        assert!(matches!(
            change.now,
            Changed::Revoked {
                file: None,
                thumbnail: None
            }
        ));
    }
    assert!(all[0].from_me);
}

#[test]
fn a_deleted_photo_comes_with_its_file_and_its_preview() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    let file = world.cached("p.jpg", b"photo");
    let mut row = message(ANA, "p", photo(None, Some(&file)));
    row.thumbnail = Some(PICTURE.to_vec());
    world.insert(&row);
    world.revoke_here(ANA, "p");
    assert!(!file.exists(), "the cache let go of it");
    let delivery = world.next().unwrap();
    let Changed::Revoked {
        file: Some(own),
        thumbnail: Some(preview),
    } = delivery.change.now.clone()
    else {
        panic!("{delivery:?}")
    };
    assert_eq!(std::fs::read(&own).unwrap(), b"photo");
    assert_eq!(std::fs::read(preview).unwrap(), PICTURE);
    let mut given = 0;
    let event = serde_json::to_value(delivery.change.event("1", |_, _| {
        given += 1;
        format!("b{given}")
    }))
    .unwrap();
    assert_eq!(event["event"], "message.revoked@1");
    assert_eq!(event["blobs"], json!({"file": "b1", "thumbnail": "b2"}));
    assert_eq!(event["previous"]["here"], true);
    world.answer(HISTORY, 1, Outcome::Handled);
    assert!(world.held().is_empty());
}

#[test]
fn a_file_is_only_there_if_it_was_and_another_message_keeps_its_own() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.insert(&message(ANA, "never", photo(None, None)));
    let gone = folder.path().join("cache/gone.jpg");
    world.insert(&message(ANA, "gone", photo(None, Some(&gone))));
    let shared = world.cached("shared.jpg", b"photo");
    world.insert(&message(ANA, "one", photo(None, Some(&shared))));
    world.insert(&message(ANA, "two", photo(None, Some(&shared))));
    // The user's own file, which they may write to later.
    let own = folder.path().join("report.jpg");
    std::fs::write(&own, b"draft").unwrap();
    world.insert(&message(ANA, "own", photo(None, Some(&own))));
    for id in ["never", "gone", "one", "own"] {
        world.revoke_here(ANA, id);
    }
    assert!(shared.exists());
    let mut files = Vec::new();
    while let Some(delivery) = world.next() {
        let Changed::Revoked { file, .. } = &delivery.change.now else {
            panic!()
        };
        std::fs::write(&own, b"final").unwrap();
        files.push(file.as_ref().map(|file| std::fs::read(file).unwrap()));
        let here = serde_json::to_value(&delivery.change.previous).unwrap()["here"].clone();
        assert_eq!(here, file.is_some());
        world.answer(HISTORY, delivery.change.seq, Outcome::Handled);
    }
    assert_eq!(
        files,
        [None, None, Some(b"photo".to_vec()), Some(b"draft".to_vec())]
    );
    assert_eq!(std::fs::read(&shared).unwrap(), b"photo");
    assert_eq!(std::fs::read(&own).unwrap(), b"final");
}

#[test]
fn a_deletion_made_here_counts_once_whatsapp_accepted_it() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    let file = world.cached("p.jpg", b"photo");
    world.insert(&message(ANA, "p", photo(None, Some(&file))));
    world.insert(&text(ANA, "t", "one"));
    // Refused: the message is back, and nothing happened.
    let pending = world.start_revoke(ANA, "p");
    assert_eq!(world.next(), None);
    world.refuse(ANA, pending);
    assert_eq!(world.next(), None);
    assert_eq!(world.open_entries(), 0);
    assert!(file.exists());
    // Accepted, after something else changed: that comes first.
    let pending = world.start_revoke(ANA, "p");
    world.edit(ANA, "t", &Here::text("two"));
    world.accept(ANA, pending);
    let all = world.all();
    assert_eq!(all[0].message, "t");
    assert_eq!(all[1].message, "p");
    assert!(all[0].seq < all[1].seq);
    assert!(matches!(all[1].now, Changed::Revoked { file: Some(_), .. }));
    assert!(!file.exists());
}

#[test]
fn a_batch_keeps_its_order_and_one_that_rolls_back_leaves_nothing() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.insert(&text(ANA, "a", "one"));
    let file = world.cached("p.jpg", b"photo");
    world.insert(&message(ANA, "p", photo(None, Some(&file))));
    world.archive.begin_batch().unwrap();
    world.edit(ANA, "a", &Here::text("two"));
    world.edit(ANA, "a", &Here::text("three"));
    world.revoke_here(ANA, "p");
    assert_eq!(world.next(), None, "nothing leaves an open batch");
    assert!(file.exists());
    world.close_batch();
    assert!(!file.exists());
    let all = world.all();
    assert_eq!(edits(&all), pairs(&[("one", "two"), ("two", "three")]));
    assert_eq!(all.len(), 3);

    let connection = world.archive.plugin_data();
    connection.execute_batch("BEGIN").unwrap();
    world.edit(ANA, "a", &Here::text("never"));
    world
        .archive
        .plugin_data()
        .execute_batch("ROLLBACK")
        .unwrap();
    assert_eq!(world.all(), []);
    // The number of what rolled back is free again: nobody saw it.
    world.edit(ANA, "a", &Here::text("four"));
    assert_eq!(world.all()[0].seq, 4);
}

#[test]
fn history_that_replaces_a_message_is_a_change_like_any() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.insert(&text(ANA, "a", "one"));
    world.insert(&text(ANA, "b", "here"));
    let mut edited = text(ANA, "a", "two");
    edited.edited = true;
    world.insert(&edited);
    // Filed as deleted in one write with its original, so nothing is awaited.
    world.insert(&message(ANA, "b", Here::Revoked));
    let all = world.all();
    assert_eq!(edits(&all), pairs(&[("one", "two")]));
    assert_eq!(said(&all[1].previous).as_deref(), Some("here"));
}

#[test]
fn a_change_is_asked_about_once() {
    let folder = temporary();
    let world = World::new(folder.path());
    world.insert(&text(ANA, "a", "one"));
    world.edit(ANA, "a", &Here::text("two"));
    assert_eq!(lock(&world.log.shared).asked, 1);
    world
        .archive
        .set_status(ANA, "a", model::Delivery::Read, 1)
        .unwrap();
    world.edit(ANA, "a", &Here::text("two"));
    assert_eq!(lock(&world.log.shared).asked, 1);
}

#[test]
fn only_what_a_plugin_listens_to_is_kept() {
    let folder = temporary();
    let mut world = World::unknown(folder.path());
    let edit = |world: &World, id: &str| {
        world.insert(&text(ANA, id, "one"));
        world.edit(ANA, id, &Here::text("two"));
    };
    // Nobody ever listened: there is not even a table.
    edit(&world, "early");
    assert!(!store::installed(world.archive.plugin_data()).unwrap());
    world.listen(Listeners::Nobody);
    edit(&world, "nobody");
    assert!(!store::installed(world.archive.plugin_data()).unwrap());
    // The facts a condition can ask about.
    let who: Who = Arc::new(|facts| {
        let mut who = Vec::new();
        if facts.what == What::Edited && facts.kind == "text" && facts.has_text && !facts.from_me {
            who.push(HISTORY.to_owned());
        }
        if facts.chat == ANA && facts.what == What::Revoked {
            who.push(OTHER.to_owned());
        }
        who
    });
    world.listen(Listeners::These(who));
    edit(&world, "a");
    world.insert(&message(ANA, "p", photo(Some("x"), None)));
    world.edit(ANA, "p", &photo(Some("y"), None));
    world.revoke_here(ANA, "p");
    world.insert(&text(NUMBER, "n", "x"));
    world.revoke_here(NUMBER, "n");
    let mut who = Vec::new();
    while let Some(delivery) = world.next() {
        who.push((delivery.plugin.clone(), delivery.change.message.clone()));
        world.answer(&delivery.plugin, delivery.change.seq, Outcome::Handled);
    }
    assert_eq!(who, pairs(&[(HISTORY, "a"), (OTHER, "p")]));
}

#[test]
fn what_is_no_longer_listened_to_leaves_in_the_same_transaction() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.listen(everyone(&[HISTORY, OTHER]));
    let file = world.cached("p.jpg", b"photo");
    world.insert(&message(ANA, "p", photo(None, Some(&file))));
    world.revoke_here(ANA, "p");
    world.insert(&text(ANA, "a", "one"));
    world.edit(ANA, "a", &Here::text("two"));
    world.pump();
    assert_eq!(world.out.deliveries.len(), 2);

    // One of the two is turned off, in a transaction that fails.
    let transaction = |world: &mut World, sql: &str| {
        world.archive.plugin_data().execute_batch(sql).unwrap();
    };
    transaction(&mut world, "BEGIN");
    world.listen(everyone(&[OTHER]));
    transaction(&mut world, "ROLLBACK");
    world.listen(everyone(&[HISTORY, OTHER]));
    let turns = "SELECT count(*) FROM plugin_changes, json_each(turns)";
    assert_eq!(world.count(turns), 4);
    transaction(&mut world, "BEGIN");
    world.listen(everyone(&[OTHER]));
    transaction(&mut world, "COMMIT");
    assert_eq!(world.count(turns), 2);

    let mut deliveries = std::mem::take(&mut world.out.deliveries);
    deliveries.retain(|delivery| delivery.plugin == HISTORY);
    let Changed::Revoked {
        file: Some(own), ..
    } = &deliveries[0].change.now
    else {
        panic!()
    };
    world.answer(HISTORY, deliveries[0].change.seq, Outcome::Handled);
    assert_eq!(world.out.deliveries, [], "nothing after the one in flight");
    assert!(own.exists(), "the other still needs it");
    // And the last one.
    world.listen(Listeners::Nobody);
    assert_eq!(world.count("SELECT count(*) FROM plugin_changes"), 0);
    let triggers = "SELECT count(*) FROM sqlite_temp_master WHERE type = 'trigger'";
    assert_eq!(world.count(triggers), 0);
    world.edit(ANA, "a", &Here::text("three"));
    assert_eq!(world.count("SELECT count(*) FROM plugin_changes"), 0);
    // The file stays only for as long as somebody may be reading it.
    world.pump();
    assert!(own.exists());
    world.answer(OTHER, 1, Outcome::Handled);
    assert!(!own.exists());
    // The numbers go on.
    world.listen(everyone(&[HISTORY]));
    world.edit(ANA, "a", &Here::text("four"));
    assert_eq!(world.all()[0].seq, 3);
}

#[test]
fn until_the_listeners_are_known_changes_wait_if_somebody_listened_last() {
    let folder = temporary();
    let world = World::new(folder.path());
    world.insert(&text(ANA, "a", "one"));
    world.insert(&text(NUMBER, "n", "one"));
    drop(world);
    let mut world = World::unknown(folder.path());
    world.edit(ANA, "a", &Here::text("two"));
    world.edit(NUMBER, "n", &Here::text("two"));
    assert_eq!(world.next(), None);
    world.listen(Listeners::These(Arc::new(|facts| {
        (facts.chat == ANA)
            .then(|| HISTORY.to_owned())
            .into_iter()
            .collect()
    })));
    assert_eq!(world.count("SELECT count(*) FROM plugin_changes"), 1);
    assert_eq!(world.all()[0].message, "a");
    // The locks are forgotten for a while.
    world.listen(Listeners::Unknown);
    world.edit(ANA, "a", &Here::text("three"));
    assert_eq!(world.next(), None);
    world.listen(everyone(&[HISTORY]));
    assert_eq!(edits(&world.all()), pairs(&[("two", "three")]));
    // Turned off while another program or a crash kept the log from knowing.
    world.edit(ANA, "a", &Here::text("four"));
    drop(world);
    let mut world = World::unknown(folder.path());
    world.edit(ANA, "a", &Here::text("five"));
    world.listen(Listeners::Nobody);
    assert_eq!(world.count("SELECT count(*) FROM plugin_changes"), 0);
    drop(world);
    let world = World::unknown(folder.path());
    world.edit(ANA, "a", &Here::text("six"));
    assert_eq!(world.count("SELECT count(*) FROM plugin_changes"), 0);
}

#[test]
fn an_entry_that_fails_is_tried_again_then_set_aside_and_holds_nothing_up() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.insert(&text(ANA, "bad", "one"));
    world.insert(&text(ANA, "good", "one"));
    world.edit(ANA, "bad", &Here::text("two"));
    world.edit(ANA, "good", &Here::text("two"));
    for (attempt, wait) in [(0, 1), (1, 5), (2, 0)] {
        let delivery = world.next().unwrap();
        assert_eq!((delivery.change.seq, delivery.attempt), (1, attempt));
        assert_eq!(world.next(), None, "one at a time");
        world.answer(HISTORY, 1, Outcome::Failed);
        // An answer that comes twice counts once.
        world.answer(HISTORY, 1, Outcome::Failed);
        if wait > 0 {
            assert_eq!(world.next(), None);
            assert_eq!(
                world.log.deadline(),
                Some(world.clock + Duration::from_secs(wait))
            );
            world.clock += Duration::from_secs(wait);
        }
    }
    assert_eq!(
        world.out.lines,
        [(HISTORY.to_owned(), Line::Aside { seq: 1 })]
    );
    assert_eq!(world.next().unwrap().change.seq, 2);
    world.answer(HISTORY, 2, Outcome::Handled);
    assert_eq!(world.next(), None);
    // Resume tries it again, and so does the next start, after all others.
    world.log.resume();
    assert_eq!(world.next().unwrap().change.seq, 1);
    drop(world);
    let mut world = World::new(folder.path());
    world.edit(ANA, "good", &Here::text("three"));
    let all = world.all();
    assert_eq!(
        all.iter().map(|change| change.seq).collect::<Vec<_>>(),
        [3, 1]
    );
}

#[test]
fn a_plugin_that_is_stopped_or_suspended_gets_the_rest_when_it_goes_on() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.insert(&text(ANA, "a", "0"));
    for round in 1..9 {
        world.edit(ANA, "a", &Here::text(round.to_string()));
        if round < 6 {
            // Never its fault, however often.
            let delivery = world.next().unwrap();
            assert_eq!((delivery.change.seq, delivery.attempt), (1, 0));
            world.answer(HISTORY, 1, Outcome::NotNow);
            assert_eq!(world.next(), None);
            if round < 5 {
                world.log.resume();
            }
        }
    }
    world.log.resume();
    assert_eq!(world.all().len(), 8, "what changed meanwhile is there");
}

#[test]
fn a_message_that_goes_takes_its_entries_along_at_once() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    let entries = |world: &World| {
        world
            .archive
            .plugin_data()
            .prepare("SELECT message FROM plugin_changes ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<String>>>()
            .unwrap()
    };
    let file = world.cached("p.jpg", b"photo");
    for (index, id) in ["a", "b", "c", "d"].into_iter().enumerate() {
        let mut row = message(ANA, id, photo(Some("one"), Some(&file)));
        row.timestamp = 100 + index as i64;
        world.insert(&row);
    }
    for id in ["a", "b", "c", "d"] {
        world.revoke_here(ANA, id);
    }
    world.insert(&text(NUMBER, "n", "one"));
    world.edit(NUMBER, "n", &Here::text("two"));
    let flying = world.next().unwrap();
    assert_eq!(flying.change.message, "a");
    assert_eq!(world.held().len(), 4);

    world.archive.delete_message(ANA, "b").unwrap();
    assert_eq!(entries(&world), ["a", "c", "d", "n"]);
    // Cleared up to a moment: what is newer stays, as its records do.
    world.archive.clear_chat_through(ANA, 102, true).unwrap();
    assert_eq!(entries(&world), ["d", "n"]);
    world.archive.plugin_data().execute_batch("BEGIN").unwrap();
    world.archive.clear_chat(ANA).unwrap();
    assert_eq!(entries(&world), ["n"]);
    world
        .archive
        .plugin_data()
        .execute_batch("ROLLBACK")
        .unwrap();
    assert_eq!(entries(&world), ["d", "n"]);
    world.archive.delete_chat(ANA).unwrap();
    assert_eq!(entries(&world), ["n"]);
    // Only the file that is being read is still there.
    world.pump();
    assert_eq!(world.held().len(), 1);
    world.answer(HISTORY, flying.change.seq, Outcome::Handled);
    assert!(world.held().is_empty());
    assert_eq!(world.next().unwrap().change.message, "n");
}

#[test]
fn a_starred_message_that_survives_a_clear_keeps_its_entry() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    for id in ["starred", "plain"] {
        world.insert(&text(ANA, id, "one"));
        world.edit(ANA, id, &Here::text("two"));
    }
    world.archive.star(ANA, "starred", 5).unwrap();
    world.archive.clear_chat(ANA).unwrap();
    let all = world.all();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].message, "starred");
}

#[test]
fn a_merged_privacy_id_brings_its_entries_and_its_changes() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    // Only under the privacy id.
    world.insert(&text(LID, "moved", "one"));
    world.edit(LID, "moved", &Here::text("two"));
    // In both: edited there, deleted there, deleted here, the same.
    for chat in [LID, NUMBER] {
        for id in ["edited", "revoked", "kept", "same"] {
            world.insert(&text(chat, id, "one"));
        }
    }
    let connection = world.archive.plugin_data();
    // The other copy changed before anybody listened.
    disarm(connection).unwrap();
    world.edit(LID, "edited", &Here::text("two"));
    world.revoke_here(LID, "revoked");
    world.listen(everyone(&[HISTORY]));
    world.revoke_here(NUMBER, "kept");
    world.archive.put_lid("71", "15550000071").unwrap();

    let all = world.all();
    assert!(all.iter().all(|change| change.chat == NUMBER));
    let told: Vec<_> = all
        .iter()
        .map(|change| {
            (
                change.message.as_str(),
                matches!(change.now, Changed::Edited(_)),
            )
        })
        .collect();
    assert_eq!(told[..2], [("moved", true), ("kept", false)]);
    let merged: BTreeSet<_> = told[2..].iter().copied().collect();
    assert_eq!(
        merged,
        BTreeSet::from([("edited", true), ("revoked", false)])
    );
    assert_eq!(told.len(), 4);
    assert!(
        all.iter()
            .all(|change| said(&change.previous).as_deref() == Some("one"))
    );
}

/// Whether the entry of the other copy was answered or not.
#[test]
fn a_merge_does_not_tell_the_same_change_twice() {
    for answered in [false, true] {
        let folder = temporary();
        let mut world = World::new(folder.path());
        let file = world.cached("p.jpg", b"photo");
        for chat in [LID, NUMBER] {
            world.insert(&text(chat, "edited", "one"));
            world.insert(&message(chat, "revoked", photo(None, Some(&file))));
        }
        world.edit(LID, "edited", &Here::text("two"));
        world.edit(LID, "edited", &Here::text("three"));
        world.revoke_here(LID, "revoked");
        let mut all = if answered { world.all() } else { Vec::new() };
        world.archive.put_lid("71", "15550000071").unwrap();
        all.extend(world.all());
        let texts = edits(&all);
        // The number's copy goes from "one" to "three" at once: the same story.
        assert_eq!(texts, pairs(&[("one", "two"), ("two", "three")]));
        assert_eq!(
            all.len() - texts.len(),
            1,
            "one deletion, answered: {answered}"
        );
        let row = world.archive.message(NUMBER, "edited").unwrap().unwrap();
        assert_eq!(row.content, Here::text("three"));
    }
}

#[test]
fn messages_of_a_broadcast_list_take_their_entries_to_their_sender() {
    const LIST: &str = "1234@broadcast";
    let folder = temporary();
    let mut world = World::new(folder.path());
    for id in ["alone", "both"] {
        let mut row = text(LIST, id, "one");
        row.sender = ANA.into();
        world.insert(&row);
        world.edit(LIST, id, &Here::text("two"));
    }
    world.insert(&text(ANA, "both", "one"));
    world
        .archive
        .adopt_broadcast_list(LIST, &[(ANA.into(), ANA.into(), "Ana".into())])
        .unwrap();
    let all = world.all();
    assert!(all.iter().all(|change| change.chat == ANA));
    assert_eq!(edits(&all), pairs(&[("one", "two"), ("one", "two")]));
}

#[test]
fn the_log_is_bounded() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.insert(&text(ANA, "a", "0"));
    world.archive.begin_batch().unwrap();
    for number in 1..=ENTRIES + 5 {
        world.edit(ANA, "a", &Here::text(number.to_string()));
    }
    world.close_batch();
    let first = world.next().unwrap();
    assert_eq!(first.change.seq, 6);
    assert_eq!(
        world.out.lines,
        [(HISTORY.to_owned(), Line::Dropped { count: 5 })]
    );
    // Bytes: ten entries of 8 MiB, with both texts of an edit.
    world.archive.begin_batch().unwrap();
    for number in 0..20 {
        world.edit(
            ANA,
            "a",
            &Here::text(format!("{number}{}", "x".repeat(4 << 20))),
        );
    }
    world.close_batch();
    world.pump();
    assert_eq!(world.open_entries(), 7);
    // Age, noticed without anything else happening.
    CLOCK.set(clock() + KEPT_FOR + 1);
    world.pump();
    assert_eq!(world.open_entries(), 7);
    world.clock += LOOK;
    world.pump();
    assert_eq!(world.open_entries(), 0);
    // A clock that went back drops nothing.
    CLOCK.set(5);
    world.edit(ANA, "a", &Here::text("back"));
    world.clock += LOOK;
    world.answer(HISTORY, first.change.seq, Outcome::Handled);
    assert_eq!(world.out.deliveries[0].change.at, 5);
}

#[test]
fn an_unlinked_account_leaves_nothing() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    let file = world.cached("p.jpg", b"photo");
    world.insert(&message(ANA, "p", photo(None, Some(&file))));
    world.revoke_here(ANA, "p");
    world.pump();
    assert_eq!(world.held().len(), 1);
    // `data::lifecycle::account_unlinked`, before upstream clears the rest.
    let connection = world.archive.plugin_data();
    disarm(connection).unwrap();
    connection
        .execute_batch("DROP TABLE plugin_changes; DROP TABLE plugin_change_log")
        .unwrap();
    world.log.unlinked();
    world.archive.clear().unwrap();
    assert!(world.held().is_empty());
    // Another number is linked.
    world.insert(&text(ANA, "a", "one"));
    world.edit(ANA, "a", &Here::text("two"));
    world.answer(HISTORY, 1, Outcome::Handled);
    world.out.deliveries.clear();
    assert_eq!(world.next(), None);
    world.listen(everyone(&[HISTORY]));
    world.edit(ANA, "a", &Here::text("three"));
    assert_eq!(edits(&world.all()), pairs(&[("two", "three")]));
}

/// The user's own writes must not fail with it.
#[test]
fn a_damaged_log_is_off_and_costs_the_user_nothing() {
    let folder = temporary();
    let world = World::new(folder.path());
    world.insert(&text(ANA, "a", "one"));
    world.edit(ANA, "a", &Here::text("two"));
    let connection = world.archive.plugin_data();
    let page: i64 = connection
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'plugin_changes'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let size: i64 = connection
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    drop(world);
    let path = folder.path().join("archive.db");
    let mut bytes = std::fs::read(&path).unwrap();
    let start = ((page - 1) * size) as usize;
    bytes[start..start + size as usize].fill(0x5a);
    std::fs::write(&path, bytes).unwrap();
    let mut world = World::unknown(folder.path());
    assert!(world.log.off);
    world.listen(everyone(&[HISTORY]));
    assert!(world.edit(ANA, "a", &Here::text("three")));
    world.revoke_here(ANA, "a");
    assert_eq!(world.next(), None);
}

/// Whether a plugin wants a change is not known for a while: that one waits for
/// it, and nothing else does.
#[test]
fn a_change_nobody_can_say_is_wanted_waits_alone() {
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.listen(everyone(&[HISTORY, OTHER]));
    world.out.unsure = Some((HISTORY, ANA));
    for chat in [ANA, NUMBER] {
        world.insert(&text(chat, "a", "one"));
        world.edit(chat, "a", &Here::text("two"));
    }
    let mut told = BTreeSet::new();
    while let Some(delivery) = world.next() {
        told.insert((delivery.plugin.clone(), delivery.change.seq));
        world.answer(&delivery.plugin, delivery.change.seq, Outcome::Handled);
    }
    let all = [(HISTORY, 2), (OTHER, 1), (OTHER, 2)];
    assert_eq!(told, all.map(|(who, seq)| (who.to_owned(), seq)).into());

    world.out.unsure = None;
    world.listen(everyone(&[HISTORY, OTHER]));
    let left = world.next().unwrap();
    assert_eq!((&*left.plugin, left.change.seq), (HISTORY, 1));
}

/// It is the thread that files messages that looks.
#[test]
fn thousands_nobody_can_say_are_wanted_are_looked_at_once() {
    const MANY: usize = 3_000;
    let folder = temporary();
    let mut world = World::new(folder.path());
    world.out.unsure = Some((HISTORY, ANA));
    world.archive.begin_batch().unwrap();
    for at in 0..MANY {
        let id = at.to_string();
        world.insert(&text(ANA, &id, "one"));
        world.edit(ANA, &id, &Here::text("two"));
    }
    world.archive.end_batch().unwrap();
    ROWS.set(0);
    world.pump();
    assert!(world.out.deliveries.is_empty());
    assert_eq!(ROWS.get(), MANY);
}
