//! Joins the parts: what is installed, the engine and its instances, each
//! account's worker, and the window.
//!
//! [`Shared`] is what they have in common. Who decides what:
//!
//! - the files' thread ([`files`]) owns the list of plugins and the app's
//!   database, since both wait for the disk;
//! - an account's worker ([`gate`]) writes to its archive, and answers what is
//!   in a chat now. Every delivery leaves from there;
//! - the plugins' threads ([`api`]) answer what plugins call;
//! - the window ([`super::window`]) draws, from what the others told it.
//!
//! Until a plugin is installed there is no thread, no file and no request.

pub mod accounts;
pub mod api;
pub mod blobs;
pub(crate) mod exits;
pub mod files;
pub(crate) mod forwards;
mod gaps;
pub mod gate;
mod legacy;
pub(crate) mod llm;
pub mod market;
mod outside;
pub mod shown;
mod times;
pub mod updates;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak,
};

use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use super::authorize::{self, Grant, Now, Place, Thing, authorize};
use super::condition::{self, At, Facts, Stored};
use super::data::blobs::Folder;
use super::data::schedules::Launch;
use super::data::trees::Fingerprint;
use super::engine::{Allowed, Engine, Limits, Reply, Toast};
use super::install::registry::Ended;
use super::manifest::{Manifest, Setting, SettingScope, SettingType};
use super::mention;
use super::outbox::{GiveBack, Notice, Ticket};
use super::text::codes;
use super::types::{
    Account, CallRef, ChatKind, ChatRef, Copied, Error, Event, ItemRef, Keep, Label, Mentions,
    MessageRef, SettingsChanged, TicketRef, Tone, UiKey, When, code, draft,
};
use super::ui::Anchor;
use super::ui::tree::{Drawing, Tree};
use crate::backend::{Command, Waker};
use crate::i18n::Locale;
use crate::llm_providers::{self, Provider};
use files::{Compile, Databases, Files, Listing, Question};
use gaps::Gaps;

/// The chat a held send is of.
pub(super) fn chat_of(ticket: &TicketRef) -> ChatRef {
    ChatRef {
        account: ticket.account.clone(),
        chat: ticket.chat.clone(),
    }
}

/// The chat a row of a plugin's own stands in.
pub(super) fn chat_of_item(item: &ItemRef) -> ChatRef {
    ChatRef {
        account: item.account.clone(),
        chat: item.chat.clone(),
    }
}

/// The chat a call is of.
pub(super) fn chat_of_call(call: &CallRef) -> ChatRef {
    ChatRef {
        account: call.account.clone(),
        chat: call.chat.clone(),
    }
}

/// Why a plugin that is on could not look at what is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Away {
    /// No plugin runs, this time.
    SafeMode,
    /// It crashed Parlo, its package is broken, or it waits for a consent.
    Off,
    /// Its settings could not be read, so whether it is to look is not known.
    Unreadable,
    /// It could not say which names in texts are its own.
    Stuck,
    /// The list of plugins could not be read, so whether there is one that is
    /// to look is not known.
    Lost,
}

impl Away {
    /// What the user is told, about the plugin of this name.
    pub(super) fn words(self, name: &str) -> Label {
        let key = match self {
            Self::SafeMode => {
                "{plugin} did not look at it: every plugin is off in this run of Parlo."
            }
            Self::Off => {
                "{plugin} did not look at it: it is on, but cannot run. The Plugins page says why."
            }
            Self::Unreadable => "{plugin} did not look at it: its settings could not be read.",
            Self::Stuck => {
                "{plugin} did not look at it: it could not get ready. The Plugins page has its log and Resume."
            }
            Self::Lost => {
                "Parlo cannot read its list of plugins, so it does not know whether one would have checked this. The Plugins page says why."
            }
        };
        let name = super::types::Arg::Text(cut(name, MAX_WORDS).to_owned());
        Label::Key {
            key: key.to_owned(),
            args: BTreeMap::from([("plugin".to_owned(), name)]),
        }
    }
}

/// A plugin that is on.
pub struct Live {
    pub id: String,
    pub name: String,
    pub manifest: Manifest,
    /// By locale, then by source string.
    pub translations: BTreeMap<String, BTreeMap<String, String>>,
    /// The files its instances were given.
    pub(super) blobs: blobs::Blobs,
    grant: RwLock<Arc<Grant>>,
    /// Up to where its sends had been ended when it was turned on.
    ended: i64,
}

impl Live {
    pub fn grant(&self) -> Arc<Grant> {
        Arc::clone(&read(&self.grant))
    }

    /// `source` in the reader's language, from the plugin's `i18n/`.
    pub(crate) fn translated<'a>(&'a self, locale: Locale, source: &str) -> Option<&'a str> {
        codes(locale)
            .iter()
            .find_map(|code| self.translations.get(*code)?.get(source))
            .map(String::as_str)
    }

    /// `source` as the host shows it beside its own controls.
    pub(crate) fn words<'a>(&'a self, locale: Locale, source: &'a str) -> &'a str {
        cut(self.translated(locale, source).unwrap_or(source), MAX_WORDS)
    }

    /// Whether what is sent waits for the names it takes in texts.
    fn hooks_names(&self) -> bool {
        let mut hooks = self.manifest.hooks.iter();
        hooks.any(|hook| hook.when.mention.is_some())
    }

    /// Whether the plugin is asked for what is missing at `anchor`.
    pub(super) fn is_asked(&self, anchor: Anchor) -> bool {
        self.manifest
            .contributes
            .iter()
            .any(|entry| entry.anchor == anchor.literal() && entry.on_demand)
    }

    /// Whether it is asked for what is missing at `anchor` here.
    pub(super) fn asks(&self, anchor: Anchor, holds: impl Fn(&When) -> bool) -> bool {
        self.manifest
            .contributes
            .iter()
            .any(|entry| entry.anchor == anchor.literal() && entry.on_demand && holds(&entry.when))
    }

    /// The same as [`Self::contributes`] for a tree of one message's own:
    /// whatever setting the condition names.
    pub(super) fn contributes_for(&self, anchor: Anchor, facts: &Facts<'_>) -> bool {
        self.contributes(anchor, |when| condition::holds(when, facts, |_| true))
    }

    /// Whether the plugin asked for `anchor` where these facts hold. An
    /// anchor the manifest names more than once needs one of them.
    pub(super) fn contributes(&self, anchor: Anchor, holds: impl Fn(&When) -> bool) -> bool {
        self.manifest
            .contributes
            .iter()
            .any(|entry| entry.anchor == anchor.literal() && holds(&entry.when))
    }
}

/// What a plugin has in hand that may change the names it takes in texts.
#[derive(Debug, Default)]
struct Renaming {
    /// A `ready`.
    unready: bool,
    /// Changes of its settings it was told of, or is about to be.
    changes: BTreeSet<u64>,
    /// The settings whose change it hears of later.
    later: BTreeSet<String>,
}

impl Renaming {
    fn is_under_way(&self) -> bool {
        self.unready || !self.changes.is_empty() || !self.later.is_empty()
    }
}

/// What is known of a chat without asking the archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatFacts {
    pub locked: bool,
    pub kind: ChatKind,
}

