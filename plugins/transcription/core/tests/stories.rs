//! Whole stories against a small host that keeps records and trees as the
//! contract says, and shows what the user would see.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use parlo_plugin_types::{
    Arg, Call, Error, Keep, Label, MessageRef, Node, Op, Owner, Page, Record, RecordRef, Tree,
    UiKey, code,
};
use remote_transcription_core::{HostCall, Output, Plugin};
use serde_json::{Value, json};

struct World {
    plugin: Plugin,
    calls: VecDeque<(u64, HostCall)>,
    /// Requests to the provider kept unanswered while `slow`.
    unanswered: VecDeque<u64>,
    slow: bool,

    records: BTreeMap<RecordRef, Value>,
    stored: BTreeMap<MessageRef, Node>,
    session: BTreeMap<MessageRef, Node>,
    menus: BTreeMap<String, Tree>,
    settings: BTreeMap<&'static str, Value>,
    chats_on: BTreeSet<String>,
    removed: BTreeSet<MessageRef>,
    audio: Result<(), Error>,
    replies: VecDeque<Result<String, Error>>,
    store_down: bool,
    /// Refuses transcripts.
    store_full: bool,
    longest_band: usize,
    /// What Parlo kept from before, while it is not filed.
    old: Option<Vec<Value>>,
    /// The plugin said that it left some out.
    skipped: bool,
    /// How many old ones it is handed at a time.
    page: usize,

    sent: Vec<(String, String)>,
    asked_by_user: Vec<bool>,
    /// Deliveries without a result, as the host would send them again.
    open: Vec<(&'static str, Call)>,
    results: Vec<(String, Result<(), Error>)>,
}

impl World {
    /// A provider is chosen and every chat is on.
    fn new() -> Self {
        Self {
            plugin: Plugin::default(),
            calls: VecDeque::new(),
            unanswered: VecDeque::new(),
            slow: false,
            records: BTreeMap::new(),
            stored: BTreeMap::new(),
            session: BTreeMap::new(),
            menus: BTreeMap::new(),
            settings: BTreeMap::from([
                ("provider", json!("p1")),
                ("model", json!("")),
                ("auto", json!(true)),
            ]),
            chats_on: BTreeSet::new(),
            removed: BTreeSet::new(),
            audio: Ok(()),
            replies: VecDeque::new(),
            store_down: false,
            store_full: false,
            longest_band: usize::MAX,
            old: None,
            skipped: false,
            page: 2,
            sent: Vec::new(),
            asked_by_user: Vec::new(),
            open: Vec::new(),
            results: Vec::new(),
        }
    }

    fn deliver(&mut self, kind: &'static str, call: Call) {
        if !self.open.iter().any(|(_, open)| open.id == call.id) {
            self.open.push((kind, call.clone()));
        }
        let Call { id, payload, .. } = call;
        let out = match kind {
            "ready" => self
                .plugin
                .ready(id, serde_json::from_value(payload).unwrap()),
            "event" => self
                .plugin
                .event(id, serde_json::from_value(payload).unwrap()),
            _ => self
                .plugin
                .ui_action(id, serde_json::from_value(payload).unwrap()),
        };
        self.take(out);
    }

    fn take(&mut self, out: Vec<Output>) {
        for output in out {
            match output {
                Output::Call { id, call } => self.calls.push_back((id, call)),
                Output::Done { delivery, result } => {
                    self.open.retain(|(_, call)| call.id != delivery);
                    self.results.push((delivery, result));
                }
            }
        }
    }

    fn arrives(&mut self, id: &str) {
        self.event(&format!("event-{id}"), id);
        self.run();
    }

    fn event(&mut self, delivery: &str, id: &str) {
        self.deliver("event", stored(delivery, id, true, true));
    }

    fn press(&mut self, delivery: &str, id: &str) {
        let payload = json!({
            "anchor": "message-band", "key": message(id), "action": "transcribe"
        });
        self.deliver("ui.action", call(delivery, payload));
    }

    fn ready(&mut self, reason: &str) {
        let payload = json!({ "reason": reason });
        self.deliver("ready", call(&format!("ready-{reason}"), payload));
    }

    fn run(&mut self) {
        while self.step(true) {}
    }

