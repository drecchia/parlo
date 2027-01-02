//! Hours, quotas and the ledger, across kills, clocks and changed settings.

use super::*;
use crate::plugins::outbox::Caps;

#[test]
fn a_line_goes_at_the_times_of_the_http_api() {
    // The fifty texts of the HTTP API's own tests, with its limits alone.
    let mut world = World::new();
    world.set(no_rest);
    let start = world.moment.wall;
    for chat in 0..50 {
        world.ticket("prepared", &format!("{chat}@s.whatsapp.net"), "ok");
    }
    world.run_all();
    let offsets: Vec<i64> = world.arrived.iter().map(|(at, _)| at - start).collect();
    assert_eq!(offsets.len(), 50);
    assert_eq!(offsets[..4], [2_984, 17_984, 32_984, 62_984]);
    assert_eq!(offsets[29], 572_984);
    assert_eq!(offsets[30], 3_602_984);
    assert_eq!(offsets[49], 3_977_984);
}

#[test]
fn a_send_can_leave_at_the_minute_the_day_opens() {
    let mut world = World::new();
    world.set(|settings| {
        for days in [Days::Weekdays, Days::Saturday, Days::Sunday] {
            settings.pace.set_hours(days, hours("06:00-20:00"));
        }
    });
    // Prepared before the night, and Parlo was offline when it was due.
    world.moment.wall = at("2026-01-01T19:59:00Z");
    let ticket = world.ticket("prepared", "a", "ok");
    world.moment.online = false;
    world.run(at("2026-01-01T19:59:30Z"));
    world.moment.online = true;
    world.moment.wall = at("2026-01-01T20:00:00Z");
    world.run_all();
    assert_eq!(world.when(&ticket), Some(at("2026-01-02T06:00:00Z")));
}

#[test]
fn saturday_night_waits_for_monday_over_a_clock_change() {
    let zone = || TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
    for (night, monday) in [
        ("2026-03-08T03:30:00Z", "2026-03-09T12:00:00Z"),
        ("2026-11-01T02:30:00Z", "2026-11-02T13:00:00Z"),
        // No change that weekend.
        ("2026-06-07T02:30:00Z", "2026-06-08T12:00:00Z"),
    ] {
        let mut world = World::new();
        world.moment.zone = zone();
        world.moment.wall = at(night);
        world.set(|settings| settings.pace.set_hours(Days::Sunday, Hours::Closed));
        let ticket = world.ticket("prepared", "a", "ok");
        world.run_all();
        // It prepares once the day opens.
        assert_eq!(world.when(&ticket), Some(at(monday) + 2_984), "{night}");
    }
}

#[test]
fn a_kill_between_the_reservation_and_the_send_counts_and_repeats_nothing() {
    let mut world = World::new();
    world.set(no_rest);
    let first = world.ticket("prepared", "a", "ok");
    let second = world.ticket("prepared", "b", "ok");
    world.moment.wall += 1;
    // One commit draws the seed, one stores the preparation.
    while world.step(Answer::Takes).unwrap().is_some_and(|at| {
        world.moment.wall = world.moment.wall.max(at);
        at > i64::MIN && at > world.moment.wall
    }) {}
    let reserved_at = world.moment.wall;
    fuse::light(1);
    assert!(
        world.step(Answer::Takes).is_err(),
        "killed before the end is stored"
    );
    assert!(world.arrived.is_empty(), "and before the network");
    world.restart();
    assert_eq!(world.reserved(), [(reserved_at, first.clone())]);
    world.run_all();
    assert_eq!(world.state_of(&first), "unknown", "it may have left");
    assert_eq!(world.when(&first), None);
    assert_eq!(
        world.when(&second),
        Some(reserved_at + 15_000),
        "it counted"
    );
}

