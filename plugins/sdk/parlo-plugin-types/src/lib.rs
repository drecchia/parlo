//! The data Parlo and its plugins exchange, as JSON.
//!
//! Names are kebab-case. A reader ignores a field it does not know, and
//! reads a kind or a component it does not know as `Unsupported`, so either
//! side can be newer than the other.
//!
//! A name whose literal ends in `@1` is a draft: it changes only with that
//! number, and loses it once the plugins that need it are done. [`draft`] has
//! them all.
//!
//! Of the rest, what S6 of `docs/PLUGINS.md` lists as the contract is frozen
//! at 0.1.0. A field may be added there; none goes, changes its name or comes
//! to mean something else.
//!
//! Parlo depends on this crate by path: there is no other copy.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(feature = "phase-5")]
mod phase5;
#[cfg(feature = "phase-5")]
pub use phase5::*;
#[cfg(feature = "phase-6")]
mod phase6;
#[cfg(feature = "phase-6")]
pub use phase6::*;

/// A chat of one account. Ids are canonical; they repeat across accounts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChatRef {
    pub account: String,
    pub chat: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MessageRef {
    pub account: String,
    pub chat: String,
    pub id: String,
}

/// A send Parlo holds while plugins look at it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TicketRef {
    pub account: String,
    pub chat: String,
    pub ticket: String,
}

/// Names that are still drafts, as the manifest, the JSON and `host.has` write
/// them.
pub mod draft {
    pub const TRANSFORM: &str = "transform@1";
    pub const GUARD: &str = "guard@1";
    pub const SETTINGS_CHANGED: &str = "settings.changed@1";
    /// The plugin's part of the card of a held send. Its key is the ticket.
    pub const TICKET_BAND: &str = "ticket-band@1";
    pub const COMPOSER_BAND: &str = "composer-band@1";
    /// In the dialog that makes a poll.
    pub const POLL_BAND: &str = "poll-band@1";
    /// Its key is always `*`.
    pub const SETTINGS_BAND: &str = "settings-band@1";
    pub const DIALOG: &str = "dialog@1";
    pub const INPUT: &str = "Input@1";
    pub const COLLAPSIBLE: &str = "Collapsible@1";
    pub const ENUM: &str = "enum@1";
    pub const INTEGER: &str = "integer@1";
    #[cfg(feature = "phase-5")]
    pub use super::draft5::*;
    #[cfg(feature = "phase-6")]
    pub use super::draft6::*;
}

/// The drafts of phase 5.
#[cfg(feature = "phase-5")]
mod draft5 {
    pub const APP_STARTED: &str = "app.started@1";
    pub const ACCOUNT_CHANGED: &str = "account.changed@1";
    pub const MESSAGE_EDITED: &str = "message.edited@1";
    pub const MESSAGE_REVOKED: &str = "message.revoked@1";
    pub const TICKET_CHANGED: &str = "ticket.changed@1";
    pub const INTERCEPT: &str = "intercept@1";
    /// Its key is always `*`.
    pub const FORWARD_DESTINATION: &str = "forward.destination@1";
    /// Its key is always `*`.
    pub const COMPOSER_MENTION: &str = "composer.mention@1";
    /// Rows of the plugin's own between the messages of a chat.
    pub const TIMELINE_BAND: &str = "timeline-band@1";
    pub const CHAT_BADGE: &str = "chat-badge@1";
    pub const MESSAGE_PREVIEW: &str = "MessagePreview@1";
    pub const LIST: &str = "List@1";
    pub const LIST_SETTING: &str = "list@1";
    pub const SECRET: &str = "secret@1";
    pub const CHOICES: &str = "choices@1";
    /// Names of `host.has` for what an older function, component or manifest
    /// entry gained. A host without one ignores the field, or refuses the
    /// manifest.
    pub mod option {
        /// Every field of `host.info` but `locale`.
        pub const HOST_INFO: &str = "option:host.info.version@1";
        /// The whole `Message` and `Content` but `copy`, in `message.stored`
        /// too.
        pub const MESSAGE: &str = "option:messages.read.details@1";
        /// `copy` of `messages.read`.
        pub const COPY: &str = "option:messages.read.copy@1";
        /// `mime`, `size` and `extension` of the answer.
        pub const LOCAL: &str = "option:media.ensure-local.mime@1";
        /// `if-absent` and `if-present`.
        pub const IF_ABSENT: &str = "option:store.batch.if-absent@1";
        pub const BLOBS: &str = "option:store.batch.blobs@1";
        /// `share` of a record, and `type` in `store.list`.
        pub const SHARE: &str = "option:store.batch.share@1";
        /// `small` of a `Text`, `background` and `strike` of its spans.
        pub const TEXT: &str = "option:Text.small@1";
        pub const ALIGN: &str = "option:Stack.align@1";
        pub const TOAST_CHAT: &str = "option:ui.toast.chat@1";
        pub const MENTION: &str = "option:when.mention@1";
        pub const SHOWN_WHEN: &str = "option:settings.shown-when@1";
        /// `seconds` as an argument of a label.
        #[cfg(feature = "phase-6")]
        pub const LENGTH: &str = "option:Label.seconds@1";
        /// A call as the owner of a record.
        #[cfg(feature = "phase-6")]
        pub const CALL_OWNER: &str = "option:store.batch.call@1";
        /// The fields of a chat after its name and kind.
        #[cfg(feature = "phase-6")]
        pub const CHAT: &str = "option:chats.get.details@1";
        /// The setting type `folder@1`.
        #[cfg(feature = "phase-6")]
        pub const FOLDER: &str = "option:settings.folder@1";
        /// `sender` and `created-at` of a hook. A Parlo without them tells a
        /// hook of what plugins send as if the user had written it.
        #[cfg(feature = "phase-6")]
        pub const HOOK_SENDER: &str = "option:hook.sender@1";
        /// Being on is the plugin's only switch: its listeners are open and,
        /// without a `setting`, `calls:audio` hears calls while it is on. An
        /// update that takes a switch of its own away starts nothing.
        #[cfg(feature = "phase-6")]
        pub const ONE_SWITCH: &str = "option:plugin.one-switch@1";
    }
}

