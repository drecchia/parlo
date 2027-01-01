//! What the user may change of an account's pace, and how far.

use std::collections::BTreeMap;

use send_pacing::{Config, Days, Hours, Pacer, TimeOfDay, TimeZone};
use serde::{Deserialize, Serialize};

pub(super) const EVERY_DAY: [Days; 3] = [Days::Weekdays, Days::Saturday, Days::Sunday];

/// An account's pacing settings. [`Settings::with`] is the only way a draft of
/// the page becomes the next ones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    pub pace: Config,
    /// How much of each quota may be used before a batch waits, in thousandths.
    /// The rest stays free for everything else.
    pub batch_share: u32,
    /// How many people who never had a message a batch writes to in a day.
    pub new_people: u32,
    /// The user switched the pace off for what the HTTP API sends. Only
    /// [`super::set_api_paced`] does: no draft of the page and no adopted
    /// settings bring it.
    api_unpaced: bool,
    /// Values adopted from the HTTP API above the ceiling, and the most each
    /// may be now: it only goes down.
    adopted: BTreeMap<Limit, u64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            pace: Config::default(),
            batch_share: 667,
            new_people: 5,
            api_unpaced: false,
            adopted: BTreeMap::new(),
        }
    }
}

/// A number of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Limit {
    Minute,
    Hour,
    Day,
    /// Between two sends, in milliseconds. The only one where less is riskier.
    Interval,
    /// In thousandths.
    BatchShare,
    NewPeople,
}

/// Up to `recommended` nothing is said; above `ask` the user confirms; `ceiling`
/// cannot be passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marks {
    pub recommended: u64,
    pub ask: u64,
    pub ceiling: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Zone {
    Recommended,
    Above,
    /// Saving it needs a confirmation.
    Ask,
    /// Above the ceiling: only an adopted value stays there.
    Over,
}

impl Limit {
    pub const ALL: [Self; 6] = [
        Self::Minute,
        Self::Hour,
        Self::Day,
        Self::Interval,
        Self::BatchShare,
        Self::NewPeople,
    ];

    pub fn marks(self) -> Marks {
        let (recommended, ask, ceiling) = match self {
            Self::Minute => (3, 6, 10),
            Self::Hour => (30, 60, 120),
            Self::Day => (200, 400, 600),
            Self::Interval => (15_000, 8_000, 5_000),
            Self::BatchShare => (667, 667, 900),
            Self::NewPeople => (5, 10, 20),
        };
        Marks {
            recommended,
            ask,
            ceiling,
        }
    }

    /// The least that can be set, or for the interval the longest.
    pub(super) fn mildest(self) -> u64 {
        match self {
            Self::Minute | Self::Hour | Self::Day => 1,
            Self::Interval => 3_600_000,
            Self::BatchShare => 100,
            Self::NewPeople => 0,
        }
    }

    pub fn of(self, settings: &Settings) -> u64 {
        match self {
            Self::Minute => settings.pace.per_minute.into(),
            Self::Hour => settings.pace.per_hour.into(),
            Self::Day => settings.pace.per_day.into(),
            Self::Interval => settings.pace.min_account_interval_ms,
            Self::BatchShare => settings.batch_share.into(),
            Self::NewPeople => settings.new_people.into(),
        }
    }

    pub fn set(self, settings: &mut Settings, value: u64) {
        let count = u32::try_from(value).unwrap_or(u32::MAX);
        match self {
            Self::Minute => settings.pace.per_minute = count,
            Self::Hour => settings.pace.per_hour = count,
            Self::Day => settings.pace.per_day = count,
            Self::Interval => settings.pace.min_account_interval_ms = value,
            Self::BatchShare => settings.batch_share = count,
            Self::NewPeople => settings.new_people = count,
        }
    }

    pub(super) fn riskier(self, value: u64, than: u64) -> bool {
        match self {
            Self::Interval => value < than,
            _ => value > than,
        }
    }

