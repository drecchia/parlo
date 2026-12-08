//! Parlo (fork): one chat's own switch for automatic transcription of its new
//! incoming voice messages (#92), for while Settings > Transcription does not
//! cover every chat. It sits in the chat's info panel, after what the panel
//! shows of the chat (media, groups in common, members) and before Leave, and
//! in the chat list's menu beside the chat's own voice message speed.
//!
//! The switch reads `ChatAuto` (`src/app/auto_transcription.rs`): off and greyed out, with a way
//! to Settings, while no provider and API key are set; on and greyed out
//! while Settings covers every chat; otherwise the chat's own choice.

use egui::{Align, Sense};

use super::focus::{Stop, TabStop};
use super::widgets;
use crate::app::{App, ChatAuto};
use crate::i18n::gettext;
use crate::model::{Action, Chat, Page};
use crate::theme::{self, Icon};

/// What Settings' search is filled with when the row's link opens it: the
/// section's own (untranslated) title, which the search always matches.
const SETTINGS_SECTION: &str = "Transcription";

/// The row's line under its title, which follows the switch: what turning
/// it on would do, what it does, or why it cannot be turned here. In a group
/// it names the others, since our own voice messages are never sent.
fn description(locale: crate::i18n::Locale, state: ChatAuto, group: bool) -> String {
    match (state, group) {
        (ChatAuto::Unavailable, _) => gettext(
            locale,
            "Choose a transcription provider and save an API key in Settings to use this.",
        ),
        (ChatAuto::EveryChat, _) => gettext(
            locale,
            "On for every chat in Settings. Turn that off to choose chats one by one.",
        ),
        (ChatAuto::Chosen(true), false) => gettext(
            locale,
            "New voice messages in this chat are sent to your transcription provider (may incur cost).",
        ),
        (ChatAuto::Chosen(true), true) => gettext(
            locale,
            "New voice messages from others in this chat are sent to your transcription provider (may incur cost).",
        ),
        (ChatAuto::Chosen(false), false) => gettext(
            locale,
            "Send new voice messages in this chat to your transcription provider (may incur cost).",
        ),
        (ChatAuto::Chosen(false), true) => gettext(
            locale,
            "Send new voice messages from others in this chat to your transcription provider (may incur cost).",
        ),
    }
    .into_owned()
}

/// The switch's row in a chat's info panel, when the chat can have one. It
/// takes `stop` for the switch and the next stop for the link to Settings.
pub fn info_row(app: &mut App, ui: &mut egui::Ui, chat: &str, stop: u8) {
    let Some(known) = app.chat(chat) else {
        return;
    };
    if !crate::app::auto_transcription::offered(known) {
        return;
    }
    let state = app.chat_auto_transcription(known);
    let palette = app.palette;
    let locale = app.locale;
    let label = gettext(locale, "Auto-transcribe incoming voice messages");
    let description = description(locale, state, known.is_group());
    let mut turned = None;
    let mut open_settings = false;
    ui.horizontal(|ui| {
        let switch_room = 52.0;
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - switch_room).max(80.0));
            ui.spacing_mut().item_spacing.y = 2.0;
            let width = ui.available_width();
            let title = widgets::line(ui, &label, theme::medium(14.0), palette.text, width, 2);
            let (spot, _) = ui.allocate_exact_size(title.size(), Sense::hover());
            title.paint(ui, spot.min, palette.text);
            let line = widgets::line(
                ui,
                &description,
                theme::regular(12.5),
                palette.secondary,
                width,
                usize::MAX,
            );
            let (spot, _) = ui.allocate_exact_size(line.size(), Sense::hover());
            line.paint(ui, spot.min, palette.secondary);
            if matches!(state, ChatAuto::Unavailable | ChatAuto::EveryChat) {
                let link = gettext(locale, "Open transcription settings");
                let response = ui
                    .link(
                        egui::RichText::new(link.as_ref())
                            .font(theme::regular(12.5))
                            .color(palette.accent),
                    )
                    .tab_stop(Stop::InfoControl(stop.saturating_add(1)));
                theme::reveal_focus(&response);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Link, true, link.as_ref())
                });
                open_settings = response.clicked();
            }
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let (mut on, enabled) = match state {
                ChatAuto::Unavailable => (false, false),
                ChatAuto::EveryChat => (true, false),
                ChatAuto::Chosen(on) => (on, true),
            };
            let response = ui
                .add_enabled_ui(enabled, |ui| {
                    widgets::switch(ui, &mut on).tab_stop(Stop::InfoControl(stop))
                })
                .inner;
            theme::reveal_focus(&response);
            // A screen reader hears the cost along with the name.
            let spoken = format!("{label}. {description}");
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, &spoken)
            });
            ui.ctx()
                .data_mut(|data| data.insert_temp(switch_id(), response.rect));
            if response.changed() {
                turned = Some(on);
            }
        });
    });
    ui.add_space(4.0);
    if let Some(on) = turned {
        app.actions.push(Action::SetChatAutoTranscribe {
            chat: chat.to_owned(),
            on,
        });
    }
    if open_settings {
        app.actions.push(Action::Open(Page::Settings));
        app.actions
            .push(Action::SearchSettings(SETTINGS_SECTION.to_owned()));
    }
}

