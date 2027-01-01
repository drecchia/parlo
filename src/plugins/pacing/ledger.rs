//! The account's ledger of sends, its pacing settings and the preparations
//! under way, in its archive beside the tables of `plugins::data`.

use std::collections::HashMap;

use rusqlite::{Connection, Error, OptionalExtension, Result, params};
use send_pacing::{Components, Plan, Random, RestSeed};
use serde::{Deserialize, Serialize};

use super::DAY;
use super::line::Moment;
use super::settings::{Ask, Back, Review, Rules, Settings};
use crate::plugins::outbox::Caps;

/// Its presence in upstream's `meta` says the tables belong to the account
/// linked now: whoever unlinks an account empties `meta`.
const MARKER: &str = "parlo_pacing";

/// Its presence in `meta` says that a privacy id became a number since the sends
/// were last looked at.
const MOVED: &str = "parlo_pacing_moved";

/// The names start with `plugin_`, so `plugins::data` drops these tables too
/// when the account is unlinked. `version` grows with everything a waiting
/// send may depend on, so a reservation worked out before is not written after.
/// `open` in a plan says that its message has not been reserved yet, and one
/// that is NULL that the message went without the pace.
const SCHEMA: &str = "
CREATE TABLE plugin_pacing (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL DEFAULT 0,
    settings TEXT,
    profile INTEGER,
    seed INTEGER,
    high_water INTEGER NOT NULL DEFAULT 0,
    own_at INTEGER,
    stopped TEXT,
    caps TEXT
);
INSERT INTO plugin_pacing (id) VALUES (1);
CREATE TABLE plugin_pacing_sends (
    seq INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    chat TEXT NOT NULL,
    ticket TEXT NOT NULL,
    part INTEGER NOT NULL,
    first INTEGER NOT NULL
);
CREATE INDEX plugin_pacing_sends_by_time ON plugin_pacing_sends (at);
CREATE INDEX plugin_pacing_sends_by_chat ON plugin_pacing_sends (chat);
CREATE TABLE plugin_pacing_plans (
    ticket TEXT NOT NULL,
    part INTEGER NOT NULL,
    open INTEGER NOT NULL DEFAULT 1,
    plan TEXT,
    PRIMARY KEY (ticket, part)
);
CREATE TABLE plugin_pacing_read (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    PRIMARY KEY (chat, id)
);
";

/// The oldest received message a preparation may still read, in seconds: the
/// longest `context_max_age_s`.
const READ_KEPT_S: i64 = 604_800;

/// What the account's row holds.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
    pub version: i64,
    pub settings: Settings,
    pub profile: Option<u32>,
    pub seed: Option<RestSeed>,
    /// The latest time seen: the pace never runs backwards.
    pub high_water: i64,
    /// When the user last sent something without the pace.
    pub own_at: Option<i64>,
    pub stopped: Option<Stopped>,
}

/// WhatsApp refused a send for its rate, and the paced sends wait for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stopped {
    pub at: i64,
    /// What went back to its recommended value then.
    pub back: Back,
}

/// The sends of the last 24 hours.
#[derive(Clone, Debug, Default)]
pub(super) struct Book {
    /// Oldest first.
    pub at: Vec<i64>,
    pub last_in: HashMap<String, i64>,
    /// When each person who never had a message got the first one, oldest
    /// first.
    pub first: Vec<i64>,
}

impl Book {
    pub fn add(&mut self, at: i64, chat: &str, first: bool) {
        self.at.push(at);
        if self.last_in.insert(chat.to_owned(), at).is_none() && first {
            self.first.push(at);
        }
    }
}

/// What came of a save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    Done,
    /// Nothing was written: it has faults, or asks more than was confirmed.
    Refused(Review),
}

/// Leave for one message to go now. It counts only once written.
#[derive(Clone, Debug, PartialEq)]
pub struct Reservation {
    pub ticket: String,
    pub part: u32,
    pub chat: String,
    pub at: i64,
    pub(super) first: bool,
    pub(super) version: i64,
    /// Its preparation, as it ended. None: it goes without the pace.
    pub(super) plan: Option<Plan>,
}

