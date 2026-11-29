//! This account's queue for the local HTTP API ([`crate::http_api`]).
//!
//! Jobs live in the archive, so they outlast a restart. One job is in flight
//! at a time, the oldest first, and only while WhatsApp is connected: the
//! head waits for the connection, for its retry time, or for the job before
//! it to end. A text goes out like one typed here; a file is read, uploaded
//! and built off the worker, then sent like an attachment. Either way the
//! send's [`Command::Sent`] ends the job, through [`Worker::http_api_sent`].
//!
//! Nothing paces the sends: the next job starts as soon as the last ends.
//! WhatsApp's own rate limit (429) is retried with backoff; any other
//! failure is final. A job that was sending when ZapFast stopped is never
//! sent again: the archive tells whether it went out.

use super::*;
use crate::archive::HttpJob;
use crate::http_api::{
    Job, Kind, NewMessage, NotCancelled, QueueInfo, Refused, Request, State, StorageFailed,
};

/// Tries a job gets when WhatsApp keeps answering that it is over its limit.
const MAX_ATTEMPTS: u32 = 5;
/// The first wait after such an answer, doubled each time, up to the longest.
const FIRST_RETRY_MS: i64 = 30_000;
const LONGEST_RETRY_MS: i64 = 15 * 60_000;
/// How long a finished job can still be looked up.
const KEEP_FINISHED_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Default)]
pub(super) struct HttpQueue {
    active: Option<Active>,
    /// Jobs left sending by an earlier run were settled, and old ones pruned.
    recovered: bool,
}

/// The job in flight.
struct Active {
    job: String,
    /// Its WhatsApp message id, once the message is built.
    message: Option<String>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// The wait before try `attempts + 1`.
fn backoff_ms(attempts: u32) -> i64 {
    (FIRST_RETRY_MS << attempts.saturating_sub(1).min(10)).min(LONGEST_RETRY_MS)
}

/// Whether trying again later may work: WhatsApp's rate limit, or a
/// connection lost before the message left.
fn temporary(error: &str) -> bool {
    sticker_pace::rate_limited(error) || error.to_ascii_lowercase().contains("not connected")
}

/// The file type a message of `kind` is sent with, if it can carry `mime`.
/// The same types the attachment path sends as media rather than documents.
fn media_type(kind: Kind, mime: &str) -> Option<String> {
    let fits = match kind {
        Kind::Text => false,
        Kind::Image => matches!(
            mime,
            "image/jpeg" | "image/png" | "image/webp" | "image/bmp" | "image/tiff"
        ),
        Kind::Video => whatsapp_video_mime(mime),
        Kind::Audio => whatsapp_audio_mime(mime).is_some(),
        Kind::Voice => matches!(mime, "audio/ogg" | "audio/opus" | "application/ogg"),
    };
    fits.then(|| mime.to_owned())
}

impl Worker {
    pub(super) fn http_api(&mut self, request: Request) {
        self.recover_http_jobs();
        match request {
            Request::Enqueue {
                message,
                limit,
                reply,
            } => {
                let result = self.enqueue_http_job(message, limit);
                let queued = result.is_ok();
                let _ = reply.send(result);
                if queued {
                    self.pump_http_api();
                }
            }
            Request::Status { id, reply } => {
                let job = self.archive.http_job(&id).map_err(|_| StorageFailed);
                let _ = reply.send(job.map(|job| job.map(|job| job.view())));
            }
            Request::Cancel { id, reply } => {
                let _ = reply.send(self.cancel_http_job(&id));
            }
            Request::Queue { reply } => {
                let queue = self
                    .archive
                    .http_job_counts()
                    .map(|(queued, sending)| QueueInfo {
                        queued,
                        sending,
                        connected: self.connected_client().is_some(),
                    });
                let _ = reply.send(queue.map_err(|_| StorageFailed));
            }
            Request::Prepared {
                job,
                chat,
                row,
                raw,
            } => self.http_job_prepared(&job, chat, *row, raw),
            Request::NotPrepared { job, error } => {
                if self.http_job_active(&job) {
                    self.finish_http_job(&job, Some(&error));
                }
            }
        }
    }

    /// A send ended. Ends the job it belongs to, if any.
    pub(super) fn http_api_sent(&mut self, message: &str, error: Option<&str>) {
        let Some(job) = self
            .http_queue
            .active
            .as_ref()
            .filter(|active| active.message.as_deref() == Some(message))
            .map(|active| active.job.clone())
        else {
            return;
        };
        self.finish_http_job(&job, error);
    }

