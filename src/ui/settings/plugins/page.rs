//! Parlo (fork): the Plugins page, which the rail opens: the list, and the
//! pages inside it, each one step back from the list.

use egui::{Align, Layout, Rect, pos2, vec2};
use fastframe_ui::Menu;

use super::super::{COLUMN_WIDTH, SIDE_MARGIN, TITLE_MIN_CONTENT, TOP_MARGIN};
use super::market::{self, Filter, picture};
use super::*;
use crate::announcer::Category;
use crate::bidi::ResponseExt as _;
use crate::model::Page;
use crate::ui::menu::{item, item_enabled};
use crate::ui::mirror;

pub(super) const ORDER: &str = "Order of changes";
pub(super) const REPOSITORIES: &str = "Plugin repositories";

/// What the page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum At {
    #[default]
    List,
    /// An installed plugin, by its id.
    Plugin(String),
    Pace,
    Order,
    Repositories,
}

/// Where the user was going when something was not saved.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Then {
    To(At),
    /// The pace of the account with this id.
    Number(String),
    Out(Page),
}

/// Apart from [`View`], which is in use while the page is drawn.
#[derive(Default)]
struct Now {
    at: At,
    /// Where the next opening of the page leads.
    wanted: Option<At>,
    /// What is on screen has changes that only Save keeps.
    unsaved: bool,
    asking: Option<Then>,
    /// The question was read out, and has the keyboard.
    asked: bool,
    /// Counts the pages shown, so that each starts at its top.
    visit: u64,
    /// The search takes the keyboard once it is drawn.
    find: bool,
}

impl Now {
    fn go(&mut self, at: At) {
        self.at = at;
        self.asking = None;
        self.visit += 1;
    }
}

thread_local! {
    static NOW: RefCell<Now> = RefCell::new(Now::default());
}

/// Opens the page at this place.
pub(crate) fn open_page(app: &mut App, at: At) {
    NOW.with_borrow_mut(|now| now.wanted = Some(at));
    app.actions.push(Action::Open(Page::Plugins));
}

/// The window is about to show `page`. False when it stays here, to ask first
/// about what is not saved.
pub(crate) fn may_open(app: &App, page: &Page) -> bool {
    NOW.with_borrow_mut(|now| {
        let here = app.page == Page::Plugins;
        let wanted = now.wanted.take();
        let named = wanted.is_some();
        let then = match page {
            Page::Plugins => Then::To(wanted.unwrap_or_default()),
            page => Then::Out(page.clone()),
        };
        // What was left behind by another way is still there.
        if now.unsaved && (here || *page == Page::Plugins) {
            if (here || named) && then != Then::To(now.at.clone()) {
                now.asking = Some(then);
            }
            return !here;
        }
        if let Then::To(at) = then {
            now.go(at);
        }
        true
    })
}

/// Goes to another place of the page.
pub(super) fn go(at: At) {
    NOW.with_borrow_mut(|now| {
        if now.at == at {
            return;
        }
        if now.unsaved {
            now.asking = Some(Then::To(at));
        } else {
            now.go(at);
        }
    });
}

/// The pace of another number is to be shown in place of one that is not saved.
pub(super) fn ask_before_number(account: String) {
    NOW.with_borrow_mut(|now| now.asking = Some(Then::Number(account)));
}

/// Puts the keyboard in the search of the list.
pub(crate) fn find() {
    go(At::List);
    NOW.with_borrow_mut(|now| now.find = true);
}

/// Escape: what is open on the page closes, then the page inside it, then the
/// page.
pub(crate) fn step_back(app: &mut App) {
    if NOW.with_borrow_mut(|now| now.asking.take()).is_some() {
        return;
    }
    if app.plugins.question.is_some() {
        return decline(app);
    }
    if VIEW.with_borrow_mut(View::close_questions) {
        return;
    }
    if NOW.with_borrow(|now| now.at != At::List) {
        return go(At::List);
    }
    let searched = VIEW.with_borrow_mut(|view| !std::mem::take(&mut view.filter).is_empty());
    if !searched {
        app.actions.push(Action::Open(Page::Chats));
    }
}

/// The user does not agree to what a plugin asks for, at least not now.
fn decline(app: &mut App) {
    if let Some(question) = app.plugins.question.take()
        && let Some(host) = app.plugins.host()
    {
        let number = question.number;
        host.files().run(move |files| files.answer_to(number, None));
    }
}

/// Files dropped on the page: packages are as good as picked.
pub(crate) fn dropped(app: &mut App, files: Vec<PathBuf>) {
    let is_package = |file: &PathBuf| {
        let extension = file.extension();
        extension.is_some_and(|extension| extension.eq_ignore_ascii_case("parlo-plugin"))
    };
    for file in files.into_iter().filter(is_package) {
        if let Some(host) = app.plugins.host_or_start() {
            host.files().run(move |files| files.propose(&file));
        }
    }
}

