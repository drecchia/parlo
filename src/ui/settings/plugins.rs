//! Parlo (fork): the plugins ([`crate::plugins`]) in the window: what is
//! installed, what each plugin may do and where, and the consent that lets one
//! in. They have a page of their own, [`page`], which Settings only leads to.
//!
//! What is typed or picked here and not confirmed belongs to the view: it
//! lives in a thread-local of the window's thread and starts over once
//! the page is left.

mod declared;
pub(crate) mod doors;
mod exits;
mod folders;
pub(crate) mod market;
mod pace;
pub(crate) mod page;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use crate::app::App;
use crate::fork_text::{self, FieldExt};
use crate::i18n::Locale;
use crate::model::Action;
use crate::plugins::authorize::Scope;
use crate::plugins::consent::{Limit, Line, Sharing};
use crate::plugins::engine::Status;
use crate::plugins::host::Shared;
use crate::plugins::host::files::{Question, Row};
use crate::plugins::host::updates::{Followed, Waiting};
use crate::plugins::install::bundled::{Bundle, Offer};
use crate::plugins::install::registry::{Kept, Origin};
use crate::plugins::install::{Accepted, Asks, SafeMode, Why};
use crate::plugins::manifest::{MESSAGES_SEND, SettingScope};
use crate::plugins::source::{OFFICIAL_NAME, Place, list};
use crate::plugins::text::{Labels, Titles, fork_tr, fork_words};
use crate::plugins::types::{Label, Star, UiKey, draft};
use crate::plugins::ui::Anchor;
use crate::plugins::window;
use crate::theme::{self, Icon, Palette};

use super::{Control, Filter as Search, Section, Text, widgets};

pub(crate) use declared::of_chat;
pub(crate) use page::{At, open_page};

fn translated(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: fork_tr(locale, source),
        source: source.into(),
    }
}

const DESCRIPTION: &str = "Plugins add features to Parlo. Each one reaches only what you agree to, in the chats you pick.";

/// Where a plugin may work, while the user picks it.
#[derive(Clone, Debug, PartialEq)]
struct Access {
    everywhere: Reach,
    accounts: BTreeSet<String>,
    chats: BTreeMap<String, BTreeSet<String>>,
    /// None for a plugin that never sees them.
    locked_chats: Option<bool>,
    /// What waited in the feature before it is not sent.
    drop_waiting: bool,
    search: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Everywhere,
    Accounts,
    Chats,
}

impl Access {
    fn new(scope: &Scope, locked_chats: Option<bool>) -> Self {
        let mut access = Self {
            everywhere: Reach::Everywhere,
            accounts: BTreeSet::new(),
            chats: BTreeMap::new(),
            locked_chats,
            drop_waiting: false,
            search: String::new(),
        };
        match scope {
            Scope::EveryAccount => {}
            Scope::Accounts(accounts) => {
                access.everywhere = Reach::Accounts;
                access.accounts.clone_from(accounts);
            }
            Scope::Chats(chats) => {
                access.everywhere = Reach::Chats;
                access.chats.clone_from(chats);
            }
        }
        access
    }

    /// What is picked, whatever was looked at on the way.
    fn picked(&self) -> Self {
        let mut picked = self.clone();
        picked.search.clear();
        if picked.everywhere != Reach::Accounts {
            picked.accounts.clear();
        }
        if picked.everywhere == Reach::Chats {
            picked.chats.retain(|_, chats| !chats.is_empty());
        } else {
            picked.chats.clear();
        }
        picked
    }

    /// The user's answer; none while nothing is picked.
    fn accepted(&self) -> Option<Accepted> {
        let scope = match self.everywhere {
            Reach::Everywhere => Scope::EveryAccount,
            Reach::Accounts if self.accounts.is_empty() => return None,
            Reach::Accounts => Scope::Accounts(self.accounts.clone()),
            Reach::Chats if self.chats.values().all(BTreeSet::is_empty) => return None,
            Reach::Chats => Scope::Chats(self.chats.clone()),
        };
        Some(Accepted {
            scope,
            locked_chats: self.locked_chats == Some(true),
            drop_waiting: self.drop_waiting,
        })
    }
}

#[derive(Default)]
struct View {
    /// The access picked for the question on screen, by its number.
    answering: Option<(u64, Access)>,
    /// The installed plugin whose access is being changed.
    changing: Option<(String, Access)>,
    /// The plugin whose removal waits for a confirmation, and whether what it
    /// keeps goes too.
    removing: Option<(String, bool)>,
    /// The plugin that checks what is sent and is turned off once the user
    /// says so again.
    turning_off: Option<String>,
    /// The removed plugin whose data is deleted once the user says so again.
    forgetting: Option<String>,
    /// The plugin whose log is shown, and when it was last asked for.
    log: Option<(String, f64)>,
    /// What a click opened may be below the window's edge: it scrolls there
    /// once.
    reveal: bool,
    /// The address of the repository to add, while it is typed.
    address: String,
    /// What Parlo was last asked to add.
    asked: Option<Place>,
    /// The list of what there is to install is open.
    market: bool,
    /// What the user types to find a plugin.
    filter: String,
    /// The repository that is removed once the user says so again.
    leaving: Option<Place>,
    /// The pass the page was last drawn in, and its place then; 0 before the
    /// first.
    drawn: u64,
    at: At,
    /// The plugin whose menu is held open.
    #[cfg(any(test, feature = "demo"))]
    menu_for_demo: Option<String>,
}

