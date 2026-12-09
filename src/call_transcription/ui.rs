//! What call transcription draws: the band under a call's entry in the chat
//! and under its row on the Calls page, the recording banner on the call
//! screen, the chat menu's "Recorded calls" and the list it opens.
//!
//! The bands say where a transcript stands and offer to open it in the
//! system's own app; the text itself stays in its file (only a short preview
//! is shown), and the list of a chat's calls plays, saves and opens them.

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, Stroke, Vec2, pos2, vec2};

use super::i18n::tr;
use super::store::Listed;
use super::window::{Records, preview, record_for};
use super::{Action as Feature, Record, Recording, State};
use crate::app::App;
use crate::app::call_transcription::{player_key, records};
use crate::calls::CallUpdate;
use crate::i18n::Locale;
use crate::model::{Action, Chat, Message};
use crate::theme::{self, Icon, Palette};

/// The bands' text: a step under a message's.
const BAND_SIZE: f32 = 12.5;
/// How much of a transcript a band previews.
const PREVIEW_CHARS: usize = 140;

/// The worker's own failures, which the band words in the reader's language,
/// as it does Settings > Providers' (a removed provider, a missing key, a key
/// for another endpoint, a locked keyring); a provider's or the system's stay
/// as they came.
const KNOWN_ERRORS: [&str; 3] = [
    super::provider::NO_PROVIDER,
    "Nothing was recorded",
    "The recording is no longer in its folder",
];

fn error_text(locale: Locale, error: &str) -> String {
    KNOWN_ERRORS
        .iter()
        .find(|known| **known == error)
        .map_or_else(
            || crate::llm_providers::i18n::error_text(locale, error),
            |known| tr(locale, known).into_owned(),
        )
}

fn feature(action: Feature) -> Action {
    Action::CallTranscription(action)
}

/// The band's ground: a faint tint of the theme's link colour.
fn ground(palette: &Palette) -> Color32 {
    palette
        .link
        .gamma_multiply(if palette.dark { 0.16 } else { 0.10 })
}

/// The band under a call's entry in a chat, when the call was recorded.
pub fn band(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: Locale,
    message: &Message,
    width: f32,
    actions: &mut Vec<Action>,
) {
    let records = records(ui.ctx());
    let transcribes = crate::app::call_transcription::transcribes(ui.ctx());
    let Some(record) = record_for(&records, message).filter(|record| shows(record, transcribes))
    else {
        return;
    };
    ui.add_space(4.0);
    Frame::new()
        .fill(ground(palette))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            let inner = (width - 16.0).max(60.0);
            ui.set_width(inner);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                contents(ui, palette, locale, record, transcribes, actions);
            });
        });
}

/// Whether a call's record earns a band: a recording only (transcription
/// off) has nothing to show but the "Recorded calls" list.
fn shows(record: &Record, transcribes: bool) -> bool {
    transcribes || record.state != State::Recorded
}

/// The band's title, then where the transcript stands.
fn contents(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: Locale,
    record: &Record,
    transcribes: bool,
    actions: &mut Vec<Action>,
) {
    let again = |ui: &mut egui::Ui, label: &'static str, actions: &mut Vec<Action>| {
        if transcribes
            && theme::link(
                ui,
                tr(locale, label),
                theme::medium(BAND_SIZE),
                palette.link,
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            actions.push(feature(Feature::Retry {
                chat: record.chat.clone(),
                call_id: record.call_id.clone(),
            }));
        }
    };
    theme::text(
        ui,
        tr(locale, "Call transcript"),
        theme::semibold(BAND_SIZE - 1.0),
        palette.link,
    );
    match record.state {
        State::Recording | State::Transcribing => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                theme::spinner(ui, BAND_SIZE, palette.link);
                theme::text(
                    ui,
                    tr(locale, "Transcribing…"),
                    theme::regular(BAND_SIZE),
                    palette.secondary,
                );
            });
        }
        State::Done => {
            let text = record.text.as_deref().unwrap_or_default();
            let shown = if text.trim().is_empty() {
                tr(locale, "Nobody was heard on the recording.").into_owned()
            } else {
                preview(text, PREVIEW_CHARS)
            };
            theme::paragraph(ui, shown, theme::regular(BAND_SIZE), palette.text);
            if theme::link(
                ui,
                tr(locale, "Open transcript"),
                theme::medium(BAND_SIZE),
                palette.link,
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            {
                actions.push(Action::OpenFile(record.transcript()));
            }
        }
        State::Failed => {
            let reason = match record.error.as_deref() {
                Some(error) => error_text(locale, error),
                None => tr(locale, "The transcription failed.").into_owned(),
            };
            theme::paragraph(ui, reason, theme::regular(BAND_SIZE), palette.danger);
            again(ui, "Try again", actions);
        }
        // Recorded while transcription was off; it can be sent now.
        State::Recorded => {
            theme::text(
                ui,
                tr(locale, "Not transcribed"),
                theme::regular(BAND_SIZE),
                palette.secondary,
            );
            again(ui, "Transcribe", actions);
        }
    }
}