    pub fn zone(self, value: u64) -> Zone {
        let marks = self.marks();
        if self.riskier(value, marks.ceiling) {
            Zone::Over
        } else if self.riskier(value, marks.ask) {
            Zone::Ask
        } else if self.riskier(value, marks.recommended) {
            Zone::Above
        } else {
            Zone::Recommended
        }
    }
}

/// A value of the library that the page does not show, but for one that is
/// riskier than its default.
pub(super) struct Finer {
    pub label: &'static str,
    /// Whether the first is riskier than the second.
    riskier: fn(&Config, &Config) -> bool,
    same: fn(&Config, &Config) -> bool,
    copy: fn(&mut Config, &Config),
}

macro_rules! finer {
    ($($label:literal: $($field:ident $riskier:tt),+;)*) => {
        const FINER: &[Finer] = &[$($(Finer {
            label: $label,
            riskier: |value, usual| value.$field $riskier usual.$field,
            same: |value, usual| value.$field == usual.$field,
            copy: |value, usual| value.$field = usual.$field,
        },)+)*];
    };
}

// The hours of the meals are no more and no less risky, and the sleep of the
// library is off here (`Settings::pacer`).
finer! {
    "Reading speed": reading_wpm >, read_max_words <, context_max_age_s <;
    "Typing speed": typing_wpm >;
    "Time to think": think_ms <, reflect_free_words >, reflect_ms_per_word <, reflect_max_ms <;
    "Time to read it over": correct_fixed_ms <;
    "Time to pick a file":
        photo_prepare_ms <, video_prepare_ms <, audio_prepare_ms <, voice_prepare_ms <;
    "Difference between one message and the next":
        profile_min <, profile_max <, variation_min <, variation_max <, account_jitter_ms <;
    "Longest preparation": max_prepare_ms <;
    "Time between two messages to the same chat": min_chat_interval_ms <;
    "Wait before the first message to somebody": no_history_penalty_ms <;
    "Tries after a failure": max_attempts >, backoff_first_ms <, backoff_max_ms <;
    "Meal breaks": long_break_min_ms <, long_break_max_ms <, second_long_break_permille <;
}

/// These only fit their block together, so they count and go back together.
const SHORT_BREAKS: Finer = Finer {
    label: "Short breaks",
    riskier: |value, usual| {
        // The time they take of a day awake.
        let taken = |of: &Config| {
            u64::from(of.short_breaks_per_block) * (of.short_break_min_ms + of.short_break_max_ms)
        };
        taken(value) * usual.short_break_block_ms < taken(usual) * value.short_break_block_ms
    },
    same: |value, usual| {
        value.short_breaks_per_block == usual.short_breaks_per_block
            && value.short_break_block_ms == usual.short_break_block_ms
            && value.short_break_min_ms == usual.short_break_min_ms
            && value.short_break_max_ms == usual.short_break_max_ms
            && value.short_break_gap_ms == usual.short_break_gap_ms
    },
    copy: |value, usual| {
        value.short_breaks_per_block = usual.short_breaks_per_block;
        value.short_break_block_ms = usual.short_break_block_ms;
        value.short_break_min_ms = usual.short_break_min_ms;
        value.short_break_max_ms = usual.short_break_max_ms;
        value.short_break_gap_ms = usual.short_break_gap_ms;
    },
};

fn finer() -> impl Iterator<Item = &'static Finer> {
    const SHORT: &[Finer] = &[SHORT_BREAKS];
    FINER.iter().chain(SHORT)
}

/// What went back to its recommended value, for the page to say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Back {
    /// Each with the value it had.
    pub limits: Vec<(Limit, u64)>,
    /// The HTTP API's sends keep the pace again.
    pub api: bool,
    /// The names of the rest.
    pub others: Vec<String>,
}

/// Why a draft cannot be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Too small to send anything, or an interval of more than an hour.
    TooLittle(Limit),
    /// Above the most allowed, which is here.
    TooMuch(Limit, u64),
    /// The first is more than the second.
    Contradiction(Limit, Limit),
    /// Every day is closed.
    NoDay,
    NoHours(Days),
}