impl View {
    /// Takes back what waits for a second click, if anything does.
    fn close_questions(&mut self) -> bool {
        // Each of them, and not only up to the first.
        [
            self.removing.take().is_some(),
            self.turning_off.take().is_some(),
            self.forgetting.take().is_some(),
            self.leaving.take().is_some(),
        ]
        .contains(&true)
    }

    /// Whether the user picked other places for this plugin and did not save
    /// them.
    fn is_access_changed(&self, app: &App, id: &str) -> bool {
        let mut rows = app.plugins.listing.rows.iter();
        let picked = self.changing.as_ref().filter(|(of, _)| of == id);
        picked
            .zip(rows.find(|row| row.id == id))
            .is_some_and(|((_, access), row)| {
                let saved = Access::new(&row.scope, row.locked_chats);
                access.picked() != saved.picked()
            })
    }
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
}

/// `sections` with the one that leads to the plugins before About, when they
/// can be used here.
pub(super) fn with_section(app: &App, mut sections: Vec<Section>) -> Vec<Section> {
    if app.plugins.available() {
        let at = sections
            .iter()
            .position(|section| section.title.source == "About")
            .unwrap_or(sections.len());
        sections.insert(at, section(app));
    }
    sections
}

/// How many plugins have a newer version for the user to take.
pub(crate) fn updates(app: &App) -> usize {
    let rows = &app.plugins.listing.rows;
    rows.iter().filter(|row| has_update(row)).count()
}

/// Whether there is a newer version for the user to take.
fn has_update(row: &Row) -> bool {
    let of_parlo = row.waiting.as_ref();
    let followed = row.followed.as_ref();
    of_parlo.is_some_and(|(_, asks)| *asks != Asks::OtherOrigin)
        || followed.is_some_and(|followed| {
            matches!(
                followed.waiting,
                Some(Waiting::Update(_) | Waiting::Consent { .. })
            )
        })
}

/// One line, which opens the page. The search finds it by what is there.
fn section(app: &App) -> Section {
    let locale = app.locale;
    let mut section = Section::new(translated(locale, "Plugins"));
    let words = [pace::TITLE, page::ORDER, page::REPOSITORIES];
    let mut keywords: Vec<Text> = words.map(|source| translated(locale, source)).into();
    let listing = &app.plugins.listing;
    let titles = listing.rows.iter().map(|row| &row.look.titles);
    let titles = titles.chain(listing.offers.iter().map(|offer| &offer.titles));
    keywords.extend(titles.map(|titles| titles.both_names(locale).into_owned().into()));
    let row = super::Row {
        title: translated(locale, "Plugins"),
        description: translated(locale, DESCRIPTION),
        keywords,
    };
    let open = |ui: &mut egui::Ui, app: &mut App| {
        let (palette, locale) = (app.palette, app.locale);
        let label = fork_tr(locale, "Open Plugins");
        if theme::soft_button(ui, &palette, Some(Icon::Puzzle), &label, false).clicked() {
            let search = Search::new(&app.settings_search);
            let paced = !search.is_empty() && search.finds(&translated(locale, pace::TITLE));
            open_page(app, if paced { At::Pace } else { At::List });
        }
    };
    section.entries.push((row, Control::Row(Box::new(open))));
    section
}

/// A card of the page under its title, as Settings has them.
fn part(ui: &mut egui::Ui, palette: &Palette, title: &str, contents: impl FnOnce(&mut egui::Ui)) {
    super::section(ui, palette, title, |ui| {
        ui.set_width(ui.available_width());
        contents(ui);
        ui.add_space(10.0);
    });
}

/// Between two plugins, whose own settings look like the ones around them.
fn divider(ui: &mut egui::Ui, palette: &Palette) {
    ui.add_space(14.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    let line = egui::Stroke::new(1.0, palette.outline);
    ui.painter().hline(rect.x_range(), rect.center().y, line);
    ui.add_space(14.0);
}

/// A plugin's name, larger than those of its settings, and what it does now;
/// the control stands at the end.
fn heading(
    ui: &mut egui::Ui,
    palette: &Palette,
    name: &str,
    state: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        crate::ui::mirror::vertical(ui, |ui| {
            ui.set_width((ui.available_width() - 160.0).max(120.0));
            wrapped(ui, name, theme::semibold(16.0), palette.text);
            if !state.is_empty() {
                wrapped(ui, state, theme::regular(12.5), palette.secondary);
            }
        });
        let layout = crate::ui::mirror::from_end(ui, egui::Align::Center);
        ui.with_layout(layout, control);
    });
    ui.add_space(4.0);
}

/// A link to the folder a plugin comes from.
fn repository(ui: &mut egui::Ui, app: &mut App, place: &Place) {
    let color = app.palette.link;
    if theme::link(ui, place.name(), theme::regular(12.5), color).clicked() {
        app.actions.push(Action::OpenUrl(place.link()));
    }
}

