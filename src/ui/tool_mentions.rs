//! External tools asked by mention (`crate::tool_mentions`): the local
//! bubbles in the transcript, the message box's warning and mark, the Tools
//! section of the `@` list, the chat menus' submenu of tools, and the
//! Settings rows.

use egui::{Align, Color32, Frame, Layout, Margin, RichText, Stroke, pos2, vec2};

use crate::app::App;
use crate::external_tools::i18n::tr;
use crate::model::{Action, Chat};
use crate::theme::{self, Icon, Palette};
use crate::tool_mentions::{
    Note, NoteKind, QueryState, ToolAction, answers, askable, state_label, tool_key,
};

/// What one local bubble takes in the transcript before it is measured.
pub(super) const NOTE_HEIGHT: f32 = 96.0;
/// The label of the chat menus' submenu of tools.
pub(super) const ALLOW_LABEL: &str = "Allow tool mentions";

/// The open chat's notes the transcript places, oldest first, and how many
/// are placed so far.
pub(super) struct Placed {
    notes: Vec<Note>,
    placed: usize,
    /// The answer waiting for Replace or Append, by note id.
    approving: Option<String>,
}

impl Placed {
    pub(super) fn of(app: &App, chat: &str) -> Self {
        Self {
            notes: app.account().tool_notes.drawn(chat),
            placed: 0,
            approving: app
                .tool_mention_ui
                .approving
                .as_ref()
                .filter(|(approving, _)| approving == chat)
                .map(|(_, note)| note.clone()),
        }
    }

    /// How many unplaced notes go above a message sent at `timestamp`: those
    /// made before it.
    pub(super) fn above(&self, timestamp: i64) -> usize {
        self.notes[self.placed..]
            .iter()
            .take_while(|note| note.at < timestamp)
            .count()
    }

    /// Passes over the next `count` notes, in a row the transcript skips.
    pub(super) fn skip(&mut self, count: usize) {
        self.placed = (self.placed + count).min(self.notes.len());
    }

    /// Draws the next `count` notes.
    pub(super) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        count: usize,
        actions: &mut Vec<Action>,
    ) {
        for _ in 0..count {
            let Some(note) = self.notes.get(self.placed) else {
                break;
            };
            let approving = self.approving.as_deref() == Some(note.id.as_str());
            bubble(ui, palette, note, approving, actions);
            self.placed += 1;
        }
    }

    /// Draws the notes made after the newest message.
    pub(super) fn draw_rest(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        actions: &mut Vec<Action>,
    ) {
        let rest = self.notes.len() - self.placed;
        self.draw(ui, palette, rest, actions);
    }
}

/// The colour that sets local bubbles apart from messages.
fn tint(palette: &Palette) -> Color32 {
    palette.accent
}

/// A small text button in the bubble's colour.
fn link(ui: &mut egui::Ui, palette: &Palette, label: &str) -> bool {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .font(theme::medium(12.5))
                .color(tint(palette)),
        )
        .frame(false),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

