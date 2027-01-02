//! Joins the change log ([`changes`]) to the host: who listens, how an entry
//! reaches a plugin, and what waits for one that is on its way.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::super::super::authorize::{Now as At, Place, Thing, authorize};
use super::super::super::changes::{
    self, Clock, Delivery, Files, Line, Listeners, Log, Now, Outcome, Outside, What, Who,
};
use super::super::super::condition::{self, Facts};
use super::super::super::content;
use super::super::super::data::{self, lifecycle};
use super::super::super::engine::{Allowed, Reply};
use super::super::super::legacy::history;
use super::super::super::manifest::SettingScope;
use super::super::super::types::{ChatKind, ChatRef, code, draft};
use super::super::{ChatFacts, Link, Live, Shared, lock, read, write};
use super::{Gate, On, Op, sends};
use crate::archive::Archive;
use crate::model;

/// The worker's side of the log.
#[derive(Default)]
pub(super) struct Changes {
    /// None until the worker opened it.
    log: RefCell<Option<Log>>,
    /// Who listens may have changed.
    stale: Cell<bool>,
    /// Files the old message history kept may be nobody's now.
    old_files: Cell<bool>,
}

/// Entries plugins work on, and what they are told only after those.
#[derive(Default)]
pub(in super::super) struct Entries {
    /// How many, by plugin, over every account.
    flying: HashMap<String, usize>,
    /// Settings that changed meanwhile: plugin, key and chat.
    after: Vec<(String, String, Option<ChatRef>)>,
}

const fn event(what: What) -> &'static str {
    match what {
        What::Edited => draft::MESSAGE_EDITED,
        What::Revoked => draft::MESSAGE_REVOKED,
    }
}

fn is_change(event: &str) -> bool {
    matches!(event, draft::MESSAGE_EDITED | draft::MESSAGE_REVOKED)
}

/// What a condition is asked, of a change in a chat like this.
fn facts<'a>(change: &changes::Facts<'a>, chat: ChatFacts) -> Facts<'a> {
    Facts {
        kind: Some(change.kind),
        from_me: Some(change.from_me),
        chat_kind: Some(chat.kind),
        has_text: Some(change.has_text),
        mention: None,
    }
}

/// What can be said of a chat nobody was told of yet: one this very batch
/// made. Whether the plugin may see it is asked again before it hears of it.
fn new_chat(chat: &str) -> ChatFacts {
    ChatFacts {
        locked: false,
        kind: if chat.ends_with("@newsletter") {
            ChatKind::Channel
        } else {
            match model::ChatKind::from_id(chat) {
                model::ChatKind::Direct => ChatKind::Direct,
                model::ChatKind::Group => ChatKind::Group,
                model::ChatKind::Broadcast => ChatKind::Broadcast,
            }
        },
    }
}

impl Shared {
    /// Notes which plugins hear of changes: those the user has on, as they
    /// agreed to them, whether or not they run. What changes while one is
    /// stopped, updated or not started yet waits for it. None while the list
    /// cannot be read.
    pub(in super::super) fn set_hearing(&self, plugins: Option<Vec<Live>>) {
        let plugins = plugins.map(|plugins| plugins.into_iter().map(Arc::new).collect());
        *write(&self.hearing) = plugins;
        self.listeners_changed();
    }

    /// Whether the plugin's `when` lets this change through; none when a switch
    /// it names could not be read, and that is what it takes to know.
    fn hears(&self, live: &Live, what: What, facts: &Facts<'_>, chat: &ChatRef) -> Option<bool> {
        let events = || {
            live.manifest
                .events
                .iter()
                .filter(|entry| entry.event == event(what))
        };
        if events().any(|entry| self.holds(live, &entry.when, facts, Some(chat))) {
            return Some(true);
        }
        let unsure = events().any(|entry| {
            condition::holds(&entry.when, facts, |key| {
                self.is_unsure_of(live, key, facts.chat_kind, chat)
            })
        });
        (!unsure).then_some(false)
    }

    /// Whether the switch may be on in this chat for all that is known, for
    /// want of a value that could not be read, or is not taken over yet.
    fn is_unsure_of(&self, live: &Live, key: &str, kind: Option<ChatKind>, chat: &ChatRef) -> bool {
        let settings = &live.manifest.settings;
        let at = condition::At::Chat(kind);
        let mut shown = settings.iter().filter(|setting| setting.key == key);
        if !shown.any(|setting| condition::is_shown(setting, at)) {
            return false;
        }
        let lost = Cell::new(false);
        self.with_saved(live, Some(chat), |saved| {
            condition::may_be_on(settings, key, saved, |setting, saved| {
                let is_lost = self.may_differ(live, setting, saved, Some(chat));
                lost.set(lost.get() || is_lost);
                is_lost
            })
        }) && lost.get()
    }

