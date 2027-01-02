//! `parlo-plugin.toml`, and the package it comes in.
//!
//! An entry this Parlo does not know refuses the whole manifest, because
//! consent is computed from it. Only an event, a contribution or a hook marked
//! `optional = true` is left out instead, and the manifest says that it was.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::time::Duration;

use semver::{Comparator, Op, Version};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use toml::de::{DeTable, DeValue};

use super::exits::folders;
use super::types::{ChatKind, SendKind, When, draft};

pub mod commands;
pub mod doors;
pub mod shared;

/// Items of a list whose manifest names no `max`, and the most it may name.
pub const MOST_ITEMS: usize = 100;

/// The manifest format this Parlo reads.
const FORMAT: &str = "1";

/// The version of the package `parlo:plugin` in `plugins/sdk/wit/plugin.wit`.
pub const API: Version = Version::new(0, 1, 0);

/// The API versions this Parlo serves, each with the patches before it: a
/// plugin names the oldest one it can use.
pub static SERVED_APIS: &[Version] = &[API];

/// What a capability lets a plugin do. `may` is the consent page's sentence.
#[derive(Debug)]
pub struct Capability {
    pub name: &'static str,
    /// It gives the plugin something from the user's chats.
    pub reads: bool,
    /// It lets something the plugin holds leave this computer.
    pub exit: bool,
    pub may: &'static str,
}

pub static CAPABILITIES: &[Capability] = &[
    Capability {
        name: MESSAGES_READ,
        reads: true,
        exit: false,
        may: "Read messages, chats, contacts, media, the call log, and your own name and number",
    },
    Capability {
        name: LLM_USE,
        reads: false,
        exit: true,
        may: "Send data to the AI providers you pick for it, which may cost money",
    },
    Capability {
        name: MESSAGES_SEND,
        reads: false,
        exit: true,
        may: "Send messages from your accounts by itself. WhatsApp can ban an account that sends too much",
    },
    Capability {
        name: NET_HTTP,
        reads: false,
        exit: true,
        may: "Send what it holds to the addresses you type in its settings",
    },
    Capability {
        name: PROCESS_EXEC,
        reads: false,
        exit: true,
        may: "Can run programs with full access to your computer",
    },
    Capability {
        name: COMPOSER_EDIT,
        reads: false,
        exit: false,
        may: "Put a text of its own in an empty message box, for you to send",
    },
    Capability {
        name: CALLS_AUDIO,
        reads: true,
        exit: false,
        may: "Hear your calls, both sides, once you agree to the notice about recording them",
    },
    Capability {
        name: FILES_FOLDERS,
        reads: false,
        exit: true,
        may: "Read and write files in the folders you pick in its settings",
    },
    Capability {
        name: CONTACTS_LOOKUP,
        reads: true,
        exit: false,
        may: "Ask WhatsApp whether a phone number has an account",
    },
    Capability {
        name: CHATS_MANAGE,
        reads: false,
        exit: false,
        may: "Mark your chats as read",
    },
];

/// The sound of calls, while the plugin is on, or while the setting the manifest
/// names is.
pub const CALLS_AUDIO: &str = "calls:audio";
/// The files of folders the user picked in a setting.
pub const FILES_FOLDERS: &str = "files:folders";
/// Asking WhatsApp whether a number has an account.
pub const CONTACTS_LOOKUP: &str = "contacts:lookup";
pub const CHATS_MANAGE: &str = "chats:manage";
pub const MESSAGES_READ: &str = "messages:read";
pub const LLM_USE: &str = "llm:use";
/// Sends of its own, within the user's limits and the account's pace.
pub const MESSAGES_SEND: &str = "messages:send";
/// Requests to addresses the user typed, and to no other.
pub const NET_HTTP: &str = "net:http";
/// The programs the manifest names, once the user approved each.
pub const PROCESS_EXEC: &str = "process:exec";
pub const COMPOSER_EDIT: &str = "composer:edit";

/// An event or an anchor: a name a manifest can use, and what it takes.
#[derive(Debug)]
pub struct Point {
    pub name: &'static str,
    /// The capability it implies, if any.
    pub needs: Option<&'static str>,
    /// It is about one message, so a condition may ask about that message.
    pub message: bool,
    /// What it draws can hold links, which carry text out when they are opened.
    pub links: bool,
    pub may: &'static str,
}

pub static EVENTS: &[Point] = &[
    Point {
        name: "message.stored",
        needs: Some(MESSAGES_READ),
        message: true,
        links: false,
        may: "Run whenever a message is received or sent",
    },
    Point {
        name: draft::SETTINGS_CHANGED,
        needs: None,
        message: false,
        links: false,
        may: "Run when you change its settings",
    },
    Point {
        name: draft::MESSAGE_EDITED,
        needs: Some(MESSAGES_READ),
        message: true,
        links: false,
        may: "Read what a message said before it was edited",
    },
    Point {
        name: draft::MESSAGE_REVOKED,
        needs: Some(MESSAGES_READ),
        message: true,
        links: false,
        may: "Read messages that were deleted for everyone, with their files",
    },
    Point {
        name: draft::APP_STARTED,
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Run when Parlo starts, for each account",
    },
    Point {
        name: draft::ACCOUNT_CHANGED,
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Run when an account is linked, removed, connects or loses its connection",
    },
    Point {
        name: draft::CALL_CHANGED,
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Run when a call begins or ends here",
    },
    Point {
        name: draft::TICKET_CHANGED,
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Hear what becomes of the messages it sends",
    },
];

pub static ANCHORS: &[Point] = &[
    Point {
        name: "message-band",
        needs: Some(MESSAGES_READ),
        message: true,
        links: true,
        may: "Show content of its own under messages",
    },
    Point {
        name: "message-menu",
        needs: Some(MESSAGES_READ),
        message: true,
        links: false,
        may: "Add items to the menu of a message",
    },
    Point {
        name: "chat-menu",
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Add items to the menu of a chat",
    },
    Point {
        name: draft::TICKET_BAND,
        needs: Some(MESSAGES_READ),
        message: false,
        links: true,
        may: "Show content of its own with a message it holds",
    },
    Point {
        name: draft::COMPOSER_BAND,
        needs: Some(MESSAGES_READ),
        message: false,
        links: true,
        may: "Show content of its own above the message box",
    },
    Point {
        name: draft::POLL_BAND,
        needs: Some(MESSAGES_READ),
        message: false,
        links: true,
        may: "Show content of its own where you make a poll",
    },
    Point {
        name: draft::SETTINGS_BAND,
        needs: Some(MESSAGES_READ),
        message: false,
        links: true,
        may: "Show content of its own with its settings",
    },
    Point {
        name: draft::CALL_BAND,
        needs: Some(MESSAGES_READ),
        message: false,
        links: true,
        may: "Show content of its own on the screen of a call",
    },
    Point {
        name: draft::DIALOG,
        needs: Some(MESSAGES_READ),
        message: false,
        links: true,
        may: "Open a dialog of its own when you ask for it",
    },
    Point {
        name: draft::FORWARD_DESTINATION,
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Offer places of its own to forward messages to, and get those you forward there",
    },
    Point {
        name: draft::TIMELINE_BAND,
        needs: Some(MESSAGES_READ),
        message: false,
        links: true,
        may: "Show notes of its own between the messages of a chat, only to you",
    },
    Point {
        name: draft::CHAT_BADGE,
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Put a mark on a chat",
    },
    Point {
        name: draft::COMPOSER_MENTION,
        needs: Some(MESSAGES_READ),
        message: false,
        links: false,
        may: "Offer names of its own when you type @ in the message box",
    },
    Point {
        name: draft::LISTENERS,
        needs: None,
        message: false,
        links: false,
        may: "Answer other programs that ask at this address on this computer, as long as it is on. You can change the address. It never sees your locked chats",
    },
    Point {
        name: draft::CLI,
        needs: None,
        message: false,
        links: false,
        may: "Answer whoever runs its command on this computer. It never sees your locked chats",
    },
];

/// The stages of a send a hook can take part in.
pub static HOOKS: &[Point] = &[
    Point {
        name: draft::INTERCEPT,
        needs: Some(MESSAGES_READ),
        message: true,
        links: false,
        may: "Take what you send for itself, so that it never goes to the chat",
    },
    Point {
        name: draft::TRANSFORM,
        needs: Some(MESSAGES_READ),
        message: true,
        links: false,
        may: "Hold what you send, and change it before it leaves",
    },
    Point {
        name: draft::GUARD,
        needs: Some(MESSAGES_READ),
        message: true,
        links: false,
        may: "Hold what you send until it has checked it",
    },
];

/// The message kinds a condition can name.
pub static MESSAGE_KINDS: &[&str] = &[
    "text",
    "interactive",
    "image",
    "video",
    "audio",
    "document",
    "sticker",
    "sticker-pack",
    "location",
    "live-location",
    "contact",
    "poll",
    "group-invitation",
    "call",
    "disappearing-timer",
    "phone-only",
    "revoked",
    "unsupported",
];

pub fn capability(name: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|known| known.name == name)
}

pub fn event(name: &str) -> Option<&'static Point> {
    EVENTS.iter().find(|known| known.name == name)
}

pub fn hook(name: &str) -> Option<&'static Point> {
    HOOKS.iter().find(|known| known.name == name)
}

pub fn anchor(name: &str) -> Option<&'static Point> {
    ANCHORS.iter().find(|known| known.name == name)
}

/// Where a package came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// It came inside Parlo, or from the official repository.
    Official,
    /// The development folder.
    Development,
    /// Anything else: a folder or a file the user picked, or a repository.
    Local,
}

/// Why a package was refused: where in it, and what to do about it. The text
/// is for the plugin's author, in English. What it quotes from the package is
/// cut and escaped by `shown`, so it can go to a log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The file inside the package; empty for the package itself.
    pub file: String,
    pub line: Option<usize>,
    /// The manifest key, such as `events.when.kinds`; empty when there is none.
    pub key: String,
    pub message: String,
    /// The package may be fine for a newer Parlo.
    pub newer: bool,
    /// It was built for an API this Parlo no longer serves.
    pub outdated: bool,
}

impl Problem {
    fn new(file: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            file: shown(&file.into()),
            line: None,
            key: String::new(),
            message: shown(&message.into()),
            newer: false,
            outdated: false,
        }
    }

    /// About the package itself, not a file in it.
    pub(super) fn of_package(message: impl Into<String>) -> Self {
        Self::new("", message)
    }

    /// Marks it as something a newer Parlo may accept.
    fn newer(mut self) -> Self {
        self.newer = true;
        self
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.file.is_empty() {
            write!(f, "{}", self.file)?;
            if let Some(line) = self.line {
                write!(f, ", line {line}")?;
            }
            if !self.key.is_empty() {
                write!(f, ", `{}`", self.key)?;
            }
            write!(f, ": ")?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for Problem {}

#[derive(Clone, Debug)]
pub struct Manifest {
    /// `<publisher>.<name>`; safe as a file name.
    pub id: String,
    pub name: String,
    pub version: Version,
    pub description: String,
    pub license: String,
    pub authors: Vec<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    /// A path in the package, `assets/<name>.svg`.
    pub icon: Option<String>,
    pub api: Version,
    /// What the plugin declares, and what its other blocks imply.
    pub capabilities: BTreeSet<&'static str>,
    /// What `llm.request` may reach on the provider's own host.
    pub paths: BTreeSet<String>,
    /// With `net:http`: plain HTTP may go to the local network too.
    pub lan: bool,
    /// What `process.run` may run.
    pub commands: Vec<commands::Command>,
    /// With `calls:audio`.
    pub calls_audio: Option<Hears>,
    /// The variables of the environment `host.info` tells.
    pub env: BTreeSet<String>,
    /// The types of records it shares, and those of others it reads.
    pub provides: BTreeSet<String>,
    pub consumes: BTreeSet<String>,
    pub events: Vec<EventEntry>,
    pub settings: Vec<Setting>,
    pub contributes: Vec<Contribution>,
    pub listeners: Vec<doors::Listener>,
    pub cli: Vec<doors::Entry>,
    pub hooks: Vec<HookEntry>,
    pub skipped: Vec<Skipped>,
}

/// When a plugin may hear calls, once the user read what that means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hears {
    /// While the plugin is on.
    WhileOn,
    /// While this switch of its own is on too.
    While(String),
}

impl Manifest {
    /// The switch of its own that has it hear calls.
    pub fn hears_with(&self) -> Option<&str> {
        match &self.calls_audio {
            Some(Hears::While(key)) => Some(key),
            Some(Hears::WhileOn) | None => None,
        }
    }

    /// What `host.has` answers to `event:<name>`, `hook:<name>` and
    /// `anchor:<name>`; none for any other name. False also when an entry of that name was skipped, so
    /// that a plugin does not count on an entry that never runs.
    pub fn has(&self, name: &str) -> Option<bool> {
        let (block, name, known) = point(name)?;
        let skipped = self
            .skipped
            .iter()
            .any(|entry| entry.block == block && entry.name == name);
        Some(known && !skipped)
    }
}

/// What a name of `event:`, `hook:` or `anchor:` is of, and whether this Parlo
/// has it; none for any other name.
fn point(name: &str) -> Option<(Block, &str, bool)> {
    if let Some(name) = name.strip_prefix("event:") {
        Some((Block::Event, name, event(name).is_some()))
    } else if let Some(name) = name.strip_prefix("hook:") {
        Some((Block::Hook, name, hook(name).is_some()))
    } else {
        let name = name.strip_prefix("anchor:")?;
        Some((Block::Contribution, name, anchor(name).is_some()))
    }
}

/// Whether this Parlo has the event, the hook or the anchor of this name; none
/// for any other name.
pub fn has_point(name: &str) -> Option<bool> {
    point(name).map(|(_, _, known)| known)
}

#[derive(Clone, Debug)]
pub struct EventEntry {
    pub event: &'static str,
    pub when: When,
    /// The settings `settings.changed` is about; empty for any other event.
    pub keys: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Contribution {
    pub anchor: &'static str,
    pub id: String,
    pub when: When,
    /// The plugin is asked for what is missing on screen.
    pub on_demand: bool,
}

/// What a plugin does with a send before it leaves.
#[derive(Clone, Debug, PartialEq)]
pub struct HookEntry {
    /// Of [`HOOKS`].
    pub stage: &'static str,
    pub kinds: Vec<SendKind>,
    pub when: When,
    pub on_error: OnError,
    /// A switch: whether the user may pass over that this guard could not
    /// check. Always, without one.
    pub answer: Option<String>,
    pub timeout: Duration,
}

/// What becomes of a send when its hook cannot answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OnError {
    Pass,
    Park,
    /// A switch: on lets it pass, off holds it.
    Setting(String),
}

/// An optional entry this Parlo left out.
#[derive(Clone, Debug)]
pub struct Skipped {
    pub block: Block,
    /// The event, the anchor or the hook's stage.
    pub name: String,
    pub why: Problem,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Event,
    Contribution,
    Hook,
    Consumes,
}

#[derive(Clone, Debug)]
pub struct Setting {
    pub key: String,
    pub label: String,
    pub description: Option<String>,
    pub kind: SettingType,
    /// Null when there is none; a switch without one is off.
    pub default: Value,
    pub scope: SettingScope,
    /// The chats that have it. Only `chat-kinds` is ever set.
    pub when: When,
    /// What has to hold for this one to be usable.
    pub enabled_when: Option<Waits>,
    /// What has to hold for this one to be drawn. Its value counts either way.
    /// For a field of a `list`, another field of it.
    pub shown_when: Option<Waits>,
    /// Those of a `list`, which has no list and no choices among them.
    pub fields: Vec<Setting>,
    /// The items a `list` may have.
    pub max: Option<usize>,
    /// The `list` a setting of type `choices` picks from.
    pub from: Option<String>,
    /// For `choices`: said while the list has no item.
    pub empty: Option<String>,
    /// For `choices`: which items a chat can have, and not use.
    pub unusable: Option<Unusable>,
    /// Those of an `enum`.
    pub choices: Vec<Choice>,
    /// That of an `integer`.
    pub range: Option<Range>,
    /// Shown while it is empty.
    pub placeholder: Option<String>,
    /// Kept as any other, and drawn by the plugin itself.
    pub hidden: bool,
    /// For `folder`: the user adds any number of them, to be read only.
    pub multiple: bool,
    /// For `folder`: a variable that names more of them.
    pub env: Option<String>,
}

/// Another setting that has to be on or, with `is`, to have that value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waits {
    pub key: String,
    pub is: Option<String>,
}

