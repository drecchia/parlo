//! The rules one at a time, where a storm would only say that one broke.

use super::*;

fn guards(answerable: bool) -> World {
    let mut guard = hook(GUARD, Stage::Guard, OnError::Park);
    guard.answerable = answerable;
    World::new(vec![guard])
}

fn held(world: &mut World, new: New) -> String {
    match world.accept(new) {
        Ok(Accepted::Held(id)) => id,
        other => panic!("{other:?}"),
    }
}

fn finding(id: &str, level: &str, answer: Option<&str>) -> Value {
    json!({"findings": [{"id": id, "level": level, "text": "Blocked", "answer": answer}]})
}

fn send(world: &mut World, id: &str, accepted: &[(&str, &str)]) -> Result<(), Error> {
    let accepted: Vec<_> = accepted
        .iter()
        .map(|(by, id)| ((*by).to_owned(), (*id).to_owned()))
        .collect();
    world
        .outbox
        .send(&world.db, &mut world.out, id, &accepted, world.now)
}

#[test]
fn a_send_no_hook_covers_writes_nothing() {
    let mut world = World::new(Vec::new());
    assert_eq!(world.accept(text(ANA, "oi")), Ok(Accepted::Pass));
    let tables: i64 = world
        .db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'plugin_ticket%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);
}

#[test]
fn texts_leave_in_the_order_they_were_sent() {
    let mut world = guards(false);
    let first = held(&mut world, text(ANA, "one"));
    let second = held(&mut world, text(ANA, "two"));
    // No hook covers the third, which waits for its turn all the same.
    let hooks = std::mem::take(&mut world.out.hooks);
    let third = held(&mut world, text(ANA, "three"));
    world.out.hooks = hooks;
    let calls: Vec<u64> = world.out.calls.iter().map(|call| call.call).collect();
    world.answer(calls[1], Ok(json!({"findings": []})));
    assert!(world.out.releases.is_empty());
    assert_eq!(world.ticket(&second).state, State::Queued);
    world.answer(calls[0], Ok(finding("rejected", "stop", None)));
    // One that waits for the user delays nothing.
    assert_eq!(world.ticket(&first).state, State::Parked);
    let sent: Vec<&str> = world
        .out
        .releases
        .iter()
        .map(|r| r.ticket.as_str())
        .collect();
    assert_eq!(sent, [second, third]);
}

#[test]
fn what_cannot_be_answered_cannot_be_sent() {
    for level in ["stop", "unchecked"] {
        let mut world = guards(false);
        let id = held(&mut world, text(ANA, "oi"));
        let call = world.out.calls[0].call;
        world.answer(call, Ok(finding("x", level, None)));
        assert!(!world.ticket(&id).can_send());
        assert!(send(&mut world, &id, &[(GUARD, "x")]).is_err());
        assert!(world.out.releases.is_empty());
    }
    let mut world = guards(false);
    let id = held(&mut world, text(ANA, "oi"));
    let call = world.out.calls[0].call;
    world.answer(call, Ok(finding("x", "warn", None)));
    send(&mut world, &id, &[]).unwrap();
    assert_eq!(world.out.releases.len(), 1);
}

#[test]
fn a_guard_that_cannot_check_is_said_and_answered_only_where_settings_allow() {
    for answerable in [false, true] {
        let mut world = guards(answerable);
        let id = held(&mut world, text(ANA, "oi"));
        world.wait(Duration::from_secs(121));
        let finding = &world.ticket(&id).findings[0];
        assert_eq!(
            (finding.by.as_str(), finding.level),
            (HOST, Level::Unchecked)
        );
        assert_eq!(world.ticket(&id).can_send(), answerable);
    }
    let mut world = guards(false);
    world.out.hooks[0].on_error = OnError::Pass;
    held(&mut world, text(ANA, "oi"));
    let mut error = Error::new(code::FAILED, "log");
    error.detail = Some(json!({"reason": "The provider is down"}));
    let call = world.out.calls[0].call;
    world.answer(call, Err(error));
    assert_eq!(world.out.releases.len(), 1);
    assert!(world.out.notices.iter().any(|notice| matches!(notice,
        Notice::Skipped { reason: Some(Label::Text(reason)), .. } if reason == "The provider is down")));
}

