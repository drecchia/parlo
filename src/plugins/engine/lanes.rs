//! What waits for one plugin, what is in flight, and how it is doing: the
//! rules of who comes next and of what an end costs. Nothing here waits. The
//! driver asks for the next [`Step`] and reports what came of it.

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::ports::{
    Answer, BoxFuture, Component, Delivery, ENDED, End, Instance, Kind, Line, Place, Reply, Status,
    Toast, Why, WhyDropped,
};
use super::{Allowed, Limits};
use crate::plugins::data::lifecycle;
use crate::plugins::types::{
    Call, ChatRef, Error, Ready, ReadyReason, UiAction, UiKey, code as types_code, draft,
};

/// How often a `ready` is tried before it waits for Resume or a launch.
const READY_TRIES: u32 = 2;

/// How often the deadlines are looked at while something is in flight. A
/// longer time between two looks is time the machine slept, which some
/// systems count and some do not. It is given back to every delivery, so a
/// sleep costs each at most this much of its time.
const CHECK: Duration = Duration::from_secs(30);

/// How the ids of schedules begin, which are the same in every launch.
pub(crate) const NAMED: &str = "schedule-";

/// Numbers deliveries in the order they came.
pub(super) struct Ids {
    /// Tells the ids of one launch from those of another: a plugin may have
    /// written one down.
    launch: u128,
    next: AtomicU64,
}

