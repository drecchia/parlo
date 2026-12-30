//! A worker, a WhatsApp and a clock, all made up, around the real ledger in a
//! real database. `storm` does everything in any order and kills Parlo at any
//! step.

use std::cell::Cell;

use rusqlite::{Connection, params};
use send_pacing::{Days, Hours, Outgoing, Random, TimeZone};

use super::*;

mod book;
pub(crate) mod fuse;
mod order;
mod pages;
mod storm;

pub(crate) const SECOND: i64 = 1_000;
pub(crate) const MINUTE: i64 = 60 * SECOND;
pub(crate) const HOUR: i64 = 60 * MINUTE;

/// The tables of upstream's archive that the pacing reads, and what it needs
/// of the outbox's.
const ARCHIVE: &str = "
CREATE TABLE messages (chat TEXT NOT NULL, id TEXT NOT NULL, from_me INTEGER NOT NULL,
    timestamp INTEGER NOT NULL, content TEXT NOT NULL, PRIMARY KEY (chat, id));
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE lids (lid TEXT PRIMARY KEY, pn TEXT NOT NULL);
CREATE TABLE plugin_tickets (seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, chat TEXT NOT NULL,
    text TEXT NOT NULL, by TEXT NOT NULL, state TEXT NOT NULL, since INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0, retry_at INTEGER);
";

pub(crate) fn at(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

pub(crate) fn hours(text: &str) -> Hours {
    text.parse().unwrap()
}

/// The lowest of every draw: no jitter.
pub(crate) struct Lowest;

impl Random for Lowest {
    fn between(&mut self, min: u32, _: u32) -> u32 {
        min
    }
}

pub(crate) struct Middle;

impl Random for Middle {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        min + (max - min) / 2
    }
}

pub(crate) struct Dice(pub u64);

impl Random for Dice {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        min + (self.0 % (u64::from(max - min) + 1)) as u32
    }
}

impl Dice {
    pub(crate) fn below(&mut self, count: u32) -> u32 {
        self.between(0, count - 1)
    }
}

/// What WhatsApp makes of a message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Answer {
    Takes,
    /// It surely did not leave.
    Loses,
    Refuses,
}

/// A row of the outbox.
#[derive(Clone, Debug)]
pub(crate) struct Ticket {
    pub id: String,
    pub chat: String,
    pub text: String,
    pub by: String,
    pub since: i64,
    pub retry_at: Option<i64>,
}

impl Ticket {
    fn by(&self) -> By<'_> {
        let mut words = self.by.split('/');
        match words.next().unwrap() {
            "awaited" => By::Awaited,
            "answer" => By::Answer,
            "hour" => By::Hour(words.next().unwrap().parse().unwrap()),
            "batch" => By::Batch(Batch {
                id: words.next().unwrap(),
                until: words.next().unwrap().parse().ok(),
                paced: words.next() != Some("unpaced"),
            }),
            "api" => By::Api,
            _ => By::Prepared,
        }
    }

    pub(crate) fn waiting(&self) -> Waiting<'_> {
        Waiting {
            ticket: &self.id,
            part: 0,
            chat: &self.chat,
            what: Outgoing::Text(&self.text),
            by: self.by(),
            since: self.since,
            retry_at: self.retry_at,
            held: None,
        }
    }
}

pub(crate) struct World {
    pub db: Connection,
    pub moment: Moment,
    pub rng: Box<dyn Random>,
    /// What the contacts got: when, and which ticket.
    pub arrived: Vec<(i64, String)>,
    made: Cell<u32>,
}

impl World {
    /// With every draw at its lowest, in UTC, on a Thursday at 10:00.
    pub(crate) fn new() -> Self {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(ARCHIVE).unwrap();
        Self {
            db,
            moment: Moment {
                wall: at("2026-01-01T10:00:00Z"),
                zone: TimeZone::UTC,
                online: true,
                busy: false,
            },
            rng: Box::new(Lowest),
            arrived: Vec::new(),
            made: Cell::new(0),
        }
    }

