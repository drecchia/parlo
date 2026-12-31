//! What the plugin asks of the host. The component makes the calls; the tests
//! answer them, and can end the instance at any of them.

use std::future::Future;

use parlo_plugin_types::{
    Close, Error, FinishLegacy, Op, Open, Query, ReadLegacy, ReadMessages, RecordRef, Schedule,
    SetTree, SettingRef,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    /// The accounts of this Parlo.
    Accounts,
    StoreGet(RecordRef),
    StoreList(Query),
    /// Never mixes accounts.
    StoreBatch(Vec<Op>),
    StoreSetting(SettingRef),
    MessagesRead(ReadMessages),
    Schedule(Schedule),
    UiSet(SetTree),
    UiOpen(Open),
    UiClose(Close),
    LegacyRead(ReadLegacy),
    LegacyFinish(FinishLegacy),
}

pub trait Host {
    /// The answer is the contract's JSON; `null` where there is none.
    fn call(&self, call: HostCall) -> impl Future<Output = Result<Value, Error>>;

    /// Unix seconds.
    fn now(&self) -> i64;

    /// Counts and codes only: never a text, a name or a number.
    fn log(&self, line: &str);
}