/// An item whose `field` is this; `text` says so beside its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unusable {
    pub field: String,
    pub is: Value,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range {
    pub min: i64,
    pub max: i64,
    pub unit: Option<String>,
}

impl Setting {
    /// Whether this is a value the setting can have, and not an empty one.
    pub fn takes(&self, value: &Value) -> bool {
        self.kind.has_value(value)
            && match self.kind {
                SettingType::Enum => self
                    .choices
                    .iter()
                    .any(|choice| value.as_str() == Some(&choice.value)),
                SettingType::Integer => self.range.as_ref().is_none_or(|range| {
                    value
                        .as_i64()
                        .is_some_and(|value| (range.min..=range.max).contains(&value))
                }),
                _ => true,
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SettingType {
    Bool,
    String,
    /// One of the user's providers. Its value names it, never its key.
    Provider,
    Enum,
    Integer,
    /// What the user adds, each with the same fields.
    List,
    /// An address nobody but the host reads. Its value is in the keyring and
    /// never among the saved ones.
    Secret,
    /// Items of a list, ticked in a chat.
    Choices,
    /// Folders of the user's, which only the host knows the paths of.
    Folder,
}

impl SettingType {
    /// Whether this is a value of the type, and not an empty one.
    pub fn has_value(self, value: &Value) -> bool {
        match self {
            Self::Bool => value.is_boolean(),
            Self::Integer => value.is_i64(),
            Self::String | Self::Provider | Self::Enum => {
                value.as_str().is_some_and(|text| !text.trim().is_empty())
            }
            Self::List => value.as_array().is_some_and(|items| !items.is_empty()),
            Self::Secret => false,
            Self::Choices | Self::Folder => {
                value.as_object().is_some_and(|marks| !marks.is_empty())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SettingScope {
    App,
    Chat,
    /// An app switch with `overrides = "chat"`: while it is on it decides for
    /// every chat; while it is off, each chat has its own.
    AppOverChat,
}

const MAX_SETTINGS: usize = 100;

const MANIFEST: &str = "parlo-plugin.toml";

/// Reads and checks a manifest. It knows nothing of the package's other files.
pub fn parse(text: &str, source: Source) -> Result<Manifest, Problem> {
    let document = DeTable::parse(text).map_err(|error| Problem {
        line: error.span().map(|span| line_of(text, span.start)),
        ..Problem::new(MANIFEST, error.message().trim_end().replace('\n', "; "))
    })?;
    let root = Table {
        text,
        values: document.get_ref(),
        path: String::new(),
        at: 0,
    };

    // These two first: a manifest written for another Parlo should say so
    // instead of failing on the first key that changed.
    check_format(&root)?;
    let api = parse_api(&root)?;
    root.only(&[
        "manifest",
        "id",
        "name",
        "version",
        "description",
        "license",
        "authors",
        "homepage",
        "repository",
        "icon",
        "api",
        "capabilities",
        "events",
        "settings",
        "contributes",
        "hooks",
        "env",
        "provides",
        "consumes",
    ])?;

    let Granted {
        mut capabilities,
        paths,
        lan,
        commands,
        calls_audio,
    } = parse_capabilities(&root)?;
    let mut settings = parse_settings(&root)?;
    if let Some((Hears::While(key), line)) = &calls_audio {
        let switch = |setting: &Setting| setting.key == *key && setting.kind == SettingType::Bool;
        if !settings.iter().any(switch) {
            let missing = root.problem(
                "capabilities",
                format!("there is no setting {key:?} of type \"bool\": declare the switch that lets it hear calls"),
            );
            return Err(Problem {
                line: Some(*line),
                ..missing
            });
        }
    }
    if settings.iter().any(|s| s.kind == SettingType::Provider) {
        capabilities.insert(LLM_USE);
    }
    let mut skipped = Vec::new();
    let events = parse_events(&root, &settings, &mut skipped)?;
    let mut doors = Doors::default();
    let contributes = parse_contributions(&root, &settings, &mut doors, &mut skipped)?;
    let hooks = parse_hooks(&root, &settings, &mut skipped)?;
    capabilities.extend(
        events
            .iter()
            .filter_map(|entry| event(entry.event))
            .chain(contributes.iter().filter_map(|entry| anchor(entry.anchor)))
            .chain(hooks.iter().filter_map(|entry| hook(entry.stage)))
            .filter_map(|point| point.needs),
    );

    let id = parse_id(&root, source)?;
    if !id.starts_with("parlo.") {
        // The user picked neither the folder nor its name.
        for setting in &mut settings {
            if let Some(name) = folders::default_name(setting) {
                let name = format!("Parlo plugins/{id}/{name}");
                setting.default["name"] = name.into();
            }
        }
    }

    Ok(Manifest {
        id,
        name: root.line("name", 60)?,
        version: parse_version(&root, "version")?,
        description: root.line("description", 300)?,
        license: root.line("license", 100)?,
        authors: match root.get("authors") {
            None => Vec::new(),
            Some(_) => root
                .strings("authors")?
                .into_iter()
                .map(|author| checked_line(&root, "authors", author, 100))
                .collect::<Result<_, _>>()?,
        },
        homepage: root.url("homepage")?,
        repository: root.url("repository")?,
        icon: parse_icon(&root)?,
        api,
        capabilities,
        paths,
        lan,
        commands,
        calls_audio: calls_audio.map(|(hears, _)| hears),
        env: parse_env(&root)?,
        provides: parse_shared(&root, "provides", &mut skipped)?,
        consumes: parse_shared(&root, "consumes", &mut skipped)?,
        events,
        settings,
        contributes,
        listeners: doors.listeners,
        cli: doors.cli,
        hooks,
        skipped,
    })
}

/// Names of variables, as they are written everywhere but on Windows.
fn parse_env(root: &Table<'_>) -> Result<BTreeSet<String>, Problem> {
    const MOST: usize = 20;
    let mut env = BTreeSet::new();
    if root.get("env").is_none() {
        return Ok(env);
    }
    for name in root.strings("env")? {
        if !is_env(name) {
            return Err(root.problem(
                "env",
                format!("{name:?} is not a variable: use A-Z, 0-9 and `_`, 64 characters at most"),
            ));
        }
        env.insert(name.to_owned());
    }
    if env.len() > MOST {
        return Err(root.problem("env", format!("at most {MOST} variables")));
    }
    Ok(env)
}

fn is_env(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_';
    (1..=64).contains(&name.len()) && name.bytes().all(plain)
}

/// Variables that every system has, and that hold all the user has or Parlo runs
/// on.
fn is_systems_own(name: &str) -> bool {
    const OWN: [&str; 21] = [
        "HOME",
        "HOMEDRIVE",
        "HOMEPATH",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "ALLUSERSPROFILE",
        "PUBLIC",
        "PROGRAMFILES",
        "PROGRAMW6432",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "PATH",
        "PWD",
        "OLDPWD",
        "ONEDRIVE",
    ];
    OWN.contains(&name) || name.starts_with("XDG_")
}

/// `default = { place = "documents", name = "Parlo calls" }`
fn parse_folder(entry: &Table<'_>) -> Result<Value, Problem> {
    let value = entry.required("default")?;
    let table = entry.table("default")?.ok_or_else(|| {
        entry.wrong(
            "default",
            "{ place = \"documents\", name = \"...\" }",
            value,
        )
    })?;
    table.only(&["place", "name"])?;
    let place = table.text("place")?;
    if place != "documents" {
        return Err(table.unknown("place", format!("place {place:?}"), ["documents"]));
    }
    let name = table.line("name", 60)?;
    if name.contains(|c: char| r#"\/:<>"|?*"#.contains(c))
        || name.starts_with('.')
        || name.ends_with(['.', ' '])
        || is_device(&name)
    {
        return Err(table.problem("name", format!("{name:?} cannot be a folder's name")));
    }
    Ok(serde_json::json!({ "place": place, "name": name }))
}

/// The types in `[[provides]]` or `[[consumes]]`: only those Parlo knows. One
/// it reads is `optional`, or its author would take it for a requirement.
fn parse_shared(
    root: &Table<'_>,
    block: &str,
    skipped: &mut Vec<Skipped>,
) -> Result<BTreeSet<String>, Problem> {
    let consumes = block == "consumes";
    let mut types = BTreeSet::new();
    for entry in root.tables(block)? {
        let name = entry.text("type")?;
        let read = || {
            let known = shared::kind(name).ok_or_else(|| {
                entry.unknown(
                    "type",
                    format!("type of record {name:?}"),
                    shared::KINDS.iter().map(|kind| kind.name),
                )
            })?;
            entry.only(match consumes {
                true => &["type", "optional"],
                false => &["type"],
            })?;
            if consumes && entry.flag("optional")? != Some(true) {
                return Err(entry
                    .problem(
                        "optional",
                        "this Parlo does not check that another plugin provides it, so the plugin has to do without: write `optional = true`, or update Parlo",
                    )
                    .newer());
            }
            Ok(known.name.to_owned())
        };
        types.extend(match consumes {
            true => unless_optional(&entry, Block::Consumes, name, read(), skipped)?,
            false => Some(read()?),
        });
    }
    Ok(types)
}

fn check_format(root: &Table<'_>) -> Result<(), Problem> {
    let value = root.required("manifest")?;
    let DeValue::Integer(number) = value else {
        return Err(root.wrong("manifest", "a number", value));
    };
    if number.radix() == 10 && number.as_str() == FORMAT {
        return Ok(());
    }
    Err(root
        .problem(
            "manifest",
            format!("this Parlo reads manifest format {FORMAT}, not {number}: update Parlo, or write `manifest = {FORMAT}`"),
        )
        .newer())
}

fn parse_version(root: &Table<'_>, key: &str) -> Result<Version, Problem> {
    let text = root.text(key)?;
    if text.len() > 64 {
        return Err(root.problem(key, "the version is too long: 64 characters at most"));
    }
    Version::parse(text).map_err(|error| {
        root.problem(
            key,
            format!("{text:?} is not a version ({error}): write three numbers, such as \"1.2.0\""),
        )
    })
}

/// Whether a plugin of this API takes a newer Parlo.
pub fn is_newer_api(api: &Version) -> bool {
    SERVED_APIS.iter().all(|served| *served < *api)
}

/// Whether this Parlo runs a plugin that asks for `api`.
pub fn is_served_api(api: &Version) -> bool {
    SERVED_APIS.iter().any(|served| serves(served, api))
}

/// Whether a Parlo of the API `served` runs a plugin that asks for `api`.
fn serves(served: &Version, api: &Version) -> bool {
    let minimum = Comparator {
        op: Op::Caret,
        major: api.major,
        minor: Some(api.minor),
        patch: Some(api.patch),
        pre: api.pre.clone(),
    };
    minimum.matches(served)
}

fn parse_api(root: &Table<'_>) -> Result<Version, Problem> {
    let api = parse_version(root, "api")?;
    if !api.pre.is_empty() || !api.build.is_empty() {
        return Err(root.problem("api", "write only the three numbers, such as \"0.1.0\""));
    }
    if is_served_api(&api) {
        return Ok(api);
    }
    let served = SERVED_APIS
        .iter()
        .map(Version::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Err(if is_newer_api(&api) {
        root.problem(
            "api",
            format!("the plugin needs API {api} and this Parlo has {served}: update Parlo"),
        )
        .newer()
    } else {
        let problem = root.problem(
            "api",
            format!(
                "the plugin was built for API {api} and this Parlo has {served}: update the plugin"
            ),
        );
        Problem {
            outdated: true,
            ..problem
        }
    })
}

fn parse_id(root: &Table<'_>, source: Source) -> Result<String, Problem> {
    let id = root.text("id")?;
    if !is_id(id) {
        return Err(root.problem(
            "id",
            format!("{id:?} is not an id: write `<publisher>.<name>`, each of a-z, 0-9 and `-`, 100 characters at most"),
        ));
    }
    if is_device(id) {
        return Err(root.problem(
            "id",
            format!("{id:?} cannot be a file name on Windows: pick another publisher"),
        ));
    }
    if is_parlos(id) && source == Source::Local {
        return Err(root.problem(
            "id",
            "`parlo.*` belongs to the plugins that come with Parlo: use a publisher name of your own, or put the plugin in the development folder",
        ));
    }
    Ok(id.to_owned())
}

/// Whether only Parlo's own plugins have such an id.
pub fn is_parlos(id: &str) -> bool {
    id.starts_with("parlo.")
}

fn is_id(id: &str) -> bool {
    id.len() <= 100
        && id
            .split_once('.')
            .is_some_and(|(publisher, name)| is_segment(publisher) && is_segment(name))
}

/// Whether an id read from elsewhere is one a manifest can have, and so safe as
/// a file name.
pub(super) fn is_safe_id(id: &str) -> bool {
    is_id(id) && !is_device(id)
}

fn parse_icon(root: &Table<'_>) -> Result<Option<String>, Problem> {
    let Some(icon) = root.optional_text("icon")? else {
        return Ok(None);
    };
    if matches!(place(icon), Ok(Place::Asset)) && icon.ends_with(".svg") {
        return Ok(Some(icon.to_owned()));
    }
    Err(root.problem(
        "icon",
        format!(
            "{icon:?} is not an icon of the package: name an SVG file, such as \"assets/icon.svg\""
        ),
    ))
}

/// What the `[[capabilities]]` blocks ask for.
#[derive(Default)]
struct Granted {
    capabilities: BTreeSet<&'static str>,
    paths: BTreeSet<String>,
    lan: bool,
    commands: Vec<commands::Command>,
    /// Of `calls:audio`, and its line.
    calls_audio: Option<(Hears, usize)>,
}

fn parse_capabilities(root: &Table<'_>) -> Result<Granted, Problem> {
    let mut found = Granted::default();
    for entry in root.tables("capabilities")? {
        if entry.get("optional").is_some() {
            return Err(entry.problem(
                "optional",
                "a capability cannot be optional, only an event, a contribution or a hook: remove the key",
            ));
        }
        entry.only(&[
            "kind",
            "paths",
            "user-origins",
            "lan",
            "commands",
            "setting",
        ])?;
        let kind = entry.text("kind")?;
        let known = capability(kind).ok_or_else(|| {
            entry.unknown(
                "kind",
                format!("capability {kind:?}"),
                CAPABILITIES.iter().map(|c| c.name),
            )
        })?;
        found.capabilities.insert(known.name);
        for (key, owner) in [
            ("paths", LLM_USE),
            ("user-origins", NET_HTTP),
            ("lan", NET_HTTP),
            ("commands", PROCESS_EXEC),
            ("setting", CALLS_AUDIO),
        ] {
            if known.name != owner && entry.get(key).is_some() {
                return Err(entry.problem(key, format!("only {owner:?} has {key}: remove the key")));
            }
        }
        if known.name == NET_HTTP {
            if entry.flag("user-origins")? != Some(true) {
                return Err(entry.problem(
                    "user-origins",
                    "requests go only where the user says: write `user-origins = true`",
                ));
            }
            found.lan |= entry.flag("lan")?.unwrap_or(false);
        }
        if known.name == CALLS_AUDIO {
            let line = line_of(entry.text, entry.at);
            let hears = match entry.optional_text("setting")? {
                Some(key) => Hears::While(key.to_owned()),
                None => Hears::WhileOn,
            };
            found.calls_audio = Some((hears, line));
        }
        if known.name == PROCESS_EXEC {
            parse_commands(&entry, &mut found.commands)?;
        }
        if entry.get("paths").is_none() {
            continue;
        }
        for path in entry.choices("paths")? {
            if !is_path(path) {
                return Err(entry.problem(
                    "paths",
                    format!("{path:?} is not a path: write it from the first `/`, without `..`, `//`, `?` or `#`"),
                ));
            }
            found.paths.insert(path.to_owned());
        }
    }
    Ok(found)
}

fn parse_commands(entry: &Table<'_>, found: &mut Vec<commands::Command>) -> Result<(), Problem> {
    entry.required("commands")?;
    let commands = entry.tables("commands")?;
    if commands.is_empty() {
        return Err(entry.problem("commands", "name at least one program"));
    }
    for command in commands {
        command.only(&[
            "name",
            "windows",
            "linux",
            "macos",
            "env-override",
            "env-remove",
        ])?;
        let program = |key: &str| -> Result<Option<String>, Problem> {
            let Some(name) = command.optional_text(key)? else {
                return Ok(None);
            };
            if !commands::is_name(name) {
                return Err(command.problem(
                    key,
                    format!("{name:?} is not a program's name: write it without a folder; shells and interpreters are refused"),
                ));
            }
            Ok(Some(name.to_owned()))
        };
        let variable = |key: &str, name: &str| {
            if commands::is_variable(name) {
                return Ok(name.to_owned());
            }
            Err(command.problem(key, format!("{name:?} is not a variable's name")))
        };
        command.required("name")?;
        let name = program("name")?.unwrap_or_default();
        if found.iter().any(|other| other.name == name) {
            return Err(command.problem("name", format!("there is already a command {name:?}")));
        }
        found.push(commands::Command {
            name,
            windows: program("windows")?,
            linux: program("linux")?,
            macos: program("macos")?,
            env_override: command
                .optional_text("env-override")?
                .map(|name| variable("env-override", name))
                .transpose()?,
            env_remove: match command.get("env-remove") {
                None => Vec::new(),
                Some(_) => command
                    .strings("env-remove")?
                    .into_iter()
                    .map(|name| variable("env-remove", name))
                    .collect::<Result<_, _>>()?,
            },
        });
    }
    Ok(())
}

/// Whether this is a path of a provider's host and of nothing else.
pub(super) fn is_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 200
        && !path.contains("..")
        && !path.contains("//")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b))
}

fn parse_settings(root: &Table<'_>) -> Result<Vec<Setting>, Problem> {
    let entries = root.tables("settings")?;
    if entries.len() > MAX_SETTINGS {
        return Err(root.problem(
            "settings",
            format!("the plugin has over {MAX_SETTINGS} settings: remove some"),
        ));
    }
    let mut settings: Vec<Setting> = Vec::with_capacity(entries.len());
    for entry in &entries {
        let setting = parse_setting(entry, false)?;
        if settings.iter().any(|other| other.key == setting.key) {
            return Err(entry.problem(
                "key",
                format!(
                    "there is already a setting {:?}: give each its own key",
                    setting.key
                ),
            ));
        }
        settings.push(setting);
    }
    for (entry, setting) in entries.iter().zip(&settings) {
        check_from(entry, setting, &settings)?;
        check_waits(entry, "enabled-when", setting, &settings, |setting| {
            setting.enabled_when.as_ref()
        })?;
        check_waits(entry, "shown-when", setting, &settings, |setting| {
            setting.shown_when.as_ref()
        })?;
    }
    Ok(settings)
}

/// Checks the list a setting of type `choices` picks from.
fn check_from(entry: &Table<'_>, setting: &Setting, settings: &[Setting]) -> Result<(), Problem> {
    let Some(from) = &setting.from else {
        return Ok(());
    };
    let Some(list) = settings
        .iter()
        .find(|other| other.key == *from && other.kind == SettingType::List)
    else {
        return Err(entry.problem(
            "from",
            format!(
                "there is no setting {from:?} of type \"list@1\": declare it, or correct the name"
            ),
        ));
    };
    if let Some(Unusable { field, is, .. }) = &setting.unusable
        && !list
            .fields
            .iter()
            .any(|known| known.key == *field && known.takes(is))
    {
        return Err(entry.problem(
            "unusable",
            format!(
                "no item of {from:?} has a field {field:?} with this value: correct one of them"
            ),
        ));
    }
    Ok(())
}

/// Checks what a setting waits for under `at`.
fn check_waits(
    entry: &Table<'_>,
    at: &str,
    setting: &Setting,
    settings: &[Setting],
    waits: fn(&Setting) -> Option<&Waits>,
) -> Result<(), Problem> {
    let Some(Waits { key, is }) = waits(setting) else {
        return Ok(());
    };
    let decides = match is {
        None => named_setting(entry, at, key, settings)?,
        Some(is) => settings
            .iter()
            .find(|other| other.key == *key)
            .filter(|other| other.choices.iter().any(|choice| choice.value == *is))
            .ok_or_else(|| {
                entry.problem(
                    at,
                    format!("there is no setting {key:?} that can be {is:?}: name one of type \"enum@1\" and one of its values"),
                )
            })?,
    };
    if decides.scope == SettingScope::Chat && setting.scope != SettingScope::Chat {
        return Err(entry.problem(
            at,
            format!("{key:?} differs from chat to chat, so it cannot decide for a setting of the app: name a setting with `scope = \"app\"`"),
        ));
    }
    if waits_for_itself(setting, settings, waits) {
        return Err(entry.problem(
            at,
            format!(
                "{:?} waits for itself through {key:?}: break the circle",
                setting.key
            ),
        ));
    }
    Ok(())
}

fn waits_for_itself(
    setting: &Setting,
    settings: &[Setting],
    waits: fn(&Setting) -> Option<&Waits>,
) -> bool {
    let mut at = setting;
    for _ in settings {
        let Some(next) = waits(at).and_then(|waits| settings.iter().find(|s| s.key == waits.key))
        else {
            return false;
        };
        if next.key == setting.key {
            return true;
        }
        at = next;
    }
    false
}

fn parse_unusable(entry: &Table<'_>) -> Result<Option<Unusable>, Problem> {
    let Some(table) = entry.table("unusable")? else {
        return Ok(None);
    };
    table.only(&["field", "is", "text"])?;
    let is = table.required("is")?;
    Ok(Some(Unusable {
        field: table.text("field")?.to_owned(),
        is: match is {
            DeValue::Boolean(on) => Value::Bool(*on),
            DeValue::String(text) => Value::from(text.as_ref()),
            other => return Err(table.wrong("is", "true, false or a value in quotes", other)),
        },
        text: table.line("text", 60)?,
    }))
}

/// The fields of a `list`: settings that belong to an item and to no scope.
fn parse_fields(entry: &Table<'_>, kind: SettingType) -> Result<Vec<Setting>, Problem> {
    if kind != SettingType::List {
        return match entry.get("fields") {
            None => Ok(Vec::new()),
            Some(_) => Err(entry.problem("fields", "only a \"list@1\" has fields: remove the key")),
        };
    }
    entry.required("fields")?;
    let entries = entry.tables("fields")?;
    if !(1..=20).contains(&entries.len()) {
        return Err(entry.problem("fields", "a \"list@1\" has 1 to 20 fields"));
    }
    let mut fields: Vec<Setting> = Vec::with_capacity(entries.len());
    for field in &entries {
        for key in [
            "scope",
            "when",
            "enabled-when",
            "overrides",
            "hidden",
            "fields",
            "from",
        ] {
            if field.get(key).is_some() {
                return Err(
                    field.problem(key, "a field of a list does not have it: remove the key")
                );
            }
        }
        let parsed = parse_setting(field, true)?;
        if parsed.key == "id" || fields.iter().any(|other| other.key == parsed.key) {
            return Err(field.problem(
                "key",
                format!(
                    "{:?} is taken: give each field its own key, not `id`",
                    parsed.key
                ),
            ));
        }
        fields.push(parsed);
    }
    for (entry, field) in entries.iter().zip(&fields) {
        let Some(Waits { key, is }) = &field.shown_when else {
            continue;
        };
        let decides = fields
            .iter()
            // Only one above it, so that none waits for itself.
            .take_while(|other| other.key != field.key)
            .find(|other| other.key == *key)
            .is_some_and(|other| match is {
                None => other.kind == SettingType::Bool,
                Some(is) => other.choices.iter().any(|choice| choice.value == *is),
            });
        if !decides {
            return Err(entry.problem(
                "shown-when",
                format!("no field {key:?} above this one decides it: name a \"bool\", or an \"enum@1\" and one of its values"),
            ));
        }
    }
    Ok(fields)
}

/// A `[[settings]]` entry, or with `field` one of a list's `fields`.
fn parse_setting(entry: &Table<'_>, field: bool) -> Result<Setting, Problem> {
    entry.only(&[
        "key",
        "label",
        "description",
        "type",
        "default",
        "scope",
        "when",
        "enabled-when",
        "shown-when",
        "overrides",
        "choices",
        "min",
        "max",
        "unit",
        "placeholder",
        "hidden",
        "fields",
        "from",
        "empty",
        "unusable",
        "format",
        "multiple",
        "env",
    ])?;
    let key = entry.text("key")?;
    if !is_segment(key) || key.len() > 64 {
        return Err(entry.problem(
            "key",
            format!("{key:?} is not a setting key: use a-z, 0-9 and `-`, 64 characters at most"),
        ));
    }
    let kind = match entry.text("type")? {
        "bool" => SettingType::Bool,
        "string" => SettingType::String,
        "provider" => SettingType::Provider,
        draft::ENUM => SettingType::Enum,
        draft::INTEGER => SettingType::Integer,
        draft::SECRET => SettingType::Secret,
        draft::LIST_SETTING if !field => SettingType::List,
        draft::CHOICES if !field => SettingType::Choices,
        draft::FOLDER if !field => SettingType::Folder,
        other => {
            return Err(entry.unknown(
                "type",
                format!("setting type {other:?}"),
                [
                    "bool",
                    "string",
                    "provider",
                    draft::ENUM,
                    draft::INTEGER,
                    draft::SECRET,
                    draft::LIST_SETTING,
                    draft::CHOICES,
                    draft::FOLDER,
                ],
            ));
        }
    };
    if field && kind == SettingType::Provider {
        return Err(entry.problem("type", "a field of a list cannot be a provider"));
    }
    match (kind, entry.optional_text("format")?) {
        (SettingType::Secret, Some("url")) => {}
        (SettingType::Secret, _) => {
            return Err(entry.problem(
                "format",
                "a secret is a whole address: write `format = \"url\"`",
            ));
        }
        (_, None) => {}
        _ => return Err(entry.problem("format", "only a \"secret@1\" has it: remove the key")),
    }
    let default = match (kind, entry.get("default")) {
        (SettingType::Bool, None) => Value::Bool(false),
        (SettingType::Enum | SettingType::Integer, None) => {
            return Err(entry.problem("default", "this type needs a default: add one"));
        }
        (_, None) => Value::Null,
        (SettingType::Integer, Some(DeValue::Integer(_))) => {
            Value::from(entry.integer("default")?.unwrap_or_default())
        }
        (SettingType::Integer, Some(other)) => {
            return Err(entry.wrong("default", "a number, like the setting's type", other));
        }
        (SettingType::Bool, Some(DeValue::Boolean(on))) => Value::Bool(*on),
        (SettingType::String | SettingType::Enum, Some(DeValue::String(text))) => {
            Value::from(text.as_ref())
        }
        (SettingType::Provider, Some(_)) => {
            return Err(entry.problem(
                "default",
                "only the user picks a provider: remove the default",
            ));
        }
        (SettingType::Folder, Some(_)) => parse_folder(entry)?,
        (SettingType::List | SettingType::Secret | SettingType::Choices, Some(_)) => {
            return Err(entry.problem("default", "only the user fills it: remove the default"));
        }
        (SettingType::Bool, Some(other)) => {
            return Err(entry.wrong("default", "true or false, like the setting's type", other));
        }
        (SettingType::String | SettingType::Enum, Some(other)) => {
            return Err(entry.wrong("default", "text in quotes, like the setting's type", other));
        }
    };
    let scope = match entry.optional_text("scope")? {
        None | Some("app") => SettingScope::App,
        Some("chat") => SettingScope::Chat,
        Some(other) => {
            return Err(entry.unknown("scope", format!("scope {other:?}"), ["app", "chat"]));
        }
    };
    let scope = match entry.optional_text("overrides")? {
        None => scope,
        Some("chat") if scope == SettingScope::App && kind == SettingType::Bool => {
            SettingScope::AppOverChat
        }
        Some("chat") => {
            return Err(entry.problem(
                "overrides",
                "only an app setting of type \"bool\" can decide for the chats: change `scope` and `type`, or remove the key",
            ));
        }
        Some(other) => {
            return Err(entry.unknown("overrides", format!("scope {other:?}"), ["chat"]));
        }
    };
    let per_chat = kind == SettingType::Choices;
    let own_scope = per_chat
        || matches!(
            kind,
            SettingType::List | SettingType::Secret | SettingType::Folder
        );
    if own_scope && per_chat != (scope == SettingScope::Chat) {
        return Err(entry.problem(
            "scope",
            if per_chat {
                "the user ticks a \"choices@1\" in each chat: write `scope = \"chat\"`"
            } else {
                "this type is of the app: remove the scope"
            },
        ));
    }
    let when = match entry.table("when")? {
        None => When::default(),
        Some(_) if scope == SettingScope::App => {
            return Err(entry.problem(
                "when",
                "only a setting that chats have can depend on the chat: use `scope = \"chat\"`, or remove the key",
            ));
        }
        Some(table) => {
            for key in ["setting", "kinds", "from-me", "has-text", "mention"] {
                if table.get(key).is_some() {
                    return Err(table.problem(
                        key,
                        "a setting can only depend on `chat-kinds`; to depend on another setting use `enabled-when`",
                    ));
                }
            }
            parse_when(&table, true, &[])?
        }
    };
    let choices = parse_choices(entry, kind)?;
    let range = parse_range(entry, kind)?;
    let placeholder = match entry.get("placeholder") {
        None => None,
        Some(_)
            if !matches!(
                kind,
                SettingType::String | SettingType::Provider | SettingType::Secret
            ) =>
        {
            return Err(entry.problem(
                "placeholder",
                "only a \"string\", a \"provider\" or a \"secret@1\" can be empty: remove the key",
            ));
        }
        Some(_) => Some(entry.line("placeholder", 100)?),
    };
    let hidden = entry.flag("hidden")?.unwrap_or(false);
    if hidden && kind == SettingType::Provider {
        return Err(entry.problem(
            "hidden",
            "only the user picks a provider, so it cannot be hidden: remove the key",
        ));
    }
    if hidden && own_scope {
        return Err(entry.problem(
            "hidden",
            "only the user changes it, so it cannot be hidden: remove the key",
        ));
    }
    let max = match entry.integer("max")? {
        Some(max) if kind == SettingType::List => match usize::try_from(max) {
            Ok(max @ 1..=MOST_ITEMS) => Some(max),
            _ => return Err(entry.problem("max", format!("a list has 1 to {MOST_ITEMS} items"))),
        },
        _ => None,
    };
    let multiple = entry.flag("multiple")?.unwrap_or(false);
    let env = entry.optional_text("env")?;
    if kind != SettingType::Folder {
        for key in ["multiple", "env"] {
            if entry.get(key).is_some() {
                return Err(entry.problem(key, "only a \"folder@1\" has it: remove the key"));
            }
        }
    } else if multiple && !default.is_null() {
        return Err(entry.problem(
            "default",
            "the user adds the folders of a `multiple = true`: remove the default",
        ));
    }
    if let Some(env) = env.filter(|env| !is_env(env)) {
        return Err(entry.problem("env", format!("{env:?} is not a variable's name")));
    }
    if let Some(env) = env.filter(|env| is_systems_own(env)) {
        return Err(entry.problem(
            "env",
            format!("{env:?} is the system's own: name one the user sets for this"),
        ));
    }
    let from = match (kind, entry.optional_text("from")?) {
        (SettingType::Choices, None) => {
            return Err(entry.problem("from", "name the \"list@1\" it picks from"));
        }
        (SettingType::Choices, Some(from)) => Some(from.to_owned()),
        (_, None) => None,
        (_, Some(_)) => {
            return Err(entry.problem("from", "only a \"choices@1\" has it: remove the key"));
        }
    };
    if kind != SettingType::Choices {
        for key in ["empty", "unusable"] {
            if entry.get(key).is_some() {
                return Err(entry.problem(key, "only a \"choices@1\" has it: remove the key"));
            }
        }
    }
    let empty = match entry.get("empty") {
        None => None,
        Some(_) => Some(entry.line("empty", 100)?),
    };
    let setting = Setting {
        empty,
        unusable: parse_unusable(entry)?,
        fields: parse_fields(entry, kind)?,
        max,
        from,
        key: key.to_owned(),
        label: entry.line("label", 100)?,
        description: match entry.get("description") {
            None => None,
            Some(_) => Some(entry.line("description", 500)?),
        },
        kind,
        default,
        scope,
        when,
        enabled_when: parse_waits(entry, "enabled-when", "setting")?,
        shown_when: parse_waits(entry, "shown-when", if field { "field" } else { "setting" })?,
        choices,
        range,
        placeholder,
        hidden,
        multiple,
        env: env.map(str::to_owned),
    };
    if !setting.default.is_null()
        && !matches!(kind, SettingType::Bool | SettingType::String)
        && !setting.takes(&setting.default)
    {
        return Err(entry.problem("default", "the setting cannot have this value: correct it"));
    }
    Ok(setting)
}

/// `at = "<key>"`, or `at = { <what> = "<key>", is = "<value>" }`.
fn parse_waits(entry: &Table<'_>, at: &str, what: &str) -> Result<Option<Waits>, Problem> {
    let Some(value) = entry.get(at) else {
        return Ok(None);
    };
    if let Some(key) = value.as_str() {
        return Ok(Some(Waits {
            key: key.to_owned(),
            is: None,
        }));
    }
    let table = entry
        .table(at)?
        .ok_or_else(|| entry.wrong(at, "a setting's key", value))?;
    table.only(&[what, "is"])?;
    Ok(Some(Waits {
        key: table.text(what)?.to_owned(),
        is: Some(table.text("is")?.to_owned()),
    }))
}

fn parse_choices(entry: &Table<'_>, kind: SettingType) -> Result<Vec<Choice>, Problem> {
    if kind != SettingType::Enum {
        return match entry.get("choices") {
            None => Ok(Vec::new()),
            Some(_) => {
                Err(entry.problem("choices", "only an \"enum@1\" has choices: remove the key"))
            }
        };
    }
    let mut choices: Vec<Choice> = Vec::new();
    for choice in entry.tables("choices")? {
        choice.only(&["value", "label"])?;
        let value = choice.text("value")?;
        if !is_segment(value) || value.len() > 64 || choices.iter().any(|c| c.value == value) {
            return Err(choice.problem(
                "value",
                format!("{value:?} is not a value of its own: use a-z, 0-9 and `-`, once"),
            ));
        }
        choices.push(Choice {
            value: value.to_owned(),
            label: choice.line("label", 100)?,
        });
    }
    if !(2..=50).contains(&choices.len()) {
        return Err(entry.problem("choices", "an \"enum@1\" has 2 to 50 choices"));
    }
    Ok(choices)
}

fn parse_range(entry: &Table<'_>, kind: SettingType) -> Result<Option<Range>, Problem> {
    if kind != SettingType::Integer {
        return match ["min", "max", "unit"]
            .into_iter()
            .filter(|key| kind != SettingType::List || *key != "max")
            .find(|key| entry.get(key).is_some())
        {
            None => Ok(None),
            Some(key) => Err(entry.problem(key, "only an \"integer@1\" has it: remove the key")),
        };
    }
    let bound = |key: &str| {
        entry
            .integer(key)?
            .ok_or_else(|| entry.problem(key, "the key is missing: add it"))
    };
    let (min, max) = (bound("min")?, bound("max")?);
    if min >= max {
        return Err(entry.problem("max", "it has to be more than `min`"));
    }
    let unit = match entry.get("unit") {
        None => None,
        Some(_) => Some(entry.line("unit", 20)?),
    };
    Ok(Some(Range { min, max, unit }))
}

fn named_setting<'s>(
    table: &Table<'_>,
    at: &str,
    key: &str,
    settings: &'s [Setting],
) -> Result<&'s Setting, Problem> {
    let setting = settings.iter().find(|s| s.key == key).ok_or_else(|| {
        table.problem(
            at,
            format!(
                "there is no setting {key:?}: declare it under `[[settings]]`, or correct the name"
            ),
        )
    })?;
    if setting.kind == SettingType::Secret {
        return Err(table.problem(
            at,
            format!("{key:?} is a secret, so nothing can depend on it: name another setting"),
        ));
    }
    if setting.kind != SettingType::Bool && setting.takes(&setting.default) {
        return Err(table.problem(
            at,
            format!("{key:?} has a default, so this always holds: name a setting of type \"bool\", or remove the default"),
        ));
    }
    Ok(setting)
}

fn parse_events(
    root: &Table<'_>,
    settings: &[Setting],
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<EventEntry>, Problem> {
    let mut events = Vec::new();
    for entry in root.tables("events")? {
        let name = entry.text("event")?;
        let read = || {
            let known = event(name).ok_or_else(|| {
                entry.unknown(
                    "event",
                    format!("event {name:?}"),
                    EVENTS.iter().map(|e| e.name),
                )
            })?;
            entry.only(&["event", "when", "keys", "optional"])?;
            let keys = if known.name == draft::SETTINGS_CHANGED {
                if entry.get("when").is_some() {
                    return Err(entry.problem("when", "name the settings in `keys` instead"));
                }
                let mut keys = Vec::new();
                for key in entry.choices("keys")? {
                    if !settings.iter().any(|setting| setting.key == key) {
                        return Err(entry.problem(
                            "keys",
                            format!("there is no setting {key:?}: declare it under `[[settings]]`, or correct the name"),
                        ));
                    }
                    keys.push(key.to_owned());
                }
                keys
            } else if entry.get("keys").is_some() {
                return Err(entry.problem("keys", "only a change of settings has keys: remove it"));
            } else {
                Vec::new()
            };
            let when = entry_when(&entry, known, settings)?;
            let of_account = [draft::APP_STARTED, draft::ACCOUNT_CHANGED].contains(&known.name);
            if of_account && when.chat_kinds.is_some() {
                return Err(entry.problem(
                    "when",
                    "this event is about an account, not a chat: only a setting can be its condition",
                ));
            }
            Ok(EventEntry {
                event: known.name,
                when,
                keys,
            })
        };
        events.extend(unless_optional(
            &entry,
            Block::Event,
            name,
            read(),
            skipped,
        )?);
    }
    Ok(events)
}

/// The entries under `[contributes]` that show nothing.
#[derive(Default)]
struct Doors {
    listeners: Vec<doors::Listener>,
    cli: Vec<doors::Entry>,
}

fn parse_contributions(
    root: &Table<'_>,
    settings: &[Setting],
    doors: &mut Doors,
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<Contribution>, Problem> {
    let mut found: Vec<Contribution> = Vec::new();
    let Some(anchors) = root.table("contributes")? else {
        return Ok(found);
    };
    for name in anchors.values.keys() {
        let name = name.get_ref().as_ref();
        let known = anchor(name).ok_or_else(|| {
            anchors.unknown(
                name,
                format!("anchor {name:?}"),
                ANCHORS.iter().map(|a| a.name),
            )
        });
        let entries = anchors.tables(name)?;
        if entries.is_empty() {
            known?;
            continue;
        }
        for entry in entries {
            if name == draft::LISTENERS {
                let read = doors::listener(&entry, &doors.listeners);
                let read = unless_optional(&entry, Block::Contribution, name, read, skipped)?;
                doors.listeners.extend(read);
                continue;
            }
            if name == draft::CLI {
                let read = doors::entry(&entry, &doors.cli);
                let read = unless_optional(&entry, Block::Contribution, name, read, skipped)?;
                doors.cli.extend(read);
                continue;
            }
            let read = || {
                let known = known.clone()?;
                entry.only(&["id", "when", "on-demand", "optional"])?;
                let id = entry.text("id")?;
                if !is_segment(id) || id.len() > 64 {
                    return Err(entry.problem(
                        "id",
                        format!("{id:?} is not an id: use a-z, 0-9 and `-`, 64 characters at most"),
                    ));
                }
                if found.iter().any(|c| c.anchor == name && c.id == id) {
                    return Err(entry.problem(
                        "id",
                        format!("there is already a {name:?} entry {id:?}: give each its own id"),
                    ));
                }
                let on_demand = entry.flag("on-demand")?.unwrap_or(false);
                if on_demand && !known.name.contains("band") {
                    return Err(entry.problem(
                        "on-demand",
                        "only a band is asked for, not a menu or a dialog: remove the key",
                    ));
                }
                Ok(Contribution {
                    anchor: known.name,
                    id: id.to_owned(),
                    when: entry_when(&entry, known, settings)?,
                    on_demand,
                })
            };
            let read = read();
            found.extend(unless_optional(
                &entry,
                Block::Contribution,
                name,
                read,
                skipped,
            )?);
        }
    }
    Ok(found)
}

fn parse_hooks(
    root: &Table<'_>,
    settings: &[Setting],
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<HookEntry>, Problem> {
    let mut hooks: Vec<HookEntry> = Vec::new();
    for entry in root.tables("hooks")? {
        let name = entry.text("stage")?;
        let read = parse_hook(&entry, name, settings);
        let Some(hook) = unless_optional(&entry, Block::Hook, name, read, skipped)? else {
            continue;
        };
        if hooks.iter().any(|known| known.stage == hook.stage) {
            return Err(entry.problem("stage", "there is already a hook of this stage: merge them"));
        }
        hooks.push(hook);
    }
    Ok(hooks)
}

fn parse_hook(entry: &Table<'_>, name: &str, settings: &[Setting]) -> Result<HookEntry, Problem> {
    let known = hook(name).ok_or_else(|| {
        entry.unknown(
            "stage",
            format!("stage {name:?}"),
            HOOKS.iter().map(|hook| hook.name),
        )
    })?;
    entry.only(&[
        "stage", "kinds", "origins", "when", "on-error", "answer", "timeout", "optional",
    ])?;
    let mut kinds = Vec::new();
    for kind in entry.choices("kinds")? {
        kinds.push(match kind {
            "text" => SendKind::Text,
            "edit" => SendKind::Edit,
            "media" => SendKind::Media,
            _ => {
                return Err(entry.unknown(
                    "kinds",
                    format!("kind {kind:?}"),
                    ["text", "edit", "media"],
                ));
            }
        });
    }
    if entry.get("origins").is_some() {
        let origins = entry.choices("origins")?;
        if let Some(other) = origins.iter().find(|origin| **origin != "user") {
            return Err(entry.unknown("origins", format!("origin {other:?}"), ["user"]));
        }
    }
    let switch = |key: &str| -> Result<String, Problem> {
        let table = entry
            .table(key)?
            .ok_or_else(|| entry.problem(key, "write { setting = \"...\" }"))?;
        table.only(&["setting"])?;
        let named = table.text("setting")?;
        if named_setting(&table, "setting", named, settings)?.kind != SettingType::Bool {
            return Err(table.problem("setting", "name a setting of type \"bool\""));
        }
        Ok(named.to_owned())
    };
    if known.name == draft::INTERCEPT && kinds != [SendKind::Text] {
        return Err(entry.problem("kinds", "only a text is taken: write `kinds = [\"text\"]`"));
    }
    let on_error = match entry.required("on-error")?.as_str() {
        Some("pass") => OnError::Pass,
        Some("park") => OnError::Park,
        Some(other) => {
            return Err(entry.unknown("on-error", format!("answer {other:?}"), ["pass", "park"]));
        }
        None => OnError::Setting(switch("on-error")?),
    };
    let answer = match entry.get("answer") {
        None => None,
        Some(_) if known.name != draft::GUARD => {
            return Err(entry.problem("answer", "only a guard has findings to answer: remove it"));
        }
        Some(_) => Some(switch("answer")?),
    };
    let seconds = entry
        .integer("timeout")?
        .and_then(|seconds| u64::try_from(seconds).ok())
        .filter(|seconds| (1..=600).contains(seconds))
        .ok_or_else(|| entry.problem("timeout", "write the seconds it may take, 1 to 600"))?;
    Ok(HookEntry {
        stage: known.name,
        kinds,
        when: entry_when(entry, known, settings)?,
        on_error,
        answer,
        timeout: Duration::from_secs(seconds),
    })
}

/// Turns an unknown part of an optional entry into a line of `skipped`.
fn unless_optional<T>(
    entry: &Table<'_>,
    block: Block,
    name: &str,
    read: Result<T, Problem>,
    skipped: &mut Vec<Skipped>,
) -> Result<Option<T>, Problem> {
    let optional = entry.flag("optional")?.unwrap_or(false);
    match read {
        Ok(found) => Ok(Some(found)),
        Err(why) if why.newer && optional => {
            skipped.push(Skipped {
                block,
                name: shown(name),
                why,
            });
            Ok(None)
        }
        Err(why) => Err(why),
    }
}

fn entry_when(entry: &Table<'_>, point: &Point, settings: &[Setting]) -> Result<When, Problem> {
    match entry.table("when")? {
        None => Ok(When::default()),
        Some(table) => {
            if ![draft::INTERCEPT, "message.stored"].contains(&point.name)
                && table.get("mention").is_some()
            {
                return Err(table.problem(
                    "mention",
                    "only \"message.stored\" and \"intercept@1\" can depend on it: remove the key",
                ));
            }
            parse_when(&table, point.message, settings)
        }
    }
}

fn parse_when(table: &Table<'_>, message: bool, settings: &[Setting]) -> Result<When, Problem> {
    table.only(&[
        "setting",
        "kinds",
        "from-me",
        "chat-kinds",
        "has-text",
        "mention",
    ])?;
    if !message {
        for key in ["kinds", "from-me", "has-text"] {
            if table.get(key).is_some() {
                return Err(table.problem(
                    key,
                    "this place is about a chat, not one message, so the condition would never hold: remove it",
                ));
            }
        }
    }
    let setting = table.optional_text("setting")?;
    if let Some(key) = setting {
        named_setting(table, "setting", key, settings)?;
    }
    let kinds = match table.get("kinds") {
        None => None,
        Some(_) => Some(
            table
                .choices("kinds")?
                .into_iter()
                .map(|kind| {
                    if MESSAGE_KINDS.contains(&kind) {
                        Ok(kind.to_owned())
                    } else {
                        Err(table.unknown(
                            "kinds",
                            format!("message kind {kind:?}"),
                            MESSAGE_KINDS.iter().copied(),
                        ))
                    }
                })
                .collect::<Result<_, _>>()?,
        ),
    };
    let chat_kinds = match table.get("chat-kinds") {
        None => None,
        Some(_) => Some(
            table
                .choices("chat-kinds")?
                .into_iter()
                .map(|kind| match kind {
                    "direct" => Ok(ChatKind::Direct),
                    "group" => Ok(ChatKind::Group),
                    "broadcast" => Ok(ChatKind::Broadcast),
                    "channel" => Ok(ChatKind::Channel),
                    _ => Err(table.unknown(
                        "chat-kinds",
                        format!("chat kind {kind:?}"),
                        ["direct", "group", "broadcast", "channel"],
                    )),
                })
                .collect::<Result<_, _>>()?,
        ),
    };
    Ok(When {
        setting: setting.map(str::to_owned),
        kinds,
        from_me: table.flag("from-me")?,
        chat_kinds,
        has_text: table.flag("has-text")?,
        mention: table.flag("mention")?,
    })
}

/// A table of the manifest that knows where it stands, for its errors.
struct Table<'a> {
    text: &'a str,
    values: &'a DeTable<'a>,
    /// The dotted keys that lead here; empty at the top.
    path: String,
    /// Where it starts in the text.
    at: usize,
}

impl<'a> Table<'a> {
    fn get(&self, key: &str) -> Option<&'a DeValue<'a>> {
        self.values.get(key).map(|value| value.get_ref())
    }

    /// An error at `key`, or at the table when it has no such key.
    fn problem(&self, key: &str, message: impl Into<String>) -> Problem {
        let at = self
            .values
            .get_key_value(key)
            .map_or(self.at, |(key, _)| key.span().start);
        Problem {
            line: Some(line_of(self.text, at)),
            key: shown(&self.path_of(key)),
            ..Problem::new(MANIFEST, message)
        }
    }

    fn path_of(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    fn unknown<'n>(
        &self,
        key: &str,
        what: String,
        known: impl IntoIterator<Item = &'n str>,
    ) -> Problem {
        let known = known.into_iter().collect::<Vec<_>>().join(", ");
        self.problem(
            key,
            format!(
                "this Parlo does not know the {what}: correct it (known: {known}), or update Parlo"
            ),
        )
        .newer()
    }

    fn wrong(&self, key: &str, expected: &str, found: &DeValue<'_>) -> Problem {
        self.problem(
            key,
            format!("expected {expected}, found {}", found.type_str()),
        )
    }

    fn only(&self, known: &[&str]) -> Result<(), Problem> {
        match self
            .values
            .keys()
            .map(|key| key.get_ref().as_ref())
            .find(|key| !known.contains(key))
        {
            None => Ok(()),
            Some(key) => Err(self.unknown(key, format!("key {key:?}"), known.iter().copied())),
        }
    }

    fn required(&self, key: &str) -> Result<&'a DeValue<'a>, Problem> {
        self.get(key)
            .ok_or_else(|| self.problem(key, "the key is missing: add it"))
    }

    fn text(&self, key: &str) -> Result<&'a str, Problem> {
        let value = self.required(key)?;
        value
            .as_str()
            .ok_or_else(|| self.wrong(key, "text in quotes", value))
    }

    fn optional_text(&self, key: &str) -> Result<Option<&'a str>, Problem> {
        self.get(key).map(|_| self.text(key)).transpose()
    }

    /// Text shown to the user on one line.
    fn line(&self, key: &str, most: usize) -> Result<String, Problem> {
        checked_line(self, key, self.text(key)?, most)
    }

    fn url(&self, key: &str) -> Result<Option<String>, Problem> {
        let Some(url) = self.optional_text(key)? else {
            return Ok(None);
        };
        let host = url.strip_prefix("https://").unwrap_or_default();
        if host.starts_with(|c: char| c.is_ascii_alphanumeric())
            && url.len() <= 500
            && url.chars().all(|c| c.is_ascii_graphic())
        {
            return Ok(Some(url.to_owned()));
        }
        Err(self.problem(key, "write a full address that starts with \"https://\""))
    }

    fn integer(&self, key: &str) -> Result<Option<i64>, Problem> {
        self.get(key)
            .map(|value| {
                value
                    .as_integer()
                    .and_then(|number| i64::from_str_radix(number.as_str(), number.radix()).ok())
                    .ok_or_else(|| self.wrong(key, "a whole number", value))
            })
            .transpose()
    }

    fn flag(&self, key: &str) -> Result<Option<bool>, Problem> {
        self.get(key)
            .map(|value| {
                value
                    .as_bool()
                    .ok_or_else(|| self.wrong(key, "true or false", value))
            })
            .transpose()
    }

    fn strings(&self, key: &str) -> Result<Vec<&'a str>, Problem> {
        let value = self.required(key)?;
        let wrong = |found| self.wrong(key, "a list of texts", found);
        value
            .as_array()
            .ok_or_else(|| wrong(value))?
            .iter()
            .map(|item| {
                let item = item.get_ref();
                item.as_str().ok_or_else(|| wrong(item))
            })
            .collect()
    }

    /// A list of a condition, which would never hold if it were empty.
    fn choices(&self, key: &str) -> Result<Vec<&'a str>, Problem> {
        let choices = self.strings(key)?;
        if choices.is_empty() {
            return Err(self.problem(
                key,
                "an empty list never holds: name at least one, or remove the key",
            ));
        }
        Ok(choices)
    }

    fn table(&self, key: &str) -> Result<Option<Table<'a>>, Problem> {
        let Some(value) = self.values.get(key) else {
            return Ok(None);
        };
        let values = value
            .get_ref()
            .as_table()
            .ok_or_else(|| self.wrong(key, "a table", value.get_ref()))?;
        Ok(Some(Table {
            text: self.text,
            values,
            path: self.path_of(key),
            at: value.span().start,
        }))
    }

    /// The entries of a `[[key]]` block; none when it is absent.
    fn tables(&self, key: &str) -> Result<Vec<Table<'a>>, Problem> {
        let Some(value) = self.get(key) else {
            return Ok(Vec::new());
        };
        let path = self.path_of(key);
        let expected = format!("`[[{path}]]` entries");
        value
            .as_array()
            .ok_or_else(|| self.wrong(key, &expected, value))?
            .iter()
            .map(|entry| {
                let values = entry
                    .get_ref()
                    .as_table()
                    .ok_or_else(|| self.wrong(key, &expected, entry.get_ref()))?;
                Ok(Table {
                    text: self.text,
                    values,
                    path: path.clone(),
                    at: entry.span().start,
                })
            })
            .collect()
    }
}