    /// Makes the oldest call. Without `answered`, the instance never hears.
    fn step(&mut self, answered: bool) -> bool {
        let Some((id, call)) = self.calls.pop_front() else {
            return false;
        };
        if self.slow && matches!(call, HostCall::Transcribe(_)) {
            self.unanswered.push_back(id);
            return true;
        }
        let answer = self.perform(call);
        if answered {
            let out = self.plugin.answer(id, answer);
            self.take(out);
        }
        true
    }

    /// The provider answers its oldest request.
    fn provider_answers(&mut self) {
        let id = self.unanswered.pop_front().expect("a request");
        let reply = self.reply();
        let out = self.plugin.answer(id, reply);
        self.take(out);
        self.run();
    }

    fn reply(&mut self) -> Result<Value, Error> {
        let reply = self.replies.pop_front().unwrap_or(Ok("Hello".into()));
        reply.map(|text| json!({ "text": text }))
    }

    fn perform(&mut self, call: HostCall) -> Result<Value, Error> {
        match call {
            HostCall::Log(_) => Ok(Value::Null),
            HostCall::LegacyRead(request) => {
                assert_eq!(request.item, "transcription.messages");
                let nothing = || Error::new(code::CAPABILITY_DENIED, "nothing");
                let old = self.old.as_ref().ok_or_else(nothing)?;
                let from: usize = request.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                let rows: Vec<_> = old.iter().skip(from).take(self.page).cloned().collect();
                let cursor = (from + self.page < old.len()).then(|| (from + self.page).to_string());
                Ok(json!({ "rows": rows, "cursor": cursor }))
            }
            HostCall::LegacyFinish(done) => {
                self.skipped = done.skipped;
                self.old = None;
                Ok(Value::Null)
            }
            HostCall::EnsureLocal(request) => {
                self.reach(Some(&request.message))?;
                self.asked_by_user.push(request.manual);
                self.audio.clone().map(|()| json!({ "blob": "b1" }))
            }
            HostCall::Transcribe(request) => {
                self.sent.push((request.provider, request.model));
                self.reply()
            }
            HostCall::StoreSetting(setting) => {
                let chat = setting.chat;
                let on = chat.is_some_and(|chat| self.chats_on.contains(&chat.chat));
                Ok(match self.settings.get(setting.key.as_str()) {
                    Some(Value::Bool(all)) => json!(*all || on),
                    Some(value) => value.clone(),
                    None => Value::Null,
                })
            }
            HostCall::StoreGet(at) => {
                self.reach(None)?;
                let value = self.records.get(&at);
                Ok(value.cloned().unwrap_or(Value::Null))
            }
            HostCall::StoreList(query) => {
                self.reach(None)?;
                // Two at a time, so that every list has pages.
                let from: usize = query.after.map_or(0, |after| after.parse().unwrap());
                let all: Vec<_> = self
                    .records
                    .iter()
                    .filter(|(at, _)| at.key.starts_with(&query.prefix))
                    .collect();
                let records = all
                    .iter()
                    .skip(from)
                    .take(2)
                    .map(|(at, value)| Record {
                        at: (*at).clone(),
                        value: (*value).clone(),
                    })
                    .collect();
                let after = (from + 2 < all.len()).then(|| (from + 2).to_string());
                Ok(serde_json::to_value(Page { records, after }).unwrap())
            }
            HostCall::StoreBatch(ops) => {
                for op in &ops {
                    let (Op::Put(Record { at, .. }) | Op::Delete(at)) = op;
                    match &at.owner {
                        Owner::Message(message) => self.reach(Some(message))?,
                        _ => self.reach(None)?,
                    }
                    if self.store_full && matches!(op, Op::Put(_)) && at.key == "transcript" {
                        return Err(Error::new(code::TOO_LARGE, "full"));
                    }
                }
                for op in ops {
                    match op {
                        Op::Put(record) => {
                            self.records.insert(record.at, record.value);
                        }
                        Op::Delete(at) => {
                            self.records.remove(&at);
                        }
                    }
                }
                Ok(Value::Null)
            }
            HostCall::UiSet(set) => {
                let UiKey::Message(message) = set.key else {
                    self.menus.insert(set.anchor, set.tree.expect("a menu"));
                    return Ok(Value::Null);
                };
                self.reach(Some(&message))?;
                self.session.remove(&message);
                match (set.tree, set.keep) {
                    (Some(Tree::Band(node)), keep) => {
                        if serde_json::to_string(&node).unwrap().len() > self.longest_band {
                            return Err(Error::new(code::TOO_LARGE, "too large"));
                        }
                        match keep {
                            Keep::Stored => self.stored.insert(message, node),
                            Keep::Session => self.session.insert(message, node),
                        };
                    }
                    (Some(Tree::Menu(_)), _) => panic!("a menu in a band"),
                    (None, Keep::Session) => {}
                    (None, Keep::Stored) => {
                        self.stored.remove(&message);
                    }
                }
                Ok(Value::Null)
            }
        }
    }

