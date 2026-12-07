//! Parlo (fork): the "Tone guard" settings ([`crate::tone_guard`]): the
//! switches, the classifier's provider (from Settings > Providers), model
//! and scenario with the state of its compiled questions, the threshold,
//! what happens to a rejected message, and the rewriting model.

use crate::app::App;
use crate::fork_text::FieldExt;
use crate::i18n::Locale;
use crate::llm_providers::keys::{self, Status};
use crate::llm_providers::{self as providers, Provider, ProviderId};
use crate::model::Action;
use crate::theme;
use crate::tone_guard::i18n::{error_text, gettext};
use crate::tone_guard::{
    self as tg, Compiling, DEFAULT_CLASSIFIER, DEFAULT_MODEL, Mode, THRESHOLDS,
};

use super::{Section, Text};

/// A string of this section, from the feature's own catalog, with its
/// English source for the search.
fn translated(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: gettext(locale, source),
        source: source.into(),
    }
}

/// A one-line text field bound to a tone guard setting.
fn field(
    ui: &mut egui::Ui,
    app: &mut App,
    hint: &str,
    width: f32,
    value: fn(&mut tg::Settings) -> &mut String,
) -> egui::Response {
    let palette = app.palette;
    let response = ui.add(
        egui::TextEdit::singleline(value(&mut app.settings.tone_guard))
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .desired_width(width.min(ui.available_width()))
            .fork_hint(ui, hint),
    );
    if response.changed() {
        app.actions.push(Action::SettingsChanged);
    }
    response
}

/// Which provider a picker chooses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Picker {
    Classifier,
    Rewrite,
}

impl Picker {
    fn value(self, settings: &mut tg::Settings) -> &mut Option<ProviderId> {
        match self {
            Picker::Classifier => &mut settings.provider,
            Picker::Rewrite => &mut settings.rewrite_provider,
        }
    }
}

/// What a provider's key says against it, without the key: `None` while it
/// is usable or not read yet.
fn key_problem(provider: &Provider) -> Option<&'static str> {
    match keys::status(&provider.id)? {
        Status::Saved { origin } if origin != provider.origin() => Some(providers::KEY_ELSEWHERE),
        Status::Absent if provider.kind.needs_key() => Some(providers::NO_KEY),
        Status::Failed(error) => Some(error),
        _ => None,
    }
}

