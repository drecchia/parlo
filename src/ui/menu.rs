//! Menu rows as ZapFast writes them, on fastframe-ui's [`Menu`]: an icon,
//! a label, and whether the row can be chosen, or taken focus on to hear why
//! not. fastframe's menu lays the rows out, sizes itself to them, keeps
//! itself and its submenus inside the window, and moves through them with
//! the arrows, Tab and typed letters (folding Arabic alefs as ZapFast did).
//!
//! A focused row shows by its highlight, so ZapFast's central focus ring
//! leaves menu rows alone ([`theme::no_focus_ring_in_layer`]).
//!
//! [`Menu`]: fastframe_ui::Menu

use egui::{Color32, Id, InnerResponse, Rect, Response, Sense, pos2};
use fastframe_ui::{MenuItem, MenuUi};

use crate::theme::{self, Icon};

/// The size icons are handed to a menu at; it paints them at its own.
const ICON: f32 = 16.0;

/// A row; whether it was chosen.
pub fn item(menu: &mut MenuUi<'_>, icon: Option<Icon>, label: &str) -> bool {
    item_enabled(menu, icon, label, true)
}

/// A row that is greyed out and cannot be chosen unless `enabled`.
pub fn item_enabled(menu: &mut MenuUi<'_>, icon: Option<Icon>, label: &str, enabled: bool) -> bool {
    let response = item_response(menu, icon, label, enabled);
    enabled && response.clicked()
}

/// [`item_enabled`]'s response, for a menu that needs the row's id.
pub fn item_response(
    menu: &mut MenuUi<'_>,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
) -> Response {
    item_focusable(menu, icon, label, label, enabled, enabled)
}

/// A row whose name for a screen reader differs from its `label`, such as
/// one that says why it is unavailable.
pub fn item_named(
    menu: &mut MenuUi<'_>,
    icon: Option<Icon>,
    label: &str,
    accessible: &str,
    enabled: bool,
) -> Response {
    item_focusable(menu, icon, label, accessible, enabled, enabled)
}

/// [`item_named`] whose row takes focus even while disabled, so a screen
/// reader reads it and why it is unavailable.
pub fn item_focusable(
    menu: &mut MenuUi<'_>,
    icon: Option<Icon>,
    label: &str,
    accessible: &str,
    enabled: bool,
    focusable: bool,
) -> Response {
    let mut row = MenuItem::new(label)
        .disabled(!enabled)
        .focusable(focusable && !enabled);
    if accessible != label {
        row = row.accessibility_label(accessible);
    }
    let rtl = super::mirror::rtl(menu.ui().ctx());
    if let Some(icon) = icon {
        row = row.icon(super::mirror::icon(icon, rtl).image(Color32::WHITE, ICON));
    }
    // Mirrored, the icon leads from the right.
    let response = match super::mirror::Flip::of(menu.ui(), rtl) {
        Some(flip) => flip.after(|| menu.add(row)),
        None => menu.add(row),
    };
    theme::no_focus_ring_in_layer(menu.ui());
    response
}

