//! The messages other programs had queued. What was accepted and did not leave
//! goes on as a send of the plugin's, with its id as the token, its place, its
//! tries and its preparation. What may have left never goes again, and what
//! ended says how. A program that asks again with the key it used hears of the
//! same message.
//!
//! It is one transaction for each account, and a mark in it says that it was
//! done: nothing goes twice, and nothing is lost in silence, wherever Parlo
//! ends. Files are there before it. The old rows and files stay, but an older
//! Parlo that is started again reads what went on as cancelled, or it would go
//! from both.

use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension as _, Result, params};
use send_pacing::{Days, Hours};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::archive::{self, atomically, canonical, exists, step};
use crate::plugins::install::disk::patiently;
use crate::plugins::outbox::{self, Ask, Old};
use crate::plugins::pacing;
use crate::plugins::types::{
    Arg, CancelledBy, ChatRef, Error, Label, MessageRef, PartContent, PartState, PartStatus,
    SendTicket, TicketState, code,
};

pub(crate) const PLUGIN: &str = "parlo.http-api";
pub(crate) const ITEM: &str = "http-api.jobs";
pub(super) const TABLE: &str = "http_api_jobs";
/// What the pace kept beside them.
const OTHERS: [&str; 3] = ["http_api_plans", "http_api_sends", "http_api_context_seen"];
/// The folder of their files, beside the archive.
const FILES: &str = "http-api";
/// In `meta`: the place in the old line up to which the account's jobs were
/// taken over. An older Parlo may queue more behind it.
const TAKEN: &str = "parlo_legacy_jobs_taken";
/// A program can ask for a message this long, and nothing older leaves.
const KEPT: i64 = 7 * DAY;
/// What was sent in a day counts for the next.
const DAY: i64 = 24 * 60 * 60 * 1000;

pub(super) fn job(account: &str, row: &rusqlite::Row<'_>) -> Result<Value> {
    let mut job = json!({
        "account": account,
        "chat": row.get::<_, String>(1)?,
        "id": row.get::<_, String>(2)?,
        "type": row.get::<_, String>(3)?,
        "created-at": row.get::<_, i64>(5)?,
    });
    if let Some(key) = row.get::<_, Option<String>>(4)? {
        job["key"] = key.into();
    }
    Ok(job)
}

/// Whether a chat is in the archive: a job may be to somebody who never had one.
pub(super) fn is_known(connection: &Connection, chat: &str) -> Result<bool> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM chats WHERE id = ?1)")?
        .query_row([chat], |row| row.get(0))
}

fn taken(connection: &Connection) -> Result<Option<i64>> {
    connection
        .prepare_cached("SELECT CAST(value AS INTEGER) FROM meta WHERE key = ?1")?
        .query_row([TAKEN], |row| row.get(0))
        .optional()
}

/// What waits in an account, for the user to read before they allow it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Waiting {
    /// Once it is allowed they are sent.
    pub go: usize,
    /// To chats the phone locked.
    pub locked: usize,
    /// For too long.
    pub old: usize,
}

pub(crate) fn waiting(connection: &Connection, now: i64) -> Result<Waiting> {
    let mut waiting = Waiting::default();
    if !exists(connection, TABLE)? {
        return Ok(waiting);
    }
    for job in read(connection, taken(connection)?, now)?.0 {
        match job.fate {
            Fate::Waits if job.is_locked => waiting.locked += 1,
            Fate::Waits => waiting.go += 1,
            Fate::Old => waiting.old += 1,
            _ => {}
        }
    }
    Ok(waiting)
}

