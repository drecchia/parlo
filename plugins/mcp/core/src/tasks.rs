//! Runs the plugin's work: each delivery, and each request in one, is a task
//! that stops at a host call until its answer comes. It needs no reactor, so a
//! test can stop everything between two calls.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use crate::rpc::Id;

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

/// Says to whoever holds a clone that the work is no longer wanted.
#[derive(Clone, Default)]
pub(crate) struct Cancel(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    asked: bool,
    waiting: Vec<Waker>,
}

impl Cancel {
    pub fn ask(&self) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.asked = true;
        for waker in state.waiting.drain(..) {
            waker.wake();
        }
    }

    pub fn asked(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).asked
    }

    /// The result of `work`, or none once it was asked for; what is left of
    /// `work` is then dropped.
    pub async fn unless<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut work = std::pin::pin!(work);
        std::future::poll_fn(|context| {
            if let Poll::Ready(done) = work.as_mut().poll(context) {
                return Poll::Ready(Some(done));
            }
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if state.asked {
                return Poll::Ready(None);
            }
            state.waiting.push(context.waker().clone());
            Poll::Pending
        })
        .await
    }
}

/// The requests of one client that are not answered yet. Two may have the same
/// id, from a client that uses one again too soon: each has an answer.
#[derive(Default)]
pub(crate) struct Underway(Vec<(Id, Cancel)>);

impl Underway {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn begins(&mut self, id: Id, cancel: Cancel) {
        self.0.push((id, cancel));
    }

    pub fn ended(&mut self, cancel: &Cancel) {
        self.0
            .retain(|(_, known)| !Arc::ptr_eq(&known.0, &cancel.0));
    }

    pub fn cancel(&self, id: &Id) {
        for (_, cancel) in self.0.iter().filter(|(known, _)| known == id) {
            cancel.ask();
        }
    }

    pub fn cancel_all(&self) {
        for (_, cancel) in &self.0 {
            cancel.ask();
        }
    }
}
