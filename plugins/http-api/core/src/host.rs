//! What goes out of the plugin's logic: calls to the host, and the results of
//! deliveries.

use parlo_plugin_types::{
    Error, LookupPhone, NewBlob, Op, Query, ReadLegacy, RecordRef, SendRequest, SendStatus,
    SettingRef,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// Make this call and hand its answer to [`crate::Plugin::answer`] with
    /// the same `id`. Parlo ends the calls of a request whose client left, so
    /// each has to be made by the `delivery` it is for, and by no other.
    Call {
        delivery: String,
        id: u64,
        call: Box<HostCall>,
    },
    /// The result of the delivery, for every try of it that is still open.
    Done {
        delivery: String,
        result: Result<Value, Error>,
    },
    /// No more calls come for this delivery, which was answered before.
    Over { delivery: String },
}

/// The answers are the contract's JSON, `null` where there is none, but for
/// [`HostCall::ReadBody`].
#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    Accounts,
    LegacyFinish {
        skipped: bool,
    },
    LegacyRead(ReadLegacy),
    Log(String),
    LookupPhone(LookupPhone),
    /// `media.create`. Its bytes come with [`HostCall::WriteFile`] and end
    /// with [`HostCall::EndFile`], and only then does it answer.
    MediaCreate {
        file: u64,
        blob: NewBlob,
    },
    WriteFile {
        file: u64,
        bytes: Vec<u8>,
    },
    EndFile {
        file: u64,
    },
    OutboxSend(Box<SendRequest>),
    OutboxStatus(SendStatus),
    OutboxWithdraw(SendStatus),
    /// The next bytes of the request with this delivery id, as
    /// [`Reply::Bytes`]; none at its end.
    ReadBody {
        cause: String,
    },
    StoreBatch(Vec<Op>),
    StoreGet(RecordRef),
    StoreList(Query),
    StoreSetting(SettingRef),
    /// Parlo's own version.
    Version,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Json(Value),
    Bytes(Vec<u8>),
}

impl From<Value> for Reply {
    fn from(value: Value) -> Self {
        Self::Json(value)
    }
}
