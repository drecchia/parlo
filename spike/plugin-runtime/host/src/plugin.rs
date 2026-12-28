//! The plugin's world on the host's side: the kernel, the drafts, and the
//! little WASI that Rust's std needs.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use serde_json::{Value, json};
use wasmtime::component::{
    Component, Destination, HasData, Linker, LinkerInstance, Resource, ResourceTable, ResourceType,
    Source, StreamConsumer, StreamProducer, StreamReader, StreamResult, VecBuffer,
};
use wasmtime::{Result, Store, StoreContextMut, error::bail, error::format_err};
use wasmtime_wasi::p2::bindings::{cli, clocks, filesystem, random};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_io::bindings::wasi::io;

use crate::runtime::blame::Blame;
use crate::runtime::engine::Runtime;
use crate::runtime::imports;
use crate::runtime::instance::{Answer, Delivery, End, Instance};
use crate::runtime::limiter::{Budget, Held, Limiter};
use crate::runtime::turn::TurnClock;

pub const TICK: Duration = Duration::from_millis(50);
pub const TURN: Duration = Duration::from_secs(2);
pub const MEMORY: usize = 64 << 20;
const PER_CALL: usize = 16 << 20;
const HANDLES: usize = 4096;
/// Pieces a stream of the host holds, and the largest piece.
const PIECES: usize = 4;
const PIECE: usize = 64 << 10;

/// Which kernel the host pretends to have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Api {
    V0_1_0,
    V0_1_1,
}

/// What the drafts of one instance work on.
#[derive(Default)]
pub struct Services {
    pub blobs: HashMap<String, BlobSource>,
    pub open_blobs: Arc<AtomicUsize>,
    pub audio: Option<Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Vec<i16>>>>>,
    pub requests: Mutex<HashMap<String, Request>>,
}

#[derive(Clone)]
pub enum BlobSource {
    File(PathBuf),
    /// Its reads fail in the host, after a wait.
    Broken,
}

/// One request from outside, on its way through a plugin.
pub struct Request {
    pub input: Option<mpsc::Receiver<Vec<u8>>>,
    pub respond: Option<oneshot::Sender<Response>>,
}

pub struct Response {
    pub head: String,
    pub body: mpsc::Receiver<Vec<u8>>,
}

/// The two ends of a request: one for the plugin, one for whoever asked.
pub fn request() -> (Request, mpsc::Sender<Vec<u8>>, oneshot::Receiver<Response>) {
    let (input_tx, input) = mpsc::channel(PIECES);
    let (respond, response) = oneshot::channel();
    (
        Request {
            input: Some(input),
            respond: Some(respond),
        },
        input_tx,
        response,
    )
}

struct Ctx {
    wasi: WasiCtx,
    table: ResourceTable,
    limiter: Limiter,
    budget: Budget,
    offers: HashSet<&'static str>,
    services: Arc<Services>,
}

impl WasiView for Ctx {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

pub struct Plugin {
    instance: Instance,
    pub clock: Arc<TurnClock>,
    pub budget: Budget,
    stderr: MemoryOutputPipe,
    next: AtomicUsize,
}

impl Plugin {
    pub async fn start(
        runtime: &Arc<Runtime>,
        threads: &tokio::runtime::Handle,
        component: &Component,
        api: Api,
        services: Arc<Services>,
    ) -> Result<Self> {
        let mut linker = Linker::new(&runtime.engine);
        link_wasi(&mut linker)?;
        let offers = link_kernel(&mut linker, runtime, component, api)?;
        link_media(&mut linker)?;
        link_serve(&mut linker)?;
        link_calls(&mut linker)?;
        imports::trap_the_rest(&mut linker, component)?;

        let stderr = MemoryOutputPipe::new(PIECE);
        let budget = Budget::new(MEMORY);
        let mut table = ResourceTable::new();
        table.set_max_capacity(HANDLES);
        let ctx = Ctx {
            // Everything not named stays empty: no arguments, environment,
            // folders or network, a closed stdin, and nowhere for stdout.
            wasi: WasiCtx::builder().stderr(stderr.clone()).build(),
            table,
            limiter: Limiter::new(budget.clone()),
            budget: budget.clone(),
            offers,
            services,
        };
        let mut store = Store::new(&runtime.engine, ctx);
        store.limiter(|ctx| &mut ctx.limiter);
        store.set_hostcall_fuel(PER_CALL);
        let clock = TurnClock::install(&mut store, runtime, TURN);
        let blame = Blame::install(&mut store, &clock);
        let linked = linker.instantiate_async(&mut store, component).await?;
        let instance = Instance::start(threads, store, &linked, Arc::clone(&clock), blame)?;
        Ok(Self {
            instance,
            clock,
            budget,
            stderr,
            next: AtomicUsize::new(0),
        })
    }

