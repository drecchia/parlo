//! Plugins > The pace of what plugins send: one account at a time, with every
//! text and check from [`pacing`].
//!
//! What is typed here and not saved belongs to the view, as in
//! [`super`]: it is asked about before the page is left.

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, channel};

use send_pacing::{Days, Hours, TimeOfDay};

use crate::app::App;
use crate::backend::Command;
use crate::i18n::Locale;
use crate::plugins::host::gate::Op;
use crate::plugins::host::gate::pace::{self, Answer, Sheet, What};
use crate::plugins::manifest::MESSAGES_SEND;
use crate::plugins::outbox::Caps;
use crate::plugins::pacing::{self, Ask, HoursRow, Limit, Page, Row, Saved, Settings, Zone};
use crate::plugins::text::{fork_tr, fork_words};
use crate::plugins::types::Label;
use crate::plugins::window::label_text;
use crate::theme::{self, Icon};

use super::super::theme_option;
use super::{account_name, widgets, wrapped};

pub(super) const TITLE: &str = "The pace of what plugins send";
const ABOUT: &str =
    "How fast plugins send from each number, and how much. What you type yourself never waits.";

/// How long what is on screen may differ from what is in force: a refusal of
/// WhatsApp changes it too.
const FRESH: f64 = 5.0;
/// The longest label drawn, in bytes.
const MOST: usize = 2_000;

#[derive(Default)]
struct View {
    /// Of the account on screen, by its id.
    account: Option<String>,
    form: Option<Form>,
    /// It could not be read.
    unreadable: bool,
    waiting: Option<Receiver<Answer>>,
    /// What it waits for is a save.
    saving: bool,
    asked: f64,
    /// The pass it was last drawn in; 0 before the first.
    drawn: u64,
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
}

/// The user's draft over what is in force.
struct Form {
    sheet: Sheet,
    draft: Settings,
    caps: Caps,
    /// The account's, as the user reads it.
    number: String,
    /// What the draft says of itself: worked out again when it changes.
    page: Page,
    /// Save was pressed, and what it asks is on screen.
    asking: bool,
    failed: bool,
    /// Counts the drafts that did not come from typing, so that no field keeps
    /// a text of before.
    fresh: u64,
}

impl Form {
    fn new(sheet: Sheet, number: String) -> Self {
        Self {
            page: pacing::page(
                &sheet.settings,
                &sheet.settings,
                sheet.stopped.as_ref(),
                &number,
            ),
            draft: sheet.settings.clone(),
            caps: sheet.caps,
            sheet,
            number,
            asking: false,
            failed: false,
            fresh: 0,
        }
    }

    fn is_changed(&self) -> bool {
        self.draft != self.sheet.settings || self.caps != self.sheet.caps
    }

    fn can_save(&self) -> bool {
        self.page.faults.is_empty() && (self.page.can_save || self.caps != self.sheet.caps)
    }

    fn work_out(&mut self) {
        self.page = pacing::page(
            &self.sheet.settings,
            &self.draft,
            self.sheet.stopped.as_ref(),
            &self.number,
        );
    }

    fn edit(&mut self, change: impl FnOnce(&mut Settings, &mut Caps)) {
        change(&mut self.draft, &mut self.caps);
        self.asking = false;
        self.failed = false;
        self.work_out();
    }

    /// What a save would need, or none when it asks first.
    fn press_save(&mut self) -> Option<What> {
        if self.page.confirmation.is_some() {
            self.asking = true;
            return None;
        }
        Some(self.save(Vec::new()))
    }

    fn save(&self, confirmed: Vec<Ask>) -> What {
        What::Save {
            settings: Box::new(self.draft.clone()),
            caps: self.caps,
            confirmed,
        }
    }

    /// What is in force now. A draft that was not saved stays as it is.
    fn take(&mut self, sheet: Sheet, saved: Option<&Saved>) {
        let keeps = self.is_changed() && saved != Some(&Saved::Done);
        if !keeps && (self.draft != sheet.settings || self.caps != sheet.caps) {
            self.draft = sheet.settings.clone();
            self.caps = sheet.caps;
            self.fresh += 1;
        }
        if saved.is_some() {
            self.asking = false;
        }
        if self.sheet != sheet || saved.is_some() {
            self.sheet = sheet;
            self.work_out();
        }
    }
}

