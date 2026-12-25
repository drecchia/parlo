//! Parlo (fork): translation in the conversation ([`crate::translation`]).
//!
//! A band under a bubble's content shows its translation, in a smaller
//! type on a fainter ground; the original stays above it as it was. A chat
//! that translates automatically asks for the band of each text message on
//! screen (ours only show what we wrote); elsewhere the message menu's
//! "Translate" asks for one. Above the composer, a strip says the chat
//! translates, and holds what we typed while its translation is made,
//! shown for approval, or failed.

use egui::{Color32, CornerRadius, Frame, Margin};

use super::{BODY_SIZE, View, strip_frame, strip_gap, theme, widgets};
use crate::app::App;
use crate::fork_text::FieldExt;
use crate::model::{Action, Chat, Message};
use crate::theme::{Icon, Palette};
use crate::translation::i18n::{error_text, gettext};
use crate::translation::window::{State, Status};
use crate::translation::{self as tr, Answer, ChatLanguages, Mode, same_language, translatable};

/// The band's text size: a step under the message's own.
const BAND_SIZE: f32 = BODY_SIZE - 2.0;

/// What the bubbles and menus of a frame need of translation, while it is
/// on.
#[derive(Clone)]
struct Offered {
    state: State,
    settings: tr::Settings,
    /// The chat's automatic translation, when it is on.
    auto: Option<ChatLanguages>,
}

/// Where [`offer`] leaves it.
fn offered() -> egui::Id {
    egui::Id::unique("parlo-translation")
}

/// Hands translation to the bubbles and menus of `chat` drawn next, or
/// nothing while it is off or for a row outside a chat (`None`). It goes
/// through egui's memory rather than a field of upstream's [`View`], which
/// upstream builds in more and more places.
pub(super) fn offer(ui: &egui::Ui, app: &App, chat: Option<&str>) {
    let settings = &app.settings.translation;
    let frame = chat.filter(|_| settings.enabled).map(|chat| Offered {
        state: app.translation.clone(),
        settings: settings.clone(),
        auto: app
            .account()
            .settings
            .translation_chats
            .get(chat)
            .filter(|languages| languages.on && !languages.contact.trim().is_empty())
            .cloned(),
    });
    ui.data_mut(|data| data.insert_temp(offered(), frame));
}

fn frame(ui: &egui::Ui) -> Option<Offered> {
    ui.data(|data| data.get_temp::<Option<Offered>>(offered()))
        .flatten()
}

/// Our language in a chat: its own, else the one in Settings.
fn mine(languages: &ChatLanguages, settings: &tr::Settings, locale: crate::i18n::Locale) -> String {
    if languages.mine.trim().is_empty() {
        settings.mine(locale)
    } else {
        languages.mine.clone()
    }
}

