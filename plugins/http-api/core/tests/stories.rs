//! Whole stories: what a client, WhatsApp and the user see, wherever the
//! plugin or Parlo ends.

mod world;

use http_api_core::HostCall;
use parlo_plugin_types::{AccountState, Error, code};
use serde_json::{Value, json};
use world::{CHAT, DAY, FORM, JSON, NUMBER, World, account, error, passes, photo};

fn text(text: &str, key: &str) -> Value {
    json!({"to": NUMBER, "text": text, "idempotency_key": key})
}

fn texts(world: &World) -> Vec<&str> {
    world
        .arrived
        .iter()
        .map(|(_, what)| what.as_str())
        .collect()
}

fn id(job: &Value) -> String {
    job["id"].as_str().expect("a job").to_owned()
}

#[test]
fn a_message_is_queued_followed_and_sent() {
    let mut world = World::new();
    let (status, job) = world.post(text("a secret", "k"));
    assert_eq!((status, &job["state"]), (202, &json!("queued")));
    let id = id(&job);
    let kept = &world.records[&(Some("1".into()), format!("job/{id}"))];
    assert!(!kept.0.to_string().contains("secret"), "the send has it");
    let at = world.hands_over().unwrap();
    world.run();
    assert_eq!(world.status(&id).1["state"], "sending");
    assert_eq!(world.cancel(&id).0, 409);
    world.answers(at, None);
    world.run();
    let (status, job) = world.status(&id);
    assert_eq!((status, &job["state"]), (200, &json!("sent")));
    assert_eq!(
        (&job["attempts"], &job["message_id"]),
        (&json!(1), &json!("3EB0t0"))
    );
    assert_eq!(world.arrived, [(CHAT.to_owned(), "a secret".to_owned())]);
    let queue = world.request("GET", "/v1/queue", None, b"").1;
    assert_eq!(queue["accounts"][0]["queued"], 0);
}

#[test]
fn a_photo_goes_with_its_caption_and_is_kept_once() {
    let mut world = World::new();
    // The file comes in small pieces.
    world.piece = 9;
    let (status, job) = world.request("POST", "/v1/messages", FORM, &photo("k"));
    assert_eq!((status, &job["type"]), (202, &json!("image")));
    let kept = world.records.values().all(|(_, files)| files.is_empty());
    assert!(kept, "the send has the file");
    // Sent again with its key, it is the same one.
    let again = world.request("POST", "/v1/messages", FORM, &photo("k"));
    assert_eq!(again, (202, job));
    world.sends();
    assert_eq!(texts(&world), ["a secret pixels"]);
}

/// How the world ends in the middle of a request.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// The plugin's instance, which Parlo starts again.
    Trap,
    /// Parlo.
    Kill,
    /// The client hangs up.
    Leave,
}

/// Asks, and ends after so many calls; the last was made, and with `heard` its
/// answer came. False when the request was over before.
fn cut(world: &mut World, body: &[u8], kind: Option<&str>, steps: usize, how: End) -> bool {
    let id = world.asks("POST", "/v1/messages", kind, body);
    for step in 0..=steps {
        if world.got(&id).is_some() {
            return false;
        }
        assert!(world.step(step < steps || how == End::Leave));
    }
    match how {
        End::Trap => world.traps(),
        End::Kill => world.is_killed(),
        End::Leave => world.leaves(&id),
    }
    world.run();
    true
}

/// Section 7 of the spec, at every call: a client that repeats its request
/// with the same key never sends twice, and in the end it is sent.
#[test]
fn a_repeated_request_sends_once_wherever_it_was_cut() {
    let of_text = text("a secret", "k").to_string().into_bytes();
    for (kind, body, expected) in [
        (JSON, of_text, "a secret"),
        (FORM, photo("k"), "a secret pixels"),
    ] {
        for how in [End::Trap, End::Kill, End::Leave] {
            for goes_first in [false, true] {
                let mut steps = 0;
                loop {
                    let mut world = World::new();
                    if !cut(&mut world, &body, kind, steps, how) {
                        break;
                    }
                    if goes_first {
                        // What the host has goes before the client is back.
                        world.sends();
                    }
                    let before = world.arrived.len();
                    assert!(before <= 1);
                    let (status, job) = world.request("POST", "/v1/messages", kind, &body);
                    assert_eq!(status, 202, "{how:?} after {steps}");
                    world.sends();
                    assert_eq!(texts(&world), [expected], "{how:?} after {steps}");
                    assert_eq!(world.status(&id(&job)).1["state"], "sent");
                    assert_eq!(world.kept("job/").len(), 1);
                    steps += 1;
                }
                assert!(steps >= 6, "{steps}");
            }
        }
    }
}