impl Reservation {
    /// Counts the send, in the transaction that marks its ticket as sending;
    /// outside of one it is an error. False when something changed since it was
    /// worked out (a limit, a stop, another send): then the transaction has to
    /// be rolled back, and [`super::turn`] asked again.
    #[must_use = "a send that was not counted must not leave"]
    pub fn write(&self, connection: &Connection) -> Result<bool> {
        joined(connection)?;
        let current = connection.execute(
            "UPDATE plugin_pacing SET version = version + 1, high_water = max(high_water, ?1)
             WHERE version = ?2 AND stopped IS NULL",
            params![self.at, self.version],
        )?;
        if current == 0 {
            return Ok(false);
        }
        connection.execute(
            "INSERT INTO plugin_pacing_sends (at, chat, ticket, part, first)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![self.at, self.chat, self.ticket, self.part, self.first],
        )?;
        connection.execute(
            "INSERT INTO plugin_pacing_plans (ticket, part, open, plan) VALUES (?1, ?2, 0, ?3)
             ON CONFLICT (ticket, part) DO UPDATE SET open = 0, plan = excluded.plan",
            params![self.ticket, self.part, self.plan.as_ref().map(json)],
        )?;
        Ok(true)
    }
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("what is kept here is plain data")
}

/// Whether the caller's transaction is open, as an error when it is not.
fn joined(connection: &Connection) -> Result<()> {
    if connection.is_autocommit() {
        log::error!("pacing: a step that belongs to a transaction was called outside of one");
        return Err(Error::InvalidQuery);
    }
    Ok(())
}

pub(super) fn atomically<T>(
    connection: &Connection,
    work: impl FnOnce() -> Result<T>,
) -> Result<T> {
    #[cfg(test)]
    super::tests::fuse::before_a_commit()?;
    let transaction = connection.unchecked_transaction()?;
    let value = work()?;
    transaction.commit()?;
    #[cfg(test)]
    super::tests::fuse::committed();
    Ok(value)
}

pub(super) fn exists(connection: &Connection, table: &str) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE name = ?1)")?
        .query_row([table], |row| row.get(0))
}

/// Whether the tables are there and of the account linked now.
fn installed(connection: &Connection) -> Result<bool> {
    Ok(exists(connection, "plugin_pacing")?
        && connection
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1)")?
            .query_row([MARKER], |row| row.get(0))?)
}

/// Has the tables there, inside the transaction of who then writes to them.
fn ensure(connection: &Connection) -> Result<()> {
    if installed(connection)? {
        return Ok(());
    }
    drop_tables(connection)?;
    connection.execute_batch(SCHEMA)?;
    connection.execute(
        "INSERT INTO meta (key, value) VALUES (?1, '1')
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [MARKER],
    )?;
    Ok(())
}

fn drop_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "DROP TABLE IF EXISTS plugin_pacing; DROP TABLE IF EXISTS plugin_pacing_sends;
         DROP TABLE IF EXISTS plugin_pacing_plans; DROP TABLE IF EXISTS plugin_pacing_read;",
    )
}

/// Brings the tables in line with an archive another program may have used in
/// between, and drops what no limit counts any more. Runs when the archive
/// opens.
pub fn open(connection: &Connection, now: i64) -> Result<()> {
    if !exists(connection, "plugin_pacing")? {
        return Ok(());
    }
    if !installed(connection)? {
        return atomically(connection, || drop_tables(connection));
    }
    atomically(connection, || {
        follow(connection)?;
        let now = now.max(load(connection)?.high_water);
        connection.execute(
            "DELETE FROM plugin_pacing_sends WHERE at <= ?1",
            [now.saturating_sub(DAY)],
        )?;
        connection.execute(
            "DELETE FROM plugin_pacing_read WHERE timestamp < ?1 OR NOT EXISTS (
                SELECT 1 FROM messages m
                WHERE m.chat = plugin_pacing_read.chat AND m.id = plugin_pacing_read.id)",
            [now.div_euclid(1000).saturating_sub(READ_KEPT_S)],
        )?;
        if exists(connection, "plugin_tickets")? {
            // The answer of a send that ended lies in a table of its own, which
            // an older archive does not have.
            let ended = if exists(connection, "plugin_ticket_ends")? {
                "AND ticket NOT IN (SELECT id FROM plugin_ticket_ends)"
            } else {
                ""
            };
            connection.execute(
                &format!(
                    "DELETE FROM plugin_pacing_plans
                     WHERE ticket NOT IN (SELECT id FROM plugin_tickets) {ended}"
                ),
                [],
            )?;
        }
        Ok(())
    })
}

