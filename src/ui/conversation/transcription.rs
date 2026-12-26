//! Parlo (fork): a voice message's transcription, in a band inside its
//! bubble under the player ([`crate::transcribe`]).
//!
//! The band has the shape of the message-history band (`feat/message-history`,
//! duplicated here so the two features stay independent): a rounded strip in
//! a smaller type, with a small semibold title over the text. Its ground is a
//! tint of the theme's link colour rather than that band's neutral shade, so
//! a transcript is never taken for a deleted or edited original. It shows the
//! transcript, a spinner while one is under way, or why it failed with a way
//! to try again. The text is plain content: it is never read as a command.

use std::sync::Arc;

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Sense};

use super::{BODY_SIZE, View, markup, theme, widgets};
use crate::app::App;
use crate::model::{Action, Content, Message};
use crate::theme::{Icon, Palette};
use crate::transcribe::i18n::gettext;
use crate::transcribe::{Band, Transcripts};

/// The size of the band's text: a step under the message's own.
const BAND_SIZE: f32 = BODY_SIZE - 2.0;

/// What the bubbles and menus of a frame need of remote transcription.
#[derive(Clone)]
struct Offered {
    /// Whether a provider is configured.
    enabled: bool,
    /// The chat's transcriptions; none for a row outside a chat.
    transcripts: Arc<Transcripts>,
}

fn slot() -> egui::Id {
    egui::Id::unique("parlo-transcription")
}

/// Hands transcription to the bubbles and menus drawn next. It goes through
/// egui's memory rather than fields of upstream's [`View`], which upstream
/// builds in more and more places.
pub(super) fn offer(ui: &egui::Ui, app: &App, transcripts: Transcripts) {
    let offered = Offered {
        enabled: crate::transcribe::chosen(&app.settings),
        transcripts: Arc::new(transcripts),
    };
    ui.data_mut(|data| data.insert_temp(slot(), offered));
}

fn offered(ui: &egui::Ui) -> Option<Offered> {
    ui.data(|data| data.get_temp(slot()))
}

/// The transcript a voice message copies as its row's body, so a selection
/// crossing it still gets the per-message headers.
pub(super) fn copied(ui: &egui::Ui, message: &Message) -> String {
    offered(ui)
        .and_then(|offered| offered.transcripts.get(&message.id).cloned())
        .unwrap_or_default()
}

/// The menu's "Transcribe", for a voice message while a provider is set.
pub(super) fn menu_item(
    ui: &mut egui::Ui,
    palette: &Palette,
    message: &Message,
    actions: &mut Vec<Action>,
) {
    if matches!(message.content, Content::Audio { .. })
        && offered(ui).is_some_and(|offered| offered.enabled)
        && widgets::menu_item(ui, palette, Some(Icon::Captions), "Transcribe")
    {
        actions.push(Action::Transcribe {
            chat: message.chat.clone(),
            message: message.id.clone(),
        });
    }
}

/// The band under a voice message's player, when it has a transcription
/// done, under way or failed.
pub(super) fn band(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let Some(offered) = offered(ui) else {
        return;
    };
    let Some(state) = offered.transcripts.band(&message.id) else {
        return;
    };
    let palette = view.palette;
    ui.add_space(4.0);
    let shown = Frame::new()
        .fill(ground(&palette))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            // The full width of the bubble, and read from the left even in
            // an own bubble, whose rows lay out from the right.
            let inner = (width - 16.0).max(40.0);
            ui.set_width(inner);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                contents(ui, view, message, state, inner, actions);
            });
        });
    #[cfg(all(test, feature = "demo"))]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            super::bubble_id(&view.chat.id, &message.id).with("transcription"),
            shown.response.rect,
        );
    });
    #[cfg(not(all(test, feature = "demo")))]
    let _ = shown;
}

