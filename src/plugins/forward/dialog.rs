//! Draws what plugins add to upstream's Forward dialog: the accounts to send
//! from, rows of their own with a second step, and the wait for the plugin.
//!
//! A chip of another account lists that account's chats with upstream's own
//! code: while the dialog is drawn, that account is the active one.

use egui::{Sense, Stroke, pos2, vec2};

use super::super::authorize::{Place, Thing};
use super::super::host::forwards::Forwarding;
use super::super::text::{fork_tr, fork_words};
use super::super::types::{
    AccountState, ChatRef, Destination, ForwardConfirmed, ForwardTo, Label, draft,
};
use super::super::window::{Desk, label_text};
use super::super::{content, forward};
use super::{Chip, Selected};
use crate::app::App;
use crate::fork_text::{self, TipExt as _};
use crate::i18n::{Locale, gettext};
use crate::model::{self, Action, Dialog};
use crate::theme;
use crate::ui::{mirror, widgets};

const CHIP: f32 = 30.0;
const AVATAR: f32 = 20.0;
/// The height below the title from which the notes are shown.
const ROOMY: f32 = 300.0;
/// Bytes of a label once it is filled in.
const MOST: usize = 1_024;

/// What is picked in the dialog that is open.
#[derive(Default)]
pub(crate) struct Picked {
    /// The plugin and its row; none for the host's own forward.
    row: Option<(String, String)>,
    /// It stays after Back and for another row.
    prompt: String,
    /// The account on screen while another one is drawn.
    shown: Option<usize>,
}

/// A row as this selection finds it.
pub(crate) struct Choice {
    pub plugin: String,
    pub row: Destination,
    /// Its label, or the name of its account.
    pub name: String,
    pub note: Option<String>,
    /// Why it does not take these messages.
    pub refused: Option<String>,
}

/// What the dialog asks a row of a message.
pub(crate) fn selected(message: &model::Message) -> Selected<'static> {
    let once = matches!(
        message.content,
        model::Content::PhoneOnly {
            view_once: true,
            ..
        }
    );
    Selected {
        kind: content::kind(&message.content),
        view_once: once,
        size: message.content.media().map(|media| media.size),
    }
}