/// Says, in the transaction that merges a privacy id's chat into a number's,
/// that its sends count in the number's from now on. It touches no table of the
/// pace: a damaged one must not cost the user the merge.
pub fn chat_moved(connection: &Connection) -> Result<()> {
    if exists(connection, "plugin_pacing")? {
        connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, '1') ON CONFLICT (key) DO NOTHING",
            [MOVED],
        )?;
    }
    Ok(())
}

/// Has the sends follow the chats that got another id.
fn follow(connection: &Connection) -> Result<()> {
    let merged: Vec<(String, String)> = connection
        .prepare(
            "SELECT lid || '@lid', pn || '@s.whatsapp.net' FROM lids WHERE lid || '@lid' IN (
                SELECT chat FROM plugin_pacing_sends UNION SELECT chat FROM plugin_pacing_read)",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()?;
    for (from, to) in &merged {
        connection.execute(
            "UPDATE plugin_pacing_sends SET chat = ?2 WHERE chat = ?1",
            [from, to],
        )?;
        connection.execute(
            "UPDATE OR REPLACE plugin_pacing_read SET chat = ?2 WHERE chat = ?1",
            [from, to],
        )?;
    }
    connection.execute("DELETE FROM meta WHERE key = ?1", [MOVED])?;
    Ok(())
}

/// The account's state, without writing anything: the defaults before the first
/// write.
pub(super) fn state(connection: &Connection) -> Result<State> {
    if installed(connection)? {
        load(connection)
    } else {
        Ok(State::default())
    }
}

fn load(connection: &Connection) -> Result<State> {
    connection
        .prepare_cached(
            "SELECT version, settings, profile, seed, high_water, own_at, stopped
             FROM plugin_pacing",
        )?
        .query_row([], |row| {
            let settings: Option<String> = row.get(1)?;
            let (settings, repaired) = settings.as_deref().map(Settings::read).unwrap_or_default();
            if !repaired.is_empty() {
                log::warn!(
                    "pacing settings out of range, back to the recommended ones: {}",
                    repaired.join(", ")
                );
            }
            let stopped: Option<String> = row.get(6)?;
            Ok(State {
                version: row.get(0)?,
                settings,
                profile: row.get(2)?,
                seed: row
                    .get::<_, Option<i64>>(3)?
                    .map(|bits| RestSeed::from_bits(bits as u64)),
                high_water: row.get(4)?,
                own_at: row.get(5)?,
                // One that cannot be read still stops.
                stopped: stopped.map(|json| {
                    serde_json::from_str(&json).unwrap_or(Stopped {
                        at: 0,
                        back: Back::default(),
                    })
                }),
            })
        })
}

/// The state of an account that has something to send: its speed and the days
/// it rests are drawn once, and stored before anything depends on them.
pub(super) fn ready(connection: &Connection, rng: &mut dyn Random) -> Result<State> {
    let state = state(connection)?;
    let moved: bool = connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1)")?
        .query_row([MOVED], |row| row.get(0))?;
    if moved && installed(connection)? {
        atomically(connection, || follow(connection))?;
    }
    if state.profile.is_some() && state.seed.is_some() {
        return Ok(state);
    }
    let profile = send_pacing::Profile::draw(&state.settings.pace, rng);
    let seed = RestSeed::draw(rng);
    atomically(connection, || {
        ensure(connection)?;
        connection.execute(
            "UPDATE plugin_pacing SET profile = ?1, seed = ?2",
            params![profile.permille(), seed.bits() as i64],
        )?;
        load(connection)
    })
}

