//! What the user sends, between an account's worker and the hooks: the gate's
//! side of the [`Outbox`]. The worker's side is `backend::worker::plugins`.
//!
//! The outbox decides and never waits. What it wants sent is kept here until
//! the worker, back in charge of itself, hands it to upstream's own path.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::authorize::{self, Place, Thing, authorize};
use super::super::super::condition::{self, At, Facts};
use super::super::super::data::lifecycle;
use super::super::super::engine::{Allowed, Reply};
use super::super::super::manifest::{self, HookEntry, MESSAGES_READ};
use super::super::super::outbox::{
    About, GiveBack, Hook, HookCall, Kind, Notice, Now, OnError, Outbox, Outside, Release, Stage,
    State, Ticket,
};
use super::super::super::types::{
    self, Accepted, ChatKind, Error, Keep, Label, SendKind, TicketState, UiKey, code, draft,
};
use super::super::{Away, ChatFacts, Live, News, Shared, shown};
use super::{Gate, On, Op, OutboxCall, Press, Reply as GateReply, SetTree};
use crate::archive::Archive;
use crate::backend::{Command, Event, Refusal, SendTurn};
use crate::model::{ComposedPreview, Message, UploadGate};

/// The checks upstream makes before a send. The refusal is for the user.
pub type MaySend<'a> = &'a dyn Fn(&Ticket) -> Result<(), Label>;

/// Accepted findings remembered for messages that wait to be delivered.
const MAX_ABOUT: usize = 64;

#[derive(Default)]
pub(super) struct Sends {
    outbox: Option<Outbox>,
    /// Who hears of the tickets, also once every plugin is off.
    window: Option<Window>,
    /// The window was told of these.
    told: Vec<Ticket>,
    /// What it hears after the tickets, which say what a notice is about.
    notices: Vec<Notice>,
    /// Hooks whose plugin's code is not ready yet.
    early: Vec<HookCall>,
    /// The plugins asked, by call.
    asked: HashMap<u64, String>,
    releases: VecDeque<Release>,
    /// Kept in memory only: a text released after a restart goes without.
    previews: HashMap<String, ComposedPreview>,
    /// The part in upstream's hands right now, on this very stack.
    sending: RefCell<Option<Sending>>,
    /// Edits on their way, by their number.
    edits: HashMap<u64, String>,
    /// The newest edit of a ticket was refused, and why.
    edit_refused: RefCell<Option<Label>>,
    /// What upstream last said went wrong. It says so before it refuses.
    trouble: RefCell<Option<String>>,
    /// What the user passed over, by message, for the plugins that hear of it.
    accepted: RefCell<VecDeque<(String, PassedOver)>>,
    /// Plugins that wait to hear whether the message box took a text.
    restoring: HashMap<u64, GateReply<Value>>,
    last_restore: u64,
    /// The worker is handing over what was released, one after the other.
    releasing: bool,
    /// When the next [`Op::Tick`] comes.
    armed: Option<Duration>,
    /// One is on its way because of what happened to a chat.
    looking: Cell<bool>,
}

/// Who wrote a finding, its id, and when it was accepted.
type PassedOver = Vec<(String, String, i64)>;

struct Window {
    shared: Arc<Shared>,
    account: String,
    commands: UnboundedSender<Command>,
}

struct Sending {
    ticket: String,
    part: u32,
    about: Option<About>,
    refused: Option<Label>,
    stored: bool,
}

/// What came of handing a part to upstream.
pub struct Handed {
    /// Why upstream did not take it.
    pub refused: Option<Label>,
    /// Its message is in the archive.
    pub stored: bool,
}

/// Goes with a file's turn through upstream's upload. Dropped on the way, it
/// says that the part did not leave.
#[derive(Debug)]
pub struct PartOut {
    ticket: String,
    part: u32,
    gate: UploadGate,
    commands: Option<UnboundedSender<Command>>,
}

impl PartOut {
    /// It arrived: whoever took it says how it ends.
    pub fn arrived(mut self) -> (String, u32) {
        self.commands = None;
        (std::mem::take(&mut self.ticket), self.part)
    }
}

