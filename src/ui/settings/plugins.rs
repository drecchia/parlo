//! Parlo (fork): Settings > Plugins ([`crate::plugins`]): what is installed,
//! what each plugin may do and where, and the consent that lets one in.
//!
//! What is typed or picked here and not confirmed belongs to the view: it
//! lives in a thread-local of the window's thread and starts over once
//! Settings is left.

mod declared;
pub(crate) mod doors;
mod exits;
mod folders;
mod pace;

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
use crate::plugins::manifest::SettingScope;
use crate::plugins::source::Place;
use crate::plugins::text::{Titles, fork_tr, fork_words};
use crate::plugins::types::{Label, Star, UiKey, draft};
use crate::plugins::ui::Anchor;
use crate::plugins::window;
use crate::theme::{self, Icon, Palette};

use super::{Section, Text, widgets};

pub(crate) use declared::{of_chat, open_page};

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
    /// The address of the plugin to add from GitHub, while it is typed.
    adding: Option<String>,
    /// The pass the section was last drawn in; 0 before the first.
    drawn: u64,
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
}

/// `sections` with this one before About, when plugins can be used here.
pub(super) fn with_section(app: &App, mut sections: Vec<Section>) -> Vec<Section> {
    if app.plugins.available() {
        let at = sections
            .iter()
            .position(|section| section.title.source == "About")
            .unwrap_or(sections.len());
        sections.insert(at, section(app));
        if let Some(pace) = pace::section(app) {
            sections.insert(at + 1, pace);
        }
    }
    sections
}

/// How many plugins have a newer version for the user to take.
fn updates(app: &App) -> usize {
    let rows = &app.plugins.listing.rows;
    rows.iter().filter(|row| has_update(row)).count()
}

/// Set while the page is to scroll to this section.
fn scrolling() -> egui::Id {
    egui::Id::unique("plugins-scroll-to")
}

