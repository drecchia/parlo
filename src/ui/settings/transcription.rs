//! Parlo (fork): Settings > Transcription: the provider voice messages are
//! sent to, chosen among Settings > Providers ([`crate::llm_providers`],
//! #125), the model, and the switch that transcribes every new voice message
//! (#92). The endpoint and the API key belong to the provider and are never
//! shown here.

use crate::app::App;
use crate::fork_text::FieldExt;
use crate::i18n::Locale;
use crate::llm_providers::keys::{self, Status};
use crate::llm_providers::{self as providers, Provider};
use crate::model::Action;
use crate::theme;
use crate::transcribe::i18n::{error_text, gettext};
use crate::transcribe::migration::{self, Cleanup};

use super::{Section, Text, theme_option, widgets};

/// The section's title, which the info panel's link searches for.
pub const TITLE: &str = "Transcription";
/// Settings > Providers' title, which the empty state searches for.
const PROVIDERS: &str = "Providers";

/// A string of this section, from the feature's own catalog, with its
/// English source for the search.
fn translated(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: gettext(locale, source),
        source: source.into(),
    }
}

/// `first`, then `then`, as one description.
fn joined(first: Text, then: Text) -> Text {
    Text {
        shown: format!("{} {}", first.shown, then.shown).into(),
        source: format!("{} {}", first.source, then.source).into(),
    }
}

/// An English message of this feature or of the providers', translated.
fn message(locale: Locale, error: &str) -> Text {
    Text {
        shown: error_text(locale, error).into(),
        source: error.to_owned().into(),
    }
}

/// What is wrong with the chosen provider's key, as far as the window knows
/// without the keyring. `None` while it is fine or not read yet.
fn key_problem(provider: &Provider) -> Option<&'static str> {
    match keys::status(&provider.id)? {
        Status::Absent if provider.kind.needs_key() => Some(providers::NO_KEY),
        Status::Saved { origin } if origin != provider.origin() => Some(providers::KEY_ELSEWHERE),
        Status::Failed(error) => Some(error),
        _ => None,
    }
}

/// The section: the provider, the model, and automatic transcription.
pub(super) fn section(app: &App) -> Section {
    let locale = app.locale;
    let mut section = Section::new(translated(locale, TITLE));
    provider_row(app, &mut section);
    if !providers::list(&app.settings).is_empty() {
        model_row(app, &mut section);
    }
    auto_row(app, &mut section);
    section
}

/// Opens Settings > Providers, where providers and their keys are kept.
fn open_providers(app: &mut App) {
    let search = crate::llm_providers::i18n::gettext(app.locale, PROVIDERS).into_owned();
    app.actions.push(Action::SearchSettings(search));
}

fn provider_row(app: &App, section: &mut Section) {
    let locale = app.locale;
    let palette = app.palette;
    let list = providers::list(&app.settings);
    let chosen = app.settings.transcription_llm_provider.clone();
    let found = chosen
        .as_ref()
        .and_then(|id| providers::find(&app.settings, id))
        .cloned();
    let mut description = if list.is_empty() {
        translated(
            locale,
            "No providers yet. Add one in Settings > Providers to transcribe voice messages.",
        )
    } else {
        translated(
            locale,
            "Voice messages are sent to the provider you choose. Its endpoint and API key are kept in Settings > Providers.",
        )
    };
    if app.settings.transcription_migration.choose_provider && chosen.is_none() {
        description = joined(
            translated(
                locale,
                "Transcription now uses Settings > Providers, and its own endpoint and API key were removed. Choose a provider to keep transcribing.",
            ),
            description,
        );
    }
    match (&chosen, &found) {
        (Some(_), None) => description = joined(description, message(locale, providers::UNKNOWN)),
        (_, Some(provider)) => {
            if let Some(problem) = key_problem(provider) {
                description = joined(description, message(locale, problem));
            }
        }
        _ => {}
    }
    let cleanup_failed = app.settings.transcription_migration.legacy_key
        && matches!(migration::cleanup(), Cleanup::Failed(_));
    if cleanup_failed {
        description = joined(description, message(locale, migration::LEGACY_KEY_FAILED));
    }
    let empty = list.is_empty();
    section.row(
        translated(locale, "Provider"),
        description,
        move |ui, app| {
            if migration::settle(&mut app.settings) {
                app.actions.push(Action::SettingsChanged);
            }
            ui.horizontal(|ui| {
                if empty {
                    if ui
                        .small_button(gettext(locale, "Open Providers").as_ref())
                        .clicked()
                    {
                        open_providers(app);
                    }
                } else {
                    picker(ui, app, &palette, found.as_ref(), chosen.is_some());
                }
                if cleanup_failed
                    && ui
                        .small_button(gettext(locale, "Try again").as_ref())
                        .clicked()
                {
                    let ctx = ui.ctx().clone();
                    migration::remove_legacy_key_in_background(move || ctx.request_repaint());
                }
            });
        },
    );
}