/// The drafts of phase 6.
#[cfg(feature = "phase-6")]
mod draft6 {
    pub const CALL_CHANGED: &str = "call.changed@1";
    /// On the screen of a call. Its key is the call.
    pub const CALL_BAND: &str = "call-band@1";
    /// A door for other programs: an address on which Parlo takes requests.
    pub const LISTENERS: &str = "listeners@1";
    /// A command of Parlo's own command line.
    pub const CLI: &str = "cli@1";
    pub const AUDIO_PLAYER: &str = "AudioPlayer@1";
    pub const FOLDER: &str = "folder@1";
}

/// Whom a record is about, and with whom it goes: `"none"`, a chat, a
/// message, a held send, or a call.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Owner {
    Message(MessageRef),
    // Before the chat, which would read it too.
    Ticket(TicketRef),
    #[cfg(feature = "phase-6")]
    Call(CallRef),
    Chat(ChatRef),
    None(NoOwner),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoOwner {
    None,
}

impl Default for Owner {
    fn default() -> Self {
        Self::None(NoOwner::None)
    }
}

/// Names one record, and is the request of `store.get`. `account` is needed
/// only where the owner does not say it; with neither, the record is the
/// app's.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RecordRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default)]
    pub owner: Owner,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "phase-5", serde(rename_all = "kebab-case"))]
pub struct Record {
    #[serde(flatten)]
    pub at: RecordRef,
    pub value: Value,
    /// The whole batch fails with `exists` when there is one already.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "is_false")]
    pub if_absent: bool,
    /// The whole batch fails with `gone` when there is none: a late answer does
    /// not come back after the user cleared the chat.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "is_false")]
    pub if_present: bool,
    /// Blob ids by names of the plugin's own. The record keeps the files; one
    /// that is read gives ids for the instance that reads.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blobs: BTreeMap<String, String>,
    /// The type other plugins may read it as, which the manifest `provides`.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<String>,
    /// For a shared one.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Claim>,
    /// For a shared one.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

/// The request of `store.batch`: all of them, or none. They write to one
/// account, or to the app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    pub ops: Vec<Op>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Op {
    Put(Record),
    Delete(RecordRef),
}

/// The request of `store.list`. Without `account`, the app's records and
/// those of every account; without `owner`, those of every owner.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    pub prefix: String,
    /// What the page before answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Other plugins' records of this type, in place of its own. The manifest
    /// `consumes` it with `optional = true`: maybe no plugin provides it.
    #[cfg(feature = "phase-5")]
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub shared: Option<String>,
}

/// The answer of `store.list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub records: Vec<Record>,
    /// Present while there may be more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The request of `store.setting`. With a chat, the value in force there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingRef {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatRef>,
}

/// The request of `store.set-setting`. Null goes back to the default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetSetting {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatRef>,
    pub value: Value,
    /// The `id` of the `ui.action` this answers. Needed for a setting that
    /// decides what the plugin hears, holds or draws, and for its chat only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

/// The request of `media.ensure-local`. `manual`: the user asked for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnsureLocal {
    pub message: MessageRef,
    #[serde(default)]
    pub manual: bool,
}

/// The answer of `media.ensure-local`. The id is good until the instance that
/// got it ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Local {
    pub blob: String,
    /// The file's own, when the message declared none.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// Bytes on the disk.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Without a dot, from the type: `jpg`.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
}

/// The request of `llm.transcribe`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transcribe {
    pub provider: String,
    pub model: String,
    pub blob: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
}

/// The answer of `llm.transcribe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
}

/// The request of `llm.chat`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub provider: String,
    pub model: String,
    pub messages: Vec<Turn>,
    #[serde(default)]
    pub options: ChatOptions,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub role: Role,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    System,
    User,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ChatOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// `none`: the model answers without thinking first, where the provider
    /// lets that be asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reasoning {
    None,
}

/// The answer of `llm.chat`. The text may be empty, and the tokens still
/// counted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub text: String,
    /// All the provider counted; 0 when it says nothing.
    #[serde(default)]
    pub tokens: u64,
}

/// The request of `llm.request`: JSON for a path of the provider's origin that
/// the manifest names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Post {
    pub provider: String,
    pub path: String,
    pub body: Value,
    #[serde(default)]
    pub options: PostOptions,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct PostOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// The answer of `llm.request`, as the provider wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Posted {
    pub body: String,
}

/// The answer of `host.info`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "phase-5", serde(rename_all = "kebab-case"))]
pub struct Info {
    /// The language of Parlo's window, such as `pt-BR`.
    pub locale: String,
    /// Parlo's own.
    #[cfg(feature = "phase-5")]
    #[serde(default)]
    pub version: String,
    /// `windows`, `linux` or `macos`.
    #[cfg(feature = "phase-5")]
    #[serde(default)]
    pub os: String,
    /// Such as `America/Sao_Paulo`.
    #[cfg(feature = "phase-5")]
    #[serde(default)]
    pub time_zone: String,
    /// Those of the variables the manifest names in `env` that are set.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

/// The request of `host.sleep`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sleep {
    pub ms: u64,
}