/// The band under a row of the Calls page, for the first of its calls that
/// was recorded.
pub fn calls_row(app: &App, ui: &mut egui::Ui, row: &[Message], actions: &mut Vec<Action>) {
    let records = records(ui.ctx());
    let transcribes = crate::app::call_transcription::transcribes(ui.ctx());
    let Some(record) = row
        .iter()
        .find_map(|message| record_for(&records, message))
        .filter(|record| shows(record, transcribes))
    else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.add_space(76.0);
        let inner = (width - 76.0 - 16.0).max(60.0);
        ui.vertical(|ui| {
            ui.set_width(inner);
            Frame::new()
                .fill(ground(&palette))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(inner - 16.0);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        contents(ui, &palette, locale, record, transcribes, actions);
                    });
                });
            ui.add_space(6.0);
        });
    });
}

/// Whether a chat has any recorded call this window knows of.
fn has_records(records: &Records, chat: &str) -> bool {
    records.get(chat).is_some_and(|calls| !calls.is_empty())
}

/// The chat menu's "Recorded calls", while recording is on or the chat has
/// recorded calls.
pub fn chat_menu(app: &mut App, ui: &mut fastframe_ui::MenuUi<'_>, chat: &Chat) {
    let records = app.call_transcription.records(&app.account().id);
    if !app.settings.call_transcription.enabled && !has_records(&records, &chat.id) {
        return;
    }
    if crate::ui::menu::item(ui, Some(Icon::Mic), &tr(app.locale, "Recorded calls")) {
        app.actions
            .push(feature(Feature::ShowRecorded(chat.id.clone())));
    }
}

/// The recording banner at the top of the call screen, with its pause.
pub fn banner(ui: &mut egui::Ui, app: &mut App, call: &CallUpdate, area: Rect) {
    let Some((_, state)) = app.call_transcription.recording_of(call.generation) else {
        return;
    };
    if state == Recording::Stopped || !call.phase.is_live() {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let paused = state == Recording::Paused;
    let label = if paused {
        tr(locale, "Recording paused")
    } else {
        tr(locale, "Recording for transcription")
    };
    let button = if paused {
        tr(locale, "Resume")
    } else {
        tr(locale, "Pause")
    };
    let width = 360.0_f32.min(area.width());
    let rect = Rect::from_min_size(
        pos2(area.center().x - width / 2.0, area.top() + 44.0),
        vec2(width, 34.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            Frame::new()
                .fill(palette.overlay)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(17))
                .inner_margin(Margin::symmetric(12, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (dot, _) =
                            ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                        let color = if paused {
                            palette.secondary
                        } else {
                            palette.danger
                        };
                        ui.painter().circle_filled(dot.center(), 5.0, color);
                        theme::text(ui, label.as_ref(), theme::medium(13.0), palette.text);
                        let icon = if paused { Icon::Play } else { Icon::Pause };
                        if theme::soft_button(ui, &palette, Some(icon), &button, false).clicked() {
                            app.actions.push(feature(Feature::Pause(!paused)));
                        }
                    });
                });
        });
    });
}