/// What a newer version has that the user has to agree to, a line each.
fn more(locale: Locale, waiting: &Waiting) -> Vec<String> {
    let Waiting::Consent { more, renamed, .. } = waiting else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if *renamed {
        lines.push(fork_tr(locale, "It goes by another name now.").into_owned());
    }
    if !more.is_empty() {
        let more: Vec<_> = more.iter().map(|may| fork_tr(locale, may)).collect();
        let text = fork_tr(locale, "It asks for more than you agreed to: {what}.");
        lines.push(text.replace("{what}", &more.join("; ")));
    }
    lines
}

/// Where a plugin comes from, in a line.
fn from(locale: Locale, row: &Row) -> String {
    let from = match &row.origin {
        Origin::Official if row.listed => "From {name}",
        Origin::Official => "Comes with Parlo",
        Origin::Development(_) => "From the development folder",
        Origin::Local => "From a file, not verified by anyone",
        Origin::GitHub(_) => "From GitHub, not verified by anyone",
    };
    fork_tr(locale, from).replace("{name}", OFFICIAL_NAME)
}

/// What the page says of the versions of a plugin from a repository, a line
/// each and whether the user should mind; `brief` only what there is to do or
/// to know.
fn versions(locale: Locale, followed: &Followed, brief: bool) -> Vec<(String, bool)> {
    let say = |source, version: Option<&semver::Version>| {
        let text = fork_tr(locale, source);
        match version {
            Some(version) => text.replace("{version}", &version.to_string()),
            None => text.into_owned(),
        }
    };
    let mut lines = Vec::new();
    if let Some(before) = followed.before.as_ref().filter(|_| !brief) {
        lines.push((say("Updated from {version}", Some(before)), false));
    }
    if let Some(avoided) = &followed.avoided {
        let source = "Parlo went down after you updated to version {version}, so it went back to this one. It does not offer that version again.";
        lines.push((say(source, Some(avoided)), true));
    }
    match &followed.waiting {
        None => {}
        Some(Waiting::Update(version)) => {
            lines.push((say("Version {version} is available.", Some(version)), false));
            if !brief {
                let source = "It asks for nothing more than the one you have.";
                lines.push((say(source, None), false));
            }
        }
        // What more it asks for is in the list of updates.
        Some(Waiting::Consent { version, .. }) => {
            lines.push((say("Version {version} is available.", Some(version)), false));
        }
        Some(Waiting::NewerParlo(version)) => {
            lines.push((
                say("Version {version} needs a newer Parlo.", Some(version)),
                false,
            ));
        }
    }
    if followed.lost {
        let source = "Its repository could not be read for a week, so Parlo does not know of newer versions.";
        lines.push((say(source, None), true));
    }
    if followed.removed {
        let source = "You took its repository from the list, so Parlo does not look for newer versions. To have them again, add it again.";
        lines.push((say(source, None), false));
    }
    if followed.old_address {
        let source = "It came from an address of one plugin, and Parlo takes plugins only from repositories now. To have newer versions, add the repository of its author and install it from there.";
        lines.push((say(source, None), false));
    }
    if followed.gone {
        let source = "Its repository does not have this plugin any more. It goes on as it is.";
        lines.push((say(source, None), true));
    }
    lines
}

/// What a plugin is called: one that comes with Parlo in the reader's language,
/// any other also as its author calls it.
fn name(titles: &Titles, origin: &Origin, locale: Locale) -> String {
    match origin {
        Origin::Official => titles.name(locale).to_owned(),
        _ => titles.both_names(locale).into_owned(),
    }
}

/// Why no plugin is on, when something is wrong with all of them.
fn trouble(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>) {
    let palette = app.palette;
    let locale = app.locale;
    ui.add_space(8.0);
    if let Some(trouble) = &app.plugins.listing.trouble {
        let (source, why) = trouble.words();
        let text = fork_tr(locale, source).replace("{why}", &why);
        wrapped(ui, &text, theme::regular(12.5), palette.danger);
        if theme::soft_button(
            ui,
            &palette,
            None,
            &fork_tr(locale, "Start with an empty list"),
            false,
        )
        .clicked()
        {
            host.files().run(|files| files.start_over());
        }
        ui.add_space(10.0);
    }
    if let Some(why) = app.plugins.listing.safe_mode {
        let why = match why {
            SafeMode::Crashes => {
                "Every plugin is off in this run, because Parlo went down soon after starting twice in a row. Restart Parlo to have them on again. If it goes down again, first turn off here the plugin you added last."
            }
            SafeMode::Asked => {
                "Every plugin is off in this run, because Parlo was started with PARLO_SAFE_MODE. Start it without that to have them on again."
            }
            SafeMode::Unwritable => {
                "Every plugin is off in this run, because Parlo cannot save its list of plugins: the disk may be full. What one of them would have checked waits for you. Make room and restart Parlo."
            }
        };
        wrapped(
            ui,
            &fork_tr(locale, why),
            theme::regular(12.5),
            palette.warning,
        );
        ui.add_space(10.0);
    }
}

