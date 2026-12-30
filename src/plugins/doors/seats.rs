//! The places of a listener's connections. Whoever reaches the port can open
//! them, so one that says nothing is not worth a place when somebody comes who
//! may have the token.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Notify;

/// Connections of a listener at once.
const SEATS: usize = 128;
/// Of those, the ones that only programs of this computer take.
const NEAR: usize = 32;

/// That a request of a connection was let in.
#[derive(Clone, Default)]
pub(super) struct LetIn(Arc<AtomicBool>);

impl LetIn {
    pub(super) fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
pub(super) struct Seats {
    /// The oldest first.
    taken: Mutex<Vec<Taken>>,
    /// Somebody left.
    left: Notify,
}

struct Taken {
    /// It comes from this computer.
    near: bool,
    let_in: LetIn,
    end: Arc<Notify>,
}

/// The place of a connection, until it is dropped.
pub(super) struct Seat {
    seats: Arc<Seats>,
    pub(super) let_in: LetIn,
    /// Its place is for another.
    pub(super) end: Arc<Notify>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut taken = self.seats.taken();
        taken.retain(|taken| !Arc::ptr_eq(&taken.end, &self.end));
        drop(taken);
        self.seats.left.notify_one();
    }
}

impl Seats {
    /// A place for the connection that was just accepted. When there is none,
    /// the oldest that was not let in yet gives up its own. None when all were
    /// let in and the rest is for this computer, whose own programs wait.
    pub(super) async fn seat(self: &Arc<Self>, near: bool) -> Option<Seat> {
        // What came before may have said by now who it is.
        tokio::task::yield_now().await;
        loop {
            if let Some(seat) = self.take(near) {
                return Some(seat);
            }
            if !near {
                return None;
            }
            self.left.notified().await;
        }
    }

    fn take(self: &Arc<Self>, near: bool) -> Option<Seat> {
        let mut taken = self.taken();
        let far = taken.iter().filter(|taken| !taken.near).count();
        if taken.len() >= SEATS || !near && far >= SEATS - NEAR {
            let silent = |near: bool| {
                taken
                    .iter()
                    .position(|taken| taken.near == near && !taken.let_in.is_set())
            };
            let oldest = silent(false).or_else(|| silent(true).filter(|_| near))?;
            taken.remove(oldest).end.notify_one();
        }
        let seat = Seat {
            seats: Arc::clone(self),
            let_in: LetIn::default(),
            end: Arc::default(),
        };
        taken.push(Taken {
            near,
            let_in: seat.let_in.clone(),
            end: Arc::clone(&seat.end),
        });
        Some(seat)
    }

    fn taken(&self) -> std::sync::MutexGuard<'_, Vec<Taken>> {
        self.taken.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(seats: &Arc<Seats>, near: bool) -> Vec<Seat> {
        (0..SEATS * 2).map_while(|_| seats.take(near)).collect()
    }

    fn is_over(seat: &Seat) -> bool {
        !seat
            .seats
            .taken()
            .iter()
            .any(|taken| Arc::ptr_eq(&taken.end, &seat.end))
    }

    #[test]
    fn the_oldest_that_was_not_let_in_makes_room() {
        let seats = Arc::<Seats>::default();
        let first = seats.take(true).unwrap();
        first.let_in.set();
        let silent = all(&seats, true);
        assert!(!is_over(&first), "it was let in");
        assert_eq!(silent.len(), SEATS * 2, "each next one finds a place");
        let left = silent.iter().filter(|seat| !is_over(seat)).count();
        assert_eq!(left, SEATS - 1);
        assert!(is_over(&silent[0]) && !is_over(&silent[SEATS * 2 - 1]));
    }

    #[test]
    fn other_computers_leave_places_for_this_one() {
        let seats = Arc::<Seats>::default();
        let far: Vec<_> = std::iter::from_fn(|| {
            let seat = seats.take(false)?;
            seat.let_in.set();
            Some(seat)
        })
        .collect();
        assert_eq!(far.len(), SEATS - NEAR);
        let near = all(&seats, true);
        assert!(far.iter().all(|seat| !is_over(seat)));
        assert_eq!(near.iter().filter(|seat| !is_over(seat)).count(), NEAR);

        // And none of theirs goes for one from elsewhere.
        assert!(seats.take(false).is_none());
        drop(far);
        assert!(seats.take(false).is_some());
    }

    #[tokio::test]
    async fn a_program_of_this_computer_waits_when_all_were_let_in() {
        let seats = Arc::<Seats>::default();
        let mut all = Vec::new();
        while let Some(seat) = seats.take(true) {
            seat.let_in.set();
            all.push(seat);
        }
        assert_eq!(all.len(), SEATS);
        let next = tokio::spawn({
            let seats = Arc::clone(&seats);
            async move { seats.seat(true).await.is_some() }
        });
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert!(!next.is_finished());
        all.pop();
        assert!(next.await.unwrap());
    }
}