impl Drop for PartOut {
    fn drop(&mut self) {
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(Command::Plugin(Box::new(Op::PartLost {
                ticket: std::mem::take(&mut self.ticket),
                part: self.part,
                cancelled: self.gate.is_cancelled(),
            })));
        }
    }
}

pub fn now() -> Now {
    static START: OnceLock<Instant> = OnceLock::new();
    Now {
        at: jiff::Timestamp::now().as_millisecond(),
        clock: START.get_or_init(Instant::now).elapsed(),
    }
}

/// Upstream's sentences a card can hold, as source strings of its catalogs.
pub const UPSTREAM: [&str; 5] = [
    "Unblock this contact to send messages.",
    "Not sent: ZapFast is not connected to WhatsApp.",
    "Not sent: the message you’re replying to isn’t available on this computer. Cancel the reply to send without a quote.",
    "Not sent: view-once mode is available for one photo or video at a time.",
    READ_ONLY,
];

pub const READ_ONLY: &str = "This conversation is read-only in ZapFast";

/// Upstream's sentence for a refusal.
pub fn refusal(reason: Refusal) -> Label {
    UPSTREAM[match reason {
        Refusal::Blocked => 0,
        Refusal::Offline => 1,
        Refusal::QuoteUnavailable => 2,
        Refusal::UnsupportedViewOnce => 3,
    }]
    .into()
}

impl Gate {
    pub(super) fn meet_window(
        &mut self,
        archive: &Archive,
        shared: &Arc<Shared>,
        account: &str,
        commands: &UnboundedSender<Command>,
    ) {
        self.sends.window = Some(Window {
            shared: Arc::clone(shared),
            account: account.to_owned(),
            commands: commands.clone(),
        });
        self.sends.told.clear();
        self.sends
            .outbox
            .get_or_insert_with(|| Outbox::open(archive.plugin_data()));
        self.sends.show();
    }

    /// Whether plugins may be on without it being known yet: a send waits for
    /// that, or a guard would be passed over.
    pub fn is_unsure(&self) -> bool {
        self.expecting
    }

    /// Whether anything may have to be held: with no hook on, and nothing held
    /// that a later text would have to wait for, a send is upstream's alone.
    pub fn may_hold(&self) -> bool {
        let hooked = self.on.as_ref().is_some_and(|on| {
            let hooking = on.shared.hooking();
            hooking
                .iter()
                .any(|(live, _)| !live.manifest.hooks.is_empty())
        });
        hooked || self.sends.holds_a_line()
    }

    /// Has the outbox do something. What it wants sent waits in
    /// [`Self::next_release`].
    pub fn with_outbox<R>(
        &mut self,
        archive: &Archive,
        commands: &UnboundedSender<Command>,
        may_send: MaySend<'_>,
        act: impl FnOnce(&mut Outbox, &Connection, &mut dyn Outside, Now) -> R,
    ) -> R {
        let connection = archive.plugin_data();
        let mut outbox = self
            .sends
            .outbox
            .take()
            .unwrap_or_else(|| Outbox::open(connection));
        let mut glue = Glue {
            on: self.on.as_ref(),
            sends: &mut self.sends,
            archive,
            commands,
            may_send,
        };
        // A worker that is behind hears of it with whatever it does first.
        let is_closing = |on: &On| on.shared.closing.load(Ordering::Relaxed);
        if self.on.as_ref().is_some_and(is_closing) {
            outbox.close(connection, &mut glue, now());
        }
        let result = act(&mut outbox, connection, &mut glue, now());
        self.sends.outbox = Some(outbox);
        self.sends.show();
        result
    }

    /// What to send next. While `true` was passed and `None` not answered
    /// yet, whoever else asks gets nothing: one part ending releases others,
    /// which come after.
    pub fn next_release(&mut self, first: bool) -> Option<Release> {
        if first && self.sends.releasing {
            return None;
        }
        let next = self.sends.releases.pop_front();
        self.sends.releasing = next.is_some();
        next
    }

    /// Asks again the hooks whose code was not ready.
    pub(super) fn ask_early(&mut self, archive: &Archive, commands: &UnboundedSender<Command>) {
        let Some(on) = &self.on else { return };
        for call in std::mem::take(&mut self.sends.early) {
            self.sends.ask(on, archive, commands, call);
        }
    }