    /// Starts the head of the queue if nothing is in flight and it may go.
    /// Called on every change and on the worker's clock.
    pub(super) fn pump_http_api(&mut self) {
        self.recover_http_jobs();
        if self.http_queue.active.is_some() {
            return;
        }
        let Ok(Some(mut job)) = self.archive.http_job_head() else {
            return;
        };
        let now = now_ms();
        if job.state != State::Queued || job.retry_at.is_some_and(|at| at > now) {
            return;
        }
        let Some(client) = self.connected_client() else {
            return;
        };
        let Some(jid) = Self::jid_of(&job.chat) else {
            self.settle_http_job(job, Some("The destination is not a WhatsApp chat."));
            return self.pump_http_api();
        };
        if self.blocklist.contains(&self.canonical_str(&job.chat)) {
            self.settle_http_job(job, Some("The contact is blocked."));
            return self.pump_http_api();
        }
        // An earlier try that WhatsApp refused left its message archived.
        let earlier = job.message_id.clone();
        job.state = State::Sending;
        job.attempts += 1;
        job.retry_at = None;
        job.updated_at = now;
        if self.archive.update_http_job(&job).is_err() {
            // Tried again on the next tick.
            return;
        }
        log::info!(
            "HTTP API job {} is sending (attempt {})",
            job.id,
            job.attempts
        );
        self.http_queue.active = Some(Active {
            job: job.id.clone(),
            message: None,
        });
        if let Some(message) = earlier
            && self.resend_http_message(&job.chat, &message, Arc::clone(&client), jid.clone())
        {
            self.http_job_has_message(&job.id, message);
        } else if job.kind == Kind::Text {
            let message = self.send_http_text(&job, client, jid);
            self.http_job_has_message(&job.id, message);
        } else {
            self.prepare_http_file(&job, client);
        }
    }

    /// Sends again, under the same id, the message an earlier try built and
    /// WhatsApp refused, so a retry adds no second message to the chat.
    /// False when that message is not in the archive as failed.
    fn resend_http_message(
        &mut self,
        chat: &str,
        message: &str,
        client: Arc<Client>,
        jid: Jid,
    ) -> bool {
        let Ok(Some(raw)) = self.archive.raw(chat, message) else {
            return false;
        };
        let Ok(mut decoded) = wa::Message::decode_from_slice(&raw) else {
            return false;
        };
        if !self.archive.retry_message(chat, message).unwrap_or(false) {
            return false;
        }
        let expiration = self.apply_ephemeral(chat, &mut decoded);
        self.awaiting_ack
            .insert(message.to_owned(), AwaitingAck::Message(chat.to_owned()));
        self.emit_message(chat, message);
        self.emit_chat(chat);
        tokio::spawn(send_outgoing(
            client,
            self.commands.clone(),
            chat.to_owned(),
            jid,
            message.to_owned(),
            decoded,
            expiration,
            None,
        ));
        true
    }

