//! What the plugin keeps.

use parlo_plugin_types::{ChatRef, Owner, RecordRef, TicketRef};
use serde::{Deserialize, Serialize};

use crate::Compiled;
use crate::decisions::Set;
use crate::scenario::Failure;

/// Of the app: the global scenario's questions in use ([`InUse`]).
pub(crate) const IN_USE: &str = "in-use";
/// Of the app: the last compilation of the global scenario that failed
/// ([`crate::scenario::Failure`]).
pub(crate) const FAILED: &str = "failed";
/// Of a chat: what became of its own scenario ([`Kept`]). Clearing the chat
/// drops it, and the scenario, a setting, is compiled again when needed.
pub(crate) const COMPILED: &str = "compiled";
/// Of a held send: why ([`Held`]).
pub(crate) const HELD: &str = "held";
/// Of a held send: the suggestion, a text.
pub(crate) const REWRITE: &str = "rewrite";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) struct InUse {
    #[serde(default, deserialize_with = "crate::lenient")]
    pub compiled: Option<Compiled>,
    #[serde(default)]
    pub threshold_model: String,
}

/// The questions of a chat's own scenario. Its owner says whose: no other
/// record names the chat, or holds its scenario.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Kept {
    /// In use, maybe for an older classifier.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub compiled: Option<Compiled>,
    /// The last compilation that failed.
    #[serde(default)]
    pub failed: Option<Failure>,
}

/// Why a send is held. Parlo writes `reason` and `scenario` itself for the
/// texts the tone guard held before it was a plugin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Held {
    /// A report ([`crate::report::Report::parse`]), or an earlier build's
    /// words.
    #[serde(default)]
    pub reason: Option<String>,
    /// The chat's own scenario that judged it.
    #[serde(default)]
    pub scenario: Option<String>,
    /// Why it could not be judged.
    #[serde(default)]
    pub error: Option<String>,
    /// The questions as they were asked.
    #[serde(default)]
    pub questions: Option<Set>,
}

pub(crate) fn of_app(key: &str) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::default(),
        key: key.to_owned(),
    }
}

pub(crate) fn of_chat(chat: &ChatRef) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Chat(chat.clone()),
        key: COMPILED.to_owned(),
    }
}

pub(crate) fn of_ticket(ticket: &TicketRef, key: &str) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Ticket(ticket.clone()),
        key: key.to_owned(),
    }
}