    pub fn keep_preview(&mut self, ticket: &str, preview: Option<ComposedPreview>) {
        if let Some(preview) = preview {
            self.sends.previews.insert(ticket.to_owned(), preview);
        }
    }

    pub fn take_preview(&mut self, ticket: &str) -> Option<ComposedPreview> {
        self.sends.previews.remove(ticket)
    }

    /// From here to [`Self::handed`], what upstream does is for this part.
    pub fn hand(&mut self, ticket: &str, part: u32) {
        let held = self.sends.outbox.as_ref().and_then(|outbox| {
            let mut tickets = outbox.tickets().iter();
            tickets.find(|held| held.id == ticket)
        });
        *self.sends.sending.get_mut() = Some(Sending {
            ticket: ticket.to_owned(),
            part,
            about: held.filter(|_| part == 0).map(About::of),
            refused: None,
            stored: false,
        });
        *self.sends.trouble.get_mut() = None;
    }

    pub fn handed(&mut self) -> Handed {
        let sending = self.sends.sending.get_mut().take();
        sending.map_or(
            Handed {
                refused: None,
                stored: false,
            },
            |sending| Handed {
                refused: sending.refused,
                stored: sending.stored,
            },
        )
    }

    /// Marks a file's turn as a ticket's, when it is one.
    pub fn with_part(&self, mut turn: SendTurn) -> SendTurn {
        if let (Some(sending), Some(window)) =
            (self.sends.sending.borrow().as_ref(), &self.sends.window)
        {
            turn.part = Some(PartOut {
                ticket: sending.ticket.clone(),
                part: sending.part,
                gate: turn.gate.clone(),
                commands: Some(window.commands.clone()),
            });
        }
        turn
    }

    /// A message is about to be stored. False when what a later start needs to
    /// know of it could not be written: then it must not be.
    pub fn row_due(&mut self, archive: &Archive, message: &Message) -> bool {
        let sending = self.sends.sending.get_mut();
        match (sending, &mut self.sends.outbox) {
            (Some(sending), Some(outbox)) => outbox.row_due(
                archive.plugin_data(),
                &sending.ticket,
                sending.part,
                &message.id,
            ),
            _ => true,
        }
    }

    /// Whether what was just handed to upstream may leave: a held text without
    /// its message in the archive may not, or it would be sent and not shown.
    pub fn row_kept(&self) -> bool {
        let sending = self.sends.sending.borrow();
        sending.as_ref().is_none_or(|sending| sending.stored)
    }

    pub(super) fn part_stored(&self, message: &Message) -> Option<String> {
        let mut sending = self.sends.sending.borrow_mut();
        let sending = sending.as_mut()?;
        sending.stored = true;
        let about = sending.about.take()?;
        self.sends.remember(&message.id, about.accepted);
        about.original
    }

    /// An edit of a ticket left as number `edit`.
    pub fn edit_left(&mut self, edit: u64, ticket: &str) {
        self.sends.edits.insert(edit, ticket.to_owned());
    }

    /// The edit with this number was settled: whose it was, and why it was
    /// refused if it was.
    pub fn edit_settled(&mut self, edit: u64) -> Option<(String, Option<Label>)> {
        let refused = self.sends.edit_refused.get_mut().take();
        let ticket = self.sends.edits.remove(&edit)?;
        Some((ticket, refused))
    }

    /// What the message of an accepted edit was before a hook changed it, for
    /// the plugins to hear of.
    pub fn edit_stored(&self, archive: &Archive, message: &Message, about: About) {
        self.sends.remember(&message.id, about.accepted);
        self.stored_with(archive, message, false, about.original);
    }