/// The provider picker: every provider by name, as Settings > Providers
/// lists them.
fn picker(
    ui: &mut egui::Ui,
    app: &mut App,
    palette: &theme::Palette,
    found: Option<&Provider>,
    chosen: bool,
) {
    let locale = app.locale;
    if let Some(provider) = found {
        let ctx = ui.ctx().clone();
        keys::check_in_background(&provider.id, move || ctx.request_repaint());
    }
    let selected = match (found, chosen) {
        (Some(provider), _) => provider.name.clone(),
        (None, true) => gettext(locale, "Removed provider").into_owned(),
        (None, false) => gettext(locale, "Choose a provider").into_owned(),
    };
    let mut picked = None;
    egui::ComboBox::from_id_salt("transcription_llm_provider")
        .selected_text(selected)
        .width(220.0_f32.min(ui.available_width()))
        .show_ui(ui, |ui| {
            for provider in providers::list(&app.settings) {
                let current = found.is_some_and(|found| found.id == provider.id);
                if theme_option(ui, palette, &provider.name, current) && !current {
                    picked = Some(provider.id.clone());
                }
            }
        });
    if let Some(id) = picked {
        app.settings.transcription_llm_provider = Some(id);
        migration::provider_chosen(&mut app.settings);
        app.actions.push(Action::SettingsChanged);
    }
}

fn model_row(app: &App, section: &mut Section) {
    let locale = app.locale;
    let palette = app.palette;
    section.row(
        translated(locale, "Model"),
        translated(
            locale,
            "The provider's transcription model. Empty uses whisper-1.",
        ),
        move |ui, app| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.settings.transcription_model)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(220.0)
                    .fork_hint(ui, crate::transcribe::DEFAULT_MODEL),
            );
            if response.changed() {
                app.actions.push(Action::SettingsChanged);
            }
        },
    );
}

/// The switch that transcribes new incoming voice messages without a click
/// (#92). It stays off and greyed out, with a hint, until a provider is
/// chosen.
fn auto_row(app: &App, section: &mut Section) {
    let locale = app.locale;
    let usable = crate::transcribe::auto::usable(&app.settings);
    let mut description = translated(
        locale,
        "Transcribes every new voice message automatically. Each audio is sent to the provider (may incur cost). While off, you can turn it on for single chats in their info.",
    );
    if !usable {
        description = joined(
            description,
            translated(locale, "Choose a provider to turn this on."),
        );
    }
    section.row(
        translated(locale, "Auto-transcribe incoming voice messages"),
        description,
        move |ui, app| {
            let mut enabled = usable && app.settings.transcription_auto;
            let label = gettext(app.locale, "Auto-transcribe incoming voice messages");
            ui.add_enabled_ui(usable, |ui| {
                let response = widgets::switch(ui, &mut enabled);
                theme::reveal_focus(&response);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::CheckBox,
                        ui.is_enabled(),
                        enabled,
                        label.as_ref(),
                    )
                });
                if response.changed() {
                    app.settings.transcription_auto = enabled;
                    app.actions.push(Action::SettingsChanged);
                }
            });
        },
    );
}

/// `--demo-page` parts for the section, with synthetic providers and keys
/// kept in memory: `transcription-settings` (a provider chosen),
/// `-empty` (no providers yet) and `-migrated` (the old configuration
/// matched none), each also with `-pt` for Brazilian Portuguese.
#[cfg(any(test, feature = "demo"))]
pub fn demo(app: &mut App, part: &str) {
    keys::use_memory_store();
    let part = match part.strip_suffix("-pt") {
        Some(rest) => {
            app.locale = Locale::PortugueseBrazil;
            rest
        }
        None => part,
    };
    app.page = crate::model::Page::Settings;
    app.settings_search = gettext(app.locale, TITLE).into_owned();
    let mut list = providers::demo_providers();
    for provider in &list {
        keys::set_status_for_demo(
            &provider.id,
            Some(Status::Saved {
                origin: provider.origin(),
            }),
        );
    }
    app.settings.transcription_llm_provider = None;
    match part {
        "transcription-settings-empty" => list.clear(),
        "transcription-settings-migrated" => {
            app.settings.transcription_migration.choose_provider = true;
        }
        _ => {
            app.settings.transcription_llm_provider = list.first().map(|p| p.id.clone());
            app.settings.transcription_auto = true;
        }
    }
    app.settings.llm_providers = list;
}
