//! Parlo (fork): what the Plugins page has from repositories: newer versions of
//! what is installed, what there is to install, and the repositories.

use std::sync::Arc;

use super::{
    View, divider, has_update, heading, more, name, offer_row, page, part, repository, window,
    wrapped,
};
use crate::app::App;
use crate::fork_text::FieldExt;
use crate::i18n::Locale;
use crate::plugins::host::Shared;
use crate::plugins::host::files::Row;
use crate::plugins::host::market::{Group, Have, Item};
use crate::plugins::host::updates::Waiting;
use crate::plugins::install::registry::Origin;
use crate::plugins::source::{Place, Trouble, list};
use crate::plugins::text::{Titles, fork_tr};
use crate::theme::{self, Icon, Palette};
use crate::util;

/// A soft button that says to a screen reader which plugin it is for.
pub(super) fn button_for(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Option<Icon>,
    label: &str,
    of: &str,
) -> bool {
    let button = theme::soft_button(ui, palette, icon, label, false);
    button.widget_info(|| {
        let label = format!("{label} {of}");
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
    });
    button.clicked()
}

/// What Parlo says of something that did not work, and in which colour.
fn trouble(ui: &mut egui::Ui, app: &App, why: &Trouble) {
    let mut text = fork_tr(app.locale, why.words()).into_owned();
    for (name, value) in why.args() {
        text = text.replace(&format!("{{{name}}}"), &value);
    }
    let color = match why {
        why if why.is_suspicious() => app.palette.danger,
        // These pass by themselves.
        Trouble::Changing | Trouble::NoAnswer | Trouble::Older => app.palette.secondary,
        _ => app.palette.warning,
    };
    wrapped(ui, &text, theme::regular(12.5), color);
}

/// Whether the list of updates has something to say of a plugin.
fn is_told(row: &Row) -> bool {
    let followed = row.followed.as_ref();
    has_update(row)
        || followed.is_some_and(|followed| {
            followed.waiting.is_some() || followed.trouble.is_some() || followed.updated.is_some()
        })
}

/// The newer versions there are, and what came of the last look for them.
pub(super) fn updates(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>) {
    let (palette, locale) = (app.palette, app.locale);
    let listing = &app.plugins.listing;
    let told: Vec<&Row> = listing.rows.iter().filter(|row| is_told(row)).collect();
    if listing.sweep.is_none() && told.is_empty() {
        return;
    }
    let small = || theme::regular(12.5);
    part(ui, &palette, &fork_tr(locale, "Updates"), |ui| {
        let state = match listing.sweep {
            Some(sweep) if sweep.left > 0 => {
                fork_tr(locale, "Looking… {done} of {all} places answered")
                    .replace("{done}", &(sweep.places - sweep.left).to_string())
                    .replace("{all}", &sweep.places.to_string())
            }
            Some(sweep) if sweep.places == 0 => fork_tr(
                locale,
                "There is no repository to ask for newer versions yet.",
            )
            .into_owned(),
            Some(_) if told.is_empty() => {
                fork_tr(locale, "No newer version was found.").into_owned()
            }
            _ => String::new(),
        };
        if !state.is_empty() {
            wrapped(ui, &state, theme::regular(13.0), palette.secondary);
        }
        let quiet = told.iter().filter(|row| {
            let followed = row.followed.as_ref();
            followed.is_some_and(|followed| matches!(followed.waiting, Some(Waiting::Update(_))))
        });
        if quiet.count() > 1 {
            let label = fork_tr(locale, "Update all");
            if theme::soft_button(ui, &palette, Some(Icon::Download), &label, false).clicked() {
                host.files().run(|files| files.update_all());
            }
            if told.iter().any(|row| asks_first(row)) {
                let text = "“Update all” takes those that ask for nothing new. The others wait for you to read what they ask for.";
                wrapped(ui, &fork_tr(locale, text), small(), palette.secondary);
            }
        }
        for row in &told {
            ui.push_id(("plugin-update", &row.id), |ui| {
                ui.add_space(8.0);
                update(ui, app, host, row);
            });
        }
        // Nobody can be asked for those, which a look must not hide.
        let files = listing.rows.iter();
        let files = files.filter(|row| row.origin == Origin::Local);
        let files: Vec<_> = files
            .map(|row| name(&row.look.titles, &row.origin, locale))
            .collect();
        if listing.sweep.is_some() && !files.is_empty() {
            ui.add_space(8.0);
            let text = "From a file, so nobody was asked: {plugins}. To update one, install its newer file.";
            let text = fork_tr(locale, text).replace("{plugins}", &files.join(", "));
            wrapped(ui, &text, small(), palette.secondary);
            let label = fork_tr(locale, "Install from a file…");
            if theme::soft_button(ui, &palette, Some(Icon::Puzzle), &label, false).clicked() {
                window::pick_package(Arc::clone(host), locale);
            }
        }
    });
}

