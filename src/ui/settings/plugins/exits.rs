//! What the user fills in for a plugin that reaches out: the lists it works
//! with, addresses, the chats that may use an item, and the programs it runs.

use std::sync::Arc;

use serde_json::Value;
use zeroize::Zeroizing;

use crate::app::App;
use crate::fork_text::FieldExt;
use crate::plugins::exits::address::Target;
use crate::plugins::exits::program::{No, Why};
use crate::plugins::exits::secrets::Entry;
use crate::plugins::exits::{choices, list};
use crate::plugins::host::exits::Shown;
use crate::plugins::host::{Live, Shared};
use crate::plugins::manifest::{Setting, SettingType};
use crate::plugins::text::fork_tr;
use crate::plugins::types::{ChatRef, SecretState};
use crate::theme::{self, Icon};
use crate::ui::focus::{Stop, TabStop as _};

use super::declared::{Picked, Standing, control};
use super::{widgets, wrapped};

/// Longer than an address can be, so that one that is too long says so.
const MAX_ADDRESS: usize = 4_000;

/// The editor of a list: its items in the user's order, each with its fields.
pub(super) fn items(
    ui: &mut egui::Ui,
    app: &mut App,
    host: &Arc<Shared>,
    live: &Live,
    setting: &Setting,
    description: &str,
) {
    let (palette, locale) = (app.palette, app.locale);
    let label = live.words(locale, &setting.label);
    theme::text(ui, label, theme::semibold(14.0), palette.text);
    if !description.is_empty() {
        wrapped(ui, description, theme::regular(12.5), palette.secondary);
    }
    let value = host.list_of(live, &setting.key);
    let count = list::items(&value).count();
    for (at, (id, item)) in list::items(&value).enumerate() {
        ui.push_id(("plugin-item", &live.id, &setting.key, id), |ui| {
            let frame = egui::Frame::new()
                .stroke(egui::Stroke::new(1.0, palette.outline))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(10));
            ui.add_space(6.0);
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                let name = match list::name(setting, item) {
                    "" => fork_tr(locale, "No name yet").into_owned(),
                    name => name.to_owned(),
                };
                ui.horizontal(|ui| {
                    theme::text(ui, &name, theme::medium(14.0), palette.text);
                    let buttons = [
                        (Icon::ChevronUp, "Move {name} up", at.checked_sub(1)),
                        (
                            Icon::ChevronDown,
                            "Move {name} down",
                            Some(at + 1).filter(|to| *to < count),
                        ),
                        (Icon::Trash, "Remove {name}", Some(usize::MAX)),
                    ];
                    for (icon, what, to) in buttons {
                        let what = fork_tr(locale, what).replace("{name}", &name);
                        let button = ui.add_enabled_ui(to.is_some(), |ui| {
                            let colors = (palette.secondary, palette.text);
                            theme::icon_button(ui, icon, 16.0, colors.0, colors.1, &what)
                        });
                        if let (true, Some(to)) = (button.inner.clicked(), to) {
                            let id = id.to_owned();
                            edit(host, live, setting, Some(id.clone()), move |_, list| {
                                if to == usize::MAX {
                                    list::remove(list, &id);
                                } else {
                                    list::place(list, &id, to);
                                }
                                Ok(())
                            });
                        }
                    }
                });
                for field in &setting.fields {
                    if list::is_shown(setting, item, &field.key) {
                        self::field(ui, app, host, live, setting, field, id, item);
                    }
                }
            });
        });
    }
    ui.add_space(6.0);
    let add = fork_tr(locale, "Add");
    let button = theme::soft_button(ui, &palette, Some(Icon::Plus), &add, false);
    button.widget_info(|| {
        let label = format!("{add} {label}");
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
    });
    if button.clicked() {
        edit(host, live, setting, None, |setting, value| {
            list::add(setting, value).map(drop)
        });
    }
    ui.add_space(10.0);
}

