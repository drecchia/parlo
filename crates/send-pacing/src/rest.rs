//! When the account rests: the quiet window, and each day's sleep and
//! breaks drawn from the account's [`RestSeed`].
//!
//! A day is never stored. It is derived from the seed and the local date by
//! a fixed generator ([`DayRandom`], SplitMix64) that the messages' draws
//! never touch, so queuing, cancelling, waking up or restarting never draws
//! a day again; only another configuration or time zone does. The rest is
//! the union of every interval: overlapping or touching ones merge, so a
//! break inside the quiet window adds nothing. Intervals are `[from, until)`.
//! Every search through the days stops after [`HORIZON_DAYS`].

use jiff::Timestamp;
use jiff::civil::{Date, Weekday};

use crate::{Days, Hours, Pacer, Plan, Random, TimeOfDay, ms};

const DAY: i64 = 24 * 60 * 60 * 1000;
/// A night's bounds, whatever its spread.
const SLEEP_SHORTEST: u64 = 6 * 60 * 60 * 1000;
const SLEEP_LONGEST: u64 = 10 * 60 * 60 * 1000;
/// Waking time that gets one long break for sure and a second on some days.
const LONG_BREAK_PERIOD: i64 = 15 * 60 * 60 * 1000;
/// The furthest any search through the days goes. Settings that leave no
/// time awake hold the queue rather than search forever.
pub const HORIZON_DAYS: usize = 400;

/// The account's rest days, as a seed drawn once per account and stored by
/// the host. The same seed, configuration and time zone always give the
/// same days.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RestSeed(u64);

impl RestSeed {
    /// Draws a new account's seed: two draws.
    pub fn draw<R: Random + ?Sized>(rng: &mut R) -> Self {
        let high = u64::from(rng.between(0, u32::MAX));
        let low = u64::from(rng.between(0, u32::MAX));
        Self(high << 32 | low)
    }

    /// A seed the host stored.
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    pub fn bits(self) -> u64 {
        self.0
    }
}

/// What the account rests for. When intervals merge, the one that ends last
/// names the rest; at the same end, the later variant here wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RestKind {
    ShortBreak,
    LongBreak,
    Sleep,
    QuietWindow,
}

impl RestKind {
    /// The kind's name in snake case, as [`crate::Blocker::as_str`] names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ShortBreak => "short_break",
            Self::LongBreak => "long_break",
            Self::Sleep => "sleep",
            Self::QuietWindow => "quiet_window",
        }
    }
}

/// A rest from `from` (inclusive) to `until` (exclusive), in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rest {
    pub kind: RestKind,
    pub from: i64,
    pub until: i64,
}

/// One day's draws: SplitMix64 started from the seed and the date.
struct DayRandom(u64);

