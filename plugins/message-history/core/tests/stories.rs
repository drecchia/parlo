//! Whole stories against a small host that keeps records, files, trees and
//! the change log as the contract says, and can end the instance at any call.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::{Future, pending, poll_fn};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use message_history_core::{Host, HostCall, Plugin};
use parlo_plugin_types::{
    Arg, Content, Error, Event, Files, Found, Keep, Label, MenuItem, Message, MessageRef, Messages,
    Node, Op, Owner, Page, Ready, ReadyReason, Record, RecordRef, Tone, Tree, UiAction, UiKey,
    code,
};
use serde_json::{Value, json};

const DAY: i64 = 86_400;
const START: i64 = 1_795_000_000;
const EDITED: [&str; 2] = ["Previous version · {moment}", "at [-five-][+six+]"];

struct Stored {
    record: Record,
    /// What its blobs hold, by their names.
    files: BTreeMap<String, String>,
}

/// What outlives an instance.
struct World {
    now: Cell<i64>,
    settings: RefCell<BTreeMap<String, Value>>,
    messages: RefCell<BTreeMap<MessageRef, Content>>,
    records: RefCell<BTreeMap<(String, String), Stored>>,
    /// By anchor and message, with what the message said then.
    stored: RefCell<BTreeMap<(String, MessageRef), (Tree, Content)>>,
    session: RefCell<BTreeMap<(String, MessageRef), (Tree, Content)>>,
    dialog: RefCell<Option<Node>>,
    schedule: Cell<Option<i64>>,
    /// What Parlo kept from before, while it is not filed.
    old: RefCell<Option<Vec<Value>>>,
    /// What the end of the adoption said was left out.
    skipped: Cell<Option<bool>>,
    /// Bytes a tree may have.
    largest: Cell<usize>,
    room: Cell<bool>,
    seq: Cell<u64>,
    /// Messages cannot be read yet.
    slow: Cell<bool>,

    instance: Cell<u32>,
    calls: Cell<usize>,
    /// The instance ends at the call after this many.
    ends_after: Cell<Option<usize>>,
}

struct Fake(Rc<World>);

/// Parlo with the plugin running in it.
struct Life {
    world: Rc<World>,
    plugin: Plugin<Fake>,
}

fn message(id: &str) -> MessageRef {
    MessageRef {
        // Of another account, to have two.
        account: if id.starts_with("shop") { "2" } else { "1" }.into(),
        chat: "ana".into(),
        id: id.into(),
    }
}

fn text(text: &str) -> Content {
    Content::Text { text: text.into() }
}

fn photo(caption: &str) -> Content {
    serde_json::from_value(json!({"kind": "image", "caption": caption, "size": 2048})).unwrap()
}

fn account_of(at: &RecordRef) -> Option<&str> {
    match &at.owner {
        Owner::Message(message) => Some(&message.account),
        _ => at.account.as_deref(),
    }
}

fn place(at: &RecordRef) -> (String, String) {
    (
        at.key.clone(),
        json!([account_of(at), at.owner]).to_string(),
    )
}

fn refused<T>(code: &str) -> Result<T, Error> {
    Err(Error::new(code, "no"))
}

impl World {
    /// The id this instance knows a file by.
    fn blob(&self, file: &str) -> String {
        format!("{}:{file}", self.instance.get())
    }

    fn blobs(&self, files: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let name = |(name, file): (&String, &String)| (name.clone(), self.blob(file));
        files.iter().map(name).collect()
    }