/// One local bubble: our query on the right, everything from the tool on the
/// left, both framed in the accent colour with a "Only you see this" line,
/// so they never pass for messages.
fn bubble(
    ui: &mut egui::Ui,
    palette: &Palette,
    note: &Note,
    approving: bool,
    actions: &mut Vec<Action>,
) {
    let ours = matches!(note.kind, NoteKind::Query { .. });
    let tool = &note.tool;
    let (label, body, detail) = match &note.kind {
        NoteKind::Query { text, state } => (
            format!("Only you see this · @{tool}"),
            Some(text.as_str()),
            Some((
                state_label(state),
                matches!(state, QueryState::Failed { .. }),
            )),
        ),
        NoteKind::Answer { text, .. } => (
            format!("@{tool} answered · Only you see this"),
            Some(text.as_str()),
            None,
        ),
        NoteKind::AutoFailed { sender, reason } => (
            format!("@{tool} did not answer {sender}'s mention · Only you see this"),
            None,
            Some((format!("Nothing was sent. {reason}"), true)),
        ),
        NoteKind::AutoLimited { sender } => (
            format!("@{tool} did not answer {sender}'s mention · Only you see this"),
            None,
            Some((
                "Nothing was sent: the tool reached its limit of automatic answers \
                 in this chat for the hour."
                    .to_owned(),
                true,
            )),
        ),
        NoteKind::AutoSent { .. } => return,
    };
    let width = (ui.available_width() * 0.72).min(560.0);
    let align = if ours { Align::Max } else { Align::Min };
    ui.add_space(2.0);
    ui.with_layout(Layout::top_down(align), |ui| {
        let frame = Frame::new()
            .fill(palette.surface)
            .stroke(Stroke::new(1.5, tint(palette)))
            .corner_radius(10.0)
            .inner_margin(Margin::symmetric(10, 7));
        let shown = frame.show(ui, |ui| {
            ui.set_max_width(width - 20.0);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.horizontal(|ui| {
                    let icon = ui
                        .allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover())
                        .0;
                    theme::paint_icon(ui, Icon::ExternalLink, icon, 13.0, tint(palette));
                    ui.add(
                        egui::Label::new(
                            RichText::new(&label)
                                .font(theme::semibold(12.0))
                                .color(tint(palette)),
                        )
                        .wrap(),
                    );
                });
                if let Some(body) = body {
                    ui.add(
                        egui::Label::new(
                            RichText::new(body)
                                .font(theme::regular(14.5))
                                .color(palette.text),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                }
                if let Some((detail, problem)) = &detail {
                    ui.add(
                        egui::Label::new(RichText::new(detail).font(theme::regular(12.0)).color(
                            if *problem {
                                palette.danger
                            } else {
                                palette.secondary
                            },
                        ))
                        .wrap(),
                    );
                }
                let chat = note.chat.clone();
                let id = note.id.clone();
                if approving {
                    ui.add(
                        egui::Label::new(
                            RichText::new("The message box already has text.")
                                .font(theme::regular(12.0))
                                .color(palette.secondary),
                        )
                        .wrap(),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if link(ui, palette, "Replace") {
                            actions.push(Action::ToolMention(ToolAction::ApproveAs {
                                chat: chat.clone(),
                                note: id.clone(),
                                append: false,
                            }));
                        }
                        if link(ui, palette, "Add to the end") {
                            actions.push(Action::ToolMention(ToolAction::ApproveAs {
                                chat: chat.clone(),
                                note: id.clone(),
                                append: true,
                            }));
                        }
                        if link(ui, palette, "Cancel") {
                            actions.push(Action::ToolMention(ToolAction::CancelApprove));
                        }
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        if matches!(note.kind, NoteKind::Answer { .. }) {
                            if link(ui, palette, "Copy") {
                                actions.push(Action::ToolMention(ToolAction::Copy {
                                    chat: chat.clone(),
                                    note: id.clone(),
                                }));
                            }
                            if link(ui, palette, "Approve") {
                                actions.push(Action::ToolMention(ToolAction::Approve {
                                    chat: chat.clone(),
                                    note: id.clone(),
                                }));
                            }
                        }
                        if link(ui, palette, "Delete") {
                            actions.push(Action::ToolMention(ToolAction::Delete {
                                chat: chat.clone(),
                                note: id.clone(),
                            }));
                        }
                    });
                }
            });
        });
        #[cfg(any(test, feature = "demo"))]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(("tool-note", note.id.as_str())),
                shown.response.rect,
            )
        });
        #[cfg(not(any(test, feature = "demo")))]
        let _ = shown;
    });
    ui.add_space(2.0);
}

/// The mark under a message a tool sent by itself.
pub(super) fn auto_sent_mark(ui: &mut egui::Ui, palette: &Palette, tool: &str) {
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        ui.label(
            RichText::new(format!("Sent automatically by @{tool}"))
                .font(theme::regular(11.0))
                .color(palette.secondary),
        );
    });
}

/// Above the message box: the answer waiting for Replace or Append aside,
/// why Send did nothing, or that the text will ask a tool and not be sent.
pub(super) fn composer_strip(app: &mut App, ui: &mut egui::Ui, chat: &Chat) {
    let palette = app.palette;
    // A warning lasts while the text still has the problem.
    if app
        .tool_mention_ui
        .notice
        .as_ref()
        .is_some_and(|(notice_chat, _)| *notice_chat != chat.id)
        || !matches!(
            app.composer_tool_mention(&app.composer),
            crate::tool_mentions::Mention::Several | crate::tool_mentions::Mention::Empty { .. }
        )
    {
        app.tool_mention_ui.notice = None;
    }
    let (text, color) = if let Some((_, notice)) = &app.tool_mention_ui.notice {
        (notice.clone(), palette.danger)
    } else if let Some(tool) = app.composer_tool() {
        (
            format!("→ @{tool} · Asks the tool here; nothing is sent to the chat"),
            tint(&palette),
        )
    } else {
        return;
    };
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let icon = ui
            .allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover())
            .0;
        theme::paint_icon(ui, Icon::ExternalLink, icon, 13.0, color);
        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(12.5)).color(color)).wrap());
    });
    ui.add_space(4.0);
}

