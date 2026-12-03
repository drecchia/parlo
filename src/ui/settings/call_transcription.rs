//! Parlo (fork): the "Audio transcription" settings
//! ([`crate::call_transcription`]): recording calls on or off (behind a
//! warning about the other people's consent), the folder the audio and the
//! transcripts go to, the channels, transcription on or off (only with
//! recording on), and the provider with its endpoint, model and key. Every
//! text goes through the feature's catalogs.

use std::borrow::Cow;

use crate::app::App;
use crate::call_transcription::i18n::tr;
use crate::call_transcription::{Action as Feature, Channels, Provider};
use crate::i18n::Locale;
use crate::model::Action;
use crate::theme;

use super::{Section, Text, theme_option, widgets};

/// A translated settings text that the search also finds by its English.
fn text(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: tr(locale, source),
        source: Cow::Borrowed(source),
    }
}

fn feature(action: Feature) -> Action {
    Action::CallTranscription(action)
}

/// What the warning before turning recording on says.
pub(crate) const WARNING: &str = "Recording a call records other people's voices. Tell everyone on the call and ask for their consent first: in many places, Brazil's LGPD among them, keeping someone's voice or sending it to another company needs a lawful reason. Each call's audio is saved in the folder below; with transcription on, it is also sent to the provider you choose, and a provider on this computer keeps it here.";

fn channels_label(locale: Locale, channels: Channels) -> Cow<'static, str> {
    match channels {
        Channels::Mono => tr(locale, "Mono (both sides mixed)"),
        Channels::Stereo => tr(locale, "Stereo (you left, others right)"),
    }
}

