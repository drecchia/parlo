//! Runs a plugin through a made-up story, for `parlo plugin test`: the real
//! host on a throwaway archive, without a window, an account or the network.
//!
//! What a worker and the window do is done here by one thread: it answers what
//! plugins ask of the archive and keeps the trees.

pub mod away;
pub mod calls;
pub mod doors;
pub mod script;
pub mod sends;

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
use super::host::exits::{Compose, Elsewhere, copy_of};
use super::host::files::{Compiler, OpenDatabases, Wasm};
use super::host::gate::{Gate, Op, Press};
use super::host::llm::Refusal;
use super::host::{News, Shared, lock, wait_for};
use super::install::guard::Mark;
use super::install::{Accepted, Why as Off};
use super::manifest::{self, Hears, Setting, SettingType};
use super::outbox::{Accepted as Sent, End as Left, Kind, New, NoBox, PartKind, Ticket};
use super::runtime::{Flow, Function, Given, HostApi, HostCall, Level};
use super::types::{
    self, ChatKind, ChatRef, Label, MessageRef, NoOwner, Owner, RecordRef, TicketRef, Transcript,
    UiKey,
};
use super::ui::Anchor;
use super::ui::draw::Interaction;
use super::window::{Carried, Desk, EVERYWHERE, Offer, carry, composed, label_text};
use crate::archive::Archive;
use crate::archive::plugins::plugin_fixture;
use crate::backend::{Command, Event, Waker};
use crate::i18n::Locale;
use crate::llm_providers::Provider;
use crate::model::{self, Chat, Message};
use away::Away;
use script::{
    Boxed, Card, Click, How, Is, MessageKind, MessageLine, Reply, Restart, Script, Spot, Step,
};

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

    fn account(&self, account: &str) -> anyhow::Result<Connection> {
        Ok(Connection::open_with_flags(
            home(&self.0, account).join("archive.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }
}

/// Where an account of the story keeps what it has.
fn home(folder: &Path, account: &str) -> PathBuf {
    folder.join("accounts").join(account)
}

/// Wasmtime, whose instances can be made to trap.
struct Trapdoor {
    wasm: Arc<Wasm>,
    /// The plugin that is tested. Any other just runs.
    plugin: String,
    now: Arc<Mutex<Option<Arc<Watched>>>>,
    cut: Arc<Mutex<Option<Cut>>>,
}

/// A restart that waits for a call of the plugin's.
struct Cut {
    after: Function,
    /// How often it is still made. At 0, the restart is due.
    left: usize,
    how: How,
}

/// The host, but for the answer the plugin does not live to hear.
struct Interrupted {
    api: Arc<dyn HostApi>,
    cut: Arc<Mutex<Option<Cut>>>,
}

impl Interrupted {
    fn cut_after<T: Send + 'static>(
        &self,
        function: Function,
        answer: BoxFuture<Result<T, types::Error>>,
    ) -> BoxFuture<Result<T, types::Error>> {
        let cut = Arc::clone(&self.cut);
        Box::pin(async move {
            let answer = answer.await;
            let over = lock(&cut).as_mut().is_some_and(|cut| {
                if cut.after == function && cut.left > 0 {
                    cut.left -= 1;
                    return cut.left == 0;
                }
                false
            });
            if over {
                std::future::pending::<()>().await;
            }
            answer
        })
    }
}

impl HostApi for Interrupted {
    fn has(&self, name: &str) -> bool {
        self.api.has(name)
    }

    fn log(&self, level: Level, text: &str) {
        self.api.log(level, text);
    }

    fn now_ms(&self) -> i64 {
        self.api.now_ms()
    }

    fn call(&self, call: HostCall) -> BoxFuture<Result<String, types::Error>> {
        self.cut_after(call.function, self.api.call(call))
    }

    fn give(&self, call: HostCall) -> BoxFuture<Result<Given, types::Error>> {
        self.cut_after(call.function, self.api.give(call))
    }

    fn take(&self, call: HostCall, bytes: Flow) -> BoxFuture<Result<String, types::Error>> {
        self.cut_after(call.function, self.api.take(call, bytes))
    }

    fn instance_ended(&self, instance: u64) {
        self.api.instance_ended(instance);
    }
}

impl Compiler for Trapdoor {
    fn compile(
        &self,
        plugin: &str,
        wasm: &[u8],
        mark: Mark,
        api: Arc<dyn HostApi>,
    ) -> Result<Arc<dyn Component>, Why> {
        if plugin != self.plugin {
            return self.wasm.compile(plugin, wasm, mark, api);
        }
        let api = Arc::new(Interrupted {
            api,
            cut: Arc::clone(&self.cut),
        });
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

/// A place, what it is of, and its chat.
type Spotted = (Anchor, UiKey, Option<Chat>);

/// How [`Story::message`] knows what a step is about.
fn named(message: Option<&str>, call: Option<&str>) -> Option<String> {
    let call = call.map(calls::entry_of);
    call.or_else(|| message.map(str::to_owned))
}

/// The button of a card that was found.
enum Pressed {
    Own(Interaction),
    Card(String, Press),
}

/// What the worker of one account has.
struct Home {
    id: String,
    archive: Archive,
    gate: Gate,
    commands: UnboundedSender<Command>,
    asked: UnboundedReceiver<Command>,
    ticked: Instant,
}

impl Home {
    fn new(folder: &Path, id: &str) -> Result<Self, String> {
        let failed = |error: &dyn std::fmt::Display| format!("cannot make the archive: {error}");
        let folder = home(folder, id);
        std::fs::create_dir_all(folder.join("media")).map_err(|error| failed(&error))?;
        let archive = plugin_fixture(&folder.join("archive.db")).map_err(|error| failed(&error))?;
        let (commands, asked) = unbounded_channel();
        let home = Self {
            id: id.to_owned(),
            archive,
            gate: Gate::default(),
            commands,
            asked,
            ticked: Instant::now(),
        };
        let left = home
            .gate
            .open_changes(&home.archive, &folder, folder.join("media"));
        home.drop_cached(&left);
        Ok(home)
    }

    /// Drops files from the cache as the worker does.
    fn drop_cached(&self, files: &[PathBuf]) {
        self.gate.take_files(&self.archive);
        for file in files {
            if matches!(self.archive.file_in_use(file), Ok(false)) {
                let _ = std::fs::remove_file(file);
            }
        }
    }
}

struct Story {
    folder: PathBuf,
    wasm: Arc<Wasm>,
    plugin: String,
    /// The account the step is about.
    home: Home,
    others: Vec<Home>,
    shared: Arc<Shared>,
    desk: Arc<Desk>,
    now: Arc<Mutex<Option<Arc<Watched>>>>,
    cut: Arc<Mutex<Option<Cut>>>,
    requests: Arc<AtomicUsize>,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    /// The names of the script, and the account and the id of each here.
    chats: HashMap<String, (String, String)>,
    first: String,
    messages: HashMap<String, (String, String, String)>,
    /// How far the clock was moved on, in seconds.
    passed: i64,
    clock: i64,
    missing: HashSet<String>,
    /// Said to the user, or why nothing happened.
    said: Vec<String>,
    asks: bool,
    /// Texts that left, and the ids their messages get.
    sent: Vec<String>,
    ids: HashMap<String, VecDeque<String>>,
    /// What is in the message boxes and drafts, by account and chat.
    boxes: HashMap<(String, String), String>,
    /// The one the user, or something given back, wrote in last.
    last_box: (String, String),
    clipboard: String,
    away: Arc<Away>,
    /// What the plugin's manifest declares.
    settings: Vec<Setting>,
    /// The other plugins, and what theirs declare.
    beside: Vec<(String, Vec<Setting>)>,
    /// How WhatsApp takes what plugins send.
    answers: VecDeque<sends::Answered>,
    /// What plugins sent.
    outgoing: Vec<sends::Left>,
    /// How the last confirmed forward went.
    dialog: Option<String>,
    /// Chats that take nothing, by account; and whether they are blocked.
    refuses: Vec<(String, String, bool)>,
    /// The chats of privacy ids.
    lids: HashMap<String, String>,
    calls: HashMap<String, calls::Known>,
    /// The copies the user kept, by name.
    saved: Vec<String>,
    outside: doors::Outside,
    /// The numbers that are not on WhatsApp.
    nobody: HashSet<String>,
}

/// Runs `script` with the package at `path`. The error says which step failed
/// and how, with the end of the plugin's log.
///
/// `beside` are the packages of the plugins in [`Script::with`].
pub fn run(
    package: &[u8],
    beside: &[Vec<u8>],
    script: &Script,
    wasm: &Arc<Wasm>,
) -> Result<(), String> {
    let folder = tempfile::tempdir().map_err(|error| format!("no folder to work in: {error}"))?;
    let (plugin, settings) = unpack(folder.path(), package)?;
    let others = beside.iter().map(|package| unpack(folder.path(), package));
    let others = others.collect::<Result<Vec<_>, _>>()?;
    let mut story = Story::new(folder.path(), plugin, settings, Arc::clone(wasm), script)?;
    story.beside = others;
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

/// Puts a package where plugins in development are, and answers its id and the
/// settings it declares.
fn unpack(folder: &Path, package: &[u8]) -> Result<(String, Vec<Setting>), String> {
    let loaded = manifest::unpack(package, manifest::Source::Development)
        .map_err(|problem| problem.to_string())?;
    let plugin = loaded.manifest.id;
    let development = folder.join("plugins/development").join(&plugin);
    std::fs::create_dir_all(&development)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            zip::ZipArchive::new(std::io::Cursor::new(package))
                .and_then(|mut zip| zip.extract(&development))
                .map_err(|error| error.to_string())
        })
        .map_err(|error| format!("cannot unpack the package: {error}"))?;
    Ok((plugin, loaded.manifest.settings))
}

/// The seconds from now to a Wednesday's noon. What a plugin sends waits for
/// the sending hours, and a story has to end the same at any time of the day.
fn until_a_noon() -> i64 {
    let (zone, now) = (jiff::tz::TimeZone::system(), jiff::Timestamp::now());
    let today = zone.to_datetime(now).date();
    today
        .nth_weekday(1, jiff::civil::Weekday::Wednesday)
        .and_then(|day| zone.to_timestamp(day.at(12, 0, 0, 0)))
        .map_or(0, |noon| noon.as_second() - now.as_second())
}

impl Story {
    fn new(
        folder: &Path,
        plugin: String,
        settings: Vec<Setting>,
        wasm: Arc<Wasm>,
        script: &Script,
    ) -> Result<Self, String> {
        let mut homes = script
            .accounts
            .iter()
            .map(|account| Home::new(folder, &account.id));
        let home = homes.next().ok_or("there is no account")??;
        let others = homes.collect::<Result<Vec<_>, _>>()?;
        let accounts = script.accounts.iter().enumerate().map(account).collect();
        let now = Arc::default();
        let cut = Arc::default();
        let requests = Arc::default();
        let replies = Arc::new(Mutex::new(script.replies.iter().cloned().collect()));
        let away = Away::new(script);
        let trapdoor = Trapdoor {
            wasm: Arc::clone(&wasm),
            plugin: plugin.clone(),
            now: Arc::clone(&now),
            cut: Arc::clone(&cut),
        };
        let shared = open(folder, accounts, trapdoor, &requests, &replies, &away);
        let mut story = Self {
            folder: folder.to_owned(),
            wasm,
            plugin,
            home,
            others,
            desk: Arc::new(Desk::new(Arc::clone(&shared))),
            shared,
            now,
            cut,
            requests,
            replies,
            chats: HashMap::new(),
            first: String::new(),
            messages: HashMap::new(),
            passed: until_a_noon(),
            clock: NOW,
            missing: HashSet::new(),
            said: Vec::new(),
            asks: false,
            sent: Vec::new(),
            ids: HashMap::new(),
            boxes: HashMap::new(),
            last_box: Default::default(),
            clipboard: String::new(),
            away,
            settings,
            beside: Vec::new(),
            answers: script.outcomes.iter().cloned().collect(),
            outgoing: Vec::new(),
            dialog: None,
            refuses: Vec::new(),
            lids: HashMap::new(),
            calls: HashMap::new(),
            saved: Vec::new(),
            outside: doors::Outside::new()?,
            nobody: script
                .numbers
                .iter()
                .filter(|known| !known.on_whatsapp)
                .map(|known| known.number.clone())
                .collect(),
        };
        calls::lay_out(folder, &script.files)?;
        story.shared.pass(story.passed * 1000);
        let stored = |error: rusqlite::Error| format!("cannot fill the archive: {error}");
        for chat in &script.chats {
            let server = match chat.kind {
                ChatKind::Direct => "s.whatsapp.net",
                ChatKind::Group => "g.us",
                ChatKind::Broadcast => "broadcast",
                ChatKind::Channel => "newsletter",
            };
            let id = format!("{}@{server}", chat.id);
            let account = chat.account.as_ref().unwrap_or(&script.accounts[0].id);
            story.go_home(account);
            story
                .home
                .archive
                .ensure_chat(&id, chat.name.as_ref().unwrap_or(&chat.id))
                .map_err(stored)?;
            if let Some(lid) = &chat.lid {
                let archive = &story.home.archive;
                archive.put_lid(lid, &chat.id).map_err(stored)?;
                story.lids.insert(format!("{lid}@lid"), id.clone());
            }
            if chat.locked {
                story.home.archive.set_locked(&id, true).map_err(stored)?;
            }
            if chat.blocked || !chat.can_write {
                let refused = (account.clone(), id.clone(), chat.blocked);
                story.refuses.push(refused);
            }
            if story.first.is_empty() {
                story.first.clone_from(&chat.id);
            }
            story.chats.insert(chat.id.clone(), (account.clone(), id));
        }
        for message in &script.messages {
            story.go_to_chat(message.chat.as_deref());
            story.store(message)?;
        }
        Ok(story)
    }

    fn store(&mut self, line: &MessageLine) -> Result<Message, String> {
        self.clock += 60;
        let chat = self.chat_id(line.chat.as_deref());
        let path = home(&self.folder, &self.home.id)
            .join("media")
            .join(format!("{}.{}", self.messages.len(), line.kind.ending()));
        if line.missing {
            self.missing.insert(line.id.clone());
        } else if line.kind != MessageKind::Text && line.kind.plain().is_none() {
            std::fs::write(&path, b"a made-up file")
                .map_err(|error| format!("cannot write a file: {error}"))?;
        }
        let mut content = match line.kind {
            MessageKind::Text => json!({ "kind": "text", "text": line.text }),
            MessageKind::Audio => json!({
                "kind": "audio", "mime": "audio/ogg", "size": 14, "seconds": 3, "voice": true,
            }),
            MessageKind::Image => json!({ "kind": "image", "mime": "image/jpeg", "size": 14 }),
            MessageKind::Video => json!({
                "kind": "video", "mime": "video/mp4", "size": 14, "seconds": 3,
            }),
            MessageKind::Document => json!({
                "kind": "document", "mime": "application/pdf", "size": 14, "name": "notes.pdf",
            }),
            MessageKind::Sticker => json!({ "kind": "sticker", "mime": "image/webp", "size": 14 }),
            MessageKind::Location | MessageKind::Contact | MessageKind::Poll => json!({}),
        };
        for (field, value) in &line.content {
            content[field] = value.clone();
        }
        let bad = |error: &dyn std::fmt::Display| {
            format!("cannot make the message {:?}: {error}", line.id)
        };
        if let Some(kind) = line.kind.plain() {
            let made = sends::plain(kind, &content).map_err(|error| bad(&error))?;
            content = serde_json::to_value(made).map_err(|error| bad(&error))?;
        } else if line.kind != MessageKind::Text {
            let told: types::Content =
                serde_json::from_value(content).map_err(|error| bad(&error))?;
            let path = (!line.missing).then_some(path);
            let mut drawn =
                super::content::drawn(&told, path).ok_or_else(|| bad(&"it has no file"))?;
            if let model::Content::Image { caption, .. }
            | model::Content::Video { caption, .. }
            | model::Content::Document { caption, .. } = &mut drawn
            {
                *caption = (!line.text.is_empty()).then(|| line.text.clone());
            }
            content = serde_json::to_value(drawn).map_err(|error| bad(&error))?;
        }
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
        self.home
            .archive
            .insert_message(&message, None)
            .map_err(|error| format!("cannot store the message {:?}: {error}", line.id))?;
        let account = self.home.id.clone();
        self.messages
            .insert(line.id.clone(), (account, chat, line.id.clone()));
        Ok(message)
    }

    fn chat_id(&self, name: Option<&str>) -> String {
        let name = name.unwrap_or(&self.first);
        self.chats
            .get(name)
            .map(|(_, id)| id.clone())
            .unwrap_or_default()
    }

    /// From here on the story is about this account.
    fn go_home(&mut self, account: &str) {
        if let Some(home) = self.others.iter_mut().find(|home| home.id == account) {
            std::mem::swap(&mut self.home, home);
        }
    }

    fn go_to_call(&mut self, call: &str) {
        if let Some(account) = self.calls.get(call).map(|known| known.account().to_owned()) {
            self.go_home(&account);
        }
    }

    fn go_to_chat(&mut self, name: Option<&str>) {
        let name = name.unwrap_or(&self.first);
        if let Some((account, _)) = self.chats.get(name).cloned() {
            self.go_home(&account);
        }
    }

    /// Goes to the account a step is about: that of its message, of its chat,
    /// or of the first one.
    fn go_to(&mut self, step: &Step) {
        let (message, chat) = match step {
            Step::Arrives(line) => (None, &line.chat),
            Step::Click(Click {
                call: Some(call), ..
            })
            | Step::Menu {
                call: Some(call), ..
            }
            | Step::Record {
                call: Some(call), ..
            }
            | Step::Band {
                call: Some(call), ..
            }
            | Step::Spot {
                call: Some(call), ..
            } => return self.go_to_call(call),
            Step::Sound(said) => return self.go_to_call(&said.call),
            Step::Call(is) => (None, &is.chat),
            Step::Click(Click { message, chat, .. })
            | Step::Menu { message, chat, .. }
            | Step::Record { message, chat, .. } => (message.as_ref(), chat),
            Step::Band { message, .. } => (message.as_ref(), &None),
            Step::Edit { message, .. }
            | Step::Changes { message, .. }
            | Step::Revokes { message }
            | Step::Deletes { message } => (Some(message), &None),
            Step::Send { chat, .. }
            | Step::Clear { chat }
            | Step::Hides { chat, .. }
            | Step::Card(Card { chat, .. })
            | Step::Press { chat, .. }
            | Step::Spot { chat, .. }
            | Step::Types { chat, .. }
            | Step::Mentions { chat, .. }
            | Step::Set { chat, .. } => (None, chat),
            Step::Forward(sends::Forward { from, .. }) | Step::Rows(sends::Rows { from, .. }) => {
                return self.go_to_chat(Some(from));
            }
            Step::Pace(paced) => return self.go_to_chat(Some(&paced.chat)),
            Step::Unread(unread) => (None, &unread.chat),
            Step::Account(_)
            | Step::Dialog(_)
            | Step::Outgoing(_)
            | Step::Tickets(_)
            | Step::Paces(_)
            | Step::Sent(_)
            | Step::Box(_)
            | Step::Locks(_)
            | Step::Copied(_)
            | Step::Fetched(_)
            | Step::Ran(_)
            | Step::Toasts(_)
            | Step::Restart(_)
            | Step::Passes(_)
            | Step::Strip(_)
            | Step::File(_)
            | Step::Saves(_)
            | Step::Asks(_)
            | Step::Answered(_)
            | Step::HangsUp(_)
            | Step::Runs(_)
            | Step::Plugin(_)
            | Step::Setting { .. }
            | Step::Requests(_) => (None, &None),
        };
        match message.and_then(|name| self.messages.get(name)).cloned() {
            Some((account, ..)) => self.go_home(&account),
            None => self.go_to_chat(chat.as_deref()),
        }
    }

    /// Does the same in every account.
    fn each<T>(
        &mut self,
        mut work: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<(), String> {
        work(self)?;
        for at in 0..self.others.len() {
            std::mem::swap(&mut self.home, &mut self.others[at]);
            let done = work(self);
            std::mem::swap(&mut self.home, &mut self.others[at]);
            done?;
        }
        Ok(())
    }

    fn attach(&mut self) -> Result<(), String> {
        self.each(|story| {
            let attach = Op::Attach {
                shared: Arc::clone(&story.shared),
                account: story.home.id.clone(),
            };
            story.handle(attach);
            story.say_chats()
        })
    }

    fn tell(&mut self, script: &Script) -> Result<(), String> {
        self.attach()?;
        self.takes_no_breaks()?;
        for (key, value) in &script.settings {
            self.set(key, value.clone(), None);
        }
        for chat in &script.chats {
            self.go_to_chat(Some(&chat.id));
            for (key, value) in &chat.settings {
                self.set(key, value.clone(), Some(&chat.id));
            }
        }
        for (plugin, settings) in self.beside.clone() {
            for (key, value) in script
                .with
                .get(&plugin)
                .into_iter()
                .flat_map(|w| &w.settings)
            {
                self.set_of(&plugin, &settings, key, value.clone(), None);
            }
            self.enable(&plugin)?;
        }
        if let Some(version) = script.updates_from.clone() {
            self.shared.files().run(move |files| files.assume(version));
        }
        self.enable(&self.plugin.clone())?;
        self.rest(START)
            .map_err(|why| format!("enabling the plugin: {why}"))?;
        for (number, step) in script.steps.iter().enumerate() {
            self.step(step)
                .map_err(|why| format!("step {}, {}: {why}", number + 1, verb(step)))?;
        }
        Ok(())
    }

    fn enable(&mut self, plugin: &str) -> Result<(), String> {
        let folder = self.folder.join("plugins/development").join(plugin);
        self.shared.files().run(move |files| files.propose(&folder));
        self.until(START, "it was not enabled", |story| {
            if story.asks {
                story.asks = false;
                story.shared.files().run(|files| {
                    files.answer(Some(Accepted {
                        scope: Scope::EveryAccount,
                        locked_chats: false,
                        drop_waiting: false,
                    }));
                });
            }
            Ok(story.runs(plugin) || story.is_off_by_itself(plugin))
        })
        .map_err(|why| format!("enabling {plugin}: {why}"))?;
        // The notice about recording is the window's, and was read.
        if let Some(live) = self.shared.live(plugin)
            && live.manifest.calls_audio == Some(Hears::WhileOn)
        {
            self.shared.allow_recording(plugin);
        }
        Ok(())
    }

    /// Whether an update turned it off, for its own switch was.
    fn is_off_by_itself(&self, plugin: &str) -> bool {
        let (answer, off) = std::sync::mpsc::channel();
        let plugin = plugin.to_owned();
        self.shared.files().run(move |files| {
            let _ = answer.send(files.why_off(&plugin) == Some(&Off::OwnSwitch));
        });
        off.recv().unwrap_or(false)
    }

    fn runs(&self, plugin: &str) -> bool {
        self.shared.live(plugin).is_some() && self.shared.engine().status(plugin).is_some()
    }

    fn is_on(&self) -> bool {
        self.runs(&self.plugin) && self.beside.iter().all(|(plugin, _)| self.runs(plugin))
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        self.go_to(step);
        match step {
            Step::Arrives(line) => {
                let message = self.store(line)?;
                if !line.from_me {
                    let unread = self.home.archive.bump_unread(&message.chat);
                    unread.map_err(|error| format!("cannot count it: {error}"))?;
                }
                self.say_chats()?;
                let gate = &self.home.gate;
                gate.stored(&self.home.archive, &message, true, !line.from_me);
                Ok(())
            }
            Step::Send { id, chat, text } => self.send(id, chat.as_deref(), text),
            Step::Edit { message, text } => self.edit(message, text),
            Step::Changes { message, text } => {
                let (chat, message) = self.message(message)?;
                self.rewrite(&chat.id, &message.id, text).map(drop)
            }
            Step::Revokes { message } => self.revoke(message),
            Step::Deletes { message } => self.delete(message),
            Step::Passes(passes) => {
                // Who waits for something begins to before the time passes.
                if self.outside.is_open() {
                    self.rest(PATIENCE)?;
                }
                self.passed += passes.seconds();
                self.clock += passes.seconds();
                self.shared.pass(passes.seconds() * 1000);
                self.catch_up()
            }
            Step::Clear { chat } => self.clear(chat.as_deref()),
            Step::Hides { chat, locked } => {
                let chat = self.chat_id(chat.as_deref());
                let set = self.home.archive.set_locked(&chat, *locked);
                set.map_err(|error| format!("cannot lock it: {error}"))?;
                self.say_chats()
            }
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
            Step::Box(boxed) => {
                let (at, text) = match boxed {
                    Boxed::Last(text) => (None, text),
                    Boxed::Of { chat, text } => {
                        let at = self.chats.get(chat).cloned();
                        (
                            Some(at.ok_or_else(|| format!("there is no chat {chat:?}"))?),
                            text,
                        )
                    }
                };
                let mut found = String::new();
                self.until(PATIENCE, "", |story| {
                    let at = at.as_ref().unwrap_or(&story.last_box);
                    found = story.boxes.get(at).cloned().unwrap_or_default();
                    Ok(found == *text)
                })
                .map_err(|_| format!("expected {text:?}, found {found:?}"))
            }
            Step::Types { chat, text } => {
                let at = (self.home.id.clone(), self.chat_id(chat.as_deref()));
                self.boxes.insert(at.clone(), text.clone());
                self.last_box = at;
                Ok(())
            }
            Step::Locks(locked) => {
                self.shared.set_app_locked(*locked);
                self.shared.set_lock_set(*locked);
                Ok(())
            }
            Step::Mentions {
                chat,
                text,
                items,
                line,
            } => {
                let mut found = (Vec::new(), None);
                self.until(PATIENCE, "", |story| {
                    let chat = story.chat(&story.chat_id(chat.as_deref()))?;
                    found = story.offer().names_for(&chat, text);
                    Ok(items.as_ref().is_none_or(|items| *items == found.0)
                        && (line.is_none() && items.is_some() || *line == found.1))
                })
                .map_err(|_| format!("found {found:?}"))
            }
            Step::Copied(text) => self
                .until(PATIENCE, "", |story| Ok(story.clipboard == *text))
                .map_err(|_| format!("expected {text:?}, found {:?}", self.clipboard)),
            Step::Fetched(wanted) => {
                self.rest(PATIENCE)?;
                self.away.fetched(wanted)
            }
            Step::Ran(wanted) => {
                self.rest(PATIENCE)?;
                self.away.ran(wanted)
            }
            Step::Toasts(wanted) => {
                self.until(PATIENCE, "", |story| Ok(story.said.len() >= wanted.len()))
                    .and_then(|()| self.rest(PATIENCE))
                    .map_err(|_| format!("expected {wanted:?}, found {:?}", self.said))?;
                let found = std::mem::take(&mut self.said);
                if found == *wanted {
                    Ok(())
                } else {
                    Err(format!("expected {wanted:?}, found {found:?}"))
                }
            }
            Step::Spot {
                at,
                chat,
                call,
                lines,
            } => {
                if lines.is_empty() {
                    self.rest(PATIENCE)?;
                }
                let mut found = Vec::new();
                self.until(PATIENCE, "", |story| {
                    let place = story.spot(*at, chat.as_deref(), call.as_deref())?;
                    let Some((anchor, key, chat)) = place else {
                        found.clear();
                        return Ok(lines.is_empty());
                    };
                    for op in story.offer().missing(anchor, &key, chat.as_ref(), None) {
                        story.handle(op);
                    }
                    found = story.lines_at(anchor, &key, chat.as_ref());
                    Ok(found == *lines)
                })
                .map_err(|_| format!("expected {lines:?}, found {found:?}"))
            }
            Step::Click(click) => {
                if let Some(at) = click.at {
                    let mut used = None;
                    self.until(PATIENCE, "", |story| {
                        let place = story.spot(at, click.chat.as_deref(), click.call.as_deref())?;
                        let Some((anchor, key, chat)) = place else {
                            return Ok(false);
                        };
                        for op in story.offer().missing(anchor, &key, chat.as_ref(), None) {
                            story.handle(op);
                        }
                        let offer = story.offer();
                        let keys = match &chat {
                            // The newest one that has it.
                            Some(chat) if anchor == Anchor::TimelineBand => {
                                offer.row_keys(chat).into_iter().rev().collect()
                            }
                            _ => vec![key],
                        };
                        used = keys.iter().find_map(|key| {
                            let (label, values) = (&click.label, &click.values);
                            offer.button(anchor, key, chat.as_ref(), label, values)
                        });
                        Ok(used.is_some())
                    })
                    .map_err(|_| format!("{:?} is not offered", click.label))?;
                    return used.map_or(Ok(()), |used| self.carry(used));
                }
                // Nobody reaches a menu while a dialog is open.
                if let Some(open) = self.shared.dialog() {
                    self.shared.close_dialog(&open.plugin, None);
                }
                // The item may only be on its way.
                let mut used = None;
                let of = named(click.message.as_deref(), click.call.as_deref());
                self.until(PATIENCE, "", |story| {
                    let (rows, key) = story.menu(of.as_deref(), click.chat.as_deref())?;
                    used = rows.choose(&click.label, &key);
                    Ok(used.is_some())
                })
                .map_err(|why| format!("{:?} is not offered{why}", click.label))?;
                used.map_or(Ok(()), |used| self.carry(used))
            }
            Step::Plugin(is) => {
                let on = *is == Is::On;
                self.until(PATIENCE, "", |story| Ok(story.runs(&story.plugin) == on))
                    .map_err(|_| format!("it is {}", if on { "off" } else { "on" }))
            }
            Step::Setting { key, value } => {
                let mut found = None;
                self.until(PATIENCE, "", |story| {
                    let declared = story.settings.iter().find(|setting| setting.key == *key);
                    let default = declared.map(|setting| setting.default.clone());
                    found = story.shared.saved_for_app(&story.plugin, key).or(default);
                    found = found.take().filter(|found| !found.is_null());
                    Ok(found == *value)
                })
                .map_err(|_| format!("expected {value:?}, found {found:?}"))
            }
            Step::Set { key, value, chat } => {
                self.set(key, value.clone(), chat.as_deref());
                let name = chat.clone();
                self.until(PATIENCE, "it was not saved", |story| {
                    let chat = name.as_deref().map(|name| ChatRef {
                        account: story.home.id.clone(),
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
                    account: self.home.id.clone(),
                    chat: self.chat_id(Some(name)),
                });
                // Who hears of changes follows the setting.
                self.catch_up()?;
                self.shared
                    .setting_changed(self.plugin.clone(), key.clone(), chat, None);
                Ok(())
            }
            Step::Restart(Restart::Now(how)) => {
                self.rest(PATIENCE)?;
                self.restart(*how)
            }
            Step::Restart(Restart::Later(later)) => {
                let after = function(&later.after)
                    .ok_or_else(|| format!("there is no call {:?}", later.after))?;
                *lock(&self.cut) = Some(Cut {
                    after,
                    left: later.times.max(1),
                    how: later.how,
                });
                Ok(())
            }
            Step::Band {
                message,
                call,
                lines,
            } => {
                let of = named(message.as_deref(), call.as_deref()).unwrap_or_default();
                if lines.is_empty() {
                    self.rest(PATIENCE)?;
                }
                let mut found = Vec::new();
                self.until(PATIENCE, "", |story| {
                    // One that was sent may only be on its way.
                    let Ok((chat, message)) = story.message(&of) else {
                        found.clear();
                        return Ok(lines.is_empty());
                    };
                    let offer = story.offer();
                    let key = offer.key(&chat, &message);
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
                call,
                chat,
                items,
            } => {
                let of = named(message.as_deref(), call.as_deref());
                if items.is_empty() {
                    self.rest(PATIENCE)?;
                }
                let anchor = if of.is_some() {
                    Anchor::MessageMenu
                } else {
                    Anchor::ChatMenu
                };
                let mut found = Vec::new();
                self.until(PATIENCE, "", |story| {
                    let (rows, _) = story.menu(of.as_deref(), chat.as_deref())?;
                    found = rows.labels(anchor).map(str::to_owned).collect();
                    Ok(found == *items)
                })
                .map_err(|_| format!("expected {items:?}, found {found:?}"))
            }
            Step::Record {
                message,
                call,
                chat,
                key,
                value,
            } => {
                if value.is_none() {
                    self.rest(PATIENCE)?;
                }
                let owner = match (message, chat) {
                    _ if let Some(call) = call => Owner::Call(self.call_ref(call)?),
                    (Some(message), _) => {
                        let (_, chat, id) = self.messages[message].clone();
                        Owner::Message(MessageRef {
                            account: self.home.id.clone(),
                            chat,
                            id,
                        })
                    }
                    (None, Some(chat)) => Owner::Chat(ChatRef {
                        account: self.home.id.clone(),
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
            Step::Account(is) => self.account(is),
            Step::Forward(forward) => self.forward(forward),
            Step::Rows(rows) => self.rows(rows),
            Step::Dialog(expected) => match &self.dialog {
                Some(found) if found == expected => Ok(()),
                found => Err(format!("expected {expected:?}, found {found:?}")),
            },
            Step::Outgoing(expected) => self.outgoing(expected),
            Step::Tickets(expected) => self.count_tickets(expected),
            Step::Paces(paces) => self.paces(*paces),
            Step::Pace(paced) => self.paced(paced),
            Step::Call(is) => self.call(is),
            Step::Sound(said) => self.sound(said),
            Step::Strip(strip) => self.strip(strip),
            Step::File(look) => self.file_is(look),
            Step::Saves(saves) => self.saves(saves),
            Step::Asks(asks) => self.asks(asks),
            Step::Answered(answered) => self.answered(answered),
            Step::HangsUp(id) => self.hangs_up(id),
            Step::Runs(runs) => self.runs_command(runs),
            Step::Unread(unread) => self.unread(unread),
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

    fn restart(&mut self, how: How) -> Result<(), String> {
        if how == How::Trap {
            let watched = lock(&self.now).take();
            if let Some(watched) = watched {
                watched.trap();
            }
            let trapped = Instant::now();
            return self.until(PATIENCE, "it did not come back", |story| {
                let running = story
                    .shared
                    .engine()
                    .status(&story.plugin)
                    .is_some_and(|status| status.running);
                // One that has nothing to do starts with the next delivery.
                Ok(lock(&story.now).is_some()
                    || !running && trapped.elapsed() > Duration::from_secs(2))
            });
        }
        let accounts = self.shared.known_accounts();
        self.close();
        let folder = self.folder.clone();
        self.each(|story| {
            story.home = Home::new(&folder, &story.home.id)?;
            Ok(())
        })?;
        let trapdoor = Trapdoor {
            wasm: Arc::clone(&self.wasm),
            plugin: self.plugin.clone(),
            now: Arc::clone(&self.now),
            cut: Arc::clone(&self.cut),
        };
        self.shared = open(
            &self.folder,
            accounts,
            trapdoor,
            &self.requests,
            &self.replies,
            &self.away,
        );
        self.shared.pass(self.passed * 1000);
        self.desk = Arc::new(Desk::new(Arc::clone(&self.shared)));
        self.shared.files().run(|_| {});
        self.attach()?;
        self.calls_cut()?;
        self.until(START, "the plugin did not come back", |story| {
            Ok(story.is_on())
        })
    }

    fn carry(&mut self, used: Interaction) -> Result<(), String> {
        match carry(&self.shared, used) {
            Carried::Worker(_, op) | Carried::Anyone(op) => self.handle(op),
            Carried::Done => {}
            Carried::OpenSettings => return Err("it opens Settings: use `set`".to_owned()),
        }
        Ok(())
    }

    /// None for the screen of a call that is over.
    fn spot(
        &self,
        at: Spot,
        chat: Option<&str>,
        call: Option<&str>,
    ) -> Result<Option<Spotted>, String> {
        let anchor = match at {
            Spot::ComposerBand => Anchor::ComposerBand,
            Spot::PollBand => Anchor::PollBand,
            Spot::SettingsBand => Anchor::SettingsBand,
            Spot::TimelineBand => Anchor::TimelineBand,
            Spot::ChatBadge => Anchor::ChatBadge,
            Spot::CallBand => Anchor::CallBand,
            Spot::Dialog => Anchor::Dialog,
        };
        if at == Spot::SettingsBand {
            return Ok(Some((anchor, EVERYWHERE, None)));
        }
        if at == Spot::CallBand {
            let screen = self.call_screen(call.unwrap_or_default())?;
            return Ok(screen.map(|(key, chat)| (anchor, key, chat)));
        }
        let chat = self.chat(&self.chat_id(chat))?;
        let key = UiKey::Chat(self.offer().chat(&chat));
        Ok(Some((anchor, key, Some(chat))))
    }

    /// What is drawn at a place, a line each.
    fn lines_at(&self, anchor: Anchor, key: &UiKey, chat: Option<&Chat>) -> Vec<String> {
        let offer = self.offer();
        match (anchor, chat) {
            (Anchor::TimelineBand, Some(chat)) => offer
                .row_keys(chat)
                .iter()
                .flat_map(|key| offer.lines(anchor, key, Some(chat), None))
                .collect(),
            (Anchor::ChatBadge, Some(chat)) => {
                let badges = offer.badges(Locale::English, chat).into_iter();
                badges.map(|(_, tip)| tip).collect()
            }
            _ => offer.lines(anchor, key, chat, None),
        }
    }

    fn send(&mut self, id: &str, chat: Option<&str>, text: &str) -> Result<(), String> {
        let chat = self.chat_id(chat);
        self.last_box = (self.home.id.clone(), chat.clone());
        self.boxes.remove(&self.last_box);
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
        let message = self.rewrite(chat, id, text)?;
        self.sent.push(text.to_owned());
        Ok(message)
    }

    /// What an edit does that arrives.
    fn rewrite(&mut self, chat: &str, id: &str, text: &str) -> Result<Message, String> {
        let failed = |error: rusqlite::Error| format!("cannot edit the message {id:?}: {error}");
        let gone = || format!("the message {id:?} is gone");
        let mut message = self
            .home
            .archive
            .message(chat, id)
            .map_err(failed)?
            .ok_or_else(gone)?;
        if !message.content.set_edited_text(text.to_owned()) {
            return Err(format!("the message {id:?} has no text to edit"));
        }
        self.home
            .archive
            .set_edited_content(chat, id, &message.content, &[])
            .map_err(failed)?;
        self.say_chats()?;
        Ok(message)
    }

    fn revoke(&mut self, name: &str) -> Result<(), String> {
        let failed = |error: rusqlite::Error| format!("cannot delete the message: {error}");
        let (chat, message) = self.message(name)?;
        let files = self
            .home
            .archive
            .files_only_in(std::slice::from_ref(&chat.id), &message.id)
            .map_err(failed)?;
        self.home
            .archive
            .set_content(&chat.id, &message.id, &model::Content::Revoked, false)
            .map_err(failed)?;
        self.home.drop_cached(&files);
        self.say_chats()
    }

    fn delete(&mut self, name: &str) -> Result<(), String> {
        let failed = |error: rusqlite::Error| format!("cannot delete the message: {error}");
        let (chat, message) = self.message(name)?;
        let files = self
            .home
            .archive
            .files_only_in(std::slice::from_ref(&chat.id), &message.id)
            .map_err(failed)?;
        self.home
            .archive
            .delete_message(&chat.id, &message.id)
            .map_err(failed)?;
        self.home.drop_cached(&files);
        let deleted = Event::MessageDeleted {
            chat: chat.id,
            id: message.id,
        };
        self.home.gate.tap(&self.home.archive, &deleted);
        self.say_chats()
    }

    fn clear(&mut self, chat: Option<&str>) -> Result<(), String> {
        let chat = self.chat_id(chat);
        let through = self.clock;
        self.home
            .archive
            .remove_chat_through(&chat, through, false)
            .map_err(|error| format!("cannot clear it: {error}"))?;
        let cleared = Event::ChatCleared {
            chat,
            through,
            delete_starred: true,
            kept_starred: false,
        };
        self.home.gate.tap(&self.home.archive, &cleared);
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
            pressed_at: None,
        };
        let accepted = if self.home.gate.may_hold() {
            self.home.gate.with_outbox(
                &self.home.archive,
                &self.home.commands,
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
        if !self.home.gate.row_due(&self.home.archive, &message) {
            return Err("what a later start needs could not be stored".to_owned());
        }
        self.home
            .archive
            .insert_message(&message, None)
            .map_err(|error| format!("cannot store the message {id:?}: {error}"))?;
        let account = self.home.id.clone();
        self.messages
            .insert(id.to_owned(), (account, chat.to_owned(), id.to_owned()));
        self.home
            .gate
            .stored(&self.home.archive, &message, true, false);
        self.sent.push(text.to_owned());
        self.say_chats()
    }

    fn release(&mut self) -> Result<(), String> {
        self.look_up();
        let mut next = self.home.gate.next_release(true);
        while let Some(release) = next {
            if let Some(by) = release.made_by.clone() {
                self.send_made(release, by)?;
                next = self.home.gate.next_release(false);
                continue;
            }
            if let Some(id) = &release.editing {
                let message = self.edited(&release.chat, id, &release.text)?;
                let may = self.may_send();
                let about = self.home.gate.with_outbox(
                    &self.home.archive,
                    &self.home.commands,
                    &may,
                    |outbox, db, out, now| {
                        outbox.ended(db, out, &release.ticket, 0, Left::Done, now)
                    },
                );
                if let Some(about) = about {
                    self.home
                        .gate
                        .edit_stored(&self.home.archive, &message, about);
                }
                next = self.home.gate.next_release(false);
                continue;
            }
            let id = self
                .ids
                .remove(&release.ticket)
                .and_then(|mut ids| ids.pop_front())
                .unwrap_or_else(|| format!("sent-{}", self.sent.len()));
            self.home.gate.hand(&release.ticket, 0);
            let left = self.leaves(&release.chat, &id, &release.text);
            self.home.gate.handed();
            left?;
            let may = self.may_send();
            self.home.gate.with_outbox(
                &self.home.archive,
                &self.home.commands,
                &may,
                |outbox, db, out, now| {
                    outbox.ended(db, out, &release.ticket, 0, Left::Done, now);
                },
            );
            next = self.home.gate.next_release(false);
        }
        Ok(())
    }

    /// The text of a chat that waits for the user.
    fn held(&self, chat: Option<&str>) -> Option<Ticket> {
        let chat = self.chat_id(chat);
        let mut tickets = self.home.gate.tickets().iter();
        tickets.rfind(|ticket| ticket.chat == chat).cloned()
    }

    fn card_key(&self, ticket: &Ticket) -> UiKey {
        UiKey::Ticket(TicketRef {
            account: self.home.id.clone(),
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
        Offer::new(Arc::clone(&self.desk), &self.home.id)
    }

    fn chat(&self, id: &str) -> Result<Chat, String> {
        self.home
            .archive
            .chat(id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("the chat {id} is gone"))
    }

    fn message(&self, name: &str) -> Result<(Chat, Message), String> {
        let (_, chat, id) = self
            .messages
            .get(name)
            .ok_or_else(|| format!("the message {name:?} has not come yet"))?;
        let message = self
            .home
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
        let (plugin, settings) = (self.plugin.clone(), self.settings.clone());
        self.set_of(&plugin, &settings, key, value, chat);
    }

    fn set_of(
        &mut self,
        plugin: &str,
        settings: &[Setting],
        key: &str,
        mut value: Value,
        chat: Option<&str>,
    ) {
        let plugin = plugin.to_owned();
        let mut secrets = Vec::new();
        if let Some(setting) = settings.iter().find(|setting| setting.key == key) {
            if setting.kind == SettingType::Choices {
                // Before every message of the story.
                value = away::ticked(&value, NOW * 1000);
            }
            secrets = away::apart(&plugin, setting, &mut value);
        }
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
            None => self.shared.files().run(move |files| {
                if !value.is_null() {
                    files.set_setting(&plugin, &key, value);
                }
                for (entry, typed) in secrets {
                    if let Err(why) = files.preset_secret(&entry, &typed) {
                        log::warn!("an address of the story was not saved: {why}");
                    }
                }
            }),
        }
    }

    fn say_chats(&mut self) -> Result<(), String> {
        let chats = self
            .home
            .archive
            .chats()
            .map_err(|error| error.to_string())?;
        self.home.gate.tap(&self.home.archive, &Event::Chats(chats));
        Ok(())
    }

    fn handle(&mut self, op: Op) {
        let known = self.shared.known_accounts();
        let mut known = known.iter().filter(|known| known.account == self.home.id);
        let connected = known.all(|known| known.state == types::AccountState::Connected);
        self.home.gate.online = true;
        self.home.gate.connected = connected;
        let may = self.may_send();
        let left = self
            .home
            .gate
            .outbox_op(&self.home.archive, &self.home.commands, &may, op);
        if let Some(op) = left {
            let chat = |id: &str| self.lids.get(id).map_or(id, String::as_str).to_owned();
            self.home
                .gate
                .handle(&self.home.archive, &chat, &self.home.commands, op);
        }
        if let Err(why) = self.release() {
            self.said.push(why);
        }
    }

    /// Does what a worker has to do now.
    fn serve(&mut self) {
        while let Ok(command) = self.home.asked.try_recv() {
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
                    self.home.gate.tap(&self.home.archive, &gone);
                }
                Command::MarkRead { chat, .. } => {
                    if let Err(error) = self.home.archive.mark_read(&chat) {
                        self.said.push(format!("it was not marked read: {error}"));
                    }
                }
                _ => {}
            }
        }
        const TICK: Duration = Duration::from_millis(50);
        if self.home.ticked.elapsed() > TICK {
            self.home.ticked = Instant::now();
            self.handle(Op::Tick);
        }
    }

    /// Does what the workers and the window have to do now.
    fn turn(&mut self) {
        let due = lock(&self.cut).take_if(|cut| cut.left == 0);
        if let Some(cut) = due
            && let Err(why) = self.restart(cut.how)
        {
            self.said.push(why);
        }
        let _ = self.each(|story| {
            story.serve();
            Ok(())
        });
        for news in self.shared.take_news() {
            let repaint = matches!(news, News::Enabled { .. } | News::ChatCleared(_));
            match self.desk.take_in(news) {
                Some(News::Asks(_)) => self.asks = true,
                Some(News::Failed(why)) => self.said.push(why),
                Some(News::Says { text, .. }) => {
                    let text = self.words(&text);
                    self.said.push(text);
                }
                Some(News::Copy(text)) => self.clipboard = text,
                Some(News::SaveAs { from, name, reply }) => {
                    let _ = reply.send(Ok(self.keep_copy(&from, &name)));
                }
                Some(News::CopyLine { message, reply, .. }) => {
                    let _ = reply.send(self.copied(&message));
                }
                Some(News::Compose(compose)) => {
                    let Compose { set, reply } = *compose;
                    let at = (set.chat.account.clone(), set.chat.chat.clone());
                    let now = self.boxes.get(&at).map_or("", String::as_str);
                    let done = composed(now, &set).map(|text| {
                        self.boxes.insert(at.clone(), text);
                        self.last_box = at;
                    });
                    let _ = reply.send(done);
                }
                Some(News::GiveBack { account, text }) => {
                    let at = (account.clone(), text.chat.clone());
                    let now = self.boxes.entry(at.clone()).or_default();
                    let result = if now.is_empty() {
                        *now = text.text;
                        self.last_box = at;
                        Ok(())
                    } else {
                        Err(NoBox::Busy)
                    };
                    self.go_home(&account);
                    self.handle(Op::Returned {
                        ticket: text.ticket,
                        result,
                    });
                }
                Some(News::Toast { toast, .. }) => self.said.push(format!("{toast:?}")),
                _ => {}
            }
            if repaint {
                let _ = self.each(|story| {
                    let mut pages: HashMap<String, Vec<String>> = HashMap::new();
                    for (account, chat) in story.chats.values() {
                        if *account == story.home.id {
                            pages.entry(chat.clone()).or_default();
                        }
                    }
                    for (account, chat, id) in story.messages.values() {
                        if *account == story.home.id {
                            pages.entry(chat.clone()).or_default().push(id.clone());
                        }
                    }
                    story.handle(Op::Paint(pages.into_iter().collect()));
                    Ok(())
                });
            }
        }
    }

    /// The line Ctrl+C copies, with the names of the chats.
    fn copied(&self, message: &Message) -> types::Copied {
        let name = |id: &str| {
            let homes = std::iter::once(&self.home).chain(&self.others);
            let chats = homes.filter_map(|home| home.archive.chat(id).ok().flatten());
            chats
                .map(|chat| chat.name)
                .next()
                .unwrap_or_else(|| id.to_owned())
        };
        copy_of(message, &|id, _| name(id), &name)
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

    /// Waits until the workers did what the files' thread sent them so far.
    fn catch_up(&mut self) -> Result<(), String> {
        let done = Arc::new(AtomicBool::new(false));
        let over = Arc::clone(&done);
        self.shared
            .files()
            .run(move |_| over.store(true, Ordering::Release));
        self.until(PATIENCE, "Parlo did not come to it", |_| {
            Ok(done.load(Ordering::Acquire))
        })?;
        self.turn();
        Ok(())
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
        self.until(patience, "the plugin did not come to rest", |story| {
            // One that listens to a call, or is asked something that waits for a
            // later step, is as much at rest as it gets.
            let holds = story.shared.audio.is_open(&story.plugin) || story.outside.is_open();
            let (idle, quiet) = (idle.load(Ordering::Relaxed), since.elapsed());
            Ok((idle && quiet > QUIET) || (holds && quiet > 3 * QUIET))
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
    accounts: Vec<types::Account>,
    trapdoor: Trapdoor,
    requests: &Arc<AtomicUsize>,
    replies: &Arc<Mutex<VecDeque<Reply>>>,
    away: &Arc<Away>,
) -> Arc<Shared> {
    let shared = Shared::new(
        folder.join("plugins"),
        folder.join("logs"),
        Box::new(Plain(folder.to_owned())),
        Arc::new(trapdoor),
        Waker::default(),
    );
    shared.stay_inside(Arc::clone(away) as Arc<dyn Elsewhere>);
    shared.set_story_folder(calls::granted(folder));
    shared.set_accounts(accounts);
    shared.set_lock_set(false);
    // Requests of a story come without one.
    shared.keep_doors_shut(true);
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

fn account((number, line): (usize, &script::AccountLine)) -> types::Account {
    let state = line.state.as_deref();
    let digits = line.number.clone();
    let digits = digits.unwrap_or_else(|| format!("1555000{number:04}"));
    types::Account {
        account: line.id.clone(),
        id: Some(format!("{digits}@s.whatsapp.net")),
        name: line.name.clone().unwrap_or_else(|| line.id.clone()),
        default: number == 0,
        open: false,
        // Checked when the script was read.
        state: state
            .and_then(|name| sends::state(name).ok())
            .unwrap_or(types::AccountState::Connected),
        reason: None,
    }
}

/// A call as the contract names it.
fn function(name: &str) -> Option<Function> {
    let (interface, called) = name.split_once('.')?;
    let named = |function: &&Function| function.path() == (interface, called);
    Function::ALL.iter().find(named).copied()
}

fn verb(step: &Step) -> &'static str {
    match step {
        Step::Arrives(_) => "arrives",
        Step::Click(_) => "click",
        Step::Send { .. } => "send",
        Step::Edit { .. } => "edit",
        Step::Clear { .. } => "clear",
        Step::Changes { .. } => "changes",
        Step::Revokes { .. } => "revokes",
        Step::Deletes { .. } => "deletes",
        Step::Passes(_) => "passes",
        Step::Card(_) => "card",
        Step::Press { .. } => "press",
        Step::Sent(_) => "sent",
        Step::Box(_) => "box",
        Step::Types { .. } => "types",
        Step::Locks(_) => "locks",
        Step::Hides { .. } => "hides",
        Step::Mentions { .. } => "mentions",
        Step::Copied(_) => "copied",
        Step::Fetched(_) => "fetched",
        Step::Ran(_) => "ran",
        Step::Toasts(_) => "toasts",
        Step::Spot { .. } => "spot",
        Step::Set { .. } => "set",
        Step::Restart(_) => "restart",
        Step::Band { .. } => "band",
        Step::Menu { .. } => "menu",
        Step::Record { .. } => "record",
        Step::Requests(_) => "requests",
        Step::Account(_) => "account",
        Step::Forward(_) => "forward",
        Step::Rows(_) => "rows",
        Step::Dialog(_) => "dialog",
        Step::Outgoing(_) => "outgoing",
        Step::Tickets(_) => "tickets",
        Step::Paces(_) => "paces",
        Step::Pace(_) => "pace",
        Step::Call(_) => "call",
        Step::Sound(_) => "sound",
        Step::Strip(_) => "strip",
        Step::File(_) => "file",
        Step::Saves(_) => "saves",
        Step::Asks(_) => "asks",
        Step::Answered(_) => "answered",
        Step::HangsUp(_) => "hangs-up",
        Step::Runs(_) => "runs",
        Step::Unread(_) => "unread",
        Step::Plugin(_) => "plugin",
        Step::Setting { .. } => "setting",
    }
}

#[cfg(test)]
mod tests;
