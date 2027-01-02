//! The account's rest (the quiet window, and each day's sleep and breaks),
//! checked through the public interface only.

use send_pacing::{
    Blocker, Components, Config, Pacer, Plan, Rest, RestKind, RestSeed, Sends, TimeOfDay, TimeZone,
};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const SEED: RestSeed = RestSeed::from_bits(0x5eed);
/// No current time: the schedule by the limits and the rest alone.
const NO_CLOCK: i64 = 0;

fn at(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

/// São Paulo (UTC-3, no daylight saving time since 2019), as a POSIX rule:
/// builds without a time zone database (Nix's sandbox has none) run it too.
fn sao_paulo() -> TimeZone {
    TimeZone::posix("<-03>3").unwrap()
}

fn new_york() -> TimeZone {
    TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap()
}

fn pacer(config: Config) -> Pacer {
    Pacer::new(config, sao_paulo()).unwrap()
}

/// A plan of `work` ms starting at `start`, no jitter, no checkpoint.
fn plan(start: i64, work: i64) -> Plan {
    Plan {
        started_at: start,
        ready_at: start + work,
        components: Components::default(),
        profile: 1_000,
        variation: 1_000,
        jitter_ms: 0,
        capped: false,
        new_chat: false,
        read_words: 0,
        read_messages: 0,
        resumed_at: start,
        done_ms: 0,
    }
}

/// Local minutes past midnight of `at` in São Paulo.
fn local_minutes(at: i64) -> i64 {
    let local = sao_paulo().to_datetime(jiff::Timestamp::from_millisecond(at).unwrap());
    i64::from(local.hour()) * 60 + i64::from(local.minute())
}

/// The union of `rests` as plain intervals, by a separate implementation.
fn union(rests: &[Rest]) -> Vec<(i64, i64)> {
    let mut sorted: Vec<(i64, i64)> = rests.iter().map(|rest| (rest.from, rest.until)).collect();
    sorted.sort();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (from, until) in sorted {
        match merged.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(until),
            _ => merged.push((from, until)),
        }
    }
    merged
}

/// When `work` ms of time awake from `start` end, by a separate walk.
fn reference_end(merged: &[(i64, i64)], start: i64, work: i64) -> i64 {
    let (mut time, mut left) = (start, work);
    if left == 0 {
        return start;
    }
    for &(from, until) in merged {
        if until <= time {
            continue;
        }
        if from > time {
            if from - time >= left {
                return time + left;
            }
            left -= from - time;
        }
        time = time.max(until);
    }
    time + left
}

#[test]
fn sixty_days_keep_every_rule() {
    let pacer = pacer(Config::default());
    let first = at("2026-01-05T03:00:00Z"); // Monday 00:00 in São Paulo
    let (mut dinners, mut shorts) = (0, Vec::new());
    for day in 0..60 {
        let from = first + day * DAY;
        let rests = pacer.rests(from, from + DAY, SEED);
        let starting = |kind| {
            rests.iter().filter(move |rest| {
                rest.kind == kind && rest.from >= from && rest.from < from + DAY
            })
        };
        // One night, from 22:30 to 23:30, of 7 h 15 to 8 h 45.
        let nights: Vec<_> = starting(RestKind::Sleep).collect();
        assert_eq!(nights.len(), 1, "day {day}");
        assert!((22 * 60 + 30..=23 * 60 + 30).contains(&local_minutes(nights[0].from)));
        assert!((435 * MINUTE..=525 * MINUTE).contains(&(nights[0].until - nights[0].from)));
        // A lunch every day, a dinner on some, 25 to 60 minutes each.
        let longs: Vec<_> = starting(RestKind::LongBreak).collect();
        assert!(matches!(longs.len(), 1 | 2), "day {day}");
        assert!((11 * 60 + 30..=13 * 60 + 30).contains(&local_minutes(longs[0].from)));
        if let Some(dinner) = longs.get(1) {
            dinners += 1;
            assert!((18 * 60 + 30..=20 * 60 + 30).contains(&local_minutes(dinner.from)));
        }
        for long in &longs {
            assert!((25 * MINUTE..=60 * MINUTE).contains(&(long.until - long.from)));
        }
        // Awake 08:00 to 22:00 here: 6 h, 6 h and a 2 h remainder, two
        // short breaks in each full block, at least 45 minutes apart.
        let day_shorts: Vec<_> = starting(RestKind::ShortBreak).collect();
        assert_eq!(day_shorts.len(), 4, "day {day}");
        for pair in day_shorts.windows(2) {
            assert!(pair[1].from - pair[0].until >= 45 * MINUTE, "day {day}");
        }
        for short in &day_shorts {
            assert!((8 * 60..22 * 60).contains(&local_minutes(short.from)));
            shorts.push(short.until - short.from);
        }
    }
    assert!(
        (20..=40).contains(&dinners),
        "about half the days: {dinners}"
    );
    assert!(
        shorts
            .iter()
            .all(|length| (2 * MINUTE..=7 * MINUTE).contains(length))
    );
    // Lengths favour the middle: a triangle puts 3/4 in the middle half.
    let middle = shorts
        .iter()
        .filter(|length| (3 * MINUTE + 15_000..=5 * MINUTE + 45_000).contains(*length))
        .count();
    assert!(
        middle * 100 >= shorts.len() * 60,
        "{middle} of {}",
        shorts.len()
    );
}