/// A plugin that comes with Parlo and that the user did not allow, or removed.
fn offer_row(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, offer: Offer) {
    let palette = app.palette;
    let locale = app.locale;
    let title = format!("{} {}", offer.titles.name(locale), offer.version);
    ui.horizontal_top(|ui| {
        market::picture(ui, &palette, offer.icon.as_ref());
        crate::ui::mirror::vertical(ui, |ui| {
            ui.set_width((ui.available_width() - 130.0).max(110.0));
            wrapped(ui, &title, theme::semibold(14.5), palette.text);
            let about = offer.titles.description(locale);
            wrapped(ui, about, theme::regular(12.5), palette.text);
            let state = fork_tr(locale, "Comes with Parlo, off");
            wrapped(ui, &state, theme::regular(12.5), palette.secondary);
        });
        let layout = crate::ui::mirror::from_end(ui, egui::Align::Min);
        ui.with_layout(layout, |ui| {
            let label = fork_tr(locale, "Turn on…");
            if market::button_for(ui, &palette, None, &label, &title) {
                host.files()
                    .run(move |files| files.propose_bundled(&offer.id));
            }
        });
    });
}

/// What a removed plugin is called. Its translations went with its package;
/// one of Parlo's is still offered, with its own.
fn kept_name(app: &App, kept: &Kept) -> String {
    let mut offers = app.plugins.listing.offers.iter();
    let offer = offers.find(|offer| kept.origin == Origin::Official && offer.id == kept.id);
    let name = offer.map(|offer| offer.titles.name(app.locale));
    name.unwrap_or(&kept.name).to_owned()
}

/// A plugin that is gone, whose data is not.
fn kept_row(ui: &mut egui::Ui, app: &App, view: &mut View, host: &Arc<Shared>, kept: &Kept) {
    let (palette, locale) = (app.palette, app.locale);
    let state = fork_tr(locale, "Removed. What it kept is still here.");
    let delete = fork_tr(locale, "Delete what it kept");
    ui.push_id(("plugin-kept", &kept.id), |ui| {
        heading(ui, &palette, &kept_name(app, kept), &state, |_| {});
        if view.forgetting.as_ref() != Some(&kept.id) {
            if theme::soft_button(
                ui,
                &palette,
                Some(Icon::Trash),
                &format!("{delete}…"),
                false,
            )
            .clicked()
            {
                view.forgetting = Some(kept.id.clone());
            }
            return;
        }
        ui.horizontal(|ui| {
            if theme::pill_button(ui, &palette, &delete, true).clicked() {
                let id = kept.id.clone();
                host.files().run(move |files| files.forget_kept(&id));
                view.forgetting = None;
            }
            if theme::pill_button(ui, &palette, &fork_tr(locale, "Cancel"), false).clicked() {
                view.forgetting = None;
            }
        });
    });
}

/// A folder of the development folder that is not installed.
fn folder_row(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, folder: PathBuf) {
    let palette = app.palette;
    let locale = app.locale;
    let name = folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    heading(
        ui,
        &palette,
        &name,
        &fork_tr(locale, "In the development folder, not installed"),
        |ui| {
            if theme::soft_button(
                ui,
                &palette,
                Some(Icon::Plus),
                &fork_tr(locale, "Install…"),
                false,
            )
            .clicked()
            {
                host.files().run(move |files| files.propose(&folder));
            }
        },
    );
}

/// What there is to say of the plugin's state beyond what its switch does, in
/// a line, and whether it needs the user.
fn state_line(locale: Locale, host: &Arc<Shared>, row: &Row) -> (String, bool) {
    let status = host.engine().status(&row.id);
    let say = |source| (fork_tr(locale, source).into_owned(), true);
    match &row.off {
        Some(Why::BuiltIn) => (
            fork_tr(locale, "Off: this Parlo does the same without it").into_owned(),
            false,
        ),
        Some(Why::Disabled) => (String::new(), false),
        Some(Why::OwnSwitch) => (
            fork_tr(
                locale,
                "It was on, but its own switch was off. That switch is gone, so now the plugin itself is off.",
            )
            .into_owned(),
            false,
        ),
        Some(Why::Crashed) if row.checks.is_empty() => {
            say("It does not run: Parlo went down while it was running.")
        }
        // On all the same: what it would have looked at does not just leave.
        Some(Why::Crashed) => say(
            "It does not run: Parlo went down while it was running. What it checks waits for you, or is sent unchecked where you allowed that.",
        ),
        Some(Why::Consent(_)) => {
            say("Off: it may do more in this version of Parlo than you agreed to.")
        }
        Some(Why::SafeMode) => (fork_tr(locale, "Off in this run").into_owned(), false),
        Some(Why::Removing) => (fork_tr(locale, "Being removed").into_owned(), false),
        Some(Why::Outdated) => say(
            "It does not run: it was built for an earlier Parlo and has to be updated. What it keeps stays.",
        ),
        Some(Why::Broken(why)) => (
            fork_tr(locale, "It cannot run: {why}").replace("{why}", why),
            true,
        ),
        None => match (status, idle(locale, host, row)) {
            (Some(status), _) if status.can_resume() => (paused(locale, status), true),
            (_, Some(text)) => (text, true),
            _ => (String::new(), false),
        },
    }
}

