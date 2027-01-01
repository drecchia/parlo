//! A worker, a window, a user and two plugins, all made up, around a real
//! [`Outbox`] and a real database. `walk` follows one text and kills Parlo
//! after every step; `storm` does everything in any order. `sends` has the
//! rules of what plugins send, and `forward` one confirmation killed anywhere.

use std::collections::BTreeMap;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::*;
use crate::plugins::types::{
    BlockedBy, ChatRef, Error, IfParked, Label, MessageRef, Pace, PartContent, SendRequest,
    SendStatus, SendTicket, code,
};

mod forward;
pub(crate) mod fuse;
mod rules;
mod sends;
pub(crate) mod storm;
pub(crate) mod walk;

pub(crate) const ANA: &str = "15550000001@s.whatsapp.net";
pub(crate) const TRANSLATION: &str = "parlo.translation";
pub(crate) const GUARD: &str = "parlo.tone-guard";
/// Plugins that send.
pub(crate) const FORWARD: &str = "parlo.cross-account-forward";
pub(crate) const TOOLS: &str = "parlo.external-tools";

/// The tables of upstream's archive that the outbox reads.
const ARCHIVE: &str = "
CREATE TABLE messages (chat TEXT NOT NULL, id TEXT NOT NULL, text TEXT NOT NULL,
    from_me INTEGER NOT NULL DEFAULT 1, timestamp INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 1, PRIMARY KEY (chat, id));
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE chat_removals (chat TEXT PRIMARY KEY, through INTEGER NOT NULL);
CREATE TABLE message_removals (account TEXT NOT NULL DEFAULT '', chat TEXT NOT NULL,
    id TEXT NOT NULL, PRIMARY KEY (chat, id));
CREATE TABLE lids (lid TEXT PRIMARY KEY, pn TEXT NOT NULL);
CREATE TABLE plugin_records (seq INTEGER PRIMARY KEY, ticket TEXT NOT NULL, value TEXT NOT NULL);
CREATE TABLE ledger (at INTEGER NOT NULL, ticket TEXT NOT NULL, part INTEGER NOT NULL);
";

/// What a transform does with a text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Translates {
    /// Shows the translation first.
    Preview,
    /// Lets it go translated.
    Straight,
    /// It is in that language already.
    Same,
    /// The provider failed.
    Fails,
    /// Another text of the chat waits.
    Refuses,
}

/// What a guard makes of a text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Judges {
    Clean,
    Rejects,
    /// It could not judge.
    Fails,
}

/// What the plugins answer, so that the same tests run with the real ones.
pub(crate) trait Plugins {
    fn transform(&mut self, call: &HookCall, how: Translates) -> Result<Value, Error>;

    /// What "Send translation" or "Send original" resolves a ticket with.
    fn press(&mut self, ticket: &Ticket, translated: bool)
    -> (Option<String>, Option<Vec<String>>);

    fn guard(&mut self, call: &HookCall, how: Judges, answerable: bool) -> Result<Value, Error>;
}

/// Answers written out as the document has them.
#[derive(Default)]
pub(crate) struct Written(BTreeMap<String, String>);

pub(crate) fn translated(text: &str) -> String {
    format!("EN {text}")
}

impl Plugins for Written {
    fn transform(&mut self, call: &HookCall, how: Translates) -> Result<Value, Error> {
        let text = translated(&call.text);
        self.0.remove(&call.ticket);
        Ok(match how {
            Translates::Preview => {
                self.0.insert(call.ticket.clone(), text);
                json!({"verdict": "park", "reason": {
                    "key": "Translation to {language}, not sent yet", "args": {"language": "English"}}})
            }
            Translates::Straight => {
                json!({"verdict": "continue", "text": text, "mentions": call.mentions})
            }
            Translates::Same => json!({"verdict": "park", "reason": "Already in English"}),
            Translates::Fails => json!({"verdict": "park", "reason": "Translation failed"}),
            Translates::Refuses => json!({"verdict": "stop", "reason": "One is waiting"}),
        })
    }