#[test]
fn every_waking_period_gets_its_long_break_even_for_a_late_sleeper() {
    // Asleep from 03:00 for 10 h, no quiet window: the lunch window lies in
    // the night, so the break moves into the waking hours.
    let mut config = Config::default();
    config.quiet_start = TimeOfDay::new(0, 0).unwrap();
    config.quiet_end = TimeOfDay::new(0, 0).unwrap();
    config.sleep_start = TimeOfDay::new(3, 0).unwrap();
    config.sleep_ms = 10 * HOUR as u64;
    let pacer = pacer(config);
    let first = at("2026-01-05T03:00:00Z");
    for day in 1..30 {
        let from = first + day * DAY;
        let rests = pacer.rests(from - DAY, from + 2 * DAY, SEED);
        let sleeps: Vec<&Rest> = rests.iter().filter(|r| r.kind == RestKind::Sleep).collect();
        // The waking hours of the day: from the night that ends in it to the next.
        let wake = sleeps
            .iter()
            .map(|r| r.until)
            .find(|end| (from..from + DAY).contains(end))
            .unwrap();
        let bed = sleeps
            .iter()
            .map(|r| r.from)
            .find(|start| *start > wake)
            .unwrap();
        let longs: Vec<&Rest> = rests
            .iter()
            .filter(|r| r.kind == RestKind::LongBreak && r.from >= wake && r.until <= bed)
            .collect();
        assert!(matches!(longs.len(), 1 | 2), "day {day}: {longs:?}");
        assert!(longs.iter().all(|r| r.until <= wake + 15 * HOUR));
    }
}

#[test]
fn a_night_stays_within_six_to_ten_hours_whatever_its_spread() {
    for (target, bounds) in [
        (6 * HOUR, 6 * HOUR..=7 * HOUR),
        (10 * HOUR, 9 * HOUR..=10 * HOUR),
    ] {
        let mut config = Config::default();
        config.sleep_ms = target as u64;
        config.sleep_spread_ms = HOUR as u64;
        let pacer = pacer(config);
        let first = at("2026-01-05T03:00:00Z");
        let nights: Vec<i64> = pacer
            .rests(first, first + 60 * DAY, SEED)
            .iter()
            .filter(|rest| rest.kind == RestKind::Sleep)
            .map(|rest| rest.until - rest.from)
            .collect();
        assert!(nights.len() >= 59);
        assert!(
            nights.iter().all(|length| bounds.contains(length)),
            "{target}"
        );
    }
}

#[test]
fn the_same_seed_gives_the_same_days_whatever_is_asked_first() {
    let a = pacer(Config::default());
    let b = pacer(Config::default());
    let monday = at("2026-01-05T03:00:00Z");
    let later = b.rests(monday + 3 * DAY, monday + 4 * DAY, SEED);
    let earlier = b.rests(monday, monday + DAY, SEED);
    assert_eq!(a.rests(monday + 3 * DAY, monday + 4 * DAY, SEED), later);
    assert_eq!(a.rests(monday, monday + DAY, SEED), earlier);
    // Another account's seed draws other days.
    assert_ne!(
        a.rests(monday, monday + DAY, RestSeed::from_bits(1)),
        earlier
    );
    // A seed is drawn once, from two draws.
    struct Fixed(Vec<u32>);
    impl send_pacing::Random for Fixed {
        fn between(&mut self, _min: u32, _max: u32) -> u32 {
            self.0.remove(0)
        }
    }
    assert_eq!(RestSeed::draw(&mut Fixed(vec![1, 2])).bits(), (1 << 32) | 2);
}