/// An account whose worker answers plugins.
pub struct Link {
    commands: UnboundedSender<Command>,
    /// Its chats, once their locks are confirmed: until then there are none,
    /// so nothing of the account reaches a plugin.
    chats: RwLock<Option<HashMap<String, ChatFacts>>>,
    /// The names of its chats.
    names: RwLock<HashMap<String, String>>,
    /// The values its chats have for settings: plugin, key, chat.
    saved: RwLock<HashMap<(String, String, String), Value>>,
    /// Those that could not be read.
    gaps: RwLock<Gaps<(String, String, String)>>,
    /// It has chats, which are not to be read before their locks are known.
    keeps: AtomicBool,
    /// The files the account's records keep.
    folder: Folder,
}

/// Why a saved value is not known.
pub(super) enum Gap {
    /// It could not be read.
    Lost,
    /// It does not read as a value.
    Damaged,
}

impl Link {
    /// What a chat is called, or its id when that is not known.
    fn name(&self, chat: &str) -> String {
        let names = read(&self.names);
        names.get(chat).cloned().unwrap_or_default()
    }

    pub(super) fn send(&self, op: gate::Op) -> bool {
        self.commands.send(Command::Plugin(Box::new(op))).is_ok()
    }

    pub(super) fn chat(&self, chat: &str) -> Option<ChatFacts> {
        read(&self.chats).as_ref()?.get(chat).copied()
    }

    /// Whether one of its chats with one person is locked.
    fn locks_someone(&self) -> bool {
        let chats = read(&self.chats);
        let mut chats = chats.iter().flat_map(HashMap::values);
        chats.any(|chat| chat.locked && chat.kind == ChatKind::Direct)
    }

    /// Whether its chats and their locks are known.
    pub(super) fn is_ready(&self) -> bool {
        read(&self.chats).is_some()
    }
}

/// Something for the window, which takes it in before it draws.
pub enum News {
    Enabled {
        plugin: String,
        name: String,
    },
    Disabled {
        plugin: String,
    },
    /// A tree was set, or with none taken away.
    Set {
        plugin: String,
        anchor: Anchor,
        key: UiKey,
        drawing: Option<Drawing>,
        keep: Keep,
        content: Option<Fingerprint>,
    },
    /// A stored tree came with its page.
    Loaded {
        plugin: String,
        anchor: Anchor,
        key: UiKey,
        drawing: Drawing,
        content: Option<Fingerprint>,
    },
    Trapped {
        plugin: String,
    },
    /// These messages stand for calls, by which their trees are kept.
    Calls {
        account: String,
        calls: Vec<StandsFor>,
    },
    /// The call on screen, by the number the window has for it.
    CallUp {
        generation: u64,
        call: CallRef,
    },
    ChatGone(ChatRef),
    /// The chat stays, without some or all of its messages.
    ChatCleared(ChatRef),
    ChatMerged {
        from: ChatRef,
        to: ChatRef,
    },
    AccountGone(String),
    Toast {
        plugin: String,
        toast: Toast,
    },
    /// What the Plugins page shows.
    Listed(Box<Listing>),
    /// The sends of an account that wait.
    Held {
        account: String,
        tickets: Vec<Ticket>,
    },
    /// A text for the message box. [`gate::Op::Returned`] says whether it took
    /// it.
    GiveBack {
        account: String,
        text: Box<GiveBack>,
    },
    /// A plugin's own notice.
    Says {
        plugin: String,
        text: Label,
        tone: Tone,
        /// Left out while this chat is on screen, and opens it.
        chat: Option<ChatRef>,
    },
    /// For the clipboard: the user asked for it.
    Copy(String),
    /// The user chose a folder no plugin gets.
    FolderRefused,
    /// The user picks where a copy of this file goes. Answers whether they did.
    SaveAs {
        from: PathBuf,
        name: String,
        reply: oneshot::Sender<Result<bool, Error>>,
    },
    /// Opens a file with the program for it, or with `harmless` false shows it
    /// in its folder.
    OpenOutside {
        path: PathBuf,
        harmless: bool,
    },
    /// What Ctrl+C would copy of this message.
    CopyLine {
        account: String,
        message: Box<crate::model::Message>,
        reply: oneshot::Sender<Copied>,
    },
    Compose(Box<exits::Compose>),
    /// What a plugin had nothing for is asked for again.
    Refresh {
        plugin: String,
        anchor: Anchor,
        chat: Option<ChatRef>,
    },
    /// Something happened to a held send.
    Outbox {
        account: String,
        notice: Notice,
    },
    /// Providers made for keys a feature had of its own, for Settings.
    Providers(Vec<Provider>),
    /// The end of a plugin's log.
    Log {
        plugin: String,
        text: String,
    },
    /// The user has to agree first.
    Asks(Box<Question>),
    /// The question of this number has its answer.
    Answered(u64),
    /// What the user asked for did not happen, and why, in English.
    Failed(String),
    /// Something Parlo says about a plugin: a source string, and what goes in
    /// its `{names}`.
    Notice {
        source: &'static str,
        args: Vec<(&'static str, String)>,
        bad: bool,
    },
}

/// A message that shows a call.
pub struct StandsFor {
    pub chat: String,
    pub entry: String,
    pub call: String,
}

/// The user used a control of a plugin's.
struct Gesture {
    plugin: String,
    /// The `id` the plugin was told of it with.
    delivery: String,
    chat: Option<ChatRef>,
    at: Instant,
    /// It opened a dialog already.
    opened: bool,
}

impl Gesture {
    fn is(&self, plugin: &str, cause: Option<&str>) -> bool {
        self.plugin == plugin
            && Some(self.delivery.as_str()) == cause
            && self.at.elapsed() < GESTURE
    }
}

/// A dialog a plugin opened.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Dialog {
    pub plugin: String,
    pub key: UiKey,
    pub title: Label,
    pub tree: Arc<Tree>,
}

/// The plugin, the key, the chat and the item.
type Unheard = (String, String, Option<ChatRef>, Option<String>);