/// Changes a list where it is saved, one change after the other.
fn edit(
    host: &Arc<Shared>,
    live: &Live,
    setting: &Setting,
    item: Option<String>,
    change: impl FnOnce(&Setting, &mut Value) -> Result<(), &'static str> + Send + 'static,
) {
    let (plugin, setting) = (live.id.clone(), setting.clone());
    host.files()
        .run(move |files| files.edit_list(&plugin, &setting, item, true, change));
}

#[expect(clippy::too_many_arguments, reason = "each is one fact of the row")]
fn field(
    ui: &mut egui::Ui,
    app: &mut App,
    host: &Arc<Shared>,
    live: &Live,
    setting: &Setting,
    field: &Setting,
    id: &str,
    item: &serde_json::Map<String, Value>,
) {
    let (palette, locale) = (app.palette, app.locale);
    let label = live.words(locale, &field.label);
    let description = field.description.as_deref();
    let description = description.map_or("", |text| live.words(locale, text));
    if field.kind == SettingType::Secret {
        let entry = Entry::of_item(&live.id, &setting.key, id, &field.key);
        address(ui, app, host, live, field, &entry, label, description);
        return;
    }
    let standing = Standing {
        value: Some(list::value_of(setting, item, &field.key).clone()),
        enabled: true,
        overridden: false,
        drawn: true,
    };
    let control_id =
        egui::Id::unique("plugin-item-field").with((&live.id, &setting.key, id, &field.key));
    let mut changed = None;
    widgets::setting_row(ui, &palette, label, description, |ui| {
        changed = control(
            ui,
            app,
            control_id,
            live,
            field,
            label,
            &standing,
            &Picked::NoProvider,
            None,
        );
    });
    if let Some(value) = changed {
        app.plugins
            .item_edited(control_id, setting, field, live, id);
        let (plugin, setting) = (live.id.clone(), setting.clone());
        let (id, key) = (id.to_owned(), field.key.clone());
        host.files().run(move |files| {
            // The plugin hears of it once the user is done with the field.
            files.edit_list(&plugin, &setting, None, false, |setting, value_of| {
                list::set(setting, value_of, &id, &key, value)
            });
        });
    }
}

/// An address: typed here, saved in the system's keyring, and never shown
/// again.
#[expect(clippy::too_many_arguments, reason = "each is one fact of the row")]
pub(super) fn address(
    ui: &mut egui::Ui,
    app: &App,
    host: &Arc<Shared>,
    live: &Live,
    setting: &Setting,
    entry: &Entry,
    label: &str,
    description: &str,
) {
    let (palette, locale) = (app.palette, app.locale);
    let id = egui::Id::unique("plugin-secret").with(entry);
    let draft_id = id.with("draft");
    let tried_id = id.with("tried");
    let shown = host.secret(entry);
    let lan = live.grant().consent.lan;
    let mut draft = ui
        .data(|data| data.get_temp::<String>(draft_id))
        .unwrap_or_default();
    let mut save = false;
    widgets::setting_row(ui, &palette, label, description, |ui| {
        ui.horizontal(|ui| {
            let hint = match shown {
                Shown::Known(SecretState::Set) => fork_tr(locale, "Saved. Type to replace it."),
                _ => match &setting.placeholder {
                    Some(text) => live.words(locale, text).to_owned().into(),
                    None => "https://".into(),
                },
            };
            let response = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .id(id)
                    .password(true)
                    .fork_hint(ui, hint)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .char_limit(MAX_ADDRESS)
                    .desired_width(200.0_f32.min(ui.available_width())),
            );
            response.widget_info(|| {
                let mut info = egui::WidgetInfo::text_edit(ui.is_enabled(), "", "", "");
                info.label = Some(label.to_owned());
                info
            });
            if response.changed() {
                ui.data_mut(|data| data.remove::<bool>(tried_id));
            }
            let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
            save = response.lost_focus() && enter;
            let there = !draft.trim().is_empty();
            ui.add_enabled_ui(there, |ui| {
                let text = fork_tr(locale, "Save");
                save |= theme::soft_button(ui, &palette, None, &text, false).clicked();
            });
            save &= there;
            let set = matches!(
                shown,
                Shown::Known(SecretState::Set | SecretState::Unreadable) | Shown::Failed(_)
            );
            if set && !there {
                let what = fork_tr(locale, "Remove the address");
                let colors = (palette.secondary, palette.text);
                if theme::icon_button(ui, Icon::Trash, 16.0, colors.0, colors.1, &what).clicked() {
                    host.save_secret(entry.clone(), None);
                }
            }
        });
    });
    let mut problem = match shown {
        Shown::Failed(why) => Some(why),
        Shown::Known(SecretState::Unreadable) => Some(UNREADABLE),
        _ => None,
    };
    if save {
        match Target::typed(&draft, lan) {
            Ok(_) => {
                let typed = Zeroizing::new(std::mem::take(&mut draft));
                host.save_secret(entry.clone(), Some(typed));
            }
            Err(_) => {
                ui.data_mut(|data| data.insert_temp(tried_id, true));
            }
        }
    }
    if ui.data(|data| data.get_temp::<bool>(tried_id)).is_some() {
        problem = Target::typed(&draft, lan).err().or(problem);
    }
    if let Some(problem) = problem {
        let text = fork_tr(locale, problem);
        wrapped(ui, &text, theme::regular(12.5), palette.danger);
    }
    ui.data_mut(|data| {
        if draft.is_empty() {
            data.remove::<String>(draft_id);
        } else {
            data.insert_temp(draft_id, draft);
        }
    });
}

