//! What each delivery does. The calls are the host's ([`Host`]), and the
//! instance may end at any of them: what must last is in records.

mod adopt;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use parlo_plugin_types::{
    Accounts, ChatRef, Close, Content, Error, Event, Files, Found, Keep, MessageEdited, MessageRef,
    MessageRevoked, Messages, Node, Op, Open, Owner, Page, Query, ReadMessages, Ready, ReadyReason,
    Record, RecordRef, Schedule, ScheduleDue, SetTree, SettingRef, Tree, UiAction, UiKey, code,
    draft,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::host::{Host, HostCall};
use crate::record::{Change, PREFIX, expired, renumber, revision_of};
use crate::turns::Turns;
use crate::view::{self, Fit, Version};
use crate::{EXPIRY_INTERVAL, Revision, RevisionKind, Setting};

const BAND: &str = "message-band";
const MENU: &str = "message-menu";

/// Of a message: its band is open. Parlo closes every band when it closes, or
/// when the plugin fails, so these go then too.
const OPEN: &str = "open";
/// Of the app, a number: goes up when every menu has to be set again.
const REDRAW: &str = "redraw";
/// Of an account: the [`REDRAW`] its menus were last set for.
const DRAWN: &str = "drawn";
/// Of the app, Unix seconds: when the history was last turned off. What was
/// kept before goes, also when it is on again by the time that is done.
const OFF: &str = "off";
const EXPIRY: &str = "expiry";
const PAGE: usize = 50;

pub struct Plugin<H> {
    host: H,
    /// Held by whoever reads the versions of a message and writes them, or
    /// what is drawn of them.
    turns: Turns,
    /// The message whose versions this instance last opened a dialog with.
    dialog: RefCell<Option<MessageRef>>,
    /// The messages whose bands this instance opened. The rest of a start
    /// comes after the user's clicks, and must leave them open.
    opened: RefCell<BTreeSet<MessageRef>>,
}

/// What the records of a message say.
#[derive(Default)]
struct Kept {
    /// Oldest first.
    versions: Vec<Version>,
    open: bool,
}

impl<H: Host> Plugin<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            turns: Turns::default(),
            dialog: RefCell::default(),
            opened: RefCell::default(),
        }
    }

    /// Notes what [`Plugin::settle`] has to do, which goes on after this was
    /// answered.
    pub async fn ready(&self, ready: Ready) -> Result<(), Error> {
        // While it was off a message may have changed, which takes its menu.
        if ready.reason != ReadyReason::Restarted {
            self.redraw_all().await?;
        }
        Ok(())
    }

    /// After `ready`: files what Parlo kept while this was a part of it, and
    /// brings every open account up to date. An account that opens later has
    /// its turn at `app.started`.
    pub async fn settle(&self) {
        if let Err(error) = self.adopt().await {
            self.failed("the versions from before", &error);
        }
        let accounts = match self.call::<Accounts>(HostCall::Accounts).await {
            Ok(Accounts { accounts }) => accounts,
            Err(error) => return self.failed("the accounts", &error),
        };
        for account in accounts.iter().filter(|account| account.open) {
            if let Err(error) = self.begin(&account.account).await {
                self.failed("an account", &error);
            }
        }
        if let Err(error) = self.arm().await {
            self.failed("the next expiry", &error);
        }
    }

    pub async fn event(&self, event: Event) -> Result<(), Error> {
        match event {
            Event::MessageEdited(entry) => self.edited(entry).await,
            Event::MessageRevoked(entry) => self.revoked(entry).await,
            Event::SettingsChanged(changed) => {
                if changed.key == "enabled" && changed.value == false {
                    let at = RecordRef::new(Owner::default(), OFF);
                    let now = json!(self.host.now());
                    self.batch(vec![Op::Put(Record::new(at, now))]).await?;
                }
                self.arm().await?;
                self.sweep(None).await
            }
            Event::AppStarted(started) => {
                self.arm().await?;
                self.begin(&started.account).await
            }
            _ => Ok(()),
        }
    }

    pub async fn schedule_due(&self, _: ScheduleDue) -> Result<(), Error> {
        // First the next one: an instance that ends below does not end them.
        self.arm().await?;
        self.sweep(None).await
    }

    /// `cause` is the id of the delivery.
    pub async fn ui_action(&self, cause: &str, action: UiAction) -> Result<(), Error> {
        let unknown = || Error::new(code::INVALID_PARAMS, "unknown action");
        let UiKey::Message(message) = action.key else {
            return Err(unknown());
        };
        match action.action.as_str() {
            view::SHOW => self.show(&message).await,
            view::HIDE => self.hide(&message).await,
            view::VERSIONS => self.open_versions(&message, cause).await,
            _ => Err(unknown()),
        }
    }

    // The change log.

    async fn edited(&self, entry: MessageEdited) -> Result<(), Error> {
        let change = Change {
            seq: entry.seq,
            at: seconds(entry.at),
            from_me: entry.from_me,
            previous: entry.previous,
            current: Some(entry.current),
        };
        self.changed(&entry.message, change, Files::default()).await
    }

    async fn revoked(&self, entry: MessageRevoked) -> Result<(), Error> {
        let change = Change {
            seq: entry.seq,
            at: seconds(entry.at),
            from_me: entry.from_me,
            previous: entry.previous,
            current: None,
        };
        self.changed(&entry.message, change, entry.blobs).await
    }

    /// Every entry comes here, also one that leaves no version: the trees the
    /// message had were for what it said before.
    async fn changed(
        &self,
        message: &MessageRef,
        change: Change,
        files: Files,
    ) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        let setting = self.setting().await?;
        let mut kept = self.kept(message).await?;
        let known = kept
            .versions
            .iter()
            .map(|version| (version.key.as_str(), &version.revision));
        if let Some((key, revision)) = revision_of(&change, known, setting, self.host.now()) {
            match self.keep(message, key, &revision, files).await {
                // The message, or its chat, was removed meanwhile.
                Err(error) if error.code == code::GONE => return Ok(()),
                done => drop(done?),
            }
            kept = self.kept(message).await?;
        }
        if kept.versions.is_empty() && !kept.open {
            return Ok(());
        }
        unless_gone(self.draw(message, &kept).await)
    }

    /// Files a version. One that is there already is a success; one whose
    /// files have no room is kept without them, which is answered with `false`.
    async fn keep(
        &self,
        message: &MessageRef,
        key: String,
        revision: &Revision,
        files: Files,
    ) -> Result<bool, Error> {
        let mut record = Record::new(of_message(message, key), json!(revision));
        record.if_absent = true;
        // A preview picture is only drawn with the file it is of.
        if revision.kind == RevisionKind::Deleted && files.file.is_some() {
            record.blobs = files.into();
        }
        let with_files = !record.blobs.is_empty();
        let mut whole = true;
        let mut done = self.batch(vec![Op::Put(record.clone())]).await;
        if with_files && matches!(&done, Err(error) if error.code == code::FULL) {
            self.host
                .log("no room for a deleted message's file: kept without it");
            record.blobs = BTreeMap::new();
            done = self.batch(vec![Op::Put(record)]).await;
            whole = false;
        }
        match done {
            Err(error) if error.code == code::EXISTS => Ok(true),
            done => done.map(|()| whole),
        }
    }

    // What the user sees.

    async fn show(&self, message: &MessageRef) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        let mut kept = self.kept(message).await?;
        if !kept.versions.is_empty() {
            let open = Record::new(of_message(message, OPEN), json!(true));
            self.batch(vec![Op::Put(open)]).await?;
            self.opened.borrow_mut().insert(message.clone());
            kept.open = true;
        }
        self.draw(message, &kept).await
    }

    async fn hide(&self, message: &MessageRef) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        self.opened.borrow_mut().remove(message);
        self.set_tree(BAND, message, None, Keep::Session).await?;
        // The stored one is under it, and offers to show it.
        self.set_tree(MENU, message, None, Keep::Session).await?;
        self.batch(vec![Op::Delete(of_message(message, OPEN))])
            .await
    }

    async fn open_versions(&self, message: &MessageRef, cause: &str) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        let kept = self.kept(message).await?;
        if kept.versions.is_empty() {
            return self.draw(message, &kept).await;
        }
        let now = self.now_says(message).await?;
        self.open_dialog(message, &kept.versions, &now, Some(cause))
            .await?;
        self.dialog.replace(Some(message.clone()));
        Ok(())
    }

    /// Sets the menu and, where they are open, the band and the dialog.
    async fn draw(&self, message: &MessageRef, kept: &Kept) -> Result<(), Error> {
        let has = !kept.versions.is_empty();
        let menu = |shown| Some(Tree::Menu(view::menu(shown)));
        let stored = if has { menu(false) } else { None };
        self.set_tree(MENU, message, stored, Keep::Stored).await?;
        let in_dialog = self.dialog.borrow().as_ref() == Some(message);
        if !has {
            self.set_tree(BAND, message, None, Keep::Session).await?;
            if in_dialog {
                self.dialog.replace(None);
                let close = Close {
                    anchor: draft::DIALOG.to_owned(),
                    key: UiKey::Chat(chat_of(message)),
                };
                self.call::<Value>(HostCall::UiClose(close)).await?;
            }
            if kept.open {
                self.batch(vec![Op::Delete(of_message(message, OPEN))])
                    .await?;
            }
            return Ok(());
        }
        if !kept.open && !in_dialog {
            return Ok(());
        }
        let now = self.now_says(message).await?;
        if kept.open {
            // The one with the diff grows with two texts at most.
            for (last, fit) in tries(2) {
                let tree = Tree::Band(view::band(&kept.versions, &now, fit));
                let done = self
                    .set_tree(BAND, message, Some(tree), Keep::Session)
                    .await;
                if last || !too_large(&done) {
                    done?;
                    break;
                }
            }
            self.set_tree(MENU, message, menu(true), Keep::Session)
                .await?;
        }
        if in_dialog
            && self
                .open_dialog(message, &kept.versions, &now, None)
                .await
                .is_err()
        {
            // The user closed it.
            self.dialog.replace(None);
        }
        Ok(())
    }

    /// Opens the dialog, or without a cause changes the one that is open.
    async fn open_dialog(
        &self,
        message: &MessageRef,
        versions: &[Version],
        now: &Content,
        cause: Option<&str>,
    ) -> Result<(), Error> {
        let mut done = Ok(());
        for (_, fit) in tries(versions.len() + 1) {
            let tree: Node = view::versions(versions, now, fit);
            let open = Open {
                anchor: draft::DIALOG.to_owned(),
                key: UiKey::Chat(chat_of(message)),
                title: view::title(),
                tree,
                cause: cause.map(str::to_owned),
            };
            done = self.call::<Value>(HostCall::UiOpen(open)).await.map(drop);
            if !too_large(&done) {
                break;
            }
        }
        done
    }

    // Retention.

    /// Has the next expiry come in a day, unless nothing will expire.
    async fn arm(&self) -> Result<(), Error> {
        let setting = self.setting().await?;
        let expires = setting.enabled && setting.retention_days.is_some();
        let schedule = Schedule {
            key: EXPIRY.to_owned(),
            account: None,
            at: expires.then(|| (self.host.now() + EXPIRY_INTERVAL) * 1_000),
        };
        self.call::<Value>(HostCall::Schedule(schedule))
            .await
            .map(drop)
    }

    /// Deletes the versions past their retention, of one account or of all:
    /// every one while the history is off.
    async fn sweep(&self, account: Option<&str>) -> Result<(), Error> {
        let mut after = None;
        let mut done = Ok(());
        loop {
            let _turn = self.turns.turn().await;
            let setting = self.setting().await?;
            let now = self.host.now();
            let page = self.page(account, None, PREFIX, after).await?;
            let keys = page.records.iter().map(|record| record.at.key.as_str());
            let gone = expired(setting, now, keys);
            // One account that fails does not keep the others' versions.
            if let Err(error) = self.expire(&page.records[..gone], setting, now).await {
                done = Err(error);
            }
            after = page.after;
            if gone < page.records.len() || after.is_none() {
                return done;
            }
        }
    }

    async fn expire(&self, records: &[Record], setting: Setting, now: i64) -> Result<(), Error> {
        let messages: BTreeSet<_> = records.iter().filter_map(message_of).collect();
        for message in messages {
            // First what is drawn: a menu left behind by an instance that ends
            // here would have nothing to show.
            let drawn = async {
                let mut kept = self.kept(message).await?;
                kept.versions
                    .retain(|version| expired(setting, now, [version.key.as_str()]) == 0);
                self.draw(message, &kept).await
            };
            if let Err(error) = unless_gone(drawn.await) {
                self.failed("a menu", &error);
            }
        }
        let mut accounts: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for record in records {
            let account = message_of(record).map(|message| &message.account);
            let ops = accounts.entry(account).or_default();
            ops.push(Op::Delete(record.at.clone()));
        }
        let mut done = Ok(());
        for ops in accounts.into_values() {
            if let Err(error) = self.batch(ops).await {
                done = Err(error);
            }
        }
        done
    }

    // Starting.

    /// An account that just opened, or a plugin that just started.
    async fn begin(&self, account: &str) -> Result<(), Error> {
        self.forget_open(account).await?;
        self.sweep(Some(account)).await?;
        self.redraw(account).await
    }

    async fn forget_open(&self, account: &str) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        let mut after = None;
        loop {
            let page = self.page(Some(account), None, OPEN, after).await?;
            let mut left = page.records;
            left.retain(|open| {
                message_of(open).is_none_or(|message| !self.opened.borrow().contains(message))
            });
            if !left.is_empty() {
                let ops = left.into_iter().map(|open| Op::Delete(open.at));
                self.batch(ops.collect()).await?;
            }
            after = page.after;
            if after.is_none() {
                return Ok(());
            }
        }
    }

    async fn redraw_all(&self) -> Result<(), Error> {
        let at = RecordRef::new(Owner::default(), REDRAW);
        let last: Option<u64> = self.call(HostCall::StoreGet(at.clone())).await?;
        let next = json!(last.unwrap_or(0) + 1);
        self.batch(vec![Op::Put(Record::new(at, next))]).await
    }

    /// Sets the menus of every message with versions, once for each
    /// [`REDRAW`].
    async fn redraw(&self, account: &str) -> Result<(), Error> {
        let wanted = HostCall::StoreGet(RecordRef::new(Owner::default(), REDRAW));
        let wanted: Option<u64> = self.call(wanted).await?;
        let drawn = RecordRef::of_account(account, DRAWN);
        if wanted == self.call(HostCall::StoreGet(drawn.clone())).await? {
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        let mut after = None;
        loop {
            let page = self.page(Some(account), None, PREFIX, after).await?;
            for message in page.records.iter().filter_map(message_of) {
                if seen.insert(message.clone()) {
                    unless_gone(self.renew(message).await)?;
                }
            }
            after = page.after;
            if after.is_none() {
                break;
            }
        }
        self.batch(vec![Op::Put(Record::new(drawn, json!(wanted)))])
            .await
    }

    async fn renew(&self, message: &MessageRef) -> Result<(), Error> {
        let _turn = self.turns.turn().await;
        let mut kept = self.kept(message).await?;
        let changed = renumber(
            kept.versions
                .iter_mut()
                .map(|version| &mut version.revision),
        );
        let ops: Vec<_> = kept
            .versions
            .iter()
            .zip(changed)
            .filter(|(_, changed)| *changed)
            .map(|(version, _)| {
                let at = of_message(message, version.key.as_str());
                let mut record = Record::new(at, json!(version.revision));
                record.blobs = version.blobs.clone().into();
                Op::Put(record)
            })
            .collect();
        if !ops.is_empty() {
            self.batch(ops).await?;
        }
        self.draw(message, &kept).await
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

    async fn page(
        &self,
        account: Option<&str>,
        owner: Option<Owner>,
        prefix: &str,
        after: Option<String>,
    ) -> Result<Page, Error> {
        self.call(HostCall::StoreList(Query {
            account: account.map(str::to_owned),
            owner,
            prefix: prefix.to_owned(),
            after,
            limit: Some(PAGE),
            shared: None,
        }))
        .await
    }

    /// The records of a message. One this version cannot read is skipped.
    async fn kept(&self, message: &MessageRef) -> Result<Kept, Error> {
        let mut kept = Kept::default();
        let mut after = None;
        loop {
            let owner = Some(Owner::Message(message.clone()));
            let page = self.page(None, owner, "", after).await?;
            for Record {
                at, value, blobs, ..
            } in page.records
            {
                if at.key == OPEN {
                    kept.open = true;
                } else if at.key.starts_with(PREFIX)
                    && let Ok(revision) = serde_json::from_value(value)
                {
                    let blob = |name: &str| blobs.get(name).cloned();
                    kept.versions.push(Version {
                        key: at.key,
                        revision,
                        blobs: Files {
                            file: blob("file"),
                            thumbnail: blob("thumbnail"),
                        },
                    });
                }
            }
            after = page.after;
            if after.is_none() {
                return Ok(kept);
            }
        }
    }

    async fn setting(&self) -> Result<Setting, Error> {
        let enabled: Option<bool> = self.setting_of("enabled").await?;
        let retention: Option<String> = self.setting_of("retention").await?;
        let days: Option<i64> = self.setting_of("days").await?;
        let off = HostCall::StoreGet(RecordRef::new(Owner::default(), OFF));
        Ok(Setting {
            off: self.call(off).await?,
            ..Setting::read(
                enabled.unwrap_or_default(),
                &retention.unwrap_or_default(),
                days,
            )
        })
    }

    async fn setting_of<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, Error> {
        let key = key.to_owned();
        self.call(HostCall::StoreSetting(SettingRef { key, chat: None }))
            .await
    }

    /// The message as it is now.
    async fn now_says(&self, message: &MessageRef) -> Result<Content, Error> {
        let read = ReadMessages {
            messages: vec![message.clone()],
            copy: false,
        };
        let Messages { messages } = self.call(HostCall::MessagesRead(read)).await?;
        match messages.into_iter().next() {
            Some(Found::Message(message)) => Ok(message.content),
            Some(Found::Error(error)) => Err(error),
            None => Err(Error::new(code::GONE, "no such message")),
        }
    }

    async fn set_tree(
        &self,
        anchor: &str,
        message: &MessageRef,
        tree: Option<Tree>,
        keep: Keep,
    ) -> Result<(), Error> {
        self.call::<Value>(HostCall::UiSet(SetTree {
            anchor: anchor.to_owned(),
            key: UiKey::Message(message.clone()),
            tree,
            keep,
            at: None,
        }))
        .await
        .map(drop)
    }
}

/// The ways to draw a tree of this many texts, and whether each is the last.
fn tries(texts: usize) -> impl Iterator<Item = (bool, Fit)> {
    let each = Fit::each(texts);
    let last = each.len() - 1;
    each.into_iter()
        .enumerate()
        .map(move |(index, fit)| (index == last, fit))
}

fn too_large(done: &Result<(), Error>) -> bool {
    matches!(done, Err(error) if error.code == code::TOO_LARGE)
}

/// Nothing is left to do for a message that was removed, or that the plugin
/// may not see any more.
fn unless_gone(done: Result<(), Error>) -> Result<(), Error> {
    match done {
        Err(error) if matches!(error.code.as_str(), code::GONE | code::OUT_OF_SCOPE) => Ok(()),
        done => done,
    }
}

fn seconds(at: i64) -> i64 {
    at.div_euclid(1_000)
}

fn of_message(message: &MessageRef, key: impl Into<String>) -> RecordRef {
    RecordRef::new(Owner::Message(message.clone()), key)
}

fn message_of(record: &Record) -> Option<&MessageRef> {
    match &record.at.owner {
        Owner::Message(message) => Some(message),
        _ => None,
    }
}

fn chat_of(message: &MessageRef) -> ChatRef {
    ChatRef {
        account: message.account.clone(),
        chat: message.chat.clone(),
    }
}
