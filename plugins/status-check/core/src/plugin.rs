//! What happens at each delivery.
//!
//! All that matters is in records, since an instance can end at any `.await`:
//! the moment of the next round, each service's health, which chats have a
//! band, and which are being told of a problem.

use std::collections::BTreeMap;

use futures_util::future::join_all;
use futures_util::lock::Mutex;
use parlo_plugin_types::{
    AccountState, ChatRef, Choices, CompareAndSet, Error, Event, How, Keep, Menu, MenuItem, Needed,
    Node, Op, Open, Owner, Query, Record, RecordRef, Schedule, ScheduleDue, SetTree, SettingRef,
    SettingsChanged, Star, Toast, Tone, Tree, UiAction, UiKey, code, draft,
};
use parlo_plugin_types::{Label, Ready};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::health::{DAY, Health, MINUTE, Moment, Network, State};
use crate::host::{Answer, Host};
use crate::service::{SERVICES, Seen, Service};
use crate::texts::{self, Length};
use crate::view::{self, Back, Seat};

const CHECKING: &str = "checking";
const INTERVAL: &str = "interval";
const HERE: &str = "services-here";
const PROBLEM_TEXT: &str = "problem-text";
const BACK_TEXT: &str = "back-text";

/// The schedule, and the record beside it.
const ROUND: &str = "round";
/// Before the id of a service: its [`Health`].
const SERVICE: &str = "service/";
/// Of a chat: it has a band.
const SHOWN: &str = "shown";
/// Of a chat: [`Told`].
const TOLD: &str = "told";

/// After a change in Settings: several fields are often changed in a row.
const SOON: i64 = 5_000;
/// The least between two rounds, however often the user asks.
const BREATH: i64 = 10_000;
/// More than any request may take. A round that took longer slept.
const LONGEST_ROUND: i64 = 2 * MINUTE;
/// Notices of one round that a service is back; the bands say it too.
const MOST_TOASTS: usize = 3;

/// When the services were asked, and when they are asked next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Round {
    at: i64,
    next: i64,
}

/// What a chat was being told of.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Told {
    /// By the service's id.
    problems: BTreeMap<String, Problem>,
    /// What was last put in the message box: a second click changes it instead
    /// of adding it again. Only when it is all there is: what the user typed
    /// before or after it is never told, so then the text comes once more.
    text: String,
}

/// Its moments are kept here, since those of a [`Health`] begin again after
/// each time without data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Problem {
    /// None once the clock was set back: its moments are then of another time
    /// than what comes after.
    began: Option<Moment>,
    /// Set once, by the round that found it over.
    over: Option<Moment>,
}

/// What the user asked for.
struct Setup {
    on: bool,
    interval: i64,
    services: Vec<Service>,
}

impl Setup {
    /// Further away than any moment the plugin sets: the clock was set back,
    /// and Parlo would wait for the old one.
    fn is_too_far(&self, next: i64, now: i64) -> bool {
        next > now + self.interval + SOON
    }

    fn is_checked(&self) -> bool {
        self.on && !self.services.is_empty()
    }

    /// How old a check may be before it says nothing about now.
    fn longest(&self) -> i64 {
        3 * self.interval + 2 * MINUTE
    }
}

pub struct StatusCheck<H> {
    pub host: H,
    /// Held for a whole round, and while Settings change what it reads, so
    /// that services are never asked twice at once.
    work: Mutex<()>,
    /// Held from reading the records to the tree made of them, so that an
    /// older one never comes last.
    drawing: Mutex<()>,
}

fn app(key: impl Into<String>) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::default(),
        key: key.into(),
    }
}

fn of(chat: &ChatRef, key: &str) -> RecordRef {
    RecordRef::new(Owner::Chat(chat.clone()), key)
}

fn put(at: RecordRef, value: &impl Serialize) -> Op {
    Op::Put(Record::new(at, json!(value)))
}

/// A record or setting that cannot be read, of another version, is none.
fn read<T: DeserializeOwned>(value: Option<Value>) -> Option<T> {
    serde_json::from_value(value?).ok()
}

