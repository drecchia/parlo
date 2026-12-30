//! What a request to the host is about, for a cancellation to find it by.

use std::fmt;

use serde::Deserializer;
use serde::de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};

use super::Origin;
use crate::plugins::engine::Place;
use crate::plugins::types::ChatRef;

/// More names than any request has: a batch holds 500 records.
const NAMES: usize = 1000;

/// Read once, as the request comes in on the plugin's own thread: whoever
/// cancels holds locks, and may be the interface.
pub(super) enum About {
    /// The accounts, and the chats in them, that it names anywhere.
    Names(Vec<(String, Option<String>)>),
    /// It could not be read, so it may be about anything.
    Unknown,
}

impl About {
    pub(super) fn read(request: &str) -> Self {
        let mut names = Vec::new();
        let mut json = serde_json::Deserializer::from_str(request);
        let read = Names(&mut names).deserialize(&mut json);
        match read.and_then(|_| json.end()) {
            Ok(()) => Self::Names(names),
            Err(_) => Self::Unknown,
        }
    }

    /// What the request names decides, and where it names no chat, the
    /// delivery it came from.
    pub(super) fn concerns(&self, place: &Place, from: Option<&Origin>) -> bool {
        let Self::Names(names) = self else {
            return true;
        };
        if let Place::Account(account) = place
            && names.iter().any(|(named, _)| named == account)
        {
            return true;
        }
        let mut chats = names
            .iter()
            .filter_map(|(account, chat)| {
                Some(ChatRef {
                    account: account.clone(),
                    chat: chat.clone()?,
                })
            })
            .peekable();
        if chats.peek().is_none() {
            return place.covers(from.and_then(|from| from.chat.as_ref()));
        }
        chats.any(|chat| place.covers(Some(&chat)))
    }
}

/// Goes through any JSON and keeps only the names. Its answer is the value
/// itself where that is a text.
struct Names<'a>(&'a mut Vec<(String, Option<String>)>);

impl<'de> DeserializeSeed<'de> for Names<'_> {
    type Value = Option<String>;

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<Self::Value, D::Error> {
        json.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Names<'_> {
    type Value = Option<String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Self::Value, A::Error> {
        let (mut account, mut chat) = (None, None);
        while let Some(name) = fields.next_key::<String>()? {
            let field = match name.as_str() {
                "account" => &mut account,
                "chat" => &mut chat,
                // The plugin's own data, whatever it looks like.
                "value" | "tree" | "options" | "body" => {
                    fields.next_value::<IgnoredAny>()?;
                    continue;
                }
                _ => {
                    fields.next_value_seed(Names(self.0))?;
                    continue;
                }
            };
            let text = fields.next_value_seed(Names(self.0))?;
            if field.is_some() && text.is_some() {
                // Which of the two counts is up to who reads it.
                return Err(A::Error::custom("a name comes twice"));
            }
            *field = text.or(field.take());
        }
        if let Some(account) = account {
            if self.0.len() >= NAMES {
                return Err(A::Error::custom("too many names"));
            }
            self.0.push((account, chat));
        }
        Ok(None)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Self::Value, A::Error> {
        while items.next_element_seed(Names(self.0))?.is_some() {}
        Ok(None)
    }

    fn visit_str<E>(self, text: &str) -> Result<Self::Value, E> {
        // Longer than any id: not worth a copy.
        Ok((text.len() <= 1024).then(|| text.to_owned()))
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}