/// Whether the user changed something and did not save it.
pub(super) fn is_changed() -> bool {
    VIEW.with_borrow(|view| view.form.as_ref().is_some_and(Form::is_changed))
}

/// Drops what was not saved.
pub(super) fn forget() {
    VIEW.take();
}

/// Shows the account with this id.
pub(super) fn show_number(account: String) {
    VIEW.set(View {
        account: Some(account),
        ..View::default()
    });
}

pub(super) fn show(ui: &mut egui::Ui, app: &mut App) {
    let live = app.plugins.host().map(|host| host.all_live());
    let mut live = live.iter().flatten();
    if !live.any(|live| live.manifest.capabilities.contains(MESSAGES_SEND)) {
        let text = "No plugin that sends is on now. This counts once one is.";
        let text = fork_tr(app.locale, text);
        wrapped(ui, &text, theme::regular(12.5), app.palette.secondary);
        ui.add_space(4.0);
    }
    VIEW.with_borrow_mut(|view| {
        let pass = ui.ctx().cumulative_pass_nr();
        let changed = view.form.as_ref().is_some_and(Form::is_changed);
        if view.drawn != 0 && view.drawn + 1 < pass && !changed {
            *view = View::default();
        }
        view.drawn = pass.max(1);
        draw(ui, app, view);
    });
}

fn draw(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let (locale, palette) = (app.locale, app.palette);
    wrapped(
        ui,
        &fork_tr(locale, ABOUT),
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(8.0);
    let known = |id: &String| {
        app.accounts
            .iter()
            .any(|account| account.id.as_str() == id.as_str())
    };
    let mut current = view
        .account
        .clone()
        .filter(known)
        .unwrap_or_else(|| app.account().id.as_str().to_owned());
    if app.accounts.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for account in &app.accounts {
                let picked = account.id.as_str() == current;
                if !theme::soft_button(ui, &palette, None, &account_name(account), picked).clicked()
                    || picked
                {
                    continue;
                }
                let id = account.id.as_str().to_owned();
                if view.form.as_ref().is_some_and(Form::is_changed) {
                    super::page::ask_before_number(id);
                } else {
                    current = id;
                }
            }
        });
        ui.add_space(8.0);
    }
    if view.account.as_ref() != Some(&current) {
        *view = View {
            account: Some(current),
            drawn: view.drawn,
            ..View::default()
        };
    }
    follow(ui, app, view);
    let Some(form) = &mut view.form else {
        let text = if view.unreadable {
            pacing::UNREAD
        } else {
            "Reading the settings of this number…"
        };
        let color = if view.unreadable {
            palette.danger
        } else {
            palette.secondary
        };
        wrapped(ui, &fork_tr(locale, text), theme::regular(12.5), color);
        return;
    };
    if let Some(what) = fields(ui, app, form) {
        ask(ui, app, view, what);
    }
}

/// Takes in what the account's worker answered, and asks it again when that
/// is old.
fn follow(ui: &egui::Ui, app: &App, view: &mut View) {
    if let Some(answer) = view
        .waiting
        .as_ref()
        .and_then(|answer| answer.try_recv().ok())
    {
        view.waiting = None;
        view.unreadable = answer.sheet.is_none();
        let saving = std::mem::take(&mut view.saving);
        if let Some(sheet) = answer.sheet {
            if let Some(form) = &mut view.form {
                form.take(sheet, answer.saved.as_ref());
                form.failed |= saving && answer.saved.is_none();
            } else {
                let account = account(app, view.account.as_deref());
                let number = account.map(number).unwrap_or_default();
                view.form = Some(Form::new(sheet, number));
            }
        } else {
            view.form = None;
        }
    }
    let now = ui.input(|input| input.time);
    if view.waiting.is_none() && (view.asked == 0.0 || now - view.asked >= FRESH) {
        ask(ui, app, view, What::Read);
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(FRESH));
}

fn account<'a>(app: &'a App, id: Option<&str>) -> Option<&'a crate::account::Account> {
    app.accounts
        .iter()
        .find(|account| Some(account.id.as_str()) == id)
}

/// Its phone number, or the name of an account that has none yet.
pub(super) fn number(account: &crate::account::Account) -> String {
    let me = account.me.as_deref().unwrap_or_default();
    let digits = me.split(['@', ':']).next().unwrap_or_default();
    if digits.is_empty() {
        account_name(account)
    } else {
        crate::util::phone(digits)
    }
}

