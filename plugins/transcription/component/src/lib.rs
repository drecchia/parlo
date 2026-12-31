//! Runs the state machine of `remote-transcription-core`: makes the calls it
//! asks for, each in a task of its own, and hands the answers back.

use std::cell::RefCell;
use std::collections::HashMap;

use futures_channel::oneshot;
use parlo_plugin::types::{Accounts, Error, Event, Ready, UiAction, code};
use parlo_plugin::{Delivery, Level, Plugin, chats, legacy, llm, log, media, spawn, store, ui};
use remote_transcription_core::{HostCall, Output, Plugin as Core};
use serde_json::{Value, json};

struct RemoteTranscription;
parlo_plugin::export!(RemoteTranscription);

type Waiter = oneshot::Sender<Result<(), Error>>;

thread_local! {
    static CORE: RefCell<Core> = RefCell::default();
    /// Handlers waiting for their delivery's result, by its id. A repeated
    /// delivery may wait beside the first.
    static WAITING: RefCell<HashMap<String, Vec<Waiter>>> = RefCell::default();
}

impl Plugin for RemoteTranscription {
    async fn ready(delivery: Delivery, ready: Ready) -> Result<(), Error> {
        deliver(delivery.id, |core, id| core.ready(id, ready)).await
    }

    async fn event(delivery: Delivery, event: Event) -> Result<(), Error> {
        deliver(delivery.id, |core, id| core.event(id, event)).await
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        deliver(delivery.id, |core, id| core.ui_action(id, action)).await
    }
}

async fn deliver(
    id: String,
    step: impl FnOnce(&mut Core, String) -> Vec<Output>,
) -> Result<(), Error> {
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

async fn perform(call: HostCall) -> Result<Value, Error> {
    match call {
        HostCall::EnsureLocal(request) => media::ensure_local(&request)
            .await
            .map(|local| json!(local)),
        HostCall::Transcribe(request) => llm::transcribe(&request)
            .await
            .map(|transcript| json!(transcript)),
        HostCall::Accounts => chats::accounts()
            .await
            .map(|accounts| json!(Accounts { accounts })),
        HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
        HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
        HostCall::StoreBatch(ops) => store::batch(ops).await.map(|()| Value::Null),
        HostCall::StoreSetting(setting) => store::setting(&setting)
            .await
            .map(Option::unwrap_or_default),
        HostCall::UiSet(tree) => ui::set(&tree).await.map(|()| Value::Null),
        HostCall::LegacyRead(request) => legacy::read(&request).await.map(|rows| json!(rows)),
        HostCall::LegacyFinish(done) => legacy::finish(done.skipped).await.map(|()| Value::Null),
        HostCall::Log(text) => {
            log(Level::Warn, &text);
            Ok(Value::Null)
        }
    }
}