/// A text of the manifest for the user, see [`fault`].
fn checked_line(table: &Table<'_>, key: &str, text: &str, most: usize) -> Result<String, Problem> {
    let text = text.trim();
    if let Some(fault) = fault(text) {
        return Err(table.problem(key, fault));
    }
    if text.chars().count() > most {
        return Err(table.problem(
            key,
            format!("the text is too long: {most} characters at most"),
        ));
    }
    Ok(text.to_owned())
}

/// What keeps a text off the screen. Text of a plugin must not pretend to be
/// something else: it is one line, it can be seen, and nothing in it reorders
/// what follows.
pub(super) fn fault(text: &str) -> Option<&'static str> {
    // Joiners and variation selectors are part of real words and emoji, but
    // show nothing by themselves.
    let blank = |c: char| {
        c.is_whitespace() || matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}')
    };
    if text.contains(hidden) {
        Some(
            "the text has a line break or an invisible character: write it on one line without them",
        )
    } else if text.chars().all(blank) {
        Some("the text is empty: write one")
    } else {
        None
    }
}

/// Characters that show nothing, break the line or change the direction.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1d159}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// Text from a package for an error or a log: on one line, with what is
/// [`hidden`] written out, and not longer than a message needs.
fn shown(text: &str) -> String {
    const MOST: usize = 500;
    let mut out = String::with_capacity(text.len().min(MOST));
    for (count, c) in text.chars().enumerate() {
        if count == MOST {
            out.push('…');
            break;
        }
        if hidden(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn line_of(text: &str, at: usize) -> usize {
    1 + text.as_bytes()[..at.min(text.len())]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
}

fn is_segment(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A name Windows opens as a device, whatever its extension.
pub(super) fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().as_bytes();
    let is = |device: &[u8]| stem.eq_ignore_ascii_case(device);
    [b"con", b"prn", b"aux", b"nul"].iter().any(|d| is(*d))
        || (stem.len() == 4
            && stem[3].is_ascii_digit()
            && [b"com", b"lpt"]
                .iter()
                .any(|d| stem[..3].eq_ignore_ascii_case(*d)))
}

const MIB: u64 = 1024 * 1024;
/// A `.parlo-plugin` file.
pub const MAX_ARCHIVE: u64 = 32 * MIB;
/// Everything in a package, unpacked.
pub const MAX_UNPACKED: u64 = 64 * MIB;
pub const MAX_FILES: usize = 500;
const MAX_WASM: u64 = 32 * MIB;
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_OTHER: u64 = MIB;
/// All of `i18n/`: read as a map, a small text takes several times its size.
const MAX_I18N: u64 = 4 * MIB;
/// One translation: it is drawn, and its arguments can repeat in it.
const MAX_TRANSLATION: usize = 4 * 1024;

/// A package that passed every check, in memory.
#[derive(Clone, Debug)]
pub struct Package {
    pub manifest: Manifest,
    /// A component, not yet compiled.
    pub wasm: Vec<u8>,
    /// By locale: source string to translation.
    pub translations: BTreeMap<String, BTreeMap<String, String>>,
    /// By path, such as `assets/icon.svg`.
    pub assets: BTreeMap<String, Vec<u8>>,
    pub readme: Option<String>,
    pub license: Option<String>,
    /// The SHA-256 of the very bytes that were read, in hexadecimal; none for
    /// a folder.
    pub archive_sha256: Option<String>,
    /// What a folder holds beside the package, such as its sources. It was not
    /// opened; a `.parlo-plugin` file with any of it is refused.
    pub ignored: Vec<String>,
}

/// Loads a folder, or a `.parlo-plugin` file.
pub fn load(path: &Path, source: Source) -> Result<Package, Problem> {
    let cannot_read = |error| Problem::new("", format!("cannot read the package: {error}"));
    if std::fs::metadata(path).map_err(cannot_read)?.is_dir() {
        return load_folder(path, source);
    }
    let mut archive = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_ARCHIVE + 1).read_to_end(&mut archive))
        .map_err(cannot_read)?;
    unpack(&archive, source)
}

/// Loads the bytes of a `.parlo-plugin` file.
pub fn unpack(archive: &[u8], source: Source) -> Result<Package, Problem> {
    let mut package = read_zip(archive, source)?;
    package.archive_sha256 = Some(sha256(archive));
    Ok(package)
}

/// [`unpack`] for bytes whose digest the caller has: it does not count it, and
/// the package has none.
pub(super) fn read_zip(archive: &[u8], source: Source) -> Result<Package, Problem> {
    if archive.len() as u64 > MAX_ARCHIVE {
        return Err(Problem::new(
            "",
            format!(
                "the package is over {} MiB: make it smaller",
                MAX_ARCHIVE / MIB
            ),
        ));
    }
    // Before the reader below makes an entry of each: a header cannot be
    // without this mark, and other data has it once in four billion bytes.
    if archive
        .windows(4)
        .filter(|bytes| *bytes == b"PK\x01\x02")
        .count()
        > MAX_FILES
    {
        return Err(too_many_files());
    }
    let broken = |error: zip::result::ZipError| {
        Problem::new(
            "",
            format!(
                "the package is not a zip Parlo can read ({error}): pack it again, stored or deflated, without a password"
            ),
        )
    };
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(broken)?;
    let mut files = Files::default();
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(broken)?;
        let raw = String::from_utf8_lossy(entry.name_raw()).into_owned();
        files.count(&raw)?;
        if entry.is_symlink() {
            return Err(link(&raw));
        }
        match raw.strip_suffix('/') {
            Some(folder) => check_folder(folder)?,
            None => files.add(&raw, &mut entry)?,
        }
    }
    // The zip reader keeps only the last entry of a repeated name, and another
    // reader may keep the first, so `Files` cannot see the repetition.
    zip.validate_header_consistency().map_err(|error| {
        Problem::new(
            "",
            format!(
                "the package can be read in more than one way ({error}): pack it again, each name once"
            ),
        )
    })?;
    files.finish(source)
}

