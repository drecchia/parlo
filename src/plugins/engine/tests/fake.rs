//! A plugin whose every move is scripted, and a record of all that happened
//! that refuses what must never happen.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};
use tokio::time::sleep;

use crate::plugins::engine::*;
use crate::plugins::types::{ChatRef, Error, ReadyReason, UiAction, UiKey};

pub const PLUGIN: &str = "test.plugin";

/// What the plugin does with a delivery.
#[derive(Clone, Debug)]
pub enum Act {
    Answer(Duration),
    Refuse(Duration),
    /// Traps after a while, and the instance can say whose fault it was, or
    /// cannot.
    Trap(Duration, bool),
    /// Answers at once and leaves a task behind that ends.
    Work(Duration),
    /// Answers at once and leaves a task behind that traps.
    TrapLater(Duration, bool),
    /// Waits for the host until it is cancelled.
    Hang,
    /// Never answers, cancelled or not.
    Stuck,
    /// Keeps the thread it runs on.
    Hold(Duration),
}

pub type Script = Arc<dyn Fn(&Delivery) -> Act + Send + Sync>;

pub struct Fake {
    pub world: Arc<World>,
    pub version: u32,
    pub start: Box<dyn Fn() -> (Duration, bool) + Send + Sync>,
    pub script: Script,
    /// Never ends when it is told to.
    pub deaf: bool,
    /// From an answer until the engine hears of it.
    pub lag: Duration,
}

#[derive(Clone, Debug)]
pub struct Given {
    pub kind: Kind,
    pub id: String,
    pub attempt: u32,
    pub version: u32,
    pub payload: Value,
}

/// Everything that happened, in order.
#[derive(Default)]
pub struct World(Mutex<Record>);

#[derive(Default)]
pub struct Record {
    pub given: Vec<Given>,
    pub lines: Vec<Line>,
    pub toasts: Vec<Toast>,
    pub owed: Vec<Option<ReadyReason>>,
    pub starts: usize,
    pub alive: usize,
    pub cancelled: Vec<Place>,
    /// In flight now, with its lane.
    pub flying: HashMap<String, (Kind, String)>,
    pub most_events_at_once: usize,
    /// Ids that were answered.
    pub answered: HashSet<String>,
    /// Events that were in flight when an instance trapped, and its version:
    /// a new one starts with a clean slate.
    pub suspects: HashMap<String, u32>,
    /// The number of the last delivery of each lane.
    last: HashMap<String, (u64, String)>,
    /// Deliveries numbered below this must not come any more.
    pub forbidden: HashSet<u64>,
}

