//! What plugins send and propose. They are tickets like the user's own and go
//! through the same hooks; here is what differs.
//!
//! - One leaves only by the user's click on its card, by what the user
//!   confirmed in the Forward dialog, or by the plugin's capability, and then
//!   within the user's limits and the account's pace.
//! - Its parts are handed over one at a time, and each says how it ended. What
//!   surely did not leave may go on after a restart. What may have left is never
//!   sent again.
//! - Its plugin finds it by its token until seven days after it ended.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::caps::Held;
use super::flow::{Outbox, goes_on, gone, made, unavailable};
use super::ports::{Cause, End, Failure, MadeBy, Notice, Now, Outcome, Outside, Standing};
use super::ports::{InLine, Line, Release, ReleasedPart, Turn};
use super::store::{self, Row};
use super::ticket::{Ask, Kind, Made, Part, PartKind, PartState, Quote, Sender, State, Ticket};
use super::ticket::{Way, blob_of, over};
use super::{BLOBS, DAY, New, PARTS, PROPOSALS, TICKETS, TOKEN, WAIT};
use super::{caps, credit, verdict};
use crate::plugins::install::registry::Ended;
use crate::plugins::types::{
    self, CancelledBy, ChatRef, Error, IfParked, PartContent, SendRequest, SendStatus, SendTicket,
    Withdrawn, code,
};

/// The request of `outbox.propose`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Proposal {
    pub chat: ChatRef,
    pub parts: Vec<types::Part>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_token: Option<String>,
    /// The user's action it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

/// An `outbox.status` that waits for the end.
pub(super) struct Waiter {
    plugin: String,
    asked: SendStatus,
    pub(super) reply: u64,
    pub(super) until: Duration,
}

/// A ticket that may go as far as the outbox can say.
struct Place {
    at: usize,
    cold: bool,
    held: Option<Held>,
    /// One before it in the line waits for what WhatsApp says of its number.
    behind: bool,
}

/// When a number may be asked for again, after WhatsApp could not say.
#[derive(Clone, Copy, Default)]
pub(super) struct Rest {
    tries: usize,
    until: i64,
}

/// How long it waits after each try, in milliseconds. The last one repeats.
const RESTS: [i64; 5] = [5_000, 15_000, 60_000, 300_000, 900_000];
/// The least of them once WhatsApp said that it was asked too often.
const REFUSED: i64 = 60_000;

/// A send of a plugin's that changed.
pub struct Change {
    pub plugin: String,
    pub ticket: SendTicket,
    /// Its chat is told of as a number that has none, hidden or not.
    pub of_nobody: bool,
}

impl Outbox {
    /// `outbox.send`. The host checked the capability, and gives the chat's
    /// canonical id. An error means that there is no ticket.
    pub fn send_made(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        send: SendRequest,
        now: Now,
    ) -> Result<SendTicket, Error> {
        self.catch_up(connection, outside, now);
        let token = send.client_token.clone();
        if let Some(known) = self.known(connection, plugin, &send.chat, &token, now)? {
            self.may_tell(connection, outside, plugin, &known)?;
            return Ok(known);
        }
        check(&send.parts)?;
        let chat = send.chat.chat.clone();
        let standing = outside.standing(plugin, &chat);
        if standing == Standing::OutOfScope {
            return Err(out_of_scope());
        }
        let way = self.way(connection, outside, plugin, &send, now)?;
        if !matches!(way, Way::Confirmed { .. }) {
            fits(&send.parts)?;
        }
        if way != Way::Paced && !outside.is_connected() {
            let why = "Not sent: ZapFast is not connected to WhatsApp.";
            return Err(Failure::new(code::OFFLINE, why).error());
        }
        let taken = match (&send.cause, way) {
            (Some(cause), Way::Confirmed { .. }) => {
                let blob = |blob: &str| outside.blob(plugin, blob);
                credit::check(connection, plugin, cause, &chat, &send.parts, blob)?
            }
            _ => Vec::new(),
        };
        let sender = Sender {
            plugin: plugin.to_owned(),
            token: Some(token),
            cause: send.cause,
            way,
            retry: send.retry,
            if_parked: send.if_parked,
            band: send.band,
            clicked: false,
            ask: match standing {
                Standing::Unknown => Some(Ask::Unknown),
                Standing::Hidden => Some(Ask::Hidden),
                Standing::Here | Standing::OutOfScope => None,
            },
            attempts: 0,
            retry_at: None,
            ended: self.ended.of(plugin),
            updated_at: now.at,
        };
        let mut ticket = self.ticket(outside, sender, chat, send.parts, send.reply_to, now)?;
        // Of a chat it may not see, it must not hear that it is blocked.
        if standing == Standing::Here
            && let Err(why) = outside.may_send(&ticket)
            && (way != Way::Paced || why.code != code::OFFLINE)
        {
            return Err(why.error());
        }
        let id = ticket.id.clone();
        ticket.seq = store::insert(connection, &ticket, || match &ticket.sender {
            Some(sender) if !taken.is_empty() => {
                let cause = sender.cause.as_deref().unwrap_or_default();
                credit::take(connection, plugin, cause, &ticket.chat, &taken, &id)
            }
            _ => Ok(()),
        })
        .map_err(not_held)?;
        let asks = ticket.sender.as_ref().is_some_and(|s| s.ask.is_some());
        self.tickets.push(ticket);
        self.advance(connection, outside, &id, now);
        if asks {
            self.go_through(connection, outside, now);
        }
        self.find(connection, plugin, Some(&id), None, &send.chat.account, now)
    }