/// The same without a second request: it goes once or not at all, and once
/// when it was stored.
#[test]
fn a_request_nobody_repeats_goes_at_most_once() {
    let body = json!({"to": NUMBER, "text": "a secret"}).to_string();
    for how in [End::Trap, End::Kill] {
        for twice in [false, true] {
            let mut steps = 0;
            loop {
                let mut world = World::new();
                if !cut(&mut world, body.as_bytes(), JSON, steps, how) {
                    break;
                }
                if twice {
                    // And once more, in the middle of what goes on after it.
                    world.is_killed();
                    for _ in 0..steps {
                        world.step(true);
                    }
                    world.step(false);
                    world.traps();
                    world.run();
                }
                world.sends();
                assert_eq!(world.arrived.len(), world.kept("job/").len(), "{steps}");
                steps += 1;
            }
            assert!(steps >= 6, "{steps}");
        }
    }
}

/// A message whose client left as it was stored goes with the next request.
#[test]
fn a_client_that_leaves_does_not_lose_what_was_stored() {
    let mut world = World::new();
    let gone = world.asks(
        "POST",
        "/v1/messages",
        JSON,
        text("one", "k").to_string().as_bytes(),
    );
    while !world.is_next(|call| matches!(call, HostCall::OutboxSend(_))) {
        assert!(world.step(true));
    }
    world.leaves(&gone);
    world.run();
    assert!(world.tickets.is_empty() && world.kept("job/").len() == 1);
    world.post(text("two", "l"));
    world.sends();
    assert_eq!(texts(&world), ["one", "two"], "in the order they came");
}

/// The batch was written although the client was gone by its answer.
#[test]
fn what_was_stored_unheard_goes_too() {
    let mut world = World::new();
    world.unheard = true;
    assert_eq!(world.post(text("one", "k")).0, 503);
    world.post(text("two", "l"));
    world.sends();
    assert_eq!(texts(&world), ["one", "two"]);
}

#[test]
fn one_that_waits_is_not_overtaken() {
    let mut world = World::new();
    let away = || error(code::UNAVAILABLE);
    world.fails.insert("outbox.send", [away(), away()].into());
    for one in ["one", "two"] {
        // The clock is set back meanwhile.
        passes(-1000);
        let (status, job) = world.post(text(one, one));
        assert_eq!((status, &job["state"]), (202, &json!("queued")));
    }
    assert!(
        world.tickets.is_empty(),
        "the second waits behind the first"
    );
    // Also when another instance goes on with them.
    world.dies();
    world.event(
        json!({"event": "account.changed@1", "account": "1", "change": "state",
        "state": "connected"}),
    );
    world.run();
    world.post(text("three", "three"));
    world.sends();
    assert_eq!(texts(&world), ["one", "two", "three"]);
}

#[test]
fn an_end_nobody_heard_of_does_not_fill_the_queue() {
    let mut world = World::new();
    world.limit = Some(1);
    world.post(text("one", "k"));
    let at = world.hands_over().unwrap();
    world.answers(at, None);
    world.loses_events();
    assert_eq!(world.post(text("two", "l")).0, 202);
}

/// Two requests at once, one of which leaves: the other's calls go on.
#[test]
fn a_client_that_leaves_ends_nobody_elses_request() {
    let mut steps = 0;
    loop {
        let mut world = World::new();
        let one = text("one", "k").to_string();
        let two = text("two", "l").to_string();
        let first = world.asks("POST", "/v1/messages", JSON, one.as_bytes());
        let second = world.asks("POST", "/v1/messages", JSON, two.as_bytes());
        for _ in 0..steps {
            world.step(true);
        }
        if world.got(&first).is_some() {
            break;
        }
        world.leaves(&first);
        world.run();
        let answer = world.got(&second).unwrap();
        assert_eq!(answer.status, 202, "after {steps}");
        world.sends();
        assert_eq!(
            texts(&world).iter().filter(|text| **text == "two").count(),
            1
        );
        steps += 1;
    }
    assert!(steps > 10);
}

