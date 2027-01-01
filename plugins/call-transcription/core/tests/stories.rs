//! Whole stories against a small host that keeps records, files, trees and the
//! sound of calls as the contract says, and can end the instance at any call.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::{Future, pending, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use call_transcription_core::ogg_opus::Length;
use call_transcription_core::store::{Meta, clock};
use call_transcription_core::{Host, HostCall, PART_SECONDS, Plugin, Sink, Source, State, Work};
use ogg::{PacketWriteEndInfo, PacketWriter};
use parlo_plugin_types::{
    Arg, CallAudio, CallRef, ChatRef, CreateFile, Created, Error, Event, FileEntry, FileList,
    Frame, Keep, Label, MenuItem, NewBlob, Node, Op, OpenBlob, OpenedFile, Owner, Page, Ready,
    ReadyReason, Record, RecordRef, Side, Transcribe, Tree, UiAction, UiKey, code,
};
use serde_json::{Value, json};

/// 2023-11-14, 19:13:20 in São Paulo.
const BEGAN: i64 = 1_700_000_000;
const FOLDER: &str = "account-1/ana@s.whatsapp.net";
const STEM: &str = "account-1/ana@s.whatsapp.net/2023-11-14_19-13-20_9F31";
const FRAME: u64 = 60_000;

type Path = (String, String);

/// A call that is up.
#[derive(Default)]
struct Sound {
    /// What no instance took yet.
    waiting: VecDeque<Vec<u8>>,
    ended: bool,
    paused: bool,
    /// Frames so far, and the clock.
    frames: u32,
    clock: u64,
    resumed: bool,
}

/// What outlives an instance.
#[derive(Default)]
struct World {
    settings: RefCell<BTreeMap<String, Value>>,
    records: RefCell<BTreeMap<String, Record>>,
    files: RefCell<BTreeMap<Path, Vec<u8>>>,
    blobs: RefCell<Vec<Vec<u8>>>,
    sounds: RefCell<BTreeMap<String, Sound>>,
    stored: RefCell<BTreeMap<String, Tree>>,
    session: RefCell<BTreeMap<String, Tree>>,
    dialog: RefCell<Option<Node>>,
    /// Bytes a dialog may have.
    largest: Cell<Option<usize>>,
    toasts: RefCell<Vec<Label>>,
    /// Chats that are gone: nothing more is written about them.
    gone: RefCell<Vec<String>>,
    /// The provider's answers, in order. Then it echoes how long a part is.
    replies: RefCell<VecDeque<Result<&'static str, Error>>>,
    /// The provider does not answer yet.
    slow: Cell<bool>,
    /// What was asked: the provider, the model and the seconds of the part.
    asked: RefCell<Vec<(String, String, u64)>>,
    saved: RefCell<Vec<String>>,
    opened: RefCell<Vec<String>>,
    /// The disk takes this many more bytes of recordings.
    room: Cell<Option<usize>>,
    /// Reading a file ends after this many bytes.
    reads: Cell<Option<usize>>,
    old: RefCell<Option<Vec<Value>>>,
    skipped: Cell<Option<bool>>,

    calls: Cell<usize>,
    /// The instance ends at the call after this many.
    ends_after: Cell<Option<usize>>,
}

struct Fake(Rc<World>);

fn call(chat: &str, id: &str) -> CallRef {
    CallRef {
        account: "1".into(),
        chat: format!("{chat}@s.whatsapp.net"),
        call: id.into(),
    }
}

fn ana() -> CallRef {
    call("ana", "9F31")
}

fn place(at: &RecordRef) -> String {
    json!([at.account, at.owner, at.key]).to_string()
}

fn drawn(anchor: &str, key: &UiKey) -> String {
    json!([anchor, key]).to_string()
}

fn refused<T>(code: &str) -> Result<T, Error> {
    Err(Error::new(code, "no"))
}

fn in_root(root: &str, path: &str) -> Path {
    (root.to_owned(), path.to_owned())
}