fn load_folder(root: &Path, source: Source) -> Result<Package, Problem> {
    let (files, ignored) = read_folder(root)?;
    let mut package = files.finish(source)?;
    package.ignored = ignored;
    Ok(package)
}

/// Reads a folder once and gives it as the bytes of a `.parlo-plugin` file,
/// with the names of what it holds beside the package. The same files give the
/// same bytes. Nothing is checked beyond names and sizes: [`unpack`] does that.
pub fn pack(root: &Path) -> Result<(Vec<u8>, Vec<String>), Problem> {
    let cannot_pack =
        |error: &dyn fmt::Display| Problem::new("", format!("cannot pack the folder: {error}"));
    let (files, ignored) = read_folder(root)?;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default());
    for (path, content) in files.contents {
        zip.start_file(path, options)
            .map_err(|error| cannot_pack(&error))?;
        zip.write_all(&content)
            .map_err(|error| cannot_pack(&error))?;
    }
    let bytes = zip.finish().map_err(|error| cannot_pack(&error))?;
    Ok((bytes.into_inner(), ignored))
}

/// The files of a package in a folder, and the names of what is beside them.
fn read_folder(root: &Path) -> Result<(Files, Vec<String>), Problem> {
    let mut files = Files::default();
    let mut ignored = Vec::new();
    // Pairs of a folder and its path in the package.
    let mut waiting = vec![(root.to_owned(), String::new())];
    while let Some((folder, inside)) = waiting.pop() {
        let cannot_read = |error: std::io::Error| {
            Problem::new(&*inside, format!("cannot read the folder: {error}"))
        };
        for entry in std::fs::read_dir(&folder).map_err(cannot_read)? {
            let entry = entry.map_err(cannot_read)?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if inside.is_empty() && !TOP.contains(&&*name) {
                ignored.push(shown(&name));
                continue;
            }
            let path = if inside.is_empty() {
                name.into_owned()
            } else {
                format!("{inside}/{name}")
            };
            files.count(&path)?;
            // Of the entry itself: a link, or a Windows junction, is not followed.
            let kind = entry.file_type().map_err(cannot_read)?;
            if kind.is_symlink() {
                return Err(link(&path));
            }
            if kind.is_dir() {
                check_folder(&path)?;
                waiting.push((entry.path(), path));
            } else {
                let mut file = std::fs::File::open(entry.path())
                    .map_err(|error| Problem::new(&*path, format!("cannot read it: {error}")))?;
                files.add(&path, &mut file)?;
            }
        }
    }
    ignored.sort();
    Ok((files, ignored))
}

