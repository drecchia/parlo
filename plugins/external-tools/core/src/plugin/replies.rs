//! A tool's answer to a contact, sent as a reply in the user's name. The
//! record's key is also the send's token: whatever instance asks, the same
//! answer goes once.

use std::rc::Rc;

use parlo_plugin_types::{
    Error, Label, Op, Owner, PartContent, PartState, RecordRef, SendRequest, SendStatus,
    SendTicket, TicketState, Withdrawn, code,
};
use serde::{Deserialize, Serialize};

use super::bubbles::put_note;
use super::jobs::FRESH;
use super::{Core, chat_of, put_again};
use crate::host::HostCall;
use crate::tool_mentions::NoteKind;
use crate::{texts, ui};

/// Of the message that asked, with the job and the turn after it.
const REPLY: &str = "reply/";
/// How long the host answers for a send that ended, in milliseconds.
const REMEMBERED: i64 = 7 * 24 * 3_600_000;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Reply {
    /// The tool, by its id in Settings, and its name when it was asked.
    pub item: String,
    pub tool: String,
    pub sender: String,
    pub text: String,
    /// When the tool gave it, in Unix milliseconds.
    pub at: i64,
}

pub(super) fn reply_at(owner: Owner, turn: &str) -> RecordRef {
    RecordRef::new(owner, format!("{REPLY}{turn}"))
}

impl Core {
    pub(super) async fn send_reply(&self, at: &RecordRef, reply: &Reply) {
        if !self.take(at) {
            return;
        }
        let sent = self.hand_over(at, reply).await;
        self.let_go(at);
        let _ = self.logged("a reply", async { sent }).await;
    }

    async fn hand_over(&self, at: &RecordRef, reply: &Reply) -> Result<(), Error> {
        let (Owner::Message(message), Some(chat)) = (&at.owner, chat_of(at)) else {
            return Ok(());
        };
        let text = PartContent::Text {
            text: reply.text.clone(),
        };
        let send = SendRequest {
            reply_to: Some(message.id.clone()),
            band: Some(ui::auto_sent_mark(&reply.tool)),
            ..SendRequest::new(chat, at.key.clone(), vec![text.into()])
        };
        match self.call::<SendTicket>(HostCall::OutboxSend(send)).await {
            Ok(ticket) => self.settle(at, reply, &ticket).await,
            // No ticket exists, so nothing left.
            Err(error) => {
                self.not_sent(at, reply, texts::not_sent(Some(&error)))
                    .await
            }
        }
    }

    /// Ends a reply whose send ended. One that waits, for its pace or for the
    /// user, is heard of again.
    async fn settle(
        &self,
        at: &RecordRef,
        reply: &Reply,
        ticket: &SendTicket,
    ) -> Result<(), Error> {
        if ticket.state != TicketState::Ended {
            return Ok(());
        }
        let part = ticket.parts.first();
        match part.map(|part| part.state) {
            // Cancelled by the user, in the send's own card.
            Some(PartState::Sent | PartState::Cancelled) => self.end(at, None).await,
            Some(PartState::Failed) => {
                let error = part.and_then(|part| part.error.as_ref());
                self.not_sent(at, reply, texts::not_sent(error)).await
            }
            _ => self.unsure(at, reply).await,
        }
    }

    async fn not_sent(&self, at: &RecordRef, reply: &Reply, reason: Label) -> Result<(), Error> {
        let sender = reply.sender.clone();
        let kind = NoteKind::AutoFailed { sender, reason };
        self.end(at, Some((&reply.tool, kind))).await
    }

    async fn unsure(&self, at: &RecordRef, reply: &Reply) -> Result<(), Error> {
        let sender = reply.sender.clone();
        let kind = NoteKind::AutoUnsure { sender };
        self.end(at, Some((&reply.tool, kind))).await
    }

    /// Forgets a reply, with a note when there is something to say. Whoever
    /// ends it first says it.
    async fn end(&self, at: &RecordRef, say: Option<(&str, NoteKind)>) -> Result<(), Error> {
        let mut ops = vec![put_again(at, &true), Op::Delete(at.clone())];
        let id = at.key.strip_prefix(REPLY).unwrap_or(&at.key);
        let chat = chat_of(at);
        if let (Some(chat), Some((tool, kind))) = (&chat, say) {
            ops.extend(put_note(chat, id, &self.note(tool, kind)));
        }
        let says = ops.len() > 2;
        match self.batch(ops).await {
            Err(error) if error.code == code::GONE => return Ok(()),
            ended => ended?,
        }
        if let Some(chat) = chat.filter(|_| says) {
            self.draw(&chat, id).await;
        }
        Ok(())
    }

    /// One of the plugin's sends changed.
    pub(super) async fn reply_changed(&self, ticket: &SendTicket) -> Result<(), Error> {
        let token = &ticket.client_token;
        if ticket.state != TicketState::Ended || !token.starts_with(REPLY) {
            return Ok(());
        }
        let found = self.list(Some(&ticket.chat.account), token).await?;
        let found = found.into_iter().find(|record| record.at.key == *token);
        if let Some(record) = found
            && let Ok(reply) = serde_json::from_value(record.value)
        {
            self.settle(&record.at, &reply, ticket).await?;
        }
        Ok(())
    }

    /// Takes back the replies that wait to leave for people who may not ask
    /// their tool any more.
    pub(super) async fn take_back(&self, account: Option<&str>) -> Result<(), Error> {
        for record in self.list(account, REPLY).await? {
            let Ok(reply) = serde_json::from_value::<Reply>(record.value) else {
                continue;
            };
            let Some(chat) = chat_of(&record.at) else {
                continue;
            };
            let taken_away = self.taken_away(&chat, &reply.item, &reply.tool);
            if taken_away.await?.is_none() {
                continue;
            }
            let send = SendStatus::of_token(chat.account, record.at.key.clone());
            match self.call::<Withdrawn>(HostCall::OutboxWithdraw(send)).await {
                Ok(taken) => self.settle(&record.at, &reply, &taken.ticket).await?,
                Err(error) => self.log("a reply that waits", &error),
            }
        }
        Ok(())
    }

    /// Goes on with the replies an earlier instance left: the host knows
    /// whether it got them. One from before the plugin was turned `on` is not
    /// sent any more.
    pub(super) async fn resume_replies(
        self: &Rc<Self>,
        account: Option<&str>,
        on: i64,
    ) -> Result<(), Error> {
        for record in self.list(account, REPLY).await? {
            let Ok(reply) = serde_json::from_value::<Reply>(record.value) else {
                continue;
            };
            let Some(chat) = chat_of(&record.at) else {
                continue;
            };
            let status = SendStatus::of_token(&*chat.account, record.at.key.clone());
            let status = self
                .call::<SendTicket>(HostCall::OutboxStatus(status))
                .await;
            let at = &record.at;
            let age = (self.now)() - reply.at;
            match status {
                Ok(ticket) => self.settle(at, &reply, &ticket).await?,
                Err(error) if error.code != code::GONE => self.log("a reply", &error),
                Err(_) if age <= FRESH && reply.at > on => {
                    match self.taken_away(&chat, &reply.item, &reply.tool).await? {
                        None => self.send_reply(at, &reply).await,
                        Some(why) => self.not_sent(at, &reply, why).await?,
                    }
                }
                // Never sent late.
                Err(_) if age < REMEMBERED => {
                    self.not_sent(at, &reply, texts::CLOSED_UNSENT.into())
                        .await?;
                }
                Err(_) => self.unsure(at, &reply).await?,
            }
        }
        Ok(())
    }
}
