//! An allowance that fills up again at a steady pace.

use std::time::{Duration, Instant};

pub(super) struct Bucket {
    level: f64,
    most: f64,
    per_second: f64,
    at: Instant,
}

impl Bucket {
    /// Full at `now`.
    pub(super) fn new(most: f64, per_second: f64, now: Instant) -> Self {
        Self {
            level: most,
            most,
            per_second,
            at: now,
        }
    }

    /// What is left; negative when more was taken than there was.
    pub(super) fn level(&mut self, now: Instant) -> f64 {
        let since = now.saturating_duration_since(self.at).as_secs_f64();
        self.level = (self.level + since * self.per_second).min(self.most);
        self.at = now;
        self.level
    }

    pub(super) fn take(&mut self, amount: f64, now: Instant) {
        self.level(now);
        self.level -= amount;
    }

    /// How long until `level` is there again.
    pub(super) fn until(&mut self, level: f64, now: Instant) -> Duration {
        let missing = level.min(self.most) - self.level(now);
        Duration::try_from_secs_f64(missing / self.per_second).unwrap_or_default()
    }
}