/// The request of `messages.read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadMessages {
    pub messages: Vec<MessageRef>,
    /// Asks for [`Message::copy`] too.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "is_false")]
    pub copy: bool,
}

/// The answer of `messages.read`: one for each asked, in that order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Messages {
    pub messages: Vec<Found>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[allow(
    clippy::large_enum_variant,
    reason = "most are messages, and a plugin takes them out of it as they are"
)]
pub enum Found {
    Message(Message),
    Error(Error),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Message {
    #[serde(rename = "ref")]
    pub message: MessageRef,
    pub content: Content,
    pub from_me: bool,
    #[cfg(feature = "phase-5")]
    #[serde(default)]
    pub sender: String,
    #[cfg(feature = "phase-5")]
    #[serde(flatten)]
    pub details: Details,
    /// Only when it was asked for.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<Copied>,
}

/// The request of `chats.get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetChat {
    pub chat: ChatRef,
}

/// The answer of `chats.get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Chat {
    pub chat: ChatRef,
    pub name: String,
    pub kind: ChatKind,
    #[cfg(feature = "phase-6")]
    #[serde(default)]
    pub archived: bool,
    #[cfg(feature = "phase-6")]
    #[serde(default)]
    pub pinned: bool,
    #[cfg(feature = "phase-6")]
    #[serde(default)]
    pub muted: bool,
    #[cfg(feature = "phase-6")]
    #[serde(default)]
    pub unread: u32,
    /// When its last message was sent, in Unix milliseconds.
    #[cfg(feature = "phase-6")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<i64>,
    /// The one line of the chat list, in English.
    #[cfg(feature = "phase-6")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_summary: Option<String>,
    #[cfg(feature = "phase-6")]
    #[serde(default)]
    pub can_write: bool,
}

/// The request of `outbox.status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketStatus {
    pub ticket: String,
}

/// The answer of `outbox.status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub ticket: String,
    pub chat: ChatRef,
    pub state: TicketState,
    /// The plugin that asks, while the ticket waits for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    /// What would go out.
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TicketState {
    Checking,
    Queued,
    Sending,
    Parked,
    /// Only a send of a plugin's own: its answer is kept for 7 days.
    #[cfg(feature = "phase-5")]
    Ended,
    #[serde(other)]
    Unsupported,
}

/// The request of `outbox.resolve`: the send goes on, with another text if
/// there is one. `cause` is the `id` of the `ui.action` this answers.
/// A text the user could not read on the card when they clicked is not sent:
/// it waits there once more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolve {
    pub ticket: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<Vec<String>>,
    pub cause: String,
}

/// The request of `outbox.restore`: the send ends, and this text, or without
/// one what was typed, is in the message box.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restore {
    pub ticket: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<Vec<String>>,
    pub cause: String,
}

/// The request of `legacy.read`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadLegacy {
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Only what this account kept, answered at once: `unavailable` while it is
    /// not open. Without it every account's, once all had time to open.
    #[cfg(feature = "phase-6")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// The answer of `legacy.read`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LegacyRows {
    pub rows: Vec<Value>,
    /// Present while there is more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// The request of `legacy.finish`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FinishLegacy {
    /// Something could not be read or kept. Parlo keeps where it was then.
    pub skipped: bool,
}

/// The request of `ui.toast`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toast {
    pub text: Label,
    #[serde(default)]
    pub tone: Tone,
    /// Not shown while this chat is on screen; a click opens it.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatRef>,
}

/// The request of `ui.open`. `cause` is the `id` of the `ui.action` this
/// answers; without one it only changes a dialog that is open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Open {
    pub anchor: String,
    pub key: UiKey,
    pub title: Label,
    pub tree: Node,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

/// The request of `ui.close`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Close {
    pub anchor: String,
    pub key: UiKey,
}

/// The request of `ui.refresh`: what is on screen there is asked for again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refresh {
    pub anchor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatRef>,
}

/// The request of `ui.set`. Without a tree, it takes away the one kept that
/// way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetTree {
    pub anchor: String,
    pub key: UiKey,
    pub tree: Option<Tree>,
    pub keep: Keep,
    /// Where a row of `timeline-band@1` stands, in Unix milliseconds. Needed
    /// there, and nowhere else.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// What an anchor takes: a menu's items, or the tree of a band.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Tree {
    // Before the menu, which also has `items`.
    #[cfg(feature = "phase-5")]
    Mentions(Mentions),
    Menu(Menu),
    Band(Node),
    #[cfg(feature = "phase-5")]
    Destinations(Destinations),
    // After the band, where a text may have both its fields.
    #[cfg(feature = "phase-5")]
    Badge(Badge),
}

/// What every failure looks like, in both directions. The codes are an open
/// list: see [`code`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Error {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl Error {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            retryable: false,
            retry_after_ms: None,
            detail: None,
        }
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