/// That in words.
pub(crate) fn told(waiting: Waiting, unread: bool) -> Vec<Label> {
    let counted = |count: usize, one: &str, more: &str| match count {
        0 => None,
        1 => Some(one.into()),
        _ => Some(Label::Key {
            key: more.to_owned(),
            args: [("count".to_owned(), Arg::Text(count.to_string()))].into(),
        }),
    };
    let lines = [
        counted(
            waiting.go,
            "1 message that another program queued still waits. Once you allow this it is sent, at the plugin's pace.",
            "{count} messages that other programs queued still wait. Once you allow this they are sent, at the plugin's pace.",
        ),
        unread.then(|| {
            "What waits in an account could not be counted, because it is not open. It is sent too.".into()
        }),
        counted(
            waiting.locked,
            "1 message waits for a chat you locked on the phone, and is not sent.",
            "{count} messages wait for chats you locked on the phone, and are not sent.",
        ),
        counted(
            waiting.old,
            "1 message waited for more than seven days, and is not sent.",
            "{count} messages waited for more than seven days, and are not sent.",
        ),
    ];
    lines.into_iter().flatten().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    /// It did not leave.
    Waits,
    /// The same, for more than [`KEPT`].
    Old,
    /// Its chat was cleared since.
    Cleared,
    Sent,
    Cancelled,
    Failed {
        retryable: bool,
    },
    /// It may have left.
    Unknown,
}

#[derive(Clone)]
struct Job {
    id: String,
    chat: String,
    kind: String,
    body: Option<String>,
    file: Option<PathBuf>,
    name: Option<String>,
    mime: Option<String>,
    attempts: u32,
    retry_at: Option<i64>,
    message: Option<String>,
    why: Option<String>,
    created_at: i64,
    updated_at: i64,
    /// Which its client gave, so that the same request again is the same job.
    key: Option<String>,
    fate: Fate,
    is_known: bool,
    is_locked: bool,
}

/// Every job after that place, in its order, and the places of those that do
/// not read.
fn read(connection: &Connection, after: Option<i64>, now: i64) -> Result<(Vec<Job>, Vec<i64>)> {
    // Later versions of the feature added it.
    let failure = if has(connection, TABLE, "failure")? {
        "t.failure"
    } else {
        "NULL"
    };
    let query = format!(
        "SELECT t.id, {chat}, t.kind, t.body, t.file, t.file_name, t.mime, t.attempts, t.retry_at,
            t.message_id, t.error, t.created_at, t.updated_at, t.state, {failure},
            (SELECT locked FROM chats c WHERE c.id = {chat}),
            (SELECT through FROM chat_removals r WHERE r.chat = {chat}), t.seq, t.idempotency_key
         FROM {TABLE} t WHERE t.seq > ?1 ORDER BY t.seq",
        chat = canonical("t.chat")
    );
    let mut statement = connection.prepare(&query)?;
    let mut rows = statement.query([after.unwrap_or(0)])?;
    let (mut jobs, mut broken) = (Vec::new(), Vec::new());
    while let Some(row) = rows.next()? {
        match read_one(connection, row, now) {
            Ok(job) => jobs.push(job),
            Err(rusqlite::Error::InvalidColumnType(..)) => broken.push(row.get(17)?),
            Err(error) => return Err(error),
        }
    }
    Ok((jobs, broken))
}

fn read_one(connection: &Connection, row: &rusqlite::Row<'_>, now: i64) -> Result<Job> {
    let (state, failure): (String, Option<String>) = (row.get(13)?, row.get(14)?);
    let locked: Option<bool> = row.get(15)?;
    let cleared: Option<i64> = row.get(16)?;
    let mut job = Job {
        id: row.get(0)?,
        chat: row.get(1)?,
        kind: row.get(2)?,
        body: row.get(3)?,
        file: row.get::<_, Option<String>>(4)?.map(PathBuf::from),
        name: row.get(5)?,
        mime: row.get(6)?,
        attempts: row.get(7)?,
        retry_at: row.get(8)?,
        message: row.get(9)?,
        why: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        key: row.get(18)?,
        fate: Fate::Unknown,
        is_known: locked.is_some(),
        is_locked: locked == Some(true),
    };
    // What the archive says of the message a try made.
    let made = match &job.message {
        Some(message) => outbox::made_row(connection, &job.chat, message)?,
        None => outbox::MadeRow::None,
    };
    job.fate = match (state.as_str(), made) {
        ("sent", _) | ("queued" | "sending", outbox::MadeRow::Sent) => Fate::Sent,
        ("cancelled", _) => Fate::Cancelled,
        ("failed", _) => match failure.as_deref() {
            Some("outcome_unknown") => Fate::Unknown,
            failure => Fate::Failed {
                retryable: failure == Some("retries_exhausted"),
            },
        },
        // It was queued again only after an error that says that nothing left.
        // The message it made then failed; one that still waits for its answer
        // says something else.
        ("queued", outbox::MadeRow::Waits) => Fate::Unknown,
        ("queued", _) if cleared.is_some_and(|through| through >= job.created_at / 1000) => {
            Fate::Cleared
        }
        ("queued", _) if job.created_at <= now - KEPT => Fate::Old,
        ("queued", _) => Fate::Waits,
        _ => Fate::Unknown,
    };
    Ok(job)
}

