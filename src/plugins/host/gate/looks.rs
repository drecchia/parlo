//! What a plugin looks for in an account: its chats, messages and people, and
//! whether a number is on WhatsApp.
//!
//! A chat the plugin may not see, for its lock or its scope, answers as one that
//! is not there: not listed, not counted, and a number like any that WhatsApp
//! does not know.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::authorize::{self, Thing, out_of_scope};
use super::super::super::content;
use super::super::super::manifest::{CHATS_MANAGE, MESSAGES_READ};
use super::super::super::outbox::Failure;
use super::super::super::types::{
    Chat, ChatPage, ChatRef, Contact, Error, GetContact, ListChats, LookedUp, MarkRead, MarkedRead,
    MessagePage, QueryMessages, code,
};
use super::super::{Live, shown};
use super::{Gate, On, Op, Reply, told};
use crate::archive::Archive;
use crate::archive::plugins::Sought;
use crate::backend::Command;
use crate::model;

/// Where a page of messages ended: when, in which chat and with which message.
type Place = (i64, String, String);

/// On a page of chats or messages.
const MOST: usize = 200;
/// Numbers a plugin may have WhatsApp asked for, of one account in an hour.
const NUMBERS: usize = 30;
const HOUR: i64 = 60 * 60 * 1000;

pub enum Look {
    Chats(ListChats),
    Chat(ChatRef),
    Contact(GetContact),
    Messages(QueryMessages),
    /// The canonical id of a number or an id.
    Id(String),
    /// The same, and WhatsApp is asked.
    Number(String),
    Mark(MarkRead),
    /// After [`Self::Mark`] was done.
    Unread(String),
}

/// Numbers WhatsApp was asked for.
#[derive(Default)]
pub(super) struct Numbers {
    /// By the name the question has.
    asked: HashMap<String, Asking>,
    next: u64,
    /// When each plugin asked, in Unix milliseconds.
    lately: HashMap<String, VecDeque<i64>>,
}

struct Asking {
    hidden: bool,
    reply: Reply<Value>,
}

fn failed(_: rusqlite::Error) -> Error {
    Error::new(code::FAILED, "the archive could not be read")
}

fn said(answer: impl Serialize) -> Result<Value, Error> {
    serde_json::to_value(answer).map_err(|_| Error::new(code::FAILED, "it could not be written"))
}

fn limit(asked: usize) -> Result<usize, Error> {
    match asked {
        1..=MOST => Ok(asked),
        _ => Err(Error::new(
            code::INVALID_PARAMS,
            format!("`limit` is 1 to {MOST}"),
        )),
    }
}

fn odd_after() -> Error {
    Error::new(code::INVALID_PARAMS, "`after` is of no page before")
}

