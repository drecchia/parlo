//! Whole stories against a small host that keeps records, bubbles, sends and
//! message boxes as the contract says, with a webhook and an Orca behind it.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use external_tools_core::{HostCall, NO_COPY, Output, Plugin};
use parlo_plugin_types::{
    Arg, Argument, Body, ChatRef, Error, Fetch, FormField, How, ItemRef, Label, MessageRef, Node,
    Op, Owner, Page, Record, RecordRef, SendRequest, SetTree, Tree, UiKey, code,
};
use serde_json::{Value, json};

const HOUR: i64 = 3_600_000;
/// What was asked, and that nobody heard the end of it.
const INTERRUPTED: &str = "No answer: Parlo closed before it came";

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(0) };
}

fn now() -> i64 {
    NOW.get()
}

fn later(ms: i64) {
    NOW.set(NOW.get() + ms);
}

struct World {
    plugin: Plugin,
    calls: VecDeque<(u64, HostCall)>,
    /// Requests to a webhook kept unanswered while `slow`, and calls of `held`.
    unanswered: VecDeque<(u64, HostCall)>,
    slow: bool,
    held: Option<fn(&HostCall) -> bool>,
    deliveries: u32,
    results: BTreeMap<String, Result<Value, Error>>,

    records: BTreeMap<RecordRef, Value>,
    /// Rows, marks and bubbles by anchor and key; `None`: nothing to draw.
    stored: BTreeMap<String, Option<SetTree>>,
    session: BTreeMap<String, SetTree>,
    tools: Value,
    /// By chat.
    allowed: BTreeMap<String, Value>,
    messages: BTreeMap<String, Value>,
    /// Records other plugins share, by message.
    transcripts: BTreeMap<String, Value>,
    boxes: BTreeMap<String, String>,
    /// Confirmations that are over.
    void: BTreeSet<String>,
    no_media: bool,
    old: Option<BTreeMap<&'static str, Vec<Value>>>,
    /// What the end of the adoption said was left out.
    skipped: Option<bool>,
    /// A Parlo without `copy`.
    no_copy: bool,

    /// What the webhook answers next; without, "pong".
    replies: VecDeque<Result<Value, Error>>,
    fetched: Vec<Fetch>,
    /// What each read of the bot's chat finds next; the last one stays.
    said: VecDeque<Value>,
    /// Bot chats the bot's owner closed.
    closed: BTreeSet<String>,
    orca_fails: Option<Error>,
    /// The chat asked for, and the message.
    handed: Vec<(String, String)>,

    /// Why the next sends fail at once.
    send_fails: Option<Error>,
    /// How a send ends; `None`: it waits.
    send_ends: Option<Value>,
    sends: Vec<SendRequest>,
    tickets: BTreeMap<String, Value>,
    toasts: Vec<String>,
    copied: Vec<String>,
    logged: Vec<String>,
}

fn chat() -> ChatRef {
    ChatRef {
        account: "1".into(),
        chat: "5511999990000@s.whatsapp.net".into(),
    }
}

fn message(id: &str) -> MessageRef {
    MessageRef {
        account: "1".into(),
        chat: chat().chat,
        id: id.into(),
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
                Arg::Moment { .. } => panic!("no moments here"),
            };
            text.replace(&format!("{{{name}}}"), &value)
        }),
    }
}

/// The lines of a bubble, buttons in brackets.
fn lines(node: &Node) -> Vec<String> {
    match node {
        Node::Stack { children, .. } => children.iter().flat_map(lines).collect(),
        Node::Text { spans, .. } => vec![spans.iter().map(|span| said(&span.text)).collect()],
        Node::Button { label, .. } => vec![format!("[{}]", said(label))],
        _ => panic!("another component"),
    }
}

fn action_of(node: &Node, button: &str) -> Option<String> {
    match node {
        Node::Stack { children, .. } => children.iter().find_map(|node| action_of(node, button)),
        Node::Button { label, action, .. } if said(label) == button => Some(action.clone()),
        _ => None,
    }
}

fn place(set: &SetTree) -> String {
    format!("{} {}", set.anchor, json!(set.key))
}

/// One read of the bot's chat: what it said to our message, which is `m1`.
fn read(state: &str, answers: &[&str]) -> Value {
    let mut entries = vec![
        json!({"kind": "message", "role": "user", "text": "older --id m0"}),
        json!({"kind": "message", "role": "assistant", "text": "an older answer"}),
        json!({"kind": "message", "role": "user", "text": "ours --id m1"}),
    ];
    let answer = |text: &&str| json!({"kind": "message", "role": "assistant", "text": text});
    entries.extend(answers.iter().map(answer));
    json!({"ok": true, "result": {"state": state, "entries": entries}})
}

fn error(code: &str) -> Error {
    Error::new(code, "technical words")
}

impl World {
    /// A webhook, a bot and a webhook that takes messages without an answer,
    /// all allowed in the chat.
    fn new() -> Self {
        NOW.set(1_795_000_000_000);
        Self {
            plugin: Plugin::new(now),
            calls: VecDeque::new(),
            unanswered: VecDeque::new(),
            slow: false,
            held: None,
            deliveries: 0,
            results: BTreeMap::new(),
            records: BTreeMap::new(),
            stored: BTreeMap::new(),
            session: BTreeMap::new(),
            tools: json!([
                {"id": "i1", "kind": "webhook", "name": "CRM", "url": {"secret": "set"},
                    "bot": "", "answer": true, "limit": 2, "prefix": ""},
                {"id": "i2", "kind": "orca", "name": "Bot", "url": {"secret": "not-set"},
                    "bot": "helper", "answer": true, "limit": 10, "prefix": "🤖"},
                {"id": "i3", "kind": "webhook", "name": "Quiet", "url": {"secret": "set"},
                    "bot": "", "answer": false, "limit": 10, "prefix": ""},
            ]),
            allowed: BTreeMap::from([(
                chat().chat,
                json!({"i1": {"since": 0}, "i2": {"since": 0}}),
            )]),
            messages: BTreeMap::new(),
            transcripts: BTreeMap::new(),
            boxes: BTreeMap::new(),
            void: BTreeSet::new(),
            no_media: false,
            old: None,
            skipped: None,
            no_copy: false,
            replies: VecDeque::new(),
            fetched: Vec::new(),
            said: VecDeque::new(),
            closed: BTreeSet::new(),
            orca_fails: None,
            handed: Vec::new(),
            send_fails: None,
            send_ends: Some(json!({"state": "sent"})),
            sends: Vec::new(),
            tickets: BTreeMap::new(),
            toasts: Vec::new(),
            copied: Vec::new(),
            logged: Vec::new(),
        }
    }

    fn deliver(&mut self, step: impl FnOnce(&mut Plugin, String) -> Vec<Output>) -> String {
        self.deliveries += 1;
        let id = format!("d{}", self.deliveries);
        self.deliver_as(&id, step);
        id
    }

    fn deliver_as(&mut self, id: &str, step: impl FnOnce(&mut Plugin, String) -> Vec<Output>) {
        let out = step(&mut self.plugin, id.to_owned());
        self.take(out);
    }

    fn take(&mut self, out: Vec<Output>) {
        for output in out {
            match output {
                Output::Call { id, call } => self.calls.push_back((id, *call)),
                Output::Done { delivery, result } => {
                    self.results.insert(delivery, result);
                }
            }
        }
    }

    fn run(&mut self) {
        while self.step(true) {}
    }

    /// Makes the oldest call. Without `heard`, the instance never hears.
    fn step(&mut self, heard: bool) -> bool {
        let Some((id, call)) = self.calls.pop_front() else {
            return false;
        };
        let held = self.held.is_some_and(|held| held(&call));
        if held || self.slow && matches!(call, HostCall::HttpFetch(_)) {
            self.unanswered.push_back((id, call));
            return true;
        }
        let answer = self.perform(call);
        if heard {
            let out = self.plugin.answer(id, answer);
            self.take(out);
        }
        true
    }

    /// The oldest call kept waiting is answered at last.
    fn goes_on(&mut self) {
        self.held = None;
        let (id, call) = self.unanswered.pop_front().expect("a request waits");
        let answer = self.perform(call);
        let out = self.plugin.answer(id, answer);
        self.take(out);
        self.run();
    }

    /// The instance ends, and what lasts as long as Parlo with it.
    fn dies(&mut self) {
        self.plugin = Plugin::new(now);
        self.calls.clear();
        self.unanswered.clear();
        self.session.clear();
        self.slow = false;
        self.held = None;
    }

    fn opens(&mut self) {
        let started = json!({"event": "app.started@1", "account": "1"});
        self.event(&started);
    }

    fn event(&mut self, event: &Value) {
        let event = serde_json::from_value(event.clone()).unwrap();
        self.deliver(|plugin, id| plugin.event(id, event));
        self.run();
    }

    fn ready(&mut self, reason: &str) {
        let ready = serde_json::from_value(json!({"reason": reason})).unwrap();
        self.deliver(|plugin, id| plugin.ready(id, ready));
        self.run();
    }

    fn write(&mut self, ops: Vec<Op>) -> Result<(), Error> {
        let mut records = self.records.clone();
        for op in ops {
            match op {
                Op::Put(record) => {
                    if let Owner::Message(of) = &record.at.owner
                        && !self.messages.contains_key(&of.id)
                    {
                        return Err(error(code::GONE));
                    }
                    let there = records.contains_key(&record.at);
                    if record.if_absent && there {
                        return Err(error(code::EXISTS));
                    }
                    if record.if_present && !there {
                        return Err(error(code::GONE));
                    }
                    records.insert(record.at, record.value);
                }
                Op::Delete(at) => {
                    records.remove(&at);
                }
            }
        }
        self.records = records;
        Ok(())
    }

    /// The host's word on the confirmation a call names.
    fn confirmed(&self, cause: Option<&String>) -> Result<(), Error> {
        match cause {
            Some(cause) if self.void.contains(cause) => Err(error(code::CANCELLED)),
            Some(cause) if !matches!(self.results.get(cause), Some(Ok(_))) => {
                Err(error(code::NEEDS_GESTURE))
            }
            _ => Ok(()),
        }
    }

