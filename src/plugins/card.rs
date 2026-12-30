//! The card of a held send, above the message box, and the line that says a
//! text went without its check.
//!
//! It never takes the focus and no key presses its buttons from elsewhere:
//! what it asks about would leave this computer.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use egui::{Align, CornerRadius, Frame, Layout, Margin, ScrollArea};

use super::host::News;
use super::host::gate::sends::UPSTREAM;
use super::host::gate::{Op, Press};
use super::outbox::{Finding, HOST, Level, NoBox, Notice, PartKind, State, Ticket};
use super::text::{fork_tr, fork_words};
use super::types::{Arg, Label, PartContent, TicketRef, UiKey};
use super::ui::Anchor;
use super::ui::draw::settled;
use super::window::{Spot, draws_on, label_text, place};
use crate::announcer::Category;
use crate::app::App;
use crate::backend::Command;
use crate::i18n::{Locale, gettext};
use crate::theme::{self, Icon, Palette};
use crate::ui::focus::{Stop, TabStop as _};
use crate::ui::mirror;
use crate::ui::settings::plugins::check_sentence;

/// What the window knows of the sends that wait.
#[derive(Default)]
pub(crate) struct Held {
    /// By account, in the order they were made.
    tickets: BTreeMap<String, Vec<Ticket>>,
    /// The findings whose answer is clicked: ticket, who wrote it, its id.
    answered: BTreeSet<(String, String, String)>,
    /// By account and plugin.
    skipped: BTreeMap<(String, String), Skipped>,
    /// Why a text came back to the message box, until it is changed.
    stopped: Option<Stopped>,
}

struct Stopped {
    account: String,
    chat: String,
    text: String,
    why: String,
}

/// A text went without this plugin's part in it.
struct Skipped {
    name: String,
    /// Unix seconds of the first one since the plugin last answered.
    since: i64,
    reason: Option<Label>,
}

/// A check that is over sooner shows nothing.
const PATIENCE_MS: i64 = 300;

/// Where the controls after the cards start in the Tab order.
pub(super) const AFTER_CARDS: u16 = 10_000;

/// How many rows of a text a card shows before it is asked for all of it.
const ROWS: usize = 6;

/// The longest text of a card's label, in bytes.
const MOST: usize = 4 * 1024;

impl Held {
    pub(super) fn plugin_off(&mut self, plugin: &str) {
        self.skipped.retain(|(_, by), _| by != plugin);
    }
}

/// `label` as the host writes it, or `plugin`, in the reader's language.
fn words(app: &App, plugin: &str, label: &Label) -> String {
    let locale = app.locale;
    let live = app.plugins.host().and_then(|host| host.live(plugin));
    let translate = |source: &str| match &live {
        // The host says it of a plugin, too, that could not answer.
        Some(live) => live
            .translated(locale, source)
            .or_else(|| fork_words(locale, source))
            .map(str::to_owned),
        None => Some(host_words(locale, source)),
    };
    let mut label = Cow::Borrowed(label);
    // A ticket keeps the name its author gave a plugin, in no language.
    if let Label::Key { args, .. } = &*label
        && let Some(Arg::Text(name)) = args.get("plugin")
    {
        let name = Arg::Text(app.plugin_called(name));
        if let Label::Key { args, .. } = label.to_mut() {
            args.insert("plugin".to_owned(), name);
        }
    }
    label_text(locale, &label, &translate, MOST)
}

/// A sentence of the host's or of upstream's.
fn host_words(locale: Locale, source: &str) -> String {
    let upstream = UPSTREAM.into_iter().find(|known| *known == source);
    let text = match upstream {
        Some(known) => gettext(locale, known).into_owned(),
        None => fork_words(locale, source).unwrap_or(source).to_owned(),
    };
    crate::brand::rebrand(text).into_owned()
}