/// What has to be confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Limit(Limit, u64),
    AllDay(Days),
    /// The night after this day leaves less than six hours without sending.
    ShortNight(Days),
    /// Everything the HTTP API sends goes without the pace.
    ApiUnpaced,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    pub faults: Vec<Fault>,
    pub asks: Vec<Ask>,
}

/// Which limits hold a send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rules {
    /// All of them.
    Whole,
    /// The intervals and the quotas.
    Quick,
    /// All of them, and only a share of the quotas.
    Batch,
}

impl Settings {
    /// The HTTP API's own, kept as they were. Where it sent at any hour and
    /// slept at night, it gets the recommended hours: here there is no other
    /// sleep.
    pub fn adopted(mut pace: Config) -> Self {
        if pace.rest && pace.sleep {
            let usual = Config::default().hours(Days::Weekdays);
            for days in EVERY_DAY {
                if pace.hours(days) == Hours::AllDay {
                    pace.set_hours(days, usual);
                }
            }
        }
        let mut settings = Self {
            pace: pace.repaired().0,
            ..Self::default()
        };
        for limit in Limit::ALL {
            let value = limit.of(&settings);
            if limit.zone(value) == Zone::Over {
                settings.adopted.insert(limit, value);
            }
        }
        settings
    }

    /// Whether what the HTTP API sends goes without the pace.
    pub fn api_unpaced(&self) -> bool {
        self.api_unpaced
    }

    pub(super) fn with_api_paced(&self, paced: bool) -> Self {
        Self {
            api_unpaced: !paced,
            ..self.clone()
        }
    }

    /// What was stored. A value nobody could have saved goes back to the
    /// recommended one, and the names of those are returned for the log.
    pub(super) fn read(json: &str) -> (Self, Vec<&'static str>) {
        let Ok(mut settings) = serde_json::from_str::<Self>(json) else {
            return (Self::default(), vec!["all of them"]);
        };
        let mut repaired = Vec::new();
        for limit in Limit::ALL {
            let value = limit.of(&settings);
            if limit.riskier(value, settings.most(limit)) || limit.riskier(limit.mildest(), value) {
                limit.set(&mut settings, limit.marks().recommended);
                repaired.push(limit.name());
            }
        }
        let (pace, fields) = settings.pace.repaired();
        settings.pace = pace;
        repaired.extend(fields);
        (settings, repaired)
    }

    /// The riskiest value `limit` may have.
    pub(super) fn most(&self, limit: Limit) -> u64 {
        let ceiling = limit.marks().ceiling;
        match self.adopted.get(&limit) {
            Some(adopted) if limit.riskier(*adopted, ceiling) => *adopted,
            _ => ceiling,
        }
    }

    /// These with what the page may change taken from `draft`: the numbers,
    /// the hours and the breaks. Of the finer values only the recommended ones
    /// are taken.
    pub fn with(&self, draft: &Self) -> Self {
        let mut next = self.clone();
        for limit in Limit::ALL {
            limit.set(&mut next, limit.of(draft));
        }
        next.pace.quiet_start = draft.pace.quiet_start;
        next.pace.quiet_end = draft.pace.quiet_end;
        next.pace.saturday = draft.pace.saturday;
        next.pace.sunday = draft.pace.sunday;
        next.pace.weekdays_closed = draft.pace.weekdays_closed;
        next.pace.rest = draft.pace.rest;
        let usual = Config::default();
        for finer in finer().filter(|finer| (finer.same)(&draft.pace, &usual)) {
            (finer.copy)(&mut next.pace, &usual);
        }
        next.settle_adopted();
        next
    }

    /// An adopted value that went down may not go up again.
    fn settle_adopted(&mut self) {
        let mut adopted = std::mem::take(&mut self.adopted);
        adopted.retain(|limit, most| {
            let value = limit.of(self);
            if limit.riskier(*most, value) {
                *most = value;
            }
            limit.zone(*most) == Zone::Over
        });
        self.adopted = adopted;
    }