    fn enqueue_http_job(&mut self, message: NewMessage, limit: usize) -> Result<Job, Refused> {
        let NewMessage {
            to,
            kind,
            text,
            file,
            idempotency_key,
        } = message;
        let chat = self.http_chat(&to).ok_or_else(|| {
            Refused::Invalid("`to` is neither a phone number in E.164 nor a WhatsApp JID.".into())
        })?;
        let mime = match &file {
            Some(file) => Some(media_type(kind, &file.mime).ok_or_else(|| {
                Refused::Invalid(format!(
                    "A {} message cannot carry a {} file.",
                    kind.as_str(),
                    file.mime
                ))
            })?),
            None => None,
        };
        if let Some(key) = &idempotency_key {
            match self.archive.http_job_by_key(key) {
                Ok(Some(existing)) => return Ok(existing.view()),
                Ok(None) => {}
                Err(_) => return Err(Refused::Storage),
            }
        }
        let (queued, sending) = self
            .archive
            .http_job_counts()
            .map_err(|_| Refused::Storage)?;
        if queued + sending >= limit {
            return Err(Refused::QueueFull);
        }
        if let Some(file) = &file {
            let mut waiting = file.bytes.len() as u64;
            for state in [State::Queued, State::Sending] {
                let jobs = self
                    .archive
                    .http_jobs_in(state)
                    .map_err(|_| Refused::Storage)?;
                waiting += jobs
                    .iter()
                    .filter_map(|job| std::fs::metadata(job.file.as_ref()?).ok())
                    .map(|metadata| metadata.len())
                    .sum::<u64>();
            }
            if waiting > crate::http_api::UPLOAD_BUDGET {
                return Err(Refused::UploadsFull);
            }
        }
        let id = crate::http_api::new_job_id().map_err(|_| Refused::Storage)?;
        let (path, file_name) = match file {
            Some(file) => {
                let path = self.http_upload_dir().join(&id);
                if let Err(error) = write_private(&path, &file.bytes) {
                    log::warn!("could not keep an HTTP API upload: {error}");
                    return Err(Refused::Storage);
                }
                (Some(path), Some(file.name))
            }
            None => (None, None),
        };
        let now = now_ms();
        let job = HttpJob {
            id,
            chat,
            kind,
            body: text,
            file: path,
            file_name,
            mime,
            idempotency_key,
            state: State::Queued,
            attempts: 0,
            retry_at: None,
            message_id: None,
            error: None,
            created_at: now,
            updated_at: now,
        };
        if self.archive.insert_http_job(&job).is_err() {
            if let Some(path) = &job.file {
                let _ = std::fs::remove_file(path);
            }
            return Err(Refused::Storage);
        }
        log::info!("HTTP API job {} queued ({})", job.id, kind.as_str());
        Ok(job.view())
    }

    fn cancel_http_job(&mut self, id: &str) -> Result<Job, NotCancelled> {
        let mut job = match self.archive.http_job(id) {
            Ok(Some(job)) => job,
            Ok(None) => return Err(NotCancelled::NotFound),
            Err(_) => return Err(NotCancelled::Storage),
        };
        // Only a job in flight is sending, so a queued one is never the
        // active one.
        if job.state != State::Queued {
            return Err(NotCancelled::TooLate(Box::new(job.view())));
        }
        let unchanged = job.view();
        job.state = State::Cancelled;
        job.retry_at = None;
        job.updated_at = now_ms();
        let file = job.file.take();
        if self.archive.update_http_job(&job).is_err() {
            return Err(NotCancelled::TooLate(Box::new(unchanged)));
        }
        if let Some(file) = file {
            let _ = std::fs::remove_file(file);
        }
        log::info!("HTTP API job {id} cancelled");
        let view = job.view();
        // The cancelled job may have been the head, waiting for a retry.
        self.pump_http_api();
        Ok(view)
    }

    /// The canonical chat for a JID or an E.164 number.
    fn http_chat(&mut self, to: &str) -> Option<ChatId> {
        let jid: Jid = if to.contains('@') {
            to.parse().ok()?
        } else {
            let digits = to.strip_prefix('+').unwrap_or(to);
            if !(7..=15).contains(&digits.len())
                || !digits.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            format!("{digits}@s.whatsapp.net").parse().ok()?
        };
        (jid.is_pn() || jid.is_lid() || jid.is_group()).then(|| self.canonical(&jid))
    }

    /// Where uploads wait for their send: user data, so beside the archive.
    fn http_upload_dir(&self) -> PathBuf {
        self.dirs.state.join("http-api")
    }

    fn http_job_active(&self, job: &str) -> bool {
        self.http_queue
            .active
            .as_ref()
            .is_some_and(|active| active.job == job)
    }

    /// Remembers the WhatsApp id of the job in flight, here and in the
    /// archive, so a restart can tell whether it went out.
    fn http_job_has_message(&mut self, job: &str, message: String) {
        if let Some(active) = self.http_queue.active.as_mut() {
            active.message = Some(message.clone());
        }
        if let Ok(Some(mut stored)) = self.archive.http_job(job) {
            stored.message_id = Some(message);
            stored.updated_at = now_ms();
            let _ = self.archive.update_http_job(&stored);
        }
    }

    /// Sends a job's text as [`Worker::send_text`] sends a typed one, without
    /// a quote, mentions or a link preview.
    fn send_http_text(&mut self, job: &HttpJob, client: Arc<Client>, jid: Jid) -> String {
        let chat = job.chat.clone();
        let text = job.body.clone().unwrap_or_default();
        let (mut message, content, thumbnail) = self.compose_text(text, None, &[], None);
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let id = client.generate_message_id().into_string();
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content,
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail,
        };
        self.store_message(row, Some(message.encode_to_vec()), None);
        tokio::spawn(send_outgoing(
            client,
            self.commands.clone(),
            chat,
            jid,
            id.clone(),
            message,
            expiration,
            None,
        ));
        id
    }