    fn reach(&self, message: Option<&MessageRef>) -> Result<(), Error> {
        if self.store_down {
            return Err(Error::new(code::UNAVAILABLE, "locked"));
        }
        match message {
            Some(message) if self.removed.contains(message) => {
                Err(Error::new(code::GONE, "removed"))
            }
            _ => Ok(()),
        }
    }

    /// The instance traps. The host drops its session trees, starts another
    /// and sends again the events that had no result.
    fn traps(&mut self) {
        self.close();
        let open = std::mem::take(&mut self.open);
        self.ready("restarted");
        for (kind, mut call) in open {
            if kind == "event" {
                call.attempt += 1;
                self.deliver(kind, call);
            }
        }
    }

    fn close(&mut self) {
        self.plugin = Plugin::default();
        self.calls.clear();
        self.unanswered.clear();
        self.session.clear();
    }

    /// What the band under a message says, line by line.
    fn band(&self, id: &str) -> Vec<String> {
        let message = message(id);
        let mut lines = Vec::new();
        let tree = self.session.get(&message);
        if let Some(tree) = tree.or_else(|| self.stored.get(&message)) {
            read(tree, &mut lines);
        }
        lines
    }

    fn jobs(&self) -> usize {
        self.records.keys().filter(|at| at.key == "job").count()
    }

    fn file(&mut self, id: &str, text: &str) {
        let value = json!({ "text": text, "provider": "p1", "model": "whisper-1" });
        self.records.insert(transcript_of(id), value);
    }

    fn result(&self, delivery: &str) -> Option<&Result<(), Error>> {
        let found = self.results.iter().rev().find(|(id, _)| id == delivery);
        found.map(|(_, result)| result)
    }
}

fn read(node: &Node, lines: &mut Vec<String>) {
    let label = |label: &Label| match label {
        Label::Text(text) | Label::Verbatim { verbatim: text } => text.clone(),
        Label::Key { key, args } => {
            args.iter()
                .fold(key.clone(), |text, (name, value)| match value {
                    Arg::Text(value) => text.replace(&format!("{{{name}}}"), value),
                    other => panic!("not a plain part: {other:?}"),
                })
        }
    };
    match node {
        Node::Stack { children, .. } => {
            for child in children {
                read(child, lines);
            }
        }
        Node::Text { spans, markup, .. } => {
            lines.extend(markup.clone());
            lines.extend(spans.iter().map(|span| label(&span.text)));
        }
        Node::Progress { label: text } => lines.push(label(text)),
        Node::Button { label: text, .. } => lines.push(format!("[{}]", label(text))),
        other => panic!("not in this plugin's bands: {other:?}"),
    }
}

fn message(id: &str) -> MessageRef {
    MessageRef {
        account: "1".into(),
        chat: "ana".into(),
        id: id.into(),
    }
}

fn transcript_of(id: &str) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Message(message(id)),
        key: "transcript".into(),
    }
}

fn call(id: &str, payload: Value) -> Call {
    Call {
        id: id.into(),
        account: None,
        attempt: 0,
        payload,
    }
}

fn stored(delivery: &str, id: &str, is_new: bool, live: bool) -> Call {
    let payload = json!({
        "event": "message.stored", "ref": message(id), "sender": "ana",
        "content": { "kind": "audio", "voice": true, "seconds": 3 },
        "from-me": false, "is-new": is_new, "live": live
    });
    call(delivery, payload)
}

const DONE: [&str; 2] = ["Transcription", "Hello"];
const UNDER_WAY: [&str; 2] = ["Transcription", "Transcribing…"];

fn failed(reason: &str) -> Vec<String> {
    ["Transcription", reason, "[Try again]"]
        .map(String::from)
        .to_vec()
}

#[test]
fn a_voice_message_is_transcribed_as_it_arrives() {
    let mut world = World::new();
    world.slow = true;
    world.arrives("m");
    assert_eq!(world.band("m"), UNDER_WAY);
    assert_eq!(world.result("event-m"), Some(&Ok(())), "it did not wait");
    world.provider_answers();
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.asked_by_user, [false]);
    assert_eq!(world.jobs(), 0);
    // It is still there when Parlo opens again.
    world.close();
    assert_eq!(world.band("m"), DONE);
}

