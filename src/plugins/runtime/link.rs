//! What a plugin can import: the functions of `plugins/sdk/wit/plugin.wit`, each passed on
//! to [`HostApi`], and the part of WASI that Rust's std needs. Anything else
//! traps when it is called, and `host.has` says so before.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use semver::Version;
use tokio::io::AsyncWrite;
use tokio::sync::oneshot;
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{
    Component, HasData, InstancePre, Linker, ResourceTable, ResourceType, StreamReader,
};
use wasmtime::{Engine, Result, StoreContextMut, format_err};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::clocks::{HostMonotonicClock, HostWallClock};
use wasmtime_wasi::p2::bindings::{cli, clocks, filesystem, random};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_io::bindings::wasi::io as wasi_io;
use wasmtime_wasi_io::bytes::Bytes;

use super::about::About;
use super::activity::Activity;
use super::blame::Blame;
use super::limiter::{Budget, Held, Limiter};
use super::logs::{LINE, Log};
use super::stream;
use super::{Flow, Function, HostApi, HostCall, Level, Limits, Origin, Shape};
use crate::plugins::engine::{BoxFuture, Place};
use crate::plugins::manifest::API;
use crate::plugins::types::{Error, code};

/// What is frozen, under the version [`API`].
const PACKAGE: &str = "parlo:plugin";
/// A draft interface is in a package named after it. Its `0.0.N` matches only
/// itself: a plugin built for another one finds none of its functions.
const DRAFT: &str = "parlo:draft-";
const DRAFT_VERSION: &str = "0.0.1";
/// The version `wasmtime-wasi` defines WASI under.
const WASI: &str = "0.2.12";

/// Handles a guest may hold, of each kind Wasmtime counts: streams and the
/// like from WASI, those of the component model, and its tasks.
pub(super) const HANDLES: usize = 4096;
/// Random bytes in one call, which std never asks more of. Making them holds
/// the thread.
const RANDOM: u64 = 64 << 10;
/// The request of a batch of records, which hold up to 1 MiB, or of what can
/// quote a message or two, and that of any other call.
const BATCH: usize = (1 << 20) + (256 << 10);
const REQUEST: usize = 64 << 10;

/// The data of one instance's store.
pub(super) struct Ctx {
    wasi: WasiCtx,
    table: ResourceTable,
    pub(super) limiter: Limiter,
    calls: Calls,
}

/// The time a plugin reads, which a story can move on.
struct Clock(Arc<dyn HostApi>);

impl HostWallClock for Clock {
    fn resolution(&self) -> Duration {
        Duration::from_millis(1)
    }

    fn now(&self) -> Duration {
        // Before 1970 there is no such time.
        Duration::from_millis(self.0.now_ms().try_into().unwrap_or(0))
    }
}

/// Counts from one moment for every instance: the sound of a call is timed by
/// it, also what waited for the instance to start.
struct Steady;

impl HostMonotonicClock for Steady {
    fn resolution(&self) -> u64 {
        1
    }

    fn now(&self) -> u64 {
        crate::plugins::audio::clock_ns()
    }
}