    /// Delivers under an id of its own and reads the answer.
    pub async fn ask(&self, kind: &str, payload: Value) -> Result<Value, Failure> {
        let id = format!("{kind}-{}", self.next.fetch_add(1, Ordering::Relaxed));
        self.deliver(
            &id,
            kind,
            json!({ "id": id, "attempt": 0, "payload": payload }),
        )
        .await
    }

    pub async fn deliver(&self, id: &str, kind: &str, call: Value) -> Result<Value, Failure> {
        let delivery = Delivery {
            id: id.to_owned(),
            kind: kind.to_owned(),
            call: call.to_string(),
        };
        read(self.instance.deliver(delivery).await)
    }

    pub async fn ended(&self) -> End {
        self.instance.ended().await
    }

    pub fn log(&self) -> String {
        String::from_utf8_lossy(&self.stderr.contents()).into_owned()
    }
}

#[derive(Debug)]
pub enum Failure {
    /// The guest's own error.
    Refused(Value),
    Ended(End),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(error) => write!(f, "the guest answered {error}"),
            Self::Ended(end) => write!(f, "the instance ended: {end:?}"),
        }
    }
}

impl std::error::Error for Failure {}

fn read(answer: Answer) -> Result<Value, Failure> {
    let parse = |text: String| serde_json::from_str(&text).unwrap_or(Value::String(text));
    match answer {
        Ok(Ok(answer)) => Ok(parse(answer)),
        Ok(Err(error)) => Err(Failure::Refused(parse(error))),
        Err(end) => Err(Failure::Ended(end)),
    }
}

fn error(code: &str, message: impl std::fmt::Display) -> String {
    json!({ "code": code, "message": message.to_string(), "retryable": false }).to_string()
}

struct Io;

impl HasData for Io {
    type Data<'a> = &'a mut ResourceTable;
}

/// What std imports, and no sockets: a guest that asks for one traps.
fn link_wasi(linker: &mut Linker<Ctx>) -> Result<()> {
    use wasmtime_wasi::cli::{WasiCli, WasiCliView as _};
    use wasmtime_wasi::clocks::{WasiClocks, WasiClocksView as _};
    use wasmtime_wasi::filesystem::{WasiFilesystem, WasiFilesystemView as _};
    use wasmtime_wasi::random::WasiRandom;

    let l = linker;
    io::error::add_to_linker::<_, Io>(l, |ctx| &mut ctx.table)?;
    io::poll::add_to_linker::<_, Io>(l, |ctx| &mut ctx.table)?;
    io::streams::add_to_linker::<_, Io>(l, |ctx| &mut ctx.table)?;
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

/// Defines the kernel under each version the component imports it by, and
/// returns what `host.has` answers for.
fn link_kernel(
    linker: &mut Linker<Ctx>,
    runtime: &Runtime,
    component: &Component,
    api: Api,
) -> Result<HashSet<&'static str>> {
    let mut offers = HashSet::from([
        "host.has",
        "host.sleep",
        "media.blob",
        "serve.input",
        "serve.respond",
        "calls.next-frames",
    ]);
    for name in imports::wanted(&runtime.engine, component, "parlo:plugin/host", (0, 1)) {
        link_host(&mut linker.instance(&name)?, api)?;
    }
    if api >= Api::V0_1_1 {
        offers.extend(["host.now", "labels.count"]);
        for name in imports::wanted(&runtime.engine, component, "parlo:plugin/labels", (0, 1)) {
            linker
                .instance(&name)?
                .func_wrap_concurrent("count", |_, ()| Box::pin(async { Ok((3u32,)) }))?;
        }
    }
    Ok(offers)
}

fn link_host(host: &mut LinkerInstance<'_, Ctx>, api: Api) -> Result<()> {
    host.func_wrap("has", |store: StoreContextMut<Ctx>, (name,): (String,)| {
        Ok((store.data().offers.contains(name.as_str()),))
    })?;
    host.func_wrap_concurrent("sleep", |_, (ms,): (u32,)| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(ms.into())).await;
            Ok(())
        })
    })?;
    if api >= Api::V0_1_1 {
        host.func_wrap("now", |_: StoreContextMut<Ctx>, ()| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            Ok((u64::try_from(now.as_millis()).unwrap_or(u64::MAX),))
        })?;
    }
    Ok(())
}