pub struct Shared {
    engine: Engine,
    pub(in crate::plugins) waker: Waker,
    files: files::Handle,
    logs: PathBuf,
    live: RwLock<BTreeMap<String, Arc<Live>>>,
    pub(in crate::plugins) links: RwLock<HashMap<String, Arc<Link>>>,
    /// The values saved for the whole app: plugin and key.
    pub(in crate::plugins) saved: RwLock<HashMap<(String, String), Value>>,
    /// Those of Settings > Providers, as the window has them.
    providers: RwLock<Vec<Provider>>,
    /// What is being sent to a provider, by the message it is of: each ends
    /// when its half here is dropped.
    uploads: Mutex<Vec<(MessageRef, oneshot::Sender<Infallible>)>>,
    /// Set only by `parlo plugin test`.
    stand_in: Mutex<Option<llm::StandIn>>,
    /// Calls of plugins being answered.
    calls: AtomicUsize,
    /// Parlo ends: nothing more is sent to a provider.
    pub(in crate::plugins) closing: AtomicBool,
    /// Whether the list of plugins was read.
    opened: AtomicBool,
    news: Mutex<Vec<News>>,
    /// The language of the window, as plugins name it.
    locale: RwLock<&'static str>,
    /// The account of each held send.
    held: RwLock<HashMap<String, String>>,
    /// What the user did with plugins' controls lately: the plugin, the
    /// delivery that told it, and when.
    /// Settings changed while their plugin's code was not ready.
    unheard: Mutex<Vec<Unheard>>,
    /// The plugins' ids in the order in which they change what is sent.
    order: RwLock<Vec<String>>,
    /// The names of those in the list, on or off.
    names: RwLock<BTreeMap<String, String>>,
    exits: exits::Exits,
    /// When the app lock closed last, in Unix milliseconds.
    locked_at: AtomicI64,
    /// The names each plugin takes in texts, also of one that does not run:
    /// what it would have taken must not go to the chat.
    mentions: RwLock<BTreeMap<String, Arc<Mentions>>>,
    /// Those whose names in texts may not be the ones in `mentions`.
    renaming: Mutex<BTreeMap<String, Renaming>>,
    /// Those that are on and do not run, with the hooks the user agreed to.
    away: RwLock<BTreeMap<String, (Arc<Live>, Away)>>,
    /// Those that are on and cannot run, whose sends wait for that. None while
    /// the list cannot be read, so that any may be one.
    cannot_run: RwLock<Option<BTreeSet<String>>>,
    /// Up to where the user ended what plugins had waiting, by turning them off
    /// or removing them.
    ended: RwLock<Arc<Ended>>,
    /// The app's settings that could not be read.
    gaps: RwLock<Gaps<(String, String)>>,
    /// The plugins that were not told a setting for that reason.
    untold: Mutex<BTreeSet<String>>,
    /// The plugins whose settings from before could not be taken over: what is
    /// saved is not all the user chose.
    unsure: Mutex<BTreeSet<String>>,
    gestures: Mutex<VecDeque<Gesture>>,
    /// When plugins showed notices, within the last minute.
    notices: Mutex<VecDeque<(String, Instant)>>,
    /// What the user last confirmed in the Forward dialog.
    forwards: Mutex<forwards::Forwards>,
    /// The one dialog of a plugin that is open.
    dialog: Mutex<Option<Dialog>>,
    other_dialog: AtomicBool,
    app_locked: AtomicBool,
    /// There is an app lock, closed or not.
    pub(in crate::plugins) lock_set: AtomicBool,
    pub(in crate::plugins) doors: super::doors::Doors,
    /// The sound of the calls that are up, for the plugins that may hear it.
    pub(in crate::plugins) audio: Arc<super::audio::Calls>,
    /// The call each account has up.
    calls_up: Mutex<HashMap<String, gate::calls::Call>>,
    /// Every account there is, in the window's order.
    accounts: RwLock<Vec<Account>>,
    /// What plugins work on of the change log.
    entries: Mutex<gate::changes::Entries>,
    /// See [`Self::set_hearing`].
    hearing: RwLock<Option<Vec<Arc<Live>>>>,
    /// Those that were seen without a number in this run.
    unlinked: Mutex<BTreeSet<String>>,
    /// Those whose archive opened in this run.
    launch: Mutex<Launch>,
    /// How far the clock was moved on, see [`Self::pass`].
    ahead_ms: AtomicI64,
    /// Where the plugins' own files are.
    folder: PathBuf,
    /// What records keep, in every account and the app.
    kept: super::data::blobs::Files,
    /// Plugins being removed with their data, which every account's worker
    /// has to forget.
    removing: AtomicBool,
    /// The plugin whose command this Parlo runs, without a window.
    pub(in crate::plugins) command: std::sync::OnceLock<String>,
    /// What plugins still take over from features that were part of Parlo.
    legacy: Mutex<legacy::Shelf>,
    /// Has a takeover wait, as for an account that has yet to open.
    #[cfg(test)]
    pub(crate) account_is_late: AtomicBool,
    /// Has the start stand still at a place.
    #[cfg(test)]
    pub(crate) pause: Mutex<Arc<Pause>>,
}

/// Where the thread that reads the list of plugins stands still: at `list`,
/// before it is read, at the id of a plugin, before that one is on or off, or
/// at `end`, before the list counts as read.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Pause {
    pub at: Mutex<Option<String>>,
    pub reached: AtomicBool,
}

impl Shared {
    pub fn new(
        folder: PathBuf,
        logs: PathBuf,
        databases: Databases,
        compile: Compile,
        waker: Waker,
    ) -> Arc<Self> {
        Self::with_limits(folder, logs, databases, compile, waker, Limits::default())
    }

    pub(crate) fn with_limits(
        folder: PathBuf,
        logs: PathBuf,
        databases: Databases,
        compile: Compile,
        waker: Waker,
        limits: Limits,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me: &Weak<Self>| Self {
            engine: Engine::new(limits, Arc::new(outside::Outside(me.clone()))),
            waker,
            files: files::Handle::new(Files::new(me.clone(), folder.clone(), databases, compile)),
            logs,
            live: RwLock::default(),
            links: RwLock::default(),
            saved: RwLock::default(),
            providers: RwLock::default(),
            uploads: Mutex::default(),
            audio: Arc::default(),
            calls_up: Mutex::default(),
            stand_in: Mutex::default(),
            calls: AtomicUsize::new(0),
            closing: AtomicBool::new(false),
            opened: AtomicBool::new(false),
            news: Mutex::default(),
            locale: RwLock::new("en"),
            held: RwLock::default(),
            unheard: Mutex::default(),
            order: RwLock::default(),
            names: RwLock::default(),
            exits: exits::Exits::default(),
            locked_at: AtomicI64::new(i64::MIN),
            mentions: RwLock::default(),
            renaming: Mutex::default(),
            away: RwLock::default(),
            cannot_run: RwLock::new(Some(BTreeSet::new())),
            ended: RwLock::default(),
            gaps: RwLock::new(Gaps::new(false)),
            untold: Mutex::default(),
            unsure: Mutex::default(),
            gestures: Mutex::default(),
            notices: Mutex::default(),
            forwards: Mutex::default(),
            dialog: Mutex::default(),
            other_dialog: AtomicBool::new(false),
            app_locked: AtomicBool::new(false),
            lock_set: AtomicBool::new(true),
            doors: Default::default(),
            accounts: RwLock::default(),
            entries: Mutex::default(),
            hearing: RwLock::default(),
            unlinked: Mutex::default(),
            launch: Mutex::default(),
            ahead_ms: AtomicI64::new(0),
            folder,
            kept: Default::default(),
            removing: AtomicBool::new(false),
            command: Default::default(),
            legacy: Mutex::default(),
            #[cfg(test)]
            account_is_late: AtomicBool::new(false),
            #[cfg(test)]
            pause: Mutex::default(),
        })
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn files(&self) -> &files::Handle {
        &self.files
    }

    pub fn live(&self, plugin: &str) -> Option<Arc<Live>> {
        read(&self.live).get(plugin).cloned()
    }

    /// Those that are on, in the order in which they change what is sent.
    pub(crate) fn in_order(&self) -> Vec<Arc<Live>> {
        let mut live = self.all_live();
        let order = read(&self.order);
        live.sort_by_key(|live| order.iter().position(|id| *id == live.id));
        live
    }