    fn perform(&mut self, call: HostCall) -> Result<Value, Error> {
        Ok(match call {
            HostCall::Sleep(time) => {
                later(time.ms as i64);
                Value::Null
            }
            HostCall::Log(line) => {
                self.logged.push(line);
                Value::Null
            }
            HostCall::StoreGet(at) => self.records.get(&at).cloned().unwrap_or_default(),
            HostCall::StoreList(query) => {
                let of_account = |owner: &Owner| match (&query.account, owner) {
                    (None, _) => true,
                    (Some(account), Owner::Message(of)) => of.account == *account,
                    (Some(account), Owner::Chat(of)) => of.account == *account,
                    (Some(_), _) => false,
                };
                let found =
                    |at: &RecordRef| at.key.starts_with(&query.prefix) && of_account(&at.owner);
                let all: Vec<_> = self.records.iter().filter(|(at, _)| found(at)).collect();
                // Pages of two, so that more than one is read.
                let from: usize = query.after.map_or(0, |after| after.parse().unwrap());
                let records = all.iter().skip(from).take(2);
                json!(Page {
                    records: records
                        .map(|(at, value)| Record::new((*at).clone(), (*value).clone()))
                        .collect(),
                    after: (from + 2 < all.len()).then(|| (from + 2).to_string()),
                })
            }
            HostCall::StoreShared(query) => {
                assert_eq!(query.shared.as_deref(), Some("parlo.transcript"));
                let Some(Owner::Message(of)) = query.owner else {
                    panic!("of one message");
                };
                let records = self.transcripts.get(&of.id).cloned();
                json!({"records": records.unwrap_or_else(|| json!([]))})
            }
            HostCall::StoreBatch(ops) => {
                self.write(ops)?;
                Value::Null
            }
            HostCall::StoreSetting(setting) => match (setting.key.as_str(), setting.chat) {
                ("tools", None) => self.tools.clone(),
                ("allowed", Some(chat)) => {
                    self.allowed.get(&chat.chat).cloned().unwrap_or_default()
                }
                other => panic!("no setting {other:?}"),
            },
            HostCall::MessagesRead(read) => {
                if read.copy && self.no_copy {
                    return Err(error(NO_COPY));
                }
                let found = |message: &MessageRef| match self.messages.get(&message.id) {
                    Some(found) => json!({"message": found}),
                    None => json!({"error": error(code::GONE)}),
                };
                json!({"messages": read.messages.iter().map(found).collect::<Vec<_>>()})
            }
            HostCall::MediaEnsureLocal(asked) => {
                if self.no_media {
                    return Err(error(code::MEDIA_EXPIRED));
                }
                let id = asked.message.id;
                json!({"blob": format!("blob-{id}"), "mime": "image/jpeg", "extension": "jpg"})
            }
            HostCall::ChatsGet(chat) => json!({"chat": chat, "name": "Ada", "kind": "direct"}),
            HostCall::ChatsAccounts => json!({"accounts": [
                {"account": "1", "id": "5511888880000@s.whatsapp.net", "name": "Shop",
                    "state": "connected"},
            ]}),
            HostCall::HttpFetch(fetch) => {
                self.confirmed(fetch.cause.as_ref())?;
                self.fetched.push(fetch);
                let pong =
                    || Ok(json!({"status": 200, "content-type": "text/plain", "body": "pong"}));
                self.replies.pop_front().unwrap_or_else(pong)?
            }
            HostCall::ProcessFile(file) => {
                json!({"path": format!("C:/files/{}-{}", file.blob, file.name)})
            }
            HostCall::ProcessRun(run) => {
                assert_eq!(run.command, "orca");
                let args: Vec<_> = run
                    .args
                    .iter()
                    .map(|arg| match arg {
                        Argument::Text(text) => text.as_str(),
                        Argument::File { file } => file.as_str(),
                    })
                    .collect();
                if args[0] == "agent" {
                    assert!(run.cause.is_none(), "reading sends nothing");
                    let read = match self.said.len() {
                        0 => read("working", &[]),
                        1 => self.said[0].clone(),
                        _ => self.said.pop_front().unwrap(),
                    };
                    return Ok(json!({"exit": 0, "stdout": read.to_string(), "stderr": ""}));
                }
                self.confirmed(run.cause.as_ref())?;
                self.handed.push((args[9].to_owned(), args[13].to_owned()));
                if let Some(error) = &self.orca_fails {
                    return Err(error.clone());
                }
                if self.closed.contains(args[9]) {
                    let refused = json!({"ok": false, "error": {"code": "chat_closed"}});
                    return Ok(json!({"exit": 1, "stdout": refused.to_string(), "stderr": ""}));
                }
                let chat = match args[9] {
                    "new" => format!("bot-chat-{}", self.handed.len()),
                    chat => chat.to_owned(),
                };
                let handle = format!("orca_session_id:{chat}");
                let sent = json!({"ok": true,
                    "result": {"message": {"id": "m1", "to_handle": handle}}});
                json!({"exit": 0, "stdout": sent.to_string(), "stderr": ""})
            }
            HostCall::OutboxSend(send) => {
                if let Some(ticket) = self.tickets.get(&send.client_token) {
                    return Ok(ticket.clone());
                }
                if let Some(error) = &self.send_fails {
                    return Err(error.clone());
                }
                let ended = self.send_ends.clone();
                let ticket = self.ticket(&send.client_token, ended);
                self.sends.push(send);
                ticket
            }
            HostCall::OutboxWithdraw(asked) => {
                let token = asked.client_token.expect("by its token");
                let Some(ticket) = self.tickets.get(&token) else {
                    return Err(error(code::GONE));
                };
                if ticket["state"] == "ended" {
                    json!({"withdrawn": false, "ticket": ticket})
                } else {
                    let taken = Some(json!({"state": "cancelled", "by": "plugin"}));
                    json!({"withdrawn": true, "ticket": self.ticket(&token, taken)})
                }
            }
            HostCall::OutboxStatus(status) => {
                let token = status.client_token.expect("by its token");
                let ticket = self.tickets.get(&token).cloned();
                ticket.ok_or_else(|| error(code::GONE))?
            }
            HostCall::ComposerCompareAndSet(set) => {
                let held = self.boxes.entry(set.chat.chat).or_default();
                match set.how {
                    Some(how) => {
                        assert_eq!(set.cause, Some(format!("d{}", self.deliveries)));
                        *held = match how {
                            How::Replace => set.text,
                            How::Append => format!("{held}\n{}", set.text),
                        };
                    }
                    None if set.expect.iter().any(|text| text.trim() == held.trim()) => {
                        *held = set.text;
                    }
                    None => return Err(error(code::BUSY)),
                }
                Value::Null
            }
            HostCall::UiSet(set) => {
                if let UiKey::Item(_) = &set.key {
                    assert!(set.at.is_some(), "a bubble has its place");
                }
                let at = place(&set);
                if set.keep == parlo_plugin_types::Keep::Session {
                    self.session.insert(at, set);
                } else {
                    self.session.remove(&at);
                    let set = set.tree.is_some().then_some(set);
                    self.stored.insert(at, set);
                }
                Value::Null
            }
            HostCall::UiToast(toast) => {
                self.toasts.push(said(&toast.text));
                Value::Null
            }
            HostCall::UiCopy(copy) => {
                assert_eq!(copy.cause, format!("d{}", self.deliveries));
                self.copied.push(copy.text);
                Value::Null
            }
            HostCall::LegacyRead(request) => {
                let old = self.old.as_ref();
                let old =
                    &old.ok_or_else(|| error(code::CAPABILITY_DENIED))?[request.item.as_str()];
                let from: usize = request.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                let rows: Vec<_> = old.iter().skip(from).take(1).cloned().collect();
                let cursor = (from + 1 < old.len()).then(|| (from + 1).to_string());
                json!({"rows": rows, "cursor": cursor})
            }
            HostCall::LegacyFinish(end) => {
                self.skipped = Some(end.skipped);
                self.old = None;
                Value::Null
            }
        })
    }

    /// A send's ticket: ended as `part` says, or waiting.
    fn ticket(&mut self, token: &str, part: Option<Value>) -> Value {
        let state = if part.is_some() { "ended" } else { "queued" };
        let ticket = json!({
            "ticket": format!("t-{token}"), "client-token": token, "chat": chat(), "state": state,
            "created-at": now(), "updated-at": now(),
            "parts": [part.unwrap_or_else(|| json!({"state": "waiting"}))],
        });
        self.tickets.insert(token.to_owned(), ticket.clone());
        ticket
    }

    /// The user clears the chat: its messages, records and bubbles go.
    fn clears(&mut self) {
        self.messages.clear();
        self.records
            .retain(|at, _| matches!(at.owner, Owner::None(_)));
        self.stored.retain(|at, _| !at.contains(&chat().chat));
        self.session.clear();
    }

    fn has(&mut self, id: &str, content: Value) {
        let (marker, body) = match content["kind"].as_str().unwrap() {
            "text" => (None, content["text"].as_str().unwrap()),
            "audio" => (Some("[voice message]"), ""),
            _ => (Some("[photo]"), ""),
        };
        let found = json!({
            "ref": message(id), "at": now(), "sender": chat().chat, "sender-name": "Ada",
            "from-me": false, "content": content,
            "copy": {"header": "[10:00] Ada: ", "marker": marker, "body": body},
        });
        self.messages.insert(id.into(), found);
    }

    fn hook(&mut self, ticket: &str, text: &str) -> String {
        let hook = serde_json::from_value(json!({
            "stage": "intercept", "ticket": ticket, "chat": chat(), "kind": "text", "text": text,
        }))
        .unwrap();
        self.deliver(|plugin, id| plugin.hook(id, hook))
    }

    /// The user sends a text; what became of it.
    fn sends_text(&mut self, ticket: &str, text: &str) -> Value {
        let id = self.hook(ticket, text);
        self.run();
        self.results[&id].clone().expect("a verdict")
    }