    /// What stands in the way of saving `draft` over these.
    pub fn review(&self, draft: &Self) -> Review {
        let next = self.with(draft);
        let mut review = Review::default();
        for limit in Limit::ALL {
            let value = limit.of(&next);
            if limit.riskier(limit.mildest(), value) {
                review.faults.push(Fault::TooLittle(limit));
            } else if limit.riskier(value, self.most(limit)) {
                review.faults.push(Fault::TooMuch(limit, self.most(limit)));
            } else if value != limit.of(self) && limit.zone(value) >= Zone::Ask {
                review.asks.push(Ask::Limit(limit, value));
            }
        }
        for (less, more) in [(Limit::Minute, Limit::Hour), (Limit::Hour, Limit::Day)] {
            if less.of(&next) > more.of(&next) {
                review.faults.push(Fault::Contradiction(less, more));
            }
        }
        let hours = EVERY_DAY.map(|days| next.pace.hours(days));
        if hours == [Hours::Closed; 3] {
            review.faults.push(Fault::NoDay);
        }
        let real = |time: TimeOfDay| TimeOfDay::new(time.hour, time.minute).is_some();
        for (days, hours) in EVERY_DAY.into_iter().zip(hours) {
            if matches!(hours, Hours::Between { from, to } if !real(from) || !real(to)) {
                review.faults.push(Fault::NoHours(days));
            }
        }
        if hours != EVERY_DAY.map(|days| self.pace.hours(days)) {
            for (days, hours) in EVERY_DAY.into_iter().zip(hours) {
                if hours == Hours::AllDay && self.pace.hours(days) != Hours::AllDay {
                    review.asks.push(Ask::AllDay(days));
                }
            }
            let changed = |days: Days| next.pace.hours(days) != self.pace.hours(days);
            for (evening, morning) in short_nights(&next.pace) {
                let ask = Ask::ShortNight(evening);
                if (changed(evening) || changed(morning)) && !review.asks.contains(&ask) {
                    review.asks.push(ask);
                }
            }
        }
        if !review.faults.is_empty() {
            review.asks.clear();
        }
        review
    }

    /// Each value riskier than the recommended one goes back to it, and a
    /// safer one stays.
    pub fn stepped_back(&self) -> (Self, Back) {
        let mut next = self.clone();
        let mut back = Back::default();
        for limit in Limit::ALL {
            let value = limit.of(self);
            if limit.zone(value) != Zone::Recommended {
                back.limits.push((limit, value));
                limit.set(&mut next, limit.marks().recommended);
            }
        }
        for days in self.risky_days() {
            let hours = self.pace.hours(days);
            let calmer = calmer(hours);
            if calmer != hours {
                next.pace.set_hours(days, calmer);
                back.say("Sending hours");
            }
        }
        if !next.pace.rest {
            next.pace.rest = true;
            back.say("Breaks");
        }
        let usual = Config::default();
        for finer in self.risky_finer() {
            (finer.copy)(&mut next.pace, &usual);
            back.say(finer.label);
        }
        back.api = std::mem::take(&mut next.api_unpaced);
        next.settle_adopted();
        (next, back)
    }

    /// Every number of the page at its recommended value, and what is riskier
    /// than recommended of the rest. Hours chosen within what is recommended,
    /// and closed days, stay, and so does the HTTP API's switch, which is on
    /// another page.
    pub fn recommended(&self) -> Self {
        let mut next = self.stepped_back().0.with_api_paced(!self.api_unpaced);
        for limit in Limit::ALL {
            limit.set(&mut next, limit.marks().recommended);
        }
        next
    }

    /// The days whose hours leave too little of a night, and those after them.
    pub(super) fn risky_days(&self) -> Vec<Days> {
        let nights = short_nights(&self.pace);
        EVERY_DAY
            .into_iter()
            .filter(|days| {
                self.pace.hours(*days) == Hours::AllDay
                    || nights.iter().any(|(a, b)| a == days || b == days)
            })
            .collect()
    }