#[test]
fn old_and_replayed_messages_are_left_alone() {
    let mut world = World::new();
    world.deliver("event", stored("a", "m", false, true));
    world.deliver("event", stored("b", "n", true, false));
    world.run();
    assert!(world.sent.is_empty());
    assert_eq!(world.result("a"), Some(&Ok(())));
}

#[test]
fn a_voice_message_is_transcribed_on_request() {
    let mut world = World::new();
    world.settings.insert("auto", json!(false));
    world.replies.push_back(Ok("  Hello\n".into()));
    world.press("a", "m");
    world.run();
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.asked_by_user, [true]);
    assert_eq!(world.sent, [("p1".to_owned(), "whisper-1".to_owned())]);

    world.settings.insert("model", json!(" gpt-4o-transcribe "));
    world.press("b", "n");
    world.run();
    assert_eq!(world.sent[1].1, "gpt-4o-transcribe");
}

#[test]
fn a_chat_switched_off_loses_what_waits_and_keeps_what_runs() {
    let mut world = World::new();
    world.settings.insert("auto", json!(false));
    world.chats_on.insert("ana".into());
    world.slow = true;
    for id in ["a", "b", "c", "d"] {
        world.arrives(id);
    }
    world.chats_on.clear();
    world.provider_answers();
    world.provider_answers();
    assert_eq!(world.band("a"), DONE);
    assert_eq!(world.band("b"), DONE);
    assert!(world.unanswered.is_empty());
    assert!(world.band("c").is_empty());
    assert_eq!(world.jobs(), 0);
}

#[test]
fn what_is_transcribed_already_is_never_sent_again() {
    let mut world = World::new();
    world.arrives("m");
    world.settings.insert("provider", Value::Null);
    world.event("later", "m");
    world.press("asked", "m");
    world.run();
    assert_eq!(world.sent.len(), 1);
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.jobs(), 0);
}

#[test]
fn expired_audio_says_so_and_can_be_tried_again() {
    let mut world = World::new();
    world.audio = Err(Error::new(code::MEDIA_EXPIRED, "expired"));
    world.arrives("m");
    assert_eq!(
        world.band("m"),
        failed("Could not download the voice message")
    );
    assert!(world.sent.is_empty());
    assert_eq!(world.jobs(), 0);

    world.audio = Ok(());
    world.press("again", "m");
    world.run();
    assert_eq!(world.band("m"), DONE);
}

#[test]
fn without_a_provider_only_a_request_is_told() {
    let mut world = World::new();
    world.settings.insert("provider", Value::Null);
    world.arrives("m");
    assert!(world.band("m").is_empty());
    world.press("a", "m");
    world.run();
    assert_eq!(
        world.band("m"),
        failed("Choose a provider for transcription in Settings.")
    );
    assert!(world.asked_by_user.is_empty(), "nothing was downloaded");
}

#[test]
fn a_removed_provider_only_tells_who_asked() {
    let mut world = World::new();
    let removed = Err(Error::new(code::PROVIDER_UNKNOWN, "unknown"));
    world.replies.extend([removed.clone(), removed]);
    world.arrives("m");
    assert!(world.band("m").is_empty());
    world.press("a", "m");
    world.run();
    assert_eq!(
        world.band("m"),
        failed("This provider was removed. Choose another in Settings.")
    );
}

#[test]
fn a_failure_reads_as_its_code_says() {
    let cases = [
        (
            Error::new(code::NO_KEY, "x"),
            "No API key is saved for this provider. Add it in Settings > Providers.",
        ),
        (
            Error::new(code::KEY_OTHER_ORIGIN, "x"),
            "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.",
        ),
        (
            Error::new(code::KEYRING_UNAVAILABLE, "x"),
            "Could not read the OS keyring. Unlock it and try again.",
        ),
        (
            Error::new(code::FAILED, "Transcription failed with HTTP 500"),
            "Transcription failed with HTTP 500",
        ),
        (
            Error::new(code::OFFLINE, ""),
            "Transcription request failed",
        ),
    ];
    for (error, reason) in cases {
        let mut world = World::new();
        world.replies.push_back(Err(error));
        world.arrives("m");
        assert_eq!(world.band("m"), failed(reason));
    }
    let mut world = World::new();
    world.replies.push_back(Ok("  ".into()));
    world.arrives("m");
    assert_eq!(world.band("m"), failed("The transcription came back empty"));
}

