//! Every way a ticket moves.
//!
//! Each step is worked out on a copy, written, and only then taken and told.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rusqlite::Connection;
use serde_json::Value;

use super::ports::{End, GiveBack, HookCall, NoBox, Notice, Now, Outside, Release, ReleasedPart};
use super::ticket::{
    Finding, HOST, Hook, Kind, OnError, Part, PartKind, PartState, Quote, Stage, State, Ticket,
};
use super::verdict::{self, Verdict};
use super::{GESTURE, GIVE_BACK, LONGEST_TIMEOUT, store};
use crate::plugins::types::{Error, Label, code};

/// The held sends of one account.
#[derive(Default)]
pub struct Outbox {
    /// In the order they were made.
    tickets: Vec<Ticket>,
    calls: BTreeMap<u64, Call>,
    /// Texts the window was asked to take.
    returning: BTreeMap<String, Returning>,
    /// What the user did on a plugin's part of a card.
    gestures: Vec<Gesture>,
    /// Pasted pictures still being encoded, by ticket and part.
    encoding: BTreeSet<(String, u32)>,
    /// Parlo is ending: nothing is let through any more.
    closing: bool,
    last_call: u64,
    last_ticket: u64,
    /// The archive could not be read: nothing is held, and what a hook covers
    /// is refused.
    off: bool,
}

struct Call {
    ticket: String,
    hook: Hook,
    deadline: Duration,
    /// What a guard said, kept until the others did too.
    said: Option<Result<Vec<Finding>, Option<Label>>>,
}

struct Returning {
    why: Why,
    /// None once the ticket stopped waiting for it. The window may still take
    /// the text, so until it says, nobody sends that.
    until: Option<Duration>,
    /// What hooks answered meanwhile.
    late: Vec<(u64, Result<Value, Error>)>,
}

enum Why {
    /// Edit on the card.
    Edit,
    /// A transform stopped it.
    Stop(Option<Label>),
    /// A plugin's call, and the number its answer carries.
    Restore(u64),
    /// Whoever asked was told already that nothing came of it.
    Late,
}

struct Gesture {
    plugin: String,
    ticket: String,
    action: String,
    /// The texts on that part of the card at that moment.
    shown: Vec<String>,
    until: Duration,
}

/// A composer Send, before anything of it was done.
#[derive(Clone, Debug, PartialEq)]
pub struct New {
    /// The canonical id.
    pub chat: String,
    pub kind: Kind,
    pub text: String,
    pub mentions: Vec<String>,
    pub quote: Option<Quote>,
    pub editing: Option<String>,
    /// In the order they were staged. A text and an edit have one.
    pub parts: Vec<PartKind>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accepted {
    /// It goes as if there were no plugins.
    Pass,
    /// It is held, under this id.
    Held(String),
}

/// What `outbox.status` answers.
#[derive(Clone, Debug, PartialEq)]
pub struct Status<'a> {
    pub ticket: &'a Ticket,
    /// It waits for the plugin that asks.
    pub yours: bool,
}

impl Outbox {
    /// Reads the tickets when the archive opens. What was under way when Parlo
    /// ended waits for the user, and nothing is sent.
    pub fn open(connection: &Connection) -> Self {
        match store::open(connection) {
            Ok(tickets) => Self {
                tickets,
                last_ticket: launch(),
                ..Self::default()
            },
            Err(error) => {
                store::warn("the held sends could not be read", &error);
                Self {
                    off: true,
                    ..Self::default()
                }
            }
        }
    }

    /// Every ticket, in the order they were made.
    pub fn tickets(&self) -> &[Ticket] {
        &self.tickets
    }

    /// Takes a send, once upstream's own checks passed. On an error nothing is
    /// held and nothing was sent: the text goes back to the user.
    pub fn accept(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        new: New,
        now: Now,
    ) -> Result<Accepted, Error> {
        self.catch_up(connection, outside, now);
        self.last_ticket += 1;
        let id = format!("{:011x}-{:x}", now.at, self.last_ticket);
        let mut ticket = made(id, new, now);
        let hooks = outside.hooks(&ticket);
        if hooks.is_empty() && !self.has_a_line(&ticket.chat) {
            return Ok(Accepted::Pass);
        }
        if self.off {
            return Err(Error::new(code::UNAVAILABLE, "held sends are off"));
        }
        ticket.holder = hooks
            .iter()
            .find(|hook| hook.stage == Stage::Transform)
            .map(|hook| hook.plugin.clone());
        ticket.seq = store::insert(connection, &ticket).map_err(|error| {
            store::warn("a send could not be held", &error);
            crate::plugins::data::Error::from(error)
        })?;
        let id = ticket.id.clone();
        let pictures = ticket.parts.iter().filter(|part| part.is_picture());
        self.encoding
            .extend(pictures.map(|part| (id.clone(), part.number)));
        self.tickets.push(ticket);
        self.advance(connection, outside, &id, now);
        Ok(Accepted::Held(id))
    }