/// The band's title, then the transcript, the spinner or the failure.
fn contents(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    state: Band<'_>,
    inner: f32,
    actions: &mut Vec<Action>,
) {
    let palette = view.palette;
    theme::text(
        ui,
        gettext(view.locale, "Transcription"),
        theme::semibold(BAND_SIZE - 1.0),
        title(&palette),
    );
    match state {
        Band::Text(text) => body(ui, &palette, text, inner),
        Band::Pending => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                theme::spinner(ui, BAND_SIZE, title(&palette));
                theme::text(
                    ui,
                    gettext(view.locale, "Transcribing…"),
                    theme::regular(BAND_SIZE),
                    palette.secondary,
                );
            });
        }
        Band::Failed(error) => {
            // Parlo (fork, #125): a provider's problem in the reader's language.
            let error = crate::transcribe::i18n::error_text(view.locale, error);
            theme::paragraph(ui, error, theme::regular(BAND_SIZE), palette.danger);
            let again = theme::link(
                ui,
                gettext(view.locale, "Try again"),
                theme::regular(BAND_SIZE),
                palette.link,
            );
            if again.clicked() {
                actions.push(Action::Transcribe {
                    chat: view.chat.id.clone(),
                    message: message.id.clone(),
                });
            }
        }
    }
}

/// Selectable transcript text in the band's type.
fn body(ui: &mut egui::Ui, palette: &Palette, text: &str, width: f32) {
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

/// The band's ground: the theme's link colour, faint enough that the
/// message's own text colour stays legible on it in either bubble. The
/// message-history band uses a neutral shade; the tint keeps the two apart.
pub(super) fn ground(palette: &Palette) -> Color32 {
    let alpha = if palette.dark { 0.16 } else { 0.10 };
    palette.link.gamma_multiply(alpha)
}

/// The band's title colour: the link colour, which the ground is a tint of.
fn title(palette: &Palette) -> Color32 {
    palette.link
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ground is a translucent tint of the link colour, not the
    /// message-history band's neutral white or black.
    #[test]
    fn the_ground_is_a_faint_tint_of_the_link_colour() {
        for palette in [Palette::dark(), Palette::light()] {
            let ground = ground(&palette);
            assert!(ground.a() > 0 && ground.a() < 64, "{ground:?}");
            let [r, g, b, _] = ground.to_srgba_unmultiplied();
            assert!(!(r == g && g == b), "tinted, not grey: {ground:?}");
        }
    }

    /// The band is drawn inside the voice message's bubble, under its time,
    /// in each state, in our own bubbles and others' (#56).
    #[cfg(feature = "demo")]
    #[test]
    fn the_band_sits_inside_the_bubble_under_the_player() {
        use super::super::{bubble_id, footer_id};

        let root = tempfile::Builder::new()
            .prefix("zapfast-transcription-")
            .tempdir()
            .unwrap();
        let (mut app, _events) = crate::app::App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        crate::demo::populate(&mut app);
        let ctx = egui::Context::default();
        app.attach(&ctx);
        crate::demo::apply_flags(&mut app, Some("voice"));
        let chat = app
            .conversations
            .iter()
            .find(|(_, conversation)| conversation.message("ada-voice").is_some())
            .map(|(chat, _)| chat.clone())
            .expect("the sample chat with voice messages");
        let chat = chat.as_str();
        for state in ["text", "pending", "failed"] {
            let transcripts = &mut app.conversations.get_mut(chat).unwrap().transcripts;
            *transcripts = Default::default();
            for id in ["ada-voice", "you-voice"] {
                match state {
                    "text" => transcripts.insert(id.into(), "The engine weaves patterns.".into()),
                    "pending" => transcripts.start(id.into()),
                    _ => transcripts.fail(id.into(), "Timed out".into()),
                }
            }
            for _ in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1180.0, 1400.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let ctx = ui.ctx().clone();
                        app.background_frame(&ctx);
                        app.frame_ui(ui);
                    },
                );
                output.textures_delta.clear();
            }
            let rect = |id: egui::Id| ctx.data(|data| data.get_temp::<egui::Rect>(id));
            for id in ["ada-voice", "you-voice"] {
                let bubble = rect(bubble_id(chat, id).with("rect")).expect("the bubble");
                let footer = rect(footer_id(chat, id)).expect("the time");
                let band = rect(bubble_id(chat, id).with("transcription")).expect("the band");
                assert!(
                    bubble.contains_rect(band),
                    "{state} {id}: the band is inside the bubble ({band:?} in {bubble:?})"
                );
                assert!(
                    band.top() >= footer.bottom(),
                    "{state} {id}: the band is under the player's line ({band:?}, {footer:?})"
                );
            }
        }
    }
}
