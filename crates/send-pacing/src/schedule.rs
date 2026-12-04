//! When a prepared message may go: the latest of every hard limit, moved
//! out of the quiet window.

use jiff::Timestamp;
use jiff::civil::Date;

use crate::{Pacer, Plan, TimeOfDay, ms};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The account's earlier sends (reservations), as the host recorded them.
/// A send counts from the moment it was reserved, whether or not it went
/// out, and is never given back.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sends<'a> {
    /// Every reservation of the account in at least the last 24 hours,
    /// oldest first. Older ones may be left out.
    pub account: &'a [i64],
    /// The latest reservation in the message's chat, if any.
    pub last_in_chat: Option<i64>,
}

/// Which limit decides [`Schedule::at`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Blocker {
    /// The preparation itself.
    Prepare,
    AccountInterval,
    ChatInterval,
    NoHistory,
    QuotaMinute,
    QuotaHour,
    QuotaDay,
    RetryBackoff,
    /// The other limits ended inside the quiet window.
    QuietWindow,
}

impl Blocker {
    /// The limit's name in snake case, for a status a program reads.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::AccountInterval => "account_interval",
            Self::ChatInterval => "chat_interval",
            Self::NoHistory => "no_history",
            Self::QuotaMinute => "quota_minute",
            Self::QuotaHour => "quota_hour",
            Self::QuotaDay => "quota_day",
            Self::RetryBackoff => "retry_backoff",
            Self::QuietWindow => "quiet_window",
        }
    }
}

/// The earliest time a message may be sent, given what is known now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub at: i64,
    /// The limit that ends last. When several end together, the first in
    /// [`Blocker`]'s order.
    pub blocked_by: Blocker,
}

impl Schedule {
    /// Whether the message may be reserved and sent at `now`. Limits are
    /// inclusive: due exactly at [`Schedule::at`].
    pub fn is_due(&self, now: i64) -> bool {
        now >= self.at
    }
}

impl Pacer {
    /// When the prepared message may be sent, from the current
    /// configuration's limits (a tighter limit applies to a message already
    /// prepared; its preparation stays as planned). Pure: compute it again on
    /// every wake, and right before reserving.
    pub fn schedule(&self, plan: &Plan, sends: &Sends<'_>, retry_at: Option<i64>) -> Schedule {
        let config = &self.config;
        let account = sends.account;
        debug_assert!(account.is_sorted(), "sends must be oldest first");
        // The latest send of the account is the last one.
        let quota = |count: u32, window: i64| {
            let count = usize::try_from(count).unwrap_or(usize::MAX);
            // Room in every window ending at t means the count-th most recent
            // send left it: t >= that send + window.
            account
                .len()
                .checked_sub(count)
                .map(|index| account[index].saturating_add(window))
        };
        let bounds = [
            (Blocker::Prepare, Some(plan.ready_at)),
            (
                Blocker::AccountInterval,
                account.last().map(|last| {
                    last.saturating_add(ms(config.min_account_interval_ms))
                        .saturating_add(ms(plan.jitter_ms))
                }),
            ),
            (
                Blocker::ChatInterval,
                sends
                    .last_in_chat
                    .map(|last| last.saturating_add(ms(config.min_chat_interval_ms))),
            ),
            (
                Blocker::NoHistory,
                plan.new_chat.then(|| {
                    plan.ready_at
                        .saturating_add(ms(config.no_history_penalty_ms))
                }),
            ),
            (Blocker::QuotaMinute, quota(config.per_minute, MINUTE)),
            (Blocker::QuotaHour, quota(config.per_hour, HOUR)),
            (Blocker::QuotaDay, quota(config.per_day, DAY)),
            (Blocker::RetryBackoff, retry_at),
        ];
        let mut schedule = Schedule {
            at: plan.ready_at,
            blocked_by: Blocker::Prepare,
        };
        for (blocker, bound) in bounds {
            if let Some(bound) = bound
                && bound > schedule.at
            {
                schedule = Schedule {
                    at: bound,
                    blocked_by: blocker,
                };
            }
        }
        if let Some(end) = self.quiet_end(schedule.at) {
            schedule = Schedule {
                at: self.after_quiet(end, plan.jitter_ms),
                blocked_by: Blocker::QuietWindow,
            };
        }
        schedule
    }

    /// The end of the quiet window `at` falls in, if it does.
    pub(crate) fn quiet_end(&self, at: i64) -> Option<i64> {
        let (start, end) = (self.config.quiet_start, self.config.quiet_end);
        if start == end {
            return None;
        }
        let date = self
            .zone
            .to_datetime(Timestamp::from_millisecond(at).ok()?)
            .date();
        // A window that crosses midnight began the day before.
        [date.yesterday().ok(), Some(date)]
            .into_iter()
            .flatten()
            .filter_map(|day| self.quiet_window(day))
            .find(|(from, to)| (*from..*to).contains(&at))
            .map(|(_, to)| to)
    }