    /// Whether [`Self::accept`] would hold a send, to refuse one it cannot take
    /// now.
    pub fn covers(&self, outside: &mut dyn Outside, new: New, now: Now) -> bool {
        let ticket = made(String::new(), new, now);
        self.has_a_line(&ticket.chat) || !outside.hooks(&ticket).is_empty()
    }

    fn has_a_line(&self, chat: &str) -> bool {
        self.tickets
            .iter()
            .any(|held| held.chat == chat && matches!(held.state, State::Checking | State::Queued))
    }

    /// Parlo is ending, and with it the plugins: what they were not done with
    /// waits for the user, whatever their hooks say of failing.
    pub fn close(&mut self, connection: &Connection, outside: &mut dyn Outside, now: Now) {
        self.closing = true;
        for at in 0..self.tickets.len() {
            if matches!(self.tickets[at].state, State::Checking | State::Queued) {
                let finding = verdict::interrupted();
                self.park(connection, outside, at, None, Some(finding), now);
            }
        }
    }

    /// The bytes of a pasted picture, once encoded, or that they could not be.
    /// The first hook waits for all of them.
    pub fn picture(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        part: u32,
        png: Option<&[u8]>,
        now: Now,
    ) {
        self.encoding.remove(&(ticket.to_owned(), part));
        let Some(at) = self.position(ticket) else {
            return;
        };
        let kept = png.is_some_and(|png| {
            store::keep_picture(connection, ticket, part, png)
                .inspect_err(|error| store::warn("a picture could not be kept", error))
                .is_ok()
        });
        if !kept {
            self.park(connection, outside, at, None, Some(verdict::picture()), now);
            return;
        }
        if let Some(Part {
            kind: PartKind::Picture { stored, .. },
            ..
        }) = self.tickets[at].part(part)
        {
            *stored = true;
        }
        self.advance(connection, outside, ticket, now);
        if let Some(at) = self.position(ticket) {
            self.line(connection, outside, &self.tickets[at].chat.clone(), now);
        }
    }

    /// A hook answered, or could not.
    pub fn answered(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        call: u64,
        answer: Result<Value, Error>,
        now: Now,
    ) {
        self.catch_up(connection, outside, now);
        self.take(connection, outside, call, answer, now);
    }

    fn take(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        call: u64,
        answer: Result<Value, Error>,
        now: Now,
    ) {
        let Some(waiting) = self.calls.get_mut(&call).filter(|call| call.said.is_none()) else {
            return;
        };
        if let Some(returning) = self.returning.get_mut(&waiting.ticket) {
            // It may be in the message box by now, so it must not leave too.
            returning.late.push((call, answer));
            return;
        }
        if waiting.hook.stage == Stage::Guard {
            let said = answer
                .and_then(|answer| verdict::findings(&waiting.hook.plugin, answer))
                .map_err(|error| verdict::reason(&error));
            waiting.said = Some(said);
            let ticket = waiting.ticket.clone();
            self.finish(connection, outside, &ticket, now);
            return;
        }
        let Some(waiting) = self.calls.remove(&call) else {
            return;
        };
        let Some(at) = self.position(&waiting.ticket) else {
            return;
        };
        match answer.and_then(Verdict::read) {
            Ok(Verdict::Continue { text, mentions }) => {
                self.pass(
                    connection,
                    outside,
                    at,
                    &waiting.hook.plugin,
                    text,
                    mentions,
                    now,
                );
            }
            Ok(Verdict::Park { reason }) => {
                self.park(connection, outside, at, Some(reason), None, now);
            }
            Ok(Verdict::Stop { reason }) => {
                self.give_back(connection, outside, at, None, Why::Stop(reason), now);
            }
            Err(error) => {
                let why = verdict::reason(&error);
                self.no_answer(connection, outside, at, &waiting.hook, why, now);
            }
        }
    }

    /// Send on the host's card. `accepted` are the findings the user clicked
    /// the answer of, by who wrote them and their id.
    pub fn send(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        accepted: &[(String, String)],
        now: Now,
    ) -> Result<(), Error> {
        self.catch_up(connection, outside, now);
        let at = self.position(ticket).ok_or_else(gone)?;
        let old = &self.tickets[at];
        let clicked = |finding: &Finding| {
            accepted
                .iter()
                .any(|(by, id)| finding.is(by, id) && finding.answer.is_some())
        };
        if !old.can_send()
            || self.returning.contains_key(ticket)
            || old.findings.iter().any(|f| f.stops() && !clicked(f))
        {
            return Err(Error::new(
                code::INVALID_PARAMS,
                "it cannot be sent as it is",
            ));
        }
        let mut next = old.clone();
        next.findings.retain(|finding| !finding.passing());
        for finding in &mut next.findings {
            finding.accepted_at.get_or_insert(now.at);
        }
        let guards: Vec<Hook> = outside
            .hooks(&next)
            .into_iter()
            .filter(|hook| hook.stage == Stage::Guard)
            .collect();
        let longest = guards.iter().map(timeout).max().unwrap_or_default();
        let fresh = next.transformed
            && next.checked_at.is_some_and(|checked| {
                u128::try_from(now.at - checked).is_ok_and(|age| age <= longest.as_millis())
            })
            && guards
                .iter()
                .all(|guard| next.checked_by.contains(&guard.plugin));
        let checked = next.transformed && (guards.is_empty() || fresh);
        if checked {
            next.state = State::Queued;
        } else {
            next.state = State::Checking;
            // Cut short, the new check must not leave the old one standing.
            next.checked_at = None;
        }
        if !self.write(connection, outside, at, next, now) {
            return Err(unavailable());
        }
        if checked {
            self.line(connection, outside, &self.tickets[at].chat.clone(), now);
        } else {
            self.advance(connection, outside, ticket, now);
        }
        Ok(())
    }

