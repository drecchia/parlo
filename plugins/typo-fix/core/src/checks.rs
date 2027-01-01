//! The texts being looked at, in the order they were sent. They are looked at
//! at the same time, and decided one after the other in each chat: whether an
//! older one has to wait for the user decides what becomes of the next.

use std::cell::RefCell;
use std::future::poll_fn;
use std::task::{Poll, Waker};

use parlo_plugin_types::TicketRef;

#[derive(Default)]
pub struct Checks {
    open: RefCell<Vec<TicketRef>>,
    waiting: RefCell<Vec<Waker>>,
}

impl Checks {
    /// Until what this answers is dropped, `ticket` is being looked at.
    pub fn enter<'a>(&'a self, ticket: &'a TicketRef) -> Check<'a> {
        self.open.borrow_mut().push(ticket.clone());
        Check { all: self, ticket }
    }

    pub fn has(&self, ticket: &TicketRef) -> bool {
        self.open.borrow().contains(ticket)
    }

    fn has_older(&self, than: &TicketRef) -> bool {
        let open = self.open.borrow();
        open.iter()
            .take_while(|open| *open != than)
            .any(|open| open.account == than.account && open.chat == than.chat)
    }
}

pub struct Check<'a> {
    all: &'a Checks,
    ticket: &'a TicketRef,
}

impl Check<'_> {
    /// Waits for the older ones of its chat. Each ends within the time limit
    /// of its own hook, which began before this one's.
    pub async fn turn(&self) {
        poll_fn(|context| {
            if self.all.has_older(self.ticket) {
                let waker = context.waker().clone();
                self.all.waiting.borrow_mut().push(waker);
                return Poll::Pending;
            }
            Poll::Ready(())
        })
        .await;
    }
}

/// Also when its delivery is given up.
impl Drop for Check<'_> {
    fn drop(&mut self) {
        let mut open = self.all.open.borrow_mut();
        if let Some(at) = open.iter().position(|open| open == self.ticket) {
            open.remove(at);
        }
        drop(open);
        for waker in self.all.waiting.take() {
            waker.wake();
        }
    }
}
