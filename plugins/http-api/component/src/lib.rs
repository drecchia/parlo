//! Runs the logic of `http-api-core`: makes the calls it asks for, each in a
//! task of its own, and hands the answers back.
//!
//! Parlo ends the calls of a request whose client left, and tells whose a call
//! is by the delivery whose task makes it. An answer to one delivery may let
//! another go on, so what the logic asks for goes back to the tasks of the
//! delivery it is for.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use http_api_core::{Env, HostCall, Output, Plugin as Core, Reply};
use parlo_plugin::types::{Accounts, Error, Event, HttpRequest, HttpResponse, Ready, code};
use parlo_plugin::{
    Bytes, BytesWriter, Delivery, Level, Plugin, chats, info, legacy, log, media, outbox,
    read_some, serve, spawn, store, stream,
};
use serde_json::{Value, json};

struct HttpApi;
parlo_plugin::export!(HttpApi);

type Answer = Result<Value, Error>;

/// Read at once from a request, which is also what the host reads ahead.
const PIECE: usize = 64 << 10;

struct Open {
    /// Who waits for the result; a repeated delivery beside the first.
    waiting: Vec<oneshot::Sender<Answer>>,
    calls: mpsc::UnboundedSender<Job>,
}

/// A call to make, and the end of a file's bytes that the host reads.
struct Job {
    id: u64,
    call: HostCall,
    file: Option<Bytes>,
}

/// The body of a request. Taken out while it is read: one call at a time.
type Body = Rc<RefCell<Option<Bytes>>>;

thread_local! {
    static CORE: RefCell<Core> = RefCell::new(Core::new(Env { now, random }));
    static OPEN: RefCell<HashMap<String, Open>> = RefCell::default();
    /// Files on their way to the host.
    static FILES: RefCell<HashMap<u64, BytesWriter>> = RefCell::default();
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as i64)
}

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("Parlo gives random numbers");
    bytes
}

impl Plugin for HttpApi {
    async fn ready(delivery: Delivery, ready: Ready) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| core.ready(id, ready));
        done.await.map(drop)
    }

    async fn event(delivery: Delivery, event: Event) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| core.event(id, event));
        done.await.map(drop)
    }

    async fn http(delivery: Delivery, request: HttpRequest) -> Result<HttpResponse, Error> {
        let answer = deliver(delivery.id, |core, id| core.http(id, request)).await?;
        serde_json::from_value(answer)
            .map_err(|_| Error::new(code::FAILED, "the answer was not one"))
    }
}

async fn deliver(id: String, step: impl FnOnce(&mut Core, String) -> Vec<Output>) -> Answer {
    let (sender, result) = oneshot::channel();
    let first = OPEN.with_borrow_mut(|open| {
        if let Some(open) = open.get_mut(&id) {
            open.waiting.push(sender);
            return None;
        }
        let (calls, asked) = mpsc::unbounded();
        let waiting = vec![sender];
        open.insert(id.clone(), Open { waiting, calls });
        Some(asked)
    });
    if let Some(asked) = first {
        // It goes on after the answer, and after the client left.
        spawn(make(asked));
    }
    follow(CORE.with_borrow_mut(|core| step(core, id)));
    result
        .await
        .unwrap_or_else(|_| Err(Error::new(code::FAILED, "the delivery was dropped")))
}

/// Makes the calls of one delivery, from a task of its own.
async fn make(mut asked: mpsc::UnboundedReceiver<Job>) {
    let body = Body::default();
    while let Some(Job { id, call, file }) = asked.next().await {
        let body = Rc::clone(&body);
        spawn(async move {
            let answer = perform(call, file, &body).await;
            follow(CORE.with_borrow_mut(|core| core.answer(id, answer)));
        });
    }
}

fn follow(outputs: Vec<Output>) {
    OPEN.with_borrow_mut(|open| {
        for output in outputs {
            match output {
                Output::Call { delivery, id, call } => {
                    // Here, so that the first bytes find it.
                    let file = match &*call {
                        HostCall::MediaCreate { file, .. } => {
                            let (writer, bytes) = stream();
                            FILES.with_borrow_mut(|files| files.insert(*file, writer));
                            Some(bytes)
                        }
                        _ => None,
                    };
                    let call = *call;
                    if let Some(of) = open.get(&delivery) {
                        // Its receiver lives as long as this sender.
                        let _ = of.calls.unbounded_send(Job { id, call, file });
                    }
                }
                Output::Done { delivery, result } => {
                    let of = open.get_mut(&delivery);
                    for sender in of.into_iter().flat_map(|of| of.waiting.drain(..)) {
                        // The host may have given up on that handler.
                        let _ = sender.send(result.clone());
                    }
                }
                Output::Over { delivery } => {
                    open.remove(&delivery);
                }
            }
        }
    });
}

async fn perform(call: HostCall, file: Option<Bytes>, body: &Body) -> Result<Reply, Error> {
    let nothing = |()| Value::Null;
    let answer = match call {
        HostCall::Accounts => chats::accounts()
            .await
            .map(|accounts| json!(Accounts { accounts })),
        HostCall::LegacyFinish { skipped } => legacy::finish(skipped).await.map(nothing),
        HostCall::LegacyRead(request) => legacy::read(&request).await.map(|rows| json!(rows)),
        HostCall::Log(text) => {
            log(Level::Info, &text);
            Ok(Value::Null)
        }
        HostCall::LookupPhone(request) => chats::lookup_phone(&request)
            .await
            .map(|found| json!(found)),
        HostCall::MediaCreate { blob, .. } => match file {
            Some(bytes) => media::create(&blob, bytes).await.map(|made| json!(made)),
            None => Err(Error::new(code::FAILED, "a file without its bytes")),
        },
        HostCall::WriteFile { file, bytes } => write(file, bytes).await.map(nothing),
        HostCall::EndFile { file } => {
            FILES.with_borrow_mut(|files| files.remove(&file));
            Ok(Value::Null)
        }
        HostCall::OutboxSend(request) => outbox::send(&request).await.map(|ticket| json!(ticket)),
        HostCall::OutboxStatus(request) => outbox::sent(&request).await.map(|ticket| json!(ticket)),
        HostCall::OutboxWithdraw(request) => {
            outbox::withdraw(&request).await.map(|taken| json!(taken))
        }
        HostCall::ReadBody { cause } => return read(&cause, body).await.map(Reply::Bytes),
        HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
        HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
        HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
        HostCall::StoreSetting(setting) => store::setting(&setting)
            .await
            .map(Option::unwrap_or_default),
        HostCall::Version => info().await.map(|info| json!(info.version)),
    };
    answer.map(Reply::Json)
}

async fn write(file: u64, bytes: Vec<u8>) -> Result<(), Error> {
    let gone = || Error::new(code::CANCELLED, "nobody reads this file");
    let writer = FILES.with_borrow_mut(|files| files.remove(&file));
    let mut writer = writer.ok_or_else(gone)?;
    // What the host did not read comes back: `media.create` says why.
    if !writer.write_all(bytes).await.is_empty() {
        return Err(gone());
    }
    FILES.with_borrow_mut(|files| files.insert(file, writer));
    Ok(())
}

async fn read(cause: &str, body: &Body) -> Result<Vec<u8>, Error> {
    let taken = body.borrow_mut().take();
    let mut bytes = match taken {
        Some(bytes) => bytes,
        None => serve::input(cause).await?,
    };
    let piece = read_some(&mut bytes, PIECE).await;
    body.replace(Some(bytes));
    Ok(piece.unwrap_or_default())
}