    /// Edit on the host's card: what was typed goes back to the message box.
    pub fn edit(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        now: Now,
    ) -> Result<(), Error> {
        let at = self.position(ticket).ok_or_else(gone)?;
        self.may_return(at)?;
        self.give_back(connection, outside, at, None, Why::Edit, now);
        Ok(())
    }

    /// Delete on the host's card.
    pub fn delete(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        now: Now,
    ) -> Result<(), Error> {
        let at = self.position(ticket).ok_or_else(gone)?;
        if self.tickets[at].state == State::Sending {
            return Err(gone());
        }
        self.remove(connection, outside, at, now);
        Ok(())
    }

    /// The window took a text into the box and the draft is stored, or it did
    /// not.
    pub fn returned(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        result: Result<(), NoBox>,
        now: Now,
    ) {
        let Some(returning) = self.returning.remove(ticket) else {
            return;
        };
        let Some(at) = self.position(ticket) else {
            return;
        };
        if let Why::Restore(reply) = returning.why {
            outside.tell(Notice::Restored {
                reply,
                result: result.map_err(|why| match why {
                    NoBox::Busy => Error::new("busy", "the message box is in use"),
                    NoBox::NotOpen => Error::new("not-open", "its chat is not on screen"),
                }),
            });
        }
        let Err(why) = result else {
            self.remove(connection, outside, at, now);
            return;
        };
        match returning.why {
            Why::Stop(reason) => {
                self.park(connection, outside, at, reason, None, now);
                return;
            }
            Why::Edit => outside.tell(Notice::NotGivenBack {
                ticket: ticket.to_owned(),
                why,
            }),
            Why::Restore(_) | Why::Late => {}
        }
        // It goes on where it was.
        for (call, answer) in returning.late {
            self.take(connection, outside, call, answer, now);
        }
        if let Some(at) = self.position(ticket) {
            self.line(connection, outside, &self.tickets[at].chat.clone(), now);
        }
    }

    /// The user used a control a plugin drew on this ticket's card, where
    /// these texts were to be read.
    pub fn acted(
        &mut self,
        plugin: &str,
        ticket: &str,
        action: &str,
        shown: Vec<String>,
        now: Now,
    ) {
        self.gestures.push(Gesture {
            plugin: plugin.to_owned(),
            ticket: ticket.to_owned(),
            action: action.to_owned(),
            shown,
            until: now.clock + GESTURE,
        });
    }