/// The band under a bubble's content, and in a chat that translates
/// automatically, the request for it.
pub(super) fn band(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let Some(frame) = frame(ui) else {
        return;
    };
    let Some(text) = translatable(&message.content) else {
        return;
    };
    let chat = &view.chat.id;
    let loaded = frame.state.loaded(chat);
    if !loaded {
        // What the archive keeps comes first: nothing is paid for twice.
        actions.push(Action::Translation(tr::Action::Load(chat.clone())));
    }
    let band = frame.state.band(chat, &message.id, text);
    // Only what is on screen is asked for: the bubble drawn so far.
    let on_screen = ui.is_rect_visible(ui.min_rect());
    if let Some(auto) = &frame.auto
        && loaded
        && on_screen
    {
        let target = mine(auto, &frame.settings, view.locale);
        let current = band.is_some_and(|band| band.asked || same_language(&band.target, &target));
        if !current {
            actions.push(Action::Translation(tr::Action::Translate {
                chat: chat.clone(),
                message: message.id.clone(),
                text: text.to_owned(),
                target,
                // Ours read as what we wrote, never as a new request.
                mode: if message.from_me {
                    Mode::Own
                } else {
                    Mode::Auto
                },
            }));
        }
    }
    let Some(band) = band else {
        return;
    };
    let palette = view.palette;
    let target = &band.target;
    let (title, body, color) = match &band.status {
        Status::Pending => (
            gettext(view.locale, "Translating to {language}…").replace("{language}", target),
            None,
            palette.secondary,
        ),
        Status::Done(Answer::Text(translated)) => (
            gettext(view.locale, "Translated to {language}").replace("{language}", target),
            Some(translated.as_str()),
            palette.secondary,
        ),
        Status::Done(Answer::Same) if band.asked => (
            gettext(view.locale, "Already in {language}").replace("{language}", target),
            None,
            palette.secondary,
        ),
        Status::Done(Answer::Same) => return,
        Status::Failed(error) => (
            format!(
                "{} · {}",
                gettext(view.locale, "Translation failed"),
                error_text(view.locale, error)
            ),
            None,
            palette.danger,
        ),
    };
    ui.add_space(4.0);
    Frame::new()
        .fill(faint(&palette))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_max_width((width - 16.0).max(40.0));
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                theme::icon(ui, Icon::Languages, 12.0, color);
                theme::paragraph(ui, title, theme::semibold(BAND_SIZE - 1.0), color);
            });
            if let Some(body) = body {
                // Laid out like the message: WhatsApp's marks, emoji, links.
                let style = crate::markup::Style {
                    size: BAND_SIZE,
                    color: palette.text,
                    secondary: palette.secondary,
                    link: palette.link,
                    mention: palette.accent,
                };
                let mentions = super::mentions_of(view, message);
                let laid = crate::markup::layout(ui, body, &mentions, &style, ui.available_width());
                let (rect, response) =
                    ui.allocate_exact_size(laid.galley.size(), egui::Sense::click_and_drag());
                let visible = ui.is_rect_visible(rect);
                crate::markup::paint_selectable(
                    ui,
                    &laid,
                    &response,
                    rect.min,
                    palette.text,
                    visible,
                );
            }
            if matches!(band.status, Status::Failed(_))
                && theme::link(
                    ui,
                    gettext(view.locale, "Try again"),
                    theme::regular(BAND_SIZE),
                    palette.link,
                )
                .clicked()
            {
                actions.push(Action::Translation(tr::Action::Translate {
                    chat: chat.clone(),
                    message: message.id.clone(),
                    text: text.to_owned(),
                    target: target.clone(),
                    mode: if band.asked { Mode::Asked } else { Mode::Auto },
                }));
            }
        });
}

/// The band's ground: the bubble's own colour, a shade fainter.
fn faint(palette: &Palette) -> Color32 {
    if palette.dark {
        Color32::from_white_alpha(14)
    } else {
        Color32::from_black_alpha(12)
    }
}

/// Language choices as menu rows, a check beside `current`, then a field
/// for any other language. Returns the one chosen.
fn language_rows(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: crate::i18n::Locale,
    choices: &[String],
    current: Option<&str>,
    id: egui::Id,
) -> Option<String> {
    let mut picked = None;
    for language in choices {
        let checked = current.is_some_and(|current| same_language(current, language));
        if widgets::menu_item(ui, palette, checked.then_some(Icon::Check), language) {
            picked = Some(language.clone());
        }
    }
    if let Some(typed) = other_language(ui, palette, locale, id) {
        picked = Some(typed);
    }
    if picked.is_some() {
        ui.close();
    }
    picked
}

/// [`language_rows`] in a fastframe menu, as the chat menu is drawn.
fn menu_language_rows(
    ui: &mut fastframe_ui::MenuUi<'_>,
    palette: &Palette,
    locale: crate::i18n::Locale,
    choices: &[String],
    current: Option<&str>,
    id: egui::Id,
) -> Option<String> {
    let mut picked = None;
    for language in choices {
        let checked = current.is_some_and(|current| same_language(current, language));
        if crate::ui::menu::item(ui, checked.then_some(Icon::Check), language) {
            picked = Some(language.clone());
        }
    }
    if let Some(typed) = other_language(ui.ui(), palette, locale, id) {
        picked = Some(typed);
    }
    if picked.is_some() {
        ui.close();
    }
    picked
}

/// The field for any other language; the language once Enter is pressed.
fn other_language(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: crate::i18n::Locale,
    id: egui::Id,
) -> Option<String> {
    let mut draft: String = ui.data_mut(|data| data.get_temp(id).unwrap_or_default());
    let field = ui.add(
        egui::TextEdit::singleline(&mut draft)
            .fork_hint(ui, gettext(locale, "Other language…").into_owned())
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .desired_width(ui.available_width()),
    );
    let mut picked = None;
    if field.lost_focus()
        && ui.input(|input| input.key_pressed(egui::Key::Enter))
        && !draft.trim().is_empty()
    {
        picked = Some(draft.trim().to_owned());
        draft.clear();
    }
    ui.data_mut(|data| data.insert_temp(id, draft));
    picked
}