impl World {
    /// A check that fails does so on the plugin's task, and poisons this for
    /// the test.
    pub fn read(&self) -> MutexGuard<'_, Record> {
        self.0.lock().unwrap()
    }

    /// Also while a failed test unwinds and drops its engine.
    fn write(&self) -> MutexGuard<'_, Record> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Record {
    fn give(&mut self, version: u32, delivery: &Delivery) {
        let call = &delivery.call;
        let number = call.payload["n"]
            .as_u64()
            .or_else(|| call.payload["action"].as_str()?.parse().ok());
        assert!(
            !self.answered.contains(&call.id),
            "given after it succeeded"
        );
        assert!(!self.flying.contains_key(&call.id), "given twice at once");
        // The number doubles as what came with it, which no try may change.
        if delivery.kind == Kind::Ready {
            assert!(
                delivery.began.is_some(),
                "what is cleared since would come back"
            );
        } else {
            assert_eq!(delivery.began, number.map(|number| number as i64));
        }
        assert!(
            !self.flying.values().any(|(kind, _)| *kind == Kind::Ready),
            "something beside ready"
        );
        let lane = match delivery.kind {
            Kind::Ready => {
                assert!(self.flying.is_empty(), "ready beside something");
                "ready".to_owned()
            }
            Kind::Event => format!("{:?}", delivery.chat.as_ref().unwrap()),
            Kind::Action => format!("{}{}", call.payload["anchor"], call.payload["key"]),
            Kind::Hook | Kind::Needed | Kind::Due | Kind::Forward | Kind::Http | Kind::Cli => {
                call.id.clone()
            }
        };
        if delivery.kind == Kind::Action {
            assert_eq!(call.attempt, 0, "an action was replayed");
        }
        assert!(
            !self.flying.values().any(|(_, other)| *other == lane),
            "two at once in a lane"
        );
        if let Some(number) = number {
            assert!(!self.forbidden.contains(&number), "given after a cancel");
            if let Some((last, id)) = self.last.get(&lane) {
                assert!(
                    number > *last || (number == *last && *id == call.id),
                    "out of order"
                );
            }
            self.last.insert(lane.clone(), (number, call.id.clone()));
        }
        self.flying.insert(call.id.clone(), (delivery.kind, lane));
        let events = || {
            let flying = self.flying.iter();
            flying.filter(|(_, (kind, _))| *kind == Kind::Event)
        };
        let count = events().count();
        if delivery.kind == Kind::Event {
            assert!(
                count == 1 || !events().any(|(id, _)| self.suspects.get(id) == Some(&version)),
                "a suspect is not alone"
            );
        }
        self.most_events_at_once = self.most_events_at_once.max(count);
        self.given.push(Given {
            kind: delivery.kind,
            id: call.id.clone(),
            attempt: call.attempt,
            version,
            payload: call.payload.clone(),
        });
    }

    /// The numbers of the events given, each try of them.
    pub fn events(&self) -> Vec<u64> {
        let given = self.given.iter().filter(|given| given.kind == Kind::Event);
        given
            .map(|given| given.payload["n"].as_u64().unwrap())
            .collect()
    }

    pub fn actions(&self) -> Vec<u64> {
        let given = self.given.iter().filter(|given| given.kind == Kind::Action);
        given
            .map(|given| given.payload["action"].as_str().unwrap().parse().unwrap())
            .collect()
    }

    /// The reasons of every `ready`, each try of them.
    pub fn readies(&self) -> Vec<String> {
        let given = self.given.iter().filter(|given| given.kind == Kind::Ready);
        given
            .map(|given| given.payload["reason"].as_str().unwrap().to_owned())
            .collect()
    }

    pub fn dropped(&self, of: Kind) -> u64 {
        self.lines
            .iter()
            .map(|line| match line {
                Line::Dropped { kind, count, .. } if *kind == of => *count,
                _ => 0,
            })
            .sum()
    }

    pub fn dropped_as(&self, reason: WhyDropped) -> u64 {
        self.lines
            .iter()
            .map(|line| match line {
                Line::Dropped { count, why, .. } if *why == reason => *count,
                _ => 0,
            })
            .sum()
    }
}

impl Outside for World {
    fn toast(&self, plugin: &str, toast: Toast) {
        assert_eq!(plugin, PLUGIN);
        self.write().toasts.push(toast);
    }

    fn log(&self, _: &str, line: &Line) {
        self.write().lines.push(line.clone());
    }

    fn ready_owed(&self, _: &str, reason: Option<ReadyReason>) {
        self.write().owed.push(reason);
    }

    fn wake(&self) {}
}

impl Component for Fake {
    fn start(&self) -> BoxFuture<Result<Arc<dyn Instance>, Why>> {
        let (takes, works) = (self.start)();
        self.world.read().starts += 1;
        let running = Running {
            world: Arc::clone(&self.world),
            script: Arc::clone(&self.script),
            version: self.version,
            deaf: self.deaf,
            lag: self.lag,
            waiting: Mutex::default(),
            ended: watch::Sender::new(None),
            tasks: watch::Sender::new(0),
        };
        Box::pin(async move {
            sleep(takes).await;
            if !works {
                return Err(Why::Trapped("it does not link".to_owned()));
            }
            {
                let mut record = running.world.read();
                assert_eq!(record.alive, 0, "two instances at once");
                record.alive = 1;
            }
            let instance: Arc<dyn Instance> = Arc::new(FakeInstance(Arc::new(running)));
            Ok(instance)
        })
    }
}