    fn confirmation(row: &str, messages: &[&str], prompt: Option<&str>) -> Value {
        json!({"row": row, "from": chat(), "messages": messages, "prompt": prompt})
    }

    fn forwards(&mut self, row: &str, messages: &[&str], prompt: Option<&str>) -> String {
        let confirmed = Self::confirmation(row, messages, prompt);
        let confirmed = serde_json::from_value(confirmed).unwrap();
        self.deliver(|plugin, id| plugin.forward_confirmed(id, confirmed))
    }

    fn arrival(&self, id: &str, text: &str) -> Value {
        json!({
            "event": "message.stored", "ref": message(id), "at": now(), "sender": "x",
            "sender-name": "Ada", "from-me": false, "is-new": true, "live": true, "unread": true,
            "content": {"kind": "text", "text": text},
        })
    }

    /// Ada writes.
    fn arrives(&mut self, id: &str, text: &str) {
        self.has(id, json!({"kind": "text", "text": text}));
        let arrival = self.arrival(id, text);
        self.event(&arrival);
    }

    /// The bubbles of the chat in their order, each as its lines.
    fn bubbles(&self) -> Vec<Vec<String>> {
        let mut found: Vec<_> = self
            .stored
            .iter()
            .filter(|(at, _)| at.starts_with("timeline-band@1"))
            .filter_map(|(at, set)| self.session.get(at).or(set.as_ref()))
            .collect();
        found.sort_by_key(|set| set.at);
        found
            .into_iter()
            .map(|set| match &set.tree {
                Some(Tree::Band(node)) => lines(node),
                _ => panic!("a bubble"),
            })
            .collect()
    }

    /// Presses a button of the only bubble that has it.
    fn press(&mut self, button: &str) {
        let sets = self.session.values().chain(self.stored.values().flatten());
        let (action, key) = sets
            .filter_map(|set| match &set.tree {
                Some(Tree::Band(node)) => Some((action_of(node, button)?, set.key.clone())),
                _ => None,
            })
            .next()
            .unwrap_or_else(|| panic!("no {button}"));
        self.act(&action, &key);
    }

    fn act(&mut self, action: &str, key: &UiKey) {
        let action = json!({"anchor": "timeline-band@1", "key": key, "action": action});
        let action = serde_json::from_value(action).unwrap();
        self.deliver(|plugin, id| plugin.ui_action(id, action));
        self.run();
    }

    fn typed(&self) -> &str {
        self.boxes.get(&chat().chat).map_or("", String::as_str)
    }

    fn sent_json(&self) -> Value {
        match &self.fetched.last().expect("a request").body {
            Some(Body::Json { json }) => json.clone(),
            other => panic!("another body: {other:?}"),
        }
    }

    /// No open work is left behind: only what stays for the user.
    fn is_done(&self) {
        let open: Vec<_> = self
            .records
            .keys()
            .filter(|at| {
                ["job/", "draw/", "reply/"]
                    .iter()
                    .any(|key| at.key.starts_with(key))
            })
            .collect();
        assert!(open.is_empty(), "{open:?}");
    }
}

fn item(id: &str) -> UiKey {
    UiKey::Item(ItemRef {
        account: "1".into(),
        chat: chat().chat,
        item: id.into(),
    })
}

// Forwarding.

#[test]
fn a_webhook_gets_the_messages_and_its_answer_becomes_a_draft() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "The deal is off"}));
    world.has("b", json!({"kind": "image", "here": false}));
    let id = world.forwards("i1", &["a", "b"], Some("  Open a ticket "));
    world.run();
    assert_eq!(world.results[&id], Ok(Value::Null));
    let fetch = &world.fetched[0];
    assert_eq!(fetch.cause.as_ref(), Some(&id));
    assert_eq!(
        json!(fetch.url),
        json!({"setting": "tools", "item": "i1", "field": "url"})
    );
    assert_eq!(
        (fetch.timeout_ms, fetch.max_bytes),
        (Some(300_000), Some(65_537))
    );
    let Some(Body::Form { form }) = &fetch.body else {
        panic!("a form, for the picture");
    };
    let field = |name: &str| {
        form.iter().find_map(|field| match field {
            FormField::Text {
                name: found, text, ..
            } if found == name => Some(text.clone()),
            _ => None,
        })
    };
    assert_eq!(
        field("text").unwrap(),
        "[10:00] Ada: The deal is off\n[10:00] Ada: [photo]"
    );
    assert_eq!(field("prompt").unwrap(), "Open a ticket");
    let conversation: Value = serde_json::from_str(&field("conversation").unwrap()).unwrap();
    assert_eq!(
        conversation,
        json!({"key": chat().chat, "account": "5511888880000@s.whatsapp.net"})
    );
    let file =
        json!({"name": "file", "blob": "blob-b", "file-name": "1.jpg", "mime": "image/jpeg"});
    assert_eq!(json!(form.last()), file);
    assert_eq!(world.typed(), "pong");
    assert_eq!(
        world.toasts,
        [
            "Downloading media for CRM…",
            "Sending to CRM…",
            "CRM answered. The answer is in the message box."
        ]
    );
    assert!(world.sends.is_empty(), "nothing goes to WhatsApp");
    world.is_done();
}

#[test]
fn an_answer_that_finds_the_message_box_in_use_becomes_a_bubble() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    world.boxes.insert(chat().chat, "My own words".into());
    world.forwards("i1", &["a"], None);
    world.run();
    assert_eq!(world.typed(), "My own words");
    let answer = ["@CRM answered", "pong", "[Copy]", "[Approve]", "[Delete]"];
    assert_eq!(world.bubbles(), [answer]);
    assert_eq!(world.toasts.last().unwrap(), "@CRM answered in Ada");

    world.press("Copy");
    assert_eq!(world.copied, ["pong"]);
    // The box is in use: the user says what happens to it.
    world.press("Approve");
    let asks = &world.bubbles()[0];
    assert_eq!(
        asks[2..],
        [
            "The message box already has text.",
            "[Replace]",
            "[Add to the end]",
            "[Cancel]"
        ]
    );
    world.press("Cancel");
    assert_eq!(world.bubbles(), [answer]);
    assert_eq!(world.typed(), "My own words");
    world.press("Approve");
    world.press("Add to the end");
    assert_eq!(world.typed(), "My own words\npong");
    assert_eq!(world.bubbles(), [answer]);
    world.press("Approve");
    world.press("Replace");
    assert_eq!(world.typed(), "pong");
    world.boxes.clear();
    world.press("Approve");
    assert_eq!(world.typed(), "pong");
    world.press("Delete");
    assert!(world.bubbles().is_empty());
    assert!(world.sends.is_empty());
}

#[test]
fn a_dialog_whose_messages_or_tool_are_gone_stays_open_and_says_why() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    let reason = |world: &World, id: &str| {
        let error = world.results[id].clone().unwrap_err();
        let reason = error.detail.unwrap()["reason"].clone();
        said(&serde_json::from_value(reason).unwrap())
    };
    let id = world.forwards("i1", &["a", "gone"], None);
    world.run();
    assert_eq!(reason(&world, &id), "The messages are not loaded");
    let id = world.forwards("i9", &["a"], None);
    world.run();
    assert_eq!(reason(&world, &id), "This tool is no longer in Settings");
    assert!(world.fetched.is_empty() && world.toasts.is_empty());
    world.is_done();
}

#[test]
fn a_failed_forward_says_why_and_is_not_tried_again() {
    let answers = |status: u16| Ok(json!({"status": status, "body": "secret"}));
    for (reply, words) in [
        (answers(500), "CRM answered with HTTP 500"),
        (answers(302), "CRM answered with HTTP 302"),
        (Err(error(code::UNREACHABLE)), "CRM could not be reached"),
        // It never answers: the host gives up after five minutes.
        (Err(error(code::TIMED_OUT)), "CRM could not be reached"),
        (
            Err(error(code::TOO_LARGE)),
            "The selected media is too large for CRM",
        ),
        (
            Err(error(code::REFUSED)),
            "A webhook must use HTTPS, or HTTP on this computer or your local network",
        ),
        (
            Err(error(code::KEYRING_UNAVAILABLE)),
            "Could not read the OS keyring. Unlock it and try again.",
        ),
    ] {
        let mut world = World::new();
        world.has("a", json!({"kind": "text", "text": "hi"}));
        world.replies.push_back(reply);
        world.forwards("i1", &["a"], None);
        world.run();
        assert_eq!(world.toasts.last().unwrap(), words);
        assert_eq!(world.fetched.len(), 1);
        assert_eq!(world.typed(), "");
        world.is_done();
    }
    let mut world = World::new();
    world.has("a", json!({"kind": "image"}));
    world.no_media = true;
    world.forwards("i1", &["a"], None);
    world.run();
    assert_eq!(
        world.toasts.last().unwrap(),
        "Could not download the media for CRM"
    );
    assert!(world.fetched.is_empty());
    world.is_done();
}

#[test]
fn a_tool_that_gives_no_answer_only_says_it_was_sent() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    world.forwards("i3", &["a"], None);
    world.run();
    assert_eq!(world.toasts.last().unwrap(), "Sent to Quiet");
    assert_eq!(world.typed(), "");
    world.is_done();
}

/// The app lock closed while the media came down, or a day passed.
#[test]
fn a_forward_whose_confirmation_is_over_sends_nothing() {
    for row in ["i1", "i2"] {
        let mut world = World::new();
        world.has("a", json!({"kind": "text", "text": "hi"}));
        let id = world.forwards(row, &["a"], None);
        world.void.insert(id);
        world.run();
        assert!(world.fetched.is_empty() && world.handed.is_empty());
        assert_eq!(world.typed(), "");
        world.is_done();
    }
}

/// The instance ended before the dialog heard, and the user gave up on it.
#[test]
fn a_forward_the_dialog_never_took_sends_nothing() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    let id = world.forwards("i1", &["a"], None);
    while !matches!(world.calls.front(), Some((_, HostCall::StoreBatch(_)))) {
        assert!(world.step(true));
    }
    world.step(false);
    world.dies();
    world.ready("restarted");
    assert!(!world.results.contains_key(&id));
    assert!(world.fetched.is_empty() && world.bubbles().is_empty());
    world.void.insert(id);
    world.dies();
    world.opens();
    assert!(world.fetched.is_empty() && world.bubbles().is_empty());
    world.is_done();
}