#[test]
fn rest_starts_and_ends_to_the_millisecond() {
    let pacer = pacer(Config::default());
    let monday = at("2026-01-05T11:00:00Z"); // 08:00 in São Paulo
    let short = pacer
        .rests(monday, monday + 14 * HOUR, SEED)
        .into_iter()
        .find(|rest| rest.kind == RestKind::ShortBreak)
        .unwrap();
    assert_eq!(pacer.rest_at(short.from - 1, SEED), None);
    assert_eq!(pacer.rest_at(short.from, SEED), Some(short));
    assert_eq!(pacer.rest_at(short.until - 1, SEED), Some(short));
    assert_eq!(pacer.rest_at(short.until, SEED), None);
    // A head that turns up in it starts at its end.
    assert_eq!(pacer.start_at(short.from, SEED), short.until);
    assert_eq!(pacer.start_at(short.from - 1, SEED), short.from - 1);
    // Work that ends exactly at its start is not held; one more ms resumes
    // after it.
    let ends_at_start = plan(short.from - MINUTE, MINUTE);
    assert_eq!(pacer.prepared_at(&ends_at_start, SEED), short.from);
    let one_more = plan(short.from - MINUTE, MINUTE + 1);
    assert_eq!(pacer.prepared_at(&one_more, SEED), short.until + 1);
    // A send due inside it goes at its end (no jitter here).
    let schedule = pacer.schedule(
        &plan(short.from, 0),
        &Sends::default(),
        None,
        NO_CLOCK,
        SEED,
    );
    assert_eq!(schedule.at, short.until);
    assert_eq!(schedule.blocked_by, Blocker::ShortBreak);
    assert!(schedule.is_due(short.until));
    assert!(!schedule.is_due(short.until - 1));
}

#[test]
fn a_preparation_resumes_its_remaining_work_after_a_break_and_a_night() {
    let pacer = pacer(Config::default());
    let monday = at("2026-01-05T11:00:00Z");
    let rests = pacer.rests(monday, monday + 2 * DAY, SEED);
    let lunch = rests
        .iter()
        .find(|rest| rest.kind == RestKind::LongBreak)
        .unwrap();
    // Two minutes before lunch, five minutes of work: two now, three after.
    let before_lunch = plan(lunch.from - 2 * MINUTE, 5 * MINUTE);
    assert_eq!(
        pacer.prepared_at(&before_lunch, SEED),
        lunch.until + 3 * MINUTE
    );
    // The quiet window at 22:00 holds the account until 08:00 (the night's
    // sleep lies inside it): a preparation from 21:58 resumes then.
    let evening = at("2026-01-06T00:58:00Z"); // Monday 21:58 in São Paulo
    let morning = at("2026-01-06T11:00:00Z");
    assert_eq!(
        pacer
            .rest_at(evening + 2 * MINUTE, SEED)
            .map(|rest| rest.until),
        Some(morning)
    );
    let across = pacer.prepared_at(&plan(evening, 5 * MINUTE), SEED);
    let first_break = pacer.rests(morning, morning + HOUR, SEED);
    assert_eq!(
        across,
        reference_end(&union(&first_break), morning, 3 * MINUTE)
    );
    assert!(across >= morning + 3 * MINUTE);
}

