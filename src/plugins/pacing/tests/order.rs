//! Who goes ahead of whom, batches, and WhatsApp's refusal.

use super::*;
use crate::plugins::types::{BlockedBy, PacePhase};

fn blocked(world: &World, ticket: &str) -> (Option<PacePhase>, Option<BlockedBy>, Option<i64>) {
    let tickets = world.tickets();
    let line: Vec<Waiting> = tickets.iter().map(Ticket::waiting).collect();
    let pace = status(&world.db, &world.moment, &line, ticket)
        .unwrap()
        .expect("it waits");
    (pace.phase, pace.blocked_by, pace.send_at)
}

#[test]
fn an_answer_passes_a_send_that_prepares_and_both_pass_a_batch() {
    let mut world = World::new();
    world.set(no_rest);
    let parts = batch(&world, "b", None, 3);
    let prepared = world.ticket("prepared", "p", &"palavra ".repeat(20));
    let answer = world.ticket("answer", "q", "yes");
    let awaited = world.ticket("awaited", "r", "sent");
    let start = world.moment.wall;
    world.run_all();
    let order: Vec<&str> = world
        .arrived
        .iter()
        .map(|(_, ticket)| ticket.as_str())
        .collect();
    assert_eq!(
        order[..4],
        [&answer, &awaited, &prepared, &parts[0]].map(|id| id.as_str())
    );
    assert_eq!(
        world.when(&answer),
        Some(start),
        "nothing to prepare or to wait for"
    );
    assert_eq!(
        world.when(&awaited),
        Some(start + 15_000),
        "the interval holds it too"
    );
}

#[test]
fn a_batch_under_way_gives_way_to_what_comes_in() {
    let mut world = World::new();
    world.set(no_rest);
    batch(&world, "b", None, 10);
    world.run(world.moment.wall + MINUTE);
    let sent = world.arrived.len();
    let prepared = world.ticket("prepared", "p", &"palavra ".repeat(20));
    let answer = world.ticket("answer", "q", "yes");
    world.run_all();
    let next: Vec<&str> = world.arrived[sent..sent + 2]
        .iter()
        .map(|(_, ticket)| ticket.as_str())
        .collect();
    assert_eq!(next, [answer, prepared]);
}

#[test]
fn an_answer_finds_room_in_the_hour_of_a_full_batch() {
    let mut world = World::new();
    world.set(no_rest);
    batch(&world, "b", None, 60);
    let start = world.moment.wall;
    world.run(start + 59 * MINUTE);
    assert_eq!(world.arrived.len(), 20, "two thirds of the hour");
    let (_, why, _) = blocked(&world, &world.tickets()[0].id);
    assert_eq!(why, Some(BlockedBy::QuotaHour));
    let answers: Vec<String> = (0..10)
        .map(|person| world.ticket("awaited", &format!("q{person}"), "yes"))
        .collect();
    let asked = world.moment.wall;
    world.moment.wall = asked + 1;
    world.run(asked + 5 * MINUTE);
    assert!(answers.iter().all(|answer| world.when(answer).is_some()));
    // And in its day: 200 in all, and the batch stops at 133.
    let mut world = World::new();
    world.set(|settings| {
        no_rest(settings);
        settings.pace.per_hour = 120;
        settings.pace.per_minute = 10;
    });
    batch(&world, "b", None, 150);
    let start = world.moment.wall;
    world.run(start + 23 * HOUR);
    assert_eq!(world.arrived.len(), 133);
}

#[test]
fn an_answer_is_never_late_and_keeps_no_hours() {
    let mut world = World::new();
    world.moment.wall = at("2026-01-04T03:00:00Z"); // a Sunday, at night
    world.set(|settings| {
        settings.pace.set_hours(Days::Sunday, Hours::Closed);
        settings.pace.per_hour = 3;
    });
    let answers: Vec<String> = (0..4)
        .map(|person| world.ticket("answer", &format!("q{person}"), "yes"))
        .collect();
    let waits = world.ticket("awaited", "r", "yes");
    let start = world.moment.wall;
    world.run(start + MINUTE);
    assert_eq!(world.when(&answers[0]), Some(start));
    assert_eq!(world.when(&answers[2]), Some(start + 30_000));
    // The fourth would wait for the hour to pass: it is parked at once.
    assert_eq!(world.state_of(&answers[3]), "parked");
    assert_eq!(
        world.state_of(&waits),
        "queued",
        "whoever waits for it ends it"
    );

    // Offline it is parked once its ten minutes are over.
    let mut world = World::new();
    world.moment.online = false;
    let answer = world.ticket("answer", "q", "yes");
    let start = world.moment.wall;
    world.run(start + LONGEST_WAIT_MS);
    assert_eq!(world.state_of(&answer), "queued");
    assert_eq!(blocked(&world, &answer).1, Some(BlockedBy::Offline));
    world.run_all();
    assert_eq!(world.state_of(&answer), "parked");
    assert!(world.reserved().is_empty());
}

