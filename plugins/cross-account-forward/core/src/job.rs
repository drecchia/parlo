//! One forward, from the click to what every chat got.

use parlo_plugin_types::{
    CancelledBy, ChatRef, ForwardConfirmed, Label, PartState, SendTicket, TicketState,
};
use serde::{Deserialize, Serialize};

use crate::account_of;
use crate::text::{self, Notice, Refusal};

/// How one destination chat's copies went.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Sent,
    /// The user cancelled every copy meant for it: neither sent nor failed.
    Skipped,
    /// A check before sending holds them: they wait for the user there.
    Parked,
    /// Why some or all of them did not go.
    Failed(Label),
}

/// What a chat's ticket says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// More will come.
    Going,
    /// Every copy left, and WhatsApp has not answered for some.
    Unanswered,
    Over,
}

/// A destination chat as the dialog showed it, and how far it got.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Destination {
    chat: String,
    title: String,
    /// Written before its copies are handed over: without a ticket, they may
    /// have been.
    #[serde(default)]
    tried: bool,
    #[serde(default)]
    ticket: Option<String>,
    #[serde(default)]
    outcome: Option<Outcome>,
}

impl Destination {
    fn is_open(&self) -> bool {
        self.ticket.is_none() && self.outcome.is_none()
    }
}

/// One forward to another account, and its record: names and progress, never
/// what the messages say. It is deleted once the user was told how it ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Job {
    /// The delivery that confirmed it: the cause of every send.
    pub id: String,
    pub from: ChatRef,
    pub messages: Vec<String>,
    pub target: String,
    /// The target's name, once known.
    #[serde(default)]
    pub account: String,
    to: Vec<Destination>,
    /// Copies the user cancelled, by their place in `messages`.
    #[serde(default)]
    cancelled: Vec<usize>,
    /// Why nothing at all was sent.
    #[serde(default)]
    refused: Option<Label>,
}

impl Job {
    /// `None` for what is no forward to another account.
    pub fn new(id: String, confirmed: ForwardConfirmed) -> Option<Self> {
        let target = account_of(&confirmed.row)?.to_owned();
        let fits = !confirmed.to.is_empty()
            && target != confirmed.from.account
            && confirmed.to.iter().all(|to| to.chat.account == target);
        fits.then(|| Self {
            id,
            from: confirmed.from,
            messages: confirmed.messages,
            target,
            account: String::new(),
            to: confirmed
                .to
                .into_iter()
                .map(|to| Destination {
                    chat: to.chat.chat,
                    title: to.title,
                    tried: false,
                    ticket: None,
                    outcome: None,
                })
                .collect(),
            cancelled: Vec::new(),
            refused: None,
        })
    }

    /// The first chat without a ticket or an answer.
    pub fn next(&self) -> Option<usize> {
        if self.refused.is_some() {
            return None;
        }
        self.to.iter().position(Destination::is_open)
    }

    /// Before the copies for a chat are handed over. `true` when an earlier
    /// instance may have done it.
    pub fn begin(&mut self, at: usize) -> bool {
        std::mem::replace(&mut self.to[at].tried, true)
    }

    /// The chats whose tickets are to be looked at, with their ids when they
    /// are known.
    pub fn asked(&self) -> Vec<(usize, Option<String>)> {
        let handed = self.to.iter().enumerate().filter(|(_, to)| {
            to.outcome.is_none() && (to.tried || to.ticket.is_some()) && self.refused.is_none()
        });
        handed.map(|(at, to)| (at, to.ticket.clone())).collect()
    }

    pub fn chat(&self, at: usize) -> ChatRef {
        ChatRef {
            account: self.target.clone(),
            chat: self.to[at].chat.clone(),
        }
    }

    /// The same for a chat at every try, so that it gets one ticket.
    pub fn token(&self, at: usize) -> String {
        format!("{}/{at}", self.id)
    }

    /// The job and the chat a token of [`Job::token`] names.
    pub fn of_token(token: &str) -> Option<(&str, usize)> {
        let (id, at) = token.rsplit_once('/')?;
        Some((id, at.parse().ok()?))
    }

    /// Whether the chats still to come get this copy.
    pub fn wants(&self, copy: usize) -> bool {
        !self.cancelled.contains(&copy)
    }

    /// Takes what the host says of a chat's ticket. `waited`: long enough for
    /// WhatsApp to answer; a copy still pending then went out, as a bubble
    /// that shows its clock did.
    pub fn heard(&mut self, at: usize, ticket: &SendTicket, waited: bool) -> Heard {
        let copies = self.messages.len();
        let Some(to) = self.to.get_mut(at) else {
            return Heard::Over;
        };
        if to.outcome.is_some() || self.refused.is_some() {
            return Heard::Over;
        }
        to.ticket = Some(ticket.ticket.clone());
        // With fewer parts than messages, their places would not match.
        if ticket.parts.len() == copies {
            for (copy, part) in ticket.parts.iter().enumerate() {
                let user = part.by == Some(CancelledBy::User);
                if part.state == PartState::Cancelled && user && !self.cancelled.contains(&copy) {
                    self.cancelled.push(copy);
                }
            }
        }
        match settled(ticket, waited) {
            Ok(outcome) => {
                to.outcome = Some(outcome);
                Heard::Over
            }
            Err(heard) => heard,
        }
    }