    /// Reads, uploads and builds a job's file off the worker; the answer
    /// comes back as [`Request::Prepared`] or [`Request::NotPrepared`].
    fn prepare_http_file(&self, job: &HttpJob, client: Arc<Client>) {
        let commands = self.commands.clone();
        let dir = self.dirs.media_cache_dir();
        let me = self.me();
        let id = job.id.clone();
        let chat = job.chat.clone();
        let kind = job.kind;
        let caption = job.body.clone();
        let path = job.file.clone();
        let mime = job.mime.clone().unwrap_or_default();
        let name = job.file_name.clone();
        tokio::spawn(async move {
            let outcome = async {
                let path = path.ok_or_else(|| "The uploaded file is gone.".to_owned())?;
                let bytes = tokio::fs::read(&path)
                    .await
                    .map_err(|error| format!("Could not read the uploaded file: {error}"))?;
                let prepared = if kind == Kind::Voice {
                    let (bytes, seconds, waveform) = tokio::task::spawn_blocking(move || {
                        let mut samples = crate::voice::decode(&bytes)?;
                        if samples.is_empty() {
                            return Err("The voice file holds no sound.".to_owned());
                        }
                        crate::voice::normalize(&mut samples);
                        let seconds = (samples.len() as f64 / f64::from(crate::voice::RATE))
                            .round()
                            .max(1.0) as u32;
                        let waveform = crate::voice::waveform(&samples);
                        crate::voice::encode(&samples).map(|bytes| (bytes, seconds, waveform))
                    })
                    .await
                    .map_err(|error| error.to_string())??;
                    prepare_voice(&client, bytes, seconds, waveform, None).await?
                } else {
                    prepare_media(&client, bytes, &mime, name.as_deref(), false, None).await?
                };
                file_outbound(&client, &chat, &me, &dir, prepared, caption, Vec::new()).await
            }
            .await;
            let request = match outcome {
                Ok((row, raw)) => Request::Prepared {
                    job: id,
                    chat,
                    row: Box::new(row),
                    raw,
                },
                Err(error) => Request::NotPrepared { job: id, error },
            };
            let _ = commands.send(Command::HttpApi(request));
        });
    }

    /// A job's file is uploaded: sends its message as an attachment.
    fn http_job_prepared(&mut self, job: &str, chat: ChatId, row: Message, raw: Vec<u8>) {
        let cached = row.content.media().and_then(|media| media.path.clone());
        if !self.http_job_active(job) {
            self.drop_cached_media(&cached.into_iter().collect::<Vec<_>>());
            return;
        }
        if self.connected_client().is_none() || Self::jid_of(&chat).is_none() {
            self.drop_cached_media(&cached.into_iter().collect::<Vec<_>>());
            self.finish_http_job(job, Some("Not connected to WhatsApp"));
            return;
        }
        self.http_job_has_message(job, row.id.clone());
        self.outbound(chat, row, raw, None);
    }

    /// Ends the job in flight and starts the next.
    fn finish_http_job(&mut self, job: &str, error: Option<&str>) {
        self.http_queue.active = None;
        if let Ok(Some(stored)) = self.archive.http_job(job) {
            self.settle_http_job(stored, error);
        }
        self.pump_http_api();
    }

    /// Records how a try ended: sent, queued again for a temporary failure,
    /// or failed.
    fn settle_http_job(&mut self, mut job: HttpJob, error: Option<&str>) {
        let now = now_ms();
        job.updated_at = now;
        match error {
            None => {
                job.state = State::Sent;
                job.error = None;
            }
            Some(error) if temporary(error) && job.attempts < MAX_ATTEMPTS => {
                job.state = State::Queued;
                job.retry_at = Some(now + backoff_ms(job.attempts));
                // Kept: the retry sends this message again, under its id.
                job.error = Some(error.to_owned());
            }
            Some(error) => {
                job.state = State::Failed;
                job.error = Some(error.to_owned());
            }
        }
        if job.state.is_final()
            && let Some(file) = job.file.take()
        {
            let _ = std::fs::remove_file(file);
        }
        log::info!("HTTP API job {} is {}", job.id, job.state.as_str());
        if self.archive.update_http_job(&job).is_err() {
            log::warn!("could not store how HTTP API job {} ended", job.id);
        }
    }

