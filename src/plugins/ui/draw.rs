//! Draws what plugins show, with Parlo's own controls and theme.
//!
//! Nothing here changes state: a control the reader used comes back as an
//! [`Interaction`], and a link as the [`Action::OpenUrl`] a message's own link
//! gives, so it passes the same checks.
//!
//! A band looks as the transcription band did before plugins: a rounded strip
//! tinted with the theme's link colour, in type a step under the message's.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui::text::LayoutJob;
use egui::{
    Align, Color32, CornerRadius, Frame, Id, Layout, Margin, Rect, RectAlign, Response, Role,
    Sense, Stroke, TextFormat, UiBuilder, WidgetInfo, pos2, vec2,
};

use super::super::content;
use super::super::exits::choices;
use super::super::host::cut;
use super::super::outbox;
use super::super::types::{
    self, Content, Files, Label, MenuItem, Node, Sound, Span, Tone, UiKey, When,
};
use super::Anchor;
use super::keeper::{Band, Items};
use super::tree::{MAX_BYTES, Tree};
use crate::bidi::{self, PainterExt as _, ResponseExt as _};
use crate::emoji;
use crate::fork_text::FieldExt as _;
use crate::i18n::{Locale, gettext};
use crate::markup::{self, Mention};
use crate::model::{Action, Delivery, Message};
use crate::plugins::text::fork_tr;
use crate::theme::{self, Icon, Palette};
use crate::transcript;
use crate::ui::conversation::submenu_layer_key;
use crate::ui::{focus, keys, menu, mirror, widgets};

/// The size of a band's text: a step under the message's own.
const BAND_SIZE: f32 = widgets::MESSAGE_TEXT_SIZE - 2.0;
const BAND_MARGIN: Margin = Margin::symmetric(8, 6);
/// Between a band and what is above it.
const BAND_GAP: f32 = 4.0;

/// What only the host knows of a plugin while its tree is drawn.
pub trait Lookup {
    /// `label` in the reader's language, from the plugin's `i18n/`, and no
    /// more than `most` bytes of it: a few arguments can fill in to any size.
    fn text<'a>(&'a self, plugin: &str, label: &'a Label, most: usize) -> Cow<'a, str>;

    /// A declared setting as it stands for `key`'s chat. `None` hides its
    /// control: undeclared, disabled, or overridden by the app's setting.
    fn setting<'a>(&'a self, plugin: &str, key: &UiKey, setting: &'a str) -> Option<Setting<'a>>;

    /// How the sound of a player stands; `id` tells it from others.
    fn heard(&self, _id: &str) -> Heard {
        Heard::default()
    }
}

/// How far a player is, in seconds. All of its files count as one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heard {
    pub playing: bool,
    pub at: f32,
    pub total: Option<f32>,
}

/// One file of a player.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    File(PathBuf),
    InFolder { root: String, path: String },
}

/// What may still be drawn of one plugin's labels, so that a tree is no larger
/// on screen than the limit it was checked against.
struct Budget(usize);

impl Budget {
    fn of(tree: &Tree) -> Self {
        Self(tree.room())
    }

    fn text<'a>(&mut self, lookup: &'a dyn Lookup, plugin: &str, label: &'a Label) -> Cow<'a, str> {
        let text = lookup.text(plugin, label, self.0);
        self.0 = self.0.saturating_sub(text.len());
        text
    }
}

/// A declared setting, ready to draw.
pub struct Setting<'a> {
    pub label: Cow<'a, str>,
    pub value: SettingValue<'a>,
}

pub enum SettingValue<'a> {
    /// A switch, or a check in a menu.
    Switch(bool),
    /// Any other type: its value, which opens where it is changed.
    Shown(Cow<'a, str>),
    /// The items of a list a chat can have, with what is said when there is
    /// none, and of one that cannot be used.
    Items {
        rows: Vec<choices::Row>,
        empty: String,
        unusable: String,
    },
}

/// A control the reader used, and what it was drawn for: `key` is the message
/// or the chat, never the plugin's `*`.
#[derive(Clone, Debug, PartialEq)]
pub struct Interaction {
    pub plugin: String,
    pub anchor: Anchor,
    pub key: UiKey,
    pub action: Used,
    /// What was to be read there, for a held send: a plugin may let go only a
    /// text the user saw.
    pub shown: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Used {
    /// The plugin's own string, for `ui.action`.
    Action(String),
    /// The same, with what is in the fields beside it, by their names.
    Submit(String, BTreeMap<String, String>),
    /// A switch the reader turned to `on`. The host saves it.
    Set { setting: String, on: bool },
    /// Go to where this setting is changed.
    OpenSetting(String),
    /// Play the sound of a player, or stop it; `to` is a second of it to go to.
    Sound {
        id: String,
        parts: Vec<Part>,
        to: Option<f32>,
    },
    /// Tick an item of a list for this chat, or untick it.
    Mark {
        setting: String,
        item: String,
        on: bool,
    },
}

/// What the bands at one place need of it.
pub struct BandView<'a> {
    /// The bubble's palette, as its contents use it.
    pub palette: &'a Palette,
    pub locale: Locale,
    pub anchor: Anchor,
    pub key: &'a UiKey,
    /// Tells one opening of a dialog from the next, so that what was typed in
    /// the last one is gone.
    pub opened: u64,
    /// The first field takes the focus.
    pub focus: bool,
    /// Files each control where it is in the Tab order. Without it, the band
    /// is one stop with its controls inside, as a message's is.
    pub stop: Option<&'a dyn Fn(Response) -> Response>,
    /// The message's mentions, named, for the plugin's markup.
    pub mentions: &'a [Mention],
    /// Where the bubble registers its text for copying, if it does.
    pub copy_rows: Option<&'a Mutex<Vec<transcript::Row>>>,
    /// Draws the content of a message that is nowhere in the chat, as wide as
    /// it is told at most. Without it there is no `MessagePreview`.
    pub preview: Option<&'a DrawMessage<'a>>,
    /// The bubble's inner width.
    pub width: f32,
    pub lookup: &'a dyn Lookup,
}

/// What draws a message's content in a bubble.
pub type DrawMessage<'a> = dyn Fn(&mut egui::Ui, &Message, f32, &mut Vec<Action>) + 'a;

/// Draws the bands under a message, inside its bubble. Links go to `actions`.
pub fn bands<'a>(
    ui: &mut egui::Ui,
    view: &BandView<'_>,
    shown: impl Iterator<Item = Band<'a>>,
    actions: &mut Vec<Action>,
) -> Option<Interaction> {
    let mut used = None;
    for shown in shown {
        if shown.tree.is_blank() {
            continue;
        }
        if let Some(action) = band(ui, view, shown, actions) {
            used = Some(Interaction {
                plugin: shown.plugin.to_owned(),
                anchor: view.anchor,
                key: view.key.clone(),
                action,
                shown: match view.key {
                    UiKey::Ticket(_) => shown.tree.readable(),
                    _ => Vec::new(),
                },
            });
        }
    }
    used
}

fn band_id(anchor: Anchor, key: &UiKey, plugin: &str) -> Id {
    Id::unique("plugin-band").with((anchor, key, plugin))
}

/// What is in a field, from the user's first change on.
#[derive(Clone)]
struct Draft(String);

/// Where the draft of a band's field is.
fn draft_id(band: Id, name: &str) -> Id {
    band.with(("input", name))
}

/// What the fields of a tree hold, by their names, and whether any differs
/// from what the plugin gave it.
fn fields(ctx: &egui::Context, band: Id, tree: &Tree) -> (BTreeMap<String, String>, bool) {
    let mut values = BTreeMap::new();
    let mut changed = false;
    tree.visit(&mut |node| {
        if let Node::Input { name, value, .. } = node {
            let draft = ctx.data(|data| data.get_temp::<Draft>(draft_id(band, name)));
            let text = draft.map_or_else(|| value.clone(), |Draft(text)| text);
            changed |= text != *value;
            values.insert(name.clone(), text);
        }
    });
    (values, changed)
}

/// Where the strip that names a band's plugin on hover is registered: it has
/// the band's rect.
fn attribution_id(band: Id) -> Id {
    band.with("attribution")
}

/// The size a band had when it was drawn, so that one off screen keeps its
/// place without being laid out.
#[derive(Clone, Copy)]
struct Placed {
    /// Which tree it was.
    tree: usize,
    width: f32,
    size: egui::Vec2,
}

/// Whether text is being selected, which can go on past the screen's edge.
fn selecting(ui: &egui::Ui) -> bool {
    ui.input(|input| input.pointer.primary_down())
        || ui
            .ctx()
            .plugin_opt::<egui::text_selection::LabelSelectionState>()
            .is_some_and(|plugin| plugin.lock().has_selection())
}

fn band(
    ui: &mut egui::Ui,
    view: &BandView<'_>,
    shown: Band<'_>,
    actions: &mut Vec<Action>,
) -> Option<Used> {
    let id = band_id(view.anchor, view.key, shown.plugin).with(view.opened);
    let tree = std::ptr::from_ref(shown.tree) as usize;
    let place = id.with("place");
    if let Some(placed) = ui.data(|data| data.get_temp::<Placed>(place))
        && placed.tree == tree
        && placed.width == view.width
    {
        let top = ui.cursor().top() + BAND_GAP;
        let rows = egui::Rangef::new(top, top + placed.size.y);
        if !ui.clip_rect().y_range().intersects(rows)
            && !Stops::has_focus(ui.ctx(), id)
            && !selecting(ui)
        {
            ui.add_space(BAND_GAP);
            ui.allocate_space(placed.size);
            return None;
        }
    }
    // As the page in Settings and the menus call it.
    let name = Label::from(shown.name);
    let name = view.lookup.text(shown.plugin, &name, MAX_BYTES);
    let shown = Band {
        name: &name,
        ..shown
    };
    let (values, changed) = fields(ui.ctx(), id, shown.tree);
    let mut pen = Pen {
        values,
        changed,
        focus: view.focus,
        origin: egui::Pos2::ZERO,
        view,
        shown,
        id,
        budget: Budget::of(shown.tree),
        stops: Stops::begin(ui.ctx(), id, view.stop.is_some()),
        texts: 0,
        on_link: false,
        used: None,
        actions,
    };
    ui.add_space(BAND_GAP);
    // A dialog has a frame of its own.
    let bare = view.anchor == Anchor::Dialog;
    let margin = if bare { Margin::ZERO } else { BAND_MARGIN };
    let width = (view.width - margin.sum().x).max(40.0);
    let frame = Frame::new()
        .fill(if bare {
            Color32::TRANSPARENT
        } else {
            ground(view.palette)
        })
        .stroke(if view.anchor == Anchor::TimelineBand {
            // Among messages, it must not pass for one.
            egui::Stroke::new(1.0, view.palette.accent)
        } else {
            egui::Stroke::NONE
        })
        .corner_radius(CornerRadius::same(6))
        .inner_margin(margin);
    // Takes one of the ids egui counts out, as the space left for a band off
    // screen does: while the mouse button is down that one is drawn, and a
    // control below would be another one than the pointer was on.
    let rect = ui
        .scope(|ui| {
            frame.show(ui, |ui| {
                ui.set_width(width);
                // Read from the start even in an own bubble, whose rows lay out
                // from the right. The id is the band's own, so what is drawn
                // above it never renames a control that has focus.
                let column = UiBuilder::new().scope_id(id).layout(from_start(ui.ctx()));
                ui.scope_builder(column, |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                    pen.origin = ui.min_rect().min;
                    if view.anchor == Anchor::TimelineBand {
                        let only = fork_tr(view.locale, "Only you see this");
                        let head = format!("{only} · {}", bidi::isolate(cut(shown.name, MAX_NAME)));
                        theme::text(ui, head, theme::regular(11.0), view.palette.secondary);
                    }
                    // Among Parlo's own words, whose these are is said in words.
                    if matches!(
                        view.anchor,
                        Anchor::TicketBand | Anchor::ComposerBand | Anchor::PollBand
                    ) {
                        let name = cut(shown.name, MAX_NAME);
                        theme::text(ui, name, theme::regular(11.0), view.palette.secondary);
                    }
                    pen.node(ui, shown.tree.root(), width);
                });
            });
        })
        .response
        .rect;
    let placed = Placed {
        tree,
        width: view.width,
        size: rect.size(),
    };
    ui.data_mut(|data| data.insert_temp(place, placed));
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Group);
        node.set_description(shown.name);
    });
    // Above the text, or its click target would keep the hover to itself; it
    // senses nothing else, so it takes no click.
    let attribution = ui.interact(rect, attribution_id(id), Sense::hover());
    if !pen.on_link {
        attribution.bidi_hover_text(shown.name);
    }
    pen.stops.finish(ui.ctx());
    pen.used
}

fn from_start(ctx: &egui::Context) -> Layout {
    Layout::top_down(if mirror::rtl(ctx) {
        Align::Max
    } else {
        Align::Min
    })
}

/// The band's ground: the theme's link colour, faint enough that the text
/// stays legible on it in either bubble.
fn ground(palette: &Palette) -> Color32 {
    let alpha = if palette.dark { 0.16 } else { 0.10 };
    palette.link.gamma_multiply(alpha)
}

fn color(palette: &Palette, tone: Tone) -> Color32 {
    match tone {
        Tone::Neutral => palette.text,
        Tone::Accent => palette.link,
        Tone::Success => palette.accent,
        Tone::Warning => palette.warning,
        Tone::Danger => palette.danger,
        Tone::Secondary => palette.secondary,
    }
}

/// How long a control that appeared, moved or changed takes no click and no
/// key, in seconds: what was aimed at something else must not reach it.
const SETTLES: f64 = 0.5;

#[derive(Clone, Copy)]
struct Settling {
    /// What it looked like and did, and where it was in its card or band.
    look: Id,
    since: f64,
    /// The pass it was last drawn in.
    pass: u64,
}

/// Whether the control `id` has been there as it is, `look` and `at`, for long
/// enough to be used.
pub fn settled(
    ui: &egui::Ui,
    id: Id,
    look: impl std::hash::Hash + std::fmt::Debug,
    at: egui::Vec2,
) -> bool {
    let (time, pass) = (ui.input(|input| input.time), ui.ctx().cumulative_pass_nr());
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a place on screen, in whole points"
    )]
    let look = id.with((look, at.x.round() as i32, at.y.round() as i32));
    let key = id.with("settled");
    let before = ui.data(|data| data.get_temp::<Settling>(key));
    let since = before
        .filter(|before| before.look == look && before.pass + 1 >= pass)
        .map_or(time, |before| before.since);
    ui.data_mut(|data| data.insert_temp(key, Settling { look, since, pass }));
    time - since >= SETTLES
}

