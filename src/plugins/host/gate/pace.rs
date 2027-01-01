//! Joins the pace ([`pacing`]) to the host: what the outbox asks of it, and
//! what its page reads and changes.

use rusqlite::Connection;
use send_pacing::{Random, TimeZone};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::outbox::{Caps, Held, Line, Now, Turn, Way};
use super::super::super::pacing::{
    self, Ask, By, Hold, Moment, Reservation, Saved, Settings, Stopped, Waiting,
};
use super::super::super::types::{BlockedBy, Pace};
use super::sends;
use crate::backend::Command;

/// The plugin whose sends the user can take the pace off, and no other's.
pub const HTTP_API: &str = "parlo.http-api";

/// How long until a ledger that could not be read is asked again.
const AGAIN: i64 = 60_000;

/// The side of the outbox. It keeps nothing but the leave it gave last, until
/// that is written.
#[derive(Default)]
pub(super) struct Pacer {
    named: Option<Reservation>,
    /// Whether the account can send now.
    pub online: bool,
}

struct System;

impl Random for System {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        rand::random_range(min..=max)
    }
}

/// What waits, as the pace knows it. A send of the user's own is in no line.
fn waiting<'a>(line: &'a Line<'_>) -> Vec<Waiting<'a>> {
    let known = |entry: &'a super::super::super::outbox::InLine<'_>| {
        let ticket = entry.ticket;
        let sender = ticket.sender.as_ref()?;
        let part = ticket.parts.iter().find(|part| part.number == entry.part)?;
        Some(Waiting {
            ticket: &ticket.id,
            part: entry.part,
            chat: &ticket.chat,
            what: pacing::outgoing(&part.made()?.what),
            by: match sender.way {
                Way::Awaited | Way::Answer | Way::Paced if sender.plugin == HTTP_API => By::Api,
                Way::Awaited => By::Awaited,
                Way::Answer => By::Answer,
                Way::Paced => By::Prepared,
                Way::Proposed | Way::Confirmed { .. } => return None,
            },
            since: ticket.created_at,
            retry_at: sender.retry_at,
            held: entry.held.map(hold),
        })
    };
    line.waiting.iter().filter_map(known).collect()
}

fn hold(held: Held) -> Hold {
    match held.by {
        BlockedBy::PluginCap => Hold::PluginCap,
        BlockedBy::ColdChats => Hold::ColdChats,
        _ => Hold::Paused,
    }
}

/// Never SQLite's own text, which may quote what is stored.
fn warn(what: &str, error: &rusqlite::Error) {
    log::warn!("pace: {what}: {:?}", error.sqlite_error_code());
}

impl Pacer {
    fn moment(&self, now: Now, busy: bool) -> Moment {
        Moment {
            wall: now.at,
            zone: TimeZone::system(),
            online: self.online,
            busy,
        }
    }

    pub fn turn(&mut self, connection: &Connection, line: &Line<'_>, now: Now) -> Turn {
        self.named = None;
        let moment = self.moment(now, line.busy);
        let waits = waiting(line);
        let turn = pacing::turn(connection, &moment, &mut System, &waits);
        // What a limit of the user's holds goes on when that has room again.
        let room = line
            .waiting
            .iter()
            .filter_map(|entry| entry.held?.until)
            .filter(|until| *until > now.at)
            .min();
        match turn {
            Ok(pacing::Turn::Send(reservation)) => {
                let named = Turn::Send {
                    ticket: reservation.ticket.clone(),
                    part: reservation.part,
                };
                self.named = Some(reservation);
                named
            }
            Ok(pacing::Turn::Park(late)) => {
                Turn::Late(late.into_iter().map(|late| late.ticket).collect())
            }
            Ok(pacing::Turn::Wait(at)) => Turn::Wait(room.map_or(at, |room| room.min(at))),
            Ok(pacing::Turn::Idle) => room.map_or(Turn::Idle, Turn::Wait),
            Err(error) => {
                warn(
                    "what waits stays, since the ledger could not be used",
                    &error,
                );
                Turn::Wait(now.at + AGAIN)
            }
        }
    }