#[test]
fn a_rate_limit_says_how_long_to_wait() {
    let limited = |after| Error {
        retry_after_ms: after,
        ..Error::new(code::RATE_LIMITED, "Transcription failed with HTTP 429").retryable()
    };
    for (after, reason) in [
        (
            Some(20_400),
            "The provider asks to wait 21 s before trying again.",
        ),
        (
            Some(3_600_000),
            "The provider asks to wait 60 min before trying again.",
        ),
        (None, "Transcription failed with HTTP 429"),
    ] {
        let mut world = World::new();
        world.replies.push_back(Err(limited(after)));
        world.arrives("m");
        assert_eq!(world.band("m"), failed(reason));
        world.press("again", "m");
        world.run();
        assert_eq!(world.band("m"), DONE);
    }
}

/// Old transcripts are brought over while the plugin runs already, so one may
/// be filed after "Try again" found none.
#[test]
fn try_again_that_fails_gives_the_old_transcript_back() {
    let mut world = World::new();
    world.audio = Err(Error::new(code::OFFLINE, "offline"));
    world.arrives("m");
    world.audio = Ok(());
    world.slow = true;
    world.press("again", "m");
    world.run();
    assert_eq!(world.band("m"), UNDER_WAY);

    world.file("m", "The old one");
    world
        .replies
        .push_back(Err(Error::new(code::FAILED, "Timed out")));
    world.provider_answers();
    assert_eq!(world.band("m"), ["Transcription", "The old one"]);
}

/// The instance ends after each call in turn: once its answer arrived, or with
/// the next call's effect done and its answer lost.
#[test]
fn a_restart_anywhere_ends_with_the_transcript() {
    for lost in [false, true] {
        for calls in 0..14 {
            let mut world = World::new();
            world.ready("restarted");
            world.run();
            world.event("event", "m");
            for _ in 0..calls {
                world.step(true);
            }
            if lost {
                world.step(false);
            }
            world.traps();
            world.run();
            let place = format!("after {calls} calls, one lost: {lost}");
            assert_eq!(world.band("m"), DONE, "{place}");
            assert_eq!(world.jobs(), 0, "{place}");
            assert!(world.sent.len() <= 2, "{place}");
            assert_eq!(world.result("event"), Some(&Ok(())), "{place}");
        }
    }
}

#[test]
fn a_request_under_way_goes_on_after_a_restart() {
    let mut world = World::new();
    world.settings.insert("auto", json!(false));
    world.slow = true;
    world.press("a", "m");
    world.run();
    world.traps();
    world.run();
    assert_eq!(world.band("m"), UNDER_WAY);
    world.provider_answers();
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.asked_by_user, [true, true]);
}

#[test]
fn audio_that_ends_every_instance_is_given_up() {
    let mut world = World::new();
    world.slow = true;
    world.arrives("m");
    for _ in 0..2 {
        world.traps();
        world.run();
        assert_eq!(world.unanswered.len(), 1);
    }
    world.traps();
    world.run();
    assert!(world.unanswered.is_empty());
    assert_eq!(
        world.band("m"),
        failed("The transcription was interrupted.")
    );
    assert_eq!(world.jobs(), 0);
}

#[test]
fn closing_parlo_drops_what_was_under_way() {
    let mut world = World::new();
    world.slow = true;
    for id in ["a", "b", "c"] {
        world.arrives(id);
    }
    world.close();
    world.arrives("later");
    assert_eq!(world.unanswered.len(), 1);
    world.provider_answers();
    assert_eq!(world.band("later"), DONE);
    assert!(world.band("a").is_empty());
    assert_eq!(world.jobs(), 0);
}

#[test]
fn the_same_delivery_twice_does_nothing_twice() {
    let mut world = World::new();
    world.slow = true;
    // Before the first try ended.
    world.event("e", "m");
    world.event("e", "m");
    world.run();
    // While its work is under way, then after it failed.
    world.event("e", "m");
    world.press("p", "m");
    world.run();
    assert_eq!(world.unanswered.len(), 1);
    world
        .replies
        .push_back(Err(Error::new(code::FAILED, "Timed out")));
    world.provider_answers();
    world.event("e", "m");
    world.run();
    assert!(world.unanswered.is_empty());
    assert_eq!(world.band("m"), failed("Timed out"));
    assert!(world.open.is_empty());
}