/// Shows the question about a plugin's places that are not saved, for a demo.
#[cfg(any(test, feature = "demo"))]
pub(crate) fn ask_for_demo(app: &mut App, id: &str) {
    show_for_demo(app, At::Plugin(id.to_owned()));
    let mut access = Access::new(&Scope::EveryAccount, Some(false));
    access.locked_chats = Some(true);
    VIEW.with_borrow_mut(|view| view.changing = Some((id.to_owned(), access)));
    NOW.with_borrow_mut(|now| {
        now.unsaved = true;
        now.asking = Some(Then::Out(Page::Chats));
    });
}

/// Shows a place of the page, for a demo.
#[cfg(any(test, feature = "demo"))]
pub(crate) fn show_for_demo(app: &mut App, at: At) {
    app.page = Page::Plugins;
    NOW.with_borrow_mut(|now| now.go(at));
}

pub(crate) fn show(app: &mut App, ui: &mut egui::Ui) {
    crate::ui::banner(app, ui);
    let (unsaved, place, visit) = NOW.with_borrow(|now| (now.unsaved, now.at.clone(), now.visit));
    VIEW.with_borrow_mut(|view| {
        let pass = ui.ctx().cumulative_pass_nr();
        // It starts over once it was left, but for what was not saved.
        if view.drawn != 0 && view.drawn + 1 < pass && !unsaved {
            *view = View::default();
        }
        view.drawn = pass.max(1);
        if view.at != place {
            view.close_questions();
            view.at = place.clone();
        }
        ask_to_leave(ui, app, view);
        let question = app.plugins.question.clone();
        // Each has its own place to scroll to, and the list keeps its own.
        let salt = match (&question, &place) {
            (Some(question), _) => ("plugins-question", question.number),
            (None, At::List) => ("plugins-list", 0),
            (None, _) => ("plugins-inside", visit),
        };
        frame(app, ui, salt, |ui, app| {
            if let Some(question) = question {
                title(ui, app, &fork_tr(app.locale, "Allow a plugin"), None);
                if let Some(host) = app.plugins.host().cloned() {
                    consent(ui, app, view, &host, &question);
                }
                return;
            }
            match &place {
                At::List => list(ui, app, view),
                At::Plugin(id) => configure(ui, app, view, id),
                At::Pace => {
                    title(ui, app, &fork_tr(app.locale, pace::TITLE), None);
                    pace::show(ui, app);
                }
                At::Order => order(ui, app),
                At::Repositories => market::repositories(ui, app, view),
            }
        });
        let unsaved = match &place {
            At::Pace => pace::is_changed(),
            // A field saves what was typed once it loses the keyboard, which the
            // question takes.
            At::Plugin(id) => view.is_access_changed(app, id) || doors::is_typing(id),
            At::List | At::Order | At::Repositories => false,
        };
        NOW.with_borrow_mut(|now| {
            now.unsaved = unsaved;
            // Saved meanwhile: there is nothing to ask about.
            if !unsaved {
                now.asking = None;
            }
            now.asked &= now.asking.is_some();
        });
    });
}

/// What is not saved goes only when the user says so.
fn ask_to_leave(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let Some(then) = NOW.with_borrow(|now| now.asking.clone().filter(|_| now.unsaved)) else {
        return;
    };
    /// What its words need beside the buttons of the window.
    const MIN_CONTENT: f32 = 300.0;
    let (palette, locale) = (app.palette, app.locale);
    let text = fork_tr(locale, "What you changed here is not saved.");
    let first = NOW.with_borrow_mut(|now| !std::mem::replace(&mut now.asked, true));
    if first {
        app.announcer.say(Category::Status, text.clone());
    }
    let (mut leave, mut stay) = (false, false);
    egui::Panel::top("plugins-unsaved")
        .show_separator_line(true)
        .frame(
            egui::Frame::new()
                .fill(palette.panel)
                .inner_margin(egui::Margin::symmetric(14, 10)),
        )
        .show(ui, |ui| {
            // It takes the window's top, with the buttons Parlo draws there.
            let bar = ui.max_rect();
            let room = crate::ui::caption_room(ui.ctx(), bar, MIN_CONTENT);
            crate::ui::caption_drag(ui, bar.with_max_y(bar.top() + room.top));
            let inside = Rect::from_min_max(
                bar.min + vec2(room.left, room.top),
                bar.max - vec2(room.right, 0.0),
            );
            let align = if mirror::rtl(ui.ctx()) {
                Align::Max
            } else {
                Align::Min
            };
            let inside = egui::UiBuilder::new()
                .max_rect(inside)
                .layout(Layout::top_down(align));
            ui.scope_builder(inside, |ui| {
                wrapped(ui, &text, theme::medium(14.0), palette.warning);
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let label = fork_tr(locale, "Stay here");
                    let button = theme::pill_button(ui, &palette, &label, true);
                    if first {
                        button.request_focus();
                    }
                    stay = button.clicked();
                    let label = fork_tr(locale, "Leave without saving");
                    leave = theme::pill_button(ui, &palette, &label, false).clicked();
                });
            });
        });
    if stay {
        NOW.with_borrow_mut(|now| now.asking = None);
    }
    if leave {
        view.changing = None;
        pace::forget();
        doors::forget();
        NOW.with_borrow_mut(|now| {
            now.unsaved = false;
            now.asking = None;
            if let Then::To(at) = &then {
                now.go(at.clone());
            }
        });
        match then {
            Then::To(_) => {}
            Then::Number(account) => pace::show_number(account),
            Then::Out(page) => app.actions.push(Action::Open(page)),
        }
        ui.ctx().request_repaint();
    }
}

