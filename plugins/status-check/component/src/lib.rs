//! Hands what Parlo delivers to `status-check-core`, and makes its calls.

use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use parlo_plugin::types::{
    Account, CompareAndSet, Error, Event, Fetch, Needed, Op, Open, Page, Query, Ready, RecordRef,
    Schedule, ScheduleDue, SetTree, SettingRef, Toast, UiAction,
};
use parlo_plugin::{Delivery, Plugin, chats, composer, http, info, schedule, store, ui};
use serde_json::Value;
use status_check_core::StatusCheck;
use status_check_core::host::{Answer, Host};

struct Status;
parlo_plugin::export!(Status);

thread_local! {
    static CORE: Rc<StatusCheck<Parlo>> = Rc::new(StatusCheck::new(Parlo));
}

fn core() -> Rc<StatusCheck<Parlo>> {
    CORE.with(Rc::clone)
}

impl Plugin for Status {
    async fn ready(_: Delivery, ready: Ready) -> Result<(), Error> {
        core().ready(ready).await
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

    async fn schedule_due(_: Delivery, due: ScheduleDue) -> Result<(), Error> {
        core().schedule_due(due).await
    }
}

struct Parlo;

impl Host for Parlo {
    fn now(&self) -> i64 {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.map_or(0, |since| since.as_millis() as i64)
    }

    async fn fetch(&self, request: &Fetch) -> Answer {
        let began = Instant::now();
        let result = http::fetch(request).await;
        let took_ms = began.elapsed().as_millis() as u64;
        Answer { result, took_ms }
    }

    async fn accounts(&self) -> Result<Vec<Account>, Error> {
        chats::accounts().await
    }

    async fn locale(&self) -> Result<String, Error> {
        info().await.map(|info| info.locale)
    }

    async fn get(&self, at: &RecordRef) -> Result<Option<Value>, Error> {
        store::get(at).await
    }

    async fn list(&self, query: &Query) -> Result<Page, Error> {
        store::list(query).await
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        store::batch(ops).await
    }

    async fn setting(&self, setting: &SettingRef) -> Result<Option<Value>, Error> {
        store::setting(setting).await
    }

    async fn schedule(&self, schedule: &Schedule) -> Result<(), Error> {
        schedule::set(schedule).await
    }

    async fn set_tree(&self, tree: &SetTree) -> Result<(), Error> {
        ui::set(tree).await
    }

    async fn open(&self, dialog: &Open) -> Result<(), Error> {
        ui::open(dialog).await
    }

    async fn toast(&self, toast: &Toast) -> Result<(), Error> {
        ui::toast(toast).await
    }

    async fn compose(&self, text: &CompareAndSet) -> Result<(), Error> {
        composer::compare_and_set(text).await
    }
}
