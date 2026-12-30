//! One memory budget per instance: linear memories, tables, and what the
//! host holds in RAM for it. Wasmtime's `StoreLimits` caps each memory, not
//! their sum, and does not see the host's side.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wasmtime::{ResourceLimiter, Result};

use super::weight::INSTANCES;

/// The guest asked for memory over the budget. Ends the instance.
#[derive(Clone, Copy, Debug)]
pub(super) struct OutOfBudget {
    pub(super) limit: usize,
}

impl std::fmt::Display for OutOfBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "more than {} MiB of memory", self.limit >> 20)
    }
}

impl std::error::Error for OutOfBudget {}

/// The host has no room left for a buffer. An answer, not a trap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TooLarge;

#[derive(Clone)]
pub(super) struct Budget(Arc<Inner>);

struct Inner {
    limit: usize,
    used: AtomicUsize,
    peak: AtomicUsize,
}

impl Budget {
    pub(super) fn new(limit: usize) -> Self {
        Self(Arc::new(Inner {
            limit,
            used: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }))
    }

    #[cfg(test)]
    pub(super) fn used(&self) -> usize {
        self.0.used.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn peak(&self) -> usize {
        self.0.peak.load(Ordering::Relaxed)
    }

    /// Room for a buffer that stays with the host.
    pub(super) fn hold(&self, bytes: usize) -> Result<Held, TooLarge> {
        if self.take(bytes) {
            Ok(Held {
                budget: self.clone(),
                bytes,
            })
        } else {
            Err(TooLarge)
        }
    }

    /// Room for a buffer on its way to the guest. It counts twice, since the
    /// guest's copy exists before the host's is gone; without that a read
    /// the host let in could still end the instance as it arrives.
    pub(super) fn hand_over(&self, bytes: usize) -> Result<Held, TooLarge> {
        self.hold(bytes.checked_mul(2).ok_or(TooLarge)?)
    }

    fn take(&self, bytes: usize) -> bool {
        let taken = self
            .0
            .used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|used| *used <= self.0.limit)
            });
        if let Ok(before) = taken {
            self.0.peak.fetch_max(before + bytes, Ordering::Relaxed);
        }
        taken.is_ok()
    }

    fn give_back(&self, bytes: usize) {
        self.0.used.fetch_sub(bytes, Ordering::Relaxed);
    }
}

/// Bytes the host holds; dropping it gives them back.
pub(super) struct Held {
    budget: Budget,
    bytes: usize,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.budget.give_back(self.bytes);
    }
}

/// The guest's side of a [`Budget`], for [`wasmtime::Store::limiter`].
/// A component cannot escape it with a shared memory, which Wasmtime would
/// not report: Wasmtime is built without its `threads`.
pub(super) struct Limiter {
    budget: Budget,
    /// Of the growth Wasmtime has been allowed and may still fail at.
    pending: usize,
}

impl Limiter {
    pub(super) fn new(budget: Budget) -> Self {
        Self { budget, pending: 0 }
    }

    fn grow(&mut self, bytes: usize) -> Result<bool> {
        if !self.budget.take(bytes) {
            return Err(OutOfBudget {
                limit: self.budget.0.limit,
            }
            .into());
        }
        self.pending = bytes;
        Ok(true)
    }

    fn failed(&mut self) {
        self.budget.give_back(std::mem::take(&mut self.pending));
    }
}

impl ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool> {
        self.pending = 0;
        if maximum.is_some_and(|maximum| desired > maximum) {
            return Ok(false);
        }
        self.grow(desired.saturating_sub(current))
    }

    fn memory_grow_failed(&mut self, _: wasmtime::Error) -> Result<()> {
        self.failed();
        Ok(())
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool> {
        self.pending = 0;
        if maximum.is_some_and(|maximum| desired > maximum) {
            return Ok(false);
        }
        self.grow(
            desired
                .saturating_sub(current)
                .saturating_mul(size_of::<usize>()),
        )
    }

    fn table_grow_failed(&mut self, _: wasmtime::Error) -> Result<()> {
        self.failed();
        Ok(())
    }

    // What each costs beside its bytes is not reported above, and Wasmtime's
    // own limit is 10,000 of each.

    fn instances(&self) -> usize {
        INSTANCES
    }

    fn tables(&self) -> usize {
        INSTANCES
    }

    fn memories(&self) -> usize {
        INSTANCES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_growth_that_failed_is_not_charged() -> Result<()> {
        let budget = Budget::new(100);
        let mut limiter = Limiter::new(budget.clone());
        assert!(limiter.memory_growing(0, 60, None)?);
        assert!(limiter.memory_growing(60, 90, None)?);
        limiter.memory_grow_failed(wasmtime::format_err!("no memory"))?;
        assert_eq!(budget.used(), 60);
        // Over the memory's own maximum: refused, not charged, no trap.
        assert!(!limiter.memory_growing(60, 90, Some(80))?);
        assert_eq!(budget.used(), 60);
        Ok(())
    }

    #[test]
    fn both_sides_share_one_budget() -> Result<()> {
        let budget = Budget::new(100);
        let mut limiter = Limiter::new(budget.clone());
        assert!(limiter.memory_growing(0, 60, None)?);
        assert!(budget.hand_over(21).is_err());
        let held = budget.hand_over(20);
        assert!(held.is_ok());
        let error = limiter
            .memory_growing(60, 61, None)
            .expect_err("over the limit");
        assert!(error.is::<OutOfBudget>());
        drop(held);
        assert!(limiter.memory_growing(60, 100, None)?);
        assert_eq!(budget.peak(), 100);
        Ok(())
    }
}
