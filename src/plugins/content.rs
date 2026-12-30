//! A message as plugins know it, from the archive's own.

use std::path::PathBuf;

use super::types::{Content, Details, Message, MessageRef, Quoted, Status};
use crate::i18n::{Locale, gettext};
use crate::model;
use crate::model::Content as Here;

/// What a plugin is told a message holds. Never a path, a download key or the
/// bytes of the preview picture.
pub fn content(content: &Here) -> Content {
    match content {
        Here::Text { text, .. } => Content::Text { text: text.clone() },
        Here::Interactive { text, .. } => Content::Interactive { text: text.clone() },
        Here::Image { caption, media, .. } => Content::Image {
            caption: caption.clone(),
            mime: mime(media),
            size: size(media),
            width: media.width,
            height: media.height,
            here: media.path.is_some(),
        },
        Here::Video {
            caption,
            media,
            seconds,
            gif,
            note,
        } => Content::Video {
            caption: caption.clone(),
            seconds: *seconds,
            mime: mime(media),
            size: size(media),
            width: media.width,
            height: media.height,
            here: media.path.is_some(),
            gif: *gif,
            note: *note,
        },
        Here::Audio {
            media,
            seconds,
            voice_note,
            waveform,
        } => Content::Audio {
            voice: *voice_note,
            seconds: *seconds,
            mime: mime(media),
            size: size(media),
            here: media.path.is_some(),
            waveform: waveform.clone(),
        },
        Here::Document {
            media,
            file_name,
            caption,
            ..
        } => Content::Document {
            name: Some(file_name.clone()),
            caption: caption.clone(),
            mime: mime(media),
            size: size(media),
            here: media.path.is_some(),
        },
        Here::Sticker { media, .. } => Content::Sticker {
            mime: mime(media),
            size: size(media),
            width: media.width,
            height: media.height,
            here: media.path.is_some(),
        },
        Here::StickerPack { name, caption, .. } => Content::StickerPack {
            name: name.clone(),
            caption: caption.clone(),
        },
        Here::Location {
            latitude,
            longitude,
            name,
            address,
        } => Content::Location {
            latitude: *latitude,
            longitude: *longitude,
            name: name.clone(),
            address: address.clone(),
        },
        Here::LiveLocation {
            latitude,
            longitude,
            accuracy_m,
            ended,
            ..
        } => Content::LiveLocation {
            latitude: *latitude,
            longitude: *longitude,
            accuracy_m: *accuracy_m,
            ended: *ended,
        },
        Here::Contact {
            display_name,
            vcard,
        } => Content::Contact {
            name: display_name.clone(),
            vcard: vcard.clone(),
        },
        Here::Poll {
            question, options, ..
        } => Content::Poll {
            question: question.clone(),
            options: options.clone(),
        },
        Here::GroupInvitation { name, caption, .. } => Content::GroupInvitation {
            name: name.clone(),
            caption: caption.clone(),
        },
        Here::Call { .. } => Content::Call,
        Here::DisappearingTimer { .. } => Content::DisappearingTimer,
        Here::PhoneOnly { live_location, .. } => Content::PhoneOnly {
            live_location: *live_location,
        },
        Here::Revoked => Content::Revoked,
        Here::Unsupported { .. } => Content::Unsupported,
    }
}

/// What a bubble draws for a content with a file, without its caption. None for
/// one that has none, see [`line`].
pub fn drawn(content: &Content, path: Option<PathBuf>) -> Option<Here> {
    let media = |mime: &Option<String>, size: Option<u64>, width, height| model::Media {
        mime: mime.clone().unwrap_or_default(),
        size: size.unwrap_or_default(),
        width,
        height,
        album: None,
        path: path.clone(),
        state: model::MediaState::default(),
    };
    Some(match content {
        Content::Image {
            mime,
            size,
            width,
            height,
            ..
        } => Here::Image {
            caption: None,
            media: media(mime, *size, *width, *height),
            motion: None,
        },
        Content::Video {
            seconds,
            mime,
            size,
            width,
            height,
            gif,
            note,
            ..
        } => Here::Video {
            caption: None,
            media: media(mime, *size, *width, *height),
            seconds: *seconds,
            gif: *gif,
            note: *note,
        },
        Content::Audio {
            voice,
            seconds,
            mime,
            size,
            waveform,
            ..
        } => Here::Audio {
            media: media(mime, *size, None, None),
            seconds: *seconds,
            voice_note: *voice,
            waveform: waveform.clone(),
        },
        Content::Document {
            name, mime, size, ..
        } => Here::Document {
            media: media(mime, *size, None, None),
            file_name: name.clone().unwrap_or_default(),
            caption: None,
            pages: None,
        },
        Content::Sticker {
            mime,
            size,
            width,
            height,
            ..
        } => Here::Sticker {
            media: media(mime, *size, *width, *height),
            animated: false,
            audio: None,
        },
        _ => return None,
    })
}

/// One line about a content that has neither a file nor a text.
pub fn line(content: &Content, locale: Locale) -> String {
    let (kind, name) = match content {
        Content::StickerPack { name, .. } => ("Sticker pack", Some(name)),
        Content::Location { name, .. } => ("Location", name.as_ref()),
        Content::LiveLocation { .. }
        | Content::PhoneOnly {
            live_location: true,
        } => ("Live location", None),
        Content::Contact { name, .. } => ("Contact", Some(name)),
        Content::Poll { question, .. } => ("Poll", Some(question)),
        Content::GroupInvitation { name, .. } => ("Invited", name.as_ref()),
        Content::Revoked => ("This message was deleted", None),
        Content::DisappearingTimer => ("Disappearing messages", None),
        Content::PhoneOnly { .. } => ("Message on your phone", None),
        _ => ("Unsupported message", None),
    };
    let kind = gettext(locale, kind);
    match name.filter(|name| !name.is_empty()) {
        Some(name) => format!("{kind}: {name}"),
        None => kind.into_owned(),
    }
}