/// A provider from Settings > Providers, or for the rewriting model the
/// classifier's; and under it what keeps it from being used, with the way to
/// Settings > Providers. With no provider at all, only that way.
fn provider_picker(ui: &mut egui::Ui, app: &mut App, picker: Picker) {
    let palette = app.palette;
    let locale = app.locale;
    // An earlier build's endpoint moves to a provider first (#127).
    if tg::legacy::pending(&app.settings.tone_guard)
        && app.settings.tone_guard.migrating == tg::legacy::State::Idle
    {
        app.actions.push(Action::ToneGuard(tg::Action::Migrate));
    }
    let list = providers::list(&app.settings).to_vec();
    let chosen = picker.value(&mut app.settings.tone_guard).clone();
    let found = chosen
        .as_ref()
        .and_then(|id| list.iter().find(|provider| provider.id == *id));
    let open_providers = |ui: &mut egui::Ui, app: &mut App| {
        if ui
            .small_button(gettext(locale, "Open Providers").into_owned())
            .clicked()
        {
            app.actions.push(Action::SearchSettings(
                providers::i18n::gettext(locale, "Providers").into_owned(),
            ));
        }
    };
    let note = |ui: &mut egui::Ui, text: &str, color: egui::Color32| {
        crate::ui::widgets::rich_text(ui, text, theme::regular(12.0), color);
    };
    ui.vertical(|ui| {
        if list.is_empty() && chosen.is_none() {
            if picker == Picker::Classifier {
                note(
                    ui,
                    &gettext(
                        locale,
                        "No provider yet. Add one in Settings > Providers, then choose it here.",
                    ),
                    palette.secondary,
                );
            } else {
                note(
                    ui,
                    &gettext(locale, "The classifier's provider"),
                    palette.secondary,
                );
            }
            open_providers(ui, app);
            return;
        }
        let empty = match picker {
            Picker::Classifier => gettext(locale, "Choose a provider"),
            Picker::Rewrite => gettext(locale, "The classifier's provider"),
        };
        let shown = match (&chosen, found) {
            (_, Some(provider)) => provider.name.clone(),
            (Some(_), None) => gettext(locale, "Removed provider").into_owned(),
            (None, None) => empty.clone().into_owned(),
        };
        let mut next = chosen.clone();
        // Open Providers goes under the picker, as it does with no provider:
        // the row's control column (`widgets::setting_row`) is narrower than
        // the picker beside the button, and the two side by side widened the
        // whole card past the settings column (#134).
        egui::ComboBox::from_id_salt(("tone-guard-provider", picker == Picker::Rewrite))
            .selected_text(shown)
            .width(200.0_f32.min(ui.available_width()))
            .truncate()
            .show_ui(ui, |ui| {
                if picker == Picker::Rewrite {
                    ui.selectable_value(&mut next, None, empty.into_owned());
                }
                for provider in &list {
                    let label = format!(
                        "{} · {}",
                        provider.name,
                        providers::i18n::kind_label(locale, provider.kind)
                    );
                    ui.selectable_value(&mut next, Some(provider.id.clone()), label);
                }
            });
        open_providers(ui, app);
        if next != chosen {
            *picker.value(&mut app.settings.tone_guard) = next;
            app.actions.push(Action::SettingsChanged);
        }
        let problem = match (&chosen, found) {
            (Some(_), None) => Some(providers::UNKNOWN),
            (None, _) if picker == Picker::Classifier => Some(tg::NO_PROVIDER),
            (None, _) => None,
            (Some(_), Some(provider)) => {
                let ctx = ui.ctx().clone();
                keys::check_in_background(&provider.id, move || ctx.request_repaint());
                key_problem(provider)
            }
        };
        if let Some(problem) = problem {
            note(ui, &error_text(locale, problem), palette.danger);
        }
        if picker == Picker::Classifier
            && let tg::legacy::State::Failed(error) = &app.settings.tone_guard.migrating
        {
            let text = format!(
                "{}: {}",
                gettext(locale, tg::legacy::MOVE_FAILED),
                error_text(locale, error)
            );
            note(ui, &text, palette.danger);
        }
    });
}

/// What the compiled questions' state reads as.
fn compile_status(app: &App) -> String {
    let locale = app.locale;
    let settings = &app.settings.tone_guard;
    match (&settings.compiling, &settings.compiled) {
        (Compiling::Running(_), _) => gettext(locale, "Compiling…").into_owned(),
        (Compiling::Failed(error), compiled) => {
            let mut text = format!(
                "{}: {}",
                gettext(locale, "Compilation failed"),
                error_text(locale, error)
            );
            if compiled.is_some() {
                text.push(' ');
                text.push_str(&gettext(locale, "The previous questions stay in use."));
            } else {
                text.push(' ');
                text.push_str(&gettext(
                    locale,
                    "Texts sent in guarded chats are blocked until it compiles, or sent unchecked if they may be sent when the check fails. Save to try again.",
                ));
            }
            text
        }
        (Compiling::Idle, None) if !settings.scenario.trim().is_empty() => gettext(
            locale,
            "Not compiled yet: texts sent in guarded chats are held until it compiles. Save to compile now.",
        )
        .into_owned(),
        (Compiling::Idle, None) => gettext(
            locale,
            "Not compiled: the guard is inactive until you save a scenario.",
        )
        .into_owned(),
        (Compiling::Idle, Some(compiled)) => {
            let when = crate::util::moment_stamp(locale, compiled.at);
            if settings.up_to_date() {
                gettext(locale, "Compiled {when}").replace("{when}", &when)
            } else {
                gettext(
                    locale,
                    "Compiled {when} for an earlier scenario or model; save to compile again.",
                )
                .replace("{when}", &when)
            }
        }
    }
}

