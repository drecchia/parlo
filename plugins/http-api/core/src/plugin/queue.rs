//! The jobs. Each is a record and a send of the host's, whose token is the
//! job's id: asked for again with it, the host gives the send it has. So
//! nothing goes twice, wherever the plugin or Parlo ends.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use parlo_plugin_types::{
    ChatRef, Error, Existing, HttpResponse, IfParked, LookedUp, LookupPhone, Op, Owner as Whose,
    Page, Part, PartContent, Query, Record, RecordRef, SendRequest, SendStatus, SendTicket,
    SettingRef, TicketState, Withdrawn, code,
};
use serde_json::json;

use super::Core;
use crate::answer::{self, Refused, UPLOAD_BUDGET};
use crate::form::{Kind, NewMessage, destination};
use crate::host::HostCall;
use crate::job::{At, Failure, Job, Standing, State, Unsent, error_text};
use crate::tasks::Turns;

/// Followed by the job's id.
const JOBS: &str = "job/";
/// Followed by a client's idempotency key; its value is the job's id.
const KEYS: &str = "key/";
/// The name its file has in the record of a job.
const FILE: &str = "file";
const LIMIT: &str = "queue-limit";
/// Messages waiting or sending per account before `POST /v1/messages` answers
/// 429, when the setting cannot say it.
const DEFAULT_LIMIT: usize = 500;
/// Two operations each, in a batch of at most 500.
const AT_ONCE: usize = 200;
/// What is over is forgotten when the records are read, so an instance that
/// goes on for longer reads them again.
const READ_AGAIN_MS: i64 = 24 * 60 * 60 * 1000;

/// An account's jobs that are not over.
#[derive(Default)]
pub(super) struct Queue {
    /// Held while they change, so that a job is made, sent, cancelled and
    /// ended by one at a time.
    turn: Turns,
    known: RefCell<Option<Known>>,
}

struct Known {
    /// In the order they came.
    open: BTreeMap<At, Open>,
    read_at: i64,
}

#[derive(Clone, Copy)]
struct Open {
    size: u64,
    /// The host did not get it yet.
    unsent: bool,
}

pub(super) enum Found {
    Cancelled(Job, Standing),
    TooLate(Job, Standing),
    Nothing,
}

impl Queue {
    pub fn forget(&self) {
        self.known.replace(None);
    }

    fn put(&self, id: &str, job: &Job) {
        if let Some(known) = self.known.borrow_mut().as_mut() {
            let at = job.at(id);
            if job.end.is_some() {
                known.open.remove(&at);
            } else {
                known.open.insert(at, open(job));
            }
        }
    }

    fn remove(&self, id: &str, job: &Job) {
        if let Some(known) = self.known.borrow_mut().as_mut() {
            known.open.remove(&job.at(id));
        }
    }

    /// The jobs the host has, or those it does not have, oldest first.
    fn ids(&self, unsent: bool) -> Vec<String> {
        let known = self.known.borrow();
        let open = known.iter().flat_map(|known| &known.open);
        open.filter(|(_, open)| open.unsent == unsent)
            .map(|((_, _, id), _)| id.clone())
            .collect()
    }

    /// The place of a new one.
    fn next(&self) -> u64 {
        let known = self.known.borrow();
        let last = known.as_ref().and_then(|known| known.open.last_key_value());
        last.map_or(0, |((number, ..), _)| *number) + 1
    }

    fn count(&self) -> usize {
        let known = self.known.borrow();
        known.as_ref().map_or(0, |known| known.open.len())
    }

    fn bytes(&self) -> u64 {
        let known = self.known.borrow();
        let open = known.iter().flat_map(|known| known.open.values());
        open.map(|open| open.size).sum()
    }
}

fn open(job: &Job) -> Open {
    Open {
        size: job.size,
        unsent: job.unsent.is_some(),
    }
}

impl Core {
    pub(super) fn queue(&self, account: &str) -> Rc<Queue> {
        let mut queues = self.queues.borrow_mut();
        Rc::clone(queues.entry(account.to_owned()).or_default())
    }

    /// The canonical id of a destination, none when it is no person nor group.
    pub(super) async fn canonical(
        &self,
        account: &str,
        to: &str,
    ) -> Result<Option<String>, Refused> {
        let Some(to) = destination(to) else {
            return Ok(None);
        };
        let asked = HostCall::LookupPhone(LookupPhone {
            account: account.to_owned(),
            to: to.to_owned(),
            ask: false,
        });
        match self.call::<LookedUp>(asked).await {
            Ok(found) => Ok(found.chat),
            Err(error) if error.code == code::INVALID_PARAMS => Ok(None),
            Err(error) => Err(Refused::of(&error)),
        }
    }