    fn press(
        &mut self,
        ticket: &Ticket,
        translated: bool,
    ) -> (Option<String>, Option<Vec<String>>) {
        let text = translated
            .then(|| self.0.get(&ticket.id).cloned())
            .flatten();
        (text, None)
    }

    fn guard(&mut self, call: &HookCall, how: Judges, answerable: bool) -> Result<Value, Error> {
        if !call.accepted.is_empty() {
            return Ok(json!({"findings": []}));
        }
        let mut finding = json!({"id": "rejected", "level": "stop", "text": "Blocked"});
        if answerable {
            finding["answer"] = "Send anyway".into();
        }
        match how {
            Judges::Clean => Ok(json!({"findings": []})),
            Judges::Rejects => Ok(json!({"findings": [finding]})),
            Judges::Fails => {
                let mut error = Error::new(code::FAILED, "HTTP 503");
                error.detail = Some(json!({"reason": "The provider answered HTTP 503"}));
                Err(error)
            }
        }
    }
}

/// Everything outside the outbox. Nothing of it happens once Parlo is killed.
#[derive(Default)]
pub(crate) struct Fakes {
    pub hooks: Vec<Hook>,
    pub calls: Vec<HookCall>,
    pub releases: Vec<Release>,
    /// Texts the window was asked to take.
    pub offered: Vec<GiveBack>,
    pub notices: Vec<Notice>,
    pub blocked: bool,
    pub offline: bool,
    /// Plugins that may not send any more.
    pub revoked: Vec<String>,
    /// Chats that are not simply there.
    pub standing: BTreeMap<String, Standing>,
    /// The account's chat with itself.
    pub own: Option<String>,
    /// Numbers WhatsApp is asked about: ticket and chat.
    pub looking: Vec<(String, String)>,
    pub causes: BTreeMap<String, Cause>,
    /// Each blob's size. What is in it is its name.
    pub blobs: BTreeMap<String, u64>,
    pub caps: Caps,
    /// Milliseconds between two paced sends.
    pub interval: i64,
    /// WhatsApp refused a send for its rate.
    pub stopped: bool,
    /// Milliseconds before each new try.
    pub waits: Vec<i64>,
    /// What the pace named last.
    named: Option<(String, u32, i64)>,
}

/// Longest an answer waits for its pace.
const LATE: i64 = 10 * 60_000;

impl Fakes {
    /// When the interval after the last send is over.
    fn free_at(&self, connection: &Connection) -> i64 {
        let last = "SELECT max(at) FROM ledger";
        let last: Option<i64> = connection.query_row(last, [], |row| row.get(0)).unwrap();
        last.map_or(i64::MIN, |last| last + self.interval)
    }
}

fn way(waiting: &InLine<'_>) -> Way {
    waiting.ticket.sender.as_ref().unwrap().way
}

impl Outside for Fakes {
    fn hooks(&mut self, _: &Ticket) -> Vec<Hook> {
        self.hooks.clone()
    }

    fn call(&mut self, call: HookCall) {
        if fuse::effect() {
            self.calls.push(call);
        }
    }

    fn cancel(&mut self, call: u64) {
        self.calls.retain(|known| known.call != call);
    }

    fn may_send(&mut self, ticket: &Ticket) -> Result<(), Failure> {
        let revoked = |sender: &Sender| !sender.clicked && self.revoked.contains(&sender.plugin);
        if ticket.sender.as_deref().is_some_and(revoked) {
            Err(Failure::new(code::CAPABILITY_DENIED, "It is off"))
        } else if self.blocked {
            let why = "Unblock this contact to send messages.";
            Err(Failure::new(code::BLOCKED, why))
        } else if self.offline {
            Err(Failure::new(code::OFFLINE, "Not connected"))
        } else {
            Ok(())
        }
    }