    fn answer(&self, call: HostCall) -> Result<Value, Error> {
        Ok(match call {
            HostCall::Accounts => {
                let account = |account| json!({"account": account, "name": account, "open": true, "state": "connected"});
                let accounts = ["1", "2"].map(account);
                json!({ "accounts": accounts })
            }
            HostCall::StoreGet(at) => self
                .records
                .borrow()
                .get(&place(&at))
                .map_or(Value::Null, |stored| stored.record.value.clone()),
            HostCall::StoreList(query) => {
                let records = self.records.borrow();
                let after: Option<(String, String)> = query
                    .after
                    .map(|after| serde_json::from_str(&after).unwrap());
                let mut found = records.iter().filter(|(place, stored)| {
                    let at = &stored.record.at;
                    at.key.starts_with(&query.prefix)
                        && query.owner.as_ref().is_none_or(|owner| at.owner == *owner)
                        && (query.account.is_none() || account_of(at) == query.account.as_deref())
                        && after.as_ref().is_none_or(|after| *place > after)
                });
                // Pages of two, so that more than one is read.
                let page: Vec<_> = found.by_ref().take(2).collect();
                let last = page.last().map(|(place, _)| json!(place).to_string());
                json!(Page {
                    records: page
                        .iter()
                        .map(|(_, stored)| {
                            let mut record = stored.record.clone();
                            record.blobs = self.blobs(&stored.files);
                            record
                        })
                        .collect(),
                    after: last.filter(|_| found.next().is_some()),
                })
            }
            HostCall::StoreBatch(ops) => self.batch(ops)?,
            HostCall::StoreSetting(setting) => {
                let settings = self.settings.borrow();
                settings.get(&setting.key).cloned().unwrap_or_default()
            }
            HostCall::MessagesRead(read) => json!(Messages {
                messages: read
                    .messages
                    .into_iter()
                    .map(|message| self.read(message))
                    .collect()
            }),
            HostCall::Schedule(schedule) => {
                self.schedule.set(schedule.at);
                Value::Null
            }
            HostCall::UiSet(set) => {
                let UiKey::Message(message) = set.key else {
                    return refused(code::INVALID_PARAMS);
                };
                let Some(content) = self.messages.borrow().get(&message).cloned() else {
                    return refused(code::GONE);
                };
                if json!(set.tree).to_string().len() > self.largest.get() {
                    return refused(code::TOO_LARGE);
                }
                let at = (set.anchor, message);
                self.session.borrow_mut().remove(&at);
                let trees = match set.keep {
                    Keep::Session => &self.session,
                    Keep::Stored => &self.stored,
                };
                match set.tree {
                    Some(tree) => trees.borrow_mut().insert(at, (tree, content)),
                    None => trees.borrow_mut().remove(&at),
                };
                Value::Null
            }
            HostCall::UiOpen(open) => {
                if json!(open.tree).to_string().len() > self.largest.get() {
                    return refused(code::TOO_LARGE);
                }
                if open.cause.is_none() && self.dialog.borrow().is_none() {
                    return refused(code::NEEDS_GESTURE);
                }
                self.dialog.replace(Some(open.tree));
                Value::Null
            }
            HostCall::UiClose(_) => {
                self.dialog.take();
                Value::Null
            }
            HostCall::LegacyRead(read) => {
                assert_eq!(read.item, "message-history.versions");
                let old = self.old.borrow();
                let Some(old) = old.as_ref() else {
                    return refused(code::CAPABILITY_DENIED);
                };
                let from: usize = read.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                let mut rows: Vec<_> = old.iter().skip(from).take(2).cloned().collect();
                for row in &mut rows {
                    if let Some(file) = row.pointer_mut("/blobs/file") {
                        *file = self.blob(file.as_str().unwrap()).into();
                    }
                }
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
        let at = |op: &Op| match op {
            Op::Put(record) => record.at.clone(),
            Op::Delete(at) => at.clone(),
        };
        let first = at(&ops[0]);
        for op in &ops {
            assert_eq!(account_of(&at(op)), account_of(&first), "one account");
            let Op::Put(record) = op else { continue };
            assert!(
                !record.at.key.starts_with("v/") || self.settings.borrow()["enabled"] == true,
                "nothing is kept while it is off"
            );
            if let Owner::Message(message) = &record.at.owner
                && !self.messages.borrow().contains_key(message)
            {
                return refused(code::GONE);
            }
            if record.if_absent && self.records.borrow().contains_key(&place(&record.at)) {
                return refused(code::EXISTS);
            }
            if !record.blobs.is_empty() && !self.room.get() {
                return refused(code::FULL);
            }
        }
        let mut records = self.records.borrow_mut();
        for op in ops {
            match op {
                Op::Put(record) => {
                    let ours = self.blob("");
                    let file = |blob: &String| {
                        blob.strip_prefix(&ours)
                            .expect("a blob of this instance")
                            .to_owned()
                    };
                    let files = record
                        .blobs
                        .iter()
                        .map(|(name, blob)| (name.clone(), file(blob)))
                        .collect();
                    records.insert(place(&record.at), Stored { record, files });
                }
                Op::Delete(at) => {
                    records.remove(&place(&at));
                }
            }
        }
        Ok(Value::Null)
    }

    fn read(&self, message: MessageRef) -> Found {
        match self.messages.borrow().get(&message) {
            Some(content) => Found::Message(Message {
                message,
                content: content.clone(),
                from_me: false,
                sender: String::new(),
                details: Default::default(),
                copy: None,
            }),
            None => Found::Error(Error::new(code::GONE, "deleted")),
        }
    }

    fn set(&self, key: &str, value: impl Into<Value>) {
        self.settings.borrow_mut().insert(key.into(), value.into());
    }
}

impl Host for Fake {
    async fn call(&self, call: HostCall) -> Result<Value, Error> {
        let world = &self.0;
        if world.ends_after.get() == Some(world.calls.get()) {
            pending::<()>().await;
        }
        world.calls.set(world.calls.get() + 1);
        let reads = matches!(call, HostCall::MessagesRead(_));
        poll_fn(|_| match reads && world.slow.get() {
            true => Poll::Pending,
            false => Poll::Ready(()),
        })
        .await;
        world.answer(call)
    }

    fn now(&self) -> i64 {
        self.0.now.get()
    }

    fn log(&self, line: &str) {
        assert!(!line.contains("five") && !line.contains("ana"), "{line}");
    }
}

/// Runs to the end, or `None` when the instance ended before it.
fn run<T>(work: impl Future<Output = T>) -> Option<T> {
    match pin!(work).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(done) => Some(done),
        Poll::Pending => None,
    }
}

impl Life {
    /// On, with two messages in one account and one in another.
    fn new() -> Self {
        let messages = [("m", "at five"), ("n", "hi"), ("shop", "old")];
        let world = Rc::new(World {
            now: Cell::new(START),
            settings: RefCell::default(),
            messages: RefCell::new(messages.map(|(id, says)| (message(id), text(says))).into()),
            records: RefCell::default(),
            stored: RefCell::default(),
            session: RefCell::default(),
            dialog: RefCell::default(),
            schedule: Cell::default(),
            old: RefCell::default(),
            skipped: Cell::default(),
            largest: Cell::new(512 * 1024),
            room: Cell::new(true),
            seq: Cell::new(1),
            slow: Cell::new(false),
            instance: Cell::new(1),
            calls: Cell::new(0),
            ends_after: Cell::new(None),
        });
        world.set("enabled", true);
        world.set("retention", "30");
        world.set("days", 30);
        let plugin = Plugin::new(Fake(Rc::clone(&world)));
        Self { world, plugin }
    }

    /// A message with one edit, and its band open.
    fn shown() -> Self {
        let life = Self::new();
        life.edits("m", text("at six"));
        life.clicks("m", "show");
        life
    }

    /// The instance ends, and what it drew for the session with it.
    fn ends(&mut self) {
        self.world.instance.set(self.world.instance.get() + 1);
        self.world.session.borrow_mut().clear();
        self.world.dialog.take();
        self.world.ends_after.set(None);
        self.plugin = Plugin::new(Fake(Rc::clone(&self.world)));
    }

    /// It stops because nothing happens: what it drew stays.
    fn idles(&mut self) {
        self.world.instance.set(self.world.instance.get() + 1);
        self.plugin = Plugin::new(Fake(Rc::clone(&self.world)));
    }

    fn ready(&self, reason: ReadyReason) -> bool {
        run(async {
            self.plugin.ready(Ready { reason }).await.unwrap();
            self.plugin.settle().await;
        })
        .is_some()
    }

    /// Every account opens, as at each start of Parlo.
    fn opens(&self) {
        for account in ["1", "2"] {
            self.event(json!({"event": "app.started@1", "account": account}));
        }
    }

    /// Whether the plugin answered.
    fn event(&self, event: Value) -> bool {
        let event: Event = serde_json::from_value(event).unwrap();
        assert_ne!(event, Event::Unsupported);
        run(self.plugin.event(event))
            .map(|done| done.unwrap())
            .is_some()
    }

    fn act(&self, id: &str, action: &str) -> Option<Result<(), Error>> {
        run(self.plugin.ui_action(
            "click",
            UiAction {
                anchor: "message-menu".into(),
                key: UiKey::Message(message(id)),
                action: action.into(),
                values: BTreeMap::new(),
            },
        ))
    }

    fn clicks(&self, id: &str, action: &str) -> bool {
        self.act(id, action).map(|done| done.unwrap()).is_some()
    }

    /// The archive changes, and the entry it leaves in the log.
    fn changes(&self, id: &str, current: Content, from_me: bool) -> Value {
        let revoked = current == Content::Revoked;
        let previous = self
            .world
            .messages
            .borrow_mut()
            .insert(message(id), current.clone());
        let seq = self.world.seq.replace(self.world.seq.get() + 1);
        json!({
            "event": if revoked { "message.revoked@1" } else { "message.edited@1" },
            "seq": seq, "at": self.world.now.get() * 1_000, "ref": message(id), "from-me": from_me,
            "previous": previous, "current": current,
        })
    }

    fn edits(&self, id: &str, current: Content) {
        assert!(self.event(self.changes(id, current, false)));
    }

    /// An entry with the file of a deleted message, for this instance.
    fn with_file(&self, entry: &Value) -> Value {
        let mut entry = entry.clone();
        entry["blobs"] = json!(Files {
            file: Some(self.world.blob("photo")),
            thumbnail: Some(self.world.blob("preview")),
        });
        entry
    }

    fn sets(&self, key: &str, value: impl Into<Value>) -> bool {
        let value = value.into();
        self.world.set(key, value.clone());
        self.event(json!({"event": "settings.changed@1", "key": key, "value": value}))
    }

    /// The tree on screen: the session's over the stored one, neither once the
    /// message says something else.
    fn tree(&self, anchor: &str, id: &str) -> Option<Tree> {
        let at = (anchor.to_owned(), message(id));
        let now = self.world.messages.borrow().get(&at.1).cloned()?;
        let on_screen = |trees: &RefCell<BTreeMap<_, (Tree, Content)>>| {
            let trees = trees.borrow();
            let (tree, said) = trees.get(&at)?;
            (*said == now).then(|| tree.clone())
        };
        on_screen(&self.world.session).or_else(|| on_screen(&self.world.stored))
    }

    fn menu(&self, id: &str) -> Option<String> {
        match self.tree("message-menu", id)? {
            Tree::Menu(menu) => match &menu.items[..] {
                [MenuItem::Action { label, .. }] => Some(said(label)),
                _ => panic!("one item"),
            },
            _ => panic!("a menu"),
        }
    }

    fn band(&self, id: &str) -> Vec<String> {
        match self.tree("message-band", id) {
            Some(Tree::Band(node)) => lines(&node),
            Some(_) => panic!("a band"),
            None => Vec::new(),
        }
    }

    fn dialog(&self) -> Vec<String> {
        self.world
            .dialog
            .borrow()
            .as_ref()
            .map_or(Vec::new(), lines)
    }

    /// The number and the files of each version, oldest first.
    fn versions(&self, id: &str) -> Vec<(u64, Vec<String>)> {
        let records = self.world.records.borrow();
        records
            .values()
            .filter(|stored| {
                stored.record.at.owner == Owner::Message(message(id))
                    && stored.record.at.key.starts_with("v/")
            })
            .map(|stored| {
                let number = stored.record.value["number"].as_u64().unwrap();
                (number, stored.files.values().cloned().collect())
            })
            .collect()
    }

    fn open_marks(&self) -> usize {
        let records = self.world.records.borrow();
        records.keys().filter(|(key, _)| key == "open").count()
    }
}

fn said(label: &Label) -> String {
    match label {
        Label::Text(text) => text.clone(),
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, value)| {
            let value = match value {
                Arg::Text(value) => value.clone(),
                Arg::Label(value) => said(value),
                Arg::Moment { .. } => "{moment}".to_owned(),
            };
            text.replace(&format!("{{{name}}}"), &value)
        }),
    }
}