#[test]
fn a_picked_hour_holds_nobody_before_and_is_not_kept_long_after() {
    let mut world = World::new();
    let start = world.moment.wall;
    let hour = at("2026-01-01T23:30:00Z"); // outside the sending hours
    let picked = world.ticket(&format!("hour/{hour}"), "q", "Happy new year");
    let answer = world.ticket("answer", "q", "yes");
    let part = batch(&world, "b", None, 1).remove(0);
    world.run(start + HOUR);
    assert_eq!(world.when(&answer), Some(start), "also in the same chat");
    assert!(world.when(&part).is_some());
    assert_eq!(blocked(&world, &picked).2, Some(hour));
    world.run_all();
    assert_eq!(world.when(&picked), Some(hour));

    let mut world = World::new();
    let missed = world.ticket(&format!("hour/{start}"), "q", "hi");
    world.moment.wall = start + LONGEST_WAIT_MS + 1;
    world.run_all();
    assert_eq!(
        world.state_of(&missed),
        "parked",
        "Parlo was closed: it asks"
    );
}

#[test]
fn the_users_own_sends_push_the_next_paced_one_and_use_no_quota() {
    let mut world = World::new();
    world.set(no_rest);
    // The first one ever has nothing to push.
    own(&world.db, world.moment.wall).unwrap();
    let start = world.moment.wall;
    for _ in 0..5 {
        own(&world.db, world.moment.wall).unwrap();
        world.moment.wall += 1_000;
    }
    let answer = world.ticket("answer", "a", "ok");
    assert_eq!(blocked(&world, &answer).0, Some(PacePhase::WaitingLimits));
    world.run_all();
    assert_eq!(world.when(&answer), Some(start + 4_000 + 15_000));
    assert_eq!(world.reserved().len(), 1);
}

#[test]
fn one_that_waits_for_another_try_holds_its_line_and_not_the_answers() {
    let mut world = World::new();
    world.set(no_rest);
    let head = world.ticket("prepared", "a", "ok");
    let behind = world.ticket("prepared", "b", "ok");
    let part = batch(&world, "b", None, 1).remove(0);
    let Some(ready) = world.step(Answer::Takes).unwrap() else {
        panic!("it prepares");
    };
    world.moment.wall = ready;
    world.step(Answer::Loses).unwrap();
    let answer = world.ticket("answer", "c", "yes");
    assert_eq!(blocked(&world, &head).0, Some(PacePhase::Backoff));
    assert_eq!(blocked(&world, &behind).0, Some(PacePhase::WaitingTurn));
    world.run_all();
    let order = [&answer, &head, &behind, &part].map(|ticket| world.when(ticket).unwrap());
    assert!(order.is_sorted(), "{order:?}");
}

#[test]
fn what_something_else_holds_is_passed_by_the_others() {
    let mut world = World::new();
    world.set(no_rest);
    let held = world.ticket("prepared", "a", "ok");
    let next = world.ticket("prepared", "b", "ok");
    let tickets = world.tickets();
    let mut line: Vec<Waiting> = tickets.iter().map(Ticket::waiting).collect();
    line[0].held = Some(Hold::ColdChats);
    let Turn::Wait(at) = world.turn(&line).unwrap() else {
        panic!("the second prepares");
    };
    world.moment.wall = at;
    let Turn::Send(reservation) = world.turn(&line).unwrap() else {
        panic!("the second is due");
    };
    assert_eq!(reservation.ticket, next);
    let pace = status(&world.db, &world.moment, &line, &held)
        .unwrap()
        .unwrap();
    assert_eq!(pace.blocked_by, Some(BlockedBy::ColdChats));
}

