//! Runs the logic of `mcp-core`: makes the calls it asks for, each in a task of
//! its own, and hands the answers back.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_channel::{mpsc, oneshot};
use mcp_core::{HostCall, Output, Plugin as Core};
use parlo_plugin::types::{
    Accounts, CliEnd, CliRun, Error, HttpRequest, HttpResponse, Ready, code,
};
use parlo_plugin::{
    Delivery, Level, Plugin, chats, files, info, legacy, log, manage, messages, outbox, read_all,
    read_some, serve, sleep, spawn, store, stream,
};
use serde_json::{Value, json};

struct Mcp;
parlo_plugin::export!(Mcp);

/// The listener's `body-max`.
const LARGEST_BODY: usize = 1 << 20;
/// Of standard input, at once.
const PIECE: usize = 64 << 10;

type Answer = Result<Value, Error>;

thread_local! {
    static CORE: RefCell<Core> = RefCell::new(Core::new(now));
    /// Handlers waiting for their delivery's result, by its id.
    static WAITING: RefCell<HashMap<String, oneshot::Sender<Answer>>> = RefCell::default();
    /// What is written to the standard output of a run, by its delivery.
    static LINES: RefCell<HashMap<String, mpsc::UnboundedSender<String>>> = RefCell::default();
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as i64)
}

impl Plugin for Mcp {
    async fn ready(delivery: Delivery, ready: Ready) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| core.ready(id, ready));
        done.await.map(drop)
    }

    async fn http(delivery: Delivery, request: HttpRequest) -> Result<HttpResponse, Error> {
        let _open = Open(delivery.id.clone());
        let answer = deliver(delivery.id, |core, id| core.http(id, request)).await;
        serde_json::from_value(answer?).map_err(no_answer)
    }

    async fn cli(delivery: Delivery, run: CliRun) -> Result<CliEnd, Error> {
        let id = delivery.id;
        let _open = Open(id.clone());
        let mut input = serve::input(&id).await?;
        let (mut writer, output) = stream();
        let (lines, mut written) = mpsc::unbounded::<String>();
        LINES.with_borrow_mut(|all| all.insert(id.clone(), lines));
        spawn(async move {
            while let Ok(line) = written.recv().await {
                // What is left over means that nobody reads any more.
                if !writer.write_all(line.into_bytes()).await.is_empty() {
                    break;
                }
            }
        });
        let (all_written, last) = oneshot::channel();
        let responded = id.clone();
        spawn(async move {
            let _ = all_written.send(serve::respond(&responded, output).await);
        });
        let end = deliver(id.clone(), |core, id| core.cli(id, run));
        let read_from = id.clone();
        spawn(async move {
            while let Some(piece) = read_some(&mut input, PIECE).await {
                follow(CORE.with_borrow_mut(|core| core.input(&read_from, &piece)));
            }
            follow(CORE.with_borrow_mut(|core| core.input_ended(&read_from)));
        });
        let end = serde_json::from_value(end.await?).map_err(no_answer);
        // The last lines have to be out before the run is over. Whether anyone
        // read them does not change how it went.
        LINES.with_borrow_mut(|all| all.remove(&id));
        let _ = last.await;
        end
    }
}

/// A delivery whose handler has not ended. The host drops the handler when the
/// client leaves.
struct Open(String);

impl Drop for Open {
    fn drop(&mut self) {
        LINES.with_borrow_mut(|all| all.remove(&self.0));
        follow(CORE.with_borrow_mut(|core| core.abandoned(&self.0)));
    }
}

fn no_answer(_: serde_json::Error) -> Error {
    Error::new(code::FAILED, "the answer was not one")
}

fn deliver(
    id: String,
    step: impl FnOnce(&mut Core, String) -> Vec<Output>,
) -> impl Future<Output = Answer> {
    let (sender, result) = oneshot::channel();
    WAITING.with_borrow_mut(|waiting| waiting.insert(id.clone(), sender));
    follow(CORE.with_borrow_mut(|core| step(core, id)));
    async move {
        result
            .await
            .unwrap_or_else(|_| Err(Error::new(code::FAILED, "the delivery was dropped")))
    }
}

fn follow(outputs: Vec<Output>) {
    for output in outputs {
        match output {
            Output::Call { id, call } => spawn(async move {
                let answer = perform(*call).await;
                follow(CORE.with_borrow_mut(|core| core.answer(id, answer)));
            }),
            Output::Line { delivery, mut line } => {
                line.push('\n');
                LINES.with_borrow(|all| {
                    if let Some(lines) = all.get(&delivery) {
                        // Refused only once nobody reads any more.
                        let _ = lines.unbounded_send(line);
                    }
                });
            }
            Output::Done { delivery, result } => {
                let waiting = WAITING.with_borrow_mut(|waiting| waiting.remove(&delivery));
                if let Some(sender) = waiting {
                    // The host may have given up on that handler.
                    let _ = sender.send(result);
                }
            }
        }
    }
}

async fn body(delivery: &str) -> Answer {
    let body = read_all(serve::input(delivery).await?, LARGEST_BODY).await?;
    let text = String::from_utf8(body);
    text.map(Value::String)
        .map_err(|_| Error::new(code::INVALID_PARAMS, "the body is not a text"))
}

async fn perform(call: HostCall) -> Answer {
    let nothing = |()| Value::Null;
    match call {
        HostCall::Sleep(time) => sleep(Duration::from_millis(time.ms)).await.map(nothing),
        HostCall::Log(text) => {
            log(Level::Info, &text);
            Ok(Value::Null)
        }
        HostCall::Info => info().await.map(|info| json!(info)),
        HostCall::Body(delivery) => body(&delivery).await,
        HostCall::StoreSetting(setting) => store::setting(&setting)
            .await
            .map(Option::unwrap_or_default),
        HostCall::ChatsAccounts => chats::accounts()
            .await
            .map(|accounts| json!(Accounts { accounts })),
        HostCall::ChatsList(asked) => chats::list(&asked).await.map(|page| json!(page)),
        HostCall::ChatsGet(chat) => chats::get(&chat).await.map(|chat| json!(chat)),
        HostCall::ChatsContact(asked) => chats::contact(&asked).await.map(|found| json!(found)),
        HostCall::ChatsLookupPhone(asked) => {
            chats::lookup_phone(&asked).await.map(|found| json!(found))
        }
        HostCall::MessagesQuery(asked) => messages::query(&asked).await.map(|page| json!(page)),
        HostCall::FilesOpen(asked) => files::open(&asked).await.map(|file| json!(file)),
        HostCall::OutboxSend(request) => outbox::send(&request).await.map(|ticket| json!(ticket)),
        HostCall::OutboxStatus(asked) => outbox::sent(&asked).await.map(|ticket| json!(ticket)),
        HostCall::OutboxWithdraw(asked) => outbox::withdraw(&asked).await.map(|taken| json!(taken)),
        HostCall::ManageMarkRead(asked) => manage::mark_read(&asked).await.map(|left| json!(left)),
        HostCall::LegacyFinish(end) => legacy::finish(end.skipped).await.map(nothing),
    }
}
