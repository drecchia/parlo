//! The thread that waits for the disk: which plugins there are, and what they
//! keep for the whole app. It starts with the first job.

mod adoption;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use semver::Version;
use serde_json::Value;
use tokio::sync::oneshot;

use super::super::authorize::{Grant, Scope};
use super::super::consent::{Consent, Entry, Hook, Line, Sharing, Unanswered};
use super::super::data::blobs::{self, Folder, Staged};
use super::super::data::schedules::{self, Schedules};
use super::super::data::shared::{self, Author, Reader};
use super::super::data::store::{Listed, Refused};
use super::super::data::trees::{self, TreeKey};
use super::super::data::{self, Writer, settings, store};
use super::super::engine::{Component, Why as Ended};
use super::super::install::bundled::{Bundle, Offer, Unusable};
use super::super::install::guard::Mark;
use super::super::install::registry::{Kept, Origin, Trouble};
use super::super::install::{
    Accepted, Asks, Candidate, Inherits, Loaded, Look, Refusal, Removal, SafeMode, Status, Store,
    Why,
};
use super::super::legacy::app::{Access, LEFT_THE_NETWORK};
use super::super::manifest::Setting;
use super::super::manifest::shared::Kind;
use super::super::runtime::{HostApi, Limits, Runtime};
use super::super::source::Place;
use super::super::text::{Labels, Titles};
use super::super::types::{
    Error, Keep, Label, Op, Query, ReadyReason, RecordRef, SharedPage, Star, UiKey, code, draft,
};
use super::super::ui::Anchor;
use super::super::ui::tree::{self, Drawing};
use super::api::Api;
use super::blobs::Blobs;
use super::exits::is_list;
use super::gate;
use super::market::{Group, Market};
use super::times::REST;
use super::updates::{Followed, Sweep, Updates};
use super::{Away, Live, News, Shared, lock, read, unavailable, write};

/// A start that lasted this long was not cut short by a plugin.
const SETTLED: Duration = Duration::from_secs(60);

/// Opens the databases plugins' data lives in, so that a test can keep them
/// out of the user's keyring.
pub trait OpenDatabases: Send + Sync + 'static {
    /// The app's. Without `create`, nothing when there is no such file.
    fn app(&self, create: bool) -> anyhow::Result<Option<Connection>>;
    /// The archive of an account, to read only.
    fn account(&self, account: &str) -> anyhow::Result<Connection>;
}
pub type Databases = Box<dyn OpenDatabases>;

/// Makes a plugin's code ready to run.
pub trait Compiler: Send + Sync + 'static {
    fn compile(
        &self,
        plugin: &str,
        wasm: &[u8],
        mark: Mark,
        api: Arc<dyn HostApi>,
    ) -> Result<Arc<dyn Component>, Ended>;

    /// Deletes what it kept of a removed plugin.
    fn forget(&self, plugin: &str);
}
pub type Compile = Arc<dyn Compiler>;

/// Wasmtime, opened for the first plugin.
pub struct Wasm {
    folder: PathBuf,
    runtime: Mutex<Option<Arc<Runtime>>>,
}

impl Wasm {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            runtime: Mutex::default(),
        }
    }

    fn runtime(&self) -> Result<Arc<Runtime>, Ended> {
        let mut runtime = lock(&self.runtime);
        if let Some(runtime) = &*runtime {
            return Ok(Arc::clone(runtime));
        }
        let opened = Runtime::open(self.folder.clone(), Limits::default())?;
        Ok(Arc::clone(runtime.insert(opened)))
    }
}

impl Compiler for Wasm {
    fn compile(
        &self,
        plugin: &str,
        wasm: &[u8],
        mark: Mark,
        api: Arc<dyn HostApi>,
    ) -> Result<Arc<dyn Component>, Ended> {
        self.runtime()?.compile(plugin, wasm, mark, api)
    }

    fn forget(&self, plugin: &str) {
        let forgotten = self.runtime().map(|runtime| runtime.forget(plugin));
        if !matches!(forgotten, Ok(Ok(()))) {
            log::warn!("could not delete what was compiled of a removed plugin");
        }
    }
}

type Job = Box<dyn FnOnce(&mut Files) + Send>;

/// Gives the thread its jobs, in order. The thread ends with it.
pub struct Handle(Mutex<Stage>);

enum Stage {
    Waiting(Option<Box<Files>>),
    Running(Sender<Job>),
}

impl Handle {
    pub fn new(files: Files) -> Self {
        Self(Mutex::new(Stage::Waiting(Some(Box::new(files)))))
    }

    /// Hands over what comes with this Parlo, before the first job.
    pub fn carry(&self, bundle: Bundle) {
        if let Stage::Waiting(Some(files)) = &mut *lock(&self.0) {
            files.bundle = bundle;
        }
    }

    pub fn run(&self, job: impl FnOnce(&mut Files) + Send + 'static) {
        let mut stage = lock(&self.0);
        if let Stage::Waiting(files) = &mut *stage
            && let Some(files) = files.take()
        {
            let (jobs, waiting) = channel();
            let started = std::thread::Builder::new()
                .name("parlo-plugin-files".into())
                .spawn(move || files.work(&waiting));
            match started {
                Ok(_) => *stage = Stage::Running(jobs),
                Err(error) => log::error!("no thread for the plugins' files: {error}"),
            }
        }
        if let Stage::Running(jobs) = &*stage {
            // Fails only after a panic there, which was logged.
            let _ = jobs.send(Box::new(job));
        }
    }

    /// The same, with an answer.
    pub fn ask<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Files) -> T + Send + 'static,
    ) -> impl Future<Output = Result<T, Error>> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        self.run(move |files| {
            let _ = reply.send(job(files));
        });
        async move {
            answer
                .await
                .map_err(|_| unavailable("the plugins' files are closed"))
        }
    }
}

/// What the Plugins page shows.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub rows: Vec<Row>,
    /// Removed plugins whose data is still here.
    pub kept: Vec<Kept>,
    /// What comes with Parlo and is not installed.
    pub offers: Vec<Offer>,
    /// What comes with Parlo and cannot be used.
    pub unusable: Vec<Unusable>,
    /// Folders in the development folder that are not installed.
    pub development: Vec<PathBuf>,
    pub development_folder: PathBuf,
    /// Something is being fetched from GitHub.
    pub looking: bool,
    /// The user's look for newer versions, once there was one.
    pub sweep: Option<Sweep>,
    /// What there is to install, once the user looked.
    pub market: Arc<Vec<Group>>,
    pub safe_mode: Option<SafeMode>,
    pub trouble: Option<Trouble>,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub look: Look,
    pub version: Version,
    pub origin: Origin,
    /// It came from the list of a repository.
    pub listed: bool,
    /// The version that comes with Parlo, when the user has to agree to it.
    pub waiting: Option<(Version, Asks)>,
    /// How it is kept up to date, when it came from GitHub.
    pub followed: Option<Followed>,
    /// None while it is on.
    pub off: Option<Why>,
    pub scope: Scope,
    /// None for one that never sees them.
    pub locked_chats: Option<bool>,
    /// What the user agreed it may do.
    pub may: Vec<Line>,
    /// What the user agreed it checks before it is sent, as source strings:
    /// none for a plugin that checks nothing.
    pub checks: Vec<&'static str>,
    pub sharing: Sharing,
}