    /// Whether an event stays between upstream and the outbox: the refusal of
    /// a ticket is on its card, not in the message box. `newest` is the number
    /// of the last edit of the message an edit's refusal is about.
    pub fn swallows(&self, event: &Event, newest: Option<u64>) -> bool {
        let sends = &self.sends;
        let mut sending = sends.sending.borrow_mut();
        if sending.is_none() && sends.edits.is_empty() {
            return false;
        }
        let trouble = |otherwise: &str| {
            let said = sends.trouble.borrow_mut().take();
            said.map_or_else(|| Label::from(otherwise), Label::verbatim)
        };
        match (event, sending.as_mut()) {
            (Event::Error(text), _) => {
                *sends.trouble.borrow_mut() = Some(text.clone());
                false
            }
            (Event::SendRefused { reason, .. }, Some(sending)) => {
                sending.refused = Some(refusal(*reason));
                true
            }
            (Event::EditRefused { .. }, Some(sending)) => {
                sending.refused = Some(trouble("The edit was not sent."));
                true
            }
            // Upstream refuses only the newest one of a message.
            (Event::EditRefused { .. }, None)
                if newest.is_some_and(|edit| sends.edits.contains_key(&edit)) =>
            {
                *sends.edit_refused.borrow_mut() = Some(trouble("The edit was not sent."));
                true
            }
            _ => false,
        }
    }

    /// What upstream said went wrong with the part just handed to it.
    pub fn take_trouble(&mut self) -> Option<Label> {
        self.sends.trouble.get_mut().take().map(Label::verbatim)
    }

    /// Has the outbox follow what happened to a chat, once the worker is done
    /// with it.
    pub(super) fn follow_chats(&self) {
        let sends = &self.sends;
        let holds = sends
            .outbox
            .as_ref()
            .is_some_and(|outbox| !outbox.tickets().is_empty());
        if holds
            && !sends.looking.replace(true)
            && let Some(window) = &sends.window
        {
            let tick = Command::Plugin(Box::new(Op::Tick));
            let _ = window.commands.send(tick);
        }
    }

    /// How long until the outbox has something to do, unless somebody waits
    /// for that already.
    pub fn arm(&mut self) -> Option<Duration> {
        let next = self.sends.outbox.as_ref()?.next_deadline()?;
        if self.sends.armed.is_some_and(|armed| armed <= next) {
            return None;
        }
        self.sends.armed = Some(next);
        Some(next.saturating_sub(now().clock))
    }

    pub fn ticked(&mut self) {
        self.sends.armed = None;
        self.sends.looking.set(false);
    }

    pub(super) fn accepted_of(&self, message: &str, plugin: &str) -> Vec<Accepted> {
        let accepted = self.sends.accepted.borrow();
        accepted
            .iter()
            .filter(|(id, _)| id == message)
            .flat_map(|(_, accepted)| accepted)
            .filter(|(by, ..)| by == plugin)
            .map(|(_, id, at)| Accepted {
                id: id.clone(),
                at: *at,
            })
            .collect()
    }