    pub(super) async fn limit(&self) -> Result<usize, Refused> {
        let setting = HostCall::StoreSetting(SettingRef {
            key: LIMIT.to_owned(),
            chat: None,
        });
        let limit: Option<usize> = self
            .call(setting)
            .await
            .map_err(|error| Refused::of(&error))?;
        Ok(limit.unwrap_or(DEFAULT_LIMIT).max(1))
    }

    pub(super) async fn enqueue(
        &self,
        account: &str,
        to: String,
        message: NewMessage,
    ) -> Result<HttpResponse, Refused> {
        let queue = self.queue(account);
        let _turn = queue.turn.turn().await;
        let failed = |error: Error| Refused::of(&error);
        self.file_older(account).await.map_err(failed)?;
        self.load(account, &queue).await.map_err(failed)?;
        if let Some(key) = &message.key
            && let Some(id) = self.job_of(account, key).await.map_err(failed)?
        {
            if let Some((mut job, _)) = self.job(account, &id).await.map_err(failed)? {
                let standing = self.standing(account, &queue, &id, &mut job).await;
                let standing = standing.map_err(failed)?;
                return Ok(answer::accepted(account, &id, &job, &standing));
            }
            // It ended long ago, and only the daily look at the records would
            // free its key.
            let old = [(JOBS, id.clone()), (KEYS, escaped(key))];
            let old = old.map(|(of, name)| Op::Delete(at(account, of, &name)));
            self.batch(old.into()).await.map_err(failed)?;
        }

        let limit = self.limit().await?;
        let size = message.file.as_ref().map_or(0, |file| file.size);
        let no_room = || {
            if queue.count() >= limit {
                Some(Refused::QueueFull(limit))
            } else {
                (size > 0 && queue.bytes() + size > UPLOAD_BUDGET).then_some(Refused::UploadsFull)
            }
        };
        if no_room().is_some() {
            // Some may be over without this having heard.
            self.heads(account, &queue).await.map_err(failed)?;
            if let Some(refused) = no_room() {
                return Err(refused);
            }
        }

        let id = hex((self.env.random)());
        let (name, mime, blob) = match message.file {
            Some(file) => (Some(file.name), Some(file.mime), Some(file.blob)),
            None => (None, None, None),
        };
        let mut job = Job {
            to,
            kind: message.kind,
            key: message.key,
            size,
            created_at: self.now(),
            number: queue.next(),
            unsent: Some(Unsent {
                turned_on: self.turned_on().await.map_err(failed)?,
                text: message.text,
                name,
                mime,
            }),
            end: None,
        };
        if let Err(error) = self.batch(new(account, &id, &job, blob.as_deref())).await {
            // It may be there all the same.
            queue.forget();
            return Err(match error.code.as_str() {
                code::FULL => Refused::UploadsFull,
                _ => match Refused::of(&error) {
                    Refused::Storage => Refused::NotStored,
                    other => other,
                },
            });
        }
        queue.put(&id, &job);
        let kind = job.kind.as_str();
        self.note(format!("job {id} queued ({kind})"));

        // Behind one that has to wait it waits too.
        let standing = if queue.ids(true).len() > 1 {
            None
        } else {
            let sent = self.hand_over(account, &queue, &id, &mut job, blob).await;
            match sent {
                Ok(standing) => Some(standing),
                Err(error) => {
                    let refused = match error.code.as_str() {
                        code::FULL => Some(Refused::UploadsFull),
                        code::RATE_LIMITED => Some(Refused::QueueFull(limit)),
                        _ => None,
                    };
                    // Only once it is certain that it will not be sent.
                    if let Some(refused) = refused
                        && self.batch(gone(account, &id, &job)).await.is_ok()
                    {
                        queue.remove(&id, &job);
                        return Err(refused);
                    }
                    None
                }
            }
        };
        let standing = standing.unwrap_or_else(|| Standing::waiting(job.created_at));
        Ok(answer::accepted(account, &id, &job, &standing))
    }