impl App {
    /// Takes in what became of the held sends.
    pub(super) fn held_news(&mut self, news: News) {
        match news {
            News::Held { account, tickets } => {
                let left = |ticket: &str| tickets.iter().any(|known| known.id == ticket);
                let gone: Vec<String> = self
                    .plugins
                    .held
                    .tickets
                    .get(&account)
                    .into_iter()
                    .flatten()
                    .filter(|known| !left(&known.id))
                    .map(|known| known.id.clone())
                    .collect();
                let held = &mut self.plugins.held;
                held.answered.retain(|(ticket, ..)| !gone.contains(ticket));
                held.tickets.insert(account, tickets);
                self.plugins.forget_tickets(&gone);
            }
            News::GiveBack { account, text } => {
                let reason = text.reason.clone();
                let holder = self
                    .plugins
                    .held
                    .tickets
                    .get(&account)
                    .into_iter()
                    .flatten()
                    .find(|ticket| ticket.id == text.ticket)
                    .and_then(|ticket| ticket.holder.clone())
                    .unwrap_or_default();
                let (chat, back) = (text.chat.clone(), text.text.clone());
                if self.take_back(&account, *text)
                    && let Some(reason) = reason
                {
                    let why = named(self, &holder, &words(self, &holder, &reason));
                    self.announcer.say(Category::Status, why.clone());
                    self.plugins.held.stopped = Some(Stopped {
                        account,
                        chat,
                        text: back,
                        why,
                    });
                }
            }
            News::Outbox { account, notice } => self.held_notice(account, notice),
            _ => {}
        }
    }

    fn held_notice(&mut self, account: String, notice: Notice) {
        match notice {
            Notice::Parked { chat, ticket } => {
                let mine = self.account().id.0 == account;
                if mine && self.open_chat.as_deref() == Some(&chat) && !self.events_hidden() {
                    let held = self.plugins.held.tickets.get(&account);
                    let reason = held.into_iter().flatten().find(|t| t.id == ticket);
                    let why = reason.and_then(|ticket| why(self, ticket));
                    let mut said = fork_tr(self.locale, "Your message was not sent.").into_owned();
                    // Under the lock, nothing of the message is read aloud.
                    if let Some(why) = why.filter(|_| !self.app_lock.is_locked()) {
                        said = format!("{said} {why}");
                    }
                    self.announcer.say(Category::Status, said);
                    return;
                }
                let known = self
                    .accounts
                    .iter()
                    .find(|known| known.id.0 == account)
                    .and_then(|known| known.chats.iter().find(|known| known.id == chat));
                // Outside its open folder a locked chat is not named.
                let name = known
                    .filter(|chat| mine && (!chat.locked || self.locked_folder_open()))
                    .map(|chat| self.chat_title(chat));
                let text = match name {
                    Some(name) => fork_tr(self.locale, "A message to {name} was not sent.")
                        .replace("{name}", &name),
                    None => fork_tr(self.locale, "A message was not sent.").into_owned(),
                };
                self.toast_error(text);
            }
            Notice::NotGivenBack { why, .. } => {
                let text = match why {
                    NoBox::Busy => "Empty the message box first.",
                    NoBox::NotOpen => "Open its chat first.",
                };
                let text = fork_tr(self.locale, text).into_owned();
                self.toast(text);
            }
            Notice::Skipped {
                plugin,
                name,
                reason,
            } => {
                let skipped = self.plugins.held.skipped.entry((account, plugin));
                skipped
                    .and_modify(|skipped| skipped.reason.clone_from(&reason))
                    .or_insert_with(|| Skipped {
                        name,
                        since: crate::util::now(),
                        reason,
                    });
            }
            Notice::Checked { plugin } => {
                self.plugins.held.skipped.remove(&(account, plugin));
            }
            // No plugin can propose a text yet.
            Notice::Proposed { .. }
            | Notice::Status { .. }
            | Notice::Restored { .. }
            | Notice::Ended { .. } => {}
        }
    }

    pub(super) fn press_card(&mut self, account: &str, ticket: String, press: Press) {
        if let Some(account) = self.accounts.iter().find(|known| known.id.0 == account) {
            account
                .backend
                .send(Command::Plugin(Box::new(Op::Card { ticket, press })));
        }
    }
}

/// Why the text in the message box of this chat came back, while it is as it
/// came.
pub(super) fn why_back(app: &App, chat: &str) -> Option<String> {
    let stopped = app.plugins.held.stopped.as_ref()?;
    let same = stopped.account == app.account().id.0
        && stopped.chat == chat
        && stopped.text.trim() == app.composer.trim();
    same.then(|| stopped.why.clone())
}

/// The most important thing a card says about why its text waits.
fn why(app: &App, ticket: &Ticket) -> Option<String> {
    if let (Some(holder), Some(reason)) = (&ticket.holder, &ticket.reason) {
        return Some(named(app, holder, &words(app, holder, reason)));
    }
    let worst = ticket.findings.iter().min_by_key(|found| rank(found))?;
    Some(named(app, &worst.by, &words(app, &worst.by, &worst.text)))
}