pub mod code {
    pub const INVALID_PARAMS: &str = "invalid-params";
    pub const CAPABILITY_DENIED: &str = "capability-denied";
    pub const OUT_OF_SCOPE: &str = "out-of-scope";
    pub const UNAVAILABLE: &str = "unavailable";
    pub const OFFLINE: &str = "offline";
    pub const RATE_LIMITED: &str = "rate-limited";
    pub const FAILED: &str = "failed";
    pub const GONE: &str = "gone";
    pub const TOO_LARGE: &str = "too-large";
    pub const MEDIA_EXPIRED: &str = "media-expired";
    pub const PROVIDER_UNKNOWN: &str = "provider-unknown";
    pub const NO_KEY: &str = "no-key";
    pub const KEY_OTHER_ORIGIN: &str = "key-other-origin";
    pub const KEYRING_UNAVAILABLE: &str = "keyring-unavailable";
    /// Nobody waits for the answer any more.
    pub const CANCELLED: &str = "cancelled";
    /// The message box, or the place of a dialog, is in use.
    pub const BUSY: &str = "busy";
    /// Its chat is not on screen.
    pub const NOT_OPEN: &str = "not-open";
    /// Only in answer to something the user did.
    pub const NEEDS_GESTURE: &str = "needs-gesture";
    #[cfg(feature = "phase-5")]
    pub use super::code5::*;
    /// The path is a folder, or something else that is no file.
    #[cfg(feature = "phase-6")]
    pub const NOT_A_FILE: &str = "not-a-file";
}

/// The codes of phase 5.
#[cfg(feature = "phase-5")]
mod code5 {
    /// The contact is blocked.
    pub const BLOCKED: &str = "blocked";
    /// Nobody can write in this chat now.
    pub const READ_ONLY: &str = "read-only";
    /// The message to reply to is not here, or cannot be quoted.
    pub const QUOTE_GONE: &str = "quote-gone";
    pub const NOT_ON_WHATSAPP: &str = "not-on-whatsapp";
    /// A guard stopped it, and nobody can answer.
    pub const HELD: &str = "held";
    /// The message is no longer what the user confirmed.
    pub const CHANGED: &str = "changed";
    /// `if-absent` found a record: see `Existing`.
    pub const EXISTS: &str = "exists";
    /// A limit of kept files or records is reached; nothing was written.
    pub const FULL: &str = "full";
    pub const NOT_FOUND: &str = "not-found";
    /// No connection was made: nothing arrived.
    pub const UNREACHABLE: &str = "unreachable";
    /// It may have arrived.
    pub const TIMED_OUT: &str = "timed-out";
    /// WhatsApp, the system or Parlo's own rules said no for good.
    pub const REFUSED: &str = "refused";
}

/// One delivery to a plugin's `dispatch(kind, call)`. The same `id` comes
/// again, with a higher `attempt`, when an earlier try did not finish.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Call {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub payload: Value,
}

/// The payload of a `ready` delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    pub reason: ReadyReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadyReason {
    Enabled,
    Restarted,
    /// Also what a reason this version does not know is read as: menus are
    /// published again, and work goes on.
    #[serde(other)]
    Updated,
}

/// The payload of an `event` delivery.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event")]
pub enum Event {
    #[serde(rename = "message.stored")]
    MessageStored(MessageStored),
    #[serde(rename = "settings.changed@1")]
    SettingsChanged(SettingsChanged),
    #[cfg(feature = "phase-5")]
    #[serde(rename = "app.started@1")]
    AppStarted(AppStarted),
    #[cfg(feature = "phase-5")]
    #[serde(rename = "account.changed@1")]
    AccountChanged(AccountChanged),
    #[cfg(feature = "phase-5")]
    #[serde(rename = "message.edited@1")]
    MessageEdited(MessageEdited),
    #[cfg(feature = "phase-5")]
    #[serde(rename = "message.revoked@1")]
    MessageRevoked(MessageRevoked),
    #[cfg(feature = "phase-5")]
    #[serde(rename = "ticket.changed@1")]
    TicketChanged(TicketChanged),
    #[cfg(feature = "phase-6")]
    #[serde(rename = "call.changed@1")]
    CallChanged(CallChanged),
    #[serde(other)]
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MessageStored {
    #[serde(rename = "ref")]
    pub message: MessageRef,
    pub content: Content,
    pub sender: String,
    pub from_me: bool,
    pub is_new: bool,
    pub live: bool,
    /// What the user typed, when a hook changed it before it was sent. A
    /// draft, with `transform@1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    /// This guard's findings that the user passed over. A draft, with
    /// `guard@1`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<Accepted>,
    /// Nobody read it on another device, and it did not come while Parlo was
    /// catching up.
    #[cfg(feature = "phase-5")]
    #[serde(default)]
    pub unread: bool,
    #[cfg(feature = "phase-5")]
    #[serde(flatten)]
    pub details: Details,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    pub id: String,
    /// Unix milliseconds.
    pub at: i64,
}

/// The user finished changing a setting the manifest asks to hear of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsChanged {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatRef>,
    /// What is in force now.
    #[serde(default)]
    pub value: Value,
    /// The item of a `list@1` or `choices@1` that changed, when it is one.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

/// The payload of a `hook` delivery: what is sent, before it leaves. An
/// `intercept` gets what the user sends; a `transform` and a `guard` also what
/// other plugins do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hook {
    pub stage: Stage,
    pub ticket: String,
    pub chat: ChatRef,
    pub kind: SendKind,
    /// The text, or the caption, empty without one. It names people as
    /// `@15550001111`.
    pub text: String,
    /// Their ids.
    #[serde(default)]
    pub mentions: Vec<String>,
    /// This guard's findings on this text that the user already passed over.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<String>,
    /// None when the user wrote it, and in a Parlo without
    /// [`draft::option::HOOK_SENDER`].
    #[cfg(feature = "phase-6")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<HookSender>,
    /// When the user pressed Send, in Unix milliseconds: the same for every
    /// hook, however long those before it took, and after a start of Parlo. Of
    /// what a plugin sends, when it made it. None in a Parlo without
    /// [`draft::option::HOOK_SENDER`].
    #[cfg(feature = "phase-6")]
    #[serde(
        default,
        rename = "created-at",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<i64>,
}

