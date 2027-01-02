//! An account's worker, for plugins: it says what is in the chats now, writes
//! what plugins keep, and is where every delivery leaves from.
//!
//! A worker never waits for a plugin. Detached, all of this returns at once.

pub mod calls;
pub(super) mod changes;
pub mod looks;
pub mod made;
pub mod pace;
pub mod sends;
mod times;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use self::sends::kind_of;
use super::super::authorize::{Place, Thing, out_of_scope};
use super::super::changes::Outcome;
use super::super::condition::Facts;
use super::super::content;
use super::super::data::blobs::{About, Folder, Staged, drop_files};
use super::super::data::schedules::Schedules;
use super::super::data::store::Refused;
use super::super::data::trees::{self, StoredTree, TreeKey};
use super::super::data::{self, Writer, lifecycle, settings, store};
use super::super::engine::{Allowed, Place as Subject, Toast};
use super::super::exits::handed::{self, Source};
use super::super::legacy;
use super::super::manifest::{MESSAGES_READ, MESSAGES_SEND};
use super::super::outbox::NoBox;
use super::super::pacing;
use super::super::types::{
    CallRef, ChatRef, Error, Event as PluginEvent, ItemRef, Keep, MessageRef, MessageStored,
    Op as RecordOp, Owner, UiAction, UiKey, code,
};
use super::super::types::{Message as PluginMessage, Needed, Schedule, TicketRef};
use super::super::ui::Anchor;
use super::super::ui::tree::{self, Drawing};
use super::exits::hand;
use super::gaps::Gaps;
use super::{Link, Live, News, Shared, read, shown, write};
use crate::archive::Archive;
use crate::backend::{Command, Event};
use crate::model::Message;

/// Where the files given to programs are, beside an account's archive.
const HANDED: &str = "handed";

/// What the host asks of a worker.
pub enum Op {
    Attach {
        shared: Arc<Shared>,
        account: String,
    },
    /// Whether a plugin is on is being read. Nobody has to wait for it, but
    /// what arrives until then is kept.
    Expect {
        shared: Arc<Shared>,
        account: String,
    },
    /// No plugin is on: only the sends held from before are of interest.
    Watch {
        shared: Arc<Shared>,
        account: String,
    },
    /// A hook answered, or could not.
    Hooked {
        call: u64,
        answer: Result<String, Error>,
    },
    /// A plugin stopped. With `ends`, because the user turned it off or removed
    /// it, and what it was sending ends too.
    Gone {
        plugin: String,
        ends: bool,
    },
    /// The user finished changing a chat's setting.
    SettingChanged {
        plugin: String,
        key: String,
        chat: String,
        item: Option<String>,
    },
    /// The user ticks an item of a list for a chat, or unticks it; without
    /// one, unticks them all.
    Mark {
        plugin: String,
        key: String,
        chat: String,
        item: Option<String>,
        on: bool,
    },
    /// A list of the plugin's changed.
    Tidy {
        plugin: String,
    },
    /// Hands a message's file to another program.
    Hand {
        plugin: String,
        chat: String,
        path: PathBuf,
        name: String,
        reply: Reply<PathBuf>,
    },
    /// A message a plugin wants to read.
    Read {
        live: Arc<Live>,
        message: MessageRef,
        reply: Reply<(PluginMessage, Box<Message>)>,
    },
    /// What the plugin had nothing for at an anchor is forgotten.
    Refresh {
        plugin: String,
        anchor: Anchor,
        chat: Option<String>,
        reply: Reply<()>,
    },
    /// Something on screen has no tree of a plugin that is asked for those.
    Needed {
        plugin: String,
        needed: Needed,
    },
    /// A plugin's call about a held send.
    Outbox {
        live: Arc<Live>,
        ticket: String,
        call: OutboxCall,
        reply: Reply<Value>,
    },
    /// About a send of a plugin's own.
    Made(Box<made::Op>),
    /// The commands with files until the same with `false` are one Send.
    Together(bool),
    /// What a plugin looks for in this account.
    Look {
        live: Arc<Live>,
        look: looks::Look,
        reply: Reply<Value>,
    },
    /// Nobody waits for the answer of this delivery any more: what was sent for
    /// them and did not leave stays.
    CauseOver {
        plugin: String,
        cause: String,
    },
    /// Parlo is ending, and the plugins with it.
    Closing,
    /// A pasted picture as PNG, or that there is none.
    Picture {
        ticket: String,
        part: u32,
        png: Option<Vec<u8>>,
    },
    /// A file of a held send did not leave.
    PartLost {
        ticket: String,
        part: u32,
        cancelled: bool,
    },
    /// Whether a text went back into the message box.
    Returned {
        ticket: String,
        result: Result<(), NoBox>,
    },
    /// The user used a button of the host's on a held send.
    Card {
        ticket: String,
        press: Press,
    },
    /// Something of the held sends is due.
    Tick,
    /// The pace of the account, for its page.
    Pace(pace::Op),
    /// A plugin's code is ready, so it can take what waited for that.
    Started,
    /// No plugin is on any more.
    Detach,
    /// The user used a control.
    Act {
        plugin: String,
        action: UiAction,
        /// What was to be read where it was, for a held send.
        shown: Vec<String>,
    },
    SetTree {
        set: Box<SetTree>,
        reply: Reply<()>,
    },
    Batch {
        plugin: String,
        ops: Vec<RecordOp>,
        began: Option<i64>,
        /// The files they name, in the account's folder.
        staged: Staged,
        reply: Reply<Result<(), Refused>>,
    },
    /// `schedule.set` for this account.
    Schedule {
        plugin: String,
        schedule: Schedule,
        reply: Reply<()>,
    },
    /// Who hears of changes may be another now.
    Listen,
    /// The user resumed a plugin.
    Resumed,
    /// A plugin is done with an entry of the change log, or never had it.
    Entry {
        shared: Arc<Shared>,
        plugin: String,
        seq: i64,
        outcome: Outcome,
    },
    /// Look whether a schedule is due.
    Schedules,
    /// A plugin read the last of a call that is over.
    CallOver {
        plugin: String,
        call: Box<calls::Call>,
    },
    /// The plugin handled a `ready`, and may have lost a call that is up.
    CallAgain {
        plugin: String,
    },
    /// A schedule was handed over, and the plugin is done with it or never had
    /// it to the end.
    ScheduleOver {
        seq: i64,
        over: bool,
    },
    /// The user takes the files from the plugin's records.
    DropKept {
        plugin: String,
    },
    /// What these ids, which a plugin named, are called now.
    Canonical {
        chats: Vec<String>,
        reply: Reply<Vec<String>>,
    },
    /// The files thread found something to remove or re-key, which it cannot.
    Settle {
        reply: Reply<()>,
    },
    SetSetting {
        plugin: String,
        key: String,
        chat: String,
        value: Value,
        /// For a plugin that changes it: its next call may count on it.
        reply: Option<Reply<()>>,
    },
    /// The file of a message, downloaded first if it has to be. Answers with
    /// the message as it is called now.
    EnsureLocal {
        live: Arc<Live>,
        message: MessageRef,
        manual: bool,
        reply: FileReply,
    },
    /// A plugin takes over from a feature that was part of Parlo: the settings
    /// its chats had are to be written.
    Adopt,
    /// The plugin filed what else there was, but for what it may not see.
    FinishAdoption {
        plugin: String,
        partly: bool,
        reply: Reply<()>,
    },
    /// Messages already on screen, for the trees a plugin had for them.
    Paint(Vec<(String, Vec<String>)>),
    /// Everything the plugin keeps here goes. Answers whether it did.
    Forget {
        plugin: String,
        done: oneshot::Sender<bool>,
    },
}