/// A number of 7 to 15 digits, or an id a message can go to.
fn address(to: &str) -> Result<String, Error> {
    let to = to.trim();
    let digits = to.strip_prefix('+').unwrap_or(to);
    let is_number = |text: &str| {
        (7..=15).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    if is_number(digits) {
        return Ok(format!("{digits}@s.whatsapp.net"));
    }
    let known = to
        .split_once('@')
        .is_some_and(|(user, server)| match server {
            "s.whatsapp.net" | "lid" => {
                !user.is_empty() && user.bytes().all(|b| b.is_ascii_digit())
            }
            "g.us" => !user.is_empty() && user.bytes().all(|b| b.is_ascii_digit() || b == b'-'),
            _ => false,
        });
    match known {
        true => Ok(to.to_owned()),
        false => Err(Error::new(
            code::INVALID_PARAMS,
            "`to` is a number of 7 to 15 digits, or the id of a person or a group",
        )),
    }
}

impl On {
    /// Whether the plugin may read this chat, as the archive has it.
    fn reads(&self, live: &Live, chat: &model::Chat) -> bool {
        let place = authorize::Place::Chat {
            account: &self.account,
            chat: &chat.id,
            locked: chat.locked,
        };
        let thing = Thing::Call(MESSAGES_READ);
        self.link.is_ready() && self.shared.allow(live, thing, place).is_ok()
    }

    fn told_chat(&self, chat: &model::Chat) -> Chat {
        Chat {
            chat: self.chat(&chat.id),
            name: chat.name.clone(),
            kind: shown::chat(chat).kind,
            archived: chat.archived,
            pinned: chat.pinned,
            muted: chat.muted(self.shared.now_ms() / 1000),
            unread: chat.unread,
            last_at: (chat.last_activity > 0).then_some(chat.last_activity * 1000),
            last_summary: chat.last.as_ref().map(|last| last.summary.clone()),
            can_write: chat.can_send(),
        }
    }

    fn chats(&self, archive: &Archive, live: &Live, asked: &ListChats) -> Result<Value, Error> {
        let limit = limit(asked.limit)?;
        // Pinned ones first, as the list has them; ids settle what is as old.
        let place = |chat: &model::Chat| {
            let pinned = if chat.pinned {
                chat.pinned_at.max(0) + 1
            } else {
                0
            };
            (pinned, chat.last_activity, chat.id.clone())
        };
        let after: Option<(i64, i64, String)> = match &asked.after {
            None => None,
            Some(after) => Some(serde_json::from_str(after).map_err(|_| odd_after())?),
        };
        let mut chats = archive.chats().map_err(failed)?;
        chats.retain(|chat| {
            self.reads(live, chat) && after.as_ref().is_none_or(|after| place(chat) < *after)
        });
        chats.sort_by_cached_key(|chat| std::cmp::Reverse(place(chat)));
        let more = chats.len() > limit;
        chats.truncate(limit);
        let after = chats.last().filter(|_| more);
        let after = after.map(|chat| json!(place(chat)).to_string());
        let chats = chats.iter().map(|chat| self.told_chat(chat));
        said(ChatPage {
            chats: chats.collect(),
            after,
        })
    }

    fn query(&self, archive: &Archive, live: &Live, asked: &QueryMessages) -> Result<Value, Error> {
        let limit = limit(asked.limit)?;
        let after: Option<Place> = match &asked.after {
            None => None,
            Some(after) => Some(serde_json::from_str(after).map_err(|_| odd_after())?),
        };
        // The place itself would count the messages of the chats between.
        let after = match after {
            None => None,
            Some((at, chat, id)) => {
                let known = archive.chat(&chat).map_err(failed)?;
                let known = known.filter(|known| self.reads(live, known));
                let place = match known {
                    Some(known) => archive.plugin_place(&known.id, &id).map_err(failed)?,
                    None => None,
                };
                // Deleted since: those of its second come again, and none is lost.
                Some(place.unwrap_or((at, i64::MAX, i64::MAX)))
            }
        };
        if let Some(chat) = &asked.chat {
            self.allow(archive, live, Thing::Call(MESSAGES_READ), chat)?;
        }
        // The archive has seconds: a moment inside one begins with the next.
        let second = |ms: i64| ms.div_euclid(1000) + i64::from(ms.rem_euclid(1000) > 0);
        // The others are not looked through, or the time it takes tells of them.
        let chats: Vec<String> = match &asked.chat {
            Some(chat) => vec![chat.clone()],
            None => {
                let chats = archive.chats().map_err(failed)?;
                let chats = chats.into_iter();
                chats
                    .filter(|chat| self.reads(live, chat))
                    .map(|chat| chat.id)
                    .collect()
            }
        };
        let sought = Sought {
            chats: &chats,
            words: asked.text.as_deref().unwrap_or_default(),
            since: asked.since.map(second),
            until: asked.until.map(second),
            before: after,
        };
        let mut wanted = |message: &model::Message| {
            let kind = content::kind(&message.content);
            let of_kind = asked.kinds.as_ref();
            of_kind.is_none_or(|kinds| kinds.iter().any(|known| known == kind))
        };
        // One more says whether any follows.
        let mut found = archive
            .plugin_search(&sought, limit + 1, &mut wanted)
            .map_err(failed)?;
        let more = found.len() > limit;
        found.truncate(limit);
        let after = found.last().filter(|_| more);
        let after = after
            .map(|(_, message)| json!((message.timestamp, &message.chat, &message.id)).to_string());
        let messages = found
            .iter()
            .map(|(_, message)| told(archive, Some(&self.link), &self.account, message));
        said(MessagePage {
            messages: messages.collect(),
            after,
        })
    }

    fn contact(
        &self,
        archive: &Archive,
        live: &Live,
        asked: &GetContact,
        canonical: &dyn Fn(&str) -> String,
    ) -> Result<Value, Error> {
        let none = || Error::new(code::NOT_FOUND, "there is no such person");
        let id = canonical(&address(&asked.id)?);
        let chat = archive.chat(&id).map_err(failed)?;
        if chat.as_ref().is_some_and(|chat| !self.reads(live, chat)) {
            return Err(none());
        }
        let text = |name: &Option<String>| name.clone().filter(|name| !name.trim().is_empty());
        let known = archive.contact(&id).map_err(failed)?;
        let contact = known.map(|known| Contact {
            saved_name: text(&known.full_name),
            first_name: known.first_name().map(str::to_owned),
            profile_name: text(&known.push_name),
            id: id.clone(),
        });
        // One who only wrote has a chat, and no name of their own here.
        let contact = contact.or_else(|| {
            chat.map(|chat| Contact {
                id: chat.id,
                saved_name: None,
                first_name: None,
                profile_name: None,
            })
        });
        said(contact.ok_or_else(none)?)
    }
}

impl Gate {
    pub(super) fn look(
        &mut self,
        archive: &Archive,
        canonical: &dyn Fn(&str) -> String,
        commands: &UnboundedSender<Command>,
        live: Arc<Live>,
        look: Look,
        reply: Reply<Value>,
    ) {
        let Some(on) = &self.on else {
            return;
        };
        let answer = match look {
            Look::Chats(asked) => on.chats(archive, &live, &asked),
            Look::Chat(chat) => on
                .allow(archive, &live, Thing::Call(MESSAGES_READ), &chat.chat)
                .and_then(|_| archive.chat(&chat.chat).map_err(failed))
                .and_then(|chat| chat.ok_or_else(out_of_scope))
                .and_then(|chat| said(on.told_chat(&chat))),
            Look::Contact(asked) => on.contact(archive, &live, &asked, canonical),
            Look::Messages(asked) => on.query(archive, &live, &asked),
            Look::Id(to) => address(&to).and_then(|to| {
                said(LookedUp {
                    chat: Some(canonical(&to)),
                    on_whatsapp: None,
                })
            }),
            Look::Number(to) => match address(&to) {
                Ok(to) => return self.ask_number(archive, &live, canonical(&to), reply),
                Err(error) => Err(error),
            },
            Look::Mark(asked) => {
                let chat = asked.chat;
                match on.allow(archive, &live, Thing::Call(CHATS_MANAGE), &chat) {
                    Ok(_) => {
                        // In the order they are sent, so the second sees what
                        // the first did.
                        let _ = commands.send(Command::MarkRead {
                            chat: chat.clone(),
                            receipts: asked.receipts,
                        });
                        let _ = commands.send(Command::Plugin(Box::new(Op::Look {
                            live,
                            look: Look::Unread(chat),
                            reply,
                        })));
                        return;
                    }
                    Err(error) => Err(error),
                }
            }
            Look::Unread(chat) => archive.chat(&chat).map_err(failed).and_then(|chat| {
                let unread = chat.map_or(0, |chat| chat.unread);
                said(MarkedRead { unread })
            }),
        };
        let _ = reply.send(answer);
    }

    fn ask_number(&mut self, archive: &Archive, live: &Live, chat: String, reply: Reply<Value>) {
        let Some(on) = &self.on else {
            return;
        };
        let known = archive.chat(&chat).ok().flatten();
        if chat.ends_with("@g.us") {
            // Nobody can ask for a group; the account is in it or not.
            let here = known.is_some_and(|known| on.reads(live, &known));
            let _ = reply.send(said(LookedUp {
                chat: here.then_some(chat),
                on_whatsapp: Some(here),
            }));
            return;
        }
        let now = on.shared.now_ms();
        let lately = self.numbers.lately.entry(live.id.clone()).or_default();
        lately.retain(|at| (0..HOUR).contains(&(now - at)));
        if lately.len() >= NUMBERS {
            let error = Error::new(code::RATE_LIMITED, "too many numbers were asked for");
            let _ = reply.send(Err(error.retryable()));
            return;
        }
        lately.push_back(now);
        // WhatsApp is asked for a hidden one too, or the time it takes tells.
        let hidden = known.is_some_and(|known| !on.reads(live, &known));
        let name = format!("number-{}", self.numbers.next);
        self.numbers.next += 1;
        self.sends.lookups.push((name.clone(), chat));
        self.numbers.asked.insert(name, Asking { hidden, reply });
    }

    /// WhatsApp answered for a number. Gives it back when a send asked.
    pub(super) fn number_known(
        &mut self,
        name: &str,
        answer: Result<Option<String>, Failure>,
    ) -> Option<Result<Option<String>, Failure>> {
        let Some(Asking { hidden, reply }) = self.numbers.asked.remove(name) else {
            return Some(answer);
        };
        let _ = reply.send(answer.map_err(|why| why.error()).and_then(|known| {
            let chat = known.filter(|_| !hidden);
            said(LookedUp {
                on_whatsapp: Some(chat.is_some()),
                chat,
            })
        }));
        None
    }
}
