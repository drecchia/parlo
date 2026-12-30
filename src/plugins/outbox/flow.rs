//! Every way a ticket moves.
//!
//! Each step is worked out on a copy, written, and only then taken and told.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::Value;

use super::ports::{End, GiveBack, HookCall, NoBox, Notice, Now, Outside, Release, ReleasedPart};
use super::sends::{Rest, Waiter};
use super::ticket::{
    Finding, HOST, Hook, Kind, OnError, Part, PartKind, PartState, Quote, Sender, Stage, State,
    Ticket,
};
use super::verdict::{self, Verdict};
use super::{GESTURE, GIVE_BACK, LONGEST_TIMEOUT, store};
use crate::plugins::install::registry::Ended;
use crate::plugins::types::{Error, Interception, Label, PartContent, RestoreText, code};

/// The held sends of one account.
pub struct Outbox {
    /// In the order they were made.
    pub(super) tickets: Vec<Ticket>,
    calls: BTreeMap<u64, Call>,
    /// Texts the window was asked to take.
    pub(super) returning: BTreeMap<String, Returning>,
    /// What the user did on a plugin's part of a card.
    gestures: Vec<Gesture>,
    /// Pasted pictures still being encoded, by ticket and part.
    encoding: BTreeSet<(String, u32)>,
    /// Parlo is ending: nothing is let through any more.
    pub(super) closing: bool,
    last_call: u64,
    last_ticket: u64,
    /// The archive could not be read: nothing is held, and what a hook covers
    /// is refused.
    pub(super) off: bool,
    /// Chats whose line may move, while one is being gone through.
    lines: Vec<String>,
    moving: bool,
    /// Sends of plugins that wait since before this start may go on.
    pub(super) resumed: bool,
    /// Those of them that stay as they are in this run, see [`Self::only`].
    pub(super) still: BTreeSet<String>,
    /// The plugins whose sends wait for them, see [`Self::set_away`].
    pub(super) away: Option<BTreeSet<String>>,
    /// Up to where the user ended the sends of plugins, see
    /// [`Self::end_up_to`].
    pub(super) ended: Arc<Ended>,
    /// Tickets of plugins that changed, with their plugin.
    pub(super) changed: BTreeMap<String, String>,
    /// Numbers WhatsApp was asked about.
    pub(super) asking: BTreeSet<String>,
    /// Those it could not tell of, and when it is asked for any again.
    pub(super) rests: BTreeMap<String, Rest>,
    pub(super) no_number_until: i64,
    pub(super) waiters: Vec<Waiter>,
    /// When a plugin's send that waits may go on.
    pub(super) wake: Option<Duration>,
    /// Counts what came of going through the lines.
    pub(super) moves: u64,
}

struct Call {
    ticket: String,
    hook: Hook,
    deadline: Duration,
    /// What a guard said, kept until the others did too.
    said: Option<Result<Vec<Finding>, Option<Label>>>,
}

pub(super) struct Returning {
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
    /// When the user pressed Send, if it waited since.
    pub pressed_at: Option<i64>,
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

impl Default for Outbox {
    fn default() -> Self {
        Self {
            tickets: Vec::new(),
            calls: BTreeMap::new(),
            returning: BTreeMap::new(),
            gestures: Vec::new(),
            encoding: BTreeSet::new(),
            closing: false,
            last_call: 0,
            last_ticket: 0,
            off: false,
            lines: Vec::new(),
            moving: false,
            resumed: false,
            still: BTreeSet::new(),
            away: Some(BTreeSet::new()),
            ended: Arc::default(),
            changed: BTreeMap::new(),
            asking: BTreeSet::new(),
            rests: BTreeMap::new(),
            no_number_until: 0,
            waiters: Vec::new(),
            wake: None,
            moves: 0,
        }
    }
}

impl Outbox {
    /// Reads the tickets when the archive opens. What was under way when Parlo
    /// ended waits for the user, and nothing is sent.
    ///
    /// A plugin's own sends that need no click go on after [`Self::resume`].
    pub fn open(connection: &Connection) -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let at = now.map_or(0, |now| i64::try_from(now.as_millis()).unwrap_or(i64::MAX));
        Self::open_at(connection, at)
    }

