//! Whole stories against a small host that keeps records, tickets and
//! confirmations as the contract says, and shows what WhatsApp received and
//! what the user was told.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cross_account_forward_core::{HostCall, Output, Plugin};
use parlo_plugin_types::{
    Account, AccountState, Accounts, Arg, CancelledBy, ChatRef, Error, Found, Label, MessageRef,
    Messages, Op, Page, Part, PartContent, PartState, PartStatus, Record, RecordRef, SendRequest,
    SendTicket, TicketState, Tree, code,
};
use serde_json::{Value, json};

const HERE: &str = "ana";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Yes {
    /// The dialog waits for the plugin.
    Asked,
    Given,
    /// Not answered in time, or 24 hours passed.
    Over,
}

struct World {
    plugin: Plugin,
    calls: VecDeque<(u64, HostCall)>,
    deliveries: u32,
    /// Deliveries without an answer, which a trap brings again.
    open: Vec<(String, &'static str, Value)>,
    /// `ticket.changed` on its way.
    changes: VecDeque<SendTicket>,
    results: BTreeMap<String, Result<(), Error>>,

    accounts: Vec<Account>,
    records: BTreeMap<RecordRef, Value>,
    rows: Option<Value>,
    rows_set: usize,
    messages: BTreeMap<String, Value>,
    /// The messages as the user confirmed them.
    confirmed: BTreeMap<String, (Yes, BTreeMap<String, Value>)>,
    tickets: Vec<(SendTicket, Vec<Part>)>,
    /// Errors of `outbox.send`, by chat.
    refusals: BTreeMap<String, Error>,
    /// Chats where a guard holds what is sent.
    guarded: BTreeSet<String>,
    lost_files: BTreeSet<String>,
    /// Copies stay without an answer from WhatsApp.
    silent: bool,
    /// The upload the user cancels, as soon as it starts.
    cancels: Option<String>,
    store_down: bool,
    /// `chats.accounts` answers an error.
    accounts_down: Option<Error>,
    /// The rows of the dialog cannot be set.
    rows_down: bool,
    /// Notices refused before the next is shown.
    crowded: usize,

    /// Blobs of the instance that runs.
    blobs: BTreeMap<String, String>,
    downloads: Vec<String>,
    /// What WhatsApp got: the chat, and the text or the file.
    arrived: Vec<(String, String)>,
    toasts: Vec<String>,
}

fn account(id: &str, name: &str) -> Account {
    Account {
        account: id.into(),
        id: Some(format!("{id}@s.whatsapp.net")),
        name: name.into(),
        default: id == "1",
        open: true,
        state: AccountState::Connected,
        reason: None,
    }
}

/// A label in English, once it is certain that it is translated.
fn said(label: &Label) -> String {
    let catalog: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../i18n/pt-BR.json")).unwrap();
    let known = |key: &str| {
        // Only places words side by side.
        let joins = ["{head}, {tail}", "{head}; {tail}"].contains(&key);
        assert!(joins || catalog.contains_key(key), "not translated: {key}");
    };
    match label {
        Label::Text(text) => {
            known(text);
            text.clone()
        }
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, args } => {
            known(key);
            args.iter().fold(key.clone(), |text, (name, value)| {
                let value = match value {
                    Arg::Text(value) => value.clone(),
                    Arg::Label(value) => said(value),
                    Arg::Moment { .. } => panic!("no moments here"),
                };
                assert!(text.contains(&format!("{{{name}}}")), "{key} has no {name}");
                text.replace(&format!("{{{name}}}"), &value)
            })
        }
    }
}

impl World {
    /// Two accounts, and three messages in a chat of the first.
    fn new() -> Self {
        let messages = [
            ("m1", json!({"kind": "text", "text": "a secret"})),
            ("m2", json!({"kind": "image", "caption": "look"})),
            ("m3", json!({"kind": "text", "text": "bye"})),
        ];
        Self {
            plugin: Plugin::default(),
            calls: VecDeque::new(),
            deliveries: 0,
            open: Vec::new(),
            changes: VecDeque::new(),
            results: BTreeMap::new(),
            accounts: vec![account("1", "Shop"), account("2", "Work")],
            records: BTreeMap::new(),
            rows: None,
            rows_set: 0,
            messages: messages.map(|(id, content)| (id.into(), content)).into(),
            confirmed: BTreeMap::new(),
            tickets: Vec::new(),
            refusals: BTreeMap::new(),
            guarded: BTreeSet::new(),
            lost_files: BTreeSet::new(),
            silent: false,
            cancels: None,
            store_down: false,
            accounts_down: None,
            rows_down: false,
            crowded: 0,
            blobs: BTreeMap::new(),
            downloads: Vec::new(),
            arrived: Vec::new(),
            toasts: Vec::new(),
        }
    }