/// The labels of a language submenu, for its width.
fn items<'a>(choices: &'a [String], other: &'a str) -> Vec<&'a str> {
    choices.iter().map(String::as_str).chain([other]).collect()
}

/// The message menu's "Translate", to our language first or any other, and
/// "Hide translation" while a band shows.
pub(super) fn menu(
    ui: &mut egui::Ui,
    view: &View<'_>,
    palette: &Palette,
    message: &Message,
    actions: &mut Vec<Action>,
) {
    let Some(frame) = frame(ui) else {
        return;
    };
    let Some(text) = translatable(&message.content) else {
        return;
    };
    let chat = &view.chat.id;
    let choices = frame.settings.choices(view.locale);
    let other = gettext(view.locale, "Other language…");
    let label = gettext(view.locale, "Translate");
    widgets::submenu(
        ui,
        palette,
        Icon::Languages,
        &label,
        &items(&choices, &other),
        |ui| {
            let current = frame
                .state
                .band(chat, &message.id, text)
                .map(|band| band.target.as_str());
            let id = egui::Id::unique(("translate-to", &message.id));
            if let Some(target) = language_rows(ui, palette, view.locale, &choices, current, id) {
                actions.push(Action::Translation(tr::Action::Translate {
                    chat: chat.clone(),
                    message: message.id.clone(),
                    text: text.to_owned(),
                    target,
                    mode: Mode::Asked,
                }));
            }
        },
    );
    // A chat translated automatically would only bring the band back.
    if frame.auto.is_none()
        && frame.state.has_band(chat, &message.id)
        && widgets::menu_item(
            ui,
            palette,
            Some(Icon::EyeOff),
            &gettext(view.locale, "Hide translation"),
        )
    {
        actions.push(Action::Translation(tr::Action::Hide {
            chat: chat.clone(),
            message: message.id.clone(),
        }));
    }
}

/// The chat menu's "Automatic translation": the contact's language turns it
/// on; once on, our language and a way to turn it off.
pub(crate) fn chat_menu(app: &mut App, ui: &mut fastframe_ui::MenuUi<'_>, chat: &Chat) {
    if !app.settings.translation.enabled {
        return;
    }
    let locale = app.locale;
    let palette = app.palette;
    let current = app
        .account()
        .settings
        .translation_chats
        .get(&chat.id)
        .cloned()
        .unwrap_or_default();
    let ours = mine(&current, &app.settings.translation, locale);
    let choices = app.settings.translation.choices(locale);
    let off = gettext(locale, "Turn off");
    let my_label = gettext(locale, "My language: {language}").replace("{language}", &ours);
    let label = gettext(locale, "Automatic translation");
    let mut chosen = None;
    crate::ui::menu::submenu(ui, Icon::Languages, &label, |ui| {
        if current.on {
            if crate::ui::menu::item(ui, Some(Icon::X), &off) {
                chosen = Some(ChatLanguages {
                    on: false,
                    ..current.clone()
                });
                ui.close();
            }
            crate::ui::menu::submenu(ui, Icon::User, &my_label, |ui| {
                let id = egui::Id::unique(("translation-mine", &chat.id));
                if let Some(language) =
                    menu_language_rows(ui, &palette, locale, &choices, Some(&ours), id)
                {
                    chosen = Some(ChatLanguages {
                        mine: language,
                        ..current.clone()
                    });
                }
            });
            ui.separator();
        }
        ui.label(gettext(locale, "The contact writes in"));
        let id = egui::Id::unique(("translation-contact", &chat.id));
        let contact = current.on.then_some(current.contact.as_str());
        if let Some(language) = menu_language_rows(ui, &palette, locale, &choices, contact, id) {
            // Our language stays the chat's own, if set, else follows
            // Settings.
            chosen = Some(ChatLanguages {
                on: true,
                contact: language,
                mine: current.mine.clone(),
            });
        }
    });
    if let Some(languages) = chosen {
        app.actions.push(Action::Translation(tr::Action::SetChat {
            chat: chat.id.clone(),
            languages,
        }));
    }
}

