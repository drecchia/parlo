//! This account's queue for the local HTTP API ([`crate::http_api`]).
//!
//! Jobs live in the archive, so they outlast a restart. One job is in flight
//! at a time, the oldest first, and only while WhatsApp is connected. A text
//! goes out like one typed here; a file is read, uploaded and built off the
//! worker, then sent like an attachment. Either way the send's
//! [`Command::Sent`] ends the job, through [`Worker::http_api_sent`].
//!
//! The `send-pacing` library paces the sends (docs/HTTP_API_PACING.md). When
//! a job becomes the head it starts preparing: its plan (modelled durations,
//! its draws, the received messages it read) is stored once and never made
//! again. The account's rest days come from a seed drawn once and stored
//! with its profile; while the account rests nothing prepares and nothing
//! is sent. On every wake the head's send time is computed again from the
//! stored plan, the account's sends in the archive, the current limits and
//! the rest; once it is due, and only while connected, the send is reserved
//! together with the job's move to `sending`, and only then made. A
//! temporary failure (WhatsApp's rate limit, or no connection before the
//! send) is retried with backoff; one after which the message may have gone
//! out is never retried; any other is final. A job that was sending when
//! ZapFast stopped is never sent again: the archive tells whether it went
//! out.

use super::*;
use crate::archive::{ContextMessage, HttpJob};
use crate::http_api::{
    ComponentsMs, Failure, Job, Kind, NewMessage, NotCancelled, Pacing, Phase, QueueInfo, Refused,
    Request, RestNow, State, StorageFailed,
};
use send_pacing::{
    Clock, Context, Draft, Outgoing, Pacer, Plan, Profile, Random, RestSeed, Schedule, Sends,
    TimeZone,
};

/// How long a finished job can still be looked up.
const KEEP_FINISHED_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The error of a job left sending by an earlier run that did not go out.
const MAYBE_SENT: &str =
    "ZapFast stopped while this message was sending: it may or may not have gone out.";

pub(super) struct HttpQueue {
    active: Option<Active>,
    /// Jobs left sending by an earlier run were settled, and old ones pruned.
    recovered: bool,
    /// The pacing settings, once the window has sent them. Nothing starts
    /// before.
    pacer: Option<Pacer>,
    /// The scheduler's clock, resumed from the archive on first use.
    clock: Option<Clock>,
    /// The seed of the account's rest days, once read or drawn.
    rest_seed: Option<RestSeed>,
    rng: Box<dyn Random + Send>,
    /// The wake armed for the head, and the scheduler time it is for.
    wake: Option<(i64, tokio::task::AbortHandle)>,
    /// The wall clock, fixed by a test.
    #[cfg(test)]
    wall: Option<i64>,
}

impl Default for HttpQueue {
    fn default() -> Self {
        Self {
            active: None,
            recovered: false,
            pacer: None,
            clock: None,
            rest_seed: None,
            rng: Box::new(SystemRandom),
            wake: None,
            #[cfg(test)]
            wall: None,
        }
    }
}

/// The process's random numbers, for the pacing's draws.
struct SystemRandom;

impl Random for SystemRandom {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        rand::random_range(min..=max)
    }
}

/// The job in flight.
struct Active {
    job: String,
    /// Its WhatsApp message id, once the message is built.
    message: Option<String>,
}

/// What the head of the queue does next.
#[derive(Debug)]
enum Turn {
    /// Nothing to do until something changes: no job, no settings yet, or
    /// due while offline.
    Idle,
    /// Wait until this scheduler time.
    Wait(i64),
    /// The head failed before its send; look again.
    Settled,
    /// Reserved: send it.
    Send(Box<HttpJob>),
}

/// What a failed try means for its job.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    /// Nothing left: trying again later may work.
    Temporary,
    /// The message may have left: never sent again.
    Unknown,
    /// Trying again will not help.
    Final,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// What a failed send means, from the text `send_outgoing` reports. Only
/// failures known to come before the message is written to the socket are
/// retried: WhatsApp's rate limit, whatsapp-rust's `NotConnected` and
/// `NotLoggedIn` (exact texts), an IQ the send makes first (`IqError`), and
/// our own steps before the send. A socket or encrypt-and-send error may
/// have let it out. Anything else is final, and never sent again either.
/// `send_texts_are_classified_by_their_typed_source` pins these texts to the
/// library's error variants.
fn fault(error: &str) -> Fault {
    const BEFORE_SEND: [&str; 3] = [
        "IQ request failed: ",
        "Could not save the group message recipients",
        "The application is shutting down",
    ];
    const MAY_HAVE_LEFT: [&str; 2] = ["socket error: ", "encrypt/send error: "];
    if sticker_pace::rate_limited(error)
        || error == "client is not connected"
        || error == "client is not logged in"
        || BEFORE_SEND.iter().any(|prefix| error.starts_with(prefix))
    {
        Fault::Temporary
    } else if MAY_HAVE_LEFT.iter().any(|prefix| error.starts_with(prefix)) {
        Fault::Unknown
    } else {
        Fault::Final
    }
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

/// What the pacing measures of a job: its text or caption, or its file.
fn outgoing(job: &HttpJob) -> Outgoing<'_> {
    let body = job.body.as_deref();
    match job.kind {
        Kind::Text => Outgoing::Text(body.unwrap_or_default()),
        Kind::Image => Outgoing::Photo { caption: body },
        Kind::Video => Outgoing::Video { caption: body },
        Kind::Audio => Outgoing::Audio,
        Kind::Voice => Outgoing::Voice,
    }
}