#[test]
fn a_send_cut_on_its_way_is_told_as_unknown_and_never_repeated() {
    let mut world = World::new();
    let id = id(&world.post(text("a secret", "k")).1);
    world.hands_over().unwrap();
    world.run();
    world.is_killed();
    world.run();
    let (_, job) = world.status(&id);
    assert_eq!(job["state"], "failed");
    assert_eq!(job["failure"], "outcome_unknown");
    assert!(job["error"].as_str().unwrap().contains("may or may not"));
    assert_eq!(world.post(text("a secret", "k")).1, job);
    world.sends();
    assert!(world.arrived.is_empty());
}

#[test]
fn cancelling_holds_wherever_it_was_cut() {
    for how in [End::Trap, End::Kill, End::Leave] {
        let mut steps = 0;
        loop {
            let mut world = World::new();
            let job = id(&world.post(text("a secret", "k")).1);
            let asked = world.asks("DELETE", &format!("/v1/messages/{job}"), None, b"");
            let mut withdrawn = false;
            for step in 0..=steps {
                withdrawn |= world.is_next(|call| matches!(call, HostCall::OutboxWithdraw(_)));
                assert!(world.step(step < steps || how == End::Leave));
                if world.got(&asked).is_some() {
                    break;
                }
            }
            if world.got(&asked).is_some() {
                break;
            }
            match how {
                End::Trap => world.traps(),
                End::Kill => world.is_killed(),
                End::Leave => world.leaves(&asked),
            }
            world.run();
            let state = world.status(&job).1["state"].clone();
            assert_eq!(state, if withdrawn { "cancelled" } else { "queued" });
            world.sends();
            assert_eq!(world.arrived.is_empty(), withdrawn, "{how:?} after {steps}");
            steps += 1;
        }
        assert!(steps >= 3, "{steps}");
    }
}

#[test]
fn one_the_host_did_not_get_yet_can_be_cancelled_for_good() {
    let mut world = World::new();
    world
        .fails
        .insert("outbox.send", [error(code::UNAVAILABLE)].into());
    let (status, job) = world.post(text("a secret", "k"));
    assert_eq!((status, &job["state"]), (202, &json!("queued")));
    // It cannot be written that it was cancelled, so it was not.
    let down = || [error(code::FAILED)].into();
    world.fails.insert("store.batch", down());
    assert_eq!(world.cancel(&id(&job)).0, 500);
    let (status, job) = world.cancel(&id(&job));
    assert_eq!((status, &job["state"]), (200, &json!("cancelled")));
    world.is_killed();
    world.run();
    world.sends();
    assert!(world.arrived.is_empty());

    // The host has it, and only its answer was lost.
    let mut world = World::new();
    let asked = world.asks(
        "POST",
        "/v1/messages",
        JSON,
        text("x", "k").to_string().as_bytes(),
    );
    while world.tickets.is_empty() {
        let last = world.is_next(|call| matches!(call, HostCall::OutboxSend(_)));
        world.step(!last);
    }
    assert!(world.got(&asked).is_none());
    world.dies();
    let job = world.kept("job/").remove(0);
    assert_eq!(world.cancel(&job).0, 200);
    world.is_killed();
    world.run();
    world.sends();
    assert!(world.arrived.is_empty());
}

/// Nothing is tried again by itself after that, as it was before.
#[test]
fn a_refusal_for_the_rate_waits_for_the_user() {
    let mut world = World::new();
    let first = id(&world.post(text("one", "k")).1);
    let second = id(&world.post(text("two", "l")).1);
    let at = world.hands_over().unwrap();
    world.answers(at, Some(error(code::RATE_LIMITED).retryable()));
    world.run();
    for _ in 0..3 {
        passes(DAY);
        world.is_killed();
        world.run();
        world.sends();
        for job in [&first, &second] {
            let (status, job) = world.status(job);
            assert_eq!((status, &job["state"]), (200, &json!("queued")));
            assert_eq!(job["pacing"]["blocked_by"], "rate_refused");
            assert_eq!(job["retry_at"], Value::Null);
        }
    }
    let refused = world.status(&first).1;
    assert_eq!(
        (&refused["attempts"], &refused["failure"]),
        (&json!(1), &Value::Null)
    );
    assert!(refused["error"].is_string());
    // Repeated meanwhile it is still the same one, and one can be cancelled.
    assert_eq!(world.post(text("one", "k")).1["id"], json!(first));
    assert_eq!(world.cancel(&second).1["state"], "cancelled");
    world.stopped = false;
    world.sends();
    assert_eq!(texts(&world), ["one"]);
    assert_eq!(world.status(&first).1["attempts"], 2);
}