/// The menu item's label, turning the chat's own choice on or off, while it
/// is the chat's to make. Without a provider, or while Settings covers every
/// chat, the menu has no item: a greyed item could not say why, and the info
/// panel does.
fn menu_label(locale: crate::i18n::Locale, state: ChatAuto) -> Option<String> {
    match state {
        ChatAuto::Chosen(false) => Some(gettext(locale, "Auto-transcribe voice messages")),
        ChatAuto::Chosen(true) => Some(gettext(locale, "Stop auto-transcribing voice messages")),
        ChatAuto::Unavailable | ChatAuto::EveryChat => None,
    }
    .map(std::borrow::Cow::into_owned)
}

/// The chat's own choice as an item of the chat list's menu, worded like
/// Mute and Unmute.
pub fn chat_menu(app: &mut App, ui: &mut fastframe_ui::MenuUi<'_>, chat: &Chat) {
    if !crate::app::auto_transcription::offered(chat) {
        return;
    }
    let state = app.chat_auto_transcription(chat);
    let Some(label) = menu_label(app.locale, state) else {
        return;
    };
    if super::menu::item(ui, Some(Icon::Captions), &label) {
        app.actions.push(Action::SetChatAutoTranscribe {
            chat: chat.id.clone(),
            on: state == ChatAuto::Chosen(false),
        });
        ui.close();
    }
}

/// Where the info panel's switch was drawn, for interaction tests.
pub fn switch_id() -> egui::Id {
    egui::Id::unique("chat-auto-transcribe-switch")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;

    #[test]
    fn the_menu_offers_only_what_the_chat_can_change() {
        let locale = Locale::default();
        assert_eq!(menu_label(locale, ChatAuto::Unavailable), None);
        assert_eq!(menu_label(locale, ChatAuto::EveryChat), None);
        assert_eq!(
            menu_label(locale, ChatAuto::Chosen(false)).as_deref(),
            Some("Auto-transcribe voice messages")
        );
        assert_eq!(
            menu_label(locale, ChatAuto::Chosen(true)).as_deref(),
            Some("Stop auto-transcribing voice messages")
        );
    }

    #[test]
    fn the_line_follows_the_switch_and_names_others_in_a_group() {
        let locale = Locale::default();
        let off = description(locale, ChatAuto::Chosen(false), false);
        let on = description(locale, ChatAuto::Chosen(true), false);
        assert!(off.starts_with("Send "));
        assert!(on.contains("are sent"));
        assert!(description(locale, ChatAuto::Chosen(true), true).contains("from others"));
        assert!(description(locale, ChatAuto::EveryChat, false).contains("every chat"));
        assert!(description(locale, ChatAuto::Unavailable, true).contains("API key"));
        for text in [off, on] {
            assert!(!text.contains('\u{2014}'), "no em dashes");
        }
    }
}