    /// Whether a change could be heard at all: not while the app's switch the
    /// plugin names is off. One that could not be read may be on.
    fn may_hear(&self, live: &Live) -> bool {
        let settings = &live.manifest.settings;
        live.manifest.events.iter().any(|entry| {
            is_change(entry.event)
                && entry.when.setting.as_ref().is_none_or(|key| {
                    settings
                        .iter()
                        .any(|setting| setting.key == *key && setting.scope != SettingScope::App)
                        || self.with_saved(live, None, |saved| {
                            condition::may_be_on(settings, key, saved, |setting, saved| {
                                self.may_differ(live, setting, saved, None)
                            })
                        })
                })
        })
    }

    /// Whether the user turned the message history off, also while its plugin
    /// does not run. "Off" because nobody chose is not that.
    fn history_is_off(&self) -> bool {
        let at = (history::PLUGIN.to_owned(), history::SWITCH.to_owned());
        read(&self.saved).get(&at) == Some(&serde_json::Value::Bool(false))
    }

    /// Who hears of changes may be another now: each account's log looks again.
    pub(in super::super) fn listeners_changed(&self) {
        for link in read(&self.links).values() {
            link.send(Op::Listen);
        }
    }

    /// Whether the plugin is told of a setting only later, since it still works
    /// on an entry: what it writes for that one must not come after what it
    /// deletes because of the setting.
    pub(in super::super) fn tells_later(
        &self,
        plugin: &str,
        key: &str,
        chat: Option<&ChatRef>,
    ) -> bool {
        let mut entries = lock(&self.entries);
        if !entries.flying.contains_key(plugin) {
            return false;
        }
        let change = (plugin.to_owned(), key.to_owned(), chat.cloned());
        if !entries.after.contains(&change) {
            entries.after.push(change);
        }
        true
    }

    fn entry_flies(&self, plugin: &str) {
        *lock(&self.entries)
            .flying
            .entry(plugin.to_owned())
            .or_default() += 1;
    }

    fn entry_ended(self: &Arc<Self>, plugin: &str) {
        let told: Vec<_> = {
            let mut entries = lock(&self.entries);
            let left = entries.flying.get_mut(plugin).map_or(0, |flying| {
                *flying -= 1;
                *flying
            });
            if left > 0 {
                return;
            }
            entries.flying.remove(plugin);
            entries
                .after
                .extract_if(.., |(of, ..)| of == plugin)
                .collect()
        };
        for (_, key, chat) in told {
            self.tell_changed(plugin, &key, chat, None);
        }
    }
}

impl On {
    /// Who hears of changes in this account now.
    fn listeners(&self) -> Listeners {
        let shared = &self.shared;
        let is_read = || !read(&self.link.gaps).is_all() && !read(&shared.gaps).is_all();
        // While the list is read, what each plugin takes over is not known.
        if shared.is_opening() || !self.link.is_ready() || !is_read() {
            return Listeners::Unknown;
        }
        let hearing = read(&shared.hearing);
        let Some(hearing) = &*hearing else {
            return Listeners::Unknown;
        };
        if !hearing.iter().any(|plugin| shared.may_hear(plugin)) {
            return Listeners::Nobody;
        }
        let (shared, link) = (Arc::downgrade(shared), Arc::downgrade(&self.link));
        let account = self.account.clone();
        let who: Who = Arc::new(move |change| {
            let (Some(shared), Some(link)) = (shared.upgrade(), link.upgrade()) else {
                return Vec::new();
            };
            let chat = ChatRef {
                account: account.clone(),
                chat: change.chat.to_owned(),
            };
            let known = link.chat(change.chat).unwrap_or(new_chat(change.chat));
            let place = Place::Chat {
                account: &chat.account,
                chat: &chat.chat,
                locked: known.locked,
            };
            let facts = facts(change, known);
            let mut who = Vec::new();
            for plugin in read(&shared.hearing).iter().flatten() {
                let thing = Thing::Event(event(change.what));
                if authorize(&plugin.grant(), thing, place, At::default()).is_ok()
                    && shared.hears(plugin, change.what, &facts, &chat) != Some(false)
                {
                    who.push(plugin.id.clone());
                }
            }
            who
        });
        Listeners::These(who)
    }
}

/// How the log reaches the plugins.
struct Out<'a> {
    on: &'a On,
    archive: &'a Archive,
}

