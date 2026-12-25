//! Parlo (fork): a message's kept earlier versions in the conversation
//! ([`crate::message_history`]).
//!
//! The bubble's menu offers "Show original message" when a message has a
//! kept version; chosen, a band under the bubble's content shows it, in a
//! smaller type on a fainter ground: a deleted message's original as it was
//! (text, or the media it had downloaded, which plays and opens as in any
//! bubble), an edited one's word diff with the version before. With more
//! than one version, "See all versions" opens a dialog listing each with
//! its diff. The original is local: nothing in the band replies, reacts,
//! forwards or sends a receipt.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, Frame, Margin, Sense, Stroke};

use super::{BODY_SIZE, View, content, markup, theme, widgets};
use crate::app::App;
use crate::i18n::gettext;
use crate::message_history::{Piece, Revision, RevisionKind, Store, text_of, word_diff};
use crate::model::{Action, Content, Dialog, Message};
use crate::theme::{Icon, Palette};

/// The size of the band's text: a step under the message's own.
const BAND_SIZE: f32 = BODY_SIZE - 2.0;

/// The id prefix of the stand-in message a deleted original is drawn as.
/// The app finds no message under it, so its players play and its files
/// open, while nothing that needs a real message (a reply, a receipt, a
/// download) can start from it.
const ORIGINAL_ID_PREFIX: &str = "parlo-original:";

/// Where [`offer`] leaves the versions for the frame's bubbles and menus.
fn offered() -> egui::Id {
    egui::Id::unique("parlo-message-history")
}

/// Hands the account's versions to the bubbles and menus drawn next. They go
/// through egui's memory rather than a field of upstream's [`View`], which
/// upstream builds in more and more places.
pub(super) fn offer(ui: &egui::Ui, app: &App) {
    let history = app.message_history.clone();
    ui.data_mut(|data| data.insert_temp(offered(), history));
}

fn store(ui: &egui::Ui) -> Option<Store> {
    ui.data(|data| data.get_temp(offered()))
}

/// The menu entry that opens or closes the band, for a message with a kept
/// version.
pub(super) fn menu_item(
    ui: &mut egui::Ui,
    view: &View<'_>,
    palette: &Palette,
    message: &Message,
    actions: &mut Vec<Action>,
) {
    let Some(history) = store(ui) else {
        return;
    };
    if history.of(&view.chat.id, &message.id).is_none() {
        return;
    }
    let shown = history.is_shown(&view.chat.id, &message.id);
    let (icon, label) = if shown {
        (Icon::EyeOff, "Hide original message")
    } else {
        (Icon::Eye, "Show original message")
    };
    if widgets::menu_item(ui, palette, Some(icon), &gettext(view.locale, label)) {
        actions.push(Action::ToggleMessageOriginal {
            chat: view.chat.id.clone(),
            message: message.id.clone(),
        });
    }
}

/// The band under a bubble's content, when its original is open.
pub(super) fn band(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let Some(history) = store(ui) else {
        return;
    };
    if !history.is_shown(&view.chat.id, &message.id) {
        return;
    }
    let Some(revisions) = history.of(&view.chat.id, &message.id) else {
        return;
    };
    let Some(last) = revisions.last() else {
        return;
    };
    let palette = view.palette;
    ui.add_space(4.0);
    Frame::new()
        .fill(faint(&palette))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            let inner = (width - 16.0).max(40.0);
            ui.set_max_width(inner);
            ui.spacing_mut().item_spacing.y = 4.0;
            let label = match last.kind {
                RevisionKind::Deleted => gettext(view.locale, "Original"),
                RevisionKind::Edited => gettext(view.locale, "Previous version"),
            };
            theme::text(
                ui,
                format!(
                    "{label} · {}",
                    crate::util::moment_stamp(view.locale, last.at)
                ),
                theme::semibold(BAND_SIZE - 1.0),
                palette.secondary,
            );
            match last.kind {
                RevisionKind::Deleted => original(ui, view, message, last, inner, actions),
                RevisionKind::Edited => {
                    let before = text_of(&last.content).unwrap_or_default();
                    let now = text_of(&message.content).unwrap_or_default();
                    diff(ui, &palette, &word_diff(before, now), inner);
                }
            }
            if revisions.len() > 1 {
                let link = theme::link(
                    ui,
                    gettext(view.locale, "See all versions"),
                    theme::regular(BAND_SIZE),
                    palette.link,
                );
                if link.clicked() {
                    actions.push(Action::ShowDialog(Dialog::MessageVersions {
                        chat: view.chat.id.clone(),
                        message: message.id.clone(),
                    }));
                }
            }
        });
}