/// Whether the user has to agree before a newer version is installed.
fn asks_first(row: &Row) -> bool {
    let followed = row.followed.as_ref();
    row.waiting.is_some()
        || followed
            .is_some_and(|followed| matches!(followed.waiting, Some(Waiting::Consent { .. })))
}

/// A plugin that has a newer version, or had one, or could not be looked for.
fn update(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, row: &Row) {
    let (palette, locale) = (app.palette, app.locale);
    let name = name(&row.look.titles, &row.origin, locale);
    let followed = row.followed.as_ref();
    let waiting = followed.and_then(|followed| followed.waiting.as_ref());
    let newer = followed
        .and_then(|followed| followed.version())
        .or(row.waiting.as_ref().map(|(version, _)| version));
    let state = match (
        newer,
        followed.and_then(|followed| followed.updated.as_ref()),
    ) {
        (Some(newer), _) => fork_tr(locale, "From {from} to {to}")
            .replace("{from}", &row.version.to_string())
            .replace("{to}", &newer.to_string()),
        (None, Some(from)) => fork_tr(locale, "Updated from {from} to {to}")
            .replace("{from}", &from.to_string())
            .replace("{to}", &row.version.to_string()),
        (None, None) => row.version.to_string(),
    };
    heading(ui, &palette, &name, &state, |ui| {
        take(ui, app, host, row, &name);
    });
    for text in waiting
        .into_iter()
        .flat_map(|waiting| more(locale, waiting))
    {
        wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    }
    if let Some(Waiting::NewerParlo(version)) = waiting {
        let text = fork_tr(locale, "Version {version} needs a newer Parlo.");
        let text = text.replace("{version}", &version.to_string());
        wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    }
    if let Some(why) = followed.and_then(|followed| followed.trouble.as_ref()) {
        trouble(ui, app, why);
    }
}

/// What a click that takes a newer version does.
type Take = fn(&Arc<Shared>, String);

/// How a newer version is taken, when there is one: its icon, what it is called
/// and what it does.
pub(super) fn update_of(row: &Row) -> Option<(Icon, &'static str, Take)> {
    let followed = row.followed.as_ref();
    let take: Take = |host, id| host.files().run(move |files| files.update(&id));
    match followed.and_then(|followed| followed.waiting.as_ref()) {
        Some(Waiting::Update(_)) => Some((Icon::Download, "Update", take)),
        Some(Waiting::Consent { .. }) => Some((Icon::Shield, "Review the update", take)),
        _ if has_update(row) => Some((Icon::Shield, "Review the update", |host, id| {
            host.files().run(move |files| files.propose_bundled(&id));
        })),
        _ => None,
    }
}

/// The button that takes a newer version, when there is one.
pub(super) fn take(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, row: &Row, name: &str) {
    if let Some((icon, label, take)) = update_of(row) {
        let label = fork_tr(app.locale, label);
        if button_for(ui, &app.palette, Some(icon), &label, name) {
            take(host, row.id.clone());
        }
    }
}

/// What the user typed to find a plugin.
pub(super) struct Filter(String);

