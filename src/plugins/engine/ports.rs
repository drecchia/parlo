//! What the engine needs from the rest of the host, and what it tells it.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::plugins::types::{Call, ChatRef, Error, ReadyReason, code};

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// A compiled plugin, of one version.
pub trait Component: Send + Sync + 'static {
    /// Makes an instance. Dropping the future leaves nothing running, which
    /// is what happens when it takes longer than a `ready` may.
    fn start(&self) -> BoxFuture<Result<Arc<dyn Instance>, Why>>;
}

/// What the handler said, or `None` when the instance ended before it did. Its
/// text means something for a hook only.
pub type Answer = Option<Result<String, Error>>;

/// Takes the answer of a hook, or of a delivery that is given once. It always
/// gets one: what is given up, for whatever reason, answers with an error.
pub struct Reply {
    take: Option<TakesAnswer>,
    given_up: fn() -> Error,
}

type TakesAnswer = Box<dyn FnOnce(Result<String, Error>) + Send>;

const NOT_GIVEN: &str = "the plugin was not given it";
pub(super) const ENDED: &str = "the plugin ended with it in hand";

impl Reply {
    /// Whether the handler did not say this itself.
    pub fn is_unanswered(error: &Error) -> bool {
        [NOT_GIVEN, ENDED].contains(&error.message.as_str())
    }

    /// Whether the plugin ended, or hung, with it in hand.
    pub fn is_ended(error: &Error) -> bool {
        error.message == ENDED
    }

    /// `take` is called with the plugin's queues locked: it hands the answer on
    /// and returns.
    pub fn new(take: impl FnOnce(Result<String, Error>) + Send + 'static) -> Self {
        Self {
            take: Some(Box::new(take)),
            given_up: || Error::new(code::FAILED, "the hook gave no answer"),
        }
    }

    /// For [`super::Engine::entry`] and [`super::Engine::due`]: `cancelled` when
    /// the plugin never had it or lost it through no fault of its own, `failed`
    /// when it ended, or hung, with it in hand.
    pub fn once(take: impl FnOnce(Result<String, Error>) + Send + 'static) -> Self {
        Self {
            take: Some(Box::new(take)),
            given_up: || Error::new(code::CANCELLED, NOT_GIVEN),
        }
    }

    pub(super) fn say(mut self, answer: Result<String, Error>) {
        if let Some(take) = self.take.take() {
            take(answer);
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(take) = self.take.take() {
            take(Err((self.given_up)()));
        }
    }
}

/// A running plugin.
///
/// `dispatch`, `cancel` and `stop` are called with the plugin's queues
/// locked. They hand the work to the instance's own task and return, and they
/// never call the engine.
pub trait Instance: Send + Sync + 'static {
    /// Gives it a delivery, beside those it is still working on. The instance
    /// knows of the delivery when this returns, not only once the future is
    /// polled. When the instance ends, every future resolves: with the answer
    /// if there had been one, or with `None`.
    fn dispatch(&self, delivery: Delivery) -> BoxFuture<Answer>;

    /// Fails the host calls being made for `place`, those of tasks that
    /// outlived their delivery included. The handlers still answer.
    fn cancel(&self, place: &Place);

    /// The same for what one delivery asks for, now and from now on.
    fn cancel_delivery(&self, id: &str);

    /// Ends it now, whatever is in flight.
    fn stop(&self);

    /// Resolves once it is gone, for whatever reason, with all it held.
    fn ended(&self) -> BoxFuture<End>;

    /// Resolves once it has done nothing for this long from now on: no code of the guest
    /// ran and no call to the host was open. A task it left behind that only
    /// waits, perhaps for ever, is nothing. Asked only when nothing is in
    /// flight.
    fn idle(&self, long: Duration) -> BoxFuture<()>;
}

/// The lanes. A failure in one never holds up another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Ready,
    Event,
    Action,
    /// What the user sends waits for the answer.
    Hook,
    /// A tree is missing on screen.
    Needed,
    /// A moment the plugin asked for has come.
    Due,
    /// The user confirmed the Forward dialog with a row of the plugin's.
    Forward,
    /// Another program asks at a listener of the plugin's.
    Http,
    /// A command of the plugin's runs.
    Cli,
}

/// Whether the delivery of this id asked a hook.
pub fn is_of_a_send(id: &str) -> bool {
    id.split('-').next() == Some(Kind::Hook.name())
}

impl Kind {
    /// The `kind` a plugin's `dispatch` receives.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Event => "event",
            Self::Action => "ui.action",
            Self::Hook => "hook",
            Self::Needed => "ui.needed",
            Self::Due => "schedule.due",
            Self::Forward => "forward.confirmed",
            Self::Http => "http",
            Self::Cli => "cli",
        }
    }
}

#[derive(Debug)]
pub struct Delivery {
    pub kind: Kind,
    /// The chat it is about. `call` names only the account.
    pub chat: Option<ChatRef>,
    pub call: Call,
    /// What came with it when it was queued, the same at every try.
    pub began: Option<i64>,
}

/// What a cancellation covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Account(String),
    Chat(ChatRef),
}