/// A deleted message's original: its text, or its media as the bubble drew
/// it when the file was downloaded, else what the media was.
fn original(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    revision: &Revision,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let palette = view.palette;
    let caption = text_of(&revision.content).filter(|text| !text.is_empty());
    match revision.content.media() {
        Some(media) if media.path.as_deref().is_some_and(std::path::Path::is_file) => {
            let stand_in = Message {
                id: format!("{ORIGINAL_ID_PREFIX}{}:{}", message.id, revision.number),
                content: without_caption(&revision.content),
                quoted: None,
                reactions: Vec::new(),
                edited: false,
                forwarded: false,
                mentions: Vec::new(),
                thumbnail: revision.thumbnail.clone(),
                ..message.clone()
            };
            // Drawn as an ordinary bubble's content, but kept out of copies
            // and selections, which belong to real messages.
            let band_view = View {
                copy_rows: None,
                selecting: false,
                download_progress: None,
                ..*view
            };
            content(ui, &band_view, &stand_in, width, 0.0, actions);
        }
        Some(media) => {
            let what = revision.content.summary_in(view.locale);
            let mut line = format!(
                "{what} · {}",
                gettext(view.locale, "Media was not downloaded")
            );
            if let Content::Document { file_name, .. } = &revision.content
                && !file_name.is_empty()
            {
                line.push_str(&format!(" · {file_name}"));
            }
            if media.size > 0 {
                line.push_str(&format!(" · {}", crate::util::bytes(media.size)));
            }
            theme::paragraph(ui, line, theme::regular(BAND_SIZE), palette.secondary);
        }
        None if caption.is_none() => {
            let what = revision.content.summary_in(view.locale);
            body(ui, view, &what, width);
            return;
        }
        None => {}
    }
    if let Some(caption) = caption {
        body(ui, view, caption, width);
    }
}

/// The content without its caption, which the band shows itself.
fn without_caption(content: &Content) -> Content {
    let mut content = content.clone();
    match &mut content {
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. } => *caption = None,
        _ => {}
    }
    content
}

/// Selectable text in the band's type.
fn body(ui: &mut egui::Ui, view: &View<'_>, text: &str, width: f32) {
    let palette = view.palette;
    let style = markup::Style {
        size: BAND_SIZE,
        color: palette.text,
        secondary: palette.secondary,
        link: palette.link,
        mention: palette.accent,
    };
    let laid = markup::layout(ui, text, &[], &style, width);
    let (rect, response) = ui.allocate_exact_size(laid.galley.size(), Sense::CLICK | Sense::DRAG);
    if ui.is_rect_visible(rect) {
        markup::paint_selectable(ui, &laid, &response, rect.min, palette.text, true);
    }
}

/// The band's ground: the bubble's own colour, a shade fainter.
fn faint(palette: &Palette) -> Color32 {
    if palette.dark {
        Color32::from_white_alpha(14)
    } else {
        Color32::from_black_alpha(12)
    }
}

/// What came in, in green.
fn added_color(palette: &Palette) -> Color32 {
    if palette.dark {
        Color32::from_rgb(0x6c, 0xd9, 0x8a)
    } else {
        Color32::from_rgb(0x1a, 0x7f, 0x37)
    }
}

