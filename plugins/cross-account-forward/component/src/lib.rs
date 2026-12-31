//! Runs the logic of `cross-account-forward-core`: makes the calls it asks
//! for, each in a task of its own, and hands the answers back.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use cross_account_forward_core::{HostCall, Output, Plugin as Core};
use futures_channel::oneshot;
use parlo_plugin::types::{Accounts, Error, Event, ForwardConfirmed, Messages, Ready, code};
use parlo_plugin::{Delivery, Level, Plugin, chats, log, media, messages, outbox, sleep, spawn};
use parlo_plugin::{store, ui};
use serde_json::{Value, json};

struct CrossAccountForward;
parlo_plugin::export!(CrossAccountForward);

type Done = Result<(), Error>;

thread_local! {
    static CORE: RefCell<Core> = RefCell::default();
    /// Handlers waiting for their delivery's result, by its id. A repeated
    /// delivery may wait beside the first.
    static WAITING: RefCell<HashMap<String, Vec<oneshot::Sender<Done>>>> = RefCell::default();
}

impl Plugin for CrossAccountForward {
    async fn ready(delivery: Delivery, ready: Ready) -> Done {
        deliver(delivery.id, |core, id| core.ready(id, ready)).await
    }

    async fn event(delivery: Delivery, event: Event) -> Done {
        deliver(delivery.id, |core, id| core.event(id, event)).await
    }

    async fn forward_confirmed(delivery: Delivery, forward: ForwardConfirmed) -> Done {
        deliver(delivery.id, |core, id| core.forward_confirmed(id, forward)).await
    }
}

async fn deliver(id: String, step: impl FnOnce(&mut Core, String) -> Vec<Output>) -> Done {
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
    let nothing = |()| Value::Null;
    match call {
        HostCall::Accounts => chats::accounts()
            .await
            .map(|accounts| json!(Accounts { accounts })),
        HostCall::EnsureLocal(request) => {
            media::ensure_local(&request).await.map(|file| json!(file))
        }
        HostCall::Log(text) => {
            log(Level::Info, &text);
            Ok(Value::Null)
        }
        HostCall::MessagesRead(request) => messages::read(request.messages)
            .await
            .map(|messages| json!(Messages { messages })),
        HostCall::OutboxSend(request) => outbox::send(&request).await.map(|ticket| json!(ticket)),
        HostCall::OutboxStatus(request) => outbox::sent(&request).await.map(|ticket| json!(ticket)),
        HostCall::Sleep(time) => sleep(Duration::from_millis(time.ms)).await.map(nothing),
        HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
        HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
        HostCall::UiSet(tree) => ui::set(&tree).await.map(nothing),
        HostCall::UiToast(toast) => ui::toast(&toast).await.map(nothing),
    }
}