/// `outbox.status`, `outbox.resolve` and `outbox.restore`.
pub enum OutboxCall {
    Status,
    Resolve {
        text: Option<String>,
        mentions: Option<Vec<String>>,
        cause: String,
    },
    Restore {
        text: Option<(String, Vec<String>)>,
        cause: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Press {
    /// With the findings whose answer was clicked, by who wrote them.
    Send(Vec<(String, String)>),
    Edit,
    Delete,
}

pub type Reply<T> = oneshot::Sender<Result<T, Error>>;

/// The message as it is called now, where its file is, and what that is.
type FileReply = Reply<(MessageRef, PathBuf, About)>;

/// A checked `ui.set` for a message or a chat.
pub struct SetTree {
    pub live: Arc<Live>,
    pub anchor: Anchor,
    pub key: UiKey,
    /// The JSON to store, and the same as it is drawn.
    pub tree: Option<(String, Drawing)>,
    pub keep: Keep,
    pub began: Option<i64>,
}

/// Says which it is and no more: the rest is the user's.
impl fmt::Debug for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Attach { .. } => "Attach",
            Self::Expect { .. } => "Expect",
            Self::Watch { .. } => "Watch",
            Self::Hooked { .. } => "Hooked",
            Self::Gone { .. } => "Gone",
            Self::SettingChanged { .. } => "SettingChanged",
            Self::Read { .. } => "Read",
            Self::Refresh { .. } => "Refresh",
            Self::Needed { .. } => "Needed",
            Self::Outbox { .. } => "Outbox",
            Self::CauseOver { .. } => "CauseOver",
            Self::Look { .. } => "Look",
            Self::Made(_) => "Made",
            Self::Together(_) => "Together",
            Self::Closing => "Closing",
            Self::Picture { .. } => "Picture",
            Self::PartLost { .. } => "PartLost",
            Self::Returned { .. } => "Returned",
            Self::Card { .. } => "Card",
            Self::Tick => "Tick",
            Self::Pace(_) => "Pace",
            Self::Started => "Started",
            Self::Detach => "Detach",
            Self::Act { .. } => "Act",
            Self::SetTree { .. } => "SetTree",
            Self::Batch { .. } => "Batch",
            Self::Schedule { .. } => "Schedule",
            Self::Listen => "Listen",
            Self::Resumed => "Resumed",
            Self::Entry { .. } => "Entry",
            Self::Schedules => "Schedules",
            Self::CallOver { .. } => "CallOver",
            Self::CallAgain { .. } => "CallAgain",
            Self::ScheduleOver { .. } => "ScheduleOver",
            Self::DropKept { .. } => "DropKept",
            Self::SetSetting { .. } => "SetSetting",
            Self::EnsureLocal { .. } => "EnsureLocal",
            Self::Adopt => "Adopt",
            Self::FinishAdoption { .. } => "FinishAdoption",
            Self::Paint(_) => "Paint",
            Self::Canonical { .. } => "Canonical",
            Self::Settle { .. } => "Settle",
            Self::Mark { .. } => "Mark",
            Self::Tidy { .. } => "Tidy",
            Self::Hand { .. } => "Hand",
            Self::Forget { .. } => "Forget",
        })
    }
}

/// The worker's side. `Default` is detached.
#[derive(Default)]
pub struct Gate {
    on: Option<On>,
    /// Stored messages plugins hear of once their batch is committed and the
    /// account's locks are known.
    waiting: RefCell<VecDeque<MessageStored>>,
    /// The same for plugins whose code is still being made ready, by plugin.
    starting: RefCell<HashMap<String, VecDeque<MessageStored>>>,
    /// Plugins may be on, which is known once their list was read: messages
    /// wait until then.
    expecting: bool,
    /// What to read for the window once the batch is committed: plugins' rows
    /// are never touched inside one, or a damaged one would take the messages
    /// of the whole batch along.
    unread: RefCell<Unread>,
    /// What the user clicked while the plugin's code was still being made
    /// ready, in order.
    early: Vec<(String, UiAction, Vec<String>)>,
    /// Who waits for a file that is being downloaded, by chat and message.
    fetching: RefCell<HashMap<(String, String), Vec<FileReply>>>,
    sends: sends::Sends,
    changes: changes::Changes,
    /// The files the account's records keep, once that folder was swept.
    folder: Option<Folder>,
    /// When the files given to programs were looked through, in Unix
    /// milliseconds.
    looked: Cell<i64>,
    schedules: RefCell<Schedules>,
    calls: calls::Calls,
    numbers: looks::Numbers,
    /// When a look at the schedules is due at the latest.
    alarm: Cell<Option<Instant>>,
    /// The plugins that have yet to hear that Parlo started.
    untold: RefCell<BTreeSet<String>>,
    /// Whether the account is connected, as of the last [`Op`].
    pub online: bool,
    /// Whether something can be sent right now.
    pub connected: bool,
}

#[derive(Default)]
struct Unread {
    /// Whether the settings chats have are, with which what is in memory has
    /// to agree: a switch that came back would send what the user ended.
    settings: bool,
    /// Whether the chats' own trees are.
    trees: bool,
    pages: Vec<(String, Vec<String>)>,
}

pub(super) struct On {
    pub(super) shared: Arc<Shared>,
    link: Arc<Link>,
    pub(super) account: String,
    /// Sends were written that the outbox has not read.
    pub(super) queued: Cell<bool>,
}

/// Stored messages that wait, for the locks of an account or for a plugin.
const MAX_WAITING: usize = 1024;
/// Clicks that wait for a plugin.
const MAX_CLICKS: usize = 64;

const MESSAGE_STORED: &str = "message.stored";

impl Gate {
    /// Hears every event on its way to the window, past the privacy gate: what
    /// the chats are, and which messages the window is about to draw.
    pub fn tap(&self, archive: &Archive, event: &Event) {
        self.hear(archive, event);
        self.pump_changes(archive);
    }

    fn hear(&self, archive: &Archive, event: &Event) {
        if matches!(
            event,
            Event::ChatCleared { .. } | Event::ChatRemoved { .. } | Event::BlocklistMapped { .. }
        ) {
            self.follow_chats();
        }
        let Some(on) = &self.on else {
            return;
        };
        match event {
            Event::Chats(chats) => self.know(archive, on, chats),
            Event::BlocklistMapped {
                from, to, chats, ..
            } => {
                on.shared.tell(News::ChatMerged {
                    from: on.chat(from),
                    to: on.chat(to),
                });
                // The download answers under the new id.
                let mut fetching = self.fetching.borrow_mut();
                let moved: Vec<_> = fetching.extract_if(|(chat, _), _| chat == from).collect();
                for ((_, id), replies) in moved {
                    fetching
                        .entry((to.clone(), id))
                        .or_default()
                        .extend(replies);
                }
                drop(fetching);
                on.shared.uploads_moved(&on.chat(from), to);
                self.rename_waiting(from, to);
                self.unread.borrow_mut().settings = true;
                self.know(archive, on, chats);
            }
            Event::ChatUpdated(chat) => {
                if let Some(known) = write(&on.link.chats).as_mut() {
                    let now = shown::chat(chat);
                    let before = known.insert(chat.id.clone(), now);
                    if before.is_some_and(|before| before != now) {
                        self.listen_again();
                    }
                }
                on.shared.hush();
                write(&on.link.names).insert(chat.id.clone(), chat.name.clone());
            }
            Event::ChatCleared { chat, .. } => {
                on.shared.source_gone(&on.account, Some(chat));
                on.shared.give_up(Subject::Chat(on.chat(chat)));
                self.settle(archive);
                // A cleared chat keeps its switches: this only looks again.
                self.unread.borrow_mut().settings = true;
                self.read(archive, on);
                on.shared.tell(News::ChatCleared(on.chat(chat)));
            }
            Event::ChatRemoved { chat } => {
                if let Some(known) = write(&on.link.chats).as_mut() {
                    known.remove(chat);
                }
                on.shared.source_gone(&on.account, Some(chat));
                on.shared.give_up(Subject::Chat(on.chat(chat)));
                self.settle(archive);
                self.unread.borrow_mut().settings = true;
                self.read(archive, on);
                on.shared.tell(News::ChatGone(on.chat(chat)));
            }
            Event::MessageDeleted { chat, id } => {
                on.shared.give_up_upload(&on.message(chat, id));
                self.settle(archive);
            }
            Event::Media {
                chat,
                message,
                card: None,
                result,
            } => {
                let waiting = self
                    .fetching
                    .borrow_mut()
                    .remove(&(chat.clone(), message.clone()));
                for reply in waiting.into_iter().flatten() {
                    let _ = reply.send(on.fetched(archive, chat, message, result));
                }
            }
            Event::Messages { chat, messages, .. } => {
                let ids = messages.iter().map(|message| message.id.clone());
                self.unread
                    .borrow_mut()
                    .pages
                    .push((chat.clone(), ids.collect()));
                self.read(archive, on);
            }
            _ => {}
        }
    }