    /// Does what was asked of the outbox, and gives anything else back.
    pub fn outbox_op(
        &mut self,
        archive: &Archive,
        commands: &UnboundedSender<Command>,
        may_send: MaySend<'_>,
        op: Op,
    ) -> Option<Op> {
        match op {
            Op::Hooked { call, answer } => {
                let answer = answer.and_then(|text| {
                    serde_json::from_str(&text)
                        .map_err(|_| Error::new(code::FAILED, "the hook's answer is not JSON"))
                });
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.answered(db, out, call, answer, now);
                });
            }
            Op::Gone { plugin } => {
                self.lose_early(&plugin);
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.plugin_gone(db, out, &plugin, now);
                });
            }
            Op::Closing => self.with_outbox(archive, commands, may_send, |_, _, _, _| {}),
            Op::Outbox {
                live,
                ticket,
                call,
                reply,
            } => self.outbox_call(archive, commands, may_send, &live, &ticket, call, reply),
            Op::Picture { ticket, part, png } => {
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.picture(db, out, &ticket, part, png.as_deref(), now);
                });
            }
            Op::Returned { ticket, result } => {
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.returned(db, out, &ticket, result, now);
                });
            }
            Op::Card { ticket, press } => {
                let done =
                    self.with_outbox(
                        archive,
                        commands,
                        may_send,
                        |outbox, db, out, now| match press {
                            Press::Send(accepted) => outbox.send(db, out, &ticket, &accepted, now),
                            Press::Edit => outbox.edit(db, out, &ticket, now),
                            Press::Delete => outbox.delete(db, out, &ticket, now),
                        },
                    );
                // A click on a card that has changed since: it shows what is.
                if let Err(error) = done {
                    log::debug!("a held send did not take a click: {}", error.code);
                }
            }
            Op::Tick => {
                self.ticked();
                self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.tick(db, out, now);
                });
            }
            op => return Some(op),
        }
        None
    }

    /// Takes what a plugin drew on a card, while the ticket is its business.
    pub(super) fn set_ticket_tree(
        &self,
        archive: &Archive,
        on: &On,
        ticket: &str,
        set: SetTree,
    ) -> Result<(), Error> {
        let outbox = self.sends.outbox.as_ref().ok_or_else(gone)?;
        let chat = outbox.status(&set.live.id, ticket)?.ticket.chat.clone();
        let thing = Thing::Tree(set.anchor.literal());
        on.allow(archive, &set.live, thing, &chat)?;
        on.shared.tell(News::Set {
            plugin: set.live.id.clone(),
            anchor: set.anchor,
            key: UiKey::Ticket(on.ticket(&chat, ticket)),
            drawing: set.tree.map(|(_, drawing)| drawing),
            // It goes with the ticket, and the plugin is asked again.
            keep: Keep::Session,
            content: None,
        });
        Ok(())
    }

    /// A plugin's call about a held send, once it may see its chat. Answers
    /// what `outbox.status` does; for the other calls, nothing yet.
    #[expect(
        clippy::too_many_arguments,
        reason = "the three first are the worker's"
    )]
    fn outbox_call(
        &mut self,
        archive: &Archive,
        commands: &UnboundedSender<Command>,
        may_send: MaySend<'_>,
        live: &Live,
        ticket: &str,
        call: OutboxCall,
        reply: GateReply<Value>,
    ) {
        let held = |gate: &Self| {
            let outbox = gate.sends.outbox.as_ref().ok_or_else(gone)?;
            let on = gate.on.as_ref().ok_or_else(gone)?;
            let status = outbox.status(&live.id, ticket)?;
            let thing = Thing::Call(MESSAGES_READ);
            on.allow(archive, live, thing, &status.ticket.chat)?;
            serde_json::to_value(types::Ticket {
                ticket: ticket.to_owned(),
                chat: on.chat(&status.ticket.chat),
                state: match status.ticket.state {
                    State::Checking => TicketState::Checking,
                    State::Queued => TicketState::Queued,
                    State::Sending => TicketState::Sending,
                    State::Parked => TicketState::Parked,
                },
                holder: status.yours.then(|| live.id.clone()),
                text: status.ticket.text.clone(),
                mentions: status.ticket.mentions.clone(),
            })
            .map_err(|_| gone())
        };
        let status = match held(self) {
            Ok(status) => status,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        match call {
            OutboxCall::Status => {
                let _ = reply.send(Ok(status));
            }
            OutboxCall::Resolve {
                text,
                mentions,
                cause,
            } => {
                let done = self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                    outbox.resolve(db, out, &live.id, ticket, text, mentions, &cause, now)
                });
                let _ = reply.send(done.map(|()| Value::Object(Default::default())));
            }
            OutboxCall::Restore { text, cause } => {
                self.sends.last_restore += 1;
                let number = self.sends.last_restore;
                self.sends.restoring.insert(number, reply);
                let asked =
                    self.with_outbox(archive, commands, may_send, |outbox, db, out, now| {
                        outbox.restore(db, out, &live.id, ticket, text, &cause, number, now)
                    });
                if let Err(error) = asked
                    && let Some(reply) = self.sends.restoring.remove(&number)
                {
                    let _ = reply.send(Err(error));
                }
            }
        }
    }

    pub(crate) fn tickets(&self) -> &[Ticket] {
        self.sends.outbox.as_ref().map_or(&[], Outbox::tickets)
    }
}

impl Sends {
    pub(super) fn acted(&mut self, plugin: &str, ticket: &str, delivery: &str, shown: Vec<String>) {
        if let Some(outbox) = &mut self.outbox {
            outbox.acted(plugin, ticket, delivery, shown, now());
        }
    }

    fn holds_a_line(&self) -> bool {
        self.outbox.as_ref().is_some_and(|outbox| {
            let waits = |ticket: &Ticket| matches!(ticket.state, State::Checking | State::Queued);
            outbox.tickets().iter().any(waits)
        })
    }

