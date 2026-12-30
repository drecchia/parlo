//! Sending hours by day, a closed day and a rest with no sleep of its own,
//! checked through the public interface only.

use send_pacing::{
    Blocker, Components, Config, Days, Hours, Pacer, Plan, RestKind, RestSeed, Sends, TimeOfDay,
    TimeZone,
};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const SEED: RestSeed = RestSeed::from_bits(0x5eed);

fn at(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

fn hours(text: &str) -> Hours {
    text.parse().unwrap()
}

/// Monday to Friday, Saturday and Sunday, and no other rest.
fn week(weekdays: &str, saturday: &str, sunday: &str) -> Config {
    let mut config = Config::default();
    config.rest = false;
    config.set_hours(Days::Weekdays, hours(weekdays));
    config.set_hours(Days::Saturday, hours(saturday));
    config.set_hours(Days::Sunday, hours(sunday));
    config
}

fn pacer(config: Config, zone: &str) -> Pacer {
    Pacer::new(config, TimeZone::posix(zone).unwrap()).unwrap()
}

const UTC: &str = "UTC0";
const NEW_YORK: &str = "EST5EDT,M3.2.0,M11.1.0";
/// Clocks change at midnight, so one midnight a year does not exist and one
/// happens twice (São Paulo's rule until 2019).
const AT_MIDNIGHT: &str = "<-03>3<-02>,M10.3.0/0,M2.3.0/0";

fn ready(at: i64) -> Plan {
    Plan {
        started_at: at,
        ready_at: at,
        components: Components::default(),
        profile: 1_000,
        variation: 1_000,
        jitter_ms: 0,
        capped: false,
        new_chat: false,
        read_words: 0,
        read_messages: 0,
        resumed_at: at,
        done_ms: 0,
    }
}

fn rest(pacer: &Pacer, moment: &str) -> Option<(i64, i64)> {
    pacer
        .rest_at(at(moment), SEED)
        .map(|rest| (rest.from, rest.until))
}

#[test]
fn days_set_to_the_same_hours_rest_as_one_window_does() {
    for zone in [UTC, NEW_YORK, AT_MIDNIGHT] {
        for (start, end) in [("22:00", "08:00"), ("01:00", "05:00"), ("00:00", "08:00")] {
            let mut one = Config::default();
            one.quiet_start = start.parse().unwrap();
            one.quiet_end = end.parse().unwrap();
            let mut by_day = one.clone();
            by_day.saturday = Some(one.hours(Days::Weekdays));
            by_day.sunday = Some(one.hours(Days::Weekdays));
            let (one, by_day) = (pacer(one, zone), pacer(by_day, zone));
            // Every 11 hours of 400 days, over both clock changes.
            let mut moment = at("2026-01-01T00:00:00Z");
            for _ in 0..400 * 24 / 11 {
                assert_eq!(
                    one.rest_at(moment, SEED),
                    by_day.rest_at(moment, SEED),
                    "{zone} {start}-{end} at {moment}"
                );
                moment += 11 * HOUR;
            }
        }
    }
}

#[test]
fn a_closed_sunday_rests_from_saturday_night_to_monday() {
    let config = || week("08:00-22:00", "09:00-13:00", "closed");
    let pacer_utc = pacer(config(), UTC);
    // 2026-01-03 is a Saturday.
    let whole = Some((at("2026-01-03T13:00:00Z"), at("2026-01-05T08:00:00Z")));
    for moment in [
        "2026-01-03T13:00:00Z",
        "2026-01-04T00:00:00Z",
        "2026-01-04T12:00:00Z",
    ] {
        assert_eq!(rest(&pacer_utc, moment), whole, "{moment}");
    }
    assert_eq!(rest(&pacer_utc, "2026-01-03T12:59:59Z"), None);
    assert_eq!(rest(&pacer_utc, "2026-01-05T08:00:00Z"), None);
    // Friday night ends when Saturday opens.
    assert_eq!(
        rest(&pacer_utc, "2026-01-02T23:00:00Z"),
        Some((at("2026-01-02T22:00:00Z"), at("2026-01-03T09:00:00Z")))
    );

    // The clocks change on that Sunday: spring, then autumn.
    let new_york = pacer(config(), NEW_YORK);
    for (queued, monday) in [
        ("2026-03-08T02:30:00Z", "2026-03-09T12:00:00Z"),
        ("2026-11-01T02:30:00Z", "2026-11-02T13:00:00Z"),
    ] {
        let schedule = new_york.schedule(&ready(at(queued)), &Sends::default(), None, 0, SEED);
        assert_eq!(schedule.at, at(monday));
        assert_eq!(schedule.blocked_by, Blocker::QuietWindow);
    }
}

#[test]
fn closed_days_leave_no_hole_where_midnight_moves() {
    let pacer = pacer(week("08:00-22:00", "closed", "closed"), AT_MIDNIGHT);
    // Sunday 2026-10-18 starts at 01:00; Sunday 2026-02-15 after 23:00 twice.
    for (friday, monday) in [
        ("2026-10-17T01:00:00Z", "2026-10-19T10:00:00Z"),
        ("2026-02-14T00:00:00Z", "2026-02-16T11:00:00Z"),
    ] {
        let (friday, monday) = (at(friday), at(monday));
        assert_eq!(pacer.rest_at(friday - 1, SEED), None);
        let mut moment = friday;
        while moment < monday {
            let rest = pacer.rest_at(moment, SEED).unwrap();
            assert_eq!(rest.until, monday, "at {moment}");
            moment += 10 * MINUTE;
        }
        assert_eq!(pacer.rest_at(monday, SEED), None);
    }
}

#[test]
fn hours_past_midnight_stop_at_a_closed_day_only() {
    let late = pacer(week("18:00-02:00", "10:00-12:00", "closed"), UTC);
    // Friday's go on until 02:00 of an open Saturday.
    assert_eq!(rest(&late, "2026-01-03T01:59:59Z"), None);
    assert_eq!(
        rest(&late, "2026-01-03T02:00:00Z"),
        Some((at("2026-01-03T02:00:00Z"), at("2026-01-03T10:00:00Z")))
    );
    let closed = pacer(week("18:00-02:00", "closed", "closed"), UTC);
    assert_eq!(
        rest(&closed, "2026-01-03T00:00:00Z").map(|rest| rest.1),
        Some(at("2026-01-05T18:00:00Z"))
    );
}

#[test]
fn an_all_day_saturday_has_no_limit_by_hour() {
    let pacer = pacer(week("08:00-22:00", "all_day", "08:00-22:00"), UTC);
    assert_eq!(
        rest(&pacer, "2026-01-02T23:00:00Z"),
        Some((at("2026-01-02T22:00:00Z"), at("2026-01-03T00:00:00Z")))
    );
    assert_eq!(rest(&pacer, "2026-01-03T03:00:00Z"), None);
    assert_eq!(
        rest(&pacer, "2026-01-04T00:00:00Z"),
        Some((at("2026-01-04T00:00:00Z"), at("2026-01-04T08:00:00Z")))
    );
}

#[test]
fn a_week_with_no_open_day_holds_without_looping() {
    let pacer = pacer(week("closed", "closed", "closed"), UTC);
    let start = at("2026-01-01T12:00:00Z");
    let mut plan = ready(start);
    plan.ready_at += 1_000;
    assert_eq!(pacer.prepared_at(&plan, SEED), i64::MAX);
}

#[test]
fn a_closed_week_leaves_the_weekend() {
    let mut config = Config::default();
    config.rest = false;
    config.weekdays_closed = true;
    let pacer = pacer(config, UTC);
    // Sunday evening to Saturday morning, longer than one look at the days.
    let sunday = at("2026-01-04T22:00:00Z");
    assert_eq!(pacer.rest_at(sunday - 1, SEED), None);
    assert_eq!(pacer.start_at(sunday, SEED), at("2026-01-10T08:00:00Z"));
}

#[test]
fn with_no_sleep_of_its_own_the_day_opens_at_its_first_minute() {
    let mut config = Config::default();
    config.set_hours(Days::Weekdays, hours("06:00-20:00"));
    config.set_hours(Days::Saturday, hours("06:00-20:00"));
    config.set_hours(Days::Sunday, hours("closed"));
    let asleep = pacer(config.clone(), UTC);
    config.sleep = false;
    let pacer = pacer(config, UTC);
    let first = at("2026-01-05T00:00:00Z"); // a Monday
    let mut held = 0;
    for day in 0..70 {
        let midnight = first + day * DAY;
        let opens = midnight + 6 * HOUR;
        let rests = pacer.rests(midnight, midnight + DAY, SEED);
        assert!(rests.iter().all(|rest| rest.kind != RestKind::Sleep));
        let breaks: Vec<_> = rests
            .iter()
            .filter(|rest| rest.kind != RestKind::QuietWindow)
            .collect();
        if day % 7 == 6 {
            assert!(breaks.is_empty(), "nothing to rest from on a closed day");
            continue;
        }
        let rest = pacer.rest_at(opens - 1, SEED).unwrap();
        assert_eq!(rest.until, opens, "day {day}");
        held += u32::from(asleep.rest_at(opens, SEED).is_some());
        // Its breaks are there, inside the hours: 14 of them hold two blocks
        // of short ones and a meal at least.
        let of = |kind| breaks.iter().filter(|rest| rest.kind == kind).count();
        assert_eq!(of(RestKind::ShortBreak), 4, "day {day}");
        assert!(of(RestKind::LongBreak) >= 1, "day {day}");
        for rest in breaks {
            assert!(rest.from >= opens && rest.until <= opens + 14 * HOUR);
        }
    }
    assert!(held > 0, "a night of its own runs past 06:00");
}

#[test]
fn the_hours_of_a_moment_are_the_ones_it_is_in_or_waits_for() {
    let pacer = pacer(week("18:00-02:00", "10:00-12:00", "closed"), UTC);
    let friday = Some((at("2026-01-02T18:00:00Z"), at("2026-01-03T02:00:00Z")));
    let saturday = Some((at("2026-01-03T10:00:00Z"), at("2026-01-03T12:00:00Z")));
    for (moment, expected) in [
        ("2026-01-02T09:00:00Z", friday),
        ("2026-01-02T20:00:00Z", friday),
        ("2026-01-03T01:00:00Z", friday),
        ("2026-01-03T02:00:00Z", saturday),
        ("2026-01-03T12:00:00Z", None),
        ("2026-01-04T12:00:00Z", None),
    ] {
        assert_eq!(pacer.hours_at(at(moment)), expected, "{moment}");
    }
}

#[test]
fn setting_a_day_leaves_the_others_as_they_were() {
    let mut config = Config::default();
    let all: Hours = hours("08:00-22:00");
    for days in [Days::Weekdays, Days::Saturday, Days::Sunday] {
        assert_eq!(config.hours(days), all);
    }
    config.set_hours(Days::Weekdays, Hours::Closed);
    assert_eq!(config.hours(Days::Weekdays), Hours::Closed);
    assert_eq!(config.hours(Days::Saturday), all);
    config.set_hours(Days::Weekdays, hours("09:00-18:00"));
    assert_eq!(config.hours(Days::Weekdays), hours("09:00-18:00"));
    assert_eq!(config.hours(Days::Sunday), all);
    config.set_hours(Days::Weekdays, Hours::AllDay);
    assert_eq!(config.hours(Days::Weekdays), Hours::AllDay);
    assert_eq!(config.hours(Days::Saturday), all);
    // Equal times mean the whole day, here as in the quiet window.
    config.set_hours(Days::Sunday, hours("08:00-08:00"));
    assert_eq!(config.hours(Days::Sunday), Hours::AllDay);
}

#[test]
fn hours_that_are_none_are_refused_and_repaired() {
    let mut config = Config::default();
    config.saturday = Some(Hours::Between {
        from: TimeOfDay {
            hour: 24,
            minute: 0,
        },
        to: TimeOfDay { hour: 8, minute: 0 },
    });
    config.sunday = Some(Hours::Closed);
    assert_eq!(config.validate().unwrap_err().field(), "saturday");
    let (repaired, fields) = config.repaired();
    assert_eq!(fields, ["saturday"]);
    assert_eq!(repaired.saturday, None);
    assert_eq!(repaired.sunday, Some(Hours::Closed));
    for bad in [
        "",
        "Closed",
        "08:00",
        "8:00-22:00",
        "08:00-24:00",
        "all day",
    ] {
        assert!(bad.parse::<Hours>().is_err(), "{bad}");
    }
}

#[cfg(feature = "serde")]
#[test]
fn an_older_file_reads_as_it_did_and_every_field_is_written() {
    let old = r#"{"quiet_start": "21:00", "quiet_end": "09:00", "per_hour": 20}"#;
    let config: Config = serde_json::from_str(old).unwrap();
    let mut expected = Config::default();
    expected.quiet_start = TimeOfDay::new(21, 0).unwrap();
    expected.quiet_end = TimeOfDay::new(9, 0).unwrap();
    expected.per_hour = 20;
    assert_eq!(config, expected);

    let mut config = week("closed", "09:30-13:00", "all_day");
    config.sleep = false;
    let json = serde_json::to_value(&config).unwrap();
    assert_eq!(json["saturday"], "09:30-13:00");
    assert_eq!(json["sunday"], "all_day");
    assert_eq!(json["weekdays_closed"], true);
    // The HTTP API reads field by field, and passes over a name that the
    // defaults' JSON does not have.
    let defaults = serde_json::to_value(Config::default()).unwrap();
    for name in json.as_object().unwrap().keys() {
        assert!(defaults.get(name).is_some(), "{name}");
    }
    assert_eq!(serde_json::from_value::<Config>(json).unwrap(), config);
}