/// A recording of so many seconds, whose packets hold nothing.
fn recording(seconds: u64) -> Vec<u8> {
    let mut file = PacketWriter::new(Vec::new());
    let end = PacketWriteEndInfo::EndPage;
    file.write_packet(&b"OpusHead"[..], 1, end, 0).unwrap();
    file.write_packet(&b"OpusTags"[..], 1, end, 0).unwrap();
    for number in 1..=seconds * 50 {
        let end = if number % 50 == 0 {
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        file.write_packet(&b"~"[..], 1, end, number * 960).unwrap();
    }
    file.into_inner()
}

fn seconds_of(file: &[u8]) -> u64 {
    let mut length = Length::default();
    length.push(file);
    length.seconds()
}

impl World {
    fn is_over(&self) -> bool {
        self.ends_after
            .get()
            .is_some_and(|most| self.calls.get() >= most)
    }

    /// Every call of the host goes through here.
    async fn enter(&self) {
        // The others go on meanwhile.
        let mut waited = false;
        poll_fn(|_| match std::mem::replace(&mut waited, true) {
            true => Poll::Ready(()),
            false => Poll::Pending,
        })
        .await;
        if self.is_over() {
            pending::<()>().await;
        }
        self.calls.set(self.calls.get() + 1);
    }

    fn blob(&self, bytes: Vec<u8>) -> String {
        self.blobs.borrow_mut().push(bytes);
        format!("b_{}", self.blobs.borrow().len() - 1)
    }

    fn bytes_of(&self, blob: &str) -> Vec<u8> {
        let index: usize = blob.strip_prefix("b_").unwrap().parse().unwrap();
        self.blobs.borrow()[index].clone()
    }

    fn answer(&self, call: HostCall) -> Result<Value, Error> {
        Ok(match call {
            HostCall::Accounts => json!({ "accounts": [
                {"account": "1", "name": "Me", "open": true, "state": "connected"},
                {"account": "2", "name": "Shop", "open": false, "state": "starting"},
            ] }),
            HostCall::Info => json!({"locale": "en", "time-zone": "America/Sao_Paulo"}),
            HostCall::Chat(get) => {
                let name = get.chat.chat.split('@').next().unwrap();
                let name = name[..1].to_uppercase() + &name[1..];
                json!({"chat": get.chat, "name": name, "kind": "direct"})
            }
            HostCall::StoreGet(at) => {
                let records = self.records.borrow();
                records
                    .get(&place(&at))
                    .map_or(Value::Null, |record| record.value.clone())
            }
            HostCall::StoreList(query) => {
                assert_eq!(query.owner, None);
                let account = query.account.as_deref();
                let records = self.records.borrow();
                let mut found = records.iter().filter(|(place, record)| {
                    let Owner::Call(at) = &record.at.owner else {
                        panic!("of a call")
                    };
                    record.at.key.starts_with(&query.prefix)
                        && account.is_none_or(|account| at.account == account)
                        && query.after.as_ref().is_none_or(|after| *place > after)
                });
                // Pages of two, so that more than one is read.
                let page: Vec<_> = found.by_ref().take(2).collect();
                let last = page.last().map(|(place, _)| (*place).clone());
                json!(Page {
                    records: page.iter().map(|(_, record)| (*record).clone()).collect(),
                    after: last.filter(|_| found.next().is_some()),
                })
            }
            HostCall::StoreBatch(ops) => self.batch(ops)?,
            HostCall::StoreSetting(setting) => {
                assert_eq!(setting.chat, None);
                let settings = self.settings.borrow();
                settings.get(&setting.key).cloned().unwrap_or_default()
            }
            HostCall::Pause(pause) => {
                let mut sounds = self.sounds.borrow_mut();
                let Some(sound) = sounds.get_mut(&pause.call).filter(|sound| !sound.ended) else {
                    return refused(code::GONE);
                };
                sound.resumed |= sound.paused && !pause.paused;
                sound.paused = pause.paused;
                json!({})
            }
            HostCall::FilesList(list) => {
                json!(self.list(&list.root, &list.path.unwrap(), list.after)?)
            }
            HostCall::FilesOpen(open) => {
                let root = open.root.unwrap();
                let files = self.files.borrow();
                let Some(bytes) = files.get(&in_root(&root, &open.path)) else {
                    return refused(code::NOT_FOUND);
                };
                json!(OpenedFile {
                    blob: self.blob(bytes.clone()),
                    size: bytes.len() as u64,
                    mime: "audio/ogg".into(),
                    name: "x".into(),
                })
            }
            HostCall::FilesWrite(write) => {
                let mut files = self.files.borrow_mut();
                files.insert(in_root(&write.root, &write.path), write.text.into_bytes());
                json!({})
            }
            HostCall::FilesSave(save) => {
                assert_eq!(save.cause, "click");
                if !self
                    .files
                    .borrow()
                    .contains_key(&in_root(&save.root, &save.path))
                {
                    return refused(code::NOT_FOUND);
                }
                self.saved.borrow_mut().push(save.name);
                json!({"saved": true})
            }
            HostCall::FilesOpenExternal(open) => {
                assert_eq!(open.cause, "click");
                if !self
                    .files
                    .borrow()
                    .contains_key(&in_root(&open.root, &open.path))
                {
                    return refused(code::NOT_FOUND);
                }
                self.opened.borrow_mut().push(open.path);
                json!({})
            }
            HostCall::Transcribe(request) => self.transcribe(&request)?,
            HostCall::UiSet(set) => {
                if let UiKey::Call(at) = &set.key
                    && self.gone.borrow().contains(&at.chat)
                {
                    return refused(code::GONE);
                }
                let at = drawn(&set.anchor, &set.key);
                self.session.borrow_mut().remove(&at);
                let trees = match set.keep {
                    Keep::Session => &self.session,
                    Keep::Stored => &self.stored,
                };
                match set.tree {
                    Some(tree) => trees.borrow_mut().insert(at, tree),
                    None => trees.borrow_mut().remove(&at),
                };
                Value::Null
            }
            HostCall::UiOpen(open) => {
                assert_eq!(open.title, "Recorded calls".into());
                if open.cause.is_none() && self.dialog.borrow().is_none() {
                    return refused(code::NEEDS_GESTURE);
                }
                let size = json!(open.tree).to_string().len();
                if self.largest.get().is_some_and(|most| size > most) {
                    return refused(code::TOO_LARGE);
                }
                self.dialog.replace(Some(open.tree));
                Value::Null
            }
            HostCall::UiToast(toast) => {
                self.toasts.borrow_mut().push(toast.text);
                Value::Null
            }
            HostCall::LegacyRead(read) => {
                assert_eq!(read.item, "call-transcription.calls");
                let old = self.old.borrow();
                let Some(old) = old.as_ref() else {
                    return refused(code::CAPABILITY_DENIED);
                };
                let from: usize = read.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                let rows: Vec<_> = old.iter().skip(from).take(2).cloned().collect();
                let cursor = (from + 2 < old.len()).then(|| (from + 2).to_string());
                json!({"rows": rows, "cursor": cursor})
            }
            HostCall::LegacyFinish(end) => {
                self.skipped.set(Some(end.skipped));
                self.old.take();
                Value::Null
            }
        })
    }

    fn batch(&self, ops: Vec<Op>) -> Result<Value, Error> {
        for op in &ops {
            let Op::Put(record) = op else { continue };
            let Owner::Call(at) = &record.at.owner else {
                panic!("of a call")
            };
            let there = self.records.borrow().contains_key(&place(&record.at));
            if self.gone.borrow().contains(&at.chat) || (record.if_present && !there) {
                return refused(code::GONE);
            }
            if record.if_absent && there {
                return refused(code::EXISTS);
            }
        }
        let mut records = self.records.borrow_mut();
        for op in ops {
            match op {
                Op::Put(record) => {
                    records.insert(place(&record.at), record);
                }
                Op::Delete(at) => {
                    records.remove(&place(&at));
                }
            }
        }
        Ok(Value::Null)
    }

    /// Pages of three.
    fn list(&self, root: &str, folder: &str, after: Option<String>) -> Result<FileList, Error> {
        let inside = format!("{folder}/");
        let mut entries: BTreeMap<String, FileEntry> = BTreeMap::new();
        for ((of, path), bytes) in &*self.files.borrow() {
            let Some(rest) = path.strip_prefix(&inside).filter(|_| of == root) else {
                continue;
            };
            let (name, folder) = match rest.split_once('/') {
                Some((name, _)) => (name, true),
                None => (rest, false),
            };
            let path = format!("{inside}{name}");
            let entry = FileEntry {
                path: path.clone(),
                folder,
                size: bytes.len() as u64,
                modified_at: 0,
            };
            entries.insert(path, entry);
        }
        if entries.is_empty() {
            return refused(code::NOT_FOUND);
        }
        let mut left = entries
            .into_values()
            .filter(|entry| after.as_ref().is_none_or(|after| entry.path > *after));
        let page: Vec<_> = left.by_ref().take(3).collect();
        let last = page.last().map(|entry| entry.path.clone());
        Ok(FileList {
            after: last.filter(|_| left.next().is_some()),
            entries: page,
        })
    }

    fn transcribe(&self, request: &Transcribe) -> Result<Value, Error> {
        assert_eq!(request.options, Some(json!({"timeout-ms": 300_000})));
        assert_eq!(self.settings.borrow()["transcribe"], true, "nothing leaves");
        let seconds = seconds_of(&self.bytes_of(&request.blob));
        let asked = (request.provider.clone(), request.model.clone(), seconds);
        self.asked.borrow_mut().push(asked);
        let text = match self.replies.borrow_mut().pop_front() {
            Some(reply) => reply?.to_owned(),
            None => format!("{seconds} seconds"),
        };
        Ok(json!({ "text": text }))
    }

    fn set(&self, key: &str, value: impl Into<Value>) {
        self.settings.borrow_mut().insert(key.into(), value.into());
    }

    fn put(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        let mut files = self.files.borrow_mut();
        files.insert(in_root("r_1", path), bytes.into());
    }

    fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.files.borrow().get(&in_root("r_1", path)).cloned()
    }

    fn meta(&self, stem: &str) -> Meta {
        Meta::read(&self.file(&format!("{stem}.json")).unwrap()).unwrap()
    }
}