impl Outside for Out<'_> {
    fn wants(&mut self, plugin: &str, change: &changes::Facts<'_>) -> Option<bool> {
        let shared = &self.on.shared;
        // One that does not run now is asked as the user agreed to it.
        let known = shared.live(plugin).or_else(|| {
            let hearing = read(&shared.hearing);
            let known = hearing.iter().flatten().find(|known| known.id == plugin);
            known.cloned()
        });
        let (Some(live), Ok(Some(chat))) = (known, self.archive.chat(change.chat)) else {
            return Some(false);
        };
        let place = Place::Chat {
            account: &self.on.account,
            chat: change.chat,
            locked: chat.locked,
        };
        let thing = Thing::Event(event(change.what));
        let facts = facts(change, super::shown::chat(&chat));
        if authorize(&live.grant(), thing, place, At::default()).is_err() {
            return Some(false);
        }
        shared.hears(&live, change.what, &facts, &self.on.chat(change.chat))
    }

    fn deliver(&mut self, delivery: Delivery) {
        let Delivery {
            plugin,
            attempt,
            change,
        } = delivery;
        let on = self.on;
        let shared = &on.shared;
        // First, so that a setting that changes from here on waits for it.
        shared.entry_flies(&plugin);
        let end = Ending {
            shared: Arc::clone(shared),
            link: Arc::clone(&on.link),
            plugin: plugin.clone(),
            seq: change.seq,
        };
        let ready = shared.engine.status(&plugin).is_some();
        let live = on.live(&plugin).ok().filter(|_| ready);
        let (Some(live), Some(true)) = (live, self.wants(&plugin, &change.facts())) else {
            return end.with(Outcome::NotNow);
        };
        let began = lifecycle::began();
        // The window may not have been told of the chat yet.
        on.meet(self.archive, &change.chat);
        let chat = on.chat(&change.chat);
        let kind = content::kind_told(&change.previous);
        let (what, has_text) = (change.facts().what, change.facts().has_text);
        let from_me = change.from_me;
        let mut given = Vec::new();
        let payload = change.event(&on.account, |path, about| {
            let id = live.blobs.give_file(path, about);
            given.push(id.clone());
            id
        });
        let Ok(payload) = serde_json::to_value(payload) else {
            return end.with(Outcome::Failed);
        };
        let (of, weak, id) = (chat.clone(), Arc::downgrade(shared), plugin.clone());
        let allowed: Allowed = Arc::new(move || {
            let Some(shared) = weak.upgrade() else {
                return false;
            };
            let Some(live) = shared.live(&id) else {
                return false;
            };
            let Ok(known) = shared.allow_chat(&live, Thing::Event(event(what)), &of) else {
                return false;
            };
            let facts = Facts {
                kind: Some(kind),
                from_me: Some(from_me),
                chat_kind: Some(known.kind),
                has_text: Some(has_text),
                mention: None,
            };
            shared.hears(&live, what, &facts, &of) == Some(true)
        });
        let reply = Reply::once(move |answer| {
            for id in &given {
                live.blobs.take_back(id);
            }
            end.with(match answer {
                Ok(_) => Outcome::Handled,
                Err(error) if error.code == code::CANCELLED => Outcome::NotNow,
                Err(_) => Outcome::Failed,
            });
        });
        shared
            .engine
            .entry(&plugin, chat, payload, Some(began), allowed, attempt, reply);
    }

    fn say(&mut self, plugin: &str, line: Line) {
        let text = match line {
            Line::Aside { seq } => format!(
                "The change {seq} of a message failed too often. It is tried again after a restart or Resume."
            ),
            Line::Dropped { count } => format!(
                "{count} changes of messages were never handled: they were too old, or too many waited."
            ),
        };
        self.on.shared.log(plugin, "parlo", &text);
    }
}

/// Tells the worker how a delivery ended, which may be on any thread.
struct Ending {
    shared: Arc<Shared>,
    link: Arc<Link>,
    plugin: String,
    seq: i64,
}

impl Ending {
    fn with(self, outcome: Outcome) {
        let op = Op::Entry {
            shared: Arc::clone(&self.shared),
            plugin: self.plugin.clone(),
            seq: self.seq,
            outcome,
        };
        if !self.link.send(op) {
            // Its worker is gone, and others may wait for this.
            let (shared, plugin) = (Arc::clone(&self.shared), self.plugin);
            self.shared.files.run(move |_| shared.entry_ended(&plugin));
        }
    }
}

/// The time without a host, which may have one of its own.
fn clock() -> Clock {
    Arc::new(|| jiff::Timestamp::now().as_millisecond())
}

