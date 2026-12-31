//! Runs the logic of `external-tools-core`: makes the calls it asks for, each
//! in a task of its own, and hands the answers back.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use external_tools_core::{HostCall, NO_COPY, Output, Plugin as Core};
use futures_channel::oneshot;
use parlo_plugin::types::draft::option;
use parlo_plugin::types::{
    Accounts, Error, Event, ForwardConfirmed, GivenFile, Hook, Interception, Messages, Ready,
    UiAction, code,
};
use parlo_plugin::{
    Delivery, Level, Plugin, chats, composer, has, http, legacy, log, media, messages, outbox,
    process, sleep, spawn, store, ui,
};
use serde_json::{Value, json};

struct ExternalTools;
parlo_plugin::export!(ExternalTools);

type Answer = Result<Value, Error>;

thread_local! {
    static CORE: RefCell<Core> = RefCell::new(Core::new(now));
    /// Handlers waiting for their delivery's result, by its id. A repeated
    /// delivery may wait beside the first.
    static WAITING: RefCell<HashMap<String, Vec<oneshot::Sender<Answer>>>> = RefCell::default();
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as i64)
}

impl Plugin for ExternalTools {
    async fn ready(delivery: Delivery, ready: Ready) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| core.ready(id, ready));
        done.await.map(drop)
    }

    async fn event(delivery: Delivery, event: Event) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| core.event(id, event));
        done.await.map(drop)
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| core.ui_action(id, action));
        done.await.map(drop)
    }

    async fn forward_confirmed(
        delivery: Delivery,
        confirmed: ForwardConfirmed,
    ) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| {
            core.forward_confirmed(id, confirmed)
        });
        done.await.map(drop)
    }

    async fn intercept(delivery: Delivery, hook: Hook) -> Result<Interception, Error> {
        let verdict = deliver(delivery.id, |core, id| core.hook(id, hook)).await?;
        serde_json::from_value(verdict)
            .map_err(|_| Error::new(code::FAILED, "the verdict was not one"))
    }
}

async fn deliver(id: String, step: impl FnOnce(&mut Core, String) -> Vec<Output>) -> Answer {
    let (sender, result) = oneshot::channel();
    WAITING.with_borrow_mut(|waiting| waiting.entry(id.clone()).or_default().push(sender));
    follow(CORE.with_borrow_mut(|core| step(core, id)));
    result
        .await
        .unwrap_or_else(|_| Err(Error::new(code::FAILED, "the delivery was dropped")))
}

fn follow(outputs: Vec<Output>) {
    for output in outputs {
        match output {
            Output::Call { id, call } => spawn(async move {
                let answer = perform(*call).await;
                follow(CORE.with_borrow_mut(|core| core.answer(id, answer)));
            }),
            Output::Done { delivery, result } => {
                let waiting = WAITING.with_borrow_mut(|waiting| waiting.remove(&delivery));
                for sender in waiting.into_iter().flatten() {
                    // The host may have given up on that handler.
                    let _ = sender.send(result.clone());
                }
            }
        }
    }
}

async fn perform(call: HostCall) -> Answer {
    let nothing = |()| Value::Null;
    match call {
        HostCall::Sleep(time) => sleep(Duration::from_millis(time.ms)).await.map(nothing),
        HostCall::Log(text) => {
            log(Level::Info, &text);
            Ok(Value::Null)
        }
        HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
        HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
        HostCall::StoreShared(query) => store::shared(&query).await.map(|page| json!(page)),
        HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
        HostCall::StoreSetting(setting) => store::setting(&setting)
            .await
            .map(Option::unwrap_or_default),
        HostCall::MessagesRead(request) => {
            let messages = if request.copy && !has(option::COPY) {
                Err(Error::new(NO_COPY, "this Parlo has no `copy`"))
            } else if request.copy {
                messages::read_to_copy(request.messages).await
            } else {
                messages::read(request.messages).await
            };
            messages.map(|messages| json!(Messages { messages }))
        }
        HostCall::MediaEnsureLocal(request) => media::ensure_local(&request)
            .await
            .map(|local| json!(local)),
        HostCall::ChatsGet(chat) => chats::get(&chat).await.map(|chat| json!(chat)),
        HostCall::ChatsAccounts => chats::accounts()
            .await
            .map(|accounts| json!(Accounts { accounts })),
        HostCall::HttpFetch(request) => http::fetch(&request).await.map(|answer| json!(answer)),
        HostCall::ProcessRun(request) => process::run(&request).await.map(|ran| json!(ran)),
        HostCall::ProcessFile(request) => process::file(&request)
            .await
            .map(|path| json!(GivenFile { path })),
        HostCall::OutboxSend(request) => outbox::send(&request).await.map(|ticket| json!(ticket)),
        HostCall::OutboxStatus(request) => outbox::sent(&request).await.map(|ticket| json!(ticket)),
        HostCall::OutboxWithdraw(request) => {
            outbox::withdraw(&request).await.map(|taken| json!(taken))
        }
        HostCall::ComposerCompareAndSet(request) => {
            composer::compare_and_set(&request).await.map(nothing)
        }
        HostCall::UiSet(tree) => ui::set(&tree).await.map(nothing),
        HostCall::UiToast(toast) => ui::toast(&toast).await.map(nothing),
        HostCall::UiCopy(request) => ui::copy(&request).await.map(nothing),
        HostCall::LegacyRead(request) => legacy::read(&request).await.map(|rows| json!(rows)),
        HostCall::LegacyFinish(end) => legacy::finish(end.skipped).await.map(nothing),
    }
}
