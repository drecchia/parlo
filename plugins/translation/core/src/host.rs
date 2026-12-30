//! What goes out of the plugin's logic: calls to the host, and the results of
//! deliveries.

use parlo_plugin_types::{
    ChatRequest, Error, FinishLegacy, Op, Query, ReadLegacy, ReadMessages, RecordRef, Refresh,
    Resolve, Restore, SetSetting, SetTree, SettingRef, Sleep, TicketStatus, Toast,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// Make this call and hand its answer to [`crate::Plugin::answer`] with
    /// the same `id`.
    Call { id: u64, call: HostCall },
    /// The result of the delivery with this id, for every try of it that is
    /// still open: a `Verdict` for a hook, `null` for the others.
    Done {
        delivery: String,
        result: Result<Value, Error>,
    },
}

/// The answers are the contract's JSON; `null` where there is none.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    Info,
    Sleep(Sleep),
    Log(String),
    StoreGet(RecordRef),
    StoreList(Query),
    /// Never mixes accounts.
    StoreBatch(Vec<Op>),
    StoreSetting(SettingRef),
    StoreSetSetting(SetSetting),
    MessagesRead(ReadMessages),
    LlmChat(ChatRequest),
    OutboxStatus(TicketStatus),
    OutboxResolve(Resolve),
    OutboxRestore(Restore),
    UiSet(SetTree),
    UiRefresh(Refresh),
    UiToast(Toast),
    LegacyRead(ReadLegacy),
    LegacyFinish(FinishLegacy),
}