    fn send(&mut self, release: Release) {
        if fuse::effect() {
            self.releases.push(release);
        }
    }

    fn give_back(&mut self, text: GiveBack) {
        if fuse::effect() {
            self.offered.push(text);
        }
    }

    fn tell(&mut self, notice: Notice) {
        if !fuse::burnt() {
            self.notices.push(notice);
        }
    }

    fn is_connected(&mut self) -> bool {
        !self.offline
    }

    fn standing(&mut self, _: &str, chat: &str) -> Standing {
        self.standing.get(chat).copied().unwrap_or(Standing::Here)
    }

    fn is_own(&mut self, chat: &str) -> bool {
        self.own.as_deref() == Some(chat)
    }

    fn look_up(&mut self, ticket: &str, chat: &str) {
        if fuse::effect() {
            self.looking.push((ticket.to_owned(), chat.to_owned()));
        }
    }

    fn cause(&mut self, _: &str, cause: &str) -> Cause {
        self.causes.get(cause).cloned().unwrap_or(Cause::Over)
    }

    fn blob(&mut self, _: &str, blob: &str) -> Option<Blob> {
        let size = *self.blobs.get(blob)?;
        let hash = blob.as_bytes().to_vec();
        Some(Blob { size, hash })
    }

    fn caps(&mut self, _: &str) -> Caps {
        self.caps
    }

    /// The order of `plugins::pacing`, with nothing but an interval: answers
    /// and awaited ones first, then the first of the others that no limit
    /// holds, which waits for its next try in its place and for the last one.
    fn turn(&mut self, connection: &Connection, line: &Line<'_>, now: Now) -> Turn {
        assert!(connection.is_autocommit());
        let (line, busy) = (&line.waiting, line.busy);
        let answers = || line.iter().filter(|waiting| way(waiting) == Way::Answer);
        let late: Vec<String> = answers()
            .filter(|waiting| waiting.ticket.created_at + LATE <= now.at)
            .map(|waiting| waiting.ticket.id.clone())
            .collect();
        if !late.is_empty() {
            return Turn::Late(late);
        }
        let mut wake = answers()
            .map(|waiting| waiting.ticket.created_at + LATE)
            .min();
        let mut at_least = |at: i64| wake = Some(wake.map_or(at, |known| known.min(at)));
        let free = |waiting: &&InLine<'_>| waiting.held.is_none();
        let retry_at = |waiting: &InLine<'_>| waiting.ticket.sender.as_ref().unwrap().retry_at;
        let first = line
            .iter()
            .filter(|waiting| way(waiting) != Way::Paced)
            .filter(free)
            .find(|waiting| retry_at(waiting).is_none_or(|at| at <= now.at));
        let mut others = line.iter().filter(|waiting| way(waiting) == Way::Paced);
        let next = first.or_else(|| others.find(free).filter(|_| !busy));
        for at in line.iter().filter_map(retry_at) {
            at_least(at);
        }
        let Some(next) = next.filter(|_| !self.stopped && !self.offline) else {
            return wake.map_or(Turn::Idle, Turn::Wait);
        };
        if retry_at(next).is_some_and(|at| at > now.at) {
            return wake.map_or(Turn::Idle, Turn::Wait);
        }
        let free_at = self.free_at(connection);
        if free_at > now.at {
            at_least(free_at);
            return wake.map_or(Turn::Idle, Turn::Wait);
        }
        self.named = Some((next.ticket.id.clone(), next.part, now.at));
        Turn::Send {
            ticket: next.ticket.id.clone(),
            part: next.part,
        }
    }

    fn pace(
        &mut self,
        connection: &Connection,
        line: &Line<'_>,
        ticket: &str,
        _: Now,
    ) -> Option<Pace> {
        line.waiting
            .iter()
            .find(|waiting| waiting.ticket.id == ticket)?;
        Some(Pace {
            phase: None,
            blocked_by: Some(if self.stopped {
                BlockedBy::RateRefused
            } else {
                BlockedBy::AccountInterval
            }),
            send_at: Some(self.free_at(connection)),
            rest: None,
            unpaced: false,
            preparation: None,
        })
    }