/// An answer to what was asked before is not waited for any more.
fn ask(ui: &egui::Ui, app: &App, view: &mut View, what: What) {
    let Some(account) = account(app, view.account.as_deref()) else {
        return;
    };
    view.saving = matches!(what, What::Save { .. });
    let (sender, receiver) = channel();
    let ctx = ui.ctx().clone();
    let op = pace::Op {
        what,
        reply: Box::new(move |answer| {
            if sender.send(answer).is_ok() {
                ctx.request_repaint();
            }
        }),
    };
    account
        .backend
        .send(Command::Plugin(Box::new(Op::Pace(op))));
    view.waiting = Some(receiver);
    view.asked = ui.input(|input| input.time).max(f64::MIN_POSITIVE);
}

pub(super) fn words(locale: Locale, label: &Label) -> String {
    let translate = |source: &str| fork_words(locale, source).map(str::to_owned);
    label_text(locale, label, &translate, MOST)
}

/// Everything of one account. Answers what the user asked for.
fn fields(ui: &mut egui::Ui, app: &App, form: &mut Form) -> Option<What> {
    let (locale, palette) = (app.locale, app.palette);
    let small = || theme::regular(12.5);
    let mut wanted = None;

    if form.sheet.stopped.is_some() {
        for line in &form.page.stopped {
            wrapped(ui, &words(locale, line), small(), palette.danger);
        }
        ui.add_space(4.0);
        let again = fork_tr(locale, "Start sending again");
        if theme::soft_button(ui, &palette, Some(Icon::Refresh), &again, false).clicked() {
            wanted = Some(What::StartAgain);
        }
        ui.add_space(12.0);
    }

    let id = egui::Id::unique("pace").with((&form.number, form.fresh));
    let label = fork_tr(locale, "Stop everything plugins send from this number");
    let mut paused = form.caps.paused;
    widgets::setting_row(ui, &palette, &label, "", |ui| {
        switch(ui, &mut paused, &label);
    });
    if paused != form.caps.paused {
        form.edit(|_, caps| caps.paused = paused);
    }
    ui.add_space(8.0);
    wrapped(
        ui,
        &words(locale, &form.page.about),
        small(),
        palette.secondary,
    );
    ui.add_space(8.0);

    for row in form.page.rows.clone() {
        // Batches are not here yet.
        if matches!(row.limit, Limit::BatchShare | Limit::NewPeople) {
            continue;
        }
        if let Some(value) = limit(ui, app, id, &row, &form.draft) {
            form.edit(|draft, _| row.limit.set(draft, value));
        }
    }
    for row in form.page.hours.clone() {
        if let Some(hours) = hours(ui, app, id, &row, form.draft.pace.hours(row.days)) {
            form.edit(|draft, _| draft.pace.set_hours(row.days, hours));
        }
    }
    let label = fork_tr(locale, "Pauses for meals and short ones");
    let mut rest = form.draft.pace.rest;
    widgets::setting_row(ui, &palette, &label, "", |ui| switch(ui, &mut rest, &label));
    if rest != form.draft.pace.rest {
        form.edit(|draft, _| draft.pace.rest = rest);
    }
    if let Some(note) = &form.page.breaks {
        wrapped(ui, &words(locale, note), small(), palette.danger);
    }
    ui.add_space(8.0);
    caps(ui, app, id, form);

    if !form.page.finer.is_empty() {
        let list: Vec<String> = form
            .page
            .finer
            .iter()
            .map(|label| words(locale, label))
            .collect();
        let text = fork_tr(
            locale,
            "Riskier than recommended, from the HTTP API: {list}",
        );
        let text = text.replace("{list}", &list.join(", "));
        wrapped(ui, &text, small(), palette.danger);
    }
    if let Some(example) = &form.page.example {
        wrapped(ui, &words(locale, example), small(), palette.secondary);
    }
    for fault in &form.page.faults {
        wrapped(ui, &words(locale, fault), small(), palette.danger);
    }
    if form.failed {
        let text = fork_tr(locale, "It could not be saved.");
        wrapped(ui, &text, small(), palette.danger);
    }
    ui.add_space(8.0);
    wanted.or(finish(ui, app, form))
}