    fn know(&self, archive: &Archive, on: &On, chats: &[crate::model::Chat]) {
        let known = on.know(chats);
        // The phone may have locked the chat of a call that is up.
        on.shared.hush();
        {
            if known != Known::Same {
                self.listen_again();
            }
            let mut unread = self.unread.borrow_mut();
            unread.settings |= known != Known::Same;
            unread.trees |= known == Known::First;
        }
        self.read(archive, on);
        if known == Known::First {
            // What came before the locks were known waits no longer.
            self.release(archive);
            self.wake_times(archive);
            // So do the sends of plugins.
            on.link.send(Op::Made(Box::new(made::Op::Resume)));
        }
    }

    /// Hands the window what it waits for, unless a batch is open.
    fn read(&self, archive: &Archive, on: &On) {
        if archive.in_batch() || !on.link.is_ready() {
            return;
        }
        let unread = self.unread.take();
        if unread.settings {
            on.read_settings(archive);
            self.listen_again();
        }
        if unread.trees {
            on.read_chat_trees(archive);
        }
        for (chat, ids) in unread.pages {
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            on.paint(archive, &chat, &ids);
        }
    }

    /// Removes what plugins kept of the messages and chats deleted so far.
    fn settle(&self, archive: &Archive) {
        if archive.in_batch() {
            return;
        }
        lifecycle::settle(archive.plugin_data());
        if let Some(on) = &self.on {
            for (chat, call) in data::calls::take_moved(archive.plugin_data()) {
                on.show_call(archive, &chat, &call);
            }
        }
        if let Some(folder) = &self.folder
            && let Err(error) = folder.tidy(archive.plugin_data())
        {
            log::warn!("could not remove files no record keeps: {error}");
        }
        if let Some(on) = &self.on
            && lifecycle::take_handed(archive.plugin_data())
        {
            self.sweep_handed(archive, &on.shared, &on.account);
        }
    }

    /// Brings the files records keep in line with the archive, once, also while
    /// every plugin is off.
    fn sweep(&mut self, archive: &Archive, shared: &Shared, account: &str) {
        if self.folder.is_some() || archive.in_batch() {
            return;
        }
        let folder = shared.account_folder(account, archive.plugin_data());
        if let Err(error) = folder.sweep(archive.plugin_data()) {
            log::warn!("could not look through the files records keep: {error}");
        }
        self.folder = Some(folder);
        self.sweep_handed(archive, shared, account);
    }

    /// Removes the files given to programs that are past their time, or whose
    /// chat is gone.
    fn sweep_handed(&self, archive: &Archive, shared: &Shared, account: &str) {
        let connection = archive.plugin_data();
        let folder = shared.beside(account, connection, HANDED);
        self.looked.set(shared.now_ms());
        if let Err(error) = handed::sweep(connection, &folder, shared.now_ms()) {
            log::warn!("could not look through the files given to programs: {error}");
        }
    }

    fn rename_waiting(&self, from: &str, to: &str) {
        let mut starting = self.starting.borrow_mut();
        let mut waiting = self.waiting.borrow_mut();
        for stored in starting.values_mut().flatten().chain(waiting.iter_mut()) {
            if stored.message.chat == from {
                to.clone_into(&mut stored.message.chat);
            }
        }
    }

    /// A message was filed as it arrived, ours or another's.
    /// `unread`: nobody read it on another device, nor did it come while Parlo
    /// was catching up.
    pub fn stored(&self, archive: &Archive, message: &Message, is_new: bool, unread: bool) {
        let of_user = is_new && message.from_me && !self.sends.is_handing();
        if of_user && !archive.in_batch() && self.sends_by_itself() {
            // The next send of a plugin keeps its distance from the user's.
            let now = self.sends.now().at;
            if let Err(error) = pacing::own(archive.plugin_data(), now) {
                log::warn!(
                    "a send could not be counted: {:?}",
                    error.sqlite_error_code()
                );
            }
        }
        let original = self.part_stored(message);
        let band = self.take_band();
        self.stored_with(archive, message, (is_new, unread), original);
        if let Some(band) = band {
            self.band_stored(archive, message, band);
        }
    }

    /// Whether a plugin that is on may send without a click.
    fn sends_by_itself(&self) -> bool {
        self.on.as_ref().is_some_and(|on| {
            let live = read(&on.shared.live);
            live.values()
                .any(|live| live.manifest.capabilities.contains(MESSAGES_SEND))
        })
    }

    fn stored_with(
        &self,
        archive: &Archive,
        message: &Message,
        (is_new, unread): (bool, bool),
        original: Option<String>,
    ) {
        if self.on.is_none() && !self.expecting {
            return;
        }
        let link = self.on.as_ref().map(|on| &*on.link);
        // The account is filled in when it leaves: it may come before that is
        // known.
        let told = told(archive, link, "", message);
        keep(
            &mut self.waiting.borrow_mut(),
            MessageStored {
                message: told.message,
                content: told.content,
                sender: told.sender,
                from_me: told.from_me,
                is_new,
                live: true,
                original,
                // Each guard hears of its own, when it is delivered.
                accepted: Vec::new(),
                unread,
                details: told.details,
            },
        );
        self.release(archive);
    }

    /// Hands plugins the messages whose rows are on the disk.
    pub fn release(&self, archive: &Archive) {
        self.release_stored(archive);
        // Parlo can stay open for weeks, and messages come all the time.
        if let Some(on) = &self.on
            && !archive.in_batch()
            && on.shared.now_ms() - self.looked.get() >= handed::LOOK
        {
            self.sweep_handed(archive, &on.shared, &on.account);
        }
        self.pump_changes(archive);
    }

    fn release_stored(&self, archive: &Archive) {
        let Some(on) = &self.on else {
            return;
        };
        if archive.in_batch() {
            return;
        }
        self.settle(archive);
        self.read(archive, on);
        // Nor while there may be plugins that are not on yet: they would miss
        // what the others hear.
        if !on.link.is_ready() || on.shared.is_opening() {
            return;
        }
        let mut starting = self.starting.borrow_mut();
        let new = self.waiting.take();
        if new.is_empty() && starting.is_empty() {
            return;
        }
        let live = on.shared.all_live();
        starting.retain(|id, _| live.iter().any(|live| live.id == *id));
        for stored in &new {
            on.meet(archive, &stored.message.chat);
        }
        for live in live {
            if !live
                .manifest
                .events
                .iter()
                .any(|entry| entry.event == MESSAGE_STORED)
            {
                continue;
            }
            let mut due = starting.remove(&live.id).unwrap_or_default();
            for stored in &new {
                keep(&mut due, stored.clone());
            }
            if on.shared.engine.status(&live.id).is_none() {
                // Its code is not ready yet: `Op::Started` says when.
                if !due.is_empty() {
                    starting.insert(live.id.clone(), due);
                }
                continue;
            }
            for mut stored in due {
                // The batch may have rolled back, or the message gone since.
                let there = archive.message(&stored.message.chat, &stored.message.id);
                if there.is_ok_and(|message| message.is_some()) {
                    stored.message.account.clone_from(&on.account);
                    stored.accepted = self.accepted_of(&stored.message.id, &live.id);
                    on.deliver(&live, &stored);
                }
            }
        }
    }