fn lines(node: &Node) -> Vec<String> {
    match node {
        Node::Stack { children, .. } => children.iter().flat_map(lines).collect(),
        Node::List { items, .. } => items.iter().flat_map(lines).collect(),
        Node::Text { spans, markup, .. } => {
            let spans = spans.iter().map(|span| match (span.strike, span.tone) {
                (true, _) => format!("[-{}-]", said(&span.text)),
                (_, Tone::Success) => format!("[+{}+]", said(&span.text)),
                _ => said(&span.text),
            });
            vec![spans.chain(markup.clone()).collect()]
        }
        Node::Button { label, .. } => vec![format!("[{}]", said(label))],
        Node::MessagePreview { blobs, .. } => {
            vec![format!("<{}>", blobs.file.clone().unwrap_or_default())]
        }
        _ => panic!("not used here"),
    }
}

/// Ends the instance at each call of `act`, by a trap and by a kill of Parlo.
/// What the host does then is done, `again` is what it delivers once more, and
/// `check` must hold each time, and without any end.
fn cut_at_every_call(
    setup: impl Fn() -> Life,
    act: impl Fn(&Life) -> bool,
    again: impl Fn(&Life),
    check: impl Fn(&Life),
) {
    for killed in [false, true] {
        let mut cuts = 0;
        loop {
            let mut life = setup();
            life.world.calls.set(0);
            life.world.ends_after.set(Some(cuts));
            if act(&life) {
                life.world.ends_after.set(None);
                // Its answer was lost: it all comes again.
                again(&life);
                check(&life);
                break;
            }
            life.ends();
            if killed {
                if life.world.old.borrow().is_some() {
                    assert!(life.ready(ReadyReason::Enabled));
                }
                life.opens();
            } else {
                assert!(life.ready(ReadyReason::Restarted));
            }
            again(&life);
            check(&life);
            cuts += 1;
        }
        assert!(cuts >= 3, "it makes calls");
    }
}

