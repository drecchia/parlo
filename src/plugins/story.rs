//! Runs a plugin through a made-up story, for `parlo plugin test`: the real
//! host on a throwaway archive, without a window, an account or the network.
//!
//! What a worker and the window do is done here by one thread: it answers what
//! plugins ask of the archive and keeps the trees.

pub mod script;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::authorize::Scope;
use super::engine::{Answer, BoxFuture, Component, Delivery as Handed, End, Instance, Place, Why};
use super::host::files::{Compiler, OpenDatabases, Wasm};
use super::host::gate::{Gate, Op, Press};
use super::host::llm::Refusal;
use super::host::{News, Shared, lock, wait_for};
use super::install::Accepted;
use super::install::guard::Mark;
use super::manifest;
use super::outbox::{Accepted as Sent, End as Left, Kind, New, NoBox, PartKind, Ticket};
use super::runtime::HostApi;
use super::types::{
    ChatKind, ChatRef, Label, MessageRef, NoOwner, Owner, RecordRef, Star, TicketRef, Transcript,
    UiKey,
};
use super::ui::Anchor;
use super::ui::draw::Interaction;
use super::window::{Carried, Desk, Offer, carry, label_text};
use crate::archive::Archive;
use crate::archive::plugins::plugin_fixture;
use crate::backend::{Command, Event, Waker};
use crate::i18n::Locale;
use crate::llm_providers::Provider;
use crate::model::{Chat, Message};
use script::{Card, MessageKind, MessageLine, Reply, Restart, Script, Spot, Step};

const ACCOUNT: &str = "fixture";
const NOW: i64 = 1_700_000_000;
/// How long a step may take to become true.
const PATIENCE: Duration = Duration::from_secs(10);
/// Compiling included.
const START: Duration = Duration::from_secs(60);
/// A plugin that did nothing for this long is done.
const QUIET: Duration = Duration::from_millis(150);
const STEP: Duration = Duration::from_millis(2);

/// The databases, plain: they hold nothing of anybody's.
struct Plain(PathBuf);

impl OpenDatabases for Plain {
    fn app(&self, create: bool) -> anyhow::Result<Option<Connection>> {
        let path = self.0.join("app.db");
        Ok((create || path.exists())
            .then(|| Connection::open(path))
            .transpose()?)
    }