/// The host forgets a token seven days after its send ended.
#[test]
fn nothing_is_sent_again_once_the_host_forgot_it() {
    for cancels in [false, true] {
        forgotten(cancels);
    }
}

fn forgotten(cancels: bool) {
    let mut world = World::new();
    world.asks(
        "POST",
        "/v1/messages",
        JSON,
        text("a secret", "k").to_string().as_bytes(),
    );
    // Handed over, but the answer never came.
    while world.tickets.is_empty() {
        let last = world.is_next(|call| matches!(call, HostCall::OutboxSend(_)));
        world.step(!last);
    }
    world.dies();
    let at = world.hands_over().unwrap();
    world.answers(at, None);
    passes(8 * DAY);
    let job = world.kept("job/").remove(0);
    if cancels {
        // It went long ago, so it cannot be said that it did not.
        assert_eq!(world.cancel(&job).0, 409);
    }
    world.is_killed();
    world.run();
    world.sends();
    assert_eq!(texts(&world), ["a secret"]);
    let (_, job) = world.status(&job);
    assert_eq!(
        (&job["state"], &job["failure"]),
        (&json!("failed"), &json!("outcome_unknown"))
    );
}

#[test]
fn what_the_host_refuses_for_good_is_a_failed_job() {
    for (refusal, says) in [
        (error(code::BLOCKED), "The contact is blocked."),
        (error(code::READ_ONLY), "Nobody can write in this chat now."),
        (error(code::OUT_OF_SCOPE), "Parlo has no such chat."),
        (Error::new(code::REFUSED, "no"), "no"),
    ] {
        let mut world = World::new();
        world.fails.insert("outbox.send", [refusal].into());
        let (status, job) = world.post(text("a secret", "k"));
        assert_eq!((status, &job["state"]), (202, &json!("failed")));
        assert_eq!(
            (&job["failure"], &job["error"]),
            (&json!("rejected"), &json!(says))
        );
        // For good: also after a restart, and when it is asked again.
        world.is_killed();
        world.run();
        assert_eq!(world.post(text("a secret", "k")).1, job);
        world.sends();
        assert!(world.arrived.is_empty());
    }
    // Later: a check held it, or WhatsApp does not know the number.
    for (refusal, says) in [
        (code::HELD, "Held by a check in Parlo."),
        (code::NOT_ON_WHATSAPP, "This number is not on WhatsApp."),
    ] {
        let mut world = World::new();
        let id = id(&world.post(text("a secret", "k")).1);
        let at = world.hands_over().unwrap();
        world.answers(at, Some(error(refusal)));
        world.run();
        let (_, job) = world.status(&id);
        assert_eq!(
            (&job["failure"], &job["error"]),
            (&json!("rejected"), &json!(says))
        );
    }
}

#[test]
fn a_full_host_refuses_and_keeps_nothing() {
    for (full, says) in [
        (error(code::FULL), "uploads_full"),
        (error(code::RATE_LIMITED).retryable(), "queue_full"),
    ] {
        let mut world = World::new();
        world.fails.insert("outbox.send", [full].into());
        let (status, body) = world.request("POST", "/v1/messages", FORM, &photo("k"));
        assert_eq!((status, &body["error"]["code"]), (429, &json!(says)));
        assert!(world.kept("job/").is_empty() && world.kept("key/").is_empty());
        // The same request, later, is a new one.
        let again = world.request("POST", "/v1/messages", FORM, &photo("k"));
        assert_eq!(again.0, 202);
        world.sends();
        assert_eq!(texts(&world), ["a secret pixels"]);
    }
    // No room for the file, or for the record that keeps it.
    for call in ["media.create", "store.batch"] {
        let mut world = World::new();
        world.fails.insert(call, [error(code::FULL)].into());
        let (status, body) = world.request("POST", "/v1/messages", FORM, &photo("k"));
        assert_eq!(
            (status, &body["error"]["code"]),
            (429, &json!("uploads_full")),
            "{call}"
        );
        world.sends();
        assert!(world.arrived.is_empty());
    }
}

