//! Lets a few tasks at a time do something, and the others wait.

use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::task::{Poll, Waker};

pub(crate) struct Turns {
    free: Cell<usize>,
    waiting: RefCell<Vec<Waker>>,
}

pub(crate) struct Turn<'a>(&'a Turns);

impl Turns {
    pub fn new(at_once: usize) -> Self {
        Self {
            free: Cell::new(at_once),
            waiting: RefCell::default(),
        }
    }

    pub async fn turn(&self) -> Turn<'_> {
        poll_fn(|context| match self.free.get().checked_sub(1) {
            Some(left) => {
                self.free.set(left);
                Poll::Ready(())
            }
            None => {
                self.waiting.borrow_mut().push(context.waker().clone());
                Poll::Pending
            }
        })
        .await;
        Turn(self)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.free.update(|free| free + 1);
        // All of them: one alone may have given up meanwhile.
        for waiting in self.0.waiting.take() {
            waiting.wake();
        }
    }
}
