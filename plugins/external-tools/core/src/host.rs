//! What goes out of the plugin's logic: calls to the host, and the results of
//! deliveries.

use parlo_plugin_types::{
    ChatRef, CompareAndSet, CopyText, EnsureLocal, Error, Fetch, FinishLegacy, GiveFile, Op, Query,
    ReadLegacy, ReadMessages, RecordRef, Run, SendRequest, SendStatus, SetTree, SettingRef, Sleep,
    Toast,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// Make this call and hand its answer to [`crate::Plugin::answer`] with
    /// the same `id`.
    Call { id: u64, call: Box<HostCall> },
    /// The result of the delivery with this id, for every try of it that is
    /// still open: an `Interception` for a hook, `null` for the others.
    Done {
        delivery: String,
        result: Result<Value, Error>,
    },
}

/// The code for messages asked for with their lines, of a Parlo that has no
/// `copy`: without it a tool would get empty lines.
pub const NO_COPY: &str = "no-copy";

/// The answers are the contract's JSON; `null` where there is none.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    Sleep(Sleep),
    Log(String),
    StoreGet(RecordRef),
    StoreList(Query),
    /// With a `type`: the answer is a `SharedPage`.
    StoreShared(Query),
    /// Never mixes accounts.
    StoreBatch(Vec<Op>),
    StoreSetting(SettingRef),
    MessagesRead(ReadMessages),
    MediaEnsureLocal(EnsureLocal),
    ChatsGet(ChatRef),
    ChatsAccounts,
    HttpFetch(Fetch),
    ProcessRun(Run),
    ProcessFile(GiveFile),
    OutboxSend(SendRequest),
    OutboxStatus(SendStatus),
    OutboxWithdraw(SendStatus),
    ComposerCompareAndSet(CompareAndSet),
    UiSet(SetTree),
    UiToast(Toast),
    UiCopy(CopyText),
    LegacyRead(ReadLegacy),
    LegacyFinish(FinishLegacy),
}
