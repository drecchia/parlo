//! What goes in and out with a request of another program, and what a plugin
//! looks for in an account: `serve.*`, `chats.*`, `messages.query` and
//! `manage.mark-read`.

use futures_util::StreamExt as _;
use serde_json::Value;

use super::super::super::authorize::{Place, Thing};
use super::super::super::manifest::{CHATS_MANAGE, CONTACTS_LOOKUP, MESSAGES_READ};
use super::super::super::runtime::{Flow, Given};
use super::super::super::types::{
    Error, GetChat, GetContact, ListChats, LookupPhone, MarkRead, QueryMessages, Serve, code,
};
use super::super::gate::Op;
use super::super::gate::looks::Look;
use super::{Asked, answer, empty, parse};

impl Asked {
    pub(super) fn input(&self, request: &str) -> Result<Given, Error> {
        let Serve { cause } = parse(request)?;
        Ok(Given {
            bytes: self.shared.take_input(&self.live.id, &cause)?,
            // The delivery itself does, as long as it is open.
            keeps_awake: false,
        })
    }

    pub(super) async fn respond(&self, request: &str, mut bytes: Flow) -> Result<String, Error> {
        let Serve { cause } = parse(request)?;
        let output = self.shared.take_output(&self.live.id, &cause)?;
        while let Some(piece) = bytes.next().await {
            output
                .send(piece)
                .await
                .map_err(|_| Error::new(code::CANCELLED, "nobody reads the output any more"))?;
        }
        empty()
    }

    async fn look(&self, account: &str, capability: &str, look: Look) -> Result<String, Error> {
        let thing = Thing::Call(capability);
        // First what does not depend on the account.
        let consent = &self.live.grant().consent.capabilities;
        if !consent.contains(capability) {
            self.shared.allow(&self.live, thing, Place::App)?;
        }
        self.shared
            .allow(&self.live, thing, Place::Account(account))?;
        self.ready(account)?;
        let live = self.live.clone();
        let value: Value = self
            .worker(account, |reply| Op::Look { live, look, reply })
            .await?;
        answer(&value)
    }

    pub(super) async fn chat_of(&self, request: &str) -> Result<String, Error> {
        let GetChat { chat } = self.named(request).await?;
        self.shared
            .allow_chat(&self.live, Thing::Call(MESSAGES_READ), &chat)?;
        let account = chat.account.clone();
        self.look(&account, MESSAGES_READ, Look::Chat(chat)).await
    }

    pub(super) async fn list_chats(&self, request: &str) -> Result<String, Error> {
        let asked: ListChats = parse(request)?;
        let account = asked.account.clone();
        self.look(&account, MESSAGES_READ, Look::Chats(asked)).await
    }

    pub(super) async fn contact(&self, request: &str) -> Result<String, Error> {
        let asked: GetContact = self.named(request).await?;
        let account = asked.account.clone();
        self.look(&account, MESSAGES_READ, Look::Contact(asked))
            .await
    }

    pub(super) async fn lookup_phone(&self, request: &str) -> Result<String, Error> {
        let LookupPhone { account, to, ask } = parse(request)?;
        if !ask {
            return self.look(&account, MESSAGES_READ, Look::Id(to)).await;
        }
        self.look(&account, CONTACTS_LOOKUP, Look::Number(to)).await
    }

    pub(super) async fn query(&self, request: &str) -> Result<String, Error> {
        let asked: QueryMessages = self.named(request).await?;
        let account = asked.account.clone();
        self.look(&account, MESSAGES_READ, Look::Messages(asked))
            .await
    }

    pub(super) async fn mark_read(&self, request: &str) -> Result<String, Error> {
        let asked: MarkRead = self.named(request).await?;
        let account = asked.account.clone();
        self.look(&account, CHATS_MANAGE, Look::Mark(asked)).await
    }
}