/// "Recording" in the strip a call keeps while the reader is elsewhere.
pub fn strip_badge(ui: &mut egui::Ui, app: &App, call: &CallUpdate) {
    if app
        .call_transcription
        .recording_of(call.generation)
        .map(|(_, state)| state)
        != Some(Recording::Running)
    {
        return;
    }
    let palette = app.palette;
    theme::text(
        ui,
        format!("● {}", tr(app.locale, "Recording")),
        theme::semibold(12.5),
        palette.on_accent,
    );
}

/// The "Recorded calls" list of a chat, while it is open.
pub fn recorded_calls(app: &mut App, ctx: &egui::Context) {
    let Some(listing) = app.call_transcription.listing.clone() else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(22))
        .shadow(palette.modal_shadow());
    let response = egui::Modal::new(egui::Id::unique("call-transcription-recorded"))
        .frame(frame)
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            ui.set_width(460.0_f32.min((ui.ctx().content_rect().width() - 48.0).max(200.0)));
            ui.horizontal(|ui| {
                theme::text(
                    ui,
                    tr(locale, "Recorded calls"),
                    theme::bold(17.0),
                    palette.text,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        &crate::i18n::gettext(locale, "Close"),
                    )
                    .clicked()
                    {
                        app.actions.push(feature(Feature::CloseRecorded));
                    }
                });
            });
            theme::text(ui, &listing.title, theme::regular(13.0), palette.secondary);
            ui.add_space(10.0);
            match &listing.calls {
                None => {
                    ui.horizontal(|ui| {
                        theme::spinner(ui, 14.0, palette.secondary);
                        theme::text(
                            ui,
                            crate::i18n::gettext(locale, "Loading…"),
                            theme::regular(13.0),
                            palette.secondary,
                        );
                    });
                }
                Some(calls) if calls.is_empty() => {
                    theme::paragraph(
                        ui,
                        tr(locale, "No recorded calls with this chat yet."),
                        theme::regular(13.0),
                        palette.secondary,
                    );
                }
                Some(calls) => {
                    // The dialog's area starts from the size it had last
                    // frame, an empty list's too (#67): with only the
                    // default minimum, the list would stay that short and
                    // scroll. It grows with its calls up to the cap.
                    let height = ui.ctx().content_rect().height() * 0.6;
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .min_scrolled_height(height)
                        .show(ui, |ui| {
                            for call in calls {
                                recorded_row(ui, app, &palette, locale, call);
                            }
                        });
                }
            }
        });
    if response.should_close() {
        app.actions.push(feature(Feature::CloseRecorded));
    }
}

