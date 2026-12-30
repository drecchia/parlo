//! What the user writes in a chat that translates, from Send until it goes
//! out or back.

use std::rc::Rc;

use parlo_plugin_types::{
    Error, Hook, Keep, Label, Op, Owner, Resolve, Restore, Ticket, TicketRef, TicketStatus, Tone,
    UiKey, Verdict, code, draft,
};
use serde_json::json;

use super::{Core, at, band, chat_of_ticket, put};
use crate::host::HostCall;
use crate::i18n::error_label;
use crate::outgoing::{
    Gate, Release, TURNED_OFF, TURNED_OFF_BUSY, send_outgoing, translate_outgoing, verdict,
};
use crate::provider::llm_error;
use crate::window::{Outgoing, Status};
use crate::{ChatLanguages, Job, Mode, STOPPED, known, same_language, ui};

/// Of a held send.
const OUTGOING: &str = "outgoing";

impl Core {
    pub(super) async fn transform(self: Rc<Self>, hook: Hook) -> Result<Verdict, Error> {
        self.check(hook).await.map_err(|error| Error {
            detail: Some(json!({ "reason": error_label(&llm_error(&error)) })),
            ..error
        })
    }

    async fn check(self: Rc<Self>, hook: Hook) -> Result<Verdict, Error> {
        let ticket = hook.at();
        let languages = self.languages(&hook.chat).await?;
        let outgoing = {
            // Two sends of one chat may be checked at once: the second must
            // find what the first keeps.
            let _turn = self.sends.turn().await;
            let held = self.held(&hook).await?;
            match translate_outgoing(hook, languages.as_ref(), held.as_ref()) {
                Gate::Answer(verdict) => return Ok(verdict),
                Gate::Ask(outgoing) => match held.filter(|held| answers(held, &outgoing)) {
                    // Its instance ended between the answer and the verdict.
                    Some(held) => held,
                    None => {
                        self.begin(&ticket, &outgoing).await?;
                        outgoing
                    }
                },
            }
        };
        let settled = if outgoing.status == Status::Pending {
            self.attempt(&ticket, outgoing).await
        } else {
            Some(outgoing)
        };
        let preview = self.preview().await?;
        settled
            .and_then(|settled| verdict(&settled, preview))
            .ok_or_else(|| Error::new(code::CANCELLED, "the user let it go meanwhile"))
    }

    async fn preview(&self) -> Result<bool, Error> {
        self.setting("preview", None).await
    }

    /// The text the chat holds besides this one, or this one from an earlier
    /// try.
    async fn held(&self, hook: &Hook) -> Result<Option<Outgoing>, Error> {
        let mut own = None;
        for record in self.list(Some(&hook.chat.account), OUTGOING).await? {
            let Owner::Ticket(ticket) = record.at.owner else {
                continue;
            };
            if ticket.chat != hook.chat.chat {
                continue;
            }
            let Ok(outgoing) = serde_json::from_value::<Outgoing>(record.value) else {
                continue;
            };
            if ticket.ticket == hook.ticket {
                own = Some(outgoing);
            } else if self.waits(&ticket).await?.is_some() {
                return Ok(Some(outgoing));
            }
        }
        Ok(own)
    }