    /// Once per run: settles jobs an earlier run left sending, and drops
    /// finished jobs past [`KEEP_FINISHED_MS`].
    fn recover_http_jobs(&mut self) {
        if std::mem::replace(&mut self.http_queue.recovered, true) {
            return;
        }
        let now = now_ms();
        for mut job in self
            .archive
            .http_jobs_in(State::Sending)
            .unwrap_or_default()
        {
            let went_out = job
                .message_id
                .as_deref()
                .and_then(|message| self.archive.message(&job.chat, message).ok().flatten())
                .is_some_and(|message| {
                    matches!(
                        message.status,
                        Delivery::Sent | Delivery::Delivered | Delivery::Read | Delivery::Played
                    )
                });
            job.updated_at = now;
            if went_out {
                job.state = State::Sent;
                job.error = None;
            } else {
                job.state = State::Failed;
                job.error = Some(
                    "ZapFast stopped while this message was sending: it may or may not have gone out."
                        .to_owned(),
                );
            }
            if let Some(file) = job.file.take() {
                let _ = std::fs::remove_file(file);
            }
            let _ = self.archive.update_http_job(&job);
        }
        for file in self
            .archive
            .prune_http_jobs(now - KEEP_FINISHED_MS)
            .unwrap_or_default()
        {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Writes an upload readable only by this user.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_api::Upload;

    fn text(to: &str, key: Option<&str>) -> NewMessage {
        NewMessage {
            to: to.into(),
            kind: Kind::Text,
            text: Some("hello".into()),
            file: None,
            idempotency_key: key.map(str::to_owned),
        }
    }

    fn enqueue(worker: &mut Worker, message: NewMessage, limit: usize) -> Result<Job, Refused> {
        let (reply, mut answer) = oneshot::channel();
        worker.http_api(Request::Enqueue {
            message,
            limit,
            reply,
        });
        answer.try_recv().expect("the worker answers at once")
    }

    fn stored(worker: &Worker, id: &str) -> HttpJob {
        worker
            .archive
            .http_job(id)
            .unwrap()
            .expect("the job is stored")
    }

    /// Puts `job` in flight as if its message `message` had gone to WhatsApp.
    fn in_flight(worker: &mut Worker, job: &str, message: &str) {
        let mut row = stored(worker, job);
        row.state = State::Sending;
        row.attempts += 1;
        row.message_id = Some(message.into());
        worker.archive.update_http_job(&row).unwrap();
        worker.http_queue.active = Some(Active {
            job: job.into(),
            message: Some(message.into()),
        });
    }

    #[test]
    fn queues_numbers_and_jids_once_per_key_within_the_limit() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let job = enqueue(&mut worker, text("+55 11", None), 10);
        assert!(
            matches!(job, Err(Refused::Invalid(_))),
            "spaces are no number"
        );
        let first = enqueue(&mut worker, text("+5511999990000", Some("k")), 10).unwrap();
        assert_eq!(first.to, "5511999990000@s.whatsapp.net");
        assert_eq!(first.state, State::Queued);
        // Offline, nothing starts.
        assert!(worker.http_queue.active.is_none());
        let again = enqueue(&mut worker, text("+5511999990000", Some("k")), 10).unwrap();
        assert_eq!(again.id, first.id, "the same key is the same job");
        let group = enqueue(&mut worker, text("120363000000000000@g.us", None), 2).unwrap();
        assert_eq!(group.to, "120363000000000000@g.us");
        assert_eq!(
            enqueue(&mut worker, text("5511999990001", None), 2),
            Err(Refused::QueueFull)
        );
    }

    #[test]
    fn a_file_must_suit_its_kind_and_stays_until_cancelled() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let file = |mime: &str| {
            Some(Upload {
                name: "f".into(),
                mime: mime.into(),
                bytes: vec![1, 2, 3],
            })
        };
        let voice = |mime| NewMessage {
            to: "5511999990000".into(),
            kind: Kind::Voice,
            text: None,
            file: file(mime),
            idempotency_key: None,
        };
        assert!(matches!(
            enqueue(&mut worker, voice("audio/mpeg"), 10),
            Err(Refused::Invalid(_))
        ));
        let job = enqueue(&mut worker, voice("audio/ogg"), 10).unwrap();
        let path = stored(&worker, &job.id).file.expect("the upload is kept");
        assert_eq!(std::fs::read(&path).unwrap(), [1, 2, 3]);

        let (reply, mut answer) = oneshot::channel();
        worker.http_api(Request::Cancel {
            id: job.id.clone(),
            reply,
        });
        assert_eq!(answer.try_recv().unwrap().unwrap().state, State::Cancelled);
        assert!(!path.exists(), "a cancelled job's upload is deleted");

        let (reply, mut answer) = oneshot::channel();
        worker.http_api(Request::Cancel { id: job.id, reply });
        assert!(matches!(
            answer.try_recv().unwrap(),
            Err(NotCancelled::TooLate(_))
        ));
    }

