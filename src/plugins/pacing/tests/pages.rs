//! The checks and the words of the page.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::plugins::outbox::Caps;
use crate::plugins::types::{Arg, Label};
use send_pacing::Config;

fn with(change: impl FnOnce(&mut Settings)) -> Settings {
    let mut settings = Settings::default();
    change(&mut settings);
    settings
}

fn limit(limit: Limit, value: u64) -> Settings {
    with(|settings| limit.set(settings, value))
}

fn review(draft: &Settings) -> Review {
    Settings::default().review(draft)
}

/// A label in English, as the window fills it in.
fn read(label: &Label) -> String {
    match label {
        Label::Text(text) => text.clone(),
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, arg)| {
            let value = match arg {
                Arg::Text(text) => text.clone(),
                Arg::Moment { at, .. } => {
                    jiff::Timestamp::from_millisecond(*at).unwrap().to_string()
                }
                Arg::Length { seconds } => seconds.to_string(),
                Arg::Label(label) => read(label),
            };
            text.replace(&format!("{{{name}}}"), &value)
        }),
    }
}

#[test]
fn every_limit_has_its_three_zones() {
    for (limit, [last_quiet, last_above, last_asked]) in [
        (Limit::Minute, [3, 6, 10]),
        (Limit::Hour, [30, 60, 120]),
        (Limit::Day, [200, 400, 600]),
        (Limit::Interval, [15_000, 8_000, 5_000]),
        (Limit::BatchShare, [667, 667, 900]),
        (Limit::NewPeople, [5, 10, 20]),
    ] {
        let next = |value: u64| {
            if limit == Limit::Interval {
                value - 1
            } else {
                value + 1
            }
        };
        assert_eq!(limit.of(&Settings::default()), last_quiet);
        assert_eq!(limit.zone(last_quiet), Zone::Recommended);
        if last_quiet != last_above {
            assert_eq!(limit.zone(next(last_quiet)), Zone::Above);
            assert_eq!(limit.zone(last_above), Zone::Above);
        }
        assert_eq!(limit.zone(next(last_above)), Zone::Ask);
        assert_eq!(limit.zone(last_asked), Zone::Ask);
        assert_eq!(limit.zone(next(last_asked)), Zone::Over);
    }
}

#[test]
fn a_draft_that_cannot_be_saved_says_which_value() {
    for (draft, fault) in [
        (limit(Limit::Minute, 0), Fault::TooLittle(Limit::Minute)),
        (
            limit(Limit::Interval, 3_600_001),
            Fault::TooLittle(Limit::Interval),
        ),
        (
            limit(Limit::Interval, 4_999),
            Fault::TooMuch(Limit::Interval, 5_000),
        ),
        (
            limit(Limit::NewPeople, 21),
            Fault::TooMuch(Limit::NewPeople, 20),
        ),
        (
            limit(Limit::Hour, 2),
            Fault::Contradiction(Limit::Minute, Limit::Hour),
        ),
        (
            limit(Limit::Day, 29),
            Fault::Contradiction(Limit::Hour, Limit::Day),
        ),
        (
            with(|settings| {
                for days in settings::EVERY_DAY {
                    settings.pace.set_hours(days, Hours::Closed);
                }
            }),
            Fault::NoDay,
        ),
        (
            with(|settings| settings.pace.quiet_start.hour = 24),
            Fault::NoHours(Days::Weekdays),
        ),
    ] {
        let found = review(&draft);
        assert!(found.faults.contains(&fault), "{fault:?}: {found:?}");
        assert!(found.asks.is_empty());
        let world = World::new();
        let saved = save(&world.db, &world.moment, &draft, &[]).unwrap();
        assert_eq!(saved, Saved::Refused(found));
        assert_eq!(settings(&world.db).unwrap(), Settings::default());
        let shown = page(&Settings::default(), &draft, None, "+55");
        assert!(!shown.can_save && !shown.faults.is_empty());
        assert_eq!(shown.example, None);
    }
}

