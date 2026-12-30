mod adopt;
mod jobs;
mod redraw;
mod start;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use parlo_plugin_types::{
    Error, Event, Keep, MessageRef, Node, Op, Owner, Ready, ReadyReason, Record, RecordRef,
    SetTree, Tree, UiAction, UiKey, code,
};
use serde_json::Value;

use crate::host::{HostCall, Output};
use crate::view;
use adopt::Adopt;
use jobs::Job;
use redraw::Redraw;
use start::{Leftovers, Start};

/// Deliveries remembered as done, so that a repeated one changes nothing.
const REMEMBERED: usize = 256;

/// One instance's memory. It may end at any moment: what must outlive it is
/// in records.
pub struct Plugin {
    last_call: u64,
    calls: HashMap<u64, Asker>,
    out: Vec<Output>,
    /// Deliveries without a result yet.
    open: HashSet<String>,
    done: VecDeque<String>,
    /// Deliveries waiting for the start to end.
    held: VecDeque<Held>,
    start: Option<Start>,
    /// What to do with the jobs an earlier instance left; `None` once done.
    leftovers: Option<Leftovers>,
    jobs: BTreeMap<MessageRef, Job>,
    last_order: u64,
    redraw: Option<Redraw>,
    adopt: Option<Adopt>,
}

/// Who a call's answer is for. Each has at most one call open.
enum Asker {
    Start,
    Redraw,
    Adopt,
    Job(MessageRef),
}

struct Held {
    delivery: String,
    wish: Wish,
}

enum Wish {
    Ready(ReadyReason),
    Transcribe { message: MessageRef, manual: bool },
}

impl Default for Plugin {
    fn default() -> Self {
        Self {
            last_call: 0,
            calls: HashMap::new(),
            out: Vec::new(),
            open: HashSet::new(),
            done: VecDeque::new(),
            held: VecDeque::new(),
            start: None,
            // Without a `ready { restarted }` first, whatever is left is from
            // before Parlo closed, and that is lost.
            leftovers: Some(Leftovers::Drop),
            jobs: BTreeMap::new(),
            last_order: 0,
            redraw: None,
            adopt: None,
        }
    }
}

impl Plugin {
    /// Takes a `ready` delivery, by its id. As for the others, its result
    /// comes as an [`Output::Done`], now or from a later [`Plugin::answer`].
    #[must_use]
    pub fn ready(&mut self, delivery: String, ready: Ready) -> Vec<Output> {
        self.deliver(delivery, Ok(Some(Wish::Ready(ready.reason))))
    }

    #[must_use]
    pub fn event(&mut self, delivery: String, event: Event) -> Vec<Output> {
        let wish = match event {
            // The manifest's `when` already chose the chat, the kind and the
            // direction.
            Event::MessageStored(stored) if stored.is_new && stored.live => {
                Some(Wish::Transcribe {
                    message: stored.message,
                    manual: false,
                })
            }
            _ => None,
        };
        self.deliver(delivery, Ok(wish))
    }

    #[must_use]
    pub fn ui_action(&mut self, delivery: String, action: UiAction) -> Vec<Output> {
        let wish = match action.key {
            UiKey::Message(message) if action.action == view::TRANSCRIBE => {
                Ok(Some(Wish::Transcribe {
                    message,
                    manual: true,
                }))
            }
            _ => Err(Error::new(code::INVALID_PARAMS, "unknown action")),
        };
        self.deliver(delivery, wish)
    }

    fn deliver(&mut self, delivery: String, wish: Result<Option<Wish>, Error>) -> Vec<Output> {
        if !self.open.insert(delivery.clone()) {
            return Vec::new();
        }
        match wish {
            _ if self.done.contains(&delivery) => self.finish(delivery, Ok(())),
            Ok(Some(wish)) => {
                self.held.push_back(Held { delivery, wish });
                self.advance();
            }
            Ok(None) => self.finish(delivery, Ok(())),
            Err(error) => self.finish(delivery, Err(error)),
        }
        std::mem::take(&mut self.out)
    }

    /// Takes the answer to a call.
    #[must_use]
    pub fn answer(&mut self, id: u64, answer: Result<Value, Error>) -> Vec<Output> {
        match self.calls.remove(&id) {
            Some(Asker::Start) => self.start_answered(answer),
            Some(Asker::Redraw) => self.redraw_answered(answer),
            Some(Asker::Adopt) => self.adopt_answered(answer),
            Some(Asker::Job(message)) => self.job_answered(message, answer),
            None => {}
        }
        std::mem::take(&mut self.out)
    }