    #[test]
    fn rate_limits_retry_with_backoff_until_the_last_attempt() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let job = enqueue(&mut worker, text("5511999990000", None), 10).unwrap();
        for attempt in 1..=MAX_ATTEMPTS {
            in_flight(&mut worker, &job.id, "m");
            let before = now_ms();
            worker.http_api_sent("m", Some("server error: rate-overlimit (code=429)"));
            let row = stored(&worker, &job.id);
            assert_eq!(row.attempts, attempt);
            assert!(worker.http_queue.active.is_none());
            if attempt < MAX_ATTEMPTS {
                assert_eq!(row.state, State::Queued);
                assert_eq!(
                    row.message_id.as_deref(),
                    Some("m"),
                    "the retry reuses the message"
                );
                let wait = row.retry_at.unwrap() - before;
                let expected = (30_000_i64 << (attempt - 1)).min(LONGEST_RETRY_MS);
                assert!(
                    (expected..expected + 1_000).contains(&wait),
                    "{attempt}: {wait}"
                );
            } else {
                assert_eq!(row.state, State::Failed);
            }
        }
    }

    #[test]
    fn other_failures_end_the_job_and_a_send_ends_it_sent() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let failed = enqueue(&mut worker, text("5511999990000", None), 10).unwrap();
        let sent = enqueue(&mut worker, text("5511999990001", None), 10).unwrap();
        in_flight(&mut worker, &failed.id, "a");
        // Another message's result is not this job's.
        worker.http_api_sent("b", None);
        assert_eq!(stored(&worker, &failed.id).state, State::Sending);
        worker.http_api_sent("a", Some("contact is blocked"));
        assert_eq!(stored(&worker, &failed.id).state, State::Failed);
        in_flight(&mut worker, &sent.id, "b");
        worker.http_api_sent("b", None);
        let row = stored(&worker, &sent.id);
        assert_eq!(row.state, State::Sent);
        assert_eq!(row.message_id.as_deref(), Some("b"));
    }

    #[test]
    fn a_restart_settles_jobs_left_sending_from_the_archive() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let chat = "5511999990000@s.whatsapp.net";
        let went = enqueue(&mut worker, text(chat, None), 10).unwrap();
        let lost = enqueue(&mut worker, text(chat, None), 10).unwrap();
        in_flight(&mut worker, &went.id, "out");
        in_flight(&mut worker, &lost.id, "maybe");
        worker.archive.ensure_chat(chat, "Peer").unwrap();
        for (id, status) in [("out", Delivery::Delivered), ("maybe", Delivery::Pending)] {
            let row = Message {
                id: id.into(),
                chat: chat.into(),
                sender: "me".into(),
                sender_name: None,
                from_me: true,
                timestamp: 1,
                content: Content::text("hello"),
                status,
                delivered_at: None,
                read_at: None,
                quoted: None,
                reactions: Vec::new(),
                history_order: None,
                edited: false,
                mentions: Vec::new(),
                forwarded: false,
                thumbnail: None,
            };
            worker.archive.insert_message(&row, None).unwrap();
        }
        // A new run: nothing in flight, nothing settled yet.
        worker.http_queue = HttpQueue::default();
        worker.pump_http_api();
        assert_eq!(stored(&worker, &went.id).state, State::Sent);
        let lost = stored(&worker, &lost.id);
        assert_eq!(lost.state, State::Failed);
        assert!(lost.error.unwrap().contains("may or may not"));
    }
}