impl Filter {
    pub fn of(text: &str) -> Self {
        Self(util::search_key(text.trim()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn takes(&self, id: &str, titles: &Titles, locale: Locale) -> bool {
        self.0.is_empty()
            || [
                &*titles.both_names(locale),
                titles.description(locale),
                &titles.description,
                id,
            ]
            .iter()
            .any(|text| util::search_key(text).contains(&self.0))
    }
}

/// What there is to install: what comes with Parlo, and once the user opens it,
/// what each repository has. Answers whether the search leaves anything.
pub(super) fn available(
    ui: &mut egui::Ui,
    app: &mut App,
    view: &mut View,
    filter: &Filter,
) -> bool {
    let (palette, locale) = (app.palette, app.locale);
    let mut any = false;
    part(ui, &palette, &fork_tr(locale, "Available"), |ui| {
        let about = "Plugins from Parlo's own repository and from those you added. Parlo asks GitHub for them only when you open this list.";
        wrapped(
            ui,
            &fork_tr(locale, about),
            theme::regular(12.5),
            palette.secondary,
        );
        ui.add_space(6.0);
        open_lists(ui, app, view);
        let Some(host) = app.plugins.host().cloned() else {
            return;
        };
        for offer in app.plugins.listing.offers.clone() {
            if filter.takes(&offer.id, &offer.titles, locale) {
                any = true;
                divider(ui, &palette);
                offer_row(ui, app, &host, offer);
            }
        }
        if !view.market {
            return;
        }
        let groups = Arc::clone(&app.plugins.listing.market);
        for group in groups.iter() {
            let items = group.items.iter();
            let items: Vec<&Item> = items
                .filter(|item| filter.takes(&item.id, &item.titles, locale))
                .collect();
            // Nothing to find in it: one sentence below says so of all.
            if items.is_empty() && !filter.is_empty() {
                continue;
            }
            any = true;
            ui.push_id(("plugin-repository", group.place.key()), |ui| {
                divider(ui, &palette);
                self::group(ui, app, view, &host, group, &items);
            });
        }
    });
    any
}

/// The button that reads what the repositories have, for the first time or
/// again.
fn open_lists(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let (palette, locale) = (app.palette, app.locale);
    if view.market {
        let looking = app.plugins.listing.market.iter().any(|group| group.looking);
        let label = fork_tr(locale, "Read the lists again");
        ui.add_enabled_ui(!looking, |ui| {
            if theme::soft_button(ui, &palette, Some(Icon::Refresh), &label, false).clicked()
                && let Some(host) = app.plugins.host()
            {
                host.files().run(|files| files.read_repositories());
            }
        });
        return;
    }
    let label = fork_tr(locale, "Show the plugins there are");
    if theme::soft_button(ui, &palette, Some(Icon::Puzzle), &label, false).clicked()
        && let Some(host) = app.plugins.host_or_start()
    {
        host.files().run(|files| files.show_market());
        view.market = true;
    }
}

/// The repositories: how to add one, and those there are.
pub(super) fn repositories(ui: &mut egui::Ui, app: &mut App, view: &mut View) {
    let (palette, locale) = (app.palette, app.locale);
    let focus = page::repositories_title(ui, app);
    let Some(host) = app.plugins.host_or_start() else {
        return;
    };
    let added = view.asked.take_if(|asked| {
        let mut groups = app.plugins.listing.market.iter();
        groups.any(|group| group.place == *asked)
    });
    if added.is_some() {
        // Its plugins are what it was added for.
        view.address.clear();
        view.filter.clear();
        view.market = true;
        page::go(page::At::List);
    }
    add_form(ui, app, view, &host, focus);
    for group in Arc::clone(&app.plugins.listing.market).iter() {
        ui.push_id(("repository", group.place.key()), |ui| {
            divider(ui, &palette);
            about(ui, app, group);
            if !group.official {
                ui.add_space(4.0);
                leave(ui, app, view, &host, group);
            }
        });
    }
    ui.add_space(8.0);
    let text = "Parlo's own repository is always here.";
    wrapped(
        ui,
        &fork_tr(locale, text),
        theme::regular(12.5),
        palette.secondary,
    );
}

/// Takes the address of a repository.
fn add_form(ui: &mut egui::Ui, app: &App, view: &mut View, host: &Arc<Shared>, focus: bool) {
    let (palette, locale) = (app.palette, app.locale);
    let text = "The address of a repository on GitHub, or of the folder in it that has the list of its plugins. Parlo only downloads what you install, and looks there for newer versions once a day.";
    wrapped(
        ui,
        &fork_tr(locale, text),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(6.0);
    let looking = app.plugins.listing.looking;
    ui.horizontal_wrapped(|ui| {
        let width = 360.0_f32.min(ui.available_width());
        let field = ui.add(
            egui::TextEdit::singleline(&mut view.address)
                .id(egui::Id::unique("plugin-github-address"))
                .fork_hint(ui, "https://github.com/owner/repository".to_owned())
                .font(theme::regular(13.0))
                .desired_width(width),
        );
        if focus {
            field.request_focus();
        }
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        ui.add_enabled_ui(!looking && !view.address.trim().is_empty(), |ui| {
            let label = if looking {
                "Looking…"
            } else {
                "Add repository"
            };
            let clicked = theme::pill_button(ui, &palette, &fork_tr(locale, label), true).clicked();
            if clicked || (entered && ui.is_enabled()) {
                let address = view.address.clone();
                view.asked = Place::parse(&address).ok();
                host.files()
                    .run(move |files| files.add_by_address(&address));
            }
        });
    });
}

fn group(
    ui: &mut egui::Ui,
    app: &mut App,
    view: &mut View,
    host: &Arc<Shared>,
    group: &Group,
    items: &[&Item],
) {
    let (palette, locale) = (app.palette, app.locale);
    about(ui, app, group);
    if group.not_ready {
        return;
    }
    if group.seen.is_some() && items.is_empty() {
        let text = fork_tr(locale, "It has nothing else for this Parlo.");
        wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    }
    for item in items {
        ui.push_id(&item.id, |ui| {
            ui.add_space(12.0);
            self::item(ui, app, host, group, item);
        });
    }
    if !group.official {
        ui.add_space(8.0);
        leave(ui, app, view, host, group);
    }
}

/// Whose a repository is, and what came of the last look at it.
fn about(ui: &mut egui::Ui, app: &mut App, group: &Group) {
    let (palette, locale) = (app.palette, app.locale);
    wrapped(ui, &group.name, theme::semibold(15.0), palette.text);
    let (whose, color) = match (group.official, group.signed) {
        (true, _) => ("Parlo's own plugins.", palette.secondary),
        (false, true) => (
            "Not verified by anyone. Its author signs it.",
            palette.warning,
        ),
        (false, false) => ("Not verified by anyone, and not signed.", palette.warning),
    };
    wrapped(ui, &fork_tr(locale, whose), theme::regular(12.5), color);
    repository(ui, app, &group.place);
    if group.not_ready {
        let text = "It is not ready yet: this Parlo has no key to check it with, so it does not ask for it.";
        wrapped(
            ui,
            &fork_tr(locale, text),
            theme::regular(12.5),
            palette.secondary,
        );
        return;
    }
    if group.looking {
        let text = fork_tr(locale, "Looking…");
        wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    } else if let Some(why) = &group.trouble {
        trouble(ui, app, why);
    }
    if let Some(seen) = group.seen {
        let when = format!("{}, {}", util::day_label(locale, seen), util::clock(seen));
        let text = fork_tr(locale, "List of: {when}").replace("{when}", &when);
        wrapped(ui, &text, theme::regular(12.5), palette.secondary);
    }
}

/// Takes a repository from the list, once the user said so twice.
fn leave(ui: &mut egui::Ui, app: &App, view: &mut View, host: &Arc<Shared>, group: &Group) {
    let (palette, locale) = (app.palette, app.locale);
    let label = fork_tr(locale, "Remove this repository");
    if view.leaving.as_ref() != Some(&group.place) {
        let label = format!("{label}…");
        if button_for(ui, &palette, Some(Icon::Trash), &label, &group.name) {
            view.leaving = Some(group.place.clone());
        }
        return;
    }
    let text = "The plugins you installed from it stay, with what they keep. Parlo no longer looks there for newer versions of them.";
    wrapped(
        ui,
        &fork_tr(locale, text),
        theme::regular(12.5),
        palette.warning,
    );
    ui.horizontal(|ui| {
        if theme::pill_button(ui, &palette, &label, true).clicked() {
            let place = group.place.clone();
            host.files()
                .run(move |files| files.remove_repository(&place));
            view.leaving = None;
        }
        if theme::pill_button(ui, &palette, &fork_tr(locale, "Cancel"), false).clicked() {
            view.leaving = None;
        }
    });
}

/// How much room the picture of a plugin takes.
const PICTURE: f32 = 32.0;

pub(super) fn picture(ui: &mut egui::Ui, palette: &Palette, icon: Option<&list::Icon>) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(PICTURE), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let Some(icon) = icon else {
        theme::paint_icon(ui, Icon::Puzzle, rect, 24.0, palette.secondary);
        return;
    };
    let [red, green, blue, _] = palette.text.to_array();
    let text = format!("#{red:02x}{green:02x}{blue:02x}");
    let uri = icon.uri(&text);
    if ui.ctx().try_load_bytes(&uri).is_err() {
        ui.ctx().include_bytes(uri.clone(), icon.svg(&text));
    }
    let inner = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(24.0));
    egui::Image::from_uri(uri)
        .fit_to_exact_size(inner.size())
        .paint_at(ui, inner);
}

/// A word in a frame of its own, beside a name.
fn mark(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, color))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            theme::text(ui, text, theme::medium(11.5), color);
        });
}

