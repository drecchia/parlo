//! What plugins show: the trees they send, kept and drawn by the host.
//!
//! A plugin sends JSON. [`tree`] checks it on the plugin's thread, [`keeper`]
//! holds what passed, and [`draw`] draws it with Parlo's own controls, so the
//! interface thread never reads JSON and never waits for a plugin.

pub mod draw;
pub mod keeper;
pub mod tree;

use super::types::{UiKey, draft};

/// A place where plugins may draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// Under a message's bubble.
    MessageBand,
    /// A message's context menu.
    MessageMenu,
    /// A chat's row menu and header menu.
    ChatMenu,
    /// On the card of a held send.
    TicketBand,
    /// Above the message box.
    ComposerBand,
    /// In the dialog that makes a poll.
    PollBand,
    /// Under the plugin's own settings.
    SettingsBand,
    /// Rows of the Forward dialog. It holds no tree, see [`super::forward`].
    ForwardDestination,
    /// Between a chat's messages, where the user alone sees it.
    TimelineBand,
    /// A mark in a chat's header, with a tip.
    ChatBadge,
    /// Names the user can write in the message box after `@`.
    ComposerMention,
    /// On the screen of a call.
    CallBand,
    /// A dialog of the plugin's, which `ui.open` draws.
    Dialog,
}

impl Anchor {
    pub const ALL: [Self; 13] = [
        Self::MessageBand,
        Self::MessageMenu,
        Self::ChatMenu,
        Self::TicketBand,
        Self::ComposerBand,
        Self::PollBand,
        Self::SettingsBand,
        Self::ForwardDestination,
        Self::TimelineBand,
        Self::ChatBadge,
        Self::ComposerMention,
        Self::CallBand,
        Self::Dialog,
    ];

    /// The name manifests, `ui.set` and `ui.action` use.
    pub const fn literal(self) -> &'static str {
        match self {
            Self::MessageBand => "message-band",
            Self::MessageMenu => "message-menu",
            Self::ChatMenu => "chat-menu",
            Self::TicketBand => draft::TICKET_BAND,
            Self::ComposerBand => draft::COMPOSER_BAND,
            Self::PollBand => draft::POLL_BAND,
            Self::SettingsBand => draft::SETTINGS_BAND,
            Self::ForwardDestination => draft::FORWARD_DESTINATION,
            Self::TimelineBand => draft::TIMELINE_BAND,
            Self::ChatBadge => draft::CHAT_BADGE,
            Self::ComposerMention => draft::COMPOSER_MENTION,
            Self::CallBand => draft::CALL_BAND,
            Self::Dialog => draft::DIALOG,
        }
    }

    pub fn from_literal(literal: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|anchor| anchor.literal() == literal)
    }

    /// Whether the anchor holds a menu's items rather than a tree.
    pub const fn is_menu(self) -> bool {
        matches!(self, Self::MessageMenu | Self::ChatMenu)
    }

    /// Whether a tree here can be kept for `key`.
    pub const fn takes(self, key: &UiKey) -> bool {
        match key {
            UiKey::Default(_) => !matches!(
                self,
                Self::TicketBand | Self::TimelineBand | Self::ChatBadge
            ),
            UiKey::Message(_) => matches!(self, Self::MessageBand | Self::MessageMenu),
            UiKey::Chat(_) => matches!(
                self,
                Self::ChatMenu
                    | Self::ComposerBand
                    | Self::PollBand
                    | Self::ChatBadge
                    | Self::Dialog
            ),
            UiKey::Ticket(_) => matches!(self, Self::TicketBand),
            UiKey::Item(_) => matches!(self, Self::TimelineBand),
            // A call is drawn wherever the message that stands for it is.
            UiKey::Call(_) => {
                matches!(self, Self::CallBand | Self::MessageBand | Self::MessageMenu)
            }
        }
    }
}