#[test]
fn one_save_asks_once_for_all_that_needs_it() {
    let world = World::new();
    let mut draft = with(|settings| {
        settings.pace.per_minute = 7;
        settings.pace.per_hour = 60;
        settings.pace.set_hours(Days::Saturday, Hours::AllDay);
    });
    let asks = [Ask::Limit(Limit::Minute, 7), Ask::AllDay(Days::Saturday)];
    let Saved::Refused(found) = save(&world.db, &world.moment, &draft, &[]).unwrap() else {
        panic!("nobody confirmed it");
    };
    assert_eq!(found.asks, asks);
    // A yes to other values is no yes to these.
    let other = [Ask::Limit(Limit::Minute, 8), asks[1].clone()];
    assert_ne!(
        save(&world.db, &world.moment, &draft, &other).unwrap(),
        Saved::Done
    );
    assert_eq!(settings(&world.db).unwrap(), Settings::default());
    assert_eq!(
        save(&world.db, &world.moment, &draft, &asks).unwrap(),
        Saved::Done
    );
    let saved = settings(&world.db).unwrap();
    assert_eq!(saved, draft);
    // What was confirmed is not asked again with something else.
    draft.new_people = 3;
    assert_eq!(saved.review(&draft), Review::default());
}

#[test]
fn hours_ask_for_a_short_night_and_never_for_a_closed_day() {
    let hours_of =
        |days: Days, text: &str| with(|settings| settings.pace.set_hours(days, hours(text)));
    for days in settings::EVERY_DAY {
        assert_eq!(review(&hours_of(days, "closed")), Review::default());
        assert_eq!(review(&hours_of(days, "all_day")).asks, [Ask::AllDay(days)]);
    }
    let week = Ask::ShortNight(Days::Weekdays);
    // 02:00 to 08:00 is six hours, and a minute later is less.
    assert_eq!(review(&hours_of(Days::Weekdays, "08:00-02:00")).asks, []);
    assert_eq!(
        review(&hours_of(Days::Weekdays, "08:00-02:01")).asks,
        std::slice::from_ref(&week)
    );
    // Friday ends at 22:00.
    assert_eq!(
        review(&hours_of(Days::Saturday, "03:00-12:00")).asks,
        [week]
    );
    let saturday = Ask::ShortNight(Days::Saturday);
    assert_eq!(
        review(&hours_of(Days::Saturday, "12:00-04:00")).asks,
        [saturday]
    );
    // Confirmed once, it is not asked again by closing Sunday.
    let saved = hours_of(Days::Weekdays, "08:00-04:00");
    let mut draft = saved.clone();
    draft.pace.set_hours(Days::Sunday, Hours::Closed);
    assert_eq!(saved.review(&draft), Review::default());
}

#[test]
fn adopted_values_stay_and_only_go_down() {
    let mut config = Config::default();
    config.per_minute = 50;
    config.per_hour = 500;
    config.per_day = 5_000;
    config.typing_wpm = 90;
    config.think_ms = 9_000;
    let saved = Settings::adopted(config.clone());
    assert_eq!(saved.pace, config);
    let world = World::new();
    world.set(|_| {});
    let json = serde_json::to_string(&saved).unwrap();
    world
        .db
        .execute("UPDATE plugin_pacing SET settings = ?1", [json])
        .unwrap();
    assert_eq!(
        settings(&world.db).unwrap(),
        saved,
        "also when it is read again"
    );

    // Saving something else leaves them alone.
    let mut draft = saved.clone();
    draft.new_people = 2;
    assert_eq!(saved.review(&draft), Review::default());
    draft.pace.per_minute = 51;
    let most = Fault::TooMuch(Limit::Minute, 50);
    assert_eq!(saved.review(&draft).faults, [most]);
    draft.pace.per_minute = 20;
    assert_eq!(saved.review(&draft).asks, [Ask::Limit(Limit::Minute, 20)]);
    let lower = saved.with(&draft);
    draft.pace.per_minute = 21;
    let most = Fault::TooMuch(Limit::Minute, 20);
    assert_eq!(lower.review(&draft).faults, [most]);
    draft.pace.per_minute = 10;
    let within = lower.with(&draft);
    draft.pace.per_minute = 11;
    let most = Fault::TooMuch(Limit::Minute, 10);
    assert_eq!(within.review(&draft).faults, [most]);

    // The page lists the finer one that is riskier, and only takes it back.
    let shown = page(&saved, &saved, None, "+55");
    assert_eq!(shown.finer, [Label::Text("Typing speed".into())]);
    assert!(read(shown.rows[0].note.as_ref().unwrap()).contains("50"));
    let mut faster = saved.clone();
    faster.pace.typing_wpm = 200;
    assert_eq!(saved.with(&faster), saved);
    let back = saved.with(&saved.recommended());
    assert_eq!(back.pace.typing_wpm, 40);
    assert_eq!(back.pace.think_ms, 9_000, "it was safer");
    assert_eq!(back, saved.recommended());
}