impl Gate {
    /// Opens the log of an account's archive, before anything writes to its
    /// messages. Answers the cached files that were to go when Parlo was ended.
    pub fn open_changes(&self, archive: &Archive, folder: &Path, cache: PathBuf) -> Vec<PathBuf> {
        let files = Files::new(folder.join("plugins").join("changes"), cache);
        let mut log = Log::open(archive.plugin_data(), files, clock());
        let left = log.left_in_cache();
        self.changes.log.replace(Some(log));
        left
    }

    /// The cache is about to drop files: those of deleted messages that wait
    /// for a plugin are kept.
    pub fn take_files(&self, archive: &Archive) {
        if let Some(log) = &mut *self.changes.log.borrow_mut() {
            log.take_files(archive.plugin_data());
        }
    }

    /// Whether the files of the old message history are to be looked through.
    pub fn takes_old_files(&self) -> bool {
        self.changes.old_files.take()
    }

    /// Who hears of changes may be another now.
    pub(super) fn listen_again(&self) {
        self.changes.stale.set(true);
    }

    /// A plugin's code is ready, or the user resumed one.
    pub(super) fn resume_changes(&self) {
        if let Some(log) = &mut *self.changes.log.borrow_mut() {
            log.resume();
        }
    }

    /// The host is there: its clock counts.
    pub(super) fn meet_changes(&self, shared: &Arc<Shared>) {
        if let Some(log) = &mut *self.changes.log.borrow_mut() {
            let weak = Arc::downgrade(shared);
            let own = clock();
            log.set_clock(Arc::new(move || {
                weak.upgrade()
                    .map_or_else(|| own(), |shared| shared.now_ms())
            }));
        }
        self.listen_again();
    }

    /// No plugin is on.
    pub(super) fn forget_listeners(&self, archive: &Archive) {
        self.listen(archive, Listeners::Nobody);
    }

    /// The same inside the transaction that saves what decides it, so that
    /// nothing is captured or kept by what the user just turned off.
    pub(super) fn listen_within(&self, archive: &Archive, on: &On) -> rusqlite::Result<()> {
        match &mut *self.changes.log.borrow_mut() {
            Some(log) => log.listen(archive.plugin_data(), on.listeners()),
            None => Ok(()),
        }
    }

    fn listen(&self, archive: &Archive, listeners: Listeners) {
        let connection = archive.plugin_data();
        let mut log = self.changes.log.borrow_mut();
        let Some(log) = &mut *log else { return };
        // The marker that says whose the tables are comes with them.
        let done = match listeners {
            Listeners::These(_) => data::ensure_tables(connection),
            _ => Ok(()),
        }
        .and_then(|()| log.listen(connection, listeners));
        if let Err(error) = done {
            log::warn!(
                "the change log does not know who listens: {:?}",
                error.sqlite_error_code()
            );
            self.changes.stale.set(true);
        }
    }

    /// Hands plugins the changes that are due. It costs nothing while nothing
    /// changed.
    pub(super) fn pump_changes(&self, archive: &Archive) {
        let Some(on) = &self.on else { return };
        if archive.in_batch() {
            return;
        }
        if self.changes.stale.take() {
            self.listen(archive, on.listeners());
            if on.shared.history_is_off() {
                history::turned_off(archive.plugin_data());
                self.changes.old_files.set(true);
            }
        }
        if let Some(log) = &mut *self.changes.log.borrow_mut() {
            log.pump(
                archive.plugin_data(),
                &mut Out { on, archive },
                self.now(on),
            );
        }
    }

    pub(super) fn entry_ended(
        &self,
        archive: &Archive,
        shared: &Arc<Shared>,
        plugin: &str,
        seq: i64,
        outcome: Outcome,
    ) {
        // Before the next one leaves, or a setting would wait for ever.
        shared.entry_ended(plugin);
        let Some(on) = &self.on else { return };
        if let Some(log) = &mut *self.changes.log.borrow_mut() {
            let now = self.now(on);
            let out = &mut Out { on, archive };
            log.answered(archive.plugin_data(), out, now, plugin, seq, outcome);
        }
    }

    pub(super) fn unlinked_changes(&self) {
        if let Some(log) = &mut *self.changes.log.borrow_mut() {
            log.unlinked();
        }
        self.listen_again();
    }

    /// When the log has something to try again, by the clock of [`sends`].
    pub(super) fn changes_deadline(&self) -> Option<std::time::Duration> {
        self.changes.log.borrow().as_ref()?.deadline()
    }

    fn now(&self, on: &On) -> Now {
        Now {
            at: on.shared.now_ms(),
            clock: sends::now().clock,
        }
    }
}