#[test]
fn an_accepted_finding_is_not_asked_twice_and_a_new_one_is() {
    let mut world = guards(false);
    let id = held(&mut world, text(ANA, "oi"));
    let call = world.out.calls[0].call;
    world.answer(call, Ok(finding("rude", "stop", Some("Send anyway"))));
    // Old by the time the user answers: the guard looks again.
    world.wait(Duration::from_secs(600));
    assert!(send(&mut world, &id, &[]).is_err());
    send(&mut world, &id, &[(GUARD, "rude")]).unwrap();
    let call = world.out.calls[0].clone();
    assert_eq!(call.accepted, ["rude"]);
    assert_eq!(call.payload("1")["accepted"], json!(["rude"]));
    let both = json!({"findings": [
        {"id": "rude", "level": "stop", "text": "Rude", "answer": "Send anyway"},
        {"id": "secret", "level": "stop", "text": "Secret", "answer": "Send anyway"}]});
    world.answer(call.call, Ok(both));
    let asked: Vec<&str> = world
        .ticket(&id)
        .findings
        .iter()
        .filter(|finding| finding.stops())
        .map(|finding| finding.id.as_str())
        .collect();
    assert_eq!(asked, ["secret"]);
    // Fresh now, so nobody is asked again.
    send(&mut world, &id, &[(GUARD, "secret")]).unwrap();
    assert!(world.out.calls.is_empty());
    let release = world.out.releases.remove(0);
    assert!(world.store(&release, 0));
    let about = world.end(&id, 0, End::Done).unwrap();
    assert_eq!(about.accepted.len(), 2);
    assert_eq!(about.original, None);
}

#[test]
fn a_guard_that_came_since_looks_before_a_fresh_card_is_sent() {
    let mut world = guards(false);
    let id = held(&mut world, text(ANA, "oi"));
    let call = world.out.calls[0].call;
    world.answer(call, Ok(finding("rude", "stop", Some("Send anyway"))));
    let new = hook("parlo.new", Stage::Guard, OnError::Park);
    world.out.hooks.push(new);
    send(&mut world, &id, &[(GUARD, "rude")]).unwrap();
    assert!(world.out.releases.is_empty());
    assert_eq!(world.out.calls.len(), 2);
}

#[test]
fn a_plugin_that_leaves_releases_nothing() {
    let mut world = World::new(vec![
        hook(TRANSLATION, Stage::Transform, OnError::Pass),
        hook(GUARD, Stage::Guard, OnError::Pass),
    ]);
    let id = held(&mut world, text(ANA, "oi"));
    world.out.hooks.remove(0);
    world
        .outbox
        .plugin_gone(&world.db, &mut world.out, TRANSLATION, true, world.now);
    assert!(world.out.releases.is_empty() && world.out.calls.is_empty());
    // The host could not say which text Send would mean.
    assert_eq!(world.ticket(&id).state, State::Parked);
    assert!(!world.ticket(&id).can_send());
}

#[test]
fn a_text_on_its_way_to_the_box_does_not_leave_too() {
    let mut world = guards(false);
    let id = held(&mut world, text(ANA, "oi"));
    let World {
        db,
        outbox,
        out,
        now,
    } = &mut world;
    outbox.edit(db, out, &id, *now).unwrap();
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"findings": []})));
    assert!(world.out.releases.is_empty());
    // The box is in use: it goes on where it was.
    world
        .outbox
        .returned(&world.db, &mut world.out, &id, Err(NoBox::Busy), world.now);
    assert_eq!(world.out.releases.len(), 1);
}

#[test]
fn parts_that_failed_wait_without_those_that_left() {
    let mut world = guards(false);
    let file = |name: &str| PartKind::File {
        path: name.into(),
        document: true,
        view_once: false,
    };
    let id = held(
        &mut world,
        New {
            kind: Kind::Media,
            parts: vec![file("a"), file("b"), file("c")],
            ..text(ANA, "caption")
        },
    );
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"findings": []})));
    let release = world.out.releases.remove(0);
    assert_eq!(release.parts.len(), 3);
    assert!(world.store(&release, 0));
    assert!(world.end(&id, 0, End::Done).is_some());
    world.end(&id, 2, End::Cancelled);
    world.end(&id, 1, End::Failed(Label::from("Could not send b.").into()));
    let ticket = world.ticket(&id);
    assert_eq!(ticket.state, State::Parked);
    assert_eq!(ticket.parts.len(), 1);
    // The caption left with the first file.
    assert!(!ticket.text_left());
    world
        .outbox
        .edit(&world.db, &mut world.out, &id, world.now)
        .unwrap();
    let back = &world.out.offered[0];
    assert_eq!((back.text.as_str(), back.parts.len()), ("", 1));
}