enum Stream {
    Bytes(VecDeque<Vec<u8>>),
    Call(String),
}

struct Reading {
    world: Rc<World>,
    from: Stream,
}

impl Source for Reading {
    async fn next(&mut self) -> Option<Vec<u8>> {
        match &mut self.from {
            Stream::Bytes(pieces) => {
                let piece = pieces.pop_front()?;
                self.world.enter().await;
                Some(piece)
            }
            Stream::Call(id) => {
                poll_fn(|_| {
                    if self.world.is_over() {
                        return Poll::Pending;
                    }
                    let mut sounds = self.world.sounds.borrow_mut();
                    let sound = sounds.get_mut(id).unwrap();
                    match sound.waiting.pop_front() {
                        Some(piece) => {
                            self.world.calls.set(self.world.calls.get() + 1);
                            Poll::Ready(Some(piece))
                        }
                        None if sound.ended => Poll::Ready(None),
                        None => Poll::Pending,
                    }
                })
                .await
            }
        }
    }
}

struct Writing {
    world: Rc<World>,
    path: Path,
    failed: Option<Error>,
}

impl Sink for Writing {
    async fn write(&mut self, bytes: Vec<u8>) -> Result<(), Error> {
        self.world.enter().await;
        if let Some(error) = self.failed.clone() {
            return Err(error);
        }
        if let Some(room) = self.world.room.get() {
            let Some(left) = room.checked_sub(bytes.len()) else {
                return refused(code::FAILED);
            };
            self.world.room.set(Some(left));
        }
        let mut files = self.world.files.borrow_mut();
        files.get_mut(&self.path).unwrap().extend(bytes);
        Ok(())
    }

    async fn finish(self) -> Result<(), Error> {
        self.world.enter().await;
        self.failed.map_or(Ok(()), Err)
    }
}

impl Host for Fake {
    type Source = Reading;
    type Sink = Writing;

    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        self.0.enter().await;
        let waits = matches!(call, HostCall::Transcribe(_));
        poll_fn(|_| match waits && self.0.slow.get() {
            true => Poll::Pending,
            false => Poll::Ready(()),
        })
        .await;
        self.0.answer(call)
    }

    async fn sound(&self, request: CallAudio) -> Result<Reading, Error> {
        self.0.enter().await;
        let sounds = self.0.sounds.borrow();
        if sounds.get(&request.call).is_none_or(|sound| sound.ended) {
            return refused(code::GONE);
        }
        Ok(Reading {
            world: Rc::clone(&self.0),
            from: Stream::Call(request.call),
        })
    }

    async fn read(&self, request: OpenBlob) -> Result<Reading, Error> {
        self.0.enter().await;
        let mut bytes = self.0.bytes_of(&request.blob);
        bytes.truncate(self.0.reads.get().unwrap_or(usize::MAX));
        let pieces = bytes.chunks(1 << 16).map(<[u8]>::to_vec).collect();
        Ok(Reading {
            world: Rc::clone(&self.0),
            from: Stream::Bytes(pieces),
        })
    }

    async fn blob(&self, request: NewBlob, bytes: Vec<u8>) -> Result<Created, Error> {
        self.0.enter().await;
        assert_eq!(request.mime.as_deref(), Some("audio/ogg"));
        let size = bytes.len() as u64;
        let blob = self.0.blob(bytes);
        Ok(Created { blob, size })
    }

    fn create(&self, request: CreateFile) -> Writing {
        let path = (request.root, request.path);
        let mut failed = None;
        if !self.0.is_over() {
            let mut files = self.0.files.borrow_mut();
            if files.contains_key(&path) {
                failed = Some(Error::new(code::EXISTS, "it is there"));
            } else {
                files.insert(path.clone(), Vec::new());
            }
        }
        Writing {
            world: Rc::clone(&self.0),
            path,
            failed,
        }
    }

    fn log(&self, line: &str) {
        for private in ["ana", "Ana", "9F31", "account-", ".ogg", "seconds"] {
            assert!(!line.contains(private), "{line}");
        }
    }
}

type Task = Pin<Box<dyn Future<Output = Vec<Work<Fake>>>>>;

/// Parlo with the plugin running in it.
struct Life {
    world: Rc<World>,
    plugin: Rc<Plugin<Fake>>,
    tasks: RefCell<Vec<Task>>,
}

impl Life {
    /// Recording and transcription are on, and nothing was recorded yet.
    fn new() -> Self {
        let world = Rc::new(World::default());
        world.set("enabled", true);
        world.set("transcribe", true);
        world.set("provider", "whisper");
        world.set("model", " ");
        world.set("channels", "mono");
        world.set(
            "folder",
            json!([
                {"root": "r_1", "name": "Parlo calls", "writable": true},
                {"root": "r_0", "name": "Older", "writable": false},
            ]),
        );
        let plugin = Rc::new(Plugin::new(Fake(Rc::clone(&world))));
        Self {
            world,
            plugin,
            tasks: RefCell::default(),
        }
    }

    /// The instance ends, and what it drew for the session with it.
    fn ends(&mut self) {
        self.tasks.borrow_mut().clear();
        self.world.session.borrow_mut().clear();
        self.world.blobs.borrow_mut().clear();
        self.world.dialog.take();
        self.world.ends_after.set(None);
        self.plugin = Rc::new(Plugin::new(Fake(Rc::clone(&self.world))));
    }

    /// Parlo closes, with every call, and opens again.
    fn opens_again(&mut self) {
        self.ends();
        for sound in self.world.sounds.borrow_mut().values_mut() {
            sound.ended = true;
            sound.waiting.clear();
        }
        self.event(json!({"event": "app.started@1", "account": "1"}));
    }

    fn spawn(&self, task: impl Future<Output = Vec<Work<Fake>>> + 'static) {
        self.tasks.borrow_mut().push(Box::pin(task));
    }

    /// Has everything go on until it waits for something to happen.
    fn goes_on(&self) {
        let mut context = Context::from_waker(Waker::noop());
        // Tasks wait for each other, too, so more than one quiet round.
        let mut quiet = 0;
        while quiet < 4 {
            quiet += 1;
            let before = self.world.calls.get();
            let mut left = Vec::new();
            for mut task in self.tasks.take() {
                match task.as_mut().poll(&mut context) {
                    Poll::Pending => left.push(task),
                    Poll::Ready(work) => {
                        quiet = 0;
                        for work in work {
                            let plugin = Rc::clone(&self.plugin);
                            left.push(Box::pin(async move { plugin.work(work).await }));
                        }
                    }
                }
            }
            self.tasks.replace(left);
            if self.world.calls.get() != before {
                quiet = 0;
            }
        }
    }

    fn deliver(&self, event: Value) {
        let event: Event = serde_json::from_value(event).unwrap();
        assert_ne!(event, Event::Unsupported);
        let plugin = Rc::clone(&self.plugin);
        self.spawn(async move { plugin.event(event).await.unwrap() });
    }

    fn event(&self, event: Value) {
        self.deliver(event);
        self.goes_on();
    }

