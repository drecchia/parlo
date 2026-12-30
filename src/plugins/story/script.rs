//! The file of `parlo plugin test`: who is there, and what happens in order.

use std::collections::BTreeMap;
use std::path::Path;

use semver::Version;
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, IntoDeserializer as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use super::super::types::ChatKind;
use super::away::{Asked, Http, Ordered, Process};
use super::calls::{CallIs, Look, Said, Saves, Strip, There};
use super::doors;
use super::sends::{AccountIs, Answered, Forward, Out, Paced, Paces, Rows, Tickets, state};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Script {
    /// What it shows, in a line.
    #[serde(default)]
    pub about: String,
    /// Of the app, from before the plugin is enabled.
    #[serde(default)]
    pub settings: Map<String, Value>,
    /// The plugin is there in this version, with these settings, and turned on.
    /// What is tested is the update.
    #[serde(default)]
    pub updates_from: Option<Version>,
    /// Other plugins that are on, by id, each a package in the folder beside
    /// the one that is tested.
    #[serde(default)]
    pub with: BTreeMap<String, Beside>,
    #[serde(default = "one_account")]
    pub accounts: Vec<AccountLine>,
    #[serde(default = "one_chat")]
    pub chats: Vec<ChatLine>,
    #[serde(default)]
    pub messages: Vec<MessageLine>,
    /// What the provider answers, in order.
    #[serde(default)]
    pub replies: Vec<Reply>,
    /// How WhatsApp takes what plugins send, in order; without any, all is sent.
    #[serde(default)]
    pub outcomes: Vec<Answered>,
    /// What servers and programs answer, in order.
    #[serde(default)]
    pub http: Vec<Http>,
    #[serde(default)]
    pub processes: Vec<Process>,
    /// What is in the granted folder.
    #[serde(default)]
    pub files: Vec<There>,
    /// What WhatsApp says of numbers; it has those that are left out.
    #[serde(default)]
    pub numbers: Vec<doors::Number>,
    /// The environment Parlo was started with.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beside {
    #[serde(default)]
    pub settings: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct AccountLine {
    pub id: String,
    /// Its id when it is left out.
    #[serde(default)]
    pub name: Option<String>,
    /// Made up when it is left out.
    #[serde(default)]
    pub number: Option<String>,
    /// `connected` when it is left out.
    #[serde(default)]
    pub state: Option<String>,
}

fn one_account() -> Vec<AccountLine> {
    vec![AccountLine {
        id: "fixture".to_owned(),
        name: None,
        number: None,
        state: None,
    }]
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ChatLine {
    pub id: String,
    /// What it is called; its id when it is left out.
    #[serde(default)]
    pub name: Option<String>,
    /// The first account when it is left out.
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default = "direct")]
    pub kind: ChatKind,
    /// Its privacy id, by which it can be asked for too.
    #[serde(default)]
    pub lid: Option<String>,
    #[serde(default)]
    pub locked: bool,
    /// The user blocked them.
    #[serde(default)]
    pub blocked: bool,
    #[serde(default = "yes")]
    pub can_write: bool,
    #[serde(default)]
    pub settings: Map<String, Value>,
}

pub(super) fn yes() -> bool {
    true
}

fn direct() -> ChatKind {
    ChatKind::Direct
}

fn one_chat() -> Vec<ChatLine> {
    vec![ChatLine {
        id: "ana".to_owned(),
        name: None,
        account: None,
        kind: ChatKind::Direct,
        lid: None,
        locked: false,
        blocked: false,
        can_write: true,
        settings: Map::new(),
    }]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageKind {
    #[default]
    Text,
    Audio,
    Image,
    Video,
    Document,
    Sticker,
    Location,
    Contact,
    Poll,
}

impl MessageKind {
    /// The name of a kind that has neither a text nor a file.
    pub fn plain(self) -> Option<&'static str> {
        match self {
            Self::Location => Some("location"),
            Self::Contact => Some("contact"),
            Self::Poll => Some("poll"),
            _ => None,
        }
    }
}