    /// A job and how it stands.
    pub(super) async fn look_up(
        &self,
        account: &str,
        id: &str,
    ) -> Result<Option<(Job, Standing)>, Refused> {
        let failed = |error: Error| Refused::of(&error);
        self.file_older(account).await.map_err(failed)?;
        let Some((mut job, _)) = self.job(account, id).await.map_err(failed)? else {
            return Ok(None);
        };
        if let Some(end) = &job.end {
            let end = end.clone();
            return Ok(Some((job, end)));
        }
        let queue = self.queue(account);
        let _turn = queue.turn.turn().await;
        if job.unsent.is_some() {
            self.load(account, &queue).await.map_err(failed)?;
        }
        // It may have changed while this waited.
        match self.job(account, id).await.map_err(failed)? {
            Some((now, _)) => job = now,
            None => return Ok(None),
        }
        let standing = self.standing(account, &queue, id, &mut job).await;
        Ok(Some((job, standing.map_err(failed)?)))
    }

    /// Cancels a job that is not on its way yet.
    pub(super) async fn take_back(&self, account: &str, id: &str) -> Result<Found, Refused> {
        let failed = |error: Error| Refused::of(&error);
        let queue = self.queue(account);
        let _turn = queue.turn.turn().await;
        self.file_older(account).await.map_err(failed)?;
        let Some((mut job, _)) = self.job(account, id).await.map_err(failed)? else {
            return Ok(Found::Nothing);
        };
        if let Some(end) = &job.end {
            let end = end.clone();
            return Ok(Found::TooLate(job, end));
        }
        // Also one that is not known to have a send: the answer that said so
        // may have been lost.
        let withdraw = HostCall::OutboxWithdraw(SendStatus::of_token(account, id));
        let now = self.now();
        let (withdrawn, standing) = match self.call::<Withdrawn>(withdraw).await {
            Ok(answer) => (answer.withdrawn, Standing::of(&answer.ticket)),
            Err(error) if error.code != code::GONE => return Err(failed(error)),
            Err(_) if job.unsent.is_some() && !job.is_too_old_to_send(now) => {
                let standing = Standing::cancelled(now);
                // Else it would be sent later.
                self.end(account, &queue, id, &mut job, &standing)
                    .await
                    .map_err(failed)?;
                return Ok(Found::Cancelled(job, standing));
            }
            Err(_) => (false, Standing::unknown(now)),
        };
        if standing.state.is_final() {
            self.settle(account, &queue, id, &mut job, &standing).await;
        }
        Ok(if withdrawn {
            self.note(format!("job {id} cancelled"));
            Found::Cancelled(job, standing)
        } else {
            Found::TooLate(job, standing)
        })
    }

    /// How many jobs wait, and how many are on their way.
    pub(super) async fn count(&self, account: &str) -> Result<(usize, usize), Refused> {
        let failed = |error: Error| Refused::of(&error);
        let queue = self.queue(account);
        let _turn = queue.turn.turn().await;
        self.file_older(account).await.map_err(failed)?;
        self.load(account, &queue).await.map_err(failed)?;
        let sending = self.heads(account, &queue).await.map_err(failed)?;
        Ok((queue.count().saturating_sub(sending), sending))
    }

    /// Looks at the jobs in the order they go, until one that waits, and counts
    /// those on their way. Whichever turns out to be over ends here.
    async fn heads(&self, account: &str, queue: &Queue) -> Result<usize, Error> {
        let mut sending = 0;
        for id in queue.ids(false) {
            let Some((mut job, _)) = self.job(account, &id).await? else {
                queue.forget();
                return Ok(sending);
            };
            match self.standing(account, queue, &id, &mut job).await?.state {
                State::Queued => break,
                State::Sending => sending += 1,
                _ => {}
            }
        }
        Ok(sending)
    }

    /// The host says how a send of the plugin's stands.
    pub(super) async fn ticket_changed(&self, ticket: &SendTicket) -> Result<(), Error> {
        let account = &ticket.chat.account;
        let queue = self.queue(account);
        if ticket.state == TicketState::Ended {
            let id = &ticket.client_token;
            let _turn = queue.turn.turn().await;
            if let Some((mut job, _)) = self.job(account, id).await?
                && job.end.is_none()
            {
                let standing = Standing::of(ticket);
                if standing.state.is_final() {
                    self.end(account, &queue, id, &mut job, &standing).await?;
                }
            }
        }
        self.go_on_with(account).await
    }

