//! The drafts of phase 5: `docs/specs/phase-5-6.md`, steps A, B, D, E and F.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ChatRef, Content, Error, Label, MessageRef, NoOwner, Node, Owner, Record, RecordRef,
    TicketState, code,
};

/// A row of the plugin's own at `timeline-band@1`; `item` is the plugin's id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ItemRef {
    pub account: String,
    pub chat: String,
    pub item: String,
}

/// What a message says besides its content. In the JSON its fields stand
/// beside the others.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Details {
    /// When it was sent, in Unix milliseconds.
    pub at: i64,
    /// As the chat shows it.
    pub sender_name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// Also on our own, which is filed as a photo or a video.
    pub view_once: bool,
    pub edited: bool,
    pub forwarded: bool,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quoted: Option<Quoted>,
    /// The one line of the chat list, in English.
    pub summary: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Pending,
    Sent,
    Delivered,
    Read,
    Played,
    Failed,
    /// Also what a status this version does not know is read as.
    #[default]
    #[serde(other)]
    None,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Quoted {
    pub id: String,
    pub sender: String,
    pub sender_name: String,
    pub summary: String,
}

/// The parts of the line Ctrl+C copies, in the order they are written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Copied {
    /// `[22:41, 8/18/2026] Ada: `, with its last space.
    pub header: String,
    /// Without the space that follows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    pub body: String,
    /// With its first space; empty without any.
    pub reactions: String,
}

impl Copied {
    /// The whole line, as Ctrl+C writes it.
    pub fn line(&self) -> String {
        let mut line = self.header.clone();
        if let Some(quote) = &self.quote {
            line.push_str(quote);
            line.push(' ');
        }
        if let Some(marker) = &self.marker {
            line.push_str(marker);
            if !self.body.is_empty() {
                line.push(' ');
            }
        }
        line.push_str(&self.body);
        line.push_str(&self.reactions);
        line
    }
}

/// The answer of `chats.accounts`, in the accounts' order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accounts {
    pub accounts: Vec<Account>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub account: String,
    /// Its own WhatsApp id; null until it is known.
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    /// The one on screen.
    #[serde(default)]
    pub default: bool,
    /// Whether its records and messages can be read now.
    #[serde(default)]
    pub open: bool,
    pub state: AccountState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccountState {
    Starting,
    NeedsLinking,
    Connecting,
    Connected,
    Disconnected,
    LoggedOut,
    Failed,
    #[serde(other)]
    Unsupported,
}

/// Parlo opened this account's archive: once per launch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStarted {
    pub account: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountChanged {
    pub account: String,
    pub change: AccountChange,
    pub state: AccountState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccountChange {
    Linked,
    Removed,
    State,
    Profile,
    #[serde(other)]
    Unsupported,
}

/// The request of `schedule.set`; without `at` the schedule goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Unix milliseconds.
    pub at: Option<i64>,
}

/// The payload of a `schedule.due` delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ScheduleDue {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The moment it was set for.
    pub at: i64,
    #[serde(default)]
    pub late_ms: u64,
}

/// The files of a deleted message, or of a message to draw, as blob ids.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Files {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
}

impl Files {
    pub fn is_empty(&self) -> bool {
        self.file.is_none() && self.thumbnail.is_none()
    }
}

impl From<Files> for BTreeMap<String, String> {
    /// The `blobs` of the record that takes them over.
    fn from(files: Files) -> Self {
        let named = [("file", files.file), ("thumbnail", files.thumbnail)];
        named
            .into_iter()
            .filter_map(|(name, blob)| Some((name.to_owned(), blob?)))
            .collect()
    }
}

/// An entry of the change log: the text or caption of a message changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MessageEdited {
    /// Grows within an account; the same entry always has the same one.
    pub seq: u64,
    /// When the change arrived here, in Unix milliseconds.
    pub at: i64,
    #[serde(rename = "ref")]
    pub message: MessageRef,
    pub from_me: bool,
    pub previous: Content,
    pub current: Content,
}