/// A column of readable width in the middle, as Settings has it.
fn frame(
    app: &mut App,
    ui: &mut egui::Ui,
    salt: (&'static str, u64),
    contents: impl FnOnce(&mut egui::Ui, &mut App),
) {
    egui::ScrollArea::vertical()
        .id_salt(salt)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let full = ui.available_width();
            let width = (full - 2.0 * side(full)).clamp(0.0, COLUMN_WIDTH);
            let column = Rect::from_min_size(
                ui.cursor().min + vec2((full - width) / 2.0, TOP_MARGIN),
                vec2(width, ui.available_height()),
            );
            let align = if mirror::rtl(ui.ctx()) {
                Align::Max
            } else {
                Align::Min
            };
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(column)
                    .layout(Layout::top_down(align)),
                |ui| {
                    ui.set_width(width);
                    contents(ui, app);
                },
            );
            ui.add_space(TOP_MARGIN);
        });
}

/// A narrow window has no room to give away.
fn side(width: f32) -> f32 {
    if width < 480.0 { 14.0 } else { SIDE_MARGIN }
}

/// The way back, and where the user is.
fn title(ui: &mut egui::Ui, app: &mut App, text: &str, icon: Option<Option<&list::Icon>>) {
    let palette = app.palette;
    let rtl = mirror::rtl(ui.ctx());
    // Beside the buttons of the window, or under them, as in Settings.
    let page = ui.ctx().content_rect();
    let here = Rect::from_min_size(
        pos2(ui.max_rect().left(), page.top() + TOP_MARGIN),
        vec2(ui.available_width(), 32.0),
    );
    let room = crate::ui::caption_room(ui.ctx(), here, TITLE_MIN_CONTENT);
    ui.add_space(room.top);
    ui.horizontal(|ui| {
        ui.add_space(if rtl { room.right } else { room.left });
        if theme::icon_button(
            ui,
            mirror::icon(Icon::ArrowLeft, rtl),
            20.0,
            palette.secondary,
            palette.text,
            crate::i18n::gettext(app.locale, "Back (Esc)").as_ref(),
        )
        .clicked()
        {
            if app.plugins.question.is_some() {
                decline(app);
            } else if NOW.with_borrow(|now| now.at == At::List) {
                app.actions.push(Action::Open(Page::Chats));
            } else {
                go(At::List);
            }
        }
        if let Some(icon) = icon {
            picture(ui, &palette, icon);
        }
        let font = theme::bold(24.0);
        let line = widgets::line(ui, text, font, palette.text, ui.available_width(), 1);
        let (rect, response) = ui.allocate_exact_size(line.size(), egui::Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
        line.paint(ui, rect.min, palette.text);
    });
    ui.add_space(12.0);
}

fn list(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let (palette, locale) = (app.palette, app.locale);
    title(ui, app, &fork_tr(locale, "Plugins"), None);
    wrapped(
        ui,
        &fork_tr(locale, DESCRIPTION),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(8.0);
    let search = widgets::search_field(
        ui,
        locale,
        &palette,
        egui::Id::unique("plugin-filter"),
        &mut view.filter,
        &fork_tr(locale, "Find a plugin"),
        ui.available_width(),
    );
    if NOW.with_borrow_mut(|now| std::mem::take(&mut now.find)) {
        search.request_focus();
        search.scroll_to_me(Some(Align::Min));
    }
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        look_for_updates(ui, app);
        add(ui, app);
    });
    ui.horizontal_wrapped(|ui| {
        for (icon, source, at) in [
            (Icon::Clock, pace::TITLE, At::Pace),
            (Icon::ListChecks, ORDER, At::Order),
            (Icon::Link, REPOSITORIES, At::Repositories),
        ] {
            let label = fork_tr(locale, source);
            if theme::soft_button(ui, &palette, Some(icon), &label, false).clicked() {
                go(at);
            }
        }
    });
    // What comes with Parlo is read when the user first looks here.
    let host = if Bundle::of_this_parlo().packages.is_empty() {
        app.plugins.host().cloned()
    } else {
        app.plugins.host_or_start()
    };
    let filter = Filter::of(&view.filter);
    let mut any = false;
    if let Some(host) = &host {
        trouble(ui, app, host);
        market::updates(ui, app, host);
        any = installed(ui, app, view, host, &filter);
    }
    any |= market::available(ui, app, view, &filter);
    if !any && !filter.is_empty() {
        ui.add_space(12.0);
        let text = "No plugin here has “{text}” in its name or description.";
        let text = fork_tr(locale, text).replace("{text}", view.filter.trim());
        wrapped(ui, &text, theme::regular(13.0), palette.secondary);
    }
}

