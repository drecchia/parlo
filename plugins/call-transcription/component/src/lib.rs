//! Runs `call-transcription-core`: hands it each delivery and makes the calls
//! it asks for.

use std::cell::RefCell;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use call_transcription_core::{Host, HostCall, Plugin as Core, Sink, Source, Work};
use parlo_plugin::types::{
    Accounts, CallAudio, CreateFile, Created, Error, Event, NewBlob, OpenBlob, Ready, UiAction,
    Written, code,
};
use parlo_plugin::{
    Bytes, BytesWriter, Delivery, Level, Plugin, bytes, calls, chats, files, info, legacy, llm,
    log, media, read_some, spawn, store, stream, ui,
};
use serde_json::{Value, json};

/// Bytes read at once: two seconds of a call, or a tenth of a part.
const PIECE: usize = 128 << 10;

struct CallTranscription;
parlo_plugin::export!(CallTranscription);

thread_local! {
    static CORE: Rc<Core<Parlo>> = Rc::new(Core::new(Parlo));
}

fn core() -> Rc<Core<Parlo>> {
    CORE.with(Rc::clone)
}

/// Each in a task of its own: a recording lasts as long as its call.
fn go_on(work: Vec<Work<Parlo>>) {
    for work in work {
        spawn(async move { go_on(core().work(work).await) });
    }
}

impl Plugin for CallTranscription {
    async fn ready(_: Delivery, ready: Ready) -> Result<(), Error> {
        core().ready(ready).await.map(go_on)
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        core().event(event).await.map(go_on)
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        core().ui_action(&delivery.id, action).await.map(go_on)
    }
}

struct Parlo;

impl Host for Parlo {
    type Source = Stream;
    type Sink = File;

    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        let nothing = |(): ()| Value::Null;
        match call {
            HostCall::Accounts => chats::accounts()
                .await
                .map(|accounts| json!(Accounts { accounts })),
            HostCall::Info => info().await.map(|info| json!(info)),
            HostCall::Chat(get) => chats::get(&get.chat).await.map(|chat| json!(chat)),
            HostCall::StoreGet(at) => store::get(&at).await.map(Option::unwrap_or_default),
            HostCall::StoreList(query) => store::list(&query).await.map(|page| json!(page)),
            HostCall::StoreBatch(ops) => store::batch(ops).await.map(nothing),
            HostCall::StoreSetting(setting) => store::setting(&setting)
                .await
                .map(Option::unwrap_or_default),
            HostCall::Pause(pause) => calls::pause(&pause).await.map(nothing),
            HostCall::FilesList(list) => files::list(&list).await.map(|list| json!(list)),
            HostCall::FilesOpen(open) => files::open(&open).await.map(|file| json!(file)),
            HostCall::FilesWrite(write) => files::write_atomic(&write).await.map(nothing),
            HostCall::FilesSave(save) => files::save_as(&save).await.map(|saved| json!(saved)),
            HostCall::FilesOpenExternal(open) => files::open_external(&open).await.map(nothing),
            HostCall::Transcribe(request) => {
                llm::transcribe(&request).await.map(|text| json!(text))
            }
            HostCall::UiSet(tree) => ui::set(&tree).await.map(nothing),
            HostCall::UiOpen(open) => ui::open(&open).await.map(nothing),
            HostCall::UiToast(toast) => ui::toast(&toast).await.map(nothing),
            HostCall::LegacyRead(request) => legacy::read(&request).await.map(|rows| json!(rows)),
            HostCall::LegacyFinish(end) => legacy::finish(end.skipped).await.map(nothing),
        }
    }

    async fn sound(&self, request: CallAudio) -> Result<Stream, Error> {
        calls::audio(&request).await.map(Stream)
    }

    async fn read(&self, request: OpenBlob) -> Result<Stream, Error> {
        media::open(&request).await.map(Stream)
    }

    async fn blob(&self, request: NewBlob, content: Vec<u8>) -> Result<Created, Error> {
        media::create(&request, bytes(content)).await
    }

    fn create(&self, request: CreateFile) -> File {
        let (writer, body) = stream();
        let end = Rc::new(End::default());
        let ended = Rc::clone(&end);
        spawn(async move { ended.is(files::create(&request, body).await) });
        File { writer, end }
    }

    fn log(&self, line: &str) {
        log(Level::Info, line);
    }
}

struct Stream(Bytes);

impl Source for Stream {
    async fn next(&mut self) -> Option<Vec<u8>> {
        read_some(&mut self.0, PIECE).await
    }
}

struct File {
    writer: BytesWriter,
    end: Rc<End>,
}

impl Sink for File {
    async fn write(&mut self, bytes: Vec<u8>) -> Result<(), Error> {
        if self.writer.write_all(bytes).await.is_empty() {
            return Ok(());
        }
        // Parlo takes no more of it, and says why.
        self.end.wait().await?;
        Err(Error::new(code::FAILED, "the file ended early"))
    }

    async fn finish(self) -> Result<(), Error> {
        drop(self.writer);
        self.end.wait().await.map(drop)
    }
}

/// How the writing of a file ended, once it did.
#[derive(Default)]
struct End {
    result: RefCell<Option<Result<Written, Error>>>,
    waiting: RefCell<Option<Waker>>,
}

impl End {
    fn is(&self, result: Result<Written, Error>) {
        self.result.replace(Some(result));
        if let Some(waiting) = self.waiting.take() {
            waiting.wake();
        }
    }

    async fn wait(&self) -> Result<Written, Error> {
        poll_fn(|context| match self.result.borrow().clone() {
            Some(result) => Poll::Ready(result),
            None => {
                self.waiting.replace(Some(context.waker().clone()));
                Poll::Pending
            }
        })
        .await
    }
}