/// That a plugin that is on checks nothing, because of a setting of its own.
fn idle(locale: Locale, host: &Arc<Shared>, row: &Row) -> Option<String> {
    if row.checks.is_empty() {
        return None;
    }
    let live = host.live(&row.id)?;
    let setting = host.idle_guard(&live)?;
    let text = fork_tr(
        locale,
        "On, but it checks nothing until you turn on “{setting}” in its settings.",
    );
    Some(text.replace("{setting}", live.words(locale, &setting.label)))
}

/// What is not checked any more without this plugin.
fn unchecked(locale: Locale, row: &Row) -> String {
    let checks: Vec<_> = row
        .checks
        .iter()
        .map(|source| fork_tr(locale, source))
        .collect();
    fork_tr(locale, "It no longer checks before you send: {what}.")
        .replace("{what}", &checks.join(", "))
}

/// Which kinds of work are paused, and what that cost so far.
fn paused(locale: Locale, status: Status) -> String {
    let mut said: Vec<String> = [
        (
            status.ready_given_up,
            "Its start failed twice, so it may be missing from the menus.",
        ),
        (
            status.events_suspended,
            "It failed too often on new messages and gets none for now.",
        ),
        (
            status.actions_suspended,
            "It failed too often on what you clicked, which does nothing for now.",
        ),
        (
            status.hooks_suspended,
            "It failed too often on what you send, and does not look at it for now.",
        ),
        (
            status.needed_suspended,
            "It failed too often on what is on screen, and adds nothing new to it for now.",
        ),
        (
            status.due_suspended,
            "It failed too often at the times it had set, and is not called at them for now.",
        ),
        (
            status.served_suspended,
            "It failed too often on what other programs asked, which get no answer for now.",
        ),
    ]
    .into_iter()
    .filter(|(is, _)| *is)
    .map(|(_, source)| fork_tr(locale, source).into_owned())
    .collect();
    if status.missed > 0 {
        said.push(
            fork_tr(locale, "Messages it missed: {count}.")
                .replace("{count}", &status.missed.to_string()),
        );
    }
    said.push(fork_tr(locale, "Resume it to try again.").into_owned());
    said.join(" ")
}

/// The end of a plugin's log, read again while it is on screen.
fn log(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, id: &str, asked: &mut f64) {
    const EVERY: f64 = 1.0;
    let palette = app.palette;
    let now = ui.input(|input| input.time);
    if now - *asked >= EVERY {
        *asked = now;
        let id = id.to_owned();
        host.files().run(move |files| files.show_log(&id));
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(EVERY));
    let text = match &app.plugins.log {
        Some((of, text)) if of == id && !text.is_empty() => text.as_str(),
        _ => &fork_tr(app.locale, "The log is empty."),
    };
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .id_salt(("plugin-log", id))
        .max_height(200.0)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let text = egui::RichText::new(text)
                .font(egui::FontId::monospace(11.5))
                .color(palette.secondary);
            ui.add(fork_text::label(ui, text).selectable(true));
        });
}

/// The plugins that are on and read what this one shares, or share what it
/// reads, a line each.
fn pairs(app: &App, id: &str, sharing: &Sharing) -> Vec<String> {
    let locale = app.locale;
    let others = app.plugins.listing.rows.iter();
    others
        .filter(|other| other.id != id && other.is_on())
        .flat_map(|other| {
            sharing.pairs_with(&other.sharing).map(|source| {
                let name = name(&other.look.titles, &other.origin, locale);
                fork_tr(locale, source).replace("{plugin}", &name)
            })
        })
        .collect()
}

/// Where a plugin works, in a line.
fn reach(app: &App, scope: &Scope, locked_chats: bool) -> String {
    let locale = app.locale;
    let mut line = match scope {
        Scope::EveryAccount => fork_tr(locale, "Works in every account").into_owned(),
        Scope::Accounts(accounts) => {
            let names: Vec<_> = app
                .accounts
                .iter()
                .filter(|account| accounts.contains(account.id.as_str()))
                .map(account_name)
                .collect();
            fork_tr(locale, "Works in {accounts}").replace("{accounts}", &names.join(", "))
        }
        Scope::Chats(chats) => fork_tr(locale, "Works in {count} chosen chats").replace(
            "{count}",
            &chats.values().map(BTreeSet::len).sum::<usize>().to_string(),
        ),
    };
    if locked_chats {
        line.push_str(&fork_tr(locale, ", locked chats included"));
    }
    line
}

fn account_name(account: &crate::account::Account) -> String {
    account
        .me_name
        .clone()
        .or_else(|| account.me.clone())
        .unwrap_or_else(|| account.id.0.clone())
}

