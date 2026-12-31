//! What a message's content means for its history.

use parlo_plugin_types::Content;

/// Whether it is worth keeping: something to show, and a message.
pub fn is_version(content: &Content) -> bool {
    !matches!(
        content,
        Content::Revoked
            | Content::Unsupported
            | Content::PhoneOnly { .. }
            | Content::DisappearingTimer
            | Content::Call
    )
}

/// The declared size of the file, `None` inside for one that declared none;
/// `None` outside for a message without a file.
pub fn media_size(content: &Content) -> Option<Option<u64>> {
    match content {
        Content::Image { size, .. }
        | Content::Video { size, .. }
        | Content::Audio { size, .. }
        | Content::Document { size, .. }
        | Content::Sticker { size, .. } => Some(*size),
        _ => None,
    }
}

/// The text a version shows: its body, or its media's caption.
pub fn text_of(content: &Content) -> Option<&str> {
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
