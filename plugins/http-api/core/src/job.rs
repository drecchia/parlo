//! A queued message: a record of the plugin's that names a send of the host's,
//! whose state it shows.

use parlo_plugin_types::{
    BlockedBy, Error, Pace, PacePhase, PartState, PartStatus, SendTicket, code,
};
use serde::{Deserialize, Serialize};

use crate::form::Kind;

/// How long a job that is over can still be looked up, as the host keeps the
/// token of its send.
pub(crate) const KEEP_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Where a queued message stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Waiting its turn, a connection, or a retry.
    Queued,
    /// Handed to WhatsApp; it can no longer be cancelled.
    Sending,
    Sent,
    Failed,
    Cancelled,
}

impl State {
    pub fn is_final(self) -> bool {
        matches!(self, Self::Sent | Self::Failed | Self::Cancelled)
    }
}

/// Why a job failed, for a program to act on; `error` says it in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// WhatsApp, a check in Parlo or the job itself refused it; trying again
    /// will not help.
    Rejected,
    /// Every attempt met a temporary failure.
    RetriesExhausted,
    /// It may have reached WhatsApp: never sent again on its own.
    OutcomeUnknown,
}

/// The record `job/<id>` of the account that sends it. It belongs to no chat:
/// clearing the chat must not make a repeated request send again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Job {
    /// The chat, canonical.
    pub to: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Bytes of its file.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub size: u64,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
    /// Its place among those that are not over: a clock can be set back. The
    /// older feature's have none, and come first.
    #[serde(default)]
    pub number: u64,
    /// What it says, until the host has it. Its file is the record's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsent: Option<Unsent>,
    /// How it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<Standing>,
}

/// Sorts the jobs that are not over in the order they came.
pub(crate) type At = (u64, i64, String);

fn is_zero(size: &u64) -> bool {
    *size == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Unsent {
    /// How often the plugin had been turned on.
    pub turned_on: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
}

/// How a job stands: what its send says of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Standing {
    pub state: State,
    pub attempts: u32,
    /// The WhatsApp message id, once there is one.
    pub message_id: Option<String>,
    pub error: Option<String>,
    pub failure: Option<Failure>,
    /// Milliseconds since the Unix epoch.
    pub updated_at: i64,
    pub retry_at: Option<i64>,
    pub pacing: Option<Pacing>,
}

/// A job's pacing, as the API shows it. Times are milliseconds since the Unix
/// epoch. `send_at` is an estimate; the check right before the send decides.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pacing {
    /// Only while the job is queued.
    pub phase: Option<String>,
    pub blocked_by: Option<String>,
    pub send_at: Option<i64>,
    /// For the head, while the account rests.
    pub rest: Option<RestNow>,
    /// The fields below exist once the job started preparing.
    pub prep_started_at: Option<i64>,
    pub prepared_at: Option<i64>,
    /// `archive` when received messages were read, else `none`.
    pub read_source: Option<String>,
    pub read_words: Option<u32>,
    pub read_messages: Option<u32>,
    pub capped: Option<bool>,
    pub no_history: Option<bool>,
    pub components_ms: Option<ComponentsMs>,
    /// The user switched the pace off for these messages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpaced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestNow {
    pub kind: String,
    pub until: i64,
}

/// The modelled durations of a job's preparation, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentsMs {
    pub read: u64,
    pub think: u64,
    pub reflect: u64,
    #[serde(rename = "type")]
    pub typing: u64,
    pub correct: u64,
    pub media: u64,
}

impl Standing {
    /// Of a job whose send the host does not have yet, or that it only looks
    /// at: it takes its turn like one behind others.
    pub(crate) fn waiting(updated_at: i64) -> Self {
        Self {
            state: State::Queued,
            attempts: 0,
            message_id: None,
            error: None,
            failure: None,
            updated_at,
            retry_at: None,
            pacing: Some(Pacing {
                phase: Some("waiting_turn".to_owned()),
                ..Pacing::default()
            }),
        }
    }