    /// `outbox.status`.
    pub fn status(&self, plugin: &str, ticket: &str) -> Result<Status<'_>, Error> {
        let at = self.concerning(plugin, ticket)?;
        let ticket = &self.tickets[at];
        Ok(Status {
            yours: ticket.holder.as_deref() == Some(plugin),
            ticket,
        })
    }

    /// `outbox.resolve`: the transform that holds a ticket lets it go on, in
    /// answer to the user. With a text they were not shown, it parks once more:
    /// the host's card shows it, and has the Send.
    #[expect(clippy::too_many_arguments, reason = "the request's own fields")]
    pub fn resolve(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        ticket: &str,
        text: Option<String>,
        mentions: Option<Vec<String>>,
        cause: &str,
        now: Now,
    ) -> Result<(), Error> {
        self.catch_up(connection, outside, now);
        let at = self.position(ticket).ok_or_else(gone)?;
        let held = &self.tickets[at];
        if held.holder.as_deref() != Some(plugin)
            || !matches!(held.state, State::Checking | State::Parked)
            // Nothing would come of it: its picture is lost.
            || held.waits_for_a_picture()
            || self.returning.contains_key(ticket)
        {
            return Err(gone());
        }
        if text.as_ref().is_some_and(|text| text.trim().is_empty()) {
            return Err(Error::new(code::INVALID_PARAMS, "the text is empty"));
        }
        let gesture = self.gesture(plugin, ticket, cause, now)?;
        let was_shown = text.as_ref().is_none_or(|text| {
            let mut shown = gesture.shown.iter().chain([&held.text]);
            shown.any(|shown| shown.trim() == text.trim())
        });
        self.stop_calls(outside, ticket);
        let mut next = passed(&self.tickets[at], plugin, text, mentions);
        if !was_shown {
            next.state = State::Parked;
            next.findings.push(verdict::changed());
        }
        if !self.write(connection, outside, at, next, now) {
            return Err(unavailable());
        }
        self.use_up(ticket, cause);
        if was_shown {
            self.advance(connection, outside, ticket, now);
        } else {
            self.tell_parked(outside, at);
            self.line(connection, outside, &self.tickets[at].chat.clone(), now);
        }
        Ok(())
    }

    /// `outbox.restore`: a plugin gives a text back to the message box, in
    /// answer to the user. [`Notice::Restored`] carries the answer.
    #[expect(clippy::too_many_arguments, reason = "the request's own fields")]
    pub fn restore(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        ticket: &str,
        text: Option<(String, Vec<String>)>,
        cause: &str,
        reply: u64,
        now: Now,
    ) -> Result<(), Error> {
        let at = self.concerning(plugin, ticket)?;
        self.may_return(at)?;
        self.gesture(plugin, ticket, cause, now)?;
        self.use_up(ticket, cause);
        self.give_back(connection, outside, at, text, Why::Restore(reply), now);
        Ok(())
    }

    /// The id a part's message is about to be stored under. False when that
    /// could not be written: then the message must not be stored nor sent, or
    /// a later start could not tell that it was.
    pub fn row_due(
        &mut self,
        connection: &Connection,
        ticket: &str,
        part: u32,
        message: &str,
    ) -> bool {
        let Some(at) = self.position(ticket) else {
            // Its chat was cleared: upstream decides what becomes of it.
            return true;
        };
        let mut next = self.tickets[at].clone();
        if let Some(part) = next.part(part) {
            part.message = Some(message.to_owned());
        }
        match store::save(connection, &next) {
            Ok(()) => {
                self.tickets[at] = next;
                true
            }
            Err(error) => {
                store::warn("a message's id could not be kept", &error);
                false
            }
        }
    }

    /// A part ended. Answers, for the one with the text, what `message.stored`
    /// says of the ticket.
    pub fn ended(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        part: u32,
        end: End,
        now: Now,
    ) -> Option<About> {
        let at = self.position(ticket)?;
        let held = &self.tickets[at];
        let known = |known: &Part| known.number == part && known.state == PartState::Sending;
        if held.state != State::Sending || !held.parts.iter().any(known) {
            return None;
        }
        let about = (part == 0 && end == End::Done).then(|| About::of(held));
        let mut next = held.clone();
        match end {
            End::Done | End::Cancelled => next.parts.retain(|known| known.number != part),
            End::Failed(why) => {
                if let Some(part) = next.part(part) {
                    part.state = PartState::Failed;
                    part.message = None;
                }
                next.findings.retain(|finding| !finding.is(HOST, "refused"));
                next.findings.push(verdict::refused(why));
            }
        }
        if next.parts.is_empty() {
            self.remove(connection, outside, at, now);
        } else {
            if !next
                .parts
                .iter()
                .any(|part| part.state == PartState::Sending)
            {
                next.state = State::Parked;
            }
            let parked = next.state == State::Parked;
            // What already left is gone from the ticket whatever happens. If
            // that is not written, the next start finds its message.
            if let Err(error) = store::save(connection, &next) {
                store::warn("the end of a send could not be written", &error);
            }
            self.tickets[at] = next;
            if parked {
                self.tell_parked(outside, at);
            }
        }
        about
    }

    /// A plugin was disabled or removed. What it was checking waits for the
    /// user.
    pub fn plugin_gone(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        now: Now,
    ) {
        self.gestures.retain(|gesture| gesture.plugin != plugin);
        let mut cut: Vec<(String, String)> = self
            .calls
            .values()
            .filter(|call| call.hook.plugin == plugin)
            .map(|call| (call.ticket.clone(), call.hook.name.clone()))
            .collect();
        cut.dedup_by(|a, b| a.0 == b.0);
        for (ticket, name) in cut {
            if let Some(at) = self.position(&ticket) {
                let finding = verdict::turned_off(&name);
                self.park(connection, outside, at, None, Some(finding), now);
            }
        }
    }

    /// The account was unlinked, and its archive emptied.
    pub fn unlinked(&mut self, outside: &mut dyn Outside) {
        for call in std::mem::take(&mut self.calls).into_keys() {
            outside.cancel(call);
        }
        for ticket in self.tickets.drain(..) {
            outside.tell(Notice::Ended { ticket: ticket.id });
        }
        self.returning.clear();
        self.gestures.clear();
        self.encoding.clear();
        self.off = false;
    }

    /// When [`Self::tick`] has something to do next.
    pub fn next_deadline(&self) -> Option<Duration> {
        let calls = self
            .calls
            .values()
            .filter(|call| call.said.is_none() && !self.returning.contains_key(&call.ticket))
            .map(|call| call.deadline);
        calls
            .chain(
                self.returning
                    .values()
                    .filter_map(|returning| returning.until),
            )
            .min()
    }

    /// Ends what waited too long.
    pub fn tick(&mut self, connection: &Connection, outside: &mut dyn Outside, now: Now) {
        self.catch_up(connection, outside, now);
        self.gestures.retain(|gesture| gesture.until > now.clock);
        let silent: Vec<String> = self
            .returning
            .iter()
            .filter(|(_, returning)| returning.until.is_some_and(|until| until <= now.clock))
            .map(|(ticket, _)| ticket.clone())
            .collect();
        for ticket in silent {
            let Some(returning) = self.returning.get_mut(&ticket) else {
                continue;
            };
            returning.until = None;
            let reason = match std::mem::replace(&mut returning.why, Why::Late) {
                Why::Restore(reply) => {
                    let result = Err(unavailable());
                    outside.tell(Notice::Restored { reply, result });
                    None
                }
                Why::Stop(reason) => reason,
                Why::Edit | Why::Late => None,
            };
            if let Some(at) = self.position(&ticket)
                && self.tickets[at].state != State::Parked
            {
                let finding = reason.is_none().then(verdict::interrupted);
                self.park(connection, outside, at, reason, finding, now);
            }
        }
        while let Some(call) = self.overdue(now) {
            outside.cancel(call);
            let error = Error::new(code::FAILED, "the hook did not answer in time");
            self.take(connection, outside, call, Err(error), now);
        }
    }

    fn overdue(&self, now: Now) -> Option<u64> {
        self.calls
            .iter()
            .find(|(_, call)| {
                call.said.is_none()
                    && call.deadline <= now.clock
                    && !self.returning.contains_key(&call.ticket)
            })
            .map(|(id, _)| *id)
    }

    /// Calls the next hooks of a ticket that is being checked, or puts it in
    /// line when there are none.
    fn advance(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        now: Now,
    ) {
        let Some(at) = self.position(ticket) else {
            return;
        };
        let held = &self.tickets[at];
        if held.state != State::Checking {
            return;
        }
        if self.closing {
            let finding = verdict::interrupted();
            self.park(connection, outside, at, None, Some(finding), now);
            return;
        }
        if held.waits_for_a_picture() {
            return;
        }
        let hooks = outside.hooks(held);
        if !held.transformed {
            let next = hooks
                .iter()
                .find(|hook| hook.stage == Stage::Transform && !held.passed.contains(&hook.plugin));
            if let Some(hook) = next {
                if held.holder.as_ref() != Some(&hook.plugin) {
                    let mut next = held.clone();
                    next.holder = Some(hook.plugin.clone());
                    if !self.write(connection, outside, at, next, now) {
                        return;
                    }
                }
                if hook.reachable {
                    let call = self.expect(at, hook, now);
                    outside.call(call);
                } else {
                    self.no_answer(connection, outside, at, hook, hook.away.clone(), now);
                }
                return;
            }
        }
        if !held.transformed || held.holder.is_some() {
            let mut next = held.clone();
            next.transformed = true;
            next.holder = None;
            if !self.write(connection, outside, at, next, now) {
                return;
            }
        }
        let mut calls = Vec::new();
        for guard in hooks.iter().filter(|hook| hook.stage == Stage::Guard) {
            let call = self.expect(at, guard, now);
            if guard.reachable {
                calls.push(call);
            } else if let Some(waiting) = self.calls.get_mut(&call.call) {
                waiting.said = Some(Err(guard.away.clone()));
            }
        }
        for call in calls {
            outside.call(call);
        }
        self.finish(connection, outside, ticket, now);
    }

    fn expect(&mut self, at: usize, hook: &Hook, now: Now) -> HookCall {
        let ticket = &self.tickets[at];
        self.last_call += 1;
        self.calls.insert(
            self.last_call,
            Call {
                ticket: ticket.id.clone(),
                hook: hook.clone(),
                deadline: now.clock + timeout(hook),
                said: None,
            },
        );
        let accepted = |finding: &&Finding| {
            hook.stage == Stage::Guard && finding.by == hook.plugin && finding.accepted_at.is_some()
        };
        HookCall {
            call: self.last_call,
            hook: hook.clone(),
            ticket: ticket.id.clone(),
            chat: ticket.chat.clone(),
            kind: ticket.kind,
            text: ticket.text.clone(),
            mentions: ticket.mentions.clone(),
            accepted: ticket
                .findings
                .iter()
                .filter(accepted)
                .map(|finding| finding.id.clone())
                .collect(),
        }
    }

    /// Once every guard had its say: what is new stops the ticket.
    fn finish(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        ticket: &str,
        now: Now,
    ) {
        let of_ticket = |call: &Call| call.ticket == ticket;
        if self
            .calls
            .values()
            .any(|call| of_ticket(call) && call.said.is_none())
        {
            return;
        }
        let Some(at) = self.position(ticket) else {
            return;
        };
        let mut next = self.tickets[at].clone();
        next.findings
            .retain(|finding| finding.accepted_at.is_some());
        next.checked_by.clear();
        next.checked_at = Some(now.at);
        let done: Vec<u64> = self
            .calls
            .iter()
            .filter(|(_, call)| of_ticket(call))
            .map(|(id, _)| *id)
            .collect();
        let mut notices = Vec::new();
        for call in done {
            let Some(Call {
                hook,
                said: Some(said),
                ..
            }) = self.calls.remove(&call)
            else {
                continue;
            };
            next.checked_by.push(hook.plugin.clone());
            let found = match said {
                Ok(found) => {
                    notices.push(Notice::Checked {
                        plugin: hook.plugin,
                    });
                    found
                }
                Err(why) if hook.on_error == OnError::Park => vec![verdict::unchecked(&hook, why)],
                Err(why) => {
                    notices.push(Notice::Skipped {
                        plugin: hook.plugin,
                        name: hook.name,
                        reason: why,
                    });
                    Vec::new()
                }
            };
            for finding in found {
                if !next
                    .findings
                    .iter()
                    .any(|known| known.is(&finding.by, &finding.id))
                {
                    next.findings.push(finding);
                }
            }
        }
        let clean = next.findings.iter().all(|f| f.accepted_at.is_some());
        next.state = if clean { State::Queued } else { State::Parked };
        next.findings.sort_by_key(|finding| finding.level as u8);
        let chat = next.chat.clone();
        if !self.write(connection, outside, at, next, now) {
            return;
        }
        for notice in notices {
            outside.tell(notice);
        }
        if !clean {
            self.tell_parked(outside, at);
        }
        self.line(connection, outside, &chat, now);
    }

    /// A transform is done with the ticket.
    #[expect(clippy::too_many_arguments, reason = "the verdict's own fields")]
    fn pass(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        plugin: &str,
        text: Option<String>,
        mentions: Option<Vec<String>>,
        now: Now,
    ) -> bool {
        let next = passed(&self.tickets[at], plugin, text, mentions);
        let ticket = next.id.clone();
        if !self.write(connection, outside, at, next, now) {
            return false;
        }
        self.advance(connection, outside, &ticket, now);
        true
    }

    /// A transform could not answer.
    fn no_answer(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        hook: &Hook,
        why: Option<Label>,
        now: Now,
    ) {
        match hook.on_error {
            OnError::Park => {
                let reason = verdict::no_answer(hook, why);
                self.park(connection, outside, at, Some(reason), None, now);
            }
            OnError::Pass => {
                if self.pass(connection, outside, at, &hook.plugin, None, None, now) {
                    outside.tell(Notice::Skipped {
                        plugin: hook.plugin.clone(),
                        name: hook.name.clone(),
                        reason: why,
                    });
                }
            }
        }
    }

    /// Leaves a ticket to the user, with what is known of why.
    fn park(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        reason: Option<Label>,
        finding: Option<Finding>,
        now: Now,
    ) {
        let ticket = self.tickets[at].id.clone();
        self.stop_calls(outside, &ticket);
        let mut next = self.tickets[at].clone();
        next.state = State::Parked;
        if reason.is_some() {
            next.reason = reason;
        }
        if let Some(finding) = finding {
            next.findings
                .retain(|known| !known.is(&finding.by, &finding.id));
            next.findings.push(finding);
        }
        let chat = next.chat.clone();
        if self.write(connection, outside, at, next, now) {
            self.tell_parked(outside, at);
            self.line(connection, outside, &chat, now);
        }
    }

    fn tell_parked(&self, outside: &mut dyn Outside, at: usize) {
        outside.tell(Notice::Parked {
            ticket: self.tickets[at].id.clone(),
            chat: self.tickets[at].chat.clone(),
        });
    }

    /// Releases what has nothing older of its chat before it.
    fn line(&mut self, connection: &Connection, outside: &mut dyn Outside, chat: &str, now: Now) {
        while !self.closing {
            let first = self.tickets.iter().position(|ticket| {
                ticket.chat == chat && matches!(ticket.state, State::Checking | State::Queued)
            });
            let Some(at) = first else {
                return;
            };
            let ticket = &self.tickets[at];
            if ticket.state == State::Checking
                || ticket.waits_for_a_picture()
                || self.returning.contains_key(&ticket.id)
            {
                return;
            }
            if let Err(why) = outside.may_send(ticket) {
                let mut next = ticket.clone();
                next.state = State::Parked;
                next.findings.push(verdict::refused(why));
                if self.write(connection, outside, at, next, now) {
                    self.tell_parked(outside, at);
                }
                continue;
            }
            let mut next = ticket.clone();
            let release = match release(connection, &next) {
                Ok(release) => release,
                Err(error) => {
                    store::warn("a picture could not be read", &error);
                    next.state = State::Parked;
                    next.findings.push(verdict::picture());
                    if self.write(connection, outside, at, next, now) {
                        self.tell_parked(outside, at);
                    }
                    continue;
                }
            };
            next.state = State::Sending;
            for part in &mut next.parts {
                part.state = PartState::Sending;
                part.message = None;
            }
            if self.write(connection, outside, at, next, now) {
                outside.send(release);
            }
        }
    }

    /// Commits a step and takes it. When it cannot be written, the ticket
    /// waits for the user here; what is on disk waits for them at the next
    /// start.
    fn write(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        next: Ticket,
        now: Now,
    ) -> bool {
        match store::save(connection, &next) {
            Ok(()) => {
                self.tickets[at] = next;
                true
            }
            Err(error) => {
                store::warn("a held send could not be written", &error);
                let ticket = self.tickets[at].id.clone();
                self.stop_calls(outside, &ticket);
                let held = &mut self.tickets[at];
                held.state = State::Parked;
                held.findings
                    .retain(|finding| !finding.is(HOST, "not-saved"));
                held.findings.push(verdict::not_saved());
                // What the guards said may not have been written either.
                held.checked_at = None;
                let chat = held.chat.clone();
                self.tell_parked(outside, at);
                self.line(connection, outside, &chat, now);
                false
            }
        }
    }

    /// Takes a ticket out. If that cannot be written it shows up again at the
    /// next start, unless its messages are there.
    fn remove(&mut self, connection: &Connection, outside: &mut dyn Outside, at: usize, now: Now) {
        let ticket = self.tickets.remove(at);
        self.forget(outside, &ticket.id);
        if let Err(error) = store::delete(connection, &ticket.id) {
            store::warn("an ended send could not be deleted", &error);
        }
        self.line(connection, outside, &ticket.chat, now);
    }

    fn forget(&mut self, outside: &mut dyn Outside, ticket: &str) {
        self.stop_calls(outside, ticket);
        if let Some(Returning {
            why: Why::Restore(reply),
            ..
        }) = self.returning.remove(ticket)
        {
            let result = Err(gone());
            outside.tell(Notice::Restored { reply, result });
        }
        self.gestures.retain(|gesture| gesture.ticket != ticket);
        self.encoding.retain(|(of, _)| of != ticket);
        outside.tell(Notice::Ended {
            ticket: ticket.to_owned(),
        });
    }

    fn stop_calls(&mut self, outside: &mut dyn Outside, ticket: &str) {
        self.calls.retain(|id, call| {
            let keep = call.ticket != ticket;
            if !keep && call.said.is_none() {
                outside.cancel(*id);
            }
            keep
        });
    }

    fn give_back(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        text: Option<(String, Vec<String>)>,
        why: Why,
        now: Now,
    ) {
        let ticket = &self.tickets[at];
        let (text, mentions) = text.unwrap_or_else(|| {
            if ticket.text_left() {
                (ticket.typed.clone(), ticket.typed_mentions.clone())
            } else {
                Default::default()
            }
        });
        let back = GiveBack {
            ticket: ticket.id.clone(),
            chat: ticket.chat.clone(),
            text,
            mentions,
            quote: ticket.quote.clone(),
            editing: ticket.editing.clone(),
            // A picture that cannot be read cannot be given back either.
            parts: ticket
                .parts
                .iter()
                .filter_map(|part| released(connection, &ticket.id, part).ok())
                .filter(|part| *part != ReleasedPart::Text)
                .collect(),
            reason: match &why {
                Why::Stop(reason) => reason.clone(),
                Why::Edit | Why::Restore(_) | Why::Late => None,
            },
        };
        self.returning.insert(
            ticket.id.clone(),
            Returning {
                why,
                until: Some(now.clock + GIVE_BACK),
                late: Vec::new(),
            },
        );
        outside.give_back(back);
    }

    fn may_return(&self, at: usize) -> Result<(), Error> {
        let ticket = &self.tickets[at];
        if ticket.state == State::Sending || self.returning.contains_key(&ticket.id) {
            return Err(gone());
        }
        // It could not go along, and the ticket would take it with it.
        if self.encoding.iter().any(|(of, _)| *of == ticket.id) {
            let why = "a pasted picture is still being kept";
            return Err(Error::new(code::BUSY, why).retryable());
        }
        Ok(())
    }

    /// One click lets a plugin do one thing.
    fn use_up(&mut self, ticket: &str, cause: &str) {
        self.gestures
            .retain(|known| known.ticket != ticket || known.action != cause);
    }

    fn gesture(
        &self,
        plugin: &str,
        ticket: &str,
        cause: &str,
        now: Now,
    ) -> Result<&Gesture, Error> {
        self.gestures
            .iter()
            .find(|gesture| {
                gesture.plugin == plugin
                    && gesture.ticket == ticket
                    && gesture.action == cause
                    && gesture.until > now.clock
            })
            .ok_or_else(|| Error::new("needs-gesture", "only in answer to the user"))
    }

    fn position(&self, ticket: &str) -> Option<usize> {
        self.tickets.iter().position(|held| held.id == ticket)
    }

    /// The same refusal for one that ended and for one that is not the
    /// plugin's, so that asking tells nothing.
    fn concerning(&self, plugin: &str, ticket: &str) -> Result<usize, Error> {
        let at = self.position(ticket).ok_or_else(gone)?;
        let calls = |call: &Call| call.ticket == ticket && call.hook.plugin == plugin;
        if self.tickets[at].concerns(plugin) || self.calls.values().any(calls) {
            Ok(at)
        } else {
            Err(gone())
        }
    }

    /// Follows what happened to the chats since the last call: a chat that was
    /// cleared takes its tickets with it, and a privacy id becomes a number.
    fn catch_up(&mut self, connection: &Connection, outside: &mut dyn Outside, now: Now) {
        // Also with none held: what is owed must not take the next one along.
        match store::settle(connection) {
            Ok(false) => {}
            Ok(true) => {
                let left = store::ids(connection);
                let mut ended = Vec::new();
                if let Ok(left) = left {
                    self.tickets.retain(|ticket| {
                        let keep = left.contains(&ticket.id);
                        if !keep {
                            ended.push(ticket.id.clone());
                        }
                        keep
                    });
                }
                for ticket in ended {
                    self.forget(outside, &ticket);
                }
            }
            Err(error) => store::warn("a cleared chat could not be followed", &error),
        }
        let mut followed = true;
        for at in 0..self.tickets.len() {
            let Ok(Some(chat)) = store::moved(connection, &self.tickets[at].chat) else {
                continue;
            };
            match store::move_chat(connection, &self.tickets[at].id, &chat) {
                Ok(()) => self.tickets[at].chat = chat,
                Err(error) => {
                    followed = false;
                    store::warn("a held send could not follow its chat", &error);
                }
            }
        }
        if followed && let Err(error) = store::forget_moves(connection) {
            store::warn("a merged chat could not be struck out", &error);
        }
        let chats: Vec<String> = self
            .tickets
            .iter()
            .filter(|ticket| ticket.state == State::Queued)
            .map(|ticket| ticket.chat.clone())
            .collect();
        for chat in chats {
            self.line(connection, outside, &chat, now);
        }
    }
}