/// Draws one band.
struct Pen<'a, 'v> {
    view: &'a BandView<'v>,
    shown: Band<'a>,
    id: Id,
    budget: Budget,
    stops: Stops,
    /// Marked-up texts drawn so far, which numbers their ids.
    texts: usize,
    /// Whether the pointer is on a link, whose tooltip says more.
    on_link: bool,
    used: Option<Used>,
    actions: &'a mut Vec<Action>,
    values: BTreeMap<String, String>,
    /// Whether a field differs from what the plugin gave it.
    changed: bool,
    /// The next field takes the focus.
    focus: bool,
    /// Where the band's content starts.
    origin: egui::Pos2,
}

impl<'v> Pen<'_, 'v> {
    fn text<'l>(&mut self, label: &'l Label) -> Cow<'l, str>
    where
        'v: 'l,
    {
        self.budget.text(self.view.lookup, self.shown.plugin, label)
    }

    fn node(&mut self, ui: &mut egui::Ui, node: &Node, width: f32) {
        match node {
            Node::Stack {
                row: false,
                children,
                align: Some(types::Align::End),
                // A row between the messages stands there as a whole.
            } if !(self.view.anchor == Anchor::TimelineBand
                && std::ptr::eq(node, self.shown.tree.root())) =>
            {
                let end = if mirror::rtl(ui.ctx()) {
                    Align::Min
                } else {
                    Align::Max
                };
                ui.with_layout(Layout::top_down(end), |ui| {
                    for child in children {
                        self.node(ui, child, width);
                    }
                });
            }
            Node::Stack {
                row: false,
                children,
                ..
            } => {
                for child in children {
                    self.node(ui, child, width);
                }
            }
            Node::Stack {
                row: true,
                children,
                ..
            } => self.row(ui, children, width),
            Node::Text {
                spans,
                markup,
                tip,
                icon,
                small,
            } => {
                let size = if *small { BAND_SIZE - 1.0 } else { BAND_SIZE };
                let top = ui.cursor().min;
                let icon = icon.as_deref().and_then(icon_named);
                let draw = |pen: &mut Self, ui: &mut egui::Ui, width| match markup {
                    Some(text) => pen.markup(ui, text, size, width),
                    None => pen.spans(ui, spans, size, width),
                };
                if let Some(icon) = icon {
                    let palette = self.view.palette;
                    mirror::horizontal(ui, mirror::rtl(ui.ctx()), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        theme::icon(ui, icon, BAND_SIZE, palette.secondary);
                        draw(self, ui, (width - BAND_SIZE - 6.0).max(1.0));
                    });
                } else {
                    draw(self, ui, width);
                }
                if let Some(tip) = tip {
                    let text = self.text(tip).into_owned();
                    let area = Rect::from_min_max(top, pos2(top.x + width, ui.min_rect().bottom()));
                    let id = self.id.with(("tip", self.texts));
                    self.texts += 1;
                    let response = ui.interact(area, id, Sense::hover());
                    response
                        .widget_info(|| WidgetInfo::labeled(Role::Tooltip, ui.is_enabled(), &text));
                    response.bidi_hover_text(text);
                }
            }
            Node::Progress { label } => self.progress(ui, label),
            Node::Button {
                menu_only: true, ..
            } => {}
            Node::Button {
                label,
                action,
                tone,
                tip,
                icon,
                if_changed,
                ..
            } => {
                let label = self.text(label);
                // A plain button looks as Parlo's links do.
                let tone = match tone {
                    Tone::Neutral => Tone::Accent,
                    tone => *tone,
                };
                let look = Look {
                    tone,
                    tip: tip.as_ref().map(|tip| self.text(tip).into_owned()),
                    icon: icon.as_deref().and_then(icon_named),
                    enabled: !if_changed || self.changed,
                };
                if self.button(ui, &label, action, look, width) {
                    self.used = Some(self.submit(action));
                }
            }
            Node::Input { .. } => self.input(ui, node, width),
            Node::Collapsible { label, children } => {
                let label = self.text(label);
                let id = self.stops.scope().with(("open", label.as_ref()));
                let mut open = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
                let look = Look {
                    icon: Some(if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    }),
                    ..Look::of(Tone::Accent)
                };
                let clicked = self.button(ui, &label, &label, look, width);
                if let Some(control) = self.stops.controls.last() {
                    ui.ctx()
                        .accesskit_node_builder(*control, |node| node.set_expanded(open));
                }
                if clicked {
                    open = !open;
                    ui.data_mut(|data| data.insert_temp(id, open));
                }
                if open {
                    for child in children {
                        self.node(ui, child, width);
                    }
                }
            }
            Node::Setting { key } => self.setting(ui, key, width),
            Node::MessagePreview {
                content,
                blobs,
                caption,
            } => self.preview(ui, content, blobs, *caption, width),
            Node::List { items, empty } => self.list(ui, items, empty, width),
            Node::AudioPlayer { sources, seconds } => {
                self.sound(ui, sources, *seconds, width);
            }
            Node::Unsupported => {
                let text = fork_tr(self.view.locale, "Update Parlo to see this part");
                theme::paragraph(
                    ui,
                    text,
                    theme::regular(BAND_SIZE - 1.0),
                    self.view.palette.dim,
                );
            }
        }
    }

    /// Plays, stops, and goes to where the bar is pressed.
    fn sound(&mut self, ui: &mut egui::Ui, sources: &[Sound], seconds: Option<u64>, width: f32) {
        const HIGH: f32 = 16.0;
        const STEP: f32 = 5.0;
        let palette = self.view.palette;
        let locale = self.view.locale;
        let tree = self.shown.tree;
        let id = format!(
            "{}:{}",
            self.shown.plugin,
            serde_json::to_string(sources).unwrap_or_default()
        );
        let parts: Option<Vec<Part>> = sources
            .iter()
            .map(|sound| match sound {
                Sound::File { root, path } => Some(Part::InFolder {
                    root: root.clone(),
                    path: path.clone(),
                }),
                Sound::Blob { blob } => tree.file(blob).map(|file| Part::File(file.into())),
            })
            .collect();
        let heard = self.view.lookup.heard(&id);
        let total = heard.total.or(seconds.map(|seconds| seconds as f32));
        let there = parts.as_ref().is_some_and(|parts| !parts.is_empty());
        let mut to = None;
        mirror::horizontal(ui, mirror::rtl(ui.ctx()), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (icon, label) = match heard.playing {
                true => (Icon::Pause, fork_tr(locale, "Pause")),
                false => (Icon::Play, fork_tr(locale, "Play")),
            };
            let look = Look {
                icon: Some(icon),
                enabled: there,
                ..Look::of(Tone::Accent)
            };
            if self.button(ui, &label, "parlo-sound", look, width) {
                to = Some(None);
            }
            let at = crate::util::call_duration(heard.at as u64);
            let length = total.map(|total| crate::util::call_duration(total.round() as u64));
            let time = match length {
                Some(length) if heard.at > 0.0 => format!("{at} / {length}"),
                Some(length) => length,
                None => at,
            };
            theme::text(ui, time, theme::regular(BAND_SIZE - 1.0), palette.secondary);
            let room = (ui.available_width() - 4.0).clamp(0.0, 220.0);
            let Some(total) = total.filter(|total| there && room >= 40.0 && *total > 0.0) else {
                return;
            };
            let (_, rect) = ui.allocate_space(vec2(room, HIGH));
            let sense = self.stops.sense().union(Sense::drag());
            let response = ui.interact(rect, self.stops.next_id("parlo-sound-bar"), sense);
            let fraction = (heard.at / total).clamp(0.0, 1.0);
            response.widget_info(|| {
                WidgetInfo::slider(
                    ui.is_enabled(),
                    heard.at.into(),
                    fork_tr(locale, "Position"),
                )
            });
            let track = egui::Rect::from_center_size(rect.center(), vec2(room, 4.0));
            let rtl = mirror::rtl(ui.ctx());
            let mut done = track;
            if rtl {
                done.min.x = track.right() - track.width() * fraction;
            } else {
                done.max.x = track.left() + track.width() * fraction;
            }
            ui.painter().rect_filled(track, 2.0, palette.outline);
            ui.painter().rect_filled(done, 2.0, palette.accent);
            if response.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    2.0,
                    Stroke::new(1.0, palette.accent),
                    egui::StrokeKind::Outside,
                );
                let step = ui.input(|input| {
                    let later = input.key_pressed(egui::Key::ArrowRight);
                    let sooner = input.key_pressed(egui::Key::ArrowLeft);
                    f32::from(later) - f32::from(sooner)
                });
                if step != 0.0 {
                    let step = if rtl { -step } else { step };
                    to = Some(Some((heard.at + STEP * step).clamp(0.0, total)));
                }
            }
            if let Some(pressed) = response.interact_pointer_pos()
                && (response.clicked() || response.drag_stopped())
            {
                let part = ((pressed.x - track.left()) / track.width()).clamp(0.0, 1.0);
                let part = if rtl { 1.0 - part } else { part };
                to = Some(Some(part * total));
            }
        });
        if let Some(to) = to
            && let Some(parts) = parts
        {
            self.used = Some(Used::Sound { id, parts, to });
        }
    }

    /// A message as its bubble draws it. The stand-in's id is no message's, so
    /// its players play and its files open, while nothing that needs a real
    /// message can start from it.
    fn preview(
        &mut self,
        ui: &mut egui::Ui,
        content: &Content,
        blobs: &Files,
        caption: bool,
        width: f32,
    ) {
        let locale = self.view.locale;
        let tree = self.shown.tree;
        let file = blobs.file.as_deref().and_then(|id| tree.file(id));
        let text = content::text_told(content).filter(|text| !text.is_empty());
        let has_file = file.is_some();
        match (
            content::drawn(content, file.map(Into::into)),
            self.view.preview,
        ) {
            (Some(drawn), Some(draw)) => {
                let UiKey::Message(key) = self.view.key else {
                    return;
                };
                let files = serde_json::to_string(blobs).unwrap_or_default();
                let message = Message {
                    id: format!("parlo-preview:{}:{}:{files}", key.id, self.shown.plugin),
                    chat: key.chat.clone(),
                    sender: String::new(),
                    sender_name: None,
                    from_me: false,
                    timestamp: 0,
                    history_order: None,
                    content: drawn,
                    status: Delivery::default(),
                    delivered_at: None,
                    read_at: None,
                    quoted: None,
                    reactions: Vec::new(),
                    edited: false,
                    mentions: Vec::new(),
                    forwarded: false,
                    thumbnail: blobs
                        .thumbnail
                        .as_deref()
                        .and_then(|id| tree.picture(id))
                        .map(<[u8]>::to_vec),
                };
                // Without its file there is nothing to open or to ask for.
                ui.add_enabled_ui(has_file, |ui| draw(ui, &message, width, self.actions));
                if let (Content::Document { name, .. }, Some(file)) = (content, file) {
                    self.file_buttons(ui, file, name.as_deref().unwrap_or_default(), width);
                }
            }
            _ if text.is_some() => {}
            _ => {
                let line = content::line(content, locale);
                let secondary = self.view.palette.secondary;
                theme::paragraph(ui, line, theme::regular(BAND_SIZE - 1.0), secondary);
            }
        }
        let is_text = matches!(content, Content::Text { .. } | Content::Interactive { .. });
        if let Some(text) = text.filter(|_| caption || is_text) {
            self.markup(ui, text, BAND_SIZE, width);
        }
    }

    fn file_buttons(&mut self, ui: &mut egui::Ui, file: &Path, name: &str, width: f32) {
        let locale = self.view.locale;
        let (open, save) = (gettext(locale, "Open"), gettext(locale, "Save as…"));
        mirror::horizontal(ui, mirror::rtl(ui.ctx()), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if self.button(ui, &open, "open-file", Look::of(Tone::Accent), width) {
                self.actions.push(Action::OpenFile(file.to_owned()));
            }
            if self.button(ui, &save, "save-file", Look::of(Tone::Accent), width) {
                self.actions.push(Action::SaveAttachmentAs {
                    path: file.to_owned(),
                    name: name.to_owned(),
                });
            }
        });
    }

    /// One under the other, each on a card of its own, and only those on
    /// screen: the rest keep the room they took when they were last drawn, or a
    /// guess of it.
    fn list(&mut self, ui: &mut egui::Ui, items: &[Node], empty: &Label, width: f32) {
        if items.is_empty() {
            let text = self.text(empty);
            let secondary = self.view.palette.secondary;
            theme::paragraph(ui, text, theme::regular(BAND_SIZE - 1.0), secondary);
            return;
        }
        if self.view.anchor != Anchor::Dialog || self.stops.within != 0 {
            self.items(ui, items, width);
            return;
        }
        let tall = (ui.ctx().content_rect().height() * 0.6).max(120.0);
        egui::ScrollArea::vertical()
            .id_salt(self.id.with("list"))
            .max_height(tall)
            .show(ui, |ui| self.items(ui, items, width));
    }

    fn items(&mut self, ui: &mut egui::Ui, items: &[Node], width: f32) {
        /// Of one that was never drawn.
        const GUESS: f32 = 60.0;
        const MARGIN: Margin = Margin::symmetric(10, 8);
        let inside = (width - MARGIN.sum().x).max(1.0);
        let fill = self.view.palette.text.gamma_multiply(0.06);
        let tree = std::ptr::from_ref(self.shown.tree) as usize;
        let (list, texts) = (self.stops.within, self.texts);
        let selecting = selecting(ui);
        for (number, item) in items.iter().enumerate() {
            if number > 0 {
                ui.add_space(4.0);
            }
            // What an item's controls are called does not depend on which
            // others are drawn.
            self.stops.within = Id::unique((list, number)).value() | 1;
            self.texts = texts + (number + 1) * 1_000;
            let place = self.stops.scope().with("item");
            let known = ui
                .data(|data| data.get_temp::<Placed>(place))
                .filter(|placed| placed.tree == tree && placed.width == width);
            let tall = known.map_or(GUESS, |placed| placed.size.y);
            let top = ui.cursor().top();
            let seen = ui
                .clip_rect()
                .y_range()
                .intersects(egui::Rangef::new(top, top + tall));
            // One that was never drawn cannot hold the focus or a selection.
            let used = known.is_some() && (selecting || Stops::has_focus(ui.ctx(), self.id));
            if !seen && !used {
                ui.allocate_space(vec2(width, tall));
                continue;
            }
            let size = ui
                .scope_builder(UiBuilder::new().scope_id(place), |ui| {
                    Frame::new()
                        .fill(fill)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(MARGIN)
                        .show(ui, |ui| {
                            ui.set_width(inside);
                            self.node(ui, item, inside);
                        });
                })
                .response
                .rect
                .size();
            let placed = Placed { tree, width, size };
            ui.data_mut(|data| data.insert_temp(place, placed));
        }
        self.stops.within = list;
        self.texts = texts + (items.len() + 1) * 1_000;
    }

    /// Side by side from the start, onto the next line where they no longer
    /// fit. Stacks inside share the width evenly.
    fn row(&mut self, ui: &mut egui::Ui, children: &[Node], width: f32) {
        let gap = ui.spacing().item_spacing.x;
        let count = children.len().max(1) as f32;
        let share = ((width - gap * (count - 1.0)) / count).max(1.0);
        let layout =
            mirror::start_to_end(mirror::rtl(ui.ctx()), Align::Center).with_main_wrap(true);
        ui.allocate_ui_with_layout(vec2(width, 0.0), layout, |ui| {
            for child in children {
                if matches!(child, Node::Stack { .. }) {
                    ui.allocate_ui_with_layout(vec2(share, 0.0), from_start(ui.ctx()), |ui| {
                        self.node(ui, child, share);
                    });
                } else {
                    self.node(ui, child, width);
                }
            }
        });
    }

    fn progress(&mut self, ui: &mut egui::Ui, label: &Label) {
        let palette = self.view.palette;
        let label = self.text(label);
        mirror::horizontal(ui, mirror::rtl(ui.ctx()), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            theme::spinner(ui, BAND_SIZE, palette.link);
            theme::text(ui, label, theme::regular(BAND_SIZE), palette.secondary);
        });
    }

    /// The plugin's own words, which like Parlo's labels are not selectable.
    fn spans(&mut self, ui: &mut egui::Ui, spans: &[Span], size: f32, width: f32) {
        let palette = self.view.palette;
        // A line of nothing but strong text is a title, a step smaller.
        let title = spans.iter().all(|span| span.strong);
        let mut job = LayoutJob::default();
        job.wrap.max_width = width;
        let mut placements = Vec::new();
        let texts: Vec<_> = spans.iter().map(|span| self.text(&span.text)).collect();
        for (span, text) in spans.iter().zip(&texts) {
            let font = if title {
                theme::semibold(BAND_SIZE - 1.0)
            } else if span.strong {
                theme::semibold(size)
            } else {
                theme::regular(size)
            };
            let written = color(palette, span.tone);
            let mut format = TextFormat::simple(font, written);
            if let Some(tone) = span.background {
                format.background = color(palette, tone).gamma_multiply(0.14);
            }
            if span.strike {
                format.strikethrough = Stroke::new(1.0, written);
            }
            emoji::append(ui, &mut job, &mut placements, text, &format);
        }
        let galley = bidi::layout_job(ui, job);
        let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), texts.concat()));
        if ui.is_rect_visible(rect) {
            ui.painter().galley(rect.min, galley.clone(), palette.text);
            emoji::paint(ui, &galley, rect.min, &placements);
        }
    }

    /// Content, such as a transcript: selectable as a message's text is, and
    /// copied with it.
    fn markup(&mut self, ui: &mut egui::Ui, text: &str, size: f32, width: f32) {
        let view = self.view;
        let palette = view.palette;
        let style = markup::Style {
            size,
            color: palette.text,
            secondary: palette.secondary,
            link: palette.link,
            mention: palette.accent,
        };
        let laid = markup::layout(ui, text, view.mentions, &style, width);
        let size = laid.galley.size();
        // Right-to-left text ends at the band's edge, as in a message.
        let rtl = bidi::message_rtl(text);
        let (_, rect) = ui.allocate_space(vec2(if rtl { width } else { size.x }, size.y));
        let origin = if rtl {
            pos2(rect.right() - size.x, rect.top())
        } else {
            rect.min
        };
        // An explicit id: egui drops a selection whose widget is renamed.
        let id = self.id.with(("text", self.texts));
        self.texts += 1;
        let response = ui.interact(rect, id, Sense::CLICK | Sense::DRAG);
        let selecting = selecting(ui);
        if let Some(rows) = view.copy_rows {
            rows.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(transcript::Row {
                    body: laid.galley.text().to_owned(),
                    placements: laid.placements().to_vec(),
                    // Only a selection can be copied from here.
                    source: selecting.then(|| markup::source(text, view.mentions)),
                    ..Default::default()
                });
        }
        // Off screen it is still registered while something is selected, or a
        // selection across messages would lose this row.
        let visible = ui.is_rect_visible(rect);
        if visible || selecting {
            markup::paint_selectable(ui, &laid, &response, origin, palette.text, visible);
        }
        for (range, address) in &laid.links {
            if !address.starts_with("tel:") {
                let parts = bidi::char_bounds_by_row(&laid.galley, range.start, range.end);
                self.link(ui, address, parts, origin);
            }
        }
    }

    /// The click target of a link over its painted text, one part a line. It
    /// takes clicks only: a drag that starts on it selects the text beneath.
    fn link(
        &mut self,
        ui: &egui::Ui,
        address: &str,
        parts: Vec<(usize, Rect)>,
        origin: egui::Pos2,
    ) {
        let id = self.stops.next_id(address);
        for (part, (_, bounds)) in parts.into_iter().enumerate() {
            let bounds = bounds.translate(origin.to_vec2());
            let response = if part == 0 {
                let response = ui.interact(bounds, id, self.stops.sense());
                response.widget_info(|| WidgetInfo::labeled(Role::Link, ui.is_enabled(), address));
                self.stop(ui, response)
            } else {
                ui.interact(bounds, id.with(part), Sense::CLICK)
            };
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                self.actions.push(Action::OpenUrl(address.to_owned()));
            }
            if response.hovered() {
                self.on_link = true;
                response.bidi_hover_text(format!("{address}\n{}", self.shown.name));
            }
        }
    }

    fn submit(&self, action: &str) -> Used {
        if self.values.is_empty() {
            Used::Action(action.to_owned())
        } else {
            Used::Submit(action.to_owned(), self.values.clone())
        }
    }

    /// A field with its name above it. What the user typed stays whatever tree
    /// comes next, until it is what the plugin gives it.
    fn input(&mut self, ui: &mut egui::Ui, node: &Node, width: f32) {
        let Node::Input {
            name,
            label,
            value,
            lines,
            max,
            placeholder,
            submit,
        } = node
        else {
            return;
        };
        let palette = self.view.palette;
        let label = self.text(label);
        theme::text(
            ui,
            label.as_ref(),
            theme::medium(BAND_SIZE),
            palette.secondary,
        );
        let hint = placeholder
            .as_ref()
            .map_or(Cow::Borrowed(""), |hint| self.text(hint))
            .into_owned();
        let at = draft_id(self.id, name);
        let mut text = self
            .values
            .get(name)
            .cloned()
            .unwrap_or_else(|| value.clone());
        let lines = lines.unwrap_or(1).clamp(1, 20) as usize;
        let edit = if lines > 1 {
            egui::TextEdit::multiline(&mut text).desired_rows(lines)
        } else {
            egui::TextEdit::singleline(&mut text)
        };
        let id = self.stops.next_id(name);
        let response = ui.add(
            edit.id(id)
                .fork_hint(ui, hint)
                .font(theme::regular(BAND_SIZE))
                .text_color(palette.text)
                .char_limit(max.unwrap_or(MAX_INPUT).min(MAX_INPUT) as usize)
                .desired_width(width),
        );
        let named = label.into_owned();
        response.widget_info(|| {
            let mut info =
                WidgetInfo::text_edit(ui.is_enabled(), value.as_str(), text.as_str(), "");
            info.label = Some(named.clone());
            info
        });
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        let enter = |modifiers| {
            ui.input(|input| {
                input.key_pressed(egui::Key::Enter) && input.modifiers.matches_exact(modifiers)
            })
        };
        let submitted = if lines > 1 {
            response.has_focus() && enter(egui::Modifiers::COMMAND)
        } else {
            response.lost_focus() && enter(egui::Modifiers::NONE)
        };
        if response.changed() {
            ui.data_mut(|data| data.insert_temp(at, Draft(text.clone())));
            self.values.insert(name.clone(), text.clone());
        } else if text == *value && !response.has_focus() {
            ui.data_mut(|data| data.remove::<Draft>(at));
        }
        self.stop(ui, response);
        if submitted
            && let Some(action) = submit
            && (self.changed || text != *value)
        {
            self.used = Some(self.submit(action));
        }
    }

    /// A text button in the look of `theme::link`, whose place in the Tab
    /// order the band decides.
    fn button(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        does: &str,
        look: Look,
        width: f32,
    ) -> bool {
        let palette = self.view.palette;
        let color = if look.enabled {
            color(palette, look.tone)
        } else {
            palette.dim
        };
        let room = look.icon.map_or(0.0, |_| BAND_SIZE + 4.0);
        let job = LayoutJob::simple(
            label.to_owned(),
            theme::regular(BAND_SIZE),
            color,
            (width - room).max(1.0),
        );
        let galley = bidi::layout_job(ui, job);
        let size = vec2(galley.size().x + room, galley.size().y.max(BAND_SIZE));
        let (_, rect) = ui.allocate_space(size);
        let sense = if look.enabled {
            self.stops.sense()
        } else {
            Sense::hover()
        };
        let mut response = ui.interact(rect, self.stops.next_id(does), sense);
        let settled = settled(
            ui,
            response.id,
            (label, look.enabled),
            rect.min - self.origin,
        );
        response.widget_info(|| {
            WidgetInfo::labeled(Role::Button, ui.is_enabled() && look.enabled, label)
        });
        if ui.is_rect_visible(rect) {
            let rtl = mirror::rtl(ui.ctx());
            let (icon_at, text_at) = if rtl {
                (rect.right() - BAND_SIZE, rect.left())
            } else {
                (rect.left(), rect.left() + room)
            };
            if let Some(icon) = look.icon {
                let at = Rect::from_min_size(
                    pos2(icon_at, rect.center().y - BAND_SIZE / 2.0),
                    egui::Vec2::splat(BAND_SIZE),
                );
                mirror::icon(icon, rtl)
                    .image(color, BAND_SIZE)
                    .paint_at(ui, at);
            }
            ui.painter()
                .galley(pos2(text_at, rect.top()), galley, color);
            if response.hovered() && look.enabled {
                ui.painter()
                    .hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, color));
            }
        }
        if let Some(tip) = look.tip {
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_tooltip(tip.as_str()));
            response = response.bidi_hover_text(tip);
        }
        if !look.enabled {
            return false;
        }
        self.stop(ui, response)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            && settled
    }

    fn setting(&mut self, ui: &mut egui::Ui, key: &str, width: f32) {
        let palette = self.view.palette;
        let lookup = self.view.lookup;
        let Some(setting) = lookup.setting(self.shown.plugin, self.view.key, key) else {
            return;
        };
        match setting.value {
            SettingValue::Switch(mut on) => {
                let response = mirror::horizontal(ui, mirror::rtl(ui.ctx()), |ui| {
                    let response = widgets::switch(ui, &mut on);
                    theme::text(
                        ui,
                        setting.label.as_ref(),
                        theme::regular(BAND_SIZE),
                        palette.text,
                    );
                    response
                })
                .inner;
                response.widget_info(|| {
                    WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), on, &setting.label)
                });
                let at = response.rect.min - self.origin;
                let settled = settled(ui, response.id, key, at);
                if self.stop(ui, response).changed() && settled {
                    self.used = Some(Used::Set {
                        setting: key.to_owned(),
                        on,
                    });
                }
            }
            SettingValue::Shown(value) => {
                let label = format!("{}: {}", setting.label, bidi::isolate(&value));
                if self.button(ui, &label, key, Look::of(Tone::Accent), width) {
                    self.used = Some(Used::OpenSetting(key.to_owned()));
                }
            }
            // It is the chat's menu that ticks them.
            SettingValue::Items { .. } => {}
        }
    }

    /// Files a control in the band's Tab order and says whose it is.
    fn stop(&mut self, ui: &egui::Ui, response: Response) -> Response {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(self.shown.name);
        });
        theme::reveal_focus(&response);
        theme::focus_outline(ui, response.id, response.rect.expand(2.0), 3.0);
        self.stops.add(response, self.view.stop)
    }
}

