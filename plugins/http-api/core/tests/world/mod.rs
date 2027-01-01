//! A small host that keeps records, files and sends as the contract says, a
//! client at the other end of the listener, and WhatsApp.

// Each test file uses a part of it.
#![allow(dead_code)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use http_api_core::{Env, HostCall, Output, Plugin, Reply};
use parlo_plugin_types::{
    Account, AccountState, Accounts, Created, Error, Existing, HttpResponse, IfParked, LookedUp,
    NoOwner, Op, Owner, Page, PartContent, PartState, Query, Record, SendRequest, SendStatus,
    SendTicket, TicketState, Withdrawn, code,
};
use serde_json::{Value, json};

pub const NOW: i64 = 1_795_000_000_000;
pub const DAY: i64 = 24 * 60 * 60 * 1000;
pub const NUMBER: &str = "+5511999990000";
pub const CHAT: &str = "5511999990000@s.whatsapp.net";

thread_local! {
    static CLOCK: Cell<i64> = const { Cell::new(NOW) };
    static DRAWN: Cell<u8> = const { Cell::new(0) };
}

/// Of an account, or of the app.
type Place = (Option<String>, String);

pub struct Ticket {
    pub said: SendTicket,
    what: PartContent,
    file: Vec<u8>,
    ended_at: Option<i64>,
}

/// What a client got: an answer, or 503 from the host when the plugin fell.
pub type Got = Option<HttpResponse>;

pub struct World {
    plugin: Plugin,
    calls: VecDeque<(String, u64, HostCall)>,
    deliveries: u32,
    open: Vec<(String, Value)>,
    pub results: BTreeMap<String, Result<Value, Error>>,
    /// What the clients still have to send.
    bodies: BTreeMap<String, VecDeque<Vec<u8>>>,
    /// Requests whose client left: their calls are answered `cancelled`.
    left: BTreeSet<String>,
    pub piece: usize,

    pub accounts: Vec<Account>,
    pub limit: Option<u64>,
    pub records: BTreeMap<Place, (Value, BTreeMap<String, Vec<u8>>)>,
    /// Blobs of the instance that runs.
    blobs: BTreeMap<String, Vec<u8>>,
    /// Files whose bytes still come.
    files: BTreeMap<u64, (u64, String, Vec<u8>)>,
    pub tickets: Vec<Ticket>,
    changes: VecDeque<SendTicket>,

    /// The next calls of a function fail so.
    pub fails: BTreeMap<&'static str, VecDeque<Error>>,
    /// The next batch is written, and its answer says `cancelled`.
    pub unheard: bool,
    /// WhatsApp refused for the rate: the user has to start the line again.
    pub stopped: bool,
    /// Rows of the older feature, by pages.
    pub legacy: Vec<Value>,
    pub adopted: Option<bool>,
    /// The chat, and the text or the bytes of the file.
    pub arrived: Vec<(String, String)>,
    pub reading_at_once: usize,
    pub log: Vec<String>,
}

pub fn account(id: &str) -> Account {
    Account {
        account: id.into(),
        id: Some(format!("{id}@s.whatsapp.net")),
        name: id.into(),
        default: id == "1",
        open: true,
        state: AccountState::Connected,
        reason: None,
    }
}

pub fn error(code: &str) -> Error {
    Error::new(code, format!("a fault: {code}"))
}

fn draw() -> [u8; 16] {
    let drawn = DRAWN.get() + 1;
    DRAWN.set(drawn);
    let mut bytes = [0; 16];
    bytes[15] = drawn;
    bytes
}

fn plugin() -> Plugin {
    Plugin::new(Env {
        now: || CLOCK.get(),
        random: draw,
    })
}

pub fn passes(ms: i64) {
    CLOCK.set(CLOCK.get() + ms);
}

pub fn now() -> i64 {
    CLOCK.get()
}

