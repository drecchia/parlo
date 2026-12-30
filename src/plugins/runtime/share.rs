//! A plugin's share of the processor. The turn limit ends a guest that never
//! gives way; this slows one that gives way and never rests.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::Limits;
use super::bucket::Bucket;

/// Of one plugin, across the ends of its instances. In seconds of time spent
/// in its event loop, which is at least the processor time it used.
pub(super) struct Share {
    left: Mutex<Bucket>,
    /// What it gets at a time once it has used up its allowance.
    slice: f64,
    #[cfg(test)]
    pub(super) used: Mutex<Duration>,
}

impl Share {
    pub(super) fn new(limits: &Limits, now: Instant) -> Self {
        let burst = limits.busy.as_secs_f64();
        Self {
            left: Mutex::new(Bucket::new(burst, limits.share, now)),
            slice: limits.tick.as_secs_f64().min(burst),
            #[cfg(test)]
            used: Mutex::default(),
        }
    }

    /// How long the plugin has to rest before it runs again.
    pub(super) fn rest(&self, now: Instant) -> Option<Duration> {
        let mut left = self.left.lock().unwrap_or_else(PoisonError::into_inner);
        (left.level(now) < 0.0).then(|| left.until(self.slice, now))
    }

    pub(super) fn ran(&self, time: Duration, now: Instant) {
        let mut left = self.left.lock().unwrap_or_else(PoisonError::into_inner);
        left.take(time.as_secs_f64(), now);
        #[cfg(test)]
        {
            *self.used.lock().unwrap() += time;
        }
    }
}
