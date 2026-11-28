//! What the HTTP API's pacing ([`send_pacing`]) keeps per account: each
//! job's preparation plan (with the work it had done when the settings last
//! changed under it), the account's sends (reservations), which received
//! messages a preparation has already read, and the seed of its rest days.
//! All additive: an archive from before has none of it and reads as an
//! empty history.

use rusqlite::Connection;
use send_pacing::{Components, Plan};

use super::{Archive, Batch, OptionalExtension, Result, params};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS http_api_plans (
    job TEXT PRIMARY KEY,
    model_version INTEGER NOT NULL,
    started_at INTEGER NOT NULL,
    ready_at INTEGER NOT NULL,
    read_ms INTEGER NOT NULL,
    think_ms INTEGER NOT NULL,
    reflect_ms INTEGER NOT NULL,
    typing_ms INTEGER NOT NULL,
    correct_ms INTEGER NOT NULL,
    media_ms INTEGER NOT NULL,
    profile INTEGER NOT NULL,
    variation INTEGER NOT NULL,
    jitter_ms INTEGER NOT NULL,
    capped INTEGER NOT NULL,
    new_chat INTEGER NOT NULL,
    read_words INTEGER NOT NULL,
    read_messages INTEGER NOT NULL,
    resumed_at INTEGER,
    done_ms INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS http_api_sends (
    at INTEGER NOT NULL,
    chat TEXT NOT NULL,
    job TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS http_api_sends_by_time ON http_api_sends (at);
CREATE INDEX IF NOT EXISTS http_api_sends_by_chat ON http_api_sends (chat, at);
CREATE TABLE IF NOT EXISTS http_api_context_seen (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    PRIMARY KEY (chat, id)
);
";

/// The plans' model: a stored plan was made by these formulas. 2: its
/// preparation stops while the account rests, and resumes from a checkpoint.
const MODEL_VERSION: i64 = 2;
/// The account's speed factor, drawn once.
const PROFILE: &str = "http_api_pacing_profile";
/// The seed of the account's rest days, drawn once.
const REST_SEED: &str = "http_api_pacing_rest_seed";
/// The scheduler clock's high-water mark, in milliseconds.
const HIGH_WATER: &str = "http_api_pacing_high_water";
/// Sends count in the daily quota for this long, and no longer.
pub const SENDS_KEPT_MS: i64 = 24 * 60 * 60 * 1000;
/// The longest `context_max_age_s` allowed: a read message older than
/// this can never be in a window again.
const SEEN_KEPT_S: i64 = 604_800;

const PLAN_COLUMNS: &str = "started_at, ready_at, read_ms, think_ms, reflect_ms, typing_ms, \
     correct_ms, media_ms, profile, variation, jitter_ms, capped, new_chat, read_words, \
     read_messages, resumed_at, done_ms";

/// Creates the tables, adds `failure` to an older `http_api_jobs` and the
/// checkpoint to older plans (read as none: from the start, nothing done).
pub(super) fn migrate(connection: &Connection) -> Result<()> {
    connection.execute_batch(SCHEMA)?;
    let columns = |table: &str| -> Result<Vec<String>> {
        connection
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect()
    };
    if !columns("http_api_jobs")?
        .iter()
        .any(|name| name == "failure")
    {
        connection.execute_batch("ALTER TABLE http_api_jobs ADD COLUMN failure TEXT")?;
    }
    if !columns("http_api_plans")?
        .iter()
        .any(|name| name == "resumed_at")
    {
        connection.execute_batch(
            "ALTER TABLE http_api_plans ADD COLUMN resumed_at INTEGER;
             ALTER TABLE http_api_plans ADD COLUMN done_ms INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

/// A received message a preparation reads: its key and text.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMessage {
    pub id: String,
    /// Seconds, as `messages.timestamp`.
    pub timestamp: i64,
    pub text: String,
}

fn plan_from_row(row: &rusqlite::Row) -> Result<Plan> {
    let unsigned = |index| row.get::<_, i64>(index).map(|value| value.max(0) as u64);
    let started_at = row.get(0)?;
    Ok(Plan {
        started_at,
        ready_at: row.get(1)?,
        components: Components {
            read: unsigned(2)?,
            think: unsigned(3)?,
            reflect: unsigned(4)?,
            typing: unsigned(5)?,
            correct: unsigned(6)?,
            media: unsigned(7)?,
        },
        profile: row.get(8)?,
        variation: row.get(9)?,
        jitter_ms: unsigned(10)?,
        capped: row.get(11)?,
        new_chat: row.get(12)?,
        read_words: unsigned(13)?,
        read_messages: row.get(14)?,
        resumed_at: row.get::<_, Option<i64>>(15)?.unwrap_or(started_at),
        done_ms: unsigned(16)?,
    })
}

/// A duration as SQLite stores it.
fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Archive {
    /// The plan made when the job started preparing, if it has.
    pub fn http_plan(&self, job: &str) -> Result<Option<Plan>> {
        self.connection
            .query_row(
                &format!("SELECT {PLAN_COLUMNS} FROM http_api_plans WHERE job = ?1"),
                params![job],
                plan_from_row,
            )
            .optional()
    }

    /// The account's sends since `since` (exclusive), oldest first.
    pub fn http_sends_since(&self, since: i64) -> Result<Vec<i64>> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT at FROM http_api_sends WHERE at > ?1 ORDER BY at")?;
        let rows = statement.query_map(params![since], |row| row.get(0))?;
        rows.collect()
    }

    /// The latest send to `chat`.
    pub fn http_last_send_in(&self, chat: &str) -> Result<Option<i64>> {
        self.connection.query_row(
            "SELECT MAX(at) FROM http_api_sends WHERE chat = ?1",
            params![chat],
            |row| row.get(0),
        )
    }

    /// Whether `chat` has no history at all: no archived message and no
    /// send.
    pub fn http_chat_is_new(&self, chat: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM messages WHERE chat = ?1)
                AND NOT EXISTS (SELECT 1 FROM http_api_sends WHERE chat = ?1)",
            params![chat],
            |row| row.get(0),
        )
    }

    /// Received texts and captions in `chat` from `from` to `to` (seconds,
    /// inclusive) that no preparation has read yet.
    pub fn http_unseen_context(
        &self,
        chat: &str,
        from: i64,
        to: i64,
    ) -> Result<Vec<ContextMessage>> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, timestamp, text FROM (
                SELECT chat, id, timestamp,
                    CASE WHEN json_valid(content)
                          AND json_extract(content, '$.kind') IN ('text', 'image', 'video', 'document')
                        THEN COALESCE(json_extract(content, '$.text'), json_extract(content, '$.caption'))
                    END AS text
                FROM messages
                WHERE chat = ?1 AND from_me = 0 AND timestamp BETWEEN ?2 AND ?3
             ) m
             WHERE text IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM http_api_context_seen s
                               WHERE s.chat = m.chat AND s.id = m.id)
             ORDER BY timestamp, id",
        )?;
        let rows = statement.query_map(params![chat, from, to], |row| {
            Ok(ContextMessage {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                text: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    /// Starts a job's preparation, all or nothing: its plan, the received
    /// messages it read (never read again), the account's profile when it
    /// was just drawn, and the clock's mark.
    pub fn start_http_plan(
        &self,
        job: &str,
        chat: &str,
        plan: &Plan,
        read: &[ContextMessage],
        new_profile: Option<u32>,
        high_water: i64,
    ) -> Result<()> {
        let batch = Batch::begin(&self.connection)?;
        let c = &plan.components;
        batch.execute(
            &format!(
                "INSERT INTO http_api_plans (job, model_version, {PLAN_COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)"
            ),
            params![
                job,
                MODEL_VERSION,
                plan.started_at,
                plan.ready_at,
                signed(c.read),
                signed(c.think),
                signed(c.reflect),
                signed(c.typing),
                signed(c.correct),
                signed(c.media),
                plan.profile,
                plan.variation,
                signed(plan.jitter_ms),
                plan.capped,
                plan.new_chat,
                signed(plan.read_words),
                plan.read_messages,
                plan.resumed_at,
                signed(plan.done_ms),
            ],
        )?;
        for message in read {
            batch.execute(
                "INSERT OR IGNORE INTO http_api_context_seen (chat, id, timestamp)
                 VALUES (?1, ?2, ?3)",
                params![chat, message.id, message.timestamp],
            )?;
        }
        if let Some(profile) = new_profile {
            self.set_meta(PROFILE, &profile.to_string())?;
        }
        self.set_meta(HIGH_WATER, &high_water.to_string())?;
        batch.commit()
    }

    /// Reserves a send for the queued job at `at`, all or nothing: the send
    /// is recorded, the job becomes `sending` with one more attempt, and the
    /// clock's mark is stored. False, with nothing written, when the job is
    /// no longer queued.
    pub fn reserve_http_send(&self, job: &str, chat: &str, at: i64) -> Result<bool> {
        let batch = Batch::begin(&self.connection)?;
        let changed = batch.execute(
            "UPDATE http_api_jobs
             SET state = 'sending', attempts = attempts + 1, retry_at = NULL, updated_at = ?2
             WHERE id = ?1 AND state = 'queued'",
            params![job, at],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        batch.execute(
            "INSERT INTO http_api_sends (at, chat, job) VALUES (?1, ?2, ?3)",
            params![at, chat, job],
        )?;
        self.set_meta(HIGH_WATER, &at.to_string())?;
        batch.commit()?;
        Ok(true)
    }

    /// The account's speed factor, once drawn.
    pub fn http_pacing_profile(&self) -> Result<Option<u32>> {
        Ok(self.meta(PROFILE)?.and_then(|value| value.parse().ok()))
    }

    /// The scheduler clock's high-water mark; 0 before any.
    pub fn http_pacing_high_water(&self) -> Result<i64> {
        Ok(self
            .meta(HIGH_WATER)?
            .and_then(|value| value.parse().ok())
            .unwrap_or(0))
    }

    /// The seed of the account's rest days, once drawn.
    pub fn http_rest_seed(&self) -> Result<Option<u64>> {
        Ok(self.meta(REST_SEED)?.and_then(|value| value.parse().ok()))
    }

    /// Stores the seed of the account's rest days, drawn once.
    pub fn set_http_rest_seed(&self, seed: u64) -> Result<()> {
        self.set_meta(REST_SEED, &seed.to_string())
    }

    /// Stores a preparation's checkpoint ([`send_pacing::Pacer::checkpoint`])
    /// with the clock's mark, all or nothing.
    pub fn checkpoint_http_plan(&self, job: &str, plan: &Plan, high_water: i64) -> Result<()> {
        let batch = Batch::begin(&self.connection)?;
        batch.execute(
            "UPDATE http_api_plans SET resumed_at = ?2, done_ms = ?3 WHERE job = ?1",
            params![job, plan.resumed_at, signed(plan.done_ms)],
        )?;
        self.set_meta(HIGH_WATER, &high_water.to_string())?;
        batch.commit()
    }

    /// Forgets the whole HTTP queue, for unlinking: jobs, plans, sends and
    /// read marks. `clear` already takes the `meta` entries (the profile,
    /// the rest seed and the clock's mark).
    pub fn clear_http_queue(&self) -> Result<()> {
        self.connection.execute_batch(
            "DELETE FROM http_api_jobs; DELETE FROM http_api_plans;
             DELETE FROM http_api_sends; DELETE FROM http_api_context_seen;",
        )
    }

    /// Stores a job's progress ([`Archive::update_http_job`]) together with
    /// the scheduler clock's high-water mark, all or nothing.
    pub fn update_http_job_at(&self, job: &super::HttpJob, high_water: i64) -> Result<()> {
        let batch = Batch::begin(&self.connection)?;
        self.update_http_job(job)?;
        self.set_meta(HIGH_WATER, &high_water.to_string())?;
        batch.commit()
    }

    /// Forgets sends no quota counts any more, read marks no window can
    /// reach, and plans of jobs that are gone.
    pub fn prune_http_pacing(&self, now: i64) -> Result<()> {
        self.connection.execute(
            "DELETE FROM http_api_sends WHERE at <= ?1",
            params![now.saturating_sub(SENDS_KEPT_MS)],
        )?;
        self.connection.execute(
            "DELETE FROM http_api_context_seen WHERE timestamp < ?1",
            params![now.div_euclid(1000).saturating_sub(SEEN_KEPT_S)],
        )?;
        self.connection.execute(
            "DELETE FROM http_api_plans
             WHERE job NOT IN (SELECT id FROM http_api_jobs)",
            [],
        )?;
        Ok(())
    }
}

#[cfg(test)]
impl Archive {
    /// Makes storing a checkpoint fail, as a full disk would.
    pub(crate) fn reject_http_checkpoints(&self) {
        self.connection
            .execute_batch(
                "CREATE TRIGGER reject_http_checkpoints BEFORE UPDATE OF done_ms ON http_api_plans
                 BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
            )
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Content, Delivery, Message};

    fn open(root: &tempfile::TempDir) -> Archive {
        Archive::open_with_key(&root.path().join("fixture.db"), &[17; 32]).unwrap()
    }

    fn received(chat: &str, id: &str, timestamp: i64, content: Content, from_me: bool) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: "peer".into(),
            sender_name: None,
            from_me,
            timestamp,
            content,
            status: Delivery::Sent,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    fn plan(at: i64) -> Plan {
        Plan {
            started_at: at,
            ready_at: at + 81_621,
            components: Components {
                read: 12_580,
                think: 1_997,
                reflect: 2_546,
                typing: 53_914,
                correct: 10_584,
                media: 0,
            },
            profile: 1_040,
            variation: 960,
            jitter_ms: 7_350,
            capped: false,
            new_chat: true,
            read_words: 42,
            read_messages: 3,
            resumed_at: at,
            done_ms: 0,
        }
    }

    #[test]
    fn a_plan_round_trips_and_reads_each_message_once() {
        let root = tempfile::tempdir().unwrap();
        let archive = open(&root);
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Peer").unwrap();
        assert!(archive.http_chat_is_new("2@s.whatsapp.net").unwrap());
        for message in [
            received(chat, "B", 100, Content::text("two words"), false),
            received(chat, "A", 100, Content::text("same second"), false),
            received(chat, "C", 90, Content::text("mine"), true),
            received(chat, "D", 10, Content::text("too old"), false),
        ] {
            archive.insert_message(&message, None).unwrap();
        }
        assert!(!archive.http_chat_is_new(chat).unwrap());
        let read = archive.http_unseen_context(chat, 50, 100).unwrap();
        let ids: Vec<&str> = read.iter().map(|message| message.id.as_str()).collect();
        assert_eq!(
            ids,
            ["A", "B"],
            "received only, in the window, by time then id"
        );
        assert_eq!(read[1].text, "two words");

        archive
            .start_http_plan("job", chat, &plan(5), &read[..1], Some(1_040), 77)
            .unwrap();
        assert_eq!(archive.http_plan("job").unwrap(), Some(plan(5)));
        assert_eq!(archive.http_pacing_profile().unwrap(), Some(1_040));
        assert_eq!(archive.http_pacing_high_water().unwrap(), 77);
        let left = archive.http_unseen_context(chat, 50, 100).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "B");
        // A job is planned once.
        assert!(
            archive
                .start_http_plan("job", chat, &plan(6), &[], None, 78)
                .is_err()
        );
        assert_eq!(archive.http_plan("job").unwrap(), Some(plan(5)));
        assert_eq!(archive.http_pacing_high_water().unwrap(), 77, "rolled back");

        // A checkpoint keeps the work done; the rest of the plan stays.
        let mut checkpoint = plan(5);
        checkpoint.resumed_at = 60_000;
        checkpoint.done_ms = 30_000;
        archive
            .checkpoint_http_plan("job", &checkpoint, 60_000)
            .unwrap();
        assert_eq!(archive.http_plan("job").unwrap(), Some(checkpoint));
        assert_eq!(archive.http_pacing_high_water().unwrap(), 60_000);

        assert_eq!(archive.http_rest_seed().unwrap(), None);
        archive.set_http_rest_seed(u64::MAX).unwrap();
        assert_eq!(archive.http_rest_seed().unwrap(), Some(u64::MAX));
        archive.clear().unwrap();
        assert_eq!(
            archive.http_rest_seed().unwrap(),
            None,
            "unlinking forgets it"
        );
    }

    #[test]
    fn a_plan_from_before_the_rest_reads_as_started_with_nothing_done() {
        let root = tempfile::tempdir().unwrap();
        {
            let archive = open(&root);
            archive
                .connection
                .execute_batch(
                    "ALTER TABLE http_api_plans DROP COLUMN resumed_at;
                     ALTER TABLE http_api_plans DROP COLUMN done_ms;
                     INSERT INTO http_api_plans VALUES
                       ('old', 1, 5, 81626, 12580, 1997, 2546, 53914, 10584, 0,
                        1040, 960, 7350, 0, 1, 42, 3);",
                )
                .unwrap();
        }
        let archive = open(&root);
        assert_eq!(archive.http_plan("old").unwrap(), Some(plan(5)));
    }

    #[test]
    fn an_archive_from_before_reads_with_an_empty_pacing_history() {
        let root = tempfile::tempdir().unwrap();
        {
            let archive = open(&root);
            archive
                .connection
                .execute_batch(
                    "ALTER TABLE http_api_jobs DROP COLUMN failure;
                     DROP TABLE http_api_plans;
                     DROP TABLE http_api_sends;
                     DROP TABLE http_api_context_seen;
                     INSERT INTO http_api_jobs (id, chat, kind, state, attempts, created_at, updated_at)
                     VALUES ('old', 'c', 'text', 'queued', 0, 1, 1);",
                )
                .unwrap();
        }
        let archive = open(&root);
        let job = archive.http_job("old").unwrap().unwrap();
        assert_eq!(
            (job.state, job.failure),
            (crate::http_api::State::Queued, None)
        );
        assert_eq!(archive.http_plan("old").unwrap(), None);
        assert!(archive.http_sends_since(0).unwrap().is_empty());
        assert_eq!(archive.http_pacing_profile().unwrap(), None);
        assert_eq!(archive.http_pacing_high_water().unwrap(), 0);
    }
}