/// An entry of the change log: a message was deleted for everyone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct MessageRevoked {
    /// Grows within an account; the same entry always has the same one.
    pub seq: u64,
    /// When the deletion arrived here, in Unix milliseconds.
    pub at: i64,
    #[serde(rename = "ref")]
    pub message: MessageRef,
    pub from_me: bool,
    pub previous: Content,
    /// Gone once this is answered, but for those a record took over.
    #[serde(default)]
    pub blobs: Files,
}

/// The `detail` of the error `exists`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Existing {
    /// Which of the batch's operations it was.
    pub op: usize,
    pub record: Record,
}

impl Existing {
    /// The record that was there first, when that is why the batch failed.
    pub fn of(error: &Error) -> Option<Self> {
        if error.code != code::EXISTS {
            return None;
        }
        Self::deserialize(error.detail.as_ref()?).ok()
    }
}

/// How sure the writer of a shared record is. `read` never means true.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Claim {
    Read,
    Unread,
    /// Also what a state this version does not know is read as.
    #[serde(other)]
    Doubt,
}

/// Where a shared record was read: a message and, for sound, a stretch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Source {
    pub message: MessageRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_ms: Option<u64>,
}

/// The answer of `store.list` with a `type`: records of other plugins.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedPage {
    pub records: Vec<SharedRecord>,
    /// Present while there may be more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// What another plugin wrote. A claim, not a fact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedRecord {
    #[serde(flatten)]
    pub record: Record,
    /// The id of the plugin that wrote it.
    pub writer: String,
    /// Whether that plugin is on.
    #[serde(default)]
    pub active: bool,
    /// When it was written, in Unix milliseconds.
    pub at: i64,
}

/// The value of a `parlo.transcript`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedTranscript {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// One item of a `list@1` setting: its fields beside the id the host made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item<T> {
    pub id: String,
    #[serde(flatten)]
    pub fields: T,
}

/// All a plugin learns of a `secret@1` setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secret {
    pub secret: SecretState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretState {
    Set,
    NotSet,
    #[serde(other)]
    Unreadable,
}

/// The value of a `choices@1` setting: the items ticked, by their ids.
pub type Choices = BTreeMap<String, Choice>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// When it was ticked, in Unix milliseconds.
    pub since: i64,
}

/// The request of `outbox.send`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SendRequest {
    pub chat: ChatRef,
    pub parts: Vec<Part>,
    /// The same one again gives the same ticket, whatever else is asked.
    pub client_token: String,
    /// The `id` of the delivery this answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// A message of the same chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// The host tries again what surely did not leave.
    #[serde(default)]
    pub retry: bool,
    #[serde(default)]
    pub if_parked: IfParked,
    /// This plugin's `message-band` for the new message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<Node>,
}