/// What a plugin says, with its name: a card is Parlo's, and these are not
/// Parlo's words.
fn named(app: &App, plugin: &str, text: &str) -> String {
    if plugin.is_empty() || plugin == HOST {
        return text.to_owned();
    }
    let known = app
        .plugins
        .host()
        .map_or_else(|| plugin.to_owned(), |host| host.name_of(plugin));
    format!("{}: {text}", app.plugin_name(plugin, &known))
}

/// The worst first.
fn rank(finding: &Finding) -> u8 {
    match finding.level {
        Level::Stop => 0,
        Level::Unchecked => 1,
        Level::Warn => 2,
    }
}

/// Draws the cards of the open chat, the newest at the bottom. Called before
/// anything that ends the message box early: a held text is never out of
/// sight.
pub(crate) fn show(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let account = app.account().id.0.clone();
    skipped_lines(app, ui, &account);
    let now = jiff::Timestamp::now().as_millisecond();
    let held = app.plugins.held.tickets.get(&account);
    let mut waiting = false;
    let cards: Vec<Ticket> = held
        .into_iter()
        .flatten()
        .filter(|ticket| ticket.chat == chat)
        .filter(|ticket| match ticket.state {
            State::Parked => true,
            // One that leaves by itself waits for its turn, not for the user.
            _ if ticket.sender.as_ref().is_some_and(|by| !by.clicked) => false,
            // An upload has a strip of its own.
            State::Sending => false,
            State::Checking | State::Queued => {
                let shown = now - ticket.created_at >= PATIENCE_MS;
                waiting |= !shown;
                shown
            }
        })
        .cloned()
        .collect();
    if waiting {
        let soon = std::time::Duration::from_millis(PATIENCE_MS.unsigned_abs());
        ui.ctx().request_repaint_after(soon);
    }
    if cards.is_empty() {
        return;
    }
    let palette = app.palette;
    let most = (ui.ctx().content_rect().height() / 3.0).max(140.0);
    ScrollArea::vertical()
        .id_salt("plugin-held-sends")
        .max_height(most)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let mut stops = Stops {
                last: 0,
                origin: egui::Pos2::ZERO,
            };
            for ticket in &cards {
                let frame = Frame::new()
                    .fill(palette.bubble_in)
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::symmetric(14, 8));
                // The id is the ticket's own, so that another one coming or
                // going never moves the focus to another button.
                let response = crate::ui::widgets::raised(ui, &palette, frame, |ui| {
                    ui.set_width(ui.available_width());
                    ui.push_id(("held-send", &ticket.id), |ui| {
                        card(app, ui, &palette, &account, ticket, &mut stops);
                    });
                })
                .response;
                let id = response.id;
                let name = fork_tr(app.locale, "A message that was not sent");
                ui.ctx().accesskit_node_builder(id, |node| {
                    node.set_role(egui::accesskit::Role::Group);
                    node.set_label(name.as_ref());
                });
                ui.add_space(6.0);
            }
        });
}

/// Numbers the cards' controls for Tab, which stops only at those it knows.
struct Stops {
    last: u16,
    /// Where the card being drawn starts.
    origin: egui::Pos2,
}

impl Stops {
    fn next(&mut self, response: egui::Response) -> egui::Response {
        self.last += 1;
        response.tab_stop(Stop::HeldSend(self.last))
    }

    /// The same, and whether it was used: not while it has only just come, or
    /// become what it is.
    fn used(&mut self, ui: &egui::Ui, response: egui::Response, look: &str) -> bool {
        let at = response.rect.min - self.origin;
        let settled = settled(ui, response.id, (look, response.enabled()), at);
        self.next(response).clicked() && settled
    }
}