    /// Those whose hooks count for what is sent, in the user's order. One that
    /// is on and does not run counts too: what it would have looked at must
    /// not leave as if it had.
    pub(super) fn hooking(&self) -> Vec<(Arc<Live>, Option<Away>)> {
        let live = read(&self.live);
        let away = read(&self.away);
        let mut hooking: Vec<_> = live
            .values()
            .map(|live| (Arc::clone(live), None))
            .chain(
                away.iter()
                    .filter(|(id, _)| !live.contains_key(*id))
                    .map(|(_, (live, why))| (Arc::clone(live), Some(*why))),
            )
            .collect();
        let order = read(&self.order);
        hooking.sort_by_key(|(live, _)| order.iter().position(|id| *id == live.id));
        hooking
    }

    /// Whether a hook covers what these facts are of; none when the settings it
    /// names cannot be read, or are not all there yet.
    pub(super) fn covers(
        &self,
        live: &Live,
        when: &When,
        facts: &Facts<'_>,
        chat: Option<&ChatRef>,
    ) -> Option<bool> {
        if self.holds(live, when, facts, chat) {
            return Some(true);
        }
        let link = chat.and_then(|chat| self.link(&chat.account));
        let is_read = read(&self.gaps).is_none()
            && link.as_ref().is_none_or(|link| read(&link.gaps).is_none());
        let app = lock(&self.unsure).contains(&live.id);
        let account = chat.is_some_and(|chat| self.is_adopting(&live.id, &chat.account));
        if is_read && !(app || account) {
            return Some(false);
        }
        // Only a setting can be what was not read. What the user chose since is
        // known, and may settle it.
        let may_be = condition::holds(when, facts, |key| {
            self.with_saved(live, chat, |stored| {
                let settings = &live.manifest.settings;
                condition::may_be_on(settings, key, stored, |setting, saved| {
                    self.may_differ(live, setting, saved, chat)
                })
            })
        });
        if may_be {
            // It may only be that the database did not answer once.
            self.read_again(link.as_deref());
        }
        (!may_be).then_some(false)
    }

    /// Whether what is saved of a setting may not be what the user chose: it
    /// could not be read, or is not taken over yet from before the plugin.
    fn may_differ(
        &self,
        live: &Live,
        setting: &Setting,
        saved: Stored<'_>,
        chat: Option<&ChatRef>,
    ) -> bool {
        let app = lock(&self.unsure).contains(&live.id);
        let adopting = app || chat.is_some_and(|chat| self.is_adopting(&live.id, &chat.account));
        let of_chat = setting.scope != SettingScope::App && saved.chat.is_none();
        adopting && (of_chat || (app && saved.app.is_none())) || !self.knows(live, setting, chat)
    }

    /// Whether the user may have chosen more for the plugin than is saved.
    pub(super) fn is_unsure(&self, plugin: &str) -> bool {
        lock(&self.unsure).contains(plugin)
    }

    /// Whether what is saved for the plugin is all the user chose.
    fn set_unsure(&self, plugin: &str, unsure: bool) {
        let changed = {
            let mut all = lock(&self.unsure);
            match unsure {
                true => all.insert(plugin.to_owned()),
                false => all.remove(plugin),
            }
        };
        if changed {
            self.listeners_changed();
        }
    }

