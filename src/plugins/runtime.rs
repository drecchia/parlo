//! Runs plugins: a Wasmtime engine for components that are not trusted and
//! share Parlo's process. `engine` decides when; this is how.
//!
//! [`Runtime`] compiles a component and gives `engine` its [`Component`].
//! Whatever the plugin calls goes to the [`HostApi`] it was compiled with.
//!
//! The version of Wasmtime is exact in `Cargo.toml`: it is the sandbox, and an
//! artifact of one release does not load into another.

mod about;
mod activity;
mod blame;
mod bucket;
mod cache;
mod eager;
mod instance;
mod limiter;
mod link;
mod logs;
mod share;
mod stream;
#[cfg(test)]
mod tests;
mod ticker;
mod turn;
mod weight;

use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::Stream;
use wasmtime::component::InstancePre;
use wasmtime::{Config, Engine};

use super::engine::{BoxFuture, Component, Instance, Why};
use super::install::guard::Mark;
use super::types::{ChatRef, Error, code};
use activity::Activity;
use cache::Cache;
use eager::Reins;
use link::Ctx;
pub(in crate::plugins) use link::is_function;
use logs::Log;
use share::Share;
use ticker::Ticker;
use turn::TurnClock;

/// What one plugin reaches of Parlo. Called on the plugin's threads: no call
/// may block, and none may call the engine.
pub trait HostApi: Send + Sync + 'static {
    /// Whether there is an event, an anchor or a component of this name:
    /// `"event:<name>"` and so on. Functions are answered without asking.
    fn has(&self, name: &str) -> bool;

    /// A line for the plugin's own log, as the plugin wrote it but not longer
    /// than 4 KiB: whoever keeps it takes out phone numbers. Not more than 200
    /// at once and 20 a second, however many it writes.
    fn log(&self, level: Level, text: &str);

    /// Answers a call: JSON in, JSON out, in the shapes `plugins/sdk/wit/plugin.wit`
    /// names. This is where `authorize` stands. The future is dropped when
    /// the call is cancelled or the instance ends.
    fn call(&self, call: HostCall) -> BoxFuture<Result<String, Error>>;

    /// The same for a function that gives bytes. They end when the guest lets
    /// go of them, or this end does.
    fn give(&self, _call: HostCall) -> BoxFuture<Result<Given, Error>> {
        Box::pin(async { Err(Error::new(code::UNAVAILABLE, "there are no bytes here")) })
    }

    /// The same for one that takes bytes. When the instance ends in between, the
    /// future is dropped, and the bytes do not end.
    fn take(&self, _call: HostCall, _bytes: Flow) -> BoxFuture<Result<String, Error>> {
        Box::pin(async { Err(Error::new(code::UNAVAILABLE, "nobody takes bytes here")) })
    }

    /// The time, in Unix milliseconds, which is the plugin's own clock too.
    fn now_ms(&self) -> i64;

    /// An instance is gone, and with it the blobs it was given.
    fn instance_ended(&self, instance: u64);
}

#[derive(Debug)]
pub struct HostCall {
    pub function: Function,
    /// JSON, not checked.
    pub request: Arc<str>,
    /// Which instance asks. Never the same number twice in a process.
    pub instance: u64,
    /// The delivery whose handler asks, or left the task that does.
    ///
    /// A hint, not a fact about the request: a plugin whose tasks share their
    /// work can make a call for one delivery in a task of another. What is
    /// allowed follows from what the request names.
    pub from: Option<Arc<Origin>>,
}