/// The problems a chat was told of that are over, with their end and length.
fn back<'a>(told: &'a Told, here: &'a [Seat]) -> impl Iterator<Item = (&'a Seat, Moment, Length)> {
    here.iter().filter_map(|seat| {
        let problem = told.problems.get(&seat.service.id)?;
        let over = problem.over.filter(|_| seat.state == State::Well)?;
        Some((seat, over, Length::between(problem.began, over)))
    })
}

const EVERYWHERE: UiKey = UiKey::Default(Star::Star);

impl<H: Host> StatusCheck<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            work: Mutex::new(()),
            drawing: Mutex::new(()),
        }
    }

    pub async fn ready(&self, _: Ready) -> Result<(), Error> {
        let items = vec![MenuItem::Setting {
            setting: HERE.to_owned(),
        }];
        self.host
            .set_tree(&SetTree {
                anchor: "chat-menu".to_owned(),
                key: EVERYWHERE,
                tree: Some(Tree::Menu(Menu { items })),
                keep: Keep::Stored,
                at: None,
            })
            .await?;
        let _work = self.work.lock().await;
        self.arrange(false).await?;
        self.draw_all().await
    }

    pub async fn event(&self, event: Event) -> Result<(), Error> {
        let Event::SettingsChanged(SettingsChanged {
            key, chat, item, ..
        }) = event
        else {
            return Ok(());
        };
        if key == HERE {
            return match chat {
                Some(chat) => self.draw_chat(&chat, false).await,
                None => Ok(()),
            };
        }
        let _work = self.work.lock().await;
        if key == SERVICES
            && let Some(item) = item
        {
            self.start_again(&item).await?;
        }
        self.arrange(true).await?;
        self.draw_all().await
    }

    pub async fn schedule_due(&self, due: ScheduleDue) -> Result<(), Error> {
        if due.key == ROUND {
            self.round(false).await?;
        }
        Ok(())
    }

    pub async fn ui_needed(&self, needed: Needed) -> Result<(), Error> {
        self.mend().await?;
        match (needed.anchor.as_str(), needed.key) {
            (draft::COMPOSER_BAND, UiKey::Chat(chat)) => self.draw_chat(&chat, true).await,
            (draft::SETTINGS_BAND, _) => self.draw_settings(false).await,
            _ => Ok(()),
        }
    }

    /// `cause` is the id of the delivery.
    pub async fn ui_action(&self, cause: &str, used: UiAction) -> Result<(), Error> {
        self.mend().await?;
        match (used.action.as_str(), used.key) {
            (view::DETAILS, UiKey::Chat(chat)) => {
                self.show_details(&chat, Some(cause), false).await
            }
            (view::CHECK, UiKey::Chat(chat)) => {
                self.show_details(&chat, None, true).await?;
                let checked = self.round(true).await;
                self.show_details(&chat, None, false).await?;
                checked
            }
            (view::CHECK, _) => {
                self.draw_settings(true).await?;
                let checked = self.round(true).await;
                self.draw_settings(false).await?;
                checked
            }
            (view::TELL, UiKey::Chat(chat)) => self.tell(&chat, cause).await,
            (view::TELL_BACK, UiKey::Chat(chat)) => self.tell_back(&chat, cause).await,
            (view::DISMISS, UiKey::Chat(chat)) => self.forget_back(&chat).await,
            _ => Ok(()),
        }
    }

    // What is kept.

    async fn setting<T: DeserializeOwned>(
        &self,
        key: &str,
        chat: Option<&ChatRef>,
    ) -> Result<Option<T>, Error> {
        let setting = SettingRef {
            key: key.to_owned(),
            chat: chat.cloned(),
        };
        self.host.setting(&setting).await.map(read)
    }

    async fn setup(&self) -> Result<Setup, Error> {
        let minutes = self.setting::<i64>(INTERVAL, None).await?.unwrap_or(2);
        Ok(Setup {
            on: self.setting(CHECKING, None).await?.unwrap_or(false),
            interval: minutes.clamp(1, 60) * MINUTE,
            services: self.setting(SERVICES, None).await?.unwrap_or_default(),
        })
    }

    async fn records(&self, query: Query) -> Result<Vec<Record>, Error> {
        let mut query = query;
        let mut records = Vec::new();
        loop {
            let page = self.host.list(&query).await?;
            records.extend(page.records);
            match page.after {
                Some(after) => query.after = Some(after),
                None => return Ok(records),
            }
        }
    }

    /// By the service's id.
    async fn healths(&self) -> Result<BTreeMap<String, Health>, Error> {
        let records = self.records(Query {
            owner: Some(Owner::default()),
            prefix: SERVICE.to_owned(),
            ..Query::default()
        });
        let of_service = |record: Record| {
            let id = record.at.key.strip_prefix(SERVICE)?.to_owned();
            Some((id, read(Some(record.value))?))
        };
        Ok(records.await?.into_iter().filter_map(of_service).collect())
    }

    /// The chats with a record of this name, in every account.
    async fn chats_with(&self, key: &str) -> Result<Vec<(ChatRef, Value)>, Error> {
        let records = self.records(Query {
            prefix: key.to_owned(),
            ..Query::default()
        });
        let of_chat = |record: Record| match record.at.owner {
            Owner::Chat(chat) if record.at.key == key => Some((chat, record.value)),
            _ => None,
        };
        Ok(records.await?.into_iter().filter_map(of_chat).collect())
    }

    async fn told(&self, chat: &ChatRef) -> Result<Told, Error> {
        let kept = self.host.get(&of(chat, TOLD)).await?;
        Ok(read(kept).unwrap_or_default())
    }

    async fn keep_told(&self, chat: &ChatRef, told: &Told) -> Result<(), Error> {
        let at = of(chat, TOLD);
        let op = match told.problems.is_empty() {
            true => Op::Delete(at),
            false => put(at, told),
        };
        self.host.batch(vec![op]).await
    }

    // The rounds.

    /// Sets the moment of the next round: `soon`, or as it was.
    async fn arrange(&self, soon: bool) -> Result<(), Error> {
        let setup = self.setup().await?;
        let kept: Option<Round> = read(self.host.get(&app(ROUND)).await?);
        if !setup.is_checked() {
            if kept.is_some() {
                self.host.batch(vec![Op::Delete(app(ROUND))]).await?;
            }
            return self.wake_at(None).await;
        }
        let mut round = kept.unwrap_or_default();
        if soon || round.next == 0 || setup.is_too_far(round.next, self.host.now()) {
            round.next = self.host.now() + SOON;
            self.host.batch(vec![put(app(ROUND), &round)]).await?;
        }
        self.wake_at(Some(round.next)).await
    }

    /// Starts again if the clock was set back: Parlo would wait for the old
    /// moment. A round that is under way does it by itself.
    async fn mend(&self) -> Result<(), Error> {
        let Some(_work) = self.work.try_lock() else {
            return Ok(());
        };
        let setup = self.setup().await?;
        let kept: Option<Round> = read(self.host.get(&app(ROUND)).await?);
        let (Some(round), now) = (kept, self.host.now()) else {
            return Ok(());
        };
        if setup.is_checked() && (round.at > now || setup.is_too_far(round.next, now)) {
            self.turn_back().await?;
            self.arrange(true).await?;
        }
        Ok(())
    }

    async fn wake_at(&self, at: Option<i64>) -> Result<(), Error> {
        let schedule = Schedule {
            key: ROUND.to_owned(),
            account: None,
            at,
        };
        self.host.schedule(&schedule).await
    }

    /// What is known of a service ends when what is asked of it changes. The
    /// host does not say what changed, and an address is never told: all but a
    /// new name counts.
    async fn start_again(&self, id: &str) -> Result<(), Error> {
        let at = app(format!("{SERVICE}{id}"));
        let Some(mut health) = read::<Health>(self.host.get(&at).await?) else {
            return Ok(());
        };
        let services = self.setup().await?.services;
        let renamed = services
            .into_iter()
            .find(|now| now.is_checked_as(&health.of) && now.name != health.of.name);
        let op = match renamed {
            Some(service) => {
                health.of = service;
                put(at, &health)
            }
            None => Op::Delete(at),
        };
        self.host.batch(vec![op]).await
    }

    /// Asks every service once. Without `asked_for`, only when it is time: the
    /// same delivery can come again after its work was done.
    async fn round(&self, asked_for: bool) -> Result<(), Error> {
        let _work = self.work.lock().await;
        let setup = self.setup().await?;
        if !setup.is_checked() {
            return self.arrange(false).await;
        }
        let kept = self.host.get(&app(ROUND)).await?;
        let Round { at, next } = read(kept).unwrap_or_default();
        let now = self.host.now();
        if asked_for {
            if (at..at + BREATH).contains(&now) {
                return Ok(());
            }
        } else if now < next && !setup.is_too_far(next, now) {
            return self.wake_at(Some(next)).await;
        }
        // Before anything that may end the instance, so that the rounds go on.
        self.wake_at(Some(now + setup.interval)).await?;
        if at > now {
            self.turn_back().await?;
        }
        if at != 0 && !(at..=at + setup.longest()).contains(&now) {
            // What was known is old, and the answers may take a while.
            let _ = self.draw_all().await;
        }

        let mut healths = self.healths().await?;
        let known = setup.services.iter().map(|service| {
            let health = healths.remove(&service.id);
            let same = health.filter(|health| health.of.is_checked_as(service));
            let mut health = same.unwrap_or_else(|| Health::new(service.clone()));
            health.of = service.clone();
            health
        });
        let mut known: Vec<Health> = known.collect();
        let gone = healths.into_keys();

        let answers = join_all(known.iter().map(|health| self.ask(health, now))).await;
        let after = self.host.now();
        if !(now..=now + LONGEST_ROUND).contains(&after) {
            // The computer slept: whatever failed, failed because of that.
            let round = Round {
                at,
                next: after + MINUTE / 2,
            };
            self.host.batch(vec![put(app(ROUND), &round)]).await?;
            return self.wake_at(Some(round.next)).await;
        }
        let network = Network {
            online: self.is_online().await,
            answers: answers
                .iter()
                .flatten()
                .any(|(seen, _)| !matches!(seen, Seen::Silent(_) | Seen::Unknown(_))),
        };
        for (health, answer) in known.iter_mut().zip(answers) {
            let Some((seen, took_ms)) = answer else {
                continue;
            };
            health.skip_gap(now, setup.longest());
            health.take(seen, took_ms, now, network);
        }
        let hurry = known.iter().filter_map(Health::hurry).max();
        let round = Round {
            at: now,
            next: now + hurry.unwrap_or(setup.interval).min(setup.interval),
        };
        let mut ops = vec![put(app(ROUND), &round)];
        let keyed = known
            .iter()
            .map(|health| put(app(format!("{SERVICE}{}", health.of.id)), health));
        ops.extend(keyed);
        ops.extend(gone.map(|id| Op::Delete(app(format!("{SERVICE}{id}")))));
        self.host.batch(ops).await?;
        self.wake_at(Some(round.next)).await?;
        let back = self.settle(&known).await?;
        self.draw_all().await?;
        self.remind(back).await
    }

    /// None for a service that is left alone for now.
    async fn ask(&self, health: &Health, now: i64) -> Option<(Seen, u64)> {
        if health.rests(now) {
            return None;
        }
        if let Some(why) = health.of.unfinished() {
            return Some((Seen::Unknown(why), 0));
        }
        let Answer { result, took_ms } = self.host.fetch(&health.of.request()).await;
        Some((health.of.judge(&result, took_ms), took_ms))
    }

    /// Whether Parlo has a connection to WhatsApp, in any account: the one
    /// thing here that knows of the network and is none of the services.
    async fn is_online(&self) -> bool {
        let accounts = self.host.accounts().await.unwrap_or_default();
        accounts
            .iter()
            .any(|account| account.state == AccountState::Connected)
    }

    // What is drawn.

    async fn seats(&self, setup: &Setup) -> Result<Vec<Seat>, Error> {
        let mut healths = self.healths().await?;
        let now = self.host.now();
        let seat = |service: &Service| {
            let health = healths.remove(&service.id);
            Seat::new(service.clone(), health, now, setup.longest())
        };
        Ok(setup.services.iter().map(seat).collect())
    }

    /// Those of them the user ticked in this chat.
    async fn seats_of(&self, chat: &ChatRef, seats: &[Seat]) -> Result<Vec<Seat>, Error> {
        let ticked: Option<Choices> = self.setting(HERE, Some(chat)).await?;
        let ticked = ticked.unwrap_or_default();
        let here = seats
            .iter()
            .filter(|seat| ticked.contains_key(&seat.service.id));
        Ok(here.cloned().collect())
    }

    async fn draw_all(&self) -> Result<(), Error> {
        {
            let _drawing = self.drawing.lock().await;
            let setup = self.setup().await?;
            let seats = self.seats(&setup).await?;
            for (chat, _) in self.chats_with(SHOWN).await? {
                // One chat that cannot be drawn, such as one that was just
                // deleted, does not keep the others from it.
                let _ = self.draw(&chat, &setup, &seats, true).await;
            }
        }
        self.draw_settings(false).await
    }

    /// `needed`: Parlo asked for it, and would ask for ever without an answer
    /// that it keeps.
    async fn draw_chat(&self, chat: &ChatRef, needed: bool) -> Result<(), Error> {
        let _drawing = self.drawing.lock().await;
        let setup = self.setup().await?;
        let seats = self.seats(&setup).await?;
        let shown = self.host.get(&of(chat, SHOWN)).await?.is_some();
        let drawn = self.draw(chat, &setup, &seats, shown).await?;
        if drawn || !needed {
            return Ok(());
        }
        self.set_band(chat, None, Keep::Stored).await
    }

    async fn set_band(&self, chat: &ChatRef, tree: Option<Tree>, keep: Keep) -> Result<(), Error> {
        let set = SetTree {
            anchor: draft::COMPOSER_BAND.to_owned(),
            key: UiKey::Chat(chat.clone()),
            tree,
            keep,
            at: None,
        };
        self.host.set_tree(&set).await
    }

    /// The band of a chat, or none when it has no service any more. Answers
    /// whether there is one.
    async fn draw(
        &self,
        chat: &ChatRef,
        setup: &Setup,
        seats: &[Seat],
        shown: bool,
    ) -> Result<bool, Error> {
        let here = self.seats_of(chat, seats).await?;
        let mut told = self.told(chat).await?;
        let before = told.problems.len();
        let now = self.host.now();
        told.problems.retain(|id, problem| {
            // A day later nobody waits to hear that it is back.
            here.iter().any(|seat| seat.service.id == *id)
                && problem.over.is_none_or(|over| now - over.at < DAY)
        });
        if told.problems.len() < before {
            self.keep_told(chat, &told).await?;
        }
        let tree = (setup.is_checked() && !here.is_empty()).then(|| {
            let back: Vec<_> = back(&told, &here)
                .map(|(seat, over, _)| Back {
                    name: seat.name(),
                    at: over.at,
                })
                .collect();
            Tree::Band(view::band(&here, &back))
        });
        let op = match (&tree, shown) {
            (Some(_), false) => Some(put(of(chat, SHOWN), &true)),
            (None, true) => Some(Op::Delete(of(chat, SHOWN))),
            _ => None,
        };
        let drawn = tree.is_some();
        self.set_band(chat, tree, Keep::Session).await?;
        if let Some(op) = op {
            self.host.batch(vec![op]).await?;
        }
        Ok(drawn)
    }

    async fn draw_settings(&self, checking: bool) -> Result<(), Error> {
        let _drawing = self.drawing.lock().await;
        let setup = self.setup().await?;
        let seats = self.seats(&setup).await?;
        let tree = view::settings(&seats, setup.on, checking);
        self.host
            .set_tree(&SetTree {
                anchor: draft::SETTINGS_BAND.to_owned(),
                key: EVERYWHERE,
                tree: Some(Tree::Band(tree)),
                keep: Keep::Session,
                at: None,
            })
            .await
    }

    /// Without a `cause` only a dialog that is still open changes.
    async fn show_details(
        &self,
        chat: &ChatRef,
        cause: Option<&str>,
        checking: bool,
    ) -> Result<(), Error> {
        let setup = self.setup().await?;
        let seats = self.seats(&setup).await?;
        let here = self.seats_of(chat, &seats).await?;
        let tree: Node = view::details(&here, self.host.now(), checking);
        let opened = self
            .host
            .open(&Open {
                anchor: draft::DIALOG.to_owned(),
                key: UiKey::Chat(chat.clone()),
                title: "Services of this chat".into(),
                tree,
                cause: cause.map(str::to_owned),
            })
            .await;
        match opened {
            // The user closed it meanwhile.
            Err(_) if cause.is_none() => Ok(()),
            opened => opened,
        }
    }

    // Telling the client.

    async fn tell(&self, chat: &ChatRef, cause: &str) -> Result<(), Error> {
        let setup = self.setup().await?;
        let here = self.seats_of(chat, &self.seats(&setup).await?).await?;
        let mut told = self.told(chat).await?;
        let (mut names, mut nameless) = (Vec::new(), false);
        let mut began: Option<Length> = None;
        let now = self.host.now();
        for seat in &here {
            let trouble = seat.health.trouble();
            let Some(trouble) = trouble.filter(|_| seat.state.is_problem()) else {
                continue;
            };
            let Some(name) = seat.service.told_as() else {
                nameless = true;
                continue;
            };
            names.push(name);
            let problem = Problem {
                began: Some(trouble),
                over: None,
            };
            told.problems.insert(seat.service.id.clone(), problem);
            let length = Length::until(now, Some(trouble));
            began = Some(began.map_or(length, |began| began.longer(length)));
        }
        let Some(began) = began else {
            let why = match nameless {
                true => "Give this service a name in Settings first: your client sees it",
                false => "No service of this chat is known to have a problem now",
            };
            self.say(why, None).await?;
            return self.draw_chat(chat, false).await;
        };
        let own = [texts::PROBLEM, texts::PROBLEM_ALONE];
        let text = self.message(PROBLEM_TEXT, own, &names, began);
        let text = text.await?;
        self.write(chat, &text, &told.text, cause).await?;
        told.text = text;
        self.keep_told(chat, &told).await
    }

    async fn tell_back(&self, chat: &ChatRef, cause: &str) -> Result<(), Error> {
        let setup = self.setup().await?;
        let here = self.seats_of(chat, &self.seats(&setup).await?).await?;
        let told = self.told(chat).await?;
        let (mut names, mut lengths) = (Vec::new(), Vec::new());
        for (seat, _, length) in back(&told, &here) {
            if let Some(name) = seat.service.told_as() {
                names.push(name);
                lengths.push(length);
            }
        }
        if let Some(length) = lengths.into_iter().reduce(Length::longer) {
            let own = [texts::BACK, texts::BACK_ALONE];
            let text = self.message(BACK_TEXT, own, &names, length);
            self.write(chat, &text.await?, &told.text, cause).await?;
        }
        self.forget_back(chat).await
    }

    /// Ends the reminders of a chat; the problems that go on stay.
    async fn forget_back(&self, chat: &ChatRef) -> Result<(), Error> {
        let mut told = self.told(chat).await?;
        told.problems.retain(|_, problem| problem.over.is_none());
        self.keep_told(chat, &told).await?;
        self.draw_chat(chat, false).await
    }

    /// The user's text, or the plugin's own in the language of the window: the
    /// second of them when there is no length that is true.
    async fn message(
        &self,
        key: &str,
        [own, alone]: [&str; 2],
        names: &[&str],
        length: Length,
    ) -> Result<String, Error> {
        let locale = self.host.locale().await.unwrap_or_default();
        let typed: Option<String> = self.setting(key, None).await?;
        let typed = typed.filter(|text| !text.trim().is_empty());
        let length = length.said(&locale);
        let own = if length.is_some() { own } else { alone };
        let template = typed.unwrap_or_else(|| texts::translated(own, &locale));
        let length = length.unwrap_or_else(|| texts::translated(texts::UNKNOWN, &locale));
        let names = texts::joined(names, &locale);
        Ok(texts::filled(&template, &names, &length))
    }

    /// Puts a text in the message box, in the place of `before`, and after
    /// whatever else the user has typed there.
    async fn write(
        &self,
        chat: &ChatRef,
        text: &str,
        before: &str,
        cause: &str,
    ) -> Result<(), Error> {
        let mut set = CompareAndSet {
            chat: chat.clone(),
            text: text.to_owned(),
            expect: vec![String::new(), before.to_owned(), text.to_owned()],
            how: None,
            cause: None,
        };
        match self.host.compose(&set).await {
            Err(error) if error.code == code::BUSY => {
                set.expect = Vec::new();
                set.how = Some(How::Append);
                set.cause = Some(cause.to_owned());
                self.host.compose(&set).await
            }
            done => done,
        }
    }

    /// The clock was set back, so no moment that was kept can be compared with
    /// those to come. At once, and not in the next round: that may be after the
    /// clock reached them again.
    async fn turn_back(&self) -> Result<(), Error> {
        for (chat, told) in self.chats_with(TOLD).await? {
            let mut told: Told = read(Some(told)).unwrap_or_default();
            for problem in told.problems.values_mut() {
                if problem.over.is_none() {
                    problem.began = None;
                }
            }
            // One chat that is gone does not keep the others from it.
            let _ = self.keep_told(&chat, &told).await;
        }
        let services = self.healths().await?.into_keys();
        let mut ops: Vec<_> = services
            .map(|id| Op::Delete(app(format!("{SERVICE}{id}"))))
            .collect();
        ops.push(Op::Delete(app(ROUND)));
        self.host.batch(ops).await
    }

    /// Writes down which problems the chats were told of are over now, and
    /// answers where to say so, with the names. By what is, and not by what
    /// changed, so that a round cut short is made up for by the next.
    async fn settle(&self, known: &[Health]) -> Result<Vec<(ChatRef, String)>, Error> {
        let mut back = Vec::new();
        for (chat, told) in self.chats_with(TOLD).await? {
            let mut told: Told = read(Some(told)).unwrap_or_default();
            let mut names = Vec::new();
            let mut changed = false;
            for (id, problem) in &mut told.problems {
                let Some(health) = known.iter().find(|health| health.of.id == *id) else {
                    continue;
                };
                match (problem.over, health.recovery(), health.trouble()) {
                    (None, Some(over), _) => {
                        problem.over = Some(over);
                        names.push(view::named(&health.of));
                    }
                    // It came again before the chat heard that it was over.
                    (Some(_), _, Some(began)) => {
                        let began = Some(began);
                        *problem = Problem { began, over: None };
                    }
                    _ => continue,
                }
                changed = true;
            }
            // One chat that is gone does not keep the others from it.
            if changed && self.keep_told(&chat, &told).await.is_ok() && !names.is_empty() {
                back.push((chat, names.join(", ")));
            }
        }
        Ok(back)
    }

    async fn remind(&self, back: Vec<(ChatRef, String)>) -> Result<(), Error> {
        for (chat, services) in back.into_iter().take(MOST_TOASTS) {
            let text = Label::with(
                "Working again: {services}. You told a client about the problem.",
                [("services", services.into())],
            );
            self.say(text, Some(chat)).await?;
        }
        Ok(())
    }

    async fn say(&self, text: impl Into<Label>, chat: Option<ChatRef>) -> Result<(), Error> {
        let toast = Toast {
            text: text.into(),
            tone: Tone::Neutral,
            chat,
        };
        match self.host.toast(&toast).await {
            // The band says it too.
            Err(error) if error.code == code::RATE_LIMITED => Ok(()),
            said => said,
        }
    }
}