#[test]
fn a_batch_killed_after_any_step_goes_on_and_sends_no_part_twice() {
    for steps in 0.. {
        let mut world = World::new();
        world.set(no_rest);
        let mut tickets = batch(&world, "b", None, 4);
        tickets.push(world.ticket("answer", "q", "yes"));
        fuse::light(steps);
        while !fuse::burnt() {
            match world.step(Answer::Takes) {
                Ok(Some(at)) => world.moment.wall = world.moment.wall.max(at),
                Ok(None) | Err(_) => break,
            }
        }
        let killed = fuse::burnt();
        world.restart();
        world.run_all();
        for ticket in &tickets {
            let times = world.arrived.iter().filter(|(_, id)| id == ticket).count();
            match world.state_of(ticket).as_str() {
                "sent" => assert_eq!(times, 1, "after {steps}"),
                // Reserved, and killed before its end was stored.
                "unknown" => assert!(killed && times <= 1),
                state => panic!("{ticket} is {state} after {steps}"),
            }
        }
        let mut counted: Vec<String> = world.reserved().into_iter().map(|row| row.1).collect();
        counted.sort_unstable();
        tickets.sort_unstable();
        assert_eq!(counted, tickets, "each once, after {steps}");
        if !killed {
            assert!(steps > 15, "it was killed after each of them");
            break;
        }
    }
}

#[test]
fn a_reservation_is_written_with_its_ticket_or_not_at_all() {
    let mut world = World::new();
    world.set(no_rest);
    let id = world.ticket("answer", "a", "ok");
    let tickets = world.tickets();
    let line = [tickets[0].waiting()];
    let Turn::Send(reservation) = world.turn(&line).unwrap() else {
        panic!("nothing holds the first answer");
    };
    assert!(
        reservation.write(&world.db).is_err(),
        "outside of a transaction"
    );
    assert!(world.reserved().is_empty());

    let transaction = world.db.unchecked_transaction().unwrap();
    assert!(reservation.write(&world.db).unwrap());
    drop(transaction);
    assert!(
        world.reserved().is_empty(),
        "it went with the ticket's write"
    );

    // Something else was sent in between, or a limit changed.
    let transaction = world.db.unchecked_transaction().unwrap();
    own(&world.db, world.moment.wall).unwrap();
    assert!(!reservation.write(&world.db).unwrap());
    drop(transaction);
    assert!(world.reserve(&reservation).unwrap());
    assert!(!world.reserve(&reservation).unwrap(), "not twice");
    assert_eq!(world.reserved(), [(world.moment.wall, id)]);
}

#[test]
fn a_failed_try_stays_counted() {
    let mut world = World::new();
    world.set(no_rest);
    let ticket = world.ticket("prepared", "a", "ok");
    let mut tries = Vec::new();
    while let Some(next) = world.step(Answer::Loses).unwrap() {
        tries.push(world.reserved().len());
        world.moment.wall = world.moment.wall.max(next);
    }
    assert_eq!(world.state_of(&ticket), "failed");
    assert_eq!(world.reserved().len(), 5, "each of the five tries");
    assert!(tries.is_sorted());
    // 30 s after the first, then twice as long each time.
    let at: Vec<i64> = world.reserved().iter().map(|(at, _)| *at).collect();
    let waits: Vec<i64> = at
        .windows(2)
        .map(|pair| (pair[1] - pair[0]) / SECOND)
        .collect();
    assert_eq!(
        waits,
        [60, 60, 120, 240],
        "the first two by the chat's interval"
    );
}

#[test]
fn a_lower_limit_holds_the_very_next_part_of_a_batch_and_a_higher_one_is_no_burst() {
    let mut world = World::new();
    world.set(no_rest);
    batch(&world, "b", None, 40);
    let start = world.moment.wall;
    world.run(start + 2 * MINUTE);
    let sent = world.arrived.len();
    assert!((3..=5).contains(&sent), "{sent} at two a minute");
    // Three an hour, and a batch may use two of them: they are used already.
    world.set(|settings| settings.pace.per_hour = 3);
    world.run(world.arrived[sent - 2].0 + HOUR - 1);
    assert_eq!(world.arrived.len(), sent, "not one more");
    world.run(start + 3 * HOUR);
    let lowered = world.arrived.len();
    assert!(lowered > sent && lowered <= sent + 6);

    world.set(|settings| {
        settings.pace.per_hour = 60;
        settings.pace.per_minute = 6;
    });
    let raised = world.moment.wall;
    world.run(raised + 10 * MINUTE);
    let times: Vec<i64> = world.arrived.iter().map(|(at, _)| *at).collect();
    assert!(times.len() > lowered + 10);
    for pair in times.windows(2) {
        assert!(pair[1] - pair[0] >= 15 * SECOND);
    }
}

