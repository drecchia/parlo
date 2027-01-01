//! What a ticket holds.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::PATIENCE;
use crate::plugins::types::{
    self, CancelledBy, Error, IfParked, Label, MessageRef, Node, PartContent, code,
};

/// Who wrote a finding of the host's own.
pub const HOST: &str = "host";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Text,
    Edit,
    /// Files and pasted pictures, with or without a caption.
    Media,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Hooks look at it. Later sends of the chat wait for it.
    Checking,
    /// It waits only for older ones of its chat.
    Queued,
    /// It may have left.
    Sending,
    /// It waits for the user, and nothing waits for it.
    Parked,
}

/// One send that waits: the user's, from the composer, or a plugin's.
#[derive(Clone, Debug, PartialEq)]
pub struct Ticket {
    pub id: String,
    /// The order the sends were made in.
    pub(super) seq: i64,
    /// The canonical id.
    pub chat: String,
    pub kind: Kind,
    pub state: State,
    /// The transform that runs or that it waits for.
    pub holder: Option<String>,
    /// The transforms that are done with it.
    pub(super) passed: Vec<String>,
    /// The guards were called: no transform changes the text any more.
    pub(super) transformed: bool,
    /// What the user wrote.
    pub typed: String,
    pub typed_mentions: Vec<String>,
    /// What would go out.
    pub text: String,
    pub mentions: Vec<String>,
    pub quote: Option<Quote>,
    /// The message an edit is for.
    pub editing: Option<String>,
    /// Why its holder parked it.
    pub reason: Option<Label>,
    pub findings: Vec<Finding>,
    /// The guards that had their say, and when the last one did.
    pub(super) checked_by: Vec<String>,
    pub(super) checked_at: Option<i64>,
    pub created_at: i64,
    /// Of the user's, what has not left yet. Of a plugin's, every part until
    /// the last one ends.
    pub parts: Vec<Part>,
    /// None when the user wrote it.
    pub sender: Option<Box<Sender>>,
}

/// What a plugin's send has besides.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Sender {
    pub plugin: String,
    /// None for a proposal without one.
    pub token: Option<String>,
    pub cause: Option<String>,
    pub way: Way,
    pub retry: bool,
    pub if_parked: IfParked,
    /// The plugin's `message-band` for the new messages.
    pub band: Option<Node>,
    /// The user released it on its card: from then on it is a send of theirs.
    #[serde(default)]
    pub clicked: bool,
    /// Its number has no chat here that the plugin may see, and WhatsApp has
    /// to be asked first.
    #[serde(default)]
    pub ask: Option<Ask>,
    /// How often a part of it was handed over.
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub retry_at: Option<i64>,
    /// Up to where the sends of its plugin had been ended as it was made. See
    /// `Ended` in `plugins::install::registry`.
    #[serde(default)]
    pub ended: i64,
    pub updated_at: i64,
}

/// What lets a plugin's send leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Way {
    /// Only the user's click on its card.
    Proposed,
    /// What the user confirmed in the Forward dialog, until this moment.
    Confirmed { until: i64 },
    /// Somebody waits for it at the other end of a request. It ends with that.
    Awaited,
    /// It answers what somebody else wrote in the last 24 hours.
    Answer,
    /// Nothing but its capability: in the account's one line.
    Paced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ask {
    /// There is no chat with that number.
    Unknown,
    /// There is one the plugin may not see. It ends as a number that is not on
    /// WhatsApp, after the same time.
    Hidden,
}

impl Sender {
    /// Whether it is a send of the user's own: it waits for no pace, and what
    /// they write next in that chat goes after it.
    pub fn is_users(&self) -> bool {
        self.clicked || matches!(self.way, Way::Confirmed { .. })
    }

    /// Whether it leaves under the pace and the limits of plugins.
    pub fn is_paced(&self) -> bool {
        !self.clicked && matches!(self.way, Way::Awaited | Way::Answer | Way::Paced)
    }

    /// Whether it goes on when Parlo starts again. What waits for a click then
    /// is what the user was there for.
    pub(super) fn goes_on(&self) -> bool {
        !self.clicked && self.way != Way::Proposed
    }

    /// Whether it ends instead of waiting for a click.
    pub(super) fn ends_when_held(&self) -> bool {
        !self.clicked
            && self.way != Way::Proposed
            && (self.way == Way::Awaited || self.if_parked == IfParked::Fail)
    }
}

/// The message it answers; `chat` when that is in another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quote {
    pub id: String,
    pub chat: Option<String>,
}

