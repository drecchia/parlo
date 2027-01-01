//! The deliveries, and how work waits for the host's answers.

mod adopt;
mod body;
mod queue;
mod routes;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use futures_channel::oneshot;
use parlo_plugin_types::{
    Account, AccountState, Accounts, Error, Event, HttpRequest, Op, Owner as Whose, Ready,
    ReadyReason, Record, RecordRef, code,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::host::{HostCall, Output, Reply};
use crate::tasks::{Owner, Tasks, Turns};
use queue::Queue;

/// Of the app: how often the plugin was turned on. What the host did not get
/// before the last time does not leave by itself: the user, or Parlo, had
/// turned it off, and that cancels what the host does have. No moment: a clock
/// can be set back.
const TURNED_ON: &str = "turned-on";
/// Bodies read at once, so that a burst of uploads cannot take all there is.
const UPLOADS_AT_ONCE: usize = 4;

/// What the logic cannot know by itself.
#[derive(Clone, Copy)]
pub struct Env {
    /// Unix milliseconds.
    pub now: fn() -> i64,
    /// Nobody can guess it, nor get the same twice.
    pub random: fn() -> [u8; 16],
}

/// One instance's memory. It may end at any moment: what must outlive it is
/// in records.
pub struct Plugin {
    core: Rc<Core>,
}

struct Core {
    env: Env,
    tasks: Tasks,
    out: RefCell<Vec<Output>>,
    calls: RefCell<HashMap<u64, oneshot::Sender<Result<Reply, Error>>>>,
    /// Numbers calls.
    last: Cell<u64>,
    /// Numbers the files that are on their way to the host.
    files: Cell<u64>,
    /// Deliveries without a result yet.
    open: RefCell<HashSet<String>>,
    uploads: Turns,
    /// The accounts whose older jobs are records by now.
    filed: RefCell<HashSet<String>>,
    filing: Turns,
    /// The jobs that are not over, by account.
    queues: RefCell<HashMap<String, Rc<Queue>>>,
    /// The record of that name, once it was read.
    turned_on: Cell<Option<u64>>,
}

impl Plugin {
    pub fn new(env: Env) -> Self {
        Self {
            core: Rc::new(Core {
                env,
                tasks: Tasks::default(),
                out: RefCell::default(),
                calls: RefCell::default(),
                last: Cell::default(),
                files: Cell::default(),
                open: RefCell::default(),
                uploads: Turns::of(UPLOADS_AT_ONCE),
                filed: RefCell::default(),
                filing: Turns::default(),
                queues: RefCell::default(),
                turned_on: Cell::default(),
            }),
        }
    }

    /// Takes a `ready` delivery, by its id. As for the others, its result
    /// comes as an [`Output::Done`], now or from a later [`Plugin::answer`].
    #[must_use]
    pub fn ready(&mut self, delivery: String, ready: Ready) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            if ready.reason == ReadyReason::Enabled {
                let times = core.turned_on().await? + 1;
                let at = RecordRef::new(Whose::default(), TURNED_ON);
                core.batch(vec![Op::Put(Record::new(at, json!(times)))])
                    .await?;
                core.turned_on.set(Some(times));
            }
            // First what the older feature left: its jobs stand in line before
            // any new one.
            let after = Rc::clone(&core);
            core.spawn(async move {
                if let Err(error) = after.adopt().await {
                    after.log("the older jobs were not all taken over", &error);
                }
                match after.accounts().await {
                    Ok(accounts) => {
                        for account in accounts.iter().filter(|account| account.open) {
                            after.look_again(&account.account).await;
                        }
                    }
                    Err(error) => after.log("the accounts could not be read", &error),
                }
            });
            Ok(Value::Null)
        })
    }

    #[must_use]
    pub fn event(&mut self, delivery: String, event: Event) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            match event {
                Event::AppStarted(started) => {
                    let after = Rc::clone(&core);
                    core.spawn(async move { after.look_again(&started.account).await });
                }
                Event::AccountChanged(changed) if changed.state == AccountState::Connected => {
                    core.go_on_with(&changed.account).await?;
                }
                Event::TicketChanged(changed) => core.ticket_changed(&changed.ticket).await?,
                _ => {}
            }
            Ok(Value::Null)
        })
    }

    /// Takes a request that passed the host's checks. Its result is an
    /// `HttpResponse`.
    #[must_use]
    pub fn http(&mut self, delivery: String, request: HttpRequest) -> Vec<Output> {
        let cause = delivery.clone();
        self.deliver(delivery, |core| async move {
            Ok(json!(core.route(&cause, &request).await))
        })
    }

    /// Takes the answer to a call.
    #[must_use]
    pub fn answer(&mut self, id: u64, answer: Result<Reply, Error>) -> Vec<Output> {
        let waiting = self.core.calls.borrow_mut().remove(&id);
        if let Some(waiting) = waiting {
            // Whoever asked may have given up.
            let _ = waiting.send(answer);
        }
        self.core.go_on()
    }

    fn deliver<F>(&mut self, delivery: String, work: impl FnOnce(Rc<Core>) -> F) -> Vec<Output>
    where
        F: Future<Output = Result<Value, Error>> + 'static,
    {
        if !self.core.open.borrow_mut().insert(delivery.clone()) {
            return Vec::new();
        }
        let core = Rc::clone(&self.core);
        let work = work(Rc::clone(&core));
        self.core
            .tasks
            .spawn(Owner::from(delivery.as_str()), async move {
                let result = work.await;
                if let Err(error) = &result {
                    core.log("a delivery failed", error);
                }
                core.open.borrow_mut().remove(&delivery);
                core.out
                    .borrow_mut()
                    .push(Output::Done { delivery, result });
            });
        self.core.go_on()
    }
}