#[test]
fn work_and_sends_never_fall_in_a_rest_over_ten_days() {
    let pacer = pacer(Config::default());
    let first = at("2026-01-05T03:00:00Z");
    let rests = pacer.rests(first - 3 * DAY, first + 14 * DAY, SEED);
    let merged = union(&rests);
    for rest in &rests {
        assert!(pacer.rest_at(rest.from, SEED).is_some());
        assert!(pacer.rest_at((rest.from + rest.until) / 2, SEED).is_some());
    }
    for step in 0..2_000 {
        let start = first + step * 431_917; // about 7 minutes apart
        let work = (step * 104_729) % HOUR;
        let mut plan = plan(start, work);
        plan.jitter_ms = (step as u64 * 7_919) % 10_001;
        let prepared = pacer.prepared_at(&plan, SEED);
        assert_eq!(prepared, reference_end(&merged, start, work), "step {step}");
        let schedule = pacer.schedule(&plan, &Sends::default(), None, NO_CLOCK, SEED);
        assert_eq!(schedule.prepared_at, prepared);
        assert!(schedule.at >= prepared);
        assert_eq!(pacer.rest_at(schedule.at, SEED), None, "step {step}");
        let start_at = pacer.start_at(start, SEED);
        assert_eq!(pacer.rest_at(start_at, SEED), None);
    }
}

/// Sleep 23:00 to 09:00 exactly, the quiet window 22:00 to 08:00, and no
/// breaks.
fn long_nights() -> Config {
    let mut config = Config::default();
    config.sleep_start_spread_ms = 0;
    config.sleep_spread_ms = 0;
    config.sleep_ms = 10 * HOUR as u64;
    config.short_breaks_per_block = 0;
    config.second_long_break_permille = 0;
    config
}

#[test]
fn overlapping_rests_merge_and_never_count_twice() {
    let pacer = pacer(long_nights());
    let night = at("2026-01-06T01:30:00Z"); // Monday 22:30 in São Paulo
    let rest = pacer.rest_at(night, SEED).unwrap();
    // 22:00 to 09:00: eleven hours, not the ten of the window plus the ten
    // of the night; named by the sleep, which ends last.
    assert_eq!(rest.from, at("2026-01-06T01:00:00Z"));
    assert_eq!(rest.until, at("2026-01-06T12:00:00Z"));
    assert_eq!(rest.kind, RestKind::Sleep);
    // Ten minutes before 22:00 and twenty of work: ten tonight, ten after
    // 09:00.
    let evening = at("2026-01-06T00:50:00Z");
    assert_eq!(
        pacer.prepared_at(&plan(evening, 20 * MINUTE), SEED),
        rest.until + 10 * MINUTE
    );
    let mut jittered = plan(night, 0);
    jittered.jitter_ms = 7_000;
    let schedule = pacer.schedule(&jittered, &Sends::default(), None, NO_CLOCK, SEED);
    assert_eq!(schedule.at, rest.until + 7_000);
    assert_eq!(schedule.blocked_by, Blocker::Sleep);
}

#[test]
fn a_message_due_while_the_host_was_away_waits_for_the_rest_it_wakes_in() {
    let pacer = pacer(long_nights());
    let lunch = pacer
        .rests(at("2026-01-05T11:00:00Z"), at("2026-01-06T01:00:00Z"), SEED)
        .into_iter()
        .find(|rest| rest.kind == RestKind::LongBreak)
        .unwrap();
    // Prepared five minutes before lunch, looked at (reconnected) during it.
    let mut prepared = plan(lunch.from - 10 * MINUTE, 5 * MINUTE);
    prepared.jitter_ms = 3_000;
    let away = pacer.schedule(&prepared, &Sends::default(), None, NO_CLOCK, SEED);
    assert_eq!(away.at, lunch.from - 5 * MINUTE);
    let back = lunch.from + 10 * MINUTE;
    let schedule = pacer.schedule(&prepared, &Sends::default(), None, back, SEED);
    assert_eq!(schedule.at, lunch.until + 3_000);
    assert_eq!(schedule.blocked_by, Blocker::LongBreak);
    assert!(!schedule.is_due(back));
    // Back after lunch: due at once.
    let later = lunch.until + 10 * MINUTE;
    let schedule = pacer.schedule(&prepared, &Sends::default(), None, later, SEED);
    assert_eq!(schedule.at, later);
    assert!(schedule.is_due(later));
}