/// The delivery a call came from.
#[derive(Clone, Debug)]
pub struct Origin {
    pub id: String,
    pub chat: Option<ChatRef>,
    /// What came with the delivery, from when it was queued.
    pub began: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Function {
    EnsureLocal,
    StoreGet,
    StoreList,
    StoreBatch,
    StoreSetting,
    Transcribe,
    UiSet,
    // Drafts: each in a package of its own.
    HostInfo,
    HostSleep,
    StoreSetSetting,
    LlmChat,
    LlmRequest,
    UiToast,
    UiOpen,
    UiClose,
    UiRefresh,
    MessagesRead,
    ChatsGet,
    OutboxStatus,
    OutboxResolve,
    OutboxRestore,
    OutboxSend,
    OutboxWithdraw,
    LegacyRead,
    LegacyFinish,
    ChatsAccounts,
    ScheduleSet,
    ComposerCompareAndSet,
    UiCopy,
    HttpFetch,
    ProcessRun,
    ProcessFile,
    MediaCreate,
    MediaOpen,
    FilesList,
    FilesOpen,
    FilesCreate,
    FilesWriteAtomic,
    FilesSaveAs,
    FilesOpenExternal,
    CallsAudio,
    CallsPause,
    ServeInput,
    ServeRespond,
    ChatsList,
    ChatsContact,
    ChatsLookupPhone,
    MessagesQuery,
    ManageMarkRead,
}

/// How a function takes its request and gives its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// JSON both ways.
    Json,
    /// It answers bytes that flow.
    Gives,
    /// Bytes flow in beside the request.
    Takes,
}

/// Bytes on their way, in pieces as they come.
pub type Flow = Pin<Box<dyn Stream<Item = Vec<u8>> + Send>>;

/// What a function that gives bytes answers.
pub struct Given {
    pub bytes: Flow,
    /// The instance is not idle while it has this open.
    pub keeps_awake: bool,
}

impl Function {
    pub const ALL: [Self; 49] = [
        Self::EnsureLocal,
        Self::StoreGet,
        Self::StoreList,
        Self::StoreBatch,
        Self::StoreSetting,
        Self::Transcribe,
        Self::UiSet,
        Self::HostInfo,
        Self::HostSleep,
        Self::StoreSetSetting,
        Self::LlmChat,
        Self::LlmRequest,
        Self::UiToast,
        Self::UiOpen,
        Self::UiClose,
        Self::UiRefresh,
        Self::MessagesRead,
        Self::ChatsGet,
        Self::OutboxStatus,
        Self::OutboxResolve,
        Self::OutboxRestore,
        Self::OutboxSend,
        Self::OutboxWithdraw,
        Self::LegacyRead,
        Self::LegacyFinish,
        Self::ChatsAccounts,
        Self::ScheduleSet,
        Self::ComposerCompareAndSet,
        Self::UiCopy,
        Self::HttpFetch,
        Self::ProcessRun,
        Self::ProcessFile,
        Self::MediaCreate,
        Self::MediaOpen,
        Self::FilesList,
        Self::FilesOpen,
        Self::FilesCreate,
        Self::FilesWriteAtomic,
        Self::FilesSaveAs,
        Self::FilesOpenExternal,
        Self::CallsAudio,
        Self::CallsPause,
        Self::ServeInput,
        Self::ServeRespond,
        Self::ChatsList,
        Self::ChatsContact,
        Self::ChatsLookupPhone,
        Self::MessagesQuery,
        Self::ManageMarkRead,
    ];

    pub(super) const fn shape(self) -> Shape {
        match self {
            Self::MediaOpen | Self::CallsAudio | Self::ServeInput => Shape::Gives,
            Self::MediaCreate | Self::FilesCreate | Self::ServeRespond => Shape::Takes,
            _ => Shape::Json,
        }
    }