#[test]
fn an_edited_message_offers_what_it_said() {
    let life = Life::new();
    assert_eq!(life.menu("m"), None);
    life.edits("m", text("at six"));
    assert_eq!(life.menu("m").as_deref(), Some("Show original message"));
    assert!(life.band("m").is_empty(), "closed until it is asked for");
    life.clicks("m", "show");
    assert_eq!(life.band("m"), EDITED);
    assert_eq!(life.menu("m").as_deref(), Some("Hide original message"));
    life.clicks("m", "hide");
    assert!(life.band("m").is_empty());
    assert_eq!(life.menu("m").as_deref(), Some("Show original message"));
    assert_eq!(life.open_marks(), 0);
    assert_eq!(life.menu("n"), None);
}

#[test]
fn an_open_band_and_dialog_follow_the_next_edit() {
    let mut life = Life::shown();
    // Also when the instance that opened the band stopped meanwhile.
    life.idles();
    life.edits("m", text("at seven"));
    let band = [EDITED[0], "at [-six-][+seven+]", "[See all versions]"];
    assert_eq!(life.band("m"), band);
    assert_eq!(life.menu("m").as_deref(), Some("Hide original message"));
    life.clicks("m", "versions");
    let first = ["Version 1 (first kept)", "at five", "Edited {moment}"];
    let all = life.dialog();
    assert_eq!(all[..3], first);
    let second = ["Version 2", "at [-five-][+six+]", "Edited {moment}"];
    assert_eq!(all[3..6], second);
    assert_eq!(all[6..], ["Current version", "at [-six-][+seven+]"]);
    let entry = life.changes("m", Content::Revoked, false);
    life.event(entry);
    let all = life.dialog();
    assert_eq!(
        all[6..],
        ["Version 3", "at [-six-][+seven+]", "Deleted {moment}"]
    );
    // A dialog the user closed does not come back.
    life.world.dialog.take();
    life.edits("m", text("odd, but it can come"));
    assert!(life.dialog().is_empty());
}