    fn deliver(&mut self, kind: &'static str, payload: Value) -> String {
        self.deliveries += 1;
        let id = format!("d{}", self.deliveries);
        self.open.push((id.clone(), kind, payload.clone()));
        self.dispatch(&id, kind, payload);
        id
    }

    fn dispatch(&mut self, id: &str, kind: &str, payload: Value) {
        let id = id.to_owned();
        let out = match kind {
            "ready" => self
                .plugin
                .ready(id, serde_json::from_value(payload).unwrap()),
            "event" => self
                .plugin
                .event(id, serde_json::from_value(payload).unwrap()),
            "forward.confirmed" => self
                .plugin
                .forward_confirmed(id, serde_json::from_value(payload).unwrap()),
            _ => panic!("{kind}"),
        };
        self.take(out);
    }

    fn take(&mut self, out: Vec<Output>) {
        for output in out {
            match output {
                Output::Call { id, call } => self.calls.push_back((id, call)),
                Output::Done { delivery, result } => {
                    self.open.retain(|(id, ..)| *id != delivery);
                    if let Some((yes, _)) = self.confirmed.get_mut(&delivery) {
                        *yes = if result.is_ok() {
                            Yes::Given
                        } else {
                            Yes::Over
                        };
                    }
                    self.results.insert(delivery, result);
                }
            }
        }
    }

    fn ready(&mut self, reason: &str) {
        self.deliver("ready", json!({ "reason": reason }));
    }

    /// The user picks these chats of the second account.
    fn confirm(&mut self, messages: &[&str], chats: &[&str]) -> String {
        let to: Vec<_> = chats
            .iter()
            .map(|chat| {
                json!({"chat": {"account": "2", "chat": chat}, "title": chat.to_uppercase()})
            })
            .collect();
        let id = format!("d{}", self.deliveries + 1);
        self.confirmed
            .insert(id.clone(), (Yes::Asked, self.messages.clone()));
        self.deliver(
            "forward.confirmed",
            json!({"row": "account:2", "from": {"account": "1", "chat": HERE},
                "messages": messages, "to": to}),
        );
        id
    }

    fn forward(&mut self, messages: &[&str], chats: &[&str]) -> String {
        let id = self.confirm(messages, chats);
        self.run();
        id
    }

    /// The host's own work, then the oldest call, then what WhatsApp does.
    /// Without `heard`, the instance never gets the answer.
    fn step(&mut self, heard: bool) -> bool {
        if let Some((id, call)) = self.calls.pop_front() {
            let answer = self.perform(call);
            if heard {
                let out = self.plugin.answer(id, answer);
                self.take(out);
            }
            return true;
        }
        if let Some(ticket) = self.changes.pop_front() {
            let event = json!({"event": "ticket.changed@1", "ticket": ticket});
            self.deliver("event", event);
            return true;
        }
        self.send_a_part()
    }

    fn run(&mut self) {
        let mut steps = 0;
        while self.step(true) {
            steps += 1;
            assert!(steps < 10_000, "it never ends");
        }
    }

    /// The next part that waits goes, when its account is online.
    fn send_a_part(&mut self) -> bool {
        let online = |id: &str| {
            let mut accounts = self.accounts.iter();
            accounts.any(|known| known.account == id && known.state == AccountState::Connected)
        };
        let next = self
            .tickets
            .iter()
            .enumerate()
            .find_map(|(at, (ticket, _))| {
                let held = ticket.state == TicketState::Parked || !online(&ticket.chat.account);
                let waits = |part: &PartStatus| part.state == PartState::Waiting;
                let part = ticket.parts.iter().position(waits)?;
                (!held).then_some((at, part))
            });
        let Some((at, part)) = next else {
            return false;
        };
        let (ticket, parts) = &mut self.tickets[at];
        let what = match &parts[part].what {
            PartContent::Text { text } => text.clone(),
            PartContent::Image { blob, .. } => blob.clone(),
            other => format!("{other:?}"),
        };
        let status = &mut ticket.parts[part];
        if self.cancels.as_ref() == Some(&what) {
            status.state = PartState::Cancelled;
            status.by = Some(CancelledBy::User);
        } else {
            self.arrived.push((ticket.chat.chat.clone(), what));
            status.state = if self.silent {
                PartState::Sending
            } else {
                PartState::Sent
            };
        }
        let states = || ticket.parts.iter().map(|part| part.state);
        ticket.state = if states().any(|state| state == PartState::Waiting) {
            TicketState::Queued
        } else if states().any(|state| state == PartState::Sending) {
            TicketState::Sending
        } else {
            TicketState::Ended
        };
        self.changes.push_back(ticket.clone());
        true
    }