#[test]
fn an_account_that_cannot_be_read_is_not_a_message_that_is_not_there() {
    for (failure, status, says) in [
        (error(code::UNAVAILABLE), 503, "account_unavailable"),
        (error(code::FAILED), 500, "storage"),
    ] {
        let mut world = World::new();
        let job = id(&world.post(text("a secret", "k")).1);
        for call in ["store.list", "outbox.status"] {
            world.fails.insert(call, [failure.clone()].into());
            let answer = world.status(&job);
            assert_eq!(
                (answer.0, &answer.1["error"]["code"]),
                (status, &json!(says))
            );
        }
        world
            .fails
            .insert("outbox.withdraw", [failure.clone()].into());
        let answer = world.cancel(&job);
        assert_eq!(
            (answer.0, &answer.1["error"]["code"]),
            (status, &json!(says))
        );
        world.fails.insert("store.batch", [failure.clone()].into());
        let answer = world.post(text("another", "l"));
        assert_eq!(
            (answer.0, &answer.1["error"]["code"]),
            (status, &json!(says))
        );
        world.sends();
        assert_eq!(texts(&world), ["a secret"]);
    }
}

#[test]
fn an_account_nobody_linked_hides_no_other() {
    let mut world = World::new();
    let mut new = account("0");
    new.open = false;
    new.state = AccountState::NeedsLinking;
    world.accounts.insert(0, new);
    let body = json!({"account": "1", "to": NUMBER, "text": "x"});
    let job = id(&world.post(body).1);
    assert_eq!(world.status(&job).0, 200);
    let (status, queue) = world.request("GET", "/v1/queue", None, b"");
    assert_eq!((status, &queue["accounts"][0]["queued"]), (200, &json!(0)));
    assert_eq!(queue["accounts"][1]["queued"], 1);
}

#[test]
fn jobs_are_forgotten_after_seven_days_with_their_keys() {
    let mut world = World::new();
    let mut last = String::new();
    // More than a page of them.
    for number in 0..5 {
        last = id(&world
            .post(text(&format!("{number}"), &format!("k{number}")))
            .1);
    }
    world.sends();
    passes(7 * DAY - 1);
    assert_eq!(world.status(&last).0, 200);
    passes(2);
    assert_eq!(world.status(&last).0, 404);
    assert_eq!(world.cancel(&last).0, 404);
    let again = id(&world.post(text("again", "k0")).1);
    assert_ne!(again, last);
    assert_eq!(
        (world.kept("job/").len(), world.kept("key/")),
        (1, vec!["k0".to_owned()])
    );
    world.sends();
    assert_eq!(texts(&world).len(), 6);
}

/// The records are only looked through once a day.
#[test]
fn a_key_is_free_the_moment_its_seven_days_are_over() {
    let mut world = World::new();
    let first = id(&world.post(text("one", "k")).1);
    world.sends();
    passes(7 * DAY - 1000);
    assert_eq!(world.request("GET", "/v1/queue", None, b"").0, 200);
    passes(2000);
    let (status, answer) = world.post(text("another", "k"));
    assert_eq!(status, 202, "{answer}");
    assert_ne!(id(&answer), first);
    world.sends();
    assert_eq!(texts(&world).len(), 2);
}

#[test]
fn a_key_may_be_any_text() {
    let mut world = World::new();
    let keys = [
        "a\0b",
        "a\u{1}0b",
        "a\u{1}b",
        "%00",
        "é👋",
        &"\0".repeat(200),
    ];
    let ids: Vec<_> = keys
        .iter()
        .map(|key| id(&world.post(text("x", key)).1))
        .collect();
    let again: Vec<_> = keys
        .iter()
        .map(|key| id(&world.post(text("x", key)).1))
        .collect();
    assert_eq!(ids, again);
    assert_eq!(world.kept("job/").len(), keys.len());
}

#[test]
fn four_bodies_are_read_at_once() {
    let mut world = World::new();
    world.piece = 20;
    let asked: Vec<_> = (0..10)
        .map(|number| {
            let body = text(&format!("text {number}"), &format!("k{number}")).to_string();
            world.asks("POST", "/v1/messages", JSON, body.as_bytes())
        })
        .collect();
    world.run();
    assert_eq!(world.reading_at_once, 4);
    assert!(asked.iter().all(|id| world.got(id).unwrap().status == 202));
    world.sends();
    assert_eq!(world.arrived.len(), 10);
}

