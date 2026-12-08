//! Parlo (fork): the tone guard in the chat ([`crate::tone_guard`]): the
//! texts it holds, drawn above the composer as our own bubbles (grey while
//! checking, red once blocked, with the questions it failed and their
//! probabilities and the Rewrite and Delete buttons), a discreet line saying
//! the chat is guarded, and the chat list menu's switch for one chat.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Stroke};

use super::{STRIP_GAP, strip_gap};
use crate::app::App;
use crate::model::{Action, Chat};
use crate::theme::{self, Icon, Palette};
use crate::tone_guard::i18n::gettext;
use crate::tone_guard::window::Rewrite;
use crate::tone_guard::{self as tg, Held, Mode, Status};

/// How tall the held texts may grow before they scroll.
const MAX_HEIGHT: f32 = 260.0;

/// The held texts of the open chat and the guarded line, above the composer.
pub(crate) fn strip(app: &mut App, ui: &mut egui::Ui, chat: &Chat) {
    if !app.settings.tone_guard.enabled {
        return;
    }
    // Loads the held texts once, and moves on texts that wait for the
    // questions (compiled meanwhile, maybe on another account).
    if !app.tone_guard.requested() || app.tone_guard.has_waiting() {
        app.actions.push(Action::ToneGuard(tg::Action::Load));
    }
    let guarded = app.tone_guarded(&chat.id);
    let held: Vec<Held> = app.tone_guard.of_chat(&chat.id).cloned().collect();
    if held.is_empty() && !guarded {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    if guarded {
        // `ui.horizontal` first: a centred layout straight in the column
        // would claim its whole height.
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(6.0);
                theme::text(
                    ui,
                    gettext(locale, "Tone guard on"),
                    theme::regular(11.5),
                    palette.secondary,
                )
                .on_hover_text(gettext(
                    locale,
                    "What you send here is checked before it goes out.",
                ));
                theme::icon(ui, Icon::Shield, 13.0, palette.secondary);
            });
        });
    }
    if held.is_empty() {
        ui.add_space(STRIP_GAP / 2.0);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("tone-guard-held", &chat.id))
        .max_height(MAX_HEIGHT)
        .stick_to_bottom(true)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for held in &held {
                bubble(app, ui, &palette, held);
                ui.add_space(4.0);
            }
        });
    strip_gap(ui);
}

/// One held text, right-aligned like our own messages.
fn bubble(app: &mut App, ui: &mut egui::Ui, palette: &Palette, held: &Held) {
    let locale = app.locale;
    let blocked = matches!(held.status, Status::Blocked(_));
    let (fill, stroke) = if blocked {
        (
            palette.danger.gamma_multiply(0.16),
            Stroke::new(1.0, palette.danger),
        )
    } else {
        (palette.bubble_out.gamma_multiply(0.7), Stroke::NONE)
    };
    let width = (ui.available_width() * 0.75).max(160.0);
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_max_width(width);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    if held.editing.is_some() {
                        theme::text(
                            ui,
                            gettext(locale, "Edit of an earlier message"),
                            theme::regular(11.5),
                            palette.secondary,
                        );
                    }
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&held.text)
                                .font(theme::regular(14.0))
                                .color(palette.text),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    match &held.status {
                        Status::Checking | Status::Approved => {
                            ui.horizontal(|ui| {
                                theme::spinner(ui, 12.0, palette.secondary);
                                theme::text(
                                    ui,
                                    gettext(locale, "Checking tone…"),
                                    theme::regular(12.0),
                                    palette.secondary,
                                );
                            });
                        }
                        Status::Blocked(reason) => blocked_part(app, ui, palette, held, reason),
                    }
                });
            });
    });
}