/// The click has read the versions when the entry comes: it must not draw them
/// over the newer ones.
#[test]
fn a_click_and_an_edit_at_once_end_with_the_edit() {
    let life = Life::shown();
    life.world.slow.set(true);
    let action = json!({"anchor": "message-menu", "key": message("m"), "action": "show"});
    let action: UiAction = serde_json::from_value(action).unwrap();
    let mut click = pin!(life.plugin.ui_action("click", action));
    let context = &mut Context::from_waker(Waker::noop());
    assert!(click.as_mut().poll(context).is_pending());
    let entry = life.changes("m", text("at seven"), false);
    let mut edit = pin!(life.plugin.event(serde_json::from_value(entry).unwrap()));
    assert!(edit.as_mut().poll(context).is_pending());
    life.world.slow.set(false);
    let first = edit.as_mut().poll(context).is_ready();
    assert!(click.as_mut().poll(context).is_ready());
    assert!(first || edit.as_mut().poll(context).is_ready());
    let band = [EDITED[0], "at [-six-][+seven+]", "[See all versions]"];
    assert_eq!(life.band("m"), band);
}

#[test]
fn a_deleted_photo_is_kept_with_its_file() {
    let life = Life::new();
    life.world
        .messages
        .borrow_mut()
        .insert(message("m"), photo("*look*"));
    let entry = life.changes("m", Content::Revoked, false);
    life.event(life.with_file(&entry));
    assert_eq!(
        life.versions("m"),
        [(1, vec!["photo".into(), "preview".into()])]
    );
    life.clicks("m", "show");
    assert_eq!(
        life.band("m"),
        ["Original · {moment}", "<1:photo>", "*look*"]
    );
}

#[test]
fn without_room_a_deleted_photo_is_kept_without_its_file() {
    let life = Life::new();
    life.world.room.set(false);
    life.world
        .messages
        .borrow_mut()
        .insert(message("m"), photo("look"));
    let entry = life.changes("m", Content::Revoked, false);
    life.event(life.with_file(&entry));
    assert_eq!(life.versions("m"), [(1, vec![])]);
    life.clicks("m", "show");
    let what = "Photo · Media was not downloaded · 2.0 KB";
    assert_eq!(life.band("m"), ["Original · {moment}", what, "look"]);
}