/// A plugin of a repository.
fn item(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, group: &Group, item: &Item) {
    let (palette, locale) = (app.palette, app.locale);
    let name = if group.official {
        item.titles.name(locale).to_owned()
    } else {
        item.titles.both_names(locale).into_owned()
    };
    let title = match &item.version {
        Some(version) => format!("{name} {version}"),
        None => name.clone(),
    };
    ui.horizontal(|ui| {
        picture(ui, &palette, item.icon.as_ref());
        crate::ui::mirror::vertical(ui, |ui| {
            ui.set_width((ui.available_width() - 130.0).max(110.0));
            wrapped(ui, &title, theme::semibold(14.0), palette.text);
            if item.experimental {
                mark(ui, &fork_tr(locale, "Experimental"), palette.warning);
            }
            wrapped(
                ui,
                item.titles.description(locale),
                theme::regular(12.5),
                palette.secondary,
            );
            if item.have == Have::Another {
                let text = "You have a plugin with this id from another place.";
                let text = fork_tr(locale, text);
                wrapped(ui, &text, theme::regular(12.5), palette.warning);
            }
            if let Some(why) = &item.trouble {
                trouble(ui, app, why);
            }
        });
        let layout = crate::ui::mirror::from_end(ui, egui::Align::Center);
        ui.with_layout(layout, |ui| {
            let said = match (item.have, &item.version) {
                (Have::Yes, _) => Some("Already installed"),
                (Have::Coming, _) => Some("Downloading…"),
                (_, None) => Some("Needs a newer Parlo"),
                (Have::Not | Have::Another, Some(_)) => None,
            };
            if let Some(said) = said {
                ui.set_max_width(120.0);
                let text = fork_tr(locale, said);
                wrapped(ui, &text, theme::regular(12.5), palette.secondary);
                return;
            }
            let label = fork_tr(locale, "Install…");
            if button_for(ui, &palette, Some(Icon::Download), &label, &title) {
                let (place, id) = (group.place.clone(), item.id.clone());
                host.files()
                    .run(move |files| files.install_listed(&place, &id));
            }
        });
    });
}

/// Opens the list, and the menu of this plugin, for a demo.
#[cfg(any(test, feature = "demo"))]
pub(crate) fn open_for_demo(menu: Option<&str>) {
    super::VIEW.with_borrow_mut(|view| {
        view.market = true;
        view.menu_for_demo = menu.map(str::to_owned);
    });
}