impl MessageKind {
    /// What the name of its file ends in.
    pub fn ending(self) -> &'static str {
        match self {
            Self::Audio => "ogg",
            Self::Image => "jpg",
            Self::Video => "mp4",
            Self::Document => "pdf",
            Self::Sticker => "webp",
            // Without a file.
            _ => "bin",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct MessageLine {
    pub id: String,
    /// The first chat when it is left out.
    #[serde(default)]
    pub chat: Option<String>,
    #[serde(default)]
    pub kind: MessageKind,
    /// The text, or the caption.
    #[serde(default)]
    pub text: String,
    /// The other fields of its kind, as plugins know them.
    #[serde(default)]
    pub content: Map<String, Value>,
    #[serde(default)]
    pub from_me: bool,
    /// Its file is not here and cannot be downloaded.
    #[serde(default)]
    pub missing: bool,
}

/// A text, or a status that is not a success.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Reply {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub status: Option<u16>,
    /// In seconds.
    #[serde(default)]
    pub retry_after: Option<u32>,
}

/// What a click or a record is of. Without either, a record is the app's.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Click {
    #[serde(default)]
    pub message: Option<String>,
    /// Of the message that stands for this call, or on the call's screen.
    #[serde(default)]
    pub call: Option<String>,
    #[serde(default)]
    pub chat: Option<String>,
    /// The place of a button that is in no menu: `composer-band`, `poll-band`,
    /// `settings-band`, `timeline-band`, `call-band` or `dialog`.
    #[serde(default)]
    pub at: Option<Spot>,
    pub label: String,
    /// What is written in the fields beside it, by their names.
    #[serde(default)]
    pub values: BTreeMap<String, String>,
}

/// Where a plugin draws that is no message and no menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Spot {
    ComposerBand,
    PollBand,
    SettingsBand,
    /// Between the messages; the lines of all of them, oldest first.
    TimelineBand,
    /// A chat's mark, whose one line is its tip.
    ChatBadge,
    /// On the screen of a call that is up.
    CallBand,
    Dialog,
}

/// What the card of a held text says. What is left out is not looked at.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Card {
    #[serde(default)]
    pub chat: Option<String>,
    /// The text that would leave.
    #[serde(default)]
    pub text: Option<String>,
    /// What hooks and Parlo have against it.
    #[serde(default)]
    pub findings: Option<Vec<String>>,
    /// The plugin's own part.
    #[serde(default)]
    pub lines: Option<Vec<String>>,
    /// There is no card.
    #[serde(default)]
    pub gone: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Boxed {
    Last(String),
    Of { chat: String, text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum How {
    /// The plugin's instance traps.
    Trap,
    /// Parlo closes and opens again.
    Close,
}

#[derive(Clone, Debug)]
pub enum Restart {
    Now(How),
    Later(Later),
}

/// By hand, since an untagged one does not say what is wrong in it.
impl<'de> Deserialize<'de> for Restart {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Either;

        impl<'de> Visitor<'de> for Either {
            type Value = Restart;

            fn expecting(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                to.write_str("`\"trap\"`, `\"close\"` or a table with `how` and `after`")
            }

            fn visit_str<E: de::Error>(self, how: &str) -> Result<Restart, E> {
                How::deserialize(how.into_deserializer()).map(Restart::Now)
            }

            fn visit_map<M: MapAccess<'de>>(self, later: M) -> Result<Restart, M::Error> {
                Later::deserialize(MapAccessDeserializer::new(later)).map(Restart::Later)
            }
        }

        from.deserialize_any(Either)
    }
}

/// Right after the plugin made a call, and before it hears the answer. It is
/// written before the step that has the plugin make it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Later {
    pub how: How,
    /// The call, such as `store.batch`.
    pub after: String,
    /// Which one, from here on.
    #[serde(default = "once")]
    pub times: usize,
}

fn once() -> usize {
    1
}

/// How far the clock goes on.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Passes {
    pub days: u32,
    pub hours: u32,
    pub minutes: u32,
    pub seconds: u32,
}