    fn remember(&self, message: &str, accepted: Vec<(String, String, i64)>) {
        if accepted.is_empty() {
            return;
        }
        let mut known = self.accepted.borrow_mut();
        if known.len() == MAX_ABOUT {
            known.pop_front();
        }
        known.push_back((message.to_owned(), accepted));
    }

    /// Hands the window the tickets, when they changed.
    fn show(&mut self) {
        let (Some(window), Some(outbox)) = (&self.window, &self.outbox) else {
            return;
        };
        if self.told != outbox.tickets() {
            self.told = outbox.tickets().to_vec();
            let left: HashSet<&str> = self.told.iter().map(|ticket| ticket.id.as_str()).collect();
            self.previews
                .retain(|ticket, _| left.contains(ticket.as_str()));
            window.shared.held_are(&window.account, &self.told);
            window.shared.tell(News::Held {
                account: window.account.clone(),
                tickets: self.told.clone(),
            });
        }
        for notice in self.notices.drain(..) {
            window.shared.tell(News::Outbox {
                account: window.account.clone(),
                notice,
            });
        }
    }

    fn ask(
        &mut self,
        on: &On,
        archive: &Archive,
        commands: &UnboundedSender<Command>,
        call: HookCall,
    ) {
        if on.shared.engine.status(&call.hook.plugin).is_none() {
            self.early.push(call);
            return;
        }
        self.asked.insert(call.call, call.hook.plugin.clone());
        let chat = on.chat(&call.chat);
        let shared = Arc::downgrade(&on.shared);
        let (plugin, stage, of) = (call.hook.plugin.clone(), stage(&call.hook), chat.clone());
        let allowed: Allowed = Arc::new(move || {
            shared.upgrade().is_some_and(|shared| {
                shared.live(&plugin).is_some_and(|live| {
                    let known = shared
                        .link(&of.account)
                        .and_then(|link| link.chat(&of.chat));
                    let place = Place::Chat {
                        account: &of.account,
                        chat: &of.chat,
                        locked: known.is_some_and(|facts| facts.locked),
                    };
                    shared.allow(&live, Thing::Hook(stage), place).is_ok()
                })
            })
        });
        let (number, commands) = (call.call, commands.clone());
        let reply = Reply::new(move |answer| {
            let _ = commands.send(Command::Plugin(Box::new(Op::Hooked {
                call: number,
                answer,
            })));
        });
        on.shared.engine.hook(
            &call.hook.plugin,
            number,
            chat,
            call.payload(&on.account),
            lifecycle::began(archive.plugin_data()).ok(),
            allowed,
            reply,
        );
    }
}

fn gone() -> Error {
    Error::new(code::GONE, "it is no longer held for this")
}

fn stage(hook: &Hook) -> &'static str {
    match hook.stage {
        Stage::Transform => draft::TRANSFORM,
        Stage::Guard => draft::GUARD,
    }
}

/// What an [`Outbox`] reaches of the world, for one call of it.
struct Glue<'a> {
    on: Option<&'a On>,
    sends: &'a mut Sends,
    archive: &'a Archive,
    commands: &'a UnboundedSender<Command>,
    may_send: MaySend<'a>,
}

