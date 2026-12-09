//! Time that never runs backwards for the scheduler.

/// The scheduler's clock: the wall clock, held at the latest time it has
/// shown (the high-water mark), so a clock set back can neither shorten a
/// limit nor bring a send forward. The host stores [`Clock::high_water`]
/// with every state change and resumes from it after a restart.
///
/// A jump forward counts as time that passed, as a suspend or a closed app
/// does: it frees at most the head of the queue, never a burst, since every
/// later message still prepares and waits its intervals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    high_water: i64,
}

impl Clock {
    /// Resumes from a stored high-water mark (0 for a new one).
    pub fn new(high_water: i64) -> Self {
        Self { high_water }
    }

    /// The scheduler's time for the wall clock `wall`, or `None` while the
    /// wall clock is behind the mark: nothing should be scheduled until it
    /// catches up, at [`Clock::high_water`].
    pub fn now(&mut self, wall: i64) -> Option<i64> {
        if wall < self.high_water {
            return None;
        }
        self.high_water = wall;
        Some(wall)
    }

    /// The latest time shown, never earlier than any time returned.
    pub fn high_water(&self) -> i64 {
        self.high_water
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_while_the_wall_clock_is_behind() {
        let mut clock = Clock::new(10_000);
        assert_eq!(clock.now(9_999), None);
        assert_eq!(clock.high_water(), 10_000);
        assert_eq!(clock.now(10_000), Some(10_000));
        assert_eq!(clock.now(50_000), Some(50_000));
        assert_eq!(clock.now(40_000), None, "set back after a jump forward");
        assert_eq!(clock.high_water(), 50_000);
    }
}