impl Place {
    pub fn covers(&self, chat: Option<&ChatRef>) -> bool {
        chat.is_some_and(|chat| match self {
            Self::Account(account) => *account == chat.account,
            Self::Chat(place) => place == chat,
        })
    }
}

/// How an instance ended.
#[derive(Clone, Debug)]
pub struct End {
    pub why: Why,
    /// The `id` of the delivery whose code failed, when it is known. It may
    /// have been answered before, and have left a task behind.
    pub culprit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// It was told to.
    Stopped,
    TurnTooLong,
    OutOfMemory,
    /// A delivery was not answered in time, or not after its cancellation.
    NoAnswer,
    /// The guest or a host function failed, or the instance could not be
    /// made. The text is for the plugin's log.
    Trapped(String),
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => f.write_str("it was stopped"),
            Self::TurnTooLong => f.write_str("it ran too long without giving way"),
            Self::OutOfMemory => f.write_str("it used too much memory"),
            Self::NoAnswer => f.write_str("a handler did not answer in time"),
            Self::Trapped(text) => f.write_str(text),
        }
    }
}

/// What the engine does to the world. Never called with a lock of the engine
/// held, but on the thread of whoever caused it, so it must not block.
pub trait Outside: Send + Sync + 'static {
    fn toast(&self, plugin: &str, toast: Toast);

    /// A line for the plugin's own log.
    fn log(&self, plugin: &str, line: &Line);

    /// The `ready` the plugin has yet to handle changed. Keep it: the next
    /// launch passes it to `Engine::enable`.
    fn ready_owed(&self, plugin: &str, reason: Option<ReadyReason>);

    /// `Engine::status` answers something else now.
    fn wake(&self);
}

/// What the user is told. Without content, so it can be logged too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toast {
    /// What the user asked for may not have been done.
    ActionLost,
    /// It failed too often; Resume on the plugin's page brings it back.
    Suspended(Kind),
}

/// A line of the plugin's log. No line holds what a delivery was about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// The instance ended by itself, or could not start.
    Ended {
        why: Why,
        restart_in: Duration,
    },
    /// Deliveries that will not be tried (again). Every one that is not
    /// answered is counted in one of these.
    Dropped {
        kind: Kind,
        count: u64,
        why: WhyDropped,
    },
    /// The queue of events is full. How many it cost follows when it moves.
    QueueFull,
    /// A handler answered with an error of this code.
    Refused {
        kind: Kind,
        code: String,
    },
    /// `ready` failed again; the next try is at the next launch or on Resume.
    ReadyGivenUp,
    Suspended(Kind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyDropped {
    /// The instance ended while it was handling it.
    Failed,
    /// It was not answered in time.
    NoAnswer,
    QueueFull,
    Suspended,
    /// No longer wanted or allowed when its turn came.
    NotAllowed,
    /// Its chat or account went away.
    Cancelled,
    /// The plugin was disabled, or Parlo is closing.
    Closed,
    /// An update replaced the version that was handling it.
    Updated,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended { why, restart_in } => write!(
                f,
                "The plugin ended: {why}. It can start again in {} s.",
                restart_in.as_secs()
            ),
            Self::Dropped { kind, count, why } => {
                let why = match why {
                    WhyDropped::Failed => "the plugin ended while handling it",
                    WhyDropped::NoAnswer => "it was not answered in time",
                    WhyDropped::QueueFull => "the queue was full",
                    WhyDropped::Suspended => "this kind is suspended",
                    WhyDropped::NotAllowed => "it is no longer allowed",
                    WhyDropped::Cancelled => "its chat or account was removed",
                    WhyDropped::Closed => "the plugin was stopped",
                    WhyDropped::Updated => "the plugin was updated",
                };
                write!(f, "Not delivered: {count} of {}, {why}.", kind.name())
            }
            Self::QueueFull => {
                f.write_str("The queue of events is full. The oldest are being dropped.")
            }
            Self::Refused { kind, code } => {
                write!(f, "The handler of {} answered {code}.", kind.name())
            }
            Self::ReadyGivenUp => f.write_str(
                "The ready handler failed twice. It is tried again at the next launch or on Resume.",
            ),
            Self::Suspended(kind) => write!(
                f,
                "Too many failures: {} is suspended until Resume, an update or the next launch.",
                kind.name()
            ),
        }
    }
}

/// How a plugin is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub running: bool,
    /// Its `ready` failed and waits for Resume or the next launch.
    pub ready_given_up: bool,
    pub events_suspended: bool,
    pub actions_suspended: bool,
    pub hooks_suspended: bool,
    pub needed_suspended: bool,
    pub due_suspended: bool,
    pub served_suspended: bool,
    /// Events not queued since they were suspended.
    pub missed: u64,
}

impl Status {
    /// Whether Resume would do something.
    pub const fn can_resume(&self) -> bool {
        self.ready_given_up
            || self.events_suspended
            || self.actions_suspended
            || self.hooks_suspended
            || self.needed_suspended
            || self.due_suspended
            || self.served_suspended
    }
}