    /// Nothing was handed over to this chat, for this reason.
    pub fn failed(&mut self, at: usize, reason: Label) {
        self.end(at, Outcome::Failed(reason));
    }

    pub fn skipped(&mut self, at: usize) {
        self.end(at, Outcome::Skipped);
    }

    /// Nobody can say any more whether this chat got its copies.
    pub fn unknown(&mut self, at: usize) {
        let total = self.total();
        let text = text::missed_text(0, total, total, None);
        self.end(at, text.map_or(Outcome::Skipped, Outcome::Failed));
    }

    fn end(&mut self, at: usize, outcome: Outcome) {
        self.to[at].outcome.get_or_insert(outcome);
    }

    /// Hands nothing more over. When nothing was, the user is told once;
    /// else each chat that was not reached is named.
    pub fn stop(&mut self, why: &Refusal) {
        if self.is_over() {
            return;
        }
        let untouched = |to: &Destination| to.is_open() && !to.tried;
        if self.to.iter().all(untouched) {
            self.refused = Some(text::refusal_text(why));
            return;
        }
        for at in 0..self.to.len() {
            if !self.to[at].is_open() {
                continue;
            }
            if self.to[at].tried {
                self.unknown(at);
            } else {
                self.failed(at, text::stopped_text(why));
            }
        }
    }

    /// An account was removed. Copies already handed over still go when it is
    /// only the one they came from, so a chat that may have a ticket is left
    /// for [`Job::stop`], once the host said whether it has.
    pub fn unlinked(&mut self, account: &str) {
        if account == self.target {
            self.stop(&Refusal::Unlinked);
            if self.refused.is_none() {
                for at in 0..self.to.len() {
                    self.unknown(at);
                }
            }
        } else if account == self.from.account {
            if self.to.iter().all(|to| to.is_open() && !to.tried) {
                return self.stop(&Refusal::Unlinked);
            }
            for at in 0..self.to.len() {
                if self.to[at].is_open() && !self.to[at].tried {
                    self.failed(at, text::stopped_text(&Refusal::Unlinked));
                }
            }
        }
    }

    /// The copies each chat should get.
    fn total(&self) -> usize {
        self.messages.len() - self.cancelled.len()
    }

    pub fn is_over(&self) -> bool {
        self.refused.is_some() || self.to.iter().all(|to| to.outcome.is_some())
    }

    /// How it ended, once it is over.
    pub fn notices(&self) -> Vec<Notice> {
        if let Some(refused) = &self.refused {
            return vec![Notice::error(refused.clone())];
        }
        let mut sent = Vec::new();
        let mut others = Vec::new();
        for to in &self.to {
            match &to.outcome {
                Some(Outcome::Sent) => sent.push(to.title.as_str()),
                Some(Outcome::Parked) => others.push(Notice::info(text::parked_text(&to.title))),
                Some(Outcome::Failed(error)) => {
                    others.push(Notice::error(text::failed_text(&to.title, error)));
                }
                Some(Outcome::Skipped) | None => {}
            }
        }
        if !sent.is_empty() {
            others.insert(0, Notice::info(text::sent_text(&sent, &self.account)));
        }
        others
    }
}

/// A chat's answer: sent when every copy went, skipped when the user
/// cancelled them all; else how many did not go and why, and how many may not
/// have.
pub(crate) fn settled(ticket: &SendTicket, waited: bool) -> Result<Outcome, Heard> {
    if ticket.state == TicketState::Parked {
        return Ok(Outcome::Parked);
    }
    let ended = ticket.state == TicketState::Ended;
    let (mut total, mut failed, mut unknown) = (0, 0, 0);
    let mut unanswered = false;
    let mut reason = None;
    for part in &ticket.parts {
        match part.state {
            PartState::Cancelled if part.by == Some(CancelledBy::User) => continue,
            PartState::Sent => {}
            PartState::Waiting if !ended => return Err(Heard::Going),
            PartState::Sending if !ended => unanswered = true,
            // The host cancels what waits when the plugin is turned off or the
            // confirmation is over.
            PartState::Waiting | PartState::Cancelled | PartState::Failed => {
                failed += 1;
                if reason.is_none() {
                    reason = part.error.as_ref().map(text::error_text);
                }
            }
            PartState::Sending | PartState::Unknown => unknown += 1,
        }
        total += 1;
    }
    if unanswered && !waited {
        return Err(Heard::Unanswered);
    }
    if total == 0 {
        return Ok(Outcome::Skipped);
    }
    let missed = text::missed_text(failed, unknown, total, reason);
    Ok(missed.map_or(Outcome::Sent, Outcome::Failed))
}
