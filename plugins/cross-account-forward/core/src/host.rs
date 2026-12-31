//! What goes out of the plugin's logic: calls to the host, and the results of
//! deliveries.

use parlo_plugin_types::{
    EnsureLocal, Error, Op, Query, ReadMessages, SendRequest, SendStatus, SetTree, Sleep, Toast,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// Make this call and hand its answer to [`crate::Plugin::answer`] with
    /// the same `id`.
    Call { id: u64, call: HostCall },
    /// The result of the delivery with this id, for every try of it that is
    /// still open.
    Done {
        delivery: String,
        result: Result<(), Error>,
    },
}

/// The answers are the contract's JSON; `null` where there is none.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    Accounts,
    EnsureLocal(EnsureLocal),
    Log(String),
    MessagesRead(ReadMessages),
    OutboxSend(Box<SendRequest>),
    OutboxStatus(SendStatus),
    Sleep(Sleep),
    StoreBatch(Vec<Op>),
    StoreList(Query),
    UiSet(SetTree),
    UiToast(Toast),
}
