//! Parlo (fork): the "Translation" settings ([`crate::translation`]): the
//! switch, the provider (one of Settings > Providers), both models, our
//! language, whether what we send is shown first, the connection test and
//! what was spent.

use crate::app::App;
use crate::fork_text::FieldExt;
use crate::i18n::Locale;
use crate::llm_providers::{self, ProviderId};
use crate::model::Action;
use crate::theme;
use crate::translation::i18n::gettext;
use crate::translation::{
    self as tr, DEFAULT_CLASSIFIER, DEFAULT_MODEL, NO_PROVIDERS, PROVIDER_HELP,
};

use super::{Section, Text};

/// A string of this section, from translation's own catalog, with its
/// English source for the search.
fn translated(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: gettext(locale, source),
        source: source.into(),
    }
}

/// Where the chosen provider stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    /// Settings > Providers lists none.
    NoProviders,
    /// None chosen yet.
    Unchosen,
    /// The one chosen was removed from Settings > Providers.
    Removed,
    Chosen,
}

fn choice(settings: &crate::settings::Settings) -> Choice {
    let providers = llm_providers::list(settings);
    match &settings.translation.provider {
        _ if providers.is_empty() => Choice::NoProviders,
        None => Choice::Unchosen,
        Some(id) if llm_providers::find(settings, id).is_none() => Choice::Removed,
        Some(_) => Choice::Chosen,
    }
}

/// Shows Settings > Providers: the search narrowed to its section.
fn open_providers(app: &mut App) {
    app.settings_search = llm_providers::i18n::gettext(app.locale, "Providers").into_owned();
}

/// The provider row's control: a picker of Settings > Providers' providers,
/// and a way there when it lists none or the chosen one was removed.
fn provider_picker(ui: &mut egui::Ui, app: &mut App) {
    let locale = app.locale;
    let state = choice(&app.settings);
    if state != Choice::NoProviders {
        let chosen = app.settings.translation.provider.clone();
        let shown = chosen
            .as_ref()
            .and_then(|id| llm_providers::find(&app.settings, id))
            .map(|provider| provider.name.clone())
            .unwrap_or_else(|| gettext(locale, "Choose a provider").into_owned());
        let mut picked: Option<ProviderId> = None;
        egui::ComboBox::from_id_salt("translation-provider")
            .selected_text(shown)
            .width(180.0_f32.min(ui.available_width()))
            .show_ui(ui, |ui| {
                for provider in llm_providers::list(&app.settings) {
                    let label = format!(
                        "{} · {}",
                        provider.name,
                        llm_providers::i18n::kind_label(locale, provider.kind)
                    );
                    if ui
                        .selectable_label(chosen.as_ref() == Some(&provider.id), label)
                        .clicked()
                    {
                        picked = Some(provider.id.clone());
                    }
                }
            });
        if let Some(id) = picked {
            app.actions
                .push(Action::Translation(tr::Action::SetProvider(id)));
        }
    }
    if matches!(state, Choice::NoProviders | Choice::Removed)
        && ui
            .small_button(gettext(locale, "Open Providers").into_owned())
            .clicked()
    {
        open_providers(app);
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
            .fork_hint(ui, hint),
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
    let help = match choice(&app.settings) {
        Choice::NoProviders => translated(locale, NO_PROVIDERS),
        Choice::Removed => Text {
            shown: llm_providers::i18n::error_text(locale, llm_providers::UNKNOWN).into(),
            source: llm_providers::UNKNOWN.into(),
        },
        Choice::Unchosen | Choice::Chosen => translated(locale, PROVIDER_HELP),
    };
    section.row(translated(locale, "Provider"), help, provider_picker);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm_providers::{Kind, Provider};
    use crate::settings::Settings;

    #[test]
    fn the_provider_row_tells_each_case_apart() {
        let mut settings = Settings::default();
        assert_eq!(choice(&settings), Choice::NoProviders);
        let provider = Provider {
            id: ProviderId::new(),
            name: "Work".into(),
            kind: Kind::OpenRouter,
            endpoint: "https://openrouter.ai/api/v1".into(),
        };
        settings.llm_providers.push(provider.clone());
        assert_eq!(choice(&settings), Choice::Unchosen);
        settings.translation.provider = Some(provider.id.clone());
        assert_eq!(choice(&settings), Choice::Chosen);
        settings.translation.provider = Some(ProviderId::new());
        assert_eq!(choice(&settings), Choice::Removed);
        // With none left in Settings > Providers, the way there comes first.
        settings.llm_providers.clear();
        assert_eq!(choice(&settings), Choice::NoProviders);
    }
}
