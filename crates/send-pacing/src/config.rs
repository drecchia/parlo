//! The model's parameters, with safe defaults and their valid ranges.

use std::fmt;

/// Every parameter of the model. Times are milliseconds unless the name says
/// otherwise; `*_wpm` are words per minute; `profile_*` and `variation_*` are
/// per mille (1000 = unchanged).
///
/// The defaults are starting hypotheses, not measurements of anyone: 200
/// words a minute read and 40 typed, at most 3 sends a minute, 30 an hour and
/// 200 a day, 15 s between sends of an account and 60 s within a chat,
/// nothing between 22:00 and 08:00 local time, and a daily rest: a night's
/// sleep, a lunch break, a dinner break on half the days and two short
/// breaks in every 6 waking hours.
///
/// Saturday, Sunday and a closed week follow Monday to Friday's window until
/// they are set ([`Config::hours`]).
///
/// With the `serde` feature a missing field takes its default, so a file
/// written before a field existed still reads. Every field is always written:
/// a host that reads field by field knows them by the defaults' own JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
#[non_exhaustive]
pub struct Config {
    pub reading_wpm: u32,
    pub typing_wpm: u32,
    /// A pause to form the answer, for every message.
    pub think_ms: u64,
    /// Words of the outgoing text that cost no reflection.
    pub reflect_free_words: u32,
    /// Reflection per word past the free ones, up to `reflect_max_ms`.
    pub reflect_ms_per_word: u64,
    pub reflect_max_ms: u64,
    /// Rereading the text once costs this plus reading it at `reading_wpm`.
    pub correct_fixed_ms: u64,
    /// Picking and checking a ready file, by kind. A caption adds the text
    /// components on top; the file's length never counts.
    pub photo_prepare_ms: u64,
    pub video_prepare_ms: u64,
    pub audio_prepare_ms: u64,
    pub voice_prepare_ms: u64,
    /// The account's stable speed factor is drawn once in this range.
    pub profile_min: u32,
    pub profile_max: u32,
    /// Each message's own factor is drawn once in this range.
    pub variation_min: u32,
    pub variation_max: u32,
    /// The longest preparation; a longer one is capped to it.
    pub max_prepare_ms: u64,
    /// Received context read for one message counts at most this many words.
    pub read_max_words: u32,
    /// Received context older than this, in seconds, is not read.
    pub context_max_age_s: u64,
    /// Between two sends of the account, plus a per-message jitter drawn in
    /// `0..=account_jitter_ms`.
    pub min_account_interval_ms: u64,
    pub account_jitter_ms: u64,
    /// Between two sends to the same chat.
    pub min_chat_interval_ms: u64,
    /// Added to the preparation of a message to a chat with no history.
    pub no_history_penalty_ms: u64,
    /// Rolling quotas: at most this many sends in any 60 s, 1 h and 24 h.
    pub per_minute: u32,
    pub per_hour: u32,
    pub per_day: u32,
    /// Nothing is sent from `quiet_start` (inclusive) to `quiet_end`
    /// (exclusive), local time. Equal times turn the window off.
    pub quiet_start: TimeOfDay,
    pub quiet_end: TimeOfDay,
    /// Sending hours of their own for these days. `None`: the quiet window
    /// holds there too.
    pub saturday: Option<Hours>,
    pub sunday: Option<Hours>,
    /// Nothing is sent from Monday to Friday.
    pub weekdays_closed: bool,
    /// Sleep and breaks on top of the quiet window ([`crate::Rest`]); off,
    /// only the quiet window rests.
    pub rest: bool,
    /// Whether that rest has a night's sleep of its own. Off, the hours in
    /// which nothing is sent are the night: nothing is added to them, and the
    /// day's breaks are placed in its sending hours.
    pub sleep: bool,
    /// The usual time sleep starts, moved each night by up to
    /// `sleep_start_spread_ms` either way. Before noon it is the next
    /// morning's.
    pub sleep_start: TimeOfDay,
    pub sleep_start_spread_ms: u64,
    /// The usual night's length, give or take `sleep_spread_ms`; a night
    /// never lasts less than 6 or more than 10 hours.
    pub sleep_ms: u64,
    pub sleep_spread_ms: u64,
    /// Short breaks in each block of `short_break_block_ms` waking time,
    /// counted from the wake; a shorter last block gets its share, rounded
    /// down.
    pub short_breaks_per_block: u32,
    pub short_break_block_ms: u64,
    pub short_break_min_ms: u64,
    pub short_break_max_ms: u64,
    /// From the end of a short break to the start of the next, at least.
    pub short_break_gap_ms: u64,
    /// A long break starts every day between `lunch_from` and `lunch_to`,
    /// and a second between `dinner_from` and `dinner_to` on
    /// `second_long_break_permille` days in a thousand.
    pub long_break_min_ms: u64,
    pub long_break_max_ms: u64,
    pub lunch_from: TimeOfDay,
    pub lunch_to: TimeOfDay,
    pub dinner_from: TimeOfDay,
    pub dinner_to: TimeOfDay,
    pub second_long_break_permille: u32,
    /// Tries per message, counting the first.
    pub max_attempts: u32,
    /// The wait after the first failed try, doubled after each, up to
    /// `backoff_max_ms`.
    pub backoff_first_ms: u64,
    pub backoff_max_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            reading_wpm: 200,
            typing_wpm: 40,
            think_ms: 2_000,
            reflect_free_words: 15,
            reflect_ms_per_word: 150,
            reflect_max_ms: 8_000,
            correct_fixed_ms: 1_000,
            photo_prepare_ms: 4_000,
            video_prepare_ms: 6_000,
            audio_prepare_ms: 4_000,
            voice_prepare_ms: 4_000,
            profile_min: 900,
            profile_max: 1_100,
            variation_min: 850,
            variation_max: 1_150,
            max_prepare_ms: 600_000,
            read_max_words: 500,
            context_max_age_s: 86_400,
            min_account_interval_ms: 15_000,
            account_jitter_ms: 10_000,
            min_chat_interval_ms: 60_000,
            no_history_penalty_ms: 120_000,
            per_minute: 3,
            per_hour: 30,
            per_day: 200,
            quiet_start: TimeOfDay {
                hour: 22,
                minute: 0,
            },
            quiet_end: TimeOfDay { hour: 8, minute: 0 },
            saturday: None,
            sunday: None,
            weekdays_closed: false,
            rest: true,
            sleep: true,
            sleep_start: TimeOfDay {
                hour: 23,
                minute: 0,
            },
            sleep_start_spread_ms: 1_800_000,
            sleep_ms: 28_800_000,
            sleep_spread_ms: 2_700_000,
            short_breaks_per_block: 2,
            short_break_block_ms: 21_600_000,
            short_break_min_ms: 120_000,
            short_break_max_ms: 420_000,
            short_break_gap_ms: 2_700_000,
            long_break_min_ms: 1_500_000,
            long_break_max_ms: 3_600_000,
            lunch_from: TimeOfDay {
                hour: 11,
                minute: 30,
            },
            lunch_to: TimeOfDay {
                hour: 13,
                minute: 30,
            },
            dinner_from: TimeOfDay {
                hour: 18,
                minute: 30,
            },
            dinner_to: TimeOfDay {
                hour: 20,
                minute: 30,
            },
            second_long_break_permille: 500,
            max_attempts: 5,
            backoff_first_ms: 30_000,
            backoff_max_ms: 900_000,
        }
    }
}