impl WasiView for Ctx {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl Ctx {
    pub(super) fn new(log: Arc<Log>, calls: Calls, budget: Budget) -> Self {
        let mut table = ResourceTable::new();
        table.set_max_capacity(HANDLES);
        Self {
            // What is not named stays empty: no arguments, environment,
            // folders or network, a closed stdin, and stdout goes nowhere.
            wasi: WasiCtx::builder()
                .stderr(stderr(log))
                .wall_clock(Clock(Arc::clone(&calls.0.api)))
                .monotonic_clock(Steady)
                .max_random_size(RANDOM)
                .build(),
            table,
            limiter: Limiter::new(budget),
            calls,
        }
    }
}

pub(super) fn link(engine: &Engine, component: &Component) -> Result<InstancePre<Ctx>> {
    let mut linker = Linker::new(engine);
    link_wasi(&mut linker)?;
    link_host(&mut linker)?;
    trap_the_rest(&mut linker, component)?;
    linker.instantiate_pre(component)
}

/// What a plugin imports of Parlo, as `<interface>.<function>`, and whether
/// this Parlo has it under the version the plugin was built for.
pub(super) fn imports(engine: &Engine, component: &Component) -> Vec<(String, bool)> {
    let mut imports = Vec::new();
    for (name, import) in component.component_type().imports(engine) {
        let ComponentItem::ComponentInstance(interface) = import.ty else {
            continue;
        };
        let Some((package, version)) = name.split_once('@') else {
            continue;
        };
        let Some((owner, of)) = package.rsplit_once('/') else {
            continue;
        };
        if !owner.starts_with("parlo:") {
            continue;
        }
        for (item, _) in interface.exports(engine) {
            let function = format!("{of}.{item}");
            let here = match owner == PACKAGE {
                true => is_served(version) && is_function(&function, Some(false)),
                false => {
                    version == DRAFT_VERSION
                        && owner.strip_prefix(DRAFT) == Some(of)
                        && is_function(&function, Some(true))
                }
            };
            imports.push((function, here));
        }
    }
    imports
}

/// Whether a plugin built with this version of `parlo:plugin` finds its
/// functions here. Another patch, older or newer, has the same ones or more.
fn is_served(version: &str) -> bool {
    Version::parse(version).is_ok_and(|version| {
        version.pre.is_empty() && (version.major, version.minor) == (API.major, API.minor)
    })
}

/// The name this Parlo links an interface under. Wasmtime takes any patch for
/// any other, but looks for the very version first: were what is missing linked
/// under the plugin's own, it would hide what is there.
fn name_here(name: &str) -> String {
    match name.split_once('@') {
        Some((interface, version))
            if interface.starts_with("wasi:") && version.starts_with("0.2.") =>
        {
            format!("{interface}@{WASI}")
        }
        Some((interface, version))
            if interface
                .rsplit_once('/')
                .is_some_and(|(of, _)| of == PACKAGE)
                && is_served(version) =>
        {
            format!("{interface}@{API}")
        }
        _ => name.to_owned(),
    }
}

/// Whether this Parlo has a function of this name, a draft or not if that is
/// asked.
pub(in crate::plugins) fn is_function(name: &str, draft: Option<bool>) -> bool {
    (draft != Some(true) && matches!(name, "host.has" | "host.log"))
        || Function::ALL.iter().any(|function| {
            draft.is_none_or(|draft| draft == function.is_draft()) && function.to_string() == name
        })
}

fn link_host(linker: &mut Linker<Ctx>) -> Result<()> {
    let mut host = linker.instance(&format!("{PACKAGE}/host@{API}"))?;
    host.func_wrap("has", |store: StoreContextMut<Ctx>, (name,): (String,)| {
        Ok((store.data().calls.has(&name),))
    })?;
    host.func_wrap(
        "log",
        |store: StoreContextMut<Ctx>, (level, text): (String, String)| {
            let level = match level.as_str() {
                "error" => Level::Error,
                "warn" => Level::Warn,
                "debug" => Level::Debug,
                _ => Level::Info,
            };
            store.data().calls.0.log.line(level, &text);
            Ok(())
        },
    )?;
    for function in Function::ALL {
        let (interface, name) = function.path();
        let package = if function.is_draft() {
            format!("{DRAFT}{interface}/{interface}@{DRAFT_VERSION}")
        } else {
            format!("{PACKAGE}/{interface}@{API}")
        };
        let mut interface = linker.instance(&package)?;
        match function.shape() {
            Shape::Json => {
                interface.func_wrap_concurrent(name, move |store, (request,): (String,)| {
                    // Now, while the caller is the one that runs.
                    let answer =
                        store.with(|mut access| access.get().calls.begin(function, request));
                    Box::pin(async move { Ok((answer.await,)) })
                })?
            }
            Shape::Gives => {
                interface.func_wrap_concurrent(name, move |store, (request,): (String,)| {
                    let given = store.with(|mut access| access.get().calls.give(function, request));
                    Box::pin(async move { Ok((stream::given(store, given.await)?,)) })
                })?
            }
            Shape::Takes => interface.func_wrap_concurrent(
                name,
                move |store, (request, bytes): (String, StreamReader<u8>)| {
                    let answer = store.with(|mut access| {
                        let (calls, budget) = {
                            let ctx = access.get();
                            (ctx.calls.clone(), ctx.calls.0.budget.clone())
                        };
                        let taken = stream::taken(&mut access, bytes, &budget)?;
                        Ok::<_, wasmtime::Error>(calls.take(function, request, taken))
                    });
                    Box::pin(async move { Ok((answer?.await,)) })
                },
            )?,
        }
    }
    Ok(())
}

/// Lets a plugin start that imports what this Parlo lacks. Calling it traps.
///
/// Wasmtime's `define_unknown_imports_as_traps` does the same, but takes a
/// name with another version for an unknown one, and so shuts out all of WASI
/// for a plugin whose Rust was built against another 0.2 than Wasmtime.
fn trap_the_rest(linker: &mut Linker<Ctx>, component: &Component) -> Result<()> {
    let engine = linker.engine().clone();
    let ty = component.component_type();
    // One resource can be exported by several interfaces, and is defined once.
    let mut resources = Vec::new();
    for (name, import) in ty.imports(&engine) {
        let ComponentItem::ComponentInstance(interface) = import.ty else {
            // Linking says what it is.
            continue;
        };
        let mut known = linker.instance(&name_here(name))?;
        for (item, export) in interface.exports(&engine) {
            let missing = format!("unknown import: `{name}#{item}` has not been defined");
            // Each fails, and changes nothing, when the item is there.
            let _there = match export.ty {
                ComponentItem::ComponentFunc(function) if function.async_() => known
                    .func_new_concurrent(item, move |_, _, _, _| {
                        let missing = missing.clone();
                        Box::pin(async move { Err(format_err!("{missing}")) })
                    }),
                ComponentItem::ComponentFunc(_) => {
                    known.func_new(item, move |_, _, _, _| Err(format_err!("{missing}")))
                }
                ComponentItem::Resource(resource) if !resources.contains(&resource) => {
                    resources.push(resource);
                    known.resource(item, ResourceType::host::<Missing>(), |_, _| Ok(()))
                }
                _ => Ok(()),
            };
        }
    }
    Ok(())
}

/// A resource of an interface this Parlo lacks.
struct Missing;

/// The calls to the host that one instance has open.
#[derive(Clone)]
pub(super) struct Calls(Arc<Shared>);

struct Shared {
    api: Arc<dyn HostApi>,
    log: Arc<Log>,
    activity: Arc<Activity>,
    instance: u64,
    limits: Limits,
    budget: Budget,
    blame: Mutex<Option<Blame>>,
    open: Mutex<Open>,
}

#[derive(Default)]
struct Open {
    next: u64,
    calls: HashMap<u64, Call>,
    /// Deliveries nobody waits for any more.
    given_up: HashSet<String>,
}

struct Call {
    about: About,
    from: Option<Arc<Origin>>,
    cancel: oneshot::Sender<Error>,
}

impl Calls {
    pub(super) fn new(
        api: Arc<dyn HostApi>,
        log: Arc<Log>,
        activity: Arc<Activity>,
        instance: u64,
        limits: Limits,
        budget: Budget,
    ) -> Self {
        Self(Arc::new(Shared {
            api,
            log,
            activity,
            instance,
            limits,
            budget,
            blame: Mutex::default(),
            open: Mutex::default(),
        }))
    }