    fn ready(&self, reason: ReadyReason) {
        let plugin = Rc::clone(&self.plugin);
        self.spawn(async move { plugin.ready(Ready { reason }).await.unwrap() });
        self.goes_on();
    }

    fn changed(at: &CallRef, phase: &str) -> Value {
        json!({
            "event": "call.changed@1", "call": at.call,
            "chat": {"account": at.account, "chat": at.chat}, "phase": phase,
            "began-at": BEGAN * 1_000 + 250, "from-me": true, "audio": true,
        })
    }

    fn connects(&self, at: &CallRef) {
        let mut sounds = self.world.sounds.borrow_mut();
        sounds.insert(at.call.clone(), Sound::default());
        drop(sounds);
        self.event(Self::changed(at, "active"));
    }

    /// Both sides are heard for so long.
    fn heard(&self, at: &CallRef, seconds: u64) {
        let mut sounds = self.world.sounds.borrow_mut();
        let sound = sounds.get_mut(&at.call).unwrap();
        for _ in 0..(seconds * 1_000_000).div_ceil(FRAME) {
            sound.clock += FRAME;
            if sound.paused {
                continue;
            }
            sound.frames += 1;
            let mut bytes = Vec::new();
            for side in [Side::Ours, Side::Theirs] {
                let frame = Frame {
                    side,
                    after_pause: sound.resumed,
                    number: sound.frames,
                    ended_us: sound.clock,
                    samples: vec![300; 960],
                };
                frame.write(&mut bytes);
            }
            sound.resumed = false;
            sound.waiting.push_back(bytes);
        }
        drop(sounds);
        self.goes_on();
    }

    fn hangs_up(&self, at: &CallRef) {
        self.world
            .sounds
            .borrow_mut()
            .get_mut(&at.call)
            .unwrap()
            .ended = true;
        self.goes_on();
        self.event(Self::changed(at, "ended"));
    }

    /// A whole call.
    fn has_call(&self, at: &CallRef, seconds: u64) {
        self.connects(at);
        self.heard(at, seconds);
        self.hangs_up(at);
    }

    fn act(&self, anchor: &str, key: UiKey, action: &str) {
        let action = UiAction {
            anchor: anchor.into(),
            key,
            action: action.into(),
            values: BTreeMap::new(),
        };
        let plugin = Rc::clone(&self.plugin);
        self.spawn(async move { plugin.ui_action("click", action).await.unwrap() });
        self.goes_on();
    }

    /// Clicks a button of the band, which has to be there.
    fn clicks(&self, anchor: &str, at: &CallRef, label: &str) {
        let tree = self.tree(anchor, &UiKey::Call(at.clone())).expect("a band");
        let Tree::Band(node) = tree else {
            panic!("a band")
        };
        let action = action_of(&node, label).expect(label);
        self.act(anchor, UiKey::Call(at.clone()), &action);
    }

    fn sets(&self, key: &str, value: impl Into<Value>) {
        let value = value.into();
        self.world.set(key, value.clone());
        self.event(json!({"event": "settings.changed@1", "key": key, "value": value}));
    }

    /// The tree on screen: the session's over the stored one.
    fn tree(&self, anchor: &str, key: &UiKey) -> Option<Tree> {
        let at = drawn(anchor, key);
        let session = self.world.session.borrow().get(&at).cloned();
        session.or_else(|| self.world.stored.borrow().get(&at).cloned())
    }

    fn band_at(&self, anchor: &str, at: &CallRef) -> Vec<String> {
        match self.tree(anchor, &UiKey::Call(at.clone())) {
            Some(Tree::Band(node)) => lines(&node),
            Some(_) => panic!("a band"),
            None => Vec::new(),
        }
    }

    fn band(&self, at: &CallRef) -> Vec<String> {
        self.band_at("message-band", at)
    }

    fn pill(&self, at: &CallRef) -> Vec<String> {
        self.band_at("call-band@1", at)
    }

    fn opens_list(&self, chat: &str) -> Vec<String> {
        let key = UiKey::Chat(ChatRef {
            account: "1".into(),
            chat: format!("{chat}@s.whatsapp.net"),
        });
        self.act("chat-menu", key, "recorded");
        lines(self.world.dialog.borrow().as_ref().unwrap())
    }

    /// The state in the record and in the `.json`, which agree.
    fn state(&self, at: &CallRef, stem: &str) -> State {
        let state = self.world.meta(stem).state;
        let at = RecordRef::new(Owner::Call(at.clone()), "call");
        if let Some(record) = self.world.records.borrow().get(&place(&at)) {
            assert_eq!(record.value["state"], json!(state));
        }
        state
    }

    fn seconds_asked(&self) -> Vec<u64> {
        let asked = self.world.asked.borrow();
        asked.iter().map(|(_, _, seconds)| *seconds).collect()
    }

    /// A call that Parlo recorded and that was cut off in this state.
    fn cut_off(&self, stem: &str, seconds: u64, state: State) {
        let mut meta = Meta::new("ana@s.whatsapp.net", "9F31", BEGAN, true);
        meta.state = state;
        meta.contact = Some("Ana Maria".into());
        self.world.put(&format!("{stem}.json"), meta.write());
        self.world.put(&format!("{stem}.ogg"), recording(seconds));
    }
}

fn action_of(node: &Node, wanted: &str) -> Option<String> {
    match node {
        Node::Stack { children, .. } => children.iter().find_map(|child| action_of(child, wanted)),
        Node::List { items, .. } => items.iter().find_map(|item| action_of(item, wanted)),
        Node::Button { label, action, .. } if said(label) == wanted => Some(action.clone()),
        _ => None,
    }
}

fn said(label: &Label) -> String {
    match label {
        Label::Text(text) => text.clone(),
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, args } => {
            let mut text = key.clone();
            for (name, arg) in args {
                let arg = match arg {
                    Arg::Text(text) => text.clone(),
                    Arg::Moment { .. } => "{moment}".into(),
                    Arg::Length { seconds } => clock(*seconds),
                    Arg::Label(label) => said(label),
                };
                text = text.replace(&format!("{{{name}}}"), &arg);
            }
            text
        }
    }
}

fn lines(node: &Node) -> Vec<String> {
    match node {
        Node::Stack { children, .. } => children.iter().flat_map(lines).collect(),
        Node::Text { spans, .. } => vec![spans.iter().map(|span| said(&span.text)).collect()],
        Node::Progress { label } => vec![said(label)],
        Node::Button { label, .. } => vec![format!("[{}]", said(label))],
        Node::AudioPlayer { sources, .. } => vec![format!("<sound {}>", sources.len())],
        Node::List { items, empty } if items.is_empty() => vec![said(empty)],
        Node::List { items, .. } => items.iter().flat_map(lines).collect(),
        other => panic!("{other:?}"),
    }
}

const TITLE: &str = "Call transcript";
const AGAIN: &str = "[Try again]";
const OPEN: &str = "[Open transcript]";