impl Passes {
    pub fn seconds(&self) -> i64 {
        let hours = i64::from(self.days) * 24 + i64::from(self.hours);
        (hours * 60 + i64::from(self.minutes)) * 60 + i64::from(self.seconds)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Step {
    /// A message arrives now.
    Arrives(MessageLine),
    /// The user uses a menu item or a band's button.
    Click(Click),
    /// The user sends a text. Once it left, it is a message with this id.
    Send {
        id: String,
        #[serde(default)]
        chat: Option<String>,
        text: String,
    },
    /// The user edits a message of ours.
    Edit {
        message: String,
        text: String,
    },
    /// Its sender edits it; one of ours, on another device.
    Changes {
        message: String,
        text: String,
    },
    /// Its sender deletes it for everyone.
    Revokes {
        message: String,
    },
    /// The user deletes it here.
    Deletes {
        message: String,
    },
    /// Time passes, for Parlo and for the plugin. Nothing waits for it.
    Passes(Passes),
    /// The user clears a chat, the first one when it is left out.
    Clear {
        #[serde(default)]
        chat: Option<String>,
    },
    Card(Card),
    /// The user presses a button of the card, the plugin's or Send, Edit and
    /// Delete, after ticking these answers to findings.
    Press {
        #[serde(default)]
        chat: Option<String>,
        label: String,
        #[serde(default)]
        answers: Vec<String>,
    },
    /// The texts that left so far, in order.
    Sent(Vec<String>),
    /// What was given back to the message box, empty after the next send; or
    /// what is in the box, or the draft, of a chat.
    Box(Boxed),
    /// The user has written this in the message box.
    Types {
        #[serde(default)]
        chat: Option<String>,
        text: String,
    },
    /// An app lock is set and closes; or there is none.
    Locks(bool),
    /// The phone locks a chat, or unlocks it.
    Hides {
        #[serde(default)]
        chat: Option<String>,
        #[serde(default = "yes")]
        locked: bool,
    },
    /// What is offered for this text, and the line above the message box.
    Mentions {
        #[serde(default)]
        chat: Option<String>,
        text: String,
        #[serde(default)]
        items: Option<Vec<String>>,
        #[serde(default)]
        line: Option<String>,
    },
    /// What is in the clipboard.
    Copied(String),
    /// The requests made so far.
    Fetched(Vec<Asked>),
    /// The commands run so far.
    Ran(Vec<Ordered>),
    /// The notices shown since the last such step.
    Toasts(Vec<String>),
    /// What the plugin draws somewhere else, a line each.
    Spot {
        at: Spot,
        #[serde(default)]
        chat: Option<String>,
        #[serde(default)]
        call: Option<String>,
        lines: Vec<String>,
    },
    /// The user changes a setting, of the app or of a chat.
    Set {
        key: String,
        value: Value,
        #[serde(default)]
        chat: Option<String>,
    },
    Restart(Restart),
    /// What the bands under a message say, a line each.
    Band {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        call: Option<String>,
        lines: Vec<String>,
    },
    /// What the plugin has in the menu of a message or a chat.
    Menu {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        call: Option<String>,
        #[serde(default)]
        chat: Option<String>,
        items: Vec<String>,
    },
    /// What the plugin keeps; without `value`, that it keeps nothing there.
    Record {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        call: Option<String>,
        #[serde(default)]
        chat: Option<String>,
        key: String,
        #[serde(default)]
        value: Option<Value>,
    },
    /// How often the provider was asked so far.
    Requests(usize),
    /// An account is linked, removed, or in another state.
    Account(AccountIs),
    /// The user confirms the Forward dialog.
    Forward(Forward),
    /// What the plugin has in that dialog.
    Rows(Rows),
    /// How the last one went: `closed`, or the reason it shows.
    Dialog(String),
    /// What plugins sent so far, in order.
    Outgoing(Vec<Out>),
    Tickets(Tickets),
    Paces(Paces),
    Pace(Paced),
    Call(CallIs),
    /// One side of a call talks.
    Sound(Said),
    Strip(Strip),
    /// A file of the granted folder.
    File(Look),
    /// The user saved a copy the plugin offered, under this name.
    Saves(Saves),
    /// Another program asks a listener.
    Asks(doors::Asks),
    /// What became of one that was left open.
    Answered(doors::Answered),
    /// Whoever asked it hangs up before the answer.
    HangsUp(String),
    /// The user runs a command of the plugin's.
    Runs(doors::Runs),
    /// How many messages of a chat are unread.
    Unread(doors::Unread),
    /// Whether it is on.
    Plugin(Is),
    /// The value of the app's that is in force; without `value`, that there is
    /// none.
    Setting {
        key: String,
        #[serde(default)]
        value: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Is {
    On,
    Off,
}

/// Reads a file. The error says where it is wrong.
pub fn read(path: &Path) -> Result<Script, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("cannot read it: {error}"))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<Script, String> {
    let script: Script =
        toml::from_str(text).map_err(|error| error.to_string().trim_end().to_owned())?;
    let there = |id: &String| script.accounts.iter().any(|account| account.id == *id);
    for chat in &script.chats {
        if let Some(account) = chat.account.as_ref().filter(|id| !there(id)) {
            return Err(format!("there is no account {account:?} in [[accounts]]"));
        }
        if chat.lid.is_some() && chat.kind != ChatKind::Direct {
            return Err(format!(
                "the chat {:?} is no person and has no lid",
                chat.id
            ));
        }
    }
    for (at, account) in script.accounts.iter().enumerate() {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        if let Some(name) = &account.state {
            state(name)?;
        }
        if account.id.is_empty() || !account.id.bytes().all(plain) {
            return Err(format!("{:?} is not the id of an account", account.id));
        }
        if script.accounts[..at].iter().any(|one| one.id == account.id) {
            return Err(format!("the account {:?} comes twice", account.id));
        }
    }
    if script.accounts.is_empty() {
        return Err("[[accounts]] is empty".to_owned());
    }
    let known = |chat: &Option<String>| match chat {
        Some(id) if !script.chats.iter().any(|chat| chat.id == *id) => {
            Err(format!("there is no chat {id:?} in [[chats]]"))
        }
        _ if script.chats.is_empty() => Err("[[chats]] is empty".to_owned()),
        _ => Ok(()),
    };
    let mut messages: Vec<&str> = Vec::new();
    let arriving = script.steps.iter().filter_map(|step| match step {
        Step::Arrives(line) => Some(line),
        _ => None,
    });
    for line in script.messages.iter().chain(arriving) {
        /// Those of files, but for the caption, which is the text.
        const FIELDS: [&str; 10] = [
            "name", "mime", "size", "seconds", "width", "height", "voice", "gif", "note",
            "waveform",
        ];
        if let Some(kind) = line.kind.plain() {
            super::sends::plain(kind, &Value::Object(line.content.clone()))
                .map_err(|error| format!("the message {:?}: {error}", line.id))?;
            continue;
        }
        let of_text = line.kind == MessageKind::Text;
        let odd = |field: &&String| of_text || !FIELDS.contains(&field.as_str());
        if let Some(field) = line.content.keys().find(odd) {
            return Err(format!(
                "the message {:?} cannot have {field:?} in `content`",
                line.id
            ));
        }
    }
    let there = script.messages.iter().map(|line| (&line.chat, &line.id));
    let coming = script.steps.iter().filter_map(|step| match step {
        Step::Arrives(line) => Some((&line.chat, &line.id)),
        Step::Send { chat, id, .. } => Some((chat, id)),
        _ => None,
    });
    for (chat, id) in there.chain(coming) {
        known(chat)?;
        if messages.contains(&id.as_str()) {
            return Err(format!("the message {id:?} comes twice"));
        }
        messages.push(id);
    }
    let said = script.steps.iter().filter_map(|step| match step {
        Step::Sound(said) => Some(said),
        _ => None,
    });
    super::calls::check(&script.files, &said.collect::<Vec<_>>())?;
    let mut calls: Vec<&str> = Vec::new();
    let of = |named: [bool; 3]| named.into_iter().filter(|named| *named).count();
    for step in &script.steps {
        let call = match step {
            Step::Call(is) => {
                known(&is.chat)?;
                calls.push(&is.id);
                continue;
            }
            Step::Click(Click { call, .. })
            | Step::Menu { call, .. }
            | Step::Record { call, .. }
            | Step::Band { call, .. }
            | Step::Spot { call, .. } => call.as_ref(),
            Step::Sound(Said { call, .. }) | Step::Strip(Strip { call, .. }) => Some(call),
            _ => None,
        };
        if let Some(call) = call
            && !calls.contains(&call.as_str())
        {
            return Err(format!("there is no call {call:?} before it"));
        }
        let (message, chat) = match step {
            Step::Click(Click {
                at: Some(Spot::CallBand),
                call,
                ..
            })
            | Step::Spot {
                at: Spot::CallBand,
                call,
                ..
            } => {
                if call.is_none() {
                    return Err("a call-band is of a call".to_owned());
                }
                continue;
            }
            Step::Click(Click {
                message,
                chat,
                call,
                at,
                ..
            }) => {
                let named = of([message.is_some(), chat.is_some(), call.is_some()]);
                if at.is_none() && named != 1 {
                    return Err("a click is on a message, a call or a chat".to_owned());
                }
                (message.as_ref(), chat)
            }
            Step::Menu {
                message,
                chat,
                call,
                ..
            } => {
                if of([message.is_some(), chat.is_some(), call.is_some()]) != 1 {
                    return Err("a menu is of a message, a call or a chat".to_owned());
                }
                (message.as_ref(), chat)
            }
            Step::Record {
                message,
                chat,
                call,
                ..
            } => {
                if of([message.is_some(), chat.is_some(), call.is_some()]) > 1 {
                    return Err("a record is of a message, a call or a chat".to_owned());
                }
                (message.as_ref(), chat)
            }
            Step::Band { message, call, .. } => {
                if message.is_some() == call.is_some() {
                    return Err("a band is of a message or of a call".to_owned());
                }
                (message.as_ref(), &None)
            }
            Step::Edit { message, .. }
            | Step::Changes { message, .. }
            | Step::Revokes { message }
            | Step::Deletes { message } => (Some(message), &None),
            Step::Clear { chat }
            | Step::Hides { chat, .. }
            | Step::Set { chat, .. }
            | Step::Press { chat, .. }
            | Step::Types { chat, .. }
            | Step::Mentions { chat, .. }
            | Step::Spot { chat, .. } => (None, chat),
            Step::Card(card) => (None, &card.chat),
            Step::Forward(Forward {
                from, messages: of, ..
            })
            | Step::Rows(Rows {
                from, messages: of, ..
            }) => {
                known(&Some(from.clone()))?;
                if let Some(id) = of.iter().find(|id| !messages.contains(&id.as_str())) {
                    return Err(format!("there is no message {id:?}"));
                }
                if let Step::Forward(forward) = step {
                    for chat in &forward.to {
                        known(&Some(chat.clone()))?;
                    }
                }
                continue;
            }
            Step::Unread(unread) => {
                known(&unread.chat)?;
                continue;
            }
            Step::Pace(paced) => {
                known(&Some(paced.chat.clone()))?;
                continue;
            }
            Step::Account(_)
            | Step::Dialog(_)
            | Step::Outgoing(_)
            | Step::Tickets(_)
            | Step::Paces(_)
            | Step::Arrives(_)
            | Step::Send { .. }
            | Step::Sent(_)
            | Step::Box(_)
            | Step::Locks(_)
            | Step::Copied(_)
            | Step::Fetched(_)
            | Step::Ran(_)
            | Step::Toasts(_)
            | Step::Restart(_)
            | Step::Passes(_)
            | Step::Call(_)
            | Step::Sound(_)
            | Step::Strip(_)
            | Step::File(_)
            | Step::Saves(_)
            | Step::Asks(_)
            | Step::Answered(_)
            | Step::HangsUp(_)
            | Step::Runs(_)
            | Step::Plugin(_)
            | Step::Setting { .. }
            | Step::Requests(_) => continue,
        };
        known(chat)?;
        if let Some(id) = message
            && !messages.contains(&id.as_str())
        {
            return Err(format!("there is no message {id:?}"));
        }
    }
    Ok(script)
}