    /// The quiet window that starts on `day`, as instants. A local time that
    /// does not exist or repeats at a daylight saving change resolves as
    /// RFC 5545's "compatible": the later instant of a gap, the earlier of a
    /// fold.
    fn quiet_window(&self, day: Date) -> Option<(i64, i64)> {
        let (start, end) = (self.config.quiet_start, self.config.quiet_end);
        let end_day = if end < start {
            day.tomorrow().ok()?
        } else {
            day
        };
        let from = self.instant(day, start)?;
        let to = self.instant(end_day, end)?;
        (from < to).then_some((from, to))
    }

    fn instant(&self, day: Date, time: TimeOfDay) -> Option<i64> {
        let local = day.at(time.hour as i8, time.minute as i8, 0, 0);
        Some(self.zone.to_timestamp(local).ok()?.as_millisecond())
    }

    /// When a message held by a quiet window ending at `end` goes: the end
    /// plus its jitter, unless that lands in the next window, as it can when
    /// the time between two windows is shorter than the jitter.
    fn after_quiet(&self, mut end: i64, jitter_ms: u64) -> i64 {
        let jittered = end.saturating_add(ms(jitter_ms));
        if self.quiet_end(jittered).is_none() {
            return jittered;
        }
        // A daylight saving change can put an end inside the next window;
        // a few steps always leave it.
        for _ in 0..3 {
            match self.quiet_end(end) {
                Some(next) => end = next,
                None => break,
            }
        }
        end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Components, Config, TimeZone};

    fn pacer(zone: TimeZone, start: (u8, u8), end: (u8, u8)) -> Pacer {
        let config = Config {
            quiet_start: TimeOfDay::new(start.0, start.1).unwrap(),
            quiet_end: TimeOfDay::new(end.0, end.1).unwrap(),
            ..Config::default()
        };
        Pacer::new(config, zone).unwrap()
    }

    fn at(text: &str) -> i64 {
        text.parse::<Timestamp>().unwrap().as_millisecond()
    }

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
        }
    }

    fn new_york() -> TimeZone {
        TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap()
    }

    #[test]
    fn a_window_ending_in_a_spring_forward_gap_ends_after_it() {
        // 2024-03-10: 02:00 EST jumps to 03:00 EDT, so 02:30 does not exist.
        let pacer = pacer(new_york(), (22, 0), (2, 30));
        let end = at("2024-03-10T07:30:00Z"); // 03:30 EDT
        assert_eq!(pacer.quiet_end(at("2024-03-10T04:00:00Z")), Some(end));
        assert_eq!(pacer.quiet_end(end - 1), Some(end));
        assert_eq!(pacer.quiet_end(end), None);
        let schedule = pacer.schedule(&ready(at("2024-03-10T04:00:00Z")), &Sends::default(), None);
        assert_eq!(schedule.at, end);
        assert_eq!(schedule.blocked_by, Blocker::QuietWindow);
    }

    #[test]
    fn a_window_ending_in_a_fall_back_fold_ends_at_its_first_pass() {
        // 2024-11-03: 02:00 EDT falls back to 01:00 EST; 01:30 happens twice.
        let pacer = pacer(new_york(), (22, 0), (1, 30));
        let end = at("2024-11-03T05:30:00Z"); // the first 01:30, EDT
        assert_eq!(pacer.quiet_end(end - 1), Some(end));
        assert_eq!(pacer.quiet_end(end), None);
        // The second pass through 01:00-01:30 (EST) is no new window.
        assert_eq!(pacer.quiet_end(at("2024-11-03T06:10:00Z")), None);
        // And the next window starts at 22:00 EST.
        assert_eq!(
            pacer.quiet_end(at("2024-11-04T03:00:00Z")),
            Some(at("2024-11-04T06:30:00Z"))
        );
        assert_eq!(pacer.quiet_end(at("2024-11-04T02:59:59.999Z")), None);
    }

    #[test]
    fn a_window_within_one_day_and_an_empty_one() {
        let pacer = pacer(TimeZone::UTC, (1, 0), (5, 0));
        assert_eq!(pacer.quiet_end(at("2026-01-01T00:59:59.999Z")), None);
        assert_eq!(
            pacer.quiet_end(at("2026-01-01T01:00:00Z")),
            Some(at("2026-01-01T05:00:00Z"))
        );
        let off = self::pacer(TimeZone::UTC, (3, 0), (3, 0));
        assert_eq!(off.quiet_end(at("2026-01-01T03:00:00Z")), None);
    }

    #[test]
    fn jitter_that_would_land_in_the_next_window_is_dropped() {
        // Quiet from 00:01 to 00:00: one minute a day may send.
        let pacer = pacer(TimeZone::UTC, (0, 1), (0, 0));
        let mut plan = ready(at("2026-01-01T12:00:00Z"));
        plan.jitter_ms = 120_000;
        let schedule = pacer.schedule(&plan, &Sends::default(), None);
        assert_eq!(schedule.at, at("2026-01-02T00:00:00Z"));
        assert_eq!(pacer.quiet_end(schedule.at), None);
    }
}