    /// Hands over what waits for it, if anything is known to.
    pub(super) async fn go_on_with(&self, account: &str) -> Result<(), Error> {
        let queue = self.queue(account);
        if queue.ids(true).is_empty() {
            return Ok(());
        }
        let _turn = queue.turn.turn().await;
        self.load(account, &queue).await
    }

    /// Parlo started, or this instance did: hands over what waits for it, and
    /// asks what became of the rest.
    pub(super) async fn look_again(&self, account: &str) {
        let queue = self.queue(account);
        {
            let _turn = queue.turn.turn().await;
            queue.forget();
            if let Err(error) = self.load(account, &queue).await {
                return self.log("the jobs could not be read", &error);
            }
        }
        for id in queue.ids(false) {
            let _turn = queue.turn.turn().await;
            let looked = async {
                if let Some((mut job, _)) = self.job(account, &id).await?
                    && job.end.is_none()
                {
                    self.standing(account, &queue, &id, &mut job).await?;
                }
                Ok(())
            };
            if let Err(error) = looked.await {
                return self.log("the jobs could not be looked at", &error);
            }
        }
    }

    /// Reads the jobs if this instance has not, forgets those that ended long
    /// ago, and hands over those the host does not have. Needs the turn.
    async fn load(&self, account: &str, queue: &Queue) -> Result<(), Error> {
        let now = self.now();
        let known = queue
            .known
            .borrow()
            .as_ref()
            .is_some_and(|known| now - known.read_at < READ_AGAIN_MS);
        if !known {
            let mut jobs = BTreeMap::new();
            let mut old = Vec::new();
            let mut after = None;
            loop {
                let page: Page = self
                    .call(HostCall::StoreList(Query {
                        account: Some(account.to_owned()),
                        owner: Some(Whose::default()),
                        prefix: JOBS.to_owned(),
                        after,
                        ..Query::default()
                    }))
                    .await?;
                for record in page.records {
                    let id = record.at.key[JOBS.len()..].to_owned();
                    match serde_json::from_value::<Job>(record.value) {
                        Ok(job) if job.is_forgotten(now) => old.push((id, job)),
                        Ok(job) if job.end.is_none() => {
                            jobs.insert(job.at(&id), open(&job));
                        }
                        Ok(_) => {}
                        Err(_) => self.note("a job of another version was left alone".into()),
                    }
                }
                after = page.after;
                if after.is_none() {
                    break;
                }
            }
            for some in old.chunks(AT_ONCE) {
                let mut ops = Vec::with_capacity(2 * some.len());
                for (id, job) in some {
                    ops.extend(gone(account, id, job));
                }
                self.batch(ops).await?;
            }
            queue.known.replace(Some(Known {
                open: jobs,
                read_at: now,
            }));
        }
        for id in queue.ids(true) {
            let Some((mut job, blob)) = self.job(account, &id).await? else {
                queue.forget();
                break;
            };
            if job.unsent.is_none() {
                queue.put(&id, &job);
                continue;
            }
            let sent = self.hand_over(account, queue, &id, &mut job, blob).await;
            if let Err(error) = sent {
                // Those after it wait behind it.
                self.log("a job waits to be handed over", &error);
                break;
            }
        }
        Ok(())
    }

    /// Gives a job to the host, in whose line it stands from then on. An error
    /// means that the host does not have it, and that it goes on waiting here.
    async fn hand_over(
        &self,
        account: &str,
        queue: &Queue,
        id: &str,
        job: &mut Job,
        blob: Option<String>,
    ) -> Result<Standing, Error> {
        let now = self.now();
        let turned_on = self.turned_on().await?;
        let earlier = |unsent: &Unsent| unsent.turned_on != turned_on;
        let standing = if job.unsent.as_ref().is_some_and(earlier) {
            Standing::cancelled(now)
        } else if job.is_too_old_to_send(now) {
            Standing::unknown(now)
        } else if let Some(part) = part(job, blob) {
            let chat = ChatRef {
                account: account.to_owned(),
                chat: job.to.clone(),
            };
            // Without the request as its cause, or it would be taken back once
            // the client has its answer.
            let send = SendRequest {
                retry: true,
                if_parked: IfParked::Fail,
                ..SendRequest::new(chat, id, vec![part])
            };
            let sent = self.call::<SendTicket>(HostCall::OutboxSend(Box::new(send)));
            match sent.await {
                Ok(ticket) => Standing::of(&ticket),
                Err(error) if waits(&error) => return Err(error),
                Err(error) => Standing::failed(now, Failure::Rejected, error_text(&error)),
            }
        } else {
            let why = "The uploaded file is gone.".to_owned();
            Standing::failed(now, Failure::Rejected, why)
        };
        let before = job.unsent.take();
        if standing.state.is_final() {
            job.end = Some(standing.clone());
        }
        match self.batch(vec![again(account, id, job)]).await {
            Ok(()) => queue.put(id, job),
            // Handed over again it is the same send.
            Err(error) => {
                self.log("a job could not be written", &error);
                (job.unsent, job.end) = (before, None);
            }
        }
        Ok(standing)
    }

