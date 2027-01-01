//! What each delivery does. The calls are the host's ([`Host`]), and the
//! instance may end at any of them: what must last is in records and in the
//! user's folder.
//!
//! A call's `.json` is written before its record, so a record that says that
//! nothing is left to do is never ahead of the folder.

mod adopt;
mod recordings;
mod transcripts;

use std::cell::RefCell;
use std::collections::BTreeSet;

use jiff::tz::TimeZone;
use parlo_plugin_types::{
    Accounts, CallChanged, CallPhase, CallRef, Chat, ChatRef, Error, Event, FileEntry, FileList,
    Folder, GetChat, Info, Keep, ListFiles, Node, Op, Open, OpenBlob, OpenFile, OpenOutside,
    OpenedFile, Owner, Page, PauseCall, Query, Ready, ReadyReason, Record as Stored, RecordRef,
    SaveFile, Saved, SetTree, SettingRef, SettingsChanged, Star, Toast, Tone, Tree, UiAction,
    UiKey, WriteFile, code, draft,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::host::{Host, HostCall, Source};
use crate::store::{self, Listed, Meta};
use crate::turns::Turns;
use crate::{Record, State, texts, view};

pub use recordings::Session;

const BAND: &str = "message-band";
const MENU: &str = "chat-menu";

/// Of a call: its [`Record`].
const CALL: &str = "call";
/// Of a call that is up: the user paused its recording.
const PAUSED: &str = "paused";

const PAGE: usize = 50;
const FILES: usize = 500;
/// Transcriptions under way at once. Each holds a part in memory.
const AT_ONCE: usize = 3;
/// Bytes of a `.json`.
const LARGEST_META: usize = 64 * 1024;

pub struct Plugin<H> {
    host: H,
    /// The calls this instance records.
    active: RefCell<BTreeSet<CallRef>>,
    /// Those it has transcribed.
    running: RefCell<BTreeSet<CallRef>>,
    transcribing: Turns,
    /// Two of them would pick up the same calls.
    recovering: Turns,
}

/// What goes on after a delivery was answered, in a task of its own.
pub enum Work<H: Host> {
    /// The rest of a start: what was kept from before, and what was cut off.
    Settle(ReadyReason),
    /// An account opened: what was cut off when Parlo last ended.
    Recover(String),
    Record(Box<Session<H>>),
    Transcribe(Box<Job>),
}

/// A call that was recorded, and what is known of it.
#[derive(Clone, Debug)]
pub struct Job {
    at: CallRef,
    record: Record,
    meta: Meta,
    /// Its record is there. Without one, as after its chat was cleared, only
    /// its files go on.
    kept: bool,
}

impl<H: Host> Plugin<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            active: RefCell::default(),
            running: RefCell::default(),
            transcribing: Turns::new(AT_ONCE),
            recovering: Turns::new(1),
        }
    }

    pub async fn ready(&self, ready: Ready) -> Result<Vec<Work<H>>, Error> {
        let menu = Tree::Menu(view::menu(false));
        let every = UiKey::Default(Star::Star);
        self.set_tree(MENU, every, Some(menu), Keep::Stored).await?;
        Ok(vec![Work::Settle(ready.reason)])
    }

    pub async fn event(&self, event: Event) -> Result<Vec<Work<H>>, Error> {
        match event {
            Event::CallChanged(changed) => self.call_changed(changed).await,
            Event::AppStarted(started) => Ok(vec![Work::Recover(started.account)]),
            Event::SettingsChanged(SettingsChanged { key, .. })
                if ["enabled", "transcribe"].contains(&key.as_str()) =>
            {
                // "Transcribe" and "Try again" come and go with them.
                self.redraw(None, |record| {
                    matches!(record.state, State::Recorded | State::Failed)
                })
                .await?;
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }

    /// `cause` is the id of the delivery.
    pub async fn ui_action(&self, cause: &str, action: UiAction) -> Result<Vec<Work<H>>, Error> {
        match (action.action.as_str(), action.key) {
            (view::PAUSE, UiKey::Call(at)) => self.pause(&at, true).await?,
            (view::RESUME, UiKey::Call(at)) => self.pause(&at, false).await?,
            (view::RETRY, UiKey::Call(at)) => return self.retry(at).await,
            (view::OPEN, UiKey::Call(at)) => {
                if let Some(record) = self.record(&at).await? {
                    let path = store::transcript_path(&record.stem);
                    self.open_file(record.root, path, cause).await;
                }
            }
            (view::RECORDED, UiKey::Chat(chat)) => self.list_calls(&chat, cause).await?,
            (action, _) => {
                let mut parts = action.splitn(3, '/').map(str::to_owned);
                match (parts.next().as_deref(), parts.next(), parts.next()) {
                    (Some(view::SAVE_FILE), Some(root), Some(path)) => {
                        self.save_copy(root, path, cause).await;
                    }
                    (Some(view::OPEN_FILE), Some(root), Some(path)) => {
                        self.open_file(root, path, cause).await;
                    }
                    _ => return Err(Error::new(code::INVALID_PARAMS, "unknown action")),
                }
            }
        }
        Ok(Vec::new())
    }

    /// Does what a delivery left to do, and says what that leaves in turn.
    pub async fn work(&self, work: Work<H>) -> Vec<Work<H>> {
        match work {
            Work::Settle(reason) => self.settle(reason).await,
            Work::Recover(account) => self.recover(&account, true).await,
            Work::Record(session) => self.record_call(*session).await,
            Work::Transcribe(job) => {
                self.transcribe(*job).await;
                Vec::new()
            }
        }
    }

    async fn settle(&self, reason: ReadyReason) -> Vec<Work<H>> {
        if let Err(error) = self.adopt().await {
            self.failed("the calls from before", &error);
        }
        // After a failure the trees are as they were, but for those of the
        // transcriptions that begin again.
        if reason != ReadyReason::Restarted
            && let Err(error) = self.redraw(None, |_| true).await
        {
            self.failed("the bands", &error);
        }
        let accounts = match self.call::<Accounts>(HostCall::Accounts).await {
            Ok(Accounts { accounts }) => accounts,
            Err(error) => {
                self.failed("the accounts", &error);
                return Vec::new();
            }
        };
        let mut work = Vec::new();
        for account in accounts.iter().filter(|account| account.open) {
            // After a failure a call may still be up: its event comes again.
            let whole = reason != ReadyReason::Restarted;
            work.extend(self.recover(&account.account, whole).await);
        }
        work
    }

    async fn call_changed(&self, changed: CallChanged) -> Result<Vec<Work<H>>, Error> {
        // A call joined through a link belongs to no chat.
        let Some(at) = changed.at().filter(|_| !changed.link) else {
            return Ok(Vec::new());
        };
        match changed.phase {
            CallPhase::Active if changed.audio => Ok(self.begin(at, &changed).await),
            CallPhase::Ended => self.over(at).await,
            _ => Ok(Vec::new()),
        }
    }

    // What the user sees.

    /// Files what became of a call, then shows it.
    async fn settle_on(&self, job: &mut Job) {
        job.record.undrawn = !job.record.state.is_unfinished();
        self.save(job).await;
        self.show(job).await;
    }

    /// The band under a call, as its record says, and its chat's menu. One
    /// that was cleared meanwhile has no record any more, and gets none.
    async fn show(&self, job: &mut Job) {
        if !job.kept || !job.record.undrawn {
            return;
        }
        let drawn = async {
            let transcribes = self.transcribes().await?;
            self.draw(&job.at, &job.record, transcribes).await?;
            self.offer(&job.at).await
        };
        if let Err(error) = unless_gone(drawn.await) {
            self.failed("a band", &error);
        }
        job.record.undrawn = false;
        self.keep(job).await;
    }

    async fn draw(&self, at: &CallRef, record: &Record, transcribes: bool) -> Result<(), Error> {
        let band = view::band(record, transcribes).map(Tree::Band);
        let key = UiKey::Call(at.clone());
        self.set_tree(BAND, key, band, Keep::Stored).await
    }

    /// "Recorded calls" in the menu of a chat that has some.
    async fn offer(&self, at: &CallRef) -> Result<(), Error> {
        let menu = Tree::Menu(view::menu(true));
        let key = UiKey::Chat(chat_of(at));
        self.set_tree(MENU, key, Some(menu), Keep::Stored).await
    }

    /// Sets the bands of the finished calls that `wanted` picks.
    async fn redraw(
        &self,
        account: Option<&str>,
        wanted: impl Fn(&Record) -> bool,
    ) -> Result<(), Error> {
        let transcribes = self.transcribes().await?;
        let mut offered = BTreeSet::new();
        let mut after = None;
        loop {
            let page = self.page(account, after).await?;
            for (at, record) in page.records.into_iter().filter_map(read) {
                if record.state.is_unfinished() || !wanted(&record) {
                    continue;
                }
                unless_gone(self.draw(&at, &record, transcribes).await)?;
                if offered.insert(chat_of(&at)) {
                    unless_gone(self.offer(&at).await)?;
                }
            }
            after = page.after;
            if after.is_none() {
                return Ok(());
            }
        }
    }

    async fn toast(&self, text: parlo_plugin_types::Label) {
        let toast = Toast {
            text,
            tone: Tone::Danger,
            chat: None,
        };
        if let Err(error) = self.call::<Value>(HostCall::UiToast(toast)).await {
            self.failed("a notice", &error);
        }
    }

    // The list of a chat's calls.

    async fn list_calls(&self, chat: &ChatRef, cause: &str) -> Result<(), Error> {
        self.open_list(chat, view::loading(), Some(cause)).await?;
        let name = self.chat_name(chat).await;
        let name = name.unwrap_or_else(|| chat.chat.clone());
        let mut calls = Vec::new();
        for folder in self.folders().await? {
            // One folder that is not there now does not hide the others.
            match self.calls_in(&folder.root, chat).await {
                Ok(found) => calls.extend(found),
                Err(error) => self.failed("a folder of recordings", &error),
            }
        }
        store::sort(&mut calls);
        let mut most = calls.len();
        loop {
            let tree = view::recorded(&name, &calls[..most], calls.len());
            match self.open_list(chat, tree, None).await {
                Err(error) if error.code == code::TOO_LARGE && most > 1 => most /= 2,
                // The user closed it meanwhile.
                Err(error) if [code::NOT_OPEN, code::NEEDS_GESTURE].contains(&&*error.code) => {
                    return Ok(());
                }
                done => return done,
            }
        }
    }

    async fn open_list(
        &self,
        chat: &ChatRef,
        tree: Node,
        cause: Option<&str>,
    ) -> Result<(), Error> {
        let open = HostCall::UiOpen(Open {
            anchor: draft::DIALOG.to_owned(),
            key: UiKey::Chat(chat.clone()),
            title: texts::RECORDED.into(),
            tree,
            cause: cause.map(str::to_owned),
        });
        self.call::<Value>(open).await.map(drop)
    }

    async fn calls_in(&self, root: &str, chat: &ChatRef) -> Result<Vec<Listed>, Error> {
        let folder = store::contact_folder(&chat.account, &chat.chat);
        let entries = self.files(root, &folder).await?;
        let paths = entries.iter().filter(|entry| !entry.folder);
        let mut calls = Vec::new();
        for (stem, files) in store::calls(paths.map(|entry| entry.path.as_str())) {
            // Another chat's id can be the same as a folder's name.
            if let Some(meta) = self.meta(root, &stem).await
                && meta.chat == chat.chat
            {
                calls.push(Listed {
                    root: root.to_owned(),
                    stem,
                    meta,
                    files,
                });
            }
        }
        Ok(calls)
    }

    async fn save_copy(&self, root: String, path: String, cause: &str) {
        let save = HostCall::FilesSave(SaveFile {
            name: store::file_name(&path).to_owned(),
            root,
            path,
            cause: cause.to_owned(),
        });
        // Not saved is the user's answer, too.
        if let Err(error) = self.call::<Saved>(save).await {
            self.failed("a copy", &error);
            let missing = error.code == code::NOT_FOUND;
            let reason = texts::reason(&error);
            self.toast(if missing {
                texts::NO_RECORDING.into()
            } else {
                reason
            })
            .await;
        }
    }

    async fn open_file(&self, root: String, path: String, cause: &str) {
        let open = HostCall::FilesOpenExternal(OpenOutside {
            root,
            path,
            cause: cause.to_owned(),
        });
        if let Err(error) = self.call::<Value>(open).await {
            self.failed("a transcript to open", &error);
            // Its folder may be gone too, or not be the plugin's any more.
            let gone = [code::NOT_FOUND, code::OUT_OF_SCOPE, code::INVALID_PARAMS];
            self.toast(if gone.contains(&error.code.as_str()) {
                texts::NO_FILE.into()
            } else {
                texts::reason(&error)
            })
            .await;
        }
    }

    // Records.

    async fn record(&self, at: &CallRef) -> Result<Option<Record>, Error> {
        let value: Value = self.call(HostCall::StoreGet(of_call(at, CALL))).await?;
        Ok(serde_json::from_value(value).ok())
    }

    async fn page(&self, account: Option<&str>, after: Option<String>) -> Result<Page, Error> {
        self.call(HostCall::StoreList(Query {
            account: account.map(str::to_owned),
            prefix: CALL.to_owned(),
            after,
            limit: Some(PAGE),
            ..Query::default()
        }))
        .await
    }

    /// Writes what is known of a call to its record. One that went with its
    /// chat does not come back.
    async fn keep(&self, job: &mut Job) {
        if !job.kept {
            return;
        }
        let mut record = Stored::new(of_call(&job.at, CALL), json!(job.record));
        record.if_present = true;
        match self.batch(vec![Op::Put(record)]).await {
            Err(error) if error.code == code::GONE => job.kept = false,
            Err(error) => self.failed("a record", &error),
            Ok(()) => {}
        }
    }

    /// The same, after its `.json`.
    async fn save(&self, job: &mut Job) {
        job.meta.state = job.record.state;
        job.meta.duration = job.record.seconds;
        job.meta.error = job.record.error.as_ref().map(texts::english);
        self.write_meta(&job.record, &job.meta).await;
        self.keep(job).await;
    }

    async fn write_meta(&self, record: &Record, meta: &Meta) {
        let path = store::meta_path(&record.stem);
        if let Err(error) = self.write(&record.root, path, meta.write()).await {
            self.failed("a call's details", &error);
        }
    }

    /// What the `.json` of a call says.
    async fn meta(&self, root: &str, stem: &str) -> Option<Meta> {
        let read = async {
            let file = self.open(root, &store::meta_path(stem)).await?;
            let mut source = self.host.read(whole(file.blob)).await?;
            let mut bytes = Vec::new();
            while let Some(piece) = source.next().await {
                bytes.extend(piece);
                if bytes.len() > LARGEST_META {
                    return Err(Error::new(code::TOO_LARGE, "no call's details"));
                }
            }
            Ok(bytes)
        };
        match read.await {
            Ok(bytes) => Meta::read(&bytes),
            Err(error) => {
                self.failed("a call's details", &error);
                None
            }
        }
    }

    /// The same, or what the record knows of it.
    async fn meta_of(&self, at: &CallRef, record: &Record) -> Meta {
        let found = self.meta(&record.root, &record.stem).await;
        found.unwrap_or_else(|| Meta {
            duration: record.seconds,
            state: record.state,
            ..Meta::new(&at.chat, &at.call, record.began, record.from_me)
        })
    }

    // Settings.

    async fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, Error> {
        self.call(HostCall::StoreSetting(SettingRef {
            key: key.to_owned(),
            chat: None,
        }))
        .await
    }

    /// Whether recordings are transcribed: never without recording.
    async fn transcribes(&self) -> Result<bool, Error> {
        Ok(self.setting("enabled").await? == Some(true)
            && self.setting("transcribe").await? == Some(true))
    }

    async fn folders(&self) -> Result<Vec<Folder>, Error> {
        Ok(self.setting("folder").await?.unwrap_or_default())
    }

    async fn zone(&self) -> TimeZone {
        match self.call::<Info>(HostCall::Info).await {
            Ok(info) => store::zone(&info.time_zone),
            Err(error) => {
                self.failed("the time zone", &error);
                TimeZone::UTC
            }
        }
    }

    async fn chat_name(&self, chat: &ChatRef) -> Option<String> {
        let get = HostCall::Chat(GetChat { chat: chat.clone() });
        match self.call::<Chat>(get).await {
            Ok(chat) => Some(chat.name).filter(|name| !name.trim().is_empty()),
            Err(error) => {
                self.failed("a chat", &error);
                None
            }
        }
    }

    // Files.

    async fn open(&self, root: &str, path: &str) -> Result<OpenedFile, Error> {
        self.call(HostCall::FilesOpen(OpenFile {
            root: Some(root.to_owned()),
            path: path.to_owned(),
        }))
        .await
    }

    async fn write(&self, root: &str, path: String, text: String) -> Result<(), Error> {
        let write = HostCall::FilesWrite(WriteFile {
            root: root.to_owned(),
            path,
            text,
        });
        self.call::<Value>(write).await.map(drop)
    }

    /// One level of a folder. One that is not there is empty.
    async fn files(&self, root: &str, path: &str) -> Result<Vec<FileEntry>, Error> {
        let mut entries = Vec::new();
        let mut after = None;
        loop {
            let list = HostCall::FilesList(ListFiles {
                root: root.to_owned(),
                path: Some(path.to_owned()),
                after,
                limit: FILES,
            });
            let page: FileList = match self.call(list).await {
                Err(error) if error.code == code::NOT_FOUND => return Ok(entries),
                page => page?,
            };
            entries.extend(page.entries);
            after = page.after;
            if after.is_none() {
                return Ok(entries);
            }
        }
    }

    // Calls.

    async fn call<T: DeserializeOwned>(&self, call: HostCall) -> Result<T, Error> {
        let answer = self.host.call(call).await?;
        serde_json::from_value(answer)
            .map_err(|_| Error::new(code::FAILED, "Parlo's answer was not understood"))
    }

    fn failed(&self, what: &str, error: &Error) {
        self.host.log(&format!("{what}: {}", error.code));
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        self.call::<Value>(HostCall::StoreBatch(ops))
            .await
            .map(drop)
    }

    async fn set_tree(
        &self,
        anchor: &str,
        key: UiKey,
        tree: Option<Tree>,
        keep: Keep,
    ) -> Result<(), Error> {
        let set = HostCall::UiSet(SetTree {
            anchor: anchor.to_owned(),
            key,
            tree,
            keep,
            at: None,
        });
        self.call::<Value>(set).await.map(drop)
    }

    async fn hand_over(&self, at: &CallRef, paused: bool) -> Result<(), Error> {
        let pause = HostCall::Pause(PauseCall {
            account: at.account.clone(),
            call: at.call.clone(),
            paused,
        });
        self.call::<Value>(pause).await.map(drop)
    }
}

fn of_call(at: &CallRef, key: &str) -> RecordRef {
    RecordRef::new(Owner::Call(at.clone()), key)
}

fn chat_of(at: &CallRef) -> ChatRef {
    ChatRef {
        account: at.account.clone(),
        chat: at.chat.clone(),
    }
}

/// A call's record; one this version cannot read is skipped.
fn read(stored: Stored) -> Option<(CallRef, Record)> {
    let Owner::Call(at) = stored.at.owner else {
        return None;
    };
    let record = serde_json::from_value(stored.value).ok()?;
    (stored.at.key == CALL).then_some((at, record))
}

fn whole(blob: String) -> OpenBlob {
    OpenBlob {
        blob,
        ..OpenBlob::default()
    }
}

/// The call went meanwhile, with its chat.
fn unless_gone(done: Result<(), Error>) -> Result<(), Error> {
    match done {
        Err(error) if matches!(error.code.as_str(), code::GONE | code::OUT_OF_SCOPE) => Ok(()),
        done => done,
    }
}