#[test]
fn a_quota_wait_and_a_rest_are_combined_not_added() {
    let pacer = pacer(long_nights());
    let lunch = pacer
        .rests(at("2026-01-05T11:00:00Z"), at("2026-01-06T01:00:00Z"), SEED)
        .into_iter()
        .find(|rest| rest.kind == RestKind::LongBreak)
        .unwrap();
    // 30 sends an hour: the hourly quota frees ten minutes into lunch.
    let first_send = lunch.from + 10 * MINUTE - HOUR;
    let sends: Vec<i64> = (0..30).map(|n| first_send + n * MINUTE).collect();
    let ready = plan(first_send + 31 * MINUTE, 0);
    let account = Sends {
        account: &sends,
        last_in_chat: None,
    };
    let schedule = pacer.schedule(&ready, &account, None, NO_CLOCK, SEED);
    assert_eq!(
        schedule.at, lunch.until,
        "lunch's end, not its length again"
    );
    assert_eq!(schedule.blocked_by, Blocker::LongBreak);
    // Freed after lunch, the quota alone decides.
    let first_send = lunch.until + 10 * MINUTE - HOUR;
    let sends: Vec<i64> = (0..30).map(|n| first_send + n * MINUTE).collect();
    let account = Sends {
        account: &sends,
        last_in_chat: None,
    };
    let schedule = pacer.schedule(&ready, &account, None, NO_CLOCK, SEED);
    assert_eq!(schedule.at, lunch.until + 10 * MINUTE);
    assert_eq!(schedule.blocked_by, Blocker::QuotaHour);
}

#[test]
fn missed_rest_is_never_made_up() {
    let pacer = pacer(Config::default());
    let monday = at("2026-01-05T11:00:00Z");
    let lunch = pacer
        .rests(monday, monday + 14 * HOUR, SEED)
        .into_iter()
        .find(|rest| rest.kind == RestKind::LongBreak)
        .unwrap();
    // A head that turns up after lunch is not held for the lunch it was
    // idle through, and the queue's idle time is no credit either.
    let after = lunch.until + 5 * MINUTE;
    if pacer.rest_at(after, SEED).is_none() {
        assert_eq!(pacer.start_at(after, SEED), after);
    }
    let rests = pacer.rests(after, after + 2 * MINUTE, SEED);
    assert_eq!(
        pacer.prepared_at(&plan(after, MINUTE), SEED),
        reference_end(&union(&rests), after, MINUTE)
    );
}

#[test]
fn a_checkpoint_keeps_the_work_done_when_the_days_change() {
    let old = pacer(long_nights());
    let evening = at("2026-01-06T00:50:00Z"); // 21:50, ten minutes before the rest
    let started = plan(evening, 20 * MINUTE);
    // Stored at 23:00, inside the rest: ten minutes are done.
    let checkpoint = old.checkpoint(&started, at("2026-01-06T02:00:00Z"), SEED);
    assert_eq!(checkpoint.done_ms, 10 * MINUTE as u64);
    assert_eq!(checkpoint.resumed_at, at("2026-01-06T02:00:00Z"));
    assert_eq!(checkpoint.remaining_ms(), 10 * MINUTE as u64);
    // The same days give the same end from the checkpoint.
    assert_eq!(
        old.prepared_at(&checkpoint, SEED),
        old.prepared_at(&started, SEED)
    );
    // Shorter nights: only the ten minutes left wait for the new morning.
    let mut config = long_nights();
    config.sleep_ms = 8 * HOUR as u64;
    config.quiet_start = TimeOfDay::new(23, 0).unwrap();
    config.quiet_end = TimeOfDay::new(7, 0).unwrap();
    let new = pacer(config);
    assert_eq!(
        new.prepared_at(&checkpoint, SEED),
        at("2026-01-06T10:00:00Z") + 10 * MINUTE
    );
    // A preparation already over keeps its end, and the no-history wait
    // that counts from it, through a checkpoint made later.
    let mut done = plan(evening - HOUR, 20 * MINUTE);
    done.new_chat = true;
    let over = old.checkpoint(&done, evening, SEED);
    assert_eq!(over.done_ms, 20 * MINUTE as u64);
    assert_eq!(old.prepared_at(&over, SEED), old.prepared_at(&done, SEED));
    assert_eq!(
        old.schedule(&over, &Sends::default(), None, NO_CLOCK, SEED),
        old.schedule(&done, &Sends::default(), None, NO_CLOCK, SEED)
    );
    // A checkpoint before the work resumed changes nothing.
    assert_eq!(old.checkpoint(&checkpoint, evening, SEED), checkpoint);
}