/// The scenario, its Save button, the compiled questions' state and the
/// questions themselves, read only.
fn scenario_block(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let locale = app.locale;
    ui.add_space(6.0);
    theme::text(
        ui,
        gettext(locale, "Communication scenario"),
        theme::medium(14.0),
        palette.text,
    );
    crate::ui::widgets::rich_text(
        ui,
        &gettext(
            locale,
            "How your messages must sound, in your own words, for example: formal, always friendly, no swearing. Saving turns it into the classifier's questions.",
        ),
        theme::regular(12.5),
        palette.secondary,
    );
    let id = egui::Id::unique("tone-guard-scenario");
    let mut draft: String = ui.data_mut(|data| {
        data.get_temp(id)
            .unwrap_or_else(|| app.settings.tone_guard.scenario.clone())
    });
    ui.add(
        egui::TextEdit::multiline(&mut draft)
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .desired_rows(3)
            .desired_width(ui.available_width())
            .fork_hint(
                ui,
                gettext(locale, "Formal, always friendly, no swearing").into_owned(),
            ),
    );
    let running = matches!(app.settings.tone_guard.compiling, Compiling::Running(_));
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                !running,
                egui::Button::new(gettext(locale, "Save").into_owned()).small(),
            )
            .clicked()
        {
            app.actions
                .push(Action::ToneGuard(tg::Action::SaveScenario(draft.clone())));
        }
        if running {
            ui.add(egui::Spinner::new().size(12.0));
        }
    });
    ui.data_mut(|data| data.insert_temp(id, draft));
    crate::ui::widgets::rich_text(
        ui,
        &compile_status(app),
        theme::regular(12.5),
        if matches!(app.settings.tone_guard.compiling, Compiling::Failed(_)) {
            palette.danger
        } else {
            palette.secondary
        },
    );
    if let Some(compiled) = app.settings.tone_guard.compiled.clone() {
        egui::CollapsingHeader::new(gettext(locale, "Show the compiled questions").into_owned())
            .id_salt("tone-guard-compiled")
            .show(ui, |ui| {
                crate::ui::widgets::rich_text(
                    ui,
                    &gettext(
                        locale,
                        "The questions the classifier answers for each message, and the answers that let it through. Read only.",
                    ),
                    theme::regular(12.0),
                    palette.secondary,
                );
                let json = compiled.questions.pretty();
                // A `&str` buffer: selectable and copyable, never edited.
                egui::ScrollArea::vertical()
                    .id_salt("tone-guard-compiled-json")
                    .max_height(320.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut json.as_str())
                                .font(egui::FontId::monospace(12.0))
                                .text_color(palette.secondary)
                                .desired_width(ui.available_width()),
                        );
                    });
            });
    }
    ui.add_space(6.0);
}

/// The threshold, as a percentage, and a review asked for when the
/// classifier changed since it was chosen.
fn threshold_row(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let locale = app.locale;
    ui.vertical(|ui| {
        let settings = &mut app.settings.tone_guard;
        let mut percent = (settings.threshold() * 100.0).round();
        let response = ui.add(
            egui::Slider::new(
                &mut percent,
                (THRESHOLDS.start() * 100.0)..=(THRESHOLDS.end() * 100.0),
            )
            .step_by(1.0)
            .suffix("%"),
        );
        if response.changed() {
            settings.threshold = percent / 100.0;
            // Chosen now, for the classifier in use.
            settings.threshold_model = settings.threshold_for();
            app.actions.push(Action::SettingsChanged);
        }
        if app.settings.tone_guard.threshold_stale() {
            // Wrapped: the row's control column is narrow.
            crate::ui::widgets::rich_text(
                ui,
                &gettext(
                    locale,
                    "The classification model changed since this threshold was chosen: review it.",
                ),
                theme::regular(12.0),
                palette.danger,
            );
            if ui
                .small_button(gettext(locale, "Keep this threshold").into_owned())
                .clicked()
            {
                let settings = &mut app.settings.tone_guard;
                settings.threshold_model = settings.threshold_for();
                app.actions.push(Action::SettingsChanged);
            }
        }
    });
}