/// A blob a guest has open. The count is how a measurement sees its `Drop`.
struct Blob {
    source: Arc<BlobFile>,
    open: Arc<AtomicUsize>,
}

enum BlobFile {
    File { file: File, size: u64 },
    Broken,
}

impl Drop for Blob {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::SeqCst);
    }
}

fn link_media(linker: &mut Linker<Ctx>) -> Result<()> {
    let mut media = linker.instance("parlo:draft-media/media@0.0.1")?;
    media.resource("blob", ResourceType::host::<Blob>(), |mut store, rep| {
        store
            .data_mut()
            .table
            .delete(Resource::<Blob>::new_own(rep))?;
        Ok(())
    })?;
    media.func_wrap(
        "[static]blob.open",
        |mut store: StoreContextMut<Ctx>, (id,): (String,)| {
            Ok((store.data_mut().open_blob(&id)?,))
        },
    )?;
    media.func_wrap(
        "[method]blob.size",
        |store: StoreContextMut<Ctx>, (blob,)| {
            let blob: &Blob = store.data().table.get(&blob)?;
            Ok((match &*blob.source {
                BlobFile::File { size, .. } => *size,
                // Not empty, or nobody would read it.
                BlobFile::Broken => 1,
            },))
        },
    )?;
    media.func_wrap_concurrent(
        "[method]blob.read",
        |store, (blob, offset, len): (Resource<Blob>, u64, u32)| {
            let opened = store.with(|mut access| {
                let ctx = access.get();
                Ok::<_, wasmtime::Error>((
                    Arc::clone(&ctx.table.get(&blob)?.source),
                    ctx.budget.clone(),
                ))
            });
            Box::pin(async move {
                let (source, budget) = opened?;
                Ok((read_blob(source, &budget, offset, len as usize).await?,))
            })
        },
    )?;
    Ok(())
}

impl Ctx {
    /// The outer error traps, the inner one is the guest's to handle.
    fn open_blob(&mut self, id: &str) -> Result<Result<Resource<Blob>, String>> {
        let source = match self.services.blobs.get(id) {
            None => return Ok(Err(error("gone", "no such blob"))),
            Some(BlobSource::Broken) => BlobFile::Broken,
            Some(BlobSource::File(path)) => {
                let opened = File::open(path).and_then(|file| Ok((file.metadata()?.len(), file)));
                match opened {
                    Ok((size, file)) => BlobFile::File { file, size },
                    Err(cause) => return Ok(Err(error("failed", cause.kind()))),
                }
            }
        };
        let open = Arc::clone(&self.services.open_blobs);
        open.fetch_add(1, Ordering::SeqCst);
        Ok(Ok(self.table.push(Blob {
            source: Arc::new(source),
            open,
        })?))
    }
}

async fn read_blob(
    source: Arc<BlobFile>,
    budget: &Budget,
    offset: u64,
    len: usize,
) -> Result<Result<Vec<u8>, String>> {
    let BlobFile::File { size, .. } = &*source else {
        tokio::time::sleep(TICK).await;
        bail!("the host failed on request");
    };
    let left = usize::try_from(size.saturating_sub(offset)).unwrap_or(usize::MAX);
    let len = len.min(left);
    if len > PER_CALL {
        return Ok(Err(error(
            "too-large",
            format_args!("{len} bytes in one call"),
        )));
    }
    let Ok(held) = budget.hand_over(len) else {
        return Ok(Err(error(
            "too-large",
            format_args!("no room for {len} bytes"),
        )));
    };
    let read = tokio::task::spawn_blocking(move || {
        let BlobFile::File { file, .. } = &*source else {
            return Ok(Vec::new());
        };
        let mut bytes = vec![0; len];
        read_at(file, &mut bytes, offset).map(|()| bytes)
    });
    let bytes = read.await?;
    drop(held);
    Ok(bytes.map_err(|cause| error("failed", cause.kind())))
}

#[cfg(unix)]
fn read_at(file: &File, bytes: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, offset)
}

