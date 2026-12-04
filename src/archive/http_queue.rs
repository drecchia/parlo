//! Messages queued through the local HTTP API, one FIFO queue per account.
//!
//! Jobs live in the account's encrypted archive so a restart keeps the queue.
//! Each row keeps its insertion order in `seq`, which is the sending order.

use std::path::PathBuf;

use super::{Archive, OptionalExtension, Result, params};
use crate::http_api::{Failure, Job, Kind, State};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS http_api_jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    chat TEXT NOT NULL,
    kind TEXT NOT NULL,
    body TEXT,
    file TEXT,
    file_name TEXT,
    mime TEXT,
    idempotency_key TEXT,
    state TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    retry_at INTEGER,
    message_id TEXT,
    error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS http_api_jobs_key
    ON http_api_jobs (idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS http_api_jobs_state ON http_api_jobs (state, seq);
";

/// `failure` is added by `http_pacing::migrate`.
const COLUMNS: &str = "id, chat, kind, body, file, file_name, mime, idempotency_key, state, \
     attempts, retry_at, message_id, error, created_at, updated_at, failure";

/// A queued message with everything needed to send it.
#[derive(Clone, Debug, PartialEq)]
pub struct HttpJob {
    pub id: String,
    pub chat: String,
    pub kind: Kind,
    /// The text, or a caption.
    pub body: Option<String>,
    /// The uploaded file, kept until the job ends.
    pub file: Option<PathBuf>,
    pub file_name: Option<String>,
    pub mime: Option<String>,
    pub idempotency_key: Option<String>,
    pub state: State,
    pub attempts: u32,
    pub retry_at: Option<i64>,
    pub message_id: Option<String>,
    pub error: Option<String>,
    /// Why a failed job failed, by kind.
    pub failure: Option<Failure>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl HttpJob {
    /// The job as the API shows it.
    pub fn view(&self) -> Job {
        Job {
            id: self.id.clone(),
            to: self.chat.clone(),
            kind: self.kind,
            state: self.state,
            attempts: self.attempts,
            message_id: self.message_id.clone(),
            error: self.error.clone(),
            failure: self.failure,
            created_at: self.created_at,
            updated_at: self.updated_at,
            retry_at: self.retry_at,
            pacing: None,
        }
    }

    fn from_row(row: &rusqlite::Row) -> Result<Self> {
        let kind: String = row.get(2)?;
        let state: String = row.get(8)?;
        let file: Option<String> = row.get(4)?;
        let failure: Option<String> = row.get(15)?;
        Ok(Self {
            id: row.get(0)?,
            chat: row.get(1)?,
            kind: Kind::parse(&kind).ok_or_else(|| unknown(2, "kind"))?,
            body: row.get(3)?,
            file: file.map(PathBuf::from),
            file_name: row.get(5)?,
            mime: row.get(6)?,
            idempotency_key: row.get(7)?,
            state: State::parse(&state).ok_or_else(|| unknown(8, "state"))?,
            attempts: row.get(9)?,
            retry_at: row.get(10)?,
            message_id: row.get(11)?,
            error: row.get(12)?,
            created_at: row.get(13)?,
            updated_at: row.get(14)?,
            failure: failure
                .map(|failure| Failure::parse(&failure).ok_or_else(|| unknown(15, "failure")))
                .transpose()?,
        })
    }
}

/// The error for a stored kind or state this build does not know.
fn unknown(column: usize, what: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        rusqlite::types::Type::Text,
        format!("unknown HTTP API job {what}").into(),
    )
}

fn path_text(file: &Option<PathBuf>) -> Option<String> {
    file.as_ref()
        .map(|path| path.to_string_lossy().into_owned())
}

impl Archive {
    /// Adds a job at the end of the queue.
    pub fn insert_http_job(&self, job: &HttpJob) -> Result<()> {
        self.connection.execute(
            &format!(
                "INSERT INTO http_api_jobs ({COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"
            ),
            params![
                job.id,
                job.chat,
                job.kind.as_str(),
                job.body,
                path_text(&job.file),
                job.file_name,
                job.mime,
                job.idempotency_key,
                job.state.as_str(),
                job.attempts,
                job.retry_at,
                job.message_id,
                job.error,
                job.created_at,
                job.updated_at,
                job.failure.map(Failure::as_str),
            ],
        )?;
        Ok(())
    }

    /// The job with this id.
    pub fn http_job(&self, id: &str) -> Result<Option<HttpJob>> {
        self.connection
            .query_row(
                &format!("SELECT {COLUMNS} FROM http_api_jobs WHERE id = ?1"),
                params![id],
                HttpJob::from_row,
            )
            .optional()
    }

    /// The job queued with this idempotency key.
    pub fn http_job_by_key(&self, key: &str) -> Result<Option<HttpJob>> {
        self.connection
            .query_row(
                &format!("SELECT {COLUMNS} FROM http_api_jobs WHERE idempotency_key = ?1"),
                params![key],
                HttpJob::from_row,
            )
            .optional()
    }

    /// The oldest job still queued or sending, which is the next to handle.
    pub fn http_job_head(&self) -> Result<Option<HttpJob>> {
        self.connection
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM http_api_jobs
                     WHERE state IN ('queued', 'sending') ORDER BY seq LIMIT 1"
                ),
                [],
                HttpJob::from_row,
            )
            .optional()
    }

    /// Every job in one state, oldest first.
    pub fn http_jobs_in(&self, state: State) -> Result<Vec<HttpJob>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM http_api_jobs WHERE state = ?1 ORDER BY seq"
        ))?;
        let rows = statement.query_map(params![state.as_str()], HttpJob::from_row)?;
        rows.collect()
    }

    /// How many jobs are queued and how many are sending.
    pub fn http_job_counts(&self) -> Result<(usize, usize)> {
        self.connection.query_row(
            "SELECT
                COALESCE(SUM(state = 'queued'), 0),
                COALESCE(SUM(state = 'sending'), 0)
             FROM http_api_jobs WHERE state IN ('queued', 'sending')",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)? as usize,
                    row.get::<_, i64>(1)? as usize,
                ))
            },
        )
    }

    /// Stores a job's progress: state, attempts, retry time, message id,
    /// error, failure, update time, and file.
    pub fn update_http_job(&self, job: &HttpJob) -> Result<()> {
        self.connection.execute(
            "UPDATE http_api_jobs SET
                state = ?2, attempts = ?3, retry_at = ?4, message_id = ?5,
                error = ?6, updated_at = ?7, file = ?8, failure = ?9
             WHERE id = ?1",
            params![
                job.id,
                job.state.as_str(),
                job.attempts,
                job.retry_at,
                job.message_id,
                job.error,
                job.updated_at,
                path_text(&job.file),
                job.failure.map(Failure::as_str),
            ],
        )?;
        Ok(())
    }

    /// Deletes finished jobs last updated before `before` and returns their
    /// files, so the caller can remove them.
    pub fn prune_http_jobs(&self, before: i64) -> Result<Vec<PathBuf>> {
        let filter = "state IN ('sent', 'failed', 'cancelled') AND updated_at < ?1";
        let files = {
            let mut statement = self.connection.prepare(&format!(
                "SELECT file FROM http_api_jobs WHERE {filter} AND file IS NOT NULL"
            ))?;
            let rows = statement.query_map(params![before], |row| row.get::<_, String>(0))?;
            rows.map(|file| file.map(PathBuf::from))
                .collect::<Result<Vec<_>>>()?
        };
        self.connection.execute(
            &format!("DELETE FROM http_api_jobs WHERE {filter}"),
            params![before],
        )?;
        Ok(files)
    }

    /// Puts a failed message back to pending, for a retry under the same id.
    /// False when it is not there or did not fail.
    pub fn retry_message(&self, chat: &str, id: &str) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND status = ?4",
            params![
                chat,
                id,
                super::status_rank(crate::model::Delivery::Pending),
                super::status_rank(crate::model::Delivery::Failed),
            ],
        )?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str, state: State, at: i64) -> HttpJob {
        HttpJob {
            id: id.to_owned(),
            chat: "1@s.whatsapp.net".to_owned(),
            kind: Kind::Text,
            body: Some("hello".to_owned()),
            file: None,
            file_name: None,
            mime: None,
            idempotency_key: None,
            state,
            attempts: 0,
            retry_at: None,
            message_id: None,
            error: None,
            failure: None,
            created_at: at,
            updated_at: at,
        }
    }

    fn open(root: &tempfile::TempDir) -> Archive {
        Archive::open_with_key(&root.path().join("fixture.db"), &[17; 32]).unwrap()
    }

    #[test]
    fn head_is_fifo_over_queued_and_sending_and_skips_final_jobs() {
        let root = tempfile::tempdir().unwrap();
        let archive = open(&root);
        assert_eq!(archive.http_job_head().unwrap(), None);
        archive.insert_http_job(&job("a", State::Sent, 1)).unwrap();
        archive
            .insert_http_job(&job("b", State::Cancelled, 2))
            .unwrap();
        archive
            .insert_http_job(&job("c", State::Sending, 3))
            .unwrap();
        archive
            .insert_http_job(&job("d", State::Queued, 4))
            .unwrap();
        assert_eq!(archive.http_job_head().unwrap().unwrap().id, "c");

        let mut c = archive.http_job("c").unwrap().unwrap();
        c.state = State::Failed;
        archive.update_http_job(&c).unwrap();
        assert_eq!(archive.http_job_head().unwrap().unwrap().id, "d");

        let queued: Vec<_> = archive
            .http_jobs_in(State::Queued)
            .unwrap()
            .into_iter()
            .map(|job| job.id)
            .collect();
        assert_eq!(queued, vec!["d"]);
    }

    #[test]
    fn idempotency_key_finds_the_job_and_stays_unique() {
        let root = tempfile::tempdir().unwrap();
        let archive = open(&root);
        let mut first = job("a", State::Queued, 1);
        first.idempotency_key = Some("key".to_owned());
        archive.insert_http_job(&first).unwrap();
        // Jobs without a key do not collide.
        archive
            .insert_http_job(&job("b", State::Queued, 2))
            .unwrap();
        archive
            .insert_http_job(&job("c", State::Queued, 3))
            .unwrap();
        assert_eq!(archive.http_job_by_key("key").unwrap(), Some(first));
        assert_eq!(archive.http_job_by_key("other").unwrap(), None);
        let mut again = job("d", State::Queued, 4);
        again.idempotency_key = Some("key".to_owned());
        assert!(archive.insert_http_job(&again).is_err());
    }

    #[test]
    fn counts_include_only_queued_and_sending() {
        let root = tempfile::tempdir().unwrap();
        let archive = open(&root);
        assert_eq!(archive.http_job_counts().unwrap(), (0, 0));
        archive
            .insert_http_job(&job("a", State::Queued, 1))
            .unwrap();
        archive
            .insert_http_job(&job("b", State::Queued, 2))
            .unwrap();
        archive
            .insert_http_job(&job("c", State::Sending, 3))
            .unwrap();
        archive
            .insert_http_job(&job("d", State::Failed, 4))
            .unwrap();
        archive.insert_http_job(&job("e", State::Sent, 5)).unwrap();
        assert_eq!(archive.http_job_counts().unwrap(), (2, 1));
    }

    #[test]
    fn update_round_trips_every_progress_field() {
        let root = tempfile::tempdir().unwrap();
        let archive = open(&root);
        let mut stored = job("a", State::Queued, 1);
        stored.kind = Kind::Image;
        stored.file = Some(PathBuf::from("upload.jpg"));
        stored.file_name = Some("photo.jpg".to_owned());
        stored.mime = Some("image/jpeg".to_owned());
        archive.insert_http_job(&stored).unwrap();
        assert_eq!(archive.http_job("a").unwrap(), Some(stored.clone()));

        stored.state = State::Queued;
        stored.attempts = 2;
        stored.retry_at = Some(90);
        stored.message_id = Some("MSG".to_owned());
        stored.error = Some("rate limited".to_owned());
        stored.failure = Some(Failure::RetriesExhausted);
        stored.updated_at = 50;
        stored.file = None;
        archive.update_http_job(&stored).unwrap();
        assert_eq!(archive.http_job("a").unwrap(), Some(stored.clone()));
        assert_eq!(stored.view().to, "1@s.whatsapp.net");
        assert_eq!(archive.http_job("missing").unwrap(), None);
    }

    #[test]
    fn prune_drops_only_old_final_jobs_and_returns_their_files() {
        let root = tempfile::tempdir().unwrap();
        let archive = open(&root);
        let with_file = |id: &str, state, at| {
            let mut job = job(id, state, at);
            job.file = Some(PathBuf::from(format!("{id}.bin")));
            job
        };
        archive
            .insert_http_job(&with_file("old-sent", State::Sent, 1))
            .unwrap();
        archive
            .insert_http_job(&job("old-failed", State::Failed, 2))
            .unwrap();
        archive
            .insert_http_job(&with_file("old-queued", State::Queued, 3))
            .unwrap();
        archive
            .insert_http_job(&with_file("new-sent", State::Sent, 100))
            .unwrap();
        let files = archive.prune_http_jobs(50).unwrap();
        assert_eq!(files, vec![PathBuf::from("old-sent.bin")]);
        assert_eq!(archive.http_job("old-sent").unwrap(), None);
        assert_eq!(archive.http_job("old-failed").unwrap(), None);
        assert!(archive.http_job("old-queued").unwrap().is_some());
        assert!(archive.http_job("new-sent").unwrap().is_some());
    }

    #[test]
    fn jobs_survive_reopening_the_archive() {
        let root = tempfile::tempdir().unwrap();
        let stored = job("a", State::Sending, 1);
        {
            let archive = open(&root);
            archive.insert_http_job(&stored).unwrap();
        }
        let archive = open(&root);
        assert_eq!(archive.http_job("a").unwrap(), Some(stored));
        assert_eq!(archive.http_job_head().unwrap().unwrap().id, "a");
    }
}