#[test]
fn our_own_deletion_keeps_nothing_more_but_the_menu_stays() {
    let life = Life::new();
    life.edits("m", text("at six"));
    life.event(life.changes("m", Content::Revoked, true));
    assert_eq!(life.versions("m").len(), 1);
    assert_eq!(life.menu("m").as_deref(), Some("Show original message"));
    life.event(life.changes("n", Content::Revoked, true));
    assert!(life.versions("n").is_empty());
    assert_eq!(life.menu("n"), None);
}

#[test]
fn a_message_removed_meanwhile_is_left_alone() {
    let life = Life::new();
    let entry = life.changes("m", text("at six"), false);
    life.world.messages.borrow_mut().remove(&message("m"));
    assert!(life.event(entry));
    assert!(life.world.records.borrow().is_empty());
}

#[test]
fn texts_too_long_for_their_diff_are_shown_without_it() {
    let life = Life::shown();
    let old = "five ".repeat(5_000);
    life.edits("m", text(&old));
    life.edits("m", text(&"six ".repeat(5_000)));
    assert!(life.band("m")[1].contains("[+"), "the diff fits");
    // Room for one text and not for two.
    life.world.largest.set(30_000);
    life.clicks("m", "show");
    assert_eq!(life.band("m")[1], old);
    life.world.largest.set(150_000);
    let long = "five ".repeat(30_000);
    life.edits("m", text(&long));
    life.edits("m", text("short"));
    assert!(life.clicks("m", "versions"));
    let cut = life.dialog();
    assert!(cut.iter().any(|line| line.ends_with('…')));
    assert!(cut.contains(&"short".to_owned()));
}

#[test]
fn turning_it_off_deletes_every_version_in_every_account() {
    let life = Life::shown();
    life.edits("n", text("hello"));
    life.edits("shop", text("new"));
    life.opens();
    assert!(life.world.schedule.get().is_some());
    assert!(life.sets("enabled", false));
    for id in ["m", "n", "shop"] {
        assert!(life.versions(id).is_empty());
        assert_eq!(life.menu(id), None);
        assert!(life.band(id).is_empty());
    }
    assert_eq!(life.open_marks(), 0);
    assert_eq!(life.world.schedule.get(), None);
}

#[test]
fn versions_expire_once_a_day_and_at_a_shorter_choice() {
    let life = Life::shown();
    life.world.now.set(START + 20 * DAY);
    life.edits("n", text("hello"));
    life.opens();
    let next = life.world.schedule.get();
    assert_eq!(next, Some((START + 21 * DAY) * 1_000));
    assert!(life.sets("retention", "never"));
    assert_eq!(life.world.schedule.get(), None, "nothing expires");
    assert_eq!(life.versions("m").len(), 1);

    assert!(life.sets("days", 45));
    assert!(life.sets("retention", "other"));
    life.world.now.set(START + 46 * DAY);
    let due = json!({"key": "expiry", "at": life.world.schedule.get().unwrap(), "late-ms": 0});
    let due = serde_json::from_value(due).unwrap();
    run(life.plugin.schedule_due(due)).unwrap().unwrap();
    assert!(life.versions("m").is_empty());
    assert_eq!(life.menu("m"), None);
    assert!(life.band("m").is_empty());
    assert_eq!(life.menu("n").as_deref(), Some("Show original message"));
    let next = life.world.schedule.get();
    assert_eq!(next, Some((START + 47 * DAY) * 1_000));

    assert!(life.sets("retention", "7"));
    assert!(life.versions("n").is_empty());
}

/// By the time the plugin hears of the first click, the second is done.
#[test]
fn turned_off_and_on_again_at_once_it_still_deletes_what_was_kept() {
    let life = Life::shown();
    life.edits("shop", text("new"));
    life.world.now.set(START + 5);
    for value in [false, true] {
        let event = json!({"event": "settings.changed@1", "key": "enabled", "value": value});
        assert!(life.event(event));
    }
    for id in ["m", "shop"] {
        assert!(life.versions(id).is_empty(), "{id}");
        assert_eq!(life.menu(id), None, "{id}");
    }
    assert!(life.band("m").is_empty());
    life.edits("m", text("at seven"));
    assert_eq!(life.versions("m").len(), 1);
}

/// The older of two versions goes; the menu and the open band stay.
#[test]
fn a_message_that_loses_one_version_keeps_the_other() {
    let life = Life::shown();
    life.world.now.set(START + 20 * DAY);
    life.edits("m", text("at seven"));
    assert_eq!(life.band("m").len(), 3);
    life.world.now.set(START + 31 * DAY);
    life.sets("retention", "30");
    assert_eq!(life.versions("m"), [(2, vec![])]);
    assert_eq!(life.band("m"), [EDITED[0], "at [-six-][+seven+]"]);
}

