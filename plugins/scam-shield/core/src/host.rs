//! What the plugin asks of the host. The component makes the calls; the tests
//! answer them, and can end the instance at any of them.

use std::future::Future;

use parlo_plugin_types::{
    Error, GetChat, Op, Query, ReadMessages, RecordRef, Refresh, SetTree, SettingRef, Toast,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    ChatsGet(GetChat),
    MessagesRead(ReadMessages),
    StoreGet(RecordRef),
    StoreList(Query),
    /// Never mixes accounts.
    StoreBatch(Vec<Op>),
    StoreSetting(SettingRef),
    UiSet(SetTree),
    UiRefresh(Refresh),
    UiToast(Toast),
}

pub trait Host {
    /// The answer is the contract's JSON; `null` where there is none.
    fn call(&self, call: HostCall) -> impl Future<Output = Result<Value, Error>>;

    /// Codes only: never a text, a name, an address or a number.
    fn log(&self, line: &str);
}