    /// For a plugin that would check what is sent, but whose own settings are
    /// off for the app and in every chat: the one to turn on.
    pub(crate) fn idle_guard<'l>(&self, live: &'l Live) -> Option<&'l Setting> {
        let settings = &live.manifest.settings;
        let mut to_turn_on = None;
        for hook in &live.manifest.hooks {
            if hook.stage != draft::GUARD {
                continue;
            }
            let key = hook.when.setting.as_deref()?;
            let of_app = self.with_saved(live, None, |stored| {
                condition::is_on(settings, key, At::App, stored)
            });
            if of_app || self.is_on_in_a_chat(live, key) {
                return None;
            }
            to_turn_on = to_turn_on.or_else(|| {
                self.with_saved(live, None, |stored| {
                    condition::to_turn_on(settings, key, stored)
                })
            });
        }
        to_turn_on
    }

    fn is_on_in_a_chat(&self, live: &Live, key: &str) -> bool {
        let links: Vec<_> = read(&self.links)
            .iter()
            .map(|(account, link)| (account.clone(), Arc::clone(link)))
            .collect();
        links.into_iter().any(|(account, link)| {
            let chats: BTreeSet<String> = read(&link.saved)
                .keys()
                .filter(|(plugin, _, _)| *plugin == live.id)
                .map(|(_, _, chat)| chat.clone())
                .collect();
            chats.into_iter().any(|chat| {
                let at = At::Chat(link.chat(&chat).map(|facts| facts.kind));
                let chat = ChatRef {
                    account: account.clone(),
                    chat,
                };
                self.with_saved(live, Some(&chat), |stored| {
                    condition::is_on(&live.manifest.settings, key, at, stored)
                })
            })
        })
    }

    /// Stands still while a test wants that here, and Parlo does not end.
    #[cfg(test)]
    fn reaches(&self, place: &str) {
        let pause = Arc::clone(&lock(&self.pause));
        while lock(&pause.at).as_deref() == Some(place) && !self.closing.load(Ordering::Relaxed) {
            pause.reached.store(true, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The same for those of the chats.
    #[cfg(test)]
    pub(crate) fn lose_chat_settings(&self) {
        for link in read(&self.links).values() {
            write(&link.saved).clear();
            write(&link.gaps).failed();
        }
    }

    /// As if a plugin that is on did not run, for this reason.
    #[cfg(test)]
    pub(crate) fn put_away(&self, plugin: &str, safe_mode: bool) {
        let gone = write(&self.live).remove(plugin);
        if let Some(live) = gone {
            let why = if safe_mode { Away::SafeMode } else { Away::Off };
            write(&self.away).insert(plugin.to_owned(), (live, why));
        }
    }

    /// Whether a text may name something the plugin has not said yet.
    #[cfg(test)]
    pub(crate) fn is_renaming(&self, plugin: &str) -> bool {
        lock(&self.renaming)
            .get(plugin)
            .is_some_and(Renaming::is_under_way)
    }

    /// Another account, whose chats nobody knows.
    #[cfg(test)]
    pub(crate) fn add_closed_account(&self) {
        let mut links = write(&self.links);
        let other = links.values().next().unwrap();
        let link = Link {
            commands: other.commands.clone(),
            chats: Default::default(),
            names: Default::default(),
            saved: Default::default(),
            gaps: RwLock::new(Gaps::new(true)),
            keeps: AtomicBool::new(true),
            folder: other.folder.clone(),
        };
        links.insert("closed".to_owned(), Arc::new(link));
    }

    /// Whether what the user chose before it was a plugin could not be taken
    /// over.
    #[cfg(test)]
    pub(crate) fn not_taken_over_yet(&self, plugin: &str, yet: bool) {
        self.set_unsure(plugin, yet);
    }

    /// As if the settings of plugins could not be read.
    #[cfg(test)]
    pub(crate) fn lose_settings(&self) {
        write(&self.saved).clear();
        write(&self.gaps).failed();
    }

    /// As if the user had used a control of the plugin's.
    #[cfg(test)]
    pub(crate) fn clicked(&self, plugin: &str, delivery: &str, chat: Option<ChatRef>) {
        self.gestured(plugin, chat, || Some(delivery.to_owned()));
    }

    /// Whether the text names one of the plugin's own; from `contacts`, one
    /// that takes theirs. None while that is not known: it has a name in it,
    /// and the plugin says which are its own when it handles its `ready`, or a
    /// change of its settings.
    pub(super) fn names_one(&self, plugin: &str, text: &str, contacts: bool) -> Option<bool> {
        // Asked first: the names are there before it is done.
        let unsure = lock(&self.renaming)
            .get(plugin)
            .is_some_and(Renaming::is_under_way);
        let named = read(&self.mentions)
            .get(plugin)
            .is_some_and(|names| mention::find(text, names, contacts).is_some());
        (named || !unsure || !mention::has_name(text)).then_some(named)
    }

    fn set_unready(&self, plugin: &str, unready: bool) {
        self.renaming(plugin, |now| now.unready = unready);
    }

    /// The plugin starts: what waited for it to hear is in its `ready`, or is
    /// told once its code is there.
    fn starts(&self, plugin: &str, unready: bool) {
        self.renaming(plugin, |now| {
            now.unready = unready;
            now.later.clear();
        });
    }

    fn renaming<T>(&self, plugin: &str, change: impl FnOnce(&mut Renaming) -> T) -> T {
        change(lock(&self.renaming).entry(plugin.to_owned()).or_default())
    }

    /// A setting of the plugin's changed, and its names may with it.
    fn change_begins(&self, plugin: &str) -> u64 {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let change = LAST.fetch_add(1, Ordering::Relaxed);
        self.renaming(plugin, |now| now.changes.insert(change));
        change
    }

    fn change_over(&self, plugin: &str, change: u64) {
        self.renaming(plugin, |now| now.changes.remove(&change));
        self.names_settled(plugin);
    }

    /// The plugin was not given the change, or could not handle it. It says
    /// its names again as at a start, and what comes of that is known as for
    /// any `ready`: also at the next launch, when Parlo ends before.
    fn change_failed(self: &Arc<Self>, plugin: String, change: u64) {
        let shared = Arc::downgrade(self);
        self.files.run(move |files| {
            files.owe_restarted(&plugin);
            if let Some(shared) = shared.upgrade() {
                // First, since it can be over at once.
                shared.set_unready(&plugin, true);
                shared.engine.ready_again(&plugin);
                shared.change_over(&plugin, change);
            }
        });
    }

    /// The plugin said which names are its own, or could not: the texts that
    /// waited for that are asked about again.
    fn names_settled(&self, plugin: &str) {
        if self.live(plugin).is_some_and(|live| live.hooks_names()) {
            for link in read(&self.links).values() {
                link.send(gate::Op::Started);
            }
        }
    }

    fn set_mentions(&self, plugin: &str, mentions: Option<Arc<Mentions>>) {
        match mentions {
            Some(mentions) => write(&self.mentions).insert(plugin.to_owned(), mentions),
            None => write(&self.mentions).remove(plugin),
        };
    }

    /// Whether the plugin is on and does not run.
    pub(super) fn is_away(&self, plugin: &str) -> bool {
        read(&self.away).contains_key(plugin)
    }

    /// The name of a plugin in the list, on or off.
    pub(crate) fn name_of(&self, plugin: &str) -> String {
        let name = read(&self.names).get(plugin).cloned();
        name.or_else(|| self.live(plugin).map(|live| live.name.clone()))
            .unwrap_or_else(|| plugin.to_owned())
    }

    fn set_listed(
        &self,
        order: Vec<String>,
        names: BTreeMap<String, String>,
        away: BTreeMap<String, (Arc<Live>, Away)>,
        cannot_run: Option<BTreeSet<String>>,
    ) {
        *write(&self.cannot_run) = cannot_run;
        *write(&self.order) = order;
        *write(&self.names) = names;
        *write(&self.away) = away;
        self.waker.wake();
    }

    /// See [`Ended`]. Before the accounts are told of it, so that one that is
    /// attached meanwhile finds it.
    fn set_ended(&self, ended: Ended) {
        let mut known = write(&self.ended);
        if **known != ended {
            *known = Arc::new(ended);
        }
    }

    /// The plugins that draw at `anchor` when they are asked.
    pub(super) fn asked_at(&self, anchor: Anchor) -> Vec<String> {
        read(&self.live)
            .values()
            .filter(|live| live.is_asked(anchor))
            .map(|live| live.id.clone())
            .collect()
    }

    /// A dialog of Parlo's own is open, so a plugin's has to wait.
    pub(super) fn set_dialog_open(&self, open: bool) {
        self.other_dialog.store(open, Ordering::Release);
    }

    pub(crate) fn all_live(&self) -> Vec<Arc<Live>> {
        read(&self.live).values().cloned().collect()
    }

    pub(super) fn link(&self, account: &str) -> Option<Arc<Link>> {
        read(&self.links).get(account).cloned()
    }

    /// The accounts whose chats are known, in one order.
    fn ready_accounts(&self) -> Vec<String> {
        let mut accounts: Vec<String> = read(&self.links)
            .iter()
            .filter(|(_, link)| link.is_ready())
            .map(|(account, _)| account.clone())
            .collect();
        accounts.sort();
        accounts
    }

    /// Whether the accounts' workers have something to do for plugins.
    pub fn wants_accounts(&self) -> bool {
        self.removing.load(Ordering::Relaxed)
            || !read(&self.live).is_empty()
            || !read(&self.away).is_empty()
            // To turn off one that cannot run ends what it has waiting there.
            || read(&self.cannot_run).as_ref().is_some_and(|all| !all.is_empty())
    }

    #[cfg(test)]
    pub(crate) fn is_removing(&self) -> bool {
        self.removing.load(Ordering::Relaxed)
    }

    /// Whether that is not known yet.
    pub fn is_opening(&self) -> bool {
        !self.opened.load(Ordering::Acquire)
    }

    /// Where the records of the app keep their files.
    pub(super) fn app_folder(&self) -> Folder {
        // A name no account's folder has: each sweeps what it does not know.
        Folder::new(self.folder.join("app-records"), self.kept.clone())
    }

    /// The same of an account, beside its archive.
    pub(super) fn account_folder(&self, account: &str, archive: &rusqlite::Connection) -> Folder {
        Folder::new(self.beside(account, archive, "records"), self.kept.clone())
    }

    /// A folder of the account's, beside its archive.
    pub(super) fn beside(
        &self,
        account: &str,
        archive: &rusqlite::Connection,
        name: &str,
    ) -> PathBuf {
        let state = archive.path().and_then(|path| Path::new(path).parent());
        match state.filter(|state| !state.as_os_str().is_empty()) {
            Some(state) => state.join("plugins").join(name),
            // One in memory, in a test.
            None => self.folder.join(name).join(account),
        }
    }

    /// What the plugin's records keep, in bytes.
    pub(crate) fn kept_by(&self, plugin: &str) -> i64 {
        self.kept.bytes_of(plugin)
    }

    pub fn set_app_locked(&self, locked: bool) {
        if !self.app_locked.swap(locked, Ordering::Relaxed) && locked {
            self.locked_at.store(self.now_ms(), Ordering::Relaxed);
        }
    }

    pub(super) fn set_locale(&self, locale: Locale) {
        let code = codes(locale).first().copied().unwrap_or("en");
        if *read(&self.locale) != code {
            *write(&self.locale) = code;
        }
    }

    fn locale(&self) -> &'static str {
        *read(&self.locale)
    }

    /// These are the sends held in an account now.
    fn held_are(&self, account: &str, tickets: &[Ticket]) {
        let mut held = write(&self.held);
        held.retain(|_, of| of != account);
        held.extend(
            tickets
                .iter()
                .map(|ticket| (ticket.id.clone(), account.to_owned())),
        );
    }

    /// The account a send is held in.
    fn account_of(&self, ticket: &str) -> Option<String> {
        read(&self.held).get(ticket).cloned()
    }

    /// Whether the plugin may show another notice.
    fn may_toast(&self, plugin: &str) -> bool {
        const A_MINUTE: usize = 5;
        let mut notices = lock(&self.notices);
        notices.retain(|(_, at)| at.elapsed() < Duration::from_secs(60));
        let shown = notices.iter().filter(|(by, _)| by == plugin).count();
        if shown < A_MINUTE {
            notices.push_back((plugin.to_owned(), Instant::now()));
        }
        shown < A_MINUTE
    }

    /// The user used a control of the plugin, which hears of it in the delivery
    /// that `act` hands over and names. The plugin may answer at once, on
    /// another thread, so whoever asks about the gesture waits for the name.
    pub(crate) fn gestured(
        &self,
        plugin: &str,
        chat: Option<ChatRef>,
        act: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        let mut gestures = lock(&self.gestures);
        let delivery = act()?;
        gestures.retain(|gesture| gesture.at.elapsed() < GESTURE);
        gestures.push_back(Gesture {
            plugin: plugin.to_owned(),
            delivery: delivery.clone(),
            chat,
            at: Instant::now(),
            opened: false,
        });
        Some(delivery)
    }

    /// Opens a plugin's dialog in answer to the user, or changes the one it has
    /// open for this key.
    fn open_dialog(&self, dialog: Dialog, cause: Option<&str>) -> Result<(), Error> {
        let mut open = lock(&self.dialog);
        if open.is_none() && self.other_dialog.load(Ordering::Acquire) {
            return Err(Error::new(code::BUSY, "another dialog is open").retryable());
        }
        match &*open {
            Some(shown) if shown.plugin == dialog.plugin && shown.key == dialog.key => {}
            Some(_) => {
                return Err(Error::new(code::BUSY, "another dialog is open").retryable());
            }
            None => {
                let mut gestures = lock(&self.gestures);
                let answers = gestures
                    .iter_mut()
                    .find(|gesture| gesture.is(&dialog.plugin, cause) && !gesture.opened);
                let Some(gesture) = answers else {
                    return Err(Error::new(
                        code::NEEDS_GESTURE,
                        "a dialog opens only in answer to the user, once",
                    ));
                };
                // One click opens one dialog: closed, it stays closed.
                gesture.opened = true;
            }
        }
        *open = Some(dialog);
        drop(open);
        self.waker.wake();
        Ok(())
    }

    /// Whether the plugin acts for the user, who used a control of its in this
    /// chat, or in none, a moment ago.
    pub(super) fn answers_the_user(
        &self,
        plugin: &str,
        cause: Option<&str>,
        chat: Option<&ChatRef>,
    ) -> Result<(), Error> {
        let gestures = lock(&self.gestures);
        let mut answers = gestures.iter().filter(|gesture| gesture.is(plugin, cause));
        if answers.any(|gesture| gesture.chat.as_ref() == chat) {
            return Ok(());
        }
        Err(Error::new(
            code::NEEDS_GESTURE,
            "this setting decides what the plugin may do, so it changes only in answer to the user there",
        ))
    }

    /// The same wherever the control was.
    pub(super) fn answers_a_click(&self, plugin: &str, cause: &str) -> Result<(), Error> {
        let gestures = lock(&self.gestures);
        if gestures
            .iter()
            .any(|gesture| gesture.is(plugin, Some(cause)))
        {
            return Ok(());
        }
        Err(Error::new(
            code::NEEDS_GESTURE,
            "this is only done in answer to the user",
        ))
    }

    /// Closes the plugin's dialog, the one for `key` if it is named.
    pub(super) fn close_dialog(&self, plugin: &str, key: Option<&UiKey>) {
        let mut open = lock(&self.dialog);
        let is = |shown: &Dialog| shown.plugin == plugin && key.is_none_or(|key| shown.key == *key);
        if open.as_ref().is_some_and(is) {
            *open = None;
            self.waker.wake();
        }
    }

    pub(crate) fn dialog(&self) -> Option<Dialog> {
        lock(&self.dialog).clone()
    }

    /// The user finished changing a setting: a plugin that asked for it hears
    /// what is in force now, once that is saved.
    pub(crate) fn setting_changed(
        self: &Arc<Self>,
        plugin: String,
        key: String,
        chat: Option<ChatRef>,
        item: Option<String>,
    ) {
        match chat {
            Some(chat) => {
                if let Some(link) = self.link(&chat.account) {
                    link.send(gate::Op::SettingChanged {
                        plugin,
                        key,
                        chat: chat.chat,
                        item,
                    });
                }
            }
            None => {
                // From now on, and not only once the files' thread is there.
                let (shared, change) = (Arc::downgrade(self), self.change_begins(&plugin));
                self.files.run(move |files| {
                    files.setting_changed(&plugin, &key, item);
                    if let Some(shared) = shared.upgrade() {
                        shared.change_over(&plugin, change);
                    }
                });
            }
        }
    }

    /// Hands the plugin the change, if its manifest names the setting.
    /// The plugin's code is ready.
    fn tell_unheard(self: &Arc<Self>, plugin: &str) {
        let now: Vec<_> = lock(&self.unheard)
            .extract_if(.., |(of, ..)| of == plugin)
            .collect();
        for (_, key, chat, item) in now {
            self.tell_changed(plugin, &key, chat, item);
        }
    }

    fn tell_changed(
        self: &Arc<Self>,
        plugin: &str,
        key: &str,
        chat: Option<ChatRef>,
        item: Option<String>,
    ) {
        let Some(live) = self.live(plugin) else {
            return;
        };
        let asked = live.manifest.events.iter().any(|entry| {
            entry.event == draft::SETTINGS_CHANGED && entry.keys.iter().any(|known| known == key)
        });
        let setting = live.manifest.settings.iter().find(|known| known.key == key);
        let (true, Some(setting)) = (asked, setting) else {
            return;
        };
        let names = chat.is_none() && live.hooks_names();
        let later = |later: bool| {
            if names {
                self.renaming(plugin, |now| match later {
                    true => now.later.insert(key.to_owned()),
                    false => now.later.remove(key),
                });
            }
        };
        // Until it is told or put off, which its names wait for.
        let change = names.then(|| self.change_begins(plugin));
        let put_off = || {
            later(true);
            if let Some(change) = change {
                self.change_over(plugin, change);
            }
        };
        if self.engine.status(plugin).is_none() {
            put_off();
            let change = (plugin.to_owned(), key.to_owned(), chat, item);
            let mut unheard = lock(&self.unheard);
            if !unheard.contains(&change) {
                unheard.push(change);
            }
            return;
        }
        if self.tells_later(plugin, key, chat.as_ref()) {
            put_off();
            return;
        }
        later(false);
        let value = self.value_for(&live, setting, chat.as_ref());
        let event = Event::SettingsChanged(SettingsChanged {
            key: key.to_owned(),
            chat: chat.clone(),
            value,
            item,
        });
        let Ok(payload) = serde_json::to_value(event) else {
            return;
        };
        let (shared, id, of) = (Arc::downgrade(self), live.id.clone(), chat.clone());
        let allowed: Allowed = Arc::new(move || {
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            let Some(live) = shared.live(&id) else {
                return false;
            };
            let thing = Thing::Event(draft::SETTINGS_CHANGED);
            match &of {
                Some(chat) => shared.allow_chat(&live, thing, chat).is_ok(),
                None => shared.allow(&live, thing, Place::App).is_ok(),
            }
        });
        let began = Some(super::data::lifecycle::began());
        let reply = change.map(|change| {
            let (shared, plugin) = (Arc::downgrade(self), plugin.to_owned());
            Reply::new(move |answer| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                match answer {
                    Ok(_) => shared.change_over(&plugin, change),
                    Err(_) => shared.change_failed(plugin, change),
                }
            })
        });
        self.engine
            .event(plugin, chat, payload, began, allowed, reply);
    }

    pub(crate) fn set_stand_in(&self, stand_in: llm::StandIn) {
        *lock(&self.stand_in) = Some(stand_in);
    }

    pub fn set_providers(&self, providers: &[Provider]) {
        if *read(&self.providers) != *providers {
            *write(&self.providers) = providers.to_vec();
        }
    }

    /// The provider with this id, if the user picked it for the plugin in one
    /// of its settings, for the app or for a chat.
    pub(crate) fn provider_of(&self, live: &Live, id: &str) -> Result<Provider, Error> {
        let declared = |key: &str| {
            live.manifest
                .settings
                .iter()
                .any(|setting| setting.kind == SettingType::Provider && setting.key == key)
        };
        let picked = |plugin: &str, key: &str, value: &Value| {
            plugin == live.id && value.as_str() == Some(id) && declared(key)
        };
        let chosen = read(&self.saved)
            .iter()
            .any(|((plugin, key), value)| picked(plugin, key, value))
            || read(&self.links).values().any(|link| {
                read(&link.saved)
                    .iter()
                    .any(|((plugin, key, _), value)| picked(plugin, key, value))
            });
        if !chosen {
            return Err(Error::new(
                code::CAPABILITY_DENIED,
                "the user did not pick this provider for the plugin",
            ));
        }
        read(&self.providers)
            .iter()
            .find(|provider| provider.id.as_str() == id)
            .cloned()
            .ok_or_else(|| Error::new(code::PROVIDER_UNKNOWN, llm_providers::UNKNOWN))
    }

    /// Whether the plugin may do this here, now.
    pub(crate) fn allow(
        &self,
        live: &Live,
        thing: Thing<'_>,
        place: Place<'_>,
    ) -> Result<(), Error> {
        // A call still under way when the user turned the plugin off. Not when
        // it was updated: the old version finishes what it has in hand.
        if self.live(&live.id).is_none() {
            return Err(unavailable("the plugin is off"));
        }
        let now = Now {
            app_locked: self.app_locked.load(Ordering::Relaxed),
            ..Now::default()
        };
        authorize(&live.grant(), thing, place, now)
    }

    /// The same for a chat, from what is known of it. One that is not known
    /// gets the answer of one the plugin may not see.
    pub(super) fn allow_chat(
        &self,
        live: &Live,
        thing: Thing<'_>,
        chat: &ChatRef,
    ) -> Result<ChatFacts, Error> {
        let facts = self
            .link(&chat.account)
            .and_then(|link| link.chat(&chat.chat))
            .ok_or_else(authorize::out_of_scope)?;
        let place = Place::Chat {
            account: &chat.account,
            chat: &chat.chat,
            locked: facts.locked,
        };
        self.allow(live, thing, place)?;
        Ok(facts)
    }

    /// Why nobody can say what is saved of a setting for the app.
    pub(super) fn gap_at(&self, at: &(String, String)) -> Option<Gap> {
        let gaps = read(&self.gaps);
        match gaps.is_lost(at) {
            true => Some(Gap::Lost),
            false => gaps.has(at).then_some(Gap::Damaged),
        }
    }

    /// What is saved of a setting for the app, also of a plugin that is off.
    pub(super) fn saved_for_app(&self, plugin: &str, key: &str) -> Option<Value> {
        let at = (plugin.to_owned(), key.to_owned());
        read(&self.saved).get(&at).cloned()
    }

    /// Whether a condition of the plugin holds in `chat`, or for the app.
    pub(super) fn holds(
        &self,
        live: &Live,
        when: &When,
        facts: &Facts<'_>,
        chat: Option<&ChatRef>,
    ) -> bool {
        condition::holds(when, facts, |key| {
            let at = chat.map_or(At::App, |_| At::Chat(facts.chat_kind));
            self.with_saved(live, chat, |stored| {
                condition::is_on(&live.manifest.settings, key, at, stored)
            })
        })
    }

    /// The user answered the recording notice that an adoption owed them. Known
    /// at once, or the next frame would ask again.
    pub(crate) fn notice_read(&self, plugin: &str) {
        let key = super::legacy::calls::NOTICE;
        let owed = write(&self.saved).remove(&(plugin.to_owned(), key.to_owned()));
        if owed.is_some() {
            let plugin = plugin.to_owned();
            self.files
                .run(move |files| files.set_setting(&plugin, key, Value::Null));
        }
    }

    /// Hands `read` a way to look up what is saved under a key, here.
    pub(crate) fn with_saved<T>(
        &self,
        live: &Live,
        chat: Option<&ChatRef>,
        ask: impl for<'s> FnOnce(&'s (dyn Fn(&str) -> Stored<'s> + 's)) -> T,
    ) -> T {
        let app: HashMap<String, Value> = read(&self.saved)
            .iter()
            .filter(|((plugin, _), _)| *plugin == live.id)
            .map(|((_, key), value)| (key.clone(), value.clone()))
            .collect();
        let here: HashMap<String, Value> = chat
            .and_then(|chat| {
                let link = self.link(&chat.account)?;
                let saved = read(&link.saved);
                Some(
                    saved
                        .iter()
                        .filter(|((plugin, _, of), _)| *plugin == live.id && *of == chat.chat)
                        .map(|((_, key, _), value)| (key.clone(), value.clone()))
                        .collect(),
                )
            })
            .unwrap_or_default();
        ask(&|key| Stored {
            app: app.get(key),
            chat: here.get(key),
        })
    }

    /// Has a made-up plugin draw, with nothing that runs behind it.
    #[cfg(any(test, feature = "demo"))]
    pub(in crate::plugins) fn show_for_demo(
        &self,
        manifest: Manifest,
        translations: BTreeMap<String, BTreeMap<String, String>>,
    ) {
        let live = Live {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            grant: RwLock::new(Arc::new(Grant {
                consent: super::consent::Consent::of(&manifest),
                scope: authorize::Scope::EveryAccount,
                locked_chats: false,
            })),
            translations,
            blobs: blobs::Blobs::default(),
            ended: 0,
            manifest,
        };
        self.tell(News::Enabled {
            plugin: live.id.clone(),
            name: live.name.clone(),
        });
        write(&self.live).insert(live.id.clone(), Arc::new(live));
    }

    /// A dialog without the click that opens one.
    #[cfg(any(test, feature = "demo"))]
    pub(super) fn open_for_demo(&self, dialog: Dialog) {
        *lock(&self.dialog) = Some(dialog);
    }

    #[cfg(any(test, feature = "demo"))]
    pub(super) fn save_for_demo(&self, plugin: &str, key: &str, value: impl Into<Value>) {
        write(&self.saved).insert((plugin.to_owned(), key.to_owned()), value.into());
    }

    pub(crate) fn tell(&self, news: News) {
        lock(&self.news).push(news);
        self.waker.wake();
    }

    /// Runs a job on the files' thread and waits for it, but not for long: it
    /// is for the moments something is deleted or Parlo ends.
    pub fn wait_for_files(&self, job: impl FnOnce(&mut Files) + Send + 'static) {
        let (done, wait) = std::sync::mpsc::channel();
        self.files.run(move |files| {
            job(files);
            let _ = done.send(());
        });
        let _ = wait.recv_timeout(Duration::from_secs(2));
    }

    /// Ends every plugin: what they have in hand gets a moment to finish.
    pub fn close(&self) {
        self.closing.store(true, Ordering::Relaxed);
        self.shut_doors();
        // First of all: from here on their hooks fail, and one with `on-error =
        // "pass"` would let a text go because Parlo is closing.
        for link in read(&self.links).values() {
            link.send(gate::Op::Closing);
        }
        self.finish_uploads();
        wait_for(self.engine.shutdown(Duration::from_secs(2)));
        // Only now: until then what they have in hand is still filed. A worker
        // may be behind, so their hooks still count.
        let live = read(&self.live).clone();
        // Before they are gone from there, or a text would find neither.
        write(&self.away).extend(live.into_iter().map(|(id, live)| (id, (live, Away::Off))));
        write(&self.live).clear();
        // Those that did not hear of a change say their names at the next start.
        let owed: Vec<String> = lock(&self.renaming)
            .iter()
            .filter(|(_, now)| now.is_under_way())
            .map(|(plugin, _)| plugin.clone())
            .collect();
        self.wait_for_files(move |files| {
            owed.iter().for_each(|plugin| files.owe_restarted(plugin));
            files.close();
        });
    }

    /// Gives what was sent to a provider, and so was paid for, a moment to
    /// come back and be filed. Its handler may have answered long ago, and the
    /// engine does not wait for a task one leaves behind.
    fn finish_uploads(&self) {
        const PATIENCE: Duration = Duration::from_millis(1_500);
        /// Without a call for this long, a plugin has filed it. A busy machine
        /// may let it wait for its turn.
        const QUIET: Duration = Duration::from_millis(250);
        const STEP: Duration = Duration::from_millis(5);
        let uploading = || {
            lock(&self.uploads)
                .iter()
                .any(|(_, open)| !open.is_closed())
        };
        if !uploading() {
            return;
        }
        let until = Instant::now() + PATIENCE;
        let mut quiet = Instant::now();
        while Instant::now() < until && quiet.elapsed() < QUIET {
            if uploading() || self.calls.load(Ordering::Relaxed) > 0 {
                quiet = Instant::now();
            }
            std::thread::sleep(STEP);
        }
    }

    pub fn take_news(&self) -> Vec<News> {
        std::mem::take(&mut *lock(&self.news))
    }

    /// The account left Parlo, or its number did: nothing of it reaches a
    /// plugin any more, and what is under way for it is given up.
    pub fn account_gone(&self, account: &str) {
        write(&self.links).remove(account);
        self.give_up(super::engine::Place::Account(account.to_owned()));
        self.legacy_forgets(account);
        self.source_gone(account, None);
        self.tell(News::AccountGone(account.to_owned()));
    }

    /// Ends what is under way for a chat or an account the user emptied.
    fn give_up(&self, place: super::engine::Place) {
        // Detached: a handler that does not give up is ended by the engine.
        drop(self.engine.cancel(&place));
        // A task a handler left behind is not ended by that.
        lock(&self.uploads).retain(|(message, _)| {
            let chat = ChatRef {
                account: message.account.clone(),
                chat: message.chat.clone(),
            };
            !place.covers(Some(&chat))
        });
    }

    fn give_up_upload(&self, message: &MessageRef) {
        lock(&self.uploads).retain(|(of, _)| of != message);
    }

    fn uploads_moved(&self, from: &ChatRef, to: &str) {
        for (message, _) in &mut *lock(&self.uploads) {
            if message.account == from.account && message.chat == from.chat {
                to.clone_into(&mut message.chat);
            }
        }
    }

    /// Resolves once the message, its chat or its account is gone.
    fn upload_of(&self, message: &MessageRef) -> Result<oneshot::Receiver<Infallible>, Error> {
        if self.closing.load(Ordering::Relaxed) {
            return Err(unavailable("Parlo is closing"));
        }
        let (sender, ended) = oneshot::channel();
        let mut uploads = lock(&self.uploads);
        uploads.retain(|(_, sender)| !sender.is_closed());
        uploads.push((message.clone(), sender));
        Ok(ended)
    }
}

/// A call of a plugin, until it is answered or given up.
struct OpenCall(Arc<Shared>);

impl OpenCall {
    fn new(shared: &Arc<Shared>) -> Self {
        shared.calls.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(shared))
    }
}

impl Drop for OpenCall {
    fn drop(&mut self) {
        self.0.calls.fetch_sub(1, Ordering::Relaxed);
    }
}

/// How long after the user used a control of a plugin it may open a dialog.
const GESTURE: Duration = Duration::from_secs(10);

/// How much of a setting's label or description is shown, in bytes. A
/// translation can be of any size.
pub(super) const MAX_WORDS: usize = 1_024;

/// The start of `text`, no longer than `most` bytes.
pub(super) fn cut(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

/// Waits for a future, on a thread that may.
pub(super) fn wait_for<T>(future: impl Future<Output = T>) -> Option<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build();
    match runtime {
        Ok(runtime) => Some(runtime.block_on(future)),
        Err(error) => {
            log::error!("cannot wait for a plugin: {error}");
            None
        }
    }
}

pub(super) fn unavailable(message: &str) -> Error {
    Error::new(code::UNAVAILABLE, message).retryable()
}

/// What these guard is whole whatever a panic interrupted.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(in crate::plugins) fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}