/// A stored plan as the API shows it, with its preparation's end.
fn planned(plan: &Plan, prepared_at: i64) -> Pacing {
    let c = plan.components;
    Pacing {
        prep_started_at: Some(plan.started_at),
        prepared_at: Some(prepared_at),
        read_source: Some(if plan.read_messages > 0 {
            "archive"
        } else {
            "none"
        }),
        read_words: Some(plan.read_words),
        read_messages: Some(plan.read_messages),
        capped: Some(plan.capped),
        no_history: Some(plan.new_chat),
        components_ms: Some(ComponentsMs {
            read: c.read,
            think: c.think,
            reflect: c.reflect,
            typing: c.typing,
            correct: c.correct,
            media: c.media,
        }),
        ..Pacing::default()
    }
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
                let job = self.enqueue_http_job(message, limit);
                if job.is_ok() {
                    self.pump_http_api();
                }
                let job = job.map(|job| self.http_view(&job));
                let _ = reply.send(job);
            }
            Request::Status { id, reply } => {
                let job = match self.archive.http_job(&id) {
                    Ok(job) => Ok(job.map(|job| self.http_view(&job))),
                    Err(_) => Err(StorageFailed),
                };
                let _ = reply.send(job);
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
                    // Nothing was sent: an upload that timed out may work later.
                    let fault = match fault(&error) {
                        Fault::Unknown => Fault::Temporary,
                        fault => fault,
                    };
                    self.finish_http_job(&job, Some((&error, fault)));
                }
            }
            Request::Pacing(config) => match Pacer::new(*config, TimeZone::system()) {
                // Without the head's work stored, the new days could count it
                // again: the settings in force stay until it can be.
                Ok(pacer) if self.checkpoint_http_head(&pacer) => {
                    self.http_queue.pacer = Some(pacer);
                    self.pump_http_api();
                }
                Ok(_) => log::warn!(
                    "HTTP API pacing settings kept: the head's progress could not be stored"
                ),
                Err(error) => log::warn!(
                    "HTTP API pacing settings refused: `{}` is invalid",
                    error.field()
                ),
            },
            Request::Wake => {
                self.http_queue.wake = None;
                self.pump_http_api();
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
        self.finish_http_job(&job, error.map(|error| (error, fault(error))));
    }

    /// The worker's clock. While the head waits for its armed wake there is
    /// nothing to look at; any change wakes the queue on its own.
    pub(super) fn tick_http_api(&mut self) {
        let wall = self.http_wall();
        if self
            .http_queue
            .wake
            .as_ref()
            .is_some_and(|(at, _)| wall < *at)
        {
            return;
        }
        self.pump_http_api();
    }

    /// Moves the head along: starts its preparation, waits for its send
    /// time, or reserves and sends it. Called on every change, on the
    /// head's wake and on the worker's clock.
    pub(super) fn pump_http_api(&mut self) {
        self.recover_http_jobs();
        if self.http_queue.active.is_some() {
            return;
        }
        let online = self.connected_client().is_some();
        match self.http_turn(online) {
            Turn::Idle => self.disarm_http_wake(),
            Turn::Wait(at) => self.arm_http_wake(at),
            Turn::Settled => self.pump_http_api(),
            Turn::Send(job) => {
                self.disarm_http_wake();
                self.send_http_job(*job);
            }
        }
    }

    /// Decides the head's next step from what the archive holds, and
    /// writes the step's state: a new plan, or the reservation.
    fn http_turn(&mut self, online: bool) -> Turn {
        let Some(pacer) = self.http_queue.pacer.clone() else {
            return Turn::Idle;
        };
        let wall = self.http_wall();
        let clock = self.http_clock();
        let Some(now) = clock.now(wall) else {
            // Set back: nothing is scheduled until the wall clock catches up.
            return Turn::Wait(clock.high_water());
        };
        let Ok(Some(job)) = self.archive.http_job_head() else {
            return Turn::Idle;
        };
        if job.state != State::Queued {
            return Turn::Idle;
        }
        if let Some(refusal) = self.http_refusal(&job.chat) {
            self.settle_http_job(job, Some((refusal, Fault::Final)));
            return Turn::Settled;
        }
        let Some(seed) = self.http_rest_seed() else {
            return Turn::Idle;
        };
        let plan = match self.archive.http_plan(&job.id) {
            Ok(Some(plan)) => plan,
            Ok(None) => match self.start_http_plan(&pacer, &job, now, seed) {
                Some(plan) => plan,
                None => return Turn::Idle,
            },
            Err(_) => return Turn::Idle,
        };
        // Computed again right before the reservation, from the current
        // limits: a tighter setting holds a prepared head.
        let Some(schedule) = self.http_schedule(&pacer, &job, &plan, now, seed) else {
            return Turn::Idle;
        };
        if !schedule.is_due(now) {
            return Turn::Wait(schedule.at);
        }
        if !online {
            // Waits for the connection; spends no attempt and no send.
            return Turn::Idle;
        }
        match self.archive.reserve_http_send(&job.id, &job.chat, now) {
            Ok(true) => {}
            _ => return Turn::Idle,
        }
        match self.archive.http_job(&job.id) {
            Ok(Some(job)) => Turn::Send(Box::new(job)),
            _ => Turn::Idle,
        }
    }

    /// Why the head cannot be sent at all, if it cannot.
    fn http_refusal(&self, chat: &str) -> Option<&'static str> {
        if Self::jid_of(chat).is_none() {
            Some("The destination is not a WhatsApp chat.")
        } else if self.blocklist.contains(&self.canonical_str(chat)) {
            Some("The contact is blocked.")
        } else {
            None
        }
    }

    /// The head starts preparing: plans it once and stores the plan with
    /// the received messages it read and, for a new account, the profile.
    fn start_http_plan(
        &mut self,
        pacer: &Pacer,
        job: &HttpJob,
        now: i64,
        seed: RestSeed,
    ) -> Option<Plan> {
        let start = pacer.start_at(now, seed);
        let window = pacer.context_window(start);
        // An unreadable archive reads as nothing new.
        let read: Vec<ContextMessage> = self
            .archive
            .http_unseen_context(
                &job.chat,
                window.start().div_euclid(1000),
                window.end().div_euclid(1000),
            )
            .unwrap_or_default();
        let mut context = Context::new();
        for message in &read {
            context.add(&message.text);
        }
        // Unknown counts as new: the penalty only ever waits longer.
        let new_chat = self.archive.http_chat_is_new(&job.chat).unwrap_or(true);
        let (profile, drawn) = match self.archive.http_pacing_profile().ok().flatten() {
            Some(stored) => (Profile::from_permille(stored), None),
            None => {
                let profile = Profile::draw(pacer.config(), &mut *self.http_queue.rng);
                (profile, Some(profile.permille()))
            }
        };
        let draft = Draft {
            message: outgoing(job),
            context: &context,
            new_chat,
        };
        let plan = pacer.plan(start, &draft, profile, &mut *self.http_queue.rng);
        if self
            .archive
            .start_http_plan(&job.id, &job.chat, &plan, &read, drawn, now)
            .is_err()
        {
            log::warn!("could not store the plan of HTTP API job {}", job.id);
            return None;
        }
        log::info!(
            "HTTP API job {} is preparing for {} ms",
            job.id,
            plan.ready_at - plan.started_at
        );
        Some(plan)
    }

    /// When the head may be sent, from the archive's sends.
    fn http_schedule(
        &self,
        pacer: &Pacer,
        job: &HttpJob,
        plan: &Plan,
        now: i64,
        seed: RestSeed,
    ) -> Option<Schedule> {
        let account = self
            .archive
            .http_sends_since(now - crate::archive::SENDS_KEPT_MS)
            .ok()?;
        let last_in_chat = self.archive.http_last_send_in(&job.chat).ok()?;
        let sends = Sends {
            account: &account,
            last_in_chat,
        };
        Some(pacer.schedule(plan, &sends, job.retry_at, now, seed))
    }

    /// The seed of the account's rest days: stored, or drawn once and
    /// stored now. `None` while it cannot be stored, so a restart never
    /// draws other days.
    fn http_rest_seed(&mut self) -> Option<RestSeed> {
        if let Some(seed) = self.http_queue.rest_seed {
            return Some(seed);
        }
        let seed = match self.archive.http_rest_seed() {
            Ok(Some(bits)) => RestSeed::from_bits(bits),
            Ok(None) => {
                let seed = RestSeed::draw(&mut *self.http_queue.rng);
                if self.archive.set_http_rest_seed(seed.bits()).is_err() {
                    log::warn!("could not store the HTTP API rest seed");
                    return None;
                }
                seed
            }
            Err(_) => return None,
        };
        self.http_queue.rest_seed = Some(seed);
        Some(seed)
    }

    /// The settings are about to change: stores the work the head's
    /// preparation has done under the current ones, so new rest days count
    /// only the work left. True when nothing needed storing or it was
    /// stored; false when the archive could not be read or written.
    fn checkpoint_http_head(&mut self, next: &Pacer) -> bool {
        let Some(current) = self.http_queue.pacer.clone() else {
            return true;
        };
        if current.config() == next.config() && current.zone() == next.zone() {
            return true;
        }
        let (Ok(seed), Ok(head)) = (self.archive.http_rest_seed(), self.archive.http_job_head())
        else {
            return false;
        };
        let (Some(seed), Some(job)) = (seed, head) else {
            // No seed yet: nothing has prepared. No head: nothing prepares.
            return true;
        };
        let plan = match self.archive.http_plan(&job.id) {
            Ok(Some(plan)) if job.state == State::Queued => plan,
            Ok(_) => return true,
            Err(_) => return false,
        };
        let now = self.http_now();
        let checkpoint = current.checkpoint(&plan, now, RestSeed::from_bits(seed));
        if checkpoint == plan {
            return true;
        }
        let stored = self
            .archive
            .checkpoint_http_plan(&job.id, &checkpoint, now)
            .is_ok();
        if !stored {
            log::warn!("could not store the progress of HTTP API job {}", job.id);
        }
        stored
    }

    /// Wakes the queue at scheduler time `at`, by the monotonic clock.
    fn arm_http_wake(&mut self, at: i64) {
        if self
            .http_queue
            .wake
            .as_ref()
            .is_some_and(|(armed, _)| *armed == at)
        {
            return;
        }
        self.disarm_http_wake();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        // At most a day: a head held for good (no time awake) looks again.
        let delay = u64::try_from(at.saturating_sub(self.http_wall()))
            .unwrap_or(0)
            .min(24 * 60 * 60 * 1000)
            + 1;
        let commands = self.commands.clone();
        let task = runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            let _ = commands.send(Command::HttpApi(Request::Wake));
        });
        self.http_queue.wake = Some((at, task.abort_handle()));
    }

    fn disarm_http_wake(&mut self) {
        if let Some((_, task)) = self.http_queue.wake.take() {
            task.abort();
        }
    }

    /// The wall clock, in milliseconds since the Unix epoch.
    fn http_wall(&self) -> i64 {
        #[cfg(test)]
        if let Some(wall) = self.http_queue.wall {
            return wall;
        }
        now_ms()
    }

    fn http_clock(&mut self) -> &mut Clock {
        let archive = &self.archive;
        self.http_queue
            .clock
            .get_or_insert_with(|| Clock::new(archive.http_pacing_high_water().unwrap_or(0)))
    }

    /// The scheduler's time: the wall clock, never earlier than before.
    fn http_now(&mut self) -> i64 {
        let wall = self.http_wall();
        let clock = self.http_clock();
        clock.now(wall).unwrap_or(clock.high_water())
    }

    /// The job as the API shows it, with its pacing.
    fn http_view(&mut self, job: &HttpJob) -> Job {
        let mut view = job.view();
        view.pacing = self.http_pacing(job);
        view
    }

    fn http_pacing(&mut self, job: &HttpJob) -> Option<Pacing> {
        let plan = self.archive.http_plan(&job.id).ok().flatten();
        // A view draws nothing: without a stored seed there is no rest yet.
        let seed = self
            .http_queue
            .rest_seed
            .or_else(|| Some(RestSeed::from_bits(self.archive.http_rest_seed().ok()??)));
        let pacer = self.http_queue.pacer.clone();
        let prepared_at = |plan: &Plan| match (&pacer, seed) {
            (Some(pacer), Some(seed)) => pacer.prepared_at(plan, seed),
            _ => plan.ready_at,
        };
        if job.state != State::Queued {
            return plan.as_ref().map(|plan| planned(plan, prepared_at(plan)));
        }
        let mut pacing = plan
            .as_ref()
            .map(|plan| planned(plan, prepared_at(plan)))
            .unwrap_or_default();
        let head = self
            .archive
            .http_job_head()
            .ok()
            .flatten()
            .is_some_and(|head| head.id == job.id);
        if !head {
            pacing.phase = Some(Phase::WaitingTurn);
            return Some(pacing);
        }
        let wall = self.http_wall();
        let high_water = self.http_clock().high_water();
        let now = wall.max(high_water);
        if let (Some(pacer), Some(seed)) = (&pacer, seed) {
            pacing.rest = pacer.rest_at(now, seed).map(|rest| RestNow {
                kind: rest.kind.as_str(),
                until: rest.until,
            });
        }
        let schedule = pacer
            .zip(seed)
            .zip(plan)
            .and_then(|((pacer, seed), plan)| self.http_schedule(&pacer, job, &plan, now, seed));
        let Some(schedule) = schedule else {
            // Not planned yet: the settings have not arrived, or the clock
            // was set back before the head could start.
            pacing.phase = Some(Phase::Preparing);
            pacing.blocked_by = (wall < high_water).then_some("clock");
            return Some(pacing);
        };
        pacing.phase = Some(if job.retry_at.is_some_and(|at| at > now) {
            Phase::Backoff
        } else if now < schedule.prepared_at {
            Phase::Preparing
        } else {
            Phase::WaitingLimits
        });
        pacing.send_at = Some(schedule.at);
        pacing.blocked_by = Some(if self.connected_client().is_none() {
            "offline"
        } else if wall < high_water {
            "clock"
        } else {
            schedule.blocked_by.as_str()
        });
        Some(pacing)
    }

    /// Sends a reserved job: its attempt and its send are already counted.
    fn send_http_job(&mut self, job: HttpJob) {
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&job.chat)) else {
            self.settle_http_job(job, Some(("Not connected to WhatsApp", Fault::Temporary)));
            return self.pump_http_api();
        };
        log::info!(
            "HTTP API job {} is sending (attempt {})",
            job.id,
            job.attempts
        );
        // An earlier try that WhatsApp refused left its message archived.
        let earlier = job.message_id.clone();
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

    fn enqueue_http_job(&mut self, message: NewMessage, limit: usize) -> Result<HttpJob, Refused> {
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
                Ok(Some(existing)) => return Ok(existing),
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
        let now = self.http_wall();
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
            failure: None,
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
        Ok(job)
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
            return Err(NotCancelled::TooLate(Box::new(self.http_view(&job))));
        }
        let unchanged = self.http_view(&job);
        job.state = State::Cancelled;
        job.retry_at = None;
        let now = self.http_now();
        job.updated_at = now;
        let file = job.file.take();
        if self.archive.update_http_job_at(&job, now).is_err() {
            return Err(NotCancelled::TooLate(Box::new(unchanged)));
        }
        if let Some(file) = file {
            let _ = std::fs::remove_file(file);
        }
        log::info!("HTTP API job {id} cancelled");
        // A cancelled head hands over at once: the next job starts preparing
        // now. Its context and its sends stay spent.
        self.pump_http_api();
        Ok(self.http_view(&job))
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
            let now = self.http_now();
            stored.updated_at = now;
            let _ = self.archive.update_http_job_at(&stored, now);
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
            // Nothing was sent: a retry uploads again.
            self.finish_http_job(job, Some(("Not connected to WhatsApp", Fault::Temporary)));
            return;
        }
        self.http_job_has_message(job, row.id.clone());
        self.outbound(chat, row, raw, None);
    }

    /// Ends the job in flight and starts the next.
    fn finish_http_job(&mut self, job: &str, failed: Option<(&str, Fault)>) {
        self.http_queue.active = None;
        if let Ok(Some(stored)) = self.archive.http_job(job) {
            self.settle_http_job(stored, failed);
        }
        self.pump_http_api();
    }

    /// Records how a try ended: sent, queued again with backoff after a
    /// temporary failure, or failed. The job keeps its plan, its draws and
    /// its message id; its send stays counted.
    fn settle_http_job(&mut self, mut job: HttpJob, failed: Option<(&str, Fault)>) {
        let now = self.http_now();
        job.updated_at = now;
        job.retry_at = None;
        match failed {
            None => {
                job.state = State::Sent;
                job.error = None;
                job.failure = None;
            }
            Some((error, fault)) => {
                // Kept on a retry: it sends this message again, under its id.
                job.error = Some(error.to_owned());
                let retry = (fault == Fault::Temporary)
                    .then(|| self.http_queue.pacer.as_ref()?.retry_at(job.attempts, now))
                    .flatten();
                match (fault, retry) {
                    (Fault::Temporary, Some(at)) => {
                        job.state = State::Queued;
                        job.retry_at = Some(at);
                    }
                    (Fault::Temporary, None) => {
                        job.state = State::Failed;
                        job.failure = Some(Failure::RetriesExhausted);
                    }
                    (Fault::Unknown, _) => {
                        job.state = State::Failed;
                        job.failure = Some(Failure::OutcomeUnknown);
                    }
                    (Fault::Final, _) => {
                        job.state = State::Failed;
                        job.failure = Some(Failure::Rejected);
                    }
                }
            }
        }
        if job.state.is_final()
            && let Some(file) = job.file.take()
        {
            let _ = std::fs::remove_file(file);
        }
        match job.failure {
            Some(failure) => log::info!("HTTP API job {} failed ({})", job.id, failure.as_str()),
            None => log::info!("HTTP API job {} is {}", job.id, job.state.as_str()),
        }
        if self.archive.update_http_job_at(&job, now).is_err() {
            log::warn!("could not store how HTTP API job {} ended", job.id);
        }
    }

    /// Unlinking: the account's queue goes with its archive. Its jobs, their
    /// uploads and the pacing's history are deleted, and a send in flight is
    /// forgotten; the settings stay for the next account.
    pub(super) fn forget_http_queue(&mut self) {
        self.disarm_http_wake();
        if let Err(error) = self.archive.clear_http_queue() {
            log::warn!("could not clear the HTTP API queue: {error}");
        }
        match std::fs::remove_dir_all(self.http_upload_dir()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                log::warn!("could not delete the HTTP API uploads: {error}");
            }
            _ => {}
        }
        let pacer = self.http_queue.pacer.take();
        self.http_queue = HttpQueue {
            pacer,
            ..HttpQueue::default()
        };
    }

    /// Once per run: settles jobs an earlier run left sending, by what the
    /// archive says of their message, and drops finished jobs past
    /// [`KEEP_FINISHED_MS`] with what the pacing no longer needs.
    fn recover_http_jobs(&mut self) {
        if std::mem::replace(&mut self.http_queue.recovered, true) {
            return;
        }
        for job in self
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
            let failed = (!went_out).then_some((MAYBE_SENT, Fault::Unknown));
            self.settle_http_job(job, failed);
        }
        let now = self.http_now();
        for file in self
            .archive
            .prune_http_jobs(now - KEEP_FINISHED_MS)
            .unwrap_or_default()
        {
            let _ = std::fs::remove_file(file);
        }
        let _ = self.archive.prune_http_pacing(now);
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

    /// Draws the lowest value, as the pacing's minimum.
    struct Lowest;

    impl Random for Lowest {
        fn between(&mut self, min: u32, _max: u32) -> u32 {
            min
        }
    }

    /// Fails a test that draws again.
    struct NoDraws;

    impl Random for NoDraws {
        fn between(&mut self, _min: u32, _max: u32) -> u32 {
            panic!("a stored plan was drawn again");
        }
    }

    fn at(text: &str) -> i64 {
        text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }

    /// The defaults with sleep and breaks off: only the quiet window rests.
    /// The tests of the limits use it; the rest's own tests come last.
    fn limits() -> send_pacing::Config {
        let mut config = send_pacing::Config::default();
        config.rest = false;
        config
    }

    /// Paces `worker` with `config` in UTC, the lowest draws, and the wall
    /// clock at `wall`.
    fn paced(worker: &mut Worker, config: send_pacing::Config, wall: i64) {
        worker.http_queue.pacer = Some(Pacer::new(config, TimeZone::UTC).unwrap());
        worker.http_queue.rng = Box::new(Lowest);
        worker.http_queue.wall = Some(wall);
    }

    /// The head's next step at `wall`.
    fn turn(worker: &mut Worker, wall: i64, online: bool) -> Turn {
        worker.http_queue.wall = Some(wall);
        worker.http_turn(online)
    }

    /// Ends the reserved `job`'s send, as WhatsApp's answer would.
    fn answer(worker: &mut Worker, job: &HttpJob, error: Option<&str>) {
        let message = format!("m-{}", job.id);
        worker.http_queue.active = Some(Active {
            job: job.id.clone(),
            message: None,
        });
        worker.http_job_has_message(&job.id, message.clone());
        worker.http_api_sent(&message, error);
    }

    /// Steps the head until it is reserved, moving the wall clock to each
    /// wait's end; returns the job and the time.
    fn until_reserved(worker: &mut Worker, mut wall: i64) -> (HttpJob, i64) {
        for _ in 0..10 {
            match turn(worker, wall, true) {
                Turn::Wait(at) => {
                    assert!(at > wall, "a wait moves time on");
                    wall = at;
                }
                Turn::Send(job) => return (*job, wall),
                other => panic!("unexpected {other:?}"),
            }
        }
        panic!("never reserved");
    }

    /// A chat with history: one message of ours, long ago.
    fn with_history(worker: &mut Worker, number: &str) -> String {
        let chat = format!("{number}@s.whatsapp.net");
        worker.archive.ensure_chat(&chat, "Peer").unwrap();
        worker
            .archive
            .insert_message(&row(&chat, "old", 1, "earlier", true), None)
            .unwrap();
        chat
    }

    fn row(chat: &str, id: &str, timestamp: i64, text: &str, from_me: bool) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: if from_me { "me" } else { "peer" }.into(),
            sender_name: None,
            from_me,
            timestamp,
            content: Content::text(text),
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

    fn plan_of(worker: &Worker, job: &str) -> Plan {
        worker
            .archive
            .http_plan(job)
            .unwrap()
            .expect("the job was planned")
    }

    fn status(worker: &mut Worker, id: &str) -> Job {
        let (reply, mut answer) = oneshot::channel();
        worker.http_api(Request::Status {
            id: id.into(),
            reply,
        });
        answer.try_recv().unwrap().unwrap().expect("the job exists")
    }

    fn cancel(worker: &mut Worker, id: &str) -> Result<Job, NotCancelled> {
        let (reply, mut answer) = oneshot::channel();
        worker.http_api(Request::Cancel {
            id: id.into(),
            reply,
        });
        answer.try_recv().unwrap()
    }

    #[test]
    fn fifty_texts_are_reserved_at_the_paced_times() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t0 = at("2026-01-01T10:00:00Z");
        paced(&mut worker, limits(), t0);
        let mut jobs = Vec::new();
        for n in 0..50 {
            let chat = with_history(&mut worker, &format!("55119999{n:05}"));
            let mut message = text(&chat, None);
            message.text = Some("ok".into());
            jobs.push(enqueue(&mut worker, message, 100).unwrap().id);
        }
        let mut wall = t0;
        let mut reserved = Vec::new();
        for (n, id) in jobs.iter().enumerate() {
            // Each job starts preparing only when the one before ended.
            let plan = plan_of(&worker, id);
            assert_eq!(plan.started_at, wall, "job {n}");
            assert_eq!(plan.ready_at - plan.started_at, 2_984);
            if let Some(next) = jobs.get(n + 1) {
                assert_eq!(worker.archive.http_plan(next).unwrap(), None);
            }
            let (job, at) = until_reserved(&mut worker, wall);
            assert_eq!(&job.id, id, "FIFO");
            assert_eq!((job.state, job.attempts), (State::Sending, 1));
            reserved.push(at - t0);
            wall = at;
            answer(&mut worker, &job, None);
            assert_eq!(stored(&worker, id).state, State::Sent);
        }
        assert_eq!(reserved[0], 2_984);
        for (n, gap) in reserved.windows(2).take(29).enumerate() {
            let expected = if n % 3 == 2 { 30_000 } else { 15_000 };
            assert_eq!(gap[1] - gap[0], expected, "after send {}", n + 1);
        }
        assert_eq!(reserved[29], 572_984);
        assert_eq!(reserved[30], 3_602_984);
        assert_eq!(reserved[49], 3_977_984);
        let sends = worker.archive.http_sends_since(0).unwrap();
        assert_eq!(
            sends.iter().map(|s| s - t0).collect::<Vec<_>>(),
            reserved,
            "every reservation is stored"
        );
    }

    #[test]
    fn received_context_is_read_once_per_message() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let second = t / 1000;
        for (id, text) in [
            (
                "B1",
                "one two three four five six seven eight nine ten eleven twelve thirteen fourteen",
            ),
            (
                "B2",
                "one two three four five six seven eight nine ten eleven twelve thirteen fourteen",
            ),
            (
                "B3",
                "one two three four five six seven eight nine ten eleven twelve thirteen fourteen 👍",
            ),
        ] {
            let message = row(&chat, id, second - 60, text, false);
            worker.archive.insert_message(&message, None).unwrap();
        }
        let a = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let b = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let c = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let first = plan_of(&worker, &a.id);
        assert_eq!((first.read_words, first.read_messages), (42, 3));
        let shown = status(&mut worker, &a.id).pacing.unwrap();
        assert_eq!(shown.read_source, Some("archive"));
        assert_eq!(shown.phase, Some(Phase::Preparing));
        assert_eq!(shown.blocked_by, Some("offline"));
        // Arrives while A prepares, in the same second, with a smaller id.
        let late = row(&chat, "A0", second, "five words arrive in time", false);
        worker.archive.insert_message(&late, None).unwrap();
        // A is cancelled while preparing: B starts at once, reading only
        // the message A had not read.
        let cancelled_at = t + 1_000;
        worker.http_queue.wall = Some(cancelled_at);
        assert_eq!(cancel(&mut worker, &a.id).unwrap().state, State::Cancelled);
        let second_plan = plan_of(&worker, &b.id);
        assert_eq!(second_plan.started_at, cancelled_at);
        assert_eq!((second_plan.read_words, second_plan.read_messages), (5, 1));
        // A retry of B reads nothing again: its plan stands.
        worker.http_queue.rng = Box::new(NoDraws);
        let (job, at) = until_reserved(&mut worker, cancelled_at);
        answer(
            &mut worker,
            &job,
            Some("server error: rate-overlimit (code=429)"),
        );
        assert_eq!(plan_of(&worker, &b.id), second_plan);
        assert_eq!(stored(&worker, &b.id).retry_at, Some(at + 30_000));
        // C waits its turn, with nothing planned.
        assert_eq!(worker.archive.http_plan(&c.id).unwrap(), None);
        assert_eq!(
            status(&mut worker, &c.id).pacing.unwrap().phase,
            Some(Phase::WaitingTurn)
        );
    }

    #[test]
    fn nothing_to_read_reads_as_none() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        // A chat with no history at all, not even in the archive.
        let job = enqueue(&mut worker, text("5511999990000", None), 10).unwrap();
        let plan = plan_of(&worker, &job.id);
        assert_eq!((plan.components.read, plan.read_messages), (0, 0));
        assert!(plan.new_chat);
        let shown = status(&mut worker, &job.id).pacing.unwrap();
        assert_eq!(shown.read_source, Some("none"));
        assert_eq!(shown.no_history, Some(true));
        // Due 120 s after it is prepared; nothing else is waited for.
        let (_, reserved) = until_reserved(&mut worker, t);
        assert_eq!(reserved, plan.ready_at + 120_000);
    }

    #[test]
    fn a_tighter_limit_and_going_offline_hold_the_head_without_spending() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let first = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let other = with_history(&mut worker, "5511999990001");
        let second = enqueue(&mut worker, text(&other, None), 10).unwrap();
        let (job, sent_at) = until_reserved(&mut worker, t);
        assert_eq!(job.id, first.id);
        answer(&mut worker, &job, None);
        let Turn::Wait(due) = turn(&mut worker, sent_at, true) else {
            panic!("the second job waits");
        };
        assert_eq!(due, sent_at + 15_000);
        let plan = plan_of(&worker, &second.id);

        // Offline when due: nothing is spent, the status says why.
        assert!(matches!(turn(&mut worker, due, false), Turn::Idle));
        let held = stored(&worker, &second.id);
        assert_eq!((held.state, held.attempts), (State::Queued, 0));
        assert_eq!(worker.archive.http_sends_since(0).unwrap().len(), 1);
        assert_eq!(
            status(&mut worker, &second.id).pacing.unwrap().blocked_by,
            Some("offline")
        );

        // A tighter interval arrives before the wake: no reservation, the
        // plan untouched.
        let mut tighter = limits();
        tighter.min_account_interval_ms = 40_000;
        worker.http_queue.pacer = Some(Pacer::new(tighter, TimeZone::UTC).unwrap());
        worker.http_queue.rng = Box::new(NoDraws);
        let Turn::Wait(later) = turn(&mut worker, due, true) else {
            panic!("held by the new interval");
        };
        assert_eq!(later, sent_at + 40_000);
        let held = stored(&worker, &second.id);
        assert_eq!((held.state, held.attempts), (State::Queued, 0));
        assert_eq!(worker.archive.http_sends_since(0).unwrap().len(), 1);
        assert_eq!(plan_of(&worker, &second.id), plan);
        assert!(matches!(turn(&mut worker, later - 1, true), Turn::Wait(_)));
        assert!(matches!(turn(&mut worker, later, true), Turn::Send(_)));
    }

    #[test]
    fn cancelling_hands_over_at_once_and_refuses_a_send_in_flight() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let head = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let middle = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let last = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let head_plan = plan_of(&worker, &head.id);
        // Not the head: the head is untouched.
        worker.http_queue.wall = Some(t + 500);
        assert_eq!(
            cancel(&mut worker, &middle.id).unwrap().state,
            State::Cancelled
        );
        assert_eq!(plan_of(&worker, &head.id), head_plan);
        assert_eq!(worker.archive.http_plan(&middle.id).unwrap(), None);
        // The head itself: the next one prepares from this instant.
        worker.http_queue.wall = Some(t + 700);
        cancel(&mut worker, &head.id).unwrap();
        let plan = plan_of(&worker, &last.id);
        assert_eq!(plan.started_at, t + 700);
        // Sending: refused, unchanged.
        let (job, _) = until_reserved(&mut worker, t + 700);
        assert_eq!(job.id, last.id);
        let refused = cancel(&mut worker, &last.id);
        let Err(NotCancelled::TooLate(shown)) = refused else {
            panic!("a send in flight cannot be cancelled");
        };
        assert_eq!(shown.state, State::Sending);
        assert_eq!(stored(&worker, &last.id).state, State::Sending);
    }

    #[test]
    fn rate_limits_back_off_keep_the_plan_and_end_after_five_tries() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let job = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let plan = plan_of(&worker, &job.id);
        worker.http_queue.rng = Box::new(NoDraws);
        let mut wall = t;
        let mut waits = Vec::new();
        for attempt in 1..=5 {
            let (reserved, at) = until_reserved(&mut worker, wall);
            assert_eq!(reserved.attempts, attempt);
            let failed_at = at + 250;
            worker.http_queue.wall = Some(failed_at);
            answer(
                &mut worker,
                &reserved,
                Some("server error: rate-overlimit (code=429)"),
            );
            let row = stored(&worker, &job.id);
            assert_eq!(plan_of(&worker, &job.id), plan, "no new draws or charges");
            assert_eq!(
                row.message_id.as_deref(),
                Some(format!("m-{}", job.id).as_str())
            );
            if attempt < 5 {
                assert_eq!(row.state, State::Queued);
                waits.push(row.retry_at.unwrap() - failed_at);
                let shown = status(&mut worker, &job.id).pacing.unwrap();
                assert_eq!(shown.phase, Some(Phase::Backoff));
            } else {
                assert_eq!(row.state, State::Failed);
                assert_eq!(row.failure, Some(Failure::RetriesExhausted));
            }
            wall = failed_at;
        }
        assert_eq!(waits, [30_000, 60_000, 120_000, 240_000]);
        // Every failed try's send counts.
        assert_eq!(worker.archive.http_sends_since(0).unwrap().len(), 5);
    }

    #[test]
    fn a_final_failure_and_a_possible_send_are_never_retried() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let rejected = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let unknown = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let (job, at) = until_reserved(&mut worker, t);
        answer(
            &mut worker,
            &job,
            Some("invalid send request: bad destination"),
        );
        let row = stored(&worker, &rejected.id);
        assert_eq!(
            (row.state, row.failure),
            (State::Failed, Some(Failure::Rejected))
        );
        let (job, _) = until_reserved(&mut worker, at);
        answer(&mut worker, &job, Some("socket error: broken pipe"));
        let row = stored(&worker, &unknown.id);
        assert_eq!(
            (row.state, row.failure, row.retry_at),
            (State::Failed, Some(Failure::OutcomeUnknown), None)
        );
    }

    #[test]
    fn send_texts_are_classified_by_their_typed_source() {
        use whatsapp_rust::{
            ClientError, InvalidSendRequest, IqError, RecipientRequirement, SendError,
        };
        let text = |error: SendError| error.to_string();
        assert_eq!(
            fault(&text(SendError::Client(ClientError::NotConnected))),
            Fault::Temporary
        );
        assert_eq!(fault(&text(SendError::NotLoggedIn)), Fault::Temporary);
        assert_eq!(
            fault(&text(SendError::Iq(IqError::Timeout))),
            Fault::Temporary
        );
        assert_eq!(
            fault(&text(SendError::Iq(IqError::NotConnected))),
            Fault::Temporary
        );
        assert_eq!(
            fault(&text(SendError::InvalidRequest(
                InvalidSendRequest::InvalidRecipient {
                    jid: None,
                    requirement: RecipientRequirement::UserJid,
                }
            ))),
            Fault::Final
        );
        assert_eq!(
            fault("server error: rate-overlimit (code=429)"),
            Fault::Temporary
        );
        assert_eq!(
            fault("Could not save the group message recipients"),
            Fault::Temporary
        );
        assert_eq!(fault("socket error: connection reset"), Fault::Unknown);
        // Only the exact text is the variant: anything else may have left.
        assert_eq!(
            fault("socket error: client is not connected"),
            Fault::Unknown
        );
        assert_eq!(fault("contact is blocked"), Fault::Final);
    }

    #[test]
    fn a_restart_keeps_the_plan_and_frees_only_the_head() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let head = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let next = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let plan = plan_of(&worker, &head.id);
        // A new run, before the head is prepared: same plan, no draw.
        let pacer = worker.http_queue.pacer.clone();
        worker.http_queue = HttpQueue::default();
        worker.http_queue.pacer = pacer.clone();
        worker.http_queue.rng = Box::new(NoDraws);
        assert!(
            matches!(turn(&mut worker, t + 1_000, true), Turn::Wait(at) if at == plan.ready_at)
        );
        // Another run long after: the head goes, once; the next one then
        // prepares from scratch.
        worker.http_queue = HttpQueue::default();
        worker.http_queue.pacer = pacer;
        worker.http_queue.rng = Box::new(NoDraws);
        let much_later = t + 6 * 60 * 60 * 1000;
        let Turn::Send(job) = turn(&mut worker, much_later, true) else {
            panic!("the prepared head is due");
        };
        assert_eq!(job.id, head.id);
        worker.http_queue.rng = Box::new(Lowest);
        answer(&mut worker, &job, None);
        let next_plan = plan_of(&worker, &next.id);
        assert_eq!(next_plan.started_at, much_later);
        let Turn::Wait(due) = turn(&mut worker, much_later, true) else {
            panic!("the next job prepares and waits");
        };
        assert_eq!(due, much_later + 60_000, "and pays the chat's interval");
    }

    #[test]
    fn the_clock_set_back_holds_the_queue_and_a_jump_frees_only_the_head() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let first_chat = with_history(&mut worker, "5511999990000");
        let second_chat = with_history(&mut worker, "5511999990001");
        let head = enqueue(&mut worker, text(&first_chat, None), 10).unwrap();
        let next = enqueue(&mut worker, text(&second_chat, None), 10).unwrap();
        let ready = plan_of(&worker, &head.id).ready_at;
        // An hour back, even past the head's ready time from there: held at
        // the high-water mark, nothing written.
        assert!(matches!(turn(&mut worker, t - 3_600_000, true), Turn::Wait(at) if at == t));
        assert!(matches!(turn(&mut worker, t - 1, true), Turn::Wait(at) if at == t));
        assert_eq!(plan_of(&worker, &head.id).ready_at, ready);
        assert!(worker.archive.http_sends_since(0).unwrap().is_empty());
        // A day forward: only the head goes.
        let day = t + 24 * 60 * 60 * 1000;
        let Turn::Send(job) = turn(&mut worker, day, true) else {
            panic!("the head is due");
        };
        assert_eq!(job.id, head.id);
        answer(&mut worker, &job, None);
        let next_plan = plan_of(&worker, &next.id);
        assert_eq!(next_plan.started_at, day);
        let Turn::Wait(due) = turn(&mut worker, day, true) else {
            panic!("the next job pays its preparation and interval");
        };
        assert_eq!(due, day + 15_000);
        assert!(due >= next_plan.ready_at);
    }

    #[test]
    fn a_restart_after_a_jump_keeps_the_clock_mark_of_any_state_change() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let job = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        // The clock jumps an hour on, and the only change then is a cancel.
        let jumped = t + 3_600_000;
        worker.http_queue.wall = Some(jumped);
        cancel(&mut worker, &job.id).unwrap();
        assert_eq!(worker.archive.http_pacing_high_water().unwrap(), jumped);
        // A new run with the clock back where it was: nothing is planned or
        // sent until it passes the mark.
        let pacer = worker.http_queue.pacer.clone();
        worker.http_queue = HttpQueue::default();
        worker.http_queue.pacer = pacer;
        worker.http_queue.rng = Box::new(NoDraws);
        worker.http_queue.wall = Some(t);
        let again = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        assert_eq!(worker.archive.http_plan(&again.id).unwrap(), None);
        assert!(matches!(turn(&mut worker, jumped - 1, true), Turn::Wait(at) if at == jumped));
        let shown = status(&mut worker, &again.id).pacing.unwrap();
        assert_eq!(
            (shown.phase, shown.blocked_by),
            (Some(Phase::Preparing), Some("clock"))
        );
    }

    #[tokio::test]
    async fn unlinking_forgets_the_queue_its_uploads_and_its_pacing() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let photo = NewMessage {
            to: chat.clone(),
            kind: Kind::Image,
            text: Some("caption".into()),
            file: Some(Upload {
                name: "p.jpg".into(),
                mime: "image/jpeg".into(),
                bytes: vec![1],
            }),
            idempotency_key: None,
        };
        let first = enqueue(&mut worker, photo, 10).unwrap();
        let second = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let upload = stored(&worker, &first.id).file.unwrap();
        let (job, _) = until_reserved(&mut worker, t);
        worker.http_queue.active = Some(Active {
            job: job.id.clone(),
            message: None,
        });
        worker.on_logged_out().await;
        assert_eq!(worker.archive.http_job(&first.id).unwrap(), None);
        assert_eq!(worker.archive.http_job(&second.id).unwrap(), None);
        assert_eq!(worker.archive.http_plan(&first.id).unwrap(), None);
        assert!(worker.archive.http_sends_since(0).unwrap().is_empty());
        assert_eq!(worker.archive.http_pacing_profile().unwrap(), None);
        assert!(!upload.exists(), "the upload is deleted");
        assert!(worker.http_queue.active.is_none());
        assert!(worker.http_queue.pacer.is_some(), "the settings stay");
        assert_eq!(worker.archive.http_rest_seed().unwrap(), None);
        assert_eq!(worker.http_queue.rest_seed, None, "the rest days go too");
    }

    #[test]
    fn accounts_pace_independently() {
        let (mut one, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let (mut two, _events2, _commands2, _wa2) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        for worker in [&mut one, &mut two] {
            paced(worker, limits(), t);
            let chat = with_history(worker, "5511999990000");
            enqueue(worker, text(&chat, None), 10).unwrap();
            enqueue(worker, text(&chat, None), 10).unwrap();
        }
        let (first, at_one) = until_reserved(&mut one, t);
        answer(&mut one, &first, None);
        // The first account's send holds nothing in the second.
        let (_, at_two) = until_reserved(&mut two, t);
        assert_eq!(at_one, at_two);
        assert_eq!(two.archive.http_sends_since(0).unwrap(), [at_two]);
    }

    #[test]
    fn a_photo_costs_its_preparation_not_typing() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T12:00:00Z");
        paced(&mut worker, limits(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let photo = NewMessage {
            to: chat,
            kind: Kind::Image,
            text: None,
            file: Some(Upload {
                name: "p.jpg".into(),
                mime: "image/jpeg".into(),
                bytes: vec![1],
            }),
            idempotency_key: None,
        };
        let job = enqueue(&mut worker, photo, 10).unwrap();
        let components = plan_of(&worker, &job.id).components;
        // think + media at 900 × 850 ‰.
        assert_eq!(
            components,
            send_pacing::Components {
                think: 1_530,
                media: 3_060,
                ..Default::default()
            }
        );
        assert_eq!(
            status(&mut worker, &job.id)
                .pacing
                .unwrap()
                .components_ms
                .unwrap()
                .media,
            3_060
        );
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
        assert_eq!(lost.failure, Some(Failure::OutcomeUnknown));
    }

    /// The rest days the lowest draws give (seed 0) in UTC, by the defaults.
    fn rest_days() -> (Pacer, RestSeed) {
        (
            Pacer::new(send_pacing::Config::default(), TimeZone::UTC).unwrap(),
            RestSeed::from_bits(0),
        )
    }

    /// A text of 40 words that takes over a minute to prepare.
    fn long_text(chat: &str) -> NewMessage {
        NewMessage {
            text: Some("palavra ".repeat(40)),
            ..text(chat, None)
        }
    }

    #[test]
    fn a_break_holds_the_heads_preparation_and_a_restart_resumes_it() {
        let (pacer, seed) = rest_days();
        let day = at("2026-01-01T08:00:00Z");
        // A short break on its own, with free time before and after it.
        let short = pacer
            .rests(day, day + 14 * 3_600_000, seed)
            .into_iter()
            .find(|rest| {
                rest.kind == send_pacing::RestKind::ShortBreak
                    && pacer.rest_at(rest.from, seed) == Some(*rest)
                    && pacer.rests(rest.from - 60_000, rest.from, seed).is_empty()
                    && pacer
                        .rests(rest.until, rest.until + 600_000, seed)
                        .is_empty()
            })
            .expect("a short break that day");
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = short.from - 20_000;
        paced(&mut worker, send_pacing::Config::default(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let job = enqueue(&mut worker, long_text(&chat), 10).unwrap();
        assert_eq!(
            worker.archive.http_rest_seed().unwrap(),
            Some(0),
            "drawn once"
        );
        let plan = plan_of(&worker, &job.id);
        assert_eq!(plan.started_at, t);
        let work = plan.work_ms() as i64;
        assert!(work > 20_000);
        // Twenty seconds before the break, the rest after it.
        let ready = short.until + work - 20_000;

        worker.http_queue.wall = Some(short.from + 1_000);
        let pacing = status(&mut worker, &job.id).pacing.unwrap();
        assert_eq!(pacing.phase, Some(Phase::Preparing));
        assert_eq!(
            pacing.rest,
            Some(RestNow {
                kind: "short_break",
                until: short.until
            })
        );
        assert_eq!(pacing.prepared_at, Some(ready));
        assert_eq!(pacing.send_at, Some(ready));

        // A new run inside the break: the same plan and days, nothing drawn,
        // nothing read again.
        let paced_by = worker.http_queue.pacer.clone();
        worker.http_queue = HttpQueue::default();
        worker.http_queue.pacer = paced_by;
        worker.http_queue.rng = Box::new(NoDraws);
        assert!(
            matches!(turn(&mut worker, short.from + 1_000, true), Turn::Wait(at) if at == ready)
        );
        assert_eq!(plan_of(&worker, &job.id), plan);
        let (sent, at) = until_reserved(&mut worker, short.from + 1_000);
        assert_eq!((sent.id, at), (job.id, ready));
    }

    #[test]
    fn a_head_due_while_offline_waits_for_the_break_it_reconnects_in() {
        let (pacer, seed) = rest_days();
        let day = at("2026-01-01T08:00:00Z");
        let short = pacer
            .rests(day, day + 14 * 3_600_000, seed)
            .into_iter()
            .find(|rest| {
                rest.kind == send_pacing::RestKind::ShortBreak
                    && pacer.rests(rest.from - 120_000, rest.from, seed).is_empty()
            })
            .unwrap();
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = short.from - 60_000;
        paced(&mut worker, send_pacing::Config::default(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let job = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let prepared = plan_of(&worker, &job.id);
        assert!(prepared.ready_at < short.from, "due before the break");
        // Offline when due: nothing spent.
        assert!(matches!(
            turn(&mut worker, prepared.ready_at, false),
            Turn::Idle
        ));
        // Back online inside the break: it waits for the break's end.
        let back = short.from + 1_000;
        let Turn::Wait(at) = turn(&mut worker, back, true) else {
            panic!("nothing is sent during a break");
        };
        assert!(at >= short.until);
        assert!(worker.archive.http_sends_since(0).unwrap().is_empty());
        let (sent, sent_at) = until_reserved(&mut worker, back);
        assert_eq!((sent.id, sent_at), (job.id, at));
        assert_eq!(pacer.rest_at(sent_at, seed), None);
    }

    #[test]
    fn a_job_queued_during_lunch_starts_preparing_after_it() {
        let (pacer, seed) = rest_days();
        let day = at("2026-01-01T08:00:00Z");
        let lunch = pacer
            .rests(day, day + 14 * 3_600_000, seed)
            .into_iter()
            .find(|rest| rest.kind == send_pacing::RestKind::LongBreak)
            .unwrap();
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = lunch.from + 60_000;
        paced(&mut worker, send_pacing::Config::default(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let job = enqueue(&mut worker, text(&chat, None), 10).unwrap();
        let rest = pacer.rest_at(t, seed).unwrap();
        assert!(rest.until >= lunch.until);
        assert_eq!(plan_of(&worker, &job.id).started_at, rest.until);
        let pacing = status(&mut worker, &job.id).pacing.unwrap();
        assert_eq!(pacing.phase, Some(Phase::Preparing));
        assert_eq!(pacing.rest.map(|rest| rest.until), Some(rest.until));
        assert_eq!(pacing.prep_started_at, Some(rest.until));
        // Nothing is made up for the queue's idle lunch: it waits only for
        // its own preparation.
        let (_, sent_at) = until_reserved(&mut worker, t);
        assert_eq!(
            sent_at,
            rest.until + plan_of(&worker, &job.id).work_ms() as i64
        );
    }

    #[test]
    fn a_preparation_cut_by_the_night_resumes_in_the_morning() {
        let (pacer, seed) = rest_days();
        let t = at("2026-01-01T21:59:30Z");
        let night = pacer.rest_at(at("2026-01-01T22:00:00Z"), seed).unwrap();
        assert_eq!(night.from, at("2026-01-01T22:00:00Z"));
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        paced(&mut worker, send_pacing::Config::default(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let job = enqueue(&mut worker, long_text(&chat), 10).unwrap();
        let work = plan_of(&worker, &job.id).work_ms() as i64;
        let ready = pacer.prepared_at(&plan_of(&worker, &job.id), seed);
        assert!(
            ready >= night.until + work - 30_000,
            "30 s at night, the rest after it"
        );
        worker.http_queue.wall = Some(at("2026-01-02T03:00:00Z"));
        let pacing = status(&mut worker, &job.id).pacing.unwrap();
        assert_eq!(pacing.rest.map(|rest| rest.until), Some(night.until));
        assert_eq!(pacing.phase, Some(Phase::Preparing));
        let (_, sent_at) = until_reserved(&mut worker, at("2026-01-02T03:00:00Z"));
        assert_eq!(sent_at, ready);
        assert_eq!(pacer.rest_at(sent_at, seed), None);
    }

    #[test]
    fn new_settings_keep_the_work_a_preparation_did() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T10:00:00Z");
        paced(&mut worker, send_pacing::Config::default(), t);
        let chat = with_history(&mut worker, "5511999990000");
        let job = enqueue(&mut worker, long_text(&chat), 10).unwrap();
        let plan = plan_of(&worker, &job.id);
        worker.http_queue.wall = Some(t + 30_000);
        let mut changed = send_pacing::Config::default();
        changed.rest = false;
        worker.http_api(Request::Pacing(Box::new(changed.clone())));
        let checkpoint = plan_of(&worker, &job.id);
        assert_eq!(
            (checkpoint.resumed_at, checkpoint.done_ms),
            (t + 30_000, 30_000)
        );
        assert_eq!(checkpoint.started_at, plan.started_at, "the plan stays");
        assert_eq!(checkpoint.components, plan.components);
        // The same settings again store nothing more.
        worker.http_queue.pacer = Some(Pacer::new(changed.clone(), TimeZone::UTC).unwrap());
        worker.http_queue.wall = Some(t + 40_000);
        assert!(worker.checkpoint_http_head(&Pacer::new(changed.clone(), TimeZone::UTC).unwrap()));
        assert_eq!(plan_of(&worker, &job.id), checkpoint);
        // A checkpoint that cannot be stored keeps the settings in force.
        worker.archive.reject_http_checkpoints();
        let in_force = worker.http_queue.pacer.clone();
        worker.http_api(Request::Pacing(Box::default()));
        assert_eq!(
            worker.http_queue.pacer.as_ref().map(Pacer::config),
            in_force.as_ref().map(Pacer::config)
        );
        assert_eq!(plan_of(&worker, &job.id), checkpoint);
        let (_, sent_at) = until_reserved(&mut worker, t + 40_000);
        assert_eq!(sent_at, t + plan.work_ms() as i64);
    }

    /// Draws the highest value.
    struct Highest;

    impl Random for Highest {
        fn between(&mut self, _min: u32, max: u32) -> u32 {
            max
        }
    }

    #[test]
    fn each_account_draws_its_own_rest_days_once() {
        let (mut one, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let (mut two, _events2, _commands2, _wa2) = super::super::receipt_tests::worker();
        let t = at("2026-01-01T10:00:00Z");
        for worker in [&mut one, &mut two] {
            paced(worker, send_pacing::Config::default(), t);
        }
        two.http_queue.rng = Box::new(Highest);
        for worker in [&mut one, &mut two] {
            let chat = with_history(worker, "5511999990000");
            enqueue(worker, text(&chat, None), 10).unwrap();
        }
        assert_eq!(one.archive.http_rest_seed().unwrap(), Some(0));
        assert_eq!(two.archive.http_rest_seed().unwrap(), Some(u64::MAX));
        // A new run reads it back; nothing is drawn again.
        let pacer = two.http_queue.pacer.clone();
        two.http_queue = HttpQueue::default();
        two.http_queue.pacer = pacer;
        two.http_queue.rng = Box::new(NoDraws);
        two.http_queue.wall = Some(t);
        assert!(matches!(two.http_turn(true), Turn::Wait(_)));
        assert_eq!(
            two.http_queue.rest_seed,
            Some(RestSeed::from_bits(u64::MAX))
        );
    }
}