    /// The same at another moment, in Unix milliseconds.
    pub fn open_at(connection: &Connection, at: i64) -> Self {
        match store::open(connection, at) {
            Ok(tickets) => Self {
                resumed: tickets.iter().all(|ticket| ticket.sender.is_none()),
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
        let mut ticket = made(self.new_id(now), new, now);
        let hooks = outside.hooks(&ticket);
        if hooks.is_empty() && !self.has_a_line(&ticket.chat, now) {
            return Ok(Accepted::Pass);
        }
        if self.off {
            return Err(Error::new(code::UNAVAILABLE, "held sends are off"));
        }
        ticket.holder = hooks
            .iter()
            .find(|hook| hook.stage != Stage::Guard)
            .map(|hook| hook.plugin.clone());
        ticket.seq = store::insert(connection, &ticket, || Ok(())).map_err(|error| {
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

    pub(super) fn new_id(&mut self, now: Now) -> String {
        self.last_ticket += 1;
        format!("{:011x}-{:x}", now.at, self.last_ticket)
    }

    /// Whether [`Self::accept`] would hold a send, to refuse one it cannot take
    /// now.
    pub fn covers(&self, outside: &mut dyn Outside, new: New, now: Now) -> bool {
        let ticket = made(String::new(), new, now);
        self.has_a_line(&ticket.chat, now) || !outside.hooks(&ticket).is_empty()
    }

    fn has_a_line(&self, chat: &str, now: Now) -> bool {
        self.tickets
            .iter()
            .any(|held| held.chat == chat && self.is_ahead(held, now))
    }

    /// Whether what the user sends to its chat next waits for it. Not for one
    /// whose plugin cannot run: nobody knows when that ends.
    fn is_ahead(&self, held: &Ticket, now: Now) -> bool {
        held.holds_line(now.at) && !self.holds_still(held)
    }

    /// Parlo is ending, and with it the plugins: what they were not done with
    /// waits for the user, whatever their hooks say of failing. A plugin's own
    /// send stays as it is on the disk, for the next start.
    pub fn close(&mut self, connection: &Connection, outside: &mut dyn Outside, now: Now) {
        self.closing = true;
        for at in 0..self.tickets.len() {
            if goes_on(&self.tickets[at]) {
                let ticket = self.tickets[at].id.clone();
                self.stop_calls(outside, &ticket);
            } else if matches!(self.tickets[at].state, State::Checking | State::Queued) {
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
        if waiting.hook.stage == Stage::Intercept {
            self.intercepted(connection, outside, at, &waiting.hook, answer, now);
            return;
        }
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

    /// An intercept took a text, or left it to go on.
    fn intercepted(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        hook: &Hook,
        answer: Result<Value, Error>,
        now: Now,
    ) {
        match answer.and_then(verdict::interception) {
            Ok(Interception::Continue) => {
                let passed = hook.passes_as();
                self.pass(connection, outside, at, &passed, None, None, now);
            }
            Ok(Interception::Stop {
                restore: RestoreText::None,
                ..
            }) => {
                self.remove(connection, outside, at, now);
            }
            Ok(Interception::Stop {
                restore: RestoreText::Original,
                reason,
            }) => {
                self.give_back(connection, outside, at, None, Why::Stop(reason), now);
            }
            Err(error) => {
                let why = verdict::reason(&error);
                self.no_answer(connection, outside, at, hook, why, now);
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
        if let Some(sender) = &mut next.sender {
            sender.clicked = true;
            sender.retry_at = None;
        }
        let guards: Vec<Hook> = hooks(outside, &next)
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
        self.stays(connection, outside, at, now)?;
        self.give_back(connection, outside, at, None, Why::Edit, now);
        Ok(())
    }

    /// A plugin's send may go on by itself at the next start. So before its
    /// text goes anywhere else, the disk has to say that it waits here.
    fn stays(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        now: Now,
    ) -> Result<(), Error> {
        if self.tickets[at].sender.is_none() {
            return Ok(());
        }
        let mut next = self.tickets[at].clone();
        if next.state != State::Parked {
            self.stop_calls(outside, &next.id);
            next.state = State::Parked;
            next.holder = None;
        }
        self.stamp(at, &mut next, now);
        store::save(connection, &next).map_err(|error| {
            store::warn("a held send could not be written", &error);
            unavailable()
        })?;
        self.tickets[at] = next;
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
        if self.remove(connection, outside, at, now) {
            Ok(())
        } else {
            Err(unavailable())
        }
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
        self.stays(connection, outside, at, now)?;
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
        if self.tickets[at].sender.is_some() {
            self.made_ended(connection, outside, ticket, part, end, now);
            return None;
        }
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

    /// A plugin stopped. What it was checking waits for the user. What it was
    /// sending without one ends when `ends`, as the user turned it off or
    /// removed it, and else waits until it runs again.
    pub fn plugin_gone(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        plugin: &str,
        ends: bool,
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
        // First, so that the end of a check lets none of these go.
        self.end_those(connection, outside, now, |ticket| {
            ends && ticket.is_of(plugin) && goes_on(ticket) && ticket.state != State::Parked
        });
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
        self.asking.clear();
        self.rests.clear();
        self.changed.clear();
        for waiter in std::mem::take(&mut self.waiters) {
            let result = Err(gone());
            let reply = waiter.reply;
            outside.tell(Notice::Status { reply, result });
        }
        self.wake = None;
        self.resumed = true;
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
            .chain(self.waiters.iter().map(|waiter| waiter.until))
            .chain(self.wake)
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
        self.go_through(connection, outside, now);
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
    pub(super) fn advance(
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
        if goes_on(held) && (self.closing || !self.may_go_on(held)) {
            return;
        }
        if self.closing {
            let finding = verdict::interrupted();
            self.park(connection, outside, at, None, Some(finding), now);
            return;
        }
        // Of a number nobody knows yet, `Self::go_through` asks in its turn.
        let asks = held
            .sender
            .as_ref()
            .is_some_and(|sender| sender.ask.is_some());
        if held.waits_for_a_picture() || asks {
            return;
        }
        let held = &self.tickets[at];
        let hooks = hooks(outside, held);
        // Of several texts a transform could not say which one it answers.
        let one = held.sender.is_none() || held.worded_parts() == 1;
        // A picture without a caption has nothing to transform.
        if !held.transformed && (held.sender.is_none() || held.worded_parts() > 0) {
            let next = hooks.iter().find(|hook| {
                let due = match hook.stage {
                    // Only what the user typed names it.
                    Stage::Intercept => held.sender.is_none() && held.original().is_none(),
                    Stage::Transform => true,
                    Stage::Guard => false,
                };
                due && !held.passed.contains(&hook.passes_as())
            });
            if let Some(hook) = next {
                if held.holder.as_ref() != Some(&hook.plugin) {
                    let mut next = held.clone();
                    next.holder = Some(hook.plugin.clone());
                    if !self.write(connection, outside, at, next, now) {
                        return;
                    }
                }
                if hook.reachable && one {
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
            confirmed: ticket.sender.as_ref().map(|sender| sender.is_users()),
            created_at: ticket.created_at,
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
        if !clean && ends_when_held(&next) {
            self.fail_waiting(connection, outside, at, &verdict::held(), now);
            for notice in notices {
                outside.tell(notice);
            }
            return;
        }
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
        let old = &self.tickets[at];
        let mut next = passed(old, plugin, text, mentions);
        let ticket = next.id.clone();
        // The user confirmed the words they saw, not the ones it says now.
        let of_users = |sender: &Sender| sender.is_users();
        if next.text != old.text && next.sender.as_deref().is_some_and(of_users) {
            if ends_when_held(&next) {
                self.fail_waiting(connection, outside, at, &verdict::held(), now);
                return true;
            }
            next.state = State::Parked;
            next.findings.push(verdict::changed());
        }
        if !self.write(connection, outside, at, next, now) {
            return false;
        }
        if self.tickets[at].state == State::Parked {
            self.tell_parked(outside, at);
            self.line(connection, outside, &self.tickets[at].chat.clone(), now);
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
                if self.pass(connection, outside, at, &hook.passes_as(), None, None, now) {
                    outside.tell(Notice::Skipped {
                        plugin: hook.plugin.clone(),
                        name: hook.name.clone(),
                        reason: why,
                    });
                }
            }
        }
    }

    /// Leaves a ticket to the user, with what is known of why. One nobody can
    /// answer for ends.
    pub(super) fn park(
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
        if ends_when_held(&self.tickets[at]) {
            self.fail_waiting(connection, outside, at, &verdict::held(), now);
            return;
        }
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

    pub(super) fn tell_parked(&self, outside: &mut dyn Outside, at: usize) {
        outside.tell(Notice::Parked {
            ticket: self.tickets[at].id.clone(),
            chat: self.tickets[at].chat.clone(),
        });
    }

    /// Releases what may go now, in this chat and of the plugins' sends. What
    /// that ends or parks moves other lines, which are gone through after it.
    pub(super) fn line(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        chat: &str,
        now: Now,
    ) {
        self.lines.push(chat.to_owned());
        self.go_through(connection, outside, now);
    }

    /// Does several things as one: nothing leaves in between.
    pub(super) fn together(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
        work: impl FnOnce(&mut Self, &mut dyn Outside),
    ) {
        let within = std::mem::replace(&mut self.moving, true);
        work(self, outside);
        self.moving = within;
        self.go_through(connection, outside, now);
    }

    pub(super) fn go_through(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
    ) {
        if std::mem::replace(&mut self.moving, true) {
            return;
        }
        loop {
            // First what is due again, or a later text would pass it now.
            self.times(now);
            while let Some(chat) = self.lines.pop() {
                self.line_of(connection, outside, &chat, now);
            }
            let before = self.moves;
            self.move_made(connection, outside, now);
            if self.moves == before && self.lines.is_empty() {
                break;
            }
        }
        self.moving = false;
        self.answer_waiters(connection, outside, now);
    }

    pub(super) fn line_of(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        chat: &str,
        now: Now,
    ) {
        while !self.closing {
            let is_late = |ticket: &Ticket| {
                ticket.chat == chat
                    && ticket
                        .confirmed_until()
                        .is_some_and(|until| until <= now.at)
                    && ticket.state != State::Parked
                    && ticket.waits()
                    && !ticket.in_hand()
                    && !self.still.contains(&ticket.id)
            };
            if let Some(at) = self.tickets.iter().position(is_late) {
                self.end_waiting(connection, outside, at, now, Part::call_off);
                continue;
            }
            let first = self
                .tickets
                .iter()
                .position(|ticket| ticket.chat == chat && self.is_ahead(ticket, now));
            let Some(at) = first else {
                return;
            };
            if self.tickets[at].sender.is_some() {
                if self.hand(connection, outside, at, None, now) {
                    continue;
                }
                return;
            }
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
    pub(super) fn write(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        mut next: Ticket,
        now: Now,
    ) -> bool {
        self.stamp(at, &mut next, now);
        match store::save(connection, &next) {
            Ok(()) => {
                self.tickets[at] = next;
                true
            }
            Err(error) => {
                store::warn("a held send could not be written", &error);
                self.not_written(connection, outside, at, now);
                false
            }
        }
    }

    /// A step could not be written: the ticket waits for the user here.
    pub(super) fn not_written(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        now: Now,
    ) {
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
    }

    /// Takes a ticket out. If that cannot be written the user's own shows up
    /// again at the next start, unless its messages are there. A plugin's could
    /// leave then, so it stays here too, and the answer is false.
    fn remove(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        at: usize,
        now: Now,
    ) -> bool {
        if self.tickets[at].sender.is_some() {
            return self.remove_made(connection, outside, at, now);
        }
        let ticket = self.tickets.remove(at);
        self.forget(outside, &ticket.id);
        if let Err(error) = store::delete(connection, &ticket.id) {
            store::warn("an ended send could not be deleted", &error);
        }
        self.line(connection, outside, &ticket.chat, now);
        true
    }

    pub(super) fn forget(&mut self, outside: &mut dyn Outside, ticket: &str) {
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
        self.asking.remove(ticket);
        self.rests.remove(ticket);
        outside.tell(Notice::Ended {
            ticket: ticket.to_owned(),
        });
    }

    pub(super) fn is_checked(&self, ticket: &str) -> bool {
        self.calls.values().any(|call| call.ticket == ticket)
    }

    pub(super) fn stop_calls(&mut self, outside: &mut dyn Outside, ticket: &str) {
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
            if ticket.sender.is_some() {
                // What its card shows, and nobody typed.
                (ticket.words_left(), Vec::new())
            } else if ticket.text_left() {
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
                .filter(|part| ticket.sender.is_none() || part.state == PartState::Waiting)
                .filter_map(|part| released(connection, &ticket.id, part).ok())
                .filter(|part| match part {
                    ReleasedPart::Text => false,
                    ReleasedPart::Made(made) => !matches!(made.what, PartContent::Text { .. }),
                    _ => true,
                })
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

    pub(super) fn position(&self, ticket: &str) -> Option<usize> {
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
    pub(super) fn catch_up(
        &mut self,
        connection: &Connection,
        outside: &mut dyn Outside,
        now: Now,
    ) {
        self.end_what_is_over(connection, outside, now);
        // Also with none held: what is owed must not take the next one along.
        match store::settle(connection, now.at) {
            Ok(false) => {}
            Ok(true) => {
                let left = store::ids(connection);
                let mut ended = Vec::new();
                if let Ok(left) = left {
                    self.tickets.retain(|ticket| {
                        let keep = left.contains(&ticket.id);
                        if !keep {
                            ended.push(ticket.id.clone());
                            if let Some(sender) = &ticket.sender {
                                let (id, plugin) = (ticket.id.clone(), sender.plugin.clone());
                                self.changed.insert(id, plugin);
                            }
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
            .filter(|ticket| ticket.state == State::Queued && ticket.sender.is_none())
            .map(|ticket| ticket.chat.clone())
            .collect();
        for chat in chats {
            self.line(connection, outside, &chat, now);
        }
    }
}

/// The hooks that cover a ticket. A plugin's never see its own sends.
fn hooks(outside: &mut dyn Outside, ticket: &Ticket) -> Vec<Hook> {
    let mut hooks = outside.hooks(ticket);
    hooks.retain(|hook| !ticket.is_of(&hook.plugin));
    hooks
}

/// Whether it is a plugin's send that needs no click.
pub(super) fn goes_on(ticket: &Ticket) -> bool {
    ticket
        .sender
        .as_ref()
        .is_some_and(|sender| sender.goes_on())
}

fn ends_when_held(ticket: &Ticket) -> bool {
    ticket
        .sender
        .as_ref()
        .is_some_and(|sender| sender.ends_when_held())
}

pub(super) fn made(id: String, new: New, now: Now) -> Ticket {
    let parts = (0..)
        .zip(new.parts)
        .map(|(number, kind)| Part::new(number, kind));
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
        created_at: new.pressed_at.unwrap_or(now.at),
        parts: parts.collect(),
        sender: None,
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
        if next.sender.is_some() {
            next.say(text);
        } else {
            next.mentions = verdict::named(&text, &mentions.unwrap_or(next.mentions));
            next.text = text;
        }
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

pub(super) fn gone() -> Error {
    Error::new(code::GONE, "it is no longer held for this")
}

pub(super) fn unavailable() -> Error {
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
        made_by: None,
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
        PartKind::Made(made) => ReleasedPart::Made(made.clone()),
    })
}