fn look_for_updates(ui: &mut egui::Ui, app: &mut App) {
    let (palette, locale) = (app.palette, app.locale);
    let looking = app.plugins.listing.looking;
    let label = if looking {
        "Looking…"
    } else {
        "Look for updates"
    };
    let label = fork_tr(locale, label);
    ui.add_enabled_ui(!looking, |ui| {
        if theme::soft_button(ui, &palette, Some(Icon::Refresh), &label, false).clicked()
            && let Some(host) = app.plugins.host_or_start()
        {
            host.files().run(|files| files.look_for_updates());
        }
    });
}

/// The ways a plugin gets here, the one of its authors last.
fn add(ui: &mut egui::Ui, app: &mut App) {
    let (palette, locale) = (app.palette, app.locale);
    let label = fork_tr(locale, "Add");
    let button = theme::soft_button(ui, &palette, Some(Icon::Plus), &label, false);
    let id = button.id.with("popup");
    Menu::new().id(id).show(&button, |menu| {
        if item(menu, Some(Icon::Link), &fork_tr(locale, "Add repository…")) {
            go(At::Repositories);
            NOW.with_borrow_mut(|now| now.find = true);
        }
        let label = fork_tr(locale, "Install from a file…");
        if item(menu, Some(Icon::Puzzle), &label)
            && let Some(host) = app.plugins.host_or_start()
        {
            window::pick_package(host, locale);
        }
        menu.separator();
        let label = fork_tr(locale, "Open the development folder");
        if item(menu, Some(Icon::Inbox), &label)
            && let Some(host) = app.plugins.host_or_start()
        {
            host.files().run(|files| files.list_again());
            let folder = app.dirs.state.join("plugins").join("development");
            app.actions.push(Action::OpenFolder(folder));
        }
        let label = fork_tr(locale, "Look in the development folder again");
        if item(menu, Some(Icon::Refresh), &label)
            && let Some(host) = app.plugins.host_or_start()
        {
            host.files().run(|files| files.list_again());
        }
    });
}

/// What the user has. Answers whether the search leaves anything.
fn installed(
    ui: &mut egui::Ui,
    app: &mut App,
    view: &mut View,
    host: &Arc<Shared>,
    filter: &Filter,
) -> bool {
    let (palette, locale) = (app.palette, app.locale);
    let listing = app.plugins.listing.clone();
    let rows = listing.rows.iter();
    let rows: Vec<&Row> = rows
        .filter(|row| filter.takes(&row.id, &row.look.titles, locale))
        .collect();
    if rows.is_empty() && !filter.is_empty() {
        return false;
    }
    part(ui, &palette, &fork_tr(locale, "Installed"), |ui| {
        if rows.is_empty() {
            let text = "You have no plugin yet. What there is to install is below.";
            let text = fork_tr(locale, text);
            wrapped(ui, &text, theme::regular(13.0), palette.secondary);
        }
        for (at, row) in rows.iter().enumerate() {
            if at > 0 {
                divider(ui, &palette);
            }
            ui.push_id(("plugin-row", &row.id), |ui| {
                self::row(ui, app, view, host, row);
            });
        }
        if !filter.is_empty() {
            return;
        }
        for kept in &listing.kept {
            divider(ui, &palette);
            kept_row(ui, app, view, host, kept);
        }
        for (file, why) in &listing.unusable {
            divider(ui, &palette);
            let text = "{file} comes with Parlo and cannot be used here: {why}";
            let text = fork_tr(locale, text);
            let text = text.replace("{file}", file).replace("{why}", why);
            wrapped(ui, &text, theme::regular(12.5), palette.danger);
        }
        for folder in listing.development {
            divider(ui, &palette);
            folder_row(ui, app, host, folder);
        }
    });
    true
}

/// How much room the switch and the menu of a row take.
const CONTROLS: f32 = 92.0;