impl Hook {
    /// The key of the plugin's part of the card, and the owner of what it
    /// keeps for this send.
    pub fn at(&self) -> TicketRef {
        TicketRef {
            account: self.chat.account.clone(),
            chat: self.chat.chat.clone(),
            ticket: self.ticket.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// Before the others: the plugin may take the text for itself.
    #[cfg(feature = "phase-5")]
    Intercept,
    Transform,
    Guard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SendKind {
    Text,
    Edit,
    Media,
}

/// What a `transform` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "kebab-case")]
pub enum Verdict {
    /// It goes on, with another text if there is one.
    Continue {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Without them, those the new text still names.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mentions: Option<Vec<String>>,
    },
    /// It waits for the user, in the plugin's `ticket-band`.
    Park { reason: Label },
    /// It is not sent, and goes back to the message box.
    Stop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Label>,
    },
}

/// What a `guard` answers. None lets the text pass.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Findings {
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// The same finding has the same id, so that it is not asked twice.
    pub id: String,
    pub level: Severity,
    pub text: Label,
    /// The label of the click that accepts it. A `stop` or an `unchecked`
    /// without one can only be edited or deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Label>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Stop,
    /// The guard could not look at it.
    Unchecked,
    Warn,
}

/// The payload of a `ui.needed` delivery: a tree is missing on screen, at an
/// anchor that is `on-demand`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Needed {
    pub anchor: String,
    pub key: UiKey,
}

/// What a message holds, without its bytes. Later phases add kinds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "kebab-case"
)]
pub enum Content {
    Text {
        text: String,
    },
    Audio {
        /// A voice message, not a sound file.
        #[serde(default)]
        voice: bool,
        #[serde(default)]
        seconds: Option<u32>,
        #[serde(default)]
        mime: Option<String>,
        /// Bytes, as the sender declared them.
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        /// Its file is on this computer.
        #[cfg(feature = "phase-5")]
        #[serde(default)]
        here: bool,
        /// 64 numbers, for a voice message that has them.
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        waveform: Vec<u8>,
    },
    Image {
        #[serde(default)]
        caption: Option<String>,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        /// Bytes, as the sender declared them.
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        /// Its file is on this computer.
        #[cfg(feature = "phase-5")]
        #[serde(default)]
        here: bool,
    },
    Video {
        #[serde(default)]
        caption: Option<String>,
        #[serde(default)]
        seconds: Option<u32>,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        /// Bytes, as the sender declared them.
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        /// Its file is on this computer.
        #[cfg(feature = "phase-5")]
        #[serde(default)]
        here: bool,
        /// It plays as a GIF.
        #[cfg(feature = "phase-5")]
        #[serde(default)]
        gif: bool,
        /// A round video message.
        #[cfg(feature = "phase-5")]
        #[serde(default)]
        note: bool,
    },
    Document {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        caption: Option<String>,
        #[serde(default)]
        mime: Option<String>,
        /// Bytes, as the sender declared them.
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        /// Its file is on this computer.
        #[cfg(feature = "phase-5")]
        #[serde(default)]
        here: bool,
    },
    #[cfg(not(feature = "phase-5"))]
    Sticker,
    #[cfg(feature = "phase-5")]
    Sticker {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        /// Bytes, as the sender declared them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        /// Its file is on this computer.
        #[serde(default)]
        here: bool,
    },
    /// A message with buttons or a list; its text only.
    Interactive {
        text: String,
    },
    #[cfg(feature = "phase-5")]
    StickerPack {
        #[serde(default)]
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    #[cfg(feature = "phase-5")]
    Location {
        latitude: f64,
        longitude: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
    #[cfg(feature = "phase-5")]
    LiveLocation {
        latitude: f64,
        longitude: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accuracy_m: Option<u32>,
        #[serde(default)]
        ended: bool,
    },
    #[cfg(feature = "phase-5")]
    Contact {
        #[serde(default)]
        name: String,
        /// The card as it was sent.
        #[serde(default)]
        vcard: String,
    },
    #[cfg(feature = "phase-5")]
    Poll {
        #[serde(default)]
        question: String,
        #[serde(default)]
        options: Vec<String>,
    },
    #[cfg(feature = "phase-5")]
    GroupInvitation {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    #[cfg(feature = "phase-5")]
    Call,
    #[cfg(feature = "phase-5")]
    DisappearingTimer,
    /// WhatsApp delivers it to the phone alone.
    #[cfg(feature = "phase-5")]
    PhoneOnly {
        #[serde(default)]
        live_location: bool,
    },
    /// It was deleted for everyone.
    #[cfg(feature = "phase-5")]
    Revoked,
    #[serde(other)]
    Unsupported,
}

/// The payload of a `ui.action` delivery: a control the user used, and the
/// message, chat or held send it was drawn for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiAction {
    pub anchor: String,
    pub key: UiKey,
    pub action: String,
    /// What is in the inputs of its tree or menu, by their names.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
}

/// What a tree is drawn for. `Default` is the plugin's tree for every key
/// that has none of its own, written `"*"`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UiKey {
    Message(MessageRef),
    // Before the chat, which would read it too.
    Ticket(TicketRef),
    #[cfg(feature = "phase-5")]
    Item(ItemRef),
    #[cfg(feature = "phase-6")]
    Call(CallRef),
    Chat(ChatRef),
    Default(Star),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Star {
    #[serde(rename = "*")]
    Star,
}

/// Text the host shows: a source string, or a key with its arguments, both
/// translated from the plugin's `i18n/` when drawn; or words that are nobody's
/// source string and are never translated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Label {
    Text(String),
    Verbatim {
        verbatim: String,
    },
    Key {
        key: String,
        #[serde(default)]
        args: BTreeMap<String, Arg>,
    },
}

/// What fills a part of a label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Arg {
    /// As it is, never translated.
    Text(String),
    /// A moment, written in the reader's language and time zone.
    Moment {
        /// Unix milliseconds.
        at: i64,
        #[serde(default)]
        style: MomentStyle,
    },
    /// A length, written as the reader's language does: `1:05`.
    #[cfg(feature = "phase-6")]
    Length {
        seconds: u64,
    },
    Label(Label),
}