impl SendRequest {
    pub fn new(chat: ChatRef, client_token: impl Into<String>, parts: Vec<Part>) -> Self {
        Self {
            chat,
            parts,
            client_token: client_token.into(),
            cause: None,
            reply_to: None,
            retry: false,
            if_parked: IfParked::Wait,
            band: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IfParked {
    /// For the user's click.
    #[default]
    Wait,
    /// It ends, as `held`.
    Fail,
}

/// One message of a send.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    #[serde(flatten)]
    pub what: PartContent,
    /// The message it copies, for a send whose cause is a confirmation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<MessageRef>,
}

impl From<PartContent> for Part {
    fn from(what: PartContent) -> Self {
        Self { what, of: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "kebab-case"
)]
pub enum PartContent {
    /// Never with a link preview nor mentions.
    Text { text: String },
    Image {
        blob: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    Video {
        blob: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
        #[serde(default)]
        gif: bool,
    },
    Audio {
        blob: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// A voice message, not a sound file.
        #[serde(default)]
        voice: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds: Option<u32>,
        /// With one, a voice message goes as it is; without, the host makes
        /// it from the sound.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        waveform: Vec<u8>,
    },
    Document {
        blob: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    Location {
        latitude: f64,
        longitude: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
}

/// The request of `outbox.status` for a send of the plugin's own, by its
/// ticket or its token, and of `outbox.withdraw`, which waits for nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SendStatus {
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_token: Option<String>,
    /// Answers once every part ended, or after this long.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
}

impl SendStatus {
    pub fn of_ticket(account: impl Into<String>, ticket: impl Into<String>) -> Self {
        Self {
            account: account.into(),
            ticket: Some(ticket.into()),
            client_token: None,
            wait_ms: None,
        }
    }

    pub fn of_token(account: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            account: account.into(),
            ticket: None,
            client_token: Some(token.into()),
            wait_ms: None,
        }
    }
}

/// A send of the plugin's own: the answer of `outbox.send` and of
/// `outbox.status`, and what `ticket.changed` brings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SendTicket {
    pub ticket: String,
    pub client_token: String,
    pub chat: ChatRef,
    pub state: TicketState,
    /// Unix milliseconds, as every moment here.
    pub created_at: i64,
    pub updated_at: i64,
    /// One for each part of the send, in order.
    pub parts: Vec<PartStatus>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
    /// Only for a send that goes in the paced line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<Pace>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartStatus {
    pub state: PartState,
    /// The new message, once it has an id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<MessageRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
    /// Who cancelled it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<CancelledBy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartState {
    Waiting,
    /// Handed to WhatsApp, which has not answered.
    Sending,
    Sent,
    /// It surely did not leave.
    Failed,
    Cancelled,
    /// It may have left, and is never sent again. Also what a state this
    /// version does not know is read as.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CancelledBy {
    User,
    /// Also the host, for a plugin that was turned off or a cause that ended.
    #[serde(other)]
    Plugin,
}

/// Where a send stands in the account's paced line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Pace {
    /// None once the ticket ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<PacePhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<BlockedBy>,
    /// When it should go, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest: Option<Rest>,
    /// The user switched the pace off for this kind of send: no preparation,
    /// intervals, quotas or rest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpaced: bool,
    /// Only for a send that is prepared.
    #[serde(default, flatten, skip_serializing_if = "Option::is_none")]
    pub preparation: Option<Preparation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PacePhase {
    WaitingTurn,
    Preparing,
    WaitingLimits,
    Backoff,
    #[serde(other)]
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockedBy {
    Offline,
    Clock,
    Prepare,
    AccountInterval,
    ChatInterval,
    NoHistory,
    QuotaMinute,
    QuotaHour,
    QuotaDay,
    RetryBackoff,
    /// Outside the sending hours, a closed day too.
    QuietWindow,
    Sleep,
    LongBreak,
    ShortBreak,
    /// WhatsApp refused a send for its rate; the user starts it again.
    RateRefused,
    /// The user stopped the plugins' sends.
    Paused,
    /// The limit of this plugin, for the account or the chat.
    PluginCap,
    /// The day's limit of chats where nobody wrote lately.
    ColdChats,
    #[serde(other)]
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rest {
    /// `quiet-window`, `sleep`, `long-break` or `short-break`.
    pub kind: String,
    /// Unix milliseconds.
    pub until: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Preparation {
    pub prep_started_at: i64,
    pub prepared_at: i64,
    #[serde(default)]
    pub read_words: u32,
    #[serde(default)]
    pub read_messages: u32,
    #[serde(default)]
    pub capped: bool,
    #[serde(default)]
    pub no_history: bool,
    /// By the name of each: `read`, `think`, `reflect`, `typing`, `correct`,
    /// `media`.
    #[serde(default)]
    pub components_ms: BTreeMap<String, u64>,
}

/// The answer of `outbox.withdraw`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Withdrawn {
    /// False once it was too late.
    pub withdrawn: bool,
    pub ticket: SendTicket,
}

/// The payload of the event `ticket.changed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TicketChanged {
    pub ticket: SendTicket,
}

/// What a plugin sets at `forward.destination@1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Destinations {
    pub rows: Vec<Destination>,
}

/// A place the user can forward to. With an `account` it is a chip, and the
/// user picks chats of that account; without, it takes the messages itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Destination {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<Label>,
    /// Needed without an `account`, whose own name is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<Label>,
    /// The host fills `{account}` in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Label>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Prompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts: Option<Accepts>,
    /// Why a selection is not accepted. The host fills `{kinds}` in.
    #[serde(default, rename = "else", skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<Label>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub label: Label,
    /// Characters it takes.
    pub max: u32,
}

/// What the host checks of the messages before the user can send them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Accepts {
    /// The kinds of [`Content`]; without it, all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    /// `false`: no message that is seen once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_once: Option<bool>,
    /// Of all the files together, as their senders declared them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// The payload of a `forward.confirmed` delivery. The `id` of the delivery is
/// the `cause` of what the plugin does about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardConfirmed {
    /// The [`Destination`] the user picked.
    pub row: String,
    pub from: ChatRef,
    /// Ids of messages of that chat, in its order.
    pub messages: Vec<String>,
    /// The chats picked, for a row with an account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<ForwardTo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardTo {
    pub chat: ChatRef,
    /// As the dialog showed it.
    pub title: String,
}

/// What a plugin sets at `composer.mention@1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mentions {
    /// `@`, the only one there is.
    pub trigger: String,
    pub section: Label,
    pub note: Label,
    pub items: Vec<MentionItem>,
    /// Drawn above the message box while one is named; the host fills
    /// `{name}` in.
    pub line: Label,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionItem {
    pub id: String,
    pub name: String,
    /// A contact's message that names it matches too.
    #[serde(default)]
    pub contacts: bool,
}

/// What a plugin sets at `chat-badge@1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Badge {
    pub icon: String,
    pub tip: Label,
}