/// At the top of Settings, since the section is near its end: that a newer
/// version waits, as a link that goes there.
pub(super) fn waiting_line(app: &mut App, ui: &mut egui::Ui) {
    let text = match updates(app) {
        0 => return,
        1 => fork_tr(app.locale, "1 plugin update is available").into_owned(),
        count => fork_tr(app.locale, "{count} plugin updates are available")
            .replace("{count}", &count.to_string()),
    };
    if theme::link(ui, text, theme::regular(13.0), app.palette.link).clicked() {
        // The search may have left the section out.
        if !app.settings_search.is_empty() {
            app.actions.push(Action::SearchSettings(String::new()));
        }
        ui.data_mut(|data| data.insert_temp(scrolling(), true));
        ui.ctx().request_repaint();
    }
    ui.add_space(6.0);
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

fn section(app: &App) -> Section {
    let locale = app.locale;
    let mut title = translated(locale, "Plugins");
    // Nothing outside Settings says that there is a newer version.
    match updates(app) {
        0 => {}
        1 => title.shown = fork_tr(locale, "Plugins · 1 update"),
        count => {
            let text = fork_tr(locale, "Plugins · {count} updates");
            title.shown = text.replace("{count}", &count.to_string()).into();
        }
    }
    let mut section = Section::new(title);
    let mut keywords = vec![
        translated(locale, "Plugins"),
        translated(locale, DESCRIPTION),
    ];
    let listing = &app.plugins.listing;
    let titles = listing.rows.iter().map(|row| &row.titles);
    let titles = titles.chain(listing.offers.iter().map(|offer| &offer.titles));
    keywords.extend(titles.map(|titles| titles.both_names(locale).into_owned().into()));
    section.block(keywords, |ui, app| {
        // Once the whole page is there, or it would move away again.
        if app.settings_search.is_empty()
            && ui
                .data_mut(|data| data.remove_temp::<bool>(scrolling()))
                .is_some()
        {
            // With its heading.
            let top = ui.cursor().min - egui::vec2(0.0, 60.0);
            let start = egui::Rect::from_min_size(top, egui::vec2(1.0, 1.0));
            ui.scroll_to_rect(start, Some(egui::Align::Min));
        }
        VIEW.with_borrow_mut(|view| {
            let pass = ui.ctx().cumulative_pass_nr();
            if view.drawn != 0 && view.drawn + 1 < pass {
                *view = View::default();
            }
            view.drawn = pass.max(1);
            draw(ui, app, view);
        });
    });
    section
}

fn draw(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let palette = app.palette;
    let locale = app.locale;
    wrapped(
        ui,
        &fork_tr(locale, DESCRIPTION),
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Plus),
            &fork_tr(locale, "Install from a file…"),
            false,
        )
        .clicked()
            && let Some(host) = app.plugins.host_or_start()
        {
            window::pick_package(host, locale);
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Link),
            &fork_tr(locale, "Add from GitHub…"),
            view.adding.is_some(),
        )
        .clicked()
        {
            view.adding = match view.adding {
                Some(_) => None,
                None => Some(String::new()),
            };
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Inbox),
            &fork_tr(locale, "Open the development folder"),
            false,
        )
        .clicked()
            && let Some(host) = app.plugins.host_or_start()
        {
            host.files().run(|files| files.list_again());
            let folder = app.dirs.state.join("plugins").join("development");
            app.actions.push(Action::OpenFolder(folder));
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Refresh),
            &fork_tr(locale, "Look again"),
            false,
        )
        .clicked()
            && let Some(host) = app.plugins.host_or_start()
        {
            host.files().run(|files| files.list_again());
        }
        let follows = app.plugins.listing.rows.iter();
        if follows.clone().any(|row| row.followed.is_some()) {
            let looking = app.plugins.listing.looking;
            let label = if looking {
                "Looking…"
            } else {
                "Look for updates"
            };
            let label = fork_tr(locale, label);
            ui.add_enabled_ui(!looking, |ui| {
                if theme::soft_button(ui, &palette, Some(Icon::Download), &label, false).clicked()
                    && let Some(host) = app.plugins.host()
                {
                    host.files().run(|files| files.look_for_updates());
                }
            });
        }
    });
    if view.adding.is_some() {
        add_form(ui, app, view);
    }
    ui.add_space(4.0);
    // What comes with Parlo is read when the user first looks here.
    let host = if Bundle::of_this_parlo().packages.is_empty() {
        app.plugins.host().cloned()
    } else {
        app.plugins.host_or_start()
    };
    let Some(host) = host else {
        return;
    };
    trouble(ui, app, &host);
    if let Some(question) = app.plugins.question.clone() {
        consent(ui, app, view, &host, &question);
        return;
    }
    let listing = app.plugins.listing.clone();
    for row in &listing.rows {
        divider(ui, &palette);
        plugin(ui, app, view, &host, row);
    }
    for offer in listing.offers {
        divider(ui, &palette);
        offer_row(ui, app, &host, offer);
    }
    for kept in &listing.kept {
        divider(ui, &palette);
        kept_row(ui, app, view, &host, kept);
    }
    for (file, why) in &listing.unusable {
        divider(ui, &palette);
        let text = fork_tr(
            locale,
            "{file} comes with Parlo and cannot be used here: {why}",
        );
        let text = text.replace("{file}", file).replace("{why}", why);
        wrapped(ui, &text, theme::regular(12.5), palette.danger);
    }
    order(ui, app, &host);
    for folder in listing.development {
        divider(ui, &palette);
        folder_row(ui, app, &host, folder);
    }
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