    pub(crate) fn cancelled(updated_at: i64) -> Self {
        Self {
            state: State::Cancelled,
            pacing: None,
            ..Self::waiting(updated_at)
        }
    }

    pub(crate) fn failed(updated_at: i64, failure: Failure, error: String) -> Self {
        Self {
            state: State::Failed,
            failure: Some(failure),
            error: Some(error),
            pacing: None,
            ..Self::waiting(updated_at)
        }
    }

    /// Nobody can say what became of it, so it is never sent again.
    pub(crate) fn unknown(updated_at: i64) -> Self {
        Self::failed(updated_at, Failure::OutcomeUnknown, MAYBE_SENT.to_owned())
    }

    /// How a send stands. Each job is a send of one part.
    pub(crate) fn of(ticket: &SendTicket) -> Self {
        let part = ticket.parts.first();
        let (state, failure) = match part {
            None => (State::Failed, Some(Failure::OutcomeUnknown)),
            Some(part) => match part.state {
                PartState::Waiting => (State::Queued, None),
                PartState::Sending => (State::Sending, None),
                PartState::Sent => (State::Sent, None),
                PartState::Cancelled => (State::Cancelled, None),
                PartState::Unknown => (State::Failed, Some(Failure::OutcomeUnknown)),
                PartState::Failed if part.error.as_ref().is_some_and(|error| error.retryable) => {
                    (State::Failed, Some(Failure::RetriesExhausted))
                }
                PartState::Failed => (State::Failed, Some(Failure::Rejected)),
            },
        };
        Self {
            state,
            attempts: ticket.attempts,
            message_id: part.and_then(|part| Some(part.message.as_ref()?.id.clone())),
            error: match state {
                State::Sent => None,
                _ => words(part, failure),
            },
            failure,
            updated_at: ticket.updated_at,
            retry_at: ticket.retry_at.filter(|_| state == State::Queued),
            pacing: pacing(ticket.pace.as_ref(), state),
        }
    }
}

/// When only the archive can tell, and it does not.
const MAYBE_SENT: &str =
    "Parlo stopped while this message was sending: it may or may not have gone out.";

fn words(part: Option<&PartStatus>, failure: Option<Failure>) -> Option<String> {
    let error = part.and_then(|part| part.error.as_ref());
    match error {
        // Whoever cancelled it knows.
        Some(error) if error.code == code::CANCELLED => None,
        Some(error) => Some(error_text(error)),
        None => (failure == Some(Failure::OutcomeUnknown)).then(|| MAYBE_SENT.to_owned()),
    }
}

/// Why it was not sent. The host's own words name nobody.
pub(crate) fn error_text(error: &Error) -> String {
    match error.code.as_str() {
        code::BLOCKED => "The contact is blocked.",
        code::READ_ONLY => "Nobody can write in this chat now.",
        code::HELD => "Held by a check in Parlo.",
        code::NOT_ON_WHATSAPP => "This number is not on WhatsApp.",
        code::OUT_OF_SCOPE => "Parlo has no such chat.",
        _ if error.message.is_empty() => return error.code.clone(),
        _ => return error.message.clone(),
    }
    .to_owned()
}

fn pacing(pace: Option<&Pace>, state: State) -> Option<Pacing> {
    if state != State::Queued {
        // What it prepared stays; where it stood does not.
        let pace = pace.filter(|pace| pace.unpaced || pace.preparation.is_some())?;
        return Some(prepared(pace));
    }
    let Some(pace) = pace else {
        // A check still looks at it.
        return Standing::waiting(0).pacing;
    };
    Some(Pacing {
        phase: match pace.phase {
            Some(PacePhase::WaitingTurn) => Some("waiting_turn"),
            Some(PacePhase::Preparing) => Some("preparing"),
            Some(PacePhase::WaitingLimits) => Some("waiting_limits"),
            Some(PacePhase::Backoff) => Some("backoff"),
            Some(PacePhase::Unsupported) | None => None,
        }
        .map(str::to_owned),
        blocked_by: pace.blocked_by.and_then(blocked_by).map(str::to_owned),
        send_at: pace.send_at,
        rest: pace.rest.as_ref().map(|rest| RestNow {
            kind: rest.kind.replace('-', "_"),
            until: rest.until,
        }),
        ..prepared(pace)
    })
}