#[test]
fn a_call_is_recorded_and_nothing_is_sent_while_transcription_is_off() {
    let life = Life::new();
    life.world.set("transcribe", false);
    life.ready(ReadyReason::Enabled);
    let at = ana();
    life.connects(&at);
    assert_eq!(life.pill(&at), ["● Recording for transcription", "[Pause]"]);
    assert_eq!(life.state(&at, STEM), State::Recording);
    life.heard(&at, 6);
    // A crash now would lose less than a second.
    let so_far = life.world.file(&format!("{STEM}.ogg")).unwrap();
    assert!(seconds_of(&so_far) >= 5);
    life.hangs_up(&at);

    assert_eq!(life.pill(&at), [""; 0]);
    assert_eq!(life.band(&at), [""; 0]);
    assert_eq!(life.state(&at, STEM), State::Recorded);
    let meta = life.world.meta(STEM);
    assert_eq!(
        (meta.duration, meta.contact.as_deref()),
        (Some(6), Some("Ana"))
    );
    let file = life.world.file(&format!("{STEM}.ogg")).unwrap();
    assert_eq!(seconds_of(&file), 6);
    assert_eq!(life.world.file(&format!("{STEM}.md")), None);
    assert_eq!(life.seconds_asked(), [0; 0]);

    // The chat's menu has its calls from now on, also with recording off.
    let menu = life.tree(
        "chat-menu",
        &UiKey::Chat(ChatRef {
            account: at.account.clone(),
            chat: at.chat.clone(),
        }),
    );
    let Some(Tree::Menu(menu)) = menu else {
        panic!("a menu")
    };
    assert!(matches!(
        &menu.items[..],
        [MenuItem::Action { when: None, .. }]
    ));

    // Turned on later, it can be sent, by a click only.
    life.sets("transcribe", true);
    assert_eq!(life.band(&at), [TITLE, "Not transcribed", "[Transcribe]"]);
    assert_eq!(life.seconds_asked(), [0; 0]);
    life.clicks("message-band", &at, "Transcribe");
    assert_eq!(life.band(&at), [TITLE, "6 seconds", OPEN]);
    assert_eq!(life.state(&at, STEM), State::Done);
}

#[test]
fn a_call_is_transcribed_once_it_ends() {
    let life = Life::new();
    life.ready(ReadyReason::Enabled);
    let at = ana();
    life.world
        .replies
        .borrow_mut()
        .push_back(Ok(" Hello there. "));
    life.world.slow.set(true);
    life.has_call(&at, 6);
    assert_eq!(life.band(&at), [TITLE, "Transcribing…"]);
    assert_eq!(life.state(&at, STEM), State::Transcribing);
    life.world.slow.set(false);
    life.goes_on();
    assert_eq!(life.band(&at), [TITLE, "Hello there.", OPEN]);
    let asked = [("whisper".to_owned(), "whisper-1".to_owned(), 6)];
    assert_eq!(*life.world.asked.borrow(), asked);
    let text = life.world.file(&format!("{STEM}.md")).unwrap();
    assert_eq!(
        String::from_utf8(text).unwrap(),
        "# Ana\n\n2023-11-14 19:13 · 0:06\n\nHello there.\n"
    );
    life.clicks("message-band", &at, "Open transcript");
    assert_eq!(*life.world.opened.borrow(), [format!("{STEM}.md")]);
    // No file but the three of the call.
    let files = life.world.files.borrow();
    let names: Vec<_> = files.keys().map(|(_, path)| path.as_str()).collect();
    assert_eq!(
        names,
        ["json", "md", "ogg"].map(|end| format!("{STEM}.{end}"))
    );
}

#[test]
fn calls_that_cannot_be_recorded_leave_no_trace() {
    let life = Life::new();
    life.ready(ReadyReason::Enabled);
    let mut link = Life::changed(&ana(), "active");
    link["link"] = true.into();
    link["chat"] = Value::Null;
    let mut before = Life::changed(&ana(), "active");
    before["audio"] = false.into();
    life.event(link);
    // Set up before recording was turned on.
    life.event(before);
    // It ended before its sound was asked for.
    life.event(Life::changed(&ana(), "active"));
    life.event(Life::changed(&ana(), "ended"));
    assert!(life.world.files.borrow().is_empty());
    assert!(life.world.records.borrow().is_empty());
    assert!(life.world.toasts.borrow().is_empty());

    // A folder that cannot be used is said.
    life.world.set("folder", json!([]));
    life.connects(&ana());
    let toasts = life.world.toasts.borrow();
    assert!(said(&toasts[0]).starts_with("The folder for recordings"));
    assert_eq!(life.pill(&ana()), [""; 0]);
}

#[test]
fn the_same_event_twice_is_one_recording() {
    let life = Life::new();
    let at = ana();
    life.connects(&at);
    life.event(Life::changed(&at, "active"));
    life.heard(&at, 3);
    life.hangs_up(&at);
    life.event(Life::changed(&at, "ended"));
    assert_eq!(life.seconds_asked(), [3]);
    assert_eq!(life.world.file(&format!("{STEM}.2.ogg")), None);
}

#[test]
fn a_paused_stretch_is_left_out() {
    let mut life = Life::new();
    let at = ana();
    life.connects(&at);
    life.heard(&at, 3);
    life.clicks("call-band@1", &at, "Pause");
    assert_eq!(life.pill(&at), ["● Recording paused", "[Resume]"]);
    life.heard(&at, 60);

    // A new instance finds it paused, and says so.
    life.ends();
    life.ready(ReadyReason::Restarted);
    life.event(Life::changed(&at, "active"));
    assert_eq!(life.pill(&at), ["● Recording paused", "[Resume]"]);
    life.clicks("call-band@1", &at, "Resume");
    assert_eq!(life.pill(&at), ["● Recording for transcription", "[Pause]"]);
    life.heard(&at, 3);
    life.hangs_up(&at);
    // Less than a second of the first file went with its instance.
    let seconds = life.world.meta(STEM).duration.unwrap();
    assert!((5..=6).contains(&seconds), "{seconds}");
    let kept = life.world.records.borrow().len();
    assert_eq!(kept, 1, "the pause is forgotten");
}

#[test]
fn a_long_recording_goes_in_parts_and_a_failure_repeats_none() {
    let mut life = Life::new();
    let length = 2 * PART_SECONDS + 90;
    life.cut_off(STEM, length, State::Recording);
    // With its record, as one that this plugin began.
    let at = ana();
    let mut record = json!({
        "began": BEGAN, "from-me": true, "state": "recording", "root": "r_1",
        "stem": STEM, "audio": [format!("{STEM}.ogg")],
    });
    let place_of = |at: &CallRef| RecordRef::new(Owner::Call(at.clone()), "call");
    let stored = Record::new(place_of(&at), record.take());
    let stored = Op::Put(stored);
    life.world.batch(vec![stored]).unwrap();
    life.world.replies.borrow_mut().extend([
        Ok("One."),
        Err(Error::new(
            code::FAILED,
            "the provider answered with HTTP 500",
        )),
    ]);
    life.opens_again();
    let reason = "the provider answered with HTTP 500";
    assert_eq!(life.band(&at), [TITLE, reason, AGAIN]);
    assert_eq!(life.world.meta(STEM).error.as_deref(), Some(reason));

    // Nobody speaks in the second part, which is no failure.
    let mut empty = Error::new(code::FAILED, "The transcription came back empty");
    empty.detail = Some(json!({"empty": true}));
    life.world
        .replies
        .borrow_mut()
        .extend([Err(empty), Ok("Three.")]);
    life.clicks("message-band", &at, "Try again");
    assert_eq!(life.band(&at), [TITLE, "One. Three.", OPEN]);
    assert_eq!(
        life.seconds_asked(),
        [PART_SECONDS, PART_SECONDS, PART_SECONDS, 90]
    );
    let text = String::from_utf8(life.world.file(&format!("{STEM}.md")).unwrap()).unwrap();
    assert!(text.starts_with("# Ana Maria\n"), "{text}");
    assert!(text.ends_with(" · 21:30\n\nOne.\n\nThree.\n"), "{text}");
}