/// Save, what it asks first, and the way back.
fn finish(ui: &mut egui::Ui, app: &App, form: &mut Form) -> Option<What> {
    let (locale, palette) = (app.locale, app.palette);
    let mut wanted = None;
    if form.asking
        && let Some(asked) = form.page.confirmation.clone()
    {
        let title = words(locale, &asked.title);
        wrapped(ui, &title, theme::medium(13.0), palette.danger);
        for line in &asked.lines {
            wrapped(ui, &words(locale, line), theme::regular(12.5), palette.text);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let accept = words(locale, &asked.accept);
            if theme::soft_button(ui, &palette, None, &accept, false).clicked() {
                wanted = Some(form.save(asked.asks));
            }
            let cancel = fork_tr(locale, "Cancel");
            if theme::soft_button(ui, &palette, None, &cancel, false).clicked() {
                form.asking = false;
            }
        });
        return wanted;
    }
    ui.horizontal(|ui| {
        ui.add_enabled_ui(form.can_save(), |ui| {
            let save = fork_tr(locale, "Save");
            if theme::soft_button(ui, &palette, None, &save, false).clicked() {
                wanted = form.press_save();
            }
        });
        let back = form.draft.recommended();
        ui.add_enabled_ui(back != form.draft, |ui| {
            let label = fork_tr(locale, "Back to recommended");
            if theme::soft_button(ui, &palette, Some(Icon::Undo), &label, false).clicked() {
                form.fresh += 1;
                form.edit(|draft, _| *draft = back);
            }
        });
    });
    wanted
}

fn switch(ui: &mut egui::Ui, on: &mut bool, label: &str) {
    let response = widgets::switch(ui, on);
    theme::reveal_focus(&response);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *on, label)
    });
}

fn limit(ui: &mut egui::Ui, app: &App, id: egui::Id, row: &Row, draft: &Settings) -> Option<u64> {
    let (locale, palette) = (app.locale, app.palette);
    let value = row.limit.of(draft);
    // The interval is kept in thousandths and typed in seconds.
    let (scale, unit) = match row.limit {
        Limit::Interval => (1_000, Some(fork_tr(locale, "seconds"))),
        _ => (1, None),
    };
    let label = words(locale, &row.name);
    let mut typed = None;
    widgets::setting_row(ui, &palette, &label, "", |ui| {
        let unit = unit.as_deref();
        typed = count(
            ui,
            app,
            id.with(row.limit),
            (&label, unit),
            value.div_ceil(scale),
        );
    });
    if let Some(note) = &row.note {
        let color = if row.zone >= Zone::Ask {
            palette.danger
        } else {
            palette.secondary
        };
        wrapped(ui, &words(locale, note), theme::regular(12.5), color);
    }
    typed.map(|value| value.saturating_mul(scale))
}

/// The limits the outbox counts.
fn caps(ui: &mut egui::Ui, app: &App, id: egui::Id, form: &mut Form) {
    let (locale, palette) = (app.locale, app.palette);
    type Field = fn(&mut Caps) -> &mut u32;
    let fields: [(&'static str, Field); 3] = [
        ("Messages a day, for each plugin", |caps| &mut caps.sends),
        ("Messages a day to one chat, for each plugin", |caps| {
            &mut caps.sends_to_chat
        }),
        (
            "Chats a day where nobody wrote in the last 24 hours, all plugins together",
            |caps| &mut caps.cold_chats,
        ),
    ];
    for (source, field) in fields {
        let label = fork_tr(locale, source);
        let value = *field(&mut form.caps);
        let usual = *field(&mut Caps::default());
        let mut typed = None;
        widgets::setting_row(ui, &palette, &label, "", |ui| {
            typed = count(ui, app, id.with(source), (&label, None), value.into());
        });
        if value > usual {
            let note = fork_tr(
                locale,
                "Above {count}, the risk of losing the number grows.",
            )
            .replace("{count}", &usual.to_string());
            wrapped(ui, &note, theme::regular(12.5), palette.danger);
        }
        if let Some(value) = typed {
            let value = u32::try_from(value).unwrap_or(u32::MAX);
            form.edit(|_, caps| *field(caps) = value);
        }
    }
    ui.add_space(8.0);
}

fn hours(
    ui: &mut egui::Ui,
    app: &App,
    id: egui::Id,
    row: &HoursRow,
    current: Hours,
) -> Option<Hours> {
    let (locale, palette) = (app.locale, app.palette);
    let id = id.with(row.days);
    let label = words(locale, &row.name);
    let kinds = [
        ("Closed", Hours::Closed),
        ("All day", Hours::AllDay),
        // What is recommended, until the user writes others.
        (
            "Hours of the day",
            Settings::default().pace.hours(Days::Weekdays),
        ),
    ];
    let same = |hours: Hours| std::mem::discriminant(&hours) == std::mem::discriminant(&current);
    let shown = kinds
        .iter()
        .find(|(_, hours)| same(*hours))
        .map(|(source, _)| fork_tr(locale, source))
        .unwrap_or_default();
    let mut changed = None;
    widgets::setting_row(ui, &palette, &label, "", |ui| {
        let response = egui::ComboBox::from_id_salt(id)
            .selected_text(shown.as_ref())
            .width(180.0_f32.min(ui.available_width()))
            .show_ui(ui, |ui| {
                for (source, hours) in kinds {
                    if theme_option(ui, &palette, &fork_tr(locale, source), same(hours))
                        && !same(hours)
                    {
                        changed = Some(hours);
                    }
                }
            })
            .response;
        response.widget_info(|| {
            let text = format!("{label}: {shown}");
            egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), text)
        });
    });
    if let Hours::Between { from, to } = current {
        ui.horizontal(|ui| {
            for (source, time, first) in [("From", from, true), ("To", to, false)] {
                let name = fork_tr(locale, source);
                theme::text(ui, name.as_ref(), theme::regular(13.0), palette.text);
                let name = format!("{label}, {name}");
                if let Some(time) = clock(ui, app, id.with(first), &name, time) {
                    changed = Some(if first {
                        Hours::Between { from: time, to }
                    } else {
                        Hours::Between { from, to: time }
                    });
                }
            }
        });
    }
    if let Some(note) = &row.note {
        wrapped(
            ui,
            &words(locale, note),
            theme::regular(12.5),
            palette.danger,
        );
    }
    changed
}

