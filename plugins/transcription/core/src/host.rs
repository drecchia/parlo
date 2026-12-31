//! What goes out of the state machine: calls to the host, and the results of
//! deliveries.

use parlo_plugin_types::{
    EnsureLocal, Error, FinishLegacy, Op, Query, ReadLegacy, RecordRef, SetTree, SettingRef,
    Transcribe,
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
    EnsureLocal(EnsureLocal),
    Transcribe(Transcribe),
    /// Those the plugin is on for, open or not.
    Accounts,
    StoreGet(RecordRef),
    StoreList(Query),
    /// Never mixes accounts.
    StoreBatch(Vec<Op>),
    StoreSetting(SettingRef),
    UiSet(SetTree),
    LegacyRead(ReadLegacy),
    LegacyFinish(FinishLegacy),
    Log(String),
}