#[test]
fn a_burst_goes_two_at_a_time_and_a_request_does_not_wait() {
    let mut world = World::new();
    world.slow = true;
    for id in ["a", "b", "c", "d"] {
        world.arrives(id);
    }
    assert_eq!(world.unanswered.len(), 2);
    assert!(world.band("c").is_empty(), "waiting shows nothing");
    world.press("p", "d");
    world.run();
    assert_eq!(world.band("d"), UNDER_WAY);
    assert!(world.band("c").is_empty());
    world.provider_answers();
    assert_eq!(world.band("a"), DONE);
    assert_eq!(world.band("c"), UNDER_WAY);
}

#[test]
fn a_long_burst_lets_the_oldest_waiting_go() {
    let mut world = World::new();
    world.slow = true;
    for id in 0..2 + 64 + 3 {
        world.arrives(&format!("{id:03}"));
    }
    while !world.unanswered.is_empty() {
        world.provider_answers();
    }
    for (id, transcribed) in [
        ("001", true),
        ("002", false),
        ("004", false),
        ("005", true),
        ("068", true),
    ] {
        assert_eq!(!world.band(id).is_empty(), transcribed, "{id}");
    }
    assert_eq!(world.jobs(), 0);
}

#[test]
fn a_message_deleted_meanwhile_leaves_nothing() {
    let mut world = World::new();
    world.slow = true;
    for id in ["a", "b", "c"] {
        world.arrives(id);
    }
    // The host removes what the message owns, then refuses to write more.
    world.removed.insert(message("a"));
    world.session.remove(&message("a"));
    let owner = Owner::Message(message("a"));
    world.records.retain(|at, _| at.owner != owner);
    world.provider_answers();
    assert!(world.band("a").is_empty());
    assert!(!world.records.keys().any(|at| at.owner == owner));
    assert_eq!(world.band("c"), UNDER_WAY, "its place is free");
}

#[test]
fn an_update_draws_every_band_again_even_if_interrupted() {
    let mut world = World::new();
    for id in ["a", "b", "c", "d", "e"] {
        world.file(id, "Hello");
    }
    world.ready("updated");
    while world.stored.len() < 2 {
        assert!(world.step(true));
    }
    assert_eq!(world.menus.len(), 2);
    // Parlo closes, and the next start is for something else.
    world.close();
    world.stored.clear();
    world.arrives("new");
    for id in ["a", "b", "c", "d", "e", "new"] {
        assert_eq!(world.band(id), DONE, "{id}");
    }
    let marked = world.records.keys().any(|at| at.owner == Owner::default());
    assert!(!marked, "it does not start over at the next start");
}

#[test]
fn a_transcript_too_long_for_a_band_shows_its_beginning() {
    let mut world = World::new();
    world.longest_band = 8_000;
    world.replies.push_back(Ok("é".repeat(20_000)));
    world.arrives("m");
    let band = world.band("m");
    assert!(band[1].starts_with('é') && band[1].ends_with('…'));
    assert_eq!(band[2], "The transcript is too long to show whole here.");
    let filed = &world.records[&transcript_of("m")];
    assert_eq!(filed["text"].as_str().unwrap().chars().count(), 20_000);
}

#[test]
fn a_transcript_that_cannot_be_filed_is_still_shown() {
    let mut world = World::new();
    world.store_full = true;
    world.arrives("m");
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.jobs(), 0);
    // Nothing kept it, so it goes with the window, and can be asked for again.
    world.close();
    assert!(world.band("m").is_empty());
    world.store_full = false;
    world.press("again", "m");
    world.run();
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.sent.len(), 2);
}

#[test]
fn a_store_that_does_not_open_yet_only_fails_the_delivery() {
    let mut world = World::new();
    world.store_down = true;
    world.ready("restarted");
    world.event("e", "m");
    world.run();
    assert!(matches!(world.result("ready-restarted"), Some(Err(_))));
    assert!(matches!(world.result("e"), Some(Err(_))));
    world.store_down = false;
    world.event("e", "m");
    world.run();
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.result("e"), Some(&Ok(())));
}

fn old(id: &str, text: &str) -> Value {
    json!({ "message": message(id), "text": text, "provider": "openai", "model": "whisper-1" })
}

