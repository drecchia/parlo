//! Parlo (fork): a chat's own tone guard scenario in the window (#107): the
//! line above the composer that says the chat is guarded and by which
//! scenario, and the editor that sets or removes it
//! (`Dialog::ToneGuardScenario`).

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin};

use crate::app::App;
use crate::fork_text::{self, FieldExt, TipExt};
use crate::model::{Action, Chat};
use crate::theme::{self, Icon};
use crate::tone_guard::i18n::{error_text, gettext};
use crate::tone_guard::scenario::ChatCompiling;
use crate::tone_guard::{self as tg};

/// Small text that acts as a button: it takes the focus, reads as a button
/// to a screen reader, and points on hover.
pub(crate) fn link(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .font(theme::regular(11.5))
                .color(color),
        )
        .frame(false)
        .wrap(),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The line above the composer of a guarded chat: "Tone guard on", with
/// the chat's own scenario and its state when it has one. It opens the
/// chat's scenario editor.
pub(crate) fn guarded_line(app: &mut App, ui: &mut egui::Ui, chat: &Chat) {
    let palette = app.palette;
    let locale = app.locale;
    let own = app.tone_guard.scenario(&chat.id).cloned();
    let (text, color, icon, hover) = match (&own, app.tone_guard.compiling(&chat.id)) {
        (None, _) => (
            gettext(locale, "Tone guard on").into_owned(),
            palette.secondary,
            Icon::Shield,
            gettext(
                locale,
                "What you send here is checked against the global scenario before it goes out. Click to give this chat a scenario of its own.",
            )
            .into_owned(),
        ),
        (Some(_), Some(ChatCompiling::Running)) => (
            gettext(locale, "Tone guard on · compiling this chat's scenario…").into_owned(),
            palette.secondary,
            Icon::Shield,
            gettext(
                locale,
                "What you send here waits until this chat's scenario is compiled.",
            )
            .into_owned(),
        ),
        (Some(_), Some(ChatCompiling::Failed(error))) => (
            gettext(locale, "Tone guard on · this chat's scenario did not compile").into_owned(),
            palette.danger,
            // Not told by its colour alone.
            Icon::CircleAlert,
            format!(
                "{}: {}",
                gettext(locale, "Could not compile this chat's scenario"),
                error_text(locale, error)
            ),
        ),
        (Some(own), None) => (
            gettext(locale, "Tone guard on · this chat's scenario").into_owned(),
            palette.secondary,
            Icon::Shield,
            format!(
                "{}\n\n{}",
                gettext(
                    locale,
                    "What you send here is checked against this chat's own scenario, not the global one. Click to edit it."
                ),
                own.text
            ),
        ),
    };
    // `ui.horizontal` first: a centred layout straight in the column would
    // claim its whole height.
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(6.0);
            // On a backing of its own, so the small text reads on any
            // wallpaper.
            Frame::new()
                .fill(palette.overlay.gamma_multiply(0.85))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(6, 1))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        theme::icon(ui, icon, 13.0, color);
                        if link(ui, &text, color).tip(hover).clicked() {
                            app.actions
                                .push(Action::ToneGuard(tg::Action::EditScenario(chat.id.clone())));
                        }
                    });
                });
        });
    });
}

/// A wrapped line of the editor.
fn note(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.add(fork_text::label(
        ui,
        egui::RichText::new(text)
            .font(theme::regular(12.5))
            .color(color),
    ));
}

/// The dialog's title and its close button.
fn title(app: &mut App, ui: &mut egui::Ui, text: &str) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        theme::text(ui, text, theme::bold(18.0), palette.text);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                &gettext(app.locale, "Close"),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

/// The editor of a chat's own scenario, or the question whether to remove
/// it.
pub(crate) fn editor(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let Some(mut editor) = app
        .tone_guard
        .editor
        .clone()
        .filter(|editor| editor.chat == chat)
    else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    if editor.confirm_remove {
        confirm_remove(app, ui, &mut editor);
    } else {
        edit(app, ui, &mut editor);
    }
    app.tone_guard.editor = Some(editor);
}