#[test]
fn a_value_nobody_could_save_does_not_hold() {
    let world = World::new();
    world.set(|settings| settings.new_people = 4);
    let edit = |change: &str| {
        world
            .db
            .execute(
                &format!("UPDATE plugin_pacing SET settings = json_set(settings, {change})"),
                [],
            )
            .unwrap();
        settings(&world.db).unwrap()
    };
    let read = edit("'$.pace.per_minute', 11, '$.pace.min_account_interval_ms', 1000");
    assert_eq!(read.pace.per_minute, 3);
    assert_eq!(read.pace.min_account_interval_ms, 15_000);
    assert_eq!(read.new_people, 4);
    let read = edit("'$.batch-share', 1000, '$.pace.per_minute', 10, '$.pace.per_hour', 8");
    assert_eq!(read.batch_share, 667);
    assert_eq!((read.pace.per_minute, read.pace.per_hour), (3, 30));
    assert_eq!(edit("'$.pace', 'fast'"), Settings::default());
}

/// Any settings somebody could have, risky and safe.
fn any(dice: &mut Dice) -> Settings {
    let mut config = Config::default();
    config.per_minute = 1 + dice.below(20);
    config.per_hour = config.per_minute + dice.below(200);
    config.per_day = config.per_hour + dice.below(900);
    config.min_account_interval_ms = 1_000 + u64::from(dice.below(40_000));
    config.rest = dice.below(2) == 0;
    config.typing_wpm = 10 + dice.below(190);
    config.profile_min = 500 + dice.below(500);
    config.profile_max = config.profile_min + dice.below(1_000);
    config.short_breaks_per_block = dice.below(7);
    config.short_break_max_ms = 120_000 + u64::from(dice.below(800_000));
    config.long_break_max_ms = 1_500_000 + u64::from(dice.below(5_000_000));
    config.max_attempts = 1 + dice.below(10);
    config.backoff_first_ms = 1_000 + u64::from(dice.below(899_000));
    for days in settings::EVERY_DAY {
        let mut time = || format!("{:02}:{:02}", dice.below(24), dice.below(60));
        let hours = format!("{}-{}", time(), time());
        config.set_hours(
            days,
            match dice.below(4) {
                0 => Hours::Closed,
                1 => Hours::AllDay,
                _ => super::hours(&hours),
            },
        );
    }
    let mut settings = Settings::adopted(config);
    settings.batch_share = 100 + dice.below(801);
    settings.new_people = dice.below(21);
    settings
}

#[test]
fn a_refusal_never_raises_a_limit() {
    let mut dice = Dice(0x5eed);
    // What a week lets out: open minutes, by the minute.
    let open = |settings: &Settings| -> Vec<bool> {
        let pacer = settings.pacer(settings::Rules::Quick, &TimeZone::UTC);
        assert!(pacer.config().validate().is_ok());
        let mut config = settings.pace.clone();
        config.rest = false;
        let pacer = send_pacing::Pacer::new(config, TimeZone::UTC).unwrap();
        let monday = at("2026-01-05T00:00:00Z");
        let seed = send_pacing::RestSeed::from_bits(0);
        (0..7 * 24)
            .map(|hour| {
                pacer
                    .rest_at(monday + hour * HOUR + 30 * MINUTE, seed)
                    .is_none()
            })
            .collect()
    };
    for _ in 0..60 {
        let before = any(&mut dice);
        let (after, back) = before.stepped_back();
        assert_eq!(after.pace.validate(), Ok(()), "{before:?}");
        for limit in Limit::ALL {
            let (was, is) = (limit.of(&before), limit.of(&after));
            assert!(!limit.riskier(is, was), "{limit:?} {was} {is}");
            assert_eq!(limit.zone(is), Zone::Recommended);
            assert_eq!(was != is, back.limits.contains(&(limit, was)));
        }
        assert!(after.pace.rest);
        assert!(after.pace.typing_wpm <= before.pace.typing_wpm.min(40));
        assert!(after.pace.max_attempts <= before.pace.max_attempts);
        assert!(after.pace.profile_min >= before.pace.profile_min);
        for (was, is) in open(&before).into_iter().zip(open(&after)) {
            assert!(was || !is, "an hour opened: {before:?}");
        }
        let (_, again) = after.stepped_back();
        assert_eq!(again.limits, []);
        assert!(
            again.others.iter().all(|name| name == "Sending hours"),
            "{again:?}"
        );
        assert_eq!(after.risky_finer().count(), 0);
    }
}