/// An installed plugin in the list: what it is, whether it is on, and what the
/// user has to do about it.
fn row(ui: &mut egui::Ui, app: &mut App, view: &mut View, host: &Arc<Shared>, row: &Row) {
    let (palette, locale) = (app.palette, app.locale);
    let name = name(&row.look.titles, &row.origin, locale);
    ui.horizontal_top(|ui| {
        picture(ui, &palette, row.look.icon.as_ref());
        mirror::vertical(ui, |ui| {
            ui.set_width((ui.available_width() - CONTROLS).max(110.0));
            let title = format!("{name} {}", row.version);
            wrapped(ui, &title, theme::semibold(14.5), palette.text);
            let about = row.look.titles.description(locale);
            if !about.is_empty() {
                let font = theme::regular(12.5);
                let width = ui.available_width();
                let line = widgets::line(ui, about, font, palette.text, width, 1);
                let (rect, response) = ui.allocate_exact_size(line.size(), egui::Sense::hover());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, about));
                line.paint(ui, rect.min, palette.text);
                response.bidi_hover_text(about);
            }
            let reach = reach(app, &row.scope, row.locked_chats == Some(true));
            let from = format!("{} · {reach}", from(locale, row));
            wrapped(ui, &from, theme::regular(12.5), palette.secondary);
            let lacks = state(ui, app, host, row);
            if let Some(live) = host.live(&row.id) {
                doors::closed(ui, app, host, &live);
            }
            to_do(ui, app, host, row, &name, lacks);
            turning_off(ui, app, view, host, row);
            removing(ui, app, view, host, row);
        });
        let layout = mirror::from_end(ui, Align::Min);
        ui.with_layout(layout, |ui| {
            more_menu(ui, app, view, host, row, &name);
            switch(ui, view, host, row, &name);
        });
    });
}

/// What the plugin's state is, what it lacks and what there is to know of its
/// versions, as far as the user has to know or do something. Answers whether
/// it lacks something its own page can give it.
fn state(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, row: &Row) -> bool {
    let (palette, locale) = (app.palette, app.locale);
    let small = || theme::regular(12.5);
    let (state, needs_user) = state_line(locale, host, row);
    if !state.is_empty() {
        let color = if needs_user {
            palette.danger
        } else {
            palette.secondary
        };
        wrapped(ui, &state, small(), color);
    }
    // The user did not turn it off, so nobody told them.
    if row.off == Some(Why::OwnSwitch) && !row.checks.is_empty() {
        wrapped(ui, &unchecked(locale, row), small(), palette.warning);
    }
    let mut lacks = false;
    if let Some(live) = host.live(&row.id) {
        let all = declared::lacks(app, host, &live).into_iter();
        for text in all.chain(doors::lacks(locale, host, &live)) {
            wrapped(ui, &text, small(), palette.warning);
            lacks = true;
        }
        let sends = live.manifest.capabilities.contains(MESSAGES_SEND);
        let stopped = if sends {
            doors::stopped(ui, app)
        } else {
            Vec::new()
        };
        if !stopped.is_empty() {
            let text = "Nothing it sends leaves from {numbers}: sending is stopped there.";
            let text = fork_tr(locale, text).replace("{numbers}", &stopped.join(", "));
            wrapped(ui, &text, small(), palette.warning);
            let label = fork_tr(locale, "Open the pace of what plugins send");
            if theme::link(ui, label, small(), palette.link).clicked() {
                go(At::Pace);
            }
        }
    }
    if let Some((version, asks)) = &row.waiting {
        let text = if *asks == Asks::OtherOrigin {
            "Parlo comes with version {version} of this plugin."
        } else {
            "Version {version} is available. It came with this Parlo and asks for more than you agreed to."
        };
        let text = fork_tr(locale, text).replace("{version}", &version.to_string());
        wrapped(ui, &text, small(), palette.warning);
    }
    let followed = row.followed.iter();
    for (text, matters) in followed.flat_map(|followed| versions(locale, followed, true)) {
        let color = if matters {
            palette.warning
        } else {
            palette.secondary
        };
        wrapped(ui, &text, small(), color);
    }
    lacks
}