    /// The number was unlinked: plugins keep nothing of it.
    pub fn unlinked(&mut self, archive: &Archive) {
        if lifecycle::account_unlinked(archive.plugin_data()).is_err() {
            // The error is left out: SQLite's text can quote what is stored.
            log::warn!("could not remove what plugins kept of an unlinked account");
        }
        self.unlinked_changes();
        self.settle(archive);
        if let Some(folder) = &self.folder
            && let Err(error) = folder.empty()
        {
            // The next start takes the rest.
            log::warn!(
                "could not delete the files of an unlinked account: {:?}",
                error.kind()
            );
        }
        self.schedules.take();
        self.waiting.take();
        self.starting.take();
        self.early.clear();
        self.unread.take();
        self.fetching.take();
        if let Some(on) = &self.on {
            on.shared.account_gone(&on.account);
            // Another number may be linked here later.
            write(&on.link.saved).clear();
            write(&on.link.gaps).forget(|_| true);
            on.link.keeps.store(false, Ordering::Relaxed);
            write(&on.shared.links).insert(on.account.clone(), Arc::clone(&on.link));
        }
        self.forget_locks();
    }

    /// Which chats are locked is no longer known, or not yet: until the next
    /// whole list of chats, messages wait.
    pub fn forget_locks(&self) {
        if let Some(on) = &self.on {
            *write(&on.link.chats) = None;
            self.listen_again();
        }
    }

