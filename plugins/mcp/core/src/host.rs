//! What goes out of the plugin's logic: calls to the host, lines for standard
//! output, and the results of deliveries.

use parlo_plugin_types::{
    ChatRef, Error, FinishLegacy, GetContact, ListChats, LookupPhone, MarkRead, OpenFile,
    QueryMessages, SendRequest, SendStatus, SettingRef, Sleep,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// Make this call and hand its answer to [`crate::Plugin::answer`] with
    /// the same `id`.
    Call { id: u64, call: Box<HostCall> },
    /// A line, without its end, for the standard output of this `cli` delivery.
    Line { delivery: String, line: String },
    /// The result of the delivery with this id: an `HttpResponse`, a `CliEnd`,
    /// or `null` for `ready`.
    Done {
        delivery: String,
        result: Result<Value, Error>,
    },
}

/// The answers are the contract's JSON; `null` where there is none.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    Sleep(Sleep),
    Log(String),
    /// `host.info`
    Info,
    /// The whole body of the `http` delivery with this id, as a text. An error
    /// when it is not one.
    Body(String),
    StoreSetting(SettingRef),
    ChatsAccounts,
    ChatsList(ListChats),
    ChatsGet(ChatRef),
    ChatsContact(GetContact),
    ChatsLookupPhone(LookupPhone),
    MessagesQuery(QueryMessages),
    FilesOpen(OpenFile),
    OutboxSend(SendRequest),
    OutboxStatus(SendStatus),
    OutboxWithdraw(SendStatus),
    ManageMarkRead(MarkRead),
    LegacyFinish(FinishLegacy),
}
