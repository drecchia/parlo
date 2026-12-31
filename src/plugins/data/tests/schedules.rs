use std::time::Duration;

use super::super::schedules::{Due, Launch, PER_PLUGIN, Schedules, set};
use super::*;

const HOUR: i64 = 60 * 60 * 1000;

fn at(connection: &Connection, key: &str, at: impl Into<Option<i64>>) {
    set(connection, true, PLUGIN, key, at.into()).unwrap();
}

fn due(schedules: &mut Schedules, connection: &Connection, now: i64) -> Vec<Due> {
    schedules.due(connection, now, 8, |_| true).unwrap()
}

#[test]
fn one_missed_is_delivered_once_and_says_how_late() {
    let connection = archive();
    at(&connection, "daily", HOUR);
    let mut schedules = Schedules::default();
    assert_eq!(due(&mut schedules, &connection, HOUR - 1), []);

    // Three days later, in the next Parlo.
    let mut schedules = Schedules::default();
    let late = due(&mut schedules, &connection, 73 * HOUR);
    assert_eq!(late.len(), 1);
    assert_eq!((late[0].late_ms, late[0].attempt), (72 * HOUR as u64, 0));
    assert_eq!(
        json!(late[0].payload(Some("1"))),
        json!({"key": "daily", "account": "1", "at": HOUR, "late-ms": 72 * HOUR})
    );
    assert_eq!(due(&mut schedules, &connection, 74 * HOUR), [], "under way");
    schedules.ended(&connection, late[0].seq);
    assert_eq!(due(&mut Schedules::default(), &connection, 99 * HOUR), []);
}

#[test]
fn one_handed_out_before_a_kill_comes_again_as_the_same() {
    let connection = archive();
    at(&connection, "daily", HOUR);
    let first = due(&mut Schedules::default(), &connection, HOUR).remove(0);
    // Killed here, and the clock was set back meanwhile.
    let mut schedules = Schedules::default();
    let again = due(&mut schedules, &connection, 0).remove(0);
    assert_eq!(again.id(Some("1")), first.id(Some("1")));
    assert_eq!((again.attempt, again.late_ms), (1, 0));
    // Answered inside a batch of the worker, which nothing may join: it does
    // not come again, and goes with the next look.
    connection.execute_batch("BEGIN").unwrap();
    schedules.ended(&connection, again.seq);
    connection.execute_batch("COMMIT").unwrap();
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM plugin_schedules"),
        1
    );
    assert_eq!(due(&mut schedules, &connection, 2 * HOUR), []);
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM plugin_schedules"),
        0
    );
}

#[test]
fn a_handler_that_sets_the_next_one_loses_neither() {
    let connection = archive();
    at(&connection, "daily", HOUR);
    let first = due(&mut Schedules::default(), &connection, HOUR).remove(0);
    at(&connection, "daily", 25 * HOUR);
    // Killed before it answered: it did not finish, so it comes again.
    let mut schedules = Schedules::default();
    let again = due(&mut schedules, &connection, HOUR).remove(0);
    assert_eq!((again.seq, again.at), (first.seq, HOUR));
    at(&connection, "daily", 25 * HOUR);
    schedules.ended(&connection, again.seq);
    assert_eq!(due(&mut schedules, &connection, 24 * HOUR), []);
    let next = due(&mut schedules, &connection, 25 * HOUR).remove(0);
    assert_eq!((next.at, next.attempt), (25 * HOUR, 0));
    assert_ne!(next.seq, first.seq);
    // Taken away by its own handler, it ends there.
    at(&connection, "daily", None);
    schedules.ended(&connection, next.seq);
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM plugin_schedules"),
        0
    );
}

#[test]
fn a_clock_set_back_neither_repeats_nor_loses_one() {
    let connection = archive();
    let mut schedules = Schedules::default();
    at(&connection, "a", 10 * HOUR);
    at(&connection, "b", 12 * HOUR);
    let a = due(&mut schedules, &connection, 10 * HOUR).remove(0);
    schedules.ended(&connection, a.seq);
    // Back to two o'clock.
    assert_eq!(due(&mut schedules, &connection, 2 * HOUR), []);
    assert_eq!(
        due(&mut schedules, &connection, 10 * HOUR),
        [],
        "`a` was heard"
    );
    assert_eq!(due(&mut schedules, &connection, 12 * HOUR)[0].key, "b");
}

