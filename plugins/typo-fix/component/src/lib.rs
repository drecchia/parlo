//! Runs `typo-fix-core`: hands it each delivery and makes the calls it asks
//! for.

use std::rc::Rc;

use parlo_plugin::types::{
    ChatRequest, Completion, Error, Event, Hook, Needed, Op, Page, Query, Ready, RecordRef,
    Resolve, SetSetting, SetTree, SettingRef, Ticket, UiAction, Verdict,
};
use parlo_plugin::{Delivery, Level, Plugin, llm, log, outbox, store, ui};
use typo_fix_core::{Host, Plugin as Core, Value};

struct TypoFix;
parlo_plugin::export!(TypoFix);

thread_local! {
    static CORE: Rc<Core<Parlo>> = Rc::new(Core::new(Parlo));
}

fn core() -> Rc<Core<Parlo>> {
    CORE.with(Rc::clone)
}

impl Plugin for TypoFix {
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        core().ready().await
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        core().event(event).await
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        core().ui_action(&delivery.id, action).await
    }

    async fn ui_needed(_: Delivery, needed: Needed) -> Result<(), Error> {
        core().ui_needed(needed).await
    }

    async fn transform(_: Delivery, hook: Hook) -> Result<Verdict, Error> {
        core().transform(hook).await
    }
}

struct Parlo;

impl Host for Parlo {
    async fn setting(&self, setting: SettingRef) -> Result<Option<Value>, Error> {
        store::setting(&setting).await
    }

    async fn set_setting(&self, setting: SetSetting) -> Result<(), Error> {
        store::set_setting(&setting).await
    }

    async fn get(&self, at: RecordRef) -> Result<Option<Value>, Error> {
        store::get(&at).await
    }

    async fn list(&self, query: Query) -> Result<Page, Error> {
        store::list(&query).await
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        store::batch(ops).await
    }

    async fn chat(&self, request: ChatRequest) -> Result<Completion, Error> {
        llm::chat(&request).await
    }

    async fn status(&self, ticket: &str) -> Result<Ticket, Error> {
        outbox::status(ticket).await
    }

    async fn resolve(&self, resolve: Resolve) -> Result<(), Error> {
        outbox::resolve(&resolve).await
    }

    async fn draw(&self, tree: SetTree) -> Result<(), Error> {
        ui::set(&tree).await
    }

    fn log(&self, line: &str) {
        log(Level::Info, line);
    }
}