/// The buttons for what waits for the user.
fn to_do(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, row: &Row, name: &str, configure: bool) {
    let (palette, locale) = (app.palette, app.locale);
    let button = |ui: &mut egui::Ui, icon, source| {
        market::button_for(ui, &palette, Some(icon), &fork_tr(locale, source), name)
    };
    let id = row.id.clone();
    // Most rows have none of them, and then no line either.
    ui.spacing_mut().interact_size.y = 0.0;
    ui.horizontal_wrapped(|ui| {
        market::take(ui, app, host, row, name);
        if row.off == Some(Why::Crashed) && button(ui, Icon::Play, "Try again") {
            let id = id.clone();
            host.files().run(move |files| files.set_enabled(&id, true));
        }
        if matches!(row.off, Some(Why::Consent(_))) && button(ui, Icon::Shield, "Review") {
            let id = id.clone();
            host.files().run(move |files| files.propose_installed(&id));
        }
        if matches!(row.waiting, Some((_, Asks::OtherOrigin)))
            && button(ui, Icon::Shield, "Use the one that comes with Parlo")
        {
            let id = id.clone();
            host.files().run(move |files| files.propose_bundled(&id));
        }
        let status = host.engine().status(&row.id);
        if row.off.is_none()
            && status.is_some_and(|status| status.can_resume())
            && button(ui, Icon::Play, "Resume")
        {
            host.resume(&row.id);
        }
        if configure && button(ui, Icon::Settings, "Configure") {
            go(At::Plugin(id));
        }
    });
}

fn is_off(row: &Row) -> bool {
    matches!(row.off, Some(Why::Disabled | Why::OwnSwitch))
}

/// Whether a plugin works: this one switch, and nothing else.
fn switch(ui: &mut egui::Ui, view: &mut View, host: &Arc<Shared>, row: &Row, name: &str) {
    if row.off == Some(Why::BuiltIn) {
        return;
    }
    // One that crashed is still on for what it was to check.
    let mut on = !is_off(row);
    let response = widgets::switch(ui, &mut on);
    theme::reveal_focus(&response);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, name)
    });
    if !response.changed() {
        return;
    }
    if !on && !row.checks.is_empty() {
        view.close_questions();
        view.turning_off = Some(row.id.clone());
    } else {
        view.turning_off = None;
        let id = row.id.clone();
        host.files().run(move |files| files.set_enabled(&id, on));
    }
}