    /// The interface and the function, as in `plugins/sdk/wit/plugin.wit`.
    pub const fn path(self) -> (&'static str, &'static str) {
        match self {
            Self::EnsureLocal => ("media", "ensure-local"),
            Self::StoreGet => ("store", "get"),
            Self::StoreList => ("store", "list"),
            Self::StoreBatch => ("store", "batch"),
            Self::StoreSetting => ("store", "setting"),
            Self::Transcribe => ("llm", "transcribe"),
            Self::UiSet => ("ui", "set"),
            Self::HostInfo => ("host", "info"),
            Self::HostSleep => ("host", "sleep"),
            Self::StoreSetSetting => ("store", "set-setting"),
            Self::LlmChat => ("llm", "chat"),
            Self::LlmRequest => ("llm", "request"),
            Self::UiToast => ("ui", "toast"),
            Self::UiOpen => ("ui", "open"),
            Self::UiClose => ("ui", "close"),
            Self::UiRefresh => ("ui", "refresh"),
            Self::MessagesRead => ("messages", "read"),
            Self::ChatsGet => ("chats", "get"),
            Self::OutboxStatus => ("outbox", "status"),
            Self::OutboxResolve => ("outbox", "resolve"),
            Self::OutboxRestore => ("outbox", "restore"),
            Self::OutboxSend => ("outbox", "send"),
            Self::OutboxWithdraw => ("outbox", "withdraw"),
            Self::LegacyRead => ("legacy", "read"),
            Self::LegacyFinish => ("legacy", "finish"),
            Self::ChatsAccounts => ("chats", "accounts"),
            Self::ScheduleSet => ("schedule", "set"),
            Self::ComposerCompareAndSet => ("composer", "compare-and-set"),
            Self::UiCopy => ("ui", "copy"),
            Self::HttpFetch => ("http", "fetch"),
            Self::ProcessRun => ("process", "run"),
            Self::ProcessFile => ("process", "file"),
            Self::MediaCreate => ("media", "create"),
            Self::MediaOpen => ("media", "open"),
            Self::FilesList => ("files", "list"),
            Self::FilesOpen => ("files", "open"),
            Self::FilesCreate => ("files", "create"),
            Self::FilesWriteAtomic => ("files", "write-atomic"),
            Self::FilesSaveAs => ("files", "save-as"),
            Self::FilesOpenExternal => ("files", "open-external"),
            Self::CallsAudio => ("calls", "audio"),
            Self::CallsPause => ("calls", "pause"),
            Self::ServeInput => ("serve", "input"),
            Self::ServeRespond => ("serve", "respond"),
            Self::ChatsList => ("chats", "list"),
            Self::ChatsContact => ("chats", "contact"),
            Self::ChatsLookupPhone => ("chats", "lookup-phone"),
            Self::MessagesQuery => ("messages", "query"),
            Self::ManageMarkRead => ("manage", "mark-read"),
        }
    }

    const fn is_draft(self) -> bool {
        !matches!(
            self,
            Self::EnsureLocal
                | Self::StoreGet
                | Self::StoreList
                | Self::StoreBatch
                | Self::StoreSetting
                | Self::Transcribe
                | Self::UiSet
        )
    }
}

/// `"<interface>.<function>"`, the name `host.has` knows it by.
impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (interface, function) = self.path();
        write!(f, "{interface}.{function}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

/// How much a plugin may use. The defaults are the plan's starting values.
#[derive(Clone, Debug)]
pub struct Limits {
    /// How often a guest that runs on gives its thread away.
    pub tick: Duration,
    /// How long it may run without returning or waiting.
    pub turn: Duration,
    /// How long it may keep a processor busy before it is slowed down.
    pub busy: Duration,
    /// The part of one processor it keeps then, which is also how fast `busy`
    /// is earned back.
    pub share: f64,
    /// Its memories, its tables and globals, and what the host holds in RAM
    /// for it.
    pub memory: usize,
    /// The JSON of one call, in either direction.
    pub message: usize,
    /// Calls to the host that wait at the same time.
    pub calls: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            tick: Duration::from_millis(50),
            turn: Duration::from_secs(2),
            busy: Duration::from_secs(30),
            share: 0.25,
            memory: 64 << 20,
            message: 16 << 20,
            calls: 64,
        }
    }
}

/// The process's one Wasmtime engine, and the compiled plugins on disk.
pub struct Runtime {
    engine: Engine,
    ticker: Arc<Ticker>,
    cache: Cache,
    limits: Limits,
    instances: AtomicU64,
}

impl Runtime {
    /// `folder` is for compiled plugins alone. What it holds runs as Parlo's
    /// own code, so it must be one only Parlo writes to.
    pub fn open(folder: PathBuf, limits: Limits) -> Result<Arc<Self>, Why> {
        let open = || -> wasmtime::Result<_> {
            let engine = Engine::new(&config())?;
            let ticker = Ticker::start(&engine, limits.tick)?;
            let cache = Cache::open(folder, &engine);
            Ok((engine, ticker, cache))
        };
        let (engine, ticker, cache) = open().map_err(|error| why(&error))?;
        Ok(Arc::new(Self {
            engine,
            ticker,
            cache,
            limits,
            instances: AtomicU64::new(0),
        }))
    }