#[test]
fn people_who_never_had_a_message_are_few_a_day_and_the_others_pass() {
    let mut world = World::new();
    world.set(no_rest);
    let new: Vec<String> = (0..8)
        .map(|person| world.first("batch/b/-", &format!("new{person}"), "ok"))
        .collect();
    let old = world.ticket("batch/b/-", "old", "ok");
    let start = world.moment.wall;
    world.run(start + 23 * HOUR);
    let gone = |world: &World| new.iter().filter(|id| world.when(id).is_some()).count();
    assert_eq!(gone(&world), 5);
    assert!(world.when(&old).is_some(), "it is not held by the sixth");
    let (phase, why, frees) = blocked(&world, &new[5]);
    assert_eq!(
        (phase, why),
        (Some(PacePhase::WaitingLimits), Some(BlockedBy::NoHistory))
    );
    assert_eq!(frees, Some(world.when(&new[0]).unwrap() + 24 * HOUR));
    world.run_all();
    assert_eq!(gone(&world), 8);

    // One tried twice is still one person.
    let mut world = World::new();
    world.set(no_rest);
    world.first("batch/b/-", "new", "ok");
    let ready = world.step(Answer::Takes).unwrap().unwrap();
    world.moment.wall = ready;
    world.step(Answer::Loses).unwrap();
    world.run_all();
    let book = ledger::book(&world.db, world.moment.wall).unwrap();
    assert_eq!((book.at.len(), book.first.len()), (2, 1));
}

#[test]
fn a_batch_stops_at_its_deadline_and_the_next_one_starts() {
    let mut world = World::new();
    world.set(no_rest);
    let until = world.moment.wall + 90 * SECOND;
    let first = batch(&world, "a", Some(until), 20);
    let second = batch(&world, "b", None, 2);
    world.run_all();
    let sent: Vec<i64> = first.iter().filter_map(|id| world.when(id)).collect();
    assert!(!sent.is_empty() && sent.len() < 20);
    assert!(sent.iter().all(|at| *at < until));
    for id in &first {
        assert!(["sent", "parked"].contains(&world.state_of(id).as_str()));
    }
    assert!(
        second.iter().all(|id| world.when(id).unwrap() >= until),
        "one at a time"
    );

    // It passes while Parlo is closed: nothing leaves afterwards.
    let mut world = World::new();
    batch(&world, "a", Some(until), 3);
    world.moment.wall = until;
    world.restart();
    world.run_all();
    assert!(world.arrived.is_empty());
}

#[test]
fn the_deadline_nobody_named_is_the_end_of_the_sending_hours() {
    let mut settings = Settings::default();
    settings.pace.set_hours(Days::Sunday, Hours::Closed);
    settings
        .pace
        .set_hours(Days::Saturday, hours("18:00-02:00"));
    let world = World::new();
    let deadline = |settings: &Settings, now: &str| {
        let mut moment = world.moment.clone();
        moment.wall = at(now);
        default_deadline(settings, &moment)
    };
    let friday = Some(at("2026-01-02T22:00:00Z"));
    assert_eq!(deadline(&settings, "2026-01-02T07:00:00Z"), friday);
    assert_eq!(deadline(&settings, "2026-01-02T21:59:00Z"), friday);
    assert_eq!(deadline(&settings, "2026-01-02T22:00:00Z"), None);
    // Sunday is closed, so Saturday's hours end at midnight.
    let saturday = Some(at("2026-01-04T00:00:00Z"));
    assert_eq!(deadline(&settings, "2026-01-03T20:00:00Z"), saturday);
    assert_eq!(deadline(&settings, "2026-01-04T00:30:00Z"), None);
    settings.pace.set_hours(Days::Sunday, hours("08:00-22:00"));
    let late = Some(at("2026-01-04T02:00:00Z"));
    assert_eq!(deadline(&settings, "2026-01-04T00:30:00Z"), late);
}