fn prepared(pace: &Pace) -> Pacing {
    let mut pacing = Pacing {
        unpaced: pace.unpaced,
        ..Pacing::default()
    };
    if let Some(done) = &pace.preparation {
        let part = |name: &str| done.components_ms.get(name).copied().unwrap_or(0);
        pacing.prep_started_at = Some(done.prep_started_at);
        pacing.prepared_at = Some(done.prepared_at);
        let source = if done.read_messages > 0 {
            "archive"
        } else {
            "none"
        };
        pacing.read_source = Some(source.to_owned());
        pacing.read_words = Some(done.read_words);
        pacing.read_messages = Some(done.read_messages);
        pacing.capped = Some(done.capped);
        pacing.no_history = Some(done.no_history);
        pacing.components_ms = Some(ComponentsMs {
            read: part("read"),
            think: part("think"),
            reflect: part("reflect"),
            typing: part("typing"),
            correct: part("correct"),
            media: part("media"),
        });
    }
    pacing
}

/// One this version has no name for is left out, since `swagger.json` lists
/// them all.
fn blocked_by(blocked: BlockedBy) -> Option<&'static str> {
    Some(match blocked {
        BlockedBy::Offline => "offline",
        BlockedBy::Clock => "clock",
        BlockedBy::Prepare => "prepare",
        BlockedBy::AccountInterval => "account_interval",
        BlockedBy::ChatInterval => "chat_interval",
        BlockedBy::NoHistory => "no_history",
        BlockedBy::QuotaMinute => "quota_minute",
        BlockedBy::QuotaHour => "quota_hour",
        BlockedBy::QuotaDay => "quota_day",
        BlockedBy::RetryBackoff => "retry_backoff",
        BlockedBy::QuietWindow => "quiet_window",
        BlockedBy::Sleep => "sleep",
        BlockedBy::LongBreak => "long_break",
        BlockedBy::ShortBreak => "short_break",
        BlockedBy::RateRefused => "rate_refused",
        BlockedBy::Paused => "paused",
        BlockedBy::PluginCap => "plugin_cap",
        BlockedBy::ColdChats => "cold_chats",
        BlockedBy::Unsupported => return None,
    })
}

/// A job as the API shows it.
#[derive(Serialize)]
pub(crate) struct Shown<'a> {
    account: &'a str,
    id: &'a str,
    to: &'a str,
    #[serde(rename = "type")]
    kind: Kind,
    state: State,
    attempts: u32,
    message_id: Option<&'a str>,
    error: Option<&'a str>,
    failure: Option<Failure>,
    created_at: i64,
    updated_at: i64,
    retry_at: Option<i64>,
    pacing: Option<&'a Pacing>,
}

impl<'a> Shown<'a> {
    pub fn new(account: &'a str, id: &'a str, job: &'a Job, standing: &'a Standing) -> Self {
        Self {
            account,
            id,
            to: &job.to,
            kind: job.kind,
            state: standing.state,
            attempts: standing.attempts,
            message_id: standing.message_id.as_deref(),
            error: standing.error.as_deref(),
            failure: standing.failure,
            created_at: job.created_at,
            updated_at: standing.updated_at,
            retry_at: standing.retry_at,
            pacing: standing.pacing.as_ref(),
        }
    }
}

impl Job {
    pub(crate) fn at(&self, id: &str) -> At {
        (self.number, self.created_at, id.to_owned())
    }

    /// Whether it is over for so long that nobody can look it up any more.
    pub(crate) fn is_forgotten(&self, now: i64) -> bool {
        let end = self.end.as_ref();
        end.is_some_and(|end| end.updated_at < now - KEEP_MS)
    }

    /// Whether the host may have forgotten its token meanwhile, so that sending
    /// it now could send it twice.
    pub(crate) fn is_too_old_to_send(&self, now: i64) -> bool {
        self.created_at <= now - KEEP_MS
    }
}