/// What is no longer checked, before a guard is turned off.
fn turning_off(ui: &mut egui::Ui, app: &App, view: &mut View, host: &Arc<Shared>, row: &Row) {
    if view.turning_off.as_ref() != Some(&row.id) {
        return;
    }
    let (palette, locale) = (app.palette, app.locale);
    let mut close = is_off(row);
    let text = unchecked(locale, row);
    wrapped(ui, &text, theme::regular(12.5), palette.warning);
    ui.horizontal_wrapped(|ui| {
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

fn more_menu(
    ui: &mut egui::Ui,
    app: &App,
    view: &mut View,
    host: &Arc<Shared>,
    row: &Row,
    name: &str,
) {
    let (palette, locale) = (app.palette, app.locale);
    let label = fork_tr(locale, "More about {plugin}").replace("{plugin}", name);
    let button = theme::icon_button(
        ui,
        Icon::Ellipsis,
        18.0,
        palette.secondary,
        palette.text,
        &label,
    );
    #[cfg(any(test, feature = "demo"))]
    if view.menu_for_demo.take_if(|id| *id == row.id).is_some() {
        egui::Popup::open_id(ui.ctx(), button.id.with("popup"));
    }
    Menu::new()
        .id(button.id.with("popup"))
        .show(&button, |menu| {
            if item(menu, Some(Icon::Settings), &fork_tr(locale, "Configure")) {
                go(At::Plugin(row.id.clone()));
            }
            if let Some((icon, label, take)) = market::update_of(row)
                && item(menu, Some(icon), &fork_tr(locale, label))
            {
                take(host, row.id.clone());
            }
            if let Some(before) = before(row) {
                let label = fork_tr(locale, "Go back to {version}");
                let label = label.replace("{version}", &before.to_string());
                if item(menu, Some(Icon::Undo), &label) {
                    let id = row.id.clone();
                    host.files().run(move |files| files.go_back(&id));
                }
            }
            menu.separator();
            let removable = row.off != Some(Why::Removing);
            let label = fork_tr(locale, "Uninstall…");
            if item_enabled(menu, Some(Icon::Trash), &label, removable) {
                view.close_questions();
                view.removing = Some((row.id.clone(), false));
                view.reveal = true;
            }
        });
}

/// The version it was updated from, where that one can still run.
fn before(row: &Row) -> Option<&semver::Version> {
    row.followed.as_ref()?.before.as_ref()
}

/// Uninstalling takes a second click, which says what goes.
fn removing(ui: &mut egui::Ui, app: &App, view: &mut View, host: &Arc<Shared>, row: &Row) {
    let Some((_, data)) = view.removing.as_mut().filter(|(id, _)| *id == row.id) else {
        return;
    };
    let (palette, locale) = (app.palette, app.locale);
    let mut close = false;
    ui.add_space(6.0);
    if !row.checks.is_empty() {
        let text = unchecked(locale, row);
        wrapped(ui, &text, theme::regular(12.5), palette.warning);
    }
    // The second click of two in a row was not meant for what came with the
    // first.
    let twice = ui.input(|input| {
        let button = egui::PointerButton::Primary;
        input.pointer.button_double_clicked(button) || input.pointer.button_triple_clicked(button)
    });
    ui.add_enabled_ui(!twice, |ui| {
        let label = fork_tr(locale, "Also delete what it keeps");
        check(ui, &palette, data, &label);
        ui.horizontal_wrapped(|ui| {
            if theme::pill_button(ui, &palette, &fork_tr(locale, "Uninstall"), true).clicked() {
                let (id, data) = (row.id.clone(), *data);
                host.files().run(move |files| files.uninstall(&id, data));
                close = true;
                go(At::List);
            }
            close |= theme::pill_button(ui, &palette, &fork_tr(locale, "Cancel"), false).clicked();
        });
    });
    if close {
        view.removing = None;
    }
    reveal(ui, view);
}

/// Scrolls to what a click just opened above here.
fn reveal(ui: &egui::Ui, view: &mut View) {
    if std::mem::take(&mut view.reveal) {
        ui.scroll_to_cursor(None);
    }
}

/// Everything about one plugin: its settings, what it may do and where, its
/// log and where it comes from.
fn configure(ui: &mut egui::Ui, app: &mut App, view: &mut View, id: &str) {
    let (palette, locale) = (app.palette, app.locale);
    let listing = app.plugins.listing.clone();
    let row = listing.rows.iter().find(|row| row.id == id);
    let (Some(row), Some(host)) = (row, app.plugins.host().cloned()) else {
        // Uninstalled, or not read yet.
        title(ui, app, &fork_tr(locale, "Plugins"), None);
        let text = fork_tr(locale, "This plugin is not installed.");
        wrapped(ui, &text, theme::regular(13.0), palette.secondary);
        return;
    };
    let small = || theme::regular(12.5);
    let name = name(&row.look.titles, &row.origin, locale);
    title(ui, app, &name, Some(row.look.icon.as_ref()));
    ui.horizontal_top(|ui| {
        mirror::vertical(ui, |ui| {
            ui.set_width((ui.available_width() - CONTROLS).max(110.0));
            let about = row.look.titles.description(locale);
            wrapped(ui, about, theme::regular(13.0), palette.text);
            state(ui, app, &host, row);
            to_do(ui, app, &host, row, &name, false);
            turning_off(ui, app, view, &host, row);
        });
        let layout = mirror::from_end(ui, Align::Min);
        ui.with_layout(layout, |ui| switch(ui, view, &host, row, &name));
    });
    let text = |source| fork_tr(locale, source);
    part(ui, &palette, &text("Settings of the plugin"), |ui| {
        settings(ui, app, &host, row);
    });
    part(ui, &palette, &text("What it may do"), |ui| {
        for line in &row.may {
            let text = fork_tr(locale, line.source);
            wrapped(ui, &text, theme::regular(13.0), palette.text);
            if let Some(limits) = limits(locale, line, &row.look.settings) {
                wrapped(ui, &limits, small(), palette.secondary);
            }
        }
        // Also while it is off: its switch asks nothing.
        if row.off != Some(Why::BuiltIn) {
            for text in pairs(app, &row.id, &row.sharing) {
                wrapped(ui, &text, theme::regular(13.0), palette.text);
            }
        }
    });
    part(ui, &palette, &text("Where it works"), |ui| {
        access(ui, app, view, &host, row);
    });
    part(ui, &palette, &text("Where it comes from"), |ui| {
        origin(ui, app, &host, row);
    });
    part(ui, &palette, &text("Log and files"), |ui| {
        let is_open = view.log.as_ref().is_some_and(|(of, _)| of == id);
        let label = fork_tr(
            locale,
            if is_open {
                "Hide the log"
            } else {
                "Show the log"
            },
        );
        if theme::soft_button(ui, &palette, Some(Icon::FileText), &label, is_open).clicked() {
            view.log = (!is_open).then(|| (id.to_owned(), f64::NEG_INFINITY));
            view.reveal = !is_open;
        }
        if let Some((_, asked)) = view.log.as_mut().filter(|(of, _)| of == id) {
            log(ui, app, &host, id, asked);
            reveal(ui, view);
        }
        kept_files(ui, app, &host, id);
    });
    ui.add_space(14.0);
    let label = fork_tr(locale, "Uninstall…");
    // It stays where it is under the pointer, above what it asks.
    if market::button_for(ui, &palette, Some(Icon::Trash), &label, &name) {
        view.close_questions();
        view.removing = Some((row.id.clone(), false));
        view.reveal = true;
    }
    removing(ui, app, view, &host, row);
}

/// What the plugin lets be set, which counts at once.
fn settings(ui: &mut egui::Ui, app: &mut App, host: &Arc<Shared>, row: &Row) {
    let (palette, locale) = (app.palette, app.locale);
    let Some(live) = host.live(&row.id) else {
        let text = fork_tr(locale, "Turn it on to see its settings.");
        return wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    };
    let before = ui.cursor().top();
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
    if ui.cursor().top() == before {
        let text = fork_tr(locale, "It has no settings.");
        wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    }
}

/// Where it works, and the form that changes that.
fn access(ui: &mut egui::Ui, app: &App, view: &mut View, host: &Arc<Shared>, row: &Row) {
    let (palette, locale) = (app.palette, app.locale);
    let changing = view.changing.as_mut().filter(|(id, _)| *id == row.id);
    let Some((_, access)) = changing else {
        let reach = reach(app, &row.scope, row.locked_chats == Some(true));
        wrapped(ui, &reach, theme::regular(13.0), palette.text);
        ui.add_space(4.0);
        let label = fork_tr(locale, "Change where it works");
        if theme::soft_button(ui, &palette, Some(Icon::MapPin), &label, false).clicked() {
            let access = Access::new(&row.scope, row.locked_chats);
            view.changing = Some((row.id.clone(), access));
        }
        return;
    };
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

/// Who it is from and its versions.
fn origin(ui: &mut egui::Ui, app: &mut App, host: &Arc<Shared>, row: &Row) {
    let (palette, locale) = (app.palette, app.locale);
    let small = || theme::regular(12.5);
    wrapped(ui, &from(locale, row), theme::regular(13.0), palette.text);
    match &row.origin {
        Origin::GitHub(place) => repository(ui, app, place),
        Origin::Official if row.listed => repository(ui, app, &Place::official()),
        _ => {}
    }
    let version = fork_tr(locale, "Version {version}");
    let version = version.replace("{version}", &row.version.to_string());
    wrapped(ui, &version, theme::regular(13.0), palette.text);
    if row.origin == Origin::Local {
        let text = "Parlo does not look for newer versions of a plugin from a file. To update it, install its newer file.";
        wrapped(ui, &fork_tr(locale, text), small(), palette.secondary);
    }
    let followed = row.followed.iter();
    for (text, matters) in followed.flat_map(|followed| versions(locale, followed, false)) {
        let color = if matters {
            palette.warning
        } else {
            palette.secondary
        };
        wrapped(ui, &text, small(), color);
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(before) = before(row) {
            let label = fork_tr(locale, "Go back to {version}");
            let label = label.replace("{version}", &before.to_string());
            if theme::soft_button(ui, &palette, Some(Icon::Undo), &label, false).clicked() {
                let id = row.id.clone();
                host.files().run(move |files| files.go_back(&id));
            }
        }
        if let Origin::Development(folder) = &row.origin {
            let label = fork_tr(locale, "Load again");
            if theme::soft_button(ui, &palette, Some(Icon::Refresh), &label, false).clicked() {
                let folder = app.plugins.listing.development_folder.join(folder);
                host.files().run(move |files| files.propose(&folder));
            }
        }
    });
}

/// Which plugin changes what is sent first, for the user to choose.
fn order(ui: &mut egui::Ui, app: &mut App) {
    let (palette, locale) = (app.palette, app.locale);
    title(ui, app, &fork_tr(locale, ORDER), None);
    let host = app.plugins.host().cloned();
    let mut changing = host.as_ref().map_or_else(Vec::new, |host| host.in_order());
    changing.retain(|live| {
        let mut hooks = live.manifest.hooks.iter();
        hooks.any(|hook| hook.stage == draft::TRANSFORM)
    });
    let about = if changing.len() < 2 {
        "When two plugins that change what you send are on, you choose here which one goes first."
    } else {
        "These plugins change what you send, one after the other. Each gets the text as the one above left it."
    };
    wrapped(
        ui,
        &fork_tr(locale, about),
        theme::regular(13.0),
        palette.secondary,
    );
    let Some(host) = host.filter(|_| changing.len() > 1) else {
        return;
    };
    ui.add_space(8.0);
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
                    let button = ui.add_enabled_ui(other.is_some(), |ui| {
                        let (idle, over) = (palette.secondary, palette.text);
                        theme::icon_button(ui, icon, 16.0, idle, over, &label).clicked()
                    });
                    if let (true, Some(other)) = (button.inner, other) {
                        let (one, other) = (live.id.clone(), other.id.clone());
                        host.files()
                            .run(move |files| files.swap_turns(&one, &other));
                    }
                }
                theme::text(ui, name, theme::regular(13.0), palette.text);
            });
        });
    }
}

/// The title of the page of repositories, and whether its field takes the
/// keyboard.
pub(super) fn repositories_title(ui: &mut egui::Ui, app: &mut App) -> bool {
    title(ui, app, &fork_tr(app.locale, REPOSITORIES), None);
    NOW.with_borrow_mut(|now| std::mem::take(&mut now.find))
}