fn recorded_row(
    ui: &mut egui::Ui,
    app: &mut App,
    palette: &Palette,
    locale: Locale,
    call: &Listed,
) {
    let meta = &call.meta;
    Frame::new()
        .fill(theme::blend(palette.panel, palette.surface, 0.5))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let icon = if meta.from_me {
                    Icon::PhoneOutgoing
                } else {
                    Icon::PhoneIncoming
                };
                theme::icon(ui, icon, 16.0, palette.accent);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    theme::text(
                        ui,
                        crate::util::moment_stamp(locale, meta.began),
                        theme::medium(13.5),
                        palette.text,
                    );
                    let mut detail = match meta.duration {
                        Some(seconds) => crate::util::call_length(locale, seconds),
                        None => String::new(),
                    };
                    let state = match meta.state {
                        State::Done if call.has_transcript => None,
                        State::Done | State::Recorded => Some(tr(locale, "No transcript")),
                        State::Recording | State::Transcribing => Some(tr(locale, "Transcribing…")),
                        State::Failed => Some(tr(locale, "The transcription failed.")),
                    };
                    if let Some(state) = state {
                        if !detail.is_empty() {
                            detail.push_str(" · ");
                        }
                        detail.push_str(&state);
                    }
                    theme::text(ui, detail, theme::regular(12.0), palette.secondary);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if call.has_transcript
                        && theme::icon_button(
                            ui,
                            Icon::FileText,
                            18.0,
                            palette.secondary,
                            palette.text,
                            &tr(locale, "Open transcript"),
                        )
                        .clicked()
                    {
                        app.actions
                            .push(Action::OpenFile(call.files.transcript.clone()));
                    }
                    if !call.has_audio {
                        return;
                    }
                    if theme::icon_button(
                        ui,
                        Icon::Download,
                        18.0,
                        palette.secondary,
                        palette.text,
                        &tr(locale, "Save a copy"),
                    )
                    .clicked()
                    {
                        app.actions
                            .push(feature(Feature::SaveCopy(call.files.audio.clone())));
                    }
                    let key = player_key(&call.files.audio);
                    let playing =
                        app.player.current() == Some(key.as_str()) && app.player.is_playing();
                    let (icon, tip) = if playing {
                        (Icon::Pause, tr(locale, "Pause"))
                    } else {
                        (Icon::Play, tr(locale, "Play"))
                    };
                    if theme::icon_button(ui, icon, 18.0, palette.accent, palette.text, &tip)
                        .clicked()
                    {
                        app.actions
                            .push(feature(Feature::Play(call.files.audio.clone())));
                    }
                });
            });
        });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(state: State) -> Record {
        Record {
            chat: "1@s.whatsapp.net".into(),
            call_id: "A".into(),
            began: 1,
            from_me: true,
            state,
            text: None,
            error: None,
            audio: "a.ogg".into(),
        }
    }

    #[test]
    fn a_recording_alone_has_a_band_only_once_it_can_be_transcribed() {
        assert!(!shows(&record(State::Recorded), false));
        assert!(shows(&record(State::Recorded), true));
        for state in [State::Transcribing, State::Done, State::Failed] {
            assert!(shows(&record(state), false));
        }
    }

    /// The "Recorded calls" list of `calls` for `chat`, laid out for a few
    /// frames in a 1180 x 780 window, and the height of its dialog.
    fn recorded_height(app: &mut App, ctx: &egui::Context, chat: &str, calls: usize) -> f32 {
        let call = |n: usize| {
            let id = format!("call-{n}");
            let mut meta = super::super::store::Meta::new(chat, &id, 1_700_000_000, true);
            meta.duration = Some(60);
            meta.state = State::Done;
            Listed {
                files: super::super::store::CallFiles::at(&std::path::PathBuf::from(&id)),
                meta,
                has_audio: true,
                has_transcript: true,
            }
        };
        app.call_transcription.listing = Some(super::super::window::Listing {
            account: crate::model::AccountId("1".into()),
            chat: chat.into(),
            title: chat.into(),
            calls: Some((0..calls).map(call).collect()),
        });
        for _ in 0..4 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1180.0, 780.0))),
                    ..Default::default()
                },
                |ui| recorded_calls(app, ui.ctx()),
            );
            output.textures_delta.clear();
        }
        ctx.memory(|memory| memory.area_rect(egui::Id::unique("call-transcription-recorded")))
            .expect("the dialog is shown")
            .height()
    }

    /// The list grows with its calls up to its cap, whatever list was open
    /// before it (#67: it kept the size of the first one and scrolled).
    #[test]
    fn the_recorded_calls_list_grows_with_its_calls() {
        let fresh = || {
            let root = tempfile::tempdir().unwrap();
            let (mut app, _events) = App::headless(
                crate::paths::AppDirs::under(root.path()),
                crate::settings::Settings::default(),
            );
            let ctx = egui::Context::default();
            app.attach(&ctx);
            (root, app, ctx)
        };
        for calls in [2, 30] {
            let (_root, mut app, ctx) = fresh();
            let alone = recorded_height(&mut app, &ctx, "b@s.whatsapp.net", calls);
            let (_root, mut app, ctx) = fresh();
            let empty = recorded_height(&mut app, &ctx, "a@s.whatsapp.net", 0);
            let after = recorded_height(&mut app, &ctx, "b@s.whatsapp.net", calls);
            assert!(after > empty + 60.0, "{calls} calls: {after} after {empty}");
            assert!(
                (after - alone).abs() < 1.0,
                "{calls} calls: {after}, {alone} alone"
            );
        }
        // Thirty calls stop at the cap, 60% of the window, and scroll.
        let (_root, mut app, ctx) = fresh();
        let many = recorded_height(&mut app, &ctx, "b@s.whatsapp.net", 30);
        assert!(many > 780.0 * 0.6 && many < 780.0 * 0.6 + 150.0, "{many}");
    }
}
