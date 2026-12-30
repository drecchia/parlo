//! What a ticket holds.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::plugins::types::Label;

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

/// One composer Send that waits.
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
    /// What has not left yet.
    pub parts: Vec<Part>,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartState {
    Waiting,
    Sending,
    /// Parlo ended while it was being sent.
    Unknown,
    Failed,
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
}

impl Part {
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
            parts: vec![Part {
                number: 0,
                state: PartState::Waiting,
                kind: PartKind::Text,
                message: None,
            }],
        }
    }

    /// Whether the text itself still has to go: a caption left with its file.
    pub fn text_left(&self) -> bool {
        self.parts.iter().any(|part| part.number == 0)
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