/// `unit` is written beside the number.
fn count(
    ui: &mut egui::Ui,
    app: &App,
    id: egui::Id,
    (label, unit): (&str, Option<&str>),
    value: u64,
) -> Option<u64> {
    let read = |text: &str| text.trim().parse::<u32>().ok().map(u64::from);
    let wrong = fork_tr(app.locale, "Type a number from {min} to {max}.")
        .replace("{min}", "0")
        .replace("{max}", &u32::MAX.to_string());
    typed(ui, app, id, (label, unit), &value.to_string(), &wrong, read)
}

fn clock(
    ui: &mut egui::Ui,
    app: &App,
    id: egui::Id,
    label: &str,
    value: TimeOfDay,
) -> Option<TimeOfDay> {
    let wrong = fork_tr(app.locale, "Write an hour from 00:00 to 23:59.");
    let read = |text: &str| text.trim().parse().ok();
    typed(ui, app, id, (label, None), &value.to_string(), &wrong, read)
}

/// A short text that stands for a value. One that cannot be read changes
/// nothing, and stays with its reason until it is corrected.
fn typed<T>(
    ui: &mut egui::Ui,
    app: &App,
    id: egui::Id,
    (label, unit): (&str, Option<&str>),
    value: &str,
    wrong: &str,
    read: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let palette = app.palette;
    let kept = id.with("typed");
    let mut text = ui
        .data(|data| data.get_temp::<String>(kept))
        .unwrap_or_else(|| value.to_owned());
    let mut changed = None;
    ui.vertical(|ui| {
        let field = egui::TextEdit::singleline(&mut text)
            .id(id)
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .char_limit(10)
            .desired_width(70.0);
        let response = match unit {
            // In a row of their own: this column takes the whole width.
            Some(unit) => {
                ui.horizontal(|ui| {
                    let response = ui.add(field);
                    theme::text(ui, unit, theme::regular(13.0), palette.text);
                    response
                })
                .inner
            }
            None => ui.add(field),
        };
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::text_edit(ui.is_enabled(), value, text.as_str(), "");
            info.label = Some(label.to_owned());
            info
        });
        let understood = read(&text);
        let is_wrong = understood.is_none();
        if response.changed() {
            changed = understood;
        }
        if is_wrong {
            theme::paragraph(ui, wrong, theme::regular(12.5), palette.danger);
        }
        // Asked first: egui answers it under the lock `data_mut` holds.
        let keep = response.changed() || response.has_focus() || is_wrong;
        ui.data_mut(|data| {
            if keep {
                data.insert_temp(kept, text);
            } else {
                data.remove::<String>(kept);
            }
        });
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::pacing::Back;
    use crate::plugins::pacing::Stopped;

    fn sheet() -> Sheet {
        Sheet {
            settings: Settings::default(),
            caps: Caps::default(),
            stopped: None,
        }
    }

    fn form() -> Form {
        Form::new(sheet(), "+55 11 90000-0000".to_owned())
    }

    fn set(form: &mut Form, limit: Limit, value: u64) {
        form.edit(|draft, _| limit.set(draft, value));
    }

    #[test]
    fn save_asks_first_and_sends_what_was_confirmed() {
        let mut form = form();
        assert!(!form.can_save());
        set(&mut form, Limit::Minute, 4);
        let Some(What::Save { confirmed, .. }) = form.press_save() else {
            panic!("above the recommended value, nothing is asked");
        };
        assert!(confirmed.is_empty());

        set(&mut form, Limit::Minute, 8);
        assert!(form.press_save().is_none() && form.asking);
        // Another value is another question.
        set(&mut form, Limit::Minute, 9);
        assert!(!form.asking);
        assert!(form.press_save().is_none());
        let asked = form.page.confirmation.clone().unwrap();
        assert_eq!(asked.asks, [Ask::Limit(Limit::Minute, 9)]);

        set(&mut form, Limit::Minute, 11);
        assert!(!form.can_save(), "past the ceiling");
        form.edit(|draft, caps| {
            Limit::Minute.set(draft, 3);
            caps.cold_chats = 1;
        });
        assert!(form.can_save(), "a limit of plugins alone");
    }

    #[test]
    fn a_draft_outlives_what_changes_underneath_until_it_is_saved() {
        let mut form = form();
        set(&mut form, Limit::Hour, 20);
        let refused = Sheet {
            stopped: Some(Stopped {
                at: 1,
                back: Back::default(),
            }),
            ..sheet()
        };
        form.take(refused.clone(), None);
        assert_eq!(Limit::Hour.of(&form.draft), 20);
        assert!(
            !form.page.stopped.is_empty(),
            "and the refusal shows at once"
        );

        let mut saved = refused;
        saved.settings = form.draft.clone();
        let before = form.fresh;
        form.take(saved.clone(), Some(&Saved::Done));
        assert!(!form.is_changed());
        assert_eq!(form.fresh, before, "no field on screen loses its text");
        // Nothing typed: it follows what is in force.
        form.take(sheet(), None);
        assert_eq!(form.draft, sheet().settings);
        assert!(form.fresh > before);
    }

    #[test]
    fn the_page_draws_every_state_with_a_name_for_each_control() {
        let folder = tempfile::tempdir().unwrap();
        let (app, _events) = App::headless(
            crate::paths::AppDirs::under(folder.path()),
            crate::settings::Settings::default(),
        );
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::apply(&ctx, &app.palette);
        ctx.enable_accesskit();
        let mut form = form();
        form.sheet.stopped = Some(Stopped {
            at: 1,
            back: Back::default(),
        });
        form.edit(|draft, caps| {
            Limit::Minute.set(draft, 8);
            draft.pace.rest = false;
            draft.pace.set_hours(Days::Saturday, Hours::AllDay);
            caps.cold_chats = 50;
        });
        form.asking = true;
        let mut said = Vec::new();
        let mut unit_is_whole = false;
        for frame in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700.0, 2_000.0),
                )),
                time: Some(f64::from(frame) * 0.1),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                assert!(fields(ui, &app, &mut form).is_none(), "nobody clicked");
            });
            output.textures_delta.clear();
            unit_is_whole = output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text)
                    if text.galley.text() == "seconds" && !text.galley.elided)
            });
            let update = output.platform_output.accesskit_update.take().unwrap();
            said = update
                .nodes
                .iter()
                .flat_map(|(_, node)| [node.label(), node.value()])
                .flatten()
                .map(str::to_owned)
                .collect();
        }
        assert!(unit_is_whole, "the unit has its room beside the number");
        let says = |text: &str| said.iter().any(|said| said.contains(text));
        for text in [
            "Start sending again",
            "Messages a minute",
            "more than the recommended",
            "Monday to Friday",
            "All day",
            "Pauses for meals",
            "Above 20, the risk",
            "50 people take about",
            "+55 11 90000-0000",
            "Save all the same",
        ] {
            assert!(says(text), "{text}: {said:?}");
        }
        assert!(!says("batch"), "batches come later");
    }
}