/// The rows of every plugin for this selection, those of accounts first and in
/// the accounts' order.
pub(in crate::plugins) fn choices(
    desk: &Desk,
    locale: Locale,
    on_screen: &str,
    messages: &[Selected<'_>],
) -> Vec<Choice> {
    let set = desk.destinations();
    if set.is_empty() {
        return Vec::new();
    }
    let shared = &desk.shared;
    let accounts = shared.known_accounts();
    let linked: Vec<String> = accounts
        .iter()
        .filter(|account| {
            !matches!(
                account.state,
                AccountState::NeedsLinking | AccountState::LoggedOut | AccountState::Failed
            )
        })
        .map(|account| account.account.clone())
        .collect();
    let may = |plugin: &str, row: &Destination| {
        let account = row.account.as_deref().unwrap_or(on_screen);
        let thing = Thing::Tree(draft::FORWARD_DESTINATION);
        shared
            .live(plugin)
            .is_some_and(|live| shared.allow(&live, thing, Place::Account(account)).is_ok())
    };
    let rows: Vec<(&str, &Destination)> = set
        .iter()
        .map(|(plugin, row)| (plugin.as_str(), row))
        .filter(|(plugin, row)| may(plugin, row))
        .collect();
    let of_accounts = forward::chips(&linked, on_screen, &rows)
        .into_iter()
        .filter_map(|chip| match chip {
            Chip::Plugin { plugin, row } => Some((plugin, row)),
            Chip::OnScreen { .. } => None,
        });
    let others = rows
        .iter()
        .copied()
        .filter(|(_, row)| row.account.is_none());
    of_accounts
        .chain(others)
        .map(|(plugin, row)| {
            let name = row.account.as_ref().and_then(|id| {
                let mut accounts = accounts.iter();
                accounts.find(|account| account.account == *id)
            });
            let account = name.map_or("", |account| &account.name);
            let say = |label: &Label| words(desk, locale, plugin, label);
            Choice {
                plugin: plugin.to_owned(),
                name: match &row.label {
                    Some(label) if row.account.is_none() => say(label),
                    _ => account.to_owned(),
                },
                note: forward::note(row, account).as_ref().map(say),
                refused: forward::refusal(row, account, messages).as_ref().map(say),
                row: row.clone(),
            }
        })
        .collect()
}

/// A label of the plugin's in which the host may have filled in words of its
/// own.
pub(in crate::plugins) fn words(
    desk: &Desk,
    locale: Locale,
    plugin: &str,
    label: &Label,
) -> String {
    let live = desk.shared.live(plugin);
    let translate = |source: &str| {
        let said = live
            .as_ref()
            .and_then(|live| live.translated(locale, source));
        said.or_else(|| fork_words(locale, source))
            .map(str::to_owned)
    };
    label_text(locale, label, &translate, MOST)
}

/// Makes the picked account the active one while the dialog is drawn.
pub(crate) fn enter(app: &mut App) {
    let target = app.forward_target();
    if let Some(target) = target {
        app.plugins.forward.shown = Some(std::mem::replace(&mut app.active, target));
    }
}

pub(crate) fn leave(app: &mut App) {
    if let Some(shown) = app.plugins.forward.shown.take() {
        app.active = shown;
    }
}

impl App {
    /// The account on screen, also while another one is drawn.
    fn forward_source(&self) -> usize {
        self.plugins.forward.shown.unwrap_or(self.active)
    }

    /// The rows for what is being forwarded.
    fn forward_choices(&self) -> Vec<Choice> {
        let (Some(desk), Some(Dialog::Forward { chat, messages })) =
            (self.plugins.desk(), &self.dialog)
        else {
            return Vec::new();
        };
        let account = &self.accounts[self.forward_source()];
        let known = account.conversations.get(chat);
        let selected: Vec<_> = messages
            .iter()
            .filter_map(|id| known?.message(id))
            .map(selected)
            .collect();
        choices(desk, self.locale, &account.id.0, &selected)
    }

    fn forward_choice(&self) -> Option<Choice> {
        let (plugin, row) = self.plugins.forward.row.as_ref()?;
        self.forward_choices()
            .into_iter()
            .find(|choice| choice.plugin == *plugin && choice.row.id == *row)
    }

    /// The account of the picked chip.
    fn forward_target(&self) -> Option<usize> {
        self.plugins.forward.row.as_ref()?;
        let account = self.forward_choice()?.row.account?;
        self.accounts.iter().position(|known| known.id.0 == account)
    }

    fn pick_forward(&mut self, row: Option<(String, String)>) {
        if self.plugins.forward.row == row {
            return;
        }
        self.plugins.forward.row = row;
        self.forward_recipients.clear();
        self.forward_reviewing = false;
        // Ids repeat across accounts, and names do not.
        self.forward_titles.borrow_mut().clear();
        if let Some(host) = self.plugins.host() {
            host.forget_forward();
        }
    }

    /// Whether the plugin still has the last confirmation.
    fn forward_waits(&self) -> bool {
        let state = self.plugins.host().and_then(|host| host.forwarding());
        matches!(state, Some((Forwarding::Waiting | Forwarding::Taken, _)))
    }

    /// Ticks a chat of the picked account. Whether there is one.
    pub(crate) fn plugin_forward_toggle(&mut self, id: &str) -> bool {
        if self.plugins.forward.row.is_none() {
            return false;
        }
        let Some(choice) = self.forward_choice() else {
            return true;
        };
        if self.forward_waits() || self.forward_reviewing || choice.refused.is_some() {
            return true;
        }
        if self.forward_recipients.iter().any(|known| known == id) {
            self.forward_recipients.retain(|known| known != id);
            return true;
        }
        let chat = ChatRef {
            account: choice.row.account.unwrap_or_default(),
            chat: id.to_owned(),
        };
        let may = self
            .plugins
            .host()
            .is_some_and(|host| host.may_forward(&choice.plugin, &chat));
        if !may {
            let text = fork_tr(self.locale, "The plugin may not use this chat.");
            self.toast(text);
        } else if !self.may_forward_to(id) {
            // It changed since it was drawn.
        } else if self.forward_limit == 1 {
            self.forward_recipients = vec![id.to_owned()];
        } else if self.forward_recipients.len() < self.forward_limit {
            self.forward_recipients.push(id.to_owned());
        }
        true
    }

    /// Whether a chat of the picked account takes messages.
    fn may_forward_to(&mut self, id: &str) -> bool {
        enter(self);
        let chat = self.chat(id);
        let may = chat.is_some_and(crate::ui::dialogs::forwardable) && !self.blocklist.contains(id);
        leave(self);
        may
    }

    /// Hands the plugin what the user confirmed. Whether a row of a plugin's is
    /// picked; else the host forwards.
    pub(crate) fn plugin_forward_confirm(&mut self) -> bool {
        if self.plugins.forward.row.is_none() {
            return false;
        }
        let (Some(choice), Some(Dialog::Forward { chat, messages })) =
            (self.forward_choice(), self.dialog.clone())
        else {
            return true;
        };
        if self.forward_waits() || choice.refused.is_some() || messages.is_empty() {
            return true;
        }
        let mut to = Vec::new();
        if let Some(account) = &choice.row.account {
            let count = self.forward_recipients.len();
            if count == 0 || count > self.forward_limit || (count > 1 && !self.forward_reviewing) {
                return true;
            }
            let picked = self.forward_recipients.clone();
            let left: Vec<String> = picked
                .into_iter()
                .filter(|id| self.may_forward_to(id))
                .collect();
            if left.len() != count {
                self.forward_recipients = left;
                self.forward_reviewing = false;
                let gone = gettext(self.locale, "A selected chat is no longer writable");
                self.toast_error(gone.into_owned());
                return true;
            }
            enter(self);
            for id in left {
                let title = self.chat(&id).map(|chat| self.chat_title(chat));
                to.push(ForwardTo {
                    title: title.unwrap_or_default(),
                    chat: ChatRef {
                        account: account.clone(),
                        chat: id,
                    },
                });
            }
            leave(self);
        }
        let mut messages = messages;
        if let Some(known) = self.conversations.get(&chat) {
            let at = |id: &String| known.messages.iter().position(|message| message.id == *id);
            messages.sort_by_key(|id| at(id).unwrap_or(usize::MAX));
        }
        let forward = ForwardConfirmed {
            row: choice.row.id,
            from: ChatRef {
                account: self.account().id.0.clone(),
                chat,
            },
            messages,
            to,
            prompt: choice.row.prompt.map(|prompt| {
                let most = usize::try_from(prompt.max).unwrap_or(usize::MAX);
                self.plugins.forward.prompt.chars().take(most).collect()
            }),
        };
        if let Some(host) = self.plugins.host() {
            host.confirm_forward(&choice.plugin, forward);
        }
        true
    }

    /// Closes the dialog once the plugin has it, and forgets what was picked in
    /// one that was closed.
    pub(in crate::plugins) fn tend_forward(&mut self, ctx: &egui::Context) {
        let Some(host) = self.plugins.host().cloned() else {
            return;
        };
        if !matches!(self.dialog, Some(Dialog::Forward { .. })) {
            let picked = &mut self.plugins.forward;
            if picked.row.is_some() || !picked.prompt.is_empty() {
                *picked = Picked::default();
                host.forget_forward();
            }
            return;
        }
        match host.forwarding() {
            Some((Forwarding::Taken, _)) => {
                host.forget_forward();
                self.plugins.forward = Picked::default();
                self.selection = None;
                self.actions.push(Action::CloseDialog);
            }
            Some((Forwarding::Waiting, Some(until))) => ctx.request_repaint_after(until),
            _ => {}
        }
    }
}

/// "Send from", when a plugin can send from another account. Before the search.
pub(crate) fn accounts(app: &mut App, ui: &mut egui::Ui) {
    let choices = app.forward_choices();
    let picked = app.plugins.forward.row.clone();
    let there = |(plugin, row): &(String, String)| {
        let mut choices = choices.iter();
        choices.any(|choice| choice.plugin == *plugin && choice.row.id == *row)
    };
    if picked.as_ref().is_some_and(|picked| !there(picked)) {
        // Its account or its plugin went away.
        app.pick_forward(None);
    }
    let of_accounts: Vec<&Choice> = choices
        .iter()
        .filter(|choice| choice.row.account.is_some())
        .collect();
    if of_accounts.is_empty() {
        said(app, ui);
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let roomy = ui.available_height() >= ROOMY;
    let waits = app.forward_waits();
    let source = app.forward_source();
    let (mut pick, mut note, mut refused) = (None, None, None);
    mirror::horizontal(ui, locale.rtl(), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        theme::text(
            ui,
            fork_tr(locale, "Send from"),
            theme::regular(13.0),
            palette.secondary,
        );
        for index in 0..app.accounts.len() {
            let id = app.accounts[index].id.0.clone();
            let choice = of_accounts
                .iter()
                .find(|choice| choice.row.account.as_ref() == Some(&id));
            if choice.is_none() && index != source {
                continue;
            }
            let key = choice.map(|choice| (choice.plugin.clone(), choice.row.id.clone()));
            let is = key == picked;
            let why = choice.and_then(|choice| choice.refused.clone());
            let response = chip(app, ui, index, is, why.as_deref(), !waits);
            let response = match (&why, choice.and_then(|choice| choice.note.as_ref())) {
                (Some(why), _) => {
                    refused.get_or_insert_with(|| why.clone());
                    response.disabled_tip(why)
                }
                (None, Some(said)) if is => {
                    note = Some(said.clone());
                    response.tip(said)
                }
                _ => response,
            };
            if response.clicked() && !is {
                pick = Some(key);
            }
        }
    });
    // Said in words too: a disabled chip takes no focus, so its tip never
    // reaches the keyboard.
    for text in [refused, note.filter(|_| roomy)].into_iter().flatten() {
        ui.add(fork_text::label(
            ui,
            egui::RichText::new(text)
                .font(theme::regular(12.5))
                .color(palette.secondary),
        ));
    }
    said(app, ui);
    ui.add_space(6.0);
    if let Some(row) = pick {
        app.pick_forward(row);
    }
}

/// Why the last confirmation was not taken.
fn said(app: &App, ui: &mut egui::Ui) {
    let Some(host) = app.plugins.host() else {
        return;
    };
    let Some((Forwarding::Refused(why), _)) = host.forwarding() else {
        return;
    };
    let (Some(desk), Some((plugin, _))) = (app.plugins.desk(), &app.plugins.forward.row) else {
        return;
    };
    let text = words(desk, app.locale, plugin, &why);
    let palette = app.palette;
    let response = theme::paragraph(ui, text.clone(), theme::regular(13.0), palette.danger);
    // Read aloud when it comes.
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_live(egui::accesskit::Live::Polite);
    });
}