    /// The store that says who calls. It is made after its data.
    pub(super) fn follow(&self, blame: Blame) {
        *lock(&self.0.blame) = Some(blame);
    }

    pub(super) fn has(&self, name: &str) -> bool {
        is_function(name, None) || self.0.api.has(name)
    }

    fn begin(&self, function: Function, request: String) -> BoxFuture<Result<String, String>> {
        let (shared, from) = self.caller();
        Box::pin(async move {
            let api = Arc::clone(&shared.api);
            let answer = shared
                .answer(function, request.into(), from, |call| api.call(call))
                .await;
            answer.and_then(|answer| shared.fits(answer)).map_err(told)
        })
    }

    /// The same for a function that gives bytes.
    pub(super) fn give(
        &self,
        function: Function,
        request: String,
    ) -> BoxFuture<Result<Flowing, String>> {
        let (shared, from) = self.caller();
        Box::pin(async move {
            let api = Arc::clone(&shared.api);
            let given = shared
                .answer(function, request.into(), from, |call| api.give(call))
                .await
                .map_err(told)?;
            let held = shared.budget.hold(stream::ROOM);
            let held = held.map_err(|_| told(too_large("what is read")))?;
            let awake = given.keeps_awake.then(|| Awake::new(&shared.activity));
            Ok(Flowing {
                bytes: given.bytes,
                _held: held,
                _awake: awake,
            })
        })
    }

