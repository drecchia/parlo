//! A message and a chat as conditions and trees know them.

use super::super::content;
use super::super::data::trees::Fingerprint;
use super::super::types::ChatKind;
use super::{ChatFacts, Facts};
use crate::model;

/// What the window can tell a message by, to notice that a tree was drawn for
/// what it said before. Never stored: the archive's own print, which knows the
/// file too, decides what is loaded.
pub fn print(content: &model::Content) -> Fingerprint {
    Fingerprint::of(content::kind(content), content::text(content), None)
}

pub fn chat(chat: &model::Chat) -> ChatFacts {
    ChatFacts {
        locked: chat.locked,
        kind: if chat.is_channel() {
            ChatKind::Channel
        } else {
            match chat.kind {
                model::ChatKind::Direct => ChatKind::Direct,
                model::ChatKind::Group => ChatKind::Group,
                model::ChatKind::Broadcast => ChatKind::Broadcast,
            }
        },
    }
}

/// What a condition can say of a message.
pub fn facts(message: &model::Message, chat: ChatKind) -> Facts<'static> {
    Facts {
        kind: Some(content::kind(&message.content)),
        from_me: Some(message.from_me),
        chat_kind: Some(chat),
        has_text: Some(content::text(&message.content).is_some_and(|text| !text.trim().is_empty())),
        mention: None,
    }
}
