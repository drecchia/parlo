//! What the outbox needs done, and what it is told came of it.

use std::path::PathBuf;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::Value;

use super::caps::{Caps, Held};
use super::ticket::{Hook, Kind, Made, Quote, Ticket};
use crate::plugins::types::{Error, Label, Node, Pace, SendTicket, code};

/// The moment of a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    /// Unix milliseconds, for what is kept.
    pub at: i64,
    /// Since any fixed moment of this process, for deadlines.
    pub clock: Duration,
}

/// Everything beyond the tickets. Each of these returns at once and never
/// calls the outbox back: what comes of it is reported later.
pub trait Outside {
    /// The hooks that cover the ticket now: the transforms in the user's
    /// order, and the guards.
    fn hooks(&mut self, ticket: &Ticket) -> Vec<Hook>;

    /// Calls one. [`super::Outbox::answered`] takes the answer.
    fn call(&mut self, call: HookCall);

    /// The answer of this call is not waited for any more.
    fn cancel(&mut self, call: u64);

    /// The checks upstream makes before a send, made again: the block list, a
    /// chat that can be written to, files that are there. The refusal is for
    /// the user.
    ///
    /// For a plugin's send the user did not release ([`super::Sender::clicked`])
    /// also that the plugin is still on, may still send, and still sees the
    /// chat.
    fn may_send(&mut self, ticket: &Ticket) -> Result<(), Failure>;

    /// Hands it to upstream's own path. Each part ends in one
    /// [`super::Outbox::ended`].
    fn send(&mut self, release: Release);

    /// Asks the window to put a text in the message box, and to keep it as
    /// the chat's draft. [`super::Outbox::returned`] takes the answer.
    fn give_back(&mut self, text: GiveBack);

    fn tell(&mut self, notice: Notice);

    // What only the sends of plugins need.

    /// Whether the account is connected to WhatsApp.
    fn is_connected(&mut self) -> bool;

    /// What this plugin may know of a chat, by its canonical id.
    fn standing(&mut self, plugin: &str, chat: &str) -> Standing;

    /// The account's chat with itself, which is never cold.
    fn is_own(&mut self, chat: &str) -> bool;

    /// Asks WhatsApp whether there is such a number.
    /// [`super::Outbox::looked_up`] takes the answer.
    fn look_up(&mut self, ticket: &str, chat: &str);

    /// What this delivery to the plugin is, unless the outbox knows it as a
    /// confirmation the plugin accepted.
    fn cause(&mut self, plugin: &str, cause: &str) -> Cause;

    /// A file of the plugin's. The host keeps it while
    /// [`super::Outbox::blobs`] names it.
    fn blob(&mut self, plugin: &str, blob: &str) -> Option<Blob>;

    /// The user's limits for this plugin's sends in this account.
    fn caps(&mut self, plugin: &str) -> Caps;

    // The account's pace, whose decisions are not the outbox's.

    /// What to do with what waits now, in order of arrival. Called with no
    /// transaction open.
    fn turn(&mut self, connection: &Connection, line: &Line<'_>, now: Now) -> Turn;

    /// Where a ticket stands, or how an ended one was prepared. None for one
    /// the pace has nothing to say of.
    fn pace(
        &mut self,
        connection: &Connection,
        line: &Line<'_>,
        ticket: &str,
        now: Now,
    ) -> Option<Pace>;

    /// Enters the part [`Self::turn`] just named in the ledger, inside the
    /// transaction that marks it as sending. It is never given back. False when
    /// something changed since: then nothing is written, and it is asked again.
    fn reserve(&mut self, connection: &Connection) -> rusqlite::Result<bool>;

    /// A send of the user's own leaves, which only pushes the next paced one.
    /// Inside the transaction that marks it.
    fn own(&mut self, connection: &Connection, now: Now) -> rusqlite::Result<()>;

    /// WhatsApp refused a send for its rate: until the user starts the line
    /// again, [`Self::turn`] names none. Inside the transaction that says how
    /// that send ended.
    fn rate_refused(&mut self, connection: &Connection, now: Now) -> rusqlite::Result<()>;

    /// When to try a part again after its `tries`th try. None once they are
    /// used up.
    fn retry_at(&mut self, connection: &Connection, tries: u32, now: Now) -> Option<i64>;
}

/// What waits for the account's pace.
pub struct Line<'a> {
    /// In order of arrival, each with its next part. What is being checked, or
    /// waits for another message of its chat, is not here.
    pub waiting: Vec<InLine<'a>>,
    /// Whether one that is prepared was handed over and has not ended.
    pub busy: bool,
}

pub struct InLine<'a> {
    pub ticket: &'a Ticket,
    pub part: u32,
    /// The user's limit that holds it. The others pass it.
    pub held: Option<Held>,
}

/// What the account's pace says of a [`Line`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Turn {
    /// Nothing until something changes.
    Idle,
    /// Nothing until this moment.
    Wait(i64),
    /// These waited too long.
    Late(Vec<String>),
    /// This one goes now.
    Send { ticket: String, part: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It is there and the plugin sees it.
    Here,
    /// Somebody's number with no chat here.
    Unknown,
    /// Somebody's, and the plugin may not see it. It hears what it would of
    /// [`Self::Unknown`].
    Hidden,
    /// A group the plugin may not see or that is not there, or something
    /// nobody writes to.
    OutOfScope,
}