/// Declares each numeric field's inclusive range once, for both checking
/// and repairing.
macro_rules! ranges {
    ($($field:ident: $min:expr => $max:expr),* $(,)?) => {
        impl Config {
            fn out_of_range(&self) -> Option<InvalidConfig> {
                $(
                    if !($min..=$max).contains(&u64::from(self.$field)) {
                        return Some(InvalidConfig {
                            field: stringify!($field),
                            rule: Rule::Range { min: $min, max: $max },
                        });
                    }
                )*
                None
            }

            fn repair_ranges(&mut self, defaults: &Self, repaired: &mut Vec<&'static str>) {
                $(
                    if !($min..=$max).contains(&u64::from(self.$field)) {
                        self.$field = defaults.$field;
                        repaired.push(stringify!($field));
                    }
                )*
            }
        }
    };
}

const UNBOUNDED: u64 = u32::MAX as u64;

ranges! {
    reading_wpm: 50 => 1_000,
    typing_wpm: 10 => 200,
    think_ms: 0 => 60_000,
    reflect_free_words: 0 => 1_000,
    reflect_ms_per_word: 0 => 2_000,
    reflect_max_ms: 0 => 120_000,
    correct_fixed_ms: 0 => 60_000,
    photo_prepare_ms: 0 => 300_000,
    video_prepare_ms: 0 => 300_000,
    audio_prepare_ms: 0 => 300_000,
    voice_prepare_ms: 0 => 300_000,
    profile_min: 500 => 2_000,
    profile_max: 500 => 2_000,
    variation_min: 500 => 2_000,
    variation_max: 500 => 2_000,
    max_prepare_ms: 1_000 => 3_600_000,
    read_max_words: 0 => 10_000,
    context_max_age_s: 0 => 604_800,
    min_account_interval_ms: 1_000 => 3_600_000,
    account_jitter_ms: 0 => 600_000,
    min_chat_interval_ms: 0 => 86_400_000,
    no_history_penalty_ms: 0 => 86_400_000,
    per_minute: 1 => UNBOUNDED,
    per_hour: 1 => UNBOUNDED,
    per_day: 1 => UNBOUNDED,
    max_attempts: 1 => 10,
    sleep_start_spread_ms: 0 => 1_800_000,
    sleep_ms: 21_600_000 => 36_000_000,
    sleep_spread_ms: 0 => 3_600_000,
    short_breaks_per_block: 0 => 6,
    short_break_block_ms: 3_600_000 => 43_200_000,
    short_break_min_ms: 30_000 => 1_800_000,
    short_break_max_ms: 30_000 => 1_800_000,
    short_break_gap_ms: 0 => 10_800_000,
    long_break_min_ms: 300_000 => 7_200_000,
    long_break_max_ms: 300_000 => 7_200_000,
    second_long_break_permille: 0 => 1_000,
    backoff_first_ms: 1_000 => 3_600_000,
    backoff_max_ms: 1_000 => 3_600_000,
}