fn has(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
        [table, column],
        |row| row.get(0),
    )
}

/// What the user said, and where their files go.
pub(crate) struct Terms<'a> {
    /// Sends nothing of what waits.
    pub drop_waiting: bool,
    /// The plugin took over before, and an older Parlo was used since.
    pub late: bool,
    /// Whether the plugin may send to this chat of the account.
    pub covers: &'a dyn Fn(&str) -> bool,
    /// Where the files of the plugins' sends are.
    pub sends: &'a Path,
    /// Up to where the user ended what the plugin had waiting, which these jobs
    /// come after.
    pub ended: i64,
    pub now: i64,
}

/// Takes over the jobs of the account that came since the last time, and with the
/// first ones its pace. Answers whether some wait now.
pub(crate) fn take_over(connection: &Connection, app: &Value, terms: &Terms<'_>) -> Result<bool> {
    let after = taken(connection)?;
    let mut last = after.unwrap_or(0);
    let mut unread = Vec::new();
    // The user was told of what waited then, and not of what came since.
    let terms = &Terms {
        drop_waiting: terms.drop_waiting && after.is_none() && !terms.late,
        ..*terms
    };
    let has_jobs = exists(connection, TABLE)?;
    let jobs = if has_jobs {
        last = connection.query_row(
            &format!("SELECT max(ifnull(max(seq), 0), ?1) FROM {TABLE}"),
            [last],
            |row| row.get(0),
        )?;
        let (jobs, broken) = read(connection, after, terms.now)?;
        if !broken.is_empty() {
            log::warn!(
                "{} messages queued by other programs cannot be read and stay",
                broken.len()
            );
        }
        unread = broken;
        jobs
    } else {
        Vec::new()
    };
    if after == Some(last) {
        return Ok(false);
    }
    // Whole files, so before the transaction.
    let jobs: Vec<(Job, Next)> = jobs
        .into_iter()
        .map(|job| {
            let next = step(|| {
                // Nothing is settled then, and the next start tries again.
                next(&job, terms)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
            })?;
            Ok((job, next))
        })
        .collect::<Result<_>>()?;
    let mut changes = false;
    let pace: Option<send_pacing::Config> = app
        .get("http_api_pacing")
        .and_then(|pace| serde_json::from_value(pace.clone()).ok());
    atomically(connection, || {
        if !jobs.is_empty() {
            outbox::ensure_tables(connection)?;
        }
        for (job, next) in jobs {
            let next = match twin(connection, &job)? {
                Some(twin) => {
                    changes |= matches!(twin.stands, Stands::Waits { .. });
                    once(connection, twin, &job, next, terms.now)?
                }
                None => next,
            };
            match next {
                Next::Goes(what, size) => {
                    changes = true;
                    let old = Old {
                        id: ticket(&job.id),
                        plugin: PLUGIN,
                        token: job.id,
                        chat: job.chat,
                        ask: (!job.is_known).then_some(Ask::Unknown),
                        what,
                        size,
                        attempts: job.attempts,
                        retry_at: job.retry_at,
                        message: job.message,
                        created_at: job.created_at,
                        ended: terms.ended,
                    };
                    outbox::take_over(connection, old, terms.now)?;
                }
                Next::Ends(state, by, error) => {
                    let ticket = ticket(&job.id);
                    end(connection, job, ticket, state, by, error, terms.now)?;
                }
            }
        }
        // What comes later is messages: the user was told of a pace and of limits
        // for the accounts there were then.
        let has_sends = exists(connection, OTHERS[1])?;
        if terms.late && has_sends {
            pacing::take_sends(connection)?;
        } else if !terms.late && (pace.is_some() || has_sends) {
            let settings = pacing::Settings::adopted(pace.unwrap_or_default());
            pacing::take_over(connection, &settings)?;
            // It had no such limits, so they would hold what it sent before.
            if after.is_none() && app["http_api"] == true {
                pacing::raise_caps(connection, settings.pace.per_day)?;
            }
        }
        // The plugin files the keys of what came since too.
        archive::offer_again(connection, PLUGIN)?;
        if has_jobs {
            connection.execute(
                &format!(
                    "UPDATE {TABLE} SET state = 'cancelled', retry_at = NULL, updated_at = ?1
                     WHERE state = 'queued' AND seq <= ?2
                        AND seq NOT IN (SELECT value FROM json_each(?3))"
                ),
                params![terms.now, last, json!(unread).to_string()],
            )?;
        }
        connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![TAKEN, last.to_string()],
        )?;
        Ok(())
    })?;
    Ok(changes)
}

