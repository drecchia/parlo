//! The task of one enabled plugin: carries out what [`Lanes`] decides, and
//! waits in between.

use std::future::{pending, poll_fn};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until, timeout};

use super::lanes::{Id, Lanes, Say, Step};
use super::ports::{Answer, BoxFuture, End, Instance, Outside, Why};

/// A plugin's lanes, shared by its task and those who fill them.
pub(super) struct Cell {
    plugin: String,
    lanes: Mutex<Lanes>,
    changed: Notify,
    outside: Arc<dyn Outside>,
}

impl Cell {
    pub(super) fn new(plugin: &str, lanes: Lanes, outside: Arc<dyn Outside>) -> Self {
        Self {
            plugin: plugin.to_owned(),
            lanes: Mutex::new(lanes),
            changed: Notify::new(),
            outside,
        }
    }

    pub(super) fn plugin(&self) -> &str {
        &self.plugin
    }

    pub(super) fn read<R>(&self, read: impl FnOnce(&Lanes) -> R) -> R {
        read(&self.lock())
    }

    /// Changes the lanes from outside the task.
    pub(super) fn tell<R>(&self, change: impl FnOnce(&mut Lanes) -> R) -> R {
        let result = self.with(change);
        self.changed.notify_one();
        result
    }

    pub(super) fn close(&self, grace: Duration) {
        self.tell(|lanes| lanes.close(Instant::now() + grace));
    }

    fn with<R>(&self, change: impl FnOnce(&mut Lanes) -> R) -> R {
        let (result, says) = {
            let mut lanes = self.lock();
            let result = change(&mut lanes);
            (result, lanes.take_says())
        };
        for say in says {
            match say {
                Say::Toast(toast) => self.outside.toast(&self.plugin, toast),
                Say::Line(line) => self.outside.log(&self.plugin, &line),
                Say::ReadyOwed(reason) => self.outside.ready_owed(&self.plugin, reason),
                Say::Wake => self.outside.wake(),
            }
        }
        result
    }

    fn lock(&self) -> MutexGuard<'_, Lanes> {
        self.lanes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type Answers = Vec<(Id, BoxFuture<Answer>)>;

/// Runs until the plugin is closed and its instance gone.
pub(super) async fn run(cell: &Cell) {
    let (idle_limit, start_limit) = cell.read(|lanes| (lanes.idle_limit(), lanes.start_limit()));
    let mut answers = Answers::new();
    let mut starting: Option<BoxFuture<Result<Arc<dyn Instance>, Why>>> = None;
    let mut ended: Option<BoxFuture<End>> = None;
    let mut idle: Option<BoxFuture<()>> = None;
    loop {
        let rest = loop {
            match cell.with(|lanes| lanes.step(Instant::now())) {
                Step::Start(component) => {
                    let start = timeout(start_limit, component.start());
                    starting = Some(Box::pin(async move {
                        start.await.unwrap_or(Err(Why::NoAnswer))
                    }));
                }
                Step::Ask(id, allowed) => {
                    let allowed = allowed();
                    if let Some(answer) =
                        cell.with(|lanes| lanes.asked(id, allowed, Instant::now()))
                    {
                        answers.push((id, answer));
                    }
                }
                Step::Await(id, answer) => answers.push((id, answer)),
                Step::Rest(rest) => break rest,
                Step::Done => return,
            }
        };
        if !rest.starting {
            starting = None;
        }
        match rest.idle {
            Some(instance) if idle.is_none() => {
                idle = Some(instance.idle(idle_limit));
            }
            Some(_) => {}
            None => idle = None,
        }
        tokio::select! {
            biased;
            (id, answer) = next(&mut answers) => {
                cell.with(|lanes| lanes.answered(id, answer, Instant::now()));
            }
            end = wait(&mut ended) => {
                ended = None;
                // One answered just before the end must not be tried again.
                while !answers.is_empty() {
                    let (id, answer) = next(&mut answers).await;
                    cell.with(|lanes| lanes.answered(id, answer, Instant::now()));
                }
                cell.with(|lanes| lanes.ended(end, Instant::now()));
            }
            started = wait(&mut starting) => {
                starting = None;
                match started {
                    Ok(instance) => {
                        ended = Some(instance.ended());
                        cell.with(|lanes| lanes.started(instance));
                    }
                    Err(why) => cell.with(|lanes| lanes.start_failed(why, Instant::now())),
                }
            }
            () = cell.changed.notified() => {}
            () = at(rest.until) => {}
            () = wait(&mut idle) => {
                idle = None;
                cell.with(Lanes::stop_if_idle);
            }
        }
    }
}

/// The next answer, in any order; never, when none is awaited.
async fn next(answers: &mut Answers) -> (Id, Answer) {
    poll_fn(|context| {
        for index in 0..answers.len() {
            if let Poll::Ready(answer) = answers[index].1.as_mut().poll(context) {
                return Poll::Ready((answers.swap_remove(index).0, answer));
            }
        }
        Poll::Pending
    })
    .await
}

async fn wait<T>(future: &mut Option<BoxFuture<T>>) -> T {
    match future {
        Some(future) => future.await,
        None => pending().await,
    }
}

async fn at(until: Option<Instant>) {
    match until {
        Some(until) => sleep_until(until).await,
        None => pending().await,
    }
}