    /// `outbox.propose`: it waits for the user's click from the start.
    pub fn propose(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        proposal: Proposal,
        now: Now,
    ) -> Result<SendTicket, Error> {
        self.catch_up(connection, outside, now);
        if let Some(token) = &proposal.client_token
            && let Some(known) = self.known(connection, plugin, &proposal.chat, token, now)?
        {
            return Ok(known);
        }
        if self.off || self.closing {
            return Err(unavailable());
        }
        check(&proposal.parts)?;
        fits(&proposal.parts)?;
        let chat = proposal.chat.chat.clone();
        // One it may not see and one that is not there: the same to it.
        if outside.standing(plugin, &chat) != Standing::Here {
            return Err(out_of_scope());
        }
        let open = self.tickets.iter().filter(|held| {
            let proposed = |sender: &Sender| sender.way == Way::Proposed && !sender.clicked;
            held.chat == chat && held.is_of(plugin) && held.sender.as_deref().is_some_and(proposed)
        });
        if open.count() >= PROPOSALS {
            let why = "too many proposals wait in this chat";
            return Err(Error::new(code::RATE_LIMITED, why).retryable());
        }
        let asked = proposal.cause.as_ref().is_some_and(
            |cause| matches!(outside.cause(plugin, cause), Cause::Gesture(of) if of == chat),
        );
        let sender = Sender {
            plugin: plugin.to_owned(),
            token: proposal.client_token,
            cause: proposal.cause,
            way: Way::Proposed,
            retry: false,
            if_parked: IfParked::Wait,
            band: None,
            clicked: false,
            ask: None,
            attempts: 0,
            retry_at: None,
            ended: self.ended.of(plugin),
            updated_at: now.at,
        };
        let reply_to = proposal.reply_to;
        let mut ticket =
            self.ticket(outside, sender, chat.clone(), proposal.parts, reply_to, now)?;
        ticket.state = State::Parked;
        if let Err(why) = outside.may_send(&ticket)
            && why.code != code::OFFLINE
        {
            return Err(why.error());
        }
        ticket.seq = store::insert(connection, &ticket, || Ok(())).map_err(not_held)?;
        let answer = ticket.answer(&proposal.chat.account).ok_or_else(gone)?;
        outside.tell(Notice::Proposed {
            ticket: ticket.id.clone(),
            chat,
            plugin: plugin.to_owned(),
            asked,
        });
        self.tickets.push(ticket);
        Ok(answer)
    }

