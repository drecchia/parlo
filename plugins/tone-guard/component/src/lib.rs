//! Runs `tone-guard-core`: hands it each delivery, makes the calls it asks
//! for, and goes on with the work a delivery leaves.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use parlo_plugin::types::{Error, Event, Findings, Hook, Needed, Ready, UiAction};
use parlo_plugin::{Delivery, Level, Plugin, chats, legacy, llm, log, outbox, spawn, store, ui};
use serde_json::{Value, json};
use tone_guard_core::{Host, HostCall, Later, Plugin as Core};

struct ToneGuard;
parlo_plugin::export!(ToneGuard);

thread_local! {
    static CORE: Rc<Core<Parlo>> = Rc::new(Core::new(Parlo));
    static STARTED: Cell<bool> = const { Cell::new(false) };
}

/// The core. The first delivery also takes up what the instance before left.
fn core() -> Rc<Core<Parlo>> {
    if !STARTED.replace(true) {
        go_on(Some(Later::Compile(None)));
    }
    CORE.with(Rc::clone)
}

fn go_on(later: Option<Later>) {
    if let Some(later) = later {
        let core = CORE.with(Rc::clone);
        spawn(async move { core.later(later).await });
    }
}

impl Plugin for ToneGuard {
    async fn ready(_: Delivery, ready: Ready) -> Result<(), Error> {
        // It takes up what is left itself, after what Parlo kept from before:
        // that may hold what would be compiled again here.
        STARTED.set(true);
        let core = CORE.with(Rc::clone);
        core.ready(ready).await.map(go_on)
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        core().event(event).await.map(go_on)
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        core().ui_action(&delivery.id, action).await.map(go_on)
    }

    async fn ui_needed(_: Delivery, needed: Needed) -> Result<(), Error> {
        core().ui_needed(needed).await
    }

    async fn guard(_: Delivery, hook: Hook) -> Result<Findings, Error> {
        let (answer, later) = core().guard(hook).await;
        go_on(later);
        answer
    }
}

struct Parlo;

impl Host for Parlo {
    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        let nothing = |(): ()| Value::Null;
        match call {
            HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
            HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
            HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
            HostCall::StoreSetting(setting) => store::setting(&setting)
                .await
                .map(Option::unwrap_or_default),
            HostCall::SetSetting(setting) => store::set_setting(&setting).await.map(nothing),
            HostCall::LlmChat(request) => llm::chat(&request).await.map(|answer| json!(answer)),
            HostCall::LlmRequest(post) => llm::request(&post).await.map(|answer| json!(answer)),
            HostCall::TicketStatus(ticket) => {
                outbox::status(&ticket).await.map(|ticket| json!(ticket))
            }
            HostCall::Restore(restore) => outbox::restore(&restore).await.map(nothing),
            HostCall::GetChat(chat) => chats::get(&chat).await.map(|chat| json!(chat)),
            HostCall::UiSet(tree) => ui::set(&tree).await.map(nothing),
            HostCall::Toast(toast) => ui::toast(&toast).await.map(nothing),
            HostCall::Open(open) => ui::open(&open).await.map(nothing),
            HostCall::Close(close) => ui::close(&close).await.map(nothing),
            HostCall::LegacyRead(request) => legacy::read(&request).await.map(|rows| json!(rows)),
            HostCall::LegacyFinish(done) => legacy::finish(done.skipped).await.map(nothing),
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
