//! Runs the plugin's work: each delivery, and what goes on after it, is a
//! task that stops at a host call until its answer comes. It needs no reactor,
//! so a test can stop everything between two calls.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Wake, Waker};

use futures_channel::oneshot;

/// The delivery a task works for.
pub(crate) type Owner = Rc<str>;
type Task = Pin<Box<dyn Future<Output = ()>>>;
type Queue = Arc<Mutex<VecDeque<u64>>>;

#[derive(Default)]
pub(crate) struct Tasks {
    waiting: RefCell<HashMap<u64, (Owner, Task)>>,
    ready: Queue,
    last: Cell<u64>,
    /// Whose task runs now.
    running: RefCell<Option<Owner>>,
    /// How many tasks each delivery has.
    alive: RefCell<HashMap<Owner, usize>>,
    over: RefCell<Vec<Owner>>,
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
    pub fn spawn(&self, owner: Owner, task: impl Future<Output = ()> + 'static) {
        self.last.set(self.last.get() + 1);
        let id = self.last.get();
        *self.alive.borrow_mut().entry(owner.clone()).or_default() += 1;
        self.waiting
            .borrow_mut()
            .insert(id, (owner, Box::pin(task)));
        self.waker(id).wake();
    }

    /// Whose task runs now.
    pub fn owner(&self) -> Owner {
        let running = self.running.borrow();
        running.clone().expect("only a task asks")
    }

    /// Goes on with every task that can.
    pub fn run(&self) {
        while let Some(id) = self.next() {
            let Some((owner, mut task)) = self.waiting.borrow_mut().remove(&id) else {
                continue;
            };
            self.running.replace(Some(owner.clone()));
            let waker = self.waker(id);
            let polled = task.as_mut().poll(&mut Context::from_waker(&waker));
            if polled.is_pending() {
                self.waiting.borrow_mut().insert(id, (owner, task));
            } else {
                // What it held is given up while it still counts as running.
                drop(task);
                self.ended(owner);
            }
            self.running.replace(None);
        }
    }

    /// The deliveries whose last task ended since this was asked.
    pub fn over(&self) -> Vec<Owner> {
        self.over.take()
    }

    fn ended(&self, owner: Owner) {
        let mut alive = self.alive.borrow_mut();
        if let Some(count) = alive.get_mut(&owner) {
            *count -= 1;
            if *count == 0 {
                alive.remove(&owner);
                self.over.borrow_mut().push(owner);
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

/// Lets a number of tasks at a time through, in the order they came.
pub(crate) struct Turns {
    free: Cell<usize>,
    waiting: RefCell<VecDeque<oneshot::Sender<()>>>,
}

impl Default for Turns {
    fn default() -> Self {
        Self::of(1)
    }
}

pub(crate) struct Turn<'a>(&'a Turns);

impl Turns {
    pub fn of(places: usize) -> Self {
        Self {
            free: Cell::new(places),
            waiting: RefCell::default(),
        }
    }

    pub async fn turn(&self) -> Turn<'_> {
        if self.free.get() == 0 {
            let (sender, turn) = oneshot::channel();
            self.waiting.borrow_mut().push_back(sender);
            // Whoever had the turn hands it on, so it stays taken.
            let _ = turn.await;
        } else {
            self.free.set(self.free.get() - 1);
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
            None => self.0.free.set(self.0.free.get() + 1),
        }
    }
}