#[test]
fn a_batch_without_the_pace_goes_at_once_and_what_is_paced_waits_for_it() {
    let mut world = World::new();
    world.moment.wall = at("2026-01-04T12:00:00Z"); // a closed Sunday
    world.set(|settings| settings.pace.set_hours(Days::Sunday, Hours::Closed));
    let start = world.moment.wall;
    let parts: Vec<String> = (0..40)
        .map(|person| world.first("batch/b/-/unpaced", &format!("new{person}"), "ok"))
        .collect();
    world.run(start);
    assert!(parts.iter().all(|part| world.when(part) == Some(start)));
    assert_eq!(world.reserved().len(), 40, "each is in the ledger");
    // The next batch is paced again: its day has room, its hour has none, and
    // none for a person who never had a message.
    let new = world.first("batch/c/-", "new40", "ok");
    let old = world.ticket("batch/c/-", "old", "ok");
    let answer = world.ticket("awaited", "q", "yes");
    world.run(start + 48 * HOUR);
    assert_eq!(
        world.when(&answer),
        Some(start + HOUR),
        "the quota of the hour"
    );
    assert_eq!(world.when(&old), Some(at("2026-01-05T08:00:00Z") + 2_984));
    assert!(world.when(&new).unwrap() >= at("2026-01-05T08:00:00Z"));
    assert!(world.when(&new).unwrap() >= start + 24 * HOUR);
}

#[test]
fn a_refusal_stops_every_paced_send_until_the_user_starts_them() {
    for by in ["prepared", "answer", "batch/b/-", "batch/b/-/unpaced"] {
        let mut world = World::new();
        world.set(|settings| {
            no_rest(settings);
            settings.pace.per_minute = 6;
            settings.pace.per_hour = 20;
            settings.pace.min_account_interval_ms = 8_000;
        });
        world.ticket(by, "a", "ok");
        world.ticket(by, "b", "ok");
        while world.reserved().is_empty() {
            let next = world.step(Answer::Refuses).unwrap().unwrap();
            world.moment.wall = world.moment.wall.max(next);
        }
        let at = world.moment.wall;
        world.restart();
        world.ticket("awaited", "c", "ok");
        world.moment.wall += 5 * MINUTE;
        world.run(at + 9 * MINUTE);
        assert!(world.arrived.is_empty(), "{by}");
        assert_eq!(world.reserved().len(), 1);
        let first = world.tickets()[0].id.clone();
        assert_eq!(blocked(&world, &first).1, Some(BlockedBy::RateRefused));

        // Each riskier limit is back, and the safer one stays.
        let now = settings(&world.db).unwrap();
        assert_eq!((now.pace.per_minute, now.pace.per_hour), (3, 20));
        assert_eq!(now.pace.min_account_interval_ms, 15_000);
        let why = stopped(&world.db).unwrap().unwrap();
        assert_eq!(why.at, at);
        assert_eq!(
            why.back.limits,
            [(Limit::Minute, 6), (Limit::Interval, 8_000)]
        );

        start_again(&world.db).unwrap();
        world.run_all();
        assert!(!world.arrived.is_empty(), "{by}");
        assert_eq!(settings(&world.db).unwrap(), now, "nothing goes up again");
    }
}

#[test]
fn a_refusal_is_stored_with_the_end_of_its_send() {
    let mut world = World::new();
    world.set(no_rest);
    world.ticket("answer", "a", "ok");
    world.run_all();
    assert!(
        refused(&world.db, &world.moment).is_err(),
        "on its own it could be lost"
    );
    let transaction = world.db.unchecked_transaction().unwrap();
    refused(&world.db, &world.moment).unwrap();
    drop(transaction);
    assert_eq!(stopped(&world.db).unwrap(), None);
}

#[test]
fn the_host_says_which_pace_a_send_gets() {
    let now = at("2026-01-02T10:00:00Z");
    let day = 24 * HOUR;
    let of = |cause, answers| by(cause, answers, false, now);
    assert_eq!(of(Some(Cause::Confirmation), Some(now)), None);
    assert_eq!(of(Some(Cause::OpenDelivery), None), Some(By::Awaited));
    assert_eq!(of(None, Some(now - day + 1)), Some(By::Answer));
    assert_eq!(of(None, Some(now - day)), Some(By::Prepared), "a cold chat");
    assert_eq!(of(None, None), Some(By::Prepared));
    // Whatever it says of itself, the HTTP API's is in its own line.
    for (cause, answers) in [(None, None), (Some(Cause::OpenDelivery), Some(now))] {
        assert_eq!(by(cause, answers, true, now), Some(By::Api));
    }
}

