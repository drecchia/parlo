//! A forward, from the user's click until they were told how it ended.

use std::rc::Rc;

use parlo_plugin_types::{
    AccountState, EnsureLocal, Error, ForwardConfirmed, Found, Local, MessageRef, Messages, Op,
    Part, PartContent, ReadMessages, SendRequest, SendStatus, SendTicket, Sleep, code,
};
use serde_json::{Value, json};

use super::{Core, at, put, read};
use crate::host::HostCall;
use crate::job::{Heard, Job};
use crate::text::{self, Notice, Refusal, error_text};
use crate::{Resend, blockers, cross_forward_item, is_linked};

/// What `messages.read` takes at once.
const READ: usize = 100;
/// Files the source account downloads at once.
const DOWNLOADS: usize = 8;
/// How long WhatsApp's answer for a copy is waited for.
const SETTLE_MS: u64 = 5_000;
/// The host gives a confirmation up after ten seconds; until then it may
/// still come again to be accepted.
const ACCEPT_TRIES: usize = 15;
const TOAST_TRIES: usize = 30;
const PAUSE_MS: u64 = 1_000;

impl Core {
    /// Keeps a forward, and starts it once the user was answered.
    pub(super) async fn confirmed(
        self: Rc<Self>,
        id: String,
        confirmed: ForwardConfirmed,
    ) -> Result<(), Error> {
        // The same one comes again when its instance ended before the answer.
        if !self.jobs.borrow().contains_key(&id) {
            let job = Job::new(id.clone(), confirmed)
                .ok_or_else(|| Error::new(code::INVALID_PARAMS, "no forward to another account"))?;
            let kept: Result<(), Error> = self.call(HostCall::StoreBatch(vec![put(&job)])).await;
            kept.map_err(|error| Error {
                detail: Some(json!({ "reason": error_text(&error) })),
                ..error
            })?;
            self.jobs.borrow_mut().insert(id.clone(), job);
        }
        let core = Rc::clone(&self);
        self.spawn(async move { core.forward(id, true).await });
        Ok(())
    }

    /// Goes on with a job until its copies are handed over or it has to wait.
    /// `fresh`: the user is there, so what fails is told now; else an account
    /// that is offline is waited for.
    pub(super) async fn forward(self: Rc<Self>, id: String, mut fresh: bool) {
        if !self.working.borrow_mut().insert(id.clone()) {
            self.again.borrow_mut().insert(id);
            return;
        }
        loop {
            if let Err(error) = self.hand_over(&id, fresh).await {
                self.log("a forward stopped", &error);
                if fresh || !waits(&error) {
                    let why = Refusal::Failed(error_text(&error));
                    self.change(&id, |job| job.stop(&why));
                    let _ = self.save(&id).await;
                }
            }
            self.tell(&id).await;
            fresh = false;
            if !self.again.borrow_mut().remove(&id) {
                break;
            }
        }
        self.working.borrow_mut().remove(&id);
    }

    async fn hand_over(self: &Rc<Self>, id: &str, fresh: bool) -> Result<(), Error> {
        let Some((source, target)) =
            self.change(id, |job| (job.from.account.clone(), job.target.clone()))
        else {
            return Ok(());
        };
        let accounts = self.accounts().await?;
        let linked = |id: &str| {
            let mut known = accounts.iter();
            known.find(|account| account.account == id && is_linked(account))
        };
        let (from, to) = (linked(&source), linked(&target));
        let Some(to) = to else {
            self.change(id, |job| job.unlinked(&target));
            return self.save(id).await;
        };
        self.change(id, |job| job.account.clone_from(&to.name));
        if !fresh {
            if !to.open {
                return Ok(());
            }
            self.look_at_tickets(id, &target).await?;
        }
        if from.is_none() {
            // Copies already handed over go without the account they came from.
            self.change(id, |job| job.stop(&Refusal::Unlinked));
        }
        self.save(id).await?;
        if self.change(id, |job| job.next()).flatten().is_none() {
            return Ok(());
        }
        let ready = to.state == AccountState::Connected && from.is_some_and(|from| from.open);
        if !fresh && !ready {
            // Told by `account.changed` and `app.started`.
            return Ok(());
        }
        // Only a courtesy: the end is told in any case.
        let _ = self.toast(Notice::info(text::started_text(&to.name))).await;
        let copies = match self.copies(id, fresh).await? {
            Ok(copies) => copies,
            Err(why) => {
                self.change(id, |job| job.stop(&why));
                return self.save(id).await;
            }
        };
        while let Some(at) = self.change(id, |job| job.next()).flatten() {
            self.send(id, at, &copies, fresh).await?;
        }
        self.save(id).await
    }