#[cfg(windows)]
fn read_at(file: &File, mut bytes: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let read = std::os::windows::fs::FileExt::seek_read(file, bytes, offset)?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        offset += read as u64;
        bytes = &mut bytes[read..];
    }
    Ok(())
}

fn link_serve(linker: &mut Linker<Ctx>) -> Result<()> {
    let mut serve = linker.instance("parlo:draft-serve/serve@0.0.1")?;
    serve.func_wrap_concurrent("input", |store, (id,): (String,)| {
        let input = store.with(|mut access| {
            let ctx = access.get();
            let input = ctx.take(&id, |request| request.input.take());
            let input = input.ok_or_else(|| format_err!("no input for this call"))?;
            let held = ctx.budget.hold(PIECES * PIECE);
            let held = held.map_err(|_| format_err!("no room for the input"))?;
            StreamReader::new(&mut access, BytesOut { input, _held: held })
        });
        Box::pin(async move { Ok((input?,)) })
    })?;
    serve.func_wrap_concurrent(
        "respond",
        |store, (id, head, body): (String, String, StreamReader<u8>)| {
            let started = store.with(|mut access| {
                let ctx = access.get();
                let respond = ctx.take(&id, |request| request.respond.take());
                let respond = respond.ok_or_else(|| format_err!("this call was answered"))?;
                let held = ctx.budget.hold(PIECES * PIECE);
                let held = held.map_err(|_| format_err!("no room for the answer"))?;
                let (body_tx, body_rx) = mpsc::channel(PIECES);
                let (done_tx, done) = oneshot::channel();
                let gone = respond
                    .send(Response {
                        head,
                        body: body_rx,
                    })
                    .is_err();
                let sink = BytesIn {
                    body: body_tx,
                    _held: held,
                    _done: done_tx,
                };
                body.pipe(&mut access, sink)?;
                Ok::<_, wasmtime::Error>((gone, done))
            });
            Box::pin(async move {
                let (gone, done) = started?;
                // Resolves when the sink is dropped: the body is over.
                let _ = done.await;
                Ok((if gone {
                    Err(error("gone", "nobody is waiting"))
                } else {
                    Ok(())
                },))
            })
        },
    )?;
    Ok(())
}

impl Ctx {
    /// `None` when there is no such call, or what is asked for was taken.
    fn take<R>(&self, id: &str, part: fn(&mut Request) -> Option<R>) -> Option<R> {
        let mut requests = self
            .services
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        part(requests.get_mut(id)?)
    }
}

/// From the host's channel into the guest.
struct BytesOut {
    input: mpsc::Receiver<Vec<u8>>,
    _held: Held,
}

impl StreamProducer<Ctx> for BytesOut {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, Ctx>,
        mut destination: Destination<'a, u8, VecBuffer<u8>>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        if destination.remaining(&mut store)? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        match self.input.poll_next_unpin(cx) {
            Poll::Ready(Some(piece)) if piece.is_empty() => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(Some(piece)) => {
                destination.set_buffer(piece.into());
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// From the guest into the host's channel, at the reader's pace.
struct BytesIn {
    body: mpsc::Sender<Vec<u8>>,
    _held: Held,
    _done: oneshot::Sender<()>,
}

impl StreamConsumer<Ctx> for BytesIn {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<Ctx>,
        source: Source<'_, u8>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        match self.body.poll_ready(cx) {
            Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(_)) => return Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Ready(Ok(())) => {}
        }
        let mut source = source.as_direct(store);
        let bytes = source.remaining()?;
        let piece = bytes[..bytes.len().min(PIECE)].to_vec();
        if piece.is_empty() {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        source.mark_read(piece.len());
        let sent = self.body.start_send(piece).is_ok();
        Poll::Ready(Ok(if sent {
            StreamResult::Completed
        } else {
            StreamResult::Dropped
        }))
    }
}

fn link_calls(linker: &mut Linker<Ctx>) -> Result<()> {
    let mut calls = linker.instance("parlo:draft-calls/calls@0.0.1")?;
    calls.func_wrap_concurrent("next-frames", |store, (max,): (u32,)| {
        let audio = store.with(|mut access| access.get().services.audio.clone());
        Box::pin(async move {
            let mut frames = Vec::new();
            if let Some(audio) = audio {
                audio
                    .lock()
                    .await
                    .recv_many(&mut frames, max.clamp(1, 64) as usize)
                    .await;
            }
            Ok((frames,))
        })
    })
}