impl Core {
    fn go_on(&self) -> Vec<Output> {
        self.tasks.run();
        let mut out = self.out.take();
        out.extend(self.tasks.over().into_iter().map(|owner| Output::Over {
            delivery: owner.to_string(),
        }));
        out
    }

    /// Goes on after the delivery was answered, in its name.
    fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.tasks.spawn(self.tasks.owner(), task);
    }

    fn now(&self) -> i64 {
        (self.env.now)()
    }

    async fn accounts(&self) -> Result<Vec<Account>, Error> {
        let answer: Accounts = self.call(HostCall::Accounts).await?;
        Ok(answer.accounts)
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        self.call(HostCall::StoreBatch(ops)).await
    }

    async fn turned_on(&self) -> Result<u64, Error> {
        if let Some(times) = self.turned_on.get() {
            return Ok(times);
        }
        let at = RecordRef::new(Whose::default(), TURNED_ON);
        let times: Option<u64> = self.call(HostCall::StoreGet(at)).await?;
        let times = times.unwrap_or_default();
        self.turned_on.set(Some(times));
        Ok(times)
    }

    /// Makes the call at once, and gives back where its answer comes.
    fn ask(&self, call: HostCall) -> oneshot::Receiver<Result<Reply, Error>> {
        let (sender, answer) = oneshot::channel();
        self.last.set(self.last.get() + 1);
        let id = self.last.get();
        self.calls.borrow_mut().insert(id, sender);
        self.out.borrow_mut().push(Output::Call {
            delivery: self.tasks.owner().to_string(),
            id,
            call: Box::new(call),
        });
        answer
    }

    async fn call<T: DeserializeOwned>(&self, call: HostCall) -> Result<T, Error> {
        read(self.ask(call)).await
    }

    fn log(&self, what: &str, error: &Error) {
        self.note(format!("{what}: {}", error.code));
    }

    fn note(&self, line: String) {
        // Nobody waits for it.
        drop(self.ask(HostCall::Log(line)));
    }
}

async fn reply(answer: oneshot::Receiver<Result<Reply, Error>>) -> Result<Reply, Error> {
    answer
        .await
        .unwrap_or_else(|_| Err(Error::new(code::CANCELLED, "the call was dropped")))
}

async fn read<T: DeserializeOwned>(
    answer: oneshot::Receiver<Result<Reply, Error>>,
) -> Result<T, Error> {
    let strange = || Error::new(code::FAILED, "Parlo's answer was not understood");
    let Reply::Json(answer) = reply(answer).await? else {
        return Err(strange());
    };
    serde_json::from_value(answer).map_err(|_| strange())
}
