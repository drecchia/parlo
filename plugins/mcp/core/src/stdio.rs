//! MCP over a pipe: a message per line, both ways, and nothing else.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::task::{Poll, Waker};

use parlo_plugin_types::{Account, Arg, CliEnd, CliRun, Label, Sleep};
use serde_json::{Value, json};

use crate::host::HostCall;
use crate::permissions::Door;
use crate::plugin::Core;
use crate::protocol::{Settled, incomplete, is_discovery, negotiated, opening, unsupported};
use crate::rpc::{self, Failure, INVALID_REQUEST, Id, Message, Request};
use crate::tasks::{Cancel, Underway};
use crate::tools::Caller;

/// A longer line is dropped.
const LONGEST: usize = 16 << 20;

/// How long an answer under way may take once the client closed its end.
const LAST_ANSWERS_MS: u64 = 5000;

/// Lines as they come, however the input was cut.
#[derive(Default)]
pub(crate) struct Lines(RefCell<Input>);

#[derive(Default)]
struct Input {
    whole: VecDeque<Vec<u8>>,
    begun: Vec<u8>,
    /// The line that has begun is too long already.
    dropping: bool,
    ended: bool,
    waiting: Option<Waker>,
}

impl Lines {
    pub fn push(&self, mut piece: &[u8]) {
        let mut input = self.0.borrow_mut();
        while let Some(end) = piece.iter().position(|byte| *byte == b'\n') {
            input.add(&piece[..end]);
            piece = &piece[end + 1..];
            let line = std::mem::take(&mut input.begun);
            if !std::mem::take(&mut input.dropping) {
                input.whole.push_back(line);
            }
        }
        input.add(piece);
        input.wake();
    }

    pub fn end(&self) {
        let mut input = self.0.borrow_mut();
        input.ended = true;
        input.wake();
    }

    /// None at the end. What came after the last end of a line is no line.
    async fn next(&self) -> Option<Vec<u8>> {
        std::future::poll_fn(|context| {
            let mut input = self.0.borrow_mut();
            if let Some(line) = input.whole.pop_front() {
                return Poll::Ready(Some(line));
            }
            if input.ended {
                return Poll::Ready(None);
            }
            input.waiting = Some(context.waker().clone());
            Poll::Pending
        })
        .await
    }
}

impl Input {
    fn add(&mut self, piece: &[u8]) {
        if self.dropping || self.begun.len() + piece.len() > LONGEST {
            self.dropping = true;
            self.begun = Vec::new();
        } else {
            self.begun.extend_from_slice(piece);
        }
    }

    fn wake(&mut self) {
        if let Some(waker) = self.waiting.take() {
            waker.wake();
        }
    }
}

/// The requests under way.
#[derive(Default)]
struct Running {
    requests: RefCell<Underway>,
    /// Asked once there are none, when no more can come.
    last: RefCell<Option<Cancel>>,
}

enum Read {
    Message(Message),
    /// JSON, but no message.
    Wrong,
    /// No JSON. To answer could start an endless exchange of errors.
    Noise,
}

fn read(line: &[u8]) -> Read {
    let line = line.strip_prefix("\u{feff}".as_bytes()).unwrap_or(line);
    match serde_json::from_slice::<Value>(line) {
        Ok(value) => rpc::read(value).map_or(Read::Wrong, Read::Message),
        Err(_) => Read::Noise,
    }
}

/// What a run serves: the accounts it was asked for, else the one used last.
fn chosen(accounts: &[Account], asked: &[String]) -> Result<Vec<String>, Label> {
    if asked.is_empty() {
        let last = accounts.iter().find(|account| account.default);
        let last = last.or(accounts.first());
        return Ok(last
            .map(|account| account.account.clone())
            .into_iter()
            .collect());
    }
    let mut chosen: Vec<String> = Vec::new();
    for id in asked {
        if !accounts.iter().any(|account| account.account == *id) {
            let known: Vec<_> = accounts.iter().map(|a| a.account.as_str()).collect();
            return Err(Label::with(
                "There is no account {id}. This computer has: {known}.",
                [
                    ("id", Arg::Text(id.clone())),
                    ("known", Arg::Text(known.join(", "))),
                ],
            ));
        }
        if !chosen.contains(id) {
            chosen.push(id.clone());
        }
    }
    Ok(chosen)
}

fn failed(error: impl Into<Label>) -> CliEnd {
    CliEnd {
        exit: 1,
        error: Some(error.into()),
    }
}