#[test]
fn closing_parlo_closes_the_bands() {
    let mut life = Life::shown();
    life.ends();
    assert_eq!(life.menu("m").as_deref(), Some("Show original message"));
    life.opens();
    life.edits("m", text("at seven"));
    assert!(life.band("m").is_empty());
}

/// The start goes on for a while, up to a minute when an account is late: the
/// user may use a menu before it comes to that account.
#[test]
fn a_band_opened_while_the_plugin_starts_stays_open() {
    let mut life = Life::new();
    life.edits("m", text("at six"));
    life.ends();
    let reason = ReadyReason::Enabled;
    run(life.plugin.ready(Ready { reason })).unwrap().unwrap();
    life.clicks("m", "show");
    run(life.plugin.settle()).unwrap();
    life.opens();
    assert_eq!(life.band("m"), EDITED);
    assert_eq!(life.menu("m").as_deref(), Some("Hide original message"));
    life.edits("m", text("at seven"));
    let band = [EDITED[0], "at [-six-][+seven+]", "[See all versions]"];
    assert_eq!(life.band("m"), band);
    // One closed meanwhile stays closed.
    life.clicks("m", "hide");
    life.opens();
    life.edits("m", text("at eight"));
    assert!(life.band("m").is_empty());
    assert_eq!(life.open_marks(), 0);
}

#[test]
fn a_menu_lost_while_the_plugin_was_off_comes_back() {
    let mut life = Life::new();
    life.edits("m", text("at six"));
    life.ends();
    life.world
        .messages
        .borrow_mut()
        .insert(message("m"), text("nobody told"));
    assert_eq!(life.menu("m"), None);
    assert!(life.ready(ReadyReason::Enabled));
    assert_eq!(life.menu("m").as_deref(), Some("Show original message"));
}

#[test]
fn an_edit_cut_at_any_call_is_kept_once() {
    // Its entry, made with the change, waits in the log until it is answered.
    let entry = RefCell::new(Value::Null);
    cut_at_every_call(
        || {
            let life = Life::shown();
            *entry.borrow_mut() = life.changes("m", text("at seven"), false);
            life
        },
        |life| life.event(entry.borrow().clone()),
        |life| assert!(life.event(entry.borrow().clone())),
        |life| {
            assert_eq!(life.versions("m"), [(1, vec![]), (2, vec![])]);
            assert!(life.menu("m").is_some());
        },
    );
}

#[test]
fn a_deletion_cut_at_any_call_keeps_the_file_once() {
    let entry = RefCell::new(Value::Null);
    let deliver = |life: &Life| life.event(life.with_file(&entry.borrow()));
    cut_at_every_call(
        || {
            let life = Life::new();
            let message = message("m");
            life.world.messages.borrow_mut().insert(message, photo(""));
            *entry.borrow_mut() = life.changes("m", Content::Revoked, false);
            life
        },
        deliver,
        |life| assert!(deliver(life)),
        |life| {
            assert_eq!(
                life.versions("m"),
                [(1, vec!["photo".into(), "preview".into()])]
            );
            assert_eq!(life.menu("m").as_deref(), Some("Show original message"));
        },
    );
}

/// A click is not delivered again: whatever it had done, the band is either
/// open with its menu, or gone, and works.
#[test]
fn a_click_cut_at_any_call_leaves_a_menu_that_works() {
    for (first, action) in [(None, "show"), (Some("show"), "hide")] {
        cut_at_every_call(
            || {
                let life = Life::new();
                life.edits("m", text("at six"));
                if let Some(first) = first {
                    life.clicks("m", first);
                }
                life
            },
            |life| life.clicks("m", action),
            |_| {},
            |life| {
                let open = !life.band("m").is_empty();
                let label = if open { "Hide" } else { "Show" };
                assert!(life.menu("m").unwrap().starts_with(label));
                assert_eq!(life.open_marks(), usize::from(open));
                life.clicks("m", "show");
                assert_eq!(life.band("m"), EDITED);
            },
        );
    }
}

/// Nothing is delivered again here: the start alone has to finish it.
#[test]
fn turning_it_off_cut_at_any_call_still_deletes_everything() {
    cut_at_every_call(
        || {
            let life = Life::shown();
            life.edits("m", text("at seven"));
            life.edits("n", text("hello"));
            life.edits("shop", text("new"));
            life
        },
        |life| life.sets("enabled", false),
        |_| {},
        |life| {
            for id in ["m", "n", "shop"] {
                assert!(life.versions(id).is_empty(), "{id}");
                assert_eq!(life.menu(id), None, "{id}");
            }
            assert_eq!(life.world.schedule.get(), None);
        },
    );
}