fn made(id: String, new: New, now: Now) -> Ticket {
    let parts = (0..).zip(new.parts).map(|(number, kind)| Part {
        number,
        state: PartState::Waiting,
        kind,
        message: None,
    });
    Ticket {
        id,
        seq: 0,
        chat: new.chat,
        kind: new.kind,
        state: State::Checking,
        holder: None,
        passed: Vec::new(),
        transformed: false,
        text: new.text.clone(),
        typed: new.text,
        mentions: new.mentions.clone(),
        typed_mentions: new.mentions,
        quote: new.quote,
        editing: new.editing,
        reason: None,
        findings: Vec::new(),
        checked_by: Vec::new(),
        checked_at: None,
        created_at: now.at,
        parts: parts.collect(),
    }
}

/// The ticket once a transform is done with it.
fn passed(
    ticket: &Ticket,
    plugin: &str,
    text: Option<String>,
    mentions: Option<Vec<String>>,
) -> Ticket {
    let mut next = ticket.clone();
    next.state = State::Checking;
    next.holder = None;
    next.reason = None;
    next.findings.retain(|finding| !finding.passing());
    next.passed.push(plugin.to_owned());
    if let Some(text) = text {
        next.mentions = verdict::named(&text, &mentions.unwrap_or(next.mentions));
        next.text = text;
    }
    next
}

