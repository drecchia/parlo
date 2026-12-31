//! Runs `message-history-core`: hands it each delivery and makes the calls it
//! asks for.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use message_history_core::{Host, HostCall, Plugin as Core};
use parlo_plugin::types::{Accounts, Error, Event, Messages, Ready, ScheduleDue, UiAction};
use parlo_plugin::{
    Delivery, Level, Plugin, chats, legacy, log, messages, schedule, spawn, store, ui,
};
use serde_json::{Value, json};

struct MessageHistory;
parlo_plugin::export!(MessageHistory);

thread_local! {
    static CORE: Rc<Core<Parlo>> = Rc::new(Core::new(Parlo));
}

fn core() -> Rc<Core<Parlo>> {
    CORE.with(Rc::clone)
}

impl Plugin for MessageHistory {
    async fn ready(_: Delivery, ready: Ready) -> Result<(), Error> {
        let core = core();
        core.ready(ready).await?;
        spawn(async move { core.settle().await });
        Ok(())
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        core().event(event).await
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        core().ui_action(&delivery.id, action).await
    }

    async fn schedule_due(_: Delivery, due: ScheduleDue) -> Result<(), Error> {
        core().schedule_due(due).await
    }
}

struct Parlo;

impl Host for Parlo {
    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        let nothing = |(): ()| Value::Null;
        match call {
            HostCall::Accounts => chats::accounts()
                .await
                .map(|accounts| json!(Accounts { accounts })),
            HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
            HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
            HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
            HostCall::StoreSetting(setting) => store::setting(&setting)
                .await
                .map(Option::unwrap_or_default),
            HostCall::MessagesRead(request) => messages::read(request.messages)
                .await
                .map(|messages| json!(Messages { messages })),
            HostCall::Schedule(request) => schedule::set(&request).await.map(nothing),
            HostCall::UiSet(tree) => ui::set(&tree).await.map(nothing),
            HostCall::UiOpen(open) => ui::open(&open).await.map(nothing),
            HostCall::UiClose(close) => ui::close(&close).await.map(nothing),
            HostCall::LegacyRead(request) => legacy::read(&request).await.map(|rows| json!(rows)),
            HostCall::LegacyFinish(end) => legacy::finish(end.skipped).await.map(nothing),
        }
    }

    fn now(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs().cast_signed())
    }

    fn log(&self, line: &str) {
        log(Level::Info, line);
    }
}