impl Default for Ids {
    fn default() -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        Self {
            launch: now.map_or(0, |now| now.as_nanos()),
            next: AtomicU64::new(0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Id {
    kind: Kind,
    number: u64,
}

impl Ids {
    fn next(&self, kind: Kind) -> Id {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        Id { kind, number }
    }

    fn write(&self, id: Id) -> String {
        format!("{}-{:x}-{}", id.kind.name(), self.launch, id.number)
    }

    fn read(&self, text: &str) -> Option<Id> {
        // One that came with an id of its own, and is not in flight any more.
        if text.starts_with(NAMED) {
            return Some(Id {
                kind: Kind::Due,
                number: u64::MAX,
            });
        }
        let mut parts = text.split('-');
        let kind = parts.next()?;
        let kind = [
            Kind::Ready,
            Kind::Event,
            Kind::Action,
            Kind::Hook,
            Kind::Needed,
            Kind::Forward,
            Kind::Http,
            Kind::Cli,
        ]
        .into_iter()
        .find(|known| known.name() == kind)?;
        let launch = u128::from_str_radix(parts.next()?, 16).ok()?;
        let number = parts.next()?.parse().ok()?;
        (launch == self.launch && parts.next().is_none()).then_some(Id { kind, number })
    }
}

/// What is handled one after the other.
#[derive(PartialEq, Eq)]
enum Lane {
    Chat(ChatRef),
    /// What is about no chat.
    App,
    /// Nor this, but it is about an account.
    Account(String),
    Control {
        anchor: String,
        key: UiKey,
    },
    /// One tree, or several: they wait for nothing but their number.
    Needed(Option<ChatRef>),
    /// Alone in its lane: a plugin can refuse a second text while it works on
    /// the first.
    Hook {
        chat: ChatRef,
        call: u64,
    },
    /// A schedule waits for no other, and neither does a confirmed forward.
    /// With its account, if it has one.
    Due(Option<String>),
    /// Somebody outside waits: not for the others.
    Served,
}

impl Lane {
    /// What it is about where it names no chat.
    fn account(&self) -> Option<String> {
        match self {
            Self::Due(account) => account.clone(),
            Self::Account(account) => Some(account.clone()),
            lane => lane.chat().map(|chat| chat.account),
        }
    }

    fn is_of(&self, place: &Place) -> bool {
        place.covers(self.chat().as_ref())
            || matches!((self, place),
                (Self::Due(Some(of)) | Self::Account(of), Place::Account(account)) if of == account)
    }

    fn chat(&self) -> Option<ChatRef> {
        match self {
            Self::Chat(chat)
            | Self::Hook { chat, .. }
            | Self::Control {
                key: UiKey::Chat(chat),
                ..
            } => Some(chat.clone()),
            Self::Control {
                key: UiKey::Message(message),
                ..
            } => Some(ChatRef {
                account: message.account.clone(),
                chat: message.chat.clone(),
            }),
            Self::Control {
                key: UiKey::Ticket(ticket),
                ..
            } => Some(crate::plugins::host::chat_of(ticket)),
            Self::Control {
                key: UiKey::Item(item),
                ..
            } => Some(crate::plugins::host::chat_of_item(item)),
            Self::Control {
                key: UiKey::Call(call),
                ..
            } => Some(crate::plugins::host::chat_of_call(call)),
            Self::Needed(chat) => chat.clone(),
            Self::App
            | Self::Account(_)
            | Self::Due(_)
            | Self::Served
            | Self::Control {
                key: UiKey::Default(_),
                ..
            } => None,
        }
    }
}

struct Item {
    id: Id,
    lane: Lane,
    payload: Value,
    began: Option<i64>,
    allowed: Allowed,
    /// Tries so far.
    tries: u32,
    /// Who waits for the answer of a hook, or of what is given `once`.
    reply: Option<Reply>,
    /// Whoever sent it decides whether it goes again, so the engine never does.
    once: bool,
    /// The id it goes by, for one that has its own.
    name: Option<String>,
}

impl Item {
    /// The instance ended with it, or never came up for it.
    fn fail(self) {
        if let Some(reply) = self.reply {
            reply.say(Err(Error::new(types_code::FAILED, ENDED)));
        }
    }
}

struct Flight {
    item: Item,
    /// No other event beside it: this is the try that decides whether an
    /// event is to blame.
    alone: bool,
    /// Set by a cancellation: whatever comes of it, it is over.
    cancelled: bool,
    /// Set once the instance has it: when it must have been answered.
    until: Option<Instant>,
    /// It was not, and the instance was stopped for it.
    late: bool,
    /// Dropped with the flight, for those who wait for its end.
    waiting: Vec<mpsc::Sender<Infallible>>,
}

/// The `ready` still to be handled.
struct Owed {
    id: Id,
    reason: ReadyReason,
    tries: u32,
    /// Tries before it is given up.
    left: u32,
    /// Set while it is in flight: when it has taken too long.
    until: Option<Instant>,
}

/// The failures of one kind.
#[derive(Default)]
struct Strikes {
    at: VecDeque<Instant>,
    suspended: bool,
}

enum Phase {
    Stopped,
    Starting,
    Running(Arc<dyn Instance>),
    /// Told to stop, not gone yet.
    Stopping,
}

pub(super) enum Step {
    Start(Arc<dyn Component>),
    /// Ask, then say what it was with [`Lanes::asked`].
    Ask(Id, Allowed),
    Await(Id, BoxFuture<Answer>),
    Rest(Rest),
    /// The plugin is closed and its instance gone.
    Done,
}

/// Nothing to do until something changes.
pub(super) struct Rest {
    /// The component is still being started.
    pub(super) starting: bool,
    /// When there may be something to do, if nothing changes before.
    pub(super) until: Option<Instant>,
    /// The instance, when it has nothing to do.
    pub(super) idle: Option<Arc<dyn Instance>>,
}

/// For [`super::Outside`], once the lock is released.
pub(super) enum Say {
    Toast(Toast),
    Line(Line),
    ReadyOwed(Option<ReadyReason>),
    Wake,
}

pub(super) struct Lanes {
    limits: Limits,
    ids: Arc<Ids>,
    component: Arc<dyn Component>,
    phase: Phase,
    /// Set by `close`: nothing gets in any more.
    closed: bool,
    /// Set by `close` and `update` while an instance runs: nothing new
    /// starts, and the instance is stopped when it is done, or then.
    leave_at: Option<Instant>,
    /// Nothing is started or given before: the restart delay.
    not_before: Option<Instant>,
    ready: Option<Owed>,
    /// Events that were in flight when an instance ended, to be tried one at
    /// a time. All older than those in `events` of the same chat.
    again: VecDeque<Item>,
    events: VecDeque<Item>,
    actions: VecDeque<Item>,
    /// The same two queues for hooks, which wait for no event.
    hooks_again: VecDeque<Item>,
    hooks: VecDeque<Item>,
    /// Trees asked for. The window asks again when one is lost.
    needed: VecDeque<Item>,
    /// Schedules that are due.
    dues: VecDeque<Item>,
    /// What other programs ask.
    served: VecDeque<Item>,
    /// By number, so in the order they came. `ready` is not among them.
    flights: BTreeMap<u64, Flight>,
    /// What this instance answered last. When it ends with nothing in flight
    /// and no culprit known, a task of this one is the best guess.
    answered: Option<Id>,
    /// The instance was stopped because something was not answered in time.
    timed_out: bool,
    /// When the deadlines were last looked at.
    looked: Option<Instant>,
    /// When instances ended by themselves, within the window.
    ends: VecDeque<Instant>,
    ready_strikes: Strikes,
    event_strikes: Strikes,
    action_strikes: Strikes,
    hook_strikes: Strikes,
    needed_strikes: Strikes,
    due_strikes: Strikes,
    served_strikes: Strikes,
    /// Events the full queue cost since it last moved.
    overflowed: u64,
    /// Events not queued since they were suspended.
    missed: u64,
    shown: Status,
    says: Vec<Say>,
}

impl Lanes {
    pub(super) fn new(
        limits: Limits,
        ids: Arc<Ids>,
        component: Arc<dyn Component>,
        owed: Option<ReadyReason>,
    ) -> Self {
        let mut lanes = Self {
            limits,
            ids,
            component,
            phase: Phase::Stopped,
            closed: false,
            leave_at: None,
            not_before: None,
            ready: None,
            again: VecDeque::new(),
            events: VecDeque::new(),
            actions: VecDeque::new(),
            hooks_again: VecDeque::new(),
            hooks: VecDeque::new(),
            needed: VecDeque::new(),
            dues: VecDeque::new(),
            served: VecDeque::new(),
            flights: BTreeMap::new(),
            answered: None,
            timed_out: false,
            looked: None,
            ends: VecDeque::new(),
            ready_strikes: Strikes::default(),
            event_strikes: Strikes::default(),
            action_strikes: Strikes::default(),
            hook_strikes: Strikes::default(),
            needed_strikes: Strikes::default(),
            due_strikes: Strikes::default(),
            served_strikes: Strikes::default(),
            overflowed: 0,
            missed: 0,
            shown: Status::default(),
            says: Vec::new(),
        };
        lanes.ready = owed.map(|reason| lanes.owe(reason));
        lanes
    }

    // What the rest of Parlo asks for.

    pub(super) fn event(
        &mut self,
        chat: Option<ChatRef>,
        account: Option<String>,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        reply: Option<Reply>,
    ) {
        if self.closed {
            return;
        }
        if self.event_strikes.suspended {
            self.missed += 1;
            return;
        }
        let item = Item {
            id: self.ids.next(Kind::Event),
            lane: match (chat, account) {
                (Some(chat), _) => Lane::Chat(chat),
                (None, Some(account)) => Lane::Account(account),
                (None, None) => Lane::App,
            },
            payload,
            began,
            allowed,
            tries: 0,
            reply,
            once: false,
            name: None,
        };
        self.queue_event(item);
    }

    /// An event that is given once, `attempt` times before by another launch or
    /// call. `reply` says what came of it, also as it is dropped here.
    pub(super) fn entry(
        &mut self,
        chat: ChatRef,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        attempt: u32,
        reply: Reply,
    ) {
        if !self.closed && !self.event_strikes.suspended {
            let item = Item {
                id: self.ids.next(Kind::Event),
                lane: Lane::Chat(chat),
                payload,
                began,
                allowed,
                tries: attempt,
                reply: Some(reply),
                once: true,
                name: None,
            };
            self.queue_event(item);
        }
    }

    /// A schedule, by the id it keeps for ever.
    #[expect(clippy::too_many_arguments, reason = "a delivery's own fields")]
    pub(super) fn due(
        &mut self,
        name: String,
        account: Option<String>,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        attempt: u32,
        reply: Reply,
    ) {
        if !self.closed && !self.due_strikes.suspended {
            self.dues.push_back(Item {
                id: self.ids.next(Kind::Due),
                lane: Lane::Due(account),
                payload,
                began,
                allowed,
                tries: attempt,
                reply: Some(reply),
                once: true,
                name: Some(name),
            });
        }
    }

    /// What became of a send of the plugin's. Only the newest is worth hearing.
    pub(super) fn changed(
        &mut self,
        chat: ChatRef,
        ticket: &str,
        payload: Value,
        allowed: Allowed,
    ) {
        let of_ticket = |item: &&mut Item| {
            item.tries == 0
                && item.payload["event"] == draft::TICKET_CHANGED
                && item.payload["ticket"]["ticket"] == ticket
        };
        match self.events.iter_mut().find(of_ticket) {
            Some(waits) => waits.payload = payload,
            None => self.event(
                Some(chat),
                None,
                payload,
                Some(lifecycle::began()),
                allowed,
                None,
            ),
        }
    }

    /// What the user confirmed in the Forward dialog, before any schedule. It
    /// is given once; `again` is the id of an earlier try. Answers the id, or
    /// none when the plugin cannot be given it.
    pub(super) fn forward(
        &mut self,
        again: Option<String>,
        account: String,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        reply: Reply,
    ) -> Option<String> {
        if self.closed || self.action_strikes.suspended {
            return None;
        }
        let id = self.ids.next(Kind::Forward);
        let tries = again.is_some().into();
        let name = again.unwrap_or_else(|| self.ids.write(id));
        self.dues.push_front(Item {
            id,
            lane: Lane::Due(Some(account)),
            payload,
            began,
            allowed,
            tries,
            reply: Some(reply),
            once: true,
            name: Some(name.clone()),
        });
        Some(name)
    }

    fn queue_event(&mut self, item: Item) {
        self.events.push_back(item);
        if self.events.len() > self.limits.queue {
            self.events.pop_front();
            if self.overflowed == 0 {
                self.says.push(Say::Line(Line::QueueFull));
            }
            self.overflowed += 1;
        }
    }

    /// Answers the `id` it will be delivered under, unless it is not.
    pub(super) fn action(
        &mut self,
        action: UiAction,
        began: Option<i64>,
        allowed: Allowed,
    ) -> Option<String> {
        if self.closed || self.action_strikes.suspended {
            let why = if self.closed {
                WhyDropped::Closed
            } else {
                WhyDropped::Suspended
            };
            self.drop_actions(1, why);
            return None;
        }
        let payload = json!(action);
        let id = self.ids.next(Kind::Action);
        self.actions.push_back(Item {
            id,
            lane: Lane::Control {
                anchor: action.anchor,
                key: action.key,
            },
            payload,
            began,
            allowed,
            tries: 0,
            reply: None,
            once: false,
            name: None,
        });
        Some(self.ids.write(id))
    }

    /// What another program asks. It is given once, and `reply` hears what came
    /// of it, also as it is dropped here. Answers the id it goes by.
    pub(super) fn serve(
        &mut self,
        kind: Kind,
        payload: Value,
        allowed: Allowed,
        reply: Reply,
    ) -> Option<String> {
        if self.closed || self.served_strikes.suspended {
            return None;
        }
        let id = self.ids.next(kind);
        self.served.push_back(Item {
            id,
            lane: Lane::Served,
            payload,
            began: Some(lifecycle::began()),
            allowed,
            tries: 0,
            reply: Some(reply),
            once: true,
            name: None,
        });
        Some(self.ids.write(id))
    }

    /// Who asked is gone: what the handler still asks the host for fails.
    pub(super) fn leave(&mut self, id: &str, now: Instant) {
        let is = |item: &Item| self.ids.write(item.id) == id;
        if let Some(at) = self.served.iter().position(is) {
            self.served.remove(at);
            return;
        }
        let mut flights = self.flights.iter();
        let Some(number) = flights
            .find(|(_, flight)| is(&flight.item))
            .map(|(number, _)| *number)
        else {
            return;
        };
        if let Some(flight) = self.flights.get_mut(&number) {
            flight.cancelled = true;
            flight.until = flight.until.or(Some(now + self.limits.deadline));
            flight.item.reply = None;
        }
        if let Phase::Running(instance) = &self.phase {
            instance.cancel_delivery(id);
        }
    }

    pub(super) fn needed(
        &mut self,
        chat: Option<ChatRef>,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
    ) {
        if self.closed || self.needed_strikes.suspended {
            return;
        }
        // What scrolled away first is the least missed.
        if self.needed.len() >= self.limits.queue {
            self.needed.pop_front();
        }
        self.needed.push_back(Item {
            id: self.ids.next(Kind::Needed),
            lane: Lane::Needed(chat),
            payload,
            began,
            allowed,
            tries: 0,
            reply: None,
            once: false,
            name: None,
        });
    }

    pub(super) fn hook(
        &mut self,
        call: u64,
        chat: ChatRef,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        reply: Reply,
    ) {
        // Otherwise `reply` says it, as it is dropped.
        if !self.closed && !self.hook_strikes.suspended {
            self.hooks.push_back(Item {
                id: self.ids.next(Kind::Hook),
                lane: Lane::Hook { chat, call },
                payload,
                began,
                allowed,
                tries: 0,
                reply: Some(reply),
                once: false,
                name: None,
            });
        }
    }

    /// Nobody waits for the answer of a hook any more.
    pub(super) fn cancel_hook(&mut self, call: u64) {
        let is = |item: &Item| matches!(item.lane, Lane::Hook { call: known, .. } if known == call);
        for queue in [&mut self.hooks_again, &mut self.hooks] {
            queue.retain(|item| !is(item));
        }
        for flight in self.flights.values_mut().filter(|flight| is(&flight.item)) {
            flight.cancelled = true;
            flight.item.payload = Value::Null;
            flight.item.reply = None;
            if let Phase::Running(instance) = &self.phase {
                instance.cancel_delivery(&self.ids.write(flight.item.id));
            }
        }
    }

    pub(super) fn cancel(
        &mut self,
        place: &Place,
        waiting: &mpsc::Sender<Infallible>,
        now: Instant,
    ) {
        self.look(now);
        let covered = |item: &Item| item.lane.is_of(place);
        let mut events = 0;
        for queue in [&mut self.again, &mut self.events] {
            let before = queue.len();
            queue.retain(|item| !covered(item));
            events += before - queue.len();
        }
        let before = self.actions.len();
        self.actions.retain(|item| !covered(item));
        let actions = before - self.actions.len();
        for queue in [
            &mut self.hooks_again,
            &mut self.hooks,
            &mut self.needed,
            &mut self.dues,
        ] {
            queue.retain(|item| !covered(item));
        }
        self.flush_overflow();
        self.dropped(Kind::Event, events, WhyDropped::Cancelled);
        self.dropped(Kind::Action, actions, WhyDropped::Cancelled);
        for flight in self.flights.values_mut() {
            if covered(&flight.item) {
                flight.cancelled = true;
                flight.until = flight.until.map(|at| at.min(now + self.limits.cancel));
                flight.item.payload = Value::Null;
                flight.waiting.push(waiting.clone());
            }
        }
        if let Phase::Running(instance) = &self.phase {
            instance.cancel(place);
        }
    }

    pub(super) fn resume(&mut self) {
        self.not_before = None;
        self.ends.clear();
        self.ready_strikes = Strikes::default();
        self.event_strikes = Strikes::default();
        self.action_strikes = Strikes::default();
        self.hook_strikes = Strikes::default();
        self.needed_strikes = Strikes::default();
        self.due_strikes = Strikes::default();
        self.served_strikes = Strikes::default();
        let missed = std::mem::take(&mut self.missed);
        self.count(Kind::Event, missed, WhyDropped::Suspended);
        self.ready_if_given_up();
    }

    pub(super) fn ready_if_given_up(&mut self) {
        if let Some(ready) = &mut self.ready
            && ready.left == 0
        {
            ready.left = READY_TRIES;
        }
    }

    pub(super) fn update(&mut self, component: Arc<dyn Component>, now: Instant) {
        if self.closed {
            return;
        }
        self.component = component;
        self.resume();
        // The old version's own try, if it is in flight, counts no more.
        let reason = match self.ready.take() {
            // The plugin never had its first one.
            Some(owed) if owed.reason == ReadyReason::Enabled => ReadyReason::Enabled,
            _ => ReadyReason::Updated,
        };
        self.ready = Some(self.owe(reason));
        self.says.push(Say::ReadyOwed(Some(reason)));
        match self.phase {
            Phase::Stopped => {}
            Phase::Starting => self.phase = Phase::Stopped,
            Phase::Running(_) => self.leave_at = Some(now + self.limits.update),
            Phase::Stopping => self.leave_at = Some(now),
        }
    }

    /// Lets go of everything. What is in flight has until `leave_at`.
    pub(super) fn close(&mut self, leave_at: Instant) {
        if self.closed {
            // A second call can only be in more of a hurry.
            self.leave_at = self.leave_at.map(|at| at.min(leave_at));
            return;
        }
        self.closed = true;
        self.leave_at = Some(leave_at);
        self.flush_overflow();
        let missed = std::mem::take(&mut self.missed);
        self.count(Kind::Event, missed, WhyDropped::Suspended);
        let events = self.clear_events();
        self.dropped(Kind::Event, events, WhyDropped::Closed);
        let actions = std::mem::take(&mut self.actions).len();
        self.dropped(Kind::Action, actions, WhyDropped::Closed);
        self.clear_hooks();
        self.needed.clear();
        self.dues.clear();
        self.served.clear();
        if matches!(self.phase, Phase::Starting) {
            self.phase = Phase::Stopped;
        }
    }

    pub(super) fn idle_limit(&self) -> Duration {
        self.limits.idle
    }

    /// Everything waits for the start, as it does for `ready`.
    pub(super) fn start_limit(&self) -> Duration {
        self.limits.ready
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(super) fn status(&self) -> Status {
        Status {
            running: matches!(self.phase, Phase::Running(_)),
            ready_given_up: self.ready.as_ref().is_some_and(|ready| ready.left == 0),
            events_suspended: self.event_strikes.suspended,
            actions_suspended: self.action_strikes.suspended,
            hooks_suspended: self.hook_strikes.suspended,
            needed_suspended: self.needed_strikes.suspended,
            due_suspended: self.due_strikes.suspended,
            served_suspended: self.served_strikes.suspended,
            missed: self.missed,
        }
    }

    /// What there is to say since the last time.
    pub(super) fn take_says(&mut self) -> Vec<Say> {
        let status = self.status();
        if status != self.shown {
            self.shown = status;
            self.says.push(Say::Wake);
        }
        std::mem::take(&mut self.says)
    }

    // What the driver asks for and reports.

    pub(super) fn step(&mut self, now: Instant) -> Step {
        self.look(now);
        let held = self.not_before.is_some_and(|at| now < at);
        let deadline = self.deadline();
        let instance = match &self.phase {
            Phase::Starting | Phase::Stopping => return self.rest(None),
            Phase::Stopped if self.closed => return Step::Done,
            Phase::Stopped => {
                if !self.has_work() {
                    return self.rest(None);
                }
                if held {
                    return self.rest(self.not_before);
                }
                self.phase = Phase::Starting;
                return Step::Start(Arc::clone(&self.component));
            }
            Phase::Running(instance) => instance,
        };
        if let Some(at) = self.leave_at {
            let at = deadline.map_or(at, |deadline| deadline.min(at));
            let done = self.flights.is_empty() && !self.ready_in_flight();
            if done || now >= at {
                instance.stop();
                self.phase = Phase::Stopping;
                return self.rest(None);
            }
            return self.rest(Some(at));
        }
        if deadline.is_some_and(|at| now >= at) {
            instance.stop();
            self.phase = Phase::Stopping;
            self.timed_out = true;
            for flight in self.flights.values_mut() {
                flight.late = flight.until.is_some_and(|at| now >= at);
            }
            return self.rest(None);
        }
        let check = deadline.map(|at| at.min(now + CHECK));
        if self.ready_in_flight() {
            return self.rest(check);
        }
        if held {
            let restart = self.not_before.filter(|_| self.has_work());
            return self.rest(restart.into_iter().chain(check).min());
        }
        if let Some(ready) = self.ready.as_mut().filter(|ready| ready.left > 0) {
            if !self.flights.is_empty() {
                return self.rest(check);
            }
            ready.until = Some(now + self.limits.ready);
            let answer = instance.dispatch(Delivery {
                kind: Kind::Ready,
                chat: None,
                call: Call {
                    id: self.ids.write(ready.id),
                    account: None,
                    attempt: ready.tries,
                    payload: json!(Ready {
                        reason: ready.reason
                    }),
                },
                // What it reads of a chat before the user clears it is not
                // filed after that.
                began: Some(lifecycle::began()),
            });
            ready.tries += 1;
            return Step::Await(ready.id, answer);
        }
        if let Some((item, alone)) = self.next_item() {
            let step = Step::Ask(item.id, Arc::clone(&item.allowed));
            self.flights.insert(
                item.id.number,
                Flight {
                    item,
                    alone,
                    cancelled: false,
                    until: None,
                    late: false,
                    waiting: Vec::new(),
                },
            );
            return step;
        }
        self.rest(check)
    }

    /// Hands over the item [`Step::Ask`] was about, unless something came in
    /// between.
    pub(super) fn asked(
        &mut self,
        id: Id,
        allowed: bool,
        now: Instant,
    ) -> Option<BoxFuture<Answer>> {
        let flight = self.flights.get_mut(&id.number)?;
        if flight.cancelled || !allowed {
            let why = if flight.cancelled {
                WhyDropped::Cancelled
            } else {
                WhyDropped::NotAllowed
            };
            self.flights.remove(&id.number);
            self.count(id.kind, 1, why);
            return None;
        }
        let (Phase::Running(instance), None) = (&self.phase, self.leave_at) else {
            let flight = self.flights.remove(&id.number)?;
            if self.closed {
                self.count(id.kind, 1, WhyDropped::Closed);
            } else {
                self.put_back(flight);
            }
            return None;
        };
        // Who asked waits as long as they like, and says so by leaving.
        if !matches!(id.kind, Kind::Http | Kind::Cli) {
            flight.until = Some(now + self.limits.deadline);
        }
        let item = &mut flight.item;
        let chat = item.lane.chat();
        let payload = match id.kind {
            Kind::Event | Kind::Hook => item.payload.clone(),
            // Never tried again.
            _ => item.payload.take(),
        };
        let attempt = item.tries;
        item.tries += 1;
        Some(instance.dispatch(Delivery {
            kind: id.kind,
            call: Call {
                id: match &item.name {
                    Some(name) => name.clone(),
                    None => self.ids.write(id),
                },
                account: item.lane.account(),
                attempt,
                payload,
            },
            chat,
            began: item.began,
        }))
    }

    pub(super) fn started(&mut self, instance: Arc<dyn Instance>) {
        self.answered = None;
        if matches!(self.phase, Phase::Starting) {
            self.phase = Phase::Running(instance);
        } else {
            // An update or a close came as it was being handed over.
            instance.stop();
            self.phase = Phase::Stopping;
        }
    }

    /// Not the fault of any delivery, so each kind that waited is charged
    /// once. That ends the tries of a component that never starts.
    pub(super) fn start_failed(&mut self, why: Why, now: Instant) {
        if !matches!(self.phase, Phase::Starting) {
            return;
        }
        self.phase = Phase::Stopped;
        self.delay_restart(why, now);
        if self.ready.as_ref().is_some_and(|ready| ready.left > 0) {
            self.ready_failed(now);
            return;
        }
        let actions = std::mem::take(&mut self.actions).len() as u64;
        if actions > 0 {
            self.drop_actions(actions, WhyDropped::Failed);
            self.strike(Kind::Action, now);
        }
        let (once, events): (VecDeque<_>, _) = std::mem::take(&mut self.events)
            .into_iter()
            .partition(|item| item.once);
        self.events = events;
        once.into_iter().for_each(Item::fail);
        if !self.events.is_empty() || !self.again.is_empty() {
            self.strike(Kind::Event, now);
        }
        if !self.dues.is_empty() {
            let dues = std::mem::take(&mut self.dues);
            for kind in [Kind::Due, Kind::Forward] {
                if dues.iter().any(|item| item.id.kind == kind) {
                    self.strike(kind, now);
                }
            }
            dues.into_iter().for_each(Item::fail);
        }
        let served = std::mem::take(&mut self.served);
        if let Some(first) = served.front() {
            let kind = first.id.kind;
            served.into_iter().for_each(Item::fail);
            self.strike(kind, now);
        }
        if !self.hooks.is_empty() || !self.hooks_again.is_empty() {
            self.strike(Kind::Hook, now);
        }
        if !self.needed.is_empty() {
            self.needed.clear();
            self.strike(Kind::Needed, now);
        }
    }

    pub(super) fn answered(&mut self, id: Id, answer: Answer, now: Instant) {
        // Without an answer the instance has ended, which comes next.
        let Some(answer) = answer else { return };
        self.answered = Some(id);
        if let Err(error) = &answer {
            self.says.push(Say::Line(Line::Refused {
                kind: id.kind,
                code: code(error),
            }));
            if id.kind == Kind::Action {
                self.says.push(Say::Toast(Toast::ActionLost));
            }
        }
        if id.kind != Kind::Ready {
            let flight = self.flights.remove(&id.number);
            if let Some(reply) = flight.and_then(|flight| flight.item.reply) {
                reply.say(answer);
            }
            return;
        }
        // An update may have put another in its place.
        let Some(ready) = self.ready.as_mut().filter(|ready| ready.id == id) else {
            return;
        };
        if answer.is_ok() {
            self.ready = None;
            self.says.push(Say::ReadyOwed(None));
            return;
        }
        ready.until = None;
        ready.left -= 1;
        if ready.left == 0 {
            self.says.push(Say::Line(Line::ReadyGivenUp));
        } else {
            self.not_before = Some(now + self.limits.delays[0]);
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Running(_))
            && self.leave_at.is_none()
            && self.flights.is_empty()
            && !self.ready_in_flight()
            && !self.has_work()
    }

    pub(super) fn stop_if_idle(&mut self) {
        if self.is_idle()
            && let Phase::Running(instance) = &self.phase
        {
            instance.stop();
            self.phase = Phase::Stopping;
        }
    }

    /// The instance is gone, and every answer it gave has been reported.
    pub(super) fn ended(&mut self, end: End, now: Instant) {
        let phase = std::mem::replace(&mut self.phase, Phase::Stopped);
        let timed_out = std::mem::take(&mut self.timed_out);
        if self.closed {
            for flight in std::mem::take(&mut self.flights).into_values() {
                let why = if flight.cancelled {
                    WhyDropped::Cancelled
                } else {
                    WhyDropped::Closed
                };
                self.count(flight.item.id.kind, 1, why);
            }
            return;
        }
        if self.leave_at.take().is_some() {
            self.updated();
            return;
        }
        if self.ready_in_flight() {
            let why = if timed_out { Why::NoAnswer } else { end.why };
            self.delay_restart(why, now);
            self.ready_failed(now);
            return;
        }
        if timed_out {
            self.gave_no_answer(now);
            return;
        }
        // Otherwise it was stopped, being idle.
        if !matches!(phase, Phase::Stopping) {
            self.failed(end, now);
        }
    }

    // The rules behind them.

    fn owe(&self, reason: ReadyReason) -> Owed {
        Owed {
            id: self.ids.next(Kind::Ready),
            reason,
            tries: 0,
            left: READY_TRIES,
            until: None,
        }
    }

    /// Gives the deliveries in flight back the time the machine slept.
    fn look(&mut self, now: Instant) {
        let before = self.looked.replace(now).unwrap_or(now);
        let slept = now.duration_since(before).saturating_sub(CHECK);
        // Less is a busy machine.
        if slept < Duration::from_secs(5) {
            return;
        }
        let flights = self.flights.values_mut().map(|flight| &mut flight.until);
        let ready = self.ready.as_mut().map(|ready| &mut ready.until);
        for until in flights.chain(ready).flatten() {
            *until += slept;
        }
    }

    /// The first of what is in flight.
    fn deadline(&self) -> Option<Instant> {
        let flights = self.flights.values().filter_map(|flight| flight.until);
        let ready = self.ready.as_ref().and_then(|ready| ready.until);
        flights.chain(ready).min()
    }

    fn ready_in_flight(&self) -> bool {
        self.ready.as_ref().is_some_and(|r| r.until.is_some())
    }

    /// Whether something waits that would be given if it could be.
    fn has_work(&self) -> bool {
        self.ready.as_ref().is_some_and(|ready| ready.left > 0)
            || !self.actions.is_empty()
            || !self.again.is_empty()
            || !self.events.is_empty()
            || !self.hooks_again.is_empty()
            || !self.hooks.is_empty()
            || !self.needed.is_empty()
            || !self.dues.is_empty()
            || !self.served.is_empty()
    }

    fn rest(&self, until: Option<Instant>) -> Step {
        let idle = match &self.phase {
            Phase::Running(instance) if self.is_idle() => Some(Arc::clone(instance)),
            _ => None,
        };
        Step::Rest(Rest {
            starting: matches!(self.phase, Phase::Starting),
            until,
            idle,
        })
    }

    /// The oldest that can go now, and whether it must go without another
    /// event beside it.
    fn next_item(&mut self) -> Option<(Item, bool)> {
        fn busy(flights: &BTreeMap<u64, Flight>, item: &Item) -> bool {
            let mut flights = flights.values();
            flights.any(|flight| flight.item.lane == item.lane)
        }
        let free = |item: &Item| !busy(&self.flights, item);
        if let Some(at) = self.actions.iter().position(free) {
            return Some((self.actions.remove(at)?, false));
        }
        if let Some(hook) = self.next_hook() {
            return Some(hook);
        }
        if let Some(asked) = self.served.pop_front() {
            return Some((asked, false));
        }
        let of_needed = |flight: &&Flight| flight.item.id.kind == Kind::Needed;
        if !self.needed.is_empty()
            && self.flights.values().filter(of_needed).count() < self.limits.chats
        {
            return Some((self.needed.pop_front()?, false));
        }
        let of_dues = |flight: &&Flight| flight.item.id.kind == Kind::Due;
        if self.dues.front().is_some_and(|next| {
            next.id.kind == Kind::Forward
                || self.flights.values().filter(of_dues).count() < self.limits.chats
        }) {
            return Some((self.dues.pop_front()?, false));
        }
        let mut events = 0;
        for flight in self.flights.values() {
            if flight.item.id.kind == Kind::Event {
                if flight.alone {
                    return None;
                }
                events += 1;
            }
        }
        if !self.again.is_empty() {
            if events > 0 {
                return None;
            }
            return Some((self.again.pop_front()?, true));
        }
        if events >= self.limits.chats {
            return None;
        }
        let free = |item: &Item| !busy(&self.flights, item);
        let at = self.events.iter().position(free)?;
        self.flush_overflow();
        Some((self.events.remove(at)?, false))
    }

    /// As for events, but no event holds one up: the user waits for it.
    fn next_hook(&mut self) -> Option<(Item, bool)> {
        let mut hooks = 0;
        for flight in self.flights.values() {
            if flight.item.id.kind == Kind::Hook && !flight.cancelled {
                if flight.alone {
                    return None;
                }
                hooks += 1;
            }
        }
        if !self.hooks_again.is_empty() {
            return (hooks == 0)
                .then(|| self.hooks_again.pop_front())
                .flatten()
                .map(|item| (item, true));
        }
        if hooks >= self.limits.hooks {
            return None;
        }
        Some((self.hooks.pop_front()?, false))
    }

    /// To where it was taken from, as nothing older of its lane waits.
    fn put_back(&mut self, flight: Flight) {
        let queue = match flight.item.id.kind {
            Kind::Action => &mut self.actions,
            Kind::Hook if flight.alone => &mut self.hooks_again,
            Kind::Hook => &mut self.hooks,
            Kind::Needed => &mut self.needed,
            Kind::Due | Kind::Forward => &mut self.dues,
            Kind::Http | Kind::Cli => &mut self.served,
            _ if flight.alone => &mut self.again,
            _ => &mut self.events,
        };
        queue.push_front(flight.item);
    }

    /// The old version is gone. Its events go to the new one, which starts
    /// with a clean slate.
    fn updated(&mut self) {
        for flight in std::mem::take(&mut self.flights).into_values().rev() {
            let kind = flight.item.id.kind;
            if flight.cancelled {
                self.count(kind, 1, WhyDropped::Cancelled);
            } else if kind == Kind::Action {
                self.drop_actions(1, WhyDropped::Updated);
            } else if flight.item.once {
                self.count(kind, 1, WhyDropped::Updated);
            } else {
                self.put_back(flight);
            }
        }
    }

    /// An instance ended by itself, with no `ready` in flight.
    fn failed(&mut self, end: End, now: Instant) {
        self.delay_restart(end.why, now);
        let flights = std::mem::take(&mut self.flights);
        let named = end.culprit.as_ref().and_then(|text| {
            let mut items = flights.values().map(|flight| &flight.item);
            items.find(|item| item.name.as_ref() == Some(text))
        });
        let named = named.map(|item| item.id);
        let read = || end.culprit.as_ref().and_then(|text| self.ids.read(text));
        let blamed = named.or_else(read).or({
            let mut alone = flights.values().map(|flight| flight.item.id);
            match (alone.next(), alone.next()) {
                (Some(only), None) => Some(only),
                (None, _) => self.answered,
                _ => None,
            }
        });
        // One that answered and left a task behind is charged as well.
        let mut charged = blamed.map(|id| id.kind);
        for flight in flights.into_values().rev() {
            let id = flight.item.id;
            let blamed = blamed == Some(id);
            if flight.cancelled {
                self.count(id.kind, 1, WhyDropped::Cancelled);
                if blamed {
                    charged = None;
                }
            } else if id.kind == Kind::Action {
                self.drop_actions(1, WhyDropped::Failed);
            } else if flight.item.once {
                self.count(id.kind, 1, WhyDropped::Failed);
                // Whoever sent it counts what an event of these costs.
                if blamed && id.kind == Kind::Event {
                    charged = None;
                }
                flight.item.fail();
            } else if id.kind == Kind::Needed || (blamed && flight.alone) {
                self.count(id.kind, 1, WhyDropped::Failed);
            } else {
                if blamed {
                    charged = None;
                }
                let again = match id.kind {
                    Kind::Hook => &mut self.hooks_again,
                    _ => &mut self.again,
                };
                again.push_front(flight.item);
            }
        }
        self.owe_restarted();
        if let Some(kind) = charged {
            self.strike(kind, now);
        }
    }

    /// The instance was stopped over deliveries that were not answered in
    /// time. Who is to blame is known, so the other events just go again.
    /// Several that were late together count as one failure: they are one
    /// outage more often than many faults.
    fn gave_no_answer(&mut self, now: Instant) {
        self.delay_restart(Why::NoAnswer, now);
        let mut charged = Vec::new();
        for flight in std::mem::take(&mut self.flights).into_values().rev() {
            let kind = flight.item.id.kind;
            if flight.cancelled {
                self.count(kind, 1, WhyDropped::Cancelled);
                continue;
            }
            let counts = kind != Kind::Event || !flight.item.once;
            if flight.late && counts && !charged.contains(&kind) {
                charged.push(kind);
            }
            let why = if flight.late {
                WhyDropped::NoAnswer
            } else {
                WhyDropped::Failed
            };
            if kind == Kind::Action {
                self.drop_actions(1, why);
            } else if flight.item.once {
                self.count(kind, 1, why);
                flight.item.fail();
            } else if flight.late {
                self.count(kind, 1, why);
            } else {
                self.put_back(flight);
            }
        }
        self.owe_restarted();
        for kind in charged {
            self.strike_after(kind, self.limits.deadline, now);
        }
    }

    pub(super) fn owe_restarted(&mut self) {
        if self.ready.is_none() && !self.closed {
            self.ready = Some(self.owe(ReadyReason::Restarted));
            self.says.push(Say::ReadyOwed(Some(ReadyReason::Restarted)));
        }
    }

    fn ready_failed(&mut self, now: Instant) {
        let Some(ready) = &mut self.ready else { return };
        ready.until = None;
        ready.left = ready.left.saturating_sub(1);
        if ready.left == 0 {
            self.says.push(Say::Line(Line::ReadyGivenUp));
            self.strike(Kind::Ready, now);
        }
    }

    fn delay_restart(&mut self, why: Why, now: Instant) {
        forget_old(&mut self.ends, now, &self.limits);
        let delays = &self.limits.delays;
        let restart_in = delays[self.ends.len().min(delays.len() - 1)];
        self.ends.push_back(now);
        self.not_before = Some(now + restart_in);
        self.says.push(Say::Line(Line::Ended { why, restart_in }));
    }

    /// Counts a failed delivery, and suspends its kind when it is one too
    /// many.
    fn strike(&mut self, kind: Kind, now: Instant) {
        self.strike_after(kind, Duration::ZERO, now);
    }

    /// `hung` is how long the delivery hung before it failed. That is not
    /// time without a failure: otherwise one hang after another would never
    /// be too many within the window.
    fn strike_after(&mut self, kind: Kind, hung: Duration, now: Instant) {
        let strikes = match kind {
            Kind::Ready => &mut self.ready_strikes,
            Kind::Event => &mut self.event_strikes,
            // Both are the user's clicks.
            Kind::Action | Kind::Forward => &mut self.action_strikes,
            Kind::Hook => &mut self.hook_strikes,
            Kind::Needed => &mut self.needed_strikes,
            Kind::Due => &mut self.due_strikes,
            Kind::Http | Kind::Cli => &mut self.served_strikes,
        };
        if strikes.suspended {
            return;
        }
        for at in &mut strikes.at {
            *at = (*at + hung).min(now);
        }
        forget_old(&mut strikes.at, now, &self.limits);
        strikes.at.push_back(now);
        if strikes.at.len() < self.limits.strikes {
            return;
        }
        strikes.suspended = true;
        self.says.push(Say::Line(Line::Suspended(kind)));
        self.says.push(Say::Toast(Toast::Suspended(kind)));
        match kind {
            Kind::Ready => {
                if let Some(ready) = &mut self.ready {
                    ready.left = 0;
                }
            }
            Kind::Event => {
                self.flush_overflow();
                // Their content must not wait here for a Resume.
                let waiting = self.clear_events();
                self.dropped(Kind::Event, waiting, WhyDropped::Suspended);
            }
            Kind::Action | Kind::Forward => {
                let waiting = std::mem::take(&mut self.actions).len() as u64;
                if waiting > 0 {
                    self.drop_actions(waiting, WhyDropped::Suspended);
                }
            }
            Kind::Hook => self.clear_hooks(),
            Kind::Needed => self.needed.clear(),
            Kind::Due => self.dues.retain(|item| item.id.kind != Kind::Due),
            Kind::Http | Kind::Cli => self.served.clear(),
        }
    }

    /// Each says that it has no answer, and whoever waits decides.
    fn clear_hooks(&mut self) {
        self.hooks_again.clear();
        self.hooks.clear();
    }

    fn clear_events(&mut self) -> usize {
        std::mem::take(&mut self.again).len() + std::mem::take(&mut self.events).len()
    }

    fn flush_overflow(&mut self) {
        let overflowed = std::mem::take(&mut self.overflowed);
        self.count(Kind::Event, overflowed, WhyDropped::QueueFull);
    }

    /// The user asked for these, so the log is not enough.
    fn drop_actions(&mut self, count: u64, why: WhyDropped) {
        self.count(Kind::Action, count, why);
        self.says.push(Say::Toast(Toast::ActionLost));
    }

    fn dropped(&mut self, kind: Kind, count: usize, why: WhyDropped) {
        self.count(kind, count as u64, why);
    }

    fn count(&mut self, kind: Kind, count: u64, why: WhyDropped) {
        if count > 0 {
            self.says
                .push(Say::Line(Line::Dropped { kind, count, why }));
        }
    }
}

fn forget_old(times: &mut VecDeque<Instant>, now: Instant, limits: &Limits) {
    while times
        .front()
        .is_some_and(|at| now.duration_since(*at) >= limits.window)
    {
        times.pop_front();
    }
}

/// The code of a plugin's error, if it looks like one: it is the plugin's
/// text, and could hold anything.
fn code(error: &Error) -> String {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte == b'-';
    if error.code.len() <= 40 && error.code.bytes().all(plain) {
        error.code.clone()
    } else {
        "an unknown error".to_owned()
    }
}