pub(super) fn book(connection: &Connection, now: i64) -> Result<Book> {
    let mut book = Book::default();
    if !installed(connection)? {
        return Ok(book);
    }
    let mut rows = connection.prepare_cached(
        "SELECT at, chat, first FROM plugin_pacing_sends WHERE at > ?1 ORDER BY at, seq",
    )?;
    let mut rows = rows.query([now.saturating_sub(DAY)])?;
    while let Some(row) = rows.next()? {
        book.add(row.get(0)?, row.get_ref(1)?.as_str()?, row.get(2)?);
    }
    Ok(book)
}

/// Whether nobody ever wrote in the chat, here or through the ledger.
pub(super) fn is_new(connection: &Connection, chat: &str) -> Result<bool> {
    let written: bool = connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM messages WHERE chat = ?1)")?
        .query_row([chat], |row| row.get(0))?;
    if written || !installed(connection)? {
        return Ok(!written);
    }
    connection
        .prepare_cached("SELECT NOT EXISTS(SELECT 1 FROM plugin_pacing_sends WHERE chat = ?1)")?
        .query_row([chat], |row| row.get(0))
}

/// A message's preparation, if it has one.
pub(super) fn plan(connection: &Connection, ticket: &str, part: u32) -> Result<Option<Plan>> {
    if !installed(connection)? {
        return Ok(None);
    }
    let json: Option<Option<String>> = connection
        .prepare_cached("SELECT plan FROM plugin_pacing_plans WHERE ticket = ?1 AND part = ?2")?
        .query_row(params![ticket, part], |row| row.get(0))
        .optional()?;
    json.flatten().map(|json| read_plan(&json)).transpose()
}

/// The preparation of the ticket's last message that got this far, none inside
/// when that went without the pace.
pub(super) fn last_plan(connection: &Connection, ticket: &str) -> Result<Option<Option<Plan>>> {
    if !installed(connection)? {
        return Ok(None);
    }
    let json: Option<Option<String>> = connection
        .prepare_cached(
            "SELECT plan FROM plugin_pacing_plans WHERE ticket = ?1 ORDER BY part DESC LIMIT 1",
        )?
        .query_row([ticket], |row| row.get(0))
        .optional()?;
    json.map(|json| json.map(|json| read_plan(&json)).transpose())
        .transpose()
}