    /// How a job stands now. Needs the turn: one that is over ends here.
    async fn standing(
        &self,
        account: &str,
        queue: &Queue,
        id: &str,
        job: &mut Job,
    ) -> Result<Standing, Error> {
        if let Some(end) = &job.end {
            return Ok(end.clone());
        }
        if job.unsent.is_some() {
            return Ok(Standing::waiting(job.created_at));
        }
        let asked = HostCall::OutboxStatus(SendStatus::of_token(account, id));
        let standing = match self.call::<SendTicket>(asked).await {
            Ok(ticket) => Standing::of(&ticket),
            Err(error) if error.code == code::GONE => Standing::unknown(self.now()),
            Err(error) => return Err(error),
        };
        if standing.state.is_final() {
            self.settle(account, queue, id, job, &standing).await;
        }
        Ok(standing)
    }

    /// Ends a job, or leaves that to the next one who looks at it.
    async fn settle(
        &self,
        account: &str,
        queue: &Queue,
        id: &str,
        job: &mut Job,
        standing: &Standing,
    ) {
        if let Err(error) = self.end(account, queue, id, job, standing).await {
            self.log("the end of a job could not be written", &error);
        }
    }

    async fn end(
        &self,
        account: &str,
        queue: &Queue,
        id: &str,
        job: &mut Job,
        standing: &Standing,
    ) -> Result<(), Error> {
        job.unsent = None;
        job.end = Some(standing.clone());
        self.batch(vec![again(account, id, job)]).await?;
        queue.put(id, job);
        Ok(())
    }

    /// The job of this id, unless it ended long ago, and the file it still has.
    async fn job(&self, account: &str, id: &str) -> Result<Option<(Job, Option<String>)>, Error> {
        // No other is one, and a key has its limits.
        if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let at = at(account, JOBS, id);
        let page: Page = self
            .call(HostCall::StoreList(Query {
                account: at.account.clone(),
                owner: Some(at.owner.clone()),
                prefix: at.key.clone(),
                limit: Some(1),
                ..Query::default()
            }))
            .await?;
        let mut records = page.records.into_iter();
        let Some(mut record) = records.next().filter(|record| record.at.key == at.key) else {
            return Ok(None);
        };
        let blob = record.blobs.remove(FILE);
        let job: Job = serde_json::from_value(record.value)
            .map_err(|_| Error::new(code::FAILED, "a job could not be read"))?;
        Ok((!job.is_forgotten(self.now())).then_some((job, blob)))
    }

    /// The id of the job an idempotency key made.
    async fn job_of(&self, account: &str, key: &str) -> Result<Option<String>, Error> {
        self.call(HostCall::StoreGet(at(account, KEYS, &escaped(key))))
            .await
    }

    /// Files a job the host has already, unless it is there.
    pub(super) async fn file(&self, account: &str, jobs: &[(String, Job)]) -> Result<(), Error> {
        for some in jobs.chunks(AT_ONCE) {
            let all = some
                .iter()
                .flat_map(|(id, job)| new(account, id, job, None));
            match self.batch(all.collect()).await {
                Err(error) if Existing::of(&error).is_some() => {}
                other => {
                    other?;
                    continue;
                }
            }
            for op in some
                .iter()
                .flat_map(|(id, job)| new(account, id, job, None))
            {
                match self.batch(vec![op]).await {
                    Err(error) if Existing::of(&error).is_none() => return Err(error),
                    _ => {}
                }
            }
            for (id, job) in some {
                self.take_key(account, id, job).await?;
            }
        }
        Ok(())
    }