#[test]
fn hours_that_leave_no_night_go_back() {
    for (set, back) in [
        ("all_day", "08:00-22:00"),
        ("06:00-02:00", "08:00-22:00"),
        ("12:00-10:00", "12:00-22:00"),
        // Nothing of these is in the day: the morning is given back.
        ("23:00-18:00", "23:00-08:00"),
    ] {
        let saved = with(|settings| {
            for days in settings::EVERY_DAY {
                settings.pace.set_hours(days, hours(set));
            }
        });
        let (after, said) = saved.stepped_back();
        assert_eq!(said.others, ["Sending hours"]);
        assert_eq!(after.risky_days(), []);
        for days in settings::EVERY_DAY {
            assert_eq!(after.pace.hours(days), hours(back));
        }
    }
    // Only Saturday opens too soon after Friday.
    let early = with(|settings| {
        settings
            .pace
            .set_hours(Days::Saturday, hours("02:00-06:00"))
    });
    let (after, _) = early.stepped_back();
    assert_eq!(after.pace.hours(Days::Saturday), hours("04:00-06:00"));
    assert_eq!(after.pace.hours(Days::Weekdays), hours("08:00-22:00"));
    assert_eq!(after.risky_days(), []);
}

#[test]
fn back_to_recommended_keeps_the_days_the_user_closed() {
    let saved = with(|settings| {
        settings.pace.per_minute = 1;
        settings.pace.per_day = 500;
        settings.pace.rest = false;
        settings
            .pace
            .set_hours(Days::Weekdays, hours("09:00-18:00"));
        settings.pace.set_hours(Days::Saturday, Hours::AllDay);
        settings.pace.set_hours(Days::Sunday, Hours::Closed);
    });
    let back = saved.recommended();
    for limit in Limit::ALL {
        assert_eq!(limit.of(&back), limit.marks().recommended);
    }
    assert!(back.pace.rest);
    let hours = settings::EVERY_DAY.map(|days| back.pace.hours(days).to_string());
    assert_eq!(hours, ["09:00-18:00", "08:00-22:00", "closed"]);
    assert_eq!(saved.review(&back), Review::default(), "it asks nothing");
}

#[test]
fn the_page_says_how_long_fifty_people_take() {
    let example = |settings: &Settings| {
        let page = page(settings, settings, None, "+55");
        page.example.map(|label| read(&label))
    };
    let usual = Settings::default();
    assert_eq!(example(&usual).unwrap(), "50 people take about 2 h 30.");
    let slow = with(|settings| settings.pace.per_day = 30);
    assert_eq!(example(&slow).unwrap(), "50 people take about 3 days.");
    let faster = with(|settings| settings.pace.per_hour = 90);
    assert_eq!(example(&faster).unwrap(), "50 people take about 40 min.");
}

#[test]
fn the_page_marks_what_is_risky_and_says_nothing_of_the_rest() {
    let usual = Settings::default();
    let quiet = page(&usual, &usual, None, "+55 11 90000-0000");
    assert!(quiet.rows.iter().all(|row| row.note.is_none()));
    assert!(quiet.hours.iter().all(|row| row.note.is_none()));
    assert_eq!((quiet.breaks, quiet.confirmation), (None, None));
    assert!(!quiet.can_save && quiet.stopped.is_empty() && quiet.finer.is_empty());

    let draft = with(|settings| {
        settings.pace.per_minute = 7;
        settings.pace.min_account_interval_ms = 10_000;
        settings.pace.rest = false;
        settings.pace.set_hours(Days::Sunday, Hours::AllDay);
    });
    let risky = page(&usual, &draft, None, "+55 11 90000-0000");
    let note = |row: usize| read(risky.rows[row].note.as_ref().unwrap());
    assert!(
        note(0).starts_with("4 more than the recommended 3."),
        "{}",
        note(0)
    );
    assert!(
        note(3).starts_with("5 s less than the recommended 15 s."),
        "{}",
        note(3)
    );
    assert!(risky.breaks.is_some() && risky.hours[2].note.is_some());
    let asked = risky.confirmation.unwrap();
    assert!(
        read(&asked.title).contains("+55 11 90000-0000"),
        "the number at risk"
    );
    let lines: Vec<String> = asked.lines.iter().map(read).collect();
    assert_eq!(
        lines,
        [
            "Messages a minute: 7, and 3 is recommended",
            "Sunday: all day, with no hour without sending"
        ]
    );
    assert!(risky.can_save);
}