struct Waiting {
    id: String,
    chat: Option<ChatRef>,
    answer: oneshot::Sender<Result<String, Error>>,
    hangs: bool,
}

struct Running {
    world: Arc<World>,
    script: Script,
    version: u32,
    deaf: bool,
    lag: Duration,
    waiting: Mutex<Vec<Waiting>>,
    ended: watch::Sender<Option<End>>,
    tasks: watch::Sender<usize>,
}

struct FakeInstance(Arc<Running>);

impl Running {
    fn answer(&self, id: &str, answer: Result<String, Error>) {
        let mut waiting = self.waiting.lock().unwrap();
        if let Some(at) = waiting.iter().position(|waiting| waiting.id == id) {
            let mut record = self.world.read();
            record.flying.remove(id);
            record.suspects.remove(id);
            if answer.is_ok() || !id.starts_with("ready") {
                record.answered.insert(id.to_owned());
            }
            let _ = waiting.remove(at).answer.send(answer);
        }
    }

    fn end(&self, why: Why, culprit: Option<String>) {
        if self.ended.borrow().is_some() {
            return;
        }
        {
            let mut record = self.world.write();
            record.alive = 0;
            let flying = std::mem::take(&mut record.flying);
            if why != Why::Stopped {
                let events = flying.into_iter().filter(|(_, it)| it.0 == Kind::Event);
                record
                    .suspects
                    .extend(events.map(|(id, _)| (id, self.version)));
            }
        }
        self.ended.send_replace(Some(End { why, culprit }));
        self.waiting.lock().unwrap().clear();
    }
}

impl Instance for FakeInstance {
    fn dispatch(&self, delivery: Delivery) -> BoxFuture<Answer> {
        let (answer, told) = oneshot::channel();
        let running = Arc::clone(&self.0);
        if running.ended.borrow().is_some() {
            return Box::pin(async { None });
        }
        running.world.read().give(running.version, &delivery);
        let act = (running.script)(&delivery);
        let id = delivery.call.id;
        running.waiting.lock().unwrap().push(Waiting {
            id: id.clone(),
            chat: delivery.chat,
            answer,
            hangs: matches!(act, Act::Hang),
        });
        tokio::spawn(async move {
            let trap = |known: bool| {
                let why = Why::Trapped("unreachable".to_owned());
                running.end(why, known.then(|| id.clone()));
            };
            match act {
                Act::Answer(after) => {
                    sleep(after).await;
                    running.answer(&id, Ok(String::new()));
                }
                Act::Refuse(after) => {
                    sleep(after).await;
                    running.answer(&id, Err(Error::new("offline", "no network")));
                }
                Act::Trap(after, known) => {
                    sleep(after).await;
                    trap(known);
                }
                Act::Work(lasts) => {
                    running.tasks.send_modify(|tasks| *tasks += 1);
                    running.answer(&id, Ok(String::new()));
                    sleep(lasts).await;
                    running.tasks.send_modify(|tasks| *tasks -= 1);
                }
                Act::TrapLater(after, known) => {
                    running.tasks.send_modify(|tasks| *tasks += 1);
                    running.answer(&id, Ok(String::new()));
                    sleep(after).await;
                    trap(known);
                }
                Act::Hang | Act::Stuck => {}
                Act::Hold(time) => std::thread::sleep(time),
            }
        });
        let lag = self.0.lag;
        Box::pin(async move {
            let answer = told.await.ok();
            if !lag.is_zero() {
                sleep(lag).await;
            }
            answer
        })
    }

    fn cancel_delivery(&self, id: &str) {
        self.0.answer(id, Err(Error::new("cancelled", "")));
    }