/// Takes the address of a plugin on GitHub.
fn add_form(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let palette = app.palette;
    let locale = app.locale;
    // What it leads to is on screen now.
    if app.plugins.question.is_some() {
        view.adding = None;
    }
    let Some(address) = &mut view.adding else {
        return;
    };
    ui.add_space(8.0);
    wrapped(
        ui,
        &fork_tr(
            locale,
            "The address of a repository, or of the folder in it that has the finished plugin. Parlo only downloads it, and looks there for newer versions once a day.",
        ),
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(4.0);
    let looking = app.plugins.listing.looking;
    ui.horizontal_wrapped(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(address)
                .id(egui::Id::unique("plugin-github-address"))
                .fork_hint(ui, "https://github.com/owner/repository".to_owned())
                .font(theme::regular(13.0))
                .desired_width(360.0),
        );
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        ui.add_enabled_ui(!looking && !address.trim().is_empty(), |ui| {
            let label = if looking { "Looking…" } else { "Look" };
            let clicked = theme::pill_button(ui, &palette, &fork_tr(locale, label), true).clicked();
            if (clicked || (entered && ui.is_enabled()))
                && let Some(host) = app.plugins.host_or_start()
            {
                let address = address.clone();
                host.files()
                    .run(move |files| files.propose_from_github(&address));
            }
        });
    });
}

/// A link to the folder a plugin comes from.
fn repository(ui: &mut egui::Ui, app: &mut App, place: &Place) {
    let color = app.palette.link;
    if theme::link(ui, place.name(), theme::regular(12.5), color).clicked() {
        app.actions.push(Action::OpenUrl(place.link()));
    }
}