fn mime(media: &model::Media) -> Option<String> {
    (!media.mime.is_empty()).then(|| media.mime.clone())
}

/// The archive writes 0 for a size the sender did not declare.
fn size(media: &model::Media) -> Option<u64> {
    (media.size > 0).then_some(media.size)
}

/// The content's name in conditions, without copying it.
pub fn kind(content: &Here) -> &'static str {
    match content {
        Here::Text { .. } => "text",
        Here::Interactive { .. } => "interactive",
        Here::Image { .. } => "image",
        Here::Video { .. } => "video",
        Here::Audio { .. } => "audio",
        Here::Document { .. } => "document",
        Here::Sticker { .. } => "sticker",
        Here::StickerPack { .. } => "sticker-pack",
        Here::Location { .. } => "location",
        Here::LiveLocation { .. } => "live-location",
        Here::Contact { .. } => "contact",
        Here::Poll { .. } => "poll",
        Here::GroupInvitation { .. } => "group-invitation",
        Here::Call { .. } => "call",
        Here::DisappearingTimer { .. } => "disappearing-timer",
        Here::PhoneOnly { .. } => "phone-only",
        Here::Revoked => "revoked",
        Here::Unsupported { .. } => "unsupported",
    }
}

/// The same name, of what a plugin was told.
pub fn kind_told(content: &Content) -> &'static str {
    match content {
        Content::Text { .. } => "text",
        Content::Interactive { .. } => "interactive",
        Content::Image { .. } => "image",
        Content::Video { .. } => "video",
        Content::Audio { .. } => "audio",
        Content::Document { .. } => "document",
        Content::Sticker { .. } => "sticker",
        Content::StickerPack { .. } => "sticker-pack",
        Content::Location { .. } => "location",
        Content::LiveLocation { .. } => "live-location",
        Content::Contact { .. } => "contact",
        Content::Poll { .. } => "poll",
        Content::GroupInvitation { .. } => "group-invitation",
        Content::Call => "call",
        Content::DisappearingTimer => "disappearing-timer",
        Content::PhoneOnly { .. } => "phone-only",
        Content::Revoked => "revoked",
        Content::Unsupported => "unsupported",
    }
}

/// The text or the caption.
pub fn text(content: &Here) -> Option<&str> {
    match content {
        Here::Text { text, .. } | Here::Interactive { text, .. } => Some(text),
        Here::Image { caption, .. }
        | Here::Video { caption, .. }
        | Here::Document { caption, .. }
        | Here::StickerPack { caption, .. }
        | Here::GroupInvitation { caption, .. } => caption.as_deref(),
        _ => None,
    }
}

/// The same, of what a plugin was told.
pub fn text_told(content: &Content) -> Option<&str> {
    match content {
        Content::Text { text } | Content::Interactive { text } => Some(text),
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. }
        | Content::StickerPack { caption, .. }
        | Content::GroupInvitation { caption, .. } => caption.as_deref(),
        _ => None,
    }
}

/// Says whether the file is on this computer, which can change after the
/// content was read.
pub fn set_here(content: &mut Content, is: bool) {
    match content {
        Content::Image { here, .. }
        | Content::Video { here, .. }
        | Content::Audio { here, .. }
        | Content::Document { here, .. }
        | Content::Sticker { here, .. } => *here = is,
        _ => {}
    }
}

/// The whole message. `name` gives what the chat shows for an id, helped by
/// the name that came with the message. `view_once` comes from the original
/// message: our own view-once photo is filed as a photo.
pub fn message(
    row: &model::Message,
    account: &str,
    view_once: bool,
    name: impl Fn(&str, Option<&str>) -> String,
) -> Message {
    let once = matches!(
        row.content,
        Here::PhoneOnly {
            view_once: true,
            ..
        }
    );
    Message {
        message: MessageRef {
            account: account.to_owned(),
            chat: row.chat.clone(),
            id: row.id.clone(),
        },
        content: content(&row.content),
        from_me: row.from_me,
        sender: row.sender.clone(),
        details: Details {
            at: row.timestamp.saturating_mul(1000),
            sender_name: name(&row.sender, row.sender_name.as_deref()),
            mentions: row.mentions.iter().map(|named| named.id.clone()).collect(),
            view_once: view_once || once,
            edited: row.edited,
            forwarded: row.forwarded,
            status: status(row.status),
            quoted: row.quoted.as_ref().map(|quoted| Quoted {
                id: quoted.id.clone(),
                sender: quoted.sender.clone(),
                sender_name: name(&quoted.sender, quoted.sender_name.as_deref()),
                summary: quoted.summary.clone(),
            }),
            summary: row.summary(),
        },
        copy: None,
    }
}

fn status(status: model::Delivery) -> Status {
    match status {
        model::Delivery::None => Status::None,
        model::Delivery::Pending => Status::Pending,
        model::Delivery::Sent => Status::Sent,
        model::Delivery::Delivered => Status::Delivered,
        model::Delivery::Read => Status::Read,
        model::Delivery::Played => Status::Played,
        model::Delivery::Failed => Status::Failed,
    }
}

#[cfg(test)]
mod tests;