    /// `canonical` gives the id a chat goes by now.
    pub fn handle(
        &mut self,
        archive: &Archive,
        canonical: &dyn Fn(&str) -> String,
        commands: &UnboundedSender<Command>,
        op: Op,
    ) {
        match op {
            Op::Attach { shared, account } => {
                self.sweep(archive, &shared, &account);
                let link = Arc::new(Link {
                    keeps: AtomicBool::new(archive.chats().is_ok_and(|chats| !chats.is_empty())),
                    folder: shared.account_folder(&account, archive.plugin_data()),
                    commands: commands.clone(),
                    chats: Default::default(),
                    names: Default::default(),
                    // Until they were read for the first time.
                    gaps: RwLock::new(Gaps::new(true)),
                    saved: Default::default(),
                });
                write(&shared.links).insert(account.clone(), Arc::clone(&link));
                self.meet_window(archive, &shared, &account, commands);
                // A removal may have waited for this account.
                shared.files.run(|files| files.remove());
                self.expecting = false;
                self.meet_changes(&shared);
                self.on = Some(On {
                    shared,
                    link,
                    account,
                    queued: Cell::default(),
                });
            }
            Op::Expect { shared, account } => {
                self.sweep(archive, &shared, &account);
                self.meet_window(archive, &shared, &account, commands);
                self.expecting = self.on.is_none();
            }
            Op::Watch { shared, account } => {
                self.sweep(archive, &shared, &account);
                self.meet_window(archive, &shared, &account, commands);
                // The window says this once the list is read and none is on:
                // whichever is turned on from here was not there for the start.
                shared.is_launch_of(&account);
                if self.on.is_none() {
                    self.forget_listeners(archive);
                }
            }
            Op::Listen => {
                self.listen_again();
                self.pump_changes(archive);
            }
            Op::Resumed => {
                self.resume_changes();
                self.pump_changes(archive);
            }
            Op::Entry {
                shared,
                plugin,
                seq,
                outcome,
            } => self.entry_ended(archive, &shared, &plugin, seq, outcome),
            Op::Started => {
                self.resume_changes();
                self.listen_again();
                self.release(archive);
                self.wake_times(archive);
                for (plugin, action, shown) in std::mem::take(&mut self.early) {
                    self.clicked(archive, plugin, action, shown);
                }
                self.ask_early(commands);
                self.call_waited(archive);
                // What a plugin was sending waited until it runs.
                let resume = Op::Made(Box::new(made::Op::Resume));
                let _ = commands.send(Command::Plugin(Box::new(resume)));
            }
            // The worker takes these to the outbox itself.
            Op::Outbox { .. }
            | Op::Made(_)
            | Op::Hooked { .. }
            | Op::Gone { .. }
            | Op::Together(_)
            | Op::CauseOver { .. }
            | Op::Closing
            | Op::Picture { .. }
            | Op::PartLost { .. }
            | Op::Returned { .. }
            | Op::Card { .. }
            | Op::Tick => {}
            Op::Pace(op) => pace::handle(archive.plugin_data(), commands, op),
            Op::Detach => {
                // The last plugin was turned off, and `Op::Gone` may come only
                // after this.
                let lost: BTreeSet<String> =
                    self.early.drain(..).map(|(plugin, ..)| plugin).collect();
                if let Some(on) = self.on.take() {
                    lost.iter().for_each(|plugin| on.lost_a_click(plugin));
                    write(&on.shared.links).remove(&on.account);
                    self.calls_unheard(&on.shared, &on.account);
                    self.forget_listeners(archive);
                }
                self.expecting = false;
                self.waiting.take();
                self.starting.take();
                self.unread.take();
                self.fetching.take();
            }
            Op::Act {
                plugin,
                action,
                shown,
            } => self.clicked(archive, plugin, action, shown),
            Op::SettingChanged {
                plugin,
                key,
                chat,
                item,
            } => {
                if let Some(on) = &self.on {
                    let chat = Some(on.chat(&chat));
                    on.shared.tell_changed(&plugin, &key, chat, item);
                }
            }
            Op::Mark {
                plugin,
                key,
                chat,
                item,
                on: ticked,
            } => {
                if let Some(on) = &self.on
                    && item.is_some()
                    && on.are_marks_lost(&plugin, &key, &chat)
                    && !archive.in_batch()
                {
                    on.read_settings(archive);
                    self.listen_again();
                }
                if let Some(on) = &self.on
                    && let Some(value) = on.marked(&plugin, &key, &chat, item.as_deref(), ticked)
                {
                    let of = on.chat(&chat);
                    let saved =
                        on.set_setting(archive, plugin.clone(), key.clone(), chat, value, |_| {
                            Ok(())
                        });
                    if saved.is_ok() {
                        on.shared.tell_changed(&plugin, &key, Some(of), item);
                    }
                }
            }
            Op::Tidy { plugin } => {
                if let Some(on) = &self.on
                    && !archive.in_batch()
                {
                    let changed = on.tidy_choices(archive.plugin_data(), Some(&plugin));
                    if !changed.is_empty() {
                        on.read_settings(archive);
                    }
                    for (plugin, key, chat) in changed {
                        on.shared
                            .tell_changed(&plugin, &key, Some(on.chat(&chat)), None);
                    }
                }
            }
            Op::Hand {
                plugin,
                chat,
                path,
                name,
                reply,
            } => {
                if let Some(on) = &self.on {
                    let connection = archive.plugin_data();
                    let folder = on.shared.beside(&on.account, connection, HANDED);
                    let source = Source {
                        path: &path,
                        chat: &chat,
                    };
                    let handed = hand(&on.shared, connection, &folder, &plugin, source, &name);
                    let _ = reply.send(handed);
                }
            }
            Op::Read {
                live,
                message,
                reply,
            } => {
                if let Some(on) = &self.on {
                    let chat = canonical(&message.chat);
                    let _ = reply.send(on.read_message(archive, &live, &chat, &message.id));
                }
            }
            Op::Look { live, look, reply } => {
                self.look(archive, canonical, commands, live, look, reply);
            }
            Op::Refresh {
                plugin,
                anchor,
                chat,
                reply,
            } => {
                let forgotten = trees::forget_empty(
                    archive.plugin_data(),
                    &plugin,
                    anchor.literal(),
                    tree::EMPTY,
                    chat.as_deref(),
                );
                let _ = reply.send(forgotten.map_err(Error::from));
            }
            Op::Needed { plugin, needed } => {
                if let Some(on) = &self.on {
                    on.ask_for(archive, &plugin, needed);
                }
            }
            Op::SetTree { set, reply } => {
                if let Some(on) = &self.on {
                    let done = match &set.key {
                        UiKey::Ticket(ticket) => {
                            let ticket = ticket.ticket.clone();
                            self.set_ticket_tree(archive, on, &ticket, *set)
                        }
                        _ => on.set_tree(archive, canonical, *set),
                    };
                    let _ = reply.send(done);
                }
            }
            Op::EnsureLocal {
                live,
                message,
                manual,
                reply,
            } => {
                let Some(on) = &self.on else { return };
                let chat = canonical(&message.chat);
                match on.local(archive, &live, &chat, &message.id) {
                    Ok(None) if !self.online => {
                        let error = Error::new(code::OFFLINE, "Parlo is not connected");
                        let _ = reply.send(Err(error.retryable()));
                    }
                    Ok(None) => {
                        let key = (chat.clone(), message.id.clone());
                        self.fetching
                            .borrow_mut()
                            .entry(key)
                            .or_default()
                            .push(reply);
                        // One already under way answers for both.
                        let _ = commands.send(Command::Download {
                            manual,
                            card: None,
                            chat,
                            message: message.id,
                        });
                    }
                    Ok(Some((path, about))) => {
                        let message = on.message(&chat, &message.id);
                        let _ = reply.send(Ok((message, path, about)));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            Op::Batch {
                plugin,
                ops,
                began,
                staged,
                reply,
            } => {
                if let Some(on) = &self.on {
                    let done = on.batch(archive, canonical, &plugin, &ops, began, staged);
                    let _ = reply.send(Ok(done));
                }
            }
            Op::Schedule {
                plugin,
                schedule,
                reply,
            } => {
                let set = self.set_schedule(archive, &plugin, &schedule);
                let _ = reply.send(set);
            }
            Op::Schedules => {
                self.alarm.set(None);
                self.wake_times(archive);
            }
            Op::CallOver { plugin, call } => self.tell_over(plugin, *call),
            Op::CallAgain { plugin } => self.call_again(archive, &plugin),
            Op::ScheduleOver { seq, over } => self.schedule_over(archive, seq, over),
            Op::DropKept { plugin } => {
                if let Err(error) = drop_files(archive.plugin_data(), &plugin) {
                    log::warn!("could not take the files from a plugin's records: {error}");
                }
                self.settle(archive);
            }
            Op::Canonical { chats, reply } => {
                let _ = reply.send(Ok(chats.iter().map(|chat| canonical(chat)).collect()));
            }
            Op::Settle { reply } => {
                let _ = reply.send(data::settled(archive.plugin_data()).map_err(Error::from));
            }
            Op::SetSetting {
                plugin,
                key,
                chat,
                value,
                reply,
            } => {
                if let Some(on) = &self.on {
                    let also = |_: &rusqlite::Connection| self.listen_within(archive, on);
                    let saved = on.set_setting(archive, plugin, key, chat, value, also);
                    // What did not commit is asked again.
                    self.listen_again();
                    if let Some(reply) = reply {
                        let _ = reply.send(saved);
                    }
                    self.pump_changes(archive);
                }
            }
            Op::Adopt => {
                if let Some(on) = &self.on {
                    write(&on.link.gaps).reads();
                }
                self.unread.borrow_mut().settings = true;
                if let Some(on) = &self.on {
                    self.read(archive, on);
                }
            }
            Op::FinishAdoption {
                plugin,
                partly,
                reply,
            } => {
                let finished = legacy::finish(archive.plugin_data(), &plugin, partly);
                if let Some(on) = &self.on
                    && finished.is_ok()
                {
                    on.shared.ask_for_old(&plugin);
                }
                let _ = reply.send(finished.map_err(Error::from));
            }
            Op::Paint(pages) => {
                if let Some(on) = &self.on
                    && on.link.is_ready()
                {
                    let mut unread = self.unread.borrow_mut();
                    unread.pages.extend(pages);
                    // A plugin that is on only now may have some for chats.
                    unread.trees = true;
                    drop(unread);
                    self.read(archive, on);
                }
            }
            Op::Forget { plugin, done } => {
                // A part at a time, and never in a batch, so that messages
                // are not kept waiting.
                let forgotten = if archive.in_batch() {
                    Ok(false)
                } else {
                    data::forget_some(archive.plugin_data(), &plugin)
                };
                match forgotten {
                    Ok(false) => {
                        let again = Op::Forget { plugin, done };
                        let _ = commands.send(Command::Plugin(Box::new(again)));
                    }
                    ended => {
                        self.settle(archive);
                        // Before the answer: it may be installed again then.
                        self.unread.borrow_mut().settings = true;
                        if let Some(on) = &self.on {
                            self.read(archive, on);
                        }
                        let _ = done.send(ended.is_ok());
                    }
                }
            }
        }
    }
}

impl Gate {
    /// Hands a plugin what the user clicked, or keeps it until its code is
    /// ready: compiling takes seconds, and the engine takes nothing before.
    fn clicked(&mut self, archive: &Archive, plugin: String, action: UiAction, shown: Vec<String>) {
        let Some(on) = &self.on else { return };
        let is_live = on.shared.live(&plugin).is_some();
        if is_live && on.shared.engine.status(&plugin).is_none() {
            if self.early.len() < MAX_CLICKS {
                self.early.push((plugin, action, shown));
            } else {
                on.lost_a_click(&plugin);
            }
            return;
        }
        let ticket = match &action.key {
            UiKey::Ticket(ticket) => Some(ticket.ticket.clone()),
            _ => None,
        };
        let chat = match &action.key {
            UiKey::Message(message) => Some(on.chat(&message.chat)),
            UiKey::Chat(chat) => Some(on.chat(&chat.chat)),
            UiKey::Ticket(ticket) => Some(super::chat_of(ticket)),
            UiKey::Item(item) => Some(super::chat_of_item(item)),
            UiKey::Call(call) => Some(super::chat_of_call(call)),
            UiKey::Default(_) => None,
        };
        let act = || on.act(archive, &plugin, action);
        if let Some(delivery) = on.shared.gestured(&plugin, chat, act)
            && let Some(ticket) = ticket
        {
            self.sends.acted(&plugin, &ticket, &delivery, shown);
        }
    }

    /// The plugin is off, so what was clicked before it could begin is lost.
    fn lose_early(&mut self, plugin: &str) {
        let lost = self.early.extract_if(.., |(of, _, _)| of == plugin).count();
        if let Some(on) = &self.on
            && lost > 0
        {
            on.lost_a_click(plugin);
        }
    }
}

/// A message as plugins know it. The names are those of the chats; for one
/// without, what came with the message.
fn told(archive: &Archive, link: Option<&Link>, account: &str, message: &Message) -> PluginMessage {
    let name = |id: &str, came: Option<&str>| {
        let known = link.and_then(|link| read(&link.names).get(id).cloned());
        known
            .filter(|name| !name.is_empty())
            .or_else(|| came.map(str::to_owned))
            .unwrap_or_default()
    };
    let view_once = archive.plugin_view_once(&message.chat, &message.id);
    // One that cannot be read counts as one: it is only passed on less.
    content::message(message, account, view_once.unwrap_or(true), name)
}

fn left_out_unless(agreed: bool, anchor: Anchor) -> Result<(), Error> {
    if agreed {
        return Ok(());
    }
    Err(Error::new(
        code::OUT_OF_SCOPE,
        format!(
            "the manifest's `when` of {} leaves this message out",
            anchor.literal()
        ),
    ))
}

fn keep(waiting: &mut VecDeque<MessageStored>, stored: MessageStored) {
    if waiting.len() == MAX_WAITING {
        waiting.pop_front();
    }
    waiting.push_back(stored);
}

/// What a whole list of chats told of the one before.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Known {
    First,
    /// Some chats are gone, deleted or merged into others.
    Fewer,
    Same,
}

impl On {
    fn lost_a_click(&self, plugin: &str) {
        self.shared.tell(News::Toast {
            plugin: plugin.to_owned(),
            toast: Toast::ActionLost,
        });
    }

    fn chat(&self, chat: &str) -> ChatRef {
        ChatRef {
            account: self.account.clone(),
            chat: chat.to_owned(),
        }
    }

    fn ticket(&self, chat: &str, ticket: &str) -> TicketRef {
        TicketRef {
            account: self.account.clone(),
            chat: chat.to_owned(),
            ticket: ticket.to_owned(),
        }
    }

    fn message(&self, chat: &str, id: &str) -> MessageRef {
        MessageRef {
            account: self.account.clone(),
            chat: chat.to_owned(),
            id: id.to_owned(),
        }
    }

    /// Where the file of a message is, or none while it is not here.
    fn local(
        &self,
        archive: &Archive,
        live: &Live,
        chat: &str,
        id: &str,
    ) -> Result<Option<(PathBuf, About)>, Error> {
        self.allow(archive, live, Thing::Call(MESSAGES_READ), chat)?;
        let message = archive
            .message(chat, id)
            .map_err(|_| Error::new(code::FAILED, "the message could not be read"))?
            .ok_or_else(|| Error::new(code::GONE, "the message was removed"))?;
        let media = message
            .content
            .media()
            .ok_or_else(|| Error::new(code::INVALID_PARAMS, "the message has no file"))?;
        let path = media.path.clone().filter(|path| path.is_file());
        Ok(path.map(|path| (path, About::from(&content::content(&message.content)))))
    }

    fn fetched(
        &self,
        archive: &Archive,
        chat: &str,
        id: &str,
        result: &Result<PathBuf, String>,
    ) -> Result<(MessageRef, PathBuf, About), Error> {
        match result {
            Ok(path) => {
                let message = archive.message(chat, id).ok().flatten();
                let about = message.map(|message| About::from(&content::content(&message.content)));
                Ok((
                    self.message(chat, id),
                    path.clone(),
                    about.unwrap_or_default(),
                ))
            }
            // What went wrong is worded for the reader of the bubble, and may
            // name a folder of theirs.
            Err(_) => {
                Err(Error::new(code::MEDIA_EXPIRED, "the file could not be downloaded").retryable())
            }
        }
    }

    /// The first message of a chat can come before the window is told of it.
    fn meet(&self, archive: &Archive, chat: &str) {
        if self.link.chat(chat).is_none()
            && let Ok(Some(row)) = archive.chat(chat)
            && let Some(known) = write(&self.link.chats).as_mut()
        {
            known.insert(row.id.clone(), shown::chat(&row));
        }
    }

    /// Takes in the whole list of chats. From the first one on, the account has
    /// something to tell plugins.
    fn know(&self, chats: &[crate::model::Chat]) -> Known {
        let now: HashMap<_, _> = chats
            .iter()
            .map(|chat| (chat.id.clone(), shown::chat(chat)))
            .collect();
        *write(&self.link.names) = chats
            .iter()
            .map(|chat| (chat.id.clone(), chat.name.clone()))
            .collect();
        let before = write(&self.link.chats).replace(now);
        let Some(before) = before else {
            return Known::First;
        };
        let known: HashSet<&str> = chats.iter().map(|chat| chat.id.as_str()).collect();
        let mut same = Known::Same;
        for gone in before.keys().filter(|id| !known.contains(id.as_str())) {
            self.shared.tell(News::ChatGone(self.chat(gone)));
            same = Known::Fewer;
        }
        same
    }

    /// Whether what is ticked in a chat has to be read first.
    pub(super) fn are_marks_lost(&self, plugin: &str, key: &str, chat: &str) -> bool {
        let at = (plugin.to_owned(), key.to_owned(), chat.to_owned());
        read(&self.link.gaps).is_lost(&at)
    }

    /// Has what is in memory of the chats' settings agree with what is stored.
    fn read_settings(&self, archive: &Archive) {
        let queued = self
            .shared
            .adopt_chats(&self.account, archive.plugin_data());
        if queued {
            self.queued.set(true);
            self.link.send(Op::Tick);
        }
        if !archive.in_batch() {
            self.tidy_choices(archive.plugin_data(), None);
        }
        match settings::settings(archive.plugin_data()) {
            Ok((saved, damaged)) => {
                *write(&self.link.saved) = saved
                    .into_iter()
                    .filter_map(|saved| Some(((saved.plugin, saved.key, saved.chat?), saved.value)))
                    .collect();
                let damaged = damaged.into_iter();
                let damaged = damaged.filter_map(|(plugin, key, chat)| Some((plugin, key, chat?)));
                // Last: whoever sees it goes by what is above.
                let (was_lost, new) = write(&self.link.gaps).were_read(damaged.collect());
                let new = new.into_iter().map(|(plugin, key, _)| (plugin, key));
                self.shared.tell_damaged(new);
                if was_lost {
                    self.shared.settings_are_back();
                }
            }
            Err(error) => {
                // What was read before may be old: a hook that depends on it
                // counts as one that cannot look.
                if write(&self.link.gaps).failed() {
                    log::warn!("could not read the settings chats have for plugins: {error}");
                }
            }
        }
    }

    /// What plugins stored for the chats themselves.
    fn read_chat_trees(&self, archive: &Archive) {
        let chats: Vec<String> = read(&self.link.chats)
            .iter()
            .flatten()
            .map(|(id, _)| id.clone())
            .collect();
        let chats: Vec<&str> = chats.iter().map(String::as_str).collect();
        match trees::chat_trees(archive.plugin_data(), &chats) {
            Ok(trees) => trees
                .into_iter()
                .for_each(|tree| self.loaded(archive, tree)),
            Err(error) => log::warn!("could not read what plugins drew for chats: {error}"),
        }
    }

    /// Hands the window the stored trees of a page of messages, and what
    /// plugins put between them.
    fn paint(&self, archive: &Archive, chat: &str, ids: &[&str]) {
        match trees::item_trees(archive.plugin_data(), chat) {
            Ok(trees) => trees
                .into_iter()
                .for_each(|tree| self.loaded(archive, tree)),
            Err(error) => log::warn!("could not read what plugins put in a chat: {error}"),
        }
        match data::calls::of_page(archive.plugin_data(), chat, ids) {
            Ok(calls) if !calls.is_empty() => {
                for (_, call) in &calls {
                    self.show_call(archive, chat, call);
                }
            }
            Ok(_) => {}
            Err(error) => log::warn!("could not read which calls a page has: {error}"),
        }
        let content = |id: &str| archive.plugin_print(chat, id).ok().flatten();
        match trees::message_trees(archive.plugin_data(), chat, ids, content) {
            Ok(trees) => trees
                .into_iter()
                .for_each(|tree| self.loaded(archive, tree)),
            Err(error) => log::warn!("could not read what plugins drew for messages: {error}"),
        }
    }

    fn loaded(&self, archive: &Archive, stored: StoredTree) {
        // One of a plugin that is off, or of a newer Parlo, waits for it.
        let Some(anchor) = Anchor::from_literal(&stored.anchor)
            .filter(|_| self.shared.live(&stored.plugin).is_some())
        else {
            return;
        };
        let Ok(drawing) = tree::parse(anchor, &stored.tree) else {
            return;
        };
        let mut drawing = drawing;
        let (key, content) = if let Some((item, at)) = stored.item {
            drawing = drawing.at(at, false);
            let key = UiKey::Item(ItemRef {
                account: self.account.clone(),
                chat: stored.chat,
                item,
            });
            (key, None)
        } else if let Some(call) = stored.call {
            let key = UiKey::Call(CallRef {
                account: self.account.clone(),
                chat: stored.chat,
                call,
            });
            (key, None)
        } else if stored.message.is_empty() {
            (UiKey::Chat(self.chat(&stored.chat)), None)
        } else {
            let content = self.on_screen(archive, &stored.chat, &stored.message);
            let key = UiKey::Message(MessageRef {
                account: self.account.clone(),
                chat: stored.chat,
                id: stored.message,
            });
            (key, content)
        };
        self.shared.tell(News::Loaded {
            plugin: stored.plugin,
            anchor,
            key,
            drawing,
            content,
        });
    }

    /// The print the window compares a message's tree with.
    fn on_screen(&self, archive: &Archive, chat: &str, id: &str) -> Option<trees::Fingerprint> {
        let message = archive.message(chat, id).ok().flatten()?;
        Some(shown::print(&message.content))
    }

    /// Whether the plugin may do this in the chat, which has to be there. The
    /// answer comes from the archive, not from what was heard of it.
    fn allow(
        &self,
        archive: &Archive,
        live: &Live,
        thing: Thing<'_>,
        chat: &str,
    ) -> Result<(), Error> {
        let row = archive
            .chat(chat)
            .map_err(|_| Error::new(code::FAILED, "the chat could not be read"))?
            // Before the locks are known, no chat is anyone's to see.
            .filter(|_| self.link.is_ready())
            .ok_or_else(out_of_scope)?;
        let place = Place::Chat {
            account: &self.account,
            chat,
            locked: row.locked,
        };
        self.shared.allow(live, thing, place)
    }

    /// The same for what belongs to a call, which there can be with someone who
    /// has no chat yet.
    fn allow_of_call(
        &self,
        archive: &Archive,
        live: &Live,
        thing: Thing<'_>,
        chat: &str,
        call: &str,
    ) -> Result<(), Error> {
        match archive.chat(chat) {
            Ok(None) => {
                let call = CallRef {
                    account: self.account.clone(),
                    chat: chat.to_owned(),
                    call: call.to_owned(),
                };
                self.shared.allow_of_call(live, thing, &call)
            }
            _ => self.allow(archive, live, thing, chat),
        }
    }

    fn live(&self, plugin: &str) -> Result<Arc<Live>, Error> {
        self.shared
            .live(plugin)
            .ok_or_else(|| super::unavailable("the plugin is off"))
    }

    /// Whether a message is one the user agreed to see changed at `anchor`:
    /// what the manifest's `when` says of messages and chats is a promise.
    fn agreed(
        &self,
        archive: &Archive,
        live: &Live,
        anchor: Anchor,
        chat: &str,
        id: &str,
    ) -> Result<(), Error> {
        let unread = |_| Error::new(code::FAILED, "the message could not be read");
        let message = archive.message(chat, id).map_err(unread)?;
        let known = archive.chat(chat).map_err(unread)?;
        let (Some(message), Some(known)) = (message, known) else {
            return Err(Error::new(code::GONE, "the message was removed"));
        };
        let facts = shown::facts(&message, shown::chat(&known).kind);
        left_out_unless(live.contributes_for(anchor, &facts), anchor)
    }

    /// The same for a call, which may have no message yet.
    fn agreed_to_call(
        &self,
        live: &Live,
        anchor: Anchor,
        chat: &str,
        from_me: bool,
    ) -> Result<(), Error> {
        let facts = Facts {
            kind: Some("call"),
            from_me: Some(from_me),
            chat_kind: Some(
                self.link
                    .chat(chat)
                    .map_or_else(|| kind_of(chat), |chat| chat.kind),
            ),
            has_text: Some(false),
            mention: None,
        };
        left_out_unless(live.contributes_for(anchor, &facts), anchor)
    }

    fn set_tree(
        &self,
        archive: &Archive,
        canonical: &dyn Fn(&str) -> String,
        set: SetTree,
    ) -> Result<(), Error> {
        let mut item = None;
        let mut call = None;
        let (chat, id) = match &set.key {
            UiKey::Message(message) => {
                let chat = canonical(&message.chat);
                call = data::calls::call_of(archive.plugin_data(), &chat, &message.id)?;
                (chat, call.is_none().then(|| message.id.clone()))
            }
            UiKey::Call(of) => {
                call = Some(of.call.clone());
                (canonical(&of.chat), None)
            }
            UiKey::Chat(chat) => (canonical(&chat.chat), None),
            UiKey::Item(of) => {
                item = Some(of.item.clone());
                (canonical(&of.chat), None)
            }
            UiKey::Ticket(_) | UiKey::Default(_) => {
                return Err(Error::new(code::FAILED, "not of a chat or a message"));
            }
        };
        let thing = Thing::Tree(set.anchor.literal());
        match &call {
            Some(call) => self.allow_of_call(archive, &set.live, thing, &chat, call)?,
            None => self.allow(archive, &set.live, thing, &chat)?,
        }
        let known = match &call {
            Some(call) => {
                let known = data::calls::find(archive.plugin_data(), &chat, call)?;
                Some(known.ok_or_else(|| Error::new(code::GONE, "the call was removed"))?)
            }
            None => None,
        };
        let (key, stored, content) = match &id {
            None if let Some(call) = &call => {
                let key = UiKey::Call(CallRef {
                    account: self.account.clone(),
                    chat: chat.clone(),
                    call: call.clone(),
                });
                let chat = &chat;
                (key, TreeKey::Call { chat, call }, None)
            }
            Some(id) => {
                let print = archive
                    .plugin_print(&chat, id)
                    .map_err(|_| Error::new(code::FAILED, "the message could not be read"))?
                    .ok_or_else(|| Error::new(code::GONE, "the message was removed"))?;
                let key = UiKey::Message(MessageRef {
                    account: self.account.clone(),
                    chat: chat.clone(),
                    id: id.clone(),
                });
                let stored = TreeKey::Message {
                    chat: &chat,
                    id,
                    content: print,
                };
                (key, stored, self.on_screen(archive, &chat, id))
            }
            None => match &item {
                Some(item) => {
                    let at = match &set.tree {
                        Some((_, Drawing::Band(tree))) => Some(tree.at()),
                        _ => None,
                    };
                    let key = UiKey::Item(ItemRef {
                        account: self.account.clone(),
                        chat: chat.clone(),
                        item: item.clone(),
                    });
                    let chat = &chat;
                    (key, TreeKey::Item { chat, item, at }, None)
                }
                None => (UiKey::Chat(self.chat(&chat)), TreeKey::Chat(&chat), None),
            },
        };
        if let Some(id) = &id
            && let Some((_, drawing)) = &set.tree
            && !matches!(drawing, Drawing::Band(tree) if tree.is_blank())
        {
            self.agreed(archive, &set.live, set.anchor, &chat, id)?;
        }
        if let Some(known) = known
            && set.tree.is_some()
        {
            self.agreed_to_call(&set.live, set.anchor, &chat, known.from_me)?;
        }
        // A stored tree is checked where it is written.
        if set.keep == Keep::Session
            && lifecycle::emptied_since(archive.plugin_data(), &chat, set.began)
                .map_err(|_| Error::new(code::FAILED, "the chat could not be read"))?
        {
            return Err(Error::new(code::GONE, "the chat was cleared"));
        }
        let (json, drawing) = set
            .tree
            .map_or((None, None), |(json, drawing)| (Some(json), Some(drawing)));
        if set.keep == Keep::Stored {
            let writer = Writer {
                plugin: &set.live.id,
                began: set.began,
            };
            trees::set_tree(
                archive.plugin_data(),
                &writer,
                set.anchor.literal(),
                stored,
                json.as_deref(),
            )?;
        }
        self.shared.tell(News::Set {
            plugin: set.live.id.clone(),
            anchor: set.anchor,
            key,
            drawing,
            keep: set.keep,
            content,
        });
        Ok(())
    }

    fn batch(
        &self,
        archive: &Archive,
        canonical: &dyn Fn(&str) -> String,
        plugin: &str,
        ops: &[RecordOp],
        began: Option<i64>,
        staged: Staged,
    ) -> Result<(), Refused> {
        let refuse = |error: Error| Refused::Error(error.into());
        let live = self.live(plugin).map_err(refuse)?;
        let mut checked = HashSet::new();
        for op in ops {
            let owner = match op {
                RecordOp::Put(record) => &record.at.owner,
                RecordOp::Delete(at) => &at.owner,
            };
            let chat = match owner {
                Owner::Message(message) => canonical(&message.chat),
                Owner::Chat(chat) => canonical(&chat.chat),
                Owner::Ticket(ticket) => canonical(&ticket.chat),
                Owner::Call(call) => canonical(&call.chat),
                Owner::None(_) => {
                    self.shared
                        .allow(&live, Thing::Own, Place::Account(&self.account))
                        .map_err(refuse)?;
                    continue;
                }
            };
            if checked.contains(&chat) {
                continue;
            }
            let allowed = match owner {
                Owner::Call(call) => {
                    self.allow_of_call(archive, &live, Thing::Own, &chat, &call.call)
                }
                _ => self.allow(archive, &live, Thing::Own, &chat),
            };
            allowed.map_err(refuse)?;
            if !matches!(owner, Owner::Call(_)) {
                checked.insert(chat);
            }
        }
        let store = store::Store {
            account: Some(&self.account),
            connection: archive.plugin_data(),
            folder: &self.link.folder,
        };
        store::batch(store, &Writer { plugin, began }, ops, staged)
    }

    fn set_setting(
        &self,
        archive: &Archive,
        plugin: String,
        key: String,
        chat: String,
        value: Value,
        also: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<()>,
    ) -> Result<(), Error> {
        // In memory first: `also` asks what holds from now on.
        let at = (plugin.clone(), key.clone(), chat.clone());
        let put = |value: Option<Value>| {
            let mut saved = write(&self.link.saved);
            match value {
                Some(value) => saved.insert(at.clone(), value),
                None => saved.remove(&at),
            }
        };
        let before = put(Some(value.clone()).filter(|value| !value.is_null()));
        let saved = settings::set_setting(
            archive.plugin_data(),
            &plugin,
            &key,
            Some(&chat),
            Some(&value).filter(|value| !value.is_null()),
            also,
        );
        match saved {
            Ok(()) => {
                write(&self.link.gaps).saved(at);
                self.shared.waker.wake();
                Ok(())
            }
            Err(error) => {
                put(before);
                log::warn!("could not save a plugin's setting for a chat: {error}");
                self.shared
                    .tell(News::Failed("Could not save the setting".to_owned()));
                Err(error.into())
            }
        }
    }

    /// Answers the `id` of the delivery that tells the plugin.
    fn act(&self, archive: &Archive, plugin: &str, action: UiAction) -> Option<String> {
        let lost = || {
            self.lost_a_click(plugin);
            None
        };
        let chat = match &action.key {
            UiKey::Message(message) => ChatRef {
                account: message.account.clone(),
                chat: message.chat.clone(),
            },
            UiKey::Chat(chat) => chat.clone(),
            UiKey::Ticket(ticket) => super::chat_of(ticket),
            UiKey::Item(item) => super::chat_of_item(item),
            UiKey::Call(call) => super::chat_of_call(call),
            UiKey::Default(_) => return self.act_anywhere(plugin, action),
        };
        let (Ok(live), Some(anchor)) = (self.live(plugin), Anchor::from_literal(&action.anchor))
        else {
            return lost();
        };
        if self
            .allow(archive, &live, Thing::Action(anchor.literal()), &chat.chat)
            .is_err()
        {
            return lost();
        }
        let began = lifecycle::began();
        let shared = Arc::downgrade(&self.shared);
        let id = plugin.to_owned();
        let allowed: Allowed = Arc::new(move || {
            shared.upgrade().is_some_and(|shared| {
                shared.live(&id).is_some_and(|live| {
                    shared
                        .allow_chat(&live, Thing::Action(anchor.literal()), &chat)
                        .is_ok()
                })
            })
        });
        self.shared
            .engine
            .action(plugin, action, Some(began), allowed)
    }

    /// An action about no chat, in the plugin's settings or a dialog.
    fn act_anywhere(&self, plugin: &str, action: UiAction) -> Option<String> {
        let live = self.live(plugin).ok()?;
        let anchor = Anchor::from_literal(&action.anchor)
            .filter(|anchor| matches!(anchor, Anchor::SettingsBand | Anchor::Dialog))?;
        let thing = Thing::Action(anchor.literal());
        self.shared.allow(&live, thing, Place::App).ok()?;
        let began = lifecycle::began();
        let (shared, id) = (Arc::downgrade(&self.shared), plugin.to_owned());
        let allowed: Allowed = Arc::new(move || {
            shared.upgrade().is_some_and(|shared| {
                shared.live(&id).is_some_and(|live| {
                    let thing = Thing::Action(anchor.literal());
                    shared.allow(&live, thing, Place::App).is_ok()
                })
            })
        });
        self.shared
            .engine
            .action(plugin, action, Some(began), allowed)
    }

    /// A message as plugins know it.
    fn read_message(
        &self,
        archive: &Archive,
        live: &Live,
        chat: &str,
        id: &str,
    ) -> Result<(PluginMessage, Box<Message>), Error> {
        self.allow(archive, live, Thing::Call(MESSAGES_READ), chat)?;
        let message = archive
            .message(chat, id)
            .map_err(|_| Error::new(code::FAILED, "the message could not be read"))?
            .ok_or_else(|| Error::new(code::GONE, "the message was removed"))?;
        let told = told(archive, Some(&self.link), &self.account, &message);
        Ok((told, Box::new(message)))
    }

    /// Asks a plugin for a tree that is missing on screen. The window asks
    /// once, so one that may not be asked is simply not.
    fn ask_for(&self, archive: &Archive, plugin: &str, needed: Needed) {
        let (Ok(live), Some(anchor)) = (self.live(plugin), Anchor::from_literal(&needed.anchor))
        else {
            return;
        };
        let chat = match &needed.key {
            UiKey::Message(message) => Some(self.chat(&message.chat)),
            UiKey::Chat(chat) => Some(chat.clone()),
            UiKey::Ticket(ticket) => Some(super::chat_of(ticket)),
            UiKey::Item(item) => Some(super::chat_of_item(item)),
            UiKey::Call(call) => Some(super::chat_of_call(call)),
            UiKey::Default(_) => None,
        };
        let thing = Thing::Tree(anchor.literal());
        if let Some(chat) = &chat
            && self.allow(archive, &live, thing, &chat.chat).is_err()
        {
            return;
        }
        // The plugin does not know yet what the feature had made of it, and
        // would have it made again: paid for, and in the place of the old one.
        if let UiKey::Message(message) = &needed.key
            && let Some(feature) = self.shared.is_filing(plugin, &self.account)
            && legacy::archive::waits(archive.plugin_data(), feature, &message.chat, &message.id)
                .unwrap_or(false)
        {
            return;
        }
        let Ok(payload) = serde_json::to_value(&needed) else {
            return;
        };
        let (shared, id, of) = (Arc::downgrade(&self.shared), live.id.clone(), chat.clone());
        let allowed: Allowed = Arc::new(move || {
            shared.upgrade().is_some_and(|shared| {
                shared.live(&id).is_some_and(|live| {
                    let thing = Thing::Tree(anchor.literal());
                    match &of {
                        Some(chat) => shared.allow_chat(&live, thing, chat).is_ok(),
                        None => shared.allow(&live, thing, Place::App).is_ok(),
                    }
                })
            })
        });
        let began = Some(lifecycle::began());
        self.shared
            .engine
            .needed(plugin, chat, payload, began, allowed);
    }

    fn deliver(&self, live: &Arc<Live>, stored: &MessageStored) {
        let text = content::text_told(&stored.content);
        let has_text = text.is_some_and(|text| !text.trim().is_empty());
        let named = text.map_or(Some(false), |text| {
            self.shared.names_one(&live.id, text, true)
        });
        // Asked again when its turn comes, which is after its `ready`.
        let unsure = text.filter(|_| named.is_none()).map(str::to_owned);
        let chat = self.chat(&stored.message.chat);
        let kind = content::kind_told(&stored.content);
        let from_me = stored.from_me;
        let shared = Arc::downgrade(&self.shared);
        let id = live.id.clone();
        let of = chat.clone();
        let queued = AtomicBool::new(false);
        let allowed: Allowed = Arc::new(move || {
            let may_be = !queued.swap(true, Ordering::Relaxed);
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            let Some(live) = shared.live(&id) else {
                return false;
            };
            let Ok(facts) = shared.allow_chat(&live, Thing::Event(MESSAGE_STORED), &of) else {
                return false;
            };
            let named = named.or_else(|| {
                let text = unsure.as_deref()?;
                shared.names_one(&id, text, true)
            });
            let facts = Facts {
                kind: Some(kind),
                from_me: Some(from_me),
                chat_kind: Some(facts.kind),
                has_text: Some(has_text),
                // One that may be for it is queued, and given only when it is.
                mention: Some(named.unwrap_or(may_be)),
            };
            live.manifest.events.iter().any(|entry| {
                entry.event == MESSAGE_STORED && shared.holds(&live, &entry.when, &facts, Some(&of))
            })
        });
        // Asked again when its turn comes; now, so that a chat the plugin
        // never hears of takes no room in its queue.
        if !allowed() {
            return;
        }
        let Ok(payload) = serde_json::to_value(PluginEvent::MessageStored(stored.clone())) else {
            return;
        };
        // From here on, what clears the chat also refuses what is written for
        // this message.
        let began = lifecycle::began();
        self.shared
            .engine
            .event(&live.id, Some(chat), payload, Some(began), allowed, None);
    }
}