impl Config {
    /// When these days may send.
    pub fn hours(&self, days: Days) -> Hours {
        let own = match days {
            Days::Weekdays => self.weekdays_closed.then_some(Hours::Closed),
            Days::Saturday => self.saturday,
            Days::Sunday => self.sunday,
        };
        own.unwrap_or(Hours::Between {
            from: self.quiet_end,
            to: self.quiet_start,
        })
        .whole()
    }

    /// Sets when these days may send, and only these: the others keep the
    /// hours they had, also where they followed Monday to Friday's.
    pub fn set_hours(&mut self, days: Days, hours: Hours) {
        match days {
            Days::Saturday => self.saturday = Some(hours),
            Days::Sunday => self.sunday = Some(hours),
            Days::Weekdays => {
                // The quiet window is theirs, also while the week is closed.
                let window = Hours::Between {
                    from: self.quiet_end,
                    to: self.quiet_start,
                };
                self.saturday.get_or_insert(window.whole());
                self.sunday.get_or_insert(window.whole());
                self.weekdays_closed = hours == Hours::Closed;
                match hours {
                    Hours::Closed => {}
                    Hours::AllDay => self.quiet_start = self.quiet_end,
                    Hours::Between { from, to } => {
                        self.quiet_end = from;
                        self.quiet_start = to;
                    }
                }
            }
        }
    }

    /// Whether one pair of times no longer says it all.
    pub(crate) fn by_day(&self) -> bool {
        self.weekdays_closed || self.saturday.is_some() || self.sunday.is_some()
    }