#[test]
fn a_preparation_runs_over_several_days_when_a_day_is_short() {
    // Awake from 07:00 to 08:00 only.
    let mut config = Config::default();
    config.rest = false;
    config.quiet_start = TimeOfDay::new(8, 0).unwrap();
    config.quiet_end = TimeOfDay::new(7, 0).unwrap();
    let pacer = Pacer::new(config, TimeZone::UTC).unwrap();
    let start = at("2026-01-05T07:00:00Z");
    assert_eq!(
        pacer.prepared_at(&plan(start, 150 * MINUTE), SEED),
        at("2026-01-07T07:30:00Z")
    );
}

#[test]
fn settings_that_leave_no_time_awake_hold_without_looping() {
    // One minute a day outside the quiet window, inside every night.
    let mut config = Config::default();
    config.quiet_start = TimeOfDay::new(0, 1).unwrap();
    config.quiet_end = TimeOfDay::new(0, 0).unwrap();
    config.sleep_start = TimeOfDay::new(23, 0).unwrap();
    let pacer = Pacer::new(config, TimeZone::UTC).unwrap();
    let start = at("2026-01-05T12:00:00Z");
    let held = plan(start, MINUTE);
    assert_eq!(pacer.prepared_at(&held, SEED), i64::MAX, "never prepared");
    let schedule = pacer.schedule(&held, &Sends::default(), None, start, SEED);
    assert_eq!(schedule.at, i64::MAX);
    assert!(!schedule.is_due(start + 1_000 * DAY), "held, not sent");
    let rest = pacer.rest_at(start, SEED).unwrap();
    assert!(rest.until > start + 300 * DAY);
}

#[test]
fn rest_follows_midnight_and_daylight_saving_time() {
    // A night across midnight is one rest on both sides of it.
    let pacer = pacer(long_nights());
    let before = pacer.rest_at(at("2026-01-06T02:59:59.999Z"), SEED);
    let after = pacer.rest_at(at("2026-01-06T03:00:00Z"), SEED);
    assert_eq!(before, after);

    // New York, 2024-03-10: 02:00 EST jumps to 03:00 EDT. Sleep at 02:15,
    // which does not exist, starts at 03:15 EDT and still lasts 8 hours.
    let mut config = Config::default();
    config.quiet_start = TimeOfDay::new(0, 0).unwrap();
    config.quiet_end = TimeOfDay::new(0, 0).unwrap();
    config.sleep_start = TimeOfDay::new(2, 15).unwrap();
    config.sleep_start_spread_ms = 0;
    config.sleep_spread_ms = 0;
    let pacer = Pacer::new(config.clone(), new_york()).unwrap();
    let sleeps = |from: i64, to: i64| -> Vec<Rest> {
        pacer
            .rests(from, to, SEED)
            .into_iter()
            .filter(|rest| rest.kind == RestKind::Sleep)
            .collect()
    };
    let spring = sleeps(at("2024-03-10T05:00:00Z"), at("2024-03-10T09:00:00Z"));
    assert_eq!(spring[0].from, at("2024-03-10T07:15:00Z"));
    assert_eq!(spring[0].until - spring[0].from, 8 * HOUR);
    // 2024-11-03: 02:00 EDT falls back to 01:00 EST. Sleep at 01:30 takes
    // the first pass, EDT.
    config.sleep_start = TimeOfDay::new(1, 30).unwrap();
    let pacer = Pacer::new(config, new_york()).unwrap();
    let fall: Vec<Rest> = pacer
        .rests(at("2024-11-03T04:00:00Z"), at("2024-11-03T08:00:00Z"), SEED)
        .into_iter()
        .filter(|rest| rest.kind == RestKind::Sleep)
        .collect();
    assert_eq!(fall[0].from, at("2024-11-03T05:30:00Z"));
    // Across both changes every interval is well formed and in order.
    let rests = pacer.rests(at("2024-03-01T00:00:00Z"), at("2024-11-30T00:00:00Z"), SEED);
    assert!(rests.windows(2).all(|pair| pair[0].from <= pair[1].from));
    assert!(rests.iter().all(|rest| rest.from < rest.until));
}

