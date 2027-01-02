//! The folders a plugin may use: which one it writes to, those it can still
//! read, and the buttons that change them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::app::App;
use crate::plugins::exits::folders::{self, Granted};
use crate::plugins::host::{Live, News, Shared};
use crate::plugins::manifest::Setting;
use crate::plugins::text::fork_tr;
use crate::theme::{self, Icon};

use super::{widgets, wrapped};

pub(super) fn control(
    ui: &mut egui::Ui,
    app: &App,
    host: &Arc<Shared>,
    live: &Live,
    setting: &Setting,
    description: &str,
    enabled: bool,
) {
    let (palette, locale) = (app.palette, app.locale);
    let granted = host.with_saved(live, None, |saved| Granted::read(saved(&setting.key).app));
    let now = granted.now.clone().or_else(|| folders::default(setting));
    let label = live.words(locale, &setting.label);
    let mut description = description.to_owned();
    if let Some(name) = &setting.env
        && live.grant().consent.folders.contains(name)
        && std::env::var_os(name).is_some()
    {
        let line = fork_tr(locale, "The folders in {name} can be read too.");
        super::declared::add(&mut description, &line.replace("{name}", name));
    }
    widgets::setting_row(ui, &palette, label, &description, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                let words = match setting.multiple {
                    true => "Add a folder…",
                    false => "Choose folder…",
                };
                if button(ui, app, None, words, label) {
                    choose(app, host, live, setting, now.clone());
                }
                if granted.now.is_some()
                    && folders::default(setting).is_some()
                    && button(ui, app, None, "Use default", label)
                {
                    change(host, live, setting, |granted, setting| {
                        granted.choose(setting, None)
                    });
                }
            });
        });
    });
    if let Some(now) = &now {
        // Under a long one the button goes to the next line.
        ui.horizontal_wrapped(|ui| {
            wrapped(ui, &shown(now), theme::regular(12.5), palette.secondary);
            if button(ui, app, Some(Icon::ExternalLink), "Open folder", label) {
                open(app, now.clone());
            }
        });
    }
    if granted.also.is_empty() {
        return;
    }
    if !setting.multiple {
        let line = fork_tr(locale, "Folders of before, which {plugin} can still read:");
        let line = line.replace("{plugin}", live.words(locale, &live.name));
        wrapped(ui, &line, theme::regular(12.5), palette.secondary);
    }
    for folder in &granted.also {
        ui.push_id(folder, |ui| {
            ui.horizontal_wrapped(|ui| {
                let name = shown(folder);
                wrapped(ui, &name, theme::regular(12.5), palette.secondary);
                let what = fork_tr(locale, "Remove {name}").replace("{name}", &name);
                let colors = (palette.secondary, palette.text);
                if theme::icon_button(ui, Icon::Trash, 16.0, colors.0, colors.1, &what).clicked() {
                    let folder = folder.clone();
                    change(host, live, setting, move |granted, _| {
                        granted.take_away(&folder)
                    });
                }
            });
        });
    }
    ui.add_space(6.0);
}

/// Where it is saved, on the thread that reads it.
fn change(
    host: &Shared,
    live: &Live,
    setting: &Setting,
    change: impl FnOnce(Granted, &Setting) -> Granted + Send + 'static,
) {
    let (plugin, setting) = (live.id.clone(), setting.clone());
    host.files().run(move |files| {
        files.change_folders(&plugin, &setting, |granted| change(granted, &setting));
    });
}

/// `of` is the setting's name, for who only hears the button.
fn button(ui: &mut egui::Ui, app: &App, icon: Option<Icon>, words: &'static str, of: &str) -> bool {
    let words = fork_tr(app.locale, words);
    let button = theme::soft_button(ui, &app.palette, icon, &words, false);
    button.widget_info(|| {
        let label = format!("{of}: {words}");
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
    });
    button.clicked()
}

fn shown(folder: &Path) -> String {
    folder.display().to_string()
}

/// On a thread of its own: the system's dialog blocks the one that opens it.
fn choose(app: &App, host: &Arc<Shared>, live: &Live, setting: &Setting, now: Option<PathBuf>) {
    let title = fork_tr(app.locale, "Choose a folder").into_owned();
    let (host, plugin, setting) = (host.clone(), live.id.clone(), setting.clone());
    let picking = std::thread::Builder::new()
        .name("parlo-plugin-folder".into())
        .spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title(title);
            if let Some(now) = now.filter(|now| now.is_dir()) {
                dialog = dialog.set_directory(now);
            }
            let Some(folder) = dialog.pick_folder() else {
                return;
            };
            if !host.fence().may_grant(&folder) {
                host.tell(News::FolderRefused);
                return;
            }
            // It may have been turned off meanwhile.
            if let Some(live) = host.live(&plugin) {
                change(&host, &live, &setting, |granted, setting| {
                    match setting.multiple {
                        true => granted.with(folder),
                        false => granted.choose(setting, Some(folder)),
                    }
                });
            }
        });
    if let Err(error) = picking {
        log::warn!("no thread for choosing a folder: {error}");
    }
}

/// The default folder is made when something is first kept there.
fn open(app: &App, folder: PathBuf) {
    let locale = app.locale;
    std::thread::spawn(move || {
        if std::fs::create_dir_all(&folder).is_err()
            || crate::opener::open_or_reveal(locale, &folder).is_err()
        {
            log::warn!("a plugin's folder could not be opened");
        }
    });
}