    /// Has the key of an older Parlo's job lead to it, when the job it leads to
    /// here did not leave and this one did, or still may: whoever asks again
    /// would else hear that their message failed, and send it under a new key.
    async fn take_key(&self, account: &str, id: &str, job: &Job) -> Result<(), Error> {
        let Some(key) = &job.key else {
            return Ok(());
        };
        let known = self.job_of(account, key).await?;
        let Some(known) = known.filter(|known| known != id) else {
            return Ok(());
        };
        if self.may_leave(account, &known).await? || !self.may_leave(account, id).await? {
            return Ok(());
        }
        let key = at(account, KEYS, &escaped(key));
        self.batch(vec![Op::Put(Record::new(key, json!(id)))]).await
    }

    /// Whether the message of a job left, or may have, or may yet.
    async fn may_leave(&self, account: &str, id: &str) -> Result<bool, Error> {
        let job = match self.job(account, id).await {
            Ok(Some((job, _))) => job,
            Ok(None) => return Ok(false),
            // Of another version: it keeps its key.
            Err(error) if error.code == code::FAILED => return Ok(true),
            Err(error) => return Err(error),
        };
        let standing = match job.end {
            Some(end) => end,
            None if job.unsent.is_some() => return Ok(true),
            None => {
                let asked = HostCall::OutboxStatus(SendStatus::of_token(account, id));
                match self.call::<SendTicket>(asked).await {
                    Ok(ticket) => Standing::of(&ticket),
                    Err(error) if error.code == code::GONE => return Ok(false),
                    Err(error) => return Err(error),
                }
            }
        };
        Ok(!standing.state.is_final()
            || standing.state == State::Sent
            || standing.failure == Some(Failure::OutcomeUnknown))
    }
}

/// Whether the host may take it another time.
fn waits(error: &Error) -> bool {
    error.retryable
        || matches!(
            error.code.as_str(),
            code::UNAVAILABLE
                | code::OFFLINE
                | code::CANCELLED
                | code::RATE_LIMITED
                | code::FULL
                | code::BUSY
        )
}

/// None when its file is not there.
fn part(job: &Job, blob: Option<String>) -> Option<Part> {
    let Unsent {
        text, name, mime, ..
    } = job.unsent.clone().unwrap_or_default();
    let content = match job.kind {
        Kind::Text => PartContent::Text {
            text: text.unwrap_or_default(),
        },
        Kind::Image => PartContent::Image {
            blob: blob?,
            mime,
            caption: text,
        },
        Kind::Video => PartContent::Video {
            blob: blob?,
            mime,
            caption: text,
            gif: false,
        },
        Kind::Audio | Kind::Voice => PartContent::Audio {
            blob: blob?,
            mime,
            name,
            voice: job.kind == Kind::Voice,
            seconds: None,
            waveform: Vec::new(),
        },
    };
    Some(content.into())
}

/// The job goes with its account, not with its chat.
fn at(account: &str, prefix: &str, name: &str) -> RecordRef {
    RecordRef {
        account: Some(account.to_owned()),
        owner: Whose::default(),
        key: format!("{prefix}{name}"),
    }
}

/// A new job and its key, or neither.
fn new(account: &str, id: &str, job: &Job, blob: Option<&str>) -> Vec<Op> {
    let mut record = Record::new(at(account, JOBS, id), json!(job));
    record.if_absent = true;
    if let Some(blob) = blob {
        record.blobs.insert(FILE.to_owned(), blob.to_owned());
    }
    let mut ops = vec![Op::Put(record)];
    if let Some(key) = &job.key {
        let mut key = Record::new(at(account, KEYS, &escaped(key)), json!(id));
        key.if_absent = true;
        ops.push(Op::Put(key));
    }
    ops
}

/// A job as it is by now. It keeps no file: the host's send does.
fn again(account: &str, id: &str, job: &Job) -> Op {
    let mut record = Record::new(at(account, JOBS, id), json!(job));
    // Not after the account was unlinked.
    record.if_present = true;
    Op::Put(record)
}

fn gone(account: &str, id: &str, job: &Job) -> Vec<Op> {
    let mut ops = vec![Op::Delete(at(account, JOBS, id))];
    if let Some(key) = &job.key {
        ops.push(Op::Delete(at(account, KEYS, &escaped(key))));
    }
    ops
}

/// A client may choose any text, and the key of a record has no NUL.
fn escaped(key: &str) -> String {
    key.replace('\u{1}', "\u{1}1").replace('\0', "\u{1}0")
}

fn hex(bytes: [u8; 16]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(32), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}