/// How a button looks, and whether it can be used.
struct Look {
    tone: Tone,
    tip: Option<String>,
    icon: Option<Icon>,
    enabled: bool,
}

impl Look {
    fn of(tone: Tone) -> Self {
        Self {
            tone,
            tip: None,
            icon: None,
            enabled: true,
        }
    }
}

/// How much of a plugin's name is written, in bytes.
const MAX_NAME: usize = 60;

/// The longest text a field takes, in characters.
const MAX_INPUT: u32 = 10_000;

/// The band's controls as one Tab stop: from elsewhere, Tab reaches the first
/// one only. While focus is inside, every control is a stop, so Tab goes
/// through the rest and leaves, and the arrows move among them.
struct Stops {
    band: Id,
    state: StopState,
    controls: Vec<Id>,
    /// Each control is a stop of its own, elsewhere in the Tab order.
    each: bool,
    /// The item of a list the controls are in, 0 outside of one.
    within: u64,
}

#[derive(Clone, Copy, Default)]
struct StopState {
    frame: u64,
    /// What had focus when the band was last drawn.
    focus: Option<Id>,
    /// Whether that was one of the band's controls.
    inside: bool,
    /// Whether every control is a stop.
    open: bool,
}

impl Stops {
    /// Whether one of the band's controls had focus when it was last drawn.
    fn has_focus(ctx: &egui::Context, band: Id) -> bool {
        ctx.data(|data| data.get_temp::<StopState>(band))
            .is_some_and(|state| state.inside)
    }