    /// Accepts the configuration only when every field is valid; otherwise
    /// names the first invalid field.
    pub fn validate(&self) -> Result<(), InvalidConfig> {
        if let Some(invalid) = self.out_of_range() {
            return Err(invalid);
        }
        for (field, valid) in self.times() {
            if !valid {
                return Err(InvalidConfig {
                    field,
                    rule: Rule::Time,
                });
            }
        }
        for (field, hours) in [("saturday", self.saturday), ("sunday", self.sunday)] {
            if !hours.is_none_or(Hours::is_valid) {
                return Err(InvalidConfig {
                    field,
                    rule: Rule::Hours,
                });
            }
        }
        for (field, other, valid) in self.orderings() {
            if !valid {
                return Err(InvalidConfig {
                    field,
                    rule: Rule::NotAbove(other),
                });
            }
        }
        if !self.short_breaks_fit() {
            return Err(InvalidConfig {
                field: "short_breaks_per_block",
                rule: Rule::ShortBreaksFit,
            });
        }
        Ok(())
    }

    /// For a configuration read from storage: every invalid field goes back
    /// to its default (both fields of a pair out of order), and the names of
    /// the fields replaced are returned, for a log that shows no values.
    pub fn repaired(mut self) -> (Self, Vec<&'static str>) {
        let defaults = Self::default();
        let mut repaired = Vec::new();
        self.repair_ranges(&defaults, &mut repaired);
        for (field, valid) in self.times() {
            if !valid {
                *self.time_mut(field) = defaults.time(field);
                repaired.push(field);
            }
        }
        for (field, hours) in [
            ("saturday", &mut self.saturday),
            ("sunday", &mut self.sunday),
        ] {
            if !hours.is_none_or(Hours::is_valid) {
                *hours = None;
                repaired.push(field);
            }
        }
        // In order, so a quota pair fixed first is checked against the next.
        while let Some((field, _, _)) = self.orderings().into_iter().find(|(_, _, ok)| !ok) {
            match field {
                "profile_min" => {
                    self.profile_min = defaults.profile_min;
                    self.profile_max = defaults.profile_max;
                }
                "variation_min" => {
                    self.variation_min = defaults.variation_min;
                    self.variation_max = defaults.variation_max;
                }
                "backoff_first_ms" => {
                    self.backoff_first_ms = defaults.backoff_first_ms;
                    self.backoff_max_ms = defaults.backoff_max_ms;
                }
                "short_break_min_ms" => {
                    self.short_break_min_ms = defaults.short_break_min_ms;
                    self.short_break_max_ms = defaults.short_break_max_ms;
                }
                "long_break_min_ms" => {
                    self.long_break_min_ms = defaults.long_break_min_ms;
                    self.long_break_max_ms = defaults.long_break_max_ms;
                }
                "lunch_from" => {
                    self.lunch_from = defaults.lunch_from;
                    self.lunch_to = defaults.lunch_to;
                }
                "dinner_from" => {
                    self.dinner_from = defaults.dinner_from;
                    self.dinner_to = defaults.dinner_to;
                }
                // The quotas go back together: the defaults are in order.
                _ => {
                    self.per_minute = defaults.per_minute;
                    self.per_hour = defaults.per_hour;
                    self.per_day = defaults.per_day;
                }
            }
            repaired.push(field);
        }
        // Short breaks that cannot fit their block go back together.
        if !self.short_breaks_fit() {
            self.short_breaks_per_block = defaults.short_breaks_per_block;
            self.short_break_block_ms = defaults.short_break_block_ms;
            self.short_break_min_ms = defaults.short_break_min_ms;
            self.short_break_max_ms = defaults.short_break_max_ms;
            self.short_break_gap_ms = defaults.short_break_gap_ms;
            repaired.push("short_breaks_per_block");
        }
        (self, repaired)
    }

    /// Whether every short break of a block always fits: each takes an
    /// equal slot of the block, and the longest break plus the gap after the
    /// one before must fit in a slot, so no break is ever left out.
    fn short_breaks_fit(&self) -> bool {
        u64::from(self.short_breaks_per_block).saturating_mul(
            self.short_break_max_ms
                .saturating_add(self.short_break_gap_ms),
        ) <= self.short_break_block_ms
    }