/// The job that has the same key here already, which its client gave this Parlo
/// before or after the older one: it is the same message.
struct Twin {
    job: String,
    stands: Stands,
}

enum Stands {
    /// It did not leave. Without a ticket the plugin was not done with it.
    Waits { ticket: Option<String> },
    /// It did, or may have.
    Left,
    /// It ended, and did not leave.
    Over,
}

fn twin(connection: &Connection, job: &Job) -> Result<Option<Twin>> {
    let Some(key) = &job.key else {
        return Ok(None);
    };
    if !exists(connection, "plugin_records")? {
        return Ok(None);
    }
    let record = |key: String| -> Result<Option<Value>> {
        let value: Option<String> = connection
            .prepare_cached(
                "SELECT value FROM plugin_records WHERE plugin = ?1 AND key = ?2
                    AND chat = '' AND message = '' AND ticket = '' AND call = ''",
            )?
            .query_row([PLUGIN, &key], |row| row.get(0))
            .optional()?;
        Ok(value.and_then(|value| serde_json::from_str(&value).ok()))
    };
    // As the plugin writes them: the key of a record has no NUL.
    let key = key.replace('\u{1}', "\u{1}1").replace('\0', "\u{1}0");
    let Some(Value::String(twin)) = record(format!("key/{key}"))? else {
        return Ok(None);
    };
    if twin == job.id {
        return Ok(None);
    }
    let stands = match outbox::stands(connection, PLUGIN, &twin)? {
        Some(outbox::Stands::Waits(ticket)) => Stands::Waits {
            ticket: Some(ticket),
        },
        Some(outbox::Stands::Left) => Stands::Left,
        Some(outbox::Stands::Over) => Stands::Over,
        None => match record(format!("job/{twin}"))? {
            Some(record) if record["unsent"].is_object() => Stands::Waits { ticket: None },
            // Longer ago than a key counts.
            _ => return Ok(None),
        },
    };
    Ok(Some(Twin { job: twin, stands }))
}

/// What becomes of a job whose message another job has too: it leaves once, or
/// not again, and both say so.
fn once(connection: &Connection, twin: Twin, job: &Job, next: Next, now: i64) -> Result<Next> {
    let again = Next::Ends(PartState::Cancelled, Some(CancelledBy::Plugin), None);
    Ok(match (twin.stands, next) {
        (Stands::Waits { .. } | Stands::Left, Next::Goes(..)) => again,
        (Stands::Waits { ticket }, next @ Next::Ends(state, ..))
            if matches!(job.fate, Fate::Sent | Fate::Unknown) =>
        {
            let ended = ticket.unwrap_or_else(|| self::ticket(&twin.job));
            outbox::forget(connection, &ended)?;
            let of_twin = Job {
                id: twin.job,
                updated_at: now,
                ..job.clone()
            };
            end(connection, of_twin, ended, state, None, None, now)?;
            next
        }
        (_, next) => next,
    })
}

/// What the HTTP API sent in the last day counts for the pace, whichever plugin
/// sends next: one that was allowed before it, or after an older Parlo was used
/// again.
pub(super) fn count_sent(connection: &Connection) -> Result<()> {
    if !exists(connection, OTHERS[1])? {
        return Ok(());
    }
    let since = jiff::Timestamp::now().as_millisecond() - DAY;
    let query = "SELECT EXISTS(SELECT 1 FROM http_api_sends WHERE at > ?1)";
    if connection.query_row(query, [since], |row| row.get(0))? {
        atomically(connection, || pacing::take_sends(connection))?;
    }
    Ok(())
}