/// What `message.stored` says of a send that was held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    /// What was typed, when a hook changed it.
    pub original: Option<String>,
    /// What the user passed over: the guard, the finding and when.
    pub accepted: Vec<(String, String, i64)>,
}

impl About {
    pub fn of(ticket: &Ticket) -> Self {
        Self {
            original: ticket.original().map(str::to_owned),
            accepted: ticket
                .findings
                .iter()
                .filter(|finding| finding.by != HOST)
                .filter_map(|finding| {
                    let at = finding.accepted_at?;
                    Some((finding.by.clone(), finding.id.clone(), at))
                })
                .collect(),
        }
    }
}

/// Where the numbers of this launch start, so that none repeats one of the last,
/// whatever the clock says.
fn launch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| u64::from(now.subsec_nanos()))
}

fn timeout(hook: &Hook) -> Duration {
    hook.timeout.min(LONGEST_TIMEOUT)
}

fn gone() -> Error {
    Error::new(code::GONE, "it is no longer held for this")
}

fn unavailable() -> Error {
    Error::new(code::UNAVAILABLE, "it could not be written").retryable()
}

fn release(connection: &Connection, ticket: &Ticket) -> rusqlite::Result<Release> {
    let part = |part: &Part| Ok((part.number, released(connection, &ticket.id, part)?));
    Ok(Release {
        ticket: ticket.id.clone(),
        chat: ticket.chat.clone(),
        kind: ticket.kind,
        text: ticket.text.clone(),
        mentions: ticket.mentions.clone(),
        quote: ticket.quote.clone(),
        editing: ticket.editing.clone(),
        parts: ticket
            .parts
            .iter()
            .map(part)
            .collect::<rusqlite::Result<_>>()?,
    })
}

fn released(connection: &Connection, ticket: &str, part: &Part) -> rusqlite::Result<ReleasedPart> {
    Ok(match &part.kind {
        PartKind::Text => ReleasedPart::Text,
        PartKind::File {
            path,
            document,
            view_once,
        } => ReleasedPart::File {
            path: path.clone(),
            document: *document,
            view_once: *view_once,
        },
        PartKind::Picture {
            width,
            height,
            view_once,
            ..
        } => ReleasedPart::Picture {
            width: *width,
            height: *height,
            view_once: *view_once,
            png: store::picture(connection, ticket, part.number)?,
        },
    })
}
