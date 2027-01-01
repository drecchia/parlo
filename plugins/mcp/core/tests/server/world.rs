//! A made-up host: it keeps the accounts, chats and messages of
//! `golden/world.json`, and answers as the contract says.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};

use mcp_core::{HostCall, Output, Plugin};
use parlo_plugin_types::{
    CliEnd, CliRun, Error, HttpRequest, HttpResponse, PartContent, QueryMessages, SendRequest,
    SendStatus, code,
};
use serde_json::{Value, json};

pub const ANA: &str = "5562999999999@s.whatsapp.net";
pub const TEAM: &str = "120363000000000001@g.us";
/// Locked on the phone.
pub const LOCKED_GROUP: &str = "120363000000000009@g.us";
pub const LOCKED_FRIEND: &str = "5511966665555@s.whatsapp.net";

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(0) };
}

pub fn now() -> i64 {
    NOW.get()
}

pub fn later(ms: i64) {
    NOW.set(NOW.get() + ms);
}

pub fn golden(name: &str) -> Value {
    let path = format!("{}/tests/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

pub struct World {
    plugin: Plugin,
    calls: VecDeque<(u64, HostCall)>,
    /// Asked how a message stands whose turn has not come.
    pub waiting: Vec<(u64, SendStatus)>,
    /// The end of the last answers of a pipe.
    pub closing: Vec<u64>,
    deliveries: u32,
    bodies: BTreeMap<String, String>,
    results: BTreeMap<String, Result<Value, Error>>,
    lines: Vec<Value>,

    pub data: Value,
    /// The setting `allow-write`.
    pub allowed: bool,
    pub folders: Value,
    pub env: BTreeMap<String, String>,
    pub sends: Vec<SendRequest>,
    tickets: BTreeMap<String, Value>,
    pub withdrawn: Vec<String>,
    /// Too late to take anything back.
    pub too_late: bool,
    pub pace: Value,
    pub marked: Vec<(String, bool)>,
    /// The chat the phone locks right after a search.
    pub locks_after_a_search: Option<&'static str>,
    /// The chat the phone locks after the plugin looked at it, before it sends.
    pub locks_before_a_send: Option<&'static str>,
    /// The code with which every list of chats fails.
    pub fails: Option<&'static str>,
    pub logged: Vec<String>,
}

fn refusal(code: &str) -> Error {
    Error::new(code, "technical words about 5511966665555")
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn holds(content: &Value, wanted: &str) -> bool {
    let mut said = String::new();
    for key in ["text", "caption", "name", "address", "question"] {
        let searched = match text(content, "kind") {
            "text" | "interactive" => key == "text",
            "image" | "video" => key == "caption",
            "document" => key == "name" || key == "caption",
            "location" => key == "name" || key == "address",
            "contact" => key == "name",
            "poll" => key == "question",
            _ => false,
        };
        if searched {
            said.push_str(text(content, key));
            said.push(' ');
        }
    }
    said.to_lowercase().contains(&wanted.to_lowercase())
}

impl World {
    pub fn new() -> Self {
        NOW.set(1_790_000_100_000);
        Self {
            plugin: Plugin::new(now),
            calls: VecDeque::new(),
            waiting: Vec::new(),
            closing: Vec::new(),
            deliveries: 0,
            bodies: BTreeMap::new(),
            results: BTreeMap::new(),
            lines: Vec::new(),
            data: golden("world.json"),
            allowed: false,
            folders: json!([]),
            env: BTreeMap::new(),
            sends: Vec::new(),
            tickets: BTreeMap::new(),
            withdrawn: Vec::new(),
            too_late: false,
            pace: Value::Null,
            marked: Vec::new(),
            locks_after_a_search: None,
            locks_before_a_send: None,
            fails: None,
            logged: Vec::new(),
        }
    }

    fn delivery(&mut self) -> String {
        self.deliveries += 1;
        format!("d_{}", self.deliveries)
    }

    /// Sends a request, and answers what the plugin asks as far as it goes.
    pub fn asks(&mut self, request: HttpRequest, body: &str) -> String {
        let id = self.delivery();
        self.bodies.insert(id.clone(), body.to_owned());
        let out = self.plugin.http(id.clone(), request);
        self.take(out);
        id
    }

    /// The response to a request, once there is one.
    pub fn response(&self, delivery: &str) -> Option<HttpResponse> {
        let result = self.results.get(delivery)?.clone();
        Some(serde_json::from_value(result.unwrap()).unwrap())
    }

    pub fn http(&mut self, request: HttpRequest, body: &str) -> HttpResponse {
        let id = self.asks(request, body);
        self.response(&id).expect("the request was answered")
    }

    /// The client hangs up.
    pub fn leaves(&mut self, delivery: &str) {
        let out = self.plugin.abandoned(delivery);
        self.take(out);
    }

    pub fn starts(&mut self, accounts: &[&str]) -> String {
        let id = self.delivery();
        let mut run = CliRun {
            entry: "mcp".to_owned(),
            args: BTreeMap::new(),
        };
        if !accounts.is_empty() {
            let accounts = accounts.iter().map(|id| (*id).to_owned()).collect();
            run.args.insert("account".to_owned(), accounts);
        }
        let out = self.plugin.cli(id.clone(), run);
        self.take(out);
        id
    }

    /// Writes to the standard input of a run, and gives what it answered.
    pub fn writes(&mut self, delivery: &str, bytes: &[u8]) -> Vec<Value> {
        let out = self.plugin.input(delivery, bytes);
        self.take(out);
        std::mem::take(&mut self.lines)
    }

    pub fn closes(&mut self, delivery: &str) -> Vec<Value> {
        let out = self.plugin.input_ended(delivery);
        self.take(out);
        std::mem::take(&mut self.lines)
    }

    pub fn end(&self, delivery: &str) -> Option<CliEnd> {
        let result = self.results.get(delivery)?.clone();
        Some(serde_json::from_value(result.unwrap()).unwrap())
    }

    pub fn ready(&mut self) -> Option<Result<Value, Error>> {
        let id = self.delivery();
        let ready = serde_json::from_value(json!({"reason": "enabled"})).unwrap();
        let out = self.plugin.ready(id.clone(), ready);
        self.take(out);
        self.results.get(&id).cloned()
    }

    fn take(&mut self, out: Vec<Output>) {
        let mut out = VecDeque::from(out);
        loop {
            while let Some(output) = out.pop_front() {
                match output {
                    Output::Call { id, call } => self.calls.push_back((id, *call)),
                    Output::Line { line, .. } => {
                        assert!(!line.contains('\n'));
                        self.lines.push(serde_json::from_str(&line).unwrap());
                    }
                    Output::Done { delivery, result } => {
                        self.results.insert(delivery, result);
                    }
                }
            }
            let Some((id, call)) = self.calls.pop_front() else {
                return;
            };
            match call {
                HostCall::OutboxStatus(asked) if self.is_waiting(&asked) => {
                    self.waiting.push((id, asked));
                }
                HostCall::Sleep(sleep) if sleep.ms == 5000 => self.closing.push(id),
                call => {
                    let answer = self.perform(call);
                    out.extend(self.plugin.answer(id, answer));
                }
            }
        }
    }

    fn is_waiting(&self, asked: &SendStatus) -> bool {
        self.tickets[asked.ticket.as_ref().unwrap()]["parts"][0]["state"] == "waiting"
    }

    /// The turn of the oldest message that waits comes, or never does.
    pub fn goes_on(&mut self, part: Option<Value>) -> Vec<Value> {
        let (id, asked) = self.waiting.remove(0);
        let ticket = self.tickets.get_mut(asked.ticket.as_ref().unwrap());
        let ticket = ticket.unwrap();
        match part {
            Some(part) => ticket["parts"][0] = part,
            None => later(i64::try_from(asked.wait_ms.unwrap()).unwrap()),
        }
        ticket["pace"] = self.pace.clone();
        let answer = ticket.clone();
        let out = self.plugin.answer(id, Ok(answer));
        self.take(out);
        std::mem::take(&mut self.lines)
    }

    /// Parlo does not say how the oldest message that waits stands.
    pub fn refuses(&mut self, code: &str) -> Vec<Value> {
        let (id, _) = self.waiting.remove(0);
        let out = self.plugin.answer(id, Err(refusal(code)));
        self.take(out);
        std::mem::take(&mut self.lines)
    }

    /// The time for the last answers is over.
    pub fn time_is_up(&mut self) -> Vec<Value> {
        later(5000);
        for id in std::mem::take(&mut self.closing) {
            let out = self.plugin.answer(id, Ok(Value::Null));
            self.take(out);
        }
        std::mem::take(&mut self.lines)
    }

    /// The user locks a chat on the phone.
    fn locks(&mut self, id: &str) {
        let chats = self.data["chats"].as_array_mut().unwrap();
        let mut chats = chats.iter_mut();
        let chat = chats.find(|chat| chat["chat"]["chat"] == id);
        chat.unwrap()["locked"] = json!(true);
    }

    fn chat(&self, id: &str) -> Result<&Value, Error> {
        let chats = self.data["chats"].as_array().unwrap();
        let chat = chats.iter().find(|chat| chat["chat"]["chat"] == id);
        match chat {
            Some(chat) if chat["locked"] == true => Err(refusal(code::OUT_OF_SCOPE)),
            Some(chat) => Ok(chat),
            None => Err(refusal(code::GONE)),
        }
    }

    fn perform(&mut self, call: HostCall) -> Result<Value, Error> {
        Ok(match call {
            HostCall::Sleep(sleep) => {
                later(i64::try_from(sleep.ms).unwrap());
                Value::Null
            }
            HostCall::Log(line) => {
                self.logged.push(line);
                Value::Null
            }
            HostCall::Info => json!({
                "locale": "pt-BR", "version": "0.23.0", "os": "windows",
                "time-zone": "America/Sao_Paulo", "env": self.env,
            }),
            HostCall::Body(delivery) => json!(self.bodies.remove(&delivery).unwrap()),
            HostCall::StoreSetting(setting) => match setting.key.as_str() {
                "allow-write" => json!(self.allowed),
                "folders" => self.folders.clone(),
                other => panic!("no setting {other}"),
            },
            HostCall::ChatsAccounts => json!({ "accounts": self.data["accounts"] }),
            HostCall::ChatsList(_) if self.fails.is_some() => {
                return Err(refusal(self.fails.unwrap()));
            }
            HostCall::ChatsList(asked) => {
                assert_eq!(asked.account, "1", "only an open account has a list");
                let chats = self.data["chats"].as_array().unwrap();
                let chats: Vec<_> = chats.iter().filter(|c| c["locked"] != true).collect();
                // Small pages, so that every list takes several.
                let from = asked.after.map_or(0, |after| after.parse().unwrap());
                let page: Vec<_> = chats.iter().skip(from).take(4).collect();
                let more = chats.len() > from + page.len();
                let mut answer = json!({ "chats": page });
                if more {
                    answer["after"] = json!((from + 4).to_string());
                }
                answer
            }
            HostCall::ChatsGet(chat) => self.chat(&chat.chat)?.clone(),
            // Also of a person whose chat is locked: the plugin must not tell.
            HostCall::ChatsContact(asked) => {
                let contacts = self.data["contacts"].as_array().unwrap();
                let contact = contacts.iter().find(|contact| contact["id"] == asked.id);
                contact
                    .cloned()
                    .unwrap_or_else(|| json!({ "id": asked.id }))
            }
            HostCall::ChatsLookupPhone(asked) => {
                assert!(!asked.ask, "the host asks WhatsApp when it sends");
                let digits = asked.to.split('@').next().unwrap();
                json!({ "chat": format!("{digits}@s.whatsapp.net"), "on-whatsapp": null })
            }
            HostCall::MessagesQuery(asked) => {
                let page = self.query(&asked)?;
                if let Some(id) = self.locks_after_a_search {
                    self.locks(id);
                }
                page
            }
            HostCall::FilesOpen(asked) => {
                assert_eq!(asked.root, None);
                let (size, mime) = match asked.path.as_str() {
                    "$files/sub/report.txt" => (7, "text/plain"),
                    "$files/sub/photo.jpg" => (9, "image/jpeg"),
                    "$files/sub/film.mp4" => (9, "video/mp4"),
                    "$files/sub/song.mp3" => (9, "audio/mpeg"),
                    "$files/sub/huge.bin" => ((64 << 20) + 1, "application/octet-stream"),
                    "$files/sub/empty.txt" => (0, "text/plain"),
                    "$files/sub" => return Err(refusal(code::NOT_A_FILE)),
                    "$files/other/key.txt" => return Err(refusal(code::OUT_OF_SCOPE)),
                    _ => return Err(refusal(code::NOT_FOUND)),
                };
                let name = asked.path.rsplit('/').next();
                json!({ "blob": "b_1", "size": size, "mime": mime, "name": name })
            }
            HostCall::OutboxSend(request) => {
                if let Some(id) = self.locks_before_a_send {
                    self.locks(id);
                }
                self.send(request)?
            }
            HostCall::OutboxStatus(asked) => self.tickets[asked.ticket.as_ref().unwrap()].clone(),
            HostCall::OutboxWithdraw(asked) => {
                let id = asked.ticket.unwrap();
                let too_late = self.too_late;
                let ticket = self.tickets.get_mut(&id).unwrap();
                ticket["parts"][0] = if too_late {
                    json!({ "state": "sending", "message": { "account": "1", "chat": ANA, "id": "LATE" } })
                } else {
                    json!({ "state": "cancelled", "by": "plugin" })
                };
                let ticket = ticket.clone();
                self.withdrawn.push(id);
                json!({ "withdrawn": !too_late, "ticket": ticket })
            }
            HostCall::ManageMarkRead(asked) => {
                self.chat(&asked.chat)?;
                self.marked.push((asked.chat, asked.receipts));
                json!({ "unread": 0 })
            }
            HostCall::LegacyFinish(_) => return Err(refusal(code::CAPABILITY_DENIED)),
        })
    }

    fn query(&self, asked: &QueryMessages) -> Result<Value, Error> {
        if let Some(chat) = &asked.chat {
            self.chat(chat)?;
        }
        assert!((1..=200).contains(&asked.limit));
        let at = |message: &Value| {
            (
                message["at"].as_i64().unwrap(),
                text(&message["ref"], "id").to_owned(),
            )
        };
        let after = match &asked.after {
            Some(after) => {
                let key = after.split_once(':');
                let key =
                    key.and_then(|(at, id)| Some((at.parse::<i64>().ok()? * 1000, id.to_owned())));
                Some(key.ok_or_else(|| refusal(code::INVALID_PARAMS))?)
            }
            None => None,
        };
        let messages = self.data["messages"].as_array().unwrap();
        let mut found: Vec<_> = messages
            .iter()
            .filter(|message| {
                let chat = text(&message["ref"], "chat");
                self.chat(chat).is_ok()
                    && asked.chat.as_deref().is_none_or(|asked| asked == chat)
                    && asked
                        .text
                        .as_deref()
                        .is_none_or(|text| holds(&message["content"], text))
                    && asked.since.is_none_or(|since| at(message).0 >= since)
                    && asked.until.is_none_or(|until| at(message).0 < until)
                    && after.as_ref().is_none_or(|after| at(message) < *after)
            })
            .collect();
        found.sort_by_key(|message| std::cmp::Reverse(at(message)));
        let more = found.len() > asked.limit;
        found.truncate(asked.limit);
        let mut answer = json!({ "messages": found });
        if more {
            let (at, id) = at(found.last().unwrap());
            answer["after"] = json!(format!("{}:{id}", at / 1000));
        }
        Ok(answer)
    }

    fn send(&mut self, request: SendRequest) -> Result<Value, Error> {
        assert!(request.cause.is_some());
        let earlier = |sent: &SendRequest| sent.client_token == request.client_token;
        assert!(!self.sends.iter().any(earlier), "a token was used twice");
        let [part] = &request.parts[..] else {
            panic!("one message at a time");
        };
        let said = match &part.what {
            PartContent::Text { text } => text.clone(),
            PartContent::Image { caption, .. }
            | PartContent::Video { caption, .. }
            | PartContent::Document { caption, .. } => caption.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let chat = request.chat.clone();
        let digits = chat.chat.split('@').next().unwrap();
        let numbers = self.data["numbers"].as_array().unwrap();
        let on_whatsapp = numbers.iter().any(|number| number == digits);
        let reached = match self.chat(&chat.chat) {
            Ok(_) => true,
            Err(_) if chat.chat.ends_with("@g.us") => {
                return Err(refusal(code::OUT_OF_SCOPE));
            }
            // A locked chat, and a number that is not there, look the same.
            Err(error) => error.code == code::GONE && on_whatsapp,
        };
        if reached {
            self.sends.push(request.clone());
        }
        let id = format!("OUT{}", self.sends.len());
        let message = json!({ "account": "1", "chat": chat.chat, "id": id });
        let part = match said.as_str() {
            _ if !reached => json!({ "state": "failed", "error": refusal(code::NOT_ON_WHATSAPP) }),
            "[offline]" => return Err(refusal(code::OFFLINE)),
            "[blocked]" => return Err(refusal(code::BLOCKED)),
            "[quote]" => return Err(refusal(code::QUOTE_GONE)),
            "[read-only]" => return Err(refusal(code::READ_ONLY)),
            "[held]" => json!({ "state": "failed", "error": refusal(code::HELD) }),
            "[failed]" => {
                json!({ "state": "failed", "message": message, "error": refusal(code::REFUSED) })
            }
            "[pending]" => json!({ "state": "unknown", "message": message }),
            "[silent]" => json!({ "state": "waiting" }),
            _ => json!({ "state": "sent", "message": message }),
        };
        let ticket = format!("t_{}", self.tickets.len() + 1);
        let answer = json!({
            "ticket": ticket, "client-token": request.client_token, "chat": chat,
            "state": "queued", "created-at": now(), "updated-at": now(), "parts": [part],
        });
        self.tickets.insert(ticket, answer.clone());
        Ok(answer)
    }
}
