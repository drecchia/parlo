//! An account's worker, for plugins: it says what is in the chats now, writes
//! what plugins keep, and is where every delivery leaves from.
//!
//! A worker never waits for a plugin. Detached, all of this returns at once.

pub mod sends;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use super::super::authorize::{Place, Thing, out_of_scope};
use super::super::condition::Facts;
use super::super::data::trees::{self, StoredTree, TreeKey};
use super::super::data::{self, Writer, lifecycle, settings, store};
use super::super::engine::{Allowed, Place as Subject, Toast};
use super::super::legacy;
use super::super::manifest::MESSAGES_READ;
use super::super::outbox::NoBox;
use super::super::types::{
    ChatRef, Content, Error, Event as PluginEvent, Keep, MessageRef, MessageStored, Op as RecordOp,
    Owner, UiAction, UiKey, code,
};
use super::super::types::{Message as PluginMessage, Needed, TicketRef};
use super::super::ui::Anchor;
use super::super::ui::tree::{self, Drawing};
use super::{Link, Live, News, Shared, read, shown, write};
use crate::archive::Archive;
use crate::backend::{Command, Event};
use crate::model::Message;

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
    /// A plugin was turned off.
    Gone {
        plugin: String,
    },
    /// The user finished changing a chat's setting.
    SettingChanged {
        plugin: String,
        key: String,
        chat: String,
    },
    /// A message a plugin wants to read.
    Read {
        live: Arc<Live>,
        message: MessageRef,
        reply: Reply<PluginMessage>,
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
    /// The commands with files until the same with `false` are one Send.
    Together(bool),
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
        reply: Reply<()>,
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

/// The message as it is called now, and where its file is.
type FileReply = Reply<(MessageRef, PathBuf)>;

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
            Self::Together(_) => "Together",
            Self::Closing => "Closing",
            Self::Picture { .. } => "Picture",
            Self::PartLost { .. } => "PartLost",
            Self::Returned { .. } => "Returned",
            Self::Card { .. } => "Card",
            Self::Tick => "Tick",
            Self::Started => "Started",
            Self::Detach => "Detach",
            Self::Act { .. } => "Act",
            Self::SetTree { .. } => "SetTree",
            Self::Batch { .. } => "Batch",
            Self::SetSetting { .. } => "SetSetting",
            Self::EnsureLocal { .. } => "EnsureLocal",
            Self::Adopt => "Adopt",
            Self::FinishAdoption { .. } => "FinishAdoption",
            Self::Paint(_) => "Paint",
            Self::Settle { .. } => "Settle",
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
    /// Whether the account is connected, as of the last [`Op`].
    pub online: bool,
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

struct On {
    shared: Arc<Shared>,
    link: Arc<Link>,
    account: String,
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
                    known.insert(chat.id.clone(), shown::chat(chat));
                }
                write(&on.link.names).insert(chat.id.clone(), chat.name.clone());
            }
            Event::ChatCleared { chat, .. } => {
                on.shared.give_up(Subject::Chat(on.chat(chat)));
                settle(archive);
                // A cleared chat keeps its switches: this only looks again.
                self.unread.borrow_mut().settings = true;
                self.read(archive, on);
                on.shared.tell(News::ChatCleared(on.chat(chat)));
            }
            Event::ChatRemoved { chat } => {
                if let Some(known) = write(&on.link.chats).as_mut() {
                    known.remove(chat);
                }
                on.shared.give_up(Subject::Chat(on.chat(chat)));
                settle(archive);
                self.unread.borrow_mut().settings = true;
                self.read(archive, on);
                on.shared.tell(News::ChatGone(on.chat(chat)));
            }
            Event::MessageDeleted { chat, id } => {
                on.shared.give_up_upload(&on.message(chat, id));
                settle(archive);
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
                    let _ = reply.send(on.fetched(chat, message, result));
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
        {
            let mut unread = self.unread.borrow_mut();
            unread.settings |= known != Known::Same;
            unread.trees |= known == Known::First;
        }
        self.read(archive, on);
        if known == Known::First {
            // What came before the locks were known waits no longer.
            self.release(archive);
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
        }
        if unread.trees {
            on.read_chat_trees(archive);
        }
        for (chat, ids) in unread.pages {
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            on.paint(archive, &chat, &ids);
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
    pub fn stored(&self, archive: &Archive, message: &Message, is_new: bool) {
        let original = self.part_stored(message);
        self.stored_with(archive, message, is_new, original);
    }

    fn stored_with(
        &self,
        archive: &Archive,
        message: &Message,
        is_new: bool,
        original: Option<String>,
    ) {
        if self.on.is_none() && !self.expecting {
            return;
        }
        keep(
            &mut self.waiting.borrow_mut(),
            MessageStored {
                message: MessageRef {
                    // Filled in when it leaves: it may come before that is
                    // known.
                    account: String::new(),
                    chat: message.chat.clone(),
                    id: message.id.clone(),
                },
                content: shown::content(&message.content),
                sender: message.sender.clone(),
                from_me: message.from_me,
                is_new,
                live: true,
                original,
                // Each guard hears of its own, when it is delivered.
                accepted: Vec::new(),
            },
        );
        self.release(archive);
    }

    /// Hands plugins the messages whose rows are on the disk.
    pub fn release(&self, archive: &Archive) {
        let Some(on) = &self.on else {
            return;
        };
        if archive.in_batch() {
            return;
        }
        settle(archive);
        self.read(archive, on);
        if !on.link.is_ready() {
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
                    on.deliver(archive, &live, &stored);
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
        settle(archive);
        self.waiting.take();
        self.starting.take();
        self.early.clear();
        self.unread.take();
        self.fetching.take();
        if let Some(on) = &self.on {
            on.shared.account_gone(&on.account);
            // Another number may be linked here later.
            write(&on.link.saved).clear();
            write(&on.shared.links).insert(on.account.clone(), Arc::clone(&on.link));
        }
        self.forget_locks();
    }

    /// Which chats are locked is no longer known, or not yet: until the next
    /// whole list of chats, messages wait.
    pub fn forget_locks(&self) {
        if let Some(on) = &self.on {
            *write(&on.link.chats) = None;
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
                let link = Arc::new(Link {
                    commands: commands.clone(),
                    chats: Default::default(),
                    names: Default::default(),
                    // Until they were read for the first time.
                    unreadable: true.into(),
                    saved: Default::default(),
                });
                write(&shared.links).insert(account.clone(), Arc::clone(&link));
                self.meet_window(archive, &shared, &account, commands);
                // A removal may have waited for this account.
                shared.files.run(|files| files.remove());
                self.expecting = false;
                self.on = Some(On {
                    shared,
                    link,
                    account,
                });
            }
            Op::Expect { shared, account } => {
                self.meet_window(archive, &shared, &account, commands);
                self.expecting = self.on.is_none();
            }
            Op::Watch { shared, account } => {
                self.meet_window(archive, &shared, &account, commands);
            }
            Op::Started => {
                self.release(archive);
                for (plugin, action, shown) in std::mem::take(&mut self.early) {
                    self.clicked(archive, plugin, action, shown);
                }
                self.ask_early(archive, commands);
            }
            // The worker takes these to the outbox itself.
            Op::Outbox { .. }
            | Op::Hooked { .. }
            | Op::Gone { .. }
            | Op::Together(_)
            | Op::Closing
            | Op::Picture { .. }
            | Op::PartLost { .. }
            | Op::Returned { .. }
            | Op::Card { .. }
            | Op::Tick => {}
            Op::Detach => {
                // Those of the last plugin turned off: this may come before
                // the word that it is gone.
                while let Some((plugin, _, _)) = self.early.first() {
                    self.lose_early(&plugin.clone());
                }
                if let Some(on) = self.on.take() {
                    write(&on.shared.links).remove(&on.account);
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
            Op::SettingChanged { plugin, key, chat } => {
                if let Some(on) = &self.on {
                    on.shared.tell_changed(&plugin, &key, Some(on.chat(&chat)));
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
                    Ok(Some(path)) => {
                        let message = on.message(&chat, &message.id);
                        let _ = reply.send(Ok((message, path)));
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
                reply,
            } => {
                if let Some(on) = &self.on {
                    let _ = reply.send(on.batch(archive, canonical, &plugin, &ops, began));
                }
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
                    let saved = on.set_setting(archive, plugin, key, chat, value);
                    if let Some(reply) = reply {
                        let _ = reply.send(saved);
                    }
                }
            }
            Op::Adopt => {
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

/// Whether a message has a text or a caption with more than spaces.
pub(super) fn has_text(content: &Content) -> bool {
    let text = match content {
        Content::Text { text } | Content::Interactive { text } => Some(text),
        Content::Image { caption }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. } => caption.as_ref(),
        _ => None,
    };
    text.is_some_and(|text| !text.trim().is_empty())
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

/// Removes what plugins kept of the messages and chats deleted so far.
fn settle(archive: &Archive) {
    if !archive.in_batch() {
        lifecycle::settle(archive.plugin_data());
    }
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
    ) -> Result<Option<PathBuf>, Error> {
        self.allow(archive, live, Thing::Call(MESSAGES_READ), chat)?;
        let message = archive
            .message(chat, id)
            .map_err(|_| Error::new(code::FAILED, "the message could not be read"))?
            .ok_or_else(|| Error::new(code::GONE, "the message was removed"))?;
        let media = message
            .content
            .media()
            .ok_or_else(|| Error::new(code::INVALID_PARAMS, "the message has no file"))?;
        Ok(media.path.clone().filter(|path| path.is_file()))
    }

    fn fetched(
        &self,
        chat: &str,
        id: &str,
        result: &Result<PathBuf, String>,
    ) -> Result<(MessageRef, PathBuf), Error> {
        match result {
            Ok(path) => Ok((self.message(chat, id), path.clone())),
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

    /// Has what is in memory of the chats' settings agree with what is stored.
    fn read_settings(&self, archive: &Archive) {
        self.shared
            .adopt_chats(&self.account, archive.plugin_data());
        match settings::settings(archive.plugin_data()) {
            Ok(saved) => {
                self.link.unreadable.store(false, Ordering::Relaxed);
                *write(&self.link.saved) = saved
                    .into_iter()
                    .filter_map(|saved| Some(((saved.plugin, saved.key, saved.chat?), saved.value)))
                    .collect();
            }
            Err(error) => {
                // What was read before may be old: a hook that depends on it
                // counts as one that cannot look.
                self.link.unreadable.store(true, Ordering::Relaxed);
                log::warn!("could not read the settings chats have for plugins: {error}");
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

    /// Hands the window the stored trees of a page of messages.
    fn paint(&self, archive: &Archive, chat: &str, ids: &[&str]) {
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
        let (key, content) = if stored.message.is_empty() {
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
        if live.contributes_for(anchor, &facts) {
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

    fn set_tree(
        &self,
        archive: &Archive,
        canonical: &dyn Fn(&str) -> String,
        set: SetTree,
    ) -> Result<(), Error> {
        let (chat, id) = match &set.key {
            UiKey::Message(message) => (canonical(&message.chat), Some(message.id.clone())),
            UiKey::Chat(chat) => (canonical(&chat.chat), None),
            UiKey::Ticket(_) | UiKey::Default(_) => {
                return Err(Error::new(code::FAILED, "not of a chat or a message"));
            }
        };
        self.allow(archive, &set.live, Thing::Tree(set.anchor.literal()), &chat)?;
        let (key, stored, content) = match &id {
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
            None => (UiKey::Chat(self.chat(&chat)), TreeKey::Chat(&chat), None),
        };
        if let Some(id) = &id
            && let Some((_, drawing)) = &set.tree
            && !matches!(drawing, Drawing::Band(tree) if tree.is_blank())
        {
            self.agreed(archive, &set.live, set.anchor, &chat, id)?;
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
    ) -> Result<(), Error> {
        let live = self.live(plugin)?;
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
                Owner::None(_) => {
                    self.shared
                        .allow(&live, Thing::Own, Place::Account(&self.account))?;
                    continue;
                }
            };
            if checked.contains(&chat) {
                continue;
            }
            self.allow(archive, &live, Thing::Own, &chat)?;
            checked.insert(chat);
        }
        let store = store::Store {
            account: Some(&self.account),
            connection: archive.plugin_data(),
        };
        Ok(store::batch(store, &Writer { plugin, began }, ops)?)
    }

    fn set_setting(
        &self,
        archive: &Archive,
        plugin: String,
        key: String,
        chat: String,
        value: Value,
    ) -> Result<(), Error> {
        let saved = settings::set_setting(
            archive.plugin_data(),
            &plugin,
            &key,
            Some(&chat),
            Some(&value).filter(|value| !value.is_null()),
        );
        match saved {
            Ok(()) => {
                if value.is_null() {
                    write(&self.link.saved).remove(&(plugin, key, chat));
                } else {
                    write(&self.link.saved).insert((plugin, key, chat), value);
                }
                self.shared.waker.wake();
                Ok(())
            }
            Err(error) => {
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
            UiKey::Default(_) => return self.act_anywhere(archive, plugin, action),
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
        let Ok(began) = lifecycle::began(archive.plugin_data()) else {
            return lost();
        };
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
    fn act_anywhere(&self, archive: &Archive, plugin: &str, action: UiAction) -> Option<String> {
        let live = self.live(plugin).ok()?;
        let anchor = Anchor::from_literal(&action.anchor)
            .filter(|anchor| matches!(anchor, Anchor::SettingsBand | Anchor::Dialog))?;
        let thing = Thing::Action(anchor.literal());
        self.shared.allow(&live, thing, Place::App).ok()?;
        let began = lifecycle::began(archive.plugin_data()).ok()?;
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
    ) -> Result<PluginMessage, Error> {
        self.allow(archive, live, Thing::Call(MESSAGES_READ), chat)?;
        let message = archive
            .message(chat, id)
            .map_err(|_| Error::new(code::FAILED, "the message could not be read"))?
            .ok_or_else(|| Error::new(code::GONE, "the message was removed"))?;
        Ok(PluginMessage {
            message: self.message(chat, id),
            content: shown::content(&message.content),
            from_me: message.from_me,
        })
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
        let began = lifecycle::began(archive.plugin_data()).ok();
        self.shared
            .engine
            .needed(plugin, chat, payload, began, allowed);
    }

    fn deliver(&self, archive: &Archive, live: &Arc<Live>, stored: &MessageStored) {
        let has_text = has_text(&stored.content);
        let chat = self.chat(&stored.message.chat);
        let kind = super::super::condition::kind(&stored.content);
        let from_me = stored.from_me;
        let shared = Arc::downgrade(&self.shared);
        let id = live.id.clone();
        let of = chat.clone();
        let allowed: Allowed = Arc::new(move || {
            let Some(shared) = shared.upgrade() else {
                return false;
            };
            let Some(live) = shared.live(&id) else {
                return false;
            };
            let Ok(facts) = shared.allow_chat(&live, Thing::Event(MESSAGE_STORED), &of) else {
                return false;
            };
            let facts = Facts {
                kind,
                from_me: Some(from_me),
                chat_kind: Some(facts.kind),
                has_text: Some(has_text),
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
        let Ok(began) = lifecycle::began(archive.plugin_data()) else {
            return;
        };
        self.shared
            .engine
            .event(&live.id, Some(chat), payload, Some(began), allowed);
    }
}