    /// The same for one that takes them.
    fn take(
        &self,
        function: Function,
        request: String,
        bytes: Result<Flow, ()>,
    ) -> BoxFuture<Result<String, String>> {
        let (shared, from) = self.caller();
        Box::pin(async move {
            let bytes = bytes.map_err(|()| told(too_large("what is written")))?;
            let api = Arc::clone(&shared.api);
            let answer = shared
                .answer(function, request.into(), from, |call| api.take(call, bytes))
                .await;
            answer.and_then(|answer| shared.fits(answer)).map_err(told)
        })
    }

    fn caller(&self) -> (Arc<Shared>, Option<Arc<Origin>>) {
        let shared = Arc::clone(&self.0);
        let from = lock(&shared.blame).as_ref().and_then(Blame::last);
        (shared, from)
    }

    /// Ends the calls made for `place`, each with an error.
    pub(super) fn cancel(&self, place: &Place) {
        let mut open = lock(&self.0.open);
        for (_, call) in open
            .calls
            .extract_if(|_, call| call.about.concerns(place, call.from.as_deref()))
        {
            // Answered in this very moment, if nobody listens.
            let _ = call
                .cancel
                .send(Error::new(code::GONE, "what this was about was removed"));
        }
    }

    /// Ends the calls made for one delivery, and those still to come.
    pub(super) fn cancel_delivery(&self, id: &str) {
        let mut open = lock(&self.0.open);
        open.given_up.insert(id.to_owned());
        let of = |call: &Call| call.from.as_ref().is_some_and(|from| from.id == id);
        for (_, call) in open.calls.extract_if(|_, call| of(call)) {
            let _ = call.cancel.send(given_up());
        }
    }
}

/// Bytes a guest reads, with what it holds for them.
pub(super) struct Flowing {
    pub(super) bytes: Flow,
    _held: Held,
    _awake: Option<Awake>,
}

/// Something is under way for the instance beside its calls.
struct Awake(Arc<Activity>);

impl Awake {
    fn new(activity: &Arc<Activity>) -> Self {
        activity.call_begins();
        Self(Arc::clone(activity))
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.0.call_ends();
    }
}

/// The shared types have text keys only, so this cannot fail.
fn told(error: Error) -> String {
    serde_json::to_string(&error).unwrap_or_default()
}

impl Shared {
    /// Has `call` answer, unless there are too many or it is given up.
    async fn answer<T>(
        &self,
        function: Function,
        request: Arc<str>,
        from: Option<Arc<Origin>>,
        call: impl FnOnce(HostCall) -> BoxFuture<Result<T, Error>>,
    ) -> Result<T, Error> {
        let most = match function {
            Function::StoreBatch
            | Function::LlmChat
            | Function::LlmRequest
            | Function::UiSet
            | Function::OutboxSend
            | Function::ComposerCompareAndSet
            | Function::UiCopy
            | Function::HttpFetch
            | Function::ProcessRun
            | Function::FilesWriteAtomic
            | Function::UiOpen => BATCH,
            _ => REQUEST,
        };
        if request.len() > most {
            return Err(too_large("the request"));
        }
        let _request = self
            .budget
            .hold(request.len())
            .map_err(|_| too_large("the request"))?;
        let (cancel, cancelled) = oneshot::channel();
        let _open = self.open(Call {
            about: About::read(&request),
            from: from.clone(),
            cancel,
        })?;
        let call = call(HostCall {
            function,
            request,
            instance: self.instance,
            from,
        });
        tokio::select! {
            biased;
            Ok(why) = cancelled => Err(why),
            answer = call => answer,
        }
    }

    fn fits(&self, answer: String) -> Result<String, Error> {
        if answer.len() > self.limits.message {
            return Err(too_large("the answer"));
        }
        // Given back as this returns, when the guest's copy is made.
        let _answer = self
            .budget
            .hand_over(answer.len())
            .map_err(|_| too_large("the answer"))?;
        Ok(answer)
    }

    fn open(&self, call: Call) -> Result<Opened<'_>, Error> {
        let mut open = lock(&self.open);
        if let Some(from) = &call.from
            && open.given_up.contains(&from.id)
        {
            return Err(given_up());
        }
        if open.calls.len() >= self.limits.calls {
            let error = Error::new(code::RATE_LIMITED, "too many calls at once");
            return Err(error.retryable());
        }
        let number = open.next;
        open.next += 1;
        open.calls.insert(number, call);
        self.activity.call_begins();
        Ok(Opened {
            shared: self,
            number,
        })
    }
}

