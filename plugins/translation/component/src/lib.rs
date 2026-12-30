//! Runs the logic of `translation-core`: makes the calls it asks for, each in
//! a task of its own, and hands the answers back.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use futures_channel::oneshot;
use parlo_plugin::types::{Error, Event, Hook, Messages, Needed, Ready, UiAction, Verdict, code};
use parlo_plugin::{
    Delivery, Level, Plugin, info, legacy, llm, log, messages, outbox, sleep, spawn,
};
use parlo_plugin::{store, ui};
use serde_json::{Value, json};
use translation_core::{HostCall, Output, Plugin as Core};

struct Translation;
parlo_plugin::export!(Translation);

type Answer = Result<Value, Error>;

thread_local! {
    static CORE: RefCell<Core> = RefCell::default();
    /// Handlers waiting for their delivery's result, by its id. A repeated
    /// delivery may wait beside the first.
    static WAITING: RefCell<HashMap<String, Vec<oneshot::Sender<Answer>>>> = RefCell::default();
}

impl Plugin for Translation {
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

    async fn ui_needed(delivery: Delivery, needed: Needed) -> Result<(), Error> {
        let done = deliver(delivery.id, |core, id| core.ui_needed(id, needed));
        done.await.map(drop)
    }

    async fn transform(delivery: Delivery, hook: Hook) -> Result<Verdict, Error> {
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
                let answer = perform(call).await;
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
        HostCall::Info => info().await.map(|info| json!(info)),
        HostCall::Sleep(time) => sleep(Duration::from_millis(time.ms)).await.map(nothing),
        HostCall::Log(text) => {
            log(Level::Info, &text);
            Ok(Value::Null)
        }
        HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
        HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
        HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
        HostCall::StoreSetting(setting) => store::setting(&setting)
            .await
            .map(Option::unwrap_or_default),
        HostCall::StoreSetSetting(request) => store::set_setting(&request).await.map(nothing),
        HostCall::MessagesRead(request) => messages::read(request.messages)
            .await
            .map(|messages| json!(Messages { messages })),
        HostCall::LlmChat(request) => llm::chat(&request).await.map(|answer| json!(answer)),
        HostCall::OutboxStatus(request) => outbox::status(&request.ticket)
            .await
            .map(|ticket| json!(ticket)),
        HostCall::OutboxResolve(request) => outbox::resolve(&request).await.map(nothing),
        HostCall::OutboxRestore(request) => outbox::restore(&request).await.map(nothing),
        HostCall::UiSet(tree) => ui::set(&tree).await.map(nothing),
        HostCall::UiRefresh(request) => ui::refresh(&request).await.map(nothing),
        HostCall::UiToast(toast) => ui::toast(&toast).await.map(nothing),
        HostCall::LegacyRead(request) => legacy::read(&request).await.map(|rows| json!(rows)),
        HostCall::LegacyFinish(done) => legacy::finish(done.skipped).await.map(nothing),
    }
}