    /// Makes `wasm` ready to run as `plugin`. It reads the disk, and compiles
    /// for a second or more the first time: never on the interface thread.
    pub fn compile(
        self: &Arc<Self>,
        plugin: &str,
        wasm: &[u8],
        mark: Mark,
        api: Arc<dyn HostApi>,
    ) -> Result<Arc<dyn Component>, Why> {
        // One after the other, each on every core. A plugin that waits for its
        // turn here is not marked: it would be blamed for the one before it.
        let cache = self.cache.open_folder();
        let inside = mark.enter();
        let loaded = || -> wasmtime::Result<_> {
            let weight = weight::weigh(wasm)?;
            let component = cache.load(&self.engine, plugin, wasm)?;
            Ok((link::link(&self.engine, &component)?, weight))
        };
        let (linked, weight) = loaded().map_err(|error| why(&error))?;
        drop(inside);
        let now = Instant::now();
        Ok(Arc::new(Compiled(Arc::new(Plugin {
            runtime: Arc::clone(self),
            linked,
            weight,
            mark,
            log: Arc::new(Log::new(Arc::clone(&api), now)),
            share: Share::new(&self.limits, now),
            api,
        }))))
    }

    /// Compiles `wasm` and links it as for a start, for whoever wrote it, and
    /// says what it imports of Parlo and whether it is here.
    pub fn examine(&self, wasm: &[u8]) -> Result<Vec<(String, bool)>, Why> {
        let examined = || -> wasmtime::Result<_> {
            weight::weigh(wasm)?;
            let component = wasmtime::component::Component::new(&self.engine, wasm)?;
            link::link(&self.engine, &component)?;
            Ok(link::imports(&self.engine, &component))
        };
        examined().map_err(|error| why(&error))
    }

    /// Deletes what was compiled for `plugin`, which was uninstalled. First
    /// let go of its [`Component`]s and wait until its instance is gone:
    /// Windows does not delete code that is loaded.
    pub fn forget(&self, plugin: &str) -> std::io::Result<()> {
        self.cache.open_folder().forget(plugin)
    }

    fn next_instance(&self) -> u64 {
        self.instances.fetch_add(1, Ordering::Relaxed)
    }
}

/// Reads a request and an error of a plugin's as the calls do, for `fuzz`.
#[cfg(test)]
pub(super) fn read_for_fuzzing(text: &str) {
    about::About::read(text);
    let _ = instance::read(Err(text.to_owned()));
}

fn config() -> Config {
    let mut config = Config::new();
    config
        .wasm_component_model_async(true)
        .concurrency_support(true)
        .epoch_interruption(true)
        // Plugins come without names, so a trace says nothing.
        .generate_address_map(false)
        .wasm_backtrace_max_frames(None);
    config
}

/// What every instance of one version of a plugin shares.
struct Plugin {
    runtime: Arc<Runtime>,
    linked: InstancePre<Ctx>,
    /// Bytes an instance takes that Wasmtime does not report.
    weight: usize,
    mark: Mark,
    log: Arc<Log>,
    share: Share,
    api: Arc<dyn HostApi>,
}

impl Plugin {
    fn reins<'a>(&'a self, clock: &'a TurnClock, activity: &'a Activity) -> Reins<'a> {
        Reins {
            clock,
            share: &self.share,
            mark: &self.mark,
            activity,
        }
    }
}

struct Compiled(Arc<Plugin>);

impl Component for Compiled {
    fn start(&self) -> BoxFuture<Result<Arc<dyn Instance>, Why>> {
        let plugin = Arc::clone(&self.0);
        Box::pin(async move {
            let started = instance::start(plugin).await;
            started
                .map(|instance| Arc::new(instance) as Arc<dyn Instance>)
                .map_err(|error| why(&error))
        })
    }
}

fn why(error: &wasmtime::Error) -> Why {
    if error.is::<turn::TurnTooLong>() {
        Why::TurnTooLong
    } else if error.is::<limiter::OutOfBudget>() {
        Why::OutOfMemory
    } else {
        Why::Trapped(format!("{error:#}"))
    }
}