fn chip(
    app: &mut App,
    ui: &mut egui::Ui,
    index: usize,
    picked: bool,
    refused: Option<&str>,
    enabled: bool,
) -> egui::Response {
    let palette = app.palette;
    let account = &mut app.accounts[index];
    let me = account.me.clone().unwrap_or_default();
    let picture = (!me.is_empty()).then(|| account.avatar(&me)).flatten();
    let name = account.display_label(app.locale);
    let enabled = enabled && refused.is_none();
    let color = match (enabled, picked) {
        (false, _) => palette.secondary.gamma_multiply(0.6),
        (true, true) => palette.accent,
        (true, false) => palette.text,
    };
    let job = egui::text::LayoutJob::simple_singleline(name.clone(), theme::medium(13.0), color);
    let text = crate::bidi::layout_job(ui, job);
    let width = 6.0 + AVATAR + 6.0 + text.size().x + 12.0;
    let response = ui.add_enabled_ui(enabled, |ui| {
        let (rect, response) = ui.allocate_exact_size(vec2(width, CHIP), Sense::click());
        theme::reveal_focus(&response);
        theme::focus_outline(ui, response.id, rect, CHIP / 2.0);
        response.widget_info(|| {
            let label = match refused {
                Some(why) => format!("{name}, {why}"),
                None => name.clone(),
            };
            egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, picked, label)
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let radius = CHIP / 2.0;
        if picked {
            let fill = palette.accent.gamma_multiply(0.18);
            ui.painter().rect_filled(rect, radius, fill);
        } else {
            if response.hovered() && enabled {
                ui.painter().rect_filled(rect, radius, palette.surface);
            }
            let stroke = Stroke::new(1.0, palette.surface_active);
            let kind = egui::StrokeKind::Inside;
            ui.painter().rect_stroke(rect, radius, stroke, kind);
        }
        let avatar = egui::Rect::from_center_size(
            pos2(rect.left() + 6.0 + AVATAR / 2.0, rect.center().y),
            egui::Vec2::splat(AVATAR),
        );
        widgets::paint_avatar(ui, &palette, avatar, &name, &me, picture.as_deref());
        let at = pos2(avatar.right() + 6.0, rect.center().y - text.size().y / 2.0);
        ui.painter().galley(at, text, color);
        response
    });
    if enabled {
        response
            .inner
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response.inner
    }
}

/// The places of plugins' own, above the chats and found by the same search.
pub(crate) fn places(app: &mut App, ui: &mut egui::Ui, needle: &str) {
    let choices = app.forward_choices();
    let rows = choices.iter().filter(|choice| {
        choice.row.account.is_none()
            && (needle.is_empty() || crate::util::search_key(&choice.name).contains(needle))
    });
    let (palette, locale) = (app.palette, app.locale);
    let mut section = None;
    let mut pick = None;
    for choice in rows {
        let desk = app.plugins.desk();
        let of = choice.row.section.as_ref().zip(desk);
        let of = of.map(|(label, desk)| words(desk, locale, &choice.plugin, label));
        if of != section {
            if let Some(name) = &of {
                theme::text(ui, name.clone(), theme::semibold(12.5), palette.secondary);
            }
            section = of;
        }
        let label = match &choice.note {
            Some(note) => format!("{} · {note}", choice.name),
            None => choice.name.clone(),
        };
        let icon = choice
            .row
            .icon
            .as_deref()
            .and_then(super::super::ui::draw::icon_named);
        if theme::soft_button(ui, &palette, icon, &label, false).clicked() {
            pick = Some((choice.plugin.clone(), choice.row.id.clone()));
        }
    }
    if section.is_some() {
        let chats = gettext(locale, "Chats");
        theme::text(ui, chats, theme::semibold(12.5), palette.secondary);
    }
    if pick.is_some() {
        app.pick_forward(pick);
    }
}

/// The second step of a place of a plugin's own. Whether it is picked.
pub(crate) fn second_step(app: &mut App, ui: &mut egui::Ui) -> bool {
    let choice = app.forward_choice();
    let Some(choice) = choice.filter(|choice| choice.row.account.is_none()) else {
        return false;
    };
    let palette = app.palette;
    theme::text(ui, choice.name, theme::medium(14.5), palette.text);
    if let Some(note) = choice.note {
        theme::paragraph(ui, note, theme::regular(12.5), palette.secondary);
    }
    if let Some(why) = choice.refused {
        theme::paragraph(ui, why, theme::regular(13.0), palette.danger);
    }
    said(app, ui);
    let Some(prompt) = &choice.row.prompt else {
        return true;
    };
    ui.add_space(8.0);
    let label = match app.plugins.desk() {
        Some(desk) => words(desk, app.locale, &choice.plugin, &prompt.label),
        None => return true,
    };
    let most = usize::try_from(prompt.max).unwrap_or(usize::MAX);
    let waits = app.forward_waits();
    let title = theme::text(ui, label, theme::regular(13.0), palette.secondary);
    let text = &mut app.plugins.forward.prompt;
    let edit = egui::TextEdit::multiline(text)
        .desired_rows(4)
        .desired_width(f32::INFINITY)
        .char_limit(most);
    let response = ui.add_enabled(!waits, edit).labelled_by(title.id);
    let send = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Enter);
    if response.has_focus() && ui.input_mut(|input| input.consume_shortcut(&send)) {
        app.actions.push(Action::ConfirmForward);
    }
    true
}