fn card(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &Palette,
    account: &str,
    ticket: &Ticket,
    stops: &mut Stops,
) {
    stops.origin = ui.min_rect().min;
    let locale = app.locale;
    let small = theme::regular(12.5);
    let key = UiKey::Ticket(TicketRef {
        account: account.to_owned(),
        chat: ticket.chat.clone(),
        ticket: ticket.id.clone(),
    });
    let (title, color) = match ticket.state {
        State::Parked => ("Not sent", palette.warning),
        State::Queued => ("Waits for the message before it", palette.secondary),
        State::Checking | State::Sending => ("Being checked…", palette.secondary),
    };
    mirror::horizontal(ui, locale.rtl(), |ui| {
        if ticket.state != State::Parked {
            ui.add(egui::Spinner::new().size(12.0).color(color));
        }
        theme::text(ui, fork_tr(locale, title), theme::semibold(12.5), color);
        if ticket.editing.is_some() {
            let edit = fork_tr(locale, "Edit of an earlier message");
            theme::text(ui, edit, small.clone(), palette.secondary);
        }
    });
    if let Some(sender) = &ticket.sender {
        let host = app.plugins.host();
        let name = host.map_or_else(
            || sender.plugin.clone(),
            |host| host.name_of(&sender.plugin),
        );
        let by = fork_tr(locale, "Written by {plugin}").replace("{plugin}", &name);
        theme::text(ui, by, small.clone(), palette.secondary);
    }
    if ticket.text_left() && !ticket.text.trim().is_empty() {
        let text = match &ticket.sender {
            None => app.resolve_mention_tokens(&ticket.text),
            // The user has not written it: nothing in it may stay hidden.
            Some(_) => shown_whole(&ticket.text),
        };
        held_text(ui, palette, locale, &text, stops);
    }
    for part in &ticket.parts {
        let name = match &part.kind {
            PartKind::Text => continue,
            PartKind::File { path, .. } => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            PartKind::Picture { .. } => gettext(locale, "Photo").into_owned(),
            PartKind::Made(made) => match &made.what {
                PartContent::Text { .. } => continue,
                PartContent::Image { .. } => gettext(locale, "Photo").into_owned(),
                PartContent::Video { .. } => gettext(locale, "Video").into_owned(),
                PartContent::Audio { .. } => gettext(locale, "Audio").into_owned(),
                PartContent::Document { name, .. } => shown_whole(name),
                PartContent::Location { .. } => gettext(locale, "Location").into_owned(),
            },
        };
        theme::text(ui, name, small.clone(), palette.secondary);
    }
    if let (Some(holder), Some(reason)) = (&ticket.holder, &ticket.reason) {
        let live = app.plugins.host().and_then(|host| host.live(holder));
        if live.is_some() {
            // Its own words on the card say more than the reason it gave.
            if !draws_on(app, holder, &key) {
                theme::paragraph(
                    ui,
                    named(app, holder, &words(app, holder, reason)),
                    small.clone(),
                    palette.text,
                );
            }
        } else {
            let text = fork_tr(
                locale,
                "The plugin that held it is off. Edit it to send it as you wrote it.",
            );
            theme::paragraph(ui, text, small.clone(), palette.warning);
        }
    }
    if let Some(chat) = app.chat(&ticket.chat).cloned() {
        let numbers = std::cell::RefCell::new(&mut *stops);
        let next = |response: egui::Response| numbers.borrow_mut().next(response);
        let spot = Spot {
            anchor: Anchor::TicketBand,
            key: &key,
            chat: Some(&chat),
            only: None,
            stop: &next,
        };
        place(app, ui, &spot);
    }
    let mut findings: Vec<&Finding> = ticket.findings.iter().collect();
    findings.sort_by_key(|finding| rank(finding));
    let mut open = false;
    for finding in findings {
        if finding.accepted_at.is_none() {
            open |= !self::finding(app, ui, palette, ticket, finding, stops);
        }
    }
    buttons(app, ui, account, ticket, open, stops);
}

/// A text with its invisible characters written out.
fn shown_whole(text: &str) -> String {
    let mut whole = String::with_capacity(text.len());
    let mut from = 0;
    for (at, char) in super::outbox::unseen(text) {
        whole.push_str(&text[from..at]);
        whole.push_str(&format!("[U+{:04X}]", u32::from(char)));
        from = at + char.len_utf8();
    }
    whole.push_str(&text[from..]);
    whole
}

/// The text as it would leave, cut after a few rows until its reader asks for
/// all of it.
fn held_text(ui: &mut egui::Ui, palette: &Palette, locale: Locale, text: &str, stops: &mut Stops) {
    let id = ui.scope_id().with("whole");
    let whole = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
    let font = theme::regular(14.0);
    let mut job =
        egui::text::LayoutJob::simple(text.to_owned(), font, palette.text, ui.available_width());
    let full = crate::bidi::layout_job(ui, job.clone());
    let long = full.rows.len() > ROWS;
    let galley = if long && !whole {
        job.wrap.max_rows = ROWS;
        job.wrap.overflow_character = Some('…');
        crate::bidi::layout_job(ui, job)
    } else {
        full
    };
    ui.add(crate::fork_text::laid_out(galley).selectable(true));
    if long {
        let label = if whole {
            "Show less"
        } else {
            "Show the whole text"
        };
        let button = theme::link(
            ui,
            fork_tr(locale, label),
            theme::regular(12.5),
            palette.accent,
        );
        if stops.next(button).clicked() {
            ui.data_mut(|data| data.insert_temp(id, !whole));
        }
    }
}