    fn dies(&mut self) {
        self.plugin = Plugin::default();
        self.calls.clear();
        self.blobs.clear();
    }

    /// The instance fails: a new one takes over, and what was not answered
    /// comes again.
    fn traps(&mut self) {
        self.dies();
        self.ready("restarted");
        for (id, kind, payload) in self.open.clone() {
            if kind != "ready" {
                self.dispatch(&id, kind, payload);
            }
        }
    }

    fn closes(&mut self) {
        self.dies();
        self.open.clear();
        self.changes.clear();
        for (yes, _) in self.confirmed.values_mut() {
            if *yes == Yes::Asked {
                *yes = Yes::Over;
            }
        }
    }

    /// Parlo starts: the archives open one after the other, then the accounts
    /// connect.
    fn starts(&mut self) {
        for account in &mut self.accounts {
            account.open = false;
            account.state = AccountState::Starting;
        }
        for at in 0..self.accounts.len() {
            self.accounts[at].open = true;
            self.accounts[at].state = AccountState::Connecting;
            let id = self.accounts[at].account.clone();
            self.deliver("event", json!({"event": "app.started@1", "account": id}));
            self.run();
        }
    }

    fn connects(&mut self) {
        for at in 0..self.accounts.len() {
            self.changes_to(at, AccountState::Connected);
        }
    }

    fn changes_to(&mut self, at: usize, state: AccountState) {
        self.accounts[at].state = state;
        let id = self.accounts[at].account.clone();
        self.account_event(&id, "state", state);
    }

    fn removes(&mut self, id: &str) {
        self.accounts.retain(|account| account.account != id);
        self.tickets.retain(|(ticket, _)| ticket.chat.account != id);
        self.account_event(id, "removed", AccountState::LoggedOut);
    }

    fn account_event(&mut self, id: &str, change: &str, state: AccountState) {
        self.deliver(
            "event",
            json!({"event": "account.changed@1", "account": id, "change": change,
                "state": state}),
        );
        self.run();
    }

    fn perform(&mut self, call: HostCall) -> Result<Value, Error> {
        Ok(match call {
            HostCall::Accounts => {
                if let Some(error) = &self.accounts_down {
                    return Err(error.clone());
                }
                json!(Accounts {
                    accounts: self.accounts.clone()
                })
            }
            HostCall::EnsureLocal(request) => {
                assert!(request.manual, "whatever its size");
                let id = request.message.id;
                self.downloads.push(id.clone());
                if self.lost_files.contains(&id) {
                    return Err(Error::new(code::MEDIA_EXPIRED, "expired"));
                }
                self.blobs.insert(format!("file {id}"), id.clone());
                json!({ "blob": format!("file {id}") })
            }
            HostCall::Log(line) => {
                assert!(!line.contains("secret"));
                Value::Null
            }
            HostCall::Sleep(_) => Value::Null,
            HostCall::MessagesRead(request) => {
                assert!(request.messages.len() <= 100);
                let read = |at: MessageRef| match self.messages.get(&at.id) {
                    Some(content) => serde_json::from_value(json!({"message": {
                        "ref": at, "content": content, "from-me": false,
                        "view-once": content["view-once"] == true
                    }}))
                    .unwrap(),
                    None => Found::Error(Error::new(code::GONE, "deleted")),
                };
                json!(Messages {
                    messages: request.messages.into_iter().map(read).collect()
                })
            }
            HostCall::OutboxSend(request) => json!(self.send(*request)?),
            HostCall::OutboxStatus(request) => {
                let found = self.tickets.iter().find(|(ticket, _)| {
                    ticket.chat.account == request.account
                        && (Some(&ticket.ticket) == request.ticket.as_ref()
                            || Some(&ticket.client_token) == request.client_token.as_ref())
                });
                let gone = || Error::new(code::GONE, "no such ticket");
                json!(found.ok_or_else(gone)?.0)
            }
            HostCall::StoreBatch(ops) => {
                if self.store_down {
                    return Err(Error::new(code::UNAVAILABLE, "locked"));
                }
                for op in ops {
                    match op {
                        Op::Put(record) => {
                            assert!(!record.value.to_string().contains("secret"));
                            self.records.insert(record.at, record.value);
                        }
                        Op::Delete(at) => {
                            self.records.remove(&at);
                        }
                    }
                }
                Value::Null
            }
            HostCall::StoreList(query) => {
                let all: Vec<_> = self
                    .records
                    .iter()
                    .filter(|(at, _)| at.key.starts_with(&query.prefix))
                    .collect();
                // Pages of one, so that more than one is read.
                let from: usize = query.after.map_or(0, |after| after.parse().unwrap());
                json!(Page {
                    records: all
                        .iter()
                        .skip(from)
                        .take(1)
                        .map(|(at, value)| Record::new((*at).clone(), (*value).clone()))
                        .collect(),
                    after: (from + 1 < all.len()).then(|| (from + 1).to_string()),
                })
            }
            HostCall::UiSet(set) => {
                assert_eq!(set.anchor, "forward.destination@1");
                if self.rows_down {
                    return Err(Error::new(code::UNAVAILABLE, "not now"));
                }
                let Some(Tree::Destinations(rows)) = set.tree else {
                    panic!("no rows")
                };
                self.rows = Some(json!(rows)["rows"].clone());
                self.rows_set += 1;
                Value::Null
            }
            HostCall::UiToast(toast) => {
                if self.crowded > 0 {
                    self.crowded -= 1;
                    return Err(Error::new(code::RATE_LIMITED, "too many").retryable());
                }
                self.toasts.push(said(&toast.text));
                Value::Null
            }
        })
    }