impl World {
    pub fn new() -> Self {
        CLOCK.set(NOW);
        DRAWN.set(0);
        Self {
            plugin: plugin(),
            calls: VecDeque::new(),
            deliveries: 0,
            open: Vec::new(),
            results: BTreeMap::new(),
            bodies: BTreeMap::new(),
            left: BTreeSet::new(),
            piece: 64 * 1024,
            accounts: vec![account("1")],
            limit: Some(500),
            records: BTreeMap::new(),
            blobs: BTreeMap::new(),
            files: BTreeMap::new(),
            tickets: Vec::new(),
            changes: VecDeque::new(),
            fails: BTreeMap::new(),
            unheard: false,
            stopped: false,
            legacy: Vec::new(),
            adopted: None,
            arrived: Vec::new(),
            reading_at_once: 0,
            log: Vec::new(),
        }
    }

    // What the plugin is told.

    fn next_id(&mut self) -> String {
        self.deliveries += 1;
        format!("d{}", self.deliveries)
    }

    pub fn ready(&mut self, reason: &str) {
        let id = self.next_id();
        let ready = serde_json::from_value(json!({ "reason": reason })).unwrap();
        let out = self.plugin.ready(id, ready);
        self.take(out);
    }

    pub fn event(&mut self, event: Value) {
        let id = self.next_id();
        self.open.push((id.clone(), event.clone()));
        let out = self
            .plugin
            .event(id, serde_json::from_value(event).unwrap());
        self.take(out);
    }

    /// A client asks. Its answer is in `results` once it comes.
    pub fn asks(&mut self, method: &str, uri: &str, kind: Option<&str>, body: &[u8]) -> String {
        let id = self.next_id();
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let headers: Vec<_> = kind
            .map(|kind| ("content-type", kind))
            .into_iter()
            .collect();
        let pieces = body.chunks(self.piece).map(<[u8]>::to_vec).collect();
        self.bodies.insert(id.clone(), pieces);
        let request = json!({"listener": "api", "method": method, "path": path, "query": query,
            "headers": headers});
        let request = serde_json::from_value(request).unwrap();
        let out = self.plugin.http(id.clone(), request);
        self.take(out);
        id
    }

    pub fn got(&self, id: &str) -> Got {
        let answer = self.results.get(id)?.clone().unwrap();
        Some(serde_json::from_value(answer).unwrap())
    }

    /// Asks and waits. The status, and the body as JSON.
    pub fn request(
        &mut self,
        method: &str,
        uri: &str,
        kind: Option<&str>,
        body: &[u8],
    ) -> (u16, Value) {
        let id = self.asks(method, uri, kind, body);
        self.run();
        read(&self.got(&id).expect("an answer"))
    }

    pub fn post(&mut self, body: Value) -> (u16, Value) {
        let body = body.to_string();
        self.request(
            "POST",
            "/v1/messages",
            Some("application/json"),
            body.as_bytes(),
        )
    }

    pub fn status(&mut self, job: &str) -> (u16, Value) {
        self.request("GET", &format!("/v1/messages/{job}"), None, b"")
    }

    pub fn cancel(&mut self, job: &str) -> (u16, Value) {
        self.request("DELETE", &format!("/v1/messages/{job}"), None, b"")
    }

    /// The client hangs up.
    pub fn leaves(&mut self, id: &str) {
        self.left.insert(id.to_owned());
        self.bodies.remove(id);
    }

    fn take(&mut self, out: Vec<Output>) {
        for output in out {
            match output {
                Output::Call { delivery, id, call } => self.calls.push_back((delivery, id, *call)),
                Output::Done { delivery, result } => {
                    self.open.retain(|(id, _)| *id != delivery);
                    self.results.insert(delivery, result);
                }
                Output::Over { delivery } => {
                    assert!(self.results.contains_key(&delivery));
                    let more = self
                        .calls
                        .iter()
                        .any(|(of, _, call)| *of == delivery && !matches!(call, HostCall::Log(_)));
                    assert!(!more, "a call after the last");
                }
            }
        }
    }

    // How it goes on.

    /// The oldest call. Without `heard`, the instance never gets the answer.
    pub fn step(&mut self, heard: bool) -> bool {
        let Some((delivery, id, call)) = self.next_call() else {
            let Some(ticket) = self.changes.pop_front() else {
                return false;
            };
            self.event(json!({"event": "ticket.changed@1", "ticket": ticket}));
            return true;
        };
        let answer = if self.left.contains(&delivery) {
            Err(error(code::CANCELLED))
        } else {
            self.perform(id, call)
        };
        if let Some(answer) = answer.transpose()
            && heard
        {
            let out = self.plugin.answer(id, answer);
            self.take(out);
        }
        true
    }