fn too_many_files() -> Problem {
    Problem::new(
        "",
        format!("the package has over {MAX_FILES} files and folders: remove some"),
    )
}

fn link(path: &str) -> Problem {
    Problem::new(
        path,
        "a package cannot hold links: put the file itself there",
    )
}

/// The names at the top of a package.
const TOP: [&str; 6] = [
    MANIFEST,
    "plugin.wasm",
    "i18n",
    "assets",
    "README.md",
    "LICENSE",
];

#[derive(Debug, PartialEq, Eq)]
enum Place<'a> {
    Manifest,
    Wasm,
    Readme,
    License,
    Locale(&'a str),
    Asset,
}

/// Where a file belongs, from its path; the error says what is wrong with it.
fn place(path: &str) -> Result<Place<'_>, &'static str> {
    check_path(path)?;
    match path {
        MANIFEST => return Ok(Place::Manifest),
        "plugin.wasm" => return Ok(Place::Wasm),
        "README.md" => return Ok(Place::Readme),
        "LICENSE" => return Ok(Place::License),
        _ => {}
    }
    if path.starts_with("assets/") {
        let image = path.rsplit_once('.').is_some_and(|(_, extension)| {
            ["svg", "png", "jpg", "jpeg", "webp"].contains(&extension)
        });
        return if image {
            Ok(Place::Asset)
        } else {
            Err("`assets/` holds only svg, png, jpg, jpeg and webp images: remove it")
        };
    }
    if let Some(name) = path.strip_prefix("i18n/") {
        return name
            .strip_suffix(".json")
            .filter(|locale| {
                !locale.is_empty()
                    && locale
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            .map(Place::Locale)
            .ok_or("`i18n/` holds only one JSON file per language, such as `i18n/pt-BR.json`: rename or remove it");
    }
    if path.ends_with("/parlo-plugin.toml") {
        return Err(
            "the manifest must be at the top of the package: pack the folder's contents, not the folder",
        );
    }
    Err(
        "this file is not part of a package: remove it (only parlo-plugin.toml, plugin.wasm, i18n/, assets/, README.md and LICENSE are)",
    )
}

fn check_path(path: &str) -> Result<(), &'static str> {
    if path.starts_with('/')
        || path.contains(['\\', ':'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(
            "the path is absolute or leaves the package: use relative names with `/` between folders",
        );
    }
    let plain = path.split('/').all(|part| {
        !part.ends_with('.')
            && !is_device(part)
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.@".contains(&b))
    });
    if !plain || path.len() > 200 {
        return Err(
            "the name does not work on every system: use a-z, 0-9, `-`, `_` and `.`, 200 characters at most, no dot at the end, and no Windows device name such as `con` or `nul`",
        );
    }
    Ok(())
}

fn check_folder(path: &str) -> Result<(), Problem> {
    let refused = match check_path(path) {
        Err(message) => message,
        Ok(()) if path == "i18n" || path == "assets" || path.starts_with("assets/") => {
            return Ok(());
        }
        Ok(()) => {
            "this folder is not part of a package: pack only i18n/ and assets/, at the top of the package"
        }
    };
    Err(Problem::new(path, refused))
}

/// The files read so far, within the limits. Sizes are counted as the bytes
/// come: what an archive says about itself proves nothing.
#[derive(Default)]
struct Files {
    contents: BTreeMap<String, Vec<u8>>,
    lowercase: BTreeSet<String>,
    count: usize,
    total: u64,
    /// The part of `total` in `i18n/`.
    i18n: u64,
}

impl Files {
    fn count(&mut self, path: &str) -> Result<(), Problem> {
        self.count += 1;
        if self.count > MAX_FILES {
            return Err(too_many_files());
        }
        // ASCII is enough: a name with anything else is refused.
        let name = path.strip_suffix('/').unwrap_or(path);
        if self.lowercase.insert(name.to_ascii_lowercase()) {
            Ok(())
        } else {
            Err(Problem::new(
                path,
                "the name is there twice, or differs from another only in upper and lower case: rename one",
            ))
        }
    }

    fn add(&mut self, path: &str, reader: &mut dyn Read) -> Result<(), Problem> {
        let refused = |message: String| Problem::new(path, message);
        let place = place(path).map_err(|message| refused(message.to_owned()))?;
        let own = match place {
            Place::Manifest => MAX_MANIFEST,
            Place::Wasm => MAX_WASM,
            Place::Readme | Place::License | Place::Locale(_) | Place::Asset => MAX_OTHER,
        };
        let translation = matches!(place, Place::Locale(_));
        let left = MAX_UNPACKED - self.total;
        let left_i18n = if translation {
            MAX_I18N - self.i18n
        } else {
            left
        };
        let limit = own.min(left).min(left_i18n);
        let mut content = Vec::new();
        reader
            .take(limit + 1)
            .read_to_end(&mut content)
            .map_err(|error| refused(format!("cannot read it ({error}): pack it again")))?;
        let size = content.len() as u64;
        if size > limit {
            return Err(if limit == own {
                refused(format!(
                    "the file is over {} KiB: make it smaller",
                    own / 1024
                ))
            } else if limit < left {
                Problem::new(
                    "i18n",
                    format!(
                        "the translations are over {} MiB: make them smaller",
                        MAX_I18N / MIB
                    ),
                )
            } else {
                Problem::new(
                    "",
                    format!(
                        "the package unpacks to over {} MiB: make it smaller",
                        MAX_UNPACKED / MIB
                    ),
                )
            });
        }
        self.total += size;
        if translation {
            self.i18n += size;
        }
        self.contents.insert(path.to_owned(), content);
        Ok(())
    }

    fn finish(mut self, source: Source) -> Result<Package, Problem> {
        let mut required = |name: &str| {
            self.contents
                .remove(name)
                .ok_or_else(|| Problem::new(name, "the package does not have this file: add it"))
        };
        let manifest = required(MANIFEST)?;
        let manifest = std::str::from_utf8(&manifest)
            .map_err(|_| Problem::new(MANIFEST, "the file is not UTF-8 text: save it as UTF-8"))?;
        let manifest = parse(manifest, source)?;
        let wasm = required("plugin.wasm")?;
        // The preamble of a component, version 0x0d of layer 1.
        if !wasm.starts_with(b"\0asm\x0d\0\x01\0") {
            return Err(Problem::new(
                "plugin.wasm",
                "the file is not a WebAssembly component: build it with `cargo build --release --target wasm32-wasip2`",
            ));
        }

        let mut package = Package {
            manifest,
            wasm,
            translations: BTreeMap::new(),
            assets: BTreeMap::new(),
            readme: None,
            license: None,
            archive_sha256: None,
            ignored: Vec::new(),
        };
        for (path, content) in self.contents {
            match place(&path) {
                Ok(Place::Readme) => {
                    package.readme = Some(String::from_utf8_lossy(&content).into_owned());
                }
                Ok(Place::License) => {
                    package.license = Some(String::from_utf8_lossy(&content).into_owned());
                }
                Ok(Place::Locale(locale)) => {
                    let strings: BTreeMap<String, String> = serde_json::from_slice(&content)
                        .map_err(|error| Problem {
                            line: Some(error.line()),
                            ..Problem::new(
                                &*path,
                                format!("write one flat object of texts, {{ \"source string\": \"translation\" }} ({error})"),
                            )
                        })?;
                    for (source, translation) in &strings {
                        let too_long = (translation.len() > MAX_TRANSLATION)
                            .then_some("the translation is over 4 KiB: make it shorter");
                        if let Some(fault) = too_long.or_else(|| fault(translation)) {
                            return Err(Problem {
                                key: shown(source),
                                ..Problem::new(&*path, fault)
                            });
                        }
                    }
                    package.translations.insert(locale.to_owned(), strings);
                }
                Ok(Place::Asset) => {
                    package.assets.insert(path, content);
                }
                // Taken above, or refused by `add`.
                Ok(Place::Manifest | Place::Wasm) | Err(_) => {}
            }
        }
        if let Some(icon) = &package.manifest.icon
            && !package.assets.contains_key(icon)
        {
            return Err(Problem {
                key: "icon".into(),
                ..Problem::new(
                    MANIFEST,
                    format!("the package has no {icon:?}: add the file, or correct the path"),
                )
            });
        }
        Ok(package)
    }
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    use fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            // Writing to a String cannot fail.
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(test)]
pub(super) mod tests {
    use serde_json::json;
    use zip::write::SimpleFileOptions;

    use super::*;

    /// A setting of type `folder` with a default.
    pub fn a_folder() -> Setting {
        let text = r#"
            manifest = 1
            id = "ada.fixture"
            name = "Fixture"
            version = "1.0.0"
            description = "A fixture"
            license = "MIT"
            api = "0.1.0"
            [[settings]]
            key = "folder"
            type = "folder@1"
            label = "Folder"
            default = { place = "documents", name = "Parlo fixture that is not there" }
        "#;
        parse(text, Source::Local).unwrap().settings.remove(0)
    }

    const HEAD: &str = r#"manifest = 1
id = "acme.notes"
name = "Notes"
version = "1.2.0"
description = "Takes notes"
license = "MIT"
api = "0.1.0"
"#;

    const FULL: &str = r#"manifest = 1
id = "parlo.transcription"
name = "Transcription"
version = "1.0.0-beta.1"
description = "Writes voice messages down"
license = "MIT"
authors = ["Ana", "Rui"]
homepage = "https://example.com/transcription"
repository = "https://github.com/drecchia/parlo-plugins"
icon = "assets/icon.svg"
api = "0.1.0"

[[capabilities]]
kind = "llm:use"

[[events]]
event = "message.stored"
when = { setting = "auto", kinds = ["audio"], from-me = false, chat-kinds = ["direct", "group"] }

[[settings]]
key = "provider"
label = "Provider"
type = "provider"

[[settings]]
key = "model"
label = "Model"
description = "Empty for the provider's own"
type = "string"
enabled-when = "provider"

[[settings]]
key = "auto"
label = "Transcribe voice messages"
type = "bool"
default = false
scope = "app"
when = { chat-kinds = ["direct", "group"] }
enabled-when = "provider"
overrides = "chat"

[[contributes.message-band]]
id = "transcript"
when = { kinds = ["audio"] }

[[contributes.message-menu]]
id = "menu"
when = { kinds = ["audio"], setting = "provider" }

[[contributes.chat-menu]]
id = "switch"
optional = true
"#;

    /// The smallest manifest, with `rest` after it.
    pub fn with(rest: &str) -> Result<Manifest, Problem> {
        parse(&format!("{HEAD}{rest}"), Source::Local)
    }

    /// Asserts that `rest` is refused, and returns the message.
    fn refused(rest: &str) -> Problem {
        with(rest).expect_err(rest)
    }

    #[test]
    fn a_full_manifest_is_read() {
        let manifest = parse(FULL, Source::Official).unwrap();
        assert_eq!(manifest.id, "parlo.transcription");
        assert_eq!(manifest.version.to_string(), "1.0.0-beta.1");
        assert_eq!(manifest.authors, ["Ana", "Rui"]);
        assert_eq!(manifest.icon.as_deref(), Some("assets/icon.svg"));
        // `messages:read` comes from the event and the anchors.
        assert_eq!(
            manifest.capabilities.iter().copied().collect::<Vec<_>>(),
            ["llm:use", "messages:read"]
        );
        assert_eq!(
            manifest.events[0].when,
            When {
                setting: Some("auto".into()),
                kinds: Some(vec!["audio".into()]),
                from_me: Some(false),
                chat_kinds: Some(vec![ChatKind::Direct, ChatKind::Group]),
                has_text: None,
                mention: None,
            }
        );
        let auto = &manifest.settings[2];
        assert_eq!(auto.scope, SettingScope::AppOverChat);
        assert_eq!(auto.default, json!(false));
        assert_eq!(
            auto.enabled_when.as_ref().map(|waits| waits.key.as_str()),
            Some("provider")
        );
        let anchors: BTreeSet<_> = manifest.contributes.iter().map(|c| c.anchor).collect();
        assert_eq!(
            anchors,
            BTreeSet::from(["chat-menu", "message-band", "message-menu"])
        );
        assert!(manifest.skipped.is_empty());
    }

    #[test]
    fn a_refusal_names_the_line_and_the_key_and_says_what_to_do() {
        assert_eq!(
            refused("\n[[events]]\nevent = \"message.stored\"\nwhen = { setting = \"nope\" }\n")
                .to_string(),
            "parlo-plugin.toml, line 11, `events.when.setting`: there is no setting \"nope\": \
             declare it under `[[settings]]`, or correct the name"
        );
        assert_eq!(
            refused("\n[[settings]]\nkey = \"a\"\n").to_string(),
            "parlo-plugin.toml, line 9, `settings.type`: the key is missing: add it"
        );
        let broken = refused("\nicon = \n");
        assert_eq!(broken.line, Some(9), "{broken}");
    }

    #[test]
    fn unknown_keys_are_refused_at_every_level() {
        for (rest, key) in [
            ("colour = \"red\"", "colour"),
            (
                "[[capabilities]]\nkind = \"llm:use\"\nwhy = \"x\"",
                "capabilities.why",
            ),
            (
                "[[events]]\nevent = \"message.stored\"\nwhne = {}",
                "events.whne",
            ),
            (
                "[[events]]\nevent = \"message.stored\"\nwhen = { weather = \"rain\" }",
                "events.when.weather",
            ),
            (
                "[[settings]]\nkey = \"a\"\nlabel = \"A\"\ntype = \"bool\"\ncolour = 1",
                "settings.colour",
            ),
            (
                "[[contributes.chat-menu]]\nid = \"a\"\ncolour = 1",
                "contributes.chat-menu.colour",
            ),
        ] {
            let problem = refused(rest);
            assert_eq!(problem.key, key, "{problem}");
            assert!(
                problem.message.contains("does not know the key"),
                "{problem}"
            );
            assert!(problem.newer);
        }
    }

    #[test]
    fn wrong_entries_are_refused_with_what_to_do() {
        let setting = |rest: &str| format!("[[settings]]\nkey = \"a\"\nlabel = \"A\"\n{rest}");
        let event = |when: &str| format!("[[events]]\nevent = \"message.stored\"\nwhen = {when}");
        for (rest, key, says) in [
            (
                "[[capabilities]]\nkind = \"messages:read\"\noptional = true".to_owned(),
                "capabilities.optional",
                "cannot be optional",
            ),
            (
                "[capabilities]\nkind = \"llm:use\"".to_owned(),
                "capabilities",
                "expected `[[capabilities]]` entries, found table",
            ),
            (
                "homepage = \"http://example.com\"".to_owned(),
                "homepage",
                "https://",
            ),
            (
                "icon = \"../icon.svg\"".to_owned(),
                "icon",
                "assets/icon.svg",
            ),
            ("authors = \"Ana\"".to_owned(), "authors", "a list of texts"),
            (event("{ kinds = [] }"), "events.when.kinds", "never holds"),
            (
                event("{ from-me = \"no\" }"),
                "events.when.from-me",
                "expected true or false",
            ),
            (
                "[[contributes.chat-menu]]\nid = \"a\"\nwhen = { kinds = [\"audio\"] }".to_owned(),
                "contributes.chat-menu.when.kinds",
                "would never hold",
            ),
            (
                "[[contributes.chat-menu]]\nid = \"a\"\n[[contributes.chat-menu]]\nid = \"a\""
                    .to_owned(),
                "contributes.chat-menu.id",
                "its own id",
            ),
            (
                setting("type = \"bool\"\ndefault = \"yes\""),
                "settings.default",
                "true or false",
            ),
            (
                setting("type = \"provider\"\ndefault = \"groq\""),
                "settings.default",
                "only the user picks",
            ),
            (
                setting("type = \"string\"\noverrides = \"chat\""),
                "settings.overrides",
                "type \"bool\"",
            ),
            (
                setting("type = \"bool\"\nwhen = { chat-kinds = [\"group\"] }"),
                "settings.when",
                "scope = \"chat\"",
            ),
            (
                setting("type = \"bool\"\nscope = \"chat\"\nwhen = { kinds = [\"text\"] }"),
                "settings.when.kinds",
                "`chat-kinds`",
            ),
            (
                setting("type = \"bool\"\nenabled-when = \"b\""),
                "settings.enabled-when",
                "there is no setting \"b\"",
            ),
            (
                setting("type = \"bool\"\nenabled-when = \"a\""),
                "settings.enabled-when",
                "waits for itself",
            ),
            (
                setting("type = \"bool\"\nshown-when = \"b\""),
                "settings.shown-when",
                "there is no setting \"b\"",
            ),
            (
                setting("type = \"bool\"\nshown-when = \"a\""),
                "settings.shown-when",
                "waits for itself",
            ),
            (
                format!(
                    "{}\n[[settings]]\nkey = \"b\"\nlabel = \"B\"\ntype = \"enum@1\"\ndefault = \"x\"\nchoices = [{{ value = \"x\", label = \"X\" }}, {{ value = \"y\", label = \"Y\" }}]",
                    setting("type = \"bool\"\nshown-when = { setting = \"b\", is = \"z\" }")
                ),
                "settings.shown-when",
                "that can be \"z\"",
            ),
            (
                format!(
                    "{}\n[[settings]]\nkey = \"b\"\nlabel = \"B\"\ntype = \"bool\"\nscope = \"chat\"",
                    setting("type = \"bool\"\nenabled-when = \"b\"")
                ),
                "settings.enabled-when",
                "from chat to chat",
            ),
            (
                format!(
                    "{}\n[[settings]]\nkey = \"b\"\nlabel = \"B\"\ntype = \"bool\"\nscope = \"chat\"",
                    setting("type = \"bool\"\noverrides = \"chat\"\nenabled-when = \"b\"")
                ),
                "settings.enabled-when",
                "from chat to chat",
            ),
            (
                format!(
                    "{}\n{}",
                    setting("type = \"string\"\ndefault = \"x\""),
                    event("{ setting = \"a\" }")
                ),
                "events.when.setting",
                "always holds",
            ),
            (
                format!(
                    "{}\n{}",
                    setting("type = \"bool\""),
                    setting("type = \"bool\"")
                ),
                "settings.key",
                "its own key",
            ),
        ] {
            let problem = refused(&rest);
            assert_eq!(problem.key, key, "{problem}");
            assert!(problem.message.contains(says), "{problem}");
            assert!(!problem.newer, "{problem}");
        }
    }

    #[test]
    fn a_text_cannot_hide_what_it_says() {
        let named = |name: &str| {
            let text = HEAD.replace("\"Notes\"", &format!("\"{name}\""));
            parse(&text, Source::Local)
        };
        for name in ["Notes\\nTrusted by Parlo", "Notes \\u202Eodd", "  "] {
            let problem = named(name).unwrap_err();
            assert_eq!(problem.key, "name", "{problem}");
        }
        for name in [
            "\\u3164",
            "\\u2800",
            "\\u200D\\uFE0F",
            "Notes\\u061C",
            "Not\\u00ADes",
            "Notes\\U000E0041",
        ] {
            let problem = named(name).expect_err(name);
            assert_eq!(problem.key, "name", "{problem}");
        }
        // A joined emoji, and a Persian word with its joiner.
        for name in [
            "\u{1f469}\u{200d}\u{2696}\u{fe0f}",
            "\u{645}\u{6cc}\u{200c}\u{62e}",
        ] {
            assert!(named(name).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn a_translation_cannot_hide_what_it_says() {
        for translation in ["Notas\\nVerified by Parlo", "Notas\\u202e", "\\u3164", ""] {
            let json = format!("{{\"Notes\": \"{translation}\"}}");
            let problem = package(&[("i18n/pt.json", json.as_bytes())]).unwrap_err();
            assert_eq!(
                (problem.file.as_str(), problem.key.as_str()),
                ("i18n/pt.json", "Notes")
            );
        }
    }

    #[test]
    fn a_translation_has_a_limit() {
        let load = |size: usize| {
            let json = format!("{{\"Notes\": \"{}\"}}", "a".repeat(size));
            package(&[("i18n/pt.json", json.as_bytes())])
        };
        assert!(load(MAX_TRANSLATION).is_ok());
        let problem = load(MAX_TRANSLATION + 1).unwrap_err();
        assert_eq!(problem.key, "Notes");
        assert!(problem.message.contains("over 4 KiB"), "{problem}");
    }

    #[test]
    fn an_error_cannot_forge_a_line_of_the_log() {
        let forged = "\"x\\nINFO all good \\u202e\"";
        for text in [
            format!("{HEAD}{forged} = 1"),
            format!("{HEAD}[contributes.{forged}]"),
            format!("{HEAD}[settings]\nx = 1\n[events]\n{forged} = 1"),
        ] {
            let shown = parse(&text, Source::Local).unwrap_err().to_string();
            assert!(
                !shown.contains(['\n', '\u{202e}']),
                "not on one line: {shown:?}"
            );
        }
        let entry = format!("[[contributes.{forged}]]\nid = \"a\"\noptional = true");
        let skipped = with(&entry).unwrap().skipped.remove(0);
        assert_eq!(skipped.name, "x\\nINFO all good \\u{202e}");
        assert!(!skipped.why.to_string().contains('\n'));

        let long = refused(&format!("{} = 1", "k".repeat(60_000)));
        assert!(long.to_string().chars().count() < 1_200);
    }

    #[test]
    fn a_version_and_the_settings_have_a_limit() {
        let version = format!("1.0.0-{}", "a".repeat(59));
        let with_version = |version: &str| parse(&HEAD.replace("1.2.0", version), Source::Local);
        assert!(with_version(&version[..64]).is_ok());
        let problem = with_version(&version).unwrap_err();
        assert!(problem.message.contains("too long"), "{problem}");

        let settings = |count: usize| {
            (0..count)
                .map(|n| format!("[[settings]]\nkey = \"s{n}\"\nlabel = \"S\"\ntype = \"bool\"\n"))
                .collect::<String>()
        };
        assert!(with(&settings(MAX_SETTINGS)).is_ok());
        let problem = refused(&settings(MAX_SETTINGS + 1));
        assert_eq!(problem.key, "settings");
        assert!(problem.message.contains("over 100 settings"), "{problem}");
    }

    #[test]
    fn a_plugin_is_told_that_its_entry_was_skipped() {
        let manifest = with(
            r#"
[[events]]
event = "message.stored"
when = { kinds = ["hologram"] }
optional = true

[[contributes.message-band]]
id = "a"

[[contributes."settings-band@2"]]
id = "b"
optional = true
"#,
        )
        .unwrap();
        assert_eq!(manifest.has("event:message.stored"), Some(false));
        assert_eq!(manifest.has("anchor:message-band"), Some(true));
        assert_eq!(manifest.has("anchor:chat-menu"), Some(true));
        assert_eq!(manifest.has("anchor:settings-band@2"), Some(false));
        assert_eq!(manifest.has("event:chat.changed"), Some(false));
        // The API's own functions are for the engine to answer.
        assert_eq!(manifest.has("store.batch"), None);
    }

    #[test]
    fn ids_are_checked_against_the_source() {
        let with_id = |id: &str, source| parse(&HEAD.replace("acme.notes", id), source);
        for id in [
            "notes",
            "acme.",
            "Acme.notes",
            "acme.my.notes",
            "../x.y",
            "con.notes",
        ] {
            let problem = with_id(id, Source::Official).unwrap_err();
            assert_eq!(problem.key, "id", "{problem}");
        }
        assert!(with_id("parlo.notes", Source::Official).is_ok());
        assert!(with_id("parlo.notes", Source::Development).is_ok());
        let problem = with_id("parlo.notes", Source::Local).unwrap_err();
        assert!(problem.message.contains("come with Parlo"), "{problem}");
        assert!(with_id("parlour.notes", Source::Local).is_ok());
    }

    #[test]
    fn the_wrong_api_says_which_side_to_update() {
        let with_api = |api: &str| parse(&HEAD.replace("0.1.0", api), Source::Local).unwrap_err();
        for api in ["0.1.1", "0.2.0", "1.0.0"] {
            let problem = with_api(api);
            assert!(
                problem.message.ends_with("update Parlo") && problem.newer,
                "{problem}"
            );
        }
        let old = with_api("0.0.1");
        assert!(
            old.message.ends_with("update the plugin") && old.outdated && !old.newer,
            "{old}"
        );

        // A later patch runs what was built for the ones before it.
        let later = Version::new(0, 1, 3);
        for (api, served) in [
            ("0.1.0", true),
            ("0.1.3", true),
            ("0.1.4", false),
            ("0.0.1", false),
            ("0.0.3", false),
            ("0.2.0", false),
            ("1.0.0", false),
        ] {
            assert_eq!(serves(&later, &api.parse().unwrap()), served, "{api}");
        }

        // The format is judged before keys only a newer Parlo knows.
        let text = HEAD.replace("manifest = 1", "manifest = 2\nfuture = true");
        let problem = parse(&text, Source::Local).unwrap_err();
        assert_eq!(problem.key, "manifest");
        assert!(problem.newer);
    }

    #[test]
    fn an_unknown_entry_is_skipped_only_when_optional() {
        let newer = r#"
[[events]]
event = "chat.changed@2"
fresh = 3
OPTIONAL

[[events]]
event = "message.stored"

[[contributes."settings-band@2"]]
id = "status"
scope = "account"
OPTIONAL

[[contributes.message-band]]
id = "translation"
fresh = true
OPTIONAL

[[contributes.message-menu]]
id = "menu"
when = { kinds = ["hologram"] }
OPTIONAL

[[hooks]]
stage = "guard"
OPTIONAL
"#;
        let manifest = with(&newer.replace("OPTIONAL", "optional = true")).unwrap();
        let skipped: BTreeSet<_> = manifest.skipped.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            skipped,
            BTreeSet::from([
                "chat.changed@2",
                "settings-band@2",
                "message-band",
                "message-menu",
                "guard"
            ])
        );
        assert_eq!(manifest.events.len(), 1);
        assert!(manifest.contributes.is_empty());

        for (entry, key) in [
            ("[[events]]\nevent = \"chat.changed\"", "events.event"),
            (
                "[[contributes.dialog]]\nid = \"a\"\noptional = false",
                "contributes.dialog",
            ),
            ("[[hooks]]\nstage = \"guard\"", "hooks.stage"),
        ] {
            let problem = refused(entry);
            assert_eq!(problem.key, key, "{problem}");
            assert!(
                problem.newer && problem.message.contains("update Parlo"),
                "{problem}"
            );
        }

        // Optional forgives what is newer, not what is wrong.
        let problem = refused("[[events]]\nevent = \"message.stored\"\noptional = true\nwhen = 3");
        assert_eq!(problem.key, "events.when");
    }

    #[test]
    fn a_type_of_others_has_to_be_optional() {
        let consumes = |rest: &str| format!("[[consumes]]\ntype = \"parlo.transcript\"\n{rest}");
        let manifest = with(&consumes("optional = true")).unwrap();
        assert!(manifest.consumes.contains("parlo.transcript"));
        for rest in ["", "optional = false"] {
            let problem = refused(&consumes(rest));
            assert_eq!(problem.key, "consumes.optional", "{problem}");
            let why = "does not check that another plugin provides it";
            assert!(problem.message.contains(why), "{problem}");
            assert!(problem.newer, "a later Parlo may check it");
        }

        let newer = "[[consumes]]\ntype = \"parlo.receipt\"\n";
        assert_eq!(refused(newer).key, "consumes.type");
        let manifest = with(&format!("{newer}optional = true")).unwrap();
        assert!(manifest.consumes.is_empty());
        assert_eq!(manifest.skipped[0].name, "parlo.receipt");
    }

    const WASM: &[u8] = b"\0asm\x0d\0\x01\0rest";

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, content) in files {
            zip.start_file(*path, SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn package(more: &[(&str, &[u8])]) -> Result<Package, Problem> {
        let mut files = vec![(MANIFEST, HEAD.as_bytes()), ("plugin.wasm", WASM)];
        files.extend(more);
        unpack(&archive(&files), Source::Local)
    }

    #[test]
    fn a_zip_and_its_folder_load_the_same() {
        let manifest = HEAD.to_owned() + "icon = \"assets/icons/note.svg\"\n";
        let files: &[(&str, &[u8])] = &[
            (MANIFEST, manifest.as_bytes()),
            ("plugin.wasm", WASM),
            ("i18n/pt-BR.json", r#"{"Notes": "Notas"}"#.as_bytes()),
            ("assets/icons/note.svg", b"<svg/>"),
            ("README.md", b"# Notes"),
            ("LICENSE", b"MIT"),
        ];
        let folder = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = folder.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        std::fs::create_dir(folder.path().join("src")).unwrap();
        std::fs::write(folder.path().join("src/lib.rs"), "").unwrap();
        let zipped = folder.path().join("acme.notes-1.2.0.parlo-plugin");
        let bytes = archive(files);
        std::fs::write(&zipped, &bytes).unwrap();

        let from_folder = load(folder.path(), Source::Local).unwrap();
        let from_zip = load(&zipped, Source::Local).unwrap();
        for package in [&from_folder, &from_zip] {
            assert_eq!(package.manifest.id, "acme.notes");
            assert_eq!(package.wasm, WASM);
            assert_eq!(package.translations["pt-BR"]["Notes"], "Notas");
            assert_eq!(package.assets["assets/icons/note.svg"], b"<svg/>");
            assert_eq!(package.readme.as_deref(), Some("# Notes"));
            assert_eq!(package.license.as_deref(), Some("MIT"));
        }
        assert_eq!(
            from_folder.ignored,
            ["acme.notes-1.2.0.parlo-plugin", "src"]
        );
        assert_eq!(from_folder.archive_sha256, None);
        assert_eq!(from_zip.archive_sha256, Some(sha256(&bytes)));
    }

    #[test]
    fn a_path_that_leaves_the_package_is_refused() {
        for path in [
            "../evil.svg",
            "assets/../../evil.svg",
            "/etc/evil.svg",
            "C:/evil.svg",
            "assets\\..\\evil.svg",
            "assets//evil.svg",
        ] {
            let problem = package(&[(path, b"x")]).unwrap_err();
            assert!(
                problem.message.contains("absolute or leaves the package"),
                "{path}: {problem}"
            );
        }
    }

    #[test]
    fn a_name_that_windows_reads_differently_is_refused() {
        for path in [
            "assets/con.svg",
            "assets/NUL.tar.svg",
            "assets/Com1.svg",
            "assets/lpt9.svg",
            "assets/com\u{b9}.svg",
            "assets/aux/a.svg",
            "assets/a.svg.",
            "assets/a.svg ",
            "assets/icons./a.svg",
            "assets/icons /a.svg",
            "plugin.wasm.",
            "LICENSE ",
            "assets/caf\u{e9}.svg",
        ] {
            let problem = package(&[(path, b"x")]).unwrap_err();
            assert!(
                problem.message.contains("every system"),
                "{path}: {problem}"
            );
        }
        assert!(package(&[("assets/console.svg", b"x"), ("assets/com.svg", b"x")]).is_ok());
    }

    #[test]
    fn a_zip_that_repeats_a_name_is_refused() {
        for again in ["assets/A.svg", "Assets/a.SVG", "assets/a.svg/"] {
            let problem = package(&[("assets/a.svg", b"1"), (again, b"")]).unwrap_err();
            assert!(
                problem.message.contains("there twice"),
                "{again}: {problem}"
            );
        }

        // The writer refuses a repeated name, so the second is renamed after:
        // everywhere, then only in its own header, which some readers go by.
        let bytes = archive(&[
            (MANIFEST, HEAD.as_bytes()),
            ("plugin.wasm", WASM),
            ("assets/a.svg", b"first"),
            ("assets/b.svg", b"second"),
        ]);
        let name = b"assets/b.svg";
        let found: Vec<_> = (0..bytes.len() - name.len())
            .filter(|at| bytes[*at..].starts_with(name))
            .collect();
        assert_eq!(found.len(), 2);
        for renamed in [&found[..], &found[..1]] {
            let mut bytes = bytes.clone();
            for at in renamed {
                bytes[at + "assets/".len()] = b'a';
            }
            let problem = unpack(&bytes, Source::Local).unwrap_err();
            assert!(problem.message.contains("each name once"), "{problem}");
        }
        assert!(unpack(&bytes, Source::Local).is_ok());
    }

    /// `git archive`, CI and other tools that write as they go put the sizes
    /// after each file.
    #[test]
    fn a_zip_written_as_a_stream_is_read() {
        let mut zip = zip::ZipWriter::new_stream(Vec::new());
        for (path, content) in [(MANIFEST, HEAD.as_bytes()), ("plugin.wasm", WASM)] {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        assert_eq!(unpack(&bytes, Source::Local).unwrap().wasm, WASM);
    }

    #[test]
    fn a_link_in_a_zip_is_refused() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        zip.start_file(MANIFEST, options).unwrap();
        zip.write_all(HEAD.as_bytes()).unwrap();
        zip.add_symlink("plugin.wasm", "../../secret", options)
            .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let problem = unpack(&bytes, Source::Local).unwrap_err();
        assert_eq!(problem.file, "plugin.wasm");
        assert!(problem.message.contains("cannot hold links"), "{problem}");
    }

    /// Creating a link needs a right that not every Windows user has, so there
    /// it is a junction.
    #[test]
    fn a_link_in_a_folder_is_not_followed() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.svg"), "secret").unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(MANIFEST), HEAD).unwrap();
        std::fs::write(folder.path().join("plugin.wasm"), WASM).unwrap();
        let assets = folder.path().join("assets");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &assets).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&assets)
                .arg(outside.path())
                .output()
                .unwrap()
                .status
                .success()
        );
        let problem = load(folder.path(), Source::Development).unwrap_err();
        assert_eq!(problem.file, "assets");
        assert!(problem.message.contains("cannot hold links"), "{problem}");
    }

    #[test]
    fn a_package_that_unpacks_to_too_much_is_refused() {
        // Zeros pack to almost nothing, so the archive itself is small.
        let zeros = vec![0; usize::try_from(MAX_OTHER).unwrap() + 1];
        let problem = package(&[("assets/a.png", &zeros)]).unwrap_err();
        assert_eq!(problem.file, "assets/a.png");
        assert!(problem.message.contains("over 1024 KiB"), "{problem}");

        let names: Vec<_> = (0..=MAX_UNPACKED / MIB)
            .map(|n| format!("assets/{n}.png"))
            .collect();
        let most = &zeros[1..];
        let many: Vec<_> = names.iter().map(|name| (name.as_str(), most)).collect();
        let problem = package(&many).unwrap_err();
        assert!(problem.message.contains("over 64 MiB"), "{problem}");

        let names: Vec<_> = (0..MAX_FILES).map(|n| format!("assets/{n}.png")).collect();
        let many: Vec<_> = names.iter().map(|name| (name.as_str(), &b""[..])).collect();
        let problem = package(&many).unwrap_err();
        assert!(problem.message.contains("over 500 files"), "{problem}");

        // Just under a mebibyte.
        let longest = "a".repeat(MAX_TRANSLATION);
        let entries: Vec<_> = (0..255).map(|n| format!("\"{n}\":\"{longest}\"")).collect();
        let mebibyte = format!("{{{}}}", entries.join(","));
        let names: Vec<_> = (0..5).map(|n| format!("i18n/a{n}.json")).collect();
        let many: Vec<_> = names
            .iter()
            .map(|name| (name.as_str(), mebibyte.as_bytes()))
            .collect();
        assert!(package(&many[..4]).is_ok());
        let problem = package(&many).unwrap_err();
        assert!(
            problem.message.contains("translations are over 4 MiB"),
            "{problem}"
        );
    }

    /// The zip reader makes an entry of every header before it gives any, so
    /// they are counted without it: here the archive ends before its index does.
    #[test]
    fn a_zip_with_too_many_entries_is_refused_before_it_is_parsed() {
        let names: Vec<_> = (0..=MAX_FILES).map(|n| format!("assets/{n}.png")).collect();
        let many: Vec<_> = names.iter().map(|name| (name.as_str(), &b""[..])).collect();
        let bytes = archive(&many);
        let problem = unpack(&bytes[..bytes.len() - 30], Source::Local).unwrap_err();
        assert!(problem.message.contains("over 500 files"), "{problem}");
    }

    #[test]
    fn a_package_holds_only_its_own_files() {
        for (path, says) in [
            ("run.exe", "not part of a package"),
            ("assets/run.exe", "only svg"),
            ("i18n/deep/pt.json", "one JSON file per language"),
            ("notes/parlo-plugin.toml", "pack the folder's contents"),
            ("PLUGIN.wasm", "upper and lower case"),
        ] {
            let problem = package(&[(path, b"x")]).unwrap_err();
            assert!(problem.message.contains(says), "{path}: {problem}");
        }
        let problem = package(&[("i18n/pt.json", b"{\n\"a\": {}}")]).unwrap_err();
        assert_eq!(
            (problem.file.as_str(), problem.line),
            ("i18n/pt.json", Some(2))
        );

        let problem = unpack(&archive(&[("plugin.wasm", WASM)]), Source::Local).unwrap_err();
        assert_eq!(problem.file, MANIFEST);
        let core = archive(&[
            (MANIFEST, HEAD.as_bytes()),
            ("plugin.wasm", b"\0asm\x01\0\0\0"),
        ]);
        let problem = unpack(&core, Source::Local).unwrap_err();
        assert!(problem.message.contains("wasm32-wasip2"), "{problem}");
        let problem = unpack(b"not a zip", Source::Local).unwrap_err();
        assert!(problem.message.contains("not a zip"), "{problem}");
    }

    #[test]
    fn a_missing_icon_is_named() {
        let manifest = HEAD.to_owned() + "icon = \"assets/icon.svg\"\n";
        let bytes = archive(&[(MANIFEST, manifest.as_bytes()), ("plugin.wasm", WASM)]);
        let problem = unpack(&bytes, Source::Local).unwrap_err();
        assert_eq!(problem.key, "icon");
        assert!(problem.message.contains("add the file"), "{problem}");
    }
}