    fn send(&mut self, request: SendRequest) -> Result<SendTicket, Error> {
        // Before anything else.
        let known = self.tickets.iter().find(|(ticket, _)| {
            ticket.client_token == request.client_token
                && ticket.chat.account == request.chat.account
        });
        if let Some((ticket, _)) = known {
            return Ok(ticket.clone());
        }
        let cause = request.cause.expect("the user's click");
        let (yes, confirmed) = &self.confirmed[&cause];
        match yes {
            Yes::Asked => return Err(Error::new(code::NEEDS_GESTURE, "not accepted yet")),
            Yes::Over => return Err(Error::new(code::CANCELLED, "it is over")),
            Yes::Given => {}
        }
        let mut accounts = self.accounts.iter();
        let account = accounts.find(|account| account.account == request.chat.account);
        if account.is_none_or(|account| account.state != AccountState::Connected) {
            return Err(Error::new(code::OFFLINE, "no connection").retryable());
        }
        if let Some(error) = self.refusals.get(&request.chat.chat) {
            return Err(error.clone());
        }
        for part in &request.parts {
            let of = part.of.as_ref().expect("the message it copies");
            if self.messages.get(&of.id) != confirmed.get(&of.id) {
                return Err(Error::new(code::CHANGED, "edited"));
            }
            if let PartContent::Image { blob, .. } = &part.what {
                assert!(self.blobs.contains_key(blob), "a file of this instance");
            }
        }
        let state = if self.guarded.contains(&request.chat.chat) {
            TicketState::Parked
        } else {
            TicketState::Queued
        };
        let waiting = PartStatus {
            state: PartState::Waiting,
            message: None,
            error: None,
            by: None,
        };
        let ticket = SendTicket {
            ticket: format!("t{}", self.tickets.len()),
            client_token: request.client_token,
            chat: request.chat,
            state,
            created_at: 0,
            updated_at: 0,
            parts: vec![waiting; request.parts.len()],
            attempts: 0,
            retry_at: None,
            pace: None,
        };
        self.tickets.push((ticket.clone(), request.parts));
        Ok(ticket)
    }

    fn got(&self, chat: &str) -> Vec<&str> {
        let to = self.arrived.iter().filter(|(to, _)| to == chat);
        to.map(|(_, what)| what.as_str()).collect()
    }
}

const ALL: [&str; 3] = ["m1", "m2", "m3"];
const COPIES: [&str; 3] = ["a secret", "file m2", "bye"];
const STARTED: &str = "Sending from Work…";