/// The confirmation comes again just while the next instance asks with it.
#[test]
fn a_forward_taken_while_it_is_under_way_is_not_forgotten() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    let id = world.forwards("i1", &["a"], None);
    while !matches!(world.calls.front(), Some((_, HostCall::StoreBatch(_)))) {
        assert!(world.step(true));
    }
    world.step(false);
    world.dies();
    let started = json!({"event": "app.started@1", "account": "1"});
    let started = serde_json::from_value(started).unwrap();
    world.deliver(|plugin, id| plugin.event(id, started));
    while !matches!(world.calls.front(), Some((_, HostCall::HttpFetch(_)))) {
        assert!(world.step(true));
    }
    let confirmed = World::confirmation("i1", &["a"], None);
    let confirmed = serde_json::from_value(confirmed).unwrap();
    world.deliver_as(&id, |plugin, id| plugin.forward_confirmed(id, confirmed));
    world.run();
    assert_eq!((world.fetched.len(), world.typed()), (1, "pong"));
    world.is_done();
}

#[test]
fn a_transcription_another_plugin_made_goes_beside_its_message() {
    let mut world = World::new();
    let shared = |state: &str, at: i64, text: &str| {
        json!({"owner": message("v"), "key": "transcript", "value": {"text": text},
            "writer": "parlo.remote-transcription", "active": true, "at": at, "state": state})
    };
    for id in ["v", "blank", "none"] {
        world.has(id, json!({"kind": "audio", "voice": true, "here": true}));
    }
    let records = json!([
        shared("read", 1, "older words"),
        shared("read", 2, " See you at ten. "),
        shared("doubt", 3, "Sea ewe"),
    ]);
    world.transcripts.insert("v".into(), records);
    let blank = json!([shared("read", 1, " ")]);
    world.transcripts.insert("blank".into(), blank);
    world.forwards("i1", &["v", "blank", "none"], None);
    world.run();
    let Some(Body::Form { form }) = &world.fetched[0].body else {
        panic!("a form, for the sound");
    };
    let messages = form.iter().find_map(|field| match field {
        FormField::Text { name, text, .. } if name == "messages" => Some(text),
        _ => None,
    });
    let messages: Value = serde_json::from_str(messages.unwrap()).unwrap();
    assert_eq!(
        messages[0]["transcription"],
        json!({"source": "audio", "text": "See you at ten.", "status": "done"})
    );
    for without in [&messages[1], &messages[2]] {
        assert!(without.get("transcription").is_none(), "{without}");
    }
}

// An Orca bot.

#[test]
fn a_bot_gets_the_messages_in_one_chat_of_its_own_for_each_whatsapp_chat() {
    let mut world = World::new();
    world.has("a", json!({"kind": "image", "here": true}));
    world.said.push_back(read("done", &["pong"]));
    world.forwards("i2", &["a"], Some("Look"));
    world.run();
    let (to, body) = &world.handed[0];
    assert_eq!(to, "new");
    assert!(body.starts_with("Prompt:\nLook\n\nForwarded messages:\n[10:00] Ada: [photo]"));
    assert!(body.contains("- C:/files/blob-a-1.jpg\n"), "{body}");
    assert_eq!(world.typed(), "pong");
    world.is_done();
    // The next one goes to the same chat, also after a restart.
    world.dies();
    world.boxes.clear();
    world.forwards("i2", &["a"], None);
    world.run();
    assert_eq!(world.handed[1].0, "bot-chat-1");
    // Its owner closed that chat: the message goes once more, to a new one.
    world.closed.insert("bot-chat-1".into());
    world.forwards("i2", &["a"], None);
    world.run();
    let chats: Vec<_> = world.handed[2..]
        .iter()
        .map(|(to, _)| to.as_str())
        .collect();
    assert_eq!(chats, ["bot-chat-1", "new"]);
    // Clearing the chat forgets the bot's.
    world.clears();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    world.forwards("i2", &["a"], None);
    world.run();
    assert_eq!(world.handed.last().unwrap().0, "new");
}

#[test]
fn a_second_send_waits_for_the_chat_of_the_first() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    world.said.push_back(read("done", &["pong"]));
    world.forwards("i2", &["a"], None);
    world.forwards("i2", &["a"], None);
    world.run();
    let chats: Vec<_> = world.handed.iter().map(|(to, _)| to.as_str()).collect();
    assert_eq!(chats, ["new", "bot-chat-1"]);
}

#[test]
fn a_command_that_fails_says_why_and_is_not_run_again() {
    for (code, words) in [
        (code::NOT_FOUND, "Orca was not found on this computer"),
        (code::REFUSED, "Parlo may not run Orca"),
        (code::TIMED_OUT, "Orca did not respond in time for Bot"),
    ] {
        let mut world = World::new();
        world.has("a", json!({"kind": "text", "text": "hi"}));
        world.said.push_back(read("done", &["pong"]));
        world.forwards("i2", &["a"], None);
        world.run();
        world.orca_fails = Some(error(code));
        world.forwards("i2", &["a"], None);
        world.run();
        let last = world.toasts.last().unwrap();
        assert!(last.starts_with(words), "{last}");
        assert_eq!(world.handed.len(), 2, "a known chat is not given up");
        world.is_done();
    }
}

#[test]
fn a_bot_that_never_answers_is_left_after_five_minutes() {
    let mut world = World::new();
    let started = now();
    let verdict = world.sends_text("t", "@Bot what now?");
    assert_eq!(verdict, json!({"verdict": "stop", "restore": "none"}));
    let bubble = &world.bubbles()[0];
    assert_eq!(
        bubble[2],
        "Bot did not answer in time. Its answer is in Orca."
    );
    let waited = now() - started;
    assert!((290_000..=300_000).contains(&waited), "{waited}");
    assert_eq!(world.handed.len(), 1);
    world.is_done();
}

const NO_CHAT: &str = "Claude couldn't find this chat's saved conversation.";

/// One read of a chat that ended in an error, which Orca gives no state.
fn dead(ours: bool, answers: &[&str]) -> Value {
    let mut read = read("", answers);
    let result = &mut read["result"];
    result.as_object_mut().unwrap().remove("state");
    let entries = result["entries"].as_array_mut().unwrap();
    if !ours {
        entries.truncate(2);
    }
    entries.push(json!({"kind": "error", "text": NO_CHAT}));
    read
}

fn stopped() -> String {
    format!(
        "Bot stopped. Ask again to start a new conversation with the bot. Orca's reason: {NO_CHAT}"
    )
}

impl World {
    /// Whether the bot's chat is on record.
    fn knows_a_chat(&self) -> bool {
        self.records.keys().any(|at| at.key == "orca/helper")
    }

    /// The bot answered once, and its chat is on record.
    fn with_a_chat() -> Self {
        let mut world = Self::new();
        world.said.push_back(read("done", &["pong"]));
        world.sends_text("t0", "@Bot hi");
        assert!(world.knows_a_chat());
        world.said.clear();
        world.handed.clear();
        later(1000);
        world
    }

    fn handed_to(&self) -> Vec<&str> {
        self.handed.iter().map(|(to, _)| to.as_str()).collect()
    }
}

#[test]
fn a_bots_chat_that_ended_in_an_error_is_not_used_again() {
    let mut world = World::with_a_chat();
    world.said = [dead(true, &["pong"]), read("done", &["well"])].into();
    world.sends_text("t", "@Bot again");
    assert_eq!(world.handed_to(), ["new"]);
    let bubbles = world.bubbles();
    assert_eq!(bubbles[2][2], "Answered");
    assert_eq!(bubbles[3][1], "well");
    world.is_done();

    // One that cannot be read, or still at work, is asked as ever.
    let mut working = dead(true, &["pong"]);
    working["result"]["state"] = json!("working");
    for before in [json!({"ok": false}), working] {
        let mut world = World::with_a_chat();
        world.said = [before, read("done", &["well"])].into();
        world.sends_text("t", "@Bot again");
        assert_eq!(world.handed_to(), ["bot-chat-1"]);
        world.is_done();
    }
}

#[test]
fn a_bot_that_stops_says_so_at_once_and_starts_anew_when_asked_again() {
    let mut world = World::with_a_chat();
    world.said = [read("done", &[]), dead(true, &[])].into();
    let started = now();
    world.sends_text("t", "@Bot again");
    assert!(now() - started < 5_000);
    assert_eq!(world.bubbles()[2][2], stopped());
    assert_eq!(world.handed_to(), ["bot-chat-1"], "never sent again");
    assert!(!world.knows_a_chat());
    world.is_done();
    world.said = [read("done", &["well"])].into();
    world.sends_text("t2", "@Bot once more");
    assert_eq!(world.handed_to(), ["bot-chat-1", "new"]);
    assert!(world.knows_a_chat());

    // A forward says it in a notice.
    let mut world = World::with_a_chat();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    world.said = [read("done", &[]), dead(true, &["Looking."])].into();
    world.forwards("i2", &["a"], None);
    world.run();
    assert_eq!(world.typed(), "Looking.");
    assert_eq!(world.toasts.last().unwrap(), &stopped());
    assert!(!world.knows_a_chat());
    world.is_done();
}

#[test]
fn what_a_bot_said_before_it_stopped_is_not_lost() {
    let mut world = World::new();
    world.said = [dead(true, &["Looking it up."])].into();
    world.sends_text("t", "@Bot the balance?");
    let bubbles = world.bubbles();
    assert_eq!(bubbles[0][2], stopped());
    assert_eq!(bubbles[1][1], "Looking it up.");
    assert_eq!(bubbles.len(), 2);
    assert!(!world.knows_a_chat());
    world.is_done();
}