fn read_plan(json: &str) -> Result<Plan> {
    serde_json::from_str(json).map_err(|error| {
        Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

/// A received message a preparation reads.
pub(super) struct Received {
    pub id: String,
    pub timestamp: i64,
    pub text: String,
}

/// Texts and captions received in the chat between two moments that no
/// preparation read yet.
pub(super) fn unread(
    connection: &Connection,
    chat: &str,
    window: std::ops::RangeInclusive<i64>,
) -> Result<Vec<Received>> {
    connection
        .prepare_cached(
            "SELECT id, timestamp, text FROM (
                SELECT chat, id, timestamp,
                    CASE WHEN json_valid(content)
                          AND json_extract(content, '$.kind') IN ('text', 'image', 'video', 'document')
                        THEN COALESCE(json_extract(content, '$.text'), json_extract(content, '$.caption'))
                    END AS text
                FROM messages
                WHERE chat = ?1 AND from_me = 0 AND timestamp BETWEEN ?2 AND ?3
             ) m
             WHERE text IS NOT NULL AND NOT EXISTS (
                SELECT 1 FROM plugin_pacing_read r WHERE r.chat = m.chat AND r.id = m.id)
             ORDER BY timestamp, id",
        )?
        .query_map(
            params![
                chat,
                window.start().div_euclid(1000),
                window.end().div_euclid(1000)
            ],
            |row| {
                Ok(Received {
                    id: row.get(0)?,
                    timestamp: row.get(1)?,
                    text: row.get(2)?,
                })
            },
        )?
        .collect()
}

/// Starts a preparation, all or nothing: its plan, and what it read, which none
/// reads again.
pub(super) fn start_plan(
    connection: &Connection,
    (ticket, part, chat): (&str, u32, &str),
    plan: &Plan,
    read: &[Received],
    now: i64,
) -> Result<()> {
    atomically(connection, || {
        connection.execute(
            // Only a try that went without the pace may be there before.
            "INSERT INTO plugin_pacing_plans (ticket, part, plan) VALUES (?1, ?2, ?3)
             ON CONFLICT (ticket, part) DO UPDATE SET open = 1, plan = excluded.plan",
            params![ticket, part, json(plan)],
        )?;
        for message in read {
            connection.execute(
                "INSERT OR IGNORE INTO plugin_pacing_read (chat, id, timestamp) VALUES (?1, ?2, ?3)",
                params![chat, message.id, message.timestamp],
            )?;
        }
        connection.execute(
            "UPDATE plugin_pacing SET high_water = max(high_water, ?1)",
            [now],
        )?;
        Ok(())
    })
}

/// The settings of the account, for its page.
pub fn settings(connection: &Connection) -> Result<Settings> {
    Ok(state(connection)?.settings)
}

/// The user's limits for what plugins send without a click, which the outbox
/// counts. One that cannot be read stops them, so nothing goes past a limit the
/// user set.
pub fn caps(connection: &Connection) -> Result<Caps> {
    if !installed(connection)? {
        return Ok(Caps::default());
    }
    let json: Option<String> = connection
        .prepare_cached("SELECT caps FROM plugin_pacing")?
        .query_row([], |row| row.get(0))?;
    let Some(json) = json else {
        return Ok(Caps::default());
    };
    let read = serde_json::from_str::<(u32, u32, u32, bool)>(&json);
    Ok(read.map_or(
        Caps {
            paused: true,
            ..Caps::default()
        },
        |(sends, sends_to_chat, cold_chats, paused)| Caps {
            sends,
            sends_to_chat,
            cold_chats,
            paused,
        },
    ))
}

pub fn save_caps(connection: &Connection, caps: Caps) -> Result<()> {
    atomically(connection, || write_caps(connection, caps))
}

fn write_caps(connection: &Connection, caps: Caps) -> Result<()> {
    ensure(connection)?;
    let kept = (caps.sends, caps.sends_to_chat, caps.cold_chats, caps.paused);
    connection.execute(
        "UPDATE plugin_pacing SET version = version + 1, caps = ?1",
        [json(&kept)],
    )?;
    Ok(())
}

/// Whether WhatsApp's refusal holds the account's paced sends, and why.
pub fn stopped(connection: &Connection) -> Result<Option<Stopped>> {
    Ok(state(connection)?.stopped)
}

/// Saves the page's draft. `confirmed` is what the user was asked and said yes
/// to; anything else it would ask refuses the whole.
pub fn save(
    connection: &Connection,
    moment: &Moment,
    draft: &Settings,
    confirmed: &[Ask],
) -> Result<Saved> {
    atomically(connection, || {
        let state = state(connection)?;
        let review = state.settings.review(draft);
        if !review.faults.is_empty() || !review.asks.iter().all(|ask| confirmed.contains(ask)) {
            return Ok(Saved::Refused(review));
        }
        ensure(connection)?;
        change(connection, &state, &state.settings.with(draft), moment)?;
        Ok(Saved::Done)
    })
}

/// Takes over the pace the HTTP API kept in this account: its settings, unless
/// the user has some of their own here, its draws, what it sent, what it read,
/// and the preparations of those of its messages that are tickets now, whose
/// ids begin with `http-`. Inside the caller's transaction.
pub fn take_over(connection: &Connection, settings: &Settings) -> Result<()> {
    ensure(connection)?;
    connection.execute(
        "UPDATE plugin_pacing SET settings = ifnull(settings, ?1),
            profile = ifnull(profile, (SELECT CAST(value AS INTEGER) FROM meta
                WHERE key = 'http_api_pacing_profile')),
            seed = ifnull(seed, (SELECT CAST(value AS INTEGER) FROM meta
                WHERE key = 'http_api_pacing_rest_seed')),
            high_water = max(high_water, ifnull((SELECT CAST(value AS INTEGER) FROM meta
                WHERE key = 'http_api_pacing_high_water'), 0)),
            version = version + 1",
        [json(settings)],
    )?;
    if exists(connection, "http_api_sends")? {
        take_sends(connection)?;
    }
    if exists(connection, "http_api_context_seen")? {
        connection.execute_batch(
            "INSERT OR IGNORE INTO plugin_pacing_read (chat, id, timestamp)
             SELECT chat, id, timestamp FROM http_api_context_seen",
        )?;
    }
    if exists(connection, "http_api_plans")? && exists(connection, "plugin_tickets")? {
        take_plans(connection)?;
    }
    Ok(())
}

/// Counts what the HTTP API sent by itself, each once.
pub fn take_sends(connection: &Connection) -> Result<()> {
    ensure(connection)?;
    connection.execute(
        "INSERT INTO plugin_pacing_sends (at, chat, ticket, part, first)
         SELECT at, chat, 'http-' || job, 0, 0 FROM http_api_sends o WHERE NOT EXISTS (
            SELECT 1 FROM plugin_pacing_sends s WHERE s.at = o.at AND s.ticket = 'http-' || o.job)
         ORDER BY at",
        [],
    )?;
    Ok(())
}

/// Lets plugins send at least so much. What the user stopped stays stopped.
/// Inside the caller's transaction.
pub fn raise_caps(connection: &Connection, least: u32) -> Result<()> {
    let mut caps = caps(connection)?;
    for limit in [
        &mut caps.sends,
        &mut caps.sends_to_chat,
        &mut caps.cold_chats,
    ] {
        *limit = (*limit).max(least);
    }
    write_caps(connection, caps)
}

fn take_plans(connection: &Connection) -> Result<()> {
    // Later versions added the checkpoint.
    let checkpoint: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('http_api_plans') WHERE name = 'resumed_at')",
        [],
        |row| row.get(0),
    )?;
    let checkpoint = if checkpoint {
        "ifnull(p.resumed_at, p.started_at), p.done_ms"
    } else {
        "p.started_at, 0"
    };
    let mut plans = connection.prepare(&format!(
        "SELECT t.id, p.started_at, p.ready_at, p.read_ms, p.think_ms, p.reflect_ms, p.typing_ms,
            p.correct_ms, p.media_ms, p.profile, p.variation, p.jitter_ms, p.capped, p.new_chat,
            p.read_words, p.read_messages, {checkpoint},
            EXISTS(SELECT 1 FROM plugin_pacing_sends s WHERE s.ticket = t.id)
         FROM http_api_plans p JOIN plugin_tickets t ON t.id = 'http-' || p.job"
    ))?;
    let mut rows = plans.query([])?;
    while let Some(row) = rows.next()? {
        let count = |at: usize| {
            row.get::<_, i64>(at)
                .map(|value| value.max(0).unsigned_abs())
        };
        let plan = Plan {
            started_at: row.get(1)?,
            ready_at: row.get(2)?,
            components: Components {
                read: count(3)?,
                think: count(4)?,
                reflect: count(5)?,
                typing: count(6)?,
                correct: count(7)?,
                media: count(8)?,
            },
            profile: row.get(9)?,
            variation: row.get(10)?,
            jitter_ms: count(11)?,
            capped: row.get(12)?,
            new_chat: row.get(13)?,
            read_words: count(14)?,
            read_messages: row.get(15)?,
            resumed_at: row.get(16)?,
            done_ms: count(17)?,
        };
        let (ticket, reserved): (String, bool) = (row.get(0)?, row.get(18)?);
        connection.execute(
            "INSERT OR IGNORE INTO plugin_pacing_plans (ticket, part, open, plan)
             VALUES (?1, 0, ?2, ?3)",
            params![ticket, !reserved, json(&plan)],
        )?;
    }
    Ok(())
}

