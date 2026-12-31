//! What hooks answer, and what the host writes on a card itself.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use super::FINDINGS;
use super::ports::Failure;
use super::ticket::{Finding, HOST, Hook, Level};
use crate::plugins::types::{Error, Interception, Label, code};

/// The ids of the host's findings about a guard start with this.
pub(super) const UNCHECKED: &str = "unchecked:";

/// What a `transform` answers.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "verdict", rename_all = "kebab-case")]
pub enum Verdict {
    Continue {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        mentions: Option<Vec<String>>,
    },
    Stop {
        #[serde(default)]
        reason: Option<Label>,
    },
    Park {
        reason: Label,
    },
}

impl Verdict {
    pub fn read(answer: Value) -> Result<Self, Error> {
        let verdict = serde_json::from_value(answer).map_err(|_| not_understood())?;
        if matches!(&verdict, Self::Continue { text: Some(text), .. } if text.trim().is_empty()) {
            return Err(Error::new(code::FAILED, "the hook answered an empty text"));
        }
        Ok(verdict)
    }
}

/// What an `intercept` answers.
pub(super) fn interception(answer: Value) -> Result<Interception, Error> {
    serde_json::from_value(answer).map_err(|_| not_understood())
}

/// What a `guard` answers.
pub fn findings(by: &str, answer: Value) -> Result<Vec<Finding>, Error> {
    #[derive(Deserialize)]
    struct Answer {
        findings: Vec<Found>,
    }
    #[derive(Deserialize)]
    struct Found {
        id: String,
        level: Level,
        text: Label,
        #[serde(default)]
        answer: Option<Label>,
    }
    let answer: Answer = serde_json::from_value(answer).map_err(|_| not_understood())?;
    if answer.findings.len() > FINDINGS {
        return Err(not_understood());
    }
    let mut findings: Vec<Finding> = Vec::with_capacity(answer.findings.len());
    for found in answer.findings {
        // Two with one id could not be told apart when one is accepted.
        if found.id.is_empty() || findings.iter().any(|known| known.id == found.id) {
            return Err(not_understood());
        }
        findings.push(Finding {
            by: by.to_owned(),
            id: found.id,
            level: found.level,
            text: found.text,
            answer: found.answer,
            accepted_at: None,
        });
    }
    Ok(findings)
}

fn not_understood() -> Error {
    Error::new(code::FAILED, "the hook's answer was not understood")
}

/// What a failure says to the user.
pub(super) fn reason(error: &Error) -> Option<Label> {
    let reason = error.detail.as_ref()?.get("reason")?;
    Label::deserialize(reason).ok()
}

/// The mentions a text still names. Nobody is told of one that is not in it.
pub(super) fn named(text: &str, mentions: &[String]) -> Vec<String> {
    let names = |user: &str| {
        text.match_indices('@').any(|(at, _)| {
            !text[..at].ends_with(char::is_alphanumeric)
                && text[at + 1..]
                    .strip_prefix(user)
                    .is_some_and(|after| !after.starts_with(|next: char| next.is_ascii_digit()))
        })
    };
    mentions
        .iter()
        .filter(|id| {
            let user = id.split('@').next().unwrap_or_default();
            !user.is_empty() && names(user)
        })
        .cloned()
        .collect()
}

fn host(id: &str, level: Level, text: Label, answer: Option<&str>) -> Finding {
    Finding {
        by: HOST.to_owned(),
        id: id.to_owned(),
        level,
        text,
        answer: answer.map(Label::from),
        accepted_at: None,
    }
}

fn with_plugin(key: &str, name: &str) -> Label {
    Label::Key {
        key: key.to_owned(),
        args: BTreeMap::from([("plugin".to_owned(), name.into())]),
    }
}

pub(super) fn interrupted() -> Finding {
    let text = "Parlo closed before this was sent.".into();
    host("interrupted", Level::Warn, text, None)
}

/// What a text says that the tone guard held before it was a plugin: once it
/// was blocked, and while it was still being checked. As a ticket keeps them.
pub(in crate::plugins) fn converted() -> [String; 2] {
    let text = "Held by the tone guard".into();
    let held = host("converted", Level::Stop, text, Some("Send anyway"));
    let blocked = serde_json::json!([held]);
    [
        blocked.to_string(),
        serde_json::json!([held, interrupted()]).to_string(),
    ]
}

/// A plugin answered a click with a text nobody was shown.
pub(super) fn changed() -> Finding {
    let text = "The text changed after you clicked. Read it before you send it.";
    host("changed", Level::Warn, text.into(), None)
}

pub(super) fn turned_off(name: &str) -> Finding {
    let text = with_plugin("{plugin} was turned off while it checked this.", name);
    host("interrupted", Level::Warn, text, None)
}

pub(super) fn maybe_sent() -> Finding {
    let text = "Parlo closed while this was being sent. Look in the chat before you send it again.";
    host(
        "maybe-sent",
        Level::Stop,
        text.into(),
        Some("Send it again"),
    )
}

pub(super) fn refused(why: Failure) -> Finding {
    host("refused", Level::Warn, why.why, None)
}

/// An answer that waited too long for its pace.
pub(super) fn late() -> Finding {
    let text = "This waited too long to be sent by itself.";
    host("late", Level::Warn, text.into(), None)
}

/// What a plugin hears when nobody can answer for what stopped its send. The
/// words are the host's: a finding says things of another plugin.
pub(super) fn held() -> Error {
    Failure::new(code::HELD, "A check in Parlo stopped it.").error()
}

pub(super) fn picture() -> Finding {
    let text = "The pasted picture was not saved. Edit to get the text back.";
    host("picture", Level::Stop, text.into(), None)
}

pub const NOT_SAVED: &str = "Parlo could not save this, so it was not sent.";

pub(super) fn not_saved() -> Finding {
    host("not-saved", Level::Warn, NOT_SAVED.into(), None)
}

/// A guard that could not check, under `on-error = park`.
pub(super) fn unchecked(hook: &Hook, why: Option<Label>) -> Finding {
    host(
        &format!("{UNCHECKED}{}", hook.plugin),
        Level::Unchecked,
        why.unwrap_or_else(|| with_plugin("{plugin} could not check this.", &hook.name)),
        hook.answerable.then_some("Send unchecked"),
    )
}

/// Why a ticket waits for a transform that could not answer.
pub(super) fn no_answer(hook: &Hook, why: Option<Label>) -> Label {
    why.unwrap_or_else(|| with_plugin("{plugin} did not answer.", &hook.name))
}
