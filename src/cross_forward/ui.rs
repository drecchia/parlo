//! Parlo (fork): the Forward dialog's account picker. With two or more
//! accounts linked it sits above the search: one chip per account, its
//! picture and name, the account on screen picked when the dialog opens.
//! Picking another lists that account's chats; the chips are a radio group
//! reached with Tab and chosen with Enter or Space, as the dialog's rows are.

use egui::{Sense, Stroke, pos2, vec2};

use super::i18n;
use crate::app::App;
use crate::fork_text::{self, TipExt};
use crate::model::{AccountId, Action};
use crate::theme;

/// Height of an account chip.
const CHIP: f32 = 30.0;
/// The account picture inside a chip.
const AVATAR: f32 = 20.0;
/// The height below the title from which the picker's notes are shown.
const ROOMY: f32 = 300.0;

/// Stable id of an account's chip, for tests and the demo.
#[cfg(any(test, feature = "demo"))]
pub fn chip_id(account: &AccountId) -> egui::Id {
    egui::Id::unique(("cross-forward-account", account.as_str()))
}

/// The layout test's check of the demo's picker pages: the chips drawn in
/// the window, and the pick or the block each page shows.
#[cfg(test)]
pub(crate) fn check_demo(app: &App, ctx: &egui::Context, page: &str) {
    if !page.contains("forward-account") {
        return;
    }
    let viewport = ctx.content_rect();
    for index in app.cross_forward_accounts() {
        let rect = ctx
            .data(|data| data.get_temp::<egui::Rect>(chip_id(&app.accounts[index].id)))
            .unwrap_or_else(|| panic!("{page}: chip {index} not drawn"));
        assert!(
            rect.is_positive() && viewport.expand(1.0).contains_rect(rect),
            "{page}: chip {index} {rect:?} outside {viewport:?}"
        );
    }
    if page.contains("forward-account-blocked") {
        assert!(
            !app.cross_forward_blockers().is_empty(),
            "{page}: no blocker"
        );
        assert_eq!(app.cross_forward_target(), None, "{page}");
    } else {
        assert_eq!(app.cross_forward_target(), Some(1), "{page}");
    }
}

/// One account as the picker shows it.
struct Entry {
    id: AccountId,
    name: String,
    me: String,
    picture: Option<std::path::PathBuf>,
    picked: bool,
    /// Why it cannot be picked, when it cannot.
    blocked: Option<String>,
}

fn entries(app: &mut App) -> Vec<Entry> {
    let locale = app.locale;
    let picked = app.cross_forward_target().unwrap_or(app.active);
    let blockers = app.cross_forward_blockers();
    let blocked = (!blockers.is_empty()).then(|| {
        i18n::gettext(locale, "Can't be sent to another account: {kinds}")
            .replace("{kinds}", &super::app::kinds_text(locale, &blockers))
    });
    let active = app.active;
    app.cross_forward_accounts()
        .into_iter()
        .map(|index| {
            let account = &mut app.accounts[index];
            let me = account.me.clone().unwrap_or_default();
            let picture = (!me.is_empty()).then(|| account.avatar(&me)).flatten();
            Entry {
                id: account.id.clone(),
                name: account.display_label(locale),
                me,
                picture,
                picked: index == picked,
                blocked: blocked.clone().filter(|_| index != active),
            }
        })
        .collect()
}

/// A pick whose account went away lists the account on screen again, with
/// its recipients cleared and a toast saying why (`App::set_forward_account`).
pub(crate) fn reset_stale(app: &mut App) {
    if app.cross_forward.picked.is_some() && app.cross_forward_target().is_none() {
        let own = app.account().id.clone();
        app.actions.push(Action::SetForwardAccount(own));
    }
}

/// Draws the picker, when there is more than one account to pick.
pub(crate) fn account_picker(app: &mut App, ui: &mut egui::Ui) {
    reset_stale(app);
    if app.cross_forward_accounts().len() < 2 {
        return;
    }
    let palette = app.palette;
    let entries = entries(app);
    // The notes take two lines each; in a short window the list of chats
    // keeps the room, and the notes stay in the chips' tooltips.
    let roomy = ui.available_height() >= ROOMY;
    let note = app.cross_forward_target().map(|index| {
        i18n::gettext(
            app.locale,
            "Sent from {account} as a new message, without the Forwarded label",
        )
        .replace("{account}", &app.accounts[index].display_label(app.locale))
    });
    let blocked = entries.iter().find_map(|entry| entry.blocked.clone());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.allocate_ui_with_layout(
            vec2(0.0, CHIP),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                theme::text(
                    ui,
                    i18n::gettext(app.locale, "Send from"),
                    theme::regular(13.0),
                    palette.secondary,
                );
            },
        );
        for entry in &entries {
            let chip = ui
                .add_enabled_ui(entry.blocked.is_none(), |ui| account_chip(app, ui, entry))
                .inner;
            let chip = match (&entry.blocked, &note) {
                (Some(why), _) => chip.disabled_tip(why),
                (None, Some(note)) if entry.picked && !roomy => chip.tip(note),
                _ => chip,
            };
            if chip.clicked() && !entry.picked && entry.blocked.is_none() {
                app.actions
                    .push(Action::SetForwardAccount(entry.id.clone()));
            }
        }
    });
    // Said in words too: a disabled chip takes no focus, so its tooltip
    // never reaches the keyboard. The note gives way in a short window.
    for text in [blocked, note.filter(|_| roomy)].into_iter().flatten() {
        ui.add(fork_text::label(
            ui,
            egui::RichText::new(text)
                .font(theme::regular(12.5))
                .color(palette.secondary),
        ));
    }
    ui.add_space(6.0);
}