const UNREADABLE: &str = "The keyring of this computer did not give the address. Unlock it and open this page again, or type the address again.";

/// The chats that have an item ticked, on the plugin's page: the one ticked
/// first at the top.
pub(super) fn marked(
    ui: &mut egui::Ui,
    app: &mut App,
    host: &Arc<Shared>,
    live: &Live,
    setting: &Setting,
) {
    let (palette, locale) = (app.palette, app.locale);
    let label = live.words(locale, &setting.label);
    theme::text(ui, label, theme::semibold(14.0), palette.text);
    if let Some(description) = &setting.description {
        let text = live.words(locale, description);
        wrapped(ui, text, theme::regular(12.5), palette.secondary);
    }
    let mut any = false;
    for chat in host.marked_chats(live, setting) {
        // One in the locked folder is not named outside it.
        if chat.locked && !app.locked_folder_open() {
            continue;
        }
        any = true;
        let mine = app.account().id.0 == chat.chat.account;
        let known = app.chat(&chat.chat.chat).filter(|_| mine).cloned();
        let name = match known {
            Some(known) => app.chat_title(&known),
            None => chat.name.clone(),
        };
        ui.push_id(("plugin-marked", &live.id, &chat.chat), |ui| {
            ui.horizontal(|ui| {
                theme::text(ui, &name, theme::regular(13.5), palette.text);
                let items = chat.items.join(", ");
                theme::text(ui, items, theme::regular(12.5), palette.secondary);
                let text = fork_tr(locale, "Turn off");
                let button = theme::soft_button(ui, &palette, None, &text, false);
                button.widget_info(|| {
                    let label = format!("{text}: {name}");
                    egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
                });
                if button.clicked() {
                    host.mark(live, setting, &chat.chat, None, false);
                }
            });
        });
    }
    if !any {
        let none = fork_tr(locale, "In no chat yet. Its items are in the chat's menu.");
        wrapped(ui, &none, theme::regular(12.5), palette.secondary);
    }
    ui.add_space(10.0);
}