    pub fn pace(
        &mut self,
        connection: &Connection,
        line: &Line<'_>,
        ticket: &str,
        now: Now,
    ) -> Option<Pace> {
        let moment = self.moment(now, line.busy);
        pacing::status(connection, &moment, &waiting(line), ticket).unwrap_or_else(|error| {
            warn("where a send stands could not be read", &error);
            None
        })
    }

    pub fn reserve(&mut self, connection: &Connection) -> rusqlite::Result<bool> {
        match self.named.take() {
            Some(reservation) => reservation.write(connection),
            None => Ok(false),
        }
    }

    pub fn own(&mut self, connection: &Connection, now: Now) -> rusqlite::Result<()> {
        pacing::own(connection, now.at)
    }

    pub fn rate_refused(&mut self, connection: &Connection, now: Now) -> rusqlite::Result<()> {
        pacing::refused(connection, &self.moment(now, false))
    }

    pub fn retry_at(&mut self, connection: &Connection, tries: u32, now: Now) -> Option<i64> {
        pacing::retry_at(connection, &self.moment(now, false), tries).unwrap_or_else(|error| {
            warn("the wait before another try could not be read", &error);
            Some(now.at + AGAIN)
        })
    }

    /// The user's limits. While they cannot be read, plugins send nothing.
    pub fn caps(&mut self, connection: &Connection) -> Caps {
        pacing::caps(connection).unwrap_or_else(|error| {
            warn("the limits of plugins could not be read", &error);
            Caps {
                paused: true,
                ..Caps::default()
            }
        })
    }
}

/// What the page asks of an account's worker.
pub struct Op {
    pub what: What,
    /// Called on the worker's thread.
    pub reply: Box<dyn FnOnce(Answer) + Send>,
}

pub enum What {
    Read,
    /// The user's draft, with what they confirmed.
    Save {
        settings: Box<Settings>,
        caps: Caps,
        confirmed: Vec<Ask>,
    },
    /// After WhatsApp's refusal.
    StartAgain,
    /// The switch "Control the pace" of the HTTP API's page, which nobody but
    /// the user turns.
    ApiPaced {
        paced: bool,
        confirmed: Vec<Ask>,
    },
}

pub struct Answer {
    /// None when it could not be read.
    pub sheet: Option<Sheet>,
    /// What came of a save; none when nothing was asked to be saved, or it
    /// could not be written.
    pub saved: Option<Saved>,
}

/// What is in force for an account.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    pub settings: Settings,
    pub caps: Caps,
    pub stopped: Option<Stopped>,
}

/// With no transaction open. What waits is looked at again after a change.
pub(super) fn handle(connection: &Connection, commands: &UnboundedSender<Command>, op: Op) {
    let mut saved = None;
    let done = match &op.what {
        What::Read => Ok(false),
        What::Save {
            settings,
            caps,
            confirmed,
        } => save(connection, settings, *caps, confirmed).map(|outcome| {
            let done = outcome == Saved::Done;
            saved = Some(outcome);
            done
        }),
        What::ApiPaced { paced, confirmed } => {
            pacing::set_api_paced(connection, &moment(), *paced, confirmed).map(|outcome| {
                let done = outcome == Saved::Done;
                saved = Some(outcome);
                done
            })
        }
        What::StartAgain => pacing::start_again(connection).map(|()| true),
    };
    let changed = done.unwrap_or_else(|error| {
        warn("a change of the user's could not be written", &error);
        false
    });
    let sheet = read(connection).map_err(|error| warn("it could not be read", &error));
    (op.reply)(Answer {
        sheet: sheet.ok(),
        saved,
    });
    if changed {
        let _ = commands.send(Command::Plugin(Box::new(super::Op::Tick)));
    }
}