    /// Serves the held deliveries, in order, until one needs a start.
    fn advance(&mut self) {
        while self.start.is_none()
            && let Some(Held { delivery, wish }) = self.held.pop_front()
        {
            match (wish, self.leftovers) {
                (Wish::Ready(reason), _) => self.start_up(Some((delivery, reason)), reason.into()),
                (wish, Some(leftovers)) => {
                    self.held.push_front(Held { delivery, wish });
                    self.start_up(None, leftovers);
                }
                (Wish::Transcribe { message, manual }, None) => {
                    self.take_in(message, manual, delivery);
                }
            }
        }
    }

    fn finish(&mut self, delivery: String, result: Result<(), Error>) {
        self.open.remove(&delivery);
        if result.is_ok() && !self.done.contains(&delivery) {
            if self.done.len() == REMEMBERED {
                self.done.pop_front();
            }
            self.done.push_back(delivery.clone());
        }
        self.out.push(Output::Done { delivery, result });
    }

    fn call(&mut self, asker: Asker, call: HostCall) {
        if let HostCall::StoreBatch(ops) = &call {
            if matches!(asker, Asker::Job(_)) {
                self.filed_meanwhile(ops);
            }
            if !matches!(asker, Asker::Redraw) && self.redraw_meets(ops) {
                return self.redraw_holds(asker, call);
            }
        }
        self.send(asker, call);
    }

    fn send(&mut self, asker: Asker, call: HostCall) {
        self.last_call += 1;
        self.calls.insert(self.last_call, asker);
        self.out.push(Output::Call {
            id: self.last_call,
            call,
        });
    }

    /// A call whose answer changes nothing.
    fn call_and_forget(&mut self, call: HostCall) {
        self.last_call += 1;
        self.out.push(Output::Call {
            id: self.last_call,
            call,
        });
    }

    fn log(&mut self, what: &str, error: &Error) {
        self.call_and_forget(HostCall::Log(format!("{what}: {}", error.code)));
    }
}

fn page(answer: Value) -> Result<parlo_plugin_types::Page, Error> {
    serde_json::from_value(answer)
        .map_err(|_| Error::new(code::FAILED, "a list that could not be read"))
}

/// The message, its chat or its account is no longer there for the plugin:
/// nothing is left to show or to keep.
fn out_of_reach(error: &Error) -> bool {
    matches!(error.code.as_str(), code::GONE | code::OUT_OF_SCOPE)
}

/// A transcript on its way to a band, as much of it as the host takes.
struct Shown {
    text: String,
    bytes: usize,
}

impl Shown {
    fn whole(text: String) -> Self {
        let bytes = text.len();
        Self { text, bytes }
    }

    /// Halves what is shown after the host refused it as too large. `false`
    /// when so little is left that size is not the problem.
    fn shorten(&mut self) -> bool {
        self.bytes /= 2;
        self.bytes >= 512
    }

    fn set(&self, message: &MessageRef, keep: Keep) -> HostCall {
        band(
            message,
            Some(view::transcript(&self.text, self.bytes)),
            keep,
        )
    }
}

fn band(message: &MessageRef, tree: Option<Node>, keep: Keep) -> HostCall {
    HostCall::UiSet(SetTree {
        at: None,
        anchor: view::MESSAGE_BAND.to_owned(),
        key: UiKey::Message(message.clone()),
        tree: tree.map(Tree::Band),
        keep,
    })
}

const TRANSCRIPT: &str = "transcript";
/// The type under which other plugins may read it.
const SHARED: &str = "parlo.transcript";

/// The text of a `transcript` record's value.
fn transcript_text(mut value: Value) -> Option<String> {
    match value.get_mut("text")?.take() {
        Value::String(text) => Some(text),
        _ => None,
    }
}

/// The messages whose transcript these write.
fn filed(ops: &[Op]) -> impl Iterator<Item = &MessageRef> {
    ops.iter().filter_map(|op| match op {
        Op::Put(Record { at, .. }) if at.key == TRANSCRIPT => match &at.owner {
            Owner::Message(message) => Some(message),
            _ => None,
        },
        _ => None,
    })
}

/// A record of the message, or of the app.
fn at(owner: Option<&MessageRef>, key: &str) -> RecordRef {
    RecordRef {
        account: None,
        owner: owner.cloned().map_or_else(Owner::default, Owner::Message),
        key: key.to_owned(),
    }
}

fn put(owner: Option<&MessageRef>, key: &str, value: Value) -> Op {
    let share = (key == TRANSCRIPT).then(|| SHARED.to_owned());
    Op::Put(Record {
        share,
        ..Record::new(at(owner, key), value)
    })
}

fn delete(owner: Option<&MessageRef>, key: &str) -> Op {
    Op::Delete(at(owner, key))
}
