//! Pacing for a queue of outgoing messages.
//!
//! Each message gets a *preparation time* modelled from its content (reading
//! new context, thinking, organising a long answer, typing, rereading, and a
//! fixed cost for a picked media file), then waits for hard limits that
//! always win: a minimum interval per account and per chat, an extra wait for
//! a chat with no history, rolling quotas per minute, hour and day, and a
//! retry backoff. Over all of it lies the account's *rest*: a quiet window
//! in local time (Saturday and Sunday may have hours of their own, and a day
//! may be closed), and each day's sleep and breaks drawn from a seed stored
//! once per account. Nothing prepares and nothing is sent while the account
//! rests; a preparation it interrupts resumes its remaining work afterwards.
//! The result is neither a burst nor a fixed cadence.
//!
//! The crate is pure: no IO, no clock, no randomness of its own. The host
//! passes the time (milliseconds since the Unix epoch, UTC), a [`Random`]
//! source, and what it stored, and stores what it gets back. That keeps every
//! decision reproducible in tests and lets the host make the "reserve, then
//! send" step atomic in its own storage.
//!
//! It models durations; it does not prove human behaviour, avoid detection,
//! or make anything compliant with a platform's terms.
//!
//! # Host loop
//!
//! One FIFO queue per account; only its head prepares and sends.
//!
//! 0. Once per account, draw its [`Profile`] and its [`RestSeed`], and store
//!    both.
//! 1. When a message becomes the head, call [`Pacer::start_at`] and
//!    [`Pacer::plan`] once, and store the [`Plan`]. Never plan again for that
//!    message, not after a retry or a restart.
//! 2. On every wake, call [`Pacer::schedule`] with the stored plan, the
//!    account's recent sends, the message's retry time, the time and the
//!    seed. When the [`Schedule`] is due, record the send (the reservation) in the same
//!    transaction that marks the message as sending, then send it.
//!    Otherwise wake again at [`Schedule::at`].
//! 3. After a temporary failure, [`Pacer::retry_at`] gives the next retry
//!    time, or `None` once the attempts are spent. A reservation is never
//!    given back.
//! 4. Before the configuration changes under a head that is preparing,
//!    store [`Pacer::checkpoint`]'s plan, made with the old [`Pacer`].
//!
//! [`Clock`] keeps time from running backwards across clock changes and
//! restarts.
//!
//! ```
//! use send_pacing::{Config, Context, Draft, Outgoing, Pacer, Profile, Random, RestSeed, Sends, TimeZone};
//!
//! struct Lowest;
//! impl Random for Lowest {
//!     fn between(&mut self, min: u32, _max: u32) -> u32 {
//!         min
//!     }
//! }
//!
//! let pacer = Pacer::new(Config::default(), TimeZone::UTC).unwrap();
//! let profile = Profile::draw(pacer.config(), &mut Lowest);
//! let seed = RestSeed::draw(&mut Lowest);
//! let now = 1_767_261_600_000; // 2026-01-01T10:00:00Z, outside the quiet window
//! assert_eq!(pacer.rest_at(now, seed), None);
//! let start = pacer.start_at(now, seed);
//! let context = Context::new();
//! let draft = Draft { message: Outgoing::Text("ok"), context: &context, new_chat: false };
//! let plan = pacer.plan(start, &draft, profile, &mut Lowest);
//! assert_eq!(plan.ready_at - plan.started_at, 2_984);
//!
//! let schedule = pacer.schedule(&plan, &Sends::default(), None, now, seed);
//! assert_eq!(schedule.at, now + 2_984);
//! assert!(!schedule.is_due(now));
//! ```

mod clock;
mod config;
mod plan;
mod rest;
mod schedule;
mod text;

pub use clock::Clock;
pub use config::{Config, Days, Hours, InvalidConfig, TimeOfDay};
/// The time zone the quiet window is read in. Re-exported so a host names
/// the same `jiff` this crate was built with.
pub use jiff::tz::TimeZone;
pub use plan::{Components, Draft, Outgoing, Plan, Profile};
pub use rest::{HORIZON_DAYS, Rest, RestKind, RestSeed};
pub use schedule::{Blocker, Schedule, Sends};
pub use text::Context;

/// The randomness the model draws from. The host supplies it, so tests can
/// fix every draw.
pub trait Random {
    /// A uniformly drawn integer in `min..=max`. Called only with
    /// `min <= max`.
    fn between(&mut self, min: u32, max: u32) -> u32;
}

/// A validated [`Config`] and the time zone of its quiet window and rest.
/// Cheap to build; build a new one when the configuration changes.
#[derive(Clone, Debug)]
pub struct Pacer {
    config: Config,
    zone: TimeZone,
}

impl Pacer {
    /// Refuses the whole configuration when any field is out of range, and
    /// names the first such field.
    pub fn new(config: Config, zone: TimeZone) -> Result<Self, InvalidConfig> {
        config.validate()?;
        Ok(Self { config, zone })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    /// The times, in milliseconds, of the received context a preparation
    /// starting at `start` reads: from `context_max_age_s` before it up to it.
    /// The host counts each received message once, ever, across all the
    /// account's messages to that chat.
    pub fn context_window(&self, start: i64) -> std::ops::RangeInclusive<i64> {
        let age =
            i64::try_from(self.config.context_max_age_s.saturating_mul(1000)).unwrap_or(i64::MAX);
        start.saturating_sub(age)..=start
    }

    /// When the next try may start after try number `attempts` failed at
    /// `failed_at` for a reason worth retrying: the first backoff, doubled for
    /// each earlier try, up to the longest. `None` once `max_attempts` tries
    /// were made.
    pub fn retry_at(&self, attempts: u32, failed_at: i64) -> Option<i64> {
        if attempts >= self.config.max_attempts {
            return None;
        }
        let doublings = attempts.saturating_sub(1).min(62);
        let wait = self
            .config
            .backoff_first_ms
            .saturating_mul(1u64 << doublings)
            .min(self.config.backoff_max_ms);
        Some(failed_at.saturating_add(ms(wait)))
    }
}

/// A duration in milliseconds as a time offset, saturating.
fn ms(duration: u64) -> i64 {
    i64::try_from(duration).unwrap_or(i64::MAX)
}