/// For a change of what is in force, which sends nothing.
fn moment() -> Moment {
    Moment {
        wall: sends::now().at,
        zone: TimeZone::system(),
        online: false,
        busy: false,
    }
}

fn save(
    connection: &Connection,
    settings: &Settings,
    caps: Caps,
    confirmed: &[Ask],
) -> rusqlite::Result<Saved> {
    let saved = pacing::save(connection, &moment(), settings, confirmed)?;
    if saved == Saved::Done {
        pacing::save_caps(connection, caps)?;
    }
    Ok(saved)
}

fn read(connection: &Connection) -> rusqlite::Result<Sheet> {
    Ok(Sheet {
        settings: pacing::settings(connection)?,
        caps: pacing::caps(connection)?,
        stopped: pacing::stopped(connection)?,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::plugins::pacing::Limit;

    fn archive() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE messages (chat TEXT, id TEXT, from_me INTEGER, timestamp INTEGER,
                    content TEXT);
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE lids (lid TEXT PRIMARY KEY, pn TEXT NOT NULL);",
            )
            .unwrap();
        connection
    }

    fn ask(connection: &Connection, what: What) -> (Answer, bool) {
        let (commands, mut sent) = unbounded_channel();
        let (reply, answer) = mpsc::channel();
        let op = Op {
            what,
            reply: Box::new(move |answer| reply.send(answer).unwrap()),
        };
        handle(connection, &commands, op);
        let ticks = sent.try_recv().is_ok();
        (answer.recv().unwrap(), ticks)
    }

    #[test]
    fn the_page_reads_and_saves_all_or_nothing() {
        let archive = archive();
        let (answer, ticks) = ask(&archive, What::Read);
        let start = answer.sheet.unwrap();
        assert_eq!(start.caps, Caps::default());
        assert!(answer.saved.is_none() && !ticks);

        let mut settings = start.settings.clone();
        Limit::Minute.set(&mut settings, 7);
        let caps = Caps {
            cold_chats: 5,
            ..start.caps
        };
        let save = |confirmed| What::Save {
            settings: Box::new(settings.clone()),
            caps,
            confirmed,
        };
        let (answer, ticks) = ask(&archive, save(Vec::new()));
        assert_eq!(
            answer.sheet.unwrap(),
            start,
            "nothing of it, the limits too"
        );
        assert!(matches!(answer.saved, Some(Saved::Refused(_))) && !ticks);

        let (answer, ticks) = ask(&archive, save(vec![Ask::Limit(Limit::Minute, 7)]));
        let sheet = answer.sheet.unwrap();
        assert_eq!((&sheet.settings, sheet.caps), (&settings, caps));
        assert!(answer.saved == Some(Saved::Done) && ticks);

        let transaction = archive.unchecked_transaction().unwrap();
        Pacer::default()
            .rate_refused(&archive, sends::now())
            .unwrap();
        transaction.commit().unwrap();
        let (answer, _) = ask(&archive, What::Read);
        assert!(answer.sheet.unwrap().stopped.is_some());
        let (answer, ticks) = ask(&archive, What::StartAgain);
        assert!(answer.sheet.unwrap().stopped.is_none() && ticks);
    }

    #[test]
    fn nothing_is_reserved_that_was_not_named() {
        let archive = archive();
        assert!(!Pacer::default().reserve(&archive).unwrap());
    }

    #[test]
    fn limits_that_cannot_be_read_stop_plugins() {
        let archive = archive();
        archive
            .execute_batch(
                "CREATE TABLE plugin_pacing (id INTEGER);
                 INSERT INTO meta VALUES ('parlo_pacing', '1')",
            )
            .unwrap();
        let mut pacer = Pacer::default();
        assert!(pacer.caps(&archive).paused);
        let line = Line {
            waiting: Vec::new(),
            busy: false,
        };
        assert_eq!(pacer.turn(&archive, &line, sends::now()), Turn::Idle);
    }
}