impl Core {
    /// Serves one client until it closes its end, or until `cancel`.
    pub(crate) async fn pipe(
        self: &Rc<Self>,
        delivery: &str,
        run: &CliRun,
        lines: &Lines,
        cancel: &Cancel,
    ) -> CliEnd {
        let asked = run.args.get("account").map_or(&[][..], Vec::as_slice);
        let accounts = match self.accounts().await {
            Ok(accounts) => accounts,
            Err(_) => return failed("Parlo could not read the accounts"),
        };
        let accounts = match chosen(&accounts, asked) {
            Ok(accounts) => accounts,
            Err(error) => return failed(error),
        };
        let caller = Caller::new(
            Door::Stdio,
            accounts.first().cloned(),
            Some(accounts),
            delivery.to_owned(),
        );
        let running = Rc::<Running>::default();
        let served = cancel.unless(async {
            let settled = match self.open_pipe(lines, &caller, &running).await {
                Ok(settled) => settled,
                Err(error) => return failed(error),
            };
            self.read_on(lines, &settled, &caller, &running).await;
            self.let_finish(&running).await;
            CliEnd::default()
        });
        let end = served.await.unwrap_or_default();
        running.requests.borrow().cancel_all();
        end
    }

    /// Reads until it is settled how the client speaks: by `initialize`, or by
    /// a first request that says everything of itself.
    async fn open_pipe(
        self: &Rc<Self>,
        lines: &Lines,
        caller: &Caller,
        running: &Rc<Running>,
    ) -> Result<Settled, Label> {
        while let Some(line) = lines.next().await {
            let asked = match read(&line) {
                Read::Message(Message::Request(asked)) => asked,
                Read::Message(_) => {
                    return Err(
                        "The client has to begin with a request, and sent something else".into(),
                    );
                }
                Read::Wrong => {
                    self.refuse(caller);
                    continue;
                }
                Read::Noise => continue,
            };
            if asked.method == "ping" {
                self.line(&caller.cause, &rpc::answer(&asked.id, &Ok(json!({}))));
                continue;
            }
            let opened = opening(&asked).map(negotiated);
            if opened.is_none()
                && let Some(failure) =
                    incomplete(&asked).or_else(|| asked.version().and_then(unsupported))
            {
                self.line(&caller.cause, &failure.message(Some(&asked.id)));
                continue;
            }
            if opened.is_none() && !is_discovery(&asked) {
                let settled = Settled {
                    version: asked.version().map(str::to_owned),
                    inline: true,
                };
                self.start(asked, &settled, caller, running);
                return Ok(settled);
            }
            let unsettled = Settled::default();
            let outcome = self
                .respond(&asked, &unsettled, caller, &Cancel::default())
                .await;
            self.line(&caller.cause, &rpc::answer(&asked.id, &outcome));
            if let Some(version) = opened {
                return Ok(Settled {
                    version: Some(version.to_owned()),
                    inline: false,
                });
            }
        }
        Err("The client left before it began".into())
    }

    async fn read_on(
        self: &Rc<Self>,
        lines: &Lines,
        settled: &Settled,
        caller: &Caller,
        running: &Rc<Running>,
    ) {
        while let Some(line) = lines.next().await {
            match read(&line) {
                Read::Message(Message::Request(asked)) => {
                    self.start(asked, settled, caller, running);
                }
                Read::Message(Message::Notification { method, params }) => {
                    if method == "notifications/cancelled"
                        && let Some(id) = params.get("requestId").and_then(Id::read)
                    {
                        running.requests.borrow().cancel(&id);
                    }
                }
                Read::Message(Message::Answer) | Read::Noise => {}
                Read::Wrong => self.refuse(caller),
            }
        }
    }

    fn refuse(&self, caller: &Caller) {
        let failure = Failure::new(INVALID_REQUEST, "Invalid request");
        self.line(&caller.cause, &failure.message(None));
    }

    /// Answers beside whatever else is under way.
    fn start(
        self: &Rc<Self>,
        asked: Request,
        settled: &Settled,
        caller: &Caller,
        running: &Rc<Running>,
    ) {
        let cancel = Cancel::default();
        let requests = &running.requests;
        requests
            .borrow_mut()
            .begins(asked.id.clone(), cancel.clone());
        let (core, settled, caller) = (Rc::clone(self), settled.clone(), caller.clone());
        let running = Rc::clone(running);
        self.spawn(async move {
            let outcome = core.respond(&asked, &settled, &caller, &cancel).await;
            if !cancel.asked() {
                core.line(&caller.cause, &rpc::answer(&asked.id, &outcome));
            }
            let mut requests = running.requests.borrow_mut();
            requests.ended(&cancel);
            if requests.is_empty()
                && let Some(last) = running.last.take()
            {
                last.ask();
            }
        });
    }

    /// The client closed its end, but may still read.
    async fn let_finish(&self, running: &Running) {
        if running.requests.borrow().is_empty() {
            return;
        }
        let last = Cancel::default();
        running.last.replace(Some(last.clone()));
        let sleep = HostCall::Sleep(Sleep {
            ms: LAST_ANSWERS_MS,
        });
        let _ = last.unless(self.call::<Value>(sleep)).await;
    }
}