/// What a delivery is, as the engine knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cause {
    /// Somebody waits at the other end: an open `http` or `cli` delivery.
    Awaited,
    /// A confirmation of the user the plugin has not accepted yet.
    Unanswered,
    /// The user's action, in this chat.
    Gesture(String),
    /// It ended, failed, or is of another kind.
    Over,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blob {
    pub size: u64,
    /// The SHA-256 of what is in it.
    pub hash: Vec<u8>,
}

/// Why something surely did not leave.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// For the plugin.
    pub code: String,
    /// For the user.
    pub why: Label,
    /// Whether it may leave another time as it is.
    pub retryable: bool,
}

impl Failure {
    pub fn new(code: &str, why: impl Into<Label>) -> Self {
        Self {
            code: code.to_owned(),
            why: why.into(),
            retryable: matches!(code, code::OFFLINE | code::UNAVAILABLE | code::RATE_LIMITED),
        }
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    pub(in crate::plugins) fn error(&self) -> Error {
        let mut error = Error::new(&self.code, "it was not sent");
        error.retryable = self.retryable;
        error.detail = Some(serde_json::json!({ "reason": self.why }));
        error
    }
}

impl From<Label> for Failure {
    fn from(why: Label) -> Self {
        Self::new(code::FAILED, why)
    }
}

/// What WhatsApp made of a plugin's message that was stored.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Sent,
    /// It surely did not leave.
    Failed(Failure),
    /// It may have left.
    Unknown,
}

/// A call of a hook: the payload is [`Self::payload`].
#[derive(Clone, Debug, PartialEq)]
pub struct HookCall {
    pub call: u64,
    pub hook: Hook,
    pub ticket: String,
    pub chat: String,
    pub kind: Kind,
    pub text: String,
    pub mentions: Vec<String>,
    /// The guard's findings the user already passed over.
    pub accepted: Vec<String>,
    /// A plugin makes the send: whether the user let it go themselves. None for
    /// what the user wrote.
    pub confirmed: Option<bool>,
    /// When the ticket was made, in Unix milliseconds.
    pub created_at: i64,
}

/// What goes to upstream. Only these parts, and the text only with number 0.
/// Of a plugin's send, one part at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub ticket: String,
    pub chat: String,
    pub kind: Kind,
    pub text: String,
    pub mentions: Vec<String>,
    pub quote: Option<Quote>,
    pub editing: Option<String>,
    pub parts: Vec<(u32, ReleasedPart)>,
    /// None for the user's own.
    pub made_by: Option<MadeBy>,
}

/// What upstream has to know of a plugin's part.
#[derive(Clone, Debug, PartialEq)]
pub struct MadeBy {
    pub plugin: String,
    /// The id of the message, when this is another try of it.
    pub message: Option<String>,
    /// The plugin's `message-band`, stored in the transaction of its row.
    pub band: Option<Node>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReleasedPart {
    Text,
    File {
        path: PathBuf,
        document: bool,
        view_once: bool,
    },
    Picture {
        width: u32,
        height: u32,
        view_once: bool,
        png: Vec<u8>,
    },
    /// Without a link preview, prepared as the composer does.
    Made(Box<Made>),
}

/// How a part ended.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// Its message is stored, or its edit accepted or superseded. For a
    /// plugin's, [`super::Outbox::settled`] says the rest.
    Done,
    /// The user cancelled the upload.
    Cancelled,
    /// It did not leave.
    Failed(Failure),
}

#[derive(Clone, Debug, PartialEq)]
pub struct GiveBack {
    pub ticket: String,
    pub chat: String,
    pub text: String,
    pub mentions: Vec<String>,
    pub quote: Option<Quote>,
    pub editing: Option<String>,
    pub parts: Vec<ReleasedPart>,
    /// Said with it.
    pub reason: Option<Label>,
}

/// Why the box did not take a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoBox {
    /// Something is in it.
    Busy,
    /// Its chat is not on screen.
    NotOpen,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    /// It waits for the user. A toast says so when its chat is not on screen.
    Parked { ticket: String, chat: String },
    /// Edit found the box in use, or the chat closed.
    NotGivenBack { ticket: String, why: NoBox },
    /// A text went without this plugin's check, or without its change.
    Skipped {
        plugin: String,
        name: String,
        reason: Option<Label>,
    },
    /// This guard checked again.
    Checked { plugin: String },
    /// The answer of the call of `outbox.restore` that carried this number.
    Restored {
        reply: u64,
        result: Result<(), Error>,
    },
    /// Its records go with it, and so do its trees.
    Ended { ticket: String },
    /// A plugin wrote something for the user to send. The card opens over the
    /// chat only when they asked for it there; else the chat's row says so.
    Proposed {
        ticket: String,
        chat: String,
        plugin: String,
        asked: bool,
    },
    /// The answer of the `outbox.status` that waited and carried this number.
    Status {
        reply: u64,
        result: Result<Box<SendTicket>, Error>,
    },
}

impl HookCall {
    pub fn payload(&self, account: &str) -> Value {
        let mut payload = serde_json::json!({
            "stage": match self.hook.stage {
                super::Stage::Intercept => "intercept",
                super::Stage::Transform => "transform",
                super::Stage::Guard => "guard",
            },
            "ticket": self.ticket,
            "chat": { "account": account, "chat": self.chat },
            "kind": self.kind,
            "text": self.text,
            "mentions": self.mentions,
            "created-at": self.created_at,
        });
        if !self.accepted.is_empty() {
            payload["accepted"] = self.accepted.as_slice().into();
        }
        // Not which plugin: this one does not learn here what else there is.
        if let Some(confirmed) = self.confirmed {
            payload["sender"] = serde_json::json!({ "confirmed": confirmed });
        }
        payload
    }
}
