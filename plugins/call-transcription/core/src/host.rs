//! What the plugin asks of the host. The component makes the calls; the tests
//! answer them, and can end the instance at any of them.

use std::future::Future;

use parlo_plugin_types::{
    CallAudio, CreateFile, Created, Error, FinishLegacy, GetChat, ListFiles, NewBlob, Op, Open,
    OpenBlob, OpenFile, OpenOutside, PauseCall, Query, ReadLegacy, RecordRef, SaveFile, SetTree,
    SettingRef, Toast, Transcribe, WriteFile,
};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    /// The accounts of this Parlo.
    Accounts,
    /// The time zone, among other things.
    Info,
    Chat(GetChat),
    StoreGet(RecordRef),
    StoreList(Query),
    /// Never mixes accounts.
    StoreBatch(Vec<Op>),
    StoreSetting(SettingRef),
    Pause(PauseCall),
    FilesList(ListFiles),
    FilesOpen(OpenFile),
    FilesWrite(WriteFile),
    FilesSave(SaveFile),
    FilesOpenExternal(OpenOutside),
    Transcribe(Transcribe),
    UiSet(SetTree),
    UiOpen(Open),
    UiToast(Toast),
    LegacyRead(ReadLegacy),
    LegacyFinish(FinishLegacy),
}

pub trait Host {
    type Source: Source;
    type Sink: Sink;

    /// The answer is the contract's JSON; `null` where there is none.
    fn call(&self, call: HostCall) -> impl Future<Output = Result<Value, Error>>;

    /// The sound of a call that is up, as `calls.audio` gives it.
    fn sound(&self, request: CallAudio) -> impl Future<Output = Result<Self::Source, Error>>;

    /// The bytes of a blob.
    fn read(&self, request: OpenBlob) -> impl Future<Output = Result<Self::Source, Error>>;

    /// A blob of these bytes.
    fn blob(
        &self,
        request: NewBlob,
        bytes: Vec<u8>,
    ) -> impl Future<Output = Result<Created, Error>>;

    /// A new file in one of the user's folders. Why it could not be made comes
    /// with the first write.
    fn create(&self, request: CreateFile) -> Self::Sink;

    /// Counts and codes only: never a text, a name, a number or a path.
    fn log(&self, line: &str);
}

/// Bytes that come, piece by piece.
pub trait Source {
    /// None at the end, also at an early one.
    fn next(&mut self) -> impl Future<Output = Option<Vec<u8>>>;
}

/// Bytes that go. Dropped, the file ends with what was written.
pub trait Sink {
    fn write(&mut self, bytes: Vec<u8>) -> impl Future<Output = Result<(), Error>>;

    /// Waits until all of it is in the file.
    fn finish(self) -> impl Future<Output = Result<(), Error>>;
}