/// What changes in when and how much it sends, for the user to read before they
/// allow it.
pub(super) fn told_pace(app: &Value) -> Vec<Label> {
    let pace = app.get("http_api_pacing").cloned();
    let Some(pace) = pace.and_then(|pace| serde_json::from_value::<send_pacing::Config>(pace).ok())
    else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let now = pacing::Settings::adopted(pace.clone()).pace;
    let limits = outbox::Caps::default();
    if now.per_day
        > limits
            .sends
            .min(limits.sends_to_chat)
            .min(limits.cold_chats)
    {
        lines.push(Label::Key {
            key: "It may send {count} messages a day, also to one chat or to new people, as before. For that the limits of what all plugins send are raised to as many.".to_owned(),
            args: [("count".to_owned(), Arg::Text(now.per_day.to_string()))].into(),
        });
    }
    if pace.rest && pace.sleep {
        let day = |days| (pace.hours(days), now.hours(days));
        let days = [Days::Weekdays, Days::Saturday, Days::Sunday].map(day);
        let usual = send_pacing::Config::default().hours(Days::Weekdays);
        if days.iter().any(|(before, now)| before != now) {
            lines.push("It no longer sends at any hour: where it did, it sends from 08:00 to 22:00, since it slept at night anyway. You can change the hours in the plugin's settings.".into());
        }
        let own = |hours: &Hours| !matches!(hours, Hours::Closed) && *hours != usual;
        if days
            .iter()
            .any(|(before, now)| before == now && own(before))
        {
            lines.push("It sends in all of the hours you set for it. The night's sleep it also kept is gone.".into());
        }
    }
    lines
}

/// The id of the ticket a job becomes. None that Parlo makes looks like it.
fn ticket(job: &str) -> String {
    format!("http-{job}")
}

enum Next {
    Goes(PartContent, u64),
    Ends(PartState, Option<CancelledBy>, Option<Error>),
}

/// An error is one of the folder of sends, which has nothing to do with the
/// job.
fn next(job: &Job, terms: &Terms<'_>) -> io::Result<Next> {
    let failed = |why: &str| Some(Error::new(code::REFUSED, why));
    let cancelled = Next::Ends(PartState::Cancelled, Some(CancelledBy::User), None);
    Ok(match job.fate {
        Fate::Sent => Next::Ends(PartState::Sent, None, None),
        Fate::Unknown | Fate::Old => Next::Ends(PartState::Unknown, None, None),
        Fate::Cancelled => Next::Ends(PartState::Cancelled, Some(CancelledBy::Plugin), None),
        Fate::Failed { retryable } => {
            let why = job.why.as_deref().unwrap_or("It was not sent.");
            let why = Error::new(code::FAILED, why);
            let why = if retryable { why.retryable() } else { why };
            Next::Ends(PartState::Failed, None, Some(why))
        }
        Fate::Cleared => cancelled,
        Fate::Waits if terms.drop_waiting => cancelled,
        // As a number that is not on WhatsApp: the plugin is not told that the
        // phone locked it.
        Fate::Waits if job.is_locked => Next::Ends(
            PartState::Failed,
            None,
            Some(Error::new(
                code::NOT_ON_WHATSAPP,
                "This number is not on WhatsApp.",
            )),
        ),
        Fate::Waits if !(terms.covers)(&job.chat) => {
            let why = "The plugin may not use this chat.";
            Next::Ends(PartState::Failed, None, failed(why))
        }
        Fate::Waits => match content(job, terms.sends)? {
            Some((what, size)) => Next::Goes(what, size),
            None => {
                let why = "The uploaded file is gone.";
                Next::Ends(PartState::Failed, None, failed(why))
            }
        },
    })
}