    fn cancel(&self, place: &Place) {
        self.0.world.read().cancelled.push(place.clone());
        let hanging: Vec<String> = {
            let waiting = self.0.waiting.lock().unwrap();
            let covered = waiting
                .iter()
                .filter(|waiting| waiting.hangs && place.covers(waiting.chat.as_ref()));
            covered.map(|waiting| waiting.id.clone()).collect()
        };
        for id in hanging {
            self.0.answer(&id, Err(Error::new("gone", "")));
        }
    }

    fn stop(&self) {
        if !self.0.deaf {
            self.0.end(Why::Stopped, None);
        }
    }

    fn ended(&self) -> BoxFuture<End> {
        let running = Arc::clone(&self.0);
        Box::pin(async move {
            let mut ended = running.ended.subscribe();
            let end = ended.wait_for(Option::is_some).await;
            end.unwrap().clone().unwrap()
        })
    }

    fn idle(&self, long: Duration) -> BoxFuture<()> {
        let mut tasks = self.0.tasks.subscribe();
        Box::pin(async move {
            // The instance may go first.
            let _ = tasks.wait_for(|tasks| *tasks == 0).await;
            sleep(long).await;
        })
    }
}

/// An engine, and what became of what it was given.
pub struct Rig {
    pub engine: Engine,
    pub world: Arc<World>,
}

impl Rig {
    pub fn new(limits: Limits) -> Self {
        let world = Arc::new(World::default());
        let runtime = tokio::runtime::Handle::current();
        let engine = Engine::on(runtime, limits, Arc::clone(&world) as Arc<dyn Outside>);
        Self { engine, world }
    }

    /// Enabled earlier, its `ready` handled: starts at the first delivery.
    pub fn enabled(script: impl Fn(&Delivery) -> Act + Send + Sync + 'static) -> Self {
        let rig = Self::new(Limits::default());
        rig.enable(None, script);
        rig
    }

    pub fn component(
        &self,
        version: u32,
        script: impl Fn(&Delivery) -> Act + Send + Sync + 'static,
    ) -> Fake {
        Fake {
            world: Arc::clone(&self.world),
            version,
            start: Box::new(|| (Duration::ZERO, true)),
            script: Arc::new(script),
            deaf: false,
            lag: Duration::ZERO,
        }
    }

    pub fn enable(
        &self,
        owed: Option<ReadyReason>,
        script: impl Fn(&Delivery) -> Act + Send + Sync + 'static,
    ) {
        let component = self.component(1, script);
        self.engine
            .enable(PLUGIN, Arc::new(component), owed)
            .unwrap();
    }

    pub fn event(&self, chat: &str, number: u64) {
        self.event_if(chat, number, Arc::new(|| true));
    }

    pub fn event_if(&self, chat: &str, number: u64, allowed: Allowed) {
        let payload = json!({ "n": number });
        let began = Some(number as i64);
        self.engine
            .event(PLUGIN, Some(place(chat)), payload, began, allowed, None);
    }

    pub fn action(&self, chat: &str, number: u64) {
        let action = UiAction {
            anchor: "chat-menu".to_owned(),
            key: UiKey::Chat(place(chat)),
            action: number.to_string(),
            values: Default::default(),
        };
        let began = Some(number as i64);
        self.engine.action(PLUGIN, action, began, Arc::new(|| true));
    }

    pub fn status(&self) -> Status {
        self.engine.status(PLUGIN).expect("it is enabled")
    }
}

/// `"1/family"` is the chat `family` of the account `1`.
pub fn place(chat: &str) -> ChatRef {
    let (account, chat) = chat.split_once('/').unwrap();
    ChatRef {
        account: account.to_owned(),
        chat: chat.to_owned(),
    }
}

/// The number a test gave the event or action.
pub fn number(delivery: &Delivery) -> Option<u64> {
    let payload = &delivery.call.payload;
    payload["n"]
        .as_u64()
        .or_else(|| payload["action"].as_str()?.parse().ok())
}

pub fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

pub fn quick() -> Act {
    Act::Answer(Duration::from_millis(10))
}