impl Row {
    /// Whether it is turned on and runs, now or once Parlo starts well again,
    /// with nothing more to ask.
    pub fn is_on(&self) -> bool {
        matches!(self.off, None | Some(Why::Crashed | Why::SafeMode))
    }
}

/// A plugin the user has to agree to.
#[derive(Clone, Debug)]
pub struct Question {
    /// Which question it is: an answer counts only for the one it is to.
    pub number: u64,
    pub id: String,
    pub titles: Titles,
    pub version: Version,
    pub origin: Origin,
    pub lines: Vec<Line>,
    pub sharing: Sharing,
    /// It came from the list of a repository.
    pub listed: bool,
    /// Its author signed it.
    pub signed: bool,
    /// The labels of the settings the lines name.
    pub settings: Labels,
    pub asks: Asks,
    /// The version it replaces.
    pub from: Option<Version>,
    /// What the user chose last time.
    pub scope: Scope,
    /// None for one that never sees them.
    pub locked_chats: Option<bool>,
    /// Set when another package takes this plugin's place.
    pub inherits: Option<Inherits>,
    /// The removed plugin whose data it takes over.
    pub kept: Option<Kept>,
    /// What comes along from the feature it takes the place of.
    pub brings: Vec<Label>,
    /// Messages of that feature wait, and go unless the user says otherwise.
    pub has_waiting: bool,
}

pub struct Files {
    pub(in crate::plugins) shared: Weak<Shared>,
    /// When the files given to programs were looked through.
    pub(super) looked: i64,
    folder: PathBuf,
    databases: Arc<dyn OpenDatabases>,
    compile: Compile,
    bundle: Bundle,
    /// Opened with the first job, since it reads the disk.
    pub(super) store: Option<Store>,
    pub(super) updates: Updates,
    pub(super) market: Market,
    /// What the installed plugins say of themselves, by id and package.
    looks: BTreeMap<String, (String, Look)>,
    app: Option<Connection>,
    /// Those of the app, which no account has.
    schedules: Schedules,
    /// When to look at them again.
    alarm: Option<Instant>,
    readers: HashMap<String, Connection>,
    off: BTreeMap<String, Why>,
    /// The one question on screen: no other takes its place until the user
    /// answered it.
    pending: Option<(Box<Question>, Candidate)>,
    /// What to ask after that, one of each plugin.
    to_ask: VecDeque<Candidate>,
    /// Versions of plugins that listen to a call, for when it is over.
    after_call: Vec<(Candidate, Option<Accepted>)>,
    asked: u64,
    removals: Vec<Removal>,
    /// The folders of plugins in development, as they were loaded and as they
    /// were last seen.
    watched: BTreeMap<PathBuf, (Stamp, Stamp)>,
    /// Plugins that could not take over what there was before them.
    unadopted: BTreeSet<String>,
}

/// What a folder's files look like from outside: how many, how large, how new.
type Stamp = (usize, u64, Option<std::time::SystemTime>);

/// How often the development folder is looked at, while a plugin in it is
/// installed.
const LOOK: Duration = Duration::from_secs(1);

fn stamp(folder: &std::path::Path) -> Stamp {
    let mut stamp = Stamp::default();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
            } else {
                stamp.0 += 1;
                stamp.1 += meta.len();
                stamp.2 = stamp.2.max(meta.modified().ok());
            }
        }
    }
    stamp
}

/// The last `lines` lines of a log, from no more than its last 64 KiB.
pub(crate) fn end_of(path: &std::path::Path, lines: usize) -> String {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const MOST: u64 = 64 * 1024;
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        let start = file.metadata()?.len().saturating_sub(MOST);
        file.seek(SeekFrom::Start(start))?;
        let mut end = Vec::new();
        file.take(MOST).read_to_end(&mut end)?;
        Ok(end)
    };
    let Ok(end) = read() else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&end);
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Stands in for the plugins of a list that cannot be read: one of them may
/// have checked what is sent, so whatever is sent waits for the user.
fn nobody_knows() -> Live {
    let sends = ["text", "edit", "media"].map(str::to_owned);
    let consent = Consent {
        plugin: "parlo.unknown".to_owned(),
        name: String::new(),
        capabilities: BTreeSet::new(),
        events: BTreeSet::new(),
        anchors: BTreeSet::new(),
        hooks: BTreeSet::from([Hook {
            entry: Entry {
                name: draft::GUARD.to_owned(),
                settings: Vec::new(),
                kinds: None,
                from_me: None,
                chat_kinds: None,
                mention: false,
            },
            sends: BTreeSet::from(sends),
            unanswered: Unanswered::Waits,
            answer: None,
        }]),
        paths: BTreeSet::new(),
        env: BTreeSet::new(),
        folders: BTreeSet::new(),
        places: BTreeSet::new(),
        public: BTreeSet::new(),
        listeners: BTreeMap::new(),
        origins: BTreeSet::new(),
        typed: BTreeSet::new(),
        provides: BTreeSet::new(),
        consumes: BTreeSet::new(),
        lan: false,
        commands: BTreeSet::new(),
    };
    Live {
        id: consent.plugin.clone(),
        name: String::new(),
        manifest: consent.hooks_alone(),
        translations: BTreeMap::new(),
        blobs: Blobs::default(),
        grant: std::sync::RwLock::new(Arc::new(Grant {
            consent,
            scope: Scope::EveryAccount,
            locked_chats: true,
        })),
        ended: 0,
    }
}

impl Files {
    pub fn new(
        shared: Weak<Shared>,
        folder: PathBuf,
        databases: Databases,
        compile: Compile,
    ) -> Self {
        Self {
            shared,
            looked: 0,
            folder,
            databases: databases.into(),
            compile,
            bundle: Bundle::default(),
            store: None,
            updates: Updates::default(),
            market: Market::default(),
            looks: BTreeMap::new(),
            app: None,
            schedules: Schedules::default(),
            alarm: None,
            readers: HashMap::new(),
            off: BTreeMap::new(),
            pending: None,
            to_ask: VecDeque::new(),
            after_call: Vec::new(),
            asked: 0,
            removals: Vec::new(),
            watched: BTreeMap::new(),
            unadopted: BTreeSet::new(),
        }
    }

