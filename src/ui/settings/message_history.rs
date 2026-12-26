//! Parlo (fork): the "Message history" settings ([`crate::message_history`]):
//! the switch, and how long kept versions live.

use crate::app::App;
use crate::fork_text::FieldExt;
use crate::i18n::gettext;
use crate::message_history::{MAX_RETENTION_DAYS, RETENTION_PRESETS};
use crate::model::Action;
use crate::theme;

use super::{Section, translated};

/// What the retention menu calls a number of days.
fn days_label(locale: crate::i18n::Locale, days: Option<u32>) -> String {
    match days {
        None => gettext(locale, "Never delete").into_owned(),
        Some(1) => gettext(locale, "1 day").into_owned(),
        Some(days) => gettext(locale, "{days} days").replace("{days}", &days.to_string()),
    }
}

/// Reads a typed number of days, from 1 to [`MAX_RETENTION_DAYS`].
pub(crate) fn parse_days(text: &str) -> Option<u32> {
    text.trim()
        .parse::<u32>()
        .ok()
        .filter(|days| (1..=MAX_RETENTION_DAYS).contains(days))
}

pub(super) fn section(app: &App) -> Section {
    let locale = app.locale;
    let palette = app.palette;
    let mut section = Section::new(translated(locale, "Message history"));
    section.toggle(
        translated(locale, "Keep history of deleted and edited messages"),
        translated(
            locale,
            "Keeps what others delete for everyone and every earlier version of an edited message, yours too, on this computer only, if it had received them first. Media stays only if it was already downloaded. Turning this off deletes everything kept.",
        ),
        |settings| &mut settings.message_history,
    );
    if !app.settings.message_history {
        return section;
    }
    section.row(
        translated(locale, "Delete kept versions after"),
        translated(
            locale,
            "Counted from the edit or deletion. A new choice applies at once to what is already kept.",
        ),
        move |ui, app| {
            let current = app.settings.message_history_days;
            let custom_id = egui::Id::unique("settings-message-history-custom");
            let mut custom = ui.data(|data| data.get_temp::<bool>(custom_id)).unwrap_or(
                current.is_some_and(|days| !RETENTION_PRESETS.contains(&days)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut chosen = None;
                egui::ComboBox::from_id_salt("settings-message-history-days")
                    .selected_text(if custom {
                        gettext(app.locale, "Other…").into_owned()
                    } else {
                        days_label(app.locale, current)
                    })
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for days in RETENTION_PRESETS.map(Some).into_iter().chain([None]) {
                            if ui
                                .selectable_label(
                                    !custom && current == days,
                                    days_label(app.locale, days),
                                )
                                .clicked()
                            {
                                chosen = Some(Some(days));
                            }
                        }
                        if ui
                            .selectable_label(custom, gettext(app.locale, "Other…"))
                            .clicked()
                        {
                            chosen = Some(None);
                        }
                    });
                match chosen {
                    Some(Some(days)) => {
                        custom = false;
                        if app.settings.message_history_days != days {
                            app.settings.message_history_days = days;
                            app.actions.push(Action::SettingsChanged);
                        }
                    }
                    Some(None) => custom = true,
                    None => {}
                }
                if custom {
                    let draft_id = egui::Id::unique("settings-message-history-draft");
                    let mut draft = ui.data(|data| data.get_temp::<String>(draft_id)).unwrap_or_else(
                        || {
                            current
                                .map(|days| days.to_string())
                                .unwrap_or_default()
                        },
                    );
                    theme::text(
                        ui,
                        gettext(app.locale, "days"),
                        theme::regular(13.0),
                        palette.secondary,
                    );
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut draft)
                            .fork_hint(ui, "30")
                            .font(theme::regular(13.0))
                            .text_color(palette.text)
                            .desired_width(56.0),
                    );
                    if response.lost_focus() {
                        ui.data_mut(|data| data.remove::<String>(draft_id));
                        match parse_days(&draft) {
                            Some(days) => {
                                if app.settings.message_history_days != Some(days) {
                                    app.settings.message_history_days = Some(days);
                                    app.actions.push(Action::SettingsChanged);
                                }
                            }
                            None if draft.trim().is_empty() => {}
                            None => app.toast_error(
                                gettext(
                                    app.locale,
                                    "Type a number of days from 1 to {max}.",
                                )
                                .replace("{max}", &MAX_RETENTION_DAYS.to_string()),
                            ),
                        }
                    } else if response.has_focus() {
                        ui.data_mut(|data| data.insert_temp(draft_id, draft));
                    }
                }
            });
            ui.data_mut(|data| data.insert_temp(custom_id, custom));
        },
    );
    section
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_retention_must_be_a_sensible_number_of_days() {
        assert_eq!(parse_days(" 45 "), Some(45));
        assert_eq!(parse_days("0"), None);
        assert_eq!(parse_days("-3"), None);
        assert_eq!(parse_days("abc"), None);
        assert_eq!(parse_days("99999999"), None);
        assert_eq!(parse_days("36500"), Some(36_500));
    }
}