#[test]
fn a_status_reads_as_the_contract_writes_it() {
    let mut world = World::new();
    world.moment.wall = at("2026-01-01T21:59:59Z");
    world.set(|settings| settings.pace.rest = false);
    let ticket = world.ticket("prepared", "a", "ok");
    let behind = world.ticket("prepared", "b", "ok");
    world.step(Answer::Takes).unwrap();
    world.moment.wall = at("2026-01-01T23:00:00Z");
    let tickets = world.tickets();
    let line: Vec<Waiting> = tickets.iter().map(Ticket::waiting).collect();
    let json = |ticket: &str| {
        let pace = status(&world.db, &world.moment, &line, ticket)
            .unwrap()
            .unwrap();
        serde_json::to_value(pace).unwrap()
    };
    // A second of the work was done before the night.
    let opens = at("2026-01-02T08:00:00Z");
    assert_eq!(
        json(&ticket),
        serde_json::json!({
            "phase": "preparing", "blocked-by": "prepare", "send-at": opens + 1_984,
            "rest": {"kind": "quiet-window", "until": opens},
            "prep-started-at": at("2026-01-01T21:59:59Z"), "prepared-at": opens + 1_984,
            "read-words": 0, "read-messages": 0, "capped": false, "no-history": false,
            "components-ms": {"read": 0, "think": 1530, "reflect": 0, "typing": 459,
                "correct": 995, "media": 0},
        })
    );
    assert_eq!(json(&behind), serde_json::json!({"phase": "waiting-turn"}));
}

#[test]
fn a_forecast_is_what_then_happens() {
    let mut world = World::new();
    world.rng = Box::new(Middle);
    world.moment.wall = at("2026-01-02T20:30:00Z"); // a Friday evening
    world.set(|settings| {
        settings
            .pace
            .set_hours(Days::Saturday, hours("09:00-13:00"));
        settings.pace.set_hours(Days::Sunday, Hours::Closed);
        settings.new_people = 2;
    });
    let start = world.moment.wall;
    world.ticket("prepared", "p", &"palavra ".repeat(30));
    world.ticket("answer", "q", "yes");
    let until = at("2026-01-05T09:00:00Z");
    for person in 0..90 {
        let chat = format!("b{person}");
        let by = format!("batch/b/{until}");
        if person % 9 == 4 {
            world.first(&by, &chat, "Good evening");
        } else {
            world.ticket(&by, &chat, "Good evening");
        }
    }
    // The seed has to be drawn, as it is once anything was sent.
    world.moment.online = false;
    world.step(Answer::Takes).unwrap();
    world.moment.online = true;
    let tickets = world.tickets();
    let line: Vec<Waiting> = tickets.iter().map(Ticket::waiting).collect();
    let expected = forecast(&world.db, &world.moment, &line).unwrap();
    assert_eq!(world.moment.wall, start);
    world.run_all();
    let happened: Vec<Option<i64>> = tickets
        .iter()
        .map(|ticket| world.when(&ticket.id))
        .collect();
    // Preparing starts when a send ended, here and there; the answer went first.
    assert_eq!(expected, happened);
    let sent = happened.iter().flatten().count();
    assert!(
        (40..92).contains(&sent),
        "over the weekend, and not all: {sent}"
    );
}

#[test]
fn the_api_without_the_pace_goes_one_by_one_in_order_and_the_others_keep_theirs() {
    let mut world = World::new();
    world.moment.wall = at("2026-01-04T12:00:00Z"); // a closed Sunday
    world.set(|settings| settings.pace.set_hours(Days::Sunday, Hours::Closed));
    let start = world.moment.wall;
    let other = world.ticket("prepared", "p", "ok");
    let part = batch(&world, "b", None, 1).remove(0);
    let api: Vec<String> = (0..12)
        .map(|person| world.first("api", &format!("new{person}"), "a few words"))
        .collect();
    world.run(start);
    assert!(world.arrived.is_empty(), "on, a closed day holds it");

    world.api(false);
    // One at a time: the next waits for the end of the one before.
    world.moment.busy = true;
    assert_eq!(world.step(Answer::Takes).unwrap(), None);
    world.moment.busy = false;
    world.run(start);
    let order: Vec<&String> = world.arrived.iter().map(|(_, ticket)| ticket).collect();
    assert_eq!(order, api.iter().collect::<Vec<_>>());
    assert_eq!(world.reserved().len(), 12, "each is in the ledger");

    // An answer waits for the interval after them, by the same ledger.
    let answer = world.ticket("answer", "q", "yes");
    world.run_all();
    assert_eq!(world.when(&answer), Some(start + MINUTE), "three a minute");
    let monday = at("2026-01-05T08:00:00Z");
    assert_eq!(world.when(&other), Some(monday + 2_984));
    assert!(world.when(&part).unwrap() >= monday + 15_000);
}