/// Switches the pace of what the HTTP API sends on or off, for this account.
/// Off needs [`Ask::ApiUnpaced`] among what the user `confirmed`, and holds
/// until the user or WhatsApp's refusal turns it on.
pub fn set_api_paced(
    connection: &Connection,
    moment: &Moment,
    paced: bool,
    confirmed: &[Ask],
) -> Result<Saved> {
    atomically(connection, || {
        let state = state(connection)?;
        if state.settings.api_unpaced() != paced {
            return Ok(Saved::Done);
        }
        if !paced && !confirmed.contains(&Ask::ApiUnpaced) {
            return Ok(Saved::Refused(Review {
                asks: vec![Ask::ApiUnpaced],
                ..Review::default()
            }));
        }
        ensure(connection)?;
        change(
            connection,
            &state,
            &state.settings.with_api_paced(paced),
            moment,
        )?;
        Ok(Saved::Done)
    })
}

/// Puts other settings in force. What the preparations did under the old ones
/// stays done.
fn change(connection: &Connection, state: &State, next: &Settings, moment: &Moment) -> Result<()> {
    let now = moment.wall.max(state.high_water);
    if let Some(seed) = state.seed
        && *next != state.settings
    {
        let pacer = state.settings.pacer(Rules::Whole, &moment.zone);
        let plans: Vec<(String, u32, String)> = connection
            .prepare("SELECT ticket, part, plan FROM plugin_pacing_plans WHERE open = 1")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_>>()?;
        for (ticket, part, plan) in plans {
            let plan = read_plan(&plan)?;
            let checkpoint = pacer.checkpoint(&plan, now, seed);
            if checkpoint != plan {
                connection.execute(
                    "UPDATE plugin_pacing_plans SET plan = ?3 WHERE ticket = ?1 AND part = ?2",
                    params![ticket, part, json(&checkpoint)],
                )?;
            }
        }
    }
    connection.execute(
        "UPDATE plugin_pacing SET version = version + 1, settings = ?1, high_water = ?2",
        params![json(next), now],
    )?;
    Ok(())
}