    fn next_call(&mut self) -> Option<(String, u64, HostCall)> {
        self.reading_at_once = self.reading_at_once.max(self.bodies_being_read());
        self.calls.pop_front()
    }

    fn bodies_being_read(&self) -> usize {
        let reads = |call: &HostCall| matches!(call, HostCall::ReadBody { .. });
        self.calls.iter().filter(|(_, _, call)| reads(call)).count()
    }

    /// Which call comes next.
    pub fn is_next(&self, is: impl Fn(&HostCall) -> bool) -> bool {
        self.calls.front().is_some_and(|(_, _, call)| is(call))
    }

    pub fn run(&mut self) {
        let mut steps = 0;
        while self.step(true) {
            steps += 1;
            assert!(steps < 200_000, "it never ends");
        }
    }

    pub fn dies(&mut self) {
        self.plugin = plugin();
        self.calls.clear();
        self.blobs.clear();
        self.files.clear();
        self.bodies.clear();
        self.left.clear();
    }

    /// The instance fails. Requests are not delivered twice: their clients get
    /// 503. Events that were not answered come again.
    pub fn traps(&mut self) {
        self.dies();
        self.ready("restarted");
        for (id, event) in self.open.clone() {
            let out = self
                .plugin
                .event(id, serde_json::from_value(event).unwrap());
            self.take(out);
        }
    }

    /// What the plugin was to hear is lost.
    pub fn loses_events(&mut self) {
        self.changes.clear();
    }

    /// Parlo is killed and starts again. The host settles what was on its way
    /// by the archive: here, WhatsApp has it or nobody knows.
    pub fn is_killed(&mut self) {
        self.dies();
        self.open.clear();
        self.changes.clear();
        for at in 0..self.tickets.len() {
            let ticket = &mut self.tickets[at];
            if ticket.said.parts[0].state == PartState::Sending {
                ticket.said.parts[0].state = PartState::Unknown;
                self.end(at);
            }
        }
        // Nobody hears of these: they are found by asking.
        self.changes.clear();
        self.starts_again();
    }

    pub fn starts_again(&mut self) {
        for account in self.accounts.clone() {
            self.event(json!({"event": "app.started@1", "account": account.account}));
        }
    }

    // WhatsApp and the account's line.

    /// Hands the oldest send that waits to WhatsApp.
    pub fn hands_over(&mut self) -> Option<usize> {
        let waits = |ticket: &Ticket| ticket.said.parts[0].state == PartState::Waiting;
        let at = self.tickets.iter().position(waits)?;
        let online = |account: &Account| {
            account.account == self.tickets[at].said.chat.account
                && account.state == AccountState::Connected
        };
        if self.stopped || !self.accounts.iter().any(online) {
            return None;
        }
        let ticket = &mut self.tickets[at].said;
        ticket.state = TicketState::Sending;
        ticket.attempts += 1;
        ticket.updated_at = now();
        ticket.pace = None;
        ticket.parts[0].state = PartState::Sending;
        let message = json!({"account": ticket.chat.account, "chat": ticket.chat.chat,
            "id": format!("3EB0{}", ticket.ticket)});
        ticket.parts[0].message = Some(serde_json::from_value(message).unwrap());
        self.changes.push_back(ticket.clone());
        Some(at)
    }