    /// The times of day, and whether each is a real one.
    fn times(&self) -> [(&'static str, bool); 7] {
        [
            "quiet_start",
            "quiet_end",
            "sleep_start",
            "lunch_from",
            "lunch_to",
            "dinner_from",
            "dinner_to",
        ]
        .map(|field| (field, self.time(field).is_valid()))
    }

    fn time(&self, field: &str) -> TimeOfDay {
        match field {
            "quiet_start" => self.quiet_start,
            "quiet_end" => self.quiet_end,
            "sleep_start" => self.sleep_start,
            "lunch_from" => self.lunch_from,
            "lunch_to" => self.lunch_to,
            "dinner_from" => self.dinner_from,
            _ => self.dinner_to,
        }
    }

    fn time_mut(&mut self, field: &str) -> &mut TimeOfDay {
        match field {
            "quiet_start" => &mut self.quiet_start,
            "quiet_end" => &mut self.quiet_end,
            "sleep_start" => &mut self.sleep_start,
            "lunch_from" => &mut self.lunch_from,
            "lunch_to" => &mut self.lunch_to,
            "dinner_from" => &mut self.dinner_from,
            _ => &mut self.dinner_to,
        }
    }

    /// Pairs whose first field must not exceed the second.
    fn orderings(&self) -> [(&'static str, &'static str, bool); 9] {
        [
            (
                "profile_min",
                "profile_max",
                self.profile_min <= self.profile_max,
            ),
            (
                "variation_min",
                "variation_max",
                self.variation_min <= self.variation_max,
            ),
            ("per_minute", "per_hour", self.per_minute <= self.per_hour),
            ("per_hour", "per_day", self.per_hour <= self.per_day),
            (
                "backoff_first_ms",
                "backoff_max_ms",
                self.backoff_first_ms <= self.backoff_max_ms,
            ),
            (
                "short_break_min_ms",
                "short_break_max_ms",
                self.short_break_min_ms <= self.short_break_max_ms,
            ),
            (
                "long_break_min_ms",
                "long_break_max_ms",
                self.long_break_min_ms <= self.long_break_max_ms,
            ),
            ("lunch_from", "lunch_to", self.lunch_from <= self.lunch_to),
            (
                "dinner_from",
                "dinner_to",
                self.dinner_from <= self.dinner_to,
            ),
        ]
    }
}

/// A local time of day, `HH:MM`. Serialized as that text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeOfDay {
    pub hour: u8,
    pub minute: u8,
}

impl TimeOfDay {
    pub fn new(hour: u8, minute: u8) -> Option<Self> {
        let time = Self { hour, minute };
        time.is_valid().then_some(time)
    }

    fn is_valid(self) -> bool {
        self.hour < 24 && self.minute < 60
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl std::str::FromStr for TimeOfDay {
    type Err = InvalidConfig;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidConfig {
            field: "time of day",
            rule: Rule::Time,
        };
        let (hour, minute) = text.split_once(':').ok_or_else(invalid)?;
        if hour.len() != 2 || minute.len() != 2 {
            return Err(invalid());
        }
        let hour = hour.parse().map_err(|_| invalid())?;
        let minute = minute.parse().map_err(|_| invalid())?;
        Self::new(hour, minute).ok_or_else(invalid)
    }
}

/// The days that share sending hours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Days {
    /// Monday to Friday.
    Weekdays,
    Saturday,
    Sunday,
}

/// When a day may send, in local time. Serialized as `"closed"`, `"all_day"`
/// or `"08:00-22:00"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hours {
    /// Nothing is sent on that date, nor in what the day before had left past
    /// midnight.
    Closed,
    /// No limit by hour.
    AllDay,
    /// From `from` (inclusive) to `to` (exclusive), on the next day when `to`
    /// is not after `from`. Equal times are [`Hours::AllDay`].
    Between { from: TimeOfDay, to: TimeOfDay },
}

impl Hours {
    /// The same hours, with equal times as what they mean.
    fn whole(self) -> Self {
        match self {
            Self::Between { from, to } if from == to => Self::AllDay,
            hours => hours,
        }
    }

    fn is_valid(self) -> bool {
        match self {
            Self::Closed | Self::AllDay => true,
            Self::Between { from, to } => from.is_valid() && to.is_valid(),
        }
    }
}

impl fmt::Display for Hours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("closed"),
            Self::AllDay => f.write_str("all_day"),
            Self::Between { from, to } => write!(f, "{from}-{to}"),
        }
    }
}