/// Asks before a chat's scenario goes, showing it, since only it holds the
/// text.
fn confirm_remove(app: &mut App, ui: &mut egui::Ui, editor: &mut tg::window::Editor) {
    let palette = app.palette;
    let locale = app.locale;
    let Some(own) = app.tone_guard.scenario(&editor.chat).cloned() else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    title(app, ui, &gettext(locale, "Remove this chat's scenario?"));
    note(
        ui,
        &gettext(locale, "This chat will use the global scenario again."),
        palette.secondary,
    );
    Frame::new()
        .fill(palette.bubble_in)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                fork_text::label(
                    ui,
                    egui::RichText::new(&own.text)
                        .font(theme::regular(13.0))
                        .color(palette.text),
                )
                .selectable(true),
            );
        });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if crate::ui::dialogs::danger_button(ui, app, &gettext(locale, "Remove scenario"))
                .clicked()
            {
                app.actions
                    .push(Action::ToneGuard(tg::Action::RemoveChatScenario(
                        editor.chat.clone(),
                    )));
                app.actions.push(Action::CloseDialog);
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

/// The scenario's text, its state, and Save.
fn edit(app: &mut App, ui: &mut egui::Ui, editor: &mut tg::window::Editor) {
    let palette = app.palette;
    let locale = app.locale;
    let chat = editor.chat.clone();
    let name = app
        .chat(&chat)
        .map_or_else(|| chat.clone(), |chat| chat.name.clone());
    let own = app.tone_guard.scenario(&chat).cloned();
    title(app, ui, &gettext(locale, "Tone guard scenario"));
    theme::text(ui, &name, theme::medium(14.0), palette.secondary);
    note(
        ui,
        &gettext(
            locale,
            "How your messages to this chat should sound, in your own words. For this chat it replaces the global scenario in Settings.",
        ),
        palette.secondary,
    );
    let settings = &app.settings.tone_guard;
    if !settings.covers(&app.account().settings.tone_guard_chats, &chat) {
        // A note, not an error: the scenario waits for the guard.
        let per_chat = settings.per_chat();
        ui.horizontal_wrapped(|ui| {
            theme::icon(ui, Icon::ShieldOff, 13.0, palette.secondary);
            note(
                ui,
                &gettext(
                    locale,
                    "The tone guard is off for this chat: the scenario applies once you turn it on.",
                ),
                palette.secondary,
            );
        });
        if per_chat
            && theme::pill_button(ui, &palette, &gettext(locale, "Turn on tone guard"), false)
                .clicked()
        {
            app.actions.push(Action::ToneGuard(tg::Action::SetChat {
                chat: chat.clone(),
                on: true,
            }));
        }
    }
    let global = app.settings.tone_guard.scenario.trim().to_owned();
    let hint = if global.is_empty() {
        gettext(locale, "Formal, always friendly, no swearing").into_owned()
    } else {
        global.clone()
    };
    let field = ui.add(
        egui::TextEdit::multiline(&mut editor.text)
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .desired_rows(5)
            .desired_width(ui.available_width())
            .fork_hint(ui, hint)
            .char_limit(tg::MAX_SCENARIO_CHARS),
    );
    if std::mem::take(&mut editor.focus) {
        field.request_focus();
    }
    if own.is_none() && editor.text.is_empty() && !global.is_empty() {
        ui.horizontal_wrapped(|ui| {
            note(
                ui,
                &gettext(
                    locale,
                    "Without one, this chat uses the global scenario, shown greyed out above.",
                ),
                palette.secondary,
            );
            if link(
                ui,
                &gettext(locale, "Start from the global scenario"),
                palette.accent,
            )
            .clicked()
            {
                editor.text = global.clone();
                editor.focus = true;
            }
        });
    } else if own.is_none() && global.is_empty() {
        note(
            ui,
            &gettext(locale, "Without one, this chat uses the global scenario."),
            palette.secondary,
        );
    }
    if let Some((status, failed)) = status(app, &chat, own.as_ref()) {
        note(
            ui,
            &status,
            if failed {
                palette.danger
            } else {
                palette.secondary
            },
        );
    }
    let trimmed = editor.text.trim().to_owned();
    let changed = own.as_ref().is_none_or(|own| own.text != trimmed);
    // An unchanged scenario saves again to retry a failed or stale compilation.
    let retry = own.as_ref().is_some_and(|own| {
        !own.up_to_date(&app.settings.tone_guard)
            && !matches!(
                app.tone_guard.compiling(&chat),
                Some(ChatCompiling::Running)
            )
    });
    let can_save = !trimmed.is_empty() && (changed || retry);
    // Ctrl+Enter (Cmd+Enter on macOS) saves from the field.
    let save_key = field.has_focus()
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if own.is_some()
            && theme::pill_button(ui, &palette, &gettext(locale, "Remove scenario…"), false)
                .clicked()
        {
            editor.confirm_remove = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let save = gettext(locale, "Save");
            let response =
                ui.add_enabled_ui(can_save, |ui| theme::pill_button(ui, &palette, &save, true));
            if can_save && (response.inner.clicked() || save_key) {
                app.actions
                    .push(Action::ToneGuard(tg::Action::SaveChatScenario {
                        chat: chat.clone(),
                        text: trimmed.clone(),
                    }));
                app.actions.push(Action::CloseDialog);
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

/// The chat scenario's compiled state, and whether it failed; `None`
/// without a scenario.
fn status(app: &App, chat: &str, own: Option<&tg::ChatScenario>) -> Option<(String, bool)> {
    let locale = app.locale;
    let own = own?;
    Some(match (app.tone_guard.compiling(chat), &own.compiled) {
        (Some(ChatCompiling::Running), _) => (gettext(locale, "Compiling…").into_owned(), false),
        (Some(ChatCompiling::Failed(error)), _) => (
            format!(
                "{}: {} {}",
                gettext(locale, "Compilation failed"),
                error_text(locale, error),
                gettext(
                    locale,
                    "Until it compiles, what you send here is blocked, or sent unchecked if Settings says so. Save to try again."
                )
            ),
            true,
        ),
        (None, None) => (
            gettext(locale, "Not compiled yet: what you send here waits for it.").into_owned(),
            false,
        ),
        (None, Some(compiled)) => {
            let when = crate::util::moment_stamp(locale, compiled.at);
            (
                gettext(locale, "Compiled {when}").replace("{when}", &when),
                false,
            )
        }
    })
}