fn given_up() -> Error {
    Error::new(code::CANCELLED, "nobody waits for the answer any more")
}

fn too_large(what: &str) -> Error {
    Error::new(code::TOO_LARGE, format!("{what} does not fit"))
}

struct Opened<'a> {
    shared: &'a Shared,
    number: u64,
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        lock(&self.shared.open).calls.remove(&self.number);
        self.shared.activity.call_ends();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Standard error, where a panic's message goes: into the plugin's log, a
/// line at a time. All its streams write the same line, so that a guest that
/// opens many holds no more than one.
#[derive(Clone)]
pub(super) struct Stderr(Arc<Lines>);

pub(super) fn stderr(log: Arc<Log>) -> Stderr {
    Stderr(Arc::new(Lines {
        log,
        line: Mutex::default(),
    }))
}

struct Lines {
    log: Arc<Log>,
    line: Mutex<Vec<u8>>,
}

impl IsTerminal for Stderr {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Stderr {
    /// Only WASI 0.3 asks for this one, and it is not linked.
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(tokio::io::sink())
    }

    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }
}

impl Lines {
    fn end(&self, line: &mut Vec<u8>) {
        if !line.trim_ascii().is_empty() {
            self.log.line_with(Level::Error, || {
                String::from_utf8_lossy(line.trim_ascii_end()).into_owned()
            });
        }
        line.clear();
    }
}

impl OutputStream for Stderr {
    fn write(&mut self, bytes: Bytes) -> Result<(), StreamError> {
        if bytes.len() > LINE {
            // The host takes these bytes in one by one.
            let error = format_err!("wrote more than it was permitted to");
            return Err(StreamError::Trap(error));
        }
        let mut line = lock(&self.0.line);
        for byte in bytes {
            if byte == b'\n' {
                self.0.end(&mut line);
            } else if line.len() < LINE {
                line.push(byte);
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StreamError> {
        Ok(())
    }

    fn check_write(&mut self) -> Result<usize, StreamError> {
        Ok(LINE)
    }
}

#[wasmtime_wasi::async_trait]
impl Pollable for Stderr {
    async fn ready(&mut self) {}
}

/// The guest's last words may lack the end of a line.
impl Drop for Lines {
    fn drop(&mut self) {
        let mut line = std::mem::take(&mut *lock(&self.line));
        self.end(&mut line);
    }
}

struct Io;

impl HasData for Io {
    type Data<'a> = &'a mut ResourceTable;
}

/// What std imports, and no sockets.
fn link_wasi(linker: &mut Linker<Ctx>) -> Result<()> {
    use wasmtime_wasi::cli::{WasiCli, WasiCliView as _};
    use wasmtime_wasi::clocks::{WasiClocks, WasiClocksView as _};
    use wasmtime_wasi::filesystem::{WasiFilesystem, WasiFilesystemView as _};
    use wasmtime_wasi::random::WasiRandom;

    let l = linker;
    wasi_io::error::add_to_linker::<_, Io>(l, |ctx| &mut ctx.table)?;
    wasi_io::poll::add_to_linker::<_, Io>(l, |ctx| &mut ctx.table)?;
    wasi_io::streams::add_to_linker::<_, Io>(l, |ctx| &mut ctx.table)?;
    clocks::wall_clock::add_to_linker::<_, WasiClocks>(l, Ctx::clocks)?;
    clocks::monotonic_clock::add_to_linker::<_, WasiClocks>(l, Ctx::clocks)?;
    random::random::add_to_linker::<_, WasiRandom>(l, |ctx| ctx.wasi.random())?;
    random::insecure::add_to_linker::<_, WasiRandom>(l, |ctx| ctx.wasi.random())?;
    random::insecure_seed::add_to_linker::<_, WasiRandom>(l, |ctx| ctx.wasi.random())?;
    cli::environment::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::exit::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::stdin::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::stdout::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::stderr::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::terminal_input::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::terminal_output::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::terminal_stdin::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::terminal_stdout::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    cli::terminal_stderr::add_to_linker::<_, WasiCli>(l, Ctx::cli)?;
    filesystem::preopens::add_to_linker::<_, WasiFilesystem>(l, Ctx::filesystem)?;
    filesystem::types::add_to_linker::<_, WasiFilesystem>(l, Ctx::filesystem)?;
    Ok(())
}
