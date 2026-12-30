//! The file of `parlo plugin test`: who is there, and what happens in order.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Map, Value};

use super::super::types::ChatKind;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Script {
    /// What it shows, in a line.
    #[serde(default)]
    pub about: String,
    /// Of the app, from before the plugin is enabled.
    #[serde(default)]
    pub settings: Map<String, Value>,
    #[serde(default = "one_chat")]
    pub chats: Vec<ChatLine>,
    #[serde(default)]
    pub messages: Vec<MessageLine>,
    /// What the provider answers, in order.
    #[serde(default)]
    pub replies: Vec<Reply>,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ChatLine {
    pub id: String,
    #[serde(default = "direct")]
    pub kind: ChatKind,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub settings: Map<String, Value>,
}

fn direct() -> ChatKind {
    ChatKind::Direct
}

fn one_chat() -> Vec<ChatLine> {
    vec![ChatLine {
        id: "ana".to_owned(),
        kind: ChatKind::Direct,
        locked: false,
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
    #[serde(default)]
    pub text: String,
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
    #[serde(default)]
    pub chat: Option<String>,
    /// The place of a button that is in no menu: `composer-band`, `poll-band`,
    /// `settings-band` or `dialog`.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Restart {
    /// The plugin's instance traps.
    Trap,
    /// Parlo closes and opens again.
    Close,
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
    /// What was given back to the message box; empty after the next send.
    Box(String),
    /// What the plugin draws somewhere else, a line each.
    Spot {
        at: Spot,
        #[serde(default)]
        chat: Option<String>,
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
        message: String,
        lines: Vec<String>,
    },
    /// What the plugin has in the menu of a message or a chat.
    Menu {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        chat: Option<String>,
        items: Vec<String>,
    },
    /// What the plugin keeps; without `value`, that it keeps nothing there.
    Record {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        chat: Option<String>,
        key: String,
        #[serde(default)]
        value: Option<Value>,
    },
    /// How often the provider was asked so far.
    Requests(usize),
}

/// Reads a file. The error says where it is wrong.
pub fn read(path: &Path) -> Result<Script, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("cannot read it: {error}"))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<Script, String> {
    let script: Script =
        toml::from_str(text).map_err(|error| error.to_string().trim_end().to_owned())?;
    let known = |chat: &Option<String>| match chat {
        Some(id) if !script.chats.iter().any(|chat| chat.id == *id) => {
            Err(format!("there is no chat {id:?} in [[chats]]"))
        }
        _ if script.chats.is_empty() => Err("[[chats]] is empty".to_owned()),
        _ => Ok(()),
    };
    let mut messages: Vec<&str> = Vec::new();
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
    for step in &script.steps {
        let (message, chat) = match step {
            Step::Click(click) => {
                if click.at.is_none() && click.message.is_some() == click.chat.is_some() {
                    return Err("a click is on a message or on a chat".to_owned());
                }
                (click.message.as_ref(), &click.chat)
            }
            Step::Menu { message, chat, .. } => {
                if message.is_some() == chat.is_some() {
                    return Err("a menu is of a message or of a chat".to_owned());
                }
                (message.as_ref(), chat)
            }
            Step::Record { message, chat, .. } => {
                if message.is_some() && chat.is_some() {
                    return Err("a record is of a message or of a chat".to_owned());
                }
                (message.as_ref(), chat)
            }
            Step::Band { message, .. } => (Some(message), &None),
            Step::Edit { message, .. } => (Some(message), &None),
            Step::Clear { chat }
            | Step::Set { chat, .. }
            | Step::Press { chat, .. }
            | Step::Spot { chat, .. } => (None, chat),
            Step::Card(card) => (None, &card.chat),
            Step::Arrives(_)
            | Step::Send { .. }
            | Step::Sent(_)
            | Step::Box(_)
            | Step::Restart(_)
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