/// The items of a chat, in its info panel. Answers how many controls it drew.
pub(super) fn ticks(
    ui: &mut egui::Ui,
    app: &App,
    host: &Arc<Shared>,
    live: &Live,
    setting: &Setting,
    chat: &ChatRef,
    stop: &dyn Fn(u8) -> Stop,
) -> u8 {
    let (palette, locale) = (app.palette, app.locale);
    let Some(from) = &setting.from else { return 0 };
    let mut settings = live.manifest.settings.iter();
    let Some(list) = settings.find(|other| other.key == *from) else {
        return 0;
    };
    let marks = host.with_saved(live, Some(chat), |saved| {
        saved(&setting.key).chat.cloned().unwrap_or_default()
    });
    let rows = choices::rows(setting, list, &host.list_of(live, from), &marks);
    if rows.is_empty() {
        let none = setting.empty.as_deref().map_or_else(
            || fork_tr(locale, "Nothing is set up yet"),
            |text| live.words(locale, text).to_owned().into(),
        );
        wrapped(ui, &none, theme::regular(12.5), palette.secondary);
    }
    let mut drawn = 0;
    for row in rows {
        let mut name = row.name.clone();
        if let Some(unusable) = setting.unusable.as_ref().filter(|_| row.unusable) {
            let text = live.words(locale, &unusable.text);
            name = format!("{} ({text})", crate::bidi::isolate(&name));
        }
        ui.push_id(("plugin-tick", &setting.key, &row.item), |ui| {
            ui.horizontal(|ui| {
                let mut on = row.on;
                let response = widgets::switch(ui, &mut on).tab_stop(stop(drawn));
                theme::reveal_focus(&response);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, &name)
                });
                theme::text(ui, &name, theme::regular(13.0), palette.text);
                if response.changed() {
                    host.mark(live, setting, chat, Some(row.item.clone()), on);
                }
            });
        });
        drawn = drawn.saturating_add(1);
    }
    drawn
}

/// The programs the plugin may run, for the user to allow each as it is now.
pub(super) fn programs(ui: &mut egui::Ui, app: &App, host: &Arc<Shared>, live: &Live) {
    let (palette, locale) = (app.palette, app.locale);
    if live.grant().consent.commands.is_empty() {
        return;
    }
    let look = || {
        let plugin = live.id.clone();
        host.files()
            .run(move |files| files.look_for_programs(&plugin));
    };
    theme::text(
        ui,
        fork_tr(locale, "Programs it may run"),
        theme::semibold(14.0),
        palette.text,
    );
    let Some(programs) = host.programs(&live.id) else {
        // Once a frame at most, until the answer is there.
        let asked = egui::Id::unique("plugin-programs").with(&live.id);
        if ui.data(|data| data.get_temp::<bool>(asked)).is_none() {
            ui.data_mut(|data| data.insert_temp(asked, true));
            look();
        }
        return;
    };
    for program in programs {
        ui.push_id(("plugin-program", &live.id, &program.command), |ui| {
            theme::text(ui, &program.command, theme::medium(13.5), palette.text);
            let small = theme::regular(12.5);
            let found = match &program.found {
                Ok(found) => found,
                Err(no) => {
                    let why = match no {
                        No::Missing => "It is not on this computer.",
                        No::Refused(reason) => reason,
                    };
                    wrapped(ui, &fork_tr(locale, why), small, palette.danger);
                    return;
                }
            };
            wrapped(ui, &found.shown(), small.clone(), palette.secondary);
            let (text, color) = match program.why {
                None => ("Allowed", palette.secondary),
                Some(Why::New) => (
                    "The plugin can run it only once you allow it. It then has full access to your computer.",
                    palette.warning,
                ),
                Some(Why::Moved | Why::Changed) => (
                    "This program changed since you allowed it. Allow it again if you updated it yourself.",
                    palette.warning,
                ),
            };
            wrapped(ui, &fork_tr(locale, text), small, color);
            if program.why.is_some() {
                let allow = fork_tr(locale, "Allow");
                let button = theme::soft_button(ui, &palette, Some(Icon::Check), &allow, false);
                button.widget_info(|| {
                    let label = format!("{allow} {}", found.shown());
                    egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
                });
                if button.clicked() {
                    let (plugin, command) = (live.id.clone(), program.command.clone());
                    let found = found.clone();
                    host.files()
                        .run(move |files| files.allow_program(&plugin, &command, found));
                }
            }
        });
    }
    if theme::soft_button(
        ui,
        &palette,
        Some(Icon::Refresh),
        &fork_tr(locale, "Look again"),
        false,
    )
    .clicked()
    {
        look();
    }
    ui.add_space(10.0);
}