    /// The finer values that are riskier than the library's own.
    pub(super) fn risky_finer(&self) -> impl Iterator<Item = &'static Finer> {
        let usual = Config::default();
        finer().filter(move |finer| (finer.riskier)(&self.pace, &usual))
    }

    /// The library with these settings. The hours without sending are the
    /// night, so the hours the page shows are the hours used.
    pub(super) fn pacer(&self, rules: Rules, zone: &TimeZone) -> Pacer {
        let mut config = self.pace.clone();
        config.sleep = false;
        match rules {
            Rules::Whole => {}
            Rules::Quick => {
                config.rest = false;
                for days in EVERY_DAY {
                    config.set_hours(days, Hours::AllDay);
                }
            }
            Rules::Batch => {
                for quota in [
                    &mut config.per_minute,
                    &mut config.per_hour,
                    &mut config.per_day,
                ] {
                    let share = u64::from(*quota) * u64::from(self.batch_share) / 1000;
                    // With a quota of one there is no share to leave.
                    *quota = u32::try_from(share).unwrap_or(u32::MAX).max(1);
                }
            }
        }
        Pacer::new(config, zone.clone()).expect("settings are checked or repaired before")
    }
}

impl Back {
    fn say(&mut self, name: &str) {
        if !self.others.iter().any(|other| other == name) {
            self.others.push(name.to_owned());
        }
    }
}

const DAY_MINUTES: i32 = 24 * 60;

/// From when to when, in minutes from the day's midnight.
fn span(hours: Hours) -> Option<(i32, i32)> {
    let minutes = |time: TimeOfDay| i32::from(time.hour) * 60 + i32::from(time.minute);
    match hours {
        Hours::Closed => None,
        Hours::AllDay => Some((0, DAY_MINUTES)),
        Hours::Between { from, to } => {
            let (from, to) = (minutes(from), minutes(to));
            Some((from, if to > from { to } else { to + DAY_MINUTES }))
        }
    }
}

/// The days, and those that open after them, with less than six hours in
/// between. One that is open all day is not among them.
fn short_nights(pace: &Config) -> Vec<(Days, Days)> {
    let week = [
        Days::Weekdays,
        Days::Weekdays,
        Days::Weekdays,
        Days::Weekdays,
        Days::Weekdays,
        Days::Saturday,
        Days::Sunday,
    ]
    .map(|days| (days, pace.hours(days)));
    let mut nights = Vec::new();
    for (index, (evening, hours)) in week.into_iter().enumerate() {
        let (morning, next) = week[(index + 1) % week.len()];
        let night = match (hours, next) {
            // A closed day in between is night enough.
            (Hours::AllDay, _) | (_, Hours::AllDay | Hours::Closed) => continue,
            _ => span(hours).zip(span(next)),
        };
        if let Some(((_, until), (from, _))) = night
            && from + DAY_MINUTES - until < 6 * 60
            && !nights.contains(&(evening, morning))
        {
            nights.push((evening, morning));
        }
    }
    nights
}

/// The part of `hours` that lies within the recommended ones of the same day, so
/// nothing opens that was closed. Hours with no such part, as those of a night
/// shift, stay, but for what they take of the morning and of the early night.
fn calmer(hours: Hours) -> Hours {
    let usual = Settings::default().pace.hours(Days::Weekdays);
    let (Some((from, until)), Some((opens, closes))) = (span(hours), span(usual)) else {
        return hours;
    };
    let time = |minutes: i32| {
        let minutes = minutes % DAY_MINUTES;
        TimeOfDay {
            hour: (minutes / 60) as u8,
            minute: (minutes % 60) as u8,
        }
    };
    let six_hours_on = closes + 6 * 60 - DAY_MINUTES;
    [(opens, closes), (six_hours_on, opens + DAY_MINUTES)]
        .map(|(opens, closes)| (from.max(opens), until.min(closes)))
        .into_iter()
        .find(|(from, until)| from < until)
        .map_or(hours, |(from, until)| Hours::Between {
            from: time(from),
            to: time(until),
        })
}
