//! Runs `scam-shield-core`: hands it each delivery and makes the calls it asks
//! for.

use parlo_plugin::types::{Error, Event, Messages, Needed, Ready, UiAction};
use parlo_plugin::{Delivery, Level, Plugin, chats, log, messages, store, ui};
use scam_shield_core::{Host, HostCall, Plugin as Core};
use serde_json::{Value, json};
use std::rc::Rc;

struct ScamShield;
parlo_plugin::export!(ScamShield);

thread_local! {
    static CORE: Rc<Core<Parlo>> = Rc::new(Core::new(Parlo));
}

fn core() -> Rc<Core<Parlo>> {
    CORE.with(Rc::clone)
}

impl Plugin for ScamShield {
    async fn ready(_: Delivery, ready: Ready) -> Result<(), Error> {
        core().ready(ready).await
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        core().event(event).await
    }

    async fn ui_action(_: Delivery, action: UiAction) -> Result<(), Error> {
        core().ui_action(action).await
    }

    async fn ui_needed(_: Delivery, needed: Needed) -> Result<(), Error> {
        core().needed(needed).await
    }
}

struct Parlo;

impl Host for Parlo {
    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        let nothing = |(): ()| Value::Null;
        match call {
            HostCall::ChatsGet(request) => chats::get(&request.chat).await.map(|chat| json!(chat)),
            HostCall::MessagesRead(request) => messages::read(request.messages)
                .await
                .map(|messages| json!(Messages { messages })),
            HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
            HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
            HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
            HostCall::StoreSetting(setting) => store::setting(&setting)
                .await
                .map(Option::unwrap_or_default),
            HostCall::UiSet(tree) => ui::set(&tree).await.map(nothing),
            HostCall::UiRefresh(refresh) => ui::refresh(&refresh).await.map(nothing),
            HostCall::UiToast(toast) => ui::toast(&toast).await.map(nothing),
        }
    }

    fn log(&self, line: &str) {
        log(Level::Warn, line);
    }
}