/// Draws a finding and the button that answers it. Whether Send may be used as
/// far as it goes.
fn finding(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &Palette,
    ticket: &Ticket,
    finding: &Finding,
    stops: &mut Stops,
) -> bool {
    let color = match finding.level {
        Level::Stop => palette.danger,
        Level::Unchecked => palette.warning,
        Level::Warn => palette.secondary,
    };
    let text = named(app, &finding.by, &words(app, &finding.by, &finding.text));
    theme::paragraph(ui, text, theme::regular(12.5), color);
    if !finding.stops() {
        return true;
    }
    let Some(answer) = &finding.answer else {
        return false;
    };
    let key = (ticket.id.clone(), finding.by.clone(), finding.id.clone());
    let given = app.plugins.held.answered.contains(&key);
    if ticket.state == State::Parked {
        let label = words(app, &finding.by, answer);
        let mut checked = given;
        // A checkbox: it says that this is no send yet.
        let response = check_sentence(ui, palette, &mut checked, &label);
        if stops.used(ui, response, &label) {
            if given {
                app.plugins.held.answered.remove(&key);
            } else {
                app.plugins.held.answered.insert(key);
            }
        }
    }
    given
}

fn buttons(
    app: &mut App,
    ui: &mut egui::Ui,
    account: &str,
    ticket: &Ticket,
    open: bool,
    stops: &mut Stops,
) {
    let (locale, palette) = (app.locale, app.palette);
    let mut pressed = None;
    // As high as a row: a layout that wraps would take all there is.
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, row(locale), |ui| {
        // Always there: the others never move into its place, nor it into
        // theirs.
        let unknown = ticket
            .parts
            .iter()
            .any(|part| part.state == super::outbox::PartState::Unknown);
        let label = fork_tr(locale, if unknown { "Send again" } else { "Send" });
        let may = ticket.can_send() && !open;
        let send = ui.push_id("send", |ui| {
            ui.add_enabled_ui(may, |ui| {
                theme::soft_button(ui, &palette, Some(Icon::Send), &label, false)
            })
            .inner
        });
        if stops.used(ui, send.inner, &label) {
            let held = &app.plugins.held.answered;
            let accepted = held
                .iter()
                .filter(|(of, ..)| *of == ticket.id)
                .map(|(_, by, id)| (by.clone(), id.clone()));
            pressed = Some(Press::Send(accepted.collect()));
        }
        for (icon, label, press) in [
            (Icon::Pencil, "Edit", Press::Edit),
            (Icon::Trash, "Delete", Press::Delete),
        ] {
            // The message box takes the text of a plugin's send, not its files.
            let mut made = ticket.parts.iter().filter_map(|part| part.made());
            if press == Press::Edit && made.any(|made| made.blob().is_some()) {
                continue;
            }
            let label = fork_tr(locale, label);
            let button = theme::soft_button(ui, &palette, Some(icon), &label, false);
            if stops.used(ui, button, &label) {
                pressed = Some(press);
            }
        }
    });
    if let Some(press) = pressed {
        app.press_card(account, ticket.id.clone(), press);
    }
}

fn row(locale: Locale) -> Layout {
    let layout = if locale.rtl() {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    };
    layout.with_main_wrap(true)
}

/// Says since when texts go without a plugin's part in them, and why.
fn skipped_lines(app: &App, ui: &mut egui::Ui, account: &str) {
    let locale = app.locale;
    for ((of, plugin), skipped) in &app.plugins.held.skipped {
        if of != account {
            continue;
        }
        let mut text = fork_tr(locale, "Not checked by {plugin} since {time}")
            .replace("{plugin}", &app.plugin_name(plugin, &skipped.name))
            .replace("{time}", &crate::util::clock(skipped.since));
        if let Some(reason) = &skipped.reason {
            text = format!("{text}: {}", words(app, plugin, reason));
        }
        theme::paragraph(ui, text, theme::regular(12.0), app.palette.warning);
        ui.add_space(4.0);
    }
}