    /// What became of the copies an earlier instance handed over.
    async fn look_at_tickets(self: &Rc<Self>, id: &str, target: &str) -> Result<(), Error> {
        for (at, ticket) in self.change(id, |job| job.asked()).unwrap_or_default() {
            let Some(token) = self.change(id, |job| job.token(at)) else {
                break;
            };
            let known = ticket.is_some();
            let status = match ticket {
                Some(ticket) => SendStatus::of_ticket(target, ticket),
                None => SendStatus::of_token(target, token),
            };
            match self.call(HostCall::OutboxStatus(status)).await {
                Ok(ticket) => self.heard(id, at, &ticket),
                Err(error) if waits(&error) => return Err(error),
                Err(_) if known => {
                    self.change(id, |job| job.unknown(at));
                }
                // It was not handed over.
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// The copies, in the order of the messages, with every file here. One
    /// message that cannot be sent anew refuses them all, so nobody finds half
    /// a selection forwarded without being told.
    async fn copies(&self, id: &str, fresh: bool) -> Result<Result<Vec<Part>, Refusal>, Error> {
        let messages: Vec<MessageRef> = self
            .change(id, |job| {
                let of = |message: &String| MessageRef {
                    account: job.from.account.clone(),
                    chat: job.from.chat.clone(),
                    id: message.clone(),
                };
                job.messages.iter().map(of).collect()
            })
            .unwrap_or_default();
        let mut items = Vec::with_capacity(messages.len());
        for some in messages.chunks(READ) {
            let read: Messages = self
                .call(HostCall::MessagesRead(ReadMessages {
                    messages: some.to_vec(),
                    copy: false,
                }))
                .await?;
            items.extend((0..some.len()).map(|at| match read.messages.get(at) {
                Some(Found::Message(message)) => cross_forward_item(Some(message)),
                _ => cross_forward_item(None),
            }));
        }
        let refused = blockers(items.iter().filter_map(|item| item.as_ref().err().copied()));
        if !refused.is_empty() {
            return Ok(Err(Refusal::Unsupported(refused)));
        }
        if items.is_empty() {
            return Ok(Err(Refusal::Empty));
        }

        let files: Vec<&MessageRef> = messages
            .iter()
            .zip(&items)
            .filter(|(_, item)| matches!(item, Ok(Resend::Media(_))))
            .map(|(message, _)| message)
            .collect();
        let mut here: Vec<Local> = Vec::with_capacity(files.len());
        for some in files.chunks(DOWNLOADS) {
            let asked: Vec<_> = some
                .iter()
                .map(|message| {
                    self.ask(HostCall::EnsureLocal(EnsureLocal {
                        message: (*message).clone(),
                        manual: true,
                    }))
                })
                .collect();
            for answer in asked {
                match read(answer).await {
                    Ok(file) => here.push(file),
                    Err(error) if !fresh && waits(&error) => return Err(error),
                    Err(error) => return Ok(Err(Refusal::Download(error_text(&error)))),
                }
            }
        }

        let mut here = here.iter();
        let copies = messages.into_iter().zip(items.into_iter().flatten());
        let copies = copies.filter_map(|(of, item)| {
            let what = match item {
                Resend::Text { text } => PartContent::Text { text },
                Resend::Location {
                    latitude,
                    longitude,
                    name,
                    address,
                } => PartContent::Location {
                    latitude,
                    longitude,
                    name,
                    address,
                },
                Resend::Media(media) => media.part(here.next()?),
            };
            Some(Part { what, of: Some(of) })
        });
        Ok(Ok(copies.collect()))
    }

    /// Hands one chat its copies, as one ticket.
    async fn send(
        self: &Rc<Self>,
        id: &str,
        at: usize,
        copies: &[Part],
        fresh: bool,
    ) -> Result<(), Error> {
        let Some((tried, request)) = self.change(id, |job| {
            let wanted = copies.iter().enumerate();
            let wanted = wanted.filter(|(copy, _)| job.wants(*copy));
            let parts = wanted.map(|(_, part)| part.clone()).collect();
            let request = SendRequest {
                cause: Some(job.id.clone()),
                ..SendRequest::new(job.chat(at), job.token(at), parts)
            };
            (job.begin(at), request)
        }) else {
            return Ok(());
        };
        if request.parts.is_empty() {
            self.change(id, |job| job.skipped(at));
            return Ok(());
        }
        // Before the send, and with the ticket of the chat before.
        self.save(id).await?;
        match self.accepted(request).await {
            Ok(ticket) => self.heard(id, at, &ticket),
            Err(error) if !fresh && waits(&error) => return Err(error),
            // Its answer may have been lost, and forgotten since.
            Err(error) if tried && error.code == code::CANCELLED => {
                self.change(id, |job| job.unknown(at));
            }
            Err(error) => {
                self.log("a chat was not forwarded to", &error);
                self.change(id, |job| job.failed(at, error_text(&error)));
            }
        }
        Ok(())
    }

    /// Sends, once the host has the plugin's yes to the confirmation.
    async fn accepted(&self, request: SendRequest) -> Result<SendTicket, Error> {
        for _ in 0..ACCEPT_TRIES {
            match self
                .call(HostCall::OutboxSend(Box::new(request.clone())))
                .await
            {
                Err(Error { code, .. }) if code == code::NEEDS_GESTURE => {
                    let _: Value = self.call(HostCall::Sleep(Sleep { ms: PAUSE_MS })).await?;
                }
                answer => return answer,
            }
        }
        Err(Error::new(code::CANCELLED, "it was never accepted"))
    }

    pub(super) async fn ticket_changed(self: Rc<Self>, ticket: SendTicket) -> Result<(), Error> {
        let Some((id, at)) = Job::of_token(&ticket.client_token) else {
            return Ok(());
        };
        self.heard(id, at, &ticket);
        self.save(id).await?;
        let (core, id) = (Rc::clone(&self), id.to_owned());
        self.spawn(async move { core.tell(&id).await });
        Ok(())
    }

    fn heard(self: &Rc<Self>, id: &str, at: usize, ticket: &SendTicket) {
        let heard = self.change(id, |job| job.heard(at, ticket, false));
        let chat = (id.to_owned(), at);
        if heard == Some(Heard::Unanswered) && self.watching.borrow_mut().insert(chat.clone()) {
            let core = Rc::clone(self);
            let status = SendStatus {
                wait_ms: Some(SETTLE_MS),
                ..SendStatus::of_ticket(&*ticket.chat.account, &*ticket.ticket)
            };
            Rc::clone(self).spawn(async move { core.watch(chat, status).await });
        }
    }

    /// Waits a little for WhatsApp to answer for the last copies of a chat.
    async fn watch(&self, chat: (String, usize), status: SendStatus) {
        let (id, at) = &chat;
        match self.call(HostCall::OutboxStatus(status)).await {
            Ok(ticket) => {
                self.change(id, |job| job.heard(*at, &ticket, true));
            }
            // The ticket's next change says it, or Parlo's next start.
            Err(error) if waits(&error) || error.code == code::CANCELLED => {
                self.log("a chat's answer", &error);
            }
            Err(_) => {
                self.change(id, |job| job.unknown(*at));
            }
        }
        self.watching.borrow_mut().remove(&chat);
        if let Err(error) = self.save(id).await {
            self.log("a chat's answer was not kept", &error);
        }
        self.tell(id).await;
    }

    /// Tells the user how a job ended, once it did, and forgets it. Whatever
    /// ends in between repeats a notice at most.
    async fn tell(&self, id: &str) {
        let job = {
            let mut jobs = self.jobs.borrow_mut();
            if !jobs.get(id).is_some_and(Job::is_over) {
                return;
            }
            jobs.remove(id)
        };
        let Some(job) = job else { return };
        for notice in job.notices() {
            if let Err(error) = self.insist(notice).await {
                self.log("how a forward ended was not told", &error);
                self.jobs.borrow_mut().insert(id.to_owned(), job);
                return;
            }
        }
        let _turn = self.saving.turn().await;
        let forgotten: Result<(), Error> = self
            .call(HostCall::StoreBatch(vec![Op::Delete(at(id))]))
            .await;
        if let Err(error) = forgotten {
            self.log("a forward that ended was not forgotten", &error);
        }
    }

    /// Shows a notice, also when there were too many a moment ago.
    async fn insist(&self, notice: Notice) -> Result<(), Error> {
        for _ in 0..TOAST_TRIES {
            match self.toast(notice.clone()).await {
                Err(error) if error.code == code::RATE_LIMITED => {
                    let ms = error.retry_after_ms.unwrap_or(PAUSE_MS);
                    let _: Value = self.call(HostCall::Sleep(Sleep { ms })).await?;
                }
                answer => return answer,
            }
        }
        self.toast(notice).await
    }
}

/// Whether it may work once an account is back.
fn waits(error: &Error) -> bool {
    matches!(error.code.as_str(), code::OFFLINE | code::UNAVAILABLE)
}