#[test]
fn setting_the_same_moment_again_does_not_double_a_late_one() {
    let connection = archive();
    at(&connection, "k", HOUR);
    let mut schedules = Schedules::default();
    let late = due(&mut schedules, &connection, 9 * HOUR).remove(0);
    // As a plugin does that sets its schedules on `app.started`.
    at(&connection, "k", HOUR);
    schedules.ended(&connection, late.seq);
    assert_eq!(due(&mut schedules, &connection, 9 * HOUR), []);

    at(&connection, "k", 10 * HOUR);
    at(&connection, "k", 11 * HOUR);
    assert_eq!(due(&mut schedules, &connection, 10 * HOUR), [], "moved");
    at(&connection, "k", None);
    assert_eq!(due(&mut schedules, &connection, 11 * HOUR), []);
}

#[test]
fn a_plugin_that_is_off_gets_its_schedules_late() {
    let connection = archive();
    at(&connection, "k", HOUR);
    set(&connection, true, "acme.other", "k", Some(2 * HOUR)).unwrap();
    let mut schedules = Schedules::default();
    let on = |plugin: &str| plugin != PLUGIN;
    let found = schedules.due(&connection, 3 * HOUR, 8, on).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].plugin, "acme.other");
    assert_eq!(schedules.pause(&connection, 3 * HOUR, on).unwrap(), None);
    // It was turned off before the delivery reached it.
    schedules.interrupted(found[0].seq);
    let both = due(&mut schedules, &connection, 4 * HOUR);
    let told: Vec<_> = both
        .iter()
        .map(|one| (one.key.as_str(), one.attempt))
        .collect();
    assert_eq!(told, [("k", 0), ("k", 1)]);
}

#[test]
fn a_timer_looks_at_the_clock_again_soon() {
    let connection = archive();
    let mut schedules = Schedules::default();
    let pause = |schedules: &Schedules, now| schedules.pause(&connection, now, |_| true).unwrap();
    assert_eq!(pause(&schedules, 0), None);
    at(&connection, "k", HOUR);
    assert_eq!(pause(&schedules, 0), Some(Duration::from_secs(300)));
    assert_eq!(pause(&schedules, HOUR - 5), Some(Duration::from_millis(5)));
    assert_eq!(pause(&schedules, 2 * HOUR), Some(Duration::ZERO));
    due(&mut schedules, &connection, 2 * HOUR);
    assert_eq!(pause(&schedules, 2 * HOUR), None, "under way");
}

#[test]
fn schedules_go_with_the_account_and_the_plugin_and_are_counted() {
    let connection = archive();
    let long = "x".repeat(513);
    for key in ["", "a\0", &long] {
        let refused = set(&connection, true, PLUGIN, key, Some(1)).unwrap_err();
        assert_eq!(refused.code, code::INVALID_PARAMS);
    }
    for key in 0..PER_PLUGIN {
        at(&connection, &key.to_string(), 1);
    }
    let refused = set(&connection, true, PLUGIN, "more", Some(1)).unwrap_err();
    assert_eq!(refused.code, code::TOO_LARGE);
    at(&connection, "0", 2);
    set(&connection, true, "acme.other", "more", Some(1)).unwrap();
    assert!(
        count(
            &connection,
            "SELECT bytes FROM plugin_usage WHERE plugin = 'parlo.fixture'"
        ) > 100 * PER_PLUGIN
    );
    forget_plugin(&connection, PLUGIN).unwrap();
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM plugin_schedules"),
        1
    );

    let mut schedules = Schedules::default();
    let old = due(&mut schedules, &connection, 1).remove(0);
    lifecycle::account_unlinked(&connection).unwrap();
    assert_eq!(due(&mut schedules, &connection, 1), []);
    // An answer from before the unlink takes nothing of the next account.
    set(&connection, true, "acme.other", "more", Some(1)).unwrap();
    schedules.ended(&connection, old.seq);
    assert_eq!(due(&mut schedules, &connection, 1).len(), 1);
}

#[test]
fn the_start_is_told_once_for_each_account() {
    let mut launch = Launch::default();
    assert!(launch.opened("1") && launch.opened("2"));
    assert!(!launch.opened("1"), "it closed and opened again");
}
