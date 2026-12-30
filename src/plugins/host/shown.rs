//! A message and a chat as plugins know them.

use super::super::data::trees::Fingerprint;
use super::super::types::{ChatKind, Content};
use super::{ChatFacts, Facts};
use crate::model;

/// What a plugin is told a message holds. A kind the contract does not have
/// yet is `Unsupported`, and says no more.
pub fn content(content: &model::Content) -> Content {
    use model::Content as Here;
    match content {
        Here::Text { text, .. } => Content::Text { text: text.clone() },
        Here::Audio {
            media,
            seconds,
            voice_note,
            ..
        } => Content::Audio {
            voice: *voice_note,
            seconds: *seconds,
            mime: Some(media.mime.clone()),
        },
        Here::Image { caption, .. } => Content::Image {
            caption: caption.clone(),
        },
        Here::Video {
            caption, seconds, ..
        } => Content::Video {
            caption: caption.clone(),
            seconds: *seconds,
        },
        Here::Document {
            media,
            file_name,
            caption,
            ..
        } => Content::Document {
            name: Some(file_name.clone()),
            caption: caption.clone(),
            mime: Some(media.mime.clone()),
        },
        Here::Sticker { .. } => Content::Sticker,
        Here::Interactive { text, .. } => Content::Interactive { text: text.clone() },
        _ => Content::Unsupported,
    }
}

/// The same content's name in conditions, without copying its text.
pub fn kind(content: &model::Content) -> Option<&'static str> {
    use model::Content as Here;
    match content {
        Here::Text { .. } => Some("text"),
        Here::Audio { .. } => Some("audio"),
        Here::Image { .. } => Some("image"),
        Here::Video { .. } => Some("video"),
        Here::Document { .. } => Some("document"),
        Here::Sticker { .. } => Some("sticker"),
        _ => None,
    }
}

/// What the window can tell a message by, to notice that a tree was drawn for
/// what it said before. Never stored: the archive's own print, which knows the
/// file too, decides what is loaded.
pub fn print(content: &model::Content) -> Fingerprint {
    use model::Content as Here;
    let text = match content {
        Here::Text { text, .. } | Here::Interactive { text, .. } => Some(text.as_str()),
        Here::Image { caption, .. }
        | Here::Video { caption, .. }
        | Here::Document { caption, .. }
        | Here::StickerPack { caption, .. } => caption.as_deref(),
        _ => None,
    };
    let kind = match content {
        Here::Revoked => "revoked",
        other => kind(other).unwrap_or("other"),
    };
    Fingerprint::of(kind, text, None)
}

/// Whether its text or caption has more than spaces, without copying it.
pub fn has_text(content: &model::Content) -> bool {
    use model::Content as Here;
    let text = match content {
        Here::Text { text, .. } | Here::Interactive { text, .. } => Some(text.as_str()),
        Here::Image { caption, .. }
        | Here::Video { caption, .. }
        | Here::Document { caption, .. } => caption.as_deref(),
        _ => None,
    };
    text.is_some_and(|text| !text.trim().is_empty())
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
        kind: kind(&message.content),
        from_me: Some(message.from_me),
        chat_kind: Some(chat),
        has_text: Some(has_text(&message.content)),
    }
}
