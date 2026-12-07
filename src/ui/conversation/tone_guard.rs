//! Parlo (fork): the tone guard in the chat ([`crate::tone_guard`]): the
//! texts it holds, drawn above the composer as our own bubbles (grey while
//! checking, red once blocked, with the questions it failed and their
//! probabilities, the scenario that judged it, and the Rewrite, Delete and,
//! when Settings offers it, Send anyway buttons), a discreet line saying the
//! chat is guarded and by which scenario, and the chat list menu's Tone
//! guard submenu: the switch for one chat and the chat's own scenario (its
//! editor is in [`scenario`]).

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
    if guarded {
        scenario::guarded_line(app, ui, chat);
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
        .zip(app.tone_guard_compiled_for(held))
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
    // Which scenario judged it: the chat's own, or the global one.
    let judged_by = if held.scenario.is_some() {
        gettext(locale, "Checked against this chat's scenario")
    } else {
        gettext(locale, "Checked against the global scenario")
    };
    let mut judged_by = scenario::link(ui, &judged_by, palette.secondary);
    if let Some(text) = &held.scenario {
        judged_by = judged_by.on_hover_text(text.as_str());
    }
    if judged_by.clicked() {
        app.actions.push(Action::ToneGuard(tg::Action::EditScenario(
            held.chat.clone(),
        )));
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
    // Wrapped: three buttons may not fit beside each other in a narrow
    // bubble.
    ui.horizontal_wrapped(|ui| {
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
        // Send anyway (#136), only while Settings offers it.
        if app.settings.tone_guard.allow_send_anyway
            && theme::pill_button(ui, palette, &gettext(locale, "Send anyway"), false)
                .on_hover_text(gettext(
                    locale,
                    "Sends it as written, without checking it again.",
                ))
                .clicked()
        {
            app.actions
                .push(Action::ToneGuard(tg::Action::SendAnyway(held.id.clone())));
        }
    });
}

/// The chat list menu's Tone guard submenu, while the guard is on: the
/// switch for one chat (while the guard covers only the chats turned on),
/// and the chat's own scenario.
pub(crate) fn chat_menu(app: &mut App, ui: &mut fastframe_ui::MenuUi<'_>, chat: &Chat) {
    if !app.settings.tone_guard.enabled || chat.is_channel() {
        return;
    }
    if !app.tone_guard.requested() {
        app.actions.push(Action::ToneGuard(tg::Action::Load));
    }
    let per_chat = app.settings.tone_guard.per_chat();
    let on = app.account().settings.tone_guard_chats.contains(&chat.id);
    let own = app.tone_guard.scenario(&chat.id).is_some();
    let loaded = app.tone_guard.loaded();
    let locale = app.locale;
    let label = gettext(locale, "Tone guard");
    crate::ui::menu::submenu(ui, Icon::Shield, &label, |ui| {
        if per_chat {
            let (icon, label) = if on {
                (Icon::ShieldOff, gettext(locale, "Turn off tone guard"))
            } else {
                (Icon::Shield, gettext(locale, "Turn on tone guard"))
            };
            if crate::ui::menu::item(ui, Some(icon), &label) {
                app.actions.push(Action::ToneGuard(tg::Action::SetChat {
                    chat: chat.id.clone(),
                    on: !on,
                }));
            }
        }
        let edit = if own {
            gettext(locale, "Edit scenario…")
        } else {
            gettext(locale, "Set scenario…")
        };
        if crate::ui::menu::item_enabled(ui, Some(Icon::Pencil), &edit, loaded) {
            app.actions
                .push(Action::ToneGuard(tg::Action::EditScenario(chat.id.clone())));
        }
        if own && crate::ui::menu::item(ui, Some(Icon::Eraser), &gettext(locale, "Remove scenario"))
        {
            app.actions
                .push(Action::ToneGuard(tg::Action::RemoveChatScenario(
                    chat.id.clone(),
                )));
        }
    });
}

/// Parlo (fork): a chat's own scenario: its editor and its line above the
/// composer.
pub(crate) mod scenario;
