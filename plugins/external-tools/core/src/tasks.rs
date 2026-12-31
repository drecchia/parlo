//! Runs the plugin's work: each delivery, and what goes on after it, is a
//! task that stops at a host call until its answer comes. It needs no reactor,
//! so a test can stop everything between two calls.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Wake, Waker};

use futures_channel::oneshot;

type Task = Pin<Box<dyn Future<Output = ()>>>;
type Queue = Arc<Mutex<VecDeque<u64>>>;

#[derive(Default)]
pub(crate) struct Tasks {
    waiting: RefCell<HashMap<u64, Task>>,
    ready: Queue,
    last: Cell<u64>,
}

struct Woken {
    task: u64,
    ready: Queue,
}

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(self.task);
    }
}

impl Tasks {
    /// The task starts at the next [`Tasks::run`], or in the one under way.
    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.last.set(self.last.get() + 1);
        let id = self.last.get();
        self.waiting.borrow_mut().insert(id, Box::pin(task));
        self.waker(id).wake();
    }

    /// Goes on with every task that can.
    pub fn run(&self) {
        while let Some(id) = self.next() {
            let task = self.waiting.borrow_mut().remove(&id);
            if let Some(mut task) = task
                && task
                    .as_mut()
                    .poll(&mut Context::from_waker(&self.waker(id)))
                    .is_pending()
            {
                self.waiting.borrow_mut().insert(id, task);
            }
        }
    }

    fn next(&self) -> Option<u64> {
        self.ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    fn waker(&self, task: u64) -> Waker {
        let ready = Arc::clone(&self.ready);
        Waker::from(Arc::new(Woken { task, ready }))
    }
}

/// Lets one task at a time through, in the order they came.
#[derive(Default)]
pub(crate) struct Turns {
    taken: Cell<bool>,
    waiting: RefCell<VecDeque<oneshot::Sender<()>>>,
}

pub(crate) struct Turn<'a>(&'a Turns);

impl Turns {
    pub async fn turn(&self) -> Turn<'_> {
        if self.taken.replace(true) {
            let (sender, turn) = oneshot::channel();
            self.waiting.borrow_mut().push_back(sender);
            // Whoever had the turn hands it on, so it stays taken.
            let _ = turn.await;
        }
        Turn(self)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let next = self.0.waiting.borrow_mut().pop_front();
        match next {
            Some(next) => {
                let _ = next.send(());
            }
            None => self.0.taken.set(false),
        }
    }
}