pub(super) fn section(app: &App) -> Section {
    let locale = app.locale;
    let palette = app.palette;
    let config = app.settings.call_transcription.clone();
    let mut section = Section::new(text(locale, "Audio transcription"));

    let title = tr(locale, "Record calls");
    section.row(
        text(locale, "Record calls"),
        text(
            locale,
            "Records both sides of the calls you answer or make on this computer, voice only, into the folder below. Off by default.",
        ),
        move |ui, app| {
            let mut on = app.settings.call_transcription.enabled || app.call_transcription.confirming;
            let response = widgets::switch(ui, &palette, &mut on);
            theme::reveal_focus(&response);
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, title.as_ref())
            });
            if response.changed() {
                app.actions.push(feature(Feature::Enable(on)));
            }
        },
    );
    if app.call_transcription.confirming {
        section.block(vec![text(locale, WARNING)], move |ui, app| {
            let locale = app.locale;
            egui::Frame::new()
                .fill(palette.danger.gamma_multiply(0.12))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    theme::paragraph(ui, tr(locale, WARNING), theme::regular(13.0), palette.text);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if theme::pill_button(
                            ui,
                            &palette,
                            &tr(locale, "I understand, turn it on"),
                            true,
                        )
                        .clicked()
                        {
                            app.actions.push(feature(Feature::Enable(true)));
                        }
                        if theme::pill_button(ui, &palette, &tr(locale, "Cancel"), false).clicked()
                        {
                            app.actions.push(feature(Feature::Enable(false)));
                        }
                    });
                });
            ui.add_space(10.0);
        });
    }

    let custom = config.folder.is_some();
    let folder = config.folder();
    section.row(
        text(locale, "Folder for recordings"),
        Text::from(folder.display().to_string()),
        move |ui, app| {
            let locale = app.locale;
            if theme::soft_button(
                ui,
                &palette,
                Some(theme::Icon::ExternalLink),
                &tr(locale, "Open folder"),
                false,
            )
            .clicked()
            {
                let _ = std::fs::create_dir_all(&folder);
                app.actions.push(Action::OpenFolder(folder.clone()));
            }
            if theme::soft_button(ui, &palette, None, &tr(locale, "Change…"), false).clicked() {
                app.actions.push(feature(Feature::PickFolder));
            }
            if custom
                && theme::soft_button(ui, &palette, None, &tr(locale, "Use default"), false)
                    .clicked()
            {
                app.actions.push(feature(Feature::DefaultFolder));
            }
        },
    );

    section.row(
        text(locale, "Audio channels"),
        text(
            locale,
            "Mono works with every provider. Stereo puts you on the left and the others on the right.",
        ),
        move |ui, app| {
            let locale = app.locale;
            let current = app.settings.call_transcription.channels;
            egui::ComboBox::from_id_salt("call-transcription-channels")
                .selected_text(channels_label(locale, current))
                .width(240.0_f32.min(ui.available_width()))
                .show_ui(ui, |ui| {
                    for choice in [Channels::Mono, Channels::Stereo] {
                        if theme_option(ui, &palette, &channels_label(locale, choice), current == choice)
                        {
                            app.settings.call_transcription.channels = choice;
                            app.actions.push(Action::SettingsChanged);
                        }
                    }
                });
        },
    );

    let title = tr(locale, "Transcribe recordings");
    section.row(
        text(locale, "Transcribe recordings"),
        text(
            locale,
            "When a call ends, sends its recording to the provider below and saves the transcript beside it. Needs recording on.",
        ),
        move |ui, app| {
            // Transcription needs recording: off and greyed out without it.
            let recording = app.settings.call_transcription.enabled;
            let mut on = app.settings.call_transcription.transcribes();
            ui.add_enabled_ui(recording, |ui| {
                let response = widgets::switch(ui, &palette, &mut on);
                theme::reveal_focus(&response);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::CheckBox,
                        ui.is_enabled(),
                        on,
                        title.as_ref(),
                    )
                });
                if response.changed() {
                    app.actions.push(feature(Feature::Transcribe(on)));
                }
            });
        },
    );

    let provider = config.provider;
    section.row(
        text(locale, "Provider"),
        text(
            locale,
            "Every provider takes the OpenAI-compatible transcription API. One running on this computer keeps the audio here.",
        ),
        move |ui, app| {
            egui::ComboBox::from_id_salt("call-transcription-provider")
                .selected_text(app.settings.call_transcription.provider.label())
                .width(200.0_f32.min(ui.available_width()))
                .show_ui(ui, |ui| {
                    for choice in Provider::ALL {
                        if theme_option(
                            ui,
                            &palette,
                            choice.label(),
                            app.settings.call_transcription.provider == choice,
                        ) {
                            app.settings.call_transcription.provider = choice;
                            app.actions.push(Action::SettingsChanged);
                        }
                    }
                });
        },
    );
    section.row(
        text(locale, "Endpoint"),
        text(
            locale,
            "HTTPS only, or HTTP to this computer. Empty uses the provider's default.",
        ),
        move |ui, app| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.settings.call_transcription.base_url)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(260.0)
                    .hint_text(provider.default_base_url()),
            );
            if response.changed() {
                app.actions.push(Action::SettingsChanged);
            }
        },
    );
    section.row(
        text(locale, "Model"),
        text(locale, "Empty uses the provider's default."),
        move |ui, app| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.settings.call_transcription.model)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(220.0)
                    .hint_text(provider.default_model()),
            );
            if response.changed() {
                app.actions.push(Action::SettingsChanged);
            }
        },
    );
    section.row(
        text(locale, "API key"),
        text(
            locale,
            "Kept in your OS keyring, apart from any other key, never in settings or logs.",
        ),
        move |ui, app| {
            let locale = app.locale;
            // The keyring holds the only saved copy; the draft lives in egui's
            // memory until it is saved.
            let id = ui.scope_id().with("call-transcription-key");
            let mut key: String = ui.data_mut(|data| data.get_temp(id).unwrap_or_default());
            let hint = if app.call_transcription.key_set {
                tr(locale, "Saved in the keyring")
            } else {
                tr(locale, "API key")
            };
            let response = ui.add(
                egui::TextEdit::singleline(&mut key)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(180.0)
                    .hint_text(hint.as_ref())
                    .password(true),
            );
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if (enter
                || theme::soft_button(ui, &palette, None, &tr(locale, "Save"), false).clicked())
                && !key.trim().is_empty()
            {
                app.actions
                    .push(feature(Feature::SaveKey(key.trim().to_owned())));
                key.clear();
            }
            if app.call_transcription.key_set
                && theme::soft_button(ui, &palette, None, &tr(locale, "Remove"), false).clicked()
            {
                key.clear();
                app.actions.push(feature(Feature::ClearKey));
            }
            ui.data_mut(|data| data.insert_temp(id, key));
        },
    );
    section
}