/// The buttons while a plugin's row is picked and upstream's do not fit.
/// Whether they were drawn.
pub(crate) fn footer(app: &mut App, ui: &mut egui::Ui) -> bool {
    let (palette, locale) = (app.palette, app.locale);
    if app.plugins.forward.row.is_none() {
        return false;
    }
    if app.forward_waits() {
        mirror::horizontal(ui, locale.rtl(), |ui| {
            ui.add(egui::Spinner::new().size(14.0).color(palette.secondary));
            let text = fork_tr(locale, "Handing it to the plugin…");
            theme::text(ui, text, theme::regular(13.5), palette.secondary);
        });
        return true;
    }
    let choice = app.forward_choice();
    let Some(choice) = choice.filter(|choice| choice.row.account.is_none()) else {
        return false;
    };
    mirror::horizontal(ui, locale.rtl(), |ui| {
        if theme::pill_button(ui, &palette, &gettext(locale, "Back"), false).clicked() {
            app.pick_forward(None);
        }
        let send = ui.add_enabled_ui(choice.refused.is_none(), |ui| {
            theme::pill_button(ui, &palette, &gettext(locale, "Send"), true)
        });
        if send.inner.clicked() {
            app.actions.push(Action::ConfirmForward);
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::super::super::host::News;
    use super::super::super::manifest::{self, Source};
    use super::super::super::types::{Keep, Star, UiKey};
    use super::super::super::ui::{Anchor, tree};
    use super::*;
    use crate::model::{AccountId, Chat};

    const PLUGIN: &str = r#"
manifest = 1
id = "example.forward"
name = "Forward"
version = "1.0.0"
description = "Forwards"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[contributes."forward.destination@1"]]
id = "places"
"#;
    const HERE: &str = "15550001111@s.whatsapp.net";
    const THERE: &str = "15550002222@s.whatsapp.net";

    fn render(app: &mut App) -> egui::Context {
        let ctx = egui::Context::default();
        app.attach(&ctx);
        for _ in 0..3 {
            let size = vec2(900.0, 700.0);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                app.background_frame(&ctx);
                app.frame_ui(ui);
            });
            output.textures_delta.clear();
        }
        ctx
    }

    fn lists(ctx: &egui::Context, chat: &str) -> bool {
        let id = egui::Id::unique(("forward-recipient", chat));
        ctx.data(|data| data.get_temp::<egui::Rect>(id)).is_some()
    }

    #[test]
    fn a_chip_lists_its_accounts_chats_and_a_refusal_keeps_the_dialog() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path());
        let mut app = App::headless(dirs.clone(), Default::default()).0;
        let id = AccountId::parse("2").unwrap();
        let (mut second, _) =
            crate::account::Account::detached(&dirs, id, Default::default()).unwrap();
        second.chats.push(Chat::new(THERE.into(), "Grace".into()));
        app.accounts.push(second);
        app.chats.push(Chat::new(HERE.into(), "Ada".into()));
        app.dialog = Some(Dialog::Forward {
            chat: HERE.into(),
            messages: vec!["m1".into()],
        });
        let host = app.plugins.demo_host();
        host.show_for_demo(
            manifest::parse(PLUGIN, Source::Development).unwrap(),
            Default::default(),
        );
        let ctx = render(&mut app);
        assert!(lists(&ctx, HERE) && app.forward_choices().is_empty());

        let rows =
            r#"{"rows": [{"id": "to-2", "account": "2", "note": {"key": "From {account}"}}]}"#;
        let anchor = Anchor::ForwardDestination;
        host.tell(News::Set {
            plugin: "example.forward".into(),
            anchor,
            key: UiKey::Default(Star::Star),
            drawing: Some(tree::parse(anchor, rows).unwrap()),
            keep: Keep::Stored,
            content: None,
        });
        let ctx = render(&mut app);
        assert_eq!(app.forward_choices().len(), 1);
        assert!(lists(&ctx, HERE), "the account on screen is picked first");

        app.pick_forward(Some(("example.forward".into(), "to-2".into())));
        let ctx = render(&mut app);
        assert!(lists(&ctx, THERE) && !lists(&ctx, HERE));
        assert_eq!(app.active, 0, "the window stays on its account");

        // No worker answers here, so nothing was handed over.
        app.forward_recipients = vec![THERE.into()];
        assert!(app.plugin_forward_confirm());
        render(&mut app);
        assert!(matches!(app.dialog, Some(Dialog::Forward { .. })));
        assert!(matches!(
            host.forwarding(),
            Some((Forwarding::Refused(_), _))
        ));
        // The host's own forward is as it was.
        app.pick_forward(None);
        assert!(!app.plugin_forward_confirm());
    }
}