#[test]
fn a_body_larger_than_the_memory_is_refused_and_read_to_its_end() {
    let mut world = World::new();
    let mut body = br#"{"to":"+5511999990000","text":"x"}"#.to_vec();
    body.extend(vec![b' '; 5 * 1024 * 1024]);
    let (status, answer) = world.request("POST", "/v1/messages", JSON, &body);
    assert_eq!(
        (status, &answer["error"]["code"]),
        (400, &json!("invalid_request"))
    );
    // Its file is not kept once something else is wrong.
    let form = [world::field("extra", "1"), photo("k")].concat();
    world
        .fails
        .insert("media.create", [error(code::FAILED)].into());
    let answer = world.request("POST", "/v1/messages", FORM, &form);
    assert_eq!(answer.1["error"]["message"], "Unknown field `extra`.");
    assert_eq!(world.fails["media.create"].len(), 1, "it was not asked for");
}

#[test]
fn turned_off_and_on_again_nothing_goes_by_itself() {
    let mut world = World::new();
    world
        .fails
        .insert("outbox.send", [error(code::UNAVAILABLE)].into());
    let job = id(&world.post(text("a secret", "k")).1);
    world.dies();
    // The clock may stand still, or be set back.
    world.ready("enabled");
    world.run();
    world.sends();
    assert!(world.arrived.is_empty());
    assert_eq!(world.status(&job).1["state"], "cancelled");
    // What comes after that does go.
    passes(-1000);
    world.post(text("new", "l"));
    world.sends();
    assert_eq!(texts(&world), ["new"]);
}

#[test]
fn an_unlinked_account_leaves_nothing_behind() {
    let mut world = World::new();
    world.limit = Some(1);
    let job = id(&world.post(text("a secret", "k")).1);
    // The host removes its records and its sends.
    world.records.clear();
    world.tickets.clear();
    world.event(
        json!({"event": "account.changed@1", "account": "1", "change": "state",
        "state": "logged-out"}),
    );
    world.run();
    assert_eq!(world.status(&job).0, 404);
    assert_eq!(
        world.post(text("another", "k")).0,
        202,
        "the queue is empty"
    );
}

#[test]
fn accounts_have_a_queue_and_keys_of_their_own() {
    let mut world = World::new();
    world.limit = Some(1);
    world.accounts.push(account("2"));
    let to = |account: &str| json!({"account": account, "to": NUMBER, "text": account, "idempotency_key": "k"});
    let one = id(&world.post(to("1")).1);
    let two = id(&world.post(to("2")).1);
    assert_ne!(one, two);
    let more = json!({"account": "1", "to": NUMBER, "text": "x"});
    assert_eq!(world.post(more).0, 429);
    assert_eq!(world.status(&two).1["account"], "2");
    world.sends();
    assert_eq!(world.arrived.len(), 2);
}

/// What the API that was part of Parlo left: two messages that were sent, and
/// three it had accepted weeks ago and not tried, which the host has in line.
fn older(world: &mut World) -> Vec<String> {
    let ids: Vec<String> = (0..5).map(|number| format!("f{number:031x}")).collect();
    for (number, id) in ids.iter().enumerate() {
        let state = if number < 2 { "ended" } else { "queued" };
        let part = if number < 2 { "sent" } else { "waiting" };
        let said = json!({"ticket": id, "client-token": id, "state": state,
            "chat": {"account": "1", "chat": CHAT}, "created-at": 1, "updated-at": world::NOW,
            "parts": [{"state": part}]});
        world.has_ticket(serde_json::from_value(said).unwrap());
        world.legacy.push(
            json!({"account": "1", "id": id, "chat": CHAT, "type": "text",
            "created-at": number, "key": format!("k{number}")}),
        );
    }
    ids
}

