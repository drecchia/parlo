//! Parlo (fork): the "Tone guard" settings ([`crate::tone_guard`]): the
//! switches, the classifier's endpoint, key, model and scenario with the
//! state of its compiled questions, the threshold, what happens to a
//! rejected message, and the rewriting model.

use zeroize::Zeroizing;

use crate::app::App;
use crate::i18n::Locale;
use crate::model::Action;
use crate::theme;
use crate::tone_guard::i18n::{error_text, gettext};
use crate::tone_guard::provider::KeyState;
use crate::tone_guard::{
    self as tg, ApiKey, Compiling, DEFAULT_BASE_URL, DEFAULT_CLASSIFIER, DEFAULT_MODEL, KeyKind,
    Mode, THRESHOLDS,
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
            .hint_text(hint),
    );
    if response.changed() {
        app.actions.push(Action::SettingsChanged);
    }
    response
}

/// The API key of `kind`: a password field saved to the keyring.
fn key_field(ui: &mut egui::Ui, app: &mut App, kind: KeyKind) {
    let palette = app.palette;
    let locale = app.locale;
    // The keyring holds the only stored copy; the draft lives in egui's
    // memory until it is saved.
    let id = egui::Id::unique(("tone-guard-api-key", kind == KeyKind::Rewrite));
    let mut key: String = ui.data_mut(|data| data.get_temp(id).unwrap_or_default());
    // The keyring is read off this thread, until it answers.
    let state = tg::provider::key_state(kind);
    if state == KeyState::Unknown {
        app.actions
            .push(Action::ToneGuard(tg::Action::CheckKey(kind)));
    }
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
            .hint_text(gettext(locale, hint).into_owned())
            .password(true),
    );
    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if (enter
        || ui
            .small_button(gettext(locale, "Save").into_owned())
            .clicked())
        && !key.trim().is_empty()
    {
        app.actions.push(Action::ToneGuard(tg::Action::SetKey(
            kind,
            ApiKey(Zeroizing::new(key.trim().to_owned())),
        )));
        key.clear();
    }
    if state == KeyState::Unreadable
        && ui
            .small_button(gettext(locale, "Check again").into_owned())
            .clicked()
    {
        tg::provider::forget_key_state(kind);
    }
    if state == KeyState::Present
        && ui
            .small_button(gettext(locale, "Remove").into_owned())
            .clicked()
    {
        key.clear();
        app.actions.push(Action::ToneGuard(tg::Action::SetKey(
            kind,
            ApiKey::default(),
        )));
    }
    ui.data_mut(|data| data.insert_temp(id, key));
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
            .hint_text(gettext(locale, "Formal, always friendly, no swearing").into_owned()),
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
        translated(locale, "Endpoint"),
        translated(
            locale,
            "The provider's address, OpenRouter by default. Checking a message needs OpenRouter's Decisions API on the same host: a local server can compile and rewrite, but not check. HTTPS, or HTTP on this computer only.",
        ),
        |ui, app| {
            field(ui, app, DEFAULT_BASE_URL, 260.0, |s| &mut s.base_url);
        },
    );
    section.row(
        translated(locale, "API key"),
        translated(
            locale,
            "Kept in your OS keyring, never in settings or logs.",
        ),
        |ui, app| key_field(ui, app, KeyKind::Classifier),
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
    if app.settings.tone_guard.mode == Mode::Block {
        section.row(
            translated(locale, "Preparation model"),
            translated(
                locale,
                "The model that compiles the scenario into the classifier's questions, on the endpoint above.",
            ),
            |ui, app| {
                field(ui, app, DEFAULT_MODEL, 220.0, |s| &mut s.preparation_model);
            },
        );
        return section;
    }
    section.row(
        translated(locale, "Rewriting endpoint"),
        translated(
            locale,
            "Empty uses the classifier's endpoint and key. Another address uses the rewriting key below.",
        ),
        |ui, app| {
            field(ui, app, DEFAULT_BASE_URL, 260.0, |s| &mut s.rewrite_base_url);
        },
    );
    if !app.settings.tone_guard.rewrite_base_url.trim().is_empty() {
        section.row(
            translated(locale, "Rewriting API key"),
            translated(
                locale,
                "Kept in your OS keyring, never in settings or logs.",
            ),
            |ui, app| key_field(ui, app, KeyKind::Rewrite),
        );
    }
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