/// One account's chip: its picture and name, filled while picked.
fn account_chip(app: &App, ui: &mut egui::Ui, entry: &Entry) -> egui::Response {
    let palette = app.palette;
    let enabled = ui.is_enabled();
    let color = if !enabled {
        palette.secondary.gamma_multiply(0.6)
    } else if entry.picked {
        palette.accent
    } else {
        palette.text
    };
    let name =
        egui::text::LayoutJob::simple_singleline(entry.name.clone(), theme::medium(13.0), color);
    let text = crate::bidi::layout_job(ui, name);
    let width = 6.0 + AVATAR + 6.0 + text.size().x + 12.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, CHIP), Sense::click());
    #[cfg(any(test, feature = "demo"))]
    ui.ctx()
        .data_mut(|data| data.insert_temp(chip_id(&entry.id), rect));
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, CHIP / 2.0);
    response.widget_info(|| {
        let label = match &entry.blocked {
            Some(why) => format!("{}, {why}", entry.name),
            None => entry.name.clone(),
        };
        egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, entry.picked, label)
    });
    if ui.is_rect_visible(rect) {
        let radius = CHIP / 2.0;
        if entry.picked {
            ui.painter()
                .rect_filled(rect, radius, palette.accent.gamma_multiply(0.18));
        } else {
            if response.hovered() && enabled {
                ui.painter().rect_filled(rect, radius, palette.surface);
            }
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, palette.surface_active),
                egui::StrokeKind::Inside,
            );
        }
        let avatar = egui::Rect::from_center_size(
            pos2(rect.left() + 6.0 + AVATAR / 2.0, rect.center().y),
            egui::Vec2::splat(AVATAR),
        );
        crate::ui::widgets::paint_avatar(
            ui,
            &palette,
            avatar,
            &entry.name,
            &entry.me,
            entry.picture.as_deref(),
        );
        ui.painter().galley(
            pos2(avatar.right() + 6.0, rect.center().y - text.size().y / 2.0),
            text,
            color,
        );
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Chat, Dialog};

    fn render(app: &mut App, ctx: &egui::Context) {
        for _ in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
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
    }

    fn chip(ctx: &egui::Context, account: &AccountId) -> Option<egui::Rect> {
        ctx.data(|data| data.get_temp::<egui::Rect>(chip_id(account)))
    }

    #[test]
    fn the_picker_shows_with_two_accounts_and_draws_the_picked_ones_chats() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path());
        let mut app = App::headless(dirs.clone(), Default::default()).0;
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let here = "15550001111@s.whatsapp.net";
        app.chats.push(Chat::new(here.into(), "Ada".into()));
        app.open_chat = Some(here.into());
        app.dialog = Some(Dialog::Forward {
            chat: here.into(),
            messages: vec!["m1".into()],
        });
        let first = app.account().id.clone();
        render(&mut app, &ctx);
        // One account: no picker.
        assert_eq!(chip(&ctx, &first), None);

        let (mut second, _) = crate::account::Account::detached(
            &dirs,
            AccountId::parse("2").unwrap(),
            Default::default(),
        )
        .unwrap();
        let there = "15550002222@s.whatsapp.net";
        second.chats.push(Chat::new(there.into(), "Grace".into()));
        let other = second.id.clone();
        app.accounts.push(second);
        render(&mut app, &ctx);
        let (Some(mine), Some(theirs)) = (chip(&ctx, &first), chip(&ctx, &other)) else {
            panic!("both accounts have a chip");
        };
        assert!(mine.right() <= theirs.left());
        let row = |ctx: &egui::Context, id: &str| {
            ctx.data(|data| {
                data.get_temp::<egui::Rect>(egui::Id::unique(("forward-recipient", id)))
            })
        };
        assert!(row(&ctx, here).is_some_and(|row| row.top() > mine.bottom()));

        app.cross_forward.picked = Some((first, other));
        let ctx = egui::Context::default();
        app.attach(&ctx);
        render(&mut app, &ctx);
        // The other account's chats, and the account on screen kept after.
        assert!(row(&ctx, there).is_some());
        assert!(row(&ctx, here).is_none());
        assert_eq!(app.active, 0);
    }
}