/// What a row says of the versions of a plugin from GitHub, a line each and
/// whether the user should mind.
fn versions(locale: Locale, followed: &Followed) -> Vec<(String, bool)> {
    let say = |source, version: Option<&semver::Version>| {
        let text = fork_tr(locale, source);
        match version {
            Some(version) => text.replace("{version}", &version.to_string()),
            None => text.into_owned(),
        }
    };
    let mut lines = Vec::new();
    if let Some(before) = &followed.before {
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
            let source = "It asks for nothing more than the one you have.";
            lines.push((say(source, None), false));
        }
        Some(Waiting::Consent {
            version,
            more,
            renamed,
        }) => {
            lines.push((say("Version {version} is available.", Some(version)), false));
            if *renamed {
                lines.push((say("It goes by another name now.", None), false));
            }
            if !more.is_empty() {
                let more: Vec<_> = more.iter().map(|may| fork_tr(locale, may)).collect();
                let text = fork_tr(locale, "It asks for more than you agreed to: {what}.");
                lines.push((text.replace("{what}", &more.join("; ")), false));
            }
        }
        Some(Waiting::NewerParlo(version)) => {
            lines.push((
                say("Version {version} needs a newer Parlo.", Some(version)),
                false,
            ));
        }
        Some(Waiting::NotTheAuthor(version)) => {
            let source = "Version {version} is not signed by the author of this one, so Parlo does not take it.";
            lines.push((say(source, Some(version)), true));
        }
    }
    if followed.lost {
        let source = "Its repository could not be read for a week, so Parlo does not know of newer versions.";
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

/// Which plugin changes what is sent first, for the user to choose. With fewer
/// than two there is nothing to choose.
fn order(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>) {
    let mut changing = host.in_order();
    changing.retain(|live| {
        let mut hooks = live.manifest.hooks.iter();
        hooks.any(|hook| hook.stage == draft::TRANSFORM)
    });
    if changing.len() < 2 {
        return;
    }
    let (locale, palette) = (app.locale, app.palette);
    divider(ui, &palette);
    theme::text(
        ui,
        fork_tr(locale, "Order of changes"),
        theme::semibold(14.0),
        palette.text,
    );
    let about = "These plugins change what you send, one after the other. Each gets the text as the one above left it.";
    wrapped(
        ui,
        &fork_tr(locale, about),
        theme::regular(12.5),
        palette.secondary,
    );
    for (at, live) in changing.iter().enumerate() {
        ui.push_id(("plugin-order", &live.id), |ui| {
            let name = live.words(locale, &live.name);
            ui.horizontal(|ui| {
                let moves = [
                    (Icon::ChevronUp, "Move {plugin} up", at.checked_sub(1)),
                    (Icon::ChevronDown, "Move {plugin} down", Some(at + 1)),
                ];
                for (icon, label, to) in moves {
                    let other = to.and_then(|to| changing.get(to));
                    let label = fork_tr(locale, label).replace("{plugin}", name);
                    let clicked = ui
                        .add_enabled_ui(other.is_some(), |ui| {
                            theme::icon_button(
                                ui,
                                icon,
                                16.0,
                                palette.secondary,
                                palette.text,
                                &label,
                            )
                            .clicked()
                        })
                        .inner;
                    if let (true, Some(other)) = (clicked, other) {
                        let (one, other) = (live.id.clone(), other.id.clone());
                        host.files()
                            .run(move |files| files.swap_turns(&one, &other));
                    }
                }
                theme::text(ui, name, theme::regular(13.0), palette.text);
            });
        });
    }
    ui.add_space(10.0);
}

/// Why no plugin is on, when something is wrong with all of them.
fn trouble(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>) {
    let palette = app.palette;
    let locale = app.locale;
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
    let state = fork_tr(locale, "Comes with Parlo, off");
    heading(ui, &palette, &title, &state, |ui| {
        let label = fork_tr(locale, "Turn on…");
        let button = theme::soft_button(ui, &palette, None, &label, false);
        button.widget_info(|| {
            let label = format!("{label} {title}");
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
        });
        if button.clicked() {
            host.files()
                .run(move |files| files.propose_bundled(&offer.id));
        }
    });
    wrapped(
        ui,
        offer.titles.description(locale),
        theme::regular(12.5),
        palette.secondary,
    );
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

/// What the plugin's state is, in a line, and whether it needs the user.
fn state_line(locale: Locale, host: &Arc<Shared>, row: &Row) -> (String, bool) {
    let status = host.engine().status(&row.id);
    let say = |source| (fork_tr(locale, source).into_owned(), true);
    match &row.off {
        Some(Why::BuiltIn) => (
            fork_tr(locale, "Off: this Parlo does the same without it").into_owned(),
            false,
        ),
        Some(Why::Disabled) => (fork_tr(locale, "Off").into_owned(), false),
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
            (Some(status), None) if status.running => {
                (fork_tr(locale, "On, working").into_owned(), false)
            }
            _ => (fork_tr(locale, "On").into_owned(), false),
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
        "On, but it checks nothing until you turn on “{setting}” below.",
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

fn plugin(ui: &mut egui::Ui, app: &mut App, view: &mut View, host: &Arc<Shared>, row: &Row) {
    let palette = app.palette;
    let locale = app.locale;
    let (state, needs_user) = state_line(locale, host, row);
    let id = row.id.clone();
    let name = name(&row.titles, &row.origin, locale);
    let title = format!("{name} {}", row.version);
    // One that crashed is still on for what it was to check.
    let is_off = matches!(row.off, Some(Why::Disabled | Why::OwnSwitch));
    let mut on = !is_off;
    let checks = !row.checks.is_empty();
    // What asks for the user stands out, on a line of its own.
    let calm = if needs_user { "" } else { state.as_str() };
    heading(ui, &palette, &title, calm, |ui| {
        if row.off == Some(Why::BuiltIn) {
            return;
        }
        let response = widgets::switch(ui, &mut on);
        theme::reveal_focus(&response);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, &name)
        });
        if response.changed() {
            if checks && !on {
                view.turning_off = Some(id.clone());
                view.removing = None;
            } else {
                let id = id.clone();
                host.files().run(move |files| files.set_enabled(&id, on));
            }
        }
    });
    if view.turning_off.as_ref() == Some(&row.id) {
        let mut close = is_off;
        wrapped(
            ui,
            &unchecked(locale, row),
            theme::regular(12.5),
            palette.warning,
        );
        ui.horizontal(|ui| {
            if theme::pill_button(ui, &palette, &fork_tr(locale, "Turn off"), true).clicked() {
                let id = row.id.clone();
                host.files().run(move |files| files.set_enabled(&id, false));
                close = true;
            }
            close |= theme::pill_button(ui, &palette, &fork_tr(locale, "Cancel"), false).clicked();
        });
        if close {
            view.turning_off = None;
        }
    }
    if needs_user {
        wrapped(ui, &state, theme::regular(12.5), palette.danger);
    }
    // The user did not turn it off, so nobody told them.
    if row.off == Some(Why::OwnSwitch) && checks {
        let text = unchecked(locale, row);
        wrapped(ui, &text, theme::regular(12.5), palette.warning);
    }
    let from = match &row.origin {
        Origin::Official => "Comes with Parlo",
        Origin::Development(_) => "From the development folder",
        Origin::Local => "From a file, not verified by anyone",
        Origin::GitHub(_) => "From GitHub, not verified by anyone",
    };
    let reach = reach(app, &row.scope, row.locked_chats == Some(true));
    wrapped(
        ui,
        &format!("{} · {reach}", fork_tr(locale, from)),
        theme::regular(12.5),
        palette.secondary,
    );
    if let Some((version, asks)) = &row.waiting {
        let text = if *asks == Asks::OtherOrigin {
            "Parlo comes with version {version} of this plugin."
        } else {
            "Version {version} is available. It came with this Parlo and asks for more than you agreed to."
        };
        let text = fork_tr(locale, text).replace("{version}", &version.to_string());
        wrapped(ui, &text, theme::regular(12.5), palette.warning);
    }
    if let Origin::GitHub(place) = &row.origin {
        repository(ui, app, place);
    }
    // Also while it is off: its switch asks nothing.
    if row.off != Some(Why::BuiltIn) {
        for text in pairs(app, &row.id, &row.sharing) {
            wrapped(ui, &text, theme::regular(12.5), palette.secondary);
        }
    }
    for (text, matters) in row
        .followed
        .iter()
        .flat_map(|followed| versions(locale, followed))
    {
        let color = if matters {
            palette.warning
        } else {
            palette.secondary
        };
        wrapped(ui, &text, theme::regular(12.5), color);
    }
    ui.add_space(12.0);
    if let Some(live) = host.live(&row.id) {
        declared::of_app(ui, app, host, &live);
        doors::of_plugin(ui, app, host, &live);
        let anywhere = UiKey::Default(Star::Star);
        let at = window::Spot {
            anchor: Anchor::SettingsBand,
            key: &anywhere,
            chat: None,
            only: Some(&row.id),
            stop: &|response| response,
        };
        window::place(app, ui, &at);
    }
    let button = |ui: &mut egui::Ui, icon, source| {
        theme::soft_button(ui, &palette, Some(icon), &fork_tr(locale, source), false).clicked()
    };
    ui.horizontal_wrapped(|ui| {
        if row.off == Some(Why::Crashed) && button(ui, Icon::Play, "Try again") {
            let id = row.id.clone();
            host.files().run(move |files| files.set_enabled(&id, true));
        }
        if matches!(row.off, Some(Why::Consent(_))) && button(ui, Icon::Shield, "Review") {
            let id = row.id.clone();
            host.files().run(move |files| files.propose_installed(&id));
        }
        if let Some((_, asks)) = &row.waiting {
            let label = if *asks == Asks::OtherOrigin {
                "Use the one that comes with Parlo"
            } else {
                "Review the update"
            };
            if button(ui, Icon::Shield, label) {
                let id = row.id.clone();
                host.files().run(move |files| files.propose_bundled(&id));
            }
        }
        if let Some(followed) = &row.followed {
            let update = match &followed.waiting {
                Some(Waiting::Update(_)) => Some((Icon::Download, "Update")),
                Some(Waiting::Consent { .. }) => Some((Icon::Shield, "Review the update")),
                Some(Waiting::NewerParlo(_) | Waiting::NotTheAuthor(_)) | None => None,
            };
            if let Some((icon, label)) = update
                && button(ui, icon, label)
            {
                let id = row.id.clone();
                host.files().run(move |files| files.update(&id));
            }
            if let Some(before) = &followed.before {
                let label = fork_tr(locale, "Go back to {version}")
                    .replace("{version}", &before.to_string());
                if theme::soft_button(ui, &palette, Some(Icon::Undo), &label, false).clicked() {
                    let id = row.id.clone();
                    host.files().run(move |files| files.go_back(&id));
                }
            }
        }
        if row.off.is_none()
            && host
                .engine()
                .status(&row.id)
                .is_some_and(|status| status.can_resume())
            && button(ui, Icon::Play, "Resume")
        {
            host.resume(&row.id);
        }
        if button(ui, Icon::MapPin, "Where it works") {
            view.changing = match view.changing.take() {
                Some((id, _)) if id == row.id => None,
                _ => Some((row.id.clone(), Access::new(&row.scope, row.locked_chats))),
            };
            view.removing = None;
        }
        if let Origin::Development(name) = &row.origin
            && button(ui, Icon::Refresh, "Load again")
        {
            let folder = app.plugins.listing.development_folder.join(name);
            host.files().run(move |files| files.propose(&folder));
        }
        if button(ui, Icon::FileText, "Log") {
            view.log = match view.log.take() {
                Some((id, _)) if id == row.id => None,
                _ => Some((row.id.clone(), f64::NEG_INFINITY)),
            };
        }
        if button(ui, Icon::Trash, "Remove") {
            view.removing = Some((row.id.clone(), false));
            view.changing = None;
            view.turning_off = None;
        }
    });
    kept_files(ui, app, host, &row.id);
    if let Some((id, asked)) = &mut view.log
        && *id == row.id
    {
        log(ui, app, host, id, asked);
    }
    if let Some((id, access)) = &mut view.changing
        && *id == row.id
    {
        ui.add_space(6.0);
        access_form(ui, app, access);
        let accepted = access.accepted();
        let mut close = false;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(accepted.is_some(), |ui| {
                if theme::pill_button(ui, &palette, &fork_tr(locale, "Save"), true).clicked()
                    && let Some(accepted) = accepted
                {
                    let id = row.id.clone();
                    host.files()
                        .run(move |files| files.set_access(&id, accepted));
                    close = true;
                }
            });
            close |= theme::pill_button(ui, &palette, &fork_tr(locale, "Cancel"), false).clicked();
        });
        if close {
            view.changing = None;
        }
    }
    if let Some((id, data)) = &mut view.removing
        && *id == row.id
    {
        let mut close = false;
        ui.add_space(6.0);
        if checks {
            wrapped(
                ui,
                &unchecked(locale, row),
                theme::regular(12.5),
                palette.warning,
            );
        }
        check(
            ui,
            &palette,
            data,
            &fork_tr(locale, "Also delete what it keeps"),
        );
        ui.horizontal(|ui| {
            if theme::pill_button(ui, &palette, &fork_tr(locale, "Remove"), true).clicked() {
                let (id, data) = (row.id.clone(), *data);
                host.files().run(move |files| files.uninstall(&id, data));
                close = true;
            }
            close |= theme::pill_button(ui, &palette, &fork_tr(locale, "Cancel"), false).clicked();
        });
        if close {
            view.removing = None;
        }
    }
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
                let name = name(&other.titles, &other.origin, locale);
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
        // It takes the place of a longer page, scrolled to where the button
        // was: whoever allows it has to begin at its beginning.
        let start = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(1.0, 1.0));
        ui.scroll_to_rect(start, Some(egui::Align::Min));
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
    wrapped(ui, &fork_tr(locale, from), theme::regular(12.5), color);
    if let Origin::GitHub(place) = &question.origin {
        repository(ui, app, place);
        let updates = "Parlo looks there once a day, and says on this page when there is a newer version. It installs one only when you click Update.";
        let who = if question.signed {
            "Its author signs it: Parlo takes newer versions only from them."
        } else {
            "It is not signed: whoever controls the repository decides what the newer versions do."
        };
        for (text, color) in [(updates, palette.secondary), (who, palette.warning)] {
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
        if let Some(limits) = limits(locale, line, question) {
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
fn limits(locale: Locale, line: &Line, question: &Question) -> Option<String> {
    let list = |sources: &[&'static str]| {
        let words: Vec<_> = sources
            .iter()
            .map(|source| fork_tr(locale, source))
            .collect();
        words.join(", ")
    };
    let setting = |key: &str| question.settings.get(locale, key).to_owned();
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
