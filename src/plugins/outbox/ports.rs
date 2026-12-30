//! What the outbox needs done, and what it is told came of it.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::ticket::{Hook, Kind, Quote, Ticket};
use crate::plugins::types::{Error, Label};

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
    fn may_send(&mut self, ticket: &Ticket) -> Result<(), Label>;

    /// Hands it to upstream's own path. Each part ends in one
    /// [`super::Outbox::ended`].
    fn send(&mut self, release: Release);

    /// Asks the window to put a text in the message box, and to keep it as
    /// the chat's draft. [`super::Outbox::returned`] takes the answer.
    fn give_back(&mut self, text: GiveBack);

    fn tell(&mut self, notice: Notice);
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
}

/// What goes to upstream. Only these parts, and the text only with number 0.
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
}

/// How a part ended.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// Its message is stored, or its edit accepted or superseded.
    Done,
    /// The user cancelled the upload.
    Cancelled,
    /// It did not leave. Why, for the user.
    Failed(Label),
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
}

impl HookCall {
    pub fn payload(&self, account: &str) -> Value {
        let mut payload = serde_json::json!({
            "stage": match self.hook.stage {
                super::Stage::Transform => "transform",
                super::Stage::Guard => "guard",
            },
            "ticket": self.ticket,
            "chat": { "account": account, "chat": self.chat },
            "kind": self.kind,
            "text": self.text,
            "mentions": self.mentions,
        });
        if !self.accepted.is_empty() {
            payload["accepted"] = self.accepted.as_slice().into();
        }
        payload
    }
}