/// A row that opens a submenu of the rows `add` adds.
pub fn submenu<R>(
    menu: &mut MenuUi<'_>,
    icon: Icon,
    label: &str,
    add: impl FnOnce(&mut MenuUi<'_>) -> R,
) -> Option<R> {
    submenu_response(menu, icon, label, add).inner
}

/// [`submenu`] with the response of its row.
pub fn submenu_response<R>(
    menu: &mut MenuUi<'_>,
    icon: Icon,
    label: &str,
    add: impl FnOnce(&mut MenuUi<'_>) -> R,
) -> InnerResponse<Option<R>> {
    let rtl = super::mirror::rtl(menu.ui().ctx());
    let row = MenuItem::new(label).icon(super::mirror::icon(icon, rtl).image(Color32::WHITE, ICON));
    // The submenu opens on a layer of its own; only the row is mirrored.
    let shown = match super::mirror::Flip::of(menu.ui(), rtl) {
        Some(flip) => flip.after(|| menu.submenu(row, add)),
        None => menu.submenu(row, add),
    };
    theme::no_focus_ring_in_layer(menu.ui());
    if shown.inner.is_some() {
        let ui = menu.ui();
        let (ctx, pass) = (ui.ctx(), ui.ctx().cumulative_pass_nr());
        if let Some(area) = egui::AreaState::load(ctx, shown.response.id.with("submenu")) {
            let open = Open {
                pass,
                row: shown.response.rect,
                submenu: area.rect(),
            };
            let id = open_id(ui);
            ctx.data_mut(|data| data.insert_temp(id, open));
        }
    }
    shown
}

/// The submenu that is open beside a menu, and the row that opened it.
#[derive(Clone, Copy)]
struct Open {
    pass: u64,
    row: Rect,
    submenu: Rect,
}

fn open_id(ui: &egui::Ui) -> Id {
    ui.layer_id().id.with("open-submenu")
}

/// How much of a pointer's way goes to the side before it is on its way into a
/// submenu: one that goes down the rows trembles a little.
const SIDEWAYS: f32 = 0.2;

/// After the last row of a menu with long submenus: lets the pointer cross its
/// other rows on the way into the one that is open, which fastframe's menu
/// would otherwise close for the first of them.
pub fn hold_submenu(menu: &mut MenuUi<'_>) {
    let ui = menu.ui();
    let pass = ui.ctx().cumulative_pass_nr();
    let Some(open) = ui.data(|data| data.get_temp::<Open>(open_id(ui))) else {
        return;
    };
    if open.pass != pass {
        return;
    }
    let (on_row, moves) = ui.input(|input| {
        let pointer = &input.pointer;
        let Some(at) = pointer.hover_pos() else {
            return (false, false);
        };
        let side = (open.submenu.center().x - at.x).signum();
        let moves = pointer.direction().x * side >= SIDEWAYS
            && pointer.is_moving_towards_rect(&open.submenu);
        (open.row.contains(at), moves)
    });
    let pressing = ui.input(|input| input.pointer.any_down());
    let holds = (on_row || moves) && !pressing && !LatePress::waits(ui.ctx());
    let held_id = open_id(ui).with("held");
    let held = ui.data_mut(|data| {
        let before = data.get_temp::<bool>(held_id).unwrap_or(false);
        data.insert_temp(held_id, holds);
        before
    });
    // The rows feel the pointer again a frame after it stops or turns away. At
    // rest on the row that opened the submenu nothing is to come.
    if moves || held && !holds {
        ui.ctx().request_repaint();
    }
    if !holds {
        return;
    }
    // Over the rows, so that they do not feel the pointer.
    let all = ui.clip_rect();
    let above = Rect::from_min_max(all.min, pos2(all.right(), open.row.top()));
    let below = Rect::from_min_max(pos2(all.left(), open.row.bottom()), all.max);
    for (rect, side) in [(above, "above"), (below, "below")] {
        ui.interact(rect, open_id(ui).with(side), Sense::CLICK);
    }
    ui.ctx().add_plugin(LatePress::default());
    ui.data_mut(|data| data.insert_temp(LatePress::held_id(), pass));
}

/// Gives a press to the row under it. egui decides what a press is on by what
/// was there a frame before, which [`hold_submenu`] may have covered: such a
/// press waits for the next frame, where nothing is.
#[derive(Default)]
struct LatePress {
    /// What came from the press on, and in which window.
    late: Option<(egui::ViewportId, Vec<egui::Event>)>,
}

impl LatePress {
    /// The pass rows were last covered in.
    fn held_id() -> Id {
        Id::unique("menu-rows-covered")
    }

    fn waits_id() -> Id {
        Id::unique("menu-press-waits")
    }

    /// Whether a press waits for the rows to be free.
    fn waits(ctx: &egui::Context) -> bool {
        ctx.data(|data| data.get_temp::<bool>(Self::waits_id()).unwrap_or(false))
    }
}

impl egui::Plugin for LatePress {
    fn debug_name(&self) -> &'static str {
        "a press on covered menu rows"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let Some((_, late)) = self
            .late
            .take_if(|(window, _)| *window == input.viewport_id)
        {
            input.events.splice(0..0, late);
            ctx.data_mut(|data| data.remove::<bool>(Self::waits_id()));
            return;
        }
        let covered = ctx.data(|data| data.get_temp::<u64>(Self::held_id()));
        if covered.is_none_or(|pass| pass + 1 < ctx.cumulative_pass_nr()) {
            return;
        }
        let is_press =
            |event: &egui::Event| matches!(event, egui::Event::PointerButton { pressed: true, .. });
        if let Some(at) = input.events.iter().position(is_press) {
            self.late = Some((input.viewport_id, input.events.split_off(at)));
            ctx.data_mut(|data| data.insert_temp(Self::waits_id(), true));
            ctx.request_repaint();
        }
    }
}