/// Ends the instance at each call in turn; the next start files the rest.
#[test]
fn the_transcripts_from_before_are_all_filed_and_drawn_wherever_it_ends() {
    for reason in ["enabled", "restarted"] {
        for calls in 0.. {
            let mut world = World::new();
            world.old = Some(vec![old("a", "One"), old("b", "Two"), old("c", "Three")]);
            world.ready(reason);
            let whole = (0..calls).any(|_| !world.step(true));
            // The last call reached Parlo, and its answer nobody.
            world.step(false);
            world.close();
            world.ready(reason);
            world.run();
            for (id, text) in [("a", "One"), ("b", "Two"), ("c", "Three")] {
                assert_eq!(world.band(id), ["Transcription", text], "after {calls}");
            }
            assert_eq!(world.records.len(), 3, "after {calls}");
            assert!(world.old.is_none() && world.sent.is_empty());
            if whole {
                assert!(calls > 8, "every call was tried: {calls}");
                break;
            }
        }
    }
}

#[test]
fn a_transcript_whose_message_is_gone_keeps_no_other_from_coming() {
    let mut world = World::new();
    world.old = Some(vec![old("a", "One"), old("b", "Two"), json!({"oops": 1})]);
    world.removed.insert(message("a"));
    world.ready("enabled");
    world.run();
    assert_eq!(world.band("b"), ["Transcription", "Two"]);
    assert_eq!(world.records.len(), 1);
    assert!(world.old.is_none());
    assert!(world.skipped, "the one that did not read");
}

#[test]
fn one_that_was_removed_is_not_said_to_be_left_out() {
    let mut world = World::new();
    world.old = Some(vec![old("a", "One"), old("b", "Two")]);
    world.removed.insert(message("a"));
    world.ready("enabled");
    world.run();
    assert!(world.old.is_none() && !world.skipped);
}

/// The user asks for a transcript while the old ones are being filed, at each
/// call of that: the new one stays, also when it is all done again.
#[test]
fn an_old_transcript_never_replaces_a_newer_one() {
    let mut clicked = false;
    for calls in 0.. {
        let mut world = World::new();
        world.old = Some(vec![old("a", "Old a"), old("m", "Old"), old("b", "Old b")]);
        world.ready("enabled");
        let whole = (0..calls).any(|_| !world.step(true));
        world.press("again", "m");
        world.run();
        let newer = world.sent.len() == 1;
        clicked |= newer;
        // Parlo ended before it noted that they were filed.
        world.old = Some(vec![old("a", "Old a"), old("m", "Old"), old("b", "Old b")]);
        world.close();
        world.ready("enabled");
        world.run();
        if newer {
            assert_eq!(world.band("m"), DONE, "after {calls}");
        }
        assert_eq!(world.band("b"), ["Transcription", "Old b"]);
        if whole {
            break;
        }
    }
    assert!(clicked);
}

/// It was looked for before the new one was filed, and is filed after it.
#[test]
fn a_transcript_filed_while_its_page_is_looked_through_stays() {
    let mut world = World::new();
    world.arrives("before");
    let mut rows: Vec<_> = (0..40).map(|n| old(&format!("o{n}"), "Old")).collect();
    rows.push(old("m", "Old"));
    (world.page, world.old) = (rows.len(), Some(rows));
    world.ready("enabled");
    world.press("again", "m");
    world.run();
    assert_eq!(world.band("m"), DONE);
    assert_eq!(world.band("o0"), ["Transcription", "Old"]);
}

#[test]
fn every_string_shown_has_a_translation() {
    let translated: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../i18n/pt-BR.json")).unwrap();
    let quoted = |line: &str| Some(line.split_once('"')?.1.rsplit_once('"')?.0.to_owned());
    let manifest = include_str!("../../parlo-plugin.toml")
        .lines()
        .filter(|line| {
            ["name ", "label ", "description "]
                .iter()
                .any(|key| line.starts_with(key))
        })
        .filter_map(quoted);
    let code = include_str!("../src/text.rs")
        .lines()
        .filter(|line| line.starts_with("pub const"))
        .filter_map(quoted);
    let shown: Vec<_> = manifest.chain(code).collect();
    assert!(shown.len() > 20);
    for source in shown {
        let translation = translated
            .get(&source)
            .unwrap_or_else(|| panic!("{source}"));
        for part in ["{seconds}", "{minutes}"] {
            assert_eq!(source.contains(part), translation.contains(part));
        }
    }
}