#[test]
fn another_provider_is_asked_from_the_start() {
    let life = Life::new();
    let at = ana();
    life.world
        .replies
        .borrow_mut()
        .push_back(refused(code::NO_KEY));
    life.has_call(&at, 3);
    let shown = life.band(&at);
    assert!(shown[1].starts_with("No API key is saved"), "{shown:?}");
    life.world.set("provider", Value::Null);
    life.clicks("message-band", &at, "Try again");
    assert!(life.band(&at)[1].starts_with("No provider is chosen"));
    life.world.set("provider", "local");
    life.world.set("model", " large-v3 ");
    life.clicks("message-band", &at, "Try again");
    assert_eq!(life.band(&at), [TITLE, "3 seconds", OPEN]);
    let asked = life.world.asked.borrow();
    assert_eq!(asked[1], ("local".into(), "large-v3".into(), 3));
}

#[test]
fn nothing_offers_a_transcription_while_it_is_off() {
    let life = Life::new();
    let at = ana();
    life.world
        .replies
        .borrow_mut()
        .push_back(refused(code::OFFLINE));
    life.has_call(&at, 3);
    assert_eq!(life.band(&at), [TITLE, "no", AGAIN]);
    life.sets("enabled", false);
    assert_eq!(life.band(&at), [TITLE, "no"]);
    // A click that was on its way does nothing.
    life.act("message-band", UiKey::Call(at.clone()), "retry");
    assert_eq!(life.seconds_asked(), [3]);
    life.sets("enabled", true);
    assert_eq!(life.band(&at), [TITLE, "no", AGAIN]);
}

#[test]
fn a_recording_that_went_is_said() {
    let life = Life::new();
    let at = ana();
    life.world
        .replies
        .borrow_mut()
        .push_back(refused(code::OFFLINE));
    life.has_call(&at, 3);
    let ogg = in_root("r_1", &format!("{STEM}.ogg"));
    life.world.files.borrow_mut().remove(&ogg);
    life.clicks("message-band", &at, "Try again");
    let gone = "The recording is no longer in its folder";
    assert_eq!(life.band(&at), [TITLE, gone, AGAIN]);

    let other = call("ana", "2");
    life.has_call(&other, 3);
    life.world
        .files
        .borrow_mut()
        .retain(|(_, path), _| !path.ends_with(".md"));
    life.clicks("message-band", &other, "Open transcript");
    assert_eq!(
        *life.world.toasts.borrow(),
        ["The transcript is no longer in its folder".into()]
    );
}

#[test]
fn a_recording_that_is_not_read_whole_is_not_sent_as_if_it_were() {
    let mut life = Life::new();
    life.cut_off(STEM, PART_SECONDS + 60, State::Transcribing);
    life.world.reads.set(Some(50_000));
    life.opens_again();
    let read = life.world.meta(STEM);
    assert_eq!(read.state, State::Failed);
    assert_eq!(
        read.error.as_deref(),
        Some("The recording could not be read")
    );
}

#[test]
fn a_full_disk_ends_the_recording_and_is_said() {
    let life = Life::new();
    let at = ana();
    life.world.room.set(Some(9_000));
    life.connects(&at);
    life.heard(&at, 30);
    let failure = "The recording could not be written to its folder";
    assert_eq!(*life.world.toasts.borrow(), [failure.into()]);
    assert_eq!(life.pill(&at), [""; 0]);
    assert_eq!(life.band(&at), [TITLE, failure, AGAIN]);
    life.hangs_up(&at);
    // What there is can still be sent.
    life.clicks("message-band", &at, "Try again");
    assert_eq!(life.state(&at, STEM), State::Done);
}

#[test]
fn a_call_without_a_sound_has_nothing_to_send() {
    let life = Life::new();
    let at = ana();
    life.has_call(&at, 0);
    assert_eq!(life.band(&at), [TITLE, "Nothing was recorded", AGAIN]);
    assert_eq!(life.seconds_asked(), [0; 0]);
}

/// The instance ends at each of its calls while the call goes on, a new one
/// takes over, and the call is transcribed once.
#[test]
fn a_call_goes_on_after_the_plugin_failed() {
    let at = ana();
    let mut after = 0;
    loop {
        let mut life = Life::new();
        life.world.ends_after.set(Some(after));
        life.connects(&at);
        life.heard(&at, 4);
        let ended = life.world.is_over();
        life.ends();
        life.ready(ReadyReason::Restarted);
        life.event(Life::changed(&at, "active"));
        assert_eq!(life.pill(&at).len(), 2, "after {after} calls");
        assert_eq!(life.state(&at, STEM), State::Recording);
        life.heard(&at, 3);
        life.hangs_up(&at);
        assert_eq!(life.state(&at, STEM), State::Done, "after {after} calls");
        let seconds = life.world.meta(STEM).duration.unwrap();
        // What the first instance had in hand is lost, less than two seconds.
        assert!((5..=7).contains(&seconds), "{seconds} after {after} calls");
        // Each file is measured in whole seconds, before and after its end.
        let asked: u64 = life.seconds_asked().iter().sum();
        assert!(asked.abs_diff(seconds) <= 1, "{asked} of {seconds}");
        let files = life.world.files.borrow();
        let sounds = files.keys().filter(|(_, path)| path.ends_with(".ogg"));
        let sounds = format!("<sound {}>", sounds.count());
        drop(files);
        assert!(life.opens_list("ana").contains(&sounds), "after {after}");
        if !ended {
            return;
        }
        after += 1;
    }
}

/// Parlo is killed at each call of a whole story, and the next start finishes
/// it.
#[test]
fn what_a_kill_cut_off_is_picked_up_at_the_next_start() {
    let at = ana();
    let mut after = 0;
    let mut most = 0;
    loop {
        let mut life = Life::new();
        life.world.ends_after.set(Some(after));
        life.has_call(&at, 4);
        let ended = life.world.is_over();
        life.opens_again();
        if life.world.files.borrow().is_empty() {
            // Before anything was kept: the call was not recorded.
            assert!(life.world.records.borrow().is_empty());
        } else {
            let state = life.state(&at, STEM);
            let meta = life.world.meta(STEM);
            let shown = life.band(&at);
            match state {
                State::Done => assert_eq!(shown.len(), 3, "after {after} calls"),
                // Killed before a second was written.
                State::Failed => assert_eq!(meta.error.unwrap(), "Nothing was recorded"),
                state => panic!("{state:?} after {after} calls"),
            }
        }
        // At most the request in flight is asked again.
        most = most.max(life.seconds_asked().len());
        assert!(most <= 2);
        assert!(life.world.toasts.borrow().is_empty());
        if !ended {
            return;
        }
        after += 1;
    }
}