    fn begin(ctx: &egui::Context, band: Id, each: bool) -> Self {
        let frame = ctx.cumulative_frame_nr();
        let focus = ctx.memory(|memory| memory.focused());
        let mut state = ctx
            .data(|data| data.get_temp::<StopState>(band))
            .unwrap_or_default();
        // `ui::focus` counts the stops of the last frame to choose where Tab
        // goes, and those of this one to check it. So the band opens or
        // closes one frame after focus moved, never in the frame it moves,
        // and once for all of a frame's passes. Where each control is a stop
        // of its own, nothing opens.
        if !each && state.frame != frame {
            state.open = if focus == state.focus {
                state.inside
            } else {
                ctx.request_repaint();
                state.open && state.frame + 1 == frame
            };
            state.frame = frame;
        }
        Self {
            band,
            state,
            controls: Vec::new(),
            each,
            within: 0,
        }
    }

    /// What the ids of controls here are made of.
    fn scope(&self) -> Id {
        match self.within {
            0 => self.band,
            item => self.band.with(("item", item)),
        }
    }

    /// The id of the control that does `what`: another one in its place is
    /// another control. The same twice are told apart by their order.
    fn next_id(&self, what: &str) -> Id {
        let scope = self.scope();
        (0..)
            .map(|same: usize| scope.with(("control", what, same)))
            .find(|id| !self.controls.contains(id))
            .unwrap_or(self.band)
    }

    fn is_stop(&self) -> bool {
        self.each || self.state.open || self.controls.is_empty()
    }

    fn sense(&self) -> Sense {
        if self.is_stop() {
            Sense::click()
        } else {
            Sense::CLICK
        }
    }

    fn add(&mut self, response: Response, file: Option<&dyn Fn(Response) -> Response>) -> Response {
        let stop = self.is_stop();
        self.controls.push(response.id);
        if let Some(file) = file {
            return file(response);
        }
        if stop {
            focus::message_link(response)
        } else {
            response
        }
    }

    fn finish(mut self, ctx: &egui::Context) {
        #[cfg(test)]
        ctx.data_mut(|data| data.insert_temp(self.band.with("controls"), self.controls.clone()));
        if self.each {
            return;
        }
        // One without controls too: what is not kept looks like a focus that
        // moved, and would ask for another frame in every one.
        let mut focus = ctx.memory(|memory| memory.focused());
        let at = focus.and_then(|id| self.controls.iter().position(|control| *control == id));
        if let (Some(at), true) = (at, self.state.open) {
            // egui would send an arrow to the nearest widget on screen.
            let arrows = egui::EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: false,
            };
            ctx.memory_mut(|memory| memory.set_focus_lock_filter(self.controls[at], arrows));
            if let Some(to) = arrow_target(ctx, at, self.controls.len()) {
                let to = self.controls[to];
                ctx.memory_mut(|memory| memory.request_focus(to));
                ctx.data_mut(|data| data.insert_temp(theme::keyboard_focus_id(), true));
                focus = Some(to);
            }
        }
        self.state.focus = focus;
        self.state.inside = at.is_some();
        ctx.data_mut(|data| data.insert_temp(self.band, self.state));
    }
}

/// Where this frame's arrow, Home or End takes the focus from control `at`.
fn arrow_target(ctx: &egui::Context, at: usize, count: usize) -> Option<usize> {
    use egui::Key;
    let (back, forward) = if mirror::rtl(ctx) {
        (Key::ArrowRight, Key::ArrowLeft)
    } else {
        (Key::ArrowLeft, Key::ArrowRight)
    };
    let last = count - 1;
    let moves = [
        (Key::ArrowUp, at.saturating_sub(1)),
        (back, at.saturating_sub(1)),
        (Key::ArrowDown, (at + 1).min(last)),
        (forward, (at + 1).min(last)),
        (Key::Home, 0),
        (Key::End, last),
    ];
    ctx.input_mut(|input| {
        moves
            .into_iter()
            .find_map(|(key, to)| keys::take_plain(input, key).then_some(to))
    })
}

/// The plugins' part of a menu, one group a plugin.
#[derive(Debug, Default, PartialEq)]
pub struct Rows(Vec<Group>);

#[derive(Debug, PartialEq)]
struct Group {
    plugin: String,
    name: String,
    rows: Vec<Row>,
}

#[derive(Debug, PartialEq)]
struct Row {
    icon: Icon,
    label: String,
    /// The label with the plugin's name behind it, where the label alone does
    /// not say enough.
    told_apart: Option<String>,
    /// Whether a check is drawn, or its room kept.
    checked: Option<bool>,
    choice: Choice,
}

#[derive(Debug, PartialEq)]
enum Choice {
    /// A control, and the anchor it belongs to.
    Use(Anchor, Used),
    Link(String),
    /// Rows of their own.
    Menu(Vec<Row>),
    /// A field: its name, and the action of Enter.
    Input {
        name: String,
        action: String,
        anchor: Anchor,
    },
    /// Names the rows after it.
    Heading,
}

impl Rows {
    /// The rows of all plugins, one after another, each with whose it is.
    fn listed(&self) -> impl Iterator<Item = (&Group, &Row)> {
        let of = |group| move |row| (group, row);
        self.0
            .iter()
            .flat_map(move |group| group.rows.iter().map(of(group)))
    }

    /// Cuts the labels with a name behind to what a menu in this window has room
    /// for.
    fn fit(&mut self, ui: &egui::Ui) {
        // The menu's widest, less the icon, the arrow and the edges.
        let room = ui.ctx().content_rect().width().min(500.0) - 100.0;
        for group in &mut self.0 {
            for row in group.rows.iter_mut().filter(|row| row.told_apart.is_some()) {
                row.told_apart = Some(with_name_in(ui, &row.label, &group.name, room));
            }
        }
    }

    /// The labels of what the plugins put at `anchor`.
    pub(crate) fn labels(&self, anchor: Anchor) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .flat_map(Group::all)
            .filter(move |row| matches!(row.choice, Choice::Use(at, _) if at == anchor))
            .map(|row| row.label.as_str())
    }

    /// What using the first row of this label does.
    pub(crate) fn choose(&self, label: &str, key: &UiKey) -> Option<Interaction> {
        self.0.iter().find_map(|group| {
            let row = group.all().find(|row| row.label == label)?;
            group.choose(row, key, &mut Vec::new())
        })
    }
}

/// Lists a menu's rows for `key`: the plugins' items and, in a message's
/// menu, the buttons and links of the message's bands, which the keyboard and
/// a screen reader reach here. `anchor` is the menu's.
pub fn rows<'a>(
    locale: Locale,
    lookup: &dyn Lookup,
    anchor: Anchor,
    key: &UiKey,
    items: impl Iterator<Item = Items<'a>>,
    bands: impl Iterator<Item = Band<'a>>,
    holds: &dyn Fn(&str, &When) -> bool,
) -> Rows {
    let mut groups = Vec::new();
    for shown in items {
        let mut budget = Budget(MAX_BYTES);
        let name = Label::from(shown.name);
        let name = budget.text(lookup, shown.plugin, &name);
        let group = group(&mut groups, shown.plugin, &name);
        for item in shown.items {
            let row = menu_row(lookup, anchor, shown.plugin, key, item, holds, &mut budget);
            group.add(row);
        }
    }
    for band in bands {
        let mut budget = Budget::of(band.tree);
        let name = Label::from(band.name);
        let name = budget.text(lookup, band.plugin, &name);
        let group = group(&mut groups, band.plugin, &name);
        band.tree.visit(&mut |node| match node {
            Node::Button {
                label,
                action,
                menu_only,
                ..
            } => {
                let label = budget.text(lookup, band.plugin, label).into_owned();
                // "Done" says nothing without the band it was written for.
                let told_apart = (!menu_only).then(|| with_name(&label, &name));
                group.add(Some(Row {
                    icon: Icon::Puzzle,
                    label,
                    told_apart,
                    checked: None,
                    choice: Choice::Use(Anchor::MessageBand, Used::Action(action.clone())),
                }));
            }
            Node::Text {
                markup: Some(text), ..
            } => {
                for address in markup::links(text) {
                    group.add(Some(Row {
                        icon: Icon::ExternalLink,
                        label: fork_tr(locale, "Open {address}")
                            .replace("{address}", &bidi::isolate(&address)),
                        told_apart: None,
                        checked: None,
                        choice: Choice::Link(address),
                    }));
                }
            }
            _ => {}
        });
    }
    // The rows of all plugins are one list, without titles.
    for group in &mut groups {
        group
            .rows
            .retain(|row| !matches!(row.choice, Choice::Heading));
    }
    tell_apart(&mut groups);
    groups.retain(|group| !group.rows.is_empty());
    Rows(groups)
}

/// A label as the reader sees it: without what shows nothing.
fn as_seen(label: &str) -> String {
    let mut seen = label.replace('\u{2800}', " ");
    for (at, _) in outbox::unseen(&seen).into_iter().rev() {
        seen.remove(at);
    }
    let words: Vec<&str> = seen.split_whitespace().collect();
    words.join(" ")
}

/// Puts the plugin's name behind each label that two plugins have.
fn tell_apart(groups: &mut [Group]) {
    let mut first: HashMap<String, usize> = HashMap::new();
    let mut same = HashSet::new();
    for (at, group) in groups.iter().enumerate() {
        for row in &group.rows {
            let label = as_seen(&row.label);
            if *first.entry(label.clone()).or_insert(at) != at {
                same.insert(label);
            }
        }
    }
    for group in groups {
        for row in &mut group.rows {
            if same.contains(&as_seen(&row.label)) {
                row.told_apart = Some(with_name(&row.label, &group.name));
            }
        }
    }
}

/// `label`, and whose it is.
fn with_name(label: &str, name: &str) -> String {
    format!("{} · {}", bidi::isolate(label), bidi::isolate(name))
}

/// [`with_name`] in a row of this much room: the label gives way, for the name
/// tells it from the other.
fn with_name_in(ui: &egui::Ui, label: &str, name: &str, room: f32) -> String {
    let fits = |text: &str| {
        let text = text.to_owned();
        let line = ui
            .painter()
            .bidi_layout_no_wrap(text, theme::regular(14.0), Color32::WHITE);
        line.size().x <= room
    };
    let name = cut(name, MAX_NAME);
    let whole = with_name(label, name);
    if fits(&whole) {
        return whole;
    }
    let ends: Vec<usize> = label.char_indices().map(|(at, _)| at).collect();
    let short = |end: usize| with_name(&format!("{}…", label[..end].trim_end()), name);
    let most = ends.partition_point(|&end| fits(&short(end)));
    short(ends.get(most.saturating_sub(1)).copied().unwrap_or(0))
}

impl Row {
    fn shown(&self) -> &str {
        self.told_apart.as_deref().unwrap_or(&self.label)
    }
}

fn group<'g>(groups: &'g mut Vec<Group>, plugin: &str, name: &str) -> &'g mut Group {
    let at = groups
        .iter()
        .position(|group| group.plugin == plugin)
        .unwrap_or_else(|| {
            groups.push(Group {
                plugin: plugin.to_owned(),
                name: name.to_owned(),
                rows: Vec::new(),
            });
            groups.len() - 1
        });
    &mut groups[at]
}

fn menu_row(
    lookup: &dyn Lookup,
    anchor: Anchor,
    plugin: &str,
    key: &UiKey,
    item: &MenuItem,
    holds: &dyn Fn(&str, &When) -> bool,
    budget: &mut Budget,
) -> Option<Row> {
    if let MenuItem::Action {
        when: Some(when), ..
    }
    | MenuItem::Submenu {
        when: Some(when), ..
    } = item
        && !holds(plugin, when)
    {
        return None;
    }
    // One without a picture lines up with the others.
    let named =
        |icon: &Option<String>| icon.as_deref().and_then(icon_named).unwrap_or(Icon::Puzzle);
    Some(match item {
        MenuItem::Action {
            label,
            action,
            icon,
            checked,
            ..
        } => Row {
            icon: match checked {
                Some(true) => Icon::Check,
                _ => named(icon),
            },
            label: budget.text(lookup, plugin, label).into_owned(),
            told_apart: None,
            checked: *checked,
            choice: Choice::Use(anchor, Used::Action(action.clone())),
        },
        MenuItem::Setting { setting } => return setting_row(lookup, anchor, plugin, key, setting),
        MenuItem::Submenu {
            label, items, icon, ..
        } => {
            let label = budget.text(lookup, plugin, label).into_owned();
            let rows: Vec<Row> = items
                .iter()
                .filter_map(|item| menu_row(lookup, anchor, plugin, key, item, holds, budget))
                .collect();
            if rows.is_empty() {
                return None;
            }
            Row {
                icon: named(icon),
                label,
                told_apart: None,
                checked: None,
                choice: Choice::Menu(rows),
            }
        }
        MenuItem::Input {
            input,
            label,
            action,
        } => Row {
            icon: Icon::Pencil,
            label: budget.text(lookup, plugin, label).into_owned(),
            told_apart: None,
            checked: None,
            choice: Choice::Input {
                name: input.clone(),
                action: action.clone(),
                anchor,
            },
        },
        MenuItem::Heading { heading } => Row {
            icon: Icon::Puzzle,
            label: budget.text(lookup, plugin, heading).into_owned(),
            told_apart: None,
            checked: None,
            choice: Choice::Heading,
        },
    })
}

fn setting_row(
    lookup: &dyn Lookup,
    anchor: Anchor,
    plugin: &str,
    key: &UiKey,
    name: &str,
) -> Option<Row> {
    let setting = lookup.setting(plugin, key, name)?;
    let setting_name = name.to_owned();
    Some(match setting.value {
        SettingValue::Items {
            rows,
            empty,
            unusable,
        } => items_row(
            anchor,
            &setting_name,
            &setting.label,
            rows,
            empty,
            &unusable,
        ),
        SettingValue::Switch(on) => Row {
            icon: if on { Icon::SquareCheck } else { Icon::Square },
            label: setting.label.into_owned(),
            told_apart: None,
            checked: Some(on),
            choice: Choice::Use(
                anchor,
                Used::Set {
                    setting: setting_name,
                    on: !on,
                },
            ),
        },
        SettingValue::Shown(value) => Row {
            icon: Icon::Settings,
            label: format!("{}: {}", setting.label, bidi::isolate(&value)),
            told_apart: None,
            checked: None,
            choice: Choice::Use(anchor, Used::OpenSetting(setting_name)),
        },
    })
}