/// Wherever it is cut, and whoever asks first: each message has one send.
#[test]
fn older_jobs_go_on_once_with_their_ids_and_keys() {
    let mut cut = 0;
    loop {
        for how in [End::Trap, End::Kill] {
            let mut world = World::new();
            let ids = older(&mut world);
            world.ready("enabled");
            for _ in 0..cut {
                world.step(true);
            }
            if world.adopted.is_some() && !world.step(false) {
                assert!(cut > 10);
                return;
            }
            match how {
                End::Trap => world.traps(),
                _ => {
                    world.is_killed();
                    world.ready("restarted");
                }
            }
            world.run();
            assert_eq!(world.adopted, Some(false));
            let (_, queue) = world.request("GET", "/v1/queue", None, b"");
            assert_eq!(queue["accounts"][0]["queued"], 3);
            for (number, id) in ids.iter().enumerate() {
                let (_, job) = world.status(id);
                assert_eq!(job["state"], if number < 2 { "sent" } else { "queued" });
                let again = world.post(text("again", &format!("k{number}")));
                assert_eq!((again.0, &again.1["id"]), (202, &json!(id)), "cut at {cut}");
            }
            assert_eq!(world.tickets.len(), 5, "nothing new");
            world.sends();
            assert_eq!(texts(&world), ["older"; 3]);
            for id in &ids {
                assert_eq!(world.status(id).1["state"], "sent");
            }
        }
        cut += 1;
    }
}

/// A program repeats its request right after the switch, before the plugin
/// filed anything by itself.
#[test]
fn an_older_key_is_known_from_the_first_request() {
    for steps in 0..60 {
        let mut world = World::new();
        let ids = older(&mut world);
        world.ready("enabled");
        for _ in 0..steps {
            world.step(true);
        }
        let again = world.post(text("again", "k3"));
        assert_eq!((again.0, &again.1["id"]), (202, &json!(ids[3])), "{steps}");
        assert_eq!(world.tickets.len(), 5);
    }
    // While that cannot be known nothing new is taken.
    let mut world = World::new();
    older(&mut world);
    world
        .fails
        .insert("legacy.read", [error(code::UNAVAILABLE)].into());
    assert_eq!(world.post(text("again", "k3")).0, 503);
    assert_eq!(world.tickets.len(), 5);
    assert_eq!(world.post(text("again", "k3")).0, 202);
    assert_eq!(world.tickets.len(), 5);
}

/// Who repeats a request is told of the message that left, or still may, and not
/// of one that did not.
#[test]
fn a_key_used_at_both_leads_to_the_message_that_may_leave() {
    let mut world = World::new();
    let gone = id(&world.post(text("mine", "k3")).1);
    assert_eq!(world.cancel(&gone).0, 200);
    let waits = id(&world.post(text("mine", "k4")).1);
    let ids = older(&mut world);
    world.is_killed();
    world.ready("enabled");
    world.run();
    assert_eq!(world.adopted, Some(false));
    for (key, id) in [("k3", &ids[3]), ("k4", &waits)] {
        let again = world.post(text("again", key));
        assert_eq!((again.0, &again.1["id"]), (202, &json!(id)), "{key}");
    }
}

#[test]
fn older_jobs_that_wait_fill_the_queue_and_can_be_cancelled() {
    let mut world = World::new();
    world.limit = Some(3);
    let ids = older(&mut world);
    assert_eq!(world.post(text("new", "n")).0, 429);
    let (status, job) = world.cancel(&ids[2]);
    assert_eq!((status, &job["state"]), (200, &json!("cancelled")));
    assert_eq!(world.cancel(&ids[1]).0, 409, "it was sent");
    assert_eq!(world.post(text("new", "n")).0, 202);
    world.sends();
    assert_eq!(texts(&world), ["older", "older", "new"]);
}

#[test]
fn an_older_job_that_cannot_be_read_holds_no_other_back() {
    let mut world = World::new();
    older(&mut world);
    let odd = json!({"account": "1", "type": "dance"});
    world.legacy.insert(0, odd);
    world.ready("enabled");
    world.run();
    assert_eq!((world.adopted, world.kept("job/").len()), (Some(true), 5));
}

#[test]
fn an_answer_that_comes_late_brings_no_job_back() {
    let mut world = World::new();
    let body = text("x", "k").to_string();
    world.asks("POST", "/v1/messages", JSON, body.as_bytes());
    while world.tickets.is_empty() {
        world.step(true);
    }
    // The account was unlinked meanwhile.
    world.records.clear();
    world.run();
    assert!(world.records.is_empty());
}