/// Above the composer: what we typed while its translation is made or
/// waits for approval, or else a line saying the chat translates.
pub(super) fn composer_strip(app: &mut App, ui: &mut egui::Ui, chat: &Chat) {
    let palette = app.palette;
    let locale = app.locale;
    let outgoing = app.translation.held(&chat.id).cloned();
    let Some(outgoing) = outgoing else {
        let Some(languages) = app.auto_translation(&chat.id) else {
            return;
        };
        widgets::raised(ui, &palette, strip_frame(&palette), |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::icon(ui, Icon::Languages, 16.0, palette.accent);
                let said = gettext(
                    locale,
                    "Automatic translation: you write in {mine}, they read {contact}",
                )
                .replace("{mine}", &languages.mine)
                .replace("{contact}", &languages.contact);
                theme::text(ui, said, theme::regular(12.5), palette.secondary);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(
                        ui,
                        Icon::X,
                        16.0,
                        palette.secondary,
                        palette.text,
                        &gettext(locale, "Turn off automatic translation"),
                    )
                    .clicked()
                    {
                        app.actions.push(Action::Translation(tr::Action::SetChat {
                            chat: chat.id.clone(),
                            languages: ChatLanguages {
                                on: false,
                                ..languages.clone()
                            },
                        }));
                    }
                });
            });
        });
        strip_gap(ui);
        return;
    };
    let target = &outgoing.target;
    widgets::raised(ui, &palette, strip_frame(&palette), |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        let (title, color) = match &outgoing.status {
            Status::Pending => (
                gettext(locale, "Translating to {language}…"),
                palette.secondary,
            ),
            Status::Done(Answer::Text(_)) => (
                gettext(locale, "Translation to {language}, not sent yet"),
                palette.accent,
            ),
            Status::Done(Answer::Same) => (
                gettext(locale, "Already in {language}, not sent yet"),
                palette.accent,
            ),
            Status::Failed(_) => (
                gettext(locale, "Translation failed, nothing was sent"),
                palette.danger,
            ),
        };
        ui.horizontal(|ui| {
            theme::icon(ui, Icon::Languages, 16.0, color);
            theme::text(
                ui,
                title.replace("{language}", target),
                theme::semibold(12.5),
                color,
            );
        });
        match &outgoing.status {
            Status::Done(Answer::Text(translated)) => {
                theme::selectable_text(ui, translated, theme::regular(13.5), palette.text);
            }
            Status::Failed(error) => {
                theme::paragraph(
                    ui,
                    error_text(locale, error),
                    theme::regular(12.5),
                    palette.secondary,
                );
            }
            _ => {}
        }
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            let id = || chat.id.clone();
            let send_original = (
                gettext(locale, "Send original"),
                false,
                tr::Action::SendOriginal(id()),
            );
            let edit = (
                gettext(locale, "Edit"),
                false,
                tr::Action::EditOriginal(id()),
            );
            let buttons = match &outgoing.status {
                Status::Pending => vec![
                    send_original,
                    edit,
                    (gettext(locale, "Cancel"), false, tr::Action::Cancel(id())),
                ],
                Status::Done(Answer::Text(_)) => vec![
                    (
                        gettext(locale, "Send translation"),
                        true,
                        tr::Action::SendTranslated(id()),
                    ),
                    send_original,
                    edit,
                ],
                // Sent only on a click: the model may have failed quietly.
                Status::Done(Answer::Same) => vec![
                    (
                        gettext(locale, "Send"),
                        true,
                        tr::Action::SendOriginal(id()),
                    ),
                    edit,
                ],
                Status::Failed(_) => vec![
                    (gettext(locale, "Try again"), true, tr::Action::Retry(id())),
                    send_original,
                    edit,
                ],
            };
            for (label, primary, action) in buttons {
                if theme::pill_button(ui, &palette, &label, primary).clicked() {
                    pick = Some(action);
                }
            }
        });
        if let Some(action) = pick {
            app.actions.push(Action::Translation(action));
        }
    });
    strip_gap(ui);
}

/// In the poll dialog of a chat that translates: polls go out as written.
pub(crate) fn poll_note(app: &App, ui: &mut egui::Ui, chat: &str) {
    if app.auto_translation(chat).is_none() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        theme::icon(ui, Icon::Languages, 14.0, app.palette.secondary);
        theme::paragraph(
            ui,
            gettext(
                app.locale,
                "Polls are sent as written: automatic translation does not translate them.",
            ),
            theme::regular(12.5),
            app.palette.secondary,
        );
    });
    ui.add_space(6.0);
}
