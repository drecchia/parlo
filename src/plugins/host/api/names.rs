//! The chats a request names. A plugin may have kept an id from before a
//! privacy id got its number, or have one from another program: here, and only
//! here, each becomes the id the chat goes by now, before anything asks
//! whether the plugin may see it.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;

use super::super::super::types::{
    Batch, CallRef, ChatRef, Close, CompareAndSet, EnsureLocal, Error, GetChat, GetContact,
    ItemRef, MarkRead, MessageRef, Op as RecordOp, Open, Owner, Part, Query, QueryMessages,
    ReadMessages, Record, RecordRef, Refresh, SendRequest, SetSetting, SettingRef, Source,
    TicketRef, Toast, UiKey,
};
use super::super::gate::Op;
use super::{Asked, SetRequest, parse};

/// Something that names chats: each with its account.
pub(super) trait Names {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String));
}

/// Those that are one chat of one account.
macro_rules! chats {
    ($($kind:ty),*) => {$(
        impl Names for $kind {
            fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
                name(&self.account, &mut self.chat);
            }
        }
    )*};
}

/// Those that name chats in these fields.
macro_rules! within {
    ($($kind:ty: $($field:ident),+;)*) => {$(
        impl Names for $kind {
            fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
                $(self.$field.each(name);)+
            }
        }
    )*};
}

chats!(ChatRef, MessageRef, TicketRef, ItemRef, CallRef, MarkRead);

within! {
    Batch: ops;
    Close: key;
    CompareAndSet: chat;
    EnsureLocal: message;
    GetChat: chat;
    Open: key;
    Part: of;
    Query: owner;
    ReadMessages: messages;
    Record: at, source;
    RecordRef: owner;
    Refresh: chat;
    SendRequest: chat, parts;
    SetRequest: key;
    SetSetting: chat;
    SettingRef: chat;
    Source: message;
    Toast: chat;
}

impl Names for GetContact {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
        name(&self.account, &mut self.id);
    }
}

impl Names for QueryMessages {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
        if let Some(chat) = &mut self.chat {
            name(&self.account, chat);
        }
    }
}

impl Names for RecordOp {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
        match self {
            Self::Put(record) => record.each(name),
            Self::Delete(at) => at.each(name),
        }
    }
}

impl Names for Owner {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
        match self {
            Self::Message(at) => at.each(name),
            Self::Ticket(at) => at.each(name),
            Self::Call(at) => at.each(name),
            Self::Chat(at) => at.each(name),
            Self::None(_) => {}
        }
    }
}

impl Names for UiKey {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
        match self {
            Self::Message(at) => at.each(name),
            Self::Ticket(at) => at.each(name),
            Self::Item(at) => at.each(name),
            Self::Call(at) => at.each(name),
            Self::Chat(at) => at.each(name),
            Self::Default(_) => {}
        }
    }
}

impl<T: Names> Names for Option<T> {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
        if let Some(named) = self {
            named.each(name);
        }
    }
}

impl<T: Names> Names for Vec<T> {
    fn each(&mut self, name: &mut dyn FnMut(&str, &mut String)) {
        for named in self {
            named.each(name);
        }
    }
}

impl Asked {
    /// Reads a request, and has it name its chats as they are called now.
    pub(super) async fn named<T: DeserializeOwned + Names>(
        &self,
        request: &str,
    ) -> Result<T, Error> {
        let mut asked: T = parse(request)?;
        // Only a privacy id changes, and only once: no other asks anybody.
        let mut old: BTreeMap<String, Vec<String>> = BTreeMap::new();
        asked.each(&mut |account, chat| {
            let is_now = |chat: &str| {
                let link = self.shared.link(account);
                link.is_some_and(|link| link.chat(chat).is_some())
            };
            if chat.ends_with("@lid") && !is_now(chat) {
                let of = old.entry(account.to_owned()).or_default();
                of.push(chat.clone());
            }
        });
        let mut now: BTreeMap<(String, String), String> = BTreeMap::new();
        for (account, chats) in old {
            // Without an answer the ids stay, and what comes next says why the
            // account gives none.
            let of = chats.clone();
            let answer = self.worker(&account, |reply| Op::Canonical { chats: of, reply });
            for (old, new) in chats.into_iter().zip(answer.await.unwrap_or_default()) {
                now.insert((account.clone(), old), new);
            }
        }
        if !now.is_empty() {
            asked.each(&mut |account, chat| {
                if let Some(new) = now.get(&(account.to_owned(), chat.clone())) {
                    chat.clone_from(new);
                }
            });
        }
        Ok(asked)
    }
}
