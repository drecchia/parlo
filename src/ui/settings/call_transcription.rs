//! Parlo (fork): the "Audio transcription" settings
//! ([`crate::call_transcription`]): recording calls on or off (behind a
//! warning about the other people's consent), the folder the audio and the
//! transcripts go to, the channels, transcription on or off (only with
//! recording on), the provider, picked among Settings > Providers
//! ([`crate::llm_providers`]), which keeps its endpoint and key, and the
//! model. Every text goes through the feature's catalogs.

use std::borrow::Cow;

use crate::app::App;
use crate::call_transcription::i18n::tr;
use crate::call_transcription::{Action as Feature, Channels, Chosen, DEFAULT_MODEL};
use crate::fork_text::FieldExt;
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
            let response = widgets::switch(ui, &mut on);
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
                let response = widgets::switch(ui, &mut on);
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

    section.row(
        text(locale, "Provider"),
        text(locale, PROVIDER_HELP),
        provider_picker,
    );
    if let Some(note) = provider_note(app) {
        section.block(vec![text(locale, note)], move |ui, app| {
            draw_note(ui, app, note);
        });
    }
    section.row(
        text(locale, "Model"),
        text(locale, "Empty uses the provider's default."),
        move |ui, app| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.settings.call_transcription.model)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(220.0)
                    .fork_hint(ui, DEFAULT_MODEL),
            );
            if response.changed() {
                app.actions.push(Action::SettingsChanged);
            }
        },
    );
    section
}

/// What the Provider row says under its title.
const PROVIDER_HELP: &str = "One of the providers in Settings > Providers, which keeps its endpoint and API key. It needs OpenAI's transcription API; one running on this computer keeps the audio here.";
/// Shown while Settings > Providers has none.
pub(crate) const NO_PROVIDERS: &str =
    "No providers yet. Add one in Settings > Providers, then choose it here.";
/// Shown while none is chosen and transcription is on.
const CHOOSE_ONE: &str = "Choose a provider, or recordings can't be transcribed.";
/// Shown to whoever had set the feature's own endpoint and key before it used
/// Settings > Providers.
pub(crate) const MIGRATED: &str = "Call transcription now uses the providers in Settings > Providers. The endpoint and API key set here before were not carried over: add that provider there, then choose it here.";
/// Shown while the chosen provider is gone from Settings > Providers.
const REMOVED: &str = "The chosen provider was removed. Choose another.";

/// The note under the Provider row, if one is due: no provider at all, the
/// migration from the older settings, a removed provider, or none chosen
/// while transcription is on. A key that is missing or belongs to another
/// endpoint is said by [`key_problem`] in the row itself.
fn provider_note(app: &App) -> Option<&'static str> {
    let config = &app.settings.call_transcription;
    if crate::llm_providers::list(&app.settings).is_empty() {
        return Some(if config.needs_migration() {
            MIGRATED
        } else {
            NO_PROVIDERS
        });
    }
    match config.chosen(crate::llm_providers::list(&app.settings)) {
        Chosen::Removed => Some(REMOVED),
        Chosen::Nothing if config.needs_migration() => Some(MIGRATED),
        Chosen::Nothing if config.transcribes() => Some(CHOOSE_ONE),
        _ => None,
    }
}

/// A note with Open Providers, which shows that section.
fn draw_note(ui: &mut egui::Ui, app: &mut App, note: &'static str) {
    let palette = app.palette;
    let locale = app.locale;
    let warn = note != NO_PROVIDERS || app.settings.call_transcription.transcribes();
    egui::Frame::new()
        .fill(if warn {
            palette.danger.gamma_multiply(0.12)
        } else {
            palette.link.gamma_multiply(0.10)
        })
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::paragraph(ui, tr(locale, note), theme::regular(13.0), palette.text);
            ui.add_space(8.0);
            open_providers(ui, app);
        });
    ui.add_space(10.0);
}

/// The button that shows Settings > Providers: it searches the settings for
/// that section, as the search field would.
fn open_providers(ui: &mut egui::Ui, app: &mut App) {
    let locale = app.locale;
    let palette = app.palette;
    if theme::soft_button(ui, &palette, None, &tr(locale, "Open Providers"), false).clicked() {
        app.actions.push(Action::SearchSettings(
            crate::call_transcription::i18n::providers_section(locale).into_owned(),
        ));
    }
}

/// The picker of Settings > Providers' providers, with what keeps the chosen
/// one from being used, if anything.
fn provider_picker(ui: &mut egui::Ui, app: &mut App) {
    let locale = app.locale;
    let palette = app.palette;
    let providers = crate::llm_providers::list(&app.settings).to_vec();
    let chosen = app.settings.call_transcription.chosen(&providers);
    let selected = match &chosen {
        Chosen::Provider(provider) => provider.name.clone(),
        Chosen::Removed => tr(locale, "Removed provider").into_owned(),
        Chosen::Nothing => tr(locale, "Choose a provider").into_owned(),
    };
    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
        ui.add_enabled_ui(!providers.is_empty(), |ui| {
            egui::ComboBox::from_id_salt("call-transcription-provider")
                .selected_text(selected)
                .width(240.0_f32.min(ui.available_width()))
                .show_ui(ui, |ui| {
                    for provider in &providers {
                        let current =
                            matches!(&chosen, Chosen::Provider(chosen) if chosen.id == provider.id);
                        let label = format!("{} · {}", provider.name, provider.kind.label());
                        if theme_option(ui, &palette, &label, current) && !current {
                            app.actions
                                .push(feature(Feature::ChooseProvider(provider.id.clone())));
                        }
                    }
                });
        });
        if let Chosen::Provider(provider) = &chosen
            && let Some(problem) = key_problem(ui, provider)
        {
            ui.add_space(4.0);
            theme::paragraph(
                ui,
                crate::llm_providers::i18n::error_text(locale, problem),
                theme::regular(12.5),
                palette.danger,
            );
        }
    });
}

/// What Settings > Providers knows of the chosen provider's key, if it keeps
/// the provider from being used: the error a transcription would end with.
/// Reads the keyring off the window's thread, once, as that section does.
fn key_problem(ui: &egui::Ui, provider: &crate::llm_providers::Provider) -> Option<&'static str> {
    use crate::llm_providers::keys::{self, Status};
    let Some(status) = keys::status(&provider.id) else {
        let ctx = ui.ctx().clone();
        keys::check_in_background(&provider.id, move || ctx.request_repaint());
        return None;
    };
    match status {
        Status::Absent if provider.kind.needs_key() => Some(crate::llm_providers::NO_KEY),
        Status::Saved { origin } if origin != provider.origin() => {
            Some(crate::llm_providers::KEY_ELSEWHERE)
        }
        Status::Failed(error) => Some(error),
        _ => None,
    }
}