/// Orca takes the message and it waits in the dead chat for ever.
#[test]
fn a_message_that_never_shows_in_a_dead_chat_is_not_waited_for() {
    let mut world = World::with_a_chat();
    world.said = [json!({"ok": false}), dead(false, &[])].into();
    let started = now();
    world.sends_text("t", "@Bot again");
    let waited = now() - started;
    assert!((15_000..20_000).contains(&waited), "{waited}");
    assert_eq!(world.bubbles()[2][2], stopped());
    assert_eq!(world.handed_to(), ["bot-chat-1"]);
    assert!(!world.knows_a_chat());
    world.is_done();
}

#[test]
fn a_contact_hears_nothing_of_a_bot_that_stopped() {
    let mut world = World::new();
    world.said = [dead(true, &[])].into();
    world.arrives("m", "@Bot when is it?");
    assert!(world.sends.is_empty());
    let says = format!("Nothing was sent. {}", stopped());
    assert_eq!(world.bubbles()[0][1], says);
    world.is_done();
    // One who had an answer: as when the chat cannot be read any more.
    let mut world = World::new();
    world.said = [dead(true, &["Looking it up."])].into();
    world.arrives("m", "@Bot when is it?");
    assert_eq!(world.sends.len(), 1);
    assert!(world.bubbles().is_empty());
    assert!(!world.knows_a_chat());
    world.is_done();
}

/// #72: the draft grows while it is untouched.
#[test]
fn a_bot_that_answers_twice_grows_the_draft_and_spares_an_edited_one() {
    for edited in [false, true] {
        let mut world = World::new();
        world.has("a", json!({"kind": "text", "text": "hi"}));
        let first = ["Looking it up."];
        let both = ["Looking it up.", "It is 199.48."];
        world.said = [
            read("done", &first),
            read("working", &first),
            read("done", &both),
        ]
        .into();
        world.forwards("i2", &["a"], None);
        while world.typed().is_empty() {
            assert!(world.step(true));
        }
        if edited {
            world.boxes.insert(chat().chat, "My own words".into());
        }
        world.run();
        let whole = "Looking it up.\n\nIt is 199.48.";
        if edited {
            assert_eq!(world.typed(), "My own words");
            assert_eq!(world.bubbles()[0][1], whole);
        } else {
            assert_eq!(world.typed(), whole);
            assert!(world.bubbles().is_empty());
        }
        world.is_done();
    }
}

// Asking in the message box.

#[test]
fn a_question_goes_to_the_tool_alone_and_its_answer_is_a_bubble() {
    let mut world = World::new();
    world.slow = true;
    let verdict = world.sends_text("t", "is this fine, @crm? \"hello\"");
    assert_eq!(verdict, json!({"verdict": "stop", "restore": "none"}));
    let question = "is this fine, @crm? \"hello\"";
    assert_eq!(
        world.bubbles(),
        [["@CRM", question, "Waiting for the answer…", "[Delete]"]]
    );
    later(1000);
    world.goes_on();
    let sent = world.sent_json();
    assert_eq!(sent["text"], "");
    assert_eq!(sent["prompt"], "is this fine? \"hello\"");
    assert!(sent.get("messages").is_none());
    assert_eq!(sent["conversation"]["key"], json!(chat().chat));
    assert_eq!(
        world.bubbles(),
        [
            vec!["@CRM", question, "Answered", "[Delete]"],
            vec!["@CRM answered", "pong", "[Copy]", "[Approve]", "[Delete]"]
        ]
    );
    assert_eq!(world.toasts, ["@CRM answered in Ada"]);
    assert_eq!(world.typed(), "", "never the message box by itself");
    assert!(world.sends.is_empty());
    world.is_done();
}

#[test]
fn a_text_that_cannot_ask_stays_and_an_ordinary_one_goes() {
    let mut world = World::new();
    let ordinary = world.sends_text("t1", "write to ada@crm.com");
    assert_eq!(ordinary, json!({"verdict": "continue"}));
    for (ticket, text, reason) in [
        (
            "t2",
            "@CRM and @Bot, hi",
            "Mention only one tool per question",
        ),
        (
            "t3",
            "@CRM",
            "Write the question for the tool after its name",
        ),
    ] {
        let verdict = world.sends_text(ticket, text);
        let expected = json!({"verdict": "stop", "restore": "original", "reason": reason});
        assert_eq!(verdict, expected);
    }
    assert!(world.fetched.is_empty() && world.bubbles().is_empty());
}

#[test]
fn a_question_without_an_answer_says_so() {
    for (tool, reply, state) in [
        ("@Quiet", None, "No answer"),
        (
            "@CRM",
            Some(Ok(json!({"status": 200, "body": " "}))),
            "No answer",
        ),
        (
            "@CRM",
            Some(Ok(json!({"status": 404, "body": ""}))),
            "CRM answered with HTTP 404",
        ),
        (
            "@CRM",
            Some(Err(error(code::TIMED_OUT))),
            "CRM could not be reached",
        ),
    ] {
        let mut world = World::new();
        world.replies.extend(reply);
        world.sends_text("t", &format!("{tool} hi"));
        assert_eq!(world.bubbles()[0][2], state);
        assert_eq!(world.bubbles().len(), 1);
        world.is_done();
    }
}

#[test]
fn a_bot_that_answers_twice_leaves_a_bubble_for_each_turn() {
    let mut world = World::new();
    world.said = [
        read("done", &["Looking it up."]),
        read("done", &["Looking it up.", "It is 199.48."]),
    ]
    .into();
    world.sends_text("t", "@Bot the balance?");
    let said: Vec<_> = world
        .bubbles()
        .into_iter()
        .map(|mut lines| lines.remove(1))
        .collect();
    assert_eq!(
        said,
        ["@Bot the balance?", "Looking it up.", "It is 199.48."]
    );
    world.is_done();
}

#[test]
fn an_answer_after_the_question_was_deleted_or_the_chat_cleared_is_dropped() {
    for clears in [false, true] {
        let mut world = World::new();
        world.slow = true;
        world.sends_text("t", "@CRM hi");
        world.has("a", json!({"kind": "text", "text": "hi"}));
        world.forwards("i1", &["a"], None);
        world.arrives("m", "@CRM hi");
        assert_eq!(world.unanswered.len(), 3);
        if clears {
            world.clears();
        } else {
            world.press("Delete");
        }
        for _ in 0..3 {
            world.goes_on();
        }
        assert!(world.bubbles().is_empty(), "{:?}", world.bubbles());
        assert_eq!(world.sends.len(), usize::from(!clears));
        assert_eq!(world.typed(), if clears { "" } else { "pong" });
        world.is_done();
        let of_chat = |at: &&RecordRef| !matches!(at.owner, Owner::None(_));
        let left: Vec<_> = world.records.keys().filter(of_chat).collect();
        assert!(!clears || left.is_empty(), "{left:?}");
    }
}

#[test]
fn a_question_deleted_before_it_leaves_asks_nobody() {
    let mut world = World::new();
    let id = world.hook("t", "@CRM hi");
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.press("Delete");
    assert!(world.fetched.is_empty() && world.bubbles().is_empty());
    world.is_done();
}

#[test]
fn a_bots_later_turn_after_the_chat_was_cleared_is_dropped() {
    let mut world = World::new();
    world.said = [
        read("done", &["Looking it up."]),
        read("done", &["Looking it up.", "It is 199.48."]),
    ]
    .into();
    world.arrives_until("m", "@Bot the balance?", |world| world.sends.len() == 1);
    world.clears();
    world.run();
    assert_eq!(world.sends.len(), 1);
    assert!(world.bubbles().is_empty());
    world.is_done();
}

impl World {
    fn arrives_until(&mut self, id: &str, text: &str, stop: impl Fn(&Self) -> bool) {
        self.has(id, json!({"kind": "text", "text": text}));
        let arrival = serde_json::from_value(self.arrival(id, text)).unwrap();
        self.deliver(|plugin, id| plugin.event(id, arrival));
        while !stop(self) {
            assert!(self.step(true));
        }
    }
}

// Mentions by contacts.

#[test]
fn a_contact_gets_the_answer_as_a_reply_that_carries_its_mark() {
    let mut world = World::new();
    world.said.push_back(read("done", &["Friday"]));
    world.arrives("m", "@Bot when is it?");
    let (_, body) = &world.handed[0];
    assert!(
        body.starts_with(
            "Prompt:\nwhen is it?\n\nForwarded messages:\n[10:00] Ada: @Bot when is it?"
        ),
        "{body}"
    );
    let send = &world.sends[0];
    assert_eq!(send.reply_to.as_deref(), Some("m"));
    assert_eq!(
        json!(send.parts),
        json!([{"kind": "text", "text": "🤖 Friday"}])
    );
    let mark = send.band.as_ref().unwrap();
    assert_eq!(lines(mark), ["Sent automatically by @Bot"]);
    assert!(send.client_token.len() <= 200);
    assert_eq!((world.sends.len(), world.typed()), (1, ""));
    assert!(world.bubbles().is_empty() && world.toasts.is_empty());
    world.is_done();
    // The same event again asks nobody.
    let again = world.arrival("m", "@Bot when is it?");
    world.event(&again);
    assert_eq!(world.handed.len(), 1);
}

#[test]
fn only_a_new_message_in_a_chat_that_allows_the_tool_asks_it() {
    let mut world = World::new();
    for change in [
        json!({"from-me": true}),
        json!({"unread": false}),
        json!({"live": false}),
        json!({"edited": true}),
    ] {
        world.has("m", json!({"kind": "text", "text": "@CRM hi"}));
        let mut event = world.arrival("m", "@CRM hi");
        for (key, value) in change.as_object().unwrap() {
            event[key] = value.clone();
        }
        world.event(&event);
    }
    world.arrives("n", "@Quiet hi");
    world.allowed.clear();
    world.arrives("o", "@CRM hi");
    assert!(world.fetched.is_empty() && world.sends.is_empty());
    assert!(world.records.is_empty() && world.bubbles().is_empty());
}