#[test]
fn an_expiry_cut_at_any_call_ends_at_the_next_start() {
    cut_at_every_call(
        || {
            let life = Life::shown();
            life.edits("shop", text("new"));
            life.world.now.set(START + 20 * DAY);
            life.edits("n", text("hello"));
            life.world.now.set(START + 31 * DAY);
            life
        },
        |life| {
            let due = json!({"key": "expiry", "at": 1, "late-ms": 0});
            let due = serde_json::from_value(due).unwrap();
            run(life.plugin.schedule_due(due))
                .map(|done| done.unwrap())
                .is_some()
        },
        |_| {},
        |life| {
            assert!(life.versions("m").is_empty() && life.versions("shop").is_empty());
            assert_eq!((life.menu("m"), life.menu("shop")), (None, None));
            assert_eq!(life.versions("n").len(), 1);
            let next = life.world.schedule.get();
            assert_eq!(next, Some((START + 32 * DAY) * 1_000));
        },
    );
}

fn old(id: &str, number: u32, kind: &str, content: &Content, at: i64) -> Value {
    json!({
        "message": message(id), "number": number, "kind": kind, "content": content,
        "at": at * 1_000,
        "blobs": if kind == "deleted" { json!({"file": "photo"}) } else { json!({}) },
    })
}

/// What the branch kept, and an edit that came before it was filed.
fn adopting() -> Life {
    let life = Life::new();
    life.edits("m", text("at six"));
    life.world
        .messages
        .borrow_mut()
        .insert(message("n"), Content::Revoked);
    *life.world.old.borrow_mut() = Some(vec![
        old("m", 1, "edited", &text("at three"), START - DAY),
        old("m", 2, "edited", &text("at four"), START - DAY),
        old("n", 1, "deleted", &photo("look"), START - DAY),
        old("shop", 1, "edited", &text("older"), START - 40 * DAY),
        old("gone", 1, "edited", &text("removed"), START - DAY),
        json!({"kind": "from another planet"}),
    ]);
    life
}

fn adopted(life: &Life) {
    assert!(life.world.old.borrow().is_none());
    let numbers = |id| life.versions(id).into_iter().map(|(number, _)| number);
    // The newer version now counts on from those before it.
    assert_eq!(numbers("m").collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(life.versions("n"), [(1, vec!["photo".into()])]);
    assert!(life.versions("shop").is_empty(), "past its retention");
    for id in ["m", "n"] {
        assert_eq!(life.menu(id).as_deref(), Some("Show original message"));
    }
    assert!(life.clicks("n", "show"));
    let file = life.world.blob("photo");
    let band = ["Original · {moment}", &format!("<{file}>"), "look"];
    assert_eq!(life.band("n"), band);
}

#[test]
fn what_the_branch_kept_is_taken_over_whatever_ends_in_between() {
    cut_at_every_call(
        adopting,
        |life| life.ready(ReadyReason::Enabled),
        |_| {},
        adopted,
    );
}

/// The account was handed over in part, so the same rows come at each start.
#[test]
fn rows_offered_again_change_nothing() {
    let mut life = adopting();
    let rows = life.world.old.borrow().clone();
    assert!(life.ready(ReadyReason::Enabled));
    life.ends();
    *life.world.old.borrow_mut() = rows;
    life.world.room.set(false);
    assert!(life.ready(ReadyReason::Enabled));
    adopted(&life);
}

/// Parlo deletes where the rows were unless something says otherwise.
#[test]
fn what_could_not_be_kept_whole_is_said_at_the_end() {
    // The last row is one nobody understands.
    let life = adopting();
    assert!(life.ready(ReadyReason::Enabled));
    assert_eq!(life.world.skipped.get(), Some(true));

    let readable = || {
        let life = adopting();
        life.world.old.borrow_mut().as_mut().unwrap().pop();
        life
    };
    let life = readable();
    assert!(life.ready(ReadyReason::Enabled));
    assert_eq!(life.world.skipped.get(), Some(false));

    // The version is there, and its file only where it was.
    let life = readable();
    life.world.room.set(false);
    assert!(life.ready(ReadyReason::Enabled));
    assert_eq!(life.world.skipped.get(), Some(true));
}

#[test]
fn what_the_branch_kept_does_not_come_back_once_it_is_off() {
    let life = adopting();
    life.sets("enabled", false);
    assert!(life.ready(ReadyReason::Enabled));
    assert!(life.versions("m").is_empty() && life.versions("n").is_empty());
}