#[test]
fn a_review_warns_of_what_will_not_leave_and_of_no_pace() {
    let until = at("2026-01-01T22:00:00Z");
    let review = BatchReview {
        leaves: &[Some(until - 60_000), Some(until - 120_000), None],
        paced: true,
        until: Some(until),
        number: "+55",
    };
    let notes = review.notes();
    let lines: Vec<String> = notes.lines.iter().map(read).collect();
    assert!(lines[0].contains("2026-01-01T21:59:00Z"), "{lines:?}");
    assert!(lines[1].starts_with("1 of 3 will not leave before"));
    assert!(notes.can_send);
    let closed = BatchReview {
        until: None,
        ..review
    }
    .notes();
    assert!(!closed.can_send && closed.lines.len() == 1);
    let unpaced = BatchReview {
        paced: false,
        until: None,
        ..review
    }
    .notes();
    assert!(unpaced.can_send);
    for text in [&unpaced.lines[0], &unpaced.send] {
        let text = read(text);
        assert!(text.contains('3') && text.contains("+55"), "{text}");
    }
}

#[test]
fn the_apis_page_names_the_numbers_at_risk_and_what_still_holds() {
    let mut accounts = [("+55", 20), ("+44", 7)].map(|(number, cold_chats)| ApiAccount {
        number,
        unpaced: false,
        caps: Caps {
            cold_chats,
            ..Caps::default()
        },
        stop: None,
    });
    let on = api_pace(&accounts);
    assert_eq!(on.warnings, []);
    let asked: Vec<String> = on.confirmation.lines.iter().map(read).collect();
    assert!(
        asked[0].starts_with("+55: still at most 200 messages a day")
            && asked[0].contains(", 60 to one chat, and 20 chats a day"),
        "{asked:?}"
    );
    assert!(asked[1].contains("and 7 chats a day"), "{asked:?}");
    assert_eq!(on.confirmation.asks, [Ask::ApiUnpaced]);
    accounts[1].unpaced = true;
    let off = api_pace(&accounts);
    assert_eq!(off.warnings.len(), 1, "it keeps saying so");
    assert!(read(&off.warnings[0]).contains("+44"));
}

#[test]
fn of_a_stopped_number_the_apis_page_says_only_that_and_why() {
    let refused = Stopped {
        at: 0,
        back: Back::default(),
    };
    let caps = |sends, sends_to_chat, paused| Caps {
        sends,
        sends_to_chat,
        paused,
        ..Caps::default()
    };
    for (caps, stopped, why) in [
        (caps(200, 60, true), None, "you turned on “Stop everything"),
        (
            caps(200, 60, false),
            Some(&refused),
            "WhatsApp refused a message",
        ),
        (caps(0, 60, false), None, "a limit of messages a day is 0"),
        (caps(200, 0, false), None, "a limit of messages a day is 0"),
        // Until this is off, the others change nothing.
        (
            caps(0, 0, true),
            Some(&refused),
            "you turned on “Stop everything",
        ),
    ] {
        for unpaced in [false, true] {
            let account = |number, stop| ApiAccount {
                number,
                unpaced,
                caps: Caps::default(),
                stop,
            };
            let stop = Stop::of(caps, stopped);
            let both = api_pace(&[account("+55", stop), account("+44", None)]);
            let said: Vec<String> = both.stops.iter().map(read).collect();
            assert_eq!(said.len(), 1);
            assert!(said[0].starts_with("+55: sending is stopped"), "{said:?}");
            assert!(said[0].contains(why), "{said:?}");
            let others = || both.warnings.iter().chain(&both.ceilings).map(read);
            assert!(others().all(|line| line.contains("+44")));
            assert_eq!(others().count(), 1 + usize::from(unpaced));
            assert_eq!(read(&both.confirmation.lines[0]), said[0]);

            // With none left that sends, nothing says that messages leave.
            let alone = api_pace(&[account("+55", stop)]);
            assert!(alone.warnings.is_empty() && alone.ceilings.is_empty());
            assert!(read(&alone.confirmation.title).starts_with("Once you allow sending again"));
        }
    }
    assert_eq!(Stop::of(Caps::default(), None), None);
}

fn keys(label: &Label, found: &mut BTreeSet<String>) {
    match label {
        Label::Text(text) => {
            found.insert(text.clone());
        }
        Label::Verbatim { .. } => {}
        Label::Key { key, args } => {
            found.insert(key.clone());
            for arg in args.values() {
                if let Arg::Label(label) = arg {
                    keys(label, found);
                }
            }
        }
    }
}