impl DayRandom {
    fn new(seed: RestSeed, day: Date) -> Self {
        let key = i64::from(day.year()) * 512 + i64::from(day.month()) * 32 + i64::from(day.day());
        Self(seed.0 ^ (key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..=span`.
    fn uniform(&mut self, span: i64) -> i64 {
        i64::from(self.between(0, u32::try_from(span.max(0)).unwrap_or(u32::MAX)))
    }

    /// The mean of two uniform draws in `min..=max`: a triangle that
    /// favours the middle and never leaves the range.
    fn central(&mut self, min: u64, max: u64) -> i64 {
        let narrow = |value: u64| u32::try_from(value).unwrap_or(u32::MAX);
        let (min, max) = (narrow(min), narrow(max));
        let sum = u64::from(self.between(min, max)) + u64::from(self.between(min, max));
        ms(sum.div_ceil(2))
    }
}

impl Random for DayRandom {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        min + (self.next() % (u64::from(max - min) + 1)) as u32
    }
}

/// Grows `block` by every interval of `others` it overlaps or touches.
fn grow(mut block: (i64, i64), others: &[(i64, i64)]) -> (i64, i64) {
    loop {
        let mut grown = false;
        for &(from, until) in others {
            if from <= block.1 && until >= block.0 && (from < block.0 || until > block.1) {
                block = (block.0.min(from), block.1.max(until));
                grown = true;
            }
        }
        if !grown {
            return block;
        }
    }
}

impl Pacer {
    /// The account's rest around `at`, if it rests then: the merged rest's
    /// start and end, named by the interval that ends last. The start of one
    /// that lasts longer than two days is not looked for: `from` is then only
    /// as far back as the search went.
    pub fn rest_at(&self, at: i64, seed: RestSeed) -> Option<Rest> {
        let mut rest = self.block_at(seed, at)?;
        // A rest may run on past the days looked at: follow it.
        for _ in 0..HORIZON_DAYS {
            match self.block_at(seed, rest.until) {
                Some(next) => {
                    rest.until = next.until;
                    rest.kind = next.kind;
                }
                None => break,
            }
        }
        Some(rest)
    }

    /// Every interval of rest overlapping `from..to`, unmerged and oldest
    /// first: the quiet windows, the nights and the breaks.
    pub fn rests(&self, from: i64, to: i64, seed: RestSeed) -> Vec<Rest> {
        let mut rests = self.intervals(seed, from, to);
        rests.retain(|rest| rest.until > from && rest.from < to);
        rests
    }

    /// The sending hours that hold `at`, or that open later on its local day:
    /// when they start and end. `None` on a closed day, and once the day's
    /// hours are over.
    pub fn hours_at(&self, at: i64) -> Option<(i64, i64)> {
        let day = self.date(at)?;
        [day.yesterday().ok(), Some(day)]
            .into_iter()
            .flatten()
            .filter_map(|day| self.open_hours(day))
            .find(|(_, until)| at < *until)
    }

    /// When a message that becomes the head at `now` starts preparing:
    /// `now`, or the end of the rest `now` falls in.
    pub fn start_at(&self, now: i64, seed: RestSeed) -> i64 {
        self.rest_at(now, seed).map_or(now, |rest| rest.until)
    }

    /// When the preparation ends: its remaining work counted from
    /// [`Plan::resumed_at`], outside the rest. `i64::MAX` when the days
    /// searched ([`HORIZON_DAYS`]) leave no time to finish it: the message
    /// is held, never sent unprepared.
    pub fn prepared_at(&self, plan: &Plan, seed: RestSeed) -> i64 {
        let remaining = plan.remaining_ms();
        match self.work(seed, plan.resumed_at, remaining, i64::MAX) {
            (time, done) if done == remaining => time,
            _ => i64::MAX,
        }
    }

    /// The plan with the work done by `at` recorded, for a host to store
    /// before the configuration changes: the work already done stays done
    /// whatever days the new configuration draws.
    pub fn checkpoint(&self, plan: &Plan, at: i64, seed: RestSeed) -> Plan {
        if at <= plan.resumed_at {
            return *plan;
        }
        let remaining = plan.remaining_ms();
        let (time, done) = self.work(seed, plan.resumed_at, remaining, at);
        Plan {
            // A preparation already over keeps its real end; one still
            // under way resumes from `at`.
            resumed_at: if done == remaining { time } else { at },
            done_ms: plan.done_ms.saturating_add(done),
            ..*plan
        }
    }

    /// Spends `work` milliseconds of time awake from `from`, stopping at
    /// `until`: the time it reached and the work spent.
    fn work(&self, seed: RestSeed, from: i64, work: u64, until: i64) -> (i64, u64) {
        let mut time = from;
        let mut left = work;
        let spend = |time: &mut i64, left: &mut u64, stop: i64| -> bool {
            let gap = u64::try_from(stop.saturating_sub(*time)).unwrap_or(0);
            if gap >= *left {
                *time = time.saturating_add(ms(*left));
                *left = 0;
                return true;
            }
            *left -= gap;
            *time = stop;
            false
        };
        for _ in 0..HORIZON_DAYS {
            if left == 0 || time >= until {
                break;
            }
            let end = time.saturating_add(DAY);
            for block in self.blocks(seed, time, end) {
                if block.from > time && spend(&mut time, &mut left, block.from.min(until)) {
                    return (time, work);
                }
                if time >= until {
                    return (time, work - left);
                }
                time = time.max(block.until);
            }
            if time < end && spend(&mut time, &mut left, end.min(until)) {
                return (time, work);
            }
        }
        (time, work - left)
    }

    /// The merged rest that holds `at`, among the days around it.
    fn block_at(&self, seed: RestSeed, at: i64) -> Option<Rest> {
        self.blocks(seed, at, at.saturating_add(1))
            .into_iter()
            .find(|block| block.from <= at && at < block.until)
    }

    /// The merged rest overlapping `from..to`, oldest first.
    fn blocks(&self, seed: RestSeed, from: i64, to: i64) -> Vec<Rest> {
        let mut merged: Vec<Rest> = Vec::new();
        for rest in self.intervals(seed, from, to) {
            match merged.last_mut() {
                Some(last) if rest.from <= last.until => {
                    if (rest.until, rest.kind) > (last.until, last.kind) {
                        last.until = rest.until;
                        last.kind = rest.kind;
                    }
                }
                _ => merged.push(rest),
            }
        }
        merged.retain(|block| block.until > from && block.from < to);
        merged
    }

    /// Every interval of the days that can reach `from..to`, oldest first.
    fn intervals(&self, seed: RestSeed, from: i64, to: i64) -> Vec<Rest> {
        let (Some(first), Some(last)) = (self.date(from), self.date(to)) else {
            return Vec::new();
        };
        let mut rests = Vec::new();
        // A night that began two days before can still run into `from`.
        let mut day = first.checked_sub(jiff::Span::new().days(2)).ok();
        for _ in 0..HORIZON_DAYS + 4 {
            let Some(current) = day.filter(|day| *day <= last.tomorrow().unwrap_or(last)) else {
                break;
            };
            rests.extend(self.quiet(current).map(|(from, until)| Rest {
                kind: RestKind::QuietWindow,
                from,
                until,
            }));
            if self.config.rest {
                rests.extend(self.day(seed, current));
            }
            day = current.tomorrow().ok();
        }
        rests.sort_by_key(|rest| (rest.from, rest.until, rest.kind));
        rests
    }

    /// The local date of `at`.
    fn date(&self, at: i64) -> Option<Date> {
        Some(
            self.zone
                .to_datetime(Timestamp::from_millisecond(at).ok()?)
                .date(),
        )
    }

    /// Day `day`'s own sleep and breaks. The draws, in this order: the
    /// night (start, length), lunch (length, start), dinner (whether,
    /// length, start), then the short breaks.
    fn day(&self, seed: RestSeed, day: Date) -> Vec<Rest> {
        let config = &self.config;
        let mut rng = DayRandom::new(seed, day);
        let night = self.night(&mut rng, day);
        let mut rests = Vec::new();
        let awake = if config.sleep {
            if let Some((from, until)) = night {
                rests.push(Rest {
                    kind: RestKind::Sleep,
                    from,
                    until,
                });
            }
            // Awake from the end of the night before to the start of this
            // one, each grown by the quiet windows it touches.
            let quiet: Vec<(i64, i64)> = (-2..=1)
                .filter_map(|offset| day.checked_add(jiff::Span::new().days(offset)).ok())
                .flat_map(|date| self.quiet(date))
                .collect();
            let wake = day
                .yesterday()
                .ok()
                .and_then(|before| self.night(&mut DayRandom::new(seed, before), before))
                .map(|night| grow(night, &quiet).1);
            let bed = night.map(|night| grow(night, &quiet).0);
            wake.zip(bed).filter(|(wake, bed)| wake < bed)
        } else {
            let hours = self.open_hours(day);
            if hours.is_none() {
                return rests;
            }
            hours
        };

        // The period of `LONG_BREAK_PERIOD` awake from the wake (or less, if
        // the day ends first) gets a long break in the lunch window and, on
        // some days, one in the dinner window; a meal window outside the
        // period gives way to its middle or last third. Sleep lasts 6 h at
        // least, so a day is never two periods: what is left past 15 h, as
        // a block's remainder for short breaks, gets none of its own.
        let period = awake.map(|(wake, bed)| (wake, bed.min(wake + LONG_BREAK_PERIOD)));
        let meal = |rng: &mut DayRandom, from: TimeOfDay, to: TimeOfDay, third: i64| {
            let length = rng.central(config.long_break_min_ms, config.long_break_max_ms);
            let window = self.instant(day, from).zip(self.instant(day, to));
            let (earliest, latest) = match (window, period) {
                (Some((from, to)), Some((wake, end))) if from.max(wake) <= to.min(end - length) => {
                    (from.max(wake), to.min(end - length))
                }
                (_, Some((wake, end))) => {
                    let third_of = (end - wake) / 3;
                    (
                        wake + third * third_of,
                        wake + (third + 1) * third_of - length,
                    )
                }
                (Some(window), None) => window,
                (None, None) => (0, -1),
            };
            let pick = rng.uniform(latest - earliest);
            (earliest <= latest).then(|| Rest {
                kind: RestKind::LongBreak,
                from: earliest + pick,
                until: earliest + pick + length,
            })
        };
        rests.extend(meal(&mut rng, config.lunch_from, config.lunch_to, 1));
        let second = rng.between(1, 1_000) <= config.second_long_break_permille;
        let dinner = meal(&mut rng, config.dinner_from, config.dinner_to, 2);
        if second {
            rests.extend(dinner);
        }
        if let Some((wake, bed)) = awake {
            self.short_breaks(&mut rng, wake, bed, &mut rests);
        }
        rests
    }

    /// The night that belongs to `day`: its first two draws.
    fn night(&self, rng: &mut DayRandom, day: Date) -> Option<(i64, i64)> {
        let config = &self.config;
        let spread = config.sleep_start_spread_ms;
        let offset = rng.central(0, spread.saturating_mul(2)) - ms(spread);
        // The spread never takes a night outside 6 to 10 hours.
        let length = rng.central(
            config
                .sleep_ms
                .saturating_sub(config.sleep_spread_ms)
                .max(SLEEP_SHORTEST),
            config
                .sleep_ms
                .saturating_add(config.sleep_spread_ms)
                .min(SLEEP_LONGEST),
        );
        let date = if config.sleep_start.hour < 12 {
            day.tomorrow().ok()?
        } else {
            day
        };
        let from = self.instant(date, config.sleep_start)? + offset;
        Some((from, from.saturating_add(length)))
    }

    /// Short breaks from `wake` to `bed`: in blocks counted from the wake,
    /// one per equal slot of a block, apart by the gap.
    fn short_breaks(&self, rng: &mut DayRandom, wake: i64, bed: i64, rests: &mut Vec<Rest>) {
        let config = &self.config;
        let block = ms(config.short_break_block_ms);
        let per_block = i64::from(config.short_breaks_per_block);
        let mut previous_end = i64::MIN / 2;
        let mut start = wake;
        while start < bed {
            let end = start.saturating_add(block).min(bed);
            let count = per_block * (end - start) / block;
            if count > 0 {
                let slot = (end - start) / count;
                for index in 0..count {
                    let slot_start = start + index * slot;
                    let length = rng.central(config.short_break_min_ms, config.short_break_max_ms);
                    let earliest = slot_start.max(previous_end + ms(config.short_break_gap_ms));
                    let latest = slot_start + slot - length;
                    let pick = rng.uniform(latest - earliest);
                    if earliest <= latest {
                        let from = earliest + pick;
                        previous_end = from + length;
                        rests.push(Rest {
                            kind: RestKind::ShortBreak,
                            from,
                            until: previous_end,
                        });
                    }
                }
            }
            start = end;
        }
    }

    /// Local day `day`'s share of the hours in which nothing is sent.
    fn quiet(&self, day: Date) -> impl Iterator<Item = (i64, i64)> + use<> {
        let windows = if self.config.by_day() {
            self.closed_hours(day).unwrap_or_default()
        } else {
            [self.quiet_window(day), None]
        };
        windows.into_iter().flatten()
    }

    /// What the sending hours leave of `day`, from its midnight to the next:
    /// those of the day before may still run into it. The pieces of two days
    /// touch at midnight, so they merge.
    fn closed_hours(&self, day: Date) -> Option<[Option<(i64, i64)>; 2]> {
        let (start, end) = self.whole_day(day)?;
        let before = day.yesterday().ok().and_then(|day| self.open_hours(day));
        let opened = before.map_or(start, |(_, until)| until.max(start));
        let (from, until) = self.open_hours(day).unwrap_or((end, end));
        Some(
            [(opened, from), (until.max(opened), end)]
                .map(|(from, until)| (from < until).then_some((from, until))),
        )
    }

    /// The sending hours that start on `day`. Past midnight they stop where a
    /// closed day begins.
    fn open_hours(&self, day: Date) -> Option<(i64, i64)> {
        let (start, end) = self.whole_day(day)?;
        let (from, until) = match self.hours_on(day) {
            Hours::Closed => return None,
            Hours::AllDay => (start, end),
            Hours::Between { from, to } => {
                let next = day.tomorrow().ok()?;
                let until = if from < to {
                    self.instant(day, to)?
                } else if self.hours_on(next) == Hours::Closed {
                    end
                } else {
                    self.instant(next, to)?
                };
                (self.instant(day, from)?, until)
            }
        };
        (from < until).then_some((from, until))
    }

    fn hours_on(&self, day: Date) -> Hours {
        self.config.hours(match day.weekday() {
            Weekday::Saturday => Days::Saturday,
            Weekday::Sunday => Days::Sunday,
            _ => Days::Weekdays,
        })
    }

    /// From the midnight `day` starts at to the next one.
    fn whole_day(&self, day: Date) -> Option<(i64, i64)> {
        let midnight = TimeOfDay { hour: 0, minute: 0 };
        self.instant(day, midnight)
            .zip(self.instant(day.tomorrow().ok()?, midnight))
    }

    /// The quiet window that starts on `day`, as instants. A local time that
    /// does not exist or repeats at a daylight saving change resolves as
    /// RFC 5545's "compatible": the later instant of a gap, the earlier of a
    /// fold.
    fn quiet_window(&self, day: Date) -> Option<(i64, i64)> {
        let (start, end) = (self.config.quiet_start, self.config.quiet_end);
        if start == end {
            return None;
        }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, TimeZone};

    #[test]
    fn a_day_draws_its_own_stream() {
        let seed = RestSeed::from_bits(7);
        let monday = jiff::civil::date(2026, 1, 5);
        let mut a = DayRandom::new(seed, monday);
        let mut b = DayRandom::new(seed, monday);
        let mut c = DayRandom::new(seed, monday.tomorrow().unwrap());
        let (a, b, c) = (a.next(), b.next(), c.next());
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn grow_follows_a_chain_of_touching_intervals() {
        let others = [(10, 20), (20, 30), (40, 50)];
        assert_eq!(grow((15, 16), &others), (10, 30));
        assert_eq!(grow((31, 35), &others), (31, 35));
    }

    #[test]
    fn central_draws_stay_in_range() {
        let mut rng = DayRandom::new(RestSeed::from_bits(1), jiff::civil::date(2026, 1, 1));
        for _ in 0..10_000 {
            let value = rng.central(120_000, 420_000);
            assert!((120_000..=420_000).contains(&value));
        }
        let pacer = Pacer::new(Config::default(), TimeZone::UTC).unwrap();
        assert!(
            !pacer
                .day(RestSeed::from_bits(1), jiff::civil::date(2026, 1, 1))
                .is_empty()
        );
    }
}