    fn reserve(&mut self, connection: &Connection) -> rusqlite::Result<bool> {
        assert!(!connection.is_autocommit());
        let (ticket, part, at) = self.named.take().expect("it was named just before");
        connection.execute(
            "INSERT INTO ledger (at, ticket, part) VALUES (?1, ?2, ?3)",
            params![at, ticket, part],
        )?;
        Ok(true)
    }

    fn own(&mut self, connection: &Connection, now: Now) -> rusqlite::Result<()> {
        assert!(!connection.is_autocommit());
        connection.execute(
            "INSERT INTO ledger (at, ticket, part) VALUES (?1, '', 0)",
            [now.at],
        )?;
        Ok(())
    }

    fn rate_refused(&mut self, connection: &Connection, _: Now) -> rusqlite::Result<()> {
        assert!(!connection.is_autocommit());
        self.stopped = true;
        Ok(())
    }

    fn retry_at(&mut self, _: &Connection, tries: u32, now: Now) -> Option<i64> {
        Some(now.at + self.waits.get(tries as usize - 1)?)
    }
}

pub(crate) struct World {
    pub db: Connection,
    pub outbox: Outbox,
    pub out: Fakes,
    pub now: Now,
}

pub(crate) fn hook(plugin: &str, stage: Stage, on_error: OnError) -> Hook {
    Hook {
        plugin: plugin.to_owned(),
        name: plugin.to_owned(),
        stage,
        on_error,
        answerable: false,
        timeout: Duration::from_secs(120),
        reachable: true,
        away: None,
    }
}

impl World {
    pub(crate) fn new(hooks: Vec<Hook>) -> Self {
        fuse::remove();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(ARCHIVE).unwrap();
        let now = Now {
            at: 1_798_455_000_000,
            clock: Duration::from_secs(5),
        };
        Self {
            outbox: Outbox::open_at(&db, now.at),
            db,
            out: Fakes {
                hooks,
                ..Fakes::default()
            },
            now,
        }
    }

    /// Parlo ends, now or where the fuse burnt out, and starts again.
    pub(crate) fn restart(&mut self) {
        fuse::remove();
        self.out.calls.clear();
        self.out.releases.clear();
        self.out.offered.clear();
        self.out.notices.clear();
        self.out.looking.clear();
        // Whoever waited for an answer is gone.
        self.out
            .causes
            .retain(|_, cause| !matches!(cause, Cause::Awaited | Cause::Gesture(_)));
        self.outbox = Outbox::open_at(&self.db, self.now.at);
        assert!(
            self.outbox
                .tickets()
                .iter()
                .all(|ticket| ticket.state == State::Parked || needs_no_click(ticket)),
            "nothing of the user's is under way after a start"
        );
    }

    /// The plugins are there again.
    pub(crate) fn resume(&mut self) {
        self.outbox.resume(&self.db, &mut self.out, self.now);
    }

    pub(crate) fn send_made(
        &mut self,
        plugin: &str,
        send: SendRequest,
    ) -> Result<SendTicket, Error> {
        let World {
            db,
            outbox,
            out,
            now,
        } = self;
        outbox.send_made(db, out, plugin, send, *now)
    }

    pub(crate) fn status(&mut self, plugin: &str, token: &str) -> Result<SendTicket, Error> {
        let asked = SendStatus::of_token("2", token);
        self.outbox
            .status_of(&self.db, &mut self.out, plugin, &asked, self.now)
    }

    /// WhatsApp answers for a message of ours. Upstream notes it after the
    /// outbox did.
    pub(crate) fn settle(&mut self, chat: &str, message: &str, outcome: Outcome) {
        let status = if outcome == Outcome::Sent { 2 } else { 6 };
        self.outbox
            .settled(&self.db, &mut self.out, message, outcome, self.now);
        if fuse::effect() {
            self.db
                .execute(
                    "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2",
                    params![chat, message, status],
                )
                .unwrap();
        }
    }