#[test]
fn the_apis_switch_holds_from_the_next_send_on() {
    let mut world = World::new();
    world.set(no_rest);
    let api: Vec<String> = (0..9)
        .map(|person| world.ticket("api", &format!("a{person}"), "ok"))
        .collect();
    let start = world.moment.wall;
    world.run(start + 20_000);
    assert_eq!(world.arrived.len(), 2);
    let off = world.moment.wall;
    // The third was preparing. That is over at once.
    world.api(false);
    for _ in 0..3 {
        world.step(Answer::Takes).unwrap();
    }
    assert_eq!(world.when(&api[4]), Some(off));
    // Leave worked out before the switch is no leave after it.
    let tickets = world.tickets();
    let line: Vec<Waiting> = tickets.iter().map(Ticket::waiting).collect();
    let Turn::Send(reservation) = world.turn(&line).unwrap() else {
        panic!("the sixth is due");
    };
    world.api(true);
    let transaction = world.db.unchecked_transaction().unwrap();
    assert!(!reservation.write(&world.db).unwrap());
    drop(transaction);

    world.run_all();
    let times: Vec<i64> = api
        .iter()
        .map(|ticket| world.when(ticket).unwrap())
        .collect();
    assert_eq!(times[5], off + MINUTE, "the quota counts those of before");
    for pair in times[5..].windows(2) {
        assert!(pair[1] - pair[0] >= 15_000);
    }
    let unpaced = |ticket: &str| {
        let pace = status(&world.db, &world.moment, &[], ticket)
            .unwrap()
            .unwrap();
        assert_eq!(pace.unpaced, pace.preparation.is_none());
        pace.unpaced
    };
    let told: Vec<bool> = api.iter().map(|ticket| unpaced(ticket)).collect();
    assert_eq!(
        told,
        [false, false, true, true, true, false, false, false, false]
    );
}

#[test]
fn only_the_user_switches_the_apis_pace_off_and_it_stays_off() {
    let mut world = World::new();
    let ask = Review {
        asks: vec![Ask::ApiUnpaced],
        ..Review::default()
    };
    for confirmed in [&[][..], &[Ask::AllDay(Days::Sunday)]] {
        let saved = set_api_paced(&world.db, &world.moment, false, confirmed).unwrap();
        assert_eq!(saved, Saved::Refused(ask.clone()));
        assert!(!settings(&world.db).unwrap().api_unpaced());
    }
    world.api(false);
    let off = settings(&world.db).unwrap();
    assert!(off.api_unpaced());
    // No draft of the other page brings it or takes it, also not the one that
    // goes back to what is recommended.
    let mut on = World::new().db;
    std::mem::swap(&mut on, &mut world.db);
    assert_eq!(
        save(&world.db, &world.moment, &off, &[]).unwrap(),
        Saved::Done
    );
    assert!(!settings(&world.db).unwrap().api_unpaced());
    world.db = on;
    for draft in [Settings::default(), off.recommended()] {
        assert_eq!(
            save(&world.db, &world.moment, &draft, &[]).unwrap(),
            Saved::Done
        );
        assert!(settings(&world.db).unwrap().api_unpaced());
    }
    assert!(!Settings::adopted(off.pace.clone()).api_unpaced());

    // Killed while a queue goes out: it is still off, and nothing goes twice.
    let start = world.moment.wall;
    let api: Vec<String> = (0..4)
        .map(|person| world.ticket("api", &format!("a{person}"), "ok"))
        .collect();
    world.step(Answer::Takes).unwrap();
    fuse::light(1);
    assert!(world.step(Answer::Takes).is_err());
    world.restart();
    world.run_all();
    assert_eq!(world.state_of(&api[1]), "unknown");
    let times = [0, 2, 3].map(|index: usize| world.when(&api[index]));
    assert_eq!(times, [Some(start); 3]);
    assert_eq!(world.reserved().len(), 4);
}