    /// WhatsApp takes it, or says why not.
    pub fn answers(&mut self, at: usize, failed: Option<Error>) {
        let ticket = &mut self.tickets[at];
        match failed {
            None => {
                let what = match &ticket.what {
                    PartContent::Text { text } => text.clone(),
                    PartContent::Image { caption, .. } | PartContent::Video { caption, .. } => {
                        let caption = caption.clone().unwrap_or_default();
                        format!("{caption}{}", String::from_utf8_lossy(&ticket.file))
                    }
                    _ => String::from_utf8_lossy(&ticket.file).into_owned(),
                };
                self.arrived.push((ticket.said.chat.chat.clone(), what));
                ticket.said.parts[0].state = PartState::Sent;
                self.end(at);
            }
            Some(error) if error.code == code::RATE_LIMITED => {
                ticket.said.parts[0].state = PartState::Waiting;
                ticket.said.parts[0].error = Some(error);
                ticket.said.state = TicketState::Queued;
                ticket.said.updated_at = now();
                self.stopped = true;
                self.changes.push_back(self.tickets[at].said.clone());
            }
            Some(error) => {
                ticket.said.parts[0].state = PartState::Failed;
                ticket.said.parts[0].error = Some(error);
                self.end(at);
            }
        }
    }

    /// Everything that waits goes, and arrives.
    pub fn sends(&mut self) {
        while let Some(at) = self.hands_over() {
            self.answers(at, None);
        }
        self.run();
    }

    fn end(&mut self, at: usize) {
        let ticket = &mut self.tickets[at];
        ticket.said.state = TicketState::Ended;
        ticket.said.updated_at = now();
        ticket.ended_at = Some(now());
        self.changes.push_back(ticket.said.clone());
    }

    /// A send there from before, as the host has it.
    pub fn has_ticket(&mut self, said: SendTicket) {
        let ended = said.state == TicketState::Ended;
        self.tickets.push(Ticket {
            ended_at: ended.then_some(said.updated_at),
            said,
            what: PartContent::Text {
                text: "older".into(),
            },
            file: Vec::new(),
        });
    }

    fn ticket(&mut self, account: &str, token: &str) -> Option<usize> {
        // Its answer is kept for seven days.
        self.tickets
            .retain(|ticket| ticket.ended_at.is_none_or(|at| now() - at < 7 * DAY));
        self.tickets.iter().position(|ticket| {
            ticket.said.chat.account == account && ticket.said.client_token == token
        })
    }

    pub fn said(&mut self, at: usize) -> SendTicket {
        let mut said = self.tickets[at].said.clone();
        if self.stopped && said.parts[0].state == PartState::Waiting {
            let pace = json!({"phase": "waiting-limits", "blocked-by": "rate-refused"});
            said.pace = Some(serde_json::from_value(pace).unwrap());
        }
        said
    }

    // The calls.