#[test]
fn a_picture_is_kept_before_anyone_looks_and_comes_back_whole() {
    let mut world = guards(false);
    let picture = PartKind::Picture {
        width: 2,
        height: 1,
        view_once: true,
        stored: false,
    };
    let new = New {
        kind: Kind::Media,
        parts: vec![picture],
        ..text(ANA, "")
    };
    let id = held(&mut world, new.clone());
    assert!(world.out.calls.is_empty());
    let World {
        db,
        outbox,
        out,
        now,
    } = &mut world;
    outbox.picture(db, out, &id, 0, Some(&[7, 7]), *now);
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"findings": []})));
    assert!(matches!(&world.out.releases[0].parts[0].1,
        ReleasedPart::Picture { png, view_once: true, .. } if png == &[7, 7]));
    // Killed before its bytes were there: the user is told.
    let id = held(&mut world, new);
    world.restart();
    let ticket = world.ticket(&id);
    assert!(
        ticket
            .findings
            .iter()
            .any(|finding| finding.id == "picture")
    );
    assert!(!ticket.can_send());
}

#[test]
fn unlinking_elsewhere_and_records_of_ended_sends_leave_nothing() {
    let mut world = guards(false);
    let id = held(&mut world, text(ANA, "oi"));
    for ticket in ["", id.as_str(), "ended"] {
        world
            .db
            .execute(
                "INSERT INTO plugin_records (ticket, value) VALUES (?1, '1')",
                [ticket],
            )
            .unwrap();
    }
    let records = |world: &World| -> i64 {
        world
            .db
            .query_row("SELECT COUNT(*) FROM plugin_records", [], |row| row.get(0))
            .unwrap()
    };
    world.restart();
    assert_eq!(records(&world), 2);
    world
        .outbox
        .delete(&world.db, &mut world.out, &id, world.now)
        .unwrap();
    assert_eq!(records(&world), 1);
    held(&mut world, text(ANA, "oi"));
    world.db.execute("DELETE FROM meta", []).unwrap();
    world.restart();
    assert!(world.outbox.tickets().is_empty());
}

#[test]
fn an_archive_that_cannot_be_written_never_lets_a_text_go() {
    let mut world = guards(false);
    let id = held(&mut world, text(ANA, "oi"));
    world.db.pragma_update(None, "query_only", true).unwrap();
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"findings": []})));
    assert!(world.out.releases.is_empty());
    assert_eq!(world.ticket(&id).state, State::Parked);
    assert!(world.accept(text(ANA, "two")).is_err());
    world.db.pragma_update(None, "query_only", false).unwrap();
    // The guard is asked again: what it said was not kept.
    send(&mut world, &id, &[]).unwrap();
    assert_eq!(world.out.calls.len(), 1);
}

#[test]
fn a_text_written_after_a_clear_is_not_cleared() {
    let mut world = guards(false);
    let id = held(&mut world, text(ANA, "before"));
    world
        .outbox
        .delete(&world.db, &mut world.out, &id, world.now)
        .unwrap();
    chat_gone(&world.db, ANA).unwrap();
    let id = held(&mut world, text(ANA, "after"));
    world.wait(Duration::ZERO);
    world.restart();
    assert_eq!(world.ticket(&id).typed, "after");
}