pub(super) fn section(app: &App) -> Section {
    let locale = app.locale;
    let mut section = Section::new(translated(locale, "Tone guard"));
    section.toggle(
        translated(locale, "Tone guard"),
        translated(
            locale,
            "Checks each text you send against your communication scenario before it leaves. A message the classifier rejects is not sent: it stays in the chat in red. The texts checked are sent to the provider below.",
        ),
        |settings| &mut settings.tone_guard.enabled,
    );
    if !app.settings.tone_guard.enabled {
        return section;
    }
    section.toggle(
        translated(locale, "Apply to every chat"),
        translated(
            locale,
            "Off, only the chats you turn on from the chat list's menu are checked.",
        ),
        |settings| &mut settings.tone_guard.all_chats,
    );
    section.row(
        translated(locale, "Provider"),
        translated(
            locale,
            "A provider from Settings > Providers. Checking a message needs OpenRouter's Decisions API on the same host: a local server can compile and rewrite, but not check.",
        ),
        |ui, app| provider_picker(ui, app, Picker::Classifier),
    );
    section.row(
        translated(locale, "Classification model"),
        translated(
            locale,
            "A Decisions API model that judges each message (jev 1.13 by default). Changing it compiles the scenario again.",
        ),
        |ui, app| {
            let response = field(ui, app, DEFAULT_CLASSIFIER, 220.0, |s| {
                &mut s.classifier_model
            });
            let settings = &app.settings.tone_guard;
            if response.lost_focus()
                && settings.compiled.is_some()
                && !settings.up_to_date()
                && !settings.scenario.trim().is_empty()
            {
                app.actions.push(Action::ToneGuard(tg::Action::Compile));
            }
        },
    );
    section.block(
        vec![
            translated(locale, "Communication scenario"),
            translated(locale, "Show the compiled questions"),
        ],
        scenario_block,
    );
    section.row(
        translated(locale, "Threshold"),
        translated(
            locale,
            "How sure the classifier must be that a message follows each rule before it is sent (70% by default). Higher blocks more. Choose it by what each mistake costs you: a rude message sent, or a good one held.",
        ),
        threshold_row,
    );
    section.row(
        translated(locale, "When a message is rejected"),
        translated(
            locale,
            "Block it and mark it, or also offer a rewrite by a language model, which you approve before it goes to the message box.",
        ),
        |ui, app| {
            let locale = app.locale;
            let mode = &mut app.settings.tone_guard.mode;
            let before = *mode;
            ui.vertical(|ui| {
                ui.radio_value(mode, Mode::Block, gettext(locale, "Block and mark").into_owned());
                ui.radio_value(
                    mode,
                    Mode::BlockAndRewrite,
                    gettext(locale, "Block, mark and offer a rewrite").into_owned(),
                );
            });
            if *mode != before {
                app.actions.push(Action::SettingsChanged);
            }
        },
    );
    section.toggle(
        translated(locale, "Send when the check fails"),
        translated(
            locale,
            "Off (the default), a message the classifier could not judge (no key, no network, an answer not understood) is blocked like a rejected one. On, it is sent unchecked.",
        ),
        |settings| &mut settings.tone_guard.fail_open,
    );
    section.toggle(
        translated(locale, "Offer Send anyway"),
        translated(
            locale,
            "Off (the default), a blocked message can only be deleted or rewritten. On, it also has a Send anyway button, which sends it as written without checking it again.",
        ),
        |settings| &mut settings.tone_guard.allow_send_anyway,
    );
    if app.settings.tone_guard.mode == Mode::Block {
        section.row(
            translated(locale, "Preparation model"),
            translated(
                locale,
                "The model that compiles the scenario into the classifier's questions, on the provider above.",
            ),
            |ui, app| {
                field(ui, app, DEFAULT_MODEL, 220.0, |s| &mut s.preparation_model);
            },
        );
        return section;
    }
    section.row(
        translated(locale, "Rewriting provider"),
        translated(
            locale,
            "A provider from Settings > Providers for the rewriting model. Empty uses the classifier's.",
        ),
        |ui, app| provider_picker(ui, app, Picker::Rewrite),
    );
    section.row(
        translated(locale, "Rewriting model"),
        translated(
            locale,
            "The model that suggests a rewrite, and compiles the scenario.",
        ),
        |ui, app| {
            field(ui, app, DEFAULT_MODEL, 220.0, |s| &mut s.rewrite_model);
        },
    );
    section.row(
        translated(locale, "Rewriting prompt"),
        translated(
            locale,
            "The rules a rewrite follows. Empty uses the communication scenario.",
        ),
        |ui, app| {
            let palette = app.palette;
            let response = ui.add(
                egui::TextEdit::multiline(&mut app.settings.tone_guard.rewrite_prompt)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_rows(2)
                    .desired_width(260.0_f32.min(ui.available_width())),
            );
            if response.changed() {
                app.actions.push(Action::SettingsChanged);
            }
        },
    );
    section
}