#[test]
fn rest_off_leaves_only_the_quiet_window() {
    let mut config = Config::default();
    config.rest = false;
    let pacer = pacer(config);
    let monday = at("2026-01-05T03:00:00Z");
    let rests = pacer.rests(monday, monday + 2 * DAY, SEED);
    assert!(rests.iter().all(|rest| rest.kind == RestKind::QuietWindow));
    assert_eq!(
        pacer.rest_at(at("2026-01-05T16:00:00Z"), SEED),
        None,
        "lunch is no rest"
    );
}

#[test]
fn rest_settings_are_checked_and_repaired() {
    let mut config = Config::default();
    config.short_break_min_ms = 500_000;
    assert_eq!(config.validate().unwrap_err().field(), "short_break_min_ms");
    let (repaired, fields) = config.repaired();
    assert_eq!(fields, ["short_break_min_ms"]);
    assert_eq!(repaired, Config::default());

    let mut config = Config::default();
    config.lunch_from = TimeOfDay::new(14, 0).unwrap();
    assert_eq!(config.validate().unwrap_err().field(), "lunch_from");
    config.lunch_from = TimeOfDay {
        hour: 25,
        minute: 0,
    };
    assert_eq!(config.validate().unwrap_err().field(), "lunch_from");
    let (repaired, fields) = config.repaired();
    assert_eq!(fields, ["lunch_from"]);
    assert_eq!(repaired.lunch_from, Config::default().lunch_from);

    let mut config = Config::default();
    config.sleep_ms = 5 * HOUR as u64;
    assert_eq!(config.validate().unwrap_err().field(), "sleep_ms");
    config.sleep_ms = 10 * HOUR as u64;
    config.sleep_start_spread_ms = 31 * MINUTE as u64;
    assert_eq!(
        config.validate().unwrap_err().field(),
        "sleep_start_spread_ms"
    );
}

#[test]
fn short_breaks_that_cannot_fit_their_block_are_refused_and_repaired() {
    // Six breaks of up to 30 minutes in a block of one hour.
    let mut config = Config::default();
    config.short_breaks_per_block = 6;
    config.short_break_block_ms = HOUR as u64;
    config.short_break_max_ms = 30 * MINUTE as u64;
    config.short_break_gap_ms = 0;
    let refused = config.validate().unwrap_err();
    assert_eq!(refused.field(), "short_breaks_per_block");
    assert!(refused.to_string().contains("short_break_block_ms"));
    let (repaired, fields) = config.repaired();
    assert_eq!(fields, ["short_breaks_per_block"]);
    assert_eq!(repaired, Config::default());

    // A gap longer than the block's slot.
    let mut config = Config::default();
    config.short_break_gap_ms = 3 * HOUR as u64;
    assert_eq!(
        config.validate().unwrap_err().field(),
        "short_breaks_per_block"
    );

    // Exactly filling the slots is valid, and every break is placed: two
    // per 6 h block, the longest plus the gap filling each 3 h slot.
    let mut config = Config::default();
    config.short_break_min_ms = 15 * MINUTE as u64;
    config.short_break_max_ms = 15 * MINUTE as u64;
    config.short_break_gap_ms = 165 * MINUTE as u64;
    config.validate().unwrap();
    let pacer = pacer(config);
    let first = at("2026-01-05T03:00:00Z");
    for day in 0..30 {
        let from = first + day * DAY;
        let shorts: Vec<Rest> = pacer
            .rests(from, from + DAY, SEED)
            .into_iter()
            .filter(|rest| rest.kind == RestKind::ShortBreak && rest.from >= from)
            .collect();
        assert_eq!(shorts.len(), 4, "day {day}");
        for pair in shorts.windows(2) {
            assert!(pair[1].from - pair[0].until >= 165 * MINUTE);
        }
    }
}

#[cfg(feature = "serde")]
#[test]
fn a_stored_configuration_from_before_the_rest_reads_with_it_on() {
    let config: Config = serde_json::from_str(r#"{"per_hour": 20}"#).unwrap();
    assert!(config.rest);
    assert_eq!(config.sleep_start, TimeOfDay::new(23, 0).unwrap());
    assert_eq!(config.lunch_to, TimeOfDay::new(13, 30).unwrap());
    let text = serde_json::to_string(&Config::default()).unwrap();
    assert!(text.contains(r#""lunch_from":"11:30""#));
    assert_eq!(
        serde_json::from_str::<Config>(&text).unwrap(),
        Config::default()
    );
}