/// One message to be. The text, the quote and the edit go with number 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub number: u32,
    pub state: PartState,
    pub kind: PartKind,
    /// The message it became, known just before that is stored.
    pub(super) message: Option<String>,
    /// Why a plugin's part failed.
    pub error: Option<Error>,
    pub by: Option<CancelledBy>,
    /// How often a plugin's part was handed over.
    pub(super) tries: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartState {
    Waiting,
    Sending,
    /// Parlo ended while it was being sent.
    Unknown,
    Failed,
    /// A plugin's: its message is in the archive, and WhatsApp has not
    /// answered yet.
    Stored,
    /// A plugin's: WhatsApp took it.
    Sent,
    /// A plugin's.
    Cancelled,
}

impl PartState {
    /// Whether nothing more comes of a plugin's part.
    pub fn is_over(self) -> bool {
        !matches!(self, Self::Waiting | Self::Sending | Self::Stored)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PartKind {
    /// The text itself, or the edit.
    Text,
    /// A file, by reference: it stays where the user has it.
    File {
        path: PathBuf,
        document: bool,
        view_once: bool,
    },
    /// Pasted pixels, kept as PNG in the archive.
    Picture {
        width: u32,
        height: u32,
        view_once: bool,
        /// Its bytes are in the archive. No hook is called before.
        stored: bool,
    },
    /// A plugin's.
    Made(Box<Made>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Made {
    pub what: PartContent,
    /// The message it copies, when the user confirmed that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<MessageRef>,
    /// Bytes of its file.
    #[serde(default)]
    pub size: u64,
}

impl Made {
    pub fn blob(&self) -> Option<&str> {
        blob_of(&self.what)
    }

    /// The text or the caption.
    pub fn words(&self) -> Option<&str> {
        match &self.what {
            PartContent::Text { text } => Some(text),
            PartContent::Image { caption, .. }
            | PartContent::Video { caption, .. }
            | PartContent::Document { caption, .. } => {
                caption.as_deref().filter(|caption| !caption.is_empty())
            }
            PartContent::Audio { .. } | PartContent::Location { .. } => None,
        }
    }

    fn say(&mut self, words: &str) {
        match &mut self.what {
            PartContent::Text { text } => words.clone_into(text),
            PartContent::Image { caption, .. }
            | PartContent::Video { caption, .. }
            | PartContent::Document { caption, .. } => *caption = Some(words.to_owned()),
            PartContent::Audio { .. } | PartContent::Location { .. } => {}
        }
    }
}

pub(super) fn blob_of(part: &PartContent) -> Option<&str> {
    match part {
        PartContent::Image { blob, .. }
        | PartContent::Video { blob, .. }
        | PartContent::Audio { blob, .. }
        | PartContent::Document { blob, .. } => Some(blob),
        PartContent::Text { .. } | PartContent::Location { .. } => None,
    }
}

pub(super) fn over() -> Error {
    Error::new(code::CANCELLED, "what this answers is over")
}

impl Part {
    pub(super) fn new(number: u32, kind: PartKind) -> Self {
        Self {
            number,
            state: PartState::Waiting,
            kind,
            message: None,
            error: None,
            by: None,
            tries: 0,
        }
    }

    pub fn made(&self) -> Option<&Made> {
        match &self.kind {
            PartKind::Made(made) => Some(made),
            _ => None,
        }
    }

    pub(super) fn fail(&mut self, error: Error) {
        self.state = PartState::Failed;
        self.error = Some(error);
    }

    /// It goes again. What went wrong is told until it left.
    pub(super) fn wait_again(&mut self, error: Error) {
        self.state = PartState::Waiting;
        self.error = Some(error);
    }

    /// Nobody took it back, but what it was for is over.
    pub(super) fn call_off(&mut self) {
        self.cancel(CancelledBy::Plugin);
        self.error = Some(over());
    }

    pub(super) fn cancel(&mut self, by: CancelledBy) {
        self.state = PartState::Cancelled;
        self.error = None;
        self.by = Some(by);
    }

    pub(super) fn is_picture(&self) -> bool {
        matches!(self.kind, PartKind::Picture { .. })
    }
}

/// What a guard found, or the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Finding {
    /// The guard's plugin, or [`HOST`].
    pub by: String,
    pub id: String,
    pub level: Level,
    pub text: Label,
    /// The label of the click that accepts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Label>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Stop,
    Unchecked,
    Warn,
}

impl Finding {
    /// Whether it needs a click of its own. Without an `answer` to click, the
    /// text can only be edited or deleted.
    pub fn stops(&self) -> bool {
        self.accepted_at.is_none() && self.level != Level::Warn
    }

    pub(super) fn is(&self, by: &str, id: &str) -> bool {
        self.by == by && self.id == id
    }

    /// Of the host, about what happened to the ticket and not about its text.
    pub(super) fn passing(&self) -> bool {
        self.by == HOST && !self.id.starts_with(super::verdict::UNCHECKED)
    }
}

impl Ticket {
    /// One that waits for the user, for a demo to draw.
    #[cfg(any(test, feature = "demo"))]
    pub fn made_up(id: &str, chat: &str, text: &str, findings: Vec<Finding>) -> Self {
        Self {
            id: id.to_owned(),
            seq: 0,
            chat: chat.to_owned(),
            kind: Kind::Text,
            state: State::Parked,
            holder: None,
            passed: Vec::new(),
            transformed: true,
            typed: text.to_owned(),
            typed_mentions: Vec::new(),
            text: text.to_owned(),
            mentions: Vec::new(),
            quote: None,
            editing: None,
            reason: None,
            findings,
            checked_by: Vec::new(),
            checked_at: None,
            created_at: 0,
            parts: vec![Part::new(0, PartKind::Text)],
            sender: None,
        }
    }

    /// Whether the text itself still has to go: a caption left with its file.
    pub fn text_left(&self) -> bool {
        self.sender.is_some() || self.parts.iter().any(|part| part.number == 0)
    }

    /// Whether what is sent to its chat later waits for it. `at` is now.
    pub(super) fn holds_line(&self, at: i64) -> bool {
        match &self.sender {
            None => matches!(self.state, State::Checking | State::Queued),
            // While it waits to try again, the user goes ahead.
            Some(sender) => {
                self.state != State::Parked
                    && sender.is_users()
                    && sender.retry_at.is_none()
                    && self.patient_until().is_none_or(|until| at < until)
                    && self.waits()
            }
        }
    }

    /// Whether anything of it may still be handed over, a part that was once
    /// too.
    pub(super) fn may_leave(&self) -> bool {
        let retries = self.sender.as_ref().is_some_and(|sender| sender.retry);
        self.waits() || retries && self.under_way().is_some()
    }

    /// Whether a part of it was not handed over yet.
    pub fn waits(&self) -> bool {
        self.parts
            .iter()
            .any(|part| part.state == PartState::Waiting)
    }

    /// Until when its chat waits for WhatsApp to answer for the part that was
    /// stored last. None when there is no such part.
    pub(super) fn patient_until(&self) -> Option<i64> {
        let stored = |part: &Part| part.state == PartState::Stored;
        // Nothing else changes it meanwhile.
        let stored_at = self.sender.as_ref()?.updated_at;
        let any = self.parts.iter().any(stored);
        any.then_some(stored_at + PATIENCE)
    }

    /// Whether its next part waits to know how the last one went: so a kill
    /// leaves one in doubt and not several, and another try keeps its place.
    pub(super) fn awaits_an_answer(&self, at: i64) -> bool {
        let retries = self.sender.as_ref().is_some_and(|sender| sender.retry);
        self.patient_until()
            .is_some_and(|until| retries || at < until)
    }

    /// How long what the user confirmed may go on by itself.
    pub(super) fn confirmed_until(&self) -> Option<i64> {
        match self.sender.as_deref()? {
            Sender {
                clicked: false,
                way: Way::Confirmed { until },
                ..
            } => Some(*until),
            _ => None,
        }
    }

    /// Whether upstream has a part of it whose message is not stored yet.
    pub(super) fn in_hand(&self) -> bool {
        self.parts
            .iter()
            .any(|part| part.state == PartState::Sending)
    }

    pub(super) fn is_of(&self, plugin: &str) -> bool {
        self.sender
            .as_ref()
            .is_some_and(|sender| sender.plugin == plugin)
    }

    /// The words of the parts that still have to go, as a guard reads them.
    pub(super) fn words_left(&self) -> String {
        let words: Vec<&str> = self
            .parts
            .iter()
            .filter(|part| part.state == PartState::Waiting)
            .filter_map(|part| part.made()?.words())
            .collect();
        words.join("\n\n")
    }

    /// How many parts have words of their own. A `transform` answers one text,
    /// so with more it could not be told which part that is.
    pub(super) fn worded_parts(&self) -> usize {
        let made = self.parts.iter().filter_map(Part::made);
        made.filter(|made| made.words().is_some()).count()
    }

    /// Puts a text in place of the only one it has.
    pub(super) fn say(&mut self, text: String) {
        for part in &mut self.parts {
            if let PartKind::Made(made) = &mut part.kind
                && made.words().is_some()
            {
                made.say(&text);
            }
        }
        self.text = text;
    }

    /// Where a plugin's send is, by its parts; none once all of them ended.
    pub(super) fn under_way(&self) -> Option<State> {
        let any = |state| self.parts.iter().any(|part| part.state == state);
        if any(PartState::Sending) {
            Some(State::Sending)
        } else if any(PartState::Waiting) {
            Some(match self.state {
                State::Parked => State::Parked,
                State::Checking => State::Checking,
                State::Queued | State::Sending => State::Queued,
            })
        } else {
            any(PartState::Stored).then_some(State::Sending)
        }
    }

    /// What its plugin is told, but for its pace. None for the user's own.
    pub fn answer(&self, account: &str) -> Option<types::SendTicket> {
        let sender = self.sender.as_ref()?;
        let message = |id: &String| MessageRef {
            account: account.to_owned(),
            chat: self.chat.clone(),
            id: id.clone(),
        };
        let state = match self.under_way() {
            None => types::TicketState::Ended,
            Some(State::Checking) => types::TicketState::Checking,
            Some(State::Queued) => types::TicketState::Queued,
            Some(State::Sending) => types::TicketState::Sending,
            Some(State::Parked) => types::TicketState::Parked,
        };
        Some(types::SendTicket {
            ticket: self.id.clone(),
            client_token: sender.token.clone().unwrap_or_default(),
            chat: types::ChatRef {
                account: account.to_owned(),
                chat: self.chat.clone(),
            },
            state,
            created_at: self.created_at,
            updated_at: sender.updated_at,
            parts: self
                .parts
                .iter()
                .map(|part| types::PartStatus {
                    state: match part.state {
                        PartState::Waiting => types::PartState::Waiting,
                        PartState::Sending | PartState::Stored => types::PartState::Sending,
                        PartState::Sent => types::PartState::Sent,
                        PartState::Failed => types::PartState::Failed,
                        PartState::Cancelled => types::PartState::Cancelled,
                        PartState::Unknown => types::PartState::Unknown,
                    },
                    message: part.message.as_ref().map(message),
                    error: part.error.clone(),
                    by: part.by,
                })
                .collect(),
            attempts: sender.attempts,
            retry_at: sender
                .retry_at
                .filter(|_| state != types::TicketState::Ended),
            pace: None,
        })
    }

    /// What was typed, when a hook changed it.
    pub fn original(&self) -> Option<&str> {
        (self.typed != self.text).then_some(&self.typed)
    }

    /// Whether the host's card offers Send. While a transform holds the text,
    /// the host could not say which one it means.
    pub fn can_send(&self) -> bool {
        self.state == State::Parked
            && self.holder.is_none()
            && self
                .findings
                .iter()
                .all(|finding| !finding.stops() || finding.answer.is_some())
    }

    /// Whether the bytes of a pasted picture are still being made.
    pub(super) fn waits_for_a_picture(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part.kind, PartKind::Picture { stored: false, .. }))
    }

    pub(super) fn part(&mut self, number: u32) -> Option<&mut Part> {
        self.parts.iter_mut().find(|part| part.number == number)
    }

    /// Whether the text, the chat or a finding of this ticket is any of the
    /// plugin's business.
    pub(super) fn concerns(&self, plugin: &str) -> bool {
        self.holder.as_deref() == Some(plugin)
            || self.passed.iter().any(|id| id == plugin)
            || self.checked_by.iter().any(|id| id == plugin)
            || self.findings.iter().any(|finding| finding.by == plugin)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Before the others: what it takes never goes to the chat.
    Intercept,
    Transform,
    Guard,
}

/// What decides when a hook cannot answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnError {
    Pass,
    Park,
}

/// A hook that covers a send, as things stand when it is asked about.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    pub plugin: String,
    /// The plugin's name, for the user.
    pub name: String,
    pub stage: Stage,
    pub on_error: OnError,
    /// Whether the user may pass over that this guard could not check.
    pub answerable: bool,
    pub timeout: Duration,
    /// False when the host may not or cannot call it now: a locked chat, a
    /// suspended kind, a plugin that is not running.
    pub reachable: bool,
    /// Why, when that is the plugin's own state and not the chat's.
    pub away: Option<Label>,
}

impl Hook {
    /// What [`Ticket::passed`] keeps of it once it is done: a plugin can have
    /// a hook of each stage.
    pub(super) fn passes_as(&self) -> String {
        match self.stage {
            Stage::Intercept => format!("intercept:{}", self.plugin),
            Stage::Transform | Stage::Guard => self.plugin.clone(),
        }
    }
}