/// The menu of a chat's items: a check for each, and in its name how many.
fn items_row(
    anchor: Anchor,
    setting: &str,
    label: &str,
    rows: Vec<choices::Row>,
    empty: String,
    unusable: &str,
) -> Row {
    let count = rows.iter().filter(|row| row.on).count();
    let mut items: Vec<Row> = rows
        .into_iter()
        .map(|row| Row {
            icon: if row.on {
                Icon::SquareCheck
            } else {
                Icon::Square
            },
            label: if row.unusable && !unusable.is_empty() {
                format!("{} ({unusable})", bidi::isolate(&row.name))
            } else {
                row.name
            },
            told_apart: None,
            checked: Some(row.on),
            choice: Choice::Use(
                anchor,
                Used::Mark {
                    setting: setting.to_owned(),
                    item: row.item,
                    on: !row.on,
                },
            ),
        })
        .collect();
    if items.is_empty() {
        items.push(Row {
            icon: Icon::Puzzle,
            label: empty,
            told_apart: None,
            checked: None,
            choice: Choice::Heading,
        });
    }
    Row {
        icon: if count > 0 { Icon::Check } else { Icon::Puzzle },
        label: if count > 0 {
            format!("{label} ({count})")
        } else {
            label.to_owned()
        },
        told_apart: None,
        checked: None,
        choice: Choice::Menu(items),
    }
}

impl Group {
    /// Adds a row, unless the same one is there: a band's button may be a
    /// menu item already.
    fn add(&mut self, row: Option<Row>) {
        if let Some(row) = row
            && !self.rows.iter().any(|known| {
                known.label == row.label
                    && match (&known.choice, &row.choice) {
                        (Choice::Use(_, known), Choice::Use(_, new)) => known == new,
                        (known, new) => known == new,
                    }
            })
        {
            self.rows.push(row);
        }
    }

    /// The rows and those of the menus among them.
    fn all(&self) -> impl Iterator<Item = &Row> {
        let mut left: Vec<&Row> = self.rows.iter().rev().collect();
        std::iter::from_fn(move || {
            let row = left.pop()?;
            if let Choice::Menu(rows) = &row.choice {
                left.extend(rows.iter().rev());
            }
            Some(row)
        })
    }

    /// What Enter in a field does.
    fn entered(&self, row: &Row, key: &UiKey, text: String) -> Option<Interaction> {
        let Choice::Input {
            name,
            action,
            anchor,
        } = &row.choice
        else {
            return None;
        };
        Some(Interaction {
            plugin: self.plugin.clone(),
            anchor: *anchor,
            key: key.clone(),
            action: Used::Submit(action.clone(), BTreeMap::from([(name.clone(), text)])),
            shown: Vec::new(),
        })
    }

    fn choose(&self, row: &Row, key: &UiKey, actions: &mut Vec<Action>) -> Option<Interaction> {
        match &row.choice {
            Choice::Menu(_) | Choice::Input { .. } | Choice::Heading => None,
            Choice::Use(anchor, used) => Some(Interaction {
                plugin: self.plugin.clone(),
                anchor: *anchor,
                key: key.clone(),
                action: used.clone(),
                shown: Vec::new(),
            }),
            Choice::Link(address) => {
                actions.push(Action::OpenUrl(address.clone()));
                None
            }
        }
    }
}

/// The icon a plugin names by its file in `assets/icons/` or in Lucide. One
/// this version does not have is left out, and the label says it all.
pub(in crate::plugins) fn icon_named(name: &str) -> Option<Icon> {
    Icon::ALL.iter().copied().find(|icon| {
        icon.uri()
            .strip_prefix("bytes://zapfast-icon-")
            .and_then(|file| file.strip_suffix(".svg"))
            .is_some_and(|file| file == name || file.strip_prefix("lucide-") == Some(name))
    })
}

/// The rows of a menu that is open, as they were when it opened.
#[derive(Clone)]
struct OpenMenu {
    frame: u64,
    key: UiKey,
    rows: Arc<Rows>,
}

/// `gather`'s rows from the frame the menu in `ui` opened, kept until it
/// closes, so that no row moves under the pointer.
fn snapshot(ui: &egui::Ui, key: &UiKey, gather: impl FnOnce() -> Rows) -> Arc<Rows> {
    let id = ui.layer_id().id.with("plugin-rows");
    let frame = ui.ctx().cumulative_frame_nr();
    let open = ui
        .ctx()
        .data(|data| data.get_temp::<OpenMenu>(id))
        .filter(|open| open.key == *key && open.frame + 1 >= frame);
    let rows = open.map_or_else(
        || {
            let mut rows = gather();
            rows.fit(ui);
            Arc::new(rows)
        },
        |open| open.rows,
    );
    let open = OpenMenu {
        frame,
        key: key.clone(),
        rows: Arc::clone(&rows),
    };
    ui.ctx().data_mut(|data| data.insert_temp(id, open));
    rows
}

/// Draws the plugins' part of a message's menu: one row between two separators,
/// the first of which is already there, which opens the rows of all of them.
/// `gather` (see [`rows`]) runs once, when the menu opens.
pub fn message_menu(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: Locale,
    key: &UiKey,
    gather: impl FnOnce(&UiKey) -> Rows,
    actions: &mut Vec<Action>,
) -> Option<Interaction> {
    let rows = snapshot(ui, key, || gather(key));
    if rows.0.is_empty() {
        return None;
    }
    let listed = || rows.listed();
    let label = fork_tr(locale, "Plugins");
    let (_, used) = message_submenu(ui, palette, Icon::Puzzle, &label, listed, key, actions);
    widgets::menu_separator(ui, palette);
    used.flatten()
}

/// A row of a message's menu that opens those `listed` gives, and what was used
/// in there if it is open.
fn message_submenu<'r, L: Iterator<Item = (&'r Group, &'r Row)>>(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    listed: impl Fn() -> L,
    key: &UiKey,
    actions: &mut Vec<Action>,
) -> (Response, Option<Option<Interaction>>) {
    // Most of a small window, and no more than is overlooked in a large one.
    let height = (ui.ctx().content_rect().height() - 40.0).clamp(28.0, 560.0);
    let labels: Vec<&str> = listed().map(|(_, row)| row.shown()).collect();
    let (row, shown) = widgets::submenu_response(ui, palette, icon, label, &labels, |ui| {
        let mut used = None;
        egui::ScrollArea::vertical()
            .max_height(height)
            .show(ui, |ui| {
                for (group, row) in listed() {
                    used = message_row(ui, palette, group, row, key, actions).or(used.take());
                }
            });
        if used.is_some() {
            ui.close();
        }
        (used, ui.layer_id())
    });
    let used = shown.map(|shown| {
        let (used, layer) = shown.inner;
        // The menu stays open while the focus is in there.
        let opened = submenu_layer_key(ui.layer_id().id);
        ui.data_mut(|data| data.insert_temp(opened, layer));
        used
    });
    (row, used)
}

/// Draws the plugins' part of a chat's row or header menu: one row between two
/// separators, which opens the rows of all of them.
pub fn chat_menu(
    menu: &mut fastframe_ui::MenuUi<'_>,
    palette: &Palette,
    locale: Locale,
    key: &UiKey,
    gather: impl FnOnce(&UiKey) -> Rows,
    actions: &mut Vec<Action>,
) -> Option<Interaction> {
    let rows = snapshot(menu.ui(), key, || gather(key));
    if rows.0.is_empty() {
        return None;
    }
    menu.separator();
    let used = menu::submenu(menu, Icon::Puzzle, &fork_tr(locale, "Plugins"), |menu| {
        let mut used = None;
        for (group, row) in rows.listed() {
            used = chat_row(menu, palette, group, row, key, actions).or(used);
        }
        menu::hold_submenu(menu);
        used
    });
    menu.separator();
    used.flatten()
}

/// Says whose a row in the plugins' submenu is: no title there does. On hover
/// beside the menu, where it covers no other row, unless the row's own submenu
/// is open there.
fn attribute(row: &Response, group: &Group, is_open: bool) {
    row.ctx
        .accesskit_node_builder(row.id, |node| node.set_description(group.name.as_str()));
    if is_open {
        return;
    }
    let mut name = egui::Tooltip::for_enabled(row).gap(12.0);
    name.popup = name
        .popup
        .align(RectAlign::RIGHT)
        .align_alternatives(&[RectAlign::LEFT, RectAlign::BOTTOM_START]);
    name.show(|ui| bidi::label(ui, group.name.as_str()));
}

fn message_row(
    ui: &mut egui::Ui,
    palette: &Palette,
    group: &Group,
    row: &Row,
    key: &UiKey,
    actions: &mut Vec<Action>,
) -> Option<Interaction> {
    match &row.choice {
        Choice::Heading => {
            heading(ui, palette, &row.label);
            None
        }
        Choice::Input { .. } => {
            let text = field(ui, palette, group, row)?;
            ui.close();
            group.entered(row, key, text)
        }
        Choice::Menu(rows) => {
            let listed = || rows.iter().map(|row| (group, row));
            let (response, used) =
                message_submenu(ui, palette, row.icon, row.shown(), listed, key, actions);
            attribute(&response, group, used.is_some());
            used.flatten()
        }
        _ => {
            let response =
                widgets::menu_item_response(ui, palette, Some(row.icon), row.shown(), true);
            attribute(&response, group, false);
            response
                .clicked()
                .then(|| group.choose(row, key, actions))
                .flatten()
        }
    }
}

fn chat_row(
    menu: &mut fastframe_ui::MenuUi<'_>,
    palette: &Palette,
    group: &Group,
    row: &Row,
    key: &UiKey,
    actions: &mut Vec<Action>,
) -> Option<Interaction> {
    match &row.choice {
        Choice::Heading => {
            menu.label(row.label.as_str());
            None
        }
        Choice::Input { .. } => {
            let ui = menu.ui();
            let text = field(ui, palette, group, row)?;
            ui.close();
            group.entered(row, key, text)
        }
        Choice::Menu(rows) => {
            let shown = menu::submenu_response(menu, row.icon, row.shown(), |menu| {
                let mut used = None;
                for row in rows {
                    used = chat_row(menu, palette, group, row, key, actions).or(used);
                }
                used
            });
            attribute(&shown.response, group, shown.inner.is_some());
            shown.inner.flatten()
        }
        _ => {
            let response = menu::item_response(menu, Some(row.icon), row.shown(), true);
            let used = response
                .clicked()
                .then(|| group.choose(row, key, actions))
                .flatten();
            attribute(&response, group, false);
            used
        }
    }
}

/// A field in a menu; its text once Enter is pressed in it.
fn field(ui: &mut egui::Ui, palette: &Palette, group: &Group, row: &Row) -> Option<String> {
    let id = ui
        .layer_id()
        .id
        .with(("plugin-field", &group.plugin, &row.label));
    let mut text = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_default();
    let response = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(id.with("edit"))
            .fork_hint(ui, row.shown().to_owned())
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .char_limit(200)
            .desired_width(200.0_f32.min(ui.available_width())),
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::text_edit(ui.is_enabled(), "", text.as_str(), "");
        info.label = Some(row.shown().to_owned());
        info
    });
    let entered = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    attribute(&response, group, false);
    ui.data_mut(|data| data.insert_temp(id, text.clone()));
    (entered && !text.trim().is_empty()).then_some(text)
}

/// A plugin's title inside a submenu of its own, in a message's menu.
fn heading(ui: &mut egui::Ui, palette: &Palette, name: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    mirror::row(ui, |ui| {
        let line = widgets::line(
            ui,
            name,
            theme::medium(12.0),
            palette.secondary,
            (rect.width() - 20.0).max(0.0),
            1,
        );
        let at = pos2(rect.left() + 10.0, rect.center().y - line.size().y / 2.0);
        line.paint(ui, at, palette.secondary);
    });
}

#[cfg(test)]
mod tests {
    use super::super::super::data::trees::Fingerprint;
    use super::super::super::types::{ChatRef, Keep, Star};
    use super::super::keeper::{Ask, Keeper};
    use super::super::tree;
    use super::*;
    use crate::plugins::types::{Arg, MessageRef};
    use egui::{Event, Key, Modifiers, Pos2};
    use serde_json::{Value, json};
    use std::cell::Cell;

    const PLUGIN: &str = "parlo.transcription";
    const WIDTH: f32 = 260.0;

    /// Counts the labels asked for.
    #[derive(Default)]
    struct Words(Cell<usize>);