impl From<String> for Arg {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for Arg {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<Label> for Arg {
    /// A label that is a text alone would be read back as [`Arg::Text`], which
    /// is never translated: it goes as a key.
    fn from(label: Label) -> Self {
        Self::Label(match label {
            Label::Text(key) => Label::Key {
                key,
                args: BTreeMap::new(),
            },
            label => label,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MomentStyle {
    /// The day and the hour.
    #[default]
    #[serde(other)]
    Moment,
}

impl Label {
    /// A key with what fills its parts.
    pub fn with<const N: usize>(key: &str, args: [(&str, Arg); N]) -> Self {
        Self::Key {
            key: key.to_owned(),
            args: args.map(|(name, arg)| (name.to_owned(), arg)).into(),
        }
    }

    /// The user's or a model's own words.
    pub fn verbatim(text: impl Into<String>) -> Self {
        Self::Verbatim {
            verbatim: text.into(),
        }
    }
}

impl From<&str> for Label {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tone {
    Accent,
    Success,
    Warning,
    Danger,
    /// Less than the text around it: a time, a remark.
    Secondary,
    /// Also what a tone this version does not know is read as.
    #[default]
    #[serde(other)]
    Neutral,
}

/// A tree a plugin draws in a band.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "kebab-case")]
pub enum Node {
    Stack {
        #[serde(default)]
        row: bool,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        align: Option<Align>,
        children: Vec<Node>,
    },
    /// Either `spans` or `markup` (WhatsApp's, with emoji and mentions).
    Text {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        spans: Vec<Span>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        markup: Option<String>,
        /// Shown on hover and focus, and read aloud.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tip: Option<Label>,
        /// As in a menu item.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[cfg(feature = "phase-5")]
        #[serde(default, skip_serializing_if = "is_false")]
        small: bool,
    },
    Progress {
        label: Label,
    },
    Button {
        label: Label,
        action: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tip: Option<Label>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        /// Can be used only while an input of the tree differs from its
        /// `value`.
        #[serde(default, skip_serializing_if = "is_false")]
        if_changed: bool,
        /// Not drawn in the band, only in the message's menu.
        #[serde(default, skip_serializing_if = "is_false")]
        menu_only: bool,
    },
    /// A declared setting, in the host's own control.
    Setting {
        key: String,
    },
    /// A field. What the user typed stays when a new tree comes.
    #[serde(rename = "Input@1")]
    Input {
        name: String,
        label: Label,
        #[serde(default)]
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<u32>,
        /// Characters it takes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<Label>,
        /// The action of Ctrl+Enter, or of Enter in a field of one line, once
        /// it differs from `value`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        submit: Option<String>,
    },
    /// Closed until the user opens it.
    #[serde(rename = "Collapsible@1")]
    Collapsible {
        label: Label,
        children: Vec<Node>,
    },
    /// A message as its bubble draws it, with nothing to answer it by.
    #[cfg(feature = "phase-5")]
    #[serde(rename = "MessagePreview@1")]
    MessagePreview {
        content: Content,
        #[serde(default, skip_serializing_if = "Files::is_empty")]
        blobs: Files,
        #[serde(default = "yes")]
        caption: bool,
    },
    /// Draws only what is on screen, and scrolls in a dialog.
    #[cfg(feature = "phase-5")]
    #[serde(rename = "List@1")]
    List {
        items: Vec<Node>,
        /// In place of no items.
        empty: Label,
    },
    /// Plays its sources one after the other, as one sound.
    #[cfg(feature = "phase-6")]
    #[serde(rename = "AudioPlayer@1")]
    AudioPlayer {
        sources: Vec<Sound>,
        /// All of them together, when it is known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds: Option<u64>,
    },
    #[serde(other)]
    Unsupported,
}

/// The common ones, which also go on compiling when a component gains a field.
impl Node {
    pub fn text(spans: Vec<Span>) -> Self {
        Self::Text {
            spans,
            markup: None,
            tip: None,
            icon: None,
            #[cfg(feature = "phase-5")]
            small: false,
        }
    }

    /// Text as WhatsApp marks it up, with emoji and mentions.
    pub fn markup(text: impl Into<String>) -> Self {
        Self::Text {
            spans: Vec::new(),
            markup: Some(text.into()),
            tip: None,
            icon: None,
            #[cfg(feature = "phase-5")]
            small: false,
        }
    }

    pub fn button(label: Label, action: impl Into<String>, tone: Tone) -> Self {
        Self::Button {
            label,
            action: action.into(),
            tone,
            tip: None,
            icon: None,
            if_changed: false,
            menu_only: false,
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

/// The side a `Stack`'s children keep to.
#[cfg(feature = "phase-5")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    End,
    #[serde(other)]
    Start,
}

#[cfg(feature = "phase-5")]
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub text: Label,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub strong: bool,
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Tone>,
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "is_false")]
    pub strike: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Menu {
    pub items: Vec<MenuItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MenuItem {
    /// A menu inside the menu, two deep at most.
    Submenu {
        label: Label,
        items: Vec<MenuItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<When>,
    },
    /// A field. Enter delivers its action, with the text under this name.
    // Before the action, which would read it too.
    Input {
        input: String,
        label: Label,
        action: String,
    },
    Action {
        label: Label,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<When>,
        /// Draws a check, or keeps its room.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checked: Option<bool>,
    },
    Setting {
        setting: String,
    },
    /// Names the items that follow.
    Heading {
        heading: Label,
    },
}

impl MenuItem {
    pub fn action(label: Label, action: impl Into<String>) -> Self {
        Self::Action {
            label,
            action: action.into(),
            icon: None,
            when: None,
            checked: None,
        }
    }
}

/// The one condition grammar: every condition present must hold.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct When {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_me: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_kinds: Option<Vec<ChatKind>>,
    /// Whether its text or caption has more than spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_text: Option<bool>,
    /// Whether it names an item of the plugin's `composer.mention@1`.
    #[cfg(feature = "phase-5")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatKind {
    Direct,
    Group,
    Broadcast,
    Channel,
}

/// How long a tree stays: beside the plugin's records, or until the plugin
/// replaces it, traps, or Parlo closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Keep {
    Session,
    Stored,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_label_in_a_label_is_still_one_on_the_other_side() {
        let inner = Label::from("Previous version");
        let label = Label::with(
            "{what} · {name}",
            [("what", inner.into()), ("name", "Ada".into())],
        );
        let read: Label = serde_json::from_value(json!(label)).unwrap();
        assert_eq!(read, label);
        let Label::Key { args, .. } = read else {
            panic!("a key")
        };
        assert!(matches!(args["what"], Arg::Label(_)));
        assert_eq!(args["name"], Arg::Text("Ada".to_owned()));
    }

    #[test]
    fn a_newer_side_does_not_break_an_older_one() {
        let event: Event = serde_json::from_value(json!({
            "event": "message.stored", "sender": "a", "from-me": false, "is-new": true,
            "live": true, "added-later": 1,
            "ref": {"account": "1", "chat": "c", "id": "m"},
            "content": {"kind": "hologram", "depth": 3}
        }))
        .unwrap();
        let Event::MessageStored(stored) = event else {
            panic!("a known event")
        };
        assert_eq!(stored.content, Content::Unsupported);
        let later: Event = serde_json::from_value(json!({"event": "chat.sang"})).unwrap();
        assert_eq!(later, Event::Unsupported);
        let node: Node = serde_json::from_value(json!({
            "type": "Stack", "children": [{"type": "Hologram", "depth": 3}, {"type": "Setting", "key": "auto"}]
        }))
        .unwrap();
        assert_eq!(
            node,
            Node::Stack {
                row: false,
                #[cfg(feature = "phase-5")]
                align: None,
                children: vec![Node::Unsupported, Node::Setting { key: "auto".into() }]
            }
        );
    }

    #[test]
    fn a_newer_tone_reads_as_the_plain_one() {
        let tone = |name: &str| serde_json::from_value::<Tone>(json!(name)).unwrap();
        assert_eq!(tone("festive"), Tone::Neutral);
        assert_eq!(tone("neutral"), Tone::Neutral);
        assert_eq!(tone("danger"), Tone::Danger);
        assert_eq!(
            serde_json::to_value(Tone::Neutral).unwrap(),
            json!("neutral")
        );
    }

    #[test]
    fn a_newer_reason_to_be_ready_reads_as_an_update() {
        let reason = |name: &str| serde_json::from_value::<ReadyReason>(json!(name)).unwrap();
        assert_eq!(reason("moved"), ReadyReason::Updated);
        assert_eq!(reason("enabled"), ReadyReason::Enabled);
        assert_eq!(json!(ReadyReason::Updated), json!("updated"));
    }

    #[test]
    fn keys_keep_their_shape() {
        let message = json!({"account": "1", "chat": "c", "id": "m"});
        let chat = json!({"account": "1", "chat": "c"});
        assert!(matches!(
            serde_json::from_value(message).unwrap(),
            UiKey::Message(_)
        ));
        assert!(matches!(
            serde_json::from_value(chat).unwrap(),
            UiKey::Chat(_)
        ));
        assert_eq!(
            serde_json::to_value(UiKey::Default(Star::Star)).unwrap(),
            json!("*")
        );
    }

    #[test]
    fn a_record_names_whom_it_belongs_to() {
        let message = json!({"account": "1", "chat": "c", "id": "m"});
        let ops = json!([
            {"op": "put", "owner": message, "key": "k", "value": 1},
            {"op": "delete", "owner": {"account": "1", "chat": "c"}, "key": "k"},
            {"op": "delete", "account": "1", "owner": "none", "key": "k"}
        ]);
        let read: Vec<Op> = serde_json::from_value(ops.clone()).unwrap();
        assert!(
            matches!(&read[0], Op::Put(record) if matches!(record.at.owner, Owner::Message(_)))
        );
        assert!(matches!(&read[1], Op::Delete(at) if matches!(at.owner, Owner::Chat(_))));
        assert!(matches!(&read[2], Op::Delete(at) if at.owner == Owner::default()));
        assert_eq!(serde_json::to_value(read).unwrap(), ops);
        // An app record needs no more than its key.
        let at: RecordRef = serde_json::from_value(json!({"key": "k"})).unwrap();
        assert_eq!((at.account, at.owner), (None, Owner::default()));
    }

    #[test]
    fn a_menu_is_not_read_as_a_band() {
        let read = |tree| serde_json::from_value::<Tree>(tree).unwrap();
        assert!(matches!(read(json!({"items": []})), Tree::Menu(_)));
        let band = json!({"type": "Progress", "label": "Wait"});
        assert!(matches!(read(band), Tree::Band(Node::Progress { .. })));
    }

    #[test]
    fn a_condition_the_host_does_not_know_is_refused() {
        assert!(serde_json::from_value::<When>(json!({"weather": "rain"})).is_err());
        let when: When =
            serde_json::from_value(json!({"kinds": ["audio"], "from-me": false})).unwrap();
        assert_eq!(when.from_me, Some(false));
    }

    #[test]
    fn a_setting_item_is_not_read_as_an_action() {
        let menu: Menu = serde_json::from_value(json!({"items": [
            {"label": "Transcribe", "action": "go", "when": {"kinds": ["audio"]}},
            {"setting": "auto"}
        ]}))
        .unwrap();
        assert!(matches!(menu.items[0], MenuItem::Action { .. }));
        assert!(matches!(menu.items[1], MenuItem::Setting { .. }));
    }

    #[test]
    fn a_ticket_is_not_read_as_its_chat() {
        let ticket = json!({"account": "1", "chat": "c", "ticket": "t"});
        let key: UiKey = serde_json::from_value(ticket.clone()).unwrap();
        assert!(matches!(key, UiKey::Ticket(_)));
        let owner: Owner = serde_json::from_value(ticket).unwrap();
        assert!(matches!(owner, Owner::Ticket(_)));
    }

    #[test]
    fn a_label_tells_data_from_what_is_translated() {
        let label = json!({"key": "{who}: {why}, {when}", "args": {
            "who": "Delete",
            "why": {"key": "HTTP {code}", "args": {"code": "503"}},
            "when": {"at": 1, "style": "added-later"}}});
        let Label::Key { args, .. } = serde_json::from_value(label).unwrap() else {
            panic!("a key")
        };
        assert_eq!(args["who"], "Delete".into());
        assert!(matches!(args["why"], Arg::Label(Label::Key { .. })));
        assert!(matches!(args["when"], Arg::Moment { at: 1, .. }));
        let own = json!({"verbatim": "Delete"});
        let read: Label = serde_json::from_value(own.clone()).unwrap();
        assert_eq!(read, Label::verbatim("Delete"));
        assert_eq!(serde_json::to_value(read).unwrap(), own);
    }

    #[test]
    fn each_kind_of_menu_item_is_read_as_itself() {
        let menu: Menu = serde_json::from_value(json!({"items": [
            {"label": "Translate", "items": [{"heading": "To"}]},
            {"input": "language", "label": "Other", "action": "to"},
            {"label": "English", "action": "to:English", "checked": true}
        ]}))
        .unwrap();
        assert!(matches!(menu.items[0], MenuItem::Submenu { .. }));
        assert!(matches!(menu.items[1], MenuItem::Input { .. }));
        assert!(matches!(
            menu.items[2],
            MenuItem::Action {
                checked: Some(true),
                ..
            }
        ));
    }

    #[test]
    fn the_draft_names_are_those_of_the_json() {
        let input = json!({"type": draft::INPUT, "name": "n", "label": "l"});
        assert!(matches!(
            serde_json::from_value(input).unwrap(),
            Node::Input { .. }
        ));
        let closed = json!({"type": draft::COLLAPSIBLE, "label": "l", "children": []});
        assert!(matches!(
            serde_json::from_value(closed).unwrap(),
            Node::Collapsible { .. }
        ));
        let changed = json!({"event": draft::SETTINGS_CHANGED, "key": "k", "value": null});
        assert!(matches!(
            serde_json::from_value(changed).unwrap(),
            Event::SettingsChanged(_)
        ));
    }

    /// Plugins built before a field was there read and write as before.
    #[test]
    fn what_is_new_is_left_out_unless_it_is_used() {
        for old in [
            json!({"type": "Button", "label": "Go", "action": "go", "tone": "neutral"}),
            json!({"type": "Text", "markup": "*oi*"}),
            json!({"type": "Stack", "row": true, "children": []}),
            json!({"type": "Text", "spans": [{"text": "a", "tone": "danger", "strong": true}]}),
        ] {
            let node: Node = serde_json::from_value(old.clone()).unwrap();
            assert_eq!(serde_json::to_value(node).unwrap(), old);
        }
        let put = json!({"op": "put", "owner": "none", "key": "k", "value": 1});
        let op: Op = serde_json::from_value(put.clone()).unwrap();
        assert_eq!(serde_json::to_value(op).unwrap(), put);
        let set = json!({"anchor": "message-menu", "key": "*", "tree": null, "keep": "stored"});
        let tree: SetTree = serde_json::from_value(set.clone()).unwrap();
        assert_eq!(serde_json::to_value(tree).unwrap(), set);
    }
}