    /// The ticket this token made, which is the answer whatever else is asked.
    fn known(
        &self,
        connection: &Connection,
        plugin: &str,
        chat: &ChatRef,
        token: &str,
        now: Now,
    ) -> Result<Option<SendTicket>, Error> {
        if token.is_empty() || token.len() > TOKEN {
            let why = "a client token has 1 to 200 bytes";
            return Err(Error::new(code::INVALID_PARAMS, why));
        }
        match self.find(connection, plugin, None, Some(token), &chat.account, now) {
            Ok(known) => Ok(Some(known)),
            Err(error) if error.code == code::GONE => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// What lets this send leave.
    fn way(
        &self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        send: &SendRequest,
        now: Now,
    ) -> Result<Way, Error> {
        if self.off || self.closing {
            return Err(unavailable());
        }
        if let Some(cause) = &send.cause {
            let until = credit::holds_until(connection, plugin, cause, now.at).map_err(broken)?;
            if let Some(until) = until {
                return Ok(Way::Confirmed { until });
            }
            match outside.cause(plugin, cause) {
                Cause::Awaited => return Ok(Way::Awaited),
                Cause::Unanswered => {
                    let why = "accept the confirmation first, then send";
                    return Err(Error::new(code::NEEDS_GESTURE, why));
                }
                Cause::Over => return Err(over()),
                // It shows who is there, and confirms nothing.
                Cause::Gesture(_) => {}
            }
        }
        let answers = match &send.reply_to {
            Some(message) => {
                let since = (now.at - DAY) / 1000;
                store::heard(connection, &send.chat.chat, Some(message), since).map_err(broken)?
            }
            None => false,
        };
        Ok(if answers { Way::Answer } else { Way::Paced })
    }

    /// The ticket of these parts, if there is room for it.
    fn ticket(
        &mut self,
        outside: &mut dyn Outside,
        sender: Sender,
        chat: String,
        parts: Vec<types::Part>,
        reply_to: Option<String>,
        now: Now,
    ) -> Result<Ticket, Error> {
        let own = self
            .tickets
            .iter()
            .filter(|held| held.is_of(&sender.plugin));
        if own.clone().count() >= TICKETS {
            let why = "too many sends of this plugin wait";
            return Err(Error::new(code::RATE_LIMITED, why).retryable());
        }
        let mut blobs: BTreeSet<&str> = own
            .clone()
            .flat_map(|held| held.parts.iter().filter(|part| !part.state.is_over()))
            .filter_map(|part| part.made()?.blob())
            .collect();
        let mut held: u64 = 0;
        let mut counted = BTreeSet::new();
        for made in own.flat_map(|held| held.parts.iter().filter_map(Part::made)) {
            if let Some(blob) = made.blob().filter(|blob| blobs.contains(blob))
                && counted.insert(blob)
            {
                held += made.size;
            }
        }
        let mut kinds = Vec::with_capacity(parts.len());
        for part in &parts {
            let mut size = 0;
            if let Some(id) = blob_of(&part.what) {
                size = outside
                    .blob(&sender.plugin, id)
                    .ok_or_else(credit::no_blob)?
                    .size;
                if blobs.insert(id) {
                    held += size;
                }
            }
            kinds.push(PartKind::Made(Box::new(Made {
                what: part.what.clone(),
                of: part.of.clone(),
                size,
            })));
        }
        if held > BLOBS {
            let why = "the sends that wait hold too many files";
            return Err(Error::new(code::FULL, why));
        }
        let texts = |part: &types::Part| matches!(part.what, PartContent::Text { .. });
        let new = New {
            chat,
            kind: if parts.iter().all(texts) {
                Kind::Text
            } else {
                Kind::Media
            },
            text: String::new(),
            mentions: Vec::new(),
            quote: reply_to.map(|id| Quote { id, chat: None }),
            editing: None,
            parts: kinds,
            pressed_at: None,
        };
        let mut ticket = made(self.new_id(now), new, now);
        ticket.text = ticket.words_left();
        ticket.typed.clone_from(&ticket.text);
        ticket.sender = Some(Box::new(sender));
        Ok(ticket)
    }

    /// Asks WhatsApp for the numbers that are next: of the paced line only the
    /// one at its head, and one at a time, since a queue taken over whole would
    /// ask for hundreds. Somebody waits for the others, or wrote just now.
    fn look_up(&mut self, outside: &mut dyn Outside, places: &[Place], now: Now) {
        if !outside.is_connected() {
            return;
        }
        let paced = |ticket: &Ticket| {
            let sender = ticket.sender.as_ref();
            sender.is_some_and(|sender| sender.way == Way::Paced)
        };
        let ahead = |at: usize| {
            let of_line = |ticket: &Ticket| paced(ticket) && ticket.in_hand();
            self.tickets.iter().any(of_line)
                || places.iter().any(|place| {
                    place.at < at && place.held.is_none() && paced(&self.tickets[place.at])
                })
        };
        let mut head = None;
        let mut next = Vec::new();
        for (at, ticket) in self.tickets.iter().enumerate() {
            if !self.is_unknown(ticket) || !self.may_go_on(ticket) || self.rests(ticket, now) {
                continue;
            }
            let of_line = paced(ticket);
            let first = !of_line || head.replace(at).is_none();
            let waits = of_line && (self.no_number_until > now.at || ahead(at));
            if first && !waits && !self.asking.contains(&ticket.id) {
                next.push((ticket.id.clone(), ticket.chat.clone()));
            }
        }
        for (ticket, chat) in next {
            outside.look_up(&ticket, &chat);
            self.asking.insert(ticket);
        }
    }

    /// Whether WhatsApp has to say first that there is such a number.
    fn is_unknown(&self, ticket: &Ticket) -> bool {
        let sender = ticket.sender.as_ref();
        sender.is_some_and(|sender| sender.ask.is_some())
            && ticket.waits()
            && ticket.state == State::Checking
    }

    fn rests(&self, ticket: &Ticket, now: Now) -> bool {
        let rest = self.rests.get(&ticket.id);
        rest.is_some_and(|rest| rest.until > now.at)
    }

    /// What WhatsApp said of a number: the canonical id of its chat, or that
    /// there is none.
    pub fn looked_up(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        answer: Result<Option<String>, Failure>,
        now: Now,
    ) {
        if !self.asking.remove(ticket) {
            return;
        }
        self.catch_up(connection, outside, now);
        let Some(at) = self.position(ticket) else {
            return;
        };
        let Some((ask, plugin)) = self.tickets[at]
            .sender
            .as_ref()
            .and_then(|sender| Some((sender.ask?, sender.plugin.clone())))
        else {
            return;
        };
        let nobody = || {
            let why = "This number is not on WhatsApp.";
            Failure::new(code::NOT_ON_WHATSAPP, why).error()
        };
        let chat = match answer {
            // The sender was told that it waits: what passes ends nothing.
            Err(why) if why.retryable || why.code == code::OFFLINE => {
                let refused = why.code == code::RATE_LIMITED;
                let rest = self.rests.entry(ticket.to_owned()).or_default();
                let mut wait = RESTS[rest.tries.min(RESTS.len() - 1)];
                if refused {
                    wait = wait.max(REFUSED);
                }
                rest.tries += 1;
                rest.until = now.at + wait;
                // Nor is WhatsApp asked for the next one at once.
                let all = if refused { wait } else { RESTS[0] };
                self.no_number_until = now.at + all;
                self.go_through(connection, outside, now);
                return;
            }
            Err(why) => {
                self.fail_waiting(connection, outside, at, &why.error(), now);
                return;
            }
            Ok(Some(chat)) if ask == Ask::Unknown => chat,
            Ok(_) => {
                self.fail_waiting(connection, outside, at, &nobody(), now);
                return;
            }
        };
        if chat != self.tickets[at].chat {
            // The same person may have a chat here by another id.
            let known = outside.standing(&plugin, &chat);
            if matches!(known, Standing::Hidden | Standing::OutOfScope) {
                self.fail_waiting(connection, outside, at, &nobody(), now);
                return;
            }
            if let Err(error) = store::move_chat(connection, ticket, &chat) {
                store::warn("a send could not follow its chat", &error);
                self.fail_waiting(connection, outside, at, &unavailable(), now);
                return;
            }
            self.tickets[at].chat = chat;
        }
        self.rests.remove(ticket);
        let mut next = self.tickets[at].clone();
        if let Some(sender) = &mut next.sender {
            sender.ask = None;
        }
        if self.write(connection, outside, at, next, now) {
            self.advance(connection, outside, ticket, now);
        }
        self.go_through(connection, outside, now);
    }

    /// The plugins are there, or the connection is back: what waited since the
    /// last start goes on.
    pub fn resume(&mut self, connection: &Connection, outside: &mut dyn Outside, now: Now) {
        self.catch_up(connection, outside, now);
        self.resumed = true;
        let checking: Vec<String> = self
            .tickets
            .iter()
            .filter(|ticket| {
                ticket.sender.is_some()
                    && ticket.state == State::Checking
                    && !self.returning.contains_key(&ticket.id)
                    && !self.is_checked(&ticket.id)
            })
            .map(|ticket| ticket.id.clone())
            .collect();
        for ticket in checking {
            self.advance(connection, outside, &ticket, now);
        }
        self.go_through(connection, outside, now);
    }

    /// This Parlo only runs a command of this plugin. What waits of the others
    /// goes on once Parlo is open: most of them do not run here, and a send
    /// whose plugin is off ends.
    pub fn only(&mut self, plugin: &str) {
        let others = self.tickets.iter().filter(|ticket| {
            let sender = ticket.sender.as_ref();
            sender.is_some_and(|sender| sender.plugin != plugin)
        });
        self.still = others.map(|ticket| ticket.id.clone()).collect();
    }

    pub(super) fn may_go_on(&self, ticket: &Ticket) -> bool {
        let clicked = ticket.sender.as_ref().is_some_and(|sender| sender.clicked);
        (clicked || self.resumed) && !self.holds_still(ticket)
    }

    /// Whether it stays as it is for now: its plugin is on, and cannot run. What
    /// the user released on its card is theirs, and needs no plugin.
    pub(super) fn holds_still(&self, ticket: &Ticket) -> bool {
        self.still.contains(&ticket.id)
            || ticket.sender.as_ref().is_some_and(|sender| {
                let away = self.away.as_ref();
                !sender.clicked && away.is_none_or(|away| away.contains(&sender.plugin))
            })
    }

    /// The plugins that are on and cannot run now, whose sends wait for them.
    /// None while nobody can say which plugins are on.
    pub fn set_away(&mut self, away: Option<BTreeSet<String>>) {
        self.away = away;
    }

    /// Ends what waits of the plugins the user turned off or removed since it
    /// was made, whenever that was. A start finds it again until it is written.
    pub fn end_up_to(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ended: &Arc<Ended>,
        now: Now,
    ) {
        if self.closing || Arc::ptr_eq(&self.ended, ended) {
            return;
        }
        self.ended = Arc::clone(ended);
        self.end_those(connection, outside, now, |ticket| is_past(ticket, ended));
    }

    /// Whether [`Self::end_up_to`] has any to end.
    pub fn has_ended(&self, ended: &Ended) -> bool {
        self.tickets.iter().any(|ticket| is_past(ticket, ended))
    }

    /// Whether the user ended the plugin's sends again after this number.
    pub fn is_ended(&self, plugin: &str, number: i64) -> bool {
        number < self.ended.of(plugin)
    }

    /// Hands over what may go of the plugins' sends.
    pub(super) fn move_made(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
    ) {
        if self.closing || !self.resumed {
            return;
        }
        let users = |ticket: &&Ticket| ticket.sender.is_some() && ticket.holds_line(now.at);
        let chats: BTreeSet<String> = self
            .tickets
            .iter()
            .filter(users)
            .map(|ticket| ticket.chat.clone())
            .collect();
        for chat in chats {
            self.line_of(connection, outside, &chat, now);
        }

        let mut places = self.places(connection, outside, now);
        self.look_up(outside, &places, now);
        places.retain(|place| !place.behind);
        if places.is_empty() {
            return;
        }
        for until in places.iter().filter_map(|place| place.held?.until) {
            self.wake_at(until, now);
        }
        match outside.turn(connection, &self.line_up(&places), now) {
            Turn::Idle => {}
            Turn::Wait(at) => self.wake_at(at, now),
            Turn::Late(tickets) => {
                for id in tickets {
                    if let Some(at) = self.position(&id) {
                        self.moves += 1;
                        self.park(connection, outside, at, None, Some(verdict::late()), now);
                    }
                }
            }
            Turn::Send { ticket, part } => {
                let place = places.iter().find(|place| {
                    let held = &self.tickets[place.at];
                    held.id == ticket && next_part(held) == Some(part) && place.held.is_none()
                });
                let handed = place.is_some_and(|place| {
                    self.hand(connection, outside, place.at, Some(place.cold), now)
                });
                if !handed {
                    // What stood in its way says nothing when it goes.
                    self.wake_at(now.at, now);
                }
            }
        }
    }

    /// The tickets that wait for the account's pace, with the limits that hold
    /// them. Nothing overtakes an older one of its chat.
    fn places(&self, connection: &Connection, outside: &mut dyn Outside, now: Now) -> Vec<Place> {
        let mut taken: BTreeSet<&str> = self
            .tickets
            .iter()
            .filter(|ticket| ticket.holds_line(now.at) && !self.holds_still(ticket))
            .map(|ticket| ticket.chat.as_str())
            .collect();
        let mut waits_for_number = false;
        let mut known = BTreeMap::new();
        let mut places = Vec::new();
        for (at, ticket) in self.tickets.iter().enumerate() {
            let Some(sender) = ticket.sender.as_ref().filter(|sender| sender.is_paced()) else {
                continue;
            };
            if !ticket.waits() || ticket.state == State::Parked || self.holds_still(ticket) {
                continue;
            }
            let of_line = sender.way == Way::Paced;
            // While it rests the others go on: it may never be known.
            // So they do while no number is asked for at all.
            waits_for_number |= of_line
                && self.no_number_until <= now.at
                && self.is_unknown(ticket)
                && !self.rests(ticket, now);
            let blob = ticket
                .parts
                .iter()
                .find(|part| part.state == PartState::Waiting)
                .and_then(|part| part.made()?.blob());
            let ready = ticket.state != State::Checking
                && !ticket.in_hand()
                && !ticket.awaits_an_answer(now.at)
                && !self.returning.contains_key(&ticket.id)
                && !blob.is_some_and(|blob| self.is_uploading(ticket, blob));
            if !ready || taken.contains(ticket.chat.as_str()) {
                taken.insert(&ticket.chat);
                continue;
            }
            let quote = ticket.quote.as_ref().map(|quote| quote.id.as_str());
            let of = (sender.plugin.as_str(), ticket.chat.as_str(), quote);
            let limits = match known.get(&of) {
                Some(limits) => *limits,
                None => match self.limits(connection, outside, ticket, sender, now) {
                    Ok(limits) => {
                        known.insert(of, limits);
                        limits
                    }
                    Err(error) => {
                        store::warn("the sends could not be counted", &error);
                        continue;
                    }
                },
            };
            let (cold, held) = limits;
            places.push(Place {
                at,
                cold,
                held,
                behind: of_line && waits_for_number,
            });
        }
        places
    }

    /// Whether its chat is cold, and which of the user's limits holds it.
    fn limits(
        &self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &Ticket,
        sender: &Sender,
        now: Now,
    ) -> rusqlite::Result<(bool, Option<Held>)> {
        let cold = !outside.is_own(&ticket.chat) && caps::is_cold(connection, ticket, now.at)?;
        let caps = outside.caps(&sender.plugin);
        let (plugin, chat) = (&sender.plugin, &ticket.chat);
        let held = caps::holds(connection, caps, plugin, chat, cold, now.at)?;
        Ok((cold, held))
    }

    fn line_up(&self, places: &[Place]) -> Line<'_> {
        let waiting = places.iter().filter_map(|place| {
            let ticket = &self.tickets[place.at];
            Some(InLine {
                ticket,
                part: next_part(ticket)?,
                held: place.held,
            })
        });
        let handed = |ticket: &&Ticket| {
            let of = |sender: &Sender| sender.is_paced() && sender.way == Way::Paced;
            ticket.sender.as_deref().is_some_and(of)
                && ticket
                    .parts
                    .iter()
                    .any(|part| matches!(part.state, PartState::Sending | PartState::Stored))
        };
        Line {
            waiting: waiting.collect(),
            busy: self.tickets.iter().any(|ticket| handed(&ticket)),
        }
    }

    /// What comes with the time: the end of the wait for an answer, and for the
    /// user's own another try and the end of a confirmation.
    pub(super) fn times(&mut self, now: Now) {
        self.wake = None;
        let mut next: Option<i64> = None;
        let mut soonest = |at: i64| next = Some(next.map_or(at, |known| known.min(at)));
        let stay: BTreeSet<String> = self
            .tickets
            .iter()
            .filter(|ticket| self.holds_still(ticket))
            .map(|ticket| ticket.id.clone())
            .collect();
        for ticket in &mut self.tickets {
            if !ticket.waits() || ticket.state == State::Parked || ticket.in_hand() {
                continue;
            }
            if stay.contains(&ticket.id) {
                // What the user confirmed ends with its time all the same.
                if let Some(until) = ticket.confirmed_until().filter(|_| self.resumed) {
                    soonest(until);
                }
                continue;
            }
            let asks = ticket.sender.as_ref().is_some_and(|s| s.ask.is_some());
            if asks && !self.asking.contains(&ticket.id) {
                let rest = self.rests.get(&ticket.id).map_or(0, |rest| rest.until);
                let until = [rest, self.no_number_until];
                until
                    .into_iter()
                    .filter(|until| *until > now.at)
                    .for_each(&mut soonest);
            }
            if let Some(until) = ticket.patient_until().filter(|until| *until > now.at) {
                soonest(until);
            }
            let Some(sender) = ticket.sender.as_mut().filter(|sender| sender.is_users()) else {
                continue;
            };
            match sender.retry_at {
                Some(at) if at <= now.at => {
                    sender.retry_at = None;
                    self.moves += 1;
                }
                Some(at) => soonest(at),
                None => {}
            }
            if let Some(until) = ticket.confirmed_until() {
                soonest(until);
            }
        }
        if let Some(at) = next {
            self.wake_at(at, now);
        }
    }

    fn wake_at(&mut self, at: i64, now: Now) {
        let wait = u64::try_from(at - now.at).unwrap_or(0).max(1000);
        let at = now.clock + Duration::from_millis(wait);
        self.wake = Some(self.wake.map_or(at, |known| known.min(at)));
    }

    /// Hands the next part of a plugin's send to upstream, if it may go now.
    /// Whether anything came of it, be it that it ended or waits for the user.
    /// `counts` is None for the user's own, else whether the chat is cold.
    pub(super) fn hand(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        counts: Option<bool>,
        now: Now,
    ) -> bool {
        let ticket = &self.tickets[at];
        let Some(sender) = &ticket.sender else {
            return false;
        };
        if self.closing
            || !self.may_go_on(ticket)
            || !matches!(ticket.state, State::Queued | State::Sending)
            || ticket.in_hand()
            || self.returning.contains_key(&ticket.id)
        {
            return false;
        }
        let waiting = |part: &&Part| part.state == PartState::Waiting;
        let Some(part) = ticket.parts.iter().find(waiting) else {
            return false;
        };
        // The one before may have to go once more, and in its place.
        if ticket.awaits_an_answer(now.at) {
            return false;
        }
        let (number, clicked) = (part.number, sender.clicked);
        if let Way::Confirmed { until } = sender.way
            && !clicked
            && until <= now.at
        {
            self.end_waiting(connection, outside, at, now, Part::call_off);
            return true;
        }
        if !clicked && !outside.is_connected() {
            return false;
        }
        if let Err(why) = outside.may_send(ticket) {
            if clicked {
                self.moves += 1;
                let finding = verdict::refused(why);
                self.park(connection, outside, at, None, Some(finding), now);
            } else if why.code == code::OFFLINE {
                return false;
            } else {
                self.fail_waiting(connection, outside, at, &why.error(), now);
            }
            return true;
        }
        // Between two tries the user may have sent its bubble again, or
        // deleted it.
        if let Some(message) = &part.message {
            let end = match store::row(connection, &ticket.chat, message) {
                Ok(Row::Sent) => Some(PartState::Sent),
                Ok(Row::Removed) => Some(PartState::Cancelled),
                Ok(Row::Unsent | Row::None) => None,
                Err(error) => {
                    store::warn("a message could not be looked up", &error);
                    return false;
                }
            };
            if let Some(end) = end {
                let mut next = ticket.clone();
                if let Some(part) = next.part(number) {
                    part.cancel(CancelledBy::User);
                    if end == PartState::Sent {
                        (part.state, part.by) = (end, None);
                    }
                }
                self.step(connection, outside, at, next, false, now);
                return true;
            }
        }
        // One upload for each file: the next one takes what it left.
        if let Some(blob) = part.made().and_then(Made::blob)
            && self.is_uploading(ticket, blob)
        {
            return false;
        }
        self.release(connection, outside, at, number, counts, now)
    }

    /// Marks a part as sending, with what that counts for, and hands it over.
    fn release(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        number: u32,
        counts: Option<bool>,
        now: Now,
    ) -> bool {
        let mut next = self.tickets[at].clone();
        next.state = State::Sending;
        let (Some(sender), Some(part)) = (
            &mut next.sender,
            next.parts.iter_mut().find(|part| part.number == number),
        ) else {
            return false;
        };
        part.state = PartState::Sending;
        part.tries += 1;
        sender.attempts += 1;
        sender.retry_at = None;
        let Some(what) = part.made().cloned() else {
            return false;
        };
        let plugin = sender.plugin.clone();
        let release = Release {
            ticket: next.id.clone(),
            chat: next.chat.clone(),
            kind: next.kind,
            text: what.words().unwrap_or_default().to_owned(),
            mentions: Vec::new(),
            quote: next.quote.clone().filter(|_| number == 0),
            editing: None,
            made_by: Some(MadeBy {
                plugin: sender.plugin.clone(),
                message: part.message.clone(),
                band: sender.band.clone(),
            }),
            parts: vec![(number, ReleasedPart::Made(Box::new(what)))],
        };
        self.stamp(at, &mut next, now);
        let mut changed = false;
        let written = store::save_with(connection, &next, || {
            let Some(cold) = counts else {
                return outside.own(connection, now);
            };
            store::count(connection, &plugin, &next.chat, cold, now.at)?;
            changed = !outside.reserve(connection)?;
            if changed {
                return Err(rusqlite::Error::StatementChangedRows(0));
            }
            Ok(())
        });
        match written {
            Ok(()) => {
                self.tickets[at] = next;
                outside.send(release);
            }
            // The pace is asked again.
            Err(_) if changed => return false,
            Err(error) => {
                store::warn("a plugin's send could not be written", &error);
                self.not_written(connection, outside, at, now);
            }
        }
        self.moves += 1;
        true
    }

    fn is_uploading(&self, ticket: &Ticket, blob: &str) -> bool {
        let plugin = ticket.sender.as_ref().map(|sender| &sender.plugin);
        self.tickets
            .iter()
            .filter(|held| held.sender.as_ref().map(|sender| &sender.plugin) == plugin)
            .flat_map(|held| &held.parts)
            .filter(|part| part.state == PartState::Sending)
            .any(|part| part.made().and_then(Made::blob) == Some(blob))
    }

    /// Upstream is done with a part that was handed to it.
    pub(super) fn made_ended(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        number: u32,
        end: End,
        now: Now,
    ) {
        // What it lets go next goes by the chats as they are.
        self.catch_up(connection, outside, now);
        let Some(at) = self.position(ticket) else {
            return;
        };
        let mut next = self.tickets[at].clone();
        let handed = |part: &&mut Part| part.number == number && part.state == PartState::Sending;
        let Some(part) = next.parts.iter_mut().find(handed) else {
            return;
        };
        let mut refused = false;
        match end {
            End::Done => part.state = PartState::Stored,
            End::Cancelled => {
                part.cancel(CancelledBy::User);
                let blob = part.made().and_then(Made::blob).map(str::to_owned);
                if let Some(blob) = blob {
                    self.cancel_upload(connection, outside, next, &blob, now);
                    return;
                }
            }
            End::Failed(why) => {
                refused = why.code == code::RATE_LIMITED;
                missed(connection, outside, &mut next, number, why, now);
            }
        }
        let id = next.id.clone();
        self.step(connection, outside, at, next, refused, now);
        self.tell_if_parked(outside, &id);
    }

    /// The user cancelled a file: it goes to none of the other chats of the
    /// same confirmation or request either.
    fn cancel_upload(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        first: Ticket,
        blob: &str,
        now: Now,
    ) {
        let of = |ticket: &Ticket| {
            let sender = ticket.sender.as_ref()?;
            Some((sender.plugin.clone(), sender.cause.clone()?))
        };
        let cause = of(&first);
        let mut all: Vec<Ticket> = self
            .tickets
            .iter()
            .filter(|ticket| cause.is_some() && of(ticket) == cause && ticket.id != first.id)
            .cloned()
            .collect();
        all.push(first);
        self.together(connection, outside, now, |this, outside| {
            for mut next in all {
                let Some(at) = this.position(&next.id) else {
                    continue;
                };
                for part in &mut next.parts {
                    if part.state == PartState::Waiting
                        && part.made().and_then(Made::blob) == Some(blob)
                    {
                        part.cancel(CancelledBy::User);
                    }
                }
                if next != this.tickets[at] {
                    this.step(connection, outside, at, next, false, now);
                }
            }
        });
    }

    /// WhatsApp answered for a message, whoever sent it. Said before upstream
    /// writes its own status, so that a kill in between does not take a failure
    /// for a send.
    pub fn settled(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        message: &str,
        outcome: Outcome,
        now: Now,
    ) {
        self.catch_up(connection, outside, now);
        let of = |part: &Part| {
            part.message.as_deref() == Some(message)
                && matches!(part.state, PartState::Sending | PartState::Stored)
        };
        let found = self.tickets.iter().enumerate().find_map(|(at, ticket)| {
            ticket.sender.as_ref()?;
            Some((at, ticket.parts.iter().find(|part| of(part))?.number))
        });
        let Some((at, number)) = found else {
            return;
        };
        let mut next = self.tickets[at].clone();
        let mut refused = false;
        match outcome {
            Outcome::Failed(why) => {
                refused = why.code == code::RATE_LIMITED;
                missed(connection, outside, &mut next, number, why, now);
            }
            Outcome::Sent | Outcome::Unknown => {
                if let Some(part) = next.part(number) {
                    // Of an earlier try.
                    part.error = None;
                    part.state = if outcome == Outcome::Sent {
                        PartState::Sent
                    } else {
                        PartState::Unknown
                    };
                }
            }
        }
        self.step(connection, outside, at, next, refused, now);
    }

    fn tell_if_parked(&self, outside: &mut dyn Outside, id: &str) {
        if let Some(at) = self.position(id)
            && self.tickets[at].state == State::Parked
        {
            self.tell_parked(outside, at);
        }
    }

    /// Takes what happened to the parts of a plugin's send, and ends it once
    /// none is left. Answers whether that is written. If not, nothing more of it
    /// leaves while Parlo runs, and the next start asks the archive. `refused`
    /// is WhatsApp's refusal for the rate, which that write has to say too.
    fn step(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        mut next: Ticket,
        refused: bool,
        now: Now,
    ) -> bool {
        self.moves += 1;
        self.stamp(at, &mut next, now);
        let state = next.under_way();
        next.state = state.unwrap_or(State::Sending);
        let also = || {
            if refused {
                outside.rate_refused(connection, now)?;
            }
            Ok(())
        };
        let written = match state {
            Some(_) => store::save_with(connection, &next, also),
            None => store::end(connection, &mut next, now.at, also),
        };
        if let Err(error) = &written {
            store::warn("the end of a send could not be written", error);
        }
        let chat = next.chat.clone();
        if state.is_none() && written.is_ok() {
            let ticket = self.tickets.remove(at);
            self.forget(outside, &ticket.id);
        } else {
            self.tickets[at] = next;
        }
        self.line(connection, outside, &chat, now);
        written.is_ok()
    }

    /// Writes the ends that could not be.
    pub(super) fn end_what_is_over(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
    ) {
        let over: Vec<String> = self
            .tickets
            .iter()
            .filter(|ticket| ticket.sender.is_some() && ticket.under_way().is_none())
            .map(|ticket| ticket.id.clone())
            .collect();
        for id in over {
            if let Some(at) = self.position(&id) {
                let next = self.tickets[at].clone();
                self.step(connection, outside, at, next, false, now);
            }
        }
    }

    pub(super) fn cancel_waiting(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        by: CancelledBy,
        now: Now,
    ) -> bool {
        self.end_waiting(connection, outside, at, now, |part| part.cancel(by))
    }

    pub(super) fn fail_waiting(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        error: &Error,
        now: Now,
    ) -> bool {
        self.end_waiting(connection, outside, at, now, |part| {
            part.fail(error.clone());
        })
    }

    /// Ends what surely did not leave. What did, ends as it does.
    pub(super) fn end_waiting(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        now: Now,
        end: impl Fn(&mut Part),
    ) -> bool {
        let mut next = self.tickets[at].clone();
        self.stop_calls(outside, &next.id);
        if let Some(sender) = &mut next.sender {
            // Nor does it try again what WhatsApp has not answered for.
            sender.retry = false;
        }
        next.parts
            .iter_mut()
            .filter(|part| part.state == PartState::Waiting)
            .for_each(end);
        self.step(connection, outside, at, next, false, now)
    }

    /// The user deleted a plugin's send, or took it into the message box. When
    /// that cannot be written it stays for them here.
    pub(super) fn remove_made(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        now: Now,
    ) -> bool {
        let mut old = self.tickets[at].clone();
        if self.cancel_waiting(connection, outside, at, CancelledBy::User, now) {
            return true;
        }
        if let Some(at) = self.position(&old.id) {
            old.state = State::Parked;
            old.checked_at = None;
            old.findings.push(verdict::not_saved());
            self.tickets[at] = old;
        }
        false
    }

    /// Ends each of these that is still waiting, for the plugin's own reasons.
    pub(super) fn end_those(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
        which: impl Fn(&Ticket) -> bool,
    ) {
        let ids: Vec<String> = self
            .tickets
            .iter()
            .filter(|ticket| ticket.may_leave() && which(ticket))
            .map(|ticket| ticket.id.clone())
            .collect();
        self.together(connection, outside, now, |this, outside| {
            for id in ids {
                if let Some(at) = this.position(&id) {
                    this.end_waiting(connection, outside, at, now, Part::call_off);
                }
            }
        });
    }

    /// Nobody waits at the other end of this delivery any more: answered, cut
    /// off, or the instance ended.
    pub fn cause_over(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        cause: &str,
        now: Now,
    ) {
        self.end_those(connection, outside, now, |ticket| {
            let of = |sender: &Sender| {
                sender.way == Way::Awaited
                    && !sender.clicked
                    && sender.cause.as_deref() == Some(cause)
            };
            ticket.is_of(plugin) && ticket.sender.as_deref().is_some_and(of)
        });
    }

    /// How many sends end when the user turns this plugin off, for the dialog
    /// that asks.
    pub fn ending_with(&self, plugin: &str) -> usize {
        self.tickets
            .iter()
            .filter(|ticket| {
                ticket.is_of(plugin)
                    && goes_on(ticket)
                    && ticket.state != State::Parked
                    && ticket.may_leave()
            })
            .count()
    }

    /// The files the sends that are not over need, by plugin. What was prepared
    /// for an upload is kept as long.
    pub fn blobs(&self) -> BTreeSet<(&str, &str)> {
        self.tickets
            .iter()
            .filter_map(|ticket| Some((ticket, ticket.sender.as_ref()?)))
            .flat_map(|(ticket, sender)| {
                ticket
                    .parts
                    .iter()
                    .filter(|part| !part.state.is_over())
                    .filter_map(|part| Some((sender.plugin.as_str(), part.made()?.blob()?)))
            })
            .collect()
    }

    /// `outbox.status` of a send of the plugin's own, as it is now.
    pub fn status_of(
        &self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        asked: &SendStatus,
        now: Now,
    ) -> Result<SendTicket, Error> {
        let found = self.asked_for(connection, outside, plugin, asked, now)?;
        self.may_tell(connection, outside, plugin, &found)?;
        Ok(found)
    }

    /// Whether the plugin may still hear of this send. Its chat may have been
    /// locked or have left its scope since: then it is as any other of that
    /// chat. One to a number that was hidden from the start goes on as if it
    /// was nobody's, or the refusal would say that the chat is there.
    fn may_tell(
        &self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        ticket: &SendTicket,
    ) -> Result<(), Error> {
        let now = outside.standing(plugin, &ticket.chat.chat);
        match now {
            Standing::Hidden | Standing::OutOfScope if !self.is_as_nobodys(connection, ticket) => {
                Err(out_of_scope())
            }
            _ => Ok(()),
        }
    }

    fn is_as_nobodys(&self, connection: &Connection, ticket: &SendTicket) -> bool {
        let hidden = |held: &Ticket| {
            let ask = held.sender.as_ref().and_then(|sender| sender.ask);
            held.id == ticket.ticket && ask == Some(Ask::Hidden)
        };
        let nobody = |part: &types::PartStatus| {
            let why = part.error.as_ref().map(|error| error.code.as_str());
            why == Some(code::NOT_ON_WHATSAPP)
        };
        self.tickets.iter().any(hidden)
            || ticket.parts.iter().any(nobody)
            || store::was_hidden(connection, &ticket.ticket).unwrap_or(false)
    }

    fn asked_for(
        &self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        asked: &SendStatus,
        now: Now,
    ) -> Result<SendTicket, Error> {
        let (ticket, token) = (asked.ticket.as_deref(), asked.client_token.as_deref());
        let mut found = self.find(connection, plugin, ticket, token, &asked.account, now)?;
        let places = self.places(connection, outside, now);
        self.say_pace(connection, outside, &places, &mut found, now);
        Ok(found)
    }

    fn say_pace(
        &self,
        connection: &Connection,
        outside: &mut dyn Outside,
        places: &[Place],
        ticket: &mut SendTicket,
        now: Now,
    ) {
        ticket.pace = outside.pace(connection, &self.line_up(places), &ticket.ticket, now);
        let place = places
            .iter()
            .find(|place| self.tickets[place.at].id == ticket.ticket);
        if let (Some(pace), Some(held)) = (&mut ticket.pace, place.and_then(|place| place.held)) {
            pace.blocked_by = Some(held.by);
            pace.send_at = held.until;
        }
    }

    /// The same, once every part ended or `wait-ms` is over.
    /// [`Notice::Status`] carries the answer.
    pub fn await_status(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        asked: SendStatus,
        reply: u64,
        now: Now,
    ) {
        let wait = Duration::from_millis(asked.wait_ms.unwrap_or(0)).min(WAIT);
        self.waiters.push(Waiter {
            plugin: plugin.to_owned(),
            asked,
            reply,
            until: now.clock + wait,
        });
        self.answer_waiters(connection, outside, now);
    }

    pub(super) fn answer_waiters(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
    ) {
        for waiter in std::mem::take(&mut self.waiters) {
            let status = self.status_of(connection, outside, &waiter.plugin, &waiter.asked, now);
            let goes_on = status.as_ref().is_ok_and(|ticket| {
                ticket.parts.iter().any(|part| {
                    matches!(
                        part.state,
                        types::PartState::Waiting | types::PartState::Sending
                    )
                })
            });
            if goes_on && waiter.until > now.clock {
                self.waiters.push(waiter);
            } else {
                outside.tell(Notice::Status {
                    reply: waiter.reply,
                    result: status.map(Box::new),
                });
            }
        }
    }

    pub(super) fn find(
        &self,
        connection: &Connection,
        plugin: &str,
        ticket: Option<&str>,
        token: Option<&str>,
        account: &str,
        now: Now,
    ) -> Result<SendTicket, Error> {
        if ticket.is_none() == token.is_none() {
            let why = "name the ticket or its client token";
            return Err(Error::new(code::INVALID_PARAMS, why));
        }
        let held = self.tickets.iter().find(|held| {
            held.is_of(plugin)
                && (ticket == Some(held.id.as_str())
                    || token.is_some()
                        && token == held.sender.as_ref().and_then(|s| s.token.as_deref()))
        });
        if let Some(answer) = held.and_then(|held| held.answer(account)) {
            return Ok(answer);
        }
        let mut answer = store::ended(connection, plugin, ticket, token, now.at)
            .map_err(broken)?
            .ok_or_else(|| Error::new(code::GONE, "there is no such send"))?;
        account.clone_into(&mut answer.chat.account);
        for message in answer
            .parts
            .iter_mut()
            .filter_map(|part| part.message.as_mut())
        {
            account.clone_into(&mut message.account);
        }
        Ok(answer)
    }

    /// `outbox.withdraw`. What was handed over goes its way; the rest does not
    /// leave, also when the plugin may hear nothing of its chat any more.
    pub fn withdraw(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        asked: &SendStatus,
        now: Now,
    ) -> Result<Withdrawn, Error> {
        self.catch_up(connection, outside, now);
        let mut ticket = self.asked_for(connection, outside, plugin, asked, now)?;
        let mut withdrawn = false;
        if let Some(at) = self.position(&ticket.ticket) {
            let held = &self.tickets[at];
            let handed = held.parts.iter().any(|part| part.tries > 0);
            // One the user released is theirs, and one on its way to the
            // message box is there already for all this knows.
            let theirs = held.sender.as_ref().is_some_and(|sender| sender.clicked)
                || self.returning.contains_key(&held.id);
            if !theirs && held.may_leave() {
                let by = CancelledBy::Plugin;
                withdrawn = self.cancel_waiting(connection, outside, at, by, now) && !handed;
                ticket = self.asked_for(connection, outside, plugin, asked, now)?;
            }
        }
        self.may_tell(connection, outside, plugin, &ticket)?;
        Ok(Withdrawn { withdrawn, ticket })
    }

    /// What `ticket.changed` has to say since this was last asked, each ticket
    /// once and as it is now.
    pub fn changes(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        account: &str,
        now: Now,
    ) -> Vec<Change> {
        let changed = std::mem::take(&mut self.changed);
        if changed.is_empty() {
            return Vec::new();
        }
        let places = self.places(connection, outside, now);
        let mut changes = Vec::with_capacity(changed.len());
        for (id, plugin) in changed {
            let found = self.find(connection, &plugin, Some(&id), None, account, now);
            if let Ok(mut ticket) = found
                && self.may_tell(connection, outside, &plugin, &ticket).is_ok()
            {
                self.say_pace(connection, outside, &places, &mut ticket, now);
                changes.push(Change {
                    of_nobody: self.is_as_nobodys(connection, &ticket),
                    plugin,
                    ticket,
                });
            }
        }
        changes
    }

    /// Notes when a plugin's send changed, for its plugin.
    pub(super) fn stamp(&mut self, at: usize, next: &mut Ticket, now: Now) {
        let old = &self.tickets[at];
        let Some(sender) = &mut next.sender else {
            return;
        };
        sender.updated_at = now.at;
        let states = |ticket: &Ticket| -> Vec<PartState> {
            ticket.parts.iter().map(|part| part.state).collect()
        };
        let plugin = sender.plugin.clone();
        if old.state != next.state || states(old) != states(next) {
            self.changed.insert(next.id.clone(), plugin);
        }
    }
}

fn next_part(ticket: &Ticket) -> Option<u32> {
    let waiting = |part: &&Part| part.state == PartState::Waiting;
    ticket.parts.iter().find(waiting).map(|part| part.number)
}

/// A part surely did not leave. It tries again, waits for the user who
/// released it, or ends.
fn missed(
    connection: &Connection,
    outside: &mut dyn Outside,
    next: &mut Ticket,
    number: u32,
    why: Failure,
    now: Now,
) {
    let Some(part) = next.parts.iter_mut().find(|part| part.number == number) else {
        return;
    };
    let Some(sender) = &mut next.sender else {
        return;
    };
    if sender.retry && why.retryable {
        if why.code == code::RATE_LIMITED {
            // Nothing is tried until the user starts the line again, and
            // `Outside::turn` holds it until then.
            if sender.is_paced() {
                part.wait_again(why.error());
                return;
            }
        } else if let Some(at) = outside.retry_at(connection, part.tries, now) {
            part.wait_again(why.error());
            sender.retry_at = Some(at);
            return;
        }
    }
    // Without a bubble that says so, only the card can.
    if sender.clicked && part.state == PartState::Sending {
        part.state = PartState::Waiting;
        next.state = State::Parked;
        next.findings.push(verdict::refused(why));
        return;
    }
    part.fail(why.error());
}

fn check(parts: &[types::Part]) -> Result<(), Error> {
    let bad = |why: &str| Err(Error::new(code::INVALID_PARAMS, why));
    if parts.is_empty() {
        return bad("a send has at least one part");
    }
    for part in parts {
        match &part.what {
            PartContent::Text { text } if text.trim().is_empty() => {
                return bad("a text is empty");
            }
            PartContent::Document { name, .. } if name.trim().is_empty() => {
                return bad("a document has no name");
            }
            PartContent::Audio { waveform, .. } if !matches!(waveform.len(), 0 | 64) => {
                return bad("a waveform has 64 numbers");
            }
            PartContent::Location {
                latitude,
                longitude,
                ..
            } if !(-90.0..=90.0).contains(latitude) || !(-180.0..=180.0).contains(longitude) => {
                return bad("there is no such place");
            }
            _ => {}
        }
    }
    Ok(())
}

fn fits(parts: &[types::Part]) -> Result<(), Error> {
    if parts.len() > PARTS {
        return Err(Error::new(code::TOO_LARGE, "a send has at most 100 parts"));
    }
    Ok(())
}

/// Where a text has characters its reader does not see, or that change the
/// order of the others: the card of a proposal marks them. Not the ones an
/// emoji is made of.
pub fn unseen(text: &str) -> Vec<(usize, char)> {
    let hidden = |char: char| {
        matches!(char,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
            || char.is_control() && !matches!(char, '\n' | '\r' | '\t')
    };
    let mut found = Vec::new();
    let mut before = None;
    for (at, char) in text.char_indices() {
        let joins = char == '\u{200d}'
            && before.is_some_and(|before: char| before >= '\u{2190}' && !before.is_alphanumeric());
        if hidden(char) && !joins {
            found.push((at, char));
        }
        before = Some(char);
    }
    found
}

pub(super) fn out_of_scope() -> Error {
    Error::new(code::OUT_OF_SCOPE, "the plugin has no such chat")
}

fn broken(error: rusqlite::Error) -> Error {
    crate::plugins::data::Error::from(error).into()
}

fn not_held(error: rusqlite::Error) -> Error {
    store::warn("a plugin's send could not be kept", &error);
    broken(error)
}

/// Whether the user ended what its plugin had waiting after it was made. What
/// waits for a click of theirs stays, as when they turn the plugin off.
fn is_past(ticket: &Ticket, ended: &Ended) -> bool {
    let sender = ticket.sender.as_ref();
    sender.is_some_and(|sender| sender.ended < ended.of(&sender.plugin))
        && goes_on(ticket)
        && ticket.state != State::Parked
}