/// Why, the rewrite and the buttons of a blocked text. Why is Parlo's own:
/// the questions failed and the probabilities the classifier gave, which
/// the hover spells out with what each question asks.
fn blocked_part(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &Palette,
    held: &Held,
    reason: &Option<String>,
) {
    let locale = app.locale;
    let line = gettext(locale, "Blocked by the tone guard, not sent");
    // What each failed question asks, from the questions in use. A part
    // they do not name (an error, or a question since compiled away) is
    // left out rather than guessed.
    let explained: Vec<String> = reason
        .as_deref()
        .zip(app.settings.tone_guard.compiled())
        .map(|(reason, compiled)| {
            tg::explain(reason, &compiled.questions)
                .into_iter()
                .zip(tg::failures(reason))
                .filter(|(explained, part)| explained != part)
                .map(|(explained, _)| explained)
                .collect()
        })
        .unwrap_or_default();
    ui.horizontal_top(|ui| {
        theme::icon(ui, Icon::ShieldOff, 13.0, palette.danger);
        ui.add(
            egui::Label::new(
                egui::RichText::new(line)
                    .font(theme::regular(12.0))
                    .color(palette.danger),
            )
            .wrap(),
        );
    });
    // Why, on a line of its own: the failed questions, each with the
    // answers it passes on, or the error that kept the text from a check.
    if let Some(reason) = reason {
        let hover = (!explained.is_empty()).then(|| {
            format!(
                "{}\n{}",
                gettext(
                    locale,
                    "What each question asks. The first number is how likely the answers it accepts were, the second the threshold they needed:"
                ),
                explained.join("\n")
            )
        });
        ui.horizontal_top(|ui| {
            let icon = hover
                .is_some()
                .then(|| theme::icon(ui, Icon::Info, 13.0, palette.secondary));
            let why = ui.add(
                egui::Label::new(
                    egui::RichText::new(reason)
                        .font(theme::regular(12.0))
                        .color(palette.secondary),
                )
                .wrap(),
            );
            if let Some(hover) = hover {
                if let Some(icon) = icon {
                    icon.on_hover_text(hover.as_str());
                }
                why.on_hover_text(hover);
            }
        });
    }
    let rewriting = app.settings.tone_guard.mode == Mode::BlockAndRewrite;
    let rewrite = app.tone_guard.rewrite(&held.id).cloned();
    match &rewrite {
        Some(Rewrite::Asking) => {
            ui.horizontal(|ui| {
                theme::spinner(ui, 12.0, palette.secondary);
                theme::text(
                    ui,
                    gettext(locale, "Rewriting…"),
                    theme::regular(12.0),
                    palette.secondary,
                );
            });
        }
        Some(Rewrite::Ready(text)) => {
            ui.add_space(4.0);
            Frame::new()
                .fill(palette.bubble_in)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    theme::text(
                        ui,
                        gettext(locale, "Suggestion"),
                        theme::semibold(12.0),
                        palette.secondary,
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(text)
                                .font(theme::regular(14.0))
                                .color(palette.text),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
            ui.horizontal(|ui| {
                if theme::pill_button(ui, palette, &gettext(locale, "Use suggestion"), true)
                    .on_hover_text(gettext(
                        locale,
                        "Puts it in the message box for you to send; it is checked again.",
                    ))
                    .clicked()
                {
                    app.actions
                        .push(Action::ToneGuard(tg::Action::UseRewrite(held.id.clone())));
                }
                if theme::pill_button(ui, palette, &gettext(locale, "Discard"), false).clicked() {
                    app.actions
                        .push(Action::ToneGuard(tg::Action::DiscardRewrite(
                            held.id.clone(),
                        )));
                }
            });
        }
        Some(Rewrite::Failed(error)) => {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!(
                        "{}: {error}",
                        gettext(locale, "Could not rewrite")
                    ))
                    .font(theme::regular(12.0))
                    .color(palette.danger),
                )
                .wrap(),
            );
        }
        None => {}
    }
    if matches!(rewrite, Some(Rewrite::Ready(_)) | Some(Rewrite::Asking)) {
        return;
    }
    ui.horizontal(|ui| {
        if rewriting && theme::pill_button(ui, palette, &gettext(locale, "Rewrite"), true).clicked()
        {
            app.actions
                .push(Action::ToneGuard(tg::Action::Rewrite(held.id.clone())));
        }
        if theme::pill_button(ui, palette, &gettext(locale, "Delete"), false)
            .on_hover_text(gettext(
                locale,
                "Removes it from this chat. It was never sent.",
            ))
            .clicked()
        {
            app.actions
                .push(Action::ToneGuard(tg::Action::Delete(held.id.clone())));
        }
    });
}

/// The chat list menu's switch for one chat, while the guard covers only
/// the chats turned on.
pub(crate) fn chat_menu(app: &mut App, ui: &mut fastframe_ui::MenuUi<'_>, chat: &Chat) {
    if !app.settings.tone_guard.per_chat() || chat.is_channel() {
        return;
    }
    let on = app.account().settings.tone_guard_chats.contains(&chat.id);
    let (icon, label) = if on {
        (Icon::ShieldOff, gettext(app.locale, "Turn off tone guard"))
    } else {
        (Icon::Shield, gettext(app.locale, "Turn on tone guard"))
    };
    if crate::ui::menu::item(ui, Some(icon), &label) {
        app.actions.push(Action::ToneGuard(tg::Action::SetChat {
            chat: chat.id.clone(),
            on: !on,
        }));
    }
}