/// The same for a long recording: finished parts are not paid for again.
#[test]
fn parts_that_were_transcribed_are_kept_over_a_kill() {
    let at = ana();
    let mut after = 0;
    loop {
        let mut life = Life::new();
        life.cut_off(STEM, 2 * PART_SECONDS, State::Recording);
        let record = json!({
            "began": BEGAN, "from-me": true, "state": "recording", "root": "r_1",
            "stem": STEM, "audio": [format!("{STEM}.ogg")],
        });
        let place = RecordRef::new(Owner::Call(at.clone()), "call");
        let ops = vec![Op::Put(Record::new(place, record))];
        life.world.batch(ops).unwrap();
        life.world
            .ends_after
            .set(Some(life.world.calls.get() + after));
        life.event(json!({"event": "app.started@1", "account": "1"}));
        let ended = life.world.is_over();
        life.opens_again();
        assert_eq!(life.band(&at), [TITLE, "600 seconds 600 seconds", OPEN]);
        assert_eq!(life.state(&at, STEM), State::Done);
        assert!(life.seconds_asked().len() <= 3, "after {after} calls");
        if !ended {
            return;
        }
        after += 1;
    }
}

#[test]
fn a_call_cut_off_with_transcription_off_is_only_a_recording() {
    let mut life = Life::new();
    let at = ana();
    life.connects(&at);
    life.heard(&at, 4);
    life.world.set("transcribe", false);
    life.opens_again();
    assert_eq!(life.state(&at, STEM), State::Recorded);
    assert_eq!(life.band(&at), [""; 0]);

    // Turned off after it was cut off while it was being transcribed.
    let other = call("ana", "2");
    life.world.set("transcribe", true);
    life.world.slow.set(true);
    life.has_call(&other, 4);
    life.world.slow.set(false);
    life.world.set("transcribe", false);
    life.opens_again();
    assert_eq!(
        life.state(&other, &STEM.replace("9F31", "2")),
        State::Recorded
    );
    assert_eq!(life.seconds_asked(), [0; 0]);
}

#[test]
fn a_failure_after_the_call_does_not_wait_for_the_next_start() {
    let mut life = Life::new();
    let at = ana();
    life.connects(&at);
    life.heard(&at, 4);
    // It fails, and the call ends before a new instance is there.
    life.ends();
    life.world
        .sounds
        .borrow_mut()
        .get_mut(&at.call)
        .unwrap()
        .ended = true;
    life.ready(ReadyReason::Restarted);
    assert_eq!(life.state(&at, STEM), State::Recording);
    life.event(Life::changed(&at, "ended"));
    assert_eq!(life.state(&at, STEM), State::Done);

    // And while the provider had it.
    let other = call("ana", "2");
    life.world.slow.set(true);
    life.has_call(&other, 4);
    life.ends();
    life.world.slow.set(false);
    life.ready(ReadyReason::Restarted);
    assert_eq!(life.band(&other), [TITLE, "4 seconds", OPEN]);
}

#[test]
fn a_cleared_chat_gets_no_transcript_back() {
    let mut life = Life::new();
    let at = ana();
    life.world.slow.set(true);
    life.has_call(&at, 4);
    let clears = |life: &Life| {
        life.world.records.borrow_mut().clear();
        life.world.stored.borrow_mut().clear();
        life.world.session.borrow_mut().clear();
    };
    clears(&life);
    life.world.slow.set(false);
    life.goes_on();
    assert!(life.world.records.borrow().is_empty());
    assert_eq!(life.band(&at), [""; 0]);
    // The files are the user's, and are finished.
    assert_eq!(life.world.meta(STEM).state, State::Done);
    assert!(life.world.file(&format!("{STEM}.md")).is_some());

    // The same when Parlo was closed in between.
    let other = call("ana", "2");
    life.world.slow.set(true);
    life.has_call(&other, 4);
    clears(&life);
    life.world.slow.set(false);
    life.opens_again();
    assert!(life.world.records.borrow().is_empty());
    assert!(life.world.stored.borrow().is_empty());
    assert_eq!(
        life.world.meta(&STEM.replace("9F31", "2")).state,
        State::Done
    );
}

#[test]
fn a_chat_that_is_removed_during_its_call_keeps_the_recording() {
    let mut life = Life::new();
    let at = ana();
    life.connects(&at);
    life.heard(&at, 3);
    life.world.records.borrow_mut().clear();
    life.world.gone.borrow_mut().push(at.chat.clone());
    // Its record is gone, and its first file is not overwritten.
    life.ends();
    life.ready(ReadyReason::Restarted);
    life.event(Life::changed(&at, "active"));
    life.heard(&at, 3);
    life.hangs_up(&at);
    assert_eq!(life.world.meta(STEM).state, State::Done);
    let seconds = life.world.meta(STEM).duration.unwrap();
    assert!((5..=6).contains(&seconds), "{seconds}");
    assert!(life.world.file(&format!("{STEM}.2.ogg")).is_some());
    assert!(life.world.records.borrow().is_empty());
}

#[test]
fn a_chats_calls_are_listed_newest_first_from_every_folder() {
    let life = Life::new();
    let at = ana();
    life.has_call(&at, 4);
    // Recorded by Parlo while this was a part of it, in a folder used before.
    let mut meta = Meta::new(&at.chat, "OLD", BEGAN - 86_400, false);
    meta.state = State::Failed;
    meta.duration = Some(65);
    let old = format!("{FOLDER}/2023-11-13_19-13-20_OLD");
    for (path, bytes) in [
        (format!("{old}.json"), meta.write().into_bytes()),
        (format!("{old}.ogg"), recording(65)),
        (format!("{FOLDER}/notes.json"), b"{}".to_vec()),
    ] {
        let mut files = life.world.files.borrow_mut();
        files.insert(in_root("r_0", &path), bytes);
    }
    // Someone else's.
    life.has_call(&call("rui", "R"), 3);

    let shown = life.opens_list("ana");
    assert_eq!(
        shown,
        [
            "Ana",
            "{moment}",
            "0:04",
            "<sound 1>",
            "[Save a copy]",
            OPEN,
            "{moment}",
            "1:05 · The transcription failed.",
            "<sound 1>",
            "[Save a copy]",
        ]
    );
    let dialog = life.world.dialog.borrow().clone().unwrap();
    let chat = UiKey::Chat(ChatRef {
        account: "1".into(),
        chat: at.chat.clone(),
    });
    for label in ["Save a copy", "Open transcript"] {
        let action = action_of(&dialog, label).unwrap();
        life.act("dialog@1", chat.clone(), &action);
    }
    assert_eq!(*life.world.saved.borrow(), ["2023-11-14_19-13-20_9F31.ogg"]);
    assert_eq!(*life.world.opened.borrow(), [format!("{STEM}.md")]);

    let none = life.opens_list("bia");
    assert_eq!(none, ["Bia", "No recorded calls with this chat yet."]);
}