    /// Puts settings in force without the page.
    pub(crate) fn set(&self, change: impl FnOnce(&mut Settings)) {
        let mut draft = settings(&self.db).unwrap();
        change(&mut draft);
        let asks = settings(&self.db).unwrap().review(&draft).asks;
        let saved = save(&self.db, &self.moment, &draft, &asks).unwrap();
        assert_eq!(saved, Saved::Done);
    }

    /// The user's switch on the HTTP API's page.
    pub(crate) fn api(&self, paced: bool) {
        let saved = set_api_paced(&self.db, &self.moment, paced, &[Ask::ApiUnpaced]).unwrap();
        assert_eq!(saved, Saved::Done);
    }

    /// Somebody wrote before in this chat.
    pub(crate) fn wrote(&self, chat: &str, from_me: bool, seconds: i64, text: &str) {
        self.made.set(self.made.get() + 1);
        let content = serde_json::json!({"kind": "text", "text": text}).to_string();
        self.db
            .execute(
                "INSERT INTO messages VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    chat,
                    format!("m{}", self.made.get()),
                    from_me,
                    seconds,
                    content
                ],
            )
            .unwrap();
    }

    /// A send to somebody who has a history.
    pub(crate) fn ticket(&self, by: &str, chat: &str, text: &str) -> String {
        self.wrote(chat, true, 1, "before");
        self.first(by, chat, text)
    }

    /// A send to somebody nobody here ever wrote to.
    pub(crate) fn first(&self, by: &str, chat: &str, text: &str) -> String {
        self.made.set(self.made.get() + 1);
        let id = format!("t{}", self.made.get());
        self.db
            .execute(
                "INSERT INTO plugin_tickets (id, chat, text, by, state, since)
                 VALUES (?1, ?2, ?3, ?4, 'queued', ?5)",
                params![id, chat, text, by, self.moment.wall],
            )
            .unwrap();
        id
    }

    pub(crate) fn tickets(&self) -> Vec<Ticket> {
        self.db
            .prepare(
                "SELECT id, chat, text, by, since, retry_at FROM plugin_tickets
                 WHERE state = 'queued' ORDER BY seq",
            )
            .unwrap()
            .query_map([], |row| {
                Ok(Ticket {
                    id: row.get(0)?,
                    chat: row.get(1)?,
                    text: row.get(2)?,
                    by: row.get(3)?,
                    since: row.get(4)?,
                    retry_at: row.get(5)?,
                })
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    pub(crate) fn state_of(&self, ticket: &str) -> String {
        self.db
            .query_row(
                "SELECT state FROM plugin_tickets WHERE id = ?1",
                [ticket],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub(crate) fn reserved(&self) -> Vec<(i64, String)> {
        if !ledger::exists(&self.db, "plugin_pacing").unwrap() {
            return Vec::new();
        }
        self.db
            .prepare("SELECT at, ticket FROM plugin_pacing_sends ORDER BY seq")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// Marks the ticket and counts the send, as the outbox does.
    pub(crate) fn reserve(&self, reservation: &Reservation) -> rusqlite::Result<bool> {
        ledger::atomically(&self.db, || {
            self.db.execute(
                "UPDATE plugin_tickets SET state = 'sending', attempts = attempts + 1,
                    retry_at = NULL WHERE id = ?1 AND state = 'queued'",
                [&reservation.ticket],
            )?;
            reservation.write(&self.db)
        })
    }

    pub(crate) fn turn(&mut self, line: &[Waiting]) -> rusqlite::Result<Turn> {
        turn(&self.db, &self.moment, &mut *self.rng, line)
    }

    /// Does what the line says now. Answers when to ask again, `i64::MIN` when
    /// something was done, and none when nothing is left to wait for.
    pub(crate) fn step(&mut self, answer: Answer) -> rusqlite::Result<Option<i64>> {
        let tickets = self.tickets();
        let line: Vec<Waiting> = tickets.iter().map(Ticket::waiting).collect();
        match self.turn(&line)? {
            Turn::Idle => return Ok(None),
            Turn::Wait(at) => return Ok(Some(at)),
            Turn::Park(late) => ledger::atomically(&self.db, || {
                for late in &late {
                    self.db.execute(
                        "UPDATE plugin_tickets SET state = 'parked' WHERE id = ?1",
                        [&late.ticket],
                    )?;
                }
                Ok(())
            })?,
            Turn::Send(reservation) => {
                assert!(self.reserve(&reservation)?, "nothing came in between");
                if fuse::effect() && answer == Answer::Takes {
                    let sent = (self.moment.wall, reservation.ticket.clone());
                    self.arrived.push(sent);
                }
                self.ended(&reservation.ticket, &reservation.chat, answer)?;
            }
        }
        Ok(Some(i64::MIN))
    }

    fn ended(&self, ticket: &str, chat: &str, answer: Answer) -> rusqlite::Result<()> {
        ledger::atomically(&self.db, || {
            let state = match answer {
                Answer::Takes => "sent",
                Answer::Loses | Answer::Refuses => "queued",
            };
            self.db.execute(
                "UPDATE plugin_tickets SET state = ?2 WHERE id = ?1",
                [ticket, state],
            )?;
            match answer {
                Answer::Takes => {
                    self.db.execute(
                        "INSERT INTO messages VALUES (?1, ?2, 1, ?3, '{}')",
                        params![chat, ticket, self.moment.wall / 1000],
                    )?;
                }
                Answer::Loses => {
                    let attempts = self.db.query_row(
                        "SELECT attempts FROM plugin_tickets WHERE id = ?1",
                        [ticket],
                        |row| row.get(0),
                    )?;
                    let again = retry_at(&self.db, &self.moment, attempts)?;
                    self.db.execute(
                        "UPDATE plugin_tickets SET retry_at = ?2,
                            state = CASE WHEN ?2 IS NULL THEN 'failed' ELSE 'queued' END
                         WHERE id = ?1",
                        params![ticket, again],
                    )?;
                }
                Answer::Refuses => refused(&self.db, &self.moment)?,
            }
            Ok(())
        })
    }

    /// Lets time pass until nothing is left to do, or until `end`.
    pub(crate) fn run(&mut self, end: i64) {
        while let Some(at) = self.step(Answer::Takes).unwrap() {
            if at > end {
                break;
            }
            self.moment.wall = self.moment.wall.max(at);
        }
    }

    pub(crate) fn run_all(&mut self) {
        self.run(i64::MAX);
    }

    /// Parlo starts again: what was being sent is never sent by itself.
    pub(crate) fn restart(&mut self) {
        fuse::remove();
        self.db
            .execute(
                "UPDATE plugin_tickets SET state = 'unknown' WHERE state = 'sending'",
                [],
            )
            .unwrap();
        open(&self.db, self.moment.wall).unwrap();
    }

    pub(crate) fn when(&self, ticket: &str) -> Option<i64> {
        let mut arrived = self.arrived.iter();
        arrived.find(|(_, id)| id == ticket).map(|(at, _)| *at)
    }
}

/// Everybody of a batch, in the order given.
pub(crate) fn batch(world: &World, id: &str, until: Option<i64>, people: usize) -> Vec<String> {
    let until = until.map_or("-".to_owned(), |until| until.to_string());
    (0..people)
        .map(|person| {
            let chat = format!("{id}{person}@s.whatsapp.net");
            world.ticket(&format!("batch/{id}/{until}"), &chat, "ok")
        })
        .collect()
}

/// Only the limits: no breaks, and any hour.
pub(crate) fn no_rest(settings: &mut Settings) {
    settings.pace.rest = false;
    for days in [Days::Weekdays, Days::Saturday, Days::Sunday] {
        settings.pace.set_hours(days, Hours::AllDay);
    }
}