    fn work(mut self: Box<Self>, jobs: &Receiver<Job>) {
        self.open();
        let mut settles = Some(Instant::now() + SETTLED);
        let mut looks = Instant::now() + LOOK;
        loop {
            let look = (!self.watched.is_empty()).then_some(looks);
            let updates = self.updates.deadline();
            let alarm = self.alarm;
            let next = settles.into_iter().chain(look).chain(updates).chain(alarm);
            let next = next.min();
            let job = match next {
                Some(at) => jobs.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match job {
                Ok(job) => job(&mut self),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            if settles.is_some_and(|at| at <= now) {
                settles = None;
                if let Some(store) = &self.store {
                    store.guard().settled();
                }
            }
            if looks <= now {
                looks = now + LOOK;
                self.look();
            }
            self.tick_updates(now);
            self.look_at_handed();
            if self.alarm.is_some_and(|at| at <= now) {
                self.give_schedules();
            }
        }
    }

    /// Loads a plugin in development again once its folder changed, and has
    /// stood still since the last look: a build writes it in parts.
    fn look(&mut self) {
        let mut changed = Vec::new();
        for (folder, (loaded, seen)) in &mut self.watched {
            let now = stamp(folder);
            if now == *seen && now != *loaded && folder.join("plugin.wasm").is_file() {
                *loaded = now;
                changed.push(folder.clone());
            }
            *seen = now;
        }
        for folder in changed {
            self.propose(&folder);
        }
    }

    /// Tells the window the end of a plugin's log.
    pub fn show_log(&self, id: &str) {
        const LINES: usize = 200;
        if let Some(shared) = self.shared.upgrade() {
            let text = end_of(&shared.logs.join(format!("{id}.log")), LINES);
            shared.tell(News::Log {
                plugin: id.to_owned(),
                text,
            });
        }
    }

    /// Reads which plugins there are and starts those that are on.
    fn open(&mut self) {
        self.forget_gone();
        #[cfg(test)]
        self.reaches("list");
        // For whom a plugin keeps from reaching Settings.
        let safe_mode = std::env::var_os("PARLO_SAFE_MODE").is_some();
        let (store, start) = Store::open(
            self.folder.clone(),
            Arc::clone(&self.databases),
            safe_mode,
            &self.bundle,
        );
        self.store = Some(store);
        self.open_shelves();
        if let Some(trouble) = &start.trouble {
            log::warn!("{trouble}");
            let (source, why) = trouble.words();
            self.tell(News::Notice {
                source,
                args: vec![("why", why)],
                bad: true,
            });
        }
        if start.safe_mode == Some(SafeMode::Unwritable) {
            self.tell(News::Notice {
                source: "Every plugin is off in this run, because Parlo cannot save its list of plugins. The Plugins page says more.",
                args: Vec::new(),
                bad: true,
            });
        }
        // Also when every plugin is off: one is on with a click, and what is
        // saved has to be known then.
        self.read_app_settings();
        self.sweep_exits();
        self.read_mentions();
        self.tell_listed();
        for (id, status) in start.plugins {
            #[cfg(test)]
            self.reaches(&id);
            if self.stays_out(&id, &status) {
                continue;
            }
            self.apply(id, status);
        }
        if !start.removals.is_empty() {
            self.removals = start.removals;
            if let Some(shared) = self.shared.upgrade() {
                shared
                    .removing
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                shared.waker.wake();
            }
        }
        self.list_again();
        #[cfg(test)]
        self.reaches("end");
        if let Some(shared) = self.shared.upgrade() {
            shared
                .opened
                .store(true, std::sync::atomic::Ordering::Release);
            // What waited for the whole list goes on. An account that is
            // attached after this finds it read.
            for link in read(&shared.links).values() {
                link.send(gate::Op::Started);
            }
            shared.waker.wake();
        }
    }

    /// Whether the window alone runs this one: a command runs beside its own
    /// plugin only those with a hook, or its sends would pass them.
    fn stays_out(&self, id: &str, status: &Status) -> bool {
        let shared = self.shared.upgrade();
        let Some(command) = shared.as_ref().and_then(|shared| shared.command.get()) else {
            return false;
        };
        let Status::On(loaded) = status else {
            return false;
        };
        command != id && loaded.package.manifest.hooks.is_empty()
    }

    #[cfg(test)]
    fn reaches(&self, place: &str) {
        if let Some(shared) = self.shared.upgrade() {
            shared.reaches(place);
        }
    }

    pub(in crate::plugins) fn store(&mut self) -> Option<&mut Store> {
        self.store.as_mut()
    }

    /// Where the lists and the packages are.
    pub(super) fn plugins_folder(&self) -> &std::path::Path {
        &self.folder
    }

    /// Stops the marks: from here on an end is on purpose.
    pub fn close(&mut self) {
        if let Some(store) = &self.store {
            store.guard().close();
        }
        self.readers.clear();
        self.app = None;
    }

    /// Tells the host of what is in the list and does not run.
    /// Those that hear of changes, see [`Shared::set_hearing`].
    fn hearing(&self, store: &Store) -> Option<Vec<Live>> {
        if store.trouble().is_some() {
            return None;
        }
        let on = store.entries().filter(|entry| {
            let off = self.off.get(&entry.id);
            entry.enabled
                && entry.removing.is_none()
                && !matches!(off, Some(Why::BuiltIn | Why::Disabled | Why::Removing))
        });
        let as_agreed = on.map(|entry| Live {
            id: entry.id.clone(),
            name: entry.grant.consent.name.clone(),
            manifest: entry.grant.consent.hooks_alone(),
            translations: BTreeMap::new(),
            blobs: Blobs::default(),
            grant: std::sync::RwLock::new(Arc::new(entry.grant.clone())),
            ended: 0,
        });
        let hearing = as_agreed.filter(|plugin| !plugin.manifest.events.is_empty());
        Some(hearing.collect())
    }

    fn tell_listed(&self) {
        if let (Some(store), Some(shared)) = (&self.store, self.shared.upgrade()) {
            let mut names = BTreeMap::new();
            let mut away = BTreeMap::new();
            let mut cannot_run = BTreeSet::new();
            // There is a list only where there was a plugin.
            if store.trouble().is_some() {
                let live = nobody_knows();
                away.insert(live.id.clone(), (Arc::new(live), Away::Lost));
            }
            for entry in store.entries().filter(|entry| entry.removing.is_none()) {
                let consent = &entry.grant.consent;
                names.insert(entry.id.clone(), consent.name.clone());
                let why = match self.off.get(&entry.id) {
                    None | Some(Why::BuiltIn | Why::Disabled | Why::Removing) => continue,
                    // It checks nothing, and what it was sending waits: only the
                    // user's word ends that.
                    Some(Why::OwnSwitch) => {
                        cannot_run.insert(entry.id.clone());
                        continue;
                    }
                    Some(Why::SafeMode) => Away::SafeMode,
                    Some(_) => Away::Off,
                };
                if entry.enabled {
                    cannot_run.insert(entry.id.clone());
                }
                if consent.hooks.is_empty() || !entry.enabled {
                    continue;
                }
                if entry.ready.is_some() {
                    shared.set_unready(&entry.id, true);
                }
                let live = Live {
                    id: entry.id.clone(),
                    name: consent.name.clone(),
                    manifest: consent.hooks_alone(),
                    translations: BTreeMap::new(),
                    blobs: Blobs::default(),
                    grant: std::sync::RwLock::new(Arc::new(entry.grant.clone())),
                    ended: 0,
                };
                away.insert(entry.id.clone(), (Arc::new(live), why));
            }
            let cannot_run = store.trouble().is_none().then_some(cannot_run);
            shared.set_ended(store.ended());
            shared.set_listed(store.order(), names, away, cannot_run);
            shared.set_hearing(self.hearing(store));
        }
    }

    /// The user moved a plugin past another among those that change what is
    /// sent.
    pub fn swap_turns(&mut self, one: &str, other: &str) {
        let Some(store) = self.store() else { return };
        if let Err(why) = store.swap_turns(one, other) {
            self.failed(&why);
        }
        self.list_again();
    }

    pub fn list_again(&mut self) {
        self.tell_listed();
        let Some(store) = &self.store else {
            return;
        };
        // Read once for each version, since that opens its package.
        let known = &mut self.looks;
        known.retain(|id, _| store.entries().any(|entry| entry.id == *id));
        for entry in store.entries() {
            if known
                .get(&entry.id)
                .is_none_or(|(sha256, _)| *sha256 != entry.sha256)
            {
                let look = (entry.sha256.clone(), store.look(entry));
                known.insert(entry.id.clone(), look);
            }
        }
        let mut looks = known.clone();
        let mut installed = HashSet::new();
        let rows = store
            .entries()
            .filter(|entry| entry.removing.is_none())
            .map(|entry| {
                if let Origin::Development(name) = &entry.origin {
                    installed.insert(name.clone());
                }
                let followed = self.followed(store, entry);
                // The newer of the two is the one to tell of.
                let waiting = store.waiting(&entry.id).filter(|(version, _)| {
                    let newer = followed.as_ref().and_then(Followed::version);
                    newer.is_none_or(|newer| newer.cmp_precedence(version).is_lt())
                });
                Row {
                    id: entry.id.clone(),
                    look: looks.remove(&entry.id).unwrap_or_default().1,
                    version: entry.version.clone(),
                    origin: entry.origin.clone(),
                    listed: entry.is_listed(),
                    waiting,
                    followed,
                    off: self.off.get(&entry.id).cloned(),
                    scope: entry.grant.scope.clone(),
                    locked_chats: entry.grant.may_see_locked(),
                    may: entry.grant.consent.lines(),
                    checks: entry.grant.consent.checks(),
                    sharing: entry.grant.consent.sharing(),
                }
            })
            .collect();
        let mut development = store.in_development();
        development.retain(|folder| {
            folder
                .file_name()
                .is_some_and(|name| !installed.contains(&*name.to_string_lossy()))
        });
        let start = Listing {
            rows,
            kept: store.kept().cloned().collect(),
            offers: store.offers(),
            unusable: store.unusable().to_vec(),
            development,
            development_folder: store.development_folder(),
            looking: self.updates.is_looking(),
            sweep: self.updates.asked_sweep(),
            market: self.groups(store),
            safe_mode: store.safe_mode(),
            trouble: store.trouble().cloned(),
        };
        self.tell(News::Listed(Box::new(start)));
        let shared = self.shared.upgrade();
        let is_command = shared.is_some_and(|shared| shared.command.get().is_some());
        // There is nobody to tell of an update when this is a command.
        let followed = !is_command && self.follows_any(store);
        self.updates.schedule(followed);
        let folder = store.development_folder();
        let mut watched = BTreeMap::new();
        for name in installed {
            let folder = folder.join(name);
            let seen = self.watched.remove(&folder).unwrap_or_else(|| {
                let now = stamp(&folder);
                (now, now)
            });
            watched.insert(folder, seen);
        }
        self.watched = watched;
    }

    pub(super) fn tell(&self, news: News) {
        if let Some(shared) = self.shared.upgrade() {
            shared.tell(news);
        }
    }

    pub(super) fn failed(&self, why: &dyn std::fmt::Display) {
        self.tell(News::Failed(why.to_string()));
    }

    /// Reads a package the user picked, and shows them what it asks for. One
    /// that asks nothing new is installed at once.
    pub fn propose(&mut self, path: &std::path::Path) {
        let Some(store) = self.store() else { return };
        match store.read(path) {
            Ok(candidate) => self.consider(candidate),
            Err(why) => self.failed(&why),
        }
    }

    /// Asks again for an installed plugin that may do more than was agreed.
    pub fn propose_installed(&mut self, id: &str) {
        let Some(store) = self.store() else { return };
        match store.stored(id) {
            Ok(candidate) => self.consider(candidate),
            Err(why) => self.failed(&why),
        }
    }

    /// Shows the user what a plugin that comes with Parlo asks for.
    pub fn propose_bundled(&mut self, id: &str) {
        if let Some(candidate) = self.store().and_then(|store| store.bundled(id)) {
            self.consider(candidate);
        }
    }

    /// Installs a candidate that asks nothing, and shows any other to the user
    /// once they answered what is on screen: a click meant for one question
    /// never answers another.
    pub(super) fn consider(&mut self, candidate: Candidate) {
        let id = &candidate.package.manifest.id;
        let mut brings = self.legacy_brings(&candidate.package.manifest, &candidate.origin);
        let (waiting, has_waiting) = self.legacy_waiting(id, &candidate.origin);
        brings.extend(waiting);
        let Some(store) = &self.store else { return };
        let change = match store.change_of(&candidate) {
            Ok(change) => change,
            Err(why) => return self.failed(&why),
        };
        let manifest = &candidate.package.manifest;
        let known = store.entries().find(|entry| entry.id == manifest.id);
        let Some(asks) = change.asks else {
            return self.install_or_say(candidate, None);
        };
        if let Some((question, asked)) = &self.pending {
            // Whoever clicked sees what comes first, whatever hid it.
            self.tell(News::Asks(question.clone()));
            // The same again is a second click, not a second question.
            if !asked.is_same(&candidate) {
                let is_same = |waits: &Candidate| waits.package.manifest.id == manifest.id;
                match self.to_ask.iter().position(is_same) {
                    Some(at) => self.to_ask[at] = candidate,
                    None => self.to_ask.push_back(candidate),
                }
            }
            return;
        }
        // Only what the user did not agree to before.
        let agreed = store.agreed_before(&candidate);
        let agreed = agreed.as_ref().filter(|_| asks == Asks::Wider);
        let mut lines = candidate.consent.lines_beyond(agreed);
        if lines.is_empty() {
            lines = candidate.consent.lines();
        }
        // From the same place it is the same plugin again. Nothing tells that
        // of a file.
        let kept = store.kept().find(|kept| {
            kept.id == manifest.id
                && (kept.origin != candidate.origin || kept.origin == Origin::Local)
        });
        let number = self.asked + 1;
        let question = Box::new(Question {
            number,
            id: manifest.id.clone(),
            titles: Titles::of(&candidate.package),
            version: manifest.version.clone(),
            origin: candidate.origin.clone(),
            lines,
            sharing: candidate.consent.sharing(),
            listed: candidate.listed,
            signed: candidate.key.is_some(),
            settings: Labels::of(&candidate.package),
            asks,
            from: change.from,
            scope: known.map_or(Scope::EveryAccount, |entry| entry.grant.scope.clone()),
            // The feature worked in those too.
            locked_chats: (!candidate.consent.has_door())
                .then(|| known.map_or(!brings.is_empty(), |entry| entry.grant.locked_chats)),
            inherits: change.inherits,
            kept: kept.cloned(),
            brings,
            has_waiting,
        });
        self.asked = number;
        self.tell(News::Asks(question.clone()));
        self.pending = Some((question, candidate));
    }

    /// The user's answer to the [`Question`] of this number; nothing when that
    /// is not the one that waits for it.
    pub fn answer_to(&mut self, number: u64, accepted: Option<Accepted>) {
        let is_it = |(question, _): &mut (Box<Question>, _)| question.number == number;
        let Some((_, candidate)) = self.pending.take_if(is_it) else {
            return;
        };
        // It may have been shown again meanwhile.
        self.tell(News::Answered(number));
        if let Some(accepted) = accepted {
            self.install_or_say(candidate, Some(accepted));
        }
        while self.pending.is_none()
            && let Some(next) = self.to_ask.pop_front()
        {
            self.consider(next);
        }
    }

    /// For a story: what is installed next takes the place of this version.
    pub(in crate::plugins) fn assume(&mut self, version: Version) {
        if let Some(store) = self.store() {
            store.assume(version);
        }
    }

    /// Why a plugin is off; none while it is on.
    pub(in crate::plugins) fn why_off(&self, id: &str) -> Option<&Why> {
        self.off.get(id)
    }

    /// The answer to whatever is asked, for who saw no page.
    pub fn answer(&mut self, accepted: Option<Accepted>) {
        if let Some((question, _)) = &self.pending {
            self.answer_to(question.number, accepted);
        }
    }

    fn install_or_say(&mut self, candidate: Candidate, accepted: Option<Accepted>) {
        if let Err(why) = self.install(candidate, accepted) {
            self.refused(&why);
        }
        self.list_again();
    }

    /// Installs what the user agreed to, or what asks nothing. The caller lists
    /// again.
    pub(super) fn install(
        &mut self,
        candidate: Candidate,
        accepted: Option<Accepted>,
    ) -> Result<(), Refusal> {
        let id = candidate.package.manifest.id.clone();
        if self.listens(&id) {
            self.tell(News::Notice {
                source: "{plugin} listens to a call now, and is updated once that is over.",
                args: vec![("plugin", candidate.package.manifest.name.clone())],
                bad: false,
            });
            self.after_call
                .retain(|(waits, _)| waits.package.manifest.id != id);
            self.after_call.push((candidate, accepted));
            return Ok(());
        }
        let fetched = candidate.listed || matches!(candidate.origin, Origin::GitHub(_));
        let Some(store) = self.store() else {
            return Ok(());
        };
        let from = store.entries().find(|entry| entry.id == id);
        let from = from.map(|entry| entry.version.clone());
        let status = store.commit(candidate, accepted)?;
        self.opened();
        self.updates.forget(&id);
        if let Some(from) = from.filter(|_| fetched) {
            self.updates.updated(&id, from);
        }
        self.apply(id, status);
        Ok(())
    }

    /// What waits to be installed from a repository is not wanted any more.
    pub(super) fn drop_what_waits_from(&mut self, place: &Place) {
        let is_from =
            |waits: &Candidate| matches!(&waits.origin, Origin::GitHub(of) if of == place);
        self.after_call.retain(|(waits, _)| !is_from(waits));
        self.to_ask.retain(|waits| !is_from(waits));
        let asked = self.pending.as_ref().filter(|(_, waits)| is_from(waits));
        if let Some(number) = asked.map(|(question, _)| question.number) {
            self.answer_to(number, None);
        }
    }

    fn listens(&self, id: &str) -> bool {
        self.shared
            .upgrade()
            .is_some_and(|shared| shared.audio.is_open(id))
    }

    /// A plugin let go of the sound of a call.
    pub(in crate::plugins) fn call_let_go(&mut self) {
        for (candidate, accepted) in std::mem::take(&mut self.after_call) {
            if self.listens(&candidate.package.manifest.id) {
                self.after_call.push((candidate, accepted));
            } else {
                self.install_or_say(candidate, accepted);
            }
        }
    }

    /// The user turns a plugin on or off.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        let Some(store) = self.store() else { return };
        match store.set_enabled(id, enabled) {
            Ok(status) => {
                if enabled {
                    self.opened();
                }
                self.apply(id.to_owned(), status);
            }
            Err(why) => self.refused(&why),
        }
        self.list_again();
    }

    /// Has a plugin that is on begin again, which is no word of the user's.
    pub(super) fn start_again(&mut self, id: &str) {
        let Some(store) = self.store() else { return };
        match store.start_again(id) {
            Ok(status) => self.apply(id.to_owned(), status),
            Err(why) => self.failed(&why),
        }
        self.list_again();
    }

    /// The store changed what is saved of a plugin that is turned on.
    pub(in crate::plugins) fn opened(&mut self) {
        self.read_app_settings();
        let left = self.store().map(Store::take_left).unwrap_or_default();
        for address in left {
            self.tell(News::Notice {
                source: LEFT_THE_NETWORK,
                args: vec![("address", address.to_string())],
                bad: false,
            });
        }
    }

    pub(in crate::plugins) fn refused(&self, why: &Refusal) {
        match why {
            Refusal::Settings => self.tell(News::Notice {
                source: "The plugins' settings could not be read, so nothing was changed. Try again later.",
                args: Vec::new(),
                bad: true,
            }),
            _ => self.failed(why),
        }
    }

    pub fn set_access(&mut self, id: &str, access: Accepted) {
        let Some(store) = self.store() else { return };
        match store.set_access(id, access.clone()) {
            Ok(()) => {
                if let Some(shared) = self.shared.upgrade()
                    && let Some(live) = shared.live(id)
                {
                    let mut grant = (*live.grant()).clone();
                    grant.scope = access.scope;
                    grant.locked_chats = access.locked_chats;
                    *write(&live.grant) = Arc::new(grant);
                    shared.hush();
                }
                self.offer_again(id);
            }
            Err(why) => self.failed(&why),
        }
        self.list_again();
    }

    pub fn ready_owed(&mut self, id: &str, reason: Option<ReadyReason>) {
        if let Some(store) = self.store()
            && let Err(why) = store.set_ready_owed(id, reason)
        {
            log::warn!("cannot note what a plugin was told: {why}");
        }
    }

    /// Has the plugin say at the next launch what it did not get to say, unless
    /// a `ready` it is owed already will.
    pub(super) fn owe_restarted(&mut self, id: &str) {
        let owed = self.store.as_ref().is_some_and(|store| {
            let mut entries = store.entries();
            entries.any(|entry| entry.id == id && entry.ready.is_some())
        });
        if !owed {
            self.ready_owed(id, Some(ReadyReason::Restarted));
        }
    }

    pub fn start_over(&mut self) {
        if let Some(store) = self.store()
            && let Err(why) = store.start_over()
        {
            self.failed(&why);
        }
        self.list_again();
    }

    /// Runs a plugin, or stops it.
    pub(super) fn apply(&mut self, id: String, status: Status) {
        match status {
            Status::On(loaded) => {
                self.off.remove(&id);
                self.start(*loaded);
            }
            Status::Off(why) => {
                self.off.insert(id.clone(), why);
                if let Some(shared) = self.shared.upgrade()
                    && !read(&shared.live).contains_key(&id)
                {
                    // The accounts are let go once none is on that cannot run.
                    self.say_gone(&shared, &id, false);
                }
                // Before it stops, or a text sent meanwhile would find neither.
                self.tell_listed();
                self.stop(&id);
            }
        }
    }

    /// Tells the accounts that a plugin is off. Unless it was on, that is for
    /// what it has waiting there: what it sends by itself ends only with the
    /// user's word.
    fn say_gone(&self, shared: &Shared, id: &str, was_on: bool) {
        let why = self.off.get(id);
        let ends = why.is_none_or(|why| matches!(why, Why::Disabled | Why::Removing));
        if let Some(store) = &self.store {
            shared.set_ended(store.ended());
        }
        if was_on || ends {
            for link in read(&shared.links).values() {
                link.send(gate::Op::Gone {
                    plugin: id.to_owned(),
                    ends,
                });
            }
        }
    }

    fn stop(&mut self, id: &str) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let was_on = write(&shared.live).remove(id).is_some();
        // First: nothing said from here on is for it.
        shared.audio.silence(id);
        // Before its hooks give up: what it was checking waits.
        self.say_gone(&shared, id, was_on);
        if was_on {
            drop(shared.engine.disable(id));
            self.settle_doors();
            shared.tell(News::Disabled {
                plugin: id.to_owned(),
            });
        }
    }