/// Paints a word diff: what left struck through in red, what came in green.
pub(crate) fn diff(ui: &mut egui::Ui, palette: &Palette, pieces: &[Piece], width: f32) {
    let font = theme::regular(BAND_SIZE);
    let mut job = LayoutJob::default();
    job.wrap.max_width = width.max(1.0);
    let red = palette.danger;
    let green = added_color(palette);
    for piece in pieces {
        let (text, format) = match piece {
            Piece::Same(text) => (text, TextFormat::simple(font.clone(), palette.text)),
            Piece::Removed(text) => (
                text,
                TextFormat {
                    font_id: font.clone(),
                    color: red,
                    background: red.gamma_multiply(0.12),
                    strikethrough: Stroke::new(1.0, red),
                    ..Default::default()
                },
            ),
            Piece::Added(text) => (
                text,
                TextFormat {
                    font_id: font.clone(),
                    color: green,
                    background: green.gamma_multiply(0.14),
                    ..Default::default()
                },
            ),
        };
        job.append(text, 0.0, format);
    }
    if job.text.is_empty() {
        return;
    }
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::CLICK | Sense::DRAG);
    if ui.is_rect_visible(rect) {
        egui::text_selection::LabelSelectionState::label_text_selection(
            ui,
            &response,
            rect.min,
            galley,
            palette.text,
            Stroke::NONE,
        );
    }
}

/// The "See all versions" dialog: every kept version, oldest first, each
/// with its diff from the one before, then the message as it is now.
pub(crate) fn versions_dialog(app: &mut App, ui: &mut egui::Ui, chat: &str, message: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let current = app
        .conversations
        .get(chat)
        .and_then(|conversation| conversation.message(message))
        .map(|row| row.content.clone());
    let Some(revisions) = app.message_history.of(chat, message).map(<[_]>::to_vec) else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    ui.horizontal(|ui| {
        theme::text(
            ui,
            gettext(locale, "Message versions"),
            theme::semibold(18.0),
            palette.text,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                18.0,
                palette.secondary,
                palette.text,
                &gettext(locale, "Close"),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    let width = ui.available_width();
    let max_height = (ui.ctx().content_rect().height() * 0.6).max(160.0);
    egui::ScrollArea::vertical()
        .id_salt(("message-versions", chat, message))
        .max_height(max_height)
        .show(ui, |ui| {
            let mut before: Option<&str> = None;
            for revision in &revisions {
                let text = text_of(&revision.content).unwrap_or_default();
                let title = if revision.number == 1 {
                    gettext(locale, "Version {number} (first kept)")
                } else {
                    gettext(locale, "Version {number}")
                }
                .replace("{number}", &revision.number.to_string());
                entry(ui, &palette, &title, None, |ui| match before {
                    Some(before) => diff(ui, &palette, &word_diff(before, text), width),
                    None if text.is_empty() => {
                        theme::paragraph(
                            ui,
                            revision.content.summary_in(locale),
                            theme::regular(BAND_SIZE),
                            palette.secondary,
                        );
                    }
                    None => diff(ui, &palette, &[Piece::Same(text.to_owned())], width),
                });
                let change = match revision.kind {
                    RevisionKind::Edited => gettext(locale, "Edited {time}"),
                    RevisionKind::Deleted => gettext(locale, "Deleted {time}"),
                }
                .replace("{time}", &crate::util::moment_stamp(locale, revision.at));
                theme::text(
                    ui,
                    change,
                    theme::regular(BAND_SIZE - 1.0),
                    palette.secondary,
                );
                before = Some(text);
            }
            if let Some(current) = current.filter(|content| !matches!(content, Content::Revoked)) {
                let now = text_of(&current).unwrap_or_default();
                let title = gettext(locale, "Current version");
                entry(ui, &palette, &title, Some(palette.accent), |ui| {
                    diff(
                        ui,
                        &palette,
                        &word_diff(before.unwrap_or_default(), now),
                        width,
                    );
                });
            }
        });
}

/// One titled version in the dialog.
fn entry(
    ui: &mut egui::Ui,
    palette: &Palette,
    title: &str,
    accent: Option<Color32>,
    draw: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(6.0);
    theme::text(
        ui,
        title,
        theme::semibold(13.0),
        accent.unwrap_or(palette.text),
    );
    Frame::new()
        .fill(faint(palette))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            draw(ui);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_shows_no_caption_of_its_own() {
        let image = Content::Image {
            caption: Some("hi".into()),
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 0,
                width: None,
                height: None,
                album: None,
                path: None,
                state: Default::default(),
            },
            motion: None,
        };
        assert!(text_of(&without_caption(&image)).is_none());
        assert_eq!(text_of(&image), Some("hi"));
    }
}