#[test]
fn new_hours_keep_the_work_a_preparation_did() {
    let mut world = World::new();
    world.set(|settings| settings.pace.rest = false);
    let text = "palavra ".repeat(40);
    let ticket = world.ticket("prepared", "a", &text);
    let start = world.moment.wall;
    let Some(ready) = world.step(Answer::Takes).unwrap() else {
        panic!("it prepares");
    };
    assert!(ready - start > 60_000);
    // Half a minute in, the day closes; tomorrow only the rest is left.
    world.moment.wall = start + 30_000;
    world.set(|settings| {
        settings
            .pace
            .set_hours(Days::Weekdays, hours("08:00-10:00"))
    });
    world.run_all();
    let tomorrow = at("2026-01-02T08:00:00Z");
    assert_eq!(world.when(&ticket), Some(tomorrow + ready - start - 30_000));
}

#[test]
fn a_preparation_that_ended_is_told_as_it_was() {
    let mut world = World::new();
    world.set(|settings| settings.pace.rest = false);
    let ticket = world.ticket("prepared", "a", "ok");
    world.run_all();
    let told = |world: &World| status(&world.db, &world.moment, &[], &ticket).unwrap();
    let before = told(&world);
    assert!(before.is_some());
    // By these hours it could not have been prepared then.
    world.set(|settings| {
        settings
            .pace
            .set_hours(Days::Weekdays, hours("14:00-22:00"))
    });
    assert_eq!(told(&world), before);
}

#[test]
fn a_clock_set_back_waits_and_one_that_jumps_frees_only_one() {
    let mut world = World::new();
    world.set(no_rest);
    let first = world.ticket("prepared", "a", "ok");
    let second = world.ticket("prepared", "b", "ok");
    let start = world.moment.wall;
    world.step(Answer::Takes).unwrap();
    world.moment.wall = start - HOUR;
    assert_eq!(
        world.step(Answer::Takes).unwrap(),
        Some(start),
        "until it catches up"
    );
    let day = start + 24 * HOUR;
    world.moment.wall = day;
    world.run(day);
    assert_eq!(world.when(&first), Some(day));
    assert_eq!(world.when(&second), None);
    world.run_all();
    assert_eq!(world.when(&second), Some(day + 15_000));
}

#[test]
fn another_account_starts_with_an_empty_ledger() {
    let mut world = World::new();
    world.set(|settings| settings.pace.per_day = 100);
    world.ticket("answer", "a", "ok");
    world.run_all();
    assert_eq!(world.reserved().len(), 1);
    // Unlinked by a program that does not know these tables.
    world.db.execute("DELETE FROM meta", []).unwrap();
    assert_eq!(settings(&world.db).unwrap(), Settings::default());
    open(&world.db, world.moment.wall).unwrap();
    assert!(!ledger::exists(&world.db, "plugin_pacing_sends").unwrap());
    // Here, before the next open.
    world.ticket("answer", "b", "ok");
    world.run_all();
    world.db.execute("DELETE FROM meta", []).unwrap();
    world.ticket("answer", "c", "ok");
    world.moment.wall += 1;
    world.run_all();
    assert_eq!(world.reserved().len(), 1, "only its own");
}