    /// The ticket, while it waits for this plugin.
    async fn waits(&self, ticket: &TicketRef) -> Result<Option<Ticket>, Error> {
        let status = HostCall::OutboxStatus(TicketStatus {
            ticket: ticket.ticket.clone(),
        });
        match self.call::<Ticket>(status).await {
            Ok(found) => Ok(Some(found).filter(|found| found.holder.is_some())),
            Err(error) if error.code == code::GONE => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Keeps a try, and shows it.
    async fn begin(&self, ticket: &TicketRef, outgoing: &Outgoing) -> Result<(), Error> {
        let of = Owner::Ticket(ticket.clone());
        self.batch(vec![put(of, OUTGOING, outgoing)]).await?;
        if outgoing.status == Status::Pending {
            let id = (outgoing.ticket.clone(), outgoing.serial);
            self.tries.borrow_mut().insert(id);
        }
        self.show(ticket, Some(outgoing)).await;
        Ok(())
    }

    async fn show(&self, ticket: &TicketRef, outgoing: Option<&Outgoing>) {
        let tree = outgoing.map_or_else(ui::nothing, ui::composer_strip);
        let key = UiKey::Ticket(ticket.clone());
        let drawing = self.set_tree(draft::TICKET_BAND, key, band(tree), Keep::Session);
        let _ = self.logged("a held send", drawing).await;
    }

    /// Translates a text that [`Core::begin`] kept. `None` when it no longer
    /// waits for this try.
    async fn attempt(self: &Rc<Self>, ticket: &TicketRef, outgoing: Outgoing) -> Option<Outgoing> {
        let (id, serial) = (outgoing.ticket, outgoing.serial);
        let result = match self.config().await {
            Ok(config) => {
                let job = Job {
                    id: self.next(),
                    text: outgoing.original,
                    target: outgoing.target,
                    mode: Mode::Draft,
                    config,
                };
                let answer = self.jobs_known(&ticket.account, &job);
                match answer {
                    Some(answer) => Ok(answer),
                    None => {
                        let answer = self.ask(&ticket.account, job).await;
                        answer.unwrap_or_else(|| Err(STOPPED.to_owned()))
                    }
                }
            }
            Err(error) => Err(llm_error(&error)),
        };
        let _turn = self.sends.turn().await;
        self.tries.borrow_mut().remove(&(id.clone(), serial));
        let of = at(Owner::Ticket(ticket.clone()), OUTGOING);
        let mut kept: Outgoing = self.logged("a held send", self.get(of)).await??;
        if !kept.settle(&id, serial, result) {
            return None;
        }
        self.logged("a held send", self.begin(ticket, &kept))
            .await?;
        Some(kept)
    }

    fn jobs_known(&self, account: &str, job: &Job) -> Option<crate::Answer> {
        let mut accounts = self.accounts.borrow_mut();
        let jobs = accounts.entry(account.to_owned()).or_default();
        known(job, None, &mut jobs.cache).map(|(answer, _)| answer)
    }

    /// What this plugin holds for a ticket, or nothing when the ticket does
    /// not wait for it. One held without a record failed before it had one.
    async fn outgoing(
        &self,
        ticket: &TicketRef,
        languages: Option<&ChatLanguages>,
    ) -> Result<Option<Outgoing>, Error> {
        let Some(held) = self.waits(ticket).await? else {
            return Ok(None);
        };
        let of = at(Owner::Ticket(ticket.clone()), OUTGOING);
        let kept: Option<Outgoing> = self.get(of).await?;
        Ok(Some(kept.unwrap_or_else(|| Outgoing {
            ticket: held.ticket,
            serial: 0,
            original: held.text.trim().to_owned(),
            mentions: held.mentions,
            target: languages.map_or_else(String::new, |languages| languages.contact.clone()),
            status: Status::Failed(STOPPED.to_owned()),
        })))
    }

    pub(super) async fn ticket_needed(&self, ticket: &TicketRef) -> Result<(), Error> {
        let languages = self.languages(&chat_of_ticket(ticket)).await?;
        let _turn = self.sends.turn().await;
        let Some(mut outgoing) = self.outgoing(ticket, languages.as_ref()).await? else {
            self.show(ticket, None).await;
            return Ok(());
        };
        let id = (outgoing.ticket.clone(), outgoing.serial);
        if !self.tries.borrow().contains(&id) {
            outgoing.stopped();
        }
        self.begin(ticket, &outgoing).await
    }

    /// The user sends the text waiting to go out, its translation or as typed.
    pub(super) async fn release(
        &self,
        ticket: &TicketRef,
        translated: bool,
        cause: String,
    ) -> Result<(), Error> {
        let languages = self.languages(&chat_of_ticket(ticket)).await?;
        let _turn = self.sends.turn().await;
        let Some(outgoing) = self.outgoing(ticket, languages.as_ref()).await? else {
            self.show(ticket, None).await;
            return Ok(());
        };
        let id = outgoing.ticket.clone();
        match send_outgoing(&outgoing, languages.as_ref(), translated) {
            None => return Ok(()),
            Some(Release::Send { text, mentions }) => {
                self.call::<()>(HostCall::OutboxResolve(Resolve {
                    ticket: id,
                    text,
                    mentions,
                    cause,
                }))
                .await?;
            }
            Some(Release::GiveBack) => {
                let restored: Result<(), Error> = self
                    .call(HostCall::OutboxRestore(Restore {
                        ticket: id,
                        text: None,
                        mentions: None,
                        cause,
                    }))
                    .await;
                let said: Label = match restored {
                    Ok(()) => TURNED_OFF.into(),
                    Err(error) if matches!(error.code.as_str(), code::BUSY | code::NOT_OPEN) => {
                        self.toast(TURNED_OFF_BUSY.into(), Tone::Danger).await;
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                self.toast(said, Tone::Danger).await;
            }
        }
        // Another plugin may still park it: this one has nothing more to say.
        self.show(ticket, None).await;
        let gone = Op::Delete(at(Owner::Ticket(ticket.clone()), OUTGOING));
        let _ = self.batch(vec![gone]).await;
        Ok(())
    }

    /// Translates the text waiting to go out again. The user has not seen what
    /// comes back, so it waits for a click, also with the preview off.
    pub(super) async fn retry(
        self: Rc<Self>,
        ticket: TicketRef,
        cause: String,
    ) -> Result<(), Error> {
        let languages = self.languages(&chat_of_ticket(&ticket)).await?;
        if languages.is_none() {
            return self.release(&ticket, false, cause).await;
        }
        let outgoing = {
            let _turn = self.sends.turn().await;
            let Some(mut outgoing) = self.outgoing(&ticket, languages.as_ref()).await? else {
                self.show(&ticket, None).await;
                return Ok(());
            };
            let id = (outgoing.ticket.clone(), outgoing.serial);
            // A second click, while it is translated or after the answer.
            if self.tries.borrow().contains(&id) || matches!(outgoing.status, Status::Done(_)) {
                return Ok(());
            }
            outgoing.retry();
            self.begin(&ticket, &outgoing).await?;
            outgoing
        };
        let core = Rc::clone(&self);
        self.spawn(async move {
            // Its band shows what came of it.
            let _ = core.attempt(&ticket, outgoing).await;
        });
        Ok(())
    }
}

/// Whether an earlier try already has the answer `outgoing` would ask for.
fn answers(held: &Outgoing, outgoing: &Outgoing) -> bool {
    held.ticket == outgoing.ticket
        && held.original == outgoing.original
        && same_language(&held.target, &outgoing.target)
        && matches!(held.status, Status::Done(_))
}