    /// Somebody writes in a chat, now.
    pub(crate) fn hears(&self, chat: &str, message: &str) {
        self.db
            .execute(
                "INSERT INTO messages (chat, id, text, from_me, timestamp, status)
                 VALUES (?1, ?2, 'oi', 0, ?3, 0)",
                params![chat, message, self.now.at / 1000],
            )
            .unwrap();
    }

    pub(crate) fn wait(&mut self, time: Duration) {
        self.now.clock += time;
        self.now.at += time.as_millis() as i64;
        self.outbox.tick(&self.db, &mut self.out, self.now);
    }

    pub(crate) fn accept(&mut self, new: New) -> Result<Accepted, Error> {
        self.outbox.accept(&self.db, &mut self.out, new, self.now)
    }

    pub(crate) fn answer(&mut self, call: u64, answer: Result<Value, Error>) {
        self.out.calls.retain(|known| known.call != call);
        self.outbox
            .answered(&self.db, &mut self.out, call, answer, self.now);
    }

    /// Stores a message as `archive_message` does, with the outbox told first.
    pub(crate) fn store(&mut self, release: &Release, part: u32) -> bool {
        let id = format!("{}/{part}", release.ticket);
        if !self.outbox.row_due(&self.db, &release.ticket, part, &id) {
            return false;
        }
        let stored = !fuse::burnt()
            && self
                .db
                .execute(
                    "INSERT OR REPLACE INTO messages (chat, id, text) VALUES (?1, ?2, ?3)",
                    params![release.chat, id, release.text],
                )
                .is_ok();
        if stored {
            fuse::committed();
        }
        stored
    }

    pub(crate) fn end(&mut self, ticket: &str, part: u32, end: End) -> Option<About> {
        self.outbox
            .ended(&self.db, &mut self.out, ticket, part, end, self.now)
    }

    pub(crate) fn ticket(&self, id: &str) -> &Ticket {
        self.outbox
            .tickets()
            .iter()
            .find(|ticket| ticket.id == id)
            .unwrap()
    }
}

/// Whether it goes on by itself after a start.
pub(crate) fn needs_no_click(ticket: &Ticket) -> bool {
    ticket
        .sender
        .as_ref()
        .is_some_and(|sender| !sender.clicked && sender.way != Way::Proposed)
}

pub(crate) fn chat(chat: &str) -> ChatRef {
    ChatRef {
        account: "2".into(),
        chat: chat.into(),
    }
}

/// A message of the account the user forwards from.
pub(crate) fn source(id: &str) -> MessageRef {
    MessageRef {
        account: "1".into(),
        chat: "source@g.us".into(),
        id: id.into(),
    }
}

pub(crate) fn says(text: &str) -> PartContent {
    PartContent::Text { text: text.into() }
}

pub(crate) fn photo(blob: &str) -> PartContent {
    PartContent::Image {
        blob: blob.into(),
        mime: None,
        caption: None,
    }
}

/// `outbox.send` of these contents, with nothing that lets it leave but the
/// plugin's capability.
pub(crate) fn sending(to: &str, token: &str, parts: Vec<PartContent>) -> SendRequest {
    SendRequest {
        chat: chat(to),
        parts: parts.into_iter().map(Into::into).collect(),
        client_token: token.into(),
        cause: None,
        reply_to: None,
        retry: false,
        if_parked: IfParked::Wait,
        band: None,
    }
}

pub(crate) fn text(chat: &str, text: &str) -> New {
    New {
        chat: chat.to_owned(),
        kind: Kind::Text,
        text: text.to_owned(),
        mentions: Vec::new(),
        quote: None,
        editing: None,
        parts: vec![PartKind::Text],
        pressed_at: None,
    }
}