    /// None for one that answers later.
    fn perform(&mut self, id: u64, call: HostCall) -> Result<Option<Reply>, Error> {
        let name = match &call {
            HostCall::MediaCreate { .. } => "media.create",
            HostCall::OutboxSend(_) => "outbox.send",
            HostCall::OutboxStatus(_) => "outbox.status",
            HostCall::OutboxWithdraw(_) => "outbox.withdraw",
            HostCall::StoreBatch(_) => "store.batch",
            HostCall::StoreList(_) => "store.list",
            HostCall::Accounts => "chats.accounts",
            HostCall::LegacyRead(_) => "legacy.read",
            _ => "",
        };
        if let Some(error) = self.fails.get_mut(name).and_then(VecDeque::pop_front) {
            return Err(error);
        }
        let answer = match call {
            HostCall::Accounts => json!(Accounts {
                accounts: self.accounts.clone()
            }),
            HostCall::LegacyFinish { skipped } => {
                self.adopted = Some(skipped);
                Value::Null
            }
            HostCall::LegacyRead(request) => {
                assert_eq!(request.item, "http-api.jobs");
                if self.adopted.is_some() {
                    return Err(error(code::CAPABILITY_DENIED));
                }
                let wanted = request.account;
                let of =
                    |row: &&Value| wanted.is_none() || row["account"].as_str() == wanted.as_deref();
                let all: Vec<_> = self.legacy.iter().filter(of).collect();
                let at: usize = request.cursor.map_or(0, |cursor| cursor.parse().unwrap());
                let rows: Vec<_> = all.iter().skip(at).take(2).collect();
                let more = at + 2 < all.len();
                json!({"rows": rows, "cursor": more.then(|| (at + 2).to_string())})
            }
            HostCall::Log(line) => {
                assert!(!line.contains("secret") && !line.contains(&NUMBER[1..]));
                self.log.push(line);
                Value::Null
            }
            HostCall::LookupPhone(request) => {
                assert!(!request.ask);
                let chat = match request.to.contains('@') {
                    true => request.to,
                    false => format!("{}@s.whatsapp.net", request.to),
                };
                json!(LookedUp {
                    chat: Some(chat),
                    on_whatsapp: None
                })
            }
            HostCall::MediaCreate { file, blob } => {
                assert!(blob.mime.is_some());
                let name = blob.name.unwrap_or_default();
                self.files.insert(file, (id, name, Vec::new()));
                return Ok(None);
            }
            HostCall::WriteFile { file, bytes } => {
                assert!(bytes.len() <= self.piece.max(1) + 200, "it keeps the file");
                let Some((_, _, kept)) = self.files.get_mut(&file) else {
                    return Err(error(code::CANCELLED));
                };
                kept.extend(bytes);
                Value::Null
            }
            HostCall::EndFile { file } => {
                if let Some((call, _, bytes)) = self.files.remove(&file) {
                    let blob = format!("b{}", self.blobs.len());
                    let size = bytes.len() as u64;
                    self.blobs.insert(blob.clone(), bytes);
                    let made = Reply::Json(json!(Created { blob, size }));
                    let out = self.plugin.answer(call, Ok(made));
                    self.take(out);
                }
                Value::Null
            }
            HostCall::OutboxSend(request) => json!(self.send(*request)?),
            HostCall::OutboxStatus(asked) => {
                let at = self.asked(&asked)?;
                json!(self.said(at))
            }
            HostCall::OutboxWithdraw(asked) => {
                let at = self.asked(&asked)?;
                let withdrawn = self.tickets[at].said.parts[0].state == PartState::Waiting;
                if withdrawn {
                    let part = &mut self.tickets[at].said.parts[0];
                    part.state = PartState::Cancelled;
                    self.tickets[at].said.retry_at = None;
                    self.end(at);
                }
                json!(Withdrawn {
                    withdrawn,
                    ticket: self.said(at)
                })
            }
            HostCall::ReadBody { cause } => {
                let body = self.bodies.get_mut(&cause);
                let piece = body.and_then(VecDeque::pop_front).unwrap_or_default();
                return Ok(Some(Reply::Bytes(piece)));
            }
            HostCall::StoreBatch(ops) => {
                self.batch(ops)?;
                if std::mem::take(&mut self.unheard) {
                    return Err(error(code::CANCELLED));
                }
                Value::Null
            }
            HostCall::StoreGet(at) => {
                let found = self.records.get(&(at.account, at.key));
                found.map_or(Value::Null, |(value, _)| value.clone())
            }
            HostCall::StoreList(query) => json!(self.list(query)?),
            HostCall::StoreSetting(setting) => {
                assert_eq!(setting.key, "queue-limit");
                json!(self.limit)
            }
            HostCall::Version => json!("0.21.3"),
        };
        Ok(Some(answer.into()))
    }

    fn asked(&mut self, asked: &SendStatus) -> Result<usize, Error> {
        let token = asked.client_token.as_deref().expect("by its token");
        self.ticket(&asked.account, token)
            .ok_or_else(|| error(code::GONE))
    }

    fn send(&mut self, request: SendRequest) -> Result<SendTicket, Error> {
        if let Some(at) = self.ticket(&request.chat.account, &request.client_token) {
            return Ok(self.said(at));
        }
        assert!(request.retry && request.if_parked == IfParked::Fail);
        assert!(request.cause.is_none(), "it would go with the request");
        let what = request.parts[0].what.clone();
        let file = match &what {
            PartContent::Image { blob, .. }
            | PartContent::Video { blob, .. }
            | PartContent::Audio { blob, .. } => {
                let bytes = self.blobs.get(blob);
                bytes.cloned().ok_or_else(|| error(code::INVALID_PARAMS))?
            }
            _ => Vec::new(),
        };
        let said = json!({"ticket": format!("t{}", self.tickets.len()),
            "client-token": request.client_token, "chat": request.chat, "state": "queued",
            "created-at": now(), "updated-at": now(), "parts": [{"state": "waiting"}],
            "attempts": 0, "pace": {"phase": "waiting-turn"}});
        self.tickets.push(Ticket {
            said: serde_json::from_value(said).unwrap(),
            what,
            file,
            ended_at: None,
        });
        Ok(self.said(self.tickets.len() - 1))
    }