#[test]
fn a_privacy_id_that_became_a_number_keeps_its_sends() {
    let mut world = World::new();
    world.set(no_rest);
    world.ticket("answer", "7@lid", "ok");
    let start = world.moment.wall;
    world.run_all();
    world
        .db
        .execute_batch(
            "INSERT INTO lids VALUES ('7', '1555');
             UPDATE messages SET chat = '1555@s.whatsapp.net' WHERE chat = '7@lid';",
        )
        .unwrap();
    // Said in the transaction of the merge, and done before the next turn.
    chat_moved(&world.db).unwrap();
    let next = world.first("answer", "1555@s.whatsapp.net", "ok");
    world.run_all();
    assert_eq!(
        world.when(&next),
        Some(start + MINUTE),
        "the chat's interval"
    );
}

#[test]
fn what_no_limit_counts_goes_and_the_rest_stays() {
    let mut world = World::new();
    world.set(no_rest);
    world.ticket("prepared", "a", "ok");
    world.run_all();
    world.moment.wall += 23 * HOUR;
    let kept = world.ticket("prepared", "b", "ok");
    world.run_all();
    world.moment.wall += 2 * HOUR;
    world.restart();
    let left: Vec<String> = world
        .reserved()
        .into_iter()
        .map(|(_, ticket)| ticket)
        .collect();
    assert_eq!(left, std::slice::from_ref(&kept));
    world
        .db
        .execute("DELETE FROM plugin_tickets WHERE id = ?1", [&kept])
        .unwrap();
    world.restart();
    assert_eq!(status(&world.db, &world.moment, &[], &kept).unwrap(), None);
    assert_eq!(
        world.reserved().len(),
        1,
        "a send counts without its ticket"
    );
}

#[test]
fn a_message_received_is_read_once() {
    let mut world = World::new();
    world.set(no_rest);
    let now = world.moment.wall / 1000;
    world.wrote("a", false, now - 60, "one two three four five");
    world.wrote("a", true, now - 50, "mine is not read");
    world.wrote("a", false, now - 25 * 3600, "too old to read again");
    let first = world.first("prepared", "a", "ok");
    let second = world.first("prepared", "a", "ok");
    world.run_all();
    let words = |ticket: &str| {
        let pace = status(&world.db, &world.moment, &[], ticket)
            .unwrap()
            .unwrap();
        assert_eq!(pace.phase, None, "it ended");
        pace.preparation.unwrap().read_words
    };
    assert_eq!((words(&first), words(&second)), (5, 0));
}

#[test]
fn the_preparation_of_an_ended_send_stays_as_long_as_its_answer() {
    let mut world = World::new();
    world.set(no_rest);
    let ticket = world.ticket("prepared", "a", "ok");
    world.run_all();
    world
        .db
        .execute_batch(
            "CREATE TABLE plugin_ticket_ends (id TEXT PRIMARY KEY, plugin TEXT, token TEXT,
                ended_at INTEGER, answer TEXT);
             INSERT INTO plugin_ticket_ends (id) SELECT id FROM plugin_tickets;
             DELETE FROM plugin_tickets;",
        )
        .unwrap();
    let told = |world: &World| status(&world.db, &world.moment, &[], &ticket).unwrap();
    world.restart();
    assert!(told(&world).unwrap().preparation.is_some());
    world
        .db
        .execute("DELETE FROM plugin_ticket_ends", [])
        .unwrap();
    world.restart();
    assert_eq!(told(&world), None);
}

#[test]
fn the_limits_of_plugins_are_kept_beside_the_pace() {
    let world = World::new();
    assert_eq!(caps(&world.db).unwrap(), Caps::default());
    let own = Caps {
        sends: 7,
        sends_to_chat: 0,
        cold_chats: 3,
        paused: false,
    };
    save_caps(&world.db, own).unwrap();
    world.set(|settings| settings.new_people = 1);
    assert_eq!(
        caps(&world.db).unwrap(),
        own,
        "a save of the pace leaves them"
    );
    world
        .db
        .execute("UPDATE plugin_pacing SET caps = '7'", [])
        .unwrap();
    assert!(
        caps(&world.db).unwrap().paused,
        "nothing goes past a lost limit"
    );
}