#[test]
fn a_list_too_long_to_draw_has_the_newest() {
    let life = Life::new();
    for number in 0..40 {
        let mut meta = Meta::new(
            "ana@s.whatsapp.net",
            &format!("C{number}"),
            BEGAN + number,
            true,
        );
        meta.state = State::Recorded;
        let path = format!("{FOLDER}/{number}.json");
        life.world.put(&path, meta.write());
    }
    life.world.largest.set(Some(8_000));
    let shown = life.opens_list("ana");
    assert!(shown[1].starts_with("Only the newest"), "{shown:?}");
    assert!((6..80).contains(&shown.len()), "{}", shown.len());
}

#[test]
fn closing_the_list_while_it_loads_is_no_failure() {
    let life = Life::new();
    let calls = life.world.calls.get();
    life.world.ends_after.set(Some(calls + 3));
    let key = UiKey::Chat(ChatRef {
        account: "1".into(),
        chat: "ana@s.whatsapp.net".into(),
    });
    life.act("chat-menu", key, "recorded");
    let shown = life.world.dialog.borrow().as_ref().map(lines).unwrap();
    assert_eq!(shown, ["Loading…"]);
    life.world.dialog.take();
    life.world.ends_after.set(None);
    life.goes_on();
    assert_eq!(*life.world.dialog.borrow(), None);
}

/// A call that an older Parlo was killed in: only the folder knows it.
#[test]
fn a_recording_an_older_parlo_left_is_finished() {
    let mut life = Life::new();
    let stem = format!("{FOLDER}/2023-11-14_19-13-20_9F31");
    life.cut_off(&stem, 30, State::Recording);
    // Parts it left are not touched, and are no calls.
    life.world.put(&format!("{stem}.part-01.ogg"), "x");
    let read_only = format!("{FOLDER}/x.json");
    life.world.files.borrow_mut().insert(
        in_root("r_0", &read_only),
        Meta::new("ana@s.whatsapp.net", "X", 1, true).write().into(),
    );
    life.opens_again();
    let meta = life.world.meta(&stem);
    assert_eq!((meta.state, meta.duration), (State::Done, Some(30)));
    assert!(life.world.file(&format!("{stem}.md")).is_some());
    assert_eq!(life.seconds_asked(), [30]);
    assert_eq!(life.opens_list("ana")[..3], ["Ana", "{moment}", "0:30"]);
}

fn rows() -> Vec<Value> {
    let row = |id: &str, state: &str, file: bool| {
        let stem = format!("{FOLDER}/2023-11-14_19-13-20_{id}");
        let mut row = json!({
            "call": call("ana", id), "at": BEGAN * 1_000, "from-me": true, "state": state,
        });
        if file {
            row["file"] = json!({"root": "r_1", "path": format!("{stem}.ogg")});
        }
        row
    };
    let mut done = row("A", "done", true);
    done["text"] = "Hello".into();
    let mut failed = row("B", "failed", true);
    failed["error"] = "Nothing was recorded".into();
    let mut elsewhere = row("D", "done", false);
    elsewhere["text"] = "Far".into();
    vec![done, failed, row("C", "transcribing", true), elsewhere]
}

fn old_files(life: &Life) {
    for (id, state) in [
        ("A", State::Done),
        ("B", State::Failed),
        ("C", State::Transcribing),
    ] {
        let stem = format!("{FOLDER}/2023-11-14_19-13-20_{id}");
        let mut meta = Meta::new("ana@s.whatsapp.net", id, BEGAN, true);
        meta.state = state;
        meta.duration = Some(20);
        life.world.put(&format!("{stem}.json"), meta.write());
        life.world.put(&format!("{stem}.ogg"), recording(20));
    }
}

#[test]
fn the_calls_from_before_come_along_whatever_cuts_it_short() {
    let mut after = 0;
    loop {
        let mut life = Life::new();
        old_files(&life);
        life.world.old.replace(Some(rows()));
        life.world.ends_after.set(Some(after));
        life.ready(ReadyReason::Enabled);
        let ended = life.world.is_over();
        life.ends();
        // Until it is finished, `ready` comes again at each start.
        life.ready(ReadyReason::Restarted);
        let band = |id| life.band(&call("ana", id));
        assert_eq!(band("A"), [TITLE, "Hello", OPEN], "after {after} calls");
        assert_eq!(band("B"), [TITLE, "Nothing was recorded", AGAIN]);
        assert_eq!(band("C"), [TITLE, "20 seconds", OPEN]);
        assert_eq!(band("D"), [TITLE, "Far", OPEN]);
        assert_eq!(life.world.skipped.get(), Some(false));
        assert!(life.seconds_asked().len() <= 2, "after {after} calls");
        life.clicks("message-band", &call("ana", "D"), "Open transcript");
        assert_eq!(life.world.toasts.borrow().len(), 1);
        life.clicks("message-band", &call("ana", "B"), "Try again");
        let text = life
            .world
            .file(&format!("{FOLDER}/2023-11-14_19-13-20_B.md"));
        let text = String::from_utf8(text.unwrap()).unwrap();
        assert!(text.contains(" · 0:20\n\n20 seconds"), "{text}");
        if !ended {
            return;
        }
        after += 1;
    }
}

#[test]
fn a_row_that_is_not_understood_is_said_and_a_newer_record_stays() {
    let life = Life::new();
    old_files(&life);
    let mut newer = rows();
    newer.truncate(1);
    life.world.old.replace(Some(newer.clone()));
    life.ready(ReadyReason::Enabled);
    newer[0]["text"] = "Older".into();
    newer.push(json!({"state": "?"}));
    life.world.old.replace(Some(newer));
    life.ready(ReadyReason::Enabled);
    assert_eq!(life.band(&call("ana", "A"))[1], "Hello");
    assert_eq!(life.world.skipped.get(), Some(true));
}

/// Adoption leaves recording off until the user answered the host's notice.
#[test]
fn a_call_from_before_waits_for_the_answer_to_the_notice() {
    let life = Life::new();
    life.world.set("enabled", false);
    old_files(&life);
    life.world.old.replace(Some(rows()));
    life.ready(ReadyReason::Enabled);
    let cut_off = call("ana", "C");
    assert_eq!(life.band(&call("ana", "A")), [TITLE, "Hello", OPEN]);
    assert_eq!(life.band(&cut_off), [""; 0]);
    assert_eq!(life.seconds_asked(), [0; 0]);
    life.sets("enabled", true);
    let shown = [TITLE, "Not transcribed", "[Transcribe]"];
    assert_eq!(life.band(&cut_off), shown);
    assert_eq!(life.seconds_asked(), [0; 0]);
    life.clicks("message-band", &cut_off, "Transcribe");
    assert_eq!(life.band(&cut_off), [TITLE, "20 seconds", OPEN]);
}