    impl Lookup for Words {
        fn text<'a>(&'a self, plugin: &str, label: &'a Label, most: usize) -> Cow<'a, str> {
            assert!(!plugin.is_empty());
            self.0.set(self.0.get() + 1);
            let text = match label {
                Label::Text(text) => text.clone(),
                Label::Verbatim { verbatim } => verbatim.clone(),
                Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, value)| {
                    let Arg::Text(value) = value else {
                        panic!("only texts here")
                    };
                    text.replace(&format!("{{{name}}}"), value)
                }),
            };
            text[..text.floor_char_boundary(most)].to_owned().into()
        }

        fn setting<'a>(&'a self, _: &str, _: &UiKey, setting: &'a str) -> Option<Setting<'a>> {
            let value = match setting {
                "auto" => SettingValue::Switch(true),
                "model" => SettingValue::Shown("whisper".into()),
                _ => return None,
            };
            Some(Setting {
                label: setting.into(),
                value,
            })
        }
    }

    fn title() -> Value {
        json!({"type": "Text", "spans": [
            {"text": "Transcription", "tone": "accent", "strong": true}
        ]})
    }

    fn finished(text: &str) -> Value {
        json!({"type": "Stack", "children": [title(), {"type": "Text", "markup": text}]})
    }

    fn in_progress() -> Value {
        json!({"type": "Stack", "children": [
            title(), {"type": "Progress", "label": "Transcribing…"}
        ]})
    }

    fn failed() -> Value {
        json!({"type": "Stack", "children": [
            title(),
            {"type": "Text", "spans": [
                {"text": {"key": "{who} timed out", "args": {"who": "Groq"}}, "tone": "danger"}
            ]},
            {"type": "Button", "label": "Try again", "action": "transcribe"}
        ]})
    }

    fn message(id: &str) -> MessageRef {
        MessageRef {
            account: "1".into(),
            chat: "ada".into(),
            id: id.into(),
        }
    }

    fn print() -> Option<Fingerprint> {
        Some(Fingerprint::of("audio", None, Some(b"file")))
    }

    fn set(keeper: &mut Keeper, anchor: Anchor, key: UiKey, value: &Value) {
        let drawing = tree::parse(anchor, &value.to_string()).unwrap();
        keeper
            .set(PLUGIN, anchor, key, Some(drawing), Keep::Session, print())
            .unwrap();
    }

    /// A chat with a band under each message, drawn as `ui::show` draws one.
    struct Stage {
        ctx: egui::Context,
        keeper: Keeper,
        messages: Vec<MessageRef>,
        /// Each control is a Tab stop, as above the message box and on the
        /// card of a held send.
        stops: bool,
        /// Something else on screen that has the focus.
        message_box: Option<Id>,
        rtl: bool,
        time: f64,
        rows: Mutex<Vec<transcript::Row>>,
        actions: Vec<Action>,
        used: Vec<Interaction>,
        update: Option<egui::accesskit::TreeUpdate>,
        words: Words,
        /// What a bubble was asked to draw in the last frame.
        previews: std::cell::RefCell<Vec<Message>>,
    }

    impl Stage {
        fn new(trees: &[Value]) -> Self {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            theme::apply(&ctx, &Palette::dark());
            ctx.enable_accesskit();
            let mut keeper = Keeper::default();
            keeper.enable(PLUGIN, "Voice notes");
            let messages: Vec<_> = (0..trees.len())
                .map(|index| message(&format!("m{index}")))
                .collect();
            for (message, tree) in messages.iter().zip(trees) {
                set(
                    &mut keeper,
                    Anchor::MessageBand,
                    UiKey::Message(message.clone()),
                    tree,
                );
            }
            let mut stage = Self {
                ctx,
                keeper,
                messages,
                stops: false,
                message_box: None,
                rtl: false,
                time: 0.0,
                rows: Mutex::default(),
                actions: Vec::new(),
                used: Vec::new(),
                update: None,
                words: Words::default(),
                previews: std::cell::RefCell::default(),
            };
            stage.frame(Vec::new());
            stage.frame(Vec::new());
            stage
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.1;
            self.rows.lock().unwrap().clear();
            self.previews.borrow_mut().clear();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            let palette = Palette::dark();
            let mut output = ctx.run_ui(input, |ui| {
                mirror::set_rtl(ui.ctx(), self.rtl);
                focus::begin(ui.ctx(), true);
                for message in &self.messages {
                    // An own bubble, which lays out from the right.
                    ui.with_layout(Layout::top_down(Align::Max), |ui| {
                        ui.set_max_width(WIDTH);
                        let key = UiKey::Message(message.clone());
                        let ask = Ask::new(Anchor::MessageBand, &key, &|_, _| true, &print);
                        let view = BandView {
                            palette: &palette,
                            locale: Locale::English,
                            anchor: Anchor::MessageBand,
                            key: &key,
                            opened: 0,
                            focus: false,
                            stop: self.stops.then_some(&|response| response),
                            mentions: &[],
                            copy_rows: Some(&self.rows),
                            preview: Some(&|_, message, _, _| {
                                self.previews.borrow_mut().push(message.clone());
                            }),
                            width: WIDTH,
                            lookup: &self.words,
                        };
                        let used = bands(ui, &view, self.keeper.bands(&ask), &mut self.actions);
                        self.used.extend(used);
                    });
                }
                if let Some(id) = self.message_box {
                    let at = Rect::from_min_size(pos2(0.0, 580.0), vec2(600.0, 20.0));
                    ui.interact(at, id, Sense::click());
                }
                focus::finish(ui.ctx(), true);
            });
            output.textures_delta.clear();
            self.update = output.platform_output.accesskit_update.take();
            output
        }

        fn nodes(&self) -> impl Iterator<Item = &egui::accesskit::Node> {
            self.update
                .as_ref()
                .expect("a reader is attached")
                .nodes
                .iter()
                .map(|(_, node)| node)
        }

        /// What a screen reader is told is there.
        fn says(&self, text: &str) -> bool {
            self.nodes()
                .any(|node| node.label() == Some(text) || node.value() == Some(text))
        }

        fn band(&self, index: usize) -> Id {
            let key = UiKey::Message(self.messages[index].clone());
            band_id(Anchor::MessageBand, &key, PLUGIN).with(0_u64)
        }

        fn band_rect(&self, index: usize) -> Rect {
            self.rect(attribution_id(self.band(index)))
        }

        fn control(&self, band: usize, control: usize) -> Id {
            let known = self.band(band).with("controls");
            self.ctx
                .data(|data| data.get_temp::<Vec<Id>>(known))
                .expect("it was drawn")[control]
        }

        fn rect(&self, id: Id) -> Rect {
            self.ctx.read_response(id).expect("it was drawn").rect
        }

        fn click(&mut self, at: Pos2) {
            let button = |pressed| Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            // Long enough for a control to take it.
            for _ in 0..6 {
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
        }

        fn press(&mut self, key: Key, modifiers: Modifiers) -> Option<Id> {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]);
            // The band opens or closes in the frame it asked for.
            self.frame(Vec::new());
            self.ctx.memory(|memory| memory.focused())
        }
    }

    #[test]
    fn a_transcription_is_drawn_finished_in_progress_and_failed() {
        let mut stage = Stage::new(&[
            finished("The engine weaves patterns."),
            in_progress(),
            failed(),
        ]);
        for index in 0..3 {
            let band = stage.band_rect(index);
            assert!((band.width() - WIDTH).abs() < 0.5, "{index}: {band:?}");
            assert!(band.height() > 2.0 * BAND_SIZE, "{index}: {band:?}");
        }
        assert!(stage.band_rect(0).bottom() < stage.band_rect(1).top());
        for said in [
            "Transcription",
            "The engine weaves patterns.",
            "Transcribing…",
            "Groq timed out",
            "Try again",
        ] {
            assert!(stage.says(said), "{said}");
        }
        // Read from the start, though the bubble lays out from its end.
        let again = stage.rect(stage.control(2, 0));
        assert!((again.left() - stage.band_rect(2).left() - 8.0).abs() < 0.5);
        // The spinner turns.
        let output = stage.frame(Vec::new());
        let repaint = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(repaint < std::time::Duration::from_secs(1), "{repaint:?}");

        stage.click(again.center());
        assert_eq!(
            stage.used,
            [Interaction {
                plugin: PLUGIN.into(),
                anchor: Anchor::MessageBand,
                key: UiKey::Message(message("m2")),
                action: Used::Action("transcribe".into()),
                shown: Vec::new(),
            }]
        );
        assert!(stage.actions.is_empty());
    }

    /// The message box has the focus for as long as a chat is open. A band
    /// that asks for another frame meanwhile draws the window without end.
    #[test]
    fn a_band_at_rest_asks_for_no_frame_wherever_the_focus_is() {
        for (what, tree) in [("words only", finished("Done.")), ("a button", failed())] {
            for stops in [false, true] {
                let mut stage = Stage::new(std::slice::from_ref(&tree));
                stage.stops = stops;
                let elsewhere = Id::unique("message box");
                stage.message_box = Some(elsewhere);
                stage.frame(Vec::new());
                stage
                    .ctx
                    .memory_mut(|memory| memory.request_focus(elsewhere));
                for _ in 0..4 {
                    stage.frame(Vec::new());
                }
                let output = stage.frame(Vec::new());
                let focused = stage.ctx.memory(|memory| memory.focused());
                assert_eq!(focused, Some(elsewhere), "{what}, stops: {stops}");
                let next = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
                assert_eq!(next, std::time::Duration::MAX, "{what}, stops: {stops}");
            }
        }
    }

    /// A click aimed at a button must not reach the one that took its place.
    #[test]
    fn a_button_that_has_just_come_takes_no_click_and_no_key() {
        let tree =
            |action: &str, label: &str| json!({"type": "Button", "label": label, "action": action});
        let mut stage = Stage::new(&[tree("retry", "Try again")]);
        let at = stage.rect(stage.control(0, 0)).center();
        stage.click(at);
        assert_eq!(stage.used.len(), 1);
        let first = stage.control(0, 0);
        // The answer to the first click puts another button right there.
        let key = UiKey::Message(stage.messages[0].clone());
        let next = tree::parse(Anchor::MessageBand, &tree("send", "Try again").to_string());
        stage
            .keeper
            .set(
                PLUGIN,
                Anchor::MessageBand,
                key,
                Some(next.unwrap()),
                Keep::Stored,
                print(),
            )
            .unwrap();
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        stage.frame(vec![button(true)]);
        stage.frame(vec![button(false)]);
        assert_ne!(
            stage.control(0, 0),
            first,
            "another action, another control"
        );
        let now = stage.control(0, 0);
        stage.ctx.memory_mut(|memory| memory.request_focus(now));
        stage.press(Key::Enter, Modifiers::NONE);
        assert_eq!(stage.used.len(), 1, "both were meant for the other one");
        stage.click(at);
        assert_eq!(stage.used.len(), 2);
    }

    #[test]
    fn a_label_filled_in_many_times_is_no_larger_than_a_tree() {
        let label = json!({"key": "{a}".repeat(2_000), "args": {"a": "word ".repeat(400)}});
        let grown = json!({"type": "Stack", "children": [
            {"type": "Text", "spans": [{"text": label}, {"text": label}]},
            {"type": "Text", "spans": [{"text": label}]}
        ]});
        let stage = Stage::new(&[grown]);
        let said: usize = stage
            .nodes()
            .filter_map(|node| node.label().or(node.value()))
            .map(str::len)
            .sum();
        assert!(said > 0 && said <= MAX_BYTES, "{said}");
    }

    #[test]
    fn a_band_off_screen_keeps_its_place_and_costs_nothing() {
        let mut trees = vec![in_progress(); 40];
        trees.push(failed());
        let mut stage = Stage::new(&trees);
        stage.words.0.set(0);
        stage.frame(Vec::new());
        let drawn = (0..trees.len())
            .filter(|index| {
                stage
                    .ctx
                    .read_response(attribution_id(stage.band(*index)))
                    .is_some()
            })
            .count();
        assert!((5..30).contains(&drawn), "{drawn}");
        // Two labels a band, and the name of its plugin.
        assert_eq!(stage.words.0.get(), 3 * drawn);
    }

    #[test]
    fn a_long_list_draws_what_is_on_screen_and_the_rest_when_it_comes() {
        let item = |number: usize| {
            json!({"type": "Stack", "children": [
                {"type": "Text", "small": true, "spans": [{"text": format!("Version {number}")}]},
                {"type": "Text", "small": true, "spans": [
                    {"text": {"verbatim": "five"}, "tone": "danger", "background": "danger", "strike": true},
                    {"text": {"verbatim": "six"}, "tone": "success", "background": "success"}
                ]}
            ]})
        };
        let list = |items: Vec<Value>| json!({"type": "List@1", "items": items, "empty": "None"});
        let mut stage = Stage::new(&[list(Vec::new())]);
        assert!(stage.says("None"));
        let many = list((0..1_000).map(item).collect()).to_string();
        let drawing = tree::parse_session(Anchor::MessageBand, &many, &|_| None).unwrap();
        let key = UiKey::Message(stage.messages[0].clone());
        stage
            .keeper
            .set(
                PLUGIN,
                Anchor::MessageBand,
                key,
                Some(drawing),
                Keep::Session,
                print(),
            )
            .unwrap();
        stage.frame(Vec::new());
        stage.words.0.set(0);
        stage.frame(Vec::new());
        assert!(stage.words.0.get() < 200, "{}", stage.words.0.get());
        assert!(stage.says("Version 0") && !stage.says("Version 900"));
        assert!(stage.says("fivesix"));
    }

    #[test]
    fn a_preview_is_drawn_as_a_bubble_does_and_its_document_can_be_saved() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("1.pdf");
        std::fs::write(&file, b"%PDF").unwrap();
        let mut stage = Stage::new(&[in_progress()]);
        let key = UiKey::Message(stage.messages[0].clone());
        let show = |stage: &mut Stage, blobs: Value| {
            let tree = json!({"type": "MessagePreview@1", "blobs": blobs, "content":
                {"kind": "document", "name": "report.pdf", "size": 4, "caption": "the *menu*"}});
            let finds = |id: &str| (id == "b_1").then(|| file.clone());
            let drawing =
                tree::parse_session(Anchor::MessageBand, &tree.to_string(), &finds).unwrap();
            let (anchor, key) = (Anchor::MessageBand, key.clone());
            stage
                .keeper
                .set(PLUGIN, anchor, key, Some(drawing), Keep::Session, print())
                .unwrap();
            stage.frame(Vec::new());
            stage.frame(Vec::new());
        };
        show(&mut stage, json!({"file": "b_1"}));
        {
            let previews = stage.previews.borrow();
            let [message] = previews.as_slice() else {
                panic!("one message");
            };
            // No message of the chat, so nothing can answer it.
            assert_ne!(message.id, stage.messages[0].id);
            let media = message.content.media().unwrap();
            assert_eq!(media.path.as_ref(), Some(&file));
        }
        assert!(
            stage
                .rows
                .lock()
                .unwrap()
                .iter()
                .any(|row| row.body == "the menu")
        );
        let save = stage.rect(stage.control(0, 1)).center();
        stage.click(save);
        assert!(matches!(
            stage.actions.as_slice(),
            [Action::SaveAttachmentAs { path, name }] if *path == file && name == "report.pdf"
        ));
        // One whose file is not there offers nothing to open.
        show(&mut stage, json!({}));
        assert!(!stage.says("Open"));
    }

    #[test]
    fn a_reader_hears_whose_the_band_and_its_controls_are() {
        let stage = Stage::new(&[failed()]);
        let described: Vec<_> = stage
            .nodes()
            .filter(|node| node.description() == Some("Voice notes"))
            .map(|node| node.role())
            .collect();
        assert!(described.contains(&egui::accesskit::Role::Group));
        assert!(described.contains(&egui::accesskit::Role::Button));
    }

    #[test]
    fn hovering_names_the_plugin_and_on_a_link_its_address_too() {
        let mut stage = Stage::new(&[finished("See https://example.com/a now")]);
        let link = stage.rect(stage.control(0, 0)).center();
        let title = stage.band_rect(0).left_top() + vec2(20.0, 12.0);
        for (at, says) in [
            (title, "Voice notes"),
            (link, "https://example.com/a\nVoice notes"),
        ] {
            stage.frame(vec![Event::PointerMoved(at)]);
            // Past the wait before a tooltip.
            for _ in 0..12 {
                stage.frame(Vec::new());
            }
            assert!(stage.says(says), "{says}");
        }
    }

    #[test]
    fn a_link_opens_through_parlos_own_path_with_its_real_address() {
        let mut stage = Stage::new(&[finished("See example.com/a now")]);
        let link = stage.rect(stage.control(0, 0));
        stage.click(link.center());
        let [Action::OpenUrl(address)] = stage.actions.as_slice() else {
            panic!("one address to open");
        };
        assert!(address.ends_with("example.com/a"), "{address}");
        assert!(stage.used.is_empty());
        assert!(stage.says(address));
    }

    #[test]
    fn marked_up_text_is_copied_without_a_header_in_the_order_drawn() {
        let two = json!({"type": "Stack", "children": [
            title(),
            {"type": "Text", "markup": "*First* 🎉"},
            {"type": "Text", "markup": "Second"}
        ]});
        let stage = Stage::new(&[two, finished("Third")]);
        let rows = stage.rows.lock().unwrap();
        let first = format!("First {}", emoji::PLACEHOLDER);
        let bodies: Vec<_> = rows.iter().map(|row| row.body.as_str()).collect();
        assert_eq!(bodies, [first.as_str(), "Second", "Third"]);
        assert!(rows.iter().all(|row| row.header.is_empty()));

        // Swept with the voice message they stand under and the next one.
        let row = |header: &str, body: &str, marker: Option<&str>| transcript::Row {
            header: header.into(),
            body: body.into(),
            marker: marker.map(str::to_owned),
            ..Default::default()
        };
        let mut all = vec![
            row("[9:00] Ada: ", "listen", None),
            row("[9:01] Ada: ", "", Some("[voice message]")),
        ];
        all.extend(rows.iter().take(2).cloned());
        all.push(row("[9:02] You: ", "lovely", None));
        let copied = format!("listen\n{first}\nSecond\nlovely");
        assert_eq!(
            transcript::refine(&copied, &all).as_deref(),
            Some(
                "[9:00] Ada: listen\n[9:01] Ada: [voice message]\n\
                 First 🎉\nSecond\n[9:02] You: lovely"
            )
        );
    }

    #[test]
    fn a_band_is_one_tab_stop_with_tab_and_the_arrows_inside() {
        let three = json!({"type": "Stack", "row": true, "children": [
            {"type": "Button", "label": "One", "action": "1"},
            {"type": "Button", "label": "Two", "action": "2"},
            {"type": "Text", "markup": "https://example.com"}
        ]});
        let mut stage = Stage::new(&[failed(), three, failed()]);
        let controls: Vec<_> = (0..3).map(|control| stage.control(1, control)).collect();
        let (before, after) = (stage.control(0, 0), stage.control(2, 0));
        let tab = |stage: &mut Stage| stage.press(Key::Tab, Modifiers::NONE);

        // From elsewhere only the first control of each band is a stop.
        assert_eq!(focus::stops(&stage.ctx).len(), 3);
        assert_eq!(tab(&mut stage), Some(before));
        for control in &controls {
            assert_eq!(tab(&mut stage), Some(*control));
        }
        assert_eq!(tab(&mut stage), Some(after));
        assert_eq!(focus::stops(&stage.ctx).len(), 3);
        assert_eq!(
            stage.press(Key::Tab, Modifiers::SHIFT),
            Some(controls[0]),
            "back into the band, at its one stop"
        );

        for (key, control) in [
            (Key::ArrowRight, 1),
            (Key::ArrowDown, 2),
            (Key::ArrowDown, 2),
            (Key::ArrowLeft, 1),
            (Key::End, 2),
            (Key::Home, 0),
            (Key::ArrowUp, 0),
            (Key::ArrowDown, 1),
        ] {
            assert_eq!(
                stage.press(key, Modifiers::NONE),
                Some(controls[control]),
                "{key:?}"
            );
        }
        stage.press(Key::Enter, Modifiers::NONE);
        assert_eq!(stage.used.len(), 1);
        assert_eq!(stage.used[0].action, Used::Action("2".into()));
    }

    /// Held down, Tab can move focus in every frame: it then passes over a
    /// band's inside, but never skips what comes after.
    #[test]
    fn tab_in_consecutive_frames_misses_no_band() {
        let two = json!({"type": "Stack", "children": [
            {"type": "Button", "label": "One", "action": "1"},
            {"type": "Button", "label": "Two", "action": "2"}
        ]});
        let mut stage = Stage::new(&[two.clone(), two.clone(), two]);
        let first = [0, 1, 2].map(|band| stage.control(band, 0));
        for expected in first {
            stage.frame(vec![Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: true,
                modifiers: Modifiers::NONE,
            }]);
            assert_eq!(stage.ctx.memory(|memory| memory.focused()), Some(expected));
        }
    }

    #[test]
    fn a_mirrored_interface_reads_a_band_from_the_right() {
        let mut stage = Stage::new(&[json!({"type": "Stack", "children": [
            {"type": "Button", "label": "One", "action": "1"},
            {"type": "Stack", "row": true, "children": [
                {"type": "Button", "label": "Two", "action": "2"},
                {"type": "Button", "label": "Three", "action": "3"}
            ]}
        ]})]);
        stage.rtl = true;
        // Between frames egui answers with the rects of the one before last.
        stage.frame(Vec::new());
        stage.frame(Vec::new());
        let edge = stage.band_rect(0).right() - 8.0;
        let [one, two, three] = [0, 1, 2].map(|control| stage.rect(stage.control(0, control)));
        assert!((one.right() - edge).abs() < 0.5);
        assert!((two.right() - edge).abs() < 0.5);
        assert!(three.right() < two.left());
    }

    #[test]
    fn columns_in_a_row_stay_inside_the_band() {
        let column = json!({"type": "Stack", "children": [
            {"type": "Text", "markup": "a long text that needs several lines in half a band"},
            {"type": "Button", "label": "A button with a long label too", "action": "1"}
        ]});
        let row = json!({"type": "Stack", "row": true, "children": [column.clone(), column]});
        let stage = Stage::new(&[row]);
        let band = stage.band_rect(0);
        let [left, right] = [0, 1].map(|control| stage.rect(stage.control(0, control)));
        assert!((band.width() - WIDTH).abs() < 0.5, "{band:?}");
        assert!(left.right() < right.left(), "{left:?} {right:?}");
        assert!(right.right() <= band.right(), "{right:?} in {band:?}");
    }

    #[test]
    fn a_component_from_a_newer_parlo_leaves_a_note_and_a_disabled_setting_nothing() {
        let stage = Stage::new(&[json!({"type": "Stack", "children": [
            {"type": "Hologram"},
            {"type": "Setting", "key": "auto"},
            {"type": "Setting", "key": "model"},
            {"type": "Setting", "key": "locked-by-the-app"}
        ]})]);
        assert!(stage.says("Update Parlo to see this part"));
        assert!(stage.says("auto"));
        assert!(!stage.says("locked-by-the-app"));
    }

    #[test]
    fn a_setting_comes_back_as_what_to_save() {
        let mut stage = Stage::new(&[json!({"type": "Stack", "children": [
            {"type": "Setting", "key": "model"},
            {"type": "Setting", "key": "auto"}
        ]})]);
        let model = stage.rect(stage.control(0, 0));
        stage.click(model.center());
        let state = stage.ctx.memory(|memory| memory.focused());
        assert_eq!(state, None);
        // The switch, at the start of the line under it.
        stage.click(pos2(model.left() + 12.0, model.bottom() + 14.0));
        let used: Vec<_> = stage.used.iter().map(|used| used.action.clone()).collect();
        assert_eq!(
            used,
            [
                Used::OpenSetting("model".into()),
                Used::Set {
                    setting: "auto".into(),
                    on: false
                }
            ]
        );
    }

    fn message_rows(keeper: &Keeper, key: &UiKey) -> Rows {
        let items = Ask::new(Anchor::MessageMenu, key, &|_, _| true, &print);
        let bands = Ask::new(Anchor::MessageBand, key, &|_, _| true, &print);
        rows(
            Locale::English,
            &Words::default(),
            Anchor::MessageMenu,
            key,
            keeper.items(&items, &|_, _| true),
            keeper.bands(&bands),
            &|_, _| true,
        )
    }

    #[test]
    fn a_messages_menu_repeats_its_bands_buttons_and_links() {
        let mut stage = Stage::new(&[json!({"type": "Stack", "children": [
            {"type": "Text", "markup": "See https://example.com and https://example.com"},
            {"type": "Button", "label": "Try again", "action": "transcribe"},
            {"type": "Button", "label": "Copy", "action": "copy"}
        ]})]);
        set(
            &mut stage.keeper,
            Anchor::MessageMenu,
            UiKey::Default(Star::Star),
            &json!({"items": [
                {"label": "Try again", "action": "transcribe", "icon": "refresh-cw"},
                {"label": "Later", "action": "later", "icon": "from-a-newer-parlo"},
                {"setting": "auto"}
            ]}),
        );
        let rows = message_rows(&stage.keeper, &UiKey::Message(message("m0")));
        let [group] = rows.0.as_slice() else {
            panic!("one plugin, one group: {rows:?}");
        };
        assert_eq!(group.name, "Voice notes");
        let listed: Vec<_> = group
            .rows
            .iter()
            .map(|row| (row.label.as_str(), row.icon))
            .collect();
        assert_eq!(
            listed,
            [
                ("Try again", Icon::Refresh),
                ("Later", Icon::Puzzle),
                ("auto", Icon::SquareCheck),
                (
                    "Open \u{2068}https://example.com\u{2069}",
                    Icon::ExternalLink
                ),
                ("Copy", Icon::Puzzle),
            ]
        );
        assert!(matches!(
            &group.rows[4].choice,
            Choice::Use(Anchor::MessageBand, _)
        ));
        // A band's button is told by its plugin too, for the band is not there.
        assert_eq!(group.rows[4].shown(), with_name("Copy", "Voice notes"));
        assert_eq!(group.rows[0].shown(), "Try again");
    }

    /// The menu of a chat or of a message, open, with rows of Parlo's before and
    /// after.
    struct OpenedMenu {
        anchor: Anchor,
        ctx: egui::Context,
        keeper: Keeper,
        size: egui::Vec2,
        said: Vec<(String, Option<String>, Rect)>,
        used: Option<Interaction>,
        gathered: usize,
        /// When the last frame wanted the next one.
        next: std::time::Duration,
    }

    impl OpenedMenu {
        fn popup() -> Id {
            Id::unique("menu")
        }

        /// `plugins`: the name and the menu of each, whose id is `p` and its
        /// place.
        fn open(anchor: Anchor, size: egui::Vec2, plugins: &[(&str, Value)]) -> Self {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            theme::apply(&ctx, &Palette::dark());
            ctx.enable_accesskit();
            let mut menu = Self {
                anchor,
                ctx,
                keeper: Keeper::default(),
                size,
                said: Vec::new(),
                used: None,
                gathered: 0,
                next: std::time::Duration::ZERO,
            };
            for (at, (name, items)) in plugins.iter().enumerate() {
                menu.keeper.enable(&format!("p{at:02}"), name);
                menu.set(at, items);
            }
            egui::Popup::open_id(&menu.ctx, Self::popup());
            menu.rest();
            menu
        }

        fn set(&mut self, plugin: usize, items: &Value) {
            let menu = json!({"items": items}).to_string();
            let drawing = tree::parse(self.anchor, &menu).unwrap();
            self.keeper
                .set(
                    &format!("p{plugin:02}"),
                    self.anchor,
                    UiKey::Default(Star::Star),
                    Some(drawing),
                    Keep::Session,
                    None,
                )
                .unwrap();
        }

        fn frame(&mut self, events: Vec<Event>) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            };
            let anchor = self.anchor;
            let key = match anchor {
                Anchor::MessageMenu => UiKey::Message(message("m0")),
                _ => UiKey::Chat(ChatRef {
                    account: "1".into(),
                    chat: "ada".into(),
                }),
            };
            let (keeper, used, gathered) = (&self.keeper, &mut self.used, &mut self.gathered);
            let mut gather = |key: &UiKey| {
                *gathered += 1;
                let holds = |_: &str, _: &_| true;
                let ask = |anchor| Ask::new(anchor, key, &|_, _| true, &print);
                rows(
                    Locale::English,
                    &Words::default(),
                    anchor,
                    key,
                    keeper.items(&ask(anchor), &holds),
                    std::iter::empty(),
                    &holds,
                )
            };
            let (palette, locale) = (Palette::dark(), Locale::English);
            let mut output = self.ctx.run_ui(input, |ui| {
                let trigger = Rect::from_min_size(Pos2::ZERO, vec2(20.0, 20.0));
                let button = ui.interact(trigger, Id::unique("more"), Sense::click());
                let actions = &mut Vec::new();
                let now = if anchor == Anchor::MessageMenu {
                    let popup = egui::Popup::menu(&button)
                        .id(Self::popup())
                        .open_memory(None)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .width(120.0);
                    let shown = popup.show(|ui| {
                        widgets::menu_item(ui, &palette, None, "Before");
                        widgets::menu_separator(ui, &palette);
                        let now = message_menu(ui, &palette, locale, &key, &mut gather, actions);
                        widgets::menu_item(ui, &palette, None, "After");
                        now
                    });
                    shown.and_then(|shown| shown.inner)
                } else {
                    let menu = fastframe_ui::Menu::new().id(Self::popup());
                    let shown = menu.show(&button, |menu| {
                        menu.item("Before");
                        let now = chat_menu(menu, &palette, locale, &key, &mut gather, actions);
                        menu.item("After");
                        menu::hold_submenu(menu);
                        now
                    });
                    shown.flatten()
                };
                *used = now.or(used.take());
            });
            self.next = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            output.textures_delta.clear();
            let update = output.platform_output.accesskit_update.take().unwrap();
            let mut said: Vec<_> = update
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let label = node.label().or(node.value())?.to_owned();
                    let at = node.bounds().unwrap_or_default();
                    let at = Rect::from_min_max(
                        pos2(at.x0 as f32, at.y0 as f32),
                        pos2(at.x1 as f32, at.y1 as f32),
                    );
                    Some((label, node.description().map(str::to_owned), at))
                })
                .collect();
            said.sort_by(|one, other| one.2.top().total_cmp(&other.2.top()));
            self.said = said;
        }

        fn rest(&mut self) {
            // As long as a list takes to scroll to a row.
            for _ in 0..40 {
                self.frame(Vec::new());
            }
        }

        fn at(&self, label: &str) -> Option<Rect> {
            let found = self.said.iter().find(|(said, ..)| said == label);
            found.map(|(.., at)| *at)
        }

        fn labels(&self) -> Vec<&str> {
            self.said.iter().map(|(said, ..)| said.as_str()).collect()
        }

        /// Takes the pointer to the middle of a row, a step at a time.
        fn point(&mut self, label: &str) {
            let to = self
                .at(label)
                .unwrap_or_else(|| panic!("{label}: {:?}", self.said));
            let from = self.ctx.input(|input| input.pointer.latest_pos());
            let from = from.unwrap_or(to.center() - vec2(8.0, 0.0));
            for step in 1_u8..=8 {
                let at = from.lerp(to.center(), f32::from(step) / 8.0);
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.rest();
        }

        fn click(&mut self, label: &str) {
            self.point(label);
            let pos = self.at(label).unwrap().center();
            for pressed in [true, false] {
                self.frame(vec![Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }]);
            }
        }

        fn press(&mut self, key: Key) {
            // As the app notes it.
            self.ctx
                .data_mut(|data| data.insert_temp(theme::keyboard_focus_id(), true));
            for pressed in [true, false] {
                self.frame(vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]);
            }
            self.rest();
        }

        fn focused(&self) -> Option<Rect> {
            let focused = self.ctx.memory(|memory| memory.focused())?;
            self.ctx
                .read_response(focused)
                .map(|response| response.rect)
        }

        fn is_open(&self) -> bool {
            egui::Popup::is_id_open(&self.ctx, Self::popup())
        }
    }

    fn action(label: &str) -> Value {
        json!({"label": label, "action": label})
    }

    const MENUS: [Anchor; 2] = [Anchor::ChatMenu, Anchor::MessageMenu];

    #[test]
    fn a_menu_has_one_entry_for_all_plugins_and_no_titles_inside() {
        for anchor in MENUS {
            let mut menu = OpenedMenu::open(
                anchor,
                vec2(900.0, 700.0),
                &[
                    (
                        "Voice notes",
                        json!([
                            {"heading": "Ours"}, action("Listen"),
                            {"label": "More", "items": [{"heading": "Deep"}, action("Deeper")]}
                        ]),
                    ),
                    ("Only a title", json!([{"heading": "Nothing else"}])),
                    (
                        "Lists",
                        json!([action("Add to a list"), action("My lists")]),
                    ),
                ],
            );
            assert_eq!(menu.labels(), ["Before", "Plugins", "After"]);
            let gap = |menu: &OpenedMenu, over: &str, under: &str| {
                menu.at(under).unwrap().top() - menu.at(over).unwrap().bottom()
            };
            let line = gap(&menu, "Before", "Plugins");

            assert_eq!(line, gap(&menu, "Plugins", "After"));

            menu.point("Plugins");
            let rows = ["Listen", "More", "Add to a list", "My lists"];
            for pair in rows.windows(2) {
                assert!(gap(&menu, pair[0], pair[1]) < line, "{:?}", menu.said);
            }
            for title in ["Voice notes", "Lists", "Ours", "Nothing else"] {
                assert!(menu.at(title).is_none(), "{:?}", menu.said);
            }
            // Whose each is, is said all the same.
            let whose = |menu: &OpenedMenu, label: &str| {
                let found = menu.said.iter().find(|(said, ..)| said == label);
                found.unwrap().1.clone()
            };
            assert_eq!(whose(&menu, "Listen").as_deref(), Some("Voice notes"));
            assert_eq!(whose(&menu, "My lists").as_deref(), Some("Lists"));
            menu.point("Listen");
            for _ in 0..60 {
                menu.frame(Vec::new());
            }
            assert!(
                menu.at("Voice notes").is_some(),
                "on hover: {:?}",
                menu.said
            );
            // In a submenu of its own a title stays.
            menu.point("More");
            assert!(menu.at("Deep").is_some() && menu.at("Deeper").is_some());
            // Back to a row of Parlo's, the submenu goes.
            menu.point("After");
            assert_eq!(menu.labels(), ["Before", "Plugins", "After"]);
        }
    }

    #[test]
    fn a_menu_has_nothing_of_plugins_without_rows() {
        for anchor in MENUS {
            let bare = OpenedMenu::open(anchor, vec2(900.0, 700.0), &[]);
            let titles = [("Only a title", json!([{"heading": "Nothing else"}]))];
            for menu in [
                &bare,
                &OpenedMenu::open(anchor, vec2(900.0, 700.0), &titles),
            ] {
                assert_eq!(menu.labels(), ["Before", "After"]);
                let gap = menu.at("After").unwrap().top() - menu.at("Before").unwrap().bottom();
                // The line before the plugins of a message is always there.
                let line = if anchor == Anchor::MessageMenu {
                    25.0
                } else {
                    10.0
                };
                assert!(gap < line, "a line is left over: {gap}");
            }
        }
    }

    #[test]
    fn rows_of_the_same_label_have_their_plugins_name_behind() {
        for anchor in MENUS {
            let mut menu = OpenedMenu::open(
                anchor,
                vec2(900.0, 700.0),
                &[
                    ("Promises", json!([action("Reminders"), action("Own")])),
                    ("Follow up", json!([action("Reminders")])),
                ],
            );
            menu.point("Plugins");
            let named = |name| with_name("Reminders", name);
            assert!(menu.at("Reminders").is_none() && menu.at("Own").is_some());
            assert!(menu.at(&named("Promises")).is_some());
            menu.click(&named("Follow up"));
            let used = menu.used.take().unwrap();
            assert_eq!(used.plugin, "p01");
            assert_eq!(used.action, Used::Action("Reminders".into()));
        }
    }

    /// Each plugin's rows as the many made-up ones have them.
    fn many(count: usize) -> Vec<(String, Value)> {
        (0..count)
            .map(|at| {
                let inside = [action(&format!("In {at} a")), action(&format!("In {at} b"))];
                let items = json!([
                    action(&format!("Do {at}")), {"label": format!("Open {at}"), "items": inside}
                ]);
                (format!("Plugin {at}"), items)
            })
            .collect()
    }

    #[test]
    fn a_choice_three_levels_deep_reaches_its_plugin_and_closes_the_menu() {
        for anchor in MENUS {
            let plugins = many(5);
            let plugins: Vec<_> = plugins
                .iter()
                .map(|(name, it)| (&**name, it.clone()))
                .collect();
            // Once with room beside each level, once with none on the right.
            for width in [900.0, 330.0] {
                let mut menu = OpenedMenu::open(anchor, vec2(width, 500.0), &plugins);
                menu.point("Plugins");
                menu.point("Open 3");
                menu.click("In 3 b");
                let used = menu.used.take().expect("the choice");
                assert_eq!(used.plugin, "p03");
                assert_eq!(used.action, Used::Action("In 3 b".into()));
                menu.rest();
                assert!(!menu.is_open(), "the menu closed");
            }
        }
    }

    #[test]
    fn sixty_plugins_stay_in_a_small_window_and_work_by_keyboard() {
        for anchor in MENUS {
            let plugins = many(60);
            let plugins: Vec<_> = plugins
                .iter()
                .map(|(name, it)| (&**name, it.clone()))
                .collect();
            let mut menu = OpenedMenu::open(anchor, vec2(480.0, 320.0), &plugins);
            let window = Rect::from_min_size(Pos2::ZERO, menu.size);
            menu.press(Key::ArrowDown);
            menu.press(Key::ArrowDown);
            assert_eq!(menu.focused(), menu.at("Plugins"));
            menu.press(Key::ArrowRight);
            assert_eq!(menu.focused(), menu.at("Do 0"));
            // The last one is drawn in view.
            menu.press(Key::ArrowUp);
            let last = menu.at("Open 59").unwrap();
            assert_eq!(menu.focused(), Some(last));
            assert!(window.contains_rect(last), "{last:?}");
            menu.press(Key::Enter);
            let inside = menu.at("In 59 a").unwrap();
            assert_eq!(menu.focused(), Some(inside));
            assert!(window.contains_rect(inside), "{inside:?}");

            // One level at a time.
            menu.press(Key::Escape);
            assert!(menu.at("In 59 a").is_none());
            assert_eq!(menu.focused(), menu.at("Open 59"));
            menu.press(Key::Escape);
            assert!(menu.at("Open 59").is_none());
            assert_eq!(menu.focused(), menu.at("Plugins"));
            assert!(menu.is_open());

            menu.press(Key::ArrowRight);
            menu.press(Key::ArrowUp);
            menu.press(Key::ArrowRight);
            menu.press(Key::ArrowDown);
            menu.press(Key::Enter);
            let used = menu.used.take().expect("the choice");
            assert_eq!(used.plugin, "p59");
            assert_eq!(used.action, Used::Action("In 59 b".into()));
            assert!(!menu.is_open());
            assert!(menu.gathered <= 2, "gathered {} times", menu.gathered);
        }
    }

    /// Nothing that holds the submenu open takes a click meant for a row, however
    /// soon it comes.
    #[test]
    fn a_click_on_another_row_while_a_submenu_is_open_is_not_lost() {
        for anchor in MENUS {
            let ways = [0.0, 3.0, 20.0, 40.0, -20.0];
            for (right, wait) in ways
                .into_iter()
                .flat_map(|right| (0..=11).map(move |wait| (right, wait)))
            {
                let plugins = [(
                    "Lists",
                    json!([action("One"), action("Two"), action("Three")]),
                )];
                let mut menu = OpenedMenu::open(anchor, vec2(900.0, 700.0), &plugins);
                menu.point("Plugins");
                let from = menu.at("Plugins").unwrap().center();
                let to = pos2(from.x + right, menu.at("After").unwrap().center().y);
                for step in 1_u8..=8 {
                    let at = from.lerp(to, f32::from(step) / 8.0);
                    menu.frame(vec![Event::PointerMoved(at)]);
                }
                for _ in 0..wait {
                    menu.frame(Vec::new());
                }
                for pressed in [true, false] {
                    menu.frame(vec![Event::PointerButton {
                        pos: to,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }]);
                }
                menu.rest();
                let told = format!("{anchor:?}, {right} to the right, {wait} frames later");
                assert!(!menu.is_open(), "{told}");
            }
        }
    }

    #[test]
    fn labels_that_look_the_same_keep_the_names_however_long_they_are() {
        let long = "A label that goes on for much longer than the widest menu there can be, \
            and then some more, so that nothing behind it is seen";
        for anchor in MENUS {
            for (one, other) in [
                ("Reminders", "Reminders "),
                ("Reminders", "Remin\u{200b}ders"),
                (long, long),
            ] {
                let plugins = [
                    ("Promises", json!([action(one)])),
                    ("Follow up", json!([action(other)])),
                ];
                let mut menu = OpenedMenu::open(anchor, vec2(420.0, 500.0), &plugins);
                menu.point("Plugins");
                for name in ["Promises", "Follow up"] {
                    let row = menu.said.iter().find(|(said, whose, _)| {
                        said.contains(" · ") && whose.as_deref() == Some(name)
                    });
                    let (said, _, at) = row.unwrap_or_else(|| panic!("{:?}", menu.said));
                    assert!(said.ends_with(&*bidi::isolate(name)), "{said}");
                    let font = theme::regular(14.0);
                    let text = menu.ctx.fonts_mut(|fonts| {
                        fonts.layout_no_wrap(said.clone(), font, Color32::WHITE)
                    });
                    assert!(text.size().x < at.width() - 30.0, "{said} in {at:?}");
                }
            }
        }
    }

    /// The window draws when something happens, and a pointer at rest is nothing.
    #[test]
    fn an_open_submenu_asks_for_no_frame_while_the_pointer_rests() {
        for anchor in MENUS {
            let plugins = [(
                "Lists",
                json!([action("One"), action("Two"), action("Three")]),
            )];
            let mut menu = OpenedMenu::open(anchor, vec2(900.0, 700.0), &plugins);
            let settle = |menu: &mut OpenedMenu| {
                for _ in 0..90 {
                    menu.frame(Vec::new());
                }
            };
            menu.point("Plugins");
            settle(&mut menu);
            assert!(menu.at("Two").is_some(), "{anchor:?}: it stays open");
            assert_eq!(
                menu.next,
                std::time::Duration::MAX,
                "{anchor:?}: on its row"
            );

            // Halfway into the submenu, on another row of the menu.
            let (from, to) = (menu.at("Plugins").unwrap(), menu.at("Three").unwrap());
            let over = menu.at("After").unwrap();
            let way = to.left_bottom() - from.center();
            let halfway = from.center() + way * ((over.center().y - from.center().y) / way.y);
            assert!(over.contains(halfway), "{anchor:?}: {over:?} {halfway:?}");
            for step in 1_u8..=4 {
                let at = from.center().lerp(halfway, f32::from(step) / 4.0);
                menu.frame(vec![Event::PointerMoved(at)]);
            }
            assert!(menu.at("Two").is_some(), "{anchor:?}: on the way");
            settle(&mut menu);
            assert!(menu.at("Two").is_none(), "{anchor:?}: it stopped short");
            assert_eq!(menu.next, std::time::Duration::MAX, "{anchor:?}: halfway");
        }
    }

    #[test]
    fn an_open_submenu_does_not_change() {
        for anchor in MENUS {
            let mut menu = OpenedMenu::open(
                anchor,
                vec2(900.0, 700.0),
                &[("Lists", json!([action("first")]))],
            );
            menu.point("Plugins");
            menu.set(0, &json!([action("second")]));
            menu.rest();
            assert!(menu.at("first").is_some() && menu.at("second").is_none());
            menu.click("first");
            assert_eq!(
                menu.used.take().unwrap().action,
                Used::Action("first".into())
            );
        }
    }
}
