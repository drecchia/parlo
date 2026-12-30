//! A worker, a window, a user and two plugins, all made up, around a real
//! [`Outbox`] and a real database. `walk` follows one text and kills Parlo
//! after every step; `storm` does everything in any order.

use std::collections::BTreeMap;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::*;
use crate::plugins::types::{Error, Label, code};

pub(crate) mod fuse;
mod rules;
pub(crate) mod storm;
pub(crate) mod walk;

pub(crate) const ANA: &str = "15550000001@s.whatsapp.net";
pub(crate) const TRANSLATION: &str = "parlo.translation";
pub(crate) const GUARD: &str = "parlo.tone-guard";

/// The tables of upstream's archive that the outbox reads.
const ARCHIVE: &str = "
CREATE TABLE messages (chat TEXT NOT NULL, id TEXT NOT NULL, text TEXT NOT NULL,
    PRIMARY KEY (chat, id));
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE chat_removals (chat TEXT PRIMARY KEY, through INTEGER NOT NULL);
CREATE TABLE message_removals (account TEXT NOT NULL DEFAULT '', chat TEXT NOT NULL,
    id TEXT NOT NULL, PRIMARY KEY (chat, id));
CREATE TABLE lids (lid TEXT PRIMARY KEY, pn TEXT NOT NULL);
CREATE TABLE plugin_records (seq INTEGER PRIMARY KEY, ticket TEXT NOT NULL, value TEXT NOT NULL);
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

    fn may_send(&mut self, _: &Ticket) -> Result<(), Label> {
        if self.blocked {
            Err("Unblock this contact to send messages.".into())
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
        Self {
            outbox: Outbox::open(&db),
            db,
            out: Fakes {
                hooks,
                ..Fakes::default()
            },
            now: Now {
                at: 1_798_455_000_000,
                clock: Duration::from_secs(5),
            },
        }
    }

    /// Parlo ends, now or where the fuse burnt out, and starts again.
    pub(crate) fn restart(&mut self) {
        fuse::remove();
        self.out.calls.clear();
        self.out.releases.clear();
        self.out.offered.clear();
        self.out.notices.clear();
        self.outbox = Outbox::open(&self.db);
        assert!(
            self.outbox
                .tickets()
                .iter()
                .all(|ticket| ticket.state == State::Parked),
            "nothing is under way after a start"
        );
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
                    "INSERT INTO messages (chat, id, text) VALUES (?1, ?2, ?3)",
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

pub(crate) fn text(chat: &str, text: &str) -> New {
    New {
        chat: chat.to_owned(),
        kind: Kind::Text,
        text: text.to_owned(),
        mentions: Vec::new(),
        quote: None,
        editing: None,
        parts: vec![PartKind::Text],
    }
}
