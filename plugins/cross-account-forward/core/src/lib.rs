//! What the cross-account-forward plugin decides, apart from the host's API.
//!
//! WhatsApp forwards natively only inside one session. To another account
//! linked here a message is sent anew by that account: text as new text, a
//! location as a new location, media as a new upload of the file the source
//! account downloaded. The copy never carries the "Forwarded" label.
//!
//! [`Plugin`] takes the deliveries and the answers of the host, and gives back
//! the calls to make, so a test can end it between any two. [`Job`] is one
//! forward, from the click to what every chat got.
//!
//! Names follow `src/cross_forward.rs` of the branch; see `PARITY.md`.

mod host;
mod job;
mod plugin;
mod tasks;
pub mod text;

use parlo_plugin_types::{
    Accepts, Account, AccountState, Content, Destination, Destinations, Label, Local, Message,
    PartContent,
};

pub use host::{HostCall, Output};
pub use job::{Heard, Job, Outcome};
pub use plugin::Plugin;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Document,
}

/// A media message to upload again from another account.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaResend {
    pub kind: MediaKind,
    /// The type the original declared, if any.
    pub mime: Option<String>,
    pub file_name: Option<String>,
    pub caption: Option<String>,
    pub voice_note: bool,
    pub waveform: Vec<u8>,
    pub seconds: Option<u32>,
    pub gif: bool,
}

/// What one message becomes when another account sends it.
#[derive(Clone, Debug, PartialEq)]
pub enum Resend {
    Text {
        text: String,
    },
    Location {
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    },
    Media(MediaResend),
}

/// Why a message cannot go to another account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    Poll,
    Sticker,
    ViewOnce,
    LiveLocation,
    Contact,
    /// Buttons, lists and other interactive messages.
    Interactive,
    /// A deleted message, a call, a system row, or anything unknown.
    Other,
    /// The message is no longer in the source account's archive.
    Missing,
}

fn filled(text: &Option<String>) -> Option<String> {
    text.clone().filter(|text| !text.trim().is_empty())
}

/// What `content` becomes when another account sends it, or why it cannot.
pub fn resend_of(content: &Content) -> Result<Resend, Unsupported> {
    let media = |kind, mime: &Option<String>, caption: &Option<String>| MediaResend {
        kind,
        mime: filled(mime),
        file_name: None,
        caption: filled(caption),
        voice_note: false,
        waveform: Vec::new(),
        seconds: None,
        gif: false,
    };
    match content {
        Content::Text { text } if !text.trim().is_empty() => {
            Ok(Resend::Text { text: text.clone() })
        }
        Content::Image { caption, mime, .. } => {
            Ok(Resend::Media(media(MediaKind::Image, mime, caption)))
        }
        Content::Video {
            caption, mime, gif, ..
        } => Ok(Resend::Media(MediaResend {
            gif: *gif,
            ..media(MediaKind::Video, mime, caption)
        })),
        Content::Audio {
            voice,
            seconds,
            mime,
            waveform,
            ..
        } => Ok(Resend::Media(MediaResend {
            voice_note: *voice,
            waveform: waveform.clone(),
            seconds: *seconds,
            ..media(MediaKind::Audio, mime, &None)
        })),
        Content::Document {
            name,
            caption,
            mime,
            ..
        } => Ok(Resend::Media(MediaResend {
            file_name: filled(name),
            ..media(MediaKind::Document, mime, caption)
        })),
        Content::Location {
            latitude,
            longitude,
            name,
            address,
        } => Ok(Resend::Location {
            latitude: *latitude,
            longitude: *longitude,
            name: filled(name),
            address: filled(address),
        }),
        Content::Poll { .. } => Err(Unsupported::Poll),
        Content::Sticker { .. } | Content::StickerPack { .. } => Err(Unsupported::Sticker),
        Content::PhoneOnly {
            live_location: true,
        }
        | Content::LiveLocation { .. } => Err(Unsupported::LiveLocation),
        Content::PhoneOnly { .. } => Err(Unsupported::ViewOnce),
        Content::Contact { .. } => Err(Unsupported::Contact),
        Content::Interactive { .. } => Err(Unsupported::Interactive),
        // Empty texts, and any kind added later: what is not known here is
        // not sent from another account.
        _ => Err(Unsupported::Other),
    }
}

/// [`resend_of`] for a message as it was read; `None` is one that is gone.
pub fn cross_forward_item(message: Option<&Message>) -> Result<Resend, Unsupported> {
    let message = message.ok_or(Unsupported::Missing)?;
    if message.details.view_once {
        return Err(Unsupported::ViewOnce);
    }
    resend_of(&message.content)
}

/// The kinds among `found` that stop a forward to another account, each
/// once, in the order first met.
pub fn blockers(found: impl IntoIterator<Item = Unsupported>) -> Vec<Unsupported> {
    let mut kinds = Vec::new();
    for kind in found {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
}

impl MediaResend {
    /// The copy as `outbox.send` takes it, with the file it is made of. A
    /// message that declared no type takes the file's.
    pub fn part(self, file: &Local) -> PartContent {
        let Self {
            mime,
            caption,
            file_name,
            ..
        } = self;
        let blob = file.blob.clone();
        let mime = mime.or_else(|| file.mime.clone());
        match self.kind {
            MediaKind::Image => PartContent::Image {
                blob,
                mime,
                caption,
            },
            MediaKind::Video => PartContent::Video {
                blob,
                mime,
                caption,
                gif: self.gif,
            },
            MediaKind::Audio => PartContent::Audio {
                blob,
                mime,
                name: file_name,
                voice: self.voice_note,
                seconds: self.seconds,
                waveform: self.waveform,
            },
            MediaKind::Document => PartContent::Document {
                blob,
                name: file_name.unwrap_or_else(|| "file".to_owned()),
                mime,
                caption,
            },
        }
    }
}

/// Whether the account is linked here, also while it is offline.
pub fn is_linked(account: &Account) -> bool {
    !matches!(
        account.state,
        AccountState::NeedsLinking | AccountState::LoggedOut
    )
}

const ROW: &str = "account:";

/// The kinds [`resend_of`] has a copy for.
const KINDS: [&str; 6] = ["text", "image", "video", "audio", "document", "location"];

/// One place to forward to for each linked account. The host leaves out the
/// one on screen, and checks the messages before any is picked.
pub fn destinations(accounts: &[Account]) -> Destinations {
    let rows = accounts
        .iter()
        // One that was never linked has no id.
        .filter(|account| is_linked(account) && account.id.is_some())
        .map(|account| Destination {
            id: format!("{ROW}{}", account.account),
            account: Some(account.account.clone()),
            note: Some(Label::with(text::NOTE, [])),
            accepts: Some(Accepts {
                kinds: Some(KINDS.map(str::to_owned).into()),
                view_once: Some(false),
                max_bytes: None,
            }),
            otherwise: Some(Label::with(text::BLOCKED, [])),
            ..Destination::default()
        })
        .collect();
    Destinations { rows }
}

/// The account a row of [`destinations`] sends from.
pub(crate) fn account_of(row: &str) -> Option<&str> {
    row.strip_prefix(ROW)
}

#[cfg(test)]
mod tests;