/// What the plugin asks for, and the user's answer.
fn consent(
    ui: &mut egui::Ui,
    app: &mut App,
    view: &mut View,
    host: &Arc<Shared>,
    question: &Question,
) {
    let palette = app.palette;
    let locale = app.locale;
    if view
        .answering
        .as_ref()
        .is_none_or(|(number, _)| *number != question.number)
    {
        let access = Access::new(&question.scope, question.locked_chats);
        view.answering = Some((question.number, access));
    }
    let Some((_, access)) = &mut view.answering else {
        return;
    };
    wrapped(
        ui,
        &format!(
            "{} {}",
            question.titles.both_names(locale),
            question.version
        ),
        theme::semibold(15.0),
        palette.text,
    );
    wrapped(
        ui,
        question.titles.description(locale),
        theme::regular(13.0),
        palette.secondary,
    );
    let (from, color) = match &question.origin {
        Origin::Official if question.listed => {
            ("From {name}, signed by Parlo's own key.", palette.secondary)
        }
        Origin::Official => ("Comes with Parlo", palette.secondary),
        Origin::Development(_) => (
            "From the development folder: nobody has checked it.",
            palette.warning,
        ),
        Origin::Local => (
            "From a file, not verified by anyone. Install it only if you trust who made it.",
            palette.warning,
        ),
        Origin::GitHub(_) => (
            "From GitHub, not verified by anyone. Install it only if you trust who made it.",
            palette.warning,
        ),
    };
    let from = fork_tr(locale, from).replace("{name}", OFFICIAL_NAME);
    wrapped(ui, &from, theme::regular(12.5), color);
    let (place, who) = match &question.origin {
        Origin::GitHub(place) if question.signed => (
            Some(place.clone()),
            Some("Its author signs it: Parlo takes newer versions only from them."),
        ),
        Origin::GitHub(place) => (
            Some(place.clone()),
            Some(
                "It is not signed: whoever controls the repository decides what the newer versions do.",
            ),
        ),
        Origin::Official if question.listed => (Some(Place::official()), None),
        _ => (None, None),
    };
    if let Some(place) = place {
        repository(ui, app, &place);
        let updates = "Parlo looks there once a day, and says on this page when there is a newer version. It installs one only when you click Update.";
        let who = who.map(|who| (who, palette.warning));
        for (text, color) in [(updates, palette.secondary)].into_iter().chain(who) {
            wrapped(ui, &fork_tr(locale, text), theme::regular(12.5), color);
        }
    }
    let why = match question.asks {
        Asks::First => None,
        Asks::Wider => Some("This version asks for more than the one you have. What is new:"),
        Asks::Renamed => Some("It goes by another name now."),
        Asks::OtherOrigin => Some("It comes from another place than the one you have."),
    };
    if let Some(why) = why {
        wrapped(
            ui,
            &fork_tr(locale, why),
            theme::regular(12.5),
            palette.warning,
        );
    }
    // It can ask for more and call itself something else at once.
    if question.asks == Asks::Wider && question.inherits.is_some() {
        wrapped(
            ui,
            &fork_tr(locale, "It goes by another name now."),
            theme::regular(12.5),
            palette.warning,
        );
    }
    if let Some(kept) = &question.kept {
        let from = match &kept.origin {
            Origin::GitHub(place) => place.name(),
            Origin::Official => fork_tr(locale, "Comes with Parlo").into_owned(),
            Origin::Development(_) => fork_tr(locale, "From the development folder").into_owned(),
            Origin::Local => fork_tr(locale, "From a file, not verified by anyone").into_owned(),
        };
        let text = fork_tr(
            locale,
            "It takes over what a plugin you removed left here: {plugin} ({from}). If that was another plugin, first delete what it kept on this page.",
        )
        .replace("{from}", &from)
        .replace("{plugin}", &kept_name(app, kept));
        wrapped(ui, &text, theme::regular(12.5), palette.warning);
    }
    if let Some(inherits) = &question.inherits {
        let text = fork_tr(
            locale,
            "It takes the place of {plugin}, with everything that one kept and its settings. {reach}.",
        )
        .replace("{plugin}", &app.plugin_name(&question.id, &inherits.name))
        .replace("{reach}", &reach(app, &inherits.scope, inherits.locked_chats));
        wrapped(ui, &text, theme::regular(12.5), palette.warning);
    }
    ui.add_space(8.0);
    for (index, line) in question.lines.iter().enumerate() {
        // The outcome leads: it is what the rest adds up to.
        let (font, color) = if index == 0 {
            (theme::semibold(13.5), palette.text)
        } else {
            (theme::regular(13.0), palette.text)
        };
        wrapped(ui, &fork_tr(locale, line.source), font, color);
        if let Some(limits) = limits(locale, line, &question.settings) {
            wrapped(ui, &limits, theme::regular(12.5), palette.secondary);
        }
    }
    for text in pairs(app, &question.id, &question.sharing) {
        wrapped(ui, &text, theme::regular(13.0), palette.text);
    }
    brought(ui, app, question);
    if question.has_waiting {
        ui.add_space(8.0);
        let label = fork_tr(locale, "Cancel the messages that wait");
        let about = fork_tr(
            locale,
            "None of them is sent, and the programs that asked hear that they were cancelled.",
        );
        widgets::setting_row(ui, &palette, &label, &about, |ui| {
            let response = widgets::switch(ui, &mut access.drop_waiting);
            theme::reveal_focus(&response);
            response.widget_info(|| {
                let on = access.drop_waiting;
                egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, &*label)
            });
        });
    }
    ui.add_space(10.0);
    access_form(ui, app, access);
    let accepted = access.accepted();
    let number = question.number;
    let mut answered = false;
    ui.horizontal(|ui| {
        ui.add_enabled_ui(accepted.is_some(), |ui| {
            let agree = if question.from.is_some() {
                "Allow and update"
            } else {
                "Allow and turn on"
            };
            if theme::pill_button(ui, &palette, &fork_tr(locale, agree), true).clicked() {
                host.files()
                    .run(move |files| files.answer_to(number, accepted));
                answered = true;
            }
        });
        if theme::pill_button(ui, &palette, &fork_tr(locale, "Not now"), false).clicked() {
            host.files().run(move |files| files.answer_to(number, None));
            answered = true;
        }
    });
    if answered {
        app.plugins.question = None;
        view.answering = None;
    }
    ui.add_space(10.0);
}

