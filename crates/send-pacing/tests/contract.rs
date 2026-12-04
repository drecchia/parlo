//! The behaviour the crate promises, checked from outside it, through its
//! public interface only, as another application would use it.

use std::collections::VecDeque;

use send_pacing::{
    Blocker, Clock, Components, Config, Context, Draft, Outgoing, Pacer, Plan, Profile, Random,
    RestSeed, Sends, TimeOfDay, TimeZone,
};

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
/// The account's rest days. The tests here check the limits, with the rest
/// off (`limits`) but for the quiet window; `tests/rest.rs` checks the rest.
const SEED: RestSeed = RestSeed::from_bits(0);
/// No current time: the schedule by the limits alone.
const NO_CLOCK: i64 = 0;

/// The defaults, sleep and breaks off: only the quiet window rests.
fn limits() -> Config {
    let mut config = Config::default();
    config.rest = false;
    config
}

/// Hands out fixed draws, checking each is in range, and fails on an
/// unexpected draw.
struct Draws(VecDeque<u32>);

impl Draws {
    fn new(values: &[u32]) -> Self {
        Self(values.iter().copied().collect())
    }
}

impl Random for Draws {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        let value = self.0.pop_front().expect("no draw left");
        assert!((min..=max).contains(&value), "{value} not in {min}..={max}");
        value
    }
}

/// Always the lowest value.
struct Lowest;

impl Random for Lowest {
    fn between(&mut self, min: u32, _max: u32) -> u32 {
        min
    }
}