impl std::str::FromStr for Hours {
    type Err = InvalidConfig;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "closed" => Ok(Self::Closed),
            "all_day" => Ok(Self::AllDay),
            _ => text
                .split_once('-')
                .and_then(|(from, to)| {
                    Some(Self::Between {
                        from: from.parse().ok()?,
                        to: to.parse().ok()?,
                    })
                })
                .ok_or(InvalidConfig {
                    field: "sending hours",
                    rule: Rule::Hours,
                }),
        }
    }
}

/// Text in a settings file, by `Display` and `FromStr`.
#[cfg(feature = "serde")]
macro_rules! as_text {
    ($($type:ty),*) => {
        $(
            impl serde::Serialize for $type {
                fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                    serializer.collect_str(self)
                }
            }

            impl<'de> serde::Deserialize<'de> for $type {
                fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                    let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                    text.parse().map_err(serde::de::Error::custom)
                }
            }
        )*
    };
}

#[cfg(feature = "serde")]
as_text!(TimeOfDay, Hours);

/// Why a configuration was refused: the field and the rule it breaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidConfig {
    field: &'static str,
    rule: Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Rule {
    Range { min: u64, max: u64 },
    NotAbove(&'static str),
    Time,
    Hours,
    ShortBreaksFit,
}

impl InvalidConfig {
    /// The name of the invalid field, as in [`Config`].
    pub fn field(&self) -> &'static str {
        self.field
    }
}

impl fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let field = self.field;
        match &self.rule {
            Rule::Range { min, max } if *max == UNBOUNDED => {
                write!(f, "`{field}` must be at least {min}")
            }
            Rule::Range { min, max } => write!(f, "`{field}` must be from {min} to {max}"),
            Rule::NotAbove(other) => write!(f, "`{field}` must not be greater than `{other}`"),
            Rule::Time => write!(f, "`{field}` must be a time from 00:00 to 23:59"),
            Rule::Hours => write!(
                f,
                "`{field}` must be hours as 08:00-22:00, `closed` or `all_day`"
            ),
            Rule::ShortBreaksFit => write!(
                f,
                "`{field}` breaks of `short_break_max_ms` plus `short_break_gap_ms` each must fit in `short_break_block_ms`"
            ),
        }
    }
}

impl std::error::Error for InvalidConfig {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert_eq!(Config::default().validate(), Ok(()));
        assert_eq!(Config::default().repaired().1, Vec::<&str>::new());
    }

    #[test]
    fn repair_restores_only_the_broken_fields() {
        let mut config = Config {
            typing_wpm: 0,
            think_ms: 1,
            variation_min: 1_200,
            variation_max: 1_100,
            per_minute: 50,
            quiet_end: TimeOfDay {
                hour: 24,
                minute: 0,
            },
            ..Config::default()
        };
        config.reading_wpm = 300;
        let (repaired, fields) = config.repaired();
        assert_eq!(
            fields,
            ["typing_wpm", "quiet_end", "variation_min", "per_minute"]
        );
        let defaults = Config::default();
        assert_eq!(repaired.typing_wpm, defaults.typing_wpm);
        assert_eq!(repaired.variation_min, defaults.variation_min);
        assert_eq!(repaired.variation_max, defaults.variation_max);
        assert_eq!(repaired.per_minute, defaults.per_minute);
        assert_eq!(repaired.quiet_end, defaults.quiet_end);
        assert_eq!(repaired.think_ms, 1, "valid fields stay");
        assert_eq!(repaired.reading_wpm, 300);
        assert_eq!(repaired.validate(), Ok(()));
    }

    #[test]
    fn times_parse_only_as_hh_mm() {
        assert_eq!("07:05".parse(), Ok(TimeOfDay { hour: 7, minute: 5 }));
        assert_eq!(TimeOfDay { hour: 7, minute: 5 }.to_string(), "07:05");
        for bad in ["7:05", "24:00", "12:60", "12-00", "", "aa:bb"] {
            assert!(bad.parse::<TimeOfDay>().is_err(), "{bad}");
        }
    }
}