/// What comes along from the feature a plugin takes the place of: agreeing to
/// the plugin agrees to this.
fn brought(ui: &mut egui::Ui, app: &App, question: &Question) {
    if question.brings.is_empty() {
        return;
    }
    let (palette, locale) = (app.palette, app.locale);
    ui.add_space(10.0);
    let title = fork_tr(locale, "Comes along from before");
    wrapped(ui, &title, theme::semibold(13.5), palette.text);
    let translate = |source: &str| fork_words(locale, source).map(str::to_owned);
    let name = question.titles.name(locale);
    for line in &question.brings {
        let mut line = line.clone();
        if let Label::Key { args, .. } = &mut line
            && let Some(plugin) = args.get_mut("plugin")
        {
            *plugin = name.into();
        }
        let line = window::label_text(locale, &line, &translate, 1024);
        wrapped(ui, &line, theme::regular(13.0), palette.text);
    }
}

/// What the plugin's records keep on the disk, and the way to be rid of it: it
/// may be the only copy, so a second click decides.
fn kept_files(ui: &mut egui::Ui, app: &App, host: &Shared, plugin: &str) {
    let (palette, locale) = (app.palette, app.locale);
    let bytes = u64::try_from(host.kept_by(plugin)).unwrap_or(0);
    if bytes == 0 {
        return;
    }
    let id = egui::Id::unique(("plugin kept files", plugin));
    let asked = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
    ui.add_space(6.0);
    let text =
        fork_tr(locale, "Files it keeps: {size}").replace("{size}", &crate::util::bytes(bytes));
    wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    ui.horizontal_wrapped(|ui| {
        let mut next = asked;
        if asked {
            let delete = fork_tr(locale, "Delete them for good");
            if theme::pill_button(ui, &palette, &delete, true).clicked() {
                host.drop_kept(plugin);
                next = false;
            }
            next &= !theme::pill_button(ui, &palette, &fork_tr(locale, "Cancel"), false).clicked();
        } else {
            let delete = fork_tr(locale, "Delete these files");
            next = theme::soft_button(ui, &palette, Some(Icon::Trash), &delete, false).clicked();
        }
        ui.data_mut(|data| data.insert_temp(id, next));
    });
}

/// When a line of the consent applies, or none when it always does.
fn limits(locale: Locale, line: &Line, settings: &Labels) -> Option<String> {
    let list = |sources: &[&'static str]| {
        let words: Vec<_> = sources
            .iter()
            .map(|source| fork_tr(locale, source))
            .collect();
        words.join(", ")
    };
    let setting = |key: &str| settings.get(locale, key).to_owned();
    let said: Vec<String> = line
        .limits
        .iter()
        .map(|limit| match limit {
            Limit::Paths(paths) => paths.join(", "),
            Limit::Sends(kinds) => list(kinds),
            Limit::Unanswered(source, key) => {
                let label = key.as_deref().map(setting).unwrap_or_default();
                fork_tr(locale, source).replace("{setting}", &label)
            }
            Limit::Setting {
                key,
                starts_on,
                scope,
                chats,
            } => {
                let label = setting(key);
                let source = if *starts_on {
                    "Until you turn off “{setting}”"
                } else {
                    "Only while “{setting}” is on"
                };
                let mut said = fork_tr(locale, source).replace("{setting}", &label);
                // Where it is turned on, and which chats have it, decide as
                // much as whether it is.
                let place = match scope {
                    SettingScope::App => None,
                    SettingScope::Chat => Some("chosen in each chat"),
                    SettingScope::AppOverChat => Some("chosen for every chat or in each"),
                };
                let mut more: Vec<_> = place
                    .map(|place| fork_tr(locale, place).into_owned())
                    .into_iter()
                    .collect();
                if !chats.is_empty() {
                    more.push(list(chats));
                }
                if !more.is_empty() {
                    said.push_str(&format!(" ({})", more.join("; ")));
                }
                said
            }
            Limit::Messages(kinds) => list(kinds),
            Limit::Sender(source) => fork_tr(locale, source).into_owned(),
            Limit::Chats(kinds) => list(kinds),
        })
        .collect();
    (!said.is_empty()).then(|| said.join(" · "))
}

/// How many chats the search lists.
const FOUND: usize = 8;