fn at(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

fn utc() -> Pacer {
    Pacer::new(limits(), TimeZone::UTC).unwrap()
}

fn sao_paulo() -> TimeZone {
    TimeZone::posix("<-03>3").unwrap()
}

/// A text of `words` four-letter words and enough `!` to reach
/// `graphemes` graphemes.
fn text(graphemes: usize, words: usize) -> String {
    let body = vec!["abcd"; words].join(" ");
    let padding = graphemes - body.chars().count();
    format!("{body}{}", "!".repeat(padding))
}

fn draft<'a>(message: Outgoing<'a>, context: &'a Context) -> Draft<'a> {
    Draft {
        message,
        context,
        new_chat: false,
    }
}

#[test]
fn the_worked_example_reproduces_exactly() {
    let pacer = Pacer::new(limits(), sao_paulo()).unwrap();
    let now = at("2026-11-28T17:00:00Z"); // 14:00:00 in São Paulo
    let mut context = Context::new();
    for _ in 0..3 {
        context.add(&text(70, 14));
    }
    assert_eq!((context.words(), context.messages()), (42, 3));
    let message = text(180, 32);
    let start = pacer.start_at(now, SEED);
    assert_eq!(start, now);
    let plan = pacer.plan(
        start,
        &draft(Outgoing::Text(&message), &context),
        Profile::from_permille(1_040),
        &mut Draws::new(&[960, 7_350]),
    );
    assert_eq!(
        plan.components,
        Components {
            read: 12_580,
            think: 1_997,
            reflect: 2_546,
            typing: 53_914,
            correct: 10_584,
            media: 0,
        }
    );
    assert_eq!(plan.components.sum(), 81_621);
    assert_eq!(plan.ready_at, at("2026-11-28T17:01:21.621Z"));
    assert_eq!(
        (plan.profile, plan.variation, plan.jitter_ms),
        (1_040, 960, 7_350)
    );
    assert_eq!((plan.read_words, plan.read_messages), (42, 3));
    assert!(!plan.capped);

    // 120 sends in 24 h, 30 of them in the last hour from 13:01:30 local,
    // the last in this chat at 13:59:30, the account's last at 14:00:00.
    let mut account: Vec<i64> = (0..90).map(|i| now - 2 * HOUR - i * 10 * MINUTE).collect();
    account.extend((0..28).map(|i| at("2026-11-28T16:01:30Z") + i * 2 * MINUTE));
    account.extend([at("2026-11-28T16:59:30Z"), now]);
    account.sort_unstable();
    assert_eq!(account.len(), 120);
    let sends = Sends {
        account: &account,
        last_in_chat: Some(at("2026-11-28T16:59:30Z")),
    };
    let schedule = pacer.schedule(&plan, &sends, None, NO_CLOCK, SEED);
    assert_eq!(schedule.at, at("2026-11-28T17:01:30Z")); // 14:01:30-03:00
    assert_eq!(schedule.blocked_by, Blocker::QuotaHour);
    assert_eq!(schedule.blocked_by.as_str(), "quota_hour");
}

#[test]
fn fifty_short_texts_follow_the_intervals_and_quotas() {
    let pacer = utc();
    let t0 = at("2026-01-01T10:00:00Z");
    let context = Context::new();
    let mut reservations: Vec<i64> = Vec::new();
    let mut terminal = t0;
    for _ in 0..50 {
        // The next message prepares only once the last one is finished.
        let start = pacer.start_at(terminal, SEED);
        assert_eq!(start, terminal);
        let plan = pacer.plan(
            start,
            &draft(Outgoing::Text("ok"), &context),
            Profile::draw(pacer.config(), &mut Lowest),
            &mut Lowest,
        );
        assert_eq!(plan.ready_at - plan.started_at, 2_984);
        // Each message goes to a chat of its own, which has history.
        let schedule = pacer.schedule(
            &plan,
            &Sends {
                account: &reservations,
                last_in_chat: None,
            },
            None,
            NO_CLOCK,
            SEED,
        );
        assert!(!schedule.is_due(schedule.at - 1));
        assert!(schedule.at >= start);
        reservations.push(schedule.at);
        // Sent and confirmed at once.
        terminal = schedule.at;
    }
    let offsets: Vec<i64> = reservations.iter().map(|r| r - t0).collect();
    assert_eq!(offsets[0], 2_984);
    let gaps: Vec<i64> = offsets.windows(2).map(|pair| pair[1] - pair[0]).collect();
    for (index, gap) in gaps.iter().take(29).enumerate() {
        let expected = if index % 3 == 2 { 30_000 } else { 15_000 };
        assert_eq!(*gap, expected, "gap after send {}", index + 1);
    }
    assert_eq!(offsets[29], 572_984);
    assert_eq!(offsets[30], 3_602_984);
    assert_eq!(offsets[49], 3_977_984);
    for (index, &r) in reservations.iter().enumerate() {
        if index > 0 {
            assert!(r - reservations[index - 1] >= 15_000);
        }
        let in_minute = reservations
            .iter()
            .filter(|&&s| s > r - MINUTE && s <= r)
            .count();
        let in_hour = reservations
            .iter()
            .filter(|&&s| s > r - HOUR && s <= r)
            .count();
        assert!(in_minute <= 3 && in_hour <= 30, "at {index}");
    }
}

#[test]
fn preparation_grows_with_the_text() {
    let pacer = utc();
    let context = Context::new();
    let cost = |graphemes, words| {
        let message = text(graphemes, words);
        pacer
            .plan(
                0,
                &draft(Outgoing::Text(&message), &context),
                Profile::from_permille(1_000),
                &mut Draws::new(&[1_000, 0]),
            )
            .components
            .sum()
    };
    assert_eq!(cost(240, 40), 90_750);
    assert_eq!(cost(60, 10), 24_000);
}

#[test]
fn unicode_is_measured_in_graphemes_and_words() {
    let pacer = utc();
    let context = Context::new();
    let plan = |message: &str| {
        pacer.plan(
            0,
            &draft(Outgoing::Text(message), &context),
            Profile::from_permille(1_000),
            &mut Draws::new(&[1_000, 0]),
        )
    };
    // One grapheme each (a ZWJ family, a flag, an accented e, CRLF): 4 × 300
    // ms of typing. The e is the only word: 300 ms of rereading.
    let emoji = plan("👨\u{200d}👩\u{200d}👧🇧🇷e\u{301}\r\n");
    assert_eq!(emoji.components.typing, 1_200);
    assert_eq!(emoji.components.correct, 1_000 + 300);
    // Ideographs are a word each: 4 words reread at 200 wpm.
    let ideographs = plan("你好世界");
    assert_eq!(ideographs.components.correct, 1_000 + 1_200);
    // Spaces and line breaks are typed; text is not trimmed.
    assert_eq!(plan("  a  ").components.typing, 1_500);
}

#[test]
fn nothing_to_read_costs_no_reading_and_waits_for_nobody() {
    let pacer = utc();
    let plan = pacer.plan(
        at("2026-01-01T12:00:00Z"),
        &draft(Outgoing::Text("ok"), &Context::new()),
        Profile::from_permille(1_000),
        &mut Draws::new(&[1_000, 0]),
    );
    assert_eq!(plan.components.read, 0);
    assert_eq!((plan.read_words, plan.read_messages), (0, 0));
    // Ready as soon as it is prepared: no receipt or answer is waited for.
    assert_eq!(
        pacer
            .schedule(&plan, &Sends::default(), None, NO_CLOCK, SEED)
            .at,
        plan.ready_at
    );
}

#[test]
fn reading_is_capped_and_counts_words_only() {
    let mut config = limits();
    config.read_max_words = 10;
    let pacer = Pacer::new(config, TimeZone::UTC).unwrap();
    let mut context = Context::new();
    context.add(&text(100, 20)).add("👍");
    let plan = pacer.plan(
        0,
        &draft(Outgoing::Voice, &context),
        Profile::from_permille(1_000),
        &mut Draws::new(&[1_000, 0]),
    );
    assert_eq!((plan.read_words, plan.read_messages), (10, 2));
    assert_eq!(plan.components.read, 3_000);
}

/// A plan ready at `ready`, profile and variation 1000, no jitter.
fn ready(ready: i64) -> Plan {
    Plan {
        started_at: ready,
        ready_at: ready,
        components: Components::default(),
        profile: 1_000,
        variation: 1_000,
        jitter_ms: 0,
        capped: false,
        new_chat: false,
        read_words: 0,
        read_messages: 0,
        resumed_at: ready,
        done_ms: 0,
    }
}

/// Asserts the limit holds the message until `bound` and frees it there.
fn holds_until(
    pacer: &Pacer,
    plan: &Plan,
    sends: &Sends<'_>,
    retry: Option<i64>,
    bound: i64,
    by: Blocker,
) {
    let schedule = pacer.schedule(plan, sends, retry, NO_CLOCK, SEED);
    assert_eq!((schedule.at, schedule.blocked_by), (bound, by));
    assert!(!schedule.is_due(bound - 1), "{by:?} frees too early");
    assert!(schedule.is_due(bound), "{by:?} holds too long");
}

#[test]
fn every_limit_holds_to_the_millisecond() {
    let pacer = utc();
    let t = at("2026-01-01T12:00:00Z");
    let plan = ready(t);

    let mut jittered = plan;
    jittered.jitter_ms = 4_321;
    let last = [t - 5_000];
    let account = Sends {
        account: &last,
        last_in_chat: None,
    };
    holds_until(
        &pacer,
        &jittered,
        &account,
        None,
        t + 10_000 + 4_321,
        Blocker::AccountInterval,
    );

    let chat = Sends {
        account: &[],
        last_in_chat: Some(t - 1_000),
    };
    holds_until(
        &pacer,
        &plan,
        &chat,
        None,
        t + 59_000,
        Blocker::ChatInterval,
    );

    let mut new_chat = plan;
    new_chat.new_chat = true;
    holds_until(
        &pacer,
        &new_chat,
        &Sends::default(),
        None,
        t + 120_000,
        Blocker::NoHistory,
    );

    // Three sends 50 s, 40 s and 30 s ago (far enough apart for the account
    // interval): the oldest leaves the minute 10 s from now.
    let minute = [t - 50_000, t - 40_000, t - 30_000];
    let sends = Sends {
        account: &minute,
        last_in_chat: None,
    };
    holds_until(
        &pacer,
        &plan,
        &sends,
        None,
        t + 10_000,
        Blocker::QuotaMinute,
    );

    // 30 sends a minute apart, the first 59 min 30 s ago.
    let hour: Vec<i64> = (0..30).map(|i| t - 3_570_000 + i * MINUTE).collect();
    let sends = Sends {
        account: &hour,
        last_in_chat: None,
    };
    let mut fresh = pacer.config().clone();
    fresh.min_account_interval_ms = 1_000;
    fresh.per_minute = 30;
    let relaxed = Pacer::new(fresh.clone(), TimeZone::UTC).unwrap();
    holds_until(
        &relaxed,
        &plan,
        &sends,
        None,
        t + 30_000,
        Blocker::QuotaHour,
    );

    let day: Vec<i64> = (0..200)
        .map(|i| t - 23 * HOUR + i * 5 * MINUTE / 2)
        .collect();
    assert!(day.last().unwrap() < &t);
    fresh.per_hour = 200;
    fresh.per_day = 200;
    let relaxed = Pacer::new(fresh, TimeZone::UTC).unwrap();
    let sends = Sends {
        account: &day,
        last_in_chat: None,
    };
    holds_until(&relaxed, &plan, &sends, None, t + HOUR, Blocker::QuotaDay);

    holds_until(
        &pacer,
        &plan,
        &Sends::default(),
        Some(t + 30_000),
        t + 30_000,
        Blocker::RetryBackoff,
    );

    // Quiet from 22:00 to 08:00 UTC, jitter 0.
    let night = ready(at("2026-01-01T23:00:00Z"));
    let morning = at("2026-01-02T08:00:00Z");
    holds_until(
        &pacer,
        &night,
        &Sends::default(),
        None,
        morning,
        Blocker::QuietWindow,
    );
    // Ready exactly at the end: the end is not quiet.
    holds_until(
        &pacer,
        &ready(morning),
        &Sends::default(),
        None,
        morning,
        Blocker::Prepare,
    );
    // The window's start is quiet.
    let at_start = ready(at("2026-01-01T22:00:00Z"));
    assert_eq!(
        pacer
            .schedule(&at_start, &Sends::default(), None, NO_CLOCK, SEED)
            .at,
        morning
    );
    assert!(
        pacer
            .schedule(
                &ready(at("2026-01-01T21:59:59.999Z")),
                &Sends::default(),
                None,
                NO_CLOCK,
                SEED
            )
            .is_due(at("2026-01-01T21:59:59.999Z"))
    );
}

#[test]
fn the_quiet_window_follows_daylight_saving_time() {
    let mut config = limits();
    config.quiet_start = TimeOfDay::new(22, 0).unwrap();
    config.quiet_end = TimeOfDay::new(2, 30).unwrap();
    let new_york = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
    let pacer = Pacer::new(config, new_york).unwrap();
    // 2024-03-10 02:30 does not exist; the window ends at 03:30 EDT.
    let plan = ready(at("2024-03-10T04:00:00Z"));
    let end = at("2024-03-10T07:30:00Z");
    holds_until(
        &pacer,
        &plan,
        &Sends::default(),
        None,
        end,
        Blocker::QuietWindow,
    );
    // A preparation starting in the window starts at its end.
    assert_eq!(pacer.start_at(at("2024-03-10T04:00:00Z"), SEED), end);
    assert_eq!(pacer.start_at(end, SEED), end);
}

#[test]
fn the_quiet_window_adds_the_jitter_after_its_end() {
    let pacer = utc();
    let mut plan = ready(at("2026-01-01T23:00:00Z"));
    plan.jitter_ms = 7_350;
    let schedule = pacer.schedule(&plan, &Sends::default(), None, NO_CLOCK, SEED);
    assert_eq!(schedule.at, at("2026-01-02T08:00:07.350Z"));
}

#[test]
fn a_tighter_limit_applies_to_a_prepared_message_without_replanning() {
    let t = at("2026-01-01T12:00:00Z");
    let plan = utc().plan(
        t,
        &draft(Outgoing::Text("ok"), &Context::new()),
        Profile::from_permille(1_000),
        &mut Draws::new(&[1_000, 0]),
    );
    let last = [t];
    let sends = Sends {
        account: &last,
        last_in_chat: None,
    };
    assert_eq!(
        utc().schedule(&plan, &sends, None, NO_CLOCK, SEED).at,
        t + 15_000
    );
    let mut tighter = limits();
    tighter.min_account_interval_ms = 40_000;
    let tighter = Pacer::new(tighter, TimeZone::UTC).unwrap();
    let kept = plan;
    let schedule = tighter.schedule(&plan, &sends, None, NO_CLOCK, SEED);
    assert_eq!(
        (schedule.at, schedule.blocked_by),
        (t + 40_000, Blocker::AccountInterval)
    );
    assert_eq!(plan, kept, "the plan is not touched");
}

#[test]
fn retries_back_off_and_end() {
    let pacer = utc();
    let failed = 1_000_000;
    let waits: Vec<Option<i64>> = (1..=5)
        .map(|attempts| pacer.retry_at(attempts, failed))
        .collect();
    assert_eq!(
        waits,
        [
            Some(failed + 30_000),
            Some(failed + 60_000),
            Some(failed + 120_000),
            Some(failed + 240_000),
            None
        ]
    );
    let mut config = limits();
    config.max_attempts = 10;
    let longer = Pacer::new(config, TimeZone::UTC).unwrap();
    assert_eq!(longer.retry_at(6, failed), Some(failed + 900_000), "capped");
    assert_eq!(longer.retry_at(9, failed), Some(failed + 900_000));
    assert_eq!(longer.retry_at(10, failed), None);
}

#[test]
fn a_retry_keeps_its_plan_and_its_failed_reservation_counts() {
    let pacer = utc();
    let t = at("2026-01-01T12:00:00Z");
    let mut draws = Draws::new(&[1_000, 2_000]);
    let plan = pacer.plan(
        t,
        &draft(Outgoing::Text("ok"), &Context::new()),
        Profile::from_permille(1_000),
        &mut draws,
    );
    assert!(draws.0.is_empty());
    // Reserved and failed at the ready time; retried 30 s later.
    let reserved = [plan.ready_at];
    let retry = pacer.retry_at(1, plan.ready_at + 500).unwrap();
    let sends = Sends {
        account: &reserved,
        last_in_chat: Some(plan.ready_at),
    };
    let schedule = pacer.schedule(&plan, &sends, Some(retry), NO_CLOCK, SEED);
    // The chat interval of the failed try still holds it, past the backoff.
    assert_eq!(
        (schedule.at, schedule.blocked_by),
        (plan.ready_at + 60_000, Blocker::ChatInterval)
    );
}

#[test]
fn the_clock_never_runs_back_and_a_jump_frees_only_the_head() {
    let pacer = utc();
    let t = at("2026-01-01T12:00:00Z");
    let mut clock = Clock::new(0);
    assert_eq!(clock.now(t), Some(t));
    let plan = pacer.plan(
        t,
        &draft(Outgoing::Text("ok"), &Context::new()),
        Profile::from_permille(900),
        &mut Lowest,
    );
    let schedule = pacer.schedule(&plan, &Sends::default(), None, NO_CLOCK, SEED);
    // Set back an hour: no time to schedule with, so nothing is sent early.
    assert_eq!(clock.now(t - HOUR), None);
    assert_eq!(clock.high_water(), t);
    assert!(!schedule.is_due(clock.high_water()));
    // A day later: the head may go, once.
    let later = clock.now(t + 24 * HOUR).unwrap();
    assert!(schedule.is_due(later));
    let reserved = [later];
    // The next message starts preparing only now and pays its intervals.
    let next = pacer.plan(
        pacer.start_at(later, SEED),
        &draft(Outgoing::Text("ok"), &Context::new()),
        Profile::from_permille(900),
        &mut Lowest,
    );
    assert_eq!(next.started_at, later);
    let schedule = pacer.schedule(
        &next,
        &Sends {
            account: &reserved,
            last_in_chat: None,
        },
        None,
        NO_CLOCK,
        SEED,
    );
    assert_eq!(schedule.at, later + 15_000);
    assert!(!schedule.is_due(later + 2_984));
}

#[test]
fn accounts_do_not_hold_each_other() {
    let pacer = utc();
    let t = at("2026-01-01T12:00:00Z");
    let busy: Vec<i64> = vec![t - 2_000, t - 1_000, t];
    let plan = ready(t);
    let a = pacer.schedule(
        &plan,
        &Sends {
            account: &busy,
            last_in_chat: None,
        },
        None,
        NO_CLOCK,
        SEED,
    );
    let b = pacer.schedule(&plan, &Sends::default(), None, NO_CLOCK, SEED);
    assert!(a.at > t);
    assert!(b.is_due(t), "another account's sends are not this one's");
}

#[test]
fn media_costs_its_preparation_and_its_caption_only() {
    let pacer = utc();
    let context = Context::new();
    let plan = |message| {
        pacer
            .plan(
                0,
                &draft(message, &context),
                Profile::from_permille(1_000),
                &mut Draws::new(&[1_000, 0]),
            )
            .components
    };
    let photo = plan(Outgoing::Photo { caption: None });
    assert_eq!(
        photo,
        Components {
            think: 2_000,
            media: 4_000,
            ..Components::default()
        }
    );
    let captioned = plan(Outgoing::Photo {
        caption: Some("look at this"),
    });
    assert_eq!(captioned.media, 4_000);
    assert_eq!(captioned.typing, 12 * 300);
    assert_eq!(captioned.correct, 1_000 + 900);
    let video = plan(Outgoing::Video { caption: None });
    assert_eq!(video.media, 6_000);
    // A voice message or an audio file costs no typing or listening time,
    // however long it is.
    for message in [Outgoing::Voice, Outgoing::Audio] {
        assert_eq!(
            plan(message),
            Components {
                think: 2_000,
                media: 4_000,
                ..Components::default()
            }
        );
    }
}

#[test]
fn a_long_preparation_is_capped() {
    let mut config = limits();
    config.max_prepare_ms = 10_000;
    let pacer = Pacer::new(config, TimeZone::UTC).unwrap();
    let message = text(400, 60);
    let plan = pacer.plan(
        0,
        &draft(Outgoing::Text(&message), &Context::new()),
        Profile::from_permille(1_000),
        &mut Draws::new(&[1_000, 0]),
    );
    assert!(plan.capped);
    assert_eq!(plan.ready_at, 10_000);
    assert!(
        plan.components.sum() > 10_000,
        "components stay as modelled"
    );
}

#[test]
fn a_profile_is_clamped_to_a_changed_range_and_never_redrawn() {
    let mut config = limits();
    config.profile_min = 1_000;
    config.profile_max = 1_050;
    let pacer = Pacer::new(config, TimeZone::UTC).unwrap();
    let plan = pacer.plan(
        0,
        &draft(Outgoing::Voice, &Context::new()),
        Profile::from_permille(900),
        &mut Draws::new(&[1_000, 0]),
    );
    assert_eq!(plan.profile, 1_000);
    assert_eq!(
        Profile::draw(pacer.config(), &mut Draws::new(&[1_020])).permille(),
        1_020
    );
}

#[test]
fn an_invalid_configuration_is_refused_whole_naming_the_field() {
    let refused = |change: fn(&mut Config)| {
        let mut config = Config::default();
        change(&mut config);
        let error = Pacer::new(config.clone(), TimeZone::UTC).unwrap_err();
        assert_eq!(config.validate(), Err(error.clone()));
        (error.field(), error.to_string())
    };
    assert_eq!(
        refused(|c| c.typing_wpm = 0),
        ("typing_wpm", "`typing_wpm` must be from 10 to 200".into())
    );
    assert_eq!(
        refused(|c| {
            c.variation_min = 1_200;
            c.variation_max = 1_100;
        }),
        (
            "variation_min",
            "`variation_min` must not be greater than `variation_max`".into()
        )
    );
    assert_eq!(
        refused(|c| c.per_minute = 31),
        (
            "per_minute",
            "`per_minute` must not be greater than `per_hour`".into()
        )
    );
    assert_eq!(refused(|c| c.per_day = 0).0, "per_day");
    assert_eq!(
        refused(|c| c.quiet_start = TimeOfDay {
            hour: 24,
            minute: 0
        })
        .0,
        "quiet_start"
    );
}

#[cfg(feature = "serde")]
#[test]
fn a_stored_configuration_reads_with_defaults_for_missing_fields() {
    let config: Config =
        serde_json::from_str(r#"{"per_minute": 2, "quiet_start": "23:30"}"#).unwrap();
    assert_eq!(config.per_minute, 2);
    assert_eq!(config.quiet_start, TimeOfDay::new(23, 30).unwrap());
    assert_eq!(config.per_hour, Config::default().per_hour);
    let text = serde_json::to_string(&Config::default()).unwrap();
    assert!(text.contains(r#""quiet_end":"08:00""#), "{text}");
    assert!(serde_json::from_str::<Config>(r#"{"quiet_end": "8:00"}"#).is_err());
}