/// WhatsApp refused a send for its rate, the user's own too. In the transaction
/// that writes how that send ended, so that no restart forgets it: every paced
/// send waits for [`start_again`], and what is riskier than recommended goes
/// back. The caller ends the batches that go without the pace.
pub fn refused(connection: &Connection, moment: &Moment) -> Result<()> {
    joined(connection)?;
    if !installed(connection)? {
        return Ok(());
    }
    let state = load(connection)?;
    let (next, back) = state.settings.stepped_back();
    change(connection, &state, &next, moment)?;
    // The refusal that stopped them is the one the page tells of.
    let stopped = Stopped {
        at: moment.wall,
        back,
    };
    connection.execute(
        "UPDATE plugin_pacing SET stopped = ifnull(stopped, ?1)",
        [json(&stopped)],
    )?;
    Ok(())
}

/// The user lets the paced sends go on. The settings stay as they are.
pub fn start_again(connection: &Connection) -> Result<()> {
    if installed(connection)? {
        connection.execute(
            "UPDATE plugin_pacing SET version = version + 1, stopped = NULL",
            [],
        )?;
    }
    Ok(())
}

/// The user sent something without the pace: the next paced send waits the
/// interval from now on, and no quota counts it. In the transaction that stores
/// the message, or in one of its own.
pub fn own(connection: &Connection, at: i64) -> Result<()> {
    // Before the first paced send there is nothing to push.
    if installed(connection)? {
        connection.execute(
            "UPDATE plugin_pacing SET version = version + 1, own_at = max(ifnull(own_at, ?1), ?1)",
            [at],
        )?;
    }
    Ok(())
}

/// When a send that surely did not leave is tried again after its try number
/// `attempts`, or none when that was the last. Not for WhatsApp's refusal for
/// its rate: that is [`refused`], and nothing is tried.
pub fn retry_at(connection: &Connection, moment: &Moment, attempts: u32) -> Result<Option<i64>> {
    let state = state(connection)?;
    let pacer = state.settings.pacer(Rules::Whole, &moment.zone);
    Ok(pacer.retry_at(attempts, moment.wall.max(state.high_water)))
}