    fn account(&self, _: &str) -> anyhow::Result<Connection> {
        Ok(Connection::open_with_flags(
            self.0.join("archive.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }
}

/// Wasmtime, whose instances can be made to trap.
struct Trapdoor {
    wasm: Arc<Wasm>,
    now: Arc<Mutex<Option<Arc<Watched>>>>,
}

impl Compiler for Trapdoor {
    fn compile(
        &self,
        plugin: &str,
        wasm: &[u8],
        mark: Mark,
        api: Arc<dyn HostApi>,
    ) -> Result<Arc<dyn Component>, Why> {
        Ok(Arc::new(Opened {
            component: self.wasm.compile(plugin, wasm, mark, api)?,
            now: Arc::clone(&self.now),
        }))
    }

    fn forget(&self, plugin: &str) {
        self.wasm.forget(plugin);
    }
}

struct Opened {
    component: Arc<dyn Component>,
    now: Arc<Mutex<Option<Arc<Watched>>>>,
}

impl Component for Opened {
    fn start(&self) -> BoxFuture<Result<Arc<dyn Instance>, Why>> {
        let starting = self.component.start();
        let now = Arc::clone(&self.now);
        Box::pin(async move {
            let watched = Arc::new(Watched {
                instance: starting.await?,
                trapped: Arc::default(),
            });
            *lock(&now) = Some(Arc::clone(&watched));
            Ok(watched as Arc<dyn Instance>)
        })
    }
}

struct Watched {
    instance: Arc<dyn Instance>,
    trapped: Arc<AtomicBool>,
}

impl Watched {
    fn trap(&self) {
        self.trapped.store(true, Ordering::Relaxed);
        self.instance.stop();
    }
}

impl Instance for Watched {
    fn dispatch(&self, delivery: Handed) -> BoxFuture<Answer> {
        self.instance.dispatch(delivery)
    }

    fn cancel(&self, place: &Place) {
        self.instance.cancel(place);
    }

    fn cancel_delivery(&self, id: &str) {
        self.instance.cancel_delivery(id);
    }

    fn stop(&self) {
        self.instance.stop();
    }

    fn ended(&self) -> BoxFuture<End> {
        let ended = self.instance.ended();
        let trapped = Arc::clone(&self.trapped);
        Box::pin(async move {
            let end = ended.await;
            if trapped.load(Ordering::Relaxed) {
                return End {
                    why: Why::Trapped("the story says so".to_owned()),
                    ..end
                };
            }
            end
        })
    }

    fn idle(&self, long: Duration) -> BoxFuture<()> {
        self.instance.idle(long)
    }
}

/// The button of a card that was found.
enum Pressed {
    Own(Interaction),
    Card(String, Press),
}

struct Story {
    folder: PathBuf,
    wasm: Arc<Wasm>,
    plugin: String,
    archive: Archive,
    gate: Gate,
    commands: UnboundedSender<Command>,
    asked: UnboundedReceiver<Command>,
    shared: Arc<Shared>,
    desk: Arc<Desk>,
    now: Arc<Mutex<Option<Arc<Watched>>>>,
    requests: Arc<AtomicUsize>,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    /// The names of the script, and the ids here.
    chats: HashMap<String, String>,
    first: String,
    messages: HashMap<String, (String, String)>,
    clock: i64,
    missing: HashSet<String>,
    /// Said to the user, or why nothing happened.
    said: Vec<String>,
    asks: bool,
    /// Texts that left, and the ids their messages get.
    sent: Vec<String>,
    ids: HashMap<String, VecDeque<String>>,
    /// What is in the message box.
    composer: String,
    ticked: Instant,
}

/// Runs `script` with the package at `path`. The error says which step failed
/// and how, with the end of the plugin's log.
pub fn run(package: &[u8], script: &Script, wasm: &Arc<Wasm>) -> Result<(), String> {
    let folder = tempfile::tempdir().map_err(|error| format!("no folder to work in: {error}"))?;
    let loaded = manifest::unpack(package, manifest::Source::Development)
        .map_err(|problem| problem.to_string())?;
    let plugin = loaded.manifest.id.clone();
    let development = folder.path().join("plugins/development").join(&plugin);
    std::fs::create_dir_all(&development)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            zip::ZipArchive::new(std::io::Cursor::new(package))
                .and_then(|mut zip| zip.extract(&development))
                .map_err(|error| error.to_string())
        })
        .map_err(|error| format!("cannot unpack the package: {error}"))?;
    let mut story = Story::new(folder.path(), plugin, Arc::clone(wasm), script)?;
    let told = story.tell(script);
    let log = story.close();
    told.map_err(|mut why| {
        for said in &story.said {
            why.push_str(&format!("\n    Parlo said: {said}"));
        }
        if !log.is_empty() {
            why.push_str("\n    the plugin's log:");
            for line in log.lines() {
                why.push_str(&format!("\n      {line}"));
            }
        }
        why
    })
}

impl Story {
    fn new(
        folder: &Path,
        plugin: String,
        wasm: Arc<Wasm>,
        script: &Script,
    ) -> Result<Self, String> {
        let archive = plugin_fixture(&folder.join("archive.db"))
            .map_err(|error| format!("cannot make the archive: {error}"))?;
        let (commands, asked) = unbounded_channel();
        let now = Arc::default();
        let requests = Arc::default();
        let replies = Arc::new(Mutex::new(script.replies.iter().cloned().collect()));
        let shared = open(folder, &wasm, &now, &requests, &replies);
        let mut story = Self {
            folder: folder.to_owned(),
            wasm,
            plugin,
            archive,
            gate: Gate::default(),
            commands,
            asked,
            desk: Arc::new(Desk::new(Arc::clone(&shared))),
            shared,
            now,
            requests,
            replies,
            chats: HashMap::new(),
            first: String::new(),
            messages: HashMap::new(),
            clock: NOW,
            missing: HashSet::new(),
            said: Vec::new(),
            asks: false,
            sent: Vec::new(),
            ids: HashMap::new(),
            composer: String::new(),
            ticked: Instant::now(),
        };
        let stored = |error: rusqlite::Error| format!("cannot fill the archive: {error}");
        for chat in &script.chats {
            let server = match chat.kind {
                ChatKind::Direct => "s.whatsapp.net",
                ChatKind::Group => "g.us",
                ChatKind::Broadcast => "broadcast",
                ChatKind::Channel => "newsletter",
            };
            let id = format!("{}@{server}", chat.id);
            story.archive.ensure_chat(&id, &chat.id).map_err(stored)?;
            if chat.locked {
                story.archive.set_locked(&id, true).map_err(stored)?;
            }
            if story.first.is_empty() {
                story.first.clone_from(&id);
            }
            story.chats.insert(chat.id.clone(), id);
        }
        for message in &script.messages {
            story.store(message)?;
        }
        Ok(story)
    }

    fn store(&mut self, line: &MessageLine) -> Result<Message, String> {
        self.clock += 60;
        let chat = self.chat_id(line.chat.as_deref());
        let path = self.folder.join(format!("{}.bin", self.messages.len()));
        if line.missing {
            self.missing.insert(line.id.clone());
        } else if line.kind != MessageKind::Text {
            std::fs::write(&path, b"a made-up file")
                .map_err(|error| format!("cannot write a file: {error}"))?;
        }
        let caption = (!line.text.is_empty()).then_some(&line.text);
        let media = |mime: &str| json!({ "mime": mime, "size": 14, "path": (!line.missing).then_some(&path) });
        let content = match line.kind {
            MessageKind::Text => json!({ "kind": "text", "text": line.text }),
            MessageKind::Audio => {
                json!({ "kind": "audio", "media": media("audio/ogg"), "seconds": 3, "voice_note": true })
            }
            MessageKind::Image => {
                json!({ "kind": "image", "media": media("image/jpeg"), "caption": caption })
            }
            MessageKind::Video => {
                json!({ "kind": "video", "media": media("video/mp4"), "caption": caption, "seconds": 3, "gif": false })
            }
            MessageKind::Document => {
                json!({ "kind": "document", "media": media("application/pdf"), "file_name": "notes.pdf", "caption": caption })
            }
            MessageKind::Sticker => {
                json!({ "kind": "sticker", "media": media("image/webp"), "animated": false })
            }
        };
        let sender = if line.from_me {
            "me@s.whatsapp.net".to_owned()
        } else {
            chat.clone()
        };
        let message: Message = serde_json::from_value(json!({
            "id": line.id, "chat": chat, "sender": sender, "sender_name": null,
            "from_me": line.from_me, "timestamp": self.clock, "content": content,
            "status": if line.from_me { "sent" } else { "none" },
            "quoted": null, "reactions": [], "edited": false,
        }))
        .map_err(|error| format!("cannot make the message {:?}: {error}", line.id))?;
        self.archive
            .insert_message(&message, None)
            .map_err(|error| format!("cannot store the message {:?}: {error}", line.id))?;
        self.messages
            .insert(line.id.clone(), (chat, line.id.clone()));
        Ok(message)
    }

    fn chat_id(&self, name: Option<&str>) -> String {
        name.and_then(|name| self.chats.get(name))
            .unwrap_or(&self.first)
            .clone()
    }

    fn tell(&mut self, script: &Script) -> Result<(), String> {
        let attach = Op::Attach {
            shared: Arc::clone(&self.shared),
            account: ACCOUNT.to_owned(),
        };
        self.handle(attach);
        self.say_chats()?;
        for (key, value) in &script.settings {
            self.set(key, value.clone(), None);
        }
        for chat in &script.chats {
            for (key, value) in &chat.settings {
                self.set(key, value.clone(), Some(&chat.id));
            }
        }
        let folder = self.folder.join("plugins/development").join(&self.plugin);
        self.shared.files().run(move |files| files.propose(&folder));
        self.until(START, "it was not enabled", |story| {
            if story.asks {
                story.asks = false;
                story.shared.files().run(|files| {
                    files.answer(Some(Accepted {
                        scope: Scope::EveryAccount,
                        locked_chats: false,
                    }));
                });
            }
            Ok(story.is_on())
        })
        .map_err(|why| format!("enabling the plugin: {why}"))?;
        self.rest(START)
            .map_err(|why| format!("enabling the plugin: {why}"))?;
        for (number, step) in script.steps.iter().enumerate() {
            self.step(step)
                .map_err(|why| format!("step {}, {}: {why}", number + 1, verb(step)))?;
        }
        Ok(())
    }

    fn is_on(&self) -> bool {
        self.shared.live(&self.plugin).is_some()
            && self.shared.engine().status(&self.plugin).is_some()
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Arrives(line) => {
                let message = self.store(line)?;
                self.say_chats()?;
                self.gate.stored(&self.archive, &message, true);
                Ok(())
            }
            Step::Send { id, chat, text } => self.send(id, chat.as_deref(), text),
            Step::Edit { message, text } => self.edit(message, text),
            Step::Clear { chat } => self.clear(chat.as_deref()),
            Step::Card(card) => self.card(card),
            Step::Press {
                chat,
                label,
                answers,
            } => self.press(chat.as_deref(), label, answers),
            Step::Sent(texts) => {
                let mut found = Vec::new();
                self.until(PATIENCE, "", |story| {
                    found.clone_from(&story.sent);
                    Ok(found == *texts)
                })
                .map_err(|_| format!("expected {texts:?}, found {found:?}"))?;
                // Nothing more is on its way.
                self.rest(PATIENCE)?;
                if self.sent == *texts {
                    Ok(())
                } else {
                    Err(format!("expected {texts:?}, found {:?}", self.sent))
                }
            }
            Step::Box(text) => self
                .until(PATIENCE, "", |story| Ok(story.composer == *text))
                .map_err(|_| format!("expected {text:?}, found {:?}", self.composer)),
            Step::Spot { at, chat, lines } => {
                if lines.is_empty() {
                    self.rest(PATIENCE)?;
                }
                let mut found = Vec::new();
                self.until(PATIENCE, "", |story| {
                    let (anchor, key, chat) = story.spot(*at, chat.as_deref())?;
                    for op in story.offer().missing(anchor, &key, chat.as_ref(), None) {
                        story.handle(op);
                    }
                    found = story.offer().lines(anchor, &key, chat.as_ref(), None);
                    Ok(found == *lines)
                })
                .map_err(|_| format!("expected {lines:?}, found {found:?}"))
            }
            Step::Click(click) => {
                if let Some(at) = click.at {
                    let mut used = None;
                    self.until(PATIENCE, "", |story| {
                        let (anchor, key, chat) = story.spot(at, click.chat.as_deref())?;
                        for op in story.offer().missing(anchor, &key, chat.as_ref(), None) {
                            story.handle(op);
                        }
                        let offer = story.offer();
                        used =
                            offer.button(anchor, &key, chat.as_ref(), &click.label, &click.values);
                        Ok(used.is_some())
                    })
                    .map_err(|_| format!("{:?} is not offered", click.label))?;
                    return used.map_or(Ok(()), |used| self.carry(used));
                }
                // The item may only be on its way.
                let mut used = None;
                self.until(PATIENCE, "", |story| {
                    let (rows, key) =
                        story.menu(click.message.as_deref(), click.chat.as_deref())?;
                    used = rows.choose(&click.label, &key);
                    Ok(used.is_some())
                })
                .map_err(|why| format!("{:?} is not offered{why}", click.label))?;
                used.map_or(Ok(()), |used| self.carry(used))
            }
            Step::Set { key, value, chat } => {
                self.set(key, value.clone(), chat.as_deref());
                let name = chat.clone();
                self.until(PATIENCE, "it was not saved", |story| {
                    let chat = name.as_deref().map(|name| ChatRef {
                        account: ACCOUNT.to_owned(),
                        chat: story.chat_id(Some(name)),
                    });
                    let Some(live) = story.shared.live(&story.plugin) else {
                        return Err("the plugin is off".to_owned());
                    };
                    Ok(story.shared.with_saved(&live, chat.as_ref(), |saved| {
                        let saved = saved(key);
                        let saved = if chat.is_some() {
                            saved.chat
                        } else {
                            saved.app
                        };
                        saved == Some(value)
                    }))
                })?;
                let chat = chat.as_deref().map(|name| ChatRef {
                    account: ACCOUNT.to_owned(),
                    chat: self.chat_id(Some(name)),
                });
                self.shared
                    .setting_changed(self.plugin.clone(), key.clone(), chat);
                Ok(())
            }
            Step::Restart(Restart::Trap) => {
                self.rest(PATIENCE)?;
                let watched = lock(&self.now).take();
                if let Some(watched) = watched {
                    watched.trap();
                }
                let trapped = Instant::now();
                self.until(PATIENCE, "it did not come back", |story| {
                    let running = story
                        .shared
                        .engine()
                        .status(&story.plugin)
                        .is_some_and(|status| status.running);
                    // One that has nothing to do starts with the next delivery.
                    Ok(lock(&story.now).is_some()
                        || !running && trapped.elapsed() > Duration::from_secs(2))
                })
            }
            Step::Restart(Restart::Close) => {
                self.close();
                self.shared = open(
                    &self.folder,
                    &self.wasm,
                    &self.now,
                    &self.requests,
                    &self.replies,
                );
                self.desk = Arc::new(Desk::new(Arc::clone(&self.shared)));
                self.gate = Gate::default();
                let attach = Op::Attach {
                    shared: Arc::clone(&self.shared),
                    account: ACCOUNT.to_owned(),
                };
                self.shared.files().run(|_| {});
                self.handle(attach);
                self.say_chats()?;
                self.until(START, "the plugin did not come back", |story| {
                    Ok(story.is_on())
                })
            }
            Step::Band { message, lines } => {
                if lines.is_empty() {
                    self.rest(PATIENCE)?;
                }
                let mut found = Vec::new();
                self.until(PATIENCE, "", |story| {
                    // One that was sent may only be on its way.
                    let Ok((chat, message)) = story.message(message) else {
                        return Ok(false);
                    };
                    let offer = story.offer();
                    let key = UiKey::Message(offer.message(&chat, &message));
                    let at = Anchor::MessageBand;
                    for op in offer.missing(at, &key, Some(&chat), Some(&message)) {
                        story.handle(op);
                    }
                    found = offer.lines(at, &key, Some(&chat), Some(&message));
                    Ok(found == *lines)
                })
                .map_err(|_| format!("expected {lines:?}, found {found:?}"))
            }
            Step::Menu {
                message,
                chat,
                items,
            } => {
                if items.is_empty() {
                    self.rest(PATIENCE)?;
                }
                let anchor = if message.is_some() {
                    Anchor::MessageMenu
                } else {
                    Anchor::ChatMenu
                };
                let mut found = Vec::new();
                self.until(PATIENCE, "", |story| {
                    let (rows, _) = story.menu(message.as_deref(), chat.as_deref())?;
                    found = rows.labels(anchor).map(str::to_owned).collect();
                    Ok(found == *items)
                })
                .map_err(|_| format!("expected {items:?}, found {found:?}"))
            }
            Step::Record {
                message,
                chat,
                key,
                value,
            } => {
                if value.is_none() {
                    self.rest(PATIENCE)?;
                }
                let owner = match (message, chat) {
                    (Some(message), _) => {
                        let (chat, id) = self.messages[message].clone();
                        Owner::Message(MessageRef {
                            account: ACCOUNT.to_owned(),
                            chat,
                            id,
                        })
                    }
                    (None, Some(chat)) => Owner::Chat(ChatRef {
                        account: ACCOUNT.to_owned(),
                        chat: self.chat_id(Some(chat)),
                    }),
                    (None, None) => Owner::None(NoOwner::None),
                };
                let at = RecordRef {
                    account: None,
                    owner,
                    key: key.clone(),
                };
                let mut found = None;
                self.until(PATIENCE, "", |story| {
                    found = story.record(at.clone())?;
                    Ok(found == *value)
                })
                .map_err(|_| match (&found, value) {
                    (None, _) => "there is none".to_owned(),
                    (Some(found), None) => format!("there is one: {found}"),
                    (Some(found), Some(value)) => format!("expected {value}, found {found}"),
                })
            }
            Step::Requests(count) => {
                self.rest(PATIENCE)?;
                let found = self.requests.load(Ordering::Relaxed);
                if found == *count {
                    Ok(())
                } else {
                    Err(format!("expected {count}, found {found}"))
                }
            }
        }
    }

    fn carry(&mut self, used: Interaction) -> Result<(), String> {
        match carry(&self.shared, used) {
            Carried::Worker(_, op) | Carried::Anyone(op) => self.handle(op),
            Carried::Done => {}
            Carried::OpenSettings => return Err("it opens Settings: use `set`".to_owned()),
        }
        Ok(())
    }

    fn spot(&self, at: Spot, chat: Option<&str>) -> Result<(Anchor, UiKey, Option<Chat>), String> {
        let anchor = match at {
            Spot::ComposerBand => Anchor::ComposerBand,
            Spot::PollBand => Anchor::PollBand,
            Spot::SettingsBand => Anchor::SettingsBand,
            Spot::Dialog => Anchor::Dialog,
        };
        if at == Spot::SettingsBand {
            return Ok((anchor, UiKey::Default(Star::Star), None));
        }
        let chat = self.chat(&self.chat_id(chat))?;
        let key = UiKey::Chat(self.offer().chat(&chat));
        Ok((anchor, key, Some(chat)))
    }

    fn send(&mut self, id: &str, chat: Option<&str>, text: &str) -> Result<(), String> {
        self.composer.clear();
        let chat = self.chat_id(chat);
        match self.accept(&chat, None, text)? {
            Sent::Pass => self.leaves(&chat, id, text),
            Sent::Held(ticket) => {
                self.ids.entry(ticket).or_default().push_back(id.to_owned());
                self.release()
            }
        }
    }

    fn edit(&mut self, name: &str, text: &str) -> Result<(), String> {
        let (chat, message) = self.message(name)?;
        if !message.from_me {
            return Err(format!("{name:?} is not ours to edit"));
        }
        match self.accept(&chat.id, Some(&message.id), text)? {
            Sent::Pass => self.edited(&chat.id, &message.id, text).map(drop),
            Sent::Held(_) => self.release(),
        }
    }

    /// What WhatsApp accepting an edit does.
    fn edited(&mut self, chat: &str, id: &str, text: &str) -> Result<Message, String> {
        let failed = |error: rusqlite::Error| format!("cannot edit the message {id:?}: {error}");
        let gone = || format!("the message {id:?} is gone");
        let mut message = self
            .archive
            .message(chat, id)
            .map_err(failed)?
            .ok_or_else(gone)?;
        if !message.content.set_edited_text(text.to_owned()) {
            return Err(format!("the message {id:?} has no text to edit"));
        }
        self.archive
            .set_edited_content(chat, id, &message.content, &[])
            .map_err(failed)?;
        self.sent.push(text.to_owned());
        self.say_chats()?;
        Ok(message)
    }

    fn clear(&mut self, chat: Option<&str>) -> Result<(), String> {
        let chat = self.chat_id(chat);
        let through = self.clock;
        self.archive
            .remove_chat_through(&chat, through, false)
            .map_err(|error| format!("cannot clear it: {error}"))?;
        let cleared = Event::ChatCleared {
            chat,
            through,
            delete_starred: true,
            kept_starred: false,
        };
        self.gate.tap(&self.archive, &cleared);
        self.handle(Op::Tick);
        self.say_chats()
    }

    /// Asks the hooks about a text, or an edit of `editing`.
    fn accept(&mut self, chat: &str, editing: Option<&str>, text: &str) -> Result<Sent, String> {
        let new = New {
            chat: chat.to_owned(),
            kind: if editing.is_some() {
                Kind::Edit
            } else {
                Kind::Text
            },
            text: text.to_owned(),
            mentions: Vec::new(),
            quote: None,
            editing: editing.map(str::to_owned),
            parts: vec![PartKind::Text],
        };
        let accepted = if self.gate.may_hold() {
            self.gate.with_outbox(
                &self.archive,
                &self.commands,
                &|_| Ok(()),
                |outbox, db, out, now| outbox.accept(db, out, new, now),
            )
        } else {
            Ok(Sent::Pass)
        };
        accepted.map_err(|error| format!("it could not be held: {error}"))
    }

    /// What WhatsApp's own client would do with a text.
    fn leaves(&mut self, chat: &str, id: &str, text: &str) -> Result<(), String> {
        self.clock += 60;
        let message: Message = serde_json::from_value(json!({
            "id": id, "chat": chat, "sender": "me@s.whatsapp.net", "sender_name": null,
            "from_me": true, "timestamp": self.clock,
            "content": { "kind": "text", "text": text },
            "status": "sent", "quoted": null, "reactions": [], "edited": false,
        }))
        .map_err(|error| format!("cannot make the message {id:?}: {error}"))?;
        if !self.gate.row_due(&self.archive, &message) {
            return Err("what a later start needs could not be stored".to_owned());
        }
        self.archive
            .insert_message(&message, None)
            .map_err(|error| format!("cannot store the message {id:?}: {error}"))?;
        self.messages
            .insert(id.to_owned(), (chat.to_owned(), id.to_owned()));
        self.gate.stored(&self.archive, &message, true);
        self.sent.push(text.to_owned());
        self.say_chats()
    }

    fn release(&mut self) -> Result<(), String> {
        let mut next = self.gate.next_release(true);
        while let Some(release) = next {
            if let Some(id) = &release.editing {
                let message = self.edited(&release.chat, id, &release.text)?;
                let about = self.gate.with_outbox(
                    &self.archive,
                    &self.commands,
                    &|_| Ok(()),
                    |outbox, db, out, now| {
                        outbox.ended(db, out, &release.ticket, 0, Left::Done, now)
                    },
                );
                if let Some(about) = about {
                    self.gate.edit_stored(&self.archive, &message, about);
                }
                next = self.gate.next_release(false);
                continue;
            }
            let id = self
                .ids
                .remove(&release.ticket)
                .and_then(|mut ids| ids.pop_front())
                .unwrap_or_else(|| format!("sent-{}", self.sent.len()));
            self.gate.hand(&release.ticket, 0);
            let left = self.leaves(&release.chat, &id, &release.text);
            self.gate.handed();
            left?;
            self.gate.with_outbox(
                &self.archive,
                &self.commands,
                &|_| Ok(()),
                |outbox, db, out, now| {
                    outbox.ended(db, out, &release.ticket, 0, Left::Done, now);
                },
            );
            next = self.gate.next_release(false);
        }
        Ok(())
    }

    /// The text of a chat that waits for the user.
    fn held(&self, chat: Option<&str>) -> Option<Ticket> {
        let chat = self.chat_id(chat);
        let mut tickets = self.gate.tickets().iter();
        tickets.rfind(|ticket| ticket.chat == chat).cloned()
    }

    fn card_key(&self, ticket: &Ticket) -> UiKey {
        UiKey::Ticket(TicketRef {
            account: ACCOUNT.to_owned(),
            chat: ticket.chat.clone(),
            ticket: ticket.id.clone(),
        })
    }

    fn words(&self, label: &Label) -> String {
        label_text(Locale::English, label, &|_| None, 4096)
    }

    fn card(&mut self, card: &Card) -> Result<(), String> {
        if card.gone {
            return self
                .until(PATIENCE, "", |story| {
                    Ok(story.held(card.chat.as_deref()).is_none())
                })
                .map_err(|_| "there is still one".to_owned());
        }
        let mut found = "no card".to_owned();
        self.until(PATIENCE, "", |story| {
            let Some(ticket) = story.held(card.chat.as_deref()) else {
                found = "no card".to_owned();
                return Ok(false);
            };
            let key = story.card_key(&ticket);
            let chat = story.chat(&ticket.chat)?;
            let at = Anchor::TicketBand;
            for op in story.offer().missing(at, &key, Some(&chat), None) {
                story.handle(op);
            }
            let lines = story.offer().lines(at, &key, Some(&chat), None);
            let findings: Vec<String> = ticket
                .findings
                .iter()
                .filter(|finding| finding.accepted_at.is_none())
                .map(|finding| story.words(&finding.text))
                .collect();
            found = format!(
                "{:?} with the text {:?}, the findings {findings:?} and the lines {lines:?}",
                ticket.state, ticket.text
            );
            Ok(card.text.as_ref().is_none_or(|text| ticket.text == *text)
                && card
                    .findings
                    .as_ref()
                    .is_none_or(|known| findings == *known)
                && card.lines.as_ref().is_none_or(|known| lines == *known))
        })
        .map_err(|_| format!("found {found}"))
    }

    fn press(&mut self, chat: Option<&str>, label: &str, answers: &[String]) -> Result<(), String> {
        let mut done = None;
        self.until(PATIENCE, "", |story| {
            let Some(ticket) = story.held(chat) else {
                return Ok(false);
            };
            let key = story.card_key(&ticket);
            let chat = story.chat(&ticket.chat)?;
            let at = Anchor::TicketBand;
            for op in story.offer().missing(at, &key, Some(&chat), None) {
                story.handle(op);
            }
            let none = Default::default();
            let own = story
                .offer()
                .button(Anchor::TicketBand, &key, Some(&chat), label, &none)
                .filter(|_| answers.is_empty());
            if let Some(own) = own {
                done = Some(Pressed::Own(own));
                return Ok(true);
            }
            let press = match label {
                "Send" if ticket.can_send() => {
                    let mut accepted = Vec::new();
                    for finding in ticket.findings.iter().filter(|finding| finding.stops()) {
                        let given = finding.answer.as_ref().map(|answer| story.words(answer));
                        if given.is_none_or(|given| !answers.contains(&given)) {
                            return Ok(false);
                        }
                        accepted.push((finding.by.clone(), finding.id.clone()));
                    }
                    Press::Send(accepted)
                }
                "Edit" => Press::Edit,
                "Delete" => Press::Delete,
                _ => return Ok(false),
            };
            done = Some(Pressed::Card(ticket.id, press));
            Ok(true)
        })
        .map_err(|_| format!("{label:?} is not offered, or a finding has no answer"))?;
        match done {
            Some(Pressed::Own(used)) => self.carry(used),
            Some(Pressed::Card(ticket, press)) => {
                self.handle(Op::Card { ticket, press });
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn record(&mut self, at: RecordRef) -> Result<Option<Value>, String> {
        let plugin = self.plugin.clone();
        let account = super::data::store::account(&at)
            .map_err(|error| error.to_string())?
            .map(str::to_owned);
        let (reply, answer) = std::sync::mpsc::channel();
        self.shared.files().run(move |files| {
            let _ = reply.send(files.get(&plugin, account.as_deref(), &at));
        });
        answer
            .recv_timeout(PATIENCE)
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())
    }

    fn offer(&self) -> Offer {
        Offer::new(Arc::clone(&self.desk), ACCOUNT)
    }

    fn chat(&self, id: &str) -> Result<Chat, String> {
        self.archive
            .chat(id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("the chat {id} is gone"))
    }

    fn message(&self, name: &str) -> Result<(Chat, Message), String> {
        let (chat, id) = self
            .messages
            .get(name)
            .ok_or_else(|| format!("the message {name:?} has not come yet"))?;
        let message = self
            .archive
            .message(chat, id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("the message {name:?} is gone"))?;
        Ok((self.chat(chat)?, message))
    }

    fn menu(
        &self,
        message: Option<&str>,
        chat: Option<&str>,
    ) -> Result<(super::ui::draw::Rows, super::types::UiKey), String> {
        let (chat, message) = match message {
            Some(name) => {
                let (chat, message) = self.message(name)?;
                (chat, Some(message))
            }
            None => (self.chat(&self.chat_id(chat))?, None),
        };
        Ok(self.offer().menu(&chat, message.as_ref()))
    }

    fn set(&mut self, key: &str, value: Value, chat: Option<&str>) {
        let plugin = self.plugin.clone();
        let key = key.to_owned();
        match chat {
            Some(chat) => {
                let chat = self.chat_id(Some(chat));
                self.handle(Op::SetSetting {
                    plugin,
                    key,
                    chat,
                    value,
                    reply: None,
                });
            }
            None => self
                .shared
                .files()
                .run(move |files| files.set_setting(&plugin, &key, value)),
        }
    }

    fn say_chats(&mut self) -> Result<(), String> {
        let chats = self.archive.chats().map_err(|error| error.to_string())?;
        self.gate.tap(&self.archive, &Event::Chats(chats));
        Ok(())
    }

    fn handle(&mut self, op: Op) {
        self.gate.online = true;
        let left = self
            .gate
            .outbox_op(&self.archive, &self.commands, &|_| Ok(()), op);
        if let Some(op) = left {
            self.gate
                .handle(&self.archive, &str::to_owned, &self.commands, op);
        }
        if let Err(why) = self.release() {
            self.said.push(why);
        }
    }

    /// Does what a worker and the window have to do now.
    fn turn(&mut self) {
        while let Ok(command) = self.asked.try_recv() {
            match command {
                Command::Plugin(op) => self.handle(*op),
                // Every file that can be had is here already.
                Command::Download { chat, message, .. } => {
                    let gone = Event::Media {
                        card: None,
                        chat,
                        message,
                        result: Err("the story says it is missing".to_owned()),
                    };
                    self.gate.tap(&self.archive, &gone);
                }
                _ => {}
            }
        }
        const TICK: Duration = Duration::from_millis(50);
        if self.ticked.elapsed() > TICK {
            self.ticked = Instant::now();
            self.handle(Op::Tick);
        }
        for news in self.shared.take_news() {
            let repaint = matches!(news, News::Enabled { .. } | News::ChatCleared(_));
            match self.desk.take_in(news) {
                Some(News::Asks(_)) => self.asks = true,
                Some(News::Failed(why)) => self.said.push(why),
                Some(News::Says { text, .. }) => {
                    let text = self.words(&text);
                    self.said.push(text);
                }
                Some(News::GiveBack { text, .. }) => {
                    let result = if self.composer.is_empty() {
                        self.composer = text.text;
                        Ok(())
                    } else {
                        Err(NoBox::Busy)
                    };
                    self.handle(Op::Returned {
                        ticket: text.ticket,
                        result,
                    });
                }
                Some(News::Toast { toast, .. }) => self.said.push(format!("{toast:?}")),
                _ => {}
            }
            if repaint {
                let mut pages: HashMap<String, Vec<String>> = HashMap::new();
                for (chat, id) in self.messages.values() {
                    pages.entry(chat.clone()).or_default().push(id.clone());
                }
                self.handle(Op::Paint(pages.into_iter().collect()));
            }
        }
    }

    fn until(
        &mut self,
        patience: Duration,
        what: &str,
        mut done: impl FnMut(&mut Self) -> Result<bool, String>,
    ) -> Result<(), String> {
        let deadline = Instant::now() + patience;
        loop {
            self.turn();
            if done(self)? {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(what.to_owned());
            }
            std::thread::sleep(STEP);
        }
    }

    /// Waits until the plugin has nothing left to do.
    fn rest(&mut self, patience: Duration) -> Result<(), String> {
        let idle = Arc::new(AtomicBool::new(true));
        let watched = lock(&self.now).clone();
        if let Some(watched) = watched {
            idle.store(false, Ordering::Relaxed);
            let idle = Arc::clone(&idle);
            std::thread::spawn(move || {
                wait_for(async move {
                    // An instance that ended is idle too.
                    tokio::select! {
                        () = watched.idle(QUIET) => {}
                        _ = watched.ended() => {}
                    }
                });
                idle.store(true, Ordering::Relaxed);
            });
        }
        let since = Instant::now();
        self.until(patience, "the plugin did not come to rest", |_| {
            Ok(idle.load(Ordering::Relaxed) && since.elapsed() > QUIET)
        })
    }

    /// Ends the host, and gives the end of the plugin's log.
    fn close(&mut self) -> String {
        let shared = Arc::clone(&self.shared);
        let closing = std::thread::spawn(move || shared.close());
        while !closing.is_finished() {
            self.turn();
            std::thread::sleep(STEP);
        }
        let _ = closing.join();
        *lock(&self.now) = None;
        super::host::files::end_of(&log_of(&self.folder, &self.plugin), 20)
    }
}

fn log_of(folder: &Path, plugin: &str) -> PathBuf {
    folder.join("logs").join(format!("{plugin}.log"))
}

fn open(
    folder: &Path,
    wasm: &Arc<Wasm>,
    now: &Arc<Mutex<Option<Arc<Watched>>>>,
    requests: &Arc<AtomicUsize>,
    replies: &Arc<Mutex<VecDeque<Reply>>>,
) -> Arc<Shared> {
    let shared = Shared::new(
        folder.join("plugins"),
        folder.join("logs"),
        Box::new(Plain(folder.to_owned())),
        Arc::new(Trapdoor {
            wasm: Arc::clone(wasm),
            now: Arc::clone(now),
        }),
        Waker::default(),
    );
    shared.set_accounts(vec![ACCOUNT.to_owned()]);
    // `provider = "test"` in a script.
    if let Ok(id) = serde_json::from_value(json!("test")) {
        shared.set_providers(&[Provider {
            id,
            ..Provider::default()
        }]);
    }
    let (requests, replies) = (Arc::clone(requests), Arc::clone(replies));
    shared.set_stand_in(Box::new(move || {
        requests.fetch_add(1, Ordering::Relaxed);
        answer(lock(&replies).pop_front())
    }));
    shared
}

fn answer(reply: Option<Reply>) -> Result<Transcript, Refusal> {
    match reply {
        Some(Reply {
            status: None, text, ..
        }) => Ok(Transcript { text }),
        Some(Reply {
            status: Some(200..=299),
            text,
            ..
        }) => Ok(Transcript { text }),
        Some(Reply {
            status: Some(status),
            retry_after,
            ..
        }) => Err(Refusal {
            status,
            retry_after_ms: retry_after.map(|seconds| u64::from(seconds) * 1_000),
        }),
        None => Err(Refusal {
            status: 500,
            retry_after_ms: None,
        }),
    }
}

fn verb(step: &Step) -> &'static str {
    match step {
        Step::Arrives(_) => "arrives",
        Step::Click(_) => "click",
        Step::Send { .. } => "send",
        Step::Edit { .. } => "edit",
        Step::Clear { .. } => "clear",
        Step::Card(_) => "card",
        Step::Press { .. } => "press",
        Step::Sent(_) => "sent",
        Step::Box(_) => "box",
        Step::Spot { .. } => "spot",
        Step::Set { .. } => "set",
        Step::Restart(_) => "restart",
        Step::Band { .. } => "band",
        Step::Menu { .. } => "menu",
        Step::Record { .. } => "record",
        Step::Requests(_) => "requests",
    }
}

#[cfg(test)]
mod tests;