#[test]
fn a_mention_over_the_limit_is_not_asked_and_the_user_is_told() {
    let mut world = World::new();
    for id in ["a", "b"] {
        world.arrives(id, "@CRM hi");
        // The count is not the instance's.
        world.dies();
    }
    world.arrives("c", "@CRM hi");
    assert_eq!((world.fetched.len(), world.sends.len()), (2, 2));
    let bubble = &world.bubbles()[0];
    assert_eq!(bubble[0], "@CRM did not answer Ada's mention");
    assert!(bubble[1].starts_with("Nothing was sent: the tool reached its limit"));
    // Another tool has its own, and an hour later there is room again.
    world.said.push_back(read("done", &["pong"]));
    world.arrives("d", "@Bot hi");
    later(HOUR);
    world.arrives("e", "@CRM hi");
    assert_eq!((world.fetched.len(), world.sends.len()), (3, 4));
}

type TakenAway = (fn(&mut World), &'static str);

/// The user takes a tool away from a chat, which must hold for what it was
/// asked before.
const TAKEN_AWAY: [TakenAway; 3] = [
    (
        |world| world.allowed.clear(),
        "Nothing was sent. Ada can no longer ask CRM",
    ),
    (
        |world| world.tools[0]["answer"] = json!(false),
        "Nothing was sent. Ada can no longer ask CRM",
    ),
    (
        |world| {
            world.tools = json!([]);
            world.allowed.clear();
        },
        "Nothing was sent. This tool is no longer in Settings",
    ),
];

#[test]
fn no_answer_goes_to_a_contact_once_the_tool_was_taken_away() {
    for (take_away, says) in TAKEN_AWAY {
        // While the tool works on it.
        let mut world = World::new();
        world.slow = true;
        world.arrives("m", "@CRM hi");
        take_away(&mut world);
        world.goes_on();
        assert!(world.sends.is_empty(), "{says}");
        assert_eq!(world.bubbles()[0][1], says);
        world.is_done();

        // Before the tool was asked, and Parlo closed in between.
        let mut world = World::new();
        world.arrives_until("m", "@CRM hi", |world| {
            world.records.keys().any(|at| at.key.starts_with("job/"))
        });
        world.dies();
        take_away(&mut world);
        world.opens();
        assert!(world.fetched.is_empty() && world.sends.is_empty(), "{says}");
        assert_eq!(world.bubbles()[0][1], says);
        world.is_done();

        // With the answer there, just before it was handed over.
        let mut world = World::new();
        world.arrives_until("m", "@CRM hi", |world| {
            world.records.keys().any(|at| at.key.starts_with("reply/"))
        });
        world.dies();
        take_away(&mut world);
        world.opens();
        assert!(world.sends.is_empty(), "{says}");
        assert_eq!(world.bubbles()[0][1], says);
        world.is_done();
    }
}

#[test]
fn a_bots_later_turn_does_not_go_once_the_tool_was_taken_away() {
    let mut world = World::new();
    world.said = [
        read("done", &["Looking it up."]),
        read("done", &["Looking it up.", "It is 199.48."]),
    ]
    .into();
    world.arrives_until("m", "@Bot the balance?", |world| world.sends.len() == 1);
    world.allowed.clear();
    world.run();
    assert_eq!(world.sends.len(), 1);
    assert!(world.bubbles().is_empty(), "its people had an answer");
    world.is_done();
}

/// It waits for its pace, or for the user's word on what a guard found.
#[test]
fn a_reply_that_waits_is_taken_back_with_the_tool() {
    for (at, (take_away, _)) in TAKEN_AWAY.into_iter().enumerate() {
        let mut world = World::new();
        world.send_ends = None;
        world.arrives("m", "@CRM hi");
        world.said.push_back(read("done", &["pong"]));
        world.arrives("n", "@Bot hi");
        let tokens: Vec<_> = world
            .sends
            .iter()
            .map(|send| send.client_token.clone())
            .collect();
        take_away(&mut world);
        // What the chat may still ask goes its way.
        if at == 0 {
            world
                .allowed
                .insert(chat().chat, json!({"i2": {"since": 0}}));
        }
        let changed = match at {
            0 => {
                json!({"event": "settings.changed@1", "key": "allowed", "chat": chat(), "item": "i1"})
            }
            _ => json!({"event": "settings.changed@1", "key": "tools", "item": "i1"}),
        };
        world.event(&changed);
        assert_eq!(world.tickets[&tokens[0]]["state"], "ended", "{at}");
        let other = if at == 2 { "ended" } else { "queued" };
        assert_eq!(world.tickets[&tokens[1]]["state"], other, "{at}");
        assert!(world.bubbles().is_empty());
    }
}

#[test]
fn a_reply_that_cannot_go_sends_nothing_and_says_why() {
    let failed = |code: &str| json!({"state": "failed", "error": error(code)});
    type Case = (fn(&mut World, Value), Value, &'static str);
    let cases: [Case; 6] = [
        (
            |world, _| world.replies.push_back(Err(error(code::UNREACHABLE))),
            Value::Null,
            "Nothing was sent. CRM could not be reached",
        ),
        (
            |world, _| {
                world
                    .replies
                    .push_back(Ok(json!({"status": 200, "body": ""})))
            },
            Value::Null,
            "Nothing was sent. No answer",
        ),
        (
            |world, _| world.send_fails = Some(error(code::READ_ONLY)),
            Value::Null,
            "Nothing was sent. This conversation is read-only",
        ),
        (
            |world, _| world.send_fails = Some(error(code::RATE_LIMITED)),
            Value::Null,
            "Nothing was sent. Plugins reached their limit of messages",
        ),
        (
            |world, ended| world.send_ends = Some(ended),
            failed(code::OFFLINE),
            "Nothing was sent. Parlo was offline",
        ),
        (
            |world, ended| world.send_ends = Some(ended),
            json!({"state": "unknown"}),
            "The reply may not have arrived. It is not sent again.",
        ),
    ];
    for (break_it, ended, words) in cases {
        let mut world = World::new();
        break_it(&mut world, ended);
        world.arrives("m", "@CRM hi");
        assert_eq!(world.bubbles()[0][1], words);
        assert_eq!(world.typed(), "", "never where it could be sent by mistake");
        world.is_done();
    }
}

#[test]
fn a_reply_that_waits_is_settled_when_its_send_ends() {
    for (part, bubble) in [
        (json!({"state": "sent"}), None),
        (json!({"state": "cancelled", "by": "user"}), None),
        (
            json!({"state": "failed", "error": error(code::QUOTE_GONE)}),
            Some("Nothing was sent. The message it answers is no longer available"),
        ),
    ] {
        for heard in [true, false] {
            let mut world = World::new();
            world.send_ends = None;
            world.arrives("m", "@CRM hi");
            assert!(world.bubbles().is_empty());
            let token = world.sends[0].client_token.clone();
            let ticket = world.ticket(&token, Some(part.clone()));
            if heard {
                world.event(&json!({"event": "ticket.changed@1", "ticket": ticket}));
            } else {
                // Parlo closed before it was said, and opens hours later.
                world.dies();
                later(5 * HOUR);
                world.opens();
            }
            let found = world.bubbles();
            assert_eq!(found.first().map(|lines| lines[1].as_str()), bubble);
            assert_eq!(world.sends.len(), 1);
            world.is_done();
        }
    }
}

#[test]
fn a_bot_that_answers_twice_sends_a_reply_for_each_turn() {
    let mut world = World::new();
    world.said = [
        read("done", &["Looking it up."]),
        read("done", &["Looking it up.", "It is 199.48."]),
    ]
    .into();
    world.arrives("m", "@Bot the balance?");
    let texts: Vec<_> = world
        .sends
        .iter()
        .map(|send| json!(send.parts)[0]["text"].clone())
        .collect();
    assert_eq!(texts, ["🤖 Looking it up.", "🤖 It is 199.48."]);
    assert_ne!(world.sends[0].client_token, world.sends[1].client_token);
    world.is_done();
}

// Settings and menus.

#[test]
fn the_tools_of_settings_are_offered_and_a_change_is_seen_at_once() {
    let mut world = World::new();
    world.ready("enabled");
    let offered = |world: &World, anchor: &str| {
        let set = world.stored[&format!("{anchor} \"*\"")].as_ref();
        json!(set.and_then(|set| set.tree.as_ref())).to_string()
    };
    for name in ["CRM", "Bot", "Quiet"] {
        assert!(offered(&world, "forward.destination@1").contains(name));
        assert!(offered(&world, "composer.mention@1").contains(name));
    }
    assert!(offered(&world, "chat-menu").contains("allowed"));
    world.tools = json!([]);
    world.event(&json!({"event": "settings.changed@1", "key": "tools"}));
    assert_eq!(offered(&world, "forward.destination@1"), "null");
    assert_eq!(offered(&world, "composer.mention@1"), "null");
}

#[test]
fn a_chat_wears_a_mark_while_it_may_ask_a_tool() {
    let mut world = World::new();
    let marked = |world: &World| {
        let at = format!("chat-badge@1 {}", json!(chat()));
        world.stored.get(&at).is_some_and(Option::is_some)
    };
    let mut changed =
        json!({"event": "settings.changed@1", "key": "allowed", "chat": chat(), "item": "i1"});
    world.event(&changed);
    assert!(marked(&world));
    assert_eq!(
        world.toasts.last().unwrap(),
        "Ada can now ask CRM by mention"
    );
    world
        .allowed
        .insert(chat().chat, json!({"i2": {"since": 0}}));
    world.event(&changed);
    assert!(marked(&world));
    assert_eq!(world.toasts.last().unwrap(), "Ada can no longer ask CRM");
    // Turned off as a whole, in Settings.
    world.allowed.clear();
    changed.as_object_mut().unwrap().remove("item");
    world.event(&changed);
    assert!(!marked(&world));
    assert_eq!(
        world.toasts.last().unwrap(),
        "Ada can no longer ask External tools"
    );
    // The last tool the chat could ask is removed from Settings.
    world
        .allowed
        .insert(chat().chat, json!({"i1": {"since": 0}}));
    world.event(&changed);
    assert!(marked(&world));
    world.allowed.clear();
    world.event(&json!({"event": "settings.changed@1", "key": "tools", "item": "i1"}));
    assert!(!marked(&world));
}

fn draws_a_bubble(call: &HostCall) -> bool {
    matches!(call, HostCall::UiSet(set) if set.anchor == "timeline-band@1")
}

/// The marks are drawn again in the background as the user unchecks the tool.
#[test]
fn a_mark_drawn_again_does_not_outlive_its_last_tool() {
    let mut world = World::new();
    let changed =
        json!({"event": "settings.changed@1", "key": "allowed", "chat": chat(), "item": "i1"});
    world.event(&changed);
    world.dies();
    world.held = Some(|call| {
        matches!(call, HostCall::StoreBatch(ops)
            if ops.iter().any(|op| matches!(op, Op::Put(record) if record.at.key == "badge")))
    });
    world.ready("updated");
    assert_eq!(world.unanswered.len(), 1);
    world.allowed.clear();
    world.held = None;
    world.event(&changed);
    world.goes_on();
    let at = format!("chat-badge@1 {}", json!(chat()));
    assert!(world.stored.get(&at).is_none_or(Option::is_none));
    assert!(!world.records.keys().any(|at| at.key == "badge"));
}

#[test]
fn a_question_about_the_message_box_outlives_the_drawing_of_every_bubble() {
    let mut world = World::new();
    world.has("a", json!({"kind": "text", "text": "hi"}));
    world.boxes.insert(chat().chat, "My own words".into());
    world.forwards("i1", &["a"], None);
    world.run();
    world.dies();
    world.held = Some(|call| matches!(call, HostCall::StoreList(query) if query.prefix == "note/"));
    world.ready("updated");
    world.press("Approve");
    let asks = world.bubbles();
    assert!(asks[0].contains(&"[Replace]".to_owned()), "{asks:?}");
    world.goes_on();
    assert_eq!(world.bubbles(), asks);
    world.press("Cancel");
    assert!(world.bubbles()[0].contains(&"[Approve]".to_owned()));
}

/// The host refuses what a handler from before the clear writes, but the
/// start's own work comes of no chat.
#[test]
fn a_bubble_being_drawn_as_the_chat_is_cleared_goes_too() {
    let mut world = World::new();
    world.sends_text("t", "@CRM hi");
    world.dies();
    world.held = Some(draws_a_bubble);
    world.ready("updated");
    assert_eq!(world.unanswered.len(), 1);
    world.clears();
    world.goes_on();
    assert!(world.bubbles().is_empty(), "{:?}", world.bubbles());
}

#[test]
fn after_an_update_every_bubble_is_drawn_again() {
    let mut world = World::new();
    world.sends_text("t", "@CRM hi");
    let bubbles = world.bubbles();
    world.stored.clear();
    world.dies();
    let ready = serde_json::from_value(json!({"reason": "updated"})).unwrap();
    world.deliver(|plugin, id| plugin.ready(id, ready));
    // Parlo closes in the middle of it.
    while !world.records.keys().any(|at| at.key == "redraw") {
        assert!(world.step(true));
    }
    world.dies();
    world.opens();
    assert_eq!(world.bubbles(), bubbles);
    assert!(!world.records.keys().any(|at| at.key == "redraw"));
}

// The instance ends at every call.

/// Plays `begins` and kills the instance at each of its calls in turn, before
/// or after the call is made, then opens Parlo again after `away`; `again`
/// delivers once more what had no answer.
fn killed_at_every_call(
    away: i64,
    new: impl Fn() -> World,
    begins: impl Fn(&mut World) -> String,
    again: impl Fn(&mut World, &str),
    check: impl Fn(&World, &str),
) {
    let steps = {
        let mut world = new();
        begins(&mut world);
        std::iter::from_fn(|| world.step(true).then_some(())).count()
    };
    assert!(steps > 8, "{steps}");
    for heard in [true, false] {
        for reason in ["restarted", "app"] {
            for stop in 0..steps {
                let mut world = new();
                let id = begins(&mut world);
                for step in 0..=stop {
                    world.step(heard || step < stop);
                }
                world.dies();
                later(away);
                if reason == "restarted" {
                    world.ready("restarted");
                } else {
                    world.opens();
                }
                if !world.results.contains_key(&id) {
                    again(&mut world, &id);
                    world.run();
                }
                world.is_done();
                check(
                    &world,
                    &format!("call {stop} of {steps}, heard: {heard}, {reason}"),
                );
            }
        }
    }
}

#[test]
fn a_question_is_asked_once_and_ends_wherever_the_instance_does() {
    let again = |world: &mut World, id: &str| {
        let hook = serde_json::from_value(json!({
            "stage": "intercept", "ticket": "t", "chat": chat(), "kind": "text", "text": "@CRM hi",
        }))
        .unwrap();
        world.deliver_as(id, |plugin, id| plugin.hook(id, hook));
    };
    for away in [1000, HOUR] {
        let unasked = Cell::new(0);
        killed_at_every_call(
            away,
            World::new,
            |world| world.hook("t", "@CRM hi"),
            again,
            |world, at| {
                assert!(world.fetched.len() <= 1, "{at}");
                let bubbles = world.bubbles();
                let state = bubbles[0][2].as_str();
                match state {
                    "Answered" => assert_eq!(bubbles[1][1], "pong", "{at}"),
                    INTERRUPTED => assert_eq!(bubbles.len(), 1, "{at}"),
                    other => panic!("{at}: {other}"),
                }
                if state == INTERRUPTED && world.fetched.is_empty() {
                    unasked.set(unasked.get() + 1);
                }
                assert!(world.sends.is_empty() && world.typed().is_empty(), "{at}");
            },
        );
        // Only between the record that says it may have left and the request.
        assert!(away == HOUR || unasked.get() <= 4, "{unasked:?}");
    }
}

#[test]
fn a_contact_is_answered_once_or_the_user_is_told_wherever_the_instance_ends() {
    for away in [1000, HOUR] {
        killed_at_every_call(
            away,
            || {
                let mut world = World::new();
                world.has("m", json!({"kind": "text", "text": "@CRM hi"}));
                world
            },
            |world| {
                let event = serde_json::from_value(world.arrival("m", "@CRM hi")).unwrap();
                world.deliver(|plugin, id| plugin.event(id, event))
            },
            |world, id| {
                let event = serde_json::from_value(world.arrival("m", "@CRM hi")).unwrap();
                world.deliver_as(id, |plugin, id| plugin.event(id, event));
            },
            |world, at| {
                assert!(world.fetched.len() <= 1, "{at}");
                let told = world.bubbles();
                assert_eq!(world.sends.len() + told.len(), 1, "{at}: {told:?}");
                if let Some(told) = told.first() {
                    let why = told[1].as_str();
                    // An answer that was there goes, unless it is late.
                    let asked = "Nothing was sent. Parlo closed before the answer came.";
                    let late = "Nothing was sent. Parlo closed before the reply went.";
                    assert!(why == asked || away == HOUR && why == late, "{at}: {why}");
                }
            },
        );
    }
}

#[test]
fn a_forward_goes_once_and_its_answer_is_not_lost_wherever_the_instance_ends() {
    let forwarded = World::confirmation("i1", &["a", "b"], None);
    let new = || {
        let mut world = World::new();
        world.has("a", json!({"kind": "text", "text": "hi"}));
        world.has("b", json!({"kind": "image"}));
        world
    };
    killed_at_every_call(
        HOUR,
        new,
        |world| world.forwards("i1", &["a", "b"], None),
        |world, id| {
            let confirmed = serde_json::from_value(forwarded.clone()).unwrap();
            world.deliver_as(id, |plugin, id| plugin.forward_confirmed(id, confirmed));
        },
        |world, at| {
            assert!(world.fetched.len() <= 1, "{at}");
            let told = world.bubbles();
            match told.first() {
                None => assert_eq!(world.typed(), "pong", "{at}"),
                Some(told) => assert!(told[1].contains("were not sent again"), "{at}: {told:?}"),
            }
        },
    );
}

/// The bot answers in two turns; only a kill between the command and its
/// record loses the chat to read.
#[test]
fn a_bot_is_asked_once_and_read_again_wherever_the_instance_ends() {
    let new = || {
        let mut world = World::new();
        world.said = [
            read("working", &[]),
            read("done", &["Looking it up."]),
            read("done", &["Looking it up.", "It is 199.48."]),
        ]
        .into();
        world
    };
    let again = |world: &mut World, id: &str| {
        let hook = serde_json::from_value(json!({
            "stage": "intercept", "ticket": "t", "chat": chat(), "kind": "text", "text": "@Bot hi",
        }))
        .unwrap();
        world.deliver_as(id, |plugin, id| plugin.hook(id, hook));
    };
    let answered = Cell::new(0);
    let interrupted = Cell::new(0);
    killed_at_every_call(
        1000,
        new,
        |world| world.hook("t", "@Bot hi"),
        again,
        |world, at| {
            assert!(world.handed.len() <= 1, "{at}");
            let bubbles = world.bubbles();
            if bubbles[0][2] == INTERRUPTED {
                interrupted.set(interrupted.get() + 1);
                assert_eq!(bubbles.len(), 1, "{at}");
                return;
            }
            answered.set(answered.get() + 1);
            assert_eq!(bubbles[0][2], "Answered", "{at}");
            let said: Vec<_> = bubbles[1..].iter().map(|lines| lines[1].as_str()).collect();
            // Both turns may be read at once.
            assert_eq!(said.join("\n\n"), "Looking it up.\n\nIt is 199.48.", "{at}");
        },
    );
    assert!(
        answered.get() > 5 * interrupted.get(),
        "{answered:?} {interrupted:?}"
    );
}

/// Only the user turns the plugin on again: nothing that had not left goes by
/// itself, and what was under way is told.
#[test]
fn turned_off_and_on_again_nothing_leaves_wherever_that_was() {
    type Begins = fn(&mut World);
    let begins: [Begins; 4] = [
        |world| drop(world.hook("t", "@CRM hi")),
        |world| drop(world.forwards("i1", &["a"], None)),
        |world| {
            let event = serde_json::from_value(world.arrival("a", "@CRM hi")).unwrap();
            world.deliver(|plugin, id| plugin.event(id, event));
        },
        |world| {
            let event = serde_json::from_value(world.arrival("a", "@Bot hi")).unwrap();
            world.deliver(|plugin, id| plugin.event(id, event));
        },
    ];
    for (kind, begins) in begins.into_iter().enumerate() {
        for stop in 0.. {
            let mut world = World::new();
            world.said.push_back(read("done", &["pong"]));
            world.has("a", json!({"kind": "text", "text": "@CRM hi"}));
            begins(&mut world);
            let whole = (0..stop).any(|_| !world.step(true));
            let left = |world: &World| [&world.fetched.len(), &world.handed.len()].map(|n| *n);
            let (asked, sent) = (left(&world), world.sends.len());
            world.dies();
            later(1000);
            world.ready("enabled");
            world.opens();
            assert_eq!(
                (left(&world), world.sends.len()),
                (asked, sent),
                "{kind} {stop}"
            );
            world.is_done();
            if whole {
                assert!(stop > 8, "{stop}");
                break;
            }
        }
    }
    // What the user asks from then on does leave, also after a restart.
    let mut world = World::new();
    world.ready("enabled");
    later(1000);
    let id = world.hook("t", "@CRM hi");
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.dies();
    world.opens();
    assert_eq!(world.fetched.len(), 1);
}

#[test]
fn a_bot_that_stopped_is_told_once_wherever_the_instance_ends() {
    killed_at_every_call(
        1000,
        || {
            let mut world = World::new();
            world.said = [dead(true, &["Looking it up."])].into();
            world
        },
        |world| world.hook("t", "@Bot hi"),
        |world, id| {
            let hook = serde_json::from_value(json!({
                "stage": "intercept", "ticket": "t", "chat": chat(), "kind": "text",
                "text": "@Bot hi",
            }))
            .unwrap();
            world.deliver_as(id, |plugin, id| plugin.hook(id, hook));
        },
        |world, at| {
            assert!(world.handed.len() <= 1, "{at}");
            let bubbles = world.bubbles();
            if bubbles[0][2] == INTERRUPTED {
                return assert_eq!(bubbles.len(), 1, "{at}");
            }
            assert_eq!(bubbles[0][2], stopped(), "{at}");
            assert_eq!(bubbles.len(), 2, "{at}");
            assert!(!world.knows_a_chat(), "{at}");
        },
    );
}

#[test]
fn a_deleted_bubble_does_not_come_back_wherever_the_instance_ends() {
    let begins = |world: &mut World| {
        let action = json!({"anchor": "timeline-band@1", "key": item("t"), "action": "delete"});
        let action = serde_json::from_value(action).unwrap();
        world.deliver(|plugin, id| plugin.ui_action(id, action))
    };
    for stop in 0..4 {
        for heard in [true, false] {
            let mut world = World::new();
            world.sends_text("t", "@Quiet hi");
            assert_eq!(world.bubbles().len(), 1);
            begins(&mut world);
            for step in 0..=stop {
                world.step(heard || step < stop);
            }
            world.dies();
            world.opens();
            assert!(world.bubbles().is_empty(), "{stop} {heard}");
            world.is_done();
        }
    }
}

// What Parlo kept while this was a part of it.

fn old() -> BTreeMap<&'static str, Vec<Value>> {
    let note = |id: &str, at: i64, kind: Value| json!({"chat": chat(), "note": {"id": id, "chat": chat().chat, "at": at, "tool": "CRM", "kind": kind}});
    BTreeMap::from([
        ("external-tools.chats", vec![json!({"chat": chat()})]),
        (
            "external-tools.orca-chats",
            vec![json!({"chat": chat(), "bot": "helper", "orca-chat": "from-before"})],
        ),
        (
            "external-tools.notes",
            vec![
                note(
                    "n1",
                    1,
                    json!({"kind": "query", "text": "@CRM hi", "state": {"state": "answered"}}),
                ),
                note(
                    "n2",
                    2,
                    json!({"kind": "answer", "text": "pong", "query": "n1"}),
                ),
                note(
                    "n3",
                    3,
                    json!({"kind": "query", "text": "@CRM?", "state": {"state": "waiting"}}),
                ),
                note(
                    "n4",
                    4,
                    json!({"kind": "auto_failed", "sender": "Ada", "reason": "CRM could not be reached"}),
                ),
                note("n5", 5, json!({"kind": "auto_sent", "message": "m"})),
                note("n6", 6, json!({"kind": "from_the_future"})),
            ],
        ),
    ])
}

#[test]
fn what_was_there_before_is_kept_wherever_the_instance_ends() {
    let ready = |world: &mut World| {
        let ready = serde_json::from_value(json!({"reason": "enabled"})).unwrap();
        world.deliver(|plugin, id| plugin.ready(id, ready));
    };
    for calls in 0.. {
        let mut world = World::new();
        world.old = Some(old());
        ready(&mut world);
        let whole = (0..calls).any(|_| !world.step(true));
        world.step(false);
        world.dies();
        ready(&mut world);
        world.run();
        assert!(world.old.is_none(), "after {calls}");
        // The note of a kind nobody knows stays where it was.
        assert_eq!(world.skipped, Some(true), "after {calls}");
        let shown: Vec<_> = world
            .bubbles()
            .into_iter()
            .map(|lines| lines[..2].join(" | "))
            .collect();
        assert_eq!(
            shown,
            [
                "@CRM | @CRM hi",
                "@CRM answered | pong",
                "@CRM | @CRM?",
                "@CRM did not answer Ada's mention | Nothing was sent. CRM could not be reached",
            ]
        );
        assert_eq!(world.bubbles()[2][2], INTERRUPTED);
        let marks = [json!(message("m")), json!(chat())];
        for (anchor, key) in ["message-band", "chat-badge@1"].iter().zip(&marks) {
            assert!(world.stored[&format!("{anchor} {key}")].is_some());
        }
        assert!(world.fetched.is_empty() && world.handed.is_empty());
        world.is_done();
        // The bot goes on in the chat it had.
        world.sends_text("t", "@Bot hi");
        assert_eq!(world.handed[0].0, "from-before");
        if whole {
            assert!(calls > 20, "every call was tried: {calls}");
            break;
        }
    }
}

/// An account that was handed over in part gives the same rows at each start.
#[test]
fn a_bubble_from_before_that_the_user_deleted_does_not_come_back() {
    let mut world = World::new();
    world.old = Some(old());
    world.ready("enabled");
    let count = world.bubbles().len();
    world.press("Delete");
    assert_eq!(world.bubbles().len(), count - 1);
    world.dies();
    world.old = Some(old());
    world.ready("enabled");
    assert_eq!(world.bubbles().len(), count - 1);
    assert_eq!(world.skipped, Some(true));
}

#[test]
fn a_bots_new_chat_is_not_taken_for_the_one_from_before() {
    let mut world = World::new();
    world.said.push_back(read("done", &["pong"]));
    world.closed.insert("from-before".into());
    world.old = Some(old());
    world.ready("enabled");
    world.sends_text("t1", "@Bot hi");
    let chats =
        |world: &World| -> Vec<String> { world.handed.iter().map(|(to, _)| to.clone()).collect() };
    assert_eq!(chats(&world), ["from-before", "new"]);
    world.dies();
    world.old = Some(old());
    world.ready("enabled");
    world.sends_text("t2", "@Bot hi");
    assert_eq!(chats(&world)[2..], ["bot-chat-2"]);
}

/// Parlo waits up to a minute for an account before it hands over the rows.
#[test]
fn a_bot_asked_before_the_old_chats_are_filed_goes_on_in_its_own() {
    let mut world = World::new();
    world.said.push_back(read("done", &["pong"]));
    world.old = Some(old());
    world.held = Some(|call| matches!(call, HostCall::LegacyRead(_)));
    world.ready("enabled");
    assert_eq!(world.unanswered.len(), 1);
    // Only a bot waits for it.
    world.sends_text("t1", "@CRM hi");
    assert_eq!(world.fetched.len(), 1);
    let verdict = world.sends_text("t2", "@Bot hi");
    assert_eq!(verdict, json!({"verdict": "stop", "restore": "none"}));
    world.goes_on();
    assert_eq!(world.handed.len(), 1);
    assert_eq!(world.handed[0].0, "from-before");
    world.is_done();
}

#[test]
fn an_adoption_that_took_everything_says_so() {
    let mut world = World::new();
    let mut old = old();
    old.get_mut("external-tools.notes").unwrap().pop();
    world.old = Some(old);
    let ready = serde_json::from_value(json!({"reason": "enabled"})).unwrap();
    world.deliver(|plugin, id| plugin.ready(id, ready));
    world.run();
    assert_eq!(world.skipped, Some(false));
}

/// A tool never gets empty lines in place of what was written.
#[test]
fn a_parlo_without_copy_is_said_and_nothing_is_sent() {
    let mut world = World::new();
    world.no_copy = true;
    world.has("a", json!({"kind": "text", "text": "hi"}));
    world.forwards("i1", &["a"], None);
    world.run();
    let says = "This Parlo cannot give a tool what messages say yet. Update Parlo.";
    assert_eq!(world.toasts, [says]);
    assert!(world.fetched.is_empty() && world.handed.is_empty());
}

#[test]
fn the_log_names_no_one_and_says_nothing_of_what_was_written() {
    let mut world = World::new();
    world.replies.push_back(Err(error(code::UNREACHABLE)));
    world.sends_text("t", "@CRM a secret");
    world.send_fails = Some(error(code::OFFLINE));
    world.arrives("m", "@CRM a secret");
    world.no_media = true;
    world.has("a", json!({"kind": "image"}));
    world.forwards("i1", &["a"], Some("a secret"));
    world.run();
    let logged = world.logged.join("\n");
    assert!(
        logged.contains("unreachable") && logged.contains("media-expired"),
        "{logged}"
    );
    for hidden in ["secret", "Ada", "CRM", "5511"] {
        assert!(!logged.contains(hidden), "{logged}");
    }
}