    fn start(&mut self, loaded: Loaded) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Loaded {
            package,
            grant,
            ready,
            mark,
        } = loaded;
        // They may be readable now, or be taken over this time.
        if read(&shared.gaps).is_all() {
            self.read_app_settings();
        }
        shared.set_unsure(&package.manifest.id, false);
        let ready = self.adopt_legacy(
            &package.manifest.id,
            &package.manifest.settings,
            Access::of(&grant),
            ready,
        );
        let store = self.store.as_ref();
        let ended = store.map_or(0, |store| store.ended().of(&package.manifest.id));
        let live = Arc::new(Live {
            id: package.manifest.id.clone(),
            name: package.manifest.name.clone(),
            manifest: package.manifest,
            translations: package.translations,
            blobs: Blobs::default(),
            grant: std::sync::RwLock::new(Arc::new(grant)),
            ended,
        });
        // First: from here on, texts are asked about.
        shared.starts(&live.id, ready.is_some());
        let before = write(&shared.live).insert(live.id.clone(), Arc::clone(&live));
        if before.is_some() {
            // Another version, or the same with more to take over: the call that
            // is up was the one before's to hear.
            shared.audio.silence(&live.id);
        }
        shared.tell(News::Enabled {
            plugin: live.id.clone(),
            name: live.name.clone(),
        });
        self.load_default_trees(&live);
        let compile = Arc::clone(&self.compile);
        let wasm = package.wasm;
        let plugin = live.id.clone();
        let of = Arc::clone(&live);
        // Compiling takes seconds the first time, and other plugins are
        // waiting to read what they keep.
        let compiling = std::thread::Builder::new()
            .name("parlo-plugin-compile".into())
            .spawn(move || {
                let api = Arc::new(Api::new(Arc::downgrade(&shared), Arc::clone(&of)));
                let compiled = compile.compile(&of.id, &wasm, mark, api);
                shared
                    .files
                    .run(move |files| files.compiled(&of, compiled, ready));
            });
        if let Err(error) = compiling {
            self.broken(&plugin, &error);
        }
    }

    fn compiled(
        &mut self,
        live: &Arc<Live>,
        compiled: Result<Arc<dyn Component>, Ended>,
        ready: Option<ReadyReason>,
    ) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        // Turned off or replaced meanwhile.
        if !shared
            .live(&live.id)
            .is_some_and(|now| Arc::ptr_eq(&now, live))
        {
            return;
        }
        let component = match compiled {
            Ok(component) => component,
            Err(why) => return self.broken(&live.id, &why),
        };
        // An account may have had more for it while it was compiled.
        let ready = ready.or_else(|| {
            let mut entries = self.store.as_ref()?.entries();
            entries.find(|entry| entry.id == live.id)?.ready
        });
        if shared.engine.status(&live.id).is_some() {
            shared.engine.update(&live.id, component);
        } else if let Err(error) = shared.engine.enable(&live.id, component, ready) {
            return self.broken(&live.id, &error);
        }
        shared.tell_unheard(&live.id);
        self.settle_doors();
        self.give_schedules();
        // Messages waited for this.
        for link in read(&shared.links).values() {
            link.send(gate::Op::Started);
        }
    }

    fn broken(&mut self, id: &str, why: &dyn std::fmt::Display) {
        if let Some(shared) = self.shared.upgrade() {
            shared.log(id, "parlo", &format!("It cannot run: {why}"));
        }
        self.off.insert(id.to_owned(), Why::Broken(why.to_string()));
        self.tell_listed();
        self.stop(id);
        self.list_again();
    }

    /// Removes a plugin, with what it keeps when `data`. Finished once every
    /// account's worker did its part, or at a later start.
    pub fn uninstall(&mut self, id: &str, data: bool) {
        let Some(store) = self.store() else { return };
        match store.uninstall(id, data) {
            Ok(removal) => {
                self.off.remove(id);
                self.stop(id);
                self.begin_removal(removal);
            }
            Err(why) => self.failed(&why),
        }
        self.list_again();
    }

    /// Deletes what a plugin kept that was removed without it.
    pub fn forget_kept(&mut self, id: &str) {
        let Some(store) = self.store() else { return };
        match store.forget_kept(id) {
            Ok(removal) => self.begin_removal(removal),
            Err(why) => self.failed(&why),
        }
        self.list_again();
    }

    fn begin_removal(&mut self, removal: Removal) {
        self.removals.retain(|other| other.id != removal.id);
        self.removals.push(removal);
        if let Some(shared) = self.shared.upgrade() {
            shared
                .removing
                .store(true, std::sync::atomic::Ordering::Relaxed);
            // The workers may not be there, when no plugin is on.
            shared.waker.wake();
        }
        self.remove();
    }

    /// Takes the removals as far as they go now: again after each account's
    /// worker is there.
    pub fn remove(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if self.removals.is_empty() {
            return;
        }
        let Some(links) = shared.every_link() else {
            return;
        };
        for removal in std::mem::take(&mut self.removals) {
            let gone = shared.engine.disable(&removal.id);
            let mut parts = Vec::new();
            if removal.data {
                for link in &links {
                    let (done, answer) = oneshot::channel();
                    let plugin = removal.id.clone();
                    link.send(gate::Op::Forget { plugin, done });
                    parts.push(answer);
                }
            }
            let shared = Arc::clone(&shared);
            // It waits for the instance and for the workers.
            let waiting = std::thread::Builder::new()
                .name("parlo-plugin-remove".into())
                .spawn(move || {
                    super::wait_for(gone);
                    let all = parts
                        .into_iter()
                        .all(|part| part.blocking_recv().unwrap_or(false));
                    shared.files.run(move |files| files.removed(removal, all));
                });
            if let Err(error) = waiting {
                log::warn!("a plugin is not removed until the next start: {error}");
            }
        }
    }

    fn removed(&mut self, removal: Removal, accounts: bool) {
        let mut all = accounts;
        if removal.data {
            // First, while the database still says which there are.
            all &= self.forget_exits(&removal.id);
            all &= match self.app(false) {
                Ok(Some(app)) => data::forget_plugin(app, &removal.id).is_ok(),
                Ok(None) => true,
                Err(_) => false,
            };
            self.tidy();
            if let Some(shared) = self.shared.upgrade() {
                write(&shared.saved).retain(|(plugin, _), _| *plugin != removal.id);
                write(&shared.gaps).forget(|(plugin, _)| *plugin == removal.id);
                for name in [
                    format!("{}.log", removal.id),
                    format!("{}.old.log", removal.id),
                ] {
                    let _ = std::fs::remove_file(shared.logs.join(name));
                }
            }
        }
        self.compile.forget(&removal.id);
        if !all {
            log::warn!("a plugin's data could not all be deleted; the next start tries again");
            return;
        }
        if let Some(store) = self.store()
            && let Err(why) = store.finish_removal(&removal.id)
        {
            log::warn!("could not finish removing a plugin: {why}");
        }
        if let Some(shared) = self.shared.upgrade()
            && self.removals.is_empty()
        {
            shared
                .removing
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
        self.list_again();
    }

    /// The app's database, opened when it is first needed.
    pub(super) fn app(&mut self, create: bool) -> Result<Option<&Connection>, Error> {
        if self.app.is_none() {
            self.app = self.databases.app(create).map_err(|error| {
                log::warn!("could not open the plugins' database: {error:#}");
                unavailable("the plugins' database cannot be opened")
            })?;
            if let (Some(app), Some(shared)) = (&self.app, self.shared.upgrade())
                && let Err(error) = shared.app_folder().sweep(app)
            {
                log::warn!("could not look through the files records keep: {error}");
            }
        }
        Ok(self.app.as_ref())
    }

    pub(in crate::plugins) fn writable(&mut self) -> Result<&Connection, Error> {
        self.app(true)?
            .ok_or_else(|| Error::new(code::FAILED, "the plugins' database is missing"))
    }

    pub(super) fn settings_are_back(&self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.settings_are_back();
        }
    }

    pub(super) fn read_app_settings(&mut self) {
        let saved = match self.app(false) {
            Ok(Some(app)) => settings::settings(app).map_err(Error::from),
            // Nothing was ever saved.
            Ok(None) => Ok(Default::default()),
            Err(error) => Err(error),
        };
        match (saved, self.shared.upgrade()) {
            (Ok((saved, damaged)), Some(shared)) => {
                *write(&shared.saved) = saved
                    .into_iter()
                    .filter(|saved| saved.chat.is_none())
                    .map(|saved| ((saved.plugin, saved.key), saved.value))
                    .collect();
                let damaged = damaged.into_iter();
                let damaged = damaged.map(|(plugin, key, _)| (plugin, key)).collect();
                // Last: whoever sees it goes by what is above.
                let (was_lost, new) = write(&shared.gaps).were_read(damaged);
                shared.tell_damaged(new.into_iter());
                if was_lost {
                    shared.settings_are_back();
                    // What could not be read kept addresses closed.
                    self.settle_doors();
                }
                shared.listeners_changed();
            }
            (Err(error), Some(shared)) => {
                if write(&shared.gaps).failed() {
                    log::warn!("could not read the plugins' settings: {error}");
                }
            }
            (_, None) => {}
        }
    }

    pub fn set_setting(&mut self, plugin: &str, key: &str, value: Value) {
        let saved = self.writable().and_then(|app| {
            let value = Some(&value).filter(|value| !value.is_null());
            let also = |_: &Connection| Ok(());
            Ok(settings::set_setting(app, plugin, key, None, value, also)?)
        });
        match saved {
            Ok(()) => {
                if let Some(shared) = self.shared.upgrade() {
                    let at = (plugin.to_owned(), key.to_owned());
                    if value.is_null() {
                        write(&shared.saved).remove(&at);
                    } else {
                        write(&shared.saved).insert(at.clone(), value);
                    }
                    write(&shared.gaps).saved(at);
                    shared.listeners_changed();
                    shared.waker.wake();
                    if shared.live(plugin).is_some_and(|live| is_list(&live, key)) {
                        self.list_changed(plugin);
                    }
                }
            }
            Err(error) => {
                log::warn!("could not save a plugin's setting: {error}");
                self.failed(&"Could not save the setting");
            }
        }
    }

    /// The plugin, once what is saved of a list of its is known: else a change
    /// would leave nothing of what was there, nor of the addresses in it. None,
    /// and the user was told, when it cannot be read now either.
    pub(super) fn editable(&mut self, plugin: &str, key: &str) -> Option<(Arc<Shared>, Arc<Live>)> {
        let shared = self.shared.upgrade()?;
        let live = shared.live(plugin)?;
        let at = (plugin.to_owned(), key.to_owned());
        if read(&shared.gaps).is_lost(&at) {
            self.read_app_settings();
            if read(&shared.gaps).is_lost(&at) {
                shared.tell_unread();
                return None;
            }
        }
        Some((shared, live))
    }

    /// Changes a list where it is saved. `tell`: the plugin hears of it at once.
    pub(crate) fn edit_list(
        &mut self,
        plugin: &str,
        setting: &Setting,
        item: Option<String>,
        tell: bool,
        change: impl FnOnce(&Setting, &mut Value) -> Result<(), &'static str>,
    ) {
        let Some((shared, live)) = self.editable(plugin, &setting.key) else {
            return;
        };
        let mut list = shared.list_of(&live, &setting.key);
        let before = list.clone();
        if let Err(why) = change(setting, &mut list) {
            return self.failed(&why);
        }
        if list == before {
            return;
        }
        // The item that was added has the last place.
        let added = || Some(list.as_array()?.last()?.get("id")?.as_str()?.to_owned());
        let item = item.or_else(added);
        self.set_setting(plugin, &setting.key, list);
        if tell {
            self.setting_changed(plugin, &setting.key, item);
        }
    }

    /// After the jobs that saved it.
    pub(super) fn setting_changed(&self, plugin: &str, key: &str, item: Option<String>) {
        if let Some(shared) = self.shared.upgrade() {
            shared.tell_changed(plugin, key, None, item);
        }
    }

    /// Has a plugin asked again for what it had nothing for, wherever.
    pub(super) fn forget_empty(&mut self, plugin: &str, anchor: Anchor) {
        let forgotten = match self.app(false) {
            Ok(Some(app)) => trees::forget_empty(app, plugin, anchor.literal(), tree::EMPTY, None),
            _ => return,
        };
        if let Err(error) = forgotten {
            log::warn!("could not forget what a plugin did not draw: {error}");
        }
    }

    /// Reads the names plugins take in texts, also of those that do not run.
    fn read_mentions(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Ok(Some(app)) = self.app(false) else {
            return;
        };
        let stored = trees::default_trees(app).unwrap_or_default();
        for stored in stored {
            if stored.anchor == Anchor::ComposerMention.literal()
                && let Ok(Drawing::Mentions(mentions, _)) =
                    tree::parse(Anchor::ComposerMention, &stored.tree)
            {
                shared.set_mentions(&stored.plugin, Some(mentions));
            }
        }
    }

    fn load_default_trees(&mut self, live: &Live) {
        let stored = match self.app(false) {
            Ok(Some(app)) => trees::default_trees(app).map_err(Error::from),
            Ok(None) => return,
            Err(error) => Err(error),
        };
        let stored = match stored {
            Ok(stored) => stored,
            Err(error) => {
                log::warn!("could not read what a plugin drew: {error}");
                return;
            }
        };
        for stored in stored.into_iter().filter(|stored| stored.plugin == live.id) {
            if let Some(anchor) = Anchor::from_literal(&stored.anchor)
                && let Ok(drawing) = tree::parse(anchor, &stored.tree)
            {
                self.tell(News::Loaded {
                    plugin: stored.plugin,
                    anchor,
                    key: UiKey::Default(Star::Star),
                    drawing,
                    content: None,
                });
            }
        }
    }

    /// Stores a plugin's tree for every key that has none of its own.
    pub fn set_default_tree(
        &mut self,
        live: &Live,
        anchor: Anchor,
        tree: Option<(String, Drawing)>,
    ) -> Result<(), Error> {
        let (json, drawing) =
            tree.map_or((None, None), |(json, drawing)| (Some(json), Some(drawing)));
        let writer = Writer {
            plugin: &live.id,
            began: None,
        };
        trees::set_tree(
            self.writable()?,
            &writer,
            anchor.literal(),
            TreeKey::Default,
            json.as_deref(),
        )?;
        if anchor == Anchor::ComposerMention
            && let Some(shared) = self.shared.upgrade()
        {
            let mentions = match &drawing {
                Some(Drawing::Mentions(mentions, _)) => Some(Arc::clone(mentions)),
                _ => None,
            };
            shared.set_mentions(&live.id, mentions);
        }
        self.tell(News::Set {
            plugin: live.id.clone(),
            anchor,
            key: UiKey::Default(Star::Star),
            drawing,
            keep: Keep::Stored,
            content: None,
        });
        Ok(())
    }

    /// Removes the app's files that no record keeps any more.
    fn tidy(&self) {
        if let (Some(app), Some(shared)) = (&self.app, self.shared.upgrade())
            && let Err(error) = shared.app_folder().tidy(app)
        {
            log::warn!("could not remove files no record keeps: {error}");
        }
    }

    /// The user takes the files from the plugin's records.
    pub(super) fn drop_kept(&mut self, plugin: &str) {
        if let Ok(Some(app)) = self.app(false)
            && let Err(error) = blobs::drop_files(app, plugin)
        {
            log::warn!("could not take the files from a plugin's records: {error}");
        }
        self.tidy();
        if let Some(shared) = self.shared.upgrade() {
            shared.waker.wake();
        }
    }

    pub(super) fn set_schedule(
        &mut self,
        plugin: &str,
        key: &str,
        at: Option<i64>,
    ) -> Result<(), Error> {
        schedules::set(self.writable()?, false, plugin, key, at)?;
        self.give_schedules();
        Ok(())
    }

    /// Hands over the schedules of the app that are due, and says when to look
    /// again.
    pub(super) fn give_schedules(&mut self) {
        self.alarm = None;
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let _ = self.app(false);
        let Some(app) = &self.app else { return };
        let now = shared.now_ms();
        let may = |plugin: &str| shared.takes_schedules(plugin, None);
        let due = self.schedules.due(app, now, shared.engine.chats(), may);
        let wait = due.and_then(|due| Ok((due, self.schedules.pause(app, now, may)?)));
        let (due, wait) = match wait {
            Ok(found) => found,
            Err(error) => {
                log::warn!("could not read the schedules of plugins: {error}");
                (Vec::new(), Some(Duration::from_secs(60)))
            }
        };
        for one in due {
            let (files, seq) = (Arc::downgrade(&shared), one.seq);
            let began = Some(data::lifecycle::began());
            shared.give_schedule(&one, None, began, move |over| {
                if let Some(shared) = files.upgrade() {
                    shared
                        .files
                        .run(move |files| files.schedule_over(seq, over));
                }
            });
        }
        self.alarm = wait.map(|wait| Instant::now() + wait.max(REST));
    }

    fn schedule_over(&mut self, seq: i64, over: bool) {
        match &self.app {
            Some(app) if over => self.schedules.ended(app, seq),
            _ => self.schedules.interrupted(seq),
        }
        let soon = Instant::now() + REST;
        self.alarm = Some(self.alarm.map_or(soon, |at| at.min(soon)));
    }

    pub fn batch(&mut self, plugin: &str, ops: &[Op], staged: Staged) -> Result<(), Refused> {
        let folder = staged.folder().clone();
        let writer = Writer {
            plugin,
            began: None,
        };
        let store = store::Store {
            account: None,
            connection: self
                .writable()
                .map_err(|error| Refused::Error(error.into()))?,
            folder: &folder,
        };
        store::batch(store, &writer, ops, staged)
    }

    pub fn get(
        &mut self,
        plugin: &str,
        account: Option<&str>,
        at: &RecordRef,
    ) -> Result<Option<Value>, Error> {
        let folder = self.folder(account)?;
        let connection = match account {
            Some(account) => {
                self.open_reader(account)?;
                self.readers.get(account)
            }
            None => self.app(false)?,
        };
        let Some(connection) = connection else {
            return Ok(None);
        };
        let store = store::Store {
            account,
            connection,
            folder: &folder,
        };
        Ok(store::get(store, plugin, at)?)
    }

    pub fn list(
        &mut self,
        plugin: &str,
        accounts: &[String],
        query: &Query,
        allowed: impl FnMut(&str, &str) -> bool,
    ) -> Result<Listed, Error> {
        self.with_stores(accounts, |_, stores| {
            Ok(store::list(stores, plugin, query, allowed)?)
        })
    }

    /// The records of this type that other plugins share. `accounts` are all
    /// the reader is on for.
    pub fn list_shared(
        &mut self,
        reader: &Live,
        accounts: &[String],
        kind: &Kind,
        query: &Query,
        sees: &dyn Fn(&str, &str) -> bool,
    ) -> Result<SharedPage, Error> {
        self.with_stores(accounts, |files, stores| {
            let shared = files.shared.upgrade();
            let writer = |id: &str| {
                let known = files.store.as_ref().and_then(|store| {
                    let mut entries = store.entries();
                    entries.find(|entry| entry.id == id && entry.removing.is_none())
                });
                Some(Author {
                    active: shared
                        .as_ref()
                        .is_some_and(|shared| shared.live(id).is_some()),
                    grant: known.map(|entry| entry.grant.clone()),
                })
            };
            let grant = reader.grant();
            let reader = Reader {
                plugin: &reader.id,
                grant: &grant,
                sees,
                writer: &writer,
            };
            Ok(shared::list(stores, &reader, kind, query)?)
        })
    }

    /// Hands `read` the app's records and those of these accounts.
    fn with_stores<T>(
        &mut self,
        accounts: &[String],
        read: impl FnOnce(&Self, &[store::Store<'_>]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut folders = Vec::with_capacity(accounts.len());
        for account in accounts {
            self.open_reader(account)?;
            folders.push(self.folder(Some(account))?);
        }
        self.app(false)?;
        let of_app = self.folder(None)?;
        let mut stores = Vec::new();
        if let Some(app) = &self.app {
            stores.push(store::Store {
                account: None,
                connection: app,
                folder: &of_app,
            });
        }
        for (account, folder) in accounts.iter().zip(&folders) {
            stores.extend(self.readers.get(account).map(|connection| store::Store {
                account: Some(account),
                connection,
                folder,
            }));
        }
        read(&*self, &stores)
    }

    /// Where the records of an account, or of the app, keep their files.
    fn folder(&self, account: Option<&str>) -> Result<Folder, Error> {
        let closing = || unavailable("Parlo is closing");
        let shared = self.shared.upgrade().ok_or_else(closing)?;
        match account {
            Some(account) => {
                let link = shared.link(account);
                let link = link.ok_or_else(|| unavailable("the account is not open yet"))?;
                Ok(link.folder.clone())
            }
            None => Ok(shared.app_folder()),
        }
    }

    /// Until when the user's confirmation holds, in whichever account it is
    /// kept.
    pub(super) fn confirmed_until(
        &mut self,
        accounts: &[String],
        plugin: &str,
        cause: &str,
        now: i64,
    ) -> Option<i64> {
        accounts.iter().find_map(|account| {
            self.open_reader(account).ok()?;
            let archive = self.readers.get(account)?;
            super::super::outbox::holds_until(archive, plugin, cause, now)
                .ok()
                .flatten()
        })
    }

    fn open_reader(&mut self, account: &str) -> Result<(), Error> {
        if !self.readers.contains_key(account) {
            let reader = self.databases.account(account).map_err(|error| {
                log::warn!("could not open an archive for plugins: {error:#}");
                unavailable("the account's archive cannot be opened")
            })?;
            self.readers.insert(account.to_owned(), reader);
        }
        Ok(())
    }

    /// Lets go of an account's archive, which is about to be deleted.
    pub fn close_reader(&mut self, account: &str) {
        self.readers.remove(account);
    }
}

impl Shared {
    /// The worker of every account there is; none while one is missing.
    fn every_link(&self) -> Option<Vec<Arc<super::Link>>> {
        let links = read(&self.links);
        read(&self.accounts)
            .iter()
            .map(|account| links.get(&account.account).cloned())
            .collect()
    }
}