/// Picks where a plugin works.
fn access_form(ui: &mut egui::Ui, app: &App, access: &mut Access) {
    let palette = app.palette;
    let locale = app.locale;
    for (reach, source) in [
        (Reach::Everywhere, "In every account"),
        (Reach::Accounts, "In some accounts"),
        (Reach::Chats, "In some chats"),
    ] {
        // One account has no other to leave out.
        if reach == Reach::Accounts && app.accounts.len() < 2 && access.everywhere != reach {
            continue;
        }
        let mut picked = access.everywhere == reach;
        if radio(ui, &palette, &mut picked, &fork_tr(locale, source)) {
            access.everywhere = reach;
        }
    }
    match access.everywhere {
        Reach::Everywhere => {}
        Reach::Accounts => {
            for account in &app.accounts {
                let id = account.id.as_str();
                let mut on = access.accounts.contains(id);
                if check(ui, &palette, &mut on, &account_name(account)) {
                    if on {
                        access.accounts.insert(id.to_owned());
                    } else {
                        access.accounts.remove(id);
                    }
                }
            }
        }
        Reach::Chats => chats(ui, app, access),
    }
    ui.add_space(4.0);
    if let Some(mut locked) = access.locked_chats
        && check(
            ui,
            &palette,
            &mut locked,
            &fork_tr(locale, "Include locked chats"),
        )
    {
        access.locked_chats = Some(locked);
    }
    ui.add_space(8.0);
}

/// The chats picked, then those the search finds, of the account on screen.
/// A locked chat is not listed: its name is behind the lock.
fn chats(ui: &mut egui::Ui, app: &App, access: &mut Access) {
    let palette = app.palette;
    let account = app.account().id.as_str().to_owned();
    ui.add(
        egui::TextEdit::singleline(&mut access.search)
            .id(egui::Id::unique("plugin-chat-search"))
            .fork_hint(ui, fork_tr(app.locale, "Search chats").into_owned())
            .font(theme::regular(13.0))
            .desired_width(320.0),
    );
    let needle = crate::util::search_key(access.search.trim());
    let picked = access.chats.entry(account).or_default();
    let mut found = 0;
    for chat in app.chats.iter().filter(|chat| !chat.locked) {
        let mut on = picked.contains(&chat.id);
        if !on {
            if found == FOUND {
                continue;
            }
            let title = app.chat_title(chat);
            if !crate::util::search_key(&title).contains(&needle) {
                continue;
            }
            found += 1;
        }
        if check(ui, &palette, &mut on, &app.chat_title(chat)) {
            if on {
                picked.insert(chat.id.clone());
            } else {
                picked.remove(&chat.id);
            }
        }
    }
}

/// A check box and its label; whether it was used.
fn check(ui: &mut egui::Ui, palette: &Palette, on: &mut bool, label: &str) -> bool {
    choice(ui, palette, on, label, 1, egui::Role::CheckBox).clicked()
}

/// The same for a sentence, which may take three rows.
pub(crate) fn check_sentence(
    ui: &mut egui::Ui,
    palette: &Palette,
    on: &mut bool,
    label: &str,
) -> egui::Response {
    choice(ui, palette, on, label, 3, egui::Role::CheckBox)
}

/// One of several choices; whether it was picked.
fn radio(ui: &mut egui::Ui, palette: &Palette, on: &mut bool, label: &str) -> bool {
    choice(ui, palette, on, label, 1, egui::Role::RadioButton).clicked()
}

fn choice(
    ui: &mut egui::Ui,
    palette: &Palette,
    on: &mut bool,
    label: &str,
    rows: usize,
    role: egui::Role,
) -> egui::Response {
    let line = widgets::line(
        ui,
        label,
        theme::regular(13.0),
        palette.text,
        (ui.available_width() - 26.0).max(40.0),
        rows,
    );
    let height = line.size().y.max(20.0);
    let width = line.size().x + 26.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect.expand(2.0), 4.0);
    if response.clicked() {
        *on = !*on;
    }
    response.widget_info(|| egui::WidgetInfo::selected(role, ui.is_enabled(), *on, label));
    if ui.is_rect_visible(rect) {
        crate::ui::mirror::row(ui, |ui| {
            let mark = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 9.0, rect.center().y),
                egui::Vec2::splat(16.0),
            );
            let round = if role == egui::Role::RadioButton {
                8.0
            } else {
                4.0
            };
            ui.painter().rect(
                mark,
                round,
                if *on {
                    palette.accent
                } else {
                    egui::Color32::TRANSPARENT
                },
                egui::Stroke::new(1.5, if *on { palette.accent } else { palette.dim }),
                egui::StrokeKind::Inside,
            );
            if *on {
                theme::paint_icon(ui, Icon::Check, mark, 11.0, palette.on_accent);
            }
            let at = egui::pos2(rect.left() + 26.0, rect.center().y - line.size().y / 2.0);
            line.paint(ui, at, palette.text);
        });
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn wrapped(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: egui::Color32) {
    let text = egui::RichText::new(text).font(font).color(color);
    ui.add(fork_text::label(ui, text).selectable(false));
}