#[test]
fn each_linked_account_is_offered_and_kept_up_to_date() {
    let mut world = World::new();
    let mut never = account("3", "New");
    (never.id, never.state) = (None, AccountState::NeedsLinking);
    world.accounts.push(never);
    world.ready("enabled");
    world.run();
    let rows = world.rows.clone().unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(
        rows[1],
        json!({
            "id": "account:2", "account": "2",
            "note": {"key": "Sent from {account} as a new message, without the Forwarded label",
                "args": {}},
            "accepts": {"view-once": false,
                "kinds": ["text", "image", "video", "audio", "document", "location"]},
            "else": {"key": "Can't be sent to another account: {kinds}", "args": {}}
        })
    );
    // The host fills in the rest, in the reader's language.
    for text in ["note", "else"] {
        let label = Label::Text(rows[1][text]["key"].as_str().unwrap().into());
        said(&label);
    }
    // Losing the connection for a moment changes nothing.
    world.changes_to(1, AccountState::Disconnected);
    assert_eq!(world.rows_set, 1);
    world.changes_to(2, AccountState::LoggedOut);
    assert_eq!(world.rows_set, 1);
    world.removes("2");
    assert_eq!(world.rows.unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn every_chat_gets_every_copy_in_order_as_one_ticket() {
    let mut world = World::new();
    let id = world.forward(&ALL, &["ada", "team"]);
    assert_eq!(world.results[&id], Ok(()));
    assert_eq!(world.got("ada"), COPIES);
    assert_eq!(world.got("team"), COPIES);
    assert_eq!(world.tickets.len(), 2);
    // One download, and one blob for both, so one upload.
    assert_eq!(world.downloads, ["m2"]);
    let (ticket, parts) = &world.tickets[1];
    assert_eq!(ticket.client_token, format!("{id}/1"));
    let of = json!({"account": "1", "chat": HERE, "id": "m2"});
    assert_eq!(
        json!(parts[1]),
        json!({"kind": "image", "blob": "file m2", "caption": "look", "of": of})
    );
    assert_eq!(world.toasts, [STARTED, "Sent to 2 chats from Work"]);
    assert!(world.records.is_empty());

    world.toasts.clear();
    world.forward(&["m1"], &["ada"]);
    assert_eq!(world.toasts, [STARTED, "Sent to ADA from Work"]);
}

/// The end of the instance or of Parlo at every step, before and after the
/// call in flight was heard. Nothing goes twice, nothing accepted is lost, and
/// the user is told.
#[test]
fn a_forward_survives_the_end_of_everything_at_every_step() {
    let steps = {
        let mut world = World::new();
        world.confirm(&ALL, &["ada", "team"]);
        std::iter::from_fn(|| world.step(true).then_some(())).count()
    };
    assert!(steps > 20, "{steps}");
    for closed in [false, true] {
        for heard in [true, false] {
            for stop in 0..steps {
                let case = format!("closed {closed}, heard {heard}, step {stop}");
                let mut world = World::new();
                let id = world.confirm(&ALL, &["ada", "team"]);
                for step in 0..=stop {
                    world.step(heard || step < stop);
                }
                if closed {
                    world.closes();
                    world.starts();
                    world.connects();
                } else {
                    world.traps();
                }
                world.run();
                assert!(world.records.is_empty(), "{case}: {:?}", world.records);
                let end = world.toasts.last().map(String::as_str);
                if world.confirmed[&id].0 != Yes::Given {
                    // The dialog said so, and nothing goes behind its back.
                    assert!(world.arrived.is_empty(), "{case}");
                    assert!(end.is_none_or(|end| end.starts_with("Not sent to TEAM")));
                    continue;
                }
                assert_eq!(world.got("ada"), COPIES, "{case}");
                assert_eq!(world.got("team"), COPIES, "{case}");
                assert_eq!(end, Some("Sent to 2 chats from Work"), "{case}");
                let ends = world.toasts.iter().filter(|toast| *toast != STARTED);
                assert!(ends.count() <= 2, "{case}: {:?}", world.toasts);
            }
        }
    }
}

/// Two ends in a row, wherever they fall.
#[test]
fn a_forward_survives_two_ends() {
    for first in 0..30 {
        for second in 0..30 {
            let mut world = World::new();
            let id = world.confirm(&ALL, &["ada", "team"]);
            for _ in 0..first {
                world.step(true);
            }
            world.step(false);
            world.traps();
            for _ in 0..second {
                world.step(true);
            }
            world.step(false);
            world.closes();
            world.starts();
            world.connects();
            assert!(world.records.is_empty(), "{first}, {second}");
            let given = world.confirmed[&id].0 == Yes::Given;
            let expected = if given { &COPIES[..] } else { &[] };
            assert_eq!(world.got("ada"), expected, "{first}, {second}");
            assert_eq!(world.got("team"), expected, "{first}, {second}");
        }
    }
}

#[test]
fn what_has_no_copy_is_refused_by_name_and_nothing_goes() {
    let mut world = World::new();
    world.messages.insert("p".into(), json!({"kind": "poll"}));
    let once = json!({"kind": "image", "view-once": true});
    world.messages.insert("o".into(), once);
    world.forward(&["m1", "p", "o", "gone"], &["ada", "team"]);
    assert_eq!(
        world.toasts,
        [
            STARTED,
            "Nothing was forwarded: polls, view-once messages, messages no longer on this device \
             can't be sent to another account"
        ]
    );
    assert!(world.tickets.is_empty() && world.downloads.is_empty());
    assert!(world.records.is_empty());

    world.toasts.clear();
    world.forward(&[], &["ada"]);
    assert_eq!(
        world.toasts[1],
        "Nothing was forwarded: these messages have nothing to send"
    );
}

#[test]
fn a_file_that_cannot_be_had_sends_nothing() {
    let mut world = World::new();
    world.messages.insert("m4".into(), json!({"kind": "image"}));
    world.lost_files.insert("m4".into());
    world.forward(&["m1", "m2", "m4"], &["ada"]);
    assert_eq!(world.downloads, ["m2", "m4"]);
    assert!(world.tickets.is_empty() && world.records.is_empty());
    assert_eq!(
        world.toasts[1],
        "Nothing was forwarded: the file could not be downloaded (it is no longer on this device \
         or on the phone)"
    );
}

#[test]
fn a_long_selection_is_read_in_parts_and_keeps_its_order() {
    let mut world = World::new();
    let ids: Vec<String> = (0..230).map(|at| format!("n{at:03}")).collect();
    for (at, id) in ids.iter().enumerate() {
        let content = if at % 9 == 0 {
            json!({"kind": "image"})
        } else {
            json!({"kind": "text", "text": id})
        };
        world.messages.insert(id.clone(), content);
    }
    let messages: Vec<&str> = ids.iter().map(String::as_str).collect();
    world.forward(&messages, &["ada"]);
    let expected: Vec<String> = ids
        .iter()
        .enumerate()
        .map(|(at, id)| {
            if at % 9 == 0 {
                format!("file {id}")
            } else {
                id.clone()
            }
        })
        .collect();
    assert_eq!(world.got("ada"), expected);
}

#[test]
fn a_chat_that_takes_nothing_is_named_and_the_others_go() {
    let mut world = World::new();
    let blocked = Error {
        detail: Some(json!({"reason": {"verbatim": "Desbloqueie este contato"}})),
        ..Error::new(code::BLOCKED, "blocked")
    };
    world.refusals.insert("ada".into(), blocked);
    let read_only = Error::new(code::READ_ONLY, "locked");
    world.refusals.insert("news".into(), read_only);
    world.forward(&["m1"], &["ada", "team", "news"]);
    assert_eq!(world.got("team"), ["a secret"]);
    assert_eq!(
        world.toasts[1..],
        [
            "Sent to TEAM from Work",
            "Not sent to ADA: Desbloqueie este contato",
            "Not sent to NEWS: This conversation is read-only in Parlo",
        ]
    );
}

#[test]
fn copies_held_by_a_check_wait_for_the_user_in_their_chat() {
    let mut world = World::new();
    world.guarded.insert("ada".into());
    world.forward(&["m1"], &["ada", "team"]);
    assert_eq!(
        world.toasts[1..],
        [
            "Sent to TEAM from Work",
            "The forward to ADA waits for your answer in that chat"
        ]
    );
    assert!(world.records.is_empty());
}

#[test]
fn a_cancelled_upload_is_no_failure_and_does_not_come_back() {
    let mut world = World::new();
    world.cancels = Some("file m2".into());
    world.forward(&ALL, &["ada"]);
    assert_eq!(world.got("ada"), ["a secret", "bye"]);
    assert_eq!(world.toasts[1..], ["Sent to ADA from Work"]);
    world.toasts.clear();
    world.forward(&["m2"], &["ada"]);
    assert_eq!(world.toasts, [STARTED], "the user knows");

    // Parlo closes once the first chat's copies are over, before the second
    // chat has a ticket: it does not get that file either.
    let mut world = World::new();
    world.cancels = Some("file m2".into());
    world.confirm(&ALL, &["ada", "team"]);
    while world.tickets.is_empty() {
        assert!(world.step(true));
    }
    world.closes();
    while world.send_a_part() {}
    world.cancels = None;
    world.starts();
    world.connects();
    assert_eq!(world.got("team"), ["a secret", "bye"]);
    assert_eq!(world.toasts.last().unwrap(), "Sent to 2 chats from Work");
}

#[test]
fn a_copy_without_an_answer_after_a_while_counts_as_sent() {
    let mut world = World::new();
    world.silent = true;
    world.forward(&["m1", "m3"], &["ada"]);
    assert_eq!(world.toasts, [STARTED, "Sent to ADA from Work"]);
    assert!(world.records.is_empty());
}

#[test]
fn copies_that_may_have_left_are_told_and_not_sent_again() {
    let mut world = World::new();
    world.silent = true;
    world.confirm(&["m1", "m3"], &["ada"]);
    while world.arrived.len() < 2 {
        assert!(world.step(true));
    }
    world.closes();
    // The archive does not know either.
    let ticket = &mut world.tickets[0].0;
    ticket.state = TicketState::Ended;
    ticket.parts[0].state = PartState::Sent;
    ticket.parts[1].state = PartState::Unknown;
    world.starts();
    world.connects();
    assert_eq!(world.got("ada").len(), 2);
    assert_eq!(
        world.toasts.last().unwrap(),
        "Not sent to ADA: Messages that may not have been sent: 1 of 2"
    );
}

#[test]
fn an_account_that_is_offline_is_told_at_once_and_waited_for_after_a_restart() {
    let mut world = World::new();
    world.accounts[1].state = AccountState::Disconnected;
    world.forward(&["m1"], &["ada"]);
    assert_eq!(
        world.toasts[1],
        "Not sent to ADA: Not connected to WhatsApp"
    );

    let mut world = World::new();
    let id = world.confirm(&["m1"], &["ada"]);
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.closes();
    world.starts();
    assert!(world.toasts.is_empty() && world.arrived.is_empty());
    assert_eq!(world.records.len(), 1);
    world.connects();
    assert_eq!(world.got("ada"), ["a secret"]);
}

#[test]
fn an_edited_message_is_not_what_the_user_confirmed() {
    let mut world = World::new();
    let id = world.confirm(&["m1"], &["ada"]);
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.closes();
    let edited = json!({"kind": "text", "text": "something else"});
    world.messages.insert("m1".into(), edited);
    world.starts();
    world.connects();
    assert!(world.arrived.is_empty());
    assert_eq!(
        world.toasts[1],
        "Not sent to ADA: a message was changed after you confirmed"
    );
}

#[test]
fn a_confirmation_that_is_over_is_not_lost_in_silence() {
    let mut world = World::new();
    let id = world.confirm(&["m1"], &["ada"]);
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.closes();
    world.confirmed.get_mut(&id).unwrap().0 = Yes::Over;
    world.starts();
    world.connects();
    assert!(world.arrived.is_empty() && world.records.is_empty());
    assert_eq!(
        world.toasts[1],
        "Not sent to ADA: too much time passed since you confirmed"
    );

    // When the answer of a send was lost too, nobody can say.
    let mut world = World::new();
    let id = world.confirm(&["m1"], &["ada"]);
    while world.tickets.is_empty() {
        assert!(world.step(true));
    }
    world.closes();
    world.tickets.clear();
    world.confirmed.get_mut(&id).unwrap().0 = Yes::Over;
    world.starts();
    world.connects();
    let end = world.toasts.last().unwrap();
    assert!(end.contains("may not have been sent"), "{end}");
}

#[test]
fn removing_an_account_ends_its_forwards() {
    for gone in ["1", "2"] {
        // While its messages are read, before anything went.
        let mut world = World::new();
        world.confirm(&["m1"], &["ada", "team"]);
        while world.toasts.is_empty() {
            assert!(world.step(true));
        }
        world.removes(gone);
        let end = "That account is no longer linked here";
        assert_eq!(world.toasts[1..], [end], "{gone}");
        assert!(world.arrived.is_empty() && world.records.is_empty());

        // While Parlo was closed.
        let mut world = World::new();
        let id = world.confirm(&["m1"], &["ada", "team"]);
        while !world.results.contains_key(&id) {
            assert!(world.step(true));
        }
        world.closes();
        world.accounts.retain(|account| account.account != gone);
        world.starts();
        assert_eq!(world.toasts, [end], "{gone}");
        assert!(world.records.is_empty());
    }
}

#[test]
fn copies_already_handed_over_go_without_the_account_they_came_from() {
    let mut world = World::new();
    world.confirm(&["m1", "m3"], &["ada"]);
    while world.arrived.is_empty() {
        assert!(world.step(true));
    }
    world.removes("1");
    world.run();
    assert_eq!(world.got("ada"), ["a secret", "bye"]);
    assert_eq!(world.toasts.last().unwrap(), "Sent to ADA from Work");

    // Also when the answer of the send was lost, and it went while Parlo was
    // closed.
    let mut world = World::new();
    world.confirm(&["m1"], &["ada", "team"]);
    while world.tickets.is_empty() {
        let last = matches!(world.calls.front(), Some((_, HostCall::OutboxSend(_))));
        assert!(world.step(!last));
    }
    world.closes();
    world.accounts.retain(|account| account.account != "1");
    world.starts();
    world.connects();
    assert_eq!(
        world.toasts[1..],
        [
            "Sent to ADA from Work",
            "Not sent to TEAM: That account is no longer linked here"
        ]
    );

    // The one that sends is gone: nobody can say what went.
    let mut world = World::new();
    world.confirm(&["m1", "m3"], &["ada"]);
    while world.arrived.is_empty() {
        assert!(world.step(true));
    }
    world.changes.clear();
    world.removes("2");
    assert_eq!(
        world.toasts[1..],
        ["Not sent to ADA: Messages that may not have been sent: 2 of 2"]
    );
    assert!(world.records.is_empty());
}

#[test]
fn two_forwards_at_once_do_not_mix() {
    let mut world = World::new();
    world.confirm(&["m1"], &["ada"]);
    world.confirm(&["m3"], &["team", "ada"]);
    world.run();
    assert_eq!(world.got("ada"), ["a secret", "bye"]);
    assert_eq!(world.got("team"), ["bye"]);
    let mut ends = world.toasts.split_off(2);
    ends.sort();
    assert_eq!(ends, ["Sent to 2 chats from Work", "Sent to ADA from Work"]);

    // Both go on after Parlo was closed.
    let mut world = World::new();
    world.confirm(&["m1"], &["ada"]);
    let second = world.confirm(&["m3"], &["team"]);
    while !world.results.contains_key(&second) {
        assert!(world.step(true));
    }
    world.closes();
    world.starts();
    world.connects();
    assert_eq!(world.got("ada"), ["a secret"]);
    assert_eq!(world.got("team"), ["bye"]);
}

#[test]
fn turned_off_and_on_again_nothing_goes_by_itself() {
    let mut world = World::new();
    let id = world.confirm(&["m1"], &["ada"]);
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.dies();
    world.ready("enabled");
    world.run();
    assert!(world.arrived.is_empty() && world.records.is_empty());
    assert_eq!(
        world.toasts,
        [
            "Nothing was forwarded: Cross-account forward was turned off before the messages were \
             sent"
        ]
    );
}

/// Parlo gives a start up after two tries, and hands over the rest all the
/// same.
#[test]
fn turned_off_and_on_again_nothing_goes_even_when_the_start_fails() {
    let mut world = World::new();
    let id = world.confirm(&["m1"], &["ada"]);
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.dies();
    world.rows_down = true;
    world.ready("enabled");
    world.run();
    world.changes_to(0, AccountState::Connected);
    assert!(world.arrived.is_empty() && world.tickets.is_empty());
    assert!(world.records.is_empty());
}

#[test]
fn a_forward_that_cannot_be_kept_is_not_accepted() {
    let mut world = World::new();
    world.ready("restarted");
    world.run();
    world.store_down = true;
    let id = world.forward(&["m1"], &["ada"]);
    let error = world.results[&id].clone().unwrap_err();
    assert!(error.detail.unwrap().get("reason").is_some());
    assert!(world.arrived.is_empty() && world.toasts.is_empty());
}

#[test]
fn a_call_that_fails_ends_a_forward_only_while_the_user_is_there() {
    let mut world = World::new();
    world.accounts_down = Some(Error::new(code::UNAVAILABLE, "not now"));
    world.forward(&["m1"], &["ada"]);
    assert_eq!(world.toasts, ["Nothing was forwarded: not now"]);
    assert!(world.records.is_empty());

    let mut world = World::new();
    let id = world.confirm(&["m1"], &["ada"]);
    while !world.results.contains_key(&id) {
        assert!(world.step(true));
    }
    world.accounts_down = Some(Error::new(code::UNAVAILABLE, "not now"));
    world.traps();
    world.run();
    assert!(world.toasts.is_empty() && world.records.len() == 1);
    world.accounts_down = None;
    world.connects();
    assert_eq!(world.got("ada"), ["a secret"]);
}

#[test]
fn the_end_is_told_even_when_there_are_too_many_notices() {
    let mut world = World::new();
    world.confirm(&["m1"], &["ada"]);
    while world.toasts.is_empty() {
        assert!(world.step(true));
    }
    world.crowded = 3;
    world.run();
    assert_eq!(world.toasts, [STARTED, "Sent to ADA from Work"]);
    assert!(world.records.is_empty());
}

#[test]
fn what_is_no_forward_to_another_account_is_refused() {
    let mut world = World::new();
    let chat = ChatRef {
        account: "1".into(),
        chat: "ada".into(),
    };
    for (row, account) in [("account:1", "1"), ("account:2", "1"), ("tool", "2")] {
        let to = ChatRef {
            account: account.into(),
            ..chat.clone()
        };
        let id = world.deliver(
            "forward.confirmed",
            json!({"row": row, "from": chat, "messages": ["m1"],
                "to": [{"chat": to, "title": "Ada"}]}),
        );
        world.run();
        assert!(world.results[&id].is_err(), "{row}");
    }
    assert!(world.records.is_empty() && world.tickets.is_empty());
}