#[test]
fn a_text_whose_picture_is_lost_does_not_go_on_for_ever() {
    let mut world = World::new(vec![hook(TRANSLATION, Stage::Transform, OnError::Park)]);
    let picture = PartKind::Picture {
        width: 1,
        height: 1,
        view_once: false,
        stored: false,
    };
    let new = New {
        kind: Kind::Media,
        parts: vec![picture],
        ..text(ANA, "oi")
    };
    let id = held(&mut world, new);
    let World {
        db,
        outbox,
        out,
        now,
    } = &mut world;
    outbox.picture(db, out, &id, 0, None, *now);
    outbox.acted(TRANSLATION, &id, "press", Vec::new(), *now);
    let gone_on = outbox.resolve(db, out, TRANSLATION, &id, None, None, "press", *now);
    assert!(gone_on.is_err());
    assert_eq!(world.ticket(&id).state, State::Parked);
}

#[test]
fn a_text_goes_back_to_the_box_once() {
    let mut world = World::new(vec![hook(TRANSLATION, Stage::Transform, OnError::Park)]);
    let id = held(&mut world, text(ANA, "oi"));
    world
        .outbox
        .edit(&world.db, &mut world.out, &id, world.now)
        .unwrap();
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"verdict": "stop"})));
    assert_eq!(world.out.offered.len(), 1);
}

/// Parlo is killed after the merge and before a ticket followed it.
#[test]
fn a_chat_cleared_elsewhere_after_its_merge_takes_its_texts() {
    for cleared in [false, true] {
        let mut world = guards(false);
        world
            .db
            .execute_batch("INSERT INTO chat_removals VALUES ('700@s.whatsapp.net', 50)")
            .unwrap();
        let id = held(&mut world, text("7@lid", "oi"));
        world
            .db
            .execute_batch("BEGIN; INSERT INTO lids VALUES ('7', '700')")
            .unwrap();
        chat_moved(&world.db, "7@lid", "700@s.whatsapp.net").unwrap();
        world.db.execute_batch("COMMIT").unwrap();
        if cleared {
            let clear = "UPDATE chat_removals SET through = 51";
            world.db.execute_batch(clear).unwrap();
        }
        world.restart();
        assert_eq!(world.outbox.tickets().is_empty(), cleared);
        if !cleared {
            assert_eq!(world.ticket(&id).chat, "700@s.whatsapp.net");
        }
        let left = "SELECT COUNT(*) FROM meta WHERE key LIKE 'parlo_outbox_moved%'";
        let left: i64 = world.db.query_row(left, [], |row| row.get(0)).unwrap();
        assert_eq!(left, 0);
    }
}

/// A question for a plugin and a guard that looks at what is sent.
fn questions() -> World {
    World::new(vec![
        hook("parlo.tools", Stage::Intercept, OnError::Park),
        hook(GUARD, Stage::Guard, OnError::Park),
    ])
}

#[test]
fn what_an_intercept_takes_never_goes_to_the_chat() {
    let mut world = questions();
    let id = held(&mut world, text(ANA, "@crm the balance?"));
    assert_eq!(world.out.calls.len(), 1, "it is asked before the others");
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"verdict": "stop", "restore": "none"})));
    assert!(world.out.releases.is_empty() && world.out.calls.is_empty());
    assert!(!world.outbox.tickets().iter().any(|ticket| ticket.id == id));
    assert!(world.out.offered.is_empty(), "nothing comes back either");
}

#[test]
fn an_intercept_that_leaves_a_text_gives_it_to_the_guard_once() {
    let mut world = questions();
    held(&mut world, text(ANA, "@crm hello"));
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"verdict": "continue"})));
    let [next] = &world.out.calls[..] else {
        panic!("{:?}", world.out.calls);
    };
    assert_eq!(next.hook.stage, Stage::Guard);
    world.answer(next.call, Ok(json!({"findings": []})));
    assert_eq!(world.out.releases.len(), 1);
}

/// Send would put in the chat what the user asked in private.
#[test]
fn a_question_that_was_not_taken_can_be_edited_and_not_sent() {
    let mut world = questions();
    let id = held(&mut world, text(ANA, "@crm the balance?"));
    let call = world.out.calls[0].call;
    world.answer(call, Err(Error::new("trapped", "it ended")));
    while let Some(call) = world.out.calls.first().map(|call| call.call) {
        world.answer(call, Err(Error::new("trapped", "it ended")));
    }
    assert_eq!(world.ticket(&id).state, State::Parked);
    assert!(!world.ticket(&id).can_send());
    assert!(send(&mut world, &id, &[]).is_err());
}