impl Glue<'_> {
    /// The hook as it stands for this ticket; none when it does not cover it.
    fn hook(
        &self,
        on: &On,
        (live, away): (&Live, Option<Away>),
        entry: &HookEntry,
        ticket: &Ticket,
        facts: ChatFacts,
    ) -> Option<Hook> {
        let kind = match ticket.kind {
            Kind::Text => SendKind::Text,
            Kind::Edit => SendKind::Edit,
            Kind::Media => SendKind::Media,
        };
        let place = |locked| Place::Chat {
            account: &on.account,
            chat: &ticket.chat,
            locked,
        };
        let thing = Thing::Hook(entry.stage);
        let chat = on.chat(&ticket.chat);
        let about = Facts {
            kind: (ticket.kind != Kind::Media).then_some("text"),
            from_me: Some(true),
            chat_kind: Some(facts.kind),
            has_text: Some(!ticket.text.trim().is_empty()),
        };
        // A chat the user left out is not covered. A locked one is: its guard
        // cannot look, and what happens then is the hook's `on-error`.
        // Asked of what the user agreed to: one that does not run counts too.
        let agreed = authorize(
            &live.grant(),
            thing,
            place(false),
            authorize::Now::default(),
        );
        if !entry.kinds.contains(&kind) || agreed.is_err() {
            return None;
        }
        let covers = on.shared.covers(live, &entry.when, &about, Some(&chat));
        let away = match covers {
            Some(false) => return None,
            Some(true) => away,
            None => away.or(Some(Away::Unreadable)),
        };
        // The user asked for a run without plugins, and answers for each text.
        let safe_mode = away == Some(Away::SafeMode);
        let is_on = |key: &str| {
            on.shared.with_saved(live, Some(&chat), |stored| {
                let at = At::Chat(Some(facts.kind));
                condition::is_on(&live.manifest.settings, key, at, stored)
            })
        };
        let status = on.shared.engine.status(&live.id).unwrap_or_default();
        Some(Hook {
            plugin: live.id.clone(),
            name: live.name.clone(),
            stage: if entry.stage == draft::TRANSFORM {
                Stage::Transform
            } else {
                Stage::Guard
            },
            on_error: match &entry.on_error {
                _ if safe_mode => OnError::Park,
                manifest::OnError::Pass => OnError::Pass,
                manifest::OnError::Setting(key) if is_on(key) => OnError::Pass,
                _ => OnError::Park,
            },
            answerable: safe_mode || entry.answer.as_deref().is_none_or(is_on),
            timeout: entry.timeout,
            reachable: away.is_none()
                && !status.hooks_suspended
                && on.shared.allow(live, thing, place(facts.locked)).is_ok(),
            away: away.map(|away| away.words(&live.name)),
        })
    }
}

impl Outside for Glue<'_> {
    fn hooks(&mut self, ticket: &Ticket) -> Vec<Hook> {
        let Some(on) = self.on else {
            return Vec::new();
        };
        let known = self.archive.chat(&ticket.chat).ok().flatten();
        let facts = known.as_ref().map_or_else(
            // The first message to somebody.
            || ChatFacts {
                locked: false,
                kind: kind_of(&ticket.chat),
            },
            shown::chat,
        );
        let hooking = on.shared.hooking();
        let mut hooks: Vec<Hook> = hooking
            .iter()
            .flat_map(|(live, away)| {
                let entries = live.manifest.hooks.iter();
                entries.filter_map(|entry| self.hook(on, (live, *away), entry, ticket, facts))
            })
            .collect();
        // Every transform, then every guard; the user's order among each.
        hooks.sort_by_key(|hook| hook.stage == Stage::Guard);
        hooks
    }

    fn call(&mut self, call: HookCall) {
        if let Some(on) = self.on {
            self.sends.ask(on, self.archive, self.commands, call);
        }
    }

    fn cancel(&mut self, call: u64) {
        self.sends.early.retain(|early| early.call != call);
        if let (Some(plugin), Some(on)) = (self.sends.asked.remove(&call), self.on) {
            on.shared.engine.cancel_hook(&plugin, call);
        }
    }

    fn may_send(&mut self, ticket: &Ticket) -> Result<(), Label> {
        (self.may_send)(ticket)
    }

    fn send(&mut self, release: Release) {
        self.sends.releases.push_back(release);
    }

    fn give_back(&mut self, text: GiveBack) {
        if let Some(window) = &self.sends.window {
            window.shared.tell(News::GiveBack {
                account: window.account.clone(),
                text: Box::new(text),
            });
        }
    }

    fn tell(&mut self, notice: Notice) {
        if let Notice::Restored { reply, result } = notice {
            if let Some(reply) = self.sends.restoring.remove(&reply) {
                let _ = reply.send(result.map(|()| Value::Object(Default::default())));
            }
            return;
        }
        self.sends.notices.push(notice);
    }
}

fn kind_of(chat: &str) -> ChatKind {
    use crate::model::ChatKind as Here;
    match Here::from_id(chat) {
        _ if chat.ends_with("@newsletter") => ChatKind::Channel,
        Here::Direct => ChatKind::Direct,
        Here::Group => ChatKind::Group,
        Here::Broadcast => ChatKind::Broadcast,
    }
}