/// The askable tools the `@` list offers for a query, as `(index, name)`.
pub(super) fn picker_tools(app: &App, query: &str) -> Vec<(usize, String)> {
    if !app.settings.tool_mentions {
        return Vec::new();
    }
    let query = query.to_lowercase();
    app.settings
        .external_tools
        .iter()
        .enumerate()
        .filter(|(_, tool)| askable(tool))
        .filter(|(_, tool)| tool.name.trim().to_lowercase().starts_with(&query))
        .map(|(index, tool)| (index, tool.name.trim().to_owned()))
        .collect()
}

/// Whether a typed `@` opens the list in a chat without members to list.
pub(super) fn opens_picker(app: &App) -> bool {
    !picker_tools(app, "").is_empty()
}

/// The section label above the `@` list's tools or members.
pub(super) fn picker_section(ui: &mut egui::Ui, palette: &Palette, label: &str) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        theme::text(ui, label, theme::semibold(11.5), palette.accent);
    });
}

/// One tool row of the `@` list. Returns whether it was clicked.
pub(super) fn picker_row(
    ui: &mut egui::Ui,
    palette: &Palette,
    name: &str,
    selected: bool,
    height: f32,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 8.0, palette.surface_hover);
    }
    let badge =
        egui::Rect::from_center_size(pos2(rect.left() + 19.0, rect.center().y), vec2(28.0, 28.0));
    ui.painter()
        .circle_filled(badge.center(), badge.width() / 2.0, palette.accent);
    theme::paint_icon(ui, Icon::ExternalLink, badge, 14.0, palette.on_accent);
    let line = super::widgets::line(
        ui,
        name,
        theme::medium(13.5),
        palette.text,
        rect.width() - 150.0,
        1,
    );
    line.paint(
        ui,
        pos2(rect.left() + 40.0, rect.center().y - line.size().y / 2.0),
        palette.text,
    );
    let note = super::widgets::line(
        ui,
        "Asks in private",
        theme::regular(11.5),
        palette.secondary,
        110.0,
        1,
    );
    note.paint(
        ui,
        pos2(
            rect.right() - note.size().x - 8.0,
            rect.center().y - note.size().y / 2.0,
        ),
        palette.secondary,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The tools a chat's menu lists, once per name, in Settings' order: each
/// tool's name, whether this chat allows it, and whether it can answer a
/// contact at all (**Answer** on, and a target).
pub(super) fn menu_tools(app: &App, chat: &str) -> Vec<(String, bool, bool)> {
    let mut seen = std::collections::HashSet::new();
    app.settings
        .external_tools
        .iter()
        .filter(|tool| seen.insert(tool_key(&tool.name)) && !tool_key(&tool.name).is_empty())
        .map(|tool| {
            let name = tool.name.trim().to_owned();
            let on = app
                .account()
                .tool_notes
                .allowed_since(chat, &name)
                .is_some();
            (name, on, answers(tool))
        })
        .collect()
}

/// The chat menus' submenu: every tool in Settings with a check, the ones
/// this chat's people may ask by mention checked. The row says how many
/// are, and wears a check while at least one is.
pub(super) fn chat_menu_item(app: &mut App, ui: &mut fastframe_ui::MenuUi<'_>, chat: &Chat) {
    if chat.is_channel() {
        return;
    }
    let locale = app.locale;
    let tools = menu_tools(app, &chat.id);
    let count = tools.iter().filter(|(_, on, _)| *on).count();
    let label = tr(locale, ALLOW_LABEL);
    let (icon, label) = if count > 0 {
        (Icon::Check, format!("{label} ({count})"))
    } else {
        (Icon::ExternalLink, label.into_owned())
    };
    let cannot_answer = tr(locale, "cannot answer");
    super::menu::submenu(ui, icon, &label, |ui| {
        if tools.is_empty() {
            super::menu::item_enabled(
                ui,
                None,
                &tr(locale, "No external tools. Add one in Settings."),
                false,
            );
            return;
        }
        for (name, on, answers) in tools {
            let shown = if answers {
                name.clone()
            } else {
                format!("{name} ({cannot_answer})")
            };
            if super::menu::item(ui, on.then_some(Icon::Check), &shown) {
                app.actions.push(Action::ToolMention(ToolAction::SetTool {
                    chat: chat.id.clone(),
                    tool: name,
                    on: !on,
                }));
            }
        }
    });
}

/// What the chat header's mark and the chat list's tooltip say.
pub(super) const ALLOWED_HINT: &str =
    "Mentions to External tools are allowed: people here can make a tool answer in your name";

/// The chat list row's tooltip when the chat may ask tools.
pub(super) fn list_hint(app: &App, chat: &Chat, response: egui::Response) -> egui::Response {
    if app.account().tool_notes.any_allowed(&chat.id) {
        response.on_hover_text(tr(app.locale, ALLOWED_HINT))
    } else {
        response
    }
}

/// The header's mark beside the name when the chat may ask tools.
pub(super) fn header_mark(app: &App, ui: &mut egui::Ui, chat: &Chat, name: egui::Rect) {
    if !name.is_positive() || !app.account().tool_notes.any_allowed(&chat.id) {
        return;
    }
    let rect = egui::Rect::from_center_size(
        pos2(name.right() + 12.0, name.top() + 10.0),
        vec2(16.0, 16.0),
    );
    theme::paint_icon(ui, Icon::ExternalLink, rect, 14.0, app.palette.accent);
    ui.interact(
        rect,
        ui.scope_id().with(("tool-mentions-mark", &chat.id)),
        egui::Sense::hover(),
    )
    .on_hover_text(tr(app.locale, ALLOWED_HINT));
}

/// Settings: the chats allowed to ask tools, each with its tools and a way
/// to stop them all.
pub(super) fn allowed_chats(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let locale = app.locale;
    theme::text(
        ui,
        tr(locale, "Chats with mentions allowed"),
        theme::semibold(13.5),
        palette.text,
    );
    ui.add(
        egui::Label::new(
            RichText::new(tr(
                locale,
                "People in these chats can mention the tools checked for them, if the \
                 tool has Answer on, and its answer is sent to them in your name. Check \
                 tools in Allow tool mentions, in the chat's menu in the chat list or the \
                 chat header.",
            ))
            .font(theme::regular(13.0))
            .color(palette.secondary),
        )
        .wrap(),
    );
    ui.add_space(4.0);
    let allowed = app.account().tool_notes.allowed();
    if allowed.is_empty() {
        theme::text(
            ui,
            crate::i18n::gettext(locale, "None"),
            theme::regular(13.0),
            palette.dim,
        );
        return;
    }
    for (chat, keys) in allowed {
        let title = app.chat_title_of(&chat);
        // Settings' own spelling of each name.
        let names: Vec<String> = keys
            .iter()
            .map(|key| {
                app.settings
                    .external_tools
                    .iter()
                    .find(|tool| tool_key(&tool.name) == *key)
                    .map_or_else(|| key.clone(), |tool| tool.name.trim().to_owned())
            })
            .collect();
        ui.horizontal(|ui| {
            theme::text(ui, &title, theme::regular(13.5), palette.text);
            theme::text(
                ui,
                names.join(", "),
                theme::regular(12.5),
                palette.secondary,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::soft_button(
                    ui,
                    &palette,
                    None,
                    &crate::i18n::gettext(locale, "Turn off"),
                    false,
                )
                .clicked()
                {
                    app.actions
                        .push(Action::ToolMention(ToolAction::ClearChat { chat }));
                }
            });
        });
    }
}

/// Settings: a tool's limit and prefix for automatic answers.
pub(super) fn auto_fields(
    ui: &mut egui::Ui,
    palette: &Palette,
    tool: &mut crate::external_tools::Tool,
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.add_space(4.0);
        theme::text(
            ui,
            "Automatic answers per chat per hour",
            theme::regular(12.5),
            palette.secondary,
        );
        changed |= ui
            .add(egui::DragValue::new(&mut tool.auto_limit).range(0..=100))
            .on_hover_text("For chats with mentions allowed. 0 sends none.")
            .changed();
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut tool.auto_prefix)
                    .hint_text("Prefix, such as 🤖 Bot:")
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(160.0),
            )
            .on_hover_text("Put before each automatic answer, so people know it is the tool")
            .changed();
    });
    changed
}