/// What a job says, with its file where the plugins' sends have theirs. None
/// without a file it needs.
fn content(job: &Job, sends: &Path) -> io::Result<Option<(PartContent, u64)>> {
    if job.kind == "text" {
        let text = job.body.clone().unwrap_or_default();
        return Ok(Some((PartContent::Text { text }, 0)));
    }
    let read = job.file.as_deref().map(named);
    let (blob, size) = match (&job.file, read) {
        (Some(file), Some(Ok((blob, size)))) => {
            stage(file, &blob, sends)?;
            (blob, size)
        }
        (_, error) => {
            let kind = error.and_then(Result::err).map(|error| error.kind());
            log::warn!("a queued file cannot be read: {kind:?}");
            return Ok(None);
        }
    };
    let (mime, caption) = (job.mime.clone(), job.body.clone());
    let what = match job.kind.as_str() {
        "image" => PartContent::Image {
            blob,
            mime,
            caption,
        },
        "video" => PartContent::Video {
            blob,
            mime,
            caption,
            gif: false,
        },
        "audio" | "voice" => PartContent::Audio {
            blob,
            mime,
            name: job.name.clone(),
            voice: job.kind == "voice",
            seconds: None,
            waveform: Vec::new(),
        },
        _ => return Ok(None),
    };
    Ok(Some((what, size)))
}

/// The SHA-256 of what is in a file, and its size.
fn named(file: &Path) -> io::Result<(String, u64)> {
    let mut from = patiently(|| std::fs::File::open(file))?;
    let (mut hash, mut size) = (Sha256::new(), 0);
    let mut piece = vec![0; 256 << 10];
    loop {
        let read = from.read(&mut piece)?;
        if read == 0 {
            break;
        }
        hash.update(&piece[..read]);
        size += read as u64;
    }
    let name: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((name, size))
}

/// Puts a file where the sends' files are, under that name.
fn stage(file: &Path, name: &str, sends: &Path) -> io::Result<()> {
    std::fs::create_dir_all(sends)?;
    let to = sends.join(name);
    if !to.is_file() {
        // Whole or not there at all, whenever this is cut.
        let half = sends.join(format!("{name}.part"));
        patiently(|| std::fs::copy(file, &half))?;
        let whole = std::fs::File::options().write(true).open(&half)?;
        whole.sync_all()?;
        drop(whole);
        patiently(|| std::fs::rename(&half, &to))?;
    }
    Ok(())
}

fn end(
    connection: &Connection,
    job: Job,
    ticket: String,
    state: PartState,
    by: Option<CancelledBy>,
    error: Option<Error>,
    now: i64,
) -> Result<()> {
    // A program can ask for it as long as after any end. What waited until now
    // ends now.
    let was_over = matches!(
        job.fate,
        Fate::Sent | Fate::Cancelled | Fate::Failed { .. } | Fate::Unknown
    );
    let ended_at = if was_over { job.updated_at } else { now };
    let answer = SendTicket {
        ticket,
        client_token: job.id,
        state: TicketState::Ended,
        created_at: job.created_at,
        updated_at: ended_at,
        parts: vec![PartStatus {
            state,
            message: job.message.map(|id| MessageRef {
                account: String::new(),
                chat: job.chat.clone(),
                id,
            }),
            error,
            by,
        }],
        chat: ChatRef {
            account: String::new(),
            chat: job.chat,
        },
        attempts: job.attempts,
        retry_at: None,
        pace: None,
    };
    connection
        .execute(
            "INSERT INTO plugin_ticket_ends (id, plugin, token, ended_at, answer)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![
                answer.ticket,
                PLUGIN,
                answer.client_token,
                ended_at,
                serde_json::to_string(&answer).unwrap_or_default(),
            ],
        )
        .map(drop)
}

/// The account was unlinked: what was queued for that number is for no other.
pub(super) fn forget(connection: &Connection) -> Result<()> {
    for table in OTHERS.into_iter().chain([TABLE]) {
        if exists(connection, table)? {
            connection.execute(&format!("DELETE FROM main.\"{table}\""), [])?;
        }
    }
    let state = connection.path().map(Path::new).and_then(Path::parent);
    if let Some(state) = state.filter(|state| !state.as_os_str().is_empty())
        && let Err(error) = std::fs::remove_dir_all(state.join(FILES))
        && error.kind() != io::ErrorKind::NotFound
    {
        log::warn!("the files of queued messages stay: {:?}", error.kind());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
