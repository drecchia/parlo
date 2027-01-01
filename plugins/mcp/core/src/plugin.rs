//! Runs the deliveries: what one instance remembers, and its calls to the host.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasher as _, RandomState};
use std::rc::Rc;

use futures_channel::oneshot;
use parlo_plugin_types::{
    Account, Accounts, CliRun, Error, FinishLegacy, HttpRequest, Info, Ready, SettingRef, code,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::host::{HostCall, Output};
use crate::http::Session;
use crate::stdio::Lines;
use crate::tasks::{Cancel, Tasks};

/// One instance's memory. It may end at any moment, and nothing here has to
/// outlive it: a client whose session is gone opens another, and what a client
/// asked for ends with its request.
pub struct Plugin {
    core: Rc<Core>,
}

pub(crate) struct Core {
    tasks: Tasks,
    out: RefCell<Vec<Output>>,
    calls: RefCell<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>,
    /// Numbers calls.
    last: Cell<u64>,
    /// Deliveries without a result yet.
    open: RefCell<HashMap<String, Cancel>>,
    /// Unix milliseconds.
    now: fn() -> i64,
    pub(crate) sessions: RefCell<HashMap<String, Session>>,
    /// The standard input of the `cli` deliveries.
    pub(crate) inputs: RefCell<HashMap<String, Rc<Lines>>>,
}

impl Plugin {
    /// `now` tells the time in Unix milliseconds.
    pub fn new(now: fn() -> i64) -> Self {
        Self {
            core: Rc::new(Core {
                tasks: Tasks::default(),
                out: RefCell::default(),
                calls: RefCell::default(),
                last: Cell::default(),
                open: RefCell::default(),
                now,
                sessions: RefCell::default(),
                inputs: RefCell::default(),
            }),
        }
    }

    /// Takes a `ready` delivery, by its id. As for the others, its result
    /// comes as an [`Output::Done`], now or from a later call.
    #[must_use]
    pub fn ready(&mut self, delivery: String, _: Ready) -> Vec<Output> {
        self.deliver(delivery, |core, _| async move {
            // All there was before are settings, which Parlo moved by itself.
            let end = FinishLegacy { skipped: false };
            match core.call::<Value>(HostCall::LegacyFinish(end)).await {
                Err(error) if error.code != code::CAPABILITY_DENIED => Err(error),
                _ => Ok(Value::Null),
            }
        })
    }

    /// Takes an `http` delivery. Its result is an `HttpResponse`.
    #[must_use]
    pub fn http(&mut self, delivery: String, request: HttpRequest) -> Vec<Output> {
        let cause = delivery.clone();
        self.deliver(delivery, |core, cancel| async move {
            Ok(json!(core.serve(cause, request, cancel).await))
        })
    }

    /// Takes a `cli` delivery. Its result is a `CliEnd`.
    #[must_use]
    pub fn cli(&mut self, delivery: String, run: CliRun) -> Vec<Output> {
        let cause = delivery.clone();
        let lines = Rc::<Lines>::default();
        let inputs = &self.core.inputs;
        inputs
            .borrow_mut()
            .insert(delivery.clone(), Rc::clone(&lines));
        self.deliver(delivery, |core, cancel| async move {
            let end = core.pipe(&cause, &run, &lines, &cancel).await;
            core.inputs.borrow_mut().remove(&cause);
            Ok(json!(end))
        })
    }

    /// Takes a piece of the standard input of a `cli` delivery.
    #[must_use]
    pub fn input(&mut self, delivery: &str, piece: &[u8]) -> Vec<Output> {
        if let Some(lines) = self.core.inputs.borrow().get(delivery) {
            lines.push(piece);
        }
        self.core.go_on()
    }

    /// The standard input of a `cli` delivery ended.
    #[must_use]
    pub fn input_ended(&mut self, delivery: &str) -> Vec<Output> {
        if let Some(lines) = self.core.inputs.borrow().get(delivery) {
            lines.end();
        }
        self.core.go_on()
    }

    /// Nobody waits for the result of this delivery any more.
    #[must_use]
    pub fn abandoned(&mut self, delivery: &str) -> Vec<Output> {
        if let Some(cancel) = self.core.open.borrow().get(delivery) {
            cancel.ask();
        }
        self.core.go_on()
    }

    /// Takes the answer to a call.
    #[must_use]
    pub fn answer(&mut self, id: u64, answer: Result<Value, Error>) -> Vec<Output> {
        let waiting = self.core.calls.borrow_mut().remove(&id);
        if let Some(waiting) = waiting {
            // Whoever asked may have given up.
            let _ = waiting.send(answer);
        }
        self.core.go_on()
    }

    fn deliver<F>(
        &mut self,
        delivery: String,
        work: impl FnOnce(Rc<Core>, Cancel) -> F,
    ) -> Vec<Output>
    where
        F: Future<Output = Result<Value, Error>> + 'static,
    {
        let core = Rc::clone(&self.core);
        let cancel = Cancel::default();
        core.open
            .borrow_mut()
            .insert(delivery.clone(), cancel.clone());
        let work = work(Rc::clone(&core), cancel);
        self.core.tasks.spawn(async move {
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
        self.out.take()
    }

    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.tasks.spawn(task);
    }

    pub(crate) fn now(&self) -> i64 {
        (self.now)()
    }

    fn next(&self) -> u64 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }

    pub(crate) async fn call<T: DeserializeOwned>(&self, call: HostCall) -> Result<T, Error> {
        let (sender, answer) = oneshot::channel();
        let id = self.next();
        self.calls.borrow_mut().insert(id, sender);
        self.out.borrow_mut().push(Output::Call {
            id,
            call: Box::new(call),
        });
        let answer = answer
            .await
            .unwrap_or_else(|_| Err(Error::new(code::CANCELLED, "the call was dropped")))?;
        serde_json::from_value(answer)
            .map_err(|_| Error::new(code::FAILED, "Parlo's answer was not understood"))
    }

    pub(crate) fn line(&self, delivery: &str, message: &Value) {
        self.out.borrow_mut().push(Output::Line {
            delivery: delivery.to_owned(),
            line: message.to_string(),
        });
    }

    pub(crate) fn log(&self, what: &str, error: &Error) {
        let id = self.next();
        let call = HostCall::Log(format!("{what}: {}", error.code));
        self.out.borrow_mut().push(Output::Call {
            id,
            call: Box::new(call),
        });
    }

    /// About this Parlo. Without an answer nothing is known, so nothing may be
    /// written over a pipe and dates are read in UTC.
    pub(crate) async fn about(&self) -> Info {
        match self.call(HostCall::Info).await {
            Ok(info) => info,
            Err(error) => {
                self.log("about Parlo", &error);
                Info {
                    locale: String::new(),
                    version: String::new(),
                    os: String::new(),
                    time_zone: String::new(),
                    env: Default::default(),
                }
            }
        }
    }

    pub(crate) async fn accounts(&self) -> Result<Vec<Account>, Error> {
        let Accounts { accounts } = self.call(HostCall::ChatsAccounts).await?;
        Ok(accounts)
    }

    /// The value in force, or none when it has none.
    pub(crate) async fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, Error> {
        let setting = SettingRef {
            key: key.to_owned(),
            chat: None,
        };
        self.call(HostCall::StoreSetting(setting)).await
    }
}

/// 128 bits nobody outside this process can guess: the keys behind them come
/// from the system's random source.
pub(crate) fn unguessable() -> String {
    let [high, low] = [0u8, 1].map(|half| RandomState::new().hash_one(half));
    format!("{high:016x}{low:016x}")
}