/// What an `intercept` makes of a text the user sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "kebab-case")]
pub enum Interception {
    /// It is an ordinary message.
    Continue,
    /// It never goes to the chat.
    Stop {
        #[serde(default)]
        restore: RestoreText,
        /// Shown above the message box, with `original`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Label>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreText {
    /// The plugin has the text; the message box is empty.
    None,
    /// The text is in the message box again.
    #[default]
    Original,
}

/// The request of `composer.compare-and-set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareAndSet {
    pub chat: ChatRef,
    pub text: String,
    /// It writes only over one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expect: Vec<String>,
    /// It writes always; needs a `cause`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<How>,
    /// The `id` of the `ui.action` this answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum How {
    Replace,
    Append,
}

/// The request of `ui.copy`. `cause` is the `id` of the `ui.action` this
/// answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyText {
    pub text: String,
    pub cause: String,
}

/// The request of `http.fetch`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Fetch {
    pub url: Address,
    pub method: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Body>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// The answer's body is cut here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

/// The `secret@1` setting that holds an address the user typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub setting: String,
    /// For a field of a `list@1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Body {
    Json { json: Value },
    Text { text: String, mime: String },
    Form { form: Vec<FormField> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "kebab-case")]
pub enum FormField {
    Text {
        name: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
    },
    File {
        name: String,
        blob: String,
        file_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
    },
}

/// The answer of `http.fetch`, whatever its status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Fetched {
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub body: String,
}

/// The request of `process.run`: a command the manifest names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Run {
    pub command: String,
    pub args: Vec<Argument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Bytes of each output; the rest is dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Argument {
    Text(String),
    /// Becomes the path of a private file with this text, deleted when the
    /// command ends.
    File {
        file: String,
    },
}

impl From<&str> for Argument {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

/// The answer of `process.run`, also for a command that failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    /// Null when the system ended it.
    pub exit: Option<i64>,
    pub stdout: String,
    pub stderr: String,
}

/// The request of `process.file`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiveFile {
    pub blob: String,
    pub name: String,
}

/// The answer of `process.file`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GivenFile {
    pub path: String,
}

impl Record {
    /// A plain record; the other fields can be filled in after.
    pub fn new(at: RecordRef, value: Value) -> Self {
        Self {
            at,
            value,
            if_absent: false,
            if_present: false,
            blobs: BTreeMap::new(),
            share: None,
            state: None,
            source: None,
        }
    }
}

impl RecordRef {
    pub fn new(owner: Owner, key: impl Into<String>) -> Self {
        Self {
            account: None,
            owner,
            key: key.into(),
        }
    }

    /// Of an account, about none of its chats.
    pub fn of_account(account: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            account: Some(account.into()),
            owner: Owner::None(NoOwner::None),
            key: key.into(),
        }
    }
}

#[cfg(test)]
mod tests;