#[test]
fn every_text_is_translated_with_the_same_parts() {
    let catalog: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../../../assets/plugins/i18n/pt-BR.json")).unwrap();
    let mut found = BTreeSet::new();
    let mut dice = Dice(7);
    let mut pages = Vec::new();
    for round in 0..60 {
        let saved = any(&mut dice);
        let draft = if round % 2 == 0 {
            any(&mut dice)
        } else {
            saved.clone()
        };
        let (_, back) = saved.stepped_back();
        pages.push(page(&saved, &draft, Some(&Stopped { at: 0, back }), "+55"));
    }
    let broken = [
        limit(Limit::Hour, 1),
        limit(Limit::Hour, 0),
        limit(Limit::Hour, 121),
        limit(Limit::Interval, 1),
        limit(Limit::Interval, 9_000_000),
        limit(Limit::Hour, 60),
        with(|settings| settings.pace.quiet_start.hour = 24),
        with(|settings| {
            settings
                .pace
                .set_hours(Days::Weekdays, hours("08:00-04:00"))
        }),
        with(|settings| {
            for days in settings::EVERY_DAY {
                settings.pace.set_hours(days, Hours::Closed);
            }
        }),
    ];
    let mut fast = Config::default();
    fast.reading_wpm = 400;
    fast.think_ms = 0;
    fast.correct_fixed_ms = 0;
    fast.photo_prepare_ms = 0;
    fast.max_prepare_ms = 1_000;
    fast.min_chat_interval_ms = 0;
    fast.no_history_penalty_ms = 0;
    let fast = Settings::adopted(fast);
    pages.push(page(&fast, &fast, None, "+55"));
    let usual = Settings::default();
    pages.extend(broken.iter().map(|draft| page(&usual, draft, None, "+55")));
    for shown in &pages {
        let rows = shown.rows.iter();
        let hours = shown.hours.iter();
        let asked = shown.confirmation.iter();
        let labels = (shown.stopped.iter())
            .chain([&shown.about])
            .chain(
                rows.flat_map(|row| [Some(&row.name), Some(&row.value), row.note.as_ref()])
                    .flatten(),
            )
            .chain(
                hours
                    .flat_map(|row| [Some(&row.name), Some(&row.value), row.note.as_ref()])
                    .flatten(),
            )
            .chain(&shown.breaks)
            .chain(&shown.finer)
            .chain(&shown.example)
            .chain(&shown.faults)
            .chain(asked.flat_map(|ask| ask.lines.iter().chain([&ask.title, &ask.accept])));
        for label in labels {
            assert!(!read(label).contains('{'), "{label:?}");
            keys(label, &mut found);
        }
    }
    for leaves in [&[Some(1), None][..], &[None][..]] {
        for (paced, until) in [(true, Some(2)), (true, None), (false, None)] {
            let notes = BatchReview {
                leaves,
                paced,
                until,
                number: "+55",
            }
            .notes();
            notes
                .lines
                .iter()
                .chain([&notes.send])
                .for_each(|label| keys(label, &mut found));
        }
    }
    let account = |stop| ApiAccount {
        number: "+55",
        unpaced: true,
        caps: Caps::default(),
        stop,
    };
    for stop in [Stop::Unread, Stop::User, Stop::Limit, Stop::Refused] {
        let stopped = api_pace(&[account(Some(stop))]);
        keys(&stopped.stops[0], &mut found);
        keys(&stopped.confirmation.title, &mut found);
    }
    let switch = api_pace(&[account(None)]);
    let asked = &switch.confirmation;
    let labels = [&switch.switch, &switch.about, &asked.title, &asked.accept].into_iter();
    labels
        .chain(&switch.warnings)
        .chain(&switch.ceilings)
        .for_each(|label| keys(label, &mut found));
    let back = Back {
        api: true,
        ..Back::default()
    };
    let refused = page(&usual, &usual, Some(&Stopped { at: 0, back }), "+55");
    let last = refused.stopped.last().unwrap();
    assert!(read(last).starts_with("The pace is on again"));
    keys(last, &mut found);
    let parts = |text: &str| -> BTreeSet<String> {
        let split = text.split('{').skip(1);
        split
            .map(|part| part.split('}').next().unwrap().to_owned())
            .collect()
    };
    for key in &found {
        let translated = catalog
            .get(key)
            .unwrap_or_else(|| panic!("not translated: {key}"));
        assert_eq!(parts(key), parts(translated), "{key}");
        assert!(!key.to_lowercase().contains("safe"), "{key}");
        assert!(!translated.to_lowercase().contains("segur"), "{translated}");
    }
}
