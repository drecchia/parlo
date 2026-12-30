//! What the plugin asks of the host. The component makes the calls; the tests
//! answer them, and can end the instance at any of them.

use std::future::Future;

use parlo_plugin_types::{
    ChatRef, ChatRequest, Close, Error, FinishLegacy, Op, Open, Post, Query, ReadLegacy, RecordRef,
    Restore, SetSetting, SetTree, SettingRef, Toast,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    StoreGet(RecordRef),
    StoreList(Query),
    /// Never mixes accounts.
    StoreBatch(Vec<Op>),
    StoreSetting(SettingRef),
    SetSetting(SetSetting),
    LlmChat(ChatRequest),
    LlmRequest(Post),
    TicketStatus(String),
    Restore(Restore),
    GetChat(ChatRef),
    UiSet(SetTree),
    Toast(Toast),
    Open(Open),
    Close(Close),
    LegacyRead(ReadLegacy),
    LegacyFinish(FinishLegacy),
}

pub trait Host {
    /// The answer is the contract's JSON; `null` where there is none.
    fn call(&self, call: HostCall) -> impl Future<Output = Result<Value, Error>>;

    /// Unix seconds.
    fn now(&self) -> i64;

    /// Outcomes and codes only: never a text, a reason, a question or a key.
    fn log(&self, line: &str);
}
