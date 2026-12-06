//! Parlo (fork): the "Translation" settings ([`crate::translation`]): the
//! switch, the endpoint and its key, both models, our language, whether
//! what we send is shown first, the connection test and what was spent.

use zeroize::Zeroizing;

use crate::app::App;
use crate::i18n::Locale;
use crate::model::Action;
use crate::theme;
use crate::translation::i18n::gettext;
use crate::translation::provider::KeyState;
use crate::translation::{self as tr, ApiKey, DEFAULT_BASE_URL, DEFAULT_CLASSIFIER, DEFAULT_MODEL};

use super::{Section, Text};

/// A string of this section, from translation's own catalog, with its
/// English source for the search.
fn translated(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: gettext(locale, source),
        source: source.into(),
    }
}

/// A one-line text field bound to a translation setting.
fn field(
    ui: &mut egui::Ui,
    app: &mut App,
    hint: &str,
    width: f32,
    value: fn(&mut tr::Settings) -> &mut String,
) {
    let palette = app.palette;
    let response = ui.add(
        egui::TextEdit::singleline(value(&mut app.settings.translation))
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .desired_width(width.min(ui.available_width()))
            .hint_text(hint),
    );
    if response.changed() {
        app.actions.push(Action::SettingsChanged);
    }
}

pub(super) fn section(app: &App) -> Section {
    let locale = app.locale;
    let mut section = Section::new(translated(locale, "Translation"));
    section.toggle(
        translated(locale, "Translation"),
        translated(
            locale,
            "Translates messages through the provider below: each chat's menu turns on automatic translation, and each message's menu translates it. The texts translated are sent to the provider.",
        ),
        |settings| &mut settings.translation.enabled,
    );
    if !app.settings.translation.enabled {
        return section;
    }
    section.row(
        translated(locale, "Endpoint"),
        translated(
            locale,
            "An OpenAI-compatible address, OpenRouter by default. HTTPS, or HTTP on this computer only.",
        ),
        |ui, app| field(ui, app, DEFAULT_BASE_URL, 260.0, |s| &mut s.base_url),
    );
    section.row(
        translated(locale, "API key"),
        translated(
            locale,
            "Kept in your OS keyring, never in settings or logs.",
        ),
        |ui, app| {
            let palette = app.palette;
            // The keyring holds the only stored copy; the draft lives in
            // egui's memory until it is saved.
            let id = egui::Id::unique("translation-api-key");
            let mut key: String = ui.data_mut(|data| data.get_temp(id).unwrap_or_default());
            // The keyring is read off this thread, until it answers.
            let state = tr::provider::key_state();
            if state == KeyState::Unknown {
                app.actions.push(Action::Translation(tr::Action::CheckKey));
            }
            let saved = state == KeyState::Present;
            let hint = match state {
                KeyState::Present => "Saved in the keyring",
                KeyState::Unknown | KeyState::Checking => "Checking the keyring…",
                KeyState::Unreadable => "Could not read the keyring",
                KeyState::Absent => "API key",
            };
            let response = ui.add(
                egui::TextEdit::singleline(&mut key)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(180.0_f32.min(ui.available_width()))
                    .hint_text(gettext(app.locale, hint).into_owned())
                    .password(true),
            );
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (enter
                || ui
                    .small_button(gettext(app.locale, "Save").into_owned())
                    .clicked())
                && !key.trim().is_empty()
            {
                app.actions
                    .push(Action::Translation(tr::Action::SetKey(ApiKey(
                        Zeroizing::new(key.trim().to_owned()),
                    ))));
                key.clear();
            }
            if state == KeyState::Unreadable
                && ui
                    .small_button(gettext(app.locale, "Check again").into_owned())
                    .clicked()
            {
                tr::provider::forget_key_state();
            }
            if saved
                && ui
                    .small_button(gettext(app.locale, "Remove").into_owned())
                    .clicked()
            {
                key.clear();
                app.actions
                    .push(Action::Translation(tr::Action::SetKey(ApiKey::default())));
            }
            ui.data_mut(|data| data.insert_temp(id, key));
        },
    );
    section.row(
        translated(locale, "Classification model"),
        translated(
            locale,
            "A cheap model that says whether a text needs translating at all.",
        ),
        |ui, app| {
            field(ui, app, DEFAULT_CLASSIFIER, 220.0, |s| {
                &mut s.classifier_model
            })
        },
    );
    section.row(
        translated(locale, "Translation model"),
        translated(locale, "The model that translates."),
        |ui, app| field(ui, app, DEFAULT_MODEL, 220.0, |s| &mut s.model),
    );
    let mine = tr::language_of(locale);
    section.row(
        translated(locale, "My language"),
        translated(
            locale,
            "What you read and write in. Each chat can choose another.",
        ),
        move |ui, app| field(ui, app, mine, 180.0, |s| &mut s.my_language),
    );
    section.toggle(
        translated(locale, "Show translations before sending"),
        translated(
            locale,
            "In a chat translated automatically, what you write is shown translated for you to send. Off, a translation goes out as soon as it is back; anything else still waits for you.",
        ),
        |settings| &mut settings.translation.preview_before_send,
    );
    let usage = app.settings.translation.usage;
    section.row(
        translated(locale, "Test connection"),
        gettext(locale, "{calls} requests and {tokens} tokens so far.")
            .replace("{calls}", &usage.calls.to_string())
            .replace("{tokens}", &usage.tokens.to_string()),
        |ui, app| {
            let palette = app.palette;
            if theme::pill_button(ui, &palette, &gettext(app.locale, "Test"), true).clicked() {
                app.actions.push(Action::Translation(tr::Action::Test));
            }
            if ui
                .small_button(gettext(app.locale, "Reset").into_owned())
                .clicked()
            {
                app.actions
                    .push(Action::Translation(tr::Action::ResetUsage));
            }
        },
    );
    section
}