#[test]
fn a_refusal_turns_the_apis_pace_on_again() {
    let mut world = World::new();
    world.set(no_rest);
    world.api(false);
    let api: Vec<String> = (0..5)
        .map(|person| world.ticket("api", &format!("a{person}"), "ok"))
        .collect();
    let start = world.moment.wall;
    world.step(Answer::Takes).unwrap();
    world.step(Answer::Refuses).unwrap();
    world.restart();
    world.moment.wall += HOUR;
    world.run_all();
    assert_eq!(world.arrived.len(), 1);
    assert_eq!(blocked(&world, &api[1]).1, Some(BlockedBy::RateRefused));
    assert!(!settings(&world.db).unwrap().api_unpaced());
    let why = stopped(&world.db).unwrap().unwrap();
    assert!(why.back.api, "the page says so");

    world.moment.wall = start + 2 * HOUR;
    start_again(&world.db).unwrap();
    world.run_all();
    let times: Vec<i64> = api[1..].iter().map(|id| world.when(id).unwrap()).collect();
    assert_eq!(
        times[0],
        start + 2 * HOUR + 2_984,
        "the refused one goes first"
    );
    for pair in times.windows(2) {
        assert!(pair[1] - pair[0] >= 15_000);
    }
}

#[test]
fn without_the_pace_a_send_still_waits_for_what_is_no_pace() {
    let mut world = World::new();
    world.set(no_rest);
    world.api(false);
    let first = world.ticket("api", "a", "ok");
    let second = world.ticket("api", "b", "ok");
    let start = world.moment.wall;
    // Tried again after its wait, and the line in order behind it.
    world.step(Answer::Loses).unwrap();
    let json = |world: &World, held: Option<Hold>, ticket: &str| {
        let tickets = world.tickets();
        let mut line: Vec<Waiting> = tickets.iter().map(Ticket::waiting).collect();
        line[0].held = held;
        let pace = status(&world.db, &world.moment, &line, ticket)
            .unwrap()
            .unwrap();
        serde_json::to_value(pace).unwrap()
    };
    assert_eq!(
        json(&world, None, &first),
        serde_json::json!({"phase": "backoff", "blocked-by": "retry-backoff",
            "send-at": start + 30_000, "unpaced": true})
    );
    assert_eq!(
        json(&world, None, &second),
        serde_json::json!({"phase": "waiting-turn", "unpaced": true})
    );
    assert_eq!(
        json(&world, Some(Hold::ColdChats), &first),
        serde_json::json!({"phase": "waiting-limits", "blocked-by": "cold-chats", "unpaced": true})
    );
    world.moment.online = false;
    world.moment.wall += 30_000;
    assert_eq!(world.step(Answer::Takes).unwrap(), None, "offline");
    assert_eq!(blocked(&world, &first).1, Some(BlockedBy::Offline));
    world.moment.online = true;
    // A clock set back holds what is paced, and is counted at the latest time.
    let paced = world.ticket("answer", "c", "ok");
    world.moment.wall = start - HOUR;
    world.step(Answer::Takes).unwrap();
    assert_eq!(
        world.when(&first),
        None,
        "its next try is later than the mark"
    );
    world.moment.wall = start + 30_000;
    world.run(start + 30_000);
    let sent = world.reserved().len();
    let third = world.ticket("api", "d", "ok");
    world.moment.wall = start - HOUR;
    world.step(Answer::Takes).unwrap();
    assert_eq!(world.when(&third), Some(start - HOUR));
    assert_eq!(world.reserved()[sent].0, start + 30_000);
    world.run_all();
    assert!(world.when(&paced).is_some() && world.when(&second).is_some());
}

#[test]
fn a_batch_gives_way_to_an_api_send_that_waits_for_another_try() {
    let mut world = World::new();
    world.set(no_rest);
    world.api(false);
    let part = batch(&world, "b", None, 1).remove(0);
    let ready = world.step(Answer::Takes).unwrap().unwrap();
    let api = world.ticket("api", "a", "ok");
    world.moment.wall = ready;
    world.step(Answer::Loses).unwrap();
    world.run_all();
    assert_eq!(world.when(&api), Some(ready + 30_000));
    // Both tries count, and a batch may use two of the three a minute.
    assert_eq!(world.when(&part), Some(ready + MINUTE));
}

#[test]
fn a_clock_set_back_does_not_undo_a_stop() {
    let mut world = World::new();
    world.set(no_rest);
    world.ticket("batch/b/-/unpaced", "a", "ok");
    world.step(Answer::Refuses).unwrap();
    world.moment.wall -= HOUR;
    let mark = world.moment.wall + HOUR;
    assert_eq!(world.step(Answer::Takes).unwrap(), Some(mark));
    assert!(world.arrived.is_empty());
}