    fn batch(&mut self, ops: Vec<Op>) -> Result<(), Error> {
        let mut records = self.records.clone();
        let mut accounts = BTreeSet::new();
        for (op, what) in ops.into_iter().enumerate() {
            match what {
                Op::Put(record) => {
                    assert_eq!(record.at.owner, Owner::None(NoOwner::None));
                    assert!(record.at.key.len() <= 512 && !record.at.key.contains('\0'));
                    accounts.insert(record.at.account.clone());
                    let place = (record.at.account.clone(), record.at.key.clone());
                    let known = records.get(&place);
                    if record.if_present && known.is_none() {
                        return Err(error(code::GONE));
                    }
                    if let Some((value, _)) = known.filter(|_| record.if_absent) {
                        let there = Record::new(record.at.clone(), value.clone());
                        let mut exists = error(code::EXISTS);
                        exists.detail = Some(json!(Existing { op, record: there }));
                        return Err(exists);
                    }
                    let mut files = BTreeMap::new();
                    for (name, blob) in &record.blobs {
                        let bytes = self.blobs.get(blob).ok_or_else(|| error(code::GONE))?;
                        files.insert(name.clone(), bytes.clone());
                    }
                    records.insert(place, (record.value, files));
                }
                Op::Delete(at) => {
                    accounts.insert(at.account.clone());
                    records.remove(&(at.account, at.key));
                }
            }
        }
        assert_eq!(accounts.len(), 1, "a batch writes to one account");
        self.records = records;
        Ok(())
    }

    fn list(&mut self, query: Query) -> Result<Page, Error> {
        assert!(query.account.is_some() && query.owner.is_some());
        let from = query.after.map_or(0, |after| after.parse().unwrap());
        let found: Vec<_> = self
            .records
            .iter()
            .filter(|((of, key), _)| *of == query.account && key.starts_with(&query.prefix))
            .collect();
        // Pages of three, so that more than one is read.
        let most = query.limit.unwrap_or(3).min(3);
        let more = from + most < found.len();
        let mut records = Vec::new();
        for ((account, key), (value, files)) in found.into_iter().skip(from).take(most) {
            let at = json!({"account": account, "key": key});
            let mut record = Record::new(serde_json::from_value(at).unwrap(), value.clone());
            for (name, bytes) in files {
                let blob = format!("b{}", self.blobs.len());
                self.blobs.insert(blob.clone(), bytes.clone());
                record.blobs.insert(name.clone(), blob);
            }
            records.push(record);
        }
        Ok(Page {
            records,
            after: more.then(|| (from + most).to_string()),
        })
    }

    /// The records of a kind, by their keys without it.
    pub fn kept(&self, prefix: &str) -> Vec<String> {
        let keys = self.records.keys();
        keys.filter_map(|(_, key)| key.strip_prefix(prefix).map(str::to_owned))
            .collect()
    }
}

pub fn read(answer: &HttpResponse) -> (u16, Value) {
    (answer.status, serde_json::from_str(&answer.body).unwrap())
}

/// A form with a photo.
pub fn photo(key: &str) -> Vec<u8> {
    let mut form = Vec::new();
    for (name, value) in [
        ("to", NUMBER),
        ("type", "image"),
        ("caption", "a secret "),
        ("idempotency_key", key),
    ] {
        form.extend(field(name, value));
    }
    form.extend(b"--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"p.png\"\r\n");
    form.extend(b"Content-Type: image/png\r\n\r\npixels\r\n--b--\r\n");
    form
}

pub fn field(name: &str, value: &str) -> Vec<u8> {
    format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
        .into_bytes()
}

pub const FORM: Option<&str> = Some("multipart/form-data; boundary=b");
pub const JSON: Option<&str> = Some("application/json");
